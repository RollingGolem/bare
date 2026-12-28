// Prints commands in bash's canonical form (declare -f, reports, BASH_COMMAND).
use crate::prelude::*;
use crate::ast::*;
use crate::parse::ansi_c;

struct Pr { o: B, ind: usize, func: bool, here: Vec<(B, B)>, was_here: bool }

pub fn cmd_line(c: &Cmd) -> B {
    let mut p = Pr { o: B::new(), ind: 0, func: false, here: vec![], was_here: false };
    p.cmd(c);
    p.heredocs();
    p.o
}
/// $BASH_COMMAND: like cmd_line, but only the head of a loop or case.
pub fn command_text(c: &Cmd) -> B {
    let mut t = cmd_line(c);
    let n = match c.kind { K::For(_) => crate::sys::find(&t, b"; do"), K::Case(_) => crate::sys::find(&t, b" in ").map(|n| n + 4), _ => None };
    if let Some(end) = n { t.truncate(end); }
    t
}
/// Report text: whitespace runs collapsed, cut at 100 bytes.
pub fn report_text(c: &Cmd) -> B {
    let t = cmd_line(c);
    let mut o = B::with_capacity(t.len().min(128));
    for &c in &t {
        let c = if matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 11 | 12) { b' ' } else { c };
        if c == b' ' && (o.is_empty() || o.last() == Some(&b' ')) { continue; }
        o.push(c);
        if o.len() > 100 { o.truncate(100); o.extend(b"..."); break; }
    }
    o
}
pub fn function(f: &FuncDef) -> B {
    let mut p = Pr { o: B::new(), ind: 0, func: true, here: vec![], was_here: false };
    p.func_body(&f.name, &f.body, false);
    p.o
}

