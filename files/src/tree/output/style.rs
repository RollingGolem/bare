use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Graphics { Ascii, Ansi, Latin, ShiftJis, EucJp, EucKr, Jis, Pc, Gb, Utf8, Big5, Koi }
use Graphics::*;

// Aliases are also the public diagnostic for a missing --charset argument.
const CHARSETS: &[(Graphics, Arg, Arg)] = &[
    (Ansi, b"\x1b(0\xa9\x1b(B", b"ANSI"),
    (Latin, b"&copy;", b"ISO-8859-1 ISO-8859-1:1987 ISO_8859-1 latin1 l1 IBM819 CP819 csISOLatin1 ISO-8859-3 ISO_8859-3:1988 ISO_8859-3 latin3 ls csISOLatin3"),
    (Latin, b"(c)", b"ISO-8859-7 ISO_8859-7:1987 ISO_8859-7 ELOT_928 ECMA-118 greek greek8 csISOLatinGreek ISO-8859-8 ISO_8859-8:1988 iso-ir-138 ISO_8859-8 hebrew csISOLatinHebrew ISO-8859-9 ISO_8859-9:1989 iso-ir-148 ISO_8859-9 latin5 l5 csISOLatin5"),
    (ShiftJis, b"(c)", b"Shift_JIS MS_Kanji csShiftJIS"),
    (EucJp, b"(c)", b"EUC-JP Extended_UNIX_Code_Packed_Format_for_Japanese csEUCPkdFmtJapanese"),
    (EucKr, b"(c)", b"EUC-KR csEUCKR"),
    (Jis, b"(c)", b"ISO-2022-JP csISO2022JP ISO-2022-JP-2 csISO2022JP2"),
    (Pc, b"(c)", b"IBM437 cp437 437 csPC8CodePage437 IBM852 cp852 852 csPCp852 IBM863 cp863 863 csIBM863 IBM855 cp855 855 csIBM855 IBM865 cp865 865 csIBM865 IBM866 cp866 866 csIBM866"),
    (Pc, b"\x97", b"IBM850 cp850 850 csPC850Multilingual IBM00858 CCSID00858 CP00858 PC-Multilingual-850+euro"),
    (Pc, b"\xb8", b"IBM869 cp869 869 cp-gr csIBM869"),
    (Gb, b"(c)", b"GB2312 csGB2312"),
    (Utf8, "©".as_bytes(), b"UTF-8 utf8"),
    (Big5, b"(c)", b"Big5 csBig5"),
    (Ascii, b"\xf9", b"VISCII csVISCII"),
    (Koi, b"\xbf", b"KOI8-R csKOI8R KOI8-U"),
    (Ascii, b"\xa9", b"ISO-8859-1-Windows-3.1-Latin-1 csWindows31Latin1 ISO-8859-2-Windows-Latin-2 csWindows31Latin2 windows-1250 windows-1251 windows-1253 windows-1254 windows-1255 windows-1256 windows-1256 windows-1257"),
];

#[cold]
pub(in crate::tree) fn missing_charset() -> ! {
    let mut b = b"Missing argument to --charset\nValid charsets include:\n".to_vec();
    for (_,_,names) in CHARSETS {
        for name in names.split(|&c| c == b' ') { b.extend(b"  "); b.extend(name); b.push(b'\n'); }
    }
    fail(&[&b])
}

pub(super) struct Lines {
    pub branch: Vec<u8>, pub last: Vec<u8>, pub pipe: Vec<u8>, pub blank: Vec<u8>, pub unicode: bool, pub copyright: Arg,
}

