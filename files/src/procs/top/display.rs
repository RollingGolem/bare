use super::*;
use vmstat::right;

// procps passes single-precision values to printf, which rounds ties to even.
fn fixed(out: &mut Vec<u8>, f: f32, tenth: bool) {
    let x = f as f64 * if tenth { 10. } else { 1. };
    let n = x as u64;
    let frac = x - n as f64;
    let n = n.saturating_add(u64::from(frac > 0.5 || frac == 0.5 && n & 1 != 0));
    if tenth { num(out, n / 10); out.extend([b'.', b'0' + (n % 10) as u8]); }
    else { num(out, n); }
}

fn load(out: &mut Vec<u8>) {
    out.extend(b"top -");
    let ns = host::upticks().unwrap_or(0) * (host::SECOND / HZ);
    let _ = host::summary(out, sys::now(0).sec, ns, 0, None);
}

fn task_time(out: &mut Vec<u8>, ticks: u64) {
    let mins = ticks / (60 * HZ);
    let hours = mins / 60;
    let days = hours / 24;
    if mins <= 360 {
        num(out, mins); out.push(b':'); two(out, ticks / HZ % 60);
        out.push(b'.'); two(out, ticks % HZ);
    } else if hours <= 96 {
        num(out, hours); out.push(b','); two(out, mins % 60);
    } else if days <= 14 {
        num(out, days); out.extend(b"d+"); num(out, hours % 24); out.push(b'h');
    } else {
        num(out, days / 7); out.push(b'w');
        if out.len() <= 6 { out.push(b'+'); num(out, days % 7); out.push(b'd'); }
        else if out.len() > 9 { out.clear(); out.push(b'?'); }
    }
}

fn task_mem(out: &mut Vec<u8>, kib: u64, scale: usize, width: usize) {
    for i in scale..5 {
        fixed(out, kib as f32 / (1u64 << (10*i)) as f32, i != 0);
        if i != 0 { out.push(b"kmgtp"[i]); }
        if out.len() <= width { return; }
        out.clear();
    }
    out.push(b'?');
}

fn text(out: &mut Vec<u8>, s: &[u8], width: usize, pad: bool) {
    let (mut i, mut cols) = (0, 0);
    let mut cut = (0, 0);
    while i < s.len() {
        let (c, n) = locale::decode(s, i, true);
        let w = locale::width(c);
        if cols + w > width { break; }
        cols += w;
        i += n;
        if cols < width { cut = (i, cols); }
    }
    if i == s.len() { out.extend(s); }
    else { out.extend(&s[..cut.0]); out.push(b'+'); cols = cut.1 + 1; }
    if pad { spaces(out, width - cols); }
}

fn signed(out: &mut Vec<u8>, n: i32) {
    if n < 0 { out.push(b'-'); }
    num(out, n.unsigned_abs() as u64);
}

impl Top {
    fn cpu(&self, out: &mut Vec<u8>, id: u32, mut v: vmstat::Cpu, cell: &mut Vec<u8>) {
        if self.split {
            out.extend(b"%Cpu");
            let mut buf = [0; 20];
            let digits = decimal(id as u64, &mut buf);
            out.extend(digits);
            spaces(out, 3usize.saturating_sub(digits.len()));
            out.push(b':');
        } else { out.extend(b"%Cpu(s):"); }
        let total: u64 = v[..8].iter().sum();
        if total == 0 { v[3] = 1; }
        let scale = 100. / total.max(1) as f32;
        for (k, label) in [(0,b"us"), (2,b"sy"), (1,b"ni"), (3,b"id"), (4,b"wa"), (5,b"hi"), (6,b"si"), (7,b"st")] {
            if k != 0 { out.push(b','); }
            cell.clear();
            fixed(cell, v[k] as f32 * scale, true);
            right(out, 5, cell);
            out.push(b' ');
            out.extend(label);
        }
        out.push(b' ');
    }

