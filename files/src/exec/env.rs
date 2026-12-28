use super::*;

fn inherited() -> impl Iterator<Item = Arg> {
    let mut p = unsafe { rt::ENVP };
    core::iter::from_fn(move || unsafe {
        let s = *p;
        if s.is_null() { return None; }
        p = p.add(1);
        Some(core::slice::from_raw_parts(s, sys::strlen(s)))
    })
}

fn key(s: &[u8]) -> &[u8] { &s[..rt::memchr(s, b'=').unwrap_or(s.len())] }

fn unique(mut names: Vec<&[u8]>) -> Vec<&[u8]> {
    names.sort_unstable();
    names.dedup();
    names
}

/// Replace the first occurrence in place. Unsetting removes every copy.
pub(super) fn changed<'a>(clear: bool, unset: &[Arg], set: &[&'a [u8]]) -> Vec<&'a [u8]> {
    let mut vars = vec![];
    let names = unique(unset.iter().copied().chain(set.iter().map(|s| key(s))).collect());
    let mut slot = vec![None; names.len()];
    let find = |k: &[u8]| names.binary_search(&k).ok();
    for k in unset { slot[find(k).unwrap()] = Some(usize::MAX); }
    if !clear {
        for s in inherited() {
            let k = key(s);
            if let Some(i) = find(k).filter(|_| k.len() < s.len()) {
                if slot[i] == Some(usize::MAX) { continue; }
                slot[i].get_or_insert(vars.len());
            }
            vars.push(s);
        }
    }
    for &s in set {
        let v = &mut slot[find(key(s)).unwrap()];
        match *v {
            None | Some(usize::MAX) => { *v = Some(vars.len()); vars.push(s); }
            Some(i) => vars[i] = s,
        }
    }
    vars
}

fn output<'a>(values: impl Iterator<Item = &'a [u8]>, end: u8) {
    let mut buf = Vec::new();
    for v in values {
        buf.extend(v);
        buf.push(end);
        if buf.len() >= 64 << 10 { write(&buf); buf.clear(); }
    }
    if !buf.is_empty() { write(&buf); }
}

pub(super) fn printenv(args: Args) -> i32 {
    const LONG: &[Long] = &[opt("null", b'0', 0), HELP, VERSION];
    let mut o = options(args, b"u", LONG);
    let mut end = b'\n';
    while let Some((c, _)) = o.next() {
        match c {
            256 | 257 => return info(c, b"Usage: printenv [-0|--null] [NAME]...\nPrint each named value, or the whole environment. -0 ends entries with NUL.\n"),
            0x30 => end = 0,
            0x69 | 0x75 => invalid(),
            _ => o.invalid(c),
        }
    }
    if o.free.is_empty() { output(inherited(), end); return 0; }
    let mut missing = false;
    if let [name] = o.free.as_slice() {
        if name.is_empty() || name.contains(&b'=') { return 1; }
        missing = true;
        output(inherited().filter_map(|s| {
            let v = s.strip_prefix(*name)?.strip_prefix(b"=")?;
            missing = false;
            Some(v)
        }), end);
        return missing as i32;
    }
    // Index only the requested names. A name can occur repeatedly in envp.
    let names = unique(o.free.clone());
    let mut values = vec![vec![]; names.len()];
    for s in inherited() {
        let k = key(s);
        if k.is_empty() || k.len() == s.len() { continue; }
        if let Ok(i) = names.binary_search(&k) { values[i].push(&s[k.len() + 1..]); }
    }
    output(o.free.iter().flat_map(|&k| {
        let v = &values[names.binary_search(&k).unwrap()];
        missing |= v.is_empty();
        v.iter().copied()
    }), end);
    missing as i32
}

const HINT: &[u8] = b"use -[v]S to pass options in shebang lines";
fn debug(s: &[&[u8]]) {
    let mut line = s.concat();
    line.push(b'\n');
    let _ = sys::write_all(2, &line);
}

