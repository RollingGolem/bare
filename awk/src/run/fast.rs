// If a single rule leaves the record alone, the input buffer can supply fields directly.
// Only the final record of a block has to survive for END and ENDFILE.
use super::*;
use Expr::{Assign, Binary, Const, Elem, Field, Indirect, Step, Test, Var};

#[derive(Clone, Copy)]
enum Col { Nth(usize), Last, Nr, Fnr, Nf }
enum Filter<'a> {
    All, Nonempty, Regex(Col, usize, bool), Compare(Col, Op, &'a Value), First(Id, Col),
    Lines(Id, f64, f64), Not(Box<Self>), And(Box<Self>, Box<Self>), Or(Box<Self>, Box<Self>),
}
enum Action<'a> { Count, Print(Option<&'a Format>, Vec<Col>), Add(Id, Option<Col>, Option<Col>) }

fn field(e: &Expr) -> Option<Col> {
    match e { Field(n) => Some(Col::Nth(*n)), Indirect(x) if matches!(**x, Var(NF)) => Some(Col::Last), _ => None }
}
fn column(e: &Expr) -> Option<Col> {
    match e { Var(NR) => Some(Col::Nr), Var(FNR) => Some(Col::Fnr), Var(NF) => Some(Col::Nf), _ => field(e) }
}
impl<'a> Filter<'a> {
    fn from(e: &'a Expr, vars: &[Value]) -> Option<Self> {
        use Filter::*;
        Some(match e {
            Const(v) if v.truth() => All,
            Var(NF) => Nonempty,
            Expr::Not(e) => if let Step(x, 1., true) = &**e {
                let Elem(id, k) = &**x else { return None; };
                if matches!(vars[*id], Null) { return None; }
                First(*id, field(k)?)
            } else { Not(Box::new(Self::from(e, vars)?)) },
            Expr::Regex(i, _) => Regex(Col::Nth(0), *i, false),
            Test(e, i, neg) => Regex(field(e)?, *i, *neg),
            Binary(op @ (Op::And | Op::Or), x, y) => {
                let (a, b) = (Self::from(x, vars)?, Self::from(y, vars)?);
                match (op, a, b) {
                    (Op::Or, a, b) => Or(Box::new(a), Box::new(b)),
                    (_, Lines(i, lo, hi), Lines(j, l, h)) if i == j => Lines(i, lo.max(l), hi.min(h)),
                    (_, a, b) => And(Box::new(a), Box::new(b)),
                }
            }
            Binary(op @ (Op::Eq | Op::Ne | Op::Lt | Op::Gt | Op::Le | Op::Ge), x, y) => {
                let Const(v) = &**y else { return None; };
                if let (Var(i @ (NR | FNR)), Num(n)) = (&**x, v) {
                    if *op != Op::Ne && *n == value::trunc(*n) && n.abs() < (1u64 << 52) as f64 {
                        let lo = match op { Op::Gt => n + 1., Op::Ge | Op::Eq => *n, _ => f64::NEG_INFINITY };
                        let hi = match op { Op::Lt => n - 1., Op::Le | Op::Eq => *n, _ => f64::INFINITY };
                        return Some(Lines(*i, lo, hi));
                    }
                }
                Compare(column(x)?, *op, v)
            }
            _ => return None,
        })
    }
    fn hit(&self, row: &mut Row, vm: &mut Vm) -> bool {
        use Filter::*;
        match *self {
            All => true,
            Lines(i, lo, hi) => { let n = if i == NR { row.nr } else { row.fnr }; lo <= n && n <= hi }
            Nonempty => { row.span(Col::Nth(1), &mut vm.regex); !row.cuts.is_empty() }
            Regex(c, id, neg) => {
                let s = row.bytes(c, &mut vm.regex);
                vm.regex[id].find(s, 0).is_some() ^ neg
            }
            Compare(c, op, v) => compare(op, &row.value(c, &mut vm.regex), v, vm),
            First(i, c) => {
                let key = row.bytes(c, &mut vm.regex);
                let v = vm.array(i).slot(key);
                let n = v.num();
                *v = Num(n + 1.);
                n == 0.
            }
            Not(ref e) => !e.hit(row, vm),
            And(ref a, ref b) => a.hit(row, vm) && b.hit(row, vm),
            Or(ref a, ref b) => a.hit(row, vm) || b.hit(row, vm),
        }
    }
}

