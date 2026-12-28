use super::*;
use bare::regex::{Mode, Regex, Syn, Whole};

#[derive(Default)]
pub(super) struct Format {
    pub terse: bool, pub silent: bool, pub numeric: bool, pub parent: bool, pub group: bool,
    pub links: bool, pub flags: u8, pub size: bool, pub offset: bool, pub human: bool,
    pub states: bool, pub queues: bool, no_inet: bool, addresses: bool, ports: bool,
    pub width: usize, pub digits: usize, pub fields: u128,
}
impl Format {
    pub fn field(&self, c: u8) -> bool { self.fields & (1 << c) != 0 }
    pub fn table(&self) -> bool { !self.terse && self.fields == 0 }
    pub fn inet(&self) -> bool { !self.no_inet && (self.addresses && self.ports || !self.table() && !self.field(b'n')) }
    pub fn labels_only(&self) -> bool {
        self.terse || !self.table() && !b"adDGiklnorPsStT".iter().any(|&c| self.field(c))
    }
    pub fn process_only(&self) -> bool { !self.field(b'f') && self.labels_only() }
    fn add_fields(&mut self, s: &[u8]) -> Option<()> {
        const ALL: &[u8] = b"acdfDGikKlLmMnopPgRsStuTZ";
        let all = matches!(s, b"" | b"0");
        self.fields |= 1 << b'p';
        for &c in s.iter().chain(if all { ALL } else { b"" }) {
            if !ALL.contains(&c) && !matches!(c, b'0' | b'r') { return None; }
            self.fields |= 1 << c;
            if c == b'G' { self.flags = b'G'; }
            if c == b'T' { self.states = true; self.queues = true; }
            if c == b'o' && !all { self.offset = true; }
        }
        Some(())
    }
}

#[derive(Default)]
struct Ids {
    // None in the index means an exclusion. Keep inclusions in diagnostic order.
    index: BTreeMap<u32, Option<usize>>,
    wanted: Vec<(u32, Arg, bool)>,
    named: bool,
}
impl Ids {
    fn parse(&mut self, s: Arg, mut user: Option<&mut ids::Names>) -> Option<()> {
        for word in s.split(|&c| c == b',') {
            let arg = word.strip_prefix(b"^").unwrap_or(word);
            let exclude = word != arg;
            let (n, name) = match number(arg) {
                Some(n) if user.is_some() || n <= i32::MAX as u32 => (n, &b""[..]),
                None if !arg.is_empty() => (user.as_deref_mut()?.account(arg, false)?.uid, arg),
                _ => return None,
            };
            self.named |= !name.is_empty();
            if let Some(pos) = self.index.get(&n) {
                if exclude != pos.is_none() { return None; }
                continue;
            }
            self.index.insert(n, (!exclude).then_some(self.wanted.len()));
            if !exclude { self.wanted.push((n, name, false)); }
        }
        Some(())
    }
    fn diagnostics(&self, out: &mut cli::Out, what: &[u8]) {
        for &(n, name, seen) in &self.wanted {
            if seen { continue; }
            let b = &mut out.buf;
            b.extend(b"lsof: ");
            if name.is_empty() {
                b.extend(what); b.extend(b" not located: "); num(b, n as u64);
            } else {
                b.extend(b"login name (UID "); num(b, n as u64); b.extend(b") not located: "); b.extend(name);
            }
            out.put(b"\n");
        }
    }
    fn any(&self) -> bool { !self.wanted.is_empty() }
    fn missing(&self) -> bool { self.wanted.iter().any(|&(_, _, seen)| !seen) }
    fn excludes(&self, n: u32) -> bool { self.index.get(&n) == Some(&None) }
    fn select(&mut self, n: u32) -> bool {
        let Some(&Some(i)) = self.index.get(&n) else { return false };
        self.wanted[i].2 = true;
        true
    }
}

