use super::*;

#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Format { #[default] Text, Raw, Pairs, Json }

#[derive(Default, Clone, Copy)]
pub(super) struct Output {
    pub format: Format,
    pub bytes: bool, pub nohead: bool, pub shell: bool, pub ascii: bool,
    pub notruncate: bool, pub link: bool, pub all: bool, pub list: bool,
    pub columns: Option<Arg>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind { String, Integer, Boolean, Bytes, Array }
use Kind::*;

struct Info { name: Arg, kind: Kind, width: i8, help: Arg }

// Negative width hints align numbers on the right.
macro_rules! columns {
    ($($id:ident $name:literal $kind:ident $width:expr, $help:literal;)+) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        pub(super) enum Col { $($id),+ }
        static INFO: &[Info] = &[$(Info { name: $name, kind: $kind, width: $width, help: $help }),+];
    };
}
columns! {
    Command b"COMMAND" String 15, b"command of the process holding the lock";
    Pid b"PID" Integer -5, b"PID of the process holding the lock";
    Type b"TYPE" String -5, b"kind of lock";
    Size b"SIZE" Bytes -4, b"size of the lock, use <number> if --bytes is given";
    Inode b"INODE" Integer -5, b"inode number";
    MajMin b"MAJ:MIN" String 6, b"major:minor device number";
    Mode b"MODE" String 5, b"lock access mode";
    Mandatory b"M" Boolean 1, b"mandatory state of the lock: 0 (none), 1 (set)";
    Start b"START" Integer -10, b"relative byte offset of the lock";
    End b"END" Integer -10, b"ending offset of the lock";
    Path b"PATH" String 0, b"path of the locked file";
    Blocker b"BLOCKER" Integer 0, b"PID of the process blocking the lock";
    Holders b"HOLDERS" Array 0, b"holders of the lock";
    Target b"TARGET" String 0, b"mountpoint";
    Action b"ACTION" String 10, b"action detected by --poll";
    Avail b"AVAIL" Bytes -5, b"filesystem size available, use <number> if --bytes is given";
    Freq b"FREQ" Integer -1, b"dump(8) period in days [fstab only]";
    FsRoot b"FSROOT" String 0, b"filesystem root";
    FsType b"FSTYPE" String 0, b"filesystem type";
    FsOptions b"FS-OPTIONS" String 0, b"FS specific mount options";
    Id b"ID" Integer -2, b"mount ID";
    InoAvail b"INO.AVAIL" String -5, b"number of available inodes";
    InoTotal b"INO.TOTAL" String -5, b"total number of inodes";
    InoUsed b"INO.USED" String -5, b"number of used inodes";
    InoUse b"INO.USE%" String -3, b"percentage of INO.USED divided by INO.TOTAL";
    Label b"LABEL" String 0, b"filesystem label";
    OldOptions b"OLD-OPTIONS" String 0, b"old mount options saved by --poll";
    OldTarget b"OLD-TARGET" String 0, b"old mountpoint saved by --poll";
    Opts b"OPTIONS" String 0, b"all mount options";
    OptFields b"OPT-FIELDS" String 0, b"optional mount fields";
    Parent b"PARENT" Integer -2, b"mount parent ID";
    PartLabel b"PARTLABEL" String 0, b"partition label";
    PartUuid b"PARTUUID" String 36, b"partition UUID";
    PassNo b"PASSNO" Integer -1, b"pass number on parallel fsck(8) [fstab only]";
    Propagation b"PROPAGATION" String 0, b"VFS propagation flags";
    Space b"SIZE" Bytes -5, b"filesystem size, use <number> if --bytes is given";
    Source b"SOURCE" String 0, b"source device";
    Sources b"SOURCES" Array 0, b"all possible source devices";
    Tid b"TID" Integer -4, b"task ID";
    UniqId b"UNIQ-ID" Integer -10, b"mount 64-bit ID (requires --kernel=listmount)";
    Used b"USED" Bytes -5, b"filesystem size used, use <number> if --bytes is given";
    Use b"USE%" String -3, b"filesystem use percentage";
    Uuid b"UUID" String 36, b"filesystem UUID";
    VfsOptions b"VFS-OPTIONS" String 0, b"VFS specific mount options";
    RawSize b"SIZE" Integer -1, b"";
    Holder b"HOLDER" String -1, b"";
    Description b"DESCRIPTION" String 0, b"";
}

