// Interpret the positioning and text operators, with axis-aligned transformations only.
use crate::{file::Doc, font::Fonts, layout::Letter, syntax::{number, string, Tokens, Value}, Page};
use alloc::vec::Vec;

#[derive(Clone, Copy)]
struct Matrix { a: f64, d: f64, x: f64, y: f64 }
const ID: Matrix = Matrix { a: 1., d: 1., x: 0., y: 0. };
impl Matrix {
    fn then(self, outer: Self) -> Self {
        Self { a: self.a * outer.a, d: self.d * outer.d, x: outer.x + outer.a * self.x, y: outer.y + outer.d * self.y }
    }
    fn parse(args: &[&[u8]]) -> Option<Self> {
        let [a, b, c, d, x, y] = args else { return None };
        let (a, d) = (num(a)?, num(d)?);
        if a == 0. || d == 0. || num(b)? != 0. || num(c)? != 0. { return None; }
        Some(Self { a, d, x: num(x)?, y: num(y)? })
    }
}
fn num(s: &[u8]) -> Option<f64> { number(s).filter(|v| v.abs() <= 1e7) }

#[derive(Clone, Copy)]
struct State {
    ctm: Matrix, line: Matrix, pos: f64, font: usize, size: f64,
    leading: f64, rise: f64, word: f64, space: f64, scale: f64, colors: [usize; 2],
}
impl State {
    fn shift(&mut self, x: f64, y: f64) {
        self.line.x += x * self.line.a;
        self.line.y += y * self.line.d;
        self.pos = self.line.x;
    }
    fn show(&mut self, tok: &[u8], fonts: &Fonts, media: [f64; 4], out: &mut Vec<Letter>) -> Option<()> {
        let font = fonts.list.get(self.font)?;
        let bytes = string(tok)?;
        let m = self.line.then(self.ctm);
        let em = m.d * self.size;
        let sx = m.a * self.scale;
        let y = media[3] - (m.y + m.d * self.rise);
        let tracking = self.space * sx / em;
        if !(1.0..=512.).contains(&em) || !(0.5..=2.).contains(&(sx * self.size / em)) ||
            !(-0.1..0.4).contains(&tracking) || (tracking - 0.2).abs() < 1e-9 ||
            !(0.0..=media[3] - media[1]).contains(&y) { return None; }
        let id = u8::try_from(self.font).ok()?;
        let mut it = bytes.iter().copied();
        while let Some(b) = it.next() {
            let code = if font.wide { u16::from_be_bytes([b, it.next()?]) as usize } else { b as usize };
            let g = font.glyph(code)?;
            let width = g.width * self.size;
            let x = self.ctm.x - media[0] + self.pos * self.ctm.a;
            self.pos += (width + self.space + if !font.wide && b == 32 { self.word } else { 0. }) * self.scale * self.line.a;
            if g.text[0] == ' ' && g.text[1] == '\0' {
                if let Some(last) = out.last_mut() { last.space = true; }
                continue;
            }
            if !(0.0..=media[2] - media[0]).contains(&x) || out.len() >= 65536 { return None; }
            if g.text[1] == '\0' {
                out.push(Letter { x, end: x + width * sx, y, em, font: id, space: false, c: g.text[0] });
            } else {
                let n = g.text.iter().position(|&c| c == '\0').unwrap_or(4);
                if out.len() + n > 65536 { return None; }
                let step = width * sx / n as f64;
                for (j, &c) in g.text[..n].iter().enumerate() {
                    let x = x + step * j as f64;
                    out.push(Letter { x, end: x + step, y, em, font: id, space: false, c });
                }
            }
        }
        Some(())
    }
}

fn resource<'a>(doc: &'a Doc, p: Page<'a>, kind: &[u8], key: &[u8]) -> Option<&'a Value<'a>> {
    let refs = doc.resolve(p.resources?.get(kind)?)?;
    refs.get(key)
}

fn channels(name: &[u8]) -> Option<usize> {
    match name { b"/DeviceGray" => Some(1), b"/DeviceRGB" => Some(3), b"/DeviceCMYK" => Some(4), _ => None }
}

