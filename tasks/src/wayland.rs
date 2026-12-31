//! A window, spoken straight to the compositor: one surface, two shared buffers, a pointer and a keyboard.
use crate::names::text;
use alloc::collections::{BTreeMap, VecDeque};
use bare::{fs::{self, Fd}, prelude::*, rt, sys::{self, socket::{self, Shared}}};

pub enum Event { Size(i32, i32), Scale(u32), Close, Move(f32, f32), Leave, Button(u32, bool), Wheel(f32), Key(u32, Option<char>), Frame }
/// evdev codes
pub mod key { pub const ESC: u32 = 1; pub const BACK: u32 = 14; pub const ENTER: u32 = 28; pub const UP: u32 = 103; pub const PAGE_UP: u32 = 104; pub const LEFT: u32 = 105; pub const RIGHT: u32 = 106; pub const DOWN: u32 = 108; pub const PAGE_DOWN: u32 = 109; pub const DELETE: u32 = 111; }

enum Arg<'a> { U(u32), I(i32), S(&'a str) }
use Arg::{I, S, U};
#[derive(Clone, Copy, PartialEq)]
enum Kind { Free, Display, Registry, Sync, Frame, Seat, Pointer, Keyboard, Base, Surface, Top, Scale, Buffer(usize), Manager, Window, Other }

#[derive(Default)]
struct Seen { pid: i32, title: String, skip: bool }
pub struct Window {
    fd: Fd, input: Vec<u8>, fds: VecDeque<Fd>, kinds: Vec<Kind>, free: Vec<u32>, globals: BTreeMap<String, (u32, u32)>, synced: bool,
    shm: u32, surface: u32, view: u32, pointer: u32, keyboard: u32, cursor: u32, entered: u32, shape: u32, keys: BTreeMap<u32, [char; 2]>, mods: u32,
    size: (i32, i32), memory: Option<(Shared, usize)>, buffers: [u32; 2], busy: [bool; 2], pub waiting: bool,
    windows: BTreeMap<u32, Seen>, pub watches: bool, pub events: VecDeque<Event>,
}

fn word(b: &[u8], i: usize) -> u32 { b.get(i * 4..i * 4 + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap())) }
fn string(b: &[u8], i: usize) -> String { let n = word(b, i) as usize; b.get(i * 4 + 4..i * 4 + 3 + n).map_or(String::new(), text) }
fn fixed(n: u32) -> f32 { n as i32 as f32 / 256. }