pub(super) const LOCKS: &[Col] = &[Command, Pid, Type, Size, Inode, MajMin, Mode, Mandatory, Start, End, Path, Blocker, Holders];
pub(super) const MOUNTS: &[Col] = &[Target, Action, Avail, Freq, FsRoot, FsType, FsOptions, Id, InoAvail, InoTotal,
    InoUsed, InoUse, Label, MajMin, OldOptions, OldTarget, Opts, OptFields, Parent, PartLabel, PartUuid, PassNo,
    Propagation, Space, Source, Sources, Tid, UniqId, Used, Use, Uuid, VfsOptions];

impl Col {
    fn info(self) -> &'static Info { &INFO[self as usize] }
    pub fn name(self) -> Arg { self.info().name }
    pub fn poll(self) -> bool { matches!(self, Action | OldOptions | OldTarget) }
    pub fn lookup(available: &[Col], name: &[u8]) -> Option<Col> {
        available.iter().copied().find(|c| c.name().eq_ignore_ascii_case(name))
    }
    fn extreme(self) -> bool { matches!(self, Target | Source | FsRoot) }
    fn truncate(self, out: Output) -> bool {
        !out.notruncate && matches!(self, FsType | FsOptions | Opts | OldOptions | OptFields | VfsOptions | Path)
    }
    fn title(self, shell: bool) -> Vec<u8> {
        let mut s = self.name().to_vec();
        if shell {
            let percent = s.ends_with(b"%");
            for b in &mut s { if !b.is_ascii_alphanumeric() { *b = b'_'; } }
            if percent { s.extend(b"PCT"); }
        }
        s
    }
}

impl Output {
    pub fn select(&self, available: &[Col], default: &[Col]) -> Vec<Col> {
        let mut cols = if self.all { available.iter().copied().filter(|c| !c.poll()).collect() } else { default.to_vec() };
        if let Some(list) = self.columns {
            let s = list.strip_prefix(b"+").unwrap_or_else(|| { cols.clear(); list });
            comma_list(s, available.len()*2 - cols.len(), |key, rest| {
                cols.push(Col::lookup(available, key).unwrap_or_else(|| die(1, &[b"unknown column: ", rest])));
            });
        }
        cols
    }

    pub fn catalog(self, available: &[Col], name: Arg) -> i32 {
        let format = if self.format == Pairs { Text } else { self.format };
        let mut t = Table::new(Output { format, nohead: true, list: true, ..Output::default() }, vec![Holder, Type, Description]);
        for &c in available {
            let kind: Arg = match c.info().kind {
                Integer => b"<integer>", Boolean => b"<boolean>", Bytes => b"<string|number>", _ => b"<string>",
            };
            t.add(0, |field, buf| buf.extend_from_slice(match field { Holder => c.name(), Type => kind, _ => c.info().help }));
        }
        t.print(name);
        0
    }
}

// Cells share a single allocation. Levels describe a pre-order traversal.
pub(super) struct Table {
    pub filter: Filter, pub out: Output, pub cols: Vec<Col>, data: Vec<u8>, ends: Vec<usize>, levels: Vec<usize>,
}

impl Table {
    pub fn new(out: Output, cols: Vec<Col>) -> Self {
        Self { filter: Filter::default(), out, cols, data: vec![], ends: vec![0], levels: vec![] }
    }

    pub fn add(&mut self, depth: usize, mut fill: impl FnMut(Col, &mut Vec<u8>)) -> bool {
        if !self.filter.accepts(self.out.bytes, &mut fill) { return false; }
        self.levels.push(depth);
        for &c in &self.cols {
            fill(c, &mut self.data);
            self.ends.push(self.data.len());
        }
        true
    }

    fn get(&self, row: usize, col: usize) -> &[u8] {
        let i = row * self.cols.len() + col;
        &self.data[self.ends[i]..self.ends[i+1]]
    }

    pub fn empty(&self) -> bool { self.levels.is_empty() }

    pub fn print(&self, name: Arg) {
        if self.cols.is_empty() || (self.empty() && self.out.format != Json) { return; }
        let mut titles: Vec<_> = self.cols.iter().map(|c| c.title(self.out.shell)).collect();
        let mut buf = Vec::with_capacity(self.data.len() + self.ends.len() * 3);
        if self.out.format == Json {
            for t in &mut titles { t.make_ascii_lowercase(); }
            self.json(&mut buf, name, &titles);
        } else {
            self.lines(&mut buf, &titles);
        }
        write(&buf);
    }

