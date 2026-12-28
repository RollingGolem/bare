use super::*;

const ARITH: [&[u8]; 8] = [b"fadd", b"fmul", b"fcom", b"fcomp", b"fsub", b"fsubr", b"fdiv", b"fdivr"];

impl Instruction<'_> {
    pub(super) fn x87(&mut self, op: u8) -> Decoded {
        let m = self.modrm()?;
        let group = m.group() as usize;
        if m.mem() {
            let (name, w, suffix): (&[u8], u8, &[u8]) = match (op, group) {
                (0xd8, _) => (ARITH[group], 4, b"s"), (0xdc, _) => (ARITH[group], 8, b"l"),
                (0xd9 | 0xdd, 0 | 2 | 3) => {
                    let name: &[u8] = match group { 0 => b"fld", 2 => b"fst", _ => b"fstp" };
                    if op == 0xd9 { (name, 4, b"s") } else { (name, 8, b"l") }
                }
                (0xd9, 4) => (b"fldenv", 0, b""), (0xd9, 5) => (b"fldcw", 2, b""),
                (0xd9, 6) => (b"fnstenv", 0, b""), (0xd9, 7) => (b"fnstcw", 2, b""),
                (0xdb | 0xdf, 0..=3) => {
                    let name: &[u8] = match group { 0 => b"fild", 1 => b"fisttp", 2 => b"fist", _ => b"fistp" };
                    if op == 0xdb { (name, 4, b"l") } else { (name, 2, b"s") }
                }
                (0xdb, 5) => (b"fld", 10, b"t"), (0xdb, 7) => (b"fstp", 10, b"t"),
                (0xdd, 1) => (b"fisttp", 8, b"ll"), (0xdd, 7) => (b"fnstsw", 2, b""),
                (0xdf, 5) => (b"fild", 8, b"ll"), (0xdf, 7) => (b"fistp", 8, b"ll"),
                _ => return Err(Unsupported),
            };
            self.set(name, &[Mem(w)]);
            if !self.intel { self.suffix = suffix; }
            return Ok(());
        }
        let st = St(8);
        let other = St(m.rm);
        match (op, group) {
            (0xd8, 2 | 3) => self.set(ARITH[group], &[other]),
            (0xd8, _) => self.set(ARITH[group], &[st, other]),
            (0xdc | 0xde, 0 | 1 | 4..=7) => {
                let swap = self.intel && group >= 4;
                self.set(ARITH[group ^ swap as usize], &[other, st]);
                if op == 0xde { self.suffix = b"p"; }
            }
            (0xd9, 0) => self.set(b"fld", &[other]), (0xd9, 1) => self.set(b"fxch", &[other]),
            (0xd9, _) => self.op = match (m.group() << 3) + m.rm {
                0x10 => b"fnop", 0x20 => b"fchs", 0x21 => b"fabs", 0x24 => b"ftst", 0x25 => b"fxam",
                0x28 => b"fld1", 0x29 => b"fldl2t", 0x2a => b"fldl2e", 0x2b => b"fldpi",
                0x2c => b"fldlg2", 0x2d => b"fldln2", 0x2e => b"fldz", 0x30 => b"f2xm1", 0x31 => b"fyl2x",
                0x32 => b"fptan", 0x33 => b"fpatan", 0x34 => b"fxtract", 0x35 => b"fprem1",
                0x36 => b"fdecstp", 0x37 => b"fincstp", 0x38 => b"fprem", 0x39 => b"fyl2xp1",
                0x3a => b"fsqrt", 0x3b => b"fsincos", 0x3c => b"frndint", 0x3d => b"fscale",
                0x3e => b"fsin", 0x3f => b"fcos", _ => return Err(Unsupported),
            },
            (0xda | 0xdb, 0..=3) => {
                self.set(if op == 0xda { b"fcmov" } else { b"fcmovn" }, &[st, other]);
                self.suffix = [&b"b"[..], b"e", b"be", b"u"][group];
            }
            (0xda, 5) if m.rm == 1 => self.op = b"fucompp",
            (0xdb | 0xdf, 5 | 6) => {
                self.set(if group == 5 { b"fucomi" } else { b"fcomi" }, &[st, other]);
                if op == 0xdf { self.suffix = b"p"; }
            }
            (0xdd, 0) => self.set(b"ffree", &[other]),
            (0xdd, 2..=5) => self.set(match group { 2 => b"fst", 3 => b"fstp", 4 => b"fucom", _ => b"fucomp" }, &[other]),
            (0xde, 3) if m.rm == 1 => self.op = b"fcompp",
            (0xdf, 4) if m.rm == 0 => self.set(b"fnstsw", &[Reg(0, 2)]),
            _ => return Err(Unsupported),
        }
        Ok(())
    }
}
