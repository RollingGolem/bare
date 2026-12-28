// Combine two edit scripts on a common input. No child processes or temporary files.
use super::*;

const HORIZON: usize = 100;

// Compare the third input against the prefix shared by the other two.
// Keep just the lookback needed by the two edit searches.
fn skip(fd: &Input, [v, a, b]: &mut [Bytes; 3]) -> Result<usize, i32> {
    let mut at = 0;
    while at + BLOCK <= a.len().min(b.len()) {
        let chunk = &a[at..at + BLOCK];
        if chunk != &b[at..at + BLOCK] { break; }
        fd.read(v, BLOCK)?;
        if v != chunk { break; }
        v.clear();
        at += BLOCK;
    }
    let cut = compare::rewind(&a[..at], HORIZON);
    if at != 0 { v.splice(..0, a[cut..at].iter().copied()); }
    if cut != 0 { b.drain(..cut); b.shrink_to_fit(); }
    Ok(cut)
}

const LONG: &[Long] = &[
    Long("diff-program", 256, 1), Long("easy-only", b'3' as u32, 0), Long("ed", b'e' as u32, 0),
    Long("help", 257, 0), Long("initial-tab", b'T' as u32, 0), Long("label", b'L' as u32, 1),
    Long("merge", b'm' as u32, 0), Long("overlap-only", b'x' as u32, 0), Long("show-all", b'A' as u32, 0),
    Long("show-overlap", b'E' as u32, 0), Long("strip-trailing-cr", 258, 0), Long("text", b'a' as u32, 0),
    Long("version", b'v' as u32, 0),
];
const HELP: &[u8] = b"Usage: diff3 [OPTION]... MYFILE OLDFILE YOURFILE
Compare three files. A file named - is standard input.

  -m, --merge          merge changes into MYFILE and write to stdout
  -A, --show-all       mark conflicts, including changes already merged
  -e, --ed             write an ed script applying YOURFILE's changes
  -E, --show-overlap   mark overlapping changes
  -3, --easy-only      take only nonoverlapping changes
  -x, --overlap-only   take only overlapping changes
  -i                   end an ed script with write and quit
  -T, --initial-tab    indent reports with a tab
  -L, --label=LABEL    replace a file name in markers (up to three)
  -a, --text           compare binary inputs as text
      --strip-trailing-cr  treat CRLF as LF
      --diff-program=PROGRAM  use PROGRAM for comparisons
  -v, --version        show version
      --help           show this help

Exit status is 0 for success, 1 for marked conflicts, 2 for trouble.
";