#[derive(Default)]
struct Commands {
    names: Vec<(Arg, bool, bool)>,
    patterns: Vec<(Regex, bool)>,
    include: bool,
}
impl Commands {
    fn add(&mut self, s: Arg) -> Option<()> {
        if s.starts_with(b"/") {
            let end = rt::memrchr(s, b'/')?;
            let flags = &s[end + 1..];
            if end == 0 || !matches!(flags, b"" | b"b" | b"x" | b"i" | b"bi" | b"ib" | b"ix" | b"xi") { return None; }
            let mode = Mode { utf8: locale::cur(0).utf8, coll: if locale::cur(1).iso { locale::Coll::Iso } else { locale::Coll::Code }, icase: flags.contains(&b'i') };
            let syn = if flags.contains(&b'b') { Syn::Bre } else { Syn::Posix };
            self.patterns.push((Regex::any(&[&s[1..end]], mode, syn, Whole::No).ok()?, false));
            self.include = true;
        } else {
            let name = s.strip_prefix(b"^").unwrap_or(s);
            let exclude = name != s;
            if name.is_empty() || name.len() > 15 || self.names.iter().any(|&(n, x, _)| n == name && x != exclude) { return None; }
            self.names.push((name, exclude, false));
            self.include |= !exclude;
        }
        Some(())
    }
    fn select(&mut self, name: &[u8]) -> Option<bool> {
        if self.names.iter().any(|&(s, exclude, _)| exclude && name.starts_with(s)) { return None; }
        for (s, _, found) in self.names.iter_mut().rev() {
            if name.starts_with(s) { *found = true; return Some(true); }
        }
        for (re, found) in &mut self.patterns {
            if re.find(name, 0).is_some() { *found = true; return Some(true); }
        }
        Some(false)
    }
}

#[derive(Default)]
struct Descriptors {
    named: Vec<Arg>, ranges: Vec<(u32, u32)>, exclude: Option<bool>,
}
impl Descriptors {
    fn add(&mut self, s: Arg) -> Option<()> {
        for word in s.split(|&c| c == b',') {
            let fd = word.strip_prefix(b"^").unwrap_or(word);
            let neg = fd != word;
            if self.exclude.replace(neg).is_some_and(|prev| prev != neg) { return None; }
            match fd {
                b"cwd" | b"rtd" | b"txt" | b"mem" | b"DEL" | b"NOFD" | b"ctty" | b"err" |
                b"fp" | b"ltx" | b"m86" | b"mmap" | b"pd" | b"twd" | b"v86" => {
                    if !self.named.contains(&fd) { self.named.push(fd); }
                }
                b"fd" => self.ranges.push((0, u32::MAX)),
                _ => {
                    let mut r = fd.splitn(2, |&c| c == b'-');
                    let a = number(r.next()?)?;
                    let b = if let Some(end) = r.next() { number(end).filter(|&n| n > a)? } else { a };
                    if b > i32::MAX as u32 { return None; }
                    self.ranges.push((a, b));
                }
            }
        }
        Some(())
    }
    fn matches(&self, fd: Fd) -> bool {
        let yes = match fd {
            Fd::Named(n) => self.named.contains(&n),
            Fd::Number(n) => in_ranges(&self.ranges, n),
        };
        self.exclude == Some(!yes)
    }
}

#[derive(Default)]
pub(super) struct Options {
    pid: Ids, pgid: Ids, uid: Ids, cmd: Commands, fds: Descriptors,
    pub net: sockets::Selection,
    pub operands: Vec<Arg>, pub dirs: Vec<(Arg, bool)>, pub filesystem: Option<bool>,
    pub links: Option<u32>, pub and: bool, pub quiet: bool, pub verbose: bool,
    pub tasks: bool, pub select_tasks: bool, found_tasks: bool,
}

