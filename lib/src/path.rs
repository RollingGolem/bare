// Linux path components and symlinks. All paths here are byte strings without a trailing NUL.
use crate::{prelude::*, rt, sys};
use alloc::{borrow::Cow, collections::BTreeSet};

fn trim_start(mut p: &[u8]) -> &[u8] { while p.first() == Some(&b'/') { p = &p[1..]; } p }
fn trim(p: &[u8]) -> &[u8] {
    let mut end = p.len();
    while end > 1 && p[end - 1] == b'/' { end -= 1; }
    &p[..end]
}
pub fn base(p: &[u8]) -> &[u8] {
    match trim(p) { b"/" => b"/", p => crate::cli::base(p) }
}
pub fn dir(p: &[u8]) -> &[u8] {
    let p = trim(p);
    match rt::memrchr(p, b'/') { Some(0) => b"/", Some(k) => trim(&p[..k]), None => b"." }
}

/// A symlink need not have a useful size, particularly under /proc.
pub fn readlink(p: &[u8]) -> Result<Vec<u8>, i32> {
    let name = sys::cstr(p);
    let mut out = Vec::<u8>::with_capacity(128);
    loop {
        let n = unsafe { rt::call(89, name.as_ptr() as usize, out.as_mut_ptr() as usize, out.capacity(), 0, 0, 0) };
        if n < 0 { return Err(-n as i32); }
        if (n as usize) < out.capacity() { unsafe { out.set_len(n as usize); } return Ok(out); }
        out.reserve(out.capacity() * 2);
    }
}

#[derive(PartialEq, Copy, Clone)]
pub enum Require { All, Parents, None }
#[derive(PartialEq, Copy, Clone)]
pub enum Links { Physical, Logical, Keep }

pub fn resolve(p: &[u8], require: Require, links: Links) -> Result<Vec<u8>, i32> {
    if p.is_empty() { return Err(sys::ENOENT); }
    let mut out = if p[0] == b'/' { vec![] } else { sys::cwd().ok_or_else(sys::errno)? };
    walk(&mut out, p, require, links == Links::Physical)?;
    if links == Links::Logical { return resolve(&out, require, Links::Physical); }
    Ok(out)
}

/// Like realpath -m, starting from a known working directory.
pub fn missing(cwd: &[u8], p: &[u8]) -> Vec<u8> {
    let mut out = if p.starts_with(b"/") { vec![] } else { cwd.to_vec() };
    let _ = walk(&mut out, p, Require::None, true);
    out
}

// A trailing slash requires a directory only when the last name exists.
#[derive(Clone, Copy, PartialEq)]
enum End { Name, Slash, More }
fn walk(out: &mut Vec<u8>, input: &[u8], require: Require, follow: bool) -> Result<(), i32> {
    let (mut path, mut at, mut end) = (Cow::Borrowed(input), 0, End::Name);
    let (mut stack, mut active) = (Vec::new(), BTreeSet::new());
    let mut links = 0;
    loop {
        if at == 0 && path.starts_with(b"/") { out.clear(); out.push(b'/'); }
        let p = trim_start(&path[at..]);
        if p.is_empty() {
            let Some((prev, next, tail, key)) = stack.pop() else { return Ok(()); };
            if let Some(key) = key { active.remove(&key); }
            (path, at, end) = (prev, next, tail);
            continue;
        }
        let k = rt::memchr(p, b'/').unwrap_or(p.len());
        let part = &p[..k];
        let slash = k != p.len();
        let p = trim_start(&p[k..]);
        at = path.len() - p.len();
        if part == b"." { continue; }
        if part == b".." { out.truncate(dir(out).len()); continue; }
        let parent = out.len();
        if parent > 1 { out.push(b'/'); }
        out.extend_from_slice(part);
        let after = if !p.is_empty() || end == End::More { End::More } else if slash { End::Slash } else { end };
        let optional = require == Require::None || require == Require::Parents && after != End::More;
        if !follow && p.split(|&b| b == b'/').find(|s| !s.is_empty() && *s != b".").is_some_and(|s| s != b"..") { continue; }
        if follow {
            match readlink(out) {
                Ok(target) => {
                    // GNU starts tracking cycles after 20 expansions. Only unfinished links can form a cycle.
                    links += 1;
                    let key = if links <= 20 { None } else {
                        if !active.insert(out.clone()) {
                            if require == Require::None { continue; }
                            return Err(40);
                        }
                        Some(out.clone())
                    };
                    stack.push((path, at, end, key));
                    (path, at, end) = (Cow::Owned(target), 0, after);
                    out.truncate(parent);
                    continue;
                }
                Err(22) => {
                    if after == End::Name || !p.is_empty() && !p.starts_with(b".") { continue; }
                }
                Err(e) if require == Require::None || e == sys::ENOENT && optional => continue,
                Err(e) => return Err(e),
            }
        }
        if require == Require::None { continue; }
        match sys::do_stat(out, true) {
            Some(s) if after != End::Name && s.mode & sys::S_IFMT != sys::S_IFDIR => return Err(20),
            None if !optional || sys::errno() != sys::ENOENT => return Err(sys::errno()),
            _ => {}
        }
    }
}

/// Both paths are absolute and normalized.
pub fn below(p: &[u8], root: &[u8]) -> bool {
    root == b"/" || p.strip_prefix(root).is_some_and(|s| s.is_empty() || s[0] == b'/')
}
pub fn relative(p: &[u8], from: &[u8]) -> Vec<u8> {
    let (mut p, mut from) = (&p[1..], &from[1..]);
    while !p.is_empty() && !from.is_empty() {
        let (a, b) = (rt::memchr(p, b'/').unwrap_or(p.len()), rt::memchr(from, b'/').unwrap_or(from.len()));
        if p[..a] != from[..b] { break; }
        p = &p[(a + 1).min(p.len())..];
        from = &from[(b + 1).min(from.len())..];
    }
    if from.is_empty() { return if p.is_empty() { b".".to_vec() } else { p.to_vec() }; }
    let mut out = b"../".repeat(rt::count(from, b'/') + 1);
    if p.is_empty() { out.pop(); } else { out.extend_from_slice(p); }
    out
}
