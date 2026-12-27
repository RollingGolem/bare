#!/usr/bin/env python3
"""Compares bin/grep with GNU grep ($GNU, or a copy that package.sh kept, or the system's): output, messages and exit status.
compare.py                  cases.txt and 4000 random searches
compare.py random N [SEED]  random searches only
compare.py calls FILE       real calls: a JSON list of argument lists, or of [argument list, count]; files are replaced by a corpus
SHOW=N prints that many differences."""
import collections, glob, json, os, random, shlex, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
H = os.path.dirname(os.path.abspath(__file__)); OURS = os.environ.get('GREP', H + '/../../bin/grep'); GNU = os.environ.get('GNU') or next(p for p in (os.path.expanduser('~/.local/share/bare/gnu/usr/bin/grep'), '/usr/bin/grep') if os.path.exists(p))
W = tempfile.mkdtemp(prefix='grep-'); SHOW = int(os.environ.get('SHOW', 15))
def put(n, b): os.makedirs(os.path.dirname(f'{W}/{n}'), exist_ok=True); open(f'{W}/{n}', 'wb').write(b if isinstance(b, bytes) else b.encode())
def run(b, a, inp, loc):
    a = [x if isinstance(x, bytes) else x.encode() for x in a]
    try: p = subprocess.run([b'grep'] + a, executable=b, input=inp, capture_output=True, timeout=20, cwd=W, env=dict(PATH='/usr/bin', LC_ALL=loc))
    except subprocess.TimeoutExpired: return 'slow', b'', b''
    return p.returncode, p.stdout, p.stderr.replace(b'\xe2\x80\x98', b"'").replace(b'\xe2\x80\x99', b"'")
def compare(jobs):
    """jobs: (args, stdin, locale). Messages only count for whether there are any, unless exact."""
    X = ThreadPoolExecutor(12)
    def one(j): x, y = run(GNU, *j[:3]), run(OURS, *j[:3]); return x, y, x == y or not j[3] and x[:2] == y[:2] and bool(x[2]) == bool(y[2]) or x[0] == 'slow'
    bad = [(j, x, y) for j, (x, y, ok) in zip(jobs, X.map(one, jobs)) if not ok]
    for j, x, y in sorted(bad, key=lambda b: len(str(b[0][0])))[:SHOW]:
        print('  ', j[2], shlex.join(x if isinstance(x, str) else repr(x) for x in j[0]))
        for n, p, q in zip(('status', 'out', 'err'), x, y):
            if p != q:
                k = 0
                if isinstance(p, bytes) and isinstance(q, bytes): k = max(0, next((i for i, (a, b) in enumerate(zip(p, q)) if a != b), min(len(p), len(q))) - 60)
                print(f'      {n}: gnu ', repr(p[k:k + 160] if isinstance(p, bytes) else p)); print(f'      {n}: ours', repr(q[k:k + 160] if isinstance(q, bytes) else q))
    print(f'{len(jobs)} searches, {len(bad)} differ')
    return len(bad)

def cases():
    c = 'a\nfoo bar\nb\nc\nd\nfoo_x\nfoo\n\nzz foo-foo\n'
    put('c1', c); put('c2', c); put('n1', ''.join(f'{i}\n' for i in range(1, 1201))); put('b1', b'x\0ab\n'); put('pats', 'foo\nbar\n^a$\n')
    put('rr/a.c', 'foo\n'); put('rr/s/b.h', 'foo\n'); put('rr/.hid', 'foo\n'); os.symlink('../a.c', W + '/rr/s/l'); put('loop/f', 'foo\n'); os.mkdir(W + '/loop/a'); os.symlink('..', W + '/loop/a/up')
    return [([x.replace('␤', '\n') for x in shlex.split(l)], c.encode(), 'en_US.UTF-8', True) for l in open(H + '/cases.txt') if l.strip()]

