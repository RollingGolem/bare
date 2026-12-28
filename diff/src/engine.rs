// Match equal lines by number. A change is a pair of half-open line ranges.
use super::*;

#[derive(Clone, Copy, Default)]
pub struct Rules {
    pub case: bool, pub tabs: bool, pub trim: bool, pub spaces: bool, pub all: bool,
    pub tab: usize, pub horizon: usize, pub minimal: bool, pub speed: bool,
}
impl Rules {
    pub fn plain(self) -> bool { !(self.case || self.tabs || self.trim || self.spaces || self.all) }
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

#[derive(Clone, Copy, Debug)]
pub struct Change { pub lo: [usize; 2], pub hi: [usize; 2], pub ignore: bool }
impl Change {
    pub fn len(&self, side: usize) -> usize { self.hi[side] - self.lo[side] }
    pub fn op(&self) -> u8 { if self.len(0) == 0 { b'a' } else if self.len(1) == 0 { b'd' } else { b'c' } }
}

pub fn width(c: u32) -> usize {
    match c {
        0x300..=0x36f | 0x591..=0x5bd | 0x64b..=0x65f | 0x200b..=0x200f | 0x20d0..=0x20ff | 0xfe00..=0xfe0f => 0,
        0x1100..=0x115f | 0x2e80..=0x303e | 0x3041..=0x33ff | 0x3400..=0x4dbf | 0x4e00..=0xa4cf |
        0xa960..=0xa97c | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe6f | 0xff01..=0xff60 |
        0xffe0..=0xffe6 | 0x1f300..=0x1f64f | 0x1f680..=0x1f6ff | 0x1f900..=0x1f9ff | 0x1fa70..=0x1faff | 0x20000..=0x3fffd => 2,
        _ => 1,
    }
}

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
    let (mut col, mut blank) = (0usize, false);
    core::iter::from_fn(move || loop {
        let &b = s.first()?;
        if r.tabs && !r.spaces && !r.all && matches!(b, b' ' | b'\t') {
            let start = col;
            while let Some(&c @ (b' ' | b'\t')) = s.first() {
                col = col.saturating_add(if c == b' ' { 1 } else { r.tab - col % r.tab });
                s = &s[1..];
            }
            return Some((1 << 63) | (col - start));
        }
        let (mut c, n) = if b < 128 { (b as u32, 1) } else { locale::decode(s, 0, utf8) };
        s = &s[n..];
        if (r.all || r.spaces) && space(c) {
            if r.all || blank { continue; }
            blank = true;
            return Some(32);
        }
        blank = false;
        if r.tabs { col = match c { 8 => col.saturating_sub(1), 13 => 0, _ => col.saturating_add(width(c)) }; }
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
    let check_tail = r.trim && !r.spaces && !r.all && locale::cur(0).utf8;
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
                    if line == other || !r.plain() && tokens(line, r).eq(tokens(other, r)) && (!check_tail || trailing(other, line)) {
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
struct Search { f: Vec<isize>, b: Vec<isize>, limit: usize }
impl Search {
    fn split(&mut self, a: &[u32], b: &[u32]) -> (usize, usize) {
        let (n, m) = (a.len(), b.len());
        let last = n + m + 1;
        let (mut fl, mut fh, mut bl, mut bh) = (m + 1, m + 1, n + 1, n + 1);
        let (f, back) = (&mut self.f, &mut self.b);
        f[fl] = 0;
        back[bl] = n as isize;
        let odd = (n ^ m) & 1 != 0;
        for d in 1.. {
            if fl > 1 { fl -= 1; f[fl - 1] = -1; } else { fl += 1; }
            if fh < last { fh += 1; f[fh + 1] = -1; } else { fh -= 1; }
            for k in (fl..=fh).rev().step_by(2) {
                let mut x = (f[k - 1] + 1).max(f[k + 1]) as usize;
                let mut y = x + m + 1 - k;
                while x < n && y < m && a[x] == b[y] { x += 1; y += 1; }
                f[k] = x as isize;
                if odd && bl <= k && k <= bh && back[k] <= x as isize { return (x, y); }
            }
            if bl > 1 { bl -= 1; back[bl - 1] = isize::MAX; } else { bl += 1; }
            if bh < last { bh += 1; back[bh + 1] = isize::MAX; } else { bh -= 1; }
            for k in (bl..=bh).rev().step_by(2) {
                let mut x = back[k - 1].min(back[k + 1] - 1);
                let mut y = x + (m + 1) as isize - k as isize;
                while x > 0 && y > 0 && a[x as usize - 1] == b[y as usize - 1] { x -= 1; y -= 1; }
                back[k] = x;
                if !odd && fl <= k && k <= fh && f[k] >= x { return (x as usize, y as usize); }
            }
            if d >= self.limit {
                let mut best = (0, 0, 0);
                for (front, l, h) in [(true, fl, fh), (false, bl, bh)] {
                    for k in (l..=h).rev().step_by(2) {
                        let x = if front { f[k] } else { back[k] };
                        let y = x + (m + 1) as isize - k as isize;
                        let (x, y) = (x.clamp(0, n as isize) as usize, y.clamp(0, m as isize) as usize);
                        let gain = if front { x + y } else { n + m - x - y };
                        if gain > best.0 && gain < n + m { best = (gain, x, y); }
                    }
                }
                return if best.0 == 0 { (n, 0) } else { (best.1, best.2) };
            }
        }
        unreachable!()
    }
    fn mark(&mut self, a: &[u32], b: &[u32], indices: &[Vec<u32>; 2], changed: &mut [Vec<bool>; 2]) {
        let mut work = vec![(0, a.len(), 0, b.len())];
        while let Some((mut x, mut u, mut y, mut v)) = work.pop() {
            while x < u && y < v && a[x] == b[y] { x += 1; y += 1; }
            while x < u && y < v && a[u - 1] == b[v - 1] { u -= 1; v -= 1; }
            if x == u || y == v {
                for (k, range) in [(0, x..u), (1, y..v)] {
                    for i in range { changed[k][indices[k].get(i).map_or(i, |&j| j as usize)] = true; }
                }
            } else {
                let (dx, dy) = self.split(&a[x..u], &b[y..v]);
                work.push((x + dx, u, y + dy, v));
                work.push((x, x + dx, y, y + dy));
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

// Isolated replacements need no edit graph if none of the changed lines
// occur elsewhere. A hash collision simply takes the general path.
fn replacements([a, b]: [&Lines; 2], lo: usize, n: usize, r: Rules) -> Option<Vec<Change>> {
    let mut edits = vec![];
    let mut hashes = vec![];
    let mut prev = None;
    for i in lo..lo + n {
        let (x, y) = (a.raw(i), b.raw(i));
        if x == y { continue; }
        if prev == Some(i) || edits.len() >= n / 16 { return None; }
        prev = Some(i + 1);
        edits.push(Change { lo: [i; 2], hi: [i + 1; 2], ignore: false });
        hashes.extend([hash(x, r), hash(y, r)]);
    }
    hashes.sort_unstable();
    if hashes.windows(2).any(|w| w[0] == w[1]) { return None; }
    let mut start = lo;
    for end in edits.iter().map(|e| e.lo[0]).chain([lo + n]) {
        for i in start..end {
            if hashes.binary_search(&hash(a.raw(i), r)).is_ok() { return None; }
        }
        start = end + 1;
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
    if len.contains(&0) { return vec![Change { lo: [lo; 2], hi: [n - end, m - end], ignore: false }]; }
    if r.plain() && n == m && len[0] >= 256 {
        if let Some(v) = replacements(files, lo, len[0], r) { return v; }
    }

    let ids = numbers(files, lo, len, r);
    if ids[0] == ids[1] { return vec![]; }
    let mut changed = len.map(|n| vec![false; n + 1]);
    let mut keep = [vec![], vec![]];
    let mut indices = [vec![], vec![]];
    if !r.minimal {
        let mut counts = vec![0u32; len[0] + len[1] + 1];
        for k in 0..2 {
            if k == 1 { counts.fill(0); }
            for &id in &ids[1 - k] { counts[id as usize] += 1; }
            (keep[k], indices[k]) = discard(&ids[k], &counts, &mut changed[k]);
            if keep[k].is_empty() && changed[k][0] {
                return vec![Change { lo: [lo; 2], hi: [n - end, m - end], ignore: false }];
            }
        }
    }
    let [x, y] = [0, 1].map(|k| if indices[k].is_empty() { &ids[k] } else { &keep[k] });
    if !x.is_empty() && !y.is_empty() {
        let size = x.len() + y.len() + 3;
        let limit = if r.minimal { usize::MAX } else { (1 << ((size.ilog2() + 1) / 2)).max(4096) };
        let mut search = Search { f: vec![0; size], b: vec![0; size], limit };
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
