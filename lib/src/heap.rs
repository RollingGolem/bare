// Allocator without headers or locks: sizes come from Layout, and every thread has its own heap.
// Up to 512 bytes: 16-byte classes. Up to 128 KB: four classes per doubling. Above that: whole pages from mmap,
// with a few freed blocks kept, because faulting fresh pages in costs more than anything else here.
use crate::rt;
use alloc::alloc::{GlobalAlloc, Layout};
use core::{ptr::{addr_of, addr_of_mut, null_mut}, sync::atomic::{AtomicBool, AtomicPtr, Ordering::{Acquire, Relaxed, Release}}};

pub struct Alloc;

/// Large buffers get their own mmap. Include the last page so mremap can grow it.
pub fn large_pages(data: &mut alloc::vec::Vec<u8>) {
    if data.capacity() >= 2 << 20 {
        unsafe { rt::call(28, data.as_mut_ptr() as usize, data.capacity(), 14, 0, 0, 0); } // MADV_HUGEPAGE
    }
}

const SMALL: usize = 512;
const MAX: usize = 128 << 10;
const CLASSES: usize = 33 + 8 * 4;
const KEEP: usize = 8;
const KEEP_MAX: usize = 4 << 20;
/// One thread's free blocks. A block may be freed by another thread than the one that got it.
#[repr(C)]
pub struct Heap { /** The address of this struct, for reading at fs:0. */ me: usize, free: [*mut u8; CLASSES], /** Bytes in each list, about. */ held: [u32; CLASSES], errno: i32, cur: usize, end: usize, chunk: usize, kept: [(*mut u8, usize); KEEP] }
#[repr(C, align(16))]
struct First([u8; 48 << 10]);
static mut FIRST: First = First([0; 48 << 10]);
static mut MAIN: Heap = Heap { me: 0, free: [null_mut(); CLASSES], held: [0; CLASSES], errno: 0, cur: 0, end: 0, chunk: 128 << 10, kept: [(null_mut(), 0); KEEP] };
/// Lists that a thread had too much of, for any that has none. The second word of a list's first block leads to the next list.
static SPARE: [AtomicPtr<u8>; CLASSES] = [const { AtomicPtr::new(null_mut()) }; CLASSES];
static LOCK: AtomicBool = AtomicBool::new(false);
const SHARE: u32 = 12 << 10;
fn spare<R>(c: usize, f: impl FnOnce(&AtomicPtr<u8>) -> R) -> R {
    while LOCK.swap(true, Acquire) { core::hint::spin_loop(); }
    let r = f(&SPARE[c]);
    LOCK.store(false, Release);
    r
}
static THREADED: AtomicBool = AtomicBool::new(false);
/// Makes h, which is zeroed or the main heap, the calling thread's.
unsafe fn adopt(h: *mut Heap) { (*h).me = h as usize; if (*h).chunk == 0 { (*h).chunk = 128 << 10; } if rt::call(158, 0x1002, h as usize, 0, 0, 0, 0) != 0 { crate::sys::_exit(127); } } // arch_prctl, SET_FS
/// Before the first thread starts.
pub unsafe fn share() { if !THREADED.load(Relaxed) { adopt(addr_of_mut!(MAIN)); THREADED.store(true, Relaxed); } }
/// First thing on a new thread, with a zeroed h.
pub unsafe fn start(h: *mut Heap) { adopt(h) }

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
// Small blocks are 16-byte aligned. Over-aligned requests need their own pages.
#[cold]
unsafe fn aligned(l: Layout) -> *mut u8 {
    let n = pages(l.size());
    let extra = l.align().saturating_sub(4096);
    let Some(size) = n.checked_add(extra) else { return null_mut() };
    let p = map(size);
    if p.is_null() || extra == 0 { return p; }
    let before = p.addr().wrapping_neg() & (l.align() - 1);
    if before != 0 { unmap(p, before); }
    if before < extra { unmap(p.add(before + n), extra - before); }
    p.add(before)
}

