#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.bed-merge` v0.1.0.

Independently parses plain-text BED3+ intervals, sorts by ASCII chromosome order
and coordinates, merges intervals within `distance`, and verifies
`moonwater-bed-merge` and `moonwater run-recipe recipes/bed-merge-and-stats.json`
match byte-for-byte.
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


def reference_merge(data: bytes, distance: int) -> bytes:
    by_chrom: dict[str, list[tuple[int, int]]] = defaultdict(list)
    for chrom, start, end in parse_bed3(data):
        by_chrom[chrom].append((start, end))

    lines: list[str] = []
    for chrom in sorted(by_chrom.keys(), key=lambda c: c.encode("ascii")):
        ivs = sorted(by_chrom[chrom])
        cur_s, cur_e = ivs[0]
        for s, e in ivs[1:]:
            if s <= cur_e + distance:
                if e > cur_e:
                    cur_e = e
            else:
                lines.append(f"{chrom}\t{cur_s}\t{cur_e}\n")
                cur_s, cur_e = s, e
        lines.append(f"{chrom}\t{cur_s}\t{cur_e}\n")
    return "".join(lines).encode("ascii")


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    merge_bin = root / "target" / "debug" / "moonwater-bed-merge"
    cli_bin = root / "target" / "debug" / "moonwater"
    if not merge_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-bed-merge"], cwd=root, check=True)
    if not cli_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=root, check=True)

    fixtures_dir = root / "crates" / "bed-merge" / "fixtures"
    cases = [
        (
            "unsorted.bed (distance=0)",
            0,
            (fixtures_dir / "unsorted.bed").read_bytes(),
            (fixtures_dir / "expected-unsorted-d0.bed").read_bytes(),
        ),
        (
            "unsorted.bed (distance=5)",
            5,
            (fixtures_dir / "unsorted.bed").read_bytes(),
            (fixtures_dir / "expected-unsorted-d5.bed").read_bytes(),
        ),
        (
            "empty.bed (distance=0)",
            0,
            (fixtures_dir / "empty.bed").read_bytes(),
            (fixtures_dir / "expected-empty.bed").read_bytes(),
        ),
        (
            "crlf-and-bookended (distance=0)",
            0,
            b"chr10\t0\t5\r\nchr1\t5\t10\r\nchr1\t0\t5\r\nchr2\t10\t20\r\n",
            None,
        ),
    ]

    for name, distance, payload, golden in cases:
        ref = reference_merge(payload, distance)
        if golden is not None and ref != golden:
            print(
                f"FAIL golden mismatch for {name}:\n  ref={ref!r}\n  golden={golden!r}",
                file=sys.stderr,
            )
            return 1

        proc = subprocess.run(
            [str(merge_bin), "--distance", str(distance)],
            input=payload,
            capture_output=True,
            check=True,
        )
        if proc.stdout != ref:
            print(
                f"FAIL standalone {name}:\n  expected={ref!r}\n  observed={proc.stdout!r}",
                file=sys.stderr,
            )
            return 1

        cli_proc = subprocess.run(
            [
                str(cli_bin),
                "run",
                "moonwater.bed-merge",
                "--config",
                json.dumps({"distance": distance}, separators=(",", ":")),
            ],
            input=payload,
            capture_output=True,
            check=True,
        )
        if cli_proc.stdout != ref:
            print(
                f"FAIL moonwater CLI {name}:\n  expected={ref!r}\n  observed={cli_proc.stdout!r}",
                file=sys.stderr,
            )
            return 1
        print(f"PASS bed-merge {name}: {len(ref)}B")

    bad = subprocess.run(
        [str(merge_bin), "--distance", "0"],
        input=(fixtures_dir / "malformed-inverted.bed").read_bytes(),
        capture_output=True,
    )
    if bad.returncode != 2:
        print(f"FAIL expected exit 2 for malformed-inverted.bed, got {bad.returncode}", file=sys.stderr)
        return 1
    print("PASS bed-merge malformed-inverted.bed rejected (exit 2)")

    # Cross-check composed recipe moonwater.bed-merge-and-stats.
    recipe_path = root / "recipes" / "bed-merge-and-stats.json"
    recipe_proc = subprocess.run(
        [str(cli_bin), "run-recipe", str(recipe_path)],
        input=(fixtures_dir / "unsorted.bed").read_bytes(),
        capture_output=True,
        check=True,
    )
    observed_recipe = recipe_proc.stdout.decode("utf-8").strip()
    expected_recipe = (
        '{"chromCount":3,"chromosomes":['
        '{"chrom":"chr1","intervalCount":2,"mergedBases":25,"mergedIntervalCount":2,"totalBases":25},'
        '{"chrom":"chr10","intervalCount":1,"mergedBases":10,"mergedIntervalCount":1,"totalBases":10},'
        '{"chrom":"chr2","intervalCount":2,"mergedBases":45,"mergedIntervalCount":2,"totalBases":45}'
        '],"intervalCount":5,"maxLength":30,"medianLength":15,"mergedBases":80,"mergedIntervalCount":5,"minLength":10,"totalBases":80}'
    )
    if observed_recipe != expected_recipe:
        print(
            f"FAIL recipe bed-merge-and-stats:\n  expected: {expected_recipe}\n  observed: {observed_recipe}",
            file=sys.stderr,
        )
        return 1
    print(f"PASS recipe bed-merge-and-stats: {observed_recipe}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