    fn widths(&self, header: bool) -> Vec<usize> {
        let mut tty = [0u16; 4];
        let terminal = unsafe { rt::call(16, 1, 0x5413, tty.as_mut_ptr() as usize, 0, 0, 0) == 0 };
        let mut stats = Vec::new();
        let mut widths = Vec::with_capacity(self.cols.len());
        let mut cells = Vec::new();
        for (j, &c) in self.cols.iter().enumerate() {
            let mut minimum = if header { c.name().len() } else { 1 };
            let hint = c.info().width.unsigned_abs() as usize;
            let mut max = 0;
            cells.clear();
            for (r, &d) in self.levels.iter().enumerate() {
                let v = self.get(r, j);
                let w = if c.info().kind == Array {
                    chunks(c, v).map(|s| display(s, None)).max().unwrap_or(0)
                } else { display(v, None) + if c == Target { 2*d } else { 0 } };
                max = max.max(w);
                if terminal { cells.push(w); }
            }
            if max == 0 && !header { minimum = 0; }
            widths.push(if c != Action && max <= minimum { minimum } else { max.max(hint) });
            if terminal {
                let mean = cells.iter().sum::<usize>() as f64 / cells.len() as f64;
                let sum = cells.iter().map(|&v| { let x = v as f64 - mean; x*x }).sum::<f64>();
                let variance = sum / (cells.len()-1).max(1) as f64;
                let dev: f64;
                unsafe { core::arch::asm!("sqrtsd {0}, {0}", inout(xmm_reg) variance => dev, options(pure, nomem, nostack)); }
                stats.push((j, minimum, mean, dev));
            }
        }
        if !terminal { return widths; }

        // smartcols tries the most variable columns first. Fit outliers to
        // one standard deviation, then shrink the remaining columns in turns.
        let limit = if tty[1] != 0 { tty[1] as usize } else {
            rt::getenv(b"COLUMNS").and_then(ascii::<i32>).filter(|&n| n > 0).unwrap_or(80) as usize
        };
        let mut total = widths.iter().sum::<usize>() + widths.len()-1;
        if total > limit || self.cols.iter().any(|c| c.extreme()) {
            for i in 1..stats.len() {
                let (_, _, mean, dev) = stats[i];
                let k = stats[..i].partition_point(|&(_, _, avg, sd)| avg + 3.0*sd <= mean + 3.0*dev);
                stats[k..=i].rotate_right(1);
            }
        }
        let tree = self.levels.iter().max().copied().unwrap_or(0) * 2;
        for stage in 0..7 {
            while total > limit {
                let before = total;
                for (rank, &(j, min, mean, dev)) in stats.iter().rev().enumerate() {
                    if total <= limit { break; }
                    let c = self.cols[j];
                    if widths[j] <= min || c == Target && total <= tree { continue; }
                    let trunc = c.truncate(self.out);
                    if !(trunc || c.extreme()) { continue; }
                    let n = if stage < 5 {
                        if dev < 1.0 || match stage {
                            0 => rank > 0,
                            1 | 2 => !c.extreme() || stage == 1 && dev < mean / 2.0,
                            _ => !trunc || c == Path || stage == 3 && dev < mean / 2.0 ||
                                widths[j] < limit / if c == VfsOptions { 5 } else { 10 },
                        } { continue; }
                        widths[j].saturating_sub((mean+dev) as usize)
                    } else if stage == 5 && dev < mean / 2.2 { continue; }
                    else if rank == 0 { 3 } else { 1 };
                    let amount = n.min(total-limit).min(widths[j]-min);
                    widths[j] -= amount;
                    total -= amount;
                }
                if total == before { break; }
            }
        }
        while total < limit {
            let before = total;
            for &(j, ..) in stats.iter().rev() {
                if widths[j] < self.cols[j].info().width.unsigned_abs() as usize {
                    widths[j] += 1;
                    total += 1;
                    if total == limit { break; }
                }
            }
            if total == before { break; }
        }
        widths
    }


