// Unicode's properties by name, as \p{...} asks for them. The table is made by tools/gen_unicode.py.
use crate::prelude::*;

static TABLE: &[u8] = include_bytes!("unicode.bin");
struct At(usize);
impl At {
    fn num(&mut self) -> u32 { let (mut n, mut s) = (0, 0); loop { let b = TABLE[self.0]; self.0 += 1; n |= ((b & 127) as u32) << s; if b < 128 { return n; } s += 7; } }
    fn text(&mut self) -> &'static [u8] { let n = self.num() as usize; self.0 += n; &TABLE[self.0 - n..self.0] }
}
type Set = Vec<(u32, u32)>;
/// The categories that a group's name stands for, by their short names.
const GROUPS: &[(&str, &str)] = &[("l|letter", "l"), ("m|mark|combiningmark", "m"), ("n|number", "n"), ("p|punctuation|punct", "p"), ("s|symbol", "s"), ("z|separator", "z"), ("c|other", "c")];
/// Characters with a property. Case, spaces, `_` and `-` in names don't count.
pub fn property(name: &[u8]) -> Option<Set> {
    let n: Vec<u8> = name.iter().filter(|c| !b" _-".contains(c)).map(|c| c.to_ascii_lowercase()).collect();
    let (kind, n) = match n.iter().position(|c| matches!(c, b'=' | b':')) { Some(k) => (&n[..k], &n[k + 1..]), None => (&b""[..], &n[..]) };
    if kind.is_empty() { match n { b"any" => return Some(vec![(0, 0x10FFFF)]), b"ascii" => return Some(vec![(0, 127)]), b"assigned" => return property(b"cn").map(|s| invert(&s)), _ => {} } }
    let mut at = At(0);
    // Two tables in which each character has one value, then one for each yes-or-no property.
    for kinds in [&[&b"gc"[..], b"generalcategory", b"category"][..], &[b"sc", b"script", b"scx", b"scriptextensions"]] {
        let names = at.text();
        let end = at.num() as usize + at.0;
        let mut want = [0u64; 4];
        if kind.is_empty() || kinds.contains(&kind) {
            let group = if kinds[0] == b"gc" { GROUPS.iter().find(|g| g.0.as_bytes().split(|c| *c == b'|').any(|x| x == n)).map(|g| g.1.as_bytes()[0]) } else { None };
            for (i, l) in names.split(|c| *c == b'|').enumerate() {
                if l.split(|c| *c == b',').any(|x| x == n || group.map_or(false, |g| x.len() == 2 && x[0] == g) || kinds[0] == b"gc" && matches!(n, b"lc" | b"l&" | b"casedletter") && matches!(x, b"lu" | b"ll" | b"lt")) { want[i / 64] |= 1 << (i % 64); }
            }
        }
        if want == [0; 4] { at.0 = end; continue; }
        let (mut c, mut o) = (0, Set::new());
        while at.0 < end {
            let k = TABLE[at.0] as usize;
            at.0 += 1;
            let len = at.num();
            if want[k / 64] >> (k % 64) & 1 != 0 { match o.last_mut() { Some(l) if l.1 + 1 == c => l.1 = c + len - 1, _ => o.push((c, c + len - 1)) } }
            c += len;
        }
        return Some(o);
    }
    if !kind.is_empty() { return None; }
    for _ in 0..at.num() {
        let hit = at.text().split(|c| *c == b',').any(|x| x == n);
        let end = at.num() as usize + at.0;
        let (mut c, mut o) = (0, Set::new());
        if hit { while at.0 < end { let a = c + at.num(); c = a + at.num(); o.push((a, c)); } return Some(o); }
        at.0 = end;
    }
    None
}
/// Everything else.
pub fn invert(s: &[(u32, u32)]) -> Set {
    let mut v = s.to_vec();
    v.sort_unstable();
    let (mut at, mut o) = (0, vec![]);
    for (a, b) in v { if a > at { o.push((at, a - 1)); } at = at.max(b + 1); }
    if at <= 0x10FFFF { o.push((at, 0x10FFFF)); }
    o
}
