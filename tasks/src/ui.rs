//! What is on screen and what a click does.
use crate::{model::{bytes, App, Machine, Process, CPU, DISK, GPU, MEMORY, NET, VRAM}, names::{read, text}, paint::{Canvas, Colour, Face, Rect}, wayland::key};
use alloc::{collections::{BTreeMap, BTreeSet}, rc::Rc};
use bare::{prelude::*, proc::monotonic_ns, rt, sys};

const BACK: Colour = 0x15171b;
const PANEL: Colour = 0x1e2126;
const LINE: Colour = 0x2c3038;
const TEXT: Colour = 0xe7e9ec;
const DIM: Colour = 0x8f96a1;
const RED: Colour = 0xff6b68;
const HUES: [Colour; 6] = [0x5aa9ff, 0xb78cff, 0x5fd38d, 0x5fd38d, 0xffb454, 0xff7aa8];
const TITLES: [&str; 7] = ["CPU", "Memory", "GPU", "GPU mem", "Disk", "Network", "Name"];
const NAME: usize = 6;
const BODY: Face = Face(0, 13.);
const BOLD: Face = Face(1, 13.);
const SMALL: Face = Face(0, 11.5);
const BIG: Face = Face(1, 21.);
const ROW: f32 = 30.;
const PAD: f32 = 12.;
const PAST: usize = 60;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key { App(Rc<str>), Process(i32), Shared(Rc<str>) }
#[derive(Clone, PartialEq)]
enum Act { Sort(usize), Select(Key), Toggle(Key), Drive(Option<String>), End, Resize(usize) }
struct Row { key: Key, name: String, note: String, tag: &'static str, icon: Option<String>, values: [f32; 6], open: Option<bool> }

pub struct Ui {
    pub size: [f32; 2], pointer: Option<[f32; 2]>, moved: i64, spots: Vec<(Rect, Act)>, rows: Vec<Row>, order: BTreeMap<Rc<str>, usize>,
    sort: usize, reverse: bool, widths: [f32; 6], drive: Option<String>, open: BTreeSet<Rc<str>>, chosen: Option<Key>, query: String, scroll: f32, drag: Option<usize>,
    ending: BTreeMap<Key, i64>, sure: bool, said: String, past: [Vec<f32>; 5], clicked: (i64, Option<Act>), pub watches: bool, pub quit: bool,
}

fn state() -> Option<Vec<u8>> {
    Some(match rt::getenv(b"XDG_STATE_HOME") { Some(d) => [d, b"/tasks"].concat(), None => [rt::getenv(b"HOME")?, b"/.local/state/tasks"].concat() })
}
fn span(secs: u64) -> String {
    match secs { 0..60 => format!("{secs} s"), 60..3600 => format!("{} min", secs / 60), 3600..86400 => format!("{} h {} min", secs / 3600, secs / 60 % 60), _ => format!("{} days {} h", secs / 86400, secs / 3600 % 24) }
}

impl Ui {
    pub fn new() -> Self {
        let mut widths = [64., 86., 58., 86., 92., 92.];
        let saved = state().and_then(|p| read(&text(&p))).unwrap_or_default();
        for (w, s) in widths.iter_mut().zip(text(&saved).split_whitespace()) { if let Ok(n) = s.parse::<f32>() { *w = n.clamp(44., 400.); } }
        Self { size: [1000., 680.], pointer: None, moved: 0, spots: vec![], rows: vec![], order: BTreeMap::new(), sort: MEMORY, reverse: false, widths, drive: None, open: BTreeSet::new(), chosen: None, query: String::new(), scroll: 0.,
            drag: None, ending: BTreeMap::new(), sure: false, said: String::new(), past: Default::default(), clicked: (0, None), watches: false, quit: false }
    }
    /// Takes in a new look at the machine.
    pub fn tick(&mut self, m: &Machine) {
        let moved: f32 = m.drives.iter().map(|d| d.rate).sum();
        for (p, v) in self.past.iter_mut().zip([m.cpu, m.memory[0] / m.memory[1] * 100., m.gpu, moved, m.net[0] + m.net[1]]) { if p.len() == PAST { p.remove(0); } p.push(v); }
        let alive = |k: &Key| match k { Key::App(a) | Key::Shared(a) => m.apps.contains_key(a), Key::Process(p) => m.processes.contains_key(p) };
        self.ending.retain(|k, _| alive(k));
        if self.chosen.as_ref().is_some_and(|k| !alive(k)) { self.chosen = None; self.said.clear(); }
        self.list(m);
    }
    fn value(&self, m: &Machine, a: &App, column: usize) -> f32 {
        match &self.drive { Some(d) if column == DISK => m.on_drive(a, d), _ => a.values[column] }
    }
    fn tag(&self, a: &App) -> &'static str { if a.launched && a.titles.is_empty() && self.watches { "no window" } else if a.system { "system" } else if a.shell { "desktop" } else { "" } }
    fn list(&mut self, m: &Machine) {
        let find = self.query.to_lowercase();
        let hit = |s: &str| s.to_lowercase().contains(&find);
        let whole = |k: &Rc<str>, a: &App| find.is_empty() || hit(&a.name) || hit(k) || hit(&a.about) || hit(self.tag(a)) || a.titles.iter().any(|t| hit(t));
        // Command lines mention all sorts of things, so they only count when no name fits.
        let named = |p: &Process| hit(&p.name) || format!("{}", p.pid) == find;
        let deep = !m.apps.iter().any(|(k, a)| whole(k, a)) && !m.processes.values().any(named);
        let fits = |p: &Process| if deep { hit(&text(&p.args)) } else { named(p) };
        let mut apps: Vec<(&Rc<str>, &App, bool)> = m.apps.iter().filter_map(|(k, a)| {
            let whole = whole(k, a);
            (whole || a.pids.iter().any(|p| fits(&m.processes[p]))).then_some((k, a, whole))
        }).collect();
        let down = |x: f32, y: f32| y.max(-1.).total_cmp(&x.max(-1.)); // unknown last
        apps.sort_by(|a, b| if self.sort == NAME { a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()) } else {
            down(self.value(m, a.1, self.sort), self.value(m, b.1, self.sort)).then(down(a.1.values[MEMORY], b.1.values[MEMORY]))
        });
        if self.reverse { apps.reverse(); }
        // Rows stay put while the pointer is moving over them, so a click lands on what it was aimed at.
        if self.pointer.is_some() && monotonic_ns() - self.moved < 2_000_000_000 { apps.sort_by_key(|a| self.order.get(a.0).copied().unwrap_or(usize::MAX)); }
        self.order = apps.iter().enumerate().map(|(i, a)| (a.0.clone(), i)).collect();

