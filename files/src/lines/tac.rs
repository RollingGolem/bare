use super::*;

const LONG: &[Long] = &[Long("before", l(b'b'), 0), Long("regex", l(b'r'), 0), Long("separator", l(b's'), 1), HELP, VERSION];

enum Sep { Text(Arg, bool), LineStart(Option<Box<Regex>>), Boundary(u8), Dots(usize), Pattern(Box<Regex>, bool) }

pub(super) fn run(args: Args) -> i32 {
    let (mut before, mut regex, mut sep): (_, _, Arg) = (false, false, b"\n");
    let mut o = Options::new(args, b"s", b"", LONG, usage1);
    while let Some((c, v)) = option(&mut o, args) {
        match c {
            b'b' => before = true, b'r' => regex = true, b's' => sep = v,
            _ => o.invalid(c as u32),
        }
    }
    let mut sep = if !regex { Sep::Text(if sep.is_empty() { b"\0" } else { sep }, false) } else {
        match sep {
            b"" => die(1, &[b"separator cannot be empty"]),
            b"$" => { before = true; Sep::Text(b"\n", false) }
            b"^" => Sep::LineStart(None),
            s if s.starts_with(b".") && s.strip_suffix(b"+").unwrap_or(s).iter().all(|&c| c == b'.') =>
                Sep::Dots(s.len() - s.ends_with(b"+") as usize),
            [b'\\', c @ (b'b' | b'B' | b'<' | b'>')] => Sep::Boundary(*c),
            s if !s.iter().any(|c| b"\\[.*+?^$".contains(c)) => Sep::Text(s, s.len() > 1),
            s => {
                let mut r = compile(args, s, true, false).unwrap_or_else(|e| die(1, &[e.as_bytes()]));
                if s.starts_with(b"^") && !s[1..].contains(&b'^') && !s.contains(&b'$') && rt::memmem(s, b"\\|").is_none() {
                    Sep::LineStart(Some(Box::new(r)))
                } else {
                    if s.contains(&b'^') || s.contains(&b'$') { r.lines(); }
                    Sep::Pattern(Box::new(r), loc::cur(0).utf8 && wide_search(s))
                }
            }
        }
    };
    let (mut buf, mut out) = (vec![], Out::new());
    let st = inputs(o.free, |fd| {
        let end = sys::lseek(fd, 0, 2);
        let (input, n) = if end > 0 { (fd, end as usize) } else if let Some(tmp) = spool(fd, &mut buf, SIZE, None)? { tmp } else {
            let mut n = buf.len();
            let (mut left, mut block) = (0, 0);
            while n != 0 {
                let take = sep.take(n, left, &mut block, false);
                n -= take;
                left = sep.reverse(&buf[n..n+take+left], take, before, &mut out);
            }
            out.put(&buf[..left]);
            return Ok(());
        };
        let result = sep.file(input, n, &mut buf, before, &mut out);
        if input != fd { close(input); }
        result
    });
    out.flush();
    st
}

impl Sep {
    fn take(&self, n: usize, kept: usize, block: &mut usize, stdin: bool) -> usize {
        if !stdin && matches!(self, Sep::Text([_], _)) { return n.min(SIZE.max(kept)); }
        // Anchors, overlapping separators and the position left on stdin expose block boundaries.
        if *block == 0 {
            *block = 8192;
            if let Sep::Text(s, false) = self { while s.len() >= *block/2 { *block *= 2; } }
            return (n-1)%*block + 1;
        }
        if kept > *block { *block *= 2; }
        n.min(*block)
    }

