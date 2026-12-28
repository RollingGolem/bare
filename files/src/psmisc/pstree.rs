use super::*;
use alloc::collections::BTreeMap;
use bare::cli::{Long, Options};

mod draw;

const NS: &[Arg] = &[b"ns/cgroup", b"ns/ipc", b"ns/mnt", b"ns/net", b"ns/pid", b"ns/time", b"ns/user", b"ns/uts"];

#[cold]
fn error(msg: &[u8]) -> ! { let _ = sys::write_all(2, msg); cli::exit(1) }

fn usage() -> ! {
    error(b"Usage: pstree [-acglpsStTuZ] [ -h | -H PID ] [ -n | -N type ]
              [ -A | -G | -U ] [ PID | USER ]
   or: pstree -V

Display a tree of processes.

  -a, --arguments     show command line arguments
  -A, --ascii         use ASCII line drawing characters
  -c, --compact-not   don't compact identical subtrees
  -C, --color=TYPE    color process by attribute
                      (age)
  -g, --show-pgids    show process group ids; implies -c
  -G, --vt100         use VT100 line drawing characters
  -h, --highlight-all highlight current process and its ancestors
  -H PID, --highlight-pid=PID
                      highlight this process and its ancestors
  -l, --long          don't truncate long lines
  -n, --numeric-sort  sort output by PID
  -N TYPE, --ns-sort=TYPE
                      sort output by this namespace type
                              (cgroup, ipc, mnt, net, pid, time, user, uts)
  -p, --show-pids     show PIDs; implies -c
  -s, --show-parents  show parents of the selected process
  -S, --ns-changes    show namespace transitions
  -t, --thread-names  show full thread names
  -T, --hide-threads  hide threads, show only processes
  -u, --uid-changes   show uid transitions
  -U, --unicode       use UTF-8 (Unicode) line drawing characters
  -V, --version       display version information
  -Z, --security-context
                      show security attributes

  PID    start at this PID; default is 1 (init)
  USER   show only trees rooted at processes of this user

")
}

const fn flag(name: &'static str, c: u8) -> Long { Long(name, c as u32, 0) }
const LONG: &[Long] = &[
    flag("arguments", b'a'), flag("ascii", b'A'), flag("compact-not", b'c'), Long("color", b'C' as u32, 1),
    flag("vt100", b'G'), flag("highlight-all", b'h'), Long("highlight-pid", b'H' as u32, 1), flag("long", b'l'),
    flag("numeric-sort", b'n'), Long("ns-sort", b'N' as u32, 1), flag("show-pids", b'p'), flag("show-pgids", b'g'),
    flag("show-parents", b's'), flag("ns-changes", b'S'), flag("thread-names", b't'), flag("hide-threads", b'T'),
    flag("uid-changes", b'u'), flag("unicode", b'U'), flag("version", b'V'), flag("security-context", b'Z'),
];

#[derive(Default)]
struct Flags {
    args: bool, lines: u8, expand: bool, color: bool, groups: bool, long: bool, numeric: bool, pids: bool,
    parents: bool, changes: bool, names: bool, hide: bool, users: bool, context: bool, sort: Option<usize>,
    highlight: u32, reset: Arg,
}

impl Flags {
    fn vertical(&self) -> bool { self.args || self.context }
    fn highlight(&mut self, args: Args, target: Option<Arg>) {
        if self.highlight != 0 { usage(); }
        if [b"TERMINFO".as_slice(), b"TERMINFO_DIRS", b"TERMCAP"].iter().any(|s| rt::getenv(s).is_some()) { cli::original(args); }
        self.reset = match rt::getenv(b"TERM") {
            None if target.is_some() => error(b"TERM is not set\n"),
            None => return,
            Some(b"dumb") => b"",
            Some(b"linux") => b"\x1b[m\x0f",
            Some(b"rxvt-unicode-256color") => b"\x1b[m",
            Some(b"xterm" | b"xterm-256color" | b"xterm-direct" | b"screen" | b"screen-256color" | b"tmux"
                | b"tmux-256color" | b"kitty" | b"vt100" | b"ansi" | b"alacritty" | b"konsole" | b"rxvt" | b"foot") => b"\x1b[0m",
            _ => cli::original(args),
        };
        self.highlight = if let Some(s) = target {
            let s = s.trim_ascii_start();
            let digits = s.strip_prefix(b"+").or_else(|| s.strip_prefix(b"-")).unwrap_or(s);
            let sign = if s.starts_with(b"-") { -1 } else { 1 };
            digits.iter().take_while(|c| c.is_ascii_digit()).fold(0i64, |n, &c| {
                n.saturating_mul(10).saturating_add(sign * (c - b'0') as i64)
            }) as u32
        } else { unsafe { sys::getpid() as u32 } };
        if self.highlight == 0 { usage(); }
    }
}

pub(super) fn run(args: Args) -> i32 {
    let mut opt = Options::new(args, b"CHN", b"", LONG, usage);
    let mut f = Flags::default();
    while let Some((code, val)) = opt.next() {
        let v = val.unwrap_or_default();
        match code as u8 {
            b'a' => f.args = true,
            b'A' | b'G' | b'U' => f.lines = code as u8,
            b'c' => f.expand = true,
            b'C' if v.eq_ignore_ascii_case(b"age") => f.color = true,
            b'C' => usage(),
            b'g' => f.groups = true,
            b'h' | b'H' => f.highlight(args, val),
            b'l' => f.long = true,
            b'n' => f.numeric = true,
            b'N' => f.sort = Some(NS.iter().position(|n| &n[3..] == v).unwrap_or_else(|| usage())),
            b'p' => { f.pids = true; f.expand = true; }
            b's' => f.parents = true,
            b'S' => f.changes = true,
            b't' => f.names = true,
            b'T' => f.hide = true,
            b'u' => f.users = true,
            b'V' => return version(b"pstree"),
            b'Z' => f.context = true,
            _ => opt.invalid(code),
        }
    }
    let (mut pid, mut user) = (1, None);
    match opt.free.as_slice() {
        [] => (),
        [s] if s.first().is_some_and(u8::is_ascii_digit) => {
            if !s.iter().all(u8::is_ascii_digit) { usage(); }
            pid = number(s).unwrap_or(u64::MAX).min(i64::MAX as u64) as u32;
        }
        [s] => {
            if !ids::local(false) { cli::original(args); }
            user = Some(ids::user(s).unwrap_or_else(|| error(&[&b"No such user name: "[..], s, b"\n"].concat())));
        }
        _ => usage(),
    }
    if f.users && user.is_none() && !ids::local(false) { cli::original(args); }
    if f.lines == 0 && bare::locale::cur(0).utf8 && unsafe { sys::isatty(1) } != 0 { f.lines = b'U'; }
    let mut nodes = snapshot(args, &f, user.is_some());
    let roots = select(&mut nodes, &f, user, pid);
    if !f.expand { compact(&mut nodes, &roots, &f); }
    draw::show(&nodes, &roots, &f, user);
    if cli::base(args[0]) == b"pstree.x11" {
        let _ = sys::write_all(2, b"Press return to close\n");
        let mut byte = 0;
        crate::read(0, &mut byte, 1);
    }
    0
}

#[derive(Default)]
struct Node {
    pid: u32, parent: usize, pgid: u32, uid: u32, name: Box<[u8]>, thread: bool, highlight: bool, age: u64,
    ns: Option<Box<[u64; 8]>>, children: Vec<usize>, repeat: usize,
}
impl Node {
    fn namespace(&self, k: usize) -> u64 { self.ns.as_ref().map_or(0, |n| n[k]) }
    fn changes(&self, parent: &Node, k: usize) -> bool {
        let (a, b) = (self.namespace(k), parent.namespace(k));
        a != 0 && b != 0 && a != b
    }
}

fn task(p: &mut Proc, pid: u32, buf: &mut Buf, f: &Flags, owner: bool, now: u64) -> Option<(Node, u64)> {
    p.at(pid);
    let s = p.read(b"stat", buf, 1024)?;
    let end = rt::memrchr(s, b')')?;
    let name = s.get(rt::memchr(s, b'(')? + 1..end)?;
    let mut fields = words(s.get(end + 4..)?);
    let parent = number(fields.next()?)? as usize;
    let pgid = number(fields.next()?)? as u32;
    let threads = number(fields.nth(14)?)?;
    let age = if f.color { now.saturating_sub(number(fields.nth(1)?)? / 100) } else { 0 };
    let uid = if owner { p.stat(b"")?.uid } else { 0 };
    let ns = (f.changes || f.sort.is_some()).then(|| {
        let mut ns = Box::new([0; 8]);
        for (k, name) in NS.iter().enumerate() {
            if f.changes || f.sort == Some(k) { ns[k] = p.stat(name).map_or(0, |s| s.ino); }
        }
        ns
    });
    Some((Node { name: name.into(), pid, parent, uid, pgid, age, ns, ..Node::default() }, threads))
}

fn find(nodes: &[Node], pid: u32) -> Option<usize> { nodes.binary_search_by_key(&pid, |n| n.pid).ok() }

fn snapshot(args: Args, f: &Flags, user: bool) -> Vec<Node> {
    let list = processes(args);
    let mut nodes = Vec::with_capacity(list.len() + 1);
    nodes.push(Node { name: b"?".as_slice().into(), ..Node::default() });
    let (mut p, mut buf) = (Proc::new(), Buf::new(1024));
    let now = if f.color { sys::now(7).sec as u64 } else { 0 };
    for pid in list {
        let Some((node, count)) = task(&mut p, pid, &mut buf, f, f.users || user, now) else { continue; };
        let leader = nodes.len();
        nodes.push(node);
        if count > 1 && !f.hide {
            for tid in pids(p.path(b"task")).unwrap_or_default() {
                if tid == pid { continue; }
                let node = &nodes[leader];
                let mut name = &*node.name;
                if f.names {
                    p.at(tid);
                    if let Some(s) = p.read(b"comm", &mut buf, 1024) {
                        let s = s.strip_suffix(b"\n").unwrap_or(s);
                        if !s.contains(&b'\n') { name = s; }
                    }
                }
                nodes.push(Node { pid: tid, parent: pid as usize, pgid: node.pgid, uid: node.uid, age: node.age, ns: node.ns.clone(),
                    thread: true, name: [b"{", name, b"}"].concat().into_boxed_slice(), ..Node::default() });
            }
        }
    }
    nodes.sort_unstable_by_key(|n| n.pid);
    // Convert PIDs to indices only after collecting tasks. Children can precede their parents.
    for i in 1..nodes.len() {
        let parent = find(&nodes, nodes[i].parent as u32).unwrap_or(0);
        nodes[i].parent = parent;
        nodes[parent].children.push(i);
    }
    if !f.numeric {
        for i in 0..nodes.len() {
            if nodes[i].children.len() < 2 { continue; }
            let mut children = core::mem::take(&mut nodes[i].children);
            order(&mut children, &|a, b| nodes[a].name < nodes[b].name);
            nodes[i].children = children;
        }
    }
    nodes
}

fn select(nodes: &mut [Node], f: &Flags, user: Option<u32>, pid: u32) -> Vec<usize> {
    if f.highlight != 0 {
        let mut i = find(nodes, f.highlight).unwrap_or(0);
        while i != 0 && !nodes[i].highlight { nodes[i].highlight = true; i = nodes[i].parent; }
    }
    let root = find(nodes, if f.parents || f.sort.is_some() || user.is_some() { 1 } else { pid });
    if f.parents && pid > 1 {
        let mut i = find(nodes, pid).unwrap_or_else(|| error(format!("Process {} not found.\n", pid as i32).as_bytes()));
        for _ in 0..nodes.len() {
            let p = nodes[i].parent;
            if p == 0 { break; }
            nodes[p].children.clear();
            nodes[p].children.push(i);
            i = p;
        }
    }
    let Some(root) = root else { return vec![]; };
    if f.sort.is_none() && user.is_none() { return vec![root]; }
    let mut roots = vec![];
    let mut pending = vec![root];
    let mut namespaces = BTreeMap::new();
    let mut groups: Vec<Vec<usize>> = vec![];
    while let Some(i) = pending.pop() {
        if let Some(k) = f.sort {
            if i == root || nodes[i].namespace(k) != nodes[nodes[i].parent].namespace(k) {
                // Namespace groups, and the trees in each, follow first encounter.
                let group = namespaces.entry(nodes[i].namespace(k)).or_insert_with(|| {
                    groups.push(vec![]);
                    groups.len() - 1
                });
                groups[*group].push(i);
                nodes[i].parent = 0;
            }
        } else if user == Some(nodes[i].uid) { roots.push(i); continue; }
        pending.extend(nodes[i].children.iter().rev().copied());
    }
    if f.sort.is_some() {
        for i in 0..nodes.len() {
            let mut children = core::mem::take(&mut nodes[i].children);
            children.retain(|&j| nodes[j].parent == i);
            nodes[i].children = children;
        }
        roots.extend(groups.into_iter().flatten());
    } else if roots.is_empty() { error(b"No processes found.\n"); }
    roots
}

// Intern subtrees bottom up. Equal siblings need not be adjacent, even in PID order.
fn compact(nodes: &mut [Node], roots: &[usize], f: &Flags) {
    let mut order = roots.to_vec();
    let mut i = 0;
    while i < order.len() { order.extend(&nodes[order[i]].children); i += 1; }
    let mut shape = vec![0; nodes.len()];
    let mut kinds = BTreeMap::new();
    for &i in order.iter().rev() {
        let n = &nodes[i];
        if f.vertical() && !n.thread { shape[i] = i; continue; }
        let children: Vec<_> = n.children.iter().map(|&j| shape[j]).collect();
        let key = (&n.name, if f.users { n.uid } else { 0 }, f.changes.then_some(&n.ns), children);
        shape[i] = *kinds.entry(key).or_insert(i);
    }
    drop(kinds);
    let mut seen = vec![(usize::MAX, 0); nodes.len()];
    for i in order {
        if nodes[i].children.len() < 2 { continue; }
        let mut children = core::mem::take(&mut nodes[i].children);
        children.retain(|&j| {
            let pair = &mut seen[shape[j]];
            if pair.0 != i { *pair = (i, j); return true; }
            nodes[pair.1].repeat += 1;
            false
        });
        nodes[i].children = children;
    }
}
