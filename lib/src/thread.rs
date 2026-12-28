// Threads without a C library: they run until the process exits, and wait on futexes.
use crate::{heap, rt};
use core::{cell::UnsafeCell, ffi::c_void, ptr::addr_of_mut, sync::atomic::{AtomicBool, AtomicU32, Ordering::*}};

const STACK: usize = 1 << 20;
// A guard page separates the stack from the thread's heap metadata.
const PAGE: usize = 4096;
#[repr(C)]
struct Start<T: 'static> { heap: heap::Heap, f: fn(&'static T), arg: &'static T }
extern "C" fn start<T: Sync + 'static>(p: *mut c_void) -> i32 {
    // spawn initialized the arguments in the first page. Only this thread owns the zeroed heap.
    let (f, arg) = unsafe {
        let s = p.cast::<Start<T>>();
        heap::start(addr_of_mut!((*s).heap));
        ((*s).f, (*s).arg)
    };
    f(arg);
    loop { unsafe { rt::call(60, 0, 0, 0, 0, 0, 0); } } // exit just this thread
}
/// Start a worker whose inputs outlive every caller. Fall back to serial work on failure.
pub(crate) fn spawn<T: Sync>(f: fn(&'static T), arg: &'static T) -> bool {
    const SIZE: usize = 2 * PAGE + STACK;
    const { assert!(size_of::<Start<T>>() <= PAGE) }
    unsafe {
        heap::share();
        let p = rt::call(9, 0, SIZE, 3, 0x20022, usize::MAX, 0); // MAP_PRIVATE|ANONYMOUS|STACK
        if p < 0 { return false; }
        let s = p as *mut Start<T>;
        addr_of_mut!((*s).f).write(f);
        addr_of_mut!((*s).arg).write(arg);
        // CLONE_VM|FS|FILES|SIGHAND|THREAD|SYSVSEM
        if rt::call(10, p as usize + PAGE, PAGE, 0, 0, 0, 0) == 0 &&
            rt::rt_clone(start::<T>, (p as usize + SIZE) as *mut c_void, 0x50f00, s.cast()) > 0 { return true; }
        rt::call(11, p as usize, SIZE, 0, 0, 0, 0);
        false
    }
}
/// Something that one thread at a time may touch, for a moment.
pub struct Lock<T>(AtomicBool, UnsafeCell<T>);
// The acquire/release pair transfers exclusive access to a Send value.
unsafe impl<T: Send> Sync for Lock<T> {}
impl<T> Lock<T> {
    pub const fn new(t: T) -> Self { Lock(AtomicBool::new(false), UnsafeCell::new(t)) }
    /// A signal handler must never spin on the interrupted thread.
    pub fn try_with<R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        if self.0.swap(true, Acquire) { None } else { Some(self.locked(f)) }
    }
    #[inline]
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut n = 0;
        while self.0.swap(true, Acquire) {
            // The holder may have lost its processor: sched_yield.
            while self.0.load(Relaxed) { n += 1; if n < 200 { core::hint::spin_loop() } else { unsafe { rt::call(24, 0, 0, 0, 0, 0, 0) }; } }
        }
        self.locked(f)
    }
    // Private callers hold the acquire lock. Bare aborts on panic.
    #[inline]
    fn locked<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let r = f(unsafe { &mut *self.1.get() });
        self.0.store(false, Release);
        r
    }
}
/// Sleeps while a is v.
pub fn wait(a: &AtomicU32, v: u32) { unsafe { rt::call(202, a as *const _ as usize, 128, v as usize, 0, 0, 0); } }
pub fn wake(a: &AtomicU32, n: u32) { unsafe { rt::call(202, a as *const _ as usize, 129, n as usize, 0, 0, 0); } }
// Only the reserver writes the job. WORK publishes it, DONE releases its borrowed data.
struct Helper { state: AtomicU32, job: Lock<Option<(fn(usize), usize)>> }
const NEW: u32 = 0;
const IDLE: u32 = 1;
const RESERVED: u32 = 2;
const WORK: u32 = 3;
const DONE: u32 = 4;
static TEAM: [Helper; 63] = [const { Helper { state: AtomicU32::new(NEW), job: Lock::new(None) } }; 63];
impl Helper {
    fn start(&'static self, f: fn(usize), arg: usize) -> bool {
        let was = self.state.load(Relaxed);
        if was > IDLE || self.state.compare_exchange(was, RESERVED, Acquire, Relaxed).is_err() { return false; }
        self.job.with(|j| *j = Some((f, arg)));
        self.state.store(WORK, Release);
        if was == NEW {
            if !spawn(Self::run, self) { self.state.store(NEW, Release); return false; }
        } else { wake(&self.state, 1); }
        true
    }
    fn run(h: &'static Helper) {
        loop {
            let state = h.state.load(Acquire);
            if state != WORK { wait(&h.state, state); continue; }
            let (f, arg) = h.job.with(|j| j.take().unwrap());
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
    struct Job<'a, T> { step: usize, v: Lock<&'a mut [T]>, f: &'a (dyn Fn(&mut T) + Sync) }
    fn work<T>(arg: usize) {
        // All hired helpers join below before the borrowed job leaves scope.
        let j = unsafe { &*(arg as *const Job<T>) };
        loop {
            let part = j.v.with(|v| v.split_off_mut(..j.step.min(v.len())).unwrap());
            if part.is_empty() { return; }
            part.iter_mut().for_each(j.f);
        }
    }
    let count = v.len() / min.max(1);
    let threads = if count < 2 { 1 } else { cpus().min(count) };
    if threads < 2 { v.iter_mut().for_each(f); return; }
    // Threads do not survive fork.
    static PID: AtomicU32 = AtomicU32::new(0);
    let pid = crate::sys::getpid() as u32;
    if PID.load(Relaxed) != pid && PID.compare_exchange(0, pid, Relaxed, Relaxed).is_err_and(|old| old != pid) { v.iter_mut().for_each(f); return; }
    let job = Job { step: (v.len() / (threads * 8)).clamp(1, 32), v: Lock::new(v), f };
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
