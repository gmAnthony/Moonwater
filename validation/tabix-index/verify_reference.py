#!/usr/bin/env python3
"""Independent reference oracle + live htslib tabix 1.19 verification for moonwater.tabix-index."""

from __future__ import annotations

import gzip
import json
import os
import random
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def run_cmd(cmd: list[str], stdin_bytes: bytes | None = None) -> bytes:
    proc = subprocess.run(cmd, input=stdin_bytes, capture_output=True)
    if proc.returncode != 0:
        raise RuntimeError(
            f"command failed ({proc.returncode}): {' '.join(cmd)}\n"
            f"stderr={proc.stderr.decode('utf-8', 'replace')}"
        )
    return proc.stdout


def parse_tbi_header(tbi_bytes: bytes) -> dict:
    raw = gzip.decompress(tbi_bytes)
    magic, n_ref, fmt, col_seq, col_beg, col_end, meta, skip, l_nm = struct.unpack("<4s8i", raw[:36])
    assert magic == b"TBI\x01", f"bad TBI magic: {magic!r}"
    names = [n.decode("utf-8") for n in raw[36 : 36 + l_nm].split(b"\x00") if n]
    return {
        "n_ref": n_ref,
        "format": fmt,
        "col_seq": col_seq,
        "col_beg": col_beg,
        "col_end": col_end,
        "meta": meta,
        "skip": skip,
        "names": names,
    }