pub(super) fn run(args: Args) -> i32 {
    const LONG: &[Long] = &[
        opt("argv0", b'a', 1), opt("ignore-environment", b'i', 0), opt("null", b'0', 0),
        opt("unset", b'u', 1), opt("chdir", b'C', 1), Long("default-signal", 258, 2),
        Long("ignore-signal", 259, 2), Long("block-signal", 260, 2), Long("list-signal-handling", 261, 0),
        opt("debug", b'v', 0), opt("split-string", b'S', 1), HELP, VERSION,
    ];
    let (mut clear, mut verbose, mut null) = (false, false, false);
    let (mut unset, mut dir, mut first) = (vec![], None, None);
    let mut signals = signal::Changes::default();
    let mut expanded = vec![];
    let mut start = 0;
    let mut room = 8 << 20;
    let free = 'parse: loop {
        let input = if expanded.is_empty() { args } else { &expanded[start..] };
        let mut o = options(input, b"aCuS", LONG);
        while let Some((c, v)) = o.next() {
            match c {
                256 | 257 => return info(c, b"Usage: env [OPTION]... [-] [NAME=VALUE]... [COMMAND [ARG]...]\nRun COMMAND or print the resulting environment.\n  -i, --ignore-environment  start empty (also -)\n  -u, --unset=NAME          remove NAME\n  -0, --null                end entries with NUL\n  -a, --argv0=ARG           change the first argument\n  -C, --chdir=DIR           change directory\n  -S, --split-string=TEXT   split TEXT into arguments, e.g. on a #! line\n  -v, --debug               show each step\n  --block-signal[=LIST], --default-signal[=LIST], --ignore-signal[=LIST]\n  --list-signal-handling    show ignored and blocked signals\n"),
                258..=260 => signals.add(c, v),
                261 => signals.list = true,
                0x61 => first = v,
                0x69 => clear = true,
                0x30 => null = true,
                0x75 => unset.push(v.unwrap()),
                0x43 => dir = v,
                0x76 => verbose = true,
                0x53 => {
                    // An attached option argument is the suffix of its original word.
                    let s = v.unwrap();
                    let i = input.iter().position(|a| a.as_ptr_range().end == s.as_ptr_range().end).unwrap();
                    let mut next = vec![args[0]];
                    split(s, verbose, &mut next, &mut room);
                    // Reuse the consumed slots so repeated -S never recopies a long tail.
                    if expanded.is_empty() { expanded = args.to_vec(); }
                    let mut end = start + i + 1;
                    if next.len() > end {
                        let n = expanded.len();
                        let spare = n.max(next.len() - end);
                        expanded.resize(n + spare, args[0]);
                        expanded.copy_within(end..n, end + spare);
                        end += spare;
                    }
                    start = end - next.len();
                    expanded[start..end].copy_from_slice(&next);
                    continue 'parse;
                }
                _ if space(c as u8) => {
                    cli::say(&[b"invalid option -- '", &[c as u8], b"'"]);
                    mistake(&[HINT]);
                }
                _ => o.invalid(c),
            }
        }
        break o.free;
    };
    let mut rest = free.as_slice();
    if rest.first() == Some(&&b"-"[..]) { clear = true; rest = &rest[1..]; }
    if clear {
        if verbose { debug(&[b"cleaning environ"]); }
        unset.clear();
    }
    for &k in &unset {
        if verbose { debug(&[b"unset:    ", k]); }
        if k.is_empty() || k.contains(&b'=') { die(125, &[b"cannot unset ", &quoted(k), b": Invalid argument"]); }
    }
    let n = rest.iter().take_while(|a| a.contains(&b'=')).count();
    let (set, cmd) = rest.split_at(n);
    if verbose { for s in set { debug(&[b"setenv:   ", s]); } }
    let vars = (clear || !unset.is_empty() || n != 0).then(|| changed(clear, &unset, set));
    if cmd.is_empty() {
        if dir.is_some() { mistake(&[b"must specify command with --chdir (-C)"]); }
        if first.is_some() { mistake(&[b"must specify command with --argv0 (-a)"]); }
        let end = if null { 0 } else { b'\n' };
        if let Some(v) = vars { output(v.into_iter(), end); } else { output(inherited(), end); }
        return 0;
    }
    if null { mistake(&[b"cannot specify --null (-0) with command"]); }
    signals.apply(verbose);
    if let Some(d) = dir {
        if verbose { debug(&[b"chdir:    ", &named(d)]); }
        if unsafe { sys::chdir(d.as_ptr()) } < 0 { die(125, &[b"cannot change directory to ", &named(d), b": ", &sys::strerr(sys::errno())]); }
    }
    if verbose {
        if let Some(a) = first { debug(&[b"argv0:     ", &named(a)]); }
        debug(&[b"executing: ", cmd[0]]);
        for (i, &a) in cmd.iter().enumerate() {
            debug(&[format!("   arg[{i}]= ").as_bytes(), &quoted(if i == 0 { first.unwrap_or(a) } else { a })]);
        }
    }
    let st = failed(cmd[0], exec(cmd, first, vars.as_deref()));
    if st == 127 && cmd[0].iter().any(|&c| space(c)) { say(&[HINT]); }
    st
}

