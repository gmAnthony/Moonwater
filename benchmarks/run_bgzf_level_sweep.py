#!/usr/bin/env python3
"""Issue #139 BGZF compression-level size-vs-speed sweep (>= 100 MB BAM & VCF).

Pure Python 3.10+ stdlib only. Measures Moonwater (`bam-filter`, `bam-redact`,
`vcf-to-bcf`) across BGZF DEFLATE levels 0, 1, 2, 3, 4, 6 at both `--threads 1`
and `--threads auto` alongside live `samtools` and `bcftools` (when installed).

Verifies:
  1. Bit-for-bit identical decompressed payload SHA-256 across all compression
     levels and thread counts for every Moonwater tool.
  2. Exact compressed file size (bytes & MiB), ratio vs level 6, wall-clock
     median/IQR, input throughput (MB/s), speedup vs level 6, and peak RSS.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime
import gzip
import hashlib
import json
import os
import platform
import random
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
BGZF_EOF_BLOCK = bytes.fromhex(
    "1f8b08040000000000ff0600424302001b0003000000000000000000"
)
CIGAR_M = 0


def _ru_maxrss_bytes(ru_maxrss: int) -> int:
    # macOS reports ru_maxrss in bytes; Linux reports KiB.
    return ru_maxrss if sys.platform == "darwin" else ru_maxrss * 1024


def _bgzf_block(payload: bytes) -> bytes:
    comp = zlib.compressobj(level=6, method=zlib.DEFLATED, wbits=-15)
    body = comp.compress(payload) + comp.flush()
    bsize = 18 + len(body) + 8 - 1
    header = struct.pack(
        "<BBBBIBBHBBHH", 0x1F, 0x8B, 0x08, 0x04, 0, 0, 255, 6, 66, 67, 2, bsize
    )
    crc = zlib.crc32(payload) & 0xFFFFFFFF
    return header + body + struct.pack("<II", crc, len(payload))


def _encode_seq_150(seq: str) -> bytes:
    lut = {"A": 1, "C": 2, "G": 4, "T": 8, "N": 15}
    out = bytearray(75)
    for j in range(75):
        out[j] = (lut[seq[2 * j]] << 4) | lut[seq[2 * j + 1]]
    return bytes(out)


def build_realistic_bam(seed: int, n_reads: int, out_path: Path) -> dict[str, Any]:
    """Build a deterministic realistic >=100 MB BGZF BAM (150 bp reads, varied Phred)."""
    rng = random.Random(seed)
    chroms = [
        ("chr1", 248_956_422),
        ("chr2", 242_193_529),
        ("chr3", 198_295_559),
        ("chr4", 190_214_555),
    ]
    hdr = "@HD\tVN:1.6\tSO:coordinate\n" + "".join(
        f"@SQ\tSN:{c}\tLN:{l}\n" for c, l in chroms
    )
    hdr_b = hdr.encode("ascii")

    # Pre-build a pool of 4,096 realistic 150 bp encoded sequences and Phred quality arrays
    # so 800k reads have realistic entropy (~135 B/read compressed -> ~108 MB BAM) and generate in ~2s.
    bases = "ACGT"
    pool_size = 4096
    seq_pool: list[bytes] = []
    qual_pool: list[bytes] = []
    for _ in range(pool_size):
        s = "".join(bases[rng.getrandbits(2)] for _ in range(150))
        seq_pool.append(_encode_seq_150(s))
        # Realistic Illumina-like Phred 15..40 profile with slight 3' decay
        q = bytes(
            max(2, min(41, int(rng.gauss(34 - (pos * 6) // 150, 5))))
            for pos in range(150)
        )
        qual_pool.append(q)

    cigar = struct.pack("<I", (150 << 4) | CIGAR_M)
    umi_pool = [
        b"RXZ"
        + f"{''.join(bases[rng.getrandbits(2)] for _ in range(6))}-{''.join(bases[rng.getrandbits(2)] for _ in range(6))}\x00".encode(
            "ascii"
        )
        for _ in range(pool_size)
    ]

    raw_chunks: list[bytes] = []
    cur = bytearray(b"BAM\x01")
    cur.extend(struct.pack("<I", len(hdr_b)))
    cur.extend(hdr_b)
    cur.extend(struct.pack("<I", len(chroms)))
    for c, l in chroms:
        cb = c.encode("ascii") + b"\x00"
        cur.extend(struct.pack("<I", len(cb)))
        cur.extend(cb)
        cur.extend(struct.pack("<I", l))

    pack_fixed = struct.Struct("<iiBBHHHIiii").pack
    pack_u32 = struct.Struct("<I").pack
    mask = pool_size - 1

    for i in range(n_reads):
        rid = i & 3
        pos = (i * 150) % 180_000_000
        mapq = 60 if (i % 5 != 0) else 10
        flag = 0 if (i & 1 == 0) else 16
        qname = f"read_{i:07d}\x00".encode("ascii")
        seq_b = seq_pool[(i * 7 + (i >> 5)) & mask]
        qual_b = qual_pool[(i * 13 + (i >> 3)) & mask]
        aux = umi_pool[(i * 3) & mask]
        fixed = pack_fixed(rid, pos, len(qname), mapq, 4681, 1, flag, 150, -1, -1, 0)
        rec_len = 32 + len(qname) + 4 + 75 + 150 + len(aux)
        cur.extend(pack_u32(rec_len))
        cur.extend(fixed)
        cur.extend(qname)
        cur.extend(cigar)
        cur.extend(seq_b)
        cur.extend(qual_b)
        cur.extend(aux)
        if len(cur) >= 65280:
            while len(cur) >= 65280:
                raw_chunks.append(bytes(cur[:65280]))
                del cur[:65280]
    if cur:
        raw_chunks.append(bytes(cur))

    # Parallel zlib compression (zlib releases the GIL)
    workers = max(1, min(os.cpu_count() or 1, 8))
    h = hashlib.sha256()
    total_bytes = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as ex, open(
        out_path, "wb"
    ) as fh:
        for blk in ex.map(_bgzf_block, raw_chunks, chunksize=16):
            fh.write(blk)
            h.update(blk)
            total_bytes += len(blk)
        fh.write(BGZF_EOF_BLOCK)
        h.update(BGZF_EOF_BLOCK)
        total_bytes += len(BGZF_EOF_BLOCK)

    return {
        "path": str(out_path),
        "bytes": total_bytes,
        "reads": n_reads,
        "bgzfBlocks": len(raw_chunks),
        "sha256": h.hexdigest(),
    }


def build_large_vcf(seed: int, n_vars: int, out_path: Path) -> dict[str, Any]:
    """Build a deterministic >=100 MB 4-sample VCFv4.2 file."""
    rng = random.Random(seed)
    header = "\n".join(
        [
            "##fileformat=VCFv4.2",
            "##contig=<ID=chr1,length=248956422>",
            "##contig=<ID=chr2,length=242193529>",
            '##INFO=<ID=DP,Number=1,Type=Integer,Description="Depth">',
            '##INFO=<ID=AF,Number=A,Type=Float,Description="Allele Frequency">',
            '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">',
            '##FORMAT=<ID=DP,Number=1,Type=Integer,Description="Read Depth">',
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\tS3\tS4",
        ]
    ) + "\n"
    gts = ("0/0", "0/1", "1/1", "./.")
    bases = ("A", "C", "G", "T")
    # Pre-build 1024 sample suffixes for speed while keeping realistic variation
    suffix_pool = []
    for k in range(1024):
        dp = 20 + (k % 80)
        af = f"{(k % 99 + 1) / 100.0:.2f}"
        qual = 30 + (k % 60)
        samples = "\t".join(
            f"{gts[(k + s + rng.randint(0, 1)) & 3]}:{dp + s}" for s in range(4)
        )
        suffix_pool.append(f"{qual}\tPASS\tDP={dp};AF={af}\tGT:DP\t{samples}\n")

    h = hashlib.sha256()
    total_bytes = 0
    with open(out_path, "wb") as fh:
        hb = header.encode("ascii")
        fh.write(hb)
        h.update(hb)
        total_bytes += len(hb)

        batch: list[str] = []
        for i in range(n_vars):
            chrom = "chr1" if (i & 1 == 0) else "chr2"
            pos = (i >> 1) * 10 + 1
            ref = bases[i & 3]
            alt = bases[(i + 1) & 3]
            batch.append(
                f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t{suffix_pool[(i * 7 + (i >> 4)) & 1023]}"
            )
            if len(batch) >= 16384:
                chunk = "".join(batch).encode("ascii")
                fh.write(chunk)
                h.update(chunk)
                total_bytes += len(chunk)
                batch.clear()
        if batch:
            chunk = "".join(batch).encode("ascii")
            fh.write(chunk)
            h.update(chunk)
            total_bytes += len(chunk)

    return {
        "path": str(out_path),
        "bytes": total_bytes,
        "records": n_vars,
        "sha256": h.hexdigest(),
    }


def _decompress_bgzf_sha256(path: Path) -> tuple[str, int]:
    """Stream-decompress a BGZF/gzip file and return (sha256_hex, raw_bytes)."""
    h = hashlib.sha256()
    total = 0
    if shutil.which("gzip"):
        proc = subprocess.Popen(
            ["gzip", "-dc", str(path)],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        assert proc.stdout is not None and proc.stderr is not None
        while True:
            buf = proc.stdout.read(262144)
            if not buf:
                break
            h.update(buf)
            total += len(buf)
        err = proc.stderr.read()
        rc = proc.wait()
        if rc != 0:
            raise RuntimeError(f"gzip -dc failed rc={rc}: {err.decode(errors='replace')}")
        return h.hexdigest(), total
    with gzip.open(path, "rb") as gz:
        while True:
            buf = gz.read(262144)
            if not buf:
                break
            h.update(buf)
            total += len(buf)
    return h.hexdigest(), total


def _file_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        while True:
            buf = fh.read(262144)
            if not buf:
                break
            h.update(buf)
    return h.hexdigest()


_SPAWNER_SCRIPT = r"""
import json, os, sys, time
is_darwin = (sys.platform == "darwin")
for line in sys.stdin:
    req = json.loads(line)
    cmd = req["cmd"]
    out_path = req.get("stdoutPath")
    in_fd = os.open(os.devnull, os.O_RDONLY)
    if out_path:
        out_fd = os.open(out_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o644)
    else:
        out_fd = os.open(os.devnull, os.O_WRONLY)
    err_r, err_w = os.pipe()
    fa = [
        (os.POSIX_SPAWN_DUP2, in_fd, 0),
        (os.POSIX_SPAWN_DUP2, out_fd, 1),
        (os.POSIX_SPAWN_DUP2, err_w, 2),
    ]
    t0 = time.perf_counter_ns()
    pid = os.posix_spawn(cmd[0], cmd, os.environ, file_actions=fa)
    os.close(in_fd)
    os.close(out_fd)
    os.close(err_w)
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

    def run(self, cmd: list[str], stdout_path: Path | None) -> dict[str, Any]:
        assert self._proc is not None and self._proc.stdin and self._proc.stdout
        self._proc.stdin.write(
            json.dumps(
                {
                    "cmd": [shutil.which(cmd[0]) or cmd[0], *cmd[1:]],
                    "stdoutPath": str(stdout_path) if stdout_path else None,
                }
            )
            + "\n"
        )
        self._proc.stdin.flush()
        return json.loads(self._proc.stdout.readline())


