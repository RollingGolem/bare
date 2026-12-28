// Threads without a C library: they run until the process exits, and wait on futexes.
use crate::{heap, rt};
use core::{cell::UnsafeCell, ffi::c_void, ptr::addr_of_mut, sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::*}};

const STACK: usize = 1 << 20;
/// At the far end of a thread's stack.
#[repr(C)]
struct Start { heap: heap::Heap, f: extern "C" fn(*mut c_void), arg: *mut c_void }
extern "C" fn start(s: *mut c_void) -> i32 {
    unsafe {
        let s = s as *mut Start;
        heap::start(addr_of_mut!((*s).heap));
        ((*s).f)((*s).arg);
        loop { rt::call(60, 0, 0, 0, 0, 0, 0); } // exit, of this thread only; its stack stays
    }
}
/// Starts f(arg) on a new thread. False if the system refuses. The program must be declared with threads.
pub fn spawn(f: extern "C" fn(*mut c_void), arg: *mut c_void) -> bool {
    unsafe {
        heap::share();
        let p = rt::call(9, 0, STACK, 3, 0x20022, usize::MAX, 0); // mmap, MAP_PRIVATE|ANONYMOUS|STACK
        if p < 0 { return false; }
        let s = p as *mut Start;
        addr_of_mut!((*s).f).write(f);
        addr_of_mut!((*s).arg).write(arg);
        // CLONE_VM|FS|FILES|SIGHAND|THREAD|SYSVSEM
        if rt::rt_clone(start, (p as *mut u8).add(STACK) as *mut c_void, 0x50f00, s as *mut c_void) > 0 { return true; }
        rt::call(11, p as usize, STACK, 0, 0, 0, 0);
        false
    }
}
/// Something that one thread at a time may touch, for a moment.
pub struct Lock<T>(AtomicBool, UnsafeCell<T>);
unsafe impl<T> Sync for Lock<T> {}
impl<T> Lock<T> {
    pub const fn new(t: T) -> Self { Lock(AtomicBool::new(false), UnsafeCell::new(t)) }
    #[inline]
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut n = 0;
        while self.0.swap(true, Acquire) {
            // The holder may have lost its processor: sched_yield.
            while self.0.load(Relaxed) { n += 1; if n < 200 { core::hint::spin_loop() } else { unsafe { rt::call(24, 0, 0, 0, 0, 0, 0) }; } }
        }
        let r = f(unsafe { &mut *self.1.get() });
        self.0.store(false, Release);
        r
    }
}
/// Sleeps while a is v.
pub fn wait(a: &AtomicU32, v: u32) { unsafe { rt::call(202, a as *const _ as usize, 128, v as usize, 0, 0, 0); } }
pub fn wake(a: &AtomicU32, n: u32) { unsafe { rt::call(202, a as *const _ as usize, 129, n as usize, 0, 0, 0); } }
// Only the reserver writes the job. WORK publishes it, DONE releases its borrowed data.
struct Helper { state: AtomicU32, job: UnsafeCell<Option<(fn(usize), usize)>> }
unsafe impl Sync for Helper {}
const NEW: u32 = 0;
const IDLE: u32 = 1;
const RESERVED: u32 = 2;
const WORK: u32 = 3;
const DONE: u32 = 4;
static TEAM: [Helper; 63] = [const { Helper { state: AtomicU32::new(NEW), job: UnsafeCell::new(None) } }; 63];
impl Helper {
    fn start(&'static self, f: fn(usize), arg: usize) -> bool {
        let was = self.state.load(Relaxed);
        if was > IDLE || self.state.compare_exchange(was, RESERVED, Acquire, Relaxed).is_err() { return false; }
        unsafe { *self.job.get() = Some((f, arg)); }
        self.state.store(WORK, Release);
        if was == NEW {
            if !spawn(Self::run, self as *const Self as *mut c_void) { self.state.store(NEW, Release); return false; }
        } else { wake(&self.state, 1); }
        true
    }
    extern "C" fn run(p: *mut c_void) {
        let h = unsafe { &*(p as *const Helper) };
        loop {
            let state = h.state.load(Acquire);
            if state != WORK { wait(&h.state, state); continue; }
            let (f, arg) = unsafe { (*h.job.get()).unwrap() };
            f(arg);
            h.state.store(DONE, Release);
            wake(&h.state, 1);
        }
    }
    fn join(&self) {
        while self.state.load(Acquire) != DONE { wait(&self.state, WORK); }
        self.state.store(IDLE, Release);
    }
}
/// Calls f for each item, on several threads if there are at least `min` for each.
pub fn each<T: Send>(v: &mut [T], min: usize, f: &(dyn Fn(&mut T) + Sync)) {
    struct Job<'a, T> { step: usize, next: AtomicUsize, v: *mut T, n: usize, f: &'a (dyn Fn(&mut T) + Sync) }
    fn work<T>(arg: usize) {
        let j = unsafe { &*(arg as *const Job<T>) };
        loop {
            let i = j.next.fetch_add(j.step, Relaxed);
            if i >= j.n { return; }
            for k in i..(i + j.step).min(j.n) { (j.f)(unsafe { &mut *j.v.add(k) }); }
        }
    }
    let count = v.len() / min.max(1);
    let threads = if count < 2 { 1 } else { cpus().min(count) };
    if threads < 2 { v.iter_mut().for_each(f); return; }
    // Threads do not survive fork.
    static PID: AtomicU32 = AtomicU32::new(0);
    let pid = unsafe { crate::sys::getpid() } as u32;
    if PID.load(Relaxed) != pid && PID.compare_exchange(0, pid, Relaxed, Relaxed).is_err_and(|old| old != pid) { v.iter_mut().for_each(f); return; }
    let job = Job { step: (v.len() / (threads * 8)).clamp(1, 32), next: AtomicUsize::new(0), v: v.as_mut_ptr(), n: v.len(), f };
    let arg = &job as *const _ as usize;
    let mut hired = 0u64;
    for (i, h) in TEAM.iter().enumerate() {
        if h.start(work::<T>, arg) { hired |= 1 << i; } else if h.state.load(Relaxed) == NEW { break; }
        if hired.count_ones() as usize + 1 >= threads { break; }
    }
    work::<T>(arg);
    while hired != 0 {
        TEAM[hired.trailing_zeros() as usize].join();
        hired &= hired - 1;
    }
}
/// Processors this process may use.
pub fn cpus() -> usize {
    let mut m = [0u64; 128];
    let n = unsafe { rt::call(204, 0, 1024, m.as_mut_ptr() as usize, 0, 0, 0) };
    if n <= 0 { 1 } else { m[..n as usize / 8].iter().map(|w| w.count_ones() as usize).sum() }
}
