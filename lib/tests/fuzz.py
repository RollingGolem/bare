#!/usr/bin/env python3
"""Compares our C-library replacements with this machine's glibc on random input.
Usage: fuzz.py [kinds, default RNTKCMAD] [cases per kind, default 20000] [seed]"""
import os, random, struct, subprocess, sys, tempfile
H = os.path.dirname(os.path.abspath(__file__)); R = os.path.dirname(os.path.dirname(H)); T = os.path.join(R, 'target')
kinds = sys.argv[1] if len(sys.argv) > 1 else 'RNTKCMAD'; N = int(sys.argv[2]) if len(sys.argv) > 2 else 20000; rnd = random.Random(int(sys.argv[3]) if len(sys.argv) > 3 else 1)
if not os.environ.get('NOBUILD'):
    os.makedirs(T, exist_ok=True)
    subprocess.run(['gcc', '-O1', '-w', H + '/oracle.c', '-o', T + '/oracle'], check=True)
    line = next(l for l in open(R + '/build.sh') if l.startswith('RUSTFLAGS='))
    flags = line.split('"')[1].replace('$PWD', R)
    subprocess.run(['cargo', 'build', '-q', '--release', '--offline', '-p', 'bare', '--example', 'answer'], cwd=R, env=dict(os.environ, RUSTFLAGS=flags), check=True, stderr=subprocess.DEVNULL)
pick = rnd.choice; ri = rnd.randint
UNI = 'éÉßẞæÆσςΣкКKıİſǅαΩ一二가\u0301\u200b\u00a0€²½ªﬁ😀𝐀ñÑ'
def uni():
    r = rnd.random()
    c = ord(pick(UNI)) if r < .5 else ri(128, 0x2ff) if r < .7 else ri(0x300, 0xffff) if r < .9 else ri(0x10000, 0x1ffff)
    return 'x' if 0xd800 <= c < 0xe000 else chr(c)
def text(n, al='aabbc', u=.08): return ''.join(uni() if rnd.random() < u else pick(al) for _ in range(ri(0, n)))
def cls(): return '[:%s:]' % pick('alpha digit alnum upper lower space blank punct print graph cntrl xdigit foo'.split())
def bracket():
    s = pick(['', '', '^'])
    for _ in range(ri(1, 4)):
        s += pick([lambda: pick('abcABC_-]^\\[ .19'), cls, lambda: pick('aAb1') + '-' + pick('zZc9'), uni, lambda: '[=%s=]' % pick('aeéA'), lambda: '[.%s.]' % pick('a-é'), lambda: uni() + '-' + uni()])()
    return '[' + s + ']'
def rx(d=0):
    r = rnd.random()
    if d > 3 or r < .45: a = pick(['a', 'b', 'c', 'a', 'b', '.', 'ab', '\\.'])
    elif r < .55: a = bracket()
    elif r < .8: a = '(' + rx(d + 1) + ')'
    elif r < .84: a = pick(['^', '$', '\\b', '\\B', '\\<', '\\>', '\\w', '\\W', '\\s', '\\S', '\\`', "\\'"])
    elif r < .87: a = uni()
    elif r < .88: a = pick(['\\1', '\\2'])
    elif r < .89: a = pick('*+?{})|')
    else: a = pick(['a', 'b', 'c'])
    if rnd.random() < .35: a += pick(['*', '+', '?', '{2}', '{1,2}', '{0,2}', '{2,}', '{,2}', '{0}', '*?', '{1,2}*'])
    if rnd.random() < .45: a += rx(d + 1)
    if rnd.random() < .12: a += '|' + rx(d + 1)
    return a
LOC = ['en_US.UTF-8'] * 6 + ['C.UTF-8'] * 2 + ['C']
def num():
    r = rnd.random()
    if r < .3: s = str(ri(0, 10 ** ri(1, 30)))
    elif r < .7: s = '%d.%s' % (ri(0, 10 ** ri(1, 8)), ''.join(pick('0123456789') for _ in range(ri(0, 30))))
    elif r < .8: s = '0x%x.%xp%d' % (ri(0, 1 << 70), ri(0, 1 << ri(1, 70)), ri(-200, 200))
    elif r < .9: s = '%d.5' % ri(0, 100)
    else: s = pick(['inf', 'nan', '-nan', 'INFINITY', '0', '.5', '5.', '.', '', '0x', '0x.8', '0x1p', '1e', '1e+', 'nan(12)', '1_0', '0x1.8p3z', '1e5000', '1e-5000', '3.6e-4951', '1.18973149535723176502e4932', '1.18973149535723176509e4932', '1.8e-4951'])
    if rnd.random() < .25: s += 'e%d' % pick([ri(-30, 30), ri(-400, 400), ri(-4960, 4940)])
    return pick(['', '', '', '-', '+', ' ', ' -']) + s + pick([''] * 9 + ['x'])