        let mut rows = vec![];
        for (k, a, whole) in apps {
            let open = self.open.contains(k) || !whole;
            let mut values = a.values;
            values[DISK] = self.value(m, a, DISK);
            let note = match a.pids.len() { 0 | 1 => a.about.clone(), n if a.about.is_empty() || a.launched => format!("{n} processes"), n => format!("{n} processes, {}", a.about) };
            rows.push(Row { key: Key::App(k.clone()), name: a.name.clone(), note, tag: self.tag(a), icon: Some(a.icon.clone()), values, open: (!a.pids.is_empty()).then_some(open) });
            if !open { continue; }
            let mut pids: Vec<_> = a.pids.iter().map(|p| &m.processes[p]).filter(|p| whole || fits(p)).collect();
            pids.sort_by(|a, b| if self.sort == NAME { a.name.cmp(&b.name) } else { down(a.values[self.sort], b.values[self.sort]).then(down(a.values[MEMORY], b.values[MEMORY])) });
            if self.reverse { pids.reverse(); }
            for p in pids {
                let mut values = p.values;
                if self.drive.is_some() { values[DISK] = f32::NAN; }
                rows.push(Row { key: Key::Process(p.pid), name: p.name.clone(), note: format!("{}", p.pid), tag: "", icon: None, values, open: None });
            }
            if whole && a.shared > 4e6 {
                rows.push(Row { key: Key::Shared(k.clone()), name: "Shared between them, and files kept in memory".into(), note: String::new(), tag: "", icon: None, values: [f32::NAN, a.shared, f32::NAN, f32::NAN, f32::NAN, f32::NAN], open: None });
            }
        }
        self.rows = rows;
    }

