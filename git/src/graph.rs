// The commit-graph and multi-pack-index share a chunk directory and an object-name table.
use crate::{log::Marks, other, repo::Repo, store::*};
use bare::{prelude::*, sys};
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

type Bytes = &'static [u8];
struct Chunks { file: Bytes, rows: &'static [[u8; 12]], ids: &'static [Oid] }
fn offset(row: &[u8; 12]) -> usize { usize::from_be_bytes(row[4..].try_into().unwrap()) }
impl Chunks {
    fn read(file: Bytes, header: usize) -> Option<Chunks> {
        if file.len() < header + 20 || file[5] != 1 { return None; }
        let end = header + (file[6] as usize + 1) * 12;
        let rows = file.get(header..end)?.as_chunks::<12>().0;
        let last = rows.last()?;
        if offset(&rows[0]) != end || be32(last) != 0 || offset(last) != file.len() - 20 { return None; }
        for (i, r) in rows.windows(2).enumerate() {
            if be32(&r[0]) == 0 || offset(&r[0]) > offset(&r[1]) || rows[..i].iter().any(|p| p[..4] == r[0][..4]) { return None; }
        }
        let mut c = Chunks { file, rows, ids: &[] };
        let fan = c.get(b"OIDF")?;
        if fan.len() != 1024 || !fan.as_chunks::<4>().0.is_sorted() { return None; }
        let ids = c.get(b"OIDL")?;
        if ids.len() != be32(&fan[1020..]) as usize * 20 { return None; }
        c.ids = ids.as_chunks().0;
        Some(c)
    }
    fn get(&self, id: &[u8; 4]) -> Option<Bytes> {
        let r = self.rows.windows(2).find(|w| &w[0][..4] == id)?;
        Some(&self.file[offset(&r[0])..offset(&r[1])])
    }
}

pub fn multi_index(file: Bytes) -> Option<(usize, Vec<Bytes>)> {
    let c = Chunks::read(file, 12)?;
    let (n, packs) = (c.ids.len(), be32(&file[8..]) as usize);
    if &file[..4] != b"MIDX" || !matches!(file[4], 1 | 2) || file[7] != 0 || c.get(b"OOFF")?.len() != n * 8
        || c.get(b"LOFF").is_some_and(|x| x.len() % 8 != 0) || c.get(b"RIDX").is_some_and(|x| x.len() != n * 4)
        || c.get(b"BTMP").is_some_and(|x| x.len() != packs * 8) { return None; }
    let mut d = c.get(b"PNAM")?;
    if d.len() % 4 != 0 { return None; }
    let mut names = vec![];
    for _ in 0..packs {
        let z = sys::find_byte(d, 0)?;
        if !d[..z].ends_with(b".idx") { return None; }
        names.push(&d[..z]);
        d = &d[z + 1..];
    }
    if file[4] == 2 { names.sort_unstable(); }
    if d.len() > 3 || d.iter().any(|b| *b != 0) || names.windows(2).any(|n| n[0] >= n[1]) { return None; }
    Some((n, names))
}

