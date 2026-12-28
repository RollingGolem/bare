#!/usr/bin/env python3
"""Times our tools against the originals, and measures their memory. bench.py [TREE] [only what contains this]
Every row must be faster, or as fast within the noise, and lighter."""
import os, random, shutil, statistics, subprocess, sys, tempfile, time
H = os.path.dirname(os.path.abspath(__file__)); B = os.path.abspath(H + '/../bin'); O = os.environ.get('ORIG', os.path.expanduser('~/.local/share/bare/gnu/usr/bin'))
TREE = sys.argv[1] if len(sys.argv) > 1 else '/usr/include'; ONLY = sys.argv[2] if len(sys.argv) > 2 else ''
PEAK = H + '/../target/release/examples/peak'
W = tempfile.mkdtemp(prefix='bench-', dir=os.environ.get('XDG_RUNTIME_DIR')); os.chdir(W)
random.seed(1); words = 'error warning render shader frame texture buffer vulkan terrain mesh tile fn let struct return while config parse json TODO main'.split()
def line(i): return f"2026-12-{i % 28 + 1:02d} 12:{i % 60:02d} src/{random.choice(words)}.rs:{i % 997}: " + ' '.join(random.choice(words) for _ in range(9))
mid = '\n'.join(line(i) for i in range(20000)) + '\n'
open('small', 'w').write(mid[:8000]); open('mid', 'w').write(mid); open('big', 'w').write(mid * 60)
os.mkdir('many'); [open(f'many/file-{i * 7919 % 10007}.txt', 'w').close() for i in range(10000)]
J = [l.split('|', 1) for l in '''cat, small file|cat small
cat, 100 MB|cat big
cat to a pipe, 100 MB|cat big > pipe
cat -n, 100 MB|cat -n big
cat -A, 2 MB|cat -A mid
head|head -n 5 big
head -n 1 million|head -n 1000000 big
head -n -5|head -n -5 big
tail|tail -n 5 big
tail -n 1 million|tail -n 1000000 big
tail of a pipe, 2 MB|tail -n 5 < pipe mid
ls|ls TREE
ls -la /usr/bin|ls -la /usr/bin
ls, 10,000 files|ls many
ls -l, 10,000 files|ls -l many
ls -lt, 10,000 files|ls -lt many
ls -lR|ls -lR TREE
du -s|du -s TREE
du -a|du -a TREE
du -sh, large tree|du -sh /usr/share
du, small folder|du .
sed -n 1,5p|sed -n 1,5p small
sed -n of a big file|sed -n 700000,700010p big
sed s///|sed s/shader/SHADER/ big
sed s///g|sed s/e/E/g mid
sed -E with groups|sed -E s/([a-z]+)\\.rs:([0-9]+)/\\2:\\1/ mid
sed /re/d|sed /vulkan/d big
sed -i|sed -i s/vulkan/VULKAN/ mid2
find|find TREE
find -name|find TREE -name *.h
find -type f -size|find TREE -type f -size +10k
find -printf|find TREE -printf %s\\t%p\\n
find -newermt|find TREE -newermt 2026-01-01
find -exec +|find TREE -name *.c -exec true {} +
xargs|xargs -n 100 true < list
xargs -I|xargs -I{} true {} < few
rg, small|rg error small
rg, big file|rg -n vulkan.*TODO big
rg, folder|rg -n chunk_hash TREE
rg, folder, common|rg return TREE
rg --files|rg --files TREE
rg -i|rg -i VULKAN big
rg, common word in 100 MB|rg shader big
rg -c|rg -c shader big
rg -o|rg -o tile big
rg -v|rg -v vulkan big
rg -C2|rg -C2 frame:.*fn mid
rg --json|rg --json tile mid
rg --column|rg --column -n tile big
rg -r|rg -r X tile mid
rg -U|rg -U main\\n2026 mid
rg \\w+ classes|rg -n \\w+\\s+vulkan\\s+\\w+ big
rg, many words|rg -n shader|frame|buffer|terrain mid'''.split('\n')]
subprocess.run(f'find {TREE} -type f > list; head -100 list > few', shell=True); shutil.copy('mid', 'mid2')
def run(d, c, peak=False):
    a = [x.replace('TREE', TREE) for x in c.split(' ')]
    if not os.path.exists(f'{d}/{a[0]}'): return None
    i = subprocess.DEVNULL; cat = None; out = open('out', 'wb'); piped = '> pipe' in c
    if '<' in a:
        k = a.index('<'); f = a[-1]
        if a[k + 1] == 'pipe': cat = subprocess.Popen(['/usr/bin/cat', f], stdout=subprocess.PIPE); i = cat.stdout
        else: i = open(f)
        a = a[:k]
    if piped: a = a[:a.index('>')]; cat = subprocess.Popen(['/usr/bin/wc', '-c'], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL); out = cat.stdin
    a[0] = f'{d}/{a[0]}'
    if peak: r = int(subprocess.run([PEAK] + a, stdin=i, stdout=out, stderr=subprocess.PIPE).stderr.split()[-1])
    else: t = time.perf_counter(); subprocess.run(a, stdin=i, stdout=out, stderr=subprocess.DEVNULL); r = (time.perf_counter() - t) * 1e3
    if piped: out.close()
    if cat: cat.wait()
    return r
print(f"{'':26}{'ms ours':>10}{'original':>10}{'times':>7}{'KB ours':>10}{'original':>10}")
for n, c in J:
    if ONLY not in n or run(B, c) is None: continue
    T = [[], []]; t0 = time.time()
    while len(T[0]) < 5 or time.time() - t0 < 1.2 and len(T[0]) < 60:
        for k, d in enumerate((B, O)): T[k].append(run(d, c))
    a, b = (statistics.median(t) for t in T); m = [run(d, c, True) for d in (B, O)]
    print(f"{n:26}{a:10.2f}{b:10.2f}{b / a:7.1f}{m[0]:10}{m[1]:10}" + ('   SLOWER' if a > b * 1.03 else '') + ('   HEAVIER' if m[0] > m[1] else ''), flush=True)
shutil.rmtree(W)
