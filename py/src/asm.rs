// Writes x86-64 machine code.
use crate::prelude::*;

pub const RAX: u8 = 0; pub const RCX: u8 = 1; pub const RDX: u8 = 2; pub const RBX: u8 = 3; pub const RSP: u8 = 4; pub const RBP: u8 = 5; pub const RSI: u8 = 6; pub const RDI: u8 = 7; pub const R11: u8 = 11;
/// Conditions, as jumps and sets have them.
pub const OF: u8 = 0; pub const BELOW: u8 = 2; pub const AE: u8 = 3; pub const E: u8 = 4; pub const NE: u8 = 5; pub const BE: u8 = 6; pub const ABOVE: u8 = 7; pub const PAR: u8 = 10; pub const L: u8 = 12; pub const GE: u8 = 13; pub const LE: u8 = 14; pub const G: u8 = 15;
/// Instructions of two registers, or one and a place in memory: a prefix, whether 0F comes before it, and the byte.
#[derive(Clone, Copy)]
pub struct I(u8, bool, u8);
pub const LOAD: I = I(0x48, false, 0x8B); pub const STORE: I = I(0x48, false, 0x89); pub const LOAD32: I = I(0, false, 0x8B); pub const STORE8: I = I(1, false, 0x88); pub const ZERO8: I = I(0, true, 0xB6); pub const LEA: I = I(0x48, false, 0x8D);
pub const ADD: I = I(0x48, false, 0x03); pub const SUB: I = I(0x48, false, 0x2B); pub const CMP: I = I(0x48, false, 0x3B); pub const CMP32: I = I(0, false, 0x3B); pub const AND: I = I(0x48, false, 0x23); pub const OR: I = I(0x48, false, 0x0B); pub const XOR: I = I(0x48, false, 0x33); pub const IMUL: I = I(0x48, true, 0xAF); pub const TEST: I = I(0x48, false, 0x85);
pub const FLOAD: I = I(0xF2, true, 0x10); pub const FSTORE: I = I(0xF2, true, 0x11); pub const FADD: I = I(0xF2, true, 0x58); pub const FSUB: I = I(0xF2, true, 0x5C); pub const FMUL: I = I(0xF2, true, 0x59); pub const FDIV: I = I(0xF2, true, 0x5E); pub const FCMP: I = I(0x66, true, 0x2E); pub const FMOV: I = I(0, true, 0x28); pub const FXOR: I = I(0, true, 0x57);
/// A fraction's register from a whole number's, and moving 8 bytes to and from one.
pub const FROM: I = I(0xF3, true, 0x2A); pub const TRUNC: I = I(0xF3, true, 0x2C); pub const SQRT: I = I(0xF2, true, 0x51); pub const TO_F: I = I(0x67, true, 0x6E); pub const FROM_F: I = I(0x67, true, 0x7E);