    fn top(&self) -> f32 { if self.sort == DISK { 172. } else { 134. } }
    fn view(&self) -> [f32; 2] { [self.top() + 28., self.size[1] - if self.chosen.is_some() { 92. } else { 0. }] }
    fn settle(&mut self) { let [a, b] = self.view(); self.scroll = self.scroll.min(self.rows.len() as f32 * ROW + 6. - (b - a)).max(0.); }

    pub fn draw(&mut self, c: &mut Canvas, m: &Machine) {
        self.settle();
        self.spots.clear();
        let [w, h] = self.size;
        c.fill(Rect::new(0., 0., w, h), BACK, 1.);
        self.tiles(c, m);
        let top = self.top();
        // Columns give way before the window does.
        let wanted: f32 = self.widths.iter().sum();
        let shrink = ((w - 180. - PAD) / wanted).min(1.);
        let mut edges = [0.; 7];
        edges[6] = w - PAD;
        for i in (0..6).rev() { edges[i] = edges[i + 1] - self.widths[i] * shrink; }

        let [from, to] = self.view();
        c.clip(from, to);
        let first = (self.scroll / ROW) as usize;
        for i in first..self.rows.len().min(first + ((to - from) / ROW) as usize + 2) {
            let y = from + i as f32 * ROW - self.scroll;
            let line = Rect::new(PAD, y, w - PAD * 2., ROW);
            let row = &self.rows[i];
            let mid = y + ROW / 2.;
            let app = row.icon.is_some();
            let hover = self.pointer.is_some_and(|p| line.has(p) && p[1] >= from && p[1] < to) && self.drag.is_none();
            if self.chosen.as_ref() == Some(&row.key) { c.round(line, 6., HUES[CPU], 0.24); } else if hover { c.round(line, 6., TEXT, 0.06); }
            let mut x = PAD + 22.;
            if let Some(open) = row.open {
                let (cx, r) = (PAD + 12., 3.5);
                let arrow = if open { [[cx - r, mid - 2.], [cx + r, mid - 2.], [cx, mid + 2.5]] } else { [[cx - 2., mid - r], [cx - 2., mid + r], [cx + 2.5, mid]] };
                c.polygon(&arrow, DIM, 1.);
            }
            if let Some(icon) = &row.icon {
                let id = if let Key::App(k) = &row.key { k } else { "" };
                if !c.icon(&[icon, icon.trim_end_matches("-symbolic"), id, id.split('_').next().unwrap_or("")], x, mid - 10., 20.) {
                    c.round(Rect::new(x, mid - 10., 20., 20.), 5., LINE, 1.);
                    let letter: String = row.name.chars().take(1).flat_map(char::to_uppercase).collect();
                    let wide = c.pens.width(SMALL, &letter);
                    c.text(SMALL, x + 10. - wide / 2., mid, &letter, DIM);
                }
                x += 28.;
            } else { x += 34.; }
            let limit = edges[0] - 6.;
            let face = if app { BOLD } else { BODY };
            let name = c.pens.fit(face, &row.name, limit - x);
            x = c.text(face, x, mid, &name, if app { TEXT } else { 0xc3c8d0 }) + 8.;
            if !row.tag.is_empty() {
                let wide = c.pens.width(SMALL, row.tag) + 12.;
                if x + wide < limit {
                    let warn = row.tag == "no window";
                    c.round(Rect::new(x, mid - 8.5, wide, 17.), 5., if warn { HUES[DISK] } else { DIM }, 0.16);
                    c.text(SMALL, x + 6., mid, row.tag, if warn { HUES[DISK] } else { DIM });
                    x += wide + 8.;
                }
            }
            if limit - x > 40. { let note = c.pens.fit(SMALL, &row.note, limit - x); c.text(SMALL, x, mid, &note, DIM); }
            for k in 0..6 {
                let v = row.values[k];
                let (l, r) = (edges[k], edges[k + 1]);
                // The more of the machine it takes, the stronger the colour.
                let part = match k { CPU | GPU => v / 60., MEMORY => v / m.memory[1] * 3., VRAM => v / m.vram[1].max(1.) * 3., _ => v / 200e6 };
                if app && part > 0.004 { c.fill(Rect::new(l + 1., y + 1., r - l - 2., ROW - 2.), HUES[k], (0.05 + part * 0.4).min(0.45)); }
                let (s, zero) = match k {
                    _ if v.is_nan() => (if app && k == DISK { "?".into() } else { String::new() }, true),
                    CPU | GPU => (if v > 0. && v < 9.95 { format!("{v:.1}%") } else { format!("{v:.0}%") }, v < 0.05),
                    MEMORY | VRAM => (bytes(v, 1024.), v < 1.), _ => (bytes(v, 1000.) + "/s", v < 1.),
                };
                let s = if zero && !v.is_nan() { "–".into() } else { s };
                c.right(BODY, r - 8., mid, &s, if zero { 0x4d535d } else { TEXT });
            }
            if row.open.is_some() { self.spots.push((Rect::new(PAD, y, 22., ROW), Act::Toggle(row.key.clone()))); }
            self.spots.push((line, Act::Select(row.key.clone())));
        }
        if self.rows.is_empty() { c.text(BODY, PAD + 22., from + 22., "Nothing matches. Esc clears the search.", DIM); }
        let all = self.rows.len() as f32 * ROW + 6.;
        if all > to - from { let k = (to - from) / all; c.round(Rect::new(w - 7., from + self.scroll * k, 4., (to - from) * k), 2., DIM, 0.5); }
        c.unclip();
        // Rows half under the header must not take its clicks.
        self.spots.retain_mut(|(r, _)| { let end = (r.y + r.h).min(to); if r.y >= 100. { r.y = r.y.max(from); r.h = end - r.y; } r.h > 0. });

        let mid = top + 13.;
        let title = if self.query.is_empty() { "Name" } else { self.query.as_str() };
        let x = c.text(if self.query.is_empty() { SMALL } else { BOLD }, PAD + 22., mid, title, if self.sort == NAME || !self.query.is_empty() { TEXT } else { DIM });
        if self.query.is_empty() { c.text(SMALL, x + 10., mid, "type to search", 0x5b616b); } else { c.fill(Rect::new(x + 2., mid - 8., 1.5, 16.), HUES[CPU], 1.); }
        self.spots.push((Rect::new(PAD, top, edges[0] - PAD, 26.), Act::Sort(NAME)));
        for k in 0..6 {
            let on = self.sort == k;
            c.right(if on { Face(1, 11.5) } else { SMALL }, edges[k + 1] - 8., mid, TITLES[k], if on { HUES[k] } else { DIM });
            c.fill(Rect::new(edges[k], top + 6., 1., 14.), LINE, 1.);
            self.spots.push((Rect::new(edges[k] + 5., top, edges[k + 1] - edges[k] - 9., 26.), Act::Sort(k)));
            self.spots.push((Rect::new(edges[k] - 5., top, 10., 26.), Act::Resize(k)));
        }
        c.fill(Rect::new(PAD, top + 27., w - PAD * 2., 1.), LINE, 1.);
        if self.chosen.is_some() { self.details(c, m); }
    }

