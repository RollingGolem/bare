// Operands are stored in Intel order. Both syntaxes use the same decoded address and immediates.
use super::*;

mod integer;
mod float;
mod vector;
mod print;

const RIP: u8 = 253;
const ZERO: u8 = 254;
const NONE: u8 = 255;
const SUFFIX: &[u8] = b" bw l   q";
const CONDITIONS: [&[u8]; 16] = [b"o", b"no", b"b", b"ae", b"e", b"ne", b"be", b"a",
    b"s", b"ns", b"p", b"np", b"l", b"ge", b"le", b"g"];

#[derive(Clone, Copy, Default)]
enum Operand {
    #[default] Empty, Port, Reg(u8, u8), Mem(u8), Imm(u64), One, Target(i64), St(u8), Mask(u8), StringMem(u8, u8),
}
use Operand::*;

#[derive(Default)]
struct Address {
    base: u8, index: u8, scale: u8, disp: i64, explicit: bool, short: bool,
}

struct ModRM { reg: u8, rm: u8 }
impl ModRM {
    fn group(&self) -> u8 { self.reg & 7 }
    fn mem(&self) -> bool { self.rm == NONE }
    fn operand(&self, size: u8) -> Operand { self.mixed(size, size) }
    fn mixed(&self, reg: u8, mem: u8) -> Operand {
        if self.mem() { Mem(mem) } else { Reg(self.rm, reg) }
    }
}

#[derive(Default)]
pub(super) struct Instruction<'a> {
    input: &'a [u8], len: usize, intel: bool,
    rex: u8, data16: u8, addr32: bool, segment: u8, rep: u8, lock: bool,
    memory: Address, indirect: bool, prefix: &'static [u8], vector: bool,
    evex: bool, mask: u8, zeroing: bool, high_reg: u8,
    op: &'static [u8], suffix: &'static [u8], args: [Operand; 4], count: usize,
}

enum Failure { Short, Unsupported }
use Failure::*;
type Decoded<T = ()> = Result<T, Failure>;

