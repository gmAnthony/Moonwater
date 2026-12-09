#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.bed-intersect` v0.1.0.

Independently parses plain-text BED3+ intervals for ports `a` and `b`, computes
exact reference outputs for `intersect`, `keep-a`, and `exclude-a`, and
cross-checks all canonical fixtures plus seeded randomized multi-chromosome
datasets byte-for-byte against BOTH:
  - standalone `moonwater-bed-intersect -a ... -b ... --mode ...`
  - unified `moonwater run moonwater.bed-intersect --config ... --input-port a=... --input-port b=...`
"""

from __future__ import annotations

import json
import random
import subprocess
import sys
import tempfile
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


def merge_intervals(ivs: list[tuple[int, int]]) -> list[tuple[int, int]]:
    if not ivs:
        return []
    ordered = sorted(ivs)
    merged: list[tuple[int, int]] = []
    cur_s, cur_e = ordered[0]
    for s, e in ordered[1:]:
        if s <= cur_e:
            if e > cur_e:
                cur_e = e
        else:
            merged.append((cur_s, cur_e))
            cur_s, cur_e = s, e
    merged.append((cur_s, cur_e))
    return merged


def reference_bed_intersect(a_bytes: bytes, b_bytes: bytes, mode: str) -> bytes:
    a_rows = parse_bed3(a_bytes)
    b_rows = parse_bed3(b_bytes)

    a_by_chrom: dict[str, list[tuple[int, int]]] = defaultdict(list)
    for chrom, start, end in a_rows:
        a_by_chrom[chrom].append((start, end))

    b_by_chrom: dict[str, list[tuple[int, int]]] = defaultdict(list)
    for chrom, start, end in b_rows:
        b_by_chrom[chrom].append((start, end))

    lines: list[str] = []
    for chrom in sorted(a_by_chrom.keys(), key=lambda c: c.encode("ascii")):
        a_ivs = sorted(a_by_chrom[chrom])
        b_union = merge_intervals(b_by_chrom.get(chrom, []))

        if mode == "intersect":
            a_union = merge_intervals(a_ivs)
            for sa, ea in a_union:
                for sb, eb in b_union:
                    lo = max(sa, sb)
                    hi = min(ea, eb)
                    if lo < hi:
                        lines.append(f"{chrom}\t{lo}\t{hi}\n")
        elif mode == "keep-a":
            for sa, ea in a_ivs:
                if any(max(sa, sb) < min(ea, eb) for sb, eb in b_union):
                    lines.append(f"{chrom}\t{sa}\t{ea}\n")
        elif mode == "exclude-a":
            for sa, ea in a_ivs:
                if not any(max(sa, sb) < min(ea, eb) for sb, eb in b_union):
                    lines.append(f"{chrom}\t{sa}\t{ea}\n")
        else:
            raise ValueError(f"unsupported mode: {mode}")

    return "".join(lines).encode("ascii")


def coord_set_intersect_oracle(a_bytes: bytes, b_bytes: bytes) -> bytes:
    """Completely independent discrete integer coordinate-set oracle for intersect mode."""
    a_coords: dict[str, set[int]] = defaultdict(set)
    for chrom, s, e in parse_bed3(a_bytes):
        a_coords[chrom].update(range(s, e))
    b_coords: dict[str, set[int]] = defaultdict(set)
    for chrom, s, e in parse_bed3(b_bytes):
        b_coords[chrom].update(range(s, e))

    lines: list[str] = []
    for chrom in sorted(a_coords.keys(), key=lambda c: c.encode("ascii")):
        common = sorted(a_coords[chrom] & b_coords.get(chrom, set()))
        i = 0
        while i < len(common):
            start = common[i]
            end = start + 1
            while i + 1 < len(common) and common[i + 1] == end:
                i += 1
                end += 1
            lines.append(f"{chrom}\t{start}\t{end}\n")
            i += 1
    return "".join(lines).encode("ascii")


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    standalone_bin = root / "target" / "debug" / "moonwater-bed-intersect"
    cli_bin = root / "target" / "debug" / "moonwater"
    if not standalone_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-bed-intersect"], cwd=root, check=True)
    if not cli_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=root, check=True)

    fx = root / "crates" / "bed-intersect" / "fixtures"
    fixture_cases = [
        ("a.bed x b.bed (intersect)", fx / "a.bed", fx / "b.bed", "intersect", fx / "expected-intersect.bed"),
        ("a.bed x b.bed (keep-a)", fx / "a.bed", fx / "b.bed", "keep-a", fx / "expected-keep-a.bed"),
        ("a.bed x b.bed (exclude-a)", fx / "a.bed", fx / "b.bed", "exclude-a", fx / "expected-exclude-a.bed"),
        ("empty.bed x b.bed (intersect)", fx / "empty.bed", fx / "b.bed", "intersect", fx / "expected-empty.bed"),
        ("empty.bed x b.bed (keep-a)", fx / "empty.bed", fx / "b.bed", "keep-a", fx / "expected-empty.bed"),
        ("empty.bed x b.bed (exclude-a)", fx / "empty.bed", fx / "b.bed", "exclude-a", fx / "expected-empty.bed"),
    ]

    for label, path_a, path_b, mode, golden_path in fixture_cases:
        a_bytes = path_a.read_bytes()
        b_bytes = path_b.read_bytes()
        golden = golden_path.read_bytes()
        ref = reference_bed_intersect(a_bytes, b_bytes, mode)
        if ref != golden:
            print(f"FAIL golden mismatch for {label}:\n  ref={ref!r}\n  golden={golden!r}", file=sys.stderr)
            return 1
        if mode == "intersect":
            cs_ref = coord_set_intersect_oracle(a_bytes, b_bytes)
            if cs_ref != ref:
                print(f"FAIL coord-set oracle mismatch for {label}", file=sys.stderr)
                return 1

        standalone = subprocess.run(
            [str(standalone_bin), "-a", str(path_a), "-b", str(path_b), "--mode", mode],
            capture_output=True,
            check=True,
        )
        if standalone.stdout != ref:
            print(
                f"FAIL standalone {label}:\n  expected={ref!r}\n  observed={standalone.stdout!r}",
                file=sys.stderr,
            )
            return 1

        cli = subprocess.run(
            [
                str(cli_bin),
                "run",
                "moonwater.bed-intersect",
                "--config",
                json.dumps({"mode": mode}, separators=(",", ":")),
                "--input-port",
                f"a={path_a}",
                "--input-port",
                f"b={path_b}",
            ],
            capture_output=True,
            check=True,
        )
        if cli.stdout != ref:
            print(
                f"FAIL moonwater CLI {label}:\n  expected={ref!r}\n  observed={cli.stdout!r}",
                file=sys.stderr,
            )
            return 1

        print(f"PASS bed-intersect {label}: {len(ref)}B")

    # Malformed inverted interval rejected with exit code 2 on both binaries.
    for cmd_label, cmd in [
        ("standalone", [str(standalone_bin), "-a", str(fx / "invalid-inverted.bed"), "-b", str(fx / "b.bed")]),
        (
            "cli",
            [
                str(cli_bin),
                "run",
                "moonwater.bed-intersect",
                "--config",
                '{"mode":"intersect"}',
                "--input-port",
                f"a={fx / 'invalid-inverted.bed'}",
                "--input-port",
                f"b={fx / 'b.bed'}",
            ],
        ),
    ]:
        bad = subprocess.run(cmd, capture_output=True)
        if bad.returncode != 2:
            print(f"FAIL {cmd_label} expected exit 2 for invalid-inverted.bed, got {bad.returncode}", file=sys.stderr)
            return 1
    print("PASS bed-intersect invalid-inverted.bed rejected (exit 2)")

    # Seeded randomized differential tests across all 3 modes + symmetry + conservation.
    rng = random.Random(20261209)
    chroms = ["chr1", "chr2", "chr10", "chrX"]
    trials = 30
    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        for trial in range(trials):
            a_lines = [
                f"{rng.choice(chroms)}\t{s}\t{s + rng.randint(1, 15)}\n"
                for _ in range(rng.randint(0, 20))
                for s in [rng.randint(0, 45)]
            ]
            b_lines = [
                f"{rng.choice(chroms)}\t{s}\t{s + rng.randint(1, 15)}\n"
                for _ in range(rng.randint(0, 20))
                for s in [rng.randint(0, 45)]
            ]
            a_bytes = "".join(a_lines).encode("ascii")
            b_bytes = "".join(b_lines).encode("ascii")
            pa = tmp_dir / "a.bed"
            pb = tmp_dir / "b.bed"
            pa.write_bytes(a_bytes)
            pb.write_bytes(b_bytes)

            for mode in ("intersect", "keep-a", "exclude-a"):
                expected = reference_bed_intersect(a_bytes, b_bytes, mode)
                if mode == "intersect":
                    assert expected == coord_set_intersect_oracle(a_bytes, b_bytes)
                    assert expected == reference_bed_intersect(b_bytes, a_bytes, "intersect")

                s_out = subprocess.run(
                    [str(standalone_bin), "-a", str(pa), "-b", str(pb), "--mode", mode],
                    capture_output=True,
                    check=True,
                ).stdout
                c_out = subprocess.run(
                    [
                        str(cli_bin),
                        "run",
                        "moonwater.bed-intersect",
                        "--config",
                        json.dumps({"mode": mode}, separators=(",", ":")),
                        "--input-port",
                        f"a={pa}",
                        "--input-port",
                        f"b={pb}",
                    ],
                    capture_output=True,
                    check=True,
                ).stdout
                if s_out != expected or c_out != expected:
                    print(f"FAIL randomized trial {trial} mode={mode}", file=sys.stderr)
                    return 1

    print(f"PASS bed-intersect {trials} randomized multi-chrom trials across all 3 modes (symmetry + coord-set oracle)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
