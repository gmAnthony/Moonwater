#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.seq-trim` v0.1.0.

Independently implements every trimming stage in `specs/tools/seq-trim-v1.md`:
  1. Fail-closed full-read Phred validation (phredOffset..=126)
  2. Fixed 5'/3' cropping (trimLeft, trimRight)
  3. Exact case-insensitive 3' adapter cut (leftmost full match, else longest
     exact suffix-prefix overlap >= adapterMinOverlap)
  4. Quality trimming (none, tail_threshold 3' or 5'+3', cutadapt full
     right-to-left global argmax Mott with strict `>` tie-breaking)
  5. Minimum length filter (trimmed_len >= minLength)

Cross-checks standalone `moonwater-seq-trim` and unified `moonwater run
moonwater.seq-trim` byte-for-byte across all modes, Phred+33 & Phred+64,
`--threads 1` vs `--threads 4`, and fail-closed invalid quality rejection.
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path


def parse_fastq(data: bytes) -> list[tuple[bytes, bytes, bytes]]:
    lines = data.splitlines()
    records: list[tuple[bytes, bytes, bytes]] = []
    i = 0
    while i < len(lines):
        if lines[i] == b"":
            i += 1
            continue
        assert lines[i].startswith(b"@"), f"expected @ header at line {i + 1}"
        assert lines[i + 2].startswith(b"+"), f"expected + separator at line {i + 3}"
        header = lines[i][1:]
        seq = lines[i + 1]
        qual = lines[i + 3]
        assert len(seq) == len(qual), f"length mismatch at record {len(records)}"
        records.append((header, seq, qual))
        i += 4
    return records


def _dp_myers_cut_len(s_u: bytes, adapter_u: bytes, min_overlap: int, max_edits: int) -> int:
    """Independent textbook O(m*n) 2D Levenshtein semi-global + reverse global DP oracle."""
    n = len(s_u)
    m = len(adapter_u)
    dp = [[0] * (n + 1) for _ in range(m + 1)]
    for i in range(m + 1):
        dp[i][0] = i
    for i in range(1, m + 1):
        ai = adapter_u[i - 1]
        row = dp[i]
        prev = dp[i - 1]
        for j in range(1, n + 1):
            cost = 0 if ai == s_u[j - 1] else 1
            row[j] = min(prev[j - 1] + cost, prev[j] + 1, row[j - 1] + 1)

    def global_dist(p: int, start: int, end: int) -> int:
        length = end - start
        prev_row = list(range(length + 1))
        for i in range(1, p + 1):
            ai = adapter_u[i - 1]
            curr_row = [i] + [0] * length
            for j in range(1, length + 1):
                cost = 0 if ai == s_u[start + j - 1] else 1
                curr_row[j] = min(prev_row[j - 1] + cost, prev_row[j] + 1, curr_row[j - 1] + 1)
            prev_row = curr_row
        return prev_row[length]

    # Stage 3a: full adapter minimum edit distance <= max_edits, ties broken leftmost end_pos.
    best_dist = max_edits + 1
    best_end = 0
    for end_pos in range(1, n + 1):
        if dp[m][end_pos] < best_dist:
            best_dist = dp[m][end_pos]
            best_end = end_pos
    if best_dist <= max_edits:
        max_len = min(best_end, m + best_dist)
        best_len = None
        for length in range(1, max_len + 1):
            if global_dist(m, best_end - length, best_end) == best_dist:
                best_len = length
        if best_len is not None:
            return best_end - best_len

    # Stage 3b: partial 3' suffix-prefix overlap with floor(max_edits * p / m) cap.
    if n >= min_overlap and min_overlap < m:
        for p in range(m - 1, min_overlap - 1, -1):
            budget = (max_edits * p) // m
            dist = dp[p][n]
            if dist <= budget:
                max_len = min(n, p + dist)
                best_len = None
                for length in range(1, max_len + 1):
                    if global_dist(p, n - length, n) == dist:
                        best_len = length
                if best_len is not None and best_len >= min_overlap:
                    return n - best_len

    return n


