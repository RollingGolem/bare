use super::*;
use bus::Reader;

struct Unit<'a> {
    id: &'a [u8], kind: &'a [u8], description: &'a [u8], load: &'a [u8], active: &'a [u8],
    sub: &'a [u8], following: &'a [u8], job_id: u32, job: &'a [u8],
}

fn name(s: &[u8]) -> Option<&[u8]> {
    let dot = rt::memrchr(s, b'.')?;
    let kind = &s[dot+1..];
    (dot > 0 && s.len() <= 255 && s[0] != b'@' && unit_type(kind) && s[..dot].iter().all(unit_char)).then_some(kind)
}

fn unit_path(id: &[u8], path: &[u8]) -> Option<()> {
    let mut label = path.strip_prefix(b"/org/freedesktop/systemd1/unit/")?;
    const HEX: &[u8] = b"0123456789abcdef";
    for (i, &b) in id.iter().enumerate() {
        label = if b.is_ascii_alphabetic() || i > 0 && b.is_ascii_digit() {
            label.strip_prefix(&[b])?
        } else {
            label.strip_prefix(&[b'_', HEX[b as usize >> 4], HEX[b as usize & 15]])?
        };
    }
    label.is_empty().then_some(())
}

impl<'a> Unit<'a> {
    fn read(r: &mut Reader<'a>) -> Option<Self> {
        r.align(8)?;
        let id = r.string()?;
        let kind = name(id)?;
        let description = r.string()?;
        let load = r.string()?;
        let active = r.string()?;
        let sub = r.string()?;
        let following = r.string()?;
        unit_path(id, r.string()?)?;
        let job_id = r.word()?;
        let job = r.string()?;
        let job_path = r.string()?;
        if !matches!(load, b"stub"|b"loaded"|b"not-found"|b"bad-setting"|b"error"|b"merged"|b"masked")
            || !matches!(active, b"active"|b"reloading"|b"inactive"|b"failed"|b"activating"|b"deactivating"|b"maintenance"|b"refreshing")
            || !word(sub) || (!following.is_empty() && name(following).is_none())
            || (job_id == 0 && (!job.is_empty() || job_path != b"/"))
            || (job_id > 0 && (!word(job) || job_path.strip_prefix(b"/org/freedesktop/systemd1/job/")? != digits(job_id as u64, &mut [0; 20])))
            || description.len() > 65536 || description.iter().any(u8::is_ascii_control) { return None; }
        Some(Self { id, kind, description, load, active, sub, following, job_id, job })
    }

    fn visible(&self, opt: &Options) -> bool {
        (opt.types.is_empty() || opt.types.contains(&self.kind)) && (opt.all ||
            self.following.is_empty() && (!opt.states.is_empty() || self.job_id > 0 || self.active != b"inactive"))
    }

    fn show(&self, opt: &Options, out: &mut Vec<u8>) {
        if !out.is_empty() { out.push(b'\n'); }
        let mut buf = [0; 20];
        let job = if self.job_id == 0 { b"" } else { digits(self.job_id as u64, &mut buf) };
        for (&key, value) in PROPERTIES.iter().zip([self.id, self.following, self.description, self.load, self.active, self.sub, job]) {
            if !opt.props.contains(&key) { continue; }
            if !opt.value { out.extend(key); out.push(b'='); }
            out.extend(value);
            out.push(b'\n');
        }
    }

    fn circle(&self) -> bool {
        matches!(self.load, b"not-found"|b"bad-setting"|b"error"|b"masked") || !matches!(self.active, b"active"|b"inactive")
    }

    fn fields(&self) -> [&[u8]; 5] { [self.id, self.load, self.active, self.sub, self.job] }
}

