// Byte patterns only. Groups have no observable captures in a journal filter.
use super::*;

pub(super) struct Grep {
    fold: bool, explicit_possessive: bool,
    engine: Engine,
    nodes: Vec<Node>,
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

// A possessive body commits even when its continuation fails. Carry
// that failure as a success until we leave the corresponding repeat.
#[derive(Clone, Copy, PartialEq)]
enum Outcome { Miss, Found, Cut(u16) }
use Outcome::*;

// Reserve the initial match frames from PCRE2's 10 million visit limit.
const WORK: u32 = 10_000_000 - 2;

// Empty paths try the continuation first. Track work up to the first
// empty match as well as the cost of trying every empty path.
#[derive(Clone, Copy)]
struct Hit { empty: u32, outcome: Outcome, prior: u32, work: u32 }
const NO: Hit = Hit { empty: 0, outcome: Miss, prior: 0, work: 0 };
const EMPTY: Hit = Hit { empty: 1, ..NO };
impl Hit {
    fn first_work(self) -> u32 { if self.empty == 0 { self.work } else { self.prior } }
    #[inline(always)]
    fn or(self, b: Hit) -> Hit {
        if self.outcome != Miss { return self; }
        Hit { empty: self.empty.saturating_add(b.empty), outcome: b.outcome,
            prior: if self.empty == 0 { self.work.saturating_add(b.prior) } else { self.prior },
            work: self.work.saturating_add(b.work) }
    }
    #[inline(always)]
    fn then(self, b: Hit) -> Hit {
        if self.empty == 0 { return self; }
        if b.outcome != Miss { return b.visit(self.prior); }
        Hit { empty: self.empty.saturating_mul(b.empty), outcome: self.outcome,
            prior: self.prior.saturating_add(b.prior), work: self.work.saturating_add(b.work.saturating_mul(self.empty)) }
    }
    fn visit(mut self, n: u32) -> Hit {
        self.prior = self.prior.saturating_add(n);
        self.work = self.work.saturating_add(n);
        self
    }
    fn optional(self, lazy: bool) -> Hit { if lazy { EMPTY.or(self) } else { self.or(EMPTY) } }
}

// Optional bytes skip ahead. A nullable group records whether its last
// branch allows automatic possessification. A required byte stops the scan.
#[derive(Clone, Copy, PartialEq)]
enum Prefix { Skip, Group(bool), Stop }
use Prefix::*;

#[derive(Clone, Copy, PartialEq)]
enum Mode { Greedy, Lazy, Possessive }
use Mode::*;

#[derive(Clone, Copy)]
enum Op {
    Empty, Start, End, Dot, Byte(u8),
    Alt(usize, usize), Cat(usize, usize),
    Repeat(usize, u8, bool, Mode), // body, quantifier, parenthesized, order
}
use Op::*;
struct Node {
    op: Op, hit: Hit, next: Hit,
    min: u16, consumes: bool, anchored: bool, groups: u8,
    // PCRE2 uses distinct checks for a fixed first byte, a set of
    // possible starts and a mandatory byte later in the pattern.
    starts: u128, first: Option<u8>, required: Option<u8>, after_first: bool,
    has_repeat: bool, after_repeat: bool,
}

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
        let mut visits = re.nodes.len();
        let mut count = 0;
        let mut dots = 0;
        for n in &re.nodes {
            visits += n.groups as usize;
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
        let allowance = WORK.ilog2() - (usize::BITS - visits.leading_zeros());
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
        let mut left = self.budget.checked_sub(usize::BITS - (s.len()+1).leading_zeros())?;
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
        let mut re = Self { fold, explicit_possessive: false, engine: Engine::Ordered,
            nodes: Vec::with_capacity(2*body.len()+1) };
        let root = re.expr(&mut body, 0)?;
        if !body.is_empty() { return None; }
        if re.node(root).has_repeat { re.auto_possess(root, 0, false); }
        if !re.explicit_possessive {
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
        let mut n = Node { op, hit: NO, next: NO, min: 0, consumes: false, anchored: false, groups: 0,
            starts: 0, first: None, required: None, after_first: false, has_repeat: false, after_repeat: false };
        match op {
            Start => n.anchored = true,
            End => n.starts = u128::MAX,
            Empty => (),
            Byte(b) => {
                n.min = 1;
                n.consumes = true;
                n.starts = 1 << b;
                n.first = Some(b);
                n.required = Some(b);
            }
            Dot => { n.min = 1; n.consumes = true; n.starts = u128::MAX; }
            Cat(a, b) => {
                let (a, b) = (self.node(a), self.node(b));
                n.min = a.min + b.min;
                n.consumes = a.consumes || b.consumes;
                n.anchored = a.anchored;
                n.starts = a.starts | if a.min == 0 { b.starts } else { 0 };
                n.first = if a.consumes { a.first } else { b.first };
                n.required = b.required.or(a.required);
                n.after_first = if b.required.is_some() { a.min > 0 || b.after_first } else { a.after_first };
                n.has_repeat = a.has_repeat || b.has_repeat;
                n.after_repeat = if b.required.is_some() { a.has_repeat || b.after_repeat } else { a.after_repeat };
            }
            Alt(a, b) => {
                let (a, b) = (self.node(a), self.node(b));
                n.min = a.min.min(b.min);
                n.consumes = a.consumes || b.consumes;
                n.anchored = a.anchored && b.anchored;
                n.starts = a.starts | b.starts;
                if a.first == b.first { n.first = a.first; }
                if a.required == b.required { n.required = a.required; }
                n.after_first = a.after_first && b.after_first;
                n.has_repeat = a.has_repeat || b.has_repeat;
                n.after_repeat = a.after_repeat || b.after_repeat;
            }
            Repeat(a, q, ..) => {
                let a = self.node(a);
                n.consumes = a.consumes;
                n.starts = a.starts;
                n.has_repeat = true;
                if q == b'+' {
                    n.min = a.min;
                    n.anchored = a.anchored;
                    n.first = a.first;
                    n.required = a.required;
                    n.after_first = a.after_first;
                    n.after_repeat = a.after_repeat;
                }
            }
        }
        self.nodes.push(n);
        self.nodes.len()-1
    }

    // PCRE2 can commit a preceding greedy byte before (group)?+ even
    // when the group is skipped. Track the candidates through nesting.
    fn prefix_bytes(&self, j: usize) -> (u128, Prefix) {
        let lf = 1 << b'\n';
        let n = self.node(j);
        let (bytes, state) = match n.op {
            Empty => (0, Skip),
            Byte(b) => (1 << b, Stop),
            Dot => (!lf, Stop),
            End => (lf, Stop),
            Alt(a, b) => {
                let x = self.prefix_bytes(a);
                let y = self.prefix_bytes(b);
                let check = if x.1 == Group(false) { x.1 }
                    else if x.1 != Stop && y.1 == Stop { Group(true) }
                    else { y.1 };
                (x.0 | y.0, check)
            }
            Cat(a, b) => {
                let x = self.prefix_bytes(a);
                if x.1 == Stop { return x; }
                let y = self.prefix_bytes(b);
                (x.0 | y.0, if y.1 == Skip { x.1 } else { y.1 })
            }
            Repeat(a, q, false, _) => (self.prefix_bytes(a).0, if q == b'+' { Stop } else { Skip }),
            Repeat(a, b'?', true, Possessive) => {
                let x = self.prefix_bytes(a);
                (if matches!(x.1, Stop|Group(true)) { x.0 } else { u128::MAX }, Stop)
            }
            Repeat(a, q, true, Greedy|Lazy) if q == b'?' || self.node(a).min > 0 => {
                let x = self.prefix_bytes(a);
                if q == b'+' { x } else { (x.0, Group(matches!(x.1, Stop|Group(true)))) }
            }
            _ => (u128::MAX, Stop),
        };
        (bytes, if n.groups > 0 && state == Skip { Group(false) } else { state })
    }

    fn auto_possess(&mut self, j: usize, blocked: u128, lazy: bool) {
        // Lazy bytes need a required successor before the group closes.
        let n = self.node(j);
        let lazy = lazy && n.groups == 0;
        match n.op {
            Alt(a, b) => { self.auto_possess(a, blocked, lazy); self.auto_possess(b, blocked, lazy); }
            Cat(a, b) => {
                let (bytes, state) = self.prefix_bytes(b);
                let right = self.node(b);
                let required = matches!(right.op, End) || right.starts & !bytes == 0 && match state {
                    Stop => right.min != 0,
                    Skip|Group(true) => lazy,
                    Group(false) => false,
                };
                self.auto_possess(a, if state == Stop { bytes } else { bytes | blocked }, required);
                self.auto_possess(b, blocked, lazy);
            }
            Repeat(a, q, true, mode) => {
                let following = match (mode, q) {
                    (Possessive, b'?') => 0,
                    (Possessive, _) | (_, b'?') => blocked,
                    _ => u128::MAX,
                };
                self.auto_possess(a, following, false);
            }
            Repeat(a, q, false, mode) if mode == Greedy || mode == Lazy && lazy => {
                if let Byte(c) = self.node(a).op {
                    if blocked >> c & 1 == 0 {
                        self.nodes[j].op = Repeat(a, q, false, Possessive);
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
                        self.nodes[n].groups += 1;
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
                        self.explicit_possessive = true;
                        Possessive
                    } else {
                        *p = tail.strip_prefix(b"?").unwrap_or(tail);
                        // Giving back a non-newline byte can never satisfy $.
                        if c != b'(' && p.starts_with(b"$") && !matches!(self.node(x).op, Byte(b'\n')) {
                            Possessive
                        } else if p.len() != tail.len() { Lazy } else { Greedy }
                    };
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
        let node = self.node(j);
        *left = left.checked_sub(1 + node.groups as usize)?;
        Some(match node.op {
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
            Repeat(a, q, _, Greedy|Possessive) => {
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
        let first = self.node(root).first;
        let mut left = 4*s.len()+self.nodes.len();
        for i in 0..=last {
            if let Some(b) = first {
                if !self.byte(s, i, b) { continue; }
            }
            if self.first_path(root, s, i, &mut left)?.is_some() { return Some(true); }
        }
        Some(false)
    }

    #[inline(never)]
    pub fn matches(&mut self, s: &[u8]) -> Option<bool> {
        if s.len() + b"MESSAGE=".len() > 64 << 10 { return None; }
        let root = self.nodes.last()?;
        let Some(max_start) = s.len().checked_sub(root.min as usize) else { return Some(false); };
        let max_start = if root.anchored { 0 } else { max_start };
        // Anchored PCRE2 searches check only required bytes following a
        // quantifier, and only on short inputs. Preserve match-limit errors.
        let last = if root.anchored && (!root.after_repeat || s.len() >= 5000) {
            0
        } else if let Some(b) = root.required {
            let mut at = rt::memrchr(s, b);
            if self.fold && b.is_ascii_lowercase() { at = at.max(rt::memrchr(s, b.to_ascii_uppercase())); }
            // With a fixed first byte, PCRE2 looks for a later required byte after it.
            let skip = usize::from(root.first.is_some() && root.after_first);
            let Some(i) = at.and_then(|i| i.checked_sub(skip)) else { return Some(false); };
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
        let root = self.nodes.len()-1;
        let n = self.node(root);
        let starts = if n.min == 0 { u128::MAX } else { n.first.map_or(n.starts, |b| 1 << b) };
        let v = &mut self.nodes;
        let mut result = Some(false);
        for i in (0..=s.len()).rev() {
            let c = s.get(i).copied().unwrap_or(0);
            let c = if self.fold { c.to_ascii_lowercase() } else { c };
            for j in 0..v.len() {
                let hit = |k: usize| v[k].hit;
                let h = match v[j].op {
                    Empty => EMPTY,
                    Start if i == 0 => EMPTY,
                    End if Self::at_end(s, i) => EMPTY,
                    Dot if i < s.len() && c != b'\n' => v[j].next,
                    Byte(b) if i < s.len() && b == c => v[j].next,
                    Alt(a, b) => hit(a).or(hit(b).visit(1)),
                    Cat(a, b) => hit(a).then(hit(b)),
                    Repeat(a, q, group, Possessive) => {
                        // PCRE2 charges two extra visits for (group)?+.
                        let x = hit(a);
                        if x.empty != 0 || x.outcome == Miss && q != b'+' { EMPTY.visit(x.first_work()) }
                        else if x.outcome == Cut(j as u16) { Hit { outcome: Miss, ..x } }
                        else { x }
                    }.visit(if group && q == b'?' { 2 } else { 0 }),
                    Repeat(a, b'+', group, mode) => {
                        let mut h = hit(a);
                        // Stopping after the mandatory byte of + is free.
                        // Only discount it if no longer match succeeded.
                        if !group && mode == Greedy && v[j].hit.outcome == Miss { h.work = h.work.saturating_sub(1); }
                        h
                    }
                    Repeat(a, _, group, mode) => hit(a).optional(mode == Lazy).visit((group || mode == Lazy) as u32),
                    _ => NO,
                };
                // A capture costs a visit even when its body is empty.
                v[j].hit = h.visit(v[j].groups as u32);
            }
            let hit = v[root].hit;
            // Let PCRE2 decide when its match limit can affect the result.
            if i <= last && hit.first_work() > WORK &&
                (starts == u128::MAX || c.is_ascii() && starts >> c & 1 != 0) { result = None; }
            else if hit.empty != 0 || hit.outcome == Found { result = Some(true); }
            v[root].next = Hit { outcome: Found, ..NO };
            for j in (0..v.len()).rev() {
                let next = v[j].next;
                match v[j].op {
                    Alt(a, b) => { child(v, a).next = next; child(v, b).next = next; }
                    Cat(a, b) => { child(v, a).next = child(v, b).hit.then(next); child(v, b).next = next; }
                    Repeat(a, q, _, Possessive) => {
                        let body = child(v, a);
                        let h = body.hit;
                        body.next = if q == b'?' { next }
                            else if h.outcome == Miss || h.empty != 0 { next.visit(h.first_work()) }
                            else { h };
                        if body.next.outcome == Miss { body.next.outcome = Cut(j as u16); }
                    }
                    Repeat(a, q, group, mode) => {
                        let body = child(v, a);
                        body.next = if q == b'?' { next.visit((!group) as u32) }
                            else if !group && mode == Greedy { body.hit.or(next.visit(1)) }
                            else { body.hit.optional(mode == Lazy).then(next).visit(1) };
                    }
                    _ => (),
                }
            }
        }
        result
    }
}