fn image(doc: &Doc, r: &Value, mask: Option<(usize, usize)>) -> Option<()> {
    let x = doc.resolve(r)?;
    if !x.is(b"/XObject") || x.name(b"/Subtype")? != b"/Image" || x.get(b"/BitsPerComponent")?.uint()? != 8 ||
        x.get(b"/ImageMask").is_some() || x.get(b"/Mask").is_some() || x.get(b"/OC").is_some() { return None; }
    let n = channels(x.name(b"/ColorSpace")?)?;
    let (w, h) = (x.get(b"/Width")?.uint()?, x.get(b"/Height")?.uint()?);
    if !(1..=8192).contains(&w) || !(1..=8192).contains(&h) || doc.read(r)?.len() != w * h * n { return None; }
    if let Some(size) = mask {
        if n != 1 || size != (w, h) || x.get(b"/SMask").is_some() { return None; }
    } else if let Some(m) = x.get(b"/SMask") { image(doc, m, Some((w, h)))?; }
    Some(())
}

fn program(doc: &Doc, p: Page, fonts: &mut Fonts, data: &[u8], out: &mut Vec<Letter>, mut s: State, depth: u8) -> Option<()> {
    let mut t = Tokens(data);
    let (mut stack, mut args) = (Vec::new(), Vec::new());
    let (mut text, mut marks, mut props) = (false, 0usize, 65536);
    let media = p.media?;
    let mut hidden = None;
    while t.more() {
        let mut before = t;
        let op = t.take()?;
        if matches!(op[0], b'+' | b'-' | b'.' | b'0'..=b'9' | b'/' | b'(' | b'<') && op != b"<<" {
            if args.len() == 8 { return None; }
            args.push(op);
            continue;
        }
        let a = args.as_slice();
        match (op, a) {
            (b"BT", []) if !text => { text = true; s.line = ID; s.pos = 0.; }
            (b"ET", []) if text => text = false,
            (b"Tf", [key, size]) => {
                s.font = fonts.find(doc, resource(doc, p, b"/Font", key)?)?;
                s.size = num(size)?;
            }
            (b"Tm", _) if text => { s.line = Matrix::parse(a)?; s.pos = s.line.x; }
            (b"Td" | b"TD", [x, y]) if text => {
                let dy = num(y)?;
                if op == b"TD" { s.leading = -dy; }
                s.shift(num(x)?, dy);
            }
            (b"TL", [v]) => s.leading = num(v)?,
            (b"T*", []) if text => s.shift(0., -s.leading),
            (b"Tw", [v]) => s.word = num(v)?,
            (b"Tc", [v]) => s.space = num(v)?,
            (b"Tz", [v]) => s.scale = num(v)? * 0.01,
            (b"Ts", [v]) => s.rise = num(v)?,
            (b"Tr", [b"0" | b"1" | b"2" | b"3"]) => (),
            (b"Tj" | b"'", [v]) | (b"\"", [_, _, v]) if text => {
                if op == b"\"" { s.word = num(a[0])?; s.space = num(a[1])?; }
                if op != b"Tj" { s.shift(0., -s.leading); }
                s.show(v, fonts, media, out)?;
            }
            (b"[", []) if text => {
                loop {
                    let item = t.take()?;
                    match item[0] {
                        b']' => break,
                        b'(' | b'<' => s.show(item, fonts, media, out)?,
                        _ => s.pos -= num(item)? * 0.001 * s.size * s.scale * s.line.a,
                    }
                }
                t.expect(b"TJ")?;
            }
            (b"q", []) if !text && stack.len() < 48 => stack.push(s),
            (b"Q", []) if !text => s = stack.pop()?,
            (b"cm", _) if !text => s.ctm = Matrix::parse(a)?.then(s.ctm),
            (b"Do", [key]) if !text && depth < 8 => {
                let r = resource(doc, p, b"/XObject", key)?;
                let x = doc.resolve(r)?;
                match x.name(b"/Subtype")? {
                    b"/Image" => image(doc, r, None)?,
                    b"/Form" if x.is(b"/XObject") && x.get(b"/OC").is_none() && x.get(b"/Ref").is_none() => {
                        if x.get(b"/FormType").is_some_and(|v| v.uint() != Some(1)) { return None; }
                        doc.rect(x.get(b"/BBox")?)?;
                        let resources = doc.resolve(x.get(b"/Resources")?)?;
                        if !matches!(resources, Value::Dict(_)) { return None; }
                        let mut form = s;
                        if let Some(m) = x.get(b"/Matrix") {
                            let [a, b, c, d, e, f] = doc.resolve(m)?.array()? else { return None };
                            form.ctm = Matrix::parse(&[a.atom()?, b.atom()?, c.atom()?, d.atom()?, e.atom()?, f.atom()?])?.then(s.ctm);
                        }
                        let page = Page { resources: Some(resources), ..p };
                        program(doc, page, fonts, &doc.read(r)?, out, form, depth + 1)?;
                    }
                    _ => return None,
                }
            }
            (b"gs", [key]) => {
                let gs = doc.resolve(resource(doc, p, b"/ExtGState", key)?)?;
                if !matches!(gs, Value::Dict(_)) || gs.get(b"/Font").is_some() ||
                    gs.get(b"/SMask").is_some_and(|m| m.atom() != Some(b"/None")) { return None; }
            }
            (b"BMC", [tag]) if tag.starts_with(b"/") && *tag != b"/OC" => marks += 1,
            (b"<<", [tag]) if tag.starts_with(b"/") && *tag != b"/OC" => {
                let properties = before.object(&mut props, 0)?;
                t = before;
                t.expect(b"BDC")?;
                if let Some(v) = properties.get(b"/ActualText") {
                    if hidden.is_some() || !matches!(v.atom()?.first(), Some(b'(' | b'<')) { return None; }
                    if matches!(v.atom()?, b"<>" | b"()") { hidden = Some((marks, out.len())); }
                    else { t.expect(b"EMC")?; args.clear(); continue; }
                }
                marks += 1;
            }
            (b"EMC", []) => {
                marks = marks.checked_sub(1)?;
                if let Some((level, len)) = hidden {
                    if level == marks { out.truncate(len); hidden = None; }
                }
            }
            (b"[", []) => {
                loop { let v = t.take()?; if v == b"]" { break; } num(v)?; }
                num(t.take()?)?;
                t.expect(b"d")?;
            }
            (b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"h" | b"n" | b"W" | b"W*", []) if !text => (),
            (b"cs" | b"CS", [key]) => {
                s.colors[usize::from(op == b"CS")] = channels(key).or_else(||
                    channels(doc.resolve(resource(doc, p, b"/ColorSpace", key)?)?.atom()?))?;
            }
            (b"sc" | b"SC" | b"scn" | b"SCN", _) if a.len() == s.colors[usize::from(op[0] == b'S')] =>
                for arg in a { num(arg)?; },
            (b"g" | b"G", [_]) | (b"rg" | b"RG", [_, _, _]) | (b"k" | b"K", [_, _, _, _]) => {
                for arg in a { num(arg)?; }
                s.colors[usize::from(op[0].is_ascii_uppercase())] = a.len();
            }
            (b"w" | b"J" | b"j" | b"M" | b"i", [_]) => { num(a[0])?; }
            (b"m" | b"l", [_, _]) | (b"v" | b"y" | b"re", [_, _, _, _]) |
            (b"c", [_, _, _, _, _, _]) if !text => { for arg in a { num(arg)?; } }
            _ => return None,
        }
        args.clear();
    }
    (!text && stack.is_empty() && args.is_empty() && marks == 0).then_some(())
}

pub fn page(doc: &Doc, page: Page, fonts: &mut Fonts, out: &mut Vec<Letter>) -> Option<()> {
    let Some(c) = page.contents else { return Some(()) };
    let contents = doc.resolve(c)?;
    let state = State { ctm: ID, line: ID, pos: 0., font: usize::MAX, size: 0., leading: 0.,
        rise: 0., word: 0., space: 0., scale: 1., colors: [1; 2] };
    if let Some(parts) = contents.array() {
        let mut joined = Vec::new();
        for part in parts {
            let data = doc.read(part)?;
            if joined.len() + data.len() > 8 << 20 { return None; }
            joined.extend_from_slice(&data);
            joined.push(b'\n');
        }
        program(doc, page, fonts, &joined, out, state, 0)
    } else {
        program(doc, page, fonts, &doc.read(c)?, out, state, 0)
    }
}
