use super::*;

const HEX: &[u8; 16] = b"0123456789abcdef";
const EBCDIC: &[u8; 256] = b"................................................................\
\x20...........<(+|&.........!$*);~-/.........,%_>?.........`:#@'=\"\
.abcdefghi.......jklmnopqr^.......stuvwxyz...[...............]..\
{ABCDEFGHI......}JKLMNOPQR......\\.STUVWXYZ......0123456789......";

#[derive(PartialEq)]
enum Row { Current, Saved, Last }

struct Display<'a> {
    fmt: &'a Format, pair: [[u8; 2]; 256], text: [u8; 256], slots: [u16; 256], ascii: usize,
    pos: u64, zeroes: usize, shades: [u8; 256], tags: Vec<u8>, painted: Vec<u8>,
}

pub(super) fn run(fd: i32, fmt: &Format, out: &mut Output) {
    let mut buf = Vec::<u8>::with_capacity(32 << 10);
    let mut pos = fmt.offset;
    if let Some((distance, from)) = fmt.seek {
        let at = unsafe { sys::lseek(fd, distance, from) };
        if at >= 0 { pos = pos.wrapping_add(at as u64); }
        else {
            if from == 2 || distance < 0 || from == 1 && distance == 0 { die(4, &[b"Sorry, cannot seek."]); }
            // Pipes can only be advanced by discarding bytes.
            let mut left = distance as usize;
            while left > 0 {
                let n = read(fd, buf.as_mut_ptr(), left.min(buf.capacity()));
                if n < 0 { die(2, &[&sys::strerr(-n as i32)]); }
                if n == 0 { die(4, &[b"Sorry, cannot seek."]); }
                left -= n as usize;
            }
            pos = pos.wrapping_add(distance as u64);
        }
    }
    let alphabet = if fmt.upper { b"0123456789ABCDEF" } else { HEX };
    let pair = core::array::from_fn(|i| [alphabet[i >> 4], alphabet[i & 15]]);
    let text = if fmt.ebcdic { *EBCDIC } else { core::array::from_fn(|i| if (32..=126).contains(&i) { i as u8 } else { b'.' }) };
    let mut shades = [1; 256];
    if fmt.color {
        for (i, &c) in text.iter().enumerate() {
            if c != b'.' { shades[i] = 2; }
        }
        shades[if fmt.ebcdic { 0x4b } else { 0x2e }] = 2;
        shades[if fmt.ebcdic { 5 } else { 9 }] = 3;
        shades[if fmt.ebcdic { 37 } else { 10 }] = 3;
        shades[13] = 3;
        shades[0] = 7;
        shades[255] = 4;
    }
    // The digit positions and the start of the text column are invariant across rows.
    let mut slots = [0; 256];
    let mut ascii = 0;
    if !fmt.plain && !fmt.include {
        let digits = if fmt.bits { 8 } else { 2 };
        let flip = if fmt.little { fmt.group - 1 } else { 0 };
        let width = if fmt.little { fmt.cols.next_multiple_of(fmt.group) } else { fmt.cols };
        ascii = width * digits + (fmt.cols - 1) / fmt.group + 2;
        for (i, p) in slots[..fmt.cols].iter_mut().enumerate() {
            let j = i ^ flip;
            *p = (j * digits + j / fmt.group) as u16;
        }
    }
    let mut display = Display { fmt, pair, text, shades, slots, ascii, pos, zeroes: 0, tags: vec![], painted: vec![] };
    let name = fmt.name.filter(|_| fmt.include).map(|s| {
        let mut id = Vec::with_capacity(s.len() + 2);
        if s.first().is_some_and(u8::is_ascii_digit) { id.extend(b"__"); }
        for &c in s { id.push(if !c.is_ascii_alphanumeric() { b'_' } else if fmt.caps { c.to_ascii_uppercase() } else { c }); }
        out.buf.extend(b"unsigned char ");
        out.buf.extend_from_slice(&id);
        out.buf.extend(b"[] = {\n");
        id
    });
    let (mut left, mut col) = (fmt.limit, 0);
    while left != 0 {
        let n = read(fd, unsafe { buf.as_mut_ptr().add(buf.len()) }, left.min(buf.capacity() - buf.len()));
        if n < 0 { out.flush(); die(2, &[&sys::strerr(-n as i32)]); }
        if n == 0 { break; }
        unsafe { buf.set_len(buf.len() + n as usize); }
        left -= n as usize;
        if fmt.plain { display.plain(out, &buf, &mut col); }
        else if fmt.include { display.include(out, &buf, &mut col); }
        else {
            let mut rows = buf.chunks_exact(fmt.cols);
            for row in &mut rows { display.row(out, row); }
            let end = buf.len() - rows.remainder().len();
            buf.copy_within(end.., 0);
            buf.truncate(buf.len() - end);
            continue;
        }
        buf.clear();
    }
    if fmt.plain {
        if col != 0 || fmt.cols == 0 { out.buf.push(b'\n'); }
    } else if fmt.include {
        if fmt.zero && left > 0 { display.include(out, &[0], &mut col); }
        let count = fmt.limit - left;
        if count != 0 { out.buf.push(b'\n'); }
        if let Some(id) = name {
            out.buf.extend(b"};\nunsigned int ");
            out.buf.extend(id);
            out.buf.extend(if fmt.caps { b"_LEN = " } else { b"_len = " });
            out.buf.extend(count.to_string().bytes());
            out.buf.extend(b";\n");
        }
    } else if !buf.is_empty() { display.row(out, &buf); }
    else { display.finish_zeroes(out, true); }
}

