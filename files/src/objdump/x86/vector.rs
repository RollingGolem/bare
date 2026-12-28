use super::*;

const COMPARE: [&[u8]; 32] = [
    b"cmpeq", b"cmplt", b"cmple", b"cmpunord", b"cmpneq", b"cmpnlt", b"cmpnle", b"cmpord",
    b"cmpeq_uq", b"cmpnge", b"cmpngt", b"cmpfalse", b"cmpneq_oq", b"cmpge", b"cmpgt", b"cmptrue",
    b"cmpeq_os", b"cmplt_oq", b"cmple_oq", b"cmpunord_s", b"cmpneq_us", b"cmpnlt_uq", b"cmpnle_uq", b"cmpord_s",
    b"cmpeq_us", b"cmpnge_uq", b"cmpngt_uq", b"cmpfalse_os", b"cmpneq_os", b"cmpge_oq", b"cmpgt_oq", b"cmptrue_us",
];
const FLOAT: [&[u8]; 4] = [b"ps", b"pd", b"ss", b"sd"];

impl Instruction<'_> {
    pub(super) fn vex(&mut self, code: u8) -> Decoded {
        if self.data16 != 0 || self.rex != 0 || self.rep != 0 || self.lock { return Err(Unsupported); }
        let p = self.byte()?;
        let (map, field) = if code == 0xc5 {
            self.rex = !p >> 5 & 4;
            (1, p)
        } else {
            let q = self.byte()?;
            self.rex = (!p >> 5) | (q >> 4 & 8);
            (p & if code == 0x62 { 15 } else { 31 }, q)
        };
        if !matches!(map, 1..=3) { return Err(Unsupported); }
        let mut v = !field >> 3 & 15;
        let mut width = if field & 4 == 0 { 16 } else { 32 };
        let pp = field & 3;
        if code == 0x62 {
            let flags = self.byte()?;
            if field & 4 == 0 || flags & 0x10 != 0 || flags & 0x60 == 0x60 { return Err(Unsupported); }
            self.evex = true;
            self.high_reg = !p & 16;
            self.mask = flags & 7;
            self.zeroing = flags & 128 != 0;
            if self.zeroing && self.mask == 0 { return Err(Unsupported); }
            width = 16 << (flags >> 5 & 3);
            v |= (!flags & 8) << 1;
        }
        let op = self.byte()?;
        if map == 3 && !self.evex && width == 16 && pp == 1 && v == 0 && matches!(op, 0x30..=0x33) {
            let m = self.modrm()?;
            if m.rm > 7 || m.reg > 7 { return Err(Unsupported); }
            let imm = self.byte()?;
            self.suffix = match (op & 1, self.rex & 8) { (0,0) => b"b", (0,_) => b"w", (_,0) => b"d", _ => b"q" };
            self.set(if op < 0x32 { b"kshiftr" } else { b"kshiftl" }, &[Mask(m.reg), Mask(m.rm), Imm(imm as u64)]);
            return Ok(());
        }
        if map == 1 && !self.evex && matches!(op, 0x41..=0x47 | 0x90..=0x93 | 0x98 | 0x99) {
            return self.mask_op(op, v, pp);
        }
        if !self.evex && map == 1 && op == 0x77 && pp == 0 && v == 0 {
            self.op = if width == 32 { b"vzeroall" } else { b"vzeroupper" };
            return Ok(());
        }
        if !self.evex && width == 16 && (map == 2 && (0xf2..=0xf7).contains(&op) || map == 3 && op == 0xf0) {
            let w = if self.rex & 8 == 0 { 4 } else { 8 };
            let m = self.modrm()?;
            let (dst, a, b) = (Reg(m.reg, w), Reg(v, w), m.operand(w));
            match (op, pp) {
                (0xf0, 3) if v == 0 => { let n = self.byte()?; self.set(b"rorx", &[dst, b, Imm(n as u64)]); }
                (0xf2, 0) => self.set(b"andn", &[dst, a, b]),
                (0xf3, 0) => self.set(match m.group() {
                    1 => b"blsr", 2 => b"blsmsk", 3 => b"blsi", _ => return Err(Unsupported),
                }, &[a, b]),
                (0xf5, 0) => self.set(b"bzhi", &[dst, b, a]),
                (0xf5, 2 | 3) => self.set(if pp == 2 { b"pext" } else { b"pdep" }, &[dst, a, b]),
                (0xf6, 3) => self.set(b"mulx", &[dst, a, b]),
                (0xf7, _) => self.set(match pp { 0 => b"bextr", 1 => b"shlx", 2 => b"sarx", _ => b"shrx" }, &[dst, b, a]),
                _ => return Err(Unsupported),
            }
            return Ok(());
        }
        self.vector = true;
        self.data16 = (pp == 1) as u8;
        self.rep = match pp { 2 => 0xf3, 3 => 0xf2, _ => 0 };
        self.simd(map, op, width, v)?;
        if self.evex {
            if self.zeroing && matches!(self.args[0], Mem(_) | Mask(_)) { return Err(Unsupported); }
            for &arg in &self.args {
                match arg {
                    Mem(n) if self.memory.short => self.memory.disp *= i64::from(n),
                    Reg(16.., 0..=8) | Mask(8..) => return Err(Unsupported),
                    _ => (),
                }
            }
        }
        Ok(())
    }

    fn mask_op(&mut self, op: u8, v: u8, pp: u8) -> Decoded {
        if v >= 8 || matches!(op, 0x44 | 0x90..=0x93 | 0x98 | 0x99) && v != 0 { return Err(Unsupported); }
        let m = self.modrm()?;
        let wide = self.rex & 8 != 0;
        let size = match (op, pp, wide) {
            (0x92 | 0x93, 3, true) => 8, (0x92 | 0x93, 3, false) => 4,
            (_, 1, false) => 1, (_, 0, false) => 2, (_, 1, true) => 4, (_, 0, true) => 8,
            _ => return Err(Unsupported),
        };
        self.suffix = match size { 1 => b"b", 2 => b"w", 4 => b"d", _ => b"q" };
        let args = match op {
            0x90 if m.mem() => [Mask(m.reg), Mem(size)],
            0x91 if m.mem() => [Mem(size), Mask(m.reg)],
            0x92 if !m.mem() => [Mask(m.reg), Reg(m.rm, size.max(4))],
            0x93 if !m.mem() => [Reg(m.reg, size.max(4)), Mask(m.rm)],
            _ if m.rm < 8 && m.reg < 8 => [Mask(m.reg), Mask(m.rm)],
            _ => return Err(Unsupported),
        };
        match op {
            0x90..=0x93 => self.set(b"kmov", &args),
            0x98 => self.set(b"kortest", &args), 0x99 => self.set(b"ktest", &args), 0x44 => self.set(b"knot", &args),
            _ => self.set(match op {
                0x41 => b"kand", 0x42 => b"kandn", 0x45 => b"kor", 0x46 => b"kxnor", 0x47 => b"kxor",
                _ => return Err(Unsupported),
            }, &[args[0], Mask(v), args[1]]),
        }
        Ok(())
    }

    pub(super) fn simd(&mut self, map: u8, op: u8, w: u8, v: u8) -> Decoded {
        let pp = match (self.data16, self.rep) {
            (0,0) => 0, (1,0) => 1, (0,0xf3) => 2, (0,0xf2) => 3, _ => return Err(Unsupported),
        };
        self.rep = 0;
        let m = self.modrm()?;
        let scalar = pp >= 2;
        let wide = self.rex & 8 != 0;
        let gpr = if wide { 8 } else { 4 };
        let float = match pp { 2 => 4, 3 => 8, _ => w };
        let mut dst = Reg(m.reg, w);
        let mut src = m.operand(w);
        let mut binary = true;
        let mut store = false;
        let mut immediate = false;
        let name: &[u8] = match (map, op, pp) {
            (1, 0x6f | 0x7f, 1..=3) if self.evex => {
                store = op == 0x7f; binary = false;
                self.suffix = match (pp == 3, wide) { (true, false) => b"8", (true, true) => b"16",
                    (false, false) => b"32", _ => b"64" };
                if pp == 1 { b"movdqa" } else { b"movdqu" }
            }
            (1, 0xdb | 0xdf | 0xeb | 0xef, 1) if self.evex => {
                self.suffix = if wide { b"q" } else { b"d" };
                packed(op)?
            }
            (1, 0xc2, _) => {
                src = m.mixed(w, float); self.suffix = FLOAT[pp];
                if self.evex { dst = Mask(m.reg); }
                let cmp = self.byte()? as usize;
                if cmp > 7 && !self.vector { return Err(Unsupported); }
                COMPARE.get(cmp).ok_or(Unsupported)?
            }
            (1, 0xc4, 1) => { src = m.mixed(4,2); immediate = true; b"pinsrw" }
            (1, 0xc5, 1) if !m.mem() => { dst = Reg(m.reg, 4); binary = false; immediate = true; b"pextrw" }
            (2, 0x14 | 0x15 | 0x44 | 0x55, 1) if self.evex => {
                binary = op < 0x44;
                self.suffix = if wide { b"q" } else { b"d" };
                match op { 0x14 => b"prorv", 0x15 => b"prolv", 0x44 => b"plzcnt", _ => b"popcnt" }
            }
            (2, 0x45..=0x47, 1) if self.vector && (!wide || op != 0x46 || self.evex) => {
                self.suffix = if wide { b"q" } else { b"d" };
                match op { 0x45 => b"psrlv", 0x46 => b"psrav", _ => b"psllv" }
            }
            (2, 0x16 | 0x36, 1) if self.vector && w > 16 && (!wide || self.evex) => {
                match (op, wide) { (0x16,false) => b"permps", (0x16,true) => b"permpd",
                    (_,false) => b"permd", _ => b"permq" }
            }
            (2, 0x26 | 0x27, 1) if self.evex => {
                dst = Mask(m.reg);
                match (op,wide) { (0x26,false) => b"ptestmb", (0x26,true) => b"ptestmw",
                    (_,false) => b"ptestmd", (_,true) => b"ptestmq" }
            }
            (2, 0x40, 1) if self.evex && wide => b"pmullq",
            (2, 0x75 | 0x76 | 0x7d | 0x7e, 1) if self.evex => {
                self.suffix = match (op & 3,wide) { (1,false) => b"b", (1,true) => b"w", (_,false) => b"d", _ => b"q" };
                if op < 0x7d { b"permi2" } else { b"permt2" }
            }
            (2, 0x7a..=0x7c, 1) if self.evex && !m.mem() => {
                binary = false; src = m.operand(gpr);
                match op { 0x7a => b"pbroadcastb", 0x7b => b"pbroadcastw", _ if wide => b"pbroadcastq", _ => b"pbroadcastd" }
            }
            (2, 0x5a, 1) if self.vector && !self.evex && w == 32 && m.mem() => {
                binary = false; src = Mem(16); b"broadcasti128"
            }
            (2, 0xc8..=0xca, 0) if !self.vector => match op { 0xc8 => b"sha1nexte", 0xc9 => b"sha1msg1", _ => b"sha1msg2" },
            (3, 0xcc, 0) if !self.vector => { immediate = true; b"sha1rnds4" }
            (3, 0 | 1, 1) if self.vector && w > 16 && wide => {
                binary = false; immediate = true; if op == 0 { b"permq" } else { b"permpd" }
            }
            (3, 4 | 5, 1) if self.vector => {
                binary = false; immediate = true; if op == 4 { b"permilps" } else { b"permilpd" }
            }
            (3, 0x44, 1) => match self.byte()? {
                0x00 => b"pclmullqlqdq", 0x01 => b"pclmulhqlqdq", 0x10 => b"pclmullqhqdq", 0x11 => b"pclmulhqhqdq",
                _ => return Err(Unsupported),
            }
            (3, 0x1e | 0x1f | 0x3e | 0x3f, 1) if self.evex => {
                dst = Mask(m.reg);
                self.suffix = match (op, wide) {
                    (0x1e, false) => b"ud", (0x1e, true) => b"uq", (0x1f, false) => b"d", (0x1f, true) => b"q",
                    (0x3e, false) => b"ub", (0x3e, true) => b"uw", (_, false) => b"b", _ => b"w",
                };
                match self.byte()? { 0 => b"pcmpeq", 1 => b"pcmplt", 2 => b"pcmple", 4 => b"pcmpneq",
                    5 => b"pcmpnlt", 6 => b"pcmpnle", _ => return Err(Unsupported) }
            }
            (3, 0x25 | 0x71 | 0x73, 1) if self.evex => {
                immediate = true; self.suffix = if wide { b"q" } else { b"d" };
                match op { 0x25 => b"pternlog", 0x71 => b"pshld", _ => b"pshrd" }
            }
            (3, 0x18..=0x1b | 0x38..=0x3b, 1) if self.evex => {
                let half = op & 2 != 0;
                if half && w != 64 || w == 16 { return Err(Unsupported); }
                src = m.operand(if half { 32 } else { 16 }); immediate = true;
                store = op & 1 != 0; binary = !store;
                self.suffix = match (half, wide) { (false,false) => b"32x4", (false,true) => b"64x2",
                    (true,false) => b"32x8", (true,true) => b"64x4" };
                match (op < 0x38, store) { (true,true) => b"extractf", (true,false) => b"insertf",
                    (false,true) => b"extracti", _ => b"inserti" }
            }
            (1, 0x10 | 0x11, _) | (1, 0x28 | 0x29, 0 | 1) => {
                store = op & 1 != 0;
                binary = scalar && !m.mem();
                src = m.mixed(w, float);
                self.suffix = FLOAT[pp];
                if op >= 0x28 { b"mova" } else if scalar { b"mov" } else { b"movu" }
            }
            (1, 0x12 | 0x13 | 0x16 | 0x17, 0 | 1) if w == 16 => {
                store = op & 1 != 0;
                binary = !store;
                src = m.mixed(w, 8);
                if m.mem() {
                    self.suffix = FLOAT[pp];
                    if op < 0x16 { b"movl" } else { b"movh" }
                } else if store || pp != 0 { return Err(Unsupported); }
                else if op < 0x16 { b"movhlps" } else { b"movlhps" }
            }
            (1, 0x12, 3) => { binary = false; src = m.mixed(w, if w == 16 { 8 } else { w }); b"movddup" }
            (1, 0x12 | 0x16, 2) => { binary = false; if op == 0x12 { b"movsldup" } else { b"movshdup" } }
            (1, 0x14 | 0x15, 0 | 1) => { self.suffix = FLOAT[pp]; if op == 0x14 { b"unpckl" } else { b"unpckh" } }
            (1, 0x2a, 2 | 3) => {
                src = m.operand(gpr);
                if m.mem() && !self.intel { self.suffix = &SUFFIX[gpr as usize..=gpr as usize]; }
                if pp == 2 { b"cvtsi2ss" } else { b"cvtsi2sd" }
            }
            (1, 0x2b, 0 | 1) | (1, 0xe7, 1) if m.mem() => {
                binary = false; store = true;
                if op == 0xe7 { b"movntdq" } else if pp == 0 { b"movntps" } else { b"movntpd" }
            }
            (1, 0x2c | 0x2d, 2 | 3) => {
                binary = false; dst = Reg(m.reg, gpr); src = m.mixed(16, float);
                self.suffix = if pp == 2 { b"ss2si" } else { b"sd2si" };
                if op == 0x2c { b"cvtt" } else { b"cvt" }
            }
            (1, 0x2e | 0x2f, 0 | 1) => {
                binary = false; src = m.mixed(w, if pp == 0 { 4 } else { 8 });
                self.suffix = FLOAT[pp+2];
                if op == 0x2e { b"ucomi" } else { b"comi" }
            }
            (1, 0x50, 0 | 1) | (1, 0xd7, 1) if !m.mem() => {
                binary = false; dst = Reg(m.reg, 4);
                if op == 0xd7 { b"pmovmskb" } else if pp == 0 { b"movmskps" } else { b"movmskpd" }
            }
            (1, 0x51..=0x59 | 0x5c..=0x5f, _) => {
                src = m.mixed(w, float);
                self.suffix = FLOAT[pp];
                binary = op > 0x53 || scalar;
                match op {
                    0x51 => b"sqrt", 0x52 if pp & 1 == 0 => b"rsqrt", 0x53 if pp & 1 == 0 => b"rcp",
                    0x54 if !scalar => b"and", 0x55 if !scalar => b"andn", 0x56 if !scalar => b"or",
                    0x57 if !scalar => b"xor", 0x58 => b"add", 0x59 => b"mul",
                    0x5c => b"sub", 0x5d => b"min", 0x5e => b"div", 0x5f => b"max", _ => return Err(Unsupported),
                }
            }
            (1, 0x5a, _) => {
                binary = scalar;
                src = m.mixed(w, float);
                match pp {
                    0 => { src = m.mixed((w/2).max(16), w/2); b"cvtps2pd" }
                    1 => { dst = Reg(m.reg, (w/2).max(16)); b"cvtpd2ps" }
                    2 => b"cvtss2sd", _ => b"cvtsd2ss",
                }
            }
            (1, 0x5b, 0..=2) => { binary = false; match pp { 0 => b"cvtdq2ps", 1 => b"cvtps2dq", _ => b"cvttps2dq" } }
            (1, 0x6e | 0x7e, 1) => {
                store = op == 0x7e; binary = false; src = m.operand(gpr);
                if wide { b"movq" } else { b"movd" }
            }
            (1, 0x7e, 2) | (1, 0xd6, 1) => {
                store = op == 0xd6; binary = false; src = m.mixed(16, 8); b"movq"
            }
            (1, 0x6f | 0x7f, 1 | 2) => {
                store = op == 0x7f; binary = false;
                if pp == 1 { b"movdqa" } else { b"movdqu" }
            }
            (1, 0x70, 1..=3) => {
                binary = false; immediate = true;
                match pp { 1 => b"pshufd", 2 => b"pshufhw", _ => b"pshuflw" }
            }
            (1, 0x71..=0x73, 1) if !m.mem() => {
                let op: &[u8] = match (op, m.group()) {
                    (0x71, 2) => b"psrlw", (0x71, 4) => b"psraw", (0x71, 6) => b"psllw",
                    (0x72, 2) => b"psrld", (0x72, 4) => b"psrad", (0x72, 6) => b"pslld",
                    (0x73, 2) => b"psrlq", (0x73, 3) => b"psrldq", (0x73, 6) => b"psllq", (0x73, 7) => b"pslldq",
                    _ => return Err(Unsupported),
                };
                let n = Imm(self.byte()? as u64);
                let args = [Reg(v, w), src, n];
                self.set(op, &args[(!self.vector) as usize..]);
                return Ok(());
            }
            (1, 0xf0, 3) if m.mem() && !self.evex => { binary = false; src = Mem(0); b"lddqu" }
            (1, 0x7c | 0x7d | 0xd0, 1 | 3) => {
                self.suffix = if pp == 1 { b"pd" } else { b"ps" };
                match op { 0x7c => b"hadd", 0x7d => b"hsub", _ => b"addsub" }
            }
            (1, 0xc6, 0 | 1) => { immediate = true; self.suffix = FLOAT[pp]; b"shuf" }
            (1, 0xe6, 1..=3) => {
                binary = false;
                if pp == 2 { src = m.mixed((w/2).max(16), w/2); b"cvtdq2pd" }
                else { dst = Reg(m.reg, (w/2).max(16)); if pp == 1 { b"cvttpd2dq" } else { b"cvtpd2dq" } }
            }
            (1, _, 1) => {
                if matches!(op, 0xd1..=0xd3 | 0xe1 | 0xe2 | 0xf1..=0xf3) { src = m.operand(16); }
                packed(op)?
            }
            (2, 0x17, 1) => { binary = false; b"ptest" }
            (2, 0x18 | 0x19 | 0x58 | 0x59 | 0x78 | 0x79, 1) if self.vector => {
                binary = false;
                src = m.mixed(16, match op { 0x18 | 0x58 => 4, 0x19 | 0x59 => 8, 0x78 => 1, _ => 2 });
                match op { 0x18 => b"broadcastss", 0x19 => b"broadcastsd", 0x58 => b"pbroadcastd",
                    0x59 => b"pbroadcastq", 0x78 => b"pbroadcastb", _ => b"pbroadcastw" }
            }
            (2, 0x10..=0x15 | 0x20..=0x25 | 0x30..=0x35, 1 | 2)
                if pp == 1 && op >= 0x20 || pp == 2 && self.evex && !wide => {
                binary = false;
                let n = op & 7;
                let bytes = w >> [1,2,3,1,2,1][n as usize];
                src = m.mixed(bytes.max(16), bytes);
                if pp == 2 {
                    store = true;
                    self.suffix = [&b"wb"[..], b"db", b"qb", b"dw", b"qw", b"qd"][n as usize];
                    if op < 0x20 { b"pmovus" } else if op < 0x30 { b"pmovs" } else { b"pmov" }
                } else {
                    self.suffix = [&b"bw"[..], b"bd", b"bq", b"wd", b"wq", b"dq"][n as usize];
                    if op < 0x30 { b"pmovsx" } else { b"pmovzx" }
                }
            }
            (2, 0x96..=0x9f | 0xa6..=0xaf | 0xb6..=0xbf, 1) if self.vector => {
                if op & 1 != 0 && op & 15 != 7 { src = m.mixed(16, gpr); }
                self.suffix = match (op >> 4, op & 1 != 0 && op & 15 != 7, wide) {
                    (9,false,false) => b"132ps", (9,false,true) => b"132pd", (9,true,false) => b"132ss", (9,true,true) => b"132sd",
                    (10,false,false) => b"213ps", (10,false,true) => b"213pd", (10,true,false) => b"213ss", (10,true,true) => b"213sd",
                    (_,false,false) => b"231ps", (_,false,true) => b"231pd", (_,true,false) => b"231ss", (_,true,true) => b"231sd",
                };
                match op & 15 { 6 => b"fmaddsub", 7 => b"fmsubadd", 8 | 9 => b"fmadd", 10 | 11 => b"fmsub",
                    12 | 13 => b"fnmadd", _ => b"fnmsub" }
            }
            (2, _, 1) => {
                if matches!(op, 0x1c..=0x1e) { binary = false; }
                packed38(op)?
            }
            (3, 0x08..=0x0b, 1) => {
                let mode = (op & 3) as usize;
                binary = mode >= 2; immediate = true;
                if binary { src = m.mixed(16, if mode == 2 { 4 } else { 8 }); }
                self.suffix = FLOAT[mode]; if self.evex { b"rndscale" } else { b"round" }
            }
            (3, 0x06 | 0x46, 1) if self.vector && w == 32 => {
                immediate = true; if op == 6 { b"perm2f128" } else { b"perm2i128" }
            }
            (3, 0x18 | 0x19 | 0x38 | 0x39, 1) if self.vector && w == 32 => {
                src = m.operand(16); immediate = true; store = op & 1 != 0; binary = !store;
                match op { 0x18 => b"insertf128", 0x19 => b"extractf128", 0x38 => b"inserti128", _ => b"extracti128" }
            }
            (3, 0x14..=0x17 | 0x20 | 0x22, 1) => {
                immediate = true; store = op < 0x20; binary = !store;
                src = m.mixed(if op & 7 == 2 || op == 0x16 { gpr } else { 4 },
                    match op { 0x14 | 0x20 => 1, 0x15 => 2, 0x17 => 4, _ => gpr });
                match op { 0x14 => b"pextrb", 0x15 => b"pextrw", 0x16 if wide => b"pextrq",
                    0x16 => b"pextrd", 0x17 => b"extractps", 0x20 => b"pinsrb", 0x22 if wide => b"pinsrq", _ => b"pinsrd" }
            }
            (3, 0x0c..=0x0f | 0x40..=0x42, 1) => {
                immediate = true;
                match op { 0x0c => b"blendps", 0x0d => b"blendpd", 0x0e => b"pblendw", 0x0f => b"palignr",
                    0x40 => b"dpps", 0x41 => b"dppd", _ => b"mpsadbw" }
            }
            _ => return Err(Unsupported),
        };
        if self.vector && !self.intel && m.mem() && w < 64 && matches!(name, b"cvtpd2ps" | b"cvtpd2dq" | b"cvttpd2dq") {
            self.suffix = if w == 16 { b"x" } else { b"y" };
        }
        if store { core::mem::swap(&mut src, &mut dst); }
        if !binary && v != 0 { return Err(Unsupported); }
        let mut args = [dst, src, Empty, Empty];
        let mut n = 2;
        if self.vector && binary { args[1] = Reg(v, w); args[2] = src; n += 1; }
        if immediate { args[n] = Imm(self.byte()? as u64); n += 1; }
        self.set(name, &args[..n]);
        Ok(())
    }
}

