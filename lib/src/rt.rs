// Program entry, raw system calls and memory primitives: what a C library would provide. x86-64 Linux; AVX where the processor has it.
use core::arch::{asm, global_asm, x86_64::*};
use core::ffi::{c_void, CStr};
use crate::simd::{load16, load32};

use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicU8, Ordering::Relaxed};

static ENVP: AtomicPtr<*const u8> = AtomicPtr::new(core::ptr::null_mut());

global_asm!(
    ".globl _start", "_start:", "xor ebp, ebp",
    "lea rdi, [rip + __ehdr_start]", "lea rsi, [rip + __bare_relr]", "lea rdx, [rip + __bare_relr_end]",
    "lea rcx, [rip + __bare_ro]", "lea r8, [rip + __bare_rw]", "lea r9, [rip + __bare_end]",
    "call {relocate}", "mov rdi, rsp", "and rsp, -16", "call {start}", "ud2",
    ".globl rt_sigreturn", "rt_sigreturn:", "mov eax, 15", "syscall",
    // rt_clone(f, stack, flags, arg): the child runs f(arg) on its own stack, then exits with its result.
    ".globl rt_clone", "rt_clone:", "and rsi, -16", "sub rsi, 16", "mov [rsi], rdi", "mov [rsi+8], rcx", "mov edi, edx",
    "xor edx, edx", "xor r10d, r10d", "xor r8d, r8d", "mov eax, 56", "syscall", "test rax, rax", "jnz 2f",
    "xor ebp, ebp", "pop rax", "pop rdi", "call rax", "mov edi, eax", "mov eax, 231", "syscall", "2:", "ret",
    relocate = sym relocate, start = sym start);
extern "C" {
    pub fn rt_sigreturn();
    pub fn rt_clone(f: extern "C" fn(*mut c_void) -> i32, stack: *mut c_void, flags: i32, arg: *mut c_void) -> isize;
}
// The kernel maps a static PIE without a loader. Only the linker can describe
// these two spans. _start calls once, before any Rust static or GOT access.
unsafe extern "C" fn relocate(base: usize, first: usize, last: usize, ro: usize, rw: usize, end: usize) {
    let relr = core::slice::from_raw_parts(first as *const usize, (last - first) / 8);
    let data = core::slice::from_raw_parts_mut(ro as *mut usize, (end - ro) / 8);
    let page = ro & !4095;
    // Prefault private copies in one syscall. Older kernels can fault on demand.
    if rw - page >= 4 * 4096 { call(28, page, rw - page, 23, 0, 0, 0); } // MADV_POPULATE_WRITE
    if apply_relr(relr, data, base, ro - base).is_none() || call(10, page, rw - page, 1, 0, 0, 0) != 0 {
        // Never start a tool with incomplete relocations or writable RELRO.
        loop { call(231, 127, 0, 0, 0, 0, 0); }
    }
    // Also prevent remapping the image through RELRO on kernels with mseal.
    call(462, base, rw - base, 0, 0, 0, 0);
}

// ELF64 RELR alternates byte offsets with bitmaps of up to 63 subsequent words.
fn apply_relr(relr: &[usize], data: &mut [usize], base: usize, offset: usize) -> Option<()> {
    let mut at = 0;
    for &entry in relr {
        if entry & 1 == 0 {
            at = entry.checked_sub(offset)? / 8;
            *data.get_mut(at)? += base;
            at += 1;
        } else {
            let mut bits = entry >> 1;
            while bits != 0 {
                *data.get_mut(at + bits.trailing_zeros() as usize)? += base;
                bits &= bits - 1;
            }
            at += 63;
        }
    }
    Some(())
}

unsafe extern "C" fn start(sp: *const usize) -> ! {
    let argc = *sp;
    let argv = sp.add(1) as *const *const u8;
    ENVP.store(argv.add(argc + 1).cast_mut(), Relaxed);
    detect();
    extern "Rust" { fn bare_main(args: Args) -> i32; }
    crate::sys::_exit(bare_main(Args(core::slice::from_raw_parts(argv, argc))))
}

/// Only start constructs this from Linux's immutable initial stack.
pub struct Args(&'static [*const u8]);
impl Args {
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &'static [u8]> {
        self.0.iter().map(|&p| unsafe { CStr::from_ptr(p.cast()).to_bytes() })
    }
}

