use crate::prelude::*;
use crate::arith::AE;
use crate::vars::Sym;
use core::cell::{OnceCell, RefCell};
use alloc::rc::Rc;

pub type B = Vec<u8>;
pub type Bytes = Box<[u8]>;

pub const W_GLOB: u8 = 1; // unquoted glob characters in the literal text
pub const W_BRACE: u8 = 2; // may brace-expand
pub const W_PURE: u8 = 4; // expanding has no side effects and cannot fail
pub const W_ASSIGN: u8 = 8; // looks like name=value

/// `at` is the word's offset in the parser's text, the frame of the spans of `$(...)` parts inside it.
#[derive(Clone, Debug)]
pub struct Word { pub at: u32, pub raw: Bytes, pub parts: Box<[Part]>, pub fl: u8 }

impl Word {
    /// Source text. Words that are one plain literal don't store it twice.
    pub fn text(&self) -> &[u8] {
        match &self.parts[..] { [Part::Lit(l)] if self.raw.is_empty() => l, _ => &self.raw }
    }
}

#[derive(Clone, Debug)]
pub enum Part {
    Lit(Bytes),
    Quoted(Bytes),
    DQ(Box<[Part]>),
    Var(Sym),
    Special(u8), // ? # $ ! - * @ and 0-9
    Param(Rc<Param>),
    Cmd(Rc<CmdSub>),
    Arith(Rc<Arith>),
    ProcSub(Rc<(bool, Cmd)>), // true: >( )
    FunSub(Rc<(bool, Cmd)>),  // true: ${| }
    Tilde(Bytes),
}

#[derive(Debug)]
pub struct CmdSub { pub body: OnceCell<Cmd>, pub backtick: Option<Bytes>, pub line: u32, pub span: (u32, u32) }

/// Arithmetic text, compiled on first use. Expansions become holes in the compiled form.
#[derive(Clone, Debug)]
pub struct Arith { pub raw: Bytes, pub code: OnceCell<Rc<ACode>> }
#[derive(Debug)]
pub struct ACode { pub parts: Box<[Part]>, pub ae: Option<AE>, pub holed: Vec<Sym>, pub maps: Vec<Sym> }
impl Arith {
    pub fn new(raw: &[u8]) -> Arith { Arith { raw: raw.into(), code: OnceCell::new() } }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PName { Var(Sym), Pos(u32), Special(u8) }

#[derive(Clone, Debug)]
pub enum Sub { At, Star, Idx(Subscript) }
#[derive(Clone, Debug)]
pub struct Subscript { pub arith: Arith, pub key: OnceCell<Word> }
impl Subscript {
    pub fn new(raw: &[u8]) -> Subscript { Subscript { arith: Arith::new(raw), key: OnceCell::new() } }
}

#[derive(Debug)]
pub struct Param { pub name: PName, pub sub: Option<Sub>, pub indirect: bool, pub op: Op, pub raw: Bytes, pub pat: OnceCell<Rc<crate::pattern::Pat>> }

#[derive(Debug)]
pub enum Op {
    None,
    Len,
    Keys,           // ${!a[@]}
    Prefix(Bytes),  // ${!pre*}
    Default(u8, bool, Word), // - = ? +, colon
    Trim(bool, bool, Word),  // suffix, longest
    Repl(u8, Word, Option<Word>), // 0 first, / all, # prefix, % suffix
    Substr(Arith, Option<Arith>),
    Case(bool, bool, Option<Word>), // upper, all (toggle handled as Toggle)
    Toggle(bool, Option<Word>),
    Transform(u8),
    Bad,
}

#[derive(Clone, Debug)]
pub struct Assign { pub name: Sym, pub sub: Option<Subscript>, pub append: bool, pub val: AVal }
#[derive(Clone, Debug)]
pub enum AVal { Word(Word), Array(Vec<Elem>) }
#[derive(Clone, Debug)]
pub struct Elem { pub key: Option<Subscript>, pub append: bool, pub val: Word }

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ROp { In, Out, Append, Clobber, RW, DupIn, DupOut, AndOut, AndAppend, Here, HereStrip, HereStr }
#[derive(Clone, Debug)]
pub enum RFd { Def, Num(i32), Var(Assignee) }
pub type Assignee = Rc<(Sym, Option<Subscript>)>;
#[derive(Clone, Debug)]
pub struct Redir { pub fd: RFd, pub op: ROp, pub word: Word, pub here: Option<Rc<HereDoc>> }
#[derive(Debug)]
pub struct HereDoc { pub delim: B, pub quoted: bool, pub raw: RefCell<B>, pub body: OnceCell<Word> }

/// Traps and jobs can outlive the parser or function that supplied the command.
pub type Cmd = Rc<Command>;
#[derive(Clone, Debug)]
pub struct Command { pub kind: K, pub redirs: Vec<Redir>, pub line: u32 }

#[derive(Clone, Debug)]
pub struct Simple { pub assigns: Vec<Assign>, pub words: Vec<Arg> }
#[derive(Clone, Debug)]
pub enum Arg { W(Word), A(Box<Assign>, Bytes) }

#[derive(Clone, Debug)]
pub enum K {
    Simple(Simple),
    Subshell(Cmd),
    Group(Cmd),
    If(Box<(Vec<(Cmd, Cmd)>, Option<Cmd>)>),
    While(bool, Box<(Cmd, Cmd)>), // true: until
    For(Box<(Sym, Option<Vec<Word>>, Cmd, bool)>), // true: select
    ForArith(Box<([Arith; 3], Cmd)>),
    Case(Box<(Word, Vec<CaseItem>)>),
    Func(Rc<FuncDef>),
    Arith(Box<Arith>),
    Cond(Box<Cond>),
    Coproc(Rc<(B, Cmd)>),
    Pipe(Vec<Cmd>),
    Not(Cmd),
    Time(bool, Cmd),
    And(Box<(Cmd, Cmd)>),
    Or(Box<(Cmd, Cmd)>),
    Seq(Vec<Cmd>),
    Bg(Cmd),
    Nop,
}
#[derive(Clone, Debug)]
pub struct CaseItem { pub pats: Vec<Word>, pub body: Cmd, pub term: u8 } // 0 ;;  1 ;&  2 ;;&
#[derive(Debug)]
pub struct FuncDef { pub name: Rc<B>, pub body: Cmd }

#[derive(Clone, Debug)]
pub enum Cond {
    Or(Box<Cond>, Box<Cond>),
    And(Box<Cond>, Box<Cond>),
    Not(Box<Cond>),
    Group(Box<Cond>),
    Un(u8, Word),
    Bin(COp, Word, Word),
    Str(Word),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum COp { Eq, EqEq, Ne, Match, Lt, Gt, NumEq, NumNe, NumLt, NumLe, NumGt, NumGe, Nt, Ot, Ef }
