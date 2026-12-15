#!/usr/bin/env python3
"""Project Moonwater — End-to-End Real-World Genomics Proof Point Runner.

License: MIT OR Apache-2.0
Scientific status: Research & Component Conformance Demonstration ONLY
(`scientificValidation: "not-provided"`, Constitution Article 2). Zero clinical
model weights and zero patient/PHI data are shipped or claimed validated.

Executes TWO side-by-side end-to-end genomics proof points using zero external
Python dependencies (Python 3.10+ stdlib + native `moonwater` CLI + standard
`/usr/bin/{bedtools,samtools,bcftools,bgzip}`):

  Proof Point A — Clinical Panel BAM + VCF QC (`recipes/clinical-panel-bam-vcf-qc.json`):
    Compares a multi-tool Unix stack (`sort` + `bedtools merge` + `samtools depth`
    + `bcftools norm` + `bcftools view` + `bcftools stats`) against Moonwater's
    single-command 6-step multi-port DAG recipe + offline ADR-0008 receipt
    verification + silent UCSC-vs-Ensembl contig-mismatch and exon-boundary
    deletion trap checks. Optionally accepts `--giab-dir <dir>` to run against
    real downloaded NIST GIAB HG002 GRCh38 CMRG v1.00 VCF + BED files.

  Proof Point B — Zero-Upload Nanopore Methylation -> Frozen-Model MLP Inference
    (`recipes/nanopore-methylation-to-mlp-infer.json`, specialized to 1,024 CpG
    probes across `chr1`..`chr22` and a real F32 `1024 -> 64 -> 4` LayerNorm+GELU
    +Softmax `safetensors` MLP):
    Compares an independent Python + `samtools view` reference pipeline against
    Moonwater's 5-step multi-port DAG recipe + offline ADR-0008 receipt
    verification, asserting 100% identical class prediction and max probability
    delta <= 1e-6.
"""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import math
import os
import random
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from decimal import Decimal, ROUND_HALF_EVEN
from fractions import Fraction
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
RECIPES_DIR = REPO_ROOT / "recipes"

QUANT_6 = Decimal("0.000001")
SQRT_2_OVER_PI = math.sqrt(2.0 / math.pi)
INV_SQRT_2 = 1.0 / math.sqrt(2.0)

COMP = {
    "A": "T",
    "C": "G",
    "G": "C",
    "T": "A",
    "U": "A",
    "N": "N",
    "a": "t",
    "c": "g",
    "g": "c",
    "t": "a",
    "u": "a",
    "n": "n",
}

GRCH38_AUTOSOMES: list[tuple[str, int]] = [
    ("chr1", 248_956_422),
    ("chr2", 242_193_529),
    ("chr3", 198_295_559),
    ("chr4", 190_214_555),
    ("chr5", 181_538_259),
    ("chr6", 170_805_979),
    ("chr7", 159_345_973),
    ("chr8", 145_138_636),
    ("chr9", 138_394_717),
    ("chr10", 133_797_422),
    ("chr11", 135_086_622),
    ("chr12", 133_275_309),
    ("chr13", 114_364_328),
    ("chr14", 107_043_718),
    ("chr15", 101_991_189),
    ("chr16", 90_338_345),
    ("chr17", 83_257_441),
    ("chr18", 80_373_285),
    ("chr19", 58_617_616),
    ("chr20", 64_444_167),
    ("chr21", 46_709_983),
    ("chr22", 50_818_468),
]


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(1 << 20)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def format_ratio_6(num: int, den: int) -> str:
    if den == 0:
        return "0.000000"
    frac = Fraction(num, den)
    scaled = frac.numerator * 1_000_000
    q, r = divmod(scaled, frac.denominator)
    if 2 * r > frac.denominator or (2 * r == frac.denominator and q % 2 == 1):
        q += 1
    whole, micro = divmod(q, 1_000_000)
    return f"{whole}.{micro:06d}"


def format_f64_6(x: float) -> str:
    d = Decimal.from_float(x).quantize(QUANT_6, rounding=ROUND_HALF_EVEN)
    s = f"{d:.6f}"
    return "0.000000" if s == "-0.000000" else s


def revcomp(seq: str) -> str:
    return "".join(COMP.get(ch, "N") for ch in reversed(seq))


def run_cmd(
    argv: list[str],
    *,
    input_bytes: bytes | None = None,
    cwd: Path | None = None,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        argv,
        input=input_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        cwd=str(cwd) if cwd is not None else None,
        env=env,
        check=False,
    )


def resolve_moonwater_bin(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit).resolve()
        if not p.is_file():
            raise SystemExit(f"moonwater binary not found at {p}")
        return p
    for candidate in (
        REPO_ROOT / "target" / "debug" / "moonwater",
        REPO_ROOT / "target" / "release" / "moonwater",
    ):
        if candidate.is_file():
            return candidate
    found = shutil.which("moonwater")
    if found:
        return Path(found)
    raise SystemExit(
        "moonwater CLI binary not found. Build it with "
        "`cargo build --locked -p moonwater-cli --bin moonwater` or pass --moonwater-bin."
    )


def require_tool(name: str) -> str:
    found = shutil.which(name)
    if not found:
        raise SystemExit(f"Required reference tool `{name}` not found on PATH.")
    return found


def sam_to_sorted_bam(sam_text: str, out_bam: Path, samtools_bin: str) -> None:
    with tempfile.TemporaryDirectory(prefix="mw-pp-bam-") as tmp:
        unsorted = Path(tmp) / "unsorted.bam"
        p_view = run_cmd(
            [samtools_bin, "view", "-bS", "-o", str(unsorted), "-"],
            input_bytes=sam_text.encode("ascii"),
        )
        if p_view.returncode != 0:
            raise RuntimeError(
                f"samtools view -bS failed: {p_view.stderr.decode(errors='replace')}"
            )
        p_sort = run_cmd([samtools_bin, "sort", "-o", str(out_bam), str(unsorted)])
        if p_sort.returncode != 0:
            raise RuntimeError(
                f"samtools sort failed: {p_sort.stderr.decode(errors='replace')}"
            )


def parse_bcftools_stats(stats_bytes: bytes) -> dict[str, int]:
    text = stats_bytes.decode("utf-8", errors="replace")
    sn: dict[str, int] = {}
    tstv: tuple[int, int] | None = None
    for line in text.splitlines():
        if line.startswith("SN\t"):
            parts = line.split("\t")
            if len(parts) >= 4:
                key = parts[2].rstrip(":")
                sn[key] = int(parts[3])
        elif line.startswith("TSTV\t"):
            parts = line.split("\t")
            if len(parts) >= 4:
                tstv = (int(parts[2]), int(parts[3]))
    if tstv is None:
        raise RuntimeError("Missing TSTV row in bcftools stats output")
    return {
        "recordCount": sn.get("number of records", 0),
        "snpCount": sn.get("number of SNPs", 0),
        "mnpCount": sn.get("number of MNPs", 0),
        "indelCount": sn.get("number of indels", 0),
        "multiallelicCount": sn.get("number of multiallelic sites", 0),
        "otherCount": sn.get("number of others", 0),
        "tsCount": tstv[0],
        "tvCount": tstv[1],
    }


def parse_samtools_depth(depth_bytes: bytes) -> dict[tuple[str, int], int]:
    """Return 0-based (chrom, pos0) -> depth map from `samtools depth -aa`."""
    depths: dict[tuple[str, int], int] = {}
    for line in depth_bytes.decode("ascii").splitlines():
        if not line:
            continue
        chrom, pos1_s, d_s = line.split("\t")
        depths[(chrom, int(pos1_s) - 1)] = int(d_s)
    return depths


# ---------------------------------------------------------------------------
# Proof Point A — Clinical Panel BAM + VCF QC
# ---------------------------------------------------------------------------


