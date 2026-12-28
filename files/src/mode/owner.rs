use super::{File, Report};
use crate::named;
use bare::{ids::Names, prelude::*, rt, sys::{self, Stat}};

const KEEP: u32 = u32::MAX;
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Pair { uid: u32, gid: u32 }
pub(super) const ANY: Pair = Pair { uid: KEEP, gid: KEEP };
impl From<&Stat> for Pair { fn from(s: &Stat) -> Self { Pair { uid: s.uid, gid: s.gid } } }
impl Pair {
    pub fn matches(self, s: &Stat) -> bool {
        (self.uid == KEEP || self.uid == s.uid) && (self.gid == KEEP || self.gid == s.gid)
    }
    pub fn update(&mut self, other: Pair) {
        if other.uid != KEEP { self.uid = other.uid; }
        if other.gid != KEEP { self.gid = other.gid; }
    }
}

#[derive(Default)]
pub(super) struct Accounts { users: Option<Vec<u8>>, groups: Option<Vec<u8>> }
struct Id<'a> { id: u32, login: u32, name: Option<&'a [u8]> }

// Only a files-first lookup is authoritative here. systemd rejects all-digit names.
fn database(group: bool) -> Option<Vec<u8>> {
    if sys::do_stat(b"/var/run/nscd/socket", false).is_some() || sys::errno() != sys::ENOENT { return None; }
    let conf = sys::read_file(b"/etc/nsswitch.conf").ok()?;
    if conf.contains(&0) || !conf.ends_with(b"\n") { return None; }
    let key: &[u8] = if group { b"group" } else { b"passwd" };
    let mut found = false;
    for line in conf.split(|c| *c == b'\n') {
        let Some(rest) = line.trim_ascii_start().strip_prefix(key) else { continue };
        if rest.first().is_some_and(|&c| c != b':' && !c.is_ascii_whitespace()) { continue; }
        let services = rest.trim_ascii_start().strip_prefix(b":")?.trim_ascii();
        if found || !matches!(services, b"files" | b"files systemd") { return None; }
        found = true;
    }
    if !found { return None; }
    sys::read_file(if group { b"/etc/group" } else { b"/etc/passwd" }).ok().filter(|b| !b.contains(&0))
}
fn number(s: &[u8]) -> Option<u32> {
    if !s.iter().all(u8::is_ascii_digit) { return None; }
    core::str::from_utf8(s).ok()?.parse().ok().filter(|n| *n != KEEP)
}
impl Accounts {
    fn id<'a>(&mut self, name: &'a [u8], group: bool) -> Option<Id<'a>> {
        if name.is_empty() { return Some(Id { id: KEEP, login: KEEP, name: None }); }
        let digits = if let Some(n) = name.strip_prefix(b"+") { n } else {
            let cache = if group { &mut self.groups } else { &mut self.users };
            if cache.is_none() { *cache = Some(database(group)?); }
            for line in cache.as_ref()?.split(|c| *c == b'\n') {
                let mut fields = line.trim_ascii_start().split(|c| *c == b':');
                if fields.next()? != name { continue; }
                if matches!(name[0], b'#' | b'-') { return None; }
                fields.next()?;
                let id = number(fields.next()?)?;
                let login = if group { KEEP } else { number(fields.next()?)? };
                if fields.count() != if group { 1 } else { 3 } { return None; }
                return Some(Id { id, login, name: Some(name) });
            }
            name
        };
        let id = number(digits)?;
        Some(Id { id, login: KEEP, name: None })
    }
    pub fn parse(&mut self, arg: &[u8], group: bool, verbose: bool) -> Option<Owner> {
        let (u, g) = if group { (&b""[..], Some(arg)) }
            else if let Some(k) = sys::find_byte(arg, b':') { (&arg[..k], Some(&arg[k+1..])) }
            else { (arg, None) };
        let user = self.id(u, false)?;
        let mut grp = self.id(g.unwrap_or_default(), true)?;
        let login = g == Some(b"") && user.id != KEEP;
        if login {
            if user.login == KEEP { return None; }
            grp.id = user.login;
        }
        let mut dest = Owner::new(Pair { uid: user.id, gid: grp.id });
        if !verbose { return Some(dest); }
        if login { grp.name = Some(dest.names.group(grp.id)); }
        let mut text = user.name.unwrap_or_default().to_vec();
        if user.id != KEEP && user.name.is_none() && grp.name.is_none() { text = user.id.to_string().into_bytes(); }
        if grp.id != KEEP {
            if !group && (user.id != KEEP || grp.name.is_some()) { text.push(b':'); }
            if let Some(n) = grp.name { text.extend_from_slice(n); }
            else { text.extend(grp.id.to_string().bytes()); }
        }
        dest.text = text;
        Some(dest)
    }
}

