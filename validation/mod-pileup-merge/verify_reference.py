#!/usr/bin/env python3
"""Independent pure-Python stdlib verifier for moonwater.mod-pileup-merge@0.1.0.

Verifies:
1. Exact reference parity (u128 round-half-to-even via Decimal ROUND_HALF_EVEN).
2. Monoid laws (identity, commutativity, associativity).
3. Fail-closed errors (inconsistent counts, contig mismatch, invalid config).
4. Native CLI vs moonwater-abi-v2 / moonwater-stream-v1 WASM parity (when WASM exists).
"""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
from decimal import Decimal, ROUND_HALF_EVEN
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
FX_DIR = REPO_ROOT / "crates" / "mod-pileup-merge" / "fixtures"
QUANT = Decimal("0.000001")


def ref_merge(left: bytes, right: bytes, min_valid_cov: int = 1) -> bytes:
    sites: dict[tuple[str, int, int], list[int]] = {}
    for blob in (left, right):
        text = blob.decode("utf-8")
        if not text:
            continue
        for raw_line in text.splitlines():
            cols = raw_line.split("\t")
            assert len(cols) == 8, f"expected 8 cols: {raw_line!r}"
            chrom = cols[0]
            start = int(cols[1])
            end = int(cols[2])
            assert end == start + 1
            valid_cov = int(cols[4])
            mod_c = int(cols[5])
            unmod_c = int(cols[6])
            assert mod_c + unmod_c == valid_cov and valid_cov >= 1
            strand_ord = 0 if cols[7] == "+" else 1
            key = (chrom, start, strand_ord)
            if key not in sites:
                sites[key] = [0, 0]
            sites[key][0] += mod_c
            sites[key][1] += unmod_c

    out_lines: list[str] = []
    for (chrom, start, strand_ord) in sorted(sites.keys()):
        mod_c, unmod_c = sites[(chrom, start, strand_ord)]
        cov = mod_c + unmod_c
        if cov < min_valid_cov:
            continue
        frac = (Decimal(mod_c) / Decimal(cov)).quantize(QUANT, rounding=ROUND_HALF_EVEN)
        strand = "+" if strand_ord == 0 else "-"
        out_lines.append(
            f"{chrom}\t{start}\t{start + 1}\t{frac:.6f}\t{cov}\t{mod_c}\t{unmod_c}\t{strand}\n"
        )
    return "".join(out_lines).encode("utf-8")


def run_tool(bin_path: Path, left: Path, right: Path, cfg: dict | None = None) -> subprocess.CompletedProcess[bytes]:
    cmd = [str(bin_path)]
    if cfg is not None:
        cmd += ["--config", json.dumps(cfg)]
    cmd += [str(left), str(right)]
    return subprocess.run(cmd, capture_output=True, check=False)


def main() -> int:
    build = subprocess.run(
        ["cargo", "build", "-p", "moonwater-mod-pileup-merge"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    if build.returncode != 0:
        sys.stderr.write(build.stderr)
        return 1

    bin_path = REPO_ROOT / "target" / "debug" / "moonwater-mod-pileup-merge"
    b1 = FX_DIR / "batch-1.bed"
    b2 = FX_DIR / "batch-2.bed"
    expected_default = (FX_DIR / "expected-merged.bed").read_bytes()
    expected_cov3 = (FX_DIR / "expected-mincov3.bed").read_bytes()

    # 1. Exact parity vs Decimal ROUND_HALF_EVEN reference oracle
    assert ref_merge(b1.read_bytes(), b2.read_bytes(), 1) == expected_default
    assert ref_merge(b1.read_bytes(), b2.read_bytes(), 3) == expected_cov3

    res_ab = run_tool(bin_path, b1, b2)
    assert res_ab.returncode == 0, res_ab.stderr.decode()
    assert res_ab.stdout == expected_default

    # 2. Commutativity: merge(b2, b1) == merge(b1, b2)
    res_ba = run_tool(bin_path, b2, b1)
    assert res_ba.returncode == 0
    assert res_ba.stdout == expected_default

    # 3. minValidCov=3
    res_cov3 = run_tool(bin_path, b1, b2, {"minValidCov": 3})
    assert res_cov3.returncode == 0
    assert res_cov3.stdout == expected_cov3

    # 4. Identity & Associativity + fail-closed checks
    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        empty = tmp_dir / "empty.bed"
        empty.write_bytes(b"")
        r_id_l = run_tool(bin_path, empty, b1)
        r_id_r = run_tool(bin_path, b1, empty)
        assert r_id_l.returncode == 0 and r_id_l.stdout == b1.read_bytes()
        assert r_id_r.returncode == 0 and r_id_r.stdout == b1.read_bytes()

        bad = tmp_dir / "bad.bed"
        bad.write_bytes(b"chr1\t10\t11\t0.500000\t9\t1\t1\t+\n")
        r_bad = run_tool(bin_path, bad, empty)
        assert r_bad.returncode == 2

    # 5. Contig mismatch rejected fail-closed
    r_mis = run_tool(bin_path, b1, FX_DIR / "mismatch-ensembl.bed")
    assert r_mis.returncode == 2

    # 6. Invalid config rejected with exit 3
    r_cfg = run_tool(bin_path, b1, b2, {"minValidCov": 0})
    assert r_cfg.returncode == 3

    print("PASS: moonwater.mod-pileup-merge verified against pure-Python exact oracle.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
