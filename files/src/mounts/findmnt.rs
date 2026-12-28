use super::*;
use table::MOUNTS;
use super::mountinfo::{self, Mount, canonical, same_path, tag};

#[path = "poll.rs"]
mod poll;

const TREE: u8 = 129;
const PSEUDO: u8 = 130;
const REAL: u8 = 131;
const VFS_ALL: u8 = 132;
const SHADOWED: u8 = 133;
const HYPERLINK: u8 = 134;
const ID: u8 = 135;
const UNIQUE_ID: u8 = 136;
const KERNEL: u8 = 137;
const VERBOSE: u8 = 138;
const LONG: &[Long] = &[
    opt("all", b'A', 0), opt("ascii", b'a', 0), opt("bytes", b'b', 0), opt("canonicalize", b'c', 0),
    opt("direction", b'd', 1), opt("df", b'D', 0), opt("dfi", b'I', 0), opt("evaluate", b'e', 0),
    opt("first-only", b'f', 0), opt("fstab", b's', 0), opt("help", b'h', 0), opt("invert", b'i', 0),
    opt("json", b'J', 0), opt("kernel", KERNEL, 2), opt("list", b'l', 0), opt("mountpoint", b'M', 1),
    opt("mtab", b'm', 0), opt("noheadings", b'n', 0), opt("notruncate", b'u', 0), opt("options", b'O', 1),
    opt("output", b'o', 1), opt("output-all", ALL, 0), opt("poll", b'p', 2), opt("pairs", b'P', 0),
    opt("filter", b'Q', 1), opt("raw", b'r', 0), opt("types", b't', 1), opt("nocanonicalize", b'C', 0),
    opt("nofsroot", b'v', 0), opt("submounts", b'R', 0), opt("source", b'S', 1), opt("tab-file", b'F', 1),
    opt("task", b'N', 1), opt("target", b'T', 1), opt("timeout", b'w', 1), opt("uniq", b'U', 0),
    opt("verify", b'x', 0), opt("version", b'V', 0), opt("shell", b'y', 0), opt("verbose", VERBOSE, 0),
    opt("tree", TREE, 0), opt("real", REAL, 0), opt("pseudo", PSEUDO, 0), opt("vfs-all", VFS_ALL, 0),
    opt("shadowed", SHADOWED, 0), opt("hyperlink", HYPERLINK, 2), opt("id", ID, 1), opt("uniq-id", UNIQUE_ID, 1),
    opt("list-columns", b'H', 0),
];
const EXCLUSIVE: &[Arg] = &[b"Cc", b"Ce", b"JPrx", b"MT", b"Nkms", b"Plrx", b"Qp", b"px", b"ps", &[PSEUDO, REAL]];

