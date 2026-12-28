use super::*;
use alloc::collections::BTreeSet;
use core::cmp::Reverse;

const NONE: usize = usize::MAX;
struct Node { incoming: usize, head: usize }
struct Edge { to: usize, next: usize }

// Keep one copy of each distinct token. The graph only needs its index.
#[derive(Default)]
struct Names { text: Vec<u8>, offsets: Vec<usize>, table: Vec<usize> }
impl Names {
    fn get(&self, i: usize) -> &[u8] { &self.text[self.offsets[i]..self.offsets[i+1]] }
    fn slot(&self, s: &[u8]) -> usize {
        let hash = s.iter().fold(0usize, |h, &b| h.wrapping_mul(257).wrapping_add(b as usize));
        let mut k = hash.wrapping_mul(0x9e3779b97f4a7c15) >> (self.table.len().leading_zeros()+1);
        loop {
            let id = self.table[k];
            if id == NONE || self.get(id) == s { return k; }
            k = (k+1) & (self.table.len()-1);
        }
    }
    fn intern(&mut self, s: &[u8]) -> usize {
        if self.offsets.len()*3 >= self.table.len()*2 {
            if self.offsets.is_empty() { self.offsets.push(0); }
            self.table = vec![NONE; (self.table.len()*2).max(64)];
            for i in 0..self.offsets.len()-1 {
                let k = self.slot(self.get(i));
                self.table[k] = i;
            }
        }
        let k = self.slot(s);
        if self.table[k] == NONE {
            self.table[k] = self.offsets.len()-1;
            self.text.extend_from_slice(s);
            self.offsets.push(self.text.len());
        }
        self.table[k]
    }
}

pub(super) fn run(args: Args) -> i32 {
    let mut o = Options::new(args, b"", b"", &[HELP, VERSION], usage1);
    while let Some((c, _)) = option(&mut o, args) { if c != b'w' { o.invalid(c as u32); } }
    if o.free.len() > 1 { extra(o.free[1]); }
    let f = o.free.first().copied().unwrap_or(b"-");
    let fd = open(f).unwrap_or_else(|e| die(1, &[&prefix(f), b": ", &sys::strerr(e)]));
    let mut names = Names::default();
    let (mut nodes, mut edges) = (Vec::<Node>::new(), Vec::<Edge>::new());
    let (mut buf, mut tail, mut left) = (Buf::new(SIZE), vec![], NONE);
    loop {
        let bytes = buf.fill(fd, SIZE).unwrap_or_else(|e| die(1, &[&prefix(f), b": read error: ", &sys::strerr(e)]));
        let mut parts = bytes.split(|c| matches!(c, b' ' | b'\t' | b'\n')).peekable();
        while let Some(t) = parts.next() {
            if !bytes.is_empty() && parts.peek().is_none() { tail.extend_from_slice(t); break; }
            let s = if tail.is_empty() { t } else { tail.extend_from_slice(t); &tail };
            if s.is_empty() { continue; }
            let s = &s[..rt::memchr(s, 0).unwrap_or(s.len())];
            let id = names.intern(s);
            tail.clear();
            if id == nodes.len() { nodes.push(Node { incoming: 0, head: NONE }); }
            if left == NONE { left = id; continue; }
            if left != id {
                edges.push(Edge { to: id, next: nodes[left].head });
                nodes[left].head = edges.len()-1;
                nodes[id].incoming += 1;
            }
            left = NONE;
        }
        if bytes.is_empty() { break; }
    }
    close(fd);
    if left != NONE { die(1, &[&prefix(f), b": input contains an odd number of tokens"]); }

    // Initial ties by name, successors in reverse input order.
    names.table = vec![];
    let mut queue: Vec<_> = (0..nodes.len()).filter(|&i| nodes[i].incoming == 0).collect();
    queue.sort_unstable_by_key(|&i| names.get(i));
    let (mut out, mut i, mut first) = (Out::new(), 0, 0);
    let mut cycles = None;
    let mut order: Vec<usize> = vec![];
    while i < nodes.len() {
        if i == queue.len() {
            if order.is_empty() {
                order.extend((0..nodes.len()).filter(|&i| nodes[i].incoming != 0));
                order.sort_unstable_by_key(|&i| names.get(i));
            }
            while nodes[order[first]].incoming == 0 { first += 1; }
            let c = cycles.get_or_insert_with(|| Cycles::new(&nodes, &edges, &order));
            let id = c.cut(f, &nodes, &mut edges, &order, first, &names);
            nodes[id].incoming -= 1;
            if nodes[id].incoming == 0 { queue.push(id); }
            continue;
        }
        let x = &nodes[queue[i]];
        out.put(names.get(queue[i]));
        out.put(b"\n");
        i += 1;
        let mut k = x.head;
        while k != NONE {
            let e = &edges[k];
            if e.to != NONE {
                nodes[e.to].incoming -= 1;
                if nodes[e.to].incoming == 0 { queue.push(e.to); }
            }
            k = e.next;
        }
    }
    out.flush();
    cycles.is_some() as i32
}

/// GNU looks for predecessors in repeated alphabetical passes. Index them only on a loop.
struct Cycles { back: BTreeSet<(usize, usize, Reverse<usize>)>, follow: Vec<usize> }
impl Cycles {
    fn new(nodes: &[Node], edges: &[Edge], order: &[usize]) -> Self {
        let mut back = BTreeSet::new();
        for (rank, &x) in order.iter().enumerate() {
            let mut k = nodes[x].head;
            while k != NONE {
                back.insert((edges[k].to, rank, Reverse(k)));
                k = edges[k].next;
            }
        }
        Self { back, follow: vec![NONE; nodes.len()] }
    }
    fn cut(&mut self, f: &[u8], nodes: &[Node], edges: &mut [Edge], order: &[usize], first: usize, names: &Names) -> usize {
        let (mut head, mut start) = (order[first], first + 1);
        loop {
            let edge = self.back.range((head, start, Reverse(NONE))..).next().filter(|t| t.0 == head).copied();
            let Some(key @ (_, rank, Reverse(k))) = edge else { start = 0; continue; };
            let from = order[rank];
            if nodes[from].incoming == 0 { self.back.remove(&key); continue; }
            if self.follow[from] != NONE {
                say(&[&prefix(f), b": input contains a loop:"]);
                let mut id = head;
                loop {
                    say(&[names.get(id)]);
                    if id == from { break; }
                    id = self.follow[id];
                }
                self.back.remove(&key);
                edges[k].to = NONE;
                id = head;
                while id != NONE { id = core::mem::replace(&mut self.follow[id], NONE); }
                return head;
            }
            self.follow[from] = head;
            head = from;
            start = rank+1;
        }
    }
}
