use super::*;
use core::arch::x86_64::{__cpuid, __cpuid_count};

const SIZE: usize = 128 << 10;
pub(super) struct Input {
    buf: Vec<u8>,
    sha: bool,
    pub crc: crc::Mode,
    avx512vl: bool,
    wide_bmi: bool,
}
pub(super) struct Value { pub bytes: [u8; 64], pub len: u64 }

impl Input {
    pub fn new(debug: bool, kind: Kind) -> Self {
        let (one, seven) = (__cpuid(1).ecx, __cpuid_count(7, 0));
        let pclmul = one & (1 << 1) != 0 && one & (1 << 9) != 0;
        Self {
            buf: Vec::with_capacity(SIZE + 256),
            sha: seven.ebx & (1 << 29) != 0 && one & (1 << 9) != 0 && one & (1 << 19) != 0,
            crc: crc::Mode::new(pclmul, seven.ecx & (1 << 10) != 0, debug, kind == Crc32b),
            wide_bmi: rt::has(2) && seven.ebx & (1 << 3) != 0 && seven.ebx & (1 << 8) != 0,
            avx512vl: rt::has(2) && seven.ebx & (1 << 31) != 0,
        }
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
                Sha384 | Sha512 if self.wide_bmi && full >= 1024 => unsafe { sha::sha512_wide(&mut wide, data) },
                Sha384 | Sha512 => sha::sha512(&mut wide, data),
                Sha3 if self.avx512vl => unsafe { sha3::wide(&mut sponge, data, block) },
                Sha3 => sha3::blocks(&mut sponge, data, block),
                Sm3 if self.wide_bmi && full >= 1024 => unsafe { sha::sm3_wide(&mut h, data) },
                Sm3 => sha::sm3(&mut h, data),
                Blake => {
                    let offset = if end { len } else { len - buf.len() as u64 };
                    if self.avx512vl { unsafe { blake::simd(&mut wide, data, offset, end) } }
                    else { blake::blocks(&mut wide, data, offset, end); }
                }
                Crc => sum = self.crc.update::<false>(sum, data),
                Crc32b => sum = self.crc.update::<true>(sum, data),
                Sysv => sum = sum.wrapping_add(if rt::has(2) { unsafe { crc::sysv_wide(data) } } else { crc::sysv(data) }),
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
                for (x, y) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(wide) {
                    *x = if matches!(k, Blake | Sha3) { y.to_le_bytes() } else { y.to_be_bytes() };
                }
            }
            _ => for (x, y) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(h) { *x = y.to_be_bytes(); },
        }
        Ok(Value { bytes, len })
    }
}