#[derive(Default, Clone, Copy, PartialEq)]
pub(super) enum Input { #[default] Kernel, Mtab, Fstab, Listmount }

#[derive(Default)]
pub(super) struct Flags {
    pub out: Output, pub canonicalize: bool, pub evaluate: bool, pub nofsroot: bool, pub vfs_all: bool,
    pub nocache: bool,
    all: bool, df: bool, inodes: bool, real: bool, pseudo: bool, shadowed: bool, invert: bool,
    reverse: bool, first: bool, strict: bool, explicit: bool, submounts: bool,
    source: Option<Arg>, target: Option<Arg>, types: Option<Arg>, options: Option<Arg>,
    dev: Option<[u32; 2]>, id: Option<i32>, unique_id: Option<u64>,
}

pub(super) fn run(args: Args) -> i32 {
    let mut o = Options::new(args, b"dFoOQMNtSTw", b"p", LONG, usage);
    let mut f = Flags::default();
    let mut filter = Filter::default();
    let (mut polling, mut verify, mut timeout) = (false, false, -1);
    let mut actions = vec![];
    let (mut list, mut tree, mut uniq) = (false, false, false);
    let mut input = Input::Kernel;
    let mut files = vec![];
    let mut seen = [0; EXCLUSIVE.len()];
    while let Some((c, arg)) = o.next() {
        let c = c as u8;
        exclusive(c, EXCLUSIVE, &mut seen, LONG);
        let a = arg.unwrap_or_default();
        let signed = |what: Arg| number(a, what, i32::MIN as i128, i32::MAX as i128) as i32;
        match c {
            b'A' => f.all = true,
            b'a' => f.out.ascii = true,
            b'b' => f.out.bytes = true,
            b'C' => f.nocache = true,
            b'c' => f.canonicalize = true,
            b'D' | b'I' => { list = true; f.df = true; f.inodes |= c == b'I'; }
            b'd' => f.reverse = match a {
                b"forward" => false, b"backward" => true,
                _ => die(1, &[b"unknown direction '", a, b"'"]),
            },
            b'e' => f.evaluate = true,
            b'i' => f.invert = true,
            b'J' => f.out.format = Json,
            b'f' => f.first = true,
            b'F' => files.push(a.to_vec()),
            b'u' => f.out.notruncate = true,
            b'o' => f.out.columns = arg,
            ALL => f.out.all = true,
            b'O' => f.options = arg,
            b'P' => { f.out.format = Pairs; list = true; }
            b'm' => { input = Input::Mtab; list = true; }
            b's' => { input = Input::Fstab; list = true; }
            b'k' => input = Input::Kernel,
            KERNEL => input = match arg {
                None | Some(b"mountinfo") => Input::Kernel, Some(b"listmount") => Input::Listmount,
                _ => die(1, &[b"invalid --kernel argument"]),
            },
            b't' => f.types = arg,
            b'r' => { f.out.format = Raw; list = true; }
            b'l' => list = true,
            b'n' => f.out.nohead = true,
            b'N' => {
                let tid = number(a, b"invalid TID argument", 0, u32::MAX as i128) as i32;
                files.push(format!("/proc/{tid}/mountinfo").into_bytes());
                input = Input::Kernel;
            }
            b'v' => f.nofsroot = true,
            b'R' => f.submounts = true,
            b'S' => { f.set_source(a); f.explicit = true; }
            b'M' | b'T' => { f.target = arg; f.strict = c == b'M'; f.explicit = true; }
            b'U' => uniq = true,
            b'w' => timeout = signed(b"invalid timeout"),
            b'y' => f.out.shell = true,
            VERBOSE => (),
            TREE => tree = true,
            PSEUDO => f.pseudo = true,
            REAL => f.real = true,
            VFS_ALL => f.vfs_all = true,
            SHADOWED => f.shadowed = true,
            HYPERLINK => f.out.link |= match arg {
                None | Some(b"auto") => unsafe { sys::isatty(1) != 0 },
                Some(b"always") => true, Some(b"never") => false,
                _ => die(1, &[b"invalid argument of --hyperlink: ", a]),
            },
            ID => f.id = Some(signed(b"invalid id argument")),
            UNIQUE_ID => f.unique_id = Some(number(a, b"invalid uniq-id argument", 0, u64::MAX as i128) as u64),
            b'H' => f.out.list = true,
            b'V' => return version(),
            b'Q' => filter = Filter::parse(args, a, MOUNTS),
            b'p' => {
                polling = true;
                if let Some(s) = arg { actions = poll::actions(s); }
            }
            b'x' => verify = true,
            b'h' => { write(HELP); return 0; }
            _ => o.invalid(c as u32),
        }
    }
    if f.out.list { return f.out.catalog(MOUNTS, b"findmnt-columns"); }
    let default: &[Col] = if f.inodes { &[Source, FsType, InoTotal, InoUsed, InoAvail, InoUse, Target] }
        else if f.df { &[Source, FsType, Space, Used, Avail, Use, Target] }
        else if polling { &[Action, Target, Source, FsType, Opts] }
        else { &[Target, Source, FsType, Opts] };
    let mut cols = f.out.select(MOUNTS, default);
    if polling && files.len() > 1 { die(1, &[b"--poll accepts only one file, but more specified by --tab-file"]); }
    if input == Input::Listmount && !files.is_empty() {
        die(1, &[b"options --kernel=listmount and --tab-file or --task can't be used together"]);
    }
    if let Some(&s) = o.free.first() {
        if f.source.is_some() || f.target.is_some() {
            die(1, &[b"options --target and --source can't be used together with command line element that is not an option"]);
        }
        f.set_source(s);
        f.target = o.free.get(1).copied();
    }
    if f.list_all() { f.submounts = false; }
    if f.source.and_then(tag).is_some() { f.explicit = true; }
    if !f.submounts && (f.first || f.target.is_some() || f.source.is_some() || f.dev.is_some()) { list = true; }

    if verify { cli::original(args); }
    let poll_path = polling.then(|| files.first().cloned().unwrap_or_else(|| mountinfo::MOUNTINFO.to_vec()));
    let multiple = files.len() > 1;
    let (mut data, records);
    let mut mounts = if input == Input::Listmount {
        let needs_options = |c| matches!(c, FsOptions | Opts) || c == VfsOptions && f.vfs_all;
        let details = f.options.is_some() || f.dev.is_none() &&
            (cols.iter().copied().any(needs_options) || MOUNTS.iter().any(|&c| needs_options(c) && filter.wants(c)));
        records = mountinfo::listmount::fetch(details);
        records.iter().map(|s| s.mount()).collect()
    } else {
        data = mountinfo::read(input, files);
        mountinfo::parse(input, &mut data)
    };
    let kernel = input == Input::Kernel || input == Input::Mtab && mounts.iter().all(|m| m.kernel);
    tree = (tree || !list) && !multiple && mounts.last().is_some_and(|m| !m.root.is_empty());
    if uniq { mountinfo::dedup(&mut mounts, f.nocache); }
    if f.shadowed { mountinfo::mark_shadowed(&mut mounts); }
    if let Some(path) = poll_path {
        return poll::run(&f, &path, mounts, cols, &actions, timeout);
    }
    if let Some(i) = cols.iter().position(|c| c.poll()) {
        say(&[cols[i].name(), b" column is requested, but --poll is not enabled"]);
        cols.truncate(i);
    }
    let mut table = Table::new(f.out, cols);
    filter.check();
    table.filter = filter;
    let mut query = Query::new(&f, f.source, f.target);
    let draw_tree = tree && table.cols.contains(&Target);
    if tree && !f.submounts {
        let mut hierarchy = Tree::new(&mounts);
        if let Some(root) = hierarchy.root(&mounts) {
            hierarchy.walk(&mounts, root, &query, draw_tree, &mut table);
        }
        for i in 0..mounts.len() {
            if !hierarchy.visited[i] && query.accepts(&mounts[i]) {
                hierarchy.walk(&mounts, i, &query, draw_tree, &mut table);
            }
        }
    } else {
        let mut found = query.list(&mounts, draw_tree, &mut table);
        if !found && !f.explicit && f.target.is_none() && f.source.is_some() {
            query = Query::new(&f, None, f.source);
            found = query.list(&mounts, draw_tree, &mut table);
        }
        if !found && kernel && f.explicit && !f.strict && f.target.is_some() {
            if let Some(parent) = query.containing(&mounts) {
                query.target = Some(parent);
                found = query.list(&mounts, draw_tree, &mut table);
            }
        }
        if !found { return 1; }
    }
    table.print(b"filesystems");
    0
}

impl Flags {
    pub(super) fn has_option_filter(&self) -> bool { self.options.is_some() }
    fn set_source(&mut self, spec: Arg) {
        if let Some(dev) = mountinfo::devno(spec) { self.dev = Some(dev); self.explicit = true; }
        else { self.source = Some(spec); }
    }
    fn list_all(&self) -> bool {
        (!(self.df || self.real || self.pseudo) || self.all) && self.source.is_none() && self.target.is_none() &&
            self.types.is_none() && self.options.is_none() && self.id.is_none() && self.unique_id.is_none() && self.dev.is_none()
    }
}

struct Query<'a> {
    f: &'a Flags,
    source: Option<&'a [u8]>, target: Option<&'a [u8]>,
    source_path: Option<Vec<u8>>, target_path: Option<Vec<u8>>,
}

