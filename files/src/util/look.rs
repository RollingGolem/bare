use super::*;
use core::cmp::Ordering;

const LONG: &[Long] = &[
    opt("alternative", b'a', 0), opt("alphanum", b'd', 0), opt("ignore-case", b'f', 0),
    opt("terminate", b't', 1), VERSION, HELP,
];
const USAGE: Arg = b"Usage: look [options] <string> [file]
Print matching lines from a sorted file. Without a file, use -df and the dictionary.
  -a, --alternative     use the alternative dictionary
  -d, --alphanum        compare only blanks and alphanumeric characters
  -f, --ignore-case     ignore case
  -t, --terminate CHAR  end the prefix just after CHAR
  -h, --help            show help
  -V, --version         show version
";

fn keep(c: u8) -> bool { c.is_ascii_alphanumeric() || matches!(c, b' ' | b'\t') }

struct Prefix<'a> { key: &'a [u8], dict: bool, fold: bool }
impl Prefix<'_> {
    fn compare(&self, line: &[u8]) -> Ordering {
        let mut bytes = line.iter().copied().take_while(|&c| c != b'\n');
        for &k in self.key {
            let Some(c) = bytes.find(|&c| !self.dict || keep(c)) else { return Ordering::Less };
            let d = if self.fold { c.to_ascii_lowercase() } else { c };
            if d != k { return d.cmp(&k); }
        }
        Ordering::Equal
    }

    fn print(&self, file: &[u8]) -> i32 {
        if self.key.is_empty() { output(file); return 0; }
        let next = |p, end| rt::memchr(&file[p..end], b'\n').map_or(end, |n| p + n + 1);
        let (mut lo, mut hi) = (0, file.len());
        // Probe the line after the midpoint. Stop when it would be the upper bound.
        loop {
            let p = next(lo + (hi - lo) / 2, hi);
            if p == hi { break; }
            if self.compare(&file[p..hi]) == Ordering::Less { lo = p; } else { hi = p; }
        }
        while lo < file.len() {
            match self.compare(&file[lo..]) {
                Ordering::Less => lo = next(lo, file.len()),
                Ordering::Greater => return 1,
                Ordering::Equal => break,
            }
        }
        if lo == file.len() { return 1; }
        let mut end = lo;
        loop {
            end = next(end, file.len());
            if end - lo >= 64 << 10 { output(&file[lo..end]); lo = end; }
            if end == file.len() || self.compare(&file[end..]) != Ordering::Equal { break; }
        }
        output(&file[lo..end]);
        0
    }
}

pub(super) fn run(args: Args) -> i32 {
    let mut o = options(args, b"t", LONG);
    let (mut alt, mut dict, mut fold, mut term) = (false, false, false, None);
    while let Some((c, arg)) = o.next() {
        match c as u8 {
            b'a' => alt = true,
            b'd' => dict = true,
            b'f' => fold = true,
            b't' => term = arg.unwrap().first().copied(),
            b'h' | b'V' => return info(c as u8, USAGE),
            _ => o.invalid(c),
        }
    }
    let (word, path) = match o.free.as_slice() {
        [word, path] => (*word, *path),
        [word] => {
            dict = true;
            fold = true;
            let file = if alt { b"/usr/share/dict/web2" } else {
                rt::getenv(b"WORDLIST").filter(|p| unsafe { sys::access(p.as_ptr(), 4) == 0 }).unwrap_or(b"/usr/share/dict/words")
            };
            (*word, file)
        }
        _ => mistake(b"bad usage"),
    };
    let end = term.and_then(|c| rt::memchr(word, c)).map_or(word.len(), |i| i + 1);
    let mut normalized;
    let mut key = &word[..end];
    if dict || fold {
        normalized = key.to_vec();
        if dict { normalized.retain(|&c| keep(c)); }
        if fold { normalized.make_ascii_lowercase(); }
        key = &normalized;
    }
    let fail = |e| die(1, &[path, b": ", &sys::strerr(e)]);
    let fd = unsafe { sys::open(sys::cstr(path).as_ptr(), sys::O_RDONLY, 0) };
    if fd < 0 { fail(sys::errno()); }
    let len = sys::do_fstat(fd).unwrap_or_else(|| fail(sys::errno())).size as usize;
    let p = unsafe { rt::call(9, 0, len, 1, 1, fd as usize, 0) }; // mmap(PROT_READ, MAP_SHARED)
    if p < 0 { fail(-p as i32); }
    let file = unsafe { core::slice::from_raw_parts(p as *const u8, len) };
    Prefix { key, dict, fold }.print(file)
}
