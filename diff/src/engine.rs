// Match equal lines by number. A change is a pair of half-open line ranges.
use super::*;

#[derive(Clone, Copy, Default)]
pub struct Rules {
    pub case: bool, pub tabs: bool, pub trim: bool, pub spaces: bool, pub all: bool,
    pub tab: usize, pub horizon: usize, pub minimal: bool, pub speed: bool,
}
impl Rules {
    pub fn plain(self) -> bool { !(self.case || self.tabs || self.trim || self.spaces || self.all) }
    pub fn check_tail(self) -> bool { self.trim && !self.spaces && !self.all && locale::cur(0).utf8 }
    pub fn equal(self, a: &[u8], b: &[u8]) -> bool {
        a == b || !self.plain() && tokens(a, self).eq(tokens(b, self)) && (!self.check_tail() || trailing(a, b))
    }
}

pub struct Lines<'a> { data: &'a [u8], starts: Vec<usize>, pub base: usize }
impl<'a> Lines<'a> {
    pub fn new(data: &'a [u8], base: usize) -> Self {
        let mut starts = Vec::with_capacity(1 + if data.len() > 4096 { rt::count(data, b'\n') + 1 } else { data.len() / 16 });
        starts.push(0);
        let mut i = if data.len() >= 128 && rt::has(1) { unsafe { newlines(data, &mut starts) } } else { 0 };
        while let Some(k) = rt::memchr(&data[i..], b'\n') {
            i += k + 1;
            starts.push(i);
        }
        if starts.last() != Some(&data.len()) { starts.push(data.len()); }
        Self { data, starts, base }
    }
    pub fn len(&self) -> usize { self.starts.len() - 1 }
    pub fn raw(&self, i: usize) -> &'a [u8] { self.range(i, i + 1) }
    pub fn range(&self, i: usize, j: usize) -> &'a [u8] { &self.data[self.starts[i]..self.starts[j]] }
    pub fn body(&self, i: usize) -> &'a [u8] { body(self.raw(i)) }
}
#[target_feature(enable = "avx2")]
unsafe fn newlines(data: &[u8], starts: &mut Vec<usize>) -> usize {
    use core::arch::x86_64::*;
    let nl = _mm256_set1_epi8(b'\n' as i8);
    let (words, tail) = data.as_chunks::<32>();
    for (i, word) in words.iter().enumerate() {
        let eq = _mm256_cmpeq_epi8(_mm256_loadu_si256(word.as_ptr().cast()), nl);
        let mut mask = _mm256_movemask_epi8(eq) as u32;
        while mask != 0 {
            starts.push(32 * i + mask.trailing_zeros() as usize + 1);
            mask &= mask - 1;
        }
    }
    data.len() - tail.len()
}
pub fn body(s: &[u8]) -> &[u8] { s.strip_suffix(b"\n").unwrap_or(s) }

// A run that can be copied as one byte per display column.
pub fn printable(s: &[u8]) -> usize {
    use core::arch::x86_64::*;
    let mut i = 0;
    while i + 16 <= s.len() {
        let mask = unsafe {
            let v = _mm_loadu_si128(s.as_ptr().add(i).cast());
            _mm_movemask_epi8(_mm_or_si128(_mm_cmplt_epi8(v, _mm_set1_epi8(32)), _mm_cmpeq_epi8(v, _mm_set1_epi8(127)))) as u32
        };
        if mask != 0 { return i + mask.trailing_zeros() as usize; }
        i += 16;
    }
    while i < s.len() && (32..127).contains(&s[i]) { i += 1; }
    i
}

#[derive(Clone, Copy, Debug)]
pub struct Change { pub lo: [usize; 2], pub hi: [usize; 2], pub ignore: bool }
impl Change {
    pub fn len(&self, side: usize) -> usize { self.hi[side] - self.lo[side] }
    pub fn op(&self) -> u8 { if self.len(0) == 0 { b'a' } else if self.len(1) == 0 { b'd' } else { b'c' } }
}

