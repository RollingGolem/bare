// ncurses clear and tput. Resolve the whole command before writing any escapes.
use crate::*;
use bare::term::Entry;

fn integer(s: &[u8]) -> Option<i32> {
    let s = core::str::from_utf8(s.trim_ascii_start()).ok()?;
    let s = s.strip_prefix('+').unwrap_or(s);
    let (digits, radix) = if s.starts_with("0x") || s.starts_with("0X") { (&s[2..], 16) }
        else if s.starts_with("0b") || s.starts_with("0B") { (&s[2..], 2) }
        else if s.starts_with('0') { (s, 8) } else { (s, 10) };
    i32::from_str_radix(digits, radix).ok()
}

fn dimension(entry: &Entry, n: usize, explicit: bool) -> i32 {
    let mut win = [0u16; 4];
    for fd in [2, 1, 0] {
        if unsafe { rt::call(16, fd, 0x5413, win.as_mut_ptr() as usize, 0, 0, 0) } == 0 {
            if explicit { return win[usize::from(n == 0)] as i32; }
            break;
        }
    }
    let mut value = win[usize::from(n == 0)] as i32;
    if value == 0 { value = entry.number(n); }
    if explicit { return value; }
    if let Some(v) = rt::getenv(if n == 0 { b"COLUMNS" } else { b"LINES" }).and_then(integer).filter(|&x| x > 0) {
        return v.min(512);
    }
    if value > 0 { value } else if n == 0 { 80 } else { 24 }
}

// The numeric stack language from terminfo(5). A skipped branch can itself contain tests.
fn expand(mut s: &[u8], mut params: [i32; 9], out: &mut Vec<u8>) -> Option<()> {
    let mut stack = Vec::<i32>::new();
    let mut skip = 0;
    let mut taken = false;
    while let Some((&c, rest)) = s.split_first() {
        s = rest;
        if c != b'%' { if skip == 0 { out.push(c); } continue; }
        let (&op, rest) = s.split_first()?;
        s = rest;
        if skip != 0 {
            match op {
                b'?' => skip += 1,
                b';' => skip -= 1,
                b'e' if skip == 1 && !taken => skip = 0,
                _ => (),
            }
            continue;
        }
        match op {
            b'%' => out.push(b'%'),
            b'i' => { for v in &mut params[..2] { *v = v.wrapping_add(1); } }
            b'p' => { stack.push(*params.get(s.first()?.wrapping_sub(b'1') as usize)?); s = &s[1..]; }
            b'{' => {
                let end = rt::memchr(s, b'}')?;
                stack.push(core::str::from_utf8(&s[..end]).ok()?.parse().ok()?);
                s = &s[end+1..];
            }
            b'\'' if s.get(1) == Some(&b'\'') => { stack.push(s[0] as i32); s = &s[2..]; }
            b'?' | b';' => (),
            b't' => { if stack.pop()? == 0 { skip = 1; taken = false; } }
            b'e' => { skip = 1; taken = true; }
            b'!' | b'~' => {
                let a = stack.pop()?;
                stack.push(if op == b'!' { i32::from(a == 0) } else { !a });
            }
            b'c' => { let v = stack.pop()? as u8; out.push(if v == 0 { 128 } else { v }); }
            b'd' | b'0'..=b'9' => {
                let mut pad = b' ';
                let mut width = 0;
                if op != b'd' {
                    if op == b'0' { pad = b'0'; }
                    width = (op-b'0') as usize;
                    while s.first()?.is_ascii_digit() {
                        width = 10*width + (s[0]-b'0') as usize;
                        if width > 32 { return None; }
                        s = &s[1..];
                    }
                    s = s.strip_prefix(b"d")?;
                }
                let v = stack.pop()?.to_string();
                if pad == b'0' && v.starts_with('-') { return None; }
                out.resize(out.len()+width.saturating_sub(v.len()), pad);
                out.extend(v.as_bytes());
            }
            _ => {
                let b = stack.pop()?;
                let a = stack.pop()?;
                stack.push(match op {
                    b'+' => a.wrapping_add(b), b'-' => a.wrapping_sub(b), b'*' => a.wrapping_mul(b),
                    b'/' => a.checked_div(b)?, b'm' => a.checked_rem(b)?,
                    b'&' => a & b, b'|' => a | b, b'^' => a ^ b,
                    b'=' => (a == b) as i32, b'<' => (a < b) as i32, b'>' => (a > b) as i32,
                    b'A' => (a != 0 && b != 0) as i32, b'O' => (a != 0 || b != 0) as i32,
                    _ => return None,
                });
            }
        }
        if stack.len() > 20 { return None; }
    }
    (skip == 0).then_some(())
}

