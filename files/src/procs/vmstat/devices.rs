use super::*;

fn left(out: &mut Vec<u8>, w: usize, name: &[u8]) {
    out.extend(name);
    spaces(out, w.saturating_sub(name.len()));
}

fn row(out: &mut Vec<u8>, data: &[u64], widths: &[u8], gap: usize) {
    for (&n, &w) in data.iter().zip(widths) {
        spaces(out, gap);
        right(out, w as usize, decimal(n, &mut [0; 20]));
    }
}

impl Report {
    pub(super) fn devices(&self, out: &mut Vec<u8>) {
        for i in 0..self.count.max(1) {
            if i != 0 { self.sleep(); }
            if self.mode == b'm' { self.slabs(out, i == 0); }
            else { self.disks(out, i == 0); }
            write(out);
            if self.mode == b'D' { break; }
            out.clear();
        }
    }

    fn slabs(&self, out: &mut Vec<u8>, first: bool) {
        const HEADER: &[u8] = b"Cache                       Num  Total   Size  Pages\n";
        let error = |e| die(1, &[b"Unable to create slabinfo structure: ", &sys::strerr(e)]);
        let data = sys::read_file(b"/proc/slabinfo").unwrap_or_else(error);
        if !data.starts_with(b"slabinfo - version: 2.") { error(34); }
        let mut entries = Vec::new();
        for line in data.split(|&b| b == b'\n').skip(1) {
            if line.is_empty() || line[0] == b'#' { continue; }
            let mut w = words(line);
            let name = w.next().unwrap_or_default();
            let fields: [u64; 4] = core::array::from_fn(|_| w.next().and_then(number).unwrap_or(0));
            if w.nth(10).is_none() { error(34); }
            entries.push((name, fields));
        }
        let loc = locale::cur(1);
        if loc.iso {
            entries.sort_by_cached_key(|&(name, _)| { let mut key = vec![]; locale::key(name, loc, &mut key); key });
        } else { entries.sort_unstable_by_key(|&(name, _)| name); }
        if self.height == 0 && first { out.extend(HEADER); }
        if self.count == 0 { return; }
        for (i, (name, fields)) in entries.into_iter().enumerate() {
            if self.repeat(i) { out.extend(HEADER); }
            left(out, 24, &name[..name.len().min(24)]);
            row(out, &fields, &[6; 4], 1);
            out.push(b'\n');
        }
    }

    fn disks(&self, out: &mut Vec<u8>, first: bool) {
        let data = sys::read_file(b"/proc/diskstats").unwrap_or_else(|_| die(1, &[b"Unable to create diskstat structure"]));
        let dir = if self.mode == b'p' { None } else { directory(b"/sys/block") };
        let mut disks = vec![];
        if let Some(dir) = &dir {
            disks.extend(sys::entries(dir).map(|(_, _, name)| &name[..name.len() - 1]));
            disks.sort_unstable();
        }
        let mut totals = [0; 13];
        let widths = if self.wide { [5,9,9,11,11,9,9,11,11,7,7] } else { [5,6,6,7,7,6,6,7,7,6,6] };
        let title: &[u8] = if self.wide { b"disk- -------------------reads------------------- -------------------writes------------------ ------IO-------" }
            else { b"disk- ------------reads------------ ------------writes----------- -----IO------" };
        let header = |out: &mut Vec<u8>| self.header(out, title, &[b"", b"total", b"merged", b"sectors", b"ms", b"total", b"merged", b"sectors", b"ms", b"cur", b"sec"], &widths);
        if self.mode == b'd' && self.height == 0 && first { header(out); }
        let mut stamp = vec![];
        if self.mode == b'd' { self.timestamp(&mut stamp, false); }
        for (i, line) in data.split(|&b| b == b'\n').enumerate() {
            let mut w = words(line);
            let Some(name) = w.nth(2) else { continue };
            if self.mode == b'p' && name != self.partition { continue; }
            if dir.is_some() && disks.binary_search(&name).is_err() { totals[1] += 1; continue; }
            let mut v: [u64; 11] = core::array::from_fn(|_| w.next().and_then(number).unwrap_or_else(|| die(1, &[b"Unable to create diskstat structure"])));
            // procps divides each of the three IO counters before summing.
            for n in &mut v[8..] { *n /= 1000; }
            match self.mode {
                b'p' => {
                    if first {
                        left(out, 10, name);
                        out.extend(b"      reads      read sectors      writes  requested writes\n");
                    }
                    if self.count != 0 {
                        right(out, 21, decimal(v[0], &mut [0; 20]));
                        row(out, &[v[2], v[4], v[6]], &[16, 10, 16], 2);
                        out.push(b'\n');
                    }
                    return;
                }
                b'D' => {
                    totals[0] += 1;
                    for (dst, n) in totals[2..].iter_mut().zip(v) { *dst += n; }
                }
                _ => {
                    if self.count == 0 { return; }
                    if self.repeat(i) { header(out); }
                    left(out, 5, name);
                    row(out, &v, &widths[1..], 1);
                    out.extend(&stamp);
                }
            }
        }
        if self.mode == b'p' { die(1, &[b"Disk/Partition ", self.partition, b" not found"]); }
        if self.mode == b'D' {
            const LABELS: &[Arg] = &[b"disks", b"partitions", b"total reads", b"merged reads", b"read sectors", b"milli reading",
                b"writes", b"merged writes", b"written sectors", b"milli writing", b"inprogress IO", b"milli spent IO", b"milli weighted IO"];
            for (v, label) in totals.into_iter().zip(LABELS) { counter(out, v, 0, label); }
        }
    }
}