def generate_proof_point_a_dataset(out_dir: Path, samtools_bin: str) -> dict[str, Path]:
    """Generate a deterministic, zero-PHI multi-contig clinical gene-panel dataset.

    Mimics targeted BRCA1/TP53/FLT3/NRAS/MT-ND1 sequencing with real bioinformatics
    traps:
      - Unsorted BED panel with UCSC `browser`/`track` headers, overlapping and
        book-ended exons
      - Unnormalized homopolymer deletion (`chr17:129 AA->A` -> `chr17:125 GA->G`)
        and right-padded indel (`chr13:180 ACGT->AGT` -> `chr13:180 AC->A`)
      - Exon-boundary 8-bp deletion (`chr1:236 ATGCGTTA->A`) whose 1-based POS
        lies outside merged exon `chr1:240-300` while its REF span `[235, 243)`
        crosses 3 bp into the exon
      - Low-QUAL (`18`), missing-QUAL (`.`), non-PASS (`LowQual`), multiallelic,
        and off-panel variants
      - Multi-CIGAR BGZF BAM with deletions (`D`), skipped introns (`N`),
        insertions (`I`), soft-clips (`S`), low-MAPQ, secondary (`0x100`),
        QC-fail (`0x200`), duplicate (`0x400`), supplementary (`0x800`), and
        unmapped (`0x4`) alignments
      - Matching Ensembl-named panel (`1`/`13`/`17`/`MT`) to trigger the silent
        contig-mismatch trap
    """
    out_dir.mkdir(parents=True, exist_ok=True)
    rng = random.Random(20261215)

    # 1. Unsorted panel BED with UCSC headers, overlaps, and book-ended exons.
    # Canonical merged intervals (ASCII chrom order, distance=0):
    #   chr1   100  180  (80 bp: merged from [100,140) and [120,180))
    #   chr1   240  300  (60 bp)
    #   chr13  150  260  (110 bp: merged from book-ended [150,210) and [210,260))
    #   chr17  100  160  (60 bp)
    #   chr17  200  260  (60 bp)
    #   chrM    40   80  (40 bp)
    # Total merged target bases = 410 bp across 6 regions.
    panel_lines = [
        "browser position chr17:100-300",
        'track name="synthetic_clinical_panel" description="Zero-PHI synthetic BRCA1/TP53/FLT3/NRAS panel"',
        "chr17\t200\t260\tTP53_ex5",
        "chr1\t120\t180\tNRAS_ex2b",
        "chr13\t210\t260\tFLT3_ex15",
        "chrM\t40\t80\tMT_ND1",
        "chr1\t100\t140\tNRAS_ex2a",
        "chr17\t100\t160\tBRCA1_ex11",
        "chr13\t150\t210\tFLT3_ex14",
        "chr1\t240\t300\tNRAS_ex3",
    ]
    panel_path = out_dir / "panel_unsorted.bed"
    panel_path.write_text("\n".join(panel_lines) + "\n", encoding="ascii")

    ensembl_map = {"chr1": "1", "chr13": "13", "chr17": "17", "chrM": "MT"}
    ensembl_lines: list[str] = []
    for line in panel_lines:
        if line.startswith(("browser ", "track ")):
            continue
        fields = line.split("\t")
        fields[0] = ensembl_map[fields[0]]
        ensembl_lines.append("\t".join(fields))
    panel_ensembl_path = out_dir / "panel_ensembl.bed"
    panel_ensembl_path.write_text("\n".join(ensembl_lines) + "\n", encoding="ascii")

    # 2. Deterministic reference FASTA (exact bases matching every VCF REF).
    def make_seq(length: int) -> list[str]:
        alphabet = "ACGT"
        return [alphabet[rng.randrange(4)] for _ in range(length)]

    chr1 = make_seq(500)
    chr13 = make_seq(400)
    chr17 = make_seq(400)
    chrm = make_seq(200)

    def place(seq: list[str], pos1: int, bases: str) -> None:
        for i, ch in enumerate(bases):
            seq[pos1 - 1 + i] = ch

    # chr1 variant anchor sites (1-based)
    place(chr1, 115, "A")          # SNP A->G (Ts), PASS QUAL=85 -> KEEP
    place(chr1, 130, "C")          # SNP C->T, PASS QUAL=18 (<30) -> DROP
    place(chr1, 145, "G")          # multiallelic G->A,T -> DROP
    place(chr1, 160, "T")          # missing QUAL '.' -> DROP
    place(chr1, 236, "ATGCGTTA")   # 8-bp exon-boundary del [235,243) crossing [240,300) -> KEEP
    place(chr1, 270, "G")          # SNP G->C (Tv), PASS QUAL=64 -> KEEP
    place(chr1, 420, "C")          # off-panel SNP -> DROP

    # chr13 variant anchor sites (1-based)
    place(chr13, 170, "T")         # SNP T->C (Ts), PASS QUAL=55 -> KEEP
    place(chr13, 179, "TACGT")     # POS=180 ACGT->AGT (parsimony right-trims GT -> AC->A) -> KEEP
    place(chr13, 220, "G")         # LowQual FILTER -> DROP

    # chr17 variant anchor sites (1-based)
    # Homopolymer GAAAAAC at 125..131: right-aligned del at POS=129 AA->A left-aligns to POS=125 GA->G
    place(chr17, 125, "GAAAAAC")
    place(chr17, 220, "C")         # SNP C->A (Tv), PASS QUAL=92 -> KEEP
    place(chr17, 240, "AT")        # MNP AT->GC, PASS QUAL=61 -> KEEP

    # chrM variant anchor site (1-based)
    place(chrm, 55, "G")           # SNP G->A (Ts), PASS QUAL=75 -> KEEP

    fasta_text = (
        f">chr1\n{''.join(chr1)}\n"
        f">chr13\n{''.join(chr13)}\n"
        f">chr17\n{''.join(chr17)}\n"
        f">chrM\n{''.join(chrm)}\n"
    )
    fasta_path = out_dir / "panel_ref.fa"
    fasta_path.write_text(fasta_text, encoding="ascii")

    # 3. Deterministic VCF 4.2 with realistic filters & normalization traps.
    vcf_lines = [
        "##fileformat=VCFv4.2",
        "##source=moonwater-proof-point-synthetic-zero-phi",
        "##contig=<ID=chr1,length=500>",
        "##contig=<ID=chr13,length=400>",
        "##contig=<ID=chr17,length=400>",
        "##contig=<ID=chrM,length=200>",
        '##FILTER=<ID=PASS,Description="All filters passed">',
        '##FILTER=<ID=LowQual,Description="Low variant quality">',
        '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">',
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tSYNTH_PANEL_01",
        "chr1\t115\tnras_snp_ts\tA\tG\t85\tPASS\t.\tGT\t0/1",
        "chr1\t130\tnras_lowqual_num\tC\tT\t18\tPASS\t.\tGT\t0/1",
        "chr1\t145\tnras_multiallelic\tG\tA,T\t95\tPASS\t.\tGT\t1/2",
        "chr1\t160\tnras_missing_qual\tT\tA\t.\tPASS\t.\tGT\t0/1",
        "chr1\t236\tnras_exon_boundary_del\tATGCGTTA\tA\t72\tPASS\t.\tGT\t0/1",
        "chr1\t270\tnras_snp_tv\tG\tC\t64\tPASS\t.\tGT\t0/1",
        "chr1\t420\toffpanel_snp\tC\tT\t99\tPASS\t.\tGT\t1/1",
        "chr13\t170\tflt3_snp_ts\tT\tC\t55\tPASS\t.\tGT\t0/1",
        "chr13\t180\tflt3_padded_del\tACGT\tAGT\t68\tPASS\t.\tGT\t0/1",
        "chr13\t220\tflt3_filter_lowqual\tG\tT\t70\tLowQual\t.\tGT\t0/1",
        "chr17\t129\tbrca1_homopolymer_del\tAA\tA\t88\tPASS\t.\tGT\t0/1",
        "chr17\t220\ttp53_snp_tv\tC\tA\t92\tPASS\t.\tGT\t0/1",
        "chr17\t240\ttp53_mnp\tAT\tGC\t61\tPASS\t.\tGT\t0/1",
        "chrM\t55\tmtnd1_snp_ts\tG\tA\t75\tPASS\t.\tGT\t1/1",
    ]
    vcf_path = out_dir / "panel_variants.vcf"
    vcf_path.write_text("\n".join(vcf_lines) + "\n", encoding="ascii")

    # 4. Multi-CIGAR BGZF BAM built via `samtools view -bS` + `samtools sort`.
    sam_lines = [
        "@HD\tVN:1.6\tSO:coordinate",
        "@SQ\tSN:chr1\tLN:500",
        "@SQ\tSN:chr13\tLN:400",
        "@SQ\tSN:chr17\tLN:400",
        "@SQ\tSN:chrM\tLN:200",
    ]
    read_idx = 0

    def add_read(
        chrom: str,
        pos1: int,
        cigar: str,
        qlen: int,
        *,
        flag: int = 0,
        mapq: int = 60,
    ) -> None:
        nonlocal read_idx
        read_idx += 1
        seq = "A" * qlen
        qual = "I" * qlen
        sam_lines.append(
            f"r{read_idx:04d}\t{flag}\t{chrom}\t{pos1}\t{mapq}\t{cigar}\t*\t0\t0\t{seq}\t{qual}"
        )

    # chr17:100-160 (BRCA1_ex11) — ~34x depth (>30x threshold) including deletions
    for i in range(30):
        add_read("chr17", 101, "60M", 60, flag=0 if i % 2 == 0 else 16, mapq=60)
    for _ in range(4):
        # 20M + 5D (deletion, not counted when countDeletions=false) + 35M = 60 ref bp, 55 query bp
        add_read("chr17", 101, "20M5D35M", 55, flag=0, mapq=50)

    # chr17:200-260 (TP53_ex5) — ~22x depth (>20x threshold) + spliced intron reads (`N`)
    for i in range(18):
        add_read("chr17", 201, "60M", 60, flag=0 if i % 2 == 0 else 16, mapq=60)
    for _ in range(4):
        # Spans chr17:131..160 (30M), skips intron 161..200 (40N), covers 201..230 (30M)
        add_read("chr17", 131, "30M40N30M", 60, flag=0, mapq=45)

    # chr13:150-260 (FLT3_ex14+15) — ~14x depth (>10x) with insertions, soft-clips, deletions
    for i in range(10):
        add_read("chr13", 151, "110M", 110, flag=0 if i % 2 == 0 else 16, mapq=60)
    for _ in range(4):
        # 5S + 45M + 3I + 5D + 60M + 5S -> ref span 110 bp, query len 118 bp
        add_read("chr13", 151, "5S45M3I5D60M5S", 118, flag=0, mapq=40)

    # chr1:100-180 (NRAS_ex2) — ~12x depth including low-MAPQ reads (MAPQ=0, 5)
    for i in range(8):
        add_read("chr1", 101, "80M", 80, flag=0 if i % 2 == 0 else 16, mapq=60)
    for _ in range(2):
        add_read("chr1", 101, "80M", 80, flag=0, mapq=5)
    for _ in range(2):
        add_read("chr1", 101, "80M", 80, flag=16, mapq=0)
    # Non-primary reads excluded by primaryOnly=true / samtools -G 0xF04:
    add_read("chr1", 101, "80M", 80, flag=0x100, mapq=60)  # secondary
    add_read("chr1", 101, "80M", 80, flag=0x200, mapq=60)  # QC-fail
    add_read("chr1", 101, "80M", 80, flag=0x400, mapq=60)  # PCR duplicate
    add_read("chr1", 101, "80M", 80, flag=0x800, mapq=60)  # supplementary
    sam_lines.append("r_unmapped\t4\t*\t0\t0\t*\t*\t0\t0\tACGTACGT\tIIIIIIII")

    # chr1:240-300 (NRAS_ex3) — 5x depth (>=1x, <10x)
    for i in range(5):
        add_read("chr1", 241, "60M", 60, flag=0 if i % 2 == 0 else 16, mapq=55)

    # chrM:40-80 (MT_ND1) — half covered (2x on 40..60, 0x on 60..80 -> minDepth=0)
    for _ in range(2):
        add_read("chrM", 41, "20M", 20, flag=0, mapq=60)

    bam_path = out_dir / "panel_alignments.bam"
    sam_to_sorted_bam("\n".join(sam_lines) + "\n", bam_path, samtools_bin)

    return {
        "panel": panel_path,
        "panel_ensembl": panel_ensembl_path,
        "reference": fasta_path,
        "variants": vcf_path,
        "alignments": bam_path,
    }


