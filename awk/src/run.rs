use super::*;
mod fast;
use array::Array;
use bare::{locale, pattern::{char_count, char_offset}, rt, sys, time};
use input::{Fields, Reader, Record};
use value::{Text, Value::*};

struct Vm<'a> {
    functions: &'a [Function],
    names: Vec<B>, vars: Vec<Value>, arrays: Vec<Option<Box<Array>>>, regex: Vec<Regex>, folded: Vec<Regex>, icase: bool, utf8: bool,
    files: alloc::vec::IntoIter<File>, arg: usize, opened: bool, stdin_used: bool, input: Option<Reader>,
    record: Record, fs: Sep, rs: Option<u8>, conv: Spec, ofmt: Spec,
    out: Vec<u8>, args: Vec<Value>, tty: bool, started: bool, at: Location, invalid: bool, status: i32,
}

pub fn run(p: Program) -> i32 {
    let mut vm = Vm {
        functions: &p.functions,
        vars: vec![Unset; p.names.len()], arrays: (0..p.names.len()).map(|_| None).collect(), names: p.names,
        regex: p.regex, folded: p.folded, icase: false, utf8: p.utf8, files: p.files.into_iter(), arg: 0, opened: false, stdin_used: false, input: None,
        record: Record::new(p.utf8), fs: Sep::White, rs: Some(b'\n'), conv: Spec::default(), ofmt: Spec::default(),
        out: vec![], args: vec![], tty: unsafe { sys::isatty(1) != 0 }, started: false, at: INLINE, invalid: false, status: 0,
    };
    for i in [NR, FNR, NF, ARGIND, RSTART, RLENGTH, IGNORECASE] { vm.vars[i] = Num(0.0); }
    for (i, s) in [(FS, b" ".as_slice()), (OFS, b" "), (RS, b"\n"), (ORS, b"\n"), (SUBSEP, b"\x1c"),
        (OFMT, b"%.6g"), (CONVFMT, b"%.6g"), (FILENAME, b""), (RT, b""), (ERRNO, b"")] {
        vm.vars[i] = Value::literal(s);
    }
    vm.vars[ARGC] = Value::int(p.argv.len());
    for i in p.arrays {
        let mut a = Array::default();
        if i == ARGV {
            a = Array::sequence(0, p.argv.iter().map(|s| Value::input(s)));
        } else if i == ENVIRON {
            *a.slot(b"AWKPATH") = Value::literal(AWKPATH);
            *a.slot(b"AWKLIBPATH") = Value::literal(b"/usr/lib64/gawk");
            unsafe {
                let mut env = rt::ENVP;
                while !(*env).is_null() {
                    let s = core::slice::from_raw_parts(*env, sys::strlen(*env));
                    if let Some(k) = rt::memchr(s, b'=') {
                        if !matches!(s, b"AWKPATH=" | b"AWKLIBPATH=") { *a.slot(&s[..k]) = Value::input(&s[k + 1..]); }
                    }
                    env = env.add(1);
                }
            }
        }
        vm.arrays[i] = Some(Box::new(a));
    }
    for Assignment(id, value, cfg) in p.init { vm.set(id, value, cfg); }
    vm.execute(p.code);
    vm.flush();
    vm.status
}

enum Place { Var(Id), Field(usize), Item(Id, Value) }

impl Stmt {
    fn unlined(&self, mut at: Location) -> (&Stmt, Location) {
        let mut s = self;
        while let Stmt::Line(line, body) = s { at = *line; s = body; }
        (s, at)
    }
}

