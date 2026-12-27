// Answers fuzz.py's questions, as oracle.c does with glibc.
#![no_std]
#![no_main]
#[macro_use]
extern crate alloc;
use bare::{date, locale as loc, net, num, prelude::*, regex, rt, sys, time};
bare::program!(main, false);
unsafe fn main(_: i32, _: *const *const u8, _: *const *const u8) -> i32 {
    let mut b = vec![];
    let _ = sys::read_all(0, &mut b);
    let mut o = vec![];
    let mut i = 0;
    while i < b.len() {
        let op = b[i];
        let n = b[i + 1] as usize;
        i += 2;
        let mut f: Vec<&[u8]> = vec![];
        for _ in 0..n { let l = u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize; f.push(&b[i + 4..i + 4 + l]); i += 4 + l; }
        let r = answer(op, &f);
        o.extend((r.len() as u32).to_le_bytes());
        o.extend(r);
        if o.len() > 1 << 20 { let _ = sys::write_all(1, &o); o.clear(); }
    }
    let _ = sys::write_all(1, &o);
    0
}
fn int(s: &[u8]) -> i64 { core::str::from_utf8(s).unwrap().trim().parse().unwrap() }
unsafe fn answer(op: u8, f: &[&[u8]]) -> Vec<u8> {
    match op {
        b'R' => {
            loc::set(0, f[0]);
            let l = loc::cur(0);
            let Some(mut r) = regex::Regex::new(f[2], regex::Mode { utf8: l.utf8, coll: if l.iso { loc::Coll::Iso } else { loc::Coll::Code }, icase: f[1] == b"1" }) else { return b"err".to_vec() };
            match r.exec(f[3]) { None => b"no".to_vec(), Some(m) => m.iter().take(10).map(|g| match g { Some((a, b)) => format!("({},{})", a, b), None => "(-1,-1)".to_string() }).collect::<Vec<_>>().concat().into_bytes() }
        }
        b'N' => {
            let (v, used) = num::parse(f[4]);
            let h = |c: u8| f[0].contains(&c);
            let mut o = format!("{} ", used).into_bytes();
            num::format(&v, num::Flags { left: h(b'-'), plus: h(b'+'), space: h(b' '), alt: h(b'#'), zero: h(b'0') }, int(f[1]) as usize, if f[2].is_empty() { None } else { Some(int(f[2]) as usize) }, f[3][0], &mut o);
            o
        }
        b'T' => {
            loc::set(2, f[0]);
            time::set_tz(if f[1] == b"-" { None } else { Some(f[1].to_vec()) });
            let mut o = vec![];
            time::strftime(f[2], &time::local(int(f[3])), loc::cur(2).iso, &mut o);
            o
        }
        b'K' => { loc::set(1, f[0]); (loc::compare(f[1], f[2], loc::cur(1)) as i32).to_string().into_bytes() }
        b'C' => { let c = int(f[0]) as u32; let mut m = 0; for k in 0..12 { if loc::is(k, c) { m |= 1 << k; } } format!("{} {} {}", m, loc::upper(c), loc::lower(c)).into_bytes() }
        b'M' => { let g = |x: Option<usize>| x.map_or(-1, |n| n as i64); let c = f[0].cmp(f[1]) as i32; format!("{} {} {}", g(rt::memmem(f[0], f[1])), g(rt::memchr(f[0], f[1].first().copied().unwrap_or(0))), c).into_bytes() }
        b'A' => net::show(f[0]),
        b'D' => {
            time::set_tz(Some(f[0].to_vec()));
            date::read(f[1], sys::now(0)).map_or(vec![], |t| format!("{}.{:09}", t.sec, t.nsec).into_bytes())
        }
        _ => vec![],
    }
}
