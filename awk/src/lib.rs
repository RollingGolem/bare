// All decisions to use GNU awk precede BEGIN and opening the first input.
#![no_std]
#![forbid(unsafe_code)]
#[macro_use]
extern crate alloc;
use bare::{cli, prelude::*, regex::Regex};
use input::Sep;
use output::{Format, Spec};
use value::Value;

mod array;
mod input;
mod output;
mod parse;
mod run;
mod value;

type B = &'static [u8];
type Id = usize;
const AWKPATH: B = b".:/usr/share/awk";

macro_rules! vars {
    ($($name:ident),+) => {
        #[allow(clippy::upper_case_acronyms)]
        #[repr(usize)] enum Var { $($name),+ }
        $(const $name: Id = Var::$name as Id;)+
        const BUILTINS: &[B] = &[$(stringify!($name).as_bytes()),+];
    }
}
vars!(NR, FNR, NF, FS, OFS, RS, ORS, OFMT, CONVFMT, SUBSEP, FILENAME, ARGIND,
    ARGC, ARGV, ENVIRON, RT, RLENGTH, RSTART, IGNORECASE, ERRNO);

#[derive(Clone, Copy)]
enum Config { Plain, Fields(Sep), Records(Option<u8>), Output(Spec), Convert(Spec) }
struct Assignment(Id, Value, Config);
enum File { Set(Assignment), Read(B) }

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Set, Add, Sub, Mul, Div, Mod, Pow, Concat,
    Lt, Le, Eq, Ne, Ge, Gt, And, Or,
}
enum Func {
    Int, Sqrt, Log, Strtonum, Length, Index, Substr, Lower, Upper, Type, IsArray,
    Sprintf(Format), Split(Id, Option<Sep>), Match(usize, Option<Id>), Sub(usize, bool), Gensub(usize),
    Strftime, Systime, Flush, User(usize),
}
type E = Box<Expr>;
enum Expr {
    Const(Value), Var(Id), Arg(Id, Option<E>), Field(usize), Indirect(E), Elem(Id, E), In(Id, E), Tuple(Vec<Expr>), Join(Vec<Expr>),
    Regex(usize, bool), Test(E, usize, bool), Not(E), Sign(E, bool), Step(E, f64, bool),
    Binary(Op, E, E), Choose(E, E, E), Assign(Op, E, E, Config), Call(Func, Vec<Expr>), Getline(Option<Id>),
}

#[derive(Clone, Copy, PartialEq)]
enum Flow { Run, Next, NextFile, Break, Continue, Exit, Return }
#[derive(Clone, Copy)]
struct Location { file: B, line: usize }
const INLINE: Location = Location { file: b"cmd. line", line: 1 };
enum Stmt {
    Line(Location, Box<Stmt>), Block(Vec<Stmt>), Eval(Expr), Append(Id, Vec<Expr>),
    Print(Option<Format>, Vec<Expr>), If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    Loop(Option<Expr>, Option<Expr>, Option<Expr>, Box<Stmt>, bool),
    Each(Id, Id, Box<Stmt>), Delete(Id, Option<Expr>), Jump(Flow), Exit(Option<Expr>), Return(Option<Expr>),
}
struct Function { params: core::ops::Range<Id>, body: Stmt }
struct Rule { line: Location, from: Option<Expr>, to: Option<Expr>, active: bool, action: Stmt }
#[derive(Default)]
struct Code { begin: Vec<Stmt>, before: Vec<Stmt>, rules: Vec<Rule>, after: Vec<Stmt>, end: Vec<Stmt> }
struct Program {
    code: Code, functions: Vec<Function>, names: Vec<B>, arrays: Vec<Id>, regex: Vec<Regex>, folded: Vec<Regex>,
    init: Vec<Assignment>, files: Vec<File>, argv: Vec<B>, utf8: bool,
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let Ok(program) = parse::program(args) else { cli::original(args) };
    run::run(program)
}
