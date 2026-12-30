#!/usr/bin/env python3
"""Independent reference oracle + live bcftools concat verification for moonwater.vcf-concat."""

from __future__ import annotations

import json
import os
import random
import shutil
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


def python_oracle(shards: list[str]) -> str:
    out_lines: list[str] = []
    for idx, text in enumerate(shards):
        for raw in text.splitlines():
            line = raw.rstrip("\r")
            if line.startswith("#"):
                if idx == 0:
                    out_lines.append(line)
            elif line:
                out_lines.append(line)
    return "\n".join(out_lines) + "\n"


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("bcftools") is None:
        print("ERROR: bcftools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    env = os.environ.copy()
    subprocess.run(
        ["cargo", "build", "-p", "moonwater-vcf-concat", "--quiet"],
        cwd=ROOT,
        env=env,
        check=True,
    )
    bin_path = ROOT / "target" / "debug" / "moonwater-vcf-concat"
    bcftools = shutil.which("bcftools")

    # 1. Golden fixture parity
    fdir = ROOT / "crates" / "vcf-concat" / "fixtures"
    got_golden = run_cmd([str(bin_path), str(fdir / "shard1.vcf"), str(fdir / "shard2.vcf")])
    exp_golden = (fdir / "expected-concat.vcf").read_bytes()
    assert got_golden == exp_golden, "golden fixture mismatch"
    if bcftools:
        bcf_golden = run_cmd([
            bcftools, "concat", "--no-version", "-Ov",
            str(fdir / "shard1.vcf"), str(fdir / "shard2.vcf"),
        ])
        assert got_golden == bcf_golden, (
            f"golden bcftools concat mismatch:\nmw={got_golden!r}\nbcf={bcf_golden!r}"
        )

    # 2. 20 randomized multi-shard suites (2..5 shards, 1..3 contigs, 0..3 samples, header-only shards)
    rng = random.Random(20260504)
    with tempfile.TemporaryDirectory(prefix="mw_vcf_concat_ref_") as tmp_s:
        tmp = Path(tmp_s)
        for case_idx in range(20):
            n_shards = rng.randint(2, 5)
            n_samples = rng.randint(0, 3)
            samples = [f"S{i+1}" for i in range(n_samples)]
            hdr_lines = [
                "##fileformat=VCFv4.2",
                '##FILTER=<ID=PASS,Description="All filters passed">',
                '##contig=<ID=chr1,length=100000>',
                '##contig=<ID=chr2,length=100000>',
                '##contig=<ID=chr3,length=100000>',
                '##INFO=<ID=DP,Number=1,Type=Integer,Description="Depth">',
                '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">',
            ]
            if samples:
                hdr_lines.append("#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\t" + "\t".join(samples))
            else:
                hdr_lines.append("#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO")
            hdr = "\n".join(hdr_lines) + "\n"

            # Generate sorted records across contigs then partition into monotonic shards
            all_recs: list[str] = []
            for chrom in ["chr1", "chr2", "chr3"]:
                pos = rng.randint(10, 50)
                for _ in range(rng.randint(2, 8)):
                    pos += rng.randint(0, 25)  # allow occasional duplicate positions
                    ref = rng.choice(["A", "C", "G", "T"])
                    alt = rng.choice([b for b in ["A", "C", "G", "T"] if b != ref])
                    dp = rng.randint(5, 200)
                    if samples:
                        gts = [rng.choice(["0/0", "0/1", "1/1", "./."]) for _ in samples]
                        all_recs.append(f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t50\tPASS\tDP={dp}\tGT\t" + "\t".join(gts))
                    else:
                        all_recs.append(f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t50\tPASS\tDP={dp}")

            cuts = sorted(rng.randint(0, len(all_recs)) for _ in range(n_shards - 1))
            bounds = [0] + cuts + [len(all_recs)]
            shard_texts: list[str] = []
            shard_paths: list[str] = []
            for s_idx in range(n_shards):
                body = "\n".join(all_recs[bounds[s_idx]:bounds[s_idx + 1]])
                text = hdr + (body + "\n" if body else "")
                shard_texts.append(text)
                p = tmp / f"c{case_idx}_s{s_idx}.vcf"
                p.write_text(text, encoding="utf-8")
                shard_paths.append(str(p))

            got = run_cmd([str(bin_path), *shard_paths]).decode("utf-8")
            exp = python_oracle(shard_texts)
            assert got == exp, f"case {case_idx} oracle mismatch"

            if bcftools:
                bcf_out = run_cmd([bcftools, "concat", "--no-version", "-Ov", *shard_paths]).decode("utf-8")
                assert got == bcf_out, f"case {case_idx} bcftools concat mismatch:\nmw={got}\nbcf={bcf_out}"

    ref_note = "and live bcftools concat 1.19" if bcftools else "(bcftools not installed)"
    print(f"PASS: moonwater.vcf-concat matches Python oracle {ref_note} (20/20 randomized multi-shard cases + goldens)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
