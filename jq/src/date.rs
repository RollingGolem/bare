use super::*;
use bare::{locale,time};
use Func::{FromDate,Gmtime,Localtime,Mktime,Now,Strflocaltime,Strptime,ToDate};

const ISO:&str = "%Y-%m-%dT%H:%M:%SZ";
const CONVERSION:&str = "error converting number of seconds since epoch to datetime";
type Date = [i64;8];
const EMPTY:Date = [1900,0,0,0,0,0,8,367];

fn epoch([y,m,d,h,min,s,..]:Date,local:bool) -> i64 {
    let convert = if local { time::epoch } else { time::utc };
    convert(y,m+1,d,h*3600+min*60+s)
}

fn mktime(date:Date) -> Result<V> {
    match epoch(date,false) {
        -1 => err("invalid gmtime representation"),
        -2 => err("mktime not supported on this platform"),
        s => Ok(V::Num(s as f64)),
    }
}

fn fields(t:&sys::Tm) -> Date {
    [t.year.wrapping_add(1900),t.mon,t.mday,t.hour,t.min,t.sec,t.wday,t.yday].map(i64::from)
}

fn array(date:Date,fraction:f64,rest:&[u8]) -> V {
    let mut values:Vec<_> = date.into_iter().map(|n| V::Num(n as f64)).collect();
    values[5] = V::Num(date[5] as f64 + fraction);
    if !rest.is_empty() { values.push(V::Str(text(rest))); }
    V::array(values)
}

// Bracket January and the month with UTC dates, leaving the cached local zone alone.
fn gmtime(sec:i64) -> Option<sys::Tm> {
    let (day,s) = (sec.div_euclid(86400),sec.rem_euclid(86400));
    let first = |y,m| time::utc(y,m,1,0)/86400;
    let mut y = 1970+(day*400).div_euclid(146097);
    let mut jan = first(y,1);
    if day < jan { y -= 1; jan = first(y,1); }
    else if day-jan >= 365 {
        let next = first(y+1,1);
        if day >= next { y += 1; jan = next; }
    }
    let year = i32::try_from(y-1900).ok()?;
    let yday = day-jan;
    let mut m = 1+yday/31;
    let next = first(y,m+1);
    let start = if day >= next { m += 1; next } else if m == 1 { jan } else { first(y,m) };
    Some(sys::Tm {
        year, mon:(m-1) as i32, mday:(day-start+1) as i32, yday:yday as i32,
        hour:(s/3600) as i32, min:(s/60%60) as i32, sec:(s%60) as i32,
        wday:(day+4).rem_euclid(7) as i32, isdst:0, _p:0, gmtoff:0, zone:c"GMT".as_ptr() as usize,
    })
}

pub fn run(f:Func,v:&V,arg:&V) -> Result<V> {
    if f == Now {
        let t = sys::now(0);
        return Ok(V::Num(t.sec as f64 + (t.nsec/1000) as f64 * 1e-6));
    }
    if matches!(f,FromDate|Strptime) {
        let fmt = if f == FromDate { Some(ISO) } else { arg.string() };
        let (Some(s),Some(fmt)) = (v.string(),fmt) else { return err("strptime/1 requires string inputs and arguments"); };
        let (s,fmt) = (s.split('\0').next().unwrap(),fmt.split('\0').next().unwrap());
        let mut rest = s.as_bytes();
        let mut date = EMPTY;
        if parse(&mut rest,fmt.as_bytes(),&mut date).is_none() || rest.first().is_some_and(|b| !b.is_ascii_whitespace()) {
            return err(format!("date \"{s}\" does not match format \"{fmt}\""));
        }
        if f == FromDate { return mktime(date); }
        if date[6] == -1 {
            let [y,m,d,..] = date;
            date[6] = time::weekday(y,m+1,d+i64::from(y == 0 && m < 2));
            date[7] = (time::utc(y,m+1,d,0)-time::utc(y,1,1,0))/86400;
        }
        return Ok(array(date,0.,rest));
    }
    let local = matches!(f,Localtime|Strflocaltime);
    let broken = matches!(f,Gmtime|Localtime);
    let name = if local { "strflocaltime/1" } else if f == Mktime { "mktime" } else { "strftime/1" };
    let invalid = || Stop::Error(V::s(&format!("{name} requires parsed datetime inputs")));
    let fmt = if f == ToDate { Some(ISO) } else { arg.string() };
    let bad_format = || Stop::Error(V::s(&format!("{name} requires a string format")));
    if f == Mktime && !matches!(v,V::Array(_)) { return err("mktime requires array inputs"); }
    let (sec,fraction) = if let Some(n) = v.num() {
        if !n.is_finite() { return err(CONVERSION); }
        let t = n as i64;
        let frac = n - t as f64;
        (t,if frac < 0. { frac+1. } else { frac })
    } else {
        if broken { return err(if local { "localtime() requires numeric inputs" } else { "gmtime() requires numeric inputs" }); }
        let V::Array(a) = v else { return Err(invalid()); };
        if f != Mktime && fmt.is_none() { return Err(bad_format()); }
        let mut date = EMPTY;
        for (part,x) in date.iter_mut().zip(a.iter()) { *part = x.num().ok_or_else(invalid)? as i32 as i64; }
        if f == Mktime { return mktime(date); }
        (epoch(date,local),0.)
    };
    let clock = if local { time::checked_local } else { gmtime };
    let Some(mut t) = clock(sec) else { return err(CONVERSION); };
    if broken { return Ok(array(fields(&t),fraction,&[])); }
    if local && v.num().is_some() { t = time::local(epoch(fields(&t),true)); }
    let fmt = fmt.ok_or_else(bad_format)?.split('\0').next().unwrap().as_bytes();
    format(&t,local,fmt).ok_or_else(|| Stop::Error(V::s(&format!("{name}: unknown system failure"))))
}

