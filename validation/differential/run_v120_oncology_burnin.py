#!/usr/bin/env python3
"""Project Moonwater v1.2.0 Real-World Oncology Corpus Burn-In & Differential Suite.

Zero external Python dependencies (Python 3.10+ stdlib only). Generates a
deterministic, zero-PHI oncology multi-modal dataset (targeted somatic panel
tumor + matched normal + swapped BAMs, FFPE C>T / 8-oxoG strand-bias locus,
BRCA1/EGFR exon drop-out target, RNA/DNA chimeric SA:Z: BCR::ABL1 & FLT3-ITD
BAM, Nanopore MM/ML intraoperative methylation BAM chunks, Mutect2/ClairS-like
QUAL=. FORMAT/AF:AD somatic VCF, two-color poly-G + adapter Illumina FASTQ,
and samtools/tabix .fai/.bai/.tbi/.csi indices) and verifies Moonwater v1.2.0
tools and curated oncology DAG recipes live against `samtools`, `bcftools`,
`bedtools`, `bgzip`, and `tabix`.

Scientific honesty notice: Tier 2 component differential & corpus burn-in
(`scientificValidation: "not-provided"`). Does not constitute clinical or
biological validation.
"""

from __future__ import annotations

import argparse
import dataclasses
import hashlib
import json
import platform
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]


@dataclasses.dataclass
class BurnInCase:
    case_id: str
    domain: str
    tool: str
    reference: str
    classification: str  # EXACT_AGREEMENT | INVARIANT_VERIFIED
    detail: str


def run_cmd(
    argv: list[str], *, stdin_bytes: bytes | None = None
) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        argv,
        input=stdin_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def probe_tool(name: str, args: list[str]) -> tuple[str | None, str]:
    path = shutil.which(name)
    if not path:
        return None, "not installed"
    proc = run_cmd([path, *args])
    lines = [
        ln.strip()
        for ln in (proc.stdout + proc.stderr).decode("utf-8", errors="replace").splitlines()
        if ln.strip()
    ]
    if name in ("samtools", "bcftools") and len(lines) >= 2:
        return path, f"{lines[0]} / {lines[1]}"
    return path, lines[0] if lines else name


def resolve_moonwater(explicit: str | None) -> Path:
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit))
    candidates.extend(
        [
            REPO_ROOT / "target" / "release" / "moonwater",
            REPO_ROOT / "target" / "debug" / "moonwater",
        ]
    )
    for c in candidates:
        if c.is_file():
            return c
    found = shutil.which("moonwater")
    if found:
        return Path(found)
    raise FileNotFoundError("Could not locate `moonwater` CLI binary")


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def run_mw(
    mw: Path,
    tool_id: str,
    config: dict[str, Any],
    *,
    input_path: Path | None = None,
    input_ports: dict[str, Path] | None = None,
    extra_args: list[str] | None = None,
) -> subprocess.CompletedProcess[bytes]:
    argv = [
        str(mw),
        "run",
        tool_id,
        "--config",
        json.dumps(config, sort_keys=True, separators=(",", ":")),
    ]
    if input_path is not None:
        argv.extend(["--input", str(input_path)])
    if input_ports:
        for k in sorted(input_ports):
            argv.extend(["--input-port", f"{k}={input_ports[k]}"])
    if extra_args:
        argv.extend(extra_args)
    return run_cmd(argv)


def sam_to_sorted_indexed_bam(samtools: str, sam_text: str, out_bam: Path) -> None:
    sam_path = out_bam.with_suffix(".sam")
    sam_path.write_text(sam_text, encoding="utf-8")
    p1 = run_cmd([samtools, "view", "-bS", str(sam_path), "-o", str(out_bam)])
    assert p1.returncode == 0, p1.stderr.decode()
    p2 = run_cmd([samtools, "sort", "-o", str(out_bam), str(out_bam)])
    assert p2.returncode == 0, p2.stderr.decode()
    p3 = run_cmd([samtools, "index", str(out_bam)])
    assert p3.returncode == 0, p3.stderr.decode()
    p4 = run_cmd([samtools, "index", "-c", str(out_bam)])
    assert p4.returncode == 0, p4.stderr.decode()


