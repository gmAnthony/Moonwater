#!/usr/bin/env python3
"""Reproducible, zero-dependency benchmark harness for Project Moonwater.

Measures representative synthetic FASTA/FASTQ, BED3+, and gzip/BGZF workloads across:
  - Native release binaries (`moonwater-bed-merge`, `moonwater-bed-stats`,
    `moonwater-gzip-decompress`, `moonwater-seq-detect`, `moonwater-seq-filter`,
    `moonwater-seq-kmer`, `moonwater-seq-qual`, `moonwater-seq-revcomp`,
    `moonwater-seq-stats`, and `moonwater run-recipe`)
  - WebAssembly `moonwater-abi-v1` modules via Node.js (`benchmarks/wasm_bench.mjs`),
    separating cold compilation, host-to-WASM copy, pure execution, and output copy
  - Optional reference baselines (`--compare-references`: Python stdlib + `seqkit -j 1` if installed)

Records full Constitution Article 9 provenance (machine, CPU, RAM, OS, rustc,
build settings, repetitions, median + IQR variability, peak RSS, and binary/WASM
artifact sizes) and generates catalog-compatible `Benchmark` JSON snippets.

Usage:
  python3 benchmarks/run_benchmarks.py --preset quick
  python3 benchmarks/run_benchmarks.py --preset standard --out benchmarks/results/local.json
  python3 benchmarks/run_benchmarks.py --preset standard --native-opt-level 3 --compare-references
"""

from __future__ import annotations

import argparse
import gzip
import json
import math
import os
import platform
import random
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
WASM_BENCH_SCRIPT = Path(__file__).resolve().parent / "wasm_bench.mjs"

PRESETS: dict[str, dict[str, int]] = {
    "quick": {
        "fastq_reads": 10_000,
        "fasta_contigs": 400,
        "kmer_skewed_reads": 4_000,
        "bed_intervals": 50_000,
        "wasm_fastq_reads": 5_000,
        "wasm_fasta_contigs": 250,
        "wasm_kmer_skewed_reads": 2_500,
        "wasm_bed_intervals": 25_000,
        "warmup": 1,
        "wasm_warmup": 3,
        "reps": 5,
    },
    "standard": {
        "fastq_reads": 250_000,
        "fasta_contigs": 5_000,
        "kmer_skewed_reads": 25_000,
        "bed_intervals": 500_000,
        "wasm_fastq_reads": 30_000,
        "wasm_fasta_contigs": 1_000,
        "wasm_kmer_skewed_reads": 8_000,
        "wasm_bed_intervals": 100_000,
        "warmup": 1,
        "wasm_warmup": 3,
        "reps": 7,
    },
    "large": {
        "fastq_reads": 1_000_000,
        "fasta_contigs": 20_000,
        "kmer_skewed_reads": 80_000,
        "bed_intervals": 2_000_000,
        "wasm_fastq_reads": 50_000,
        "wasm_fasta_contigs": 1_500,
        "wasm_kmer_skewed_reads": 10_000,
        "wasm_bed_intervals": 200_000,
        "warmup": 1,
        "wasm_warmup": 3,
        "reps": 7,
    },
}


# ---------------------------------------------------------------------------
# Deterministic synthetic workload generation (zero external dependencies)
# ---------------------------------------------------------------------------

def _build_sequence_pool(rng: random.Random, pool_len: int = 262_144) -> bytes:
    """Create a deterministic pool of realistic DNA bases (~1% N, mixed case)."""
    alphabet = (
        b"ACGTACGTACGTACGTACGTACGTACGTACGT"
        b"acgtacgtacgtacgt"
        b"N"
    )
    pool = bytearray(pool_len)
    n = len(alphabet)
    for i in range(pool_len):
        pool[i] = alphabet[rng.randrange(n)]
    return bytes(pool)


def _build_qual_pool(rng: random.Random, pool_len: int = 262_144) -> bytes:
    """Create a deterministic pool of Phred+33 ASCII quality bytes ('!'..'I')."""
    pool = bytearray(pool_len)
    for i in range(pool_len):
        pool[i] = 33 + rng.randrange(41)  # Q0..Q40
    return bytes(pool)


def generate_fastq(path: Path, num_reads: int, seed: int) -> dict[str, int]:
    """Generate deterministic Illumina-like 4-line FASTQ (mostly 150 bp, ~15% shorter)."""
    rng = random.Random(seed)
    seq_pool = _build_sequence_pool(rng)
    qual_pool = _build_qual_pool(rng)
    pool_mask = len(seq_pool) - 1024

    total_bases = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for idx in range(num_reads):
            # 85% 150 bp reads, 15% shorter (60..135 bp) so length filters drop records.
            length = 150 if (idx % 20) >= 3 else 60 + ((idx * 17) % 76)
            off = rng.randrange(pool_mask)
            seq = seq_pool[off : off + length]
            qual = qual_pool[off : off + length]
            chunks.append(f"@read_{idx:07d}\n".encode("ascii"))
            chunks.append(seq)
            chunks.append(b"\n+\n")
            chunks.append(qual)
            chunks.append(b"\n")
            total_bases += length
            if len(chunks) >= 5_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {"records": num_reads, "bases": total_bases, "bytes": path.stat().st_size}


def generate_skewed_fastq(path: Path, num_reads: int, seed: int) -> dict[str, int]:
    """Generate 150 bp FASTQ reads with ~1% point mutations for a realistic skewed k-mer spectrum.

    Combines high-copy template 21-mers (from a 64 KiB pool) with many unique
    singleton sequencing-error 21-mers so hash tables experience realistic load
    and cache churn rather than a small uniform template set.
    """
    rng = random.Random(seed)
    seq_pool = _build_sequence_pool(rng, pool_len=65_536)
    qual_pool = _build_qual_pool(rng, pool_len=65_536)
    pool_mask = len(seq_pool) - 256
    alt_bases = b"ACGT"

    total_bases = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for idx in range(num_reads):
            length = 150
            off = rng.randrange(pool_mask)
            seq = bytearray(seq_pool[off : off + length])
            # Inject 1–2 point substitutions (~1% error rate) to produce singleton 21-mers.
            for _ in range(1 + (idx & 1)):
                pos = rng.randrange(length)
                orig = seq[pos]
                new_b = alt_bases[rng.randrange(4)]
                if new_b == orig:
                    new_b = alt_bases[(alt_bases.index(new_b) + 1) & 3]
                seq[pos] = new_b
            qual = qual_pool[off : off + length]
            chunks.append(f"@sread_{idx:07d}\n".encode("ascii"))
            chunks.append(bytes(seq))
            chunks.append(b"\n+\n")
            chunks.append(qual)
            chunks.append(b"\n")
            total_bases += length
            if len(chunks) >= 5_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {"records": num_reads, "bases": total_bases, "bytes": path.stat().st_size}


def generate_fasta(path: Path, num_contigs: int, seed: int, wrap: int = 80) -> dict[str, int]:
    """Generate deterministic assembly-like FASTA (lengths 500 bp .. 20 kb, 80-col wrapped)."""
    rng = random.Random(seed)
    seq_pool = _build_sequence_pool(rng)
    pool_mask = len(seq_pool) - 25_000

    total_bases = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for idx in range(num_contigs):
            # Skewed length distribution (short, medium, and long contigs).
            bucket = idx % 10
            if bucket < 5:
                length = 500 + rng.randrange(2_500)
            elif bucket < 8:
                length = 3_000 + rng.randrange(9_000)
            else:
                length = 12_000 + rng.randrange(8_000)
            off = rng.randrange(pool_mask)
            seq = seq_pool[off : off + length]
            chunks.append(f">contig_{idx:06d} len={length}\n".encode("ascii"))
            for pos in range(0, length, wrap):
                chunks.append(seq[pos : pos + wrap])
                chunks.append(b"\n")
            total_bases += length
            if len(chunks) >= 4_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {"records": num_contigs, "bases": total_bases, "bytes": path.stat().st_size}


