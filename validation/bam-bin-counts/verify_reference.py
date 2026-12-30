#!/usr/bin/env python3
"""Independent pure-Python cfDNA midpoint oracle + live samtools view verifier for moonwater.bam-bin-counts (ADR-0037)."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
from decimal import Decimal, ROUND_HALF_EVEN
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "bam-bin-counts" / "fixtures"
CIGAR_RE = re.compile(r"(\d+)([MIDNSHP=X])")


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


def cigar_ref_len(cigar: str) -> int:
    if cigar == "*":
        return 0
    return sum(int(n) for n, op in CIGAR_RE.findall(cigar) if op in ("M", "D", "N", "=", "X"))


def oracle_bins(bam_path: Path, windows_path: Path, cfg: dict) -> bytes:
    hdr_out = subprocess.check_output(["samtools", "view", "-H", str(bam_path)], text=True)
    sq_list: list[tuple[str, int]] = []
    sq_len: dict[str, int] = {}
    for line in hdr_out.splitlines():
        if line.startswith("@SQ\t"):
            sn = ln = None
            for tok in line.split("\t")[1:]:
                if tok.startswith("SN:"):
                    sn = tok[3:]
                elif tok.startswith("LN:"):
                    ln = int(tok[3:])
            if sn is not None and ln is not None:
                sq_list.append((sn, ln))
                sq_len[sn] = ln

    win_txt = windows_path.read_text(encoding="utf-8")
    windows: list[list] = []
    has_ann = False
    for raw in win_txt.splitlines():
        if not raw or raw.startswith(("#", "track ", "track\t", "browser ", "browser\t")):
            continue
        cols = raw.split("\t")
        gc = cols[3] if len(cols) > 3 and cols[3] else None
        mp = cols[4] if len(cols) > 4 and cols[4] else None
        if gc is not None or mp is not None:
            has_ann = True
        windows.append([cols[0], int(cols[1]), int(cols[2]), 0, 0, 0, gc, mp])

    bin_size = int(cfg.get("binSizeBp", 100000))
    if not windows:
        for sn, ln in sq_list:
            for s in range(0, ln, bin_size):
                windows.append([sn, s, min(s + bin_size, ln), 0, 0, 0, None, None])

    min_mapq = int(cfg.get("minMapq", 20))
    excl = int(cfg.get("excludeFlags", 0x0704))
    mode = cfg.get("pairedEndMode", "proper_first_in_pair")
    s_lo, s_hi = cfg.get("shortFragmentRange", [90, 150])
    l_lo, l_hi = cfg.get("longFragmentRange", [151, 220])
    max_flen = int(cfg.get("maxFragmentLength", 1000))

    sam_out = subprocess.check_output(["samtools", "view", str(bam_path)], text=True)
    for line in sam_out.splitlines():
        cols = line.split("\t")
        flag = int(cols[1])
        rname = cols[2]
        pos0 = int(cols[3]) - 1
        mapq = int(cols[4])
        cigar = cols[5]
        tlen = int(cols[8])
        seq = cols[9]
        if (flag & excl) != 0 or rname == "*" or pos0 < 0 or mapq < min_mapq:
            continue
        clen = sq_len[rname]
        if mode == "proper_first_in_pair":
            if (flag & 0x2) == 0 or (flag & 0x40) == 0 or tlen == 0:
                continue
            flen = abs(tlen)
            if flen > max_flen:
                continue
            rlen = cigar_ref_len(cigar) if tlen < 0 else 0
            raw_mid = pos0 + (flen // 2) if tlen > 0 else (pos0 + rlen) - (flen // 2)
            mid = max(0, min(clen - 1, raw_mid))
        else:
            rlen = cigar_ref_len(cigar)
            flen = rlen if rlen > 0 else (0 if seq == "*" else len(seq))
            mid = min(clen - 1, pos0 + (rlen // 2))

        for w in windows:
            if w[0] == rname and w[1] <= mid < w[2]:
                w[3] += 1
                if s_lo <= flen <= s_hi:
                    w[4] += 1
                if l_lo <= flen <= l_hi:
                    w[5] += 1

    if has_ann:
        lines = ["chrom\tstart\tend\tcount\tshort_count\tlong_count\tshort_long_ratio\tgc\tmappability"]
        for c, s, e, cnt, sc, lc, gc, mp in windows:
            lines.append(f"{c}\t{s}\t{e}\t{cnt}\t{sc}\t{lc}\t{ratio_6dp(sc, lc)}\t{gc or '.'}\t{mp or '.'}")
    else:
        lines = ["chrom\tstart\tend\tcount\tshort_count\tlong_count\tshort_long_ratio"]
        for c, s, e, cnt, sc, lc, _, _ in windows:
            lines.append(f"{c}\t{s}\t{e}\t{cnt}\t{sc}\t{lc}\t{ratio_6dp(sc, lc)}")
    return ("\n".join(lines) + "\n").encode("utf-8")


def main() -> int:
    if not shutil.which("samtools"):
        print("FAIL: samtools is required for bam-bin-counts verification", file=sys.stderr)
        return 1
    mw = find_moonwater_bin()
    bam_p = FIXTURES / "sample-cfdna.bam"
    cases = [
        ("uniform-1kb", FIXTURES / "empty.bed", {"binSizeBp": 1000}, FIXTURES / "expected-uniform.tsv"),
        ("annotated-windows", FIXTURES / "windows.bed", {}, FIXTURES / "expected-windows.tsv"),
    ]
    for name, win_p, cfg, golden in cases:
        res = subprocess.run(
            [
                str(mw),
                "run",
                "moonwater.bam-bin-counts@0.1.0",
                "--config",
                json.dumps(cfg),
                "--input-port",
                f"alignments={bam_p}",
                "--input-port",
                f"windows={win_p}",
            ],
            check=True,
            capture_output=True,
        )
        exp = oracle_bins(bam_p, win_p, cfg)
        assert res.stdout == exp, f"{name}: oracle mismatch\nobs={res.stdout!r}\nexp={exp!r}"
        assert res.stdout == golden.read_bytes(), f"{name}: golden mismatch"

    print("PASS bam-bin-counts verification (2/2 fixtures matched independent samtools view + Python midpoint oracle)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