// The multibyte locale also recognizes older, non-scalar UTF-8 forms.
pub fn decode(s: &[u8], i: usize, utf8: bool) -> (u32, usize) {
    if utf8 && (0xf4..=0xfd).contains(&s[i]) {
        let n = s[i].leading_ones() as usize;
        if let Some(bytes) = s.get(i..i + n) {
            let min = match s[i] { 0xf4 => 0x90, 0xf8 => 0x88, 0xfc => 0x84, _ => 0x80 };
            if bytes[1] >= min && bytes[1..].iter().all(|&x| x & 0xc0 == 0x80) {
                return (bytes[1..].iter().fold((bytes[0] & (0x7f >> n)) as u32, |v, b| v << 6 | (b & 63) as u32), n);
            }
        }
    }
    locale::decode(s, i, utf8)
}

fn columns(c: u32) -> isize {
    if matches!(c, 0 | 11 | 12) { return 0; }
    if c < 128 { return if (32..127).contains(&c) { 1 } else { -1 }; }
    if (0xdc80..=0xdcff).contains(&c) { return 1; }
    if !locale::cur(0).utf8 || !locale::is(8, c) { return -1; }
    if (0x20000..0x40000).contains(&c) { return 2; }
    let i = widths::RUNS.partition_point(|&x| x >> 11 <= c);
    if i == 0 { return 1; }
    let x = widths::RUNS[i - 1];
    if c - (x >> 11) <= (x >> 1) & 1023 { 2 * (x as isize & 1) } else { 1 }
}
pub fn width(c: u32) -> usize { if c >= 128 && !locale::cur(0).utf8 { 1 } else { columns(c).max(0) as usize } }

pub fn space(c: u32) -> bool { if c < 128 { c == 32 || (9..=13).contains(&c) } else { locale::cur(0).utf8 && locale::is(5, c) } }

fn trimmed(mut s: &[u8]) -> &[u8] {
    while let Some(&c) = s.last() {
        let mut i = s.len() - 1;
        if c >= 128 && locale::cur(0).utf8 {
            while i > 0 && s[i] & 0xc0 == 0x80 { i -= 1; }
            let (c, n) = locale::decode(s, i, true);
            if i + n != s.len() || !space(c) { break; }
        } else if !space(c as u32) { break; }
        s = &s[..i];
    }
    s
}

// GNU's multibyte -Z consumes one differing character on the stored line.
fn trailing(old: &[u8], new: &[u8]) -> bool {
    let tail = &body(old)[trimmed(old).len()..];
    let n = tail.iter().rposition(|b| b & 0xc0 != 0x80).unwrap_or(0);
    n == 0 || new[trimmed(new).len()..].starts_with(&tail[..n])
}

// Tabs and runs of spaces are counted, never expanded into a temporary line.
fn tokens(mut s: &[u8], r: Rules) -> impl Iterator<Item = usize> + '_ {
    let utf8 = locale::cur(0).utf8;
    if r.trim || r.spaces || r.all { s = trimmed(s); }
    let (mut col, mut blank, mut literal) = (0isize, false, false);
    core::iter::from_fn(move || loop {
        let &b = s.first()?;
        if r.tabs && !literal && matches!(b, b' ' | b'\t') {
            let start = col;
            while let Some(&c @ (b' ' | b'\t')) = s.first() {
                let tab = r.tab as isize;
                col = col.saturating_add(if c == b' ' { 1 } else { tab - col % tab });
                s = &s[1..];
            }
            return Some((1 << 63) | col.saturating_sub(start) as usize);
        }
        let (mut c, n) = if b < 128 { (b as u32, 1) } else { decode(s, 0, utf8) };
        s = &s[n..];
        if (r.all || r.spaces) && space(c) {
            if r.all || blank { continue; }
            blank = true;
            return Some(32);
        }
        blank = false;
        if r.tabs {
            match c {
                8 => col = (col - 1).max(0),
                13 => { col = 0; literal = false; }
                _ => {
                    let w = columns(c);
                    literal |= !utf8 && w < 0;
                    col = col.saturating_add(w);
                }
            }
        }
        if r.case && (c < 128 || utf8) { c = locale::lower(c); }
        return Some(c as usize);
    })
}

