#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.seq-filter` v0.1.0
and the two-step recipe `moonwater.filter-and-stats` v0.1.0.

Independently parses and filters FASTA/FASTQ records and verifies:
1. Standalone `moonwater-seq-filter` CLI matches exact raw bytes.
2. Live two-step CLI pipe (`moonwater-seq-filter | moonwater-seq-stats`) matches
   independent Python filtering + statistics byte-for-byte.
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path


def parse_fasta(data: bytes) -> list[tuple[bytes, bytes]]:
    records: list[tuple[bytes, bytes]] = []
    header: bytes | None = None
    seq_parts: list[bytes] = []
    for raw_line in data.splitlines():
        if not raw_line:
            continue
        if raw_line.startswith(b">"):
            if header is not None:
                records.append((header, b"".join(seq_parts)))
            header = raw_line[1:]
            seq_parts = []
        else:
            if header is None:
                raise ValueError("sequence data before header")
            seq_parts.append(raw_line)
    if header is not None:
        records.append((header, b"".join(seq_parts)))
    return records


def parse_fastq(data: bytes) -> list[tuple[bytes, bytes, bytes]]:
    lines = data.splitlines()
    records: list[tuple[bytes, bytes, bytes]] = []
    i = 0
    while i < len(lines):
        if lines[i] == b"":
            i += 1
            continue
        header = lines[i][1:]
        seq = lines[i + 1]
        qual = lines[i + 3]
        records.append((header, seq, qual))
        i += 4
    return records


def count_n(seq: bytes) -> int:
    return sum(1 for b in seq if b in (ord("N"), ord("n")))


def reference_filter(
    data: bytes,
    fmt: str,
    min_len: int,
    max_len: int,
    max_n: int,
    line_width: int = 0,
) -> bytes:
    out = bytearray()
    if fmt == "fasta":
        for header, seq in parse_fasta(data):
            if min_len <= len(seq) <= max_len and count_n(seq) <= max_n:
                out.extend(b">" + header + b"\n")
                if seq:
                    if line_width > 0:
                        for i in range(0, len(seq), line_width):
                            out.extend(seq[i : i + line_width] + b"\n")
                    else:
                        out.extend(seq + b"\n")
    else:
        for header, seq, qual in parse_fastq(data):
            if min_len <= len(seq) <= max_len and count_n(seq) <= max_n:
                out.extend(b"@" + header + b"\n" + seq + b"\n+\n" + qual + b"\n")
    return bytes(out)


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    filter_bin = root / "target" / "debug" / "moonwater-seq-filter"
    stats_bin = root / "target" / "debug" / "moonwater-seq-stats"
    for pkg, binary in [("moonwater-seq-filter", filter_bin), ("moonwater-seq-stats", stats_bin)]:
        if not binary.exists():
            subprocess.run(["cargo", "build", "-p", pkg], cwd=root, check=True)

    fixtures_dir = root / "crates" / "seq-filter" / "fixtures"
    cases = [
        (
            "contigs.fa",
            "fasta",
            (fixtures_dir / "contigs.fa").read_bytes(),
            5,
            1_000_000_000,
            2,
            0,
            (fixtures_dir / "expected-contigs.fa").read_bytes(),
        ),
        (
            "reads.fq",
            "fastq",
            (fixtures_dir / "reads.fq").read_bytes(),
            5,
            1_000_000_000,
            2,
            0,
            (fixtures_dir / "expected-reads.fq").read_bytes(),
        ),
        (
            "wrapped-fasta",
            "fasta",
            b">c1\nACGTACGTAC\n>c2\nNNN\n",
            4,
            20,
            0,
            4,
            b">c1\nACGT\nACGT\nAC\n",
        ),
    ]

    for name, fmt, payload, min_len, max_len, max_n, line_width, golden in cases:
        ref = reference_filter(payload, fmt, min_len, max_len, max_n, line_width)
        if ref != golden:
            print(f"FAIL golden mismatch for {name}: ref={ref!r} golden={golden!r}", file=sys.stderr)
            return 1
        proc = subprocess.run(
            [
                str(filter_bin),
                "--format",
                fmt,
                "--min-length",
                str(min_len),
                "--max-length",
                str(max_len),
                "--max-n-bases",
                str(max_n),
                "--line-width",
                str(line_width),
            ],
            input=payload,
            capture_output=True,
            check=True,
        )
        if proc.stdout != ref:
            print(f"FAIL {name}:\n  expected: {ref!r}\n  observed: {proc.stdout!r}", file=sys.stderr)
            return 1
        print(f"PASS seq-filter {name} ({fmt}, {len(proc.stdout)} bytes)")

    # Verify the two-step recipe pipe (`moonwater.filter-and-stats` 0.1.0) end-to-end.
    recipe = json.loads((root / "recipes" / "filter-and-stats.json").read_text(encoding="utf-8"))
    filter_cfg = recipe["steps"][0]["config"]
    stats_cfg = recipe["steps"][1]["config"]
    contigs = (fixtures_dir / "contigs.fa").read_bytes()

    step1 = subprocess.run(
        [
            str(filter_bin),
            "--format",
            filter_cfg["format"],
            "--min-length",
            str(filter_cfg["minLength"]),
            "--max-length",
            str(filter_cfg["maxLength"]),
            "--max-n-bases",
            str(filter_cfg["maxNBases"]),
            "--line-width",
            str(filter_cfg["lineWidth"]),
        ],
        input=contigs,
        capture_output=True,
        check=True,
    )
    step2 = subprocess.run(
        [str(stats_bin), "--format", stats_cfg["format"]],
        input=step1.stdout,
        capture_output=True,
        check=True,
    )
    # Filtered contigs are contig2 (ACGTacgt, len 8) and contig5 (GCTAGCTAGC, len 10):
    # total=18, A=4, C=5, G=5, T=4, gc=10, called=18, min=8, max=10, n50=10, l50=1.
    expected_recipe = {
        "baseCounts": {"a": 4, "c": 5, "g": 5, "n": 0, "other": 0, "t": 4, "u": 0},
        "calledBases": 18,
        "emptyRecordCount": 0,
        "gcBases": 10,
        "l50": 1,
        "maxLength": 10,
        "minLength": 8,
        "n50": 10,
        "recordCount": 2,
        "totalBases": 18,
    }
    expected_json = json.dumps(expected_recipe, sort_keys=True, separators=(",", ":"))
    observed_json = step2.stdout.decode("utf-8").strip()
    if observed_json != expected_json:
        print(f"FAIL recipe filter-and-stats:\n  expected: {expected_json}\n  observed: {observed_json}", file=sys.stderr)
        return 1
    print(f"PASS recipe moonwater.filter-and-stats (2-step pipe): {observed_json}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
