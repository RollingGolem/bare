#!/usr/bin/env python3
"""Compares our tools with the originals: output, messages and exit status.
compare.py TOOL...           the cases in tests/TOOL.txt
compare.py random TOOL [N] [SEED]   random calls on the same files
compare.py calls TOOL FILE   real calls that only read, run in the current folder: a JSON list of [argument list, count]
The originals come from $ORIG, by default ~/.local/share/bare/gnu/usr/bin. SHOW=N prints that many differences."""
import glob, json, os, random, re, resource, shlex, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
H = os.path.dirname(os.path.abspath(__file__)); OURS = os.environ.get('OURS', H + '/../bin'); ORIG = os.environ.get('ORIG', os.path.expanduser('~/.local/share/bare/gnu/usr/bin')); SHOW = int(os.environ.get('SHOW', 15))
def clean(b): return re.sub(rb'IO error for operation on [^:]*: ', b'', b).replace(b'\xe2\x80\x98', b"'").replace(b'\xe2\x80\x99', b"'")
MB = 1 << 20
def limits():
    """A tool that runs away must not take the machine with it."""
    resource.setrlimit(resource.RLIMIT_AS, (1024 * MB,) * 2); resource.setrlimit(resource.RLIMIT_FSIZE, (16 * MB,) * 2); resource.setrlimit(resource.RLIMIT_CPU, (20, 20)); resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
def run(d, tool, args, cwd, inp=b'', env={}):
    """args: a list, or a shell script in which the tool goes by its name."""
    e = dict(os.environ, PATH=d + ':/usr/bin', ORIG=ORIG, LC_ALL='en_US.UTF-8', TZ='America/Chicago', **env)
    try:
        # To files, which have a limit, not to pipes, which would fill our own memory.
        with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
            a, x = (['/usr/bin/bash', '-c', args], None) if isinstance(args, str) else ([tool] + args, f'{d}/{tool}')
            p = subprocess.run(a, executable=x, input=inp, stdout=out, stderr=err, timeout=10, cwd=cwd, env=e, preexec_fn=limits)
            out.seek(0); err.seek(0)
            return p.returncode, out.read(), clean(err.read())
    except subprocess.TimeoutExpired: return 'slow', b'', b''
def report(bad, total, what):
    for name, x, y in bad[:SHOW]:
        print('  ', name)
        for n, p, q in zip(('status', 'out', 'err', 'files'), x, y):
            if p != q:
                k = max(0, next((i for i, (a, b) in enumerate(zip(p, q)) if a != b), min(len(p), len(q))) - 50) if isinstance(p, bytes) and isinstance(q, bytes) else 0
                print(f'      {n}: orig', repr(p[k:k + 150] if isinstance(p, bytes) else p)); print(f'      {n}: ours', repr(q[k:k + 150] if isinstance(q, bytes) else q))
    print(f'{what}: {total} compared, {len(bad)} differ')
    return len(bad)