fn bits(dst: &mut [u8], c: u8) {
    let nibbles = b"0000000100100011010001010110011110001001101010111100110111101111".as_chunks::<4>().0;
    dst[..4].copy_from_slice(&nibbles[(c >> 4) as usize]);
    dst[4..].copy_from_slice(&nibbles[(c & 15) as usize]);
}

impl Display<'_> {
    fn plain(&self, out: &mut Output, mut input: &[u8], col: &mut usize) {
        while !input.is_empty() {
            let n = if self.fmt.cols == 0 { input.len() } else { input.len().min(self.fmt.cols - *col) };
            let start = out.buf.len();
            out.buf.resize(start + n * 2, 0);
            for (d, &c) in out.buf[start..].as_chunks_mut::<2>().0.iter_mut().zip(input) { *d = self.pair[c as usize]; }
            *col += n;
            if *col == self.fmt.cols { out.buf.push(b'\n'); *col = 0; }
            out.check();
            input = &input[n..];
        }
    }
    fn include(&self, out: &mut Output, s: &[u8], col: &mut usize) {
        let prefix: &[u8] = if self.fmt.bits { b"0b" } else if self.fmt.upper { b"0X" } else { b"0x" };
        for &c in s {
            if *col == self.fmt.cols { out.buf.extend(b",\n"); *col = 0; }
            if *col == 0 { out.buf.extend(b"  "); } else { out.buf.extend(b", "); }
            out.buf.extend_from_slice(prefix);
            if self.fmt.bits {
                let mut b = [0; 8];
                bits(&mut b, c);
                out.buf.extend(b);
            } else { out.buf.extend(self.pair[c as usize]); }
            *col += 1;
            out.check();
        }
    }
    fn row(&mut self, out: &mut Output, row: &[u8]) {
        if self.fmt.autoskip && row.len() == self.fmt.cols && row.iter().all(|&x| x == 0) {
            self.zeroes += 1;
            if self.zeroes == 1 { self.line(out, self.pos, row, Row::Current); }
        } else {
            self.finish_zeroes(out, false);
            self.line(out, self.pos, row, Row::Current);
        }
        self.pos = self.pos.wrapping_add(row.len() as u64);
    }
    // The first and the final row carry the address. Only elide at least two rows between them.
    fn finish_zeroes(&mut self, out: &mut Output, eof: bool) {
        let count = core::mem::take(&mut self.zeroes);
        if count < 2 { return; }
        let row = &[0; 256][..self.fmt.cols];
        let last = self.pos.wrapping_sub(self.fmt.cols as u64);
        match count - eof as usize {
            2 => self.line(out, if eof { last.wrapping_sub(self.fmt.cols as u64) } else { last }, row, Row::Saved),
            3.. => out.buf.extend(b"*\n"),
            _ => (),
        }
        if eof { self.line(out, last, row, Row::Last); }
    }
    fn line(&mut self, out: &mut Output, mut pos: u64, row: &[u8], kind: Row) {
        let f = self.fmt;
        let mut address = *b"00000000000000000000: ";
        let mut i = 20;
        loop {
            i -= 1;
            if f.decimal { address[i] = b'0' + (pos % 10) as u8; pos /= 10; }
            else { address[i] = HEX[pos as usize & 15]; pos >>= 4; }
            if pos == 0 { break; }
        }
        out.buf.extend_from_slice(&address[i.min(12)..]);
        let start = out.buf.len();
        let text = self.ascii;
        out.buf.resize(start + text + row.len() + 1, b' ');
        let line = &mut out.buf[start..];
        for (i, &c) in row.iter().enumerate() {
            let p = self.slots[i] as usize;
            if f.bits { bits(&mut line[p..p + 8], c); }
            else if let Some(d) = line.get_mut(p..p + 2) { d.copy_from_slice(&self.pair[c as usize]); }
            line[text + i] = self.text[c as usize];
        }
        line[text + row.len()] = b'\n';
        if f.color {
            let n = self.color(line, row, kind);
            out.buf.truncate(start);
            out.buf.extend_from_slice(&self.painted[..n]);
        }
        out.check();
    }
    fn color(&mut self, line: &[u8], row: &[u8], kind: Row) -> usize {
        let f = self.fmt;
        let tags = &mut self.tags;
        tags.resize(11 * 256, 0);
        tags[..=line.len()].fill(0);
        if !f.bits && row.len() < f.cols {
            let stop = if f.little { row.len().next_multiple_of(f.group) } else { row.len() };
            if stop > row.len() {
                let p = (stop / f.group - 1) * (2 * f.group + 1);
                tags[p..p + stop - row.len()].fill(1);
            }
            if stop < f.cols {
                let missing = f.cols - stop;
                let p = stop * 2 + stop / f.group + missing + missing / f.group;
                tags[p..p + missing].fill(1);
            }
        }
        for (i, &c) in row.iter().enumerate() {
            let tag = self.shades[c as usize];
            let p = self.slots[i] as usize;
            if f.bits { tags[p..p + 8].fill(tag); } else { tags[p..p + 2].fill(tag); }
            tags[self.ascii + i] = tag;
        }
        // Autoskip saves the second row through its newline. The final duplicate has blank colors.
        if kind == Row::Saved { tags[line.len()] = 0; }
        if kind == Row::Last { tags[..line.len()].fill(0); }
        // A color change adds at most one reset and one escape. Merge adjacent equal colors.
        let max = line.len() * 12 + 4;
        if self.painted.len() < max { self.painted.resize(max, 0); }
        let dst = &mut self.painted;
        let (mut prev, mut used) = (0, 0);
        for (&tag, &c) in tags.iter().zip(line) {
            if tag != prev {
                if prev != 0 { dst[used..used + 4].copy_from_slice(b"\x1b[0m"); used += 4; }
                if tag != 0 {
                    dst[used..used + 7].copy_from_slice(b"\x1b[1;30m");
                    dst[used + 5] = b'0' + tag;
                    used += 7;
                }
                prev = tag;
            }
            dst[used] = c;
            used += 1;
        }
        if tags[line.len()] != 0 { dst[used..used + 4].copy_from_slice(b"\x1b[0m"); used += 4; }
        used
    }
}
