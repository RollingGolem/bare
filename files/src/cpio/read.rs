use super::*;
use bare::time;

#[derive(Default)]
struct Plan {
    tree: Option<extract::Plan>, chunks: Vec<(usize, usize)>,
    listing: Vec<u8>, resume: Option<usize>, messages: Vec<u8>, users: ids::Names, now: i64,
}

fn right(out: &mut Vec<u8>, n: u32, width: usize) {
    let mut buf = [0; 20];
    let digits = num::digits(n as u64, &mut buf);
    out.resize(out.len() + width.saturating_sub(digits.len()), b' ');
    out.extend(digits);
}
fn account(out: &mut Vec<u8>, s: &[u8], numeric: bool) {
    let s = if numeric { s } else { &s[..s.len().min(8)] };
    out.extend(s);
    out.resize(out.len() + 8usize.saturating_sub(s.len()) + 1, b' ');
}

impl Plan {
    fn list(&mut self, f: &Flags, h: &Header, name: &[u8], target: &[u8]) {
        let out = &mut self.listing;
        if f.verbose {
            sys::perms(h.mode, true, out);
            out.push(b' ');
            right(out, h.links, 3);
            out.push(b' ');
            account(out, self.users.user(h.uid), f.numeric);
            account(out, self.users.group(h.gid), f.numeric);
            if matches!(h.kind(), 0o020000 | 0o060000) {
                right(out, h.rdev.0, 3);
                out.extend(b", ");
                right(out, h.rdev.1, 3);
            } else { right(out, h.size, 8); }
            let sec = h.mtime as i64;
            let recent = (0..15_778_476).contains(&(self.now - sec));
            time::strftime(if recent { b" %b %e %H:%M " } else { b" %b %e  %Y " }, &time::local(sec), false, out);
        }
        out.extend(name);
        if f.verbose && h.kind() == SYM { out.extend(b" -> "); out.extend(target); }
        out.push(if f.null && !f.verbose { 0 } else { b'\n' });
    }

    fn scan(&mut self, f: &Flags, fmt: Format, input: &mut Input) -> Option<usize> {
        let replay = self.resume.take();
        if replay.is_none() && f.list && f.verbose {
            if !f.numeric && !ids::local(false) { return None; }
            self.users.numeric = f.numeric;
            self.now = sys::now(0).sec;
        }
        let (mut name, mut target) = (Vec::new(), Vec::new());
        let (mut cursor, mut cost) = (replay.unwrap_or(0), 0);
        let length = input.len;
        loop {
            let (h, len) = fmt.read(input.at(cursor, fmt.length()).ok()?)?;
            if !(2..=4096).contains(&len) { return None; }
            let start = cursor + fmt.length();
            let raw = input.at(start, len).ok()?.strip_suffix(&[0])?;
            if raw.contains(&0) { return None; }
            let pos = fmt.align(start + len);
            let size = h.size as usize;
            cursor = fmt.align(pos + size);
            if cursor > length { return None; }
            if raw == b"TRAILER!!!" {
                if size != 0 { return None; }
                let probe = if f.format.is_none() { 512 } else { 0 };
                return input.ready(cursor.max(probe).next_multiple_of(f.block));
            }
            if h.mode > 0xffff || h.links == 0 || f.relative && (raw.starts_with(b"/") || traverses(raw)) { return None; }
            name.clear();
            name.extend(raw);
            target.clear();
            match h.kind() {
                REG => {}
                SYM if (1..4096).contains(&size) => {
                    let link = input.at(pos, size).ok()?;
                    if link.contains(&0) { return None; }
                    target.extend_from_slice(link);
                }
                DIR | FIFO | 0o020000 | 0o060000 | 0o140000 if size == 0 => {}
                _ => return None,
            }
            let selected = f.selected(&name);
            let verify = f.verify && selected && h.kind() != SYM;
            let crc = fmt == Format::Crc && h.kind() == REG && (f.extract() || selected && !f.list);
            if replay.is_none() && (verify || crc) {
                let sum = if fmt == Format::Crc { input.checksum(pos, size)? } else { 0 };
                if sum != h.check {
                    if !f.verify { return None; }
                    self.messages.extend(cli::name());
                    self.messages.extend(b": ");
                    self.messages.extend(&name);
                    self.messages.extend(format!(": checksum error ({sum:#x}, should be {:#x})\n", h.check).as_bytes());
                }
            }
            if f.list {
                if selected && self.resume.is_none() {
                    self.list(f, &h, &name, &target);
                    if self.listing.len() >= BUFFER {
                        if replay.is_some() { self.flush(); } else { self.resume = Some(cursor); }
                    }
                }
            } else if f.verify {
                if selected && h.kind() != SYM { f.progress(&mut self.messages, &name); }
            } else if let Some(tree) = &mut self.tree {
                if selected || h.kind() == REG && h.links > 1 && size > 0 {
                    cost += 192 + name.len() + target.len();
                    tree.add(f, fmt, h, &name, &target, pos, selected)?;
                }
            } else if selected {
                if h.kind() == REG && size != 0 {
                    f.swap_warnings(&mut self.messages, &name, size);
                    self.chunks.push((pos, size));
                }
                f.progress(&mut self.messages, &name);
            }
            if cost + self.chunks.len() * 16 + self.listing.len() + self.messages.len() > MAX_PLAN { return None; }
        }
    }

    fn flush(&mut self) {
        // GNU stdio flushes a full buffer on the next write, after the block count at EOF.
        let n = self.listing.len().saturating_sub(1) / 4096 * 4096;
        let _ = sys::write_all(1, &self.listing[..n]);
        self.listing.copy_within(n.., 0);
        self.listing.truncate(self.listing.len() - n);
    }
    fn output(&mut self, f: &Flags, fmt: Format, input: &mut Input, used: usize) -> Io<()> {
        if f.list {
            // Long listings replay only the uncached suffix after the last header passed validation.
            if self.resume.is_some() {
                self.flush();
                self.scan(f, fmt, input).ok_or(5)?;
            }
            self.flush();
            if unsafe { sys::isatty(1) } != 0 {
                let _ = sys::write_all(1, &self.listing);
                self.listing.clear();
            }
            f.finish(&mut self.messages, used);
            let _ = sys::write_all(1, &self.listing);
        } else {
            for &(pos, size) in &self.chunks { input.copy(1, pos, size, f)?; }
            f.finish(&mut self.messages, used);
        }
        Ok(())
    }
}

pub(super) fn run(f: &Flags, root: Fd) -> Option<i32> {
    let mut input = Input::open(f.archive)?;
    if input.same(2) || (f.stdout || f.list) && input.same(1) { return None; }
    let fmt = Format::detect(input.at(0, 6).ok()?)?;
    if f.format.is_some_and(|want| want != fmt) { return None; }
    let mut plan = Plan::default();
    if f.extract() { plan.tree = Some(extract::Plan::new(root)?); }
    let used = plan.scan(f, fmt, &mut input)?;
    let result = if let Some(mut tree) = plan.tree.take() {
        tree.check(f, 0)?;
        input.consume(used).and_then(|_| tree.run(f, used, &mut |fd, pos, len| input.copy(fd, pos, len, f)))
    } else {
        input.consume(used).and_then(|_| plan.output(f, fmt, &mut input, used))
    };
    Some(match result {
        Ok(()) => 0,
        Err(e) => { cli::say(&[b"write error: ", &sys::strerr(e)]); 2 }
    })
}