fn hash(s: &[u8], r: Rules) -> usize {
    const M: usize = 0x9e3779b97f4a7c15;
    let mut h = 0usize;
    if r.plain() {
        let (words, end) = s.as_chunks::<8>();
        for word in words { h = (h ^ usize::from_le_bytes(*word)).wrapping_mul(M); }
        for &b in end { h = h.wrapping_mul(257) ^ b as usize; }
        h ^= s.len();
    } else if !r.tabs && s.is_ascii() {
        let mut blank = false;
        let s = if r.trim || r.spaces { trim(s) } else { s };
        for &c in s {
            let b = if (r.all || r.spaces) && (c == 32 || (9..=13).contains(&c)) {
                if r.all || blank { continue; }
                blank = true;
                32
            } else {
                blank = false;
                if r.case { c.to_ascii_lowercase() } else { c }
            };
            h = h.wrapping_mul(257) ^ b as usize;
        }
    } else {
        for k in tokens(s, r) { h = h.wrapping_mul(257) ^ k; }
    }
    h = (h ^ (h >> 32)).wrapping_mul(M);
    h ^ (h >> 32)
}

// Hash collisions are resolved by comparing the actual lines.
fn numbers(files: [&Lines; 2], lo: usize, len: [usize; 2], r: Rules) -> [Vec<u32>; 2] {
    let n = len[0] + len[1];
    if n >= u32::MAX as usize { cli::die(2, &[b"too many lines"]); }
    let mut slots = vec![0u32; (n + n / 3 + 1).next_power_of_two()];
    let mask = slots.len() - 1;
    let mut out = len.map(Vec::with_capacity);
    let check_tail = r.check_tail();
    for k in 0..2 {
        for i in 0..len[k] {
            let line = files[k].raw(lo + i);
            let mut p = hash(line, r) & mask;
            let mut latest = 0;
            loop {
                let id = slots[p];
                if id == 0 {
                    if latest != 0 { out[k].push(latest); break; }
                    slots[p] = (i + k * len[0] + 1) as u32;
                } else {
                    let j = id as usize - 1;
                    let other = if j < len[0] { files[0].raw(lo + j) } else { files[1].raw(lo + j - len[0]) };
                    if r.equal(other, line) {
                        if !check_tail { out[k].push(id); break; }
                        latest = latest.max(id);
                    }
                    p = (p + 1) & mask;
                    continue;
                }
                out[k].push(slots[p]);
                break;
            }
        }
    }
    out
}

// An unmatched line cannot be part of the common subsequence. Also skip
// isolated, very frequent matches buried in a run of unmatched lines.
fn discard(ids: &[u32], counts: &[u32], changed: &mut [bool]) -> (Vec<u32>, Vec<u32>) {
    let many = 5 << ((ids.len() / 64).max(1).ilog2() / 2);
    let mut flags: Bytes = ids.iter().map(|&id| match counts[id as usize] {
        0 => 1, n if n > many => 2, _ => 0,
    }).collect();
    let mut i = 0;
    while i < flags.len() {
        if flags[i] != 1 { flags[i] = 0; i += 1; continue; }
        let start = i;
        while i < flags.len() && flags[i] != 0 { i += 1; }
        let run = &mut flags[start..i];
        let end = run.iter().rposition(|&k| k == 1).unwrap() + 1;
        run[end..].fill(0);
        let run = &mut run[..end];
        let frequent = rt::count(run, 2);
        if frequent == 0 { continue; }
        if frequent * 4 > end {
            for x in run { if *x == 2 { *x = 0; } }
            continue;
        }
        let longest = 1 << ((end / 4).ilog2() / 2);
        for group in run.split_mut(|&k| k == 1) {
            if group.len() > longest { group.fill(0); }
        }
        // Retain context at both edges until three definite misses.
        for back in [false, true] {
            let mut misses = 0;
            for j in 0..end {
                let x = &mut run[if back { end - j - 1 } else { j }];
                if *x == 1 {
                    misses += 1;
                    if misses == 3 || j >= 8 { break; }
                } else { *x = 0; misses = 0; }
            }
        }
    }
    let n = rt::count(&flags, 0);
    if n == ids.len() { return (vec![], vec![]); }
    let mut keep = Vec::with_capacity(n);
    let mut indices = Vec::with_capacity(n);
    for (i, &x) in flags.iter().enumerate() {
        if x != 0 { changed[i] = true; }
        else { keep.push(ids[i]); indices.push(i as u32); }
    }
    (keep, indices)
}

