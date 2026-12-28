// Prints differences: patches, tables, names and complaints about blanks.
use crate::{lines::{self, blank, Way}, pairs::{self, *}, repo::Repo, store::*};
use bare::{prelude::*, rt, sys, thread};

#[derive(Clone)]
pub struct Want { pub patch: bool, pub stat: bool, pub numstat: bool, pub shortstat: bool, pub names: bool, pub statuses: bool, pub summary: bool, pub raw: bool, pub check: bool, pub none: bool, pub around: usize, pub renames: bool, pub way: Way, pub filter: Option<Vec<u8>>, pub null: bool, pub full: bool, pub quiet: bool, pub code: bool, pub paths: Paths }
impl Want {
    pub fn new(r: &Repo) -> Want { Want { patch: false, stat: false, numstat: false, shortstat: false, names: false, statuses: false, summary: false, raw: false, check: false, none: false, around: 3, renames: true, way: if r.get("diff.algorithm") == Some(b"histogram") { Way::Histogram } else { Way::Myers }, filter: None, null: false, full: false, quiet: false, code: false, paths: vec![] } }
    /// An option that says what to print. False if it isn't one.
    pub fn option(&mut self, a: &[u8]) -> bool {
        match a {
            b"-p" | b"-u" | b"--patch" => { self.patch = true; self.none = false; } b"--stat" => { self.stat = true; self.none = false; } b"--numstat" => { self.numstat = true; self.none = false; } b"--shortstat" => { self.shortstat = true; self.none = false; } b"--name-only" => self.names = true, b"--name-status" => self.statuses = true, b"--summary" => { self.summary = true; self.none = false; } b"--raw" => { self.raw = true; self.none = false; } b"--check" => self.check = true,
            b"--patch-with-stat" => { self.patch = true; self.stat = true; self.none = false; } b"-s" | b"--no-patch" => { *self = Want { patch: false, stat: false, numstat: false, shortstat: false, names: false, statuses: false, summary: false, raw: false, check: false, none: true, ..self.clone() }; }
            b"--no-renames" => self.renames = false, b"-M" | b"--find-renames" => self.renames = true, b"--histogram" | b"--diff-algorithm=histogram" => self.way = Way::Histogram, b"--diff-algorithm=myers" | b"--diff-algorithm=default" => self.way = Way::Myers, b"--full-index" => self.full = true, b"-z" => self.null = true,
            b"--no-color" | b"--color=never" | b"--no-ext-diff" | b"--no-textconv" | b"--indent-heuristic" => {}
            _ => {
                let n = a.strip_prefix(b"-U").or_else(|| a.strip_prefix(b"--unified="));
                if let Some(n) = n { let Some(n) = core::str::from_utf8(n).ok().and_then(|n| n.parse().ok()) else { return false }; self.around = n; self.patch = true; self.none = false; }
                else if let Some(f) = a.strip_prefix(b"--diff-filter=") { if !f.iter().all(|c| b"ADMRTU".contains(&c.to_ascii_uppercase())) { return false; } self.filter = Some(f.to_vec()); } else { return false; }
            }
        }
        true
    }
    /// Some don't go together, which the original explains, and these come alone.
    pub fn sound(&mut self) {
        let n = self.names as u8 + self.statuses as u8 + self.check as u8 + self.none as u8;
        if n > 1 { crate::other() }
        if n > 0 { (self.patch, self.stat, self.numstat, self.shortstat, self.summary, self.raw) = Default::default(); }
    }
    pub fn any(&self) -> bool { self.patch || self.stat || self.numstat || self.shortstat || self.names || self.statuses || self.summary || self.raw || self.check || self.none }
    fn passes(&self, p: &Pair) -> bool { self.filter.as_ref().map_or(true, |f| { let up = f.iter().any(|c| c.is_ascii_uppercase()); (!up || f.contains(&p.status)) && !f.contains(&p.status.to_ascii_lowercase()) }) }
}
/// Quoted as in C if there are odd characters.
pub fn quote(r: &Repo, s: &[u8], spaces: bool) -> Vec<u8> {
    let high = r.is("core.quotepath", true);
    let odd = |c: u8| c < 32 || c == 127 || c == b'"' || c == b'\\' || c >= 128 && high;
    if !s.iter().any(|c| odd(*c) || spaces && *c == b' ') { return s.to_vec(); }
    let mut o = vec![b'"'];
    for c in s { if !odd(*c) { o.push(*c); continue; } o.push(b'\\'); match b"\x07\x08\t\n\x0b\x0c\r\"\\".iter().position(|x| x == c) { Some(k) => o.push(b"abtnvfr\"\\"[k]), None => o.extend(format!("{:03o}", c).bytes()) } }
    o.push(b'"');
    o
}
/// `a/{old => new}/c`
fn arrow(r: &Repo, a: &[u8], b: &[u8]) -> Vec<u8> {
    let (qa, qb) = (quote(r, a, false), quote(r, b, false));
    if qa.len() != a.len() || qb.len() != b.len() { return [&qa[..], b" => ", &qb].concat(); }
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let pre = rt::memrchr(&a[..same], b'/').map_or(0, |k| k + 1);
    let slash = (pre > 0) as usize;
    let mut end = 0;
    let mut k = 1;
    // The slash before may be the one after, too.
    while k + pre - slash <= a.len() && k + pre - slash <= b.len() && a[a.len() - k] == b[b.len() - k] { if a[a.len() - k] == b'/' { end = k; } k += 1; }
    let mid = |x: &[u8]| x[pre..(x.len() - end).max(pre)].to_vec();
    if pre + end == 0 { return [a, b" => ", b].concat(); }
    [&a[..pre], b"{", &mid(a), b" => ", &mid(b), b"}", &a[a.len() - end..]].concat()
}
/// What a pair comes to: the patch, lines added and removed, or sizes if binary, and complaints.
#[derive(Default)]
struct Made { patch: Vec<u8>, plus: u64, minus: u64, binary: bool, same: bool, check: Vec<u8>, bad: bool }
fn patch(r: &Repo, w: &Want, p: &Pair, m: &mut Made) {
    if p.status == b'T' && w.patch { if w.any_table() { crate::other() } let (mut a, mut b) = (p.clone(), p.clone()); a.new = NIL; a.status = b'D'; b.old = NIL; b.status = b'A'; patch(r, w, &a, m); patch(r, w, &b, m); return; }
    let (mut old, mut new) = (p.old, p.new);
    // Of a binary file, the start and the size are enough.
    let mut both = [(&old, &p.from, (Data::default(), 0)), (&new, &p.path, (Data::default(), 0))];
    let big = both.iter().all(|s| s.0.mode != 0 && !s.0.disk && r.store.stat(&s.0.oid).is_some_and(|s| s.1 > 400_000));
    let least = if big { 1 } else { 2 };
    let whole = |s: &mut (&Side, &Vec<u8>, (Data, usize))| if s.2.0.len() < s.2.1 { let t = text(r, s.0, s.1); let n = t.len(); s.2 = (t, n); };
    thread::each(&mut both, least, &|s| { s.2 = peek(r, s.0, s.1); if big && !pairs::binary(&s.2.0) { whole(s); } });
    let binary = both.iter().any(|s| binary(&s.2.0));
    if !binary { both.iter_mut().for_each(whole); }
    let [(_, _, (x, size)), (_, _, (y, size2))] = both;
    if old.disk && old.mode != 0 { old.oid = hash(Kind::Blob, &x); }
    if new.disk && new.mode != 0 { new.oid = hash(Kind::Blob, &y); }
    let same = old.oid == new.oid;
    let o = &mut m.patch;
    if w.patch {
        let (a, b) = (quote(r, &[b"a/", if old.mode == 0 { &p.path } else { &p.from }[..].as_ref()].concat(), false), quote(r, &[b"b/", if new.mode == 0 { &p.from } else { &p.path }[..].as_ref()].concat(), false));
        let mut h = [b"diff --git ", &a[..], b" ", &b, b"\n"].concat();
        let mut show = true;
        if old.mode == 0 { h.extend(format!("new file mode {:06o}\n", new.mode).bytes()); } else if new.mode == 0 { h.extend(format!("deleted file mode {:06o}\n", old.mode).bytes()); } else if old.mode != new.mode { h.extend(format!("old mode {:06o}\nnew mode {:06o}\n", old.mode, new.mode).bytes()); } else { show = false; }
        if p.status == b'R' { show = true; h.extend([format!("similarity index {}%\nrename from ", p.score / 600).as_bytes(), &quote(r, &p.from, false), b"\nrename to ", &quote(r, &p.path, false), b"\n"].concat()); }
        if !same { let s = |o: &Oid| if w.full { hex(o) } else { r.store.short(o, None) }; h.extend([b"index ", &s(&old.oid)[..], b"..", &s(&new.oid)].concat()); if old.mode == new.mode { h.extend(format!(" {:06o}", old.mode).bytes()); } h.push(b'\n'); }
        let label = |mode: u32, n: &[u8]| if mode == 0 { b"/dev/null".to_vec() } else if n.contains(&b' ') { [n, b"\t"].concat() } else { n.to_vec() };
        let (la, lb) = (label(old.mode, &a), label(new.mode, &b));
        if binary {
            m.binary = true;
            if show || !same { o.extend(h); }
            if !same { o.extend([&b"Binary files "[..], if old.mode == 0 { &la[..] } else { &a[..] }, b" and ", if new.mode == 0 { &lb[..] } else { &b[..] }, b" differ\n"].concat()); }
        } else {
            let (tx, ty, c) = if same { lines::compare(b"", b"", w.way) } else { { let (x, y) = if w.around == 0 { lines::trim(&x, &y) } else { (&x[..], &y[..]) }; lines::compare(x, y, w.way) } };
            if show || !c.is_empty() { o.extend(h); }
            if !c.is_empty() { o.extend([b"--- ", &la[..], b"\n+++ ", &lb, b"\n"].concat()); lines::hunks(&tx, &ty, &c, w.around, o); }
            for c in c { m.minus += c.n as u64; m.plus += c.m as u64; }
        }
    } else if binary { m.binary = true; } else if !same && (w.stat || w.numstat || w.shortstat || w.code || w.quiet) { let (x, y) = if w.around == 0 { lines::trim(&x, &y) } else { (&x[..], &y[..]) }; for c in lines::compare(x, y, w.way).2 { m.minus += c.n as u64; m.plus += c.m as u64; } }
    if m.binary { (m.plus, m.minus) = if same { (0, 0) } else { (size2 as u64, size as u64) }; }
    m.same = same && old.mode == new.mode;
    if w.check && new.mode != 0 && !pairs::binary(&y) { check(&x, &y, &p.path, m); }
}
/// The text if it's short or at hand, or its start; and how long it is.
fn peek(r: &Repo, s: &Side, path: &[u8]) -> (Data, usize) { if s.mode != 0 && !s.disk && s.mode & 0o170000 != 0o160000 { return r.store.start(&s.oid, 8000).unwrap_or_else(|| crate::other()); } let t = text(r, s, path); let n = t.len(); (t, n) }
fn check(x: &[u8], y: &[u8], name: &[u8], m: &mut Made) {
    let (_, ty, c) = lines::compare(x, y, Way::Plain);
    let o = &mut m.check;
    for i in c.iter().flat_map(|c| c.j..c.j + c.m) {
        let l = ty.line(i);
        let t = l.strip_suffix(b"\n").unwrap_or(l);
        let at = |o: &mut Vec<u8>, what: &str| o.extend([name, format!(":{}: {}.\n", i + 1, what).as_bytes()].concat());
        if t.len() >= 7 && b"=<>|".contains(&t[0]) && t[..7].iter().all(|c| *c == t[0]) && l.get(7).is_some_and(|c| blank(*c)) { m.bad = true; o.extend([name, format!(":{}: leftover conflict marker\n", i + 1).as_bytes()].concat()); }
        let end = t.iter().rposition(|c| !blank(*c)).map_or(0, |k| k + 1);
        let (mut from, mut tabbed) = (0, false);
        for (k, c) in t[..end].iter().enumerate() { match c { b' ' => {} b'\t' => { tabbed |= from < k; from = k + 1; } _ => break } }
        let what = match (end < t.len(), tabbed) { (true, true) => "trailing whitespace, space before tab in indent", (true, _) => "trailing whitespace", (_, true) => "space before tab in indent", _ => continue };
        m.bad = true;
        at(o, what);
        o.push(b'+'); o.extend_from_slice(t); o.push(b'\n');
    }
    // Empty lines at the end that weren't there.
    let tail = |t: &[u8]| {
        let (mut p, mut n) = (t.len() as isize - 1 - (t.last() == Some(&b'\n')) as isize, 0);
        while p > 0 { let e = rt::memrchr(&t[..p as usize + 1], b'\n').map_or(-1, |k| k as isize); if !t[(e + 1) as usize..p as usize + 1].iter().all(|c| blank(*c)) { break; } n += 1; p = e - 1; }
        (n, rt::count(t, b'\n') + t.last().is_some_and(|c| *c != b'\n') as usize)
    };
    let ((a, _), (b, n)) = (tail(x), tail(y));
    if b > a { m.bad = true; o.extend([name, format!(":{}: new blank line at EOF.\n", n - b + 1).as_bytes()].concat()); }
}
fn width() -> usize { rt::getenv(b"COLUMNS").and_then(|c| core::str::from_utf8(c).ok()?.parse().ok()).filter(|n| *n > 0).unwrap_or(80) }
fn wide(s: &[u8]) -> usize { String::from_utf8_lossy(s).chars().count() }
pub struct Result { /** Something is different. */ pub any: bool, pub bad: bool }
/// Prints what is wanted of the pairs. `apart` comes before the patch if there is something else too.
pub fn show(r: &Repo, w: &Want, v: Vec<Pair>, o: &mut Vec<u8>) -> Result {
    let v: Vec<Pair> = (if w.renames { renames(r, v) } else { v }).into_iter().filter(|p| w.passes(p)).collect();
    // Submodules have settings of their own.
    if v.iter().any(|p| p.status == b'U' || (p.old.mode | p.new.mode) & 0o170000 == 0o160000) { crate::other() }
    let mut res = Result { any: !v.is_empty(), bad: false };
    if v.is_empty() || w.none && !w.any_text() { return res; }
    let mut made: Vec<(usize, Made)> = (0..v.len()).map(|i| (i, Made::default())).collect();
    if w.any_text() {
        let size: usize = v.iter().map(|p| [(&p.old, &p.from), (&p.new, &p.path)].iter().map(|(s, _)| if s.mode == 0 { 0 } else if s.disk { 20_000 } else { r.store.stat(&s.oid).map_or(0, |s| s.1) }).sum::<usize>()).sum();
        let least = if size > 300_000 { 1 } else { usize::MAX };
        thread::each(&mut made, least, &|x| patch(r, w, &v[x.0], &mut x.1));
    }
    let made: Vec<Made> = made.into_iter().map(|x| x.1).collect();
    let end = if w.null { 0 } else { b'\n' };
    let name = |s: &[u8]| if w.null { s.to_vec() } else { quote(r, s, false) };
    for (p, m) in v.iter().zip(&made) {
        if w.check { o.extend_from_slice(&m.check); res.bad |= m.bad; continue; }
        if w.raw || w.statuses {
            let tab = if w.null { 0 } else { b'\t' };
            if w.raw && !w.statuses { let s = |s: &Side| if s.disk || s.mode == 0 { vec![b'0'; r.store.short(&[0; 20], None).len()] } else { r.store.short(&s.oid, None) }; o.extend([format!(":{:06o} {:06o} ", p.old.mode, p.new.mode).as_bytes(), &s(&p.old), b" ", &s(&p.new), b" "].concat()); }
            o.push(p.status);
            if p.status == b'R' { o.extend(format!("{:03}", p.score / 600).bytes()); o.push(tab); o.extend(name(&p.from)); }
            o.push(tab); o.extend(name(&p.path)); o.push(end);
        } else if w.names { o.extend(name(&p.path)); o.push(end); }
    }
    let first = w.check || w.raw || w.statuses || w.names;
    let rows: Vec<(&Pair, &Made)> = v.iter().zip(&made).filter(|(p, m)| !(p.status == b'M' && m.plus + m.minus == 0 && !m.binary && p.old.mode == p.new.mode)).collect();
    if w.numstat { for (p, m) in &rows {
        o.extend(if m.binary { b"-\t-\t".to_vec() } else { format!("{}\t{}\t", m.plus, m.minus).into_bytes() });
        if w.null && p.status == b'R' { o.push(0); o.extend_from_slice(&p.from); o.push(0); o.extend_from_slice(&p.path); } else if p.status == b'R' { o.extend(arrow(r, &p.from, &p.path)); } else { o.extend(name(&p.path)); }
        o.push(end);
    } }
    if w.stat { table(r, &rows, o); }
    if w.stat || w.shortstat { for _ in 0..w.stat as usize + w.shortstat as usize {
        if rows.is_empty() { break; }
        let sum = |f: fn(&Made) -> u64| rows.iter().filter(|x| !x.1.binary).map(|x| f(x.1)).sum::<u64>();
        let (a, d) = (sum(|m| m.plus), sum(|m| m.minus));
        let s = |n: u64| if n == 1 { "" } else { "s" };
        o.extend(format!(" {} file{} changed", rows.len(), s(rows.len() as u64)).bytes());
        if a > 0 || d == 0 { o.extend(format!(", {} insertion{}(+)", a, s(a)).bytes()); }
        if d > 0 || a == 0 { o.extend(format!(", {} deletion{}(-)", d, s(d)).bytes()); }
        o.push(b'\n');
    } }
    let mut notes = vec![];
    if w.summary { for p in &v {
        let q = |s: &[u8]| quote(r, s, false);
        match p.status { b'A' => notes.extend([format!(" create mode {:06o} ", p.new.mode).as_bytes(), &q(&p.path), b"\n"].concat()), b'D' => notes.extend([format!(" delete mode {:06o} ", p.old.mode).as_bytes(), &q(&p.path), b"\n"].concat()), _ => {
            if p.status == b'R' { notes.extend([b" rename ", &arrow(r, &p.from, &p.path)[..], format!(" ({}%)\n", p.score / 600).as_bytes()].concat()); }
            if p.old.mode != p.new.mode { notes.extend(format!(" mode change {:06o} => {:06o}", p.old.mode, p.new.mode).bytes()); if p.status != b'R' { notes.push(b' '); notes.extend(q(&p.path)); } notes.push(b'\n'); }
        } }
    } }
    let noted = !notes.is_empty();
    o.extend(notes);
    if w.patch {
        if first || w.numstat || w.stat || w.shortstat || noted { o.push(b'\n'); }
        for m in &made { o.extend_from_slice(&m.patch); }
    }
    if w.code || w.quiet { res.any = v.iter().zip(&made).any(|(p, m)| p.status != b'M' || !m.same); }
    res
}
impl Want { fn any_table(&self) -> bool { self.stat || self.numstat || self.shortstat } fn any_text(&self) -> bool { self.patch || self.stat || self.numstat || self.shortstat || self.check || self.code || self.quiet } }
fn table(r: &Repo, rows: &[(&Pair, &Made)], o: &mut Vec<u8>) {
    let digits = |n: u64| n.max(1).ilog10() as usize + 1;
    let names: Vec<Vec<u8>> = rows.iter().map(|(p, _)| if p.status == b'R' { arrow(r, &p.from, &p.path) } else { quote(r, &p.path, false) }).collect();
    let longest = names.iter().map(|n| wide(n)).max().unwrap_or(0);
    let most = rows.iter().filter(|x| !x.1.binary).map(|x| x.1.plus + x.1.minus).max().unwrap_or(0) as usize;
    let bin = rows.iter().filter(|x| x.1.binary).map(|x| 14 + digits(x.1.plus) + digits(x.1.minus)).max().unwrap_or(0);
    let num = digits(most as u64).max(if bin > 0 { 3 } else { 0 });
    let all = width().max(22 + num);
    let mut graph = if most + 4 > bin { most } else { bin - 4 };
    let mut room = longest;
    if room + num + 6 + graph > all {
        let share = (all * 3 / 8).saturating_sub(num + 6);
        if graph > share { graph = share.max(6); }
        if room > all - num - 6 - graph { room = all - num - 6 - graph; } else { graph = all - num - 6 - room; }
    }
    let scale = |n: usize| if n == 0 { 0 } else { 1 + n * (graph - 1) / most };
    for ((_, m), n) in rows.iter().zip(&names) {
        let (mut pre, mut n) = ("", &n[..]);
        let mut len = room;
        if wide(n) > room {
            pre = "...";
            len = len.saturating_sub(3);
            let s = String::from_utf8_lossy(n);
            let skip: usize = s.chars().take(s.chars().count() - len).map(|c| c.len_utf8()).sum();
            n = &n[skip.min(n.len())..];
            if let Some(k) = sys::find_byte(n, b'/') { n = &n[k..]; }
        }
        o.push(b' '); o.extend(pre.bytes()); o.extend_from_slice(n);
        o.resize(o.len() + len.saturating_sub(wide(n)), b' ');
        if m.binary { o.extend(format!(" | {:>w$}", "Bin", w = num).bytes()); if m.plus + m.minus > 0 { o.extend(format!(" {} -> {} bytes", m.minus, m.plus).bytes()); } o.push(b'\n'); continue; }
        let (mut a, mut d) = (m.plus as usize, m.minus as usize);
        o.extend(format!(" | {:>w$}{}", a + d, if a + d > 0 { " " } else { "" }, w = num).bytes());
        if graph <= most {
            let mut t = scale(a + d);
            if t < 2 && a > 0 && d > 0 { t = 2; }
            if a < d { a = scale(a); d = t - a; } else { d = scale(d); a = t - d; }
        }
        o.resize(o.len() + a, b'+');
        o.resize(o.len() + d, b'-');
        o.push(b'\n');
    }
}
