use crate::{file::Doc, syntax::{string, uint, Tokens, Value}, widths::{EXTRA, WIDTHS}};
use alloc::{collections::BTreeMap, vec, vec::Vec};

const WIN: &str = "•€•‚ƒ„…†‡ˆ‰Š‹Œ•Ž••‘’“”•–—˜™š›œ•žŸ";
const MAC: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»… ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄¤‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{f8ff}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";
const STD: &str = "¡¢£⁄¥ƒ§¤'“«‹›ﬁﬂ –†‡· ¶•‚„”»…‰ ¿ \x60´ˆ˜¯˘˙¨ ˚¸ ˝˛ˇ—                Æ ª    ŁØŒº     æ   ı  łøœß";

fn encoding(doc: &Doc, font: &Value, mapped: bool) -> Option<[char; 256]> {
    let mut name = b"/StandardEncoding".as_slice();
    if let Some(e) = font.get(b"/Encoding") {
        let e = doc.resolve(e)?;
        if let Some(n) = e.atom() { name = n; }
        else {
            // Differences only affect rendering when both text and advances are explicit.
            if !mapped || e.get(b"/Type").is_some() && !e.is(b"/Encoding") { return None; }
            if let Some(n) = e.get(b"/BaseEncoding") { name = n.atom()?; }
            let diff = doc.resolve(e.get(b"/Differences")?)?.array()?;
            if diff.is_empty() || diff.len() > 512 { return None; }
            let mut it = diff.iter().peekable();
            let mut end = 0;
            while let Some(v) = it.next() {
                let start = v.uint()?;
                if start < end || start > 255 { return None; }
                end = start;
                while it.next_if(|v| v.atom().is_some_and(|n| n.starts_with(b"/"))).is_some() { end += 1; }
                if end == start || end > 256 { return None; }
            }
        }
    }
    let mut chars = ['\0'; 256];
    for (c, i) in chars[32..].iter_mut().zip(32u8..=126) { *c = i as char; }
    let (start, rest) = match name {
        b"/WinAnsiEncoding" => {
            for (c, i) in chars[160..].iter_mut().zip(160u8..) { *c = i as char; }
            chars[160] = ' ';
            chars[173] = '-';
            (127, WIN)
        }
        b"/MacRomanEncoding" => (128, MAC),
        b"/StandardEncoding" => { chars[39] = '’'; chars[96] = '‘'; (161, STD) }
        _ => return None,
    };
    for (code, c) in chars[start..].iter_mut().zip(rest.chars()) {
        if c != ' ' || start == 128 { *code = c; }
    }
    Some(chars)
}

fn advance(face: usize, c: char) -> Option<f64> {
    let i = match c {
        ' '..='~' | '¡'..='ÿ' => c as usize,
        _ => match WIN.chars().position(|x| x == c) {
            Some(n) => 127 + n, None => 256 + EXTRA.chars().position(|x| x == c)?,
        },
    };
    Some(if face == 6 { if i == 177 { 603. } else { 600. } } else { WIDTHS[face][i-32] as f64 })
}