impl Window {
    pub fn open(title: &str, id: &str, size: (i32, i32)) -> Option<Self> {
        let name = rt::getenv(b"WAYLAND_DISPLAY")?;
        let path = if name.starts_with(b"/") { name.to_vec() } else { [rt::getenv(b"XDG_RUNTIME_DIR")?, b"/", name].concat() };
        let fd = Fd(socket::open(1, 1, 0).ok()?);
        socket::connect(fd.0, &[&[1, 0], &path[..], &[0]].concat()).ok()?;
        let mut w = Self { fd, input: vec![], fds: VecDeque::new(), kinds: vec![Kind::Free, Kind::Display], free: vec![], globals: BTreeMap::new(), synced: false, shm: 0, surface: 0, view: 0, pointer: 0, keyboard: 0, cursor: 0, entered: 0,
            shape: 0, keys: BTreeMap::new(), mods: 0, size, memory: None, buffers: [0; 2], busy: [false; 2], waiting: false, windows: BTreeMap::new(), watches: false, events: VecDeque::new() };
        let registry = w.new_id(Kind::Registry);
        w.send(1, 1, &[U(registry)]);
        let sync = w.new_id(Kind::Sync);
        w.send(1, 0, &[U(sync)]);
        while !w.synced { sys::Pollfd { fd: w.fd.0, events: 1, revents: 0 }.poll(5000); w.read()?; }
        let compositor = w.bind("wl_compositor", 4, Kind::Other)?;
        w.shm = w.bind("wl_shm", 1, Kind::Other)?;
        let base = w.bind("xdg_wm_base", 1, Kind::Base)?;
        w.surface = w.new_id(Kind::Other);
        w.send(compositor, 0, &[U(w.surface)]);
        if let (Some(v), Some(f)) = (w.bind("wp_viewporter", 1, Kind::Other), w.bind("wp_fractional_scale_manager_v1", 1, Kind::Other)) {
            w.view = w.new_id(Kind::Other);
            w.send(v, 1, &[U(w.view), U(w.surface)]);
            let s = w.new_id(Kind::Scale);
            w.send(f, 1, &[U(s), U(w.surface)]);
        }
        w.bind("wl_seat", 5, Kind::Seat);
        let shell = w.new_id(Kind::Surface);
        w.send(base, 2, &[U(shell), U(w.surface)]);
        let top = w.new_id(Kind::Top);
        w.send(shell, 1, &[U(top)]);
        w.send(top, 2, &[S(title)]);
        w.send(top, 3, &[S(id)]);
        w.send(top, 8, &[I(560), I(320)]);
        if let Some(d) = w.bind("zxdg_decoration_manager_v1", 1, Kind::Other) {
            let t = w.new_id(Kind::Other);
            w.send(d, 1, &[U(t), U(top)]);
            w.send(t, 1, &[U(2)]); // the desktop draws the title bar
        }
        // KWin offers this only to programs whose desktop entry asks for it.
        w.watches = w.bind("org_kde_plasma_window_management", 16, Kind::Manager).is_some();
        w.send(w.surface, 6, &[]);
        Some(w)
    }
    fn new_id(&mut self, kind: Kind) -> u32 {
        if let Some(id) = self.free.pop() { self.kinds[id as usize] = kind; return id; }
        self.kinds.push(kind);
        self.kinds.len() as u32 - 1
    }
    fn bind(&mut self, name: &str, version: u32, kind: Kind) -> Option<u32> {
        let &(global, has) = self.globals.get(name)?;
        let id = self.new_id(kind);
        self.send(2, 0, &[U(global), S(name), U(version.min(has)), U(id)]);
        Some(id)
    }
    fn send(&mut self, object: u32, op: u32, args: &[Arg]) { self.send_fd(object, op, args, None); }
    fn send_fd(&mut self, object: u32, op: u32, args: &[Arg], pass: Option<i32>) {
        let mut m = [object.to_le_bytes(), [0; 4]].concat();
        for a in args {
            match a {
                U(n) => m.extend(n.to_le_bytes()), I(n) => m.extend(n.to_le_bytes()),
                S(s) => { m.extend((s.len() as u32 + 1).to_le_bytes()); m.extend(s.as_bytes()); m.push(0); while m.len() % 4 != 0 { m.push(0); } }
            }
        }
        let head = (m.len() as u32) << 16 | op;
        m[4..8].copy_from_slice(&head.to_le_bytes());
        let (mut rest, mut pass) = (&m[..], pass);
        while !rest.is_empty() { match socket::send_with(self.fd.0, rest, pass) { Ok(n) => { rest = &rest[n..]; pass = None; } Err(sys::EINTR) => {} Err(_) => return } }
    }
    pub fn poll(&self, ms: i32) { sys::Pollfd { fd: self.fd.0, events: 1, revents: 0 }.poll(ms); }

