// Allocator without headers: sizes come from Layout. Alloc<true> takes a lock once THREADED is set.
// Up to 512 bytes: 16-byte classes. Up to 128 KB: four classes per doubling. Above that: whole pages from mmap,
// with a few freed blocks kept, because faulting fresh pages in costs more than anything else here.
use crate::rt;
use alloc::alloc::{GlobalAlloc, Layout};
use core::{ptr::null_mut, sync::atomic::{AtomicBool, Ordering::*}};

pub struct Alloc<const LOCK: bool>;
/// Set before starting the first thread.
pub static THREADED: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
const SMALL: usize = 512;
const MAX: usize = 128 << 10;
const CLASSES: usize = 33 + 8 * 4;
const KEEP: usize = 8;
const KEEP_MAX: usize = 32 << 20;
#[repr(C, align(16))]
struct First([u8; 48 << 10]);
static mut FIRST: First = First([0; 48 << 10]);
static mut FREE: [*mut u8; CLASSES] = [null_mut(); CLASSES];
static mut CUR: usize = 0;
static mut END: usize = 0;
static mut CHUNK: usize = 128 << 10;
static mut KEPT: [(*mut u8, usize); KEEP] = [(null_mut(), 0); KEEP];

/// (class, block size) for a size up to MAX.
#[inline]
fn class(n: usize) -> (usize, usize) {
    if n <= SMALL { let c = (n + 15) >> 4; return (c, c << 4); }
    let b = usize::BITS as usize - 1 - (n - 1).leading_zeros() as usize; // 2^b < n <= 2^(b+1), b >= 9
    let q = 1usize << (b - 2);
    let k = (n - 1 - (1 << b)) / q;
    (33 + (b - 9) * 4 + k, (1 << b) + (k + 1) * q)
}
fn pages(n: usize) -> usize { (n + 4095) & !4095 }
unsafe fn map(n: usize) -> *mut u8 {
    let r = rt::call(9, 0, n, 3, 0x22, usize::MAX, 0); // PROT_READ|WRITE, MAP_PRIVATE|ANONYMOUS
    if r as usize > -4096isize as usize { null_mut() } else { r as *mut u8 }
}
unsafe fn unmap(p: *mut u8, n: usize) { rt::call(11, p as usize, n, 0, 0, 0, 0); }
#[cold]
unsafe fn refill(n: usize) -> *mut u8 {
    if CUR == 0 { CUR = core::ptr::addr_of!(FIRST) as usize; END = CUR + (48 << 10); }
    if CUR + n > END {
        // Hand the rest of the old chunk to the free lists.
        while END - CUR >= 16 { let l = (END - CUR).min(SMALL); let p = CUR as *mut u8; let c = l >> 4; *(p as *mut *mut u8) = FREE[c]; FREE[c] = p; CUR += c << 4; }
        let size = CHUNK.max(n);
        let p = map(size) as usize;
        if p == 0 { CUR = END; return null_mut(); }
        CUR = p;
        END = p + size;
        CHUNK = (CHUNK * 2).min(1 << 20);
    }
    CUR += n;
    (CUR - n) as *mut u8
}
/// A large block, and whether it is known to be zero.
unsafe fn big(n: usize) -> (*mut u8, bool) {
    let n = pages(n);
    let mut best = KEEP;
    for i in 0..KEEP { let k = KEPT[i].1; if k >= n && (best == KEEP || k < KEPT[best].1) { best = i; } }
    if best < KEEP {
        let (p, k) = KEPT[best];
        KEPT[best] = (null_mut(), 0);
        if k > n { unmap(p.add(n), k - n); }
        return (p, false);
    }
    (map(n), true)
}
unsafe fn free_big(p: *mut u8, n: usize) {
    let n = pages(n);
    let mut total = n;
    let mut low = 0;
    for i in 0..KEEP { total += KEPT[i].1; if KEPT[i].1 < KEPT[low].1 { low = i; } }
    if total > KEEP_MAX || KEPT[low].1 >= n { return unmap(p, n); }
    if KEPT[low].1 != 0 { unmap(KEPT[low].0, KEPT[low].1); }
    KEPT[low] = (p, n);
}
// Every alignment our programs ask for is at most 16.
#[inline]
unsafe fn get(l: Layout) -> *mut u8 {
    if l.size() > MAX { return big(l.size()).0; }
    let (c, n) = class(l.size());
    let p = FREE[c];
    if !p.is_null() { FREE[c] = *(p as *mut *mut u8); return p; }
    if CUR + n > END || CUR == 0 { return refill(n); }
    CUR += n;
    (CUR - n) as *mut u8
}
#[inline]
unsafe fn put(p: *mut u8, l: Layout) {
    if l.size() > MAX { return free_big(p, l.size()); }
    let (c, _) = class(l.size());
    *(p as *mut *mut u8) = FREE[c];
    FREE[c] = p;
}
unsafe fn get_zeroed(l: Layout) -> *mut u8 {
    if l.size() > MAX { let (p, z) = big(l.size()); if !z && !p.is_null() { core::ptr::write_bytes(p, 0, l.size()); } return p; }
    let p = get(l);
    if !p.is_null() { core::ptr::write_bytes(p, 0, l.size()); }
    p
}
unsafe fn resize(p: *mut u8, l: Layout, n: usize) -> *mut u8 {
    if l.size() > MAX && n > MAX {
        if pages(l.size()) == pages(n) { return p; }
        let r = rt::call(25, p as usize, pages(l.size()), pages(n), 1, 0, 0); // mremap, MAYMOVE
        return if r as usize > -4096isize as usize { null_mut() } else { r as *mut u8 };
    }
    if l.size() <= MAX && n <= MAX && class(l.size()).0 == class(n).0 { return p; }
    let q = get(Layout::from_size_align_unchecked(n, l.align()));
    if !q.is_null() { core::ptr::copy_nonoverlapping(p, q, l.size().min(n)); put(p, l); }
    q
}
#[inline]
unsafe fn held<const LOCK: bool, T>(f: impl FnOnce() -> T) -> T {
    if !LOCK || !THREADED.load(Relaxed) { return f(); }
    let mut n = 0;
    while BUSY.swap(true, Acquire) { while BUSY.load(Relaxed) { n += 1; if n < 200 { core::hint::spin_loop() } else { rt::call(24, 0, 0, 0, 0, 0, 0); } } } // sched_yield
    let r = f();
    BUSY.store(false, Release);
    r
}
unsafe impl<const LOCK: bool> GlobalAlloc for Alloc<LOCK> {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { held::<LOCK, _>(|| get(l)) }
    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { held::<LOCK, _>(|| put(p, l)) }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 { held::<LOCK, _>(|| get_zeroed(l)) }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 { held::<LOCK, _>(|| resize(p, l, n)) }
}
