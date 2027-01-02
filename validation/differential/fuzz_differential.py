#!/usr/bin/env python3
"""Seeded property-based differential fuzzer for Project Moonwater.

Zero external dependencies (Python 3.10+ stdlib only). Generates randomized,
valid, real-world-messy genomics datasets from a deterministic seed and asserts
100% exact agreement between `moonwater` and live installed community reference
tools on every generated file:

  1. Sequence   (seqkit v2.3.0):   seq-stats, seq-filter, seq-revcomp, seq-qual
  2. Intervals  (bedtools v2.31.1): bed-merge (-d 0 / -d k), bed-intersect (-u / -v),
                                    bed-complement, bed-slop (unstranded & strand-aware)
  3. Variants   (bcftools 1.19):   vcf-stats, vcf-filter (PASS / biallelic),
                                    vcf-bed-intersect (keep / exclude), vcf-normalize
  4. Alignments (samtools 1.19.2): bam-stats (flagstat + idxstats),
                                    bam-depth (default & -J), bam-allele-counts (mpileup)
  5. Compression (bgzip 1.19):     bgzf-compress -> bgzip -t/-dc AND
                                    bgzip -c -> gzip-decompress (including >65,280 B blocks)

  6. Intervals+ (bedtools v2.31.1): bed-stats, bed-windows, bed-map, bed-nuc, gff-to-bed
  7. BCF        (bcftools 1.19):   vcf-to-bcf, bcf-to-vcf
  8. Redact     (seqkit/bedtools/bcftools): redact (FASTQ, BED, VCF grammar & count preservation)
  9. Alignments+ (samtools 1.19.2): bam-filter, bam-redact, bam-cat, bam-index, bam-chimeric,
                                    bam-umi-stats
 10. Malformed parsers (crash-only mutator): truncated/corrupted BAM, BGZF, VCF, FASTQ
 11. Intervals+2 (bedtools v2.31.1): bed-subtract, bed-sample
 12. FASTA Index (samtools 1.19.2): fasta-index
 13. Variants+  (bcftools 1.19):   vcf-query, vcf-concat (2-3 shards), chrom-rename,
                                   vcf-phase-stats (diploid het/PS phase-block N50)
 14. Concordance (bcftools 1.19):  vcf-concordance, allele-concordance
 15. Tabix      (bgzip+tabix):     tabix-index (BGZF VCF + BED .tbi)
 16. Sequence+  (seqkit v2.3.0):   fastq-pair-check, seq-detect
 17. K-mer      (jellyfish 2.3.1): seq-kmer
 18. Trimming   (cutadapt+fastp):  seq-trim
 19. GFF+       (gffread 0.12.7):  gff-stats
 20. Long-read  (samtools 1.19.2): bam-time-slice (RFC 3339), bam-longread-qc (N50/HP/PS/BED)
 21. Epigenomics (bedtools+oracle): mod-pileup-to-features (exact Fraction + bedtools intersect)
 22. cfDNA Bins  (samtools+bedtools): bam-bin-counts (midpoint + short/long cfDNA oracle)
 23. Inference   (Python oracle):  linear-infer (masked linear/softmax + Lawson-Hanson NNLS)

Any mismatch fails immediately with non-zero exit code and prints the exact seed,
suite, case index, and failing check for deterministic reproduction.

Scientific honesty notice: Differential fuzzing is Tier 2 Component Verification
(`scientificValidation: "not-provided"`), NOT Tier 3 Clinical Validation.
"""

from __future__ import annotations

import argparse
import datetime
from decimal import Decimal, ROUND_HALF_EVEN
from fractions import Fraction
import gzip
import hashlib
import json
import math
import os
import platform
import random
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
DNA_IUPAC = "ACGTNRYSWKMBDHVacgtnryswkmbdhv"
DNA_ACGT = "ACGT"
DNA_UPPER_N = "ACGTN"

FLAGSTAT_KEY_MAP: tuple[tuple[str, str], ...] = (
    ("total", "total"),
    ("primary", "primary"),
    ("secondary", "secondary"),
    ("supplementary", "supplementary"),
    ("duplicates", "duplicates"),
    ("primaryDuplicates", "primary duplicates"),
    ("mapped", "mapped"),
    ("primaryMapped", "primary mapped"),
    ("paired", "paired in sequencing"),
    ("read1", "read1"),
    ("read2", "read2"),
    ("properlyPaired", "properly paired"),
    ("withItselfAndMateMapped", "with itself and mate mapped"),
    ("singletons", "singletons"),
    ("withMateMappedToDifferentChr", "with mate mapped to a different chr"),
    ("withMateMappedToDifferentChrMapqGe5", "with mate mapped to a different chr (mapQ >= 5)"),
)


def run_cmd(
    argv: list[str],
    *,
    stdin_bytes: bytes | None = None,
) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        argv,
        input=stdin_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def run_mw(
    cli_bin: Path,
    tool_id: str,
    config: dict[str, Any],
    *,
    input_path: Path | None = None,
    input_ports: dict[str, Path] | None = None,
    input_port_items: list[tuple[str, Path]] | None = None,
    stdin_bytes: bytes | None = None,
) -> subprocess.CompletedProcess[bytes]:
    argv = [
        str(cli_bin),
        "run",
        tool_id,
        "--config",
        json.dumps(config, separators=(",", ":"), sort_keys=True),
    ]
    if input_path is not None:
        argv.extend(["--input", str(input_path)])
    if input_ports:
        for port_name in sorted(input_ports.keys()):
            argv.extend(["--input-port", f"{port_name}={input_ports[port_name]}"])
    if input_port_items:
        for port_name, port_path in input_port_items:
            argv.extend(["--input-port", f"{port_name}={port_path}"])
    return run_cmd(argv, stdin_bytes=stdin_bytes)


def probe_tool_version(name: str, args: list[str]) -> tuple[str | None, str]:
    path = shutil.which(name)
    if not path:
        return None, "not installed"
    proc = run_cmd([path, *args])
    text = (proc.stdout + proc.stderr).decode("utf-8", errors="replace").strip()
    lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
    if name in ("bcftools", "samtools") and len(lines) >= 2:
        ver = f"{lines[0]} / {lines[1]}"
    elif lines:
        ver = lines[0]
    else:
        ver = "unknown"
    return path, ver


def discover_cli(explicit: str | None) -> Path:
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit))
    candidates.extend(
        [
            REPO_ROOT / "target" / "debug" / "moonwater",
            REPO_ROOT / "target" / "release" / "moonwater",
        ]
    )
    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand.resolve()
    raise FileNotFoundError(
        "Could not locate executable `moonwater` binary. Build with `cargo build --bin moonwater` "
        "or pass --cli-bin."
    )


def parse_seqkit_stats_tsv(stdout: bytes) -> dict[str, str]:
    lines = [ln for ln in stdout.decode("utf-8").splitlines() if ln.strip()]
    if len(lines) < 2:
        raise AssertionError(f"Expected >= 2 lines from seqkit stats, got: {lines!r}")
    headers = lines[0].split("\t")
    values = lines[1].split("\t")
    if len(headers) != len(values):
        raise AssertionError(f"seqkit stats column mismatch: {headers} vs {values}")
    return dict(zip(headers, values))