    fn lines(&self, buf: &mut Vec<u8>, titles: &[Vec<u8>]) {
        let text = self.out.format == Text;
        let pairs = self.out.format == Pairs;
        let header = !self.out.nohead && !pairs;
        let widths = if text { self.widths(header) } else { vec![] };
        let mut last = vec![false; self.levels.len()];
        let mut branches = Vec::new();
        for (i, &d) in self.levels.iter().enumerate().rev() {
            branches.resize(d + 1, false);
            last[i] = !core::mem::replace(&mut branches[d], true);
        }
        branches.clear();
        let ascii = self.out.ascii || !locale::cur(0).utf8;
        let link = if self.out.link && text {
            let mut host = [0; 66];
            unsafe { sys::gethostname(host.as_mut_ptr(), host.len()); }
            &host[..rt::memchr(&host, 0).unwrap_or(host.len())].to_vec()
        } else { &vec![] };
        let mut tree = Vec::new();
        let mut offsets = vec![0; self.cols.len()];
        for n in 0..self.levels.len() + header as usize {
            let head = header && n == 0;
            let row = n.saturating_sub(header as usize);
            let d = if head { 0 } else { self.levels[row] };
            tree.clear();
            if d == 0 { branches.clear(); }
            if d > 0 {
                branches.truncate(d - 1);
                for &end in &branches {
                    tree.extend_from_slice(if end { b"  " } else if ascii { b"| " } else { "│ ".as_bytes() });
                }
                tree.extend_from_slice(match (ascii, last[row]) {
                    (true, true) => b"\x60-", (true, false) => b"|-",
                    (false, true) => "└─".as_bytes(), (false, false) => "├─".as_bytes(),
                });
                branches.push(last[row]);
            }
            let mut line = 0;
            loop {
                let mut more = false;
                for (j, &c) in self.cols.iter().enumerate() {
                    let value = if head { titles[j].as_slice() } else { self.get(row, j) };
                    let prefix = if c == Target && line == 0 { tree.as_slice() } else { &[] };
                    let end = j+1 == self.cols.len();
                    if !text {
                        if pairs { buf.extend(&titles[j]); buf.extend(b"=\""); }
                        encode(prefix, pairs, buf);
                        encode(value, pairs, buf);
                        if pairs { buf.push(b'"'); }
                    } else {
                        let s = if !head && c.info().kind == Array {
                            let rest = value.get(if line == 0 { 0 } else { offsets[j] }..).unwrap_or_default();
                            let part = chunks(c, rest).next().unwrap_or_default();
                            more |= part.len() != rest.len();
                            offsets[j] = value.len() - rest.len() + part.len() + 1;
                            part
                        } else if line == 0 { value } else { b"" };
                        let right = (c == Blocker || c.info().width < 0) && !(c == Type && self.out.list);
                        let mut used = if prefix.is_empty() { 0 } else { 2*d };
                        if right && !s.is_empty() {
                            let pad = widths[j].saturating_sub(display(s, None));
                            spaces(buf, pad);
                            used += pad;
                        }
                        buf.extend_from_slice(prefix);
                        let uri = c == Target && !link.is_empty() && !head && !s.is_empty();
                        if uri { buf.extend(b"\x1b]8;;file://"); buf.extend(link); buf.extend(s); buf.extend(b"\x1b\\"); }
                        let start = buf.len();
                        used += display(s, Some(buf));
                        if used > widths[j] && c.truncate(self.out) {
                            used = truncate(buf, start, widths[j]);
                        }
                        if uri { buf.extend(b"\x1b]8;;\x1b\\"); }
                        if used > widths[j] && !end && !right {
                            buf.push(b'\n');
                            let child = !head && self.levels.get(row+1).is_some_and(|&n| n > d);
                            for k in 0..=j {
                                let mut pad = widths[k];
                                if self.cols[k] == Target {
                                    for &done in branches.iter().chain(child.then_some(&false)) {
                                        buf.extend_from_slice(if done { b"  " } else if ascii { b"| " } else { "│ ".as_bytes() });
                                        pad = pad.saturating_sub(2);
                                    }
                                }
                                spaces(buf, pad+1);
                            }
                            continue;
                        }
                        if !end { spaces(buf, widths[j].saturating_sub(used)); }
                    }
                    buf.push(if end { b'\n' } else { b' ' });
                }
                if !more { break; }
                line += 1;
            }
        }
    }

