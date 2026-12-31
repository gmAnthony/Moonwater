#!/usr/bin/env python3
"""Independent Python reference oracle & live bedtools subtract check for `moonwater.bed-subtract`."""

from __future__ import annotations

from decimal import Decimal
import json
from pathlib import Path
import random
import os
import shutil
import subprocess
import sys
import tempfile

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURES = REPO_ROOT / "crates" / "bed-subtract" / "fixtures"


def parse_bed(text: str) -> list[tuple[str, int, int, str | None]]:
    rows = []
    for raw in text.splitlines():
        if not raw.strip():
            continue
        if raw.startswith(("#", "track ", "track\t", "browser ", "browser\t")):
            continue
        parts = raw.split("\t")
        if len(parts) < 3:
            raise ValueError(f"too few fields: {raw!r}")
        chrom, s, e = parts[0], int(parts[1]), int(parts[2])
        if s < 0 or e <= s:
            raise ValueError(f"invalid interval: {raw!r}")
        extra = "\t".join(parts[3:]) if len(parts) > 3 else None
        rows.append((chrom, s, e, extra))
    return rows


def merge_intervals(ivs: list[tuple[int, int]]) -> list[tuple[int, int]]:
    if not ivs:
        return []
    ivs = sorted(ivs)
    out = [ivs[0]]
    for s, e in ivs[1:]:
        ps, pe = out[-1]
        if s <= pe:
            out[-1] = (ps, max(pe, e))
        else:
            out.append((s, e))
    return out


def oracle_subtract(
    b_text: str,
    a_text: str,
    *,
    mode: str = "trim",
    min_overlap_fraction: str | None = None,
    preserve_extra: bool = True,
) -> bytes:
    b_by_chr: dict[str, list[tuple[int, int]]] = {}
    for chrom, s, e, _ in parse_bed(b_text):
        b_by_chr.setdefault(chrom, []).append((s, e))
    b_merged = {c: merge_intervals(v) for c, v in b_by_chr.items()}

    frac = Decimal(min_overlap_fraction) if min_overlap_fraction is not None else None
    out_lines: list[str] = []

    for chrom, a_s, a_e, extra in parse_bed(a_text):
        ex_suffix = f"\t{extra}" if (preserve_extra and extra is not None) else ""
        b_ivs = b_merged.get(chrom, [])
        overlaps = [(max(a_s, bs), min(a_e, be)) for bs, be in b_ivs if bs < a_e and be > a_s]
        ov_bases = sum(e - s for s, e in overlaps)
        a_len = a_e - a_s
        if frac is None:
            passes = ov_bases > 0
        else:
            passes = Decimal(ov_bases) >= frac * Decimal(a_len)
        if not passes:
            out_lines.append(f"{chrom}\t{a_s}\t{a_e}{ex_suffix}\n")
            continue
        if mode == "remove_entire":
            continue
        cursor = a_s
        for bs, be in overlaps:
            if bs > cursor:
                out_lines.append(f"{chrom}\t{cursor}\t{bs}{ex_suffix}\n")
            cursor = max(cursor, be)
        if cursor < a_e:
            out_lines.append(f"{chrom}\t{cursor}\t{a_e}{ex_suffix}\n")

    return "".join(out_lines).encode("utf-8")


def run_tool(b_bytes: bytes, a_bytes: bytes, cfg: dict) -> bytes:
    with tempfile.TemporaryDirectory() as td:
        tdp = Path(td)
        bp = tdp / "b.bed"
        ap = tdp / "a.bed"
        bp.write_bytes(b_bytes)
        ap.write_bytes(a_bytes)
        proc = subprocess.run(
            [
                "cargo",
                "run",
                "-q",
                "-p",
                "moonwater-bed-subtract",
                "--",
                "-a",
                str(ap),
                "-b",
                str(bp),
                "--config",
                json.dumps(cfg),
            ],
            cwd=REPO_ROOT,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=True,
        )
        return proc.stdout


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("bedtools") is None:
        print("ERROR: bedtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    a_text = (FIXTURES / "targets-a.bed").read_text(encoding="utf-8")
    b_text = (FIXTURES / "mask-b.bed").read_text(encoding="utf-8")

    # 1. Golden fixture parity vs independent Python oracle
    for cfg, expected_file in [
        ({}, FIXTURES / "expected-trim.bed"),
        ({"mode": "remove_entire", "minOverlapFraction": "0.5"}, FIXTURES / "expected-remove-entire-f50.bed"),
    ]:
        expected = expected_file.read_bytes()
        oracle_out = oracle_subtract(
            b_text,
            a_text,
            mode=cfg.get("mode", "trim"),
            min_overlap_fraction=cfg.get("minOverlapFraction"),
            preserve_extra=cfg.get("preserveExtraColumns", True),
        )
        rust_out = run_tool(b_text.encode(), a_text.encode(), cfg)
        assert oracle_out == expected == rust_out, f"mismatch for {cfg}"

    # 2. Live bedtools subtract cross-check (golden + 25 randomized cases)
    bedtools = shutil.which("bedtools")
    if bedtools:
        rng = random.Random(20261230)
        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)
            for case in range(25):
                a_rows = []
                b_rows = []
                for i in range(rng.randint(1, 20)):
                    c = rng.choice(["chr1", "chr2", "chr3"])
                    s = rng.randint(0, 500)
                    e = s + rng.randint(1, 80)
                    a_rows.append(f"{c}\t{s}\t{e}\tA{i}\t{i}\t+")
                for i in range(rng.randint(1, 20)):
                    c = rng.choice(["chr1", "chr2", "chr3"])
                    s = rng.randint(0, 500)
                    e = s + rng.randint(1, 60)
                    b_rows.append(f"{c}\t{s}\t{e}\tB{i}")
                a_s = "\n".join(a_rows) + "\n"
                b_s = "\n".join(b_rows) + "\n"
                ap = tdp / f"a_{case}.bed"
                bp = tdp / f"b_{case}.bed"
                ap.write_text(a_s, encoding="utf-8")
                bp.write_text(b_s, encoding="utf-8")
                bt_trim = subprocess.run(
                    [bedtools, "subtract", "-a", str(ap), "-b", str(bp)],
                    stdout=subprocess.PIPE,
                    check=True,
                ).stdout
                mw_trim = run_tool(b_s.encode(), a_s.encode(), {"chromMismatchPolicy": "ignore"})
                or_trim = oracle_subtract(b_s, a_s)
                assert mw_trim == bt_trim == or_trim, f"random trim mismatch on case {case}"

                bt_rem = subprocess.run(
                    [bedtools, "subtract", "-A", "-a", str(ap), "-b", str(bp)],
                    stdout=subprocess.PIPE,
                    check=True,
                ).stdout
                mw_rem = run_tool(
                    b_s.encode(),
                    a_s.encode(),
                    {"mode": "remove_entire", "chromMismatchPolicy": "ignore"},
                )
                or_rem = oracle_subtract(b_s, a_s, mode="remove_entire")
                assert mw_rem == bt_rem == or_rem, f"random -A mismatch on case {case}"
        print("PASS: moonwater.bed-subtract matches Python oracle and live bedtools subtract (25/25 randomized + goldens)")
    else:
        print("PASS: moonwater.bed-subtract matches Python oracle (bedtools not on PATH)")

    return 0


if __name__ == "__main__":
    sys.exit(main())
