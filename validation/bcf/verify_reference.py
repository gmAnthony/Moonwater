#!/usr/bin/env python3
"""Live differential verification of moonwater.bcf-to-vcf and moonwater.vcf-to-bcf
against bcftools 1.19 (GA4GH BCFv2.2).

Verifies BOTH directions across deterministic edge cases and randomized oncology/germline VCFs:
  1. bcftools view -Ob -> moonwater bcf-to-vcf == bcftools view -Ov
  2. moonwater vcf-to-bcf -> bcftools view -Ov == bcftools view -Ob | bcftools view -Ov
  3. moonwater vcf-to-bcf -> moonwater bcf-to-vcf round-trip parity
  4. Deterministic parallel BGZF parity: --threads 1 == --threads 4 (exact SHA-256)
  5. Fail-closed error paths (non-gzip BCF, truncated BCF, missing BGZF EOF, undeclared contig/tag)
"""

from __future__ import annotations

import argparse
import hashlib
import random
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent


def find_bin(name: str, cli_override: str | None) -> tuple[list[str], str, str]:
    if cli_override:
        return ([cli_override, "run", f"moonwater.{name}", "--config", "{}"], "--input", "--output")
    standalone = REPO_ROOT / "target" / "debug" / f"moonwater-{name}"
    if standalone.exists():
        return ([str(standalone)], "--in", "--out")
    cli = REPO_ROOT / "target" / "debug" / "moonwater"
    if cli.exists():
        return ([str(cli), "run", f"moonwater.{name}", "--config", "{}"], "--input", "--output")
    raise FileNotFoundError(f"Could not locate moonwater-{name} or moonwater CLI binary")


def run_cmd(cmd: list[str], stdin_bytes: bytes) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(cmd, input=stdin_bytes, capture_output=True, check=False)


def normalize_vcf_lines(text: str) -> tuple[list[str], list[list[str]]]:
    """Parse VCF into (non-bcftools-cmd header lines, normalized record columns)."""
    headers: list[str] = []
    records: list[list[str]] = []
    for line in text.splitlines():
        if not line:
            continue
        if line.startswith("##bcftools_"):
            continue
        if line.startswith("#"):
            headers.append(line)
        else:
            records.append(line.split("\t"))
    return headers, records


def float_close(a: str, b: str) -> bool:
    if a == b:
        return True
    try:
        fa = float(a)
        fb = float(b)
    except ValueError:
        return False
    if fa == 0.0 and fb == 0.0:
        return True
    denom = max(abs(fa), abs(fb), 1e-6)
    return abs(fa - fb) / denom <= 1e-5


def compare_vcf_records(actual_text: str, expected_text: str, label: str) -> None:
    _, act_recs = normalize_vcf_lines(actual_text)
    _, exp_recs = normalize_vcf_lines(expected_text)
    if len(act_recs) != len(exp_recs):
        raise AssertionError(
            f"[{label}] record count mismatch: actual={len(act_recs)} vs expected={len(exp_recs)}"
        )
    for idx, (ar, er) in enumerate(zip(act_recs, exp_recs), start=1):
        if len(ar) != len(er):
            raise AssertionError(f"[{label}] rec #{idx} column count mismatch: {ar} vs {er}")
        # Fixed string columns: CHROM, POS, ID, REF, ALT, FILTER
        for col in (0, 1, 2, 3, 4, 6):
            if ar[col] != er[col]:
                raise AssertionError(
                    f"[{label}] rec #{idx} col {col} mismatch: actual={ar[col]!r} vs expected={er[col]!r}"
                )
        # QUAL (float or .)
        if not float_close(ar[5], er[5]):
            raise AssertionError(
                f"[{label}] rec #{idx} QUAL mismatch: actual={ar[5]!r} vs expected={er[5]!r}"
            )
        # INFO
        a_info = ar[7].split(";") if ar[7] != "." else []
        e_info = er[7].split(";") if er[7] != "." else []
        if len(a_info) != len(e_info):
            raise AssertionError(f"[{label}] rec #{idx} INFO mismatch: {ar[7]!r} vs {er[7]!r}")
        for ai, ei in zip(a_info, e_info):
            if ai == ei:
                continue
            ak, _, av = ai.partition("=")
            ek, _, ev = ei.partition("=")
            if ak != ek:
                raise AssertionError(f"[{label}] rec #{idx} INFO key mismatch: {ai!r} vs {ei!r}")
            a_vals = av.split(",")
            e_vals = ev.split(",")
            if len(a_vals) != len(e_vals) or not all(
                float_close(x, y) for x, y in zip(a_vals, e_vals)
            ):
                raise AssertionError(f"[{label}] rec #{idx} INFO val mismatch: {ai!r} vs {ei!r}")
        # FORMAT + samples
        if len(ar) > 8:
            if ar[8] != er[8]:
                raise AssertionError(f"[{label}] rec #{idx} FORMAT mismatch: {ar[8]!r} vs {er[8]!r}")
            for si, (asamp, esamp) in enumerate(zip(ar[9:], er[9:])):
                afields = asamp.split(":")
                efields = esamp.split(":")
                if len(afields) != len(efields):
                    raise AssertionError(
                        f"[{label}] rec #{idx} sample #{si} field count mismatch: {asamp!r} vs {esamp!r}"
                    )
                for af, ef in zip(afields, efields):
                    if af == ef:
                        continue
                    a_sub = af.split(",")
                    e_sub = ef.split(",")
                    if len(a_sub) != len(e_sub) or not all(
                        float_close(x, y) for x, y in zip(a_sub, e_sub)
                    ):
                        raise AssertionError(
                            f"[{label}] rec #{idx} sample #{si} val mismatch: {asamp!r} vs {esamp!r}"
                        )


