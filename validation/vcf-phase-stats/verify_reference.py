#!/usr/bin/env python3
"""Independent Python oracle + live bcftools query verifier for moonwater.vcf-phase-stats (ADR-0036)."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from decimal import Decimal, ROUND_HALF_EVEN
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "vcf-phase-stats" / "fixtures"


def find_moonwater_bin() -> Path:
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    for rel in ("target/debug/moonwater", "target/release/moonwater"):
        cand = REPO_ROOT / rel
        if cand.is_file():
            return cand
    subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=REPO_ROOT, check=True)
    return REPO_ROOT / "target" / "debug" / "moonwater"


def ratio_6dp(num: int, den: int) -> str:
    if den == 0:
        return "0.000000"
    val = (Decimal(num) / Decimal(den)).quantize(Decimal("0.000001"), rounding=ROUND_HALF_EVEN)
    return f"{val:.6f}"


def nx_from_spans(spans: list[int], target: int) -> int:
    if target <= 0 or not spans:
        return 0
    cum = 0
    for sp in sorted(spans, reverse=True):
        if sp <= 0:
            break
        cum += sp
        if cum >= target:
            return sp
    return 0


def oracle_phase_stats(vcf_path: Path, cfg: dict) -> dict:
    pass_only = bool(cfg.get("passOnly", True))
    snp_only = bool(cfg.get("snpOnly", False))
    genome_len = cfg.get("genomeLengthBp")
    allow_impl = bool(cfg.get("allowImplicitChromBlock", False))

    samples = subprocess.check_output(["bcftools", "query", "-l", str(vcf_path)], text=True).splitlines()
    sample = cfg.get("sample") or samples[0]

    # Cross-check live GT/PS extraction via bcftools query!
    rows = subprocess.check_output(
        [
            "bcftools",
            "query",
            "-s",
            sample,
            "-f",
            "%CHROM\t%POS\t%REF\t%ALT\t%FILTER\t[%GT]\t[%PS]\n",
            str(vcf_path),
        ],
        text=True,
    ).splitlines()

    records_eval = 0
    chrom_order: list[str] = []
    chrom_data: dict[str, dict] = {}

    for line in rows:
        chrom, pos_s, ref, alt, flt, gt, ps = line.split("\t")
        if pass_only and flt not in ("PASS", "."):
            continue
        if snp_only and not (len(ref) == 1 and alt != "." and all(len(a) == 1 and a not in ("*", ".") for a in alt.split(","))):
            continue
        records_eval += 1
        sep = "|" if "|" in gt else ("/" if "/" in gt else None)
        if sep is None or gt.count("|") + gt.count("/") != 1:
            continue
        a_s, b_s = gt.split(sep)
        if not (a_s.isdigit() and b_s.isdigit()) or int(a_s) == int(b_s):
            continue

        pos = int(pos_s)
        if chrom not in chrom_data:
            chrom_order.append(chrom)
            chrom_data[chrom] = {
                "total": 0,
                "phased": 0,
                "unphased": 0,
                "with_ps": 0,
                "without_ps": 0,
                "blocks": {},
            }
        cd = chrom_data[chrom]
        cd["total"] += 1
        if sep == "/":
            cd["unphased"] += 1
        else:
            cd["phased"] += 1
            if ps not in ("", "."):
                cd["with_ps"] += 1
                key = ("ps", int(ps))
                if key in cd["blocks"]:
                    mn, mx, cnt = cd["blocks"][key]
                    cd["blocks"][key] = (min(mn, pos), max(mx, pos), cnt + 1)
                else:
                    cd["blocks"][key] = (pos, pos, 1)
            else:
                cd["without_ps"] += 1
                if allow_impl:
                    key = ("impl", 0)
                    if key in cd["blocks"]:
                        mn, mx, cnt = cd["blocks"][key]
                        cd["blocks"][key] = (min(mn, pos), max(mx, pos), cnt + 1)
                    else:
                        cd["blocks"][key] = (pos, pos, 1)

    all_spans: list[int] = []
    chrom_out: list[dict] = []
    tot_het = tot_ph = tot_unph = tot_wps = tot_wops = tot_multi = tot_single = tot_span = max_span = max_vars = 0
    for chrom in chrom_order:
        cd = chrom_data[chrom]
        c_spans: list[int] = []
        c_multi = c_single = c_span = c_max_span = c_max_vars = 0
        for mn, mx, cnt in cd["blocks"].values():
            c_max_vars = max(c_max_vars, cnt)
            if cnt >= 2:
                c_multi += 1
                sp = mx - mn
                c_span += sp
                c_max_span = max(c_max_span, sp)
                if sp > 0:
                    c_spans.append(sp)
                    all_spans.append(sp)
            else:
                c_single += 1
        tot_het += cd["total"]
        tot_ph += cd["phased"]
        tot_unph += cd["unphased"]
        tot_wps += cd["with_ps"]
        tot_wops += cd["without_ps"]
        tot_multi += c_multi
        tot_single += c_single
        tot_span += c_span
        max_span = max(max_span, c_max_span)
        max_vars = max(max_vars, c_max_vars)
        chrom_out.append(
            {
                "chrom": chrom,
                "maxBlockSpanBp": c_max_span,
                "maxBlockVariants": c_max_vars,
                "multiSiteBlocks": c_multi,
                "n50Bp": nx_from_spans(c_spans, (c_span + 1) // 2),
                "phasedHetFraction": ratio_6dp(cd["phased"], cd["total"]),
                "phasedHetSites": cd["phased"],
                "phasedWithPsSites": cd["with_ps"],
                "phasedWithoutPsSites": cd["without_ps"],
                "singletonBlocks": c_single,
                "totalHetSites": cd["total"],
                "totalPhasedSpanBp": c_span,
                "unphasedHetSites": cd["unphased"],
            }
        )

    return {
        "chromosomes": chrom_out,
        "genomeLengthBp": genome_len,
        "maxBlockSpanBp": max_span,
        "maxBlockVariants": max_vars,
        "multiSiteBlocks": tot_multi,
        "n50Bp": nx_from_spans(all_spans, (tot_span + 1) // 2),
        "ng50Bp": nx_from_spans(all_spans, (genome_len + 1) // 2) if genome_len is not None else None,
        "phasedHetFraction": ratio_6dp(tot_ph, tot_het),
        "phasedHetSites": tot_ph,
        "phasedWithPsSites": tot_wps,
        "phasedWithoutPsSites": tot_wops,
        "recordsEvaluated": records_eval,
        "sample": sample,
        "singletonBlocks": tot_single,
        "totalHetSites": tot_het,
        "totalPhasedSpanBp": tot_span,
        "unphasedHetSites": tot_unph,
    }


def main() -> int:
    if not shutil.which("bcftools"):
        print("FAIL: bcftools is required for vcf-phase-stats verification", file=sys.stderr)
        return 1
    mw = find_moonwater_bin()
    vcf = FIXTURES / "sample.vcf"
    cases = [
        ("default", {}, FIXTURES / "expected-default.json"),
        ("ng50-implicit", {"genomeLengthBp": 6000, "allowImplicitChromBlock": True}, FIXTURES / "expected-ng50.json"),
        ("snp-only-all-filters", {"passOnly": False, "snpOnly": True}, None),
    ]
    for name, cfg, golden in cases:
        raw = subprocess.check_output(
            [
                str(mw),
                "run",
                "moonwater.vcf-phase-stats@0.1.0",
                "--config",
                json.dumps(cfg),
                "--input",
                str(vcf),
            ]
        )
        if golden is not None:
            assert raw == golden.read_bytes(), f"{name}: golden mismatch"
        obs = json.loads(raw)
        exp = oracle_phase_stats(vcf, cfg)
        assert obs == exp, f"{name}: obs={obs} != exp={exp}"

    print(f"PASS vcf-phase-stats verification ({len(cases)}/3 cases matched independent Python + bcftools query oracle)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