fn packed(op: u8) -> Decoded<&'static [u8]> {
    Ok(match op {
        0x60 => b"punpcklbw", 0x61 => b"punpcklwd", 0x62 => b"punpckldq", 0x63 => b"packsswb",
        0x64 => b"pcmpgtb", 0x65 => b"pcmpgtw", 0x66 => b"pcmpgtd", 0x67 => b"packuswb",
        0x68 => b"punpckhbw", 0x69 => b"punpckhwd", 0x6a => b"punpckhdq", 0x6b => b"packssdw",
        0x6c => b"punpcklqdq", 0x6d => b"punpckhqdq", 0x74 => b"pcmpeqb", 0x75 => b"pcmpeqw", 0x76 => b"pcmpeqd",
        0xd1 => b"psrlw", 0xd2 => b"psrld", 0xd3 => b"psrlq", 0xd4 => b"paddq", 0xd5 => b"pmullw",
        0xd8 => b"psubusb", 0xd9 => b"psubusw", 0xda => b"pminub", 0xdb => b"pand", 0xdc => b"paddusb",
        0xdd => b"paddusw", 0xde => b"pmaxub", 0xdf => b"pandn", 0xe0 => b"pavgb", 0xe1 => b"psraw",
        0xe2 => b"psrad", 0xe3 => b"pavgw", 0xe4 => b"pmulhuw", 0xe5 => b"pmulhw", 0xe8 => b"psubsb",
        0xe9 => b"psubsw", 0xea => b"pminsw", 0xeb => b"por", 0xec => b"paddsb", 0xed => b"paddsw",
        0xee => b"pmaxsw", 0xef => b"pxor", 0xf1 => b"psllw", 0xf2 => b"pslld", 0xf3 => b"psllq",
        0xf4 => b"pmuludq", 0xf5 => b"pmaddwd", 0xf6 => b"psadbw", 0xf8 => b"psubb", 0xf9 => b"psubw",
        0xfa => b"psubd", 0xfb => b"psubq", 0xfc => b"paddb", 0xfd => b"paddw", 0xfe => b"paddd",
        _ => return Err(Unsupported),
    })
}

fn packed38(op: u8) -> Decoded<&'static [u8]> {
    Ok(match op {
        0x00 => b"pshufb", 0x01 => b"phaddw", 0x02 => b"phaddd", 0x03 => b"phaddsw", 0x04 => b"pmaddubsw",
        0x05 => b"phsubw", 0x06 => b"phsubd", 0x07 => b"phsubsw", 0x08 => b"psignb", 0x09 => b"psignw",
        0x0a => b"psignd", 0x0b => b"pmulhrsw", 0x1c => b"pabsb", 0x1d => b"pabsw", 0x1e => b"pabsd",
        0x28 => b"pmuldq", 0x29 => b"pcmpeqq", 0x2b => b"packusdw", 0x37 => b"pcmpgtq", 0x38 => b"pminsb",
        0x39 => b"pminsd", 0x3a => b"pminuw", 0x3b => b"pminud", 0x3c => b"pmaxsb", 0x3d => b"pmaxsd",
        0x3e => b"pmaxuw", 0x3f => b"pmaxud", 0x40 => b"pmulld",
        _ => return Err(Unsupported),
    })
}
