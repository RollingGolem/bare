// x86-64's long double. The arithmetic in seq and numfmt rounds to 64 significant
// bits after each operation. Rust's f64 would keep only 53.
use bare::num::{Kind, Ld};
use core::cmp::Ordering;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Ext { pub m: u64, se: u16 }

macro_rules! op {
    ($name:ident, $instruction:literal) => {
        #[inline]
        #[expect(unsafe_code, reason = "x87 long double rounds each operation to 64 significant bits")]
        pub fn $name(self, other: Self) -> Self {
            let mut v = Self::ZERO;
            unsafe { core::arch::asm!(
                "fld tbyte ptr [{x}]", "fld tbyte ptr [{y}]", $instruction, "fstp tbyte ptr [{z}]",
                x = in(reg) &self, y = in(reg) &other, z = in(reg) &mut v,
                out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
                out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _, options(nostack)
            ) }
            v
        }
    };
}

impl Ext {
    pub const ZERO: Self = Self { m: 0, se: 0 };
    pub fn new(x: Ld) -> Self {
        let sign = (x.neg as u16) << 15;
        if x.kind == Kind::Inf { return Self { m: 1 << 63, se: 0x7fff | sign }; }
        let e = if x.m < 1 << 63 { 0 } else { (x.e + 16446) as u16 };
        Self { m: x.m, se: sign | e }
    }
    pub fn int(v: u64) -> Self {
        if v == 0 { return Self::ZERO; }
        let n = v.leading_zeros();
        Self { m: v << n, se: 16446 - n as u16 }
    }
    pub fn ld(self) -> Ld {
        let exp = self.se & 0x7fff;
        let kind = if exp != 0x7fff { Kind::Num } else if self.m == 1 << 63 { Kind::Inf } else { Kind::Nan };
        Ld { m: self.m, neg: self.neg(), kind, e: exp.max(1) as i32 - 16446 }
    }
    pub fn neg(self) -> bool { self.se >> 15 != 0 }
    pub fn cmp(self, b: Self) -> Ordering {
        if self.m == 0 && b.m == 0 { return Ordering::Equal; }
        let ord = (self.se, self.m).cmp(&(b.se, b.m));
        b.neg().cmp(&self.neg()).then(if self.neg() { ord.reverse() } else { ord })
    }
    op!(mul, "fmulp");
    op!(div, "fdivp");
    op!(add, "faddp");
}

// For short decimals both the significand and the power of ten fit exactly.
// One x87 operation gives the correctly rounded result without big integers.
pub(super) fn parse(s: &[u8]) -> (Ld, usize) {
    fn short(s: &[u8]) -> Option<Ld> {
        let neg = s.first() == Some(&b'-');
        let mut i = matches!(s.first(), Some(b'-' | b'+')) as usize;
        let mut m = 0;
        let mut e = 0i32;
        let mut dot = false;
        let start = i;
        while let Some(&c) = s.get(i) {
            if c.is_ascii_digit() { m = m * 10 + (c - b'0') as u64; e -= dot as i32; }
            else if c == b'.' && !dot { dot = true; }
            else { break; }
            i += 1;
        }
        if i == start + dot as usize { return None; }
        if matches!(s.get(i), Some(b'e' | b'E')) {
            let sign = s.get(i + 1) == Some(&b'-');
            i += 1 + matches!(s.get(i + 1), Some(b'-' | b'+')) as usize;
            let start = i;
            let x = super::format::decimal(s, &mut i);
            if start == i || x > 38 { return None; }
            e += if sign { -(x as i32) } else { x as i32 };
        }
        if i != s.len() || e.unsigned_abs() > 19 { return None; }
        let mut x = Ext::int(m);
        if e != 0 {
            let k = Ext::int(10u64.pow(e.unsigned_abs()));
            x = if e < 0 { x.div(k) } else { x.mul(k) };
        }
        Some(Ld { neg, ..x.ld() })
    }
    if s.len() <= 19 { if let Some(x) = short(s) { return (x, s.len()); } }
    bare::num::parse(s)
}
