#!/usr/bin/env python3
"""v1.7.0 Track 3 cohort & compiled-recipe benchmark harness (Article 9 provenance).

Pure Python 3.10+ stdlib only. Measures wall-clock median/IQR, throughput (MB/s),
exact per-child peak RSS (via `os.wait4`), binary/WASM sizes, and separate
`compile-recipe` build time vs runtime execution latency across:
  - `bcf-to-vcf` & `vcf-to-bcf` vs live `bcftools`
  - `bam-filter`, `bam-redact`, `bam-umi-stats`, `bam-chimeric` vs live `samtools`
  - `bed-liftover`, `mod-pileup-merge`, `allele-concordance`, `mlp-infer`
  - `moonwater compile-recipe` (`native` & `wasm32-wasip1` via `scripts/wasi-runner.mjs`)
    vs unfused `moonwater run-recipe` on `recipes/fastq-qc-bundle.json`
"""

from __future__ import annotations

import argparse
import datetime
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


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _bgzf_block(payload: bytes) -> bytes:
    comp = zlib.compressobj(level=6, method=zlib.DEFLATED, wbits=-15)
    body = comp.compress(payload) + comp.flush()
    bsize = 18 + len(body) + 8 - 1
    header = struct.pack("<BBBBIBBHHBBH", 0x1F, 0x8B, 0x08, 0x04, 0, 0, 255, 6, 66, 67, 2, bsize)
    crc = zlib.crc32(payload) & 0xFFFFFFFF
    return header + body + struct.pack("<II", crc, len(payload))


def _encode_seq(seq: str) -> bytes:
    lut = {"A": 1, "C": 2, "G": 4, "T": 8, "N": 15}
    out = bytearray()
    for i in range(0, len(seq), 2):
        hi = lut[seq[i]]
        lo = lut[seq[i + 1]] if i + 1 < len(seq) else 0
        out.append((hi << 4) | lo)
    return bytes(out)


def build_bam(seed: int, n_reads: int) -> tuple[bytes, bytes]:
    rng = random.Random(seed)
    chroms = [("chr1", 2_000_000), ("chr2", 2_000_000), ("chr3", 2_000_000), ("chr4", 2_000_000)]
    hdr = "@HD\tVN:1.6\tSO:coordinate\n" + "".join(f"@SQ\tSN:{c}\tLN:{l}\n" for c, l in chroms)
    hdr_b = hdr.encode("ascii")
    raw = bytearray(b"BAM\x01")
    raw.extend(struct.pack("<I", len(hdr_b)))
    raw.extend(hdr_b)
    raw.extend(struct.pack("<I", len(chroms)))
    for c, l in chroms:
        cb = c.encode("ascii") + b"\x00"
        raw.extend(struct.pack("<I", len(cb)))
        raw.extend(cb)
        raw.extend(struct.pack("<I", l))

    bases = "ACGT"
    qual_b = bytes([35] * 100)
    for i in range(n_reads):
        rid = i % 4
        pos = (i * 150) % 1_900_000
        mapq = 60 if i % 5 != 0 else 10
        flag = 0 if i % 2 == 0 else 16
        seq = "".join(bases[(i + j + rng.randint(0, 3)) & 3] for j in range(100))
        qname = f"read_{i:06d}\x00".encode("ascii")
        cigar = struct.pack("<I", (100 << 4) | CIGAR_M)
        umi = f"ACGT{bases[(i // 4) & 3]}{bases[(i // 16) & 3]}-TGCA{bases[(i // 2) & 3]}{bases[(i // 8) & 3]}"
        aux = b"RXZ" + umi.encode("ascii") + b"\x00"
        if i % 50 == 0:
            partner_c = chroms[(rid + 1) % 4][0]
            sa = f"{partner_c},{pos + 100},+,50S50M,60,0;\x00".encode("ascii")
            aux += b"SAZ" + sa
        fixed = struct.pack("<iiBBHHHIiii", rid, pos, len(qname), mapq, 4681, 1, flag, 100, -1, -1, 0)
        rec = fixed + qname + cigar + _encode_seq(seq) + qual_b + aux
        raw.extend(struct.pack("<I", len(rec)))
        raw.extend(rec)

    blocks = bytearray()
    for off in range(0, len(raw), 65280):
        blocks.extend(_bgzf_block(bytes(raw[off : off + 65280])))
    blocks.extend(BGZF_EOF_BLOCK)

    genes = []
    for g in range(400):
        c = chroms[g % 4][0]
        s = g * 4500
        genes.append(f"{c}\t{s}\t{s + 3000}\tGENE_{g:03d}\t0\t+\n")
    return bytes(blocks), "".join(genes).encode("ascii")