// Search from both corners of the edit graph, one diagonal per possible
// difference in line numbers. The meeting point splits a shortest path.
struct Search { f: Vec<isize>, b: Vec<isize>, limit: usize, speed: bool }
impl Search {
    fn split(&mut self, a: &[u32], b: &[u32], exact: bool) -> (usize, usize, [bool; 2]) {
        let (n, m) = (a.len(), b.len());
        let last = n + m + 1;
        let (mut fl, mut fh, mut bl, mut bh) = (m + 1, m + 1, n + 1, n + 1);
        let (f, back) = (&mut self.f, &mut self.b);
        f[fl] = 0;
        back[bl] = n as isize;
        let odd = (n ^ m) & 1 != 0;
        for d in 1.. {
            let mut long = false;
            if fl > 1 { fl -= 1; f[fl - 1] = -1; } else { fl += 1; }
            if fh < last { fh += 1; f[fh + 1] = -1; } else { fh -= 1; }
            for k in (fl..=fh).rev().step_by(2) {
                let mut x = (f[k - 1] + 1).max(f[k + 1]) as usize;
                let mut y = x + m + 1 - k;
                let start = x;
                while x < n && y < m && a[x] == b[y] { x += 1; y += 1; }
                long |= x - start > 20;
                f[k] = x as isize;
                if odd && bl <= k && k <= bh && back[k] <= x as isize { return (x, y, [true; 2]); }
            }
            if bl > 1 { bl -= 1; back[bl - 1] = isize::MAX; } else { bl += 1; }
            if bh < last { bh += 1; back[bh + 1] = isize::MAX; } else { bh -= 1; }
            for k in (bl..=bh).rev().step_by(2) {
                let mut x = back[k - 1].min(back[k + 1] - 1);
                let mut y = x + (m + 1) as isize - k as isize;
                let start = x;
                while x > 0 && y > 0 && a[x as usize - 1] == b[y as usize - 1] { x -= 1; y -= 1; }
                long |= start - x > 20;
                back[k] = x;
                if !odd && fl <= k && k <= fh && f[k] >= x { return (x as usize, y as usize, [true; 2]); }
            }
            if exact { continue; }
            // -H can split early at a long match far down a diagonal.
            // Only the half beyond that match needs further heuristics.
            if self.speed && d > 200 && long {
                for (front, l, h) in [(true, fl, fh), (false, bl, bh)] {
                    let mut best = (0, 0, 0);
                    for k in (l..=h).rev().step_by(2) {
                        let x = if front { f[k] } else { back[k] };
                        let y = x + (m + 1) as isize - k as isize;
                        let (x, y) = (x as usize, y as usize);
                        if x >= n || y >= m || x == 0 || y == 0 { continue; }
                        let (u, v) = if front { (x, y) } else { (n - x, m - y) };
                        if u.min(v) < 20 || u + v <= best.0.max(12 * (d + u.abs_diff(v))) { continue; }
                        let (i, j) = if front { (x - 20, y - 20) } else { (x, y) };
                        if a[i..i + 20] == b[j..j + 20] { best = (u + v, x, y); }
                    }
                    if best.0 != 0 { return (best.1, best.2, [front, !front]); }
                }
            }
            if d >= self.limit {
                let mut best = (0, n, 0, true);
                for (front, l, h) in [(false, bl, bh), (true, fl, fh)] {
                    for k in (l..=h).rev().step_by(2) {
                        let x = if front { f[k] } else { back[k] };
                        let y = x + (m + 1) as isize - k as isize;
                        let (x, y) = (x.clamp(0, n as isize) as usize, y.clamp(0, m as isize) as usize);
                        let gain = if front { x + y } else { n + m - x - y };
                        if gain > best.0 && gain < n + m { best = (gain, x, y, front); }
                    }
                }
                return (best.1, best.2, [best.3, !best.3]);
            }
        }
        unreachable!()
    }
    fn mark(&mut self, a: &[u32], b: &[u32], indices: &[Vec<u32>; 2], changed: &mut [Vec<bool>; 2]) {
        let mut work = vec![(0, a.len(), 0, b.len(), self.limit == usize::MAX)];
        while let Some((mut x, mut u, mut y, mut v, exact)) = work.pop() {
            while x < u && y < v && a[x] == b[y] { x += 1; y += 1; }
            while x < u && y < v && a[u - 1] == b[v - 1] { u -= 1; v -= 1; }
            if x == u || y == v {
                for (k, range) in [(0, x..u), (1, y..v)] {
                    for i in range { changed[k][indices[k].get(i).map_or(i, |&j| j as usize)] = true; }
                }
            } else {
                let (dx, dy, [left, right]) = self.split(&a[x..u], &b[y..v], exact);
                work.push((x + dx, u, y + dy, v, right));
                work.push((x, x + dx, y, y + dy, left));
            }
        }
    }
}

