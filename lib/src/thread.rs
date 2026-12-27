// Threads without a C library: they run until the process exits, and wait on futexes.
use crate::{heap, rt};
use core::{cell::UnsafeCell, ffi::c_void, ptr::addr_of_mut, sync::atomic::{AtomicBool, AtomicU32, Ordering::*}};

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
        rt::rt_clone(start, (p as *mut u8).add(STACK) as *mut c_void, 0x50f00, s as *mut c_void) > 0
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
/// Processors this process may use.
pub fn cpus() -> usize {
    let mut m = [0u64; 128];
    let n = unsafe { rt::call(204, 0, 1024, m.as_mut_ptr() as usize, 0, 0, 0) };
    if n <= 0 { 1 } else { m.iter().map(|w| w.count_ones() as usize).sum() }
}