def run_legacy_clinical_panel_stack(
    inputs: dict[str, Path],
    *,
    bedtools_bin: str,
    samtools_bin: str,
    bcftools_bin: str,
    bgzip_bin: str,
) -> dict[str, Any]:
    """Run the equivalent legacy Unix stack (`sort` + `bedtools` + `samtools` + `bcftools`)."""
    t0 = time.perf_counter()
    subprocesses_spawned = 0
    temp_files: list[str] = []

    with tempfile.TemporaryDirectory(prefix="mw-pp-legacy-a-") as tmp_s:
        tmp = Path(tmp_s)

        # Step 1: Strip UCSC headers and coordinate-sort BED for `bedtools merge`
        stripped_bed = tmp / "panel_stripped.bed"
        stripped_lines = [
            ln
            for ln in inputs["panel"].read_text(encoding="ascii").splitlines()
            if ln and not ln.startswith(("#", "browser ", "browser\t", "track ", "track\t"))
        ]
        stripped_bed.write_text("\n".join(stripped_lines) + "\n", encoding="ascii")
        temp_files.append(stripped_bed.name)

        sorted_bed = tmp / "panel_sorted.bed"
        env_c = dict(os.environ)
        env_c["LC_ALL"] = "C"
        p_sort = run_cmd(
            ["sort", "-k1,1", "-k2,2n", str(stripped_bed)],
            env=env_c,
        )
        subprocesses_spawned += 1
        assert p_sort.returncode == 0, p_sort.stderr.decode()
        sorted_bed.write_bytes(p_sort.stdout)
        temp_files.append(sorted_bed.name)

        merged_bed = tmp / "panel_merged.bed"
        p_merge = run_cmd([bedtools_bin, "merge", "-i", str(sorted_bed)])
        subprocesses_spawned += 1
        assert p_merge.returncode == 0, p_merge.stderr.decode()
        merged_bed.write_bytes(p_merge.stdout)
        temp_files.append(merged_bed.name)

        # Step 2: `samtools depth -aa -d 0 -G 0xF04 -b merged.bed alignments.bam`
        depth_tsv = tmp / "panel_depth.tsv"
        p_depth = run_cmd(
            [
                samtools_bin,
                "depth",
                "-aa",
                "-d",
                "0",
                "-G",
                "0xF04",
                "-b",
                str(merged_bed),
                str(inputs["alignments"]),
            ]
        )
        subprocesses_spawned += 1
        assert p_depth.returncode == 0, p_depth.stderr.decode()
        depth_tsv.write_bytes(p_depth.stdout)
        temp_files.append(depth_tsv.name)

        depth_map = parse_samtools_depth(p_depth.stdout)
        merged_intervals: list[tuple[str, int, int]] = []
        for ln in p_merge.stdout.decode("ascii").splitlines():
            if not ln:
                continue
            c, s, e = ln.split("\t")[:3]
            merged_intervals.append((c, int(s), int(e)))

        thresholds = (1, 10, 20, 30)
        global_bases = 0
        global_depth = 0
        global_ge = {th: 0 for th in thresholds}
        per_target: list[dict[str, Any]] = []
        for chrom, start, end in merged_intervals:
            length = end - start
            ds = [depth_map.get((chrom, pos0), 0) for pos0 in range(start, end)]
            t_sum = sum(ds)
            t_min = min(ds) if ds else 0
            t_max = max(ds) if ds else 0
            t_ge = {str(th): sum(1 for d in ds if d >= th) for th in thresholds}
            global_bases += length
            global_depth += t_sum
            for th in thresholds:
                global_ge[th] += t_ge[str(th)]
            per_target.append(
                {
                    "chrom": chrom,
                    "start": start,
                    "end": end,
                    "length": length,
                    "totalBaseDepth": t_sum,
                    "minDepth": t_min,
                    "maxDepth": t_max,
                    "meanDepth": format_ratio_6(t_sum, length),
                    "basesAtLeast": t_ge,
                }
            )
        legacy_depth = {
            "targetCount": len(per_target),
            "totalTargetBases": global_bases,
            "totalBaseDepth": global_depth,
            "meanDepth": format_ratio_6(global_depth, global_bases),
            "targets": per_target,
            "thresholds": [
                {
                    "depth": th,
                    "basesAtLeast": global_ge[th],
                    "fractionAtLeast": format_ratio_6(global_ge[th], global_bases),
                }
                for th in thresholds
            ],
        }

        # Step 3: `bcftools norm` (copy FASTA to tmp so `.fai` stays in tmp)
        ref_copy = tmp / "panel_ref.fa"
        shutil.copyfile(inputs["reference"], ref_copy)
        norm_vcf = tmp / "norm.vcf"
        p_norm = run_cmd(
            [
                bcftools_bin,
                "norm",
                "-f",
                str(ref_copy),
                "-c",
                "e",
                "-Ov",
                "-o",
                str(norm_vcf),
                str(inputs["variants"]),
            ]
        )
        subprocesses_spawned += 1
        assert p_norm.returncode == 0, p_norm.stderr.decode()
        temp_files.append(norm_vcf.name)
        if (tmp / "panel_ref.fa.fai").exists():
            temp_files.append("panel_ref.fa.fai")

        # Step 4: `bcftools view -f PASS -m2 -M2 -i 'QUAL>=30'`
        filt_vcf = tmp / "filt.vcf"
        p_filt = run_cmd(
            [
                bcftools_bin,
                "view",
                "-f",
                "PASS",
                "-m2",
                "-M2",
                "-i",
                "QUAL>=30",
                "-Ov",
                "-o",
                str(filt_vcf),
                str(norm_vcf),
            ]
        )
        subprocesses_spawned += 1
        assert p_filt.returncode == 0, p_filt.stderr.decode()
        temp_files.append(filt_vcf.name)

        # Step 5: `bcftools view -T merged.bed --targets-overlap 1`
        ontarget_vcf = tmp / "ontarget.vcf"
        p_int = run_cmd(
            [
                bcftools_bin,
                "view",
                "-T",
                str(merged_bed),
                "--targets-overlap",
                "1",
                "-Ov",
                "-o",
                str(ontarget_vcf),
                str(filt_vcf),
            ]
        )
        subprocesses_spawned += 1
        assert p_int.returncode == 0, p_int.stderr.decode()
        temp_files.append(ontarget_vcf.name)

        # Step 6: `bcftools stats`
        p_stats = run_cmd([bcftools_bin, "stats", str(ontarget_vcf)])
        subprocesses_spawned += 1
        assert p_stats.returncode == 0, p_stats.stderr.decode()
        stats_txt = tmp / "stats.txt"
        stats_txt.write_bytes(p_stats.stdout)
        temp_files.append(stats_txt.name)

        legacy_vcf_stats = parse_bcftools_stats(p_stats.stdout)
        elapsed_ms = (time.perf_counter() - t0) * 1000.0

        # Trap check 1 (outside main pipeline timing): naive `bcftools view -T` (POS-only)
        p_pos_only = run_cmd(
            [bcftools_bin, "view", "-H", "-T", str(merged_bed), str(filt_vcf)]
        )
        assert p_pos_only.returncode == 0
        pos_only_records = [
            ln for ln in p_pos_only.stdout.decode("ascii").splitlines() if ln
        ]

        # Trap check 2: indexed `bcftools view -R panel_ensembl.bed` silent 0-variant exit 0
        filt_gz = tmp / "filt.vcf.gz"
        p_bgz = run_cmd([bgzip_bin, "-c", str(filt_vcf)])
        assert p_bgz.returncode == 0
        filt_gz.write_bytes(p_bgz.stdout)
        p_idx = run_cmd([bcftools_bin, "index", str(filt_gz)])
        assert p_idx.returncode == 0, p_idx.stderr.decode()
        p_mismatch = run_cmd(
            [bcftools_bin, "view", "-H", "-R", str(inputs["panel_ensembl"]), str(filt_gz)]
        )
        mismatch_records = [
            ln for ln in p_mismatch.stdout.decode("ascii").splitlines() if ln
        ]

    return {
        "elapsedMs": round(elapsed_ms, 2),
        "subprocesses": subprocesses_spawned,
        "tempFiles": temp_files,
        "tempFileCount": len(temp_files),
        "panel_depth": legacy_depth,
        "variant_qc": legacy_vcf_stats,
        "traps": {
            "defaultBcftoolsT_recordCount": len(pos_only_records),
            "defaultBcftoolsT_droppedExonBoundaryDel": (
                len(pos_only_records) == legacy_vcf_stats["recordCount"] - 1
            ),
            "ensemblMismatchBcftoolsR_exitCode": p_mismatch.returncode,
            "ensemblMismatchBcftoolsR_records": len(mismatch_records),
        },
    }


