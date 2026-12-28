use super::*;
use alloc::collections::BinaryHeap;
use args::Boot;
use core::cmp::Ordering;
use file::{Chain, Journal};

#[derive(Default)]
struct Index { nodes: Vec<Node>, root: usize }
struct Node { op: Op, len: usize }
enum Op { Rows(Chain), Any(usize, usize), All(usize, usize) }
struct Builder<'a> { f: &'a mut File, q: &'a Query, nodes: Vec<Node> }

impl Builder<'_> {
    // Node zero represents an empty index.
    #[inline(never)]
    fn push(&mut self, op: Op, len: usize) -> usize {
        self.nodes.push(Node { op, len });
        self.nodes.len()-1
    }
    fn part(&mut self, key: &[u8], value: &[u8]) -> Option<usize> {
        let rows = self.f.lookup(&[key, b"=", value].concat())?;
        self.rows(rows)
    }
    fn rows(&mut self, mut rows: Chain) -> Option<usize> {
        rows.range(self.f, self.q.since, self.q.until)?;
        let n = rows.len();
        Some(if n == 0 { 0 } else { self.push(Op::Rows(rows), n) })
    }
    fn or_field(&mut self, a: usize, key: &[u8], value: &[u8]) -> Option<usize> {
        let b = self.part(key, value)?;
        Some(self.any(a, b))
    }
    fn and_field(&mut self, a: usize, key: &[u8], value: &[u8]) -> Option<usize> {
        let b = self.part(key, value)?;
        Some(self.all(a, b))
    }
    fn any(&mut self, a: usize, b: usize) -> usize {
        if a == 0 { return b; }
        if b == 0 { return a; }
        self.push(Op::Any(a, b), self.nodes[a].len+self.nodes[b].len)
    }
    fn all(&mut self, a: usize, b: usize) -> usize {
        if a == 0 || b == 0 { return 0; }
        let (a, b) = if self.nodes[a].len <= self.nodes[b].len { (a, b) } else { (b, a) };
        self.push(Op::All(a, b), self.nodes[a].len)
    }
}

impl Index {
    #[inline(never)]
    fn select(f: &mut File, q: &Query, boot: Option<u128>) -> Option<Self> {
        let mut b = Builder { f, q, nodes: vec![Node { op: Op::Rows(Chain::default()), len: 0 }] };
        let mut groups = [0; 5];
        let mut count = 0;
        let mut group = |i| { groups[count] = i; count += 1; };
        if let Some(id) = boot {
            let t = b.part(b"_BOOT_ID", &hex(id))?;
            if t == 0 { return Some(Self::default()); }
            group(t);
        }
        if q.kernel { group(b.part(b"_TRANSPORT", b"kernel")?); }
        if !q.tags.is_empty() {
            let mut tags = 0;
            for tag in &q.tags { tags = b.or_field(tags, b"SYSLOG_IDENTIFIER", tag)?; }
            group(tags);
        }
        if let Some(p) = q.priority {
            let mut levels = 0;
            for i in 0..=p { levels = b.or_field(levels, b"PRIORITY", &[b'0'+i])?; }
            group(levels);
        }
        let mut units = 0;
        for u in &q.units {
            let mut unit = b.part(b"_SYSTEMD_UNIT", u)?;
            let named = b.part(b"UNIT", u)?;
            let init = b.and_field(named, b"_SYSTEMD_CGROUP", b"/init.scope")?;
            let object = b.part(b"OBJECT_SYSTEMD_UNIT", u)?;
            let root = b.and_field(object, b"_UID", b"0")?;
            unit = b.any(unit, init);
            unit = b.any(unit, root);
            if u.ends_with(b".slice") { unit = b.or_field(unit, b"_SYSTEMD_SLICE", u)?; }
            units = b.any(units, unit);
            // Matching these depends on resolving systemd-coredump through NSS.
            if b.part(b"COREDUMP_UNIT", u)? != 0 { return None; }
        }
        let mut buf = [0; 20];
        let uid = digits(q.uid as u64, &mut buf);
        for u in &q.user_units {
            let mut named = b.part(b"_SYSTEMD_USER_UNIT", u)?;
            named = b.or_field(named, b"USER_UNIT", u)?;
            if u.ends_with(b".slice") { named = b.or_field(named, b"_SYSTEMD_USER_SLICE", u)?; }
            let own = b.and_field(named, b"_UID", uid)?;
            let object = b.part(b"OBJECT_SYSTEMD_USER_UNIT", u)?;
            let other = b.or_field(object, b"COREDUMP_USER_UNIT", u)?;
            let user = b.part(b"_UID", uid)?;
            let owners = b.or_field(user, b"_UID", b"0")?;
            let extra = b.all(other, owners);
            let unit = b.any(own, extra);
            units = b.any(units, unit);
        }
        if !q.units.is_empty() || !q.user_units.is_empty() { group(units); }
        let groups = &mut groups[..count];
        let root = if groups.is_empty() {
            let rows = b.f.entries()?;
            b.rows(rows)?
        } else {
            // At most five filters. Start with the sparsest intersection.
            for i in 1..groups.len() {
                let mut j = i;
                while j > 0 && b.nodes[groups[j]].len < b.nodes[groups[j-1]].len { groups.swap(j, j-1); j -= 1; }
            }
            let mut root = groups[0];
            for &g in &groups[1..] { root = b.all(root, g); }
            root
        };
        Some(Self { nodes: b.nodes, root })
    }

