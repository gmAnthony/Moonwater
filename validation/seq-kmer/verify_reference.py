#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.seq-kmer` v0.1.0
and the two-step recipe `moonwater.filter-and-kmer` v0.1.0.

Verifies:
1. Standalone `moonwater-seq-kmer` CLI matches independent Python naive string
   k-mer counting byte-for-byte across DNA/RNA, FASTA/FASTQ, canonical vs
   strand-specific, minCount, and k=31.
2. Reject policy exits with status 2 on ambiguous bases.
3. Two-step composed recipe `recipes/filter-and-kmer.json` via `moonwater run-recipe`
   matches hand-derived canonical JSON byte-for-byte.
"""

from __future__ import annotations

import json
import subprocess
import sys
from collections import Counter
from pathlib import Path

DNA_COMP = str.maketrans("ACGT", "TGCA")
RNA_COMP = str.maketrans("ACGU", "UGCA")


def parse_fasta_seqs(data: bytes) -> list[str]:
    seqs: list[str] = []
    cur: list[str] | None = None
    for raw in data.splitlines():
        if not raw:
            continue
        if raw.startswith(b">"):
            if cur is not None:
                seqs.append("".join(cur))
            cur = []
        else:
            assert cur is not None
            cur.append(raw.decode("ascii"))
    if cur is not None:
        seqs.append("".join(cur))
    return seqs


def parse_fastq_seqs(data: bytes) -> list[str]:
    lines = data.splitlines()
    seqs: list[str] = []
    i = 0
    while i < len(lines):
        if lines[i] == b"":
            i += 1
            continue
        seqs.append(lines[i + 1].decode("ascii"))
        i += 4
    return seqs


def reference_kmer(
    data: bytes,
    fmt: str,
    alphabet: str,
    k: int,
    canonical: bool,
    policy: str = "skip",
    min_count: int = 1,
) -> dict[str, object]:
    valid = set("ACGT" if alphabet == "dna" else "ACGU")
    comp = DNA_COMP if alphabet == "dna" else RNA_COMP
    seqs = parse_fasta_seqs(data) if fmt == "fasta" else parse_fastq_seqs(data)

    counts: Counter[str] = Counter()
    total_kmers = 0
    skipped = 0

    for seq in seqs:
        upper = seq.upper()
        run: list[str] = []
        for ch in upper:
            if ch not in valid:
                if policy == "reject":
                    raise ValueError(f"invalid base {ch!r}")
                skipped += 1
                run.clear()
                continue
            run.append(ch)
            if len(run) >= k:
                sub = "".join(run[-k:])
                if canonical:
                    rc = sub.translate(comp)[::-1]
                    key = sub if sub < rc else rc
                else:
                    key = sub
                counts[key] += 1
                total_kmers += 1

    emitted = [
        {"count": counts[kmer], "kmer": kmer}
        for kmer in sorted(counts.keys())
        if counts[kmer] >= min_count
    ]
    return {
        "alphabet": alphabet,
        "canonical": canonical,
        "distinctKmers": len(counts),
        "emittedKmers": len(emitted),
        "k": k,
        "kmers": emitted,
        "minCount": min_count,
        "recordCount": len(seqs),
        "skippedBases": skipped,
        "totalKmers": total_kmers,
    }


def canonical_json(obj: dict[str, object]) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"))


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    kmer_bin = root / "target" / "debug" / "moonwater-seq-kmer"
    cli_bin = root / "target" / "debug" / "moonwater"
    for pkg, binary in [("moonwater-seq-kmer", kmer_bin), ("moonwater-cli", cli_bin)]:
        if not binary.exists():
            subprocess.run(["cargo", "build", "-p", pkg], cwd=root, check=True)

    fixtures_dir = root / "crates" / "seq-kmer" / "fixtures"
    cases = [
        (
            "sample-dna.fa",
            "fasta",
            "dna",
            3,
            True,
            "skip",
            1,
            (fixtures_dir / "sample-dna.fa").read_bytes(),
            (fixtures_dir / "expected-sample-dna.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "sample-rna.fq",
            "fastq",
            "rna",
            3,
            False,
            "skip",
            1,
            (fixtures_dir / "sample-rna.fq").read_bytes(),
            (fixtures_dir / "expected-sample-rna.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "k31-canonical",
            "fasta",
            "dna",
            31,
            True,
            "reject",
            1,
            b">s1\nACGTTGCAAACGTTGCAAACGTTGCAAACGT\n>s2\nACGTTTGCAACGTTTGCAACGTTTGCAACGT\n",
            None,
        ),
    ]

    for name, fmt, alphabet, k, canonical, policy, min_count, payload, golden in cases:
        ref = canonical_json(
            reference_kmer(payload, fmt, alphabet, k, canonical, policy, min_count)
        )
        if golden is not None and ref != golden:
            print(f"FAIL golden mismatch for {name}:\n  ref={ref}\n  golden={golden}", file=sys.stderr)
            return 1
        proc = subprocess.run(
            [
                str(kmer_bin),
                "--format",
                fmt,
                "--alphabet",
                alphabet,
                "--k",
                str(k),
                "--canonical",
                "true" if canonical else "false",
                "--ambiguous-base",
                policy,
                "--min-count",
                str(min_count),
            ],
            input=payload,
            capture_output=True,
            check=True,
        )
        observed = proc.stdout.decode("utf-8").strip()
        if observed != ref:
            print(f"FAIL {name}:\n  expected: {ref}\n  observed: {observed}", file=sys.stderr)
            return 1
        print(f"PASS seq-kmer {name} ({fmt}/{alphabet}, k={k})")

    bad = subprocess.run(
        [
            str(kmer_bin),
            "--format",
            "fasta",
            "--alphabet",
            "dna",
            "--k",
            "3",
            "--ambiguous-base",
            "reject",
        ],
        input=(fixtures_dir / "invalid-n-reject.fa").read_bytes(),
        capture_output=True,
    )
    if bad.returncode != 2:
        print(f"FAIL expected exit 2 for invalid-n-reject.fa, got {bad.returncode}", file=sys.stderr)
        return 1
    print("PASS seq-kmer invalid-n-reject.fa rejected (exit 2)")

    # Verify 2-step recipe `recipes/filter-and-kmer.json` via unified `moonwater run-recipe`
    recipe_path = root / "recipes" / "filter-and-kmer.json"
    contigs = (root / "crates" / "seq-filter" / "fixtures" / "contigs.fa").read_bytes()
    proc = subprocess.run(
        [str(cli_bin), "run-recipe", str(recipe_path)],
        input=contigs,
        capture_output=True,
        check=True,
    )
    expected_recipe = {
        "alphabet": "dna",
        "canonical": True,
        "distinctKmers": 6,
        "emittedKmers": 4,
        "k": 4,
        "kmers": [
            {"count": 2, "kmer": "ACGT"},
            {"count": 2, "kmer": "CGTA"},
            {"count": 2, "kmer": "CTAG"},
            {"count": 4, "kmer": "GCTA"},
        ],
        "minCount": 2,
        "recordCount": 2,
        "skippedBases": 0,
        "totalKmers": 12,
    }
    expected_json = canonical_json(expected_recipe)
    observed_json = proc.stdout.decode("utf-8").strip()
    if observed_json != expected_json:
        print(
            f"FAIL recipe filter-and-kmer:\n  expected: {expected_json}\n  observed: {observed_json}",
            file=sys.stderr,
        )
        return 1
    print(f"PASS recipe moonwater.filter-and-kmer (2-step): {observed_json}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
