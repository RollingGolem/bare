use alloc::sync::Arc;
use crate::{glob::Glob, Arg, Options};
use bare::{locale::Coll, prelude::*, regex::{self, Regex, Syn, Whole}, rt, scan::{Scan, PAD}};

#[derive(Clone, Copy, PartialEq)]
pub enum Mode { Regex, Glob, Fixed, Exact }

// bare's Rust syntax also accepts Perl constructs that fd must reject.
fn compatible(s: &[u8]) -> Option<()> {
    let (mut i, mut size, mut class) = (0, s.len(), false);
    while i < s.len() {
        match s[i] {
            b'\\' => {
                i += 1;
                let c = *s.get(i)?;
                if !c.is_ascii() || c.is_ascii_alphanumeric() && !b"AbBdDsSwWzafnrtv".contains(&c) { return None; }
            }
            b'[' if class => return None,
            b'[' => class = true,
            b']' => class = false,
            _ if class => (),
            b'(' if s.get(i + 1) == Some(&b'?') => {
                let tail = &s[i + 2..];
                if ![&b":"[..], b"i)", b"i:", b"-i)", b"-i:", b"s)", b"s:"].iter().any(|f| tail.starts_with(f)) { return None; }
            }
            b'{' => {
                if i == 0 || b"(|^$?*+}".contains(&s[i - 1]) { return None; }
                let end = i + rt::memchr(&s[i..], b'}')?;
                let spec = &s[i + 1..end];
                if !spec.iter().all(|&c| c == b',' || c.is_ascii_digit()) { return None; }
                let mut bounds = spec.split(|&c| c == b',');
                let lo = crate::number(bounds.next()?)?;
                let hi = match bounds.next() { None | Some(b"") => lo, Some(v) => crate::number(v)? };
                if bounds.next().is_some() || hi < lo { return None; }
                size = size.checked_mul(hi.max(1))?;
                if size > 8192 { return None; }
                i = end;
            }
            _ => ()
        }
        i += 1;
    }
    Some(())
}

fn upper(s: &[u8], mode: Mode) -> bool {
    let mut chars = core::str::from_utf8(s).unwrap().chars();
    while let Some(c) = chars.next() {
        if mode == Mode::Regex && c == '\\' { chars.next(); }
        else if c.is_uppercase() { return true; }
    }
    false
}

const META: &[u8] = b".^$*+?()[]{}|\\";
fn literal(s: &[u8], fold: bool) -> Vec<u8> {
    let mut v = vec![];
    for ch in core::str::from_utf8(s).unwrap().chars() {
        // Rust's Unicode case folding keeps dotted and dotless I separate from ASCII.
        if fold && matches!(ch, 'I' | 'i') { v.extend_from_slice(b"(?-i:[Ii])"); continue; }
        let single = fold && matches!(ch, 'İ' | 'ı');
        if single { v.extend_from_slice(b"(?-i:"); }
        if ch.is_ascii() && META.contains(&(ch as u8)) { v.push(b'\\'); }
        bare::locale::push_utf8(&mut v, ch as u32);
        if single { v.push(b')'); }
    }
    v
}

fn regex(p: &[u8], icase: bool, whole: Whole) -> Option<Scan> {
    let mode = regex::Mode { utf8: true, coll: Coll::Code, icase };
    let r = Regex::any(&[p], mode, Syn::Rust, whole).ok()?;
    Some(Scan::new(r, 0))
}

fn hidden(s: &[u8]) -> Option<bool> {
    let s = s.strip_prefix(b"(?i)").or_else(|| s.strip_prefix(b"(?-i)")).unwrap_or(s);
    let Some(rest) = s.strip_prefix(b"^").or_else(|| s.strip_prefix(b"\\A")) else { return Some(false) };
    let Some(tail) = rest.strip_prefix(b"\\.").or_else(|| rest.strip_prefix(b"[.]")) else {
        if rest.starts_with(b"(?:") || rest.starts_with(b"[..") { return None; }
        return Some(false);
    };
    if tail.contains(&b'|') || tail.starts_with(b"{") { return None; }
    Some(!matches!(tail.first(), Some(b'+' | b'?' | b'*')))
}

fn special_i(s: &[u8]) -> bool {
    s.contains(&0xc4) && s.windows(2).any(|w| matches!(w, [0xc4, 0xb0 | 0xb1]))
}

#[derive(Clone, Default)]
pub struct Patterns {
    pub error: Vec<u8>, check_i: bool, dot: bool, globs: Vec<Arc<Glob>>, searches: Vec<Scan>, text: Vec<u8>,
}