// Slide each run among repeated lines. Prefer joining adjacent changes,
// then matching the other file's boundary, then the latest position.
fn shift(seq: &[u32], changed: &mut [bool], other: &[bool]) {
    let (mut i, mut j) = (0, 0);
    while i < seq.len() {
        while other[j] { j += 1; }
        if !changed[i] { i += 1; j += 1; continue; }
        let mut start = i;
        while changed[i] { i += 1; }
        loop {
            let len = i - start;
            while start > 0 && seq[start - 1] == seq[i - 1] {
                start -= 1; i -= 1;
                changed[start] = true; changed[i] = false;
                while start > 0 && changed[start - 1] { start -= 1; }
                j -= 1;
                while other[j] { j -= 1; }
            }
            let mut align = if j > 0 && other[j - 1] { i } else { usize::MAX };
            while i < seq.len() && seq[i] == seq[start] {
                changed[start] = false; changed[i] = true;
                start += 1; i += 1;
                while changed[i] { i += 1; }
                j += 1;
                while other[j] { j += 1; align = i; }
            }
            if i - start != len { continue; }
            while i > align {
                start -= 1; i -= 1;
                changed[start] = true; changed[i] = false;
                j -= 1;
                while other[j] { j -= 1; }
            }
            break;
        }
    }
}