impl<'a> Query<'a> {
    fn new(f: &'a Flags, source: Option<Arg>, target: Option<Arg>) -> Self {
        let source_path = source.filter(|_| !f.nocache).and_then(mountinfo::resolve);
        let target_path = target.filter(|_| !f.nocache).and_then(canonical);
        Self { f, source, target, source_path, target_path }
    }

    fn source_matches(&self, m: &Mount) -> bool {
        let Some(s) = self.source else { return true };
        if s == m.source || !m.pseudo() && tag(m.source).is_none() && same_path(s, m.source) { return true; }
        if let Some(path) = &self.source_path {
            if !m.pseudo() && !m.network() && (same_path(path, m.source) ||
                mountinfo::resolve(m.source).as_ref() == Some(path)) { return true; }
        }
        false
    }

    fn target_matches(&self, m: &Mount) -> bool {
        self.target.is_none_or(|v| same_path(v, m.point) ||
            self.target_path.as_ref().is_some_and(|p| same_path(p, m.point) ||
                !self.f.nocache && !m.kernel && m.kind != b"swap" && canonical(m.point).as_ref() == Some(p)))
    }

    fn accepts(&self, m: &Mount) -> bool {
        let f = self.f;
        if f.id.is_some_and(|id| id != m.id) || f.unique_id.is_some_and(|id| id != m.unique) ||
           f.types.is_some_and(|v| !m.is_type(v)) || f.options.is_some_and(|v| !m.has_options(v)) ||
           f.dev.is_some_and(|d| d != m.dev) || !self.target_matches(m) || !self.source_matches(m) {
            return f.invert;
        }
        if f.df && !f.all && rt::memmem(m.kind, b"tmpfs").is_some() { return !f.invert; }
        let matched = !((f.real || f.df && !f.all) && m.pseudo() || f.pseudo && !m.pseudo() || f.shadowed && !m.shadowed);
        matched != f.invert
    }

