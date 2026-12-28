// Byte patterns only. Groups have no observable captures in a journal filter.
use super::*;

pub(super) struct Grep {
    fold: bool,
    mask: Vec<u64>, starts: u64, ends: u64,
    nodes: Vec<Node>, cuts: Vec<Vec<u16>>,
}

const MISS: u16 = u16::MAX;

// When a branch can match nothing, it may prefer that to a consuming match.
// Keep both so a failing continuation can still try the other path.
#[derive(Clone, Copy)]
struct Hit { empty: bool, end: u16 }
impl Hit {
    fn then(self, next: u16) -> u16 { if self.empty && next != MISS { next } else { self.end } }
    fn optional(self, lazy: bool) -> Hit { Hit { empty: lazy || self.empty || self.end == MISS, ..self } }
}
const NO: Hit = Hit { empty: false, end: MISS };
const EMPTY: Hit = Hit { empty: true, end: MISS };

#[derive(Clone, Copy)]
enum Op {
    Empty, Start, End, Dot, Byte(u8),
    Alt(usize, usize), Cat(usize, usize),
    Repeat(usize, u8, bool), Possessive(usize, u8, usize),
}
use Op::*;
struct Node { op: Op, hit: Hit, next: u16 }

impl Grep {
    pub fn new(p: &[u8], case: Option<bool>) -> Option<Self> {
        if p.len() > 512 || !p.is_ascii() || p.iter().any(|c| b"{}[]".contains(c)) { return None; }
        let mut body = p.strip_prefix(b"(?i)").unwrap_or(p);
        if body.windows(2).any(|s| s == b"(?" || s == b"(*" || s[0] == b'\\' && s[1].is_ascii_alphanumeric()) { return None; }
        let fold = body.len() != p.len() || !case.unwrap_or_else(|| p.iter().any(u8::is_ascii_uppercase));
        let mut re = Self { fold, mask: vec![], starts: 0, ends: 0, nodes: vec![], cuts: vec![] };
        // Shift-And searches short literal alternatives in one pass.
        if body.len() <= 64 && !body.iter().any(|c| b".^$\\()*+?".contains(c)) {
            re.mask = vec![0; 256];
            let mut bit = 1u64;
            for word in body.split(|&c| c == b'|') {
                if word.is_empty() { re.ends = 0; break; }
                re.starts |= bit;
                for &c in word {
                    re.mask[c as usize] |= bit;
                    if fold {
                        re.mask[c.to_ascii_lowercase() as usize] |= bit;
                        re.mask[c.to_ascii_uppercase() as usize] |= bit;
                    }
                    bit = bit.rotate_left(1);
                }
                re.ends |= bit.rotate_right(1);
            }
        } else {
            re.expr(&mut body, 0)?;
            if !body.is_empty() { return None; }
        }
        Some(re)
    }

    fn push(&mut self, op: Op) -> usize {
        self.nodes.push(Node { op, hit: NO, next: MISS });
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
        if !self.mask.is_empty() {
            if self.ends == 0 { return Some(true); }
            let mut active = 0;
            for &c in s {
                active = ((active << 1) | self.starts) & self.mask[c as usize];
                if active & self.ends != 0 { return Some(true); }
            }
            return Some(false);
        }

        // Work backwards, visiting each node twice per byte. First combine
        // matches, then pass continuations down for the preceding byte.
        for cut in &mut self.cuts { cut.resize(s.len()+1, MISS); }
        let v = &mut self.nodes;
        let root = v.len()-1;
        for i in (0..=s.len()).rev() {
            let pos = i as u16;
            let c = s.get(i).copied().unwrap_or(0);
            let c = if self.fold { c.to_ascii_lowercase() } else { c };
            for j in 0..v.len() {
                v[j].hit = match v[j].op {
                    Empty => EMPTY,
                    Start if i == 0 => EMPTY,
                    End if i == s.len() || i+1 == s.len() && c == b'\n' => EMPTY,
                    Dot if i < s.len() && c != b'\n' => Hit { empty: false, end: v[j].next },
                    Byte(b) if i < s.len() && b == c => Hit { empty: false, end: v[j].next },
                    Alt(a,b) => {
                        let (x,y) = (v[a].hit, v[b].hit);
                        if x.end != MISS { x } else { Hit { empty: x.empty || y.empty, end: y.end } }
                    }
                    Cat(a,b) => {
                        let (x,y) = (v[a].hit, v[b].hit);
                        if !x.empty { x } else { Hit { empty: y.empty, end: x.then(y.end) } }
                    }
                    Repeat(a, b'+', _) => v[a].hit,
                    Repeat(a, _, lazy) => v[a].hit.optional(lazy),
                    Possessive(a, q, k) => match v[a].hit.then(pos) {
                        MISS if q == b'+' => NO,
                        end if end == MISS || end == pos => EMPTY,
                        end => Hit { empty: false, end: self.cuts[k][end as usize] },
                    },
                    _ => NO,
                };
            }
            if v[root].hit.then(pos) != MISS { return Some(true); }
            v[root].next = pos;
            for j in (0..v.len()).rev() {
                let next = v[j].next;
                match v[j].op {
                    Alt(a,b) => { v[a].next = next; v[b].next = next; }
                    Cat(a,b) => { v[a].next = v[b].hit.then(next); v[b].next = next; }
                    Repeat(a, q, lazy) => v[a].next = if q == b'?' { next } else { v[a].hit.optional(lazy).then(next) },
                    // Commit to the first match of the body. Later positions
                    // already know where repeating it will stop.
                    Possessive(a, q, k) => {
                        v[a].next = pos;
                        self.cuts[k][i] = if q == b'?' || v[a].hit.then(pos) == MISS || v[j].hit.empty { next } else { v[j].hit.end };
                    }
                    _ => (),
                }
            }
        }
        Some(false)
    }
}