impl Vm<'_> {
    fn flush(&mut self) {
        if !self.out.is_empty() {
            if let Err(e) = sys::write_all(1, &self.out) {
                cli::say(&[b"warning: error writing standard output: ", &sys::strerr(e)]);
                cli::exit(1);
            }
            self.out.clear();
        }
    }
    #[cold]
    fn report(&mut self, fatal: bool, message: &[&[u8]]) {
        let mut b = Vec::from(cli::base(cli::name()));
        b.extend_from_slice(b": ");
        if self.started {
            b.extend_from_slice(self.at.file);
            b.push(b':');
            output::decimal(self.at.line as u64, &mut b);
            b.extend_from_slice(b": ");
        }
        if self.vars[FNR].num() != 0. {
            b.extend_from_slice(b"(FILENAME=");
            self.vars[FILENAME].write(self.conv, &mut b);
            b.extend_from_slice(b" FNR=");
            self.vars[FNR].write(self.conv, &mut b);
            b.extend_from_slice(b") ");
        }
        b.extend_from_slice(if fatal { b"fatal: " } else { b"warning: " });
        for s in message { b.extend_from_slice(s); }
        b.push(b'\n');
        let _ = sys::write_all(2, &b);
    }
    #[cold]
    fn fatal(&mut self, message: &[&[u8]]) -> ! { self.report(true, message); self.flush(); cli::exit(2) }

    fn check_text(&mut self, s: &[u8]) {
        if self.utf8 && !self.invalid && !s.is_ascii() && core::str::from_utf8(s).is_err() {
            self.invalid = true;
            self.report(false, &[b"Invalid multibyte data detected. There may be a mismatch between your data and your locale"]);
        }
    }

    fn open(&mut self, before: &[Stmt]) -> Option<Flow> {
        self.input = None;
        loop {
            let path = match self.files.next() {
                Some(file) => {
                    self.arg += 1;
                    match file {
                        File::Read(b"") => continue,
                        File::Read(s) => { self.vars[ARGIND] = Value::int(self.arg); self.vars[FNR] = Num(0.); s }
                        File::Set(Assignment(id, v, cfg)) => {
                            self.vars[ARGIND] = Value::int(self.arg);
                            self.set(id, v, cfg);
                            continue;
                        }
                    }
                }
                None if self.opened => return None,
                None => b"-",
            };
            self.opened = true;
            self.vars[FILENAME] = Value::input(path);
            let stdin = matches!(path, b"-" | b"/dev/stdin");
            let fd = if stdin { 0 }
                else { unsafe { sys::open(sys::cstr(path).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC, 0) } };
            let error = if fd < 0 { Some(sys::errno()) }
                else if sys::do_fstat(fd).is_some_and(|s| s.mode & sys::S_IFMT == sys::S_IFDIR) { Some(21) }
                else { None };
            self.vars[ERRNO] = error.map_or_else(|| Value::literal(b""), |e| Value::string(sys::strerr(e)));
            if !before.is_empty() {
                self.record.set(Value::literal(b""), self.fs, self.rs.is_none(), self.conv);
                self.started = true;
            }
            let flow = self.block(before);
            if flow == Flow::Exit { return Some(flow); }
            if let Some(e) = error {
                if fd > 0 { unsafe { sys::close(fd); } }
                if flow == Flow::NextFile { continue; }
                if e != 21 { self.fatal(&[b"cannot open file \x60", path, b"' for reading: ", &sys::strerr(e)]); }
                self.report(false, &[b"command line argument \x60", path, b"' is a directory: skipped"]);
                continue;
            }
            self.input = Some(Reader::new(fd, stdin && self.stdin_used));
            self.stdin_used |= stdin;
            return Some(flow);
        }
    }

    #[cold]
    fn read_error(&mut self, e: i32) -> ! {
        let name = self.vars[FILENAME].clone();
        self.fatal(&[b"error reading input file \x60", &name.bytes(self.conv), b"': ", &sys::strerr(e)])
    }
    fn read(&mut self, target: Option<Id>) -> bool {
        let Some(reader) = self.input.as_mut() else { return false; };
        let (line, rt) = match reader.next(self.rs, false) {
            Ok(Some(pair)) => pair,
            Ok(None) => return false,
            Err(e) => self.read_error(e),
        };
        self.vars[RT] = Str(rt);
        self.vars[NR] = Num(self.vars[NR].num() + 1.);
        self.vars[FNR] = Num(self.vars[FNR].num() + 1.);
        if let Some(i) = target { self.scalar(i, Input(line)); }
        else { self.record.set(Input(line), self.fs, self.rs.is_none(), self.conv); }
        true
    }
    fn execute(&mut self, mut code: Code) {
        self.started = !code.begin.is_empty();
        if self.block(&code.begin) != Flow::Exit && !(code.rules.is_empty() && code.before.is_empty() && code.after.is_empty() && code.end.is_empty()) {
            loop {
                let mut flow = if self.input.is_some() { Flow::Run }
                    else if let Some(f) = self.open(&code.before) { f } else { break };
                if flow == Flow::Run && self.fast(&code.rules) { flow = Flow::NextFile; }
                while matches!(flow, Flow::Run | Flow::Next) && self.read(None) {
                    self.started |= !code.rules.is_empty();
                    flow = self.rules(&mut code.rules);
                }
                // ENDFILE restores the previous source name, retaining its last line number.
                let file = self.at.file;
                self.started |= !code.after.is_empty();
                if flow == Flow::Exit || self.block(&code.after) == Flow::Exit { break; }
                self.at.file = file;
                self.input = None;
            }
        }
        self.started = true;
        self.block(&code.end);
    }
    fn rules(&mut self, rules: &mut [Rule]) -> Flow {
        for r in rules {
            self.at = r.line;
            if !r.active && r.from.as_ref().is_some_and(|x| !self.eval(x).truth()) { continue; }
            if let Some(stop) = &r.to { r.active = !self.eval(stop).truth(); }
            let flow = self.stmt(&r.action);
            if flow != Flow::Run { return flow; }
        }
        Flow::Run
    }
    fn block(&mut self, stmts: &[Stmt]) -> Flow {
        for stmt in stmts {
            let flow = self.stmt(stmt);
            if flow != Flow::Run { return flow; }
        }
        Flow::Run
    }
    fn stmt(&mut self, stmt: &Stmt) -> Flow {
        match stmt {
            Stmt::Line(n, s) => { self.at = *n; return self.stmt(s); }
            Stmt::Block(b) => return self.block(b),
            Stmt::Eval(Expr::Call(Func::User(i), args)) => return self.invoke(*i, args).0,
            Stmt::Eval(e) => { self.eval(e); }
            Stmt::Append(i, parts) => self.vars[*i] = self.join(parts, Some(*i)),
            Stmt::Print(fmt, args) => self.print(fmt.as_ref(), args),
            Stmt::If(test, yes, no) => {
                if self.eval(test).truth() { return self.stmt(yes); }
                if let Some(no) = no { return self.stmt(no); }
            }
            Stmt::Loop(init, cond, step, body, post) => {
                if let Some(i) = init { self.eval(i); }
                let mut first = *post;
                while first || cond.as_ref().is_none_or(|e| self.eval(e).truth()) {
                    first = false;
                    match self.stmt(body) {
                        Flow::Break => break, Flow::Run | Flow::Continue => (), other => return other,
                    }
                    if let Some(s) = step { self.eval(s); }
                }
            }
            Stmt::Each(key, id, body) => {
                for k in self.array(*id).keys() {
                    self.scalar(*key, k);
                    match self.stmt(body) {
                        Flow::Break => break, Flow::Run | Flow::Continue => (), other => return other,
                    }
                }
            }
            Stmt::Delete(id, key) => {
                if let Some(k) = key {
                    let v = self.eval(k);
                    let k = v.bytes(self.conv);
                    self.array(*id).remove(&k);
                } else { *self.array(*id) = Array::default(); }
            }
            Stmt::Jump(flow) => return *flow,
            Stmt::Exit(code) => {
                if let Some(e) = code { self.status = value::signed(self.eval(e).num()) as i32; }
                return Flow::Exit;
            }
            Stmt::Return(e) => {
                let v = e.as_ref().map_or(Null, |e| self.eval(e));
                self.args.push(v);
                return Flow::Return;
            }
        }
        Flow::Run
    }
    fn print(&mut self, fmt: Option<&Format>, args: &[Expr]) {
        let start = self.args.len();
        let mut fresh = vec![];
        for e in args {
            let v = if let Expr::Elem(i, k) = e {
                let key = self.eval(k);
                let v = self.element(*i, &key).clone();
                if matches!(v, Fresh) { fresh.push((*i, key)); }
                v
            } else { self.eval(e) };
            self.args.push(v);
        }
        // print converts its arguments only after evaluating the entire list.
        for (i, k) in fresh { self.use_item(i, &k); }
        if let Some(fmt) = fmt {
            fmt.write(&self.args[start..], self.conv, self.utf8, &mut self.out);
        } else {
            if args.is_empty() {
                self.rebuild();
                self.record.line.write(self.ofmt, &mut self.out);
            }
            for (i, v) in self.args[start..].iter().enumerate() {
                if i != 0 { self.vars[OFS].write(self.conv, &mut self.out); }
                v.write(self.ofmt, &mut self.out);
            }
            self.vars[ORS].write(self.conv, &mut self.out);
        }
        self.args.truncate(start);
        if self.out.len() >= 64 << 10 || self.tty { self.flush(); }
    }

    fn origin(&self, i: Id) -> Id {
        if let Alias(source) = self.vars[i] { source } else { i }
    }
    fn array(&mut self, i: Id) -> &mut Array {
        let id = self.origin(i);
        if self.arrays[id].is_none() {
            if matches!(self.vars[id], Null) {
                if self.functions.iter().any(|f| f.params.contains(&i)) {
                    self.fatal(&[b"attempt to use scalar parameter \x60", self.names[i], b"' as an array"]);
                }
                self.fatal(&[b"attempt to use scalar \x60", self.names[id], b"' as an array"]);
            }
            self.arrays[id] = Some(Box::default());
        }
        self.arrays[id].as_deref_mut().unwrap()
    }
    fn rebuild(&mut self) {
        if self.record.dirty { self.record.rebuild(&self.vars[OFS].bytes(self.conv), self.conv); }
    }
    fn field(&mut self, n: usize) -> Value {
        if n == 0 { self.rebuild(); return self.record.line.clone(); }
        if matches!(self.record.line, Num(_)) {
            self.record.set(self.record.line.clone(), self.fs, self.rs.is_none(), self.conv);
        }
        self.record.ensure(n, &mut self.regex);
        self.record.fields.get(n - 1).cloned().unwrap_or(Missing)
    }
    fn index(&mut self, expr: &Expr) -> usize {
        let n = value::signed(self.number(expr));
        if n < 0 { self.fatal(&[b"attempt to access field ", n.to_string().as_bytes()]); }
        n as usize
    }
    fn var(&mut self, id: Id) -> Value {
        if id == NF { return Value::int(self.record.count(&mut self.regex)); }
        if matches!(self.vars[id], Unset | Alias(_) | Member(_)) { self.scalar(id, Null); }
        self.vars[id].clone()
    }
    fn scalar(&mut self, id: Id, value: Value) {
        // The first scalar use fixes an untyped caller's kind, never its value.
        match core::mem::replace(&mut self.vars[id], value) {
            Alias(source) if matches!(self.vars[source], Unset | Member(_)) => self.scalar(source, Null),
            Member(item) => self.use_item(item.0, &item.1),
            _ => (),
        }
    }
    fn set(&mut self, id: Id, mut value: Value, cfg: Config) {
        if id >= BUILTINS.len() { return self.scalar(id, value); }
        if matches!(id, NR | FNR) {
            let n = value.num();
            let i = value::signed(n);
            if i as f64 != n { value = Num(i as f64); }
        }
        if id == NF {
            let n = value::signed(value.num());
            if n < 0 { self.fatal(&[b"NF set to negative value"]); }
            self.record.ensure(usize::MAX, &mut self.regex);
            self.resize_fields(n as usize);
            self.record.dirty = true;
            return;
        }
        if id == OFS || id == CONVFMT { self.rebuild(); }
        if id == IGNORECASE && self.icase != value.truth() {
            if matches!(self.record.rest.sep, Sep::Re(_)) { self.record.ensure(usize::MAX, &mut self.regex); }
            core::mem::swap(&mut self.regex, &mut self.folded);
            self.icase = !self.icase;
        }
        match cfg {
            Config::Plain => (), Config::Fields(sep) => self.fs = sep, Config::Records(rs) => self.rs = rs,
            Config::Output(fmt) => self.ofmt = fmt, Config::Convert(fmt) => self.conv = fmt,
        }
        self.vars[id] = value;
    }
    fn resize_fields(&mut self, n: usize) {
        let fields = &mut self.record.fields;
        if n > i32::MAX as usize || fields.try_reserve(n.saturating_sub(fields.len())).is_err() {
            self.fatal(&[b"too many fields"]);
        }
        fields.resize(n, Missing);
        self.record.nf = Some(n);
    }
    fn address(&mut self, e: &Expr) -> Place {
        match e {
            Expr::Var(i) => Place::Var(*i), Expr::Field(n) => Place::Field(*n),
            Expr::Indirect(x) => Place::Field(self.index(x)), Expr::Elem(i, k) => Place::Item(*i, self.eval(k)),
            _ => unreachable!(),
        }
    }
    fn element(&mut self, id: Id, key: &Value) -> &mut Value {
        let conv = self.conv;
        self.array(id).entry(key, conv)
    }
    fn use_item(&mut self, id: Id, k: &Value) {
        let key = k.bytes(self.conv);
        let a = self.array(id);
        if a.contains(&key) {
            let v = a.slot(&key);
            if matches!(v, Fresh) { *v = Null; }
        }
    }
    fn load(&mut self, p: &Place) -> Value {
        match p {
            Place::Var(id) => self.var(*id), Place::Field(i) => self.field(*i),
            Place::Item(id, key) => self.element(*id, key).clone(),
        }
    }
    fn previous(&mut self, p: &Place) -> f64 {
        match p {
            Place::Var(i) if *i != NF => self.vars[*i].num(),
            Place::Item(id, k) => self.element(*id, k).num(),
            _ => self.load(p).num(),
        }
    }
    fn store(&mut self, p: Place, value: Value, cfg: Config) {
        match p {
            Place::Var(id) => self.set(id, value, cfg),
            Place::Field(0) => self.record.set(value, self.fs, self.rs.is_none(), self.conv),
            Place::Field(n) => {
                self.record.ensure(usize::MAX, &mut self.regex);
                if n > self.record.fields.len() { self.resize_fields(n); }
                self.record.fields[n - 1] = value;
                self.record.dirty = true;
            }
            Place::Item(id, k) => *self.element(id, &k) = value.saved(),
        }
    }
    fn calc(&mut self, op: Op, x: f64, y: f64, assign: bool) -> f64 {
        if x.is_nan() && y.is_nan() && op != Op::Mod {
            if assign || op == Op::Div { return x; }
            return if op == Op::Mul || y.is_sign_negative() { y } else { x };
        }
        match op {
            Op::Add => x + y, Op::Sub => x - y, Op::Mul => x * y,
            Op::Div if y == 0. && assign => self.fatal(&[b"division by zero attempted in `/='"]),
            Op::Div if y == 0. => self.fatal(&[b"division by zero attempted"]),
            Op::Div => x / y,
            Op::Mod if y == 0. && assign => self.fatal(&[b"division by zero attempted in `%='"]),
            Op::Mod if y == 0. => self.fatal(&[b"division by zero attempted in \x60%'"]),
            Op::Mod => value::rem(x, y),
            Op::Pow => {
                if y == 0.5 { return if x.is_infinite() || x == 0. { x.abs() } else { value::sqrt(x) }; }
                let mut n = y.abs() as u32;
                let (mut a, mut r) = (x, 1.);
                while n != 0 {
                    if n & 1 == 1 { r *= a; }
                    n >>= 1;
                    a *= a;
                }
                if y < 0. { 1. / r } else { r }
            }
            _ => unreachable!(),
        }
    }
    fn operand<'a>(&'a self, e: &'a Expr) -> Option<&'a Value> {
        match e {
            Expr::Const(v) => Some(v),
            Expr::Var(i) if *i != NF && !matches!(self.vars[*i], Unset | Alias(_) | Member(_)) => Some(&self.vars[*i]),
            _ => None,
        }
    }
    fn number(&mut self, e: &Expr) -> f64 {
        match self.operand(e) { Some(v) => v.num(), None => self.eval(e).num() }
    }
    fn binary(&mut self, op: Op, a: &Expr, b: &Expr) -> Value {
        use Op::*;
        if op == And { return Value::yes(self.eval(a).truth() && self.eval(b).truth()); }
        if op == Or { return Value::yes(self.eval(a).truth() || self.eval(b).truth()); }
        let (left, right);
        let (x, y) = if let (Some(x), Some(y)) = (self.operand(a), self.operand(b)) { (x, y) }
        else {
            left = self.eval(a);
            right = self.eval(b);
            (&left, &right)
        };
        match op {
            Eq | Ne | Lt | Le | Gt | Ge => Value::yes(compare(op, x, y, self)),
            _ => Num(self.calc(op, x.num(), y.num(), false)),
        }
    }
    fn eval_args(&mut self, args: &[Expr]) -> usize {
        let start = self.args.len();
        for e in args {
            let v = self.eval(e);
            self.args.push(v);
        }
        start
    }
    // Evaluate before converting. In s = s ... release s after the last
    // possible alias and grow its allocation in place if it is still unique.
    fn join(&mut self, parts: &[Expr], append: Option<Id>) -> Value {
        let head = match append { Some(i) => self.var(i), None => self.eval(&parts[0]) };
        let start = self.eval_args(&parts[1..]);
        if let Some(i) = append { self.vars[i] = Unset; }
        let mut buf = head.into_bytes(self.conv);
        for v in self.args.drain(start..) { v.write(self.conv, &mut buf); }
        Value::string(buf)
    }
    fn eval(&mut self, e: &Expr) -> Value {
        use Expr::*;
        match e {
            Const(v) => v.clone(), Var(i) => self.var(*i), Field(n) => self.field(*n),
            Arg(i, None) => match self.vars[*i] {
                _ if *i == NF => self.var(NF),
                Unset | Member(_) => Alias(*i),
                Alias(j) if matches!(self.vars[j], Null) => Null,
                ref v => v.clone(),
            },
            Indirect(x) => { let n = self.index(x); self.field(n) }
            Elem(id, k) | Arg(id, Some(k)) => {
                let v = self.eval(k);
                let val = self.element(*id, &v);
                if matches!(val, Fresh) {
                    if matches!(e, Arg(..)) { return Member(alloc::rc::Rc::new((*id, v))); }
                    *val = Null;
                }
                val.clone()
            }
            In(id, k) => {
                let v = self.eval(k);
                let key = v.bytes(self.conv);
                Value::yes(self.array(*id).contains(&key))
            }
            Join(parts) => self.join(parts, None),
            Tuple(list) => {
                let mut b = vec![];
                for (i, e) in list.iter().enumerate() {
                    if i != 0 { self.vars[SUBSEP].write(self.conv, &mut b); }
                    self.eval(e).write(self.conv, &mut b);
                }
                Value::string(b)
            }
            Regex(r, _) => {
                self.rebuild();
                Value::yes(self.regex[*r].find(&self.record.line.bytes(self.conv), 0).is_some())
            }
            Test(a, r, neg) => {
                let s = self.eval(a);
                Value::yes(self.regex[*r].find(&s.bytes(self.conv), 0).is_some() ^ neg)
            }
            Not(a) => Value::yes(!self.eval(a).truth()),
            Sign(a, neg) => { let n = self.number(a); Num(if *neg { -n } else { n }) }
            Step(l, delta, post) => {
                let p = self.address(l);
                let old = self.previous(&p);
                self.store(p, Num(old + delta), Config::Plain);
                Num(if *post { old } else { old + delta })
            }
            Binary(op, a, b) => self.binary(*op, a, b),
            Choose(t, a, b) => if self.eval(t).truth() { self.eval(a) } else { self.eval(b) },
            Assign(op, l, r, cfg) => {
                let mut v = self.eval(r);
                let p = self.address(l);
                if *op != Op::Set {
                    let x = self.previous(&p);
                    v = Num(self.calc(*op, x, v.num(), true));
                }
                self.store(p, v.clone(), *cfg);
                v
            }
            Call(Func::User(i), args) => self.invoke(*i, args).1,
            Call(f, args) => self.call(f, args),
            Getline(id) => loop {
                if self.read(*id) { break Num(1.); }
                if self.open(&[]).is_none() { break Num(0.); }
            },
        }
    }

    fn invoke(&mut self, id: usize, args: &[Expr]) -> (Flow, Value) {
        let f = &self.functions[id];
        let at = self.at;
        // Finish evaluating arguments before binding any of them, even for f(x, f(y)).
        if let Some((last, rest)) = args.split_last() {
            self.eval_args(rest);
            let end = f.params.start + rest.len();
            self.vars[end] = self.eval(last);
            for i in (f.params.start..end).rev() {
                self.vars[i] = match self.args.pop().unwrap() {
                    Alias(j) if !matches!(self.vars[j], Unset | Member(_)) => Null,
                    v => v,
                };
            }
        }
        let (body, location) = f.body.unlined(at);
        self.at = location;
        let result = match body {
            Stmt::Return(Some(e)) => (Flow::Run, self.eval(e)),
            body => match self.stmt(body) {
                Flow::Return => (Flow::Run, self.args.pop().unwrap()),
                flow => (flow, Null),
            },
        };
        for i in f.params.clone() {
            self.vars[i] = Unset;
            self.arrays[i] = None;
        }
        self.at = at;
        result
    }

    fn call(&mut self, f: &Func, args: &[Expr]) -> Value {
        use Func::*;
        if let Some(Expr::Var(i)) = args.first() {
            if matches!(f, Length | Type | IsArray) {
                let id = self.origin(*i);
                if let Some(a) = &self.arrays[id] {
                    return match f { Length => Value::int(a.len()), Type => Value::literal(b"array"), _ => Num(1.) };
                }
                if matches!(f, Type) {
                    let v = if matches!(self.vars[id], Null) { &Null } else { &self.vars[*i] };
                    return Value::literal(v.kind());
                }
                if matches!(f, IsArray) { return Num(0.); }
            }
        }
        if let (Type | IsArray, Some(Expr::Elem(i, e))) = (f, args.first()) {
            let key = self.eval(e);
            let v = self.element(*i, &key);
            return if matches!(f, Type) { Value::literal(v.kind()) } else { Num(0.) };
        }
        match f {
            Flush => { self.flush(); return Num(0.); }
            Systime => return Num(sys::now(0).sec as f64),
            Sprintf(fmt) => {
                let start = self.eval_args(args);
                let mut out = vec![];
                fmt.write(&self.args[start..], self.conv, self.utf8, &mut out);
                self.args.truncate(start);
                return Value::string(out);
            }
            _ => (),
        }
        let arg = if args.is_empty() { self.field(0) } else { self.eval(&args[0]) };
        match f {
            Int => Num(value::trunc(arg.num())),
            Sqrt | Log => {
                let x = arg.num();
                if x < 0. {
                    let mut msg = if matches!(f, Sqrt) { b"sqrt".to_vec() } else { b"log".to_vec() };
                    msg.extend_from_slice(b": received negative argument ");
                    Spec::default().float(x, &mut msg);
                    self.report(false, &[&msg]);
                }
                Num(if matches!(f, Sqrt) { value::sqrt(x) } else { value::ln(x) })
            }
            Strtonum => {
                let s = arg.raw();
                if s.get(..2).is_some_and(|s| s.eq_ignore_ascii_case(b"0x")) &&
                    matches!(s[2..].iter().find(|c| !c.is_ascii_hexdigit()), Some(b'p' | b'P' | b'.')) {
                    if !s.iter().any(|&c| matches!(c, b'p' | b'P')) { self.fatal(&[b"hexadecimal floating point constants require an exponent"]); }
                    return Num(value::hex_float(s));
                }
                Num(arg.numeric().unwrap_or_else(|| value::nondecimal(s)))
            }
            Length => { let s = arg.bytes(self.conv); self.check_text(&s); Value::int(char_count(&s, self.utf8)) }
            IsArray => Num(0.),
            Type => Value::literal(arg.kind()),
            Index => {
                let v = self.eval(&args[1]);
                let s = arg.bytes(self.conv);
                let pat = v.bytes(self.conv);
                if !pat.is_empty() { self.check_text(&s); self.check_text(&pat); }
                if pat.len() > s.len() { return Num(0.); }
                let pos = |s: &[u8], p: &[u8]| rt::memmem(s, p).map_or(0, |i| 1 + char_count(&s[..i], self.utf8));
                Value::int(if self.icase { pos(&value::case(&s, false, self.utf8), &value::case(&pat, false, self.utf8)) } else { pos(&s, &pat) })
            }
            Substr => {
                let offset = (self.eval(&args[1]).num() as usize).saturating_sub(1);
                let len = args.get(2).map(|e| self.eval(e).num() as usize);
                let s = arg.bytes(self.conv);
                if len != Some(0) { self.check_text(&s); }
                let a = char_offset(&s, offset, self.utf8);
                let b = len.map_or(s.len(), |n| a + char_offset(&s[a..], n, self.utf8));
                match &arg { Input(t) | Str(t) => Str(t.part(a, b)), _ => Value::literal(&s[a..b]) }
            }
            Lower | Upper => {
                let s = arg.bytes(self.conv);
                self.check_text(&s);
                Value::string(value::case(&s, matches!(f, Upper), self.utf8))
            }
            Split(id, sep) => {
                let data = match arg { Str(s) | Input(s) => s, _ => Text::new(arg.bytes(self.conv).into_owned()) };
                let mut iter = Fields { data, sep: sep.unwrap_or(self.fs), at: 0, paragraph: false, utf8: self.utf8 };
                if matches!(self.vars[self.origin(*id)], Null) { self.fatal(&[b"split: second argument is not an array"]); }
                let a = Array::sequence(1, core::iter::from_fn(|| iter.next(&mut self.regex).map(Input)));
                let i = a.len();
                *self.array(*id) = a;
                Value::int(i)
            }
            Match(r, id) => {
                let s = arg.bytes(self.conv);
                let range = if let Some(id) = id {
                    if matches!(self.vars[self.origin(*id)], Null) { self.fatal(&[b"match: third argument is not an array"]); }
                    let mut a = Array::default();
                    let matches = self.regex[*r].exec(&s);
                    if let Some(groups) = &matches {
                        let sub = self.vars[SUBSEP].bytes(self.conv);
                        for (i, group) in groups.iter().enumerate() {
                            let Some((lo, hi)) = *group else { continue; };
                            let k = i.to_string();
                            *a.slot(k.as_bytes()) = Value::input(&s[lo..hi]);
                            *a.slot(&[k.as_bytes(), &sub, b"start"].concat()) = Value::int(1 + char_count(&s[..lo], self.utf8));
                            *a.slot(&[k.as_bytes(), &sub, b"length"].concat()) = Value::int(char_count(&s[lo..hi], self.utf8));
                        }
                    }
                    *self.array(*id) = a;
                    matches.and_then(|m| m[0])
                } else { self.regex[*r].find(&s, 0) };
                if range.is_some() { self.check_text(&s); }
                let (pos, len) = range.map_or((0, -1.), |(a, b)| (1 + char_count(&s[..a], self.utf8), char_count(&s[a..b], self.utf8) as f64));
                self.vars[RSTART] = Value::int(pos);
                self.vars[RLENGTH] = Num(len);
                Value::int(pos)
            }
            Sub(r, all) => {
                let p = if args.len() == 1 { Place::Field(0) } else { self.address(&args[1]) };
                let target = self.load(&p);
                if let Place::Field(n) = p {
                    if n > self.record.fields.len() { self.resize_fields(n); }
                }
                let s = target.bytes(self.conv);
                let rep = arg.bytes(self.conv);
                let (n, out) = substitute(&mut self.regex[*r], &s, &rep, if *all { 0 } else { 1 }, false, self.utf8);
                if n > 0 { self.store(p, Value::string(out), Config::Plain); }
                Value::int(n)
            }
            Gensub(r) => {
                let how = self.eval(&args[1]);
                let data = if args.len() == 3 { self.eval(&args[2]) } else { self.field(0) };
                let which = if matches!(how.raw().first(), Some(b'g' | b'G')) { 0 }
                    else {
                        let n = how.num();
                        if n <= 0. { self.report(false, &[b"gensub: third argument \x60", &how.bytes(self.conv), b"' treated as 1"]); }
                        if n.is_nan() { usize::MAX } else { (n as usize).max(1) }
                    };
                let s = data.bytes(self.conv);
                let (_, out) = substitute(&mut self.regex[*r], &s, &arg.bytes(self.conv), which, true, self.utf8);
                Value::string(out)
            }
            Strftime => {
                let t = args.get(1).map_or_else(|| sys::now(0).sec, |e| self.eval(e).num() as i64);
                let mut out = vec![];
                time::strftime(&arg.bytes(self.conv), &time::local(t), locale::cur(2).iso, &mut out);
                Value::string(out)
            }
            _ => unreachable!(),
        }
    }
}

