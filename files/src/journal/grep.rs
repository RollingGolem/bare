// Byte patterns only. Groups have no observable captures in a journal filter.
use super::*;

pub(super) struct Grep {
    fold: bool,
    engine: Engine,
    nodes: Vec<Node>, cuts: Vec<Vec<u16>>,
}

enum Engine {
    Ordered,
    Bits(Box<Automaton>),
    Literal { prefix: Vec<(u8, u16)>, start: bool, end: bool },
}

// Reuse the longest matching prefix when a literal mismatches.
fn advance(prefix: &[(u8, u16)], mut n: usize, b: u8) -> usize {
    loop {
        if prefix[n].0 == b { return n+1; }
        if n == 0 { return 0; }
        n = prefix[n-1].1 as usize;
    }
}

const MISS: u16 = u16::MAX;
const EXHAUSTED: u16 = MISS - 1;
// Leave headroom below PCRE2's 10 million match limit for group overhead.
const WORK: u32 = 5_000_000;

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
        if self.empty == 0 && self.work > WORK { return Hit::end(EXHAUSTED); }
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

#[derive(Clone, Copy, PartialEq)]
enum Mode { Greedy, Lazy, Possessive(usize) }
use Mode::*;

#[derive(Clone, Copy)]
enum Op {
    Empty, Start, End, Dot, Byte(u8),
    Alt(usize, usize), Cat(usize, usize),
    Repeat(usize, u8, bool, Mode), // body, quantifier, parenthesized, order
}
use Op::*;
struct Node { op: Op, hit: Hit, next: Hit, required: Option<u8>, min: u16, anchored: bool }

struct Automaton { mask: [u64; 258], follow: [u64; 64], starts: u64, ends: u64, budget: u32 }
impl Automaton {
    // Assign one bit to each byte or assertion. A group records the possible
    // first and last positions, so concatenation and loops only add edges.
    fn compile(re: &Grep) -> Option<Box<Self>> {
        #[derive(Clone, Copy)]
        struct Set { first: u64, last: u64, empty: bool }
        let mut sets: Vec<Set> = Vec::with_capacity(re.nodes.len());
        let mut machine = Box::new(Self { mask: [0; 258], follow: [0; 64], starts: 0, ends: 0, budget: 0 });
        let mut choices = 0;
        let mut count = 0;
        let mut dots = 0;
        for n in &re.nodes {
            let mut duplicate = false;
            let mut connect = |mut from: u64, to: u64| {
                while from != 0 {
                    let dest = &mut machine.follow[from.trailing_zeros() as usize];
                    duplicate |= *dest & to != 0;
                    *dest |= to;
                    from &= from-1;
                }
            };
            let prior = |j: usize| sets[j];
            let set = match n.op {
                Empty => Set { first: 0, last: 0, empty: true },
                Alt(a, b) => {
                    choices += 1;
                    let (x, y) = (prior(a), prior(b));
                    if re.node(a).min == 0 && re.node(b).min == 0 { return None; }
                    Set { first: x.first | y.first, last: x.last | y.last, empty: x.empty || y.empty }
                }
                Cat(a, b) => {
                    let (x, y) = (prior(a), prior(b));
                    connect(x.last, y.first);
                    Set { first: x.first | if x.empty { y.first } else { 0 },
                        last: y.last | if y.empty { x.last } else { 0 },
                        empty: x.empty && y.empty }
                }
                Repeat(a, q, ..) => {
                    let mut x = prior(a);
                    if re.node(a).min == 0 { return None; }
                    if q == b'?' { choices += 1; } else {
                        choices = WORK.ilog2();
                        connect(x.last, x.first);
                    }
                    x.empty = q != b'+';
                    x
                }
                op => {
                    if count == 64 { return None; }
                    let bit = 1 << count;
                    count += 1;
                    match op {
                        Byte(b) => {
                            machine.mask[b as usize] |= bit;
                            if re.fold { machine.mask[b.to_ascii_uppercase() as usize] |= bit; }
                        }
                        Start => machine.mask[256] |= bit,
                        End => machine.mask[257] |= bit,
                        _ => dots |= bit,
                    }
                    Set { first: bit, last: bit, empty: false }
                }
            };
            // Parallel edges would hide an alternative from the work estimate.
            if duplicate { return None; }
            sets.push(set);
        }
        for (i, m) in machine.mask[..256].iter_mut().enumerate() { if i != b'\n' as usize { *m |= dots; } }
        let root = sets.last()?;
        machine.starts = root.first;
        machine.ends = if root.empty { 0 } else { root.last };
        // With no loops, a match can explore at most 2^choices paths.
        let allowance = WORK.ilog2() - (usize::BITS - re.nodes.len().leading_zeros());
        machine.budget = if choices <= allowance { u32::MAX } else { allowance };
        Some(machine)
    }