#[derive(Clone, Copy, Default)]
pub struct Glyph { pub width: f64, pub text: [char; 4] }
pub struct Font { pub wide: bool, pub ascent: f64, pub descent: f64, glyphs: Vec<Glyph> }
impl Font {
    pub fn glyph(&self, code: usize) -> Option<&Glyph> {
        let g = self.glyphs.get(code)?;
        (g.text[0] != '\0').then_some(g)
    }
    fn build(doc: &Doc, d: &Value) -> Option<Self> {
        if !d.is(b"/Font") { return None; }
        let subtype = d.name(b"/Subtype")?;
        let base = d.name(b"/BaseFont")?;
        if !base.starts_with(b"/") { return None; }
        let face = match base {
            b"/Helvetica" | b"/Helvetica-Oblique" => Some(0),
            b"/Helvetica-Bold" | b"/Helvetica-BoldOblique" => Some(1),
            b"/Times-Roman" => Some(2), b"/Times-Bold" => Some(3),
            b"/Times-Italic" => Some(4), b"/Times-BoldItalic" => Some(5),
            b"/Courier" | b"/Courier-Bold" | b"/Courier-Oblique" | b"/Courier-BoldOblique" => Some(6),
            _ => None,
        };
        let unicode = d.get(b"/ToUnicode");
        let wide = subtype == b"/Type0";
        let info = if wide {
            if d.name(b"/Encoding")? != b"/Identity-H" || unicode.is_none() { return None; }
            let [child] = doc.resolve(d.get(b"/DescendantFonts")?)?.array()? else { return None };
            let child = doc.resolve(child)?;
            if !child.is(b"/Font") || !child.name(b"/BaseFont")?.starts_with(b"/") ||
                !matches!(child.name(b"/Subtype")?, b"/CIDFontType2" | b"/CIDFontType0") { return None; }
            let info = doc.resolve(child.get(b"/CIDSystemInfo")?)?;
            if info.name(b"/Registry")? != b"(Adobe)" || info.name(b"/Ordering")? != b"(Identity)" ||
                info.get(b"/Supplement")?.uint()? != 0 { return None; }
            child
        } else {
            if !matches!(subtype, b"/Type1" | b"/TrueType") ||
                unicode.is_none() && (face.is_none() || subtype != b"/Type1" || d.get(b"/FontDescriptor").is_some()) { return None; }
            d
        };
        let (ascent, descent) = if let Some(desc) = info.get(b"/FontDescriptor") {
            let desc = doc.resolve(desc)?;
            if !desc.is(b"/FontDescriptor") || !desc.name(b"/FontName")?.starts_with(b"/") { return None; }
            desc.get(b"/Flags")?.uint()?;
            doc.rect(desc.get(b"/FontBBox")?)?;
            (desc.get(b"/Ascent")?.num()?, -desc.get(b"/Descent")?.num()?)
        } else {
            if subtype != b"/Type1" { return None; }
            match face? { 0 | 1 => (718., 207.), 6 => (629., 157.), _ => (683., 217.) }
        };
        if !(200.0..=1500.).contains(&ascent) || !(0.0..=800.).contains(&descent) { return None; }
        let mut glyphs = if wide { Vec::new() } else { vec![Glyph::default(); 256] };
        if !wide {
            let widths = info.get(b"/Widths");
            let codes = encoding(doc, d, widths.is_some() && unicode.is_some())?;
            if widths.is_none() || unicode.is_none() {
                for (g, c) in glyphs.iter_mut().zip(codes) {
                    if c == '\0' { continue; }
                    if unicode.is_none() {
                        g.text = match c { 'ﬁ' => ['f', 'i', '\0', '\0'], 'ﬂ' => ['f', 'l', '\0', '\0'], c => [c, '\0', '\0', '\0'] };
                    }
                    if widths.is_none() { g.width = advance(face?, c)?; }
                }
            }
            if let Some(w) = widths {
                let (first, last) = (info.get(b"/FirstChar")?.uint()?, info.get(b"/LastChar")?.uint()?);
                let a = doc.resolve(w)?.array()?;
                if first > last || last >= 256 || first + a.len() != last + 1 { return None; }
                for (g, n) in glyphs[first..].iter_mut().zip(a) { g.width = n.num()?; }
            } else if subtype != b"/Type1" || info.get(b"/FirstChar").is_some() || info.get(b"/LastChar").is_some() { return None; }
        }
        if let Some(u) = unicode {
            let map = doc.resolve(u)?;
            if map.get(b"/Type").is_some() && !map.is(b"/CMap") || map.get(b"/UseCMap").is_some() ||
                map.get(b"/WMode").is_some_and(|v| v.uint() != Some(0)) { return None; }
            cmap(&doc.read(u)?, map, wide, &mut glyphs)?;
        }
        if wide {
            let default = match info.get(b"/DW") { Some(w) => w.num()?, None => 1000. };
            for g in &mut glyphs { g.width = default; }
            if let Some(w) = info.get(b"/W") {
                let mut it = doc.resolve(w)?.array()?.iter();
                let mut end = 0;
                while let Some(v) = it.next() {
                    let start = v.uint()?;
                    if start < end || start > 65535 { return None; }
                    let next = doc.resolve(it.next()?)?;
                    if let Some(a) = next.array() {
                        end = start + a.len();
                        if end > 65536 { return None; }
                        for (i, val) in a.iter().enumerate() {
                            let width = val.num()?;
                            if let Some(g) = glyphs.get_mut(start + i) { g.width = width; }
                        }
                    } else {
                        end = next.uint()? + 1;
                        if end <= start || end > 65536 { return None; }
                        let width = it.next()?.num()?;
                        for g in glyphs.iter_mut().take(end).skip(start) { g.width = width; }
                    }
                }
            }
        }
        for g in &mut glyphs {
            if g.text[0] == '\t' && g.text[1] == '\0' { g.text[0] = ' '; }
            if !(1.0..=5000.).contains(&g.width) || !g.text.iter().all(|&c| matches!(c as u32,
                0 | 32..=126 | 0xa1..=0x2ff | 0x370..=0x52f | 0x1e00..=0x1fff |
                0x2010..=0x2027 | 0x2030..=0x205e | 0x20a0..=0x2bff | 0x3001..=0xd7ff |
                0xfb00..=0xfb06 | 0xff01..=0xffef | 0x1f300..=0x1faff | 0x20000..=0x3134f)) ||
                g.text[1] != '\0' && g.text.contains(&' ') { g.text[0] = '\0'; }
            g.width *= 0.001;
        }
        Some(Self { wide, ascent: ascent * 0.001, descent: descent * 0.001, glyphs })
    }
}

