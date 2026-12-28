#!/usr/bin/env python3
"""Compare fd on synthetic trees. --bench also needs the bare peak example."""
import argparse, os, shlex, socket, statistics, subprocess, tempfile
from pathlib import Path

repo = Path(__file__).resolve().parent.parent
saved = Path('/usr/libexec/bare/fd')
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('tool', nargs='?', type=Path, default=repo/'bin/fd')
parser.add_argument('stock', nargs='?', type=Path, default=saved if saved.exists() else Path('/usr/bin/fd'))
parser.add_argument('--bench', action='store_true')
args = parser.parse_args()
tools = [p.absolute() for p in (args.tool, args.stock)]
peak = repo/'target/release/examples/peak'
assert not os.path.samefile(*tools)

def call(i, words, timed=False, stdout=subprocess.PIPE):
    cmd = [tools[i], *words]
    if timed: cmd = [peak, '--time', *cmd]
    env = dict(HOME=str(home), XDG_CONFIG_HOME=str(home/'.config'), LC_ALL='C.UTF-8', NO_COLOR='1')
    if not i: env['BARE_ONLY'] = '1'
    return subprocess.run(cmd, env=env, stdout=stdout, stderr=subprocess.PIPE, timeout=5)

def compare(*cases):
    for case in cases:
        words = shlex.split(case) if isinstance(case, str) else case
        a, b = (call(i, words) for i in range(2))
        assert a.returncode != 125, (case, 'unexpected handoff')
        for attr in ('returncode', 'stderr', 'stdout'):
            x, y = getattr(a, attr), getattr(b, attr)
            assert x == y, (case, attr, x, y)
    return len(cases)

def handoff(*cases):
    for words in cases:
        p = call(0, shlex.split(words))
        assert p.returncode == 125 and not p.stdout and p.stderr.endswith(b': not done here\n'), (words, p)

def searches():
    for d in ('.git/info', 'src/lib', 'src/empty', 'src/.cache', 'src.old', 'docs', 'build', '.dot', 'dir.rs'):
        Path(d).mkdir(parents=True)
    for name in ('src/Foo.rs', 'src/lib/test42.RS', 'src/lib/drop.rs', 'src/.cache/test.rs', 'src/note.txt',
                 'src/.rs', 'src/.only.rs', 'src.old/copy.rs', 'src/package.tar.gz', 'docs/README.md',
                 'build/ignored.rs', '.dot/inside', 'hidden.tmp', 'keep.tmp', 'excluded', 'sample', 'sample.old',
                 'a b', '-dash', '.visible.', '..rs', 'line\nbreak', 'Äpfel', 'a+b', 'λ.rs', '123', 'empty'):
        Path(name).touch()
    open(b'raw\xff.bin', 'wb').close()
    Path('run').write_text('data')
    Path('run').chmod(0o755)
    Path('alias').symlink_to('src')
    Path('link').symlink_to('src/Foo.rs')
    Path('dead').symlink_to('missing')
    Path('src/back').symlink_to('..')
    os.mkfifo('fifo')
    with socket.socket(socket.AF_UNIX) as s: s.bind('socket')
    Path('.gitignore').write_text('build/\n*.tmp\nsrc/lib/*.rs\n')
    Path('.git/info/exclude').write_text('excluded\n')
    Path('.ignore').write_text('!keep.tmp\n!src/lib/drop.rs\n')
    Path('src/.fdignore').write_text('lib/drop.rs\n!.only.rs\n')
    Path('src/.rgignore').write_text('Foo.rs\n')
    n = compare('', '-V', '-0', '-H', '-I', '-u', '-uu', '--ignore -u', '--no-hidden -u', '--no-ignore-vcs',
        '-t f', '-td', '-tl', '-ts', '-tp', '-tx', '-te', '-te -td', '-te -tf', '-tf -tl', '-tx -td',
        '-L', '-L -tl', '-L -tf -e rs', '--one-file-system', '-e rs', '-s -e .RS', '-e tar.gz',
        '-e rs -e md -td', '-H -e rs', '-d0', '-d1', '--min-depth=2', '--exact-depth 2', '--prune -td',
        '-E build -E "*.tmp"', '-E "src/**"', '-E "**/lib/*"', '-I -E /src/', '-E /lib/ . src',
        'foo', 'FOO', '-s foo', '-i FOO', '-F a+b', '--exact Foo.rs', '-g "*.rs"', '-ig "F*.RS"',
        '-g "*.{md,rs}"', '-g "test[0-9]?.rs"', '-gp "**/src/**/*.rs"', '-g "??.rs"', 'äpfel',
        r"'^test\d+\.rs$'", r"'(?i)^(foo|test[0-9]+)\.rs$'", r"'^[^.]+$'", r"'^line.break$'",
        r"'^.{2,5}$'", '-p "src/lib/"', 'test --and rs', '-g "*rs" --and "*oo*"', '-- -dash', '-q Foo',
        '-q no-such-file', '-0 --strip-cwd-prefix', '--strip-cwd-prefix=never', '--path-separator "::"',
        '--search-path src --search-path docs', '-C src', '-C src -a . lib', '. ./src', '. .', '. src',
        '. src//', '. src/.', '. alias', '-a . alias', '-a . src/../docs', '. docs src docs', '-0 . src',
        ['.', str(Path('src').absolute())], '. missing', '. sample', '. missing src', '-C missing',
        'src/lib', '-g ".*"', r"'^\.git'", '-H -g ".*"', '-q . missing', '-j1 -tf', '-j2 -td',
        '-S +1b', '-S -1KiB', '-S +1b -S -4B', '-S 4b', '-S +0b -tl', '-LS 0b', '-S 0b -te',
        '--ignore-contain .git', '--ignore-contain lib', '--ignore-contain Foo.rs -L',
        '--format "{/}"', '--format "{}|{/}|{//}|{.}|{/.}|{{}}" -H', '--format "{.}" -0',
        '--format "{//}" -a', '--format "{/}" -td', '--format "{.}" . ./src')
    reader, writer = os.pipe()
    os.close(reader)
    for i in range(2):
        p = call(i, [], stdout=writer)
        assert p.returncode == 1 and not p.stderr, (i, p)
    os.close(writer)
    os.chdir('src')
    n += compare('', '--no-ignore-parent', '. lib', '-L -d2', '-a -p /src/', '--ignore-vcs -e rs')
    os.chdir('..')
    handoff('-x never-run', '-X never-run', '--list-details', '-c always', '--ignore-file x',
            '-1', '--max-results 3', '--type bogus', '-d nope', '-g "["', "'(?=look)'", '--bogus')
    os.mkfifo('docs/.ignore')
    handoff('. missing src docs')
    os.chdir('..')
    common = Path('repo/.git').absolute()
    link = common/'worktrees/other'
    link.mkdir(parents=True)
    (link/'commondir').write_text('../..\n')
    Path('other/sub').mkdir(parents=True)
    os.chdir('other')
    Path('.git').write_text(f'gitdir: {link}\n')
    Path('.gitignore').write_text('ignored\n')
    for name in ('keep', 'sub/keep', 'sub/excluded', 'sub/ignored'): Path(name).touch()
    n += compare('', '-H', '. sub', '--no-ignore-parent . sub', '--no-ignore-vcs', '-I')
    Path('.git').write_text('gitdir: /arbitrary\n')
    handoff('')
    os.chdir('..')
    Path('plain').mkdir()
    os.chdir('plain')
    Path('.gitignore').write_text('a\n')
    Path('a').touch()
    n += compare('', '--no-require-git', '--no-ignore-vcs')
    (home/'.config/fd').mkdir()
    (home/'.config/fd/ignore').write_text('a\n')
    handoff('')
    n += compare('-I')
    (home/'.config/fd/ignore').rename(home/'saved')
    (home/'.gitconfig').write_text('[core]\nexcludesFile = ~/.gitignore\n')
    handoff('')
    (home/'.gitconfig').rename(home/'config')
    return n

