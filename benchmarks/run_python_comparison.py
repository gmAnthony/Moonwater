#!/usr/bin/env python3
"""Moonwater vs. Python on real reads: FASTQ summary statistics.

Builds a ~110 MB plain FASTQ from the home-page HG002 sample
(web/public/home/hg002-r1-20k.fastq.gz, repeated --repeat times), then
times programs that compute the same statistics on it, all single-threaded:

  * moonwater-seq-stats --threads 1
  * plain Python (stdlib only, below)
  * Biopython ``SeqIO.parse`` (only if Biopython is importable)
  * ``seqkit stats -a -T -j 1`` (only if seqkit is on PATH; it computes more)

Every program must print the same read count, total bases, min/max length,
GC count and N50 as Moonwater (seqkit: count, bases, min, max, N50), or the
run fails. Wall time is the median of --reps runs on a warm page cache; peak
RSS is Linux/macOS ``wait4`` ``ru_maxrss``.

Usage (from the repository root, after ``cargo build --release -p moonwater-seq-stats``):

    python3 benchmarks/run_python_comparison.py --python /path/to/python \\
        --out benchmarks/results/<name>.json --markdown benchmarks/results/<name>.md

Zero dependencies itself; Biopython and seqkit are optional external references,
like samtools and bcftools elsewhere in this directory.
"""

from __future__ import annotations

import argparse
import gzip
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SAMPLE = ROOT / "web/public/home/hg002-r1-20k.fastq.gz"

STATS_HELPERS = r'''
import sys
def n50(lengths):
    lengths = sorted(lengths, reverse=True)
    half = sum(lengths) / 2
    acc = 0
    for length in lengths:
        acc += length
        if acc >= half:
            return length
    return 0
def report(count, bases, mn, mx, gc, lengths):
    print(f"reads={count} bases={bases} min={mn} max={mx} gc={gc} n50={n50(lengths)}")
'''

PLAIN_PYTHON = STATS_HELPERS + r'''
# Plain Python: four lines per record, a str object per line.
count = bases = gc = 0
mn = mx = None
lengths = []
with open(sys.argv[1]) as f:
    while True:
        header = f.readline()
        if not header:
            break
        seq = f.readline().rstrip("\n")
        f.readline(); f.readline()
        n = len(seq)
        count += 1; bases += n
        gc += seq.count("G") + seq.count("C") + seq.count("g") + seq.count("c")
        mn = n if mn is None else min(mn, n)
        mx = n if mx is None else max(mx, n)
        lengths.append(n)
report(count, bases, mn, mx, gc, lengths)
'''

BIOPYTHON = STATS_HELPERS + r'''
# Biopython: SeqIO.parse yields one SeqRecord (with Seq and qualities) per read.
from Bio import SeqIO
count = bases = gc = 0
mn = mx = None
lengths = []
for rec in SeqIO.parse(sys.argv[1], "fastq"):
    seq = str(rec.seq)
    n = len(seq)
    count += 1; bases += n
    gc += seq.count("G") + seq.count("C") + seq.count("g") + seq.count("c")
    mn = n if mn is None else min(mn, n)
    mx = n if mx is None else max(mx, n)
    lengths.append(n)
report(count, bases, mn, mx, gc, lengths)
'''


# A tiny separate spawner keeps this script's own memory out of the child's
# ru_maxrss (a forked child counts the parent's pages until it execs).
SPAWNER = r"""
import json, os, sys, time
out = os.open(sys.argv[1], os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
t0 = time.perf_counter()
pid = os.fork()
if pid == 0:
    os.dup2(out, 1)
    os.dup2(os.open(os.devnull, os.O_WRONLY), 2)
    os.execvp(sys.argv[2], sys.argv[2:])
_, status, usage = os.wait4(pid, 0)
wall = (time.perf_counter() - t0) * 1000
print(json.dumps({"wall": wall, "maxrss": usage.ru_maxrss, "code": os.waitstatus_to_exitcode(status)}))
"""