/// Linux leaves AT_EXECFN in the auxiliary vector after the environment.
pub fn executable() -> Option<&'static [u8]> {
    let mut p = envp();
    if p.is_null() { return None; }
    unsafe {
        while !(*p).is_null() { p = p.add(1); }
        let mut aux = p.add(1).cast::<usize>();
        while *aux != 0 {
            if *aux == 31 { return Some(CStr::from_ptr(*aux.add(1) as *const _).to_bytes()); }
            aux = aux.add(2);
        }
    }
    None
}

/// CPUID words used by several commands. Check the OS state too before using AVX.
#[derive(Clone, Copy)]
pub struct Cpu { pub one: u32, pub seven_b: u32, pub seven_c: u32, pub avx: bool }
impl Cpu {
    #[inline]
    pub fn sha(self) -> bool {
        self.seven_b & (1 << 29) != 0 && self.one & (1 << 9) != 0 && self.one & (1 << 19) != 0
    }
}
// Installed before the first command or worker. Independent relaxed loads
// compile to ordinary loads on x86-64.
static ONE: AtomicU32 = AtomicU32::new(0);
static SEVEN_B: AtomicU32 = AtomicU32::new(0);
static SEVEN_C: AtomicU32 = AtomicU32::new(0);
static WIDTH: AtomicU8 = AtomicU8::new(0);
#[inline]
pub fn cpu() -> Cpu {
    let one = ONE.load(Relaxed);
    Cpu { one, seven_b: SEVEN_B.load(Relaxed), seven_c: SEVEN_C.load(Relaxed), avx: one & (1 << 28) != 0 }
}
/// 1 for AVX2 and POPCNT, 2 for AVX-512 with byte permutations (VBMI, VBMI2).
#[inline]
pub fn has(w: u8) -> bool { WIDTH.load(Relaxed) >= w }
fn detect() {
    let one = __cpuid(1).ecx;
    let (b, c) = if __cpuid(0).eax >= 7 {
        let x = __cpuid_count(7, 0);
        (x.ebx, x.ecx)
    } else { (0, 0) };
    // OSXSAVE permits XGETBV, and XCR0 reports which registers the OS saves.
    let on = if one & (1 << 27) == 0 { 0 } else { unsafe { _xgetbv(0) } };
    let avx = on & 6 == 6 && one >> 28 & 1 != 0;
    let width = if b >> 5 & one >> 23 & 1 == 0 || !avx { 0 }
        else if b >> 16 & b >> 30 & c >> 1 & c >> 6 & 1 == 0 || on & 0xe6 != 0xe6 { 1 }
        else { 2 };
    ONE.store(if avx { one } else { one & !(1 << 28) }, Relaxed);
    SEVEN_B.store(b, Relaxed);
    SEVEN_C.store(c, Relaxed);
    WIDTH.store(width, Relaxed);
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
pub fn ret(r: isize) -> isize { if r as usize > -4096isize as usize { crate::sys::set_errno(-r as i32); -1 } else { r } }
// Initial stack strings are NUL-terminated and immutable for the life of the process.
pub(crate) fn envp() -> *const *const u8 { ENVP.load(Relaxed) }
fn variables(first: Option<u8>) -> impl Iterator<Item = &'static CStr> {
    let mut e = envp();
    core::iter::from_fn(move || unsafe {
        while !e.is_null() && !(*e).is_null() {
            let p = *e;
            e = e.add(1);
            if first.is_none_or(|c| *p == c) { return Some(CStr::from_ptr(p.cast())); }
        }
        None
    })
}
pub fn env_c() -> impl Iterator<Item = &'static CStr> { variables(None) }
pub fn env() -> impl Iterator<Item = &'static [u8]> { env_c().map(CStr::to_bytes) }
pub fn getenv(name: &[u8]) -> Option<&'static [u8]> {
    variables(name.first().copied()).find_map(|s| s.to_bytes().strip_prefix(name)?.strip_prefix(b"="))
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
    // From both ends to the middle, all read before anything is written. No loops: most copies are lines, and a loop's speed depends on where it is in the program.
    if n <= 128 {
        let (e, f) = (s.add(n), d.add(n));
        let (a, b, y, z) = (ld(s), ld(s.add(16)), ld(e.sub(32)), ld(e.sub(16)));
        if n > 64 { let (a, b, y, z) = (ld(s.add(32)), ld(s.add(48)), ld(e.sub(64)), ld(e.sub(48))); st(d.add(32), a); st(d.add(48), b); st(f.sub(64), y); st(f.sub(48), z); }
        st(d, a); st(d.add(16), b); st(f.sub(32), y); st(f.sub(16), z);
        return d;
    }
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
    while i + 64 <= n { st(d.add(i), v); st(d.add(i + 16), v); st(d.add(i + 32), v); st(d.add(i + 48), v); i += 64; }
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
/// The caller supplies a NUL-terminated string. Read only through the terminator.
#[no_mangle]
pub unsafe extern "C" fn strlen(p: *const u8) -> usize {
    let mut n = 0;
    while *p.add(n) != 0 { n += 1; }
    n
}