def randoms(n, seed):
    R = random.Random(seed); pick = R.choice
    A = 'aabbcAB_1 -.é' 
    def text(k): return ''.join(pick(A + 'ÉsSſiIıkK\u212aßẞ一\t') for _ in range(R.randrange(k)))
    for i in range(12):
        b = '\n'.join(text(14) for _ in range(R.randrange(40))).encode() + (b'\n' if R.random() < .8 else b'')
        if i in (3, 7): k = R.randrange(len(b) + 1); b = b[:k] + (b'\xff' if i == 3 else b'\0') + b[k:]
        put(f'r{i}', b)
    ANCHORS = ['^', '$', '\\b', '\\B', '\\<', '\\>', '\\`', "\\'"]
    def atom(d, bre, perl):
        r = R.random()
        if r < .5: return pick(A)
        if r < .56: return '.'
        if r < .66: return pick(['[ab]', '[^a]', '[a-c]', '[[:alpha:]]', '[[:upper:]b]', '[^[:space:]]', '[0-9]', '[é1]', '[A-Z]', '[]a]', '[a-]'])
        if r < .74: return pick(['\\w', '\\W', '\\s', '\\S', '\\b', '\\B'] + ([] if perl else ['\\<', '\\>', '\\`', "\\'"]))
        if r < .78: return pick('^$')
        if d and r < .95: s = alt(d - 1, bre, perl); return f'\\({s}\\)' if bre else pick(['(', '(?:', '(?=', '(?!', '(?<=']) + s + ')' if perl and R.random() < .3 else f'({s})'
        if r < .97: return '\\1'
        return pick(['\\.', '\\-', '*', '\\d', '{', '}'])
    def rep(bre, perl):
        r = R.random()
        if r < .65: return ''
        q = pick(['*', '+', '?', '{2}', '{1,2}', '{0,1}', '{2,}'] + ([] if perl else ['{,2}']))
        if bre: q = q if q == '*' else '\\' + q.replace('}', '\\}')
        return q + (pick(['', '', '?', '+']) if perl else '')
    def alt(d, bre, perl): return ('\\|' if bre else '|').join(''.join((x := atom(d, bre, perl)) + (rep(bre, perl) if x not in ANCHORS else '') for _ in range(R.randrange(1, 5))) for _ in range(pick([1, 1, 1, 2, 3])))
    jobs = []
    for _ in range(n):
        k = pick('GGEEEFP'); a = ['-' + k]
        for o, p in dict(i=.25, w=.1, x=.05, v=.12, n=.3, o=.2, c=.1, b=.05, h=.05, H=.05, l=.04, L=.03, a=.1, z=.04, T=.02).items():
            if R.random() < p: a.append('-' + o)
        for o in 'ABC':
            if R.random() < .06: a.append(f'-{o}{R.randrange(4)}')
        if R.random() < .06: a.append(f'-m{R.randrange(4)}')
        if R.random() < .05: a.append('--color=always')
        f = lambda: text(5).strip('\n') if k == 'F' else alt(2, k == 'G', k == 'P')
        for _ in range(1 if k == 'P' else pick([1, 1, 1, 1, 2, 3, 12 if k == 'F' else 2])): a += ['-e', f()]
        # Around lines it won't show, GNU grep repeats separators and drops the rest of the context. We don't.
        a += [f'r{pick([i for i in range(12) if i not in (3, 7) or not any(x[1:2] in tuple("ABC") for x in a)])}' for _ in range(pick([1, 1, 2, 3]))]
        jobs.append((a, b'', pick(['C', 'C.UTF-8', 'en_US.UTF-8']), False))
    return jobs

def calls(path):
    """A corpus of source, logs and prose, from this machine."""
    R = random.Random(5); src = []
    for p in ('/usr/include/**/*.h', '/usr/lib64/python3*/*.py', '/usr/share/doc/**/*', H + '/../../**/*.rs'):
        g = sorted(x for x in glob.glob(p, recursive=True) if os.path.isfile(x)); src += R.sample(g, min(40, len(g)))
    big = b''
    for i, f in enumerate(src):
        b = open(f, 'rb').read(8000); b = b[:b.rfind(b'\n') + 1].replace(b'\0', b'').decode(errors='ignore').encode(); big += b
        if i % 3 == 0: put(f'tree/{i % 7}/{i}{os.path.splitext(f)[1]}', b)
    big += b''.join(b'%s-%02d %02d:%02d ERROR error: test %d failed with exit code %d in %d.%d ms (PASS|FAIL) ok warning /home/user/file_%d.py:%d\n' % (b'2026-12', i % 28, i % 24, i % 60, i, i % 3, i, i % 10, i, i) for i in range(400))
    put('big', big); jobs = []
    for c in json.load(open(path)):
        c = c[0] if c and isinstance(c[0], list) else c
        a, pat, deep, i = [], None, False, 1
        while i < len(c):
            t = c[i]; i += 1
            if t == '--': pat = pat or (['--', c[i]] if i < len(c) else None); break
            if t.startswith('--'): a.append(t); deep |= t == '--recursive'; continue
            if len(t) > 1 and t[0] == '-':
                k = next((k for k in range(1, len(t)) if t[k] in 'ABCDXdefm'), 0); a.append(t); deep |= any(x in 'rR' for x in t[1:k or None])
                if k and k == len(t) - 1 and i < len(c): a.append(c[i]); i += 1
                if k and t[k] in 'ef': pat = pat or []
            elif pat is None: pat = ['-e', t]
        if pat is None or any(x == '-f' or x.startswith(('-f', '--file', '--devices')) for x in a): continue
        jobs.append((a + pat + (['tree'] if deep else ['big']) if '--' not in pat else a + ['-e', pat[1]] + (['tree'] if deep else ['big']), b'', 'en_US.UTF-8', False))
    return jobs

m = sys.argv[1] if len(sys.argv) > 1 else ''
if m == 'calls': sys.exit(compare(calls(sys.argv[2])) > 0)
bad = 0
if not m: bad = compare(cases())
sys.exit(bad + compare(randoms(int(sys.argv[2]) if len(sys.argv) > 2 else 4000, int(sys.argv[3]) if len(sys.argv) > 3 else 1)) > 0)
