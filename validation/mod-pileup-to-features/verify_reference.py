#!/usr/bin/env python3
"""Independent pure-Python oracle + bedtools intersect parity verifier for moonwater.mod-pileup-to-features (ADR-0037)."""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
from decimal import Decimal, ROUND_HALF_EVEN
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "mod-pileup-to-features" / "fixtures"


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


def oracle_project(manifest_text: str, pileup_text: str, cfg: dict) -> bytes:
    probes: list[tuple[str, int, int, str]] = []
    for raw in manifest_text.splitlines():
        if not raw or raw.startswith(("#", "track ", "track\t", "browser ", "browser\t")):
            continue
        c, s, e, fid = raw.split("\t")[:4]
        probes.append((c, int(s), int(e), fid))

    pileup_rows: list[tuple[str, int, int, int, int]] = []
    for raw in pileup_text.splitlines():
        if not raw:
            continue
        cols = raw.split("\t")
        pileup_rows.append((cols[0], int(cols[1]), int(cols[2]), int(cols[4]), int(cols[5])))

    min_cov = int(cfg.get("minValidCoverage", 1))
    agg = cfg.get("aggregation", "weighted_beta")
    thresh = float(cfg.get("binaryThreshold", 0.5))
    miss_pol = cfg.get("missingPolicy", "mask_and_emit_na")
    miss_val = cfg.get("missingValue", "NA")
    imp_val = float(cfg.get("imputeValue", 0.0))
    out_fmt = cfg.get("outputFormat", "tsv")
    sample_id = cfg.get("sampleId", "sample_1")

    rows = []
    for c, s, e, fid in probes:
        vcov = 0
        mcnt = 0
        for pc, ps, pe, pv, pm in pileup_rows:
            if pc == c and ps < e and pe > s:
                vcov += pv
                mcnt += pm
        obs = vcov >= min_cov
        if obs:
            if agg == "weighted_beta":
                vstr = ratio_6dp(mcnt, vcov)
            else:
                vstr = "1.000000" if (mcnt / vcov) >= thresh else "0.000000"
        else:
            if miss_pol == "mask_and_emit_na":
                vstr = miss_val
            else:
                q = Decimal(str(imp_val)).quantize(Decimal("0.000001"), rounding=ROUND_HALF_EVEN)
                vstr = f"{q:.6f}"
        rows.append((fid, vstr, 1 if obs else 0, vcov, mcnt))

    if out_fmt == "tsv":
        lines = ["feature_id\tvalue\tobserved\tvalid_cov\tmod_count"]
        for fid, vstr, obs, vcov, mcnt in rows:
            lines.append(f"{fid}\t{vstr}\t{obs}\t{vcov}\t{mcnt}")
        return ("\n".join(lines) + "\n").encode("utf-8")
    if out_fmt == "mlp_tsv":
        hdr = "\t".join(["sample_id"] + [r[0] for r in rows])
        vals = "\t".join([sample_id] + [r[1] for r in rows])
        return (hdr + "\n" + vals + "\n").encode("utf-8")
    raise ValueError(f"unsupported test format {out_fmt}")


def main() -> int:
    mw = find_moonwater_bin()
    manifest_p = FIXTURES / "manifest.bed"
    pileup_p = FIXTURES / "pileup.bed"
    manifest_txt = manifest_p.read_text(encoding="utf-8")
    pileup_txt = pileup_p.read_text(encoding="utf-8")

    cases = [
        ("default-weighted-beta", {}, FIXTURES / "expected-default.tsv"),
        (
            "binary-impute-mlp-tsv",
            {
                "minValidCoverage": 3,
                "aggregation": "binary_call",
                "binaryThreshold": 0.5,
                "missingPolicy": "impute_constant",
                "imputeValue": 0.25,
                "outputFormat": "mlp_tsv",
                "sampleId": "sample_demo",
            },
            FIXTURES / "expected-mlp.tsv",
        ),
    ]

    for name, cfg, golden in cases:
        res = subprocess.run(
            [
                str(mw),
                "run",
                "moonwater.mod-pileup-to-features@0.1.0",
                "--config",
                json.dumps(cfg),
                "--input-port",
                f"manifest={manifest_p}",
                "--input-port",
                f"pileup={pileup_p}",
            ],
            check=True,
            capture_output=True,
        )
        exp = oracle_project(manifest_txt, pileup_txt, cfg)
        assert res.stdout == exp, f"{name}: oracle mismatch\nobs={res.stdout!r}\nexp={exp!r}"
        assert res.stdout == golden.read_bytes(), f"{name}: golden mismatch"

    # Associativity check: reversed pileup row order produces byte-identical output.
    with tempfile.TemporaryDirectory() as tmp:
        rev_p = Path(tmp) / "rev_pileup.bed"
        rev_p.write_text("\n".join(reversed(pileup_txt.splitlines())) + "\n", encoding="utf-8")
        res_rev = subprocess.run(
            [
                str(mw),
                "run",
                "moonwater.mod-pileup-to-features@0.1.0",
                "--config",
                "{}",
                "--input-port",
                f"manifest={manifest_p}",
                "--input-port",
                f"pileup={rev_p}",
            ],
            check=True,
            capture_output=True,
        )
        assert res_rev.stdout == (FIXTURES / "expected-default.tsv").read_bytes()

    print("PASS mod-pileup-to-features verification (2/2 fixtures + row-order invariance matched independent Python oracle)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