type Sites = Option<(Location, Location)>;
fn plan<'a>(rules: &'a [Rule], vars: &[Value]) -> Option<(Filter<'a>, Action<'a>, Sites)> {
    fn unlined(mut s: &Stmt, mut at: Location) -> (&Stmt, Location) {
        while let Stmt::Line(line, body) = s { at = *line; s = body; }
        (s, at)
    }
    if rules.is_empty() { return Some((Filter::All, Action::Count, None)); }
    let [Rule { line, from, to: None, action, .. }] = rules else { return None };
    let (action, at) = unlined(action, *line);
    let (from, action, test, hit) = match (from, action) {
        (None, Stmt::If(e, body, None)) => {
            let (body, site) = unlined(body, at);
            (Some(e), body, at, site)
        }
        _ => (from.as_ref(), action, *line, at),
    };
    let pred = match from {
        None => Filter::All,
        Some(Const(v)) if !v.truth() => return Some((Filter::All, Action::Count, Some((test, test)))),
        Some(e) => Filter::from(e, vars)?,
    };
    let verb = match action {
        Stmt::Print(fmt, cols) => Action::Print(fmt.as_ref(), cols.iter().map(column).collect::<Option<_>>()?),
        Stmt::Eval(e) => {
            let (lhs, amount) = match e {
                Assign(Op::Add, l, r, _) => (&**l, Some(field(r)?)),
                Step(l, 1., _) => (&**l, None),
                _ => return None,
            };
            match lhs {
                Var(id) if *id >= BUILTINS.len() => Action::Add(*id, None, amount),
                Elem(id, k) if !matches!(vars[*id], Null) => Action::Add(*id, Some(field(k)?), amount),
                _ => return None,
            }
        }
        _ => return None,
    };
    Some((pred, verb, Some((test, hit))))
}

struct Row<'a, 'b> {
    block: &'a Text, start: usize, end: usize, fs: Sep, utf8: bool, nr: f64, fnr: f64,
    at: usize, nf: Option<usize>, cuts: &'b mut Vec<(usize, usize)>,
}
impl<'a> Row<'a, '_> {
    fn span(&mut self, col: Col, re: &mut [Regex]) -> (usize, usize) {
        let s = &self.block[self.start..self.end];
        let n = match col {
            Col::Nth(0) => return (0, s.len()),
            Col::Nth(n) => n,
            Col::Last => return self.fs.last(s, self.utf8, re),
            _ => unreachable!(),
        };
        while self.cuts.len() < n {
            let Some(pair) = self.fs.cut(s, &mut self.at, false, self.utf8, re) else { break; };
            self.cuts.push(pair);
        }
        self.cuts.get(n - 1).copied().unwrap_or((0, 0))
    }
    fn bytes(&mut self, col: Col, re: &mut [Regex]) -> &'a [u8] {
        let (a, b) = self.span(col, re);
        &self.block[self.start + a..self.start + b]
    }
    fn value(&mut self, col: Col, re: &mut [Regex]) -> Value {
        match col {
            Col::Nr => Num(self.nr), Col::Fnr => Num(self.fnr),
            Col::Nf => Value::int(*self.nf.get_or_insert_with(|| self.cuts.len() +
                self.fs.count(&self.block[self.start..self.end], self.at, false, self.utf8, re))),
            _ => {
                let (a, b) = self.span(col, re);
                Input(self.block.part(self.start + a, self.start + b))
            }
        }
    }
}