ZONES = ['-', '', 'UTC', 'America/New_York', 'Europe/London', 'Australia/Lord_Howe', 'Asia/Kolkata', 'America/Nuuk', 'Europe/Dublin', 'Africa/Casablanca', 'foo', 'EST5EDT', 'EST5EDT4,M3.2.0,M11.1.0', '<-03>3', 'CET-1CEST,M3.5.0,M10.5.0/3',
         'NZST-12NZDT,M9.5.0,M4.1.0/3', 'XXX3YYY,J60/1:30,300', 'XXX3YYY2:30,59/0,J365/23', 'AB5', 'XXX-3:30:15', 'Pacific/Apia', 'America/Sao_Paulo', 'nope/zone', 'Antarctica/Troll']
def q(op, *f): return op.encode() + bytes([len(f)]) + b''.join(struct.pack('<I', len(x)) + x for x in [x if isinstance(x, bytes) else str(x).encode() for x in f])
def case(k, i):
    if k == 'R': return pick(LOC), ri(0, 3) // 3, rx(), text(ri(1, 14), 'aabbc' if rnd.random() < .8 else 'aAbB1_ .-]')
    if k == 'N': return ''.join(c for c in '-+ #0' if rnd.random() < .2), pick([0, 0, ri(1, 40)]), pick(['', '', ri(0, 25)]), pick('fFeEgGaA'), num()
    if k == 'T':
        f = ''.join('%' + ''.join(pick('_-0^#') for _ in range(ri(0, 1))) + pick(['', '', '', str(ri(1, 14))]) + pick([''] * 6 + ['E', 'O']) + pick('aAbBcCdDeFgGhHIjklmMnpPrRsStTuUVwWxXyYzZ%qN') + pick(['', ' ', '|']) for _ in range(ri(1, 6)))
        return pick(['en_US.UTF-8', 'C']), pick(ZONES), f, pick([ri(0, 1 << 31), ri(-(1 << 33), 1 << 34), ri(1 << 31, 1 << 36)])
    if k == 'K':
        # Two strings that differ little, or their order would rarely be close.
        a = ''.join(pick('aAbB19_.-+ ~') if rnd.random() < .85 else pick(UNI) for _ in range(ri(1, 7))); b = list(a)
        for _ in range(ri(1, 3)):
            q = ri(0, len(b)); r = rnd.random()
            if r < .4: b.insert(q, pick('aAbB19_.-+ ~é'))
            elif b and r < .7: del b[q - 1]
            elif len(b) > 1: q = max(q, 2); b[q - 1], b[q - 2] = b[q - 2], b[q - 1]
        return ['en_US.UTF-8', a, ''.join(b)]
    if k == 'C': return (i if N > 100000 else ri(1, 0x10ffff),)
    if k == 'M':
        h = bytes(pick(b'aaab') for _ in range(pick([ri(0, 40), ri(0, 600)]))); a = ri(0, len(h))
        return h, pick([h[a:a + ri(0, 40)], bytes(pick(b'aab') for _ in range(ri(0, 20))), h, h + b'a'])
    if k == 'A': return (pick([lambda: '.'.join(str(pick([ri(0, 300), ri(0, 9), '0x1f', '017', ''])) for _ in range(ri(1, 5))), lambda: ':'.join(pick(['', '', '%x' % ri(0, 70000), '1.2.3.4']) for _ in range(ri(2, 9))), lambda: '::' + '%x' % ri(0, 65535)])(),)
def day():
    y, m, d = pick([ri(1970, 2037), ri(1, 9999), ri(0, 99), 2026]), ri(1, 12), pick([ri(1, 28), ri(1, 28), ri(1, 31)]); M = pick('Jan Feb March apr May june Jul aug. Sept OCT November dec'.split())
    return pick([f'{y}-{m:02}-{d:02}'] * 4 + [f'{y}/{m}/{d}', f'{m}/{d}/{y}', f'{m}/{d}', f'{d} {M} {y}', f'{d}-{M}-{y}', f'{M} {d}, {y}', f'{M} {d}', f'{d} {M}', f'{y:04}{m:02}{d:02}', f'{M}-{d}-{y}', f'{M} {d} {y}'])
