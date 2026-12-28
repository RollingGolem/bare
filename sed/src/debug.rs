// The listing and the execution trace use the same canonical commands.
use crate::parse::*;
use bare::{locale, num, prelude::*, regex::Caps, sys};

pub struct Trace { lines: Vec<Vec<u8>>, indent: usize, pub dest: usize }
impl Trace {
    pub fn new(s: &Script, dest: usize) -> Result<Box<Self>, i32> {
        let mut trace = Box::new(Self { lines: s.cmds.iter().map(|c| command(c, s)).collect(), indent: 0, dest });
        let mut listing = b"SED PROGRAM:\n".to_vec();
        for (k, c) in s.cmds.iter().enumerate() {
            listing.extend(b"  ");
            trace.show(k, &c.act, &mut listing);
        }
        sys::write_all(1, &listing)?;
        Ok(trace)
    }
    pub fn evaluated(&mut self, k: usize) {
        // After the first execution GNU displays the shell string's terminating NUL.
        let line = &mut self.lines[k];
        let n = line.len();
        line[n - 2] = 0;
    }
    pub fn show(&mut self, k: usize, act: &Do, out: &mut Vec<u8>) {
        if matches!(act, Do::Close) { self.indent = self.indent.saturating_sub(2); }
        out.resize(out.len() + self.indent, b' ');
        out.extend(&self.lines[k]);
        if matches!(act, Do::Open(_)) { self.indent += 2; }
    }
}

fn number(o: &mut Vec<u8>, n: usize) { o.extend(num::digits(n as u64, &mut [0; 20])); }
fn escape(o: &mut Vec<u8>, s: &[u8], regex: bool) {
    for &c in s {
        match c {
            b'/' if regex => o.extend(b"\\/"),
            b'\\' => o.extend(b"\\\\"),
            7 => o.extend(b"\\a"), 9 => o.extend(b"\\t"), 10 => o.extend(b"\\n"),
            11 => o.extend(b"\\v"), 12 => o.extend(b"\\f"), 13 => o.extend(b"\\r"),
            32..=126 => o.push(c),
            _ => {
                // GNU prints a signed byte extended to unsigned int.
                if c >= 128 { o.extend(b"\\o37777777"); } else { o.extend(b"\\o"); }
                o.extend([b'0' + ((c as i8 >> 6) as u8 & 7), b'0' + (c >> 3 & 7), b'0' + (c & 7)]);
            }
        }
    }
}
pub fn input(o: &mut Vec<u8>, name: &[u8], n: usize, space: &[u8]) {
    o.extend(b"INPUT:   '"); o.extend(name); o.extend(b"' line "); number(o, n); o.push(b'\n');
    pattern(o, space);
}
pub fn pattern(o: &mut Vec<u8>, s: &[u8]) { o.extend(b"PATTERN: "); escape(o, s, false); o.push(b'\n'); }
pub fn hold(o: &mut Vec<u8>, s: &[u8]) { o.extend(b"HOLD:    "); escape(o, s, false); o.push(b'\n'); }
pub fn registers(o: &mut Vec<u8>, text: &[u8], caps: &Caps) {
    o.extend(b"MATCHED REGEX REGISTERS\n");
    for (i, m) in caps.iter().enumerate() {
        let Some((a, b)) = *m else { break };
        o.extend(b"  regex["); number(o, i); o.extend(b"] = "); number(o, a); o.push(b'-'); number(o, b);
        o.extend(b" '"); o.extend(&text[a..b]); o.extend(b"'\n");
    }
}

fn regex(o: &mut Vec<u8>, s: &Script, r: Option<usize>, sub: Option<&Subst>) {
    let (re, icase, multi) = r.map(|r| {
        let k = &s.keys[r];
        (k.display.as_deref().unwrap_or(&k.bytes), k.icase, k.multi)
    }).unwrap_or_default();
    o.push(b'/'); escape(o, re, true); o.push(b'/');
    if let Some(sub) = sub {
        let (mut mode, mut lasting) = (b'E', b'E');
        for (i, p) in sub.parts.iter().enumerate() {
            let more = i + 1 < sub.parts.len();
            match p {
                Part::Text(t) => o.extend(t),
                Part::Case(c) => {
                    if more && *c != mode { o.extend([b'\\', *c]); }
                    mode = *c;
                    if c.is_ascii_uppercase() { lasting = *c; }
                }
                Part::Group(n) => {
                    if *n == 0 { o.push(b'&'); } else { o.push(b'\\'); number(o, *n); }
                    if more && mode != lasting { o.extend([b'\\', lasting]); mode = lasting; }
                }
            }
        }
        o.push(b'/');
        if icase { o.push(b'i'); }
        if multi { o.push(b'm'); }
        if sub.global { o.push(b'g'); }
        if sub.eval { o.push(b'e'); }
        if sub.print != 0 { o.push(b'p'); }
        if sub.nth != 0 { number(o, sub.nth); }
        if let Some(i) = sub.file { o.push(b'w'); o.extend(&s.files[i]); }
    } else {
        if icase { o.push(b'I'); }
        if multi { o.push(b'M'); }
    }
}