    fn memory(&self, out: &mut Vec<u8>, m: &vmstat::Memory, swap: bool, cell: &mut Vec<u8>) {
        out.push(b"KMGTPE"[self.summary]);
        out.extend(if swap { b"iB Swap:" } else { b"iB Mem :" });
        let vals = if swap { [m.swap, m.unused, m.swapped(), m.available] } else { [m.total, m.free, m.used(), m.buffers + m.cache] };
        for (i, v) in vals.into_iter().enumerate() {
            cell.clear();
            fixed(cell, v as f32 / (1u64 << (self.summary * 10)) as f32, self.summary != 0);
            if cell.len() > 8 { cell.truncate(8); cell.push(b'+'); } else { cell.push(b' '); }
            out.push(b' ');
            right(out, 9, cell);
            let label: &[u8] = match (i, swap) {
                (0, _) => b"total,", (1, _) => b"free,", (2, false) => b"used,", (2, true) => b"used.",
                (_, false) => b"buff/cache     ", (_, true) => b"avail Mem ",
            };
            out.extend(label);
        }
    }

    fn frame_rows(&self, out: &mut Vec<u8>, now: &Sample, old: &Sample, m: &vmstat::Memory, cell: &mut Vec<u8>) -> usize {
        let (mut start, mut lines) = (0, 0);
        let mut end = |out: &mut Vec<u8>| {
            out.truncate(start + self.width);
            out.push(b'\n');
            start = out.len();
            lines += 1;
            lines
        };
        load(out);
        let mut used = end(out);
        if used + 3 < self.height {
            out.extend(if self.threads { &b"Threads:"[..] } else { b"Tasks:" });
            let labels: &[Arg] = &[b" total,", b" running,", b" sleep,", b" d-sleep,", b" stopped,", b" zombie"];
            for (n, &label) in now.counts.into_iter().zip(labels) {
                out.push(b' '); num(out, n); out.extend(label);
            }
            end(out);
            for (i, &(id, ticks)) in now.cpus.iter().enumerate() {
                let prev = old.cpus.get(i).map_or([0; 10], |v| v.1);
                self.cpu(out, id, vmstat::delta(ticks, prev), cell);
                if self.split && i % 2 == 0 && i + 1 < now.cpus.len() { out.extend(b"  "); }
                else {
                    used = end(out);
                    if used + 2 >= self.height { break; }
                }
            }
        }
        if used + 3 < self.height {
            self.memory(out, m, false, cell);
            if self.split { out.extend(b"  "); } else { end(out); }
            self.memory(out, m, true, cell);
            used = end(out);
        }
        self.height.saturating_sub(used + 2)
    }

    pub(super) fn frame(&self, out: &mut Vec<u8>, now: &Sample, old: &Sample, m: &vmstat::Memory, names: &mut ids::Names) {
        let mut cell = Vec::with_capacity(24);
        let limit = self.frame_rows(out, now, old, m, &mut cell);
        out.push(b'\n');
        let labels: &[Arg] = &[b"PID", b"USER", b"PR", b"NI", b"VIRT", b"RES", b"SHR", b"S", b"%CPU", b"%MEM", b"TIME+", b"COMMAND"];
        let widths = &self.widths[..self.columns];
        for (i, &w) in widths.iter().enumerate() {
            if i > 0 { out.push(b' '); }
            if i == 1 { text(out, labels[i], w, true); }
            else if i == 11 { out.extend(labels[i]); }
            else { right(out, w, labels[i]); }
        }
        while out.last() == Some(&b' ') { out.pop(); }
        out.push(b'\n');
        for r in now.rows.iter().take(limit) {
            for (i, &w) in widths.iter().enumerate() {
                if i > 0 { out.push(b' '); }
                cell.clear();
                match i {
                    0 => num(&mut cell, r.tid as u64),
                    1 => { text(out, names.user(r.uid), w, true); continue; }
                    2 if !(-99..=999).contains(&r.priority) => cell.extend(b"rt"),
                    2 => signed(&mut cell, r.priority), 3 => signed(&mut cell, r.nice),
                    4..=6 => task_mem(&mut cell, r.mem[i-4], self.scale, w),
                    7 => cell.push(r.state),
                    8 | 9 => {
                        let f = if i == 8 { r.cpu } else { r.mem[1] as f32 * 100. / m.total as f32 };
                        fixed(&mut cell, f, true);
                        if cell.len() > w { cell.clear(); fixed(&mut cell, f, false); }
                        if cell.len() > w { cell.clear(); cell.push(b'?'); }
                    }
                    10 => task_time(&mut cell, r.ticks),
                    _ => { text(out, &r.command, w, false); continue; }
                }
                if cell.len() > w { cell.truncate(w - 1); cell.push(b'+'); }
                right(out, w, &cell);
            }
            while out.last() == Some(&b' ') { out.pop(); }
            out.push(b'\n');
        }
        out.push(b'\n');
    }
}