    fn tiles(&mut self, c: &mut Canvas, m: &Machine) {
        let wide = (self.size[0] - PAD * 2. - 32.) / 5.;
        let moved: f32 = m.drives.iter().map(|d| d.rate).sum();
        let busiest = m.drives.iter().max_by(|a, b| a.busy.total_cmp(&b.busy)).filter(|d| d.busy >= 1.);
        let [cpu, memory, io] = m.waits;
        // Pressure is what "slow" means: programs that could run but have to wait.
        let slow = |v: f32, s: String| if v >= 15. { (format!("Slow: waiting {v:.0}%"), true) } else { (s, false) };
        let tiles = [
            (CPU, format!("{:.0}%", m.cpu), slow(cpu, if m.heat > 0. { format!("{:.0} °C", m.heat) } else { String::new() })),
            (MEMORY, format!("{:.1} GB", m.memory[0] / 1073741824.), slow(memory, format!("of {}, {} cache", bytes(m.memory[1], 1024.), bytes(m.cached, 1024.)))),
            (GPU, format!("{:.0}%", m.gpu), (format!("{} of {} memory", bytes(m.vram[0], 1024.), bytes(m.vram[1], 1024.)), false)),
            (DISK, bytes(moved, 1000.) + "/s", slow(io, busiest.map_or("Idle".into(), |d| format!("{:.0}% {}", d.busy, d.name)))),
            (NET, bytes(m.net[0], 1000.) + "/s", (format!("{}/s sent", bytes(m.net[1], 1000.)), false)),
        ];
        for (i, (k, value, (note, warn))) in tiles.into_iter().enumerate() {
            let r = Rect::new(PAD + i as f32 * (wide + 8.), PAD, wide, 110.);
            let on = self.sort == k || k == GPU && self.sort == VRAM;
            c.round(r, 9., PANEL, 1.);
            if on { c.round(r, 9., HUES[k], 0.12); } else if self.pointer.is_some_and(|p| r.has(p)) { c.round(r, 9., TEXT, 0.04); }
            c.text(SMALL, r.x + 12., r.y + 17., TITLES[k], HUES[k]);
            c.text(BIG, r.x + 12., r.y + 38., &value, TEXT);
            let note = c.pens.fit(SMALL, &note, wide - 20.);
            c.text(SMALL, r.x + 12., r.y + 58., &note, if warn { RED } else { DIM });
            let past = &self.past[i];
            let most = if i < 3 { 100. } else { past.iter().fold(1e6, |a: f32, &b| a.max(b)) };
            let (base, tall) = (r.y + r.h - 8., 30.);
            let spot = |j: usize, v: f32| [r.x + 12. + (j + PAST - past.len()) as f32 / (PAST - 1) as f32 * (wide - 24.), base - (v / most).clamp(0., 1.) * tall];
            if past.len() > 1 {
                let line: Vec<[f32; 2]> = past.iter().enumerate().map(|(j, &v)| spot(j, v)).collect();
                let mut under = line.clone();
                under.extend([[line[line.len() - 1][0], base + 1.], [line[0][0], base + 1.]]);
                c.polygon(&under, HUES[k], 0.22);
                let mut edge = line.clone();
                edge.extend(line.iter().rev().map(|p| [p[0], p[1] + 1.4]));
                c.polygon(&edge, HUES[k], 1.);
            }
            self.spots.push((r, Act::Sort(k)));
        }
        if self.sort != DISK { return; }
        let mut x = PAD;
        let chips = core::iter::once((None, "All drives".into())).chain(m.drives.iter().map(|d| (Some(d.id.clone()), format!("{}  {}/s", d.name, bytes(d.rate, 1000.)))));
        for (id, label) in chips {
            let r = Rect::new(x, 132., c.pens.width(SMALL, &label) + 20., 28.);
            if r.x + r.w > self.size[0] - PAD { break; }
            let on = self.drive == id;
            c.round(r, 7., if on { HUES[DISK] } else { PANEL }, if on { 0.25 } else { 1. });
            c.text(SMALL, x + 10., 146., &label, if on { TEXT } else { DIM });
            x += r.w + 6.;
            self.spots.push((r, Act::Drive(id)));
        }
    }

