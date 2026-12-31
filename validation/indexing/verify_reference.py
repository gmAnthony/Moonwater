#!/usr/bin/env python3
"""Independent reference verification for ADR-0017 Pillar 5 genomic indexing:
  1. Pure-Rust `.fai` builder & extractor (`moonwater faidx`) vs `samtools faidx` (when installed) + Python oracle.
  2. GRCh38-safe `--reference-fai` parity for `moonwater.vcf-normalize` & `moonwater.bed-nuc` (output + ADR-0008 receipts).
  3. Pure-Rust `.bai` / `.csi` BAM slicing (`moonwater slice`, 1T == 4T) vs `samtools view` (when installed).
  4. Pure-Rust `.tbi` / `.csi` Tabix VCF & BED slicing (`moonwater slice`) vs `tabix` / `tabix -h` (when installed).

Component conformance only (`scientificValidation: "not-provided"`).
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent


def run_cmd(cmd: list[str], *, check: bool = True) -> subprocess.CompletedProcess[bytes]:
    res = subprocess.run(cmd, capture_output=True)
    if check and res.returncode != 0:
        raise RuntimeError(
            f"command failed ({res.returncode}): {' '.join(cmd)}\n"
            f"stderr:\n{res.stderr.decode('utf-8', errors='replace')}"
        )
    return res


def ensure_cli() -> Path:
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    bin_path = REPO_ROOT / "target" / "debug" / "moonwater"
    if not bin_path.is_file():
        run_cmd(["cargo", "build", "--locked", "-p", "moonwater-cli", "--bin", "moonwater"])
    return bin_path


def verify_fai_and_indexed_tools(mw: Path, tmp: Path) -> None:
    # 1. Verify `moonwater faidx --build-fai` and `--region` against Python oracle + live `samtools faidx`.
    chr1_seq = "ACGTacgtNN" * 15 + "GGGGCCCC"  # 158 bp
    chr2_seq = "ttttAAAAccccGGGG" * 8  # 128 bp
    fasta_lines = [">chr1 synthetic desc"]
    for i in range(0, len(chr1_seq), 60):
        fasta_lines.append(chr1_seq[i : i + 60])
    fasta_lines.append(">chr2")
    for i in range(0, len(chr2_seq), 50):
        fasta_lines.append(chr2_seq[i : i + 50])
    fasta_path = tmp / "ref.fa"
    fasta_path.write_text("\n".join(fasta_lines) + "\n", encoding="utf-8")

    fai_bytes = run_cmd([str(mw), "faidx", "--fasta", str(fasta_path), "--build-fai"]).stdout
    fai_path = tmp / "ref.fa.fai"
    fai_path.write_bytes(fai_bytes)

    samtools = shutil.which("samtools")
    if samtools:
        st_fa = tmp / "ref_st.fa"
        st_fa.write_bytes(fasta_path.read_bytes())
        run_cmd([samtools, "faidx", str(st_fa)])
        st_fai_bytes = (tmp / "ref_st.fa.fai").read_bytes()
        assert fai_bytes == st_fai_bytes, f"FAI mismatch:\nMW:\n{fai_bytes!r}\nST:\n{st_fai_bytes!r}"

    for region, expected_seq in [
        ("chr1:1-158", chr1_seq),
        ("chr1:55-75", chr1_seq[54:75]),
        ("chr2:45-105", chr2_seq[44:105]),
        ("chr2:10-10", chr2_seq[9:10]),
    ]:
        mw_out = run_cmd(
            [str(mw), "faidx", "--fasta", str(fasta_path), "--fai", str(fai_path), "--region", region]
        ).stdout
        got_seq = "".join(mw_out.decode("ascii").splitlines()[1:])
        assert got_seq == expected_seq, f"faidx {region}: got {got_seq!r}, expected {expected_seq!r}"
        if samtools:
            st_out = run_cmd([samtools, "faidx", "-n", "60", str(tmp / "ref_st.fa"), region]).stdout
            assert mw_out == st_out, f"faidx {region} differs from samtools faidx:\nMW:\n{mw_out!r}\nST:\n{st_out!r}"

    # 2. Verify `--reference-fai` parity for `moonwater.vcf-normalize` (output + ADR-0008 receipt).
    ref_fixture = REPO_ROOT / "crates" / "vcf-normalize" / "fixtures" / "reference.fa"
    vcf_fixture = REPO_ROOT / "crates" / "vcf-normalize" / "fixtures" / "variants.vcf"
    norm_fai = tmp / "norm_ref.fa.fai"
    norm_fai.write_bytes(run_cmd([str(mw), "faidx", "--fasta", str(ref_fixture), "--build-fai"]).stdout)

    cfg = json.dumps({"refMismatchPolicy": "reject", "chromMismatchPolicy": "reject"})
    rec_full = tmp / "norm_full.receipt.json"
    rec_idx = tmp / "norm_idx.receipt.json"
    out_full = run_cmd(
        [
            str(mw),
            "run",
            "moonwater.vcf-normalize",
            "--config",
            cfg,
            "--input-port",
            f"variants={vcf_fixture}",
            "--input-port",
            f"reference={ref_fixture}",
            "--receipt",
            str(rec_full),
        ]
    ).stdout
    out_idx = run_cmd(
        [
            str(mw),
            "run",
            "moonwater.vcf-normalize",
            "--config",
            cfg,
            "--input-port",
            f"variants={vcf_fixture}",
            "--input-port",
            f"reference={ref_fixture}",
            "--reference-fai",
            str(norm_fai),
            "--receipt",
            str(rec_idx),
        ]
    ).stdout
    assert out_idx == out_full, "vcf-normalize --reference-fai output differs from full reference"
    assert rec_idx.read_bytes() == rec_full.read_bytes(), "vcf-normalize --reference-fai receipt differs"

    # 3. Verify `--reference-fai` parity for `moonwater bed-nuc` (output + ADR-0008 receipt).
    bn_ref = REPO_ROOT / "crates" / "bed-nuc" / "fixtures" / "reference.fa"
    bn_bed = REPO_ROOT / "crates" / "bed-nuc" / "fixtures" / "intervals.bed"
    bn_fai = tmp / "bn_ref.fa.fai"
    bn_fai.write_bytes(run_cmd([str(mw), "faidx", "--fasta", str(bn_ref), "--build-fai"]).stdout)

    bn_rec_full = tmp / "bn_full.receipt.json"
    bn_rec_idx = tmp / "bn_idx.receipt.json"
    bn_full = run_cmd(
        [
            str(mw),
            "bed-nuc",
            "--intervals",
            str(bn_bed),
            "--reference",
            str(bn_ref),
            "--receipt",
            str(bn_rec_full),
        ]
    ).stdout
    bn_idx = run_cmd(
        [
            str(mw),
            "bed-nuc",
            "--intervals",
            str(bn_bed),
            "--reference",
            str(bn_ref),
            "--reference-fai",
            str(bn_fai),
            "--receipt",
            str(bn_rec_idx),
        ]
    ).stdout
    assert bn_idx == bn_full, "bed-nuc --reference-fai output differs from full reference"
    assert bn_rec_idx.read_bytes() == bn_rec_full.read_bytes(), "bed-nuc --reference-fai receipt differs"
    print("PASS .fai build/extract & --reference-fai parity (vcf-normalize + bed-nuc + ADR-0008 receipts)")


def verify_live_bam_and_tabix_slicing(mw: Path, tmp: Path) -> None:
    samtools = shutil.which("samtools")
    bgzip = shutil.which("bgzip")
    tabix = shutil.which("tabix")
    if not (samtools and bgzip and tabix):
        print("SKIP live samtools/tabix BAM & Tabix differential checks (tools not on PATH)")
        return

    # 1. Multi-BGZF-block coordinate-sorted BAM indexed with both .bai and .csi.
    sam_lines = [
        "@HD\tVN:1.6\tSO:coordinate",
        "@SQ\tSN:chr1\tLN:300000",
        "@SQ\tSN:chr2\tLN:300000",
    ]
    seq = "ACGTACGTAC" * 10
    qual = "I" * 100
    for i in range(600):
        pos = 100 + i * 250
        sam_lines.append(f"r1_{i}\t0\tchr1\t{pos}\t60\t100M\t*\t0\t0\t{seq}\t{qual}")
    # Include a long spliced alignment spanning 20 kb (tests ancestor bins!)
    sam_lines.append(f"r2_long\t0\tchr2\t1000\t60\t50M20000N50M\t*\t0\t0\t{seq}\t{qual}")
    for i in range(600):
        pos = 1000 + i * 250
        sam_lines.append(f"r2_{i}\t0\tchr2\t{pos}\t60\t100M\t*\t0\t0\t{seq}\t{qual}")
    # Unmapped placed read at chr2:50000
    sam_lines.append(f"r2_unmap\t4\tchr2\t50000\t0\t*\t*\t0\t0\t{seq}\t{qual}")

    sam_path = tmp / "slice_test.sam"
    bam_path = tmp / "slice_test.bam"
    sam_path.write_text("\n".join(sam_lines) + "\n", encoding="utf-8")
    run_cmd([samtools, "sort", "-o", str(bam_path), str(sam_path)])
    run_cmd([samtools, "index", str(bam_path)])  # .bai
    run_cmd([samtools, "index", "-c", str(bam_path)])  # .csi

    for idx_ext in (".bai", ".csi"):
        idx_path = Path(f"{bam_path}{idx_ext}")
        for region in (
            "chr1:5000-5500",
            "chr2:15000-15100",  # hits r2_long via 20000N splice + local reads!
            "chr2:50000-50000",  # single base hitting placed unmapped read!
            "chr2:250000-260000",  # empty region
            "chr1",  # full chromosome
        ):
            out_1t = tmp / f"sliced{idx_ext}_1t.bam"
            out_4t = tmp / f"sliced{idx_ext}_4t.bam"
            run_cmd(
                [
                    str(mw),
                    "slice",
                    "--input",
                    str(bam_path),
                    "--index",
                    str(idx_path),
                    "--region",
                    region,
                    "--threads",
                    "1",
                    "--output",
                    str(out_1t),
                ]
            )
            run_cmd(
                [
                    str(mw),
                    "slice",
                    "--input",
                    str(bam_path),
                    "--index",
                    str(idx_path),
                    "--region",
                    region,
                    "--threads",
                    "4",
                    "--output",
                    str(out_4t),
                ]
            )
            assert out_1t.read_bytes() == out_4t.read_bytes(), f"BAM slice 1T!=4T for {idx_ext} {region}"
            run_cmd([samtools, "quickcheck", str(out_1t)])
            mw_sam = run_cmd([samtools, "view", str(out_1t)]).stdout
            st_sam = run_cmd([samtools, "view", str(bam_path), region]).stdout
            assert mw_sam == st_sam, f"BAM slice mismatch vs samtools view for {idx_ext} {region}"
    print("PASS live samtools BAM slicing parity (.bai & .csi, 1T==4T, ancestor-bin spliced read, placed unmapped, empty, full-chrom)")

    # 2. BGZF VCF (.tbi & .csi) including symbolic SV INFO/END spanning interval.
    vcf_lines = [
        "##fileformat=VCFv4.2",
        "##INFO=<ID=END,Number=1,Type=Integer,Description=\"End position\">",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO",
    ]
    for i in range(400):
        vcf_lines.append(f"chr1\t{100 + i * 150}\tv1_{i}\tA\tG\t60\tPASS\t.")
    vcf_lines.append("chr2\t500\tsv1\tA\t<DEL>\t90\tPASS\tSVTYPE=DEL;END=25000")
    for i in range(400):
        vcf_lines.append(f"chr2\t{1000 + i * 150}\tv2_{i}\tACGT\tA\t60\tPASS\t.")
    vcf_path = tmp / "slice_test.vcf"
    vcf_gz = tmp / "slice_test.vcf.gz"
    vcf_path.write_text("\n".join(vcf_lines) + "\n", encoding="utf-8")
    vcf_gz.write_bytes(run_cmd([bgzip, "-c", str(vcf_path)]).stdout)
    run_cmd([tabix, "-p", "vcf", str(vcf_gz)])
    run_cmd([tabix, "-f", "-C", "-p", "vcf", str(vcf_gz)])

    for idx_ext in (".tbi", ".csi"):
        idx_path = Path(f"{vcf_gz}{idx_ext}")
        for region in ("chr1:10000-11000", "chr2:20000-20010", "chr2:100000-101000", "chr2"):
            mw_hdr = run_cmd(
                [str(mw), "slice", "-i", str(vcf_gz), "-x", str(idx_path), "-r", region]
            ).stdout
            st_hdr = run_cmd([tabix, "-h", str(vcf_gz), region]).stdout
            assert mw_hdr == st_hdr, f"VCF slice (+hdr) mismatch vs tabix -h for {idx_ext} {region}"

            mw_no = run_cmd(
                [str(mw), "slice", "-i", str(vcf_gz), "-x", str(idx_path), "-r", region, "--no-header"]
            ).stdout
            st_no = run_cmd([tabix, str(vcf_gz), region]).stdout
            assert mw_no == st_no, f"VCF slice (no-hdr) mismatch vs tabix for {idx_ext} {region}"

    # 3. BGZF BED (.tbi & .csi) verifying 0-based Tabix coordinate preset.
    bed_lines = [f"chr1\t{i * 100}\t{i * 100 + 50}\treg_{i}" for i in range(500)]
    bed_path = tmp / "slice_test.bed"
    bed_gz = tmp / "slice_test.bed.gz"
    bed_path.write_text("\n".join(bed_lines) + "\n", encoding="utf-8")
    bed_gz.write_bytes(run_cmd([bgzip, "-c", str(bed_path)]).stdout)
    run_cmd([tabix, "-p", "bed", str(bed_gz)])
    run_cmd([tabix, "-f", "-C", "-p", "bed", str(bed_gz)])
    for idx_ext in (".tbi", ".csi"):
        idx_path = Path(f"{bed_gz}{idx_ext}")
        mw_bed = run_cmd(
            [str(mw), "slice", "-i", str(bed_gz), "-x", str(idx_path), "-r", "chr1:10000-10500", "--no-header"]
        ).stdout
        st_bed = run_cmd([tabix, str(bed_gz), "chr1:10000-10500"]).stdout
        assert mw_bed == st_bed, f"BED slice mismatch vs tabix for {idx_ext}"

    print("PASS live tabix VCF & BED slicing parity (.tbi & .csi, INFO/END SV span, header/no-header)")


def verify_ts_rust_parity(mw: Path) -> None:
    node = shutil.which("node")
    dist_entry = REPO_ROOT / "packages" / "moonwater-wasm" / "dist" / "index.js"
    tsc = REPO_ROOT / "web" / "node_modules" / ".bin" / "tsc"
    if not dist_entry.is_file() and tsc.is_file():
        run_cmd([str(tsc), "-p", str(REPO_ROOT / "packages" / "moonwater-wasm" / "tsconfig.json")])
    if not node or not dist_entry.is_file():
        print("SKIP TS-vs-Rust indexing parity (node or compiled @moonwater/wasm dist not present)")
        return
    env = dict(os.environ)
    env["MOONWATER_BIN"] = str(mw)
    res = subprocess.run(
        [node, "--test", str(REPO_ROOT / "packages" / "moonwater-wasm" / "test" / "indexing-parity.test.mjs")],
        env=env,
        capture_output=True,
    )
    if res.returncode != 0:
        raise RuntimeError(
            "TS-vs-Rust indexing parity test failed:\n"
            + res.stdout.decode("utf-8", errors="replace")
            + res.stderr.decode("utf-8", errors="replace")
        )
    print("PASS Rust CLI vs @moonwater/wasm TypeScript indexing parity (valid + malformed FAI/BAI/TBI/CSI)")


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs:
        missing = []
        if shutil.which("samtools") is None:
            missing.append("samtools")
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
    mw = ensure_cli()
    with tempfile.TemporaryDirectory(prefix="mw-idx-verify-") as tmpdir:
        tmp = Path(tmpdir)
        verify_fai_and_indexed_tools(mw, tmp)
        verify_live_bam_and_tabix_slicing(mw, tmp)
    verify_ts_rust_parity(mw)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