const NONE: u32 = 0x70000000;
const EXTRA: u32 = 1 << 31;
struct Layer { first: usize, ids: &'static [Oid], commits: &'static [[u8; 36]], extra: Bytes, corrections: Option<Bytes>, file: Bytes }
#[derive(Default)]
pub struct Graph { layers: Vec<Layer>, n: usize, checked: AtomicBool }
impl Graph {
    pub fn open(dirs: &[Vec<u8>]) -> Option<Graph> {
        let mut g = Graph::default();
        for dir in dirs {
            let path = [&dir[..], b"/info/commit-graph"].concat();
            if let Some(file) = map(&path) { g.add(file, &[])?; break; }
            if sys::errno() != sys::ENOENT { return None; }
            let base = [&path[..], b"s/"].concat();
            let Some(chain) = map(&[&base[..], b"commit-graph-chain"].concat()) else { if sys::errno() != sys::ENOENT { return None; } continue };
            if chain.is_empty() || chain.len() > 256 * 41 { return None; }
            let mut hashes = vec![];
            for id in chain.strip_suffix(b"\n")?.split(|c| *c == b'\n') {
                let oid = unhex(id)?;
                let file = map(&[&base[..], b"graph-", id, b".graph"].concat())?;
                if !file.ends_with(&oid) { return None; }
                g.add(file, &hashes)?;
                hashes.extend(oid);
            }
            break;
        }
        Some(g)
    }
    fn add(&mut self, file: Bytes, hashes: &[u8]) -> Option<()> {
        let c = Chunks::read(file, 8)?;
        let (n, data, extra, corrections) = (c.ids.len(), c.get(b"CDAT")?, c.get(b"EDGE").unwrap_or_default(), c.get(b"GDA2"));
        if !file.starts_with(b"CGPH\x01") || file[7] as usize != self.layers.len() || c.get(b"BASE").unwrap_or_default() != hashes
            || self.n + n >= NONE as usize || data.len() != n * 36 || extra.len() % 4 != 0
            || corrections.is_some_and(|x| x.len() != n * 4) || c.get(b"GDO2").is_some_and(|x| x.len() % 8 != 0)
            || c.get(b"BIDX").is_some_and(|x| x.len() != n * 4) || c.get(b"BDAT").is_some_and(|x| x.len() < 12) { return None; }
        self.layers.push(Layer { first: self.n, ids: c.ids, commits: data.as_chunks().0, extra, corrections, file });
        self.n += n;
        Some(())
    }
    /// Only pay for the checksum when following the graph instead of the objects.
    fn verify(&self) {
        if self.checked.load(Relaxed) { return; }
        for l in &self.layers {
            let (data, sum) = l.file.split_at(l.file.len() - 20);
            let mut h = Sha::new();
            h.add(data);
            if h.end() != sum { other() }
        }
        self.checked.store(true, Relaxed);
    }
    fn position(&self, o: &Oid) -> Option<usize> {
        self.layers.iter().rev().find_map(|l| l.ids.binary_search(o).ok().map(|i| l.first + i))
    }
    fn layer(&self, p: usize) -> &Layer {
        &self.layers[self.layers.partition_point(|l| l.first <= p) - 1]
    }
    /// A short range costs less to read directly than to verify a large graph.
    pub fn threshold(&self) -> usize {
        if self.n == 0 { usize::MAX } else if self.checked.load(Relaxed) { 0 } else { self.n / 96 }
    }
    /// Git stops exclusions by date. Set subtraction agrees when every parent is older.
    pub fn ordered(&self, tips: &[(Oid, bool)]) -> bool {
        tips.iter().all(|t| self.position(&t.0).is_some()) && self.layers.iter().all(|l| l.corrections.is_some_and(|d| d.iter().all(|b| *b == 0)))
    }
    pub fn ancestor(&self, o: &Oid, k: usize) -> Option<Oid> {
        if k < self.threshold() { return None; }
        let mut p = self.position(o)?;
        self.verify();
        if k >= self.n { other() }
        for _ in 0..k {
            let l = self.layer(p);
            p = be32(&l.commits[p - l.first][20..]) as usize;
            if p >= l.first + l.ids.len() { other() }
        }
        let l = self.layer(p);
        Some(l.ids[p - l.first])
    }
    /// Walk exclusions first. Recent commits outside the graph can lead into any layer.
    pub fn count(&self, r: &Repo, tips: &[(Oid, bool)]) -> usize {
        self.verify();
        let (mut seen, mut recent, mut total) = (vec![false; self.n], Marks::default(), 0);
        let (mut stack, mut ahead) = (vec![], Ahead::default());
        for out in [true, false] {
            let mut pending: Vec<Oid> = tips.iter().filter(|t| t.1 == out).map(|t| t.0).collect();
            while let Some(o) = pending.pop() {
                if let Some(p) = self.position(&o) { stack.push(p); }
                else if recent.add(o, 1) == 0 { total += !out as usize; pending.extend(r.parents(&o, &mut ahead, total > 128)); }
            }
            while let Some(p) = stack.pop() {
                if core::mem::replace(&mut seen[p], true) { continue; }
                total += !out as usize;
                let l = self.layer(p);
                let row = &l.commits[p - l.first];
                let (a, b) = (be32(&row[20..]), be32(&row[24..]));
                let mut add = |i: u32| {
                    if i as usize >= l.first + l.ids.len() || i as usize == p { other() }
                    stack.push(i as usize);
                };
                if a == NONE { if b != NONE { other() } continue; }
                add(a);
                if b == NONE { continue; }
                if b & EXTRA == 0 { add(b); continue; }
                let mut at = (b ^ EXTRA) as usize * 4;
                loop {
                    let x = be32(l.extra.get(at..at + 4).unwrap_or_else(|| other()));
                    add(x & !EXTRA);
                    if x & EXTRA != 0 { break; }
                    at += 4;
                }
            }
        }
        total
    }
}