def clock(): h, m = ri(0, 23), ri(0, 59); s = f'{ri(0, 59):02}'; return pick([f'{h:02}:{m:02}'] * 3 + [f'{h}:{m:02}:{s}', f'{h}:{m:02}:{s}.{ri(0, 99999)}', f'{ri(0, 13)}{pick(["", " "])}{pick(["am", "PM", "p.m."])}', f'{h % 12 + 1}:{m:02} pm', f'{h:02}{m:02}', f'{h}'])
def zone(): return pick(['UTC', 'Z', 'GMT', 'EST', 'cest', 'CDT', 'CST', '+0530', '-07', '+01:30', 'UTC+3', 'GMT-0400', 'A', 'y', 'EST DST', 'JST'])
def span(): u = pick('year month fortnight week day hour minute min sec second'.split()); return pick([f'{ri(0, 40)} {u}s ago', f'{pick("+-")}{ri(0, 40)} {u}s', f'{ri(1, 9)}{u}', f'next {u}', f'last {u}', f'{pick(["third", "first", "this", "twelfth"])} {u}', 'yesterday', 'tomorrow', 'today', 'now', f'{u} ago', f'-{ri(0, 9)}.{ri(0, 99)} seconds'])
def when():
    if rnd.random() < .05: return '@' + pick(['', '-']) + str(ri(0, 1 << 34)) + pick(['', '.%d' % ri(0, 10**10)])
    v = [f() for f, p in ((day, .6), (clock, .6), (zone, .25), (span, .3), (span, .1), (lambda: pick(['mon', 'Tuesday', 'next fri', 'last sunday', 'third wed', 'sat,', '2 thu']), .12), (lambda: pick(['T', 'foo', '(note)', '7', '2024', ',', '-']), .05)) if rnd.random() < p]
    if rnd.random() < .25: rnd.shuffle(v)
    return pick(['', ' ']) .join(v) if rnd.random() < .06 else 'T'.join(v[:2]) if rnd.random() < .1 else ' '.join(v)
def dates():
    bad = []; n = 0
    for z in ['UTC', 'America/Chicago', 'Europe/London', 'Asia/Kolkata', 'Australia/Lord_Howe']:
        w = [when() for _ in range(N // 5)]; n += len(w); w = [x for x in w if x.strip()]
        r = subprocess.run(['stdbuf', '-oL', 'date', '-f', '-', '+%s.%N'], input='\n'.join(w).encode(), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env={'PATH': '/usr/bin', 'TZ': z, 'LC_ALL': 'C'}).stdout.decode().splitlines()
        o = subprocess.run([T + '/release/examples/answer'], input=b''.join(q('D', z, x) for x in w), stdout=subprocess.PIPE).stdout; v = []; i = 0
        while i < len(o): l, = struct.unpack_from('<I', o, i); v.append(o[i + 4:i + 4 + l].decode()); i += 4 + l
        for x, a, b in zip(w, r, v, strict=True):
            a = '' if a.startswith('date:') else a
            if a != b and not (a and b and abs(float(a) - float(b)) < 3): bad.append((x, z, a, b))
    print(f'D: {n} cases, {len(bad)} differ')
    for b in sorted(bad, key=lambda b: len(b[0]))[:int(os.environ.get('SHOW', 12))]: print('  ', b)
    return len(bad)
bad = 0
if 'D' in kinds: bad += dates(); kinds = kinds.replace('D', '')
for k in kinds:
    cs = [case(k, i) for i in range(1, N + 1)]
    cs = [c for c in cs if not any('\0' in x if isinstance(x, str) else b'\0' in x if isinstance(x, bytes) else 0 for x in c)]
    inp = b''.join(q(k, *c) for c in cs)
    def run(p):
        r = subprocess.run([p], input=inp, stdout=subprocess.PIPE, timeout=25, env={'PATH': '/usr/bin'}); o = r.stdout; v = []; i = 0
        while i < len(o): n, = struct.unpack_from('<I', o, i); v.append(o[i + 4:i + 4 + n]); i += 4 + n
        return v, r.returncode
    (a, ra), (b, rc) = run(T + '/oracle'), run(T + '/release/examples/answer')
    while ra < 0:  # glibc itself crashed: skip that question
        print(f'  glibc died on {cs[len(a)]}'); del cs[len(a)]; inp = b''.join(q(k, *c) for c in cs); (a, ra), (b, rc) = run(T + '/oracle'), run(T + '/release/examples/answer')
    d = [(c, x, y) for c, x, y in zip(cs, a, b) if x != y and x not in (b'slow', b'fail')]; bad += len(d) + (len(a) != len(b))
    whole = '' if k != 'R' else ', %d in more than groups' % sum(x.split(b')')[0] != y.split(b')')[0] for _, x, y in d)
    print(f'{k}: {len(cs)} cases, {len(d)} differ{whole}' + ('' if len(a) == len(b) else f'; STOPPED after {len(b)} (exit {rc}) at {cs[len(b)]}'))
    d.sort(key=lambda e: (e[1].split(b')')[0] == e[2].split(b')')[0], sum(len(str(x)) for x in e[0])))
    for c, x, y in d[:int(os.environ.get('SHOW', 12))]: print('  ', c, '\n      glibc', x[:200], '\n      ours ', y[:200])
sys.exit(bad > 0)
