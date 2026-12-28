use super::*;
use core::arch::x86_64::{__cpuid, __cpuid_count};

const SIZE: usize = 128 << 10;
pub(super) struct Input {
    buf: Vec<u8>,
    sha: bool,
    pclmul: bool,
    wide_crc: bool,
    wide_blake: bool,
    wide_sha: bool,
}
pub(super) struct Value { pub bytes: [u8; 64], pub len: u64 }

impl Input {
    pub fn new() -> Self {
        let (one, seven) = (__cpuid(1).ecx, __cpuid_count(7, 0));
        let pclmul = one & (1 << 1) != 0 && one & (1 << 9) != 0;
        Self {
            buf: Vec::with_capacity(SIZE + 256),
            sha: seven.ebx & (1 << 29) != 0 && one & (1 << 9) != 0 && one & (1 << 19) != 0,
            pclmul,
            wide_crc: pclmul && rt::has(2) && seven.ecx & (1 << 10) != 0,
            wide_sha: rt::has(2) && seven.ebx & 0x108 == 0x108,
            wide_blake: rt::has(2) && seven.ebx & (1 << 31) != 0,
        }
    }
    pub fn crc_mode(&self, kind: Kind) -> Option<&'static [u8]> {
        if kind == Crc && self.wide_crc { Some(b"avx512") } else if self.pclmul { Some(b"pclmul") } else { None }
    }
    pub fn hash(&mut self, fd: i32, d: Digest) -> Result<Value, i32> {
        let k = d.kind;
        let mut h = match k {
            Md5 | Sha1 => md5::INIT,
            Sha224 => sha::IV384.map(|x| x as u32),
            Sha256 => sha::IV512.map(|x| (x >> 32) as u32),
            Sm3 => [0x7380166f, 0x4914b2b9, 0x172442d7, 0xda8a0600, 0xa96f30bc, 0x163138aa, 0xe38dee4d, 0xb0fb0e4e],
            _ => [0; 8],
        };
        let mut wide = if k == Sha384 { sha::IV384 } else { sha::IV512 };
        if k == Blake { wide[0] ^= 0x01010000 | d.n as u64; }
        let mut sponge = [0u64; 25];
        let mut sum = if k == Crc32b { u32::MAX } else { 0 };
        let block = match k { Sha384 | Sha512 | Blake => 128, Sha3 => 200 - 2 * d.n, _ if k.legacy() => 1, _ => 64 };
        let (mut len, mut keep) = (0u64, 0usize);
        let buf = &mut self.buf;
        loop {
            let n = read(fd, unsafe { buf.as_mut_ptr().add(keep) }, SIZE);
            if n < 0 { return Err(-n as i32); }
            unsafe { buf.set_len(keep + n as usize); }
            len += n as u64;
            let end = n == 0;
            let full = if end {
                match k {
                    Bsd | Sysv | Crc | Crc32b => break,
                    Md5 => {
                        buf.resize(128, 0);
                        let mut bytes = [0; 64];
                        bytes[..16].copy_from_slice(&md5::finish(&mut h, buf, len));
                        return Ok(Value { bytes, len });
                    }
                    Blake => buf.resize(block, 0),
                    Sha3 => { buf.push(6); buf.resize(block, 0); buf[block - 1] |= 128; }
                    _ => {
                        buf.push(128);
                        let size = block / 8;
                        let padded = if buf.len() + size > block { 2 * block } else { block };
                        buf.resize(padded - size, 0);
                        buf.extend_from_slice(&(len as u128 * 8).to_be_bytes()[16 - size..]);
                    }
                }
                buf.len()
            } else {
                // BLAKE2b flags the final block, even when it's full.
                let n = buf.len() - (k == Blake) as usize;
                n - n % block
            };
            let data = &buf[..full];
            match k {
                Md5 => md5::blocks(&mut h, data),
                Sha1 if self.sha => unsafe { sha::sha1_ni(&mut h, data) },
                Sha1 => sha::sha1(&mut h, data),
                Sha224 | Sha256 if self.sha => unsafe { sha::sha256_ni(&mut h, data) },
                Sha224 | Sha256 => sha::sha256(&mut h, data),
                Sha384 | Sha512 if self.wide_blake && full >= 1024 => unsafe { sha::sha512_wide(&mut wide, data) },
                Sha384 | Sha512 => sha::sha512(&mut wide, data),
                Sha3 if self.wide_blake => unsafe { sha3::wide(&mut sponge, data, block) },
                Sha3 => sha3::blocks(&mut sponge, data, block),
                Sm3 if self.wide_sha && full >= 1024 => unsafe { sha::sm3_wide(&mut h, data) },
                Sm3 => sha::sm3(&mut h, data),
                Blake => {
                    let offset = if end { len } else { len - buf.len() as u64 };
                    if self.wide_blake { unsafe { blake::simd(&mut wide, data, offset, end) } }
                    else { blake::blocks(&mut wide, data, offset, end); }
                }
                Crc | Crc32b => sum = crc::update(sum, data, k == Crc32b, self.pclmul, self.wide_crc),
                Sysv => sum = sum.wrapping_add(crc::sysv(data)),
                Bsd => sum = crc::bsd(sum as u16, data) as u32,
                Sha2 => unreachable!(),
            }
            if end { break; }
            keep = buf.len() - full;
            if keep != 0 { buf.copy_within(full.., 0); }
        }
        let mut bytes = [0; 64];
        match k {
            Crc | Crc32b => {
                if k == Crc {
                    let count = (64 - len.leading_zeros() as usize).div_ceil(8);
                    sum = crc::tail(sum, &len.to_le_bytes()[..count], false);
                } else { sum = sum.reverse_bits(); }
                bytes[..4].copy_from_slice(&(!sum).to_be_bytes());
            }
            Bsd | Sysv => {
                sum = (sum & 65535) + (sum >> 16);
                bytes[..2].copy_from_slice(&((sum as u16).wrapping_add((sum >> 16) as u16)).to_be_bytes());
            }
            Sha384 | Sha512 | Sha3 | Blake => {
                if k == Sha3 { wide.copy_from_slice(&sponge[..8]); }
                for (x, y) in bytes.chunks_exact_mut(8).zip(wide) {
                    x.copy_from_slice(&if matches!(k, Blake | Sha3) { y.to_le_bytes() } else { y.to_be_bytes() });
                }
            }
            _ => for (x, y) in bytes.chunks_exact_mut(4).zip(h) { x.copy_from_slice(&y.to_be_bytes()); },
        }
        Ok(Value { bytes, len })
    }
}