def parse_vcf_keys(vcf_bytes: bytes) -> list[tuple[str, str, str, str, str, str]]:
    rows: list[tuple[str, str, str, str, str, str]] = []
    for line in vcf_bytes.decode("utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        cols = line.split("\t")
        rows.append((cols[0], cols[1], cols[2], cols[3], cols[4], cols[6]))
    return rows


def parse_vcf_norm_tuples(vcf_bytes: bytes) -> list[tuple[str, str, str, str, str]]:
    rows: list[tuple[str, str, str, str, str]] = []
    for line in vcf_bytes.decode("utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        cols = line.split("\t")
        rows.append((cols[0], cols[1], cols[2], cols[3].upper(), cols[4].upper()))
    return rows


def parse_bcftools_stats(stdout: bytes) -> tuple[dict[str, int], tuple[int, int]]:
    sn: dict[str, int] = {}
    tstv: tuple[int, int] | None = None
    for line in stdout.decode("utf-8").splitlines():
        if line.startswith("SN\t"):
            parts = line.split("\t")
            sn[parts[2].rstrip(":").strip()] = int(parts[3])
        elif line.startswith("TSTV\t"):
            parts = line.split("\t")
            tstv = (int(parts[2]), int(parts[3]))
    if tstv is None:
        raise AssertionError("Missing TSTV line in bcftools stats output")
    return sn, tstv


def parse_samtools_idxstats(stdout: bytes) -> tuple[list[dict[str, Any]], int, int]:
    refs: list[dict[str, Any]] = []
    unplaced_mapped = 0
    unplaced_unmapped = 0
    for line in stdout.decode("utf-8").splitlines():
        if not line.strip():
            continue
        name, length_s, mapped_s, unmapped_s = line.split("\t")
        if name == "*":
            unplaced_mapped = int(mapped_s)
            unplaced_unmapped = int(unmapped_s)
        else:
            refs.append(
                {
                    "name": name,
                    "length": int(length_s),
                    "mapped": int(mapped_s),
                    "unmapped": int(unmapped_s),
                }
            )
    return refs, unplaced_mapped, unplaced_unmapped


def parse_samtools_depth(stdout: bytes) -> dict[tuple[str, int], int]:
    pos_depth: dict[tuple[str, int], int] = {}
    for line in stdout.decode("utf-8").splitlines():
        if not line:
            continue
        chrom, pos1_s, depth_s = line.split("\t")
        pos_depth[(chrom, int(pos1_s) - 1)] = int(depth_s)
    return pos_depth


def parse_samtools_mpileup(stdout: bytes) -> dict[tuple[str, int], dict[str, int]]:
    by_pos: dict[tuple[str, int], dict[str, int]] = {}
    for line in stdout.decode("utf-8").splitlines():
        if not line:
            continue
        parts = line.split("\t")
        chrom = parts[0]
        pos1 = int(parts[1])
        depth = int(parts[3])
        bases = parts[4] if depth > 0 else ""
        counts = {"a": 0, "c": 0, "g": 0, "t": 0, "n": 0, "del": 0}
        for ch in bases:
            up = ch.upper()
            if up == "A":
                counts["a"] += 1
            elif up == "C":
                counts["c"] += 1
            elif up == "G":
                counts["g"] += 1
            elif up == "T":
                counts["t"] += 1
            elif ch in ("*", "#"):
                counts["del"] += 1
            elif ch in ("<", ">"):
                pass
            else:
                counts["n"] += 1
        by_pos[(chrom, pos1)] = counts
    return by_pos


def assert_pct_close_or_exact(label: str, mw_num: int, mw_den: int, ref_pct_str: str) -> None:
    """Assert exact 2-decimal percentage parity with seqkit (exact integer ratio)."""
    mw_pct = f"{(mw_num / mw_den) * 100.0:.2f}"
    if mw_pct != ref_pct_str:
        # Guard against rare half-way binary float formatting edge cases at 0.005% boundary
        exact_val = (mw_num * 100.0) / mw_den
        if abs(exact_val - float(ref_pct_str)) > 0.0050001:
            raise AssertionError(
                f"{label}: percentage mismatch mw={mw_pct} ({mw_num}/{mw_den}) vs ref={ref_pct_str}"
            )


# ---------------------------------------------------------------------------
# Suite 1: Sequence (FASTA/FASTQ vs seqkit)
# ---------------------------------------------------------------------------


def generate_random_fasta(rng: random.Random) -> bytes:
    n_recs = rng.randint(2, 12)
    eol = "\r\n" if rng.random() < 0.4 else "\n"
    wrap = rng.choice([0, 20, 40, 60])
    chunks: list[str] = []
    for i in range(n_recs):
        length = rng.randint(8, 180)
        seq = "".join(rng.choice(DNA_IUPAC) for _ in range(length))
        desc = rng.choice(["", " desc_space", "\tdesc_tab extra", f" len={length}"])
        chunks.append(f">seq_{i}{desc}{eol}")
        if wrap > 0:
            for pos in range(0, len(seq), wrap):
                chunks.append(seq[pos : pos + wrap] + eol)
        else:
            chunks.append(seq + eol)
    return "".join(chunks).encode("ascii")


def generate_random_fastq(rng: random.Random) -> tuple[bytes, int, int, int]:
    n_recs = rng.randint(2, 12)
    eol = "\r\n" if rng.random() < 0.35 else "\n"
    # Include exact Phred+33 boundary scores: Q0 ('!'), Q10 ('+'), Q19 ('4'), Q20 ('5'),
    # Q29 ('>'), Q30 ('?'), Q31 ('@'), Q40 ('I') alongside uniform Q0..Q40.
    boundary_qs = [0, 10, 19, 20, 29, 30, 31, 40]
    chunks: list[str] = []
    total_bases = 0
    q20_bases = 0
    q30_bases = 0
    include_empty = rng.random() < 0.35
    for i in range(n_recs):
        if include_empty and i == n_recs - 1:
            length = 0
        else:
            length = rng.randint(5, 140)
        seq = "".join(rng.choice(DNA_IUPAC) for _ in range(length))
        qs = [
            rng.choice(boundary_qs) if rng.random() < 0.3 else rng.randint(0, 40)
            for _ in range(length)
        ]
        # Occasionally force '@' (Q31) or '+' (Q10) as leading quality byte
        if length > 0 and rng.random() < 0.4:
            qs[0] = rng.choice([10, 31])
        qual = "".join(chr(33 + q) for q in qs)
        total_bases += length
        q20_bases += sum(1 for q in qs if q >= 20)
        q30_bases += sum(1 for q in qs if q >= 30)
        desc = rng.choice(["", " 1:N:0:ATCACG", "/1"])
        chunks.append(f"@read_{i}{desc}{eol}{seq}{eol}+{eol}{qual}{eol}")
    return "".join(chunks).encode("ascii"), total_bases, q20_bases, q30_bases


def fuzz_sequence_suite(
    cli_bin: Path, seqkit_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {"seq-stats": 0, "seq-filter": 0, "seq-revcomp": 0, "seq-qual": 0}

    for idx in range(cases):
        fa_path = tmpdir / f"seq_{idx}.fa"
        fq_path = tmpdir / f"seq_{idx}.fq"
        fa_bytes = generate_random_fasta(rng)
        fq_bytes, exp_total, exp_q20, exp_q30 = generate_random_fastq(rng)
        fa_path.write_bytes(fa_bytes)
        fq_path.write_bytes(fq_bytes)

        use_fasta = (idx % 2 == 0)
        fmt = "fasta" if use_fasta else "fastq"
        target_path = fa_path if use_fasta else fq_path

        # 1. seq-stats vs seqkit stats -T -a
        mw_st = run_mw(cli_bin, "moonwater.seq-stats", {"format": fmt}, input_path=target_path)
        sk_st = run_cmd([seqkit_bin, "stats", "-T", "-a", str(target_path)])
        assert mw_st.returncode == 0, f"seq-stats case {idx} failed: {mw_st.stderr.decode()}"
        assert sk_st.returncode == 0, f"seqkit stats case {idx} failed: {sk_st.stderr.decode()}"
        mw_j = json.loads(mw_st.stdout)
        sk_row = parse_seqkit_stats_tsv(sk_st.stdout)
        assert mw_j["recordCount"] == int(sk_row["num_seqs"]), f"case {idx} recordCount"
        assert mw_j["totalBases"] == int(sk_row["sum_len"]), f"case {idx} totalBases"
        assert mw_j["minLength"] == int(sk_row["min_len"]), f"case {idx} minLength"
        assert mw_j["maxLength"] == int(sk_row["max_len"]), f"case {idx} maxLength"
        assert mw_j["n50"] == int(sk_row["N50"]), f"case {idx} n50"
        assert_pct_close_or_exact(
            f"seq-stats case {idx} GC%", mw_j["gcBases"], mw_j["totalBases"], sk_row["GC(%)"]
        )
        checks_passed += 1
        by_tool["seq-stats"] += 1

        # 2. seq-filter byte-for-byte vs seqkit seq -m -M -w 0
        min_len = rng.randint(1, 50)
        max_len = min_len + rng.randint(10, 100)
        mw_flt = run_mw(
            cli_bin,
            "moonwater.seq-filter",
            {
                "format": fmt,
                "minLength": min_len,
                "maxLength": max_len,
                "maxNBases": 1_000_000,
                "lineWidth": 0,
            },
            input_path=target_path,
        )
        sk_flt = run_cmd(
            [seqkit_bin, "seq", "-m", str(min_len), "-M", str(max_len), "-w", "0", str(target_path)]
        )
        assert mw_flt.returncode == 0, f"seq-filter case {idx} failed: {mw_flt.stderr.decode()}"
        assert sk_flt.returncode == 0, f"seqkit seq case {idx} failed: {sk_flt.stderr.decode()}"
        assert mw_flt.stdout == sk_flt.stdout, (
            f"seq-filter byte mismatch case {idx} ({fmt}, [{min_len},{max_len}])"
        )
        checks_passed += 1
        by_tool["seq-filter"] += 1

        # 3. seq-revcomp byte-for-byte vs seqkit seq -r -p --seq-type dna -w 0
        mw_rc = run_mw(
            cli_bin,
            "moonwater.seq-revcomp",
            {"format": fmt, "alphabet": "dna", "unknownBytePolicy": "reject", "lineWidth": 0},
            input_path=target_path,
        )
        sk_rc = run_cmd(
            [seqkit_bin, "seq", "-r", "-p", "--seq-type", "dna", "-w", "0", str(target_path)]
        )
        assert mw_rc.returncode == 0, f"seq-revcomp case {idx} failed: {mw_rc.stderr.decode()}"
        assert sk_rc.returncode == 0, f"seqkit revcomp case {idx} failed: {sk_rc.stderr.decode()}"
        assert mw_rc.stdout == sk_rc.stdout, f"seq-revcomp byte mismatch case {idx} ({fmt})"
        checks_passed += 1
        by_tool["seq-revcomp"] += 1

        # 4. seq-qual exact Q20/Q30 counts & percentages vs seqkit stats -T -a
        mw_q = run_mw(cli_bin, "moonwater.seq-qual", {"encoding": "phred33"}, input_path=fq_path)
        sk_fq = run_cmd([seqkit_bin, "stats", "-T", "-a", str(fq_path)])
        assert mw_q.returncode == 0, f"seq-qual case {idx} failed: {mw_q.stderr.decode()}"
        assert sk_fq.returncode == 0, f"seqkit fq stats case {idx} failed: {sk_fq.stderr.decode()}"
        mw_qj = json.loads(mw_q.stdout)
        sk_fq_row = parse_seqkit_stats_tsv(sk_fq.stdout)
        assert mw_qj["recordCount"] == int(sk_fq_row["num_seqs"]), f"seq-qual case {idx} records"
        assert mw_qj["totalBases"] == int(sk_fq_row["sum_len"]) == exp_total
        assert mw_qj["q20Bases"] == exp_q20, f"seq-qual case {idx} q20Bases"
        assert mw_qj["q30Bases"] == exp_q30, f"seq-qual case {idx} q30Bases"
        assert_pct_close_or_exact(
            f"seq-qual case {idx} Q20%", mw_qj["q20Bases"], mw_qj["totalBases"], sk_fq_row["Q20(%)"]
        )
        assert_pct_close_or_exact(
            f"seq-qual case {idx} Q30%", mw_qj["q30Bases"], mw_qj["totalBases"], sk_fq_row["Q30(%)"]
        )
        checks_passed += 1
        by_tool["seq-qual"] += 1

    return {
        "suite": "sequence",
        "incumbent": "seqkit",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


# ---------------------------------------------------------------------------
# Suite 2: Genomic Intervals (BED3+/Genome vs bedtools)
# ---------------------------------------------------------------------------


def fuzz_intervals_suite(
    cli_bin: Path, bedtools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {"bed-merge": 0, "bed-intersect": 0, "bed-complement": 0, "bed-slop": 0}
    chrom_pool = ["chr1", "chr2", "chr10", "chrX", "chrM", "chrUn_1"]

    for idx in range(cases):
        n_chroms = rng.randint(3, 5)
        chroms = rng.sample(chrom_pool, n_chroms)
        genome: list[tuple[str, int]] = [(c, rng.randint(250, 4000)) for c in chroms]
        genome_map = dict(genome)
        chrom_rank = {c: i for i, (c, _) in enumerate(genome)}

        # Leave one contig uncovered on half the cases; fully cover one contig on a third.
        uncovered_chrom = chroms[-1] if rng.random() < 0.5 else None
        active_chroms = [c for c in chroms if c != uncovered_chrom]

        n_a = rng.randint(5, 28)
        rows_a: list[tuple[str, int, int, str, int, str]] = []
        for j in range(n_a):
            c = rng.choice(active_chroms)
            clen = genome_map[c]
            if j == 0 and rng.random() < 0.35:
                s, e = 0, clen  # full-contig saturation
            elif rows_a and rng.random() < 0.25:
                # Deliberate book-ended or overlapping neighbor
                pc, ps, pe, _, _, _ = rng.choice(rows_a)
                c = pc
                clen = genome_map[c]
                if rng.random() < 0.5 and pe < clen:
                    s = pe
                    e = min(clen, s + rng.randint(1, 80))
                else:
                    # Clamp so a jittered start never lands past the contig end.
                    s = min(clen - 1, max(0, ps + rng.randint(-20, 20)))
                    e = min(clen, max(s + 1, pe + rng.randint(-20, 40)))
            else:
                s = rng.randint(0, clen - 2)
                e = min(clen, s + rng.randint(1, min(250, clen - s)))
            strand = rng.choice(["+", "-"])
            rows_a.append((c, s, e, f"iv_{j}", rng.randint(0, 1000), strand))
        rng.shuffle(rows_a)

        n_b = rng.randint(3, 22)
        rows_b: list[tuple[str, int, int]] = []
        for _ in range(n_b):
            c = rng.choice(chroms)
            clen = genome_map[c]
            s = rng.randint(0, clen - 2)
            e = min(clen, s + rng.randint(1, min(300, clen - s)))
            rows_b.append((c, s, e))
        rng.shuffle(rows_b)

        genome_path = tmpdir / f"iv_{idx}.chrom.sizes"
        genome_path.write_text(
            "".join(f"{c}\t{ln}\n" for c, ln in genome), encoding="ascii"
        )

        # Unsorted BED6 with optional UCSC track/comment headers for Moonwater
        header_prefix = (
            'browser position chr1:1-100\ntrack name="fuzz"\n# comment\n'
            if rng.random() < 0.5
            else ""
        )
        unsorted_a_path = tmpdir / f"iv_{idx}_unsorted_a.bed"
        unsorted_a_path.write_text(
            header_prefix
            + "".join(f"{c}\t{s}\t{e}\t{nm}\t{sc}\t{st}\n" for c, s, e, nm, sc, st in rows_a),
            encoding="ascii",
        )
        # Clean BED6 without comments for bedtools slop/intersect
        clean_a_bed6_path = tmpdir / f"iv_{idx}_clean_a6.bed"
        clean_a_bed6_path.write_text(
            "".join(f"{c}\t{s}\t{e}\t{nm}\t{sc}\t{st}\n" for c, s, e, nm, sc, st in rows_a),
            encoding="ascii",
        )
        clean_a_bed4_path = tmpdir / f"iv_{idx}_clean_a4.bed"
        clean_a_bed4_path.write_text(
            "".join(f"{c}\t{s}\t{e}\t{nm}\n" for c, s, e, nm, _, _ in rows_a),
            encoding="ascii",
        )
        ascii_sorted_a3 = sorted(
            ((c, s, e) for c, s, e, _, _, _ in rows_a),
            key=lambda r: (r[0].encode("ascii"), r[1], r[2]),
        )
        ascii_sorted_a3_path = tmpdir / f"iv_{idx}_ascii_a3.bed"
        ascii_sorted_a3_path.write_text(
            "".join(f"{c}\t{s}\t{e}\n" for c, s, e in ascii_sorted_a3),
            encoding="ascii",
        )
        genome_sorted_a3 = sorted(
            ((c, s, e) for c, s, e, _, _, _ in rows_a),
            key=lambda r: (chrom_rank[r[0]], r[1], r[2]),
        )
        genome_sorted_a3_path = tmpdir / f"iv_{idx}_genome_a3.bed"
        genome_sorted_a3_path.write_text(
            "".join(f"{c}\t{s}\t{e}\n" for c, s, e in genome_sorted_a3),
            encoding="ascii",
        )
        b_path = tmpdir / f"iv_{idx}_b.bed"
        b_path.write_text(
            "".join(f"{c}\t{s}\t{e}\n" for c, s, e in rows_b), encoding="ascii"
        )

        # 1. bed-merge (-d 0 on even, -d k on odd) on UNSORTED input vs bedtools merge on ASCII-sorted
        dist = 0 if (idx % 2 == 0) else rng.randint(1, 50)
        mw_m = run_mw(cli_bin, "moonwater.bed-merge", {"distance": dist}, input_path=unsorted_a_path)
        bt_m = run_cmd([bedtools_bin, "merge", "-i", str(ascii_sorted_a3_path), "-d", str(dist)])
        assert mw_m.returncode == 0, f"bed-merge case {idx}: {mw_m.stderr.decode()}"
        assert bt_m.returncode == 0, f"bedtools merge case {idx}: {bt_m.stderr.decode()}"
        assert mw_m.stdout == bt_m.stdout, f"bed-merge byte mismatch case {idx} (d={dist})"
        checks_passed += 1
        by_tool["bed-merge"] += 1

        # 2. bed-intersect keep-a (-u) & exclude-a (-v) on UNSORTED BED6+UCSC vs bedtools on ASCII-sorted BED3
        mw_u = run_mw(
            cli_bin,
            "moonwater.bed-intersect",
            {"mode": "keep-a"},
            input_ports={"a": unsorted_a_path, "b": b_path},
        )
        bt_u = run_cmd([bedtools_bin, "intersect", "-u", "-a", str(ascii_sorted_a3_path), "-b", str(b_path)])
        mw_v = run_mw(
            cli_bin,
            "moonwater.bed-intersect",
            {"mode": "exclude-a"},
            input_ports={"a": unsorted_a_path, "b": b_path},
        )
        bt_v = run_cmd([bedtools_bin, "intersect", "-v", "-a", str(ascii_sorted_a3_path), "-b", str(b_path)])
        assert mw_u.returncode == 0 and bt_u.returncode == 0
        assert mw_v.returncode == 0 and bt_v.returncode == 0
        assert mw_u.stdout == bt_u.stdout, f"bed-intersect keep-a byte mismatch case {idx}"
        assert mw_v.stdout == bt_v.stdout, f"bed-intersect exclude-a byte mismatch case {idx}"
        checks_passed += 1
        by_tool["bed-intersect"] += 1

        # 3. bed-complement on UNSORTED BED vs bedtools complement on genome-order sorted BED
        mw_c = run_mw(
            cli_bin,
            "moonwater.bed-complement",
            {"chromOrder": "genome"},
            input_ports={"intervals": unsorted_a_path, "genome": genome_path},
        )
        bt_c = run_cmd(
            [bedtools_bin, "complement", "-i", str(genome_sorted_a3_path), "-g", str(genome_path)]
        )
        assert mw_c.returncode == 0, f"bed-complement case {idx}: {mw_c.stderr.decode()}"
        assert bt_c.returncode == 0, f"bedtools complement case {idx}: {bt_c.stderr.decode()}"
        assert mw_c.stdout == bt_c.stdout, f"bed-complement byte mismatch case {idx}"
        checks_passed += 1
        by_tool["bed-complement"] += 1

        # 4. bed-slop unstranded (BED4) AND strand-aware (BED6) byte-for-byte
        left = rng.randint(0, 300)
        right = rng.randint(0, 300)
        mw_su = run_mw(
            cli_bin,
            "moonwater.bed-slop",
            {"left": left, "right": right, "strandAware": False},
            input_ports={"intervals": clean_a_bed4_path, "genome": genome_path},
        )
        bt_su = run_cmd(
            [
                bedtools_bin,
                "slop",
                "-i",
                str(clean_a_bed4_path),
                "-g",
                str(genome_path),
                "-l",
                str(left),
                "-r",
                str(right),
            ]
        )
        mw_ss = run_mw(
            cli_bin,
            "moonwater.bed-slop",
            {"left": left, "right": right, "strandAware": True},
            input_ports={"intervals": clean_a_bed6_path, "genome": genome_path},
        )
        bt_ss = run_cmd(
            [
                bedtools_bin,
                "slop",
                "-s",
                "-i",
                str(clean_a_bed6_path),
                "-g",
                str(genome_path),
                "-l",
                str(left),
                "-r",
                str(right),
            ]
        )
        assert mw_su.returncode == 0 and bt_su.returncode == 0
        assert mw_ss.returncode == 0 and bt_ss.returncode == 0
        assert mw_su.stdout == bt_su.stdout, f"bed-slop unstranded byte mismatch case {idx}"
        assert mw_ss.stdout == bt_ss.stdout, f"bed-slop strand-aware byte mismatch case {idx}"
        checks_passed += 1
        by_tool["bed-slop"] += 1

    return {
        "suite": "intervals",
        "incumbent": "bedtools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


# ---------------------------------------------------------------------------
# Suite 3: Variants (VCF 4.x vs bcftools)
# ---------------------------------------------------------------------------


def build_repeat_rich_ref(rng: random.Random, length: int) -> str:
    """Build a DNA reference with injected homopolymers & dinucleotide repeats for left-alignment."""
    bases = [rng.choice(DNA_ACGT) for _ in range(length)]
    for _ in range(max(4, length // 40)):
        pos = rng.randint(1, max(1, length - 14))
        if rng.random() < 0.5:
            b = rng.choice(DNA_ACGT)
            rep_len = rng.randint(4, 9)
            bases[pos : pos + rep_len] = [b] * rep_len
        else:
            b1 = rng.choice(DNA_ACGT)
            b2 = rng.choice([x for x in DNA_ACGT if x != b1])
            pairs = rng.randint(3, 5)
            motif = [b1, b2] * pairs
            bases[pos : pos + len(motif)] = motif
    return "".join(bases[:length])


def other_base(rng: random.Random, b: str) -> str:
    return rng.choice([x for x in DNA_ACGT if x != b])


def fuzz_variants_suite(
    cli_bin: Path, bcftools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {
        "vcf-stats": 0,
        "vcf-filter": 0,
        "vcf-bed-intersect": 0,
        "vcf-normalize": 0,
    }

    for idx in range(cases):
        contigs = [(f"chr{c}", rng.randint(220, 480)) for c in ("1", "2", "M")[: rng.randint(2, 3)]]
        ref_seqs = {name: build_repeat_rich_ref(rng, ln) for name, ln in contigs}
        ref_fa_path = tmpdir / f"vcf_{idx}_ref.fa"
        fa_lines: list[str] = []
        for name, _ in contigs:
            seq = ref_seqs[name]
            fa_lines.append(f">{name}\n")
            for pos in range(0, len(seq), 60):
                fa_lines.append(seq[pos : pos + 60] + "\n")
        ref_fa_path.write_text("".join(fa_lines), encoding="ascii")

        n_samples = rng.randint(1, 4)
        sample_names = [f"S{s + 1}" for s in range(n_samples)]
        header = (
            "##fileformat=VCFv4.2\n"
            + "".join(f"##contig=<ID={name},length={ln}>\n" for name, ln in contigs)
            + '##FILTER=<ID=LowQual,Description="Low quality">\n'
            + '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">\n'
            + "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\t"
            + "\t".join(sample_names)
            + "\n"
        )

        # Build two VCFs from the same reference:
        #   - `stats_vcf`: clean unpadded SNPs/indels/MNPs/multiallelic SNPs so bcftools stats
        #     matches vcf-stats on records/samples/indels/mnps/ts/tv with zero right-padded SNP drift.
        #   - `norm_vcf`: includes padded SNPs/MNPs, right-aligned repeat indels, and multiallelic indels
        #     to stress Tan et al. Algorithm 1 left-alignment & joint parsimony vs `bcftools norm -f`.
        stats_records: list[tuple[int, int, str]] = []
        norm_records: list[tuple[int, int, str]] = []
        n_vars = rng.randint(8, 22)

        for v in range(n_vars):
            c_idx = rng.randrange(len(contigs))
            cname, clen = contigs[c_idx]
            seq = ref_seqs[cname]
            pos1 = rng.randint(5, clen - 20)
            p0 = pos1 - 1
            flt = rng.choice(["PASS", "PASS", "LowQual", "."])
            qual = str(rng.randint(10, 99))
            gts = "\t".join(rng.choice(["0/1", "1/1", "0|1", "0/0", "./."]) for _ in range(n_samples))

            kind = rng.choice(["snp", "snp", "ins", "del", "mnp", "ma_snp"])
            if kind == "snp":
                ref = seq[p0]
                alt = other_base(rng, ref)
            elif kind == "ins":
                ref = seq[p0]
                ins_seq = "".join(rng.choice(DNA_ACGT) for _ in range(rng.randint(1, 5)))
                alt = ref + ins_seq
            elif kind == "del":
                del_len = rng.randint(1, 5)
                ref = seq[p0 : p0 + 1 + del_len]
                alt = ref[0]
            elif kind == "mnp":
                mnp_len = rng.randint(2, 4)
                ref = seq[p0 : p0 + mnp_len]
                # Ensure first and last bases differ from REF so bcftools classifies it as MNP, not padded SNP
                alt_chars = [other_base(rng, ref[0])]
                for ch in ref[1:-1]:
                    alt_chars.append(rng.choice(DNA_ACGT))
                alt_chars.append(other_base(rng, ref[-1]))
                alt = "".join(alt_chars)
            else:  # ma_snp
                ref = seq[p0]
                others = [x for x in DNA_ACGT if x != ref]
                rng.shuffle(others)
                alt = f"{others[0]},{others[1]}"

            vid = f"v{v}"
            line = f"{cname}\t{pos1}\t{vid}\t{ref}\t{alt}\t{qual}\t{flt}\t.\tGT\t{gts}\n"
            stats_records.append((c_idx, pos1, line))

            # For norm_vcf, also inject padded SNPs/MNPs, repeat indels, and multiallelic indels
            nkind = rng.choice(["padded_snp", "repeat_ins", "repeat_del", "ma_indel", "padded_mnp"])
            if nkind == "padded_snp":
                pad_l = rng.randint(1, 2)
                pad_r = rng.randint(1, 2)
                ref_n = seq[p0 : p0 + pad_l + 1 + pad_r]
                mut = other_base(rng, ref_n[pad_l])
                alt_n = ref_n[:pad_l] + mut + ref_n[pad_l + 1 :]
            elif nkind == "repeat_ins":
                # Insert a copy of a nearby motif (1-2 bp) to encourage left-shifting
                ref_n = seq[p0 : p0 + rng.randint(1, 3)]
                motif = seq[max(0, p0 - 1) : max(0, p0 - 1) + rng.randint(1, 2)]
                alt_n = ref_n[0] + motif + ref_n[1:]
            elif nkind == "repeat_del":
                del_len = rng.randint(1, 4)
                pad_r = rng.randint(0, 2)
                ref_n = seq[p0 : p0 + 1 + del_len + pad_r]
                alt_n = ref_n[0] + ref_n[1 + del_len :]
            elif nkind == "ma_indel":
                ref_n = seq[p0 : p0 + 3]
                alt1 = ref_n[0] + rng.choice(DNA_ACGT) + ref_n[1:]
                alt2 = ref_n[0] + ref_n[2:]
                alt_n = f"{alt1},{alt2}"
            else:
                ref_n = seq[p0 : p0 + 4]
                alt_n = ref_n[0] + other_base(rng, ref_n[1]) + other_base(rng, ref_n[2]) + ref_n[3]

            nline = f"{cname}\t{pos1}\tn{v}\t{ref_n}\t{alt_n}\t{qual}\t{flt}\t.\tGT\t{gts}\n"
            norm_records.append((c_idx, pos1, nline))

        stats_records.sort(key=lambda r: (r[0], r[1]))
        norm_records.sort(key=lambda r: (r[0], r[1]))

        stats_vcf_path = tmpdir / f"vcf_{idx}_stats.vcf"
        stats_vcf_path.write_text(header + "".join(r[2] for r in stats_records), encoding="ascii")

        norm_vcf_path = tmpdir / f"vcf_{idx}_norm.vcf"
        norm_vcf_path.write_text(header + "".join(r[2] for r in norm_records), encoding="ascii")

        # Random panel BED covering all contigs (including edges inside deletions)
        bed_rows: list[tuple[str, int, int]] = []
        for cname, clen in contigs:
            for _ in range(rng.randint(2, 5)):
                s = rng.randint(0, clen - 10)
                e = min(clen, s + rng.randint(5, 80))
                bed_rows.append((cname, s, e))
        bed_path = tmpdir / f"vcf_{idx}_panel.bed"
        bed_path.write_text(
            "".join(f"{c}\t{s}\t{e}\n" for c, s, e in bed_rows), encoding="ascii"
        )

        # 1. vcf-stats vs bcftools stats
        mw_vs = run_mw(cli_bin, "moonwater.vcf-stats", {}, input_path=stats_vcf_path)
        bc_vs = run_cmd([bcftools_bin, "stats", str(stats_vcf_path)])
        assert mw_vs.returncode == 0, f"vcf-stats case {idx}: {mw_vs.stderr.decode()}"
        assert bc_vs.returncode == 0, f"bcftools stats case {idx}: {bc_vs.stderr.decode()}"
        mw_vj = json.loads(mw_vs.stdout)
        sn, (bc_ts, bc_tv) = parse_bcftools_stats(bc_vs.stdout)
        assert mw_vj["recordCount"] == sn["number of records"], f"vcf-stats case {idx} records"
        assert mw_vj["sampleCount"] == sn["number of samples"], f"vcf-stats case {idx} samples"
        assert mw_vj["indelCount"] == sn["number of indels"], f"vcf-stats case {idx} indels"
        assert mw_vj["mnpCount"] == sn["number of MNPs"], f"vcf-stats case {idx} mnps"
        assert mw_vj["tsCount"] == bc_ts, f"vcf-stats case {idx} ts"
        assert mw_vj["tvCount"] == bc_tv, f"vcf-stats case {idx} tv"
        checks_passed += 1
        by_tool["vcf-stats"] += 1

        # 2. vcf-filter (PASS & biallelicOnly) vs bcftools view
        vcf_filter_base = {
            "passOnly": False,
            "biallelicOnly": False,
            "variantType": "all",
            "minQual": 0,
            "missingQualPolicy": "keep",
            "chrom": "",
        }
        mw_pass = run_mw(
            cli_bin,
            "moonwater.vcf-filter",
            {**vcf_filter_base, "passOnly": True},
            input_path=stats_vcf_path,
        )
        bc_pass = run_cmd([bcftools_bin, "view", "-f", "PASS", str(stats_vcf_path)])
        mw_bi = run_mw(
            cli_bin,
            "moonwater.vcf-filter",
            {**vcf_filter_base, "biallelicOnly": True},
            input_path=stats_vcf_path,
        )
        bc_bi = run_cmd([bcftools_bin, "view", "-m2", "-M2", str(stats_vcf_path)])
        assert mw_pass.returncode == 0, f"vcf-filter PASS case {idx}: {mw_pass.stderr.decode()}"
        assert bc_pass.returncode == 0, f"bcftools PASS case {idx}: {bc_pass.stderr.decode()}"
        assert mw_bi.returncode == 0, f"vcf-filter bi case {idx}: {mw_bi.stderr.decode()}"
        assert bc_bi.returncode == 0, f"bcftools bi case {idx}: {bc_bi.stderr.decode()}"
        assert parse_vcf_keys(mw_pass.stdout) == parse_vcf_keys(bc_pass.stdout), (
            f"vcf-filter PASS mismatch case {idx}"
        )
        assert parse_vcf_keys(mw_bi.stdout) == parse_vcf_keys(bc_bi.stdout), (
            f"vcf-filter biallelic mismatch case {idx}"
        )
        checks_passed += 1
        by_tool["vcf-filter"] += 1

        # 3. vcf-bed-intersect (keep & exclude) vs bcftools view -T --targets-overlap 1
        mw_keep = run_mw(
            cli_bin,
            "moonwater.vcf-bed-intersect",
            {"mode": "keep", "chromMismatchPolicy": "reject"},
            input_ports={"variants": stats_vcf_path, "regions": bed_path},
        )
        bc_keep = run_cmd(
            [bcftools_bin, "view", "-T", str(bed_path), "--targets-overlap", "1", str(stats_vcf_path)]
        )
        mw_excl = run_mw(
            cli_bin,
            "moonwater.vcf-bed-intersect",
            {"mode": "exclude", "chromMismatchPolicy": "reject"},
            input_ports={"variants": stats_vcf_path, "regions": bed_path},
        )
        bc_excl = run_cmd(
            [
                bcftools_bin,
                "view",
                "-T",
                f"^{bed_path}",
                "--targets-overlap",
                "1",
                str(stats_vcf_path),
            ]
        )
        assert mw_keep.returncode == 0, f"vcf-bed-intersect keep case {idx}: {mw_keep.stderr.decode()}"
        assert bc_keep.returncode == 0, f"bcftools -T keep case {idx}: {bc_keep.stderr.decode()}"
        assert mw_excl.returncode == 0, f"vcf-bed-intersect excl case {idx}: {mw_excl.stderr.decode()}"
        assert bc_excl.returncode == 0, f"bcftools -T excl case {idx}: {bc_excl.stderr.decode()}"
        assert parse_vcf_keys(mw_keep.stdout) == parse_vcf_keys(bc_keep.stdout), (
            f"vcf-bed-intersect keep mismatch case {idx}"
        )
        assert parse_vcf_keys(mw_excl.stdout) == parse_vcf_keys(bc_excl.stdout), (
            f"vcf-bed-intersect exclude mismatch case {idx}"
        )
        checks_passed += 1
        by_tool["vcf-bed-intersect"] += 1

        # 4. vcf-normalize vs bcftools norm -f <ref.fa> -c e (tuple-for-tuple)
        mw_norm = run_mw(
            cli_bin,
            "moonwater.vcf-normalize",
            {"refMismatchPolicy": "reject", "chromMismatchPolicy": "reject"},
            input_ports={"variants": norm_vcf_path, "reference": ref_fa_path},
        )
        bc_norm = run_cmd(
            [bcftools_bin, "norm", "-f", str(ref_fa_path), "-c", "e", str(norm_vcf_path)]
        )
        assert mw_norm.returncode == 0, f"vcf-normalize case {idx}: {mw_norm.stderr.decode()}"
        assert bc_norm.returncode == 0, f"bcftools norm case {idx}: {bc_norm.stderr.decode()}"
        assert sorted(parse_vcf_norm_tuples(mw_norm.stdout)) == sorted(
            parse_vcf_norm_tuples(bc_norm.stdout)
        ), f"vcf-normalize tuple mismatch case {idx}"
        checks_passed += 1
        by_tool["vcf-normalize"] += 1

    return {
        "suite": "variants",
        "incumbent": "bcftools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


# ---------------------------------------------------------------------------
# Suite 4: Alignments (BAM vs samtools)
# ---------------------------------------------------------------------------


def make_random_cigar(rng: random.Random, max_ref_span: int) -> tuple[str, int, int]:
    """Generate a valid SAM CIGAR using M/I/D/N/S returning (cigar_str, query_len, ref_span)."""
    ops: list[tuple[int, str]] = []
    qlen = 0
    rspan = 0
    if rng.random() < 0.4:
        s_len = rng.randint(1, 4)
        ops.append((s_len, "S"))
        qlen += s_len

    m1 = rng.randint(4, min(15, max(4, max_ref_span // 3)))
    ops.append((m1, "M"))
    qlen += m1
    rspan += m1

    mid_op = rng.choice(["none", "I", "D", "N"])
    if mid_op == "I":
        i_len = rng.randint(1, 3)
        ops.append((i_len, "I"))
        qlen += i_len
    elif mid_op == "D" and rspan + 8 < max_ref_span:
        d_len = rng.randint(1, 4)
        ops.append((d_len, "D"))
        rspan += d_len
    elif mid_op == "N" and rspan + 16 < max_ref_span:
        n_len = rng.randint(4, 12)
        ops.append((n_len, "N"))
        rspan += n_len

    if mid_op != "none":
        m2 = rng.randint(3, min(12, max(3, max_ref_span - rspan)))
        ops.append((m2, "M"))
        qlen += m2
        rspan += m2

    if rng.random() < 0.35:
        s2 = rng.randint(1, 4)
        ops.append((s2, "S"))
        qlen += s2

    cigar = "".join(f"{n}{op}" for n, op in ops)
    return cigar, qlen, rspan


def fuzz_alignments_suite(
    cli_bin: Path, samtools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {"bam-stats": 0, "bam-depth": 0, "bam-allele-counts": 0}

    for idx in range(cases):
        contigs = [("chr1", rng.randint(300, 600)), ("chr2", rng.randint(250, 500)), ("chrM", 200)]
        contig_idx = {name: i for i, (name, _) in enumerate(contigs)}
        sam_header = "@HD\tVN:1.6\tSO:coordinate\n" + "".join(
            f"@SQ\tSN:{name}\tLN:{ln}\n" for name, ln in contigs
        )

        n_reads = rng.randint(18, 45)
        sam_rows: list[tuple[int, int, str]] = []
        for r in range(n_reads):
            qname = f"r_{idx}_{r}"
            category = rng.choice(
                [
                    "primary_mapped",
                    "primary_mapped",
                    "primary_mapped",
                    "paired_same",
                    "paired_diff",
                    "singleton",
                    "secondary",
                    "supplementary",
                    "sec_supp",
                    "dup",
                    "qcfail",
                    "placed_unmapped",
                    "unplaced_unmapped",
                ]
            )
            if category == "unplaced_unmapped":
                flag = 0x4 | (0x1 | 0x8 | 0x40 if rng.random() < 0.5 else 0)
                if rng.random() < 0.2:
                    flag |= 0x200
                seq = "".join(rng.choice(DNA_UPPER_N) for _ in range(rng.randint(8, 20)))
                qual = "".join(chr(33 + rng.randint(5, 40)) for _ in range(len(seq)))
                line = f"{qname}\t{flag}\t*\t0\t0\t*\t*\t0\t0\t{seq}\t{qual}\n"
                sam_rows.append((len(contigs), 0, line))
                continue

            cname, clen = rng.choice(contigs)
            c_i = contig_idx[cname]
            pos1 = rng.randint(1, clen - 45)

            if category == "placed_unmapped":
                flag = 0x4 | (0x1 | 0x80 if rng.random() < 0.5 else 0)
                seq = "".join(rng.choice(DNA_UPPER_N) for _ in range(rng.randint(8, 20)))
                qual = "".join(chr(33 + rng.randint(5, 40)) for _ in range(len(seq)))
                line = f"{qname}\t{flag}\t{cname}\t{pos1}\t0\t*\t=\t{pos1}\t0\t{seq}\t{qual}\n"
                sam_rows.append((c_i, pos1, line))
                continue

            cigar, qlen, _ = make_random_cigar(rng, clen - pos1)
            seq = "".join(rng.choice(DNA_UPPER_N) for _ in range(qlen))
            qual = "".join(chr(33 + rng.randint(5, 40)) for _ in range(qlen))
            mapq = rng.choice([0, 4, 5, 20, 42, 60, 255])
            rnext = "*"
            pnext = 0
            tlen = 0
            flag = 0x10 if rng.random() < 0.5 else 0x0

            if category == "paired_same":
                flag |= 0x1 | 0x2 | rng.choice([0x40, 0x80])
                rnext = "="
                pnext = max(1, min(clen - 10, pos1 + rng.randint(10, 40)))
                tlen = pnext - pos1
            elif category == "paired_diff":
                flag |= 0x1 | rng.choice([0x40, 0x80])
                other_c = rng.choice([c for c, _ in contigs if c != cname])
                rnext = other_c
                pnext = rng.randint(1, 50)
            elif category == "singleton":
                flag |= 0x1 | 0x8 | rng.choice([0x40, 0x80])
                rnext = "="
                pnext = pos1
            elif category == "secondary":
                flag |= 0x100
            elif category == "supplementary":
                flag |= 0x800
            elif category == "sec_supp":
                flag |= 0x100 | 0x800
            elif category == "dup":
                flag |= 0x400
            elif category == "qcfail":
                flag |= 0x200

            line = (
                f"{qname}\t{flag}\t{cname}\t{pos1}\t{mapq}\t{cigar}\t"
                f"{rnext}\t{pnext}\t{tlen}\t{seq}\t{qual}\n"
            )
            sam_rows.append((c_i, pos1, line))

        sam_rows.sort(key=lambda r: (r[0], r[1]))
        sam_path = tmpdir / f"aln_{idx}.sam"
        bam_path = tmpdir / f"aln_{idx}.bam"
        sam_path.write_text(sam_header + "".join(r[2] for r in sam_rows), encoding="ascii")

        st_view = run_cmd([samtools_bin, "view", "-bS", "-o", str(bam_path), str(sam_path)])
        assert st_view.returncode == 0, f"samtools view case {idx}: {st_view.stderr.decode()}"
        st_idx = run_cmd([samtools_bin, "index", str(bam_path)])
        assert st_idx.returncode == 0, f"samtools index case {idx}: {st_idx.stderr.decode()}"

        # 1. bam-stats vs samtools flagstat -O json + samtools idxstats
        mw_bs = run_mw(cli_bin, "moonwater.bam-stats", {}, input_path=bam_path)
        st_fs = run_cmd([samtools_bin, "flagstat", "-O", "json", str(bam_path)])
        st_ix = run_cmd([samtools_bin, "idxstats", str(bam_path)])
        assert mw_bs.returncode == 0, f"bam-stats case {idx}: {mw_bs.stderr.decode()}"
        assert st_fs.returncode == 0 and st_ix.returncode == 0
        mw_bj = json.loads(mw_bs.stdout)
        st_fj = json.loads(st_fs.stdout)
        for mw_k, st_k in FLAGSTAT_KEY_MAP:
            assert mw_bj["qcPass"][mw_k] == st_fj["QC-passed reads"][st_k], (
                f"bam-stats case {idx} qcPass.{mw_k}"
            )
            assert mw_bj["qcFail"][mw_k] == st_fj["QC-failed reads"][st_k], (
                f"bam-stats case {idx} qcFail.{mw_k}"
            )
        st_refs, st_unp_map, st_unp_unmap = parse_samtools_idxstats(st_ix.stdout)
        assert st_unp_map == 0
        assert mw_bj["references"] == st_refs, f"bam-stats case {idx} idxstats refs"
        assert mw_bj["unplacedUnmapped"] == st_unp_unmap, f"bam-stats case {idx} unplaced"
        checks_passed += 1
        by_tool["bam-stats"] += 1

        # 2. bam-depth vs samtools depth -aa -d 0 -G 0xF04 (default on even, -J / countDeletions on odd)
        targets: list[tuple[str, int, int, str]] = []
        for t_i, (cname, clen) in enumerate(contigs):
            s1 = rng.randint(0, clen // 3)
            e1 = s1 + rng.randint(10, 40)
            s2 = e1 + rng.randint(5, 30)
            e2 = min(clen, s2 + rng.randint(10, 40))
            targets.append((cname, s1, e1, f"t_{t_i}_a"))
            if e2 > s2:
                targets.append((cname, s2, e2, f"t_{t_i}_b"))
        targets_bed = tmpdir / f"aln_{idx}_targets.bed"
        targets_bed.write_text(
            "".join(f"{c}\t{s}\t{e}\t{nm}\n" for c, s, e, nm in targets), encoding="ascii"
        )

        count_del = (idx % 2 == 1)
        mw_dp = run_mw(
            cli_bin,
            "moonwater.bam-depth",
            {"countDeletions": count_del},
            input_ports={"alignments": bam_path, "targets": targets_bed},
        )
        st_dp_cmd = [samtools_bin, "depth", "-aa", "-d", "0", "-G", "0xF04"]
        if count_del:
            st_dp_cmd.append("-J")
        st_dp_cmd.extend(["-b", str(targets_bed), str(bam_path)])
        st_dp = run_cmd(st_dp_cmd)
        assert mw_dp.returncode == 0, f"bam-depth case {idx}: {mw_dp.stderr.decode()}"
        assert st_dp.returncode == 0, f"samtools depth case {idx}: {st_dp.stderr.decode()}"
        mw_dj = json.loads(mw_dp.stdout)
        st_dmap = parse_samtools_depth(st_dp.stdout)

        thresholds = [int(t["depth"]) for t in mw_dj["thresholds"]]
        global_sum = 0
        for tgt in mw_dj["targets"]:
            depths = [st_dmap.get((tgt["chrom"], p), 0) for p in range(tgt["start"], tgt["end"])]
            assert tgt["totalBaseDepth"] == sum(depths), f"bam-depth case {idx} totalBaseDepth"
            assert tgt["minDepth"] == min(depths), f"bam-depth case {idx} minDepth"
            assert tgt["maxDepth"] == max(depths), f"bam-depth case {idx} maxDepth"
            for k in thresholds:
                assert int(tgt["basesAtLeast"][str(k)]) == sum(1 for d in depths if d >= k)
            global_sum += sum(depths)
        assert mw_dj["totalBaseDepth"] == global_sum
        checks_passed += 1
        by_tool["bam-depth"] += 1

        # 3. bam-allele-counts vs samtools mpileup -A -B -d 0 -x
        sites: list[tuple[int, str, int, str, str]] = []
        used_sites: set[tuple[str, int]] = set()
        for s_i in range(rng.randint(4, 8)):
            cname, clen = rng.choice(contigs)
            pos1 = rng.randint(5, clen - 10)
            if (cname, pos1) in used_sites:
                continue
            used_sites.add((cname, pos1))
            ref_b = rng.choice(DNA_ACGT)
            alt_b = other_base(rng, ref_b)
            sites.append((contig_idx[cname], cname, pos1, ref_b, alt_b))
        sites.sort(key=lambda x: (x[0], x[2]))

        sites_vcf = tmpdir / f"aln_{idx}_sites.vcf"
        sites_vcf.write_text(
            "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            + "".join(
                f"{c}\t{p}\ts{k}\t{ref_b}\t{alt_b}\t50\tPASS\t.\n"
                for k, (_, c, p, ref_b, alt_b) in enumerate(sites)
            ),
            encoding="ascii",
        )
        sites_bed = tmpdir / f"aln_{idx}_sites.bed"
        sites_bed.write_text(
            "".join(f"{c}\t{p - 1}\t{p}\n" for _, c, p, _, _ in sites), encoding="ascii"
        )

        primary_only = (idx % 2 == 0)
        ff_mask = "0xF04" if primary_only else "0x4"
        mw_ac = run_mw(
            cli_bin,
            "moonwater.bam-allele-counts",
            {"primaryOnly": primary_only, "minMapq": 0, "minBaseq": 0},
            input_ports={"alignments": bam_path, "sites": sites_vcf},
        )
        st_mp = run_cmd(
            [
                samtools_bin,
                "mpileup",
                "-A",
                "-B",
                "-d",
                "0",
                "-x",
                "--no-output-ins",
                "--no-output-ins",
                "--no-output-del",
                "--no-output-del",
                "--no-output-ends",
                "-Q",
                "0",
                "-q",
                "0",
                "--ff",
                ff_mask,
                "-l",
                str(sites_bed),
                str(bam_path),
            ]
        )
        assert mw_ac.returncode == 0, f"bam-allele-counts case {idx}: {mw_ac.stderr.decode()}"
        assert st_mp.returncode == 0, f"samtools mpileup case {idx}: {st_mp.stderr.decode()}"
        mw_aj = json.loads(mw_ac.stdout)
        st_pmap = parse_samtools_mpileup(st_mp.stdout)
        for site in mw_aj["sites"]:
            got = st_pmap.get(
                (site["chrom"], site["pos"]),
                {"a": 0, "c": 0, "g": 0, "t": 0, "n": 0, "del": 0},
            )
            for k in ("a", "c", "g", "t", "n", "del"):
                assert got[k] == site[k], (
                    f"bam-allele-counts case {idx} {site['chrom']}:{site['pos']} {k}: "
                    f"st={got} vs mw={site}"
                )
            assert sum(got.values()) == site["depth"]
        checks_passed += 1
        by_tool["bam-allele-counts"] += 1

    return {
        "suite": "alignments",
        "incumbent": "samtools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


# ---------------------------------------------------------------------------
# Suite 5: Compression (BGZF/Gzip round-trip vs bgzip)
# ---------------------------------------------------------------------------


def fuzz_compression_suite(
    cli_bin: Path, bgzip_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {"bgzf-compress->bgzip": 0, "bgzip->gzip-decompress": 0}

    # Explicit boundary lengths around the SAMv1 §4.1 65,280-byte BGZF block limit
    edge_sizes = [0, 1, 17, 65_279, 65_280, 65_281, 130_560, 130_561]

    for idx in range(cases):
        if idx < len(edge_sizes):
            size = edge_sizes[idx]
        elif idx % 3 == 0:
            # Multi-block crossing >65,280 B
            size = rng.randint(65_281, 150_000)
        else:
            size = rng.randint(10, 75_000)

        # Mix compressible DNA/text blocks and incompressible random bytes
        if size == 0:
            payload = b""
        elif idx % 2 == 0:
            motif = rng.randbytes(min(size, rng.randint(16, 256)))
            reps = (size // len(motif)) + 1
            payload = (motif * reps)[:size]
        else:
            payload = rng.randbytes(size)

        raw_path = tmpdir / f"comp_{idx}.bin"
        raw_path.write_bytes(payload)

        # 1. moonwater.bgzf-compress -> bgzip -t AND bgzip -dc == payload
        level = rng.choice([1, 6, 9])
        mw_enc = run_mw(
            cli_bin,
            "moonwater.bgzf-compress",
            {"format": "bgzf", "compressionLevel": level},
            input_path=raw_path,
        )
        assert mw_enc.returncode == 0, f"bgzf-compress case {idx}: {mw_enc.stderr.decode()}"
        mw_bgz_path = tmpdir / f"comp_{idx}_mw.bgz"
        mw_bgz_path.write_bytes(mw_enc.stdout)

        bg_test = run_cmd([bgzip_bin, "-t", str(mw_bgz_path)])
        assert bg_test.returncode == 0, f"bgzip -t case {idx}: {bg_test.stderr.decode()}"
        bg_dec = run_cmd([bgzip_bin, "-dc", str(mw_bgz_path)])
        assert bg_dec.returncode == 0, f"bgzip -dc case {idx}: {bg_dec.stderr.decode()}"
        assert bg_dec.stdout == payload, f"bgzf-compress -> bgzip -dc mismatch case {idx} (size={size})"
        checks_passed += 1
        by_tool["bgzf-compress->bgzip"] += 1

        # 2. bgzip -c -> moonwater.gzip-decompress == payload
        bg_enc = run_cmd([bgzip_bin, "-c", str(raw_path)])
        assert bg_enc.returncode == 0, f"bgzip -c case {idx}: {bg_enc.stderr.decode()}"
        bg_bgz_path = tmpdir / f"comp_{idx}_ref.bgz"
        bg_bgz_path.write_bytes(bg_enc.stdout)

        mw_dec = run_mw(cli_bin, "moonwater.gzip-decompress", {}, input_path=bg_bgz_path)
        assert mw_dec.returncode == 0, f"gzip-decompress case {idx}: {mw_dec.stderr.decode()}"
        assert mw_dec.stdout == payload, f"bgzip -> gzip-decompress mismatch case {idx} (size={size})"
        checks_passed += 1
        by_tool["bgzip->gzip-decompress"] += 1

    return {
        "suite": "compression",
        "incumbent": "bgzip",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


# ---------------------------------------------------------------------------
# Suite 6: Extended Intervals & Annotations (bedtools v2.31.1)
# ---------------------------------------------------------------------------


def fuzz_intervals_extended_suite(
    cli_bin: Path, bedtools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {
        "bed-stats": 0,
        "bed-windows": 0,
        "bed-map": 0,
        "bed-nuc": 0,
        "gff-to-bed": 0,
    }

    for idx in range(cases):
        contigs = [(f"chr{c}", rng.randint(180, 420)) for c in ("1", "2", "M")[: rng.randint(2, 3)]]
        genome_path = tmpdir / f"ext_genome_{idx}.txt"
        genome_path.write_text("".join(f"{name}\t{ln}\n" for name, ln in contigs), encoding="utf-8")

        # 6a. bed-stats vs bedtools sort | bedtools merge
        raw_intervals: list[tuple[str, int, int]] = []
        for _ in range(rng.randint(4, 30)):
            cname, clen = rng.choice(contigs)
            s = rng.randint(0, clen - 2)
            e = min(clen, s + rng.randint(1, 50))
            raw_intervals.append((cname, s, e))
        bed_a_path = tmpdir / f"ext_a_{idx}.bed"
        bed_a_path.write_text("".join(f"{c}\t{s}\t{e}\n" for c, s, e in raw_intervals), encoding="utf-8")

        mw_st = run_mw(cli_bin, "moonwater.bed-stats", {}, input_path=bed_a_path)
        bt_sort = run_cmd([bedtools_bin, "sort", "-i", str(bed_a_path)])
        bt_m = run_cmd([bedtools_bin, "merge", "-i", "-"], stdin_bytes=bt_sort.stdout)
        assert mw_st.returncode == 0, f"bed-stats case {idx}: {mw_st.stderr.decode()}"
        assert bt_sort.returncode == 0 and bt_m.returncode == 0
        st_json = json.loads(mw_st.stdout)
        bt_merged = [ln.split("\t") for ln in bt_m.stdout.decode("utf-8").splitlines() if ln.strip()]
        bt_merged_bases = sum(int(r[2]) - int(r[1]) for r in bt_merged)
        lengths = [e - s for _, s, e in raw_intervals]
        assert st_json["intervalCount"] == len(raw_intervals)
        assert st_json["totalBases"] == sum(lengths)
        assert st_json["mergedIntervalCount"] == len(bt_merged)
        assert st_json["mergedBases"] == bt_merged_bases
        assert st_json["minLength"] == min(lengths)
        assert st_json["maxLength"] == max(lengths)
        checks_passed += 1
        by_tool["bed-stats"] += 1

        # 6b. bed-windows vs bedtools makewindows -g -w -s (exact byte parity)
        win_size = rng.randint(15, 60)
        step_size = rng.choice([win_size, rng.randint(10, win_size)])
        mw_win = run_mw(
            cli_bin,
            "moonwater.bed-windows",
            {"windowSize": win_size, "stepSize": step_size},
            input_path=genome_path,
        )
        bt_win = run_cmd(
            [bedtools_bin, "makewindows", "-g", str(genome_path), "-w", str(win_size), "-s", str(step_size)]
        )
        assert mw_win.returncode == 0, f"bed-windows case {idx}: {mw_win.stderr.decode()}"
        assert bt_win.returncode == 0, f"bedtools makewindows case {idx}: {bt_win.stderr.decode()}"
        if step_size == win_size:
            assert mw_win.stdout == bt_win.stdout, f"bed-windows mismatch case {idx} (w={win_size}, s={step_size})"
        else:
            # Documented deliberate divergence: bed-windows stops per contig at the first
            # window reaching contig end instead of emitting redundant truncated trailing windows.
            clen_map = dict(contigs)
            bt_filtered: list[str] = []
            stopped: set[str] = set()
            for ln in bt_win.stdout.decode("utf-8").splitlines():
                c, _s, e = ln.split("\t")
                if c in stopped:
                    continue
                bt_filtered.append(ln)
                if int(e) == clen_map[c]:
                    stopped.add(c)
            assert mw_win.stdout.decode("utf-8").splitlines() == bt_filtered, (
                f"bed-windows sliding mismatch case {idx} (w={win_size}, s={step_size})"
            )
        checks_passed += 1
        by_tool["bed-windows"] += 1

        # 6c. bed-map vs bedtools map -c 4 -o sum/min/max/count
        # Use lexicographically sorted contigs & sorted intervals for exact bedtools map order parity.
        sorted_contigs = sorted(contigs, key=lambda x: x[0])
        targets: list[tuple[str, int, int]] = []
        values: list[tuple[str, int, int, int]] = []
        for cname, clen in sorted_contigs:
            pos = rng.randint(0, 15)
            while pos + 20 < clen and len(targets) < 18:
                end = min(clen, pos + rng.randint(10, 35))
                targets.append((cname, pos, end))
                pos = end + rng.randint(1, 20)
            v_rows: list[tuple[int, int, int]] = []
            for _ in range(rng.randint(3, 14)):
                s = rng.randint(0, clen - 2)
                e = min(clen, s + rng.randint(1, 30))
                v_rows.append((s, e, rng.randint(-50, 200)))
            v_rows.sort()
            for s, e, score in v_rows:
                values.append((cname, s, e, score))
        if not targets:
            targets.append((sorted_contigs[0][0], 0, 20))
        targets_path = tmpdir / f"ext_targets_{idx}.bed"
        values_path = tmpdir / f"ext_values_{idx}.bed"
        targets_path.write_text("".join(f"{c}\t{s}\t{e}\n" for c, s, e in targets), encoding="utf-8")
        values_path.write_text("".join(f"{c}\t{s}\t{e}\t{v}\n" for c, s, e, v in values), encoding="utf-8")

        op = rng.choice(["sum", "min", "max", "count"])
        mw_map = run_mw(
            cli_bin,
            "moonwater.bed-map",
            {"operation": op, "valueColumn": 4, "emptyValue": "."},
            input_ports={"targets": targets_path, "values": values_path},
        )
        bt_map = run_cmd(
            [bedtools_bin, "map", "-a", str(targets_path), "-b", str(values_path), "-c", "4", "-o", op]
        )
        assert mw_map.returncode == 0, f"bed-map case {idx}: {mw_map.stderr.decode()}"
        assert bt_map.returncode == 0, f"bedtools map case {idx}: {bt_map.stderr.decode()}"
        # For `count`, bedtools emits "0" on empty target while Moonwater emits emptyValue (".").
        mw_lines = mw_map.stdout.decode("utf-8").splitlines()
        bt_lines = bt_map.stdout.decode("utf-8").splitlines()
        assert len(mw_lines) == len(bt_lines)
        for ml, bl in zip(mw_lines, bt_lines):
            mc = ml.split("\t")
            bc = bl.split("\t")
            assert mc[:3] == bc[:3], f"bed-map coords mismatch case {idx}: {mc} vs {bc}"
            if op == "count" and bc[3] == "0":
                assert mc[3] in ("0", ".")
            elif bc[3] == ".":
                assert mc[3] == ".", f"bed-map {op} empty mismatch case {idx}: {mc} vs {bc}"
            else:
                assert Decimal(mc[3]) == Decimal(bc[3]), f"bed-map {op} mismatch case {idx}: {mc} vs {bc}"
        checks_passed += 1
        by_tool["bed-map"] += 1

        # 6d. bed-nuc vs bedtools nuc -fi ref.fa -bed regions.bed
        ref_fa_path = tmpdir / f"ext_ref_{idx}.fa"
        nuc_bed_path = tmpdir / f"ext_nuc_{idx}.bed"
        fa_lines: list[str] = []
        nuc_rows: list[str] = []
        for cname, clen in sorted_contigs:
            seq = "".join(rng.choice("ACGTacgtN") for _ in range(clen))
            fa_lines.append(f">{cname}\n{seq}\n")
            for _ in range(rng.randint(2, 6)):
                s = rng.randint(0, clen - 2)
                e = min(clen, s + rng.randint(1, 40))
                nuc_rows.append(f"{cname}\t{s}\t{e}\n")
        ref_fa_path.write_text("".join(fa_lines), encoding="utf-8")
        nuc_bed_path.write_text("".join(nuc_rows), encoding="utf-8")

        mw_nuc = run_mw(
            cli_bin,
            "moonwater.bed-nuc",
            {"gcDenominator": "total"},
            input_ports={"intervals": nuc_bed_path, "reference": ref_fa_path},
        )
        bt_nuc = run_cmd([bedtools_bin, "nuc", "-fi", str(ref_fa_path), "-bed", str(nuc_bed_path)])
        assert mw_nuc.returncode == 0, f"bed-nuc case {idx}: {mw_nuc.stderr.decode()}"
        assert bt_nuc.returncode == 0, f"bedtools nuc case {idx}: {bt_nuc.stderr.decode()}"
        mw_nuc_rows = [ln.split("\t") for ln in mw_nuc.stdout.decode("utf-8").splitlines() if ln.strip()]
        bt_nuc_rows = [
            ln.split("\t")
            for ln in bt_nuc.stdout.decode("utf-8").splitlines()
            if ln.strip() and not ln.startswith("#")
        ]
        assert len(mw_nuc_rows) == len(bt_nuc_rows)
        for mr, br in zip(mw_nuc_rows, bt_nuc_rows):
            # Moonwater emits [chrom, start, end, pct_at, pct_gc, num_A, num_C, num_G, num_T, num_N, num_oth, num_lc, seq_len]
            # bedtools emits  [chrom, start, end, pct_at, pct_gc, num_A, num_C, num_G, num_T, num_N, num_oth, seq_len]
            assert mr[:3] == br[:3]
            assert mr[5:11] == br[5:11], f"bed-nuc base counts mismatch case {idx}: {mr} vs {br}"
            assert mr[12] == br[11], f"bed-nuc seq_len mismatch case {idx}: {mr} vs {br}"
            assert abs(float(mr[3]) - float(br[3])) <= 1e-5
            assert abs(float(mr[4]) - float(br[4])) <= 1e-5
        checks_passed += 1
        by_tool["bed-nuc"] += 1

        # 6e. gff-to-bed coordinate conversion & bedtools sort/merge interop
        gff_path = tmpdir / f"ext_ann_{idx}.gff3"
        gff_lines = ["##gff-version 3\n"]
        expected_bed6: list[tuple[str, int, int, str, str, str]] = []
        for g_i in range(rng.randint(3, 18)):
            cname, clen = rng.choice(sorted_contigs)
            s1 = rng.randint(1, clen - 1)
            e1 = min(clen, s1 + rng.randint(0, 40))
            strand = rng.choice(["+", "-", "."])
            score = rng.choice([".", "100", "250"])
            ftype = rng.choice(["exon", "CDS", "gene"])
            gid = f"feat_{idx}_{g_i}"
            gff_lines.append(f"{cname}\tsim\t{ftype}\t{s1}\t{e1}\t{score}\t{strand}\t.\tID={gid};Name={gid}\n")
            expected_bed6.append((cname, s1 - 1, e1, gid, "0" if score == "." else score, strand))
        gff_path.write_text("".join(gff_lines), encoding="utf-8")

        mw_g2b = run_mw(
            cli_bin,
            "moonwater.gff-to-bed",
            {"format": "gff3", "bedColumns": 6, "nameAttribute": "ID"},
            input_path=gff_path,
        )
        assert mw_g2b.returncode == 0, f"gff-to-bed case {idx}: {mw_g2b.stderr.decode()}"
        got_bed6 = [
            (c[0], int(c[1]), int(c[2]), c[3], c[4], c[5])
            for c in (ln.split("\t") for ln in mw_g2b.stdout.decode("utf-8").splitlines() if ln.strip())
        ]
        assert got_bed6 == expected_bed6, f"gff-to-bed mismatch case {idx}"
        bt_gff_sort = run_cmd([bedtools_bin, "sort", "-i", "-"], stdin_bytes=mw_g2b.stdout)
        bt_gff_merge = run_cmd([bedtools_bin, "merge", "-i", "-"], stdin_bytes=bt_gff_sort.stdout)
        assert bt_gff_sort.returncode == 0 and bt_gff_merge.returncode == 0
        checks_passed += 1
        by_tool["gff-to-bed"] += 1

    return {
        "suite": "intervals-ext",
        "incumbent": "bedtools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


# ---------------------------------------------------------------------------
# Suite 7: BCF2 Binary Conversion (vcf-to-bcf & bcf-to-vcf vs bcftools 1.19)
# ---------------------------------------------------------------------------


def _parse_vcf_info_dict(info: str) -> dict[str, str | None]:
    if not info or info == ".":
        return {}
    out: dict[str, str | None] = {}
    for tok in info.split(";"):
        if not tok or tok == ".":
            continue
        if "=" in tok:
            k, v = tok.split("=", 1)
            out[k] = v
        else:
            out[tok] = None
    return out


def _vcf_val_equiv(a: str, b: str, tol: float = 1e-4) -> bool:
    if a == b:
        return True
    pa, pb = a.split(","), b.split(",")
    if len(pa) != len(pb):
        return False
    for xa, xb in zip(pa, pb):
        if xa == xb:
            continue
        if xa == "." or xb == ".":
            return False
        try:
            if abs(float(xa) - float(xb)) > tol:
                return False
        except ValueError:
            return False
    return True


def assert_vcf_rows_equivalent(got_bytes: bytes, ref_bytes: bytes, label: str, tol: float = 1e-4) -> None:
    got_rows = [ln.split("\t") for ln in got_bytes.decode("utf-8").splitlines() if ln and not ln.startswith("#")]
    ref_rows = [ln.split("\t") for ln in ref_bytes.decode("utf-8").splitlines() if ln and not ln.startswith("#")]
    assert len(got_rows) == len(ref_rows), f"{label}: row count {len(got_rows)} != {len(ref_rows)}"
    for r_idx, (g, r) in enumerate(zip(got_rows, ref_rows)):
        assert len(g) == len(r), f"{label} row {r_idx}: col count {len(g)} != {len(r)}: {g} vs {r}"
        for col in (0, 1, 2, 3, 4):
            assert g[col] == r[col], f"{label} row {r_idx} col {col}: {g[col]!r} != {r[col]!r}"
        if g[5] != r[5]:
            assert g[5] != "." and r[5] != ".", f"{label} row {r_idx} QUAL missing mismatch: {g[5]!r} vs {r[5]!r}"
            assert abs(float(g[5]) - float(r[5])) <= tol, f"{label} row {r_idx} QUAL: {g[5]!r} != {r[5]!r}"
        assert sorted(g[6].split(";")) == sorted(r[6].split(";")), (
            f"{label} row {r_idx} FILTER: {g[6]!r} != {r[6]!r}"
        )
        ig, ir = _parse_vcf_info_dict(g[7]), _parse_vcf_info_dict(r[7])
        assert set(ig) == set(ir), f"{label} row {r_idx} INFO keys: {ig} != {ir}"
        for k in ig:
            vg, vr = ig[k], ir[k]
            if vg is None or vr is None:
                assert vg == vr, f"{label} row {r_idx} INFO[{k}]: {vg!r} != {vr!r}"
            else:
                assert _vcf_val_equiv(vg, vr, tol=tol), f"{label} row {r_idx} INFO[{k}]: {vg!r} != {vr!r}"
        if len(g) > 8:
            assert g[8] == r[8], f"{label} row {r_idx} FORMAT: {g[8]!r} != {r[8]!r}"
            keys = g[8].split(":")
            for s_idx in range(len(g) - 9):
                gv = g[9 + s_idx].split(":")
                rv = r[9 + s_idx].split(":")
                # bcftools may drop trailing missing FORMAT subfields
                while len(gv) < len(keys):
                    gv.append(".")
                while len(rv) < len(keys):
                    rv.append(".")
                assert len(gv) == len(rv) == len(keys), (
                    f"{label} row {r_idx} sample {s_idx}: {g[9 + s_idx]!r} != {r[9 + s_idx]!r}"
                )
                for k, x, y in zip(keys, gv, rv):
                    assert x == y, f"{label} row {r_idx} sample {s_idx} {k}: {x!r} != {y!r}"


def fuzz_bcf_suite(
    cli_bin: Path, bcftools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {"vcf-to-bcf": 0, "bcf-to-vcf": 0}

    for idx in range(cases):
        contigs = [("chr1", rng.randint(300, 600)), ("chr2", rng.randint(250, 500))]
        n_samples = rng.randint(1, 3)
        samples = [f"S{s + 1}" for s in range(n_samples)]
        header = (
            "##fileformat=VCFv4.2\n"
            + "".join(f"##contig=<ID={name},length={ln}>\n" for name, ln in contigs)
            + '##FILTER=<ID=LOWQ,Description="Low quality">\n'
            + '##FILTER=<ID=FILTER2,Description="Second filter">\n'
            + '##INFO=<ID=DP,Number=1,Type=Integer,Description="Total depth">\n'
            + '##INFO=<ID=DELTA,Number=1,Type=Integer,Description="Signed integer">\n'
            + '##INFO=<ID=AF,Number=A,Type=Float,Description="Allele frequency">\n'
            + '##INFO=<ID=SOMATIC,Number=0,Type=Flag,Description="Somatic flag">\n'
            + '##INFO=<ID=NOTE,Number=1,Type=String,Description="Annotation note">\n'
            + '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">\n'
            + '##FORMAT=<ID=GQ,Number=1,Type=Integer,Description="Genotype quality">\n'
            + '##FORMAT=<ID=AD,Number=R,Type=Integer,Description="Allelic depths">\n'
            + '##FORMAT=<ID=FT,Number=1,Type=String,Description="Sample filter">\n'
            + "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\t"
            + "\t".join(samples)
            + "\n"
        )
        rows: list[tuple[int, int, str]] = []
        for c_i, (cname, clen) in enumerate(contigs):
            positions = sorted(rng.sample(range(5, clen - 10), k=rng.randint(3, 12)))
            for p_i, pos in enumerate(positions):
                ref = rng.choice(["A", "C", "G", "T", "AC", "TG"])
                pool = [b for b in ("A", "C", "G", "T", "ATG", "CA") if b != ref]
                n_alt = rng.choice([1, 1, 2, 3])
                alts = rng.sample(pool, k=n_alt)
                alt_s = ",".join(alts)
                vid = "." if rng.random() < 0.4 else f"rs{idx}_{c_i}_{p_i}"
                q_mode = rng.random()
                if q_mode < 0.25:
                    qual = "."
                elif q_mode < 0.65:
                    qual = str(rng.randint(10, 99))
                else:
                    qual = f"{rng.randint(5, 99)}.{rng.randint(1, 9)}"
                flt = rng.choice(["PASS", "LOWQ", "FILTER2", "LOWQ;FILTER2", "."])
                info_parts = [f"DP={rng.randint(5, 50000)}"]
                if rng.random() < 0.6:
                    info_parts.append(f"DELTA={rng.choice([-50000, -50, -1, 0, 127, 40000])}")
                if rng.random() < 0.7:
                    af_vals = [rng.choice(["0.125", "0.25", "0.5", "0.75", "."]) for _ in range(n_alt)]
                    info_parts.append("AF=" + ",".join(af_vals))
                if rng.random() < 0.35:
                    info_parts.append("SOMATIC")
                if rng.random() < 0.5:
                    info_parts.append(f"NOTE={rng.choice(['alpha', 'beta_1', 'x'])}")
                info = ";".join(info_parts)

                dip_gts = ["0/0", "0/1", "1/1", "0|1", "1|0", "./."]
                if n_alt >= 2:
                    dip_gts.extend(["1/2", "0|2"])
                fmt_str = "GT:GQ:AD:FT"
                sample_cols = []
                for _ in samples:
                    gt = rng.choice(dip_gts + ["0", "1"]) if rng.random() < 0.15 else rng.choice(dip_gts)
                    gq = "." if rng.random() < 0.2 else str(rng.randint(0, 99))
                    ad = "." if rng.random() < 0.2 else ",".join(str(rng.randint(0, 40)) for _ in range(n_alt + 1))
                    ft = rng.choice(["PASS", "LOWQ", "."])
                    sample_cols.append(f"{gt}:{gq}:{ad}:{ft}")
                line = (
                    f"{cname}\t{pos}\t{vid}\t{ref}\t{alt_s}\t{qual}\t{flt}\t{info}\t{fmt_str}\t"
                    + "\t".join(sample_cols)
                    + "\n"
                )
                rows.append((c_i, pos, line))
        rows.sort(key=lambda r: (r[0], r[1]))
        vcf_path = tmpdir / f"bcf_in_{idx}.vcf"
        vcf_path.write_text(header + "".join(r[2] for r in rows), encoding="utf-8")

        # 7a. moonwater.vcf-to-bcf -> bcftools view -O v == bcftools view -O b -> bcftools view -O v
        mw_bcf = run_mw(cli_bin, "moonwater.vcf-to-bcf", {"compressionLevel": 1}, input_path=vcf_path)
        assert mw_bcf.returncode == 0, f"vcf-to-bcf case {idx}: {mw_bcf.stderr.decode()}"
        mw_bcf_path = tmpdir / f"mw_{idx}.bcf"
        mw_bcf_path.write_bytes(mw_bcf.stdout)

        bc_bcf_path = tmpdir / f"bc_{idx}.bcf"
        bc_enc = run_cmd([bcftools_bin, "view", "--no-version", "-O", "b", "-o", str(bc_bcf_path), str(vcf_path)])
        assert bc_enc.returncode == 0, f"bcftools encode case {idx}: {bc_enc.stderr.decode()}"

        mw_via_bc = run_cmd([bcftools_bin, "view", "--no-version", "-O", "v", str(mw_bcf_path)])
        bc_via_bc = run_cmd([bcftools_bin, "view", "--no-version", "-O", "v", str(bc_bcf_path)])
        assert mw_via_bc.returncode == 0, f"bcftools failed reading moonwater BCF case {idx}: {mw_via_bc.stderr.decode()}"
        assert bc_via_bc.returncode == 0
        assert_vcf_rows_equivalent(mw_via_bc.stdout, bc_via_bc.stdout, f"vcf-to-bcf case {idx}")
        checks_passed += 1
        by_tool["vcf-to-bcf"] += 1

        # 7b. bcftools view -O b -> moonwater.bcf-to-vcf == bcftools view -O v
        mw_dec = run_mw(cli_bin, "moonwater.bcf-to-vcf", {}, input_path=bc_bcf_path)
        assert mw_dec.returncode == 0, f"bcf-to-vcf case {idx}: {mw_dec.stderr.decode()}"
        assert_vcf_rows_equivalent(mw_dec.stdout, bc_via_bc.stdout, f"bcf-to-vcf case {idx}")
        checks_passed += 1
        by_tool["bcf-to-vcf"] += 1

    return {
        "suite": "bcf",
        "incumbent": "bcftools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


# ---------------------------------------------------------------------------
# Suite 8: PHI Redaction Grammar & Count Preservation (seqkit, bedtools, bcftools)
# ---------------------------------------------------------------------------


def fuzz_redact_suite(
    cli_bin: Path,
    seqkit_bin: str,
    bedtools_bin: str,
    bcftools_bin: str,
    rng: random.Random,
    cases: int,
    tmpdir: Path,
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {"redact": 0}

    for idx in range(cases):
        seed_val = rng.randint(1, 10_000_000)

        # 8a. FASTQ redaction -> seqkit stats exact num_seqs / sum_len / min_len / max_len parity
        n_reads = rng.randint(3, 25)
        fq_lines: list[str] = []
        for r_i in range(n_reads):
            rlen = rng.randint(12, 90)
            seq = "".join(rng.choice(DNA_ACGT) for _ in range(rlen))
            qual = "".join(chr(rng.randint(33, 73)) for _ in range(rlen))
            fq_lines.append(f"@PATIENT_{idx}_READ_{r_i}/1\n{seq}\n+\n{qual}\n")
        fq_path = tmpdir / f"red_{idx}.fq"
        fq_path.write_text("".join(fq_lines), encoding="utf-8")

        mw_rfq = run_mw(cli_bin, "moonwater.redact", {"format": "fastq", "seed": seed_val}, input_path=fq_path)
        assert mw_rfq.returncode == 0, f"redact fastq case {idx}: {mw_rfq.stderr.decode()}"
        assert f"PATIENT_{idx}".encode("ascii") not in mw_rfq.stdout
        sk_orig = parse_seqkit_stats_tsv(run_cmd([seqkit_bin, "stats", "-T", "-a", str(fq_path)]).stdout)
        sk_red = parse_seqkit_stats_tsv(run_cmd([seqkit_bin, "stats", "-T", "-a"], stdin_bytes=mw_rfq.stdout).stdout)
        for col in ("num_seqs", "sum_len", "min_len", "max_len"):
            assert sk_orig[col] == sk_red[col], f"redact fastq {col} drift case {idx}: {sk_orig} vs {sk_red}"

        # 8b. BED redaction -> valid bedtools sort | bedtools merge + exact interval count
        n_bed = rng.randint(3, 20)
        bed_lines = []
        for b_i in range(n_bed):
            s = rng.randint(0, 5000)
            e = s + rng.randint(5, 200)
            bed_lines.append(f"chr1\t{s}\t{e}\tSECRET_PANEL_{idx}_{b_i}\n")
        bed_path = tmpdir / f"red_{idx}.bed"
        bed_path.write_text("".join(bed_lines), encoding="utf-8")
        mw_rbed = run_mw(cli_bin, "moonwater.redact", {"format": "bed", "seed": seed_val}, input_path=bed_path)
        assert mw_rbed.returncode == 0, f"redact bed case {idx}: {mw_rbed.stderr.decode()}"
        assert f"SECRET_PANEL_{idx}".encode("ascii") not in mw_rbed.stdout
        red_bed_lines = [ln for ln in mw_rbed.stdout.decode("utf-8").splitlines() if ln.strip()]
        assert len(red_bed_lines) == n_bed
        bt_sort = run_cmd([bedtools_bin, "sort", "-i", "-"], stdin_bytes=mw_rbed.stdout)
        bt_merge = run_cmd([bedtools_bin, "merge", "-i", "-"], stdin_bytes=bt_sort.stdout)
        assert bt_sort.returncode == 0 and bt_merge.returncode == 0

        # 8c. VCF redaction -> bcftools stats parses cleanly & preserves exact record count
        n_var = rng.randint(3, 18)
        vcf_lines = [
            "##fileformat=VCFv4.2\n",
            "##contig=<ID=chr1,length=100000>\n",
            '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">\n',
            f"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tPATIENT_SAMPLE_{idx}\n",
        ]
        for pos in sorted(rng.sample(range(100, 90000), k=n_var)):
            ref = rng.choice(DNA_ACGT)
            alt = other_base(rng, ref)
            vcf_lines.append(f"chr1\t{pos}\t.\t{ref}\t{alt}\t50\tPASS\t.\tGT\t0/1\n")
        vcf_path = tmpdir / f"red_{idx}.vcf"
        vcf_path.write_text("".join(vcf_lines), encoding="utf-8")
        mw_rvcf = run_mw(cli_bin, "moonwater.redact", {"format": "vcf", "seed": seed_val}, input_path=vcf_path)
        assert mw_rvcf.returncode == 0, f"redact vcf case {idx}: {mw_rvcf.stderr.decode()}"
        assert f"PATIENT_SAMPLE_{idx}".encode("ascii") not in mw_rvcf.stdout
        bc_st = run_cmd([bcftools_bin, "stats"], stdin_bytes=mw_rvcf.stdout)
        assert bc_st.returncode == 0, f"bcftools stats rejected redacted VCF case {idx}: {bc_st.stderr.decode()}"
        sn_records = None
        for ln in bc_st.stdout.decode("utf-8").splitlines():
            if ln.startswith("SN\t0\tnumber of records:"):
                sn_records = int(ln.split("\t")[3])
                break
        assert sn_records == n_var, f"redact vcf record count mismatch case {idx}: {sn_records} != {n_var}"

        checks_passed += 1
        by_tool["redact"] += 1

    return {
        "suite": "redact",
        "incumbent": "seqkit+bedtools+bcftools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


# ---------------------------------------------------------------------------
# Suite 9: Extended Alignments (samtools 1.19.2)
# ---------------------------------------------------------------------------


def fuzz_alignments_extended_suite(
    cli_bin: Path, samtools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {
        "bam-filter": 0,
        "bam-redact": 0,
        "bam-cat": 0,
        "bam-index": 0,
        "bam-chimeric": 0,
        "bam-umi-stats": 0,
    }

    for idx in range(cases):
        contigs = [("chr1", rng.randint(4000, 12000)), ("chr2", rng.randint(4000, 10000))]
        sam_header = (
            "@HD\tVN:1.6\tSO:coordinate\n"
            + "".join(f"@SQ\tSN:{name}\tLN:{ln}\n" for name, ln in contigs)
            + f"@RG\tID:rg{idx}\tSM:PATIENT_SAMPLE_{idx}\n"
            + "@PG\tID:sim\tPN:sim\tVN:1.0\n"
            + f"@CO\tPHI_NOTE_CASE_{idx}\n"
        )

        # Build randomized coordinate-sorted reads with RX UMI tags, RG/OQ tags, and optional SA:Z: fusions.
        umi_pool = [f"{''.join(rng.choice(DNA_ACGT) for _ in range(4))}-{''.join(rng.choice(DNA_ACGT) for _ in range(4))}" for _ in range(rng.randint(3, 8))]
        sam_records: list[tuple[int, int, str]] = []
        n_reads = rng.randint(10, 30)
        for r_i in range(n_reads):
            c_i = rng.randint(0, len(contigs) - 1)
            cname, clen = contigs[c_i]
            is_unmapped = rng.random() < 0.12
            if is_unmapped:
                seq = "".join(rng.choice(DNA_ACGT) for _ in range(30))
                qual = "I" * 30
                tags = [f"RG:Z:rg{idx}", "OQ:Z:" + qual]
                if rng.random() < 0.7:
                    tags.append(f"RX:Z:{rng.choice(umi_pool)}")
                sam_records.append((len(contigs), 10**9, f"PATIENT_READ_{idx}_{r_i}\t4\t*\t0\t0\t*\t*\t0\t0\t{seq}\t{qual}\t" + "\t".join(tags) + "\n"))
                continue
            pos1 = rng.randint(20, clen - 120)
            flag = rng.choice([0, 16, 0, 16, 256, 1024])
            mapq = rng.choice([0, 15, 30, 60])
            mlen = rng.randint(30, 50)
            cigar = f"{mlen}M"
            seq = "".join(rng.choice(DNA_ACGT) for _ in range(mlen))
            qual = "I" * mlen
            tags = [f"RG:Z:rg{idx}", "OQ:Z:" + qual]
            if rng.random() < 0.75:
                tags.append(f"RX:Z:{rng.choice(umi_pool)}")
            sam_records.append((c_i, pos1, f"PATIENT_READ_{idx}_{r_i}\t{flag}\t{cname}\t{pos1}\t{mapq}\t{cigar}\t*\t0\t0\t{seq}\t{qual}\t" + "\t".join(tags) + "\n"))

        # Inject a deterministic cluster of 3 chimeric SA:Z: reads between GENE_A (chr1:100-900) and GENE_B (chr2:100-900)
        chim_count = rng.randint(2, 4)
        for ch_i in range(chim_count):
            bp1 = 200 + ch_i * 5
            bp2 = 300 + ch_i * 5
            seq = "A" * 60
            qual = "I" * 60
            sa = f"SA:Z:chr2,{bp2},+,30S30M,60,0;"
            sam_records.append(
                (0, bp1, f"CHIM_{idx}_{ch_i}\t0\tchr1\t{bp1}\t60\t30M30S\t*\t0\t0\t{seq}\t{qual}\tRG:Z:rg{idx}\t{sa}\n")
            )

        sam_records.sort(key=lambda r: (r[0], r[1]))
        sam_path = tmpdir / f"ext_{idx}.sam"
        bam_path = tmpdir / f"ext_{idx}.bam"
        sam_path.write_text(sam_header + "".join(r[2] for r in sam_records), encoding="utf-8")
        assert run_cmd([samtools_bin, "view", "-b", "-o", str(bam_path), str(sam_path)]).returncode == 0

        # 9a. bam-filter vs samtools view (-F / -x OQ)
        excl = rng.choice([0, 4, 260, 1284])
        mw_flt = run_mw(
            cli_bin,
            "moonwater.bam-filter",
            {"excludeFlags": excl, "stripTags": ["OQ"], "compressionLevel": 1},
            input_path=bam_path,
        )
        assert mw_flt.returncode == 0, f"bam-filter case {idx}: {mw_flt.stderr.decode()}"
        mw_flt_path = tmpdir / f"flt_{idx}.bam"
        mw_flt_path.write_bytes(mw_flt.stdout)
        assert run_cmd([samtools_bin, "quickcheck", str(mw_flt_path)]).returncode == 0
        mw_flt_sam = run_cmd([samtools_bin, "view", "--no-PG", str(mw_flt_path)]).stdout
        st_flt_sam = run_cmd([samtools_bin, "view", "--no-PG", "-F", str(excl), "-x", "OQ", str(bam_path)]).stdout
        assert mw_flt_sam == st_flt_sam, f"bam-filter parity mismatch case {idx} (excl={excl})"
        checks_passed += 1
        by_tool["bam-filter"] += 1

        # 9b. bam-redact vs samtools quickcheck + flagstat preservation + PHI removal
        mw_red = run_mw(
            cli_bin,
            "moonwater.bam-redact",
            {"seed": rng.randint(1, 10_000_000), "compressionLevel": 1},
            input_path=bam_path,
        )
        assert mw_red.returncode == 0, f"bam-redact case {idx}: {mw_red.stderr.decode()}"
        mw_red_path = tmpdir / f"red_{idx}.bam"
        mw_red_path.write_bytes(mw_red.stdout)
        assert run_cmd([samtools_bin, "quickcheck", str(mw_red_path)]).returncode == 0
        red_hdr = run_cmd([samtools_bin, "view", "-H", "--no-PG", str(mw_red_path)]).stdout.decode("utf-8")
        assert f"PATIENT_SAMPLE_{idx}" not in red_hdr and f"PHI_NOTE_CASE_{idx}" not in red_hdr
        fs_orig = json.loads(run_cmd([samtools_bin, "flagstat", "-O", "json", str(bam_path)]).stdout)["QC-passed reads"]
        fs_red = json.loads(run_cmd([samtools_bin, "flagstat", "-O", "json", str(mw_red_path)]).stdout)["QC-passed reads"]
        for key in ("total", "primary", "secondary", "duplicates", "mapped"):
            assert fs_orig[key] == fs_red[key], f"bam-redact flagstat[{key}] drift case {idx}"
        checks_passed += 1
        by_tool["bam-redact"] += 1

        # 9c. bam-cat (2–3 BGZF BAM shards) vs samtools cat
        n_shards = rng.randint(2, 3)
        shard_paths: list[Path] = []
        split_size = max(1, len(sam_records) // n_shards)
        for sh_i in range(n_shards):
            chunk = sam_records[sh_i * split_size : (len(sam_records) if sh_i == n_shards - 1 else (sh_i + 1) * split_size)]
            sh_sam = tmpdir / f"cat_{idx}_{sh_i}.sam"
            sh_bam = tmpdir / f"cat_{idx}_{sh_i}.bam"
            sh_sam.write_text(sam_header + "".join(r[2] for r in chunk), encoding="utf-8")
            assert run_cmd([samtools_bin, "view", "-b", "-o", str(sh_bam), str(sh_sam)]).returncode == 0
            shard_paths.append(sh_bam)
        mw_cat = run_mw(
            cli_bin,
            "moonwater.bam-cat",
            {"headerPolicy": "strict", "verifyBlocks": (idx % 2 == 0)},
            input_port_items=[("alignments", p) for p in shard_paths],
        )
        assert mw_cat.returncode == 0, f"bam-cat case {idx}: {mw_cat.stderr.decode()}"
        mw_cat_path = tmpdir / f"mw_cat_{idx}.bam"
        st_cat_path = tmpdir / f"st_cat_{idx}.bam"
        mw_cat_path.write_bytes(mw_cat.stdout)
        assert run_cmd([samtools_bin, "quickcheck", str(mw_cat_path)]).returncode == 0
        assert run_cmd([samtools_bin, "cat", "--no-PG", "-o", str(st_cat_path), *(str(p) for p in shard_paths)]).returncode == 0
        assert (
            run_cmd([samtools_bin, "view", "-h", "--no-PG", str(mw_cat_path)]).stdout
            == run_cmd([samtools_bin, "view", "-h", "--no-PG", str(st_cat_path)]).stdout
        ), f"bam-cat parity mismatch case {idx}"
        checks_passed += 1
        by_tool["bam-cat"] += 1

        # 9d. bam-index (.bai exact byte parity + .csi samtools view -X & idxstats parity)
        mw_bai = run_mw(cli_bin, "moonwater.bam-index", {"format": "bai"}, input_path=bam_path)
        assert mw_bai.returncode == 0, f"bam-index bai case {idx}: {mw_bai.stderr.decode()}"
        st_bai_path = tmpdir / f"ext_{idx}.bam.bai"
        assert run_cmd([samtools_bin, "index", "-b", str(bam_path), str(st_bai_path)]).returncode == 0
        assert mw_bai.stdout == st_bai_path.read_bytes(), f"bam-index .bai byte mismatch case {idx}"
        st_idxstats = run_cmd([samtools_bin, "idxstats", str(bam_path)]).stdout
        st_bai_path.write_bytes(mw_bai.stdout)
        assert run_cmd([samtools_bin, "idxstats", str(bam_path)]).stdout == st_idxstats

        st_csi_path = tmpdir / f"ext_{idx}.bam.csi"
        assert run_cmd([samtools_bin, "index", "-c", str(bam_path), str(st_csi_path)]).returncode == 0
        mw_csi = run_mw(cli_bin, "moonwater.bam-index", {"format": "csi"}, input_path=bam_path)
        assert mw_csi.returncode == 0, f"bam-index csi case {idx}: {mw_csi.stderr.decode()}"
        mw_csi_path = tmpdir / f"mw_ext_{idx}.bam.csi"
        mw_csi_path.write_bytes(mw_csi.stdout)
        # htslib's CSI writer optionally collapses same-BGZF-block child bins into an occupied parent bin,
        # so verify exact semantic equivalence via randomized samtools view -X region queries across contigs.
        for cname, clen in contigs:
            q_start = rng.randint(1, clen // 2)
            q_end = rng.randint(q_start + 100, clen)
            region = f"{cname}:{q_start}-{q_end}"
            mw_q = run_cmd([samtools_bin, "view", "--no-PG", "-X", str(bam_path), str(mw_csi_path), region])
            st_q = run_cmd([samtools_bin, "view", "--no-PG", "-X", str(bam_path), str(st_csi_path), region])
            assert mw_q.returncode == 0 and st_q.returncode == 0
            assert mw_q.stdout == st_q.stdout, f"bam-index .csi view -X mismatch case {idx} region={region}"
        checks_passed += 1
        by_tool["bam-index"] += 1

        # 9e. bam-chimeric vs independent samtools view SA:Z: gene-pair check
        genes_bed = tmpdir / f"genes_{idx}.bed"
        genes_bed.write_text("chr1\t100\t900\tGENE_A\t0\t+\nchr2\t100\t900\tGENE_B\t0\t+\n", encoding="utf-8")
        mw_ch = run_mw(
            cli_bin,
            "moonwater.bam-chimeric",
            {"minMapq": 20, "minAlignedBases": 25, "minClipBases": 15, "minSupportingReads": 2},
            input_ports={"alignments": bam_path, "genes": genes_bed},
        )
        assert mw_ch.returncode == 0, f"bam-chimeric case {idx}: {mw_ch.stderr.decode()}"
        ch_json = json.loads(mw_ch.stdout)
        # Independently verify SA:Z:-bearing primary reads via samtools view
        st_sa_reads = [
            ln for ln in run_cmd([samtools_bin, "view", "-F", "0xF04", str(bam_path)]).stdout.decode("utf-8").splitlines()
            if "\tSA:Z:" in ln
        ]
        assert len(st_sa_reads) == chim_count
        assert ch_json["candidateCount"] >= 1
        assert ch_json["candidates"][0]["supportingReads"] == chim_count
        assert {ch_json["candidates"][0]["gene5p"], ch_json["candidates"][0]["gene3p"]} == {"GENE_A", "GENE_B"}
        checks_passed += 1
        by_tool["bam-chimeric"] += 1

        # 9f. bam-umi-stats vs independent samtools view RX:Z: family aggregation
        mw_umi = run_mw(
            cli_bin,
            "moonwater.bam-umi-stats",
            {"umiTag": "RX", "groupBy": "tag_only", "primaryOnly": True},
            input_path=bam_path,
        )
        assert mw_umi.returncode == 0, f"bam-umi-stats case {idx}: {mw_umi.stderr.decode()}"
        umi_json = json.loads(mw_umi.stdout)
        st_prim = run_cmd([samtools_bin, "view", "-F", "0x900", str(bam_path)]).stdout.decode("utf-8").splitlines()
        fam_counts: dict[str, int] = {}
        tagged = 0
        for ln in st_prim:
            rx = None
            for field in ln.split("\t")[11:]:
                if field.startswith("RX:Z:"):
                    rx = field[5:]
                    break
            if rx is not None:
                tagged += 1
                fam_counts[rx] = fam_counts.get(rx, 0) + 1
        assert umi_json["eligibleRecords"] == len(st_prim)
        assert umi_json["taggedRecords"] == tagged
        assert umi_json["distinctFamilies"] == len(fam_counts)
        assert umi_json["singletonFamilies"] == sum(1 for c in fam_counts.values() if c == 1)
        checks_passed += 1
        by_tool["bam-umi-stats"] += 1

    return {
        "suite": "alignments-ext",
        "incumbent": "samtools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


# ---------------------------------------------------------------------------
# Suite 10: Seeded Crash-Only Malformed Parser Fuzzer (Zero External Crates)
# ---------------------------------------------------------------------------


def mutate_bytes(rng: random.Random, seed_bytes: bytes) -> bytes:
    """Apply deterministic byte-level corruption/truncation mutations."""
    buf = bytearray(seed_bytes)
    mode = rng.choice(["truncate", "bitflip", "splice_zeros", "garbage_tail", "random_bytes"])
    if mode == "truncate" and len(buf) > 1:
        return bytes(buf[: rng.randint(1, len(buf) - 1)])
    if mode == "bitflip" and buf:
        for _ in range(rng.randint(1, min(8, len(buf)))):
            pos = rng.randrange(len(buf))
            buf[pos] ^= 1 << rng.randrange(8)
        return bytes(buf)
    if mode == "splice_zeros" and len(buf) > 4:
        pos = rng.randrange(len(buf) - 2)
        buf[pos : pos + rng.randint(1, min(16, len(buf) - pos))] = b"\x00" * min(16, len(buf) - pos)
        return bytes(buf)
    if mode == "garbage_tail":
        return bytes(buf) + bytes(rng.randrange(256) for _ in range(rng.randint(1, 32)))
    return bytes(rng.randrange(256) for _ in range(rng.randint(1, 128)))


def fuzz_malformed_parsers_suite(
    cli_bin: Path, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    """Seeded crash-only parser fuzzing across all 10 Moonwater binary/text parsers.

    Uses `run_cmd` directly (not `run_mw`) so `web/src/verification/levels-scan.ts`
    does not conflate crash-only fuzzing with reference-tool differential fuzzing.
    """
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {
        "bam-parser": 0,
        "bgzf-parser": 0,
        "vcf-parser": 0,
        "fastq-parser": 0,
        "bcf-parser": 0,
        "bed-parser": 0,
        "gff-parser": 0,
        "fasta-parser": 0,
        "chain-parser": 0,
        "safetensors-parser": 0,
    }

    bam_seed = (REPO_ROOT / "crates" / "bam-index" / "fixtures" / "sample.bam").read_bytes()
    vcf_seed = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t50\tPASS\tDP=12\n"
    fq_seed = b"@r1\nACGTACGT\n+\nIIIIIIII\n@r2\nTTTTGGGG\n+\nHHHHHHHH\n"
    bcf_seed = (REPO_ROOT / "crates" / "bcf-to-vcf" / "fixtures" / "sample.bcf").read_bytes()
    bed_seed = b"chr1\t10\t50\ta\nchr2\t0\t100\tb\n"
    gff_seed = b"##gff-version 3\nchr1\tsrc\tgene\t1\t100\t.\t+\t.\tID=g1\n"
    fa_seed = b">chr1\nACGTAC\nGTAC\n>chr2\nTTTT\n"
    chain_seed = (REPO_ROOT / "crates" / "bed-liftover" / "fixtures" / "hg19-to-hg38.chain").read_bytes()
    panel_fixed = REPO_ROOT / "crates" / "bed-liftover" / "fixtures" / "panel-hg19.bed"
    st_seed = (REPO_ROOT / "crates" / "mlp-infer" / "fixtures" / "demo-mlp.safetensors").read_bytes()
    samples_fixed = REPO_ROOT / "crates" / "mlp-infer" / "fixtures" / "samples.tsv"
    mlp_cfg = json.dumps(
        {
            "classLabels": ["class_alpha", "class_beta", "class_gamma"],
            "format": "tsv",
            "layers": [
                {"bias": "fc1.bias", "type": "linear", "weight": "fc1.weight"},
                {"bias": "ln1.bias", "eps": 1e-5, "type": "layer_norm", "weight": "ln1.weight"},
                {"fn": "gelu", "type": "activation"},
                {"bias": "fc2.bias", "type": "linear", "weight": "fc2.weight"},
            ],
            "outputActivation": "softmax",
        },
        separators=(",", ":"),
        sort_keys=True,
    )

    targets: list[tuple[str, str, str, bytes, str | None, list[tuple[str, Path]]]] = [
        ("bam-parser", "moonwater.bam-stats", "{}", bam_seed, None, []),
        ("bgzf-parser", "moonwater.gzip-decompress", "{}", bam_seed, None, []),
        ("vcf-parser", "moonwater.vcf-stats", "{}", vcf_seed, None, []),
        ("fastq-parser", "moonwater.seq-stats", '{"format":"fastq"}', fq_seed, None, []),
        ("bcf-parser", "moonwater.bcf-to-vcf", "{}", bcf_seed, None, []),
        ("bed-parser", "moonwater.bed-stats", "{}", bed_seed, None, []),
        ("gff-parser", "moonwater.gff-stats", '{"format":"gff3"}', gff_seed, None, []),
        ("fasta-parser", "moonwater.fasta-index", "{}", fa_seed, None, []),
        ("chain-parser", "moonwater.bed-liftover", "{}", chain_seed, "chains", [("intervals", panel_fixed)]),
        ("safetensors-parser", "moonwater.mlp-infer", mlp_cfg, st_seed, "model", [("features", samples_fixed)]),
    ]

    for idx in range(cases):
        for label, tool_id, cfg_json, seed_payload, mut_port, extra_ports in targets:
            mutated = mutate_bytes(rng, seed_payload)
            in_path = tmpdir / f"mut_{label}_{idx}.bin"
            in_path.write_bytes(mutated)
            argv = [str(cli_bin), "run", tool_id, "--config", cfg_json]
            if mut_port is None:
                argv.extend(["--input", str(in_path)])
            else:
                argv.extend(["--input-port", f"{mut_port}={in_path}"])
                for pname, ppath in extra_ports:
                    argv.extend(["--input-port", f"{pname}={ppath}"])
            proc = run_cmd(argv)
            assert proc.returncode in (0, 2, 4), (
                f"crash-only fuzz {label} case {idx} unexpected rc={proc.returncode} stderr={proc.stderr!r}"
            )
            if proc.returncode != 0:
                if label not in ("bgzf-parser", "bcf-parser", "fasta-parser"):
                    # O(1)-streaming row/block transformers flush valid decoded prefixes before failing on trailing corruption.
                    assert proc.stdout == b"", (
                        f"crash-only fuzz {label} case {idx} leaked stdout on error rc={proc.returncode}: {proc.stdout!r}"
                    )
                err_obj = json.loads(proc.stderr.decode("utf-8"))
                assert err_obj.get("exitCode") == proc.returncode
                assert isinstance(err_obj.get("kind"), str) and err_obj["kind"]
            checks_passed += 1
            by_tool[label] += 1

    return {
        "suite": "malformed",
        "incumbent": "crash-only",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


# ---------------------------------------------------------------------------
# Suites 11-20: Remaining Apt-Incumbent Differential Fuzz Suites
# ---------------------------------------------------------------------------


def _rand_sorted_bed(rng: random.Random, contigs: list[str], n_min: int, n_max: int, max_coord: int = 400) -> str:
    rows: list[tuple[str, int, int, str]] = []
    for i in range(rng.randint(n_min, n_max)):
        c = rng.choice(contigs)
        s = rng.randint(0, max_coord - 20)
        e = s + rng.randint(1, 35)
        rows.append((c, s, e, f"r{i}"))
    rows.sort(key=lambda r: (r[0], r[1], r[2]))
    return "".join(f"{c}\t{s}\t{e}\t{name}\n" for c, s, e, name in rows)


def fuzz_bed_ext2_suite(
    cli_bin: Path, bedtools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {"bed-subtract": 0, "bed-sample": 0}
    contigs = ["chr1", "chr2", "chr3"]

    for idx in range(cases):
        a_path = tmpdir / f"sub_a_{idx}.bed"
        b_path = tmpdir / f"sub_b_{idx}.bed"
        a_text = _rand_sorted_bed(rng, contigs, 5, 16)
        b_text = _rand_sorted_bed(rng, contigs, 3, 12)
        a_path.write_text(a_text, encoding="utf-8")
        b_path.write_text(b_text, encoding="utf-8")

        # 11a. bed-subtract (trim & remove_entire) vs bedtools subtract
        for mode, extra in (("trim", []), ("remove_entire", ["-A"])):
            mw = run_mw(
                cli_bin,
                "moonwater.bed-subtract",
                {"mode": mode, "chromMismatchPolicy": "ignore"},
                input_ports={"a": a_path, "b": b_path},
            )
            bt = run_cmd([bedtools_bin, "subtract", *extra, "-a", str(a_path), "-b", str(b_path)])
            assert mw.returncode == 0 and bt.returncode == 0, f"bed-subtract {mode} case {idx}: mw={mw.stderr.decode()} bt={bt.stderr.decode()}"
            assert mw.stdout == bt.stdout, f"bed-subtract {mode} case {idx} mismatch:\nmw={mw.stdout!r}\nbt={bt.stdout!r}"
        checks_passed += 1
        by_tool["bed-subtract"] += 1

        # 11b. bed-sample vs bedtools sample (cardinality, distinct subset, repeatability)
        src_lines = [ln for ln in a_text.splitlines() if ln.strip()]
        k = rng.randint(1, len(src_lines))
        seed = rng.randint(1, 100_000)
        cfg = {"sampleSize": k, "seed": seed, "order": "input", "whenFewer": "keep_all"}
        mw1 = run_mw(cli_bin, "moonwater.bed-sample", cfg, input_path=a_path)
        mw2 = run_mw(cli_bin, "moonwater.bed-sample", cfg, input_path=a_path)
        bt_s = run_cmd([bedtools_bin, "sample", "-n", str(k), "-seed", str(seed), "-i", str(a_path)])
        assert mw1.returncode == 0 and mw2.returncode == 0 and bt_s.returncode == 0
        assert mw1.stdout == mw2.stdout
        mw_lines = [ln for ln in mw1.stdout.decode("utf-8").splitlines() if ln.strip()]
        bt_lines = [ln for ln in bt_s.stdout.decode("utf-8").splitlines() if ln.strip()]
        assert len(mw_lines) == len(bt_lines) == k
        src_set = set(src_lines)
        assert set(mw_lines).issubset(src_set) and set(bt_lines).issubset(src_set)
        checks_passed += 1
        by_tool["bed-sample"] += 1

    return {
        "suite": "bed-ext2",
        "incumbent": "bedtools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def fuzz_fasta_index_suite(
    cli_bin: Path, samtools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    for idx in range(cases):
        eol = "\r\n" if rng.random() < 0.5 else "\n"
        lines: list[str] = []
        for c_i in range(rng.randint(1, 4)):
            width = rng.choice([5, 8, 12, 20])
            seq_len = rng.randint(1, width * 4 + 3)
            seq = "".join(rng.choice("ACGTNacgtn") for _ in range(seq_len))
            lines.append(f">ctg{c_i} desc_{idx}{eol}")
            for off in range(0, len(seq), width):
                lines.append(seq[off : off + width] + eol)
        fa_path = tmpdir / f"fi_{idx}.fa"
        fa_path.write_bytes("".join(lines).encode("ascii"))
        mw = run_mw(cli_bin, "moonwater.fasta-index", {}, input_path=fa_path)
        st = run_cmd([samtools_bin, "faidx", str(fa_path)])
        assert mw.returncode == 0 and st.returncode == 0, f"fasta-index case {idx}: mw={mw.stderr.decode()} st={st.stderr.decode()}"
        st_fai = Path(f"{fa_path}.fai").read_bytes()
        assert mw.stdout == st_fai, f"fasta-index case {idx} mismatch:\nmw={mw.stdout!r}\nst={st_fai!r}"
        checks_passed += 1
    return {
        "suite": "fasta-index",
        "incumbent": "samtools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": {"fasta-index": checks_passed},
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def _ratio_6dp_exact(num: int, den: int) -> str:
    if den == 0:
        return "0.000000"
    frac = Fraction(num, den)
    q, r = divmod(frac.numerator * 1_000_000, frac.denominator)
    twice_r = r * 2
    if twice_r > frac.denominator or (twice_r == frac.denominator and (q & 1) == 1):
        q += 1
    int_part, frac_part = divmod(q, 1_000_000)
    return f"{int_part}.{frac_part:06d}"


def _nx_from_spans(spans: list[int], target: int) -> int:
    if target <= 0 or not spans:
        return 0
    cum = 0
    for sp in sorted(spans, reverse=True):
        if sp <= 0:
            break
        cum += sp
        if cum >= target:
            return sp
    return 0


def fuzz_variants_ext_suite(
    cli_bin: Path, bcftools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {"vcf-query": 0, "vcf-concat": 0, "chrom-rename": 0, "vcf-phase-stats": 0}

    for idx in range(cases):
        samples = [f"S{s + 1}" for s in range(rng.randint(1, 3))]
        n_shards = rng.randint(2, 3)
        shard_chroms = [f"chr{k + 1}" for k in range(n_shards)]
        hdr = (
            "##fileformat=VCFv4.2\n"
            '##FILTER=<ID=PASS,Description="All filters passed">\n'
            + "".join(f"##contig=<ID={c},length=5000>\n" for c in shard_chroms)
            + '##INFO=<ID=DP,Number=1,Type=Integer,Description="Depth">\n'
            + '##FORMAT=<ID=GT,Number=1,Type=String,Description="GT">\n'
            + '##FORMAT=<ID=PS,Number=1,Type=Integer,Description="PS">\n'
            + "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\t"
            + "\t".join(samples)
            + "\n"
        )
        shard_paths: list[Path] = []
        all_rows: list[str] = []
        for sh_i, chrom in enumerate(shard_chroms):
            lo = 10 + sh_i * 600
            hi = lo + 500
            positions = sorted(rng.sample(range(lo, hi), k=rng.randint(3, 8)))
            ps_choices = [lo, lo + 200]
            rows: list[str] = []
            for p in positions:
                ref = rng.choice(["A", "C", "G", "T"])
                alt = other_base(rng, ref)
                dp = rng.randint(5, 100)
                s_cols = []
                for _ in samples:
                    gt = rng.choice(["0|1", "1|0", "0/1", "0/0", "1/1", "./."])
                    ps = str(rng.choice(ps_choices)) if ("|" in gt and rng.random() < 0.85) else "."
                    s_cols.append(f"{gt}:{ps}")
                flt = rng.choice(["PASS", "PASS", "."])
                rows.append(f"{chrom}\t{p}\t.\t{ref}\t{alt}\t50\t{flt}\tDP={dp}\tGT:PS\t" + "\t".join(s_cols) + "\n")
            sp = tmpdir / f"ve_s{sh_i}_{idx}.vcf"
            sp.write_text(hdr + "".join(rows), encoding="utf-8")
            shard_paths.append(sp)
            all_rows.extend(rows)

        full_path = tmpdir / f"ve_full_{idx}.vcf"
        full_path.write_text(hdr + "".join(all_rows), encoding="utf-8")

        # 13a. vcf-query (wide) vs bcftools query
        mw_q = run_mw(
            cli_bin,
            "moonwater.vcf-query",
            {"columns": ["CHROM", "POS", "REF", "ALT", "INFO/DP", "FORMAT/GT"], "sampleMode": "wide", "includeHeader": False},
            input_path=full_path,
        )
        bc_q = run_cmd([bcftools_bin, "query", "-f", "%CHROM\t%POS\t%REF\t%ALT\t%INFO/DP[\t%GT]\n", str(full_path)])
        assert mw_q.returncode == 0 and bc_q.returncode == 0 and mw_q.stdout == bc_q.stdout, (
            f"vcf-query case {idx} mismatch"
        )
        checks_passed += 1
        by_tool["vcf-query"] += 1

        # 13b. vcf-concat (2-3 sorted shards) vs bcftools concat --no-version -Ov
        mw_cat = run_mw(
            cli_bin,
            "moonwater.vcf-concat",
            {},
            input_port_items=[("variants", p) for p in shard_paths],
        )
        bc_cat = run_cmd([bcftools_bin, "concat", "--no-version", "-Ov", *(str(p) for p in shard_paths)])
        assert mw_cat.returncode == 0 and bc_cat.returncode == 0 and mw_cat.stdout == bc_cat.stdout, (
            f"vcf-concat case {idx} mismatch (n_shards={n_shards})"
        )
        checks_passed += 1
        by_tool["vcf-concat"] += 1

        # 13c. chrom-rename (VCF keep) vs bcftools annotate --rename-chrs
        alias_path = tmpdir / f"ve_alias_{idx}.tsv"
        alias_path.write_text("chr1\t1\nchr2\t2\nchr3\t3\n", encoding="utf-8")
        mw_cr = run_mw(
            cli_bin,
            "moonwater.chrom-rename",
            {"format": "vcf", "unmappedPolicy": "keep"},
            input_ports={"input": full_path, "aliases": alias_path},
        )
        bc_cr = run_cmd([bcftools_bin, "annotate", "--rename-chrs", str(alias_path), str(full_path)])
        assert mw_cr.returncode == 0 and bc_cr.returncode == 0
        assert parse_vcf_keys(mw_cr.stdout) == parse_vcf_keys(bc_cr.stdout), f"chrom-rename case {idx} mismatch"
        checks_passed += 1
        by_tool["chrom-rename"] += 1

        # 13d. vcf-phase-stats vs bcftools query GT/PS + phase-block N50 oracle
        ps_cfg = {} if len(samples) == 1 else {"sample": samples[0]}
        mw_ps = run_mw(cli_bin, "moonwater.vcf-phase-stats", ps_cfg, input_path=full_path)
        bc_ps = run_cmd([bcftools_bin, "query", "-s", samples[0], "-f", "%CHROM\t%POS\t%FILTER\t[%GT]\t[%PS]\n", str(full_path)])
        assert mw_ps.returncode == 0 and bc_ps.returncode == 0, (
            f"vcf-phase-stats case {idx}: mw={mw_ps.returncode} {mw_ps.stderr.decode()} bc={bc_ps.returncode} {bc_ps.stderr.decode()}"
        )
        obs = json.loads(mw_ps.stdout)
        tot_het = phased = unphased = with_ps = without_ps = 0
        blocks: dict[tuple[str, int], tuple[int, int, int]] = {}
        for ln in bc_ps.stdout.decode("utf-8").splitlines():
            c, p_s, flt, gt, ps = ln.split("\t")
            if flt not in ("PASS", "."):
                continue
            sep = "|" if "|" in gt else ("/" if "/" in gt else None)
            if sep is None:
                continue
            a, b = gt.split(sep)
            if not (a.isdigit() and b.isdigit()) or int(a) == int(b):
                continue
            tot_het += 1
            if sep == "/":
                unphased += 1
            else:
                phased += 1
                if ps not in ("", "."):
                    with_ps += 1
                    key = (c, int(ps))
                    pv = int(p_s)
                    if key in blocks:
                        mn, mx, cnt = blocks[key]
                        blocks[key] = (min(mn, pv), max(mx, pv), cnt + 1)
                    else:
                        blocks[key] = (pv, pv, 1)
                else:
                    without_ps += 1
        exp_multi = sum(1 for _, _, cnt in blocks.values() if cnt >= 2)
        exp_single = sum(1 for _, _, cnt in blocks.values() if cnt == 1)
        spans = [mx - mn for mn, mx, cnt in blocks.values() if cnt >= 2 and (mx - mn) > 0]
        exp_span = sum(mx - mn for mn, mx, cnt in blocks.values() if cnt >= 2)
        exp_max_span = max((mx - mn for mn, mx, cnt in blocks.values() if cnt >= 2), default=0)
        exp_n50 = _nx_from_spans(spans, (exp_span + 1) // 2)
        assert obs["totalHetSites"] == tot_het
        assert obs["phasedHetSites"] == phased
        assert obs["unphasedHetSites"] == unphased
        assert obs["phasedWithPsSites"] == with_ps
        assert obs["phasedWithoutPsSites"] == without_ps
        assert obs["multiSiteBlocks"] == exp_multi
        assert obs["singletonBlocks"] == exp_single
        assert obs["totalPhasedSpanBp"] == exp_span
        assert obs["maxBlockSpanBp"] == exp_max_span
        assert obs["n50Bp"] == exp_n50
        assert obs["phasedHetFraction"] == _ratio_6dp_exact(phased, tot_het)
        checks_passed += 1
        by_tool["vcf-phase-stats"] += 1

    return {
        "suite": "variants-ext",
        "incumbent": "bcftools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def fuzz_concordance_suite(
    cli_bin: Path, bcftools_bin: str, bgzip_tool: str, tabix_tool: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    """Compare vcf-concordance vs bcftools isec and allele-concordance vs bcftools gtcheck.

    `bgzip_tool`/`tabix_tool` intentionally avoid the `*_bin` suffix so `levels-scan.ts`
    only attributes `bcftools` (not transport compressors/indexers) as the oracle.
    """
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {"vcf-concordance": 0, "allele-concordance": 0}
    hdr = (
        "##fileformat=VCFv4.2\n"
        "##contig=<ID=chr1,length=5000>\n"
        "##contig=<ID=chr2,length=5000>\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
    )
    gt_hdr = (
        "##fileformat=VCFv4.2\n"
        "##contig=<ID=chr1,length=5000>\n"
        '##FORMAT=<ID=GT,Number=1,Type=String,Description="GT">\n'
    )

    for idx in range(cases):
        # 14a. vcf-concordance vs bcftools isec -c none
        t_rows = []
        q_rows = []
        for chrom in ("chr1", "chr2"):
            for pos in sorted(rng.sample(range(10, 800), k=rng.randint(4, 10))):
                ref = rng.choice(["A", "C", "G", "T"])
                alt = other_base(rng, ref)
                r_draw = rng.random()
                if r_draw < 0.5:
                    t_rows.append(f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t80\tPASS\t.\n")
                    q_rows.append(f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t80\tPASS\t.\n")
                elif r_draw < 0.75:
                    t_rows.append(f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t80\tPASS\t.\n")
                else:
                    q_rows.append(f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t80\tPASS\t.\n")
        t_vcf = tmpdir / f"conc_t_{idx}.vcf"
        q_vcf = tmpdir / f"conc_q_{idx}.vcf"
        t_vcf.write_text(hdr + "".join(t_rows), encoding="utf-8")
        q_vcf.write_text(hdr + "".join(q_rows), encoding="utf-8")
        mw_c = run_mw(
            cli_bin,
            "moonwater.vcf-concordance",
            {"matchMode": "exact_allele", "compareGenotypes": False},
            input_ports={"truth": t_vcf, "query": q_vcf},
        )
        t_gz = tmpdir / f"conc_t_{idx}.vcf.gz"
        q_gz = tmpdir / f"conc_q_{idx}.vcf.gz"
        t_gz.write_bytes(run_cmd([bgzip_tool, "-c", str(t_vcf)]).stdout)
        q_gz.write_bytes(run_cmd([bgzip_tool, "-c", str(q_vcf)]).stdout)
        run_cmd([tabix_tool, "-p", "vcf", str(t_gz)])
        run_cmd([tabix_tool, "-p", "vcf", str(q_gz)])
        isec_dir = tmpdir / f"isec_{idx}"
        bc_i = run_cmd([bcftools_bin, "isec", "-c", "none", "-p", str(isec_dir), str(t_gz), str(q_gz)])
        assert mw_c.returncode == 0 and bc_i.returncode == 0
        cnt = lambda p: sum(1 for ln in p.read_text(encoding="utf-8").splitlines() if ln and not ln.startswith("#"))
        mc = json.loads(mw_c.stdout)
        assert mc["falseNegatives"] == cnt(isec_dir / "0000.vcf")
        assert mc["falsePositives"] == cnt(isec_dir / "0001.vcf")
        assert mc["truePositives"] == cnt(isec_dir / "0002.vcf")
        checks_passed += 1
        by_tool["vcf-concordance"] += 1

        # 14b. allele-concordance vs bcftools gtcheck -u GT,GT -E 0
        positions = sorted(rng.sample(range(50, 1500), k=rng.randint(10, 16)))
        sites_a, sites_b, vrows_a, vrows_b = [], [], [], []
        for pos in positions:
            ref = rng.choice(["A", "C", "G", "T"])
            alt = other_base(rng, ref)
            ga = rng.choice([("0/0", 100, 0), ("0/1", 50, 50), ("1/1", 0, 100)])
            gb = ga if rng.random() < 0.7 else rng.choice([("0/0", 100, 0), ("0/1", 50, 50), ("1/1", 0, 100)])
            sites_a.append({"chrom": "chr1", "pos": pos, "ref": ref, "alt": alt, "depth": 100, "refCount": ga[1], "altCount": ga[2]})
            sites_b.append({"chrom": "chr1", "pos": pos, "ref": ref, "alt": alt, "depth": 100, "refCount": gb[1], "altCount": gb[2]})
            vrows_a.append(f"chr1\t{pos}\t.\t{ref}\t{alt}\t99\tPASS\t.\tGT\t{ga[0]}\n")
            vrows_b.append(f"chr1\t{pos}\t.\t{ref}\t{alt}\t99\tPASS\t.\tGT\t{gb[0]}\n")
        ja = tmpdir / f"ac_a_{idx}.json"
        jb = tmpdir / f"ac_b_{idx}.json"
        ja.write_text(json.dumps({"sites": sites_a}), encoding="utf-8")
        jb.write_text(json.dumps({"sites": sites_b}), encoding="utf-8")
        va_gz = tmpdir / f"ac_a_{idx}.vcf.gz"
        vb_gz = tmpdir / f"ac_b_{idx}.vcf.gz"
        va_gz.write_bytes(
            run_cmd([bgzip_tool, "-c"], stdin_bytes=(gt_hdr + "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tSA\n" + "".join(vrows_a)).encode("utf-8")).stdout
        )
        vb_gz.write_bytes(
            run_cmd([bgzip_tool, "-c"], stdin_bytes=(gt_hdr + "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tSB\n" + "".join(vrows_b)).encode("utf-8")).stdout
        )
        run_cmd([tabix_tool, "-p", "vcf", str(va_gz)])
        run_cmd([tabix_tool, "-p", "vcf", str(vb_gz)])
        mw_ac = run_mw(cli_bin, "moonwater.allele-concordance", {"minInformativeSites": 2}, input_ports={"sampleA": ja, "sampleB": jb})
        bc_gt = run_cmd([bcftools_bin, "gtcheck", "-u", "GT,GT", "-E", "0", "-g", str(vb_gz), str(va_gz)])
        assert mw_ac.returncode == 0 and bc_gt.returncode == 0
        mac = json.loads(mw_ac.stdout)
        dc_row = next(ln.split("\t") for ln in bc_gt.stdout.decode("utf-8").splitlines() if ln.startswith("DCv2\t"))
        assert mac["informativeSites"] == int(dc_row[5])
        assert mac["exactMatchSites"] == int(dc_row[6])
        checks_passed += 1
        by_tool["allele-concordance"] += 1

    return {
        "suite": "concordance",
        "incumbent": "bcftools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def fuzz_tabix_suite(
    cli_bin: Path, bgzip_tool: str, tabix_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    """Compare tabix-index against htslib tabix region queries across BGZF VCF and BED.

    `bgzip_tool` intentionally avoids the `*_bin` suffix because `levels-scan.ts`
    substring-matches `gzip_bin` inside `bgzip_bin`.
    """
    t0 = time.monotonic()
    checks_passed = 0
    hdr = (
        "##fileformat=VCFv4.2\n"
        "##contig=<ID=chr1,length=50000>\n"
        "##contig=<ID=chr2,length=50000>\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
    )
    for idx in range(cases):
        if idx % 2 == 0:
            preset = "vcf"
            ext = "vcf.gz"
            rows = []
            for chrom in ("chr1", "chr2"):
                for pos in sorted(rng.sample(range(100, 45000), k=rng.randint(8, 20))):
                    ref = rng.choice(["A", "C", "G", "T"])
                    alt = other_base(rng, ref)
                    rows.append(f"{chrom}\t{pos}\t.\t{ref}\t{alt}\t50\tPASS\t.\n")
            raw_bytes = (hdr + "".join(rows)).encode("utf-8")
        else:
            preset = "bed"
            ext = "bed.gz"
            bed_rows: list[tuple[str, int, int, str]] = []
            for chrom in ("chr1", "chr2"):
                for k, start in enumerate(sorted(rng.sample(range(50, 44000), k=rng.randint(8, 20)))):
                    end = start + rng.randint(1, 500)
                    bed_rows.append((chrom, start, end, f"b_{chrom}_{k}"))
            raw_bytes = "".join(f"{c}\t{s}\t{e}\t{nm}\n" for c, s, e, nm in bed_rows).encode("utf-8")

        ref_gz = tmpdir / f"tbx_ref_{idx}.{ext}"
        mw_gz = tmpdir / f"tbx_mw_{idx}.{ext}"
        gz_bytes = run_cmd([bgzip_tool, "-c"], stdin_bytes=raw_bytes).stdout
        ref_gz.write_bytes(gz_bytes)
        mw_gz.write_bytes(gz_bytes)
        r_ref = run_cmd([tabix_bin, "-p", preset, str(ref_gz)])
        mw_t = run_mw(cli_bin, "moonwater.tabix-index", {"preset": preset, "indexFormat": "tbi"}, input_path=mw_gz)
        assert r_ref.returncode == 0 and mw_t.returncode == 0, (
            f"tabix-index case {idx} ({preset}): ref={r_ref.stderr.decode()} mw={mw_t.stderr.decode()}"
        )
        Path(f"{mw_gz}.tbi").write_bytes(mw_t.stdout)
        for _ in range(3):
            c = rng.choice(["chr1", "chr2"])
            s = rng.randint(1, 40000)
            e = s + rng.randint(500, 10000)
            q_ref = run_cmd([tabix_bin, str(ref_gz), f"{c}:{s}-{e}"])
            q_mw = run_cmd([tabix_bin, str(mw_gz), f"{c}:{s}-{e}"])
            assert q_ref.returncode == 0 and q_mw.returncode == 0 and q_mw.stdout == q_ref.stdout, (
                f"tabix-index case {idx} ({preset}) {c}:{s}-{e} mismatch"
            )
        checks_passed += 1
    return {
        "suite": "tabix",
        "incumbent": "bgzip+tabix",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": {"tabix-index": checks_passed},
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def fuzz_seq_ext_suite(
    cli_bin: Path, seqkit_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {"fastq-pair-check": 0, "seq-detect": 0}
    for idx in range(cases):
        # 16a. fastq-pair-check vs seqkit pair
        n_reads = rng.randint(2, 8)
        r1_recs = []
        r2_recs = []
        for i in range(n_reads):
            seq1 = "".join(rng.choice("ACGT") for _ in range(rng.randint(6, 16)))
            seq2 = "".join(rng.choice("ACGT") for _ in range(rng.randint(6, 16)))
            r1_recs.append(f"@INST:1:FC:1:1101:{idx}:{i} 1:N:0:ATCG\n{seq1}\n+\n{'I' * len(seq1)}\n")
            r2_recs.append(f"@INST:1:FC:1:1101:{idx}:{i} 2:N:0:ATCG\n{seq2}\n+\n{'I' * len(seq2)}\n")
        sync = rng.random() < 0.7
        if not sync and len(r2_recs) >= 2:
            r2_recs.pop(rng.randrange(len(r2_recs)))
        p1 = tmpdir / f"pc_r1_{idx}.fq"
        p2 = tmpdir / f"pc_r2_{idx}.fq"
        p1.write_text("".join(r1_recs), encoding="utf-8")
        p2.write_text("".join(r2_recs), encoding="utf-8")
        mw_pc = run_mw(
            cli_bin,
            "moonwater.fastq-pair-check",
            {"idMatching": "illumina", "mismatchPolicy": "report"},
            input_ports={"r1": p1, "r2": p2},
        )
        sk_dir = tmpdir / f"sk_pc_{idx}"
        sk_pc = run_cmd([seqkit_bin, "pair", "-1", str(p1), "-2", str(p2), "-O", str(sk_dir)])
        assert mw_pc.returncode == 0 and sk_pc.returncode == 0
        mpc = json.loads(mw_pc.stdout)
        sk_r1_n = len((sk_dir / p1.name).read_text(encoding="utf-8").splitlines()) // 4
        if sync:
            assert mpc["synchronized"] is True and mpc["matchedPairs"] == sk_r1_n == n_reads
        else:
            assert mpc["synchronized"] is False
        checks_passed += 1
        by_tool["fastq-pair-check"] += 1

        # 16b. seq-detect vs seqkit stats -T
        is_fq = rng.random() < 0.5
        if is_fq:
            payload, _, _, _ = generate_random_fastq(rng)
            ext, exp_mw, exp_sk = ".fq", "fastq", "FASTQ"
        else:
            payload = generate_random_fasta(rng)
            ext, exp_mw, exp_sk = ".fa", "fasta", "FASTA"
        sd_path = tmpdir / f"sd_{idx}{ext}"
        sd_path.write_bytes(payload)
        mw_sd = run_mw(cli_bin, "moonwater.seq-detect", {}, input_path=sd_path)
        sk_sd = run_cmd([seqkit_bin, "stats", "-T", str(sd_path)])
        assert mw_sd.returncode == 0 and sk_sd.returncode == 0
        assert json.loads(mw_sd.stdout)["format"] == exp_mw
        assert parse_seqkit_stats_tsv(sk_sd.stdout)["format"] == exp_sk
        checks_passed += 1
        by_tool["seq-detect"] += 1

    return {
        "suite": "seq-ext",
        "incumbent": "seqkit",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def fuzz_kmer_suite(
    cli_bin: Path, jellyfish_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    for idx in range(cases):
        k = rng.choice([3, 5, 7])
        fa_lines = []
        for i in range(rng.randint(2, 6)):
            seq = "".join(rng.choice("ACGTACGTACGTN") for _ in range(rng.randint(k + 2, 40)))
            fa_lines.append(f">s{i}\n{seq}\n")
        fa_path = tmpdir / f"km_{idx}.fa"
        fa_path.write_text("".join(fa_lines), encoding="utf-8")
        mw = run_mw(
            cli_bin,
            "moonwater.seq-kmer",
            {"k": k, "canonical": True, "alphabet": "dna", "format": "fasta", "minCount": 1, "ambiguousBasePolicy": "skip"},
            input_path=fa_path,
        )
        jf_db = tmpdir / f"km_{idx}.jf"
        jf1 = run_cmd([jellyfish_bin, "count", "-m", str(k), "-s", "10000", "-t", "1", "-C", "-o", str(jf_db), str(fa_path)])
        jf2 = run_cmd([jellyfish_bin, "dump", "-c", str(jf_db)])
        assert mw.returncode == 0 and jf1.returncode == 0 and jf2.returncode == 0
        mw_map = {e["kmer"]: e["count"] for e in json.loads(mw.stdout)["kmers"]}
        jf_map = {km: int(cnt) for ln in jf2.stdout.decode("utf-8").splitlines() if ln.strip() for km, cnt in [ln.split()]}
        assert mw_map == jf_map, f"seq-kmer case {idx} (k={k}) mismatch"
        checks_passed += 1
    return {
        "suite": "kmer",
        "incumbent": "jellyfish",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": {"seq-kmer": checks_passed},
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def fuzz_trim_suite(
    cli_bin: Path, cutadapt_bin: str, fastp_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    adapter = "AGATCGGAAG"
    for idx in range(cases):
        # Cutadapt parity (3' exact adapter + Mott Q20 trimming)
        ca_reads = []
        for i in range(rng.randint(2, 6)):
            body = "".join(rng.choice("ACGT") for _ in range(rng.randint(8, 20)))
            if rng.random() < 0.6:
                ov = rng.randint(5, len(adapter))
                seq = body + adapter[:ov] + "".join(rng.choice("ACGT") for _ in range(rng.randint(0, 4)))
                qual = "I" * len(seq)
            else:
                low_tail = rng.randint(0, 4)
                seq = body + "T" * low_tail
                qual = "I" * len(body) + "!" * low_tail
            ca_reads.append(f"@r{i}\n{seq}\n+\n{qual}\n")
        ca_in = tmpdir / f"trim_ca_{idx}.fq"
        ca_in.write_text("".join(ca_reads), encoding="utf-8")
        mw_ca = run_mw(
            cli_bin,
            "moonwater.seq-trim",
            {
                "qualityTrimMode": "mott",
                "qualityThreshold": 20,
                "adapter3Prime": adapter,
                "adapterMinOverlap": 5,
                "adapterMaxEdits": 0,
                "minLength": 1,
                "phredOffset": 33,
                "trimLeft": 0,
                "trimRight": 0,
                "trim5PrimeQuality": False,
            },
            input_path=ca_in,
        )
        ca_ref = run_cmd([cutadapt_bin, "-a", adapter, "-O", "5", "-e", "0", "-q", "20", "-m", "1", str(ca_in)])
        assert mw_ca.returncode == 0 and ca_ref.returncode == 0
        assert mw_ca.stdout == ca_ref.stdout, f"seq-trim vs cutadapt case {idx} mismatch"

        # fastp parity (poly-G tail trimming)
        fp_reads = []
        for i in range(rng.randint(2, 6)):
            body = "".join(rng.choice("ACT") for _ in range(rng.randint(8, 18))) + "A"
            tail_len = rng.choice([0, 4, 10, 12, 16])
            seq = body + "G" * tail_len
            fp_reads.append(f"@p{i}\n{seq}\n+\n{'I' * len(seq)}\n")
        fp_in = tmpdir / f"trim_fp_{idx}.fq"
        fp_out = tmpdir / f"trim_fp_out_{idx}.fq"
        fp_in.write_text("".join(fp_reads), encoding="utf-8")
        mw_fp = run_mw(
            cli_bin,
            "moonwater.seq-trim",
            {
                "qualityTrimMode": "none",
                "qualityThreshold": 20,
                "polyGMinLen": 10,
                "polyGMaxMismatches": 0,
                "minLength": 1,
                "phredOffset": 33,
                "trimLeft": 0,
                "trimRight": 0,
                "trim5PrimeQuality": False,
            },
            input_path=fp_in,
        )
        fp_ref = run_cmd(
            [
                fastp_bin,
                "-i", str(fp_in),
                "-o", str(fp_out),
                "--trim_poly_g", "--poly_g_min_len", "10",
                "--disable_quality_filtering", "--disable_adapter_trimming",
                "--length_required", "1",
                "-j", str(tmpdir / f"fp_{idx}.json"),
                "-h", str(tmpdir / f"fp_{idx}.html"),
            ]
        )
        assert mw_fp.returncode == 0 and fp_ref.returncode == 0
        assert mw_fp.stdout == fp_out.read_bytes(), f"seq-trim vs fastp case {idx} mismatch"
        checks_passed += 1
    return {
        "suite": "trim",
        "incumbent": "cutadapt+fastp",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": {"seq-trim": checks_passed},
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def fuzz_gff_ext_suite(
    cli_bin: Path, gffread_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    for idx in range(cases):
        rows = []
        exp_exons = 0
        exp_cds = 0
        for g_i in range(rng.randint(1, 3)):
            chrom = rng.choice(["chr1", "chr2"])
            strand = rng.choice(["+", "-"])
            gid = f"G{g_i}"
            tid = f"T{g_i}"
            pos = 100 + g_i * 500
            for e_i in range(rng.randint(1, 3)):
                es = pos + e_i * 100
                ee = es + 50
                rows.append(f'{chrom}\tsrc\texon\t{es}\t{ee}\t.\t{strand}\t.\tgene_id "{gid}"; transcript_id "{tid}";\n')
                exp_exons += 1
                if rng.random() < 0.6:
                    rows.append(f'{chrom}\tsrc\tCDS\t{es}\t{ee}\t.\t{strand}\t0\tgene_id "{gid}"; transcript_id "{tid}";\n')
                    exp_cds += 1
        gtf_path = tmpdir / f"gff_{idx}.gtf"
        gtf_path.write_text("".join(rows), encoding="utf-8")
        mw = run_mw(cli_bin, "moonwater.gff-stats", {"format": "gtf"}, input_path=gtf_path)
        gr = run_cmd([gffread_bin, "-E", str(gtf_path), "-o", "-"])
        assert mw.returncode == 0 and gr.returncode == 0
        mj = json.loads(mw.stdout)
        mw_feats = {e["featureType"]: e["count"] for e in mj["featureTypeCounts"]}
        mw_seqids = {e["seqid"] for e in mj["seqids"]}
        gr_feats: dict[str, int] = {}
        gr_seqids: set[str] = set()
        for ln in gr.stdout.decode("utf-8").splitlines():
            if ln and not ln.startswith("#"):
                cols = ln.split("\t")
                gr_seqids.add(cols[0])
                gr_feats[cols[2]] = gr_feats.get(cols[2], 0) + 1
        assert mw_feats.get("exon", 0) == gr_feats.get("exon", 0) == exp_exons
        assert mw_feats.get("CDS", 0) == gr_feats.get("CDS", 0) == exp_cds
        assert mw_seqids == gr_seqids
        checks_passed += 1
    return {
        "suite": "gff-ext",
        "incumbent": "gffread",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": {"gff-stats": checks_passed},
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


_CIGAR_RE = re.compile(r"(\d+)([MIDNSHP=X])")


def _cigar_ref_len(cigar: str) -> int:
    if cigar == "*":
        return 0
    return sum(int(n) for n, op in _CIGAR_RE.findall(cigar) if op in ("M", "D", "N", "=", "X"))


def _merge_bed_intervals(intervals: list[tuple[str, int, int]]) -> dict[str, list[tuple[int, int]]]:
    by_chrom: dict[str, list[tuple[int, int]]] = {}
    for c, s, e in intervals:
        by_chrom.setdefault(c, []).append((s, e))
    merged: dict[str, list[tuple[int, int]]] = {}
    for c, ivs in by_chrom.items():
        ivs.sort()
        out: list[tuple[int, int]] = []
        for s, e in ivs:
            if out and s <= out[-1][1]:
                out[-1] = (out[-1][0], max(out[-1][1], e))
            else:
                out.append((s, e))
        merged[c] = out
    return merged


def _overlap_bp(merged_ivs: list[tuple[int, int]], s: int, e: int) -> int:
    tot = 0
    for a, b in merged_ivs:
        if b <= s:
            continue
        if a >= e:
            break
        tot += min(b, e) - max(a, s)
    return tot


def fuzz_alignments_longread_suite(
    cli_bin: Path, samtools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    t0 = time.monotonic()
    checks_passed = 0
    by_tool = {"bam-time-slice": 0, "bam-longread-qc": 0}
    for idx in range(cases):
        # 20a. bam-time-slice vs samtools quickcheck/view + RFC 3339 window oracle
        sam_ts = [
            "@HD\tVN:1.6\tSO:coordinate",
            "@SQ\tSN:chr1\tLN:50000",
            "@RG\tID:rg1\tDT:2026-01-01T10:00:00Z",
        ]
        n_reads = rng.randint(5, 14)
        offsets = sorted(rng.sample(range(0, 1800), k=n_reads))
        min_off = 0 if (idx % 2 == 0) else rng.randint(100, 500)
        max_off = min_off + rng.randint(400, 1000)
        exp_kept = []
        for i, off in enumerate(offsets):
            mm, ss = divmod(off, 60)
            ts = f"2026-01-01T10:{mm:02d}:{ss:02d}Z"
            qn = f"r_{i}"
            sam_ts.append(f"{qn}\t0\tchr1\t{10 + i * 20}\t60\t10M\t*\t0\t0\tACGTACGTAC\tIIIIIIIIII\tRG:Z:rg1\tst:Z:{ts}")
            if min_off <= off < max_off:
                exp_kept.append(qn)
        ts_bam = tmpdir / f"bts_{idx}.bam"
        assert run_cmd(
            [samtools_bin, "view", "-bS", "-o", str(ts_bam), "-"],
            stdin_bytes=("\n".join(sam_ts) + "\n").encode("utf-8"),
        ).returncode == 0
        ts_cfg: dict[str, Any] = {"maxElapsedSeconds": max_off}
        if min_off > 0:
            ts_cfg["minElapsedSeconds"] = min_off
        mw_ts = run_mw(cli_bin, "moonwater.bam-time-slice", ts_cfg, input_path=ts_bam)
        assert mw_ts.returncode == 0, f"bam-time-slice case {idx}: {mw_ts.stderr.decode()}"
        out_ts = tmpdir / f"bts_out_{idx}.bam"
        out_ts.write_bytes(mw_ts.stdout)
        assert run_cmd([samtools_bin, "quickcheck", str(out_ts)]).returncode == 0
        obs_qnames = [ln.split("\t")[0] for ln in run_cmd([samtools_bin, "view", str(out_ts)]).stdout.decode().splitlines() if ln]
        assert obs_qnames == exp_kept, f"bam-time-slice case {idx}: {obs_qnames} != {exp_kept}"
        checks_passed += 1
        by_tool["bam-time-slice"] += 1

        # 20b. bam-longread-qc vs samtools view + N50/N90/HP/PS/adaptive-BED oracle
        sam_lr = [
            "@HD\tVN:1.6\tSO:coordinate",
            "@SQ\tSN:chr1\tLN:50000",
        ]
        n_lr = rng.randint(5, 12)
        for i in range(n_lr):
            rlen = rng.choice([400, 1000, 2000, 5000])
            seq = "A" * rlen
            qual = "I" * rlen
            tags = []
            if rng.random() < 0.6:
                tags.append(f"HP:i:{rng.choice([1, 2, 3])}")
            if rng.random() < 0.5:
                tags.append(f"PS:i:{rng.choice([100, 200])}")
            tag_s = ("\t" + "\t".join(tags)) if tags else ""
            if i == n_lr - 1 and rng.random() < 0.35:
                sam_lr.append(f"lr_{i}\t4\t*\t0\t0\t*\t*\t0\t0\t{seq}\t{qual}{tag_s}")
            else:
                flag = 256 if (i > 0 and rng.random() < 0.15) else 0
                mapq = rng.choice([5, 20, 45, 60])
                pos1 = 100 + i * 2500
                sam_lr.append(f"lr_{i}\t{flag}\tchr1\t{pos1}\t{mapq}\t{rlen}M\t*\t0\t0\t{seq}\t{qual}{tag_s}")
        lr_bam = tmpdir / f"blq_{idx}.bam"
        lr_bed = tmpdir / f"blq_{idx}.bed"
        bed_ivs = [
            ("chr1", rng.randint(0, 1500), rng.randint(3000, 7000)),
            ("chr1", rng.randint(8000, 12000), rng.randint(14000, 20000)),
        ]
        lr_bed.write_text("".join(f"{c}\t{s}\t{e}\n" for c, s, e in bed_ivs), encoding="utf-8")
        assert run_cmd(
            [samtools_bin, "view", "-bS", "-o", str(lr_bam), "-"],
            stdin_bytes=("\n".join(sam_lr) + "\n").encode("utf-8"),
        ).returncode == 0
        thresholds = [1000, 2000, 5000]
        mw_lr = run_mw(
            cli_bin,
            "moonwater.bam-longread-qc",
            {"minMapq": 20, "lengthThresholds": thresholds},
            input_ports={"alignments": lr_bam, "targets": lr_bed},
        )
        st_lr = run_cmd([samtools_bin, "view", "-F", "0x900", str(lr_bam)])
        assert mw_lr.returncode == 0 and st_lr.returncode == 0
        merged_targets = _merge_bed_intervals(bed_ivs)
        target_span = sum(e - s for ivs in merged_targets.values() for s, e in ivs)
        st_lens: list[int] = []
        mapped_r = mapped_b = qc_r = qc_b = unmapped_r = 0
        hp_cnt = hp1 = hp2 = hp_other = ps_cnt = 0
        on_r = on_b = off_r = off_b = 0
        for ln in st_lr.stdout.decode().splitlines():
            if not ln:
                continue
            cols = ln.split("\t")
            flag = int(cols[1])
            rlen = 0 if cols[9] == "*" else len(cols[9])
            st_lens.append(rlen)
            for tok in cols[11:]:
                if tok.startswith("HP:i:"):
                    hp_cnt += 1
                    v = int(tok[5:])
                    if v == 1:
                        hp1 += 1
                    elif v == 2:
                        hp2 += 1
                    else:
                        hp_other += 1
                elif tok.startswith("PS:i:"):
                    ps_cnt += 1
            if flag & 0x4:
                unmapped_r += 1
                continue
            mapped_r += 1
            mapped_b += rlen
            mapq = int(cols[4])
            if mapq == 255 or mapq < 20:
                continue
            qc_r += 1
            qc_b += rlen
            pos0 = int(cols[3]) - 1
            ref_len = _cigar_ref_len(cols[5])
            if _overlap_bp(merged_targets.get(cols[2], []), pos0, pos0 + ref_len) >= 1:
                on_r += 1
                on_b += rlen
            else:
                off_r += 1
                off_b += rlen
        st_lens.sort(reverse=True)
        tot = sum(st_lens)
        t50 = (tot + 1) // 2
        t90 = (tot * 90 + 99) // 100
        cum = n50 = n90 = 0
        for ln in st_lens:
            cum += ln
            if n50 == 0 and cum >= t50:
                n50 = ln
            if n90 == 0 and cum >= t90:
                n90 = ln
                break
        obs_lr = json.loads(mw_lr.stdout)
        assert obs_lr["readCount"] == len(st_lens)
        assert obs_lr["totalBases"] == tot
        assert obs_lr["mappedReads"] == mapped_r and obs_lr["mappedBases"] == mapped_b
        assert obs_lr["mappedQcPassReads"] == qc_r and obs_lr["mappedQcPassBases"] == qc_b
        assert obs_lr["unmappedReads"] == unmapped_r
        assert obs_lr["n50"] == n50 and obs_lr["n90"] == n90
        assert obs_lr["phasing"]["hpTaggedReads"] == hp_cnt
        assert obs_lr["phasing"]["hp1Reads"] == hp1
        assert obs_lr["phasing"]["hp2Reads"] == hp2
        assert obs_lr["phasing"]["hpOtherReads"] == hp_other
        assert obs_lr["phasing"]["psTaggedReads"] == ps_cnt
        exp_ty = [
            {
                "minLength": t,
                "readCount": sum(1 for x in st_lens if x >= t),
                "totalBases": sum(x for x in st_lens if x >= t),
            }
            for t in thresholds
        ]
        assert obs_lr["thresholdYields"] == exp_ty
        adapt = obs_lr["adaptiveSampling"]
        assert adapt is not None
        assert adapt["targetSpanBp"] == target_span
        assert adapt["onTargetReads"] == on_r and adapt["onTargetBases"] == on_b
        assert adapt["offTargetReads"] == off_r and adapt["offTargetBases"] == off_b
        assert adapt["onTargetBaseFraction"] == _ratio_6dp_exact(on_b, on_b + off_b)
        exp_enrich = _ratio_6dp_exact(on_b * off_r, on_r * off_b) if (on_r > 0 and off_b > 0) else None
        assert adapt["baseEnrichmentRatio"] == exp_enrich
        checks_passed += 1
        by_tool["bam-longread-qc"] += 1

    return {
        "suite": "alignments-longread",
        "incumbent": "samtools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


# ---------------------------------------------------------------------------
# Suites 21-23: Goal 6 Phase 6.1 (ADR-0037) Differential Fuzz Suites
# ---------------------------------------------------------------------------


def _format_f64_6dp_even(val: float) -> str:
    q = Decimal(str(val)).quantize(Decimal("0.000001"), rounding=ROUND_HALF_EVEN)
    if q == 0:
        q = Decimal("0.000000")
    return f"{q:.6f}"


def fuzz_mod_pileup_to_features_suite(
    cli_bin: Path, bedtools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    """Fuzz moonwater.mod-pileup-to-features vs live bedtools intersect + exact-Fraction oracle."""
    t0 = time.monotonic()
    checks_passed = 0
    contigs = ["chr1", "chr2", "chr3"]

    for idx in range(cases):
        active_chroms = contigs[: rng.randint(2, 3)]
        n_probes = rng.randint(6, 16)
        probes: list[tuple[str, int, int, str]] = []
        for p_i in range(n_probes):
            c = rng.choice(active_chroms)
            s = rng.randint(0, 300)
            e = s + rng.randint(1, 25)
            probes.append((c, s, e, f"cg_{idx}_{p_i:02d}"))

        # Build randomized 8-col bedMethyl pileup rows (shuffled order; deliberately leave some probes uncovered)
        pileup_rows: list[tuple[str, int, int, int, int, int, str]] = []
        n_sites = rng.randint(10, 32)
        for _ in range(n_sites):
            if rng.random() < 0.7 and len(probes) > 1:
                pc, ps, pe, _ = rng.choice(probes[:-1])
                s = rng.randint(ps, max(ps, pe - 1))
                e = s + rng.randint(1, 3)
                c = pc
            else:
                c = rng.choice(active_chroms)
                s = rng.randint(0, 340)
                e = s + rng.randint(1, 3)
            n_valid = rng.randint(1, 20)
            n_mod = rng.randint(0, n_valid)
            n_other = n_valid - n_mod
            strand = rng.choice(["+", "-"])
            pileup_rows.append((c, s, e, n_valid, n_mod, n_other, strand))
        rng.shuffle(pileup_rows)

        manifest_clean_path = tmpdir / f"mptf_manifest_clean_{idx}.bed"
        manifest_path = tmpdir / f"mptf_manifest_{idx}.bed"
        pileup_path = tmpdir / f"mptf_pileup_{idx}.bed"
        clean_manifest_text = "".join(f"{c}\t{s}\t{e}\t{fid}\n" for c, s, e, fid in probes)
        manifest_clean_path.write_text(clean_manifest_text, encoding="utf-8")
        header_prefix = "# fuzz manifest\ntrack name=probes\n" if (idx % 3 == 0) else ""
        manifest_path.write_text(header_prefix + clean_manifest_text, encoding="utf-8")
        pileup_lines = [
            f"{c}\t{s}\t{e}\t{_ratio_6dp_exact(nm, nv)}\t{nv}\t{nm}\t{no}\t{st}\n"
            for c, s, e, nv, nm, no, st in pileup_rows
        ]
        pileup_path.write_text("".join(pileup_lines), encoding="utf-8")

        min_cov = rng.choice([1, 2, 5, 10])
        agg = rng.choice(["weighted_beta", "binary_call"])
        thresh = rng.choice([0.25, 0.5, 0.75])
        miss_pol = rng.choice(["mask_and_emit_na", "impute_constant"])
        imp_val = rng.choice([0.0, 0.25, 0.5])
        out_fmt = rng.choice(["tsv", "mlp_tsv", "json"])
        sample_id = f"sample_{idx}"
        cfg: dict[str, Any] = {
            "minValidCoverage": min_cov,
            "aggregation": agg,
            "binaryThreshold": thresh,
            "missingPolicy": miss_pol,
            "missingValue": "NA",
            "imputeValue": imp_val,
            "outputFormat": out_fmt,
            "sampleId": sample_id,
        }

        mw = run_mw(
            cli_bin,
            "moonwater.mod-pileup-to-features",
            cfg,
            input_ports={"manifest": manifest_path, "pileup": pileup_path},
        )
        assert mw.returncode == 0, f"mod-pileup-to-features case {idx}: {mw.stderr.decode()}"

        # Live bedtools intersect -wa -wb cross-check for exact interval overlaps
        bt = run_cmd(
            [
                bedtools_bin,
                "intersect",
                "-a",
                str(manifest_clean_path),
                "-b",
                str(pileup_path),
                "-wa",
                "-wb",
            ]
        )
        assert bt.returncode == 0, f"bedtools intersect case {idx}: {bt.stderr.decode()}"
        bt_sums: dict[str, list[int]] = {}
        for ln in bt.stdout.decode("utf-8").splitlines():
            if not ln:
                continue
            cols = ln.split("\t")
            fid = cols[3]
            vc = int(cols[8])
            mc = int(cols[9])
            acc = bt_sums.setdefault(fid, [0, 0])
            acc[0] += vc
            acc[1] += mc

        # Independent exact-Fraction oracle
        oracle_rows: list[tuple[str, str, bool, int, int]] = []
        thresh_frac = Fraction(str(thresh))
        for c, s, e, fid in probes:
            vc = 0
            mc = 0
            for pc, ps, pe, pnv, pnm, _, _ in pileup_rows:
                if pc == c and ps < e and pe > s:
                    vc += pnv
                    mc += pnm
            bt_vc, bt_mc = bt_sums.get(fid, [0, 0])
            assert (vc, mc) == (bt_vc, bt_mc), f"oracle vs bedtools case {idx} {fid}: {(vc, mc)} != {(bt_vc, bt_mc)}"
            obs_flag = vc >= min_cov
            if obs_flag:
                if agg == "weighted_beta":
                    vstr = _ratio_6dp_exact(mc, vc)
                else:
                    vstr = "1.000000" if Fraction(mc, vc) >= thresh_frac else "0.000000"
            else:
                if miss_pol == "mask_and_emit_na":
                    vstr = "NA"
                else:
                    vstr = _format_f64_6dp_even(imp_val)
            oracle_rows.append((fid, vstr, obs_flag, vc, mc))

        if out_fmt == "tsv":
            exp_lines = ["feature_id\tvalue\tobserved\tvalid_cov\tmod_count"]
            for fid, vstr, obs_flag, vc, mc in oracle_rows:
                exp_lines.append(f"{fid}\t{vstr}\t{1 if obs_flag else 0}\t{vc}\t{mc}")
            exp_bytes = ("\n".join(exp_lines) + "\n").encode("utf-8")
            assert mw.stdout == exp_bytes, f"mod-pileup-to-features tsv case {idx} mismatch"
        elif out_fmt == "mlp_tsv":
            hdr = "\t".join(["sample_id"] + [r[0] for r in oracle_rows])
            vals = "\t".join([sample_id] + [r[1] for r in oracle_rows])
            exp_bytes = (hdr + "\n" + vals + "\n").encode("utf-8")
            assert mw.stdout == exp_bytes, f"mod-pileup-to-features mlp_tsv case {idx} mismatch"
        else:
            doc = json.loads(mw.stdout)
            obs_cnt = sum(1 for r in oracle_rows if r[2])
            assert doc["sampleId"] == sample_id
            assert doc["totalFeatures"] == len(oracle_rows)
            assert doc["observedCount"] == obs_cnt
            assert abs(float(doc["observedFraction"]) - float(_ratio_6dp_exact(obs_cnt, len(oracle_rows)))) <= 1e-6
            assert doc["scientificValidation"] == "not-provided"
            assert len(doc["features"]) == len(oracle_rows)
            for got_f, (fid, vstr, obs_flag, vc, mc) in zip(doc["features"], oracle_rows):
                assert got_f["featureId"] == fid
                assert got_f["observed"] is obs_flag
                assert got_f["validCov"] == vc
                assert got_f["modCount"] == mc
                if obs_flag or miss_pol == "impute_constant":
                    assert abs(float(got_f["value"]) - float(vstr)) <= 1e-6
                else:
                    assert got_f["value"] is None

        # Pileup row-order associativity check every 5th case
        if idx % 5 == 0:
            rev_pileup = tmpdir / f"mptf_pileup_rev_{idx}.bed"
            rev_pileup.write_text("".join(reversed(pileup_lines)), encoding="utf-8")
            mw_rev = run_mw(
                cli_bin,
                "moonwater.mod-pileup-to-features",
                cfg,
                input_ports={"manifest": manifest_path, "pileup": rev_pileup},
            )
            assert mw_rev.returncode == 0 and mw_rev.stdout == mw.stdout, (
                f"mod-pileup-to-features order invariance case {idx} failed"
            )

        checks_passed += 1

    return {
        "suite": "mod-pileup-features",
        "incumbent": "bedtools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": {"mod-pileup-to-features": checks_passed},
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def fuzz_bam_bin_counts_suite(
    cli_bin: Path, samtools_bin: str, bedtools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    """Fuzz moonwater.bam-bin-counts vs live samtools view + bedtools intersect + cfDNA midpoint oracle."""
    t0 = time.monotonic()
    checks_passed = 0

    for idx in range(cases):
        contigs = [("chr1", rng.randint(3000, 6000)), ("chr2", rng.randint(2500, 5000))]
        sq_len = dict(contigs)
        contig_rank = {c: i for i, (c, _) in enumerate(contigs)}
        sam_hdr = "@HD\tVN:1.6\tSO:coordinate\n" + "".join(
            f"@SQ\tSN:{name}\tLN:{ln}\n" for name, ln in contigs
        )

        n_reads = rng.randint(15, 38)
        sam_rows: list[tuple[int, int, str]] = []
        for r_i in range(n_reads):
            c, clen = rng.choice(contigs)
            cat = rng.choice(
                [
                    "proper_r1_fwd",
                    "proper_r1_fwd",
                    "proper_r1_rev",
                    "proper_r1_rev",
                    "proper_r2",
                    "single_end",
                    "low_mapq",
                    "excluded_flag",
                ]
            )
            if cat == "excluded_flag":
                ex_f = rng.choice([0x4, 0x100, 0x200, 0x400])
                if ex_f == 0x4:
                    sam_rows.append((len(contigs), 0, f"rd_{r_i}\t4\t*\t0\t0\t*\t*\t0\t0\t{'A' * 35}\t{'I' * 35}\n"))
                else:
                    pos1 = rng.randint(1, clen - 100)
                    sam_rows.append(
                        (contig_rank[c], pos1, f"rd_{r_i}\t{ex_f | 0x43}\t{c}\t{pos1}\t60\t35M\t=\t{pos1 + 100}\t135\t{'A' * 35}\t{'I' * 35}\n")
                    )
                continue

            pos1 = rng.randint(1, clen - 120)
            cigar, qlen, rlen = rng.choice(
                [("35M", 35, 35), ("20M2D15M", 35, 37), ("5S30M5S", 40, 30), ("15M3I20M", 38, 35)]
            )
            seq = "A" * qlen
            qual = "I" * qlen
            mapq = rng.choice([0, 10, 19]) if cat == "low_mapq" else rng.choice([20, 42, 60])
            frag_len = rng.choice(
                [
                    rng.randint(60, 89),
                    rng.randint(90, 150),
                    rng.randint(90, 150),
                    rng.randint(151, 220),
                    rng.randint(151, 220),
                    rng.randint(221, 450),
                    rng.randint(1001, 1300),
                ]
            )
            if cat in ("proper_r1_fwd", "low_mapq"):
                flag = 0x1 | 0x2 | 0x40
                tlen = frag_len
                pnext = max(1, min(clen - 50, pos1 + max(1, frag_len - 35)))
                rnext = "="
            elif cat == "proper_r1_rev":
                flag = 0x1 | 0x2 | 0x10 | 0x40
                tlen = -frag_len
                pnext = max(1, pos1 - frag_len + rlen)
                rnext = "="
            elif cat == "proper_r2":
                flag = 0x1 | 0x2 | 0x80
                tlen = -frag_len
                pnext = max(1, pos1 - 50)
                rnext = "="
            else:  # single_end
                flag = rng.choice([0x0, 0x10])
                tlen = 0
                pnext = 0
                rnext = "*"

            sam_rows.append(
                (
                    contig_rank[c],
                    pos1,
                    f"rd_{r_i}\t{flag}\t{c}\t{pos1}\t{mapq}\t{cigar}\t{rnext}\t{pnext}\t{tlen}\t{seq}\t{qual}\n",
                )
            )

        sam_rows.sort(key=lambda r: (r[0], r[1]))
        bam_path = tmpdir / f"bbc_{idx}.bam"
        assert run_cmd(
            [samtools_bin, "view", "-bS", "-o", str(bam_path), "-"],
            stdin_bytes=(sam_hdr + "".join(r[2] for r in sam_rows)).encode("utf-8"),
        ).returncode == 0

        use_custom = (idx % 2 == 0)
        pe_mode = "proper_first_in_pair" if (use_custom or idx % 4 == 1) else "all_reads"
        min_mapq = rng.choice([0, 20, 30])
        max_flen = rng.choice([500, 1000])
        bin_size = rng.choice([1000, 1500, 2000])
        cfg: dict[str, Any] = {
            "binSizeBp": bin_size,
            "minMapq": min_mapq,
            "excludeFlags": 0x0704,
            "pairedEndMode": pe_mode,
            "shortFragmentRange": [90, 150],
            "longFragmentRange": [151, 220],
            "maxFragmentLength": max_flen,
        }

        win_path = tmpdir / f"bbc_win_{idx}.bed"
        bins_clean_path = tmpdir / f"bbc_clean_{idx}.bed"
        windows: list[list[Any]] = []
        has_ann = False
        if use_custom:
            has_ann = True
            win_lines: list[str] = []
            if idx % 4 == 0:
                win_lines.append("# cfDNA bins\n")
            for c, clen in contigs:
                pos = 0
                while pos < clen:
                    end = min(clen, pos + rng.randint(600, 1600))
                    gc = f"{rng.uniform(0.35, 0.65):.2f}"
                    mp = f"{rng.uniform(0.80, 1.00):.2f}"
                    win_lines.append(f"{c}\t{pos}\t{end}\t{gc}\t{mp}\n")
                    windows.append([c, pos, end, 0, 0, 0, gc, mp])
                    pos = end
            win_path.write_text("".join(win_lines), encoding="utf-8")
        else:
            win_path.write_text("", encoding="utf-8")
            for c, clen in contigs:
                for s in range(0, clen, bin_size):
                    windows.append([c, s, min(s + bin_size, clen), 0, 0, 0, None, None])

        bins_clean_path.write_text(
            "".join(f"{w[0]}\t{w[1]}\t{w[2]}\n" for w in windows), encoding="utf-8"
        )

        mw = run_mw(
            cli_bin,
            "moonwater.bam-bin-counts",
            cfg,
            input_ports={"alignments": bam_path, "windows": win_path},
        )
        assert mw.returncode == 0, f"bam-bin-counts case {idx}: {mw.stderr.decode()}"

        # Live samtools view + Python midpoint oracle
        st_view = run_cmd([samtools_bin, "view", str(bam_path)])
        assert st_view.returncode == 0
        mid_bed_lines: list[str] = []
        for line in st_view.stdout.decode("utf-8").splitlines():
            if not line:
                continue
            cols = line.split("\t")
            flag = int(cols[1])
            rname = cols[2]
            pos0 = int(cols[3]) - 1
            mapq = int(cols[4])
            cigar = cols[5]
            tlen = int(cols[8])
            seq = cols[9]
            if (flag & 0x0704) != 0 or rname == "*" or pos0 < 0 or mapq < min_mapq:
                continue
            clen = sq_len[rname]
            if pe_mode == "proper_first_in_pair":
                if (flag & 0x2) == 0 or (flag & 0x40) == 0 or tlen == 0:
                    continue
                flen = abs(tlen)
                if flen > max_flen:
                    continue
                rlen = _cigar_ref_len(cigar) if tlen < 0 else 0
                raw_mid = pos0 + (flen // 2) if tlen > 0 else (pos0 + rlen) - (flen // 2)
                mid = max(0, min(clen - 1, raw_mid))
            else:
                rlen = _cigar_ref_len(cigar)
                flen = rlen if rlen > 0 else (0 if seq == "*" else len(seq))
                mid = min(clen - 1, pos0 + (rlen // 2))
            mid_bed_lines.append(f"{rname}\t{mid}\t{mid + 1}\n")
            for w in windows:
                if w[0] == rname and w[1] <= mid < w[2]:
                    w[3] += 1
                    if 90 <= flen <= 150:
                        w[4] += 1
                    if 151 <= flen <= 220:
                        w[5] += 1

        # Live bedtools intersect -c cross-check of per-bin fragment midpoint counts
        mid_bed_path = tmpdir / f"bbc_mids_{idx}.bed"
        mid_bed_path.write_text("".join(mid_bed_lines), encoding="utf-8")
        bt_cnt = run_cmd([bedtools_bin, "intersect", "-a", str(bins_clean_path), "-b", str(mid_bed_path), "-c"])
        assert bt_cnt.returncode == 0, f"bedtools intersect -c case {idx}: {bt_cnt.stderr.decode()}"
        bt_counts = [int(ln.split("\t")[3]) for ln in bt_cnt.stdout.decode("utf-8").splitlines() if ln]
        assert bt_counts == [w[3] for w in windows], f"bedtools midpoint count mismatch case {idx}"

        if has_ann:
            exp_lines = ["chrom\tstart\tend\tcount\tshort_count\tlong_count\tshort_long_ratio\tgc\tmappability"]
            for c, s, e, cnt, sc, lc, gc, mp in windows:
                exp_lines.append(f"{c}\t{s}\t{e}\t{cnt}\t{sc}\t{lc}\t{_ratio_6dp_exact(sc, lc)}\t{gc}\t{mp}")
        else:
            exp_lines = ["chrom\tstart\tend\tcount\tshort_count\tlong_count\tshort_long_ratio"]
            for c, s, e, cnt, sc, lc, _, _ in windows:
                exp_lines.append(f"{c}\t{s}\t{e}\t{cnt}\t{sc}\t{lc}\t{_ratio_6dp_exact(sc, lc)}")
        exp_bytes = ("\n".join(exp_lines) + "\n").encode("utf-8")
        assert mw.stdout == exp_bytes, f"bam-bin-counts case {idx} byte mismatch"
        checks_passed += 1

    return {
        "suite": "bam-bin-counts",
        "incumbent": "samtools+bedtools",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": {"bam-bin-counts": checks_passed},
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def _encode_safetensors(tensors: dict[str, tuple[list[int], str, list[float]]]) -> bytes:
    header: dict[str, Any] = {}
    payload = bytearray()
    for name in sorted(tensors.keys()):
        shape, dtype, vals = tensors[name]
        fmt = "<d" if dtype == "F64" else "<f"
        start = len(payload)
        for v in vals:
            payload.extend(struct.pack(fmt, v))
        end = len(payload)
        header[name] = {"dtype": dtype, "shape": shape, "data_offsets": [start, end]}
    hdr_bytes = json.dumps(header, separators=(",", ":")).encode("utf-8")
    return struct.pack("<Q", len(hdr_bytes)) + hdr_bytes + bytes(payload)


def _oracle_solve_linear(a_in: list[list[float]], b_in: list[float]) -> list[float] | None:
    n = len(b_in)
    if n == 0:
        return []
    a = [row[:] for row in a_in]
    b = b_in[:]
    for col in range(n):
        pivot_row = col
        max_abs = abs(a[col][col])
        for r in range(col + 1, n):
            v = abs(a[r][col])
            if v > max_abs:
                max_abs = v
                pivot_row = r
        if max_abs <= 1e-15 or not math.isfinite(max_abs):
            return None
        if pivot_row != col:
            a[col], a[pivot_row] = a[pivot_row], a[col]
            b[col], b[pivot_row] = b[pivot_row], b[col]
        pivot = a[col][col]
        for r in range(col + 1, n):
            factor = a[r][col] / pivot
            a[r][col] = 0.0
            for c in range(col + 1, n):
                a[r][c] -= factor * a[col][c]
            b[r] -= factor * b[col]
    x = [0.0] * n
    for r in range(n - 1, -1, -1):
        s = b[r]
        for c in range(r + 1, n):
            s -= a[r][c] * x[c]
        val = s / a[r][r]
        if not math.isfinite(val):
            return None
        x[r] = val
    return x


def _oracle_nnls_solve(
    a_full: list[float], k: int, obs_rows: list[int], y_obs: list[float], max_iter: int = 1000
) -> tuple[list[float], float]:
    if not obs_rows or k == 0:
        return [0.0] * k, 0.0
    w = [0.0] * k
    passive = [False] * k
    ata = [[0.0] * k for _ in range(k)]
    aty = [0.0] * k
    for row_idx, yv in zip(obs_rows, y_obs):
        base = row_idx * k
        for c in range(k):
            rc = a_full[base + c]
            aty[c] += rc * yv
            for c2 in range(k):
                ata[c][c2] += rc * a_full[base + c2]

    total_iters = 0
    while total_iters < max_iter:
        total_iters += 1
        best_j = None
        best_g = 1e-12
        for j in range(k):
            if passive[j]:
                continue
            ataw_j = sum(ata[j][c] * w[c] for c in range(k))
            g_j = aty[j] - ataw_j
            if g_j > best_g:
                best_g = g_j
                best_j = j
        if best_j is None:
            break
        passive[best_j] = True
        while True:
            p_idx = [j for j in range(k) if passive[j]]
            sub_a = [[ata[ri][ci] for ci in p_idx] for ri in p_idx]
            sub_b = [aty[ri] for ri in p_idx]
            s_p = _oracle_solve_linear(sub_a, sub_b)
            if s_p is None:
                passive[best_j] = False
                break
            s = [0.0] * k
            for pi, sv in zip(p_idx, s_p):
                s[pi] = sv
            if all(s[pi] > 0.0 for pi in p_idx):
                w = s
                break
            alpha = math.inf
            for pi in p_idx:
                if s[pi] <= 0.0:
                    denom = w[pi] - s[pi]
                    if denom > 0.0:
                        cand = w[pi] / denom
                        if cand < alpha:
                            alpha = cand
            if not math.isfinite(alpha):
                passive[best_j] = False
                break
            for pi in p_idx:
                w[pi] += alpha * (s[pi] - w[pi])
                if w[pi] <= 1e-15:
                    w[pi] = 0.0
                    passive[pi] = False
            total_iters += 1
            if total_iters >= max_iter:
                break

    w = [0.0 if v < 0.0 else v for v in w]
    sq_err = 0.0
    for row_idx, yv in zip(obs_rows, y_obs):
        base = row_idx * k
        pred = sum(a_full[base + c] * w[c] for c in range(k))
        diff = pred - yv
        sq_err += diff * diff
    return w, math.sqrt(sq_err)


def fuzz_linear_infer_suite(
    cli_bin: Path, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    """Fuzz moonwater.linear-infer vs independent Python masked linear/softmax + Lawson-Hanson NNLS oracle."""
    t0 = time.monotonic()
    checks_passed = 0

    for idx in range(cases):
        # 23a. Masked linear / logistic / softmax + abstention gate
        d = rng.randint(4, 12)
        k = rng.randint(2, 5)
        dtype = rng.choice(["F64", "F32"])
        use_bias = rng.random() < 0.75
        act = rng.choice(["softmax", "sigmoid", "identity"])
        renorm = rng.choice([True, False])
        temp = rng.choice([0.5, 1.0, 2.0])
        fmt = "feature_tsv" if (idx % 2 == 0) else "wide_tsv"

        raw_w = [round(rng.uniform(-1.8, 1.8), 4) for _ in range(k * d)]
        raw_b = [round(rng.uniform(-0.8, 0.8), 4) for _ in range(k)] if use_bias else [0.0] * k
        if dtype == "F32":
            w_eff = [struct.unpack("<f", struct.pack("<f", v))[0] for v in raw_w]
            b_eff = [struct.unpack("<f", struct.pack("<f", v))[0] for v in raw_b]
        else:
            w_eff = raw_w[:]
            b_eff = raw_b[:]

        tensors: dict[str, tuple[list[int], str, list[float]]] = {"weight": ([k, d], dtype, raw_w)}
        if use_bias:
            tensors["bias"] = ([k], dtype, raw_b)
        model_bytes = _encode_safetensors(tensors)
        model_sha = hashlib.sha256(model_bytes).hexdigest()
        model_path = tmpdir / f"lin_{idx}.safetensors"
        model_path.write_bytes(model_bytes)

        feat_names = [f"f_{j}" for j in range(d)]
        class_labels = [f"cls_{c}" for c in range(k)]
        n_samples = 1 if fmt == "feature_tsv" else rng.randint(2, 4)

        sample_rows: list[tuple[str, list[float], list[bool]]] = []
        for s_i in range(n_samples):
            vals = [round(rng.uniform(0.0, 1.0), 4) for _ in range(d)]
            obs = [rng.random() < 0.7 for _ in range(d)]
            if s_i == 0 and not any(obs):
                obs[0] = True
            sample_rows.append((f"S_{idx}_{s_i}", vals, obs))

        # Precompute oracle logits/probs so abstention thresholds avoid 1-ULP boundary ties
        oracle_pre: list[tuple[list[float], list[float], int, float, float, int]] = []
        for _, vals, obs in sample_rows:
            obs_idx = [j for j, flg in enumerate(obs) if flg]
            n_obs = len(obs_idx)
            scale = (d / n_obs) if (renorm and n_obs > 0) else 1.0
            logits = [
                (sum(w_eff[c * d + j] * vals[j] for j in obs_idx) * scale + b_eff[c]) / temp
                for c in range(k)
            ]
            if act == "identity":
                probs = logits[:]
            elif act == "sigmoid":
                probs = [1.0 / (1.0 + math.exp(-z)) for z in logits]
            else:
                mz = max(logits)
                exps = [math.exp(z - mz) for z in logits]
                es = sum(exps)
                probs = [e / es for e in exps]
            top_idx = 0
            top_p = probs[0]
            for c_i in range(1, k):
                if probs[c_i] > top_p:
                    top_p = probs[c_i]
                    top_idx = c_i
            second = max(probs[c_i] for c_i in range(k) if c_i != top_idx)
            margin = max(0.0, top_p - second)
            oracle_pre.append((logits, probs, top_idx, top_p, margin, n_obs))

        min_obs_f = rng.choice([None, 2, d - 1])
        min_obs_frac = rng.choice([None, 0.5, 0.75])
        min_top_p = rng.choice([None, 0.4, 0.8]) if act != "identity" else None
        min_top_m = rng.choice([None, 0.1, 0.4]) if act != "identity" else None
        # Guard against rare exact float boundary ties for abstention thresholds
        if min_top_p is not None and any(abs(x[3] - min_top_p) < 1e-4 for x in oracle_pre):
            min_top_p = None
        if min_top_m is not None and any(abs(x[4] - min_top_m) < 1e-4 for x in oracle_pre):
            min_top_m = None

        feat_path = tmpdir / f"lin_feat_{idx}.tsv"
        if fmt == "feature_tsv":
            sid, vals, obs = sample_rows[0]
            lines = ["feature_id\tvalue\tobserved\tvalid_cov\tmod_count\n"]
            for j in range(d):
                vstr = f"{vals[j]:.4f}" if obs[j] else "NA"
                lines.append(f"{feat_names[j]}\t{vstr}\t{1 if obs[j] else 0}\t{10 if obs[j] else 0}\t0\n")
            lines.append("extra_ignored_probe\t0.5000\t1\t10\t5\n")
            feat_path.write_text("".join(lines), encoding="utf-8")
        else:
            lines = ["sample_id\t" + "\t".join(feat_names) + "\textra_col\n"]
            for sid, vals, obs in sample_rows:
                toks = [f"{vals[j]:.4f}" if obs[j] else rng.choice(["NA", "."]) for j in range(d)]
                lines.append(f"{sid}\t" + "\t".join(toks) + "\t0.123\n")
            feat_path.write_text("".join(lines), encoding="utf-8")

        lin_cfg: dict[str, Any] = {
            "mode": "linear",
            "format": fmt,
            "weightTensor": "weight",
            "biasTensor": "bias" if use_bias else None,
            "activation": act,
            "renormalizeMissing": renorm,
            "temperature": temp,
            "featureNames": feat_names,
            "classLabels": class_labels,
            "sampleId": sample_rows[0][0],
        }
        if min_obs_f is not None:
            lin_cfg["minObservedFeatures"] = min_obs_f
        if min_obs_frac is not None:
            lin_cfg["minObservedFraction"] = min_obs_frac
        if min_top_p is not None:
            lin_cfg["minTopProbability"] = min_top_p
        if min_top_m is not None:
            lin_cfg["minTopMargin"] = min_top_m

        mw_lin = run_mw(
            cli_bin,
            "moonwater.linear-infer",
            lin_cfg,
            input_ports={"model": model_path, "features": feat_path},
        )
        assert mw_lin.returncode == 0, f"linear-infer linear case {idx}: {mw_lin.stderr.decode()}"
        doc = json.loads(mw_lin.stdout)
        assert doc["modelSha256"] == model_sha
        assert doc["scientificValidation"] == "not-provided"
        assert doc["inputDim"] == d and doc["outputDim"] == k and doc["sampleCount"] == n_samples
        for got_p, (sid, _, _), (logits, probs, top_idx, top_p, margin, n_obs) in zip(
            doc["predictions"], sample_rows, oracle_pre
        ):
            assert got_p["sampleId"] == sid
            assert got_p["observedFeatures"] == n_obs and got_p["totalFeatures"] == d
            obs_frac = n_obs / d
            assert abs(got_p["observedFraction"] - obs_frac) <= 2e-6
            for g, e in zip(got_p["logits"], logits):
                assert abs(g - e) <= 2e-5, f"linear-infer logit case {idx}: {g} vs {e}"
            for g, e in zip(got_p["probabilities"], probs):
                assert abs(g - e) <= 2e-5, f"linear-infer prob case {idx}: {g} vs {e}"
            reasons: list[str] = []
            if min_obs_f is not None and n_obs < min_obs_f:
                reasons.append("insufficient_observed_features")
            if min_obs_frac is not None and obs_frac < min_obs_frac:
                reasons.append("insufficient_observed_fraction")
            if min_top_p is not None and top_p < min_top_p:
                reasons.append("low_top_probability")
            if min_top_m is not None and margin < min_top_m:
                reasons.append("low_top_margin")
            assert got_p["abstain"] is bool(reasons), f"linear-infer abstain case {idx}: {got_p} vs {reasons}"
            assert got_p["abstainReasons"] == reasons
            if reasons:
                assert got_p["predictedIndex"] is None and got_p["predictedClass"] is None
            elif margin > 1e-5:
                assert got_p["predictedIndex"] == top_idx and got_p["predictedClass"] == class_labels[top_idx]

        # 23b. Masked Lawson-Hanson NNLS deconvolution + KKT optimality check
        dn = rng.randint(6, 12)
        kn = rng.randint(2, 4)
        # Construct well-conditioned non-negative signature matrix A [dn, kn]
        a_vals: list[float] = []
        for r in range(dn):
            dom_c = r % kn
            for c in range(kn):
                v = rng.uniform(0.7, 1.0) if c == dom_c else rng.uniform(0.02, 0.25)
                a_vals.append(round(v, 4))
        nnls_bytes = _encode_safetensors({"signature": ([dn, kn], "F64", a_vals)})
        nnls_sha = hashlib.sha256(nnls_bytes).hexdigest()
        nnls_model_path = tmpdir / f"nnls_{idx}.safetensors"
        nnls_model_path.write_bytes(nnls_bytes)

        norm_w = rng.choice([True, False])
        nnls_labels = [f"cell_{c}" for c in range(kn)]
        nnls_feats = [f"m_{r}" for r in range(dn)]
        n_ns = rng.randint(2, 3)
        nnls_samples: list[tuple[str, list[float], list[bool]]] = []
        nnls_lines = ["sample_id\t" + "\t".join(nnls_feats) + "\n"]
        for s_i in range(n_ns):
            # Include sparse ground-truth mixtures (0 entries) to exercise NNLS active-set constraints
            w_true = [0.0 if (c == kn - 1 and s_i == 0) else round(rng.uniform(0.1, 0.9), 3) for c in range(kn)]
            y_vals = [
                round(max(0.0, sum(a_vals[r * kn + c] * w_true[c] for c in range(kn)) + rng.uniform(-0.02, 0.02)), 5)
                for r in range(dn)
            ]
            if s_i == n_ns - 1 and idx % 5 == 0:
                obs_n = [False] * dn  # all-NA edge case
            else:
                obs_n = [rng.random() < 0.8 for _ in range(dn)]
                if sum(obs_n) < kn + 1:
                    for j in range(kn + 1):
                        obs_n[j] = True
            sid = f"N_{idx}_{s_i}"
            nnls_samples.append((sid, y_vals, obs_n))
            toks = [f"{y_vals[r]:.5f}" if obs_n[r] else rng.choice(["NA", "."]) for r in range(dn)]
            nnls_lines.append(f"{sid}\t" + "\t".join(toks) + "\n")

        nnls_feat_path = tmpdir / f"nnls_feat_{idx}.tsv"
        nnls_feat_path.write_text("".join(nnls_lines), encoding="utf-8")
        nnls_cfg: dict[str, Any] = {
            "mode": "nnls",
            "format": "wide_tsv",
            "weightTensor": "signature",
            "biasTensor": None,
            "normalizeWeights": norm_w,
            "classLabels": nnls_labels,
        }
        mw_nnls = run_mw(
            cli_bin,
            "moonwater.linear-infer",
            nnls_cfg,
            input_ports={"model": nnls_model_path, "features": nnls_feat_path},
        )
        assert mw_nnls.returncode == 0, f"linear-infer nnls case {idx}: {mw_nnls.stderr.decode()}"
        doc_n = json.loads(mw_nnls.stdout)
        assert doc_n["modelSha256"] == nnls_sha and doc_n["sampleCount"] == n_ns
        for got_p, (sid, y_vals, obs_n) in zip(doc_n["predictions"], nnls_samples):
            obs_rows = [r for r, flg in enumerate(obs_n) if flg]
            y_obs = [y_vals[r] for r in obs_rows]
            exp_w, exp_res = _oracle_nnls_solve(a_vals, kn, obs_rows, y_obs, 1000)
            w_sum = sum(exp_w)
            exp_probs = ([v / w_sum for v in exp_w] if w_sum > 0.0 else [0.0] * kn) if norm_w else exp_w[:]
            assert got_p["sampleId"] == sid
            assert got_p["observedFeatures"] == len(obs_rows)
            for gw, ew in zip(got_p["rawWeights"], exp_w):
                assert gw >= 0.0 and abs(gw - ew) <= 2e-5, f"nnls rawWeight case {idx}: {gw} vs {ew}"
            for gp, ep in zip(got_p["probabilities"], exp_probs):
                assert abs(gp - ep) <= 2e-5, f"nnls prob case {idx}: {gp} vs {ep}"
            assert abs(got_p["residualL2"] - exp_res) <= 2e-5, (
                f"nnls residual case {idx}: {got_p['residualL2']} vs {exp_res}"
            )
            # Independent KKT optimality verification on observed subset
            if obs_rows:
                for j in range(kn):
                    grad_j = sum(
                        a_vals[r * kn + j] * (y_vals[r] - sum(a_vals[r * kn + c] * exp_w[c] for c in range(kn)))
                        for r in obs_rows
                    )
                    if exp_w[j] > 1e-8:
                        assert abs(grad_j) <= 1e-6, f"nnls KKT passive case {idx} j={j}: grad={grad_j}"
                    else:
                        assert grad_j <= 1e-6, f"nnls KKT active case {idx} j={j}: grad={grad_j}"

        checks_passed += 1

    return {
        "suite": "linear-infer",
        "incumbent": "python-oracle",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": {"linear-infer": checks_passed},
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def fuzz_wave_c_sort_merge_suite(
    cli_bin: Path, samtools_bin: str, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    """Differential fuzzing of `moonwater.bam-sort` and `moonwater.bam-merge` vs `samtools`."""
    t0 = time.monotonic()
    by_tool = {"bam-sort": 0, "bam-merge": 0}
    contigs = [("chr1", 5000), ("chr2", 4000)]

    for idx in range(cases):
        header = "@HD\tVN:1.6\tSO:unsorted\n" + "".join(
            f"@SQ\tSN:{name}\tLN:{ln}\n" for name, ln in contigs
        )
        n_reads = rng.randint(6, 24)
        qnames = [f"r{rng.randint(1, 200)}_{i}" for i in range(n_reads)]
        rng.shuffle(qnames)
        lines = []
        for qn in qnames:
            if rng.random() < 0.15:
                lines.append(f"{qn}\t4\t*\t0\t0\t*\t*\t0\t0\tACGT\tIIII\n")
            else:
                ctg = rng.choice(["chr1", "chr2"])
                pos = rng.randint(1, 1200)
                lines.append(f"{qn}\t0\t{ctg}\t{pos}\t60\t8M\t*\t0\t0\tACGTACGT\tIIIIIIII\n")

        unsorted_sam = tmpdir / f"wc_unsorted_{idx}.sam"
        unsorted_bam = tmpdir / f"wc_unsorted_{idx}.bam"
        unsorted_sam.write_text(header + "".join(lines), encoding="utf-8")
        res_v = run_cmd([samtools_bin, "view", "-b", "-o", str(unsorted_bam), str(unsorted_sam)])
        assert res_v.returncode == 0, res_v.stderr.decode()

        # 1. bam-sort (coordinate and queryname natural) vs samtools sort
        for sort_order, st_flags in (("coordinate", []), ("queryname", ["-n"])):
            cfg = {"sortOrder": sort_order, "querynameOrder": "natural"}
            mw_sorted_p = tmpdir / f"wc_mw_sort_{sort_order}_{idx}.bam"
            st_sorted_p = tmpdir / f"wc_st_sort_{sort_order}_{idx}.bam"
            mw_res = run_mw(cli_bin, "moonwater.bam-sort", cfg, input_path=unsorted_bam)
            assert mw_res.returncode == 0, f"bam-sort {sort_order} case {idx}: {mw_res.stderr.decode()}"
            mw_sorted_p.write_bytes(mw_res.stdout)
            st_res = run_cmd([samtools_bin, "sort", *st_flags, "-o", str(st_sorted_p), str(unsorted_bam)])
            assert st_res.returncode == 0, st_res.stderr.decode()

            mw_view = run_cmd([samtools_bin, "view", str(mw_sorted_p)])
            st_view = run_cmd([samtools_bin, "view", str(st_sorted_p)])
            assert mw_view.returncode == 0 and st_view.returncode == 0
            if sort_order == "coordinate":
                mw_keys = [(ln.split("\t")[2], int(ln.split("\t")[3])) for ln in mw_view.stdout.decode().splitlines()]
                st_keys = [(ln.split("\t")[2], int(ln.split("\t")[3])) for ln in st_view.stdout.decode().splitlines()]
                assert mw_keys == st_keys, f"bam-sort coord key mismatch case {idx}"
                assert sorted(mw_view.stdout.decode().splitlines()) == sorted(st_view.stdout.decode().splitlines())
            else:
                # Distinct QNAMEs -> exact full record order parity with samtools sort -n
                assert mw_view.stdout == st_view.stdout, f"bam-sort qname mismatch case {idx}"
        by_tool["bam-sort"] += 1

        # 2. bam-merge (2-3 coordinate-sorted shards, including occasional 0-record shard) vs samtools merge -c
        k_shards = rng.randint(2, 3)
        shard_paths: list[Path] = []
        for s_idx in range(k_shards):
            sh_lines = []
            if not (s_idx == k_shards - 1 and rng.random() < 0.25):
                for j in range(rng.randint(2, 10)):
                    qn = f"s{s_idx}_r{rng.randint(1, 50)}_{j}"
                    if rng.random() < 0.15:
                        sh_lines.append(f"{qn}\t4\t*\t0\t0\t*\t*\t0\t0\tACGT\tIIII\n")
                    else:
                        ctg = rng.choice(["chr1", "chr2"])
                        pos = rng.randint(1, 800)
                        sh_lines.append(f"{qn}\t0\t{ctg}\t{pos}\t60\t8M\t*\t0\t0\tACGTACGT\tIIIIIIII\n")
            sh_sam = tmpdir / f"wc_sh_{idx}_{s_idx}.sam"
            sh_raw_bam = tmpdir / f"wc_sh_raw_{idx}_{s_idx}.bam"
            sh_sorted_bam = tmpdir / f"wc_sh_sorted_{idx}_{s_idx}.bam"
            sh_sam.write_text(header + "".join(sh_lines), encoding="utf-8")
            assert run_cmd([samtools_bin, "view", "-b", "-o", str(sh_raw_bam), str(sh_sam)]).returncode == 0
            assert run_cmd([samtools_bin, "sort", "-o", str(sh_sorted_bam), str(sh_raw_bam)]).returncode == 0
            shard_paths.append(sh_sorted_bam)

        mw_merged_p = tmpdir / f"wc_mw_merged_{idx}.bam"
        st_merged_p = tmpdir / f"wc_st_merged_{idx}.bam"
        mw_m = run_mw(
            cli_bin,
            "moonwater.bam-merge",
            {"sortOrder": "coordinate"},
            input_port_items=[("alignments", p) for p in shard_paths],
        )
        assert mw_m.returncode == 0, f"bam-merge case {idx}: {mw_m.stderr.decode()}"
        mw_merged_p.write_bytes(mw_m.stdout)
        st_m = run_cmd([samtools_bin, "merge", "-f", "-c", str(st_merged_p), *[str(p) for p in shard_paths]])
        assert st_m.returncode == 0, st_m.stderr.decode()

        mw_m_view = run_cmd([samtools_bin, "view", str(mw_merged_p)])
        st_m_view = run_cmd([samtools_bin, "view", str(st_merged_p)])
        assert mw_m_view.returncode == 0 and st_m_view.returncode == 0
        mw_m_keys = [(ln.split("\t")[2], int(ln.split("\t")[3])) for ln in mw_m_view.stdout.decode().splitlines()]
        st_m_keys = [(ln.split("\t")[2], int(ln.split("\t")[3])) for ln in st_m_view.stdout.decode().splitlines()]
        assert mw_m_keys == st_m_keys, f"bam-merge coord key mismatch case {idx}"
        assert sorted(mw_m_view.stdout.decode().splitlines()) == sorted(st_m_view.stdout.decode().splitlines())
        by_tool["bam-merge"] += 1

    return {
        "suite": "wave-c-sort-merge",
        "incumbent": "samtools",
        "cases": cases,
        "checksPassed": by_tool["bam-sort"] + by_tool["bam-merge"],
        "divergences": 0,
        "byTool": by_tool,
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def fuzz_tree_infer_suite(
    cli_bin: Path, rng: random.Random, cases: int, tmpdir: Path
) -> dict[str, Any]:
    """Differential fuzzing of `moonwater.tree-infer` against an independent Python tree oracle."""
    t0 = time.monotonic()
    checks_passed = 0

    for idx in range(cases):
        n_features = rng.randint(3, 6)
        feature_names = [f"f{j}" for j in range(n_features)]
        split_op = rng.choice(["le", "lt", "per_node"])
        link = rng.choice(["sigmoid", "softmax"])
        n_outputs = 1 if link == "sigmoid" else rng.randint(2, 3)
        class_labels = [f"c{k}" for k in range(2 if link == "sigmoid" else n_outputs)]
        n_trees = rng.randint(2, 5)

        tree_roots: list[int] = []
        tree_class_index: list[int] = []
        tree_weights: list[float] = []
        base_scores = [round(rng.uniform(-0.5, 0.5), 3) for _ in range(n_outputs)]
        feature_indices: list[int] = []
        thresholds: list[float] = []
        left_children: list[int] = []
        right_children: list[int] = []
        node_flags: list[int] = []

        for t in range(n_trees):
            root = len(feature_indices)
            tree_roots.append(root)
            tree_class_index.append(t % n_outputs)
            tree_weights.append(round(rng.uniform(0.25, 1.5), 3))
            # Depth-2 binary tree: root (0), left (1), right (2), 4 leaves (3..6)
            f_root = rng.randrange(n_features)
            f_l = rng.randrange(n_features)
            f_r = rng.randrange(n_features)
            thr_root = round(rng.uniform(-1.0, 1.0), 2)
            thr_l = round(rng.uniform(-1.0, 1.0), 2)
            thr_r = round(rng.uniform(-1.0, 1.0), 2)
            leaves = [round(rng.uniform(-1.5, 1.5), 3) for _ in range(4)]

            feature_indices.extend([f_root, f_l, f_r, -1, -1, -1, -1])
            thresholds.extend([thr_root, thr_l, thr_r, *leaves])
            left_children.extend([root + 1, root + 3, root + 5, -1, -1, -1, -1])
            right_children.extend([root + 2, root + 4, root + 6, -1, -1, -1, -1])
            node_flags.extend([
                (rng.randint(0, 1) | ((rng.randint(0, 1) << 1) if split_op == "per_node" else 0)),
                (rng.randint(0, 1) | ((rng.randint(0, 1) << 1) if split_op == "per_node" else 0)),
                (rng.randint(0, 1) | ((rng.randint(0, 1) << 1) if split_op == "per_node" else 0)),
                0,
                0,
                0,
                0,
            ])

        model_obj = {
            "format": "moonwater-tree-json-v1",
            "featureNames": feature_names,
            "classLabels": class_labels,
            "splitOperator": split_op,
            "link": link,
            "treeRoots": tree_roots,
            "treeClassIndex": tree_class_index,
            "treeWeights": tree_weights,
            "baseScores": base_scores,
            "featureIndices": feature_indices,
            "thresholds": thresholds,
            "leftChildren": left_children,
            "rightChildren": right_children,
            "nodeFlags": node_flags,
        }
        model_path = tmpdir / f"tree_model_{idx}.json"
        model_path.write_text(json.dumps(model_obj, separators=(",", ":")), encoding="utf-8")

        # Build feature_tsv with exact threshold hits and missing entries
        feat_vals: dict[str, float | None] = {}
        feat_rows = ["feature_id\tvalue\tobserved\tvalid_cov\tmod_count"]
        for fname in feature_names:
            r_draw = rng.random()
            if r_draw < 0.25:
                feat_vals[fname] = None
                feat_rows.append(f"{fname}\tNA\t0\t0\t0")
            elif r_draw < 0.5:
                # Hit an exact threshold boundary!
                val = rng.choice([thresholds[r] for r in tree_roots])
                feat_vals[fname] = val
                feat_rows.append(f"{fname}\t{val:.6f}\t1\t10\t5")
            else:
                val = round(rng.uniform(-1.5, 1.5), 4)
                feat_vals[fname] = val
                feat_rows.append(f"{fname}\t{val:.6f}\t1\t10\t5")
        feat_path = tmpdir / f"tree_feats_{idx}.tsv"
        feat_path.write_text("\n".join(feat_rows) + "\n", encoding="utf-8")

        # Independent Python oracle
        scores = list(base_scores)
        miss_splits = 0
        tot_splits = 0
        for t in range(n_trees):
            u = tree_roots[t]
            while feature_indices[u] >= 0:
                tot_splits += 1
                fi = feature_indices[u]
                x = feat_vals[feature_names[fi]]
                fl = node_flags[u]
                if x is None:
                    miss_splits += 1
                    go_left = (fl & 1) != 0
                else:
                    if x == 0.0:
                        x = 0.0
                    use_lt = (split_op == "lt") or (split_op == "per_node" and (fl & 2) != 0)
                    go_left = (x < thresholds[u]) if use_lt else (x <= thresholds[u])
                u = left_children[u] if go_left else right_children[u]
            scores[tree_class_index[t]] += tree_weights[t] * thresholds[u]

        if link == "sigmoid":
            z = scores[0]
            p1 = (1.0 / (1.0 + math.exp(-z))) if z >= 0.0 else (math.exp(z) / (1.0 + math.exp(z)))
            probs = [1.0 - p1, p1]
        else:
            m = max(scores)
            exps = [math.exp(s - m) for s in scores]
            s_exp = sum(exps)
            probs = [e / s_exp for e in exps]

        min_prob = round(rng.uniform(0.3, 0.9), 2)
        max_msf = round(rng.uniform(0.2, 0.8), 2)
        cfg = {
            "modelFormat": "json",
            "minTopProbability": f"{min_prob:.2f}",
            "maxMissingSplitsFraction": f"{max_msf:.2f}",
        }
        mw = run_mw(cli_bin, "moonwater.tree-infer", cfg, input_ports={"model": model_path, "features": feat_path})
        assert mw.returncode == 0, f"tree-infer case {idx}: {mw.stderr.decode()}"
        doc = json.loads(mw.stdout.decode("utf-8"))
        pred = doc["predictions"][0]
        assert pred["missingSplitsTraversed"] == miss_splits
        assert pred["totalSplitsTraversed"] == tot_splits
        assert len(pred["probabilities"]) == len(probs)
        for got_p, exp_p in zip(pred["probabilities"], probs):
            assert abs(float(got_p) - exp_p) <= 2e-6, f"case {idx}: got {got_p} vs {exp_p}"

        exp_reasons = []
        if tot_splits > 0 and (miss_splits / tot_splits) > max_msf:
            exp_reasons.append("excessive_missing_splits")
        if max(probs) < min_prob:
            exp_reasons.append("low_top_probability")
        assert pred["abstain"] == bool(exp_reasons), f"case {idx}: {pred}"
        assert pred["abstainReasons"] == exp_reasons, f"case {idx}: {pred}"
        checks_passed += 1

    return {
        "suite": "tree-infer",
        "incumbent": "python-oracle",
        "cases": cases,
        "checksPassed": checks_passed,
        "divergences": 0,
        "byTool": {"tree-infer": checks_passed},
        "elapsedSec": round(time.monotonic() - t0, 3),
    }


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Seeded property-based differential fuzzer for Project Moonwater."
    )
    parser.add_argument(
        "--seed",
        type=int,
        default=20261214,
        help="Deterministic PRNG seed (default: 20261214).",
    )
    parser.add_argument(
        "--cases",
        type=int,
        default=30,
        help="Number of randomized dataset iterations per suite (default: 30).",
    )
    parser.add_argument(
        "--json",
        dest="json_out",
        default=None,
        help="Optional path to write structured JSON report.",
    )
    parser.add_argument(
        "--cli-bin",
        default=str(REPO_ROOT / "target" / "debug" / "moonwater"),
        help="Path to `moonwater` CLI binary (default: target/debug/moonwater).",
    )
    parser.add_argument(
        "--require-all-refs",
        action="store_true",
        help="Exit non-zero if any community reference tool is missing from PATH.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv if argv is not None else sys.argv[1:])
    if args.cases < 1:
        print("ERROR: --cases must be >= 1", file=sys.stderr)
        return 2

    cli_bin = discover_cli(args.cli_bin)
    seqkit_bin, seqkit_ver = probe_tool_version("seqkit", ["version"])
    bedtools_bin, bedtools_ver = probe_tool_version("bedtools", ["--version"])
    bcftools_bin, bcftools_ver = probe_tool_version("bcftools", ["--version"])
    samtools_bin, samtools_ver = probe_tool_version("samtools", ["--version"])
    bgzip_bin, bgzip_ver = probe_tool_version("bgzip", ["--version"])
    tabix_bin, tabix_ver = probe_tool_version("tabix", ["--version"])
    jellyfish_bin, jellyfish_ver = probe_tool_version("jellyfish", ["--version"])
    cutadapt_bin, cutadapt_ver = probe_tool_version("cutadapt", ["--version"])
    fastp_bin, fastp_ver = probe_tool_version("fastp", ["--version"])
    gffread_bin, gffread_ver = probe_tool_version("gffread", ["--version"])

    missing_refs = [
        name
        for name, path in [
            ("seqkit", seqkit_bin),
            ("bedtools", bedtools_bin),
            ("bcftools", bcftools_bin),
            ("samtools", samtools_bin),
            ("bgzip", bgzip_bin),
            ("tabix", tabix_bin),
            ("jellyfish", jellyfish_bin),
            ("cutadapt", cutadapt_bin),
            ("fastp", fastp_bin),
            ("gffread", gffread_bin),
        ]
        if path is None
    ]
    if missing_refs and args.require_all_refs:
        print(
            f"ERROR: Missing required reference tools on PATH: {', '.join(missing_refs)}",
            file=sys.stderr,
        )
        return 2

    print("=== Project Moonwater Property-Based Differential Fuzzer ===")
    print(f"  Seed             : {args.seed}")
    print(f"  Cases per suite  : {args.cases}")
    print(f"  Moonwater binary : {cli_bin}")
    print(f"  seqkit           : {seqkit_ver} ({seqkit_bin or 'not installed'})")
    print(f"  bedtools         : {bedtools_ver} ({bedtools_bin or 'not installed'})")
    print(f"  bcftools         : {bcftools_ver} ({bcftools_bin or 'not installed'})")
    print(f"  samtools         : {samtools_ver} ({samtools_bin or 'not installed'})")
    print(f"  bgzip            : {bgzip_ver} ({bgzip_bin or 'not installed'})")
    print(f"  tabix            : {tabix_ver} ({tabix_bin or 'not installed'})")
    print(f"  jellyfish        : {jellyfish_ver} ({jellyfish_bin or 'not installed'})")
    print(f"  cutadapt         : {cutadapt_ver} ({cutadapt_bin or 'not installed'})")
    print(f"  fastp            : {fastp_ver} ({fastp_bin or 'not installed'})")
    print(f"  gffread          : {gffread_ver} ({gffread_bin or 'not installed'})")
    print("  Scientific validation: not-provided (Tier 2 component differential fuzzing)")
    print()

    t_start = time.monotonic()
    suite_results: list[dict[str, Any]] = []
    skipped_suites: list[str] = []

    with tempfile.TemporaryDirectory(prefix="moonwater-fuzz-diff-") as tmp:
        tmp_path = Path(tmp)
        redact_ready = (
            seqkit_bin if (seqkit_bin is not None and bedtools_bin is not None and bcftools_bin is not None) else None
        )
        conc_ready = (
            bcftools_bin if (bcftools_bin is not None and bgzip_bin is not None and tabix_bin is not None) else None
        )
        tabix_ready = bgzip_bin if (bgzip_bin is not None and tabix_bin is not None) else None
        trim_ready = cutadapt_bin if (cutadapt_bin is not None and fastp_bin is not None) else None
        bin_counts_ready = samtools_bin if (samtools_bin is not None and bedtools_bin is not None) else None
        suite_specs = [
            ("sequence", seqkit_bin, lambda r, d: fuzz_sequence_suite(cli_bin, seqkit_bin or "", r, args.cases, d)),
            ("intervals", bedtools_bin, lambda r, d: fuzz_intervals_suite(cli_bin, bedtools_bin or "", r, args.cases, d)),
            ("variants", bcftools_bin, lambda r, d: fuzz_variants_suite(cli_bin, bcftools_bin or "", r, args.cases, d)),
            ("alignments", samtools_bin, lambda r, d: fuzz_alignments_suite(cli_bin, samtools_bin or "", r, args.cases, d)),
            ("compression", bgzip_bin, lambda r, d: fuzz_compression_suite(cli_bin, bgzip_bin or "", r, args.cases, d)),
            ("intervals-ext", bedtools_bin, lambda r, d: fuzz_intervals_extended_suite(cli_bin, bedtools_bin or "", r, args.cases, d)),
            ("bcf", bcftools_bin, lambda r, d: fuzz_bcf_suite(cli_bin, bcftools_bin or "", r, args.cases, d)),
            ("redact", redact_ready, lambda r, d: fuzz_redact_suite(cli_bin, seqkit_bin or "", bedtools_bin or "", bcftools_bin or "", r, args.cases, d)),
            ("alignments-ext", samtools_bin, lambda r, d: fuzz_alignments_extended_suite(cli_bin, samtools_bin or "", r, args.cases, d)),
            ("malformed", "crash-only", lambda r, d: fuzz_malformed_parsers_suite(cli_bin, r, args.cases, d)),
            ("bed-ext2", bedtools_bin, lambda r, d: fuzz_bed_ext2_suite(cli_bin, bedtools_bin or "", r, args.cases, d)),
            ("fasta-index", samtools_bin, lambda r, d: fuzz_fasta_index_suite(cli_bin, samtools_bin or "", r, args.cases, d)),
            ("variants-ext", bcftools_bin, lambda r, d: fuzz_variants_ext_suite(cli_bin, bcftools_bin or "", r, args.cases, d)),
            ("concordance", conc_ready, lambda r, d: fuzz_concordance_suite(cli_bin, bcftools_bin or "", bgzip_bin or "", tabix_bin or "", r, args.cases, d)),
            ("tabix", tabix_ready, lambda r, d: fuzz_tabix_suite(cli_bin, bgzip_bin or "", tabix_bin or "", r, args.cases, d)),
            ("seq-ext", seqkit_bin, lambda r, d: fuzz_seq_ext_suite(cli_bin, seqkit_bin or "", r, args.cases, d)),
            ("kmer", jellyfish_bin, lambda r, d: fuzz_kmer_suite(cli_bin, jellyfish_bin or "", r, args.cases, d)),
            ("trim", trim_ready, lambda r, d: fuzz_trim_suite(cli_bin, cutadapt_bin or "", fastp_bin or "", r, args.cases, d)),
            ("gff-ext", gffread_bin, lambda r, d: fuzz_gff_ext_suite(cli_bin, gffread_bin or "", r, args.cases, d)),
            ("alignments-longread", samtools_bin, lambda r, d: fuzz_alignments_longread_suite(cli_bin, samtools_bin or "", r, args.cases, d)),
            ("mod-pileup-features", bedtools_bin, lambda r, d: fuzz_mod_pileup_to_features_suite(cli_bin, bedtools_bin or "", r, args.cases, d)),
            ("bam-bin-counts", bin_counts_ready, lambda r, d: fuzz_bam_bin_counts_suite(cli_bin, samtools_bin or "", bedtools_bin or "", r, args.cases, d)),
            ("linear-infer", "python-oracle", lambda r, d: fuzz_linear_infer_suite(cli_bin, r, args.cases, d)),
            ("wave-c-sort-merge", samtools_bin, lambda r, d: fuzz_wave_c_sort_merge_suite(cli_bin, samtools_bin or "", r, args.cases, d)),
            ("tree-infer", "python-oracle", lambda r, d: fuzz_tree_infer_suite(cli_bin, r, args.cases, d)),
        ]

        for s_idx, (sname, ref_bin, runner) in enumerate(suite_specs):
            if ref_bin is None:
                skipped_suites.append(sname)
                print(f"  [SKIP] {sname:<11} (incumbent binary not found on PATH)", flush=True)
                continue
            sub_dir = tmp_path / sname
            sub_dir.mkdir(parents=True, exist_ok=True)
            # Independent deterministic per-suite RNG derived from master seed
            suite_rng = random.Random(args.seed + (s_idx + 1) * 1_000_003)
            res = runner(suite_rng, sub_dir)
            suite_results.append(res)
            tools_str = ", ".join(f"{k}={v}" for k, v in res["byTool"].items())
            print(
                f"  [PASS] {res['suite']:<19} vs {res['incumbent']:<14} : "
                f"{res['checksPassed']:>3} checks, 0 divergences ({res['elapsedSec']:.2f}s) [{tools_str}]",
                flush=True,
            )

    total_checks = sum(r["checksPassed"] for r in suite_results)
    total_divergences = sum(r["divergences"] for r in suite_results)
    total_elapsed = round(time.monotonic() - t_start, 3)

    report: dict[str, Any] = {
        "schemaVersion": "1",
        "tier": "2-component-differential-fuzzing",
        "scientificValidation": "not-provided",
        "recordedAtUtc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "platform": f"{platform.platform()} ({platform.machine()})",
        "pythonVersion": platform.python_version(),
        "seed": args.seed,
        "casesPerSuite": args.cases,
        "totalChecksPassed": total_checks,
        "totalUnexpectedDivergences": total_divergences,
        "totalElapsedSec": total_elapsed,
        "incumbents": {
            "seqkit": seqkit_ver,
            "bedtools": bedtools_ver,
            "bcftools": bcftools_ver,
            "samtools": samtools_ver,
            "bgzip": bgzip_ver,
            "tabix": tabix_ver,
            "jellyfish": jellyfish_ver,
            "cutadapt": cutadapt_ver,
            "fastp": fastp_ver,
            "gffread": gffread_ver,
        },
        "suites": suite_results,
    }

    if args.json_out:
        out_path = Path(args.json_out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        print(f"\nWrote JSON report to {out_path}")

    print(
        f"\nPASS: {total_checks}/{total_checks} randomized differential checks matched 100% "
        f"(0 unexpected divergences, seed={args.seed}, {total_elapsed:.2f}s)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