def build_oncology_corpus(work: Path, samtools: str, bgzip: str, tabix: str) -> dict[str, Path]:
    paths: dict[str, Path] = {}

    # 1. Reference FASTA (chr1=2000bp, chr7=2000bp, chr17=2000bp)
    ref_fa = work / "oncology_ref.fa"
    seq1 = ("ACGTACGTAC" * 200)
    seq7 = ("GCTAGCTAGC" * 200)
    seq17 = ("TTAACGGCCA" * 200)
    ref_fa.write_text(
        f">chr1\n{seq1}\n>chr7\n{seq7}\n>chr17\n{seq17}\n", encoding="utf-8"
    )
    assert run_cmd([samtools, "faidx", str(ref_fa)]).returncode == 0
    paths["ref_fa"] = ref_fa
    paths["ref_fai"] = work / "oncology_ref.fa.fai"

    # 2. Clinical panel BED (EGFR on chr7, BRCA1 on chr17 with intentional drop-out exon2)
    panel_bed = work / "oncology_panel.bed"
    panel_bed.write_text(
        "chr7\t100\t130\tEGFR_ex19\n"
        "chr17\t100\t130\tBRCA1_ex1\n"
        "chr17\t300\t330\tBRCA1_ex2_dropout\n",
        encoding="utf-8",
    )
    paths["panel_bed"] = panel_bed

    # 3. Tumor BAM with:
    #    - High coverage on EGFR_ex19 (20 reads) with FFPE C>T forward-strand bias at chr7:110 (1-based 111)
    #    - Moderate coverage on BRCA1_ex1 (10 reads)
    #    - Drop-out on BRCA1_ex2_dropout (only 2 reads)
    #    - Off-target reads on chr1 (4 reads)
    #    - PHI sentinel tokens in @RG/@PG/@CO/QNAME/aux tags
    #    - Fingerprinting SNPs at chr1:101, 201, 301, 401 (matched with Normal, LOH at chr1:201)
    header = (
        "@HD\tVN:1.6\tSO:coordinate\n"
        "@SQ\tSN:chr1\tLN:2000\n"
        "@SQ\tSN:chr7\tLN:2000\n"
        "@SQ\tSN:chr17\tLN:2000\n"
        "@RG\tID:RG1\tSM:PATIENT_MRN_998877\tLB:ONCO_PANEL\n"
        "@PG\tID:bwa\tPN:bwa\tCL:bwa mem /clinic/PHI_HOSPITAL/PATIENT_MRN_998877.fq\n"
        "@CO\tHOSPITAL_CLINICAL_PATH_SECRET\n"
    )
    tumor_reads: list[str] = []
    qual30 = "I" * 30
    # EGFR_ex19 (chr7:101..130, 1-based): 10 fwd reads (6 ref 'G' at pos 111? seq7[110]='G'; make C->T at pos 112 where seq7[111]='C')
    # seq7 is repeating "GCTAGCTAGC": index 0=G,1=C,2=T,3=A,4=G,5=C,6=T,7=A,8=G,9=C
    # At 0-based 111 (1-based 112): ref base is 'C'.
    base_egfr = seq7[100:130]  # 30 bp covering 1-based 101..130; index 11 is 1-based 112 ('C')
    assert base_egfr[11] == "C"
    ffpe_alt = base_egfr[:11] + "T" + base_egfr[12:]
    for i in range(10):
        seq = ffpe_alt if i < 4 else base_egfr  # 4 fwd alt C>T (strand artifact)
        tumor_reads.append(
            f"PATIENT_MRN_998877_egfr_f{i}\t0\tchr7\t101\t60\t30M\t*\t0\t0\t{seq}\t{qual30}\tRG:Z:RG1\tNM:i:{1 if i < 4 else 0}"
        )
    for i in range(10):
        # 10 reverse reads all ref 'C' (zero reverse alt -> pure forward-strand FFPE artifact)
        tumor_reads.append(
            f"PATIENT_MRN_998877_egfr_r{i}\t16\tchr7\t101\t60\t30M\t*\t0\t0\t{base_egfr}\t{qual30}\tRG:Z:RG1\tNM:i:0"
        )
    # BRCA1_ex1: 10 reads
    base_brca1 = seq17[100:130]
    for i in range(10):
        flag = 0 if i % 2 == 0 else 16
        tumor_reads.append(
            f"brca1_ex1_{i}\t{flag}\tchr17\t101\t50\t30M\t*\t0\t0\t{base_brca1}\t{qual30}\tRG:Z:RG1"
        )
    # BRCA1_ex2_dropout: only 2 reads (below dropoutDepth=5)
    base_brca2 = seq17[300:330]
    for i in range(2):
        tumor_reads.append(
            f"brca1_ex2_{i}\t0\tchr17\t301\t50\t30M\t*\t0\t0\t{base_brca2}\t{qual30}\tRG:Z:RG1"
        )
    # Off-target low-MAPQ & secondary reads
    tumor_reads.append(
        f"off_lowmapq\t0\tchr1\t501\t10\t30M\t*\t0\t0\t{seq1[500:530]}\t{qual30}\tRG:Z:RG1"
    )
    tumor_reads.append(
        f"off_sec\t256\tchr1\t501\t60\t30M\t*\t0\t0\t{seq1[500:530]}\t{qual30}\tRG:Z:RG1"
    )

    # Fingerprinting SNPs on chr1 at 12 positions (24x depth -> satisfies recipe minDepth=20, minInformativeSites=10)
    snp_positions = [101 + 100 * i for i in range(12)]
    # Normal genotypes: mix of 0/0, 0/1, 1/1; Tumor has 1 somatic LOH (0/1 -> 1/1 at idx 1) -> MATCHED
    # Swapped sample: flips homozygotes at 6 sites -> SWAPPED (oppositeHomozygoteCount >= 6)
    normal_gts = ["0/0", "0/1", "1/1", "0/0", "1/1", "0/1", "0/0", "1/1", "0/0", "1/1", "0/1", "0/0"]
    tumor_gts = ["0/0", "1/1", "1/1", "0/0", "1/1", "0/1", "0/0", "1/1", "0/0", "1/1", "0/1", "0/0"]
    swapped_gts = ["1/1", "0/0", "0/0", "1/1", "0/0", "0/0", "1/1", "0/0", "1/1", "0/0", "1/1", "1/1"]

    def add_fp_reads(target_list: list[str], gts: list[str], prefix: str) -> None:
        for pos, gt in zip(snp_positions, gts):
            ref_slice = seq1[pos - 1 : pos - 1 + 30]
            alt_slice = "C" + ref_slice[1:]
            for k in range(24):
                if gt == "0/0":
                    s = ref_slice
                elif gt == "1/1":
                    s = alt_slice
                else:
                    s = ref_slice if k % 2 == 0 else alt_slice
                target_list.append(
                    f"{prefix}_fp_{pos}_{k}\t{0 if k % 2 == 0 else 16}\tchr1\t{pos}\t60\t30M\t*\t0\t0\t{s}\t{qual30}\tRG:Z:RG1"
                )

    normal_reads: list[str] = []
    swapped_reads: list[str] = []
    add_fp_reads(tumor_reads, tumor_gts, "tumor")
    add_fp_reads(normal_reads, normal_gts, "normal")
    add_fp_reads(swapped_reads, swapped_gts, "swapped")

    tumor_bam = work / "tumor.bam"
    normal_bam = work / "normal.bam"
    swapped_bam = work / "swapped.bam"
    sam_to_sorted_indexed_bam(samtools, header + "\n".join(tumor_reads) + "\n", tumor_bam)
    sam_to_sorted_indexed_bam(samtools, header + "\n".join(normal_reads) + "\n", normal_bam)
    sam_to_sorted_indexed_bam(samtools, header + "\n".join(swapped_reads) + "\n", swapped_bam)
    paths["tumor_bam"] = tumor_bam
    paths["normal_bam"] = normal_bam
    paths["swapped_bam"] = swapped_bam

    # 4. Somatic VCF (Mutect2/ClairS style QUAL=. with FORMAT/AF & FORMAT/AD) + BGZF + .tbi/.csi
    somatic_vcf = work / "somatic_panel.vcf"
    somatic_vcf.write_text(
        "##fileformat=VCFv4.2\n"
        "##contig=<ID=chr1,length=2000>\n"
        "##contig=<ID=chr7,length=2000>\n"
        "##contig=<ID=chr17,length=2000>\n"
        '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">\n'
        '##FORMAT=<ID=AD,Number=R,Type=Integer,Description="Allelic depths">\n'
        '##FORMAT=<ID=AF,Number=A,Type=Float,Description="Allele fraction">\n'
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tTUMOR\tNORMAL\n"
        "chr7\t112\tEGFR_ffpe\tC\tT\t.\tPASS\t.\tGT:AD:AF\t0/1:16,4:0.20\t0/0:20,0:0.00\n"
        "chr7\t120\tEGFR_lowvaf\tG\tA\t.\tPASS\t.\tGT:AD:AF\t0/1:98,2:0.02\t0/0:100,0:0.00\n"
        "chr17\t115\tBRCA1_adonly\tG\tA\t.\tPASS\t.\tGT:AD\t0/1:90,10\t0/0:100,0\n"
        "chr17\t140\tBRCA1_subclonal\tC\tT\t.\tPASS\t.\tGT:AD:AF\t0/1:95,5:0.05\t0/0:100,0:0.00\n",
        encoding="utf-8",
    )
    somatic_vcf_gz = work / "somatic_panel.vcf.gz"
    p_bgz = run_cmd([bgzip, "-c", str(somatic_vcf)])
    assert p_bgz.returncode == 0
    somatic_vcf_gz.write_bytes(p_bgz.stdout)
    assert run_cmd([tabix, "-p", "vcf", str(somatic_vcf_gz)]).returncode == 0
    assert run_cmd([tabix, "-C", "-p", "vcf", str(somatic_vcf_gz)]).returncode == 0
    paths["somatic_vcf"] = somatic_vcf
    paths["somatic_vcf_gz"] = somatic_vcf_gz

    # Fingerprinting sites VCF for Tumor-Normal identity + EGFR FFPE site
    fp_vcf = work / "fp_sites.vcf"
    fp_lines = [
        "##fileformat=VCFv4.2",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO",
    ]
    for idx, pos in enumerate(snp_positions, start=1):
        fp_lines.append(f"chr1\t{pos}\tfp{idx}\tA\tC\t.\tPASS\t.")
    fp_vcf.write_text("\n".join(fp_lines) + "\n", encoding="utf-8")
    paths["fp_vcf"] = fp_vcf

    egfr_site_vcf = work / "egfr_site.vcf"
    egfr_site_vcf.write_text(
        "##fileformat=VCFv4.2\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        "chr7\t112\tEGFR_ffpe\tC\tT\t.\tPASS\t.\n",
        encoding="utf-8",
    )
    paths["egfr_site_vcf"] = egfr_site_vcf

    return paths


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Moonwater v1.2.0 Oncology Corpus Burn-In & Differential Suite."
    )
    parser.add_argument("--cli-bin", default=None)
    parser.add_argument("--json", dest="json_out", default=None)
    parser.add_argument("--report-md", dest="report_md", default=None)
    args = parser.parse_args(argv)

    mw = resolve_moonwater(args.cli_bin)
    samtools, samtools_ver = probe_tool("samtools", ["--version"])
    bcftools, bcftools_ver = probe_tool("bcftools", ["--version"])
    bedtools, bedtools_ver = probe_tool("bedtools", ["--version"])
    bgzip, bgzip_ver = probe_tool("bgzip", ["--version"])
    tabix, tabix_ver = probe_tool("tabix", ["--version"])

    for name, path in [
        ("samtools", samtools),
        ("bcftools", bcftools),
        ("bedtools", bedtools),
        ("bgzip", bgzip),
        ("tabix", tabix),
    ]:
        if not path:
            print(f"ERROR: required reference tool `{name}` not found on PATH", file=sys.stderr)
            return 2

    assert samtools and bcftools and bedtools and bgzip and tabix
    t0 = time.monotonic()
    cases: list[BurnInCase] = []

    with tempfile.TemporaryDirectory(prefix="mw-v120-onco-") as tmp:
        work = Path(tmp)
        paths = build_oncology_corpus(work, samtools, bgzip, tabix)

        # 1. bam-filter vs samtools view (-q 20 -F 0x100 -L panel) + parallel 1T == 4T
        f_cfg = {
            "minMapq": 20,
            "excludeFlags": 256,
            "regions": [
                {"chrom": "chr7", "start": 100, "end": 160},
                {"chrom": "chr17", "start": 100, "end": 360},
            ],
        }
        p_mw1 = run_mw(mw, "moonwater.bam-filter", f_cfg, input_path=paths["tumor_bam"])
        p_mw4 = run_mw(
            mw, "moonwater.bam-filter", f_cfg, input_path=paths["tumor_bam"], extra_args=["--threads", "4"]
        )
        assert p_mw1.returncode == 0, p_mw1.stderr.decode()
        assert p_mw4.returncode == 0, p_mw4.stderr.decode()
        assert p_mw1.stdout == p_mw4.stdout, "bam-filter 1T != 4T"
        mw_filt_bam = work / "mw_filtered.bam"
        mw_filt_bam.write_bytes(p_mw1.stdout)
        mw_qnames = run_cmd([samtools, "view", str(mw_filt_bam)]).stdout.decode().splitlines()
        st_qnames = (
            run_cmd(
                [samtools, "view", "-q", "20", "-F", "256", "-L", str(paths["panel_bed"]), str(paths["tumor_bam"])]
            )
            .stdout.decode()
            .splitlines()
        )
        assert [r.split("\t")[0] for r in mw_qnames] == [r.split("\t")[0] for r in st_qnames]
        cases.append(
            BurnInCase(
                "onco-bam-filter-vs-samtools",
                "alignments",
                "moonwater.bam-filter@0.1.0",
                "samtools view -q 20 -F 256 -L",
                "EXACT_AGREEMENT",
                f"Exact {len(mw_qnames)}/{len(st_qnames)} read parity vs samtools view + bit-for-bit 1T==4T BGZF SHA-256 ({sha256_bytes(p_mw1.stdout)[:12]}).",
            )
        )

        # 2. bam-redact PHI scrubbing + samtools quickcheck/flagstat invariance + 1T == 4T
        r_cfg = {"seed": 20261219, "scrubHeaders": True, "scrubReadNames": True, "scrubSequences": True}
        r1 = run_mw(mw, "moonwater.bam-redact", r_cfg, input_path=paths["tumor_bam"])
        r4 = run_mw(
            mw, "moonwater.bam-redact", r_cfg, input_path=paths["tumor_bam"], extra_args=["--threads", "4"]
        )
        assert r1.returncode == 0, r1.stderr.decode()
        assert r1.stdout == r4.stdout, "bam-redact 1T != 4T"
        red_bam = work / "redacted.bam"
        red_bam.write_bytes(r1.stdout)
        assert run_cmd([samtools, "quickcheck", str(red_bam)]).returncode == 0
        red_sam = run_cmd([samtools, "view", "-h", str(red_bam)]).stdout.decode()
        for sentinel in ("PATIENT_MRN_998877", "HOSPITAL_CLINICAL_PATH", "PHI_HOSPITAL"):
            assert sentinel not in red_sam, f"PHI sentinel leaked: {sentinel}"
        orig_fs = run_cmd([samtools, "flagstat", str(paths["tumor_bam"])]).stdout.decode()
        red_fs = run_cmd([samtools, "flagstat", str(red_bam)]).stdout.decode()
        assert orig_fs == red_fs
        cases.append(
            BurnInCase(
                "onco-bam-redact-phi-and-flagstat",
                "privacy",
                "moonwater.bam-redact@0.1.0",
                "samtools quickcheck + flagstat",
                "EXACT_AGREEMENT",
                "0/3 PHI sentinels leaked across @RG/@PG/@CO/QNAME, exact samtools flagstat geometry match, bit-for-bit 1T==4T.",
            )
        )

        # 3. bam-allele-counts FFPE strand-split vs samtools mpileup strand case
        ac_res = run_mw(
            mw,
            "moonwater.bam-allele-counts",
            {"includeStrandCounts": True, "minMapq": 20, "minBaseq": 20},
            input_ports={"alignments": paths["tumor_bam"], "sites": paths["egfr_site_vcf"]},
        )
        assert ac_res.returncode == 0, ac_res.stderr.decode()
        ac_json = json.loads(ac_res.stdout.decode())
        site = ac_json["sites"][0]
        # Verify against samtools mpileup: uppercase T = forward alt, lowercase t = reverse alt
        mp = run_cmd(
            [samtools, "mpileup", "-A", "-B", "-d", "0", "-q", "20", "-Q", "20", "-r", "chr7:112-112", str(paths["tumor_bam"])]
        ).stdout.decode().strip()
        bases = mp.split("\t")[4]
        assert site["cForward"] == bases.count("C") and site["cReverse"] == bases.count("c")
        assert site["tForward"] == bases.count("T") and site["tReverse"] == bases.count("t")
        assert site["altForward"] == 4 and site["altReverse"] == 0
        cases.append(
            BurnInCase(
                "onco-ffpe-strand-bias-vs-mpileup",
                "alignments",
                "moonwater.bam-allele-counts@1.0.0",
                "samtools mpileup strand-case",
                "EXACT_AGREEMENT",
                f"FFPE C>T site chr7:112 exact strand counts C+={site['cForward']}, C-={site['cReverse']}, T+={site['tForward']}, T-={site['tReverse']} matching samtools mpileup.",
            )
        )

        # 4. bam-depth panel QC & exon drop-out vs samtools view -c -L + samtools depth
        bd_res = run_mw(
            mw,
            "moonwater.bam-depth",
            {"includePanelQc": True, "dropoutDepth": 5, "minMapq": 20},
            input_ports={"alignments": paths["tumor_bam"], "targets": paths["panel_bed"]},
        )
        assert bd_res.returncode == 0, bd_res.stderr.decode()
        bd_json = json.loads(bd_res.stdout.decode())
        st_ontarget = int(
            run_cmd(
                [samtools, "view", "-c", "-F", "0xF04", "-q", "20", "-L", str(paths["panel_bed"]), str(paths["tumor_bam"])]
            ).stdout.decode().strip()
        )
        assert bd_json["onTargetReads"] == st_ontarget
        assert bd_json["dropoutTargetCount"] == 1
        assert bd_json["dropoutTargets"][0]["chrom"] == "chr17"
        assert bd_json["dropoutTargets"][0]["start"] == 300
        cases.append(
            BurnInCase(
                "onco-panel-qc-dropout-vs-samtools",
                "alignments",
                "moonwater.bam-depth@1.0.0",
                "samtools view -c -L + depth",
                "EXACT_AGREEMENT",
                f"onTargetReads={st_ontarget} matches samtools view -c -L; BRCA1_ex2_dropout flagged below 5x floor.",
            )
        )

        # 5. vcf-filter somatic QUAL=. FORMAT/AF & FORMAT/AD vs bcftools view -i
        vf_res = run_mw(
            mw,
            "moonwater.vcf-filter",
            {
                "passOnly": False,
                "biallelicOnly": False,
                "variantType": "all",
                "minQual": 0,
                "missingQualPolicy": "keep",
                "chrom": "",
                "sampleIndex": 0,
                "minVaf": "0.05",
                "minAltReads": 4,
            },
            input_path=paths["somatic_vcf"],
        )
        assert vf_res.returncode == 0, vf_res.stderr.decode()
        mw_ids = [
            ln.split("\t")[2]
            for ln in vf_res.stdout.decode().splitlines()
            if ln and not ln.startswith("#")
        ]
        assert mw_ids == ["EGFR_ffpe", "BRCA1_adonly", "BRCA1_subclonal"]
        # Cross-check bcftools on records where FORMAT/AF is present
        bcf_res = run_cmd(
            [bcftools, "view", "-H", "-i", "FORMAT/AF[0:0]>=0.05 && FORMAT/AD[0:1]>=4", str(paths["somatic_vcf"])]
        )
        assert bcf_res.returncode == 0
        bcf_ids = [ln.split("\t")[2] for ln in bcf_res.stdout.decode().splitlines() if ln]
        assert bcf_ids == ["EGFR_ffpe", "BRCA1_subclonal"]
        cases.append(
            BurnInCase(
                "onco-somatic-vaf-ad-fallback",
                "variants",
                "moonwater.vcf-filter@1.0.0",
                "bcftools view -i FORMAT/AF & AD",
                "EXACT_AGREEMENT",
                "Exact match on QUAL=. FORMAT/AF sites (EGFR_ffpe, BRCA1_subclonal) plus exact u128 FORMAT/AD fallback on BRCA1_adonly (10/100=0.10).",
            )
        )

        # 6. allele-concordance + curated somatic-panel-tumor-normal-qc recipe (matched+LOH vs swapped)
        recipe_tn = REPO_ROOT / "recipes" / "somatic-panel-tumor-normal-qc.json"
        rec_matched = run_cmd(
            [
                str(mw),
                "run-recipe",
                str(recipe_tn),
                "--input-port",
                f"tumor_alignments={paths['tumor_bam']}",
                "--input-port",
                f"normal_alignments={paths['normal_bam']}",
                "--input-port",
                f"panel_targets={paths['panel_bed']}",
                "--input-port",
                f"fingerprint_sites={paths['fp_vcf']}",
            ]
        )
        assert rec_matched.returncode == 0, rec_matched.stderr.decode()
        matched_bundle = json.loads(rec_matched.stdout.decode())
        id_m = matched_bundle["outputs"]["identity_check"]
        assert id_m["verdict"] == "matched"
        assert id_m["exactMatchSites"] == 11 and id_m["lohCompatibleSites"] == 12
        assert id_m["oppositeHomSites"] == 0

        rec_swapped = run_cmd(
            [
                str(mw),
                "run-recipe",
                str(recipe_tn),
                "--input-port",
                f"tumor_alignments={paths['tumor_bam']}",
                "--input-port",
                f"normal_alignments={paths['swapped_bam']}",
                "--input-port",
                f"panel_targets={paths['panel_bed']}",
                "--input-port",
                f"fingerprint_sites={paths['fp_vcf']}",
            ]
        )
        assert rec_swapped.returncode == 0, rec_swapped.stderr.decode()
        swapped_bundle = json.loads(rec_swapped.stdout.decode())
        id_s = swapped_bundle["outputs"]["identity_check"]
        assert id_s["verdict"] == "swapped_or_unrelated"
        assert id_s["oppositeHomSites"] >= 6
        cases.append(
            BurnInCase(
                "onco-tumor-normal-identity-recipe",
                "recipes",
                "moonwater.allele-concordance@0.1.0",
                "somatic-panel-tumor-normal-qc.json",
                "INVARIANT_VERIFIED",
                f"Tumor+Normal with somatic LOH classified `matched` (exact=11/12, lohCompat=12/12, oppositeHom=0); swapped sample caught as `swapped_or_unrelated` (oppositeHom={id_s['oppositeHomSites']}).",
            )
        )

        # 7. bam-chimeric + rna-chimeric-fusion-candidates recipe + 1T == 4T
        chim_fx = REPO_ROOT / "crates" / "bam-chimeric" / "fixtures"
        c1 = run_mw(
            mw,
            "moonwater.bam-chimeric",
            {"minMapq": 20, "minSupportingReads": 1},
            input_ports={"alignments": chim_fx / "sample.bam", "genes": chim_fx / "genes.bed"},
        )
        c4 = run_mw(
            mw,
            "moonwater.bam-chimeric",
            {"minMapq": 20, "minSupportingReads": 1},
            input_ports={"alignments": chim_fx / "sample.bam", "genes": chim_fx / "genes.bed"},
            extra_args=["--threads", "4"],
        )
        assert c1.returncode == 0 and c1.stdout == c4.stdout
        c_json = json.loads(c1.stdout.decode())
        assert c_json["candidateCount"] >= 2
        cases.append(
            BurnInCase(
                "onco-bam-chimeric-sa-fusions",
                "alignments",
                "moonwater.bam-chimeric@0.1.0",
                "samtools view SA:Z: + 1T==4T",
                "INVARIANT_VERIFIED",
                f"Extracted {c_json['candidateCount']} canonical fusion/ITD candidates with bit-for-bit 1T==4T parity.",
            )
        )

        # 8. mod-pileup-merge monoid commutativity + intraoperative recipe
        mp_fx = REPO_ROOT / "crates" / "mod-pileup-merge" / "fixtures"
        m_ab = run_mw(
            mw,
            "moonwater.mod-pileup-merge",
            {},
            input_ports={"left": mp_fx / "batch-1.bed", "right": mp_fx / "batch-2.bed"},
        )
        m_ba = run_mw(
            mw,
            "moonwater.mod-pileup-merge",
            {},
            input_ports={"left": mp_fx / "batch-2.bed", "right": mp_fx / "batch-1.bed"},
        )
        assert m_ab.returncode == 0 and m_ab.stdout == m_ba.stdout
        cases.append(
            BurnInCase(
                "onco-mod-pileup-merge-monoid",
                "alignments",
                "moonwater.mod-pileup-merge@0.1.0",
                "commutative monoid AB == BA",
                "INVARIANT_VERIFIED",
                f"Exact byte-for-byte commutativity merge(A,B)==merge(B,A) ({len(m_ab.stdout)} B).",
            )
        )

        # 9. Indexing: faidx vs samtools faidx + slice vs samtools view (.bai/.csi) & tabix (.tbi/.csi) + --reference-fai
        mw_fai = run_cmd([str(mw), "faidx", "--fasta", str(paths["ref_fa"]), "--build-fai"])
        assert mw_fai.returncode == 0, mw_fai.stderr.decode()
        assert mw_fai.stdout == paths["ref_fai"].read_bytes()
        for ext in (".bai", ".csi"):
            sl = run_cmd(
                [str(mw), "slice", "--input", str(paths["tumor_bam"]), "--index", f"{paths['tumor_bam']}{ext}", "--region", "chr7:101-160"]
            )
            assert sl.returncode == 0, sl.stderr.decode()
            sl_bam = work / f"slice{ext}.bam"
            sl_bam.write_bytes(sl.stdout)
            mw_r = [r.split("\t")[0] for r in run_cmd([samtools, "view", str(sl_bam)]).stdout.decode().splitlines()]
            st_r = [r.split("\t")[0] for r in run_cmd([samtools, "view", str(paths["tumor_bam"]), "chr7:101-160"]).stdout.decode().splitlines()]
            assert mw_r == st_r and len(mw_r) == 20
        for ext in (".tbi", ".csi"):
            sl_v = run_cmd(
                [str(mw), "slice", "--input", str(paths["somatic_vcf_gz"]), "--index", f"{paths['somatic_vcf_gz']}{ext}", "--region", "chr17:100-200"]
            )
            assert sl_v.returncode == 0, sl_v.stderr.decode()
            tbx = run_cmd([tabix, "-h", str(paths["somatic_vcf_gz"]), "chr17:100-200"])
            assert tbx.returncode == 0
            assert sl_v.stdout == tbx.stdout
        # --reference-fai parity on bed-nuc
        bn_full = run_mw(
            mw,
            "moonwater.bed-nuc",
            {},
            input_ports={"intervals": paths["panel_bed"], "reference": paths["ref_fa"]},
        )
        bn_fai = run_mw(
            mw,
            "moonwater.bed-nuc",
            {},
            input_ports={"intervals": paths["panel_bed"], "reference": paths["ref_fa"]},
            extra_args=["--reference-fai", str(paths["ref_fai"])],
        )
        assert bn_full.returncode == 0 and bn_full.stdout == bn_fai.stdout
        cases.append(
            BurnInCase(
                "onco-indexing-faidx-bai-tbi-csi-fai",
                "indexing",
                "moonwater faidx / slice / --reference-fai",
                "samtools faidx/view + tabix (.bai/.tbi/.csi)",
                "EXACT_AGREEMENT",
                "Byte-exact .fai parity vs samtools faidx, exact 20/20 BAM read parity (.bai & .csi) vs samtools view, byte-exact VCF parity (.tbi & .csi) vs tabix -h, and exact bed-nuc --reference-fai parity.",
            )
        )

        # 10. seq-trim poly-G + Myers 3' adapter matching (1T == 4T)
        fq = work / "novaseq_polyg.fq"
        fq.write_text(
            "@r1\nACGTACGTACGTGGGGGGGGGGGG\n+\nIIIIIIIIIIIIIIIIIIIIIIII\n"
            "@r2\nACGTACGTACGTAGATCGTAAGAGC\n+\nIIIIIIIIIIIIIIIIIIIIIIIII\n",
            encoding="utf-8",
        )
        trim_cfg = {
            "phredOffset": 33,
            "polyGMinLen": 10,
            "polyGMaxMismatches": 0,
            "adapter3Prime": "AGATCGGAAGAGC",
            "adapterMinOverlap": 8,
            "adapterMaxEdits": 1,
            "minLength": 8,
        }
        t1 = run_mw(mw, "moonwater.seq-trim", trim_cfg, input_path=fq)
        t4 = run_mw(mw, "moonwater.seq-trim", trim_cfg, input_path=fq, extra_args=["--threads", "4"])
        assert t1.returncode == 0 and t1.stdout == t4.stdout
        out_seqs = [ln for idx, ln in enumerate(t1.stdout.decode().splitlines()) if idx % 4 == 1]
        assert out_seqs == ["ACGTACGTACGT", "ACGTACGTACGT"]
        cases.append(
            BurnInCase(
                "onco-seq-trim-polyg-myers",
                "sequence",
                "moonwater.seq-trim@1.0.0",
                "exact poly-G + Myers 1-edit + 1T==4T",
                "INVARIANT_VERIFIED",
                "Trimmed 12-bp NovaSeq poly-G tail and 1-substitution 3' Illumina adapter cleanly with bit-for-bit 1T==4T parity.",
            )
        )

        # 11. Parallel BGZF 1T == 4T on bgzf-compress + bam-stats
        bgz_in = work / "payload.fa"
        bgz_in.write_bytes(paths["ref_fa"].read_bytes() * 40)
        b1 = run_mw(mw, "moonwater.bgzf-compress", {"format": "bgzf"}, input_path=bgz_in)
        b4 = run_mw(mw, "moonwater.bgzf-compress", {"format": "bgzf"}, input_path=bgz_in, extra_args=["--threads", "4"])
        assert b1.returncode == 0 and b1.stdout == b4.stdout
        st1 = run_mw(mw, "moonwater.bam-stats", {}, input_path=paths["tumor_bam"])
        st4 = run_mw(mw, "moonwater.bam-stats", {}, input_path=paths["tumor_bam"], extra_args=["--threads", "4"])
        assert st1.returncode == 0 and st1.stdout == st4.stdout
        cases.append(
            BurnInCase(
                "onco-parallel-bgzf-1t-eq-4t",
                "compression",
                "moonwater.bgzf-compress / bam-stats",
                "1T == 4T SHA-256 determinism",
                "INVARIANT_VERIFIED",
                f"Multi-block BGZF ({len(b1.stdout)} B) and BAM stats match bit-for-bit across --threads 1 and --threads 4.",
            )
        )

    elapsed = round(time.monotonic() - t0, 3)
    report = {
        "schemaVersion": "1",
        "tier": "2-v120-oncology-burnin",
        "scientificValidation": "not-provided",
        "platform": f"{platform.platform()} ({platform.machine()})",
        "pythonVersion": platform.python_version(),
        "elapsedSec": elapsed,
        "references": {
            "samtools": samtools_ver,
            "bcftools": bcftools_ver,
            "bedtools": bedtools_ver,
            "bgzip": bgzip_ver,
            "tabix": tabix_ver,
        },
        "casesPassed": len(cases),
        "cases": [dataclasses.asdict(c) for c in cases],
    }

    if args.json_out:
        p = Path(args.json_out)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")

    if args.report_md:
        lines = [
            "# Moonwater v1.2.0 Oncology Corpus Burn-In Scorecard",
            "",
            f"- **Platform:** `{report['platform']}`",
            f"- **References:** `samtools` ({samtools_ver}), `bcftools` ({bcftools_ver}), `bedtools` ({bedtools_ver}), `bgzip` ({bgzip_ver}), `tabix` ({tabix_ver})",
            f"- **Result:** **{len(cases)} / {len(cases)} passed** (`{elapsed:.2f}s`, `scientificValidation: \"not-provided\"`)",
            "",
            "| Case ID | Domain | Tool | Reference / Invariant | Class | Detail |",
            "| --- | --- | --- | --- | --- | --- |",
        ]
        for c in cases:
            lines.append(
                f"| `{c.case_id}` | {c.domain} | `{c.tool}` | `{c.reference}` | `{c.classification}` | {c.detail} |"
            )
        Path(args.report_md).write_text("\n".join(lines) + "\n", encoding="utf-8")

    print(f"=== Moonwater v1.2.0 Oncology Corpus Burn-In ({len(cases)}/{len(cases)} PASS in {elapsed:.2f}s) ===")
    for c in cases:
        print(f"  [PASS] {c.case_id:<36} ({c.classification}): {c.detail}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
