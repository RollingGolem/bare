use crate::syntax::{uint, white, Tokens, Value};
use alloc::{borrow::Cow, vec, vec::Vec};
use core::cell::Cell;

const OBJECTS: usize = 65536;
const STREAM: usize = 8 << 20;

fn ascii85(data: &[u8]) -> Option<Vec<u8>> {
    let data = data.strip_suffix(b"~>")?;
    let mut out = Vec::new();
    let (mut n, mut v) = (0usize, 0u64);
    for &c in data {
        if white(c) { continue; }
        if out.len() >= STREAM { return None; }
        if c == b'z' && n == 0 { out.extend([0; 4]); continue; }
        if !(b'!'..=b'u').contains(&c) { return None; }
        v = 85 * v + (c - b'!') as u64;
        n += 1;
        if n == 5 { out.extend(u32::try_from(v).ok()?.to_be_bytes()); (n, v) = (0, 0); }
    }
    if n == 1 { return None; }
    if n > 1 {
        for _ in n..5 { v = 85 * v + 84; }
        out.extend(&u32::try_from(v).ok()?.to_be_bytes()[..n - 1]);
    }
    Some(out)
}

fn decode<'a>(dict: &Value, data: &'a [u8], budget: &Cell<usize>) -> Option<Cow<'a, [u8]>> {
    let remaining = budget.get().checked_sub(data.len() + 64)?;
    let limit = STREAM.min(remaining);
    let mut data = Cow::Borrowed(data);
    let filters = match dict.get(b"/Filter") {
        Some(Value::Array(a)) if !a.is_empty() => a.as_slice(),
        Some(f) => core::slice::from_ref(f),
        None => &[],
    };
    if filters.len() > 1 && (filters.len() != 2 || filters[0].atom()? != b"/ASCII85Decode" ||
        filters[1].atom()? != b"/FlateDecode") { return None; }
    for f in filters {
        data = Cow::Owned(match f.atom()? {
            b"/ASCII85Decode" => ascii85(&data)?,
            b"/FlateDecode" => {
                let h = u16::from_be_bytes(data.get(..2)?.try_into().ok()?);
                if h % 31 != 0 || h & 0x8f20 != 0x0800 { return None; }
                let mut src = &data[2..];
                let mut out = Vec::new();
                zip::raw(&mut src, data.len(), &mut |b| {
                    if out.len() + b.len() > limit { return None; }
                    out.extend_from_slice(b);
                    Some(())
                })?;
                if src != zip::adler32(1, &out).to_be_bytes() { return None; }
                out
            }
            _ => return None,
        });
    }
    if data.len() > limit { return None; }
    budget.set(remaining - data.len());
    if let Some(p) = dict.get(b"/DecodeParms") {
        let p = match p { Value::Array(a) if a.len() == 1 => &a[0], _ => p };
        if p.atom() == Some(b"null") { return Some(data); }
        if !dict.is(b"/XRef") || filters.len() != 1 || filters[0].atom()? != b"/FlateDecode" || p.get(b"/Predictor")?.uint()? != 12 ||
            p.get(b"/Colors").is_some() || p.get(b"/BitsPerComponent").is_some() { return None; }
        let cols = p.get(b"/Columns")?.uint()?;
        if !(1..=12).contains(&cols) || data.len() % (cols + 1) != 0 { return None; }
        let mut out = Vec::with_capacity(data.len());
        let mut prev = [0u8; 12];
        for row in data.chunks_exact(cols + 1) {
            if row[0] != 2 { return None; }
            for (v, &add) in prev.iter_mut().zip(&row[1..]) { *v = v.wrapping_add(add); out.push(*v); }
        }
        data = Cow::Owned(out);
    }
    Some(data)
}

#[derive(Clone, Copy, PartialEq)]
enum Entry { Free, At(usize), In(usize, usize) }

fn valid(obj: &Value, index: &[Entry]) -> bool {
    match obj {
        Value::Dict(d) => d.iter().all(|(_, v)| valid(v, index)),
        Value::Array(a) => a.iter().all(|v| valid(v, index)),
        Value::Ref(n) => index.get(*n).is_some_and(|e| *e != Entry::Free),
        _ => true,
    }
}