fn append(s: &[u8], args: &mut &[&[u8]], out: &mut Vec<u8>) -> Option<()> {
    let start = out.len();
    if !args.is_empty() {
        let mut params = [0; 9];
        // ncurses looks ahead nine positions, but consumes only consecutive numbers.
        let mut used = 0;
        for (i, s) in args.iter().take(9).enumerate() {
            if let Some(v) = integer(s) {
                params[i] = v;
                if used == i { used += 1; }
            }
        }
        *args = &args[used..];
        expand(s, params, out)?;
    } else { out.extend(s); }
    if out[start..].windows(2).any(|w| w == b"$<") {
        if (0..3).any(|fd| unsafe { sys::isatty(fd) != 0 }) { return None; }
        let mut i = start;
        let mut j = i;
        while i < out.len() {
            if out[i..].starts_with(b"$<") {
                let end = i+rt::memchr(&out[i..], b'>')?;
                if !out[i+2..end].iter().all(|c| matches!(c, b'0'..=b'9' | b'.' | b'*' | b'/')) { return None; }
                i = end+1;
            } else { out[j] = out[i]; i += 1; j += 1; }
        }
        out.truncate(j);
    }
    Some(())
}

fn run(args: &[&[u8]], out: &mut Vec<u8>) -> Option<i32> {
    let clear = cli::base(args[0]) == b"clear";
    let mut explicit = None;
    let mut erase = true;
    let mut words = &args[1..];
    while let Some(arg) = words.first().and_then(|a| a.strip_prefix(b"-")) {
        words = &words[1..];
        if arg == b"-" { break; }
        if arg.is_empty() { return None; }
        for (i, &c) in arg.iter().enumerate() {
            match c {
                b'x' => erase = false,
                b'T' => {
                    explicit = if i+1 < arg.len() { Some(&arg[i+1..]) }
                        else { let name = *words.first()?; words = &words[1..]; Some(name) };
                    break;
                }
                _ => return None,
            }
        }
    }
    if clear != words.is_empty() || words.iter().any(|w| w.starts_with(b"-")) { return None; }
    if clear { words = &[b"clear"]; }
    let term = explicit.or_else(|| rt::getenv(b"TERM")).filter(|s| !s.is_empty());
    if term.is_none() && explicit.is_none() {
        if clear {
            let error: &[u8] = if rt::getenv(b"TERM").is_some() { b"'': unknown terminal type.\n" }
                else { b"TERM environment variable not set.\n" };
            let _ = sys::write_all(2, error);
            return Some(1);
        }
        say(&[b"No value for $TERM and no -T specified"]);
        return Some(2);
    }
    if rt::getenv(b"TERMCAP").is_some() || bare::fs::privileged() { return None; }
    let t = Entry::load(term?)?;
    if t.flag(6) || t.flag(7) { return None; }
    while let Some((&cap, rest)) = words.split_first() {
        words = rest;
        if out.len() > 65536 || cap.is_empty() { return None; }
        let index = |list: &[u8]| list.split(|&c| c == b' ').position(|s| s == cap);
        if cap == b"clear" {
            let Some(s) = t.string(5) else { return Some(if clear { 1 } else { 2 }); };
            append(s, &mut &[][..], out)?;
            if erase { append(t.extended(b"E3")?, &mut &[][..], out)?; }
        } else if cap == b"longname" {
            out.extend(t.long_name());
        } else if let Some(n) = index(FLAGS) {
            if !t.flag(n) { return Some(1); }
        } else if let Some(n) = index(NUMBERS) {
            let value = if n == 0 || n == 2 { dimension(&t, n, explicit.is_some()) } else { t.number(n) };
            out.extend(value.to_string().as_bytes());
            out.push(b'\n');
        } else if let Some(n) = index(STRINGS) {
            let Some(s) = t.string(n) else { return Some(1); };
            append(s, &mut words, out)?;
        } else {
            if matches!(cap, b"init" | b"reset") { return None; }
            let ext = t.extended(cap)?;
            if ext.is_empty() { return None; }
            append(ext, &mut words, out)?;
        }
    }
    Some(0)
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut out = Vec::new();
    let status = run(args, &mut out).unwrap_or_else(|| cli::original(args));
    let _ = sys::write_all(1, &out);
    status
}

