use crate::*;
use bare::cli::Out;
use expand::Tabs;

struct Line {
    col: usize, next: usize, literal: bool, blank: bool, single: bool, pending: Vec<u8>,
}

impl Line {
    fn flush(&mut self, out: &mut Out) {
        if self.pending.is_empty() { return; }
        // A single space ending at a stop becomes a tab only when another blank follows.
        if self.single && self.pending.len() > 1 { self.pending[0] = b'\t'; }
        out.put(&self.pending);
        self.pending.clear();
        self.single = false;
    }

    fn text(&mut self, tabs: &Tabs, s: &[u8], out: &mut Out) {
        let mut i = 0;
        while i < s.len() {
            if self.literal {
                let Some(n) = rt::memchr(&s[i..], b'\n') else { out.put(&s[i..]); return };
                out.put(&s[i..i + n]);
                i += n;
            }
            if s[i] == b'\n' {
                self.flush(out);
                out.put(b"\n");
                self.col = 0;
                self.next = 0;
                self.literal = false;
                self.blank = true;
                i += 1;
                continue;
            }
            let (n, w, blank) = tabs.glyph(s, i);
            if blank {
                if self.col >= self.next {
                    let Some(next) = tabs.next(self.col) else { self.flush(out); self.literal = true; continue };
                    self.next = next;
                }
                if s[i] == b'\t' { self.col = self.next; }
                else {
                    self.col += w;
                    if !self.blank || self.col < self.next {
                        self.single |= self.col == self.next;
                        self.pending.extend_from_slice(&s[i..i + n]);
                        self.blank = true;
                        i += n;
                        continue;
                    }
                }
                if self.single { out.put(b"\t"); }
                self.pending.clear();
                self.single = false;
                out.put(b"\t");
                self.blank = true;
                i += n;
            } else {
                self.flush(out);
                if tabs.initial { self.literal = true; continue; }
                let start = i;
                if s[i] == 8 { self.col = self.col.saturating_sub(1); self.next = 0; }
                else { self.col += w; }
                i += n;
                while i < s.len() && (33..128).contains(&s[i]) { i += 1; }
                self.col += i - start - n;
                self.blank = false;
                out.put(&s[start..i]);
            }
        }
    }
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let Some(tabs) = Tabs::options(args, true) else { return 0 };
    let mut line = Line { col: 0, next: 0, literal: false, blank: true, single: false, pending: tabs.pending() };
    let mut out = Out::new();
    let status = tabs.read(|s| line.text(&tabs, s, &mut out));
    line.flush(&mut out);
    out.flush();
    status
}
