// Byte patterns only. Groups have no observable captures in a journal filter.
use super::*;

pub(super) struct Grep {
    fold: bool,
    mask: Vec<u64>, follow: Vec<u64>, starts: u64, ends: u64, fast: usize,
    nodes: Vec<Node>, cuts: Vec<Vec<u16>>,
}

const MISS: u16 = u16::MAX;
const LIMIT: u16 = MISS - 1;
const WORK: u32 = 1_000_000;

// Empty paths try the continuation before the first consuming success.
// Count failed alternatives without actually backtracking through them.
#[derive(Clone, Copy)]
struct Hit { empty: u16, end: u16, work: u32 }
const NO: Hit = Hit { empty: 0, end: MISS, work: 1 };
const EMPTY: Hit = Hit { empty: 1, end: MISS, work: 0 };
impl Hit {
    fn end(end: u16) -> Hit { Hit { end, ..NO } }
    fn or(self, b: Hit) -> Hit {
        if self.end != MISS { return self; }
        Hit { empty: self.empty.saturating_add(b.empty), end: b.end, work: self.work.saturating_add(b.work) }
    }
    fn then(self, b: Hit) -> Hit {
        if self.empty == 0 { return self; }
        if b.end != MISS { return b; }
        Hit { empty: self.empty.saturating_mul(b.empty), end: self.end,
            work: self.work.saturating_add(b.work.saturating_mul(self.empty as u32)) }
    }
    fn optional(self, lazy: bool) -> Hit { if lazy { EMPTY.or(self) } else { self.or(EMPTY) } }
}

#[derive(Clone, Copy)]
enum Op {
    Empty, Start, End, Dot, Byte(u8),
    Alt(usize, usize), Cat(usize, usize),
    Repeat(usize, u8, bool), Possessive(usize, u8, usize),
}
use Op::*;
struct Node { op: Op, hit: Hit, next: Hit, required: Option<u8> }

impl Grep {
    pub fn new(p: &[u8], case: Option<bool>) -> Option<Self> {
        if p.len() > 512 || !p.is_ascii() || p.iter().any(|c| b"{}[]".contains(c)) { return None; }
        let mut body = p.strip_prefix(b"(?i)").unwrap_or(p);
        if body.windows(2).any(|s| s == b"(?" || s == b"(*" || s[0] == b'\\' && s[1].is_ascii_alphanumeric()) { return None; }
        let fold = body.len() != p.len() || !case.unwrap_or_else(|| p.iter().any(u8::is_ascii_uppercase));
        let mut re = Self { fold, mask: vec![], follow: vec![], starts: 0, ends: 0, fast: 0, nodes: vec![], cuts: vec![] };
        re.expr(&mut body, 0)?;
        if !body.is_empty() { return None; }
        if re.cuts.is_empty() { re.automaton(); }
        Some(re)
    }