def fixture(d):
    """The same files each time, times included."""
    os.makedirs(d)
    def put(n, b, t=1700000000, mode=0o644):
        p = f'{d}/{n}'; os.makedirs(os.path.dirname(p), exist_ok=True); open(p, 'wb').write(b if isinstance(b, bytes) else b.encode()); os.chmod(p, mode); os.utime(p, ns=(t * 10**9 + 123456789,) * 2)
    put('t', 'one\ntwo\nthree\nfour\nfive\n\n\nsix  six\tsix\nseven\neight\n'); put('nonl', 'a\nb\nc'); put('empty', ''); put('num', ''.join(f'{i}\n' for i in range(1, 30001)))
    put('bin', bytes(range(256)) + b'\r\n\r\nx\r'); put('zero', b'a\0b\0c\0d'); put('utf', 'é\nÉcole\nstraße\nΣας\n一二\n'); put('long', 'x' * 200000 + '\ny\n')
    put('dir/a.c', 'int a;\n', 1600000000); put('dir/b.h', 'int b;\n', 1600000100); put('dir/B.h', '', 1600000050); put('dir/sub/deep/z.c', 'z\n', 1500000000); put('dir/.hid', 'h\n'); put('dir/run.sh', '#!/bin/sh\n', 1650000000, 0o755)
    put('dir/a b', 'sp\n'); put("dir/it's", 'q\n'); put('odd/new\nline', 'n\n'); put('dir/file10', '1' * 10); put('dir/file9', '1' * 9999); put('dir/file9.tar.gz', ('1' * 99 + '\n') * 12345 + '1' * 67); put('dir/file9~', ''); put('dir/été', 'x'); put('dir/#x#', 'x'); put('dir/$y', 'x'); put('dir/1_a', ''); put('dir/_1a', ''); put('dir/lib9660.so', ''); put('dir/lib9660++.so', '')
    os.symlink('a.c', f'{d}/dir/good'); os.symlink('nowhere', f'{d}/dir/bad'); os.symlink('sub', f'{d}/dir/tosub'); os.mkfifo(f'{d}/dir/pipe'); os.mkdir(f'{d}/dir/void'); os.mkdir(f'{d}/dir/sticky'); os.chmod(f'{d}/dir/sticky', 0o1777); os.link(f'{d}/dir/a.c', f'{d}/dir/hard')
    for r, ds, fs in os.walk(d, topdown=False):
        for x in ds + fs + ['.']:
            if os.path.islink(f'{r}/{x}') or x not in fs or x == 'pipe': os.utime(f'{r}/{x}', ns=(1690000000 * 10**9,) * 2, follow_symlinks=False)
def state(d):
    o = []
    for r, ds, fs in os.walk(d):
        for x in sorted(ds + fs):
            p = f'{r}/{x}'; s = os.lstat(p); o.append((os.path.relpath(p, d), oct(s.st_mode), os.readlink(p) if os.path.islink(p) else open(p, 'rb').read() if os.path.isfile(p) else ''))
    return repr(sorted(o)).encode()
def cases(tool):
    """One shell command a line. Lines that start with ! change files, so each side gets its own copy, and what is left is compared too."""
    with open(f'{H}/{tool}.txt') as src:
        L = [l.rstrip('\n').replace('\\n\\', '\n') for l in src if l.strip() and l[0] != '#']
    W = tempfile.mkdtemp(prefix='tools-'); fixture(W + '/read')
    def one(a):
        i, l = a
        if l[0] != '!': return [run(d, tool, l, W + '/read') for d in (ORIG, OURS)]
        r = []
        for k, d in enumerate((ORIG, OURS)):
            w = f'{W}/{i}-{k}/w'; os.makedirs(os.path.dirname(w)); fixture(w); r.append(run(d, tool, l[1:], w) + (state(w),)); shutil.rmtree(os.path.dirname(w))
        return r
    with ThreadPoolExecutor(8) as x: R = list(x.map(one, enumerate(L)))
    subprocess.run(['chmod', '-R', 'u+rwx', W]); shutil.rmtree(W)
    return report([(l, *r) for l, r in zip(L, R) if r[0] != r[1]], len(L), tool)
