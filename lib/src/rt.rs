// Program entry, raw system calls and memory primitives: what a C library would provide. x86-64 Linux, SSE2 only.
use core::arch::{asm, global_asm, x86_64::*};
use core::ffi::c_void;

pub static mut ERRNO: i32 = 0;
pub static mut ENVP: *const *const u8 = core::ptr::null();

global_asm!(
    ".globl _start", "_start:", "xor ebp, ebp", "mov rdi, rsp", "and rsp, -16", "call {start}", "ud2",
    ".globl rt_sigreturn", "rt_sigreturn:", "mov eax, 15", "syscall",
    // rt_clone(f, stack, flags, arg): the child runs f(arg) on its own stack, then exits with its result.
    ".globl rt_clone", "rt_clone:", "and rsi, -16", "sub rsi, 16", "mov [rsi], rdi", "mov [rsi+8], rcx", "mov edi, edx",
    "xor edx, edx", "xor r10d, r10d", "xor r8d, r8d", "mov eax, 56", "syscall", "test rax, rax", "jnz 2f",
    "xor ebp, ebp", "pop rax", "pop rdi", "call rax", "mov edi, eax", "mov eax, 231", "syscall", "2:", "ret",
    start = sym start);
extern "C" {
    pub fn rt_sigreturn();
    pub fn rt_clone(f: extern "C" fn(*mut c_void) -> i32, stack: *mut c_void, flags: i32, arg: *mut c_void) -> isize;
}
unsafe extern "C" fn start(sp: *const usize) -> ! {
    let argc = *sp;
    let argv = sp.add(1) as *const *const u8;
    ENVP = argv.add(argc + 1);
    extern "Rust" { fn bare_main(argc: i32, argv: *const *const u8, envp: *const *const u8) -> i32; }
    crate::sys::_exit(bare_main(argc as i32, argv, ENVP))
}

#[inline]
pub unsafe fn call(n: usize, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize) -> isize {
    let r: isize;
    asm!("syscall", inlateout("rax") n as isize => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, in("r9") f,
        lateout("rcx") _, lateout("r11") _, options(nostack));
    r
}
/// Turns a kernel result into the C convention: -1 with errno set.
#[inline]
pub unsafe fn ret(r: isize) -> isize { if r as usize > -4096isize as usize { ERRNO = -r as i32; -1 } else { r } }
pub fn getenv(name: &[u8]) -> Option<&'static [u8]> {
    unsafe {
        let mut e = ENVP;
        while !e.is_null() && !(*e).is_null() {
            let s = core::slice::from_raw_parts(*e, strlen(*e));
            if s.len() > name.len() && s[name.len()] == b'=' && s.starts_with(name) { return Some(&s[name.len() + 1..]); }
            e = e.add(1);
        }
        None
    }
}

// ---- memory ----
// Explicit loads and stores, so the compiler can't turn these loops back into calls to themselves.
#[inline(always)] unsafe fn ld(p: *const u8) -> __m128i { _mm_loadu_si128(p as *const __m128i) }
#[inline(always)] unsafe fn st(p: *mut u8, v: __m128i) { _mm_storeu_si128(p as *mut __m128i, v) }
#[inline(always)] unsafe fn r8(p: *const u8) -> u64 { (p as *const u64).read_unaligned() }
#[inline(always)] unsafe fn r4(p: *const u8) -> u32 { (p as *const u32).read_unaligned() }
#[inline(always)] unsafe fn r2(p: *const u8) -> u16 { (p as *const u16).read_unaligned() }