impl Lines {
    pub fn new(o: &Options) -> Self {
        let name = if o.ansi { b"ANSI" } else { o.charset };
        let (graphics, copyright) = CHARSETS.iter().find(|(_,_,names)| names.split(|&c| c == b' ').any(|s| s.eq_ignore_ascii_case(name)))
            .map(|&(g,c,_)| (g,c)).unwrap_or((Ascii, b"(c)"));
        let unicode = graphics == Utf8;
        let width = o.width;
        let bars = width - 1 - o.gap as usize;
        let [branch,last,pipe,horiz,end]: [Arg; 5] = match graphics {
            Ansi => [b"\x1b(0t", b"\x1b(0m", b"\x1b(0x", b"q", b"\x1b(B"],
            Utf8 => ["├".as_bytes(), "└".as_bytes(), "│".as_bytes(), "─".as_bytes(), b""],
            Pc => [b"\xc3", b"\xc0", b"\xb3", b"\xc4", b""],
            ShiftJis => [b"\x84\xa5", b"\x84\xa4", b"\x84\xa0", b"\x84\x9f", b""],
            EucJp => [b"\xa8\xa7", b"\xa8\xa6", b"\xa8\xa2", b"\xa8\xa1", b""],
            EucKr => [b"\xa6\xa7", b"\xa6\xa6", b"\xa6\xa2", b"\xa6\xa1", b""],
            Jis => [b"\x1b$B('", b"\x1b$B(&", b"\x1b$B(\"", b"\x1b$B(!", b"\x1b(B"],
            Gb => [b"\xa9\xc0", b"\xa9\xb8", b"\xa9\xa6", b"\xa9\xa4", b""],
            Big5 => [b"\xa2u", b"\xa2|", b"\xa2x", b"\xa2w", b""],
            Koi => [b"\x86", b"\x84", b"\x81", b"\x80", b""],
            Ascii | Latin => [if bars == 0 { b"+" } else { b"|" },
                if graphics == Latin { b"&middot;" } else { b"\x60" }, b"|", b"-", b""],
        };
        let gap: &[u8] = if !o.gap { b"" } else if o.format == Format::Html { b"&nbsp;" } else { b" " };
        let line = |first: &[u8]| [first, &horiz.repeat(bars), end, gap].concat();
        let pad = if unicode { "\u{a0}" } else { " " }.as_bytes().repeat(bars);
        let pipe = if graphics == Jis { [pipe, end, &pad, gap].concat() } else { [pipe, &pad, end, gap].concat() };
        Self { branch: line(branch), last: line(last), pipe, blank: if o.format == Format::Html { b"&nbsp;".repeat(width) } else { vec![b' '; width] }, unicode, copyright }
    }
}

#[derive(Default)]
pub(super) struct Colors {
    codes: Vec<(Arg, Arg)>, builtin: bool, target: bool, reset: Vec<u8>, left: Arg, right: Arg,
    suffixes: Vec<(Arg, Arg, u32)>, last: Vec<u32>, any: Option<Arg>,
}