impl Patterns {
    pub fn new(patterns: &[Arg], mode: Mode, case: Option<bool>, o: &Options, positional: bool) -> Option<Self> {
        if patterns.len() > 16 || patterns.iter().any(|p| p.len() > 512) { return None; }
        let fold = case.unwrap_or_else(|| !patterns.iter().any(|p| upper(p, mode)));
        let mut set = Self::default();
        if !o.full && positional {
            if let Some(p) = patterns.iter().find(|p| p.contains(&b'/')) {
                let p = core::str::from_utf8(p).ok()?;
                set.error = format!("[fd error]: The search pattern '{p}' contains a path-separation character and will not lead to any search results.\n\nIf you want to search for all files inside the '{p}' directory, use a match-all pattern:\n\n  fd . '{p}'\n\nInstead, if you want your pattern to match the full file path, use:\n\n  fd --full-path '{p}'\n").into_bytes();
                return Some(set);
            }
        }
        let mut dot_only = false;
        for &p in patterns {
            if p.is_empty() && mode != Mode::Exact && (mode != Mode::Glob || patterns.len() == 1) { continue; }
            match mode {
                Mode::Glob => {
                    dot_only |= p.starts_with(b".");
                    set.globs.push(Arc::new(Glob::new(p, fold)?));
                }
                Mode::Regex if p == b"." => set.dot = true,
                Mode::Regex if p.iter().any(|c| META.contains(c)) => {
                    compatible(p)?;
                    if fold || rt::memmem(p, b"(?i").is_some() {
                        if special_i(p) { return None; }
                        let p = p.strip_prefix(b"(?i)").unwrap_or(p);
                        set.check_i |= p.iter().any(|c| matches!(c, b'i' | b'I')) || p.windows(3).any(|w| {
                            w[1] == b'-' && b"iI".iter().any(|c| (w[0]..=w[2]).contains(c))
                        });
                    }
                    if !o.hidden { dot_only |= hidden(p)?; }
                    set.searches.push(regex(&[&b"(?s)"[..], p].concat(), fold, Whole::No)?);
                }
                Mode::Fixed | Mode::Exact | Mode::Regex => {
                    dot_only |= mode == Mode::Exact && p.starts_with(b".");
                    set.searches.push(regex(&literal(p, fold), fold, if mode == Mode::Exact { Whole::Line } else { Whole::No })?);
                }
            }
        }
        if dot_only && !o.hidden {
            set.error = b"[fd error]: The pattern(s) seems to only match files with a leading dot, but hidden files are filtered by default. Consider adding -H/--hidden to search hidden files as well or adjust your search pattern(s).\n".to_vec();
        }
        Some(set)
    }

    pub fn supported(&self, s: &[u8]) -> bool { !self.check_i || !special_i(s) }

    pub fn matches(&mut self, s: &[u8]) -> bool {
        if self.dot && !s.is_ascii() && !s.utf8_chunks().any(|c| !c.valid().is_empty()) { return false; }
        if !self.globs.iter().all(|p| p.matches(s, s, false)) { return false; }
        if self.searches.is_empty() { return true; }
        // A filename is one NUL-terminated record, even if it contains newlines.
        self.text.clear();
        self.text.extend_from_slice(s);
        self.text.resize(s.len() + 1 + PAD, 0);
        self.searches.iter_mut().all(|r| r.find(&self.text[..s.len() + 1], 0).is_some())
    }
}

// -e requires a character before the dot and always ignores case.
pub fn extension(name: &[u8], ext: &[u8]) -> bool {
    let n = if name.is_ascii() && ext.is_ascii() {
        if name.len() < ext.len() + 2 || !name[name.len() - ext.len()..].eq_ignore_ascii_case(ext) { return false; }
        name.len() - ext.len()
    } else {
        let mut end = name.len();
        for c in core::str::from_utf8(ext).unwrap().chars().rev() {
            let Some(i) = name[..end].iter().rposition(|b| b & 0xc0 != 0x80) else { return false };
            let (x, len) = bare::locale::decode(name, i, true);
            let fold = |c| match c { 0x130 | 0x131 => c, _ => bare::locale::upper(bare::locale::lower(c)) };
            if i + len != end || fold(x) != fold(c as u32) { return false; }
            end = i;
        }
        end
    };
    if n < 2 || name[n - 1] != b'.' || name[n - 2] == b'\n' { return false; }
    let stem = &name[..n - 1];
    stem.last().unwrap().is_ascii() || stem.utf8_chunks().last().is_some_and(|c| c.invalid().is_empty())
}