#[no_mangle]
pub unsafe extern "C" fn memcpy(d: *mut u8, s: *const u8, n: usize) -> *mut u8 { memmove(d, s, n) }
#[no_mangle]
pub unsafe extern "C" fn memmove(d: *mut u8, s: *const u8, n: usize) -> *mut u8 {
    if n <= 16 {
        if n >= 8 { let (a, b) = (r8(s), r8(s.add(n - 8))); (d as *mut u64).write_unaligned(a); (d.add(n - 8) as *mut u64).write_unaligned(b); }
        else if n >= 4 { let (a, b) = (r4(s), r4(s.add(n - 4))); (d as *mut u32).write_unaligned(a); (d.add(n - 4) as *mut u32).write_unaligned(b); }
        else if n >= 2 { let (a, b) = (r2(s), r2(s.add(n - 2))); (d as *mut u16).write_unaligned(a); (d.add(n - 2) as *mut u16).write_unaligned(b); }
        else if n == 1 { *d = *s; }
        return d;
    }
    if n <= 32 { let (a, b) = (ld(s), ld(s.add(n - 16))); st(d, a); st(d.add(n - 16), b); return d; }
    if (d as usize).wrapping_sub(s as usize) >= n {
        if n >= 1024 && (s as usize).wrapping_sub(d as usize) >= 64 {
            asm!("rep movsb", inout("rcx") n => _, inout("rdi") d => _, inout("rsi") s => _, options(nostack, preserves_flags));
            return d;
        }
        let tail = ld(s.add(n - 16));
        let mut i = 0;
        while i + 64 < n { let (a, b, c, e) = (ld(s.add(i)), ld(s.add(i + 16)), ld(s.add(i + 32)), ld(s.add(i + 48))); st(d.add(i), a); st(d.add(i + 16), b); st(d.add(i + 32), c); st(d.add(i + 48), e); i += 64; }
        while i + 16 < n { st(d.add(i), ld(s.add(i))); i += 16; }
        st(d.add(n - 16), tail);
    } else {
        let head = ld(s);
        let mut i = n;
        while i > 64 { let (a, b, c, e) = (ld(s.add(i - 16)), ld(s.add(i - 32)), ld(s.add(i - 48)), ld(s.add(i - 64))); st(d.add(i - 16), a); st(d.add(i - 32), b); st(d.add(i - 48), c); st(d.add(i - 64), e); i -= 64; }
        while i > 16 { st(d.add(i - 16), ld(s.add(i - 16))); i -= 16; }
        st(d, head);
    }
    d
}
#[no_mangle]
pub unsafe extern "C" fn memset(d: *mut u8, c: i32, n: usize) -> *mut u8 {
    let w = (c as u8 as u64).wrapping_mul(0x0101010101010101);
    if n < 16 {
        if n >= 8 { (d as *mut u64).write_unaligned(w); (d.add(n - 8) as *mut u64).write_unaligned(w); }
        else if n >= 4 { (d as *mut u32).write_unaligned(w as u32); (d.add(n - 4) as *mut u32).write_unaligned(w as u32); }
        else if n >= 2 { (d as *mut u16).write_unaligned(w as u16); (d.add(n - 2) as *mut u16).write_unaligned(w as u16); }
        else if n == 1 { *d = c as u8; }
        return d;
    }
    if n >= 2048 { asm!("rep stosb", inout("rcx") n => _, inout("rdi") d => _, in("al") c as u8, options(nostack, preserves_flags)); return d; }
    let v = _mm_set1_epi8(c as i8);
    let mut i = 0;
    while i + 16 < n { st(d.add(i), v); i += 16; }
    st(d.add(n - 16), v);
    d
}
#[no_mangle]
pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    let mut i = 0;
    while i + 16 <= n {
        let m = _mm_movemask_epi8(_mm_cmpeq_epi8(ld(a.add(i)), ld(b.add(i)))) as u32 ^ 0xffff;
        if m != 0 { let k = i + m.trailing_zeros() as usize; return *a.add(k) as i32 - *b.add(k) as i32; }
        i += 16;
    }
    if i + 8 <= n {
        let (x, y) = (r8(a.add(i)), r8(b.add(i)));
        if x != y { return if x.swap_bytes() < y.swap_bytes() { -1 } else { 1 }; }
        i += 8;
    }
    while i < n { let (x, y) = (*a.add(i), *b.add(i)); if x != y { return x as i32 - y as i32; } i += 1; }
    0
}
#[no_mangle]
pub unsafe extern "C" fn bcmp(a: *const u8, b: *const u8, n: usize) -> i32 { memcmp(a, b, n) }
/// Aligned loads never cross into an unmapped page, so reading around the string is safe.
#[no_mangle]
pub unsafe extern "C" fn strlen(p: *const u8) -> usize {
    let z = _mm_setzero_si128();
    let off = p as usize & 15;
    let mut q = p.sub(off);
    let mut m = (_mm_movemask_epi8(_mm_cmpeq_epi8(_mm_load_si128(q as *const __m128i), z)) as u32) >> off << off;
    while m == 0 { q = q.add(16); m = _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_load_si128(q as *const __m128i), z)) as u32; }
    q as usize + m.trailing_zeros() as usize - p as usize
}
pub fn memchr(h: &[u8], c: u8) -> Option<usize> {
    unsafe {
        let (p, n) = (h.as_ptr(), h.len());
        let v = _mm_set1_epi8(c as i8);
        let eq = |i: usize| _mm_cmpeq_epi8(ld(p.add(i)), v);
        let mut i = 0;
        if n >= 16 {
            while i + 64 <= n {
                let (a, b, c, d) = (eq(i), eq(i + 16), eq(i + 32), eq(i + 48));
                if _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(a, b), _mm_or_si128(c, d))) != 0 {
                    let m = _mm_movemask_epi8(a) as u64 | (_mm_movemask_epi8(b) as u64) << 16 | (_mm_movemask_epi8(c) as u64) << 32 | (_mm_movemask_epi8(d) as u64) << 48;
                    return Some(i + m.trailing_zeros() as usize);
                }
                i += 64;
            }
            while i < n {
                let k = i.min(n - 16);
                let m = _mm_movemask_epi8(eq(k)) as u32;
                if m != 0 { return Some(k + m.trailing_zeros() as usize); }
                i += 16;
            }
            return None;
        }
        while i < n { if *p.add(i) == c { return Some(i); } i += 1; }
        None
    }
}
pub fn memrchr(h: &[u8], c: u8) -> Option<usize> {
    unsafe {
        let (p, mut n) = (h.as_ptr(), h.len());
        let v = _mm_set1_epi8(c as i8);
        while n >= 16 {
            let m = _mm_movemask_epi8(_mm_cmpeq_epi8(ld(p.add(n - 16)), v)) as u32;
            if m != 0 { return Some(n - 16 + 31 - m.leading_zeros() as usize); }
            n -= 16;
        }
        while n > 0 { n -= 1; if *p.add(n) == c { return Some(n); } }
        None
    }
}
/// How many times a byte occurs.
pub fn count(h: &[u8], c: u8) -> usize {
    unsafe {
        let (v, z) = (_mm_set1_epi8(c as i8), _mm_setzero_si128());
        let (mut p, end) = (h.as_ptr(), h.as_ptr().add(h.len()));
        let mut sum = z;
        while end as usize - p as usize >= 64 {
            // Byte counters hold up to 255 matches.
            let stop = p.add(((end as usize - p as usize) / 64).min(63) * 64);
            let mut s = z;
            while p < stop {
                let eq = |k: usize| _mm_cmpeq_epi8(ld(p.add(k)), v);
                s = _mm_sub_epi8(s, _mm_add_epi8(_mm_add_epi8(eq(0), eq(16)), _mm_add_epi8(eq(32), eq(48))));
                p = p.add(64);
            }
            sum = _mm_add_epi64(sum, _mm_sad_epu8(s, z));
        }
        let mut n = (_mm_cvtsi128_si64(sum) + _mm_cvtsi128_si64(_mm_unpackhi_epi64(sum, sum))) as usize;
        while p < end { n += (*p == c) as usize; p = p.add(1); }
        n
    }
}
/// Substring search: candidates must match the needle's first and last bytes, 16 positions at a time.
pub fn memmem(h: &[u8], x: &[u8]) -> Option<usize> {
    let k = x.len();
    if k == 0 { return Some(0); }
    if h.len() < k { return None; }
    if k == 1 { return memchr(h, x[0]); }
    unsafe {
        let p = h.as_ptr();
        let last = h.len() - k; // final candidate
        let (a, b) = (_mm_set1_epi8(x[0] as i8), _mm_set1_epi8(x[k - 1] as i8));
        let mut i = 0;
        while i + 16 + k - 1 <= h.len() {
            let mut m = _mm_movemask_epi8(_mm_and_si128(_mm_cmpeq_epi8(ld(p.add(i)), a), _mm_cmpeq_epi8(ld(p.add(i + k - 1)), b))) as u32;
            while m != 0 {
                let j = i + m.trailing_zeros() as usize;
                if memcmp(p.add(j), x.as_ptr(), k) == 0 { return Some(j); }
                m &= m - 1;
            }
            i += 16;
        }
        while i <= last { if h[i] == x[0] && memcmp(p.add(i), x.as_ptr(), k) == 0 { return Some(i); } i += 1; }
        None
    }
}
