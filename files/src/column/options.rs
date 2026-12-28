use super::*;

const LONG: &[Long] = &[
    Long("columns", b'c' as u32, 1), Long("color", 256, 2), Long("fillrows", b'x' as u32, 0),
    Long("help", b'h' as u32, 0), Long("input-separator", b's' as u32, 1), Long("json", b'J' as u32, 0),
    Long("keep-empty-lines", b'L' as u32, 0), Long("output-separator", b'o' as u32, 1),
    Long("output-width", b'c' as u32, 1), Long("separator", b's' as u32, 1), Long("table", b't' as u32, 0),
    Long("table-colorscheme", 257, 1), Long("table-columns", b'N' as u32, 1), Long("table-column", b'C' as u32, 1),
    Long("table-columns-limit", b'l' as u32, 1), Long("table-hide", b'H' as u32, 1), Long("table-name", b'n' as u32, 1),
    Long("table-maxout", b'm' as u32, 0), Long("table-noextreme", b'E' as u32, 1), Long("table-noheadings", b'd' as u32, 0),
    Long("table-order", b'O' as u32, 1), Long("table-right", b'R' as u32, 1), Long("table-truncate", b'T' as u32, 1),
    Long("table-wrap", b'W' as u32, 1), Long("table-empty-lines", b'L' as u32, 0), Long("table-header-repeat", b'e' as u32, 0),
    Long("table-header-as-columns", b'K' as u32, 0), Long("tree", b'r' as u32, 1), Long("tree-id", b'i' as u32, 1),
    Long("tree-parent", b'p' as u32, 1), Long("use-spaces", b'S' as u32, 1), Long("version", b'V' as u32, 0),
    Long("wrap-separator", 258, 1),
];