// terminfo(5) names in term(5) storage order.
const FLAGS: &[u8] = b"bw am xsb xhp xenl eo gn hc km hs in da db mir msgr os eslok xt hz ul xon nxon mc5i chts nrrmc \
    npc ndscr ccc bce hls xhpa crxm daisy xvpa sam cpix lpix";
const NUMBERS: &[u8] = b"cols it lines lm xmc pb vt wsl nlab lh lw ma wnum colors pairs ncv bufsz spinv spinh maddr mjump \
    mcs mls npins orc orl orhi orvi cps widcs btns bitwin bitype";
const STRINGS: &[u8] = b"cbt bel cr csr tbc clear el ed hpa cmdch cup cud1 home civis cub1 mrcup cnorm cuf1 ll cuu1 cvvis \
    dch1 dl1 dsl hd smacs blink bold smcup smdc dim smir invis prot rev smso smul ech rmacs sgr0 \
    rmcup rmdc rmir rmso rmul flash ff fsl is1 is2 is3 if ich1 il1 ip kbs ktbc kclr kctab kdch1 kdl1 \
    kcud1 krmir kel ked kf0 kf1 kf10 kf2 kf3 kf4 kf5 kf6 kf7 kf8 kf9 khome kich1 kil1 kcub1 kll knp \
    kpp kcuf1 kind kri khts kcuu1 rmkx smkx lf0 lf1 lf10 lf2 lf3 lf4 lf5 lf6 lf7 lf8 lf9 rmm smm nel \
    pad dch dl cud ich indn il cub cuf rin cuu pfkey pfloc pfx mc0 mc4 mc5 rep rs1 rs2 rs3 rf rc vpa \
    sc ind ri sgr hts wind ht tsl uc hu iprog ka1 ka3 kb2 kc1 kc3 mc5p rmp acsc pln kcbt smxon rmxon \
    smam rmam xonc xoffc enacs smln rmln kbeg kcan kclo kcmd kcpy kcrt kend kent kext kfnd khlp kmrk \
    kmsg kmov knxt kopn kopt kprv kprt krdo kref krfr krpl krst kres ksav kspd kund kBEG kCAN kCMD \
    kCPY kCRT kDC kDL kslt kEND kEOL kEXT kFND kHLP kHOM kIC kLFT kMSG kMOV kNXT kOPT kPRV kPRT kRDO \
    kRPL kRIT kRES kSAV kSPD kUND rfi kf11 kf12 kf13 kf14 kf15 kf16 kf17 kf18 kf19 kf20 kf21 kf22 \
    kf23 kf24 kf25 kf26 kf27 kf28 kf29 kf30 kf31 kf32 kf33 kf34 kf35 kf36 kf37 kf38 kf39 kf40 kf41 \
    kf42 kf43 kf44 kf45 kf46 kf47 kf48 kf49 kf50 kf51 kf52 kf53 kf54 kf55 kf56 kf57 kf58 kf59 kf60 \
    kf61 kf62 kf63 el1 mgc smgl smgr fln sclk dclk rmclk cwin wingo hup dial qdial tone pulse hook \
    pause wait u0 u1 u2 u3 u4 u5 u6 u7 u8 u9 op oc initc initp scp setf setb cpi lpi chr cvr defc \
    swidm sdrfq sitm slm smicm snlq snrmq sshm ssubm ssupm sum rwidm ritm rlm rmicm rshm rsubm rsupm \
    rum mhpa mcud1 mcub1 mcuf1 mvpa mcuu1 porder mcud mcub mcuf mcuu scs smgb smgbp smglp smgrp smgt \
    smgtp sbim scsd rbim rcsd subcs supcs docr zerom csnm kmous minfo reqmp getm setaf setab pfxl \
    devt csin s0ds s1ds s2ds s3ds smglr smgtb birep binel bicr colornm defbi endbi setcolor slines \
    dispc smpch rmpch smsc rmsc pctrm scesc scesa ehhlm elhlm elohlm erhlm ethlm evhlm sgr1 slength";
