// A dump is a sequence of patches. Addresses can repeat, overlap, or skip ahead.
use super::*;

fn advance(out: &mut Output, mut distance: i64) {
    if distance == 0 { return; }
    out.flush();
    if unsafe { sys::lseek(out.fd, distance, 1) } >= 0 { return; }
    if distance < 0 { die(5, &[b"Sorry, cannot seek backwards."]); }
    while distance > 0 {
        let n = distance.min(8192) as usize;
        out.buf.resize(n, 0);
        out.flush();
        distance -= n as i64;
    }
}

#[derive(PartialEq)]
enum State { Start, Address, Seek, Data, Skip }

pub(super) fn run(fd: i32, fmt: &Format, out: &mut Output) {
    use State::*;
    if fmt.little || fmt.include { die(255, &[b"Sorry, cannot revert this type of hexdump"]); }
    let mut hex = [255; 256];
    for (i, &c) in b"0123456789abcdef".iter().enumerate() {
        hex[c as usize] = i as u8;
        hex[c.to_ascii_uppercase() as usize] = i as u8;
    }
    let offset = fmt.seek.map_or(0, |v| v.0);
    let mut buf = Buf::new(32 << 10);
    let mut state = Start;
    let (mut pos, mut address, mut col) = (0i64, 0i64, 0);
    let (mut value, mut digits, mut gap) = (0u8, 0, 0);
    unsafe { sys::lseek(fd, 0, 0); }
    while let Ok(input) = buf.fill(fd, usize::MAX) {
        if input.is_empty() { break; }
        for &c in input {
            if c == b'\r' { continue; }
            if state == Skip {
                if c == b'\n' { state = Start; }
                continue;
            }
            if fmt.plain && matches!(c, b' ' | b'\n' | b'\t') { continue; }
            let d = hex[c as usize];
            if state == Start {
                if d == 255 { continue; }
                (digits, gap, col) = (0, 0, 0);
                if !fmt.plain {
                    address = d as i64;
                    state = Address;
                    continue;
                }
                state = Seek;
            }
            if state == Address {
                if d != 255 { address = address << 4 | d as i64; }
                else { state = Seek; gap = 1; }
                continue;
            }
            if state == Seek {
                let target = offset.wrapping_add(address);
                advance(out, target.wrapping_sub(pos));
                pos = target;
                state = Data;
            }
            if c == b'\n' { state = Start; continue; }
            if fmt.bits {
                if d > 1 { continue; }
                value = value << 1 | d;
                digits += 1;
                if digits < 8 { continue; }
            } else {
                if d == 255 {
                    digits = 0;
                    gap += 1;
                    if gap == 3 { state = Skip; }
                    continue;
                }
                gap = 0;
                if digits == 0 { value = d << 4; digits = 1; continue; }
                value |= d;
                gap = 1;
            }
            out.buf.push(value);
            out.check();
            digits = 0;
            pos = pos.wrapping_add(1);
            if fmt.plain { address = address.wrapping_add(1); }
            else {
                col += 1;
                if col == fmt.cols { state = Skip; }
            }
        }
    }
    out.flush();
    unsafe { sys::lseek(out.fd, 0, 2); }
}