/// The outermost `$(...)` parts of a word, in source order.
fn collect<'a>(ps: &'a [Part], out: &mut Vec<&'a CmdSub>) {
    for p in ps {
        match p {
            Part::Cmd(c) if c.backtick.is_none() => out.push(c),
            Part::DQ(v) => collect(v, out),
            Part::Param(p) => match &p.op {
                Op::Default(_, _, w) | Op::Trim(_, _, w) | Op::Case(_, _, Some(w)) | Op::Toggle(_, Some(w)) => collect(&w.parts, out),
                Op::Repl(_, a, b) => { collect(&a.parts, out); if let Some(b) = b { collect(&b.parts, out); } }
                _ => {}
            },
            _ => {}
        }
    }
}
impl Pr {
    fn s(&mut self, b: &[u8]) { self.o.extend_from_slice(b); }
    fn nl(&mut self) { self.o.push(b'\n'); for _ in 0..self.ind { self.o.push(b' '); } }
    fn brk(&mut self) { if self.func { self.nl(); } else { self.o.push(b' '); } }
    fn heredocs(&mut self) -> bool {
        if self.here.is_empty() { return false; }
        self.was_here = true;
        self.s(b"\n");
        for (b, d) in core::mem::take(&mut self.here) { self.s(&b); self.s(&d); self.s(b"\n"); }
        true
    }
    fn word(&mut self, w: &Word) {
        let t = w.text();
        // bash stores $'...' already decoded.
        if t.starts_with(b"$'") && matches!(&w.parts[..], [Part::Quoted(_)]) && t.ends_with(b"'") {
            let v = crate::shell::squote(&ansi_c(&t[2..t.len() - 1]));
            return self.s(&v);
        }
        let mut subs = Vec::new();
        collect(&w.parts, &mut subs);
        let mut i = 0;
        for c in subs {
            let (a, b) = ((c.span.0.wrapping_sub(w.at)) as usize, (c.span.1.wrapping_sub(w.at)) as usize);
            if a < i || b > t.len() || a > b { continue; }
            self.s(&t[i..a]);
            let body = c.body.get().unwrap();
            self.s(if let K::Subshell(_) = body.kind { b"$( " } else { b"$(" });
            let mut p = Pr { o: B::new(), ind: 0, func: true, here: vec![], was_here: false };
            p.cmd(body);
            p.heredocs();
            self.s(&p.o);
            self.s(b")");
            i = b;
        }
        self.s(&t[i..]);
    }
    fn func_body(&mut self, name: &[u8], body: &Cmd, nested: bool) {
        if nested || name.contains(&b'=') { self.s(b"function "); }
        self.s(name);
        self.s(b" () ");
        let f = self.func;
        self.func = f || !nested;
        if self.func { self.nl(); }
        self.s(b"{ ");
        self.ind += 4;
        if self.func { self.nl(); }
        let (inner, redirs) = match &body.kind { K::Group(g) => (g, &body.redirs[..]), _ => (body, &[][..]) };
        self.cmd(inner);
        self.heredocs();
        self.ind -= 4;
        self.brk();
        self.s(b"}");
        self.redirs(redirs);
        self.func = f;
    }
    /// A condition and the keyword after it, which goes below any here-document.
    fn head(&mut self, c: &Cmd, kw: &[u8]) {
        self.cmd(c);
        if self.heredocs() { for _ in 0..self.ind { self.o.push(b' '); } } else { self.s(b"; "); }
        self.was_here = false;
        self.s(kw);
    }
    /// A list body inside a compound command, always closed with `;`.
    fn body(&mut self, c: &Cmd) {
        self.ind += 4;
        self.brk();
        self.cmd(c);
        if !self.heredocs() && !matches!(c.kind, K::Bg(_)) { self.s(b";"); }
        self.ind -= 4;
        self.brk();
    }
    fn assign(&mut self, a: &Assign) {
        self.s(a.name.name());
        if let Some(sb) = &a.sub { self.s(b"["); self.s(&sb.arith.raw); self.s(b"]"); }
        self.s(if a.append { b"+=" } else { b"=" });
        match &a.val {
            AVal::Word(w) => self.word(w),
            AVal::Array(v) => {
                self.s(b"(");
                for (i, e) in v.iter().enumerate() {
                    if i > 0 { self.s(b" "); }
                    if let Some(k) = &e.key { self.s(b"["); self.s(&k.arith.raw); self.s(if e.append { b"]+=" } else { b"]=" }); }
                    self.word(&e.val);
                }
                self.s(b")");
            }
        }
    }
    fn redirs(&mut self, rs: &[Redir]) {
        for r in rs {
            self.s(b" ");
            let dup = matches!(r.op, ROp::DupIn | ROp::DupOut);
            match &r.fd {
                RFd::Num(n) => { let n = *n; if dup || !(n == 0 && matches!(r.op, ROp::In | ROp::Here | ROp::HereStr | ROp::HereStrip | ROp::RW) || n == 1 && matches!(r.op, ROp::Out | ROp::Append | ROp::Clobber)) { self.s(n.to_string().as_bytes()); } }
                RFd::Var(v) => { self.s(b"{"); self.s(v.0.name()); if let Some(k) = &v.1 { self.s(b"["); self.s(&k.arith.raw); self.s(b"]"); } self.s(b"}"); }
                RFd::Def => if dup && (r.op == ROp::DupIn || r.word.text().iter().all(|c| c.is_ascii_digit() || *c == b'-')) { self.s(if r.op == ROp::DupIn { b"0" } else { b"1" }) },
            }
            self.s(match r.op {
                ROp::In => b"< ", ROp::Out => b"> ", ROp::Append => b">> ", ROp::Clobber => b">| ", ROp::RW => b"<> ", ROp::DupIn if r.word.text() == b"-" => b">&",
                ROp::DupIn => b"<&", ROp::DupOut => b">&", ROp::AndOut => b"&> ", ROp::AndAppend => b"&>> ", ROp::Here => b"<<", ROp::HereStrip => b"<<-", ROp::HereStr => b"<<< ",
            });
            match &r.here { Some(h) if h.quoted => { self.s(b"'"); self.s(&h.delim); self.s(b"'"); } _ => self.word(&r.word) }
            if let Some(h) = &r.here { self.here.push((h.raw.borrow().clone(), h.delim.clone())); }
        }
    }
    fn cond(&mut self, c: &Cond) {
        match c {
            Cond::Or(a, b) => { self.cond(a); self.s(b" || "); self.cond(b); }
            Cond::And(a, b) => { self.cond(a); self.s(b" && "); self.cond(b); }
            Cond::Not(a) => { self.s(b"! "); self.cond(a); }
            Cond::Group(a) => { self.s(b"( "); self.cond(a); self.s(b" )"); }
            Cond::Un(o, w) => { self.s(&[b'-', *o, b' ']); self.word(w); }
            Cond::Str(w) => { self.s(b"-n "); self.word(w); }
            Cond::Bin(o, a, b) => {
                self.word(a);
                self.s(b" ");
                self.s(cond_name(*o));
                self.s(b" ");
                self.word(b);
            }
        }
    }
    fn cmd(&mut self, c: &Cmd) {
        match &c.kind {
            K::Nop => {}
            K::Simple(sc) => {
                let mut first = true;
                for a in &sc.assigns { if !first { self.s(b" "); } first = false; self.assign(a); }
                for w in &sc.words { if !first { self.s(b" "); } first = false; match w { Arg::W(w) => self.word(w), Arg::A(a, _) => self.assign(a) } }
                if first && !c.redirs.is_empty() { let n = self.o.len(); self.redirs(&c.redirs); self.o.remove(n); return; }
            }
            K::Subshell(l) => { self.s(b"( "); self.cmd(l); self.heredocs(); self.s(b" )"); }
            K::Group(l) => {
                self.s(b"{ ");
                self.ind += 4;
                if self.func { self.nl(); }
                self.cmd(l);
                if !self.heredocs() && !self.func && !matches!(l.kind, K::Bg(_)) { self.s(b";"); }
                self.ind -= 4;
                self.brk();
                self.s(b"}");
            }
            K::If(b) => {
                for (i, (t, th)) in b.0.iter().enumerate() {
                    if i > 0 { self.s(b"else"); self.ind += 4; self.brk(); }
                    self.s(b"if ");
                    self.head(t, b"then");
                    self.body(th);
                }
                if let Some(e) = &b.1 { self.s(b"else"); self.body(e); }
                self.s(b"fi");
                for _ in 1..b.0.len() { self.s(b";"); self.ind -= 4; self.brk(); self.s(b"fi"); }
            }
            K::While(u, b) => { self.s(if *u { b"until " } else { b"while " }); self.head(&b.0, b"do"); self.body(&b.1); self.s(b"done"); }
            K::For(b) => {
                self.s(if b.3 { b"select " } else { b"for " });
                self.s(b.0.name());
                self.s(b" in ");
                match &b.1 { Some(w) => for (i, w) in w.iter().enumerate() { if i > 0 { self.s(b" "); } self.word(w); }, None => self.s(b"\"$@\"") }
                self.s(b";");
                self.brk();
                self.s(b"do");
                self.body(&b.2);
                self.s(b"done");
            }
            K::ForArith(b) => {
                self.s(b"for ((");
                for (i, a) in b.0.iter().enumerate() { if i > 0 { self.s(b"; "); } if a.raw.is_empty() { self.s(b"1"); } else { self.s(&a.raw); } }
                self.s(b"))");
                self.brk();
                self.s(b"do");
                self.body(&b.1);
                self.s(b"done");
            }
            K::Case(b) => {
                self.s(b"case ");
                self.word(&b.0);
                self.s(b" in ");
                self.ind += 4;
                for it in &b.1 {
                    self.brk();
                    for (i, w) in it.pats.iter().enumerate() { if i > 0 { self.s(b" | "); } self.word(w); }
                    self.s(b")");
                    self.ind += 4;
                    if let (K::Nop, true) = (&it.body.kind, self.func) { self.s(b"\n"); } else { self.brk(); }
                    self.cmd(&it.body);
                    self.heredocs();
                    self.ind -= 4;
                    self.brk();
                    self.s([&b";;"[..], b";&", b";;&"][it.term as usize]);
                }
                self.ind -= 4;
                self.brk();
                self.s(b"esac");
            }
            K::Func(f) => self.func_body(&f.name, &f.body, true),
            K::Arith(a) => { self.s(b"(("); self.s(&a.raw); self.s(b"))"); }
            K::Cond(x) => { self.s(b"[[ "); self.cond(x); self.s(b" ]]"); }
            K::Coproc(b) => { self.s(b"coproc "); if !matches!(b.1.kind, K::Simple(_)) { self.s(&b.0); self.s(b" "); } self.cmd(&b.1); }
            K::Pipe(v) => for (i, x) in v.iter().enumerate() {
                if i > 0 { if self.here.is_empty() { self.s(b" | "); } else { self.s(b" |"); self.heredocs(); self.s(b"  "); } }
                self.cmd(x);
            },
            K::Not(x) => { self.s(b"! "); self.cmd(x); }
            K::Time(p, x) => { self.s(if *p { b"time -p " } else { b"time " }); self.cmd(x); }
            K::And(b) | K::Or(b) => {
                self.cmd(&b.0);
                self.s(if let K::And(_) = c.kind { b" && " } else { b" || " });
                if self.heredocs() { self.s(b" "); }
                self.cmd(&b.1);
            }
            K::Bg(x) => { self.cmd(x); self.s(b" &"); }
            K::Seq(v) => for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    if self.heredocs() { self.brk(); } else if core::mem::take(&mut self.was_here) { self.brk(); } else if let K::Bg(_) = v[i - 1].kind { self.s(b" "); } else if self.ind == 0 { self.s(b"; "); } else { self.s(b";"); self.brk(); }
                }
                self.cmd(x);
            },
        }
        self.redirs(&c.redirs);
    }
}
pub fn cond_name(o: COp) -> &'static [u8] {
    match o { COp::Eq => b"=", COp::EqEq => b"==", COp::Ne => b"!=", COp::Match => b"=~", COp::Lt => b"<", COp::Gt => b">", COp::NumEq => b"-eq", COp::NumNe => b"-ne",
        COp::NumLt => b"-lt", COp::NumLe => b"-le", COp::NumGt => b"-gt", COp::NumGe => b"-ge", COp::Nt => b"-nt", COp::Ot => b"-ot", COp::Ef => b"-ef" }
}