    // Assign one bit to each byte or assertion. A group records the possible
    // first and last positions, so concatenation and loops only add edges.
    fn automaton(&mut self) {
        #[derive(Clone, Copy)]
        struct Set { first: u64, last: u64, empty: bool, branch: bool }
        let mut sets: Vec<Set> = vec![];
        self.mask = vec![0; 258];
        let mut dots = 0;
        let mut repeats = 0;
        for (j, n) in self.nodes.iter().enumerate() {
            let mut connect = |mut from: u64, to: u64| {
                while from != 0 {
                    self.follow[from.trailing_zeros() as usize] |= to;
                    from &= from-1;
                }
            };
            let set = match n.op {
                Possessive(..) => return,
                Empty => Set { first: 0, last: 0, empty: true, branch: false },
                Alt(a,b) => {
                    let (x,y) = (sets[a],sets[b]);
                    Set { first: x.first | y.first, last: x.last | y.last, empty: x.empty || y.empty, branch: true }
                }
                Cat(a,b) => {
                    let (x,y) = (sets[a],sets[b]);
                    connect(x.last, y.first);
                    Set { first: x.first | if x.empty { y.first } else { 0 },
                        last: y.last | if y.empty { x.last } else { 0 },
                        empty: x.empty && y.empty, branch: x.branch || y.branch }
                }
                Repeat(a, q, _) => {
                    let mut x = sets[a];
                    if j+1 != self.nodes.len() {
                        repeats += 1;
                        if repeats > 3 || x.branch { return; }
                        if q != b'?' { connect(x.last, x.first); }
                    }
                    x.empty |= q != b'+';
                    x.branch = true;
                    x
                }
                op => {
                    if self.follow.len() == 64 { return; }
                    let bit = 1 << self.follow.len();
                    self.follow.push(0);
                    match op {
                        Byte(b) => {
                            self.mask[b as usize] |= bit;
                            if self.fold { self.mask[b.to_ascii_uppercase() as usize] |= bit; }
                        }
                        Start => self.mask[256] |= bit,
                        End => self.mask[257] |= bit,
                        _ => dots |= bit,
                    }
                    Set { first: bit, last: bit, empty: false, branch: false }
                }
            };
            sets.push(set);
        }
        for (i,m) in self.mask[..256].iter_mut().enumerate() { if i != 10 { *m |= dots; } }
        let root = sets.last().unwrap();
        self.starts = root.first;
        self.ends = if root.empty { 0 } else { root.last };
        self.fast = match repeats { 2 => 1000, 3 => 100, _ => usize::MAX };
    }

    fn step(&self, active: &mut u64, mask: u64, assertion: bool) -> bool {
        let mut bits = *active & mask;
        if !assertion { *active = self.starts; }
        while bits != 0 {
            if bits & self.ends != 0 { return true; }
            let next = self.follow[bits.trailing_zeros() as usize];
            bits &= bits-1;
            if assertion { bits |= next & !*active & mask; }
            *active |= next;
        }
        false
    }

    fn scan(&self, s: &[u8]) -> bool {
        if self.ends == 0 { return true; }
        let mut active = self.starts;
        let end = self.mask[257];
        let before_lf = s.ends_with(b"\n");
        let start = self.mask[256] | if s.is_empty() || before_lf && s.len() == 1 { end } else { 0 };
        if self.step(&mut active, start, true) { return true; }
        for (i,&b) in s.iter().enumerate() {
            if before_lf && i+1 == s.len() && self.step(&mut active, end, true) { return true; }
            if self.step(&mut active, self.mask[b as usize], false) { return true; }
        }
        self.step(&mut active, end, true)
    }

    fn push(&mut self, op: Op) -> usize {
        let required = match op {
            Byte(c) => Some(c),
            Cat(a,b) => self.nodes[b].required.or(self.nodes[a].required),
            Repeat(a, b'+', _) | Possessive(a, b'+', _) => self.nodes[a].required,
            _ => None,
        };
        self.nodes.push(Node { op, hit: NO, next: NO, required });
        self.nodes.len()-1
    }

    fn expr(&mut self, p: &mut &[u8], depth: usize) -> Option<usize> {
        if depth > 200 { return None; }
        let mut alt = None;
        loop {
            let mut seq = None;
            while let Some((&c, rest)) = p.split_first() {
                if matches!(c, b'|'|b')') { break; }
                *p = rest;
                let mut x = match c {
                    b'(' => {
                        let n = self.expr(p, depth+1)?;
                        *p = p.strip_prefix(b")")?;
                        n
                    }
                    b'^' => self.push(Start), b'$' => self.push(End), b'.' => self.push(Dot),
                    b'*'|b'+'|b'?' => return None,
                    _ => {
                        let b = if c == b'\\' { let (&b, rest) = p.split_first()?; *p = rest; b } else { c };
                        self.push(Byte(if self.fold { b.to_ascii_lowercase() } else { b }))
                    }
                };
                if let [q @ (b'*'|b'+'|b'?'), tail @ ..] = *p {
                    if matches!(c, b'^'|b'$') { return None; }
                    x = if let Some(rest) = tail.strip_prefix(b"+") {
                        *p = rest;
                        self.cuts.push(vec![]);
                        self.push(Possessive(x, *q, self.cuts.len()-1))
                    } else {
                        *p = tail.strip_prefix(b"?").unwrap_or(tail);
                        self.push(Repeat(x, *q, p.len() != tail.len()))
                    };
                }
                seq = Some(if let Some(a) = seq { self.push(Cat(a,x)) } else { x });
            }
            let x = seq.unwrap_or_else(|| self.push(Empty));
            let n = if let Some(a) = alt { self.push(Alt(a,x)) } else { x };
            let Some(rest) = p.strip_prefix(b"|") else { return Some(n); };
            *p = rest;
            alt = Some(n);
        }
    }

