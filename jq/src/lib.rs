#![no_std]
#![forbid(unsafe_code)]
#[macro_use]
extern crate alloc;
use alloc::rc::Rc;
use bare::{cli, fs, prelude::*, rt, sys};
use core::fmt::Write;
mod value;
mod print;
mod json;
mod input;
use value::{Object,V};
use print::Print;

enum Stop { Error(V), Done, Halt(i32) }
type Result<T=()> = core::result::Result<T, Stop>;

#[cold]
fn err<T>(msg: impl AsRef<str>) -> Result<T> { Err(Stop::Error(V::s(msg.as_ref()))) }

fn text(mut bytes: &[u8]) -> Rc<str> {
    if let Ok(s) = core::str::from_utf8(bytes) { return Rc::from(s); }
    let mut out = String::with_capacity(bytes.len());
    while let Some(&b) = bytes.first() {
        let width = match b { 0xc2..=0xdf => 2, 0xe0..=0xef => 3, 0xf0..=0xf4 => 4, _ => 1 };
        if bytes.len() < width { out.push(char::REPLACEMENT_CHARACTER); break; }
        let n = 1 + bytes[1..width].iter().take_while(|&&b| b & 0xc0 == 0x80).count();
        out.push_str(core::str::from_utf8(&bytes[..n]).unwrap_or("�"));
        bytes = &bytes[n..];
    }
    out.into()
}
fn message(parts: &[&[u8]]) { let _ = sys::write_all(2,&[&[b"jq: ".as_slice()],parts,&[b"\n"]].concat().concat()); }

struct Context {
    input: input::Input,
    vars: Vec<V>,
}
type Emit<'a> = dyn FnMut(&mut Context,V) -> Result + 'a;

#[derive(Default)]
struct Output {
    print: Print,
    raw: bool,
    nul: bool,
    join: bool,
    seq: bool,
    flush: bool,
    buf: String,
    last: Option<bool>,
}

impl Output {
    fn write(&mut self, v: V) -> Result {
        if let Some(s) = v.string().filter(|_| self.raw && !self.print.ascii) {
            if self.nul && rt::memchr(s.as_bytes(),0).is_some() { return err("Cannot dump a string containing NUL with --raw-output0 option"); }
            self.buf.push_str(s);
        } else if self.raw && self.print.ascii && matches!(v,V::Str(_)) {
            Print { ascii:true, ..Default::default() }.dump(&v,&mut self.buf,0);
        } else {
            if self.seq { self.buf.push('\x1e'); }
            self.print.dump(&v,&mut self.buf,0);
        }
        if self.nul { self.buf.push('\0'); }
        else if !self.join { self.buf.push('\n'); }
        if self.flush || self.buf.len() >= 65536 { print::flush(&mut self.buf); }
        self.last = Some(v.truth());
        Ok(())
    }
}

