use crate::*;
use ls::Unit::{self, Block, Human};

#[derive(Clone, Copy)]
pub struct Size { unit: Unit, group: bool }

pub enum Invalid { Size, Suffix(u64), Overflow }

impl Size {
    pub fn new(unit: Unit) -> Self { Self { unit, group: false } }

    // A malformed environment value still selects its numeric prefix.
    pub fn env(s: &[u8]) -> Option<Self> {
        match Self::parse(s) {
            Ok(size) => Some(size),
            Err(Invalid::Size) => None,
            Err(Invalid::Suffix(n)) => Some(Self::new(Block(n, ""))),
            Err(Invalid::Overflow) => Some(Self::new(Block(u64::MAX, ""))),
        }
    }

    pub fn parse(s: &[u8]) -> Result<Self, Invalid> {
        let group = s.starts_with(b"'") && date::category(b"LC_NUMERIC").starts_with(b"en_");
        let s = s.strip_prefix(b"'").unwrap_or(s);
        if s.is_empty() { return Err(Invalid::Size); }
        if b"human-readable".starts_with(s) { return Ok(Self { unit: Human(1024), group }); }
        if b"si".starts_with(s) { return Ok(Self { unit: Human(1000), group }); }
        let digits = s.trim_ascii_start();
        let digits = digits.strip_prefix(b"+").unwrap_or(digits);
        let (base, digits) = match digits {
            [b'0', b'x' | b'X', rest @ ..] => (16, rest),
            [b'0', b'b' | b'B', rest @ ..] => (2, rest),
            [b'0', ..] => (8, digits),
            _ => (10, digits),
        };
        let mut n = Some(0u64);
        let mut i = 0;
        while let Some(d) = digits.get(i).and_then(|&c| (c as char).to_digit(base)) {
            n = n.and_then(|n| n.checked_mul(base as u64)?.checked_add(d as u64));
            i += 1;
        }
        let mut label = "";
        if i == 0 {
            if s != digits || !b"kKmMgGtTpPeEzZyY".contains(&s[0]) { return Err(Invalid::Size); }
            n = Some(1);
        }
        if n == Some(0) { return Err(Invalid::Size); }
        if let [c, rest @ ..] = &digits[i..] {
            let c = if b"kmgt".contains(c) { c.to_ascii_uppercase() } else { *c };
            let p = b"KMGTPEZY".iter().position(|&a| a == c).ok_or(Invalid::Suffix(n.unwrap_or(u64::MAX)))?;
            let col = if rest.starts_with(b"iB") { 1 } else if rest.starts_with(b"B") { 2 } else { 0 };
            let base = if col == 2 { 1000u64 } else { 1024 };
            n = n.and_then(|n| n.checked_mul(base.checked_pow(p as u32 + 1)?));
            if rest.len() != [0, 2, 1][col] { return Err(Invalid::Suffix(n.unwrap_or(u64::MAX))); }
            if i == 0 && n.is_some() {
                label = [["K","KiB","kB"], ["M","MiB","MB"], ["G","GiB","GB"],
                         ["T","TiB","TB"], ["P","PiB","PB"], ["E","EiB","EB"]][p][col];
            }
        }
        Ok(Self { unit: Block(n.ok_or(Invalid::Overflow)?, label), group })
    }

    pub fn human(self) -> bool { matches!(self.unit, Human(_)) }

    pub fn title(self, posix: bool) -> Vec<u8> {
        let Block(n, label) = self.unit else { return b"Size".to_vec(); };
        let mut t = if posix { n.to_string().into_bytes() } else if !label.is_empty() { format!("1{label}").into_bytes() } else {
            // Prefer the base that divides the block size more times.
            let base = if n.trailing_zeros() / 10 > powers(n, 1000) { 1024 } else { 1000 };
            let mut b = ls::human(n, Human(base));
            if b.len() >= 3 && &b[b.len()-3..b.len()-1] == b".0" { let c = b.pop().unwrap(); b.truncate(b.len()-2); b.push(c); }
            if base == 1000 { b.push(b'B'); }
            b
        };
        t.extend(b"-blocks");
        t
    }

    pub fn write(self, n: i128, inode: bool, out: &mut Vec<u8>) {
        if n < 0 { out.push(b'-'); }
        let n = n.unsigned_abs();
        let (unit, label) = match self.unit {
            Human(base) => {
                let mut digits = if let Ok(n) = u64::try_from(n) { ls::human(n, self.unit) } else { wide(n, base as u128) };
                if self.group && digits.get(..4).is_some_and(|d| d.iter().all(u8::is_ascii_digit)) { digits.insert(1, b','); }
                out.extend(digits);
                return;
            }
            Block(b, label) => (b, label),
        };
        let digits = if inode { n } else { n.div_ceil(unit as u128) }.to_string();
        if self.group {
            for (i, b) in digits.bytes().enumerate() {
                if i > 0 && (digits.len() - i) % 3 == 0 { out.push(b','); }
                out.push(b);
            }
        } else { out.extend(digits.as_bytes()); }
        if !inode { out.extend(label.as_bytes()); } else if label.ends_with('B') { out.push(b'B'); }
    }
}
fn powers(mut n: u64, base: u64) -> u32 {
    let mut p = 0;
    while n % base == 0 { n /= base; p += 1; }
    p
}
// A block count times its unit can exceed 64 bits.
fn wide(n: u128, base: u128) -> Vec<u8> {
    let mut power = base.pow(6);
    let mut level = 0;
    while level < 4 && n >= power * base { power *= base; level += 1; }
    let mut rounded = n.div_ceil(power);
    let decimal = rounded < if base == 1000 { 100 } else { 10 };
    if !decimal {
        // GNU rounds up to tenths before the final ties-to-even conversion.
        let tenths = (n * 10).div_ceil(power);
        rounded = tenths / 10 + (tenths % 10 > 5 || tenths % 20 == 15) as u128;
    }
    let mut s = rounded.to_string().into_bytes();
    if decimal { s.extend(b".0"); }
    s.push(b"EZYRQ"[level]);
    s
}
