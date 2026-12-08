#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.vcf-filter` v0.1.0
and the two-step recipe `moonwater.vcf-filter-and-stats` v0.1.0.

Independently parses plain-text VCF 4.x input, validates and compares QUAL
with Python's exact arbitrary-precision `decimal.Decimal`, filters records
according to `specs/tools/vcf-filter-v1.md`, and cross-checks:
1. Standalone `moonwater-vcf-filter` CLI matches exact raw bytes.
2. Unified `moonwater run moonwater.vcf-filter` matches exact raw bytes.
3. Live two-step CLI pipe (`moonwater-vcf-filter | moonwater-vcf-stats`) and
   in-process `moonwater run-recipe recipes/vcf-filter-and-stats.json` match
   independent Python filtering + statistics byte-for-byte.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
from decimal import Decimal
from pathlib import Path

ACGT = frozenset("ACGT")
TRANSITIONS = frozenset({("A", "G"), ("G", "A"), ("C", "T"), ("T", "C")})
FIXED_HEADER = ["#CHROM", "POS", "ID", "REF", "ALT", "QUAL", "FILTER", "INFO"]
QUAL_RE = re.compile(r"^(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$")


def is_acgt(allele: str) -> bool:
    return bool(allele) and all(ch in ACGT for ch in allele.upper())


def classify_allele(ref_raw: str, alt_raw: str) -> str:
    ref_u = ref_raw.upper()
    alt_u = alt_raw.upper()
    if not (is_acgt(ref_u) and is_acgt(alt_u)):
        return "other"
    if len(ref_u) == 1 and len(alt_u) == 1:
        return "other" if ref_u == alt_u else "snp"
    if len(ref_u) != len(alt_u):
        return "indel"
    return "other" if ref_u == alt_u else "mnp"


def reference_filter_vcf(data: bytes, cfg: dict[str, object]) -> bytes:
    if not data:
        raise ValueError("empty input")

    lines = data.decode("utf-8").splitlines()
    idx = 0
    while idx < len(lines) and lines[idx] == "":
        idx += 1
    if idx >= len(lines) or not lines[idx].startswith("##fileformat=VCFv"):
        raise ValueError("missing ##fileformat=VCFv...")

    header_lines: list[str] = [lines[idx]]
    idx += 1

    header_cols: list[str] | None = None
    while idx < len(lines):
        line = lines[idx]
        idx += 1
        if line == "":
            raise ValueError("empty line in header")
        if line.startswith("##"):
            header_lines.append(line)
            continue
        if line.startswith("#"):
            cols = line.split("\t")
            if len(cols) < 8 or cols[:8] != FIXED_HEADER:
                raise ValueError("invalid #CHROM header")
            if len(cols) >= 9 and cols[8] != "FORMAT":
                raise ValueError("9th column must be FORMAT")
            header_lines.append(line)
            header_cols = cols
            break
        raise ValueError("missing #CHROM header")

    if header_cols is None:
        raise ValueError("missing #CHROM header")

    expected_cols = len(header_cols)
    pass_only = bool(cfg["passOnly"])
    biallelic_only = bool(cfg["biallelicOnly"])
    variant_type = str(cfg["variantType"])
    min_qual = Decimal(int(cfg["minQual"]))
    missing_qual_policy = str(cfg["missingQualPolicy"])
    chrom_filter = str(cfg["chrom"])

    out_lines = list(header_lines)

    for line in lines[idx:]:
        if line == "":
            raise ValueError("empty line in body")
        if line.startswith("#"):
            raise ValueError("unexpected header line in body")
        cols = line.split("\t")
        if len(cols) != expected_cols:
            raise ValueError(f"expected {expected_cols} cols, found {len(cols)}")
        chrom, pos_raw, _id, ref_raw, alt_raw, qual_raw, flt = cols[:7]
        if int(pos_raw) < 1:
            raise ValueError(f"invalid POS={pos_raw}")

        # Validate QUAL unconditionally with exact decimal grammar.
        if qual_raw == ".":
            qual_ok = missing_qual_policy == "keep"
        else:
            if not QUAL_RE.match(qual_raw):
                raise ValueError(f"invalid QUAL={qual_raw!r}")
            qual_ok = Decimal(qual_raw) >= min_qual

        if not qual_ok:
            continue
        if pass_only and flt != "PASS":
            continue
        if biallelic_only and (alt_raw == "." or "," in alt_raw):
            continue
        if chrom_filter and chrom != chrom_filter:
            continue
        if variant_type != "all":
            if alt_raw == ".":
                if variant_type != "other":
                    continue
            else:
                alleles = alt_raw.split(",")
                if not all(classify_allele(ref_raw, a) == variant_type for a in alleles):
                    continue

        out_lines.append(line)

    return ("\n".join(out_lines) + "\n").encode("utf-8")


