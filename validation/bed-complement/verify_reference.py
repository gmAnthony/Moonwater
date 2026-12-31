#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.bed-complement` v0.1.0.

Independently parses plain-text BED3+ intervals and .chrom.sizes / .fa.fai
genome tables, computes exact genomic complements [0, L_c) \\ union(intervals_c)
for `genome` and `lexicographic` chromosome orders, and cross-checks all
canonical fixtures, a discrete coordinate-set oracle, seeded randomized
multi-chromosome datasets, and live `bedtools complement` (when installed)
byte-for-byte against BOTH:
  - standalone `moonwater-bed-complement -i ... -g ... --chrom-order ...`
  - unified `moonwater run moonwater.bed-complement --config ... --input-port intervals=... --input-port genome=...`
"""

from __future__ import annotations

import json
import random
import os
import shutil
import subprocess
import sys
import tempfile
from collections import defaultdict
from pathlib import Path


def parse_genome(data: bytes) -> list[tuple[str, int]]:
    entries: list[tuple[str, int]] = []
    seen: set[str] = set()
    for raw_line in data.splitlines():
        if not raw_line or raw_line.startswith(b"#"):
            continue
        fields = raw_line.split(b"\t")
        if len(fields) < 2:
            raise ValueError(f"genome line has <2 fields: {raw_line!r}")
        chrom = fields[0].decode("ascii")
        size = int(fields[1].decode("ascii"))
        if size < 1:
            raise ValueError(f"invalid chrom size {size}")
        if chrom in seen:
            raise ValueError(f"duplicate chrom {chrom}")
        seen.add(chrom)
        entries.append((chrom, size))
    if not entries:
        raise ValueError("empty genome")
    return entries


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


def reference_bed_complement(
    intervals_bytes: bytes, genome_bytes: bytes, chrom_order: str
) -> bytes:
    genome = parse_genome(genome_bytes)
    size_by_chrom = dict(genome)
    by_chrom: dict[str, list[tuple[int, int]]] = defaultdict(list)
    for chrom, start, end in parse_bed3(intervals_bytes):
        if chrom not in size_by_chrom:
            raise ValueError(f"unknown chrom {chrom}")
        if end > size_by_chrom[chrom]:
            raise ValueError(f"end {end} > size {size_by_chrom[chrom]}")
        by_chrom[chrom].append((start, end))

    if chrom_order == "genome":
        ordered = genome
    elif chrom_order == "lexicographic":
        ordered = sorted(genome, key=lambda pair: pair[0].encode("ascii"))
    else:
        raise ValueError(f"invalid chrom_order {chrom_order}")

    lines: list[str] = []
    for chrom, chrom_size in ordered:
        merged = merge_intervals(by_chrom.get(chrom, []))
        cursor = 0
        for s, e in merged:
            if cursor < s:
                lines.append(f"{chrom}\t{cursor}\t{s}\n")
            cursor = e
        if cursor < chrom_size:
            lines.append(f"{chrom}\t{cursor}\t{chrom_size}\n")
    return "".join(lines).encode("ascii")


def coord_set_complement_oracle(
    intervals_bytes: bytes, genome_bytes: bytes, chrom_order: str
) -> bytes:
    """Completely independent discrete integer coordinate-set oracle."""
    genome = parse_genome(genome_bytes)
    covered: dict[str, set[int]] = defaultdict(set)
    for chrom, s, e in parse_bed3(intervals_bytes):
        covered[chrom].update(range(s, e))

    ordered = (
        genome
        if chrom_order == "genome"
        else sorted(genome, key=lambda pair: pair[0].encode("ascii"))
    )
    lines: list[str] = []
    for chrom, chrom_size in ordered:
        cov = covered.get(chrom, set())
        x = 0
        while x < chrom_size:
            if x in cov:
                x += 1
                continue
            start = x
            while x < chrom_size and x not in cov:
                x += 1
            lines.append(f"{chrom}\t{start}\t{x}\n")
    return "".join(lines).encode("ascii")


def sort_bed_for_bedtools(intervals_bytes: bytes, genome_bytes: bytes) -> bytes:
    """Sort BED3 rows into genome order so `bedtools complement` accepts them."""
    genome = parse_genome(genome_bytes)
    rank = {c: idx for idx, (c, _) in enumerate(genome)}
    rows = parse_bed3(intervals_bytes)
    rows.sort(key=lambda r: (rank[r[0]], r[1], r[2]))
    return "".join(f"{c}\t{s}\t{e}\n" for c, s, e in rows).encode("ascii")


def strip_genome_comments(genome_bytes: bytes) -> bytes:
    return "".join(
        f"{c}\t{sz}\n" for c, sz in parse_genome(genome_bytes)
    ).encode("ascii")


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("bedtools") is None:
        print("ERROR: bedtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    root = Path(__file__).resolve().parents[2]
    standalone_bin = root / "target" / "debug" / "moonwater-bed-complement"
    cli_bin = root / "target" / "debug" / "moonwater"
    if not standalone_bin.exists():
        subprocess.run(
            ["cargo", "build", "-p", "moonwater-bed-complement"], cwd=root, check=True
        )
    if not cli_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=root, check=True)

    bedtools_bin = shutil.which("bedtools")
    bedtools_version = None
    if bedtools_bin:
        bedtools_version = subprocess.run(
            [bedtools_bin, "--version"], capture_output=True, text=True, check=True
        ).stdout.strip()

    fx = root / "crates" / "bed-complement" / "fixtures"
    genome_path = fx / "genome.chrom.sizes"
    fixture_cases = [
        (
            "intervals.bed (genome order)",
            fx / "intervals.bed",
            genome_path,
            "genome",
            fx / "expected-genome-order.bed",
        ),
        (
            "intervals.bed (lexicographic order)",
            fx / "intervals.bed",
            genome_path,
            "lexicographic",
            fx / "expected-lexicographic.bed",
        ),
        (
            "empty.bed (genome order)",
            fx / "empty.bed",
            genome_path,
            "genome",
            fx / "expected-empty-genome.bed",
        ),
    ]

    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        for label, iv_path, g_path, order, golden_path in fixture_cases:
            iv_bytes = iv_path.read_bytes()
            g_bytes = g_path.read_bytes()
            golden = golden_path.read_bytes()

            ref = reference_bed_complement(iv_bytes, g_bytes, order)
            cs_ref = coord_set_complement_oracle(iv_bytes, g_bytes, order)
            if ref != golden or cs_ref != golden:
                print(
                    f"FAIL oracle/golden mismatch for {label}:\n  ref={ref!r}\n  golden={golden!r}",
                    file=sys.stderr,
                )
                return 1

            standalone = subprocess.run(
                [
                    str(standalone_bin),
                    "-i",
                    str(iv_path),
                    "-g",
                    str(g_path),
                    "--chrom-order",
                    order,
                ],
                capture_output=True,
                check=True,
            )
            if standalone.stdout != ref:
                print(
                    f"FAIL standalone {label}:\n  want={ref!r}\n  got={standalone.stdout!r}",
                    file=sys.stderr,
                )
                return 1

            cli = subprocess.run(
                [
                    str(cli_bin),
                    "run",
                    "moonwater.bed-complement",
                    "--config",
                    json.dumps(
                        {"chromMismatchPolicy": "reject", "chromOrder": order},
                        separators=(",", ":"),
                    ),
                    "--input-port",
                    f"intervals={iv_path}",
                    "--input-port",
                    f"genome={g_path}",
                ],
                capture_output=True,
                check=True,
            )
            if cli.stdout != ref:
                print(
                    f"FAIL moonwater CLI {label}:\n  want={ref!r}\n  got={cli.stdout!r}",
                    file=sys.stderr,
                )
                return 1

            if bedtools_bin and order == "genome":
                bt_bed = tmp / "sorted.bed"
                bt_g = tmp / "clean.genome"
                bt_bed.write_bytes(sort_bed_for_bedtools(iv_bytes, g_bytes))
                bt_g.write_bytes(strip_genome_comments(g_bytes))
                bt = subprocess.run(
                    [bedtools_bin, "complement", "-i", str(bt_bed), "-g", str(bt_g)],
                    capture_output=True,
                    check=True,
                )
                if bt.stdout != ref:
                    print(
                        f"FAIL bedtools complement {label}:\n  moonwater={ref!r}\n  bedtools={bt.stdout!r}",
                        file=sys.stderr,
                    )
                    return 1

            print(f"PASS bed-complement {label}: {len(ref)}B")

        # Fail-closed error fixtures (exit code 2, 0 stdout bytes)
        for err_label, bad_bed in [
            ("chrom_naming_mismatch", fx / "mismatch-intervals.bed"),
            ("coordinate_out_of_bounds", fx / "oob-intervals.bed"),
        ]:
            for bin_label, cmd in [
                (
                    "standalone",
                    [str(standalone_bin), "-i", str(bad_bed), "-g", str(genome_path)],
                ),
                (
                    "cli",
                    [
                        str(cli_bin),
                        "run",
                        "moonwater.bed-complement",
                        "--config",
                        "{}",
                        "--input-port",
                        f"intervals={bad_bed}",
                        "--input-port",
                        f"genome={genome_path}",
                    ],
                ),
            ]:
                res = subprocess.run(cmd, capture_output=True)
                if res.returncode != 2 or res.stdout != b"":
                    print(
                        f"FAIL {bin_label} expected exit 2 + empty stdout on {err_label}, got rc={res.returncode} stdout={res.stdout!r}",
                        file=sys.stderr,
                    )
                    return 1
            print(f"PASS bed-complement fail-closed {err_label} (exit 2)")

        # Seeded randomized trials against Python oracle, coord-set oracle, and bedtools complement
        rng = random.Random(20261209)
        chroms = [("chrZ", 80), ("chr2", 60), ("chr10", 45), ("chr1", 70), ("chrM", 30)]
        g_bytes = "".join(f"{c}\t{sz}\n" for c, sz in chroms).encode("ascii")
        g_file = tmp / "rand.genome"
        g_file.write_bytes(g_bytes)

        for trial in range(25):
            n = rng.randint(0, 40)
            rows = []
            for _ in range(n):
                c, sz = rng.choice(chroms)
                a = rng.randrange(0, sz)
                b = rng.randrange(0, sz + 1)
                if a == b:
                    b = a + 1 if a + 1 <= sz else a
                    a = b - 1 if a == b else a
                s, e = (a, b) if a < b else (b, a)
                rows.append(f"{c}\t{s}\t{e}\trec{trial}\n")
            iv_bytes = "".join(rows).encode("ascii")
            iv_file = tmp / f"rand_{trial}.bed"
            iv_file.write_bytes(iv_bytes)

            for order in ("genome", "lexicographic"):
                ref = reference_bed_complement(iv_bytes, g_bytes, order)
                cs_ref = coord_set_complement_oracle(iv_bytes, g_bytes, order)
                assert ref == cs_ref, f"oracle mismatch trial {trial} ({order})"

                standalone = subprocess.run(
                    [
                        str(standalone_bin),
                        "-i",
                        str(iv_file),
                        "-g",
                        str(g_file),
                        "--chrom-order",
                        order,
                    ],
                    capture_output=True,
                    check=True,
                )
                assert standalone.stdout == ref, f"standalone mismatch trial {trial} ({order})"

                cli = subprocess.run(
                    [
                        str(cli_bin),
                        "run",
                        "moonwater.bed-complement",
                        "--config",
                        json.dumps(
                            {"chromMismatchPolicy": "reject", "chromOrder": order},
                            separators=(",", ":"),
                        ),
                        "--input-port",
                        f"intervals={iv_file}",
                        "--input-port",
                        f"genome={g_file}",
                    ],
                    capture_output=True,
                    check=True,
                )
                assert cli.stdout == ref, f"cli mismatch trial {trial} ({order})"

                if bedtools_bin and order == "genome":
                    bt_bed = tmp / f"rand_{trial}_sorted.bed"
                    bt_bed.write_bytes(sort_bed_for_bedtools(iv_bytes, g_bytes))
                    bt = subprocess.run(
                        [bedtools_bin, "complement", "-i", str(bt_bed), "-g", str(g_file)],
                        capture_output=True,
                        check=True,
                    )
                    assert bt.stdout == ref, f"bedtools mismatch trial {trial}"

        bt_note = f" + live {bedtools_version}" if bedtools_version else ""
        print(
            f"PASS bed-complement: 3 fixtures + 2 fail-closed checks + 25 randomized trials x 2 orders verified{bt_note}."
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