    pub fn matches(&mut self, s: &[u8]) -> Option<bool> {
        if s.len() + b"MESSAGE=".len() > 64 << 10 { return None; }
        if self.fast > 0 && s.len() <= self.fast { return Some(self.scan(s)); }
        let v = &mut self.nodes;
        let root = v.len()-1;
        let last = if let Some(b) = v[root].required {
            let mut at = rt::memrchr(s, b);
            if self.fold && b.is_ascii_lowercase() { at = at.max(rt::memrchr(s, b.to_ascii_uppercase())); }
            let Some(i) = at else { return Some(false); };
            i
        } else { s.len() };
        // Work backwards, visiting each node twice per byte. First combine
        // matches, then pass continuations down for the preceding byte.
        for cut in &mut self.cuts { cut.resize(s.len()+1, MISS); }
        let mut result = Some(false);
        for i in (0..=s.len()).rev() {
            let pos = i as u16;
            let c = s.get(i).copied().unwrap_or(0);
            let c = if self.fold { c.to_ascii_lowercase() } else { c };
            for j in 0..v.len() {
                v[j].hit = match v[j].op {
                    Empty => EMPTY,
                    Start if i == 0 => EMPTY,
                    End if i == s.len() || i+1 == s.len() && c == b'\n' => EMPTY,
                    Dot if i < s.len() && c != b'\n' => v[j].next,
                    Byte(b) if i < s.len() && b == c => v[j].next,
                    Alt(a,b) => v[a].hit.or(v[b].hit),
                    Cat(a,b) => v[a].hit.then(v[b].hit),
                    Repeat(a, b'+', _) => v[a].hit,
                    Repeat(a, _, lazy) => v[a].hit.optional(lazy),
                    Possessive(a, q, k) => {
                        let x = v[a].hit;
                        if x.empty == 0 && (x.end == LIMIT || x.end == MISS && x.work > WORK) { Hit::end(LIMIT) }
                        else if x.empty != 0 || x.end == MISS && q != b'+' { Hit { work: x.work, ..EMPTY } }
                        else if x.end == MISS { x }
                        else { Hit::end(self.cuts[k][x.end as usize]) }
                    }
                    _ => NO,
                };
            }
            let hit = v[root].hit;
            // Let PCRE2 decide when its match limit can affect the result.
            if hit.empty != 0 || hit.end < LIMIT { result = Some(true); }
            else if i <= last && (hit.work > WORK || hit.end == LIMIT) { result = None; }
            v[root].next = Hit::end(pos);
            for j in (0..v.len()).rev() {
                let next = v[j].next;
                match v[j].op {
                    Alt(a,b) => { v[a].next = next; v[b].next = next; }
                    Cat(a,b) => { v[a].next = v[b].hit.then(next); v[b].next = next; }
                    Repeat(a, q, lazy) => v[a].next = if q == b'?' { next } else { v[a].hit.optional(lazy).then(next) },
                    // Commit to the first match of the body. Later positions
                    // already know where repeating it will stop.
                    Possessive(a, q, k) => {
                        v[a].next = Hit::end(pos);
                        let hit = v[j].hit;
                        self.cuts[k][i] = if q == b'?' || hit.end != LIMIT && (v[a].hit.end == MISS || hit.empty != 0) { next.end } else { hit.end };
                    }
                    _ => (),
                }
            }
        }
        result
    }
}