/// Split a shebang word. Substitutions are literal and use the original environment.
fn split(s: Arg, verbose: bool, words: &mut Vec<Arg>, room: &mut usize) {
    let (mut i, mut quote, mut word) = (0, 0, false);
    let mut buf = Vec::with_capacity(s.len() + 1);
    while i < s.len() {
        let mut c = s[i];
        i += 1;
        if quote == 0 {
            if space(c) || c == b'\\' && s.get(i) == Some(&b'_') {
                if c == b'\\' { i += 1; }
                if word { buf.push(0); word = false; }
                continue;
            }
            if !word && c == b'#' { break; }
        }
        if matches!(c, b'\'' | b'"') && (quote == 0 || c == quote) {
            quote ^= c;
            word = true;
            continue;
        }
        if c == b'$' && quote != b'\'' {
            let start = i - 1;
            let valid = |c: &u8| c.is_ascii_alphabetic() || *c == b'_';
            if s.get(i) != Some(&b'{') || !s.get(i + 1).is_some_and(valid) {
                die(125, &[b"only ${VARNAME} expansion is supported, error at: ", &s[start..]]);
            }
            i += 1;
            let k = i;
            while i < s.len() && (valid(&s[i]) || s[i].is_ascii_digit()) { i += 1; }
            if s.get(i) != Some(&b'}') { die(125, &[b"only ${VARNAME} expansion is supported, error at: ", &s[start..]]); }
            let v = rt::getenv(&s[k..i]);
            i += 1;
            if let Some(v) = v {
                if verbose { debug(&[b"expanding ", &s[start..i], b" into ", &quoted(v)]); }
                if buf.len() + v.len() > *room { die(125, &[b"argument list too long"]); }
                buf.extend(v);
                word = true;
            } else if verbose { debug(&[b"replacing ", &s[start..i], b" with null string"]); }
            continue;
        }
        if c == b'\\' && (quote != b'\'' || matches!(s.get(i), Some(b'\'' | b'\\'))) {
            let Some(&e) = s.get(i) else { die(125, &[b"invalid backslash at end of string in -S"]); };
            i += 1;
            c = match e {
                b'c' if quote == 0 => break,
                b'c' => die(125, &[b"'\\c' must not appear in double-quoted -S string"]),
                b'f' => 12, b'n' => 10, b'r' => 13, b't' => 9, b'v' => 11, b'_' => b' ',
                b'\\' | b'\'' | b'"' | b'#' | b'$' => e,
                _ => die(125, &[b"invalid sequence '\\", &[e], b"' in -S"]),
            };
        }
        buf.push(c);
        word = true;
    }
    if quote != 0 { die(125, &[b"no terminating quote in -S string"]); }
    if word { buf.push(0); }
    if buf.is_empty() { return; }
    // Nested -S can expand back to itself. Bound the storage kept as argv.
    *room = room.checked_sub(buf.len() + 256).unwrap_or_else(|| die(125, &[b"argument list too long"]));
    let packed: Arg = buf.leak();
    if verbose { debug(&[b"split -S:  ", &quoted(s)]); }
    for (i, a) in packed[..packed.len() - 1].split(|&c| c == 0).enumerate() {
        if verbose { debug(&[if i == 0 { b" into:    " } else { b"     &    " }, &quoted(a)]); }
        words.push(a);
    }
}
