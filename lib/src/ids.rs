// User and group records. Read each file once, index it only for lookups by number.
use crate::{prelude::*, sys};
use core::ops::Range;

const PASSWD: &[u8] = b"/etc/passwd";
const GROUP: &[u8] = b"/etc/group";
#[derive(Default)]
pub struct Names { pub numeric: bool, users: File, groups: File }
#[derive(Default)]
struct File { data: Option<Vec<u8>>, index: Option<Vec<(u32, usize, usize)>>, digits: Vec<u8>, last: Option<(u32, Range<usize>)> }

pub struct Account<'a> {
    pub name: &'a [u8], pub uid: u32, pub gid: u32, pub gecos: &'a [u8], pub home: &'a [u8], pub shell: &'a [u8],
}
fn number(s: &[u8]) -> Option<u32> { core::str::from_utf8(s).ok()?.parse().ok() }
fn lines(s: &[u8]) -> impl Iterator<Item=&[u8]> {
    s.split(|&c| c == b'\n').filter(|s| !s.is_empty() && s[0] != b'#')
}
fn field(s: &[u8], n: usize) -> Option<&[u8]> { s.split(|&c| c == b':').nth(n) }
fn id(s: &[u8]) -> Option<u32> { number(field(s, 2)?) }
fn by_name<'a>(data: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    lines(data).find(|l| l.starts_with(name) && l.get(name.len()) == Some(&b':') && id(l).is_some())
}
fn account(line: &[u8]) -> Option<Account<'_>> {
    let mut fields = line.split(|&c| c == b':');
    Some(Account { name: fields.next()?, uid: number(fields.nth(1)?)?, gid: number(fields.next()?)?,
        gecos: fields.next()?, home: fields.next()?, shell: fields.next()? })
}
impl File {
    fn load(&mut self, path: &[u8]) -> &[u8] { self.data.get_or_insert_with(|| sys::read_file(path).unwrap_or_default()) }
    fn find(&mut self, path: &[u8], n: u32) -> Option<Range<usize>> {
        if let Some((k, range)) = &self.last { if *k == n && !range.is_empty() { return Some(range.clone()); } }
        if self.index.is_none() {
            let data = self.load(path);
            let mut index: Vec<_> = lines(data).filter_map(|l| {
                let start = l.as_ptr() as usize - data.as_ptr() as usize;
                Some((id(l)?, start, start + field(l, 0)?.len()))
            }).collect();
            index.sort_unstable();
            self.index = Some(index);
        }
        let index = self.index.as_ref()?;
        let &(key, start, end) = index.get(index.partition_point(|e| e.0 < n))?;
        if key != n { return None; }
        self.last = Some((n, start..end));
        Some(start..end)
    }
    fn name(&mut self, path: &[u8], n: u32) -> Option<&[u8]> {
        let r = self.find(path, n)?;
        Some(&self.data.as_deref()?[r])
    }
    fn text(&mut self, path: &[u8], n: u32, numeric: bool) -> &[u8] {
        if !numeric {
            if let Some(r) = self.find(path, n) { return &self.data.as_deref().unwrap()[r]; }
        }
        if !matches!(&self.last, Some((k,r)) if *k == n && r.is_empty()) {
            self.digits = n.to_string().into_bytes();
            self.last = Some((n, 0..0));
        }
        &self.digits
    }
}
impl Names {
    pub fn user(&mut self, id: u32) -> &[u8] { self.users.text(PASSWD, id, self.numeric) }
    pub fn group(&mut self, id: u32) -> &[u8] { self.groups.text(GROUP, id, self.numeric) }
    pub fn name(&mut self, group: bool, id: u32) -> Option<&[u8]> {
        if group { self.groups.name(GROUP, id) } else { self.users.name(PASSWD, id) }
    }
    pub fn named(&mut self, group: bool, id: u32) -> bool { !self.numeric && self.name(group, id).is_some() }
    /// Names take precedence over numbers. A leading '+' forces a numeric lookup.
    pub fn account(&mut self, s: &[u8], allow_id: bool) -> Option<Account<'_>> {
        let data = self.users.load(PASSWD);
        let line = (!allow_id || !s.starts_with(b"+")).then(|| by_name(data, s)).flatten().or_else(|| {
            let n = number(s).filter(|_| allow_id)?;
            lines(data).find(|l| id(l) == Some(n))
        })?;
        account(line)
    }
    pub fn accounts(&mut self) -> impl Iterator<Item = Account<'_>> {
        lines(self.users.load(PASSWD)).filter_map(account)
    }
    pub fn uid(&mut self, uid: u32) -> Option<Account<'_>> {
        account(lines(self.users.load(PASSWD)).find(|l| id(l) == Some(uid))?)
    }
    pub fn memberships(&mut self, name: &[u8], groups: &mut Vec<u32>) {
        for l in lines(self.groups.load(GROUP)) {
            if field(l, 3).is_some_and(|v| v.split(|&c| c == b',').any(|x| x == name)) {
                if let Some(n) = id(l) { if !groups.contains(&n) { groups.push(n); } }
            }
        }
    }
}
pub fn user(name: &[u8]) -> Option<u32> { id(by_name(&sys::read_file(PASSWD).ok()?, name)?) }
pub fn group(name: &[u8]) -> Option<u32> { id(by_name(&sys::read_file(GROUP).ok()?, name)?) }

/// Only resolve files-first configurations with no external account or group merging.
pub fn local(memberships: bool) -> bool {
    if sys::do_stat(b"/var/run/nscd/socket", false).is_some() || sys::errno() != sys::ENOENT { return false; }
    let Ok(conf) = sys::read_file(b"/etc/nsswitch.conf") else { return false };
    if conf.contains(&0) || !conf.ends_with(b"\n") { return false; }
    let mut seen = 0;
    for line in lines(&conf) {
        let mut fields = line.split(|&c| c == b'#').next().unwrap().splitn(2, |&c| c == b':');
        let bit = match fields.next().unwrap().trim_ascii() {
            b"passwd" => 1,
            b"group" => 2,
            b"initgroups" if memberships => 4,
            _ => continue,
        };
        if seen & bit != 0 { return false; }
        seen |= bit;
        let mut services = fields.next().unwrap_or_default().split(|c| c.is_ascii_whitespace()).filter(|s| !s.is_empty());
        if services.next() != Some(b"files") || !matches!(services.next(), None | Some(b"systemd")) || services.next().is_some() { return false; }
    }
    seen & 3 == 3
}