struct Options {
    input: input::Input,
    output: Output,
    null: bool,
    status: bool,
    from_file: bool,
    filter: &'static [u8],
    named: Object,
    positional: Vec<V>,
    loads: Vec<(usize,bool,&'static [u8])>,
}

#[cold]
fn bad(s: &str) -> ! {
    message(&[s.as_bytes(),b"\nUse jq --help for help with command-line options,\nor see the jq manpage, or online docs at https://jqlang.org"]);
    cli::exit(2)
}

impl Options {
    fn parse(args: &[&'static [u8]]) -> Option<Self> {
        let mut input = input::Input::new();
        let mut out = Output::default();
        out.print.indent = Some(2);
        out.print.stdout = true;
        let tty = sys::isatty(1) != 0;
        out.flush = tty;
        out.print.color = tty && rt::getenv(b"NO_COLOR").is_none_or(|s| s.is_empty());
        let (mut mono,mut null,mut status,mut from_file) = (false,false,false,false);
        let mut named = Object::new();
        let (mut loads,mut positional) = (vec![],vec![]);
        let (mut filter,mut args_mode,mut end) = (None,None,false);
        let mut words = args.iter().skip(1).copied();
        while let Some(arg) = words.next() {
            if end || arg.len() < 2 || arg[0] != b'-' || !(arg[1].is_ascii_alphabetic() || arg[1] == b'-') {
                if filter.is_none() { filter = Some(arg); }
                else if let Some(json) = args_mode {
                    positional.push(if json { json::one(arg).unwrap_or_else(|_| bad("invalid JSON text passed to --jsonargs")) } else { V::Str(text(arg)) });
                } else { input.files.push(arg); }
                continue;
            }
            let flags: &[u8] = match arg {
                b"--" => { end = true; continue; }
                b"--null-input" => b"n", b"--raw-input" => b"R", b"--slurp" => b"s",
                b"--compact-output" => b"c", b"--raw-output" => b"r", b"--join-output" => b"j",
                b"--ascii-output" => b"a", b"--sort-keys" => b"S", b"--color-output" => b"C",
                b"--monochrome-output" => b"M", b"--exit-status" => b"e", b"--version" => b"V", b"--binary" => b"b",
                b"--from-file" => b"f",
                b"--raw-output0" => { out.nul = true; b"r" }
                b"--unbuffered" => { out.flush = true; continue; }
                b"--seq" => { input.json.seq = true; out.seq = true; continue; }
                b"--tab" => { out.print.indent = Some(-1); continue; }
                b"--indent" => {
                    let s = words.next().unwrap_or_else(|| bad("--indent takes one parameter"));
                    let n = core::str::from_utf8(s).ok().and_then(|s| s.parse::<i8>().ok())
                        .filter(|n| (-1..=7).contains(n)).unwrap_or_else(|| bad("--indent takes a number between -1 and 7"));
                    out.print.indent = Some(n); continue;
                }
                b"--stream" | b"--stream-errors" => {
                    input.json.stream = true;
                    input.stream_errors |= arg == b"--stream-errors";
                    continue;
                }
                b"--args" | b"--jsonargs" => { args_mode = Some(arg == b"--jsonargs"); continue; }
                b"--arg" | b"--argjson" | b"--slurpfile" | b"--rawfile" => {
                    let key = text(words.next()?);
                    let val = words.next()?;
                    if named.find(&key).is_some() { continue; }
                    let value = match arg {
                        b"--arg" => V::Str(text(val)),
                        b"--argjson" => json::one(val).unwrap_or_else(|_| bad("invalid JSON text passed to --argjson")),
                        _ => { loads.push((named.items.len(),arg == b"--rawfile",val)); V::Null }
                    };
                    named.put(key,value); continue;
                }
                _ if arg[1] == b'-' => return None,
                _ => &arg[1..],
            };
            for &flag in flags {
                match flag {
                    b'n' => null = true, b'R' => input.raw = true, b's' => input.slurp = true,
                    b'c' => out.print.indent = None, b'r' => out.raw = true, b'j' => { out.raw = true; out.join = true; },
                    b'a' => out.print.ascii = true, b'S' => out.print.sort = true, b'C' => out.print.color = true,
                    b'M' => mono = true, b'e' => status = true, b'b' => (),
                    b'f' => from_file = true,
                    b'V' => { cli::write(b"jq-1.8.2\n"); cli::exit(0); }
                    _ => return None,
                }
            }
        }
        out.print.color &= !mono;
        if rt::getenv(b"JQ_COLORS").is_some() || filter.is_none() && (from_file || sys::isatty(0) != 0) { return None; }
        Some(Self { input, output:out, null, status, from_file, filter:filter.unwrap_or(b"."), named, positional, loads })
    }
    fn compile(&self) -> Option<(Expr,usize)> {
        if !self.from_file { return parse::compile(self.filter,&self.named); }
        // Only inspect a replayable program. A pipe must reach the original untouched.
        let file = match fs::regular(fs::CWD,self.filter,false) {
            Ok(file) => file,
            Err(e) if self.loads.is_empty() => {
                let why = match e {
                    2 | 13 | 20 => sys::strerr(e),
                    _ if sys::is_dir(self.filter) => b"It's a directory".to_vec(),
                    _ => return None,
                };
                message(&[b"Could not open ",self.filter,b": ",&why]);
                cli::exit(2)
            }
            Err(_) => return None,
        };
        let program = fs::Snapshot::read(file.0,1<<20)?;
        if rt::memchr(&program.data,0).is_some() {
            if !self.loads.is_empty() { return None; }
            message(&[b"program file contains NUL bytes"]);
            cli::exit(2)
        }
        parse::compile(&program.data,&self.named)
    }
    fn load(&mut self) -> bool {
        for &(slot,raw,file) in &self.loads {
            let (name,value) = &mut self.named.items[slot];
            let load = || {
                let buf = sys::read_file(file).map_err(|e| format!("Could not open {}: {}",text(file),text(&sys::strerr(e))))?;
                if raw { return Ok(V::Str(text(&buf))); }
                let mut p = json::Json::default();
                let mut data = &buf[..];
                let mut values = vec![];
                while let Some(v) = p.next(&mut data,true)? { values.push(v); }
                Ok::<_,String>(V::array(values))
            };
            match load() {
                Ok(v) => *value = v,
                Err(e) => {
                    message(&[b"Bad JSON in ",if raw { b"--rawfile " } else { b"--slurpfile " },name.as_bytes(),b" ",file,b": ",e.as_bytes()]);
                    return false;
                }
            }
        }
        true
    }
}

fn runtime_error(input: &input::Input, v: V) {
    let place = input.name.map_or_else(|| "<unknown>".to_owned(),|name| format!("{}:{}",text(name),input.line));
    let prefix = if v.string().is_some() { "" } else { " (not a string)" };
    message(&[b"error (at ",place.as_bytes(),b")",prefix.as_bytes(),b": ",v.text().split('\0').next().unwrap().as_bytes()]);
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let Some(mut opt) = Options::parse(args) else { cli::original(args) };
    let Some((expr,slots)) = opt.compile() else { cli::original(args) };
    // From here on, argument files and stdin may have been consumed.
    if !opt.load() { return 2; }
    let mut vars: Vec<V> = opt.named.items.iter().map(|p| p.1.clone()).collect();
    vars.push(V::object([("positional",V::array(opt.positional)), ("named",V::Obj(Rc::new(opt.named)))]));
    vars.resize(slots,V::Null);
    let mut ctx = Context { input: opt.input, vars };
    let mut out = opt.output;
    let mut status = 0;
    loop {
        let v = if opt.null { V::Null } else {
            match ctx.input.next(true) {
                Ok(Some(v)) => v,
                Ok(None) => break,
                Err(e) => { message(&[b"parse error: ",e.as_bytes()]); status = 5; break; }
            }
        };
        status = match expr.eval(&mut ctx,v,&mut |_,x| out.write(x)) {
            Ok(()) | Err(Stop::Done) => 0,
            Err(Stop::Error(e)) => { runtime_error(&ctx.input,e); 5 }
            Err(Stop::Halt(code)) => { print::flush(&mut out.buf); return code; }
        };
        if opt.null || ctx.input.failed { break; }
    }
    print::flush(&mut out.buf);
    if ctx.input.failed { 2 } else if status != 0 || !opt.status { status }
    else { match out.last { Some(true) => 0, Some(false) => 1, None => 4 } }
}

mod parse;
mod eval;
mod builtin;
mod scalar;
mod date;
mod ops;
mod path;
mod format;
mod regex;
use parse::{Expr,Op};
use builtin::Func;
