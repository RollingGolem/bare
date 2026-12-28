use super::*;
use bare::decimal::*;

pub(super) fn calc(op: u8, a: &[u8], b: &[u8]) -> Vec<u8> {
    let (Some(mut x), Some(mut y)) = (Integer::parse(a), Integer::parse(b)) else { die(2, &[b"non-integer argument"]) };
    if matches!(op, b'+' | b'-') {
        y.neg ^= op == b'-';
        if (x.digits.len(), x.digits) < (y.digits.len(), y.digits) { core::mem::swap(&mut x, &mut y); }
        let mut a = limbs(x.digits);
        if accumulate(&mut a, &limbs(y.digits), x.neg != y.neg) { a.push(1); }
        return show(&a, x.neg);
    }
    let (a, b) = (limbs(x.digits), limbs(y.digits));
    if op != b'*' && b.is_empty() { die(2, &[b"division by zero"]) }
    let v = if op == b'*' { product(&a, &b) } else { divide(a, b, op == b'%') };
    show(&v, x.neg ^ (op != b'%' && y.neg))
}
