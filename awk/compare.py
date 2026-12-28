"""python3 awk/compare.py BARE GAWK"""
import os, subprocess, sys, tempfile
from pathlib import Path

ours, gnu = sys.argv[1:]
data = ("a 12 é\nb -0.5 x\na 3.25 y\n\n" * 3000 + "z 4 last").encode()

def run(exe, *args, stdin=None, **env):
    p = subprocess.run(["awk", *args], executable=exe, env={"LC_ALL": "C.UTF-8", "BARE_ONLY": "1", **env},
                       input=None if stdin else data, stdin=stdin, capture_output=True, timeout=5)
    return p.returncode, p.stdout, p.stderr

for args in [
    ["1"], ["END{print NR,NF,$0,length(RT)}"], ["NF{print NR,$2,$NF}"],
    ["!seen[$1]++"], ["{a[$1]+=$2} END{for(k in a)print k,a[k]}"],
    ['NR>=5000 && NR<5010{s=s $1 ":" $2 ORS} END{print NR,s}'],
    ["-F", "[[:space:]]+", 'NF{$2+=1; OFS=":"; print $0}'],
    ["-v", "r=^[ab]", r'$1~r {printf "%-3s %06.2f\n",toupper($3),$2}'],
    [r'{split($0,a); if(match(a[2],/([0-9]+)/,m))print m[1],RSTART,RLENGTH}'],
    ['NR==2,NR==6 {if(!NF)next; gsub(/[0-9]+/,"<&>"); print} END{exit 7}'],
    ["BEGIN{print 1; print 1/0}"],
]:
    assert run(ours, *args) == run(gnu, *args), args

with tempfile.TemporaryFile() as f:
    f.write(data)
    f.seek(0)
    status, out, _ = run(ours, 'BEGIN{getline; print} {print $2 ~ $1}', stdin=f)
    assert status == 125 and not out and f.tell() == 0

with tempfile.TemporaryDirectory() as d:
    path = Path(d)
    (path / "rules.awk").write_text("NR<4 {\n print $2\n}\n")
    (path / "end").write_text("ENDFILE {print FNR}")
    (path / "fail").write_text("\nEND {print 1/0}")
    (path / "special").write_text('BEGIN {print "ran"; getline} {print $0 > "out"}')
    os.mkfifo(path / "fifo")
    for args in [
        ["-e", "BEGIN {print ARGC}", "-frules", "--source=END{print NR}"],
        ["--file", "rules.awk", "-fend", "-", d + "/missing"],
        ["-Erules", "a=b"], ["--exec=rules", "--"], ["-f", d + "/rules", "-ffail"],
    ]:
        assert run(ours, *args, AWKPATH=d) == run(gnu, *args, AWKPATH=d), args
    with tempfile.TemporaryFile() as f:
        f.write(data)
        f.seek(0)
        for name in ("fifo", "special", "-"):
            status, out, _ = run(ours, "-f", name, stdin=f, AWKPATH=d)
            assert status == 125 and not out and f.tell() == 0
