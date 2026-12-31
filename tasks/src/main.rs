//! A task manager that says what is using the PC, by app.
#![no_std]
#![no_main]
#![forbid(unsafe_code)]
#[macro_use]
extern crate alloc;
use bare::{prelude::*, proc, sys};
mod font;
mod model;
mod names;
mod paint;
mod raster;
mod svg;
mod ui;
mod wayland;
use wayland::Event;
bare::program!(main);

fn main(args: bare::rt::Args) -> i32 {
    let args: Vec<&[u8]> = args.iter().skip(1).collect();
    match args[..] {
        [] => window(),
        [b"--list"] => { list(); 0 }
        [b"--picture", ..] => picture(&args[1..]),
        _ => { let _ = sys::write_all(2, b"usage: tasks [--list | --picture [KEY...]]\n"); 2 }
    }
}
fn fail(why: &str) -> i32 { let _ = sys::write_all(2, format!("tasks: {why}\n").as_bytes()); 1 }

fn window() -> i32 {
    let mut ui = ui::Ui::new();
    let Some(mut w) = wayland::Window::open("Tasks", "tasks", (ui.size[0] as i32, ui.size[1] as i32)) else { return fail("no Wayland desktop to open a window on") };
    let Some(mut pens) = paint::Pens::new() else { return fail("no usable font") };
    let mut m = model::Machine::new();
    m.update(&[]);
    ui.watches = w.watches;
    let (mut ready, mut dirty) = (false, true);
    // The first rates need two looks. Make the second one soon.
    let mut next = proc::monotonic_ns() + 150_000_000;
    loop {
        let now = proc::monotonic_ns();
        if now >= next { next = now + 1_000_000_000; m.update(&w.windows()); ui.tick(&m); dirty = true; }
        if w.read().is_none() { return fail("the desktop closed the connection"); }
        while let Some(e) = w.events.pop_front() {
            dirty |= !matches!(e, Event::Frame | Event::Move(..));
            match e {
                Event::Size(x, y) => { ui.size = [x as f32, y as f32]; ready = true; }
                Event::Scale(n) => pens.rescale(n as f32 / 120.),
                Event::Move(x, y) => { let (shape, new) = ui.point(x, y); w.cursor(shape); dirty |= new; }
                Event::Leave => ui.leave(),
                Event::Button(0x110, true) => ui.click(&m),
                Event::Button(0x110, false) => ui.release(),
                Event::Button(..) | Event::Frame => {}
                Event::Wheel(by) => ui.wheel(by),
                Event::Key(code, c) => ui.key(code, c, &m),
                Event::Close => return 0,
            }
        }
        if ui.quit { return 0; }
        if ready && dirty {
            let [x, y] = ui.size.map(|n| (n * pens.scale + 0.5) as usize);
            if w.show(x, y, |px| ui.draw(&mut paint::Canvas::new(px, x, y, &mut pens), &m)) { dirty = false; }
        }
        w.poll(((next - proc::monotonic_ns()) / 1_000_000 + 1).clamp(0, 1000) as i32);
    }
}

/// The window as a PPM image, after pressing keys: a letter, or a number for its evdev code, or X,Y for a click.
fn picture(keys: &[&[u8]]) -> i32 {
    let (mut ui, mut m) = (ui::Ui::new(), model::Machine::new());
    let Some(mut pens) = paint::Pens::new() else { return fail("no usable font") };
    pens.rescale(1.5);
    for _ in 0..4 { m.update(&[]); ui.tick(&m); sys::nanosleep(sys::Timespec { sec: 0, nsec: 300_000_000 }); }
    let [x, y] = ui.size.map(|n| (n * 1.5) as usize);
    let mut px = vec![0; x * y];
    let mut took = 0;
    for k in core::iter::once(None).chain(keys.iter().map(Some)) {
        if let Some(k) = k.map(|k| names::text(k)) {
            if let Some((x, y)) = k.split_once(',') { ui.point(x.parse().unwrap_or(0.), y.parse().unwrap_or(0.)); ui.click(&m); ui.release(); }
            else { match k.parse() { Ok(n) => ui.key(n, None, &m), _ => k.chars().for_each(|c| ui.key(0, Some(c), &m)) } }
        }
        let t = proc::monotonic_ns();
        ui.draw(&mut paint::Canvas::new(&mut px, x, y, &mut pens), &m);
        took = proc::monotonic_ns() - t;
    }
    let mut out = format!("P6 {x} {y} 255\n").into_bytes();
    out.extend(px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]));
    let _ = sys::write_all(1, &out);
    let _ = sys::write_all(2, format!("drawn in {} us\n", took / 1000).as_bytes());
    0
}

/// The same table as text.
fn list() {
    let mut m = model::Machine::new();
    m.update(&[]);
    sys::nanosleep(sys::Timespec { sec: 1, nsec: 0 });
    let t = proc::monotonic_ns();
    m.update(&[]);
    let t = proc::monotonic_ns() - t;
    let mut out = format!("cpu {:.1}%  memory {} / {}  gpu {:.0}% {}  net {:?}  waits {:?} heat {} ({} us)\n", m.cpu, model::bytes(m.memory[0], 1024.), model::bytes(m.memory[1], 1024.), m.gpu, model::bytes(m.vram[0], 1024.), m.net, m.waits, m.heat, t / 1000);
    for d in &m.drives { out += &format!("{} {:.0}% {}/s\n", d.name, d.busy, model::bytes(d.rate, 1000.)); }
    let line = |v: &model::Values| format!("{:6.1}% {:>8} {:5.0}% {:>8} {:>8} {:>8}", v[0], model::bytes(v[1], 1024.), v[2], model::bytes(v[3], 1024.), if v[4].is_nan() { "?".into() } else { model::bytes(v[4], 1000.) }, if v[5].is_nan() { "".into() } else { model::bytes(v[5], 1000.) });
    let mut apps: Vec<_> = m.apps.iter().collect();
    apps.sort_by(|a, b| b.1.values[1].total_cmp(&a.1.values[1]));
    for (k, a) in apps {
        out += &format!("{}  {} [{k}] {} {}\n", line(&a.values), a.name, a.about, if a.launched { "launched" } else { "" });
        let mut pids: Vec<_> = a.pids.iter().map(|p| &m.processes[p]).collect();
        pids.sort_by(|a, b| b.values[1].total_cmp(&a.values[1]));
        for p in pids { out += &format!("{}      {} ({})\n", line(&p.values), p.name, p.pid); }
    }
    let _ = sys::write_all(1, out.as_bytes());
}