// The trailer is checked before any object stream is inflated.
fn index(part: &[u8], offset: usize, left: &mut usize, budget: &Cell<usize>) -> Option<(Vec<Entry>, usize)> {
    let mut t = Tokens(part);
    let mut entries = Vec::new();
    let trailer = if part.starts_with(b"xref") {
        t.expect(b"xref")?;
        t.expect(b"0")?;
        let count = t.uint()?;
        if !(2..=OBJECTS).contains(&count) { return None; }
        entries.reserve(count);
        t.more();
        let rows = t.0.get(..count * 20)?;
        for (i, row) in rows.as_chunks::<20>().0.iter().enumerate() {
            if row[10] != b' ' || row[16] != b' ' || !matches!(&row[18..], b" \n" | b"\r\n" | b" \r") { return None; }
            let (a, b) = (uint(&row[..10])?, uint(&row[11..16])?);
            entries.push(match (i, row[17], b) {
                (0, b'f', 65535) if a < count => Entry::Free,
                (1.., b'n', 0) if a < offset => Entry::At(a),
                (1.., b'f', 0..=65535) if a < count => Entry::Free,
                _ => return None,
            });
        }
        t.0 = &t.0[rows.len()..];
        t.expect(b"trailer")?;
        let tr = t.object(left, 0)?;
        if t.more() { return None; }
        tr
    } else {
        let id = header(&mut t)?;
        let tr = t.object(left, 0)?;
        if !tr.is(b"/XRef") || tr.get(b"/Prev").is_some() || tr.get(b"/F").is_some() { return None; }
        let size = tr.get(b"/Size")?.uint()?;
        if !(2..=OBJECTS).contains(&size) { return None; }
        if let Some(idx) = tr.get(b"/Index") {
            let [from, len] = idx.array()? else { return None };
            if from.uint()? != 0 || len.uint()? != size { return None; }
        }
        let [a, b, c] = tr.get(b"/W")?.array()? else { return None };
        let (a, b, c) = (a.uint()?, b.uint()?, c.uint()?);
        if a != 1 || b == 0 || b > 4 || c > 4 { return None; }
        let raw = stream(t, tr.get(b"/Length")?.uint()?)?;
        let bytes = decode(&tr, raw, budget)?;
        if bytes.len() != size * (a + b + c) { return None; }
        let be = |p: &[u8]| p.iter().fold(0, |n, &v| n * 256 + v as usize);
        for row in bytes.chunks_exact(a + b + c) {
            let (p, q) = (be(&row[a..a+b]), be(&row[a+b..]));
            entries.push(match row[0] {
                0 if p < size && q <= 65535 => Entry::Free,
                1 if q == 0 && p <= offset => Entry::At(p),
                2 if p < size && q < size => Entry::In(p, q),
                _ => return None,
            });
        }
        if entries[0] != Entry::Free || entries.get(id) != Some(&Entry::At(offset)) { return None; }
        entries[id] = Entry::Free;
        tr
    };
    if trailer.get(b"/Prev").is_some() || trailer.get(b"/Size")?.uint()? != entries.len() || !valid(&trailer, &entries) { return None; }
    Some((entries, trailer.get(b"/Root")?.id()?))
}

fn header(t: &mut Tokens) -> Option<usize> {
    if !t.0.first()?.is_ascii_digit() { return None; }
    let id = t.uint()?;
    t.expect(b"0")?;
    t.expect(b"obj")?;
    Some(id)
}
fn stream<'a>(mut t: Tokens<'a>, n: usize) -> Option<&'a [u8]> {
    t.expect(b"stream")?;
    let s = t.0.strip_prefix(b"\r\n").or_else(|| t.0.strip_prefix(b"\n"))?;
    let data = s.get(..n)?;
    let rest = &s[n..];
    let mut end = Tokens(rest.strip_prefix(b"\r\n").or_else(|| rest.strip_prefix(b"\n")).or_else(|| rest.strip_prefix(b"\r")).unwrap_or(rest));
    if !end.0.starts_with(b"endstream") { return None; }
    end.expect(b"endstream")?;
    end.expect(b"endobj")?;
    (!end.more()).then_some(data)
}