// Isolated edits need no edit graph if their lines never occur on the
// opposite side. A hash collision simply takes the general path.
fn isolated([a, b]: [&Lines; 2], lo: usize, [n, m]: [usize; 2], r: Rules) -> Option<Vec<Change>> {
    let mut edits = vec![];
    let mut hashes = vec![];
    let (mut i, mut j) = (lo, lo);
    let aligned = |i, j| if i == n || j == m { i == n && j == m } else { a.raw(i) == b.raw(j) };
    while i < n || j < m {
        if aligned(i, j) { i += 1; j += 1; continue; }
        if edits.len() >= (n.min(m) - lo) / 16 { return None; }
        let start = [i, j];
        if i < n && aligned(i + 1, j) { i += 1; }
        else if j < m && aligned(i, j + 1) { j += 1; }
        else if i < n && j < m && aligned(i + 1, j + 1) { i += 1; j += 1; }
        else { return None; }
        if i != start[0] { hashes.push((hash(a.raw(start[0]), r), false)); }
        if j != start[1] { hashes.push((hash(b.raw(start[1]), r), true)); }
        edits.push(Change { lo: start, hi: [i, j], ignore: false });
    }
    hashes.sort_unstable();
    hashes.dedup();
    if hashes.windows(2).any(|w| w[0].0 == w[1].0) { return None; }
    let mut start = lo;
    for (end, next) in edits.iter().map(|e| (e.lo[0], e.hi[0])).chain([(n, n)]) {
        for i in start..end {
            if hashes.binary_search_by_key(&hash(a.raw(i), r), |x| x.0).is_ok() { return None; }
        }
        start = next;
    }
    Some(edits)
}

pub fn script(files: [&Lines; 2], r: Rules) -> Vec<Change> {
    let [a, b] = files;
    let (n, m) = (a.len(), b.len());
    let (mut lo, mut end) = (0, 0);
    while lo < n.min(m) && a.raw(lo) == b.raw(lo) { lo += 1; }
    if lo == n && lo == m { return vec![]; }
    while lo + end < n.min(m) && a.raw(n - end - 1) == b.raw(m - end - 1) { end += 1; }
    lo = lo.saturating_sub(r.horizon);
    end = end.saturating_sub(r.horizon);
    let len = [n - lo - end, m - lo - end];
    let replace = || vec![Change { lo: [lo; 2], hi: [n - end, m - end], ignore: false }];
    if len.contains(&0) { return replace(); }
    if len[0].min(len[1]) >= 256 && n.abs_diff(m) <= len[0].min(len[1]) / 16 {
        if let Some(v) = isolated(files, lo, [n - end, m - end], r) { return v; }
    }

    let ids = numbers(files, lo, len, r);
    if ids[0] == ids[1] { return vec![]; }
    // A number beyond the first file's range occurs only in the second.
    if ids[1].iter().all(|&id| id as usize > len[0]) { return replace(); }
    let mut changed = len.map(|n| vec![false; n + 1]);
    let mut keep = [vec![], vec![]];
    let mut indices = [vec![], vec![]];
    if !r.minimal {
        let mut counts = vec![0u32; len[0] + len[1] + 1];
        for k in 0..2 {
            if k == 1 { counts.fill(0); }
            for &id in &ids[1 - k] { counts[id as usize] += 1; }
            (keep[k], indices[k]) = discard(&ids[k], &counts, &mut changed[k]);
            if keep[k].is_empty() && changed[k][0] { return replace(); }
        }
    }
    let [x, y] = [0, 1].map(|k| if indices[k].is_empty() { &ids[k] } else { &keep[k] });
    if !x.is_empty() && !y.is_empty() {
        let size = x.len() + y.len() + 3;
        let limit = if r.minimal { usize::MAX } else { (1 << size.ilog2().div_ceil(2)).max(4096) };
        let mut search = Search { f: vec![0; size], b: vec![0; size], limit, speed: r.speed };
        search.mark(x, y, &indices, &mut changed);
    }
    let [cx, cy] = &mut changed;
    shift(&ids[0], cx, cy);
    shift(&ids[1], cy, cx);
    let mut edits = vec![];
    let (mut i, mut j) = (0, 0);
    while i < len[0] || j < len[1] {
        if !cx[i] && !cy[j] { i += 1; j += 1; continue; }
        let start = [i + lo, j + lo];
        while cx[i] { i += 1; }
        while cy[j] { j += 1; }
        edits.push(Change { lo: start, hi: [i + lo, j + lo], ignore: false });
    }
    edits
}
