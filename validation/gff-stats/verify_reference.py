#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.gff-stats` v0.1.0.

Independently parses plain-text GFF3 (with `##FASTA` termination) and GTF
records, computes exact featureTypeCounts, per-seqid counts and spans,
strandCounts, and exact discrete lower medianLength, and verifies both
`moonwater-gff-stats` and `moonwater run moonwater.gff-stats` match canonical
JSON byte-for-byte.
"""

from __future__ import annotations

import json
import math
import subprocess
import sys
from collections import defaultdict
from pathlib import Path


def parse_gff(data: bytes, fmt: str) -> list[tuple[str, str, int, int, str]]:
    records: list[tuple[str, str, int, int, str]] = []
    for raw_line in data.splitlines():
        if not raw_line:
            continue
        if fmt == "gff3" and raw_line == b"##FASTA":
            break
        if raw_line.startswith(b"#"):
            continue
        cols = raw_line.split(b"\t")
        if len(cols) != 9:
            raise ValueError(f"expected 9 fields, found {len(cols)}")
        seqid = cols[0].decode("ascii")
        _source = cols[1].decode("ascii")
        ftype = cols[2].decode("ascii")
        start = int(cols[3].decode("ascii"))
        end = int(cols[4].decode("ascii"))
        if start < 1 or start > end:
            raise ValueError(f"invalid 1-based closed interval [{start}, {end}]")
        score = cols[5].decode("ascii")
        if score != ".":
            val = float(score)
            if not math.isfinite(val):
                raise ValueError(f"non-finite score {score!r}")
        strand = cols[6].decode("ascii")
        if strand not in {"+", "-", ".", "?"}:
            raise ValueError(f"invalid strand {strand!r}")
        phase = cols[7].decode("ascii")
        if phase not in {"0", "1", "2", "."}:
            raise ValueError(f"invalid phase {phase!r}")
        cols[8].decode("utf-8")
        records.append((seqid, ftype, start, end, strand))
    return records


def reference_gff_stats(data: bytes, fmt: str) -> dict[str, object]:
    records = parse_gff(data, fmt)
    if not records:
        return {
            "featureTypeCounts": [],
            "maxLength": None,
            "medianLength": None,
            "minLength": None,
            "recordCount": 0,
            "seqidCount": 0,
            "seqids": [],
            "strandCounts": {"minus": 0, "plus": 0, "unknown": 0, "unstranded": 0},
            "totalSpanBases": 0,
        }

    ft_counts: dict[str, int] = defaultdict(int)
    seq_counts: dict[str, int] = defaultdict(int)
    seq_spans: dict[str, int] = defaultdict(int)
    strands = {"minus": 0, "plus": 0, "unknown": 0, "unstranded": 0}
    lengths: list[int] = []

    for seqid, ftype, start, end, strand in records:
        length = end - start + 1
        lengths.append(length)
        ft_counts[ftype] += 1
        seq_counts[seqid] += 1
        seq_spans[seqid] += length
        if strand == "+":
            strands["plus"] += 1
        elif strand == "-":
            strands["minus"] += 1
        elif strand == "?":
            strands["unknown"] += 1
        else:
            strands["unstranded"] += 1

    lengths.sort()
    feature_type_rows = [
        {"count": ft_counts[ft], "featureType": ft}
        for ft in sorted(ft_counts.keys(), key=lambda s: s.encode("utf-8"))
    ]
    seqid_rows = [
        {
            "recordCount": seq_counts[s],
            "seqid": s,
            "totalSpanBases": seq_spans[s],
        }
        for s in sorted(seq_counts.keys(), key=lambda s: s.encode("ascii"))
    ]

    return {
        "featureTypeCounts": feature_type_rows,
        "maxLength": lengths[-1],
        "medianLength": lengths[(len(lengths) - 1) // 2],
        "minLength": lengths[0],
        "recordCount": len(records),
        "seqidCount": len(seqid_rows),
        "seqids": seqid_rows,
        "strandCounts": strands,
        "totalSpanBases": sum(lengths),
    }


def canonical_json(obj: dict[str, object]) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"))


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    stats_bin = root / "target" / "debug" / "moonwater-gff-stats"
    cli_bin = root / "target" / "debug" / "moonwater"
    if not stats_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-gff-stats"], cwd=root, check=True)
    if not cli_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=root, check=True)

    fixtures_dir = root / "crates" / "gff-stats" / "fixtures"
    cases = [
        (
            "sample.gff3",
            "gff3",
            (fixtures_dir / "sample.gff3").read_bytes(),
            (fixtures_dir / "expected-gff3.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "sample.gtf",
            "gtf",
            (fixtures_dir / "sample.gtf").read_bytes(),
            (fixtures_dir / "expected-gtf.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "empty.gff3",
            "gff3",
            (fixtures_dir / "empty.gff3").read_bytes(),
            (fixtures_dir / "expected-empty.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "crlf-and-special-json-chars",
            "gff3",
            (
                b"##gff-version 3\r\n"
                b'chr"1\\a\tRefSeq\tgene\t1\t10\t.\t+\t.\tID=g1;Name=a%20b\r\n'
                b"chr1\tRefSeq\texon\t5\t24\t1.25\t-\t.\tID=e1\r\n"
                b"##FASTA\r\n>chr1\r\nACGT\r\n"
            ),
            None,
        ),
    ]

    for name, fmt, payload, golden in cases:
        ref = canonical_json(reference_gff_stats(payload, fmt))
        if golden is not None and ref != golden:
            print(
                f"FAIL golden mismatch for {name}:\n  ref={ref}\n  golden={golden}",
                file=sys.stderr,
            )
            return 1

        proc = subprocess.run(
            [str(stats_bin), "--format", fmt],
            input=payload,
            capture_output=True,
            check=True,
        )
        observed = proc.stdout.decode("utf-8").strip()
        if observed != ref:
            print(
                f"FAIL standalone {name}:\n  expected: {ref}\n  observed: {observed}",
                file=sys.stderr,
            )
            return 1

        cfg = json.dumps({"format": fmt}, separators=(",", ":"))
        cli_proc = subprocess.run(
            [str(cli_bin), "run", "moonwater.gff-stats", "--config", cfg],
            input=payload,
            capture_output=True,
            check=True,
        )
        cli_observed = cli_proc.stdout.decode("utf-8").strip()
        if cli_observed != ref:
            print(
                f"FAIL moonwater CLI {name}:\n  expected: {ref}\n  observed: {cli_observed}",
                file=sys.stderr,
            )
            return 1
        print(f"PASS gff-stats {name}: {observed}")

    bad = subprocess.run(
        [str(stats_bin), "--format", "gff3"],
        input=(fixtures_dir / "malformed-zero-start.gff3").read_bytes(),
        capture_output=True,
    )
    if bad.returncode != 2:
        print(
            f"FAIL expected exit 2 for malformed-zero-start.gff3, got {bad.returncode}",
            file=sys.stderr,
        )
        return 1
    print("PASS gff-stats malformed-zero-start.gff3 rejected (exit 2)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
