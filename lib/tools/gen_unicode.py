#!/usr/bin/env python3
"""Writes src/unicode.bin, the properties behind \\p{...}, from the tables of the regex-syntax crate.
gen_unicode.py ~/.cargo/registry/src/*/regex-syntax-*/src/unicode_tables"""
import os, re, sys
D = sys.argv[1]; read = lambda f: open(f'{D}/{f}.rs').read()
def chars(s): return [int(m[1], 16) if m[1] else ord(m[2].encode().decode('unicode_escape')) if m[2][0] == '\\' else ord(m[2]) for m in re.finditer(r"'(?:\\u\{([0-9a-f]+)\}|(\\?.))'", s)]
def tables(f):
    t = read(f); names = re.findall(r'\("(\w+)", (\w+)\)', t[:t.index('];')]); o = {}
    for n, k in names: c = chars(re.search(r'pub const %s: .*?=\s*&\[(.*?)\];' % k, t, re.S)[1]); o[n] = list(zip(c[::2], c[1::2]))
    return o
def varint(n):
    o = bytearray()
    while n > 127: o.append(n & 127 | 128); n >>= 7
    o.append(n); return bytes(o)
norm = lambda s: re.sub('[ _-]', '', s).lower()
vals = read('property_values'); props = read('property_names')
def aliases(prop):
    t = re.search(r'"%s",\s*&\[(.*?)\n        \]' % prop, vals, re.S)[1]; o = {}
    for a, b in re.findall(r'\("([^"]+)", "([^"]+)"\)', t): o.setdefault(b, set()).add(norm(a))
    return o
out = bytearray()
def names(l): t = '|'.join(l).encode(); out.extend(varint(len(t)) + t)
def runs(b): out.extend(varint(len(b)) + b)
def partition(f, prop, skip=()):
    """Every character has one of these: runs of their length and value."""
    T = {k: v for k, v in tables(f).items() if k not in skip}; al = aliases(prop); K = sorted(T)
    names([','.join(sorted({norm(k)} | al.get(k, set()))) for k in K])
    at = 0; full = []
    for a, b, i in sorted((a, b, i) for i, k in enumerate(K) for a, b in T[k]):
        assert a >= at, (hex(a), hex(at))
        if a > at: full.append([at, a, len(K)])
        full.append([a, b + 1, i]); at = b + 1
    m = []
    for a, b, i in full:
        if m and m[-1][2] == i: m[-1][1] = b
        else: m.append([a, b, i])
    runs(b''.join(bytes([i]) + varint(b - a) for a, b, i in m))
partition('general_category', 'General_Category', ('Cased_Letter', 'Letter', 'Mark', 'Number', 'Punctuation', 'Symbol', 'Separator', 'Other'))
partition('script', 'Script')
B = tables('property_bool'); al = {}
for a, b in re.findall(r'\("([^"]+)", "([^"]+)"\)', props): al.setdefault(b, set()).add(norm(a))
w = read('perl_word'); c = chars(w[w.index('PERL_WORD'):]); B = {'word': list(zip(c[::2], c[1::2])), **{k: v for k, v in B.items() if k not in ('Any',)}}
out.extend(varint(len(B)))
for k, v in B.items():
    names([','.join(sorted({norm(k)} | al.get(k, set())))]); at = 0; o = bytearray()
    for a, b in v: o.extend(varint(a - at) + varint(b - a)); at = b
    runs(o)
open(os.path.dirname(os.path.abspath(__file__)) + '/../src/unicode.bin', 'wb').write(out); print(len(out))
