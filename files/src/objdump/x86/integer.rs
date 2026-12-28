use super::*;

const ALU: [&[u8]; 8] = [b"add", b"or", b"adc", b"sbb", b"and", b"sub", b"xor", b"cmp"];
const SHIFT: [&[u8]; 8] = [b"rol", b"ror", b"rcl", b"rcr", b"shl", b"shr", b"shl", b"sar"];
const BIT: [&[u8]; 4] = [b"bt", b"bts", b"btr", b"btc"];

impl Instruction<'_> {
    fn relative(&mut self, op: &'static [u8], len: u8) -> Decoded {
        let disp = self.signed(len)?;
        if self.rep == 0xf2 { self.prefix = b"bnd"; self.rep = 0; }
        self.set(op, &[Target(disp)]);
        Ok(())
    }

    pub(super) fn integer(&mut self, code: u8) -> Decoded {
        let w = self.size();
        let size = if code & 1 == 0 { 1 } else { w };
        let stack = if self.data16 != 0 { 2 } else { 8 };
        let r = self.reg(code);
        match code {
            0..=0x3d if code & 7 < 6 => {
                let op = ALU[(code >> 3) as usize];
                if code & 4 == 0 {
                    let m = self.modrm()?;
                    self.pair(op, &m, size, code & 2 != 0);
                } else {
                    let imm = self.imm(size.min(4), size)?;
                    self.set(op, &[Reg(0, size), imm]);
                }
            }
            0x1e | 0x1f => self.op = b"(bad)",
            0x50..=0x5f => self.set(if code < 0x58 { b"push" } else { b"pop" }, &[Reg(r, stack)]),
            0x63 if w != 2 => {
                let m = self.modrm()?;
                self.set(if self.intel || w == 4 { b"movsxd" } else { b"movslq" }, &[Reg(m.reg, w), m.operand(4)]);
            }
            0x68 | 0x6a => {
                let imm = self.imm(if code == 0x6a { 1 } else { stack.min(4) }, stack)?;
                self.set(if stack == 2 { b"pushw" } else { b"push" }, &[imm]);
            }
            0x69 | 0x6b => {
                let m = self.modrm()?;
                let imm = self.imm(if code == 0x6b { 1 } else { w.min(4) }, w)?;
                self.set(b"imul", &[Reg(m.reg, w), m.operand(w), imm]);
            }
            0x70..=0x7f => { self.relative(b"j", 1)?; self.suffix = CONDITIONS[(code & 15) as usize]; }
            0x80 | 0x81 | 0x83 | 0xc6 | 0xc7 => {
                if code >= 0xc6 && self.input.get(self.len).ok_or(Short)? & 0x38 != 0 { return Err(Unsupported); }
                let m = self.modrm()?;
                let op = if code < 0xc0 { ALU[m.group() as usize] } else { b"mov" };
                let imm = self.imm(if code == 0x83 { 1 } else { size.min(4) }, size)?;
                self.sized(op, if m.mem() { size } else { 0 }, &[m.operand(size), imm]);
            }
            0x84..=0x8b => {
                let m = self.modrm()?;
                self.pair(match code { 0x84 | 0x85 => b"test", 0x86 | 0x87 => b"xchg", _ => b"mov" }, &m, size, code >= 0x8a);
            }
            0x8d => {
                let m = self.modrm()?;
                if !m.mem() { return Err(Unsupported); }
                self.set(b"lea", &[Reg(m.reg, w), Mem(0)]);
            }
            0x8f => {
                let m = self.modrm()?;
                if m.group() != 0 { return Err(Unsupported); }
                self.set(b"pop", &[m.operand(stack)]);
            }
            0x90 if r == 0 && self.rep == 0xf3 => { self.rep = 0; self.op = b"pause"; }
            0x90 if r == 0 && w != 2 => self.op = b"nop",
            0x90..=0x97 => self.set(b"xchg", &[Reg(r, w), Reg(0, w)]),
            0x98 | 0x99 => self.op = match (code, w, self.intel) {
                (0x98, 2, false) => b"cbtw", (0x98, 4, false) => b"cwtl", (0x98, _, false) => b"cltq",
                (0x98, 2, true) => b"cbw", (0x98, 4, true) => b"cwde", (0x98, _, true) => b"cdqe",
                (_, 2, false) => b"cwtd", (_, 4, false) => b"cltd", (_, _, false) => b"cqto",
                (_, 2, true) => b"cwd", (_, 4, true) => b"cdq", _ => b"cqo",
            },
            0x9b if self.len == 1 && !matches!(self.input.get(self.len), Some(0xd9 | 0xdb | 0xdd | 0xdf)) => self.op = b"fwait",
            0x9c => self.op = if w == 2 { b"pushfw" } else { b"pushf" },
            0x9d => self.op = if w == 2 { b"popfw" } else { b"popf" },
            0x9e => self.op = b"sahf", 0x9f => self.op = b"lahf",
            0xa0..=0xa3 => {
                let disp = self.unsigned(if self.addr32 { 4 } else { 8 })?;
                self.memory = Address { base: NONE, index: NONE, disp: disp as i64, explicit: true, scale: 1, short: false };
                let mut args = [Reg(0, size), Mem(0)];
                if code >= 0xa2 { args.swap(0, 1); }
                self.set(if self.addr32 { b"mov" } else { b"movabs" }, &args);
            }
            0xa8 | 0xa9 => {
                let imm = self.imm(size.min(4), size)?;
                self.set(b"test", &[Reg(0, size), imm]);
            }
            0xa4..=0xaf if self.segment == 0 => {
                let (src, dst, acc) = (StringMem(6, size), StringMem(7, size), Reg(0, size));
                self.prefix = match self.rep {
                    0xf2 => b"repnz", 0xf3 if code & 6 == 6 => b"repz", 0xf3 => b"rep", _ => b"",
                };
                self.rep = 0;
                match code & 0xfe {
                    0xa4 => self.sized(b"movs", size, &[dst, src]),
                    0xa6 => self.sized(b"cmps", size, &[src, dst]),
                    0xaa => self.set(b"stos", &[dst, acc]), 0xac => self.set(b"lods", &[acc, src]),
                    _ => self.set(b"scas", &[acc, dst]),
                }
            }
            0xb0..=0xbf => {
                let size = if code < 0xb8 { 1 } else { w };
                let n = self.unsigned(size)?;
                self.set(if size == 8 { b"movabs" } else { b"mov" }, &[Reg(r, size), Imm(n)]);
            }
            0xc0 | 0xc1 | 0xd0..=0xd3 => {
                let m = self.modrm()?;
                let count = match code { 0xc0 | 0xc1 => Imm(self.byte()? as u64), 0xd0 | 0xd1 => One, _ => Reg(1, 1) };
                self.sized(SHIFT[m.group() as usize], if m.mem() { size } else { 0 }, &[m.operand(size), count]);
            }
            0xc2 | 0xc3 => {
                self.op = if self.data16 > 0 { b"retw" } else { b"ret" };
                self.prefix = match self.rep { 0xf2 => b"bnd", 0xf3 => b"repz", _ => b"" };
                self.rep = 0;
                if code == 0xc2 { let n = self.unsigned(2)?; self.set(self.op, &[Imm(n)]); }
            }
            0xc9 => self.op = b"leave", 0xcc => self.op = b"int3",
            0xcd => { let imm = self.byte()?; self.set(b"int", &[Imm(imm as u64)]); }
            0xe0..=0xe3 => self.relative(match code {
                0xe0 => b"loopne", 0xe1 => b"loope", 0xe2 => b"loop", 0xe3 if !self.addr32 => b"jrcxz",
                _ => return Err(Unsupported),
            }, 1)?,
            0xe4..=0xe7 | 0xec..=0xef if w != 8 => {
                let port = if code < 0xec { Imm(self.byte()? as u64) } else { Port };
                let acc = Reg(0, size);
                if code & 2 == 0 { self.set(b"in", &[acc, port]); } else { self.set(b"out", &[port, acc]); }
            }
            0xe8 | 0xe9 | 0xeb if w != 2 => self.relative(if code == 0xe8 { b"call" } else { b"jmp" }, if code == 0xeb { 1 } else { 4 })?,
            0xf4 => self.op = b"hlt", 0xf5 => self.op = b"cmc",
            0xf6 | 0xf7 => {
                let m = self.modrm()?;
                let a = m.operand(size);
                let suffix = if m.mem() { size } else { 0 };
                if m.group() <= 1 {
                    let imm = self.imm(size.min(4), size)?;
                    self.sized(b"test", suffix, &[a, imm]);
                } else {
                    let op: &[u8] = match m.group() {
                        2 => b"not", 3 => b"neg", 4 => b"mul", 5 => b"imul", 6 => b"div", _ => b"idiv",
                    };
                    self.sized(op, suffix, &[a]);
                }
            }
            0xf8 => self.op = b"clc", 0xf9 => self.op = b"stc", 0xfa => self.op = b"cli",
            0xfb => self.op = b"sti", 0xfc => self.op = b"cld", 0xfd => self.op = b"std",
            0xfe | 0xff => {
                let b = *self.input.get(self.len).ok_or(Short)?;
                let group = b >> 3 & 7;
                if group == 7 || code == 0xfe && group > 1 {
                    if b < 0xc0 { return Err(Unsupported); }
                    self.op = b"(bad)";
                    return Ok(());
                }
                let m = self.modrm()?;
                match m.group() {
                    0 | 1 => self.sized(if m.group() == 0 { b"inc" } else { b"dec" },
                        if m.mem() { size } else { 0 }, &[m.operand(size)]),
                    2 | 4 if code == 0xff && w != 2 => {
                        self.indirect = true;
                        if self.rep == 0xf2 { self.prefix = b"bnd"; self.rep = 0; }
                        self.set(if m.group() == 2 { b"call" } else { b"jmp" }, &[m.operand(8)]);
                    }
                    6 if code == 0xff => self.set(b"push", &[m.operand(stack)]),
                    _ => return Err(Unsupported),
                }
            }
            _ => return Err(Unsupported),
        }
        Ok(())
    }

    pub(super) fn extended(&mut self, code: u8) -> Decoded {
        let w = self.size();
        let cc = CONDITIONS[(code & 15) as usize];
        match code {
            0x05 => self.op = b"syscall", 0x0b => self.op = b"ud2", 0x31 => self.op = b"rdtsc",
            0x01 => self.op = match self.byte()? { 0xf9 => b"rdtscp", 0xd0 => b"xgetbv", _ => return Err(Unsupported) },
            0x18 | 0x0d => {
                let m = self.modrm()?;
                if !m.mem() { return Err(Unsupported); }
                self.set(match (code, m.group()) {
                    (0x18, 0) => b"prefetchnta", (0x18, 1) => b"prefetcht0", (0x18, 2) => b"prefetcht1",
                    (0x18, 3) => b"prefetcht2", (0x0d, 1) => b"prefetchw", _ => return Err(Unsupported),
                }, &[Mem(1)]);
            }
            0x1e if self.rep == 0xf3 => {
                self.rep = 0;
                let b = self.byte()?;
                match b {
                    0xfa => self.op = b"endbr64", 0xfb => self.op = b"endbr32",
                    0xc8..=0xcf => self.set(if w == 8 { b"rdsspq" } else { b"rdsspd" }, &[Reg(self.reg(b), w)]),
                    _ => return Err(Unsupported),
                }
            }
            0x1f => {
                let m = self.modrm()?;
                if m.group() != 0 { return Err(Unsupported); }
                self.sized(b"nop", if m.mem() { w } else { 0 }, &[m.operand(w)]);
            }
            0x40..=0x4f => { let m = self.modrm()?; self.pair(b"cmov", &m, w, true); self.suffix = cc; }
            0x80..=0x8f if w != 2 => { self.relative(b"j", 4)?; self.suffix = cc; }
            0x90..=0x9f => { let m = self.modrm()?; self.set(b"set", &[m.operand(1)]); self.suffix = cc; }
            0xa2 => self.op = b"cpuid",
            0xa3 | 0xab | 0xb3 | 0xbb => {
                let m = self.modrm()?;
                self.pair(BIT[(code >> 3 & 3) as usize], &m, w, false);
            }
            0xa4 | 0xa5 | 0xac | 0xad => {
                let m = self.modrm()?;
                let count = if code & 1 == 0 { Imm(self.byte()? as u64) } else { Reg(1, 1) };
                self.set(if code < 0xac { b"shld" } else { b"shrd" }, &[m.operand(w), Reg(m.reg, w), count]);
            }
            0xae if self.data16 == 0 => {
                let m = self.modrm()?;
                match (m.group(), m.rm) {
                    (5, 0..=15) if self.rep == 0xf3 => {
                        self.rep = 0;
                        self.set(if w == 8 { b"incsspq" } else { b"incsspd" }, &[m.operand(w)]);
                    }
                    (5, 0) => self.op = b"lfence", (6, 0) => self.op = b"mfence", (7, 0) => self.op = b"sfence",
                    (7, NONE) => self.set(b"clflush", &[Mem(1)]),
                    (2, NONE) => self.set(b"ldmxcsr", &[Mem(4)]), (3, NONE) => self.set(b"stmxcsr", &[Mem(4)]),
                    _ => return Err(Unsupported),
                }
            }
            0xaf => { let m = self.modrm()?; self.pair(b"imul", &m, w, true); }
            0xb0 | 0xb1 | 0xc0 | 0xc1 => {
                let m = self.modrm()?;
                self.pair(if code < 0xc0 { b"cmpxchg" } else { b"xadd" }, &m, if code & 1 == 0 { 1 } else { w }, false);
            }
            0xb6 | 0xb7 | 0xbe | 0xbf => {
                let m = self.modrm()?;
                let src = (code & 1)+1;
                let z = code < 0xbe;
                if w <= src { return Err(Unsupported); }
                self.sized(match (self.intel, z, src) {
                    (true, true, _) => b"movzx", (true, false, _) => b"movsx", (_, true, 1) => b"movzb",
                    (_, true, _) => b"movzw", (_, false, 1) => b"movsb", _ => b"movsw",
                }, w, &[Reg(m.reg, w), m.operand(src)]);
            }
            0xba => {
                let m = self.modrm()?;
                if m.group() < 4 { return Err(Unsupported); }
                let imm = self.byte()?;
                self.sized(BIT[(m.group() & 3) as usize], if m.mem() { w } else { 0 }, &[m.operand(w), Imm(imm as u64)]);
            }
            0xb8 | 0xbc | 0xbd => {
                let m = self.modrm()?;
                let op: &[u8] = match (code, self.rep) {
                    (0xb8, 0xf3) => b"popcnt", (0xbc, 0xf3) => b"tzcnt", (0xbd, 0xf3) => b"lzcnt",
                    (0xbc, 0) => b"bsf", (0xbd, 0) => b"bsr", _ => return Err(Unsupported),
                };
                self.rep = 0;
                self.pair(op, &m, w, true);
            }
            0xc7 => {
                let m = self.modrm()?;
                if !m.mem() && matches!(m.group(), 6 | 7) {
                    self.set(if m.group() == 6 { b"rdrand" } else { b"rdseed" }, &[m.operand(w)]);
                } else if m.group() != 1 || !m.mem() { return Err(Unsupported); }
                else if w == 8 { self.set(b"cmpxchg16b", &[Mem(15)]); } else { self.set(b"cmpxchg8b", &[Mem(8)]); }
            }
            0xc8..=0xcf if w != 2 => self.set(b"bswap", &[Reg(self.reg(code), w)]),
            _ => {
                let (map, op) = match code { 0x38 => (2, self.byte()?), 0x3a => (3, self.byte()?), _ => (1, code) };
                self.simd(map, op, 16, 0)?;
            }
        }
        Ok(())
    }
}