def expression(r, d=0):
    names = ['*.c', 'a*', '*', '?.h', '[a-f]*', '*9*', 'sub', '.*', 'B.H', '*é*', '*/sub/*', './dir/*', 'dir*', '*[0-9]', '\\#*', '']
    n = lambda *v: r.choice(['', '+', '-']) + str(r.choice(v))
    tests = [lambda: [r.choice(['-name', '-iname', '-path', '-ipath', '-lname']), r.choice(names)], lambda: ['-type', r.choice(['f', 'd', 'l', 'p', 'f,l', 'd,p'])], lambda: ['-xtype', r.choice('fdl')], lambda: ['-size', n(0, 1, 2, 8, 100) + r.choice(['', 'c', 'k', 'w', 'b', 'M'])],
             lambda: ['-empty'], lambda: ['-links', n(1, 2)], lambda: ['-perm', r.choice(['644', '-644', '/111', '-u+x', '/g+w,o+t', '755', 'a=r'])], lambda: ['-newer', r.choice(['dir/a.c', 'dir/b.h', 't'])], lambda: ['-newermt', r.choice(['2020-09-13 07:26:40', '2023-01-01', '2 years ago', 'yesterday'])],
             lambda: ['-mtime', n(0, 1, 500, 1000.5, 2000)], lambda: ['-regex', r.choice(['.*\\.[ch]', '.*/\\(a\\|sub\\).*', '.*[0-9]+', './dir'])], lambda: ['-iregex', '.*B.*'], lambda: ['-samefile', 'dir/hard'], lambda: ['-true'], lambda: ['-false'], lambda: ['-executable'], lambda: ['-user', os.environ['USER']]]
    acts = [lambda: ['-print'], lambda: ['-print0'], lambda: ['-prune'], lambda: ['-printf', r.choice(['%p %s\\n', '%f|%h|%y%Y\\n', '%P %d %m %M\\n', '%T+ %l\\n', '%-9f|%5s|%.3p\\n'])], lambda: ['-exec', 'echo', '{}', r.choice(['+', ';'])], lambda: ['-execdir', 'echo', '{}', r.choice(['+', ';'])], lambda: ['-exec', 'test', '-d', '{}', ';'], lambda: ['-quit'] if r.random() < .3 else ['-print'], lambda: ['-ls']]
    x = r.random()
    if d > 3 or x < .45: return r.choice(tests)()
    if x < .6: return r.choice(acts)()
    if x < .68: return [r.choice(['!', '-not'])] + expression(r, d + 4)
    if x < .78: return ['('] + expression(r, d + 1) + [')']
    return expression(r, d + 1) + r.choice([[], ['-a'], ['-o'], ['-o'], [',']]) + expression(r, d + 1)
def words(r): return ''.join(r.choice(['a', 'bc', ' ', ' ', '\n', '\n', '\t', "'x y'", '"q\'z"', '\\ ', '\\n', 'long' * 9, '\\\n', "'", '\0' if r.random() < .2 else 'e', '  \n']) for _ in range(r.randint(0, 25)))
def regex(r, d=0):
    x = r.random()
    if d > 3 or x < .5: a = r.choice(['a', 'e', 'i', 'n', 'x', ' ', 't', 'on', 'int', 'One', '.', r'\w', r'\d', r'\s', r'\S', '[a-m]', '[^aeiou]', r'\p{L}', '[[:upper:]]', 'é', r'\W', '1'])
    elif x < .7: a = r.choice(['(', '(?:']) + regex(r, d + 1) + ')'
    elif x < .78: a = r.choice(['^', '$', r'\b', r'\B', r'\<', r'\>'])
    elif x < .88: a = regex(r, d + 1) + '|' + regex(r, d + 1)
    else: a = regex(r, d + 1) + regex(r, d + 1)
    if x < .7 and r.random() < .3: a += r.choice(['*', '+', '?', '{2}', '{1,3}', '*?', '+?'])
    return a + (regex(r, d + 1) if r.random() < .3 else '')
def make(tool, r):
    if tool == 'rg':
        n = str(r.randint(0, 3)); o = sum((r.choice([['-n'], ['-n'], ['-i'], ['-v'], ['-o'], ['-c'], ['-l'], ['-w'], ['-x'], ['-S'], ['-A', n], ['-B', n], ['-C', n], ['-m', n], ['--column'], ['-b'], ['-H'], ['-I'], ['--heading'], ['--trim'], ['-M', '9'], ['--max-columns-preview'], ['--vimgrep'], ['--passthru'], ['--color', 'always'], ['-r', r.choice(['<$0>', '$1', ''])], ['--count-matches'], ['--files-without-match'], ['--hidden'], ['-g', r.choice(['*.c', '!*.c', 'dir', 'dir/**', '*.{h,c}'])], ['-a'], ['--binary'], ['-u'], ['-F'], ['-U'], ['-U'], ['-0'], ['--no-unicode'], ['-e', regex(r)], ['-L'], ['--include-zero'], ['--stop-on-nonmatch'], ['-d', '2'], ['-tc'], ['-Tc'], ['-q'], ['-P']]) for _ in range(r.randint(0, 4))), [])
        p = regex(r)
        if r.random() < .15: p += r'\n' + regex(r)
        return ['--sort', 'path'] + o + (['-e'] if '-e' in o else ['--']) + [p] + r.choice([['t'], ['dir'], ['t', 'nonl', 'utf'], ['bin'], ['dir', 't'], ['zero', 't'], ['.'], ['num'], ['-']]), ''.join(r.choice(['one', 'int x', ' ', 'é', 'a', '\n', '\n', 'xx', '1']) for _ in range(r.randint(0, 40))).encode()
    if tool == 'find': return r.choice([[], ['-L'], ['-H'], [], []]) + r.choice([['.'], ['dir', 'odd'], ['dir/'], ['.'], ['dir/tosub', 't']]) + r.choice([[], [], ['-depth'], ['-maxdepth', '2'], ['-mindepth', '1'], ['-depth', '-mindepth', '2'], ['-xdev']]) + expression(r), b''
    n = str(r.randint(1, 5)); o = sum((r.choice([['-n', n], ['-L', n], ['-I{}'], ['-i'], ['-0'], ['-d', r.choice(['\\n', 'a', ' '])], ['-r'], ['-x'], ['-t'], ['-E', 'bc'], ['-s', str(r.randint(8, 90))], ['-e', '-r'], ['-P1']]) for _ in range(r.randint(0, 3))), [])
    return o + r.choice([[], ['echo'], ['echo', '[{}]', 'x{}{}'], ['printf', '<%s>'], ['sh', '-c', 'echo $#; exit $#', '-']]), words(r).encode()