# A tiny C spawner (fork, exec, wait4) keeps the harness's own memory out of the
# child's ru_maxrss: Linux counts the pre-exec pages of a forked child, so a
# Python parent would add several MiB to every reading. Falls back to a minimal
# Python spawner when no C compiler is available; the floor is recorded either way.
C_SPAWNER = r"""
#include <fcntl.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
int main(int argc, char **argv) {
    int out = open(argv[1], O_WRONLY | O_CREAT | O_TRUNC, 0600);
    struct timespec t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);
    pid_t pid = fork();
    if (pid == 0) {
        dup2(out, 1);
        int devnull = open("/dev/null", O_WRONLY);
        dup2(devnull, 2);
        execvp(argv[2], argv + 2);
        _exit(127);
    }
    int status;
    struct rusage ru;
    wait4(pid, &status, 0, &ru);
    clock_gettime(CLOCK_MONOTONIC, &t1);
    double wall = (t1.tv_sec - t0.tv_sec) * 1e3 + (t1.tv_nsec - t0.tv_nsec) / 1e6;
    int code = WIFEXITED(status) ? WEXITSTATUS(status) : 128;
    printf("{\"wall\": %.3f, \"maxrss\": %ld, \"code\": %d}\n", wall, ru.ru_maxrss, code);
    return 0;
}
"""

_SPAWNER_CMD: list[str] = []


def spawner(tmpdir: Path) -> str:
    """Build the C spawner if a compiler exists; returns a description of what is used."""
    cc = shutil.which("cc")
    if cc:
        src = tmpdir / "spawn.c"
        exe = tmpdir / "spawn"
        src.write_text(C_SPAWNER)
        if subprocess.run([cc, "-O2", "-o", str(exe), str(src)], capture_output=True).returncode == 0:
            _SPAWNER_CMD[:] = [str(exe)]
            return "C fork/exec/wait4 spawner"
    _SPAWNER_CMD[:] = [sys.executable, "-I", "-S", "-c", SPAWNER]
    return "python3 -I -S fork spawner"


def run_once(cmd: list[str]) -> tuple[float, float, str]:
    """Wall ms, peak RSS MiB, stdout."""
    with tempfile.NamedTemporaryFile() as out:
        spawned = subprocess.run([*_SPAWNER_CMD, out.name, *cmd], capture_output=True, text=True, check=True)
        r = json.loads(spawned.stdout)
        if r["code"] != 0:
            raise SystemExit(f"command failed: {cmd}")
        rss = r["maxrss"] / (1024 * 1024 if sys.platform == "darwin" else 1024)
        return r["wall"], rss, Path(out.name).read_text()


def measure(name: str, cmd: list[str], reps: int, empty: Path, data: Path) -> dict:
    run_once(cmd)  # warm-up
    runs = [run_once(cmd) for _ in range(reps)]
    # Same program on an empty file: the memory it holds before any data arrives.
    empty_cmd = [str(empty) if arg == str(data) else arg for arg in cmd]
    baseline = statistics.median(run_once(empty_cmd)[1] for _ in range(3))
    walls = sorted(r[0] for r in runs)
    q1, _, q3 = statistics.quantiles(walls, n=4) if len(walls) > 1 else (walls[0], 0, walls[0])
    return {
        "name": name,
        "command": cmd,
        "reps": reps,
        "samplesMs": [round(w, 2) for w in walls],
        "medianMs": round(statistics.median(walls), 1),
        "iqrMs": round(q3 - q1, 1),
        "medianPeakRssMiB": round(statistics.median(r[1] for r in runs), 1),
        "emptyInputPeakRssMiB": round(baseline, 1),
        "stdout": runs[0][2].strip(),
    }


def moonwater_summary(stdout: str) -> str:
    d = json.loads(stdout)
    return (
        f"reads={d['recordCount']} bases={d['totalBases']} min={d['minLength']} "
        f"max={d['maxLength']} gc={d['gcBases']} n50={d['n50']}"
    )


def seqkit_summary(stdout: str) -> str:
    header, row = stdout.strip().splitlines()[:2]
    cells = dict(zip(header.split("\t"), row.split("\t")))
    return f"reads={cells['num_seqs']} bases={cells['sum_len']} min={cells['min_len']} max={cells['max_len']} n50={cells['N50']}"


def cpu_model() -> str:
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    if sys.platform == "darwin":
        return tool_version(["sysctl", "-n", "machdep.cpu.brand_string"])
    return platform.machine()