def parse_csi_header(csi_bytes: bytes) -> dict:
    raw = gzip.decompress(csi_bytes)
    magic, min_shift, depth, l_aux = struct.unpack("<4s3i", raw[:16])
    assert magic == b"CSI\x01", f"bad CSI magic: {magic!r}"
    aux = raw[16 : 16 + l_aux]
    fmt, col_seq, col_beg, col_end, meta, skip, l_nm = struct.unpack("<7i", aux[:28])
    names = [n.decode("utf-8") for n in aux[28 : 28 + l_nm].split(b"\x00") if n]
    (n_ref,) = struct.unpack("<i", raw[16 + l_aux : 20 + l_aux])
    return {
        "min_shift": min_shift,
        "depth": depth,
        "n_ref": n_ref,
        "format": fmt,
        "col_seq": col_seq,
        "col_beg": col_beg,
        "col_end": col_end,
        "meta": meta,
        "skip": skip,
        "names": names,
    }


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs:
        missing = []
        if shutil.which("bgzip") is None:
            missing.append("bgzip")
        if shutil.which("tabix") is None:
            missing.append("tabix")
        if missing:
            print(
                f"ERROR: {', '.join(missing)} not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)",
                file=sys.stderr,
            )
            return 1
    subprocess.run(
        ["cargo", "build", "-p", "moonwater-tabix-index", "--quiet"],
        cwd=ROOT,
        check=True,
    )
    bin_path = ROOT / "target" / "debug" / "moonwater-tabix-index"
    tabix = shutil.which("tabix")
    bgzip = shutil.which("bgzip")

    # 1. Golden fixture parity
    fdir = ROOT / "crates" / "tabix-index" / "fixtures"
    for preset, fname in [("vcf", "sample.vcf.gz"), ("bed", "sample.bed.gz")]:
        cfg = json.dumps({"preset": preset, "indexFormat": "tbi"})
        got = run_cmd([str(bin_path), "--config", cfg, str(fdir / fname)])
        exp = (fdir / f"{fname}.tbi").read_bytes()
        assert got == exp, f"golden {fname}.tbi mismatch"

    if not (tabix and bgzip):
        print("PASS: moonwater.tabix-index matches goldens (tabix/bgzip not installed)")
        return 0

    # 2. Live htslib tabix 1.19 header parity + region query round-trip across VCF, BED, GFF in .tbi and .csi
    rng = random.Random(20260505)
    total_queries = 0
    with tempfile.TemporaryDirectory(prefix="mw_tabix_ref_") as tmp_s:
        tmp = Path(tmp_s)
        for preset in ("vcf", "bed", "gff"):
            for case_idx in range(5):
                lines: list[str] = []
                if preset == "vcf":
                    lines.extend([
                        "##fileformat=VCFv4.2",
                        '##INFO=<ID=END,Number=1,Type=Integer,Description="End position">',
                        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO",
                    ])
                elif preset == "gff":
                    lines.append("##gff-version 3")

                chrom_ranges: list[tuple[str, int, int]] = []
                for chrom in ("chr1", "chr2", "chr3"):
                    pos = rng.randint(100, 1000)
                    first_p = pos
                    for _ in range(rng.randint(8, 25)):
                        pos += rng.randint(50, 8000)
                        if preset == "vcf":
                            r = rng.random()
                            if r < 0.15:
                                end_p = pos + rng.randint(500, 5000)
                                lines.append(f"{chrom}\t{pos}\t.\tA\t<DEL>\t50\tPASS\tEND={end_p}")
                            elif r < 0.30:
                                end_p = pos + rng.randint(500, 5000)
                                lines.append(f"{chrom}\t{pos}\t.\tA\t.\t50\tPASS\tEND={end_p}")
                            else:
                                ref = "A" * rng.randint(1, 5)
                                lines.append(f"{chrom}\t{pos}\t.\t{ref}\tG\t50\tPASS\t.")
                        elif preset == "bed":
                            end_p = pos + rng.randint(10, 4000)
                            lines.append(f"{chrom}\t{pos}\t{end_p}\tfeat_{pos}")
                        else:
                            end_p = pos + rng.randint(10, 4000)
                            lines.append(f"{chrom}\tsrc\texon\t{pos}\t{end_p}\t.\t+\t.\tID=e{pos}")
                    chrom_ranges.append((chrom, first_p, pos + 5000))

                plain_path = tmp / f"{preset}_{case_idx}.{preset}"
                plain_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
                run_cmd([bgzip, "-f", str(plain_path)])
                gz_path = tmp / f"{preset}_{case_idx}.{preset}.gz"

                for idx_fmt in ("tbi", "csi"):
                    # Generate reference index with htslib tabix 1.19
                    ref_copy = tmp / f"ref_{preset}_{case_idx}_{idx_fmt}.{preset}.gz"
                    mw_copy = tmp / f"mw_{preset}_{case_idx}_{idx_fmt}.{preset}.gz"
                    shutil.copyfile(gz_path, ref_copy)
                    shutil.copyfile(gz_path, mw_copy)

                    tabix_cmd = [tabix, "-p", preset]
                    if idx_fmt == "csi":
                        tabix_cmd.insert(1, "-C")
                    tabix_cmd.append(str(ref_copy))
                    run_cmd(tabix_cmd)
                    ref_idx = Path(f"{ref_copy}.{idx_fmt}").read_bytes()

                    # Generate Moonwater index
                    mw_cfg = json.dumps({"preset": preset, "indexFormat": idx_fmt})
                    mw_idx = run_cmd([str(bin_path), "--config", mw_cfg, str(mw_copy)])
                    Path(f"{mw_copy}.{idx_fmt}").write_bytes(mw_idx)

                    # Verify exact Tabix/CSI header fields match htslib
                    if idx_fmt == "tbi":
                        assert parse_tbi_header(mw_idx) == parse_tbi_header(ref_idx), (
                            f"TBI header mismatch on {preset} case {case_idx}"
                        )
                    else:
                        mw_h = parse_csi_header(mw_idx)
                        ref_h = parse_csi_header(ref_idx)
                        # Note: tabix -C defaults to depth=8 while Moonwater defaults to depth=5;
                        # all Tabix aux fields (format, cols, meta, skip, names, n_ref) must match identically.
                        for k in ("n_ref", "format", "col_seq", "col_beg", "col_end", "meta", "skip", "names"):
                            assert mw_h[k] == ref_h[k], f"CSI header {k} mismatch on {preset} case {case_idx}"

                    # Verify live htslib `tabix <file> <region>` returns IDENTICAL records using Moonwater's index!
                    for chrom, lo, hi in chrom_ranges:
                        for _ in range(3):
                            q1 = rng.randint(max(1, lo - 500), hi)
                            q2 = q1 + rng.randint(100, 12000)
                            region = f"{chrom}:{q1}-{q2}"
                            ref_res = run_cmd([tabix, str(ref_copy), region])
                            mw_res = run_cmd([tabix, str(mw_copy), region])
                            assert mw_res == ref_res, (
                                f"tabix query mismatch ({preset} {idx_fmt} {region}):\n"
                                f"mw={mw_res!r}\nref={ref_res!r}"
                            )
                            total_queries += 1

    print(
        f"PASS: moonwater.tabix-index matches live htslib tabix 1.19 across VCF/BED/GFF "
        f"(.tbi & .csi headers + {total_queries}/{total_queries} live region queries + goldens)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