#[derive(Default)]
pub struct Asm { pub b: Vec<u8> }
impl Asm {
    pub fn at(&self) -> usize { self.b.len() }
    fn head(&mut self, i: I, reg: u8, index: u8, base: u8) {
        let I(p, two, _) = i; let mut rex = (reg >> 3) << 2 | (index >> 3) << 1 | base >> 3;
        // 0x48: 64 bits. 1: a byte, whose registers need the prefix. F3 and 67 stand for 64 bits after F2 and 66.
        match p { 0x48 => rex |= 0x48, 1 => rex |= 0x40, 0xF3 => { self.b.push(0xF2); rex |= 0x48; } 0x67 => { self.b.push(0x66); rex |= 0x48; } 0 => {} p => self.b.push(p) }
        if rex != 0 { self.b.push(rex | 0x40); } if two { self.b.push(0x0F); } self.b.push(i.2);
    }
    pub fn rr(&mut self, i: I, reg: u8, rm: u8) { self.head(i, reg, 0, rm); self.b.push(0xC0 | (reg & 7) << 3 | rm & 7); }
    fn place(&mut self, reg: u8, base: u8, disp: i32) { let d = if (-128..128).contains(&disp) { 0x40 } else { 0x80 }; self.b.push(d | (reg & 7) << 3 | base & 7); if base & 7 == 4 { self.b.push(0x24); } if d == 0x40 { self.b.push(disp as u8); } else { self.b.extend(disp.to_le_bytes()); } }
    pub fn rm(&mut self, i: I, reg: u8, base: u8, disp: i32) { self.head(i, reg, 0, base); self.place(reg, base, disp); }
    /// At base + index * 2^scale.
    pub fn rx(&mut self, i: I, reg: u8, base: u8, index: u8, scale: u8) { self.head(i, reg, index, base); self.b.push(0x44 | (reg & 7) << 3); self.b.push(scale << 6 | (index & 7) << 3 | base & 7); self.b.push(0); }
    pub fn mov(&mut self, to: u8, from: u8) { if to != from { self.rr(LOAD, to, from); } }
    pub fn fmov(&mut self, to: u8, from: u8) { if to != from { self.rr(FMOV, to, from); } }
    pub fn imm(&mut self, r: u8, v: i64) {
        if v == 0 { self.head(I(0, false, 0x31), r, 0, r); self.b.push(0xC0 | (r & 7) << 3 | r & 7); }
        else if v > 0 && v <= u32::MAX as i64 { if r > 7 { self.b.push(0x41); } self.b.push(0xB8 | r & 7); self.b.extend((v as u32).to_le_bytes()); }
        else if v as i32 as i64 == v { self.b.extend([0x48 | r >> 3, 0xC7, 0xC0 | r & 7]); self.b.extend((v as i32).to_le_bytes()); }
        else { self.b.extend([0x48 | r >> 3, 0xB8 | r & 7]); self.b.extend(v.to_le_bytes()); }
    }
    /// add 0, or 1, and 4, sub 5, xor 6, cmp 7 with a number.
    pub fn ri(&mut self, k: u8, r: u8, v: i32) { self.b.push(0x48 | r >> 3); if (-128..128).contains(&v) { self.b.extend([0x83, 0xC0 | k << 3 | r & 7, v as u8]); } else { self.b.extend([0x81, 0xC0 | k << 3 | r & 7]); self.b.extend(v.to_le_bytes()); } }
    pub fn cmp8(&mut self, base: u8, disp: i32, v: u8) { self.head(I(0, false, 0x80), 7, 0, base); self.place(7, base, disp); self.b.push(v); }
    pub fn mov8(&mut self, base: u8, disp: i32, v: u8) { self.head(I(0, false, 0xC6), 0, 0, base); self.place(0, base, disp); self.b.push(v); }
    pub fn mov64(&mut self, base: u8, disp: i32, v: i32) { self.head(I(0x48, false, 0xC7), 0, 0, base); self.place(0, base, disp); self.b.extend(v.to_le_bytes()); }
    /// To a number of 4 bytes in memory: add 0, sub 5, cmp 7.
    pub fn mem32(&mut self, k: u8, base: u8, disp: i32, v: i8) { self.head(I(0, false, 0x83), k, 0, base); self.place(k, base, disp); self.b.push(v as u8); }
    /// shl 4, shr 5, sar 7: by a number, or by cl.
    pub fn shift(&mut self, k: u8, r: u8, by: Option<u8>) { self.b.push(0x48 | r >> 3); match by { Some(n) => self.b.extend([0xC1, 0xC0 | k << 3 | r & 7, n]), None => self.b.extend([0xD3, 0xC0 | k << 3 | r & 7]) } }
    pub fn neg(&mut self, r: u8) { self.b.extend([0x48 | r >> 3, 0xF7, 0xD8 | r & 7]); }
    /// rdx:rax by r.
    pub fn idiv(&mut self, r: u8) { self.b.extend([0x48, 0x99, 0x48 | r >> 3, 0xF7, 0xF8 | r & 7]); }
    pub fn set(&mut self, c: u8, r: u8) { self.b.extend([0x40 | r >> 3, 0x0F, 0x90 | c, 0xC0 | r & 7]); self.head(ZERO8, r, 0, r); let n = self.b.len(); if r < 8 { self.b.insert(n - 2, 0x40); } self.b.push(0xC0 | (r & 7) << 3 | r & 7); }
    pub fn push(&mut self, r: u8) { if r > 7 { self.b.push(0x41); } self.b.push(0x50 | r & 7); }
    pub fn pop(&mut self, r: u8) { if r > 7 { self.b.push(0x41); } self.b.push(0x58 | r & 7); }
    pub fn call(&mut self, r: u8) { if r > 7 { self.b.push(0x41); } self.b.extend([0xFF, 0xD0 | r & 7]); }
    pub fn go(&mut self, f: *const ()) { self.imm(RAX, f as i64); self.call(RAX); }
    /// Jumps whose goal comes later. They answer where that goes.
    pub fn jcc(&mut self, c: u8) -> usize { self.b.extend([0x0F, 0x80 | c, 0, 0, 0, 0]); self.b.len() - 4 }
    pub fn jmp(&mut self) -> usize { self.b.extend([0xE9, 0, 0, 0, 0]); self.b.len() - 4 }
    pub fn aim(&mut self, j: usize, to: usize) { let d = (to as i64 - j as i64 - 4) as i32; self.b[j..j + 4].copy_from_slice(&d.to_le_bytes()); }
    pub fn here(&mut self, j: usize) { let n = self.at(); self.aim(j, n); }
    pub fn ret(&mut self) { self.b.push(0xC3); }
}