// SSE2 is part of the x86-64 ABI. Wider loops need a CPU and OS check.
#[inline]
pub fn memchr(h: &[u8], c: u8) -> Option<usize> { unsafe { memchr16(h, c) } }

#[target_feature(enable = "sse2")]
fn memchr16(h: &[u8], c: u8) -> Option<usize> {
    if h.len() < 16 { return h.iter().position(|&b| b == c); }
    let v = _mm_set1_epi8(c as i8);
    let eq = |a| _mm_cmpeq_epi8(load16(a), v);
    let mut i = 0;
    while let Some(p) = h[i..].first_chunk::<64>() {
        let a = p.as_chunks::<16>().0;
        let (w,x,y,z) = (eq(&a[0]), eq(&a[1]), eq(&a[2]), eq(&a[3]));
        if _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(w, x), _mm_or_si128(y, z))) != 0 {
            let m = _mm_movemask_epi8(w) as u64 | (_mm_movemask_epi8(x) as u64) << 16 | (_mm_movemask_epi8(y) as u64) << 32 | (_mm_movemask_epi8(z) as u64) << 48;
            return Some(i + m.trailing_zeros() as usize);
        }
        i += 64;
        if i == 256 && h.len() >= 288 && has(1) { return unsafe { memchr32(&h[i..], c) }.map(|k| k+i); }
    }
    while i < h.len() {
        let k = i.min(h.len() - 16);
        let m = _mm_movemask_epi8(eq(h[k..].first_chunk().unwrap())) as u32;
        if m != 0 { return Some(k + m.trailing_zeros() as usize); }
        i += 16;
    }
    None
}
/// Starts the next loop on a new line of code, without which a loop this short can take half as long again.
#[inline(always)] pub fn align() { unsafe { asm!(".p2align 6", options(nomem, nostack, preserves_flags)) } }
#[inline]
#[target_feature(enable = "avx2")]
fn bits(a: __m256i, b: __m256i) -> u64 { _mm256_movemask_epi8(a) as u32 as u64 | (_mm256_movemask_epi8(b) as u64) << 32 }