def build_vcf(seed: int, n_vars: int) -> bytes:
    rng = random.Random(seed)
    lines = [
        "##fileformat=VCFv4.2",
        "##contig=<ID=chr1,length=2000000>",
        "##contig=<ID=chr2,length=2000000>",
        "##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">",
        "##INFO=<ID=AF,Number=A,Type=Float,Description=\"Allele Frequency\">",
        "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">",
        "##FORMAT=<ID=DP,Number=1,Type=Integer,Description=\"Read Depth\">",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\tS3\tS4",
    ]
    gts = ("0/0", "0/1", "1/1", "./.")
    bases = ("A", "C", "G", "T")
    for i in range(n_vars):
        chrom = "chr1" if i % 2 == 0 else "chr2"
        pos = (i // 2) * 10 + 1
        ref = bases[i & 3]
        alt = bases[(i + 1) & 3]
        dp = 20 + (i % 80)
        af = f"{(i % 99 + 1) / 100.0:.2f}"
        samples = "\t".join(f"{gts[(i + s + rng.randint(0, 1)) & 3]}:{dp + s}" for s in range(4))
        lines.append(f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t{30 + (i % 60)}\tPASS\tDP={dp};AF={af}\tGT:DP\t{samples}")
    return ("\n".join(lines) + "\n").encode("ascii")


def build_chain_and_bed(n_iv: int) -> tuple[bytes, bytes]:
    chains = [
        "chain 100000 chr1 2000000 + 0 1500000 chr1 2000000 + 5000 1506000 1",
        "500000\t1000\t2000",
        "500000\t1000\t1000",
        "498000",
        "",
    ]
    beds = []
    for i in range(n_iv):
        s = (i * 250) % 1_400_000
        beds.append(f"chr1\t{s}\t{s + 100}\tiv_{i}\t0\t+\n")
    return "\n".join(chains).encode("ascii"), "".join(beds).encode("ascii")


def build_pileups(n_sites: int) -> tuple[bytes, bytes]:
    left = []
    right = []
    for i in range(n_sites):
        pos = i * 5 + 10
        left.append(f"chr1\t{pos}\t{pos + 1}\t0.500000\t10\t5\t5\t+\n")
        pos2 = (i * 5 + 10) if i % 2 == 0 else (i * 5 + 12)
        right.append(f"chr1\t{pos2}\t{pos2 + 1}\t0.750000\t8\t6\t2\t+\n")
    return "".join(left).encode("ascii"), "".join(right).encode("ascii")


def build_allele_counts(seed: int, n_snps: int) -> tuple[bytes, bytes]:
    rng = random.Random(seed)
    def mk(is_b: bool) -> bytes:
        sites = []
        for i in range(n_snps):
            depth = 60
            alt = 30 if (i % 3 == 0) else (58 if i % 3 == 1 else 2)
            if is_b and i % 17 == 0:
                alt = max(0, min(60, alt + rng.randint(-4, 4)))
            sites.append(
                {
                    "alt": "C",
                    "altCount": alt,
                    "altFraction": f"{alt / depth:.6f}",
                    "chrom": "chr1",
                    "depth": depth,
                    "pos": (i + 1) * 100,
                    "ref": "A",
                    "refCount": depth - alt,
                }
            )
        return (
            json.dumps(
                {"alignedReads": n_snps * 60, "eligibleReads": n_snps * 60, "sites": sites},
                separators=(",", ":"),
                sort_keys=True,
            )
            + "\n"
        ).encode("utf-8")
    return mk(False), mk(True)


def build_mlp(seed: int, n_samples: int) -> tuple[bytes, bytes, str]:
    rng = random.Random(seed)
    def pack_f32(vals: list[float]) -> bytes:
        return struct.pack(f"<{len(vals)}f", *vals)
    specs = [
        ("fc1.weight", [64, 128], [rng.uniform(-0.2, 0.2) for _ in range(64 * 128)]),
        ("fc1.bias", [64], [rng.uniform(-0.05, 0.05) for _ in range(64)]),
        ("ln1.weight", [64], [rng.uniform(0.8, 1.2) for _ in range(64)]),
        ("ln1.bias", [64], [rng.uniform(-0.05, 0.05) for _ in range(64)]),
        ("fc2.weight", [8, 64], [rng.uniform(-0.2, 0.2) for _ in range(8 * 64)]),
        ("fc2.bias", [8], [rng.uniform(-0.05, 0.05) for _ in range(8)]),
    ]
    header: dict[str, Any] = {}
    payload = bytearray()
    for name, shape, vals in specs:
        start = len(payload)
        payload.extend(pack_f32(vals))
        header[name] = {"dtype": "F32", "shape": shape, "data_offsets": [start, len(payload)]}
    hb = json.dumps(header, separators=(",", ":"), sort_keys=True).encode("utf-8")
    model = struct.pack("<Q", len(hb)) + hb + bytes(payload)
    rows = ["sample_id\t" + "\t".join(f"f{j}" for j in range(128))]
    for s in range(n_samples):
        rows.append(f"s{s}\t" + "\t".join(f"{rng.uniform(-1.0, 1.0):.4f}" for _ in range(128)))
    cfg = json.dumps(
        {
            "format": "tsv",
            "layers": [
                {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
                {"type": "layer_norm", "weight": "ln1.weight", "bias": "ln1.bias", "eps": 1e-5},
                {"type": "activation", "fn": "gelu"},
                {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"},
            ],
            "outputActivation": "softmax",
        },
        separators=(",", ":"),
    )
    return model, ("\n".join(rows) + "\n").encode("ascii"), cfg


def build_fastq(seed: int, n_reads: int) -> bytes:
    rng = random.Random(seed)
    bases = "ACGT"
    chunks = []
    for i in range(n_reads):
        seq = "".join(bases[(i + j + rng.randint(0, 3)) & 3] for j in range(150))
        qual = "I" * 150
        chunks.append(f"@read_{i}\n{seq}\n+\n{qual}\n")
    return "".join(chunks).encode("ascii")


_SPAWNER_SCRIPT = r"""
import hashlib, json, os, sys, time
for line in sys.stdin:
    req = json.loads(line)
    cmd = req["cmd"]
    stdin_path = req.get("stdin")
    capture_hash = req.get("captureHash", False)
    in_fd = os.open(stdin_path, os.O_RDONLY) if stdin_path else os.open(os.devnull, os.O_RDONLY)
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
    if capture_hash:
        h = hashlib.sha256()
        while True:
            chunk = os.read(out_r, 65536)
            if not chunk:
                break
            h.update(chunk)
        os.close(out_r)
        out_sha = h.hexdigest()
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
    sys.stdout.write(json.dumps({
        "rc": rc,
        "elapsedMs": elapsed_ms,
        "maxRssBytes": ru.ru_maxrss * 1024,
        "stdoutSha256": out_sha,
        "stderr": b"".join(err_chunks).decode("utf-8", errors="replace") if rc != 0 else "",
    }) + "\n")
    sys.stdout.flush()
"""


class _CleanSpawner:
    """Minimal persistent `python3 -I -S` spawner started before workload allocation."""

    def __init__(self) -> None:
        self._proc: subprocess.Popen[str] | None = None

    def __enter__(self) -> "_CleanSpawner":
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

    def run(self, cmd: list[str], stdin_path: Path | None, capture_hash: bool) -> dict[str, Any]:
        assert self._proc is not None and self._proc.stdin is not None and self._proc.stdout is not None
        self._proc.stdin.write(
            json.dumps(
                {
                    "cmd": [shutil.which(cmd[0]) or cmd[0], *cmd[1:]],
                    "stdin": str(stdin_path) if stdin_path is not None else None,
                    "captureHash": capture_hash,
                }
            )
            + "\n"
        )
        self._proc.stdin.flush()
        return json.loads(self._proc.stdout.readline())


def measure_cmd(
    cmd: list[str],
    *,
    input_bytes: int,
    warmup: int,
    reps: int,
    stdin_path: Path | None = None,
    capture_stdout_hash: bool = False,
    spawner: _CleanSpawner | None = None,
) -> dict[str, Any]:
    last_sha = ""
    samples_ms: list[float] = []
    rss_bytes: list[int] = []
    for r in range(warmup + reps):
        if spawner is not None:
            resp = spawner.run(cmd, stdin_path, capture_stdout_hash and r == 0)
            if resp["rc"] != 0:
                raise RuntimeError(f"Command failed rc={resp['rc']}: {' '.join(cmd)}\nstderr={resp['stderr']}")
            elapsed_ms = float(resp["elapsedMs"])
            rss = int(resp["maxRssBytes"])
            if resp["stdoutSha256"]:
                last_sha = resp["stdoutSha256"]
        else:
            stdin_fh = open(stdin_path, "rb") if stdin_path is not None else subprocess.DEVNULL
            out_target = subprocess.PIPE if capture_stdout_hash and r == 0 else subprocess.DEVNULL
            try:
                t0 = time.perf_counter_ns()
                proc = subprocess.Popen(cmd, stdin=stdin_fh, stdout=out_target, stderr=subprocess.PIPE)
                out_data = proc.stdout.read() if (out_target == subprocess.PIPE and proc.stdout is not None) else b""
                err_data = proc.stderr.read() if proc.stderr is not None else b""
                _, status, ru = os.wait4(proc.pid, 0)
                elapsed_ms = (time.perf_counter_ns() - t0) / 1_000_000.0
                exit_code = os.waitstatus_to_exitcode(status)
                if exit_code != 0:
                    raise RuntimeError(f"Command failed rc={exit_code}: {' '.join(cmd)}\nstderr={err_data.decode(errors='replace')}")
                if out_target == subprocess.PIPE:
                    last_sha = sha256_hex(out_data)
                rss = ru.ru_maxrss * 1024
            finally:
                if stdin_path is not None:
                    stdin_fh.close()
        if r >= warmup:
            samples_ms.append(round(elapsed_ms, 4))
            rss_bytes.append(rss)
    med_ms = statistics.median(samples_ms)
    s_sorted = sorted(samples_ms)
    q1 = s_sorted[len(s_sorted) // 4]
    q3 = s_sorted[(len(s_sorted) * 3) // 4]
    throughput = (input_bytes / (1024 * 1024)) / (med_ms / 1000.0) if med_ms > 0 else 0.0
    return {
        "samplesMs": samples_ms,
        "medianMs": round(med_ms, 4),
        "iqrMs": round(q3 - q1, 4),
        "minMs": min(samples_ms),
        "maxMs": max(samples_ms),
        "throughputMBs": round(throughput, 2),
        "medianPeakRssBytes": int(statistics.median(rss_bytes)),
        "maxPeakRssBytes": max(rss_bytes),
        "stdoutSha256": last_sha or None,
    }


def probe_version(cmd: list[str]) -> str:
    try:
        p = subprocess.run(cmd, capture_output=True, check=False)
        text = (p.stdout + p.stderr).decode("utf-8", errors="replace")
        line = text.splitlines()
        return line[0].strip() if line else "unknown"
    except FileNotFoundError:
        return "absent"


def gather_provenance(native_dir: Path, wasm_dir: Path) -> dict[str, Any]:
    cpu_model = "unknown"
    ram_gib = 0.0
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
        "arch": platform.machine(),
        "cpuModel": cpu_model,
        "logicalCpus": os.cpu_count() or 1,
        "ramGiB": ram_gib,
        "rustc": probe_version(["rustc", "--version"]),
        "node": probe_version(["node", "--version"]),
        "python": f"Python {platform.python_version()}",
        "samtools": probe_version(["samtools", "--version"]),
        "bcftools": probe_version(["bcftools", "--version"]),
        "liftOver": probe_version(["liftOver"]) if shutil.which("liftOver") else "absent",
        "nativeDir": str(native_dir),
        "wasmDir": str(wasm_dir),
        "peakRssMethod": "posix_spawn via clean python3 -I -S spawner + Linux wait4(ru_maxrss)",
    }


def render_markdown(report: dict[str, Any]) -> str:
    prov = report["provenance"]
    lines = [
        f"# Moonwater `v1.7.0` Cohort & Compiled-Recipe Benchmarks (`{report['preset']}`)",
        "",
        f"- **Preset:** `{report['preset']}` (seed `{report['seed']}`, warmup={report['warmup']}, reps={report['reps']})",
        f"- **Recorded at:** `{prov['recordedAt']}` (git `{prov['gitCommit']}`)",
        f"- **Machine:** {prov['cpuModel']} ({prov['logicalCpus']} logical CPUs, {prov['ramGiB']} GiB RAM), {prov['os']}",
        f"- **Toolchain:** `{prov['rustc']}`; Node `{prov['node']}`; `{prov['python']}`",
        f"- **External refs:** `{prov['samtools']}`; `{prov['bcftools']}`; `liftOver`: `{prov['liftOver']}`",
        f"- **Peak RSS method:** {prov.get('peakRssMethod', 'wait4(ru_maxrss)')}",
        "",
        "> **Honesty note:** Benchmark rows labeled `scan-floor ref` run `samtools view -c` purely as an I/O/BGZF decoding lower bound because `samtools` does not implement SplitMix64 PHI redaction, duplex UMI grouping, or gene-annotated chimeric breakpoint extraction. Compile times for `compile-recipe` are reported separately from steady-state execution latency. Native `wait4(ru_maxrss)` uses a clean `python3 -I -S` spawner floor (~9 MiB).",
        "",
        "## 1. Cohort Native Benchmarks vs Live External Baselines",
        "",
        "| Label | Tool / Ref | Input (MB) | Median (ms) | IQR (ms) | Throughput (MB/s) | Peak RSS (MiB) | Bin (KiB) | `.wasm` (KiB) |",
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for r in report["cohortBenchmarks"]:
        bin_k = f"{r['binaryBytes'] / 1024:.1f}" if r.get("binaryBytes") else "n/a"
        wasm_k = f"{r['wasmBytes'] / 1024:.1f}" if r.get("wasmBytes") else "n/a"
        lines.append(
            f"| {r['label']} | `{r['actor']}` | {r['inputBytes'] / (1024*1024):.2f} | {r['medianMs']:.2f} | {r['iqrMs']:.2f} | {r['throughputMBs']:.2f} | {r['medianPeakRssBytes'] / (1024*1024):.1f} | {bin_k} | {wasm_k} |"
        )
    lines.extend(
        [
            "",
            "## 2. `compile-recipe` (`native` & `wasm32-wasip1`) vs Unfused `run-recipe` (`recipes/fastq-qc-bundle.json`)",
            "",
            "| Mode | Compile (s) | Input (MB) | Exec Median (ms) | IQR (ms) | Throughput (MB/s) | Peak RSS (MiB) | Artifact (KiB) | Output SHA-256 Match |",
            "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |",
        ]
    )
    for r in report["compiledRecipeBenchmarks"]:
        comp_s = f"{r['compileSeconds']:.2f}" if r.get("compileSeconds") is not None else "n/a"
        art_k = f"{r['artifactBytes'] / 1024:.1f}" if r.get("artifactBytes") else "n/a"
        lines.append(
            f"| `{r['mode']}` | {comp_s} | {r['inputBytes'] / (1024*1024):.2f} | {r['medianMs']:.2f} | {r['iqrMs']:.2f} | {r['throughputMBs']:.2f} | {r['medianPeakRssBytes'] / (1024*1024):.1f} | {art_k} | `{r['parityMatch']}` (`{r['stdoutSha256'][:12]}`) |"
        )
    lines.append("")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--preset", choices=("quick", "standard"), default="quick")
    ap.add_argument("--native-dir", default="target/release")
    ap.add_argument("--wasm-dir", default="target/wasm32-unknown-unknown/release")
    ap.add_argument("--out-json", required=True)
    ap.add_argument("--out-md", required=True)
    args = ap.parse_args(argv)

    native_dir = Path(args.native_dir)
    wasm_dir = Path(args.wasm_dir)
    cli_bin = native_dir / "moonwater"
    seed = 20261220
    avail_cpus = max(1, os.cpu_count() or 1)
    hts_extra = max(0, avail_cpus - 1)
    if args.preset == "quick":
        n_reads, n_vars, n_iv, n_sites, n_snps, n_mlp, n_fq, warmup, reps = 10000, 5000, 5000, 5000, 500, 200, 10000, 1, 5
    else:
        n_reads, n_vars, n_iv, n_sites, n_snps, n_mlp, n_fq, warmup, reps = 40000, 20000, 20000, 20000, 2000, 1000, 40000, 2, 7

    prov = gather_provenance(native_dir, wasm_dir)
    cohort: list[dict[str, Any]] = []
    compiled_rows: list[dict[str, Any]] = []

    def bin_sz(name: str) -> int | None:
        p = native_dir / name
        return p.stat().st_size if p.is_file() else None

    def wasm_sz(name: str) -> int | None:
        p = wasm_dir / name
        return p.stat().st_size if p.is_file() else None

    with _CleanSpawner() as spawner, tempfile.TemporaryDirectory(prefix="mw-v170-bench-") as td:
        work = Path(td)
        bam_b, genes_b = build_bam(seed, n_reads)
        bam_p = work / "reads.bam"
        genes_p = work / "genes.bed"
        bam_p.write_bytes(bam_b)
        genes_p.write_bytes(genes_b)

        vcf_b = build_vcf(seed, n_vars)
        vcf_p = work / "cohort.vcf"
        vcf_p.write_bytes(vcf_b)
        bcf_p = work / "cohort.bcf"
        subprocess.run([str(native_dir / "moonwater-vcf-to-bcf"), "--in", str(vcf_p), "--out", str(bcf_p)], check=True)
        bcf_sz = bcf_p.stat().st_size

        chain_b, bed_b = build_chain_and_bed(n_iv)
        chain_p = work / "hg19ToHg38.chain"
        bed_p = work / "iv.bed"
        chain_p.write_bytes(chain_b)
        bed_p.write_bytes(bed_b)

        lp_b, rp_b = build_pileups(n_sites)
        lp_p = work / "left.bed"
        rp_p = work / "right.bed"
        lp_p.write_bytes(lp_b)
        rp_p.write_bytes(rp_b)

        ac_a, ac_b = build_allele_counts(seed, n_snps)
        ac_ap = work / "sample_a.json"
        ac_bp = work / "sample_b.json"
        ac_ap.write_bytes(ac_a)
        ac_bp.write_bytes(ac_b)

        mlp_m, mlp_f, mlp_cfg = build_mlp(seed, n_mlp)
        mlp_mp = work / "mlp.safetensors"
        mlp_fp = work / "mlp.tsv"
        mlp_mp.write_bytes(mlp_m)
        mlp_fp.write_bytes(mlp_f)

        fq_b = build_fastq(seed, n_fq)
        fq_p = work / "reads.fq"
        fq_p.write_bytes(fq_b)

        def add_row(label: str, actor: str, cmd: list[str], in_bytes: int, b_name: str | None = None, w_name: str | None = None, stdin_path: Path | None = None) -> None:
            m = measure_cmd(cmd, input_bytes=in_bytes, warmup=warmup, reps=reps, stdin_path=stdin_path, spawner=spawner)
            cohort.append({
                "label": label, "actor": actor, "inputBytes": in_bytes,
                "binaryBytes": bin_sz(b_name) if b_name else None,
                "wasmBytes": wasm_sz(w_name) if w_name else None,
                **m,
            })

        # VCF <-> BCF vs bcftools (1T and adaptive auto / multi-thread)
        add_row("vcf-to-bcf (1T, 4-sample VCFv4.2 -> BCFv2.2)", "moonwater-vcf-to-bcf", [str(native_dir / "moonwater-vcf-to-bcf"), "--threads", "1", "--in", str(vcf_p)], len(vcf_b), "moonwater-vcf-to-bcf", "moonwater_vcf_to_bcf_wasm.wasm")
        add_row(f"vcf-to-bcf (auto/{avail_cpus}T, 4-sample VCFv4.2 -> BCFv2.2)", "moonwater-vcf-to-bcf", [str(native_dir / "moonwater-vcf-to-bcf"), "--threads", "auto", "--in", str(vcf_p)], len(vcf_b), "moonwater-vcf-to-bcf", "moonwater_vcf_to_bcf_wasm.wasm")
        if shutil.which("bcftools"):
            add_row("vcf-to-bcf baseline (1T, `bcftools view -O b`)", "bcftools 1.19", ["bcftools", "view", "-O", "b", str(vcf_p)], len(vcf_b))
            if hts_extra > 0:
                add_row(f"vcf-to-bcf baseline ({avail_cpus}T, `bcftools view -O b --threads {hts_extra}`)", "bcftools 1.19", ["bcftools", "view", "-O", "b", "--threads", str(hts_extra), str(vcf_p)], len(vcf_b))
        add_row("bcf-to-vcf (1T, BCFv2.2 -> VCFv4.2)", "moonwater-bcf-to-vcf", [str(native_dir / "moonwater-bcf-to-vcf"), "--threads", "1", "--in", str(bcf_p)], bcf_sz, "moonwater-bcf-to-vcf", "moonwater_bcf_to_vcf_wasm.wasm")
        add_row(f"bcf-to-vcf (auto/{avail_cpus}T, BCFv2.2 -> VCFv4.2)", "moonwater-bcf-to-vcf", [str(native_dir / "moonwater-bcf-to-vcf"), "--threads", "auto", "--in", str(bcf_p)], bcf_sz, "moonwater-bcf-to-vcf", "moonwater_bcf_to_vcf_wasm.wasm")
        if shutil.which("bcftools"):
            add_row("bcf-to-vcf baseline (1T, `bcftools view -O v`)", "bcftools 1.19", ["bcftools", "view", "-O", "v", str(bcf_p)], bcf_sz)
            if hts_extra > 0:
                add_row(f"bcf-to-vcf baseline ({avail_cpus}T, `bcftools view -O v --threads {hts_extra}`)", "bcftools 1.19", ["bcftools", "view", "-O", "v", "--threads", str(hts_extra), str(bcf_p)], bcf_sz)

        # BAM read-only QC scan paired beside samtools view -c scan floor
        add_row("bam-stats (1T, read-only BAM QC)", "moonwater-bam-stats", [str(native_dir / "moonwater-bam-stats"), "--threads", "1", str(bam_p)], len(bam_b), "moonwater-bam-stats", "moonwater_bam_stats_wasm.wasm")
        add_row(f"bam-stats (auto/{avail_cpus}T, read-only BAM QC)", "moonwater-bam-stats", [str(native_dir / "moonwater-bam-stats"), "--threads", "auto", str(bam_p)], len(bam_b), "moonwater-bam-stats", "moonwater_bam_stats_wasm.wasm")
        if shutil.which("samtools"):
            add_row("BAM scan-floor ref (1T, `samtools view -c`)", "samtools 1.19.2", ["samtools", "view", "-c", str(bam_p)], len(bam_b))
            if hts_extra > 0:
                add_row(f"BAM scan-floor ref ({avail_cpus}T, `samtools view -c -@ {hts_extra}`)", "samtools 1.19.2", ["samtools", "view", "-c", "-@", str(hts_extra), str(bam_p)], len(bam_b))

        # BAM filter vs samtools view -b
        add_row("bam-filter (1T, MAPQ>=20, primary)", "moonwater-bam-filter", [str(native_dir / "moonwater-bam-filter"), "--threads", "1", "--min-mapq", "20", "--exclude-flags", "2308", str(bam_p)], len(bam_b), "moonwater-bam-filter", "moonwater_bam_filter_wasm.wasm")
        add_row(f"bam-filter (auto/{avail_cpus}T, MAPQ>=20, primary)", "moonwater-bam-filter", [str(native_dir / "moonwater-bam-filter"), "--threads", "auto", "--min-mapq", "20", "--exclude-flags", "2308", str(bam_p)], len(bam_b), "moonwater-bam-filter", "moonwater_bam_filter_wasm.wasm")
        if shutil.which("samtools"):
            add_row("bam-filter baseline (1T, `samtools view -b -q 20 -F 2308`)", "samtools 1.19.2", ["samtools", "view", "-b", "-q", "20", "-F", "2308", str(bam_p)], len(bam_b))
            if hts_extra > 0:
                add_row(f"bam-filter baseline ({avail_cpus}T, `samtools view -b -@ {hts_extra} -q 20 -F 2308`)", "samtools 1.19.2", ["samtools", "view", "-b", "-@", str(hts_extra), "-q", "20", "-F", "2308", str(bam_p)], len(bam_b))

        # BAM redact, UMI stats, and chimeric fusion extraction (no direct samtools equivalent)
        add_row("bam-redact (1T, SplitMix64 headers+qname+seq)", "moonwater-bam-redact", [str(native_dir / "moonwater-bam-redact"), "--threads", "1", "--seed", str(seed), str(bam_p)], len(bam_b), "moonwater-bam-redact", "moonwater_bam_redact_wasm.wasm")
        add_row(f"bam-redact (auto/{avail_cpus}T, SplitMix64 headers+qname+seq)", "moonwater-bam-redact", [str(native_dir / "moonwater-bam-redact"), "--threads", "auto", "--seed", str(seed), str(bam_p)], len(bam_b), "moonwater-bam-redact", "moonwater_bam_redact_wasm.wasm")
        add_row("bam-umi-stats (1T, RX tag family QC)", "moonwater-bam-umi-stats", [str(native_dir / "moonwater-bam-umi-stats"), "--threads", "1", "--umi-tag", "RX", str(bam_p)], len(bam_b), "moonwater-bam-umi-stats", "moonwater_bam_umi_stats_wasm.wasm")
        add_row(f"bam-umi-stats (auto/{avail_cpus}T, RX tag family QC)", "moonwater-bam-umi-stats", [str(native_dir / "moonwater-bam-umi-stats"), "--threads", "auto", "--umi-tag", "RX", str(bam_p)], len(bam_b), "moonwater-bam-umi-stats", "moonwater_bam_umi_stats_wasm.wasm")
        add_row("bam-chimeric (1T, SA x 400 BED6 genes)", "moonwater-bam-chimeric", [str(native_dir / "moonwater-bam-chimeric"), "--threads", "1", "-a", str(bam_p), "-g", str(genes_p)], len(bam_b) + len(genes_b), "moonwater-bam-chimeric", "moonwater_bam_chimeric_wasm.wasm")
        add_row(f"bam-chimeric (auto/{avail_cpus}T, SA x 400 BED6 genes)", "moonwater-bam-chimeric", [str(native_dir / "moonwater-bam-chimeric"), "--threads", "auto", "-a", str(bam_p), "-g", str(genes_p)], len(bam_b) + len(genes_b), "moonwater-bam-chimeric", "moonwater_bam_chimeric_wasm.wasm")

        # Standalone cohort tools without installed external C equivalent
        add_row("bed-liftover (UCSC chain, liftOver absent)", "moonwater-bed-liftover", [str(native_dir / "moonwater-bed-liftover"), "--chains", str(chain_p), "--intervals", str(bed_p)], len(chain_b) + len(bed_b), "moonwater-bed-liftover", "moonwater_bed_liftover_wasm.wasm")
        add_row("mod-pileup-merge (paired 8-col CpG pileups)", "moonwater-mod-pileup-merge", [str(native_dir / "moonwater-mod-pileup-merge"), str(lp_p), str(rp_p)], len(lp_b) + len(rp_b), "moonwater-mod-pileup-merge", "moonwater_mod_pileup_merge_wasm.wasm")
        add_row("allele-concordance (SNP Tumor-Normal pair)", "moonwater-allele-concordance", [str(native_dir / "moonwater-allele-concordance"), str(ac_ap), str(ac_bp)], len(ac_a) + len(ac_b), "moonwater-allele-concordance", "moonwater_allele_concordance_wasm.wasm")
        add_row("mlp-infer (F32 128->64->8, GELU+LayerNorm, TSV)", "moonwater-mlp-infer", [str(native_dir / "moonwater-mlp-infer"), "--model", str(mlp_mp), "--features", str(mlp_fp), "--config", mlp_cfg], len(mlp_m) + len(mlp_f), "moonwater-mlp-infer", "moonwater_mlp_infer_wasm.wasm")

        # Compiled-recipe vs unfused `run-recipe` on `recipes/fastq-qc-bundle.json`
        recipe_path = REPO_ROOT / "recipes" / "fastq-qc-bundle.json"
        m_unfused = measure_cmd(
            [str(cli_bin), "run-recipe", str(recipe_path), "--input", str(fq_p)],
            input_bytes=len(fq_b), warmup=warmup, reps=reps, capture_stdout_hash=True, spawner=spawner,
        )
        ref_sha = m_unfused["stdoutSha256"]
        compiled_rows.append({
            "mode": "unfused run-recipe",
            "compileSeconds": None,
            "artifactBytes": bin_sz("moonwater"),
            "inputBytes": len(fq_b),
            "parityMatch": True,
            **m_unfused,
        })

        # Native compiled recipe (compile time measured strictly separately!)
        comp_native_dir = work / "compiled_native"
        t0 = time.perf_counter_ns()
        pn = subprocess.run(
            [str(cli_bin), "compile-recipe", str(recipe_path), "--out", str(comp_native_dir), "--target", "native", "--profile", "release", "--json"],
            capture_output=True, text=True, check=False,
        )
        comp_native_s = (time.perf_counter_ns() - t0) / 1e9
        if pn.returncode != 0:
            raise RuntimeError(f"compile-recipe native failed: {pn.stderr}")
        n_manifest = json.loads(pn.stdout)
        prov["compileRecipeCompiler"] = n_manifest.get("compiler")
        native_bin = comp_native_dir / n_manifest["artifact"]["path"]
        m_cn = measure_cmd(
            [str(native_bin)],
            input_bytes=len(fq_b), warmup=warmup, reps=reps, stdin_path=fq_p, capture_stdout_hash=True, spawner=spawner,
        )
        compiled_rows.append({
            "mode": "compile-recipe (native)",
            "compileSeconds": round(comp_native_s, 3),
            "artifactBytes": n_manifest["artifact"]["bytes"],
            "inputBytes": len(fq_b),
            "parityMatch": m_cn["stdoutSha256"] == ref_sha,
            **m_cn,
        })

        # wasm32-wasip1 compiled recipe (compile time measured strictly separately!)
        comp_wasi_dir = work / "compiled_wasip1"
        t0 = time.perf_counter_ns()
        pw = subprocess.run(
            [str(cli_bin), "compile-recipe", str(recipe_path), "--out", str(comp_wasi_dir), "--target", "wasm32-wasip1", "--profile", "release", "--json"],
            capture_output=True, text=True, check=False,
        )
        comp_wasi_s = (time.perf_counter_ns() - t0) / 1e9
        if pw.returncode != 0:
            raise RuntimeError(f"compile-recipe wasm32-wasip1 failed: {pw.stderr}")
        w_manifest = json.loads(pw.stdout)
        wasi_bin = comp_wasi_dir / w_manifest["artifact"]["path"]
        m_cw = measure_cmd(
            ["node", str(REPO_ROOT / "scripts" / "wasi-runner.mjs"), str(wasi_bin)],
            input_bytes=len(fq_b), warmup=warmup, reps=reps, stdin_path=fq_p, capture_stdout_hash=True, spawner=spawner,
        )
        compiled_rows.append({
            "mode": "compile-recipe (wasm32-wasip1)",
            "compileSeconds": round(comp_wasi_s, 3),
            "artifactBytes": w_manifest["artifact"]["bytes"],
            "inputBytes": len(fq_b),
            "parityMatch": m_cw["stdoutSha256"] == ref_sha,
            **m_cw,
        })

    report = {
        "schemaVersion": "1",
        "suite": "v1.7.0-cohort-and-compiled",
        "preset": args.preset,
        "seed": seed,
        "warmup": warmup,
        "reps": reps,
        "provenance": prov,
        "cohortBenchmarks": cohort,
        "compiledRecipeBenchmarks": compiled_rows,
    }
    Path(args.out_json).parent.mkdir(parents=True, exist_ok=True)
    Path(args.out_json).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    Path(args.out_md).write_text(render_markdown(report), encoding="utf-8")
    print(f"Wrote {args.out_json} and {args.out_md}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