def run_proof_point_a(
    out_dir: Path,
    *,
    moonwater_bin: Path,
    bedtools_bin: str,
    samtools_bin: str,
    bcftools_bin: str,
    bgzip_bin: str,
) -> dict[str, Any]:
    recipe_path = RECIPES_DIR / "clinical-panel-bam-vcf-qc.json"
    inputs_dir = out_dir / "proof_point_a"
    inputs = generate_proof_point_a_dataset(inputs_dir, samtools_bin)

    # 1. Legacy multi-tool Unix stack
    legacy = run_legacy_clinical_panel_stack(
        inputs,
        bedtools_bin=bedtools_bin,
        samtools_bin=samtools_bin,
        bcftools_bin=bcftools_bin,
        bgzip_bin=bgzip_bin,
    )

    # 2. Moonwater single-command DAG + ADR-0008 receipt
    mw_out = inputs_dir / "cli_output_bundle.json"
    mw_receipt = inputs_dir / "cli_receipt.json"
    t0 = time.perf_counter()
    p_mw = run_cmd(
        [
            str(moonwater_bin),
            "run-recipe",
            str(recipe_path),
            "--input-port",
            f"alignments={inputs['alignments']}",
            "--input-port",
            f"panel={inputs['panel']}",
            "--input-port",
            f"variants={inputs['variants']}",
            "--input-port",
            f"reference={inputs['reference']}",
            "--output",
            str(mw_out),
            "--receipt",
            str(mw_receipt),
        ]
    )
    mw_elapsed_ms = (time.perf_counter() - t0) * 1000.0
    if p_mw.returncode != 0:
        raise RuntimeError(
            f"moonwater run-recipe (Proof Point A) failed: {p_mw.stderr.decode()}"
        )

    # 3. Offline ADR-0008 receipt verification
    p_verify = run_cmd(
        [
            str(moonwater_bin),
            "verify-receipt",
            str(mw_receipt),
            "--recipe",
            str(recipe_path),
            "--input-port",
            f"alignments={inputs['alignments']}",
            "--input-port",
            f"panel={inputs['panel']}",
            "--input-port",
            f"variants={inputs['variants']}",
            "--input-port",
            f"reference={inputs['reference']}",
            "--output",
            str(mw_out),
            "--json",
        ]
    )
    if p_verify.returncode != 0:
        raise RuntimeError(
            f"moonwater verify-receipt (Proof Point A) failed: {p_verify.stderr.decode()}"
        )
    verify_json = json.loads(p_verify.stdout)
    assert verify_json.get("verified") is True, f"Receipt failed verification: {verify_json}"

    # 4. Silent UCSC-vs-Ensembl contig-mismatch guardrail check
    p_mm = run_cmd(
        [
            str(moonwater_bin),
            "run-recipe",
            str(recipe_path),
            "--input-port",
            f"alignments={inputs['alignments']}",
            "--input-port",
            f"panel={inputs['panel_ensembl']}",
            "--input-port",
            f"variants={inputs['variants']}",
            "--input-port",
            f"reference={inputs['reference']}",
        ]
    )
    assert p_mm.returncode == 2, f"Expected exit 2 on contig mismatch, got {p_mm.returncode}"
    assert p_mm.stdout == b"", f"Expected 0 leaked stdout bytes, got {len(p_mm.stdout)}"
    mm_err = json.loads(p_mm.stderr)
    assert (
        mm_err.get("kind") == "chrom_naming_mismatch"
    ), f"Expected chrom_naming_mismatch, got {mm_err}"

    # 5. Assert exact numerical parity across BOTH sinks (`panel_depth` and `variant_qc`)
    bundle = json.loads(mw_out.read_bytes())
    mw_depth = bundle["outputs"]["panel_depth"]
    mw_vqc = bundle["outputs"]["variant_qc"]
    leg_depth = legacy["panel_depth"]
    leg_vqc = legacy["variant_qc"]

    assert mw_depth["targetCount"] == leg_depth["targetCount"]
    assert mw_depth["totalTargetBases"] == leg_depth["totalTargetBases"]
    assert mw_depth["totalBaseDepth"] == leg_depth["totalBaseDepth"]
    assert mw_depth["meanDepth"] == leg_depth["meanDepth"]
    assert mw_depth["thresholds"] == leg_depth["thresholds"]
    assert len(mw_depth["targets"]) == len(leg_depth["targets"])
    for mw_t, leg_t in zip(mw_depth["targets"], leg_depth["targets"], strict=True):
        for k in (
            "chrom",
            "start",
            "end",
            "length",
            "totalBaseDepth",
            "minDepth",
            "maxDepth",
            "meanDepth",
            "basesAtLeast",
        ):
            assert mw_t[k] == leg_t[k], f"panel_depth mismatch on {k}: {mw_t} vs {leg_t}"

    for k in (
        "recordCount",
        "snpCount",
        "indelCount",
        "mnpCount",
        "multiallelicCount",
        "tsCount",
        "tvCount",
    ):
        assert mw_vqc[k] == leg_vqc[k], f"variant_qc mismatch on {k}: {mw_vqc} vs {leg_vqc}"
    assert mw_vqc["passCount"] == mw_vqc["recordCount"] == leg_vqc["recordCount"]

    assert legacy["traps"]["ensemblMismatchBcftoolsR_exitCode"] == 0
    assert legacy["traps"]["ensemblMismatchBcftoolsR_records"] == 0
    assert legacy["traps"]["defaultBcftoolsT_droppedExonBoundaryDel"] is True

    receipt_json = json.loads(mw_receipt.read_bytes())
    return {
        "name": "Proof Point A — Clinical Panel BAM + VCF QC",
        "recipePath": str(recipe_path),
        "recipeId": bundle["recipe"]["id"],
        "recipeVersion": bundle["recipe"]["version"],
        "scientificValidation": "not-provided",
        "inputs": {k: str(v) for k, v in inputs.items() if k != "panel_ensembl"},
        "cliOutputPath": str(mw_out),
        "cliReceiptPath": str(mw_receipt),
        "cliElapsedMs": round(mw_elapsed_ms, 2),
        "cliOutputSha256": receipt_json["output"]["sha256"],
        "cliOutputBytes": receipt_json["output"]["bytes"],
        "receiptVerified": True,
        "legacy": legacy,
        "moonwater": {
            "subprocesses": 1,
            "tempFileCount": 0,
            "panel_depth": {
                "targetCount": mw_depth["targetCount"],
                "totalTargetBases": mw_depth["totalTargetBases"],
                "totalBaseDepth": mw_depth["totalBaseDepth"],
                "meanDepth": mw_depth["meanDepth"],
                "thresholds": mw_depth["thresholds"],
            },
            "variant_qc": {
                "recordCount": mw_vqc["recordCount"],
                "passCount": mw_vqc["passCount"],
                "snpCount": mw_vqc["snpCount"],
                "indelCount": mw_vqc["indelCount"],
                "mnpCount": mw_vqc["mnpCount"],
                "tsCount": mw_vqc["tsCount"],
                "tvCount": mw_vqc["tvCount"],
            },
            "contigMismatchGuardrail": {
                "exitCode": p_mm.returncode,
                "errorKind": mm_err["kind"],
                "leakedStdoutBytes": len(p_mm.stdout),
            },
        },
        "exactNumericalParity": True,
    }


def run_proof_point_a_giab(
    giab_dir: Path,
    *,
    moonwater_bin: Path,
    bedtools_bin: str,
    bcftools_bin: str,
    bgzip_bin: str,
) -> dict[str, Any]:
    """Run Proof Point A VCF+BED clinical panel QC on downloaded NIST GIAB HG002 CMRG."""
    vcf_path = giab_dir / "giab_hg002_cmrg.vcf"
    bed_path = giab_dir / "giab_hg002_cmrg.bed"
    if not vcf_path.is_file() or not bed_path.is_file():
        raise SystemExit(
            f"Expected `giab_hg002_cmrg.vcf` and `giab_hg002_cmrg.bed` in {giab_dir}. "
            "Download them first with:\n"
            "  python3 validation/differential/fetch_public_corpus.py "
            "--dataset giab-hg002-cmrg-vcf --dataset giab-hg002-cmrg-bed "
            f"--out-dir {giab_dir}"
        )

    recipe_path = RECIPES_DIR / "clinical-panel-vcf-qc.json"
    with tempfile.TemporaryDirectory(prefix="mw-pp-giab-") as tmp_s:
        tmp = Path(tmp_s)

        # Legacy Unix stack on real GIAB HG002 CMRG
        t0 = time.perf_counter()
        stripped_bed = tmp / "giab_stripped.bed"
        stripped_bed.write_text(
            "\n".join(
                ln
                for ln in bed_path.read_text(encoding="utf-8").splitlines()
                if ln and not ln.startswith(("#", "browser ", "browser\t", "track ", "track\t"))
            )
            + "\n",
            encoding="utf-8",
        )
        env_c = dict(os.environ)
        env_c["LC_ALL"] = "C"
        p_sort = run_cmd(["sort", "-k1,1", "-k2,2n", str(stripped_bed)], env=env_c)
        assert p_sort.returncode == 0, p_sort.stderr.decode()
        sorted_bed = tmp / "giab_sorted.bed"
        sorted_bed.write_bytes(p_sort.stdout)

        p_merge = run_cmd([bedtools_bin, "merge", "-i", str(sorted_bed)])
        assert p_merge.returncode == 0, p_merge.stderr.decode()
        merged_bed = tmp / "giab_merged.bed"
        merged_bed.write_bytes(p_merge.stdout)

        filt_vcf = tmp / "giab_filt.vcf"
        p_filt = run_cmd(
            [
                bcftools_bin,
                "view",
                "-f",
                "PASS",
                "-m2",
                "-M2",
                "-i",
                "QUAL>=30",
                "-Ov",
                "-o",
                str(filt_vcf),
                str(vcf_path),
            ]
        )
        assert p_filt.returncode == 0, p_filt.stderr.decode()

        ontarget_vcf = tmp / "giab_ontarget.vcf"
        p_int = run_cmd(
            [
                bcftools_bin,
                "view",
                "-T",
                str(merged_bed),
                "--targets-overlap",
                "1",
                "-Ov",
                "-o",
                str(ontarget_vcf),
                str(filt_vcf),
            ]
        )
        assert p_int.returncode == 0, p_int.stderr.decode()

        p_stats = run_cmd([bcftools_bin, "stats", str(ontarget_vcf)])
        assert p_stats.returncode == 0, p_stats.stderr.decode()
        legacy_ms = (time.perf_counter() - t0) * 1000.0
        legacy_stats = parse_bcftools_stats(p_stats.stdout)

        # Moonwater single-command DAG on real GIAB HG002 CMRG
        mw_out = tmp / "giab_stats.json"
        mw_receipt = tmp / "giab_receipt.json"
        t1 = time.perf_counter()
        p_mw = run_cmd(
            [
                str(moonwater_bin),
                "run-recipe",
                str(recipe_path),
                "--input-port",
                f"variants={vcf_path}",
                "--input-port",
                f"panel={bed_path}",
                "--output",
                str(mw_out),
                "--receipt",
                str(mw_receipt),
            ]
        )
        mw_ms = (time.perf_counter() - t1) * 1000.0
        assert p_mw.returncode == 0, p_mw.stderr.decode()

        p_ver = run_cmd(
            [
                str(moonwater_bin),
                "verify-receipt",
                str(mw_receipt),
                "--recipe",
                str(recipe_path),
                "--input-port",
                f"variants={vcf_path}",
                "--input-port",
                f"panel={bed_path}",
                "--output",
                str(mw_out),
                "--json",
            ]
        )
        assert p_ver.returncode == 0 and json.loads(p_ver.stdout).get("verified") is True

        mw_stats = json.loads(mw_out.read_bytes())
        for k in ("recordCount", "snpCount", "indelCount", "mnpCount", "tsCount", "tvCount"):
            assert mw_stats[k] == legacy_stats[k], f"GIAB mismatch on {k}: {mw_stats} vs {legacy_stats}"

        # Verify Ensembl contig mismatch guardrail on real GIAB VCF
        ensembl_bed = tmp / "giab_ensembl.bed"
        ensembl_bed.write_text(
            "\n".join(
                (ln[3:] if ln.startswith("chr") else ln)
                for ln in merged_bed.read_text(encoding="ascii").splitlines()[:50]
            )
            + "\n",
            encoding="ascii",
        )
        p_mm = run_cmd(
            [
                str(moonwater_bin),
                "run-recipe",
                str(recipe_path),
                "--input-port",
                f"variants={vcf_path}",
                "--input-port",
                f"panel={ensembl_bed}",
            ]
        )
        assert p_mm.returncode == 2 and json.loads(p_mm.stderr).get("kind") == "chrom_naming_mismatch"

        # Confirm bgzip + bcftools view -R silently returns 0 on Ensembl BED
        filt_gz = tmp / "giab_filt.vcf.gz"
        p_bgz = run_cmd([bgzip_bin, "-c", str(filt_vcf)])
        assert p_bgz.returncode == 0
        filt_gz.write_bytes(p_bgz.stdout)
        assert run_cmd([bcftools_bin, "index", str(filt_gz)]).returncode == 0
        p_bc_mm = run_cmd([bcftools_bin, "view", "-H", "-R", str(ensembl_bed), str(filt_gz)])
        assert p_bc_mm.returncode == 0 and p_bc_mm.stdout == b""

    return {
        "dataset": "NIST GIAB HG002 GRCh38 CMRG v1.00",
        "recipeId": "moonwater.clinical-panel-vcf-qc",
        "legacyElapsedMs": round(legacy_ms, 2),
        "moonwaterElapsedMs": round(mw_ms, 2),
        "exactNumericalParity": True,
        "receiptVerified": True,
        "variant_qc": {
            "recordCount": mw_stats["recordCount"],
            "snpCount": mw_stats["snpCount"],
            "indelCount": mw_stats["indelCount"],
            "mnpCount": mw_stats["mnpCount"],
            "tsCount": mw_stats["tsCount"],
            "tvCount": mw_stats["tvCount"],
        },
        "contigMismatchCaught": True,
    }


