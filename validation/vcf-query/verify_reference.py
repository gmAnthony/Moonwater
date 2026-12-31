#!/usr/bin/env python3
"""Independent Python oracle + live bcftools query 1.19 verification for moonwater.vcf-query@0.1.0."""

from __future__ import annotations

import json
import random
import re
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = ROOT / "crates/vcf-query/fixtures"


def run_cmd(cmd: list[str], *, stdin_bytes: bytes | None = None) -> bytes:
    proc = subprocess.run(cmd, input=stdin_bytes, capture_output=True)
    if proc.returncode != 0:
        raise RuntimeError(
            f"command failed ({proc.returncode}): {' '.join(cmd)}\n"
            f"stderr:\n{proc.stderr.decode('utf-8', errors='replace')}"
        )
    return proc.stdout


def python_oracle(vcf_text: str, cfg: dict) -> str:
    cols = cfg.get("columns", ["CHROM", "POS", "REF", "ALT", "QUAL", "FILTER"])
    sample_mode = cfg.get("sampleMode", "long")
    req_samples = cfg.get("samples", None)
    include_header = cfg.get("includeHeader", True)
    missing = cfg.get("missingValue", ".")

    flag_info: set[str] = set()
    header_samples: list[str] = []
    data_lines: list[str] = []
    for raw in vcf_text.splitlines():
        if raw.startswith("##INFO=<"):
            m_id = re.search(r"ID=([^,>]+)", raw)
            m_ty = re.search(r"Type=([^,>]+)", raw)
            if m_id and m_ty and m_ty.group(1) == "Flag":
                flag_info.add(m_id.group(1))
        elif raw.startswith("#CHROM\t"):
            parts = raw.split("\t")
            header_samples = parts[9:] if len(parts) > 9 else []
        elif not raw.startswith("#") and raw.strip():
            data_lines.append(raw)

    sel_samples = (
        [(header_samples.index(s), s) for s in req_samples]
        if req_samples is not None
        else list(enumerate(header_samples))
    )
    uses_exp = any(c == "SAMPLE" or c.startswith("FORMAT/") for c in cols)

    def get_info(info_str: str, key: str) -> str:
        is_flag = key in flag_info
        if info_str == ".":
            return "0" if is_flag else missing
        for item in info_str.split(";"):
            if "=" in item:
                k, v = item.split("=", 1)
                if k == key:
                    return "1" if is_flag else (missing if v in ("", ".") else v)
            elif item == key:
                return "1"
        return "0" if is_flag else missing

    def get_fmt(fmt_str: str, sample_str: str, key: str) -> str:
        keys = fmt_str.split(":") if fmt_str else []
        if key not in keys or sample_str in ("", "."):
            return missing
        idx = keys.index(key)
        vals = sample_str.split(":")
        if idx >= len(vals) or vals[idx] in ("", "."):
            return missing
        return vals[idx]

    out_lines: list[str] = []
    if include_header:
        hdr_cells: list[str] = []
        for c in cols:
            if sample_mode == "wide" and c.startswith("FORMAT/"):
                k = c[len("FORMAT/"):]
                for _, sn in sel_samples:
                    hdr_cells.append(f"{sn}:{k}")
            else:
                hdr_cells.append(c)
        out_lines.append("\t".join(hdr_cells))

    for line in data_lines:
        p = line.split("\t")
        fixed = {"CHROM": p[0], "POS": p[1], "ID": p[2], "REF": p[3], "ALT": p[4], "QUAL": p[5], "FILTER": p[6]}
        info = p[7]
        fmt = p[8] if len(p) > 8 else ""
        s_cols = p[9:] if len(p) > 9 else []

        if sample_mode == "long" and uses_exp:
            for si, sn in sel_samples:
                row: list[str] = []
                for c in cols:
                    if c in fixed:
                        row.append(fixed[c])
                    elif c == "SAMPLE":
                        row.append(sn)
                    elif c.startswith("INFO/"):
                        row.append(get_info(info, c[5:]))
                    elif c.startswith("FORMAT/"):
                        row.append(get_fmt(fmt, s_cols[si], c[7:]))
                out_lines.append("\t".join(row))
        else:
            row = []
            for c in cols:
                if c in fixed:
                    row.append(fixed[c])
                elif c.startswith("INFO/"):
                    row.append(get_info(info, c[5:]))
                elif c.startswith("FORMAT/"):
                    k = c[7:]
                    for si, _ in sel_samples:
                        row.append(get_fmt(fmt, s_cols[si], k))
            out_lines.append("\t".join(row))

    return ("\n".join(out_lines) + "\n") if out_lines else ""


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("bcftools") is None:
        print("ERROR: bcftools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    run_cmd(["cargo", "build", "--locked", "-p", "moonwater-vcf-query"])
    bin_path = ROOT / "target/debug/moonwater-vcf-query"
    bcftools = shutil.which("bcftools")

    # 1. Golden fixture parity
    sample_vcf = (FIXTURES / "sample.vcf").read_bytes()
    cfg_long = {
        "columns": ["CHROM", "POS", "SAMPLE", "INFO/DP", "INFO/SOMATIC", "FORMAT/GT", "FORMAT/AF"],
        "sampleMode": "long",
    }
    got_long = run_cmd([str(bin_path), "--config", json.dumps(cfg_long)], stdin_bytes=sample_vcf)
    assert got_long == (FIXTURES / "expected-long.tsv").read_bytes()
    assert got_long.decode("utf-8") == python_oracle(sample_vcf.decode("utf-8"), cfg_long)

    cfg_wide = {
        "columns": ["CHROM", "POS", "REF", "ALT", "INFO/DP", "FORMAT/GT", "FORMAT/AF"],
        "sampleMode": "wide",
    }
    got_wide = run_cmd([str(bin_path), "--config", json.dumps(cfg_wide)], stdin_bytes=sample_vcf)
    assert got_wide == (FIXTURES / "expected-wide.tsv").read_bytes()
    assert got_wide.decode("utf-8") == python_oracle(sample_vcf.decode("utf-8"), cfg_wide)

    # 2. 20 randomized multi-sample VCFs verified against Python oracle and live bcftools query
    rng = random.Random(20261230)
    with tempfile.TemporaryDirectory(prefix="mw_vcf_query_") as tmp_str:
        tmp = Path(tmp_str)
        for case_idx in range(20):
            n_samples = rng.randint(1, 4)
            samples = [f"S{i + 1}" for i in range(n_samples)]
            lines = [
                "##fileformat=VCFv4.2",
                '##INFO=<ID=DP,Number=1,Type=Integer,Description="Depth">',
                '##INFO=<ID=SOMATIC,Number=0,Type=Flag,Description="Somatic">',
                '##FORMAT=<ID=GT,Number=1,Type=String,Description="GT">',
                '##FORMAT=<ID=GQ,Number=1,Type=Integer,Description="GQ">',
                "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\t" + "\t".join(samples),
            ]
            pos = 100
            for r in range(rng.randint(0, 15)):
                pos += rng.randint(1, 50)
                ref = rng.choice(["A", "C", "G", "T"])
                alt = rng.choice([b for b in ["A", "C", "G", "T"] if b != ref])
                info_parts = []
                if rng.random() < 0.8:
                    info_parts.append(f"DP={rng.randint(1, 200)}")
                if rng.random() < 0.4:
                    info_parts.append("SOMATIC")
                info_s = ";".join(info_parts) if info_parts else "."
                scols = []
                for _ in samples:
                    gt = rng.choice(["0/0", "0/1", "1/1", "./."])
                    if rng.random() < 0.25:
                        scols.append(gt)  # truncated trailing GQ
                    elif rng.random() < 0.25:
                        scols.append(f"{gt}:.")
                    else:
                        scols.append(f"{gt}:{rng.randint(10, 99)}")
                lines.append(f"chr1\t{pos}\t.\t{ref}\t{alt}\t50\tPASS\t{info_s}\tGT:GQ\t" + "\t".join(scols))

            vcf_text = "\n".join(lines) + "\n"
            vcf_bytes = vcf_text.encode("utf-8")

            for mode in ("long", "wide"):
                cfg = (
                    {
                        "columns": ["CHROM", "POS", "SAMPLE", "INFO/DP", "INFO/SOMATIC", "FORMAT/GT", "FORMAT/GQ"],
                        "sampleMode": "long",
                        "includeHeader": False,
                    }
                    if mode == "long"
                    else {
                        "columns": ["CHROM", "POS", "INFO/DP", "FORMAT/GT", "FORMAT/GQ"],
                        "sampleMode": "wide",
                        "includeHeader": False,
                    }
                )
                got = run_cmd([str(bin_path), "--config", json.dumps(cfg)], stdin_bytes=vcf_bytes).decode("utf-8")
                exp = python_oracle(vcf_text, cfg)
                assert got == exp, f"case {case_idx} mode={mode} oracle mismatch:\ngot={got}\nexp={exp}"

                if bcftools and mode == "long":
                    vcf_path = tmp / f"c{case_idx}.vcf"
                    vcf_path.write_bytes(vcf_bytes)
                    # bcftools query emits '.' for absent Type=Flag whereas ADR-0033 §3.5 specifies '0'.
                    bcf_out = run_cmd([
                        bcftools, "query",
                        "-f", "[%CHROM\t%POS\t%SAMPLE\t%INFO/DP\t%INFO/SOMATIC\t%GT\t%GQ\n]",
                        str(vcf_path),
                    ]).decode("utf-8")
                    got_lines = got.splitlines()
                    bcf_lines = bcf_out.splitlines()
                    assert len(got_lines) == len(bcf_lines), f"case {case_idx} row count mismatch"
                    for mw_row, bcf_row in zip(got_lines, bcf_lines):
                        mw_cols = mw_row.split("\t")
                        bcf_cols = bcf_row.split("\t")
                        assert len(mw_cols) == len(bcf_cols) == 7
                        # Documented Flag normalization: bcftools '.' -> Moonwater '0', '1' -> '1'
                        expected_flag = "0" if bcf_cols[4] == "." else bcf_cols[4]
                        assert mw_cols[:4] == bcf_cols[:4] and mw_cols[4] == expected_flag and mw_cols[5:] == bcf_cols[5:], (
                            f"case {case_idx} long bcftools query mismatch:\nmw={mw_row}\nbcf={bcf_row}"
                        )
                elif bcftools and mode == "wide":
                    vcf_path = tmp / f"c{case_idx}.vcf"
                    vcf_path.write_bytes(vcf_bytes)
                    bcf_wide = run_cmd([
                        bcftools, "query",
                        "-f", "%CHROM\t%POS\t%INFO/DP[\t%GT][\t%GQ]\n",
                        str(vcf_path),
                    ]).decode("utf-8")
                    assert got == bcf_wide, f"case {case_idx} wide bcftools query mismatch:\nmw={got}\nbcf={bcf_wide}"

    ref_note = "and live bcftools query 1.19" if bcftools else "(bcftools not installed)"
    print(f"PASS: moonwater.vcf-query matches Python oracle {ref_note} (20/20 randomized long+wide + goldens)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