def generate_bed_pair(
    unsorted_path: Path,
    sorted_path: Path,
    num_intervals: int,
    seed: int,
) -> tuple[dict[str, int], dict[str, int]]:
    """Generate deterministic multi-chromosome clustered BED3 intervals in both unsorted and sorted order.

    Uses 24 human-like chromosomes (chr1..chr22, chrX, chrY) with hotspot clusters
    so ~35–50% of intervals overlap or touch and exercise actual interval merging.
    """
    rng = random.Random(seed)
    chroms = [f"chr{i}" for i in range(1, 23)] + ["chrX", "chrY"]
    num_chroms = len(chroms)

    # Create clustered hotspot centers per chromosome so overlaps occur naturally.
    hotspots_per_chrom = max(50, num_intervals // (num_chroms * 4))
    hotspots = [
        [rng.randrange(0, 50_000_000) for _ in range(hotspots_per_chrom)]
        for _ in range(num_chroms)
    ]

    intervals: list[tuple[str, int, int]] = []
    total_span = 0
    for idx in range(num_intervals):
        c_idx = idx % num_chroms
        chrom = chroms[c_idx]
        if (idx & 3) != 0:
            # 75% drawn around hotspot centers (overlapping/book-ended clusters).
            center = hotspots[c_idx][rng.randrange(hotspots_per_chrom)]
            start = max(0, center + rng.randrange(-400, 400))
        else:
            # 25% sparse background intervals.
            start = rng.randrange(0, 50_000_000)
        length = 50 + rng.randrange(1_950)
        end = start + length
        intervals.append((chrom, start, end))
        total_span += length

    rng.shuffle(intervals)
    with unsorted_path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for chrom, start, end in intervals:
            chunks.append(f"{chrom}\t{start}\t{end}\n".encode("ascii"))
            if len(chunks) >= 10_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    intervals.sort()
    with sorted_path.open("wb", buffering=1024 * 1024) as fh:
        chunks = []
        for chrom, start, end in intervals:
            chunks.append(f"{chrom}\t{start}\t{end}\n".encode("ascii"))
            if len(chunks) >= 10_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    unsorted_meta = {
        "records": num_intervals,
        "bases": total_span,
        "bytes": unsorted_path.stat().st_size,
    }
    sorted_meta = {
        "records": num_intervals,
        "bases": total_span,
        "bytes": sorted_path.stat().st_size,
    }
    return unsorted_meta, sorted_meta


# Keep WASM gzip-decompress inputs safely below WASM_MAX_OUTPUT_BYTES (10 MiB).
WASM_GZIP_MAX_RAW_BYTES = 9 * 1024 * 1024


def _slice_complete_fastq(raw_bytes: bytes, max_bytes: int) -> tuple[bytes, int]:
    """Return a prefix of complete 4-line FASTQ records <= `max_bytes`, plus record count."""
    if len(raw_bytes) <= max_bytes:
        return raw_bytes, raw_bytes.count(b"\n") // 4
    pos = 0
    records = 0
    while True:
        next_pos = pos
        for _ in range(4):
            nl = raw_bytes.find(b"\n", next_pos)
            if nl == -1:
                return raw_bytes[:pos], records
            next_pos = nl + 1
        if next_pos > max_bytes:
            return raw_bytes[:pos], records
        pos = next_pos
        records += 1


def _slice_complete_lines(raw_bytes: bytes, max_bytes: int) -> tuple[bytes, int]:
    """Return a prefix of complete newline-terminated lines <= `max_bytes`, plus line count."""
    if len(raw_bytes) <= max_bytes:
        return raw_bytes, raw_bytes.count(b"\n")
    cut = raw_bytes.rfind(b"\n", 0, max_bytes)
    if cut == -1:
        return b"", 0
    sliced = raw_bytes[: cut + 1]
    return sliced, sliced.count(b"\n")


def _bgzf_block(chunk: bytes, level: int = 6) -> bytes:
    """Encode a single RFC 1952 BGZF block (FEXTRA BC subfield, MTIME=0, OS=255)."""
    comp = zlib.compressobj(level, zlib.DEFLATED, -zlib.MAX_WBITS)
    cdata = comp.compress(chunk) + comp.flush()
    bsize = 18 + len(cdata) + 8 - 1  # total BGZF block size minus 1
    if bsize > 0xFFFF:
        raise ValueError(f"BGZF block exceeded 65536 bytes (BSIZE={bsize})")
    header = struct.pack(
        "<BBBBIBBHBBHH",
        0x1F,
        0x8B,
        8,    # CM = DEFLATE
        4,    # FLG = FEXTRA
        0,    # MTIME = 0
        0,    # XFL = 0
        255,  # OS = unknown (BGZF convention)
        6,    # XLEN = 6
        0x42, # SI1 = 'B'
        0x43, # SI2 = 'C'
        2,    # SLEN = 2
        bsize,
    )
    crc = zlib.crc32(chunk) & 0xFFFFFFFF
    trailer = struct.pack("<II", crc, len(chunk))
    return header + cdata + trailer


def generate_bgzf(
    path: Path,
    raw_bytes: bytes,
    block_size: int = 65_280,
    *,
    records: int = 0,
) -> dict[str, int]:
    """Write a deterministic multi-member BGZF stream with a final 28-byte empty EOF block."""
    blocks = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        for off in range(0, len(raw_bytes), block_size):
            fh.write(_bgzf_block(raw_bytes[off : off + block_size]))
            blocks += 1
        # Standard 28-byte empty BGZF EOF marker.
        fh.write(_bgzf_block(b""))
    return {
        "records": records if records > 0 else blocks,
        "bases": len(raw_bytes),
        "bytes": path.stat().st_size,
        "blocks": blocks,
    }


def _compress_file_gzip(src_path: Path, dst_path: Path, compresslevel: int = 6) -> int:
    """Stream-compress `src_path` to a deterministic RFC 1952 single-member gzip file."""
    total_raw = 0
    with src_path.open("rb") as src_fh, dst_path.open("wb", buffering=1024 * 1024) as dst_fh:
        with gzip.GzipFile(
            filename="", mode="wb", compresslevel=compresslevel, fileobj=dst_fh, mtime=0
        ) as gz_fh:
            while True:
                chunk = src_fh.read(1024 * 1024)
                if not chunk:
                    break
                gz_fh.write(chunk)
                total_raw += len(chunk)
    return total_raw


# ---------------------------------------------------------------------------
# System / toolchain provenance collection
# ---------------------------------------------------------------------------

def _read_cpu_model() -> str:
    if sys.platform == "darwin":
        try:
            out = subprocess.check_output(
                ["sysctl", "-n", "machdep.cpu.brand_string"], text=True
            ).strip()
            if out:
                return out
        except Exception:
            pass
    elif sys.platform.startswith("linux"):
        cpuinfo = Path("/proc/cpuinfo")
        if cpuinfo.exists():
            for line in cpuinfo.read_text(encoding="utf-8", errors="replace").splitlines():
                if line.lower().startswith("model name") and ":" in line:
                    return line.split(":", 1)[1].strip()
    return platform.processor() or platform.machine()


def _read_ram_gib() -> float | None:
    if sys.platform == "darwin":
        try:
            raw = subprocess.check_output(["sysctl", "-n", "hw.memsize"], text=True).strip()
            return round(int(raw) / (1024**3), 1)
        except Exception:
            return None
    if sys.platform.startswith("linux"):
        meminfo = Path("/proc/meminfo")
        if meminfo.exists():
            for line in meminfo.read_text(encoding="utf-8", errors="replace").splitlines():
                if line.startswith("MemTotal:"):
                    parts = line.split()
                    if len(parts) >= 2:
                        return round(int(parts[1]) / (1024**2), 1)
    return None


def _cmd_stdout(cmd: list[str], cwd: Path = REPO_ROOT) -> str:
    try:
        return subprocess.check_output(cmd, cwd=cwd, text=True, stderr=subprocess.DEVNULL).strip()
    except Exception:
        return "unavailable"


def collect_provenance(native_opt_level: str) -> dict[str, Any]:
    cpu_model = _read_cpu_model()
    cores = os.cpu_count() or 1
    ram_gib = _read_ram_gib()
    os_desc = f"{platform.system()} {platform.release()} ({platform.machine()})"
    ram_text = f", {ram_gib} GiB RAM" if ram_gib is not None else ""
    machine_summary = f"{cpu_model} ({cores} logical CPUs{ram_text}), {os_desc}"

    git_sha = _cmd_stdout(["git", "rev-parse", "--short=12", "HEAD"])
    dirty = bool(_cmd_stdout(["git", "status", "--porcelain"]))
    rustc_ver = _cmd_stdout(["rustc", "--version"])
    node_ver = _cmd_stdout(["node", "--version"])
    python_ver = f"Python {platform.python_version()}"

    return {
        "recordedAt": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "gitCommit": f"{git_sha}{'-dirty' if dirty else ''}",
        "machine": machine_summary,
        "os": os_desc,
        "arch": platform.machine(),
        "cpuModel": cpu_model,
        "logicalCpus": cores,
        "ramGiB": ram_gib,
        "rustc": rustc_ver,
        "node": node_ver,
        "python": python_ver,
        "nativeBuildSettings": (
            f"cargo build --release (opt-level={native_opt_level}, lto=true, codegen-units=1, strip=debuginfo); "
            f"{rustc_ver}"
        ),
        "wasmBuildSettings": (
            f"cargo build --release --target wasm32-unknown-unknown "
            f"(opt-level=z, lto=true, codegen-units=1, strip=debuginfo); {rustc_ver}; Node {node_ver}"
        ),
    }


# ---------------------------------------------------------------------------
# Statistics & timing helpers
# ---------------------------------------------------------------------------

def summarize_ms(samples: list[float]) -> dict[str, Any]:
    ordered = sorted(samples)
    n = len(ordered)

    def quantile(q: float) -> float:
        pos = (n - 1) * q
        lo = math.floor(pos)
        hi = math.ceil(pos)
        if lo == hi:
            return ordered[lo]
        return ordered[lo] + (ordered[hi] - ordered[lo]) * (pos - lo)

    median = quantile(0.5)
    q1 = quantile(0.25)
    q3 = quantile(0.75)
    return {
        "samplesMs": [round(x, 4) for x in samples],
        "medianMs": round(median, 4),
        "iqrMs": round(q3 - q1, 4),
        "minMs": round(ordered[0], 4),
        "maxMs": round(ordered[-1], 4),
        "meanMs": round(sum(ordered) / n, 4),
    }


def _run_child_timed(
    cmd: list[str],
    stdin_path: Path | None = None,
) -> tuple[float, int]:
    """Run one subprocess and return (elapsed_ms, peak_rss_bytes) using posix_spawn when available."""
    if hasattr(os, "posix_spawn"):
        devnull = os.open(os.devnull, os.O_RDWR)
        stdin_fd = os.open(str(stdin_path), os.O_RDONLY) if stdin_path is not None else devnull
        try:
            file_actions = [
                (os.POSIX_SPAWN_DUP2, stdin_fd, 0),
                (os.POSIX_SPAWN_DUP2, devnull, 1),
                (os.POSIX_SPAWN_DUP2, devnull, 2),
                (os.POSIX_SPAWN_CLOSE, devnull),
            ]
            if stdin_fd != devnull:
                file_actions.append((os.POSIX_SPAWN_CLOSE, stdin_fd))
            t0 = time.perf_counter_ns()
            pid = os.posix_spawn(cmd[0], cmd, os.environ, file_actions=file_actions)
            _, status, rusage = os.wait4(pid, 0)
            t1 = time.perf_counter_ns()
            rc = os.waitstatus_to_exitcode(status)
            if rc != 0:
                raise RuntimeError(f"command failed (exit {rc}): {' '.join(cmd)}")
            # macOS reports ru_maxrss in bytes; Linux reports KiB.
            rss_bytes = rusage.ru_maxrss if sys.platform == "darwin" else rusage.ru_maxrss * 1024
            return (t1 - t0) / 1e6, rss_bytes
        finally:
            if stdin_fd != devnull:
                os.close(stdin_fd)
            os.close(devnull)

    stdin_fh = stdin_path.open("rb") if stdin_path is not None else None
    try:
        t0 = time.perf_counter_ns()
        proc = subprocess.Popen(
            cmd,
            stdin=stdin_fh if stdin_fh is not None else subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        _, status, rusage = os.wait4(proc.pid, 0)
        t1 = time.perf_counter_ns()
        rc = os.waitstatus_to_exitcode(status)
        proc.returncode = rc
        if rc != 0:
            raise RuntimeError(f"command failed (exit {rc}): {' '.join(cmd)}")
        rss_bytes = rusage.ru_maxrss if sys.platform == "darwin" else rusage.ru_maxrss * 1024
        return (t1 - t0) / 1e6, rss_bytes
    finally:
        if stdin_fh is not None:
            stdin_fh.close()


def bench_native(
    label: str,
    tool_id: str,
    cmd: list[str],
    input_meta: dict[str, int],
    binary_path: Path,
    warmup: int,
    reps: int,
    stdin_path: Path | None = None,
    check_json_stdout: bool = False,
    note: str | None = None,
) -> dict[str, Any]:
    """Benchmark a native executable over `warmup` + `reps` runs."""
    # Correctness sanity check + warmup before timing.
    if check_json_stdout:
        stdin_fh = stdin_path.open("rb") if stdin_path is not None else None
        try:
            res = subprocess.run(
                cmd,
                stdin=stdin_fh if stdin_fh is not None else subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=True,
            )
            json.loads(res.stdout.decode("utf-8"))
        finally:
            if stdin_fh is not None:
                stdin_fh.close()
        extra_warmup = max(0, warmup - 1)
    else:
        extra_warmup = warmup

    for _ in range(extra_warmup):
        _run_child_timed(cmd, stdin_path=stdin_path)

    times_ms: list[float] = []
    rss_samples: list[int] = []
    for _ in range(reps):
        elapsed_ms, rss_bytes = _run_child_timed(cmd, stdin_path=stdin_path)
        times_ms.append(elapsed_ms)
        rss_samples.append(rss_bytes)

    stats = summarize_ms(times_ms)
    rss_sorted = sorted(rss_samples)
    median_rss = rss_sorted[len(rss_sorted) // 2]
    max_rss = rss_sorted[-1]
    input_mb = input_meta["bytes"] / 1e6
    median_s = stats["medianMs"] / 1e3
    throughput = round(input_mb / median_s, 2) if median_s > 0 else None
    records_per_sec = (
        round(input_meta["records"] / median_s, 1)
        if median_s > 0 and input_meta.get("records", 0) > 0
        else None
    )

    result = {
        "label": label,
        "toolId": tool_id,
        "target": "native",
        "command": " ".join(cmd),
        "inputBytes": input_meta["bytes"],
        "inputRecords": input_meta.get("records", 0),
        "inputBases": input_meta.get("bases", 0),
        "binaryBytes": binary_path.stat().st_size,
        "warmup": warmup,
        "reps": reps,
        **stats,
        "throughputMBs": throughput,
        "recordsPerSec": records_per_sec,
        "medianPeakRssBytes": median_rss,
        "maxPeakRssBytes": max_rss,
    }
    if note:
        result["note"] = note
    return result


def bench_wasm(
    label: str,
    tool_id: str,
    wasm_path: Path,
    input_path: Path,
    input_meta: dict[str, int],
    config: dict[str, Any],
    warmup: int,
    reps: int,
    inner_iters: int = 1,
    note: str | None = None,
) -> dict[str, Any]:
    """Benchmark a `moonwater-abi-v1` WASM module using `benchmarks/wasm_bench.mjs`."""
    cmd = [
        "node",
        str(WASM_BENCH_SCRIPT),
        "--wasm",
        str(wasm_path),
        "--input",
        str(input_path),
        "--config",
        json.dumps(config, sort_keys=True, separators=(",", ":")),
        "--warmup",
        str(warmup),
        "--reps",
        str(reps),
        "--inner-iters",
        str(inner_iters),
    ]
    raw = subprocess.check_output(cmd, cwd=REPO_ROOT, text=True)
    data = json.loads(raw)
    result = {
        "label": label,
        "toolId": tool_id,
        "target": "wasm32-unknown-unknown",
        "inputBytes": input_meta["bytes"],
        "inputRecords": input_meta.get("records", 0),
        "inputBases": input_meta.get("bases", 0),
        "wasmBytes": data["wasmBytes"],
        "hostImports": data["hostImports"],
        "wasmLinearMemoryBytes": data["wasmLinearMemoryBytes"],
        "compileMedianMs": round(data["compile"]["medianMs"], 4),
        "copyInMedianMs": round(data["copyIn"]["medianMs"], 4),
        "executeMedianMs": round(data["execute"]["medianMs"], 4),
        "executeIqrMs": round(data["execute"]["iqrMs"], 4),
        "copyOutMedianMs": round(data["copyOut"]["medianMs"], 4),
        "totalMedianMs": round(data["total"]["medianMs"], 4),
        "totalIqrMs": round(data["total"]["iqrMs"], 4),
        "executeThroughputMBs": (
            round(data["executeThroughputMBs"], 2)
            if data["executeThroughputMBs"] is not None
            else None
        ),
        "totalThroughputMBs": (
            round(data["totalThroughputMBs"], 2)
            if data["totalThroughputMBs"] is not None
            else None
        ),
        "warmup": warmup,
        "reps": reps,
        "innerIters": inner_iters,
    }
    if note:
        result["note"] = note
    return result


# ---------------------------------------------------------------------------
# Optional reference comparisons (Python stdlib + seqkit -j 1 if installed)
# ---------------------------------------------------------------------------

def bench_python_references(
    fastq_path: Path,
    fastq_meta: dict[str, int],
    fasta_path: Path,
    fasta_meta: dict[str, int],
    warmup: int,
    reps: int,
) -> list[dict[str, Any]]:
    """Run clean pure-Python stdlib equivalents as a transparent baseline."""
    results: list[dict[str, Any]] = []

    py_stats_code = (
        "import sys\n"
        "f = open(sys.argv[1], 'rb')\n"
        "n = 0; b = 0; gc = 0; ls = []\n"
        "while True:\n"
        "    h = f.readline()\n"
        "    if not h: break\n"
        "    s = f.readline().rstrip(b'\\r\\n'); f.readline(); f.readline()\n"
        "    n += 1; l = len(s); b += l; ls.append(l)\n"
        "    gc += s.count(b'G') + s.count(b'g') + s.count(b'C') + s.count(b'c')\n"
        "ls.sort(reverse=True)\n"
        "print(n, b, gc, ls[0] if ls else 0)\n"
    )
    results.append(
        bench_native(
            label="python3-stdlib stats (FASTQ baseline)",
            tool_id="reference.python3-stdlib",
            cmd=[sys.executable, "-c", py_stats_code, str(fastq_path)],
            input_meta=fastq_meta,
            binary_path=Path(sys.executable),
            warmup=warmup,
            reps=min(reps, 3),
        )
    )

    py_revcomp_code = (
        "import sys\n"
        "tbl = bytes.maketrans(b'ACGTRYSWKMBDHVNacgtryswkmbdhvn', b'TGCAYRSWMKVHDBNtgcayrswmkvhdbn')\n"
        "f = open(sys.argv[1], 'rb')\n"
        "out = sys.stdout.buffer\n"
        "while True:\n"
        "    h = f.readline()\n"
        "    if not h: break\n"
        "    s = f.readline().rstrip(b'\\r\\n'); f.readline(); q = f.readline().rstrip(b'\\r\\n')\n"
        "    out.write(h)\n"
        "    out.write(s.translate(tbl)[::-1] + b'\\n')\n"
        "    out.write(b'+\\n')\n"
        "    out.write(q[::-1] + b'\\n')\n"
    )
    results.append(
        bench_native(
            label="python3-stdlib revcomp (FASTQ baseline)",
            tool_id="reference.python3-stdlib",
            cmd=[sys.executable, "-c", py_revcomp_code, str(fastq_path)],
            input_meta=fastq_meta,
            binary_path=Path(sys.executable),
            warmup=warmup,
            reps=min(reps, 3),
        )
    )

    seqkit = shutil.which("seqkit")
    if seqkit:
        seqkit_path = Path(seqkit)
        results.append(
            bench_native(
                label="seqkit stats -j 1 (FASTQ)",
                tool_id="reference.seqkit",
                cmd=[seqkit, "stats", "-j", "1", "-T", str(fastq_path)],
                input_meta=fastq_meta,
                binary_path=seqkit_path,
                warmup=warmup,
                reps=reps,
            )
        )
        results.append(
            bench_native(
                label="seqkit seq -j 1 -m 120 (FASTQ, length-only)",
                tool_id="reference.seqkit",
                cmd=[seqkit, "seq", "-j", "1", "-m", "120", str(fastq_path)],
                input_meta=fastq_meta,
                binary_path=seqkit_path,
                warmup=warmup,
                reps=reps,
            )
        )
        results.append(
            bench_native(
                label="seqkit seq -j 1 -r -p -t dna (FASTQ revcomp)",
                tool_id="reference.seqkit",
                cmd=[seqkit, "seq", "-j", "1", "-r", "-p", "-t", "dna", str(fastq_path)],
                input_meta=fastq_meta,
                binary_path=seqkit_path,
                warmup=warmup,
                reps=reps,
            )
        )
        results.append(
            bench_native(
                label="seqkit stats -j 1 -a (FASTA with N50)",
                tool_id="reference.seqkit",
                cmd=[seqkit, "stats", "-j", "1", "-a", "-T", str(fasta_path)],
                input_meta=fasta_meta,
                binary_path=seqkit_path,
                warmup=warmup,
                reps=reps,
            )
        )

    return results


# ---------------------------------------------------------------------------
# Catalog-compatible `Benchmark` snippet generation
# ---------------------------------------------------------------------------

def _fmt_bytes(n: int) -> str:
    if n >= 1024 * 1024:
        return f"{n / (1024 * 1024):.1f} MiB ({n:,} B)"
    if n >= 1024:
        return f"{n / 1024:.1f} KiB ({n:,} B)"
    return f"{n} B"


def _slugify(text: str) -> str:
    out: list[str] = []
    prev_dash = False
    for ch in text.lower():
        if ch.isalnum():
            out.append(ch)
            prev_dash = False
        elif not prev_dash:
            out.append("-")
            prev_dash = True
    return "".join(out).strip("-")


# Tools whose work depends on a fixed-size prefix of the input rather than its
# full length. Throughput (bytes per second) is meaningless for them, so the
# catalog metrics omit it.
PREFIX_ONLY_TOOLS = {"moonwater.seq-detect"}


def _metrics(
    *,
    target: str,
    case: str,
    rec: dict[str, Any],
    median_ms: float,
    iqr_ms: float,
    peak_bytes: int,
    peak_kind: str,
    artifact_bytes: int,
) -> dict[str, Any]:
    """Machine-readable numbers for the catalog `Benchmark.metrics` field.

    Integers only: the CLI embeds manifests through an exact JSON parser that
    rejects floating-point numbers.
    """
    out: dict[str, Any] = {
        "target": target,
        "case": case,
        "inputBytes": rec["inputBytes"],
        "inputRecords": rec["inputRecords"],
        "medianNanoseconds": round(median_ms * 1e6),
        "iqrNanoseconds": round(iqr_ms * 1e6),
        "peakMemoryBytes": peak_bytes,
        "peakMemoryKind": peak_kind,
        "artifactBytes": artifact_bytes,
        "runs": rec["reps"],
    }
    if rec["toolId"] not in PREFIX_ONLY_TOOLS and median_ms > 0:
        out["throughputBytesPerSecond"] = round(rec["inputBytes"] / (median_ms / 1e3))
    return out


CATALOG_TOOL_PREFIXES = ("moonwater.seq-", "moonwater.bed-", "moonwater.gzip-")


def _format_input_size(tid: str, rec: dict[str, Any]) -> str:
    if tid.startswith("moonwater.bed-"):
        return f"{rec['inputBytes'] / 1e6:.2f} MB ({rec['inputRecords']:,} intervals, {rec['inputBases']:,} bp span)"
    if tid.startswith("moonwater.gzip-"):
        return (
            f"{rec['inputBytes'] / 1e6:.2f} MB compressed "
            f"({rec['inputBases'] / 1e6:.2f} MB uncompressed)"
        )
    return f"{rec['inputBytes'] / 1e6:.2f} MB ({rec['inputRecords']:,} records, {rec['inputBases']:,} bases)"


def _format_note(provenance: dict[str, Any], rec: dict[str, Any]) -> str:
    base = f"Recorded at git {provenance['gitCommit']} on {provenance['recordedAt']}."
    extra = rec.get("note")
    return f"{base} {extra}" if extra else base


def build_catalog_snippets(
    provenance: dict[str, Any],
    native_results: list[dict[str, Any]],
    wasm_results: list[dict[str, Any]],
    preset: str,
) -> dict[str, list[dict[str, Any]]]:
    """Build catalog `Benchmark` JSON records grouped by tool ID."""
    by_tool: dict[str, list[dict[str, Any]]] = {}

    for rec in native_results:
        tid = rec["toolId"]
        if not tid.startswith(CATALOG_TOOL_PREFIXES):
            continue
        short = tid.removeprefix("moonwater.")
        slug = _slugify(rec["label"].removeprefix(short).strip())
        bench_id = f"bench-{short}-native-{slug}"[:76].rstrip("-")
        tp_text = f"{rec['throughputMBs']} MB/s (10^6 B/s)" if rec["throughputMBs"] is not None else "n/a"
        rec_text = f", {rec['recordsPerSec']:,.0f} rec/s" if rec["recordsPerSec"] is not None else ""
        entry = {
            "id": bench_id,
            "workload": f"{rec['label']} (preset={preset})",
            "inputSize": _format_input_size(tid, rec),
            "machine": provenance["machine"],
            "threads": "1 (single-threaded)",
            "buildSettings": provenance["nativeBuildSettings"],
            "method": "CLI wall-clock via Python time.perf_counter_ns + os.wait4 ru_maxrss (warm OS page cache in RAM; includes process spawn + buffered file I/O; stdout to /dev/null)",
            "repetitions": f"{rec['warmup']} warmup + {rec['reps']} timed runs",
            "variability": f"median {rec['medianMs']:.2f} ms, IQR {rec['iqrMs']:.2f} ms (min {rec['minMs']:.2f} ms, max {rec['maxMs']:.2f} ms)",
            "result": f"{rec['medianMs']:.2f} ms median ({tp_text}{rec_text})",
            "peakMemory": f"{_fmt_bytes(rec['medianPeakRssBytes'])} median RSS (max {_fmt_bytes(rec['maxPeakRssBytes'])})",
            "artifactSize": f"{_fmt_bytes(rec['binaryBytes'])} native binary",
            "status": "measured",
            "note": _format_note(provenance, rec),
            "metrics": _metrics(
                target="native",
                case=rec["label"].removeprefix(short).strip(),
                rec=rec,
                median_ms=rec["medianMs"],
                iqr_ms=rec["iqrMs"],
                peak_bytes=rec["medianPeakRssBytes"],
                peak_kind="rss",
                artifact_bytes=rec["binaryBytes"],
            ),
        }
        by_tool.setdefault(tid, []).append(entry)

    for rec in wasm_results:
        tid = rec["toolId"]
        if not tid.startswith(CATALOG_TOOL_PREFIXES):
            continue
        short = tid.removeprefix("moonwater.")
        slug = _slugify(rec["label"].removeprefix(short).strip())
        bench_id = f"bench-{short}-wasm-{slug}"[:76].rstrip("-")
        ex_tp = f"{rec['executeThroughputMBs']} MB/s core" if rec["executeThroughputMBs"] is not None else "n/a"
        tot_tp = f"{rec['totalThroughputMBs']} MB/s end-to-end" if rec["totalThroughputMBs"] is not None else "n/a"
        entry = {
            "id": bench_id,
            "workload": f"{rec['label']} [WASM moonwater-abi-v1] (preset={preset})",
            "inputSize": _format_input_size(tid, rec),
            "machine": provenance["machine"],
            "threads": "1 (single-threaded Node V8 WebAssembly)",
            "buildSettings": provenance["wasmBuildSettings"],
            "method": "Node process.hrtime.bigint separating cold WebAssembly.compile, mw_alloc+copy-in, in-memory mw_execute, and output copy-out",
            "repetitions": f"{rec['warmup']} warmup (V8 tier-up) + {rec['reps']} timed runs (innerIters={rec['innerIters']})",
            "variability": f"core median {rec['executeMedianMs']:.2f} ms (IQR {rec['executeIqrMs']:.2f} ms); total median {rec['totalMedianMs']:.2f} ms (IQR {rec['totalIqrMs']:.2f} ms)",
            "result": f"{ex_tp}; {tot_tp}; compile {rec['compileMedianMs']:.2f} ms, copy-in {rec['copyInMedianMs']:.2f} ms, copy-out {rec['copyOutMedianMs']:.2f} ms",
            "peakMemory": f"{_fmt_bytes(rec['wasmLinearMemoryBytes'])} WASM linear memory",
            "artifactSize": f"{_fmt_bytes(rec['wasmBytes'])} .wasm ({rec['hostImports']} host imports)",
            "status": "measured",
            "note": _format_note(provenance, rec),
            # End-to-end time (copy-in + execute + copy-out) is what a browser user waits for.
            "metrics": _metrics(
                target="wasm",
                case=rec["label"].removeprefix(short).strip(),
                rec=rec,
                median_ms=rec["totalMedianMs"],
                iqr_ms=rec["totalIqrMs"],
                peak_bytes=rec["wasmLinearMemoryBytes"],
                peak_kind="wasm-linear-memory",
                artifact_bytes=rec["wasmBytes"],
            ),
        }
        by_tool.setdefault(tid, []).append(entry)

    return by_tool


def apply_catalog_benchmarks(catalog_benchmarks: dict[str, list[dict[str, Any]]]) -> list[Path]:
    """Update `benchmarks` in each matching `crates/*/moonwater-tool.json` manifest."""
    updated: list[Path] = []
    crates_dir = REPO_ROOT / "crates"
    seen_ids: set[str] = set()
    for manifest_path in sorted(crates_dir.glob("*/moonwater-tool.json")):
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        tool_id = manifest.get("tool", {}).get("ref", {}).get("id")
        if tool_id not in catalog_benchmarks:
            continue
        entries = catalog_benchmarks[tool_id]
        if not entries:
            continue
        for entry in entries:
            bid = entry["id"]
            if bid in seen_ids:
                raise RuntimeError(f"duplicate benchmark id generated: {bid}")
            seen_ids.add(bid)
        manifest["benchmarks"] = entries
        manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        updated.append(manifest_path)
    return updated


# ---------------------------------------------------------------------------
# Markdown summary formatting
# ---------------------------------------------------------------------------

def render_markdown(report: dict[str, Any]) -> str:
    prov = report["provenance"]
    lines = [
        "# Moonwater Benchmark Report",
        "",
        f"- **Preset:** `{report['preset']}` (seed `{report['seed']}`)",
        f"- **Recorded at:** `{prov['recordedAt']}` (git `{prov['gitCommit']}`)",
        f"- **Machine:** {prov['machine']}",
        f"- **Native build:** `{prov['nativeBuildSettings']}`",
        f"- **WASM build:** `{prov['wasmBuildSettings']}`",
        "",
        "## Native Benchmarks (Single-Threaded)",
        "",
        "| Benchmark | Input (MB) | Median (ms) | IQR (ms) | Throughput (MB/s) | Peak RSS (MiB) | Binary (KiB) |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for r in report["native"]:
        tp = f"{r['throughputMBs']:.1f}" if r["throughputMBs"] is not None else "-"
        lines.append(
            f"| {r['label']} | {r['inputBytes'] / 1e6:.2f} | {r['medianMs']:.2f} | {r['iqrMs']:.2f} | "
            f"{tp} | {r['medianPeakRssBytes'] / (1024 * 1024):.1f} | {r['binaryBytes'] / 1024:.1f} |"
        )

    if report["wasm"]:
        lines.extend([
            "",
            "## WebAssembly Benchmarks (`moonwater-abi-v1`, Node V8)",
            "",
            "| Benchmark | Input (MB) | Compile (ms) | Copy-In (ms) | Execute (ms) | Copy-Out (ms) | Core MB/s | Total MB/s | Linear Mem (MiB) | `.wasm` (KiB) |",
            "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
        ])
        for r in report["wasm"]:
            ex_tp = f"{r['executeThroughputMBs']:.1f}" if r["executeThroughputMBs"] is not None else "-"
            tot_tp = f"{r['totalThroughputMBs']:.1f}" if r["totalThroughputMBs"] is not None else "-"
            lines.append(
                f"| {r['label']} | {r['inputBytes'] / 1e6:.2f} | {r['compileMedianMs']:.2f} | "
                f"{r['copyInMedianMs']:.2f} | {r['executeMedianMs']:.2f} | {r['copyOutMedianMs']:.2f} | "
                f"{ex_tp} | {tot_tp} | {r['wasmLinearMemoryBytes'] / (1024 * 1024):.1f} | {r['wasmBytes'] / 1024:.1f} |"
            )

    if report["references"]:
        lines.extend([
            "",
            "## Reference Baselines (Single-Threaded)",
            "",
            "| Reference | Input (MB) | Median (ms) | IQR (ms) | Throughput (MB/s) | Peak RSS (MiB) |",
            "| --- | ---: | ---: | ---: | ---: | ---: |",
        ])
        for r in report["references"]:
            tp = f"{r['throughputMBs']:.1f}" if r["throughputMBs"] is not None else "-"
            lines.append(
                f"| {r['label']} | {r['inputBytes'] / 1e6:.2f} | {r['medianMs']:.2f} | {r['iqrMs']:.2f} | "
                f"{tp} | {r['medianPeakRssBytes'] / (1024 * 1024):.1f} |"
            )

    lines.append("")
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# Main entrypoint
# ---------------------------------------------------------------------------

def build_artifacts(native_opt_level: str, skip_wasm: bool) -> tuple[Path, Path]:
    """Build native and WASM release artifacts cleanly without modifying Cargo.toml."""
    if native_opt_level == "z":
        native_target_dir = REPO_ROOT / "target"
        env = os.environ.copy()
    else:
        native_target_dir = REPO_ROOT / "target" / f"bench-opt-{native_opt_level}"
        env = os.environ.copy()
        env["CARGO_PROFILE_RELEASE_OPT_LEVEL"] = native_opt_level

    print(
        f"[bench] Building native release binaries (opt-level={native_opt_level})...",
        file=sys.stderr,
    )
    subprocess.run(
        [
            "cargo",
            "build",
            "--workspace",
            "--release",
            "--bins",
            "--locked",
            "--target-dir",
            str(native_target_dir),
        ],
        cwd=REPO_ROOT,
        env=env,
        check=True,
    )

    wasm_dir = REPO_ROOT / "target" / "wasm32-unknown-unknown" / "release"
    if not skip_wasm:
        print("[bench] Building wasm32-unknown-unknown release modules...", file=sys.stderr)
        subprocess.run(
            [
                "cargo",
                "build",
                "--workspace",
                "--release",
                "--target",
                "wasm32-unknown-unknown",
                "--locked",
            ],
            cwd=REPO_ROOT,
            check=True,
        )

    return native_target_dir / "release", wasm_dir


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(
        description="Run reproducible native & WebAssembly benchmarks for Project Moonwater."
    )
    p.add_argument(
        "--preset",
        choices=sorted(PRESETS.keys()),
        default="quick",
        help="Workload size preset (default: quick).",
    )
    p.add_argument("--seed", type=int, default=20261208, help="Deterministic RNG seed.")
    p.add_argument("--warmup", type=int, default=None, help="Override warmup repetitions.")
    p.add_argument("--reps", type=int, default=None, help="Override timed repetitions.")
    p.add_argument(
        "--native-opt-level",
        choices=["z", "s", "2", "3"],
        default="z",
        help="Cargo opt-level for native release binaries (default: z, matching workspace Cargo.toml).",
    )
    p.add_argument(
        "--skip-build",
        action="store_true",
        help="Reuse existing release binaries / WASM artifacts without running cargo build.",
    )
    p.add_argument("--skip-wasm", action="store_true", help="Skip WebAssembly benchmarks.")
    p.add_argument(
        "--compare-references",
        action="store_true",
        help="Also benchmark pure-Python stdlib baselines and `seqkit -j 1` (if installed).",
    )
    p.add_argument(
        "--only",
        type=str,
        default=None,
        help="Comma-separated subset of suites: bed-merge,bed-stats,gzip-decompress,seq-detect,seq-filter,seq-kmer,seq-qual,seq-revcomp,seq-stats,recipes.",
    )
    p.add_argument("--out", type=Path, default=None, help="Write full JSON report to this path.")
    p.add_argument(
        "--markdown", type=Path, default=None, help="Write Markdown table report to this path."
    )
    p.add_argument(
        "--apply-to-manifests",
        action="store_true",
        help="Write measured catalogBenchmarks directly into matching crates/*/moonwater-tool.json files.",
    )
    p.add_argument(
        "--apply-from",
        type=Path,
        default=None,
        help="Apply catalogBenchmarks from a previously saved JSON report without re-running benchmarks.",
    )
    return p.parse_args()


def main() -> int:
    args = parse_args()

    if args.apply_from is not None:
        saved = json.loads(args.apply_from.read_text(encoding="utf-8"))
        catalog_benchmarks = saved.get("catalogBenchmarks")
        if not isinstance(catalog_benchmarks, dict) or not catalog_benchmarks:
            raise RuntimeError(f"no catalogBenchmarks found in {args.apply_from}")
        updated = apply_catalog_benchmarks(catalog_benchmarks)
        for path in updated:
            print(f"[bench] Updated {path.relative_to(REPO_ROOT)}")
        print(
            "[bench] Next: commit and open a PR — .github/workflows/seal.yml will automatically re-seal the catalog."
        )
        return 0

    cfg = dict(PRESETS[args.preset])
    warmup = args.warmup if args.warmup is not None else cfg["warmup"]
    wasm_warmup = args.warmup if args.warmup is not None else cfg["wasm_warmup"]
    reps = args.reps if args.reps is not None else cfg["reps"]

    selected = (
        {s.strip() for s in args.only.split(",") if s.strip()}
        if args.only
        else {
            "bed-merge",
            "bed-stats",
            "gzip-decompress",
            "seq-detect",
            "seq-filter",
            "seq-kmer",
            "seq-qual",
            "seq-revcomp",
            "seq-stats",
            "recipes",
        }
    )

    if args.skip_build:
        native_dir = (
            REPO_ROOT / "target" / "release"
            if args.native_opt_level == "z"
            else REPO_ROOT / "target" / f"bench-opt-{args.native_opt_level}" / "release"
        )
        wasm_dir = REPO_ROOT / "target" / "wasm32-unknown-unknown" / "release"
    else:
        native_dir, wasm_dir = build_artifacts(args.native_opt_level, args.skip_wasm)

    provenance = collect_provenance(args.native_opt_level)

    with tempfile.TemporaryDirectory(prefix="moonwater-bench-") as tmp:
        tmp_dir = Path(tmp)
        print(f"[bench] Generating deterministic synthetic workloads ({args.preset})...", file=sys.stderr)
        fastq_path = tmp_dir / "short_reads.fq"
        fasta_path = tmp_dir / "contigs.fa"
        fastq_meta = generate_fastq(fastq_path, cfg["fastq_reads"], args.seed)
        fasta_meta = generate_fasta(fasta_path, cfg["fasta_contigs"], args.seed + 1)

        kmer_skewed_path = tmp_dir / "skewed_reads.fq"
        kmer_skewed_meta = (
            generate_skewed_fastq(kmer_skewed_path, cfg["kmer_skewed_reads"], args.seed + 3)
            if "seq-kmer" in selected
            else {}
        )

        bed_unsorted_path = tmp_dir / "intervals_unsorted.bed"
        bed_sorted_path = tmp_dir / "intervals_sorted.bed"
        if selected & {"bed-merge", "bed-stats", "gzip-decompress", "recipes"}:
            bed_unsorted_meta, bed_sorted_meta = generate_bed_pair(
                bed_unsorted_path, bed_sorted_path, cfg["bed_intervals"], args.seed + 4
            )
        else:
            bed_unsorted_meta, bed_sorted_meta = {}, {}

        gzip_fastq_path = tmp_dir / "short_reads.fq.gz"
        bgzf_bed_path = tmp_dir / "intervals_unsorted.bed.gz"
        if "gzip-decompress" in selected:
            fastq_raw_len = _compress_file_gzip(fastq_path, gzip_fastq_path, compresslevel=6)
            gzip_fastq_meta = {
                "records": fastq_meta["records"],
                "bases": fastq_raw_len,
                "bytes": gzip_fastq_path.stat().st_size,
            }
            bgzf_bed_meta = generate_bgzf(
                bgzf_bed_path,
                bed_unsorted_path.read_bytes(),
                records=bed_unsorted_meta["records"],
            )
        else:
            gzip_fastq_meta = {}
            bgzf_bed_meta = {}

        detect_small_path = tmp_dir / "detect_small.fa"
        detect_small_meta = generate_fasta(detect_small_path, 1, args.seed + 2)
        detect_gz_path = tmp_dir / "detect_small.fa.gz"
        detect_gz_path.write_bytes(gzip.compress(detect_small_path.read_bytes(), mtime=0))
        detect_gz_meta = {"records": 1, "bases": detect_small_meta["bases"], "bytes": detect_gz_path.stat().st_size}

        wasm_fastq_path = tmp_dir / "wasm_reads.fq"
        wasm_fasta_path = tmp_dir / "wasm_contigs.fa"
        wasm_kmer_skewed_path = tmp_dir / "wasm_skewed_reads.fq"
        wasm_bed_unsorted_path = tmp_dir / "wasm_intervals_unsorted.bed"
        wasm_bed_sorted_path = tmp_dir / "wasm_intervals_sorted.bed"
        wasm_gzip_fastq_path = tmp_dir / "wasm_reads.fq.gz"
        wasm_bgzf_bed_path = tmp_dir / "wasm_intervals_unsorted.bed.gz"
        if not args.skip_wasm:
            wasm_fastq_meta = generate_fastq(wasm_fastq_path, cfg["wasm_fastq_reads"], args.seed + 10)
            wasm_fasta_meta = generate_fasta(wasm_fasta_path, cfg["wasm_fasta_contigs"], args.seed + 11)
            wasm_kmer_skewed_meta = (
                generate_skewed_fastq(
                    wasm_kmer_skewed_path, cfg["wasm_kmer_skewed_reads"], args.seed + 12
                )
                if "seq-kmer" in selected
                else {}
            )
            if selected & {"bed-merge", "bed-stats", "gzip-decompress"}:
                wasm_bed_unsorted_meta, wasm_bed_sorted_meta = generate_bed_pair(
                    wasm_bed_unsorted_path,
                    wasm_bed_sorted_path,
                    cfg["wasm_bed_intervals"],
                    args.seed + 13,
                )
            else:
                wasm_bed_unsorted_meta, wasm_bed_sorted_meta = {}, {}
            if "gzip-decompress" in selected:
                wasm_fastq_raw, wasm_gz_fastq_records = _slice_complete_fastq(
                    wasm_fastq_path.read_bytes(), WASM_GZIP_MAX_RAW_BYTES
                )
                wasm_gzip_fastq_path.write_bytes(
                    gzip.compress(wasm_fastq_raw, compresslevel=6, mtime=0)
                )
                wasm_gzip_fastq_meta = {
                    "records": wasm_gz_fastq_records,
                    "bases": len(wasm_fastq_raw),
                    "bytes": wasm_gzip_fastq_path.stat().st_size,
                }
                wasm_bed_raw, wasm_bgzf_bed_records = _slice_complete_lines(
                    wasm_bed_unsorted_path.read_bytes(), WASM_GZIP_MAX_RAW_BYTES
                )
                wasm_bgzf_bed_meta = generate_bgzf(
                    wasm_bgzf_bed_path,
                    wasm_bed_raw,
                    records=wasm_bgzf_bed_records,
                )
            else:
                wasm_gzip_fastq_meta = {}
                wasm_bgzf_bed_meta = {}
        else:
            wasm_fastq_meta = {}
            wasm_fasta_meta = {}
            wasm_kmer_skewed_meta = {}
            wasm_bed_unsorted_meta = {}
            wasm_bed_sorted_meta = {}
            wasm_gzip_fastq_meta = {}
            wasm_bgzf_bed_meta = {}

        native_results: list[dict[str, Any]] = []
        wasm_results: list[dict[str, Any]] = []

        # --- moonwater.seq-detect ---
        if "seq-detect" in selected:
            bin_detect = native_dir / "moonwater-seq-detect"
            native_results.append(
                bench_native(
                    "seq-detect small FASTA",
                    "moonwater.seq-detect",
                    [str(bin_detect), str(detect_small_path)],
                    detect_small_meta,
                    bin_detect,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="Startup-dominated: O(1) prefix inspection is microseconds; wall time reflects OS process spawn.",
                )
            )
            native_results.append(
                bench_native(
                    "seq-detect large FASTA",
                    "moonwater.seq-detect",
                    [str(bin_detect), str(fasta_path)],
                    fasta_meta,
                    bin_detect,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="Startup-dominated: O(1) prefix inspection reads only byte 0 regardless of file size.",
                )
            )
            native_results.append(
                bench_native(
                    "seq-detect gzip magic",
                    "moonwater.seq-detect",
                    [str(bin_detect), str(detect_gz_path)],
                    detect_gz_meta,
                    bin_detect,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="Startup-dominated: inspects only 2-byte gzip magic header.",
                )
            )
            if not args.skip_wasm:
                wasm_detect = wasm_dir / "moonwater_seq_detect_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-detect small FASTA",
                        "moonwater.seq-detect",
                        wasm_detect,
                        detect_small_path,
                        detect_small_meta,
                        {},
                        wasm_warmup,
                        reps,
                        inner_iters=50,
                        note="Sub-microsecond prefix check; end-to-end time is dominated by host-to-WASM buffer copy.",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-detect large FASTA (copy vs core)",
                        "moonwater.seq-detect",
                        wasm_detect,
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {},
                        wasm_warmup,
                        reps,
                        inner_iters=1,
                        note="Copy-dominated: core mw_execute inspects byte 0 in O(1); end-to-end time measures copying the full buffer.",
                    )
                )

        # --- moonwater.seq-stats ---
        if "seq-stats" in selected:
            bin_stats = native_dir / "moonwater-seq-stats"
            native_results.append(
                bench_native(
                    "seq-stats FASTQ",
                    "moonwater.seq-stats",
                    [str(bin_stats), "--format", "fastq", str(fastq_path)],
                    fastq_meta,
                    bin_stats,
                    warmup,
                    reps,
                    check_json_stdout=True,
                )
            )
            native_results.append(
                bench_native(
                    "seq-stats FASTA",
                    "moonwater.seq-stats",
                    [str(bin_stats), "--format", "fasta", str(fasta_path)],
                    fasta_meta,
                    bin_stats,
                    warmup,
                    reps,
                    check_json_stdout=True,
                )
            )
            if not args.skip_wasm:
                wasm_stats = wasm_dir / "moonwater_seq_stats_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-stats FASTQ",
                        "moonwater.seq-stats",
                        wasm_stats,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {"format": "fastq"},
                        wasm_warmup,
                        reps,
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-stats FASTA",
                        "moonwater.seq-stats",
                        wasm_stats,
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {"format": "fasta"},
                        wasm_warmup,
                        reps,
                    )
                )

        # --- moonwater.seq-filter ---
        if "seq-filter" in selected:
            bin_filter = native_dir / "moonwater-seq-filter"
            native_results.append(
                bench_native(
                    "seq-filter FASTQ (len>=120, N<=2)",
                    "moonwater.seq-filter",
                    [
                        str(bin_filter),
                        "--format",
                        "fastq",
                        "--min-length",
                        "120",
                        "--max-n-bases",
                        "2",
                        str(fastq_path),
                    ],
                    fastq_meta,
                    bin_filter,
                    warmup,
                    reps,
                )
            )
            native_results.append(
                bench_native(
                    "seq-filter FASTA (len>=2000, N<=50)",
                    "moonwater.seq-filter",
                    [
                        str(bin_filter),
                        "--format",
                        "fasta",
                        "--min-length",
                        "2000",
                        "--max-n-bases",
                        "50",
                        str(fasta_path),
                    ],
                    fasta_meta,
                    bin_filter,
                    warmup,
                    reps,
                )
            )
            if not args.skip_wasm:
                wasm_filter = wasm_dir / "moonwater_seq_filter_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-filter FASTQ",
                        "moonwater.seq-filter",
                        wasm_filter,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {
                            "format": "fastq",
                            "minLength": 120,
                            "maxLength": 1_000_000_000,
                            "maxNBases": 2,
                            "lineWidth": 0,
                        },
                        wasm_warmup,
                        reps,
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-filter FASTA",
                        "moonwater.seq-filter",
                        wasm_filter,
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {
                            "format": "fasta",
                            "minLength": 2000,
                            "maxLength": 1_000_000_000,
                            "maxNBases": 50,
                            "lineWidth": 0,
                        },
                        wasm_warmup,
                        reps,
                    )
                )

        # --- moonwater.seq-revcomp ---
        if "seq-revcomp" in selected:
            bin_revcomp = native_dir / "moonwater-seq-revcomp"
            native_results.append(
                bench_native(
                    "seq-revcomp FASTQ (DNA)",
                    "moonwater.seq-revcomp",
                    [
                        str(bin_revcomp),
                        "--format",
                        "fastq",
                        "--alphabet",
                        "dna",
                        "--unknown-byte",
                        "reject",
                        str(fastq_path),
                    ],
                    fastq_meta,
                    bin_revcomp,
                    warmup,
                    reps,
                )
            )
            native_results.append(
                bench_native(
                    "seq-revcomp FASTA (DNA)",
                    "moonwater.seq-revcomp",
                    [
                        str(bin_revcomp),
                        "--format",
                        "fasta",
                        "--alphabet",
                        "dna",
                        "--unknown-byte",
                        "reject",
                        str(fasta_path),
                    ],
                    fasta_meta,
                    bin_revcomp,
                    warmup,
                    reps,
                )
            )
            if not args.skip_wasm:
                wasm_revcomp = wasm_dir / "moonwater_seq_revcomp_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-revcomp FASTQ (DNA)",
                        "moonwater.seq-revcomp",
                        wasm_revcomp,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {
                            "format": "fastq",
                            "alphabet": "dna",
                            "unknownBytePolicy": "reject",
                            "lineWidth": 0,
                        },
                        wasm_warmup,
                        reps,
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-revcomp FASTA (DNA)",
                        "moonwater.seq-revcomp",
                        wasm_revcomp,
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {
                            "format": "fasta",
                            "alphabet": "dna",
                            "unknownBytePolicy": "reject",
                            "lineWidth": 0,
                        },
                        wasm_warmup,
                        reps,
                    )
                )

        # --- moonwater.seq-qual ---
        if "seq-qual" in selected:
            bin_qual = native_dir / "moonwater-seq-qual"
            native_results.append(
                bench_native(
                    "seq-qual FASTQ (phred33)",
                    "moonwater.seq-qual",
                    [str(bin_qual), "--encoding", "phred33", str(fastq_path)],
                    fastq_meta,
                    bin_qual,
                    warmup,
                    reps,
                    check_json_stdout=True,
                )
            )
            if not args.skip_wasm:
                wasm_qual = wasm_dir / "moonwater_seq_qual_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-qual FASTQ (phred33)",
                        "moonwater.seq-qual",
                        wasm_qual,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {"encoding": "phred33"},
                        wasm_warmup,
                        reps,
                    )
                )

        # --- moonwater.seq-kmer ---
        if "seq-kmer" in selected:
            bin_kmer = native_dir / "moonwater-seq-kmer"
            native_results.append(
                bench_native(
                    "seq-kmer FASTQ (DNA k=21 canonical)",
                    "moonwater.seq-kmer",
                    [
                        str(bin_kmer),
                        "--format",
                        "fastq",
                        "--alphabet",
                        "dna",
                        "--k",
                        "21",
                        "--canonical",
                        "true",
                        "--ambiguous-base",
                        "skip",
                        "--min-count",
                        "2",
                        str(fastq_path),
                    ],
                    fastq_meta,
                    bin_kmer,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="262 KiB template pool (~250k distinct 21-mers, cache-resident working set).",
                )
            )
            native_results.append(
                bench_native(
                    "seq-kmer FASTQ skewed (~1% error, DNA k=21)",
                    "moonwater.seq-kmer",
                    [
                        str(bin_kmer),
                        "--format",
                        "fastq",
                        "--alphabet",
                        "dna",
                        "--k",
                        "21",
                        "--canonical",
                        "true",
                        "--ambiguous-base",
                        "skip",
                        "--min-count",
                        "2",
                        str(kmer_skewed_path),
                    ],
                    kmer_skewed_meta,
                    bin_kmer,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="Skewed k-mer spectrum (~1% point substitutions generating singleton error 21-mers alongside solid repeats).",
                )
            )
            native_results.append(
                bench_native(
                    "seq-kmer FASTA (DNA k=21 canonical)",
                    "moonwater.seq-kmer",
                    [
                        str(bin_kmer),
                        "--format",
                        "fasta",
                        "--alphabet",
                        "dna",
                        "--k",
                        "21",
                        "--canonical",
                        "true",
                        "--ambiguous-base",
                        "skip",
                        "--min-count",
                        "2",
                        str(fasta_path),
                    ],
                    fasta_meta,
                    bin_kmer,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="262 KiB template pool (~250k distinct 21-mers, cache-resident working set).",
                )
            )
            if not args.skip_wasm:
                wasm_kmer = wasm_dir / "moonwater_seq_kmer_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-kmer FASTQ (DNA k=21 canonical)",
                        "moonwater.seq-kmer",
                        wasm_kmer,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {
                            "alphabet": "dna",
                            "ambiguousBasePolicy": "skip",
                            "canonical": True,
                            "format": "fastq",
                            "k": 21,
                            "minCount": 2,
                        },
                        wasm_warmup,
                        reps,
                        note="262 KiB template pool (~250k distinct 21-mers, cache-resident working set).",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-kmer FASTQ skewed (~1% error, DNA k=21)",
                        "moonwater.seq-kmer",
                        wasm_kmer,
                        wasm_kmer_skewed_path,
                        wasm_kmer_skewed_meta,
                        {
                            "alphabet": "dna",
                            "ambiguousBasePolicy": "skip",
                            "canonical": True,
                            "format": "fastq",
                            "k": 21,
                            "minCount": 2,
                        },
                        wasm_warmup,
                        reps,
                        note="Skewed k-mer spectrum (~1% point substitutions generating singleton error 21-mers alongside solid repeats).",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-kmer FASTA (DNA k=21 canonical)",
                        "moonwater.seq-kmer",
                        wasm_kmer,
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {
                            "alphabet": "dna",
                            "ambiguousBasePolicy": "skip",
                            "canonical": True,
                            "format": "fasta",
                            "k": 21,
                            "minCount": 2,
                        },
                        wasm_warmup,
                        reps,
                        note="262 KiB template pool (~250k distinct 21-mers, cache-resident working set).",
                    )
                )

        # --- moonwater.bed-merge ---
        if "bed-merge" in selected:
            bin_bed_merge = native_dir / "moonwater-bed-merge"
            native_results.append(
                bench_native(
                    "bed-merge unsorted BED3 (d=0)",
                    "moonwater.bed-merge",
                    [str(bin_bed_merge), "--distance", "0", str(bed_unsorted_path)],
                    bed_unsorted_meta,
                    bin_bed_merge,
                    warmup,
                    reps,
                    note="24-chrom clustered BED3 intervals shuffled (full O(N log N) sort + merge).",
                )
            )
            native_results.append(
                bench_native(
                    "bed-merge pre-sorted BED3 (d=0)",
                    "moonwater.bed-merge",
                    [str(bin_bed_merge), "--distance", "0", str(bed_sorted_path)],
                    bed_sorted_meta,
                    bin_bed_merge,
                    warmup,
                    reps,
                    note="Same 24-chrom clustered BED3 intervals pre-sorted in ASCII (chrom, start, end) order.",
                )
            )
            if not args.skip_wasm:
                wasm_bed_merge = wasm_dir / "moonwater_bed_merge_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "bed-merge unsorted BED3 (d=0)",
                        "moonwater.bed-merge",
                        wasm_bed_merge,
                        wasm_bed_unsorted_path,
                        wasm_bed_unsorted_meta,
                        {"distance": 0},
                        wasm_warmup,
                        reps,
                        note="24-chrom clustered BED3 intervals shuffled (full O(N log N) sort + merge).",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "bed-merge pre-sorted BED3 (d=0)",
                        "moonwater.bed-merge",
                        wasm_bed_merge,
                        wasm_bed_sorted_path,
                        wasm_bed_sorted_meta,
                        {"distance": 0},
                        wasm_warmup,
                        reps,
                        note="Same 24-chrom clustered BED3 intervals pre-sorted in ASCII (chrom, start, end) order.",
                    )
                )

        # --- moonwater.bed-stats ---
        if "bed-stats" in selected:
            bin_bed_stats = native_dir / "moonwater-bed-stats"
            native_results.append(
                bench_native(
                    "bed-stats unsorted BED3",
                    "moonwater.bed-stats",
                    [str(bin_bed_stats), str(bed_unsorted_path)],
                    bed_unsorted_meta,
                    bin_bed_stats,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="24-chrom clustered BED3 intervals shuffled (computes exact union mergedBases + discrete lower medianLength).",
                )
            )
            native_results.append(
                bench_native(
                    "bed-stats pre-sorted BED3",
                    "moonwater.bed-stats",
                    [str(bin_bed_stats), str(bed_sorted_path)],
                    bed_sorted_meta,
                    bin_bed_stats,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="Same 24-chrom clustered BED3 intervals pre-sorted in ASCII (chrom, start, end) order.",
                )
            )
            if not args.skip_wasm:
                wasm_bed_stats = wasm_dir / "moonwater_bed_stats_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "bed-stats unsorted BED3",
                        "moonwater.bed-stats",
                        wasm_bed_stats,
                        wasm_bed_unsorted_path,
                        wasm_bed_unsorted_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="24-chrom clustered BED3 intervals shuffled (computes exact union mergedBases + discrete lower medianLength).",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "bed-stats pre-sorted BED3",
                        "moonwater.bed-stats",
                        wasm_bed_stats,
                        wasm_bed_sorted_path,
                        wasm_bed_sorted_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="Same 24-chrom clustered BED3 intervals pre-sorted in ASCII (chrom, start, end) order.",
                    )
                )

        # --- moonwater.gzip-decompress ---
        if "gzip-decompress" in selected:
            bin_gzip = native_dir / "moonwater-gzip-decompress"
            native_results.append(
                bench_native(
                    "gzip-decompress FASTQ (single-member gzip)",
                    "moonwater.gzip-decompress",
                    [str(bin_gzip), str(gzip_fastq_path)],
                    gzip_fastq_meta,
                    bin_gzip,
                    warmup,
                    reps,
                    note="Single-member RFC 1952 gzip (level 6); throughput reported on compressed input bytes.",
                )
            )
            native_results.append(
                bench_native(
                    "gzip-decompress BED3 (multi-member BGZF)",
                    "moonwater.gzip-decompress",
                    [str(bin_gzip), str(bgzf_bed_path)],
                    bgzf_bed_meta,
                    bin_gzip,
                    warmup,
                    reps,
                    note="Multi-member BGZF (64 KiB blocks + 28-byte EOF block); throughput reported on compressed input bytes.",
                )
            )
            if not args.skip_wasm:
                wasm_gzip = wasm_dir / "moonwater_gzip_decompress_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "gzip-decompress FASTQ (single-member gzip)",
                        "moonwater.gzip-decompress",
                        wasm_gzip,
                        wasm_gzip_fastq_path,
                        wasm_gzip_fastq_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="Single-member RFC 1952 gzip (level 6); throughput reported on compressed input bytes (output capped under 10 MiB WASM limit).",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "gzip-decompress BED3 (multi-member BGZF)",
                        "moonwater.gzip-decompress",
                        wasm_gzip,
                        wasm_bgzf_bed_path,
                        wasm_bgzf_bed_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="Multi-member BGZF (64 KiB blocks + 28-byte EOF block); throughput reported on compressed input bytes (output capped under 10 MiB WASM limit).",
                    )
                )

        # --- Multi-step recipes via unified `moonwater` CLI ---
        if "recipes" in selected:
            bin_cli = native_dir / "moonwater"
            native_results.append(
                bench_native(
                    "recipe filter-and-stats (2-step FASTA)",
                    "moonwater.filter-and-stats",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "filter-and-stats.json"),
                        "--input",
                        str(fasta_path),
                    ],
                    fasta_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                )
            )
            native_results.append(
                bench_native(
                    "recipe filter-and-kmer (2-step FASTA)",
                    "moonwater.filter-and-kmer",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "filter-and-kmer.json"),
                        "--input",
                        str(fasta_path),
                    ],
                    fasta_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                )
            )
            native_results.append(
                bench_native(
                    "recipe filter-revcomp-stats (3-step FASTA)",
                    "moonwater.filter-revcomp-stats",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "filter-revcomp-stats.json"),
                        "--input",
                        str(fasta_path),
                    ],
                    fasta_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                )
            )
            native_results.append(
                bench_native(
                    "recipe bed-merge-and-stats (2-step BED3)",
                    "moonwater.bed-merge-and-stats",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "bed-merge-and-stats.json"),
                        "--input",
                        str(bed_unsorted_path),
                    ],
                    bed_unsorted_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                )
            )

        references: list[dict[str, Any]] = []
        if args.compare_references:
            print("[bench] Running optional reference baselines...", file=sys.stderr)
            references = bench_python_references(
                fastq_path, fastq_meta, fasta_path, fasta_meta, warmup, reps
            )

    report = {
        "schemaVersion": "1",
        "preset": args.preset,
        "seed": args.seed,
        "provenance": provenance,
        "native": native_results,
        "wasm": wasm_results,
        "references": references,
        "catalogBenchmarks": build_catalog_snippets(
            provenance, native_results, wasm_results, args.preset
        ),
    }

    md = render_markdown(report)
    print(md)

    if args.out is not None:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"[bench] Wrote JSON report to {args.out}", file=sys.stderr)
    if args.markdown is not None:
        args.markdown.parent.mkdir(parents=True, exist_ok=True)
        args.markdown.write_text(md, encoding="utf-8")
        print(f"[bench] Wrote Markdown report to {args.markdown}", file=sys.stderr)
    if args.apply_to_manifests:
        updated = apply_catalog_benchmarks(report["catalogBenchmarks"])
        for path in updated:
            print(f"[bench] Updated {path.relative_to(REPO_ROOT)}", file=sys.stderr)
        print(
            "[bench] Next: commit and open a PR — .github/workflows/seal.yml will automatically re-seal the catalog.",
            file=sys.stderr,
        )

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
