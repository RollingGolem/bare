use super::*;

fn string(out: &mut Vec<u8>, s: &[u8], key: bool) {
    out.push(b'"');
    for &b in s {
        match b {
            b'"' | b'\\' => out.extend([b'\\', b]),
            b'\n' => out.extend(b"\\n"), b'\r' => out.extend(b"\\r"), b'\t' => out.extend(b"\\t"),
            8 => out.extend(b"\\b"), 12 => out.extend(b"\\f"),
            0..32 => {
                const HEX: &[u8] = b"0123456789abcdef";
                out.extend(b"\\u00");
                out.extend([HEX[b as usize >> 4], HEX[b as usize & 15]]);
            }
            _ => out.push(if key { b.to_ascii_lowercase() } else { b }),
        }
    }
    out.push(b'"');
}

fn newline(out: &mut Vec<u8>, indent: usize) {
    out.push(b'\n');
    pad(out, indent, b' ');
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Kind { #[default] String, Number, Boolean, Strings, Numbers }

impl Kind {
    pub(super) fn parse(s: &[u8]) -> Self {
        if s.is_empty() { Self::String }
        else if b"number".starts_with(s) || b"float".starts_with(s) { Self::Number }
        else if b"boolean".starts_with(s) { Self::Boolean }
        else if b"array-string".starts_with(s) { Self::Strings }
        else if b"array-number".starts_with(s) { Self::Numbers }
        else { Self::String }
    }

    fn array(self) -> bool { matches!(self, Self::Strings | Self::Numbers) }
}

fn value(out: &mut Vec<u8>, col: &Column, s: &[u8], indent: usize, sep: Option<&[u8]>) -> bool {
    let kind = col.kind;
    if kind.array() {
        let raw = (sep.is_some() || col.has(LINES)) && kind == Kind::Numbers;
        out.push(b'[');
        let mut part = Some(s);
        let mut any = false;
        while let Some(s) = part {
            let (v, tail) = sep.map_or((s, None), |p| layout::split(s, p));
            part = tail;
            if v.is_empty() { continue; }
            if any { out.extend(b", "); } else { newline(out, indent+4); }
            if raw { out.extend_from_slice(v); } else { string(out, v, false); }
            any = true;
        }
        if any { newline(out, indent); }
        out.push(b']');
        return false;
    }
    let (s, tail) = sep.map_or((s, None), |p| layout::split(s, p));
    if kind == Kind::Boolean {
        out.extend_from_slice(if matches!(s.first(), None | Some(b'0' | b'N' | b'n')) { b"false" } else { b"true" });
    } else if s.is_empty() { out.extend(b"null"); }
    else if kind == Kind::Number { out.extend_from_slice(s); }
    else { string(out, s, false); }
    tail.is_some()
}

impl Table {
    pub(super) fn json(&self, cfg: &Config, data: &Cells) {
        let mut out = b"{\n   ".to_vec();
        string(&mut out, cfg.title, true);
        out.extend(b": [\n      ");
        let keys: Vec<_> = self.order.iter().map(|&j| {
            let mut key = vec![];
            if let Some(name) = &self.cols[j].name {
                string(&mut key, name, true);
                key.push(b':');
            }
            key
        }).collect();
        for i in 0..self.rows.len() {
            let node = self.node(i);
            let indent = 9 + node.depth * 6;
            out.extend(b"{\n");
            if !keys.is_empty() || self.node(i+1).depth > node.depth { pad(&mut out, indent, b' '); }
            let mut tail = None;
            for (k, &j) in self.order.iter().enumerate() {
                let col = &self.cols[j];
                if k != 0 {
                    out.push(b',');
                    if !keys[k].is_empty() { newline(&mut out, indent); }
                }
                out.extend_from_slice(&keys[k]);
                if !keys[k].is_empty() || !col.kind.array() { out.push(b' '); }
                let sep = cfg.wrap_sep.filter(|_| col.has(WRAP | LINES));
                if value(&mut out, col, self.value(data, node.row, j).0, indent, sep) && tail.is_none() { tail = Some(k); }
            }
            if let Some(k) = tail {
                out.push(b'\n');
                for _ in 0..k { out.extend_from_slice(cfg.output); }
            }
            let next = self.node(i+1).depth;
            if next > node.depth {
                if !keys.is_empty() { out.push(b','); newline(&mut out, indent); }
                out.extend(b"\"children\": [");
                newline(&mut out, indent+3);
            } else {
                newline(&mut out, indent-3);
                out.push(b'}');
                for d in (next..node.depth).rev() {
                    newline(&mut out, 9 + 6*d);
                    out.push(b']');
                    newline(&mut out, 6 + 6*d);
                    out.push(b'}');
                }
                if i+1 < self.rows.len() { out.push(b','); }
            }
            if out.len() >= 128 << 10 { flush(&mut out, false); }
        }
        out.extend(b"\n   ]\n}\n");
        write(&out, false);
    }
}