    /// Takes in what the compositor has sent. None once it is gone.
    pub fn read(&mut self) -> Option<()> {
        let mut buf = vec![0; 16384];
        loop {
            let mut fds = vec![];
            match socket::receive_with(self.fd.0, &mut buf, &mut fds) {
                Ok(0) => return None,
                Ok(n) => { self.input.extend_from_slice(&buf[..n]); self.fds.extend(fds); }
                Err(sys::EINTR) => {}
                Err(11) => break,
                Err(_) => return None,
            }
        }
        let input = core::mem::take(&mut self.input);
        let mut rest = &input[..];
        while rest.len() >= 8 {
            let n = (word(rest, 1) >> 16) as usize;
            if n < 8 || n > rest.len() { break; }
            self.event(word(rest, 0), word(rest, 1) & 0xffff, &rest[8..n])?;
            rest = &rest[n..];
        }
        self.input = rest.to_vec();
        Some(())
    }
    fn event(&mut self, id: u32, op: u32, b: &[u8]) -> Option<()> {
        // What the compositor makes itself isn't used here.
        let Some(&kind) = self.kinds.get(id as usize) else { return Some(()) };
        match (kind, op) {
            (Kind::Display, 0) => { let _ = sys::write_all(2, format!("tasks: {}\n", string(b, 2)).as_bytes()); return None; }
            (Kind::Display, 1) => { let id = word(b, 0); if let Some(k) = self.kinds.get_mut(id as usize) { *k = Kind::Free; self.free.push(id); } }
            (Kind::Registry, 0) => { let name = string(b, 1); let at = 2 + (word(b, 1) as usize).div_ceil(4); self.globals.insert(name, (word(b, 0), word(b, at))); }
            (Kind::Sync, 0) => self.synced = true,
            (Kind::Frame, 0) => { self.waiting = false; self.events.push_back(Event::Frame); }
            (Kind::Base, 0) => self.send(id, 3, &[U(word(b, 0))]),
            (Kind::Surface, 0) => { self.send(id, 4, &[U(word(b, 0))]); self.events.push_back(Event::Size(self.size.0, self.size.1)); }
            (Kind::Top, 0) => if word(b, 0) != 0 && word(b, 1) != 0 { self.size = (word(b, 0) as i32, word(b, 1) as i32); },
            (Kind::Top, 1) => self.events.push_back(Event::Close),
            (Kind::Scale, 0) => self.events.push_back(Event::Scale(word(b, 0))),
            (Kind::Buffer(i), 0) => if self.buffers[i] == id { self.busy[i] = false; self.events.push_back(Event::Frame); },
            (Kind::Seat, 0) => {
                if word(b, 0) & 1 != 0 && self.pointer == 0 {
                    self.pointer = self.new_id(Kind::Pointer);
                    self.send(id, 0, &[U(self.pointer)]);
                    if let Some(m) = self.bind("wp_cursor_shape_manager_v1", 1, Kind::Other) { self.cursor = self.new_id(Kind::Other); self.send(m, 1, &[U(self.cursor), U(self.pointer)]); }
                }
                if word(b, 0) & 2 != 0 && self.keyboard == 0 { self.keyboard = self.new_id(Kind::Keyboard); self.send(id, 1, &[U(self.keyboard)]); }
            }
            (Kind::Pointer, 0) => { self.entered = word(b, 0); self.shape = 0; self.cursor(1); self.events.push_back(Event::Move(fixed(word(b, 2)), fixed(word(b, 3)))); }
            (Kind::Pointer, 1) => self.events.push_back(Event::Leave),
            (Kind::Pointer, 2) => self.events.push_back(Event::Move(fixed(word(b, 1)), fixed(word(b, 2)))),
            (Kind::Pointer, 3) => self.events.push_back(Event::Button(word(b, 2), word(b, 3) == 1)),
            (Kind::Pointer, 4) => if word(b, 1) == 0 { self.events.push_back(Event::Wheel(fixed(word(b, 2)))); },
            (Kind::Keyboard, 0) => {
                let fd = self.fds.pop_front()?;
                let mut map = vec![0; word(b, 1) as usize];
                if fs::pread(fd.0, 0, &mut map).is_ok() { self.keys = layout(&text(&map)); }
            }
            (Kind::Keyboard, 3) => if word(b, 3) != 0 {
                let c = self.keys.get(&word(b, 2)).map(|k| k[(self.mods & 1) as usize]).filter(|_| self.mods & !3 & 0xff & !16 == 0); // no Ctrl, Alt or Meta
                self.events.push_back(Event::Key(word(b, 2), c));
            },
            (Kind::Keyboard, 4) => self.mods = word(b, 1),
            (Kind::Manager, 4) => { let w = self.new_id(Kind::Window); self.send(id, 2, &[U(w), S(&string(b, 1))]); self.windows.insert(w, Seen::default()); }
            (Kind::Window, _) => {
                let Some(w) = self.windows.get_mut(&id) else { return Some(()) };
                match op {
                    0 => w.title = string(b, 0),
                    2 => w.skip = word(b, 0) & 1 << 12 != 0, // kept out of the taskbar
                    5 => { self.windows.remove(&id); self.send(id, 7, &[]); }
                    10 => w.pid = word(b, 0) as i32,
                    _ => {}
                }
            }
            _ => {}
        }
        Some(())
    }
    /// The owner and title of each window on the desktop.
    pub fn windows(&self) -> Vec<(i32, String)> { self.windows.values().filter(|w| !w.skip && w.pid != 0).map(|w| (w.pid, w.title.clone())).collect() }
    /// 1 is the arrow, 4 a hand, 30 a column edge.
    pub fn cursor(&mut self, shape: u32) {
        if self.cursor != 0 && shape != self.shape { self.shape = shape; self.send(self.cursor, 1, &[U(self.entered), U(shape)]); }
    }