pub(super) fn info(rev: bool, c: u8) -> i32 {
    if c == b'V' {
        write(&[cli::base(cli::name()), b" from util-linux 2.42.4\n"].concat(), false);
    } else if rev {
        write(b"
Usage:
 rev [options] [<file> ...]

Reverse lines characterwise.

Options:
 -0, --zero     use the NUL byte as line separator
 -h, --help     display this help
 -V, --version  display version

For more details see rev(1).
", false);
    } else {
        write(b"
Usage:
 column [options] [<file>...]

Columnate lists.

Options:
 -t, --table                      create a table
 -n, --table-name <name>          table name for JSON output
 -O, --table-order <columns>      specify order of output columns
     --table-colorscheme <name>   specify color scheme name
 -C, --table-column <properties>  define column
 -N, --table-columns <names>      comma separated columns names
 -l, --table-columns-limit <num>  maximal number of input columns
 -E, --table-noextreme <columns>  don't count long text in these columns
                                    to the column's width
 -d, --table-noheadings           don't print header
 -m, --table-maxout               fill all available space
 -e, --table-header-repeat        repeat header for each page
 -K, --table-header-as-columns    use the first row as table header
 -H, --table-hide <columns>       don't print the columns
 -R, --table-right <columns>      right align text in these columns
 -T, --table-truncate <columns>   truncate text in the columns when necessary
 -W, --table-wrap <columns>       wrap text in the columns when necessary
     --wrap-separator <string>    wrap at this separator (requires --table-wrap)
 -L, --keep-empty-lines           don't ignore empty lines
 -J, --json                       use JSON output format for table

 -r, --tree <column>              column to use tree-like output for the table
 -i, --tree-id <column>           line ID to specify child-parent relation
 -p, --tree-parent <column>       parent to specify child-parent relation

 -c, --output-width <width>       width of output in number of characters
 -o, --output-separator <string>  columns separator for table output
                                    (default is two spaces)
 -s, --input-separator, --separator <string>
                                    possible table delimiters
 -x, --fillrows                   fill rows before columns
 -S, --use-spaces <number>        minimal whitespaces between columns (no tabs)

     --color[=<when>]             colorize output (auto, always or never)
                                    colors are enabled by default

 -h, --help                       display this help
 -V, --version                    display version

For more details see column(1).
", false);
    }
    0
}

type Arg = &'static [u8];

#[derive(Default)]
pub(super) struct Config {
    pub files: Vec<Arg>,
    pub table: bool, pub across: bool, pub keep: bool, pub width: usize, pub spaces: Option<usize>,
    pub input: Option<Arg>, pub output: Arg, pub limit: usize,
    pub header: bool, pub first: bool, pub repeat: bool, pub maxout: bool, pub json: bool,
    pub names: Option<Arg>, pub props: Vec<Arg>, pub title: Arg,
    pub hide: Arg, pub right: Arg, pub truncate: Arg, pub ignore: Arg, pub wrap: Arg, pub order: Arg,
    pub wrap_sep: Option<Arg>, pub tree: Option<Arg>, pub id: Option<Arg>, pub parent: Option<Arg>,
    pub color: bool, pub scheme: Vec<u8>, pub height: usize,
}

fn integer(s: &[u8]) -> Result<usize, bool> {
    let mut tail = s;
    while matches!(tail.first(), Some(b' ' | 9..=13)) { tail = &tail[1..]; }
    let neg = tail.first() == Some(&b'-');
    if neg || tail.first() == Some(&b'+') { tail = &tail[1..]; }
    if tail.is_empty() { return Err(false); }
    let mut n = 0usize;
    for &b in tail {
        if !b.is_ascii_digit() { return Err(false); }
        n = n.checked_mul(10).and_then(|n| n.checked_add((b - b'0') as usize)).ok_or(true)?;
        if neg && n != 0 { return Err(true); }
    }
    if n > u32::MAX as usize { Err(true) } else { Ok(n) }
}

fn count(s: &[u8], kind: &[u8]) -> usize {
    integer(s).unwrap_or_else(|overflow| die(1, &[b"invalid ", kind, b" argument: '", s, b"'",
        if overflow { b": Numerical result out of range" } else { b"" }]))
}

fn conflict(a: u8, b: u8) -> ! {
    let name = |x| LONG.iter().find(|l| l.1 == x as u32).unwrap().0.as_bytes();
    die(1, &[b"options --", name(a), b" and --", name(b), b" cannot be combined"])
}

impl Config {
    pub fn parse(args: &[Arg]) -> Option<Self> {
        let mut o = Options::new(args, b"nOCNlEHRTWripcosS", b"", LONG, usage);
        let mut win = [0u16; 4];
        unsafe { rt::call(16, 1, 0x5413, win.as_mut_ptr() as usize, 0, 0, 0); }
        let env = |k: &[u8], n| rt::getenv(k).and_then(|s| integer(s).ok()).filter(|&v| v > 0).unwrap_or(n);
        let width = if win[1] > 0 { win[1] as usize } else { env(b"COLUMNS", 80) };
        let height = if win[0] > 0 { win[0] as usize } else { env(b"LINES", 24) };
        let mut cfg = Self { width, height, output: b"  ", limit: usize::MAX, title: b"table", ..Self::default() };
        let (mut explicit, mut scheme) = (false, None);
        let (mut mode, mut columns, mut need_table, mut noheader, mut color) = (0, 0, false, false, None);
        while let Some((code, val)) = o.next() {
            let arg = val.unwrap_or_default();
            match code {
                256 => {
                    explicit = true;
                    color = if val.is_none() || arg.eq_ignore_ascii_case(b"auto") { None }
                        else if arg.eq_ignore_ascii_case(b"always") { Some(true) }
                        else if arg.eq_ignore_ascii_case(b"never") { Some(false) }
                        else { die(1, &[b"unsupported color mode: ", arg]); };
                    continue;
                }
                257 => { scheme = val; continue; }
                258 => { cfg.wrap_sep = val; continue; }
                _ => (),
            }
            let c = code as u8;
            need_table |= b"nOCNEHRTW".contains(&c);
            if b"CNK".contains(&c) {
                if columns != 0 && columns != c { conflict(columns, c); }
                columns = c;
            }
            match c {
                b'h' | b'V' => { info(false, c); return None; }
                b't' | b'x' | b'J' => {
                    if mode != 0 && (mode == b'x') != (c == b'x') { conflict(mode, c); }
                    cfg.json |= c == b'J';
                    mode = if cfg.json { b'J' } else { c };
                    cfg.across = c == b'x';
                    cfg.table = !cfg.across;
                }
                b'K' => { cfg.first = true; cfg.table = true; }
                b'N' => cfg.names = val,
                b'C' => cfg.props.push(arg),
                b'L' => cfg.keep = true,
                b'd' => noheader = true,
                b'm' => cfg.maxout = true,
                b'e' => cfg.repeat = true,
                b'n' => cfg.title = arg,
                b'O' => cfg.order = arg,
                b'H' => cfg.hide = arg,
                b'R' => cfg.right = arg,
                b'T' => cfg.truncate = arg,
                b'E' => cfg.ignore = arg,
                b'W' => cfg.wrap = arg,
                b'r' => cfg.tree = val,
                b'i' => cfg.id = val,
                b'p' => cfg.parent = val,
                b'c' => cfg.width = if arg == b"unlimited" { 0 } else { count(arg, b"columns") },
                b'S' => cfg.spaces = Some(count(arg, b"spaces")),
                b'l' => {
                    cfg.limit = count(arg, b"columns limit");
                    if cfg.limit == 0 { die(1, &[b"columns limit must be greater than zero"]); }
                }
                b'o' => cfg.output = arg,
                b's' => {
                    let mut s = arg;
                    while !s.is_empty() {
                        let (c, n) = glyph(s);
                        if c == u32::MAX || n == 0 { die(1, &[b"failed to parse input separator: ", &sys::strerr(84)]); }
                        s = &s[n..];
                    }
                    cfg.input = val;
                }
                _ => o.invalid(code),
            }
        }
        if cfg.tree.is_some() {
            if cfg.id.is_none() || cfg.parent.is_none() { die(1, &[b"options --tree-id and --tree-parent are required for tree formatting"]); }
            cfg.table = true;
        }
        if cfg.json && columns == 0 { die(1, &[b"option --table-columns or --table-column required for --json"]); }
        if !cfg.table && need_table { die(1, &[b"option --table required for all --table-*"]); }
        if cfg.wrap.is_empty() { cfg.wrap_sep = None; }
        if cfg.table && (rt::getenv(b"LIBSMARTCOLS_DEBUG").is_some() || rt::getenv(b"LIBSMARTCOLS_DEBUG_PADDING").is_some()
            || rt::getenv(b"TERMINAL_COLORS_DEBUG").is_some() || cfg.wrap_sep == Some(b"")) { cli::original(args); }
        colors::init(&mut cfg, color, explicit, scheme);
        cfg.header = columns != 0 && !noheader;
        cfg.files = o.free;
        Some(cfg)
    }
}