# ---------------------------------------------------------------------------
# Proof Point B — Zero-Upload Nanopore Methylation -> Frozen-Model MLP
# ---------------------------------------------------------------------------


def build_safetensors_f32(
    tensors: list[tuple[str, list[int], list[float]]],
    metadata: dict[str, str],
) -> bytes:
    header: dict[str, Any] = {"__metadata__": metadata}
    payload_parts: list[bytes] = []
    offset = 0
    for name, shape, values in tensors:
        count = 1
        for d in shape:
            count *= d
        assert len(values) == count, f"Tensor {name} length mismatch"
        raw = struct.pack(f"<{count}f", *values)
        header[name] = {
            "dtype": "F32",
            "shape": shape,
            "data_offsets": [offset, offset + len(raw)],
        }
        payload_parts.append(raw)
        offset += len(raw)
    header_bytes = json.dumps(header, separators=(",", ":"), sort_keys=True).encode("utf-8")
    return struct.pack("<Q", len(header_bytes)) + header_bytes + b"".join(payload_parts)


def encode_dorado_mm_ml(
    seq_forward_ref: str,
    is_reverse: bool,
    cpg_calls: list[tuple[int, str, int]],
) -> tuple[str, list[int]]:
    """Build SAMv1 §1.7 `MM:Z:` and `ML:B:C,` tags for 5mC (`m`) and 5hmC (`h`).

    `cpg_calls` lists `(bam_seq_idx, mod_code, prob_byte)` where `bam_seq_idx` is
    the 0-based index in the BAM SEQ string (forward reference orientation).
    For forward reads (`is_reverse=False`), `orig_seq == seq_forward_ref` and we
    target `'C'` bases; for reverse reads (`is_reverse=True`), `orig_seq == revcomp(seq)`
    and genomic `'G'` bases on the reverse strand correspond to `'C'` in `orig_seq`.
    """
    l_seq = len(seq_forward_ref)
    orig_seq = revcomp(seq_forward_ref) if is_reverse else seq_forward_ref

    # Map calls into orig_seq coordinates grouped by mod_code
    by_mod: dict[str, dict[int, int]] = {"m": {}, "h": {}}
    for q_bam, mod_code, prob in cpg_calls:
        q_orig = (l_seq - 1 - q_bam) if is_reverse else q_bam
        assert orig_seq[q_orig] == "C", (
            f"Expected 'C' in orig_seq at {q_orig}, got {orig_seq[q_orig]!r}"
        )
        by_mod[mod_code][q_orig] = prob

    c_positions = [i for i, ch in enumerate(orig_seq) if ch == "C"]
    c_rank = {pos: idx for idx, pos in enumerate(c_positions)}

    series_parts: list[str] = []
    ml_values: list[int] = []
    for mod_code in ("m", "h"):
        calls = by_mod[mod_code]
        if not calls:
            continue
        sorted_orig = sorted(calls.keys())
        deltas: list[str] = []
        prev_rank = -1
        for q_orig in sorted_orig:
            r = c_rank[q_orig]
            deltas.append(str(r - prev_rank - 1))
            prev_rank = r
            ml_values.append(calls[q_orig])
        series_parts.append(f"C+{mod_code}?," + ",".join(deltas) + ";")

    return "".join(series_parts), ml_values