fn substitute(re: &mut Regex, s: &[u8], rep: &[u8], which: usize, groups: bool, utf8: bool) -> (usize, Vec<u8>) {
    let (mut at, mut scan, mut n) = (0, 0, 0);
    let mut out = vec![];
    while let Some((a, b)) = re.find(s, scan) {
        if a != b || a != at || n == 0 || which != 0 {
            n += 1;
            if which == 0 || n == which {
                out.extend_from_slice(&s[at..a]);
                let captures = if groups && rep.contains(&b'\\') { re.exec_at(s, a) } else { None };
                let mut r = rep;
                while !r.is_empty() {
                    match r {
                        [b'\\', c, rest @ ..] if groups => {
                            if c.is_ascii_digit() {
                                if let Some(Some((x, y))) = captures.as_ref().and_then(|m| m.get((c - b'0') as usize)) {
                                    out.extend_from_slice(&s[*x..*y]);
                                }
                            } else { out.push(*c); }
                            r = rest;
                        }
                        [b'\\', b'\\', b'\\', c @ (b'&' | b'\\'), rest @ ..] => { out.extend_from_slice(&[b'\\', *c]); r = rest; }
                        [b'\\', b'\\', b'&', rest @ ..] => { out.push(b'\\'); out.extend_from_slice(&s[a..b]); r = rest; }
                        [b'\\', b'&', rest @ ..] => { out.push(b'&'); r = rest; }
                        _ => {
                            if r[0] == b'&' { out.extend_from_slice(&s[a..b]); } else { out.push(r[0]); }
                            r = &r[1..];
                        }
                    }
                }
                if which != 0 { at = b; break; }
            } else { out.extend_from_slice(&s[at..b]); }
            at = b;
        }
        if b == s.len() && (a == b || which == 0) { break; }
        scan = if a == b { b + locale::decode(s, b, utf8).1 } else { b };
    }
    if n > 0 || groups { out.extend_from_slice(&s[at..]); }
    (n, out)
}

fn compare(op: Op, x: &Value, y: &Value, vm: &Vm) -> bool {
    use core::cmp::Ordering::*;
    let cmp = x.compare(y, vm.conv, vm.icase, vm.utf8);
    match op {
        Op::Eq => cmp == Some(Equal), Op::Ne => cmp != Some(Equal),
        Op::Lt => cmp == Some(Less), Op::Le => matches!(cmp, Some(Equal | Less)),
        Op::Gt => cmp == Some(Greater), _ => matches!(cmp, Some(Equal | Greater)),
    }
}
