use super::*;
use alloc::collections::BinaryHeap;
use args::Boot;
use core::cmp::Ordering;
use file::{Chain, Journal};

enum Index { Rows(Chain), Any(Vec<Index>), All(Vec<Index>) }
impl Index {
    fn len(&self) -> usize {
        match self {
            Self::Rows(a) => a.len(),
            Self::Any(v) => v.iter().map(Index::len).sum(),
            Self::All(v) => v[0].len(),
        }
    }
    fn all(mut v: Vec<Self>) -> Self {
        // At most five filters, and usually just one.
        if v.len() == 1 { return v.pop().unwrap(); }
        for i in 1..v.len() {
            let len = v[i].len();
            let mut j = i;
            while j > 0 && len < v[j-1].len() { v.swap(j, j-1); j -= 1; }
        }
        Self::All(v)
    }
    fn pair(a: Self, b: Self, both: bool) -> Self {
        let v = vec![a,b];
        if both { Self::all(v) } else { Self::Any(v) }
    }
    fn select(f: &mut File, q: &Query, boot: Option<u128>) -> Option<Self> {
        let mut part = |key: &[u8], value: &[u8]| {
            let mut a = f.lookup(&[key, b"=", value].concat())?;
            a.range(f, q.since, q.until)?;
            Some(Self::Rows(a))
        };
        let mut groups = vec![];
        if let Some(b) = boot {
            let a = part(b"_BOOT_ID", &hex(b))?;
            if a.len() == 0 { return Some(a); }
            groups.push(a);
        }
        if q.kernel { groups.push(part(b"_TRANSPORT", b"kernel")?); }
        if !q.tags.is_empty() {
            let mut tags = vec![];
            for tag in &q.tags { tags.push(part(b"SYSLOG_IDENTIFIER", tag)?); }
            groups.push(Self::Any(tags));
        }
        if let Some(p) = q.priority {
            let mut levels = vec![];
            for i in 0..=p { levels.push(part(b"PRIORITY", &[b'0'+i])?); }
            groups.push(Self::Any(levels));
        }
        let mut units = vec![];
        for u in &q.units {
            units.push(part(b"_SYSTEMD_UNIT", u)?);
            units.push(Self::pair(part(b"UNIT", u)?, part(b"_SYSTEMD_CGROUP", b"/init.scope")?, true));
            units.push(Self::pair(part(b"OBJECT_SYSTEMD_UNIT", u)?, part(b"_UID", b"0")?, true));
            if u.ends_with(b".slice") { units.push(part(b"_SYSTEMD_SLICE", u)?); }
            // Matching these depends on resolving systemd-coredump through NSS.
            if part(b"COREDUMP_UNIT", u)?.len() > 0 { return None; }
        }
        let mut buf = [0; 20];
        let uid = digits(q.uid as u64, &mut buf);
        for u in &q.user_units {
            let mut own = vec![part(b"_SYSTEMD_USER_UNIT", u)?, part(b"USER_UNIT", u)?];
            if u.ends_with(b".slice") { own.push(part(b"_SYSTEMD_USER_SLICE", u)?); }
            units.push(Self::pair(Self::Any(own), part(b"_UID", uid)?, true));
            let other = Self::pair(part(b"OBJECT_SYSTEMD_USER_UNIT", u)?, part(b"COREDUMP_USER_UNIT", u)?, false);
            let owners = Self::pair(part(b"_UID", uid)?, part(b"_UID", b"0")?, false);
            units.push(Self::pair(other, owners, true));
        }
        if !units.is_empty() { groups.push(Self::Any(units)); }
        if groups.is_empty() {
            let mut a = f.entries()?;
            a.range(f, q.since, q.until)?;
            return Some(Self::Rows(a));
        }
        Some(Self::all(groups))
    }
    // Intersect by advancing to the furthest candidate, starting with the sparsest index.
    fn seek(&mut self, f: &mut File, mut at: usize, back: bool) -> Option<usize> {
        match self {
            Self::Rows(a) => a.seek(f, at, back),
            Self::Any(v) => {
                let mut best = 0;
                for term in v {
                    let x = term.seek(f, at, back)?;
                    if x > 0 && (best == 0 || if back { x > best } else { x < best }) { best = x; }
                }
                Some(best)
            }
            Self::All(v) => loop {
                let mut first = 0;
                for term in &mut *v {
                    let x = term.seek(f, at, back)?;
                    if x == 0 { return Some(0); }
                    if if back { x > at } else { x < at } { return None; }
                    if first == 0 { first = x; }
                    at = x;
                }
                if first == at { return Some(first); }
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
        let mut pick = Self { index: vec![], heads: BinaryHeap::new(), ends: vec![], back: q.reverse || q.tail() };
        for f in &j.files {
            let last = span(&mut pick.ends, f.boot(), 0);
            if f.mono() >= last.first { last.first = f.mono(); last.last = f.last(); }
        }
        for (file, f) in j.files.iter_mut().enumerate() {
            if f.last() == 0 || q.since > f.last() || q.until < f.first() { continue; }
            let idx = Index::select(f, q, boot)?;
            if idx.len() == 0 { continue; }
            pick.index.resize_with(file, || Index::Any(vec![]));
            pick.index.push(idx);
            pick.advance(f, file, if pick.back { usize::MAX } else { 0 })?;
        }
        Some(pick)
    }
    fn advance(&mut self, f: &mut File, file: usize, at: usize) -> Option<()> {
        let pos = self.index[file].seek(f, at, self.back)?;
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
