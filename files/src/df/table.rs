use super::*;
use bare::{cli::Out, locale};

pub const NAMES: [&[u8]; 12] = [b"source", b"fstype", b"itotal", b"iused", b"iavail", b"ipcent", b"size", b"used", b"avail", b"pcent", b"file", b"target"];
const HEAD: [&[u8]; 12] = [b"Filesystem", b"Type", b"Inodes", b"IUsed", b"IFree", b"IUse%", b"Size", b"Used", b"Avail", b"Use%", b"File", b"Mounted on"];
const UNKNOWN: i128 = i128::MIN;

#[derive(Default, Clone, Copy)]
pub struct Usage([i128; 6]);

impl Usage {
    pub fn of(s: &fs::Fs) -> Self {
        let mut a = [UNKNOWN; 6];
        let b = if s.unit > 0 { s.unit } else { s.size } as i128;
        for (i, size, free, avail, unit) in [(0, s.files, s.ffree, s.ffree, 1), (3, s.blocks, s.free, s.avail, b)] {
            if size < u64::MAX - 1 { a[i] = size as i128 * unit; }
            if free < u64::MAX - 1 { a[i+1] = free as i128 * unit; }
            if avail < u64::MAX - 1 { a[i+2] = avail as i64 as i128 * unit; }
        }
        Self(a)
    }

    fn number(&self, field: usize, size: Size, out: &mut Vec<u8>) {
        let i = if field < 6 { 0 } else { 3 };
        let (total, free, avail) = (self.0[i], self.0[i+1], self.0[i+2]);
        let used = if total == UNKNOWN || free == UNKNOWN { UNKNOWN } else { total - free };
        let n = match field {
            2 | 6 => total, 3 | 7 => used, 4 | 8 => avail,
            _ => {
                if used != UNKNOWN && avail != UNKNOWN {
                    let sum = used + avail;
                    if sum != 0 && (used == 0 || used.is_negative() == sum.is_negative()) {
                        let p = (used.unsigned_abs() * 100).div_ceil(sum.unsigned_abs());
                        out.extend(p.to_string().bytes());
                        out.push(b'%');
                        return;
                    }
                }
                UNKNOWN
            }
        };
        if n == UNKNOWN { out.push(b'-'); } else { size.write(n, i == 0, out); }
    }

}

// Text and cell boundaries are stored once. Align each column after measuring the last row.
pub struct Table {
    fields: Vec<usize>, text: Vec<u8>, cells: Vec<(usize, usize)>, widths: [usize; 12],
    size: Size, total: Usage,
}
impl Table {
    pub fn new(fields: Vec<usize>, size: Size, posix: bool, output: bool, direct: bool) -> Self {
        let mut t = Self { fields, text: vec![], cells: vec![], widths: [14,0,0,0,0,0,5,5,0,0,0,0], size, total: Usage::default() };
        for i in 0..t.fields.len() {
            let field = t.fields[i];
            let n = t.text.len();
            match field {
                6 => t.text.extend(size.title(posix)),
                8 if !size.human() && !output => t.text.extend(b"Available"),
                9 if !size.human() && posix => t.text.extend(b"Capacity"),
                11 if direct => t.text.extend(b"File"),
                _ => t.text.extend(HEAD[field]),
            }
            t.cell(field, t.text.len() - n);
        }
        t
    }
    pub fn wants_target(&self) -> bool { self.fields.contains(&11) }
    pub fn empty(&self) -> bool { self.cells.len() == self.fields.len() }
    fn cell(&mut self, f: usize, width: usize) {
        if width != usize::MAX { self.widths[f] = self.widths[f].max(width); }
        self.cells.push((self.text.len(), width));
    }
    pub fn add(&mut self, file: &[u8], source: &[u8], kind: &[u8], target: &[u8], usage: Usage) {
        for (sum, n) in self.total.0.iter_mut().zip(usage.0) { if n != UNKNOWN { *sum += n; } }
        for i in 0..self.fields.len() {
            let f = self.fields[i];
            let start = self.text.len();
            let width = if (2..10).contains(&f) {
                usage.number(f, self.size, &mut self.text);
                self.text.len() - start
            } else {
                let value = match f { 0 => source, 1 => kind, 10 => file, _ => target };
                self.text.extend_from_slice(value);
                display(&mut self.text[start..])
            };
            self.cell(f, width);
        }
    }
    pub fn inaccessible(&mut self, m: &Mount) { self.add(b"-", &m.source, b"-", &m.point, Usage([UNKNOWN; 6])); }
    pub fn print(mut self, total: bool) {
        if total {
            let target = if self.fields.contains(&0) { b"-".as_slice() } else { b"total" };
            // GNU accumulates each raw counter in uintmax_t before computing used space.
            let sum = Usage(self.total.0.map(|n| if n < 0 { n } else { n as u64 as i128 }));
            self.add(b"-", b"total", b"-", target, sum);
        }
        let mut out = Out::new();
        let mut start = 0;
        for row in self.cells.chunks_exact(self.fields.len()) {
            for (i, (&f, &(end, width))) in self.fields.iter().zip(row).enumerate() {
                let number = (2..10).contains(&f);
                let padding = self.widths[f].saturating_sub(width);
                if number { out.buf.resize(out.buf.len() + padding, b' '); }
                out.buf.extend_from_slice(&self.text[start..end]);
                start = end;
                if i + 1 < row.len() { out.buf.resize(out.buf.len() + 1 + if number { 0 } else { padding }, b' '); }
            }
            out.put(b"\n");
        }
        out.flush();
    }
}

fn display(s: &mut [u8]) -> usize {
    for c in &mut *s { if c.is_ascii_control() { *c = b'?'; } }
    if s.is_ascii() { return s.len(); }
    if !locale::cur(0).utf8 { return usize::MAX; }
    let (mut i, mut width) = (0, 0);
    while i < s.len() {
        let (c, n) = locale::decode(s, i, true);
        i += n;
        width += match c {
            0xdc80..=0xdcff => return usize::MAX,
            0x300..=0x36f | 0x200b..=0x200f | 0xfe00..=0xfe0f | 0x20d0..=0x20ff | 0x591..=0x5bd | 0x64b..=0x65f => 0,
            0x1100..=0x115f | 0x2e80..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe6f | 0xff01..=0xff60 |
            0xffe0..=0xffe6 | 0x1f300..=0x1f64f | 0x1f680..=0x1f6ff | 0x1f900..=0x1faff | 0x20000..=0x3fffd => 2,
            _ => 1,
        };
    }
    width
}