// libc's %s interprets even a GMT clock as local standard time.
fn standard(t:&sys::Tm) -> i64 {
    let raw = epoch(fields(t),false);
    let local = epoch(fields(t),true);
    let actual = time::local(local);
    if actual.isdst == 0 || local+actual.gmtoff != raw { return local; }
    for i in 1..=60 {
        for k in [-i,i] {
            let other = time::local(local+k*28*86400);
            if other.isdst == 0 { return raw-other.gmtoff; }
        }
    }
    local+3600
}

fn format(t:&sys::Tm,local:bool,fmt:&[u8]) -> Option<V> {
    if !time::bounded_format(fmt) { return None; }
    let us = locale::cur(2).iso;
    let mut out = Vec::with_capacity(fmt.len()+24);
    let mut rest = fmt;
    let mut stamp = None;
    let mut i = 0;
    while i+1 < rest.len() {
        if rest[i] != b'%' { i += 1; continue; }
        let n = match rest[i+1] {
            b's' if !local => *stamp.get_or_insert_with(|| standard(t)),
            b'C' if (-1900..-900).contains(&t.year) => (t.year as i64+1900)/100,
            _ => { i += 2; continue; }
        };
        time::strftime(&rest[..i],t,us,&mut out);
        if n < 0 { out.push(b'-'); }
        out.extend_from_slice(bare::num::digits(n.unsigned_abs(),&mut [0;20]));
        rest = &rest[i+2..]; i = 0;
    }
    time::strftime(rest,t,us,&mut out);
    (out.len() < fmt.len()+100).then(|| V::Str(text(&out)))
}

pub fn supported(fmt:&str) -> bool {
    if fmt == "%s" { return true; }
    let mut it = fmt.bytes();
    while let Some(b) = it.next() {
        if b == b'%' && !it.next().is_some_and(|c| b"%YymdeHMSFTRDznt".contains(&c)) { return false; }
    }
    true
}

fn number(s:&mut &[u8],width:usize,min:i64,max:i64) -> Option<i64> {
    *s = s.trim_ascii_start();
    let mut n = 0;
    for i in 0..width {
        let Some(&b @ b'0'..=b'9') = s.first() else { if i == 0 { return None; } break; };
        n = n*10+(b-b'0') as i64;
        *s = &s[1..];
        if n*10 > max { break; }
    }
    (min..=max).contains(&n).then_some(n)
}

fn parse(s:&mut &[u8],fmt:&[u8],date:&mut Date) -> Option<()> {
    let mut it = fmt.iter();
    while let Some(&b) = it.next() {
        if b.is_ascii_whitespace() { *s = s.trim_ascii_start(); continue; }
        if b != b'%' { *s = s.strip_prefix(&[b])?; continue; }
        let c = *it.next()?;
        if b"Yymde".contains(&c) { date[6] = -1; }
        match c {
            b'%' => *s = s.strip_prefix(b"%")?,
            b'n' | b't' => *s = s.trim_ascii_start(),
            b'Y' => date[0] = number(s,4,0,9999)?,
            b'y' => { let y = number(s,2,0,99)?; date[0] = y+if y<69 { 2000 } else { 1900 }; }
            b'm' => date[1] = number(s,2,1,12)?-1,
            b'd' | b'e' => date[2] = number(s,2,1,31)?,
            b'H' => date[3] = number(s,2,0,23)?,
            b'M' => date[4] = number(s,2,0,59)?,
            b'S' => date[5] = number(s,2,0,61)?,
            b'F' => parse(s,b"%Y-%m-%d",date)?,
            b'D' => parse(s,b"%m/%d/%y",date)?,
            b'T' => parse(s,b"%H:%M:%S",date)?,
            b'R' => parse(s,b"%H:%M",date)?,
            b'z' => {
                *s = s.trim_ascii_start();
                if let Some(rest) = s.strip_prefix(b"Z") { *s = rest; continue; }
                if !matches!(*s,[b'+'|b'-',b'0'..=b'9',b'0'..=b'9',..]) { return None; }
                *s = &s[3..];
                if s.starts_with(b":") || s.first().is_some_and(u8::is_ascii_digit) {
                    *s = s.strip_prefix(b":").unwrap_or(s);
                    if !matches!(*s,[b'0'..=b'5',b'0'..=b'9',..]) { return None; }
                    *s = &s[2..];
                }
            }
            b's' => {
                let n = s.iter().take_while(|b| b.is_ascii_digit()).count();
                let t = core::str::from_utf8(&s[..n]).ok()?.parse::<i64>().ok()?;
                *s = &s[n..];
                *date = fields(&time::checked_local(t)?);
            }
            _ => return None,
        }
    }
    Some(())
}
