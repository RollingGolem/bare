// find and xargs: GNU findutils' options and output.
#![no_std]
#![forbid(unsafe_code)]
#[macro_use]
extern crate alloc;
mod parse;
mod print;
mod tests;
mod walk;
pub mod xargs;

use bare::{cli, prelude::*, quote::{quote, Style}, sys};
pub use parse::main;

fn about() -> i32 { let _ = sys::write_all(1, &[cli::base(cli::name()), concat!(" (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU findutils 4.11\n").as_bytes()].concat()); 0 }

/// A name in messages.
fn named(s: &[u8]) -> Vec<u8> { let mut o = vec![]; quote(s, Style::Locale, &mut o); o }

/// How a number is compared: -N, N or +N.
#[derive(Clone, Copy, PartialEq)]
pub enum Cmp { Less, Same, More }
impl Cmp {
    fn of(s: &[u8]) -> (Cmp, &[u8]) { match s { [b'-', r @ ..] => (Cmp::Less, r), [b'+', r @ ..] => (Cmp::More, r), _ => (Cmp::Same, s) } }
    fn test<T: PartialOrd>(self, a: T, b: T) -> bool { match self { Cmp::Less => a < b, Cmp::Same => a == b, Cmp::More => a > b } }
}
#[derive(Clone, Copy)]
pub enum Field { Ino, Links, Uid, Gid }
/// Access, birth, change of status, change of contents.
#[derive(Clone, Copy, PartialEq)]
pub enum Time { A, B, C, M }
/// An expression. Where output goes is a number of a file, 0 for standard output.
pub enum E {
    True, False, Not(Box<E>), And(Vec<E>), Or(Vec<E>), List(Vec<E>),
    Name(bare::pattern::Pat), Path(bare::pattern::Pat), Link(bare::pattern::Pat), Context(bare::pattern::Pat), Regex(usize),
    /// Bits by the type's number in a folder.
    Type(u16), Xtype(u16),
    Num(Field, Cmp, u64), Size(Cmp, u64, u64),
    /// Nanoseconds since 1970: later than, at most.
    When(Time, Option<i128>, Option<i128>), Used(Cmp, f64),
    /// All, any or exactly these bits; for folders others.
    Perm(u8, u32, u32),
    Empty, Same(u64, u64), NoUser, NoGroup, Access(i32), Fs(&'static [u8]),
    Print(usize, u8), Printf(usize, Vec<print::P>), Ls(usize), Prune, Delete, Quit, Exec(Vec<&'static [u8]>, Exec), Batch(usize),
}
#[derive(Clone, Copy)]
pub struct Exec { /** In the file's folder. */ dir: bool, ask: bool }
impl E {
    fn any(&self, f: &dyn Fn(&E) -> bool) -> bool { f(self) || match self { E::Not(e) => e.any(f), E::And(v) | E::Or(v) | E::List(v) => v.iter().any(|e| e.any(f)), _ => false } }
    /// Does something, so that what stands around it has to stay there.
    fn acts(&self) -> bool { self.any(&|e| matches!(e, E::Print(..) | E::Printf(..) | E::Ls(_) | E::Prune | E::Delete | E::Quit | E::Exec(..) | E::Batch(_))) }
    /// How much work a test is, to do quick ones first.
    fn cost(&self) -> u32 {
        match self {
            E::True | E::False | E::Type(_) => 0, E::Name(_) => 1, E::Path(_) => 2, E::Regex(_) => 4,
            E::Num(..) | E::Size(..) | E::When(..) | E::Used(..) | E::Perm(..) | E::Same(..) => 20,
            E::Link(_) | E::Xtype(_) => 21, E::NoUser | E::NoGroup | E::Access(_) | E::Context(_) | E::Fs(_) => 40, E::Empty => 60,
            E::Not(e) => e.cost(), E::And(v) | E::Or(v) | E::List(v) => v.iter().map(|e| e.cost()).sum(), _ => 100,
        }
    }
}
