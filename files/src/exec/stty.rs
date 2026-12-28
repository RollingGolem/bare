use super::*;

const INPUT: usize = 0;
const OUTPUT: usize = 1;
const CONTROL: usize = 2;
const LOCAL: usize = 3;
const BAUD: u32 = 0x100f;
const SPEEDS: &[u32] = &[
    0, 50, 75, 110, 134, 150, 200, 300, 600, 1200, 1800, 2400, 4800, 9600, 19200, 38400,
    0, 57600, 115200, 230400, 460800, 500000, 576000, 921600, 1000000, 1152000, 1500000,
    2000000, 2500000, 3000000, 3500000, 4000000,
];

// The terminal driver has 19 control bytes. GNU's saved format has 32.
#[derive(Clone, Copy, PartialEq)]
#[repr(C)]
struct Term<const N: usize> {
    flags: [u32; 4], line: u8, cc: [u8; N], speed: [u32; 2],
}
impl<const N: usize> Default for Term<N> {
    fn default() -> Self { Self { flags: [0; 4], line: 0, cc: [0; N], speed: [0; 2] } }
}
type State = Term<32>;
type Kernel = Term<19>;
const _: () = assert!(size_of::<Kernel>() == 44);

#[derive(Default)]
struct Device {
    path: Option<Arg>,
    output: String,
    write_error: Option<i32>,
}
impl Device {
    fn label(&self) -> Vec<u8> { prefix(self.path.unwrap_or(b"standard input")) }
    // GNU flushes queries on a tty, or after applying the settings when redirected.
    fn query(&mut self, value: String) {
        if self.output.is_empty() && sys::isatty(1) != 0 { write(value.as_bytes()); }
        else {
            self.output.push_str(&value);
            if self.output.len() >= 4096 { self.flush(); }
        }
    }
    fn flush(&mut self) {
        if let Err(e) = sys::write_all(1, self.output.as_bytes()) { self.write_error = Some(e); }
        self.output.clear();
    }
    fn check(e: Option<i32>) {
        if let Some(e) = e {
            if e == 9 { die(1, &[b"write error: ", &sys::strerr(e)]); }
            die(1, &[b"write error"]);
        }
    }
    fn fail(&self, msg: &[&[u8]]) -> ! {
        let error = sys::write_all(1, self.output.as_bytes()).err();
        say(msg);
        Self::check(error.or(self.write_error));
        cli::exit(1)
    }
    fn error(&self, e: i32) -> ! { self.fail(&[&self.label(), b": ", &sys::strerr(e)]) }
    fn open(&self) {
        let Some(path) = self.path else { return };
        // A serial port may wait for carrier detect unless opened nonblocking.
        let fd = sys::open(&path, 0o4000 | 0o400, 0); // O_NONBLOCK | O_NOCTTY
        if fd < 0 { self.error(sys::errno()); }
        if fd != 0 {
            if sys::dup2(fd, 0) < 0 { self.error(sys::errno()); }
            sys::close(fd);
        }
        let flags = sys::fcntl(0, 3, 0);
        if flags < 0 || sys::fcntl(0, 4, flags & !0o4000) < 0 { self.error(sys::errno()); }
    }
    fn result(&self, r: i32) { if r < 0 { self.error(-r); } }
    fn termios(&self, data: &mut Kernel, set: Option<bool>) {
        // TCGETS2, TCSETS2 or TCSETSW2 all pass the kernel's 44-byte termios2.
        let op = match set { None => 0x802c542a, Some(drain) => 0x402c542b + drain as usize };
        self.result(unsafe { rt::call(16, 0, op, data as *mut Kernel as usize, 0, 0, 0) as i32 });
    }
    fn window(&self) -> [u16; 4] {
        let mut w = [0u16; 4];
        self.result(sys::winsize(0, &mut w));
        w
    }
    fn get(&self) -> State {
        let mut k = Kernel::default();
        self.termios(&mut k, None);
        let mut t = State { flags: k.flags, line: k.line, cc: [0; 32], speed: k.speed };
        t.cc[..19].copy_from_slice(&k.cc);
        // libc expands an implicit input rate and encodes standard rates in c_cflag.
        for (i, n) in k.speed.into_iter().enumerate() { t.baud(i, n); }
        t
    }
    fn set(&mut self, t: State, drain: bool, debug: bool) {
        let mut k = Kernel { flags: t.flags, line: t.line, cc: t.cc[..19].try_into().unwrap(), speed: t.speed };
        // A saved word restores the baud codes, but does not carry numeric rates.
        for (i, shift) in [16, 0].into_iter().enumerate() {
            let code = (k.flags[CONTROL] >> shift) & BAUD;
            if code == 0x1000 {
                k.flags[CONTROL] = (k.flags[CONTROL] & !(BAUD << shift)) | (baud_code(k.speed[i]) << shift);
            } else {
                k.speed[i] = SPEEDS[((code & 15) | (code >> 8)) as usize];
            }
        }
        if k.speed[0] == k.speed[1] { k.flags[CONTROL] &= !(BAUD << 16); }
        self.termios(&mut k, Some(drain));
        let actual = self.get();
        if t != actual {
            if debug {
                self.flush();
                say(&[b"indx: mode: actual mode"]);
                for (i, (a, b)) in t.bytes().into_iter().zip(actual.bytes()).enumerate() {
                    say(&[format!("0x{i:02x}, 0x{a:02x}: 0x{b:02x}{}", if a == b { "" } else { " *" }).as_bytes()]);
                }
            }
            self.fail(&[&self.label(), b": unable to perform all requested operations"]);
        }
    }
}

