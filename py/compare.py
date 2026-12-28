#!/usr/bin/env python3
"""Runs scripts with our Python and the original, each in a sandbox where only a new folder can be written, and compares output, status and files.
compare.py FILE [N] [SEED]   FILE: a JSON list of scripts. A script that edits files gets stand-ins that hold the texts it looks for.
WHOLE=1: with those that ours leaves to the original."""
import sys, os, json, ast, subprocess, random, collections, tempfile, shutil, warnings, re
from concurrent.futures import ThreadPoolExecutor
warnings.simplefilter('ignore')
H = os.path.dirname(os.path.abspath(__file__)); OURS = os.path.realpath(H + '/../bin/bare'); SHOW = int(os.environ.get('SHOW', 8)); WHOLE = 'WHOLE' in os.environ
def stand_ins(src):
    """The script with its paths moved into the folder, and the files."""
    try: t = ast.parse(src)
    except Exception: return src, {}
    paths, texts = [], []
    looks = {'replace', 'count', 'index', 'find', 'rindex', 'partition', 'split'}
    con = lambda n: n.value if isinstance(n, ast.Constant) and isinstance(n.value, str) else None
    for n in ast.walk(t):
        if isinstance(n, ast.Call):
            f = n.func.attr if isinstance(n.func, ast.Attribute) else getattr(n.func, 'id', '')
            if f in ('open', 'Path') and n.args and con(n.args[0]): paths.append(con(n.args[0]))
            elif n.args and con(n.args[0]) and f in looks: texts.append(con(n.args[0]))
            elif isinstance(n.func, ast.Name): 
                for a in n.args: 
                    if con(a) and re.fullmatch(r'[\w./~-]+\.\w{1,8}', con(a)): paths.append(con(a)); break
                else:
                    if n.args and con(n.args[0]): texts.append(con(n.args[0]))
        if isinstance(n, ast.Compare) and con(n.left) and isinstance(n.ops[0], ast.In): texts.append(con(n.left))
        if isinstance(n, ast.Assign) and con(n.value) and re.fullmatch(r'[\w./~-]*/?[\w.-]+\.\w{1,8}', con(n.value)): paths.append(con(n.value))
        if isinstance(n, ast.Tuple) and len(n.elts) == 2 and con(n.elts[0]) and con(n.elts[1]) is not None: texts.append(con(n.elts[0]))
    seen = []
    for x in texts:
        if len(x) > 3 and not any(x in y for y in seen): seen = [y for y in seen if y not in x] + [x]
    body = '# start\n' + '\n# next, with ünï – code\n'.join(seen) + '\nend of it\n'
    files = {}
    for p in set(paths):
        q = p.lstrip('/~'); 
        if p[:1] in '/~': src = src.replace(p, q)
        if q and '..' not in q and not q.endswith('/'): files[q] = body
    return src, files
def run(exe, src, files, stdin, **e):
    d = tempfile.mkdtemp(dir=TMP)
    try:
        for p, b in files.items():
            try: os.makedirs(os.path.dirname(f'{d}/{p}') or d, exist_ok=True); open(f'{d}/{p}', 'w').write(b)
            except OSError: pass
        a = ['bwrap', '--ro-bind', '/', '/', '--dev', '/dev', '--proc', '/proc', '--tmpfs', '/tmp', '--tmpfs', '/run', '--ro-bind', OURS, '/tmp/python3', '--bind', d, '/tmp/w', '--chdir', '/tmp/w', '--unshare-all', '--die-with-parent', '/tmp/python3' if exe == OURS else exe, '-c', src]
        try: p = subprocess.run(a, input=stdin, capture_output=True, timeout=20, env={**os.environ, 'PYTHONDONTWRITEBYTECODE': '1', 'PYTHONHASHSEED': '0', **e})
        except subprocess.TimeoutExpired: return ('slow',)
        t = {}
        for r, _, f in os.walk(d):
            for x in f: t[os.path.relpath(f'{r}/{x}', d)] = open(f'{r}/{x}', 'rb').read()
        return p.returncode, p.stdout, p.stderr, t
    finally: shutil.rmtree(d, ignore_errors=True)
def one(j):
    k, src = j; src, files = stand_ins(src); stdin = b''
    if 'stdin' in src: stdin = json.dumps(DOC).encode()
    y = run(OURS, src, files, stdin, **({} if WHOLE else {'BARE_PY_ONLY': '1'}))
    if y[0] == 125:
        # Whether the original gets through is worth knowing: a script that fails there had to be left to it.
        x = run('/usr/bin/python3.15', src, files, stdin); return ('over' if x[0] == 0 else 'failing'), y[2].decode(errors='replace').strip().removeprefix('not done here').lstrip(': '), src, None, None
    x = run('/usr/bin/python3.15', src, files, stdin)
    return ('same' if x == y else 'slow' if x[0] == 'slow' else 'differ'), '', src, x, y
DOC = {'items': [{'id': i, 'name': f'n{i}', 'size': i * 1.5, 'tags': ['a', 'b'], 'ok': i % 2 == 0} for i in range(5)], 'total': 5, 'name': 'x', 'data': {'k': None}}
if __name__ == '__main__':
    S = json.load(open(sys.argv[1])); n = int(sys.argv[2]) if len(sys.argv) > 2 else len(S); S = list(dict.fromkeys(S)); random.Random(int(sys.argv[3]) if len(sys.argv) > 3 else 1).shuffle(S); S = S[:n]
    with tempfile.TemporaryDirectory(prefix='pycmp-') as TMP, ThreadPoolExecutor(12) as x: R = list(x.map(one, enumerate(S)))
    c = collections.Counter(r[0] for r in R); print(dict(c))
    for k in ('over', 'failing'): print(k + ':', collections.Counter(r[1] for r in R if r[0] == k).most_common(28))
    for r in [r for r in R if r[0] == 'differ'][:SHOW]:
        print('-' * 30); print(r[2][:700])
        for w, a, b in zip(('status', 'out', 'err', 'files'), r[3], r[4]):
            if a != b: print(f'  {w}: orig {str(a)[:400]}\n  {w}: ours {str(b)[:400]}')