#[derive(PartialEq)]
pub(super) enum Outcome { Changed, Retained, Failed }
use Outcome::*;
pub(super) struct Owner { pub ids: Pair, text: Vec<u8>, names: Names, link_display: Pair }
impl Owner {
    fn new(ids: Pair) -> Self { Self { ids, text: vec![], names: Names::default(), link_display: Pair::default() } }
    pub fn reference(s: &Stat, group: bool, verbose: bool) -> Self {
        let mut dest = Self::new(Pair { uid: if group { KEEP } else { s.uid }, gid: s.gid });
        if verbose { dest.text = dest.old(s.into()); }
        dest
    }
    fn old(&mut self, s: Pair) -> Vec<u8> {
        let mut label = vec![];
        if self.ids.uid != KEEP || self.text.starts_with(b":") {
            label.extend_from_slice(self.names.user(s.uid));
            if self.ids.gid != KEEP { label.push(b':'); }
        }
        if self.ids.gid != KEEP { label.extend_from_slice(self.names.group(s.gid)); }
        label
    }
    pub fn target(&mut self, file: File, report: &mut Report) -> Option<Stat> {
        // GNU 9.11's verbose error prints the previous dereference (initially 0:0). Never use it for --from.
        match file.stat() {
            Ok(s) => { self.link_display = (&s).into(); Some(s) }
            Err(e) => {
                report.error(b"cannot dereference ", file.path, e);
                self.describe(report, file.path, Some(self.link_display), Failed);
                None
            }
        }
    }
    pub fn change(&mut self, file: File, old: Option<&Stat>, report: &mut Report) {
        // Even when the IDs match, the kernel can clear set-ID bits and file capabilities.
        let r = unsafe { rt::call(260, file.fd as usize, file.name.as_ptr() as usize, self.ids.uid as usize, self.ids.gid as usize, file.flags, 0) }; // fchownat
        let outcome = if r == -95 && file.flags & super::NOFOLLOW != 0 { return report.skip_link(file.path); }
        else if r < 0 {
            let what: &[u8] = if self.ids.uid == KEEP { b"changing group of " } else { b"changing ownership of " };
            report.error(what, file.path, -r as i32);
            Failed
        } else if old.is_some_and(|s| !self.ids.matches(s)) { Changed } else { Retained };
        self.describe(report, file.path, old.map(Pair::from), outcome);
    }
    pub fn describe(&mut self, report: &mut Report, path: &[u8], old: Option<Pair>, outcome: Outcome) {
        if report.verbose == 0 || !report.all() && outcome != Changed { return; }
        let what: &[u8] = if self.ids.uid == KEEP && self.ids.gid != KEEP && !self.text.starts_with(b":") { b"group of " } else { b"ownership of " };
        let previous = old.map(|s| self.old(s)).unwrap_or_default();
        let name = named(path);
        if outcome != Retained {
            let action: &[u8] = if outcome == Failed { b"failed to change " } else { b"changed " };
            if self.text.is_empty() { report.line(&[action, what, &name]); }
            else if previous.is_empty() { report.line(&[action, what, &name, b" to ", &self.text]); }
            else { report.line(&[action, what, &name, b" from ", &previous, b" to ", &self.text]); }
        } else if previous.is_empty() { report.line(&[what, &name, b" retained"]); }
        else { report.line(&[what, &name, b" retained as ", &previous]); }
    }
}