def reference_vcf_stats(data: bytes) -> dict[str, object]:
    lines = data.decode("utf-8").splitlines()
    idx = 0
    while idx < len(lines) and not lines[idx].startswith("#CHROM\t"):
        idx += 1
    header_cols = lines[idx].split("\t")
    sample_count = max(0, len(header_cols) - 9)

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

    for line in lines[idx + 1 :]:
        cols = line.split("\t")
        chrom, _pos, _id, ref_raw, alt_raw, _qual, flt = cols[:7]
        c = by_chrom.setdefault(
            chrom,
            {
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
            },
        )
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
        for alt in alleles:
            cls = classify_allele(ref_raw, alt)
            if cls == "snp":
                totals["snpCount"] += 1
                c["snpCount"] = int(c["snpCount"]) + 1
                if (ref_raw.upper(), alt.upper()) in TRANSITIONS:
                    totals["tsCount"] += 1
                    c["tsCount"] = int(c["tsCount"]) + 1
                else:
                    totals["tvCount"] += 1
                    c["tvCount"] = int(c["tvCount"]) + 1
            elif cls == "indel":
                totals["indelCount"] += 1
                c["indelCount"] = int(c["indelCount"]) + 1
            elif cls == "mnp":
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


def cli_args_for_config(filter_bin: Path, cfg: dict[str, object]) -> list[str]:
    args = [str(filter_bin)]
    if cfg["passOnly"]:
        args.append("--pass-only")
    if cfg["biallelicOnly"]:
        args.append("--biallelic-only")
    args.extend(["--variant-type", str(cfg["variantType"])])
    args.extend(["--min-qual", str(cfg["minQual"])])
    args.extend(["--missing-qual", str(cfg["missingQualPolicy"])])
    if cfg["chrom"]:
        args.extend(["--chrom", str(cfg["chrom"])])
    return args


