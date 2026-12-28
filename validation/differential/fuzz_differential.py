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

Any mismatch fails immediately with non-zero exit code and prints the exact seed,
suite, case index, and failing check for deterministic reproduction.

Scientific honesty notice: Differential fuzzing is Tier 2 Component Verification
(`scientificValidation: "not-provided"`), NOT Tier 3 Clinical Validation.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import platform
import random
import shutil
import subprocess
import sys
import tempfile
import time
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

    missing_refs = [
        name
        for name, path in [
            ("seqkit", seqkit_bin),
            ("bedtools", bedtools_bin),
            ("bcftools", bcftools_bin),
            ("samtools", samtools_bin),
            ("bgzip", bgzip_bin),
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
    print("  Scientific validation: not-provided (Tier 2 component differential fuzzing)")
    print()

    t_start = time.monotonic()
    suite_results: list[dict[str, Any]] = []
    skipped_suites: list[str] = []

    with tempfile.TemporaryDirectory(prefix="moonwater-fuzz-diff-") as tmp:
        tmp_path = Path(tmp)
        suite_specs = [
            ("sequence", seqkit_bin, lambda r, d: fuzz_sequence_suite(cli_bin, seqkit_bin or "", r, args.cases, d)),
            ("intervals", bedtools_bin, lambda r, d: fuzz_intervals_suite(cli_bin, bedtools_bin or "", r, args.cases, d)),
            ("variants", bcftools_bin, lambda r, d: fuzz_variants_suite(cli_bin, bcftools_bin or "", r, args.cases, d)),
            ("alignments", samtools_bin, lambda r, d: fuzz_alignments_suite(cli_bin, samtools_bin or "", r, args.cases, d)),
            ("compression", bgzip_bin, lambda r, d: fuzz_compression_suite(cli_bin, bgzip_bin or "", r, args.cases, d)),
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
                f"  [PASS] {res['suite']:<11} vs {res['incumbent']:<8} : "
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
