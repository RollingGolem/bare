// Prints the best of many runs of each search loop, in processor cycles per 64 bytes: on 4 KB, which the first cache holds, on 256 KB and on 8 MB.
#![no_std]
#![no_main]
#[macro_use]
extern crate alloc;
use bare::{locale::Coll, regex::{Mode, Regex, Syn, Whole}, rt, scan::{Scan, PAD}, sys};
bare::program!(main, false);
unsafe fn main(_: i32, _: *const *const u8, _: *const *const u8) -> i32 {
    // perf_event_open: this program's cycles, without the kernel's.
    let mut a = [0u32; 32];
    (a[1], a[10]) = (128, 1 << 5 | 1 << 6);
    let fd = rt::call(298, a.as_ptr() as usize, 0, usize::MAX, usize::MAX, 0, 0);
    if fd < 0 { let _ = sys::write_all(2, b"speed: no access to the cycle counter\n"); return 1; }
    let now = || { let mut t = 0u64; rt::call(0, fd as usize, &mut t as *mut _ as usize, 8, 0, 0, 0); t };
    // Lines of 50, without what is searched for.
    let text: alloc::vec::Vec<u8> = (0..(8 << 20) + PAD).map(|i| if i % 50 == 49 { b'\n' } else { b"the quick brown fox jumps over a lazy dog, "[i * 7 % 43] }).collect();
    let scan = |p: &[&[u8]]| Scan::new(Regex::any(p, Mode { utf8: false, coll: Coll::Code, icase: false }, Syn::Ere, Whole::No).ok().unwrap(), b'\n');
    let (mut one, mut fold, mut any) = (scan(&[b"XQZW"]), scan(&[b"[Xx][Qq]ZW"]), scan(&[b"SHADER", b"VULKAN", b"TERRAIN", b"BUFFER"]));
    let mut loops: [(&str, &mut dyn FnMut(&[u8]) -> usize); 8] = [
        ("memchr", &mut |t| rt::memchr(t, 0).is_some() as usize),
        ("memrchr", &mut |t| rt::memrchr(t, 0).is_some() as usize),
        ("count", &mut |t| rt::count(t, b'\n')),
        ("memmem", &mut |t| rt::memmem(t, b"XQZW").is_some() as usize),
        ("lines", &mut |t| { let (mut i, mut n) = (0, 0); while let Some(k) = rt::memchr(&t[i..], b'\n') { i += k + 1; n += 1; } n }),
        ("next_pair", &mut |t| one.find(t, 0).is_some() as usize),
        ("next_pair_i", &mut |t| fold.find(t, 0).is_some() as usize),
        ("next_any", &mut |t| any.find(t, 0).is_some() as usize)];
    let sizes = [4 << 10, 256 << 10, 8 << 20];
    let mut best = [[u64::MAX; 3]; 8];
    // Many short turns, because another program on the same core halves the speed while it runs.
    for _ in 0..300 { for (l, b) in loops.iter_mut().zip(&mut best) { for (n, b) in sizes.iter().zip(b) { for _ in 0..if *n > 1 << 20 { 1 } else { 8 } {
        let t = now();
        for _ in 0..(64 << 10) / n.min(&(64 << 10)) { core::hint::black_box((l.1)(core::hint::black_box(&text[..*n]))); }
        *b = (now() - t).min(*b);
    } } } }
    for (l, b) in loops.iter().zip(best) {
        let mut s = format!("{:12}", l.0);
        for (n, b) in sizes.iter().zip(b) { s += &format!("{:8.2}", b as f64 * 64. / *n.max(&(64 << 10)) as f64); }
        let _ = sys::write_all(1, (s + "\n").as_bytes());
    }
    0
}
