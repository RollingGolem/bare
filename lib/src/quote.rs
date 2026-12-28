// Names shown the way GNU's tools do: for a shell, for C or in quotation marks.
use crate::{locale as loc, prelude::*};

#[derive(Clone, Copy, PartialEq)]
pub enum Style { Literal, Shell, ShellAlways, ShellEscape, ShellEscapeAlways, C, Escape, Locale, Clocale }
/// Whether a terminal shows it as one character. Bytes that aren't UTF-8 are 0xDC80 and up.
pub fn printable(c: u32) -> bool { if c < 128 { (32..127).contains(&c) } else { loc::cur(0).utf8 && !(0xDC80..0xDD00).contains(&c) && loc::is(8, c) } }
pub fn quote(s: &[u8], style: Style, o: &mut Vec<u8>) {
    use Style::*;
    let utf8 = loc::cur(0).utf8;
    let name = |c: u8| match c { 7 => b'a', 8 => b'b', 9 => b't', 10 => b'n', 11 => b'v', 12 => b'f', 13 => b'r', _ => 0 };
    match style {
        Literal => o.extend_from_slice(s),
        Shell | ShellAlways | ShellEscape | ShellEscapeAlways => {
            let esc = matches!(style, ShellEscape | ShellEscapeAlways);
            let special = |i: usize, c: u8| match c { b'#' | b'~' => i == 0, b'{' | b'}' => s.len() == 1, b' ' | b'!' | b'"' | b'$' | b'&' | b'(' | b')' | b'*' | b';' | b'<' | b'=' | b'>' | b'?' | b'[' | b'^' | b'`' | b'|' | b'\\' | b'\'' => true, 9..=13 | 0..=8 | 14..=31 | 127 => true, _ => false };
            let mut odd = false;
            let mut need = s.is_empty() || matches!(style, ShellAlways | ShellEscapeAlways);
            let mut i = 0;
            while i < s.len() { let (c, n) = loc::decode(s, i, utf8); if c < 128 { need |= special(i, c as u8) && (esc || c as u8 >= 32 || (9..=13).contains(&c)); } if !printable(c) { odd = true; if esc { need = true; } } i += n; }
            if !need { o.extend_from_slice(s); return; }
            // Double quotes are nicer around an apostrophe, if nothing else needs care.
            if s.contains(&b'\'') && !(odd && esc) && s.iter().enumerate().all(|(i, c)| *c >= 128 || c.is_ascii_alphanumeric() || b" '%+,-./:@]_".contains(c) || i == 0 && b"#~".contains(c)) { o.push(b'"'); o.extend_from_slice(s); o.push(b'"'); return; }
            o.push(b'\'');
            let (mut i, mut open) = (0, false);
            while i < s.len() {
                let (c, n) = loc::decode(s, i, utf8);
                if esc && !printable(c) {
                    if !open { o.extend(b"'$'"); open = true; }
                    for &b in &s[i..i + n] { let k = name(b); if k != 0 { o.extend([b'\\', k]); } else { o.extend(format!("\\{:03o}", b).bytes()); } }
                } else {
                    if open && c != b'\'' as u32 { o.extend(b"''"); }
                    open = false;
                    if c == b'\'' as u32 { o.extend(b"'\\''"); } else { o.extend_from_slice(&s[i..i + n]); }
                }
                i += n;
            }
            o.push(b'\'');
        }
        C | Escape | Locale | Clocale => {
            let (a, b): (&[u8], &[u8]) = match style { C => (b"\"", b"\""), Escape => (b"", b""), Locale | Clocale if utf8 => ("\u{2018}".as_bytes(), "\u{2019}".as_bytes()), Clocale => (b"\"", b"\""), _ => (b"'", b"'") };
            o.extend_from_slice(a);
            let mut i = 0;
            while i < s.len() {
                let (c, n) = loc::decode(s, i, utf8);
                if c == b'\\' as u32 || style == Escape && c == 32 || !b.is_empty() && s[i..].starts_with(b) { o.push(b'\\'); o.extend_from_slice(&s[i..i + n]); }
                else if printable(c) { o.extend_from_slice(&s[i..i + n]); }
                else { for &b in &s[i..i + n] { let k = name(b); if k != 0 { o.extend([b'\\', k]); } else { o.extend(format!("\\{:03o}", b).bytes()); } } }
                i += n;
            }
            o.extend_from_slice(b);
        }
    }
}
