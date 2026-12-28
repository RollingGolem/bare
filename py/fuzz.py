#!/usr/bin/env python3
"""Made-up programs whose loops run often enough to be compiled, and whose variables change kind on the way, with exceptions. fuzz.py [N] [SEED]"""
import sys, os, re, random, subprocess, collections
from concurrent.futures import ThreadPoolExecutor
OURS = os.path.dirname(os.path.abspath(__file__)) + '/../bin/python3'
class Made:
    def __init__(s, r): s.r = r; s.out = []; s.n = 0; s.funs = []; s.depth = 0
    def num(s, v): return s.r.choice(v + v + v + ['0', '1', '2', '3', '7', '-1', '-5', '64', '1000', '0.5', '2.0', '-1.25', '1e3', 'True', '3037000500', '4611686018427387904' if s.r.random() < .05 else '10'])
    def ex(s, v, d=0):
        r = s.r; k = r.random(); e = lambda: s.ex(v, d + 1)
        if d > 2 or k < .28: return s.num(v)
        if k < .62: return f'({e()} {r.choice(["+", "-", "*", "+", "-"])} {e()})'
        if k < .68: return f'({e()} {r.choice(["//", "%"])} {r.choice(["3", "7", "8", "-4", "2.5", "1024"])})'
        if k < .72: return f'({e()} / {r.choice(["2", "3.0", "-7", "0.25"])})'
        if k < .76: return f'(int({e()}) {r.choice(["&", "|", "^"])} {r.choice(["255", "3", "-2", "1023"])})'
        if k < .79: return f'(int({e()}) >> {r.choice(["1", "3", "63"])})'
        if k < .82: return f'(int({e()}) % 100 << {r.choice(["1", "5"])})'
        if k < .86: return f'({e()} if {s.cond(v, d + 1)} else {e()})'
        if k < .89: return f'-{e()}'
        if k < .92 and s.funs: f, n = r.choice(s.funs); return f'{f}({", ".join(e() for _ in range(n))})'
        if k < .95: return f'{r.choice(["abs", "int", "float", "round"])}({e()})'
        if k < .97: return f'{r.choice(["min", "max"])}({e()}, {e()})'
        if k < .98: return f'L[int({e()}) % len(L)]'
        return r.choice([f'ord(t[int({e()}) % len(t)])', f'len(t)', f'max(L)', f'sum(L)', f'math.sqrt(abs({e()}))', f'float({e()})'])
    def cond(s, v, d=0):
        r = s.r; k = r.random()
        if k < .6: return f'{s.ex(v, d + 1)} {r.choice(["<", "<=", ">", ">=", "==", "!="])} {s.ex(v, d + 1)}'
        if k < .7: return f'{s.num(v)} < {s.ex(v, 2)} <= {s.num(v)}'
        if k < .8: return f'({s.cond(v, d + 1)}) {r.choice(["and", "or"])} ({s.cond(v, d + 1)})' if d < 3 else 'True'
        if k < .87: return f'not ({s.cond(v, d + 1)})' if d < 3 else 'False'
        if k < .93: return s.num(v)
        return r.choice([f't[{r.choice(["0", "-1", "1"])}] == "a"', "t[-1] != 'é'", 'o is None', 'o is not None', 'len(L) > 9', "'a' in t"])
    def line(s, v, i, ind):
        r = s.r; k = r.random(); p = ' ' * ind; x = r.choice(v)
        clip = lambda x: s.out.append(f'{p}if not -1e6 < {x} < 1e6: {x} = {r.choice(["0", "1", "0.5", "7"])}')
        if k < .3: s.out.append(f'{p}{x} = {s.ex(v + [i] if i else v)}'); clip(x)
        elif k < .5: s.out.append(f'{p}{x} {r.choice(["+=", "-=", "*=", "+="])} {s.ex(v + [i] if i else v, 1)}'); clip(x)
        elif k < .58: s.out.append(f'{p}if {s.cond(v)}:'); s.line(v, i, ind + 1); r.random() < .5 and (s.out.append(f'{p}else:'), s.line(v, i, ind + 1))
        elif k < .64: s.out.append(f'{p}L[{r.choice(["0", "-1", "2", f"int({x}) % len(L)"])}] = {s.ex(v, 1)}')
        elif k < .69: s.out.append(f'{p}L.append({s.ex(v, 1)})'); s.out.append(f'{p}if len(L) > 40: L = L[:{r.randint(4, 9)}]')
        elif k < .73: s.out.append(f'{p}{x}, {r.choice(v)} = {s.ex(v, 1)}, {s.ex(v, 1)}'); [clip(y) for y in v]
        elif k < .77: s.out.append(f'{p}t += {r.choice(["str(int(" + x + "))[:2]", repr("a"), repr("éa")])}'); s.out.append(f'{p}if len(t) > 30: t = t[{r.randint(5, 28)}:]')
        elif k < .80: s.out.append(f'{p}o = {r.choice(["None", x, "t", "L", "(" + x + ", 1)"])}')
        elif k < .83 and i: s.out.append(f'{p}if {i} == {r.randint(3, 200)}: {x} = {r.choice(["0.25", "3", "True", "-2.0"])}')
        elif k < .86 and i: s.out.append(f'{p}if {s.cond(v)}: {r.choice(["continue", "break", "continue"])}')
        elif k < .89: s.out.append(f'{p}D[int({x}) % 5] = {s.ex(v, 1)}'); s.out.append(f'{p}{x} = D.get({r.randint(0, 5)}, {x})'); clip(x)
        elif k < .91: s.out.append(f'{p}M[int({x}) % 3][{r.randint(0, 2)}] = {s.ex(v, 1)}'); s.out.append(f'{p}{r.choice(v)} = M[{r.randint(0, 2)}][int({x}) % 3] % 1000')
        elif k < .94 and s.depth < 2: s.loop(v, ind, r.choice([5, 20, 90]))
        elif k < .96: s.out.append(f'{p}{x} = sum({s.ex(v + ["z"], 2)} for z in {r.choice(["range(9)", "L", "[1, 2.5, 3]"])} if {s.cond(v + ["z"], 2)})'); clip(x)
        elif k < .98: s.out.append(f'{p}for {r.choice(v)}, w in {r.choice(["enumerate(L)", "zip(L, L)", "[(1, 2), (3.5, 4)]"])}: {x} += w % 5')
        elif k < .9815: s.out.append(f'{p}{s.fail(v)}')
        elif k < .985: s.out.append(f'{p}g({s.ex(v, 1)}); {x} = g(0) % 1000')
        elif k < .99: s.out.append(f'{p}L = sorted(L{r.choice(["", ", reverse=True", ", key=lambda q: -q", ", key=lambda q: (q % 3, q)"])})')
        elif k < .994: s.out.append(f'{p}for {r.choice(v)}, w in (({s.ex(v, 1)}, 1), (2, {x}), (0.5, 3)):'); s.out.append(f'{p} if w == {r.randint(1, 9)}: {r.choice(["break", "continue", x + " = w"])}'); s.out.append(f'{p} {x} = w % 7')
        elif k < .9955 and s.depth < 3: s.tries(v, i, ind)
        else: s.out.append(f'{p}p.a = {s.ex(v, 1)}; {x} = p.{r.choice(["a", "b", "get()", "get()"])}'); clip(x)
    def fail(s, v):
        r = s.r; x = r.choice(v); w = r.choice([f'raise {r.choice(["ValueError", "KeyError", "E", "OSError"])}({x})', 'raise E', f'L[int({x}) + 9]', f'D[{x}]', f'{x} // (int({x}) % 3)', 'int(t)', f't + {x}', 'o.z', f'M[{x}]', f'{x}, w = L', 'float(t[:1])', f'o[{x}]', f'assert {s.cond(v)}, {x}', f'p.c', f'{x}()', f'q({x})', 'raise', f'[1, 2, "a"][int({x}) % 3] + 1', f'max([])', 'L.remove(77)', 'next(iter([]))'])
        return f'if {s.cond(v)}: {w}' if r.random() < .8 else w
    def tries(s, v, i, ind):
        r = s.r; p = ' ' * ind; s.depth += 1; own = lambda: [s.line(v, i, ind + 1) for _ in range(r.randint(1, 2))]
        s.out.append(f'{p}try:'); own(); s.out.append(f'{p} {s.fail(v)}'); r.random() < .5 and own(); k = r.random()
        if k < .9:
            for _ in range(r.randint(1, 2)):
                y = r.random() < .5; s.out.append(f'{p}except {r.choice(["ValueError", "(KeyError, IndexError)", "Exception", "TypeError", "ArithmeticError", "LookupError", "E", "Exception", "(ValueError, TypeError, AttributeError)"])}{" as e" if y else ""}:'); y and s.out.append(f'{p} {r.choice(["t = str(e)[:12]", "print(type(e).__name__, e)", "o = e.args", "print(repr(e))"])}'); own(); r.random() < .2 and s.out.append(f'{p} raise {r.choice(["", "", "E(1)", "ValueError(2) from e" if y else ""])}')
            if r.random() < .2: s.out.append(f'{p}else:'); own()
        if k > .7: s.out.append(f'{p}finally:'); s.out.append(f'{p} {r.choice(v)} += 1')
        s.depth -= 1
    def loop(s, v, ind, n):
        r = s.r; p = ' ' * ind; s.depth += 1; s.n += 1; i = f'i{s.n}'
        k = r.random()
        if k < .7: s.out.append(f'{p}for {i} in {r.choice([f"range({n})", f"range({n})", f"range(3, {n} * 2, 2)", f"range({n}, 0, -1)", f"[1, 2, 3.5, 4] * {n // 4 + 1}", f"[q * 3 for q in range({n})]", f"[q / 2 for q in range({n})]"])}:')
        else: s.out.append(f'{p}{i} = 0'); s.out.append(f'{p}while {i} < {n}:'); s.out.append(f'{p} {i} += {r.choice(["1", "1", "2", "1.0"])}')
        for _ in range(r.randint(1, 5)): s.line(v, i, ind + 1)
        s.depth -= 1
    def fun(s):
        r = s.r; n = r.randint(1, 3); f = f'f{len(s.funs)}'; v = ['a', 'b', 'c'][:n]; s.out.append(f'def {f}({", ".join(v)}):')
        s.out.append(' L = [1, 2, 3]; t = "ab"; o = None; q = None; D = {}; M = [[1, 2, 3], [4.5, 5, 6], [7, 8, 9.5]]; p = P(1)')
        k = r.random()
        if k < .5: s.out.append(f' return {s.ex(v)}')
        else: [s.line(v, None, 1) for _ in range(r.randint(1, 3))]; s.out.append(f' if {s.cond(v)}: return {s.ex(v, 1)}'); s.out.append(f' return {r.choice(v)}')
        s.funs.append((f, n))