    fn file(&mut self, fd: i32, mut n: usize, buf: &mut Vec<u8>, before: bool, out: &mut Out) -> Result<(), i32> {
        let (mut kept, mut block) = (0, 0);
        let (mut tail, mut scratch) = (0, None);
        let (mut left, mut position) = (0, 0);
        let track = fd == 0 && matches!(self, Sep::Text([_], _));
        while n != 0 {
            // A long record can grow a logical stdin block beyond the physical buffer.
            if left == 0 {
                left = self.take(n, if track { kept+tail } else { kept }, &mut block, track);
                position = left;
            }
            let take = if track { left.min(SIZE) } else { left };
            left -= take;
            n -= take;
            if buf.len() < kept + take { buf.resize(kept + take, 0); }
            buf.copy_within(..kept, take);
            if sys::lseek(fd, n as i64, 0) < 0 { return Err(sys::errno()); }
            let mut got = 0;
            while got < take {
                let r = bare::fs::read_some(fd, None, &mut buf[got..take])?;
                if r == 0 { buf.copy_within(take..take+kept, got); break; }
                got += r;
            }
            if tail != 0 {
                // The rest of this long record is already on disk. Find its beginning
                // and copy it forward from the end of the block we just read.
                let Sep::Text([sep], _) = self else { unreachable!() };
                let cut = match rt::memrchr(&buf[..got], *sep) {
                    Some(i) => i + !before as usize,
                    None if n == 0 => 0,
                    None => { tail += got; continue; }
                };
                emit(out, &buf[cut..got]);
                out.flush();
                copy(fd, scratch.get_or_insert_with(|| Buf::new(SIZE)), tail as u64)?;
                tail = 0;
                got = cut;
            }
            kept = self.reverse(&buf[..got+kept], got, before, out);
            if n != 0 && kept >= 4*SIZE && matches!(self, Sep::Text([_], _)) {
                tail = core::mem::take(&mut kept);
            }
        }
        emit(out, &buf[..kept]);
        if track && block > SIZE { sys::lseek(fd, position as i64, 0); }
        Ok(())
    }

    /// The next search stops before the last match, even if the separator belongs to the record on its left.
    fn reverse(&mut self, t: &[u8], added: usize, before: bool, out: &mut Out) -> usize {
        let (mut scan, mut end) = (t.len(), t.len());
        while scan > 0 {
            let (a, b) = match self {
                Sep::Text(word, re) => {
                    // Only regex search revisits a separator retained from the last block.
                    let n = if *re { t.len() } else { added };
                    return if word.len() == 1 && t.len() < 2*SIZE { reverse_text::<true>(t, n, word, before, out) }
                        else { reverse_text::<false>(t, n, word, before, out) };
                }
                Sep::LineStart(pattern) => {
                    let mut k = scan;
                    loop {
                        if k == 0 { return end; }
                        k = rt::memrchr(&t[..k-1], b'\n').map_or(0, |i| i+1);
                        let Some(re) = pattern else { break (k, k); };
                        if let Some((0, len)) = re.find(&t[k..scan], 0) { break (k, k+len); }
                    }
                }
                Sep::Boundary(kind) => {
                    let Some(k) = word_boundary(&t[..scan], *kind) else { break };
                    (k, k)
                }
                Sep::Dots(n) => {
                    let Some(m) = dots(&t[..scan], *n) else { break };
                    m
                }
                Sep::Pattern(re, wide) => {
                    let Some(m) = rightmost(re, &t[..scan], *wide) else { break };
                    m
                }
            };
            let cut = if before { a } else { b };
            emit(out, &t[cut..end]);
            end = cut;
            scan = a;
        }
        end
    }
}

// Find the character containing this byte, including glibc's extended UTF-8.
fn character(s: &[u8], at: usize, utf8: bool, dot: bool) -> (usize, u32, usize) {
    if !utf8 || s[at] < 128 { return (at, s[at] as u32, at+1); }
    let mut i = at;
    while i > 0 && at-i < 5 && s[i] & 0xc0 == 0x80 { i -= 1; }
    let (c, n) = loc::decode(s, i, true);
    if n > 1 && i+n > at { return (i, c, i+n); }
    if (0xf4..=0xfd).contains(&s[i]) || dot && s[i] == 0xed {
        let end = i + s[i].leading_ones() as usize;
        let min = match s[i] { 0xf4 => 0x90, 0xf8 => 0x88, 0xfc => 0x84, _ => 0x80 };
        if at < end && end <= s.len() && s[i+1] >= min && s[i+1..end].iter().all(|&c| c & 0xc0 == 0x80) {
            return (i, 0xfffd, end);
        }
    }
    (at, 0xdc00 + s[at] as u32, at+1)
}

fn dots(s: &[u8], count: usize) -> Option<(usize,usize)> {
    let utf8 = loc::cur(0).utf8;
    let (mut at, mut end, mut run) = (s.len(), s.len(), 0);
    while at > 0 {
        let (i, c, _) = character(s, at-1, utf8, true);
        at = i;
        if c == 10 || (0xdc80..0xdd00).contains(&c) { end = i; run = 0; }
        else { run += 1; if run == count { return Some((i, end)); } }
    }
    None
}

fn word_boundary(s: &[u8], kind: u8) -> Option<usize> {
    let utf8 = loc::cur(0).utf8;
    let previous = |end| {
        let (i, c, _) = character(s, end-1, utf8, false);
        // Word assertions use the Latin-1 class of an undecodable byte.
        let c = if (0xdc80..0xdd00).contains(&c) { s[i] as u32 } else { c };
        (i, c == 95 || (utf8 || c < 128) && loc::is(loc::ALNUM, c))
    };
    let (mut i, mut right) = previous(s.len());
    while i > 0 {
        let (j, left) = previous(i);
        if match kind { b'b' => left != right, b'B' => left == right, b'<' => !left && right, _ => left && !right } {
            return Some(i);
        }
        (i, right) = (j, left);
    }
    None
}

