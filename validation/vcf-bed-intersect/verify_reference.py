#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.vcf-bed-intersect` v0.1.0.

Independently parses plain-text BED3+ intervals (`regions`) and plain-text VCF 4.x
records (`variants`), computes exact VCF 4.x REF-span `[POS - 1, POS - 1 + len(REF))`
overlap filtering for `keep` and `exclude` modes plus the canonical silent
chromosome-naming mismatch guardrail (`chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`/`M`),
and cross-checks all canonical fixtures plus seeded randomized multi-chromosome
datasets byte-for-byte against BOTH:
  - standalone `moonwater-vcf-bed-intersect -v ... -r ... --mode ... --chrom-mismatch ...`
  - unified `moonwater run moonwater.vcf-bed-intersect --config ... --input-port regions=... --input-port variants=...`
"""

from __future__ import annotations

import json
import random
import subprocess
import sys
import tempfile
from collections import defaultdict
from pathlib import Path


def normalize_chrom(chrom: str) -> str:
    lower = chrom.lower()
    if len(lower) > 3 and lower.startswith("chr"):
        stripped = lower[3:]
    else:
        stripped = lower
    return "m" if stripped == "mt" else stripped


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
            raise ValueError(f"too few BED fields: {raw_line!r}")
        chrom = fields[0].decode("ascii")
        start = int(fields[1].decode("ascii"))
        end = int(fields[2].decode("ascii"))
        if start >= end:
            raise ValueError(f"invalid BED interval [{start}, {end})")
        intervals.append((chrom, start, end))
    return intervals


def parse_vcf4(data: bytes) -> tuple[list[bytes], list[tuple[str, int, str, bytes]]]:
    header_lines: list[bytes] = []
    records: list[tuple[str, int, str, bytes]] = []
    saw_chrom = False
    for raw_line in data.splitlines():
        if not saw_chrom:
            if not raw_line and not header_lines:
                continue
            header_lines.append(raw_line)
            if raw_line.startswith(b"#CHROM\t"):
                saw_chrom = True
            continue
        fields = raw_line.split(b"\t")
        chrom = fields[0].decode("ascii")
        pos = int(fields[1].decode("ascii"))
        ref = fields[3].decode("ascii")
        records.append((chrom, pos, ref, raw_line))
    if not saw_chrom:
        raise ValueError("missing #CHROM header line")
    return header_lines, records


class ChromMismatchError(Exception):
    def __init__(self, vcf_chrom: str, bed_chrom: str) -> None:
        super().__init__(f"mismatch: {vcf_chrom} vs {bed_chrom}")
        self.vcf_chrom = vcf_chrom
        self.bed_chrom = bed_chrom


def reference_vcf_bed_intersect(
    vcf_bytes: bytes,
    bed_bytes: bytes,
    mode: str,
    chrom_mismatch_policy: str,
) -> bytes:
    bed_rows = parse_bed3(bed_bytes)
    header_lines, vcf_rows = parse_vcf4(vcf_bytes)

    bed_by_chrom: dict[str, list[tuple[int, int]]] = defaultdict(list)
    for chrom, start, end in bed_rows:
        bed_by_chrom[chrom].append((start, end))

    if chrom_mismatch_policy == "reject" and bed_rows and vcf_rows:
        vcf_chroms = {chrom for chrom, _, _, _ in vcf_rows}
        bed_chroms = set(bed_by_chrom.keys())
        if not (vcf_chroms & bed_chroms):
            mismatches = [
                (vc, bc)
                for vc in vcf_chroms
                for bc in bed_chroms
                if normalize_chrom(vc) == normalize_chrom(bc)
            ]
            if mismatches:
                vc, bc = min(mismatches)
                raise ChromMismatchError(vc, bc)

    out_lines: list[bytes] = list(header_lines)
    for chrom, pos, ref, raw_line in vcf_rows:
        v_start = pos - 1
        v_end = v_start + len(ref)
        overlaps = any(
            max(v_start, b_start) < min(v_end, b_end)
            for b_start, b_end in bed_by_chrom.get(chrom, ())
        )
        keep = overlaps if mode == "keep" else not overlaps
        if keep:
            out_lines.append(raw_line)
    return b"\n".join(out_lines) + b"\n"


def coord_set_oracle(vcf_bytes: bytes, bed_bytes: bytes, mode: str) -> bytes:
    """Completely independent integer coordinate-set oracle."""
    bed_coords: dict[str, set[int]] = defaultdict(set)
    for chrom, start, end in parse_bed3(bed_bytes):
        bed_coords[chrom].update(range(start, end))

    header_lines, vcf_rows = parse_vcf4(vcf_bytes)
    out_lines = list(header_lines)
    for chrom, pos, ref, raw_line in vcf_rows:
        v_coords = range(pos - 1, pos - 1 + len(ref))
        b_set = bed_coords.get(chrom, set())
        overlaps = any(c in b_set for c in v_coords)
        if (overlaps and mode == "keep") or (not overlaps and mode == "exclude"):
            out_lines.append(raw_line)
    return b"\n".join(out_lines) + b"\n"


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    standalone_bin = root / "target" / "debug" / "moonwater-vcf-bed-intersect"
    cli_bin = root / "target" / "debug" / "moonwater"
    if not standalone_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-vcf-bed-intersect"], cwd=root, check=True)
    if not cli_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=root, check=True)

    fx = root / "crates" / "vcf-bed-intersect" / "fixtures"
    fixture_cases = [
        (
            "variants.vcf x panel.bed (keep, reject)",
            fx / "variants.vcf",
            fx / "panel.bed",
            "keep",
            "reject",
            fx / "expected-keep.vcf",
        ),
        (
            "variants.vcf x panel.bed (exclude, reject)",
            fx / "variants.vcf",
            fx / "panel.bed",
            "exclude",
            "reject",
            fx / "expected-exclude.vcf",
        ),
        (
            "variants.vcf x empty.bed (keep, reject)",
            fx / "variants.vcf",
            fx / "empty.bed",
            "keep",
            "reject",
            fx / "expected-empty-keep.vcf",
        ),
        (
            "variants.vcf x empty.bed (exclude, reject)",
            fx / "variants.vcf",
            fx / "empty.bed",
            "exclude",
            "reject",
            fx / "variants.vcf",
        ),
        (
            "variants.vcf x mismatch-no-chr.bed (keep, ignore)",
            fx / "variants.vcf",
            fx / "mismatch-no-chr.bed",
            "keep",
            "ignore",
            fx / "expected-empty-keep.vcf",
        ),
        (
            "variants.vcf x mismatch-no-chr.bed (exclude, ignore)",
            fx / "variants.vcf",
            fx / "mismatch-no-chr.bed",
            "exclude",
            "ignore",
            fx / "variants.vcf",
        ),
    ]

    for label, vcf_path, bed_path, mode, policy, golden_path in fixture_cases:
        vcf_bytes = vcf_path.read_bytes()
        bed_bytes = bed_path.read_bytes()
        golden = golden_path.read_bytes()
        ref = reference_vcf_bed_intersect(vcf_bytes, bed_bytes, mode, policy)
        if ref != golden:
            print(f"FAIL golden mismatch for {label}:\n  ref={ref!r}\n  golden={golden!r}", file=sys.stderr)
            return 1
        cs_ref = coord_set_oracle(vcf_bytes, bed_bytes, mode)
        if cs_ref != ref:
            print(f"FAIL coord-set oracle mismatch for {label}", file=sys.stderr)
            return 1

        standalone = subprocess.run(
            [
                str(standalone_bin),
                "-v",
                str(vcf_path),
                "-r",
                str(bed_path),
                "--mode",
                mode,
                "--chrom-mismatch",
                policy,
            ],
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
                "moonwater.vcf-bed-intersect",
                "--config",
                json.dumps({"chromMismatchPolicy": policy, "mode": mode}, separators=(",", ":")),
                "--input-port",
                f"regions={bed_path}",
                "--input-port",
                f"variants={vcf_path}",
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

        print(f"PASS vcf-bed-intersect {label}: {len(ref)}B")

    # Verify silent chromosome mismatch rejection (exit 2 + 0 stdout bytes) in both keep & exclude.
    for mode in ("keep", "exclude"):
        try:
            reference_vcf_bed_intersect(
                (fx / "variants.vcf").read_bytes(),
                (fx / "mismatch-no-chr.bed").read_bytes(),
                mode,
                "reject",
            )
            print(f"FAIL oracle did not raise ChromMismatchError for mode={mode}", file=sys.stderr)
            return 1
        except ChromMismatchError as exc:
            if (exc.vcf_chrom, exc.bed_chrom) != ("chr1", "1"):
                print(f"FAIL unexpected mismatch pair: {(exc.vcf_chrom, exc.bed_chrom)}", file=sys.stderr)
                return 1

        for cmd_label, cmd in [
            (
                f"standalone ({mode})",
                [
                    str(standalone_bin),
                    "-v",
                    str(fx / "variants.vcf"),
                    "-r",
                    str(fx / "mismatch-no-chr.bed"),
                    "--mode",
                    mode,
                    "--chrom-mismatch",
                    "reject",
                ],
            ),
            (
                f"cli ({mode})",
                [
                    str(cli_bin),
                    "run",
                    "moonwater.vcf-bed-intersect",
                    "--config",
                    json.dumps({"chromMismatchPolicy": "reject", "mode": mode}, separators=(",", ":")),
                    "--input-port",
                    f"regions={fx / 'mismatch-no-chr.bed'}",
                    "--input-port",
                    f"variants={fx / 'variants.vcf'}",
                ],
            ),
        ]:
            bad = subprocess.run(cmd, capture_output=True)
            if bad.returncode != 2:
                print(f"FAIL {cmd_label} expected exit 2, got {bad.returncode}", file=sys.stderr)
                return 1
            if bad.stdout != b"":
                print(f"FAIL {cmd_label} leaked {len(bad.stdout)} stdout bytes on mismatch", file=sys.stderr)
                return 1
            if cmd_label.startswith("cli"):
                err_json = json.loads(bad.stderr.decode("utf-8"))
                if err_json.get("kind") != "chrom_naming_mismatch":
                    print(f"FAIL {cmd_label} unexpected error kind: {err_json}", file=sys.stderr)
                    return 1
    print("PASS vcf-bed-intersect mismatch-no-chr.bed rejected (exit 2, 0 output bytes) in keep & exclude")

    # Malformed VCF POS=0 rejected with exit code 2 on both binaries.
    for cmd_label, cmd in [
        ("standalone", [str(standalone_bin), "-v", str(fx / "invalid-pos.vcf"), "-r", str(fx / "panel.bed")]),
        (
            "cli",
            [
                str(cli_bin),
                "run",
                "moonwater.vcf-bed-intersect",
                "--config",
                '{"chromMismatchPolicy":"reject","mode":"keep"}',
                "--input-port",
                f"regions={fx / 'panel.bed'}",
                "--input-port",
                f"variants={fx / 'invalid-pos.vcf'}",
            ],
        ),
    ]:
        bad = subprocess.run(cmd, capture_output=True)
        if bad.returncode != 2:
            print(f"FAIL {cmd_label} expected exit 2 for invalid-pos.vcf, got {bad.returncode}", file=sys.stderr)
            return 1
    print("PASS vcf-bed-intersect invalid-pos.vcf rejected (exit 2)")

    # Seeded randomized differential tests across keep and exclude.
    rng = random.Random(20261209)
    chroms = ["chr1", "chr2", "chr10", "chrM"]
    refs = ["A", "CG", "ATG", "TTTTA"]
    trials = 30
    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        for trial in range(trials):
            bed_lines = [
                f"{rng.choice(chroms)}\t{s}\t{s + rng.randint(1, 12)}\n"
                for _ in range(rng.randint(0, 18))
                for s in [rng.randint(0, 55)]
            ]
            vcf_lines = [
                "##fileformat=VCFv4.2\n",
                "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
            ]
            for i in range(rng.randint(0, 22)):
                c = rng.choice(chroms)
                pos = rng.randint(1, 65)
                ref_a = rng.choice(refs)
                vcf_lines.append(f"{c}\t{pos}\tv{i}\t{ref_a}\tG\t50\tPASS\t.\n")

            bed_bytes = "".join(bed_lines).encode("ascii")
            vcf_bytes = "".join(vcf_lines).encode("ascii")
            p_bed = tmp_dir / "regions.bed"
            p_vcf = tmp_dir / "variants.vcf"
            p_bed.write_bytes(bed_bytes)
            p_vcf.write_bytes(vcf_bytes)

            for mode in ("keep", "exclude"):
                expected = reference_vcf_bed_intersect(vcf_bytes, bed_bytes, mode, "reject")
                if expected != coord_set_oracle(vcf_bytes, bed_bytes, mode):
                    print(f"FAIL coord-set mismatch on trial {trial} mode={mode}", file=sys.stderr)
                    return 1

                s_res = subprocess.run(
                    [str(standalone_bin), "-v", str(p_vcf), "-r", str(p_bed), "--mode", mode],
                    capture_output=True,
                    check=True,
                )
                if s_res.stdout != expected:
                    print(f"FAIL standalone randomized trial {trial} mode={mode}", file=sys.stderr)
                    return 1

                c_res = subprocess.run(
                    [
                        str(cli_bin),
                        "run",
                        "moonwater.vcf-bed-intersect",
                        "--config",
                        json.dumps({"chromMismatchPolicy": "reject", "mode": mode}, separators=(",", ":")),
                        "--input-port",
                        f"regions={p_bed}",
                        "--input-port",
                        f"variants={p_vcf}",
                    ],
                    capture_output=True,
                    check=True,
                )
                if c_res.stdout != expected:
                    print(f"FAIL cli randomized trial {trial} mode={mode}", file=sys.stderr)
                    return 1

    print(f"PASS vcf-bed-intersect randomized differential oracle ({trials} trials x 2 modes x 2 binaries)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
