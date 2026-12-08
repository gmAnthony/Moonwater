#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.seq-qual` v0.1.0.

Independently parses FASTQ quality strings, decodes Phred+33 / Phred+64 scores,
and verifies `moonwater-seq-qual` matches canonical JSON byte-for-byte.
"""

from __future__ import annotations

import json
import subprocess
import sys
from collections import Counter
from pathlib import Path


def parse_fastq_quals(data: bytes) -> list[bytes]:
    lines = data.splitlines()
    quals: list[bytes] = []
    i = 0
    while i < len(lines):
        if lines[i] == b"":
            i += 1
            continue
        quals.append(lines[i + 3])
        i += 4
    return quals


def reference_qual_summary(data: bytes, encoding: str) -> dict[str, object]:
    offset = 33 if encoding == "phred33" else 64
    quals = parse_fastq_quals(data)
    counts: Counter[int] = Counter()
    empty_recs = 0
    total_bases = 0
    for qline in quals:
        if not qline:
            empty_recs += 1
            continue
        for b in qline:
            if b < offset or b > 126:
                raise ValueError(f"invalid quality byte {b} for {encoding}")
            counts[b - offset] += 1
            total_bases += 1

    if total_bases == 0:
        return {
            "emptyRecordCount": empty_recs,
            "encoding": encoding,
            "maxQ": None,
            "medianQ": None,
            "minQ": None,
            "q20Bases": 0,
            "q30Bases": 0,
            "qHistogram": [],
            "recordCount": len(quals),
            "sumQ": 0,
            "totalBases": 0,
        }

    sorted_qs = sorted(counts.keys())
    cum = 0
    median_q = None
    for q in sorted_qs:
        cum += counts[q]
        if median_q is None and cum * 2 >= total_bases:
            median_q = q

    return {
        "emptyRecordCount": empty_recs,
        "encoding": encoding,
        "maxQ": sorted_qs[-1],
        "medianQ": median_q,
        "minQ": sorted_qs[0],
        "q20Bases": sum(c for q, c in counts.items() if q >= 20),
        "q30Bases": sum(c for q, c in counts.items() if q >= 30),
        "qHistogram": [{"count": counts[q], "q": q} for q in sorted_qs],
        "recordCount": len(quals),
        "sumQ": sum(q * c for q, c in counts.items()),
        "totalBases": total_bases,
    }


def canonical_json(obj: dict[str, object]) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"))


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    qual_bin = root / "target" / "debug" / "moonwater-seq-qual"
    if not qual_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-seq-qual"], cwd=root, check=True)

    fixtures_dir = root / "crates" / "seq-qual" / "fixtures"
    cases = [
        (
            "sample-phred33.fq",
            "phred33",
            (fixtures_dir / "sample-phred33.fq").read_bytes(),
            (fixtures_dir / "expected-sample-phred33.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "sample-phred64.fq",
            "phred64",
            (fixtures_dir / "sample-phred64.fq").read_bytes(),
            (fixtures_dir / "expected-sample-phred64.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "empty.fq",
            "phred33",
            (fixtures_dir / "empty.fq").read_bytes(),
            (fixtures_dir / "expected-empty.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "boundary-scores-phred33",
            "phred33",
            b"@b\nACGTAC\n+\n!45>?~\n",
            None,
        ),
    ]

    for name, encoding, payload, golden in cases:
        ref = canonical_json(reference_qual_summary(payload, encoding))
        if golden is not None and ref != golden:
            print(f"FAIL golden mismatch for {name}:\n  ref={ref}\n  golden={golden}", file=sys.stderr)
            return 1
        proc = subprocess.run(
            [str(qual_bin), "--encoding", encoding],
            input=payload,
            capture_output=True,
            check=True,
        )
        observed = proc.stdout.decode("utf-8").strip()
        if observed != ref:
            print(f"FAIL {name}:\n  expected: {ref}\n  observed: {observed}", file=sys.stderr)
            return 1
        print(f"PASS seq-qual {name} ({encoding}): {observed}")

    bad = subprocess.run(
        [str(qual_bin), "--encoding", "phred64"],
        input=(fixtures_dir / "invalid-phred64.fq").read_bytes(),
        capture_output=True,
    )
    if bad.returncode != 2:
        print(f"FAIL expected exit 2 for invalid-phred64.fq, got {bad.returncode}", file=sys.stderr)
        return 1
    print("PASS seq-qual invalid-phred64.fq rejected (exit 2)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