#[target_feature(enable = "avx2")]
fn memchr32(h: &[u8], c: u8) -> Option<usize> {
    let v = _mm256_set1_epi8(c as i8);
    let eq = |a| _mm256_cmpeq_epi8(load32(a), v);
    let mut i = 0;
    align();
    while i + 128 <= h.len() {
        let t = h[i..i+128].as_chunks::<32>().0;
        let (a,b,c,d) = (eq(&t[0]), eq(&t[1]), eq(&t[2]), eq(&t[3]));
        let (x,y) = (_mm256_or_si256(a,b), _mm256_or_si256(c,d));
        if _mm256_movemask_epi8(_mm256_or_si256(x,y)) != 0 {
            let mask = bits(a,b);
            return Some(i + if mask != 0 { mask.trailing_zeros() as usize } else { 64 + bits(c,d).trailing_zeros() as usize });
        }
        i += 128;
    }
    if i + 64 <= h.len() {
        let t = h[i..i+64].as_chunks::<32>().0;
        let (a,b) = (eq(&t[0]), eq(&t[1]));
        if _mm256_movemask_epi8(_mm256_or_si256(a,b)) != 0 { return Some(i + bits(a,b).trailing_zeros() as usize); }
        i += 64;
    }
    let rest = &h[i..];
    if let Some(p) = rest.first_chunk() {
        let m = _mm256_movemask_epi8(eq(p)) as u32;
        if m != 0 { return Some(i + m.trailing_zeros() as usize); }
    }
    if rest.len() % 32 != 0 {
        let m = _mm256_movemask_epi8(eq(h.last_chunk().unwrap())) as u32;
        if m != 0 { return Some(h.len() - 32 + m.trailing_zeros() as usize); }
    }
    None
}
pub fn memrchr(h: &[u8], c: u8) -> Option<usize> {
    if h.len() < 16 { return h.iter().rposition(|&b| b == c); }
    unsafe { memrchr16(h,c) }
}
#[target_feature(enable = "sse2")]
fn memrchr16(h: &[u8], c: u8) -> Option<usize> {
    let v = _mm_set1_epi8(c as i8);
    let mut n = h.len();
    while n > 0 {
        let k = n.saturating_sub(16);
        let m = _mm_movemask_epi8(_mm_cmpeq_epi8(load16(h[k..].first_chunk().unwrap()), v)) as u32;
        if m != 0 { return Some(k + m.ilog2() as usize); }
        n = k;
        if h.len()-n == 64 && n >= 64 && has(1) { return unsafe { memrchr32(&h[..n], c) }; }
    }
    None
}
#[target_feature(enable = "avx2")]
fn memrchr32(h: &[u8], c: u8) -> Option<usize> {
    let v = _mm256_set1_epi8(c as i8);
    let eq = |a| _mm256_cmpeq_epi8(load32(a), v);
    let mut n = h.len();
    align();
    while n != 0 {
        let k = n.saturating_sub(64);
        let p = h[k..].first_chunk::<64>().unwrap();
        let t = p.as_chunks::<32>().0;
        let (a,b) = (eq(&t[0]), eq(&t[1]));
        if _mm256_movemask_epi8(_mm256_or_si256(a, b)) != 0 { return Some(k + bits(a,b).ilog2() as usize); }
        n = k;
    }
    None
}
/// How many times a byte occurs.
pub fn count(h: &[u8], c: u8) -> usize {
    if h.len() >= 32 && has(1) { return unsafe { count32(h,c) }; }
    unsafe { count16(h,c) }
}
#[target_feature(enable = "sse2")]
fn count16(h: &[u8], c: u8) -> usize {
    let v = _mm_set1_epi8(c as i8);
    let (parts, tail) = h.as_chunks::<16>();
    let n = parts.iter().map(|p| _mm_movemask_epi8(_mm_cmpeq_epi8(load16(p),v)).count_ones() as usize).sum::<usize>();
    n + tail.iter().filter(|&&b| b == c).count()
}
#[target_feature(enable = "avx2,popcnt")]
fn count32(h: &[u8], c: u8) -> usize {
    let (v, z) = (_mm256_set1_epi8(c as i8), _mm256_setzero_si256());
    let eq = |a| _mm256_cmpeq_epi8(load32(a), v);
    let (parts, rest) = h.as_chunks::<64>();
    let mut sum = z;
    // Byte counters hold up to 255 matches. Independent chains hide latency.
    for chunk in parts.chunks(255) {
        let (mut a, mut b) = (z, z);
        align();
        for p in chunk {
            let t = p.as_chunks::<32>().0;
            a = _mm256_sub_epi8(a, eq(&t[0]));
            b = _mm256_sub_epi8(b, eq(&t[1]));
        }
        sum = _mm256_add_epi64(sum, _mm256_add_epi64(_mm256_sad_epu8(a, z), _mm256_sad_epu8(b, z)));
    }
    let t = _mm_add_epi64(_mm256_castsi256_si128(sum), _mm256_extracti128_si256::<1>(sum));
    let mut n = _mm_cvtsi128_si64(_mm_add_epi64(t,_mm_srli_si128::<8>(t))) as usize;
    let ones = |p| _mm256_movemask_epi8(eq(p)) as u32;
    if let Some(p) = rest.first_chunk() { n += ones(p).count_ones() as usize; }
    if rest.len() % 32 != 0 { n += (ones(h.last_chunk().unwrap()) >> (32 - rest.len() % 32)).count_ones() as usize; }
    n
}
/// Wrapping byte sum for tar, cpio and System V sum. Both loops operate on
/// complete vectors. SSE2 is part of x86-64, wider instructions need OS support.
pub fn byte_sum(bytes: &[u8]) -> u32 {
    if has(2) && bytes.len() >= 64 { unsafe { sum64(bytes) } } else { unsafe { sum16(bytes) } }
}
#[target_feature(enable = "sse2")]
fn sum16(bytes: &[u8]) -> u32 {
    let mut sum = _mm_setzero_si128();
    let (parts, rest) = bytes.as_chunks::<16>();
    for p in parts {
        let x = crate::simd::load16(p);
        sum = _mm_add_epi64(sum, _mm_sad_epu8(x, _mm_setzero_si128()));
    }
    let n = _mm_cvtsi128_si32(_mm_add_epi64(sum, _mm_srli_si128::<8>(sum))) as u32;
    rest.iter().fold(n, |s, &b| s.wrapping_add(b as u32))
}
#[target_feature(enable = "avx512f,avx512bw")]
fn sum64(bytes: &[u8]) -> u32 {
    let mut sum = _mm512_setzero_si512();
    let (parts, rest) = bytes.as_chunks::<64>();
    for p in parts {
        let x = crate::simd::load64(p);
        sum = _mm512_add_epi64(sum, _mm512_sad_epu8(x, _mm512_setzero_si512()));
    }
    (_mm512_reduce_add_epi64(sum) as u32).wrapping_add(sum16(rest))
}