def ref_trim_read(
    seq: bytes,
    qual: bytes,
    *,
    phred_offset: int,
    trim_left: int = 0,
    trim_right: int = 0,
    poly_g_min_len: int | None = None,
    poly_g_max_mismatches: int = 0,
    adapter_3_prime: str | None = None,
    adapter_min_overlap: int = 5,
    adapter_max_edits: int = 0,
    quality_trim_mode: str = "none",
    quality_threshold: int = 20,
    trim_5_prime_quality: bool = False,
    min_length: int = 1,
) -> tuple[bytes, bytes] | None:
    # Stage 1: fail-closed Phred validation across ENTIRE original read.
    for pos, b in enumerate(qual):
        if b < phred_offset or b > 126:
            raise ValueError(f"invalid_quality_score at pos {pos}: byte {b} not in {phred_offset}..=126")

    # Stage 2: fixed end cropping.
    n = len(seq)
    if trim_left + trim_right >= n:
        start, end = 0, 0
    else:
        start, end = trim_left, n - trim_right

    s = seq[start:end]
    q = qual[start:end]

    # Stage 2b: optional two-color chemistry 3' poly-G tail trimming.
    if poly_g_min_len is not None and len(s) >= poly_g_min_len:
        s_u = s.upper()
        mismatches = 0
        best_cut = len(s)
        for idx in range(len(s) - 1, -1, -1):
            if s_u[idx] == ord("G"):
                if len(s) - idx >= poly_g_min_len:
                    best_cut = idx
            else:
                mismatches += 1
                if mismatches > poly_g_max_mismatches:
                    break
        s = s[:best_cut]
        q = q[:best_cut]

    # Stage 3: 3' adapter trimming (exact or Myers 2D DP equivalent, preserving read case).
    if adapter_3_prime is not None and len(s) > 0:
        adapter_u = adapter_3_prime.upper().encode("ascii")
        s_u = s.upper()
        if adapter_max_edits == 0:
            m = len(adapter_u)
            cut = len(s)
            idx = s_u.find(adapter_u)
            if idx != -1:
                cut = idx
            else:
                max_ov = min(len(s), m - 1)
                for ov in range(max_ov, adapter_min_overlap - 1, -1):
                    if s_u[len(s) - ov :] == adapter_u[:ov]:
                        cut = len(s) - ov
                        break
        else:
            cut = _dp_myers_cut_len(s_u, adapter_u, adapter_min_overlap, adapter_max_edits)
        s = s[:cut]
        q = q[:cut]

    # Stage 4: exact integer quality trimming.
    if len(s) > 0:
        if quality_trim_mode == "none":
            pass
        elif quality_trim_mode == "tail_threshold":
            lo, hi = 0, len(s)
            while hi > lo and (q[hi - 1] - phred_offset) < quality_threshold:
                hi -= 1
            if trim_5_prime_quality:
                while lo < hi and (q[lo] - phred_offset) < quality_threshold:
                    lo += 1
            s = s[lo:hi]
            q = q[lo:hi]
        elif quality_trim_mode == "mott":
            running = 0
            max_sum = 0
            cut_len = len(s)
            for idx in range(len(s) - 1, -1, -1):
                running += quality_threshold - (q[idx] - phred_offset)
                if running > max_sum:
                    max_sum = running
                    cut_len = idx
            s = s[:cut_len]
            q = q[:cut_len]
        else:
            raise ValueError(f"unknown quality_trim_mode {quality_trim_mode}")

    # Stage 5: minimum length filter.
    if len(s) < min_length:
        return None
    return (s, q)


def ref_trim_fastq(data: bytes, cfg: dict) -> bytes:
    out = bytearray()
    for header, seq, qual in parse_fastq(data):
        res = ref_trim_read(
            seq,
            qual,
            phred_offset=cfg["phredOffset"],
            trim_left=cfg.get("trimLeft", 0),
            trim_right=cfg.get("trimRight", 0),
            poly_g_min_len=cfg.get("polyGMinLen"),
            poly_g_max_mismatches=cfg.get("polyGMaxMismatches", 0),
            adapter_3_prime=cfg.get("adapter3Prime"),
            adapter_min_overlap=cfg.get("adapterMinOverlap", 5),
            adapter_max_edits=cfg.get("adapterMaxEdits", 0),
            quality_trim_mode=cfg.get("qualityTrimMode", "none"),
            quality_threshold=cfg.get("qualityThreshold", 20),
            trim_5_prime_quality=cfg.get("trim5PrimeQuality", False),
            min_length=cfg.get("minLength", 1),
        )
        if res is not None:
            t_seq, t_qual = res
            out.extend(b"@" + header + b"\n" + t_seq + b"\n+\n" + t_qual + b"\n")
    return bytes(out)