pub struct Doc<'a> {
    objects: Vec<Value<'a>>, streams: Vec<Option<&'a [u8]>>, budget: Cell<usize>,
    pub root: usize,
}
impl<'a> Doc<'a> {
    pub fn open(data: &'a [u8], packs: &'a mut Vec<(usize, Vec<u8>)>) -> Option<Self> {
        if !matches!(data.get(..9)?, [b'%', b'P', b'D', b'F', b'-', b'1', b'.', b'0'..=b'7', b'\n' | b'\r'] |
            [b'%', b'P', b'D', b'F', b'-', b'2', b'.', b'0', b'\n' | b'\r']) { return None; }
        let data = data.trim_ascii_end().strip_suffix(b"%%EOF")?;
        if !matches!(data.last()?, b'\r' | b'\n') { return None; }
        let data = data.trim_ascii_end();
        let marker = data.len().saturating_sub(48);
        let at = marker + data[marker..].windows(9).rposition(|w| w == b"startxref")?;
        if !matches!(data.get(at.checked_sub(1)?)?, b'\r' | b'\n') || !matches!(data.get(at+9)?, b'\r' | b'\n') { return None; }
        let offset = uint(data[at + 9..].trim_ascii())?;
        if !white(*data.get(offset.checked_sub(1)?)?) { return None; }
        let (mut left, budget) = (512 << 10, Cell::new(64 << 20));
        let (index, root) = index(data.get(offset..at)?, offset, &mut left, &budget)?;
        let mut order: Vec<_> = index.iter().enumerate().filter_map(|(i, e)| match e {
            Entry::At(p) => Some((*p, i)), _ => None,
        }).collect();
        order.sort_unstable();
        order.push((offset, 0));
        if Tokens(data.get(..order[0].0)?).more() { return None; }
        let mut doc = Self { root, budget, objects: (0..index.len()).map(|_| Value::Missing).collect(), streams: vec![None; index.len()] };
        let mut tails = Vec::new();
        for pair in order.windows(2) {
            let (pos, i) = pair[0];
            if !white(*data.get(pos.checked_sub(1)?)?) { return None; }
            let mut t = Tokens(data.get(pos..pair[1].0)?);
            if header(&mut t)? != i { return None; }
            let obj = t.object(&mut left, 0)?;
            if !t.more() { return None; }
            if t.0.starts_with(b"stream") {
                if obj.get(b"/F").is_some() || obj.get(b"/FFilter").is_some() || obj.get(b"/FDecodeParms").is_some() || obj.is(b"/XRef") { return None; }
                tails.push((i, t));
            } else {
                t.expect(b"endobj")?;
                if t.more() { return None; }
            }
            doc.objects[i] = obj;
        }
        for (i, t) in tails {
            let obj = &doc.objects[i];
            let size = doc.resolve(obj.get(b"/Length")?)?.uint()?;
            let raw = stream(t, size)?;
            doc.streams[i] = Some(raw);
            if obj.is(b"/ObjStm") { packs.push((i, decode(obj, raw, &doc.budget)?.into_owned())); }
        }
        for (i, bytes) in packs.iter() {
            let d = &doc.objects[*i];
            let (n, first) = (d.get(b"/N")?.uint()?, d.get(b"/First")?.uint()?);
            if n > index.len() || d.get(b"/Extends").is_some() { return None; }
            let mut head = Tokens(bytes.get(..first)?);
            let mut objects = Tokens(&bytes[first..]);
            for j in 0..n {
                let id = head.uint()?;
                if index.get(id) != Some(&Entry::In(*i, j)) || !objects.more() ||
                    head.uint()? != bytes.len() - first - objects.0.len() { return None; }
                doc.objects[id] = objects.object(&mut left, 0)?;
            }
            if head.more() || objects.more() { return None; }
        }
        for (e, obj) in index.iter().zip(&doc.objects) {
            if *e != Entry::Free && (matches!(obj, Value::Missing | Value::Ref(_)) || !valid(obj, &index)) { return None; }
        }
        Some(doc)
    }
    pub fn object(&self, n: usize) -> Option<&Value<'a>> {
        let v = self.objects.get(n)?;
        (!matches!(v, Value::Missing)).then_some(v)
    }
    pub fn resolve<'b>(&'b self, o: &'b Value<'a>) -> Option<&'b Value<'a>> {
        match o { Value::Ref(n) => self.object(*n), _ => Some(o) }
    }
    pub fn rect(&self, obj: &Value) -> Option<[f64; 4]> {
        let [l, b, r, t] = self.resolve(obj)?.array()? else { return None };
        let m = [l.num()?, b.num()?, r.num()?, t.num()?];
        (m.iter().all(|n| n.abs() <= 100000.) && m[0] < m[2] && m[1] < m[3]).then_some(m)
    }
    pub fn read(&self, reference: &Value) -> Option<Cow<'a, [u8]>> {
        let id = reference.id()?;
        decode(self.object(id)?, self.streams.get(id).copied().flatten()?, &self.budget)
    }
}