/// A byte, or a letter in either case (then `fold` is the bit that differs), and how far on it is.
#[derive(Clone, Copy)]
pub struct Rare { pub at: usize, pub byte: u8, pub fold: u8 }
/// Match two bytes in the same candidate window. Neither probe needs padding.
#[inline]
pub fn pair<const FOLD: bool>(r: &[Rare; 2], s: &[u8], from: usize) -> Option<usize> {
    let (p, q) = (s.get(r[0].at..)?, s.get(r[1].at..)?);
    let to = p.len().min(q.len());
    if to >= 32 && has(1) { return unsafe { pair32::<FOLD>(r,p,q,from) }; }
    let test = |b: u8, x: Rare| b | if FOLD { x.fold } else { 0 } == x.byte;
    (from..to).find(|&i| test(p[i],r[0]) && test(q[i],r[1]))
}
#[inline(never)]
#[target_feature(enable = "avx2")]
fn pair32<const FOLD: bool>(r: &[Rare; 2], p: &[u8], q: &[u8], from: usize) -> Option<usize> {
    let set = |b: u8| _mm256_set1_epi8(b as i8);
    let (a, b, fa, fb) = (set(r[0].byte), set(r[1].byte), set(r[0].fold), set(r[1].fold));
    let look = |u,v| {
        let (mut x, mut y) = (load32(u), load32(v));
        if FOLD { x = _mm256_or_si256(x, fa); y = _mm256_or_si256(y, fb); }
        _mm256_and_si256(_mm256_cmpeq_epi8(x, a), _mm256_cmpeq_epi8(y, b))
    };
    let mut i = from;
    let end = p.len().min(q.len());
    if i >= end { return None; }
    align();
    while i + 64 <= end {
        let (u,v) = (p[i..i+64].as_chunks::<32>().0,q[i..i+64].as_chunks::<32>().0);
        let x = look(&u[0],&v[0]);
        let y = look(&u[1],&v[1]);
        if _mm256_movemask_epi8(_mm256_or_si256(x, y)) != 0 { return Some(i + bits(x,y).trailing_zeros() as usize); }
        i += 64;
    }
    while i < end {
        let k = i.min(end - 32);
        let m = _mm256_movemask_epi8(look(p[k..].first_chunk().unwrap(),q[k..].first_chunk().unwrap())) as u32 >> (i - k);
        if m != 0 { return Some(i + m.trailing_zeros() as usize); }
        i = k + 32;
    }
    None
}
/// Substring search: candidates must match the needle's first and last bytes.
pub fn memmem(h: &[u8], x: &[u8]) -> Option<usize> {
    if x.is_empty() { return Some(0); }
    if h.len() < x.len() { return None; }
    if x.len() == 1 { return memchr(h, x[0]); }
    unsafe { substring(h, x) }
}
#[target_feature(enable = "sse2")]
fn substring(h: &[u8], x: &[u8]) -> Option<usize> {
    let (k,to) = (x.len(), h.len() - x.len() + 1);
    let (a, b) = (_mm_set1_epi8(x[0] as i8), _mm_set1_epi8(x[k - 1] as i8));
    let r = [Rare { at: 0, byte: x[0], fold: 0 }, Rare { at: k - 1, byte: x[k - 1], fold: 0 }];
    let mut i = 0;
    while i < to {
        if to >= 32 && has(1) { i = pair::<false>(&r, h, i)?; } else if to >= 16 {
            let j = i.min(to - 16);
            let e = |at: usize, v| _mm_cmpeq_epi8(load16(h[at..].first_chunk().unwrap()),v);
            let m = _mm_movemask_epi8(_mm_and_si128(e(j,a), e(j + k - 1,b))) as u32 >> (i - j);
            if m == 0 { i = j + 16; continue; }
            i += m.trailing_zeros() as usize;
        } else if h[i] != x[0] { i += 1; continue; }
        if &h[i..i+k] == x { return Some(i); }
        i += 1;
    }
    None
}