fn step(o: &mut Vec<u8>, f: usize, n: usize) { number(o, f); o.push(b'~'); number(o, n); }
fn command(c: &Cmd, s: &Script) -> Vec<u8> {
    let mut o = vec![];
    if let Some(a) = c.a {
        match a {
            Addr::Line(n) => number(&mut o, n), Addr::Step(f, n) => step(&mut o, f, n),
            Addr::Last => o.push(b'$'), Addr::Zero => o.push(b'0'), Addr::Re(r) => regex(&mut o, s, r, None),
        }
    }
    if let Some(to) = c.to {
        o.push(b',');
        match to {
            To::Line(n) => number(&mut o, n), To::Step(f, n) => step(&mut o, f, n),
            To::Last => o.push(b'$'), To::Re(r) => regex(&mut o, s, r, None),
            To::Plus(0) | To::Multiple(0) => o.extend(b"[ADDR-NULL]"),
            To::Plus(n) => { o.push(b'+'); number(&mut o, n); }
            To::Multiple(n) => { o.push(b'~'); number(&mut o, n); }
        }
    }
    if c.not { o.push(b'!'); }
    if c.a.is_some() { o.push(b' '); }
    use Do::*;
    o.push(match &c.act {
        Open(_) => b'{', Close => b'}', Append(_) => b'a', Insert(_) => b'i', Change(_) => b'c',
        Branch(_) => b'b', Test(_) => b't', TestNot(_) => b'T', Delete => b'd', DeleteFirst => b'D',
        Eval(_) => b'e', Name => b'F', Get => b'g', GetAdd => b'G', Hold => b'h', HoldAdd => b'H',
        List(_) => b'l', Next => b'n', NextAdd => b'N', Print => b'p', PrintFirst => b'P',
        Quit(_) => b'q', QuitNow(_) => b'Q', Read(..) => b'r', ReadLine(_) => b'R', Subst(_) => b's',
        Write(_) => b'w', WriteFirst(_) => b'W', Swap => b'x', Map(_) => b'y', Zap => b'z', Number => b'=', Label(_) => b':',
    });
    match &c.act {
        Append(t) | Insert(t) | Change(t) => { o.push(b'\\'); o.extend(t); }
        Label(i) => o.extend(&s.labels[*i].0),
        Branch(t) | Test(t) | TestNot(t) => if let Some(Cmd { act: Label(i), .. }) = s.cmds.get(*t) {
            o.push(b' '); o.extend(&s.labels[*i].0);
        }
        Eval(t) => { o.push(b' '); o.extend(t); if !t.is_empty() { o.push(b'\n'); } }
        List(Some(n)) | Quit(Some(n)) | QuitNow(Some(n)) => { o.push(b' '); number(&mut o, *n); }
        Read(f, _) => { o.push(b' '); o.extend(f); }
        ReadLine(i) => { o.push(b' '); o.extend(&s.inputs[*i]); }
        Write(i) | WriteFirst(i) => o.extend(&s.files[*i]),
        Subst(sub) => regex(&mut o, s, sub.re, Some(sub)),
        Map(m) => {
            o.push(b'/');
            if locale::cur(0).utf8 {
                for &c in &m.from { locale::push_utf8(&mut o, c); }
                o.push(b'/');
                for t in &m.to { o.extend(t); }
            } else if let Some(table) = &m.bytes {
                let pairs = table.iter().enumerate().filter(|&(i, b)| i != *b as usize);
                o.extend(pairs.clone().map(|(i, _)| i as u8));
                o.push(b'/');
                o.extend(pairs.map(|(_, &b)| b));
            }
            o.push(b'/');
        }
        _ => {}
    }
    o.push(b'\n');
    o
}
