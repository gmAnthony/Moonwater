#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.vcf-stats` v0.1.0.

Independently parses plain-text VCF 4.x input, classifies every record and
ALT allele according to `specs/tools/vcf-stats-v1.md`, and verifies both
`moonwater-vcf-stats` and `moonwater run moonwater.vcf-stats` match the
independent reference canonical JSON byte-for-byte.
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

ACGT = frozenset("ACGT")
TRANSITIONS = frozenset({("A", "G"), ("G", "A"), ("C", "T"), ("T", "C")})
FIXED_HEADER = ["#CHROM", "POS", "ID", "REF", "ALT", "QUAL", "FILTER", "INFO"]


def is_acgt(allele: str) -> bool:
    return bool(allele) and all(ch in ACGT for ch in allele.upper())


def new_chrom_entry(chrom: str) -> dict[str, object]:
    return {
        "chrom": chrom,
        "indelCount": 0,
        "mnpCount": 0,
        "multiallelicCount": 0,
        "otherCount": 0,
        "passCount": 0,
        "recordCount": 0,
        "snpCount": 0,
        "tsCount": 0,
        "tvCount": 0,
    }


def reference_vcf_stats(data: bytes) -> dict[str, object]:
    if not data:
        raise ValueError("empty input")

    lines = data.decode("utf-8").splitlines()
    idx = 0
    while idx < len(lines) and lines[idx] == "":
        idx += 1
    if idx >= len(lines) or not lines[idx].startswith("##fileformat=VCFv"):
        raise ValueError("missing ##fileformat=VCFv...")
    idx += 1

    header_cols: list[str] | None = None
    while idx < len(lines):
        line = lines[idx]
        idx += 1
        if line == "":
            raise ValueError("empty line in header")
        if line.startswith("##"):
            continue
        if line.startswith("#"):
            cols = line.split("\t")
            if len(cols) < 8 or cols[:8] != FIXED_HEADER:
                raise ValueError("invalid #CHROM header")
            if len(cols) >= 9 and cols[8] != "FORMAT":
                raise ValueError("9th column must be FORMAT")
            header_cols = cols
            break
        raise ValueError("missing #CHROM header")

    if header_cols is None:
        raise ValueError("missing #CHROM header")

    expected_cols = len(header_cols)
    sample_count = max(0, expected_cols - 9)

    totals = {
        "indelCount": 0,
        "mnpCount": 0,
        "multiallelicCount": 0,
        "otherCount": 0,
        "passCount": 0,
        "recordCount": 0,
        "snpCount": 0,
        "tsCount": 0,
        "tvCount": 0,
    }
    by_chrom: dict[str, dict[str, object]] = {}

    for line in lines[idx:]:
        if line == "":
            raise ValueError("empty line in body")
        if line.startswith("#"):
            raise ValueError("unexpected header line in body")
        cols = line.split("\t")
        if len(cols) != expected_cols:
            raise ValueError(f"expected {expected_cols} cols, found {len(cols)}")
        chrom, pos_raw, _id, ref_raw, alt_raw, _qual, flt = cols[:7]
        pos = int(pos_raw)
        if pos < 1:
            raise ValueError(f"invalid POS={pos}")

        c = by_chrom.get(chrom)
        if c is None:
            c = new_chrom_entry(chrom)
            by_chrom[chrom] = c

        totals["recordCount"] += 1
        c["recordCount"] = int(c["recordCount"]) + 1
        if flt == "PASS":
            totals["passCount"] += 1
            c["passCount"] = int(c["passCount"]) + 1

        if alt_raw == ".":
            totals["otherCount"] += 1
            c["otherCount"] = int(c["otherCount"]) + 1
            continue

        alleles = alt_raw.split(",")
        if len(alleles) > 1:
            totals["multiallelicCount"] += 1
            c["multiallelicCount"] = int(c["multiallelicCount"]) + 1

        ref_u = ref_raw.upper()
        ref_ok = is_acgt(ref_u)
        for alt in alleles:
            alt_u = alt.upper()
            if not (ref_ok and is_acgt(alt_u)):
                totals["otherCount"] += 1
                c["otherCount"] = int(c["otherCount"]) + 1
            elif len(ref_u) == 1 and len(alt_u) == 1 and ref_u != alt_u:
                totals["snpCount"] += 1
                c["snpCount"] = int(c["snpCount"]) + 1
                if (ref_u, alt_u) in TRANSITIONS:
                    totals["tsCount"] += 1
                    c["tsCount"] = int(c["tsCount"]) + 1
                else:
                    totals["tvCount"] += 1
                    c["tvCount"] = int(c["tvCount"]) + 1
            elif len(ref_u) != len(alt_u):
                totals["indelCount"] += 1
                c["indelCount"] = int(c["indelCount"]) + 1
            elif len(ref_u) > 1 and ref_u != alt_u:
                totals["mnpCount"] += 1
                c["mnpCount"] = int(c["mnpCount"]) + 1
            else:
                totals["otherCount"] += 1
                c["otherCount"] = int(c["otherCount"]) + 1

    chrom_rows = [by_chrom[k] for k in sorted(by_chrom.keys(), key=lambda s: s.encode("ascii"))]
    return {
        "chromCount": len(chrom_rows),
        "chromosomes": chrom_rows,
        "indelCount": totals["indelCount"],
        "mnpCount": totals["mnpCount"],
        "multiallelicCount": totals["multiallelicCount"],
        "otherCount": totals["otherCount"],
        "passCount": totals["passCount"],
        "recordCount": totals["recordCount"],
        "sampleCount": sample_count,
        "snpCount": totals["snpCount"],
        "tsCount": totals["tsCount"],
        "tvCount": totals["tvCount"],
    }


def canonical_json(obj: dict[str, object]) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"))


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    stats_bin = root / "target" / "debug" / "moonwater-vcf-stats"
    cli_bin = root / "target" / "debug" / "moonwater"
    if not stats_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-vcf-stats"], cwd=root, check=True)
    if not cli_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=root, check=True)

    fixtures_dir = root / "crates" / "vcf-stats" / "fixtures"
    cases = [
        (
            "sample.vcf",
            (fixtures_dir / "sample.vcf").read_bytes(),
            (fixtures_dir / "expected-sample.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "header-only.vcf",
            (fixtures_dir / "header-only.vcf").read_bytes(),
            (fixtures_dir / "expected-header-only.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "crlf-sites-only-and-escaped-chrom",
            (
                b"##fileformat=VCFv4.3\r\n"
                b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n"
                b'chr"1\\a\t10\t.\tA\tG,T\t50\tPASS\t.\r\n'
                b"chr2\t20\t.\tAC\tGT\t40\tLowQual\t.\r\n"
            ),
            None,
        ),
    ]

    for name, payload, golden in cases:
        ref = canonical_json(reference_vcf_stats(payload))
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
            [str(cli_bin), "run", "moonwater.vcf-stats", "--config", "{}"],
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
        print(f"PASS vcf-stats {name}: {observed}")

    for bad_name in ("invalid-missing-header.vcf", "invalid-pos-zero.vcf"):
        bad = subprocess.run(
            [str(stats_bin)],
            input=(fixtures_dir / bad_name).read_bytes(),
            capture_output=True,
        )
        if bad.returncode != 2:
            print(
                f"FAIL expected exit 2 for {bad_name}, got {bad.returncode}",
                file=sys.stderr,
            )
            return 1
        print(f"PASS vcf-stats {bad_name} rejected (exit 2)")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
