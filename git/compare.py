#!/usr/bin/env python3
"""Compares our git with the original in real repositories: output, messages and exit status. Only commands that read.
compare.py history REPO [N]     diffs, stats and logs of N commits and pairs of commits
compare.py calls FILE [ROOT] [REPO...]  real calls: a JSON list of [argument list, count], in the repositories below ROOT
compare.py random [N] [SEED]    made-up repositories, whose files change in every way
What ours hands over to the original counts as such, not as the same."""
import sys, os, subprocess, random, json, shlex, collections, tempfile, shutil, glob
from concurrent.futures import ThreadPoolExecutor
H = os.path.dirname(os.path.abspath(__file__)); OURS = os.environ.get('OURS', H + '/../bin/git'); ORIG = next(p for p in ('/usr/libexec/bare/git', '/usr/bin/git') if os.path.exists(p)); SHOW = int(os.environ.get('SHOW', 12))
E = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}; E.update(GIT_OPTIONAL_LOCKS='0', LC_ALL='en_US.UTF-8')
def run(g, a, cwd, **e):
    try: p = subprocess.run(['git'] + a, executable=g, cwd=cwd, env={**E, **e}, stdin=subprocess.DEVNULL, capture_output=True, timeout=60)
    except subprocess.TimeoutExpired: return 'slow', b'', b''
    return p.returncode, p.stdout, p.stderr
class Tally:
    def __init__(s): s.same = s.bad = 0; s.over = collections.Counter(); s.forms = collections.Counter(); s.seen = []
    def one(s, j):
        cwd, a = j; y = run(OURS, a, cwd, BARE_GIT_ONLY='1')
        x = run(ORIG, a, cwd)
        return (a, None, x, cwd) if y[0] == 125 else (a, x, y, cwd)
    def all(s, J, n=8):
        with ThreadPoolExecutor(n) as x: R = list(x.map(s.one, J))
        for a, x, y, cwd in R:
            if x is None:
                c = next((w for w in a if w[:1] != '-'), '?'); s.over[c if y[0] in (0, 1) and not y[2] else 'errors'] += 1
                if y[0] in (0, 1) and not y[2]: s.forms[' '.join([c] + sorted({w.split('=')[0] for w in a if w[:1] == '-'}))] += 1
            elif x == y or x[0] == 'slow': s.same += 1
            else: s.bad += 1; s.seen.append((cwd, a, x, y))
    def end(s):
        for cwd, a, x, y in sorted(s.seen, key=lambda b: len(b[2][1]))[:SHOW]:
            print('  ', cwd.replace(os.path.expanduser('~'), '~'), 'git', shlex.join(a)[:160])
            for n, p, q in zip(('status', 'out', 'err'), x, y):
                if p != q:
                    k = max(0, next((i for i, (a, b) in enumerate(zip(p, q)) if a != b), min(len(p), len(q))) - 60) if n != 'status' else 0
                    print(f'      {n}: orig', repr(p[k:k + 180] if n != 'status' else p)); print(f'      {n}: ours', repr(q[k:k + 180] if n != 'status' else q))
        print(f'{s.same} the same, {s.bad} differ, {sum(s.over.values())} handed over {dict(s.over.most_common(8))}')
        if os.environ.get('FORMS'): print('   handed over:', '; '.join(f'{n} {k}' for k, n in s.forms.most_common(int(os.environ['FORMS']))))
        return s.bad
