#!/usr/bin/env python3
"""Bring-your-own multi-GB real-data benchmark harness (Issue #134).

Pure Python 3.10+ stdlib only. Works on Linux and macOS (Apple Silicon / Intel).
Point `--input` at any local real-world multi-GB bioinformatics file (for example
a 30 GB Gar/GIAB `.bam`, `.fastq.gz`, `.fastq`, `.vcf`, `.vcf.gz`, or `.bcf`):

    python3 benchmarks/run_byo_large_bench.py \
      --input /path/to/large_file.bam \
      --label "GIAB-HG002-30GB" \
      --out-md benchmarks/results/v1.7.0-byo-large.md \
      --out-json benchmarks/results/v1.7.0-byo-large.json

Features:
  - Auto-detects format via magic bytes + extension (`.bam`, `.fastq`, `.fastq.gz`,
    `.fasta`, `.fasta.gz`, `.vcf`, `.vcf.gz`, `.bcf`), or accepts explicit `--format`.
  - Automatically scales Moonwater execution limits (`--max-decompressed-bytes`,
    `--max-output-bytes`, `--max-records`) for multi-GB inputs without altering
    scientific semantics.
  - Benchmarks Moonwater at `--threads 1` and `--threads auto` (plus optional
    `--receipt` overhead and `--compression-level 1` for BAM / `3` for BCF writes)
    alongside installed external baselines (`samtools`, `bcftools`, `seqkit`,
    `gzip`, `pigz`, `wc`).
  - Verifies exact Moonwater `1T == auto` stdout SHA-256 parity on read-only tools.
  - Measures OS-accurate child peak RSS via clean `python3 -I -S` spawner +
    `os.wait4(ru_maxrss)` (bytes on macOS, KiB on Linux).
"""

from __future__ import annotations

import argparse
import datetime
import gzip
import hashlib
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]

_SPAWNER_SCRIPT = r"""
import hashlib, json, os, sys, time
is_darwin = (sys.platform == "darwin")
for line in sys.stdin:
    req = json.loads(line)
    cmd = req["cmd"]
    capture_hash = req.get("captureHash", False)
    in_fd = os.open(os.devnull, os.O_RDONLY)
    devnull_fd = os.open(os.devnull, os.O_WRONLY)
    out_r = out_w = -1
    if capture_hash:
        out_r, out_w = os.pipe()
    err_r, err_w = os.pipe()
    fa = [
        (os.POSIX_SPAWN_DUP2, in_fd, 0),
        (os.POSIX_SPAWN_DUP2, out_w if capture_hash else devnull_fd, 1),
        (os.POSIX_SPAWN_DUP2, err_w, 2),
    ]
    t0 = time.perf_counter_ns()
    pid = os.posix_spawn(cmd[0], cmd, os.environ, file_actions=fa)
    os.close(in_fd)
    os.close(devnull_fd)
    if capture_hash:
        os.close(out_w)
    os.close(err_w)
    out_sha = None
    out_preview = None
    if capture_hash:
        h = hashlib.sha256()
        preview = bytearray()
        while True:
            chunk = os.read(out_r, 65536)
            if not chunk:
                break
            h.update(chunk)
            if len(preview) < 4096:
                preview.extend(chunk[: 4096 - len(preview)])
        os.close(out_r)
        out_sha = h.hexdigest()
        out_preview = preview.decode("utf-8", errors="replace")
    err_chunks = []
    while True:
        chunk = os.read(err_r, 65536)
        if not chunk:
            break
        err_chunks.append(chunk)
    os.close(err_r)
    _, status, ru = os.wait4(pid, 0)
    elapsed_ms = (time.perf_counter_ns() - t0) / 1_000_000.0
    rc = os.waitstatus_to_exitcode(status)
    rss = ru.ru_maxrss if is_darwin else ru.ru_maxrss * 1024
    sys.stdout.write(json.dumps({
        "rc": rc,
        "elapsedMs": elapsed_ms,
        "maxRssBytes": rss,
        "stdoutSha256": out_sha,
        "stdoutPreview": out_preview,
        "stderr": b"".join(err_chunks).decode("utf-8", errors="replace") if rc != 0 else "",
    }) + "\n")
    sys.stdout.flush()
"""


