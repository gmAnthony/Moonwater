#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.bed-slop` v0.1.0.

Independently parses plain-text BED3+ intervals and .chrom.sizes / .fa.fai
genome tables, computes exact clamped coordinate extensions (both unstranded
and strand-aware 5'/3' with BED4+ passthrough), and cross-checks all canonical
fixtures, seeded randomized multi-chromosome datasets, and live `bedtools slop`
(including `-s -l -r`) byte-for-byte against BOTH:
  - standalone `moonwater-bed-slop -i ... -g ... -l ... -r ... [-s]`
  - unified `moonwater run moonwater.bed-slop --config ... --input-port intervals=... --input-port genome=...`
"""

from __future__ import annotations

import json
import random
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def parse_genome(data: bytes) -> dict[str, int]:
    sizes: dict[str, int] = {}
    for raw_line in data.splitlines():
        if not raw_line or raw_line.startswith(b"#"):
            continue
        fields = raw_line.split(b"\t")
        if len(fields) < 2:
            raise ValueError(f"genome line has <2 fields: {raw_line!r}")
        chrom = fields[0].decode("ascii")
        size = int(fields[1].decode("ascii"))
        if size < 1 or chrom in sizes:
            raise ValueError(f"invalid or duplicate chrom {chrom}")
        sizes[chrom] = size
    if not sizes:
        raise ValueError("empty genome")
    return sizes


def reference_bed_slop(
    intervals_bytes: bytes,
    genome_bytes: bytes,
    left: int,
    right: int,
    strand_aware: bool,
) -> bytes:
    sizes = parse_genome(genome_bytes)
    out_lines: list[bytes] = []
    for raw_line in intervals_bytes.splitlines():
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
        if chrom not in sizes:
            raise ValueError(f"unknown chrom {chrom}")
        chrom_size = sizes[chrom]
        if end > chrom_size:
            raise ValueError(f"end {end} > size {chrom_size}")

        if strand_aware:
            if len(fields) < 6 or fields[5] not in (b"+", b"-"):
                raise ValueError("invalid strand")
            if fields[5] == b"-":
                add_l, add_r = right, left
            else:
                add_l, add_r = left, right
        else:
            add_l, add_r = left, right

        new_start = max(0, start - add_l)
        new_end = min(chrom_size, end + add_r)
        out_fields = [
            fields[0],
            str(new_start).encode("ascii"),
            str(new_end).encode("ascii"),
            *fields[3:],
        ]
        out_lines.append(b"\t".join(out_fields) + b"\n")
    return b"".join(out_lines)


def strip_headers_for_bedtools(intervals_bytes: bytes) -> bytes:
    out: list[bytes] = []
    for raw_line in intervals_bytes.splitlines():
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
        out.append(raw_line + b"\n")
    return b"".join(out)


def strip_genome_comments(genome_bytes: bytes) -> bytes:
    sizes = parse_genome(genome_bytes)
    return "".join(f"{c}\t{sz}\n" for c, sz in sizes.items()).encode("ascii")


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("bedtools") is None:
        print("ERROR: bedtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    root = Path(__file__).resolve().parents[2]
    standalone_bin = root / "target" / "debug" / "moonwater-bed-slop"
    cli_bin = root / "target" / "debug" / "moonwater"
    if not standalone_bin.exists():
        subprocess.run(
            ["cargo", "build", "-p", "moonwater-bed-slop"], cwd=root, check=True
        )
    if not cli_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=root, check=True)

    bedtools_bin = shutil.which("bedtools")
    bedtools_version = None
    if bedtools_bin:
        bedtools_version = subprocess.run(
            [bedtools_bin, "--version"], capture_output=True, text=True, check=True
        ).stdout.strip()

    fx = root / "crates" / "bed-slop" / "fixtures"
    genome_path = fx / "genome.chrom.sizes"
    fixture_cases = [
        (
            "intervals.bed (unstranded l=5 r=10)",
            fx / "intervals.bed",
            genome_path,
            5,
            10,
            False,
            fx / "expected-unstranded.bed",
        ),
        (
            "intervals.bed (strand-aware l=5 r=10)",
            fx / "intervals.bed",
            genome_path,
            5,
            10,
            True,
            fx / "expected-strand-aware.bed",
        ),
        (
            "bed3-intervals.bed (unstranded l=15 r=10)",
            fx / "bed3-intervals.bed",
            genome_path,
            15,
            10,
            False,
            fx / "expected-bed3.bed",
        ),
    ]

    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        for label, iv_path, g_path, left, right, strand_aware, golden_path in fixture_cases:
            iv_bytes = iv_path.read_bytes()
            g_bytes = g_path.read_bytes()
            golden = golden_path.read_bytes()

            ref = reference_bed_slop(iv_bytes, g_bytes, left, right, strand_aware)
            if ref != golden:
                print(
                    f"FAIL golden mismatch for {label}:\n  ref={ref!r}\n  golden={golden!r}",
                    file=sys.stderr,
                )
                return 1

            sa_cmd = [
                str(standalone_bin),
                "-i",
                str(iv_path),
                "-g",
                str(g_path),
                "-l",
                str(left),
                "-r",
                str(right),
            ]
            if strand_aware:
                sa_cmd.append("-s")
            standalone = subprocess.run(sa_cmd, capture_output=True, check=True)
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
                    "moonwater.bed-slop",
                    "--config",
                    json.dumps(
                        {
                            "chromMismatchPolicy": "reject",
                            "left": left,
                            "right": right,
                            "strandAware": strand_aware,
                        },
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

            if bedtools_bin:
                bt_bed = tmp / "clean.bed"
                bt_g = tmp / "clean.genome"
                bt_bed.write_bytes(strip_headers_for_bedtools(iv_bytes))
                bt_g.write_bytes(strip_genome_comments(g_bytes))
                bt_cmd = [
                    bedtools_bin,
                    "slop",
                    "-i",
                    str(bt_bed),
                    "-g",
                    str(bt_g),
                    "-l",
                    str(left),
                    "-r",
                    str(right),
                ]
                if strand_aware:
                    bt_cmd.append("-s")
                bt = subprocess.run(bt_cmd, capture_output=True, check=True)
                if bt.stdout != ref:
                    print(
                        f"FAIL bedtools slop {label}:\n  moonwater={ref!r}\n  bedtools={bt.stdout!r}",
                        file=sys.stderr,
                    )
                    return 1

            print(f"PASS bed-slop {label}: {len(ref)}B")

        # Fail-closed error fixtures (exit code 2, 0 stdout bytes)
        for err_label, bad_bed, strand_aware in [
            ("invalid_strand", fx / "invalid-strand.bed", True),
            ("chrom_naming_mismatch", fx / "mismatch-intervals.bed", False),
            ("coordinate_out_of_bounds", fx / "oob-intervals.bed", False),
        ]:
            sa_cmd = [
                str(standalone_bin),
                "-i",
                str(bad_bed),
                "-g",
                str(genome_path),
                "-l",
                "5",
                "-r",
                "10",
            ]
            if strand_aware:
                sa_cmd.append("-s")
            cli_cmd = [
                str(cli_bin),
                "run",
                "moonwater.bed-slop",
                "--config",
                json.dumps(
                    {
                        "chromMismatchPolicy": "reject",
                        "left": 5,
                        "right": 10,
                        "strandAware": strand_aware,
                    },
                    separators=(",", ":"),
                ),
                "--input-port",
                f"intervals={bad_bed}",
                "--input-port",
                f"genome={genome_path}",
            ]
            for bin_label, cmd in [("standalone", sa_cmd), ("cli", cli_cmd)]:
                res = subprocess.run(cmd, capture_output=True)
                if res.returncode != 2 or res.stdout != b"":
                    print(
                        f"FAIL {bin_label} expected exit 2 + empty stdout on {err_label}, got rc={res.returncode} stdout={res.stdout!r}",
                        file=sys.stderr,
                    )
                    return 1
            print(f"PASS bed-slop fail-closed {err_label} (exit 2)")

        # Seeded randomized trials against Python oracle and live bedtools slop
        rng = random.Random(20261210)
        chroms = [("chr1", 120), ("chr2", 80), ("chrX", 95), ("chrM", 40)]
        g_bytes = "".join(f"{c}\t{sz}\n" for c, sz in chroms).encode("ascii")
        g_file = tmp / "rand.genome"
        g_file.write_bytes(g_bytes)

        for trial in range(25):
            n = rng.randint(0, 40)
            rows = []
            for idx in range(n):
                c, sz = rng.choice(chroms)
                a = rng.randrange(0, sz)
                b = rng.randrange(0, sz + 1)
                if a == b:
                    b = a + 1 if a + 1 <= sz else a
                    a = b - 1 if a == b else a
                s, e = (a, b) if a < b else (b, a)
                strand = rng.choice(["+", "-"])
                rows.append(f"{c}\t{s}\t{e}\tfeat{idx}\t{idx * 10}\t{strand}\tnote_{trial}\n")
            iv_bytes = "".join(rows).encode("ascii")
            iv_file = tmp / f"rand_{trial}.bed"
            iv_file.write_bytes(iv_bytes)

            left = rng.choice([0, 1, 5, 17, 200])
            right = rng.choice([0, 2, 10, 31, 250])
            for strand_aware in (False, True):
                ref = reference_bed_slop(iv_bytes, g_bytes, left, right, strand_aware)

                sa_cmd = [
                    str(standalone_bin),
                    "-i",
                    str(iv_file),
                    "-g",
                    str(g_file),
                    "-l",
                    str(left),
                    "-r",
                    str(right),
                ]
                if strand_aware:
                    sa_cmd.append("-s")
                standalone = subprocess.run(sa_cmd, capture_output=True, check=True)
                assert standalone.stdout == ref, f"standalone mismatch trial {trial}"

                cli = subprocess.run(
                    [
                        str(cli_bin),
                        "run",
                        "moonwater.bed-slop",
                        "--config",
                        json.dumps(
                            {
                                "chromMismatchPolicy": "reject",
                                "left": left,
                                "right": right,
                                "strandAware": strand_aware,
                            },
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
                assert cli.stdout == ref, f"cli mismatch trial {trial}"

                if bedtools_bin:
                    bt_cmd = [
                        bedtools_bin,
                        "slop",
                        "-i",
                        str(iv_file),
                        "-g",
                        str(g_file),
                        "-l",
                        str(left),
                        "-r",
                        str(right),
                    ]
                    if strand_aware:
                        bt_cmd.append("-s")
                    bt = subprocess.run(bt_cmd, capture_output=True, check=True)
                    assert bt.stdout == ref, f"bedtools mismatch trial {trial}"

        bt_note = f" + live {bedtools_version}" if bedtools_version else ""
        print(
            f"PASS bed-slop: 3 fixtures + 3 fail-closed checks + 25 randomized trials x 2 modes verified{bt_note}."
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