    // A merge can double the paths PCRE2 tries. When that bound grows
    // too large, count failed paths with full branch priority instead.
    fn step(&self, active: &mut u64, mask: u64, assertion: bool, left: &mut u32) -> Option<bool> {
        let mut bits = (*active | self.starts) & mask;
        let hit = bits & self.ends != 0;
        if !assertion { *active = 0; }
        while bits != 0 {
            let next = self.follow[bits.trailing_zeros() as usize];
            if *active & next != 0 { *left = left.checked_sub(1)?; }
            bits &= bits-1;
            if assertion { bits |= next & !*active & mask; }
            *active |= next;
        }
        Some(hit || assertion && *active & mask & self.ends != 0)
    }

    fn scan(&self, s: &[u8]) -> Option<bool> {
        let mut left = self.budget.saturating_sub(usize::BITS - (s.len()+1).leading_zeros());
        let mut active = 0;
        let end = self.mask[257];
        let before_lf = s.ends_with(b"\n");
        let start = self.mask[256] | if Grep::at_end(s, 0) { end } else { 0 };
        let mut hit = (self.ends == 0) | self.step(&mut active, start, true, &mut left)?;
        for (i, &b) in s.iter().enumerate() {
            if before_lf && i+1 == s.len() { hit |= self.step(&mut active, end, true, &mut left)?; }
            hit |= self.step(&mut active, self.mask[b as usize], false, &mut left)?;
            if hit && active == 0 { return Some(true); }
        }
        Some(hit | self.step(&mut active, end, true, &mut left)?)
    }
}

impl Grep {
    fn node(&self, j: usize) -> &Node { &self.nodes[j] }

    pub fn new(p: &[u8], case: Option<bool>) -> Option<Self> {
        if p.len() > 512 || !p.is_ascii() || p.iter().any(|c| b"{}[]".contains(c)) { return None; }
        let mut body = p.strip_prefix(b"(?i)").unwrap_or(p);
        let fold = body.len() != p.len() || !case.unwrap_or_else(|| p.iter().any(u8::is_ascii_uppercase));
        let mut re = Self { fold, engine: Engine::Ordered, nodes: Vec::with_capacity(2*body.len()+1), cuts: vec![] };
        re.expr(&mut body, 0)?;
        if !body.is_empty() { return None; }
        if re.cuts.is_empty() {
            if let Some(engine) = re.literal() { re.engine = engine; }
            else if let Some(bits) = Automaton::compile(&re) { re.engine = Engine::Bits(bits); }
        }
        Some(re)
    }

    fn literal(&self) -> Option<Engine> {
        let (mut start, mut end) = (false, false);
        let mut prefix = vec![];
        let mut n = 0;
        for node in &self.nodes {
            match node.op {
                Byte(b) if !end => {
                    if !prefix.is_empty() { n = advance(&prefix, n, b); }
                    prefix.push((b, n as u16));
                }
                Start if prefix.is_empty() => start = true,
                End => end = true,
                Cat(..)|Empty => (),
                _ => return None,
            }
        }
        if prefix.is_empty() { None } else { Some(Engine::Literal { prefix, start, end }) }
    }