impl Options {
    pub fn parse(args: &[Arg], users: &mut ids::Names) -> Option<(Self, Format)> {
        let mut o = Self::default();
        let mut f = Format { width: 9, digits: 8, states: true, ..Format::default() };
        let mut skip_tasks = false;
        let mut i = 1;
        while let Some(&word) = args.get(i) {
            if word == b"--" { i += 1; break; }
            let [sign @ (b'+' | b'-'), tail @ ..] = word else { break };
            let plus = *sign == b'+';
            let mut rest = tail;
            if rest.is_empty() { return None; }
            i += 1;
            while let Some((&c, tail)) = rest.split_first() {
                rest = tail;
                let value = if rest.is_empty() {
                    args.get(i).copied().filter(|arg| !matches!(arg.first(), Some(b'-' | b'+')))
                } else { Some(rest) };
                let mut take = || {
                    if rest.is_empty() { i += 1; } else { rest = &[]; }
                    value.filter(|s| !s.is_empty())
                };
                match c {
                    b'a' => o.and = true,
                    b'Q' => o.quiet = true,
                    b'V' => o.verbose = true,
                    b't' => { f.terse = true; f.silent = true; }
                    b'R' => f.parent = true,
                    b'l' => f.numeric = true,
                    b'H' => f.human = true,
                    b'n' => f.addresses = true,
                    b'P' => f.ports = true,
                    b'X' => f.no_inet = true,
                    b'O' => (),
                    b'i' if !plus => o.net.internet(if value.is_some() { take()? } else { b"" })?,
                    b'U' if !plus => o.net.unix = true,
                    b'T' if !plus => {
                        let flags = if value.is_some() { take()? } else { b"" };
                        if !matches!(flags, b"" | b"s" | b"q" | b"qs" | b"sq") { return None; }
                        f.states = flags.contains(&b's');
                        f.queues = flags.contains(&b'q');
                    }
                    b'w' => f.silent = !plus,
                    b'K' => {
                        skip_tasks = value.is_some();
                        if skip_tasks && take()? != b"i" { return None; }
                        o.select_tasks = !skip_tasks;
                    }
                    b'c' if plus => {
                        let n = number(take()?).filter(|&n| n <= 15)?;
                        f.width = if n == 0 { usize::MAX } else { (n as usize).max(7) };
                    }
                    b'c' => o.cmd.add(take()?)?,
                    b'u' => o.uid.parse(take()?, Some(users))?,
                    b'p' => o.pid.parse(take()?, None)?,
                    b'g' => {
                        f.group = true;
                        if value.is_some() { o.pgid.parse(take()?, None)?; }
                    }
                    b'd' if !plus => o.fds.add(take()?)?,
                    b'd' | b'D' if plus => o.dirs.push((take()?, c == b'D')),
                    b'L' | b'o' => {
                        let n = if value.is_some_and(|v| v.first().is_some_and(u8::is_ascii_digit)) { Some(number(take()?)?) } else { None };
                        if c == b'L' {
                            f.links = plus;
                            if !plus && n.is_some() { return None; }
                            if o.links.is_some() || n.is_some() { o.links = Some(n.unwrap_or(0)); }
                        } else if let Some(n) = n { f.digits = i32::try_from(n).ok()? as usize; } else { f.offset = true; }
                    }
                    b's' if value.is_none() => f.size = true,
                    b's' if !plus => o.net.states(take()?)?,
                    b'f' => if value.is_none() { o.filesystem = Some(plus); } else {
                        for &flag in take()? {
                            if !matches!(flag, b'g' | b'G') { return None; }
                            f.flags = if plus { flag } else { 0 };
                        }
                    },
                    b'F' => f.add_fields(if value.is_some() { take()? } else { b"" })?,
                    _ => return None,
                }
            }
        }
        if f.terse && f.fields != 0 || f.size && f.offset { return None; }
        if (!f.numeric && (f.table() || f.field(b'L')) || o.uid.named) && !local_accounts() { return None; }
        o.operands.extend_from_slice(&args[i..]);
        if o.net.inet() && !f.inet() { return None; }
        if o.net.state_filter() && (!o.net.inet() || !o.and && (o.process_filters() || o.select_tasks ||
            o.links.is_some() || o.fds.exclude.is_some() || o.net.unix || o.path_filter())) { return None; }
        merge_ranges(&mut o.fds.ranges);
        let all = !o.process_filters() && !o.file_filters() && !o.select_tasks;
        if o.and && all { return None; }
        o.tasks = o.select_tasks || all && !skip_tasks;
        Some((o, f))
    }

