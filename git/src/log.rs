// History: which commits, in which order, and how they are printed.
use crate::{other, pairs::*, repo::*, show::{self, Want}, store::*};
use alloc::collections::BinaryHeap;
use bare::{prelude::*, sys};
use core::cmp::Reverse;

const SEEN: u8 = 1;
const OUT: u8 = 2;
/// Given as left out, so it still counts as a parent.
const EDGE: u8 = 4;
/// OIDs are already hashes. A zero mark denotes an empty slot.
#[derive(Default)]
pub(crate) struct Marks { slots: Vec<(Oid, u8)>, used: usize }
impl Marks {
    fn slot(&self, o: &Oid) -> usize {
        let mask = self.slots.len() - 1;
        let mut i = be32(&o[16..]) as usize & mask;
        while self.slots[i].1 != 0 && &self.slots[i].0 != o { i = (i + 1) & mask; }
        i
    }
    fn get(&self, o: &Oid) -> u8 { self.slots[self.slot(o)].1 }
    /// Adds these bits and returns the previous ones.
    pub fn add(&mut self, o: Oid, bits: u8) -> u8 {
        if self.used * 4 >= self.slots.len() * 3 {
            let n = (self.slots.len() * 2).max(16);
            let old = core::mem::replace(&mut self.slots, vec![([0; 20], 0); n]);
            for (o, b) in old { if b != 0 { let i = self.slot(&o); self.slots[i] = (o, b); } }
        }
        let i = self.slot(&o);
        let was = self.slots[i].1;
        self.used += (was == 0) as usize;
        self.slots[i] = (o, was | bits);
        was
    }
}
/// A commit in line: the latest first, and of the same second the one that came first.
struct Next(i64, Reverse<usize>, Box<Commit>);
impl PartialEq for Next { fn eq(&self, o: &Next) -> bool { self.1 == o.1 } }
impl Eq for Next {}
impl PartialOrd for Next { fn partial_cmp(&self, o: &Next) -> Option<core::cmp::Ordering> { Some(self.cmp(o)) } }
impl Ord for Next { fn cmp(&self, o: &Next) -> core::cmp::Ordering { (self.0, self.1).cmp(&(o.0, o.1)) } }
#[derive(Default)]
struct Walk { limited: bool, line: BinaryHeap<Next>, count: usize, marks: Marks, parents: Parents, ahead: Ahead, batch: bool }
impl Walk {
    fn add(&mut self, r: &Repo, o: Oid, m: u8) {
        if self.marks.add(o, m | SEEN) & SEEN != 0 { return; }
        let ready = if self.batch && self.count >= 128 { self.ahead.read(&r.store, &o) } else { None };
        let c = ready.unwrap_or_else(|| Box::new(r.commit(&o)));
        if self.limited { self.parents.entry(o).or_insert_with(|| c.parents.clone()); }
        self.count += 1;
        self.line.push(Next(c.time, Reverse(self.count), c));
    }
    /// Leaves out a commit and all we know to be before it. What a merge follows depends on when, so this is as in Git.
    fn drop_before(&mut self, o: &Oid) {
        let mut v = self.parents.get(o).cloned().unwrap_or_default();
        while let Some(o) = v.pop() {
            if self.marks.add(o, OUT) & OUT != 0 { continue; }
            if let Some(p) = self.parents.get(&o) { v.extend(p); }
        }
    }
}
pub struct Which { /** And whether it's left out. */ pub tips: Vec<(Oid, bool)>, pub paths: Paths, pub first: bool, pub merges: Option<bool>, pub skip: usize, pub most: usize, pub reverse: bool }
/// Without a display callback, count commits and switch to the graph for long walks.
fn walk(r: &Repo, q: &Which, parents: Parents, mut show: Option<&mut dyn FnMut(Box<Commit>) -> bool>) -> usize {
    let limited = q.tips.iter().any(|t| t.1);
    let counting = show.is_none();
    let mut limit = if counting { r.store.graph.threshold() } else { usize::MAX };
    if limit != usize::MAX && !limited { return r.store.graph.count(r, &q.tips); }
    let batch = limit == usize::MAX && q.paths.is_empty() && q.most.saturating_add(q.skip) >= 512;
    let mut w = Walk { limited, parents, batch, ..Walk::default() };
    for (o, out) in &q.tips { w.add(r, *o, if *out { OUT | EDGE } else { 0 }); }
    for (o, _) in q.tips.iter().filter(|t| t.1) { w.drop_before(o); }
    let (mut skip, mut left, mut kept) = (q.skip, q.most, vec![]);
    let mut found: Vec<(Box<Commit>, bool)> = vec![];
    let mut give = |c: Box<Commit>, same: bool| -> bool {
        if same || q.merges.is_some_and(|m| m != (c.parents.len() > 1)) { return true; }
        if left == 0 { return false; }
        if skip > 0 { skip -= 1; return true; }
        if q.reverse { kept.push(c); left -= 1; } else { left -= show.as_mut().unwrap()(c) as usize; }
        left > 0
    };
    if q.most == 0 { return 0; }
    let (mut slop, mut date) = (5, i64::MAX);
    while let Some(Next(_, _, mut c)) = w.line.pop() {
        if w.count > limit {
            if r.store.graph.ordered(&q.tips) { return r.store.graph.count(r, &q.tips); }
            limit = usize::MAX;
            w.batch = true;
        }
        if limited && w.marks.get(&c.oid) & OUT != 0 {
            for p in &c.parents { w.add(r, *p, OUT); w.drop_before(p); }
            // Nothing left that we want, give or take some clocks that were wrong.
            let Some(top) = w.line.peek() else { break };
            if date <= top.0 || w.line.iter().any(|n| w.marks.get(&n.2.oid) & OUT == 0) { slop = 5; } else { slop -= 1; if slop == 0 { break; } }
            continue;
        }
        let mut same = false;
        if !q.paths.is_empty() {
            // Goes on only with a parent that has the same files.
            let at = |t: Oid| -> Vec<Option<(u32, Oid)>> { q.paths.iter().map(|p| if p.is_empty() { Some((0o40000, t)) } else { r.at_path(t, p) }).collect() };
            let own = at(c.tree);
            if c.parents.is_empty() { same = own.iter().all(|x| x.is_none()); }
            let (mut near, mut near_new, mut far_new) = (0, false, false);
            for (i, p) in c.parents.clone().into_iter().enumerate() {
                if i == 1 && q.first { break; }
                let counts = !limited || w.marks.get(&p) & (OUT | EDGE) != OUT;
                near += counts as usize;
                let before = r.commit(&p);
                if limited { w.parents.entry(p).or_insert_with(|| before.parents.clone()); }
                if at(before.tree) == own { if counts { c.parents = vec![p]; same = true; near = usize::MAX; break; } } else if counts { near_new = true; } else { far_new = true; }
            }
            if near != usize::MAX && !c.parents.is_empty() { same = if near > 0 { !near_new } else { !far_new }; }
        }
        date = c.time;
        for p in c.parents.iter().take(if q.first { 1 } else { usize::MAX }) { w.add(r, *p, 0); }
        if counting { continue; }
        if limited {
            if !q.paths.is_empty() { w.parents.insert(c.oid, c.parents.clone()); }
            found.push((c, same));
        } else if !give(c, same) { break; }
    }
    if counting { return if limited { w.marks.slots.iter().filter(|s| s.1 & (SEEN | OUT) == SEEN).count() } else { w.count }; }
    for (c, same) in found { if w.marks.get(&c.oid) & OUT == 0 && !give(c, same) { break; } }
    for c in kept.into_iter().rev() { show.as_mut().unwrap()(c); }
    0
}
pub fn count(r: &Repo, (tips, parents): (Vec<(Oid, bool)>, Parents)) -> usize {
    let q = Which { tips, paths: vec![], first: false, merges: None, skip: 0, most: usize::MAX, reverse: false };
    walk(r, &q, parents, None)
}
/// How many commits each side has that the other hasn't.
pub fn apart(r: &Repo, a: Oid, b: Oid) -> (usize, usize) {
    if a == b { return (0, 0); }
    let side = |x, y| count(r, (vec![(x, false), (y, true)], Parents::new()));
    (side(a, b), side(b, a))
}
/// The latest commit that both come from.
pub fn base(r: &Repo, a: Oid, b: Oid) -> Option<Oid> {
    if a == b { return Some(a); }
    // Marks: from a, from b, before a common one.
    let mut m = Marks::default();
    let mut line = BinaryHeap::new();
    let mut n = 0;
    let mut add = |m: &mut Marks, line: &mut BinaryHeap<Next>, o: Oid, k: u8| { if m.add(o, k) & k == k { return; } n += 1; let c = r.commit(&o); line.push(Next(c.time, Reverse(n), Box::new(c))); };
    add(&mut m, &mut line, a, 1);
    add(&mut m, &mut line, b, 2);
    let mut hits = vec![];
    while line.iter().any(|x| m.get(&x.2.oid) & 4 == 0) {
        let c = line.pop().unwrap().2;
        let mut k = m.get(&c.oid) & 7;
        if k == 3 { if !hits.contains(&c.oid) { hits.push(c.oid); } k = 7; }
        for p in &c.parents { add(&mut m, &mut line, *p, k); }
    }
    hits.retain(|h| m.get(h) & 4 == 0);
    if hits.len() > 1 { other() }
    hits.pop()
}