impl<'a> Instruction<'a> {
    pub fn new(input: &'a [u8], intel: bool) -> Self { Self { input, intel, ..Self::default() } }
    pub fn decode(&mut self) -> Option<usize> {
        match self.read() {
            Ok(()) if self.len <= 15 => Some(self.len),
            Err(Short) if self.input.len() < 15 => {
                // GNU decodes a cut-off instruction one byte at a time.
                let b = self.input[0];
                *self = Self { len: 1, intel: self.intel, ..Self::default() };
                self.op = match b {
                    0x26 => b"es", 0x2e => b"cs", 0x36 => b"ss", 0x3e => b"ds", 0x64 => b"fs", 0x65 => b"gs",
                    0x66 => b"data16", 0x67 => b"addr32", 0xf0 => b"lock", 0xf2 => b"repnz", 0xf3 => b"repz",
                    0x40..=0x4f => { self.rex = b; b"rex" }
                    _ => { self.args[0] = Imm(b as u64); b".byte" }
                };
                Some(1)
            }
            _ => None,
        }
    }

    fn read(&mut self) -> Decoded {
        let op = loop {
            if self.len == 15 { return Err(Unsupported); }
            let b = self.byte()?;
            match b {
                0x40..=0x4f => { self.rex = b; break self.byte()?; }
                0x66 => self.data16 += 1,
                0x67 if !self.addr32 => self.addr32 = true,
                0x26 | 0x2e | 0x36 | 0x3e | 0x64 | 0x65 if self.segment == 0 => self.segment = b,
                0xf0 if !self.lock => self.lock = true,
                0xf2 | 0xf3 if self.rep == 0 => self.rep = b,
                _ => break b,
            }
        };
        match op {
            0x0f => { let code = self.byte()?; self.extended(code)?; }
            0xd8..=0xdf if self.data16 == 0 => self.x87(op)?,
            0x62 | 0xc4 | 0xc5 => self.vex(op)?,
            _ => self.integer(op)?,
        }
        if self.data16 > 1 && !matches!(self.op, b"nop" | b"xchg") && !self.redundant_data16() || self.rep != 0
            || self.lock && !matches!(self.args[0], Mem(_)) { return Err(Unsupported); }
        match self.segment {
            0 => (),
            0x3e if self.indirect => { self.prefix = b"notrack"; self.segment = 0; }
            0x2e if self.op == b"nop" => { self.prefix = b"cs"; self.segment = 0; }
            0x64 | 0x65 if self.memory_used() => (),
            _ => return Err(Unsupported),
        }
        Ok(())
    }
    fn redundant_data16(&self) -> bool {
        self.data16 != 0 && !self.vector && (matches!(self.op, b"cld" | b"std" | b"clc" | b"stc" | b"hlt" | b"int3")
            || self.rex >= 0x48 && matches!(self.op, b"mov" | b"lea" | b"call" | b"add" | b"sub" | b"cmp" | b"and" | b"or" | b"xor" | b"test"))
    }
    fn memory_used(&self) -> bool { self.args.iter().any(|a| matches!(a, Mem(_) | StringMem(_, _))) }
    fn byte(&mut self) -> Decoded<u8> {
        let b = *self.input.get(self.len).ok_or(Short)?;
        self.len += 1;
        Ok(b)
    }
    fn unsigned(&mut self, bytes: u8) -> Decoded<u64> {
        let at = self.len;
        self.len += bytes as usize;
        let b = self.input.get(at..self.len).ok_or(Short)?;
        Ok(match bytes { 1 => b[0] as u64, 2 => half(b, 0) as u64, 4 => word(b, 0) as u64,
            8 => qword(b, 0), _ => return Err(Unsupported) })
    }
    fn signed(&mut self, bytes: u8) -> Decoded<i64> {
        let shift = 64 - 8*bytes;
        Ok(((self.unsigned(bytes)? << shift) as i64) >> shift)
    }
    fn imm(&mut self, bytes: u8, size: u8) -> Decoded<Operand> {
        let mask = u64::MAX >> (64 - size*8);
        Ok(Imm(self.signed(bytes)? as u64 & mask))
    }
    fn size(&self) -> u8 { if self.rex & 8 != 0 { 8 } else if self.data16 != 0 { 2 } else { 4 } }
    fn reg(&self, op: u8) -> u8 { (op & 7) | (self.rex & 1) << 3 }
    fn modrm(&mut self) -> Decoded<ModRM> {
        let b = self.byte()?;
        let reg = (b >> 3 & 7) | (self.rex & 4) << 1 | self.high_reg;
        let mode = b >> 6;
        if mode == 3 {
            let high = if self.evex { (self.rex & 2) << 3 } else { 0 };
            return Ok(ModRM { reg, rm: self.reg(b) | high });
        }
        let mut addr = Address { base: self.reg(b), index: NONE, scale: 1, ..Address::default() };
        if b & 7 == 4 {
            let sib = self.byte()?;
            addr.scale = 1 << (sib >> 6);
            addr.base = if mode == 0 && sib & 7 == 5 { NONE } else { self.reg(sib) };
            let index = (sib >> 3 & 7) | (self.rex & 2) << 2;
            if index != 4 { addr.index = index; }
            else if addr.scale != 1 || addr.base != NONE && addr.base & 7 != 4 { addr.index = ZERO; }
        } else if mode == 0 && b & 7 == 5 { addr.base = RIP; }
        let bytes = if mode == 1 { 1 } else if mode == 2 || addr.base >= RIP { 4 } else { 0 };
        if bytes != 0 { addr.explicit = true; addr.short = bytes == 1; addr.disp = self.signed(bytes)?; }
        self.memory = addr;
        Ok(ModRM { reg, rm: NONE })
    }
    fn set(&mut self, op: &'static [u8], args: &[Operand]) {
        self.op = op;
        self.count = args.len();
        self.args[..args.len()].copy_from_slice(args);
    }
    fn sized(&mut self, op: &'static [u8], size: u8, args: &[Operand]) {
        self.set(op, args);
        if !self.intel && size != 0 { self.suffix = &SUFFIX[size as usize..=size as usize]; }
    }
    fn pair(&mut self, op: &'static [u8], m: &ModRM, size: u8, load: bool) {
        let mut args = [m.operand(size), Reg(m.reg, size)];
        if load { args.swap(0, 1); }
        self.set(op, &args);
    }
}
