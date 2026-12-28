use super::*;

mod display;
mod options;

#[derive(Clone, Copy, PartialEq, Default)]
enum Sort {
    #[default] Cpu, Pid, Ppid, Uid, User, Priority, Nice, Threads, Processor, Time, State,
    Started, Elapsed, Mem(usize), Major, Minor, Pgrp, Sid, Command,
}
use Sort::*;

#[derive(Default)]
struct Top {
    threads: bool, cmdline: bool, cumulative: bool, active: bool, split: bool, hide: bool,
    width: usize, height: usize, widths: [usize; 12], columns: usize, summary: usize, scale: usize,
    order: Sort, ascending: bool, pids: Vec<u32>, user: Option<(u32, bool, bool)>,
    count: usize, delay: sys::Timespec,
}

struct Row {
    tid: u32, uid: u32, state: u8, priority: i32, nice: i32, mem: [u64; 3],
    cpu: f32, ticks: u64, key: i64, command: Vec<u8>,
}

#[derive(Default)]
struct Sample {
    at: sys::Timespec, history: Vec<(u32, u64)>, counts: [u64; 6], rows: Vec<Row>,
    cpus: Vec<(u32, vmstat::Cpu)>, ncpu: usize,
}

impl Top {
    fn cpus(&self) -> Option<Sample> {
        let data = sys::read_file(b"/proc/stat").ok()?;
        let mut s = Sample::default();
        for line in data.split(|&b| b == b'\n').take_while(|line| line.starts_with(b"cpu")) {
            let single = line.get(3)?.is_ascii_digit();
            s.ncpu += single as usize;
            if single == self.split {
                let id = if single { number(words(&line[3..]).next()?)? as u32 } else { 0 };
                s.cpus.push((id, vmstat::cpu(line)));
            }
        }
        (!s.cpus.is_empty()).then_some(s)
    }

    fn uid(&self, p: &mut Proc, buf: &mut Buf) -> Option<u32> {
        let Some((id, all, invert)) = self.user else { return Some(p.owner()?.uid) };
        let status = p.read(b"status", buf)?;
        let mut fields = words(field(status, b"Uid:")?).filter_map(|n| number(n).map(|n| n as u32));
        let (real, effective) = (fields.next()?, fields.next()?);
        let found = effective == id || all && (real == id || fields.any(|uid| uid == id));
        (found != invert).then_some(effective)
    }

