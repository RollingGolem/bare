use super::*;
use mountinfo::File;

const ACTIONS: &[Arg] = &[b"mount", b"umount", b"move", b"remount"];

pub(super) fn actions(s: Arg) -> Vec<Arg> {
    let mut result = vec![];
    comma_list(s, ACTIONS.len(), |key, rest| {
        let action = ACTIONS.iter().find(|name| name.eq_ignore_ascii_case(key))
            .unwrap_or_else(|| die(1, &[b"unknown action: ", rest]));
        result.push(*action);
    });
    result
}

pub(super) fn run(f: &Flags, path: &[u8], initial: Vec<Mount>, cols: Vec<Col>, actions: &[Arg], timeout: i32) -> i32 {
    let fd = unsafe { sys::open(sys::cstr(path).as_ptr(), sys::O_CLOEXEC, 0) };
    if fd < 0 { die(1, &[b"cannot open ", path, b": ", &sys::strerr(sys::errno())]); }
    let mut p = sys::Pollfd { fd, events: 2, revents: 0 };
    let mut read = || {
        if p.revents & 16 != 0 { return None; }
        match unsafe { sys::poll(&mut p, 1, timeout) } {
            0 => return None,
            n if n < 0 => die(1, &[b"poll() failed: ", &sys::strerr(sys::errno())]),
            _ => (),
        }
        unsafe { sys::lseek(fd, 0, 0); }
        let mut text = vec![];
        sys::read_all(fd, &mut text).ok()?;
        Some([File { path: path.to_vec(), text }])
    };
    let q = Query::new(f, f.source, f.target);
    let alt = (!f.explicit && f.source.is_some() && f.target.is_none()).then(|| Query::new(f, None, f.source));
    let mut output = f.out;
    let mut report = |old: &[Mount], new: &[Mount]| {
        let mut changes = changes(old, new);
        if f.reverse { changes.reverse(); }
        let mut table = Table::new(output, cols.clone());
        for (action, m, before) in changes {
            if !actions.is_empty() && !actions.contains(&action) { continue; }
            if !q.accepts(m) && !alt.as_ref().is_some_and(|a| a.accepts(m)) { continue; }
            m.emit(&mut table, 0, f, action, before);
            if f.first { break; }
        }
        if table.empty() { return false; }
        table.print(b"");
        output.nohead = true;
        f.first
    };
    // Alternate backing buffers so both snapshots can borrow their strings.
    let mut previous = initial;
    let mut backing;
    while let Some(mut data) = read() {
        let current = mountinfo::parse(Input::Kernel, &mut data);
        if report(&previous, &current) { break; }
        drop(previous);
        let Some(data) = read() else { break };
        backing = data;
        previous = mountinfo::parse(Input::Kernel, &mut backing);
        if report(&current, &previous) { break; }
    }
    unsafe { sys::close(fd); }
    0
}

// Pair by source and target, then reconcile a disappearance with a new
// mount of the same source and ID before reporting it as a move.
type Change<'a> = (Arg, &'a Mount<'a>, Option<&'a Mount<'a>>);
fn changes<'a>(old: &'a [Mount<'a>], new: &'a [Mount<'a>]) -> Vec<Change<'a>> {
    let mut out: Vec<Change> = vec![];
    let mut pairs = BTreeMap::new();
    let mut added = BTreeMap::new();
    for (i, m) in old.iter().enumerate() {
        if !m.point.is_empty() && !m.source.is_empty() { pairs.entry((m.source, m.point)).or_insert((i, false)); }
    }
    for m in new {
        if let Some((i, present)) = pairs.get_mut(&(m.source, m.point)) {
            *present = true;
            if m.changed(&old[*i]) { out.push((b"remount", m, Some(&old[*i]))); }
        } else {
            added.insert(m.id as u64, out.len());
            out.push((b"mount", m, None));
        }
    }
    for m in old {
        if pairs.get(&(m.source, m.point)).is_some_and(|&(_, seen)| seen) { continue; }
        if let Some(&i) = added.get(&(m.id as u64)) {
            if out[i].0 == b"mount" && out[i].1.source == m.source {
                out[i] = (b"move", out[i].1, Some(m));
                continue;
            }
        }
        out.push((b"umount", m, Some(m)));
    }
    out
}
