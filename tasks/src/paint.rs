//! Putting colour on pixels: rectangles, text and icons, in the interface's units.
use crate::{font::{Font, Glyph}, names::{self, home, text, value}, raster::{Matrix, Shape}, svg};
use alloc::{collections::BTreeMap, rc::Rc};
use bare::{crc, prelude::*, sys};

pub type Colour = u32;
#[derive(Clone, Copy, PartialEq)]
pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }
impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self { Self { x, y, w, h } }
    pub fn has(&self, [x, y]: [f32; 2]) -> bool { x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h }
}
/// A font (0 regular, 1 semibold) and its size.
#[derive(Clone, Copy)]
pub struct Face(pub usize, pub f32);

type Picture = Rc<Vec<[f32; 4]>>;
pub struct Pens { fonts: [Font; 2], glyphs: BTreeMap<(usize, usize, usize, u8), Option<Glyph>>, icons: BTreeMap<String, Option<Picture>>, theme: String, pub scale: f32 }
impl Pens {
    pub fn new() -> Option<Self> {
        let load = |names: &[&str]| names.iter().find_map(|n| Font::new(names::read(&format!("/usr/share/fonts/{n}.ttf"))?));
        let regular = load(&["rsms-inter-fonts/Inter-Regular", "google-noto/NotoSans-Regular", "dejavu-sans-fonts/DejaVuSans"])?;
        let bold = load(&["rsms-inter-fonts/Inter-SemiBold", "google-noto/NotoSans-SemiBold", "dejavu-sans-fonts/DejaVuSans-Bold"])?;
        let set = names::read(&home("/.config/kdeglobals")).unwrap_or_default();
        let theme = sys::find(&set, b"[Icons]").and_then(|i| value(&set[i..], "Theme")).unwrap_or("breeze-dark".into());
        Some(Self { fonts: [regular, bold], glyphs: BTreeMap::new(), icons: BTreeMap::new(), theme, scale: 1. })
    }
    pub fn rescale(&mut self, scale: f32) { self.scale = scale; self.glyphs.clear(); self.icons.clear(); }
    /// Digits are all as wide as a zero, so numbers don't jump.
    fn advance(&self, f: usize, c: char, g: usize) -> f32 { let font = &self.fonts[f]; font.advance(if c.is_ascii_digit() { font.glyph('0') } else { g }) }
    pub fn width(&self, Face(f, size): Face, s: &str) -> f32 {
        s.chars().map(|c| self.advance(f, c, self.fonts[f].glyph(c))).sum::<f32>() * size / self.fonts[f].units
    }
    /// As much of a text as fits.
    pub fn fit(&self, face: Face, s: &str, width: f32) -> String {
        if self.width(face, s) <= width { return s.into(); }
        let mut left = width - self.width(face, "…");
        let mut out = String::new();
        for c in s.chars() { left -= self.width(face, c.encode_utf8(&mut [0; 4])); if left < 0. { break; } out.push(c); }
        out.truncate(out.trim_end().len());
        out + "…"
    }
    fn icon(&mut self, name: &str, size: usize) -> Option<Picture> {
        if let Some(i) = self.icons.get(name) { return i.clone(); }
        let mut paths = vec![];
        if name.starts_with('/') { paths.push(name.to_string()); } else {
            for root in [home("/.local/share/icons"), "/usr/share/icons".into(), home("/.local/share/flatpak/exports/share/icons"), "/var/lib/flatpak/exports/share/icons".into()] {
                for dir in ["64x64/apps", "32x32/apps", "apps/48", "apps/32"] { paths.push(format!("{root}/{}/{dir}/{name}.svg", self.theme)); }
                paths.push(format!("{root}/hicolor/scalable/apps/{name}.svg"));
                for n in [128, 256, 64, 48, 512, 32] { paths.push(format!("{root}/hicolor/{n}x{n}/apps/{name}.png")); }
                paths.push(format!("{root}/{name}.png"));
            }
            paths.push(format!("/usr/share/pixmaps/{name}.png"));
        }
        let found = paths.iter().filter_map(|p| sys::realpath(p.as_bytes()).ok()).find_map(|p| {
            if p.ends_with(b".svg") { return svg::draw(&names::read(&text(&p))?, size, [0.9, 0.9, 0.92, 1.]); }
            let png = image::Png::icon(&p, crc::Mode::new(false, true))?;
            let mut px = vec![[0u16; 4]; png.w * png.h];
            png.decode([0, 0, png.w, png.h], &mut px, png.w)?;
            Some(shrink(&px, png.w, png.h, size))
        }).map(Rc::new);
        self.icons.insert(name.into(), found.clone());
        found
    }
}
/// Averages the pixels that fall into each new one.
fn shrink(px: &[[u16; 4]], w: usize, h: usize, size: usize) -> Vec<[f32; 4]> {
    let mut out = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let (x0, x1, y0, y1) = (x * w / size, ((x + 1) * w).div_ceil(size), y * h / size, ((y + 1) * h).div_ceil(size));
            let mut sum = [0f32; 4];
            for p in (y0..y1).flat_map(|y| &px[y * w + x0..y * w + x1]) {
                let a = p[3] as f32 / 65535.;
                for i in 0..3 { sum[i] += p[i] as f32 / 65535. * a; }
                sum[3] += a;
            }
            out.push(sum.map(|s| s / ((x1 - x0) * (y1 - y0)) as f32));
        }
    }
    out
}