pub fn main(args: &[Arg]) -> i32 {
    let mut opt = Options::new(args, b"L", b"", LONG, usage);
    let (mut mode, mut merge, mut save, mut tabs, mut text, mut strip) = (0, false, false, false, false, false);
    let mut labels = vec![];
    while let Some((c, v)) = opt.next() {
        match c {
            256 => cli::original(args),
            257 => { write(HELP); return 0; }
            258 => strip = true,
            _ => match c as u8 {
                b'v' => return about(), b'a' => text = true, b'm' => merge = true, b'T' => tabs = true, b'i' => save = true,
                b'L' => { if labels.len() == 3 { bad(&[b"too many file label options"]); } labels.push(v.unwrap()); }
                x @ (b'A' | b'e' | b'E' | b'3' | b'x' | b'X') => {
                    if mode != 0 && mode != x { bad(&[b"incompatible options"]); }
                    mode = x;
                }
                _ => opt.invalid(c),
            },
        }
    }
    if mode == 0 && merge { mode = b'A'; }
    if save && merge || !labels.is_empty() && !matches!(mode, b'A' | b'E') { bad(&[b"incompatible options"]); }
    operands(args, &opt.free, 3, 3);
    let names = [opt.free[0], opt.free[1], opt.free[2]];
    let label = core::array::from_fn(|i| labels.get(i).copied().unwrap_or(names[i]));
    let mut pivot = if mode == 0 { 2 } else { 1 };
    if names[pivot] == b"-" {
        if names[0] == b"-" || names[3 - pivot] == b"-" { cli::die(2, &[b"'-' specified for more than one input file"]); }
        pivot = 3 - pivot;
    }
    let other = 3 - pivot;
    let mut bytes = [vec![], vec![], vec![]];
    let mut original = None;
    let mut binary = [false; 3];
    let mut cut = 0;
    for side in [other, 0] {
        let mut failure = false;
        for k in [side, pivot] {
            if side == 0 && k == pivot { continue; }
            let name = names[k];
            let result = Input::open(name).and_then(|fd| {
                let st = sys::do_fstat(fd.0).ok_or_else(sys::errno)?;
                if st.mode & sys::S_IFMT == sys::S_IFDIR { return Err(21); }
                if k == 0 && !strip && name != b"-" && !binary[pivot] && !binary[other] {
                    cut = skip(&fd, &mut bytes)?;
                }
                compare::rest(&fd, &mut bytes[k], (st.size.max(0) as usize).saturating_sub(cut))
            });
            if let Err(e) = result {
                let _ = sys::write_all(2, &[b"diff: ", &shell(name)[..], b": ", &sys::strerr(e), b"\n"].concat());
                failure = true;
            }
            binary[k] = !text && cut == 0 && rt::memchr(&bytes[k][..bytes[k].len().min(4096)], 0).is_some();
            if strip {
                if merge && k == 0 { original = Some(bytes[k].clone()); }
                compare::strip(&mut bytes[k]);
            }
        }
        if failure { cli::die(2, &[b"subsidiary program ", &q(b"diff"), b" failed (exit status 2)"]); }
        if (binary[side] || binary[pivot]) && bytes[side] != bytes[pivot] {
            cli::die(2, &[b"diff failed: Binary files ", &shell(names[side]), b" and ", &shell(names[pivot]), b" differ"]);
        }
    }
    let (common, rest) = bytes[1].split_at(cut);
    let base = if merge { 0 } else { rt::count(common, b'\n') };
    let f = [&bytes[0][..], rest, &bytes[2][..]].map(|v| Lines::new(v, base));
    let files = f.each_ref();
    let ed = !merge && mode != 0;
    let rules = Rules { tab: 8, horizon: HORIZON, ..Rules::default() };
    let scripts = [0, other].map(|side| {
        let pair = [files[side], files[pivot]];
        let edits = engine::script(pair, rules);
        if ed {
            if let Some(last) = edits.last() {
                for k in 0..2 {
                    let n = pair[k].len();
                    if last.hi[k] == n && last.len(k) > 0 && !pair[k].raw(n - 1).ends_with(b"\n") { cli::say(&[b"No newline at end of file"]); }
                }
            }
        }
        edits
    });
    if merge && names[0] == b"-" {
        original = Some(sys::read_file(b"-").unwrap_or_else(|e| cli::die(2, &[b"failed to reopen ", &q(b"-"), b" with mode ", &q(b"re"), b": ", &sys::strerr(e)])));
    }
    let raw = original.as_deref().map(|v| Lines::new(v, 0));
    let mine = raw.as_ref().unwrap_or(files[0]);
    let mut out = Out::default();
    let hunks = groups(&scripts, files, pivot, ed);
    let mut conflicts = false;
    if mode == 0 {
        for g in &hunks { g.report(&mut out, files, tabs); }
    } else if merge {
        out.put(common);
        let mut i = 0;
        for g in hunks.iter().filter(|g| g.take(mode)) {
            out.put(mine.range(i.min(mine.len()), g.lo[0].min(mine.len())));
            conflicts |= g.merge(&mut out, files, label, mode);
            i = g.hi[0];
        }
        out.put(mine.range(i.min(mine.len()), mine.len()));
    } else {
        for g in hunks.iter().rev().filter(|g| g.take(mode)) { conflicts |= g.ed(&mut out, files, label, mode); }
        if save { out.put(b"w\nq\n"); }
    }
    out.flush();
    conflicts as i32
}

struct Hunk { lo: [usize; 3], hi: [usize; 3], unique: usize }

fn groups(edits: &[Vec<Change>; 2], files: [&Lines; 3], pivot: usize, ed: bool) -> Vec<Hunk> {
    let other = 3 - pivot;
    let mut result = vec![];
    let mut pos = [0; 3];
    let mut pending = edits.each_ref().map(Vec::as_slice);
    while let Some(start) = pending.iter().filter_map(|s| s.first().map(|e| e.lo[1])).min() {
        let lo = pos.map(|i| i + (start - pos[pivot]));
        let mut end = start;
        let mut last = [None, None];
        loop {
            let mut consumed = false;
            for k in 0..2 {
                while let Some((&e, rest)) = pending[k].split_first() {
                    if e.lo[1] > end { break; }
                    end = end.max(e.hi[1]);
                    last[k] = Some(e);
                    pending[k] = rest;
                    consumed = true;
                }
            }
            if !consumed { break; }
        }
        let mut hi = lo.map(|i| i + (end - start));
        for (k, side) in [0, other].into_iter().enumerate() {
            if let Some(e) = last[k] { hi[side] = e.hi[0] + (end - e.hi[1]); }
        }
        let unique = if last[0].is_none() { other + 1 }
            else if last[1].is_none() { 1 }
            else {
                let block = |k: usize| files[k].range(lo[k], hi[k]);
                let (a, b) = (block(0), block(other));
                if a == b || ed && hi[0] - lo[0] == hi[other] - lo[other] && engine::body(a) == engine::body(b) { pivot + 1 } else { 0 }
            };
        result.push(Hunk { lo, hi, unique });
        pos = hi;
    }
    result
}

