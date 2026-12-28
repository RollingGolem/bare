// Working scales and the order of truncation are observable in GNU bc -l.
use super::number::{spend, Num};
use bare::decimal::DIGITS;

pub fn eval(f: u8, x: Num, order: Num, scale: usize, left: &mut usize) -> Option<Num> {
    let mut size = x.len().max(scale);
    if size > 1024 { return None; }
    if matches!(f, b'e' | b'j') {
        let n = x.small()?;
        if n > if f == b'e' { 1024 } else { 128 } { return None; }
        size += n;
    }
    spend(left, (size / DIGITS + 3).pow(2) * (size + 16) * 2)?;
    match f {
        b'a' => atan(x, scale),
        b's' => sine(x, scale),
        b'c' => {
            let k = scale * 6 / 5;
            let shift = atan(Num::int(1), k)?.mul(&Num::int(2), k);
            Some(sine(x.add(shift, false), k)?.at(scale))
        }
        b'l' => log(x, scale, left),
        b'e' => exp(x, scale),
        b'j' => bessel(order, x, scale, left),
        _ => None,
    }
}

// atanh and atan have the same odd-power series up to alternating signs.
fn odd_sum(x: Num, alternating: bool, k: usize) -> Option<Num> {
    let mut ratio = x.mul(&x, k);
    if alternating { ratio = ratio.minus(); }
    let (mut total, mut power) = (x.clone(), x);
    for i in 1..=2048 {
        power = power.mul(&ratio, k);
        let term = power.clone().div(Num::int(2 * i + 1), k, false)?;
        if term.zero() { return Some(total); }
        total = total.add(term, false);
    }
    None
}

fn atan(mut x: Num, scale: usize) -> Option<Num> {
    let neg = x.neg;
    x.neg = false;
    let fifth = Num::fraction(b"2");
    let result = if scale <= 60 && x.cmp(&Num::int(1)).is_eq() {
        Num::fraction(&b"785398163397448309615660845819875721049292349843776455243736"[..scale])
    } else if scale <= 60 && x.cmp(&fifth).is_eq() {
        Num::fraction(&b"197395559849880758370049765194790293447585103787852101517688"[..scale])
    } else {
        let k = scale + 3;
        let mut steps = 0;
        while x.cmp(&fifth).is_gt() {
            let divisor = x.mul(&fifth, k).add(Num::int(1), false);
            x = x.add(fifth.clone(), true).div(divisor, k, false)?;
            steps += 1;
        }
        let mut sum = odd_sum(x, true, k)?;
        if steps != 0 { sum = sum.add(atan(fifth, scale + 5)?.mul(&Num::int(steps), 0), false); }
        sum.at(scale)
    };
    Some(if neg { result.minus() } else { result })
}

fn log(mut x: Num, scale: usize, left: &mut usize) -> Option<Num> {
    if x.neg || x.zero() {
        let mut p = Num::int(1).at(scale);
        p.scale = 0;
        return Some(Num::int(1).add(p, true).at(scale));
    }
    let (k, mut factor) = (scale + 6, 2);
    let (lo, hi) = (Num::fraction(b"5"), Num::int(2));
    while x.cmp(&lo).is_le() || x.cmp(&hi).is_ge() {
        x = x.sqrt(k, left)?;
        factor *= 2;
    }
    let divisor = x.clone().add(Num::int(1), false);
    let reduced = x.add(Num::int(1), true).div(divisor, k, false)?;
    Some(odd_sum(reduced, false, k)?.mul(&Num::int(factor), k).at(scale))
}

fn exp(mut x: Num, scale: usize) -> Option<Num> {
    let neg = x.neg;
    x.neg = false;
    let k = scale + 6 + x.mul(&Num::int(44), 0).small()? / 100;
    let mut halves = 0;
    let one = Num::int(1);
    while x.cmp(&one).is_gt() {
        let places = x.scale + 1;
        x = x.div(Num::int(2), places, false)?;
        halves += 1;
    }
    let mut sum = x.clone().add(one.clone(), false);
    let (mut factorial, mut power) = (one, x.clone());
    for i in 2..=2048 {
        factorial = factorial.mul(&Num::int(i), 0);
        power = power.mul(&x, k);
        let term = power.clone().div(factorial.clone(), k, false)?;
        if term.zero() {
            for _ in 0..halves { sum = sum.mul(&sum, k); }
            return if neg { Num::int(1).div(sum, scale, false) } else { Some(sum.at(scale)) };
        }
        sum = sum.add(term, false);
    }
    None
}

fn sine(mut x: Num, scale: usize) -> Option<Num> {
    let neg = x.neg;
    x.neg = false;
    let quarter = atan(Num::int(1), scale * 11 / 10 + 2)?;
    let turns = x.clone().div(quarter.clone(), 0, false)?.add(Num::int(2), false).div(Num::int(4), 0, false)?;
    let k = scale + 2;
    x = x.add(turns.mul(&Num::int(4), 0).mul(&quarter, 0), true);
    if neg != turns.odd() { x = x.minus(); }
    let ratio = x.mul(&x, k).minus();
    let (mut total, mut term) = (x.clone(), x);
    for i in 1..=2048 {
        let factor = ratio.clone().div(Num::int(2 * i * (2 * i + 1)), k, false)?;
        term = term.mul(&factor, k);
        if term.zero() { return Some(total.at(scale)); }
        total = total.add(term.clone(), false);
    }
    None
}

fn bessel(order: Num, x: Num, scale: usize, left: &mut usize) -> Option<Num> {
    let n = order.small()?;
    if n > 128 { return None; }
    let k = scale * 3 / 2;
    let mut denom = Num::int(1);
    for i in 1..=n { denom = denom.mul(&Num::int(2 * i), 0); }
    let mut factor = x.clone().op(b"^", Num::int(n), k, left)?.div(denom, k, false)?;
    if order.neg && n % 2 != 0 { factor = factor.minus(); }
    let ratio = x.mul(&x, k).minus().div(Num::int(4), k, false)?;
    let precision = k + factor.len() - factor.scale;
    let (mut sum, mut term) = (Num::int(1), Num::int(1));
    for i in 1..=2048 {
        term = term.mul(&ratio, precision).div(Num::int(i * (i + n)), precision, false)?;
        if term.zero() { return Some(factor.mul(&sum, scale).at(scale)); }
        sum = sum.add(term.clone(), false);
    }
    None
}
