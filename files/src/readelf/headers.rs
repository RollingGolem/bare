use super::*;

pub(super) struct Program {
    pub kind: usize, pub off: usize, pub addr: u64, pub size: u64,
    phys: u64, memory: u64, align: u64, flags: usize,
}

impl Program {
    fn contains(&self, s: &Section) -> bool {
        let tls = s.flags & 0x400 != 0;
        if !s.allocated() || self.kind == 6 || self.kind == 7 && !tls
            || tls && self.kind != 7 && (s.bss() || !matches!(self.kind, 1 | 0x6474e552)) { return false; }
        // Empty sections at a PT_DYNAMIC or PT_NOTE boundary belong to the adjacent segment.
        if s.size == 0 && matches!(self.kind, 2 | 4) && self.memory != 0
            && (s.addr == self.addr || !s.bss() && s.off == self.off) { return false; }
        let inside = |at, size, start: u64, len| at >= start && (len == 0 || at < start + len) && at + size <= start + len;
        inside(s.addr, s.size, self.addr, self.memory)
            && (s.bss() || inside(s.off as u64, s.size, self.off as u64, self.size))
    }
    fn name(&self) -> Option<&'static str> {
        Some(match self.kind {
            0 => "NULL", 1 => "LOAD", 2 => "DYNAMIC", 3 => "INTERP", 4 => "NOTE", 5 => "SHLIB", 6 => "PHDR", 7 => "TLS",
            0x6474e550 => "GNU_EH_FRAME", 0x6474e551 => "GNU_STACK", 0x6474e552 => "GNU_RELRO",
            0x6474e553 => "GNU_PROPERTY", 0x6474e554 => "GNU_SFRAME", _ => return None,
        })
    }
}