def git_commit() -> str:
    head = subprocess.run(["git", "rev-parse", "--short=12", "HEAD"], cwd=ROOT, capture_output=True, text=True).stdout.strip()
    dirty = subprocess.run(["git", "status", "--porcelain"], cwd=ROOT, capture_output=True, text=True).stdout.strip()
    return head + ("-dirty" if dirty else "")


def tool_version(cmd: list[str]) -> str:
    try:
        return subprocess.run(cmd, capture_output=True, text=True).stdout.strip().splitlines()[0]
    except (OSError, IndexError):
        return "absent"


SIZE_PROBE = r"""
import json, os, sys, sysconfig
def tree(path):
    total = 0
    for root, dirs, files in os.walk(path):
        dirs[:] = [d for d in dirs if d not in ("site-packages", "dist-packages")]
        for name in files:
            fp = os.path.join(root, name)
            if not os.path.islink(fp):
                total += os.path.getsize(fp)
    return total
exe = os.path.realpath(sys.executable)
libdir = sysconfig.get_config_var("LIBDIR") or ""
ldlib = sysconfig.get_config_var("LDLIBRARY") or ""
shared = os.path.join(libdir, ldlib)
interp = os.path.getsize(exe) + tree(sysconfig.get_paths()["stdlib"])
if ldlib.endswith((".so", ".dylib")) and os.path.exists(shared) and not os.path.islink(shared):
    interp += os.path.getsize(shared)
bio = None
try:
    import Bio, numpy
    bio = 0
    for mod in (Bio, numpy):
        pkg = os.path.dirname(mod.__file__)
        bio += tree(pkg)
        libs = pkg + ".libs"
        if os.path.isdir(libs):
            bio += tree(libs)
except ImportError:
    pass
print(json.dumps({"interpreter": interp, "biopythonAndNumpy": bio}))
"""