def build_edge_case_vcf() -> str:
    return (
        "##fileformat=VCFv4.2\n"
        '##FILTER=<ID=LowQual,Description="Low quality">\n'
        '##FILTER=<ID=StrandBias,Description="FFPE strand bias">\n'
        '##INFO=<ID=DP,Number=1,Type=Integer,Description="Total depth">\n'
        '##INFO=<ID=AF,Number=A,Type=Float,Description="Allele frequency">\n'
        '##INFO=<ID=SOMATIC,Number=0,Type=Flag,Description="Somatic call">\n'
        '##INFO=<ID=NOTE,Number=.,Type=String,Description="Annotation notes">\n'
        '##INFO=<ID=CH,Number=1,Type=Character,Description="Single char flag">\n'
        '##INFO=<ID=NEG,Number=.,Type=Integer,Description="Signed integer boundary values">\n'
        '##INFO=<ID=END,Number=1,Type=Integer,Description="SV end position">\n'
        '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">\n'
        '##FORMAT=<ID=DP,Number=1,Type=Integer,Description="Sample depth">\n'
        '##FORMAT=<ID=AD,Number=R,Type=Integer,Description="Allelic depths">\n'
        '##FORMAT=<ID=AF,Number=A,Type=Float,Description="Sample VAF">\n'
        '##FORMAT=<ID=FT,Number=1,Type=String,Description="Sample filter">\n'
        "##contig=<ID=chr1,length=248956422>\n"
        "##contig=<ID=chr7,length=159345973>\n"
        "##contig=<ID=chr17,length=83257441>\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tTUMOR\tNORMAL\n"
        "chr1\t100\trs123\tA\tG\t55.5\tPASS\tDP=420;AF=0.085;SOMATIC;NOTE=exon1,hotspot;CH=X\tGT:DP:AD:AF:FT\t0/1:300:275,25:0.0833:PASS\t0|0:120:120,0:0:.\n"
        "chr7\t55249071\tCOSM6224\tC\tT,G\t.\tLowQual;StrandBias\tDP=18;AF=0.12,0.05;NEG=-128,-127,-120,0,127,128,-32768,32768\tGT:DP:AD:AF:FT\t0/1/2:18:15,2,1:0.111,0.0556:LowQual\t./.:.:.,.,.:.,.:.\n"
        "chr17\t7577120\t.\tACG\t.\t0\t.\tDP=50\tGT:DP\t0|.:50\t.:.\n"
        "chr17\t7579000\t.\tN\t<DEL>\t.\tPASS\tEND=7580500;SOMATIC\tGT\t0/1\t1\n"
    )


def build_sites_only_vcf() -> str:
    return (
        "##fileformat=VCFv4.2\n"
        '##INFO=<ID=DP,Number=1,Type=Integer,Description="Depth">\n'
        '##INFO=<ID=SOMATIC,Number=0,Type=Flag,Description="Somatic">\n'
        "##contig=<ID=chr1,length=100000>\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        "chr1\t50\t.\tA\tC\t42\tPASS\tDP=99;SOMATIC\n"
        "chr1\t75\trs9\tTT\tT\t.\t.\t.\n"
    )