    fn json(&self, buf: &mut Vec<u8>, name: &[u8], titles: &[Vec<u8>]) {
        let mode = rt::getenv(b"LIBSMARTCOLS_JSON");
        let compact = mode == Some(b"compact");
        let lines = mode == Some(b"lines");
        let pretty = !(compact || lines);
        let range = name.is_empty();
        if self.empty() && (lines || range) { return; }
        let indent = |s: &mut Vec<u8>, n| if pretty { s.push(b'\n'); spaces(s, n); };
        let array = |s: &mut Vec<u8>| s.extend_from_slice(if pretty { b": [" } else if lines { b"[" } else { b":[" });
        if !lines && !range {
            buf.push(b'{');
            indent(buf, 3);
            quote(name, buf);
            array(buf);
        }
        for (i, &depth) in self.levels.iter().enumerate() {
            let base = if range { 0 } else { depth * 6 + 6 };
            let first = i == 0 || self.levels[i-1] < depth;
            if range {
                if i > 0 { buf.push(b'\n'); }
            } else {
                if first { indent(buf, base); }
                else { buf.push(if lines && depth == 0 { b'\n' } else { b',' }); }
                if compact && depth == 0 { buf.push(b'\n'); }
            }
            buf.push(b'{');
            for (j, &col) in self.cols.iter().enumerate() {
                if j != 0 { buf.push(b','); }
                indent(buf, base + 3);
                quote(&titles[j], buf);
                let value = self.get(i, j);
                let kind = col.info().kind;
                if kind == Array && !value.is_empty() {
                    array(buf);
                    indent(buf, base + 6);
                    for (k, v) in chunks(col, value).enumerate() {
                        if k > 0 { buf.push(b','); }
                        if pretty { buf.push(b' '); }
                        quote(v, buf);
                    }
                    if range && compact { buf.push(b'\n'); }
                    indent(buf, base + 3);
                    buf.push(b']');
                    continue;
                }
                buf.push(b':');
                if pretty { buf.push(b' '); }
                match kind {
                    Array => buf.extend(b"[]"),
                    _ if value.is_empty() => buf.extend(b"null"),
                    Boolean => buf.extend_from_slice(if value == b"1" { b"true" } else { b"false" }),
                    Integer => buf.extend_from_slice(value),
                    Bytes if self.out.bytes => buf.extend_from_slice(value),
                    _ => quote(value, buf),
                }
            }
            let next = self.levels.get(i+1).copied().unwrap_or(0);
            if next > depth {
                buf.push(b',');
                indent(buf, base + 3);
                buf.extend(b"\"children\"");
                array(buf);
            } else {
                indent(buf, base);
                buf.push(b'}');
                for d in (next..depth).rev() {
                    indent(buf, 9 + 6*d);
                    buf.push(b']');
                    indent(buf, 6 + 6*d);
                    buf.push(b'}');
                }
            }
        }
        if !lines && !range {
            if self.empty() && pretty || compact { buf.push(b'\n'); }
            indent(buf, 3);
            buf.push(b']');
            indent(buf, 0);
            buf.push(b'}');
        }
        if !(range && lines) { buf.push(b'\n'); }
    }
}

fn chunks(c: Col, s: &[u8]) -> impl Iterator<Item = &[u8]> {
    let separator = if c == Holders { b'\n' } else { 0 };
    s.split(move |&b| b == separator)
}

fn hex(b: u8, out: &mut Vec<u8>) {
    const DIGITS: &[u8] = b"0123456789abcdef";
    out.extend([DIGITS[(b/16) as usize], DIGITS[(b%16) as usize]]);
}

fn quote(s: &[u8], out: &mut Vec<u8>) {
    out.push(b'"');
    for &b in s {
        match b {
            b'"' | b'\\' => out.extend([b'\\', b]),
            8 => out.extend(b"\\b"), b'\t' => out.extend(b"\\t"), b'\n' => out.extend(b"\\n"),
            12 => out.extend(b"\\f"), b'\r' => out.extend(b"\\r"),
            0..=31 => { out.extend(b"\\u00"); hex(b, out); }
            _ => out.push(b),
        }
    }
    out.push(b'"');
}

fn encode(s: &[u8], pairs: bool, out: &mut Vec<u8>) {
    for &b in s {
        let b = if b == 0 { b'\n' } else { b };
        if !(32..127).contains(&b) || b == b'\\' || (if pairs { matches!(b, b'"' | b'$' | b'\x60') } else { b == b' ' }) {
            out.extend(b"\\x");
            hex(b, out);
        } else { out.push(b); }
    }
}

fn truncate(buf: &mut Vec<u8>, start: usize, limit: usize) -> usize {
    let mut i = start;
    let mut width = 0;
    while i < buf.len() {
        let (ch, len) = locale::decode(buf, i, true);
        let w = locale::width(ch);
        if width + w > limit { break; }
        width += w;
        i += len;
    }
    buf.truncate(i);
    width
}

fn display(s: &[u8], mut out: Option<&mut Vec<u8>>) -> usize {
    if s.iter().all(|&b| (32..127).contains(&b) && b != b'\\') {
        if let Some(buf) = out { buf.extend_from_slice(s); }
        return s.len();
    }
    let (mut i, mut width) = (0, 0);
    let utf8 = locale::cur(0).utf8;
    while i < s.len() {
        let (ch, len) = locale::decode(s, i, utf8);
        if (32..127).contains(&ch) && !s[i..].starts_with(b"\\x") || len > 1 && locale::is(8, ch) {
            width += locale::width(ch);
            if let Some(buf) = &mut out { buf.extend_from_slice(&s[i..i+len]); }
        } else {
            width += 4 * len;
            if let Some(buf) = &mut out {
                for &b in &s[i..i+len] { buf.extend(b"\\x"); hex(b, buf); }
            }
        }
        i += len;
    }
    width
}
