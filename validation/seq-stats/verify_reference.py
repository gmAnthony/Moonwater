#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.seq-stats` v0.1.0.

Parses FASTA and FASTQ independently of Rust (`moonwater-seqio`), computes exact
record/length/N50/L50/base-composition statistics per `specs/tools/seq-stats-v1.md`,
and cross-checks them against the compiled `moonwater-seq-stats` CLI binary.
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path


def parse_fasta(data: bytes) -> list[bytes]:
    records: list[bytes] = []
    current: list[bytes] | None = None
    for raw_line in data.splitlines():
        if not raw_line:
            continue
        if raw_line.startswith(b">"):
            if current is not None:
                records.append(b"".join(current))
            current = []
        else:
            if current is None:
                raise ValueError("sequence data before first header")
            current.append(raw_line)
    if current is not None:
        records.append(b"".join(current))
    return records


def parse_fastq(data: bytes) -> list[bytes]:
    lines = data.splitlines()
    records: list[bytes] = []
    i = 0
    while i < len(lines):
        if lines[i] == b"":
            i += 1
            continue
        if not lines[i].startswith(b"@") or i + 3 >= len(lines):
            raise ValueError(f"invalid FASTQ record at line {i + 1}")
        seq = lines[i + 1]
        sep = lines[i + 2]
        qual = lines[i + 3]
        if not sep.startswith(b"+") or len(seq) != len(qual):
            raise ValueError(f"invalid FASTQ separator/length at line {i + 1}")
        records.append(seq)
        i += 4
    return records


def reference_stats(data: bytes, fmt: str) -> dict:
    seqs = parse_fasta(data) if fmt == "fasta" else parse_fastq(data)
    lengths = [len(s) for s in seqs]
    total_bases = sum(lengths)
    counts = {"a": 0, "c": 0, "g": 0, "n": 0, "other": 0, "t": 0, "u": 0}
    for seq in seqs:
        for ch in seq.decode("ascii").lower():
            if ch in counts and ch != "other":
                counts[ch] += 1
            else:
                counts["other"] += 1

    n50 = None
    l50 = None
    if total_bases > 0:
        cum = 0
        for idx, length in enumerate(sorted(lengths, reverse=True), start=1):
            cum += length
            if cum * 2 >= total_bases:
                n50 = length
                l50 = idx
                break

    return {
        "baseCounts": counts,
        "calledBases": counts["a"] + counts["c"] + counts["g"] + counts["t"] + counts["u"],
        "emptyRecordCount": sum(1 for length in lengths if length == 0),
        "gcBases": counts["g"] + counts["c"],
        "l50": l50,
        "maxLength": max(lengths) if lengths else None,
        "minLength": min(lengths) if lengths else None,
        "n50": n50,
        "recordCount": len(lengths),
        "totalBases": total_bases,
    }


FIXTURES: list[tuple[str, str, bytes]] = [
    ("empty-fasta", "fasta", b""),
    ("empty-fastq", "fastq", b""),
    ("all-empty-records", "fasta", b">empty1\n>empty2\n"),
    (
        "mixed-contigs-fasta",
        "fasta",
        b">contig1 gc-rich with gap\nGGCCNNNNNN\n>contig2\nACGTacgt\n>contig3\nAAUU\n>contig4\nRY-\n",
    ),
    (
        "n50-boundary-fasta",
        "fasta",
        b">s1\nAA\n>s2\nCCCC\n>s3\nGGGG\n",
    ),
    (
        "paired-style-fastq",
        "fastq",
        b"@read1\nACGTACGT\n+\nIIIIIIII\n@read2\nGGCCNN\n+read2\n@@!!##\n@read3\n\n+\n\n",
    ),
]


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    binary = root / "target" / "debug" / "moonwater-seq-stats"
    if not binary.exists():
        print(f"Building {binary}...", file=sys.stderr)
        subprocess.run(
            ["cargo", "build", "-p", "moonwater-seq-stats"],
            cwd=root,
            check=True,
        )

    for name, fmt, payload in FIXTURES:
        expected = reference_stats(payload, fmt)
        expected_canonical = json.dumps(expected, sort_keys=True, separators=(",", ":"))
        proc = subprocess.run(
            [str(binary), "--format", fmt],
            input=payload,
            capture_output=True,
            check=True,
        )
        observed = proc.stdout.decode("utf-8").strip()
        if observed != expected_canonical:
            print(f"FAIL {name}:\n  expected: {expected_canonical}\n  observed: {observed}", file=sys.stderr)
            return 1
        print(f"PASS {name} ({fmt}): {observed}")

    print(f"Verified {len(FIXTURES)} fixtures against independent Python reference.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