    fn details(&mut self, c: &mut Canvas, m: &Machine) {
        let [w, h] = self.size;
        let top = h - 92.;
        c.fill(Rect::new(0., top, w, 92.), PANEL, 1.);
        c.fill(Rect::new(0., top, w, 1.), LINE, 1.);
        let Some(chosen) = self.chosen.clone() else { return };
        let up = sys::now(7).sec as u64; // CLOCK_BOOTTIME
        let (title, facts, long, end) = match &chosen {
            Key::App(k) => {
                let Some(a) = m.apps.get(k) else { return };
                let oldest = a.pids.iter().map(|p| m.processes[p].start).min().unwrap_or(0) / 100;
                let units: Vec<&str> = a.units.iter().filter_map(|u| u.rsplit('/').next()).collect();
                let long = if a.titles.is_empty() { units.join(", ") } else { a.titles.join("  |  ") };
                let facts = if a.pids.is_empty() { a.about.clone() } else { format!("{} process{}, running for {}{}", a.pids.len(), if a.pids.len() == 1 { "" } else { "es" }, span(up.saturating_sub(oldest)), if a.launched && a.titles.is_empty() && self.watches { ", with no window open" } else { "" }) };
                (a.name.clone(), facts, long, !a.pids.is_empty())
            }
            Key::Process(p) => {
                let Some(p) = m.processes.get(p) else { return };
                let args = text(&p.args.iter().map(|&c| if c < 32 { b' ' } else { c }).collect::<Vec<u8>>());
                (p.name.clone(), format!("Process {} of {}, running for {}", p.pid, m.apps[&p.app].name, span(up.saturating_sub(p.start / 100))), args, true)
            }
            Key::Shared(_) => ("Shared memory".into(), "Belongs to the app as a whole, so it is counted once".into(), String::new(), false),
        };
        let label = match self.ending.get(&chosen) { Some(t) if monotonic_ns() - t > 2_500_000_000 => "Force end", Some(_) => "Ending…", None if self.sure => "Yes, end it", None => "End" };
        let wide = c.pens.width(BOLD, label) + 36.;
        let limit = w - PAD * 2. - 10. - if end { wide + 20. } else { 0. };
        if end {
            let r = Rect::new(w - PAD - wide, top + 14., wide, 32.);
            c.round(r, 7., RED, if self.pointer.is_some_and(|p| r.has(p)) { 0.34 } else { 0.2 });
            c.text(BOLD, r.x + 18., r.y + 16., label, 0xffb3b1);
            self.spots.push((r, Act::End));
        }
        let title = c.pens.fit(BOLD, &title, limit * 0.6);
        let x = c.text(BOLD, PAD + 10., top + 20., &title, TEXT) + 12.;
        let (facts, tint) = if self.said.is_empty() { (facts, DIM) } else { (self.said.clone(), RED) };
        let facts = c.pens.fit(SMALL, &facts, limit - x);
        c.text(SMALL, x, top + 20., &facts, tint);
        // Two lines of command line or window titles.
        let mut rest = long.as_str();
        for (i, y) in [44., 62.].into_iter().enumerate() {
            let mut n = 0;
            let mut left = limit;
            if i == 0 { for ch in rest.chars() { left -= c.pens.width(SMALL, ch.encode_utf8(&mut [0; 4])); if left < 0. { break; } n += ch.len_utf8(); } } else { n = rest.len(); }
            let line = c.pens.fit(SMALL, &rest[..n], limit);
            c.text(SMALL, PAD + 10., top + y, &line, DIM);
            rest = &rest[n..];
        }
    }