def fuzz(tool, n=1000, seed=1):
    r = random.Random(int(seed)); W = tempfile.mkdtemp(prefix='tools-'); fixture(W + '/read'); J = [make(tool, r) for _ in range(int(n))]
    with ThreadPoolExecutor(10) as x: R = list(x.map(lambda j: [run(d, tool, j[0], W + '/read', j[1]) for d in (ORIG, OURS)], J))
    shutil.rmtree(W)
    return report(sorted([(shlex.join(j[0]) + (f'  < {j[1]!r}' if j[1] else ''), *r) for j, r in zip(J, R) if r[0] != r[1]], key=lambda b: len(b[0])), len(J), tool + ' random')
def calls(tool, path):
    J = []
    for a, _ in json.load(open(path)):
        a = a[1:]
        if any('$' in x or '`' in x or x in ('-f', '-F', '--pid') or tool == 'tail' and re.match(r'-\d*[fF]', x) or tool == 'find' and re.match(r'-(exec|ok|delete|fprint|fls|newermt|mmin|quit)', x) for x in a) or tool == 'find' and '-maxdepth' not in a and any(x in ('/', os.path.expanduser('~'), '~') for x in a): continue
        b = []
        for x in a: b += sorted(glob.glob(os.path.expanduser(x))) or [x] if re.search(r'[*?[]', x) and x[0] != '-' else [os.path.expanduser(x)]
        J.append((['--sort', 'path'] if tool == 'rg' else []) + b)
    inp = b''.join(b'line %d of input\n' % i for i in range(500))
    def one(a):
        # Files may change meanwhile: a difference has to last.
        for _ in range(3):
            x, y = run(ORIG, tool, a, None, inp), run(OURS, tool, a, None, inp)
            if x == y or x[0] == 'slow': return
        return shlex.join(a)[:200], x, y
    with ThreadPoolExecutor(8) as x: bad = [r for r in x.map(one, J) if r]
    return report(bad, len(J), tool + ' calls')
if __name__ == '__main__':
    a = sys.argv[1:]
    if a[0] == 'calls': sys.exit(calls(a[1], a[2]))
    if a[0] == 'random': sys.exit(fuzz(*a[1:]))
    with tempfile.TemporaryDirectory(prefix='tools-path-') as root:
        # Keep PATH and the shell's _ equal in length for xargs, and search /usr/bin only once.
        if os.path.isfile(OURS + '/bare'):
            commands = subprocess.check_output([OURS + '/bare', '--list'], text=True).splitlines()
            def overlay(source, leaf):
                target = os.path.join(root, leaf); os.mkdir(target)
                for name in commands:
                    path = os.path.abspath(os.path.join(source, name))
                    if os.path.isfile(path): os.symlink(path, os.path.join(target, name))
                return target
            ORIG, OURS = overlay(ORIG, 'ref'), overlay(OURS, 'run')
        sys.exit(sum(cases(t) for t in a) > 0)
