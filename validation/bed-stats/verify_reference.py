#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.bed-stats` v0.1.0.

Independently parses plain-text BED3+ intervals, computes exact per-chromosome
and genome-wide raw and merged union statistics plus exact discrete lower
median length, and verifies `moonwater-bed-stats` and `moonwater run` match
canonical JSON byte-for-byte.
"""

from __future__ import annotations

import json
import subprocess
import sys
from collections import defaultdict
from pathlib import Path


def parse_bed3(data: bytes) -> list[tuple[str, int, int]]:
    intervals: list[tuple[str, int, int]] = []
    for raw_line in data.splitlines():
        if not raw_line:
            continue
        if (
            raw_line.startswith(b"#")
            or raw_line.startswith(b"track ")
            or raw_line.startswith(b"track\t")
            or raw_line.startswith(b"browser ")
            or raw_line.startswith(b"browser\t")
        ):
            continue
        fields = raw_line.split(b"\t")
        if len(fields) < 3:
            raise ValueError(f"too few fields: {raw_line!r}")
        chrom = fields[0].decode("ascii")
        start = int(fields[1].decode("ascii"))
        end = int(fields[2].decode("ascii"))
        if start >= end:
            raise ValueError(f"invalid interval [{start}, {end})")
        intervals.append((chrom, start, end))
    return intervals


def reference_bed_stats(data: bytes) -> dict[str, object]:
    intervals = parse_bed3(data)
    if not intervals:
        return {
            "chromCount": 0,
            "chromosomes": [],
            "intervalCount": 0,
            "maxLength": None,
            "medianLength": None,
            "mergedBases": 0,
            "mergedIntervalCount": 0,
            "minLength": None,
            "totalBases": 0,
        }

    lengths = sorted(end - start for _, start, end in intervals)
    by_chrom: dict[str, list[tuple[int, int]]] = defaultdict(list)
    for chrom, start, end in intervals:
        by_chrom[chrom].append((start, end))

    chrom_rows = []
    merged_bases_total = 0
    merged_intervals_total = 0

    for chrom in sorted(by_chrom.keys(), key=lambda c: c.encode("ascii")):
        ivs = sorted(by_chrom[chrom])
        c_total = sum(e - s for s, e in ivs)
        cur_s, cur_e = ivs[0]
        c_merged_count = 0
        c_merged_bases = 0
        for s, e in ivs[1:]:
            if s <= cur_e:
                if e > cur_e:
                    cur_e = e
            else:
                c_merged_count += 1
                c_merged_bases += cur_e - cur_s
                cur_s, cur_e = s, e
        c_merged_count += 1
        c_merged_bases += cur_e - cur_s

        merged_bases_total += c_merged_bases
        merged_intervals_total += c_merged_count
        chrom_rows.append(
            {
                "chrom": chrom,
                "intervalCount": len(ivs),
                "mergedBases": c_merged_bases,
                "mergedIntervalCount": c_merged_count,
                "totalBases": c_total,
            }
        )

    return {
        "chromCount": len(chrom_rows),
        "chromosomes": chrom_rows,
        "intervalCount": len(intervals),
        "maxLength": lengths[-1],
        "medianLength": lengths[(len(lengths) - 1) // 2],
        "mergedBases": merged_bases_total,
        "mergedIntervalCount": merged_intervals_total,
        "minLength": lengths[0],
        "totalBases": sum(lengths),
    }


def canonical_json(obj: dict[str, object]) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"))


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    stats_bin = root / "target" / "debug" / "moonwater-bed-stats"
    cli_bin = root / "target" / "debug" / "moonwater"
    if not stats_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-bed-stats"], cwd=root, check=True)
    if not cli_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=root, check=True)

    fixtures_dir = root / "crates" / "bed-stats" / "fixtures"
    cases = [
        (
            "unsorted.bed",
            (fixtures_dir / "unsorted.bed").read_bytes(),
            (fixtures_dir / "expected-unsorted.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "even-median.bed",
            (fixtures_dir / "even-median.bed").read_bytes(),
            (fixtures_dir / "expected-even-median.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "empty.bed",
            (fixtures_dir / "empty.bed").read_bytes(),
            (fixtures_dir / "expected-empty.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "crlf-and-special-chrom",
            b'chr"1\\a\t0\t10\r\nchr1\t5\t25\r\nchr1\t25\t30\r\n',
            None,
        ),
    ]

    for name, payload, golden in cases:
        ref = canonical_json(reference_bed_stats(payload))
        if golden is not None and ref != golden:
            print(
                f"FAIL golden mismatch for {name}:\n  ref={ref}\n  golden={golden}",
                file=sys.stderr,
            )
            return 1

        proc = subprocess.run(
            [str(stats_bin)],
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

        cli_proc = subprocess.run(
            [str(cli_bin), "run", "moonwater.bed-stats", "--config", "{}"],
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
        print(f"PASS bed-stats {name}: {observed}")

    bad = subprocess.run(
        [str(stats_bin)],
        input=(fixtures_dir / "malformed-empty-interval.bed").read_bytes(),
        capture_output=True,
    )
    if bad.returncode != 2:
        print(
            f"FAIL expected exit 2 for malformed-empty-interval.bed, got {bad.returncode}",
            file=sys.stderr,
        )
        return 1
    print("PASS bed-stats malformed-empty-interval.bed rejected (exit 2)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