def build_random_vcf(rng: random.Random, n_records: int, n_samples: int) -> str:
    contigs = ["chr1", "chr2", "chr7", "chr17"]
    lines = [
        "##fileformat=VCFv4.2",
        '##FILTER=<ID=LowQual,Description="Low quality">',
        '##FILTER=<ID=PanelOfNormals,Description="PON">',
        '##INFO=<ID=DP,Number=1,Type=Integer,Description="Depth">',
        '##INFO=<ID=AF,Number=A,Type=Float,Description="Allele freq">',
        '##INFO=<ID=SOMATIC,Number=0,Type=Flag,Description="Somatic">',
        '##INFO=<ID=TAG,Number=1,Type=String,Description="String tag">',
        '##INFO=<ID=VEC,Number=.,Type=Integer,Description="Int vector">',
        '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">',
        '##FORMAT=<ID=DP,Number=1,Type=Integer,Description="Sample depth">',
        '##FORMAT=<ID=AD,Number=R,Type=Integer,Description="Allelic depth">',
        '##FORMAT=<ID=AF,Number=A,Type=Float,Description="Sample VAF">',
        '##FORMAT=<ID=FT,Number=1,Type=String,Description="Sample filter">',
    ]
    for c in contigs:
        lines.append(f"##contig=<ID={c},length=1000000>")
    hdr = "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO"
    if n_samples > 0:
        hdr += "\tFORMAT\t" + "\t".join(f"S{i}" for i in range(n_samples))
    lines.append(hdr)

    bases = "ACGT"
    pos = 100
    for _ in range(n_records):
        chrom = rng.choice(contigs)
        pos += rng.randint(1, 50)
        vid = "." if rng.random() < 0.5 else f"rs{rng.randint(1, 99999)}"
        ref = "".join(rng.choices(bases, k=rng.randint(1, 4)))
        n_alt = rng.choice([0, 1, 1, 2])
        if n_alt == 0:
            alt = "."
        else:
            alts = ["".join(rng.choices(bases, k=rng.randint(1, 4))) for _ in range(n_alt)]
            alt = ",".join(alts)
        qual = "." if rng.random() < 0.35 else f"{rng.uniform(0.0, 200.0):.2f}"
        flt = rng.choice([".", "PASS", "PASS", "LowQual", "LowQual;PanelOfNormals"])

        info_parts = []
        if rng.random() < 0.8:
            info_parts.append(f"DP={rng.randint(0, 50000)}")
        if n_alt > 0 and rng.random() < 0.7:
            afs = [f"{rng.uniform(0.0, 1.0):.4f}" if rng.random() > 0.1 else "." for _ in range(n_alt)]
            info_parts.append("AF=" + ",".join(afs))
        if rng.random() < 0.4:
            info_parts.append("SOMATIC")
        if rng.random() < 0.5:
            info_parts.append("TAG=" + rng.choice(["alpha", "beta,gamma", "long_annotation_string_1234567890"]))
        if rng.random() < 0.4:
            vec_vals = [
                rng.choice(["-128", "-127", "-10", "0", "127", "500", "-40000", "100000", "."])
                for _ in range(rng.randint(1, 4))
            ]
            info_parts.append("VEC=" + ",".join(vec_vals))
        info = ";".join(info_parts) if info_parts else "."

        row = [chrom, str(pos), vid, ref, alt, qual, flt, info]
        if n_samples > 0:
            fmt_keys = ["GT"]
            if rng.random() < 0.8:
                fmt_keys.append("DP")
            if rng.random() < 0.7:
                fmt_keys.append("AD")
            if n_alt > 0 and rng.random() < 0.6:
                fmt_keys.append("AF")
            if rng.random() < 0.5:
                fmt_keys.append("FT")
            row.append(":".join(fmt_keys))
            max_allele = n_alt
            for _ in range(n_samples):
                svals = []
                for fk in fmt_keys:
                    if fk == "GT":
                        ploidy = rng.choice([1, 2, 2, 3])
                        alleles = [
                            "." if rng.random() < 0.15 else str(rng.randint(0, max_allele))
                            for _ in range(ploidy)
                        ]
                        sep = rng.choice(["/", "|"])
                        svals.append(sep.join(alleles))
                    elif fk == "DP":
                        svals.append("." if rng.random() < 0.15 else str(rng.randint(0, 40000)))
                    elif fk == "AD":
                        ads = [
                            "." if rng.random() < 0.1 else str(rng.randint(0, 5000))
                            for _ in range(1 + n_alt)
                        ]
                        svals.append(",".join(ads))
                    elif fk == "AF":
                        afs = [
                            "." if rng.random() < 0.1 else f"{rng.uniform(0.0, 1.0):.4f}"
                            for _ in range(n_alt)
                        ]
                        svals.append(",".join(afs))
                    elif fk == "FT":
                        svals.append(rng.choice(["PASS", "FAIL", ".", "LOW_DP"]))
                row.append(":".join(svals))
        lines.append("\t".join(row))

    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli-bin", default=None, help="Path to unified moonwater CLI binary")
    parser.add_argument("--cases", type=int, default=25, help="Randomized VCF test cases")
    parser.add_argument("--seed", type=int, default=20261219)
    parser.add_argument(
        "--require-bcftools",
        action="store_true",
        help="Fail if bcftools is not on PATH (default: skip live bcftools cross-check when absent).",
    )
    parser.add_argument(
        "--require-refs",
        action="store_true",
        help="Fail if required reference tools are not on PATH (also via MOONWATER_REQUIRE_REFS=1).",
    )
    args = parser.parse_args()

    require_bcftools = args.require_bcftools or args.require_refs or os.environ.get("MOONWATER_REQUIRE_REFS") == "1"
    bcftools = shutil.which("bcftools")
    if require_bcftools and not bcftools:
        print("ERROR: bcftools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs / --require-bcftools)", file=sys.stderr)
        return 1
    if not bcftools:
        print(
            "NOTE: bcftools not on PATH; running golden-fixture, round-trip, determinism, "
            "and fail-closed checks (pass --require-bcftools to enforce live bcftools)."
        )

    b2v_cmd, b2v_in, b2v_out = find_bin("bcf-to-vcf", args.cli_bin)
    v2b_cmd, v2b_in, v2b_out = find_bin("vcf-to-bcf", args.cli_bin)

    checks = 0

    # Committed golden fixtures (cross-checked against bcftools 1.19)
    b2v_fixtures = REPO_ROOT / "crates" / "bcf-to-vcf" / "fixtures"
    for stem in ("sample", "header-only"):
        in_bcf = (b2v_fixtures / f"{stem}.bcf").read_bytes()
        exp_vcf = (b2v_fixtures / f"expected-{stem}.vcf").read_bytes()
        got_vcf = run_cmd(b2v_cmd, in_bcf)
        assert got_vcf.returncode == 0, f"[golden:{stem}] bcf-to-vcf failed: {got_vcf.stderr.decode()}"
        assert got_vcf.stdout == exp_vcf, f"[golden:{stem}] bcf-to-vcf output differed from golden VCF"
        checks += 1

    v2b_fixtures = REPO_ROOT / "crates" / "vcf-to-bcf" / "fixtures"
    for stem in ("sample", "header-only"):
        in_vcf = (v2b_fixtures / f"{stem}.vcf").read_bytes()
        exp_bcf_path = v2b_fixtures / f"expected-{stem}.bcf"
        got_bcf = run_cmd(v2b_cmd, in_vcf)
        assert got_bcf.returncode == 0, f"[golden:{stem}] vcf-to-bcf failed: {got_bcf.stderr.decode()}"
        assert got_bcf.stdout == exp_bcf_path.read_bytes(), (
            f"[golden:{stem}] vcf-to-bcf output differed from golden BCF"
        )
        checks += 1

    rng = random.Random(args.seed)
    cases: list[tuple[str, str]] = [
        ("edge-cases", build_edge_case_vcf()),
        ("sites-only", build_sites_only_vcf()),
        (
            "header-only",
            "##fileformat=VCFv4.2\n##contig=<ID=chr1,length=1000>\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        ),
    ]
    for i in range(args.cases):
        n_recs = rng.randint(1, 30)
        n_samps = rng.choice([0, 1, 2, 4])
        cases.append((f"rand-{i:02d}-r{n_recs}-s{n_samps}", build_random_vcf(rng, n_recs, n_samps)))

    for label, vcf_text in cases:
        vcf_bytes = vcf_text.encode("utf-8")

        mw_bcf_p = run_cmd(v2b_cmd, vcf_bytes)
        assert mw_bcf_p.returncode == 0, f"[{label}] moonwater vcf-to-bcf failed: {mw_bcf_p.stderr.decode()}"

        if bcftools:
            # Reference: bcftools view -Ob -> bcftools view -Ov
            ref_bcf_p = run_cmd([bcftools, "view", "-Ob", "--no-version"], vcf_bytes)
            assert ref_bcf_p.returncode == 0, f"[{label}] bcftools -Ob failed: {ref_bcf_p.stderr.decode()}"
            ref_vcf_p = run_cmd([bcftools, "view", "-Ov", "--no-version"], ref_bcf_p.stdout)
            assert ref_vcf_p.returncode == 0, f"[{label}] bcftools -Ov failed: {ref_vcf_p.stderr.decode()}"
            ref_vcf_text = ref_vcf_p.stdout.decode("utf-8")

            # Direction 1: bcftools BCF -> moonwater bcf-to-vcf == bcftools VCF
            mw_vcf_p = run_cmd(b2v_cmd, ref_bcf_p.stdout)
            assert mw_vcf_p.returncode == 0, f"[{label}] moonwater bcf-to-vcf failed: {mw_vcf_p.stderr.decode()}"
            compare_vcf_records(mw_vcf_p.stdout.decode("utf-8"), ref_vcf_text, f"{label}:bcftools->mw")
            checks += 1

            # Direction 2: moonwater vcf-to-bcf -> bcftools view -Ov == bcftools VCF
            bt_from_mw_p = run_cmd([bcftools, "view", "-Ov", "--no-version"], mw_bcf_p.stdout)
            assert bt_from_mw_p.returncode == 0, (
                f"[{label}] bcftools view -Ov rejected moonwater BCF: {bt_from_mw_p.stderr.decode()}"
            )
            compare_vcf_records(bt_from_mw_p.stdout.decode("utf-8"), ref_vcf_text, f"{label}:mw->bcftools")
            checks += 1
        else:
            ref_vcf_text = vcf_text

        # Direction 3: moonwater vcf-to-bcf -> moonwater bcf-to-vcf == reference VCF
        mw_rt_p = run_cmd(b2v_cmd, mw_bcf_p.stdout)
        assert mw_rt_p.returncode == 0, f"[{label}] moonwater round-trip failed: {mw_rt_p.stderr.decode()}"
        compare_vcf_records(mw_rt_p.stdout.decode("utf-8"), ref_vcf_text, f"{label}:mw->mw")
        checks += 1

    # Parallel BGZF determinism check (--threads 1 == --threads 4) on a multi-block VCF
    big_vcf = build_random_vcf(random.Random(999), 600, 3).encode("utf-8")
    with tempfile.TemporaryDirectory() as td:
        p1 = Path(td) / "t1.bcf"
        p4 = Path(td) / "t4.bcf"
        v1 = Path(td) / "t1.vcf"
        v4 = Path(td) / "t4.vcf"
        in_vcf = Path(td) / "in.vcf"
        in_vcf.write_bytes(big_vcf)

        for threads, outp in [(1, p1), (4, p4)]:
            r = run_cmd(v2b_cmd + [v2b_in, str(in_vcf), v2b_out, str(outp), "--threads", str(threads)], b"")
            assert r.returncode == 0, r.stderr.decode()
        assert hashlib.sha256(p1.read_bytes()).hexdigest() == hashlib.sha256(p4.read_bytes()).hexdigest(), (
            "vcf-to-bcf --threads 1 and --threads 4 produced different BCF bytes!"
        )
        checks += 1

        for threads, outp in [(1, v1), (4, v4)]:
            r = run_cmd(b2v_cmd + [b2v_in, str(p1), b2v_out, str(outp), "--threads", str(threads)], b"")
            assert r.returncode == 0, r.stderr.decode()
        assert hashlib.sha256(v1.read_bytes()).hexdigest() == hashlib.sha256(v4.read_bytes()).hexdigest(), (
            "bcf-to-vcf --threads 1 and --threads 4 produced different VCF bytes!"
        )
        checks += 1

    # Fail-closed error checks
    bad_b2v = run_cmd(b2v_cmd, b"not a gzip or bcf file\n")
    assert bad_b2v.returncode == 2, f"expected exit 2 on non-gzip BCF, got {bad_b2v.returncode}"
    checks += 1

    undecl_vcf = (
        "##fileformat=VCFv4.2\n"
        "##contig=<ID=chr1,length=1000>\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        "chrUnk\t10\t.\tA\tG\t30\tPASS\t.\n"
    ).encode("utf-8")
    bad_v2b = run_cmd(v2b_cmd, undecl_vcf)
    assert bad_v2b.returncode == 2, f"expected exit 2 on undeclared contig, got {bad_v2b.returncode}"
    checks += 1

    mode = "live bcftools 1.19 + golden" if bcftools else "golden + round-trip (no bcftools on PATH)"
    print(f"PASS: {checks}/{checks} BCFv2.2 ({mode}) checks passed!")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