    fn containing<'m>(&self, mounts: &[Mount<'m>]) -> Option<&'m [u8]> {
        let target = if self.f.nocache { self.target? } else { self.target_path.as_deref()? };
        sys::do_stat(target, true)?;
        mounts.iter().rev().filter(|m| path::below(target, m.point)).max_by_key(|m| m.point.len()).map(|m| m.point)
    }

    // With -f and a source, mount(8) lookup prefers a literal match anywhere
    // in the table to resolving an earlier symlink.
    fn preferred(&self, mounts: &[Mount]) -> Option<usize> {
        let source = self.source.is_some();
        let raw = self.source.or(self.target)?;
        let absolute = if !source && !raw.starts_with(b"/") {
            sys::cwd().map(|p| [p.as_slice(), b"/", raw].concat())
        } else { None };
        let canonical = if source { &self.source_path } else { &self.target_path };
        for s in [Some(raw), absolute.as_deref(), canonical.as_deref()].into_iter().flatten() {
            let spec = tag(s);
            for k in 0..mounts.len() {
                let i = if self.f.reverse { mounts.len()-1-k } else { k };
                let m = &mounts[i];
                let matched = if !source { same_path(s, m.point) }
                    else if spec.is_some() { spec == tag(m.source) }
                    else if m.pseudo() { s == m.source } else { same_path(s, m.source) };
                if matched { return Some(i); }
            }
        }
        None
    }

    fn list(&self, mounts: &[Mount], draw: bool, table: &mut Table) -> bool {
        let f = self.f;
        let compatible = f.first && f.source.is_some() && f.types.is_none() && f.options.is_none() &&
            f.id.is_none() && f.unique_id.is_none();
        let preferred = if compatible { self.preferred(mounts) } else { None };
        let mut tree = f.submounts.then(|| Tree::new(mounts));
        let all = f.list_all();
        let mut found = false;
        for k in 0..mounts.len() {
            let i = if f.reverse { mounts.len()-1-k } else { k };
            let m = &mounts[i];
            let matched = if all { true }
                else if !compatible { self.accepts(m) }
                else if let Some(index) = preferred { i == index }
                else if self.source.is_some() { self.source_matches(m) }
                else { self.target_matches(m) };
            if !matched { continue; }
            if let Some(t) = &mut tree { t.walk(mounts, i, self, draw, table); }
            else if !m.add(table, 0, f) { continue; }
            found = true;
            if f.first { break; }
        }
        found
    }
}

// Children follow mount ID order. Store the edges once and walk without recursion
// so a deeply nested or cyclic input cannot exhaust the stack.
struct Tree {
    order: Vec<(i32, i32, usize)>, visited: Vec<bool>, stack: Vec<(usize, usize)>,
}
impl Tree {
    fn new(mounts: &[Mount]) -> Self {
        let mut order: Vec<_> = mounts.iter().enumerate().map(|(i, m)| (m.parent, m.id, i)).collect();
        order.sort_unstable();
        order.dedup_by_key(|e| (e.0, e.1));
        Self { order, visited: vec![false; mounts.len()], stack: vec![] }
    }

