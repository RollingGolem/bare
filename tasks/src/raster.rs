//! Shapes to coverage. Every edge adds its signed area to the cells it crosses, and a running sum fills the inside.
use bare::{num::sqrt, prelude::*};

pub type Point = [f32; 2];
/// x' = a x + c y + e, y' = b x + d y + f
#[derive(Clone, Copy)]
pub struct Matrix(pub [f32; 6]);
impl Matrix {
    pub fn at(self, [x, y]: Point) -> Point { let m = self.0; [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]] }
    /// First n, then self.
    pub fn after(self, n: Self) -> Self {
        let ([a, b, c, d, ..], n) = (self.0, n.0);
        let [e, f] = self.at([n[4], n[5]]);
        Self([a * n[0] + c * n[1], b * n[0] + d * n[1], a * n[2] + c * n[3], b * n[2] + d * n[3], e, f])
    }
}
fn mix(a: Point, b: Point, t: f32) -> Point { [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t] }
pub fn root(x: f32) -> f32 { sqrt(x as f64) as f32 }

pub struct Shape { w: usize, h: usize, cells: Vec<f32>, map: Matrix, start: Point, pub pen: Point }
impl Shape {
    pub fn new(w: usize, h: usize, map: Matrix) -> Self { Self { w, h, cells: vec![0.; (w + 2) * h], map, start: [0.; 2], pen: [0.; 2] } }
    pub fn close(&mut self) { self.line(self.start); }
    pub fn go(&mut self, p: Point) { self.close(); self.start = p; self.pen = p; }
    pub fn line(&mut self, p: Point) {
        let (mut a, mut b) = (self.map.at(self.pen), self.map.at(p));
        self.pen = p;
        if a[1] == b[1] { return; }
        let dir = if a[1] < b[1] { 1. } else { core::mem::swap(&mut a, &mut b); -1. };
        let slope = (b[0] - a[0]) / (b[1] - a[1]);
        let mut x = if a[1] < 0. { a[0] - a[1] * slope } else { a[0] };
        let top = a[1].max(0.);
        let limit = self.w as f32;
        for y in top as usize..self.h {
            let from = top.max(y as f32);
            let dy = b[1].min((y + 1) as f32) - from;
            if dy <= 0. { break; }
            let next = x + slope * dy;
            let d = dy * dir;
            let (l, r) = (x.min(next).clamp(0., limit), x.max(next).clamp(0., limit));
            let row = &mut self.cells[y * (self.w + 2)..][..self.w + 2];
            let first = l as usize;
            if r <= (first + 1) as f32 {
                let part = d * ((l + r) / 2. - first as f32);
                row[first] += d - part;
                row[first + 1] += part;
            } else {
                // Each cell gets what lies to the right of the edge within it.
                let per = d / (r - l);
                let mut sum = 0.;
                let mut i = first;
                while (i as f32) < r {
                    let (s, e) = (l.max(i as f32), r.min((i + 1) as f32));
                    let covered = per * (e - s) * ((i + 1) as f32 - (s + e) / 2.) + per * (s - l);
                    row[i] += covered - sum;
                    sum = covered;
                    i += 1;
                }
                row[i] += d - sum;
            }
            x = next;
        }
    }
    pub fn curve(&mut self, a: Point, b: Point, p: Point) {
        let from = self.pen;
        for i in 1..=8 {
            let t = i as f32 / 8.;
            let (x, y, z) = (mix(from, a, t), mix(a, b, t), mix(b, p, t));
            self.line(mix(mix(x, y, t), mix(y, z, t), t));
        }
    }
    pub fn bend(&mut self, a: Point, p: Point) { let from = self.pen; for i in 1..=5 { let t = i as f32 / 5.; self.line(mix(mix(from, a, t), mix(a, p, t), t)); } }
    pub fn ellipse(&mut self, [x, y]: Point, [rx, ry]: Point) {
        self.rounded([x - rx, y - ry], [rx * 2., ry * 2.], [rx, ry]);
    }
    pub fn rounded(&mut self, [x, y]: Point, [w, h]: Point, [rx, ry]: Point) {
        let (rx, ry) = (rx.min(w / 2.), ry.min(h / 2.));
        let (kx, ky) = (rx * 0.4477, ry * 0.4477);
        let (r, b) = (x + w, y + h);
        self.go([x + rx, y]);
        self.line([r - rx, y]); self.curve([r - kx, y], [r, y + ky], [r, y + ry]);
        self.line([r, b - ry]); self.curve([r, b - ky], [r - kx, b], [r - rx, b]);
        self.line([x + rx, b]); self.curve([x + kx, b], [x, b - ky], [x, b - ry]);
        self.line([x, y + ry]); self.curve([x, y + ky], [x + kx, y], [x + rx, y]);
    }
    /// How much of each pixel is inside, row by row.
    pub fn fill(mut self) -> Vec<u8> {
        self.close();
        let mut out = Vec::with_capacity(self.w * self.h);
        for row in self.cells.chunks(self.w + 2) {
            let mut sum = 0.;
            out.extend(row[..self.w].iter().map(|c| { sum += c; (sum.abs().min(1.) * 255. + 0.5) as u8 }));
        }
        out
    }
}