def program(seed):
    r = random.Random(seed); m = Made(r); m.out.append('import math\nclass E(Exception): pass\nclass P:\n def __init__(s, a): s.a = a; s.b = 2\n def get(s): return s.a if s.b else s.b\ndef mk():\n k = 0\n def h(z):\n  nonlocal k\n  k = (k + z) % 100000; return k\n return h\ng = mk()')
    for _ in range(r.randint(0, 3)): m.fun()
    v = ['x', 'y', 'u']; own = r.random() < .6; ind = 0
    if own: m.out.append('def main(x, y, u):'); ind = 1
    p = ' ' * ind; m.out.append(f'{p}L = {r.choice(["[1, 2, 3]", "[0.5, 1.5]", "[True, False]", "[1, 2.5, 3]", "[4]*5"])}; t = "ab"; o = None; q = None; D = {{}}; M = [[1, 2, 3], [4, 5, 6], [7, 8, 9]]; p = P(1)')
    if not own: m.out.append(f'x, y, u = {r.choice(["1, 2, 3", "0.5, 2, 1.5"])}')
    for _ in range(r.randint(1, 3)): m.loop(v, ind, r.choice([70, 150, 300]))
    m.out.append(f'{p}print(x, y, u, L[:12], t, D, M, p.a)'); m.out.append(f'{p}print(o if not o or o != L else 0)')
    if own: m.out.append('main(1, 2, 3)\nmain(0.5, 2, 1)\nfor _ in range(50): f = _\nmain(3, 1.5, 2.5)')
    return '\n'.join(m.out)