    fn root(&self, mounts: &[Mount]) -> Option<usize> {
        let &(parent, ..) = self.order.first()?;
        let mut i = mounts.iter().position(|m| m.parent == parent)?;
        if mounts.iter().all(|m| m.id != parent) { return Some(i); }
        let ids = mountinfo::index(mounts);
        for _ in 0..mounts.len() {
            let Some(&parent) = ids.get(&(mounts[i].parent as u64)) else { break };
            if parent == i { break; }
            i = parent;
        }
        Some(i)
    }

    fn walk(&mut self, mounts: &[Mount], root: usize, q: &Query, draw: bool, table: &mut Table) {
        self.stack.push((root, 0));
        while let Some((i, mut level)) = self.stack.pop() {
            if core::mem::replace(&mut self.visited[i], true) { continue; }
            let m = &mounts[i];
            if (q.f.submounts || q.accepts(m)) && m.add(table, level, q.f) {
                level += draw as usize;
            }
            if m.root.is_empty() { continue; }
            let start = self.order.partition_point(|e| e.0 < m.id);
            let end = self.order.partition_point(|e| e.0 <= m.id);
            for &(_, _, j) in self.order[start..end].iter().rev() { self.stack.push((j, level)); }
        }
    }
}

const HELP: Arg = b"
Usage:
 findmnt [options]
 findmnt [options] <device> | <mountpoint>
 findmnt [options] <device> <mountpoint>
 findmnt [options] [--source <device>] [--target <path> | --mountpoint <dir>]

Find a (mounted) filesystem.

Data sources:
 -F, --tab-file <path>  alternative file for -s, -m or -k options
 -m, --mtab             search in table of mounted filesystems
                          (includes user space mount options)
 -k                     an alias for '--kernel=mountinfo'
 --kernel[=<method>]    search in kernel mount table (default behavior);
                          <method> is mountinfo or listmount
 -N, --task <tid>       use alternative namespace (/proc/<tid>/mountinfo file)
 -p, --poll[=<list>]    monitor changes in table of mounted filesystems
 -s, --fstab            search in static table of filesystems

Data filters:
 -A, --all              disable all built-in filters, print all filesystems
 -d, --direction <word> direction of search, 'forward' or 'backward'
 -f, --first-only       print the first found filesystem only
 -i, --invert           invert the sense of matching
     --id <num>         filter by mount node ID
     --uniq-id <num>    filter by mount node 64-bit ID (requires --kernel=listmount)
     --pseudo           print only pseudo-filesystems
 -Q, --filter <expr>    apply display filter
 -M, --mountpoint <dir> the mountpoint directory
     --shadowed         print only filesystems over-mounted by another filesystem
 -R, --submounts        print all submounts for the matching filesystems
     --real             print only real filesystems
 -S, --source <string>  the device to mount (by name, maj:min,\x20
                          LABEL=, UUID=, PARTUUID=, PARTLABEL=)
 -T, --target <path>    the path to the filesystem to use
 -t, --types <list>     limit the set of filesystems by FS types
 -U, --uniq             ignore filesystems with duplicate target

Options:
 -a, --ascii            use ASCII chars for tree formatting
 -b, --bytes            print sizes in bytes rather than in human readable format
 -C, --nocanonicalize   don't canonicalize when comparing paths
 -c, --canonicalize     canonicalize printed paths
 -D, --df               imitate the output of df(1)
 -e, --evaluate         convert tags (LABEL,UUID,PARTUUID,PARTLABEL)\x20
                          to device names
     --hyperlink[=<when>]
                        print paths as hyperlinks (always|never|auto)
 -I, --dfi              imitate the output of df(1) with -i option
 -J, --json             use JSON output format
 -l, --list             use list format output
 -n, --noheadings       don't print column headings
 -O, --options <list>   limit the set of filesystems by mount options
 -o, --output <list>    output columns (see --list-columns)
     --output-all       output all available columns
 -P, --pairs            use key=\"value\" output format
 -r, --raw              use raw output format
     --tree             enable tree format output if possible
 -u, --notruncate       don't truncate text in columns
 -v, --nofsroot         don't print [/dir] for bind or btrfs mounts
 -w, --timeout <num>    upper limit in milliseconds that --poll will block
 -y, --shell            use column names to be usable as shell variable identifiers

 -x, --verify           verify mount table content (default is fstab)
     --verbose          print more details
     --vfs-all          print all VFS options

 -H, --list-columns     list the available columns
 -h, --help             display this help
 -V, --version          display version

For more details see findmnt(8).
";