impl Image<'_> {
    fn phoff(&self) -> usize { addr(self.h, 24 + self.width, self.elf.wide) as usize }
    fn shoff(&self) -> usize { addr(self.h, 24 + 2 * self.width, self.elf.wide) as usize }
    pub(super) fn read_programs(&mut self) -> Option<()> {
        let wide = self.elf.wide;
        let stride = half(self.h, self.h.len() - 10) as usize;
        let count = half(self.h, self.h.len() - 8) as usize;
        if count == 0 { return (self.phoff() == 0).then_some(()); }
        if self.phoff() < self.h.len() || count > 1024 || stride != if wide { 56 } else { 32 } { return None; }
        let headers = self.elf.file.read(self.phoff(), count * stride)?;
        for b in headers.chunks_exact(stride) {
            let a = |i| addr(b, i * self.width, wide);
            let p = Program { kind: word(b, 0), flags: word(b, if wide { 4 } else { 24 }),
                off: a(1) as usize, addr: a(2), phys: a(3), size: a(4), memory: a(5), align: a(if wide { 6 } else { 7 }) };
            self.elf.file.part(p.off, p.size as usize)?;
            if p.addr.checked_add(p.memory).is_none() || p.kind == 1 && p.size > p.memory
                || p.align != 0 && !p.align.is_power_of_two() { return None; }
            self.programs.push(p);
        }
        Some(())
    }
    fn kind(&self) -> &'static str {
        match half(self.h, 16) {
            1 => "REL (Relocatable file)", 2 => "EXEC (Executable file)",
            _ if self.tag(0x6ffffffb).unwrap_or(0) & 0x8000000 != 0 => "DYN (Position-Independent Executable file)",
            _ => "DYN (Shared object file)",
        }
    }
    pub(super) fn machine_name(&self) -> Option<&'static str> {
        Some(match self.machine {
            3 => "Intel 80386", 40 => "ARM", 62 => "Advanced Micro Devices X86-64",
            183 => "AArch64", 243 => "RISC-V", 247 => "Linux BPF", _ => return None,
        })
    }
    pub(super) fn header(&self, out: &mut Out) -> Option<()> {
        let h = self.h;
        let wide = self.elf.wide;
        let flags = word(h, h.len() - 16);
        out.bytes(b"ELF Header:\n  Magic:   ");
        for &c in &h[..16] { out.hex(c as u64, 2); out.byte(b' '); }
        put!(out, "
  Class:                             ELF{}
  Data:                              2's complement, little endian
  Version:                           1 (current)
  OS/ABI:                            UNIX - {}
  ABI Version:                       {}
  Type:                              {}
  Machine:                           {}
  Version:                           0x1
  Entry point address:               0x{:x}
  Start of program headers:          {} (bytes into file)
  Start of section headers:          {} (bytes into file)
  Flags:                             0x{:x}", self.width * 8, if h[7] == 3 { "GNU" } else { "System V" },
            h[8], self.kind(), self.machine_name()?, addr(h, 24, wide), self.phoff(), self.shoff(), flags);
        match self.machine {
            40 if flags == 0x5000000 => out.bytes(b", Version5 EABI"),
            243 if flags < 8 => {
                if flags & 1 != 0 { out.bytes(b", RVC"); }
                out.bytes([b", soft-float ABI".as_slice(), b", single-float ABI", b", double-float ABI", b", quad-float ABI"][flags >> 1]);
            }
            40 | 243 if flags != 0 => return None, _ => (),
        }
        put!(out, "
  Size of this header:               {} (bytes)
  Size of program headers:           {} (bytes)
  Number of program headers:         {}
  Size of section headers:           {} (bytes)
  Number of section headers:         {}
  Section header string table index: {}
", h.len(), half(h, h.len()-10), self.programs.len(), half(h, h.len()-6), self.elf.sections.len(), half(h, h.len()-2));
        Some(())
    }
    pub(super) fn segments(&self, out: &mut Out) -> Option<()> {
        if self.programs.is_empty() { out.bytes(b"\nThere are no program headers in this file.\n"); return Some(()); }
        let wide = self.elf.wide;
        let split = wide && !self.opt.wide;
        if !self.opt.has(HEADER) {
            put!(out, "\nElf file type is {}\nEntry point 0x{:x}\nThere are {} program headers, starting at offset {}\n",
                self.kind(), addr(self.h, 24, wide), self.programs.len(), self.phoff());
        }
        out.bytes(b"\nProgram Headers:\n  Type           ");
        out.bytes(if split { b"Offset             VirtAddr           PhysAddr\n                 FileSiz            MemSiz              Flags  Align\n" }
            else if wide { b"Offset   VirtAddr           PhysAddr           FileSiz  MemSiz   Flg Align\n" }
            else { b"Offset   VirtAddr   PhysAddr   FileSiz MemSiz  Flg Align\n" });
        for p in &self.programs {
            let width = self.width * 2;
            let size = if split { 16 } else if wide { 6 } else { 5 };
            put!(out, "  {:14} 0x{:0off$x} 0x{:0width$x} 0x{:0width$x}{}0x{:0size$x} 0x{:0size$x} ",
                p.name()?, p.off, p.addr, p.phys, if split { "\n                 " } else { " " },
                p.size, p.memory, off = if split { 16 } else { 6 });
            if split { out.byte(b' '); }
            for (bit, letter) in [(4,b'R'), (2,b'W'), (1,b'E')] { out.byte(if p.flags & bit != 0 { letter } else { b' ' }); }
            if split { out.bytes(b"   "); }
            if p.align == 0 && !split { out.bytes(b" 0\n"); } else { put!(out, " 0x{:x}\n", p.align); }
            if p.kind == 3 {
                if !(2..=4096).contains(&p.size) { return None; }
                let data = self.elf.file.read(p.off, p.size as usize)?;
                let interp = data.strip_suffix(&[0])?;
                if !printable(interp) { return None; }
                out.bytes(b"      [Requesting program interpreter: "); out.bytes(interp); out.bytes(b"]\n");
            }
        }
        out.bytes(b"\n Section to Segment mapping:\n  Segment Sections...\n");
        for (i, p) in self.programs.iter().enumerate() {
            put!(out, "   {i:02}     ");
            for s in &self.elf.sections {
                if p.contains(s) { out.room()?; out.bytes(s.name); out.byte(b' '); }
            }
            out.byte(b'\n');
        }
        Some(())
    }
    fn section_type(&self, kind: usize) -> Option<&'static str> {
        Some(match kind {
            0 => "NULL", 1 => "PROGBITS", 2 => "SYMTAB", 3 => "STRTAB", 4 => "RELA", 5 => "HASH", 6 => "DYNAMIC",
            7 => "NOTE", 8 => "NOBITS", 9 => "REL", 10 => "SHLIB", 11 => "DYNSYM", 14 => "INIT_ARRAY",
            15 => "FINI_ARRAY", 16 => "PREINIT_ARRAY", 17 => "GROUP", 18 => "SYMTAB SECTION INDICES", 19 => "RELR",
            0x6fff4c03 => "LLVM_ADDRSIG", 0x6ffffff5 => "GNU_ATTRIBUTES", 0x6ffffff6 => "GNU_HASH",
            0x6ffffffd => "VERDEF", 0x6ffffffe => "VERNEED", 0x6fffffff => "VERSYM",
            0x70000001 if self.machine == 62 => "X86_64_UNWIND",
            0x70000001 if self.machine == 40 => "ARM_EXIDX",
            0x70000003 if self.machine == 40 => "ARM_ATTRIBUTES",
            0x70000003 if self.machine == 243 => "RISCV_ATTRIBUTES",
            _ => return None,
        })
    }
    pub(super) fn sections(&self, out: &mut Out) -> Option<()> {
        let o = self.opt;
        let split = self.elf.wide && !o.wide;
        let width = self.width * 2;
        out.reserve(self.elf.sections.len() * if split { 144 } else { 80 })?;
        if !o.has(HEADER) {
            put!(out, "There are {} section headers, starting at offset 0x{:x}:\n", self.elf.sections.len(), self.shoff());
        }
        out.bytes(b"\nSection Headers:\n  [Nr] Name");
        out.bytes(if o.details { b"\n       " } else { b"              " });
        if split {
            out.bytes(if o.details { b"Type              Address          Offset            Link\n       Size              EntSize          Info              Align\n       Flags\n" }
                else { b"Type             Address           Offset\n       Size              EntSize          Flags  Link  Info  Align\n" });
        } else {
            out.bytes(if self.elf.wide { b"Type            Address          " } else { b"Type            Addr     " });
            out.bytes(if o.details { b"Off    Size   ES   Lk Inf Al\n       Flags\n" } else { b"Off    Size   ES Flg Lk Inf Al\n" });
        }
        for (i, s) in self.elf.sections.iter().enumerate() {
            out.room()?;
            put!(out, "  [{i:2}] ");
            if o.details { out.bytes(s.name); out.bytes(b"\n       "); }
            else {
                out.name(s.name, if o.wide || o.extra { usize::MAX } else { 17 }, o.silent);
                pad(&mut out.buf, 17, s.name.len(), b' '); out.byte(b' ');
            }
            let ty = self.section_type(s.kind)?;
            let ty = if o.wide { ty } else { &ty[..ty.len().min(15)] };
            if split && o.details {
                put!(out, "{ty:16} {:016x}  {:016x}  {}\n       {:016x} {:016x}  {:<17} {}\n",
                    s.addr, s.off, s.link, s.size, s.stride, s.info, s.align);
            } else if split {
                put!(out, "{ty:15}  {:016x}  {:08x}\n       {:016x}  {:016x} ", s.addr, s.off, s.size, s.stride);
                self.flags(out, s)?;
                put!(out, "     {:3}   {:3}     {}\n", s.link, s.info, s.align);
            } else {
                put!(out, "{ty:15} {:0width$x} {:06x} {:06x} {:02x} ", s.addr, s.off, s.size, s.stride);
                if !o.details { self.flags(out, s)?; }
                put!(out, " {:2} {:3} {:2}\n", s.link, s.info, s.align);
            }
            if o.details {
                put!(out, "       [{:0width$x}]: ", s.flags); self.flags(out, s)?; out.byte(b'\n');
                if s.flags & 0x800 != 0 {
                    if s.bss() || s.allocated() || s.size < (self.width*3) as u64 { return None; }
                    let h = self.elf.file.read(s.off, self.width*3)?;
                    let kind = match word(&h,0) { 1 => "ZLIB", 2 => "ZSTD", _ => return None };
                    let size = addr(&h,self.width,self.elf.wide);
                    let align = addr(&h,self.width*2,self.elf.wide);
                    put!(out, "       {kind}, {size:0width$x}, {align}\n");
                }
            }
        }
        if !o.details {
            out.bytes(b"Key to Flags:
  W (write), A (alloc), X (execute), M (merge), S (strings), I (info),
  L (link order), O (extra OS processing required), G (group), T (TLS),
  C (compressed), x (unknown), o (OS specific), E (exclude),
  ");
            if self.h[7] == 3 { out.bytes(b"R (retain), "); }
            out.bytes(b"D (mbind), ");
            if self.machine == 62 { out.bytes(b"l (large), "); }
            if self.machine == 40 { out.bytes(b"y (purecode), "); }
            out.bytes(b"p (processor specific)\n");
        }
        Some(())
    }
    fn flags(&self, out: &mut Out, s: &Section) -> Option<()> {
        let mut bits = s.flags;
        let mut first = true;
        if !self.opt.details { pad(&mut out.buf, 3, bits.count_ones() as usize, b' '); }
        while bits != 0 {
            let (letter, text) = match bits.trailing_zeros() {
                0 => (b'W',"WRITE"), 1 => (b'A',"ALLOC"), 2 => (b'X',"EXEC"), 4 => (b'M',"MERGE"),
                5 => (b'S',"STRINGS"), 6 => (b'I',"INFO LINK"), 7 => (b'L',"LINK ORDER"),
                8 => (b'O',"OS NONCONFORMING"), 9 => (b'G',"GROUP"), 10 => (b'T',"TLS"),
                11 => (b'C',"COMPRESSED"), 21 if self.h[7] == 3 => (b'R',"GNU_RETAIN"),
                21 => (b'o', if self.elf.wide { "OS (0000000000200000)" } else { "OS (00200000)" }),
                28 if self.machine == 62 => (b'l',"LARGE"), 31 => (b'E',"EXCLUDE"), _ => return None,
            };
            if self.opt.details {
                if !first { out.bytes(b", "); }
                out.bytes(text.as_bytes());
            } else { out.byte(letter); }
            first = false;
            bits &= bits - 1;
        }
        Some(())
    }
    pub(super) fn groups(&self, out: &mut Out, tab: Option<&symbols::Symbols>) -> Option<()> {
        if self.elf.section(17).is_none() {
            out.bytes(b"\nThere are no section groups in this file.\n");
            return Some(());
        }
        let tab = tab?;
        let mut seen = vec![false; self.elf.sections.len()];
        for (i, s) in self.elf.sections.iter().enumerate().filter(|(_,s)| s.kind == 17) {
            if s.link != tab.index || s.stride != 4 || s.size < 8 || !s.size.is_multiple_of(4) { return None; }
            let data = self.elf.bytes(s)?;
            if word(&data,0) != 1 { return None; }
            let name = tab.name(&self.elf, &tab.get(s.info)?)?;
            put!(out, "\nCOMDAT group section [{i:5}] `");
            out.bytes(s.name); out.bytes(b"' ["); out.bytes(name);
            put!(out, "] contains {} sections:\n   [Index]    Name\n", data.len()/4-1);
            for rec in data[4..].as_chunks::<4>().0 {
                out.room()?;
                let j = word(rec,0);
                let member = self.elf.sections.get(j)?;
                if seen[j] || member.flags & 0x200 == 0 { return None; }
                seen[j] = true;
                put!(out, "   [{j:5}]   "); out.bytes(member.name); out.byte(b'\n');
            }
        }
        Some(())
    }
}