def run(a, **e): 
    try: p = subprocess.run(a, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=20, env={**os.environ, **e}); return p.returncode, p.stdout, p.stdout
    except subprocess.TimeoutExpired: return 'slow', b'', b''
def one(seed):
    s = program(seed); y = run([OURS, '-c', s], BARE_PY_ONLY='1')
    if y[0] == 125: return 'over ' + y[2].decode().strip()[15:50], seed, s
    x = run(['python3.15', '-W', 'ignore', '-c', s]); x, y = [(a, b, re.sub(rb'0x[0-9a-f]+', b'', c)) for a, b, c in (x, y)]
    if x[0] == 'slow' or x[0] == 1 and y[0] == 125: return 'skipped', seed, s
    return ('same' if x == y else 'DIFFERENT' if y[0] in (0, 1) else f'CRASH {y[0]}'), seed, (s, x, y)
if __name__ == '__main__':
    n = int(sys.argv[1]) if len(sys.argv) > 1 else 1000; a = int(sys.argv[2]) if len(sys.argv) > 2 else 0
    if n < 0: print(program(a)); sys.exit()
    with ThreadPoolExecutor(8) as x: R = list(x.map(one, range(a, a + n)))
    print(collections.Counter(r[0] for r in R).most_common(14)); bad = [r for r in R if r[0][:3] in ('DIF', 'CRA')]
    for r in sorted(bad, key=lambda r: len(r[2][0]))[:3]: print(r[0], r[1]); print(r[2][0][:1500]); print('orig', r[2][1]); print('ours', r[2][2])
    print([r[1] for r in bad][:20])
