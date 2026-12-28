use super::*;

pub(super) fn run(args: &[Word], bracket: bool) -> i32 {
    let mut words = &args[1..];
    if bracket {
        let Some((b"]", rest)) = words.split_last().map(|(&a, r)| (a, r)) else { die(2, &[b"missing ", &q(b"]")]) };
        words = rest;
    }
    if words.len() > 512 && words.iter().filter(|&&s| s == b"(").count() > 512 { cli::original(args) }
    let mut t = Test { bracket, rest: words, last: words.last().copied().unwrap_or(b"") };
    let result = t.eval(words.len());
    if let Some(a) = t.rest.first() { die(2, &[b"extra argument ", &q(a)]) }
    !result as i32
}

fn integer(s: &[u8]) -> Integer<'_> {
    let mut trimmed = s;
    while trimmed.first().is_some_and(|&c| space(c)) { trimmed = &trimmed[1..]; }
    while trimmed.last().is_some_and(|&c| space(c)) { trimmed = &trimmed[..trimmed.len() - 1]; }
    let v = match trimmed { [b'+', d, ..] if d.is_ascii_digit() => &trimmed[1..], _ => trimmed };
    Integer::parse(v).unwrap_or_else(|| die(2, &[b"invalid integer ", &q(s)]))
}

fn binary(op: &[u8]) -> bool {
    matches!(op, b"=" | b"==" | b"!=" | b"<" | b">" | b"-eq" | b"-ne" | b"-lt" | b"-le" | b"-ge" | b"-gt" | b"-nt" | b"-ot" | b"-ef")
}

struct Test<'a> { bracket: bool, rest: &'a [Word], last: Word }
impl Test<'_> {
    fn missing(&self) -> ! { die(2, &[b"missing argument after ", &q(self.last)]) }
    fn take(&mut self) -> Word {
        let Some((&a, rest)) = self.rest.split_first() else { self.missing() };
        self.rest = rest;
        a
    }
    // POSIX resolves short expressions by arity before applying the general grammar.
    fn eval(&mut self, n: usize) -> bool {
        match n {
            0 => return false,
            1 => return !self.take().is_empty(),
            3 if binary(self.rest[1]) => return self.compare(false),
            2..=4 if self.rest[0] == b"!" => { self.take(); return !self.eval(n - 1); }
            2 => return self.unary(),
            3 | 4 if self.rest[0] == b"(" && self.rest[n - 1] == b")" => { self.take(); let v = self.eval(n - 2); self.take(); return v; }
            3 if !matches!(self.rest[1], b"-a" | b"-o") => die(2, &[&q(self.rest[1]), b": binary operator expected"]),
            _ => {}
        }
        let mut yes = false;
        loop {
            let mut term = self.term();
            while self.rest.first().copied() == Some(b"-a") { self.take(); term &= self.term(); }
            yes |= term;
            if self.rest.first().copied() != Some(b"-o") { return yes; }
            self.take();
        }
    }
    fn term(&mut self) -> bool {
        let mut invert = false;
        while self.rest.first().copied() == Some(b"!") { self.take(); invert = !invert; }
        let Some(&a) = self.rest.first() else { self.missing() };
        let v = if a == b"(" {
            self.take();
            if self.rest.is_empty() { self.missing() }
            let n = (1..=4).find(|&i| i == self.rest.len() || self.rest[i] == b")").unwrap_or(5);
            let v = self.eval(n);
            if self.rest.is_empty() {
                if self.bracket { die(2, &[&q(b")"), b" expected, found ", &q(b"]")]) }
                die(2, &[&q(b")"), b" expected"])
            }
            let s = self.take();
            if s != b")" { die(2, &[&q(b")"), b" expected, found ", &q(s)]) }
            v
        } else if a == b"-l" && self.rest.len() >= 4 && binary(self.rest[2]) { self.compare(true) }
        else if self.rest.len() >= 3 && binary(self.rest[1]) { self.compare(false) }
        else if matches!(a, [b'-', _]) { self.unary() }
        else { !self.take().is_empty() };
        v ^ invert
    }
    fn compare(&mut self, left: bool) -> bool {
        if left { self.take(); }
        let x = self.take();
        let op = self.take();
        let y = self.take();
        let right = y == b"-l" && !self.rest.is_empty();
        let z = if right { self.take() } else { y };
        match op {
            b"=" | b"==" => x == y, b"!=" => x != y,
            b"<" => collate(x, y).is_lt(), b">" => collate(x, y).is_gt(),
            b"-ef" | b"-nt" | b"-ot" => {
                if left || right { die(2, &[op, b" does not accept -l"]) }
                let (a, b) = (sys::do_stat(x, true), sys::do_stat(y, true));
                if op == b"-ef" { return a.zip(b).is_some_and(|(a, b)| (a.ino, a.dev) == (b.ino, b.dev)); }
                let time = |s: sys::Stat| (s.mtime, s.mtimensec);
                let ord = a.map(time).cmp(&b.map(time));
                if op == b"-nt" { ord.is_gt() } else { ord.is_lt() }
            }
            _ => {
                let (a, b);
                let x = if left { a = x.len().to_string(); a.as_bytes() } else { x };
                let y = if right { b = z.len().to_string(); b.as_bytes() } else { y };
                let ord = integer(x).cmp(integer(y));
                match op { b"-eq" => ord.is_eq(), b"-ne" => ord.is_ne(), b"-gt" => ord.is_gt(), b"-lt" => ord.is_lt(), b"-ge" => ord.is_ge(), _ => ord.is_le() }
            }
        }
    }
    fn unary(&mut self) -> bool {
        let a = self.take();
        let [b'-', c] = *a else { self.missing() };
        if !b"bcdefghkLNOGprSstuwxnz".contains(&c) { die(2, &[&q(a), b": unary operator expected"]) }
        let x = self.take();
        match c {
            b'n' => return !x.is_empty(), b'z' => return x.is_empty(),
            b't' => {
                let n = integer(x);
                let fd = n.digits.iter().fold(0i32, |v, b| v.saturating_mul(10).saturating_add((b - b'0') as i32));
                return !n.neg && unsafe { sys::isatty(fd) == 1 };
            }
            b'r' | b'w' | b'x' => {
                let mode = match c { b'r' => 4, b'w' => 2, _ => 1 };
                return unsafe { sys::faccessat(-100, sys::cstr(x).as_ptr(), mode, 0x200) == 0 };
            }
            _ => {}
        }
        let Some(s) = sys::do_stat(x, !matches!(c, b'h' | b'L')) else { return false };
        let kind = s.mode & sys::S_IFMT;
        match c {
            b'b' => kind == 0o060000, b'c' => kind == 0o020000, b'd' => kind == sys::S_IFDIR,
            b'f' => kind == sys::S_IFREG, b'h' | b'L' => kind == 0o120000, b'p' => kind == sys::S_IFIFO, b'S' => kind == 0o140000,
            b'g' => s.mode & 0o2000 != 0, b'u' => s.mode & 0o4000 != 0, b'k' => s.mode & 0o1000 != 0,
            b'O' => s.uid == unsafe { sys::geteuid() }, b'G' => s.gid == unsafe { sys::getegid() },
            b'N' => (s.mtime, s.mtimensec) > (s.atime, s.atimensec),
            b's' => s.size > 0, _ => true,
        }
    }
}
