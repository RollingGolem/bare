// Users and groups.
use crate::{prelude::*, sys};

/// Names of users and groups, each looked up once. Those without one go by their number, and with `numeric` all do.
#[derive(Default)]
pub struct Names { pub numeric: bool, users: Vec<Id>, groups: Vec<Id> }
struct Id { id: u32, text: Vec<u8>, named: bool }
impl Names {
    fn get(&mut self, group: bool, id: u32) -> &Id {
        let (v, file) = if group { (&mut self.groups, &b"/etc/group"[..]) } else { (&mut self.users, &b"/etc/passwd"[..]) };
        let k = v.iter().position(|u| u.id == id).unwrap_or_else(|| {
            let n = id.to_string().into_bytes();
            let name = if self.numeric { None } else { entry(file, 2, &n, 0) };
            v.push(Id { id, named: name.is_some(), text: name.unwrap_or(n) });
            v.len() - 1
        });
        &v[k]
    }
    pub fn user(&mut self, id: u32) -> &[u8] { &self.get(false, id).text }
    pub fn group(&mut self, id: u32) -> &[u8] { &self.get(true, id).text }
    pub fn named(&mut self, group: bool, id: u32) -> bool { self.get(group, id).named }
}
/// Field `get` of the line whose field `by` is `is`.
fn entry(file: &[u8], by: usize, is: &[u8], get: usize) -> Option<Vec<u8>> {
    let t = sys::read_file(file).ok()?;
    let field = |l: &[u8], k: usize| l.split(|c| *c == b':').nth(k).map(|f| f.to_vec());
    let r = t.split(|c| *c == b'\n').find(|l| field(l, by).map_or(false, |f| f == is)).and_then(|l| field(l, get)); r
}
fn number(file: &[u8], name: &[u8]) -> Option<u32> { core::str::from_utf8(&entry(file, 0, name, 2)?).ok()?.parse().ok() }
pub fn user(name: &[u8]) -> Option<u32> { number(b"/etc/passwd", name) }
pub fn group(name: &[u8]) -> Option<u32> { number(b"/etc/group", name) }