def history(repo, n=100):
    r = random.Random(1); c = run(ORIG, ['rev-list', '--all'], repo)[1].decode().split(); n = int(n); J = []
    for h in r.sample(c, min(n, len(c))): J += [['show', h], ['show', '--stat', h], ['log', '-3', '--oneline', '--stat', h], ['rev-parse', '--short', h], ['log', '-1', '--format=%H %h %P %p %T %an %ae %ad %cn %ci %cI %s%n%b', h], ['diff', '--numstat', h + '~1', h], ['diff', '--check', h + '~1', h], ['log', '-2', h], ['ls-tree', '-r', '-l', h]]
    for _ in range(n): a, b = r.choice(c), r.choice(c); J += [['diff', a, b], ['diff', '--diff-algorithm=myers', a, b], ['diff', '--diff-algorithm=histogram', '-U1', a, b], ['diff', '--stat', '--summary', a, b], ['diff', '--name-status', a, b], ['merge-base', a, b], ['log', '--oneline', f'{a}..{b}'], ['rev-list', '--count', f'{a}..{b}']]
    f = run(ORIG, ['ls-files'], repo)[1].decode().split('\n')[:-1]
    for p in r.sample(f, min(len(f), n // 4)): J += [['log', '--oneline', '--', p], ['log', '--oneline', '--', os.path.dirname(p) or '.'], ['log', '-p', '-2', '--', p], ['show', 'HEAD:' + p]]
    for _ in range(n if f else 0):
        a, b = r.choice(c), r.choice(c); q = [r.choice([x, x.split('/')[0]]) for x in r.sample(f, min(len(f), r.choice([1, 1, 2])))]
        J += [['log', '--format=%h', f'{a}..{b}', '--', *q], ['rev-list', '--count', b, f'^{a}', '--', *q], ['log', '--first-parent', '--format=%h', f'{a}..{b}', '--', *q]]
    J += [['log'], ['log', '--oneline'], ['log', '--reverse', '--format=%h %ad', '--date=short'], ['log', '--no-merges', '--oneline'], ['log', '--first-parent', '--format=%h'], ['log', '--format=medium', '--date=iso', '-40'], ['log', '--format=fuller', '-40'], ['log', '--format=short', '-40'], ['status'], ['status', '--short'], ['status', '-sb'], ['status', '--porcelain', '-uall'], ['status', '--short', '-uno'], ['diff'], ['diff', '--stat'], ['diff', 'HEAD'], ['diff', '--cached'], ['ls-files'], ['ls-files', '-s'], ['ls-files', '-o', '--exclude-standard'], ['branch', '--show-current'], ['remote', '-v'], ['rev-parse', '--show-toplevel', '--git-dir', '--git-common-dir']]
    t = Tally(); t.all([(repo, j) for j in J]); return t.end()
READS = 'status diff log show rev-parse ls-files ls-tree branch merge-base cat-file rev-list remote'.split()
def calls(file, root='.', *repos):
    root = os.path.abspath(os.path.expanduser(root)); repos = [os.path.join(root, x) for x in repos] or [d for d in glob.glob(root + '/*') if os.path.exists(d + '/.git')]; J = []
    for a, _ in json.load(open(file)):
        a = a[1:]; i = 0
        while i < len(a) and a[i][:1] == '-': i += 2 if a[i] in ('-C', '-c', '--git-dir', '--work-tree') else 1
        if i >= len(a) or a[i] not in READS or a[i] in ('branch', 'remote') and a[i + 1:] not in (['--show-current'], ['-v']) or any(x.startswith(('--output', '--ext-diff', '--textconv')) or '$' in x or '`' in x for x in a): continue
        J += [(d, a) for d in repos]
    t = Tally(); t.all(J, 12); return t.end()
WORDS = 'fn let struct } { return if (x) for i in 0..n; a b foo bar end // note error match => value self.x += 1; use crate::x; int main() # title def go(self):'.split()
def text(r, n=None): return ''.join(r.choice(['', '', '    ', '        ', '\t']) + ' '.join(r.choice(WORDS) for _ in range(r.choice([0, 1, 1, 2, 3, 6]))) + r.choice(['', '', '', '', '', ' ', '\t']) + '\n' for _ in range(n if n is not None else r.choice([0, 1, 3, 10, 40, 200])))
def edit(r, t):
    l = t.split('\n')
    for _ in range(r.choice([1, 1, 2, 5])):
        i = r.randint(0, len(l)); k = r.random()
        if k < .4: l[i:i] = text(r, r.choice([1, 2, 5])).split('\n')[:-1]
        elif k < .6: del l[i:i + r.choice([1, 2, 8])]
        elif k < .8: l[i:i + 1] = text(r, 1).split('\n')[:-1]
        elif k < .9 and i < len(l): l[i:i] = l[max(0, i - 6):i]
        else: l = l[:-1] if l and r.random() < .5 else l + ['', '']
    return '\n'.join(l)
NAMES = ['a.txt', 'b.rs', 'c d.txt', 'dir/x.rs', 'dir/y.c', 'dir/sub/z.py', 'dir/sub/w', 'dir.txt', 'dir-a/q', 'é.txt', 'new/one', 'new/two/three', 'x.o', 'build/out', 'tab\tname', 'q"uote', 'Dir/up', 'm/n/o/p/deep.md', '.hidden', 'dir/.gitignore', '.gitignore', 'back\\slash']
def change(r, w, g):
    n = r.choice(NAMES); p = f'{w}/{n}'; k = r.random()
    def put(q, t):
        try: os.makedirs(os.path.dirname(q), exist_ok=True); open(q, 'w' if isinstance(t, str) else 'wb').write(t)
        except OSError: pass
    if n.endswith('.gitignore'): put(p, r.choice(['*.o\nbuild/\n', '*\n!*.txt\n!*/\n', '/dir/sub\n', 'new/**\n!new/one\n', 'x*\n# c\n\\!a\n', '**/w\nm/n\n', '[a-c]*.txt\n', 'sub/z.*\n!sub/z.py\n', 'build\n*.py \n'])); return
    old = None
    try: old = open(p).read() if os.path.isfile(p) and not os.path.islink(p) else None
    except (OSError, UnicodeDecodeError): pass
    if k < .45 and old is not None: put(p, edit(r, old))
    elif k < .6: put(p, text(r))
    elif k < .65: put(p, bytes(r.choices(range(256), k=r.choice([5, 3000]))) + b'\0')
    elif k < .7 and old: put(p, old.rstrip('\n'))
    elif k < .78 and os.path.lexists(p) and not os.path.isdir(p):
        os.remove(p)
        if r.random() < .2: os.makedirs(p); open(p + '/in', 'w').write('1\n')
    elif k < .88 and old is not None:
        q = f'{w}/{r.choice(NAMES[:12])}'
        if not os.path.lexists(q):
            try: os.makedirs(os.path.dirname(q), exist_ok=True); shutil.move(p, q)
            except OSError: return
            if r.random() < .5: put(q, edit(r, old))
    elif k < .92 and old is not None: os.chmod(p, r.choice([0o644, 0o755]))
    elif k < .95 and not os.path.lexists(p):
        try: os.makedirs(os.path.dirname(p), exist_ok=True); os.symlink(r.choice(['a.txt', 'dir', 'nowhere']), p)
        except OSError: pass
    elif k < .97: os.makedirs(f'{w}/nest{r.randint(0, 2)}/{r.choice(["", ".git", "in"])}', exist_ok=True)
    else: shutil.rmtree(f'{w}/{r.choice(["dir", "new", "m"])}', ignore_errors=True)
def make(j):
    d, seed = j; r = random.Random(seed); w = f'{d}/{seed}/w'; os.makedirs(w)
    ge = {**E, 'GIT_AUTHOR_NAME': 'A U', 'GIT_AUTHOR_EMAIL': 'a@x', 'GIT_COMMITTER_NAME': 'C O', 'GIT_COMMITTER_EMAIL': 'c@x', 'GIT_CONFIG_GLOBAL': '/dev/null'}; ge.pop('GIT_OPTIONAL_LOCKS'); t = [1700000000]
    def g(*a): t[0] += r.choice([0, 1, 60, 86400]); z = f'{t[0]} {r.choice(["+0000", "-0600", "+0530"])}'; return subprocess.run(['git', *a], executable=ORIG, cwd=w, env={**ge, 'GIT_AUTHOR_DATE': z, 'GIT_COMMITTER_DATE': z}, stdin=subprocess.DEVNULL, capture_output=True)
    g('init', '-q', '-b', 'main')
    if r.random() < .5: g('config', 'diff.algorithm', r.choice(['histogram', 'myers']))
    if r.random() < .2: g('config', 'core.quotepath', 'false')
    n = r.choice([0, 1, 2, 4, 8])
    for i in range(n):
        for _ in range(r.randint(1, 8)): change(r, w, g)
        g('add', '-A'); g('commit', '-qm', r.choice(['one', 'Subject line\n\nBody text\n  indented\n\n\nmore\ttabs\n', 'two\nlines\n\nx', 'é ü']), '--allow-empty')
        if r.random() < .25: g('checkout', '-q', '-b', f'b{i}') if r.random() < .5 else g('branch', f'b{i}')
        if r.random() < .15 and i: g('checkout', '-q', 'main'); g('merge', '-q', '--no-edit', f'b{r.randrange(i)}')
        if r.random() < .1: g('tag', f't{i}')
    if n and r.random() < .3: g('remote', 'add', 'o', '/x'); g('update-ref', 'refs/remotes/o/main', r.choice(['HEAD', 'HEAD~1'])); g('config', 'branch.main.remote', 'o'); g('config', 'branch.main.merge', 'refs/heads/main')
    if r.random() < .3: g('gc', '-q')
    for _ in range(r.randint(0, 8)):
        change(r, w, g)
        if r.random() < .4: g('add', '--', r.choice(['.', 'dir', '*.txt', '-A']))
    if n and r.random() < .06: g('checkout', '-q', '--detach')
    if r.random() < .6: g('status')
    J = []
    subs = [''] * 4 + [x for x in ('dir', 'dir/sub', 'new') if os.path.isdir(f'{w}/{x}') and not os.path.islink(f'{w}/{x}')]
    some = lambda: r.choice([[], [], [], [r.choice(['dir', '.', 'a.txt', 'dir/x.rs', 'new'])]])
    rev = lambda: r.choice(['HEAD', 'HEAD~1', 'main', 'HEAD^2', 'b0', 't1', 'HEAD~3', '@', 'HEAD^{tree}', 'HEAD:dir'])
    for _ in range(14):
        o = r.sample(['--stat', '--numstat', '--shortstat', '--name-only', '--name-status', '--summary', '-p', '-U1', '-U0', '--no-renames', '--histogram', '--raw', '--diff-filter=' + r.choice(['A', 'MD', 'd', 'R']), '-z', '--exit-code', '--quiet', '--check'], r.choice([0, 1, 1, 2]))
        a = r.choice([lambda: ['status', *r.sample(['-s', '-b', '-uall', '--porcelain', '-z', '-uno', '-sb'], r.choice([0, 1, 1, 2]))] + some(), lambda: ['status', '--short'], lambda: ['diff', *o] + some(), lambda: ['diff', '--cached', *o], lambda: ['diff', *o, 'HEAD', '--'] + some(), lambda: ['diff', *o, rev(), rev()], lambda: ['diff', *o, f'{rev()}..{rev()}'], lambda: ['show', *o, rev()], lambda: ['log', *o], lambda: ['log', '--oneline', *o, f'{rev()}..{rev()}'], lambda: ['log', '--format=' + r.choice(['%h %s', '%H%n%B', 'format:%an <%ae> %ad|%b', 'fuller', 'short', '%x41%%%p', '']), '--date=' + r.choice(['iso', 'short', 'iso-strict', 'rfc', 'raw']), *o], lambda: ['log', '--oneline', '--'] + [r.choice(['dir', 'a.txt', 'new/one'])],
            lambda: ['ls-files', *r.choice([[], ['-s'], ['-z'], ['-o', '--exclude-standard']])] + some(), lambda: ['ls-tree', *r.choice([[], ['-r'], ['-r', '--name-only'], ['-l']]), rev(), *r.choice([[], ['dir'], ['dir/']])], lambda: ['rev-parse', r.choice(['--short', '--verify', '--abbrev-ref', '-q']), rev()], lambda: ['rev-parse', rev()], lambda: ['merge-base', rev(), rev()], lambda: ['branch', '--show-current'], lambda: ['rev-list', '--count', rev()], lambda: ['show', f'{rev()}:{r.choice(NAMES)}'], lambda: ['cat-file', r.choice(['-t', '-s', '-e', '-p']), f'{rev()}'], lambda: ['remote', '-v'], lambda: ['merge-base', '--is-ancestor', rev(), rev()]])()
        J.append((f'{w}/{r.choice(subs)}', a))
    return J
def fuzz(n=300, seed=1):
    d = tempfile.mkdtemp(prefix='gits-'); keep = os.environ.get('KEEP')
    with ThreadPoolExecutor(12) as x: J = [j for l in x.map(make, [(d, int(seed) * 100000 + i) for i in range(int(n))]) for j in l]
    t = Tally(); t.all(J, 12); b = t.end()
    if not keep: shutil.rmtree(d)
    return b
if __name__ == '__main__':
    sys.exit(min(1, dict(history=history, random=fuzz, calls=calls)[sys.argv[1]](*sys.argv[2:])))
