#!/usr/bin/env python3
"""Times bin/grep against others. bench.py TREE [name=path ...]
TREE is a folder of source code. A name of rg or bgrep means ripgrep's options; gnu is found as in compare.py."""
import os, random, resource, shutil, statistics, subprocess, sys, tempfile, time
H = os.path.dirname(os.path.abspath(__file__)); TREE = os.path.abspath(sys.argv[1])
W = tempfile.mkdtemp(prefix='bench-', dir=os.environ.get('XDG_RUNTIME_DIR'))
# A fresh copy each: how a program was last written to disk changes how fast it starts.
T = {}
for n, p in [('ours', H + '/../../bin/grep'), ('gnu', next(p for p in (os.path.expanduser('~/.local/share/bare/gnu/usr/bin/grep'), '/usr/bin/grep') if os.path.exists(p)))] + [a.split('=', 1) for a in sys.argv[2:]]:
    os.mkdir(f'{W}/{n}'); T[n] = f'{W}/{n}/' + os.path.basename(p); shutil.copy(p, T[n])
random.seed(1); words = 'error warning render shader frame texture buffer vulkan terrain mesh tile Blood fn let struct return while config parse json TODO main'.split(); pick = random.choice
def line(i): return f"2026-12-{i % 28 + 1:02d} 12:{i % 60:02d} [{pick(['INFO', 'WARN', 'ERROR', 'DEBUG'])}] src/{pick(words)}/{pick(words)}.rs:{i % 997}: " + ' '.join(pick(words) for _ in range(9))
mid = '\n'.join(line(i) for i in range(20000)) + '\n'
for n, t in ('one', 'abc\n'), ('small', '\n'.join(line(i) for i in range(200)) + '\n'), ('mid', mid), ('big', mid * 80 + 'needle zebra-77 here\n'): open(f'{W}/{n}', 'w').write(t)
# What, GNU arguments, ripgrep's (None: the same), input (< for a pipe-like stdin), runs
J = [('1 line piped', ['b'], None, '<one', 80), ('200 lines piped, -n', ['-n', 'ERROR'], None, '<small', 60), ("200 lines, -vE 'a|b'", ['-vE', 'ERROR|WARN'], ['-v', 'ERROR|WARN'], '<small', 60),
     ('2 MB, literal', ['terrain mesh tile'], None, 'mid', 30), ('2 MB, regex', ['-E', 'src/[a-z]+/main\\.rs:[0-9]{3}:'], ['src/[a-z]+/main\\.rs:[0-9]{3}:'], 'mid', 30), ("2 MB, -nE 'a|b|c|d'", ['-nE', 'zebra|panic|FAIL|TODO main'], ['-n', 'zebra|panic|FAIL|TODO main'], 'mid', 30),
     ('160 MB, rare literal', ['zebra-77'], None, 'big', 7), ('160 MB, -c common', ['-c', 'ERROR'], None, 'big', 7), ('160 MB, -ci', ['-ci', 'error'], None, 'big', 7), ('160 MB, regex', ['-cE', 'src/[a-z]+/main\\.rs:[0-9]{3}: (let|fn) '], ['-c', 'src/[a-z]+/main\\.rs:[0-9]{3}: (let|fn) '], 'big', 7),
     ('tree, literal', ['-n', 'chunk_hash'], None, 'TREE', 15), ('tree, regex', ['-nE', 'fn [a-z_]+_hash\\('], ['-n', 'fn [a-z_]+_hash\\('], 'TREE', 15), ('tree, common word', ['-n', 'return'], None, 'TREE', 9), ('tree, -li', ['-li', 'todo'], None, 'TREE', 15)]
def once(n, a, src):
    rg = n in ('rg', 'bgrep')
    if src == 'TREE': a = (['--hidden', '--no-ignore', '-g', '!.git'] if rg else ['-r'] if n == 'claude' else ['-rI', '--exclude-dir=.git']) + a + [TREE]
    elif src[0] != '<': a = a + [f'{W}/{src}']
    i = open(f'{W}/{src[1:]}') if src[0] == '<' else subprocess.DEVNULL
    with open(W + '/out', 'wb') as o:
        t = time.perf_counter(); p = subprocess.Popen([T[n]] + a, stdin=i, stdout=o); _, _, u = os.wait4(p.pid, 0); return (time.perf_counter() - t) * 1e3, u.ru_maxrss
only = os.environ.get('ONLY', '')
print(f"{'median ms (peak MB)':24}" + ''.join(f'{n:>17}' for n in T))
for name, g, r, src, k in J:
    if only not in name: continue
    res = {n: [] for n in T}
    for _ in range(k + 1):
        for n in T: res[n].append(once(n, r if r and n in ('rg', 'bgrep') else g, src))
    print(f'{name:24}' + ''.join(f"{statistics.median(x[0] for x in v[1:]):9.2f} ({max(x[1] for x in v) / 1024:5.1f})" for v in res.values()))
shutil.rmtree(W)