// Only regexes with character classes, ranges or complemented sets force
// glibc to consider empty matches exclusively at character boundaries.
fn wide_search(s: &[u8]) -> bool {
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        i += 1;
        if c == b'\\' {
            if matches!(s.get(i), Some(b'w' | b'W' | b's' | b'S')) { return true; }
            i += 1;
        } else if c == b'[' {
            let start = i;
            if s.get(i) == Some(&b'^') { return true; }
            while i < s.len() && (i == start || s[i] != b']') {
                if s[i] >= 128 || s[i] == b'-' && i > start && s.get(i+1) != Some(&b']') { return true; }
                i += 1;
            }
        }
    }
    false
}

/// Find a suffix with a match, then narrow it to the last possible start.
/// Keep the preceding text visible to anchors and word boundaries.
fn rightmost(re: &mut Regex, s: &[u8], wide: bool) -> Option<(usize, usize)> {
    let mut hi = s.len();
    let mut find = |mut from: usize| {
        if wide && s[from] & 0xc0 == 0x80 {
            let (start, _, end) = character(s, from, true, false);
            if start != from { from = end; }
        }
        re.find(s, from).filter(|m| m.0 < s.len())
    };
    let mut step = 1;
    let mut best = loop {
        let i = s.len().saturating_sub(step);
        if let Some(m) = find(i) { break m; }
        if i == 0 { return None; }
        hi = i;
        step *= 2;
    };
    while best.0+1 < hi {
        let mid = best.0 + (hi-best.0)/2;
        if let Some(m) = find(mid) { best = m; } else { hi = mid; }
    }
    Some(best)
}

#[target_feature(enable = "avx512bw")]
fn matches64(bytes: &[u8; 64], c: u8) -> u64 {
    use core::arch::x86_64::*;
    _mm512_cmpeq_epi8_mask(bare::simd::load64(bytes), _mm512_set1_epi8(c as i8))
}

// A mask can cover several short records. Consume its bits from right to left.
fn reverse_text<const BYTE: bool>(t: &[u8], mut n: usize, word: &[u8], before: bool, out: &mut Out) -> usize {
    use core::arch::x86_64::*;
    let last = if BYTE { 0 } else { word.len()-1 };
    n = n.min(t.len().saturating_sub(last));
    let (mut end, mut limit) = (t.len(), n);
    let shift = if before { 0 } else { last + 1 };
    // For ordinary blocks the sum of all reversed pieces fits in one reservation.
    if BYTE { out.buf.reserve(t.len()); }
    let mut record = |k: usize| {
        if !BYTE {
            if k >= limit || !t[k..].starts_with(word) { return; }
            limit = k.saturating_sub(last);
        }
        if BYTE { out.buf.extend_from_slice(&t[k+shift..end]); }
        else { emit(out, &t[k+shift..end]); }
        end = k+shift;
    };
    if BYTE && rt::has(2) {
        for part in t[..n].as_rchunks::<64>().1.iter().rev() {
            n -= 64;
            #[expect(unsafe_code, reason = "AVX-512BW dispatch after CPU and OS checks")]
            let mut hits = unsafe { matches64(part, word[0]) };
            while hits != 0 {
                let bit = 63 - hits.leading_zeros();
                record(n + bit as usize);
                hits ^= 1 << bit;
            }
        }
    }
    for part in t[..n].as_rchunks::<16>().1.iter().rev() {
        n -= 16;
        #[expect(unsafe_code, reason = "SSE2 is part of the x86-64 ABI")]
        let mut hits = unsafe {
            let eq = |p, c: u8| _mm_cmpeq_epi8(bare::simd::load16(p), _mm_set1_epi8(c as i8));
            let first = eq(part, word[0]);
            _mm_movemask_epi8(if BYTE { first } else { _mm_and_si128(first, eq(t[n+last..].first_chunk().unwrap(), word[last])) })
        };
        while hits != 0 {
            let bit = 31 - hits.leading_zeros();
            record(n + bit as usize);
            hits ^= 1 << bit;
        }
    }
    for k in (0..n).rev() { if t[k] == word[0] { record(k); } }
    if BYTE && out.buf.len() >= SIZE { out.flush(); }
    end
}
