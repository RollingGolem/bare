#!/usr/bin/env -S uv run --with git+https://github.com/chadbrewbaker/santa@61822d02b69e9768b3a98065d288a27d114e679c
"""How close the search loops are to what the processor can do: the least cycles a loop needs per 64 bytes, by santa's
count of execution units and dependency chains, beside the cycles it takes. floor.py [PROGRAM]
Without PROGRAM, builds lib/tests/speed.rs, which has the loops and times them. The unit counts are those of Zen 5."""
import os, re, subprocess, sys
from santa import floorgen as F
H = os.path.dirname(os.path.abspath(__file__)) + '/..'; T = H + '/target/speed'
# Units: per cycle, measured on a Ryzen 9 9950X3D. santa's `alu` is one pool for whole numbers and vectors; Zen 5 has 6 and 4. `load` is for vectors.
UNITS = dict(issue=8, alu=10, vec=4, vec512=4, p5=2, shuf=2, p1=6, load=2, load512=2, store=2, branch=3, taken=2)
# A plain chain of vector steps takes 2 cycles each, but `count` shows that 1 is possible.
DELAY = dict(vec=1, vec512=1, p5=3, shuf=1, gf=3, fp=3, fma=4, alu=1, lea3=1, mul=3, p1=1, mullq=3, load=4, vload=7, store=0, branch=0)
ZEN5 = dict(arch='x86', name='Zen 5', key='zen5', resources={k: dict(cap=v, measured=None, source='') for k, v in UNITS.items()}, latency=DELAY)
# What speed.rs calls a loop, the function it is in, and the bytes it covers per round.
LOOPS = [l.split() for l in '''memchr memchr32 128
count count32 64
next_pair pair32Kb0_ 64
next_pair_i pair32Kb1_ 64
next_any next_any64 64'''.split('\n')]

def loop(funcs, name):
    """The hottest loop of a function: the shortest that has a vector load."""
    f, ins = next((f, i) for f, i in funcs.items() if name in f and 'closure' not in f)
    for a, b in F.find_loops(ins, 'x86'):
        body = ins[a:b + 1]
        if any(re.search(r'\(.*%[xyz]mm', o) for _, _, o in body): return body
def main():
    exe = sys.argv[1] if len(sys.argv) > 1 else T + '/release/examples/speed'
    if len(sys.argv) < 2: subprocess.run([H + '/build.sh', '-p', 'bare', '--example', 'speed', '--target-dir', T], check=True, env=dict(os.environ, CARGO_PROFILE_RELEASE_STRIP='none'))
    took = {l.split()[0]: l.split()[1:] for l in subprocess.run([exe], capture_output=True, text=True, check=True).stdout.splitlines()}
    funcs = F.parse_objdump(subprocess.run(['objdump', '-d', '--no-show-raw-insn', exe], capture_output=True, text=True, check=True).stdout)
    print(f"{'Cycles per 64 bytes':20}{'4 KB: least':>12}{'took':>6}{'256 KB: least':>15}{'took':>6}  what limits the loop itself")
    for name, f, n in LOOPS:
        N = 6400; body = loop(funcs, f); fl = F.analyse(body, ZEN5, N, name, chain_trips=N)['floors']; k = 64 / int(n) / N; low = fl[0]['floor'] * k
        # The second cache delivers 64 bytes a cycle.
        print(f"{name:20}{low:12.2f}{took[name][0]:>6}{max(low, 1):15.2f}{took[name][1]:>6}  " + ', '.join(f"{x['name']} {x['floor'] * k:.2f}" for x in fl[:3]) + (', crosses a code line' if body[-1][0] - body[0][0] < 60 and body[0][0] // 64 != body[-1][0] // 64 else ''))
main()