def canonical_json(obj: dict[str, object]) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"))


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    filter_bin = root / "target" / "debug" / "moonwater-vcf-filter"
    stats_bin = root / "target" / "debug" / "moonwater-vcf-stats"
    cli_bin = root / "target" / "debug" / "moonwater"
    for pkg, binary in [
        ("moonwater-vcf-filter", filter_bin),
        ("moonwater-vcf-stats", stats_bin),
        ("moonwater-cli", cli_bin),
    ]:
        if not binary.exists():
            subprocess.run(["cargo", "build", "-p", pkg], cwd=root, check=True)

    fixtures_dir = root / "crates" / "vcf-filter" / "fixtures"
    sample_vcf = (fixtures_dir / "sample.vcf").read_bytes()

    cases: list[tuple[str, bytes, dict[str, object], bytes | None]] = [
        (
            "sample-pass-snps",
            sample_vcf,
            {
                "biallelicOnly": False,
                "chrom": "",
                "minQual": 0,
                "missingQualPolicy": "keep",
                "passOnly": True,
                "variantType": "snp",
            },
            (fixtures_dir / "expected-pass-snps.vcf").read_bytes(),
        ),
        (
            "sample-biallelic-q30",
            sample_vcf,
            {
                "biallelicOnly": True,
                "chrom": "",
                "minQual": 30,
                "missingQualPolicy": "drop",
                "passOnly": True,
                "variantType": "all",
            },
            (fixtures_dir / "expected-biallelic-q30.vcf").read_bytes(),
        ),
        (
            "header-only",
            (fixtures_dir / "header-only.vcf").read_bytes(),
            {
                "biallelicOnly": True,
                "chrom": "",
                "minQual": 30,
                "missingQualPolicy": "drop",
                "passOnly": True,
                "variantType": "snp",
            },
            (fixtures_dir / "expected-header-only.vcf").read_bytes(),
        ),
        (
            "exact-decimal-qual-and-crlf",
            (
                b"##fileformat=VCFv4.3\r\n"
                b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n"
                b"chr1\t1\t.\tA\tG\t29.9999999999999999\tPASS\t.\r\n"
                b"chr1\t2\t.\tA\tG\t30.000\tPASS\t.\r\n"
                b"chr1\t3\t.\tA\tG\t3e1\tPASS\t.\r\n"
                b"chr1\t4\t.\tA\tG\t2.99999e1\tPASS\t.\r\n"
                b"chr1\t5\t.\tA\tG\t3.5E+2\tPASS\t.\r\n"
                b"chr1\t6\t.\tA\tG\t1e-2\tPASS\t.\r\n"
                b"chr1\t7\t.\tA\tG\t.\tPASS\t.\r\n"
                b"chr2\t8\t.\tA\tG\t30\tPASS\t.\r\n"
            ),
            {
                "biallelicOnly": False,
                "chrom": "chr1",
                "minQual": 30,
                "missingQualPolicy": "keep",
                "passOnly": False,
                "variantType": "all",
            },
            None,
        ),
    ]

    for name, payload, cfg, golden in cases:
        ref = reference_filter_vcf(payload, cfg)
        if golden is not None and ref != golden:
            print(f"FAIL golden mismatch for {name}:\n  ref={ref!r}\n  golden={golden!r}", file=sys.stderr)
            return 1

        standalone = subprocess.run(
            cli_args_for_config(filter_bin, cfg),
            input=payload,
            capture_output=True,
            check=True,
        )
        if standalone.stdout != ref:
            print(
                f"FAIL standalone {name}:\n  expected: {ref!r}\n  observed: {standalone.stdout!r}",
                file=sys.stderr,
            )
            return 1

        unified = subprocess.run(
            [str(cli_bin), "run", "moonwater.vcf-filter", "--config", canonical_json(cfg)],
            input=payload,
            capture_output=True,
            check=True,
        )
        if unified.stdout != ref:
            print(
                f"FAIL moonwater CLI {name}:\n  expected: {ref!r}\n  observed: {unified.stdout!r}",
                file=sys.stderr,
            )
            return 1
        print(f"PASS vcf-filter {name} ({len(ref)} bytes)")

    for bad_name in ("invalid-qual.vcf", "invalid-missing-header.vcf"):
        bad = subprocess.run(
            [str(filter_bin)],
            input=(fixtures_dir / bad_name).read_bytes(),
            capture_output=True,
        )
        if bad.returncode != 2:
            print(f"FAIL expected exit 2 for {bad_name}, got {bad.returncode}", file=sys.stderr)
            return 1
        print(f"PASS vcf-filter {bad_name} rejected (exit 2)")

    # Verify the two-step recipe (`recipes/vcf-filter-and-stats.json`) via both
    # live standalone pipe AND unified `moonwater run-recipe`.
    recipe_path = root / "recipes" / "vcf-filter-and-stats.json"
    recipe = json.loads(recipe_path.read_text(encoding="utf-8"))
    filter_cfg = recipe["steps"][0]["config"]
    expected_filtered = reference_filter_vcf(sample_vcf, filter_cfg)
    expected_stats_json = canonical_json(reference_vcf_stats(expected_filtered))

    step1 = subprocess.run(
        cli_args_for_config(filter_bin, filter_cfg),
        input=sample_vcf,
        capture_output=True,
        check=True,
    )
    step2 = subprocess.run(
        [str(stats_bin)],
        input=step1.stdout,
        capture_output=True,
        check=True,
    )
    pipe_observed = step2.stdout.decode("utf-8").strip()
    if pipe_observed != expected_stats_json:
        print(
            f"FAIL recipe pipe:\n  expected: {expected_stats_json}\n  observed: {pipe_observed}",
            file=sys.stderr,
        )
        return 1

    recipe_proc = subprocess.run(
        [str(cli_bin), "run-recipe", str(recipe_path)],
        input=sample_vcf,
        capture_output=True,
        check=True,
    )
    recipe_observed = recipe_proc.stdout.decode("utf-8").strip()
    if recipe_observed != expected_stats_json:
        print(
            f"FAIL moonwater run-recipe:\n  expected: {expected_stats_json}\n  observed: {recipe_observed}",
            file=sys.stderr,
        )
        return 1

    print(f"PASS recipe moonwater.vcf-filter-and-stats (pipe + run-recipe): {recipe_observed}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