impl Hunk {
    fn take(&self, mode: u8) -> bool {
        match self.unique {
            1 => false, 2 => mode == b'A', 3 => !matches!(mode, b'x' | b'X'), _ => mode != b'3',
        }
    }
    fn report(&self, o: &mut Out, files: [&Lines; 3], tabs: bool) {
        o.put(b"====");
        if self.unique != 0 { o.put(&[b'0' + self.unique as u8]); }
        o.put(b"\n");
        let order = if self.unique == 2 { [0, 2, 1] } else { [0, 1, 2] };
        for k in order {
            o.put(&[b'1' + k as u8, b':']);
            o.range(files[k].base + self.lo[k], files[k].base + self.hi[k], b',');
            o.put(if self.lo[k] == self.hi[k] { b"a\n" } else { b"c\n" });
            if k == 0 && self.unique >= 2 || k == 1 && self.unique == 1 { continue; }
            for i in self.lo[k]..self.hi[k] {
                o.put(if tabs { b"\t" } else { b"  " });
                let s = files[k].raw(i);
                o.put(s);
                if !s.ends_with(b"\n") { o.put(b"\n"); o.put(output::MISSING); }
            }
        }
    }
    fn merge(&self, o: &mut Out, files: [&Lines; 3], label: [Arg; 3], mode: u8) -> bool {
        let marked = self.unique != 3 && matches!(mode, b'A' | b'E');
        let block = |k: usize| files[k].range(self.lo[k], self.hi[k]);
        if marked {
            let k = (self.unique == 2) as usize;
            o.put(b"<<<<<<< "); o.put(label[k]); o.put(b"\n"); o.put(block(k));
            if k == 0 && mode == b'A' { o.put(b"||||||| "); o.put(label[1]); o.put(b"\n"); o.put(block(1)); }
            o.put(b"=======\n");
        }
        o.put(block(2));
        if marked { o.put(b">>>>>>> "); o.put(label[2]); o.put(b"\n"); }
        marked
    }
    fn ed(&self, o: &mut Out, files: [&Lines; 3], label: [Arg; 3], mode: u8) -> bool {
        let (lo, hi) = (files[0].base + self.lo[0], files[0].base + self.hi[0]);
        let text = |o: &mut Out, k: usize| {
            let mut dots = false;
            for i in self.lo[k]..self.hi[k] {
                let s = files[k].body(i);
                if s.starts_with(b".") { o.put(b"."); dots = true; }
                o.put(s); o.put(b"\n");
            }
            dots
        };
        let undot = |o: &mut Out, start, n| { o.range(start, start + n, b','); o.put(b"s/^\\.//\n"); };
        let (old, new) = (self.hi[1] - self.lo[1], self.hi[2] - self.lo[2]);
        if self.unique == 3 || !matches!(mode, b'A' | b'E') {
            o.range(lo, hi, b',');
            if new == 0 { o.put(b"d\n"); }
            else {
                o.put(if lo == hi { b"a\n" } else { b"c\n" });
                let dots = text(o, 2); o.put(b".\n");
                if dots { undot(o, lo, new); }
            }
            return false;
        }
        o.num(hi, 0); o.put(b"a\n");
        let mut dots = false;
        if self.unique == 0 {
            if mode == b'A' { o.put(b"||||||| "); o.put(label[1]); o.put(b"\n"); dots = text(o, 1); }
            o.put(b"=======\n"); dots |= text(o, 2);
        }
        o.put(b">>>>>>> "); o.put(label[2]); o.put(b"\n.\n");
        if dots { undot(o, hi + 1, old + new + 1); }
        o.num(lo, 0); o.put(b"a\n<<<<<<< "); o.put(label[(self.unique == 2) as usize]); o.put(b"\n");
        let dots = self.unique == 2 && text(o, 1);
        if self.unique == 2 { o.put(b"=======\n"); }
        o.put(b".\n");
        if dots { undot(o, lo + 1, old); }
        true
    }
}
