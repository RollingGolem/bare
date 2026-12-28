use super::*;

fn rex(out: &mut Out, byte: u8) {
    out.put(b"rex");
    if byte != 0x40 {
        out.byte(b'.');
        for (mask, letter) in [(8,b'W'), (4,b'R'), (2,b'X'), (1,b'B')] {
            if byte & mask != 0 { out.byte(letter); }
        }
    }
}

impl Instruction<'_> {
    pub fn print(&self, out: &mut Out, next: u64, mut target: impl FnMut(&mut Out, u64)) {
        let begin = out.buf.len();
        if self.op == b"rex" { rex(out, self.rex); return; }
        if self.op == b".byte" {
            out.put(b".byte ");
            if let Imm(n) = self.args[0] { if n == 0 { out.byte(b'0'); } else { out.number(n); } }
            return;
        }
        for _ in (!self.redundant_data16() as u8)..self.data16 { out.put(b"data16 "); }
        if self.lock { out.put(b"lock "); }
        if self.addr32 && !self.memory_used() { out.put(b"addr32 "); }
        if !self.prefix.is_empty() { out.put(self.prefix); out.byte(b' '); }
        if self.rex >= 0x40 && self.redundant_rex() {
            rex(out, self.rex);
            out.byte(b' ');
        }
        if self.vector { out.byte(b'v'); }
        out.put(self.op); out.put(self.suffix);
        if self.count == 0 { return; }
        let used = out.buf.len()-begin;
        pad(&mut out.buf, 7, used.min(6), b' ');
        if self.indirect && !self.intel { out.byte(b'*'); }
        for i in 0..self.count {
            if i != 0 { out.byte(b','); }
            match self.args[if self.intel { i } else { self.count-1-i }] {
                Empty => (),
                Port => out.put(if self.intel { b"dx" } else { b"(%dx)" }),
                Reg(r, w) => self.register(out, r, w),
                Mem(w) => self.memory(out, w, &self.memory),
                Mask(k) => self.mask_reg(out, k),
                St(i) => {
                    if !self.intel { out.byte(b'%'); }
                    out.put(b"st");
                    if i < 8 { out.put(&[b'(', b'0'+i, b')']); }
                }
                StringMem(base, w) => self.memory(out, w, &Address { base, index: NONE, ..Address::default() }),
                Imm(n) => { if !self.intel { out.byte(b'$'); } out.number(n); }
                One => out.put(if self.intel { b"1" } else { b"$1" }),
                Target(d) => target(out, next.wrapping_add_signed(d)),
            }
            if self.mask != 0 && (if self.intel { i == 0 } else { i+1 == self.count }) {
                out.byte(b'{'); self.mask_reg(out, self.mask); out.byte(b'}');
                if self.zeroing { out.put(b"{z}"); }
            }
        }
        if self.memory.base == RIP {
            let a = next.wrapping_add_signed(self.memory.disp);
            out.put(b"        # ");
            target(out, if self.addr32 { a as u32 as u64 } else { a });
        }
    }

    // GNU prints the whole REX prefix if any of its bits were unused.
    fn redundant_rex(&self) -> bool {
        let args = &self.args[..self.count];
        if self.rex == 0x40 { return !args.iter().any(|a| matches!(a, Reg(4..=7, 1))); }
        if self.rex & 8 != 0 && (self.indirect || matches!(self.op, b"push" | b"pop")
            || !matches!(self.op, b"cltq" | b"cqto" | b"cdqe" | b"cqo" | b"cmpxchg16b")
                && !args.iter().any(|a| matches!(a, Reg(_, 8) | Mem(8) | StringMem(_, 8)))) { return true; }
        if self.rex & 2 != 0 && !matches!(self.memory.index, 8..=15) { return true; }
        if self.rex & 5 == 0 { return false; }
        let high = args.iter().filter(|a| matches!(a, Reg(8..=15, _))).count()
            + matches!(self.memory.base, 8..=15) as usize;
        high < (self.rex & 5).count_ones() as usize
    }

    fn mask_reg(&self, out: &mut Out, k: u8) {
        if !self.intel { out.byte(b'%'); }
        out.put(&[b'k', b'0'+k]);
    }

    fn register(&self, out: &mut Out, r: u8, w: u8) {
        if !self.intel { out.byte(b'%'); }
        if w >= 16 {
            out.put(match w { 16 => b"xmm", 32 => b"ymm", _ => b"zmm" });
            out.decimal(r as usize, 0, b' ');
        } else if matches!(r, RIP | ZERO) {
            out.byte(if w == 4 { b'e' } else { b'r' });
            out.put(if r == RIP { b"ip" } else { b"iz" });
        } else if r >= 8 {
            out.byte(b'r'); out.decimal(r as usize, 0, b' ');
            if w < 8 { out.byte(if w == 4 { b'd' } else { SUFFIX[w as usize] }); }
        } else {
            let at = 2 * r as usize;
            if w == 1 {
                if self.rex != 0 && r >= 4 {
                    out.put(&b"splbplsildil"[(r as usize-4)*3..(r as usize-3)*3]);
                } else { out.put(&b"alcldlblahchdhbh"[at..at+2]); }
            } else {
                if w > 2 { out.byte(if w == 8 { b'r' } else { b'e' }); }
                out.put(&b"axcxdxbxspbpsidi"[at..at+2]);
            }
        }
    }

    fn memory(&self, out: &mut Out, w: u8, a: &Address) {
        if self.intel && w != 0 {
            out.put(match w {
                1 => b"BYTE", 2 => b"WORD", 4 => b"DWORD", 8 => b"QWORD", 10 => b"TBYTE",
                15 => b"OWORD", 16 => b"XMMWORD", 32 => b"YMMWORD", _ => b"ZMMWORD",
            });
            out.put(b" PTR ");
        }
        let absolute = a.base == NONE && a.index == NONE;
        if self.segment != 0 {
            if !self.intel { out.byte(b'%'); }
            out.put(if self.segment == 0x64 { b"fs:" } else { b"gs:" });
        } else if self.intel && absolute { out.put(b"ds:"); }
        if absolute { out.number(if self.addr32 { a.disp as u32 as u64 } else { a.disp as u64 }); return; }
        let size = if self.addr32 { 4 } else { 8 };
        if !self.intel && a.explicit {
            if a.disp < 0 { out.byte(b'-'); }
            out.number(a.disp.unsigned_abs());
        }
        out.byte(if self.intel { b'[' } else { b'(' });
        if a.base != NONE { self.register(out, a.base, size); }
        if a.index != NONE {
            if !self.intel { out.byte(b','); } else if a.base != NONE { out.byte(b'+'); }
            self.register(out, a.index, size);
            out.byte(if self.intel { b'*' } else { b',' }); out.byte(b'0'+a.scale);
        }
        if self.intel && a.explicit {
            if a.disp < 0 && a.base != RIP { out.byte(b'-'); out.number(a.disp.unsigned_abs()); }
            else { out.byte(b'+'); out.number(a.disp as u64); }
        }
        out.byte(if self.intel { b']' } else { b')' });
    }
}
