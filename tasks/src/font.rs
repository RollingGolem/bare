//! TrueType outlines, as far as an interface needs them.
use crate::raster::{Matrix, Shape};
use bare::prelude::*;

pub struct Font { data: Vec<u8>, glyf: usize, loca: usize, hmtx: usize, cmap: usize, long: bool, wide: usize, count: usize, pub units: f32, pub ascent: f32, pub descent: f32 }
pub struct Glyph { pub x: i32, pub y: i32, pub w: usize, pub cover: Vec<u8> }

impl Font {
    fn u16(&self, at: usize) -> usize { self.data.get(at..at + 2).map_or(0, |b| (b[0] as usize) << 8 | b[1] as usize) }
    fn i16(&self, at: usize) -> i32 { self.u16(at) as u16 as i16 as i32 }
    fn u32(&self, at: usize) -> usize { self.u16(at) << 16 | self.u16(at + 2) }
    pub fn new(data: Vec<u8>) -> Option<Self> {
        let mut f = Self { data, glyf: 0, loca: 0, hmtx: 0, cmap: 0, long: false, wide: 0, count: 0, units: 0., ascent: 0., descent: 0. };
        let table = |name: &[u8]| (0..f.u16(4)).map(|i| 12 + i * 16).find(|&i| f.data.get(i..i + 4) == Some(name)).map(|i| f.u32(i + 8));
        let (head, hhea, cmap) = (table(b"head")?, table(b"hhea")?, table(b"cmap")?);
        let (glyf, loca, hmtx, maxp) = (table(b"glyf")?, table(b"loca")?, table(b"hmtx")?, table(b"maxp")?);
        // The segment map that covers the most: 12 has all of Unicode, 4 the first 65,536.
        let best = (0..f.u16(cmap + 2)).map(|i| cmap + f.u32(cmap + 8 + i * 8)).filter(|&t| matches!(f.u16(t), 4 | 12)).max_by_key(|&t| f.u16(t))?;
        (f.glyf, f.loca, f.hmtx, f.cmap) = (glyf, loca, hmtx, best);
        (f.long, f.wide, f.count) = (f.u16(head + 50) != 0, f.u16(hhea + 34).max(1), f.u16(maxp + 4));
        (f.units, f.ascent, f.descent) = (f.u16(head + 18).max(1) as f32, f.i16(hhea + 4) as f32, -f.i16(hhea + 6) as f32);
        Some(f)
    }
    pub fn glyph(&self, c: char) -> usize {
        let (c, t) = (c as usize, self.cmap);
        if self.u16(t) == 12 {
            return (0..self.u32(t + 12)).map(|i| t + 16 + i * 12).find(|&g| c <= self.u32(g + 4)).filter(|&g| c >= self.u32(g)).map_or(0, |g| self.u32(g + 8) + c - self.u32(g));
        }
        let n = self.u16(t + 6);
        let Some(i) = (0..n / 2).map(|i| t + 14 + i * 2).find(|&e| c <= self.u16(e)) else { return 0 };
        let (start, delta, offset) = (self.u16(i + n + 2), self.u16(i + 2 * n + 2), self.u16(i + 3 * n + 2));
        if c < start { return 0; }
        if offset == 0 { return (c + delta) & 0xffff; }
        match self.u16(i + 3 * n + 2 + offset + (c - start) * 2) { 0 => 0, g => (g + delta) & 0xffff }
    }
    pub fn advance(&self, g: usize) -> f32 { self.u16(self.hmtx + g.min(self.wide - 1) * 4) as f32 }
    fn outline(&self, g: usize) -> Option<usize> {
        if g >= self.count { return None; }
        let at = |i: usize| if self.long { self.u32(self.loca + i * 4) } else { self.u16(self.loca + i * 2) * 2 };
        (at(g + 1) > at(g)).then(|| self.glyf + at(g))
    }
    /// A glyph at a size in pixels per unit, moved right by a part of a pixel.
    pub fn draw(&self, g: usize, scale: f32, shift: f32) -> Option<Glyph> {
        let at = self.outline(g)?;
        let b = [2, 4, 6, 8].map(|i| self.i16(at + i) as f32 * scale);
        let (x, y) = ((b[0] + shift) as i32 - 2, (-b[3]) as i32 - 2);
        let (w, h) = ((b[2] - b[0]) as usize + 5, (b[3] - b[1]) as usize + 5);
        let mut s = Shape::new(w, h, Matrix([scale, 0., 0., -scale, shift - x as f32, -y as f32]));
        self.trace(at, Matrix([1., 0., 0., 1., 0., 0.]), &mut s, 0);
        Some(Glyph { x, y, w, cover: s.fill() })
    }
    fn trace(&self, at: usize, m: Matrix, s: &mut Shape, depth: u8) {
        let parts = self.i16(at);
        let mut p = at + 10;
        if parts < 0 {
            if depth > 4 { return; }
            loop {
                let (flags, g) = (self.u16(p), self.u16(p + 2));
                p += 4;
                let byte = |i: usize| self.data.get(i).map_or(0., |&b| b as i8 as f32);
                let (dx, dy) = if flags & 1 != 0 { p += 4; (self.i16(p - 4) as f32, self.i16(p - 2) as f32) } else { p += 2; (byte(p - 2), byte(p - 1)) };
                let n = if flags & 8 != 0 { 1 } else if flags & 64 != 0 { 2 } else if flags & 128 != 0 { 4 } else { 0 };
                let v = |i: usize| self.i16(p + i * 2) as f32 / 16384.;
                let k = match n { 1 => [v(0), 0., 0., v(0)], 2 => [v(0), 0., 0., v(1)], 4 => [v(0), v(1), v(2), v(3)], _ => [1., 0., 0., 1.] };
                p += n * 2;
                if let Some(at) = self.outline(g) { self.trace(at, m.after(Matrix([k[0], k[1], k[2], k[3], dx, dy])), s, depth + 1); }
                if flags & 32 == 0 { return; }
            }
        }
        let ends: Vec<usize> = (0..parts as usize).map(|i| self.u16(p + i * 2)).collect();
        let count = ends.last().map_or(0, |e| e + 1);
        p += parts as usize * 2;
        p += 2 + self.u16(p);
        let mut flags = Vec::with_capacity(count);
        while flags.len() < count {
            let Some(&f) = self.data.get(p) else { return };
            p += 1;
            let n = if f & 8 != 0 { p += 1; self.data.get(p - 1).map_or(0, |&n| n as usize) } else { 0 };
            flags.extend(core::iter::repeat_n(f, n + 1));
        }
        let mut axis = |short: u8, same: u8| {
            let mut v = 0;
            flags[..count].iter().map(|f| {
                if f & short != 0 { let d = self.data.get(p).map_or(0, |&b| b as i32); p += 1; v += if f & same != 0 { d } else { -d }; }
                else if f & same == 0 { v += self.i16(p); p += 2; }
                v as f32
            }).collect::<Vec<f32>>()
        };
        let (xs, ys) = (axis(2, 16), axis(4, 32));
        let mut from = 0;
        for end in ends {
            let n = (end + 1).saturating_sub(from);
            if n >= 2 && end < count {
                let point = |i: usize| { let i = from + i % n; (m.at([xs[i], ys[i]]), flags[i] & 1 != 0) };
                let half = |a: [f32; 2], b: [f32; 2]| [(a[0] + b[0]) / 2., (a[1] + b[1]) / 2.];
                // Two control points in a row have a point on the curve halfway.
                let first = (0..n).find(|&i| point(i).1);
                s.go(first.map_or_else(|| half(point(0).0, point(n - 1).0), |i| point(i).0));
                let first = first.map_or(0, |i| i + 1);
                let start = s.pen;
                let mut control: Option<[f32; 2]> = None;
                for i in 0..n {
                    let (q, on) = point(first + i);
                    match (control, on) {
                        (None, true) => s.line(q), (Some(c), true) => { s.bend(c, q); control = None; }
                        (None, false) => control = Some(q), (Some(c), false) => { s.bend(c, half(c, q)); control = Some(q); }
                    }
                }
                if let Some(c) = control { s.bend(c, start); }
            }
            from = end + 1;
        }
    }
}