impl Vm {
    pub(super) fn fast(&mut self, rules: &[Rule]) -> bool {
        let Some(rs) = self.rs else { return false; };
        let Some((pred, action, sites)) = plan(rules, &self.vars) else { return false; };
        let copy = !self.tty && matches!(pred, Filter::All) && self.vars[ORS].raw() == [rs] &&
            matches!(&action, Action::Print(None, cols) if matches!(cols.as_slice(), [] | [Col::Nth(0)]));
        let (mut nr, mut fnr) = (self.vars[NR].num(), self.vars[FNR].num());
        let mut cuts = Vec::new();
        loop {
            let (block, term) = match self.input.as_mut().unwrap().next(Some(rs), true) {
                Ok(Some(pair)) => pair,
                Ok(None) => break,
                Err(e) => self.read_error(e),
            };
            let mut matched = copy;
            let mut start = 0;
            let count = || (rt::count(&block, rs) + 1) as f64;
            let skip = if copy || matches!(action, Action::Count) { Some(count()) }
                else if let Filter::Lines(id, lo, hi) = pred {
                    let n = if id == NR { nr } else { fnr };
                    if n >= hi { Some(count()) }
                    else if n + 1. < lo { Some(count()).filter(|&k| n + k < lo) }
                    else { None }
                } else { None };
            if let Some(n) = skip {
                if copy {
                    self.out.extend_from_slice(&block);
                    self.out.push(rs);
                    if self.out.len() >= 64 << 10 { self.flush(); }
                }
                nr += n;
                fnr += n;
                start = rt::memrchr(&block, rs).map_or(0, |i| i + 1);
            } else {
                loop {
                    let end = rt::memchr(&block[start..], rs).map_or(block.len(), |i| start + i);
                    nr += 1.;
                    fnr += 1.;
                    cuts.clear();
                    let mut row = Row { block: &block, start, end, fs: self.fs, utf8: self.utf8, nr, fnr, at: 0, nf: None, cuts: &mut cuts };
                    matched = matches!(pred, Filter::All) || pred.hit(&mut row, self);
                    if matched {
                        match &action {
                            Action::Print(Some(fmt), cols) => {
                                for &c in cols { self.args.push(row.value(c, &mut self.regex)); }
                                fmt.write(&self.args, self.conv, self.utf8, &mut self.out);
                                self.args.clear();
                                if self.out.len() >= 64 << 10 || self.tty { self.flush(); }
                            }
                            Action::Print(None, cols) => {
                                if cols.is_empty() { self.out.extend_from_slice(&block[start..end]); }
                                for (j, &c) in cols.iter().enumerate() {
                                    if j != 0 { self.vars[OFS].write(self.conv, &mut self.out); }
                                    match c {
                                        Col::Nth(_) | Col::Last => self.out.extend_from_slice(row.bytes(c, &mut self.regex)),
                                        _ => row.value(c, &mut self.regex).write(self.ofmt, &mut self.out),
                                    }
                                }
                                self.vars[ORS].write(self.conv, &mut self.out);
                                if self.out.len() >= 64 << 10 || self.tty { self.flush(); }
                            }
                            Action::Add(id, key, amount) => {
                                let y = amount.map_or(1., |c| value::number(row.bytes(c, &mut self.regex)).0);
                                let x = if let Some(k) = key {
                                    let s = row.bytes(*k, &mut self.regex);
                                    self.array(*id).slot(s)
                                } else { &mut self.vars[*id] };
                                let n = x.num();
                                *x = Num(if n.is_nan() { n } else { n + y });
                            }
                            Action::Count => unreachable!(),
                        }
                    }
                    if end == block.len() { break; }
                    start = end + 1;
                }
            }
            if let Some((test, hit)) = sites { self.started = true; self.at = if matched { hit } else { test }; }
            self.vars[NR] = Num(nr);
            self.vars[FNR] = Num(fnr);
            self.vars[RT] = Str(term);
            self.record.set(Input(block.part(start, block.len())), self.fs, false, self.conv);
        }
        true
    }
}