    fn spot(&self) -> Option<&Act> { let p = self.pointer?; self.spots.iter().rev().find(|(r, _)| r.has(p)).map(|s| &s.1) }
    /// Moves the pointer. Says which cursor it should have, and whether anything looks different now.
    pub fn point(&mut self, x: f32, y: f32) -> (u32, bool) {
        let under = |p: Option<[f32; 2]>| p.and_then(|p| self.spots.iter().rposition(|(r, _)| r.has(p)));
        let new = under(self.pointer) != under(Some([x, y]));
        let old = self.pointer.replace([x, y]);
        self.moved = monotonic_ns();
        if let (Some(k), Some(old)) = (self.drag, old) { self.widths[k] = (self.widths[k] + old[0] - x).clamp(44., 400.); return (30, true); }
        (match self.spot() { Some(Act::Resize(_)) => 30, Some(Act::End | Act::Sort(_) | Act::Drive(_)) => 4, _ => 1 }, new)
    }
    pub fn leave(&mut self) { self.pointer = None; }
    pub fn wheel(&mut self, by: f32) { self.scroll += by * 4.; self.settle(); }
    pub fn release(&mut self) {
        if self.drag.take().is_none() { return; }
        let Some(path) = state() else { return };
        let fd = sys::open(&path, sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC | sys::O_CLOEXEC, 0o600);
        if fd >= 0 { let _ = sys::write_all(fd, self.widths.map(|w| format!("{w:.0} ")).concat().as_bytes()); sys::close(fd); }
    }
    pub fn click(&mut self, m: &Machine) {
        let act = self.spot().cloned();
        let now = monotonic_ns();
        let twice = now - self.clicked.0 < 400_000_000 && self.clicked.1 == act;
        self.clicked = (if twice { 0 } else { now }, act.clone());
        if act != Some(Act::End) { self.sure = false; }
        match act {
            Some(Act::Sort(k)) => { if self.sort == k { self.reverse = !self.reverse; } else { self.sort = k; self.reverse = false; } if k != DISK { self.drive = None; } self.scroll = 0.; self.moved = 0; }
            Some(Act::Drive(d)) => { self.drive = d; self.moved = 0; }
            Some(Act::Toggle(k)) => self.toggle(k),
            Some(Act::Select(k)) => if twice { self.toggle(k) } else { self.choose(Some(k)) },
            Some(Act::Resize(k)) => self.drag = Some(k),
            Some(Act::End) => self.end(m),
            None => self.choose(None),
        }
        self.list(m);
    }
    fn choose(&mut self, k: Option<Key>) { if self.chosen != k { self.said.clear(); self.sure = false; } self.chosen = k; }
    fn toggle(&mut self, k: Key) { if let Key::App(a) = k { if !self.open.remove(&a) { self.open.insert(a); } } }
    fn end(&mut self, m: &Machine) {
        let Some(k) = self.chosen.clone() else { return };
        let (pids, a) = match &k {
            Key::App(a) => (m.apps[a].pids.clone(), &m.apps[a]), Key::Process(p) => { let Some(q) = m.processes.get(p) else { return }; (vec![*p], &m.apps[&q.app]) } Key::Shared(_) => return,
        };
        let since = self.ending.get(&k).map(|t| monotonic_ns() - t);
        if since.is_some_and(|t| t < 2_500_000_000) { return; }
        if m.vital(a, &pids) && !self.sure && since.is_none() {
            self.sure = true;
            self.said = if a.shell { "This is part of your desktop. Ending it can close everything you have open." } else if a.system { "This belongs to the system. Ending it can break things until you restart." } else { "This is the task manager itself, or what started it." }.into();
            return;
        }
        self.sure = false;
        match m.end(&pids, since.is_some()) {
            Some(1) => self.said = match a.units.first().and_then(|u| u.rsplit('/').next()).filter(|u| u.ends_with(".service")) { Some(u) => format!("It runs as another user. In a terminal: sudo systemctl stop {u}"), None => "It runs as another user, so only an administrator can end it".into() },
            Some(e) => self.said = text(&sys::strerr(e)),
            None => { self.said.clear(); self.ending.insert(k, monotonic_ns()); }
        }
    }
    pub fn key(&mut self, code: u32, c: Option<char>, m: &Machine) {
        let at = self.chosen.as_ref().and_then(|k| self.rows.iter().position(|r| r.key == *k));
        let page = ((self.view()[1] - self.view()[0]) / ROW) as isize - 1;
        let step = match code { key::UP => -1, key::DOWN => 1, key::PAGE_UP => -page, key::PAGE_DOWN => page, _ => 0 };
        match code {
            key::ESC if !self.query.is_empty() => { self.query.clear(); }
            key::ESC if self.chosen.is_some() => self.choose(None),
            key::ESC => self.quit = true,
            key::BACK => { self.query.pop(); }
            key::DELETE => self.end(m),
            key::ENTER => if let Some(k) = self.chosen.clone() { self.toggle(k) },
            key::LEFT | key::RIGHT => if let Some(Key::App(a)) = self.chosen.clone() { if code == key::LEFT { self.open.remove(&a); } else { self.open.insert(a); } },
            _ if step != 0 => if !self.rows.is_empty() {
                let i = at.map_or(0, |i| (i as isize + step).clamp(0, self.rows.len() as isize - 1) as usize);
                self.choose(Some(self.rows[i].key.clone()));
                let [a, b] = self.view();
                self.scroll = self.scroll.min(i as f32 * ROW).max((i + 1) as f32 * ROW - (b - a));
            },
            _ => if let Some(c) = c.filter(|c| !self.query.is_empty() || *c != ' ') { self.query.push(c); self.scroll = 0.; },
        }
        self.moved = 0;
        self.list(m);
    }
}