    fn push(&mut self, op: Op) -> usize {
        let (required, min, anchored) = match op {
            Byte(c) => (Some(c), 1, false),
            Dot => (None, 1, false),
            Cat(a, b) => {
                let (a, b) = (self.node(a), self.node(b));
                (b.required.or(a.required), a.min + b.min, a.anchored)
            }
            Alt(a, b) => {
                let (a, b) = (self.node(a), self.node(b));
                (if a.required == b.required { a.required } else { None }, a.min.min(b.min), a.anchored && b.anchored)
            }
            Repeat(a, b'+', ..) => (self.node(a).required, self.node(a).min, self.node(a).anchored),
            _ => (None, 0, matches!(op, Start)),
        };
        self.nodes.push(Node { op, hit: NO, next: NO, required, min, anchored });
        self.nodes.len()-1
    }

    // PCRE2 can commit a greedy byte before (group)?+ even when the
    // group is skipped. Return its possible first bytes and whether the
    // optimizer can stop looking for a required character here.
    fn prefix_bytes(&self, j: usize) -> (u128, bool) {
        let lf = 1 << b'\n';
        match self.node(j).op {
            Empty => (0, false),
            Byte(b) => (1 << b, true),
            Dot => (!lf, true),
            End => (lf, true),
            Alt(a, b) => {
                let y = self.prefix_bytes(b);
                (self.prefix_bytes(a).0 | y.0, y.1)
            }
            Cat(a, b) => {
                let x = self.prefix_bytes(a);
                if x.1 && (self.node(a).min > 0 || matches!(self.node(a).op, Repeat(_, _, _, Possessive(_))|End)) { return x; }
                let y = self.prefix_bytes(b);
                (x.0 | y.0, y.1)
            }
            Repeat(a, q, false, _) => (self.prefix_bytes(a).0, q == b'+'),
            Repeat(a, b'?', true, Possessive(_)) => {
                let x = self.prefix_bytes(a);
                if x.1 { x } else { (u128::MAX, true) }
            }
            Repeat(a, q, true, Greedy|Lazy) if q == b'?' || self.node(a).min > 0 => self.prefix_bytes(a),
            _ => (u128::MAX, true),
        }
    }