impl Colors {
    pub fn new(o: &Options) -> Self {
        if !o.color || o.format != Format::Text { return Self::default(); }
        let mut c = Self::default();
        let spec = rt::getenv(b"TREE_COLORS").or_else(|| rt::getenv(b"LS_COLORS")).filter(|s| !s.is_empty());
        c.builtin = spec.is_none();
        let spec = spec.unwrap_or(b"di=01;34:ln=01;36:ex=01;32:pi=40;33:so=01;35:or=40;31;01:no=00:mi=00:fi=00:bd=40;33;01:cd=40;33;01");
        for pair in spec.split(|&b| b == b':') {
            let Some(k) = rt::memchr(pair, b'=') else { continue };
            let (key, value) = (&pair[..k], &pair[k+1..]);
            if value.is_empty() { continue; }
            if let Some(suffix) = key.strip_prefix(b"*") {
                // Chain rules by last byte, keeping last-match precedence.
                if let Some(&b) = suffix.last() {
                    if c.last.is_empty() { c.last.resize(256, 0); }
                    let i = &mut c.last[b as usize];
                    c.suffixes.push((suffix, value, *i));
                    *i = c.suffixes.len() as u32;
                } else { c.last.clear(); c.suffixes.clear(); c.any = Some(value); }
            } else {
                c.target |= key == b"ln" && value.eq_ignore_ascii_case(b"target");
                c.codes.push((key, value));
            }
        }
        c.left = c.get(b"lc").unwrap_or(b"\x1b[");
        c.right = c.get(b"rc").unwrap_or(b"m");
        c.reset = c.get(b"ec").map(|s| s.to_vec()).unwrap_or_else(|| [c.left, c.get(b"rs").unwrap_or(b"0"), c.right].concat());
        c
    }
    fn get(&self, key: &[u8]) -> Option<Arg> { self.codes.iter().rev().find(|e| e.0 == key).map(|e| e.1) }
    fn suffix(&self, name: &[u8]) -> Option<Arg> {
        if !self.builtin {
            let mut i = name.last().and_then(|&b| self.last.get(b as usize)).copied().unwrap_or(0);
            while i != 0 {
                let (s, color, prev) = self.suffixes[i as usize-1];
                if name.ends_with(s) { return Some(color); }
                i = prev;
            }
            return self.any;
        }
        let dot = name.iter().rposition(|&c| c == b'.')?;
        match &name[dot+1..] {
            b"Z" | b"ZIP" | b"arj" | b"bz2" | b"deb" | b"gz" | b"lzh" | b"rpm" | b"tar" | b"taz" |
            b"tb2" | b"tbz" | b"tbz2" | b"tgz" | b"z" | b"zip" | b"zoo" => Some(b"01;31"),
            b"BAT" | b"CMD" | b"COM" | b"DLL" | b"EXE" | b"bat" | b"cmd" | b"com" | b"dll" | b"exe" => Some(b"01;32"),
            b"ASF" | b"AVI" | b"BMP" | b"FLAC" | b"GIF" | b"JPEG" | b"JPG" | b"MOV" | b"MP3" | b"MPEG" |
            b"MPG" | b"OGG" | b"RM" | b"TGA" | b"TIF" | b"WAV" | b"WMV" | b"asf" | b"avi" | b"bmp" |
            b"flac" | b"gif" | b"jpeg" | b"jpg" | b"mov" | b"mp3" | b"mpeg" | b"mpg" | b"ogg" | b"ppm" |
            b"rm" | b"tga" | b"tif" | b"wav" | b"wmv" | b"xbm" | b"xpm" => Some(b"01;35"),
            _ => None,
        }
    }
    fn color(&self, name: &[u8], mode: u32, to: u32) -> Option<Arg> {
        let bit = |mask, code| if mode & mask != 0 { self.get(code) } else { None };
        match mode & sys::S_IFMT {
            LINK => {
                let code = self.get(b"ln");
                if self.target {
                    if to == 0 { self.get(b"or").or_else(|| self.get(b"no")) }
                    else if to & sys::S_IFMT == LINK { Some(b"01;36") }
                    else { self.color(name, to, to) }
                } else if to == 0 { self.get(b"or").or(code) } else { code }
            }
            DIR => (if mode & 2 != 0 { bit(0o1000, b"tw").or_else(|| self.get(b"ow")) }
                else { bit(0o1000, b"st") }).or_else(|| self.get(b"di")),
            sys::S_IFIFO => self.get(b"pi"),
            0o140000 => self.get(b"so"),
            0o020000 => self.get(b"cd"),
            0o060000 => self.get(b"bd"),
            FILE => bit(0o4000, b"su").or_else(|| bit(0o2000, b"sg")).or_else(|| bit(0o111, b"ex"))
                .or_else(|| self.suffix(name)).or_else(|| self.get(b"fi")),
            _ if mode == 0 => self.get(b"mi").or_else(|| self.get(b"no")),
            _ => self.get(b"no"),
        }
    }
    pub fn start(&self, name: &[u8], mode: u32, target: u32, out: &mut Vec<u8>) -> bool {
        let mode = if self.target && target == 1 { target } else { mode };
        if let Some(code) = self.color(name, mode, target) {
            out.extend(self.left); out.extend(code); out.extend(self.right); true
        } else { false }
    }
    pub fn reset(&self, out: &mut Vec<u8>) { out.extend(&self.reset); }
}
