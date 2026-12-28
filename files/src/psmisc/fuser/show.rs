use super::*;

fn spaces(buf: &mut Vec<u8>, n: usize) { buf.resize(buf.len() + n, b' '); }
fn send(buf: &mut Vec<u8>) {
    if !buf.is_empty() { let _ = sys::write_all(2, buf); buf.clear(); }
}

fn comm(buf: &mut Vec<u8>, s: &[u8]) {
    for &c in s {
        match c {
            32..=126 => buf.push(c),
            _ => {
                if c >= 128 { buf.extend(b"\\37777777"); } else { buf.push(b'\\'); }
                buf.extend([b'0' + (if c >= 128 { 4 } else { 0 } | c >> 6), b'0' + (c >> 3 & 7), b'0' + (c & 7)]);
            }
        }
    }
}

pub(super) fn report(search: &Search, f: &Flags) -> i32 {
    let mut names = ids::Names::default();
    let mut buf = vec![];
    let (mut header, mut status) = (f.verbose, 1);
    for t in &search.targets {
        if t.skip || t.hits.is_empty() && !f.all { continue; }
        if f.silent { return 0; }
        if header {
            buf.extend(b"                     USER        PID ACCESS COMMAND\n");
            header = false;
        }
        buf.extend(&t.label);
        buf.push(b':');
        let mut col = t.label.len() + 1;
        for h in &t.hits {
            status = 0;
            let owner = &search.owners[h.owner];
            let user = if f.verbose || f.user { names.name(false, owner.uid) } else { None };
            if f.verbose {
                if col > 20 { buf.push(b'\n'); col = 0; }
                spaces(&mut buf, 21 - col);
                let user = user.unwrap_or(b"(unknown)");
                buf.extend(user);
                spaces(&mut buf, 9 - user.len().min(8));
            } else { spaces(&mut buf, 20usize.saturating_sub(col)); }
            send(&mut buf);
            if owner.pid == 0 { cli::write(b"kernel"); }
            else {
                let mut bytes = [0; 20];
                let pid = digits(owner.pid as u64, &mut bytes);
                let n = 6usize.saturating_sub(pid.len());
                let mut field = [b' '; 12];
                field[n..n + pid.len()].copy_from_slice(pid);
                cli::write(&field[..n + pid.len()]);
            }
            let a = h.access;
            if a == MOUNT { buf.extend(b" mount "); }
            else if a == SWAP { buf.extend(b" swap  "); }
            else {
                if f.verbose {
                    buf.push(b' ');
                    buf.push(if a & WRITE != 0 { b'F' } else if a & FILE != 0 { b'f' } else { b'.' });
                }
                for (flag, ch) in [(ROOT, b'r'), (CWD, b'c'), (EXE, b'e'), (MAP, b'm')] {
                    if a & flag != 0 && !(flag == MAP && a & EXE != 0) { buf.push(ch); }
                    else if f.verbose { buf.push(b'.'); }
                }
                if f.verbose { buf.push(b' '); }
            }
            if f.user {
                if let Some(user) = user { buf.push(b'('); buf.extend(user); buf.push(b')'); }
                else { buf.extend(b" (unknown) "); }
            }
            if f.verbose {
                comm(&mut buf, &owner.comm);
                buf.push(b'\n');
                col = 0;
            } else { col = 20; }
        }
        if !f.verbose || t.hits.is_empty() { buf.push(b'\n'); }
    }
    send(&mut buf);
    status
}