    fn auto_possess(&mut self, j: usize, blocked: u128) {
        match self.node(j).op {
            Alt(a, b) => { self.auto_possess(a, blocked); self.auto_possess(b, blocked); }
            Cat(a, b) => {
                if self.node(b).min == 0 { self.auto_possess(a, blocked | self.prefix_bytes(b).0); }
                self.auto_possess(b, blocked);
            }
            Repeat(a, q, false, Greedy) => {
                if let Byte(c) = self.node(a).op {
                    if blocked >> c & 1 == 0 {
                        self.nodes[j].op = Repeat(a, q, false, Possessive(self.cuts.len()));
                        self.cuts.push(vec![]);
                    }
                }
            }
            _ => (),
        }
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
                        let b = if c == b'\\' {
                            let (&b, rest) = p.split_first()?;
                            if b.is_ascii_alphanumeric() { return None; }
                            *p = rest;
                            b
                        } else { c };
                        self.push(Byte(if self.fold { b.to_ascii_lowercase() } else { b }))
                    }
                };
                if let [q @ (b'*'|b'+'|b'?'), tail @ ..] = *p {
                    if matches!(c, b'^'|b'$') { return None; }
                    let mode = if let Some(rest) = tail.strip_prefix(b"+") {
                        *p = rest;
                        if c == b'(' && *q == b'?' {
                            if let (Some(prev), (blocked, true)) = (seq, self.prefix_bytes(x)) { self.auto_possess(prev, blocked); }
                        }
                        self.cuts.push(vec![]);
                        Possessive(self.cuts.len()-1)
                    } else if let Some(rest) = tail.strip_prefix(b"?") {
                        *p = rest;
                        Lazy
                    } else { *p = tail; Greedy };
                    x = self.push(Repeat(x, *q, c == b'(', mode));
                }
                seq = Some(if let Some(a) = seq { self.push(Cat(a, x)) } else { x });
            }
            let x = seq.unwrap_or_else(|| self.push(Empty));
            let n = if let Some(a) = alt { self.push(Alt(a, x)) } else { x };
            let Some(rest) = p.strip_prefix(b"|") else { return Some(n); };
            *p = rest;
            alt = Some(n);
        }
    }

    fn at_end(s: &[u8], i: usize) -> bool { i == s.len() || i+1 == s.len() && s[i] == b'\n' }

    fn byte(&self, s: &[u8], i: usize, b: u8) -> bool {
        s.get(i).is_some_and(|&c| c == b || self.fold && c.to_ascii_lowercase() == b)
    }

    // Try the first greedy path within a linear budget. A definite miss
    // is Some(None). If backtracking could help, leave it to search().
    fn first_path(&self, j: usize, s: &[u8], i: usize, left: &mut usize) -> Option<Option<usize>> {
        *left = left.checked_sub(1)?;
        Some(match self.node(j).op {
            Empty => Some(i),
            Start => (i == 0).then_some(i),
            End => Self::at_end(s, i).then_some(i),
            Dot => s.get(i).filter(|&&c| c != b'\n').map(|_| i+1),
            Byte(b) => self.byte(s, i, b).then_some(i+1),
            Alt(a, b) => match self.first_path(a, s, i, left)? {
                Some(end) => Some(end), None => self.first_path(b, s, i, left)?,
            },
            Cat(a, b) => {
                let Some(k) = self.first_path(a, s, i, left)? else { return Some(None); };
                let end = self.first_path(b, s, k, left)?;
                if end.is_none() && matches!(self.node(a).op, Alt(..)|Cat(..)|Repeat(_, _, _, Greedy|Lazy)) { return None; }
                end
            }
            Repeat(a, q, _, Greedy|Possessive(_)) => {
                let mut at = i;
                loop {
                    match self.first_path(a, s, at, left)? {
                        Some(k) if k != at && q != b'?' => at = k,
                        Some(k) => break Some(k),
                        None => break (q != b'+' || at != i).then_some(at),
                    }
                }
            }
            Repeat(..) => return None,
        })
    }

    fn try_first(&self, s: &[u8], last: usize) -> Option<bool> {
        let root = self.nodes.len()-1;
        let mut first = root;
        while let Cat(a, _) | Repeat(a, b'+', ..) = self.node(first).op { first = a; }
        let mut left = 4*s.len()+self.nodes.len();
        for i in 0..=last {
            if let Byte(b) = self.node(first).op {
                if !self.byte(s, i, b) { continue; }
            }
            if self.first_path(root, s, i, &mut left)?.is_some() { return Some(true); }
        }
        Some(false)
    }

    #[inline(never)]
    pub fn matches(&mut self, s: &[u8]) -> Option<bool> {
        // Leave room for both sentinels above the last message offset.
        if s.len() + b"MESSAGE=".len() > 64 << 10 { return None; }
        let root = self.nodes.last()?;
        let Some(max_start) = s.len().checked_sub(root.min as usize) else { return Some(false); };
        let max_start = if root.anchored { 0 } else { max_start };
        // PCRE2 skips the required-byte check on long anchored subjects.
        // A missing byte must not mask a match-limit error in that case.
        let last = if root.anchored && s.len() >= 5000 {
            0
        } else if let Some(b) = root.required {
            let mut at = rt::memrchr(s, b);
            if self.fold && b.is_ascii_lowercase() { at = at.max(rt::memrchr(s, b.to_ascii_uppercase())); }
            let Some(i) = at else { return Some(false); };
            i.min(max_start)
        } else { max_start };
        match &self.engine {
            Engine::Bits(fast) => if let Some(hit) = fast.scan(s) { return Some(hit); },
            Engine::Literal { prefix, start, end } => {
                let mut n = 0;
                for (i, &c) in s.iter().enumerate() {
                    n = advance(prefix, n, if self.fold { c.to_ascii_lowercase() } else { c });
                    if n == prefix.len() {
                        if !end || Self::at_end(s, i+1) { return Some(true); }
                        n = prefix[n-1].1 as usize;
                    }
                    if *start && i+1 != n { break; }
                }
                return Some(false);
            }
            Engine::Ordered => (),
        }
        // Bound recursive probes independently of the number of input bytes.
        if self.nodes.len() <= 256 {
            if let Some(hit) = self.try_first(s, last) { return Some(hit); }
        }
        self.search(s, last)
    }

    // Work backwards, visiting each node twice per byte. First combine
    // matches, then pass continuations down for the preceding byte.
    fn search(&mut self, s: &[u8], last: usize) -> Option<bool> {
        fn child(v: &mut [Node], i: usize) -> &mut Node { &mut v[i] }
        let v = &mut self.nodes;
        let root = v.len()-1;
        for cut in &mut self.cuts { cut.resize(s.len()+1, MISS); }
        let mut result = Some(false);
        for i in (0..=s.len()).rev() {
            let pos = i as u16;
            let c = s.get(i).copied().unwrap_or(0);
            let c = if self.fold { c.to_ascii_lowercase() } else { c };
            for j in 0..v.len() {
                let hit = |k: usize| v[k].hit;
                v[j].hit = match v[j].op {
                    Empty => EMPTY,
                    Start if i == 0 => EMPTY,
                    End if Self::at_end(s, i) => EMPTY,
                    Dot if i < s.len() && c != b'\n' => v[j].next,
                    Byte(b) if i < s.len() && b == c => v[j].next,
                    Alt(a, b) => hit(a).or(hit(b)),
                    Cat(a, b) => hit(a).then(hit(b)),
                    Repeat(a, q, _, Possessive(k)) => {
                        let x = hit(a);
                        if x.empty == 0 && (x.end == EXHAUSTED || x.end == MISS && x.work > WORK) { Hit::end(EXHAUSTED) }
                        else if x.empty != 0 || x.end == MISS && q != b'+' { Hit { work: x.work, ..EMPTY } }
                        else if x.end == MISS { x }
                        else { Hit::end(self.cuts[k][x.end as usize]) }
                    }
                    Repeat(a, b'+', ..) => hit(a),
                    Repeat(a, _, _, mode) => hit(a).optional(mode == Lazy),
                    _ => NO,
                };
            }
            let hit = v[root].hit;
            // Let PCRE2 decide when its match limit can affect the result.
            if hit.empty != 0 || hit.end < EXHAUSTED { result = Some(true); }
            else if i <= last && (hit.work > WORK || hit.end == EXHAUSTED) { result = None; }
            v[root].next = Hit::end(pos);
            for j in (0..v.len()).rev() {
                let next = v[j].next;
                match v[j].op {
                    Alt(a, b) => { child(v, a).next = next; child(v, b).next = next; }
                    Cat(a, b) => { child(v, a).next = child(v, b).hit.then(next); child(v, b).next = next; }
                    // Commit to the first match of the body. Later positions
                    // already know where repeating it will stop.
                    Repeat(a, q, _, Possessive(k)) => {
                        let hit = v[j].hit;
                        let body = child(v, a);
                        body.next = Hit::end(pos);
                        let stop = hit.end != EXHAUSTED && (body.hit.end == MISS || hit.empty != 0);
                        self.cuts[k][i] = if q == b'?' || stop { next.end } else { hit.end };
                    }
                    Repeat(a, q, _, mode) => {
                        let body = child(v, a);
                        body.next = if q == b'?' { next } else { body.hit.optional(mode == Lazy).then(next) };
                    }
                    _ => (),
                }
            }
        }
        result
    }
}