pub fn query(opt: &Options, out: &mut Vec<u8>) -> Option<i32> {
    // A lookup on a unit object can load it. Read only the manager's existing units, even for exact names.
    let body = bus::request(opt.user, bus::Query::Units(&opt.states, &opt.names))?;
    let mut r = Reader::new(&body);
    let len = r.word()? as usize;
    r.align(8)?;
    if len != r.left() { return None; }
    let mut units = Vec::new();
    while r.left() > 0 {
        let u = Unit::read(&mut r)?;
        if opt.selection != Selection::Names && !u.visible(opt) { continue; }
        if units.len() >= 32768 { return None; }
        units.push(u);
    }
    if opt.selection == Selection::Sorted {
        units.sort_by(|a, b| a.kind.cmp(b.kind).then_with(|| {
            a.id.iter().map(u8::to_ascii_lowercase).cmp(b.id.iter().map(u8::to_ascii_lowercase))
        }));
        if opt.verb == Verb::List {
            table(&units, opt, out)?;
            return Some(0);
        }
    }

    let mut status = if opt.verb == Verb::Show { 0 } else { 4 };
    let mut emit = |u: &Unit| {
        if opt.verb == Verb::Show {
            u.show(opt, out);
        } else {
            if !opt.quiet { out.extend(u.active); out.push(b'\n'); }
            if matches!(u.active, b"active"|b"reloading"|b"refreshing") { status = 0; }
            else if u.load != b"not-found" { status = status.min(3); }
        }
    };
    if opt.selection == Selection::Names {
        // Preserve operand order and repetitions. An unresolved name could be an alias or an unloaded unit.
        if units.len() > opt.names.len() { return None; }
        units.sort_unstable_by_key(|u| u.id);
        if units.windows(2).any(|w| w[0].id == w[1].id) { return None; }
        for id in &opt.names { emit(&units[units.binary_search_by_key(&id.as_slice(), |u| u.id).ok()?]); }
    } else {
        for u in &units { emit(u); }
    }
    Some(status)
}

fn table(rows: &[Unit], opt: &Options, out: &mut Vec<u8>) -> Option<()> {
    let utf8 = utf8()?;
    let circle = if utf8 { "●" } else { "*" };
    let header: [&[u8]; 5] = [b"UNIT", b"LOAD", b"ACTIVE", b"SUB", b"JOB"];
    let mut width = [0; 5];
    let mut bytes = 0;
    for u in rows {
        if u.description.ends_with(b" ") { return None; }
        bytes += u.description.len() + 1 + if opt.plain { 0 } else if utf8 && u.circle() { 4 } else { 2 };
        for (w, field) in width.iter_mut().zip(u.fields()) { *w = (*w).max(field.len()); }
    }
    let jobs = width[4] != 0;
    let cols = if jobs { 5 } else { 4 };
    if opt.legend {
        for (w, label) in width.iter_mut().zip(header) { *w = (*w).max(label.len()); }
    }
    let columns = width[..cols].iter().sum::<usize>() + cols;
    out.reserve_exact(bytes + rows.len() * columns + if opt.legend { columns + 512 } else { 0 });
    let mut line = |marked, values: [&[u8]; 5], description: &[u8]| {
        if !opt.plain {
            out.extend(if marked { circle.as_bytes() } else { b" " });
            out.push(b' ');
        }
        for (i, field) in values[..cols].iter().enumerate() {
            out.extend(*field);
            out.resize(out.len() + width[i] + 1 - field.len(), b' ');
        }
        out.extend(description);
        out.push(b'\n');
    };
    if opt.legend { line(false, header, b"DESCRIPTION"); }
    for u in rows.iter() { line(u.circle(), u.fields(), u.description); }
    if !opt.legend { return Some(()); }
    if !rows.is_empty() {
        let arrow = if utf8 { "→" } else { "->" };
        for (key, text) in [
            ("\nLegend: LOAD   ", "Reflects whether the unit definition was properly loaded."),
            ("        ACTIVE ", "The high-level unit activation state, i.e. generalization of SUB."),
            ("        SUB    ", "The low-level unit activation state, values depend on unit type."),
            ("        JOB    ", "Pending job for the unit."),
        ].into_iter().take(if jobs { 4 } else { 3 }) {
            out.extend(key.as_bytes());
            out.extend(arrow.as_bytes());
            out.push(b' ');
            out.extend(text.as_bytes());
            out.push(b'\n');
        }
    }
    out.push(b'\n');
    out.extend(digits(rows.len() as u64, &mut [0; 20]));
    out.extend(b" loaded units listed.");
    if !opt.all && opt.states.is_empty() { out.extend(b" Pass --all to see loaded but inactive units, too."); }
    out.push(b'\n');
    if opt.all || opt.states.is_empty() || opt.states.contains(&b"inactive".as_slice()) {
        out.extend(b"To show all installed unit files use 'systemctl list-unit-files'.\n");
    }
    Some(())
}