    pub fn missing(&self, paths: &Paths) -> Option<bool> {
        let regex = self.cmd.patterns.iter().any(|(_, seen)| !seen);
        if regex && self.verbose { return None; }
        Some(regex || !paths.complete() || self.net.missing() || self.select_tasks && !self.found_tasks ||
            self.cmd.names.iter().any(|t| !t.2) || self.pid.missing() || self.other_ids_missing())
    }
    pub fn diagnostics(&self, paths: &Paths) {
        let mut out = cli::Out::new();
        for &(name, _, seen) in self.cmd.names.iter().rev() {
            if !seen { out.put(b"lsof: command not located: "); out.put(name); out.put(b"\n"); }
        }
        paths.missing(&mut out);
        self.net.diagnostics(&mut out);
        self.pid.diagnostics(&mut out, b"process ID");
        if self.select_tasks && !self.found_tasks { out.put(b"lsof: no tasks located\n"); }
        self.pgid.diagnostics(&mut out, b"process group ID");
        self.uid.diagnostics(&mut out, b"user ID");
        out.flush();
    }
    pub fn proc_only(&self, fmt: &Format) -> bool { fmt.process_only() && !self.file_filters() }
    pub fn no_targets(&self) -> bool {
        self.quiet && !self.verbose && !self.operands.is_empty() &&
            (self.and || !self.process_filters() && !self.select_tasks && !self.net.active() && self.links.is_none() && self.fds.exclude.is_none())
    }
    pub fn path_filter(&self) -> bool { !self.operands.is_empty() || !self.dirs.is_empty() }
    fn local_filters(&self) -> bool { self.fds.exclude.is_some() || self.links.is_some() || self.path_filter() }
    fn file_filters(&self) -> bool { self.net.active() || self.local_filters() }
    pub fn sockets_only(&self, all: bool) -> bool {
        !all && self.net.active() && (self.and || !self.local_filters())
    }
    fn process_filters(&self) -> bool { self.pid.any() || self.pgid.any() || self.uid.any() || self.cmd.include }
    pub fn direct(&self) -> Option<Vec<u32>> {
        if !self.pid.any() || !self.and && (self.uid.any() || self.pgid.any() || self.file_filters() || self.cmd.include || self.select_tasks) { return None; }
        Some(self.pid.index.iter().filter_map(|(&pid, i)| i.map(|_| pid)).collect())
    }
    pub fn other_ids_missing(&self) -> bool { self.pgid.missing() || self.uid.missing() }
    pub fn skip(&self, pid: u32, uid: u32) -> bool {
        self.pid.excludes(pid) || self.uid.excludes(uid) ||
            self.uid.any() && !self.uid.index.contains_key(&uid) && !self.pid.any() && !self.pgid.any() &&
            (self.and || !self.cmd.include && !self.file_filters() && !self.select_tasks)
    }
    // Exclusions precede all positive searches. Record an ID hit even if another ANDed term fails.
    pub fn process(&mut self, p: &Process, has_tasks: bool) -> Option<(bool, bool)> {
        if self.pgid.excludes(p.pgid) { return None; }
        let a = self.pid.select(p.pid);
        let b = self.pgid.select(p.pgid);
        let c = self.uid.select(p.uid);
        if self.and && (!a && self.pid.any() || !b && self.pgid.any() || !c && self.uid.any()) { return None; }
        if self.and && self.select_tasks && !has_tasks { return None; }
        let d = self.cmd.select(p.command)?;
        if self.and && self.cmd.include && !d { return None; }
        self.found_tasks |= has_tasks;
        let all = if self.and { !self.file_filters() } else { a || b || c || d || !self.process_filters() && !self.file_filters() && !self.select_tasks };
        let main = all || self.file_filters();
        (main || self.select_tasks && has_tasks).then_some((main, all))
    }
    // Small descriptor sets can be looked up without walking the process's entire fd directory.
    pub fn direct_fds(&self, all: bool) -> Option<impl Iterator<Item = u32> + '_> {
        if all || self.net.missing() || !self.and && (self.net.active() || self.links.is_some() || self.path_filter()) { return None; }
        let ranges = &self.fds.ranges;
        let direct = match self.fds.exclude? {
            true if ranges == &[(0, u32::MAX)] => &ranges[..0],
            false if ranges.len() <= 16 && ranges.iter().map(|&(a, b)| b as u64 - a as u64 + 1).sum::<u64>() <= 16 => ranges,
            _ => return None,
        };
        Some(direct.iter().flat_map(|&(a, b)| a..=b))
    }
    pub fn fd(&self, fd: Fd, all: bool) -> bool {
        let socket = self.net.active() && matches!(fd, Fd::Number(_));
        all || if self.and { (!self.net.active() || socket) && (self.fds.exclude.is_none() || self.fds.matches(fd)) }
            else { socket || self.fds.matches(fd) || self.path_filter() || self.links.is_some() }
    }
    pub fn file(&self, f: &File, all: bool, matched: bool, network: bool) -> bool {
        let links = self.links.is_some_and(|n| f.links.is_some_and(|k| k < n));
        let path = self.path_filter();
        all || if self.and { (!path || matched) && (self.links.is_none() || links) &&
            (!self.net.active() || network && !(self.net.unix && self.net.inet())) && self.fd(f.fd, false) }
            else { network || matched || links || self.fds.matches(f.fd) }
    }
}
