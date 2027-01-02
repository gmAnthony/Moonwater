#!/usr/bin/env python3
"""Reproducible, zero-dependency benchmark harness for Project Moonwater.

Measures representative synthetic FASTA/FASTQ, paired-end FASTQ (R1/R2), BED3+/BED6, VCF 4.2, GFF3, BGZF/gzip, and SAMv1 BAM workloads across:
  - Native release binaries (`moonwater-bam-allele-counts`, `moonwater-bam-depth`,
    `moonwater-bam-mod-pileup`, `moonwater-bam-stats`, `moonwater-bed-complement`,
    `moonwater-bed-intersect`, `moonwater-bed-map`, `moonwater-bed-merge`,
    `moonwater-bed-nuc`, `moonwater-bed-sample`, `moonwater-bed-slop`,
    `moonwater-bed-stats`, `moonwater-bed-windows`, `moonwater-bgzf-compress`,
    `moonwater-chrom-rename`, `moonwater-fastq-pair-check`, `moonwater-gff-stats`,
    `moonwater-gff-to-bed`, `moonwater-gzip-decompress`, `moonwater-mlp-infer`,
    `moonwater-redact`, `moonwater-seq-detect`, `moonwater-seq-filter`, `moonwater-seq-kmer`,
    `moonwater-seq-qual`, `moonwater-seq-revcomp`, `moonwater-seq-stats`,
    `moonwater-seq-trim`, `moonwater-vcf-bed-intersect`, `moonwater-vcf-concordance`,
    `moonwater-vcf-filter`, `moonwater-vcf-normalize`, `moonwater-vcf-stats`,
    and `moonwater run-recipe`)
  - ADR-0005 recipe execution comparisons (`moonwater run-recipe` bounded edge pipes
    vs. sequential temp-file stages vs. multi-process OS pipes)
  - ADR-0009 single-pass 1->3 fan-out comparison (`moonwater run-recipe recipes/fastq-qc-bundle.json`
    vs. 3 separate sequential `seq-filter | {seq-stats, seq-qual, seq-kmer}` passes)
  - ADR-0011 multi-port DAG recipes (`recipes/clinical-panel-vcf-qc.json`,
    `recipes/gff-exon-panel-vcf-stats.json`)
  - WebAssembly `moonwater-abi-v1` and `moonwater-abi-v2` modules via Node.js
    (`benchmarks/wasm_bench.mjs`), separating cold compilation, host-to-WASM copy,
    pure execution, and output copy
  - Optional reference baselines (`--compare-references`: Python stdlib + `seqkit -j 1` if installed)

Records full Constitution Article 9 provenance (machine, CPU, RAM, OS, rustc,
build settings, repetitions, median + IQR variability, peak RSS, and binary/WASM
artifact sizes) and generates catalog-compatible `Benchmark` JSON snippets.

Usage:
  python3 benchmarks/run_benchmarks.py --preset quick
  python3 benchmarks/run_benchmarks.py --preset standard --out benchmarks/results/local.json
  python3 benchmarks/run_benchmarks.py --preset standard --native-opt-level 3 --compare-references
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import math
import os
import platform
import random
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
WASM_BENCH_SCRIPT = Path(__file__).resolve().parent / "wasm_bench.mjs"

PRESETS: dict[str, dict[str, int]] = {
    "quick": {
        "fastq_reads": 10_000,
        "fasta_contigs": 400,
        "kmer_skewed_reads": 4_000,
        "bed_intervals": 50_000,
        "vcf_records": 25_000,
        "gff_records": 25_000,
        "bam_records": 10_000,
        "wasm_fastq_reads": 5_000,
        "wasm_fasta_contigs": 250,
        "wasm_kmer_skewed_reads": 2_500,
        "wasm_bed_intervals": 25_000,
        "wasm_vcf_records": 10_000,
        "wasm_gff_records": 10_000,
        "wasm_bam_records": 5_000,
        "warmup": 1,
        "wasm_warmup": 3,
        "reps": 5,
    },
    "standard": {
        "fastq_reads": 250_000,
        "fasta_contigs": 5_000,
        "kmer_skewed_reads": 25_000,
        "bed_intervals": 500_000,
        "vcf_records": 250_000,
        "gff_records": 250_000,
        "bam_records": 50_000,
        "wasm_fastq_reads": 30_000,
        "wasm_fasta_contigs": 1_000,
        "wasm_kmer_skewed_reads": 8_000,
        "wasm_bed_intervals": 100_000,
        "wasm_vcf_records": 50_000,
        "wasm_gff_records": 50_000,
        "wasm_bam_records": 15_000,
        "warmup": 1,
        "wasm_warmup": 3,
        "reps": 7,
    },
    "large": {
        "fastq_reads": 1_000_000,
        "fasta_contigs": 20_000,
        "kmer_skewed_reads": 80_000,
        "bed_intervals": 2_000_000,
        "vcf_records": 1_000_000,
        "gff_records": 1_000_000,
        "bam_records": 200_000,
        "wasm_fastq_reads": 50_000,
        "wasm_fasta_contigs": 1_500,
        "wasm_kmer_skewed_reads": 10_000,
        "wasm_bed_intervals": 200_000,
        "wasm_vcf_records": 100_000,
        "wasm_gff_records": 100_000,
        "wasm_bam_records": 25_000,
        "warmup": 1,
        "wasm_warmup": 3,
        "reps": 7,
    },
}


# ---------------------------------------------------------------------------
# Deterministic synthetic workload generation (zero external dependencies)
# ---------------------------------------------------------------------------

def _build_sequence_pool(rng: random.Random, pool_len: int = 262_144) -> bytes:
    """Create a deterministic pool of realistic DNA bases (~1% N, mixed case)."""
    alphabet = (
        b"ACGTACGTACGTACGTACGTACGTACGTACGT"
        b"acgtacgtacgtacgt"
        b"N"
    )
    pool = bytearray(pool_len)
    n = len(alphabet)
    for i in range(pool_len):
        pool[i] = alphabet[rng.randrange(n)]
    return bytes(pool)


def _build_qual_pool(rng: random.Random, pool_len: int = 262_144) -> bytes:
    """Create a deterministic pool of Phred+33 ASCII quality bytes ('!'..'I')."""
    pool = bytearray(pool_len)
    for i in range(pool_len):
        pool[i] = 33 + rng.randrange(41)  # Q0..Q40
    return bytes(pool)


def generate_fastq(path: Path, num_reads: int, seed: int) -> dict[str, int]:
    """Generate deterministic Illumina-like 4-line FASTQ (mostly 150 bp, ~15% shorter)."""
    rng = random.Random(seed)
    seq_pool = _build_sequence_pool(rng)
    qual_pool = _build_qual_pool(rng)
    pool_mask = len(seq_pool) - 1024

    total_bases = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for idx in range(num_reads):
            # 85% 150 bp reads, 15% shorter (60..135 bp) so length filters drop records.
            length = 150 if (idx % 20) >= 3 else 60 + ((idx * 17) % 76)
            off = rng.randrange(pool_mask)
            seq = seq_pool[off : off + length]
            qual = qual_pool[off : off + length]
            chunks.append(f"@read_{idx:07d}\n".encode("ascii"))
            chunks.append(seq)
            chunks.append(b"\n+\n")
            chunks.append(qual)
            chunks.append(b"\n")
            total_bases += length
            if len(chunks) >= 5_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {"records": num_reads, "bases": total_bases, "bytes": path.stat().st_size}


def generate_paired_fastq(
    r1_path: Path,
    r2_path: Path,
    num_pairs: int,
    seed: int,
) -> dict[str, int]:
    """Generate deterministic synchronized paired-end R1/R2 4-line FASTQ streams.

    Alternates modern Illumina Casava 1.8+ headers (`@INST:... 1:N:0:ATCG` / `2:N:0:ATCG`)
    and legacy `/1` & `/2` mate-suffix headers while reusing the standard sequence and
    Phred+33 quality pools.
    """
    rng = random.Random(seed)
    seq_pool = _build_sequence_pool(rng)
    qual_pool = _build_qual_pool(rng)
    pool_mask = len(seq_pool) - 1024

    r1_bases = 0
    r2_bases = 0
    with (
        r1_path.open("wb", buffering=1024 * 1024) as fh1,
        r2_path.open("wb", buffering=1024 * 1024) as fh2,
    ):
        chunks1: list[bytes] = []
        chunks2: list[bytes] = []
        for idx in range(num_pairs):
            len1 = 150 if (idx % 20) >= 3 else 75 + ((idx * 17) % 61)
            len2 = 150 if ((idx + 7) % 20) >= 3 else 75 + ((idx * 13) % 61)
            off1 = rng.randrange(pool_mask)
            off2 = rng.randrange(pool_mask)
            if (idx & 1) == 0:
                hdr1 = f"@INST:1:FC:1:1101:{idx:07d}:1000 1:N:0:ATCG\n".encode("ascii")
                hdr2 = f"@INST:1:FC:1:1101:{idx:07d}:1000 2:N:0:ATCG\n".encode("ascii")
            else:
                hdr1 = f"@pair_{idx:07d}/1\n".encode("ascii")
                hdr2 = f"@pair_{idx:07d}/2\n".encode("ascii")
            chunks1.extend((
                hdr1,
                seq_pool[off1 : off1 + len1],
                b"\n+\n",
                qual_pool[off1 : off1 + len1],
                b"\n",
            ))
            chunks2.extend((
                hdr2,
                seq_pool[off2 : off2 + len2],
                b"\n+\n",
                qual_pool[off2 : off2 + len2],
                b"\n",
            ))
            r1_bases += len1
            r2_bases += len2
            if len(chunks1) >= 5_000:
                fh1.write(b"".join(chunks1))
                fh2.write(b"".join(chunks2))
                chunks1.clear()
                chunks2.clear()
        if chunks1:
            fh1.write(b"".join(chunks1))
            fh2.write(b"".join(chunks2))

    r1_bytes = r1_path.stat().st_size
    r2_bytes = r2_path.stat().st_size
    return {
        "records": num_pairs,
        "bases": r1_bases + r2_bases,
        "bytes": r1_bytes + r2_bytes,
        "r1Bytes": r1_bytes,
        "r2Bytes": r2_bytes,
        "r1Bases": r1_bases,
        "r2Bases": r2_bases,
    }


def generate_skewed_fastq(path: Path, num_reads: int, seed: int) -> dict[str, int]:
    """Generate 150 bp FASTQ reads with ~1% point mutations for a realistic skewed k-mer spectrum.

    Combines high-copy template 21-mers (from a 64 KiB pool) with many unique
    singleton sequencing-error 21-mers so hash tables experience realistic load
    and cache churn rather than a small uniform template set.
    """
    rng = random.Random(seed)
    seq_pool = _build_sequence_pool(rng, pool_len=65_536)
    qual_pool = _build_qual_pool(rng, pool_len=65_536)
    pool_mask = len(seq_pool) - 256
    alt_bases = b"ACGT"

    total_bases = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for idx in range(num_reads):
            length = 150
            off = rng.randrange(pool_mask)
            seq = bytearray(seq_pool[off : off + length])
            # Inject 1–2 point substitutions (~1% error rate) to produce singleton 21-mers.
            for _ in range(1 + (idx & 1)):
                pos = rng.randrange(length)
                orig = seq[pos]
                new_b = alt_bases[rng.randrange(4)]
                if new_b == orig:
                    new_b = alt_bases[(alt_bases.index(new_b) + 1) & 3]
                seq[pos] = new_b
            qual = qual_pool[off : off + length]
            chunks.append(f"@sread_{idx:07d}\n".encode("ascii"))
            chunks.append(bytes(seq))
            chunks.append(b"\n+\n")
            chunks.append(qual)
            chunks.append(b"\n")
            total_bases += length
            if len(chunks) >= 5_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {"records": num_reads, "bases": total_bases, "bytes": path.stat().st_size}


def generate_fasta(path: Path, num_contigs: int, seed: int, wrap: int = 80) -> dict[str, int]:
    """Generate deterministic assembly-like FASTA (lengths 500 bp .. 20 kb, 80-col wrapped)."""
    rng = random.Random(seed)
    seq_pool = _build_sequence_pool(rng)
    pool_mask = len(seq_pool) - 25_000

    total_bases = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for idx in range(num_contigs):
            # Skewed length distribution (short, medium, and long contigs).
            bucket = idx % 10
            if bucket < 5:
                length = 500 + rng.randrange(2_500)
            elif bucket < 8:
                length = 3_000 + rng.randrange(9_000)
            else:
                length = 12_000 + rng.randrange(8_000)
            off = rng.randrange(pool_mask)
            seq = seq_pool[off : off + length]
            chunks.append(f">contig_{idx:06d} len={length}\n".encode("ascii"))
            for pos in range(0, length, wrap):
                chunks.append(seq[pos : pos + wrap])
                chunks.append(b"\n")
            total_bases += length
            if len(chunks) >= 4_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {"records": num_contigs, "bases": total_bases, "bytes": path.stat().st_size}


def generate_bed_pair(
    unsorted_path: Path,
    sorted_path: Path,
    num_intervals: int,
    seed: int,
) -> tuple[dict[str, int], dict[str, int]]:
    """Generate deterministic multi-chromosome clustered BED3 intervals in both unsorted and sorted order.

    Uses 24 human-like chromosomes (chr1..chr22, chrX, chrY) with hotspot clusters
    so ~35–50% of intervals overlap or touch and exercise actual interval merging.
    """
    rng = random.Random(seed)
    chroms = [f"chr{i}" for i in range(1, 23)] + ["chrX", "chrY"]
    num_chroms = len(chroms)

    # Create clustered hotspot centers per chromosome so overlaps occur naturally.
    hotspots_per_chrom = max(50, num_intervals // (num_chroms * 4))
    hotspots = [
        [rng.randrange(0, 50_000_000) for _ in range(hotspots_per_chrom)]
        for _ in range(num_chroms)
    ]

    intervals: list[tuple[str, int, int]] = []
    total_span = 0
    for idx in range(num_intervals):
        c_idx = idx % num_chroms
        chrom = chroms[c_idx]
        if (idx & 3) != 0:
            # 75% drawn around hotspot centers (overlapping/book-ended clusters).
            center = hotspots[c_idx][rng.randrange(hotspots_per_chrom)]
            start = max(0, center + rng.randrange(-400, 400))
        else:
            # 25% sparse background intervals.
            start = rng.randrange(0, 50_000_000)
        length = 50 + rng.randrange(1_950)
        end = start + length
        intervals.append((chrom, start, end))
        total_span += length

    rng.shuffle(intervals)
    with unsorted_path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for chrom, start, end in intervals:
            chunks.append(f"{chrom}\t{start}\t{end}\n".encode("ascii"))
            if len(chunks) >= 10_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    intervals.sort()
    with sorted_path.open("wb", buffering=1024 * 1024) as fh:
        chunks = []
        for chrom, start, end in intervals:
            chunks.append(f"{chrom}\t{start}\t{end}\n".encode("ascii"))
            if len(chunks) >= 10_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    unsorted_meta = {
        "records": num_intervals,
        "bases": total_span,
        "bytes": unsorted_path.stat().st_size,
    }
    sorted_meta = {
        "records": num_intervals,
        "bases": total_span,
        "bytes": sorted_path.stat().st_size,
    }
    return unsorted_meta, sorted_meta


def generate_streaming_fasta(
    path: Path,
    num_contigs: int,
    seed: int,
    wrap: int = 80,
) -> dict[str, int]:
    """Generate assembly-like FASTA where ~75% of contigs have <=2 N bases.

    Designed for the curated 3-step ``filter-revcomp-stats`` recipe
    (``minLength=5, maxNBases=2``) so multi-megabyte data genuinely flows
    through all three stages (filter -> revcomp -> stats) while still
    exercising record filtering (~25% dropped).
    """
    rng = random.Random(seed)
    acgt_alphabet = b"ACGTACGTACGTACGTacgtacgt"
    pool_len = 262_144
    n_alpha = len(acgt_alphabet)
    pool = bytes(acgt_alphabet[rng.randrange(n_alpha)] for _ in range(pool_len))
    pool_mask = pool_len - 25_000

    total_bases = 0
    passing_records = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for idx in range(num_contigs):
            bucket = idx % 10
            if bucket < 5:
                length = 500 + rng.randrange(2_500)
            elif bucket < 8:
                length = 3_000 + rng.randrange(9_000)
            else:
                length = 12_000 + rng.randrange(8_000)
            off = rng.randrange(pool_mask)
            seq = bytearray(pool[off : off + length])
            if (idx & 3) == 0:
                # 25% of contigs contain 4..7 N bases and are dropped by maxNBases=2.
                n_count = 4 + (idx % 4)
            else:
                # 75% of contigs contain 0..2 N bases and stream through revcomp -> stats.
                n_count = idx % 3
                passing_records += 1
            for k in range(n_count):
                seq[(k * 97 + idx * 13) % length] = ord("N")
            seq_bytes = bytes(seq)
            chunks.append(f">scontig_{idx:06d} len={length}\n".encode("ascii"))
            for pos in range(0, length, wrap):
                chunks.append(seq_bytes[pos : pos + wrap])
                chunks.append(b"\n")
            total_bases += length
            if len(chunks) >= 4_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {
        "records": num_contigs,
        "passingRecords": passing_records,
        "bases": total_bases,
        "bytes": path.stat().st_size,
    }


def generate_vcf(
    path: Path,
    num_records: int,
    seed: int,
    num_samples: int = 4,
) -> dict[str, int]:
    """Generate deterministic multi-chromosome, multi-sample VCF 4.2 workload.

    Exercises every classification path in ``specs/tools/vcf-stats-v1.md``:
    biallelic SNPs (~2:1 Ti/Tv, with occasional lowercase alleles), indels,
    MNPs, multiallelic sites (including spanning deletion ``*`` and symbolic
    ``<DEL>``), non-variant ``.`` / symbolic / IUPAC alleles, and ``PASS`` vs.
    ``LowQual`` / ``.`` filters across 24 human-like chromosomes.
    """
    rng = random.Random(seed)
    chroms = [f"chr{i}" for i in range(1, 23)] + ["chrX", "chrY"]
    num_chroms = len(chroms)
    positions = [10_000 + rng.randrange(500) for _ in range(num_chroms)]

    # 20-entry cycle: 8 Ts SNPs, 4 Tv SNPs, 4 indels, 1 MNP, 2 multiallelic, 1 other.
    variant_templates: list[tuple[str, str, int]] = [
        ("A", "G", 1),        # Ts
        ("C", "T", 1),        # Ts
        ("G", "A", 1),        # Ts
        ("T", "C", 1),        # Ts
        ("A", "G", 1),        # Ts
        ("c", "t", 1),        # Ts (lowercase)
        ("G", "A", 1),        # Ts
        ("T", "C", 1),        # Ts
        ("A", "C", 1),        # Tv
        ("A", "T", 1),        # Tv
        ("G", "C", 1),        # Tv
        ("G", "T", 1),        # Tv
        ("A", "ACG", 1),      # Indel (ins)
        ("ATGCA", "A", 1),    # Indel (del)
        ("C", "CT", 1),       # Indel (ins)
        ("GTT", "G", 1),      # Indel (del)
        ("AC", "GT", 1),      # MNP
        ("A", "G,T", 2),      # Multiallelic (Ts + Tv)
        ("AT", "A,ATT,*", 3), # Multiallelic (2 indels + spanning deletion)
        ("G", "<DEL>", 1),    # Other (symbolic; rotated below with '.' and IUPAC)
    ]
    other_variants: list[tuple[str, str, int]] = [
        ("G", "<DEL>", 1),
        ("A", ".", 1),
        ("N", "A", 1),
        ("C", "C", 1),
    ]
    gt_pool = ("0/0", "0/1", "1/1", "0|1", "./.")
    sample_cols = "\t".join(f"S{i}" for i in range(1, num_samples + 1))

    header = (
        "##fileformat=VCFv4.2\n"
        '##FILTER=<ID=LowQual,Description="Low quality">\n'
        '##INFO=<ID=DP,Number=1,Type=Integer,Description="Total Depth">\n'
        '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">\n'
        f"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\t{sample_cols}\n"
    ).encode("ascii")

    total_alt_alleles = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        fh.write(header)
        chunks: list[bytes] = []
        for idx in range(num_records):
            c_idx = idx % num_chroms
            positions[c_idx] += 10 + (idx % 250)
            pos = positions[c_idx]

            slot = (idx + rng.randrange(3)) % 20
            if slot == 19:
                ref, alt, n_alts = other_variants[(idx // 20) & 3]
            else:
                ref, alt, n_alts = variant_templates[slot]
            total_alt_alleles += n_alts

            rem20 = idx % 20
            if rem20 < 17:
                flt = "PASS"
                qual = "60"
            elif rem20 < 19:
                flt = "LowQual"
                qual = "18"
            else:
                flt = "."
                qual = "."

            gt_base = idx % len(gt_pool)
            gts = "\t".join(gt_pool[(gt_base + s) % len(gt_pool)] for s in range(num_samples))
            chunks.append(
                f"{chroms[c_idx]}\t{pos}\t.\t{ref}\t{alt}\t{qual}\t{flt}\tDP={20 + (idx % 80)}\tGT\t{gts}\n".encode(
                    "ascii"
                )
            )
            if len(chunks) >= 8_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {
        "records": num_records,
        "bases": total_alt_alleles,
        "samples": num_samples,
        "bytes": path.stat().st_size,
    }


def generate_bed_target(
    path: Path,
    num_intervals: int,
    seed: int,
    *,
    a_seed: int,
    a_num_intervals: int,
) -> dict[str, int]:
    """Generate an unsorted multi-chromosome BED3 target/mask stream for `bed-intersect`.

    Draws half of its intervals around the same deterministic hotspot centers as
    `generate_bed_pair(..., a_num_intervals, a_seed)` and half across background
    coordinates so `intersect`, `keep-a`, and `exclude-a` exercise realistic
    partial overlaps (~35-55% overlap rate) across all 24 chromosomes.
    """
    chroms = [f"chr{i}" for i in range(1, 23)] + ["chrX", "chrY"]
    num_chroms = len(chroms)

    a_rng = random.Random(a_seed)
    hotspots_per_chrom = max(50, a_num_intervals // (num_chroms * 4))
    hotspots = [
        [a_rng.randrange(0, 50_000_000) for _ in range(hotspots_per_chrom)]
        for _ in range(num_chroms)
    ]

    rng = random.Random(seed)
    intervals: list[tuple[str, int, int]] = []
    total_span = 0
    for idx in range(num_intervals):
        c_idx = idx % num_chroms
        chrom = chroms[c_idx]
        if (idx & 1) == 0:
            center = hotspots[c_idx][rng.randrange(hotspots_per_chrom)]
            start = max(0, center + rng.randrange(-600, 600))
            length = 200 + rng.randrange(2_800)
        else:
            start = rng.randrange(0, 50_000_000)
            length = 100 + rng.randrange(3_000)
        end = start + length
        intervals.append((chrom, start, end))
        total_span += length

    rng.shuffle(intervals)
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for chrom, start, end in intervals:
            chunks.append(f"{chrom}\t{start}\t{end}\n".encode("ascii"))
            if len(chunks) >= 10_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {
        "records": num_intervals,
        "bases": total_span,
        "bytes": path.stat().st_size,
    }


def generate_vcf_panel_bed(
    path: Path,
    num_vcf_records: int,
    seed: int,
) -> dict[str, int]:
    """Generate an unsorted BED3 clinical-panel / target mask aligned to `generate_vcf`.

    Covers ~40% of the synthetic VCF coordinate span across all 24 chromosomes
    (`chr1..chr22, chrX, chrY`) with occasional overlapping/adjacent exons so
    `vcf-bed-intersect` `keep` and `exclude` modes exercise realistic filtering
    and BED merging without triggering `chrom_naming_mismatch`.
    """
    rng = random.Random(seed)
    chroms = [f"chr{i}" for i in range(1, 23)] + ["chrX", "chrY"]
    num_chroms = len(chroms)
    per_chrom_vcf = max(1, num_vcf_records // num_chroms)
    approx_span = max(5_000, per_chrom_vcf * 140)
    intervals_per_chrom = max(20, per_chrom_vcf // 6)

    intervals: list[tuple[str, int, int]] = []
    total_span = 0
    step = max(400, approx_span // intervals_per_chrom)
    for chrom in chroms:
        cursor = 10_000
        for _ in range(intervals_per_chrom):
            start = max(0, cursor + rng.randrange(-120, 120))
            length = max(120, int(step * 0.42) + rng.randrange(0, max(50, step // 4)))
            end = start + length
            intervals.append((chrom, start, end))
            total_span += length
            cursor += step

    rng.shuffle(intervals)
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for chrom, start, end in intervals:
            chunks.append(f"{chrom}\t{start}\t{end}\n".encode("ascii"))
            if len(chunks) >= 10_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {
        "records": len(intervals),
        "bases": total_span,
        "bytes": path.stat().st_size,
    }


def generate_chrom_sizes(path: Path, chrom_length: int = 60_000_000) -> dict[str, int]:
    """Generate a deterministic 24-chromosome UCSC `.chrom.sizes` table matching BED/VCF workloads.

    Every chromosome length (default 60,000,000 bp) strictly exceeds all synthetic
    interval end coordinates in `generate_bed_pair` and `generate_bed6_stranded`.
    """
    chroms = [f"chr{i}" for i in range(1, 23)] + ["chrX", "chrY"]
    payload = "".join(f"{c}\t{chrom_length}\n" for c in chroms).encode("ascii")
    path.write_bytes(payload)
    return {
        "records": len(chroms),
        "bases": len(chroms) * chrom_length,
        "bytes": len(payload),
    }


def generate_bed6_stranded(
    path: Path,
    num_intervals: int,
    seed: int,
    chrom_length: int = 60_000_000,
) -> dict[str, int]:
    """Generate deterministic unsorted 24-chromosome BED6 intervals with +/- strands for `bed-slop`.

    Includes ~5% intervals near coordinate 0 and ~5% near `chrom_length` so clamping
    at both chromosome boundaries and strand-aware 5'/3' swapping are exercised.
    """
    rng = random.Random(seed)
    chroms = [f"chr{i}" for i in range(1, 23)] + ["chrX", "chrY"]
    num_chroms = len(chroms)

    rows: list[tuple[str, int, int, int, str]] = []
    total_span = 0
    for idx in range(num_intervals):
        chrom = chroms[idx % num_chroms]
        length = 50 + rng.randrange(950)
        rem20 = idx % 20
        if rem20 == 0:
            start = rng.randrange(0, 80)
        elif rem20 == 1:
            start = chrom_length - length - rng.randrange(1, 120)
        else:
            start = rng.randrange(1_000, 50_000_000)
        end = start + length
        strand = "+" if (idx & 1) == 0 else "-"
        rows.append((chrom, start, end, idx, strand))
        total_span += length

    rng.shuffle(rows)
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for chrom, start, end, fid, strand in rows:
            chunks.append(
                f"{chrom}\t{start}\t{end}\tfeat_{fid:07d}\t100\t{strand}\n".encode("ascii")
            )
            if len(chunks) >= 10_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {
        "records": num_intervals,
        "bases": total_span,
        "bytes": path.stat().st_size,
    }


def generate_trimmable_fastq(
    path: Path,
    num_reads: int,
    seed: int,
    adapter: bytes = b"AGATCGGAAG",
) -> dict[str, int]:
    """Generate deterministic 150 bp Phred+33 FASTQ exercising `seq-trim` adapter + Mott stages.

    Mixes full 3' adapter occurrences (~20%), partial 5..9 bp 3' suffix overlaps (~20%),
    low-quality 3' tails with occasional high-Q tip bases (~30%, exercising global argmax
    Mott), and clean high-quality reads (~30%).
    """
    rng = random.Random(seed)
    seq_pool = _build_sequence_pool(rng)
    pool_mask = len(seq_pool) - 512
    high_q = bytes(61 + rng.randrange(13) for _ in range(65_536))  # Q28..Q40 ('='..'I')
    low_q = bytes(35 + rng.randrange(11) for _ in range(65_536))   # Q2..Q12 ('#'..'-')
    q_mask = len(high_q) - 256

    total_bases = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for idx in range(num_reads):
            length = 150
            off = rng.randrange(pool_mask)
            qoff = rng.randrange(q_mask)
            seq = bytearray(seq_pool[off : off + length])
            qual = bytearray(high_q[qoff : qoff + length])
            bucket = idx % 10
            if bucket < 2:
                # Full 3' adapter starting around position 110..130.
                pos = 110 + (idx % 21)
                seq[pos : pos + len(adapter)] = adapter
            elif bucket < 4:
                # Exact partial 3' suffix-prefix overlap of length 5..9 bp.
                ov = 5 + (idx % 5)
                seq[length - ov : length] = adapter[:ov]
            elif bucket < 7:
                # Low-quality 3' tail (20..50 bp) with a high-Q tip base every other read.
                tail = 20 + (idx % 31)
                qual[length - tail : length] = low_q[qoff : qoff + tail]
                if (idx & 1) == 0:
                    qual[-1] = ord("I")
            chunks.append(f"@tread_{idx:07d}\n".encode("ascii"))
            chunks.append(bytes(seq))
            chunks.append(b"\n+\n")
            chunks.append(bytes(qual))
            chunks.append(b"\n")
            total_bases += length
            if len(chunks) >= 5_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {"records": num_reads, "bases": total_bases, "bytes": path.stat().st_size}


def generate_vcf_normalize_workload(
    ref_path: Path,
    vcf_path: Path,
    num_records: int,
    seed: int,
    contig_len: int = 262_144,
) -> tuple[dict[str, int], dict[str, int]]:
    """Generate a deterministic 4-contig repeat-rich FASTA reference and matching VCF 4.2.

    Every VCF record's REF matches `reference[CHROM][POS-1 ..]` verbatim so
    `refMismatchPolicy="reject"` succeeds while exercising SNPs, right-padded
    indels, homopolymer/tandem-repeat left-alignment, padded MNPs, multiallelic
    sites, lowercase alleles, and symbolic `<DEL>` pass-through.
    """
    rng = random.Random(seed)
    chroms = ("chr1", "chr2", "chr3", "chr4")
    bases = "ACGT"
    mutate = {"A": "G", "G": "A", "C": "T", "T": "C"}
    repeat_motifs = ("AAAAAAAA", "TTTTTT", "CACACACACA", "TGTGTGTG", "GGGGGG", "CCCCCC")

    seqs: dict[str, str] = {}
    ref_bases = 0
    with ref_path.open("wb", buffering=1024 * 1024) as rf:
        for c_idx, chrom in enumerate(chroms):
            buf = [bases[rng.randrange(4)] for _ in range(contig_len)]
            for pos in range(32, contig_len - 32, 64):
                motif = repeat_motifs[(pos // 64 + c_idx) % len(repeat_motifs)]
                for k, ch in enumerate(motif):
                    buf[pos + k] = ch
            seq = "".join(buf)
            seqs[chrom] = seq
            ref_bases += contig_len
            rf.write(f">{chrom} synthetic_ref_{c_idx + 1}\n".encode("ascii"))
            lines = [seq[i : i + 80] for i in range(0, contig_len, 80)]
            rf.write(("\n".join(lines) + "\n").encode("ascii"))

    ref_meta = {"records": len(chroms), "bases": ref_bases, "bytes": ref_path.stat().st_size}

    header = (
        b"##fileformat=VCFv4.2\n"
        b"##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\n"
        b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n"
    )
    total_alt_alleles = 0
    usable_span = contig_len - 64
    with vcf_path.open("wb", buffering=1024 * 1024) as vf:
        vf.write(header)
        chunks: list[bytes] = []
        for idx in range(num_records):
            chrom = chroms[idx % len(chroms)]
            seq = seqs[chrom]
            # Anchor near repeat motifs on indel cases so left-alignment actually shifts.
            case = idx % 10
            if case in (3, 4, 5, 6):
                slot = ((idx * 37) % ((contig_len - 128) // 64)) * 64 + 34
                start0 = slot
            else:
                start0 = 20 + ((idx * 97 + rng.randrange(13)) % usable_span)
            pos1 = start0 + 1

            if case in (0, 1):
                ref = seq[start0]
                alt = mutate[ref]
                alt_count = 1
            elif case == 2:
                ref = seq[start0].lower()
                alt = mutate[seq[start0]].lower()
                alt_count = 1
            elif case in (3, 4):
                # Right-padded deletion anchored inside a repeat motif
                ref = seq[start0 : start0 + 4]
                alt = ref[0] + ref[2:]
                alt_count = 1
            elif case in (5, 6):
                # Right-padded insertion anchored inside a repeat motif
                ref = seq[start0 : start0 + 3]
                alt = ref[0] + ref[0] + ref[1:]
                alt_count = 1
            elif case == 7:
                # Left + right padded MNP
                ref = seq[start0 : start0 + 4]
                alt = ref[0] + mutate[ref[1]] + mutate[ref[2]] + ref[3]
                alt_count = 1
            elif case == 8:
                # Multiallelic padded nucleotide site
                ref = seq[start0 : start0 + 3]
                alt = f"{ref[0]}{ref[2]},{ref[0]}{mutate[ref[1]]}{ref[2]}"
                alt_count = 2
            else:
                # Symbolic SV pass-through
                ref = seq[start0]
                alt = "<DEL>"
                alt_count = 1

            total_alt_alleles += alt_count
            gt = "0/1" if (idx & 1) == 0 else "1/1"
            chunks.append(
                f"{chrom}\t{pos1}\t.\t{ref}\t{alt}\t50\tPASS\tDP=35\tGT\t{gt}\n".encode("ascii")
            )
            if len(chunks) >= 5_000:
                vf.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            vf.write(b"".join(chunks))

    vcf_meta = {
        "records": num_records,
        "bases": total_alt_alleles,
        "bytes": vcf_path.stat().st_size,
    }
    return ref_meta, vcf_meta


def generate_vcf_concordance_pair(
    truth_path: Path,
    query_path: Path,
    num_records: int,
    seed: int,
) -> tuple[dict[str, int], dict[str, int]]:
    """Generate deterministic truth & query 24-chrom VCF 4.2 callsets for `vcf-concordance`."""
    rng = random.Random(seed)
    chroms = tuple(f"chr{i}" for i in range(1, 23)) + ("chrX", "chrY")
    snps = (
        ("A", "G"), ("G", "A"), ("C", "T"), ("T", "C"),
        ("A", "C"), ("C", "A"), ("G", "T"), ("T", "G"),
    )
    alt_snps = (
        ("A", "T"), ("G", "C"), ("C", "G"), ("T", "A"),
        ("A", "T"), ("C", "G"), ("G", "C"), ("T", "A"),
    )
    indels = (("AT", "A"), ("G", "GCA"), ("CTGA", "C"), ("T", "TT"))
    header = (
        b"##fileformat=VCFv4.2\n"
        b"##FILTER=<ID=LowQual,Description=\"Low quality\">\n"
        b"##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\n"
        b"##FORMAT=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\n"
        b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n"
    )

    t_records = 0
    q_records = 0
    t_alts = 0
    q_alts = 0
    with (
        truth_path.open("wb", buffering=1024 * 1024) as tf,
        query_path.open("wb", buffering=1024 * 1024) as qf,
    ):
        tf.write(header)
        qf.write(header)
        t_chunks: list[bytes] = []
        q_chunks: list[bytes] = []
        pos_by_chrom = [1000] * len(chroms)
        # Emit num_records sites in truth (~75% shared TP, ~25% FN) plus ~25% query-only FP.
        total_events = (num_records * 5) // 4
        for idx in range(total_events):
            c_idx = idx % len(chroms)
            chrom = chroms[c_idx]
            pos_by_chrom[c_idx] += 25 + rng.randrange(120)
            pos = pos_by_chrom[c_idx]

            bucket = idx % 20
            if bucket < 16:
                ref, alt = snps[idx % len(snps)]
            else:
                ref, alt = indels[idx % len(indels)]
            flt = "PASS" if (idx % 7) != 0 else "LowQual"

            role = idx % 10
            if role < 6:
                # Shared true positive with matching allele; mix concordant/discordant/missing GT
                t_gt = "0/1" if (idx % 3) != 0 else ("0|1" if (idx % 2) == 0 else "1/1")
                if (idx % 10) == 0:
                    q_gt = "1/1" if t_gt != "1/1" else "0/1"
                elif (idx % 10) == 1:
                    q_gt = "./."
                elif t_gt == "0/1":
                    q_gt = "1/0"
                else:
                    q_gt = t_gt
                t_chunks.append(
                    f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t60\t{flt}\t.\tGT:DP\t{t_gt}:40\n".encode("ascii")
                )
                q_chunks.append(
                    f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t55\t{flt}\t.\tGT:DP\t{q_gt}:38\n".encode("ascii")
                )
                t_records += 1
                q_records += 1
                t_alts += 1
                q_alts += 1
            elif role == 6:
                # Same site, different ALT (matches in site_pos, FN+FP in exact_allele)
                ref2, alt2 = alt_snps[idx % len(alt_snps)]
                t_chunks.append(
                    f"{chrom}\t{pos}\t.\t{ref2}\t{alt2}\t60\t{flt}\t.\tGT:DP\t0/1:35\n".encode("ascii")
                )
                q_chunks.append(
                    f"{chrom}\t{pos}\t.\t{ref2}\t{snps[idx % len(snps)][1]}\t50\t{flt}\t.\tGT:DP\t0/1:32\n".encode("ascii")
                )
                t_records += 1
                q_records += 1
                t_alts += 1
                q_alts += 1
            elif role == 7:
                # Truth-only (FN)
                t_chunks.append(
                    f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t60\t{flt}\t.\tGT:DP\t0/1:42\n".encode("ascii")
                )
                t_records += 1
                t_alts += 1
            else:
                # Query-only (FP)
                q_chunks.append(
                    f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t45\t{flt}\t.\tGT:DP\t0/1:28\n".encode("ascii")
                )
                q_records += 1
                q_alts += 1

            if len(t_chunks) >= 5_000:
                tf.write(b"".join(t_chunks))
                t_chunks.clear()
            if len(q_chunks) >= 5_000:
                qf.write(b"".join(q_chunks))
                q_chunks.clear()
        if t_chunks:
            tf.write(b"".join(t_chunks))
        if q_chunks:
            qf.write(b"".join(q_chunks))

    truth_meta = {"records": t_records, "bases": t_alts, "bytes": truth_path.stat().st_size}
    query_meta = {"records": q_records, "bases": q_alts, "bytes": query_path.stat().st_size}
    return truth_meta, query_meta


def generate_gff3(path: Path, num_records: int, seed: int) -> dict[str, int]:
    """Generate deterministic 24-chrom GFF3 gene/mRNA/exon/CDS annotations."""
    rng = random.Random(seed)
    chroms = tuple(f"chr{i}" for i in range(1, 23)) + ("chrX", "chrY")
    feature_cycle = (
        "gene",
        "mRNA",
        "exon",
        "CDS",
        "exon",
        "CDS",
        "exon",
        "exon",
        "CDS",
        "exon",
    )
    strands = ("+", "+", "-", "-", ".", "?")
    total_span_bases = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        fh.write(b"##gff-version 3\n")
        chunks: list[bytes] = []
        for idx in range(num_records):
            chrom = chroms[idx % len(chroms)]
            ftype = feature_cycle[idx % len(feature_cycle)]
            gene_id = idx // 10
            base_pos = 1_000 + ((gene_id * 1_777) % 19_500_000)
            if ftype == "gene":
                start = base_pos
                length = 2_000 + rng.randrange(4_000)
            elif ftype == "mRNA":
                start = base_pos + 20
                length = 1_800 + rng.randrange(3_500)
            elif ftype == "exon":
                start = base_pos + (idx % 10) * 320 + rng.randrange(40)
                length = 80 + rng.randrange(320)
            else:
                start = base_pos + (idx % 10) * 320 + 10
                length = 60 + rng.randrange(240)
            end = start + length - 1
            total_span_bases += length
            score = "." if (idx % 3) == 0 else f"{(idx % 900) + 100}"
            strand = strands[idx % len(strands)]
            phase = str(idx % 3) if ftype == "CDS" else "."
            if (idx % 17) == 0:
                attrs = f"ID={ftype}_{idx:07d};Name=Region%20{idx};Parent=gene_{gene_id:06d}"
            else:
                attrs = f"ID={ftype}_{idx:07d};Name={ftype}_{idx:07d};Parent=gene_{gene_id:06d}"
            chunks.append(
                f"{chrom}\tmoonwater_sim\t{ftype}\t{start}\t{end}\t{score}\t{strand}\t{phase}\t{attrs}\n".encode("ascii")
            )
            if len(chunks) >= 5_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    return {
        "records": num_records,
        "bases": total_span_bases,
        "bytes": path.stat().st_size,
    }


# Keep WASM gzip-decompress inputs safely below WASM_MAX_OUTPUT_BYTES (10 MiB).
WASM_GZIP_MAX_RAW_BYTES = 9 * 1024 * 1024


def _slice_complete_fastq(raw_bytes: bytes, max_bytes: int) -> tuple[bytes, int]:
    """Return a prefix of complete 4-line FASTQ records <= `max_bytes`, plus record count."""
    if len(raw_bytes) <= max_bytes:
        return raw_bytes, raw_bytes.count(b"\n") // 4
    pos = 0
    records = 0
    while True:
        next_pos = pos
        for _ in range(4):
            nl = raw_bytes.find(b"\n", next_pos)
            if nl == -1:
                return raw_bytes[:pos], records
            next_pos = nl + 1
        if next_pos > max_bytes:
            return raw_bytes[:pos], records
        pos = next_pos
        records += 1


def _slice_complete_lines(raw_bytes: bytes, max_bytes: int) -> tuple[bytes, int]:
    """Return a prefix of complete newline-terminated lines <= `max_bytes`, plus line count."""
    if len(raw_bytes) <= max_bytes:
        return raw_bytes, raw_bytes.count(b"\n")
    cut = raw_bytes.rfind(b"\n", 0, max_bytes)
    if cut == -1:
        return b"", 0
    sliced = raw_bytes[: cut + 1]
    return sliced, sliced.count(b"\n")


def _bgzf_block(chunk: bytes, level: int = 6) -> bytes:
    """Encode a single RFC 1952 BGZF block (FEXTRA BC subfield, MTIME=0, OS=255)."""
    comp = zlib.compressobj(level, zlib.DEFLATED, -zlib.MAX_WBITS)
    cdata = comp.compress(chunk) + comp.flush()
    bsize = 18 + len(cdata) + 8 - 1  # total BGZF block size minus 1
    if bsize > 0xFFFF:
        raise ValueError(f"BGZF block exceeded 65536 bytes (BSIZE={bsize})")
    header = struct.pack(
        "<BBBBIBBHBBHH",
        0x1F,
        0x8B,
        8,    # CM = DEFLATE
        4,    # FLG = FEXTRA
        0,    # MTIME = 0
        0,    # XFL = 0
        255,  # OS = unknown (BGZF convention)
        6,    # XLEN = 6
        0x42, # SI1 = 'B'
        0x43, # SI2 = 'C'
        2,    # SLEN = 2
        bsize,
    )
    crc = zlib.crc32(chunk) & 0xFFFFFFFF
    trailer = struct.pack("<II", crc, len(chunk))
    return header + cdata + trailer


def generate_bgzf(
    path: Path,
    raw_bytes: bytes,
    block_size: int = 65_280,
    *,
    records: int = 0,
) -> dict[str, int]:
    """Write a deterministic multi-member BGZF stream with a final 28-byte empty EOF block."""
    blocks = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        for off in range(0, len(raw_bytes), block_size):
            fh.write(_bgzf_block(raw_bytes[off : off + block_size]))
            blocks += 1
        # Standard 28-byte empty BGZF EOF marker.
        fh.write(_bgzf_block(b""))
    return {
        "records": records if records > 0 else blocks,
        "bases": len(raw_bytes),
        "bytes": path.stat().st_size,
        "blocks": blocks,
    }


def _compress_file_gzip(src_path: Path, dst_path: Path, compresslevel: int = 6) -> int:
    """Stream-compress `src_path` to a deterministic RFC 1952 single-member gzip file."""
    total_raw = 0
    with src_path.open("rb") as src_fh, dst_path.open("wb", buffering=1024 * 1024) as dst_fh:
        with gzip.GzipFile(
            filename="", mode="wb", compresslevel=compresslevel, fileobj=dst_fh, mtime=0
        ) as gz_fh:
            while True:
                chunk = src_fh.read(1024 * 1024)
                if not chunk:
                    break
                gz_fh.write(chunk)
                total_raw += len(chunk)
    return total_raw


def generate_bam(
    path: Path,
    num_records: int,
    seed: int,
) -> dict[str, int]:
    """Generate a deterministic BGZF-compressed SAMv1 §4.2 BAM workload (zero external deps).

    Covers 4 reference contigs (`chr1`..`chr4`) and a realistic mix of primary
    properly-paired R1/R2 reads, duplicates, mate-on-different-chr (MAPQ>=5 and
    MAPQ<5), singletons, secondary alignments, supplementary alignments, QC-fail
    records, placed unmapped mates, unplaced unmapped reads, MAPQ 0/20/30/60/255,
    and all standard CIGAR operations (`M`, `I`, `D`, `S`, `H`, `=`, `X`).
    """
    rng = random.Random(seed)
    refs: list[tuple[bytes, int]] = [
        (b"chr1", 50_000_000),
        (b"chr2", 40_000_000),
        (b"chr3", 30_000_000),
        (b"chr4", 20_000_000),
    ]
    header_text = (
        b"@HD\tVN:1.6\tSO:coordinate\n"
        + b"".join(f"@SQ\tSN:{name.decode('ascii')}\tLN:{length}\n".encode("ascii") for name, length in refs)
    )

    bam_prefix = bytearray()
    bam_prefix.extend(b"BAM\x01")
    bam_prefix.extend(struct.pack("<I", len(header_text)))
    bam_prefix.extend(header_text)
    bam_prefix.extend(struct.pack("<I", len(refs)))
    for name, length in refs:
        name_nul = name + b"\x00"
        bam_prefix.extend(struct.pack("<I", len(name_nul)))
        bam_prefix.extend(name_nul)
        bam_prefix.extend(struct.pack("<I", length))

    # Pre-build pools of packed 4-bit SEQ (A=1, C=2, G=4, T=8) and raw Phred QUAL
    # bytes (Q20..Q40) so each BAM record slices distinct realistic bytes (preventing
    # artificial 96% DEFLATE compression ratios while keeping generation fast).
    nibbles = (1, 2, 4, 8)
    seq_pool_len = 131_072
    seq_pool = bytes(
        (nibbles[rng.randrange(4)] << 4) | nibbles[rng.randrange(4)]
        for _ in range(seq_pool_len)
    )
    qual_pool_len = 131_072
    qual_pool = bytes(20 + rng.randrange(21) for _ in range(qual_pool_len))
    seq_pool_mask = seq_pool_len - 128
    qual_pool_mask = qual_pool_len - 256

    # Pre-packed CIGAR templates (op codes: M=0, I=1, D=2, N=3, S=4, H=5, P=6, eq=7, X=8)
    cigar_150m = struct.pack("<I", (150 << 4) | 0)
    cigar_150_indel = struct.pack("<III", (70 << 4) | 0, (2 << 4) | 1, (78 << 4) | 0)
    cigar_150_del = struct.pack("<III", (60 << 4) | 0, (3 << 4) | 2, (90 << 4) | 0)
    cigar_100_clip = struct.pack("<III", (5 << 4) | 4, (90 << 4) | 7, (5 << 4) | 8)
    cigar_100_supp = struct.pack("<II", (50 << 4) | 5, (100 << 4) | 0)
    aux_nm0 = b"NMC\x00"

    pack_hdr = struct.Struct("<IiiBBHHHIiii").pack
    total_bases = 0
    total_raw_bytes = 0
    bgzf_block_size = 65_280

    buf = bytearray(bam_prefix)
    total_raw_bytes += len(bam_prefix)
    blocks = 0

    with path.open("wb", buffering=1024 * 1024) as fh:
        def flush_full_blocks() -> None:
            nonlocal blocks
            pos = 0
            n = len(buf)
            while n - pos >= bgzf_block_size:
                fh.write(_bgzf_block(bytes(buf[pos : pos + bgzf_block_size])))
                pos += bgzf_block_size
                blocks += 1
            if pos > 0:
                del buf[:pos]

        flush_full_blocks()

        for idx in range(num_records):
            ref_id = idx & 3
            pos = 1000 + (idx * 37) % 10_000_000
            qname = f"r{idx:07d}\x00".encode("ascii")
            l_qname = len(qname)
            slot = idx % 20
            s_off = rng.randrange(seq_pool_mask)
            q_off = rng.randrange(qual_pool_mask)

            if slot < 10:
                # Primary properly-paired mapped R1/R2 (150 bp)
                flag = 0x63 if (slot & 1) == 0 else 0xA3
                mapq = 60 if slot < 6 else (35 if slot < 8 else 22)
                cigar = cigar_150m if slot < 6 else (cigar_150_indel if slot < 8 else cigar_150_del)
                n_cigar = 1 if slot < 6 else 3
                l_seq = 150
                next_ref, next_pos, tlen = ref_id, pos + 250, 400
            elif slot == 10:
                # Primary duplicate (150 bp)
                flag, mapq = 0x463, 42
                cigar, n_cigar = cigar_150m, 1
                l_seq = 150
                next_ref, next_pos, tlen = ref_id, pos + 200, 350
            elif slot == 11:
                # Mate mapped to different chr (MAPQ=50 >= 5)
                flag, mapq = 0x41, 50
                cigar, n_cigar = cigar_100_clip, 3
                l_seq = 100
                next_ref, next_pos, tlen = (ref_id + 1) & 3, pos, 0
            elif slot == 12:
                # Mate mapped to different chr (MAPQ=0 < 5)
                flag, mapq = 0x41, 0
                cigar, n_cigar = cigar_100_clip, 3
                l_seq = 100
                next_ref, next_pos, tlen = (ref_id + 2) & 3, pos, 0
            elif slot == 13:
                # Singleton (mate unmapped)
                flag, mapq = 0x49, 28
                cigar, n_cigar = cigar_150m, 1
                l_seq = 150
                next_ref, next_pos, tlen = -1, -1, 0
            elif slot == 14:
                # Secondary alignment (MAPQ=255 unavailable)
                flag, mapq = 0x163, 255
                cigar, n_cigar = cigar_150m, 1
                l_seq = 150
                next_ref, next_pos, tlen = ref_id, pos + 250, 400
            elif slot == 15:
                # Supplementary alignment (hard-clipped)
                flag, mapq = 0x863, 20
                cigar, n_cigar = cigar_100_supp, 2
                l_seq = 100
                next_ref, next_pos, tlen = ref_id, pos + 250, 400
            elif slot == 16:
                # QC-fail mapped primary
                flag, mapq = 0x263, 15
                cigar, n_cigar = cigar_100_clip, 3
                l_seq = 100
                next_ref, next_pos, tlen = ref_id, pos + 200, 300
            elif slot == 17:
                # Placed unmapped mate
                flag, mapq = 0x45, 0
                cigar, n_cigar = b"", 0
                l_seq = 100
                next_ref, next_pos, tlen = ref_id, pos, 0
            else:
                # Unplaced unmapped read (refID = -1)
                ref_id, pos = -1, -1
                flag, mapq = 0x4, 0
                cigar, n_cigar = b"", 0
                l_seq = 100
                next_ref, next_pos, tlen = -1, -1, 0

            seq_b = seq_pool[s_off : s_off + (l_seq + 1) // 2]
            qual_b = qual_pool[q_off : q_off + l_seq]
            block_size = 32 + l_qname + len(cigar) + len(seq_b) + len(qual_b) + len(aux_nm0)
            rec_bytes = (
                pack_hdr(
                    block_size,
                    ref_id,
                    pos,
                    l_qname,
                    mapq,
                    4680,
                    n_cigar,
                    flag,
                    l_seq,
                    next_ref,
                    next_pos,
                    tlen,
                )
                + qname
                + cigar
                + seq_b
                + qual_b
                + aux_nm0
            )
            buf.extend(rec_bytes)
            total_raw_bytes += len(rec_bytes)
            total_bases += l_seq
            if len(buf) >= bgzf_block_size * 4:
                flush_full_blocks()

        flush_full_blocks()
        if buf:
            fh.write(_bgzf_block(bytes(buf)))
            blocks += 1
        # Standard 28-byte SAMv1 §4.1.2 empty BGZF EOF block.
        fh.write(_bgzf_block(b""))

    return {
        "records": num_records,
        "bases": total_bases,
        "bytes": path.stat().st_size,
        "decompressedBytes": total_raw_bytes,
        "blocks": blocks,
    }


def generate_bed_map_workload(
    targets_path: Path,
    values_path: Path,
    num_targets: int,
    num_values: int,
    seed: int,
) -> tuple[dict[str, int], dict[str, int]]:
    """Generate deterministic unsorted BED6 probe windows (`targets`) and BED4 CpG values (`values`).

    Roughly 75% of target windows receive 1..6 overlapping 1 bp CpG sites with exact base-10
    methylation fractions, while ~25% remain uncovered so both `mean` (emitting `.`) and
    `threshold_call` (`dropEmpty=true`) exercise realistic filtering and aggregation.
    """
    rng = random.Random(seed)
    chroms = tuple(f"chr{i}" for i in range(1, 23)) + ("chrX", "chrY")
    num_chroms = len(chroms)

    target_rows: list[tuple[str, int, int, int, str]] = []
    target_bases = 0
    for idx in range(num_targets):
        c_idx = idx % num_chroms
        chrom = chroms[c_idx]
        start = 10_000 + (idx // num_chroms) * 200 + rng.randrange(40)
        end = start + 50
        strand = "+" if (idx & 1) == 0 else "-"
        target_rows.append((chrom, start, end, idx, strand))
        target_bases += 50

    covered_targets = [row for row in target_rows if (row[3] & 3) != 0]
    fracs = ("0.000000", "0.250000", "0.500000", "0.750000", "1.000000")
    value_rows: list[tuple[str, int, int, str]] = []
    for idx in range(num_values):
        if covered_targets and (idx % 10) < 7:
            chrom, t_start, t_end, _, _ = covered_targets[rng.randrange(len(covered_targets))]
            pos = t_start + rng.randrange(t_end - t_start)
        else:
            chrom = chroms[idx % num_chroms]
            pos = 5_000 + rng.randrange(max(50_000, num_targets * 12))
        val = fracs[rng.randrange(len(fracs))]
        value_rows.append((chrom, pos, pos + 1, val))

    rng.shuffle(target_rows)
    with targets_path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for chrom, start, end, pid, strand in target_rows:
            chunks.append(
                f"{chrom}\t{start}\t{end}\tcg{pid:07d}\t100\t{strand}\n".encode("ascii")
            )
            if len(chunks) >= 10_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    rng.shuffle(value_rows)
    with values_path.open("wb", buffering=1024 * 1024) as fh:
        chunks = []
        for chrom, start, end, val in value_rows:
            chunks.append(f"{chrom}\t{start}\t{end}\t{val}\n".encode("ascii"))
            if len(chunks) >= 10_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))

    targets_meta = {
        "records": num_targets,
        "bases": target_bases,
        "bytes": targets_path.stat().st_size,
    }
    values_meta = {
        "records": num_values,
        "bases": num_values,
        "bytes": values_path.stat().st_size,
    }
    return targets_meta, values_meta


def generate_bed5_probes(path: Path, num_records: int, seed: int) -> dict[str, int]:
    """Generate deterministic BED5 probe intervals for `bed-sample`."""
    rng = random.Random(seed)
    chroms = tuple(f"chr{i}" for i in range(1, 23)) + ("chrX", "chrY")
    labels = ("NEUTRAL", "GAIN", "LOSS", "HOMDEL")
    total_bases = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for idx in range(num_records):
            chrom = chroms[idx % len(chroms)]
            start = 1_000 + (idx // len(chroms)) * 300 + rng.randrange(50)
            length = 250
            end = start + length
            label = labels[idx & 3]
            chunks.append(
                f"{chrom}\t{start}\t{end}\t{label}\tP{idx:07d}\n".encode("ascii")
            )
            total_bases += length
            if len(chunks) >= 10_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))
    return {
        "records": num_records,
        "bases": total_bases,
        "bytes": path.stat().st_size,
    }


def generate_mod_bam(
    path: Path,
    num_records: int,
    seed: int,
) -> dict[str, int]:
    """Generate a deterministic BGZF SAMv1 §4.2 BAM with SAMv1 §1.7 `MM:Z:C+m.;C+h.;` + `ML:B:C` tags.

    Zero external Python dependencies. Alternates forward (`flag=0`) and reverse (`flag=0x10`)
    120 bp primary alignments across `chr1..chr4` with overlapping coordinates and realistic
    per-read 5mC + 5hmC probability bytes so combined `modCodes=["m","h"]` exercises both
    strand projection and probability summation.
    """
    rng = random.Random(seed)
    refs: list[tuple[bytes, int]] = [
        (b"chr1", 50_000_000),
        (b"chr2", 40_000_000),
        (b"chr3", 30_000_000),
        (b"chr4", 20_000_000),
    ]
    header_text = (
        b"@HD\tVN:1.6\tSO:coordinate\n"
        + b"".join(
            f"@SQ\tSN:{name.decode('ascii')}\tLN:{length}\n".encode("ascii")
            for name, length in refs
        )
    )

    bam_prefix = bytearray()
    bam_prefix.extend(b"BAM\x01")
    bam_prefix.extend(struct.pack("<I", len(header_text)))
    bam_prefix.extend(header_text)
    bam_prefix.extend(struct.pack("<I", len(refs)))
    for name, length in refs:
        name_nul = name + b"\x00"
        bam_prefix.extend(struct.pack("<I", len(name_nul)))
        bam_prefix.extend(name_nul)
        bam_prefix.extend(struct.pack("<I", length))

    base_to_nib = {ord("A"): 1, ord("C"): 2, ord("G"): 4, ord("T"): 8}
    comp_map = {ord("A"): ord("T"), ord("C"): ord("G"), ord("G"): ord("C"), ord("T"): ord("A")}

    def pack_seq(seq_ascii: bytes) -> bytes:
        out = bytearray((len(seq_ascii) + 1) // 2)
        for i, b in enumerate(seq_ascii):
            nib = base_to_nib[b]
            if (i & 1) == 0:
                out[i >> 1] = nib << 4
            else:
                out[i >> 1] |= nib
        return bytes(out)

    # Pre-build 16 distinct 120 bp templates, each containing exactly 30 'C' bases in orig_seq.
    # Both delta series sum(delta + 1) = 20 <= 30, so MM tags are strictly valid on every read.
    motifs = (
        b"ACGTCGATCGAT",
        b"CGATCGATACGT",
        b"TCGATCGTACGA",
        b"GCATCGCTAGTC",
    )
    templates: list[tuple[bytes, bytes]] = []
    for t_idx in range(16):
        orig_seq = bytearray()
        for blk in range(10):
            orig_seq.extend(motifs[(t_idx + blk) & 3])
        fwd_packed = pack_seq(bytes(orig_seq))
        rev_seq = bytes(comp_map[b] for b in reversed(orig_seq))
        rev_packed = pack_seq(rev_seq)
        templates.append((fwd_packed, rev_packed))

    mm_tag = b"MMZC+m.,0,1,2,1,0,2,1,0,1,2;C+h.,1,2,0,1,2,0,1,2,0,1;\x00"
    ml_prefix = b"MLBC" + struct.pack("<I", 20)
    # Deterministic pools for realistic QUAL and ML bytes (preventing artificial compression).
    qual_pool_len = 65_536
    qual_pool = bytes(20 + rng.randrange(21) for _ in range(qual_pool_len))
    qual_mask = qual_pool_len - 256
    prob_choices = (10, 25, 60, 90, 110, 140, 200, 235, 250)
    ml_pool_len = 65_536
    ml_pool = bytes(prob_choices[rng.randrange(len(prob_choices))] for _ in range(ml_pool_len))
    ml_mask = ml_pool_len - 64

    cigar_120m = struct.pack("<I", (120 << 4) | 0)
    pack_hdr = struct.Struct("<IiiBBHHHIiii").pack
    bgzf_block_size = 65_280

    buf = bytearray(bam_prefix)
    total_raw_bytes = len(bam_prefix)
    total_bases = 0
    blocks = 0

    with path.open("wb", buffering=1024 * 1024) as fh:
        def flush_full_blocks() -> None:
            nonlocal blocks
            pos_b = 0
            n = len(buf)
            while n - pos_b >= bgzf_block_size:
                fh.write(_bgzf_block(bytes(buf[pos_b : pos_b + bgzf_block_size])))
                pos_b += bgzf_block_size
                blocks += 1
            if pos_b > 0:
                del buf[:pos_b]

        flush_full_blocks()

        for idx in range(num_records):
            ref_id = idx & 3
            pos = 1_000 + ((idx >> 2) % 400) * 60 + (idx % 7)
            is_rev = (idx & 1) == 1
            flag = 0x10 if is_rev else 0
            mapq = 60 if (idx % 10) != 0 else 25
            qname = f"m{idx:07d}\x00".encode("ascii")
            l_qname = len(qname)
            l_seq = 120
            fwd_b, rev_b = templates[idx & 15]
            seq_b = rev_b if is_rev else fwd_b
            q_off = rng.randrange(qual_mask)
            m_off = rng.randrange(ml_mask)
            qual_b = qual_pool[q_off : q_off + l_seq]
            ml_b = ml_pool[m_off : m_off + 20]
            aux = mm_tag + ml_prefix + ml_b
            block_size = 32 + l_qname + len(cigar_120m) + len(seq_b) + len(qual_b) + len(aux)
            rec_bytes = (
                pack_hdr(
                    block_size,
                    ref_id,
                    pos,
                    l_qname,
                    mapq,
                    4680,
                    1,
                    flag,
                    l_seq,
                    -1,
                    -1,
                    0,
                )
                + qname
                + cigar_120m
                + seq_b
                + qual_b
                + aux
            )
            buf.extend(rec_bytes)
            total_raw_bytes += len(rec_bytes)
            total_bases += l_seq
            if len(buf) >= bgzf_block_size * 4:
                flush_full_blocks()

        flush_full_blocks()
        if buf:
            fh.write(_bgzf_block(bytes(buf)))
            blocks += 1
        fh.write(_bgzf_block(b""))

    return {
        "records": num_records,
        "bases": total_bases,
        "bytes": path.stat().st_size,
        "decompressedBytes": total_raw_bytes,
        "blocks": blocks,
    }


def generate_bam_depth_targets(
    path: Path,
    num_targets: int,
    seed: int,
) -> dict[str, int]:
    """Generate deterministic BED4 panel targets aligned to `generate_bam` coordinates (`chr1..chr4`)."""
    rng = random.Random(seed)
    chroms = ("chr1", "chr2", "chr3", "chr4")
    total_bases = 0
    with path.open("wb", buffering=1024 * 1024) as fh:
        chunks: list[bytes] = []
        for idx in range(num_targets):
            chrom = chroms[idx & 3]
            # Overlap the exact `1000 + (k * 37) % 10_000_000` coordinate distribution of `generate_bam`.
            start = 1_000 + ((idx * 37) % 10_000_000)
            length = 100 + rng.randrange(151)
            end = start + length
            chunks.append(f"{chrom}\t{start}\t{end}\texon_{idx:05d}\n".encode("ascii"))
            total_bases += length
            if len(chunks) >= 5_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))
    return {
        "records": num_targets,
        "bases": total_bases,
        "bytes": path.stat().st_size,
    }


def generate_bed_nuc_workload(
    ref_path: Path,
    bed_path: Path,
    num_intervals: int,
    seed: int,
    contig_len: int = 262_144,
) -> tuple[dict[str, int], dict[str, int]]:
    """Generate a deterministic 4-contig mixed-case FASTA reference and unsorted BED6 intervals for `bed-nuc`.

    Mixes uppercase ACGT (~77.5%), soft-masked lowercase acgt (~20%), N (~2%), and IUPAC R/Y (~0.5%)
    so all 10 appended columns (`atFraction`, `gcFraction`, `a..t`, `n`, `other`, `masked`, `seqLen`)
    are exercised realistically.
    """
    rng = random.Random(seed)
    chroms = ("chr1", "chr2", "chr3", "chr4")
    alphabet = (
        b"ACGTACGTACGTACGTACGTACGTACGTACGT"
        b"ACGTACGTACGTACGTACGTACGTACGTACGT"
        b"acgtacgtacgtacgt"
        b"NNRY"
    )
    n_alpha = len(alphabet)
    ref_bases = 0
    with ref_path.open("wb", buffering=1024 * 1024) as rf:
        for c_idx, chrom in enumerate(chroms):
            seq = bytes(alphabet[rng.randrange(n_alpha)] for _ in range(contig_len))
            ref_bases += contig_len
            rf.write(f">{chrom} bed_nuc_ref_{c_idx + 1}\n".encode("ascii"))
            lines = [seq[i : i + 80] for i in range(0, contig_len, 80)]
            rf.write(b"\n".join(lines) + b"\n")

    rows: list[tuple[str, int, int, int, str]] = []
    total_span = 0
    for idx in range(num_intervals):
        chrom = chroms[idx & 3]
        length = 50 + rng.randrange(451)
        start = rng.randrange(0, contig_len - length)
        end = start + length
        strand = "+" if (idx & 1) == 0 else "-"
        rows.append((chrom, start, end, idx, strand))
        total_span += length

    rng.shuffle(rows)
    with bed_path.open("wb", buffering=1024 * 1024) as bf:
        chunks: list[bytes] = []
        for chrom, start, end, rid, strand in rows:
            chunks.append(
                f"{chrom}\t{start}\t{end}\treg_{rid:06d}\t100\t{strand}\n".encode("ascii")
            )
            if len(chunks) >= 10_000:
                bf.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            bf.write(b"".join(chunks))

    ref_meta = {"records": len(chroms), "bases": ref_bases, "bytes": ref_path.stat().st_size}
    bed_meta = {"records": num_intervals, "bases": total_span, "bytes": bed_path.stat().st_size}
    return ref_meta, bed_meta


def generate_bam_allele_sites(
    path: Path,
    num_sites: int,
    seed: int,
) -> dict[str, int]:
    """Generate a deterministic VCF 4.2 biallelic SNP panel aligned to `generate_bam` coordinates (`chr1..chr4`)."""
    rng = random.Random(seed)
    chroms = ("chr1", "chr2", "chr3", "chr4")
    snps = (
        ("A", "G"),
        ("G", "A"),
        ("C", "T"),
        ("T", "C"),
        ("A", "C"),
        ("G", "T"),
        ("C", "G"),
        ("T", "A"),
    )
    header = (
        b"##fileformat=VCFv4.2\n"
        b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
    )
    with path.open("wb", buffering=1024 * 1024) as fh:
        fh.write(header)
        chunks: list[bytes] = []
        for idx in range(num_sites):
            chrom = chroms[idx & 3]
            # Overlap the exact `1000 + (k * 37) % 10_000_000` coordinate distribution of `generate_bam`.
            pos1 = 1_001 + ((idx * 37) % 10_000_000) + rng.randrange(90)
            ref, alt = snps[idx & 7]
            chunks.append(f"{chrom}\t{pos1}\trs{idx:06d}\t{ref}\t{alt}\t60\tPASS\t.\n".encode("ascii"))
            if len(chunks) >= 5_000:
                fh.write(b"".join(chunks))
                chunks.clear()
        if chunks:
            fh.write(b"".join(chunks))
    return {
        "records": num_sites,
        "bases": num_sites,
        "bytes": path.stat().st_size,
    }


def generate_chrom_aliases(path: Path) -> dict[str, int]:
    """Generate a deterministic 24-chromosome UCSC -> Ensembl alias table matching BED/VCF workloads."""
    pairs = [(f"chr{i}", str(i)) for i in range(1, 23)] + [("chrX", "X"), ("chrY", "Y")]
    payload = (
        "# UCSC to Ensembl contig aliases\n"
        + "".join(f"{old}\t{new}\n" for old, new in pairs)
    ).encode("ascii")
    path.write_bytes(payload)
    return {
        "records": len(pairs),
        "bases": len(pairs),
        "bytes": len(payload),
    }


def generate_mlp_workload(
    model_path: Path,
    features_path: Path,
    num_samples: int,
    seed: int,
    *,
    input_dim: int = 128,
    hidden_dim: int = 64,
    output_dim: int = 8,
) -> dict[str, int]:
    """Generate a deterministic synthetic F32 2-layer MLP safetensors model + TSV feature matrix."""
    rng = random.Random(seed)
    tensors = [
        (
            "fc1.weight",
            [hidden_dim, input_dim],
            [rng.uniform(-0.25, 0.25) for _ in range(hidden_dim * input_dim)],
        ),
        ("fc1.bias", [hidden_dim], [rng.uniform(-0.05, 0.05) for _ in range(hidden_dim)]),
        ("ln1.weight", [hidden_dim], [1.0] * hidden_dim),
        ("ln1.bias", [hidden_dim], [0.0] * hidden_dim),
        (
            "fc2.weight",
            [output_dim, hidden_dim],
            [rng.uniform(-0.25, 0.25) for _ in range(output_dim * hidden_dim)],
        ),
        ("fc2.bias", [output_dim], [rng.uniform(-0.05, 0.05) for _ in range(output_dim)]),
    ]
    header: dict[str, Any] = {
        "__metadata__": {"moonwater_benchmark": "synthetic_non_clinical_mlp"},
    }
    payload = bytearray()
    for name, shape, vals in tensors:
        start = len(payload)
        payload.extend(struct.pack(f"<{len(vals)}f", *vals))
        end = len(payload)
        header[name] = {"dtype": "F32", "shape": shape, "data_offsets": [start, end]}
    hbytes = json.dumps(header, separators=(",", ":")).encode("utf-8")
    model_bytes = struct.pack("<Q", len(hbytes)) + hbytes + bytes(payload)
    model_path.write_bytes(model_bytes)

    header_line = "sample_id\t" + "\t".join(f"f{i}" for i in range(input_dim)) + "\n"
    with features_path.open("w", encoding="utf-8") as fh:
        fh.write(header_line)
        for s in range(num_samples):
            vals = "\t".join(f"{rng.uniform(-1.5, 1.5):.4f}" for _ in range(input_dim))
            fh.write(f"s_{s:05d}\t{vals}\n")
    return {
        "records": num_samples,
        "bases": num_samples * input_dim,
        "bytes": model_path.stat().st_size + features_path.stat().st_size,
    }


# ---------------------------------------------------------------------------
# System / toolchain provenance collection
# ---------------------------------------------------------------------------

def _read_cpu_model() -> str:
    if sys.platform == "darwin":
        try:
            out = subprocess.check_output(
                ["sysctl", "-n", "machdep.cpu.brand_string"], text=True
            ).strip()
            if out:
                return out
        except Exception:
            pass
    elif sys.platform.startswith("linux"):
        cpuinfo = Path("/proc/cpuinfo")
        if cpuinfo.exists():
            for line in cpuinfo.read_text(encoding="utf-8", errors="replace").splitlines():
                if line.lower().startswith("model name") and ":" in line:
                    return line.split(":", 1)[1].strip()
    return platform.processor() or platform.machine()


def _read_ram_gib() -> float | None:
    if sys.platform == "darwin":
        try:
            raw = subprocess.check_output(["sysctl", "-n", "hw.memsize"], text=True).strip()
            return round(int(raw) / (1024**3), 1)
        except Exception:
            return None
    if sys.platform.startswith("linux"):
        meminfo = Path("/proc/meminfo")
        if meminfo.exists():
            for line in meminfo.read_text(encoding="utf-8", errors="replace").splitlines():
                if line.startswith("MemTotal:"):
                    parts = line.split()
                    if len(parts) >= 2:
                        return round(int(parts[1]) / (1024**2), 1)
    return None


def _cmd_stdout(cmd: list[str], cwd: Path = REPO_ROOT) -> str:
    try:
        return subprocess.check_output(cmd, cwd=cwd, text=True, stderr=subprocess.DEVNULL).strip()
    except Exception:
        return "unavailable"


def collect_provenance(native_opt_level: str) -> dict[str, Any]:
    cpu_model = _read_cpu_model()
    cores = os.cpu_count() or 1
    ram_gib = _read_ram_gib()
    os_desc = f"{platform.system()} {platform.release()} ({platform.machine()})"
    ram_text = f", {ram_gib} GiB RAM" if ram_gib is not None else ""
    machine_summary = f"{cpu_model} ({cores} logical CPUs{ram_text}), {os_desc}"

    git_sha = _cmd_stdout(["git", "rev-parse", "--short=12", "HEAD"])
    dirty = bool(_cmd_stdout(["git", "status", "--porcelain"]))
    rustc_ver = _cmd_stdout(["rustc", "--version"])
    node_ver = _cmd_stdout(["node", "--version"])
    python_ver = f"Python {platform.python_version()}"

    return {
        "recordedAt": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "gitCommit": f"{git_sha}{'-dirty' if dirty else ''}",
        "machine": machine_summary,
        "os": os_desc,
        "arch": platform.machine(),
        "cpuModel": cpu_model,
        "logicalCpus": cores,
        "ramGiB": ram_gib,
        "rustc": rustc_ver,
        "node": node_ver,
        "python": python_ver,
        "nativeBuildSettings": (
            f"cargo build --release (opt-level={native_opt_level}, lto=true, codegen-units=1, strip=debuginfo); "
            f"{rustc_ver}"
        ),
        "wasmBuildSettings": (
            f"cargo build --release --target wasm32-unknown-unknown "
            f"(opt-level=3, lto=true, codegen-units=1, strip=debuginfo); {rustc_ver}; Node {node_ver}"
        ),
    }


# ---------------------------------------------------------------------------
# Statistics & timing helpers
# ---------------------------------------------------------------------------

def summarize_ms(samples: list[float]) -> dict[str, Any]:
    ordered = sorted(samples)
    n = len(ordered)

    def quantile(q: float) -> float:
        pos = (n - 1) * q
        lo = math.floor(pos)
        hi = math.ceil(pos)
        if lo == hi:
            return ordered[lo]
        return ordered[lo] + (ordered[hi] - ordered[lo]) * (pos - lo)

    median = quantile(0.5)
    q1 = quantile(0.25)
    q3 = quantile(0.75)
    return {
        "samplesMs": [round(x, 4) for x in samples],
        "medianMs": round(median, 4),
        "iqrMs": round(q3 - q1, 4),
        "minMs": round(ordered[0], 4),
        "maxMs": round(ordered[-1], 4),
        "meanMs": round(sum(ordered) / n, 4),
    }


def _ru_maxrss_bytes(rusage: Any) -> int:
    # macOS reports ru_maxrss in bytes; Linux reports KiB.
    return int(rusage.ru_maxrss if sys.platform == "darwin" else rusage.ru_maxrss * 1024)


_SPAWNER_SCRIPT = r"""
import json, os, sys, time

def ru_bytes(ru):
    return int(ru.ru_maxrss if sys.platform == "darwin" else ru.ru_maxrss * 1024)

def run_one(cmd, stdin_path, stdout_path):
    devnull = os.open(os.devnull, os.O_RDWR)
    stdin_fd = os.open(stdin_path, os.O_RDONLY) if stdin_path else devnull
    stdout_fd = (
        os.open(stdout_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        if stdout_path
        else devnull
    )
    try:
        actions = [
            (os.POSIX_SPAWN_DUP2, stdin_fd, 0),
            (os.POSIX_SPAWN_DUP2, stdout_fd, 1),
            (os.POSIX_SPAWN_DUP2, devnull, 2),
            (os.POSIX_SPAWN_CLOSE, devnull),
        ]
        if stdin_fd != devnull:
            actions.append((os.POSIX_SPAWN_CLOSE, stdin_fd))
        if stdout_fd != devnull:
            actions.append((os.POSIX_SPAWN_CLOSE, stdout_fd))
        t0 = time.perf_counter_ns()
        pid = os.posix_spawn(cmd[0], cmd, os.environ, file_actions=actions)
        _, st, ru = os.wait4(pid, 0)
        t1 = time.perf_counter_ns()
        rc = os.waitstatus_to_exitcode(st)
        if rc != 0:
            return {"error": f"command failed (exit {rc}): {' '.join(cmd)}"}
        return {"ms": (t1 - t0) / 1e6, "rss": ru_bytes(ru)}
    finally:
        if stdout_fd != devnull:
            os.close(stdout_fd)
        if stdin_fd != devnull:
            os.close(stdin_fd)
        os.close(devnull)

def run_pipe(cmds, stdin_path):
    devnull = os.open(os.devnull, os.O_RDWR)
    stdin_fd = os.open(stdin_path, os.O_RDONLY) if stdin_path else devnull
    pipes = [os.pipe() for _ in range(len(cmds) - 1)]
    open_fds = {devnull}
    if stdin_fd != devnull:
        open_fds.add(stdin_fd)
    for r_fd, w_fd in pipes:
        open_fds.add(r_fd)
        open_fds.add(w_fd)
    def close_fd(fd):
        if fd in open_fds:
            os.close(fd)
            open_fds.remove(fd)
    pids = []
    try:
        t0 = time.perf_counter_ns()
        for i, cmd in enumerate(cmds):
            s_in = stdin_fd if i == 0 else pipes[i - 1][0]
            s_out = devnull if i == len(cmds) - 1 else pipes[i][1]
            actions = [
                (os.POSIX_SPAWN_DUP2, s_in, 0),
                (os.POSIX_SPAWN_DUP2, s_out, 1),
                (os.POSIX_SPAWN_DUP2, devnull, 2),
            ]
            pids.append(os.posix_spawn(cmd[0], cmd, os.environ, file_actions=actions))
            if i > 0:
                close_fd(pipes[i - 1][0])
            if i < len(cmds) - 1:
                close_fd(pipes[i][1])
        rss_list = []
        fails = []
        for pid, cmd in zip(pids, cmds):
            _, st, ru = os.wait4(pid, 0)
            rc = os.waitstatus_to_exitcode(st)
            if rc != 0:
                fails.append(f"exit {rc}: {' '.join(cmd)}")
            rss_list.append(ru_bytes(ru))
        t1 = time.perf_counter_ns()
        if fails:
            return {"error": "OS pipeline failed: " + "; ".join(fails)}
        return {"ms": (t1 - t0) / 1e6, "sumRss": sum(rss_list), "maxRss": max(rss_list)}
    finally:
        for fd in list(open_fds):
            close_fd(fd)

for raw in sys.stdin:
    req = json.loads(raw)
    if req["op"] == "run":
        resp = run_one(req["cmd"], req.get("stdin"), req.get("stdout"))
    else:
        resp = run_pipe(req["cmds"], req.get("stdin"))
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"""


class _CleanSpawner:
    """Minimal persistent ``python3 -I -S`` child-spawner process.

    Started before workload generation or JSON validation so Linux
    ``wait4(ru_maxrss)`` stays at a minimal ~8–9 MiB floor rather than
    inheriting the main harness's 30–250 MiB high-water mark.
    """

    def __init__(self) -> None:
        self._proc: subprocess.Popen[str] | None = None

    def __enter__(self) -> _CleanSpawner:
        global _ACTIVE_SPAWNER
        if hasattr(os, "posix_spawn"):
            self._proc = subprocess.Popen(
                [sys.executable, "-I", "-S", "-u", "-c", _SPAWNER_SCRIPT],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
                bufsize=1,
            )
            _ACTIVE_SPAWNER = self
        return self

    def __exit__(self, *_exc: object) -> None:
        global _ACTIVE_SPAWNER
        if _ACTIVE_SPAWNER is self:
            _ACTIVE_SPAWNER = None
        if self._proc is not None:
            if self._proc.stdin is not None:
                self._proc.stdin.close()
            self._proc.wait(timeout=5)
            self._proc = None

    def request(self, payload: dict[str, Any]) -> dict[str, Any]:
        assert self._proc is not None and self._proc.stdin is not None and self._proc.stdout is not None
        self._proc.stdin.write(json.dumps(payload) + "\n")
        self._proc.stdin.flush()
        line = self._proc.stdout.readline()
        if not line:
            raise RuntimeError("clean benchmark spawner exited unexpectedly")
        resp = json.loads(line)
        if "error" in resp:
            raise RuntimeError(resp["error"])
        return resp


_ACTIVE_SPAWNER: _CleanSpawner | None = None


def _run_child_timed(
    cmd: list[str],
    stdin_path: Path | None = None,
    stdout_path: Path | None = None,
) -> tuple[float, int]:
    """Run one subprocess and return (elapsed_ms, peak_rss_bytes) using posix_spawn when available."""
    if _ACTIVE_SPAWNER is not None and _ACTIVE_SPAWNER._proc is not None:
        resp = _ACTIVE_SPAWNER.request(
            {
                "op": "run",
                "cmd": cmd,
                "stdin": str(stdin_path) if stdin_path is not None else None,
                "stdout": str(stdout_path) if stdout_path is not None else None,
            }
        )
        return float(resp["ms"]), int(resp["rss"])
    if hasattr(os, "posix_spawn"):
        devnull = os.open(os.devnull, os.O_RDWR)
        stdin_fd = os.open(str(stdin_path), os.O_RDONLY) if stdin_path is not None else devnull
        stdout_fd = (
            os.open(str(stdout_path), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            if stdout_path is not None
            else devnull
        )
        try:
            file_actions = [
                (os.POSIX_SPAWN_DUP2, stdin_fd, 0),
                (os.POSIX_SPAWN_DUP2, stdout_fd, 1),
                (os.POSIX_SPAWN_DUP2, devnull, 2),
                (os.POSIX_SPAWN_CLOSE, devnull),
            ]
            if stdin_fd != devnull:
                file_actions.append((os.POSIX_SPAWN_CLOSE, stdin_fd))
            if stdout_fd != devnull:
                file_actions.append((os.POSIX_SPAWN_CLOSE, stdout_fd))
            t0 = time.perf_counter_ns()
            pid = os.posix_spawn(cmd[0], cmd, os.environ, file_actions=file_actions)
            _, status, rusage = os.wait4(pid, 0)
            t1 = time.perf_counter_ns()
            rc = os.waitstatus_to_exitcode(status)
            if rc != 0:
                raise RuntimeError(f"command failed (exit {rc}): {' '.join(cmd)}")
            return (t1 - t0) / 1e6, _ru_maxrss_bytes(rusage)
        finally:
            if stdout_fd != devnull:
                os.close(stdout_fd)
            if stdin_fd != devnull:
                os.close(stdin_fd)
            os.close(devnull)

    stdin_fh = stdin_path.open("rb") if stdin_path is not None else None
    stdout_fh = stdout_path.open("wb") if stdout_path is not None else None
    try:
        t0 = time.perf_counter_ns()
        proc = subprocess.Popen(
            cmd,
            stdin=stdin_fh if stdin_fh is not None else subprocess.DEVNULL,
            stdout=stdout_fh if stdout_fh is not None else subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        _, status, rusage = os.wait4(proc.pid, 0)
        t1 = time.perf_counter_ns()
        rc = os.waitstatus_to_exitcode(status)
        proc.returncode = rc
        if rc != 0:
            raise RuntimeError(f"command failed (exit {rc}): {' '.join(cmd)}")
        return (t1 - t0) / 1e6, _ru_maxrss_bytes(rusage)
    finally:
        if stdout_fh is not None:
            stdout_fh.close()
        if stdin_fh is not None:
            stdin_fh.close()


def _run_pipeline_timed(
    cmds: list[list[str]],
    stdin_path: Path | None = None,
    capture_stdout: bool = False,
) -> tuple[float, int, int, bytes]:
    """Spawn a multi-process OS pipe chain directly (no shell) and wait4 each stage.

    Returns ``(elapsed_ms, sum_stage_peak_rss_bytes, max_stage_peak_rss_bytes, stdout_bytes)``.
    """
    if not capture_stdout and _ACTIVE_SPAWNER is not None and _ACTIVE_SPAWNER._proc is not None:
        resp = _ACTIVE_SPAWNER.request(
            {
                "op": "pipe",
                "cmds": cmds,
                "stdin": str(stdin_path) if stdin_path is not None else None,
            }
        )
        return float(resp["ms"]), int(resp["sumRss"]), int(resp["maxRss"]), b""

    devnull = os.open(os.devnull, os.O_RDWR)
    stdin_fd = os.open(str(stdin_path), os.O_RDONLY) if stdin_path is not None else devnull
    pipes: list[tuple[int, int]] = [os.pipe() for _ in range(len(cmds) - 1)]
    out_pipe: tuple[int, int] | None = os.pipe() if capture_stdout else None
    open_parent_fds: set[int] = {devnull}
    if stdin_fd != devnull:
        open_parent_fds.add(stdin_fd)
    for r_fd, w_fd in pipes:
        open_parent_fds.add(r_fd)
        open_parent_fds.add(w_fd)
    if out_pipe is not None:
        open_parent_fds.add(out_pipe[0])
        open_parent_fds.add(out_pipe[1])

    def _close_fd(fd: int) -> None:
        if fd in open_parent_fds:
            os.close(fd)
            open_parent_fds.remove(fd)

    pids: list[int] = []
    try:
        t0 = time.perf_counter_ns()
        for i, cmd in enumerate(cmds):
            stage_in = stdin_fd if i == 0 else pipes[i - 1][0]
            if i == len(cmds) - 1:
                stage_out = out_pipe[1] if out_pipe is not None else devnull
            else:
                stage_out = pipes[i][1]

            if hasattr(os, "posix_spawn"):
                # Python's os.pipe() sets O_CLOEXEC on all fds; DUP2 clears CLOEXEC on 0/1/2.
                file_actions = [
                    (os.POSIX_SPAWN_DUP2, stage_in, 0),
                    (os.POSIX_SPAWN_DUP2, stage_out, 1),
                    (os.POSIX_SPAWN_DUP2, devnull, 2),
                ]
                pid = os.posix_spawn(cmd[0], cmd, os.environ, file_actions=file_actions)
            else:
                proc = subprocess.Popen(
                    cmd,
                    stdin=stage_in,
                    stdout=stage_out,
                    stderr=devnull,
                    close_fds=True,
                )
                pid = proc.pid
            pids.append(pid)
            if i > 0:
                _close_fd(pipes[i - 1][0])
            if i < len(cmds) - 1:
                _close_fd(pipes[i][1])

        if out_pipe is not None:
            _close_fd(out_pipe[1])
            chunks: list[bytes] = []
            while True:
                data = os.read(out_pipe[0], 65_536)
                if not data:
                    break
                chunks.append(data)
            stdout_bytes = b"".join(chunks)
            _close_fd(out_pipe[0])
        else:
            stdout_bytes = b""

        stage_rss: list[int] = []
        failures: list[tuple[list[str], int]] = []
        for pid, cmd in zip(pids, cmds):
            _, status, rusage = os.wait4(pid, 0)
            rc = os.waitstatus_to_exitcode(status)
            if rc != 0:
                failures.append((cmd, rc))
            stage_rss.append(_ru_maxrss_bytes(rusage))
        t1 = time.perf_counter_ns()
        if failures:
            failed_desc = "; ".join(f"exit {rc}: {' '.join(c)}" for c, rc in failures)
            raise RuntimeError(f"OS pipeline failed: {failed_desc}")
        return (t1 - t0) / 1e6, sum(stage_rss), max(stage_rss), stdout_bytes
    finally:
        for fd in list(open_parent_fds):
            _close_fd(fd)


def bench_recipe_comparison(
    *,
    workload: str,
    recipe_path: Path,
    bin_cli: Path,
    stage_cmds: list[list[str]],
    input_path: Path,
    input_meta: dict[str, int],
    tmp_dir: Path,
    warmup: int,
    reps: int,
) -> list[dict[str, Any]]:
    """Compare ADR-0005 bounded streaming `moonwater run-recipe` against sequential
    temp-file stages and a direct multi-process OS pipe chain on the same workload.

    Verifies exact byte-for-byte canonical JSON equivalence across all three
    execution modes before recording timed repetitions.
    """
    recipe_cmd = [
        str(bin_cli),
        "run-recipe",
        str(recipe_path),
        "--input",
        str(input_path),
    ]

    # 1. Verify exact byte-for-byte equivalence across all 3 execution modes.
    expected_out = subprocess.run(
        recipe_cmd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=True,
    ).stdout
    json.loads(expected_out.decode("utf-8"))

    seq_tmp_files = [
        tmp_dir / f"seq_{_slugify(workload)}_stage_{i}.tmp"
        for i in range(len(stage_cmds) - 1)
    ]

    def _run_sequential_once(capture_final: bool = False) -> tuple[float, int, int, bytes]:
        t0 = time.perf_counter_ns()
        max_rss = 0
        interm_bytes = 0
        for idx, cmd in enumerate(stage_cmds):
            in_p = input_path if idx == 0 else seq_tmp_files[idx - 1]
            if idx < len(stage_cmds) - 1:
                out_p = seq_tmp_files[idx]
                _, rss = _run_child_timed(cmd, stdin_path=in_p, stdout_path=out_p)
                max_rss = max(max_rss, rss)
                interm_bytes += out_p.stat().st_size
            elif capture_final:
                with in_p.open("rb") as fh:
                    res = subprocess.run(
                        cmd,
                        stdin=fh,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        check=True,
                    )
                final_bytes = res.stdout
            else:
                _, rss = _run_child_timed(cmd, stdin_path=in_p)
                max_rss = max(max_rss, rss)
                final_bytes = b""
        t1 = time.perf_counter_ns()
        for p in seq_tmp_files:
            if p.exists():
                p.unlink()
        return (t1 - t0) / 1e6, max_rss, interm_bytes, final_bytes

    _, _, interm_bytes_check, seq_out = _run_sequential_once(capture_final=True)
    if seq_out != expected_out:
        raise RuntimeError(
            f"sequential temp-file output diverged from run-recipe on {workload}"
        )

    _, _, _, pipe_out = _run_pipeline_timed(
        stage_cmds, stdin_path=input_path, capture_stdout=True
    )
    if pipe_out != expected_out:
        raise RuntimeError(f"OS pipe output diverged from run-recipe on {workload}")

    extra_warmup = max(0, warmup - 1)
    input_mb = input_meta["bytes"] / 1e6

    def _format_entry(
        mode: str,
        label: str,
        times_ms: list[float],
        rss_samples: list[int],
        peak_rss_kind: str,
        interm_bytes: int,
        note: str,
        max_single_stage_rss: list[int] | None = None,
    ) -> dict[str, Any]:
        stats = summarize_ms(times_ms)
        rss_sorted = sorted(rss_samples)
        median_rss = rss_sorted[len(rss_sorted) // 2]
        max_rss = rss_sorted[-1]
        median_s = stats["medianMs"] / 1e3
        tp = round(input_mb / median_s, 2) if median_s > 0 else None
        out: dict[str, Any] = {
            "workload": workload,
            "mode": mode,
            "label": label,
            "inputBytes": input_meta["bytes"],
            "inputRecords": input_meta.get("records", 0),
            "warmup": warmup,
            "reps": reps,
            **stats,
            "throughputMBs": tp,
            "medianPeakRssBytes": median_rss,
            "maxPeakRssBytes": max_rss,
            "peakRssKind": peak_rss_kind,
            "intermediateDiskBytes": interm_bytes,
            "note": note,
        }
        if max_single_stage_rss is not None:
            s_sorted = sorted(max_single_stage_rss)
            out["maxSingleStageMedianPeakRssBytes"] = s_sorted[len(s_sorted) // 2]
        return out

    # Mode 1: ADR-0005 concurrent bounded edge pipes (`moonwater run-recipe`).
    for _ in range(extra_warmup):
        _run_child_timed(recipe_cmd)
    recipe_times: list[float] = []
    recipe_rss: list[int] = []
    for _ in range(reps):
        ms, rss = _run_child_timed(recipe_cmd)
        recipe_times.append(ms)
        recipe_rss.append(rss)

    # Mode 2: Sequential temp-file materialization.
    for _ in range(extra_warmup):
        _run_sequential_once(capture_final=False)
    seq_times: list[float] = []
    seq_rss: list[int] = []
    seq_interm = interm_bytes_check
    for _ in range(reps):
        ms, rss, seq_interm, _ = _run_sequential_once(capture_final=False)
        seq_times.append(ms)
        seq_rss.append(rss)

    # Mode 3: Direct multi-process OS pipe chain (no shell wrapper).
    for _ in range(extra_warmup):
        _run_pipeline_timed(stage_cmds, stdin_path=input_path, capture_stdout=False)
    pipe_times: list[float] = []
    pipe_sum_rss: list[int] = []
    pipe_max_stage_rss: list[int] = []
    for _ in range(reps):
        ms, sum_rss, max_stage_rss, _ = _run_pipeline_timed(
            stage_cmds, stdin_path=input_path, capture_stdout=False
        )
        pipe_times.append(ms)
        pipe_sum_rss.append(sum_rss)
        pipe_max_stage_rss.append(max_stage_rss)

    return [
        _format_entry(
            mode="bounded-edge-pipes",
            label=f"{workload}: moonwater run-recipe (ADR-0005 bounded pipes)",
            times_ms=recipe_times,
            rss_samples=recipe_rss,
            peak_rss_kind="single-process-maxrss",
            interm_bytes=0,
            note=(
                "In-process concurrent stages connected by 1 MiB bounded edge pipes "
                "(16 x 64 KiB recycled chunks); 0 intermediate disk bytes; single-process wait4 ru_maxrss."
            ),
        ),
        _format_entry(
            mode="sequential-temp-files",
            label=f"{workload}: sequential standalone binaries + temp files",
            times_ms=seq_times,
            rss_samples=seq_rss,
            peak_rss_kind="max-stage-maxrss",
            interm_bytes=seq_interm,
            note=(
                f"Materializes {seq_interm / 1e6:.2f} MB across {len(seq_tmp_files)} temp file(s) "
                "between sequential standalone binaries; peak RSS is max(ru_maxrss) across stages."
            ),
        ),
        _format_entry(
            mode="os-pipes",
            label=f"{workload}: {len(stage_cmds)}-process OS pipe chain",
            times_ms=pipe_times,
            rss_samples=pipe_sum_rss,
            peak_rss_kind="sum-concurrent-stages-maxrss",
            interm_bytes=0,
            note=(
                f"{len(stage_cmds)} concurrent standalone processes connected directly via os.pipe() "
                "(no shell); peak RSS reports sum(ru_maxrss) upper bound across concurrent processes "
                "(shared libc/text pages are not deduplicated; maxSingleStageMedianPeakRssBytes also recorded)."
            ),
            max_single_stage_rss=pipe_max_stage_rss,
        ),
    ]


def bench_fanout_comparison(
    *,
    workload: str,
    recipe_path: Path,
    bin_cli: Path,
    filter_cmd: list[str],
    sink_cmds: list[tuple[str, list[str]]],
    input_path: Path,
    input_meta: dict[str, int],
    warmup: int,
    reps: int,
) -> list[dict[str, Any]]:
    """Compare ADR-0009 single-pass 1->N fan-out (`moonwater run-recipe`) against N separate
    sequential `filter | sink` OS-pipe passes on the same FASTQ input.

    Verifies exact canonical JSON bundle equivalence across both execution strategies
    before recording timed repetitions.
    """
    recipe_cmd = [
        str(bin_cli),
        "run-recipe",
        str(recipe_path),
        "--input",
        str(input_path),
    ]

    # 1. Verify exact canonical JSON bundle equivalence before timing.
    expected_out = subprocess.run(
        recipe_cmd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=True,
    ).stdout
    expected_obj = json.loads(expected_out.decode("utf-8"))

    assembled_outputs: dict[str, Any] = {}
    for sink_name, sink_cmd in sink_cmds:
        _, _, _, sink_stdout = _run_pipeline_timed(
            [filter_cmd, sink_cmd], stdin_path=input_path, capture_stdout=True
        )
        assembled_outputs[sink_name] = json.loads(sink_stdout.decode("utf-8"))

    assembled_bundle = {
        "outputs": dict(sorted(assembled_outputs.items())),
        "recipe": expected_obj["recipe"],
        "schemaVersion": expected_obj["schemaVersion"],
    }
    assembled_canonical = (
        json.dumps(assembled_bundle, separators=(",", ":"), sort_keys=True) + "\n"
    ).encode("utf-8")
    if assembled_bundle != expected_obj or assembled_canonical != expected_out:
        raise RuntimeError(
            f"3-pass sequential bundle diverged from ADR-0009 single-pass fan-out on {workload}"
        )

    def _run_three_pass_once() -> tuple[float, int, int]:
        total_ms = 0.0
        max_pass_sum_rss = 0
        max_single_stage_rss = 0
        for _, sink_cmd in sink_cmds:
            ms, sum_rss, max_stage_rss, _ = _run_pipeline_timed(
                [filter_cmd, sink_cmd], stdin_path=input_path, capture_stdout=False
            )
            total_ms += ms
            if sum_rss > max_pass_sum_rss:
                max_pass_sum_rss = sum_rss
            if max_stage_rss > max_single_stage_rss:
                max_single_stage_rss = max_stage_rss
        return total_ms, max_pass_sum_rss, max_single_stage_rss

    extra_warmup = max(0, warmup - 1)
    input_mb = input_meta["bytes"] / 1e6

    # Mode 1: ADR-0009 single-pass 1->3 fan-out (`moonwater run-recipe`).
    for _ in range(extra_warmup):
        _run_child_timed(recipe_cmd)
    fanout_times: list[float] = []
    fanout_rss: list[int] = []
    for _ in range(reps):
        ms, rss = _run_child_timed(recipe_cmd)
        fanout_times.append(ms)
        fanout_rss.append(rss)

    # Mode 2: 3 separate sequential `seq-filter | <sink>` passes.
    for _ in range(extra_warmup):
        _run_three_pass_once()
    seq_pass_times: list[float] = []
    seq_pass_rss: list[int] = []
    seq_pass_max_stage_rss: list[int] = []
    for _ in range(reps):
        ms, pass_sum_rss, max_stage_rss = _run_three_pass_once()
        seq_pass_times.append(ms)
        seq_pass_rss.append(pass_sum_rss)
        seq_pass_max_stage_rss.append(max_stage_rss)

    fanout_stats = summarize_ms(fanout_times)
    seq_stats = summarize_ms(seq_pass_times)
    fanout_rss_sorted = sorted(fanout_rss)
    seq_rss_sorted = sorted(seq_pass_rss)
    seq_stage_sorted = sorted(seq_pass_max_stage_rss)

    fanout_tp = (
        round(input_mb / (fanout_stats["medianMs"] / 1e3), 2)
        if fanout_stats["medianMs"] > 0
        else None
    )
    seq_tp = (
        round(input_mb / (seq_stats["medianMs"] / 1e3), 2)
        if seq_stats["medianMs"] > 0
        else None
    )
    speedup = (
        round(seq_stats["medianMs"] / fanout_stats["medianMs"], 2)
        if fanout_stats["medianMs"] > 0
        else None
    )

    return [
        {
            "workload": workload,
            "mode": "single-pass-fanout",
            "label": f"{workload}: moonwater run-recipe (ADR-0009 single-pass 1->3 fan-out)",
            "inputBytes": input_meta["bytes"],
            "inputRecords": input_meta.get("records", 0),
            "warmup": warmup,
            "reps": reps,
            **fanout_stats,
            "throughputMBs": fanout_tp,
            "medianPeakRssBytes": fanout_rss_sorted[len(fanout_rss_sorted) // 2],
            "maxPeakRssBytes": fanout_rss_sorted[-1],
            "peakRssKind": "single-process-maxrss",
            "intermediateDiskBytes": 0,
            "speedupVsThreePass": speedup,
            "bundleEquivalenceVerified": True,
            "note": (
                "Single-pass 1->3 fan-out: reads and filters FASTQ once and tees filtered bytes "
                "concurrently over bounded 1 MiB pipes into seq-stats, seq-qual, and seq-kmer."
            ),
        },
        {
            "workload": workload,
            "mode": "three-pass-sequential",
            "label": f"{workload}: 3-pass sequential (filter|stats + filter|qual + filter|kmer)",
            "inputBytes": input_meta["bytes"],
            "inputRecords": input_meta.get("records", 0),
            "warmup": warmup,
            "reps": reps,
            **seq_stats,
            "throughputMBs": seq_tp,
            "medianPeakRssBytes": seq_rss_sorted[len(seq_rss_sorted) // 2],
            "maxPeakRssBytes": seq_rss_sorted[-1],
            "maxSingleStageMedianPeakRssBytes": seq_stage_sorted[len(seq_stage_sorted) // 2],
            "peakRssKind": "max-pass-sum-stages-maxrss",
            "intermediateDiskBytes": 0,
            "speedupVsThreePass": 1.0,
            "bundleEquivalenceVerified": True,
            "note": (
                "Runs 3 separate sequential OS-pipe passes (seq-filter|seq-stats, seq-filter|seq-qual, "
                "seq-filter|seq-kmer), re-reading and re-filtering the input FASTQ 3 times; "
                "exact canonical JSON bundle equivalence verified before timing."
            ),
        },
    ]


def bench_native(
    label: str,
    tool_id: str,
    cmd: list[str],
    input_meta: dict[str, int],
    binary_path: Path,
    warmup: int,
    reps: int,
    stdin_path: Path | None = None,
    check_json_stdout: bool = False,
    note: str | None = None,
) -> dict[str, Any]:
    """Benchmark a native executable over `warmup` + `reps` runs."""
    # Correctness sanity check + warmup before timing.
    if check_json_stdout:
        stdin_fh = stdin_path.open("rb") if stdin_path is not None else None
        try:
            res = subprocess.run(
                cmd,
                stdin=stdin_fh if stdin_fh is not None else subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=True,
            )
            json.loads(res.stdout.decode("utf-8"))
        finally:
            if stdin_fh is not None:
                stdin_fh.close()
        extra_warmup = max(0, warmup - 1)
    else:
        extra_warmup = warmup

    for _ in range(extra_warmup):
        _run_child_timed(cmd, stdin_path=stdin_path)

    times_ms: list[float] = []
    rss_samples: list[int] = []
    for _ in range(reps):
        elapsed_ms, rss_bytes = _run_child_timed(cmd, stdin_path=stdin_path)
        times_ms.append(elapsed_ms)
        rss_samples.append(rss_bytes)

    stats = summarize_ms(times_ms)
    rss_sorted = sorted(rss_samples)
    median_rss = rss_sorted[len(rss_sorted) // 2]
    max_rss = rss_sorted[-1]
    input_mb = input_meta["bytes"] / 1e6
    median_s = stats["medianMs"] / 1e3
    throughput = round(input_mb / median_s, 2) if median_s > 0 else None
    records_per_sec = (
        round(input_meta["records"] / median_s, 1)
        if median_s > 0 and input_meta.get("records", 0) > 0
        else None
    )

    result = {
        "label": label,
        "toolId": tool_id,
        "target": "native",
        "command": " ".join(cmd),
        "inputBytes": input_meta["bytes"],
        "inputRecords": input_meta.get("records", 0),
        "inputBases": input_meta.get("bases", 0),
        "binaryBytes": binary_path.stat().st_size,
        "warmup": warmup,
        "reps": reps,
        **stats,
        "throughputMBs": throughput,
        "recordsPerSec": records_per_sec,
        "medianPeakRssBytes": median_rss,
        "maxPeakRssBytes": max_rss,
    }
    if note:
        result["note"] = note
    return result


def _resolve_thread_counts(spec: str | None) -> list[int]:
    """Resolve explicit `--thread-counts` specification or default `[1, min(4, cpu_count)]`."""
    if spec is not None:
        raw = spec.strip().lower()
        if raw in ("", "none", "off", "skip"):
            return []
        counts: list[int] = []
        for token in raw.split(","):
            tok = token.strip()
            if not tok:
                continue
            try:
                n = int(tok)
            except ValueError as exc:
                raise SystemExit(f"invalid --thread-counts value: {tok!r}") from exc
            if n < 1:
                raise SystemExit(f"--thread-counts values must be >= 1, got {n}")
            if n not in counts:
                counts.append(n)
        if not counts:
            return []
        if 1 not in counts:
            counts.insert(0, 1)
        return counts

    cpus = os.cpu_count() or 1
    if cpus < 2:
        return [1]
    target = min(4, cpus)
    return [1, target] if target > 1 else [1]


def _capture_stdout_sha256(cmd: list[str], check_json: bool = False) -> str:
    """Run command once and return the SHA-256 hex digest of its exact stdout bytes."""
    proc = subprocess.run(
        cmd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=True,
    )
    if check_json:
        json.loads(proc.stdout.decode("utf-8"))
    return hashlib.sha256(proc.stdout).hexdigest()


def bench_threading_scaling(
    *,
    workload: str,
    tool_id: str,
    base_cmd: list[str],
    input_path: Path,
    input_meta: dict[str, int],
    binary_path: Path,
    thread_counts: list[int],
    warmup: int,
    reps: int,
    check_json_stdout: bool = False,
) -> list[dict[str, Any]]:
    """Measure ADR-0006 `--threads <N>` scaling and verify bit-for-bit identical stdout SHA-256."""
    if not thread_counts:
        return []

    ordered_counts = [1] + [t for t in thread_counts if t != 1]
    digests: dict[int, str] = {}
    cmds: dict[int, list[str]] = {}
    for threads in ordered_counts:
        cmd = [*base_cmd, "--threads", str(threads), str(input_path)]
        cmds[threads] = cmd
        digests[threads] = _capture_stdout_sha256(cmd, check_json=check_json_stdout)

    baseline_sha = digests[1]
    for threads, digest in digests.items():
        if digest != baseline_sha:
            raise RuntimeError(
                f"ADR-0006 scheduling invariance violated on {workload}: "
                f"--threads {threads} SHA-256 ({digest}) != --threads 1 ({baseline_sha})"
            )

    extra_warmup = max(0, warmup - 1)
    entries: list[dict[str, Any]] = []
    baseline_median_ms: float | None = None
    input_mb = input_meta["bytes"] / 1e6

    for threads in ordered_counts:
        cmd = cmds[threads]
        for _ in range(extra_warmup):
            _run_child_timed(cmd)

        times_ms: list[float] = []
        rss_samples: list[int] = []
        for _ in range(reps):
            elapsed_ms, rss_bytes = _run_child_timed(cmd)
            times_ms.append(elapsed_ms)
            rss_samples.append(rss_bytes)

        stats = summarize_ms(times_ms)
        rss_sorted = sorted(rss_samples)
        median_rss = rss_sorted[len(rss_sorted) // 2]
        max_rss = rss_sorted[-1]
        median_ms = stats["medianMs"]
        median_s = median_ms / 1e3
        throughput = round(input_mb / median_s, 2) if median_s > 0 else None
        records_per_sec = (
            round(input_meta["records"] / median_s, 1)
            if median_s > 0 and input_meta.get("records", 0) > 0
            else None
        )
        if threads == 1:
            baseline_median_ms = median_ms
            speedup = 1.0
        else:
            speedup = (
                round(baseline_median_ms / median_ms, 2)
                if baseline_median_ms is not None and median_ms > 0
                else None
            )

        entries.append(
            {
                "workload": workload,
                "toolId": tool_id,
                "threads": threads,
                "command": " ".join(cmd),
                "inputBytes": input_meta["bytes"],
                "inputRecords": input_meta.get("records", 0),
                "inputBases": input_meta.get("bases", 0),
                "binaryBytes": binary_path.stat().st_size,
                "warmup": warmup,
                "reps": reps,
                **stats,
                "throughputMBs": throughput,
                "recordsPerSec": records_per_sec,
                "medianPeakRssBytes": median_rss,
                "maxPeakRssBytes": max_rss,
                "speedupVsSingleThread": speedup,
                "outputSha256": digests[threads],
                "outputIdenticalToSingleThread": True,
            }
        )

    return entries


def bench_wasm(
    label: str,
    tool_id: str,
    wasm_path: Path,
    input_path: Path | None,
    input_meta: dict[str, int],
    config: dict[str, Any],
    warmup: int,
    reps: int,
    inner_iters: int = 1,
    note: str | None = None,
    input_ports: dict[str, Path] | None = None,
) -> dict[str, Any]:
    """Benchmark a `moonwater-abi-v1` or `moonwater-abi-v2` WASM module using `benchmarks/wasm_bench.mjs`."""
    cmd = [
        "node",
        str(WASM_BENCH_SCRIPT),
        "--wasm",
        str(wasm_path),
    ]
    if input_ports is not None:
        for port_name, port_path in sorted(input_ports.items()):
            cmd.extend(["--input-port", f"{port_name}={port_path}"])
    elif input_path is not None:
        cmd.extend(["--input", str(input_path)])
    else:
        raise ValueError("bench_wasm requires either input_path or input_ports")
    cmd.extend([
        "--config",
        json.dumps(config, sort_keys=True, separators=(",", ":")),
        "--warmup",
        str(warmup),
        "--reps",
        str(reps),
        "--inner-iters",
        str(inner_iters),
    ])
    raw = subprocess.check_output(cmd, cwd=REPO_ROOT, text=True)
    data = json.loads(raw)
    result = {
        "label": label,
        "toolId": tool_id,
        "target": "wasm32-unknown-unknown",
        "abiVersion": data.get("abiVersion", 2 if input_ports is not None else 1),
        "inputBytes": input_meta["bytes"],
        "inputRecords": input_meta.get("records", 0),
        "inputBases": input_meta.get("bases", 0),
        "wasmBytes": data["wasmBytes"],
        "hostImports": data["hostImports"],
        "wasmLinearMemoryBytes": data["wasmLinearMemoryBytes"],
        "compileMedianMs": round(data["compile"]["medianMs"], 4),
        "copyInMedianMs": round(data["copyIn"]["medianMs"], 4),
        "executeMedianMs": round(data["execute"]["medianMs"], 4),
        "executeIqrMs": round(data["execute"]["iqrMs"], 4),
        "copyOutMedianMs": round(data["copyOut"]["medianMs"], 4),
        "totalMedianMs": round(data["total"]["medianMs"], 4),
        "totalIqrMs": round(data["total"]["iqrMs"], 4),
        "executeThroughputMBs": (
            round(data["executeThroughputMBs"], 2)
            if data["executeThroughputMBs"] is not None
            else None
        ),
        "totalThroughputMBs": (
            round(data["totalThroughputMBs"], 2)
            if data["totalThroughputMBs"] is not None
            else None
        ),
        "warmup": warmup,
        "reps": reps,
        "innerIters": inner_iters,
    }
    if note:
        result["note"] = note
    return result


# ---------------------------------------------------------------------------
# Optional reference comparisons (Python stdlib + seqkit -j 1 if installed)
# ---------------------------------------------------------------------------

def bench_python_references(
    fastq_path: Path,
    fastq_meta: dict[str, int],
    fasta_path: Path,
    fasta_meta: dict[str, int],
    warmup: int,
    reps: int,
    vcf_path: Path | None = None,
    vcf_meta: dict[str, int] | None = None,
    bed_a_path: Path | None = None,
    bed_b_path: Path | None = None,
    bed_intersect_meta: dict[str, int] | None = None,
    vcf_panel_bed_path: Path | None = None,
    vcf_bed_intersect_meta: dict[str, int] | None = None,
    pair_r1_path: Path | None = None,
    pair_r2_path: Path | None = None,
    pair_meta: dict[str, int] | None = None,
    trim_fastq_path: Path | None = None,
    trim_fastq_meta: dict[str, int] | None = None,
    chrom_sizes_path: Path | None = None,
    bed_complement_meta: dict[str, int] | None = None,
    bed6_path: Path | None = None,
    bed_slop_meta: dict[str, int] | None = None,
    vcf_norm_ref_path: Path | None = None,
    vcf_norm_vcf_path: Path | None = None,
    vcf_norm_meta: dict[str, int] | None = None,
    vcf_conc_truth_path: Path | None = None,
    vcf_conc_query_path: Path | None = None,
    vcf_conc_meta: dict[str, int] | None = None,
    gff_path: Path | None = None,
    gff_meta: dict[str, int] | None = None,
    bam_path: Path | None = None,
    bam_meta: dict[str, int] | None = None,
    bed_map_targets_path: Path | None = None,
    bed_map_values_path: Path | None = None,
    bed_map_meta: dict[str, int] | None = None,
    bed_sample_path: Path | None = None,
    bed_sample_meta: dict[str, int] | None = None,
    mod_bam_path: Path | None = None,
    mod_bam_meta: dict[str, int] | None = None,
    bam_depth_targets_path: Path | None = None,
    bam_depth_meta: dict[str, int] | None = None,
    bed_windows_meta: dict[str, int] | None = None,
    bed_nuc_bed_path: Path | None = None,
    bed_nuc_ref_path: Path | None = None,
    bed_nuc_meta: dict[str, int] | None = None,
    bam_allele_sites_path: Path | None = None,
    bam_allele_counts_meta: dict[str, int] | None = None,
    chrom_aliases_path: Path | None = None,
    chrom_rename_bed_meta: dict[str, int] | None = None,
    chrom_rename_vcf_meta: dict[str, int] | None = None,
) -> list[dict[str, Any]]:
    """Run clean pure-Python stdlib equivalents as a transparent baseline."""
    results: list[dict[str, Any]] = []

    py_stats_code = (
        "import sys\n"
        "f = open(sys.argv[1], 'rb')\n"
        "n = 0; b = 0; gc = 0; ls = []\n"
        "while True:\n"
        "    h = f.readline()\n"
        "    if not h: break\n"
        "    s = f.readline().rstrip(b'\\r\\n'); f.readline(); f.readline()\n"
        "    n += 1; l = len(s); b += l; ls.append(l)\n"
        "    gc += s.count(b'G') + s.count(b'g') + s.count(b'C') + s.count(b'c')\n"
        "ls.sort(reverse=True)\n"
        "print(n, b, gc, ls[0] if ls else 0)\n"
    )
    results.append(
        bench_native(
            label="python3-stdlib stats (FASTQ baseline)",
            tool_id="reference.python3-stdlib",
            cmd=[sys.executable, "-c", py_stats_code, str(fastq_path)],
            input_meta=fastq_meta,
            binary_path=Path(sys.executable),
            warmup=warmup,
            reps=min(reps, 3),
        )
    )

    py_revcomp_code = (
        "import sys\n"
        "tbl = bytes.maketrans(b'ACGTRYSWKMBDHVNacgtryswkmbdhvn', b'TGCAYRSWMKVHDBNtgcayrswmkvhdbn')\n"
        "f = open(sys.argv[1], 'rb')\n"
        "out = sys.stdout.buffer\n"
        "while True:\n"
        "    h = f.readline()\n"
        "    if not h: break\n"
        "    s = f.readline().rstrip(b'\\r\\n'); f.readline(); q = f.readline().rstrip(b'\\r\\n')\n"
        "    out.write(h)\n"
        "    out.write(s.translate(tbl)[::-1] + b'\\n')\n"
        "    out.write(b'+\\n')\n"
        "    out.write(q[::-1] + b'\\n')\n"
    )
    results.append(
        bench_native(
            label="python3-stdlib revcomp (FASTQ baseline)",
            tool_id="reference.python3-stdlib",
            cmd=[sys.executable, "-c", py_revcomp_code, str(fastq_path)],
            input_meta=fastq_meta,
            binary_path=Path(sys.executable),
            warmup=warmup,
            reps=min(reps, 3),
        )
    )

    py_redact_code = (
        "import sys\n"
        "MASK = 0xFFFFFFFFFFFFFFFF\n"
        "state = 42\n"
        "UP = b'ACGT'; LO = b'acgt'\n"
        "UP_SET = frozenset(UP); LO_SET = frozenset(LO)\n"
        "out = sys.stdout.buffer\n"
        "idx = 0\n"
        "with open(sys.argv[1], 'rb') as f:\n"
        "    while True:\n"
        "        h = f.readline()\n"
        "        if not h: break\n"
        "        s = f.readline().rstrip(b'\\r\\n'); f.readline(); q = f.readline().rstrip(b'\\r\\n')\n"
        "        idx += 1\n"
        "        buf = bytearray(len(s))\n"
        "        for i, b in enumerate(s):\n"
        "            if b in UP_SET:\n"
        "                state = (state + 0x9E3779B97F4A7C15) & MASK\n"
        "                z = state\n"
        "                z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK\n"
        "                z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK\n"
        "                buf[i] = UP[(z ^ (z >> 31)) & 3]\n"
        "            elif b in LO_SET:\n"
        "                state = (state + 0x9E3779B97F4A7C15) & MASK\n"
        "                z = state\n"
        "                z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK\n"
        "                z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK\n"
        "                buf[i] = LO[(z ^ (z >> 31)) & 3]\n"
        "            else:\n"
        "                buf[i] = b\n"
        "        out.write(f'@read_{idx:06d}\\n'.encode('ascii'))\n"
        "        out.write(buf); out.write(b'\\n+\\n'); out.write(q); out.write(b'\\n')\n"
    )
    results.append(
        bench_native(
            label="python3-stdlib redact (FASTQ SplitMix64 baseline)",
            tool_id="reference.python3-stdlib",
            cmd=[sys.executable, "-c", py_redact_code, str(fastq_path)],
            input_meta=fastq_meta,
            binary_path=Path(sys.executable),
            warmup=warmup,
            reps=min(reps, 3),
        )
    )

    if trim_fastq_path is not None and trim_fastq_meta:
        py_seq_trim_code = (
            "import sys\n"
            "ADAPTER = b'AGATCGGAAG'; M = len(ADAPTER); MIN_OV = 5; T = 20; MIN_LEN = 30\n"
            "out = sys.stdout.buffer\n"
            "with open(sys.argv[1], 'rb') as f:\n"
            "    while True:\n"
            "        h = f.readline()\n"
            "        if not h: break\n"
            "        s = f.readline().rstrip(b'\\r\\n'); f.readline(); q = f.readline().rstrip(b'\\r\\n')\n"
            "        for qb in q:\n"
            "            if qb < 33 or qb > 126: raise ValueError('bad phred')\n"
            "        su = s.upper(); end = len(s)\n"
            "        pos = su.find(ADAPTER)\n"
            "        if pos != -1:\n"
            "            end = pos\n"
            "        else:\n"
            "            max_ov = min(end, M - 1)\n"
            "            for ov in range(max_ov, MIN_OV - 1, -1):\n"
            "                if su[end - ov:end] == ADAPTER[:ov]:\n"
            "                    end -= ov; break\n"
            "        running = 0; max_sum = 0; cut = end\n"
            "        for i in range(end - 1, -1, -1):\n"
            "            running += T - (q[i] - 33)\n"
            "            if running > max_sum:\n"
            "                max_sum = running; cut = i\n"
            "        if cut >= MIN_LEN:\n"
            "            out.write(h); out.write(s[:cut] + b'\\n+\\n' + q[:cut] + b'\\n')\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib seq-trim (FASTQ 3' adapter + Mott Q20 baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[sys.executable, "-c", py_seq_trim_code, str(trim_fastq_path)],
                input_meta=trim_fastq_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if vcf_path is not None and vcf_meta:
        py_vcf_stats_code = (
            "import sys\n"
            "ACGT = frozenset('ACGT')\n"
            "TS = frozenset((('A','G'),('G','A'),('C','T'),('T','C')))\n"
            "rec = pss = snp = ts = tv = ind = mnp = multi = oth = 0\n"
            "chroms = {}\n"
            "with open(sys.argv[1], 'r', encoding='ascii') as f:\n"
            "    for line in f:\n"
            "        if line[0] == '#': continue\n"
            "        cols = line.rstrip('\\r\\n').split('\\t', 7)\n"
            "        chrom = cols[0]; ref = cols[3].upper(); alt_s = cols[4]; flt = cols[6]\n"
            "        c = chroms.get(chrom)\n"
            "        if c is None:\n"
            "            c = [0,0,0,0,0,0,0,0,0]; chroms[chrom] = c\n"
            "        rec += 1; c[0] += 1\n"
            "        if flt == 'PASS': pss += 1; c[1] += 1\n"
            "        if alt_s == '.': oth += 1; c[8] += 1; continue\n"
            "        alts = alt_s.split(',')\n"
            "        if len(alts) > 1: multi += 1; c[7] += 1\n"
            "        ref_ok = all(ch in ACGT for ch in ref)\n"
            "        rlen = len(ref)\n"
            "        for a in alts:\n"
            "            au = a.upper()\n"
            "            if not (ref_ok and au and all(ch in ACGT for ch in au)):\n"
            "                oth += 1; c[8] += 1\n"
            "            elif rlen == 1 and len(au) == 1 and ref != au:\n"
            "                snp += 1; c[2] += 1\n"
            "                if (ref, au) in TS: ts += 1; c[3] += 1\n"
            "                else: tv += 1; c[4] += 1\n"
            "            elif rlen != len(au): ind += 1; c[5] += 1\n"
            "            elif rlen > 1 and ref != au: mnp += 1; c[6] += 1\n"
            "            else: oth += 1; c[8] += 1\n"
            "print(len(chroms), rec, pss, snp, ts, tv, ind, mnp, multi, oth)\n"
        )
        py_vcf_filter_code = (
            "import re, sys\n"
            "from decimal import Decimal\n"
            "QUAL_RE = re.compile(r'^(?:[0-9]+(?:\\.[0-9]*)?|\\.[0-9]+)(?:[eE][+-]?[0-9]+)?$')\n"
            "min_q = Decimal(30)\n"
            "out = sys.stdout.buffer\n"
            "with open(sys.argv[1], 'r', encoding='ascii') as f:\n"
            "    for line in f:\n"
            "        if line[0] == '#':\n"
            "            out.write(line.encode('ascii'))\n"
            "            continue\n"
            "        cols = line.rstrip('\\r\\n').split('\\t', 7)\n"
            "        alt = cols[4]; qual = cols[5]; flt = cols[6]\n"
            "        if qual == '.': continue\n"
            "        if not QUAL_RE.match(qual): raise ValueError(qual)\n"
            "        if Decimal(qual) < min_q: continue\n"
            "        if flt != 'PASS': continue\n"
            "        if alt == '.' or ',' in alt: continue\n"
            "        out.write(line.encode('ascii'))\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib vcf-filter (VCF 4.2 Decimal baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[sys.executable, "-c", py_vcf_filter_code, str(vcf_path)],
                input_meta=vcf_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

        results.append(
            bench_native(
                label="python3-stdlib vcf-stats (VCF 4.2 baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[sys.executable, "-c", py_vcf_stats_code, str(vcf_path)],
                input_meta=vcf_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if bed_a_path is not None and bed_b_path is not None and bed_intersect_meta:
        py_bed_intersect_code = (
            "import sys\n"
            "def load_merge(p):\n"
            "    by_c = {}\n"
            "    with open(p, 'r', encoding='ascii') as f:\n"
            "        for line in f:\n"
            "            if not line or line[0] == '#' or line.startswith(('track ', 'track\\t', 'browser ', 'browser\\t')):\n"
            "                continue\n"
            "            s = line.strip()\n"
            "            if not s: continue\n"
            "            c, st, en = s.split('\\t', 3)[:3]\n"
            "            by_c.setdefault(c, []).append((int(st), int(en)))\n"
            "    merged = {}\n"
            "    for c, ivs in by_c.items():\n"
            "        ivs.sort()\n"
            "        m = []\n"
            "        cs, ce = ivs[0]\n"
            "        for st, en in ivs[1:]:\n"
            "            if st <= ce:\n"
            "                if en > ce: ce = en\n"
            "            else:\n"
            "                m.append((cs, ce)); cs, ce = st, en\n"
            "        m.append((cs, ce))\n"
            "        merged[c] = m\n"
            "    return merged\n"
            "a = load_merge(sys.argv[1]); b = load_merge(sys.argv[2])\n"
            "out = sys.stdout.buffer\n"
            "for c in sorted(a.keys() & b.keys()):\n"
            "    la = a[c]; lb = b[c]; i = j = 0; na = len(la); nb = len(lb)\n"
            "    buf = []\n"
            "    while i < na and j < nb:\n"
            "        as_, ae = la[i]; bs, be = lb[j]\n"
            "        lo = as_ if as_ > bs else bs\n"
            "        hi = ae if ae < be else be\n"
            "        if lo < hi:\n"
            "            buf.append(f'{c}\\t{lo}\\t{hi}\\n'.encode('ascii'))\n"
            "        if ae < be: i += 1\n"
            "        else: j += 1\n"
            "    if buf: out.write(b''.join(buf))\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib bed-intersect (BED3 intersect baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_bed_intersect_code,
                    str(bed_a_path),
                    str(bed_b_path),
                ],
                input_meta=bed_intersect_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if bed_a_path is not None and chrom_sizes_path is not None and bed_complement_meta:
        py_bed_complement_code = (
            "import sys\n"
            "genome = []\n"
            "gmap = {}\n"
            "with open(sys.argv[2], 'r', encoding='ascii') as gf:\n"
            "    for line in gf:\n"
            "        s = line.strip()\n"
            "        if not s or s[0] == '#': continue\n"
            "        cols = s.split('\\t')\n"
            "        c, sz = cols[0], int(cols[1])\n"
            "        genome.append((c, sz)); gmap[c] = sz\n"
            "by_c = {}\n"
            "with open(sys.argv[1], 'r', encoding='ascii') as f:\n"
            "    for line in f:\n"
            "        if not line or line[0] == '#' or line.startswith(('track ', 'track\\t', 'browser ', 'browser\\t')):\n"
            "            continue\n"
            "        s = line.strip()\n"
            "        if not s: continue\n"
            "        c, st, en = s.split('\\t', 3)[:3]\n"
            "        by_c.setdefault(c, []).append((int(st), int(en)))\n"
            "out = sys.stdout.buffer\n"
            "for c, sz in genome:\n"
            "    ivs = by_c.get(c)\n"
            "    if not ivs:\n"
            "        out.write(f'{c}\\t0\\t{sz}\\n'.encode('ascii')); continue\n"
            "    ivs.sort()\n"
            "    cur = 0; buf = []\n"
            "    cs, ce = ivs[0]\n"
            "    for st, en in ivs[1:]:\n"
            "        if st <= ce:\n"
            "            if en > ce: ce = en\n"
            "        else:\n"
            "            if cur < cs: buf.append(f'{c}\\t{cur}\\t{cs}\\n'.encode('ascii'))\n"
            "            cur = ce; cs, ce = st, en\n"
            "    if cur < cs: buf.append(f'{c}\\t{cur}\\t{cs}\\n'.encode('ascii'))\n"
            "    cur = ce\n"
            "    if cur < sz: buf.append(f'{c}\\t{cur}\\t{sz}\\n'.encode('ascii'))\n"
            "    if buf: out.write(b''.join(buf))\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib bed-complement (BED3 genome-order baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_bed_complement_code,
                    str(bed_a_path),
                    str(chrom_sizes_path),
                ],
                input_meta=bed_complement_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if bed6_path is not None and chrom_sizes_path is not None and bed_slop_meta:
        py_bed_slop_code = (
            "import sys\n"
            "gmap = {}\n"
            "with open(sys.argv[2], 'r', encoding='ascii') as gf:\n"
            "    for line in gf:\n"
            "        s = line.strip()\n"
            "        if not s or s[0] == '#': continue\n"
            "        cols = s.split('\\t')\n"
            "        gmap[cols[0]] = int(cols[1])\n"
            "L = 100; R = 250\n"
            "out = sys.stdout.buffer\n"
            "buf = []\n"
            "with open(sys.argv[1], 'r', encoding='ascii') as f:\n"
            "    for line in f:\n"
            "        if not line or line[0] == '#' or line.startswith(('track ', 'track\\t', 'browser ', 'browser\\t')):\n"
            "            continue\n"
            "        s = line.rstrip('\\r\\n')\n"
            "        if not s: continue\n"
            "        cols = s.split('\\t', 6)\n"
            "        c = cols[0]; sz = gmap[c]; st = int(cols[1]); en = int(cols[2]); strand = cols[5]\n"
            "        al, ar = (L, R) if strand == '+' else (R, L)\n"
            "        ns = st - al if st > al else 0\n"
            "        ne = en + ar; ne = sz if ne > sz else ne\n"
            "        rest = '\\t'.join(cols[3:])\n"
            "        buf.append(f'{c}\\t{ns}\\t{ne}\\t{rest}\\n'.encode('ascii'))\n"
            "        if len(buf) >= 8000:\n"
            "            out.write(b''.join(buf)); buf.clear()\n"
            "if buf: out.write(b''.join(buf))\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib bed-slop (BED6 strand-aware baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_bed_slop_code,
                    str(bed6_path),
                    str(chrom_sizes_path),
                ],
                input_meta=bed_slop_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if vcf_path is not None and vcf_panel_bed_path is not None and vcf_bed_intersect_meta:
        py_vcf_bed_code = (
            "import bisect, sys\n"
            "by_c = {}\n"
            "with open(sys.argv[2], 'r', encoding='ascii') as f:\n"
            "    for line in f:\n"
            "        if not line or line[0] == '#' or line.startswith(('track ', 'track\\t', 'browser ', 'browser\\t')):\n"
            "            continue\n"
            "        s = line.strip()\n"
            "        if not s: continue\n"
            "        c, st, en = s.split('\\t', 3)[:3]\n"
            "        by_c.setdefault(c, []).append((int(st), int(en)))\n"
            "starts = {}; ends = {}\n"
            "for c, ivs in by_c.items():\n"
            "    ivs.sort()\n"
            "    ms = []; me = []\n"
            "    cs, ce = ivs[0]\n"
            "    for st, en in ivs[1:]:\n"
            "        if st <= ce:\n"
            "            if en > ce: ce = en\n"
            "        else:\n"
            "            ms.append(cs); me.append(ce); cs, ce = st, en\n"
            "    ms.append(cs); me.append(ce)\n"
            "    starts[c] = ms; ends[c] = me\n"
            "out = sys.stdout.buffer\n"
            "with open(sys.argv[1], 'r', encoding='ascii') as f:\n"
            "    for line in f:\n"
            "        if line[0] == '#':\n"
            "            out.write(line.encode('ascii')); continue\n"
            "        cols = line.split('\\t', 5)\n"
            "        c = cols[0]\n"
            "        ms = starts.get(c)\n"
            "        if ms is None: continue\n"
            "        vs = int(cols[1]) - 1; ve = vs + len(cols[3])\n"
            "        idx = bisect.bisect_left(ends[c], vs + 1)\n"
            "        if idx < len(ms) and ms[idx] < ve:\n"
            "            out.write(line.encode('ascii'))\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib vcf-bed-intersect (VCF 4.2 x BED3 keep baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_vcf_bed_code,
                    str(vcf_path),
                    str(vcf_panel_bed_path),
                ],
                input_meta=vcf_bed_intersect_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if pair_r1_path is not None and pair_r2_path is not None and pair_meta:
        py_pair_check_code = (
            "import sys\n"
            "def read_rec(f):\n"
            "    h = f.readline()\n"
            "    if not h: return None\n"
            "    s = f.readline().rstrip(b'\\r\\n')\n"
            "    p = f.readline()\n"
            "    q = f.readline().rstrip(b'\\r\\n')\n"
            "    if not h.startswith(b'@') or not p.startswith(b'+') or len(s) != len(q):\n"
            "        raise ValueError('malformed FASTQ')\n"
            "    tok = h[1:].rstrip(b'\\r\\n').split(None, 1)[0]\n"
            "    return tok, len(s)\n"
            "matched = mism = r1_n = r2_n = r1_b = r2_b = 0\n"
            "with open(sys.argv[1], 'rb') as f1, open(sys.argv[2], 'rb') as f2:\n"
            "    while True:\n"
            "        a = read_rec(f1); b = read_rec(f2)\n"
            "        if a is None and b is None: break\n"
            "        if a is not None and b is not None:\n"
            "            t1, l1 = a; t2, l2 = b\n"
            "            r1_n += 1; r2_n += 1; r1_b += l1; r2_b += l2\n"
            "            if t1.endswith(b'/2') or t1 == b'/1' or t2.endswith(b'/1') or t2 == b'/2':\n"
            "                mism += 1\n"
            "            else:\n"
            "                b1 = t1[:-2] if t1.endswith(b'/1') else t1\n"
            "                b2 = t2[:-2] if t2.endswith(b'/2') else t2\n"
            "                if b1 == b2: matched += 1\n"
            "                else: mism += 1\n"
            "        elif a is not None:\n"
            "            r1_n += 1; r1_b += a[1]; mism += 1\n"
            "        else:\n"
            "            r2_n += 1; r2_b += b[1]; mism += 1\n"
            "print(matched, mism, r1_n, r2_n, r1_b, r2_b)\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib fastq-pair-check (paired FASTQ illumina baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_pair_check_code,
                    str(pair_r1_path),
                    str(pair_r2_path),
                ],
                input_meta=pair_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if (
        vcf_norm_ref_path is not None
        and vcf_norm_vcf_path is not None
        and vcf_norm_meta
    ):
        py_vcf_norm_code = (
            "import sys\n"
            "ref = {}; cur = None; parts = []\n"
            "with open(sys.argv[1], 'r') as rf:\n"
            "    for line in rf:\n"
            "        if line.startswith('>'):\n"
            "            if cur is not None: ref[cur] = ''.join(parts)\n"
            "            cur = line[1:].strip().split()[0]; parts = []\n"
            "        else:\n"
            "            parts.append(line.strip().upper())\n"
            "    if cur is not None: ref[cur] = ''.join(parts)\n"
            "nt = set('ACGTN')\n"
            "out = sys.stdout.write\n"
            "with open(sys.argv[2], 'r') as vf:\n"
            "    for line in vf:\n"
            "        if line.startswith('#'):\n"
            "            out(line); continue\n"
            "        cols = line.rstrip('\\r\\n').split('\\t')\n"
            "        chrom = cols[0]; pos = int(cols[1]); r = cols[3].upper(); alts = cols[4].split(',')\n"
            "        seq = ref[chrom]\n"
            "        if seq[pos - 1 : pos - 1 + len(r)] != r:\n"
            "            raise ValueError('ref mismatch')\n"
            "        up_alts = [a.upper() for a in alts]\n"
            "        if cols[4] == '.' or not (set(r) <= nt) or any(not (a and set(a) <= nt) for a in up_alts):\n"
            "            out(line); continue\n"
            "        alleles = [r] + up_alts\n"
            "        if all(a == alleles[0] for a in alleles[1:]):\n"
            "            out(line); continue\n"
            "        while all(a[-1] == alleles[0][-1] for a in alleles):\n"
            "            c = alleles[0][-1]\n"
            "            alleles = [a[:-1] for a in alleles]\n"
            "            if any(not a for a in alleles):\n"
            "                if pos == 1:\n"
            "                    alleles = [a + c for a in alleles]; break\n"
            "                pos -= 1; b = seq[pos - 1]\n"
            "                alleles = [b + a for a in alleles]\n"
            "        while all(len(a) >= 2 for a in alleles) and all(a[0] == alleles[0][0] for a in alleles):\n"
            "            alleles = [a[1:] for a in alleles]; pos += 1\n"
            "        cols[1] = str(pos); cols[3] = alleles[0]; cols[4] = ','.join(alleles[1:])\n"
            "        out('\\t'.join(cols) + '\\n')\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib vcf-normalize (Tan et al. VCF 4.2 x FASTA baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_vcf_norm_code,
                    str(vcf_norm_ref_path),
                    str(vcf_norm_vcf_path),
                ],
                input_meta=vcf_norm_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if (
        vcf_conc_truth_path is not None
        and vcf_conc_query_path is not None
        and vcf_conc_meta
    ):
        py_vcf_conc_code = (
            "import sys\n"
            "def gt_cls(fmt, samp, aidx):\n"
            "    flds = fmt.split(':')\n"
            "    if 'GT' not in flds: return None\n"
            "    gi = flds.index('GT'); sp = samp.split(':')\n"
            "    if gi >= len(sp): return None\n"
            "    tok = sp[gi].replace('|', '/')\n"
            "    parts = tok.split('/')\n"
            "    if any(not p.isdigit() for p in parts): return None\n"
            "    roles = [0 if int(p) == 0 else (1 if int(p) == aidx else 2) for p in parts]\n"
            "    if len(roles) == 2:\n"
            "        s = tuple(sorted(roles))\n"
            "        if s == (0, 0): return 0\n"
            "        if s == (0, 1): return 1\n"
            "        if s == (1, 1): return 2\n"
            "    return 3\n"
            "def load(p):\n"
            "    d = {}\n"
            "    with open(p, 'r') as f:\n"
            "        for line in f:\n"
            "            if line.startswith('#'): continue\n"
            "            c = line.rstrip('\\r\\n').split('\\t')\n"
            "            chrom, pos, ref = c[0], int(c[1]), c[3].upper()\n"
            "            for i, alt in enumerate(c[4].split(','), 1):\n"
            "                if alt == '.': continue\n"
            "                k = (chrom, pos, ref, alt.upper())\n"
            "                if k not in d: d[k] = gt_cls(c[8], c[9], i)\n"
            "    return d\n"
            "t = load(sys.argv[1]); q = load(sys.argv[2])\n"
            "tp = conc = disc = miss = 0\n"
            "for k, gt in t.items():\n"
            "    if k in q:\n"
            "        tp += 1; gq = q[k]\n"
            "        if gt is None or gq is None: miss += 1\n"
            "        elif gt == gq: conc += 1\n"
            "        else: disc += 1\n"
            "print(tp, len(q) - tp, len(t) - tp, conc, disc, miss)\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib vcf-concordance (exact_allele + GT baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_vcf_conc_code,
                    str(vcf_conc_truth_path),
                    str(vcf_conc_query_path),
                ],
                input_meta=vcf_conc_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if gff_path is not None and gff_meta:
        py_gff_stats_code = (
            "import sys\n"
            "from collections import Counter\n"
            "ft = Counter(); seq_n = Counter(); seq_b = Counter(); st = Counter()\n"
            "lens = []; total = 0\n"
            "with open(sys.argv[1], 'r') as f:\n"
            "    for line in f:\n"
            "        s = line.rstrip('\\r\\n')\n"
            "        if not s: continue\n"
            "        if s == '##FASTA': break\n"
            "        if s.startswith('#'): continue\n"
            "        c = s.split('\\t')\n"
            "        a = int(c[3]); b = int(c[4]); l = b - a + 1\n"
            "        ft[c[2]] += 1; seq_n[c[0]] += 1; seq_b[c[0]] += l; st[c[6]] += 1\n"
            "        lens.append(l); total += l\n"
            "lens.sort()\n"
            "med = lens[(len(lens) - 1) // 2] if lens else None\n"
            "print(len(lens), len(seq_n), total, med)\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib gff-stats (GFF3 summary baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[sys.executable, "-c", py_gff_stats_code, str(gff_path)],
                input_meta=gff_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

        py_gff_to_bed_code = (
            "import sys\n"
            "from urllib.parse import unquote\n"
            "out = sys.stdout.write\n"
            "with open(sys.argv[1], 'r') as f:\n"
            "    for line in f:\n"
            "        s = line.rstrip('\\r\\n')\n"
            "        if not s: continue\n"
            "        if s == '##FASTA': break\n"
            "        if s.startswith('#'): continue\n"
            "        c = s.split('\\t')\n"
            "        if c[2] != 'exon': continue\n"
            "        name = '.'\n"
            "        for part in c[8].split(';'):\n"
            "            if part.startswith('ID='):\n"
            "                v = unquote(part[3:])\n"
            "                if v and not any(ch.isspace() or ord(ch) < 32 or ord(ch) == 127 for ch in v):\n"
            "                    name = v\n"
            "                break\n"
            "        score = '0' if c[5] == '.' else c[5]\n"
            "        strand = '.' if c[6] == '?' else c[6]\n"
            "        out(f'{c[0]}\\t{int(c[3]) - 1}\\t{c[4]}\\t{name}\\t{score}\\t{strand}\\n')\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib gff-to-bed (GFF3 exons -> BED6 baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[sys.executable, "-c", py_gff_to_bed_code, str(gff_path)],
                input_meta=gff_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    py_bgzf_code = (
        "import struct, sys, zlib\n"
        "out = sys.stdout.buffer.write\n"
        "def block(chunk):\n"
        "    c = zlib.compressobj(6, zlib.DEFLATED, -zlib.MAX_WBITS)\n"
        "    cd = c.compress(chunk) + c.flush()\n"
        "    bs = 18 + len(cd) + 8 - 1\n"
        "    hdr = struct.pack('<BBBBIBBHBBHH', 31, 139, 8, 4, 0, 0, 255, 6, 66, 67, 2, bs)\n"
        "    trl = struct.pack('<II', zlib.crc32(chunk) & 0xFFFFFFFF, len(chunk))\n"
        "    return hdr + cd + trl\n"
        "with open(sys.argv[1], 'rb') as f:\n"
        "    while True:\n"
        "        ch = f.read(65280)\n"
        "        if not ch: break\n"
        "        out(block(ch))\n"
        "out(block(b''))\n"
    )
    results.append(
        bench_native(
            label="python3-stdlib bgzf-compress (FASTQ -> BGZF level 6 baseline)",
            tool_id="reference.python3-stdlib",
            cmd=[sys.executable, "-c", py_bgzf_code, str(fastq_path)],
            input_meta=fastq_meta,
            binary_path=Path(sys.executable),
            warmup=warmup,
            reps=min(reps, 3),
        )
    )

    if bam_path is not None and bam_meta:
        py_bam_stats_code = (
            "import gzip, struct, sys\n"
            "with gzip.open(sys.argv[1], 'rb') as f:\n"
            "    assert f.read(4) == b'BAM\\x01'\n"
            "    l_text = struct.unpack('<I', f.read(4))[0]\n"
            "    f.read(l_text)\n"
            "    n_ref = struct.unpack('<I', f.read(4))[0]\n"
            "    ref_mapped = [0] * n_ref\n"
            "    for _ in range(n_ref):\n"
            "        ln = struct.unpack('<I', f.read(4))[0]\n"
            "        f.read(ln + 4)\n"
            "    unpack_hdr = struct.Struct('<iiBBHHHIiii').unpack\n"
            "    total = mapped = qc_fail = bases = 0\n"
            "    while True:\n"
            "        bs_raw = f.read(4)\n"
            "        if not bs_raw: break\n"
            "        bs = struct.unpack('<I', bs_raw)[0]\n"
            "        rec = f.read(bs)\n"
            "        ref_id, pos, l_rn, mapq, _bin, n_cig, flag, l_seq, nref, npos, tlen = unpack_hdr(rec[:32])\n"
            "        total += 1; bases += l_seq\n"
            "        if flag & 0x200: qc_fail += 1\n"
            "        if (flag & 0x4) == 0:\n"
            "            mapped += 1\n"
            "            if ref_id >= 0: ref_mapped[ref_id] += 1\n"
            "print(total, mapped, qc_fail, bases, sum(ref_mapped))\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib bam-stats (BGZF BAM summary baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[sys.executable, "-c", py_bam_stats_code, str(bam_path)],
                input_meta=bam_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if (
        bed_map_targets_path is not None
        and bed_map_values_path is not None
        and bed_map_meta
    ):
        py_bed_map_code = (
            "import bisect, sys\n"
            "by_chr = {}\n"
            "with open(sys.argv[2], 'r', encoding='ascii') as f:\n"
            "    for line in f:\n"
            "        if not line.strip() or line[0] == '#': continue\n"
            "        p = line.rstrip('\\n').split('\\t')\n"
            "        by_chr.setdefault(p[0], []).append((int(p[1]), int(p[2]), float(p[3])))\n"
            "starts = {}\n"
            "for c, arr in by_chr.items():\n"
            "    arr.sort()\n"
            "    starts[c] = [x[0] for x in arr]\n"
            "out = 0\n"
            "with open(sys.argv[1], 'r', encoding='ascii') as f:\n"
            "    for line in f:\n"
            "        if not line.strip() or line[0] == '#': continue\n"
            "        p = line.rstrip('\\n').split('\\t')\n"
            "        c, s, e = p[0], int(p[1]), int(p[2])\n"
            "        arr = by_chr.get(c)\n"
            "        if not arr: continue\n"
            "        hi = bisect.bisect_left(starts[c], e)\n"
            "        lo = bisect.bisect_left(starts[c], s)\n"
            "        vals = [arr[i][2] for i in range(max(0, lo - 1), hi) if arr[i][1] > s]\n"
            "        if vals: out += 1\n"
            "print(out)\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib bed-map (BED6 probes x values baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_bed_map_code,
                    str(bed_map_targets_path),
                    str(bed_map_values_path),
                ],
                input_meta=bed_map_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if bed_sample_path is not None and bed_sample_meta:
        py_bed_sample_code = (
            "import random, sys\n"
            "rng = random.Random(20261210)\n"
            "k = 10000\n"
            "res = []\n"
            "with open(sys.argv[1], 'rb') as f:\n"
            "    for i, line in enumerate(f):\n"
            "        if i < k: res.append((i, line))\n"
            "        else:\n"
            "            j = rng.randrange(i + 1)\n"
            "            if j < k: res[j] = (i, line)\n"
            "res.sort(key=lambda x: x[0])\n"
            "sys.stdout.buffer.writelines(x[1] for x in res)\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib bed-sample (Algorithm R k=10000 baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[sys.executable, "-c", py_bed_sample_code, str(bed_sample_path)],
                input_meta=bed_sample_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if mod_bam_path is not None and mod_bam_meta:
        py_mod_pileup_code = (
            "import gzip, struct, sys\n"
            "with gzip.open(sys.argv[1], 'rb') as f:\n"
            "    assert f.read(4) == b'BAM\\x01'\n"
            "    f.read(struct.unpack('<I', f.read(4))[0])\n"
            "    n_ref = struct.unpack('<I', f.read(4))[0]\n"
            "    for _ in range(n_ref):\n"
            "        f.read(struct.unpack('<I', f.read(4))[0] + 4)\n"
            "    unpack_hdr = struct.Struct('<iiBBHHHIiii').unpack\n"
            "    recs = 0\n"
            "    while True:\n"
            "        bs_raw = f.read(4)\n"
            "        if not bs_raw: break\n"
            "        rec = f.read(struct.unpack('<I', bs_raw)[0])\n"
            "        ref_id, pos, l_rn, mapq, _b, n_cig, flag, l_seq, *_ = unpack_hdr(rec[:32])\n"
            "        off = 32 + l_rn + n_cig * 4 + (l_seq + 1) // 2 + l_seq\n"
            "        if b'MMZ' in rec[off:]: recs += 1\n"
            "print(recs)\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib bam-mod-pileup (BGZF BAM MM/ML scan baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[sys.executable, "-c", py_mod_pileup_code, str(mod_bam_path)],
                input_meta=mod_bam_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if (
        bam_path is not None
        and bam_depth_targets_path is not None
        and bam_depth_meta
    ):
        py_bam_depth_code = (
            "import bisect, gzip, struct, sys\n"
            "targets = {}\n"
            "with open(sys.argv[2], 'r', encoding='ascii') as tf:\n"
            "    for line in tf:\n"
            "        p = line.rstrip('\\n').split('\\t')\n"
            "        targets.setdefault(p[0], []).append((int(p[1]), int(p[2])))\n"
            "for arr in targets.values(): arr.sort()\n"
            "with gzip.open(sys.argv[1], 'rb') as f:\n"
            "    assert f.read(4) == b'BAM\\x01'\n"
            "    f.read(struct.unpack('<I', f.read(4))[0])\n"
            "    n_ref = struct.unpack('<I', f.read(4))[0]\n"
            "    names = []\n"
            "    for _ in range(n_ref):\n"
            "        ln = struct.unpack('<I', f.read(4))[0]\n"
            "        names.append(f.read(ln)[:-1].decode('ascii')); f.read(4)\n"
            "    unpack_hdr = struct.Struct('<iiBBHHHIiii').unpack\n"
            "    hits = 0\n"
            "    while True:\n"
            "        bs_raw = f.read(4)\n"
            "        if not bs_raw: break\n"
            "        rec = f.read(struct.unpack('<I', bs_raw)[0])\n"
            "        ref_id, pos, l_rn, mapq, _b, n_cig, flag, l_seq, *_ = unpack_hdr(rec[:32])\n"
            "        if (flag & 0xF04) or ref_id < 0 or pos < 0: continue\n"
            "        arr = targets.get(names[ref_id])\n"
            "        if arr: hits += 1\n"
            "print(hits)\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib bam-depth (BGZF BAM x BED4 scan baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_bam_depth_code,
                    str(bam_path),
                    str(bam_depth_targets_path),
                ],
                input_meta=bam_depth_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if chrom_sizes_path is not None and bed_windows_meta:
        py_bed_windows_code = (
            "import sys\n"
            "w = 10000\n"
            "out = sys.stdout.buffer\n"
            "with open(sys.argv[1], 'r', encoding='ascii') as f:\n"
            "    for line in f:\n"
            "        s = line.strip()\n"
            "        if not s or s[0] == '#': continue\n"
            "        cols = s.split('\\t')\n"
            "        c, sz = cols[0], int(cols[1])\n"
            "        pos = 0; idx = 0; buf = []\n"
            "        while pos < sz:\n"
            "            end = pos + w if pos + w < sz else sz\n"
            "            idx += 1\n"
            "            buf.append(f'{c}\\t{pos}\\t{end}\\t{c}_{idx}\\n'.encode('ascii'))\n"
            "            if end == sz: break\n"
            "            pos += w\n"
            "        if buf: out.write(b''.join(buf))\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib bed-windows (24-chrom 10kb BED4 baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[sys.executable, "-c", py_bed_windows_code, str(chrom_sizes_path)],
                input_meta=bed_windows_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if (
        bed_nuc_bed_path is not None
        and bed_nuc_ref_path is not None
        and bed_nuc_meta
    ):
        py_bed_nuc_code = (
            "import sys\n"
            "refs = {}; cur = None; parts = []\n"
            "with open(sys.argv[2], 'rb') as rf:\n"
            "    for line in rf:\n"
            "        if line.startswith(b'>'):\n"
            "            if cur is not None: refs[cur] = b''.join(parts)\n"
            "            cur = line[1:].strip().split()[0].decode('ascii'); parts = []\n"
            "        else:\n"
            "            parts.append(line.strip())\n"
            "    if cur is not None: refs[cur] = b''.join(parts)\n"
            "out = sys.stdout.buffer; buf = []\n"
            "with open(sys.argv[1], 'r', encoding='ascii') as bf:\n"
            "    for line in bf:\n"
            "        raw = line.rstrip('\\r\\n')\n"
            "        if not raw or raw[0] == '#': continue\n"
            "        p = raw.split('\\t')\n"
            "        s, e = int(p[1]), int(p[2])\n"
            "        sl = refs[p[0]][s:e]\n"
            "        nlen = len(sl)\n"
            "        ac = sl.count(b'A') + sl.count(b'a')\n"
            "        cc = sl.count(b'C') + sl.count(b'c')\n"
            "        gc = sl.count(b'G') + sl.count(b'g')\n"
            "        tc = sl.count(b'T') + sl.count(b't')\n"
            "        nc = sl.count(b'N') + sl.count(b'n')\n"
            "        oth = nlen - ac - cc - gc - tc - nc\n"
            "        msk = sum(1 for b in sl if 97 <= b <= 122)\n"
            "        buf.append(f'{raw}\\t{(ac+tc)/nlen:.6f}\\t{(gc+cc)/nlen:.6f}\\t{ac}\\t{cc}\\t{gc}\\t{tc}\\t{nc}\\t{oth}\\t{msk}\\t{nlen}\\n'.encode('ascii'))\n"
            "        if len(buf) >= 4000: out.write(b''.join(buf)); buf.clear()\n"
            "if buf: out.write(b''.join(buf))\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib bed-nuc (BED6 x FASTA total baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_bed_nuc_code,
                    str(bed_nuc_bed_path),
                    str(bed_nuc_ref_path),
                ],
                input_meta=bed_nuc_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if (
        bam_path is not None
        and bam_allele_sites_path is not None
        and bam_allele_counts_meta
    ):
        py_bam_allele_code = (
            "import bisect, gzip, struct, sys\n"
            "sites = {}\n"
            "with open(sys.argv[2], 'r', encoding='ascii') as vf:\n"
            "    for line in vf:\n"
            "        if not line or line[0] == '#': continue\n"
            "        p = line.rstrip('\\n').split('\\t', 5)\n"
            "        sites.setdefault(p[0], []).append(int(p[1]) - 1)\n"
            "for arr in sites.values(): arr.sort()\n"
            "with gzip.open(sys.argv[1], 'rb') as f:\n"
            "    assert f.read(4) == b'BAM\\x01'\n"
            "    f.read(struct.unpack('<I', f.read(4))[0])\n"
            "    n_ref = struct.unpack('<I', f.read(4))[0]\n"
            "    names = []\n"
            "    for _ in range(n_ref):\n"
            "        ln = struct.unpack('<I', f.read(4))[0]\n"
            "        names.append(f.read(ln)[:-1].decode('ascii')); f.read(4)\n"
            "    unpack_hdr = struct.Struct('<iiBBHHHIiii').unpack\n"
            "    hits = 0\n"
            "    while True:\n"
            "        bs_raw = f.read(4)\n"
            "        if not bs_raw: break\n"
            "        rec = f.read(struct.unpack('<I', bs_raw)[0])\n"
            "        ref_id, pos, l_rn, mapq, _b, n_cig, flag, l_seq, *_ = unpack_hdr(rec[:32])\n"
            "        if (flag & 0xF04) or ref_id < 0 or pos < 0: continue\n"
            "        arr = sites.get(names[ref_id])\n"
            "        if not arr: continue\n"
            "        idx = bisect.bisect_left(arr, pos)\n"
            "        if idx < len(arr) and arr[idx] < pos + l_seq: hits += 1\n"
            "print(hits)\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib bam-allele-counts (BGZF BAM x VCF SNP scan baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_bam_allele_code,
                    str(bam_path),
                    str(bam_allele_sites_path),
                ],
                input_meta=bam_allele_counts_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if (
        bed_a_path is not None
        and chrom_aliases_path is not None
        and chrom_rename_bed_meta
    ):
        py_chrom_rename_bed_code = (
            "import sys\n"
            "amap = {}\n"
            "with open(sys.argv[2], 'r', encoding='ascii') as af:\n"
            "    for line in af:\n"
            "        s = line.strip()\n"
            "        if not s or s[0] == '#': continue\n"
            "        o, n = s.split('\\t')\n"
            "        amap[o] = n\n"
            "out = sys.stdout.buffer; buf = []\n"
            "with open(sys.argv[1], 'r', encoding='ascii') as f:\n"
            "    for line in f:\n"
            "        raw = line.rstrip('\\r\\n')\n"
            "        if not raw or raw[0] == '#': buf.append((raw + '\\n').encode('ascii')); continue\n"
            "        c, rest = raw.split('\\t', 1)\n"
            "        buf.append(f'{amap[c]}\\t{rest}\\n'.encode('ascii'))\n"
            "        if len(buf) >= 10000: out.write(b''.join(buf)); buf.clear()\n"
            "if buf: out.write(b''.join(buf))\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib chrom-rename (BED3+ UCSC->Ensembl baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_chrom_rename_bed_code,
                    str(bed_a_path),
                    str(chrom_aliases_path),
                ],
                input_meta=chrom_rename_bed_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    if (
        vcf_path is not None
        and chrom_aliases_path is not None
        and chrom_rename_vcf_meta
    ):
        py_chrom_rename_vcf_code = (
            "import sys\n"
            "amap = {}\n"
            "with open(sys.argv[2], 'r', encoding='ascii') as af:\n"
            "    for line in af:\n"
            "        s = line.strip()\n"
            "        if not s or s[0] == '#': continue\n"
            "        o, n = s.split('\\t')\n"
            "        amap[o] = n\n"
            "out = sys.stdout.buffer; buf = []\n"
            "with open(sys.argv[1], 'r', encoding='ascii') as f:\n"
            "    for line in f:\n"
            "        if line[0] == '#':\n"
            "            buf.append(line.encode('ascii'))\n"
            "        else:\n"
            "            c, rest = line.split('\\t', 1)\n"
            "            buf.append(f'{amap[c]}\\t{rest}'.encode('ascii'))\n"
            "        if len(buf) >= 8000: out.write(b''.join(buf)); buf.clear()\n"
            "if buf: out.write(b''.join(buf))\n"
        )
        results.append(
            bench_native(
                label="python3-stdlib chrom-rename (VCF 4.2 UCSC->Ensembl baseline)",
                tool_id="reference.python3-stdlib",
                cmd=[
                    sys.executable,
                    "-c",
                    py_chrom_rename_vcf_code,
                    str(vcf_path),
                    str(chrom_aliases_path),
                ],
                input_meta=chrom_rename_vcf_meta,
                binary_path=Path(sys.executable),
                warmup=warmup,
                reps=min(reps, 3),
            )
        )

    seqkit = shutil.which("seqkit")
    if seqkit:
        seqkit_path = Path(seqkit)
        results.append(
            bench_native(
                label="seqkit stats -j 1 (FASTQ)",
                tool_id="reference.seqkit",
                cmd=[seqkit, "stats", "-j", "1", "-T", str(fastq_path)],
                input_meta=fastq_meta,
                binary_path=seqkit_path,
                warmup=warmup,
                reps=reps,
            )
        )
        results.append(
            bench_native(
                label="seqkit seq -j 1 -m 120 (FASTQ, length-only)",
                tool_id="reference.seqkit",
                cmd=[seqkit, "seq", "-j", "1", "-m", "120", str(fastq_path)],
                input_meta=fastq_meta,
                binary_path=seqkit_path,
                warmup=warmup,
                reps=reps,
            )
        )
        results.append(
            bench_native(
                label="seqkit seq -j 1 -r -p -t dna (FASTQ revcomp)",
                tool_id="reference.seqkit",
                cmd=[seqkit, "seq", "-j", "1", "-r", "-p", "-t", "dna", str(fastq_path)],
                input_meta=fastq_meta,
                binary_path=seqkit_path,
                warmup=warmup,
                reps=reps,
            )
        )
        results.append(
            bench_native(
                label="seqkit stats -j 1 -a (FASTA with N50)",
                tool_id="reference.seqkit",
                cmd=[seqkit, "stats", "-j", "1", "-a", "-T", str(fasta_path)],
                input_meta=fasta_meta,
                binary_path=seqkit_path,
                warmup=warmup,
                reps=reps,
            )
        )

    return results


# ---------------------------------------------------------------------------
# Catalog-compatible `Benchmark` snippet generation
# ---------------------------------------------------------------------------

def _fmt_bytes(n: int) -> str:
    if n >= 1024 * 1024:
        return f"{n / (1024 * 1024):.1f} MiB ({n:,} B)"
    if n >= 1024:
        return f"{n / 1024:.1f} KiB ({n:,} B)"
    return f"{n} B"


def _slugify(text: str) -> str:
    out: list[str] = []
    prev_dash = False
    for ch in text.lower():
        if ch.isalnum():
            out.append(ch)
            prev_dash = False
        elif not prev_dash:
            out.append("-")
            prev_dash = True
    return "".join(out).strip("-")


# Tools whose work depends on a fixed-size prefix of the input rather than its
# full length. Throughput (bytes per second) is meaningless for them, so the
# catalog metrics omit it.
PREFIX_ONLY_TOOLS = {"moonwater.seq-detect"}


def _metrics(
    *,
    target: str,
    case: str,
    rec: dict[str, Any],
    median_ms: float,
    iqr_ms: float,
    peak_bytes: int,
    peak_kind: str,
    artifact_bytes: int,
) -> dict[str, Any]:
    """Machine-readable numbers for the catalog `Benchmark.metrics` field.

    Integers only: the CLI embeds manifests through an exact JSON parser that
    rejects floating-point numbers.
    """
    out: dict[str, Any] = {
        "target": target,
        "case": case,
        "inputBytes": rec["inputBytes"],
        "inputRecords": rec["inputRecords"],
        "medianNanoseconds": round(median_ms * 1e6),
        "iqrNanoseconds": round(iqr_ms * 1e6),
        "peakMemoryBytes": peak_bytes,
        "peakMemoryKind": peak_kind,
        "artifactBytes": artifact_bytes,
        "runs": rec["reps"],
    }
    if rec["toolId"] not in PREFIX_ONLY_TOOLS and median_ms > 0:
        out["throughputBytesPerSecond"] = round(rec["inputBytes"] / (median_ms / 1e3))
    return out


CATALOG_TOOL_PREFIXES = (
    "moonwater.allele-",
    "moonwater.bam-",
    "moonwater.bcf-",
    "moonwater.bed-",
    "moonwater.bgzf-",
    "moonwater.chrom-",
    "moonwater.fasta-",
    "moonwater.fastq-",
    "moonwater.gff-",
    "moonwater.gzip-",
    "moonwater.linear-",
    "moonwater.mlp-",
    "moonwater.mod-",
    "moonwater.redact",
    "moonwater.seq-",
    "moonwater.tabix-",
    "moonwater.tree-",
    "moonwater.vcf-",
)


def _format_input_size(tid: str, rec: dict[str, Any]) -> str:
    if tid == "moonwater.allele-concordance":
        return f"{rec['inputBytes'] / 1e3:.1f} KB paired JSON allele counts ({rec['inputRecords']:,} sites)"
    if tid == "moonwater.bam-allele-counts":
        return f"{rec['inputBytes'] / 1e6:.2f} MB BGZF BAM + VCF SNP sites ({rec['inputRecords']:,} alignments, {rec['inputBases']:,} bases)"
    if tid == "moonwater.bam-chimeric":
        return f"{rec['inputBytes'] / 1e6:.2f} MB BGZF BAM + BED6 genes ({rec['inputRecords']:,} alignments, {rec['inputBases']:,} bases)"
    if tid == "moonwater.bam-depth":
        return f"{rec['inputBytes'] / 1e6:.2f} MB BGZF BAM + BED4 targets ({rec['inputRecords']:,} alignments, {rec['inputBases']:,} bases)"
    if tid.startswith("moonwater.bam-"):
        return f"{rec['inputBytes'] / 1e6:.2f} MB BGZF BAM ({rec['inputRecords']:,} alignments, {rec['inputBases']:,} bases)"
    if tid == "moonwater.mod-pileup-merge":
        return f"{rec['inputBytes'] / 1e6:.2f} MB paired 8-col pileup TSV ({rec['inputRecords']:,} site rows)"
    if tid == "moonwater.bed-windows":
        return f"{rec['inputBytes']} B .chrom.sizes ({rec['inputRecords']:,} contigs, {rec['inputBases']:,} bp genome)"
    if tid == "moonwater.bed-nuc":
        return f"{rec['inputBytes'] / 1e6:.2f} MB BED6 + FASTA ({rec['inputRecords']:,} intervals, {rec['inputBases']:,} bp span)"
    if tid.startswith("moonwater.bed-"):
        return f"{rec['inputBytes'] / 1e6:.2f} MB ({rec['inputRecords']:,} intervals, {rec['inputBases']:,} bp span)"
    if tid == "moonwater.chrom-rename":
        unit = "records" if "VCF" in rec["label"] else "intervals"
        return f"{rec['inputBytes'] / 1e6:.2f} MB + aliases ({rec['inputRecords']:,} {unit})"
    if tid in ("moonwater.mlp-infer", "moonwater.linear-infer", "moonwater.tree-infer"):
        return f"{rec['inputBytes'] / 1e6:.2f} MB safetensors + TSV ({rec['inputRecords']:,} samples, {rec['inputBases']:,} feature values)"
    if tid.startswith("moonwater.gff-"):
        return f"{rec['inputBytes'] / 1e6:.2f} MB ({rec['inputRecords']:,} features, {rec['inputBases']:,} bp span)"
    if tid.startswith("moonwater.fastq-"):
        return f"{rec['inputBytes'] / 1e6:.2f} MB ({rec['inputRecords']:,} pairs, {rec['inputBases']:,} bases)"
    if tid.startswith("moonwater.gzip-"):
        return (
            f"{rec['inputBytes'] / 1e6:.2f} MB compressed "
            f"({rec['inputBases'] / 1e6:.2f} MB uncompressed)"
        )
    if tid.startswith("moonwater.vcf-") or (tid == "moonwater.redact" and "VCF" in rec["label"]):
        return f"{rec['inputBytes'] / 1e6:.2f} MB ({rec['inputRecords']:,} records, {rec['inputBases']:,} ALT alleles)"
    return f"{rec['inputBytes'] / 1e6:.2f} MB ({rec['inputRecords']:,} records, {rec['inputBases']:,} bases)"


def _format_note(provenance: dict[str, Any], rec: dict[str, Any]) -> str:
    base = f"Recorded at git {provenance['gitCommit']} on {provenance['recordedAt']}."
    extra = rec.get("note")
    return f"{base} {extra}" if extra else base


def build_catalog_snippets(
    provenance: dict[str, Any],
    native_results: list[dict[str, Any]],
    wasm_results: list[dict[str, Any]],
    preset: str,
) -> dict[str, list[dict[str, Any]]]:
    """Build catalog `Benchmark` JSON records grouped by tool ID."""
    by_tool: dict[str, list[dict[str, Any]]] = {}

    for rec in native_results:
        tid = rec["toolId"]
        if not tid.startswith(CATALOG_TOOL_PREFIXES) or rec["label"].startswith("recipe "):
            continue
        short = tid.removeprefix("moonwater.")
        slug = _slugify(rec["label"].removeprefix(short).strip())
        bench_id = f"bench-{short}-native-{slug}"[:76].rstrip("-")
        tp_text = f"{rec['throughputMBs']} MB/s (10^6 B/s)" if rec["throughputMBs"] is not None else "n/a"
        rec_text = f", {rec['recordsPerSec']:,.0f} rec/s" if rec["recordsPerSec"] is not None else ""
        entry = {
            "id": bench_id,
            "workload": f"{rec['label']} (preset={preset})",
            "inputSize": _format_input_size(tid, rec),
            "machine": provenance["machine"],
            "threads": "1 (single-threaded)",
            "buildSettings": provenance["nativeBuildSettings"],
            "method": "CLI wall-clock via Python time.perf_counter_ns + os.wait4 ru_maxrss (warm OS page cache in RAM; includes process spawn + buffered file I/O; stdout to /dev/null)",
            "repetitions": f"{rec['warmup']} warmup + {rec['reps']} timed runs",
            "variability": f"median {rec['medianMs']:.2f} ms, IQR {rec['iqrMs']:.2f} ms (min {rec['minMs']:.2f} ms, max {rec['maxMs']:.2f} ms)",
            "result": f"{rec['medianMs']:.2f} ms median ({tp_text}{rec_text})",
            "peakMemory": f"{_fmt_bytes(rec['medianPeakRssBytes'])} median RSS (max {_fmt_bytes(rec['maxPeakRssBytes'])})",
            "artifactSize": f"{_fmt_bytes(rec['binaryBytes'])} native binary",
            "status": "measured",
            "note": _format_note(provenance, rec),
            "metrics": _metrics(
                target="native",
                case=rec["label"].removeprefix(short).strip(),
                rec=rec,
                median_ms=rec["medianMs"],
                iqr_ms=rec["iqrMs"],
                peak_bytes=rec["medianPeakRssBytes"],
                peak_kind="rss",
                artifact_bytes=rec["binaryBytes"],
            ),
        }
        by_tool.setdefault(tid, []).append(entry)

    for rec in wasm_results:
        tid = rec["toolId"]
        if not tid.startswith(CATALOG_TOOL_PREFIXES):
            continue
        short = tid.removeprefix("moonwater.")
        slug = _slugify(rec["label"].removeprefix(short).strip())
        bench_id = f"bench-{short}-wasm-{slug}"[:76].rstrip("-")
        ex_tp = f"{rec['executeThroughputMBs']} MB/s core" if rec["executeThroughputMBs"] is not None else "n/a"
        tot_tp = f"{rec['totalThroughputMBs']} MB/s end-to-end" if rec["totalThroughputMBs"] is not None else "n/a"
        abi_label = f"moonwater-abi-v{rec.get('abiVersion', 1)}"
        entry = {
            "id": bench_id,
            "workload": f"{rec['label']} [WASM {abi_label}] (preset={preset})",
            "inputSize": _format_input_size(tid, rec),
            "machine": provenance["machine"],
            "threads": "1 (single-threaded Node V8 WebAssembly)",
            "buildSettings": provenance["wasmBuildSettings"],
            "method": "Node process.hrtime.bigint separating cold WebAssembly.compile, mw_alloc+copy-in, in-memory mw_execute, and output copy-out",
            "repetitions": f"{rec['warmup']} warmup (V8 tier-up) + {rec['reps']} timed runs (innerIters={rec['innerIters']})",
            "variability": f"core median {rec['executeMedianMs']:.2f} ms (IQR {rec['executeIqrMs']:.2f} ms); total median {rec['totalMedianMs']:.2f} ms (IQR {rec['totalIqrMs']:.2f} ms)",
            "result": f"{ex_tp}; {tot_tp}; compile {rec['compileMedianMs']:.2f} ms, copy-in {rec['copyInMedianMs']:.2f} ms, copy-out {rec['copyOutMedianMs']:.2f} ms",
            "peakMemory": f"{_fmt_bytes(rec['wasmLinearMemoryBytes'])} WASM linear memory",
            "artifactSize": f"{_fmt_bytes(rec['wasmBytes'])} .wasm ({rec['hostImports']} host imports)",
            "status": "measured",
            "note": _format_note(provenance, rec),
            # End-to-end time (copy-in + execute + copy-out) is what a browser user waits for.
            "metrics": _metrics(
                target="wasm",
                case=rec["label"].removeprefix(short).strip(),
                rec=rec,
                median_ms=rec["totalMedianMs"],
                iqr_ms=rec["totalIqrMs"],
                peak_bytes=rec["wasmLinearMemoryBytes"],
                peak_kind="wasm-linear-memory",
                artifact_bytes=rec["wasmBytes"],
            ),
        }
        by_tool.setdefault(tid, []).append(entry)

    return by_tool


def apply_catalog_benchmarks(catalog_benchmarks: dict[str, list[dict[str, Any]]]) -> list[Path]:
    """Update `benchmarks` in each matching `crates/*/moonwater-tool.json` manifest."""
    updated: list[Path] = []
    crates_dir = REPO_ROOT / "crates"
    seen_ids: set[str] = set()
    for manifest_path in sorted(crates_dir.glob("*/moonwater-tool.json")):
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        tool_id = manifest.get("tool", {}).get("ref", {}).get("id")
        if tool_id not in catalog_benchmarks:
            continue
        entries = catalog_benchmarks[tool_id]
        if not entries:
            continue
        for entry in entries:
            bid = entry["id"]
            if bid in seen_ids:
                raise RuntimeError(f"duplicate benchmark id generated: {bid}")
            seen_ids.add(bid)
        manifest["benchmarks"] = entries
        manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        updated.append(manifest_path)
    return updated


# ---------------------------------------------------------------------------
# Markdown summary formatting
# ---------------------------------------------------------------------------

def render_markdown(report: dict[str, Any]) -> str:
    prov = report["provenance"]
    lines = [
        "# Moonwater Benchmark Report",
        "",
        f"- **Preset:** `{report['preset']}` (seed `{report['seed']}`)",
        f"- **Recorded at:** `{prov['recordedAt']}` (git `{prov['gitCommit']}`)",
        f"- **Machine:** {prov['machine']}",
        f"- **Native build:** `{prov['nativeBuildSettings']}`",
        f"- **WASM build:** `{prov['wasmBuildSettings']}`",
        "",
        "## Native Benchmarks (Single-Threaded)",
        "",
        "| Benchmark | Input (MB) | Median (ms) | IQR (ms) | Throughput (MB/s) | Peak RSS (MiB) | Binary (KiB) |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for r in report["native"]:
        tp = f"{r['throughputMBs']:.1f}" if r["throughputMBs"] is not None else "-"
        lines.append(
            f"| {r['label']} | {r['inputBytes'] / 1e6:.2f} | {r['medianMs']:.2f} | {r['iqrMs']:.2f} | "
            f"{tp} | {r['medianPeakRssBytes'] / (1024 * 1024):.1f} | {r['binaryBytes'] / 1024:.1f} |"
        )

    if report.get("recipeComparison"):
        lines.extend([
            "",
            "## Recipe Execution Comparison (ADR-0005 Bounded Edge Pipes vs. Temp Files vs. OS Pipes)",
            "",
            "| Workload & Mode | Input (MB) | Median (ms) | IQR (ms) | Throughput (MB/s) | Peak RSS (MiB) | RSS Basis | Temp Disk (MB) |",
            "| --- | ---: | ---: | ---: | ---: | ---: | --- | ---: |",
        ])
        for r in report["recipeComparison"]:
            tp = f"{r['throughputMBs']:.1f}" if r["throughputMBs"] is not None else "-"
            lines.append(
                f"| {r['label']} | {r['inputBytes'] / 1e6:.2f} | {r['medianMs']:.2f} | {r['iqrMs']:.2f} | "
                f"{tp} | {r['medianPeakRssBytes'] / (1024 * 1024):.1f} | `{r['peakRssKind']}` | {r['intermediateDiskBytes'] / 1e6:.2f} |"
            )
        lines.extend([
            "",
            "_Methodology note (Constitution Article 9): all modes run in warm OS page cache after warmup and verify byte-for-byte identical canonical JSON stdout before timing. "
            "`single-process-maxrss` measures the single `moonwater run-recipe` process via `os.wait4(ru_maxrss)`. "
            "`max-stage-maxrss` is `max(ru_maxrss)` across sequential standalone stages (only one process runs at a time, trading RAM for intermediate temp-file I/O). "
            "`sum-concurrent-stages-maxrss` sums per-process `ru_maxrss` across concurrent OS-pipe processes (upper bound on aggregate RSS; shared libc/text pages are not deduplicated). "
            "On Linux, `wait4(ru_maxrss)` inherits a ~8–9 MiB floor from the minimal `python3 -I -S` spawner process when a Rust child uses less memory (isolated from harness workload-generation and JSON-validation RSS)._",
        ])

    if report.get("fanoutComparison"):
        lines.extend([
            "",
            "## Single-Pass Fan-Out Comparison (ADR-0009 1→3 Fan-Out vs. 3-Pass Sequential)",
            "",
            "| Workload & Mode | Input (MB) | Median (ms) | IQR (ms) | Throughput (MB/s) | Speedup vs 3-Pass | Peak RSS (MiB) | RSS Basis |",
            "| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |",
        ])
        for r in report["fanoutComparison"]:
            tp = f"{r['throughputMBs']:.1f}" if r["throughputMBs"] is not None else "-"
            sp = (
                f"{r['speedupVsThreePass']:.2f}x"
                if r.get("speedupVsThreePass") is not None
                else "-"
            )
            lines.append(
                f"| {r['label']} | {r['inputBytes'] / 1e6:.2f} | {r['medianMs']:.2f} | {r['iqrMs']:.2f} | "
                f"{tp} | {sp} | {r['medianPeakRssBytes'] / (1024 * 1024):.1f} | `{r['peakRssKind']}` |"
            )
        lines.extend([
            "",
            "_ADR-0009 verification note: both modes verify exact canonical JSON bundle equivalence before timing. "
            "`single-process-maxrss` measures the single `moonwater run-recipe` process teeing filtered reads concurrently to all 3 sinks; "
            "`max-pass-sum-stages-maxrss` reports `max(sum(ru_maxrss))` across the 3 sequential `seq-filter | sink` OS-pipe passes._",
        ])

    if report.get("threadingScaling"):
        lines.extend([
            "",
            "## Deterministic Multi-Threading Scaling (ADR-0006 `--threads`)",
            "",
            "| Workload | Threads | Input (MB) | Median (ms) | IQR (ms) | Throughput (MB/s) | Speedup vs 1T | Peak RSS (MiB) | SHA-256 Match |",
            "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |",
        ])
        for r in report["threadingScaling"]:
            tp = f"{r['throughputMBs']:.1f}" if r["throughputMBs"] is not None else "-"
            sp = (
                f"{r['speedupVsSingleThread']:.2f}x"
                if r.get("speedupVsSingleThread") is not None
                else "-"
            )
            sha_short = r["outputSha256"][:12]
            match_text = f"exact (`{sha_short}`)" if r.get("outputIdenticalToSingleThread") else "MISMATCH"
            lines.append(
                f"| {r['workload']} | {r['threads']} | {r['inputBytes'] / 1e6:.2f} | {r['medianMs']:.2f} | "
                f"{r['iqrMs']:.2f} | {tp} | {sp} | {r['medianPeakRssBytes'] / (1024 * 1024):.1f} | {match_text} |"
            )
        lines.extend([
            "",
            "_ADR-0006 verification note: every thread count is checked for bit-for-bit identical stdout SHA-256 against `--threads 1` before timing. "
            "Input parsing remains single-threaded and peak working memory scales with `--threads` (ADR-0006)._",
        ])

    if report["wasm"]:
        lines.extend([
            "",
            "## WebAssembly Benchmarks (`moonwater-abi-v1` / `moonwater-abi-v2`, Node V8)",
            "",
            "| Benchmark | Input (MB) | Compile (ms) | Copy-In (ms) | Execute (ms) | Copy-Out (ms) | Core MB/s | Total MB/s | Linear Mem (MiB) | `.wasm` (KiB) |",
            "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
        ])
        for r in report["wasm"]:
            ex_tp = f"{r['executeThroughputMBs']:.1f}" if r["executeThroughputMBs"] is not None else "-"
            tot_tp = f"{r['totalThroughputMBs']:.1f}" if r["totalThroughputMBs"] is not None else "-"
            lines.append(
                f"| {r['label']} | {r['inputBytes'] / 1e6:.2f} | {r['compileMedianMs']:.2f} | "
                f"{r['copyInMedianMs']:.2f} | {r['executeMedianMs']:.2f} | {r['copyOutMedianMs']:.2f} | "
                f"{ex_tp} | {tot_tp} | {r['wasmLinearMemoryBytes'] / (1024 * 1024):.1f} | {r['wasmBytes'] / 1024:.1f} |"
            )

    if report["references"]:
        lines.extend([
            "",
            "## Reference Baselines (Single-Threaded)",
            "",
            "| Reference | Input (MB) | Median (ms) | IQR (ms) | Throughput (MB/s) | Peak RSS (MiB) |",
            "| --- | ---: | ---: | ---: | ---: | ---: |",
        ])
        for r in report["references"]:
            tp = f"{r['throughputMBs']:.1f}" if r["throughputMBs"] is not None else "-"
            lines.append(
                f"| {r['label']} | {r['inputBytes'] / 1e6:.2f} | {r['medianMs']:.2f} | {r['iqrMs']:.2f} | "
                f"{tp} | {r['medianPeakRssBytes'] / (1024 * 1024):.1f} |"
            )

    lines.append("")
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# Main entrypoint
# ---------------------------------------------------------------------------

def build_artifacts(native_opt_level: str, skip_wasm: bool) -> tuple[Path, Path]:
    """Build native and WASM release artifacts cleanly without modifying Cargo.toml."""
    if native_opt_level == "3":
        native_target_dir = REPO_ROOT / "target"
        env = os.environ.copy()
    else:
        native_target_dir = REPO_ROOT / "target" / f"bench-opt-{native_opt_level}"
        env = os.environ.copy()
        env["CARGO_PROFILE_RELEASE_OPT_LEVEL"] = native_opt_level

    print(
        f"[bench] Building native release binaries (opt-level={native_opt_level})...",
        file=sys.stderr,
    )
    subprocess.run(
        [
            "cargo",
            "build",
            "--workspace",
            "--release",
            "--bins",
            "--locked",
            "--target-dir",
            str(native_target_dir),
        ],
        cwd=REPO_ROOT,
        env=env,
        check=True,
    )

    wasm_dir = REPO_ROOT / "target" / "wasm32-unknown-unknown" / "release"
    if not skip_wasm:
        print("[bench] Building wasm32-unknown-unknown release modules (opt-level=3)...", file=sys.stderr)
        subprocess.run(
            [
                "cargo",
                "build",
                "--workspace",
                "--release",
                "--target",
                "wasm32-unknown-unknown",
                "--locked",
            ],
            cwd=REPO_ROOT,
            check=True,
        )

    return native_target_dir / "release", wasm_dir


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(
        description="Run reproducible native & WebAssembly benchmarks for Project Moonwater."
    )
    p.add_argument(
        "--preset",
        choices=sorted(PRESETS.keys()),
        default="quick",
        help="Workload size preset (default: quick).",
    )
    p.add_argument("--seed", type=int, default=20261208, help="Deterministic RNG seed.")
    p.add_argument("--warmup", type=int, default=None, help="Override warmup repetitions.")
    p.add_argument("--reps", type=int, default=None, help="Override timed repetitions.")
    p.add_argument(
        "--native-opt-level",
        choices=["z", "s", "2", "3"],
        default="3",
        help="Cargo opt-level for native release binaries (default: 3, matching workspace Cargo.toml).",
    )
    p.add_argument(
        "--skip-build",
        action="store_true",
        help="Reuse existing release binaries / WASM artifacts without running cargo build.",
    )
    p.add_argument("--skip-wasm", action="store_true", help="Skip WebAssembly benchmarks.")
    p.add_argument(
        "--compare-references",
        action="store_true",
        help="Also benchmark pure-Python stdlib baselines and `seqkit -j 1` (if installed).",
    )
    p.add_argument(
        "--only",
        "--suites",
        dest="only",
        type=str,
        default=None,
        help="Comma-separated subset of suites: allele-concordance,bam-allele-counts,bam-chimeric,bam-depth,bam-filter,bam-mod-pileup,bam-redact,bam-stats,bed-complement,bed-intersect,bed-map,bed-merge,bed-nuc,bed-sample,bed-slop,bed-stats,bed-windows,bgzf-compress,chrom-rename,fastq-pair-check,gff-stats,gff-to-bed,gzip-decompress,mlp-infer,mod-pileup-merge,redact,seq-detect,seq-filter,seq-kmer,seq-qual,seq-revcomp,seq-stats,seq-trim,vcf-bed-intersect,vcf-concordance,vcf-filter,vcf-normalize,vcf-stats,recipes.",
    )
    p.add_argument(
        "--thread-counts",
        type=str,
        default=None,
        help="Comma-separated `--threads` values for ADR-0006 scaling (e.g. '1,2,4' or 'none' to skip; default: '1,<min(4,cpus)>' when cpus >= 2).",
    )
    p.add_argument("--out", type=Path, default=None, help="Write full JSON report to this path.")
    p.add_argument(
        "--markdown", type=Path, default=None, help="Write Markdown table report to this path."
    )
    p.add_argument(
        "--apply-to-manifests",
        action="store_true",
        help="Write measured catalogBenchmarks directly into matching crates/*/moonwater-tool.json files.",
    )
    p.add_argument(
        "--apply-from",
        type=Path,
        default=None,
        help="Apply catalogBenchmarks from a previously saved JSON report without re-running benchmarks.",
    )
    return p.parse_args()


def main() -> int:
    args = parse_args()

    if args.apply_from is not None:
        saved = json.loads(args.apply_from.read_text(encoding="utf-8"))
        if all(k in saved for k in ("provenance", "native", "wasm", "preset")):
            catalog_benchmarks = build_catalog_snippets(
                saved["provenance"], saved["native"], saved["wasm"], saved["preset"]
            )
            saved["catalogBenchmarks"] = catalog_benchmarks
        else:
            catalog_benchmarks = saved.get("catalogBenchmarks")
        if not isinstance(catalog_benchmarks, dict) or not catalog_benchmarks:
            raise RuntimeError(f"no catalogBenchmarks found in {args.apply_from}")
        if args.out is not None:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(saved, indent=2) + "\n", encoding="utf-8")
            print(f"[bench] Wrote rebuilt JSON report to {args.out}")
            return 0
        updated = apply_catalog_benchmarks(catalog_benchmarks)
        for path in updated:
            print(f"[bench] Updated {path.relative_to(REPO_ROOT)}")
        print(
            "[bench] Next: commit and open a PR — .github/workflows/seal.yml will automatically re-seal the catalog."
        )
        return 0

    cfg = dict(PRESETS[args.preset])
    warmup = args.warmup if args.warmup is not None else cfg["warmup"]
    wasm_warmup = args.warmup if args.warmup is not None else cfg["wasm_warmup"]
    reps = args.reps if args.reps is not None else cfg["reps"]

    selected = (
        {s.strip() for s in args.only.split(",") if s.strip()}
        if args.only
        else {
            "allele-concordance",
            "bam-allele-counts",
            "bam-bin-counts",
            "bam-chimeric",
            "bam-depth",
            "bam-filter",
            "bam-longread-qc",
            "bam-merge",
            "bam-mod-pileup",
            "bam-redact",
            "bam-sort",
            "bam-stats",
            "bam-time-slice",
            "bed-complement",
            "bed-intersect",
            "bed-map",
            "bed-merge",
            "bed-nuc",
            "bed-sample",
            "bed-slop",
            "bed-stats",
            "bed-subtract",
            "bed-windows",
            "bgzf-compress",
            "chrom-rename",
            "fasta-index",
            "fastq-pair-check",
            "gff-stats",
            "gff-to-bed",
            "gzip-decompress",
            "linear-infer",
            "mlp-infer",
            "mod-pileup-merge",
            "mod-pileup-to-features",
            "redact",
            "seq-detect",
            "seq-filter",
            "seq-kmer",
            "seq-qual",
            "seq-revcomp",
            "seq-stats",
            "seq-trim",
            "tabix-index",
            "tree-infer",
            "vcf-bed-intersect",
            "vcf-concat",
            "vcf-concordance",
            "vcf-filter",
            "vcf-normalize",
            "vcf-phase-stats",
            "vcf-query",
            "vcf-stats",
            "recipes",
        }
    )

    if args.skip_build:
        native_dir = (
            REPO_ROOT / "target" / "release"
            if args.native_opt_level == "3"
            else REPO_ROOT / "target" / f"bench-opt-{args.native_opt_level}" / "release"
        )
        wasm_dir = REPO_ROOT / "target" / "wasm32-unknown-unknown" / "release"
    else:
        native_dir, wasm_dir = build_artifacts(args.native_opt_level, args.skip_wasm)

    provenance = collect_provenance(args.native_opt_level)

    with _CleanSpawner(), tempfile.TemporaryDirectory(prefix="moonwater-bench-") as tmp:
        tmp_dir = Path(tmp)
        print(f"[bench] Generating deterministic synthetic workloads ({args.preset})...", file=sys.stderr)
        fastq_path = tmp_dir / "short_reads.fq"
        fasta_path = tmp_dir / "contigs.fa"
        fastq_meta = generate_fastq(fastq_path, cfg["fastq_reads"], args.seed)
        fasta_meta = generate_fasta(fasta_path, cfg["fasta_contigs"], args.seed + 1)

        trim_fastq_path = tmp_dir / "trimmable_reads.fq"
        trim_fastq_meta = (
            generate_trimmable_fastq(trim_fastq_path, cfg["fastq_reads"], args.seed + 20)
            if ("seq-trim" in selected or args.compare_references)
            else {}
        )

        pair_r1_path = tmp_dir / "paired_r1.fq"
        pair_r2_path = tmp_dir / "paired_r2.fq"
        pair_meta = (
            generate_paired_fastq(
                pair_r1_path,
                pair_r2_path,
                max(1_000, cfg["fastq_reads"] // 2),
                args.seed + 9,
            )
            if ("fastq-pair-check" in selected or args.compare_references)
            else {}
        )

        streaming_fasta_path = tmp_dir / "streaming_contigs.fa"
        streaming_fasta_meta = (
            generate_streaming_fasta(streaming_fasta_path, cfg["fasta_contigs"], args.seed + 6)
            if "recipes" in selected
            else {}
        )

        kmer_skewed_path = tmp_dir / "skewed_reads.fq"
        kmer_skewed_meta = (
            generate_skewed_fastq(kmer_skewed_path, cfg["kmer_skewed_reads"], args.seed + 3)
            if "seq-kmer" in selected
            else {}
        )

        bed_unsorted_path = tmp_dir / "intervals_unsorted.bed"
        bed_sorted_path = tmp_dir / "intervals_sorted.bed"
        bed_b_unsorted_path = tmp_dir / "intervals_b_unsorted.bed"
        need_bed = bool(
            selected
            & {
                "bed-complement",
                "bed-intersect",
                "bed-merge",
                "bed-stats",
                "bed-subtract",
                "chrom-rename",
                "gzip-decompress",
                "recipes",
            }
            or args.compare_references
        )
        if need_bed:
            bed_unsorted_meta, bed_sorted_meta = generate_bed_pair(
                bed_unsorted_path, bed_sorted_path, cfg["bed_intervals"], args.seed + 4
            )
        else:
            bed_unsorted_meta, bed_sorted_meta = {}, {}

        chrom_sizes_path = tmp_dir / "genome.chrom.sizes"
        need_genome = bool(
            selected & {"bed-complement", "bed-slop", "bed-windows"}
            or args.compare_references
        )
        chrom_sizes_meta = generate_chrom_sizes(chrom_sizes_path) if need_genome else {}
        bed_windows_meta = dict(chrom_sizes_meta) if ("bed-windows" in selected or args.compare_references) else {}

        if "bed-complement" in selected or args.compare_references:
            bed_complement_meta = {
                "records": bed_unsorted_meta["records"],
                "bases": bed_unsorted_meta["bases"],
                "bytes": bed_unsorted_meta["bytes"] + chrom_sizes_meta["bytes"],
            }
        else:
            bed_complement_meta = {}

        bed6_path = tmp_dir / "intervals_bed6.bed"
        if "bed-slop" in selected or args.compare_references:
            bed6_meta = generate_bed6_stranded(bed6_path, cfg["bed_intervals"], args.seed + 21)
            bed_slop_meta = {
                "records": bed6_meta["records"],
                "bases": bed6_meta["bases"],
                "bytes": bed6_meta["bytes"] + chrom_sizes_meta["bytes"],
            }
        else:
            bed6_meta = {}
            bed_slop_meta = {}

        if (selected & {"bed-intersect", "bed-subtract"}) or args.compare_references:
            bed_b_meta = generate_bed_target(
                bed_b_unsorted_path,
                max(1_000, cfg["bed_intervals"] // 2),
                args.seed + 7,
                a_seed=args.seed + 4,
                a_num_intervals=cfg["bed_intervals"],
            )
            bed_intersect_meta = {
                "records": bed_unsorted_meta["records"] + bed_b_meta["records"],
                "bases": bed_unsorted_meta["bases"] + bed_b_meta["bases"],
                "bytes": bed_unsorted_meta["bytes"] + bed_b_meta["bytes"],
            }
        else:
            bed_b_meta = {}
            bed_intersect_meta = {}

        vcf_path = tmp_dir / "variants.vcf"
        vcf_meta = (
            generate_vcf(vcf_path, cfg["vcf_records"], args.seed + 5)
            if (
                selected
                & {
                    "chrom-rename",
                    "redact",
                    "tabix-index",
                    "vcf-bed-intersect",
                    "vcf-filter",
                    "vcf-query",
                    "vcf-stats",
                    "recipes",
                }
                or args.compare_references
            )
            else {}
        )

        vcf_panel_bed_path = tmp_dir / "vcf_panel.bed"
        if "vcf-bed-intersect" in selected or "recipes" in selected or args.compare_references:
            vcf_panel_bed_meta = generate_vcf_panel_bed(
                vcf_panel_bed_path, cfg["vcf_records"], args.seed + 8
            )
            vcf_bed_intersect_meta = {
                "records": vcf_meta["records"],
                "bases": vcf_meta["bases"],
                "bytes": vcf_meta["bytes"] + vcf_panel_bed_meta["bytes"],
            }
        else:
            vcf_panel_bed_meta = {}
            vcf_bed_intersect_meta = {}

        vcf_norm_ref_path = tmp_dir / "vcf_norm_ref.fa"
        vcf_norm_vcf_path = tmp_dir / "vcf_norm_variants.vcf"
        if "vcf-normalize" in selected or args.compare_references:
            vcf_norm_ref_meta, vcf_norm_vcf_meta = generate_vcf_normalize_workload(
                vcf_norm_ref_path, vcf_norm_vcf_path, cfg["vcf_records"], args.seed + 24
            )
            vcf_norm_meta = {
                "records": vcf_norm_vcf_meta["records"],
                "bases": vcf_norm_vcf_meta["bases"],
                "bytes": vcf_norm_vcf_meta["bytes"] + vcf_norm_ref_meta["bytes"],
            }
        else:
            vcf_norm_ref_meta, vcf_norm_vcf_meta, vcf_norm_meta = {}, {}, {}

        vcf_conc_truth_path = tmp_dir / "vcf_conc_truth.vcf"
        vcf_conc_query_path = tmp_dir / "vcf_conc_query.vcf"
        if "vcf-concordance" in selected or args.compare_references:
            vcf_conc_truth_meta, vcf_conc_query_meta = generate_vcf_concordance_pair(
                vcf_conc_truth_path, vcf_conc_query_path, cfg["vcf_records"], args.seed + 25
            )
            vcf_conc_meta = {
                "records": vcf_conc_truth_meta["records"] + vcf_conc_query_meta["records"],
                "bases": vcf_conc_truth_meta["bases"] + vcf_conc_query_meta["bases"],
                "bytes": vcf_conc_truth_meta["bytes"] + vcf_conc_query_meta["bytes"],
            }
        else:
            vcf_conc_truth_meta, vcf_conc_query_meta, vcf_conc_meta = {}, {}, {}

        gff_path = tmp_dir / "annotations.gff3"
        if (selected & {"gff-stats", "gff-to-bed", "recipes"}) or args.compare_references:
            gff_meta = generate_gff3(gff_path, cfg["gff_records"], args.seed + 26)
        else:
            gff_meta = {}

        if "recipes" in selected:
            gff_vcf_recipe_meta = {
                "records": vcf_meta["records"] + gff_meta["records"],
                "bases": vcf_meta["bases"] + gff_meta["bases"],
                "bytes": vcf_meta["bytes"] + gff_meta["bytes"],
            }
        else:
            gff_vcf_recipe_meta = {}

        gzip_fastq_path = tmp_dir / "short_reads.fq.gz"
        bgzf_bed_path = tmp_dir / "intervals_unsorted.bed.gz"
        if "gzip-decompress" in selected:
            fastq_raw_len = _compress_file_gzip(fastq_path, gzip_fastq_path, compresslevel=6)
            gzip_fastq_meta = {
                "records": fastq_meta["records"],
                "bases": fastq_raw_len,
                "bytes": gzip_fastq_path.stat().st_size,
            }
            bgzf_bed_meta = generate_bgzf(
                bgzf_bed_path,
                bed_unsorted_path.read_bytes(),
                records=bed_unsorted_meta["records"],
            )
        else:
            gzip_fastq_meta = {}
            bgzf_bed_meta = {}

        bam_path = tmp_dir / "alignments.bam"
        if (
            selected
            & {
                "bam-stats",
                "bam-depth",
                "bam-bin-counts",
                "bam-longread-qc",
                "bam-time-slice",
                "bam-allele-counts",
                "bam-filter",
                "bam-redact",
                "bam-chimeric",
            }
        ) or args.compare_references:
            bam_meta = generate_bam(bam_path, cfg["bam_records"], args.seed + 30)
        else:
            bam_meta = {}

        bed_map_targets_path = tmp_dir / "bed_map_targets.bed"
        bed_map_values_path = tmp_dir / "bed_map_values.bed"
        if "bed-map" in selected or args.compare_references:
            bed_map_targets_meta, bed_map_values_meta = generate_bed_map_workload(
                bed_map_targets_path,
                bed_map_values_path,
                max(1_000, cfg["bed_intervals"] // 2),
                cfg["bed_intervals"],
                args.seed + 32,
            )
            bed_map_meta = {
                "records": bed_map_targets_meta["records"] + bed_map_values_meta["records"],
                "bases": bed_map_targets_meta["bases"] + bed_map_values_meta["bases"],
                "bytes": bed_map_targets_meta["bytes"] + bed_map_values_meta["bytes"],
            }
        else:
            bed_map_targets_meta, bed_map_values_meta, bed_map_meta = {}, {}, {}

        bed_sample_path = tmp_dir / "bed5_probes.bed"
        if "bed-sample" in selected or args.compare_references:
            bed_sample_meta = generate_bed5_probes(
                bed_sample_path, cfg["bed_intervals"], args.seed + 33
            )
        else:
            bed_sample_meta = {}

        mod_bam_path = tmp_dir / "mod_alignments.bam"
        if "bam-mod-pileup" in selected or args.compare_references:
            mod_bam_meta = generate_mod_bam(
                mod_bam_path, cfg["bam_records"], args.seed + 34
            )
        else:
            mod_bam_meta = {}

        bam_depth_targets_path = tmp_dir / "bam_depth_targets.bed"
        if "bam-depth" in selected or args.compare_references:
            bam_depth_targets_meta = generate_bam_depth_targets(
                bam_depth_targets_path, 2_000, args.seed + 35
            )
            bam_depth_meta = {
                "records": bam_meta["records"],
                "bases": bam_meta["bases"],
                "bytes": bam_meta["bytes"] + bam_depth_targets_meta["bytes"],
            }
        else:
            bam_depth_targets_meta, bam_depth_meta = {}, {}

        bed_nuc_ref_path = tmp_dir / "bed_nuc_ref.fa"
        bed_nuc_bed_path = tmp_dir / "bed_nuc_intervals.bed"
        if "bed-nuc" in selected or args.compare_references:
            bed_nuc_ref_meta, bed_nuc_bed_meta = generate_bed_nuc_workload(
                bed_nuc_ref_path, bed_nuc_bed_path, cfg["bed_intervals"], args.seed + 40
            )
            bed_nuc_meta = {
                "records": bed_nuc_bed_meta["records"],
                "bases": bed_nuc_bed_meta["bases"],
                "bytes": bed_nuc_bed_meta["bytes"] + bed_nuc_ref_meta["bytes"],
            }
        else:
            bed_nuc_ref_meta, bed_nuc_bed_meta, bed_nuc_meta = {}, {}, {}

        bam_allele_sites_path = tmp_dir / "bam_allele_sites.vcf"
        if "bam-allele-counts" in selected or args.compare_references:
            bam_allele_sites_meta = generate_bam_allele_sites(
                bam_allele_sites_path, 2_000, args.seed + 41
            )
            bam_allele_counts_meta = {
                "records": bam_meta["records"],
                "bases": bam_meta["bases"],
                "bytes": bam_meta["bytes"] + bam_allele_sites_meta["bytes"],
            }
        else:
            bam_allele_sites_meta, bam_allele_counts_meta = {}, {}

        chrom_aliases_path = tmp_dir / "chrom_aliases.tsv"
        if "chrom-rename" in selected or args.compare_references:
            chrom_aliases_meta = generate_chrom_aliases(chrom_aliases_path)
            chrom_rename_bed_meta = {
                "records": bed_unsorted_meta["records"],
                "bases": bed_unsorted_meta["bases"],
                "bytes": bed_unsorted_meta["bytes"] + chrom_aliases_meta["bytes"],
            }
            chrom_rename_vcf_meta = {
                "records": vcf_meta["records"],
                "bases": vcf_meta["bases"],
                "bytes": vcf_meta["bytes"] + chrom_aliases_meta["bytes"],
            }
        else:
            chrom_aliases_meta, chrom_rename_bed_meta, chrom_rename_vcf_meta = {}, {}, {}

        detect_small_path = tmp_dir / "detect_small.fa"
        detect_small_meta = generate_fasta(detect_small_path, 1, args.seed + 2)
        detect_gz_path = tmp_dir / "detect_small.fa.gz"
        detect_gz_path.write_bytes(gzip.compress(detect_small_path.read_bytes(), mtime=0))
        detect_gz_meta = {"records": 1, "bases": detect_small_meta["bases"], "bytes": detect_gz_path.stat().st_size}

        wasm_fastq_path = tmp_dir / "wasm_reads.fq"
        wasm_trim_fastq_path = tmp_dir / "wasm_trimmable_reads.fq"
        wasm_fasta_path = tmp_dir / "wasm_contigs.fa"
        wasm_pair_r1_path = tmp_dir / "wasm_paired_r1.fq"
        wasm_pair_r2_path = tmp_dir / "wasm_paired_r2.fq"
        wasm_kmer_skewed_path = tmp_dir / "wasm_skewed_reads.fq"
        wasm_bed_unsorted_path = tmp_dir / "wasm_intervals_unsorted.bed"
        wasm_bed_sorted_path = tmp_dir / "wasm_intervals_sorted.bed"
        wasm_bed_b_unsorted_path = tmp_dir / "wasm_intervals_b_unsorted.bed"
        wasm_bed6_path = tmp_dir / "wasm_intervals_bed6.bed"
        wasm_vcf_path = tmp_dir / "wasm_variants.vcf"
        wasm_vcf_panel_bed_path = tmp_dir / "wasm_vcf_panel.bed"
        wasm_vcf_norm_ref_path = tmp_dir / "wasm_vcf_norm_ref.fa"
        wasm_vcf_norm_vcf_path = tmp_dir / "wasm_vcf_norm_variants.vcf"
        wasm_vcf_conc_truth_path = tmp_dir / "wasm_vcf_conc_truth.vcf"
        wasm_vcf_conc_query_path = tmp_dir / "wasm_vcf_conc_query.vcf"
        wasm_gff_path = tmp_dir / "wasm_annotations.gff3"
        wasm_gzip_fastq_path = tmp_dir / "wasm_reads.fq.gz"
        wasm_bgzf_bed_path = tmp_dir / "wasm_intervals_unsorted.bed.gz"
        wasm_bam_path = tmp_dir / "wasm_alignments.bam"
        wasm_bed_map_targets_path = tmp_dir / "wasm_bed_map_targets.bed"
        wasm_bed_map_values_path = tmp_dir / "wasm_bed_map_values.bed"
        wasm_bed_sample_path = tmp_dir / "wasm_bed5_probes.bed"
        wasm_mod_bam_path = tmp_dir / "wasm_mod_alignments.bam"
        wasm_bam_depth_targets_path = tmp_dir / "wasm_bam_depth_targets.bed"
        wasm_chrom_sizes_path = tmp_dir / "wasm_genome.chrom.sizes"
        wasm_bed_nuc_ref_path = tmp_dir / "wasm_bed_nuc_ref.fa"
        wasm_bed_nuc_bed_path = tmp_dir / "wasm_bed_nuc_intervals.bed"
        wasm_bam_allele_sites_path = tmp_dir / "wasm_bam_allele_sites.vcf"
        if not args.skip_wasm:
            wasm_fastq_meta = generate_fastq(wasm_fastq_path, cfg["wasm_fastq_reads"], args.seed + 10)
            wasm_trim_fastq_meta = (
                generate_trimmable_fastq(
                    wasm_trim_fastq_path, cfg["wasm_fastq_reads"], args.seed + 22
                )
                if "seq-trim" in selected
                else {}
            )
            wasm_fasta_meta = generate_fasta(wasm_fasta_path, cfg["wasm_fasta_contigs"], args.seed + 11)
            wasm_pair_meta = (
                generate_paired_fastq(
                    wasm_pair_r1_path,
                    wasm_pair_r2_path,
                    max(500, cfg["wasm_fastq_reads"] // 2),
                    args.seed + 17,
                )
                if "fastq-pair-check" in selected
                else {}
            )
            wasm_kmer_skewed_meta = (
                generate_skewed_fastq(
                    wasm_kmer_skewed_path, cfg["wasm_kmer_skewed_reads"], args.seed + 12
                )
                if "seq-kmer" in selected
                else {}
            )
            if selected & {
                "bed-complement",
                "bed-intersect",
                "bed-merge",
                "bed-stats",
                "bed-subtract",
                "chrom-rename",
                "gzip-decompress",
            }:
                wasm_bed_unsorted_meta, wasm_bed_sorted_meta = generate_bed_pair(
                    wasm_bed_unsorted_path,
                    wasm_bed_sorted_path,
                    cfg["wasm_bed_intervals"],
                    args.seed + 13,
                )
            else:
                wasm_bed_unsorted_meta, wasm_bed_sorted_meta = {}, {}
            if "bed-complement" in selected:
                wasm_bed_complement_meta = {
                    "records": wasm_bed_unsorted_meta["records"],
                    "bases": wasm_bed_unsorted_meta["bases"],
                    "bytes": wasm_bed_unsorted_meta["bytes"] + chrom_sizes_meta["bytes"],
                }
            else:
                wasm_bed_complement_meta = {}
            if "bed-slop" in selected:
                wasm_bed6_meta = generate_bed6_stranded(
                    wasm_bed6_path, cfg["wasm_bed_intervals"], args.seed + 23
                )
                wasm_bed_slop_meta = {
                    "records": wasm_bed6_meta["records"],
                    "bases": wasm_bed6_meta["bases"],
                    "bytes": wasm_bed6_meta["bytes"] + chrom_sizes_meta["bytes"],
                }
            else:
                wasm_bed6_meta = {}
                wasm_bed_slop_meta = {}
            if selected & {"bed-intersect", "bed-subtract"}:
                wasm_bed_b_meta = generate_bed_target(
                    wasm_bed_b_unsorted_path,
                    max(1_000, cfg["wasm_bed_intervals"] // 2),
                    args.seed + 15,
                    a_seed=args.seed + 13,
                    a_num_intervals=cfg["wasm_bed_intervals"],
                )
                wasm_bed_intersect_meta = {
                    "records": wasm_bed_unsorted_meta["records"] + wasm_bed_b_meta["records"],
                    "bases": wasm_bed_unsorted_meta["bases"] + wasm_bed_b_meta["bases"],
                    "bytes": wasm_bed_unsorted_meta["bytes"] + wasm_bed_b_meta["bytes"],
                }
            else:
                wasm_bed_b_meta = {}
                wasm_bed_intersect_meta = {}
            wasm_vcf_meta = (
                generate_vcf(wasm_vcf_path, cfg["wasm_vcf_records"], args.seed + 14)
                if (
                    selected
                    & {
                        "chrom-rename",
                        "redact",
                        "tabix-index",
                        "vcf-bed-intersect",
                        "vcf-filter",
                        "vcf-query",
                        "vcf-stats",
                    }
                )
                else {}
            )
            if "vcf-bed-intersect" in selected:
                wasm_vcf_panel_bed_meta = generate_vcf_panel_bed(
                    wasm_vcf_panel_bed_path, cfg["wasm_vcf_records"], args.seed + 16
                )
                wasm_vcf_bed_intersect_meta = {
                    "records": wasm_vcf_meta["records"],
                    "bases": wasm_vcf_meta["bases"],
                    "bytes": wasm_vcf_meta["bytes"] + wasm_vcf_panel_bed_meta["bytes"],
                }
            else:
                wasm_vcf_panel_bed_meta = {}
                wasm_vcf_bed_intersect_meta = {}
            if "vcf-normalize" in selected:
                wasm_vcf_norm_ref_meta, wasm_vcf_norm_vcf_meta = generate_vcf_normalize_workload(
                    wasm_vcf_norm_ref_path,
                    wasm_vcf_norm_vcf_path,
                    cfg["wasm_vcf_records"],
                    args.seed + 27,
                )
                wasm_vcf_norm_meta = {
                    "records": wasm_vcf_norm_vcf_meta["records"],
                    "bases": wasm_vcf_norm_vcf_meta["bases"],
                    "bytes": wasm_vcf_norm_vcf_meta["bytes"] + wasm_vcf_norm_ref_meta["bytes"],
                }
            else:
                wasm_vcf_norm_ref_meta, wasm_vcf_norm_vcf_meta, wasm_vcf_norm_meta = {}, {}, {}
            if "vcf-concordance" in selected:
                wasm_vcf_conc_truth_meta, wasm_vcf_conc_query_meta = generate_vcf_concordance_pair(
                    wasm_vcf_conc_truth_path,
                    wasm_vcf_conc_query_path,
                    cfg["wasm_vcf_records"],
                    args.seed + 28,
                )
                wasm_vcf_conc_meta = {
                    "records": wasm_vcf_conc_truth_meta["records"] + wasm_vcf_conc_query_meta["records"],
                    "bases": wasm_vcf_conc_truth_meta["bases"] + wasm_vcf_conc_query_meta["bases"],
                    "bytes": wasm_vcf_conc_truth_meta["bytes"] + wasm_vcf_conc_query_meta["bytes"],
                }
            else:
                wasm_vcf_conc_truth_meta, wasm_vcf_conc_query_meta, wasm_vcf_conc_meta = {}, {}, {}
            if selected & {"gff-stats", "gff-to-bed"}:
                wasm_gff_meta = generate_gff3(
                    wasm_gff_path, cfg["wasm_gff_records"], args.seed + 29
                )
            else:
                wasm_gff_meta = {}
            if "gzip-decompress" in selected:
                wasm_fastq_raw, wasm_gz_fastq_records = _slice_complete_fastq(
                    wasm_fastq_path.read_bytes(), WASM_GZIP_MAX_RAW_BYTES
                )
                wasm_gzip_fastq_path.write_bytes(
                    gzip.compress(wasm_fastq_raw, compresslevel=6, mtime=0)
                )
                wasm_gzip_fastq_meta = {
                    "records": wasm_gz_fastq_records,
                    "bases": len(wasm_fastq_raw),
                    "bytes": wasm_gzip_fastq_path.stat().st_size,
                }
                wasm_bed_raw, wasm_bgzf_bed_records = _slice_complete_lines(
                    wasm_bed_unsorted_path.read_bytes(), WASM_GZIP_MAX_RAW_BYTES
                )
                wasm_bgzf_bed_meta = generate_bgzf(
                    wasm_bgzf_bed_path,
                    wasm_bed_raw,
                    records=wasm_bgzf_bed_records,
                )
            else:
                wasm_gzip_fastq_meta = {}
                wasm_bgzf_bed_meta = {}
            if selected & {
                "bam-stats",
                "bam-depth",
                "bam-bin-counts",
                "bam-longread-qc",
                "bam-time-slice",
                "bam-allele-counts",
                "bam-filter",
                "bam-redact",
                "bam-chimeric",
            }:
                wasm_bam_meta = generate_bam(
                    wasm_bam_path, cfg["wasm_bam_records"], args.seed + 31
                )
            else:
                wasm_bam_meta = {}
            if "bed-map" in selected:
                wasm_bed_map_targets_meta, wasm_bed_map_values_meta = generate_bed_map_workload(
                    wasm_bed_map_targets_path,
                    wasm_bed_map_values_path,
                    max(1_000, cfg["wasm_bed_intervals"] // 2),
                    cfg["wasm_bed_intervals"],
                    args.seed + 36,
                )
                wasm_bed_map_meta = {
                    "records": wasm_bed_map_targets_meta["records"] + wasm_bed_map_values_meta["records"],
                    "bases": wasm_bed_map_targets_meta["bases"] + wasm_bed_map_values_meta["bases"],
                    "bytes": wasm_bed_map_targets_meta["bytes"] + wasm_bed_map_values_meta["bytes"],
                }
            else:
                wasm_bed_map_targets_meta, wasm_bed_map_values_meta, wasm_bed_map_meta = {}, {}, {}
            if "bed-sample" in selected:
                wasm_bed_sample_meta = generate_bed5_probes(
                    wasm_bed_sample_path, cfg["wasm_bed_intervals"], args.seed + 37
                )
            else:
                wasm_bed_sample_meta = {}
            if "bam-mod-pileup" in selected:
                wasm_mod_bam_meta = generate_mod_bam(
                    wasm_mod_bam_path, cfg["wasm_bam_records"], args.seed + 38
                )
            else:
                wasm_mod_bam_meta = {}
            if "bam-depth" in selected:
                wasm_bam_depth_targets_meta = generate_bam_depth_targets(
                    wasm_bam_depth_targets_path, 1_000, args.seed + 39
                )
                wasm_bam_depth_meta = {
                    "records": wasm_bam_meta["records"],
                    "bases": wasm_bam_meta["bases"],
                    "bytes": wasm_bam_meta["bytes"] + wasm_bam_depth_targets_meta["bytes"],
                }
            else:
                wasm_bam_depth_targets_meta, wasm_bam_depth_meta = {}, {}
            if "bed-windows" in selected:
                wasm_bed_windows_meta = generate_chrom_sizes(
                    wasm_chrom_sizes_path, chrom_length=10_000_000
                )
            else:
                wasm_bed_windows_meta = {}
            if "bed-nuc" in selected:
                wasm_bed_nuc_ref_meta, wasm_bed_nuc_bed_meta = generate_bed_nuc_workload(
                    wasm_bed_nuc_ref_path,
                    wasm_bed_nuc_bed_path,
                    cfg["wasm_bed_intervals"],
                    args.seed + 42,
                    contig_len=131_072,
                )
                wasm_bed_nuc_meta = {
                    "records": wasm_bed_nuc_bed_meta["records"],
                    "bases": wasm_bed_nuc_bed_meta["bases"],
                    "bytes": wasm_bed_nuc_bed_meta["bytes"] + wasm_bed_nuc_ref_meta["bytes"],
                }
            else:
                wasm_bed_nuc_ref_meta, wasm_bed_nuc_bed_meta, wasm_bed_nuc_meta = {}, {}, {}
            if "bam-allele-counts" in selected:
                wasm_bam_allele_sites_meta = generate_bam_allele_sites(
                    wasm_bam_allele_sites_path, 1_000, args.seed + 43
                )
                wasm_bam_allele_counts_meta = {
                    "records": wasm_bam_meta["records"],
                    "bases": wasm_bam_meta["bases"],
                    "bytes": wasm_bam_meta["bytes"] + wasm_bam_allele_sites_meta["bytes"],
                }
            else:
                wasm_bam_allele_sites_meta, wasm_bam_allele_counts_meta = {}, {}
            if "chrom-rename" in selected:
                wasm_chrom_rename_bed_meta = {
                    "records": wasm_bed_unsorted_meta["records"],
                    "bases": wasm_bed_unsorted_meta["bases"],
                    "bytes": wasm_bed_unsorted_meta["bytes"] + chrom_aliases_meta["bytes"],
                }
                wasm_chrom_rename_vcf_meta = {
                    "records": wasm_vcf_meta["records"],
                    "bases": wasm_vcf_meta["bases"],
                    "bytes": wasm_vcf_meta["bytes"] + chrom_aliases_meta["bytes"],
                }
            else:
                wasm_chrom_rename_bed_meta, wasm_chrom_rename_vcf_meta = {}, {}
        else:
            wasm_fastq_meta = {}
            wasm_trim_fastq_meta = {}
            wasm_fasta_meta = {}
            wasm_pair_meta = {}
            wasm_kmer_skewed_meta = {}
            wasm_bed_unsorted_meta = {}
            wasm_bed_sorted_meta = {}
            wasm_bed_complement_meta = {}
            wasm_bed6_meta = {}
            wasm_bed_slop_meta = {}
            wasm_bed_b_meta = {}
            wasm_bed_intersect_meta = {}
            wasm_vcf_meta = {}
            wasm_vcf_panel_bed_meta = {}
            wasm_vcf_bed_intersect_meta = {}
            wasm_gzip_fastq_meta = {}
            wasm_bgzf_bed_meta = {}
            wasm_bam_meta = {}
            wasm_bed_map_targets_meta = {}
            wasm_bed_map_values_meta = {}
            wasm_bed_map_meta = {}
            wasm_bed_sample_meta = {}
            wasm_mod_bam_meta = {}
            wasm_bam_depth_targets_meta = {}
            wasm_bam_depth_meta = {}
            wasm_bed_windows_meta = {}
            wasm_bed_nuc_ref_meta = {}
            wasm_bed_nuc_bed_meta = {}
            wasm_bed_nuc_meta = {}
            wasm_bam_allele_sites_meta = {}
            wasm_bam_allele_counts_meta = {}
            wasm_chrom_rename_bed_meta = {}
            wasm_chrom_rename_vcf_meta = {}

        native_results: list[dict[str, Any]] = []
        wasm_results: list[dict[str, Any]] = []

        # --- moonwater.seq-detect ---
        if "seq-detect" in selected:
            bin_detect = native_dir / "moonwater-seq-detect"
            native_results.append(
                bench_native(
                    "seq-detect small FASTA",
                    "moonwater.seq-detect",
                    [str(bin_detect), str(detect_small_path)],
                    detect_small_meta,
                    bin_detect,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="Startup-dominated: O(1) prefix inspection is microseconds; wall time reflects OS process spawn.",
                )
            )
            native_results.append(
                bench_native(
                    "seq-detect large FASTA",
                    "moonwater.seq-detect",
                    [str(bin_detect), str(fasta_path)],
                    fasta_meta,
                    bin_detect,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="Startup-dominated: O(1) prefix inspection reads only byte 0 regardless of file size.",
                )
            )
            native_results.append(
                bench_native(
                    "seq-detect gzip magic",
                    "moonwater.seq-detect",
                    [str(bin_detect), str(detect_gz_path)],
                    detect_gz_meta,
                    bin_detect,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="Startup-dominated: inspects only 2-byte gzip magic header.",
                )
            )
            if not args.skip_wasm:
                wasm_detect = wasm_dir / "moonwater_seq_detect_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-detect small FASTA",
                        "moonwater.seq-detect",
                        wasm_detect,
                        detect_small_path,
                        detect_small_meta,
                        {},
                        wasm_warmup,
                        reps,
                        inner_iters=50,
                        note="Sub-microsecond prefix check; end-to-end time is dominated by host-to-WASM buffer copy.",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-detect large FASTA (copy vs core)",
                        "moonwater.seq-detect",
                        wasm_detect,
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {},
                        wasm_warmup,
                        reps,
                        inner_iters=1,
                        note="Copy-dominated: core mw_execute inspects byte 0 in O(1); end-to-end time measures copying the full buffer.",
                    )
                )

        # --- moonwater.seq-stats ---
        if "seq-stats" in selected:
            bin_stats = native_dir / "moonwater-seq-stats"
            native_results.append(
                bench_native(
                    "seq-stats FASTQ",
                    "moonwater.seq-stats",
                    [str(bin_stats), "--format", "fastq", str(fastq_path)],
                    fastq_meta,
                    bin_stats,
                    warmup,
                    reps,
                    check_json_stdout=True,
                )
            )
            native_results.append(
                bench_native(
                    "seq-stats FASTA",
                    "moonwater.seq-stats",
                    [str(bin_stats), "--format", "fasta", str(fasta_path)],
                    fasta_meta,
                    bin_stats,
                    warmup,
                    reps,
                    check_json_stdout=True,
                )
            )
            if not args.skip_wasm:
                wasm_stats = wasm_dir / "moonwater_seq_stats_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-stats FASTQ",
                        "moonwater.seq-stats",
                        wasm_stats,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {"format": "fastq"},
                        wasm_warmup,
                        reps,
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-stats FASTA",
                        "moonwater.seq-stats",
                        wasm_stats,
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {"format": "fasta"},
                        wasm_warmup,
                        reps,
                    )
                )

        # --- moonwater.seq-filter ---
        if "seq-filter" in selected:
            bin_filter = native_dir / "moonwater-seq-filter"
            native_results.append(
                bench_native(
                    "seq-filter FASTQ (len>=120, N<=2)",
                    "moonwater.seq-filter",
                    [
                        str(bin_filter),
                        "--format",
                        "fastq",
                        "--min-length",
                        "120",
                        "--max-n-bases",
                        "2",
                        str(fastq_path),
                    ],
                    fastq_meta,
                    bin_filter,
                    warmup,
                    reps,
                )
            )
            native_results.append(
                bench_native(
                    "seq-filter FASTA (len>=2000, N<=50)",
                    "moonwater.seq-filter",
                    [
                        str(bin_filter),
                        "--format",
                        "fasta",
                        "--min-length",
                        "2000",
                        "--max-n-bases",
                        "50",
                        str(fasta_path),
                    ],
                    fasta_meta,
                    bin_filter,
                    warmup,
                    reps,
                )
            )
            if not args.skip_wasm:
                wasm_filter = wasm_dir / "moonwater_seq_filter_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-filter FASTQ",
                        "moonwater.seq-filter",
                        wasm_filter,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {
                            "format": "fastq",
                            "minLength": 120,
                            "maxLength": 1_000_000_000,
                            "maxNBases": 2,
                            "lineWidth": 0,
                        },
                        wasm_warmup,
                        reps,
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-filter FASTA",
                        "moonwater.seq-filter",
                        wasm_filter,
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {
                            "format": "fasta",
                            "minLength": 2000,
                            "maxLength": 1_000_000_000,
                            "maxNBases": 50,
                            "lineWidth": 0,
                        },
                        wasm_warmup,
                        reps,
                    )
                )

        # --- moonwater.seq-revcomp ---
        if "seq-revcomp" in selected:
            bin_revcomp = native_dir / "moonwater-seq-revcomp"
            native_results.append(
                bench_native(
                    "seq-revcomp FASTQ (DNA)",
                    "moonwater.seq-revcomp",
                    [
                        str(bin_revcomp),
                        "--format",
                        "fastq",
                        "--alphabet",
                        "dna",
                        "--unknown-byte",
                        "reject",
                        str(fastq_path),
                    ],
                    fastq_meta,
                    bin_revcomp,
                    warmup,
                    reps,
                )
            )
            native_results.append(
                bench_native(
                    "seq-revcomp FASTA (DNA)",
                    "moonwater.seq-revcomp",
                    [
                        str(bin_revcomp),
                        "--format",
                        "fasta",
                        "--alphabet",
                        "dna",
                        "--unknown-byte",
                        "reject",
                        str(fasta_path),
                    ],
                    fasta_meta,
                    bin_revcomp,
                    warmup,
                    reps,
                )
            )
            if not args.skip_wasm:
                wasm_revcomp = wasm_dir / "moonwater_seq_revcomp_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-revcomp FASTQ (DNA)",
                        "moonwater.seq-revcomp",
                        wasm_revcomp,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {
                            "format": "fastq",
                            "alphabet": "dna",
                            "unknownBytePolicy": "reject",
                            "lineWidth": 0,
                        },
                        wasm_warmup,
                        reps,
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-revcomp FASTA (DNA)",
                        "moonwater.seq-revcomp",
                        wasm_revcomp,
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {
                            "format": "fasta",
                            "alphabet": "dna",
                            "unknownBytePolicy": "reject",
                            "lineWidth": 0,
                        },
                        wasm_warmup,
                        reps,
                    )
                )

        # --- moonwater.seq-qual ---
        if "seq-qual" in selected:
            bin_qual = native_dir / "moonwater-seq-qual"
            native_results.append(
                bench_native(
                    "seq-qual FASTQ (phred33)",
                    "moonwater.seq-qual",
                    [str(bin_qual), "--encoding", "phred33", str(fastq_path)],
                    fastq_meta,
                    bin_qual,
                    warmup,
                    reps,
                    check_json_stdout=True,
                )
            )
            if not args.skip_wasm:
                wasm_qual = wasm_dir / "moonwater_seq_qual_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-qual FASTQ (phred33)",
                        "moonwater.seq-qual",
                        wasm_qual,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {"encoding": "phred33"},
                        wasm_warmup,
                        reps,
                    )
                )

        # --- moonwater.seq-kmer ---
        if "seq-kmer" in selected:
            bin_kmer = native_dir / "moonwater-seq-kmer"
            native_results.append(
                bench_native(
                    "seq-kmer FASTQ (DNA k=21 canonical)",
                    "moonwater.seq-kmer",
                    [
                        str(bin_kmer),
                        "--format",
                        "fastq",
                        "--alphabet",
                        "dna",
                        "--k",
                        "21",
                        "--canonical",
                        "true",
                        "--ambiguous-base",
                        "skip",
                        "--min-count",
                        "2",
                        str(fastq_path),
                    ],
                    fastq_meta,
                    bin_kmer,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="262 KiB template pool (~250k distinct 21-mers, cache-resident working set).",
                )
            )
            native_results.append(
                bench_native(
                    "seq-kmer FASTQ skewed (~1% error, DNA k=21)",
                    "moonwater.seq-kmer",
                    [
                        str(bin_kmer),
                        "--format",
                        "fastq",
                        "--alphabet",
                        "dna",
                        "--k",
                        "21",
                        "--canonical",
                        "true",
                        "--ambiguous-base",
                        "skip",
                        "--min-count",
                        "2",
                        str(kmer_skewed_path),
                    ],
                    kmer_skewed_meta,
                    bin_kmer,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="Skewed k-mer spectrum (~1% point substitutions generating singleton error 21-mers alongside solid repeats).",
                )
            )
            native_results.append(
                bench_native(
                    "seq-kmer FASTA (DNA k=21 canonical)",
                    "moonwater.seq-kmer",
                    [
                        str(bin_kmer),
                        "--format",
                        "fasta",
                        "--alphabet",
                        "dna",
                        "--k",
                        "21",
                        "--canonical",
                        "true",
                        "--ambiguous-base",
                        "skip",
                        "--min-count",
                        "2",
                        str(fasta_path),
                    ],
                    fasta_meta,
                    bin_kmer,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="262 KiB template pool (~250k distinct 21-mers, cache-resident working set).",
                )
            )
            if not args.skip_wasm:
                wasm_kmer = wasm_dir / "moonwater_seq_kmer_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-kmer FASTQ (DNA k=21 canonical)",
                        "moonwater.seq-kmer",
                        wasm_kmer,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {
                            "alphabet": "dna",
                            "ambiguousBasePolicy": "skip",
                            "canonical": True,
                            "format": "fastq",
                            "k": 21,
                            "minCount": 2,
                        },
                        wasm_warmup,
                        reps,
                        note="262 KiB template pool (~250k distinct 21-mers, cache-resident working set).",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-kmer FASTQ skewed (~1% error, DNA k=21)",
                        "moonwater.seq-kmer",
                        wasm_kmer,
                        wasm_kmer_skewed_path,
                        wasm_kmer_skewed_meta,
                        {
                            "alphabet": "dna",
                            "ambiguousBasePolicy": "skip",
                            "canonical": True,
                            "format": "fastq",
                            "k": 21,
                            "minCount": 2,
                        },
                        wasm_warmup,
                        reps,
                        note="Skewed k-mer spectrum (~1% point substitutions generating singleton error 21-mers alongside solid repeats).",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "seq-kmer FASTA (DNA k=21 canonical)",
                        "moonwater.seq-kmer",
                        wasm_kmer,
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {
                            "alphabet": "dna",
                            "ambiguousBasePolicy": "skip",
                            "canonical": True,
                            "format": "fasta",
                            "k": 21,
                            "minCount": 2,
                        },
                        wasm_warmup,
                        reps,
                        note="262 KiB template pool (~250k distinct 21-mers, cache-resident working set).",
                    )
                )

        # --- moonwater.bed-merge ---
        if "bed-merge" in selected:
            bin_bed_merge = native_dir / "moonwater-bed-merge"
            native_results.append(
                bench_native(
                    "bed-merge unsorted BED3 (d=0)",
                    "moonwater.bed-merge",
                    [str(bin_bed_merge), "--distance", "0", str(bed_unsorted_path)],
                    bed_unsorted_meta,
                    bin_bed_merge,
                    warmup,
                    reps,
                    note="24-chrom clustered BED3 intervals shuffled (full O(N log N) sort + merge).",
                )
            )
            native_results.append(
                bench_native(
                    "bed-merge pre-sorted BED3 (d=0)",
                    "moonwater.bed-merge",
                    [str(bin_bed_merge), "--distance", "0", str(bed_sorted_path)],
                    bed_sorted_meta,
                    bin_bed_merge,
                    warmup,
                    reps,
                    note="Same 24-chrom clustered BED3 intervals pre-sorted in ASCII (chrom, start, end) order.",
                )
            )
            if not args.skip_wasm:
                wasm_bed_merge = wasm_dir / "moonwater_bed_merge_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "bed-merge unsorted BED3 (d=0)",
                        "moonwater.bed-merge",
                        wasm_bed_merge,
                        wasm_bed_unsorted_path,
                        wasm_bed_unsorted_meta,
                        {"distance": 0},
                        wasm_warmup,
                        reps,
                        note="24-chrom clustered BED3 intervals shuffled (full O(N log N) sort + merge).",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "bed-merge pre-sorted BED3 (d=0)",
                        "moonwater.bed-merge",
                        wasm_bed_merge,
                        wasm_bed_sorted_path,
                        wasm_bed_sorted_meta,
                        {"distance": 0},
                        wasm_warmup,
                        reps,
                        note="Same 24-chrom clustered BED3 intervals pre-sorted in ASCII (chrom, start, end) order.",
                    )
                )

        # --- moonwater.bed-stats ---
        if "bed-stats" in selected:
            bin_bed_stats = native_dir / "moonwater-bed-stats"
            native_results.append(
                bench_native(
                    "bed-stats unsorted BED3",
                    "moonwater.bed-stats",
                    [str(bin_bed_stats), str(bed_unsorted_path)],
                    bed_unsorted_meta,
                    bin_bed_stats,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="24-chrom clustered BED3 intervals shuffled (computes exact union mergedBases + discrete lower medianLength).",
                )
            )
            native_results.append(
                bench_native(
                    "bed-stats pre-sorted BED3",
                    "moonwater.bed-stats",
                    [str(bin_bed_stats), str(bed_sorted_path)],
                    bed_sorted_meta,
                    bin_bed_stats,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="Same 24-chrom clustered BED3 intervals pre-sorted in ASCII (chrom, start, end) order.",
                )
            )
            if not args.skip_wasm:
                wasm_bed_stats = wasm_dir / "moonwater_bed_stats_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "bed-stats unsorted BED3",
                        "moonwater.bed-stats",
                        wasm_bed_stats,
                        wasm_bed_unsorted_path,
                        wasm_bed_unsorted_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="24-chrom clustered BED3 intervals shuffled (computes exact union mergedBases + discrete lower medianLength).",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "bed-stats pre-sorted BED3",
                        "moonwater.bed-stats",
                        wasm_bed_stats,
                        wasm_bed_sorted_path,
                        wasm_bed_sorted_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="Same 24-chrom clustered BED3 intervals pre-sorted in ASCII (chrom, start, end) order.",
                    )
                )

        # --- moonwater.gzip-decompress ---
        if "gzip-decompress" in selected:
            bin_gzip = native_dir / "moonwater-gzip-decompress"
            native_results.append(
                bench_native(
                    "gzip-decompress FASTQ (single-member gzip)",
                    "moonwater.gzip-decompress",
                    [str(bin_gzip), str(gzip_fastq_path)],
                    gzip_fastq_meta,
                    bin_gzip,
                    warmup,
                    reps,
                    note="Single-member RFC 1952 gzip (level 6); throughput reported on compressed input bytes.",
                )
            )
            native_results.append(
                bench_native(
                    "gzip-decompress BED3 (multi-member BGZF)",
                    "moonwater.gzip-decompress",
                    [str(bin_gzip), str(bgzf_bed_path)],
                    bgzf_bed_meta,
                    bin_gzip,
                    warmup,
                    reps,
                    note="Multi-member BGZF (64 KiB blocks + 28-byte EOF block); throughput reported on compressed input bytes.",
                )
            )
            if not args.skip_wasm:
                wasm_gzip = wasm_dir / "moonwater_gzip_decompress_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "gzip-decompress FASTQ (single-member gzip)",
                        "moonwater.gzip-decompress",
                        wasm_gzip,
                        wasm_gzip_fastq_path,
                        wasm_gzip_fastq_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="Single-member RFC 1952 gzip (level 6); throughput reported on compressed input bytes (output capped under 10 MiB WASM limit).",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "gzip-decompress BED3 (multi-member BGZF)",
                        "moonwater.gzip-decompress",
                        wasm_gzip,
                        wasm_bgzf_bed_path,
                        wasm_bgzf_bed_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="Multi-member BGZF (64 KiB blocks + 28-byte EOF block); throughput reported on compressed input bytes (output capped under 10 MiB WASM limit).",
                    )
                )

        # --- moonwater.vcf-filter ---
        if "vcf-filter" in selected:
            bin_vcf_filter = native_dir / "moonwater-vcf-filter"
            native_results.append(
                bench_native(
                    "vcf-filter VCF 4.2 (PASS biallelic Q>=30)",
                    "moonwater.vcf-filter",
                    [
                        str(bin_vcf_filter),
                        "--pass-only",
                        "--biallelic-only",
                        "--variant-type",
                        "all",
                        "--min-qual",
                        "30",
                        "--missing-qual",
                        "drop",
                        str(vcf_path),
                    ],
                    vcf_meta,
                    bin_vcf_filter,
                    warmup,
                    reps,
                    note="24-chrom, 4-sample VCF 4.2 (~75% kept: PASS, biallelic, exact decimal QUAL>=30, missing QUAL dropped).",
                )
            )
            native_results.append(
                bench_native(
                    "vcf-filter VCF 4.2 (PASS pure SNPs Q>=30)",
                    "moonwater.vcf-filter",
                    [
                        str(bin_vcf_filter),
                        "--pass-only",
                        "--variant-type",
                        "snp",
                        "--min-qual",
                        "30",
                        "--missing-qual",
                        "drop",
                        str(vcf_path),
                    ],
                    vcf_meta,
                    bin_vcf_filter,
                    warmup,
                    reps,
                    note="24-chrom, 4-sample VCF 4.2 (strict pure-SNP site filter, exact decimal QUAL>=30, missing QUAL dropped).",
                )
            )
            if not args.skip_wasm:
                wasm_vcf_filter = wasm_dir / "moonwater_vcf_filter_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "vcf-filter VCF 4.2 (PASS biallelic Q>=30)",
                        "moonwater.vcf-filter",
                        wasm_vcf_filter,
                        wasm_vcf_path,
                        wasm_vcf_meta,
                        {
                            "biallelicOnly": True,
                            "chrom": "",
                            "minQual": 30,
                            "missingQualPolicy": "drop",
                            "passOnly": True,
                            "variantType": "all",
                        },
                        wasm_warmup,
                        reps,
                        note="24-chrom, 4-sample VCF 4.2 (~75% kept: PASS, biallelic, exact decimal QUAL>=30, missing QUAL dropped).",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "vcf-filter VCF 4.2 (PASS pure SNPs Q>=30)",
                        "moonwater.vcf-filter",
                        wasm_vcf_filter,
                        wasm_vcf_path,
                        wasm_vcf_meta,
                        {
                            "biallelicOnly": False,
                            "chrom": "",
                            "minQual": 30,
                            "missingQualPolicy": "drop",
                            "passOnly": True,
                            "variantType": "snp",
                        },
                        wasm_warmup,
                        reps,
                        note="24-chrom, 4-sample VCF 4.2 (strict pure-SNP site filter, exact decimal QUAL>=30, missing QUAL dropped).",
                    )
                )

        # --- moonwater.vcf-stats ---
        if "vcf-stats" in selected:
            bin_vcf = native_dir / "moonwater-vcf-stats"
            native_results.append(
                bench_native(
                    "vcf-stats multi-sample VCF 4.2",
                    "moonwater.vcf-stats",
                    [str(bin_vcf), str(vcf_path)],
                    vcf_meta,
                    bin_vcf,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="24-chrom, 4-sample VCF 4.2 (SNPs with ~2:1 Ti/Tv, indels, MNPs, multiallelic, symbolic/other, PASS/LowQual).",
                )
            )
            if not args.skip_wasm:
                wasm_vcf = wasm_dir / "moonwater_vcf_stats_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "vcf-stats multi-sample VCF 4.2",
                        "moonwater.vcf-stats",
                        wasm_vcf,
                        wasm_vcf_path,
                        wasm_vcf_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="24-chrom, 4-sample VCF 4.2 (SNPs with ~2:1 Ti/Tv, indels, MNPs, multiallelic, symbolic/other, PASS/LowQual).",
                    )
                )

        # --- moonwater.bed-intersect ---
        if "bed-intersect" in selected:
            bin_bed_intersect = native_dir / "moonwater-bed-intersect"
            bed_ix_note = (
                f"24-chrom unsorted BED3+ intersection: port a={bed_unsorted_meta['records']:,} "
                f"intervals ({bed_unsorted_meta['bytes'] / 1e6:.2f} MB) x port b={bed_b_meta['records']:,} "
                f"intervals ({bed_b_meta['bytes'] / 1e6:.2f} MB)."
            )
            for mode in ("intersect", "keep-a", "exclude-a"):
                native_results.append(
                    bench_native(
                        f"bed-intersect unsorted BED3 ({mode})",
                        "moonwater.bed-intersect",
                        [
                            str(bin_bed_intersect),
                            "-a",
                            str(bed_unsorted_path),
                            "-b",
                            str(bed_b_unsorted_path),
                            "--mode",
                            mode,
                        ],
                        bed_intersect_meta,
                        bin_bed_intersect,
                        warmup,
                        reps,
                        note=bed_ix_note,
                    )
                )
            if not args.skip_wasm:
                wasm_bed_intersect = wasm_dir / "moonwater_bed_intersect_wasm.wasm"
                wasm_bed_ix_note = (
                    f"24-chrom unsorted BED3+ intersection (moonwater-abi-v2): port a={wasm_bed_unsorted_meta['records']:,} "
                    f"intervals ({wasm_bed_unsorted_meta['bytes'] / 1e6:.2f} MB) x port b={wasm_bed_b_meta['records']:,} "
                    f"intervals ({wasm_bed_b_meta['bytes'] / 1e6:.2f} MB)."
                )
                for mode in ("intersect", "keep-a", "exclude-a"):
                    wasm_results.append(
                        bench_wasm(
                            f"bed-intersect unsorted BED3 ({mode})",
                            "moonwater.bed-intersect",
                            wasm_bed_intersect,
                            None,
                            wasm_bed_intersect_meta,
                            {"mode": mode},
                            wasm_warmup,
                            reps,
                            note=wasm_bed_ix_note,
                            input_ports={
                                "a": wasm_bed_unsorted_path,
                                "b": wasm_bed_b_unsorted_path,
                            },
                        )
                    )

        # --- moonwater.vcf-bed-intersect ---
        if "vcf-bed-intersect" in selected:
            bin_vcf_bed = native_dir / "moonwater-vcf-bed-intersect"
            vcf_bed_note = (
                f"24-chrom 4-sample VCF 4.2 ({vcf_meta['records']:,} records, {vcf_meta['bytes'] / 1e6:.2f} MB) "
                f"x unsorted BED3 panel ({vcf_panel_bed_meta['records']:,} regions, {vcf_panel_bed_meta['bytes'] / 1e6:.2f} MB); "
                f"chromMismatchPolicy=reject."
            )
            for mode in ("keep", "exclude"):
                native_results.append(
                    bench_native(
                        f"vcf-bed-intersect VCF 4.2 x BED3 ({mode})",
                        "moonwater.vcf-bed-intersect",
                        [
                            str(bin_vcf_bed),
                            "-v",
                            str(vcf_path),
                            "-r",
                            str(vcf_panel_bed_path),
                            "--mode",
                            mode,
                            "--chrom-mismatch",
                            "reject",
                        ],
                        vcf_bed_intersect_meta,
                        bin_vcf_bed,
                        warmup,
                        reps,
                        note=vcf_bed_note,
                    )
                )
            if not args.skip_wasm:
                wasm_vcf_bed = wasm_dir / "moonwater_vcf_bed_intersect_wasm.wasm"
                wasm_vcf_bed_note = (
                    f"24-chrom 4-sample VCF 4.2 ({wasm_vcf_meta['records']:,} records, {wasm_vcf_meta['bytes'] / 1e6:.2f} MB) "
                    f"x unsorted BED3 panel ({wasm_vcf_panel_bed_meta['records']:,} regions, {wasm_vcf_panel_bed_meta['bytes'] / 1e6:.2f} MB); "
                    f"moonwater-abi-v2, chromMismatchPolicy=reject."
                )
                for mode in ("keep", "exclude"):
                    wasm_results.append(
                        bench_wasm(
                            f"vcf-bed-intersect VCF 4.2 x BED3 ({mode})",
                            "moonwater.vcf-bed-intersect",
                            wasm_vcf_bed,
                            None,
                            wasm_vcf_bed_intersect_meta,
                            {"chromMismatchPolicy": "reject", "mode": mode},
                            wasm_warmup,
                            reps,
                            note=wasm_vcf_bed_note,
                            input_ports={
                                "regions": wasm_vcf_panel_bed_path,
                                "variants": wasm_vcf_path,
                            },
                        )
                    )

        # --- moonwater.fastq-pair-check ---
        if "fastq-pair-check" in selected:
            bin_pair = native_dir / "moonwater-fastq-pair-check"
            pair_note = (
                f"Synchronized paired-end FASTQ ({pair_meta['records']:,} pairs: "
                f"r1={pair_meta['r1Bytes'] / 1e6:.2f} MB, r2={pair_meta['r2Bytes'] / 1e6:.2f} MB; "
                "mixed Casava 1.8+ and legacy /1 & /2 headers)."
            )
            for policy in ("report", "reject"):
                native_results.append(
                    bench_native(
                        f"fastq-pair-check paired FASTQ (illumina, {policy})",
                        "moonwater.fastq-pair-check",
                        [
                            str(bin_pair),
                            "-1",
                            str(pair_r1_path),
                            "-2",
                            str(pair_r2_path),
                            "--id-matching",
                            "illumina",
                            "--mismatch-policy",
                            policy,
                        ],
                        pair_meta,
                        bin_pair,
                        warmup,
                        reps,
                        check_json_stdout=True,
                        note=pair_note,
                    )
                )
            if not args.skip_wasm:
                wasm_pair = wasm_dir / "moonwater_fastq_pair_check_wasm.wasm"
                wasm_pair_note = (
                    f"Synchronized paired-end FASTQ ({wasm_pair_meta['records']:,} pairs: "
                    f"r1={wasm_pair_meta['r1Bytes'] / 1e6:.2f} MB, r2={wasm_pair_meta['r2Bytes'] / 1e6:.2f} MB; "
                    "moonwater-abi-v2, mixed Casava 1.8+ and legacy /1 & /2 headers)."
                )
                for policy in ("report", "reject"):
                    wasm_results.append(
                        bench_wasm(
                            f"fastq-pair-check paired FASTQ (illumina, {policy})",
                            "moonwater.fastq-pair-check",
                            wasm_pair,
                            None,
                            wasm_pair_meta,
                            {"idMatching": "illumina", "mismatchPolicy": policy},
                            wasm_warmup,
                            reps,
                            note=wasm_pair_note,
                            input_ports={
                                "r1": wasm_pair_r1_path,
                                "r2": wasm_pair_r2_path,
                            },
                        )
                    )

        # --- moonwater.redact ---
        if "redact" in selected:
            bin_redact = native_dir / "moonwater-redact"
            native_results.append(
                bench_native(
                    "redact FASTQ (qualities=keep)",
                    "moonwater.redact",
                    [
                        str(bin_redact),
                        "--format",
                        "fastq",
                        "--seed",
                        "42",
                        "--qualities",
                        "keep",
                        str(fastq_path),
                    ],
                    fastq_meta,
                    bin_redact,
                    warmup,
                    reps,
                    note="SplitMix64 nucleotide scrambling + header replacement, preserving Phred+33 qualities verbatim.",
                )
            )
            native_results.append(
                bench_native(
                    "redact VCF 4.2 (infoPolicy=clear)",
                    "moonwater.redact",
                    [
                        str(bin_redact),
                        "--format",
                        "vcf",
                        "--seed",
                        "42",
                        "--info-policy",
                        "clear",
                        str(vcf_path),
                    ],
                    vcf_meta,
                    bin_redact,
                    warmup,
                    reps,
                    note="24-chrom, 4-sample VCF 4.2 grammar-preserving redaction (header sanitization, per-contig coordinate shift, INFO cleared, GT scrambled).",
                )
            )
            if not args.skip_wasm:
                wasm_redact = wasm_dir / "moonwater_redact_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "redact FASTQ (qualities=keep)",
                        "moonwater.redact",
                        wasm_redact,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {
                            "chromPolicy": "keep",
                            "coordinateShift": "random_offset",
                            "format": "fastq",
                            "infoPolicy": "clear",
                            "preserveMateSuffix": True,
                            "qualities": "keep",
                            "seed": 42,
                        },
                        wasm_warmup,
                        reps,
                        note="SplitMix64 nucleotide scrambling + header replacement, preserving Phred+33 qualities verbatim.",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "redact VCF 4.2 (infoPolicy=clear)",
                        "moonwater.redact",
                        wasm_redact,
                        wasm_vcf_path,
                        wasm_vcf_meta,
                        {
                            "chromPolicy": "keep",
                            "coordinateShift": "random_offset",
                            "format": "vcf",
                            "infoPolicy": "clear",
                            "preserveMateSuffix": True,
                            "qualities": "keep",
                            "seed": 42,
                        },
                        wasm_warmup,
                        reps,
                        note="24-chrom, 4-sample VCF 4.2 grammar-preserving redaction (header sanitization, per-contig coordinate shift, INFO cleared, GT scrambled).",
                    )
                )

        # --- moonwater.seq-trim ---
        if "seq-trim" in selected:
            bin_trim = native_dir / "moonwater-seq-trim"
            trim_note = (
                "150 bp Phred+33 FASTQ with full/partial 3' AGATCGGAAG adapter + low-Q 3' tails; "
                "exact adapter cut (minOverlap=5) + global argmax Mott Q20 + minLength=30."
            )
            native_results.append(
                bench_native(
                    "seq-trim FASTQ (3' adapter + Mott Q20)",
                    "moonwater.seq-trim",
                    [
                        str(bin_trim),
                        "--phred-offset",
                        "33",
                        "--adapter-3-prime",
                        "AGATCGGAAG",
                        "--adapter-min-overlap",
                        "5",
                        "--quality-trim-mode",
                        "mott",
                        "--quality-threshold",
                        "20",
                        "--min-length",
                        "30",
                        str(trim_fastq_path),
                    ],
                    trim_fastq_meta,
                    bin_trim,
                    warmup,
                    reps,
                    note=trim_note,
                )
            )
            if not args.skip_wasm:
                wasm_trim = wasm_dir / "moonwater_seq_trim_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "seq-trim FASTQ (3' adapter + Mott Q20)",
                        "moonwater.seq-trim",
                        wasm_trim,
                        wasm_trim_fastq_path,
                        wasm_trim_fastq_meta,
                        {
                            "adapter3Prime": "AGATCGGAAG",
                            "adapterMinOverlap": 5,
                            "minLength": 30,
                            "phredOffset": 33,
                            "qualityThreshold": 20,
                            "qualityTrimMode": "mott",
                            "trim5PrimeQuality": False,
                            "trimLeft": 0,
                            "trimRight": 0,
                        },
                        wasm_warmup,
                        reps,
                        note=trim_note,
                    )
                )

        # --- moonwater.bed-complement ---
        if "bed-complement" in selected:
            bin_bed_comp = native_dir / "moonwater-bed-complement"
            comp_note = (
                f"24-chrom unsorted BED3 ({bed_unsorted_meta['records']:,} intervals, "
                f"{bed_unsorted_meta['bytes'] / 1e6:.2f} MB) x 24-chrom .chrom.sizes; "
                "chromOrder=genome, chromMismatchPolicy=reject."
            )
            native_results.append(
                bench_native(
                    "bed-complement unsorted BED3 (genome order)",
                    "moonwater.bed-complement",
                    [
                        str(bin_bed_comp),
                        "-i",
                        str(bed_unsorted_path),
                        "-g",
                        str(chrom_sizes_path),
                        "--chrom-order",
                        "genome",
                        "--chrom-mismatch",
                        "reject",
                    ],
                    bed_complement_meta,
                    bin_bed_comp,
                    warmup,
                    reps,
                    note=comp_note,
                )
            )
            if not args.skip_wasm:
                wasm_bed_comp = wasm_dir / "moonwater_bed_complement_wasm.wasm"
                wasm_comp_note = (
                    f"24-chrom unsorted BED3 ({wasm_bed_unsorted_meta['records']:,} intervals, "
                    f"{wasm_bed_unsorted_meta['bytes'] / 1e6:.2f} MB) x 24-chrom .chrom.sizes "
                    "(moonwater-abi-v2, chromOrder=genome, chromMismatchPolicy=reject)."
                )
                wasm_results.append(
                    bench_wasm(
                        "bed-complement unsorted BED3 (genome order)",
                        "moonwater.bed-complement",
                        wasm_bed_comp,
                        None,
                        wasm_bed_complement_meta,
                        {"chromMismatchPolicy": "reject", "chromOrder": "genome"},
                        wasm_warmup,
                        reps,
                        note=wasm_comp_note,
                        input_ports={
                            "genome": chrom_sizes_path,
                            "intervals": wasm_bed_unsorted_path,
                        },
                    )
                )

        # --- moonwater.bed-slop ---
        if "bed-slop" in selected:
            bin_bed_slop = native_dir / "moonwater-bed-slop"
            slop_note = (
                f"24-chrom unsorted BED6 (+/- strands, {bed6_meta['records']:,} intervals, "
                f"{bed6_meta['bytes'] / 1e6:.2f} MB) x 24-chrom .chrom.sizes; "
                "left=100, right=250, strandAware=true, chromMismatchPolicy=reject."
            )
            native_results.append(
                bench_native(
                    "bed-slop BED6 strand-aware (l=100, r=250)",
                    "moonwater.bed-slop",
                    [
                        str(bin_bed_slop),
                        "-i",
                        str(bed6_path),
                        "-g",
                        str(chrom_sizes_path),
                        "-l",
                        "100",
                        "-r",
                        "250",
                        "-s",
                        "--chrom-mismatch",
                        "reject",
                    ],
                    bed_slop_meta,
                    bin_bed_slop,
                    warmup,
                    reps,
                    note=slop_note,
                )
            )
            if not args.skip_wasm:
                wasm_bed_slop = wasm_dir / "moonwater_bed_slop_wasm.wasm"
                wasm_slop_note = (
                    f"24-chrom unsorted BED6 (+/- strands, {wasm_bed6_meta['records']:,} intervals, "
                    f"{wasm_bed6_meta['bytes'] / 1e6:.2f} MB) x 24-chrom .chrom.sizes "
                    "(moonwater-abi-v2, left=100, right=250, strandAware=true)."
                )
                wasm_results.append(
                    bench_wasm(
                        "bed-slop BED6 strand-aware (l=100, r=250)",
                        "moonwater.bed-slop",
                        wasm_bed_slop,
                        None,
                        wasm_bed_slop_meta,
                        {
                            "chromMismatchPolicy": "reject",
                            "left": 100,
                            "right": 250,
                            "strandAware": True,
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_slop_note,
                        input_ports={
                            "genome": chrom_sizes_path,
                            "intervals": wasm_bed6_path,
                        },
                    )
                )

        # --- moonwater.vcf-normalize ---
        if "vcf-normalize" in selected:
            bin_vcf_norm = native_dir / "moonwater-vcf-normalize"
            norm_note = (
                f"4-contig repeat-rich FASTA ({vcf_norm_ref_meta['bytes'] / 1e6:.2f} MB) x "
                f"VCF 4.2 ({vcf_norm_vcf_meta['records']:,} records, {vcf_norm_vcf_meta['bytes'] / 1e6:.2f} MB); "
                "Tan et al. Algorithm 1 with refMismatchPolicy=reject, chromMismatchPolicy=reject."
            )
            native_results.append(
                bench_native(
                    "vcf-normalize VCF 4.2 x FASTA (Tan et al. left-align)",
                    "moonwater.vcf-normalize",
                    [
                        str(bin_vcf_norm),
                        "-v",
                        str(vcf_norm_vcf_path),
                        "-f",
                        str(vcf_norm_ref_path),
                        "--ref-mismatch",
                        "reject",
                        "--chrom-mismatch",
                        "reject",
                    ],
                    vcf_norm_meta,
                    bin_vcf_norm,
                    warmup,
                    reps,
                    note=norm_note,
                )
            )
            if not args.skip_wasm:
                wasm_vcf_norm = wasm_dir / "moonwater_vcf_normalize_wasm.wasm"
                wasm_norm_note = (
                    f"4-contig repeat-rich FASTA ({wasm_vcf_norm_ref_meta['bytes'] / 1e6:.2f} MB) x "
                    f"VCF 4.2 ({wasm_vcf_norm_vcf_meta['records']:,} records, {wasm_vcf_norm_vcf_meta['bytes'] / 1e6:.2f} MB) "
                    "(moonwater-abi-v2, refMismatchPolicy=reject, chromMismatchPolicy=reject)."
                )
                wasm_results.append(
                    bench_wasm(
                        "vcf-normalize VCF 4.2 x FASTA (Tan et al. left-align)",
                        "moonwater.vcf-normalize",
                        wasm_vcf_norm,
                        None,
                        wasm_vcf_norm_meta,
                        {
                            "chromMismatchPolicy": "reject",
                            "refMismatchPolicy": "reject",
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_norm_note,
                        input_ports={
                            "reference": wasm_vcf_norm_ref_path,
                            "variants": wasm_vcf_norm_vcf_path,
                        },
                    )
                )

        # --- moonwater.vcf-concordance ---
        if "vcf-concordance" in selected:
            bin_vcf_conc = native_dir / "moonwater-vcf-concordance"
            conc_note = (
                f"24-chrom truth ({vcf_conc_truth_meta['records']:,} records) x "
                f"query ({vcf_conc_query_meta['records']:,} records) VCF 4.2; "
                "matchMode=exact_allele, compareGenotypes=true, chromMismatchPolicy=reject."
            )
            native_results.append(
                bench_native(
                    "vcf-concordance exact_allele + GT (24-chrom VCF 4.2)",
                    "moonwater.vcf-concordance",
                    [
                        str(bin_vcf_conc),
                        "-t",
                        str(vcf_conc_truth_path),
                        "-q",
                        str(vcf_conc_query_path),
                        "--match-mode",
                        "exact_allele",
                        "--chrom-mismatch",
                        "reject",
                    ],
                    vcf_conc_meta,
                    bin_vcf_conc,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note=conc_note,
                )
            )
            if not args.skip_wasm:
                wasm_vcf_conc = wasm_dir / "moonwater_vcf_concordance_wasm.wasm"
                wasm_conc_note = (
                    f"24-chrom truth ({wasm_vcf_conc_truth_meta['records']:,} records) x "
                    f"query ({wasm_vcf_conc_query_meta['records']:,} records) VCF 4.2 "
                    "(moonwater-abi-v2, matchMode=exact_allele, compareGenotypes=true)."
                )
                wasm_results.append(
                    bench_wasm(
                        "vcf-concordance exact_allele + GT (24-chrom VCF 4.2)",
                        "moonwater.vcf-concordance",
                        wasm_vcf_conc,
                        None,
                        wasm_vcf_conc_meta,
                        {
                            "chromMismatchPolicy": "reject",
                            "compareGenotypes": True,
                            "matchMode": "exact_allele",
                            "passOnly": False,
                            "phaseSensitive": False,
                            "sampleIndex": 0,
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_conc_note,
                        input_ports={
                            "query": wasm_vcf_conc_query_path,
                            "truth": wasm_vcf_conc_truth_path,
                        },
                    )
                )

        # --- moonwater.gff-stats ---
        if "gff-stats" in selected:
            bin_gff_stats = native_dir / "moonwater-gff-stats"
            gff_stats_note = (
                f"24-chrom GFF3 ({gff_meta['records']:,} gene/mRNA/exon/CDS features, "
                f"{gff_meta['bytes'] / 1e6:.2f} MB); format=gff3."
            )
            native_results.append(
                bench_native(
                    "gff-stats GFF3 (24-chrom annotations)",
                    "moonwater.gff-stats",
                    [
                        str(bin_gff_stats),
                        "--format",
                        "gff3",
                        str(gff_path),
                    ],
                    gff_meta,
                    bin_gff_stats,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note=gff_stats_note,
                )
            )
            if not args.skip_wasm:
                wasm_gff_stats = wasm_dir / "moonwater_gff_stats_wasm.wasm"
                wasm_gff_stats_note = (
                    f"24-chrom GFF3 ({wasm_gff_meta['records']:,} gene/mRNA/exon/CDS features, "
                    f"{wasm_gff_meta['bytes'] / 1e6:.2f} MB) (moonwater-abi-v1, format=gff3)."
                )
                wasm_results.append(
                    bench_wasm(
                        "gff-stats GFF3 (24-chrom annotations)",
                        "moonwater.gff-stats",
                        wasm_gff_stats,
                        wasm_gff_path,
                        wasm_gff_meta,
                        {"format": "gff3"},
                        wasm_warmup,
                        reps,
                        note=wasm_gff_stats_note,
                    )
                )

        # --- moonwater.gff-to-bed ---
        if "gff-to-bed" in selected:
            bin_gff_to_bed = native_dir / "moonwater-gff-to-bed"
            gff_to_bed_note = (
                f"24-chrom GFF3 ({gff_meta['records']:,} features, {gff_meta['bytes'] / 1e6:.2f} MB) -> "
                "BED6 exons (~50% retained, nameAttribute=ID)."
            )
            native_results.append(
                bench_native(
                    "gff-to-bed GFF3 exons -> BED6",
                    "moonwater.gff-to-bed",
                    [
                        str(bin_gff_to_bed),
                        "--format",
                        "gff3",
                        "--feature-type",
                        "exon",
                        "--bed-columns",
                        "6",
                        "--name-attribute",
                        "ID",
                        str(gff_path),
                    ],
                    gff_meta,
                    bin_gff_to_bed,
                    warmup,
                    reps,
                    note=gff_to_bed_note,
                )
            )
            if not args.skip_wasm:
                wasm_gff_to_bed = wasm_dir / "moonwater_gff_to_bed_wasm.wasm"
                wasm_gff_to_bed_note = (
                    f"24-chrom GFF3 ({wasm_gff_meta['records']:,} features, "
                    f"{wasm_gff_meta['bytes'] / 1e6:.2f} MB) -> BED6 exons "
                    "(moonwater-abi-v1, featureType=exon, bedColumns=6, nameAttribute=ID)."
                )
                wasm_results.append(
                    bench_wasm(
                        "gff-to-bed GFF3 exons -> BED6",
                        "moonwater.gff-to-bed",
                        wasm_gff_to_bed,
                        wasm_gff_path,
                        wasm_gff_meta,
                        {
                            "bedColumns": 6,
                            "featureType": "exon",
                            "format": "gff3",
                            "nameAttribute": "ID",
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_gff_to_bed_note,
                    )
                )

        # --- moonwater.bgzf-compress ---
        if "bgzf-compress" in selected:
            bin_bgzf = native_dir / "moonwater-bgzf-compress"
            # Verify round-trip correctness before timing both BGZF and gzip modes.
            verify_bgzf_src = wasm_fastq_path if not args.skip_wasm else detect_small_path
            verify_gzip_src = wasm_fasta_path if not args.skip_wasm else detect_small_path
            bgzf_check = subprocess.check_output(
                [str(bin_bgzf), "--format", "bgzf", "--compression-level", "6", str(verify_bgzf_src)],
                cwd=REPO_ROOT,
            )
            if gzip.decompress(bgzf_check) != verify_bgzf_src.read_bytes():
                raise RuntimeError("moonwater-bgzf-compress BGZF round-trip verification failed")
            gzip_check = subprocess.check_output(
                [str(bin_bgzf), "--format", "gzip", "--compression-level", "6", str(verify_gzip_src)],
                cwd=REPO_ROOT,
            )
            if gzip.decompress(gzip_check) != verify_gzip_src.read_bytes():
                raise RuntimeError("moonwater-bgzf-compress gzip round-trip verification failed")

            native_results.append(
                bench_native(
                    "bgzf-compress FASTQ -> BGZF (level 6)",
                    "moonwater.bgzf-compress",
                    [
                        str(bin_bgzf),
                        "--format",
                        "bgzf",
                        "--compression-level",
                        "6",
                        str(fastq_path),
                    ],
                    fastq_meta,
                    bin_bgzf,
                    warmup,
                    reps,
                    note="SAMv1 BGZF (65,280 B blocks + 28 B EOF marker, level 6); throughput reported on uncompressed input bytes.",
                )
            )
            native_results.append(
                bench_native(
                    "bgzf-compress FASTA -> gzip (level 6)",
                    "moonwater.bgzf-compress",
                    [
                        str(bin_bgzf),
                        "--format",
                        "gzip",
                        "--compression-level",
                        "6",
                        str(fasta_path),
                    ],
                    fasta_meta,
                    bin_bgzf,
                    warmup,
                    reps,
                    note="Single-member deterministic RFC 1952 gzip (MTIME=0, OS=255, level 6); throughput reported on uncompressed input bytes.",
                )
            )
            if not args.skip_wasm:
                wasm_bgzf = wasm_dir / "moonwater_bgzf_compress_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "bgzf-compress FASTQ -> BGZF (level 6)",
                        "moonwater.bgzf-compress",
                        wasm_bgzf,
                        wasm_fastq_path,
                        wasm_fastq_meta,
                        {"compressionLevel": 6, "format": "bgzf"},
                        wasm_warmup,
                        reps,
                        note="SAMv1 BGZF (65,280 B blocks + 28 B EOF marker, level 6, moonwater-abi-v1); throughput reported on uncompressed input bytes.",
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "bgzf-compress FASTA -> gzip (level 6)",
                        "moonwater.bgzf-compress",
                        wasm_bgzf,
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {"compressionLevel": 6, "format": "gzip"},
                        wasm_warmup,
                        reps,
                        note="Single-member deterministic RFC 1952 gzip (level 6, moonwater-abi-v1); throughput reported on uncompressed input bytes.",
                    )
                )

        # --- moonwater.bam-stats ---
        if "bam-stats" in selected:
            bin_bam_stats = native_dir / "moonwater-bam-stats"
            # Verify valid canonical JSON and exact record count before timing.
            bam_check_raw = subprocess.check_output(
                [str(bin_bam_stats), str(bam_path)],
                cwd=REPO_ROOT,
            )
            bam_check_obj = json.loads(bam_check_raw.decode("utf-8"))
            checked_total = bam_check_obj["qcPass"]["total"] + bam_check_obj["qcFail"]["total"]
            if (
                not bam_check_obj["header"]["bgzfEofPresent"]
                or bam_check_obj["header"]["referenceCount"] != 4
                or checked_total != bam_meta["records"]
            ):
                raise RuntimeError(
                    f"moonwater-bam-stats verification mismatch: total={checked_total} expected={bam_meta['records']}"
                )

            bam_stats_note = (
                f"BGZF SAMv1 BAM ({bam_meta['records']:,} alignments across chr1..chr4, "
                f"{bam_meta['bytes'] / 1e6:.2f} MB compressed / {bam_meta['decompressedBytes'] / 1e6:.2f} MB decompressed); "
                "throughput reported on compressed input bytes."
            )
            native_results.append(
                bench_native(
                    "bam-stats BGZF BAM (4-chrom alignments)",
                    "moonwater.bam-stats",
                    [str(bin_bam_stats), str(bam_path)],
                    bam_meta,
                    bin_bam_stats,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note=bam_stats_note,
                )
            )
            if not args.skip_wasm:
                wasm_bam_stats = wasm_dir / "moonwater_bam_stats_wasm.wasm"
                wasm_bam_stats_note = (
                    f"BGZF SAMv1 BAM ({wasm_bam_meta['records']:,} alignments across chr1..chr4, "
                    f"{wasm_bam_meta['bytes'] / 1e6:.2f} MB compressed / {wasm_bam_meta['decompressedBytes'] / 1e6:.2f} MB decompressed, "
                    "moonwater-abi-v1); throughput reported on compressed input bytes."
                )
                wasm_results.append(
                    bench_wasm(
                        "bam-stats BGZF BAM (4-chrom alignments)",
                        "moonwater.bam-stats",
                        wasm_bam_stats,
                        wasm_bam_path,
                        wasm_bam_meta,
                        {"requireBgzfEof": False},
                        wasm_warmup,
                        reps,
                        note=wasm_bam_stats_note,
                    )
                )

        # --- moonwater.bed-map ---
        if "bed-map" in selected:
            bin_bed_map = native_dir / "moonwater-bed-map"
            mean_check = subprocess.check_output(
                [
                    str(bin_bed_map),
                    "-a",
                    str(bed_map_targets_path),
                    "-b",
                    str(bed_map_values_path),
                    "-o",
                    "mean",
                    "-c",
                    "4",
                ],
                cwd=REPO_ROOT,
            )
            mean_lines = mean_check.count(b"\n")
            if mean_lines != bed_map_targets_meta["records"]:
                raise RuntimeError(
                    f"moonwater-bed-map mean verification mismatch: lines={mean_lines} expected={bed_map_targets_meta['records']}"
                )
            thresh_check = subprocess.check_output(
                [
                    str(bin_bed_map),
                    "-a",
                    str(bed_map_targets_path),
                    "-b",
                    str(bed_map_values_path),
                    "-o",
                    "threshold_call",
                    "-c",
                    "4",
                    "--call-threshold",
                    "0.5",
                    "--drop-empty",
                ],
                cwd=REPO_ROOT,
            )
            thresh_lines = thresh_check.splitlines()
            if not (0 < len(thresh_lines) < bed_map_targets_meta["records"]):
                raise RuntimeError(
                    f"moonwater-bed-map threshold_call verification mismatch: lines={len(thresh_lines)}"
                )
            if thresh_lines[0].rsplit(b"\t", 1)[-1] not in (b"0", b"1"):
                raise RuntimeError("moonwater-bed-map threshold_call did not emit binary 0/1")

            bed_map_note = (
                f"Unsorted BED6 targets ({bed_map_targets_meta['records']:,}) x BED4 values "
                f"({bed_map_values_meta['records']:,}); exact base-10 decimal arithmetic."
            )
            native_results.append(
                bench_native(
                    "bed-map BED6 probes x values (mean)",
                    "moonwater.bed-map",
                    [
                        str(bin_bed_map),
                        "-a",
                        str(bed_map_targets_path),
                        "-b",
                        str(bed_map_values_path),
                        "-o",
                        "mean",
                        "-c",
                        "4",
                    ],
                    bed_map_meta,
                    bin_bed_map,
                    warmup,
                    reps,
                    note=bed_map_note,
                )
            )
            native_results.append(
                bench_native(
                    "bed-map BED6 probes x values (threshold_call, dropEmpty)",
                    "moonwater.bed-map",
                    [
                        str(bin_bed_map),
                        "-a",
                        str(bed_map_targets_path),
                        "-b",
                        str(bed_map_values_path),
                        "-o",
                        "threshold_call",
                        "-c",
                        "4",
                        "--call-threshold",
                        "0.5",
                        "--drop-empty",
                    ],
                    bed_map_meta,
                    bin_bed_map,
                    warmup,
                    reps,
                    note=bed_map_note,
                )
            )
            if not args.skip_wasm:
                wasm_bed_map = wasm_dir / "moonwater_bed_map_wasm.wasm"
                wasm_bed_map_note = (
                    f"Unsorted BED6 targets ({wasm_bed_map_targets_meta['records']:,}) x BED4 values "
                    f"({wasm_bed_map_values_meta['records']:,}, moonwater-abi-v2); exact base-10 arithmetic."
                )
                wasm_results.append(
                    bench_wasm(
                        "bed-map BED6 probes x values (mean)",
                        "moonwater.bed-map",
                        wasm_bed_map,
                        None,
                        wasm_bed_map_meta,
                        {
                            "callThreshold": "0.5",
                            "chromMismatchPolicy": "reject",
                            "dropEmpty": False,
                            "emptyValue": ".",
                            "operation": "mean",
                            "valueColumn": 4,
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_bed_map_note,
                        input_ports={
                            "targets": wasm_bed_map_targets_path,
                            "values": wasm_bed_map_values_path,
                        },
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "bed-map BED6 probes x values (threshold_call, dropEmpty)",
                        "moonwater.bed-map",
                        wasm_bed_map,
                        None,
                        wasm_bed_map_meta,
                        {
                            "callThreshold": "0.5",
                            "chromMismatchPolicy": "reject",
                            "dropEmpty": True,
                            "emptyValue": ".",
                            "operation": "threshold_call",
                            "valueColumn": 4,
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_bed_map_note,
                        input_ports={
                            "targets": wasm_bed_map_targets_path,
                            "values": wasm_bed_map_values_path,
                        },
                    )
                )

        # --- moonwater.bed-sample ---
        if "bed-sample" in selected:
            bin_bed_sample = native_dir / "moonwater-bed-sample"
            sample_k = 10_000
            sample_seed = 20261210
            sample_check = subprocess.check_output(
                [
                    str(bin_bed_sample),
                    "--sample-size",
                    str(sample_k),
                    "--seed",
                    str(sample_seed),
                    "--order",
                    "input",
                    str(bed_sample_path),
                ],
                cwd=REPO_ROOT,
            )
            sample_lines = sample_check.splitlines()
            expected_sample_k = min(sample_k, bed_sample_meta["records"])
            if len(sample_lines) != expected_sample_k or sample_lines[0].count(b"\t") != 4:
                raise RuntimeError(
                    f"moonwater-bed-sample verification mismatch: lines={len(sample_lines)} expected={expected_sample_k}"
                )

            bed_sample_note = (
                f"Single-pass Algorithm R + SplitMix64 (sampleSize={sample_k}, seed={sample_seed}, order=input) "
                f"over {bed_sample_meta['records']:,} BED5 probe rows."
            )
            native_results.append(
                bench_native(
                    "bed-sample BED5 probes (k=10000, input order)",
                    "moonwater.bed-sample",
                    [
                        str(bin_bed_sample),
                        "--sample-size",
                        str(sample_k),
                        "--seed",
                        str(sample_seed),
                        "--order",
                        "input",
                        str(bed_sample_path),
                    ],
                    bed_sample_meta,
                    bin_bed_sample,
                    warmup,
                    reps,
                    note=bed_sample_note,
                )
            )
            if not args.skip_wasm:
                wasm_bed_sample = wasm_dir / "moonwater_bed_sample_wasm.wasm"
                wasm_bed_sample_note = (
                    f"Single-pass Algorithm R + SplitMix64 (sampleSize={sample_k}, seed={sample_seed}, order=input, "
                    f"moonwater-abi-v1) over {wasm_bed_sample_meta['records']:,} BED5 probe rows."
                )
                wasm_results.append(
                    bench_wasm(
                        "bed-sample BED5 probes (k=10000, input order)",
                        "moonwater.bed-sample",
                        wasm_bed_sample,
                        wasm_bed_sample_path,
                        wasm_bed_sample_meta,
                        {
                            "order": "input",
                            "sampleSize": sample_k,
                            "seed": sample_seed,
                            "whenFewer": "keep_all",
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_bed_sample_note,
                    )
                )

        # --- moonwater.bam-mod-pileup ---
        if "bam-mod-pileup" in selected:
            bin_mod_pileup = native_dir / "moonwater-bam-mod-pileup"
            mod_check = subprocess.check_output(
                [
                    str(bin_mod_pileup),
                    "--base",
                    "C",
                    "--mod-codes",
                    "m,h",
                    str(mod_bam_path),
                ],
                cwd=REPO_ROOT,
            )
            mod_lines = mod_check.splitlines()
            if not mod_lines or mod_lines[0].count(b"\t") != 7:
                raise RuntimeError(
                    f"moonwater-bam-mod-pileup verification mismatch: lines={len(mod_lines)}"
                )

            mod_pileup_note = (
                f"BGZF SAMv1 BAM ({mod_bam_meta['records']:,} alignments with MM:Z:C+m.;C+h.; + ML:B:C, "
                f"{mod_bam_meta['bytes'] / 1e6:.2f} MB compressed / {mod_bam_meta['decompressedBytes'] / 1e6:.2f} MB decompressed, "
                f"emitted {len(mod_lines):,} CpG sites); throughput reported on compressed input bytes."
            )
            native_results.append(
                bench_native(
                    "bam-mod-pileup BGZF BAM (5mC+5hmC MM/ML)",
                    "moonwater.bam-mod-pileup",
                    [
                        str(bin_mod_pileup),
                        "--base",
                        "C",
                        "--mod-codes",
                        "m,h",
                        str(mod_bam_path),
                    ],
                    mod_bam_meta,
                    bin_mod_pileup,
                    warmup,
                    reps,
                    note=mod_pileup_note,
                )
            )
            if not args.skip_wasm:
                wasm_mod_pileup = wasm_dir / "moonwater_bam_mod_pileup_wasm.wasm"
                wasm_mod_pileup_note = (
                    f"BGZF SAMv1 BAM ({wasm_mod_bam_meta['records']:,} alignments with MM:Z:C+m.;C+h.; + ML:B:C, "
                    f"{wasm_mod_bam_meta['bytes'] / 1e6:.2f} MB compressed / {wasm_mod_bam_meta['decompressedBytes'] / 1e6:.2f} MB decompressed, "
                    "moonwater-abi-v1); throughput reported on compressed input bytes."
                )
                wasm_results.append(
                    bench_wasm(
                        "bam-mod-pileup BGZF BAM (5mC+5hmC MM/ML)",
                        "moonwater.bam-mod-pileup",
                        wasm_mod_pileup,
                        wasm_mod_bam_path,
                        wasm_mod_bam_meta,
                        {
                            "base": "C",
                            "maxUnmodProbByte": 127,
                            "minMapq": 0,
                            "minModProbByte": 128,
                            "minValidCov": 1,
                            "modCodes": ["m", "h"],
                            "primaryOnly": True,
                            "requireBgzfEof": False,
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_mod_pileup_note,
                    )
                )

        # --- moonwater.bam-depth ---
        if "bam-depth" in selected:
            bin_bam_depth = native_dir / "moonwater-bam-depth"
            depth_check_raw = subprocess.check_output(
                [
                    str(bin_bam_depth),
                    "-a",
                    str(bam_path),
                    "-t",
                    str(bam_depth_targets_path),
                ],
                cwd=REPO_ROOT,
            )
            depth_check_obj = json.loads(depth_check_raw.decode("utf-8"))
            if (
                not depth_check_obj["bgzfEofPresent"]
                or depth_check_obj["targetCount"] != bam_depth_targets_meta["records"]
                or depth_check_obj["totalBaseDepth"] <= 0
            ):
                raise RuntimeError(
                    f"moonwater-bam-depth verification mismatch: targetCount={depth_check_obj['targetCount']} "
                    f"totalBaseDepth={depth_check_obj['totalBaseDepth']}"
                )

            bam_depth_note = (
                f"BGZF SAMv1 BAM ({bam_meta['records']:,} alignments) x {bam_depth_targets_meta['records']:,} BED4 panel targets "
                f"({bam_depth_targets_meta['bases']:,} target bp, thresholds 1/10/20/30x); throughput reported on combined input bytes."
            )
            native_results.append(
                bench_native(
                    "bam-depth BGZF BAM x BED4 panel (1x/10x/20x/30x)",
                    "moonwater.bam-depth",
                    [
                        str(bin_bam_depth),
                        "-a",
                        str(bam_path),
                        "-t",
                        str(bam_depth_targets_path),
                    ],
                    bam_depth_meta,
                    bin_bam_depth,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note=bam_depth_note,
                )
            )
            if not args.skip_wasm:
                wasm_bam_depth = wasm_dir / "moonwater_bam_depth_wasm.wasm"
                wasm_bam_depth_note = (
                    f"BGZF SAMv1 BAM ({wasm_bam_meta['records']:,} alignments) x {wasm_bam_depth_targets_meta['records']:,} BED4 panel targets "
                    f"({wasm_bam_depth_targets_meta['bases']:,} target bp, moonwater-abi-v2); throughput reported on combined input bytes."
                )
                wasm_results.append(
                    bench_wasm(
                        "bam-depth BGZF BAM x BED4 panel (1x/10x/20x/30x)",
                        "moonwater.bam-depth",
                        wasm_bam_depth,
                        None,
                        wasm_bam_depth_meta,
                        {
                            "chromMismatchPolicy": "reject",
                            "countDeletions": False,
                            "depthThresholds": [1, 10, 20, 30],
                            "minMapq": 0,
                            "primaryOnly": True,
                            "requireBgzfEof": False,
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_bam_depth_note,
                        input_ports={
                            "alignments": wasm_bam_path,
                            "targets": wasm_bam_depth_targets_path,
                        },
                    )
                )

        # --- moonwater.bed-windows ---
        if "bed-windows" in selected:
            bin_bed_windows = native_dir / "moonwater-bed-windows"
            win_size = 10_000
            win_check = subprocess.check_output(
                [
                    str(bin_bed_windows),
                    "--window-size",
                    str(win_size),
                    "--emit-name",
                    str(chrom_sizes_path),
                ],
                cwd=REPO_ROOT,
            )
            win_lines = win_check.splitlines()
            expected_win_count = bed_windows_meta["bases"] // win_size
            if len(win_lines) != expected_win_count or win_lines[0].count(b"\t") != 3:
                raise RuntimeError(
                    f"moonwater-bed-windows verification mismatch: lines={len(win_lines)} expected={expected_win_count}"
                )

            bed_windows_note = (
                f"24-chrom .chrom.sizes ({bed_windows_meta['bases']:,} bp genome, windowSize={win_size}, "
                f"emitName=true); emitted {len(win_lines):,} BED4 windows ({len(win_check) / 1e6:.2f} MB output)."
            )
            native_results.append(
                bench_native(
                    "bed-windows 24-chrom genome (10kb BED4)",
                    "moonwater.bed-windows",
                    [
                        str(bin_bed_windows),
                        "--window-size",
                        str(win_size),
                        "--emit-name",
                        str(chrom_sizes_path),
                    ],
                    bed_windows_meta,
                    bin_bed_windows,
                    warmup,
                    reps,
                    note=bed_windows_note,
                )
            )
            if not args.skip_wasm:
                wasm_bed_windows = wasm_dir / "moonwater_bed_windows_wasm.wasm"
                wasm_win_count = wasm_bed_windows_meta["bases"] // win_size
                wasm_bed_windows_note = (
                    f"24-chrom .chrom.sizes ({wasm_bed_windows_meta['bases']:,} bp genome, windowSize={win_size}, "
                    f"emitName=true, moonwater-abi-v1); emits {wasm_win_count:,} BED4 windows."
                )
                wasm_results.append(
                    bench_wasm(
                        "bed-windows 24-chrom genome (10kb BED4)",
                        "moonwater.bed-windows",
                        wasm_bed_windows,
                        wasm_chrom_sizes_path,
                        wasm_bed_windows_meta,
                        {
                            "emitName": True,
                            "minWindowSize": 1,
                            "stepSize": win_size,
                            "windowSize": win_size,
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_bed_windows_note,
                    )
                )

        # --- moonwater.bed-nuc ---
        if "bed-nuc" in selected:
            bin_bed_nuc = native_dir / "moonwater-bed-nuc"
            nuc_check = subprocess.check_output(
                [
                    str(bin_bed_nuc),
                    "--intervals",
                    str(bed_nuc_bed_path),
                    "--reference",
                    str(bed_nuc_ref_path),
                    "--gc-denominator",
                    "total",
                ],
                cwd=REPO_ROOT,
            )
            nuc_lines = nuc_check.splitlines()
            if len(nuc_lines) != bed_nuc_bed_meta["records"] or nuc_lines[0].count(b"\t") != 15:
                raise RuntimeError(
                    f"moonwater-bed-nuc verification mismatch: lines={len(nuc_lines)} expected={bed_nuc_bed_meta['records']}"
                )

            bed_nuc_note = (
                f"Unsorted BED6 ({bed_nuc_bed_meta['records']:,} intervals, {bed_nuc_bed_meta['bases']:,} bp span) "
                f"x 4-contig mixed-case FASTA ({bed_nuc_ref_meta['bytes'] / 1e6:.2f} MB, gcDenominator=total); "
                "exact u128 round-half-to-even arithmetic."
            )
            native_results.append(
                bench_native(
                    "bed-nuc BED6 x FASTA (gcDenominator=total)",
                    "moonwater.bed-nuc",
                    [
                        str(bin_bed_nuc),
                        "--intervals",
                        str(bed_nuc_bed_path),
                        "--reference",
                        str(bed_nuc_ref_path),
                        "--gc-denominator",
                        "total",
                    ],
                    bed_nuc_meta,
                    bin_bed_nuc,
                    warmup,
                    reps,
                    note=bed_nuc_note,
                )
            )
            if not args.skip_wasm:
                wasm_bed_nuc = wasm_dir / "moonwater_bed_nuc_wasm.wasm"
                wasm_bed_nuc_note = (
                    f"Unsorted BED6 ({wasm_bed_nuc_bed_meta['records']:,} intervals, {wasm_bed_nuc_bed_meta['bases']:,} bp span) "
                    f"x 4-contig mixed-case FASTA ({wasm_bed_nuc_ref_meta['bytes'] / 1e6:.2f} MB, moonwater-abi-v2, gcDenominator=total)."
                )
                wasm_results.append(
                    bench_wasm(
                        "bed-nuc BED6 x FASTA (gcDenominator=total)",
                        "moonwater.bed-nuc",
                        wasm_bed_nuc,
                        None,
                        wasm_bed_nuc_meta,
                        {
                            "chromMismatchPolicy": "reject",
                            "gcDenominator": "total",
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_bed_nuc_note,
                        input_ports={
                            "intervals": wasm_bed_nuc_bed_path,
                            "reference": wasm_bed_nuc_ref_path,
                        },
                    )
                )

        # --- moonwater.bam-allele-counts ---
        if "bam-allele-counts" in selected:
            bin_bam_allele = native_dir / "moonwater-bam-allele-counts"
            allele_check_raw = subprocess.check_output(
                [
                    str(bin_bam_allele),
                    "-a",
                    str(bam_path),
                    "-s",
                    str(bam_allele_sites_path),
                ],
                cwd=REPO_ROOT,
            )
            allele_check_obj = json.loads(allele_check_raw.decode("utf-8"))
            if (
                not allele_check_obj["bgzfEofPresent"]
                or allele_check_obj["siteCount"] != bam_allele_sites_meta["records"]
                or allele_check_obj["coveredSiteCount"] <= 0
                or allele_check_obj["totalEvaluatedDepth"] <= 0
            ):
                raise RuntimeError(
                    f"moonwater-bam-allele-counts verification mismatch: siteCount={allele_check_obj['siteCount']} "
                    f"covered={allele_check_obj['coveredSiteCount']} depth={allele_check_obj['totalEvaluatedDepth']}"
                )

            bam_allele_note = (
                f"BGZF SAMv1 BAM ({bam_meta['records']:,} alignments) x {bam_allele_sites_meta['records']:,} VCF 4.2 biallelic SNP sites "
                f"({allele_check_obj['coveredSiteCount']:,} covered, totalEvaluatedDepth={allele_check_obj['totalEvaluatedDepth']:,}); "
                "throughput reported on combined input bytes."
            )
            native_results.append(
                bench_native(
                    "bam-allele-counts BGZF BAM x VCF SNP panel",
                    "moonwater.bam-allele-counts",
                    [
                        str(bin_bam_allele),
                        "-a",
                        str(bam_path),
                        "-s",
                        str(bam_allele_sites_path),
                    ],
                    bam_allele_counts_meta,
                    bin_bam_allele,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note=bam_allele_note,
                )
            )
            if not args.skip_wasm:
                wasm_bam_allele = wasm_dir / "moonwater_bam_allele_counts_wasm.wasm"
                wasm_bam_allele_note = (
                    f"BGZF SAMv1 BAM ({wasm_bam_meta['records']:,} alignments) x {wasm_bam_allele_sites_meta['records']:,} VCF 4.2 SNP sites "
                    "(moonwater-abi-v2); throughput reported on combined input bytes."
                )
                wasm_results.append(
                    bench_wasm(
                        "bam-allele-counts BGZF BAM x VCF SNP panel",
                        "moonwater.bam-allele-counts",
                        wasm_bam_allele,
                        None,
                        wasm_bam_allele_counts_meta,
                        {
                            "chromMismatchPolicy": "reject",
                            "minBaseq": 0,
                            "minMapq": 0,
                            "nonSnpPolicy": "reject",
                            "primaryOnly": True,
                            "requireBgzfEof": False,
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_bam_allele_note,
                        input_ports={
                            "alignments": wasm_bam_path,
                            "sites": wasm_bam_allele_sites_path,
                        },
                    )
                )

        # --- moonwater.chrom-rename ---
        if "chrom-rename" in selected:
            bin_chrom_rename = native_dir / "moonwater-chrom-rename"
            cr_bed_check = subprocess.check_output(
                [
                    str(bin_chrom_rename),
                    "--format",
                    "bed",
                    "--aliases",
                    str(chrom_aliases_path),
                    "--unmapped-policy",
                    "reject",
                    "--input",
                    str(bed_unsorted_path),
                ],
                cwd=REPO_ROOT,
            )
            cr_bed_lines = cr_bed_check.splitlines()
            if (
                len(cr_bed_lines) != bed_unsorted_meta["records"]
                or cr_bed_lines[0].startswith(b"chr")
            ):
                raise RuntimeError(
                    f"moonwater-chrom-rename BED verification mismatch: lines={len(cr_bed_lines)} expected={bed_unsorted_meta['records']}"
                )

            cr_vcf_check = subprocess.check_output(
                [
                    str(bin_chrom_rename),
                    "--format",
                    "vcf",
                    "--aliases",
                    str(chrom_aliases_path),
                    "--unmapped-policy",
                    "reject",
                    "--input",
                    str(vcf_path),
                ],
                cwd=REPO_ROOT,
            )
            cr_vcf_data_lines = [ln for ln in cr_vcf_check.splitlines() if not ln.startswith(b"#")]
            if (
                len(cr_vcf_data_lines) != vcf_meta["records"]
                or cr_vcf_data_lines[0].startswith(b"chr")
            ):
                raise RuntimeError(
                    f"moonwater-chrom-rename VCF verification mismatch: data_lines={len(cr_vcf_data_lines)} expected={vcf_meta['records']}"
                )

            cr_bed_note = (
                f"BED3+ ({bed_unsorted_meta['records']:,} intervals) x 24-chrom UCSC->Ensembl alias map "
                "(unmappedPolicy=reject)."
            )
            cr_vcf_note = (
                f"VCF 4.2 ({vcf_meta['records']:,} records) x 24-chrom UCSC->Ensembl alias map "
                "(unmappedPolicy=reject)."
            )
            native_results.append(
                bench_native(
                    "chrom-rename BED3+ (UCSC->Ensembl, reject)",
                    "moonwater.chrom-rename",
                    [
                        str(bin_chrom_rename),
                        "--format",
                        "bed",
                        "--aliases",
                        str(chrom_aliases_path),
                        "--unmapped-policy",
                        "reject",
                        "--input",
                        str(bed_unsorted_path),
                    ],
                    chrom_rename_bed_meta,
                    bin_chrom_rename,
                    warmup,
                    reps,
                    note=cr_bed_note,
                )
            )
            native_results.append(
                bench_native(
                    "chrom-rename VCF 4.2 (UCSC->Ensembl, reject)",
                    "moonwater.chrom-rename",
                    [
                        str(bin_chrom_rename),
                        "--format",
                        "vcf",
                        "--aliases",
                        str(chrom_aliases_path),
                        "--unmapped-policy",
                        "reject",
                        "--input",
                        str(vcf_path),
                    ],
                    chrom_rename_vcf_meta,
                    bin_chrom_rename,
                    warmup,
                    reps,
                    note=cr_vcf_note,
                )
            )
            if not args.skip_wasm:
                wasm_chrom_rename = wasm_dir / "moonwater_chrom_rename_wasm.wasm"
                wasm_cr_bed_note = (
                    f"BED3+ ({wasm_bed_unsorted_meta['records']:,} intervals) x 24-chrom UCSC->Ensembl alias map "
                    "(moonwater-abi-v2, unmappedPolicy=reject)."
                )
                wasm_cr_vcf_note = (
                    f"VCF 4.2 ({wasm_vcf_meta['records']:,} records) x 24-chrom UCSC->Ensembl alias map "
                    "(moonwater-abi-v2, unmappedPolicy=reject)."
                )
                wasm_results.append(
                    bench_wasm(
                        "chrom-rename BED3+ (UCSC->Ensembl, reject)",
                        "moonwater.chrom-rename",
                        wasm_chrom_rename,
                        None,
                        wasm_chrom_rename_bed_meta,
                        {
                            "format": "bed",
                            "unmappedPolicy": "reject",
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_cr_bed_note,
                        input_ports={
                            "aliases": chrom_aliases_path,
                            "input": wasm_bed_unsorted_path,
                        },
                    )
                )
                wasm_results.append(
                    bench_wasm(
                        "chrom-rename VCF 4.2 (UCSC->Ensembl, reject)",
                        "moonwater.chrom-rename",
                        wasm_chrom_rename,
                        None,
                        wasm_chrom_rename_vcf_meta,
                        {
                            "format": "vcf",
                            "unmappedPolicy": "reject",
                        },
                        wasm_warmup,
                        reps,
                        note=wasm_cr_vcf_note,
                        input_ports={
                            "aliases": chrom_aliases_path,
                            "input": wasm_vcf_path,
                        },
                    )
                )

        # --- moonwater.mlp-infer ---
        if "mlp-infer" in selected:
            bin_mlp_infer = native_dir / "moonwater-mlp-infer"
            mlp_model_path = tmp_dir / "mlp_bench.safetensors"
            mlp_tsv_path = tmp_dir / "mlp_bench.tsv"
            mlp_samples = 1_000 if args.preset == "standard" else 200
            mlp_meta = generate_mlp_workload(
                mlp_model_path, mlp_tsv_path, mlp_samples, args.seed + 50
            )
            mlp_cfg = {
                "format": "tsv",
                "layers": [
                    {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
                    {"type": "layer_norm", "weight": "ln1.weight", "bias": "ln1.bias", "eps": "1e-5"},
                    {"type": "activation", "fn": "gelu"},
                    {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"},
                ],
                "outputActivation": "softmax",
            }
            mlp_cfg_json = json.dumps(mlp_cfg, separators=(",", ":"))
            mlp_check = json.loads(
                subprocess.check_output(
                    [
                        str(bin_mlp_infer),
                        "--model",
                        str(mlp_model_path),
                        "--features",
                        str(mlp_tsv_path),
                        "--config",
                        mlp_cfg_json,
                    ],
                    cwd=REPO_ROOT,
                ).decode("utf-8")
            )
            if mlp_check.get("sampleCount") != mlp_samples:
                raise RuntimeError(
                    f"moonwater-mlp-infer verification mismatch: sampleCount={mlp_check.get('sampleCount')} expected={mlp_samples}"
                )
            mlp_note = (
                f"Synthetic 2-layer F32 MLP (128->64 LayerNorm+GELU->8 softmax) x "
                f"{mlp_samples:,} TSV samples (non-clinical benchmark)."
            )
            native_results.append(
                bench_native(
                    "mlp-infer 2-layer F32 MLP (128->64->8, GELU+LayerNorm, TSV)",
                    "moonwater.mlp-infer",
                    [
                        str(bin_mlp_infer),
                        "--model",
                        str(mlp_model_path),
                        "--features",
                        str(mlp_tsv_path),
                        "--config",
                        mlp_cfg_json,
                    ],
                    mlp_meta,
                    bin_mlp_infer,
                    warmup,
                    reps,
                    note=mlp_note,
                )
            )
            if not args.skip_wasm:
                wasm_mlp_infer = wasm_dir / "moonwater_mlp_infer_wasm.wasm"
                wasm_mlp_model_path = tmp_dir / "wasm_mlp_bench.safetensors"
                wasm_mlp_tsv_path = tmp_dir / "wasm_mlp_bench.tsv"
                wasm_mlp_samples = 250 if args.preset == "standard" else 50
                wasm_mlp_meta = generate_mlp_workload(
                    wasm_mlp_model_path, wasm_mlp_tsv_path, wasm_mlp_samples, args.seed + 51
                )
                wasm_mlp_note = (
                    f"Synthetic 2-layer F32 MLP (128->64 LayerNorm+GELU->8 softmax) x "
                    f"{wasm_mlp_samples:,} TSV samples (moonwater-abi-v2, non-clinical benchmark)."
                )
                wasm_results.append(
                    bench_wasm(
                        "mlp-infer 2-layer F32 MLP (128->64->8, GELU+LayerNorm, TSV)",
                        "moonwater.mlp-infer",
                        wasm_mlp_infer,
                        None,
                        wasm_mlp_meta,
                        mlp_cfg,
                        wasm_warmup,
                        reps,
                        note=wasm_mlp_note,
                        input_ports={
                            "features": wasm_mlp_tsv_path,
                            "model": wasm_mlp_model_path,
                        },
                    )
                )

        # --- moonwater.bam-redact (v1.2.0, ADR-0017 Pillar 2) ---
        if "bam-redact" in selected:
            bin_bam_redact = native_dir / "moonwater-bam-redact"
            bam_redact_note = (
                f"Streaming BGZF BAM PHI redaction ({bam_meta['records']:,} alignments, "
                "scrubHeaders+scrubReadNames+scrubSequences, seed=20261214)."
            )
            native_results.append(
                bench_native(
                    "bam-redact BGZF BAM (headers+qname+seq)",
                    "moonwater.bam-redact",
                    [str(bin_bam_redact), "--seed", "20261214", str(bam_path)],
                    bam_meta,
                    bin_bam_redact,
                    warmup,
                    reps,
                    note=bam_redact_note,
                )
            )
            if not args.skip_wasm:
                wasm_bam_redact = wasm_dir / "moonwater_bam_redact_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "bam-redact BGZF BAM (headers+qname+seq)",
                        "moonwater.bam-redact",
                        wasm_bam_redact,
                        wasm_bam_path,
                        wasm_bam_meta,
                        {
                            "auxTagPolicy": "strip_identifying",
                            "compressionLevel": 6,
                            "requireBgzfEof": False,
                            "scrubHeaders": True,
                            "scrubReadNames": True,
                            "scrubSequences": True,
                            "seed": 20261214,
                        },
                        wasm_warmup,
                        reps,
                        note=f"Streaming BGZF BAM PHI redaction ({wasm_bam_meta['records']:,} alignments, moonwater-abi-v1).",
                    )
                )

        # --- moonwater.bam-filter (v1.2.0, ADR-0017 Pillar 2) ---
        if "bam-filter" in selected:
            bin_bam_filter = native_dir / "moonwater-bam-filter"
            bam_filter_note = (
                f"Streaming BGZF BAM record filter ({bam_meta['records']:,} alignments, "
                "minMapq=20, excludeFlags=3844)."
            )
            native_results.append(
                bench_native(
                    "bam-filter BGZF BAM (minMapq=20, primary mapped)",
                    "moonwater.bam-filter",
                    [
                        str(bin_bam_filter),
                        "--min-mapq",
                        "20",
                        "--exclude-flags",
                        "3844",
                        str(bam_path),
                    ],
                    bam_meta,
                    bin_bam_filter,
                    warmup,
                    reps,
                    note=bam_filter_note,
                )
            )
            if not args.skip_wasm:
                wasm_bam_filter = wasm_dir / "moonwater_bam_filter_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        "bam-filter BGZF BAM (minMapq=20, primary mapped)",
                        "moonwater.bam-filter",
                        wasm_bam_filter,
                        wasm_bam_path,
                        wasm_bam_meta,
                        {
                            "chromMismatchPolicy": "reject",
                            "compressionLevel": 6,
                            "excludeFlags": 3844,
                            "includeFlags": 0,
                            "minMapq": 20,
                            "minReadLength": 0,
                            "requireBgzfEof": False,
                        },
                        wasm_warmup,
                        reps,
                        note=f"Streaming BGZF BAM record filter ({wasm_bam_meta['records']:,} alignments, moonwater-abi-v1).",
                    )
                )

        # --- moonwater.mod-pileup-merge (v1.2.0, ADR-0018 Phase 1) ---
        if "mod-pileup-merge" in selected:
            bin_mod_merge = native_dir / "moonwater-mod-pileup-merge"
            n_sites = 50_000 if args.preset == "standard" else (10_000 if args.preset == "quick" else 150_000)
            left_pileup = tmp_dir / "pileup_left.bed"
            right_pileup = tmp_dir / "pileup_right.bed"
            left_lines = []
            right_lines = []
            for idx in range(n_sites):
                chrom = f"chr{(idx % 22) + 1}"
                pos = 1000 + (idx // 22) * 50
                strand = "+" if (idx & 1) == 0 else "-"
                mc = (idx % 7) + 1
                uc = 10 - mc
                left_lines.append(f"{chrom}\t{pos}\t{pos + 1}\t{mc / 10:.6f}\t10\t{mc}\t{uc}\t{strand}\n")
                mc2 = ((idx + 3) % 7) + 1
                uc2 = 10 - mc2
                right_lines.append(f"{chrom}\t{pos}\t{pos + 1}\t{mc2 / 10:.6f}\t10\t{mc2}\t{uc2}\t{strand}\n")
            left_pileup.write_text("".join(left_lines), encoding="utf-8")
            right_pileup.write_text("".join(right_lines), encoding="utf-8")
            mod_merge_meta = {
                "records": n_sites * 2,
                "bases": n_sites * 2,
                "bytes": left_pileup.stat().st_size + right_pileup.stat().st_size,
            }
            native_results.append(
                bench_native(
                    "mod-pileup-merge paired 8-col CpG pileups",
                    "moonwater.mod-pileup-merge",
                    [str(bin_mod_merge), str(left_pileup), str(right_pileup)],
                    mod_merge_meta,
                    bin_mod_merge,
                    warmup,
                    reps,
                    note=f"Exact commutative monoid merge of two {n_sites:,}-site 8-col methylation pileups.",
                )
            )
            if not args.skip_wasm:
                wasm_mod_merge = wasm_dir / "moonwater_mod_pileup_merge_wasm.wasm"
                wasm_n_sites = max(2_000, n_sites // 5)
                wl = tmp_dir / "wasm_pileup_left.bed"
                wr = tmp_dir / "wasm_pileup_right.bed"
                wl.write_text("".join(left_lines[:wasm_n_sites]), encoding="utf-8")
                wr.write_text("".join(right_lines[:wasm_n_sites]), encoding="utf-8")
                wasm_mod_merge_meta = {
                    "records": wasm_n_sites * 2,
                    "bases": wasm_n_sites * 2,
                    "bytes": wl.stat().st_size + wr.stat().st_size,
                }
                wasm_results.append(
                    bench_wasm(
                        "mod-pileup-merge paired 8-col CpG pileups",
                        "moonwater.mod-pileup-merge",
                        wasm_mod_merge,
                        None,
                        wasm_mod_merge_meta,
                        {
                            "chromMismatchPolicy": "reject",
                            "chromOrder": "lexicographic",
                            "duplicateSitePolicy": "reject",
                            "minValidCov": 1,
                        },
                        wasm_warmup,
                        reps,
                        note=f"Exact commutative monoid merge of two {wasm_n_sites:,}-site pileups (moonwater-abi-v2).",
                        input_ports={"left": wl, "right": wr},
                    )
                )

        # --- moonwater.bam-chimeric (v1.2.0, ADR-0018 Phase 2) ---
        if "bam-chimeric" in selected:
            bin_bam_chim = native_dir / "moonwater-bam-chimeric"
            chim_genes_path = tmp_dir / "chimeric_genes.bed"
            chim_genes_lines = [
                f"chr{(i % 4) + 1}\t{1000 + (i // 4) * 10000}\t{6000 + (i // 4) * 10000}\tGENE_{i}\t0\t{'+' if i % 2 == 0 else '-'}\n"
                for i in range(400)
            ]
            chim_genes_path.write_text("".join(chim_genes_lines), encoding="utf-8")
            chim_meta = {
                "records": bam_meta["records"],
                "bases": bam_meta["bases"],
                "bytes": bam_meta["bytes"] + chim_genes_path.stat().st_size,
            }
            native_results.append(
                bench_native(
                    "bam-chimeric BGZF BAM x 400 BED6 genes",
                    "moonwater.bam-chimeric",
                    [str(bin_bam_chim), "-a", str(bam_path), "-g", str(chim_genes_path)],
                    chim_meta,
                    bin_bam_chim,
                    warmup,
                    reps,
                    note=f"Streaming SAMv1 SA:Z: split-alignment scan across {bam_meta['records']:,} BAM records x 400 genes.",
                )
            )
            if not args.skip_wasm:
                wasm_bam_chim = wasm_dir / "moonwater_bam_chimeric_wasm.wasm"
                wasm_chim_meta = {
                    "records": wasm_bam_meta["records"],
                    "bases": wasm_bam_meta["bases"],
                    "bytes": wasm_bam_meta["bytes"] + chim_genes_path.stat().st_size,
                }
                wasm_results.append(
                    bench_wasm(
                        "bam-chimeric BGZF BAM x 400 BED6 genes",
                        "moonwater.bam-chimeric",
                        wasm_bam_chim,
                        None,
                        wasm_chim_meta,
                        {
                            "allowSameGeneItd": True,
                            "canonicalizeOrientation": True,
                            "chromMismatchPolicy": "reject",
                            "clusterDistance": 50,
                            "minAlignedBases": 25,
                            "minClipBases": 15,
                            "minIntrachromDistance": 10000,
                            "minMapq": 20,
                            "minSupportingReads": 2,
                            "primaryOnly": True,
                            "requireBgzfEof": False,
                        },
                        wasm_warmup,
                        reps,
                        note=f"Streaming SAMv1 SA:Z: scan across {wasm_bam_meta['records']:,} BAM records x 400 genes (moonwater-abi-v2).",
                        input_ports={"alignments": wasm_bam_path, "genes": chim_genes_path},
                    )
                )

        # --- moonwater.allele-concordance (v1.2.0, ADR-0018 Phase 3) ---
        if "allele-concordance" in selected:
            bin_ac = native_dir / "moonwater-allele-concordance"
            n_fp = 500 if args.preset == "standard" else (200 if args.preset == "quick" else 1_000)

            def _make_ac_json(n: int, loh_every: int) -> bytes:
                sites = []
                for idx in range(n):
                    gt_type = idx % 3
                    if loh_every and idx % loh_every == 0 and gt_type == 1:
                        gt_type = 2
                    if gt_type == 0:
                        rc, ac, af = 50, 0, "0.000000"
                    elif gt_type == 1:
                        rc, ac, af = 25, 25, "0.500000"
                    else:
                        rc, ac, af = 0, 50, "1.000000"
                    sites.append(
                        {
                            "chrom": f"chr{(idx % 22) + 1}",
                            "pos": 10000 + idx * 100,
                            "ref": "A",
                            "alt": "G",
                            "depth": 50,
                            "refCount": rc,
                            "altCount": ac,
                            "otherCount": 0,
                            "altFraction": af,
                        }
                    )
                return json.dumps({"siteCount": n, "sites": sites}, separators=(",", ":")).encode("utf-8")

            ac_a_path = tmp_dir / "allele_sample_a.json"
            ac_b_path = tmp_dir / "allele_sample_b.json"
            ac_a_path.write_bytes(_make_ac_json(n_fp, 15))
            ac_b_path.write_bytes(_make_ac_json(n_fp, 0))
            ac_meta = {
                "records": n_fp * 2,
                "bases": n_fp * 2,
                "bytes": ac_a_path.stat().st_size + ac_b_path.stat().st_size,
            }
            native_results.append(
                bench_native(
                    f"allele-concordance {n_fp}-SNP Tumor-Normal pair",
                    "moonwater.allele-concordance",
                    [str(bin_ac), str(ac_a_path), str(ac_b_path)],
                    ac_meta,
                    bin_ac,
                    warmup,
                    reps,
                    note=f"Zero-dependency LOH-aware SNP identity fingerprinting over {n_fp:,} paired biallelic sites.",
                )
            )
            if not args.skip_wasm:
                wasm_ac = wasm_dir / "moonwater_allele_concordance_wasm.wasm"
                wasm_results.append(
                    bench_wasm(
                        f"allele-concordance {n_fp}-SNP Tumor-Normal pair",
                        "moonwater.allele-concordance",
                        wasm_ac,
                        None,
                        ac_meta,
                        {
                            "hetMaxAf": "0.75",
                            "hetMinAf": "0.25",
                            "homAltMinAf": "0.90",
                            "homRefMaxAf": "0.10",
                            "maxOppositeHomSites": 0,
                            "minConcordance": "0.90",
                            "minDepth": 20,
                            "minInformativeSites": 10,
                        },
                        wasm_warmup,
                        reps,
                        note=f"Zero-dependency LOH-aware SNP identity over {n_fp:,} paired sites (moonwater-abi-v2).",
                        input_ports={"sampleA": ac_a_path, "sampleB": ac_b_path},
                    )
                )

        # --- moonwater.bed-subtract (Goal 5 Wave A, ADR-0033) ---
        if "bed-subtract" in selected:
            bin_bed_sub = native_dir / "moonwater-bed-subtract"
            native_results.append(
                bench_native(
                    "bed-subtract BED3 interval subtraction",
                    "moonwater.bed-subtract",
                    [str(bin_bed_sub), "-a", str(bed_unsorted_path), "-b", str(bed_b_unsorted_path)],
                    bed_intersect_meta,
                    bin_bed_sub,
                    warmup,
                    reps,
                    note="Zero-dependency sweep-line BED interval subtraction (ADR-0033).",
                )
            )
            if not args.skip_wasm:
                wasm_results.append(
                    bench_wasm(
                        "bed-subtract BED3 interval subtraction",
                        "moonwater.bed-subtract",
                        wasm_dir / "moonwater_bed_subtract_wasm.wasm",
                        None,
                        wasm_bed_intersect_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="Streaming BED interval subtraction (moonwater-abi-v2).",
                        input_ports={"a": wasm_bed_unsorted_path, "b": wasm_bed_b_unsorted_path},
                    )
                )

        # --- moonwater.fasta-index (Goal 5 Wave A, ADR-0033) ---
        if "fasta-index" in selected:
            bin_fai = native_dir / "moonwater-fasta-index"
            native_results.append(
                bench_native(
                    "fasta-index O(1)-RAM .fai generation",
                    "moonwater.fasta-index",
                    [str(bin_fai), str(fasta_path)],
                    fasta_meta,
                    bin_fai,
                    warmup,
                    reps,
                    note="Single-pass O(1)-RAM FASTA .fai indexer matching samtools faidx (ADR-0033).",
                )
            )
            if not args.skip_wasm:
                wasm_results.append(
                    bench_wasm(
                        "fasta-index O(1)-RAM .fai generation",
                        "moonwater.fasta-index",
                        wasm_dir / "moonwater_fasta_index_wasm.wasm",
                        wasm_fasta_path,
                        wasm_fasta_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="Single-pass FASTA .fai indexing (moonwater-abi-v1).",
                    )
                )

        # --- moonwater.tabix-index (Goal 5 Wave A, ADR-0033) ---
        if "tabix-index" in selected:
            bin_tbi = native_dir / "moonwater-tabix-index"
            tbi_n = cfg["vcf_records"]
            tbi_hdr = (
                "##fileformat=VCFv4.2\n"
                "##contig=<ID=chr1,length=248956422>\n"
                "##contig=<ID=chr2,length=242193529>\n"
                "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            )
            half = max(1, tbi_n // 2)
            tbi_lines = [tbi_hdr]
            for idx in range(half):
                tbi_lines.append(f"chr1\t{100 + idx * 10}\t.\tA\tG\t50\tPASS\t.\n")
            for idx in range(tbi_n - half):
                tbi_lines.append(f"chr2\t{100 + idx * 10}\t.\tC\tT\t50\tPASS\t.\n")
            tbi_raw = "".join(tbi_lines).encode("utf-8")
            bgzf_vcf_path = tmp_dir / "variants_tabix.vcf.gz"
            bgzf_vcf_meta = generate_bgzf(
                bgzf_vcf_path,
                tbi_raw,
                records=tbi_n,
            )
            native_results.append(
                bench_native(
                    "tabix-index BGZF VCF .tbi indexing",
                    "moonwater.tabix-index",
                    [str(bin_tbi), "--config", '{"preset":"vcf","indexFormat":"tbi"}', str(bgzf_vcf_path)],
                    bgzf_vcf_meta,
                    bin_tbi,
                    warmup,
                    reps,
                    note="Streaming BGZF VCF .tbi index generation (ADR-0033).",
                )
            )
            if not args.skip_wasm:
                wasm_tbi_n = cfg["wasm_vcf_records"]
                w_half = max(1, wasm_tbi_n // 2)
                w_lines = [tbi_hdr]
                for idx in range(w_half):
                    w_lines.append(f"chr1\t{100 + idx * 10}\t.\tA\tG\t50\tPASS\t.\n")
                for idx in range(wasm_tbi_n - w_half):
                    w_lines.append(f"chr2\t{100 + idx * 10}\t.\tC\tT\t50\tPASS\t.\n")
                wasm_bgzf_vcf_path = tmp_dir / "wasm_variants_tabix.vcf.gz"
                wasm_bgzf_vcf_meta = generate_bgzf(
                    wasm_bgzf_vcf_path,
                    "".join(w_lines).encode("utf-8"),
                    records=wasm_tbi_n,
                )
                wasm_results.append(
                    bench_wasm(
                        "tabix-index BGZF VCF .tbi indexing",
                        "moonwater.tabix-index",
                        wasm_dir / "moonwater_tabix_index_wasm.wasm",
                        wasm_bgzf_vcf_path,
                        wasm_bgzf_vcf_meta,
                        {"indexFormat": "tbi", "preset": "vcf"},
                        wasm_warmup,
                        reps,
                        note="Streaming BGZF VCF .tbi indexing (moonwater-abi-v1).",
                    )
                )

        # --- moonwater.vcf-concat (Goal 5 Wave A, ADR-0033) ---
        if "vcf-concat" in selected:
            bin_vcat = native_dir / "moonwater-vcf-concat"
            vcat_n = max(1_000, cfg["vcf_records"] // 2)
            vcat_s1 = tmp_dir / "vcf_concat_shard1.vcf"
            vcat_s2 = tmp_dir / "vcf_concat_shard2.vcf"
            vcat_hdr = (
                "##fileformat=VCFv4.2\n"
                "##contig=<ID=chr1,length=248956422>\n"
                "##contig=<ID=chr2,length=242193529>\n"
                "##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\n"
                "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            )
            with vcat_s1.open("w", encoding="utf-8") as fh1, vcat_s2.open("w", encoding="utf-8") as fh2:
                fh1.write(vcat_hdr)
                fh2.write(vcat_hdr)
                for idx in range(vcat_n):
                    fh1.write(f"chr1\t{1000 + idx * 10}\t.\tA\tG\t50\tPASS\tDP=30\n")
                    fh2.write(f"chr2\t{1000 + idx * 10}\t.\tC\tT\t50\tPASS\tDP=30\n")
            vcat_meta = {
                "records": vcat_n * 2,
                "bases": vcat_n * 2,
                "bytes": vcat_s1.stat().st_size + vcat_s2.stat().st_size,
            }
            native_results.append(
                bench_native(
                    "vcf-concat 2-shard ordered VCF concatenation",
                    "moonwater.vcf-concat",
                    [str(bin_vcat), str(vcat_s1), str(vcat_s2)],
                    vcat_meta,
                    bin_vcat,
                    warmup,
                    reps,
                    note="Zero-dependency streaming variadic VCF shard concatenation (ADR-0033).",
                )
            )

        # --- moonwater.vcf-query (Goal 5 Wave A, ADR-0033) ---
        if "vcf-query" in selected:
            bin_vq = native_dir / "moonwater-vcf-query"
            vq_cfg = {"columns": ["CHROM", "POS", "REF", "ALT", "QUAL", "FILTER"], "includeHeader": True}
            vq_cfg_json = json.dumps(vq_cfg, separators=(",", ":"))
            native_results.append(
                bench_native(
                    "vcf-query structured VCF-to-TSV extraction",
                    "moonwater.vcf-query",
                    [str(bin_vq), "--config", vq_cfg_json, str(vcf_path)],
                    vcf_meta,
                    bin_vq,
                    warmup,
                    reps,
                    note="Deterministic streaming VCF-to-TSV projection (ADR-0033).",
                )
            )
            if not args.skip_wasm:
                wasm_results.append(
                    bench_wasm(
                        "vcf-query structured VCF-to-TSV extraction",
                        "moonwater.vcf-query",
                        wasm_dir / "moonwater_vcf_query_wasm.wasm",
                        wasm_vcf_path,
                        wasm_vcf_meta,
                        vq_cfg,
                        wasm_warmup,
                        reps,
                        note="Streaming VCF-to-TSV extraction (moonwater-abi-v1).",
                    )
                )

        # --- moonwater.bam-time-slice (Goal 5 Wave B, ADR-0036) ---
        if "bam-time-slice" in selected:
            bin_bts = native_dir / "moonwater-bam-time-slice"
            bts_cfg = {
                "compressionLevel": 6,
                "maxElapsedSeconds": 3600,
                "minElapsedSeconds": 0,
                "missingTagPolicy": "keep",
                "mode": "elapsed_seconds",
                "requireBgzfEof": False,
                "runStartUtc": "2026-01-01T00:00:00Z",
            }
            bts_cfg_json = json.dumps(bts_cfg, separators=(",", ":"))
            native_results.append(
                bench_native(
                    "bam-time-slice BGZF BAM timestamp scan & rewrite",
                    "moonwater.bam-time-slice",
                    [str(bin_bts), "--config", bts_cfg_json, "--input", str(bam_path)],
                    bam_meta,
                    bin_bts,
                    warmup,
                    reps,
                    note="Streaming BGZF BAM st:Z: timestamp windowing (ADR-0036).",
                )
            )
            if not args.skip_wasm:
                wasm_results.append(
                    bench_wasm(
                        "bam-time-slice BGZF BAM timestamp scan & rewrite",
                        "moonwater.bam-time-slice",
                        wasm_dir / "moonwater_bam_time_slice_wasm.wasm",
                        wasm_bam_path,
                        wasm_bam_meta,
                        bts_cfg,
                        wasm_warmup,
                        reps,
                        note="Streaming BGZF BAM timestamp slicing (moonwater-abi-v1).",
                    )
                )

        # --- moonwater.bam-longread-qc (Goal 5 Wave B, ADR-0036) ---
        if "bam-longread-qc" in selected:
            bin_lrqc = native_dir / "moonwater-bam-longread-qc"
            lrqc_empty_bed = tmp_dir / "lrqc_empty_targets.bed"
            lrqc_empty_bed.write_bytes(b"")
            lrqc_cfg = {"minMapq": 0, "requireBgzfEof": False}
            lrqc_cfg_json = json.dumps(lrqc_cfg, separators=(",", ":"))
            native_results.append(
                bench_native(
                    "bam-longread-qc BGZF BAM N50 & phasing QC",
                    "moonwater.bam-longread-qc",
                    [
                        str(bin_lrqc),
                        "--alignments",
                        str(bam_path),
                        "--targets",
                        str(lrqc_empty_bed),
                        "--config",
                        lrqc_cfg_json,
                    ],
                    bam_meta,
                    bin_lrqc,
                    warmup,
                    reps,
                    note="Single-pass hybrid-histogram N50/N90 & HP/PS phasing QC (ADR-0036).",
                )
            )
            if not args.skip_wasm:
                wasm_results.append(
                    bench_wasm(
                        "bam-longread-qc BGZF BAM N50 & phasing QC",
                        "moonwater.bam-longread-qc",
                        wasm_dir / "moonwater_bam_longread_qc_wasm.wasm",
                        None,
                        wasm_bam_meta,
                        lrqc_cfg,
                        wasm_warmup,
                        reps,
                        note="Single-pass long-read QC (moonwater-abi-v2).",
                        input_ports={"alignments": wasm_bam_path, "targets": lrqc_empty_bed},
                    )
                )

        # --- moonwater.vcf-phase-stats (Goal 5 Wave B, ADR-0036) ---
        if "vcf-phase-stats" in selected:
            bin_vps = native_dir / "moonwater-vcf-phase-stats"
            vps_n = max(1_000, cfg["vcf_records"] // 2)
            vps_path = tmp_dir / "phased_variants.vcf"
            vps_hdr = (
                "##fileformat=VCFv4.2\n"
                "##contig=<ID=chr1,length=248956422>\n"
                "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\n"
                "##FORMAT=<ID=PS,Number=1,Type=Integer,Description=\"Phase set\">\n"
                "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n"
            )
            with vps_path.open("w", encoding="utf-8") as fh:
                fh.write(vps_hdr)
                for idx in range(vps_n):
                    pos = 1000 + idx * 50
                    ps = 1000 + (idx // 25) * 1250
                    gt = "0|1" if idx % 3 != 0 else "0/1"
                    fh.write(f"chr1\t{pos}\t.\tA\tG\t50\tPASS\t.\tGT:PS\t{gt}:{ps}\n")
            vps_meta = {"records": vps_n, "bases": vps_n, "bytes": vps_path.stat().st_size}
            native_results.append(
                bench_native(
                    "vcf-phase-stats diploid GT/PS phase-block N50",
                    "moonwater.vcf-phase-stats",
                    [str(bin_vps), "--input", str(vps_path)],
                    vps_meta,
                    bin_vps,
                    warmup,
                    reps,
                    note="Closed-form diploid GT/PS phase-block N50 & switch/het statistics (ADR-0036).",
                )
            )
            if not args.skip_wasm:
                wasm_vps_n = min(vps_n, 2_500)
                wasm_vps_path = tmp_dir / "wasm_phased_variants.vcf"
                with wasm_vps_path.open("w", encoding="utf-8") as fh:
                    fh.write(vps_hdr)
                    for idx in range(wasm_vps_n):
                        pos = 1000 + idx * 50
                        ps = 1000 + (idx // 25) * 1250
                        gt = "0|1" if idx % 3 != 0 else "0/1"
                        fh.write(f"chr1\t{pos}\t.\tA\tG\t50\tPASS\t.\tGT:PS\t{gt}:{ps}\n")
                wasm_vps_meta = {
                    "records": wasm_vps_n,
                    "bases": wasm_vps_n,
                    "bytes": wasm_vps_path.stat().st_size,
                }
                wasm_results.append(
                    bench_wasm(
                        "vcf-phase-stats diploid GT/PS phase-block N50",
                        "moonwater.vcf-phase-stats",
                        wasm_dir / "moonwater_vcf_phase_stats_wasm.wasm",
                        wasm_vps_path,
                        wasm_vps_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="Closed-form GT/PS phase-block stats (moonwater-abi-v1).",
                    )
                )

        # --- moonwater.mod-pileup-to-features (Goal 6 Phase 6.1, ADR-0037) ---
        if "mod-pileup-to-features" in selected:
            bin_mp2f = native_dir / "moonwater-mod-pileup-to-features"
            mp2f_probes = 5_000 if args.preset == "standard" else 1_500
            mp2f_manifest = tmp_dir / "mp2f_manifest.bed"
            mp2f_pileup = tmp_dir / "mp2f_pileup.bed"
            with mp2f_manifest.open("w", encoding="utf-8") as mf, mp2f_pileup.open("w", encoding="utf-8") as pf:
                for idx in range(mp2f_probes):
                    st = 100 + idx * 10
                    mf.write(f"chr1\t{st}\t{st + 2}\tcg{idx:06d}\n")
                    if idx % 5 != 0:
                        pf.write(f"chr1\t{st}\t{st + 1}\t0.750000\t4\t3\t1\t+\n")
            mp2f_meta = {
                "records": mp2f_probes,
                "bases": mp2f_probes,
                "bytes": mp2f_manifest.stat().st_size + mp2f_pileup.stat().st_size,
            }
            native_results.append(
                bench_native(
                    f"mod-pileup-to-features {mp2f_probes:,}-probe weighted_beta projection",
                    "moonwater.mod-pileup-to-features",
                    [str(bin_mp2f), "--manifest", str(mp2f_manifest), "--pileup", str(mp2f_pileup)],
                    mp2f_meta,
                    bin_mp2f,
                    warmup,
                    reps,
                    note="Exact u64/u128 coverage-weighted CpG probe projection with missing masks (ADR-0037).",
                )
            )
            if not args.skip_wasm:
                wasm_results.append(
                    bench_wasm(
                        f"mod-pileup-to-features {mp2f_probes:,}-probe weighted_beta projection",
                        "moonwater.mod-pileup-to-features",
                        wasm_dir / "moonwater_mod_pileup_to_features_wasm.wasm",
                        None,
                        mp2f_meta,
                        {},
                        wasm_warmup,
                        reps,
                        note="Coverage-weighted CpG probe projection (moonwater-abi-v2).",
                        input_ports={"manifest": mp2f_manifest, "pileup": mp2f_pileup},
                    )
                )

        # --- moonwater.bam-bin-counts (Goal 6 Phase 6.1, ADR-0037) ---
        if "bam-bin-counts" in selected:
            bin_bbc = native_dir / "moonwater-bam-bin-counts"
            bbc_empty_bed = tmp_dir / "bbc_empty_windows.bed"
            bbc_empty_bed.write_bytes(b"")
            bbc_cfg = {"binSizeBp": 10000, "minMapq": 0, "pairedEndMode": "all_reads", "requireBgzfEof": False}
            bbc_cfg_json = json.dumps(bbc_cfg, separators=(",", ":"))
            native_results.append(
                bench_native(
                    "bam-bin-counts BGZF BAM fixed-window & cfDNA binning",
                    "moonwater.bam-bin-counts",
                    [
                        str(bin_bbc),
                        "--alignments",
                        str(bam_path),
                        "--windows",
                        str(bbc_empty_bed),
                        "--config",
                        bbc_cfg_json,
                    ],
                    bam_meta,
                    bin_bbc,
                    warmup,
                    reps,
                    note="Single-pass BGZF BAM fixed-window read/cfDNA binning (ADR-0037).",
                )
            )
            if not args.skip_wasm:
                wasm_results.append(
                    bench_wasm(
                        "bam-bin-counts BGZF BAM fixed-window & cfDNA binning",
                        "moonwater.bam-bin-counts",
                        wasm_dir / "moonwater_bam_bin_counts_wasm.wasm",
                        None,
                        wasm_bam_meta,
                        bbc_cfg,
                        wasm_warmup,
                        reps,
                        note="Single-pass BGZF BAM window & cfDNA binning (moonwater-abi-v2).",
                        input_ports={"alignments": wasm_bam_path, "windows": bbc_empty_bed},
                    )
                )

        # --- moonwater.linear-infer (Goal 6 Phase 6.1, ADR-0037) ---
        if "linear-infer" in selected:
            bin_li = native_dir / "moonwater-linear-infer"
            li_in_dim, li_out_dim = 64, 4
            li_samples = 1_000 if args.preset == "standard" else 250
            li_model_path = tmp_dir / "linear_bench.safetensors"
            li_tsv_path = tmp_dir / "linear_bench.tsv"
            li_rng = random.Random(args.seed + 61)
            w_vals = [li_rng.uniform(-0.5, 0.5) for _ in range(li_out_dim * li_in_dim)]
            b_vals = [li_rng.uniform(-0.1, 0.1) for _ in range(li_out_dim)]
            w_bytes = struct.pack(f"<{len(w_vals)}d", *w_vals)
            b_bytes = struct.pack(f"<{len(b_vals)}d", *b_vals)
            li_hdr = json.dumps(
                {
                    "weight": {"dtype": "F64", "shape": [li_out_dim, li_in_dim], "data_offsets": [0, len(w_bytes)]},
                    "bias": {
                        "dtype": "F64",
                        "shape": [li_out_dim],
                        "data_offsets": [len(w_bytes), len(w_bytes) + len(b_bytes)],
                    },
                },
                separators=(",", ":"),
            ).encode("utf-8")
            li_model_path.write_bytes(struct.pack("<Q", len(li_hdr)) + li_hdr + w_bytes + b_bytes)
            with li_tsv_path.open("w", encoding="utf-8") as fh:
                fh.write("sample_id\t" + "\t".join(f"f{j}" for j in range(li_in_dim)) + "\n")
                for i in range(li_samples):
                    row = [
                        "NA" if (i + j) % 7 == 0 else f"{li_rng.random():.4f}"
                        for j in range(li_in_dim)
                    ]
                    fh.write(f"s{i}\t" + "\t".join(row) + "\n")
            li_cfg = {
                "activation": "softmax",
                "format": "wide_tsv",
                "mode": "linear",
                "renormalizeMissing": True,
            }
            li_cfg_json = json.dumps(li_cfg, separators=(",", ":"))
            li_meta = {
                "records": li_samples,
                "bases": li_samples * li_in_dim,
                "bytes": li_model_path.stat().st_size + li_tsv_path.stat().st_size,
            }
            native_results.append(
                bench_native(
                    f"linear-infer masked F64 linear/softmax ({li_in_dim}->{li_out_dim}, {li_samples:,} samples)",
                    "moonwater.linear-infer",
                    [
                        str(bin_li),
                        "--model",
                        str(li_model_path),
                        "--features",
                        str(li_tsv_path),
                        "--config",
                        li_cfg_json,
                    ],
                    li_meta,
                    bin_li,
                    warmup,
                    reps,
                    note="Zero-dependency masked F64 linear/softmax inference with NA mask renormalization (ADR-0037, non-clinical).",
                )
            )
            if not args.skip_wasm:
                wasm_results.append(
                    bench_wasm(
                        f"linear-infer masked F64 linear/softmax ({li_in_dim}->{li_out_dim}, {li_samples:,} samples)",
                        "moonwater.linear-infer",
                        wasm_dir / "moonwater_linear_infer_wasm.wasm",
                        None,
                        li_meta,
                        li_cfg,
                        wasm_warmup,
                        reps,
                        note="Masked F64 linear/softmax inference (moonwater-abi-v2, non-clinical).",
                        input_ports={"features": li_tsv_path, "model": li_model_path},
                    )
                )

        # --- moonwater.bam-merge (Goal 5 Wave C, ADR-0038) ---
        if "bam-merge" in selected:
            bin_bm = native_dir / "moonwater-bam-merge"
            bin_bs_prep = native_dir / "moonwater-bam-sort"
            bm_sorted_shard = tmp_dir / "bam_merge_sorted_shard.bam"
            subprocess.run(
                [str(bin_bs_prep), "--sort-order", "coordinate", "-o", str(bm_sorted_shard), str(bam_path)],
                check=True,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
            )
            bm_shard_bytes = bm_sorted_shard.stat().st_size
            bm_meta = {
                "records": bam_meta["records"] * 2,
                "bases": bam_meta["bases"] * 2,
                "bytes": bm_shard_bytes * 2,
            }
            native_results.append(
                bench_native(
                    "bam-merge 2-shard coordinate BGZF BAM k-way merge",
                    "moonwater.bam-merge",
                    [str(bin_bm), "--sort-order", "coordinate", str(bm_sorted_shard), str(bm_sorted_shard)],
                    bm_meta,
                    bin_bm,
                    warmup,
                    reps,
                    note="Streaming k-way min-heap merge of two coordinate-sorted BGZF BAM shards (ADR-0038, level 6).",
                )
            )

        # --- moonwater.bam-sort (Goal 5 Wave C, ADR-0038) ---
        if "bam-sort" in selected:
            bin_bs = native_dir / "moonwater-bam-sort"
            bs_cfg = {"sortOrder": "coordinate", "requireBgzfEof": False}
            native_results.append(
                bench_native(
                    "bam-sort BGZF BAM coordinate sort",
                    "moonwater.bam-sort",
                    [str(bin_bs), "--sort-order", "coordinate", str(bam_path)],
                    bam_meta,
                    bin_bs,
                    warmup,
                    reps,
                    note="Bounded-spill external BGZF BAM coordinate sort (ADR-0038, level 6).",
                )
            )
            if not args.skip_wasm:
                wasm_results.append(
                    bench_wasm(
                        "bam-sort BGZF BAM coordinate sort",
                        "moonwater.bam-sort",
                        wasm_dir / "moonwater_bam_sort_wasm.wasm",
                        wasm_bam_path,
                        wasm_bam_meta,
                        bs_cfg,
                        wasm_warmup,
                        reps,
                        note="Bounded-memory BGZF BAM coordinate sort (moonwater-abi-v1).",
                    )
                )

        # --- moonwater.tree-infer (Goal 6 Phase 6.2, ADR-0039) ---
        if "tree-infer" in selected:
            bin_ti = native_dir / "moonwater-tree-infer"
            ti_in_dim = 64
            ti_n_trees = 32
            ti_depth = 4
            ti_nodes_per_tree = (1 << (ti_depth + 1)) - 1  # 31 nodes/tree -> 992 total nodes
            ti_samples = 1_000 if args.preset == "standard" else 250
            ti_model_path = tmp_dir / "tree_bench.safetensors"
            ti_tsv_path = tmp_dir / "tree_bench.tsv"
            ti_rng = random.Random(args.seed + 62)

            ti_feature_indices: list[int] = []
            ti_left_children: list[int] = []
            ti_right_children: list[int] = []
            ti_node_flags: list[int] = []
            ti_thresholds: list[float] = []
            ti_tree_roots: list[int] = []
            ti_tree_class_index: list[int] = []
            ti_tree_weights: list[float] = []

            for t in range(ti_n_trees):
                root_off = len(ti_feature_indices)
                ti_tree_roots.append(root_off)
                ti_tree_class_index.append(0)
                ti_tree_weights.append(1.0)
                internal_count = (1 << ti_depth) - 1
                for k in range(ti_nodes_per_tree):
                    if k < internal_count:
                        ti_feature_indices.append((t * 7 + k * 3) % ti_in_dim)
                        ti_left_children.append(root_off + 2 * k + 1)
                        ti_right_children.append(root_off + 2 * k + 2)
                        ti_node_flags.append(1 if (k + t) % 2 == 0 else 0)
                        ti_thresholds.append(round(ti_rng.uniform(0.15, 0.85), 4))
                    else:
                        ti_feature_indices.append(-1)
                        ti_left_children.append(-1)
                        ti_right_children.append(-1)
                        ti_node_flags.append(0)
                        ti_thresholds.append(round(ti_rng.uniform(-0.25, 0.25), 5))

            ti_tensors = {
                "base_scores": ("F64", [1], struct.pack("<1d", 0.0)),
                "feature_indices": ("I32", [len(ti_feature_indices)], struct.pack(f"<{len(ti_feature_indices)}i", *ti_feature_indices)),
                "left_children": ("I32", [len(ti_left_children)], struct.pack(f"<{len(ti_left_children)}i", *ti_left_children)),
                "node_flags": ("U8", [len(ti_node_flags)], bytes(ti_node_flags)),
                "right_children": ("I32", [len(ti_right_children)], struct.pack(f"<{len(ti_right_children)}i", *ti_right_children)),
                "thresholds": ("F64", [len(ti_thresholds)], struct.pack(f"<{len(ti_thresholds)}d", *ti_thresholds)),
                "tree_class_index": ("I32", [ti_n_trees], struct.pack(f"<{ti_n_trees}i", *ti_tree_class_index)),
                "tree_roots": ("I32", [ti_n_trees], struct.pack(f"<{ti_n_trees}i", *ti_tree_roots)),
                "tree_weights": ("F64", [ti_n_trees], struct.pack(f"<{ti_n_trees}d", *ti_tree_weights)),
            }
            ti_payload = bytearray()
            ti_hdr_obj: dict[str, Any] = {
                "__metadata__": {
                    "class_labels": json.dumps(["neg", "pos"], separators=(",", ":")),
                    "exporter": "moonwater-benchmark",
                    "feature_names": json.dumps([f"f{j}" for j in range(ti_in_dim)], separators=(",", ":")),
                    "format": "moonwater.tree-ensemble.v1",
                    "link": "sigmoid",
                    "source_framework": "xgboost",
                    "split_operator": "lt",
                }
            }
            for tname in sorted(ti_tensors):
                dt, shape, raw_b = ti_tensors[tname]
                st = len(ti_payload)
                ti_payload.extend(raw_b)
                ti_hdr_obj[tname] = {"dtype": dt, "shape": shape, "data_offsets": [st, len(ti_payload)]}
            ti_hdr_bytes = json.dumps(ti_hdr_obj, separators=(",", ":"), sort_keys=True).encode("utf-8")
            ti_model_path.write_bytes(struct.pack("<Q", len(ti_hdr_bytes)) + ti_hdr_bytes + bytes(ti_payload))

            with ti_tsv_path.open("w", encoding="utf-8") as fh:
                fh.write("sample_id\t" + "\t".join(f"f{j}" for j in range(ti_in_dim)) + "\n")
                for i in range(ti_samples):
                    row = [
                        "NA" if (i + j) % 11 == 0 else f"{ti_rng.random():.4f}"
                        for j in range(ti_in_dim)
                    ]
                    fh.write(f"s{i}\t" + "\t".join(row) + "\n")

            ti_cfg = {"format": "wide_tsv", "modelFormat": "safetensors"}
            ti_cfg_json = json.dumps(ti_cfg, separators=(",", ":"))
            ti_meta = {
                "records": ti_samples,
                "bases": ti_samples * ti_in_dim,
                "bytes": ti_model_path.stat().st_size + ti_tsv_path.stat().st_size,
            }
            native_results.append(
                bench_native(
                    f"tree-infer 32-tree depth-4 GBDT/sigmoid ({ti_in_dim} feats, {ti_samples:,} samples)",
                    "moonwater.tree-infer",
                    [
                        str(bin_ti),
                        "--model",
                        str(ti_model_path),
                        "--features",
                        str(ti_tsv_path),
                        "--config",
                        ti_cfg_json,
                    ],
                    ti_meta,
                    bin_ti,
                    warmup,
                    reps,
                    note="Zero-dependency frozen 32-tree depth-4 GBDT evaluation with NA default_left routing (ADR-0039, non-clinical).",
                )
            )
            if not args.skip_wasm:
                wasm_results.append(
                    bench_wasm(
                        f"tree-infer 32-tree depth-4 GBDT/sigmoid ({ti_in_dim} feats, {ti_samples:,} samples)",
                        "moonwater.tree-infer",
                        wasm_dir / "moonwater_tree_infer_wasm.wasm",
                        None,
                        ti_meta,
                        ti_cfg,
                        wasm_warmup,
                        reps,
                        note="Frozen 32-tree depth-4 GBDT evaluation (moonwater-abi-v2, non-clinical).",
                        input_ports={"features": ti_tsv_path, "model": ti_model_path},
                    )
                )

        # --- Multi-step recipes via unified `moonwater` CLI ---
        recipe_comparison: list[dict[str, Any]] = []
        fanout_comparison: list[dict[str, Any]] = []
        if "recipes" in selected:
            bin_cli = native_dir / "moonwater"
            native_results.append(
                bench_native(
                    "recipe filter-and-stats (2-step FASTA)",
                    "moonwater.filter-and-stats",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "filter-and-stats.json"),
                        "--input",
                        str(streaming_fasta_path),
                    ],
                    streaming_fasta_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="In-process ADR-0005 bounded edge pipes (~75% contigs pass maxNBases=2).",
                )
            )
            native_results.append(
                bench_native(
                    "recipe filter-and-kmer (2-step FASTA)",
                    "moonwater.filter-and-kmer",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "filter-and-kmer.json"),
                        "--input",
                        str(streaming_fasta_path),
                    ],
                    streaming_fasta_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="In-process ADR-0005 bounded edge pipes (~75% contigs pass maxNBases=2).",
                )
            )
            native_results.append(
                bench_native(
                    "recipe filter-revcomp-stats (3-step FASTA)",
                    "moonwater.filter-revcomp-stats",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "filter-revcomp-stats.json"),
                        "--input",
                        str(streaming_fasta_path),
                    ],
                    streaming_fasta_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="In-process ADR-0005 bounded edge pipes (~75% contigs pass maxNBases=2 through all 3 stages).",
                )
            )
            native_results.append(
                bench_native(
                    "recipe fastq-qc-bundle (1->3 fan-out FASTQ)",
                    "moonwater.fastq-qc-bundle",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "fastq-qc-bundle.json"),
                        "--input",
                        str(fastq_path),
                    ],
                    fastq_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="In-process ADR-0009 1->3 fan-out tee streaming seq-filter concurrently into seq-stats, seq-qual, and seq-kmer.",
                )
            )
            native_results.append(
                bench_native(
                    "recipe bed-merge-and-stats (2-step BED3)",
                    "moonwater.bed-merge-and-stats",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "bed-merge-and-stats.json"),
                        "--input",
                        str(bed_unsorted_path),
                    ],
                    bed_unsorted_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="In-process ADR-0005 bounded edge pipe connecting bed-merge -> bed-stats.",
                )
            )
            native_results.append(
                bench_native(
                    "recipe vcf-filter-and-stats (2-step VCF 4.2)",
                    "moonwater.vcf-filter-and-stats",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "vcf-filter-and-stats.json"),
                        "--input",
                        str(vcf_path),
                    ],
                    vcf_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="In-process ADR-0005 bounded edge pipe connecting vcf-filter (PASS, biallelic, QUAL>=30) -> vcf-stats.",
                )
            )
            native_results.append(
                bench_native(
                    "recipe clinical-panel-vcf-qc (4-step multi-port DAG)",
                    "moonwater.clinical-panel-vcf-qc",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "clinical-panel-vcf-qc.json"),
                        "--input-port",
                        f"variants={vcf_path}",
                        "--input-port",
                        f"panel={vcf_panel_bed_path}",
                    ],
                    vcf_bed_intersect_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="In-process ADR-0011 multi-port DAG: vcf-filter + bed-merge -> vcf-bed-intersect -> vcf-stats.",
                )
            )
            native_results.append(
                bench_native(
                    "recipe gff-exon-panel-vcf-stats (4-step multi-port DAG)",
                    "moonwater.gff-exon-panel-vcf-stats",
                    [
                        str(bin_cli),
                        "run-recipe",
                        str(REPO_ROOT / "recipes" / "gff-exon-panel-vcf-stats.json"),
                        "--input-port",
                        f"annotations={gff_path}",
                        "--input-port",
                        f"variants={vcf_path}",
                    ],
                    gff_vcf_recipe_meta,
                    bin_cli,
                    warmup,
                    reps,
                    check_json_stdout=True,
                    note="In-process ADR-0011 multi-port DAG: gff-to-bed (exon) -> bed-merge + variants -> vcf-bed-intersect -> vcf-stats.",
                )
            )

            print("[bench] Running ADR-0005 recipe execution comparisons...", file=sys.stderr)
            recipe_comparison.extend(
                bench_recipe_comparison(
                    workload="filter-revcomp-stats (3-step FASTA)",
                    recipe_path=REPO_ROOT / "recipes" / "filter-revcomp-stats.json",
                    bin_cli=bin_cli,
                    stage_cmds=[
                        [
                            str(native_dir / "moonwater-seq-filter"),
                            "--format",
                            "fasta",
                            "--min-length",
                            "5",
                            "--max-length",
                            "1000000000",
                            "--max-n-bases",
                            "2",
                            "--line-width",
                            "0",
                        ],
                        [
                            str(native_dir / "moonwater-seq-revcomp"),
                            "--format",
                            "fasta",
                            "--alphabet",
                            "dna",
                            "--unknown-byte",
                            "reject",
                            "--line-width",
                            "0",
                        ],
                        [
                            str(native_dir / "moonwater-seq-stats"),
                            "--format",
                            "fasta",
                        ],
                    ],
                    input_path=streaming_fasta_path,
                    input_meta=streaming_fasta_meta,
                    tmp_dir=tmp_dir,
                    warmup=warmup,
                    reps=reps,
                )
            )
            recipe_comparison.extend(
                bench_recipe_comparison(
                    workload="bed-merge-and-stats (2-step BED3)",
                    recipe_path=REPO_ROOT / "recipes" / "bed-merge-and-stats.json",
                    bin_cli=bin_cli,
                    stage_cmds=[
                        [
                            str(native_dir / "moonwater-bed-merge"),
                            "--distance",
                            "0",
                        ],
                        [
                            str(native_dir / "moonwater-bed-stats"),
                        ],
                    ],
                    input_path=bed_unsorted_path,
                    input_meta=bed_unsorted_meta,
                    tmp_dir=tmp_dir,
                    warmup=warmup,
                    reps=reps,
                )
            )
            recipe_comparison.extend(
                bench_recipe_comparison(
                    workload="vcf-filter-and-stats (2-step VCF 4.2)",
                    recipe_path=REPO_ROOT / "recipes" / "vcf-filter-and-stats.json",
                    bin_cli=bin_cli,
                    stage_cmds=[
                        [
                            str(native_dir / "moonwater-vcf-filter"),
                            "--pass-only",
                            "--biallelic-only",
                            "--variant-type",
                            "all",
                            "--min-qual",
                            "30",
                            "--missing-qual",
                            "drop",
                        ],
                        [
                            str(native_dir / "moonwater-vcf-stats"),
                        ],
                    ],
                    input_path=vcf_path,
                    input_meta=vcf_meta,
                    tmp_dir=tmp_dir,
                    warmup=warmup,
                    reps=reps,
                )
            )

            print("[bench] Running ADR-0009 single-pass fan-out vs. 3-pass sequential comparison...", file=sys.stderr)
            fanout_comparison.extend(
                bench_fanout_comparison(
                    workload="fastq-qc-bundle (FASTQ 1->3 fan-out)",
                    recipe_path=REPO_ROOT / "recipes" / "fastq-qc-bundle.json",
                    bin_cli=bin_cli,
                    filter_cmd=[
                        str(native_dir / "moonwater-seq-filter"),
                        "--format",
                        "fastq",
                        "--min-length",
                        "1",
                        "--max-length",
                        "1000000000",
                        "--max-n-bases",
                        "1000000000",
                        "--line-width",
                        "0",
                    ],
                    sink_cmds=[
                        (
                            "stats",
                            [
                                str(native_dir / "moonwater-seq-stats"),
                                "--format",
                                "fastq",
                            ],
                        ),
                        (
                            "qual",
                            [
                                str(native_dir / "moonwater-seq-qual"),
                                "--encoding",
                                "phred33",
                            ],
                        ),
                        (
                            "kmer",
                            [
                                str(native_dir / "moonwater-seq-kmer"),
                                "--format",
                                "fastq",
                                "--alphabet",
                                "dna",
                                "--k",
                                "4",
                                "--canonical",
                                "true",
                                "--ambiguous-base",
                                "skip",
                                "--min-count",
                                "2",
                            ],
                        ),
                    ],
                    input_path=fastq_path,
                    input_meta=fastq_meta,
                    warmup=warmup,
                    reps=reps,
                )
            )

        threading_scaling: list[dict[str, Any]] = []
        thread_counts = _resolve_thread_counts(args.thread_counts)
        threaded_tools = {
            "seq-kmer",
            "seq-revcomp",
            "seq-stats",
            "seq-qual",
            "seq-filter",
            "seq-trim",
            "vcf-stats",
            "vcf-filter",
            "bgzf-compress",
            "bam-stats",
            "bam-filter",
            "bam-redact",
        }
        if len(thread_counts) >= 2 and (selected & threaded_tools):
            print(
                f"[bench] Running ADR-0006 --threads scaling ({','.join(str(t) for t in thread_counts)})...",
                file=sys.stderr,
            )
            if "seq-kmer" in selected:
                bin_kmer = native_dir / "moonwater-seq-kmer"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="seq-kmer FASTQ (DNA k=21 canonical)",
                        tool_id="moonwater.seq-kmer",
                        base_cmd=[
                            str(bin_kmer),
                            "--format",
                            "fastq",
                            "--alphabet",
                            "dna",
                            "--k",
                            "21",
                            "--canonical",
                            "true",
                            "--ambiguous-base",
                            "skip",
                            "--min-count",
                            "2",
                        ],
                        input_path=fastq_path,
                        input_meta=fastq_meta,
                        binary_path=bin_kmer,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=True,
                    )
                )
            if "seq-revcomp" in selected:
                bin_revcomp = native_dir / "moonwater-seq-revcomp"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="seq-revcomp FASTQ (DNA)",
                        tool_id="moonwater.seq-revcomp",
                        base_cmd=[
                            str(bin_revcomp),
                            "--format",
                            "fastq",
                            "--alphabet",
                            "dna",
                            "--unknown-byte",
                            "reject",
                        ],
                        input_path=fastq_path,
                        input_meta=fastq_meta,
                        binary_path=bin_revcomp,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=False,
                    )
                )
            if "seq-stats" in selected:
                bin_stats = native_dir / "moonwater-seq-stats"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="seq-stats FASTQ",
                        tool_id="moonwater.seq-stats",
                        base_cmd=[
                            str(bin_stats),
                            "--format",
                            "fastq",
                        ],
                        input_path=fastq_path,
                        input_meta=fastq_meta,
                        binary_path=bin_stats,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=True,
                    )
                )
            if "seq-qual" in selected:
                bin_qual = native_dir / "moonwater-seq-qual"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="seq-qual FASTQ (phred33)",
                        tool_id="moonwater.seq-qual",
                        base_cmd=[
                            str(bin_qual),
                            "--encoding",
                            "phred33",
                        ],
                        input_path=fastq_path,
                        input_meta=fastq_meta,
                        binary_path=bin_qual,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=True,
                    )
                )
            if "seq-filter" in selected:
                bin_filter = native_dir / "moonwater-seq-filter"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="seq-filter FASTQ (len>=120, N<=2)",
                        tool_id="moonwater.seq-filter",
                        base_cmd=[
                            str(bin_filter),
                            "--format",
                            "fastq",
                            "--min-length",
                            "120",
                            "--max-n-bases",
                            "2",
                        ],
                        input_path=fastq_path,
                        input_meta=fastq_meta,
                        binary_path=bin_filter,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=False,
                    )
                )
            if "seq-trim" in selected:
                bin_trim = native_dir / "moonwater-seq-trim"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="seq-trim FASTQ (3' adapter + Mott Q20)",
                        tool_id="moonwater.seq-trim",
                        base_cmd=[
                            str(bin_trim),
                            "--phred-offset",
                            "33",
                            "--adapter-3-prime",
                            "AGATCGGAAG",
                            "--adapter-min-overlap",
                            "5",
                            "--quality-trim-mode",
                            "mott",
                            "--quality-threshold",
                            "20",
                            "--min-length",
                            "30",
                        ],
                        input_path=trim_fastq_path,
                        input_meta=trim_fastq_meta,
                        binary_path=bin_trim,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=False,
                    )
                )
            if "vcf-stats" in selected:
                bin_vcf = native_dir / "moonwater-vcf-stats"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="vcf-stats multi-sample VCF 4.2",
                        tool_id="moonwater.vcf-stats",
                        base_cmd=[
                            str(bin_vcf),
                        ],
                        input_path=vcf_path,
                        input_meta=vcf_meta,
                        binary_path=bin_vcf,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=True,
                    )
                )
            if "vcf-filter" in selected:
                bin_vcf_filter = native_dir / "moonwater-vcf-filter"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="vcf-filter VCF 4.2 (PASS biallelic Q>=30)",
                        tool_id="moonwater.vcf-filter",
                        base_cmd=[
                            str(bin_vcf_filter),
                            "--pass-only",
                            "--biallelic-only",
                            "--variant-type",
                            "all",
                            "--min-qual",
                            "30",
                            "--missing-qual",
                            "drop",
                        ],
                        input_path=vcf_path,
                        input_meta=vcf_meta,
                        binary_path=bin_vcf_filter,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=False,
                    )
                )
            if "bgzf-compress" in selected:
                bin_bgzf = native_dir / "moonwater-bgzf-compress"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="bgzf-compress FASTA (BGZF level 6, ADR-0017 Pillar 4)",
                        tool_id="moonwater.bgzf-compress",
                        base_cmd=[str(bin_bgzf), "--format", "bgzf", "--compression-level", "6"],
                        input_path=fasta_path,
                        input_meta=fasta_meta,
                        binary_path=bin_bgzf,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=False,
                    )
                )
            if "bam-stats" in selected:
                bin_bam_stats = native_dir / "moonwater-bam-stats"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="bam-stats BGZF BAM (ADR-0017 Pillar 4)",
                        tool_id="moonwater.bam-stats",
                        base_cmd=[str(bin_bam_stats)],
                        input_path=bam_path,
                        input_meta=bam_meta,
                        binary_path=bin_bam_stats,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=True,
                    )
                )
            if "bam-filter" in selected:
                bin_bam_filter = native_dir / "moonwater-bam-filter"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="bam-filter BGZF BAM (minMapq=20, ADR-0017 Pillar 4)",
                        tool_id="moonwater.bam-filter",
                        base_cmd=[str(bin_bam_filter), "--min-mapq", "20", "--exclude-flags", "3844"],
                        input_path=bam_path,
                        input_meta=bam_meta,
                        binary_path=bin_bam_filter,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=False,
                    )
                )
            if "bam-redact" in selected:
                bin_bam_redact = native_dir / "moonwater-bam-redact"
                threading_scaling.extend(
                    bench_threading_scaling(
                        workload="bam-redact BGZF BAM (seed=20261214, ADR-0017 Pillar 4)",
                        tool_id="moonwater.bam-redact",
                        base_cmd=[str(bin_bam_redact), "--seed", "20261214"],
                        input_path=bam_path,
                        input_meta=bam_meta,
                        binary_path=bin_bam_redact,
                        thread_counts=thread_counts,
                        warmup=warmup,
                        reps=reps,
                        check_json_stdout=False,
                    )
                )

        references: list[dict[str, Any]] = []
        if args.compare_references:
            print("[bench] Running optional reference baselines...", file=sys.stderr)
            references = bench_python_references(
                fastq_path,
                fastq_meta,
                fasta_path,
                fasta_meta,
                warmup,
                reps,
                vcf_path=vcf_path,
                vcf_meta=vcf_meta,
                bed_a_path=bed_unsorted_path,
                bed_b_path=bed_b_unsorted_path,
                bed_intersect_meta=bed_intersect_meta,
                vcf_panel_bed_path=vcf_panel_bed_path,
                vcf_bed_intersect_meta=vcf_bed_intersect_meta,
                pair_r1_path=pair_r1_path,
                pair_r2_path=pair_r2_path,
                pair_meta=pair_meta,
                trim_fastq_path=trim_fastq_path,
                trim_fastq_meta=trim_fastq_meta,
                chrom_sizes_path=chrom_sizes_path,
                bed_complement_meta=bed_complement_meta,
                bed6_path=bed6_path,
                bed_slop_meta=bed_slop_meta,
                vcf_norm_ref_path=vcf_norm_ref_path,
                vcf_norm_vcf_path=vcf_norm_vcf_path,
                vcf_norm_meta=vcf_norm_meta,
                vcf_conc_truth_path=vcf_conc_truth_path,
                vcf_conc_query_path=vcf_conc_query_path,
                vcf_conc_meta=vcf_conc_meta,
                gff_path=gff_path,
                gff_meta=gff_meta,
                bam_path=bam_path,
                bam_meta=bam_meta,
                bed_map_targets_path=bed_map_targets_path,
                bed_map_values_path=bed_map_values_path,
                bed_map_meta=bed_map_meta,
                bed_sample_path=bed_sample_path,
                bed_sample_meta=bed_sample_meta,
                mod_bam_path=mod_bam_path,
                mod_bam_meta=mod_bam_meta,
                bam_depth_targets_path=bam_depth_targets_path,
                bam_depth_meta=bam_depth_meta,
                bed_windows_meta=bed_windows_meta,
                bed_nuc_bed_path=bed_nuc_bed_path,
                bed_nuc_ref_path=bed_nuc_ref_path,
                bed_nuc_meta=bed_nuc_meta,
                bam_allele_sites_path=bam_allele_sites_path,
                bam_allele_counts_meta=bam_allele_counts_meta,
                chrom_aliases_path=chrom_aliases_path,
                chrom_rename_bed_meta=chrom_rename_bed_meta,
                chrom_rename_vcf_meta=chrom_rename_vcf_meta,
            )

    report = {
        "schemaVersion": "1",
        "preset": args.preset,
        "seed": args.seed,
        "provenance": provenance,
        "native": native_results,
        "recipeComparison": recipe_comparison,
        "fanoutComparison": fanout_comparison,
        "threadingScaling": threading_scaling,
        "wasm": wasm_results,
        "references": references,
        "catalogBenchmarks": build_catalog_snippets(
            provenance, native_results, wasm_results, args.preset
        ),
    }

    md = render_markdown(report)
    print(md)

    if args.out is not None:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"[bench] Wrote JSON report to {args.out}", file=sys.stderr)
    if args.markdown is not None:
        args.markdown.parent.mkdir(parents=True, exist_ok=True)
        args.markdown.write_text(md, encoding="utf-8")
        print(f"[bench] Wrote Markdown report to {args.markdown}", file=sys.stderr)
    if args.apply_to_manifests:
        updated = apply_catalog_benchmarks(report["catalogBenchmarks"])
        for path in updated:
            print(f"[bench] Updated {path.relative_to(REPO_ROOT)}", file=sys.stderr)
        print(
            "[bench] Next: commit and open a PR — .github/workflows/seal.yml will automatically re-seal the catalog.",
            file=sys.stderr,
        )

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