def measure_sizes(python: str, moonwater: Path, seqkit: str | None) -> dict:
    """Bytes someone has to ship or install to run each program (see the record's notes)."""
    probe = json.loads(subprocess.run([python, "-I", "-c", SIZE_PROBE], capture_output=True, text=True, check=True).stdout)
    wasm = ROOT / "web/public/catalog/assets/moonwater.seq-stats/1.0.0/moonwater_seq_stats_wasm.wasm"
    sizes = {
        "moonwaterNativeBinary": moonwater.stat().st_size,
        "moonwaterWasmModule": wasm.stat().st_size,
        "pythonInterpreterAndStdlib": probe["interpreter"],
        "plainPythonScript": len(PLAIN_PYTHON.encode()),
    }
    if probe["biopythonAndNumpy"] is not None:
        sizes["biopythonAndNumpy"] = probe["biopythonAndNumpy"]
    if seqkit:
        sizes["seqkitBinary"] = Path(seqkit).resolve().stat().st_size
    return sizes


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--python", default=sys.executable, help="Python interpreter for the Python baselines")
    ap.add_argument("--moonwater", default=str(ROOT / "target/release/moonwater-seq-stats"))
    ap.add_argument("--repeat", type=int, default=10, help="Times the 20k-read sample is repeated")
    ap.add_argument("--reps", type=int, default=7)
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--markdown", type=Path, required=True)
    args = ap.parse_args()

    commit = git_commit()
    with tempfile.TemporaryDirectory() as tmp:
        tmpdir = Path(tmp)
        fastq = tmpdir / "hg002-r1-repeated.fastq"
        one = gzip.decompress(SAMPLE.read_bytes())
        with fastq.open("wb") as f:
            for _ in range(args.repeat):
                f.write(one)
        del one
        spawner_kind = spawner(tmpdir)
        floor_mib = statistics.median(run_once(["true"])[1] for _ in range(3))
        empty = tmpdir / "empty.fastq"
        empty.write_bytes(b"")
        plain = tmpdir / "plain_python.py"
        plain.write_text(PLAIN_PYTHON)
        bio = tmpdir / "biopython_seqio.py"
        bio.write_text(BIOPYTHON)

        results = [measure("moonwater-seq-stats", [args.moonwater, "--format", "fastq", "--threads", "1", str(fastq)], args.reps, empty, fastq)]
        expected = moonwater_summary(results[0]["stdout"])
        results[0]["summary"] = expected

        python_version = tool_version([args.python, "--version"])
        rows = [("Plain Python", [args.python, "-I", str(plain), str(fastq)])]
        has_bio = subprocess.run([args.python, "-I", "-c", "import Bio"], capture_output=True).returncode == 0
        bio_version = tool_version([args.python, "-I", "-c", "import Bio; print(Bio.__version__)"]) if has_bio else "absent"
        if has_bio:
            rows.append(("Biopython SeqIO.parse", [args.python, "-I", str(bio), str(fastq)]))
        for name, cmd in rows:
            r = measure(name, cmd, max(3, args.reps // 2), empty, fastq)
            r["summary"] = r["stdout"]
            if r["summary"] != expected:
                raise SystemExit(f"{name} disagrees with Moonwater:\n  {r['summary']}\n  {expected}")
            results.append(r)

        seqkit = shutil.which("seqkit")
        seqkit_version = tool_version([seqkit, "version"]) if seqkit else "absent"
        if seqkit:
            r = measure("seqkit stats -a", [seqkit, "stats", "-a", "-T", "-j", "1", str(fastq)], args.reps, empty, fastq)
            r["summary"] = seqkit_summary(r["stdout"])
            want = " ".join(p for p in expected.split() if not p.startswith("gc="))
            if r["summary"] != want:
                raise SystemExit(f"seqkit disagrees with Moonwater:\n  {r['summary']}\n  {want}")
            results.append(r)

        sizes = measure_sizes(args.python, Path(args.moonwater), seqkit)
        record = {
            "schemaVersion": "1",
            "workload": "FASTQ summary statistics, 1 thread",
            "input": {
                "source": "web/public/home/hg002-r1-20k.fastq.gz (GIAB HG002 Illumina 2x250 R1, first 20k reads)",
                "repeat": args.repeat,
                "bytes": fastq.stat().st_size,
                "summary": expected,
            },
            "provenance": {
                "recordedAt": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                "gitCommit": commit,
                "machine": f"{cpu_model()} ({os.cpu_count()} logical CPUs), {platform.system()} {platform.release()} ({platform.machine()})",
                "python": python_version,
                "biopython": bio_version,
                "seqkit": seqkit_version,
                "method": f"median wall time on a warm page cache after one warm-up; peak RSS from wait4 ru_maxrss via a {spawner_kind}",
                "spawnerFloorMiB": round(floor_mib, 1),
            },
            "results": [{k: v for k, v in r.items() if k != "stdout"} for r in results],
            "sizesBytes": sizes,
            "sizeNotes": (
                "Installed bytes on this machine. Moonwater: the release binary, and the catalog's browser module for the same tool. "
                "Python: the interpreter executable, its shared library if any, and the standard library directory (no site-packages or dist-packages). "
                "Biopython: the Bio and numpy package directories (numpy is Biopython's one required dependency), on top of Python."
            ),
        }

    args.out.write_text(json.dumps(record, indent=2) + "\n")
    mb = record["input"]["bytes"] / 1e6
    lines = [
        "# Moonwater vs. Python: FASTQ summary statistics on real reads",
        "",
        f"- **Recorded at:** `{record['provenance']['recordedAt']}` (git `{commit}`)",
        f"- **Machine:** {record['provenance']['machine']}",
        f"- **Input:** HG002 R1 sample repeated {args.repeat}x, `{mb:.2f} MB` plain FASTQ; every program agreed: `{expected}`",
        f"- **References:** `{python_version}`; Biopython `{bio_version}`; `{seqkit_version}`",
        f"- **Method:** {record['provenance']['method']} (`true` reads {record['provenance']['spawnerFloorMiB']} MiB); all single-threaded",
        "",
        "| Program | Median (ms) | IQR (ms) | Peak RSS (MiB) | Peak RSS, empty input (MiB) | Reps |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for r in results:
        lines.append(f"| {r['name']} | {r['medianMs']} | {r['iqrMs']} | {r['medianPeakRssMiB']} | {r['emptyInputPeakRssMiB']} | {r['reps']} |")
    lines += ["", "seqkit `stats -a` also computes quality metrics (Q20, Q30, mean quality), so it does more work than the others.", ""]
    lines += ["## What each needs installed", "", "| Item | Bytes | MiB |", "| --- | ---: | ---: |"]
    for key, value in sizes.items():
        lines.append(f"| `{key}` | {value} | {value / 2**20:.2f} |")
    lines += ["", record["sizeNotes"], ""]
    args.markdown.write_text("\n".join(lines))
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