impl Heap {
    #[cold]
    unsafe fn refill(&mut self, c: usize, n: usize) -> *mut u8 {
        let p = if SPARE[c].load(Relaxed).is_null() { null_mut() } else { spare(c, |s| { let p = s.load(Relaxed); if !p.is_null() { s.store(*(p as *mut *mut u8).add(1), Relaxed); } p }) };
        if !p.is_null() { self.free[c] = *(p as *mut *mut u8); self.held[c] = SHARE / 2; return p; }
        if self.cur == 0 && addr_of!(*self) == addr_of!(MAIN) { self.cur = addr_of!(FIRST) as usize; self.end = self.cur + (48 << 10); }
        if self.cur + n > self.end {
            // Hand the rest of the old chunk to the free lists.
            while self.end - self.cur >= 16 { let l = (self.end - self.cur).min(SMALL); let p = self.cur as *mut u8; let c = l >> 4; *(p as *mut *mut u8) = self.free[c]; self.free[c] = p; self.cur += c << 4; }
            let size = self.chunk.max(n);
            let p = map(size) as usize;
            if p == 0 { self.cur = self.end; return null_mut(); }
            self.cur = p;
            self.end = p + size;
            self.chunk = (self.chunk * 2).min(1 << 20);
        }
        self.cur += n;
        (self.cur - n) as *mut u8
    }
    #[cold]
    unsafe fn share(&mut self, c: usize) {
        self.held[c] = 0;
        if !THREADED.load(Relaxed) { return; }
        let p = core::mem::replace(&mut self.free[c], null_mut());
        spare(c, |s| { *(p as *mut *mut u8).add(1) = s.load(Relaxed); s.store(p, Relaxed); });
    }
    /// A large block, and whether it is known to be zero.
    unsafe fn big(&mut self, n: usize) -> (*mut u8, bool) {
        let n = pages(n);
        let mut best = KEEP;
        for i in 0..KEEP { let k = self.kept[i].1; if k >= n && (best == KEEP || k < self.kept[best].1) { best = i; } }
        if best < KEEP {
            let (p, k) = self.kept[best];
            self.kept[best] = (null_mut(), 0);
            if k > n { unmap(p.add(n), k - n); }
            return (p, false);
        }
        (map(n), true)
    }
    unsafe fn free_big(&mut self, p: *mut u8, n: usize) {
        let n = pages(n);
        let mut total = n;
        let mut low = 0;
        for i in 0..KEEP { total += self.kept[i].1; if self.kept[i].1 < self.kept[low].1 { low = i; } }
        if total > KEEP_MAX || self.kept[low].1 >= n { return unmap(p, n); }
        if self.kept[low].1 != 0 { unmap(self.kept[low].0, self.kept[low].1); }
        self.kept[low] = (p, n);
    }
    #[inline]
    unsafe fn get(&mut self, l: Layout) -> *mut u8 {
        if l.align() > 16 { return aligned(l); }
        if l.size() > MAX { return self.big(l.size()).0; }
        let (c, n) = class(l.size());
        let p = self.free[c];
        if !p.is_null() { self.free[c] = *(p as *mut *mut u8); self.held[c] = self.held[c].saturating_sub(n as u32); return p; }
        if self.cur + n > self.end || self.cur == 0 || !SPARE[c].load(Relaxed).is_null() { return self.refill(c, n); }
        self.cur += n;
        (self.cur - n) as *mut u8
    }
    #[inline]
    unsafe fn put(&mut self, p: *mut u8, l: Layout) {
        if l.align() > 16 { return unmap(p, pages(l.size())); }
        if l.size() > MAX { return self.free_big(p, l.size()); }
        let (c, n) = class(l.size());
        *(p as *mut *mut u8) = self.free[c];
        self.free[c] = p;
        self.held[c] += n as u32;
        if self.held[c] > SHARE { self.share(c); }
    }
    unsafe fn get_zeroed(&mut self, l: Layout) -> *mut u8 {
        if l.align() > 16 { return aligned(l); }
        if l.size() > MAX { let (p, z) = self.big(l.size()); if !z && !p.is_null() { core::ptr::write_bytes(p, 0, l.size()); } return p; }
        let p = self.get(l);
        if !p.is_null() { core::ptr::write_bytes(p, 0, l.size()); }
        p
    }
    unsafe fn resize(&mut self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if l.align() <= 16 && l.size() > MAX && n > MAX {
            if pages(l.size()) == pages(n) { return p; }
            let r = rt::call(25, p as usize, pages(l.size()), pages(n), 1, 0, 0); // mremap, MAYMOVE
            return if r as usize > -4096isize as usize { null_mut() } else { r as *mut u8 };
        }
        if l.align() <= 16 && l.size() <= MAX && n <= MAX && class(l.size()).0 == class(n).0 { return p; }
        let Ok(layout) = Layout::from_size_align(n, l.align()) else { return null_mut() };
        let q = self.get(layout);
        if !q.is_null() { core::ptr::copy_nonoverlapping(p, q, l.size().min(n)); self.put(p, l); }
        q
    }
}
/// The calling thread's heap.
#[inline(always)]
unsafe fn local() -> *mut Heap {
    if !THREADED.load(Relaxed) { return addr_of_mut!(MAIN); }
    let h: *mut Heap;
    core::arch::asm!("mov {}, fs:[0]", out(reg) h, options(nostack, readonly, preserves_flags));
    h
}
pub(crate) unsafe fn errno() -> *mut i32 { addr_of_mut!((*local()).errno) }
unsafe impl GlobalAlloc for Alloc {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { (*local()).get(l) }
    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { (*local()).put(p, l) }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 { (*local()).get_zeroed(l) }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 { (*local()).resize(p, l, n) }
}

/// Return cached mappings before a phase that needs different sizes.
pub fn trim() {
    unsafe {
        for (p, n) in &mut (*local()).kept {
            if *n != 0 { unmap(*p, *n); *p = null_mut(); *n = 0; }
        }
    }
}