// ---- printing ----
#[derive(Clone, PartialEq)]
pub enum Form { Oneline, Medium, Short, Full, Fuller, Own(Vec<u8>) }
pub struct Style { pub form: Form, /** Each ends with a line end, rather than having one between them. */ pub ends: bool, pub short: bool, pub date: Vec<u8>, pub want: Want, first: bool, /** A complaint about blanks was found. */ bad: bool }
impl Style {
    pub fn new(want: Want) -> Style { Style { form: Form::Medium, ends: false, short: false, date: b"default".to_vec(), want, first: true, bad: false } }
    pub fn option(&mut self, a: &[u8]) -> bool {
        if a == b"--oneline" { (self.form, self.ends, self.short) = (Form::Oneline, true, true); return true; }
        if a == b"--abbrev-commit" { self.short = true; return true; }
        if matches!(a, b"--no-decorate" | b"--decorate=no" | b"--decorate=auto" | b"--no-notes" | b"--no-mailmap" | b"--no-show-signature") { return true; }
        if let Some(d) = a.strip_prefix(b"--date=") { if !matches!(d, b"default" | b"short" | b"iso" | b"iso8601" | b"iso-strict" | b"iso8601-strict" | b"relative" | b"unix" | b"raw" | b"rfc" | b"rfc2822") { return false; } self.date = d.to_vec(); return true; }
        let Some(f) = a.strip_prefix(b"--format=").or_else(|| a.strip_prefix(b"--pretty=")) else { return false };
        let (form, ends) = match f {
            b"oneline" => (Form::Oneline, true), b"medium" => (Form::Medium, false), b"short" => (Form::Short, false), b"full" => (Form::Full, false), b"fuller" => (Form::Fuller, false),
            _ => if let Some(f) = f.strip_prefix(b"format:") { (Form::Own(f.to_vec()), false) } else if f.is_empty() || f.starts_with(b"tformat:") || f.contains(&b'%') { (Form::Own(f.strip_prefix(b"tformat:").unwrap_or(f).to_vec()), true) } else { return false },
        };
        (self.form, self.ends) = (form, ends);
        true
    }
    pub fn commit(&mut self, r: &Repo, c: &Commit, one: bool, o: &mut Vec<u8>) -> bool {
        let mut d = vec![];
        let mut pairs = false;
        if self.want.any() && !self.want.none {
            if c.parents.len() < 2 {
                let mut v = vec![];
                trees(r, c.parents.first().map(|p| r.commit(p).tree), Some(c.tree), &[], &self.want.paths, &mut v);
                let x = show::show(r, &self.want, v, &mut d);
                pairs = x.any;
                self.bad |= x.bad;
            } else if one { other() }
        }
        if (self.want.filter.is_some() || one && !self.want.paths.is_empty()) && !pairs { if self.want.none && !self.want.paths.is_empty() { other() } return false; }
        let empty = self.form == Form::Own(vec![]);
        if !core::mem::take(&mut self.first) && !self.ends { o.push(b'\n'); }
        self.head(r, c, o);
        if self.ends && !empty { o.push(b'\n'); }
        if pairs {
            if self.form != Form::Oneline && !empty { o.extend_from_slice(if self.want.stat && self.want.patch { b"---\n" } else { b"\n" }); }
            o.extend(d);
        }
        true
    }
    fn head(&self, r: &Repo, c: &Commit, o: &mut Vec<u8>) {
        if let Form::Own(f) = &self.form { return own(r, c, f, &self.date, o); }
        let msg = lead(c.message());
        if self.form != Form::Oneline { o.extend_from_slice(b"commit "); }
        if self.short { r.store.abbrev(o, &c.oid, None, c.row); } else { put_hex(o, &c.oid, 40); }
        if self.form == Form::Oneline { o.push(b' '); subject(msg, o); return; }
        o.push(b'\n');
        if c.parents.len() > 1 { o.extend_from_slice(b"Merge:"); for p in &c.parents { o.push(b' '); o.extend(r.store.short(p, None)); } o.push(b'\n'); }
        let (a, m) = (c.author(), c.committer());
        let wide = self.form == Form::Fuller;
        let who = |o: &mut Vec<u8>, k: &str, p: &Person| o.extend([k.as_bytes(), if wide { b"    " } else { b"" }, b" ", p.name, b" <", p.mail, b">\n"].concat());
        who(o, "Author:", &a);
        match self.form {
            Form::Medium => o.extend([b"Date:   ", &date(&a, &self.date)[..], b"\n"].concat()),
            Form::Full => who(o, "Commit:", &m),
            Form::Fuller => { o.extend([b"AuthorDate: ", &date(&a, &self.date)[..], b"\n"].concat()); who(o, "Commit:", &m); o.extend([b"CommitDate: ", &date(&m, &self.date)[..], b"\n"].concat()); }
            _ => {}
        }
        o.push(b'\n');
        let mut first = true;
        for l in msg.split(|c| *c == b'\n') {
            let l = l.trim_ascii_end();
            if l.is_empty() { if first { continue; } if self.form == Form::Short { break; } }
            first = false;
            o.extend_from_slice(b"    ");
            // Tabs go to columns of eight.
            let mut col = 0;
            for (i, p) in l.split(|c| *c == b'\t').enumerate() { if i > 0 { if self.form == Form::Short { o.push(b'\t'); } else { let n = 8 - col % 8; o.resize(o.len() + n, b' '); col += n; } } o.extend_from_slice(p); col += String::from_utf8_lossy(p).chars().count(); }
            o.push(b'\n');
        }
        while o.last().is_some_and(|c| c.is_ascii_whitespace()) { o.pop(); }
        o.push(b'\n');
    }
}
fn lead(mut m: &[u8]) -> &[u8] { while let Some(k) = sys::find_byte(m, b'\n') { if !m[..k].iter().all(|c| c.is_ascii_whitespace()) { break; } m = &m[k + 1..]; } m }
/// The first paragraph as one line, and what comes after it.
fn subject<'a>(mut m: &'a [u8], o: &mut Vec<u8>) -> &'a [u8] {
    let start = o.len();
    while !m.is_empty() {
        let k = sys::find_byte(m, b'\n').unwrap_or(m.len());
        let l = m[..k].trim_ascii_end();
        m = &m[(k + 1).min(m.len())..];
        if l.is_empty() { break; }
        if o.len() != start { o.push(b' '); }
        o.extend_from_slice(l);
    }
    m
}
fn own(r: &Repo, c: &Commit, f: &[u8], when: &[u8], o: &mut Vec<u8>) {
    let mut i = 0;
    while i < f.len() {
        if f[i] != b'%' { o.push(f[i]); i += 1; continue; }
        let n = f.get(i + 1).copied().unwrap_or_else(|| other());
        i += 2;
        let msg = lead(c.message());
        match n {
            b'%' => o.push(b'%'), b'n' => o.push(b'\n'), b'H' => put_hex(o, &c.oid, 40), b'h' => r.store.abbrev(o, &c.oid, None, c.row), b'T' => put_hex(o, &c.tree, 40), b't' => o.extend(r.store.short(&c.tree, None)),
            b'P' | b'p' => for (k, p) in c.parents.iter().enumerate() { if k > 0 { o.push(b' '); } o.extend(if n == b'P' { hex(p) } else { r.store.short(p, None) }); },
            b's' => { subject(msg, o); } b'b' => { let start = o.len(); let body = subject(msg, o); o.truncate(start); o.extend_from_slice(lead(body)); } b'B' => o.extend_from_slice(c.message()),
            b'x' => { let (Some(a), Some(b)) = (f.get(i).and_then(|c| nibble(*c)), f.get(i + 1).and_then(|c| nibble(*c))) else { other() }; o.push(a << 4 | b); i += 2; }
            // Colours are for terminals.
            b'C' => { let s = &f[i..]; if s.first() == Some(&b'(') { i += sys::find_byte(s, b')').unwrap_or_else(|| other()) + 1; if s.starts_with(b"(always") { other() } } else if let Some(k) = ["red", "green", "blue", "reset"].iter().find(|k| s.starts_with(k.as_bytes())) { i += k.len(); } else { other() } }
            b'a' | b'c' => {
                let p = if n == b'a' { c.author() } else { c.committer() };
                let d = |o: &mut Vec<u8>, m: &[u8]| o.extend(date(&p, m));
                match f.get(i) { Some(b'n') => o.extend_from_slice(p.name), Some(b'e') => o.extend_from_slice(p.mail), Some(b'l') => o.extend_from_slice(p.mail.split(|c| *c == b'@').next().unwrap()), Some(b'd') => d(o, when), Some(b'r') => d(o, b"relative"), Some(b't') => d(o, b"unix"), Some(b'i') => d(o, b"iso"), Some(b'I') => d(o, b"iso-strict"), Some(b's') => d(o, b"short"), Some(b'D') => d(o, b"rfc"), _ => other() }
                i += 1;
            }
            _ => other(),
        }
    }
}
/// A date as its writer's clock showed it.
fn date(p: &Person, how: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    match how {
        b"unix" => return p.time.to_string().into_bytes(),
        b"raw" => return format!("{} {:+05}", p.time, p.zone).into_bytes(),
        b"relative" => return ago(p.time),
        _ => {}
    }
    let off = (p.zone / 100 * 60 + p.zone % 100) * 60;
    let (day, sec) = ((p.time + off).div_euclid(86400), (p.time + off).rem_euclid(86400));
    let (y, m, d) = civil(day);
    let (h, mi, s) = (sec / 3600, sec / 60 % 60, sec % 60);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][day.rem_euclid(7) as usize];
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][m as usize - 1];
    o.extend(match how {
        b"short" => format!("{:04}-{:02}-{:02}", y, m, d),
        b"iso" | b"iso8601" => format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02} {:+05}", y, m, d, h, mi, s, p.zone),
        b"iso-strict" | b"iso8601-strict" => format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}", y, m, d, h, mi, s, if p.zone == 0 { "Z".into() } else { format!("{}{:02}:{:02}", if p.zone < 0 { '-' } else { '+' }, p.zone.abs() / 100, p.zone.abs() % 100) }),
        b"rfc" | b"rfc2822" => format!("{}, {} {} {} {:02}:{:02}:{:02} {:+05}", wd, d, mon, y, h, mi, s, p.zone),
        _ => format!("{} {} {} {:02}:{:02}:{:02} {} {:+05}", wd, mon, d, h, mi, s, y, p.zone),
    }.bytes());
    o
}
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}
fn ago(t: i64) -> Vec<u8> {
    let now = sys::now(0).sec;
    if now < t { return b"in the future".to_vec(); }
    let w = |n: i64, k: &str| format!("{} {}{} ago", n, k, if n == 1 { "" } else { "s" }).into_bytes();
    let d = now - t;
    if d < 90 { return w(d, "second"); }
    let d = (d + 30) / 60;
    if d < 90 { return w(d, "minute"); }
    let d = (d + 30) / 60;
    if d < 36 { return w(d, "hour"); }
    let d = (d + 12) / 24;
    if d < 14 { return w(d, "day"); }
    if d < 70 { return w((d + 3) / 7, "week"); }
    if d < 365 { return w((d + 15) / 30, "month"); }
    if d < 1825 { let m = (d * 24 + 365) / 730; let (y, m) = (m / 12, m % 12); return if m > 0 { let s = |n| if n == 1 { "" } else { "s" }; format!("{} year{}, {} month{} ago", y, s(y), m, s(m)).into_bytes() } else { w(y, "year") }; }
    w((d + 183) / 365, "year")
}
/// git log, and git show for commits.
pub fn main(r: &Repo, args: &[&'static [u8]], one: bool, o: &mut crate::Paper) -> i32 {
    if sys::do_stat(&[&r.root[..], b"/.mailmap"].concat(), true).is_some() || r.raw_ref(b"refs/notes/commits").is_some() { other() }
    let mut s = Style::new(Want::new(r));
    let mut q = Which { tips: vec![], paths: vec![], first: false, merges: None, skip: 0, most: usize::MAX, reverse: false };
    let num = |a: &[u8]| core::str::from_utf8(a).ok().and_then(|a| a.parse().ok()).unwrap_or_else(|| other());
    let mut free = vec![];
    let mut i = 0;
    while i < args.len() {
        let a = args[i];
        i += 1;
        if a == b"--" { free.extend_from_slice(&args[i - 1..]); break; }
        if a.first() != Some(&b'-') { free.push(a); continue; }
        if s.option(a) || s.want.option(a) { continue; }
        match a {
            b"-n" => { q.most = num(args.get(i).copied().unwrap_or_else(|| other())); i += 1; }
            b"--no-merges" => q.merges = Some(false), b"--merges" => q.merges = Some(true), b"--first-parent" => q.first = true, b"--reverse" => q.reverse = true,
            _ => if let Some(n) = a.strip_prefix(b"--max-count=") { q.most = num(n); } else if let Some(n) = a.strip_prefix(b"--skip=") { q.skip = num(n); } else if let Some(n) = a.strip_prefix(b"-n") { q.most = num(n); } else if a[1..].iter().all(|c| c.is_ascii_digit()) { q.most = num(&a[1..]); } else { other() },
        }
    }
    let (revs, paths) = crate::split(r, &free);
    q.paths = crate::paths(r, &paths);
    s.want.sound();
    if s.want.null { other() }
    if s.want.filter.is_some() && !one && !s.want.any() { other() }
    if s.want.any() { crate::plain_only(r); }
    if one {
        if q.most != usize::MAX || q.merges.is_some() || q.first || q.reverse || q.skip > 0 { other() }
        if !s.want.any() { s.want.patch = true; crate::plain_only(r); }
        s.want.paths = q.paths;
        let revs = if revs.is_empty() { vec![&b"HEAD"[..]] } else { revs };
        for a in &revs { if a.windows(2).any(|w| w == b"..") || a[0] == b'^' { other() } }
        // Files and commits.
        let ids: Vec<Oid> = revs.iter().map(|a| r.rev(a).unwrap_or_else(|| other())).collect();
        for id in ids { match r.store.stat(&id).unwrap_or_else(|| other()).0 { Kind::Commit => { s.commit(r, &r.commit(&id).plain(), true, &mut o.0); } Kind::Blob => o.0.extend_from_slice(&r.store.read(&id).unwrap().1), _ => other() } o.flow(); }
        return (s.bad as i32) << 1;
    }
    let (tips, parents) = crate::tips(r, &revs);
    q.tips = tips;
    if q.first && s.want.any() { other() }
    s.want.paths = q.paths.clone();
    let lines = s.form == Form::Oneline && (!s.want.any() || s.want.none);
    let reverse_lines = lines && q.reverse;
    if reverse_lines { q.reverse = false; }
    walk(r, &q, parents, Some(&mut |c| {
        let c = c.plain();
        let shown = s.commit(r, &c, false, &mut o.0);
        if !lines { o.flow(); }
        shown
    }));
    // Keeping just the rendered lines avoids retaining all the commit bodies.
    if reverse_lines && !o.0.is_empty() {
        let (_, body) = o.0.split_last_mut().unwrap();
        body.reverse();
        for line in body.split_mut(|b| *b == b'\n') { line.reverse(); }
    }
    (s.bad as i32) << 1
}