#[derive(Clone, Copy)]
enum Rule { Keep, On, Off, Number(u8) }
use Rule::*;
struct Mode(&'static str, u32, Rule);
impl Mode {
    fn sane(&self) -> Option<u32> {
        match self.2 { Keep | Number(5) => None, On => Some(self.1), _ => Some(0) }
    }
}
// Display order, bit field, and what "sane" does with it.
const GROUPS: &[(usize, &[Mode])] = &[
    (CONTROL, &[
        Mode("parenb", 0x100, Keep), Mode("parodd", 0x200, Keep), Mode("cmspar", 0x40000000, Keep),
        Mode("cs", 0x30, Number(5)), Mode("hupcl", 0x400, Keep), Mode("cstopb", 0x40, Keep),
        Mode("cread", 0x80, On), Mode("clocal", 0x800, Keep), Mode("crtscts", 0x80000000, Keep),
    ]),
    (INPUT, &[
        Mode("ignbrk", 1, Off), Mode("brkint", 2, On), Mode("ignpar", 4, Keep), Mode("parmrk", 8, Keep),
        Mode("inpck", 16, Keep), Mode("istrip", 32, Keep), Mode("inlcr", 64, Off), Mode("igncr", 128, Off),
        Mode("icrnl", 0x100, On), Mode("ixon", 0x400, Keep), Mode("ixoff", 0x1000, Off), Mode("iuclc", 0x200, Off),
        Mode("ixany", 0x800, Off), Mode("imaxbel", 0x2000, On), Mode("iutf8", 0x4000, Off),
    ]),
    (OUTPUT, &[
        Mode("opost", 1, On), Mode("olcuc", 2, Off), Mode("ocrnl", 8, Off), Mode("onlcr", 4, On),
        Mode("onocr", 16, Off), Mode("onlret", 32, Off), Mode("ofill", 64, Off), Mode("ofdel", 128, Off),
        Mode("nl", 0x100, Number(0)), Mode("cr", 0x600, Number(0)), Mode("tab", 0x1800, Number(0)),
        Mode("bs", 0x2000, Number(0)), Mode("vt", 0x4000, Number(0)), Mode("ff", 0x8000, Number(0)),
    ]),
    (LOCAL, &[
        Mode("isig", 1, On), Mode("icanon", 2, On), Mode("iexten", 0x8000, On), Mode("echo", 8, On),
        Mode("echoe", 16, On), Mode("echok", 32, On), Mode("echonl", 64, Off), Mode("noflsh", 128, Off),
        Mode("xcase", 4, Off), Mode("tostop", 0x100, Off), Mode("echoprt", 0x400, Off), Mode("echoctl", 0x200, On),
        Mode("echoke", 0x800, On), Mode("flusho", 0x1000, Off), Mode("extproc", 0x10000, Off),
    ]),
];

// Name, index in c_cc and default value.
const CHARS: &[(&str, usize, u8)] = &[
    ("intr", 0, 3), ("quit", 1, 28), ("erase", 2, 127), ("kill", 3, 21), ("eof", 4, 4), ("eol", 11, 0),
    ("eol2", 16, 0), ("swtch", 7, 0), ("start", 8, 17), ("stop", 9, 19), ("susp", 10, 26), ("rprnt", 12, 18),
    ("werase", 14, 23), ("lnext", 15, 22), ("discard", 13, 15), ("min", 6, 1), ("time", 5, 0),
];

fn unsigned(s: &[u8], suffix: bool) -> Option<u128> {
    let t = trim(s);
    let t = t.strip_prefix(b"+").unwrap_or(t);
    let (radix, digits) = match t {
        [b'0', b'x' | b'X', rest @ ..] => (16u32, rest),
        [b'0', b'b' | b'B', rest @ ..] if !rest.is_empty() => (2, rest),
        [b'0', ..] => (8, t),
        _ => (10, t),
    };
    let mut n = 0u128;
    let mut i = 0;
    while i < digits.len() {
        let Some(d) = (digits[i] as char).to_digit(radix) else { break };
        n = n.saturating_mul(radix as u128).saturating_add(d as u128);
        i += 1;
    }
    if i == 0 {
        if !suffix || !matches!(s, b"b" | b"B") { return None; }
        n = 1;
    }
    match &digits[i..] { b"" => Some(n), b"b" if suffix => Some(n.saturating_mul(512)), b"B" if suffix => Some(n.saturating_mul(1024)), _ => None }
}

fn bounded(s: &[u8], max: u64) -> Result<u64, Vec<u8>> {
    let reason: &[u8] = match unsigned(s, true) {
        Some(n) if n <= max as u128 => return Ok(n as u64),
        Some(_) => b": Value too large for defined data type",
        None => b"",
    };
    Err([b"invalid integer argument: ".as_slice(), &quoted(s), reason].concat())
}

fn integer(s: &[u8], max: u64) -> u64 { bounded(s, max).unwrap_or_else(|m| die(1, &[&m])) }

fn character(s: &[u8]) -> u8 {
    match s {
        b"" | b"^-" | b"undef" => 0,
        [c] => *c,
        [b'^', b'?', ..] => 127,
        [b'^', c, ..] => c & 0x9f,
        _ => integer(s, 255) as u8,
    }
}

fn speed(s: &[u8]) -> Option<u32> {
    let s = trim(s);
    match s { b"exta" => return Some(19200), b"extb" => return Some(38400), _ => () }
    let (whole, frac) = rt::memchr(s, b'.').map_or((s, b"".as_slice()), |i| (&s[..i], &s[i + 1..]));
    let mut n = if whole.is_empty() { 0 } else { core::str::from_utf8(whole).ok()?.parse::<u32>().ok()? };
    if let Some((&f, tail)) = frac.split_first() {
        if !frac.iter().all(u8::is_ascii_digit) { return None; }
        if f > b'5' || f == b'5' && (n & 1 != 0 || tail.iter().any(|&c| c != b'0')) { n = n.checked_add(1)?; }
    }
    (n != u32::MAX).then_some(n)
}

fn baud_code(n: u32) -> u32 {
    match SPEEDS.iter().position(|&v| v == n) {
        Some(i) if i < 16 => i as u32,
        Some(i) => 0x1000 + i as u32 - 16,
        None => 0x1000, // BOTHER uses the numeric speed.
    }
}

impl State {
    fn baud(&mut self, index: usize, n: u32) {
        let code = baud_code(n);
        let shift = if index == 0 { 16 } else { 0 };
        self.flags[CONTROL] = self.flags[CONTROL] & !(BAUD << shift) | code << shift;
        self.speed[index] = n;
    }
    fn bytes(&self) -> [u8; 60] {
        let mut buf = [0; 60];
        for (i, f) in self.flags.iter().enumerate() { buf[4*i..4*i+4].copy_from_slice(&f.to_le_bytes()); }
        buf[16] = self.line;
        buf[17..49].copy_from_slice(&self.cc);
        buf[52..56].copy_from_slice(&self.speed[0].to_le_bytes());
        buf[56..].copy_from_slice(&self.speed[1].to_le_bytes());
        buf
    }
    fn restore(&mut self, s: &[u8]) -> Option<()> {
        if s.starts_with(b"-") { return None; }
        let mut fields = s.split(|&c| c == b':');
        let mut value = || {
            let s = trim(fields.next()?);
            let neg = s.starts_with(b"-");
            let s = match s { [b'+' | b'-', rest @ ..] => rest, _ => s };
            let s = s.strip_prefix(b"0x").or_else(|| s.strip_prefix(b"0X")).unwrap_or(s);
            if !s.first()?.is_ascii_hexdigit() { return None; }
            let n = u64::from_str_radix(core::str::from_utf8(s).ok()?, 16).ok()?;
            u32::try_from(if neg { n.wrapping_neg() } else { n }).ok()
        };
        for f in &mut self.flags { *f = value()?; }
        for c in &mut self.cc { *c = u8::try_from(value()?).ok()?; }
        fields.next().is_none().then_some(())
    }
    fn basic(&mut self, name: &[u8], on: bool) -> bool {
        for &(index, modes) in GROUPS {
            for &Mode(key, mask, rule) in modes {
                let value = if let Number(first) = rule {
                    let Some([d]) = name.strip_prefix(key.as_bytes()) else { continue };
                    let Some(n) = d.checked_sub(b'0' + first) else { continue };
                    if !on || n as u32 > mask >> mask.trailing_zeros() { continue; }
                    (n as u32) << mask.trailing_zeros()
                } else {
                    if name != key.as_bytes() { continue; }
                    if on { mask } else { 0 }
                };
                self.flags[index] = (self.flags[index] & !mask) | value;
                return true;
            }
        }
        false
    }
    fn mode(&mut self, s: &[u8]) -> bool {
        let (name, on) = match s { [b'-', n @ ..] => (n, false), _ => (s, true) };
        let name: &[u8] = match name {
            b"hup" => b"hupcl", b"tandem" => b"ixoff", b"crterase" => b"echoe", b"prterase" => b"echoprt",
            b"ctlecho" => b"echoctl", b"crtkill" => b"echoke", _ => name,
        };
        let combo: &[u8] = match (name, on) {
            (b"sane", true) => {
                for &(index, modes) in GROUPS {
                    for m in modes {
                        if let Some(bits) = m.sane() { self.flags[index] = self.flags[index] & !m.1 | bits; }
                    }
                }
                for &(_, index, v) in CHARS { self.cc[index] = v; }
                return true;
            }
            (b"raw", true) | (b"cooked", false) => {
                self.flags[INPUT] = 0;
                self.cc[6] = 1;
                self.cc[5] = 0;
                b"-opost -isig -icanon -xcase"
            }
            (b"raw", false) | (b"cooked", true) => b"brkint ignpar istrip icrnl ixon opost isig icanon",
            (b"evenp" | b"parity", true) => b"parenb -parodd cs7",
            (b"oddp", true) => b"parenb parodd cs7",
            (b"evenp" | b"parity" | b"oddp", false) => b"-parenb cs8",
            (b"nl", true) => b"-icrnl -onlcr",
            (b"nl", false) => b"icrnl -inlcr -igncr onlcr -ocrnl -onlret",
            (b"ek", true) => { self.cc[2] = 127; self.cc[3] = 21; return true; }
            (b"cbreak", _) => return self.basic(b"icanon", !on),
            (b"decctlq", _) => return self.basic(b"ixany", !on),
            (b"pass8", true) => b"-parenb -istrip cs8",
            (b"pass8", false) => b"parenb istrip cs7",
            (b"litout", true) => b"-parenb -istrip -opost cs8",
            (b"litout", false) => b"parenb istrip opost cs7",
            (b"tabs", true) => b"tab0",
            (b"tabs", false) => b"tab3",
            (b"lcase" | b"LCASE", true) => b"xcase iuclc olcuc",
            (b"lcase" | b"LCASE", false) => b"-xcase -iuclc -olcuc",
            (b"crt", true) => b"echoe echoctl echoke",
            (b"dec", true) => {
                self.cc[0] = 3; self.cc[2] = 127; self.cc[3] = 21;
                b"echoe echoctl echoke -ixany"
            }
            _ => return self.basic(name, on),
        };
        combo.split(|&c| c == b' ').all(|a| match a {
            [b'-', k @ ..] => self.basic(k, false),
            _ => self.basic(a, true),
        })
    }
}

struct Lines { text: String, width: usize, used: usize }
impl Lines {
    fn new() -> Self {
        let mut w = [0u16; 4];
        let width = if sys::winsize(1, &mut w) == 0 && w[1] != 0 { w[1] as usize }
            else { rt::getenv(b"COLUMNS").and_then(|s| unsigned(s, false)).filter(|&n| n > 0 && n <= i32::MAX as u128).unwrap_or(80) as usize };
        Self { text: String::new(), width, used: 0 }
    }
    fn line(&mut self) {
        if self.used != 0 { self.text.push('\n'); self.used = 0; }
    }
    fn put(&mut self, s: &str) {
        if self.used + 1 + s.len() > self.width { self.line(); }
        if self.used != 0 { self.text.push(' '); self.used += 1; }
        self.text.push_str(s);
        self.used += s.len();
    }
}

fn visible(c: u8) -> String {
    if c == 0 { return "<undef>".into(); }
    let mut s = String::new();
    if c >= 128 { s.push_str("M-"); }
    match c & 127 {
        127 => s.push_str("^?"),
        n @ 0..32 => { s.push('^'); s.push((n + 64) as char); }
        n => s.push(n as char),
    }
    s
}

impl State {
    fn save(&self) {
        use core::fmt::Write;
        let mut out = String::new();
        for f in self.flags { write!(out, "{f:x}:").unwrap(); }
        for (i, c) in self.cc.iter().enumerate() {
            if i > 0 { out.push(':'); }
            write!(out, "{c:x}").unwrap();
        }
        out.push('\n');
        write(out.as_bytes());
    }
    fn rates(&self, label: bool) -> String {
        let [i, o] = self.speed;
        if i == 0 || i == o {
            if label { format!("speed {o} baud;") } else { format!("{o}\n") }
        } else if label { format!("ispeed {i} baud; ospeed {o} baud;") } else { format!("{i} {o}\n") }
    }
    fn display(&self, dev: &Device, all: bool) {
        let mut l = Lines::new();
        l.put(&self.rates(true));
        if all {
            let [rows, cols, ..] = dev.window();
            l.put(&format!("rows {rows}; columns {cols};"));
        }
        l.put(&format!("line = {};", self.line));
        l.line();
        for &(name, i, normal) in CHARS {
            if i == 5 || i == 6 { continue; }
            if all || self.cc[i] != normal { l.put(&format!("{name} = {};", visible(self.cc[i]))); }
        }
        if all || self.flags[LOCAL] & 2 == 0 { l.put(&format!("min = {}; time = {};", self.cc[6], self.cc[5])); }
        l.line();
        for &(index, modes) in GROUPS {
            for m in modes {
                let bits = self.flags[index] & m.1;
                if !all && m.sane().is_none_or(|n| n == bits) { continue; }
                if let Number(first) = m.2 { l.put(&format!("{}{}", m.0, first as u32 + (bits >> m.1.trailing_zeros()))); }
                else if bits == 0 { l.put(&format!("-{}", m.0)); }
                else { l.put(m.0); }
            }
            l.line();
        }
        write(l.text.as_bytes());
    }
}

fn help() -> i32 {
    let mut out = String::from("Usage: stty [-F DEVICE|--file=DEVICE] [-a|--all|-g|--save|SETTING...]\nShow terminal settings or apply changes. -a shows all, -g saves a restorable word.\n  size, rows N, cols N, columns N, speed, ispeed N, ospeed N, N (baud)\n  line N, min N, time N, [-]drain\nSet a character with CHAR, ^C, a number, or undef.\n ");
    for &(name, i, _) in CHARS { if i != 5 && i != 6 { out.push(' '); out.push_str(name); } }
    out.push_str("\nPrefix switches with - to turn them off.\n");
    for &(_, modes) in GROUPS {
        out.push(' ');
        for &Mode(name, mask, rule) in modes {
            out.push(' '); out.push_str(name);
            if let Number(start) = rule { out.push_str(&format!("[{start}-{}]", start as u32 + (mask >> mask.trailing_zeros()))); }
        }
        out.push('\n');
    }
    out.push_str("  hup tandem crterase prterase ctlecho crtkill\n  sane raw cooked cbreak ek crt dec lcase LCASE evenp oddp parity nl tabs decctlq pass8 litout\n");
    write(out.as_bytes());
    0
}

/// Validate every mode before opening a device. With a device, size and speed
/// queries observe the settings up to their position on the command line.
fn settings(words: &[Option<Arg>], t: &mut State, mut device: Option<&mut Device>) -> (bool, bool) {
    let (mut changed, mut drain) = (false, true);
    let mut iter = words.iter().copied();
    while let Some(item) = iter.next() {
        let Some(a) = item else { continue; };
        let mut next = || iter.next().flatten().unwrap_or_else(|| mistake(&[b"missing argument to ", &quoted(a)]));
        match a {
            b"drain" | b"-drain" => { drain = a == b"drain"; continue; }
            b"size" => {
                if let Some(dev) = device.as_deref_mut() {
                    let [rows, cols, ..] = dev.window();
                    dev.query(format!("{rows} {cols}\n"));
                }
                continue;
            }
            b"speed" => { if let Some(dev) = device.as_deref_mut() { dev.query(t.rates(false)); } continue; }
            b"rows" | b"cols" | b"columns" => {
                let s = next();
                if let Some(dev) = device.as_deref() {
                    let n = bounded(s, i32::MAX as u64).unwrap_or_else(|m| dev.fail(&[&m]));
                    let mut w = dev.window();
                    w[(a != b"rows") as usize] = n as u16;
                    dev.result(sys::set_winsize(0, &w));
                }
                continue;
            }
            b"line" => {
                let s = next();
                let n = integer(s, u64::MAX);
                if n > 255 {
                    if let Some(dev) = device.as_deref_mut() { dev.flush(); }
                    say(&[b"invalid line discipline ", &quoted(s), b": Value too large for defined data type"]);
                }
                else { t.line = n as u8; }
            }
            b"ispeed" | b"ospeed" => {
                let s = next();
                let n = speed(s).unwrap_or_else(|| mistake(&[b"invalid ", a, b" ", &quoted(s)]));
                t.baud((a == b"ospeed") as usize, n);
            }
            _ => {
                let name = if a == b"flush" { b"discard" } else { a };
                if let Some(&(_, i, _)) = CHARS.iter().find(|c| c.0.as_bytes() == name) {
                    let s = next();
                    t.cc[i] = if i == 5 || i == 6 { integer(s, 255) as u8 } else { character(s) };
                } else if let Some(n) = speed(a) {
                    t.baud(0, n); t.baud(1, n);
                } else if !t.mode(a) && !(a.contains(&b':') && t.restore(a).is_some()) {
                    mistake(&[b"invalid argument ", &quoted(a)]);
                }
            }
        }
        changed = true;
    }
    (changed, drain)
}

pub(super) fn run(args: Args) -> i32 {
    let (mut all, mut save, mut debug, mut modes) = (false, false, false, false);
    let mut dev = Device::default();
    let mut words = vec![];
    let mut i = 1;
    while let Some(&a) = args.get(i) {
        i += 1;
        let mut file = None;
        let mut mode = false;
        if a == b"--" {
            if modes { words.extend(args[i - 1..].iter().copied().map(Some)); }
            break;
        } else if let Some(long) = a.strip_prefix(b"--") {
            let (key, v) = rt::memchr(long, b'=').map_or((long, None), |k| (&long[..k], Some(&long[k + 1..])));
            if !key.is_empty() && b"file".starts_with(key) {
                file = v.or_else(|| { let v = args.get(i).copied(); i += 1; v });
                mode = file.is_none();
            } else if v.is_some() { mode = true; }
            else if b"all".starts_with(key) { all = true; }
            else if b"save".starts_with(key) { save = true; }
            else if b"help".starts_with(key) { return help(); }
            else if b"version".starts_with(key) { return info(257, b""); }
            else if b"-debug".starts_with(key) { debug = true; }
            else { mode = true; }
        } else if a.len() > 1 && a[0] == b'-' {
            for (j, c) in a.iter().enumerate().skip(1) {
                match c {
                    b'a' => all = true,
                    b'g' => save = true,
                    b'F' => {
                        file = if j + 1 < a.len() { Some(&a[j + 1..]) } else { let v = args.get(i).copied(); i += 1; v };
                        mode = file.is_none();
                        break;
                    }
                    _ => { mode = true; break; }
                }
            }
        } else { mode = true; }
        if let Some(path) = file {
            if dev.path.replace(path).is_some() { die(1, &[b"only one device may be specified"]); }
        }
        modes |= mode && !matches!(a, b"drain" | b"-drain");
        words.push(mode.then_some(a));
    }
    if all && save { die(1, &[b"the options for verbose and stty-readable output styles are\nmutually exclusive"]); }
    if modes && (all || save) { die(1, &[b"when specifying an output style, modes may not be set"]); }
    if modes { settings(&words, &mut State::default(), None); }
    dev.open();
    let mut state = dev.get();
    if save { state.save(); }
    else if !modes { state.display(&dev, all); }
    else {
        let (changed, drain) = settings(&words, &mut state, Some(&mut dev));
        if changed { dev.set(state, drain, debug); }
        write(dev.output.as_bytes());
        Device::check(dev.write_error);
    }
    0
}