class CleanSpawner:
    def __init__(self) -> None:
        self._proc: subprocess.Popen[str] | None = None

    def __enter__(self) -> "CleanSpawner":
        self._proc = subprocess.Popen(
            [sys.executable, "-I", "-S", "-u", "-c", _SPAWNER_SCRIPT],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        return self

    def __exit__(self, *_exc: object) -> None:
        if self._proc is not None:
            if self._proc.stdin is not None:
                self._proc.stdin.close()
            self._proc.wait(timeout=5)
            self._proc = None

    def run(self, cmd: list[str], capture_hash: bool) -> dict[str, Any]:
        assert self._proc is not None and self._proc.stdin and self._proc.stdout
        self._proc.stdin.write(
            json.dumps(
                {
                    "cmd": [shutil.which(cmd[0]) or cmd[0], *cmd[1:]],
                    "captureHash": capture_hash,
                }
            )
            + "\n"
        )
        self._proc.stdin.flush()
        return json.loads(self._proc.stdout.readline())


def detect_format(path: Path) -> str:
    """Detect format via magic bytes (gzip/BGZF header + inner magic) and extension."""
    with open(path, "rb") as fh:
        head = fh.read(16)
    is_gz = len(head) >= 2 and head[0] == 0x1F and head[1] == 0x8B
    if is_gz:
        try:
            with gzip.open(path, "rb") as gz:
                inner = gz.read(64)
        except OSError:
            inner = b""
        if inner.startswith(b"BAM\x01"):
            return "bam"
        if inner.startswith(b"BCF\x02"):
            return "bcf"
        if inner.startswith(b"##fileformat=VCF") or inner.startswith(b"#CHROM\t"):
            return "vcf.gz"
        if inner.startswith(b"@"):
            return "fastq.gz"
        if inner.startswith(b">"):
            return "fasta.gz"
    else:
        if head.startswith(b"##fileformat=VCF") or head.startswith(b"#CHROM\t"):
            return "vcf"
        if head.startswith(b"@"):
            return "fastq"
        if head.startswith(b">"):
            return "fasta"

    name = path.name.lower()
    for ext, fmt in [
        (".bam", "bam"),
        (".bcf", "bcf"),
        (".fastq.gz", "fastq.gz"),
        (".fq.gz", "fastq.gz"),
        (".fasta.gz", "fasta.gz"),
        (".fa.gz", "fasta.gz"),
        (".vcf.gz", "vcf.gz"),
        (".fastq", "fastq"),
        (".fq", "fastq"),
        (".fasta", "fasta"),
        (".fa", "fasta"),
        (".vcf", "vcf"),
    ]:
        if name.endswith(ext):
            return fmt
    raise SystemExit(f"Could not detect format for {path}; pass --format explicitly.")


def probe_version(cmd: list[str]) -> str:
    try:
        p = subprocess.run(cmd, capture_output=True, check=False)
        text = (p.stdout + p.stderr).decode("utf-8", errors="replace")
        lines = text.splitlines()
        return lines[0].strip() if lines else "unknown"
    except FileNotFoundError:
        return "absent"


def gather_provenance() -> dict[str, Any]:
    cpu_model = "unknown"
    ram_gib = 0.0
    if sys.platform == "darwin":
        cpu_model = probe_version(["sysctl", "-n", "machdep.cpu.brand_string"])
        try:
            ram_gib = round(int(probe_version(["sysctl", "-n", "hw.memsize"])) / (1024**3), 1)
        except ValueError:
            pass
    else:
        if Path("/proc/cpuinfo").is_file():
            for ln in Path("/proc/cpuinfo").read_text(errors="replace").splitlines():
                if ln.startswith("model name"):
                    cpu_model = ln.split(":", 1)[1].strip()
                    break
        if Path("/proc/meminfo").is_file():
            for ln in Path("/proc/meminfo").read_text(errors="replace").splitlines():
                if ln.startswith("MemTotal:"):
                    ram_gib = round(int(ln.split()[1]) / (1024 * 1024), 1)
                    break
    git_commit = subprocess.run(
        ["git", "rev-parse", "--short=12", "HEAD"], cwd=REPO_ROOT, capture_output=True, text=True, check=False
    ).stdout.strip()
    dirty = subprocess.run(["git", "status", "--porcelain"], cwd=REPO_ROOT, capture_output=True, text=True, check=False).stdout.strip()
    return {
        "recordedAt": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "gitCommit": f"{git_commit}-dirty" if dirty else git_commit,
        "os": f"{platform.system()} {platform.release()} ({platform.machine()})",
        "cpuModel": cpu_model,
        "logicalCpus": os.cpu_count() or 1,
        "ramGiB": ram_gib,
        "rustc": probe_version(["rustc", "--version"]),
        "samtools": probe_version(["samtools", "--version"]),
        "bcftools": probe_version(["bcftools", "--version"]),
        "seqkit": probe_version(["seqkit", "version"]),
        "gzip": probe_version(["gzip", "--version"]),
        "pigz": probe_version(["pigz", "--version"]),
    }


def measure(
    spawner: CleanSpawner,
    cmd: list[str],
    *,
    input_bytes: int,
    warmup: int,
    reps: int,
    capture_hash: bool = False,
) -> dict[str, Any]:
    samples_s: list[float] = []
    rss_bytes: list[int] = []
    sha: str | None = None
    preview: str | None = None
    for r in range(warmup + reps):
        resp = spawner.run(cmd, capture_hash and r == 0)
        if resp["rc"] != 0:
            raise RuntimeError(f"Command failed rc={resp['rc']}: {' '.join(cmd)}\nstderr={resp['stderr']}")
        if r == 0 and capture_hash:
            sha = resp["stdoutSha256"]
            preview = resp["stdoutPreview"]
        if r >= warmup:
            samples_s.append(round(float(resp["elapsedMs"]) / 1000.0, 3))
            rss_bytes.append(int(resp["maxRssBytes"]))
    med_s = statistics.median(samples_s)
    throughput = (input_bytes / (1024 * 1024)) / med_s if med_s > 0 else 0.0
    return {
        "samplesSec": samples_s,
        "medianSec": round(med_s, 3),
        "throughputMBs": round(throughput, 2),
        "medianPeakRssBytes": int(statistics.median(rss_bytes)),
        "stdoutSha256": sha,
        "stdoutPreview": preview,
    }


def render_markdown(report: dict[str, Any]) -> str:
    prov = report["provenance"]
    inp = report["input"]
    lines = [
        f"# Moonwater `v1.7.0` Real-Data Large-File Benchmark (`{report['label']}`)",
        "",
        "Tracking issue: [gmAnthony/Moonwater#134](https://github.com/gmAnthony/Moonwater/issues/134)",
        "",
        f"- **Dataset label:** `{report['label']}` (format `{inp['format']}`, `{inp['bytes'] / (1024**3):.2f} GiB` / `{inp['bytes']:,} B`, file `{inp['basename']}`)",
        f"- **Recorded at:** `{prov['recordedAt']}` (git `{prov['gitCommit']}`)",
        f"- **Machine:** {prov['cpuModel']} ({prov['logicalCpus']} logical CPUs, {prov['ramGiB']} GiB RAM), {prov['os']}",
        f"- **Toolchain:** `{prov['rustc']}`",
        f"- **External refs:** `samtools`: `{prov['samtools']}`; `bcftools`: `{prov['bcftools']}`; `seqkit`: `{prov['seqkit']}`; `gzip`: `{prov['gzip']}`; `pigz`: `{prov['pigz']}`",
        f"- **Runs:** warmup={report['warmup']}, reps={report['reps']}",
        "",
        "> **Privacy & honesty note (Constitution Articles 3 & 9):** Only the basename, byte size, detected format, and aggregate timing/RSS metrics are recorded here; no raw reads or private file paths are emitted. Execution ceilings (`--max-decompressed-bytes`, `--max-output-bytes`, `--max-records`) were raised proportionally to input size and do not alter scientific results.",
        "",
        "| Benchmark | Tool / Ref | Median (s) | Throughput (MiB/s) | Peak RSS (MiB) | Notes / Parity |",
        "| --- | --- | ---: | ---: | ---: | --- |",
    ]
    for r in report["rows"]:
        lines.append(
            f"| {r['label']} | `{r['actor']}` | {r['medianSec']:.2f} | {r['throughputMBs']:.1f} | {r['medianPeakRssBytes'] / (1024*1024):.1f} | {r.get('note', '')} |"
        )
    lines.append("")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--input", required=True, help="Path to local large bioinformatics file")
    ap.add_argument("--format", choices=("auto", "bam", "bcf", "fastq", "fastq.gz", "fasta", "fasta.gz", "vcf", "vcf.gz"), default="auto")
    ap.add_argument("--label", default="", help="Human-readable dataset label (defaults to filename)")
    ap.add_argument("--native-dir", default="target/release")
    ap.add_argument("--warmup", type=int, default=0, help="Warmup runs (default 0 for multi-GB files)")
    ap.add_argument("--reps", type=int, default=1, help="Timed runs (default 1 for multi-GB files)")
    ap.add_argument("--skip-write", action="store_true", help="Skip BAM/BCF write-path benchmarks (read-only only)")
    ap.add_argument("--skip-receipt", action="store_true", help="Skip `--receipt` SHA-256 provenance timing")
    ap.add_argument("--out-json", required=True)
    ap.add_argument("--out-md", required=True)
    args = ap.parse_args(argv)

    in_path = Path(args.input).expanduser().resolve()
    if not in_path.is_file():
        raise SystemExit(f"Input file not found: {in_path}")
    in_bytes = in_path.stat().st_size
    fmt = detect_format(in_path) if args.format == "auto" else args.format
    label = args.label or in_path.name
    native_dir = Path(args.native_dir)
    cli_bin = native_dir / "moonwater"
    avail_cpus = max(1, os.cpu_count() or 1)
    hts_extra = max(0, avail_cpus - 1)

    # Generous execution limits for multi-GB files (never alter scientific results)
    max_decomp = str(max(4 * 1024**3, in_bytes * 16))
    max_records = "2000000000"

    prov = gather_provenance()
    rows: list[dict[str, Any]] = []

    print(
        f"[byo] Input: {in_path.name} ({in_bytes / (1024**3):.2f} GiB), format={fmt}, cpus={avail_cpus}, warmup={args.warmup}, reps={args.reps}",
        flush=True,
    )

    with CleanSpawner() as spawner, tempfile.TemporaryDirectory(prefix="mw-byo-") as td:
        receipt_p = Path(td) / "receipt.json"

        def run_row(row_label: str, actor: str, cmd: list[str], *, capture_hash: bool = False, note: str = "") -> dict[str, Any]:
            print(f"[byo] Running: {row_label}...", flush=True)
            m = measure(spawner, cmd, input_bytes=in_bytes, warmup=args.warmup, reps=args.reps, capture_hash=capture_hash)
            row = {"label": row_label, "actor": actor, "note": note, **m}
            rows.append(row)
            print(f"[byo]   -> {m['medianSec']:.2f}s ({m['throughputMBs']:.1f} MiB/s, RSS {m['medianPeakRssBytes']/(1024*1024):.1f} MiB)", flush=True)
            return row

        if fmt == "bam":
            r1 = run_row(
                "bam-stats (1T)",
                "moonwater-bam-stats",
                [str(native_dir / "moonwater-bam-stats"), "--threads", "1", "--max-decompressed-bytes", max_decomp, str(in_path)],
                capture_hash=True,
            )
            ra = run_row(
                f"bam-stats (auto/{avail_cpus}T)",
                "moonwater-bam-stats",
                [str(native_dir / "moonwater-bam-stats"), "--threads", "auto", "--max-decompressed-bytes", max_decomp, str(in_path)],
                capture_hash=True,
            )
            parity = r1["stdoutSha256"] == ra["stdoutSha256"]
            ra["note"] = f"1T==auto SHA-256: `{parity}` (`{(ra['stdoutSha256'] or '')[:12]}`)"
            if not args.skip_receipt and cli_bin.is_file():
                run_row(
                    f"bam-stats (auto/{avail_cpus}T + `--receipt`)",
                    "moonwater bam-stats",
                    [str(cli_bin), "bam-stats", "--threads", "auto", "--max-decompressed-bytes", max_decomp, "--receipt", str(receipt_p), str(in_path)],
                    note="includes full-file SHA-256",
                )
            if shutil.which("samtools"):
                run_row("samtools view -c (1T, scan floor)", prov["samtools"], ["samtools", "view", "-c", str(in_path)])
                if hts_extra > 0:
                    run_row(f"samtools view -c ({avail_cpus}T, scan floor)", prov["samtools"], ["samtools", "view", "-c", "-@", str(hts_extra), str(in_path)])
                run_row("samtools flagstat (1T)", prov["samtools"], ["samtools", "flagstat", str(in_path)])
                if hts_extra > 0:
                    run_row(f"samtools flagstat ({avail_cpus}T)", prov["samtools"], ["samtools", "flagstat", "-@", str(hts_extra), str(in_path)])
            if not args.skip_write:
                run_row(
                    f"bam-filter (auto/{avail_cpus}T, L6 default, MAPQ>=20)",
                    "moonwater-bam-filter",
                    [str(native_dir / "moonwater-bam-filter"), "--threads", "auto", "--max-decompressed-bytes", max_decomp, "--min-mapq", "20", "--exclude-flags", "2308", str(in_path)],
                )
                run_row(
                    f"bam-filter (auto/{avail_cpus}T, L1 fast, MAPQ>=20)",
                    "moonwater-bam-filter",
                    [str(native_dir / "moonwater-bam-filter"), "--threads", "auto", "--max-decompressed-bytes", max_decomp, "--compression-level", "1", "--min-mapq", "20", "--exclude-flags", "2308", str(in_path)],
                    note="--compression-level 1",
                )
                if shutil.which("samtools") and hts_extra > 0:
                    run_row(
                        f"samtools view -b ({avail_cpus}T, L6 default, MAPQ>=20)",
                        prov["samtools"],
                        ["samtools", "view", "-b", "-@", str(hts_extra), "-q", "20", "-F", "2308", str(in_path)],
                    )

        elif fmt in ("fastq", "fasta"):
            r1 = run_row(
                f"seq-stats {fmt.upper()} (1T)",
                "moonwater-seq-stats",
                [str(native_dir / "moonwater-seq-stats"), "--format", fmt, "--max-records", max_records, "--threads", "1", str(in_path)],
                capture_hash=True,
            )
            ra = run_row(
                f"seq-stats {fmt.upper()} (auto/{avail_cpus}T)",
                "moonwater-seq-stats",
                [str(native_dir / "moonwater-seq-stats"), "--format", fmt, "--max-records", max_records, "--threads", "auto", str(in_path)],
                capture_hash=True,
            )
            ra["note"] = f"1T==auto SHA-256: `{r1['stdoutSha256'] == ra['stdoutSha256']}` (`{(ra['stdoutSha256'] or '')[:12]}`)"
            if fmt == "fastq":
                run_row(
                    f"seq-qual FASTQ (auto/{avail_cpus}T, phred33)",
                    "moonwater-seq-qual",
                    [str(native_dir / "moonwater-seq-qual"), "--encoding", "phred33", "--threads", "auto", str(in_path)],
                )
                run_row(
                    f"seq-filter FASTQ (auto/{avail_cpus}T, len>=120, N<=2)",
                    "moonwater-seq-filter",
                    [str(native_dir / "moonwater-seq-filter"), "--format", "fastq", "--min-length", "120", "--max-n-bases", "2", "--threads", "auto", str(in_path)],
                )
            if not args.skip_receipt and cli_bin.is_file():
                run_row(
                    f"seq-stats {fmt.upper()} (auto/{avail_cpus}T + `--receipt`)",
                    "moonwater seq-stats",
                    [str(cli_bin), "seq-stats", "--format", fmt, "--max-records", max_records, "--threads", "auto", "--receipt", str(receipt_p), str(in_path)],
                    note="includes full-file SHA-256",
                )
            if shutil.which("seqkit"):
                run_row(f"seqkit stats ({avail_cpus}T)", prov["seqkit"], ["seqkit", "stats", "-j", str(avail_cpus), str(in_path)])
            if shutil.which("wc"):
                run_row("wc -l (1T, line-count scan floor)", "wc -l", ["wc", "-l", str(in_path)])

        elif fmt in ("fastq.gz", "fasta.gz"):
            inner_fmt = "fastq" if fmt == "fastq.gz" else "fasta"
            run_row(
                "gzip-decompress (1T, pure-Rust miniz_oxide)",
                "moonwater-gzip-decompress",
                [str(native_dir / "moonwater-gzip-decompress"), "--max-output-bytes", max_decomp, str(in_path)],
            )
            if shutil.which("gzip"):
                run_row("gzip -dc (1T, C zlib baseline)", prov["gzip"], ["gzip", "-dc", str(in_path)])
            if shutil.which("pigz"):
                run_row("pigz -dc (C parallel inflate baseline)", prov["pigz"], ["pigz", "-dc", str(in_path)])
            if cli_bin.is_file():
                run_row(
                    f"seq-stats {fmt} (auto/{avail_cpus}T, `--decompress gzip`)",
                    "moonwater seq-stats",
                    [str(cli_bin), "seq-stats", "--format", inner_fmt, "--decompress", "gzip", "--max-output-bytes", max_decomp, "--max-records", max_records, "--threads", "auto", str(in_path)],
                    capture_hash=True,
                )
                if not args.skip_receipt:
                    run_row(
                        f"seq-stats {fmt} (auto/{avail_cpus}T, `--decompress gzip --receipt`)",
                        "moonwater seq-stats",
                        [str(cli_bin), "seq-stats", "--format", inner_fmt, "--decompress", "gzip", "--max-output-bytes", max_decomp, "--max-records", max_records, "--threads", "auto", "--receipt", str(receipt_p), str(in_path)],
                        note="includes full-file SHA-256",
                    )
            if shutil.which("seqkit"):
                run_row(f"seqkit stats {fmt} ({avail_cpus}T)", prov["seqkit"], ["seqkit", "stats", "-j", str(avail_cpus), str(in_path)])

        elif fmt in ("vcf", "vcf.gz"):
            is_gz = fmt == "vcf.gz"
            if is_gz:
                if cli_bin.is_file():
                    run_row(
                        f"vcf-stats {fmt} (auto/{avail_cpus}T, `--decompress gzip`)",
                        "moonwater vcf-stats",
                        [str(cli_bin), "vcf-stats", "--decompress", "gzip", "--max-output-bytes", max_decomp, "--max-records", max_records, "--threads", "auto", str(in_path)],
                    )
            else:
                r1 = run_row(
                    "vcf-stats (1T)",
                    "moonwater-vcf-stats",
                    [str(native_dir / "moonwater-vcf-stats"), "--max-records", max_records, "--threads", "1", str(in_path)],
                    capture_hash=True,
                )
                ra = run_row(
                    f"vcf-stats (auto/{avail_cpus}T)",
                    "moonwater-vcf-stats",
                    [str(native_dir / "moonwater-vcf-stats"), "--max-records", max_records, "--threads", "auto", str(in_path)],
                    capture_hash=True,
                )
                ra["note"] = f"1T==auto SHA-256: `{r1['stdoutSha256'] == ra['stdoutSha256']}`"
                if not args.skip_write:
                    run_row(
                        f"vcf-to-bcf (auto/{avail_cpus}T, L6 default)",
                        "moonwater-vcf-to-bcf",
                        [str(native_dir / "moonwater-vcf-to-bcf"), "--max-records", max_records, "--threads", "auto", "--in", str(in_path)],
                    )
                    run_row(
                        f"vcf-to-bcf (auto/{avail_cpus}T, L3 fast)",
                        "moonwater-vcf-to-bcf",
                        [str(native_dir / "moonwater-vcf-to-bcf"), "--max-records", max_records, "--compression-level", "3", "--threads", "auto", "--in", str(in_path)],
                        note="--compression-level 3",
                    )
            if shutil.which("bcftools"):
                run_row("bcftools stats (1T)", prov["bcftools"], ["bcftools", "stats", str(in_path)])
                if hts_extra > 0:
                    run_row(f"bcftools stats ({avail_cpus}T)", prov["bcftools"], ["bcftools", "stats", "--threads", str(hts_extra), str(in_path)])

        elif fmt == "bcf":
            run_row(
                "bcf-to-vcf (1T)",
                "moonwater-bcf-to-vcf",
                [str(native_dir / "moonwater-bcf-to-vcf"), "--max-decompressed-bytes", max_decomp, "--threads", "1", "--in", str(in_path)],
            )
            run_row(
                f"bcf-to-vcf (auto/{avail_cpus}T)",
                "moonwater-bcf-to-vcf",
                [str(native_dir / "moonwater-bcf-to-vcf"), "--max-decompressed-bytes", max_decomp, "--threads", "auto", "--in", str(in_path)],
            )
            if shutil.which("bcftools"):
                run_row("bcftools view -O v (1T)", prov["bcftools"], ["bcftools", "view", "-O", "v", str(in_path)])
                if hts_extra > 0:
                    run_row(f"bcftools view -O v ({avail_cpus}T)", prov["bcftools"], ["bcftools", "view", "-O", "v", "--threads", str(hts_extra), str(in_path)])

    report = {
        "schemaVersion": "1",
        "suite": "v1.7.0-byo-large",
        "label": label,
        "warmup": args.warmup,
        "reps": args.reps,
        "input": {"basename": in_path.name, "bytes": in_bytes, "format": fmt},
        "provenance": prov,
        "rows": rows,
    }
    Path(args.out_json).parent.mkdir(parents=True, exist_ok=True)
    Path(args.out_json).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    Path(args.out_md).write_text(render_markdown(report), encoding="utf-8")
    print(f"[byo] Wrote {args.out_json} and {args.out_md}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