pub struct Canvas<'a> { px: &'a mut [u32], w: usize, h: usize, pub pens: &'a mut Pens, clip: [i32; 2] }
fn blend(under: u32, c: Colour, a: u32) -> u32 {
    // Red and blue together, green alone. a runs to 256.
    let (rb, g) = (under & 0xff00ff, under & 0xff00);
    let rb = rb.wrapping_add(((c & 0xff00ff).wrapping_sub(rb)).wrapping_mul(a) >> 8) & 0xff00ff;
    let g = g.wrapping_add(((c & 0xff00).wrapping_sub(g)).wrapping_mul(a) >> 8) & 0xff00;
    rb | g
}
impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], w: usize, h: usize, pens: &'a mut Pens) -> Self { Self { px, w, h, pens, clip: [0, h as i32] } }
    fn at(&self, v: f32) -> i32 { let v = v * self.pens.scale; if v < 0. { (v - 0.5) as i32 } else { (v + 0.5) as i32 } }
    /// Draws only between these heights from now on.
    pub fn clip(&mut self, top: f32, bottom: f32) { self.clip = [self.at(top).max(0), self.at(bottom).min(self.h as i32)]; }
    pub fn unclip(&mut self) { self.clip = [0, self.h as i32]; }
    pub fn fill(&mut self, r: Rect, c: Colour, alpha: f32) {
        let (x0, x1) = (self.at(r.x).max(0) as usize, self.at(r.x + r.w).clamp(0, self.w as i32) as usize);
        let a = (alpha * 256.) as u32;
        for y in self.at(r.y).max(self.clip[0])..self.at(r.y + r.h).min(self.clip[1]) {
            if x0 >= x1 { return; }
            let row = &mut self.px[y as usize * self.w..][x0..x1];
            if a >= 256 { row.fill(c); } else { for p in row { *p = blend(*p, c, a); } }
        }
    }
    fn mask(&mut self, x: i32, y: i32, w: usize, cover: &[u8], c: Colour, alpha: f32) {
        let a = (alpha * 257.) as u32;
        for (j, row) in cover.chunks(w.max(1)).enumerate() {
            let y = y + j as i32;
            if y < self.clip[0] || y >= self.clip[1] { continue; }
            for (i, &v) in row.iter().enumerate() {
                let x = x + i as i32;
                if v != 0 && x >= 0 && (x as usize) < self.w { let p = &mut self.px[y as usize * self.w + x as usize]; *p = blend(*p, c, v as u32 * a / 255); }
            }
        }
    }
    pub fn round(&mut self, r: Rect, radius: f32, c: Colour, alpha: f32) {
        let (x, y) = (self.at(r.x), self.at(r.y));
        let (w, h) = ((self.at(r.x + r.w) - x).max(0) as usize, (self.at(r.y + r.h) - y).max(0) as usize);
        let k = radius * self.pens.scale;
        let mut s = Shape::new(w, h, Matrix([1., 0., 0., 1., 0., 0.]));
        s.rounded([0., 0.], [w as f32, h as f32], [k, k]);
        self.mask(x, y, w, &s.fill(), c, alpha);
    }
    /// Lines through points given in the interface's units.
    pub fn polygon(&mut self, points: &[[f32; 2]], c: Colour, alpha: f32) {
        let bound = |i: usize| points.iter().fold([f32::MAX, f32::MIN], |b, p| [b[0].min(p[i]), b[1].max(p[i])]);
        let ([l, r], [t, b]) = (bound(0), bound(1));
        let k = self.pens.scale;
        let (x, y) = ((l * k) as i32, (t * k) as i32);
        let (w, h) = (((r * k) as i32 - x + 2) as usize, ((b * k) as i32 - y + 2) as usize);
        let mut s = Shape::new(w, h, Matrix([k, 0., 0., k, -x as f32, -y as f32]));
        s.go(points[0]);
        points[1..].iter().for_each(|&p| s.line(p));
        self.mask(x, y, w, &s.fill(), c, alpha);
    }
    /// Text with its middle at y. Returns where it ends.
    pub fn text(&mut self, Face(f, size): Face, x: f32, y: f32, s: &str, c: Colour) -> f32 {
        let font = &self.pens.fonts[f];
        let k = size * self.pens.scale / font.units;
        // Centred on the height of a capital, about 0.727 of the size.
        let base = self.at(y + size * 0.3636);
        let mut at = x * self.pens.scale;
        for ch in s.chars() {
            let font = &self.pens.fonts[f];
            let g = font.glyph(ch);
            let wide = self.pens.advance(f, ch, g) * k;
            let pos = at + (wide - font.advance(g) * k) / 2.;
            let quarter = ((pos - pos as i32 as f32) * 4.) as u8;
            let key = (f, g, (size * 100.) as usize, quarter);
            if !self.pens.glyphs.contains_key(&key) { let d = font.draw(g, k, quarter as f32 / 4.); self.pens.glyphs.insert(key, d); }
            if let Some(d) = self.pens.glyphs.remove(&key).flatten() {
                self.mask(pos as i32 + d.x, base + d.y, d.w, &d.cover, c, 1.);
                self.pens.glyphs.insert(key, Some(d));
            }
            at += wide;
        }
        at / self.pens.scale
    }
    pub fn right(&mut self, face: Face, x: f32, y: f32, s: &str, c: Colour) { let w = self.pens.width(face, s); self.text(face, x - w, y, s, c); }
    /// The first of these icons that exists.
    pub fn icon(&mut self, names: &[&str], x: f32, y: f32, size: f32) -> bool {
        let n = self.at(size) as usize;
        let Some(i) = names.iter().filter(|s| !s.is_empty()).find_map(|s| self.pens.icon(s, n)) else { return false };
        let (x, y) = (self.at(x), self.at(y));
        for (j, row) in i.chunks(n).enumerate() {
            let y = y + j as i32;
            if y < self.clip[0] || y >= self.clip[1] || x < 0 || x as usize + n > self.w { continue; }
            for (p, c) in self.px[y as usize * self.w + x as usize..].iter_mut().zip(row) {
                let mix = |shift: u32, v: f32| ((((*p >> shift & 255) as f32 * (1. - c[3]) + v * 255. + 0.5) as u32).min(255)) << shift;
                *p = mix(16, c[0]) | mix(8, c[1]) | mix(0, c[2]);
            }
        }
        true
    }
}