def measure_write_cmd(
    spawner: CleanSpawner,
    cmd: list[str],
    *,
    input_bytes: int,
    capture_path: Path,
    warmup: int,
    reps: int,
) -> dict[str, Any]:
    samples_ms: list[float] = []
    rss_bytes: list[int] = []
    out_bytes = 0
    compressed_sha = ""
    raw_sha = ""
    raw_bytes = 0

    for r in range(warmup + reps):
        # Capture actual file on iteration 0 to verify size & uncompressed SHA-256;
        # send timed iterations to /dev/null so disk flush jitter doesn't distort DEFLATE CPU cost.
        target = capture_path if r == 0 else None
        resp = spawner.run(cmd, target)
        if resp["rc"] != 0:
            raise RuntimeError(
                f"Command failed rc={resp['rc']}: {' '.join(cmd)}\nstderr={resp['stderr']}"
            )
        if r == 0:
            out_bytes = capture_path.stat().st_size
            compressed_sha = _file_sha256(capture_path)
            raw_sha, raw_bytes = _decompress_bgzf_sha256(capture_path)
            capture_path.unlink(missing_ok=True)
        if r >= warmup:
            samples_ms.append(round(float(resp["elapsedMs"]), 2))
            rss_bytes.append(int(resp["maxRssBytes"]))

    med_ms = statistics.median(samples_ms)
    s_sorted = sorted(samples_ms)
    q1 = s_sorted[len(s_sorted) // 4]
    q3 = s_sorted[(len(s_sorted) * 3) // 4]
    throughput = (input_bytes / (1024 * 1024)) / (med_ms / 1000.0) if med_ms > 0 else 0.0
    return {
        "samplesMs": samples_ms,
        "medianMs": round(med_ms, 2),
        "iqrMs": round(q3 - q1, 2),
        "throughputMBs": round(throughput, 2),
        "medianPeakRssBytes": int(statistics.median(rss_bytes)),
        "outputBytes": out_bytes,
        "rawPayloadBytes": raw_bytes,
        "compressedSha256": compressed_sha,
        "rawPayloadSha256": raw_sha,
    }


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
            mem = int(probe_version(["sysctl", "-n", "hw.memsize"]))
            ram_gib = round(mem / (1024**3), 1)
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
        ["git", "rev-parse", "--short=12", "HEAD"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=False,
    ).stdout.strip()
    dirty = subprocess.run(
        ["git", "status", "--porcelain"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=False,
    ).stdout.strip()
    return {
        "recordedAt": datetime.datetime.now(datetime.timezone.utc).strftime(
            "%Y-%m-%dT%H:%M:%SZ"
        ),
        "gitCommit": f"{git_commit}-dirty" if dirty else git_commit,
        "os": f"{platform.system()} {platform.release()} ({platform.machine()})",
        "cpuModel": cpu_model,
        "logicalCpus": os.cpu_count() or 1,
        "ramGiB": ram_gib,
        "rustc": probe_version(["rustc", "--version"]),
        "samtools": probe_version(["samtools", "--version"]),
        "bcftools": probe_version(["bcftools", "--version"]),
    }


def render_markdown(report: dict[str, Any]) -> str:
    prov = report["provenance"]
    bam_c = report["corpora"]["bam"]
    vcf_c = report["corpora"]["vcf"]
    lines = [
        "# Moonwater `v1.7.0` BGZF Compression-Level Sweep (Issue #139 Evidence)",
        "",
        "Tracking issue: [gmAnthony/Moonwater#139](https://github.com/gmAnthony/Moonwater/issues/139)",
        "",
        f"- **Recorded at:** `{prov['recordedAt']}` (git `{prov['gitCommit']}`)",
        f"- **Machine:** {prov['cpuModel']} ({prov['logicalCpus']} logical CPUs, {prov['ramGiB']} GiB RAM), {prov['os']}",
        f"- **Toolchain:** `{prov['rustc']}` (`opt-level=3, lto=true, codegen-units=1`)",
        f"- **External refs:** `{prov['samtools']}`; `{prov['bcftools']}`",
        f"- **Settings:** seed `{report['seed']}`, warmup={report['warmup']}, reps={report['reps']}, levels=`{report['levels']}`",
        f"- **BAM corpus:** `{bam_c['reads']:,}` realistic 150 bp reads (varying Phred Q15–40), `{bam_c['bytes'] / (1024*1024):.2f} MiB` (`{bam_c['bytes']:,} B`, `{bam_c['bgzfBlocks']:,}` BGZF blocks, SHA-256 `{bam_c['sha256'][:12]}`)",
        f"- **VCF corpus:** `{vcf_c['records']:,}` 4-sample VCFv4.2 records, `{vcf_c['bytes'] / (1024*1024):.2f} MiB` (`{vcf_c['bytes']:,} B`, SHA-256 `{vcf_c['sha256'][:12]}`)",
        "",
        "> **Methodology note (Constitution Article 9):** Iteration 0 writes full compressed output to a temporary file to record exact compressed size, compressed SHA-256, and decompressed payload SHA-256 (verifying bit-identical uncompressed BAM/BCF payloads across every level and thread count). Timed iterations stream stdout to `/dev/null` in warm OS page cache so wall-clock reflects true BGZF CPU/codec cost without disk-writeback noise. Note that `moonwater-bam-filter`, `moonwater-bam-redact`, and `moonwater-vcf-to-bcf` all already expose `--compression-level <0..9>` (default `6`).",
        "",
    ]

    for section in report["workloads"]:
        lines.append(f"## {section['title']}")
        lines.append("")
        lines.append(
            f"- **Uncompressed payload parity across all Moonwater levels & thread counts:** `{section['moonwaterPayloadParity']}` (raw payload `{section['moonwaterRawPayloadBytes'] / (1024*1024):.2f} MiB`, SHA-256 `{section['moonwaterRawPayloadSha256'][:12]}`)"
        )
        lines.append("")
        lines.append(
            "| Tool | Threads | Level | Output (MiB) | Size vs L6 | Median (ms) | IQR (ms) | Input MB/s | Speedup vs L6 (same tool/T) | Peak RSS (MiB) |"
        )
        lines.append(
            "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
        )
        # Compute per-(tool, threads) L6 baselines
        l6_ref: dict[tuple[str, str], dict[str, Any]] = {}
        for row in section["rows"]:
            if row["level"] == 6:
                l6_ref[(row["tool"], row["threads"])] = row
        for row in section["rows"]:
            ref = l6_ref.get((row["tool"], row["threads"]))
            out_mib = row["outputBytes"] / (1024 * 1024)
            if ref and ref["outputBytes"] > 0:
                size_ratio = f"{(row['outputBytes'] / ref['outputBytes']) * 100:.1f}%"
                speedup = f"{ref['medianMs'] / row['medianMs']:.2f}x" if row["medianMs"] > 0 else "n/a"
            else:
                size_ratio = "n/a"
                speedup = "n/a"
            lines.append(
                f"| `{row['tool']}` | `{row['threads']}` | {row['level']} | {out_mib:.2f} | {size_ratio} | {row['medianMs']:.1f} | {row['iqrMs']:.1f} | {row['throughputMBs']:.1f} | {speedup} | {row['medianPeakRssBytes'] / (1024*1024):.1f} |"
            )
        lines.append("")

    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--native-dir", default="target/release")
    ap.add_argument("--out-json", required=True)
    ap.add_argument("--out-md", required=True)
    ap.add_argument("--bam-reads", type=int, default=650_000)
    ap.add_argument("--vcf-records", type=int, default=1_500_000)
    ap.add_argument("--warmup", type=int, default=1)
    ap.add_argument("--reps", type=int, default=3)
    ap.add_argument("--levels", default="0,1,2,3,4,6")
    ap.add_argument(
        "--workloads",
        default="bam-filter,bam-redact,vcf-to-bcf",
        help="Comma-separated subset of bam-filter,bam-redact,vcf-to-bcf",
    )
    ap.add_argument(
        "--cache-dir",
        default="",
        help="Optional directory to reuse generated corpora and per-workload JSON checkpoints across runs",
    )
    args = ap.parse_args(argv)

    levels = [int(x.strip()) for x in args.levels.split(",") if x.strip()]
    selected = [x.strip() for x in args.workloads.split(",") if x.strip()]
    native_dir = Path(args.native_dir)
    seed = 20261224
    avail_cpus = max(1, os.cpu_count() or 1)
    hts_extra = max(0, avail_cpus - 1)
    has_samtools = shutil.which("samtools") is not None
    has_bcftools = shutil.which("bcftools") is not None

    prov = gather_provenance()

    tmp_ctx = (
        tempfile.TemporaryDirectory(prefix="mw-bgzf-sweep-")
        if not args.cache_dir
        else None
    )
    try:
        work = Path(args.cache_dir) if args.cache_dir else Path(tmp_ctx.name)  # type: ignore[union-attr]
        work.mkdir(parents=True, exist_ok=True)
        meta_path = work / "corpora_meta.json"
        bam_p = work / "tumor_large.bam"
        vcf_p = work / "clinical_large.vcf"

        if (
            meta_path.is_file()
            and bam_p.is_file()
            and vcf_p.is_file()
            and json.loads(meta_path.read_text(encoding="utf-8")).get("bam", {}).get("reads") == args.bam_reads
            and json.loads(meta_path.read_text(encoding="utf-8")).get("vcf", {}).get("records") == args.vcf_records
        ):
            corpora = json.loads(meta_path.read_text(encoding="utf-8"))
            bam_meta = corpora["bam"]
            vcf_meta = corpora["vcf"]
            print(
                f"[sweep] Reusing cached corpora: BAM {bam_meta['bytes'] / (1024*1024):.2f} MiB, VCF {vcf_meta['bytes'] / (1024*1024):.2f} MiB",
                flush=True,
            )
        else:
            print(f"[sweep] Generating realistic BAM ({args.bam_reads:,} reads)...", flush=True)
            bam_meta = build_realistic_bam(seed, args.bam_reads, bam_p)
            print(
                f"[sweep] BAM ready: {bam_meta['bytes'] / (1024*1024):.2f} MiB ({bam_meta['bgzfBlocks']} BGZF blocks)",
                flush=True,
            )
            print(f"[sweep] Generating VCF ({args.vcf_records:,} records)...", flush=True)
            vcf_meta = build_large_vcf(seed, args.vcf_records, vcf_p)
            print(f"[sweep] VCF ready: {vcf_meta['bytes'] / (1024*1024):.2f} MiB", flush=True)
            meta_path.write_text(
                json.dumps({"bam": bam_meta, "vcf": vcf_meta}, indent=2) + "\n",
                encoding="utf-8",
            )

        cap_p = work / "capture.out"

        with CleanSpawner() as spawner:
            if "bam-filter" in selected:
                bf_rows: list[dict[str, Any]] = []
                bf_mw_shas: set[str] = set()
                bf_mw_raw = 0
                for th_label, th_flag in [("1T", "1"), (f"auto/{avail_cpus}T", "auto")]:
                    for lvl in levels:
                        print(f"[sweep] bam-filter {th_label} level={lvl}...", flush=True)
                        m = measure_write_cmd(
                            spawner,
                            [
                                str(native_dir / "moonwater-bam-filter"),
                                "--threads",
                                th_flag,
                                "--min-mapq",
                                "20",
                                "--exclude-flags",
                                "2308",
                                "--compression-level",
                                str(lvl),
                                str(bam_p),
                            ],
                            input_bytes=bam_meta["bytes"],
                            capture_path=cap_p,
                            warmup=args.warmup,
                            reps=args.reps,
                        )
                        bf_mw_shas.add(m["rawPayloadSha256"])
                        bf_mw_raw = m["rawPayloadBytes"]
                        bf_rows.append({"tool": "moonwater-bam-filter", "threads": th_label, "level": lvl, **m})

                if has_samtools:
                    sam_specs = [("1T", [])]
                    if hts_extra > 0:
                        sam_specs.append((f"{avail_cpus}T", ["-@", str(hts_extra)]))
                    for th_label, extra_args in sam_specs:
                        for lvl in levels:
                            print(f"[sweep] samtools view {th_label} level={lvl}...", flush=True)
                            m = measure_write_cmd(
                                spawner,
                                [
                                    "samtools",
                                    "view",
                                    "--output-fmt",
                                    f"bam,level={lvl}",
                                    *extra_args,
                                    "-q",
                                    "20",
                                    "-F",
                                    "2308",
                                    str(bam_p),
                                ],
                                input_bytes=bam_meta["bytes"],
                                capture_path=cap_p,
                                warmup=args.warmup,
                                reps=args.reps,
                            )
                            bf_rows.append({"tool": "samtools view -b", "threads": th_label, "level": lvl, **m})

                w_bf = {
                    "id": "bam-filter",
                    "title": "1. `bam-filter` (MAPQ>=20, primary) vs `samtools view -b`",
                    "moonwaterPayloadParity": len(bf_mw_shas) == 1,
                    "moonwaterRawPayloadBytes": bf_mw_raw,
                    "moonwaterRawPayloadSha256": next(iter(bf_mw_shas)),
                    "rows": bf_rows,
                }
                (work / "workload_bam-filter.json").write_text(json.dumps(w_bf, indent=2) + "\n", encoding="utf-8")

            if "bam-redact" in selected:
                br_rows: list[dict[str, Any]] = []
                br_mw_shas: set[str] = set()
                br_mw_raw = 0
                for th_label, th_flag in [("1T", "1"), (f"auto/{avail_cpus}T", "auto")]:
                    for lvl in levels:
                        print(f"[sweep] bam-redact {th_label} level={lvl}...", flush=True)
                        m = measure_write_cmd(
                            spawner,
                            [
                                str(native_dir / "moonwater-bam-redact"),
                                "--threads",
                                th_flag,
                                "--seed",
                                str(seed),
                                "--compression-level",
                                str(lvl),
                                str(bam_p),
                            ],
                            input_bytes=bam_meta["bytes"],
                            capture_path=cap_p,
                            warmup=args.warmup,
                            reps=args.reps,
                        )
                        br_mw_shas.add(m["rawPayloadSha256"])
                        br_mw_raw = m["rawPayloadBytes"]
                        br_rows.append({"tool": "moonwater-bam-redact", "threads": th_label, "level": lvl, **m})

                w_br = {
                    "id": "bam-redact",
                    "title": "2. `bam-redact` (SplitMix64 headers+qname+seq)",
                    "moonwaterPayloadParity": len(br_mw_shas) == 1,
                    "moonwaterRawPayloadBytes": br_mw_raw,
                    "moonwaterRawPayloadSha256": next(iter(br_mw_shas)),
                    "rows": br_rows,
                }
                (work / "workload_bam-redact.json").write_text(json.dumps(w_br, indent=2) + "\n", encoding="utf-8")

            if "vcf-to-bcf" in selected:
                vb_rows: list[dict[str, Any]] = []
                vb_mw_shas: set[str] = set()
                vb_mw_raw = 0
                for th_label, th_flag in [("1T", "1"), (f"auto/{avail_cpus}T", "auto")]:
                    for lvl in levels:
                        print(f"[sweep] vcf-to-bcf {th_label} level={lvl}...", flush=True)
                        m = measure_write_cmd(
                            spawner,
                            [
                                str(native_dir / "moonwater-vcf-to-bcf"),
                                "--threads",
                                th_flag,
                                "--compression-level",
                                str(lvl),
                                "--in",
                                str(vcf_p),
                            ],
                            input_bytes=vcf_meta["bytes"],
                            capture_path=cap_p,
                            warmup=args.warmup,
                            reps=args.reps,
                        )
                        vb_mw_shas.add(m["rawPayloadSha256"])
                        vb_mw_raw = m["rawPayloadBytes"]
                        vb_rows.append({"tool": "moonwater-vcf-to-bcf", "threads": th_label, "level": lvl, **m})

                if has_bcftools:
                    bcf_specs = [("1T", [])]
                    if hts_extra > 0:
                        bcf_specs.append((f"{avail_cpus}T", ["--threads", str(hts_extra)]))
                    for th_label, extra_args in bcf_specs:
                        for lvl in levels:
                            print(f"[sweep] bcftools view -O b {th_label} level={lvl}...", flush=True)
                            m = measure_write_cmd(
                                spawner,
                                [
                                    "bcftools",
                                    "view",
                                    "-O",
                                    "b",
                                    "-l",
                                    str(lvl),
                                    *extra_args,
                                    str(vcf_p),
                                ],
                                input_bytes=vcf_meta["bytes"],
                                capture_path=cap_p,
                                warmup=args.warmup,
                                reps=args.reps,
                            )
                            vb_rows.append({"tool": "bcftools view -O b", "threads": th_label, "level": lvl, **m})

                w_vb = {
                    "id": "vcf-to-bcf",
                    "title": "3. `vcf-to-bcf` (4-sample VCFv4.2 -> BCFv2.2) vs `bcftools view -O b`",
                    "moonwaterPayloadParity": len(vb_mw_shas) == 1,
                    "moonwaterRawPayloadBytes": vb_mw_raw,
                    "moonwaterRawPayloadSha256": next(iter(vb_mw_shas)),
                    "rows": vb_rows,
                }
                (work / "workload_vcf-to-bcf.json").write_text(json.dumps(w_vb, indent=2) + "\n", encoding="utf-8")

        workloads: list[dict[str, Any]] = []
        for wid in ("bam-filter", "bam-redact", "vcf-to-bcf"):
            wp = work / f"workload_{wid}.json"
            if wp.is_file():
                workloads.append(json.loads(wp.read_text(encoding="utf-8")))

        for w in workloads:
            if not w["moonwaterPayloadParity"]:
                raise RuntimeError(f"Uncompressed payload SHA-256 mismatch across levels in {w['id']}!")

        report = {
            "schemaVersion": "1",
            "suite": "v1.7.0-bgzf-level-sweep-139",
            "seed": seed,
            "warmup": args.warmup,
            "reps": args.reps,
            "levels": levels,
            "provenance": prov,
            "corpora": {"bam": bam_meta, "vcf": vcf_meta},
            "workloads": workloads,
        }
        Path(args.out_json).parent.mkdir(parents=True, exist_ok=True)
        Path(args.out_json).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        Path(args.out_md).write_text(render_markdown(report), encoding="utf-8")
        print(f"[sweep] Wrote {args.out_json} and {args.out_md} ({len(workloads)} workloads)", flush=True)
        return 0
    finally:
        if tmp_ctx is not None:
            tmp_ctx.cleanup()


if __name__ == "__main__":
    raise SystemExit(main())
