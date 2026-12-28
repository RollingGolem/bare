"""Check output, diagnostics, status and untouched handoffs against GNU diffutils."""
import os, random, subprocess, tempfile
from pathlib import Path

ours = Path(os.environ.get('OURS', Path(__file__).resolve().parents[1] / 'bin')).resolve()
orig = Path(os.environ.get('ORIG', '/usr/libexec/bare' if Path('/usr/libexec/bare/diff').exists() else '/usr/bin')).resolve()
os.environ.update(BARE_ONLY='1', LC_ALL='C.UTF-8', TZ='UTC', PATH=f'{orig}:/usr/bin')

def run(root, cmd, stdin=b''):
    tool = cmd[0]
    p = subprocess.run(cmd, executable=root / tool, input=stdin, capture_output=True, timeout=5)
    return p.returncode, p.stdout, p.stderr

def check(cmd, stdin=b''):
    argv = cmd.split()
    a, b = (run(root, argv, stdin) for root in (orig, ours))
    assert a == b, (cmd, a[0], b[0], a[1][:200], b[1][:200], a[2], b[2])

with tempfile.TemporaryDirectory() as work:
    os.chdir(work)
    a, b, c = map(Path, 'abc')
    a.write_bytes(b'a' * 4096)
    b.write_bytes(b'b' + b'a' * 4095)
    for cmd in ['cmp -l a b', 'cmp -lb -n4095 a b', 'cmp -i2:1 -n5 a -', 'cmp -s missing b', 'cmp -b a -']:
        check(cmd, b'a\na\x00\xff')
    prefix = b'common\n' * 20000
    for f, middle in zip((a, b, c), (b'one', b'two', b'three')):
        f.write_bytes(prefix + middle + b'\n.\nend')
    for cmd in ['diff -u a b', 'diff -C0 a b', 'diff -e a b', 'diff -qbe a b', 'diff -D XYZ a b', 'diff --changed-group-format=%(n=1?%>:a) a b',
                'diff3 -m a b c', 'diff3 -A a b c', 'diff3 a b c', 'sdiff -sw25 a b']:
        check(cmd)
    line = b'the same words\n'
    tail = line * 40000
    a.write_bytes(line + tail)
    b.write_bytes(tail)
    check('diff -U2 -p a b')
    a.write_bytes('古\told\n'.encode() + tail)
    b.write_bytes('é\tnew\n'.encode() + tail)
    check('diff -ut a b')
    a.write_bytes(b'a' * 131071 + b'\r\n')
    b.write_bytes(b'A' * 131071 + b'\n')
    check('diff -qis --strip-trailing-cr a b')
    b.write_bytes(b'b\0\r\n')
    c.write_bytes(b'b\0\n')
    check('diff3 --strip-trailing-cr a b c')
    for d in ['x', 'y']:
        Path(d).mkdir()
        Path(d, 'link').symlink_to(d)
    Path('x/only').write_bytes(b'no newline')
    check('diff -ruN --no-dereference x y')
    rng = random.Random(37)
    for i in range(64):
        for f in (a, b, c):
            f.write_bytes(b''.join(rng.choices([b'A\n', b'a\n', b'\t\n', b'\n', b'B\r\n', b'.\n'], k=rng.randrange(30))))
        check(rng.choice(['diff -U1 -B a b', 'diff -id a b', 'diff -n a b', 'diff -I ^A -w a b', 'sdiff -ltw32 a b', 'diff3 -mE a b c']))
    for cmd in ['diff -X - -l a b', 'sdiff -o merged a b', 'sdiff --diff-program=unused a b', 'diff3 --diff-program=unused a b c']:
        argv = cmd.split()
        with a.open('rb') as inp:
            p = subprocess.run(argv, executable=ours / argv[0], stdin=inp, capture_output=True, timeout=5)
            assert p.returncode == 125 and not p.stdout and inp.tell() == 0 and not Path('merged').exists(), cmd
print('diffutils OK')