    fn seek(&mut self, f: &mut File, term: usize, mut at: usize, back: bool) -> Option<usize> {
        match self.nodes[term].op {
            Op::Rows(ref mut rows) => rows.seek(f, at, back),
            Op::Any(a, b) => {
                let x = self.seek(f, a, at, back)?;
                let y = self.seek(f, b, at, back)?;
                Some(if back || x == 0 || y == 0 { x.max(y) } else { x.min(y) })
            }
            Op::All(a, b) => loop {
                let x = self.seek(f, a, at, back)?;
                if x == 0 { return Some(0); }
                if if back { x > at } else { x < at } { return None; }
                let y = self.seek(f, b, x, back)?;
                if y == 0 || y == x { return Some(y); }
                if if back { y > x } else { y < x } { return None; }
                at = y;
            },
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Head {
    pub entry: Entry, pub file: usize, seq_id: u128, boot_end: u64, back: bool,
}
impl Ord for Head {
    fn cmp(&self, other: &Self) -> Ordering {
        let (a, b) = (self.entry, other.entry);
        let mut order = Ordering::Equal;
        if self.seq_id == other.seq_id { order = a.seq.cmp(&b.seq); }
        if a.boot == b.boot { order = order.then(a.mono.cmp(&b.mono)); }
        else if self.boot_end != 0 && other.boot_end != 0 { order = order.then(self.boot_end.cmp(&other.boot_end)); }
        order = order.then(a.realtime.cmp(&b.realtime)).then(a.xor.cmp(&b.xor));
        if self.back { order } else { order.reverse() }
    }
}
impl PartialOrd for Head { fn partial_cmp(&self, other: &Self) -> Option<Ordering> { Some(self.cmp(other)) } }
impl PartialEq for Head { fn eq(&self, other: &Self) -> bool { self.cmp(other).is_eq() } }
impl Eq for Head {}

pub(super) struct Selection {
    index: Vec<Index>, heads: BinaryHeap<Head>, ends: Vec<Span>, back: bool,
}
impl Selection {
    pub fn new(j: &mut Journal, q: &Query) -> Option<Self> {
        let boot = match q.boot {
            Boot::All => None,
            Boot::Current => Some(file::current_boot()?),
            Boot::Id(id) => { j.boots()?.iter().find(|b| b.id == id)?; Some(id) },
            Boot::Offset(n) => {
                if !j.persistent { return None; }
                let v = j.boots()?;
                let i = if n > 0 { n as usize-1 } else { v.len().checked_sub(n.unsigned_abs() as usize+1)? };
                Some(v.get(i)?.id)
            }
        };
        let mut pick = Self { index: Vec::with_capacity(j.files.len()), heads: BinaryHeap::new(), ends: vec![], back: q.reverse || q.tail() };
        for f in &j.files {
            let last = span(&mut pick.ends, f.boot(), 0);
            if f.mono() >= last.first { last.first = f.mono(); last.last = f.last(); }
        }
        for (file, f) in j.files.iter_mut().enumerate() {
            let idx = if f.last() == 0 || q.since > f.last() || q.until < f.first() {
                Index::default()
            } else { Index::select(f, q, boot)? };
            let empty = idx.root == 0;
            pick.index.push(idx);
            if empty { continue; }
            pick.advance(f, file, if pick.back { usize::MAX } else { 0 })?;
        }
        Some(pick)
    }
    fn advance(&mut self, f: &mut File, file: usize, at: usize) -> Option<()> {
        let idx = &mut self.index[file];
        let pos = idx.seek(f, idx.root, at, self.back)?;
        if pos != 0 {
            if if self.back { pos > at } else { pos < at } { return None; }
            let entry = f.entry(pos)?;
            let boot_end = self.ends.binary_search_by_key(&entry.boot, |b| b.id).map_or(0, |i| self.ends[i].last);
            self.heads.push(Head { file, entry, boot_end, seq_id: f.seq_id(), back: self.back });
        }
        Some(())
    }
    pub fn next(&mut self, j: &mut Journal) -> Option<Option<Head>> {
        let Some(h) = self.heads.pop() else { return Some(None); };
        let pos = h.entry.pos;
        self.advance(&mut j.files[h.file], h.file, if self.back { pos-1 } else { pos+1 })?;
        if self.heads.peek().is_some_and(|next| *next >= h) { return None; }
        Some(Some(h))
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Span { pub first: u64, pub last: u64, pub id: u128 }
fn span(v: &mut Vec<Span>, id: u128, first: u64) -> &mut Span {
    let i = v.binary_search_by_key(&id, |b| b.id).unwrap_or_else(|i| {
        v.insert(i, Span { id, first, last: 0 });
        i
    });
    &mut v[i]
}
impl Journal {
    pub fn boots(&mut self) -> Option<Vec<Span>> {
        let mut spans = vec![];
        for f in &mut self.files {
            let mut rows = f.entries()?;
            let mut start = 0;
            loop {
                let p = rows.seek(f, start, false)?;
                if p == 0 { break; }
                let e = f.entry(p)?;
                let (first, end) = f.boot_span(e.boot)?;
                if first.pos != p || spans.len() > 4096 { return None; }
                let span = span(&mut spans, e.boot, e.realtime);
                span.first = span.first.min(e.realtime);
                span.last = span.last.max(end.realtime);
                start = end.pos+1;
            }
        }
        let out = BinaryHeap::from(spans).into_sorted_vec();
        if out.is_empty() || out.windows(2).any(|pair| pair[0].last >= pair[1].first) { return None; }
        Some(out)
    }
}