// Font dictionaries live in the document for the full conversion, including direct dictionaries.
#[derive(Default)]
pub struct Fonts { ids: BTreeMap<usize, usize>, pub list: Vec<Font>, slots: usize }
impl Fonts {
    pub fn find(&mut self, doc: &Doc, obj: &Value) -> Option<usize> {
        let obj = doc.resolve(obj)?;
        let key = core::ptr::from_ref(obj) as usize;
        if let Some(&id) = self.ids.get(&key) { return Some(id); }
        if self.list.len() >= 256 { return None; }
        let font = Font::build(doc, obj)?;
        self.slots += font.glyphs.len();
        if self.slots > 262144 { return None; }
        let id = self.list.len();
        self.ids.insert(key, id);
        self.list.push(font);
        Some(id)
    }
}

fn code(t: &mut Tokens, wide: bool) -> Option<usize> {
    let tok = t.take()?;
    if tok[0] != b'<' || tok.len() != if wide { 6 } else { 4 } || !tok[1..tok.len()-1].iter().all(u8::is_ascii_hexdigit) { return None; }
    Some(match string(tok)?.as_ref() { [a] if !wide => *a as usize, [a, b] if wide => u16::from_be_bytes([*a, *b]) as usize, _ => return None })
}

fn utf16(tok: &[u8]) -> Option<[char; 4]> {
    if tok.first()? != &b'<' || tok.len() > 34 || tok.len() % 4 != 2 || !tok[1..tok.len()-1].iter().all(u8::is_ascii_hexdigit) { return None; }
    let bytes = string(tok)?;
    if bytes.is_empty() || bytes.len() & 1 != 0 { return None; }
    let mut chars = ['\0'; 4];
    let units = bytes.as_chunks::<2>().0.iter().copied().map(u16::from_be_bytes);
    for (i, c) in char::decode_utf16(units).enumerate() {
        let c = c.ok()?;
        if c == '\0' { return None; }
        *chars.get_mut(i)? = c;
    }
    Some(chars)
}

fn cmap(data: &[u8], dict: &Value, wide: bool, glyphs: &mut Vec<Glyph>) -> Option<()> {
    let mut t = Tokens(data);
    let wrapped = t.more() && t.0.starts_with(b"/CIDInit");
    if wrapped {
        t.sequence(&[b"/CIDInit", b"/ProcSet", b"findresource", b"begin"])?;
        t.uint()?;
        t.sequence(&[b"dict", b"begin"])?;
    }
    t.expect(b"begincmap")?;
    let (mut typed, mut named, mut space, mut mapped) = (false, false, None, false);
    loop {
        let n = match t.take()? {
            b"endcmap" => break,
            b"/CMapName" if !named => {
                let n = t.take()?;
                if n[0] != b'/' || dict.get(b"/CMapName").is_some_and(|v| v.atom() != Some(n)) { return None; }
                t.expect(b"def")?;
                named = true;
                continue;
            }
            b"/CMapType" if !typed => { t.sequence(&[b"2", b"def"])?; typed = true; continue; }
            b"/WMode" => { t.sequence(&[b"0", b"def"])?; continue; }
            b"/CIDSystemInfo" => {
                let info = t.object(&mut 64, 0)?;
                if info.name(b"/Registry")?[0] != b'(' || info.name(b"/Ordering")?[0] != b'(' { return None; }
                info.get(b"/Supplement")?.uint()?;
                t.expect(b"def")?;
                continue;
            }
            n => uint(n)?,
        };
        if !(1..=65536).contains(&n) { return None; }
        let range = match t.take()? {
            b"begincodespacerange" if n == 1 && space.is_none() => {
                space = Some((code(&mut t, wide)?, code(&mut t, wide)?));
                t.expect(b"endcodespacerange")?;
                continue;
            }
            b"beginbfchar" => false, b"beginbfrange" => true,
            _ => return None,
        };
        let (min, max) = space?;
        for _ in 0..n {
            let lo = code(&mut t, wide)?;
            let hi = if range { code(&mut t, wide)? } else { lo };
            if lo > hi || lo < min || hi > max { return None; }
            let v = t.take()?;
            let array = range && v == b"[";
            let mut chars = if array { ['\0'; 4] } else if hi == 0 && v == b"<0000>" {
                // Qt reserves CID zero for a missing glyph.
                ['\u{fffd}', '\0', '\0', '\0']
            } else { utf16(v)? };
            if hi >= glyphs.len() { glyphs.resize(hi + 1, Glyph::default()); }
            for (j, g) in glyphs[lo..=hi].iter_mut().enumerate() {
                if g.text[0] != '\0' { return None; }
                if array { chars = utf16(t.take()?)?; }
                else if j != 0 {
                    if chars[1] != '\0' || chars[0] as u32 & 255 == 255 { return None; }
                    chars[0] = char::from_u32(chars[0] as u32 + 1)?;
                }
                g.text = chars;
            }
            if array { t.expect(b"]")?; }
        }
        t.expect(if range { b"endbfrange" } else { b"endbfchar" })?;
        mapped = true;
    }
    if wrapped {
        if !typed || !named { return None; }
        t.sequence(&[b"CMapName", b"currentdict", b"/CMap", b"defineresource", b"pop", b"end", b"end"])?;
    }
    (mapped && !t.more()).then_some(())
}