def build_cli_flags(cfg: dict, threads: int = 1) -> list[str]:
    flags = [
        "--phred-offset",
        str(cfg["phredOffset"]),
        "--trim-left",
        str(cfg.get("trimLeft", 0)),
        "--trim-right",
        str(cfg.get("trimRight", 0)),
        "--poly-g-max-mismatches",
        str(cfg.get("polyGMaxMismatches", 0)),
        "--adapter-min-overlap",
        str(cfg.get("adapterMinOverlap", 5)),
        "--adapter-max-edits",
        str(cfg.get("adapterMaxEdits", 0)),
        "--quality-trim-mode",
        cfg.get("qualityTrimMode", "none"),
        "--quality-threshold",
        str(cfg.get("qualityThreshold", 20)),
        "--min-length",
        str(cfg.get("minLength", 1)),
        "--threads",
        str(threads),
    ]
    if cfg.get("polyGMinLen") is not None:
        flags.extend(["--poly-g-min-len", str(cfg["polyGMinLen"])])
    if cfg.get("adapter3Prime") is not None:
        flags.extend(["--adapter-3-prime", cfg["adapter3Prime"]])
    if cfg.get("trim5PrimeQuality", False):
        flags.append("--trim-5-prime-quality")
    return flags


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    trim_bin = root / "target" / "debug" / "moonwater-seq-trim"
    cli_bin = root / "target" / "debug" / "moonwater"
    for pkg, binary in [("moonwater-seq-trim", trim_bin), ("moonwater-cli", cli_bin)]:
        if not binary.exists():
            subprocess.run(["cargo", "build", "-p", pkg], cwd=root, check=True)

    fixtures = root / "crates" / "seq-trim" / "fixtures"

    cases: list[tuple[str, bytes, dict, bytes | None]] = [
        (
            "fixture-mott-adapter",
            (fixtures / "reads-mott-adapter.fq").read_bytes(),
            {
                "phredOffset": 33,
                "trimLeft": 0,
                "trimRight": 0,
                "adapter3Prime": "AGATCGGAAG",
                "adapterMinOverlap": 5,
                "qualityTrimMode": "mott",
                "qualityThreshold": 20,
                "trim5PrimeQuality": False,
                "minLength": 6,
            },
            (fixtures / "expected-mott-adapter.fq").read_bytes(),
        ),
        (
            "fixture-tail-crop",
            (fixtures / "reads-tail-crop.fq").read_bytes(),
            {
                "phredOffset": 33,
                "trimLeft": 2,
                "trimRight": 1,
                "adapter3Prime": None,
                "adapterMinOverlap": 5,
                "qualityTrimMode": "tail_threshold",
                "qualityThreshold": 20,
                "trim5PrimeQuality": True,
                "minLength": 4,
            },
            (fixtures / "expected-tail-crop.fq").read_bytes(),
        ),
        (
            "tail-3prime-only-and-min-len-0",
            b"@a\nACGTAC\n+\n!!II!!\n@b\nTTTT\n+\n!!!!\n",
            {
                "phredOffset": 33,
                "qualityTrimMode": "tail_threshold",
                "qualityThreshold": 20,
                "trim5PrimeQuality": False,
                "minLength": 0,
            },
            None,
        ),
        (
            "phred64-mott-and-partial-adapter",
            b"@p1\nACGTACGTttAGATC\n+\nhhhhhhhhBBhhhhh\n@p2\nGGGGCCCCAAAA\n+\nhhhhT@@@@@@h\n",
            {
                "phredOffset": 64,
                "adapter3Prime": "agatcggaag",
                "adapterMinOverlap": 5,
                "qualityTrimMode": "mott",
                "qualityThreshold": 20,
                "minLength": 4,
            },
            None,
        ),
        (
            "leftmost-full-and-longest-overlap",
            b"@l1\nCCATATATGGATATAT\n+\nIIIIIIIIIIIIIIII\n@l2\nGGCCATAT\n+\nIIIIIIII\n@l3\nGGCCAT\n+\nIIIIII\n",
            {
                "phredOffset": 33,
                "adapter3Prime": "ATATAT",
                "adapterMinOverlap": 3,
                "qualityTrimMode": "none",
                "minLength": 1,
            },
            None,
        ),
        (
            "poly-g-two-color-and-myers-approximate-adapter",
            (
                b"@g1_sub\nACGTACGTAGTTCGGAAGAGCGGGGGGGGGG\n+\nIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII\n"
                b"@g2_del\nTTTTCCCCAGACGGAAGAGCGGGGAGGGG\n+\nIIIIIIIIIIIIIIIIIIIIIIIIIIIII\n"
                b"@g3_partial\nCCCCCCAGTTCGGAAGA\n+\nIIIIIIIIIIIIIIIII\n"
                b"@g4_exact_beats_noisy\nCCAGTTCGGAAGTTTTAGATCGGAAGAA\n+\nIIIIIIIIIIIIIIIIIIIIIIIIIIII\n"
            ),
            {
                "phredOffset": 33,
                "polyGMinLen": 8,
                "polyGMaxMismatches": 1,
                "adapter3Prime": "AGATCGGAAGAGCACACGTCT",
                "adapterMinOverlap": 5,
                "adapterMaxEdits": 2,
                "qualityTrimMode": "mott",
                "qualityThreshold": 20,
                "minLength": 4,
            },
            None,
        ),
    ]

    for name, payload, cfg, golden in cases:
        expected = ref_trim_fastq(payload, cfg)
        if golden is not None and expected != golden:
            print(f"FAIL golden mismatch for {name}:\n  ref={expected!r}\n  golden={golden!r}", file=sys.stderr)
            return 1

        # Standalone binary (1T and 4T)
        for threads in (1, 4):
            proc = subprocess.run(
                [str(trim_bin), *build_cli_flags(cfg, threads=threads)],
                input=payload,
                capture_output=True,
                check=True,
            )
            if proc.stdout != expected:
                print(
                    f"FAIL standalone {name} (threads={threads}):\n  want={expected!r}\n  got={proc.stdout!r}",
                    file=sys.stderr,
                )
                return 1

        # Unified `moonwater run` CLI (1T and 4T)
        cfg_json = json.dumps(cfg, sort_keys=True, separators=(",", ":"))
        for threads in (1, 4):
            proc = subprocess.run(
                [str(cli_bin), "run", "moonwater.seq-trim", "--config", cfg_json, "--threads", str(threads)],
                input=payload,
                capture_output=True,
                check=True,
            )
            if proc.stdout != expected:
                print(
                    f"FAIL moonwater run {name} (threads={threads}):\n  want={expected!r}\n  got={proc.stdout!r}",
                    file=sys.stderr,
                )
                return 1
        print(f"PASS seq-trim {name} ({len(expected)} bytes, 1T==4T, standalone==cli)")

    # Large multi-batch parallel equivalence check (1T vs 4T) against Python oracle.
    big_records = []
    for i in range(6000):
        if i % 3 == 0:
            big_records.append(f"@r{i}\nACGTACGTACGTAGATCGGAAGTTTT\n+\nIIIIIIIIIIIIIIIIIIIIIIIIII\n")
        elif i % 3 == 1:
            big_records.append(f"@r{i}\nacgtACGTNNttAGATC\n+\nIIIIIIIIII##IIIII\n")
        else:
            big_records.append(f"@r{i}\nGGGCCCAAATTTGGGCCC\n+\nIIIIIIIIIIII!!!!!I\n")
    big_payload = "".join(big_records).encode("ascii")
    big_cfg = {
        "phredOffset": 33,
        "trimLeft": 1,
        "trimRight": 0,
        "adapter3Prime": "AGATCGGAAG",
        "adapterMinOverlap": 5,
        "qualityTrimMode": "mott",
        "qualityThreshold": 20,
        "trim5PrimeQuality": False,
        "minLength": 6,
    }
    big_expected = ref_trim_fastq(big_payload, big_cfg)
    for threads in (1, 4):
        proc = subprocess.run(
            [str(trim_bin), *build_cli_flags(big_cfg, threads=threads)],
            input=big_payload,
            capture_output=True,
            check=True,
        )
        if proc.stdout != big_expected:
            print(f"FAIL multi-batch 6000-read parity (threads={threads})", file=sys.stderr)
            return 1
    print(f"PASS seq-trim multi-batch 6000 reads ({len(big_expected)} bytes, 1T==4T==Python)")

    # Verify fail-closed invalid Phred+64 rejection (exit 2 + invalid_quality_score).
    bad_phred = (fixtures / "invalid-phred64.fq").read_bytes()
    try:
        ref_trim_fastq(bad_phred, {"phredOffset": 64})
        print("FAIL Python oracle should have rejected invalid-phred64.fq", file=sys.stderr)
        return 1
    except ValueError as exc:
        assert "invalid_quality_score" in str(exc)

    for threads in (1, 4):
        proc = subprocess.run(
            [str(cli_bin), "run", "moonwater.seq-trim", "--config", '{"phredOffset":64}', "--threads", str(threads)],
            input=bad_phred,
            capture_output=True,
        )
        if proc.returncode != 2:
            print(f"FAIL expected exit 2 for invalid-phred64 (threads={threads}), got {proc.returncode}", file=sys.stderr)
            return 1
        err_json = json.loads(proc.stderr.decode("utf-8"))
        if err_json.get("kind") != "invalid_quality_score" or err_json.get("record") != 1:
            print(f"FAIL unexpected error payload: {err_json}", file=sys.stderr)
            return 1
    print("PASS seq-trim invalid-phred64 fail-closed rejection (exit=2, 1T==4T)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
