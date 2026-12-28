// Interned names, variable values, and the array types.
use crate::prelude::*;
use crate::ast::B;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sym(pub u32);

struct Interner { names: Vec<&'static [u8]>, table: Vec<u32>, mask: usize }
use bare::thread::Lock;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
static INTERN: Lock<Interner> = Lock::new(Interner { names: Vec::new(), table: Vec::new(), mask: 0 });

macro_rules! syms { ($($n:ident)*) => {
    #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
    enum Pre { $($n),* }
    pub mod s { use super::{Sym, Pre}; $(#[allow(dead_code)] pub const $n: Sym = Sym(Pre::$n as u32);)* }
    static PRE: &[&str] = &[$(stringify!($n)),*];
} }
// Dynamic variables first (value computed on read), then ones with a hook on assignment, then plain ones.
syms! { RANDOM SRANDOM SECONDS LINENO EPOCHSECONDS EPOCHREALTIME BASHPID BASH_SUBSHELL BASH_COMMAND BASH_MONOSECONDS BASH_ARGV0
    FUNCNAME BASH_SOURCE BASH_LINENO PIPESTATUS DIRSTACK GROUPS BASH_ARGC BASH_ARGV BASH_ALIASES BASH_CMDS SHELLOPTS BASHOPTS _DYN_END
    IFS PATH LANG LC_ALL LC_CTYPE LC_COLLATE POSIXLY_CORRECT OPTIND TZ _HOOK_END
    HOME PWD OLDPWD REPLY OPTARG BASH_REMATCH MAPFILE CDPATH PS4 TIMEFORMAT COPROC UNDERSCORE_ BASH_ENV SHLVL PS3 OPTERR GLOBIGNORE TMPDIR BASH_XTRACEFD EXECIGNORE FUNCNEST GLOBSORT }

fn hash(s: &[u8]) -> u32 {
    let mut h = 2166136261u32;
    for &c in s { h = h.wrapping_mul(16777619) ^ c as u32; }
    h
}
fn predefined(n: &'static str) -> &'static [u8] { if n == "UNDERSCORE_" { b"_" } else { n.as_bytes() } }
pub fn intern(s: &[u8]) -> Sym {
    // Single-letter variables and ':' recur in tight loops. IDs never change.
    static SHORT: [AtomicU32; 256] = [const { AtomicU32::new(0) }; 256];
    if let [c] = s {
        let slot = &SHORT[*c as usize];
        let n = slot.load(Relaxed);
        if n != 0 { return Sym(n - 1); }
        let id = lookup(s);
        slot.store(id.0 + 1, Relaxed);
        return id;
    }
    lookup(s)
}
fn lookup(s: &[u8]) -> Sym {
    INTERN.with(|t| {
        if t.names.is_empty() {
            t.table = vec![0; 2048];
            t.mask = 2047;
            for n in PRE { add(t, predefined(n)); }
        }
        let mut i = hash(s) as usize & t.mask;
        while t.table[i] != 0 {
            let id = t.table[i] - 1;
            if t.names[id as usize] == s { return Sym(id); }
            i = (i + 1) & t.mask;
        }
        add(t, Box::leak(s.to_vec().into_boxed_slice()))
    })
}
fn add(t: &mut Interner, s: &'static [u8]) -> Sym {
    if t.names.len() * 2 > t.mask {
        t.mask = t.mask * 2 + 1;
        t.table = vec![0; t.mask + 1];
        for (id, n) in t.names.iter().enumerate() {
            let mut i = hash(n) as usize & t.mask;
            while t.table[i] != 0 { i = (i + 1) & t.mask; }
            t.table[i] = id as u32 + 1;
        }
    }
    let mut i = hash(s) as usize & t.mask;
    while t.table[i] != 0 { i = (i + 1) & t.mask; }
    t.names.push(s);
    t.table[i] = t.names.len() as u32;
    Sym(t.names.len() as u32 - 1)
}
pub fn sym_count() -> usize { INTERN.with(|t| t.names.len()) }
impl Sym {
    pub fn name(self) -> &'static [u8] {
        if let Some(n) = PRE.get(self.0 as usize) { return predefined(n); }
        INTERN.with(|t| t.names[self.0 as usize])
    }
    pub fn is_dynamic(self) -> bool { self.0 < s::_DYN_END.0 }
    pub fn is_hooked(self) -> bool { self.0 < s::_HOOK_END.0 }
}

pub const EXPORT: u16 = 1;
pub const RO: u16 = 2;
pub const INT: u16 = 4;
pub const LOWER: u16 = 8;
pub const UPPER: u16 = 16;
pub const NAMEREF: u16 = 32;
pub const TRACE: u16 = 64;
pub const DYN: u16 = 128; // still has its special dynamic meaning
pub const DECL: u16 = 256; // declared, maybe unset
pub const CAPS: u16 = 512;
pub const BARE: u16 = 1024; // array declared but never assigned

#[derive(Clone, Debug, Default)]
pub enum Val { #[default] Unset, Str(B), Arr(Arr), Map(Box<Map>) }
#[derive(Clone, Debug, Default)]
pub struct Var { pub val: Val, pub at: u16 }

/// Sparse array sorted by index; dense arrays hit position == index directly.
#[derive(Clone, Debug, Default)]
pub struct Arr(pub Vec<(i64, B)>);
impl Arr {
    fn pos(&self, i: i64) -> Result<usize, usize> {
        if let Some(e) = self.0.get(i as usize) { if e.0 == i { return Ok(i as usize); } }
        match self.0.last() { None => return Err(0), Some(l) if l.0 < i => return Err(self.0.len()), _ => {} }
        self.0.binary_search_by_key(&i, |e| e.0)
    }
    pub fn get(&self, i: i64) -> Option<&B> { self.pos(i).ok().map(|p| &self.0[p].1) }
    pub fn slot(&mut self, i: i64) -> &mut B {
        let p = match self.pos(i) { Ok(p) => p, Err(p) => { self.0.insert(p, (i, B::new())); p } };
        &mut self.0[p].1
    }
    pub fn remove(&mut self, i: i64) { if let Ok(p) = self.pos(i) { self.0.remove(p); } }
    pub fn next(&self) -> i64 { self.0.last().map_or(0, |e| e.0 + 1) }
    pub fn from_list(v: Vec<B>) -> Arr { Arr(v.into_iter().enumerate().map(|(i, b)| (i as i64, b)).collect()) }
}

/// String-keyed map that iterates in the same order as bash's hash table.
#[derive(Clone, Debug)]
pub struct Map { heads: Vec<u32>, ents: Vec<Ent>, free: Vec<u32>, len: usize }
#[derive(Clone, Debug)]
struct Ent { key: B, val: B, hash: u32, next: u32 }
impl Map {
    pub fn new() -> Map { Map::sized(1024) }
    pub fn sized(n: usize) -> Map { Map { heads: vec![0; n], ents: Vec::new(), free: Vec::new(), len: 0 } }
    pub fn len(&self) -> usize { self.len }
    fn find(&self, k: &[u8], h: u32) -> Option<usize> {
        let mut i = self.heads[h as usize & (self.heads.len() - 1)];
        while i != 0 {
            let e = &self.ents[i as usize - 1];
            if e.hash == h && e.key == k { return Some(i as usize - 1); }
            i = e.next;
        }
        None
    }
    pub fn get(&self, k: &[u8]) -> Option<&B> { self.find(k, hash(k)).map(|i| &self.ents[i].val) }
    pub fn slot(&mut self, k: &[u8]) -> &mut B {
        let h = hash(k);
        if let Some(i) = self.find(k, h) { return &mut self.ents[i].val; }
        if self.len >= self.heads.len() * 2 { self.grow(); }
        let b = h as usize & (self.heads.len() - 1);
        let e = Ent { key: k.to_vec(), val: B::new(), hash: h, next: self.heads[b] };
        let i = match self.free.pop() { Some(i) => { self.ents[i as usize] = e; i as usize } None => { self.ents.push(e); self.ents.len() - 1 } };
        self.heads[b] = i as u32 + 1;
        self.len += 1;
        &mut self.ents[i].val
    }
    fn grow(&mut self) {
        let old = core::mem::take(&mut self.heads);
        self.heads = vec![0; old.len() * 4];
        for mut i in old {
            while i != 0 {
                let e = &mut self.ents[i as usize - 1];
                let n = e.next;
                let b = e.hash as usize & (self.heads.len() - 1);
                e.next = self.heads[b];
                self.heads[b] = i;
                i = n;
            }
        }
    }
    pub fn remove(&mut self, k: &[u8]) {
        let h = hash(k);
        let Some(t) = self.find(k, h) else { return };
        let b = h as usize & (self.heads.len() - 1);
        let next = self.ents[t].next;
        if self.heads[b] as usize == t + 1 { self.heads[b] = next; } else {
            let mut i = self.heads[b] as usize - 1;
            while self.ents[i].next as usize != t + 1 { i = self.ents[i].next as usize - 1; }
            self.ents[i].next = next;
        }
        self.ents[t].key = B::new();
        self.ents[t].val = B::new();
        self.free.push(t as u32);
        self.len -= 1;
    }
    pub fn iter(&self) -> MapIter<'_> { MapIter { m: self, b: 0, i: 0 } }
}
pub struct MapIter<'a> { m: &'a Map, b: usize, i: u32 }
impl<'a> Iterator for MapIter<'a> {
    type Item = (&'a B, &'a B);
    fn next(&mut self) -> Option<Self::Item> {
        while self.i == 0 {
            if self.b >= self.m.heads.len() { return None; }
            self.i = self.m.heads[self.b];
            self.b += 1;
        }
        let e = &self.m.ents[self.i as usize - 1];
        self.i = e.next;
        Some((&e.key, &e.val))
    }
}
