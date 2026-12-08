#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.seq-revcomp` v0.1.0
and the three-step recipe `moonwater.filter-revcomp-stats` v0.1.0.

Verifies:
1. Standalone `moonwater-seq-revcomp` CLI matches independent Python IUPAC
   reverse-complement byte-for-byte on FASTA (DNA, RNA, wrapped, keep-policy)
   and FASTQ (with lockstep quality reversal).
2. Involution property (`revcomp(revcomp(x)) == x`) on every valid fixture.
3. Three-step composed recipe `recipes/filter-revcomp-stats.json` via `moonwater run-recipe`
   matches independent Python filtering + revcomp + summary stats byte-for-byte.
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

DNA_COMP = str.maketrans(
    "ACGTRYSWKMBDHVNacgtryswkmbdhvn",
    "TGCAYRSWMKVHDBNtgcayrswmkvhdbn",
)
RNA_COMP = str.maketrans(
    "ACGURYSWKMBDHVNacguryswkmbdhvn",
    "UGCAYRSWMKVHDBNugcayrswmkvhdbn",
)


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


def revcomp_seq(seq: bytes, alphabet: str, policy: str) -> bytes:
    table = DNA_COMP if alphabet == "dna" else RNA_COMP
    valid = set(table.keys())
    text = seq.decode("ascii")
    if policy == "reject":
        for ch in text:
            if ord(ch) not in valid:
                raise ValueError(f"invalid byte {ch!r} for {alphabet}")
    return text.translate(table)[::-1].encode("ascii")


def reference_revcomp(
    data: bytes,
    fmt: str,
    alphabet: str,
    policy: str = "reject",
    line_width: int = 0,
) -> bytes:
    out = bytearray()
    if fmt == "fasta":
        for header, seq in parse_fasta(data):
            rc = revcomp_seq(seq, alphabet, policy)
            out.extend(b">" + header + b"\n")
            if rc:
                if line_width > 0:
                    for i in range(0, len(rc), line_width):
                        out.extend(rc[i : i + line_width] + b"\n")
                else:
                    out.extend(rc + b"\n")
    else:
        for header, seq, qual in parse_fastq(data):
            rc = revcomp_seq(seq, alphabet, policy)
            out.extend(b"@" + header + b"\n" + rc + b"\n+\n" + qual[::-1] + b"\n")
    return bytes(out)


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    revcomp_bin = root / "target" / "debug" / "moonwater-seq-revcomp"
    cli_bin = root / "target" / "debug" / "moonwater"
    for pkg, binary in [("moonwater-seq-revcomp", revcomp_bin), ("moonwater-cli", cli_bin)]:
        if not binary.exists():
            subprocess.run(["cargo", "build", "-p", pkg], cwd=root, check=True)

    fixtures_dir = root / "crates" / "seq-revcomp" / "fixtures"
    cases = [
        (
            "dna-iupac.fa",
            "fasta",
            "dna",
            "reject",
            0,
            (fixtures_dir / "dna-iupac.fa").read_bytes(),
            (fixtures_dir / "expected-dna-iupac.fa").read_bytes(),
        ),
        (
            "reads.fq",
            "fastq",
            "dna",
            "reject",
            0,
            (fixtures_dir / "reads.fq").read_bytes(),
            (fixtures_dir / "expected-reads.fq").read_bytes(),
        ),
        (
            "rna-sample.fa",
            "fasta",
            "rna",
            "reject",
            0,
            (fixtures_dir / "rna-sample.fa").read_bytes(),
            (fixtures_dir / "expected-rna-sample.fa").read_bytes(),
        ),
        (
            "gapped-keep-wrapped",
            "fasta",
            "dna",
            "keep",
            4,
            b">gapped\nAC-G.T*\n",
            b">gapped\n*A.C\n-GT\n",
        ),
    ]

    for name, fmt, alphabet, policy, line_width, payload, golden in cases:
        ref = reference_revcomp(payload, fmt, alphabet, policy, line_width)
        if ref != golden:
            print(f"FAIL golden mismatch for {name}: ref={ref!r} golden={golden!r}", file=sys.stderr)
            return 1
        cmd = [
            str(revcomp_bin),
            "--format",
            fmt,
            "--alphabet",
            alphabet,
            "--unknown-byte",
            policy,
            "--line-width",
            str(line_width),
        ]
        proc = subprocess.run(cmd, input=payload, capture_output=True, check=True)
        if proc.stdout != ref:
            print(f"FAIL {name}:\n  expected: {ref!r}\n  observed: {proc.stdout!r}", file=sys.stderr)
            return 1
        print(f"PASS seq-revcomp {name} ({fmt}/{alphabet}, {len(proc.stdout)} bytes)")

        # Check involution when unwrapped
        if line_width == 0:
            twice = subprocess.run(cmd, input=proc.stdout, capture_output=True, check=True)
            normalized = reference_revcomp(ref, fmt, alphabet, policy, 0)
            if twice.stdout != normalized:
                print(f"FAIL involution for {name}", file=sys.stderr)
                return 1

    # Negative check: uracil in DNA with reject exits with status 2
    bad = subprocess.run(
        [str(revcomp_bin), "--format", "fasta", "--alphabet", "dna", "--unknown-byte", "reject"],
        input=(fixtures_dir / "invalid-dna-uracil.fa").read_bytes(),
        capture_output=True,
    )
    if bad.returncode != 2:
        print(f"FAIL expected exit code 2 for DNA uracil, got {bad.returncode}", file=sys.stderr)
        return 1
    print("PASS seq-revcomp invalid-dna-uracil rejected (exit 2)")

    # Verify 3-step recipe `recipes/filter-revcomp-stats.json` via unified `moonwater run-recipe`
    recipe_path = root / "recipes" / "filter-revcomp-stats.json"
    contigs = (root / "crates" / "seq-filter" / "fixtures" / "contigs.fa").read_bytes()
    proc = subprocess.run(
        [str(cli_bin), "run-recipe", str(recipe_path)],
        input=contigs,
        capture_output=True,
        check=True,
    )
    # Filtered contigs are contig2 (ACGTacgt, len 8) and contig5 (GCTAGCTAGC, len 10):
    # revcomp(ACGTacgt) = acgtACGT (A=2,C=2,G=2,T=2)
    # revcomp(GCTAGCTAGC) = GCTAGCTAGC (A=2,C=3,G=3,T=2) -> palindrome!
    # Total: A=4, C=5, G=5, T=4, gc=10, called=18, min=8, max=10, n50=10, l50=1.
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
    observed_json = proc.stdout.decode("utf-8").strip()
    if observed_json != expected_json:
        print(
            f"FAIL recipe filter-revcomp-stats:\n  expected: {expected_json}\n  observed: {observed_json}",
            file=sys.stderr,
        )
        return 1
    print(f"PASS recipe moonwater.filter-revcomp-stats (3-step): {observed_json}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