    fn tasks(&self, s: &mut Sample, old: Option<&Sample>, save: bool, buf: &mut Buf, names: &mut ids::Names) {
        s.at = sys::now(7);
        let mut scale = 0.;
        if let Some(before) = old {
            let dt = ((s.at.sec - before.at.sec) as f64 + (s.at.nsec - before.at.nsec) as f64 * 1e-9) as f32;
            scale = 100. / (HZ as f32 * if dt < 0.01 { 0.005 } else { dt });
            if save { s.history.reserve(before.history.len()); }
            s.rows.reserve(before.history.len());
        }
        let limit = if self.threads || s.ncpu < 2 { 99.9 } else if s.ncpu <= 10 { (s.ncpu as f32 * 100.).min(999.9) }
                    else { s.ncpu as f32 * 100. };
        let user = self.columns > 1 || self.user.is_some() || matches!(self.order, User | Uid);
        let memory = self.columns > 4 || matches!(self.order, Mem(_));
        let command = self.cmdline && (self.columns == 12 || self.order == Command);
        let all;
        let list = if self.pids.is_empty() { all = processes(); &all } else { &self.pids };
        visit(list, self.threads, |p| {
            let Some(t) = p.stat(buf) else { return true };
            if self.hide && (t.tid == 2 || t.ppid == 2) { return true; }
            if save { s.history.push((t.tid, t.cpu)); }
            let Some(before) = old else { return true };
            s.counts[0] += 1;
            s.counts[match t.state { b'R' => 1, b'D' => 3, b'T' | b't' => 4, b'Z' => 5, _ => 2 }] += 1;
            let last = before.history.binary_search_by_key(&t.tid, |r| r.0).map_or(0, |k| before.history[k].1);
            let delta = t.cpu.wrapping_sub(last) as u32;
            if self.active && delta == 0 { return true; }
            let Some(uid) = (if user { self.uid(p, buf) } else { Some(0) }) else { return true };
            let mut mem = [0; 3];
            if memory {
                let data = p.read(b"statm", buf).map_or(&[][..], |v| v.as_slice());
                for (dst, w) in mem.iter_mut().zip(words(data)) { *dst = number(w).unwrap_or(0) * 4; }
            }
            let ticks = t.cpu + if self.cumulative { t.children } else { 0 };
            let key = match self.order {
                Pid => t.tid as i64, Ppid => t.ppid as i64, Uid => uid as i64, Priority => t.priority as i64,
                Nice => t.nice as i64, Threads => t.threads as i64, Processor => t.psr as i64, Time => ticks as i64,
                State => t.state as i64, Started => t.start as i64, Elapsed => -(t.start as i64), Mem(i) => mem[i] as i64,
                Major => t.major as i64, Minor => t.minor as i64, Pgrp => t.pgid as i64, Sid => t.sid as i64,
                Cpu | User | Command => delta as i64,
            };
            let command = if command {
                if let Some(cmd) = p.cmdline(buf) { cmd.to_vec() }
                else { let mut v = vec![]; t.brackets(&mut v); v }
            } else { t.comm };
            let cpu = (delta as f32 * scale).min(limit).min(t.threads as f32 * 100.);
            s.rows.push(Row { tid: t.tid, uid, state: t.state, priority: t.priority, nice: t.nice, mem, cpu, ticks, key, command });
            true
        });
        if matches!(self.order, User | Command) {
            let loc = locale::cur(1);
            let mut key = |r: &Row| {
                let mut k = vec![];
                locale::key(if self.order == User { names.user(r.uid) } else { &r.command }, loc, &mut k);
                k
            };
            if self.ascending { s.rows.sort_by_cached_key(key); }
            else { s.rows.sort_by_cached_key(|r| core::cmp::Reverse(key(r))); }
        } else {
            s.rows.sort_by(|a, b| if self.ascending { a.key.cmp(&b.key) } else { b.key.cmp(&a.key) });
        }
        s.history.sort_unstable_by_key(|v| v.0);
    }
}

extern "C" fn finish(_: i32) { cli::exit(0) }

pub(super) fn run(args: Args) -> i32 {
    let top = Top::parse(args).unwrap_or_else(|| cli::original(args));
    let mut old = top.cpus().unwrap_or_else(|| cli::original(args));
    if sys::do_stat(b"/proc/meminfo", true).is_none() || sys::do_stat(b"/proc/uptime", true).is_none() { cli::original(args); }
    // Batch mode ignores SIGHUP and exits cleanly when a pipe closes.
    sys::set_signal(1, sys::SIG_IGN);
    for sig in [2, 3, 10, 12, 13, 14, 15] { sys::set_signal(sig, sys::Sigaction::handler(finish)); }
    let mut names = ids::Names::default();
    let mut buf = Buf::new(if top.cmdline { ARG_MAX } else { 8192 });
    let mut out = Vec::with_capacity(4096);
    let mut memory = vmstat::Memory::default();
    let mut updated = 0;
    // Even a single frame reports changes during a 200 ms sampling interval.
    top.tasks(&mut old, None, true, &mut buf, &mut names);
    vmstat::wait(sys::Timespec { sec: 0, nsec: 200_000_000 });
    for i in 0..top.count {
        if i != 0 { vmstat::wait(top.delay); }
        let mut now = top.cpus().unwrap_or_else(|| die(1, &[b"cannot read /proc/stat"]));
        now.rows = core::mem::take(&mut old.rows);
        top.tasks(&mut now, Some(&old), i + 1 < top.count, &mut buf, &mut names);
        let sec = sys::now(0).sec;
        if i == 0 || sec - updated >= 3 {
            memory = vmstat::Memory::read().unwrap_or_else(|| die(1, &[b"cannot read /proc/meminfo"]));
            updated = sec;
        }
        out.clear();
        top.frame(&mut out, &now, &old, &memory, &mut names);
        vmstat::write(&out);
        now.rows.clear();
        old = now;
    }
    0
}