def generate_proof_point_b_dataset(
    out_dir: Path, samtools_bin: str
) -> dict[str, Any]:
    """Generate a 1,024-CpG-probe Nanopore methylation + F32 MLP benchmark."""
    out_dir.mkdir(parents=True, exist_ok=True)
    rng = random.Random(20261215)

    n_probes = 1024
    hidden_dim = 64
    class_labels = ["Subtype_A", "Subtype_B", "Subtype_C", "Control"]
    n_classes = len(class_labels)
    target_class = 1  # Subtype_B

    # 1. GRCh38 primary autosome `.chrom.sizes`
    chrom_sizes_path = out_dir / "grch38_autosomes.chrom.sizes"
    chrom_sizes_path.write_text(
        "\n".join(f"{c}\t{ln}" for c, ln in GRCH38_AUTOSOMES) + "\n",
        encoding="ascii",
    )

    # 2. 1,024 CpG probes distributed across chr1..chr22
    probes: list[tuple[str, int, int, str]] = []
    probe_names: list[str] = []
    per_chrom_counts = [n_probes // len(GRCH38_AUTOSOMES)] * len(GRCH38_AUTOSOMES)
    for idx in range(n_probes % len(GRCH38_AUTOSOMES)):
        per_chrom_counts[idx] += 1

    probe_idx = 0
    for (chrom, _chrom_len), count in zip(GRCH38_AUTOSOMES, per_chrom_counts, strict=True):
        for j in range(count):
            probe_idx += 1
            start = 10_000 + j * 2_000
            end = start + 2
            name = f"cg{probe_idx:08d}"
            probes.append((chrom, start, end, name))
            probe_names.append(name)

    probes_path = out_dir / "probes_1024.bed"
    probes_path.write_text(
        "\n".join(f"{c}\t{s}\t{e}\t{n}" for c, s, e, n in probes) + "\n",
        encoding="ascii",
    )

    # 3. Define synthetic class methylation prototypes across 4 blocks of 256 probes.
    # Block c (256*c .. 256*(c+1)) is hypermethylated (1.0) for class c, plus a sparse
    # shared baseline so every class has a distinct high-dimensional signature.
    class_prototypes: list[list[float]] = []
    for c in range(n_classes):
        proto = [0.0] * n_probes
        block_start = c * 256
        for i in range(block_start, block_start + 256):
            proto[i] = 1.0
        # Add deterministic cross-block methylated probes (10% overlap)
        for i in range(n_probes):
            if (i * 17 + c * 31) % 23 == 0:
                proto[i] = 1.0
        class_prototypes.append(proto)

    # 4. Construct a real multi-layer F32 safetensors MLP: 1024 -> 64 -> 4
    #    fc1 (linear) -> ln1 (layer_norm, eps=1e-5) -> gelu -> fc2 (linear) -> softmax
    fc1_w: list[float] = []
    fc1_b: list[float] = []
    for h in range(hidden_dim):
        owner_class = h % n_classes
        proto = class_prototypes[owner_class]
        row = []
        for i in range(n_probes):
            signal = 0.045 if proto[i] > 0.5 else -0.015
            noise = rng.uniform(-0.008, 0.008)
            row.append(round(signal + noise, 6))
        fc1_w.extend(row)
        fc1_b.append(round(rng.uniform(-0.05, 0.05), 6))

    ln1_w = [round(1.0 + rng.uniform(-0.05, 0.05), 6) for _ in range(hidden_dim)]
    ln1_b = [round(rng.uniform(-0.03, 0.03), 6) for _ in range(hidden_dim)]

    fc2_w: list[float] = []
    fc2_b: list[float] = []
    for c in range(n_classes):
        for h in range(hidden_dim):
            base_w = 0.24 if (h % n_classes) == c else -0.08
            fc2_w.append(round(base_w + rng.uniform(-0.015, 0.015), 6))
        fc2_b.append(round(rng.uniform(-0.04, 0.04), 6))

    model_bytes = build_safetensors_f32(
        [
            ("fc1.weight", [hidden_dim, n_probes], fc1_w),
            ("fc1.bias", [hidden_dim], fc1_b),
            ("ln1.weight", [hidden_dim], ln1_w),
            ("ln1.bias", [hidden_dim], ln1_b),
            ("fc2.weight", [n_classes, hidden_dim], fc2_w),
            ("fc2.bias", [n_classes], fc2_b),
        ],
        metadata={
            "format": "pt",
            "purpose": "synthetic-non-clinical-research-demonstration",
            "scientificValidation": "not-provided",
            "warning": "Zero clinical weights; synthetic demo parameters only",
        },
    )
    model_path = out_dir / "synthetic_mlp_1024x64x4.safetensors"
    model_path.write_bytes(model_bytes)

    # 5. Generate realistic Dorado-style Nanopore BGZF BAM carrying Subtype_B signature
    #    Leave ~5% (52 probes) uncovered to exercise missingFeaturePolicy="zero".
    target_proto = class_prototypes[target_class]
    uncovered_indices = {i for i in range(n_probes) if i % 20 == 19}  # 51 uncovered probes

    sam_lines = ["@HD\tVN:1.6\tSO:coordinate"]
    for chrom, chrom_len in GRCH38_AUTOSOMES:
        sam_lines.append(f"@SQ\tSN:{chrom}\tLN:{chrom_len}")

    read_id = 0
    for idx, (chrom, p_start, _p_end, _pname) in enumerate(probes):
        if idx in uncovered_indices:
            continue
        is_meth = target_proto[idx] > 0.5
        # Emit 2 overlapping reads per covered probe (forward + reverse strand) so
        # `bam-mod-pileup` aggregates real multi-read coverage per CpG site.
        # Probe window after ±25 bp slop is [p_start - 25, p_start + 27).
        # Place read starting at 0-based `p_start - 20` (1-based `p_start - 19`),
        # length 60 bp: covers [p_start - 20, p_start + 40).
        read_start0 = p_start - 20
        read_pos1 = read_start0 + 1

        # Build a 60 bp template with 3 CpG dinucleotides inside the ±25 bp window
        # at offsets 12..13, 20..21 (exact probe center), and 28..29.
        base_seq = list("ATATAATATAATCGTATATACGTATATACGTATATATATATAATATAATATAATATAATA")
        assert len(base_seq) == 60
        assert base_seq[12] == "C" and base_seq[13] == "G"
        assert base_seq[20] == "C" and base_seq[21] == "G"
        assert base_seq[28] == "C" and base_seq[29] == "G"
        seq_str = "".join(base_seq)
        qual_str = "I" * 60

        for strand_i in range(2):
            read_id += 1
            is_rev = strand_i == 1
            flag = 16 if is_rev else 0
            # Forward reads call 'C' at offsets (12, 20, 28); reverse reads call
            # complementary 'G' at offsets (13, 21, 29) -> 'C' in orig_seq!
            offsets = (13, 21, 29) if is_rev else (12, 20, 28)
            calls: list[tuple[int, str, int]] = []
            for k_i, off in enumerate(offsets):
                if is_meth:
                    # Exercise combined 5mC + 5hmC (`m` + `h`) on every 5th methylated probe
                    if idx % 5 == 0 and k_i == 1:
                        calls.append((off, "m", 100))
                        calls.append((off, "h", 110))  # 100 + 110 = 210 >= 128!
                    else:
                        calls.append((off, "m", rng.randint(215, 250)))
                else:
                    calls.append((off, "m", rng.randint(5, 38)))

            mm_tag, ml_vals = encode_dorado_mm_ml(seq_str, is_rev, calls)
            ml_csv = ",".join(str(v) for v in ml_vals)
            # Include realistic soft-clipped + matched CIGAR on every 7th read
            if read_id % 7 == 0:
                cigar = "2S58M"
                read_seq = "TT" + seq_str[:58]
                mm_tag_sc, ml_vals_sc = encode_dorado_mm_ml(
                    read_seq,
                    is_rev,
                    [(off + 2, mc, pr) for off, mc, pr in calls if off + 2 < 60],
                )
                ml_csv_sc = ",".join(str(v) for v in ml_vals_sc)
                sam_lines.append(
                    f"ont_{read_id:05d}\t{flag}\t{chrom}\t{read_pos1}\t60\t{cigar}\t*\t0\t0\t"
                    f"{read_seq}\t{qual_str}\tMM:Z:{mm_tag_sc}\tML:B:C,{ml_csv_sc}"
                )
            else:
                sam_lines.append(
                    f"ont_{read_id:05d}\t{flag}\t{chrom}\t{read_pos1}\t60\t60M\t*\t0\t0\t"
                    f"{seq_str}\t{qual_str}\tMM:Z:{mm_tag}\tML:B:C,{ml_csv}"
                )

    # Add a secondary (0x100) and unmapped (0x4) read with inverted methylation to
    # prove primaryOnly=true excludes them cleanly.
    sam_lines.append(
        "ont_secondary_ignored\t256\tchr1\t9981\t60\t60M\t*\t0\t0\t"
        "ATATAATATAATCGTATATACGTATATACGTATATATATATAATATAATATAATATAATA\t"
        + ("I" * 60)
        + "\tMM:Z:C+m?,0,0,0;\tML:B:C,250,250,250"
    )
    sam_lines.append("ont_unmapped\t4\t*\t0\t0\t*\t*\t0\t0\tACGTACGT\tIIIIIIII")

    bam_path = out_dir / "nanopore_sample_1024.bam"
    sam_to_sorted_bam("\n".join(sam_lines) + "\n", bam_path, samtools_bin)

    # 6. Specialize `recipes/nanopore-methylation-to-mlp-infer.json` for 1,024 probes
    base_recipe = json.loads(
        (RECIPES_DIR / "nanopore-methylation-to-mlp-infer.json").read_text(encoding="utf-8")
    )
    recipe = copy.deepcopy(base_recipe)
    for step in recipe["steps"]:
        if step["id"] == "infer_mlp":
            step["config"]["classLabels"] = class_labels
            step["config"]["featureNames"] = probe_names
            step["config"]["sampleId"] = "synthetic_ont_sample_b"
    recipe_path = out_dir / "nanopore_1024_mlp_recipe.json"
    recipe_path.write_text(json.dumps(recipe, indent=2) + "\n", encoding="utf-8")

    return {
        "recipe": recipe_path,
        "alignments": bam_path,
        "probes": probes_path,
        "genome": chrom_sizes_path,
        "model": model_path,
        "expectedTargetClass": class_labels[target_class],
        "coveredProbeCount": n_probes - len(uncovered_indices),
        "uncoveredProbeCount": len(uncovered_indices),
        "readCount": read_id + 2,
    }


CIGAR_RE = re.compile(r"(\d+)([MIDNSHP=X])")


def independent_python_samtools_mlp_reference(
    *,
    bam_path: Path,
    probes_path: Path,
    genome_path: Path,
    model_path: Path,
    recipe: dict[str, Any],
    samtools_bin: str,
) -> dict[str, Any]:
    """Independent reference pipeline: `samtools view` + pure-Python MM/ML + slop + map + f64 MLP."""
    t0 = time.perf_counter()

    # 1. Decode BGZF BAM via `samtools view` (independent of Moonwater's bamio)
    p_view = run_cmd([samtools_bin, "view", str(bam_path)])
    if p_view.returncode != 0:
        raise RuntimeError(f"samtools view failed: {p_view.stderr.decode()}")

    mod_codes = {"m", "h"}
    counts: dict[tuple[str, int, str], list[int]] = {}  # (chrom, pos0, strand) -> [mod, unmod]

    for line in p_view.stdout.decode("ascii").splitlines():
        if not line:
            continue
        fields = line.split("\t")
        flag = int(fields[1])
        chrom = fields[2]
        pos0 = int(fields[3]) - 1
        cigar = fields[5]
        seq = fields[9]
        if (flag & 0x4) != 0 or chrom == "*" or pos0 < 0:
            continue
        if (flag & (0x100 | 0x200 | 0x400 | 0x800)) != 0:
            continue

        mm_str: str | None = None
        ml_vals: list[int] = []
        for tok in fields[11:]:
            if tok.startswith("MM:Z:") or tok.startswith("Mm:Z:"):
                mm_str = tok[5:]
            elif tok.startswith("ML:B:C,") or tok.startswith("Ml:B:C,"):
                raw_csv = tok[7:]
                ml_vals = [int(x) for x in raw_csv.split(",") if x]
        if not mm_str:
            continue

        l_seq = len(seq)
        is_rev = (flag & 0x10) != 0
        orig_seq = revcomp(seq) if is_rev else seq

        probs = [0] * l_seq
        called_plus = [False] * l_seq
        called_minus = [False] * l_seq
        implicit_plus = False
        implicit_minus = False

        ml_cursor = 0
        trimmed = mm_str[:-1] if mm_str.endswith(";") else mm_str
        for series in trimmed.split(";"):
            if not series:
                continue
            mm_base = "T" if series[0] == "U" else series[0]
            mm_strand = series[1]
            idx = 2
            mods: list[str] = []
            while idx < len(series) and series[idx].isalpha():
                mods.append(series[idx])
                idx += 1
            is_implicit = True
            if idx < len(series) and series[idx] in (".", "?"):
                is_implicit = series[idx] == "."
                idx += 1
            deltas: list[int] = []
            if idx < len(series):
                assert series[idx] == ","
                deltas = [int(x) for x in series[idx + 1 :].split(",")]

            genomic_is_plus = (mm_strand == "+") != is_rev
            called_b = mm_base if mm_strand == "+" else COMP[mm_base]
            active = (mm_base == "N" or called_b == "C") and any(m in mod_codes for m in mods)
            if active and is_implicit:
                if genomic_is_plus:
                    implicit_plus = True
                else:
                    implicit_minus = True

            q_orig = 0
            for skip in deltas:
                rem = skip
                found = -1
                while q_orig < l_seq:
                    if mm_base == "N" or orig_seq[q_orig] == mm_base:
                        if rem == 0:
                            found = q_orig
                            q_orig += 1
                            break
                        rem -= 1
                    q_orig += 1
                assert found >= 0
                if active:
                    q_bam = (l_seq - 1 - found) if is_rev else found
                    for m_i, mod_code in enumerate(mods):
                        if mod_code in mod_codes:
                            probs[q_bam] = min(255, probs[q_bam] + ml_vals[ml_cursor + m_i])
                    if genomic_is_plus:
                        called_plus[q_bam] = True
                    else:
                        called_minus[q_bam] = True
                ml_cursor += len(mods)

        q_bam = 0
        r_pos = pos0
        for len_s, op in CIGAR_RE.findall(cigar):
            op_len = int(len_s)
            if op in ("M", "=", "X"):
                for _ in range(op_len):
                    cp = called_plus[q_bam] or (implicit_plus and seq[q_bam] == "C")
                    cm = called_minus[q_bam] or (implicit_minus and seq[q_bam] == "G")
                    strand = "+" if cp else ("-" if cm else None)
                    if strand is not None:
                        p = probs[q_bam]
                        if p >= 128:
                            counts.setdefault((chrom, r_pos, strand), [0, 0])[0] += 1
                        elif p <= 127:
                            counts.setdefault((chrom, r_pos, strand), [0, 0])[1] += 1
                    q_bam += 1
                    r_pos += 1
            elif op in ("I", "S"):
                q_bam += op_len
            elif op in ("D", "N"):
                r_pos += op_len

    # Index pileup fractions per chromosome (6-decimal ROUND_HALF_EVEN, matching bam-mod-pileup)
    pileup_by_chrom: dict[str, list[tuple[int, int, Fraction]]] = {}
    for (chrom, r_pos, _strand), (mc, uc) in counts.items():
        vc = mc + uc
        if vc < 1:
            continue
        frac_str = format_ratio_6(mc, vc)
        pileup_by_chrom.setdefault(chrom, []).append(
            (r_pos, r_pos + 1, Fraction(Decimal(frac_str)))
        )

    # 2. Load `.chrom.sizes` and expand probes ±25 bp clamped to [0, chrom_len]
    chrom_lens: dict[str, int] = {}
    for ln in genome_path.read_text(encoding="ascii").splitlines():
        if ln:
            c, cl = ln.split("\t")[:2]
            chrom_lens[c] = int(cl)

    # 3. Project pileup values onto slopped probe windows using exact rational threshold >= 0.5
    probe_values: dict[str, float] = {}
    thresh = Fraction(1, 2)
    for ln in probes_path.read_text(encoding="ascii").splitlines():
        if not ln:
            continue
        chrom, s_s, e_s, pname = ln.split("\t")[:4]
        s = max(0, int(s_s) - 25)
        e = min(chrom_lens[chrom], int(e_s) + 25)
        hits = [
            val
            for vs, ve, val in pileup_by_chrom.get(chrom, ())
            if s < ve and vs < e
        ]
        if hits:
            mean_val = sum(hits, Fraction(0)) / len(hits)
            probe_values[pname] = 1.0 if mean_val >= thresh else 0.0

    # 4. Build ordered 1,024-dim feature vector (`missingFeaturePolicy: "zero"`)
    mlp_cfg = next(s["config"] for s in recipe["steps"] if s["id"] == "infer_mlp")
    feature_names: list[str] = mlp_cfg["featureNames"]
    class_labels: list[str] = mlp_cfg["classLabels"]
    vec = [probe_values.get(name, 0.0) for name in feature_names]

    # 5. Parse safetensors & run independent IEEE-754 f64 forward pass
    raw = model_path.read_bytes()
    (hdr_len,) = struct.unpack("<Q", raw[:8])
    hdr = json.loads(raw[8 : 8 + hdr_len].decode("utf-8"))
    payload = raw[8 + hdr_len :]
    tensors: dict[str, tuple[list[int], list[float]]] = {}
    for name, desc in hdr.items():
        if name == "__metadata__":
            continue
        s_off, e_off = desc["data_offsets"]
        count = 1
        for d in desc["shape"]:
            count *= d
        fmt = f"<{count}{'f' if desc['dtype'] == 'F32' else 'd'}"
        tensors[name] = (desc["shape"], list(struct.unpack(fmt, payload[s_off:e_off])))

    cur = list(vec)
    for layer in mlp_cfg["layers"]:
        ltype = layer["type"]
        if ltype == "linear":
            (out_f, in_f), w = tensors[layer["weight"]]
            b = tensors[layer["bias"]][1]
            nxt: list[float] = []
            for o in range(out_f):
                base = o * in_f
                acc = 0.0
                for i in range(in_f):
                    acc += w[base + i] * cur[i]
                nxt.append(acc + b[o])
            cur = nxt
        elif ltype == "layer_norm":
            eps = float(layer.get("eps", 1e-5))
            d = float(len(cur))
            mean = sum(cur) / d
            var = sum((v - mean) * (v - mean) for v in cur) / d
            inv_std = 1.0 / math.sqrt(var + eps)
            w = tensors[layer["weight"]][1]
            b = tensors[layer["bias"]][1]
            cur = [((v - mean) * inv_std) * w[i] + b[i] for i, v in enumerate(cur)]
        elif ltype == "activation" and layer["fn"] == "gelu":
            cur = [0.5 * v * (1.0 + math.erf(v * INV_SQRT_2)) for v in cur]
        else:
            raise ValueError(f"Unsupported layer in reference oracle: {layer}")

    logits = cur
    max_l = max(logits)
    exps = [math.exp(v - max_l) for v in logits]
    denom = sum(exps)
    probs_f64 = [e / denom for e in exps]
    pred_idx = max(range(len(probs_f64)), key=lambda i: probs_f64[i])

    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    return {
        "elapsedMs": round(elapsed_ms, 2),
        "mappedProbeCount": len(probe_values),
        "predictedIndex": pred_idx,
        "predictedLabel": class_labels[pred_idx],
        "probabilities": probs_f64,
        "probabilitiesFormatted": [format_f64_6(p) for p in probs_f64],
        "logitsFormatted": [format_f64_6(v) for v in logits],
    }


def run_proof_point_b(
    out_dir: Path,
    *,
    moonwater_bin: Path,
    samtools_bin: str,
) -> dict[str, Any]:
    inputs_dir = out_dir / "proof_point_b"
    dataset = generate_proof_point_b_dataset(inputs_dir, samtools_bin)
    recipe_path: Path = dataset["recipe"]
    recipe_obj = json.loads(recipe_path.read_text(encoding="utf-8"))

    # 1. Validate recipe structure via `moonwater check-recipe`
    p_check = run_cmd([str(moonwater_bin), "check-recipe", str(recipe_path), "--json"])
    if p_check.returncode != 0:
        raise RuntimeError(
            f"moonwater check-recipe (Proof Point B) failed: {p_check.stderr.decode()}"
        )
    check_json = json.loads(p_check.stdout)
    assert check_json.get("ok") is True and check_json.get("scientificValidation") == "not-provided"

    # 2. Independent Python + `samtools view` reference pipeline
    ref = independent_python_samtools_mlp_reference(
        bam_path=dataset["alignments"],
        probes_path=dataset["probes"],
        genome_path=dataset["genome"],
        model_path=dataset["model"],
        recipe=recipe_obj,
        samtools_bin=samtools_bin,
    )

    # 3. Moonwater single-command DAG + ADR-0008 receipt
    mw_out = inputs_dir / "cli_predictions.json"
    mw_receipt = inputs_dir / "cli_receipt.json"
    t0 = time.perf_counter()
    p_mw = run_cmd(
        [
            str(moonwater_bin),
            "run-recipe",
            str(recipe_path),
            "--input-port",
            f"alignments={dataset['alignments']}",
            "--input-port",
            f"probes={dataset['probes']}",
            "--input-port",
            f"genome={dataset['genome']}",
            "--input-port",
            f"model={dataset['model']}",
            "--output",
            str(mw_out),
            "--receipt",
            str(mw_receipt),
        ]
    )
    mw_elapsed_ms = (time.perf_counter() - t0) * 1000.0
    if p_mw.returncode != 0:
        raise RuntimeError(
            f"moonwater run-recipe (Proof Point B) failed: {p_mw.stderr.decode()}"
        )

    # 4. Offline ADR-0008 receipt verification
    p_verify = run_cmd(
        [
            str(moonwater_bin),
            "verify-receipt",
            str(mw_receipt),
            "--recipe",
            str(recipe_path),
            "--input-port",
            f"alignments={dataset['alignments']}",
            "--input-port",
            f"probes={dataset['probes']}",
            "--input-port",
            f"genome={dataset['genome']}",
            "--input-port",
            f"model={dataset['model']}",
            "--output",
            str(mw_out),
            "--json",
        ]
    )
    if p_verify.returncode != 0:
        raise RuntimeError(
            f"moonwater verify-receipt (Proof Point B) failed: {p_verify.stderr.decode()}"
        )
    verify_json = json.loads(p_verify.stdout)
    assert verify_json.get("verified") is True, f"Receipt failed verification: {verify_json}"

    # 5. Assert 100% identical class prediction & max probability delta <= 1e-6
    preds = json.loads(mw_out.read_bytes())
    assert preds["modelSha256"] == sha256_file(dataset["model"])
    assert preds["inputDim"] == 1024 and preds["outputDim"] == 4
    row = preds["predictions"][0]
    mw_probs = [float(p) for p in row["probabilities"]]
    max_prob_delta = max(
        abs(mw_p - ref_p) for mw_p, ref_p in zip(mw_probs, ref["probabilities"], strict=True)
    )
    assert row["predictedIndex"] == ref["predictedIndex"]
    assert row["predictedLabel"] == ref["predictedLabel"] == dataset["expectedTargetClass"]
    assert max_prob_delta <= 1e-6, f"Probability delta {max_prob_delta} exceeded 1e-6"

    receipt_json = json.loads(mw_receipt.read_bytes())
    return {
        "name": "Proof Point B — Zero-Upload Nanopore Methylation -> Frozen-Model MLP (1,024 probes)",
        "recipePath": str(recipe_path),
        "recipeId": recipe_obj["ref"]["id"],
        "recipeVersion": recipe_obj["ref"]["version"],
        "scientificValidation": "not-provided",
        "modelArchitecture": "1024 -> 64 -> 4 (Linear + LayerNorm + GELU + Linear + Softmax, F32 safetensors)",
        "modelSha256": preds["modelSha256"],
        "probeStats": {
            "totalProbes": 1024,
            "coveredProbes": dataset["coveredProbeCount"],
            "uncoveredProbesZeroFilled": dataset["uncoveredProbeCount"],
            "bamReads": dataset["readCount"],
        },
        "inputs": {
            "alignments": str(dataset["alignments"]),
            "probes": str(dataset["probes"]),
            "genome": str(dataset["genome"]),
            "model": str(dataset["model"]),
        },
        "cliOutputPath": str(mw_out),
        "cliReceiptPath": str(mw_receipt),
        "cliElapsedMs": round(mw_elapsed_ms, 2),
        "cliOutputSha256": receipt_json["output"]["sha256"],
        "cliOutputBytes": receipt_json["output"]["bytes"],
        "receiptVerified": True,
        "reference": {
            "elapsedMs": ref["elapsedMs"],
            "mappedProbeCount": ref["mappedProbeCount"],
            "predictedLabel": ref["predictedLabel"],
            "predictedIndex": ref["predictedIndex"],
            "probabilitiesFormatted": ref["probabilitiesFormatted"],
        },
        "moonwater": {
            "predictedLabel": row["predictedLabel"],
            "predictedIndex": row["predictedIndex"],
            "probabilities": dict(
                zip(preds["classLabels"], row["probabilities"], strict=True)
            ),
            "probabilitiesFormatted": row["probabilities"],
        },
        "classPredictionMatch": True,
        "maxProbabilityDelta": float(f"{max_prob_delta:.12g}"),
    }


def print_summary(report: dict[str, Any]) -> None:
    pa = report["proofPointA"]
    pb = report["proofPointB"]
    print("=" * 78)
    print("Project Moonwater — End-to-End Genomics Proof Points (Native CLI)")
    print("Notice: Research & Component Conformance Demo ONLY (scientificValidation: not-provided)")
    print("=" * 78)

    print("\n[Proof Point A] Clinical Panel BAM + VCF QC (moonwater.clinical-panel-bam-vcf-qc@1.0.0)")
    print(
        f"  Legacy Unix Stack : {pa['legacy']['subprocesses']} subprocesses, "
        f"{pa['legacy']['tempFileCount']} temp files, {pa['legacy']['elapsedMs']:.2f} ms"
    )
    print(
        f"  Moonwater CLI DAG : 1 command, 0 temp files, {pa['cliElapsedMs']:.2f} ms "
        f"(ADR-0008 receipt verified)"
    )
    pd = pa["moonwater"]["panel_depth"]
    vq = pa["moonwater"]["variant_qc"]
    thresh_s = ", ".join(
        f">={t['depth']}x:{t['basesAtLeast']}/{pd['totalTargetBases']} ({t['fractionAtLeast']})"
        for t in pd["thresholds"]
    )
    print(
        f"  panel_depth parity: EXACT MATCH — {pd['targetCount']} merged exons, "
        f"{pd['totalTargetBases']} bp, mean={pd['meanDepth']}x | {thresh_s}"
    )
    print(
        f"  variant_qc parity : EXACT MATCH — {vq['recordCount']} PASS on-target variants "
        f"(SNPs={vq['snpCount']} [Ts={vq['tsCount']}/Tv={vq['tvCount']}], "
        f"indels={vq['indelCount']}, MNPs={vq['mnpCount']})"
    )
    print(
        "  Traps verified    : (1) default `bcftools view -T` dropped exon-boundary deletion "
        f"({pa['legacy']['traps']['defaultBcftoolsT_recordCount']} vs {vq['recordCount']}); "
        "Moonwater kept it via REF-span overlap."
    )
    print(
        "                      (2) Ensembl vs UCSC mismatch: `bcftools view -R` exited 0 with "
        f"{pa['legacy']['traps']['ensemblMismatchBcftoolsR_records']} records; "
        f"Moonwater failed closed with exit {pa['moonwater']['contigMismatchGuardrail']['exitCode']} "
        f"(`{pa['moonwater']['contigMismatchGuardrail']['errorKind']}`, 0 stdout bytes)."
    )

    if report.get("proofPointAGiab"):
        g = report["proofPointAGiab"]
        gv = g["variant_qc"]
        print(f"\n[Proof Point A — Real Public Corpus] {g['dataset']}")
        print(
            f"  Exact Parity      : YES — {gv['recordCount']} PASS on-target variants "
            f"(SNPs={gv['snpCount']} [Ts={gv['tsCount']}/Tv={gv['tvCount']}], "
            f"indels={gv['indelCount']}, MNPs={gv['mnpCount']}) | "
            f"Legacy {g['legacyElapsedMs']:.2f} ms vs Moonwater {g['moonwaterElapsedMs']:.2f} ms "
            "| ADR-0008 receipt verified"
        )

    print("\n[Proof Point B] Zero-Upload Nanopore Methylation -> Frozen-Model MLP (1,024 CpG probes)")
    print(f"  Model             : {pb['modelArchitecture']} (synthetic demo weights)")
    print(f"  Model SHA-256     : {pb['modelSha256']}")
    print(
        f"  Probes / BAM      : {pb['probeStats']['coveredProbes']}/{pb['probeStats']['totalProbes']} "
        f"covered ({pb['probeStats']['uncoveredProbesZeroFilled']} zero-filled), "
        f"{pb['probeStats']['bamReads']} BAM reads across chr1..chr22"
    )
    print(
        f"  Reference Python  : predicted={pb['reference']['predictedLabel']} "
        f"({pb['reference']['elapsedMs']:.2f} ms)"
    )
    print(
        f"  Moonwater CLI DAG : predicted={pb['moonwater']['predictedLabel']} "
        f"({pb['cliElapsedMs']:.2f} ms, ADR-0008 receipt verified)"
    )
    probs_s = ", ".join(
        f"{lbl}={p}" for lbl, p in pb["moonwater"]["probabilities"].items()
    )
    print(f"  Class probs       : {probs_s}")
    print(
        f"  Parity check      : 100% class match, max |delta P| = {pb['maxProbabilityDelta']:.2e} "
        "(<= 1e-6)"
    )
    print("\nALL PROOF POINT CHECKS PASSED.")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run Project Moonwater End-to-End Genomics Proof Points A & B."
    )
    parser.add_argument(
        "--moonwater-bin",
        default=None,
        help="Path to native `moonwater` CLI binary (default: auto-detect target/debug/moonwater).",
    )
    parser.add_argument(
        "--out-dir",
        default=None,
        help="Persist generated inputs, CLI outputs, receipts, and manifest.json in this directory.",
    )
    parser.add_argument(
        "--json",
        dest="json_path",
        default=None,
        help="Optional path to write full JSON summary report.",
    )
    parser.add_argument(
        "--giab-dir",
        default=None,
        help=(
            "Optional directory containing downloaded NIST GIAB HG002 CMRG files "
            "(`giab_hg002_cmrg.vcf` and `giab_hg002_cmrg.bed` from "
            "validation/differential/fetch_public_corpus.py)."
        ),
    )
    args = parser.parse_args(argv)

    moonwater_bin = resolve_moonwater_bin(args.moonwater_bin)
    bedtools_bin = require_tool("bedtools")
    samtools_bin = require_tool("samtools")
    bcftools_bin = require_tool("bcftools")
    bgzip_bin = require_tool("bgzip")

    cleanup_tmp: tempfile.TemporaryDirectory[str] | None = None
    if args.out_dir:
        work_dir = Path(args.out_dir).resolve()
        work_dir.mkdir(parents=True, exist_ok=True)
    else:
        cleanup_tmp = tempfile.TemporaryDirectory(prefix="mw-proof-point-")
        work_dir = Path(cleanup_tmp.name)

    try:
        report_a = run_proof_point_a(
            work_dir,
            moonwater_bin=moonwater_bin,
            bedtools_bin=bedtools_bin,
            samtools_bin=samtools_bin,
            bcftools_bin=bcftools_bin,
            bgzip_bin=bgzip_bin,
        )
        report_b = run_proof_point_b(
            work_dir,
            moonwater_bin=moonwater_bin,
            samtools_bin=samtools_bin,
        )
        giab_report: dict[str, Any] | None = None
        if args.giab_dir:
            giab_report = run_proof_point_a_giab(
                Path(args.giab_dir).resolve(),
                moonwater_bin=moonwater_bin,
                bedtools_bin=bedtools_bin,
                bcftools_bin=bcftools_bin,
                bgzip_bin=bgzip_bin,
            )

        report: dict[str, Any] = {
            "schemaVersion": "moonwater.proof-point/v1",
            "scientificValidation": "not-provided",
            "moonwaterBin": str(moonwater_bin),
            "workDir": str(work_dir),
            "proofPointA": report_a,
            "proofPointB": report_b,
        }
        if giab_report is not None:
            report["proofPointAGiab"] = giab_report

        if args.out_dir:
            (work_dir / "manifest.json").write_text(
                json.dumps(report, indent=2) + "\n", encoding="utf-8"
            )
        if args.json_path:
            jp = Path(args.json_path)
            jp.parent.mkdir(parents=True, exist_ok=True)
            jp.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

        print_summary(report)
        return 0
    finally:
        if cleanup_tmp is not None:
            cleanup_tmp.cleanup()


if __name__ == "__main__":
    raise SystemExit(main())