    /// Lets `draw` paint a picture of w by h pixels, if the compositor is ready for one, and shows it at the window's size.
    pub fn show(&mut self, w: usize, h: usize, draw: impl FnOnce(&mut [u32])) -> bool {
        if self.waiting { return false; }
        let words = w * h;
        if self.memory.as_ref().is_none_or(|m| m.1 != w << 32 | h) {
            for b in core::mem::take(&mut self.buffers) { if b != 0 { self.send(b, 0, &[]); } }
            self.memory = None;
            let fd = Fd(sys::memfd_create(c"tasks", 1));
            if fd.0 < 0 || fd.truncate(words as i64 * 8).is_err() { return false; }
            let Ok(m) = Shared::map(fd.0, words * 2) else { return false };
            self.memory = Some((m, w << 32 | h));
            let pool = self.new_id(Kind::Other);
            self.send_fd(self.shm, 0, &[U(pool), I(words as i32 * 8)], Some(fd.0));
            for i in 0..2 {
                self.buffers[i] = self.new_id(Kind::Buffer(i));
                self.send(pool, 0, &[U(self.buffers[i]), I((i * words * 4) as i32), I(w as i32), I(h as i32), I(w as i32 * 4), U(1)]); // XRGB
            }
            self.send(pool, 1, &[]);
            self.busy = [false; 2];
        }
        let Some(i) = self.busy.iter().position(|b| !b) else { return false };
        draw(&mut self.memory.as_mut().unwrap().0.words()[i * words..][..words]);
        self.busy[i] = true;
        self.waiting = true;
        let frame = self.new_id(Kind::Frame);
        let s = self.surface;
        self.send(s, 3, &[U(frame)]);
        self.send(s, 1, &[U(self.buffers[i]), I(0), I(0)]);
        self.send(s, 9, &[I(0), I(0), I(w as i32), I(h as i32)]);
        if self.view != 0 { self.send(self.view, 2, &[I(self.size.0), I(self.size.1)]); }
        self.send(s, 6, &[]);
        true
    }
}

/// The characters each key types, plain and with Shift, from the compositor's XKB keymap.
fn layout(map: &str) -> BTreeMap<u32, [char; 2]> {
    let mut codes = BTreeMap::new();
    let mut out = BTreeMap::new();
    let symbols = map.find("xkb_symbols").unwrap_or(map.len());
    for l in map[..symbols].lines() {
        let Some((name, code)) = l.trim().strip_prefix('<').and_then(|l| l.split_once('>')) else { continue };
        if let Ok(n) = code.trim_matches([' ', '=', ';']).parse::<u32>() { codes.insert(name, n); }
    }
    for part in map[symbols..].split("key <").skip(1) {
        let Some((name, rest)) = part.split_once('>') else { continue };
        let Some(code) = codes.get(name) else { continue };
        let rest = rest.split("};").next().unwrap_or_default();
        let list = rest.split_once("symbols").and_then(|r| r.1.split_once('=')).map_or(rest, |r| r.1);
        let Some(list) = list.split_once('[').and_then(|l| l.1.split(']').next()) else { continue };
        let mut c = list.split(',').map(|s| symbol(s.trim()));
        if let Some(Some(a)) = c.next() { out.insert(code.saturating_sub(8), [a, c.next().flatten().unwrap_or(a)]); }
    }
    out
}
fn symbol(s: &str) -> Option<char> {
    let mut c = s.chars();
    if let (Some(a), None) = (c.next(), c.next()) { return Some(a); }
    if let Some(n) = s.strip_prefix('U').and_then(|h| u32::from_str_radix(h, 16).ok()) { return char::from_u32(n); }
    Some(match s {
        "space" => ' ', "minus" => '-', "underscore" => '_', "period" => '.', "comma" => ',', "slash" => '/', "colon" => ':', "parenleft" => '(', "parenright" => ')', "plus" => '+', "at" => '@', "numbersign" => '#',
        "adiaeresis" => 'ä', "odiaeresis" => 'ö', "udiaeresis" => 'ü', "ssharp" => 'ß', "eacute" => 'é', "egrave" => 'è', "agrave" => 'à', "ccedilla" => 'ç', "ntilde" => 'ñ', "aring" => 'å', "oslash" => 'ø', "ae" => 'æ',
        _ => return None,
    })
}