def bench():
    for d in ('.git/info', 'target'): Path(d).mkdir(parents=True)
    Path('.gitignore').write_text('target/\n*.tmp\n')
    Path('.fdignore').write_text('*.go\n!keep.go\n')
    Path('.ignore').write_text('generated.*\n')
    for i in range(128):
        d = Path(f'src/part{i:03}')
        d.mkdir(parents=True)
        for k in range(64):
            stem = 'test' if k % 7 == 0 else 'file'
            ext = ('txt', 'rs', 'h', 'js', 'rs', 'py', 'tmp', 'go')[k % 8]
            (d/f'{stem}{k:03}.{ext}').touch()
        if i % 2: (d/'.ignore').write_text('*.txt\n')
        (d/'README.md').touch()
        (d/'run').touch(mode=0o755)
    print('16 alternating pairs, -j2. Medians for bare and stock in ms, CPU ms and peak KiB')
    for case in ['. src/part000', 'README', '-g "README.*"', r"'^test[0-9]+\.rs$'", '-tf -e rs',
                 '-td', '-tx', '-te -tf', '-0 -u', '-p "src/part00.*/test.*rs$"', '-q never-matches']:
        words = ['-j2', *shlex.split(case)]
        end = b'\0' if '-0' in words else b'\n'
        ref = call(1, words)
        assert ref.returncode == int('-q' in words) and not ref.stderr, (case, ref)
        count = ref.stdout.count(end)
        def records(data): return data if count <= 1000 else sorted(data.split(end))
        expected = records(ref.stdout)
        samples = [[], []]
        for j in range(16):
            for i in (j % 2, 1 - j % 2):
                p = call(i, words, True)
                assert p.returncode == ref.returncode and records(p.stdout) == expected, (case, i, p.stderr)
                elapsed, cpu, rss = map(int, p.stderr.split())
                samples[i].append((elapsed / 1e6, cpu / 1000, rss))
        print(f'{case:30} {count:5} {len(ref.stdout):7} B  rc {ref.returncode}', end='')
        for sample in samples:
            print('   %6.3f %6.3f %5.0f' % tuple(map(statistics.median, zip(*sample))), end='')
        print(flush=True)

with tempfile.TemporaryDirectory(prefix='fd-test-') as tmp:
    home = Path(tmp)/'home'
    (home/'.config').mkdir(parents=True)
    os.chdir(tmp)
    assert call(1, ['--version']).stdout == b'fd 10.5.2\n'
    Path('repo').mkdir()
    os.chdir('repo')
    print(searches(), 'native comparisons passed, handoffs verified')
    if args.bench:
        os.chdir(tmp)
        Path('bench').mkdir()
        os.chdir('bench')
        bench()
    os.chdir(repo)
