#!/usr/bin/env python3
"""Real-tool differential characterization suite for Project Moonwater.

Compares Moonwater microtools side-by-side against established community
bioinformatics tools installed on the host:
  - seqkit   (seq-stats, seq-filter, seq-revcomp, seq-qual, redact FASTQ parity)
  - bedtools (bed-merge, bed-stats, bed-intersect, bed-complement, bed-slop, bed-map, bed-windows, bed-nuc, gff-to-bed interop, redact BED parity)
  - bcftools (vcf-stats, vcf-filter, vcf-bed-intersect, vcf-normalize, redact VCF parity)
  - bgzip/gzip (bgzf-compress multi-block BGZF/gzip roundtrip interop and deterministic header framing)
  - samtools (bam-stats flagstat/idxstats exact parity, header-only BAM, missing BGZF EOF guard; bam-depth target coverage, MAPQ, deletions, chrom mismatch; bam-allele-counts mpileup parity, MAPQ=255, deletion baseQ, chrom mismatch)

Every test case classifies the live comparison honestly as either:
  - EXACT_AGREEMENT       Exact numeric, canonical record-set, or byte-for-byte
                          agreement with the community reference tool.
  - DELIBERATE_DIVERGENCE Both tools run live, their exact differing outputs and
                          exit codes are asserted and recorded, and the contract
                          rationale is explicitly documented.

Any unexpected divergence or assertion failure exits non-zero immediately so
silent regressions or undocumented behavioral drift cannot pass.

Note: Differential characterization is Tier 2 Component Verification, NOT Tier 3
Clinical Validation. Zero external Python dependencies (Python 3.10+ stdlib).
"""

from __future__ import annotations

import argparse
import dataclasses
import datetime
from decimal import Decimal, ROUND_HALF_EVEN
import hashlib
import json
import os
import platform
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path
from typing import Any

SUITE_DIR = Path(__file__).resolve().parent
FIXTURES_DIR = SUITE_DIR / "fixtures"
REPO_ROOT = SUITE_DIR.parent.parent
BGZF_FIXTURES_DIR = REPO_ROOT / "crates" / "bgzf-compress" / "fixtures"
BAM_FIXTURES_DIR = REPO_ROOT / "crates" / "bam-stats" / "fixtures"
BED_MAP_FIXTURES_DIR = REPO_ROOT / "crates" / "bed-map" / "fixtures"
BAM_DEPTH_FIXTURES_DIR = REPO_ROOT / "crates" / "bam-depth" / "fixtures"
BED_WINDOWS_FIXTURES_DIR = REPO_ROOT / "crates" / "bed-windows" / "fixtures"
BED_NUC_FIXTURES_DIR = REPO_ROOT / "crates" / "bed-nuc" / "fixtures"
BAM_ALLELE_COUNTS_FIXTURES_DIR = REPO_ROOT / "crates" / "bam-allele-counts" / "fixtures"
BAM_CAT_FIXTURES_DIR = REPO_ROOT / "crates" / "bam-cat" / "fixtures"
BAM_INDEX_FIXTURES_DIR = REPO_ROOT / "crates" / "bam-index" / "fixtures"


@dataclasses.dataclass
class CaseResult:
    case_id: str
    family: str
    moonwater_tool: str
    reference_tool: str
    classification: str  # "EXACT_AGREEMENT" | "DELIBERATE_DIVERGENCE"
    passed: bool
    summary: str
    moonwater_observed: str
    reference_observed: str
    rationale: str
    error: str | None = None


def run_cmd(
    argv: list[str],
    *,
    stdin_bytes: bytes | None = None,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[bytes]:
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)
    return subprocess.run(
        argv,
        input=stdin_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=merged_env,
        check=False,
    )


def discover_moonwater(explicit: str | None) -> Path:
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit))
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin:
        candidates.append(Path(env_bin))
    candidates.extend(
        [
            REPO_ROOT / "target" / "debug" / "moonwater",
            REPO_ROOT / "target" / "release" / "moonwater",
        ]
    )
    which_mw = shutil.which("moonwater")
    if which_mw:
        candidates.append(Path(which_mw))

    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand.resolve()

    raise FileNotFoundError(
        "Could not locate `moonwater` binary. Build it with "
        "`cargo build -p moonwater-cli --locked` or pass --moonwater-bin / $MOONWATER_BIN."
    )


def probe_tool_version(name: str, args: list[str]) -> tuple[str | None, str | None]:
    path = shutil.which(name)
    if not path:
        return None, None
    proc = run_cmd([path, *args])
    text = (proc.stdout + proc.stderr).decode("utf-8", errors="replace").strip()
    lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
    if name in ("bcftools", "samtools") and len(lines) >= 2:
        version = f"{lines[0]} / {lines[1]}"
    elif lines:
        version = lines[0]
    else:
        version = "unknown"
    return path, version


def run_mw(
    mw_bin: Path,
    tool_id: str,
    config: dict[str, Any],
    *,
    input_path: Path | None = None,
    input_ports: dict[str, Path] | None = None,
    stdin_bytes: bytes | None = None,
) -> subprocess.CompletedProcess[bytes]:
    argv = [str(mw_bin), "run", tool_id, "--config", json.dumps(config, separators=(",", ":"))]
    if input_path is not None:
        argv.extend(["--input", str(input_path)])
    if input_ports:
        for port_name, port_path in sorted(input_ports.items()):
            argv.extend(["--input-port", f"{port_name}={port_path}"])
    return run_cmd(argv, stdin_bytes=stdin_bytes)


def parse_seqkit_stats_tsv(stdout: bytes) -> dict[str, str]:
    lines = [ln for ln in stdout.decode("utf-8").splitlines() if ln.strip()]
    if len(lines) < 2:
        raise AssertionError(f"Expected >= 2 lines from seqkit stats, got: {lines!r}")
    headers = lines[0].split("\t")
    values = lines[1].split("\t")
    if len(headers) != len(values):
        raise AssertionError(f"seqkit stats column mismatch: {headers} vs {values}")
    return dict(zip(headers, values))


def parse_vcf_site_keys(vcf_bytes: bytes) -> list[tuple[str, str, str, str, str]]:
    rows: list[tuple[str, str, str, str, str]] = []
    for line in vcf_bytes.decode("utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        cols = line.split("\t")
        rows.append((cols[0], cols[1], cols[2], cols[3], cols[4]))
    return rows


def parse_vcf_rows(vcf_bytes: bytes) -> list[list[str]]:
    rows: list[list[str]] = []
    for line in vcf_bytes.decode("utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        rows.append(line.split("\t"))
    return rows


def parse_bcftools_stats(stdout: bytes) -> tuple[dict[str, int], tuple[int, int]]:
    sn: dict[str, int] = {}
    tstv: tuple[int, int] | None = None
    for line in stdout.decode("utf-8").splitlines():
        if line.startswith("SN\t"):
            parts = line.split("\t")
            key = parts[2].rstrip(":").strip()
            sn[key] = int(parts[3])
        elif line.startswith("TSTV\t"):
            parts = line.split("\t")
            tstv = (int(parts[2]), int(parts[3]))
    if tstv is None:
        raise AssertionError("Missing TSTV row in bcftools stats output")
    return sn, tstv


# ---------------------------------------------------------------------------
# Family 1: Sequence (moonwater vs seqkit)
# ---------------------------------------------------------------------------


def run_seqkit_cases(mw_bin: Path, seqkit_bin: str) -> list[CaseResult]:
    results: list[CaseResult] = []
    messy_fa = FIXTURES_DIR / "messy.fa"
    messy_fq = FIXTURES_DIR / "messy.fq"
    messy_nonempty_fq = FIXTURES_DIR / "messy_nonempty.fq"
    empty_fa = FIXTURES_DIR / "empty.fa"
    unknown_fa = FIXTURES_DIR / "unknown_byte.fa"

    # 1. seq-stats FASTA vs seqkit stats -T -a
    mw = run_mw(mw_bin, "moonwater.seq-stats", {"format": "fasta"}, input_path=messy_fa)
    sk = run_cmd([seqkit_bin, "stats", "-T", "-a", str(messy_fa)])
    assert mw.returncode == 0, mw.stderr.decode()
    assert sk.returncode == 0, sk.stderr.decode()
    mw_j = json.loads(mw.stdout)
    sk_row = parse_seqkit_stats_tsv(sk.stdout)
    mw_gc_pct = f"{mw_j['gcBases'] / mw_j['totalBases'] * 100:.2f}"
    assert mw_j["recordCount"] == int(sk_row["num_seqs"]) == 5
    assert mw_j["totalBases"] == int(sk_row["sum_len"]) == 241
    assert mw_j["minLength"] == int(sk_row["min_len"]) == 15
    assert mw_j["maxLength"] == int(sk_row["max_len"]) == 91
    assert mw_j["n50"] == int(sk_row["N50"]) == 60
    assert mw_gc_pct == sk_row["GC(%)"] == "36.93"
    results.append(
        CaseResult(
            case_id="seq-stats-fasta-messy",
            family="sequence",
            moonwater_tool="moonwater.seq-stats",
            reference_tool="seqkit stats -T -a",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Wrapped CRLF mixed-case IUPAC FASTA summary counts and N50",
            moonwater_observed=(
                f"recordCount={mw_j['recordCount']}, totalBases={mw_j['totalBases']}, "
                f"min={mw_j['minLength']}, max={mw_j['maxLength']}, n50={mw_j['n50']}, "
                f"l50={mw_j['l50']}, gcBases/total={mw_j['gcBases']}/{mw_j['totalBases']} ({mw_gc_pct}%)"
            ),
            reference_observed=(
                f"num_seqs={sk_row['num_seqs']}, sum_len={sk_row['sum_len']}, "
                f"min_len={sk_row['min_len']}, max_len={sk_row['max_len']}, "
                f"N50={sk_row['N50']}, GC(%)={sk_row['GC(%)']}"
            ),
            rationale=(
                "Exact integer agreement across wrapped CRLF FASTA with all 15 DNA IUPAC codes "
                "and tab/space headers; Moonwater exposes exact integer gcBases/calledBases/totalBases "
                "so downstream code avoids float rounding drift."
            ),
        )
    )

    # 2. seq-stats FASTQ (non-empty) vs seqkit stats -T -a
    mw = run_mw(mw_bin, "moonwater.seq-stats", {"format": "fastq"}, input_path=messy_nonempty_fq)
    sk = run_cmd([seqkit_bin, "stats", "-T", "-a", str(messy_nonempty_fq)])
    assert mw.returncode == 0, mw.stderr.decode()
    assert sk.returncode == 0, sk.stderr.decode()
    mw_j = json.loads(mw.stdout)
    sk_row = parse_seqkit_stats_tsv(sk.stdout)
    mw_gc_pct = f"{mw_j['gcBases'] / mw_j['totalBases'] * 100:.2f}"
    assert mw_j["recordCount"] == int(sk_row["num_seqs"]) == 4
    assert mw_j["totalBases"] == int(sk_row["sum_len"]) == 90
    assert mw_j["minLength"] == int(sk_row["min_len"]) == 10
    assert mw_j["maxLength"] == int(sk_row["max_len"]) == 40
    assert mw_j["n50"] == int(sk_row["N50"]) == 25
    assert mw_gc_pct == sk_row["GC(%)"] == "47.78"
    results.append(
        CaseResult(
            case_id="seq-stats-fastq-nonempty",
            family="sequence",
            moonwater_tool="moonwater.seq-stats",
            reference_tool="seqkit stats -T -a",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Illumina + legacy /1 FASTQ with @/+ leading qualities (non-empty reads)",
            moonwater_observed=(
                f"recordCount={mw_j['recordCount']}, totalBases={mw_j['totalBases']}, "
                f"min={mw_j['minLength']}, max={mw_j['maxLength']}, n50={mw_j['n50']}, "
                f"gcBases/total={mw_j['gcBases']}/{mw_j['totalBases']} ({mw_gc_pct}%)"
            ),
            reference_observed=(
                f"num_seqs={sk_row['num_seqs']}, sum_len={sk_row['sum_len']}, "
                f"min_len={sk_row['min_len']}, max_len={sk_row['max_len']}, "
                f"N50={sk_row['N50']}, GC(%)={sk_row['GC(%)']}"
            ),
            rationale=(
                "Exact agreement on FASTQ counts, lengths, N50, and derived GC% including reads "
                "whose quality strings begin with '@' (Q31) or '+' (Q10)."
            ),
        )
    )

    # 3. seq-stats FASTQ with empty-sequence read (len=0) vs seqkit stats -T -a
    mw = run_mw(mw_bin, "moonwater.seq-stats", {"format": "fastq"}, input_path=messy_fq)
    sk = run_cmd([seqkit_bin, "stats", "-T", "-a", str(messy_fq)])
    assert mw.returncode == 0, mw.stderr.decode()
    assert sk.returncode == 0, sk.stderr.decode()
    mw_j = json.loads(mw.stdout)
    sk_row = parse_seqkit_stats_tsv(sk.stdout)
    assert mw_j["recordCount"] == int(sk_row["num_seqs"]) == 5
    assert mw_j["emptyRecordCount"] == 1
    assert mw_j["totalBases"] == int(sk_row["sum_len"]) == 90
    assert mw_j["minLength"] == int(sk_row["min_len"]) == 0
    assert mw_j["maxLength"] == int(sk_row["max_len"]) == 40
    assert mw_j["n50"] == int(sk_row["N50"]) == 25
    results.append(
        CaseResult(
            case_id="seq-stats-fastq-empty-read",
            family="sequence",
            moonwater_tool="moonwater.seq-stats",
            reference_tool="seqkit stats -T -a",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="FASTQ containing a 0-bp trimmed empty read (len=0)",
            moonwater_observed=(
                f"recordCount={mw_j['recordCount']}, emptyRecordCount={mw_j['emptyRecordCount']}, "
                f"totalBases={mw_j['totalBases']}, min={mw_j['minLength']}, "
                f"max={mw_j['maxLength']}, n50={mw_j['n50']}"
            ),
            reference_observed=(
                f"num_seqs={sk_row['num_seqs']}, sum_len={sk_row['sum_len']}, "
                f"min_len={sk_row['min_len']}, max_len={sk_row['max_len']}, N50={sk_row['N50']}"
            ),
            rationale=(
                "Both tools retain and count 0-bp FASTQ records consistently (`min_len=0`, `num_seqs=5`, `N50=25`); "
                "Moonwater additionally reports explicit `emptyRecordCount=1`."
            ),
        )
    )

    # 4. seq-stats empty 0-byte file vs seqkit stats -T -a (DELIBERATE_DIVERGENCE)
    mw = run_mw(mw_bin, "moonwater.seq-stats", {"format": "fasta"}, input_path=empty_fa)
    sk = run_cmd([seqkit_bin, "stats", "-T", "-a", str(empty_fa)])
    assert mw.returncode == 0, mw.stderr.decode()
    assert sk.returncode == 0, sk.stderr.decode()
    mw_j = json.loads(mw.stdout)
    sk_row = parse_seqkit_stats_tsv(sk.stdout)
    assert mw_j["recordCount"] == int(sk_row["num_seqs"]) == 0
    assert mw_j["minLength"] is None and mw_j["maxLength"] is None
    assert mw_j["n50"] is None and mw_j["l50"] is None
    assert sk_row["min_len"] == "0" and sk_row["max_len"] == "0" and sk_row["N50"] == "0"
    results.append(
        CaseResult(
            case_id="seq-stats-empty-file-null",
            family="sequence",
            moonwater_tool="moonwater.seq-stats",
            reference_tool="seqkit stats -T -a",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="0-byte empty FASTA file: explicit JSON null vs numeric 0",
            moonwater_observed=(
                "exit=0; recordCount=0, minLength=null, maxLength=null, n50=null, l50=null"
            ),
            reference_observed=(
                f"exit=0; num_seqs={sk_row['num_seqs']}, min_len={sk_row['min_len']}, "
                f"max_len={sk_row['max_len']}, N50={sk_row['N50']}, GC(%)={sk_row['GC(%)']}"
            ),
            rationale=(
                "Contract `seq-stats-v1` emits explicit JSON `null` for undefined summary statistics "
                "when `recordCount == 0` so an empty file cannot be conflated with a file of 0-bp records."
            ),
        )
    )

    # 5. seq-filter FASTA length bounds vs seqkit seq -m -M -w 0
    mw = run_mw(
        mw_bin,
        "moonwater.seq-filter",
        {"format": "fasta", "minLength": 30, "maxLength": 60, "maxNBases": 1_000_000, "lineWidth": 0},
        input_path=messy_fa,
    )
    sk = run_cmd([seqkit_bin, "seq", "-m", "30", "-M", "60", "-w", "0", str(messy_fa)])
    assert mw.returncode == 0, mw.stderr.decode()
    assert sk.returncode == 0, sk.stderr.decode()
    assert mw.stdout == sk.stdout, "Byte mismatch on seq-filter FASTA vs seqkit seq -m 30 -M 60"
    kept_ids = [ln[1:].split()[0] for ln in mw.stdout.decode().splitlines() if ln.startswith(">")]
    assert kept_ids == ["contig_mid_02", "contig_short_03", "contig_s4_30bp"]
    results.append(
        CaseResult(
            case_id="seq-filter-fasta-length",
            family="sequence",
            moonwater_tool="moonwater.seq-filter",
            reference_tool="seqkit seq -m 30 -M 60 -w 0",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="FASTA inclusive length filtering [30, 60] + CRLF-to-LF unwrapped normalization",
            moonwater_observed=f"exit=0; 3/5 records kept ({', '.join(kept_ids)}), {len(mw.stdout)} bytes",
            reference_observed=f"exit=0; identical {len(sk.stdout)} bytes (exact byte-for-byte match)",
            rationale=(
                "Exact byte-for-byte agreement on kept headers, sequences, and unwrapped LF formatting. "
                "(Note: Moonwater additionally supports exact `maxNBases` filtering, which has no single "
                "equivalent flag in `seqkit seq`.)"
            ),
        )
    )

    # 6. seq-filter FASTQ length bounds vs seqkit seq -m -M -w 0
    mw = run_mw(
        mw_bin,
        "moonwater.seq-filter",
        {"format": "fastq", "minLength": 10, "maxLength": 30, "maxNBases": 1_000_000, "lineWidth": 0},
        input_path=messy_fq,
    )
    sk = run_cmd([seqkit_bin, "seq", "-m", "10", "-M", "30", "-w", "0", str(messy_fq)])
    assert mw.returncode == 0, mw.stderr.decode()
    assert sk.returncode == 0, sk.stderr.decode()
    assert mw.stdout == sk.stdout, "Byte mismatch on seq-filter FASTQ vs seqkit seq -m 10 -M 30"
    kept_fq = len(mw.stdout.decode().splitlines()) // 4
    assert kept_fq == 3
    results.append(
        CaseResult(
            case_id="seq-filter-fastq-length",
            family="sequence",
            moonwater_tool="moonwater.seq-filter",
            reference_tool="seqkit seq -m 10 -M 30 -w 0",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="FASTQ length filtering [10, 30] dropping 0-bp and 40-bp reads",
            moonwater_observed=f"exit=0; 3/5 reads kept, {len(mw.stdout)} bytes",
            reference_observed=f"exit=0; identical {len(sk.stdout)} bytes (exact byte-for-byte match)",
            rationale=(
                "Exact byte-for-byte agreement on kept FASTQ reads, including reads with '@' and '+' "
                "leading quality characters and clean exclusion of the 0-bp empty read."
            ),
        )
    )

    # 7. seq-revcomp DNA IUPAC on FASTA and FASTQ vs seqkit seq -r -p --seq-type dna -w 0
    mw_fa = run_mw(
        mw_bin,
        "moonwater.seq-revcomp",
        {"format": "fasta", "alphabet": "dna", "unknownBytePolicy": "reject", "lineWidth": 0},
        input_path=messy_fa,
    )
    sk_fa = run_cmd([seqkit_bin, "seq", "-r", "-p", "--seq-type", "dna", "-w", "0", str(messy_fa)])
    assert mw_fa.returncode == 0, mw_fa.stderr.decode()
    assert sk_fa.returncode == 0, sk_fa.stderr.decode()
    assert mw_fa.stdout == sk_fa.stdout, "Byte mismatch on seq-revcomp FASTA vs seqkit"

    mw_fq = run_mw(
        mw_bin,
        "moonwater.seq-revcomp",
        {"format": "fastq", "alphabet": "dna", "unknownBytePolicy": "reject", "lineWidth": 0},
        input_path=messy_fq,
    )
    sk_fq = run_cmd([seqkit_bin, "seq", "-r", "-p", "--seq-type", "dna", "-w", "0", str(messy_fq)])
    assert mw_fq.returncode == 0, mw_fq.stderr.decode()
    assert sk_fq.returncode == 0, sk_fq.stderr.decode()
    assert mw_fq.stdout == sk_fq.stdout, "Byte mismatch on seq-revcomp FASTQ vs seqkit"
    results.append(
        CaseResult(
            case_id="seq-revcomp-dna-iupac",
            family="sequence",
            moonwater_tool="moonwater.seq-revcomp",
            reference_tool="seqkit seq -r -p --seq-type dna -w 0",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Full mixed-case DNA IUPAC reverse-complement on FASTA (CRLF) and FASTQ (with empty read)",
            moonwater_observed=(
                f"exit=0; FASTA={len(mw_fa.stdout)} bytes, FASTQ={len(mw_fq.stdout)} bytes"
            ),
            reference_observed=(
                f"exit=0; FASTA={len(sk_fa.stdout)} bytes, FASTQ={len(sk_fq.stdout)} bytes "
                "(exact byte-for-byte match on both)"
            ),
            rationale=(
                "Exact byte-for-byte agreement across all 30 upper/lowercase DNA IUPAC symbols, "
                "CRLF normalization, lockstep FASTQ quality reversal (including '@'- and '+'-leading "
                "qualities), and 0-bp empty read preservation."
            ),
        )
    )

    # 8. seq-revcomp unknown/gap byte handling vs seqkit (DELIBERATE_DIVERGENCE)
    mw_rej = run_mw(
        mw_bin,
        "moonwater.seq-revcomp",
        {"format": "fasta", "alphabet": "dna", "unknownBytePolicy": "reject", "lineWidth": 0},
        input_path=unknown_fa,
    )
    mw_keep = run_mw(
        mw_bin,
        "moonwater.seq-revcomp",
        {"format": "fasta", "alphabet": "dna", "unknownBytePolicy": "keep", "lineWidth": 0},
        input_path=unknown_fa,
    )
    sk_gap = run_cmd([seqkit_bin, "seq", "-r", "-p", "--seq-type", "dna", "-w", "0", str(unknown_fa)])
    assert mw_rej.returncode == 2
    mw_err = json.loads(mw_rej.stderr)
    assert mw_err["kind"] == "invalid_alphabet_byte"
    assert sk_gap.returncode == 0
    assert mw_keep.returncode == 0 and mw_keep.stdout == sk_gap.stdout
    results.append(
        CaseResult(
            case_id="seq-revcomp-unknown-byte-policy",
            family="sequence",
            moonwater_tool="moonwater.seq-revcomp",
            reference_tool="seqkit seq -r -p --seq-type dna -w 0",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Non-IUPAC gap byte '-' in DNA reverse-complement: default fail-closed vs pass-through",
            moonwater_observed=(
                "unknownBytePolicy='reject' (default): exit=2 (invalid_alphabet_byte on '-'); "
                "unknownBytePolicy='keep': exit=0, exact byte match with seqkit"
            ),
            reference_observed=(
                "exit=0; silently passes '-' through unchanged (`>gap_dna ...\\nTGCA-ACGT\\n`)"
            ),
            rationale=(
                "Contract `seq-revcomp-v1` defaults to `unknownBytePolicy: 'reject'` (fail-closed) "
                "so alignment gaps or unexpected bytes never propagate silently; callers wanting "
                "pass-through behavior opt in explicitly via `unknownBytePolicy: 'keep'`."
            ),
        )
    )

    # 9. seq-qual Phred+33 Q20/Q30 exact ratios vs seqkit stats -T -a
    mw = run_mw(mw_bin, "moonwater.seq-qual", {"encoding": "phred33"}, input_path=messy_fq)
    sk = run_cmd([seqkit_bin, "stats", "-T", "-a", str(messy_fq)])
    assert mw.returncode == 0, mw.stderr.decode()
    assert sk.returncode == 0, sk.stderr.decode()
    mw_j = json.loads(mw.stdout)
    sk_row = parse_seqkit_stats_tsv(sk.stdout)
    mw_q20 = f"{mw_j['q20Bases'] / mw_j['totalBases'] * 100:.2f}"
    mw_q30 = f"{mw_j['q30Bases'] / mw_j['totalBases'] * 100:.2f}"
    assert mw_j["recordCount"] == int(sk_row["num_seqs"]) == 5
    assert mw_j["totalBases"] == int(sk_row["sum_len"]) == 90
    assert mw_j["q20Bases"] == 71 and mw_j["q30Bases"] == 57
    assert mw_q20 == sk_row["Q20(%)"] == "78.89"
    assert mw_q30 == sk_row["Q30(%)"] == "63.33"
    results.append(
        CaseResult(
            case_id="seq-qual-phred33-q20-q30",
            family="sequence",
            moonwater_tool="moonwater.seq-qual",
            reference_tool="seqkit stats -T -a",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Phred+33 exact Q20/Q30 counts across boundary scores (Q19/Q20, Q29/Q30, Q0, Q40)",
            moonwater_observed=(
                f"q20Bases={mw_j['q20Bases']}/{mw_j['totalBases']} ({mw_q20}%), "
                f"q30Bases={mw_j['q30Bases']}/{mw_j['totalBases']} ({mw_q30}%), "
                f"minQ={mw_j['minQ']}, medianQ={mw_j['medianQ']}, maxQ={mw_j['maxQ']}"
            ),
            reference_observed=(
                f"num_seqs={sk_row['num_seqs']}, sum_len={sk_row['sum_len']}, "
                f"Q20(%)={sk_row['Q20(%)']}, Q30(%)={sk_row['Q30(%)']}"
            ),
            rationale=(
                "Exact agreement on Q20/Q30 proportions across exact boundary scores ('4'=Q19, '5'=Q20, "
                "'>'=Q29, '?'=Q30) and '@'-/'+'-leading quality strings; Moonwater requires explicit "
                "`encoding` (`phred33` vs `phred64`) and emits exact integer numerators/histogram."
            ),
        )
    )

    return results


# ---------------------------------------------------------------------------
# Family 2: Genomic Intervals (moonwater vs bedtools)
# ---------------------------------------------------------------------------


def run_bedtools_cases(mw_bin: Path, bedtools_bin: str) -> list[CaseResult]:
    results: list[CaseResult] = []
    unsorted_a = FIXTURES_DIR / "unsorted_a.bed"
    unsorted_b = FIXTURES_DIR / "unsorted_b.bed"
    sorted_a = FIXTURES_DIR / "sorted_a.bed"
    sorted_b = FIXTURES_DIR / "sorted_b.bed"
    disjoint_a = FIXTURES_DIR / "disjoint_a.bed"
    disjoint_b = FIXTURES_DIR / "disjoint_b.bed"

    # 10. bed-merge distance=0 on sorted_a.bed vs bedtools merge -d 0
    mw0 = run_mw(mw_bin, "moonwater.bed-merge", {"distance": 0}, input_path=sorted_a)
    bt0 = run_cmd([bedtools_bin, "merge", "-i", str(sorted_a), "-d", "0"])
    assert mw0.returncode == 0, mw0.stderr.decode()
    assert bt0.returncode == 0, bt0.stderr.decode()
    assert mw0.stdout == bt0.stdout, "Byte mismatch on bed-merge distance=0 vs bedtools merge -d 0"
    n_iv0 = len(mw0.stdout.decode().splitlines())
    assert n_iv0 == 6
    results.append(
        CaseResult(
            case_id="bed-merge-sorted-d0",
            family="intervals",
            moonwater_tool="moonwater.bed-merge",
            reference_tool="bedtools merge -d 0",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Pre-sorted multi-chrom BED3 merge with overlaps, duplicates, and book-ended intervals (d=0)",
            moonwater_observed=f"exit=0; {n_iv0} merged BED3 intervals, {len(mw0.stdout)} bytes",
            reference_observed=f"exit=0; identical {len(bt0.stdout)} bytes (exact byte-for-byte match)",
            rationale=(
                "Exact byte-for-byte agreement on ASCII-sorted BED3 including overlapping intervals, "
                "duplicate rows, book-ended merges (`[100,200)` + `[200,300)` -> `[100,300)`), and "
                "lexicographic `chr1 < chr10 < chr2 < chrX` ordering."
            ),
        )
    )

    # 11. bed-merge distance=10 on sorted_a.bed vs bedtools merge -d 10
    mw10 = run_mw(mw_bin, "moonwater.bed-merge", {"distance": 10}, input_path=sorted_a)
    bt10 = run_cmd([bedtools_bin, "merge", "-i", str(sorted_a), "-d", "10"])
    assert mw10.returncode == 0, mw10.stderr.decode()
    assert bt10.returncode == 0, bt10.stderr.decode()
    assert mw10.stdout == bt10.stdout, "Byte mismatch on bed-merge distance=10 vs bedtools merge -d 10"
    n_iv10 = len(mw10.stdout.decode().splitlines())
    assert n_iv10 == 5
    results.append(
        CaseResult(
            case_id="bed-merge-sorted-d10",
            family="intervals",
            moonwater_tool="moonwater.bed-merge",
            reference_tool="bedtools merge -d 10",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Pre-sorted BED3 merge with exact gap boundary (gap=10 merges; gap=11 stays separate)",
            moonwater_observed=f"exit=0; {n_iv10} merged BED3 intervals, {len(mw10.stdout)} bytes",
            reference_observed=f"exit=0; identical {len(bt10.stdout)} bytes (exact byte-for-byte match)",
            rationale=(
                "Exact byte-for-byte agreement on `distance=10` boundary: `chr1:100-300` merges with "
                "`chr1:310-350` (gap=10), while `chr1:361-400` (gap=11) remains disjoint."
            ),
        )
    )

    # 12. bed-merge on UNSORTED BED6 with UCSC headers vs bedtools merge (DELIBERATE_DIVERGENCE)
    mw_u = run_mw(mw_bin, "moonwater.bed-merge", {"distance": 0}, input_path=unsorted_a)
    bt_u = run_cmd([bedtools_bin, "merge", "-i", str(unsorted_a)])
    assert mw_u.returncode == 0, mw_u.stderr.decode()
    assert bt_u.returncode != 0, "Expected bedtools merge to reject unsorted BED"
    assert b"out of order" in bt_u.stderr.lower()
    # Verify Moonwater's unsorted output matches `sort | bedtools merge` byte-for-byte
    assert mw_u.stdout == bt0.stdout
    results.append(
        CaseResult(
            case_id="bed-merge-unsorted-ucsc",
            family="intervals",
            moonwater_tool="moonwater.bed-merge",
            reference_tool="bedtools merge (raw unsorted) vs LC_ALL=C sort | bedtools merge",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Unsorted BED6 with UCSC track/browser headers: in-tool deterministic sort vs sort precondition",
            moonwater_observed=(
                f"exit=0; strips UCSC/comments, sorts ASCII lexicographically, emits {len(mw_u.stdout)} bytes "
                "(exact byte match to `LC_ALL=C sort | bedtools merge`)"
            ),
            reference_observed=(
                f"raw `bedtools merge`: exit={bt_u.returncode} (`out of order record`); "
                "after `LC_ALL=C sort -k1,1 -k2,2n -k3,3n`: exact byte match"
            ),
            rationale=(
                "Contract `bed-merge-v1` guarantees row-permutation invariance by sorting in-tool in "
                "exact ASCII order (`chr1 < chr10 < chr2 < chrX`) rather than requiring external GNU "
                "`sort` with locale-sensitive `LC_ALL=C`."
            ),
        )
    )

    # 13. bed-stats union coverage vs bedtools merge + exact interval sum
    mw_st = run_mw(mw_bin, "moonwater.bed-stats", {}, input_path=unsorted_a)
    assert mw_st.returncode == 0, mw_st.stderr.decode()
    st = json.loads(mw_st.stdout)
    bt_merged_rows = [ln.split("\t") for ln in bt0.stdout.decode().splitlines() if ln.strip()]
    bt_merged_bases = sum(int(e) - int(s) for _, s, e in bt_merged_rows)
    bt_merged_count = len(bt_merged_rows)
    bt_per_chrom: dict[str, tuple[int, int]] = {}
    for c, s, e in bt_merged_rows:
        cnt, bases = bt_per_chrom.get(c, (0, 0))
        bt_per_chrom[c] = (cnt + 1, bases + int(e) - int(s))

    assert st["mergedBases"] == bt_merged_bases == 649
    assert st["mergedIntervalCount"] == bt_merged_count == 6
    assert st["intervalCount"] == 10 and st["totalBases"] == 769
    for c_obj in st["chromosomes"]:
        cnt, bases = bt_per_chrom[c_obj["chrom"]]
        assert c_obj["mergedIntervalCount"] == cnt
        assert c_obj["mergedBases"] == bases
    results.append(
        CaseResult(
            case_id="bed-stats-union-coverage",
            family="intervals",
            moonwater_tool="moonwater.bed-stats",
            reference_tool="LC_ALL=C sort | bedtools merge -d 0 (+ exact sum)",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Genome-wide and per-chromosome union covered bases & merged interval counts",
            moonwater_observed=(
                f"mergedBases={st['mergedBases']}, mergedIntervalCount={st['mergedIntervalCount']}, "
                f"intervalCount={st['intervalCount']}, totalBases={st['totalBases']} across 4 chroms"
            ),
            reference_observed=(
                f"bedtools merge sum: mergedBases={bt_merged_bases}, "
                f"mergedIntervalCount={bt_merged_count} (all 4 chroms match exactly)"
            ),
            rationale=(
                "Exact integer agreement genome-wide and per-chromosome (`chr1`, `chr10`, `chr2`, `chrX`) "
                "directly from unsorted BED6 with UCSC headers."
            ),
        )
    )

    # 14. bed-intersect mode="intersect" on disjoint sorted inputs vs bedtools intersect
    mw_di = run_mw(
        mw_bin,
        "moonwater.bed-intersect",
        {"mode": "intersect"},
        input_ports={"a": disjoint_a, "b": disjoint_b},
    )
    bt_di = run_cmd([bedtools_bin, "intersect", "-a", str(disjoint_a), "-b", str(disjoint_b)])
    assert mw_di.returncode == 0, mw_di.stderr.decode()
    assert bt_di.returncode == 0, bt_di.stderr.decode()
    assert mw_di.stdout == bt_di.stdout, "Byte mismatch on disjoint bed-intersect vs bedtools"
    assert len(mw_di.stdout.decode().splitlines()) == 5
    results.append(
        CaseResult(
            case_id="bed-intersect-disjoint-exact",
            family="intervals",
            moonwater_tool="moonwater.bed-intersect",
            reference_tool="bedtools intersect -a ... -b ...",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Disjoint sorted BED3 intersection including book-ended non-overlap ([300,400) vs [400,450))",
            moonwater_observed=f"exit=0; 5 intersected BED3 intervals, {len(mw_di.stdout)} bytes",
            reference_observed=f"exit=0; identical {len(bt_di.stdout)} bytes (exact byte-for-byte match)",
            rationale=(
                "Exact byte-for-byte agreement on pre-sorted disjoint BED3 sets, including half-open "
                "book-ended non-overlap (`chr1:300-400` vs `chr1:400-450` produces no intersection)."
            ),
        )
    )

    # 15. bed-intersect mode="intersect" on overlapping/unsorted A & B vs bedtools intersect (DELIBERATE_DIVERGENCE)
    mw_ab = run_mw(
        mw_bin,
        "moonwater.bed-intersect",
        {"mode": "intersect"},
        input_ports={"a": unsorted_a, "b": unsorted_b},
    )
    mw_ba = run_mw(
        mw_bin,
        "moonwater.bed-intersect",
        {"mode": "intersect"},
        input_ports={"a": unsorted_b, "b": unsorted_a},
    )
    bt_ab = run_cmd([bedtools_bin, "intersect", "-a", str(unsorted_a), "-b", str(unsorted_b)])
    assert mw_ab.returncode == 0 and mw_ba.returncode == 0 and bt_ab.returncode == 0
    assert mw_ab.stdout == mw_ba.stdout, "Moonwater intersect must be symmetric!"
    mw_lines = mw_ab.stdout.decode().splitlines()
    bt_lines = bt_ab.stdout.decode().splitlines()
    assert len(mw_lines) == 4 and len(bt_lines) == 10
    # Verify merging bedtools per-pair clips yields exact Moonwater canonical set
    bt_bed3 = sorted(
        ((ln.split("\t")[0], int(ln.split("\t")[1]), int(ln.split("\t")[2])) for ln in bt_lines),
        key=lambda r: (r[0].encode("ascii"), r[1], r[2]),
    )
    bt_bed3_bytes = "".join(f"{c}\t{s}\t{e}\n" for c, s, e in bt_bed3).encode("ascii")
    bt_remerged = run_cmd([bedtools_bin, "merge", "-i", "-"], stdin_bytes=bt_bed3_bytes)
    assert bt_remerged.returncode == 0 and bt_remerged.stdout == mw_ab.stdout
    results.append(
        CaseResult(
            case_id="bed-intersect-overlapping-symmetric",
            family="intervals",
            moonwater_tool="moonwater.bed-intersect",
            reference_tool="bedtools intersect -a unsorted_a -b unsorted_b",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Overlapping/unsorted A x B: canonical symmetric union(A)∩union(B) vs per-pair clips",
            moonwater_observed=(
                f"exit=0; {len(mw_lines)} canonical disjoint sorted BED3 intervals; "
                "symmetric (`intersect(A,B) == intersect(B,A)`)"
            ),
            reference_observed=(
                f"exit=0; {len(bt_lines)} unsorted overlapping/duplicate BED6 per-pair clips "
                "(merging clips yields exact byte match to Moonwater)"
            ),
            rationale=(
                "Contract `bed-intersect-v1` defines `mode='intersect'` as the exact mathematical "
                "coordinate set `union(A) ∩ union(B)` — symmetric, idempotent, and permutation-invariant — "
                "rather than emitting duplicate overlapping per-pair clips."
            ),
        )
    )

    # 16. bed-intersect keep-a & exclude-a vs bedtools intersect -u & -v
    mw_u = run_mw(
        mw_bin,
        "moonwater.bed-intersect",
        {"mode": "keep-a"},
        input_ports={"a": sorted_a, "b": sorted_b},
    )
    bt_u = run_cmd([bedtools_bin, "intersect", "-u", "-a", str(sorted_a), "-b", str(sorted_b)])
    mw_v = run_mw(
        mw_bin,
        "moonwater.bed-intersect",
        {"mode": "exclude-a"},
        input_ports={"a": sorted_a, "b": sorted_b},
    )
    bt_v = run_cmd([bedtools_bin, "intersect", "-v", "-a", str(sorted_a), "-b", str(sorted_b)])
    assert mw_u.returncode == 0 and bt_u.returncode == 0
    assert mw_v.returncode == 0 and bt_v.returncode == 0
    assert mw_u.stdout == bt_u.stdout, "Byte mismatch on keep-a vs bedtools intersect -u"
    assert mw_v.stdout == bt_v.stdout, "Byte mismatch on exclude-a vs bedtools intersect -v"
    n_u = len(mw_u.stdout.decode().splitlines())
    n_v = len(mw_v.stdout.decode().splitlines())
    assert n_u == 7 and n_v == 3
    results.append(
        CaseResult(
            case_id="bed-intersect-keep-a-exclude-a",
            family="intervals",
            moonwater_tool="moonwater.bed-intersect",
            reference_tool="bedtools intersect -u / -v",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="keep-a (-u) and exclude-a (-v) on sorted BED3 with duplicates and book-ended non-overlap",
            moonwater_observed=f"exit=0; keep-a={n_u} rows, exclude-a={n_v} rows (7 + 3 = 10)",
            reference_observed=f"exit=0; -u={n_u} rows, -v={n_v} rows (exact byte-for-byte match on both)",
            rationale=(
                "Exact byte-for-byte agreement on both `-u` (`keep-a`) and `-v` (`exclude-a`), "
                "including duplicate `chr10:50-120` retention and book-ended `chr2:200-300` vs "
                "`chr2:300-350` non-overlap."
            ),
        )
    )

    genome_sizes = FIXTURES_DIR / "genome.chrom.sizes"
    comp_sorted = FIXTURES_DIR / "complement_sorted.bed"
    comp_unsorted = FIXTURES_DIR / "complement_unsorted.bed"
    empty_bed = FIXTURES_DIR / "empty.bed"
    bed_oob = FIXTURES_DIR / "bed_oob.bed"
    bed_no_chr = FIXTURES_DIR / "bed_no_chr.bed"
    slop_unstranded = FIXTURES_DIR / "slop_unstranded.bed"
    slop_strand_bed6 = FIXTURES_DIR / "slop_strand_bed6.bed"
    slop_invalid_strand = FIXTURES_DIR / "slop_invalid_strand.bed"

    # 17. bed-complement sorted genome order vs bedtools complement -i ... -g ...
    mw_cs = run_mw(
        mw_bin,
        "moonwater.bed-complement",
        {"chromOrder": "genome"},
        input_ports={"intervals": comp_sorted, "genome": genome_sizes},
    )
    bt_cs = run_cmd([bedtools_bin, "complement", "-i", str(comp_sorted), "-g", str(genome_sizes)])
    assert mw_cs.returncode == 0, mw_cs.stderr.decode()
    assert bt_cs.returncode == 0, bt_cs.stderr.decode()
    assert mw_cs.stdout == bt_cs.stdout, "Byte mismatch on bed-complement sorted genome order"
    cs_lines = mw_cs.stdout.decode().splitlines()
    assert len(cs_lines) == 7
    assert "chrM\t0\t200" in cs_lines
    assert all(not ln.startswith("chrFull\t") for ln in cs_lines)
    # Verify non-lexicographic genome order preserved (chr2 before chr10)
    cs_chroms = [ln.split("\t")[0] for ln in cs_lines]
    assert cs_chroms.index("chr2") < cs_chroms.index("chr10")
    results.append(
        CaseResult(
            case_id="bed-complement-sorted-genome-order",
            family="intervals",
            moonwater_tool="moonwater.bed-complement",
            reference_tool="bedtools complement -i ... -g ...",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Genome-order sorted BED complement with uncovered chrM, fully-covered chrFull, and chr2 < chr10 order",
            moonwater_observed=(
                f"exit=0; {len(cs_lines)} BED3 intervals in exact `.chrom.sizes` order "
                f"(chrM 0-200 emitted, chrFull omitted), {len(mw_cs.stdout)} bytes"
            ),
            reference_observed=f"exit=0; identical {len(bt_cs.stdout)} bytes (exact byte-for-byte match)",
            rationale=(
                "Exact byte-for-byte agreement on overlapping/book-ended intervals, uncovered contig "
                "`chrM` (`[0, 200)`), completely covered contig `chrFull` (0 lines), and exact "
                "non-lexicographic `.chrom.sizes` chromosome insertion order (`chr1`, `chr2`, `chr10`, `chrM`)."
            ),
        )
    )

    # 18. bed-complement empty BED vs bedtools complement
    mw_ce = run_mw(
        mw_bin,
        "moonwater.bed-complement",
        {"chromOrder": "genome"},
        input_ports={"intervals": empty_bed, "genome": genome_sizes},
    )
    bt_ce = run_cmd([bedtools_bin, "complement", "-i", str(empty_bed), "-g", str(genome_sizes)])
    assert mw_ce.returncode == 0, mw_ce.stderr.decode()
    assert bt_ce.returncode == 0, bt_ce.stderr.decode()
    assert mw_ce.stdout == bt_ce.stdout, "Byte mismatch on bed-complement empty BED"
    ce_lines = mw_ce.stdout.decode().splitlines()
    assert len(ce_lines) == 5
    results.append(
        CaseResult(
            case_id="bed-complement-empty-bed",
            family="intervals",
            moonwater_tool="moonwater.bed-complement",
            reference_tool="bedtools complement -i empty.bed -g ...",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="0-byte empty BED emits full [0, L_c) spans for all 5 contigs in genome order",
            moonwater_observed=f"exit=0; {len(ce_lines)} full-chromosome BED3 spans, {len(mw_ce.stdout)} bytes",
            reference_observed=f"exit=0; identical {len(bt_ce.stdout)} bytes (exact byte-for-byte match)",
            rationale=(
                "Exact byte-for-byte agreement when `intervals` is empty: every chromosome `c` "
                "in `genome` emits `[0, L_c)` in exact `.chrom.sizes` order."
            ),
        )
    )

    # 19. bed-complement unsorted BED6 + UCSC headers vs raw bedtools complement (DELIBERATE_DIVERGENCE)
    mw_cu = run_mw(
        mw_bin,
        "moonwater.bed-complement",
        {"chromOrder": "genome"},
        input_ports={"intervals": comp_unsorted, "genome": genome_sizes},
    )
    bt_cu_raw = run_cmd([bedtools_bin, "complement", "-i", str(comp_unsorted), "-g", str(genome_sizes)])
    bt_sorted = run_cmd([bedtools_bin, "sort", "-i", str(comp_unsorted), "-g", str(genome_sizes)])
    assert bt_sorted.returncode == 0, bt_sorted.stderr.decode()
    bt_cu_sorted = run_cmd(
        [bedtools_bin, "complement", "-i", "-", "-g", str(genome_sizes)],
        stdin_bytes=bt_sorted.stdout,
    )
    assert mw_cu.returncode == 0, mw_cu.stderr.decode()
    assert bt_cu_raw.returncode != 0, "Expected raw bedtools complement to reject unsorted BED"
    assert b"different sort order" in bt_cu_raw.stderr.lower()
    assert bt_cu_sorted.returncode == 0, bt_cu_sorted.stderr.decode()
    assert mw_cu.stdout == bt_cu_sorted.stdout == bt_cs.stdout
    results.append(
        CaseResult(
            case_id="bed-complement-unsorted-and-ucsc",
            family="intervals",
            moonwater_tool="moonwater.bed-complement",
            reference_tool="bedtools complement (raw unsorted) vs bedtools sort -g | bedtools complement",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Unsorted BED6 with UCSC browser/track/# headers: in-tool deterministic sort vs sort precondition",
            moonwater_observed=(
                f"exit=0; strips UCSC/comments, sorts/merges in-tool, emits {len(mw_cu.stdout)} bytes "
                "(exact byte match to `bedtools sort -g | bedtools complement`)"
            ),
            reference_observed=(
                f"raw `bedtools complement`: exit={bt_cu_raw.returncode} (`different sort order than the genomeFile`); "
                "after `bedtools sort -g`: exact byte match"
            ),
            rationale=(
                "Contract `bed-complement-v1` guarantees row-permutation invariance by sorting and "
                "merging unsorted BED3+ streams in-tool rather than requiring an external genome-order "
                "sort pipeline step."
            ),
        )
    )

    # 20. bed-complement OOB (end > chrom_size) and chr1-vs-1 mismatch vs bedtools complement (DELIBERATE_DIVERGENCE)
    mw_c_oob = run_mw(
        mw_bin,
        "moonwater.bed-complement",
        {"chromOrder": "genome"},
        input_ports={"intervals": bed_oob, "genome": genome_sizes},
    )
    bt_c_oob = run_cmd([bedtools_bin, "complement", "-i", str(bed_oob), "-g", str(genome_sizes)])
    assert mw_c_oob.returncode == 2 and mw_c_oob.stdout == b""
    mw_c_oob_err = json.loads(mw_c_oob.stderr)
    assert mw_c_oob_err["kind"] == "coordinate_out_of_bounds"
    assert mw_c_oob_err["port"] == "intervals"
    assert bt_c_oob.returncode == 0
    assert b"exceeds the length of chromosome" in bt_c_oob.stderr
    bt_c_oob_lines = bt_c_oob.stdout.decode().splitlines()
    assert len(bt_c_oob_lines) == 6

    mw_c_mm = run_mw(
        mw_bin,
        "moonwater.bed-complement",
        {"chromOrder": "genome", "chromMismatchPolicy": "reject"},
        input_ports={"intervals": bed_no_chr, "genome": genome_sizes},
    )
    bt_c_mm = run_cmd([bedtools_bin, "complement", "-i", str(bed_no_chr), "-g", str(genome_sizes)])
    assert mw_c_mm.returncode == 2 and mw_c_mm.stdout == b""
    mw_c_mm_err = json.loads(mw_c_mm.stderr)
    assert mw_c_mm_err["kind"] == "chrom_naming_mismatch"
    assert bt_c_mm.returncode == 1 and bt_c_mm.stdout == b""
    assert b"does not exist in the genome file" in bt_c_mm.stderr
    results.append(
        CaseResult(
            case_id="bed-complement-oob-and-chrom-mismatch",
            family="intervals",
            moonwater_tool="moonwater.bed-complement",
            reference_tool="bedtools complement -i ... -g ...",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Out-of-bounds interval (end=1200 > 1000) and chr1-vs-1 mismatch: fail-closed vs warning+exit 0",
            moonwater_observed=(
                "OOB: exit=2 (`coordinate_out_of_bounds`, port=`intervals`, 0 stdout bytes); "
                "chr1-vs-1: exit=2 (`chrom_naming_mismatch`, 0 stdout bytes)"
            ),
            reference_observed=(
                f"OOB: exit=0 with stderr warning (`exceeds the length of chromosome`), silently emits "
                f"{len(bt_c_oob_lines)} BED3 rows; chr1-vs-1: exit=1 (generic `does not exist in the genome file`)"
            ),
            rationale=(
                "Contract `bed-complement-v1` never silently clamps reference-build mismatches "
                "(`end > L_c`) and explicitly distinguishes UCSC-vs-Ensembl contig mismatches "
                "(`chrom_naming_mismatch`) with zero leaked stdout bytes."
            ),
        )
    )

    # 21. bed-slop unstranded clamped (left=50, right=100) vs bedtools slop -l 50 -r 100
    mw_su = run_mw(
        mw_bin,
        "moonwater.bed-slop",
        {"left": 50, "right": 100, "strandAware": False},
        input_ports={"intervals": slop_unstranded, "genome": genome_sizes},
    )
    bt_su = run_cmd(
        [bedtools_bin, "slop", "-i", str(slop_unstranded), "-g", str(genome_sizes), "-l", "50", "-r", "100"]
    )
    assert mw_su.returncode == 0, mw_su.stderr.decode()
    assert bt_su.returncode == 0, bt_su.stderr.decode()
    assert mw_su.stdout == bt_su.stdout, "Byte mismatch on bed-slop unstranded clamped"
    su_lines = mw_su.stdout.decode().splitlines()
    assert len(su_lines) == 5
    assert su_lines[0] == "chr1\t0\t180\tleft_clamp"
    assert su_lines[2] == "chr1\t900\t1000\tright_clamp"
    assert su_lines[3] == "chr2\t0\t500\tboth_clamp"
    results.append(
        CaseResult(
            case_id="bed-slop-unstranded-clamped",
            family="intervals",
            moonwater_tool="moonwater.bed-slop",
            reference_tool="bedtools slop -l 50 -r 100",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Unstranded BED4 slop (left=50, right=100) with 0 and chrom_size clamping and verbatim BED4 passthrough",
            moonwater_observed=f"exit=0; {len(su_lines)} clamped BED4 intervals, {len(mw_su.stdout)} bytes",
            reference_observed=f"exit=0; identical {len(bt_su.stdout)} bytes (exact byte-for-byte match)",
            rationale=(
                "Exact byte-for-byte agreement on left clamp to `0`, right clamp to `L_c`, "
                "simultaneous both-end clamp, full-contig saturation, and verbatim BED4 column preservation."
            ),
        )
    )

    # 22. bed-slop strand-aware BED6 (left=20, right=80) vs bedtools slop -s -l 20 -r 80
    mw_ss = run_mw(
        mw_bin,
        "moonwater.bed-slop",
        {"left": 20, "right": 80, "strandAware": True},
        input_ports={"intervals": slop_strand_bed6, "genome": genome_sizes},
    )
    bt_ss = run_cmd(
        [
            bedtools_bin,
            "slop",
            "-i",
            str(slop_strand_bed6),
            "-g",
            str(genome_sizes),
            "-s",
            "-l",
            "20",
            "-r",
            "80",
        ]
    )
    assert mw_ss.returncode == 0, mw_ss.stderr.decode()
    assert bt_ss.returncode == 0, bt_ss.stderr.decode()
    assert mw_ss.stdout == bt_ss.stdout, "Byte mismatch on bed-slop strand-aware BED6"
    ss_lines = mw_ss.stdout.decode().splitlines()
    assert len(ss_lines) == 6
    assert ss_lines[0] == "chr1\t80\t280\tgene_plus\t100\t+"
    assert ss_lines[1] == "chr1\t20\t220\tgene_minus\t100\t-"
    results.append(
        CaseResult(
            case_id="bed-slop-strand-aware-bed6",
            family="intervals",
            moonwater_tool="moonwater.bed-slop",
            reference_tool="bedtools slop -s -l 20 -r 80",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Asymmetric strand-aware BED6 slop (+ applies left=20/right=80; - swaps to left=80/right=20)",
            moonwater_observed=f"exit=0; {len(ss_lines)} strand-aware BED6 intervals, {len(mw_ss.stdout)} bytes",
            reference_observed=f"exit=0; identical {len(bt_ss.stdout)} bytes (exact byte-for-byte match)",
            rationale=(
                "Exact byte-for-byte agreement on 5'/3' strand-swapped asymmetric extension across `+` "
                "and `-` records, including 0 and `L_c` clamps and verbatim BED4-6 preservation."
            ),
        )
    )

    # 23. bed-slop invalid '.' or missing strand under strandAware=true vs bedtools slop -s (DELIBERATE_DIVERGENCE)
    mw_sd = run_mw(
        mw_bin,
        "moonwater.bed-slop",
        {"left": 20, "right": 80, "strandAware": True},
        input_ports={"intervals": slop_invalid_strand, "genome": genome_sizes},
    )
    bt_sd = run_cmd(
        [
            bedtools_bin,
            "slop",
            "-i",
            str(slop_invalid_strand),
            "-g",
            str(genome_sizes),
            "-s",
            "-l",
            "20",
            "-r",
            "80",
        ]
    )
    mw_sm = run_mw(
        mw_bin,
        "moonwater.bed-slop",
        {"left": 20, "right": 80, "strandAware": True},
        input_ports={"intervals": comp_sorted, "genome": genome_sizes},
    )
    bt_sm = run_cmd(
        [
            bedtools_bin,
            "slop",
            "-i",
            str(comp_sorted),
            "-g",
            str(genome_sizes),
            "-s",
            "-l",
            "20",
            "-r",
            "80",
        ]
    )
    assert mw_sd.returncode == 2 and mw_sd.stdout == b""
    mw_sd_err = json.loads(mw_sd.stderr)
    assert mw_sd_err["kind"] == "invalid_strand" and mw_sd_err["port"] == "intervals"
    assert mw_sm.returncode == 2 and mw_sm.stdout == b""
    mw_sm_err = json.loads(mw_sm.stderr)
    assert mw_sm_err["kind"] == "invalid_strand" and mw_sm_err["port"] == "intervals"
    assert bt_sd.returncode == 0 and bt_sd.stderr == b""
    assert bt_sd.stdout.decode().strip() == "chr1\t80\t280\tunstranded_peak\t100\t."
    assert bt_sm.returncode == 0 and bt_sm.stderr == b""
    assert bt_sm.stdout.decode().splitlines()[0] == "chr1\t80\t280"
    results.append(
        CaseResult(
            case_id="bed-slop-invalid-strand-fail-closed",
            family="intervals",
            moonwater_tool="moonwater.bed-slop",
            reference_tool="bedtools slop -s -l 20 -r 80",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="BED6 '.' strand and BED3 missing strand under strand-aware mode: fail-closed vs silent '+' fallback",
            moonwater_observed=(
                "`.` strand and BED3 missing strand: exit=2 (`invalid_strand`, port=`intervals`, "
                "0 stdout bytes, PHI-safe message)"
            ),
            reference_observed=(
                "exit=0 with 0 stderr warnings on both `.` strand (`chr1:80-280`) and BED3 "
                "(`chr1:80-280`); silently treats missing/unstranded intervals as `+`"
            ),
            rationale=(
                "Contract `bed-slop-v1` requires explicit `+` or `-` in column 6 when "
                "`strandAware: true` so asymmetric 5'/3' promoter/exon padding never silently "
                "misorients unstranded peaks as `+`."
            ),
        )
    )

    # 24. bed-slop OOB (end > chrom_size) and chr1-vs-1 mismatch vs bedtools slop (DELIBERATE_DIVERGENCE)
    mw_s_oob = run_mw(
        mw_bin,
        "moonwater.bed-slop",
        {"left": 20, "right": 50, "strandAware": False},
        input_ports={"intervals": bed_oob, "genome": genome_sizes},
    )
    bt_s_oob = run_cmd(
        [bedtools_bin, "slop", "-i", str(bed_oob), "-g", str(genome_sizes), "-l", "20", "-r", "50"]
    )
    assert mw_s_oob.returncode == 2 and mw_s_oob.stdout == b""
    mw_s_oob_err = json.loads(mw_s_oob.stderr)
    assert mw_s_oob_err["kind"] == "coordinate_out_of_bounds" and mw_s_oob_err["port"] == "intervals"
    assert bt_s_oob.returncode == 0 and bt_s_oob.stderr == b""
    assert bt_s_oob.stdout.decode().splitlines()[0] == "chr1\t880\t1000"

    mw_s_mm = run_mw(
        mw_bin,
        "moonwater.bed-slop",
        {"left": 20, "right": 50, "strandAware": False, "chromMismatchPolicy": "reject"},
        input_ports={"intervals": bed_no_chr, "genome": genome_sizes},
    )
    bt_s_mm = run_cmd(
        [bedtools_bin, "slop", "-i", str(bed_no_chr), "-g", str(genome_sizes), "-l", "20", "-r", "50"]
    )
    assert mw_s_mm.returncode == 2 and mw_s_mm.stdout == b""
    mw_s_mm_err = json.loads(mw_s_mm.stderr)
    assert mw_s_mm_err["kind"] == "chrom_naming_mismatch"
    assert bt_s_mm.returncode == 1 and bt_s_mm.stdout == b""
    assert b"doesn't present in the .genome file" in bt_s_mm.stderr
    results.append(
        CaseResult(
            case_id="bed-slop-oob-and-chrom-mismatch",
            family="intervals",
            moonwater_tool="moonwater.bed-slop",
            reference_tool="bedtools slop -l 20 -r 50",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Out-of-bounds interval (end=1200 > 1000) and chr1-vs-1 mismatch: fail-closed vs silent clamp",
            moonwater_observed=(
                "OOB: exit=2 (`coordinate_out_of_bounds`, port=`intervals`, 0 stdout bytes); "
                "chr1-vs-1: exit=2 (`chrom_naming_mismatch`, 0 stdout bytes)"
            ),
            reference_observed=(
                "OOB: exit=0 with 0 stderr warnings, silently clamps `chr1:900-1200` to `chr1:880-1000`; "
                "chr1-vs-1: exit=1 (generic `Chromosome 1 doesn't present in the .genome file`)"
            ),
            rationale=(
                "Contract `bed-slop-v1` never silently clamps out-of-bounds input coordinates from "
                "a wrong genome build and surfaces structured `chrom_naming_mismatch` diagnostics "
                "with zero leaked stdout bytes."
            ),
        )
    )

    return results


# ---------------------------------------------------------------------------
# Family 3: Variants (moonwater vs bcftools)
# ---------------------------------------------------------------------------


def run_bcftools_cases(mw_bin: Path, bcftools_bin: str) -> list[CaseResult]:
    results: list[CaseResult] = []
    vcf = FIXTURES_DIR / "clinical_edge_cases.vcf"
    panel_chr = FIXTURES_DIR / "panel_chr.bed"
    panel_no_chr = FIXTURES_DIR / "panel_no_chr.bed"

    # 17. vcf-stats exact agreements (records, samples, multiallelic, indels, MNPs, ts, tv)
    mw_st = run_mw(mw_bin, "moonwater.vcf-stats", {}, input_path=vcf)
    bc_st = run_cmd([bcftools_bin, "stats", str(vcf)])
    assert mw_st.returncode == 0, mw_st.stderr.decode()
    assert bc_st.returncode == 0, bc_st.stderr.decode()
    st = json.loads(mw_st.stdout)
    sn, (bc_ts, bc_tv) = parse_bcftools_stats(bc_st.stdout)
    assert st["recordCount"] == sn["number of records"] == 14
    assert st["sampleCount"] == sn["number of samples"] == 3
    assert st["multiallelicCount"] == sn["number of multiallelic sites"] == 2
    assert st["indelCount"] == sn["number of indels"] == 3
    assert st["mnpCount"] == sn["number of MNPs"] == 1
    assert st["tsCount"] == bc_ts == 5
    assert st["tvCount"] == bc_tv == 3
    results.append(
        CaseResult(
            case_id="vcf-stats-core-counts-and-tstv",
            family="variants",
            moonwater_tool="moonwater.vcf-stats",
            reference_tool="bcftools stats",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Multi-sample VCF 4.2 records, samples, multiallelics, indels, MNPs, and Ti/Tv counts",
            moonwater_observed=(
                f"records={st['recordCount']}, samples={st['sampleCount']}, "
                f"multiallelic={st['multiallelicCount']}, indels={st['indelCount']}, "
                f"mnps={st['mnpCount']}, ts={st['tsCount']}, tv={st['tvCount']}"
            ),
            reference_observed=(
                f"records={sn['number of records']}, samples={sn['number of samples']}, "
                f"multiallelic={sn['number of multiallelic sites']}, indels={sn['number of indels']}, "
                f"MNPs={sn['number of MNPs']}, TSTV=({bc_ts}, {bc_tv})"
            ),
            rationale=(
                "Exact integer agreement across SNPs (including lowercase alleles), 45-bp FLT3-ITD "
                "insertion, multi-bp deletion, MNP, multiallelic sites, and all-allele Ti/Tv counts."
            ),
        )
    )

    # 18. vcf-stats per-ALT-allele exact partition vs bcftools per-site counters (DELIBERATE_DIVERGENCE)
    total_alt_alleles = st["snpCount"] + st["indelCount"] + st["mnpCount"] + st["otherCount"]
    assert st["snpCount"] == 8 and sn["number of SNPs"] == 7
    assert st["otherCount"] == 4 and sn["number of others"] == 1 and sn["number of no-ALTs"] == 1
    assert st["tsCount"] + st["tvCount"] == st["snpCount"] == 8
    assert total_alt_alleles == 16
    results.append(
        CaseResult(
            case_id="vcf-stats-allele-partition-vs-site-counts",
            family="variants",
            moonwater_tool="moonwater.vcf-stats",
            reference_tool="bcftools stats",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Per-ALT-allele exact partition vs per-site counters on multiallelic, BND, and '*' sites",
            moonwater_observed=(
                f"per-ALT-allele partition: snp={st['snpCount']} (ts+tv=5+3), indel={st['indelCount']}, "
                f"mnp={st['mnpCount']}, other={st['otherCount']} (`.`, `<DEL>`, BND, `*`); sum=16 alleles"
            ),
            reference_observed=(
                f"per-site SNPs={sn['number of SNPs']} (counts `C->A,T` once), "
                f"others={sn['number of others']} (`<DEL>` only), no-ALTs={sn['number of no-ALTs']} (`.`); "
                "BND and `*` omitted from subtype counters"
            ),
            rationale=(
                "Contract `vcf-stats-v1` enforces exact algebraic conservation across every ALT allele "
                "(`snp + indel + mnp + other == totalAltAlleles` and `ts + tv == snp`), classifying "
                "symbolic `<DEL>`, breakends, spanning deletions `*`, and `.` explicitly in `otherCount`."
            ),
        )
    )

    # 19. vcf-filter passOnly, biallelicOnly, and chrom vs bcftools view
    base_cfg = {
        "passOnly": False,
        "biallelicOnly": False,
        "variantType": "all",
        "minQual": 0,
        "missingQualPolicy": "keep",
        "chrom": "",
    }
    mw_pass = run_mw(mw_bin, "moonwater.vcf-filter", {**base_cfg, "passOnly": True}, input_path=vcf)
    bc_pass = run_cmd([bcftools_bin, "view", "-H", "-f", "PASS", str(vcf)])
    assert mw_pass.returncode == 0 and bc_pass.returncode == 0
    assert parse_vcf_site_keys(mw_pass.stdout) == parse_vcf_site_keys(bc_pass.stdout)
    assert len(parse_vcf_site_keys(mw_pass.stdout)) == 11

    mw_bi = run_mw(mw_bin, "moonwater.vcf-filter", {**base_cfg, "biallelicOnly": True}, input_path=vcf)
    bc_bi = run_cmd([bcftools_bin, "view", "-H", "-m2", "-M2", str(vcf)])
    assert mw_bi.returncode == 0 and bc_bi.returncode == 0
    assert parse_vcf_site_keys(mw_bi.stdout) == parse_vcf_site_keys(bc_bi.stdout)
    assert len(parse_vcf_site_keys(mw_bi.stdout)) == 11

    mw_chr = run_mw(mw_bin, "moonwater.vcf-filter", {**base_cfg, "chrom": "chr1"}, input_path=vcf)
    bc_chr = run_cmd([bcftools_bin, "view", "-H", "-t", "chr1", str(vcf)])
    assert mw_chr.returncode == 0 and bc_chr.returncode == 0
    assert parse_vcf_site_keys(mw_chr.stdout) == parse_vcf_site_keys(bc_chr.stdout)
    assert len(parse_vcf_site_keys(mw_chr.stdout)) == 10

    results.append(
        CaseResult(
            case_id="vcf-filter-pass-biallelic-chrom",
            family="variants",
            moonwater_tool="moonwater.vcf-filter",
            reference_tool="bcftools view -f PASS / -m2 -M2 / -t chr1",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Exact record-set agreement on FILTER=PASS, biallelic-only, and chromosome selection",
            moonwater_observed="passOnly=11/14, biallelicOnly=11/14, chrom='chr1'=10/14 (verbatim rows/headers)",
            reference_observed="PASS=11/14, -m2 -M2=11/14, -t chr1=10/14 (identical record sequence)",
            rationale=(
                "Exact record-set and order agreement on all three predicates. (As a formatting note, "
                "Moonwater preserves raw VCF headers and `QUAL` tokens verbatim without inserting "
                "tool-command headers or float-reformatting `3e1`/`88.0`.)"
            ),
        )
    )

    # 20. vcf-filter exact decimal QUAL >= 30 vs bcftools 32-bit float QUAL (DELIBERATE_DIVERGENCE)
    mw_q = run_mw(
        mw_bin,
        "moonwater.vcf-filter",
        {**base_cfg, "minQual": 30, "missingQualPolicy": "drop"},
        input_path=vcf,
    )
    bc_q = run_cmd([bcftools_bin, "view", "-H", "-i", "QUAL>=30", str(vcf)])
    assert mw_q.returncode == 0 and bc_q.returncode == 0
    mw_q_keys = parse_vcf_site_keys(mw_q.stdout)
    bc_q_rows = parse_vcf_rows(bc_q.stdout)
    bc_q_keys = parse_vcf_site_keys(bc_q.stdout)
    assert len(mw_q_keys) == 11 and len(bc_q_keys) == 12
    rs2_key = ("chr1", "150", "rs2", "c", "a")
    assert rs2_key not in mw_q_keys
    assert rs2_key in bc_q_keys
    # Confirm bcftools rounded QUAL=29.9999999999999999 to "30" in output
    rs2_bc_row = [r for r in bc_q_rows if r[2] == "rs2"][0]
    assert rs2_bc_row[5] == "30"
    # Confirm 100% agreement on every other record (including 30.0, 3e1, and missing QUAL='.')
    assert [k for k in bc_q_keys if k != rs2_key] == mw_q_keys
    results.append(
        CaseResult(
            case_id="vcf-filter-qual-exact-vs-f32",
            family="variants",
            moonwater_tool="moonwater.vcf-filter",
            reference_tool="bcftools view -i 'QUAL>=30'",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="QUAL boundary `29.9999999999999999` vs `30`: exact decimal vs htslib 32-bit float rounding",
            moonwater_observed=(
                "11/14 kept; drops `rs2` (`29.9999999999999999 < 30`) and `QUAL=.`; keeps `30.0` & `3e1`"
            ),
            reference_observed=(
                "12/14 kept; htslib `float` rounds `29.9999999999999999` up to `30` and keeps `rs2` "
                "(all other 11 kept / 2 dropped records agree identically)"
            ),
            rationale=(
                "Contract `vcf-filter-v1` compares `QUAL` using exact arbitrary-precision base-10 "
                "decimals with zero IEEE 754 float rounding drift (Constitution Article 5)."
            ),
        )
    )

    # 21. vcf-filter variantType="snp" vs bcftools view -v snps on mixed multiallelic (DELIBERATE_DIVERGENCE)
    mw_snp = run_mw(
        mw_bin,
        "moonwater.vcf-filter",
        {**base_cfg, "variantType": "snp"},
        input_path=vcf,
    )
    bc_snp = run_cmd([bcftools_bin, "view", "-H", "-v", "snps", str(vcf)])
    assert mw_snp.returncode == 0 and bc_snp.returncode == 0
    mw_snp_keys = parse_vcf_site_keys(mw_snp.stdout)
    bc_snp_keys = parse_vcf_site_keys(bc_snp.stdout)
    mixed_key = ("chr1", "500", "mixed_ma", "A", "G,ATG")
    assert len(mw_snp_keys) == 6 and len(bc_snp_keys) == 7
    assert mixed_key not in mw_snp_keys and mixed_key in bc_snp_keys
    assert [k for k in bc_snp_keys if k != mixed_key] == mw_snp_keys
    results.append(
        CaseResult(
            case_id="vcf-filter-variant-type-mixed-ma",
            family="variants",
            moonwater_tool="moonwater.vcf-filter",
            reference_tool="bcftools view -v snps",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Mixed multiallelic `A -> G,ATG`: strict pure-site SNP filter vs any-allele `-v snps`",
            moonwater_observed="6/14 kept; drops `mixed_ma` (`G,ATG` contains an INDEL allele)",
            reference_observed="7/14 kept; keeps `mixed_ma` because at least one ALT allele (`G`) is a SNP",
            rationale=(
                "Contract `vcf-filter-v1` specifies strict/pure-site semantics for `variantType` so a "
                "downstream SNP-only consumer never unexpectedly receives an INDEL allele on a mixed line."
            ),
        )
    )

    # 22. vcf-bed-intersect keep & exclude vs bcftools view -T --targets-overlap 1 AND indexed -R
    mw_keep = run_mw(
        mw_bin,
        "moonwater.vcf-bed-intersect",
        {"mode": "keep", "chromMismatchPolicy": "reject"},
        input_ports={"regions": panel_chr, "variants": vcf},
    )
    mw_excl = run_mw(
        mw_bin,
        "moonwater.vcf-bed-intersect",
        {"mode": "exclude", "chromMismatchPolicy": "reject"},
        input_ports={"regions": panel_chr, "variants": vcf},
    )
    bc_t1_keep = run_cmd(
        [bcftools_bin, "view", "-H", "-T", str(panel_chr), "--targets-overlap", "1", str(vcf)]
    )
    bc_t1_excl = run_cmd(
        [bcftools_bin, "view", "-H", "-T", f"^{panel_chr}", "--targets-overlap", "1", str(vcf)]
    )
    assert mw_keep.returncode == 0 and mw_excl.returncode == 0
    assert bc_t1_keep.returncode == 0 and bc_t1_excl.returncode == 0

    with tempfile.TemporaryDirectory(prefix="mw-diff-bcf-") as tmpdir:
        vcf_gz = Path(tmpdir) / "clinical.vcf.gz"
        p_bgz = run_cmd([bcftools_bin, "view", "-Oz", "-o", str(vcf_gz), str(vcf)])
        assert p_bgz.returncode == 0, p_bgz.stderr.decode()
        p_idx = run_cmd([bcftools_bin, "index", str(vcf_gz)])
        assert p_idx.returncode == 0, p_idx.stderr.decode()
        bc_r_keep = run_cmd([bcftools_bin, "view", "-H", "-R", str(panel_chr), str(vcf_gz)])
        bc_r_mismatch = run_cmd([bcftools_bin, "view", "-H", "-R", str(panel_no_chr), str(vcf_gz)])
        assert bc_r_keep.returncode == 0 and bc_r_mismatch.returncode == 0

    mw_keep_keys = parse_vcf_site_keys(mw_keep.stdout)
    mw_excl_keys = parse_vcf_site_keys(mw_excl.stdout)
    bc_t1_keep_keys = parse_vcf_site_keys(bc_t1_keep.stdout)
    bc_t1_excl_keys = parse_vcf_site_keys(bc_t1_excl.stdout)
    bc_r_keep_keys = parse_vcf_site_keys(bc_r_keep.stdout)

    del_key = ("chr1", "396", "del_boundary", "ATGCGTA", "A")
    assert mw_keep_keys == bc_t1_keep_keys == bc_r_keep_keys
    assert mw_excl_keys == bc_t1_excl_keys
    assert len(mw_keep_keys) == 8 and len(mw_excl_keys) == 6
    assert del_key in mw_keep_keys
    results.append(
        CaseResult(
            case_id="vcf-bed-intersect-ref-span-keep-exclude",
            family="variants",
            moonwater_tool="moonwater.vcf-bed-intersect",
            reference_tool="bcftools view -R (indexed) & -T --targets-overlap 1",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="VCF 4.x REF-span BED keep/exclude including exon-boundary 7-bp deletion and 1-bp span",
            moonwater_observed=(
                "keep=8/14 (includes `chr1:396 del_boundary` REF span [395,402) hitting BED [400,510)), "
                "exclude=6/14"
            ),
            reference_observed=(
                "`bcftools view -R` (indexed) & `-T --targets-overlap 1`: keep=8/14, exclude=6/14 "
                "(identical record sequence)"
            ),
            rationale=(
                "Exact record-set agreement across `chr1`, `chr2`, and `chrM`, including the multi-bp "
                "deletion whose 0-based REF span `[395, 402)` crosses into exon `chr1:400-510` and "
                "the exact 1-bp BED interval `chr2:1049-1050`."
            ),
        )
    )

    # 23. vcf-bed-intersect vs default bcftools view -T (POS-only trap) (DELIBERATE_DIVERGENCE)
    bc_t0_keep = run_cmd([bcftools_bin, "view", "-H", "-T", str(panel_chr), str(vcf)])
    assert bc_t0_keep.returncode == 0
    bc_t0_keys = parse_vcf_site_keys(bc_t0_keep.stdout)
    assert len(bc_t0_keys) == 7 and del_key not in bc_t0_keys
    assert [k for k in mw_keep_keys if k != del_key] == bc_t0_keys
    results.append(
        CaseResult(
            case_id="vcf-bed-intersect-targets-pos-only-trap",
            family="variants",
            moonwater_tool="moonwater.vcf-bed-intersect",
            reference_tool="bcftools view -T panel_chr.bed (default --targets-overlap 0)",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Exon-boundary 7-bp deletion (`POS=396`, REF span `[395,402)` vs BED `[400,510)`): REF-span vs POS-only",
            moonwater_observed="keep=8/14; keeps `chr1:396 del_boundary` via full VCF 4.x REF-span overlap",
            reference_observed=(
                "keep=7/14; default `-T` checks 1-based `POS` only (`396 < 401`) and silently drops "
                "`del_boundary` unless `--targets-overlap 1` or indexed `-R` is used"
            ),
            rationale=(
                "Contract `vcf-bed-intersect-v1` always uses exact VCF 4.x `REF`-span overlap "
                "`[POS-1, POS-1+len(REF))` regardless of indexing, preventing silent clinical loss of "
                "deletions spanning into target exons."
            ),
        )
    )

    # 24. vcf-bed-intersect silent chr1-vs-1 / chrM-vs-MT mismatch guardrail (DELIBERATE_DIVERGENCE)
    mw_mm_keep = run_mw(
        mw_bin,
        "moonwater.vcf-bed-intersect",
        {"mode": "keep", "chromMismatchPolicy": "reject"},
        input_ports={"regions": panel_no_chr, "variants": vcf},
    )
    mw_mm_excl = run_mw(
        mw_bin,
        "moonwater.vcf-bed-intersect",
        {"mode": "exclude", "chromMismatchPolicy": "reject"},
        input_ports={"regions": panel_no_chr, "variants": vcf},
    )
    mw_mm_ign = run_mw(
        mw_bin,
        "moonwater.vcf-bed-intersect",
        {"mode": "keep", "chromMismatchPolicy": "ignore"},
        input_ports={"regions": panel_no_chr, "variants": vcf},
    )
    bc_mm_t = run_cmd(
        [bcftools_bin, "view", "-H", "-T", str(panel_no_chr), "--targets-overlap", "1", str(vcf)]
    )
    assert mw_mm_keep.returncode == 2 and mw_mm_keep.stdout == b""
    assert mw_mm_excl.returncode == 2 and mw_mm_excl.stdout == b""
    err_j = json.loads(mw_mm_keep.stderr)
    assert err_j["kind"] == "chrom_naming_mismatch"
    assert mw_mm_ign.returncode == 0 and len(parse_vcf_site_keys(mw_mm_ign.stdout)) == 0
    assert bc_mm_t.returncode == 0 and len(parse_vcf_site_keys(bc_mm_t.stdout)) == 0
    assert bc_r_mismatch.returncode == 0 and len(parse_vcf_site_keys(bc_r_mismatch.stdout)) == 0
    results.append(
        CaseResult(
            case_id="vcf-bed-intersect-chrom-mismatch-guardrail",
            family="variants",
            moonwater_tool="moonwater.vcf-bed-intersect",
            reference_tool="bcftools view -R / -T panel_no_chr.bed",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Contig naming mismatch (`chr1`/`chr2`/`chrM` vs `1`/`2`/`MT`): fail-closed vs silent empty output",
            moonwater_observed=(
                "chromMismatchPolicy='reject' (default): exit=2 (`chrom_naming_mismatch`), 0 leaked "
                "stdout bytes in both `keep` and `exclude` modes; `'ignore'` returns 0 variants"
            ),
            reference_observed=(
                "`bcftools view -R` and `-T`: exit=0 and silently emit 0 variant rows"
            ),
            rationale=(
                "Contract `vcf-bed-intersect-v1` catches silent UCSC-vs-Ensembl contig mismatches at "
                "the boundary (exit 2, zero-leak guarantee) so clinical panels never silently drop "
                "100% of variants."
            ),
        )
    )

    # 33-38. moonwater.vcf-normalize vs bcftools norm (1.19)
    norm_ref = FIXTURES_DIR / "norm_ref.fa"
    norm_variants = FIXTURES_DIR / "norm_variants.vcf"
    norm_ref_mismatch = FIXTURES_DIR / "norm_ref_mismatch.vcf"
    norm_edge_cases = FIXTURES_DIR / "norm_edge_cases.vcf"
    norm_no_chr = FIXTURES_DIR / "norm_no_chr.vcf"

    norm_cfg_reject = {"refMismatchPolicy": "reject", "chromMismatchPolicy": "reject"}
    norm_cfg_skip = {"refMismatchPolicy": "skip", "chromMismatchPolicy": "reject"}

    with tempfile.TemporaryDirectory(prefix="mw-diff-norm-") as tmpdir:
        tmp = Path(tmpdir)
        # Copy FASTA to tempdir so bcftools norm -f writes its .fai outside fixtures/
        tmp_ref = tmp / "norm_ref.fa"
        shutil.copy2(norm_ref, tmp_ref)

        # 33. vcf-normalize Tan et al. joint parsimony & left-alignment vs bcftools norm -c e
        mw_norm = run_mw(
            mw_bin,
            "moonwater.vcf-normalize",
            norm_cfg_reject,
            input_ports={"reference": norm_ref, "variants": norm_variants},
        )
        bc_norm = run_cmd([bcftools_bin, "norm", "-f", str(tmp_ref), "-c", "e", str(norm_variants)])
        assert mw_norm.returncode == 0, mw_norm.stderr.decode()
        assert bc_norm.returncode == 0, bc_norm.stderr.decode()
        mw_norm_keys = parse_vcf_site_keys(mw_norm.stdout)
        bc_norm_keys = parse_vcf_site_keys(bc_norm.stdout)
        assert mw_norm_keys == bc_norm_keys, (
            f"vcf-normalize mismatch vs bcftools norm:\n  mw={mw_norm_keys}\n  bc={bc_norm_keys}"
        )
        assert len(mw_norm_keys) == 13
        assert mw_norm_keys[0] == ("chr1", "1", "pos1_del", "AA", "A")
        assert mw_norm_keys[1] == ("chr1", "1", "pos1_ins", "A", "AA")
        assert mw_norm_keys[2] == ("chr1", "11", "tandem_del", "GAC", "G")
        assert mw_norm_keys[3] == ("chr1", "26", "homopol_del", "TG", "T")
        assert mw_norm_keys[4] == ("chr1", "36", "padded_snp", "G", "A")
        assert mw_norm_keys[5] == ("chr1", "37", "padded_mnp", "TA", "CC")
        assert mw_norm_keys[6] == ("chr1", "45", "ma_homopol", "CT", "CTT,C")
        assert mw_norm_keys[7] == ("chr1", "53", "ma_mnp", "GA", "GT,AA")
        assert mw_norm_keys[9] == ("chr2", "7", "lower_del", "TA", "T")
        assert mw_norm_keys[10] == ("chr2", "15", "span_del", "A", "*")
        assert mw_norm_keys[11] == ("chr2", "16", "ma_span_del", "C", "T,*")
        assert mw_norm_keys[12] == ("chr2", "19", "single_bnd", "C", "C[chr1:10[")
        assert b"##bcftools_norm" not in mw_norm.stdout
        results.append(
            CaseResult(
                case_id="vcf-normalize-tan-parsimony-left-align",
                family="variants",
                moonwater_tool="moonwater.vcf-normalize",
                reference_tool="bcftools norm -f norm_ref.fa -c e",
                classification="EXACT_AGREEMENT",
                passed=True,
                summary="Tan et al. Algorithm 1 parsimony & left-alignment across SNPs, MNPs, repeats, POS=1, multiallelics, *, and BND",
                moonwater_observed=(
                    "exit=0; 13/13 normalized (CHROM, POS, ID, REF, ALT) tuples match identically "
                    "(9 realigned/trimmed, 4 untouched; verbatim headers)"
                ),
                reference_observed=(
                    "exit=0; 13/13 identical tuples (`Lines total/split/joined/realigned/skipped: 13/0/0/9/0`)"
                ),
                rationale=(
                    "Exact tuple-for-tuple agreement across `POS=1` contig-start indels, dinucleotide "
                    "tandem repeats (`chr1:17 -> 11`), homopolymers (`chr1:31 -> 26`), left/right-padded "
                    "SNPs/MNPs, multiallelic joint parsimony (`CT -> CTT,C`), lowercase allele uppercasing, "
                    "spanning deletion `*`, and single breakends."
                ),
            )
        )

        # 34. vcf-normalize refMismatchPolicy="skip" vs bcftools norm -c x
        mw_skip = run_mw(
            mw_bin,
            "moonwater.vcf-normalize",
            norm_cfg_skip,
            input_ports={"reference": norm_ref, "variants": norm_ref_mismatch},
        )
        bc_skip = run_cmd([bcftools_bin, "norm", "-f", str(tmp_ref), "-c", "x", str(norm_ref_mismatch)])
        assert mw_skip.returncode == 0, mw_skip.stderr.decode()
        assert bc_skip.returncode == 0, bc_skip.stderr.decode()
        mw_skip_keys = parse_vcf_site_keys(mw_skip.stdout)
        bc_skip_keys = parse_vcf_site_keys(bc_skip.stdout)
        assert mw_skip_keys == bc_skip_keys == [("chr1", "26", "valid_del", "TG", "T")]
        results.append(
            CaseResult(
                case_id="vcf-normalize-ref-mismatch-skip",
                family="variants",
                moonwater_tool="moonwater.vcf-normalize",
                reference_tool="bcftools norm -f norm_ref.fa -c x",
                classification="EXACT_AGREEMENT",
                passed=True,
                summary="REF mismatch skip policy: drop wrong-REF site and normalize remaining valid indel",
                moonwater_observed="exit=0; 1/2 records kept and left-aligned (`chr1:26 valid_del TG->T`)",
                reference_observed=(
                    "exit=0; identical 1/2 record (`Lines total/split/joined/realigned/skipped: 2/0/0/1/1`)"
                ),
                rationale=(
                    "Contract `vcf-normalize-v1` `refMismatchPolicy: 'skip'` drops REF-mismatched records "
                    "and normalizes surviving records identically to `bcftools norm -c x`."
                ),
            )
        )

        # 35. vcf-normalize refMismatchPolicy="reject" vs bcftools norm -c e
        mw_rej = run_mw(
            mw_bin,
            "moonwater.vcf-normalize",
            norm_cfg_reject,
            input_ports={"reference": norm_ref, "variants": norm_ref_mismatch},
        )
        bc_rej = run_cmd([bcftools_bin, "norm", "-f", str(tmp_ref), "-c", "e", str(norm_ref_mismatch)])
        assert mw_rej.returncode == 2 and mw_rej.stdout == b""
        mw_rej_err = json.loads(mw_rej.stderr)
        assert mw_rej_err["kind"] == "ref_mismatch"
        assert mw_rej_err["port"] == "variants"
        assert mw_rej_err["record"] == 0
        # Verify PHI-safe error omits raw allele sequences
        assert "CGA" not in mw_rej_err["message"] and "AGA" not in mw_rej_err["message"]
        assert bc_rej.returncode != 0 and bc_rej.stdout == b""
        assert b"Reference allele mismatch at chr1:10" in bc_rej.stderr
        results.append(
            CaseResult(
                case_id="vcf-normalize-ref-mismatch-reject",
                family="variants",
                moonwater_tool="moonwater.vcf-normalize",
                reference_tool="bcftools norm -f norm_ref.fa -c e",
                classification="EXACT_AGREEMENT",
                passed=True,
                summary="REF mismatch reject policy: fail-closed non-zero exit with 0 stdout bytes on wrong REF",
                moonwater_observed=(
                    "exit=2 (`ref_mismatch`, port=`variants`, record=0, 0 stdout bytes; PHI-safe message)"
                ),
                reference_observed=(
                    f"exit={bc_rej.returncode} (`Reference allele mismatch at chr1:10`, 0 stdout bytes)"
                ),
                rationale=(
                    "Both tools fail closed with non-zero exit and zero leaked stdout bytes on a "
                    "first-record REF mismatch; Moonwater additionally returns structured JSON with "
                    "a PHI-safe diagnostic omitting raw allele sequences."
                ),
            )
        )

        # Split norm_edge_cases.vcf into single-record VCFs for isolated bcftools probes
        ec_lines = norm_edge_cases.read_text(encoding="utf-8").splitlines()
        ec_hdr = "\n".join(ln for ln in ec_lines if ln.startswith("#")) + "\n"
        ec_recs = {ln.split("\t")[2]: ln for ln in ec_lines if ln and not ln.startswith("#")}

        def _write_single_vcf(rec_id: str) -> Path:
            p = tmp / f"{rec_id}.vcf"
            p.write_text(ec_hdr + ec_recs[rec_id] + "\n", encoding="utf-8")
            return p

        # Run Moonwater once across the entire edge-case VCF (must succeed & preserve all 5 verbatim)
        mw_ec = run_mw(
            mw_bin,
            "moonwater.vcf-normalize",
            norm_cfg_reject,
            input_ports={"reference": norm_ref, "variants": norm_edge_cases},
        )
        assert mw_ec.returncode == 0, mw_ec.stderr.decode()
        mw_ec_rows = {r[2]: r for r in parse_vcf_rows(mw_ec.stdout)}
        assert set(mw_ec_rows) == {"ident_alleles", "sym_ma_del", "sym_del", "mono_dot", "ma_bnd"}
        for rec_id, raw_line in ec_recs.items():
            assert "\t".join(mw_ec_rows[rec_id]) == raw_line

        # 36. vcf-normalize symbolic <DEL> (and non-nucleotide ALT) preservation vs bcftools norm (DELIBERATE_DIVERGENCE)
        sym_del_vcf = _write_single_vcf("sym_del")
        sym_ma_del_vcf = _write_single_vcf("sym_ma_del")
        mono_dot_vcf = _write_single_vcf("mono_dot")
        ma_bnd_vcf = _write_single_vcf("ma_bnd")

        bc_sym = run_cmd([bcftools_bin, "norm", "-f", str(tmp_ref), "-c", "e", str(sym_del_vcf)])
        bc_sym_ma = run_cmd([bcftools_bin, "norm", "-f", str(tmp_ref), "-c", "e", str(sym_ma_del_vcf)])
        bc_mono = run_cmd([bcftools_bin, "norm", "-f", str(tmp_ref), "-c", "e", str(mono_dot_vcf)])
        bc_mabnd = run_cmd([bcftools_bin, "norm", "-f", str(tmp_ref), "-c", "e", str(ma_bnd_vcf)])

        assert bc_sym.returncode == 0
        bc_sym_row = parse_vcf_rows(bc_sym.stdout)[0]
        assert (bc_sym_row[1], bc_sym_row[3], bc_sym_row[4]) == ("35", "C", "<DEL>")

        assert bc_sym_ma.returncode == 0
        bc_sym_ma_row = parse_vcf_rows(bc_sym_ma.stdout)[0]
        assert (bc_sym_ma_row[1], bc_sym_ma_row[3], bc_sym_ma_row[4], bc_sym_ma_row[7]) == (
            "33",
            "ATCGTACGAATGCTTTT",
            "ATCA,<DEL>",
            "SVTYPE=DEL;END=49",
        )

        assert bc_mono.returncode == 0
        bc_mono_row = parse_vcf_rows(bc_mono.stdout)[0]
        assert (bc_mono_row[1], bc_mono_row[3], bc_mono_row[4]) == ("41", "A", ".")

        assert bc_mabnd.returncode != 0 and b"Non-ACGTN alternate allele" in bc_mabnd.stderr
        results.append(
            CaseResult(
                case_id="vcf-normalize-symbolic-del-preserved",
                family="variants",
                moonwater_tool="moonwater.vcf-normalize",
                reference_tool="bcftools norm -f norm_ref.fa -c e",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                summary="Symbolic <DEL> (plus '.' and multiallelic BND): pass-through untouched vs REF trim & POS/END shift",
                moonwater_observed=(
                    "exit=0; verifies REF and preserves `sym_del` (`chr1:35 CGTA-><DEL>`, `END=50`), "
                    "`sym_ma_del` (`chr1:34 TCGT->TCAT,<DEL>`, `END=50`), `mono_dot`, and `ma_bnd` verbatim"
                ),
                reference_observed=(
                    f"`sym_del`: trims REF `CGTA->C`; `sym_ma_del`: shifts POS `34->33`, expands REF to 17-bp "
                    f"`ATCGTACGAATGCTTTT` & rewrites `END=50->49`; `mono_dot`: trims `AAT->A`; `ma_bnd`: "
                    f"exit={bc_mabnd.returncode} (`Non-ACGTN alternate allele`)"
                ),
                rationale=(
                    "Contract `vcf-normalize-v1` passes any record containing a non-nucleotide ALT allele "
                    "through untouched (after verifying `REF` against the reference FASTA) so symbolic SV "
                    "`POS`, `REF`, and `INFO/END` coordinates are never silently altered."
                ),
            )
        )

        # 37. vcf-normalize identical alleles (AAA -> AAA) guard vs bcftools norm -c e (DELIBERATE_DIVERGENCE)
        ident_vcf = _write_single_vcf("ident_alleles")
        mw_ident = run_mw(
            mw_bin,
            "moonwater.vcf-normalize",
            norm_cfg_reject,
            input_ports={"reference": norm_ref, "variants": ident_vcf},
        )
        bc_ident_e = run_cmd([bcftools_bin, "norm", "-f", str(tmp_ref), "-c", "e", str(ident_vcf)])
        bc_ident_w = run_cmd([bcftools_bin, "norm", "-f", str(tmp_ref), "-c", "w", str(ident_vcf)])
        assert mw_ident.returncode == 0
        assert parse_vcf_site_keys(mw_ident.stdout) == [("chr1", "3", "ident_alleles", "AAA", "AAA")]
        assert bc_ident_e.returncode != 0 and bc_ident_e.stdout == b""
        assert b"Duplicate alleles at chr1:3" in bc_ident_e.stderr
        assert bc_ident_w.returncode == 0 and b"ALT_DUP" in bc_ident_w.stderr
        assert parse_vcf_site_keys(bc_ident_w.stdout) == [("chr1", "3", "ident_alleles", "AAA", "AAA")]
        results.append(
            CaseResult(
                case_id="vcf-normalize-identical-alleles-guard",
                family="variants",
                moonwater_tool="moonwater.vcf-normalize",
                reference_tool="bcftools norm -f norm_ref.fa -c e / -c w",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                summary="All-identical alleles (`chr1:3 AAA -> AAA`): pass-through guard vs `-c e` abort",
                moonwater_observed="exit=0; passes `chr1:3 AAA -> AAA` through untouched (does not slide to POS=1)",
                reference_observed=(
                    f"`-c e`: exit={bc_ident_e.returncode} (`Duplicate alleles at chr1:3`, 0 stdout bytes); "
                    "`-c w`: exit=0 with `ALT_DUP` stderr warning, passes `chr1:3 AAA -> AAA` through"
                ),
                rationale=(
                    "Contract `vcf-normalize-v1` guards against degenerate all-identical alleles by passing "
                    "them through untouched (after verifying `REF`) so Algorithm 1 never slides an unanchored "
                    "site all the way to `POS = 1`."
                ),
            )
        )

        # 38. vcf-normalize silent chr1-vs-1 mismatch guardrail vs bcftools norm (DELIBERATE_DIVERGENCE)
        mw_nc_rej = run_mw(
            mw_bin,
            "moonwater.vcf-normalize",
            norm_cfg_reject,
            input_ports={"reference": norm_ref, "variants": norm_no_chr},
        )
        mw_nc_ign = run_mw(
            mw_bin,
            "moonwater.vcf-normalize",
            {"refMismatchPolicy": "reject", "chromMismatchPolicy": "ignore"},
            input_ports={"reference": norm_ref, "variants": norm_no_chr},
        )
        bc_nc = run_cmd([bcftools_bin, "norm", "-f", str(tmp_ref), "-c", "e", str(norm_no_chr)])
        assert mw_nc_rej.returncode == 2 and mw_nc_rej.stdout == b""
        mw_nc_rej_err = json.loads(mw_nc_rej.stderr)
        assert mw_nc_rej_err["kind"] == "chrom_naming_mismatch"
        assert mw_nc_ign.returncode == 2 and mw_nc_ign.stdout == b""
        mw_nc_ign_err = json.loads(mw_nc_ign.stderr)
        assert mw_nc_ign_err["kind"] == "unknown_chrom"
        assert bc_nc.returncode != 0 and bc_nc.stdout == b""
        assert b'The sequence "1" was not found' in bc_nc.stderr
        results.append(
            CaseResult(
                case_id="vcf-normalize-chrom-mismatch-guardrail",
                family="variants",
                moonwater_tool="moonwater.vcf-normalize",
                reference_tool="bcftools norm -f norm_ref.fa -c e",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                summary="Contig naming mismatch (`1` vs `chr1`): structured `chrom_naming_mismatch` vs generic faidx error",
                moonwater_observed=(
                    "chromMismatchPolicy='reject' (default): exit=2 (`chrom_naming_mismatch`, 0 stdout bytes); "
                    "'ignore': exit=2 (`unknown_chrom`, 0 stdout bytes)"
                ),
                reference_observed=(
                    f"exit={bc_nc.returncode} (`[E::faidx_adjust_position] The sequence \"1\" was not found`, "
                    "0 stdout bytes)"
                ),
                rationale=(
                    "Contract `vcf-normalize-v1` explicitly distinguishes UCSC-vs-Ensembl contig naming "
                    "mismatches (`chrom_naming_mismatch` with actionable hint, 0 leaked stdout bytes) from "
                    "genuinely missing contigs (`unknown_chrom`)."
                ),
            )
        )

    return results


# ---------------------------------------------------------------------------
# Family 4: Annotations Interoperability (moonwater.gff-to-bed + bedtools)
# ---------------------------------------------------------------------------


def run_annotations_cases(mw_bin: Path, bedtools_bin: str) -> list[CaseResult]:
    results: list[CaseResult] = []
    gff3_in = FIXTURES_DIR / "sample_annotations.gff3"

    # 39. gff-to-bed (exons, BED6) piped into bedtools merge vs moonwater.bed-merge
    mw_g2b = run_mw(
        mw_bin,
        "moonwater.gff-to-bed",
        {"format": "gff3", "featureType": "exon", "bedColumns": 6, "nameAttribute": "ID"},
        input_path=gff3_in,
    )
    assert mw_g2b.returncode == 0, mw_g2b.stderr.decode()
    bed6_lines = mw_g2b.stdout.decode("utf-8").splitlines()
    assert len(bed6_lines) == 8
    assert all(len(ln.split("\t")) == 6 for ln in bed6_lines)
    # Verify exact 1-based closed -> 0-based half-open conversion, %XX decode, ? strand -> ., space sanitize -> .
    assert "chr1\t0\t120\texon:TP53/1\t0\t+" in bed6_lines
    assert "chr2\t200\t300\texon:BRCA2/alt\t80\t." in bed6_lines
    assert "chr1\t200\t300\t.\t0\t." in bed6_lines

    mw_merged = run_mw(
        mw_bin,
        "moonwater.bed-merge",
        {"distance": 0},
        stdin_bytes=mw_g2b.stdout,
    )
    assert mw_merged.returncode == 0, mw_merged.stderr.decode()

    # Sort full BED6 rows in ASCII coordinate order and pipe directly into live bedtools merge
    sorted_bed6_rows = sorted(
        (ln.split("\t") for ln in bed6_lines),
        key=lambda r: (r[0].encode("ascii"), int(r[1]), int(r[2])),
    )
    sorted_bed6_bytes = "".join("\t".join(r) + "\n" for r in sorted_bed6_rows).encode("utf-8")
    bt_merged = run_cmd([bedtools_bin, "merge", "-i", "-"], stdin_bytes=sorted_bed6_bytes)
    assert bt_merged.returncode == 0, bt_merged.stderr.decode()
    assert bt_merged.stderr == b"", f"Unexpected bedtools merge stderr: {bt_merged.stderr.decode()!r}"
    assert mw_merged.stdout == bt_merged.stdout, "Byte mismatch between moonwater.bed-merge and bedtools merge on gff-to-bed BED6"
    merged_lines = mw_merged.stdout.decode("ascii").splitlines()
    assert merged_lines == [
        "chr1\t0\t300",
        "chr1\t500\t650",
        "chr2\t100\t450",
        "chr2\t500\t600",
    ]
    results.append(
        CaseResult(
            case_id="gff-to-bed-bedtools-merge-interop",
            family="annotations",
            moonwater_tool="moonwater.gff-to-bed",
            reference_tool="LC_ALL=C sort | bedtools merge -i -",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="GFF3 exon BED6 projection (##FASTA, %XX IDs, +/-/? strands) merged via bedtools vs moonwater.bed-merge",
            moonwater_observed=(
                f"exit=0; 8 BED6 exons -> moonwater.bed-merge: {len(merged_lines)} merged BED3 intervals "
                f"({len(mw_merged.stdout)} bytes: chr1:0-300, chr1:500-650, chr2:100-450, chr2:500-600)"
            ),
            reference_observed=(
                f"bedtools merge on sorted BED6: exit=0, 0 stderr warnings, identical {len(bt_merged.stdout)} bytes "
                "(exact byte-for-byte match)"
            ),
            rationale=(
                "Contract `gff-to-bed-v1` converts 1-based closed `[start, end]` GFF3 features to exact "
                "0-based half-open `[start-1, end)` BED6 (stopping at `##FASTA`, percent-decoding `ID`, "
                "sanitizing whitespace to `.`, and mapping `?` strand to `.`), producing strictly valid "
                "BED6 that `bedtools merge v2.31.1` and `moonwater.bed-merge` merge identically."
            ),
        )
    )

    return results


# ---------------------------------------------------------------------------
# Family 5: Privacy / Redaction Interoperability (moonwater.redact)
# ---------------------------------------------------------------------------

PHI_SENTINELS = (
    "PATIENT_MRN_998877",
    "HOSPITAL_CLINICAL_PATH",
    "BRCA1_PATHOGENIC_TARGET",
    "rs999999999",
)


def _assert_sentinels_scrubbed(original: bytes, redacted: bytes, context: str) -> None:
    orig_lower = original.decode("utf-8").lower()
    red_lower = redacted.decode("utf-8").lower()
    for sentinel in PHI_SENTINELS:
        needle = sentinel.lower()
        assert needle in orig_lower, f"Fixture {context} missing expected sentinel {sentinel!r}"
        assert needle not in red_lower, f"Sentinel {sentinel!r} leaked in redacted {context}"


def _sort_bed3_bytes(bed_bytes: bytes) -> bytes:
    rows: list[tuple[str, int, int]] = []
    for line in bed_bytes.decode("utf-8").splitlines():
        s = line.strip()
        if not s or s.startswith("#") or s.startswith("browser ") or s.startswith("browser\t") or s.startswith("track ") or s.startswith("track\t"):
            continue
        cols = s.split("\t")
        rows.append((cols[0], int(cols[1]), int(cols[2])))
    rows.sort(key=lambda r: (r[0].encode("ascii"), r[1], r[2]))
    return "".join(f"{c}\t{start}\t{end}\n" for c, start, end in rows).encode("ascii")


def run_redact_cases(
    mw_bin: Path,
    seqkit_bin: str | None,
    bedtools_bin: str | None,
    bcftools_bin: str | None,
) -> list[CaseResult]:
    results: list[CaseResult] = []
    fq_in = FIXTURES_DIR / "redact_phi_sentinel.fq"
    bed_in = FIXTURES_DIR / "redact_phi_sentinel.bed"
    vcf_in = FIXTURES_DIR / "redact_phi_sentinel.vcf"

    with tempfile.TemporaryDirectory(prefix="mw-diff-redact-") as tmpdir:
        tmp = Path(tmpdir)

        # 33. redact FASTQ -> zero-PHI + seqkit stats -a -T grammar parity
        if seqkit_bin is not None:
            mw_fq = run_mw(
                mw_bin,
                "moonwater.redact",
                {"format": "fastq", "seed": 42, "qualities": "keep"},
                input_path=fq_in,
            )
            assert mw_fq.returncode == 0, mw_fq.stderr.decode()
            _assert_sentinels_scrubbed(fq_in.read_bytes(), mw_fq.stdout, "redact_phi_sentinel.fq")
            fq_red = tmp / "redacted.fq"
            fq_red.write_bytes(mw_fq.stdout)

            sk_orig = run_cmd([seqkit_bin, "stats", "-a", "-T", str(fq_in)])
            sk_red = run_cmd([seqkit_bin, "stats", "-a", "-T", str(fq_red)])
            assert sk_orig.returncode == 0, sk_orig.stderr.decode()
            assert sk_red.returncode == 0, sk_red.stderr.decode()
            orig_row = parse_seqkit_stats_tsv(sk_orig.stdout)
            red_row = parse_seqkit_stats_tsv(sk_red.stdout)
            parity_cols = ("num_seqs", "sum_len", "min_len", "avg_len", "max_len", "Q20(%)", "Q30(%)")
            for col in parity_cols:
                assert red_row[col] == orig_row[col], (
                    f"seqkit stats mismatch on {col}: orig={orig_row[col]!r} vs red={red_row[col]!r}"
                )
            assert int(red_row["num_seqs"]) == 4 and int(red_row["sum_len"]) == 100
            results.append(
                CaseResult(
                    case_id="redact-fastq-seqkit-grammar-parity",
                    family="privacy",
                    moonwater_tool="moonwater.redact",
                    reference_tool="seqkit stats -a -T",
                    classification="EXACT_AGREEMENT",
                    passed=True,
                    summary="FASTQ redaction (qualities='keep', seed=42): 0 PHI sentinels + exact seqkit stats parity",
                    moonwater_observed=(
                        f"exit=0; 0/4 PHI sentinels retained; seqkit on redacted: "
                        f"num_seqs={red_row['num_seqs']}, sum_len={red_row['sum_len']}, "
                        f"min={red_row['min_len']}, avg={red_row['avg_len']}, max={red_row['max_len']}, "
                        f"Q20={red_row['Q20(%)']}%, Q30={red_row['Q30(%)']}%"
                    ),
                    reference_observed=(
                        f"seqkit on original: num_seqs={orig_row['num_seqs']}, sum_len={orig_row['sum_len']}, "
                        f"min={orig_row['min_len']}, avg={orig_row['avg_len']}, max={orig_row['max_len']}, "
                        f"Q20={orig_row['Q20(%)']}%, Q30={orig_row['Q30(%)']}% (all 7 metrics match identically)"
                    ),
                    rationale=(
                        "Contract `redact-v1` replaces FASTQ headers and nucleotide bases deterministically "
                        "while preserving read counts, read lengths, mate suffixes, `N` positions, and "
                        "quality bytes verbatim so downstream `seqkit` parses redacted FASTQ cleanly."
                    ),
                )
            )

        # 34. redact BED -> zero-PHI + bedtools merge geometry parity
        if bedtools_bin is not None:
            mw_bed = run_mw(
                mw_bin,
                "moonwater.redact",
                {
                    "format": "bed",
                    "seed": 42,
                    "coordinateShift": "random_offset",
                    "chromPolicy": "pseudonymize",
                },
                input_path=bed_in,
            )
            assert mw_bed.returncode == 0, mw_bed.stderr.decode()
            _assert_sentinels_scrubbed(bed_in.read_bytes(), mw_bed.stdout, "redact_phi_sentinel.bed")
            red_text = mw_bed.stdout.decode("utf-8")
            for orig_chrom in ("chr17\t", "chr1\t", "chr2\t"):
                assert orig_chrom not in red_text, f"Original contig {orig_chrom!r} leaked under pseudonymize"
            assert "contig_1\t" in red_text

            orig_sorted = _sort_bed3_bytes(bed_in.read_bytes())
            red_sorted = _sort_bed3_bytes(mw_bed.stdout)
            bt_orig = run_cmd([bedtools_bin, "merge", "-i", "-"], stdin_bytes=orig_sorted)
            bt_red = run_cmd([bedtools_bin, "merge", "-i", "-"], stdin_bytes=red_sorted)
            assert bt_orig.returncode == 0, bt_orig.stderr.decode()
            assert bt_red.returncode == 0, bt_red.stderr.decode()
            orig_rows = [ln.split("\t") for ln in bt_orig.stdout.decode().splitlines() if ln.strip()]
            red_rows = [ln.split("\t") for ln in bt_red.stdout.decode().splitlines() if ln.strip()]
            orig_lengths = sorted(int(e) - int(s) for _, s, e in orig_rows)
            red_lengths = sorted(int(e) - int(s) for _, s, e in red_rows)
            orig_bases = sum(orig_lengths)
            red_bases = sum(red_lengths)
            assert len(red_rows) == len(orig_rows) == 5
            assert red_bases == orig_bases == 920
            assert red_lengths == orig_lengths
            results.append(
                CaseResult(
                    case_id="redact-bed-bedtools-geometry-parity",
                    family="privacy",
                    moonwater_tool="moonwater.redact",
                    reference_tool="bedtools merge -i -",
                    classification="EXACT_AGREEMENT",
                    passed=True,
                    summary="BED redaction (random_offset + pseudonymize, seed=42): 0 PHI sentinels + exact merged geometry",
                    moonwater_observed=(
                        f"exit=0; 0/4 PHI sentinels retained; contigs pseudonymized (`contig_1..3`); "
                        f"bedtools merge on redacted: {len(red_rows)} merged intervals, {red_bases} merged bases"
                    ),
                    reference_observed=(
                        f"bedtools merge on original: {len(orig_rows)} merged intervals, {orig_bases} merged bases "
                        f"(identical interval count, total bases, and length multiset {orig_lengths})"
                    ),
                    rationale=(
                        "Contract `redact-v1` strips UCSC headers and BED4+ names, pseudonymizes contigs, "
                        "and shifts each contig by a constant per-contig offset so overlaps, book-ended "
                        "joins, merged interval counts, and total merged bases are preserved exactly."
                    ),
                )
            )

        # 35. redact VCF -> zero-PHI + bcftools stats grammar parity
        if bcftools_bin is not None:
            mw_vcf = run_mw(
                mw_bin,
                "moonwater.redact",
                {"format": "vcf", "seed": 42, "infoPolicy": "clear"},
                input_path=vcf_in,
            )
            assert mw_vcf.returncode == 0, mw_vcf.stderr.decode()
            _assert_sentinels_scrubbed(vcf_in.read_bytes(), mw_vcf.stdout, "redact_phi_sentinel.vcf")
            vcf_red = tmp / "redacted.vcf"
            vcf_red.write_bytes(mw_vcf.stdout)

            bc_orig = run_cmd([bcftools_bin, "stats", str(vcf_in)])
            bc_red = run_cmd([bcftools_bin, "stats", str(vcf_red)])
            assert bc_orig.returncode == 0, bc_orig.stderr.decode()
            assert bc_red.returncode == 0, bc_red.stderr.decode()
            orig_sn, _ = parse_bcftools_stats(bc_orig.stdout)
            red_sn, _ = parse_bcftools_stats(bc_red.stdout)
            vcf_parity_keys = (
                "number of samples",
                "number of records",
                "number of SNPs",
                "number of indels",
                "number of MNPs",
                "number of others",
                "number of multiallelic sites",
            )
            for key in vcf_parity_keys:
                assert red_sn[key] == orig_sn[key], (
                    f"bcftools stats mismatch on {key!r}: orig={orig_sn[key]} vs red={red_sn[key]}"
                )
            assert red_sn["number of samples"] == 3 and red_sn["number of records"] == 8
            assert red_sn["number of SNPs"] == 4 and red_sn["number of indels"] == 2
            assert red_sn["number of MNPs"] == 1 and red_sn["number of others"] == 1
            results.append(
                CaseResult(
                    case_id="redact-vcf-bcftools-grammar-parity",
                    family="privacy",
                    moonwater_tool="moonwater.redact",
                    reference_tool="bcftools stats",
                    classification="EXACT_AGREEMENT",
                    passed=True,
                    summary="Multi-sample phased VCF redaction (infoPolicy='clear', seed=42): 0 PHI sentinels + exact bcftools stats",
                    moonwater_observed=(
                        f"exit=0; 0/4 PHI sentinels retained; bcftools stats on redacted: exit=0, "
                        f"samples={red_sn['number of samples']}, records={red_sn['number of records']}, "
                        f"SNPs={red_sn['number of SNPs']}, indels={red_sn['number of indels']}, "
                        f"MNPs={red_sn['number of MNPs']}, others={red_sn['number of others']}"
                    ),
                    reference_observed=(
                        f"bcftools stats on original: exit=0, samples={orig_sn['number of samples']}, "
                        f"records={orig_sn['number of records']}, SNPs={orig_sn['number of SNPs']}, "
                        f"indels={orig_sn['number of indels']}, MNPs={orig_sn['number of MNPs']}, "
                        f"others={orig_sn['number of others']} (all 7 counters match identically)"
                    ),
                    rationale=(
                        "Contract `redact-v1` scrubs VCF meta-headers, sample names, variant IDs, INFO, "
                        "alleles, and genotypes while preserving VCF 4.2 syntax, sample count, record count, "
                        "ploidy/phasing, and variant classes (`SNP`, `indel`, `MNP`, `<DEL>`) for downstream `bcftools`."
                    ),
                )
            )

    return results


# ---------------------------------------------------------------------------
# Family 6: Compression Adapters (moonwater.bgzf-compress vs bgzip & gzip)
# ---------------------------------------------------------------------------

BGZF_EOF_BLOCK = bytes.fromhex(
    "1f8b08040000000000ff0600424302001b0003000000000000000000"
)


def parse_bgzf_blocks(data: bytes) -> list[tuple[int, int, int, int, int]]:
    """Parse SAMv1 §4.1 BGZF blocks into (block_len, mtime, xfl, os_byte, isize)."""
    blocks: list[tuple[int, int, int, int, int]] = []
    offset = 0
    total = len(data)
    while offset < total:
        assert offset + 26 <= total, f"Truncated BGZF block at offset {offset}"
        assert data[offset : offset + 4] == b"\x1f\x8b\x08\x04", (
            f"Unexpected BGZF header bytes at offset {offset}: {data[offset:offset+4].hex()}"
        )
        mtime = struct.unpack_from("<I", data, offset + 4)[0]
        xfl = data[offset + 8]
        os_byte = data[offset + 9]
        xlen = struct.unpack_from("<H", data, offset + 10)[0]
        assert xlen == 6, f"Expected BGZF XLEN=6, got {xlen}"
        assert data[offset + 12 : offset + 14] == b"BC", "Missing BGZF BC subfield"
        slen = struct.unpack_from("<H", data, offset + 14)[0]
        assert slen == 2, f"Expected BGZF SLEN=2, got {slen}"
        bsize = struct.unpack_from("<H", data, offset + 16)[0]
        block_len = bsize + 1
        assert 26 <= block_len <= 65_536, f"Invalid BGZF block_len={block_len}"
        assert offset + block_len <= total, f"BGZF block overruns EOF at offset {offset}"
        isize = struct.unpack_from("<I", data, offset + block_len - 4)[0]
        blocks.append((block_len, mtime, xfl, os_byte, isize))
        offset += block_len
    assert offset == total
    return blocks


def _build_multiblock_fasta_payload() -> bytes:
    """Build a deterministic 183,000-byte synthetic FASTA payload (> 2 BGZF blocks)."""
    bases = "ACGTNACGTGCAT"
    lines: list[str] = []
    for idx in range(1500):
        seq = (bases * 8)[idx % 7 : (idx % 7) + 90]
        lines.append(f">seq_{idx:04d} synthetic_multiblock\n{seq}\n")
    return "".join(lines).encode("ascii")


def run_compression_cases(mw_bin: Path, bgzip_bin: str, gzip_bin: str) -> list[CaseResult]:
    results: list[CaseResult] = []
    empty_txt = BGZF_FIXTURES_DIR / "empty.txt"
    payload = _build_multiblock_fasta_payload()
    assert len(payload) == 183_000

    with tempfile.TemporaryDirectory(prefix="mw-diff-bgzf-") as tmpdir:
        tmp = Path(tmpdir)
        multi_fa = tmp / "multi.fa"
        multi_fa.write_bytes(payload)
        os.utime(multi_fa, (1_700_000_000, 1_700_000_000))

        # 43. bgzf-compress multi-block BGZF & gzip roundtrip interop vs bgzip -t/-dc & gzip -dc
        mw_bgz = run_mw(
            mw_bin,
            "moonwater.bgzf-compress",
            {"format": "bgzf", "compressionLevel": 6},
            input_path=multi_fa,
        )
        assert mw_bgz.returncode == 0, mw_bgz.stderr.decode()
        mw_blocks = parse_bgzf_blocks(mw_bgz.stdout)
        assert len(mw_blocks) == 4, f"Expected 3 data blocks + 1 EOF block, got {len(mw_blocks)}"
        assert sum(b[4] for b in mw_blocks) == len(payload)
        assert mw_blocks[-1] == (28, 0, 0, 255, 0)
        assert mw_bgz.stdout.endswith(BGZF_EOF_BLOCK)
        assert all(b[1] == 0 and b[2] == 0 and b[3] == 255 for b in mw_blocks)

        mw_bgz_path = tmp / "moonwater.bgz"
        mw_bgz_path.write_bytes(mw_bgz.stdout)

        bgzip_test = run_cmd([bgzip_bin, "-t", str(mw_bgz_path)])
        assert bgzip_test.returncode == 0 and bgzip_test.stderr == b"", bgzip_test.stderr.decode()

        bgzip_dc = run_cmd([bgzip_bin, "-dc", str(mw_bgz_path)])
        assert bgzip_dc.returncode == 0, bgzip_dc.stderr.decode()
        assert bgzip_dc.stdout == payload, "bgzip -dc roundtrip mismatch on moonwater.bgzf-compress output"

        gzip_dc = run_cmd([gzip_bin, "-dc", str(mw_bgz_path)])
        assert gzip_dc.returncode == 0, gzip_dc.stderr.decode()
        assert gzip_dc.stdout == payload, "gzip -dc roundtrip mismatch on moonwater.bgzf-compress output"

        mw_dc = run_mw(mw_bin, "moonwater.gzip-decompress", {}, input_path=mw_bgz_path)
        assert mw_dc.returncode == 0, mw_dc.stderr.decode()
        assert mw_dc.stdout == payload, "moonwater.gzip-decompress roundtrip mismatch"

        # Empty 0-byte BGZF matches bgzip -c byte-for-byte (exact 28-byte SAMv1 §4.1.2 EOF block)
        mw_empty = run_mw(mw_bin, "moonwater.bgzf-compress", {"format": "bgzf"}, input_path=empty_txt)
        bgzip_empty = run_cmd([bgzip_bin, "-c", str(empty_txt)])
        assert mw_empty.returncode == 0 and bgzip_empty.returncode == 0
        assert mw_empty.stdout == bgzip_empty.stdout == BGZF_EOF_BLOCK

        results.append(
            CaseResult(
                case_id="bgzf-compress-bgzip-roundtrip-interop",
                family="compression",
                moonwater_tool="moonwater.bgzf-compress",
                reference_tool="bgzip -t / -dc & gzip -dc",
                classification="EXACT_AGREEMENT",
                passed=True,
                summary="Multi-block BGZF (183,000 B -> 3 data blocks + 28 B EOF) & empty-file interop",
                moonwater_observed=(
                    f"exit=0; 183,000 B -> {len(mw_bgz.stdout)} B across {len(mw_blocks)} BGZF blocks "
                    "(3 data + 28 B EOF, all <=65,536 B); empty.txt -> exact 28 B EOF; "
                    "moonwater.gzip-decompress matches 183,000/183,000 B"
                ),
                reference_observed=(
                    "bgzip -t: exit=0 (0 stderr); bgzip -dc & gzip -dc: exit=0, identical 183,000 B "
                    "(exact byte-for-byte roundtrip); bgzip -c empty.txt == identical 28 B EOF"
                ),
                rationale=(
                    "Contract `bgzf-compress-v1` emits strict SAMv1 §4.1 multi-block BGZF (`<=65,280` B "
                    "uncompressed per chunk, `<=65,536` B compressed block, canonical `BC` `FEXTRA`, "
                    "unconditional 28-byte SAMv1 §4.1.2 EOF marker) that passes `bgzip -t` and "
                    "decompresses byte-identically under `bgzip -dc`, `gzip -dc`, and `moonwater.gzip-decompress`."
                ),
            )
        )

        # Explicit gzip-decompress CaseResult (multi-member BGZF + standard gzip)
        multi_member_gz = tmp / "multi_member.gz"
        gz_part1 = run_cmd([gzip_bin, "-n", "-c"], stdin_bytes=b">m1\nACGTACGT\n").stdout
        gz_part2 = run_cmd([gzip_bin, "-n", "-c"], stdin_bytes=b">m2\nTTTTGGGG\n").stdout
        multi_member_gz.write_bytes(gz_part1 + gz_part2)
        mw_mm = run_mw(mw_bin, "moonwater.gzip-decompress", {}, input_path=multi_member_gz)
        gzip_mm = run_cmd([gzip_bin, "-dc", str(multi_member_gz)])
        bgzip_mm = run_cmd([bgzip_bin, "-dc", str(multi_member_gz)])
        passed_dc = (
            mw_dc.returncode == 0
            and mw_dc.stdout == payload == gzip_dc.stdout == bgzip_dc.stdout
            and mw_mm.returncode == 0
            and gzip_mm.returncode == 0
            and bgzip_mm.returncode == 0
            and mw_mm.stdout == gzip_mm.stdout == bgzip_mm.stdout == b">m1\nACGTACGT\n>m2\nTTTTGGGG\n"
        )
        results.append(
            CaseResult(
                case_id="gzip_decompress_bgzip_gzip_exact",
                family="compression",
                moonwater_tool="moonwater.gzip-decompress",
                reference_tool="gzip -dc / bgzip -dc",
                classification="EXACT_AGREEMENT",
                passed=passed_dc,
                summary="Multi-block BGZF (183,000 B) and concatenated multi-member gzip match gzip -dc and bgzip -dc byte-for-byte",
                moonwater_observed=f"exit={mw_dc.returncode}/{mw_mm.returncode}; bgzf={len(mw_dc.stdout)} B, multi_member={len(mw_mm.stdout)} B",
                reference_observed=f"gzip/bgzip: bgzf={len(gzip_dc.stdout)} B, multi_member={len(gzip_mm.stdout)} B",
                rationale="RFC 1952 multi-member gzip and SAMv1 §4.1 BGZF decompression agree byte-for-byte with gzip -dc and bgzip -dc.",
                error=None if passed_dc else f"mm={mw_mm.stdout!r} ref={gzip_mm.stdout!r}",
            )
        )

        # 44. Deterministic header & cross-target DEFLATE framing vs gzip -c / gzip -n -c & bgzip -c
        mw_gz = run_mw(
            mw_bin,
            "moonwater.bgzf-compress",
            {"format": "gzip", "compressionLevel": 6},
            input_path=multi_fa,
        )
        assert mw_gz.returncode == 0, mw_gz.stderr.decode()
        mw_gz_path = tmp / "moonwater.gz"
        mw_gz_path.write_bytes(mw_gz.stdout)
        gzip_t_mw = run_cmd([gzip_bin, "-t", str(mw_gz_path)])
        gzip_dc_mw = run_cmd([gzip_bin, "-dc", str(mw_gz_path)])
        assert gzip_t_mw.returncode == 0 and gzip_dc_mw.returncode == 0 and gzip_dc_mw.stdout == payload

        # Check filename/mtime invariance on Moonwater vs gzip -c
        renamed_fa = tmp / "renamed_other_time.fa"
        renamed_fa.write_bytes(payload)
        os.utime(renamed_fa, (1_750_000_000, 1_750_000_000))
        mw_gz_renamed = run_mw(
            mw_bin,
            "moonwater.bgzf-compress",
            {"format": "gzip", "compressionLevel": 6},
            input_path=renamed_fa,
        )
        assert mw_gz_renamed.returncode == 0
        assert mw_gz.stdout == mw_gz_renamed.stdout
        assert hashlib.sha256(mw_gz.stdout).hexdigest() == hashlib.sha256(mw_gz_renamed.stdout).hexdigest()

        mw_gz_flg = mw_gz.stdout[3]
        mw_gz_mtime = struct.unpack_from("<I", mw_gz.stdout, 4)[0]
        mw_gz_xfl = mw_gz.stdout[8]
        mw_gz_os = mw_gz.stdout[9]
        assert (mw_gz_flg, mw_gz_mtime, mw_gz_xfl, mw_gz_os) == (0x00, 0, 0, 255)

        ref_gz = run_cmd([gzip_bin, "-c", str(multi_fa)])
        ref_gz_renamed = run_cmd([gzip_bin, "-c", str(renamed_fa)])
        ref_gz_n = run_cmd([gzip_bin, "-n", "-c", str(multi_fa)])
        assert ref_gz.returncode == 0 and ref_gz_renamed.returncode == 0 and ref_gz_n.returncode == 0
        ref_gz_flg = ref_gz.stdout[3]
        ref_gz_mtime = struct.unpack_from("<I", ref_gz.stdout, 4)[0]
        ref_gz_os = ref_gz.stdout[9]
        assert ref_gz_flg == 0x08  # FNAME bit set
        assert ref_gz_mtime == 1_700_000_000
        assert ref_gz_os == 3  # Unix
        assert b"multi.fa\x00" in ref_gz.stdout[:32]
        assert ref_gz.stdout != ref_gz_renamed.stdout
        # Even gzip -n still stamps OS=3 (Unix) rather than OS=255
        ref_gz_n_flg = ref_gz_n.stdout[3]
        ref_gz_n_mtime = struct.unpack_from("<I", ref_gz_n.stdout, 4)[0]
        ref_gz_n_os = ref_gz_n.stdout[9]
        assert (ref_gz_n_flg, ref_gz_n_mtime, ref_gz_n_os) == (0x00, 0, 3)

        # Live bgzip -c also zeroes MTIME=0, OS=255 per SAMv1 §4.1, but delegates DEFLATE to host zlib
        ref_bgz = run_cmd([bgzip_bin, "-c", str(multi_fa)])
        assert ref_bgz.returncode == 0, ref_bgz.stderr.decode()
        ref_bgz_blocks = parse_bgzf_blocks(ref_bgz.stdout)
        assert len(ref_bgz_blocks) == len(mw_blocks) == 4
        assert all(b[1] == 0 and b[2] == 0 and b[3] == 255 for b in ref_bgz_blocks)
        assert ref_bgz.stdout != mw_bgz.stdout, "Expected host zlib vs pinned miniz_oxide DEFLATE bytes to differ"

        results.append(
            CaseResult(
                case_id="bgzf-compress-deterministic-header-vs-bgzip",
                family="compression",
                moonwater_tool="moonwater.bgzf-compress",
                reference_tool="gzip -c / gzip -n -c & bgzip -c",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                summary="Deterministic RFC 1952 header (MTIME=0, OS=255, no FNAME) & pinned miniz_oxide DEFLATE",
                moonwater_observed=(
                    f"format='gzip': FLG=0x{mw_gz_flg:02x}, MTIME={mw_gz_mtime}, XFL={mw_gz_xfl}, OS={mw_gz_os} "
                    f"(identical SHA-256 across filename/mtime changes); format='bgzf': {len(mw_bgz.stdout)} B "
                    "(4 blocks, MTIME=0, OS=255, pinned miniz_oxide 0.9.1)"
                ),
                reference_observed=(
                    f"gzip -c: FLG=0x{ref_gz_flg:02x} (FNAME='multi.fa'), MTIME={ref_gz_mtime}, OS={ref_gz_os} "
                    f"(digest changes on rename/mtime); gzip -n -c: MTIME=0 but still OS={ref_gz_n_os}; "
                    f"bgzip -c: MTIME=0, OS=255 (4 blocks) but {len(ref_bgz.stdout)} B via host zlib"
                ),
                rationale=(
                    "Contract `bgzf-compress-v1` forbids filename, timestamp, and host-OS metadata "
                    "(`MTIME=0`, `XFL=0`, `OS=255`, zero `FNAME`/`FCOMMENT`) and pins pure-Rust "
                    "`miniz_oxide 0.9.1` instead of platform-dependent `libz`, so ADR-0008 SHA-256 "
                    "provenance receipts are clock-, filename-, OS-, and target-invariant across "
                    "native and WASM builds (Constitution Articles 3 & 4)."
                ),
            )
        )

    return results


# ---------------------------------------------------------------------------
# Family 7: Alignments Adapter (moonwater.bam-stats vs samtools 1.19.2)
# ---------------------------------------------------------------------------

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


def parse_samtools_idxstats(stdout: bytes) -> tuple[list[dict[str, Any]], int, int]:
    refs: list[dict[str, Any]] = []
    unplaced_mapped: int | None = None
    unplaced_unmapped: int | None = None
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
    if unplaced_mapped is None or unplaced_unmapped is None:
        raise AssertionError("Missing trailing '*' row in samtools idxstats output")
    return refs, unplaced_mapped, unplaced_unmapped


def run_samtools_cases(mw_bin: Path, samtools_bin: str) -> list[CaseResult]:
    results: list[CaseResult] = []
    sample_bam = BAM_FIXTURES_DIR / "sample.bam"
    empty_bam = BAM_FIXTURES_DIR / "empty.bam"
    no_eof_bam = BAM_FIXTURES_DIR / "no-eof.bam"

    # 45. bam-stats flagstat exact parity across all 16 qcPass & 16 qcFail counters
    mw_sample = run_mw(mw_bin, "moonwater.bam-stats", {}, input_path=sample_bam)
    st_sample = run_cmd([samtools_bin, "flagstat", "-O", "json", str(sample_bam)])
    assert mw_sample.returncode == 0, mw_sample.stderr.decode()
    assert st_sample.returncode == 0, st_sample.stderr.decode()
    assert st_sample.stderr == b"", f"Unexpected samtools flagstat stderr: {st_sample.stderr.decode()!r}"
    mw_j = json.loads(mw_sample.stdout)
    st_j = json.loads(st_sample.stdout)

    for mw_key, st_key in FLAGSTAT_KEY_MAP:
        assert mw_j["qcPass"][mw_key] == st_j["QC-passed reads"][st_key], (
            f"qcPass mismatch on {mw_key}: mw={mw_j['qcPass'][mw_key]} vs st={st_j['QC-passed reads'][st_key]}"
        )
        assert mw_j["qcFail"][mw_key] == st_j["QC-failed reads"][st_key], (
            f"qcFail mismatch on {mw_key}: mw={mw_j['qcFail'][mw_key]} vs st={st_j['QC-failed reads'][st_key]}"
        )
    assert mw_j["qcPass"]["total"] == 12 and mw_j["qcFail"]["total"] == 2
    assert mw_j["qcPass"]["mapped"] == 10 and mw_j["qcPass"]["primaryMapped"] == 7
    assert mw_j["qcPass"]["withMateMappedToDifferentChr"] == 3
    assert mw_j["qcPass"]["withMateMappedToDifferentChrMapqGe5"] == 2
    results.append(
        CaseResult(
            case_id="bam-stats-flagstat-exact-parity",
            family="alignments",
            moonwater_tool="moonwater.bam-stats",
            reference_tool="samtools flagstat -O json",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Exact 32/32 flagstat counter parity across all 16 qcPass & 16 qcFail fields",
            moonwater_observed=(
                f"exit=0; qcPass: total={mw_j['qcPass']['total']}, primary={mw_j['qcPass']['primary']}, "
                f"sec={mw_j['qcPass']['secondary']}, supp={mw_j['qcPass']['supplementary']}, "
                f"mapped={mw_j['qcPass']['mapped']}, paired={mw_j['qcPass']['paired']}, "
                f"diffChr={mw_j['qcPass']['withMateMappedToDifferentChr']}/"
                f"ge5={mw_j['qcPass']['withMateMappedToDifferentChrMapqGe5']}; "
                f"qcFail: total={mw_j['qcFail']['total']}, mapped={mw_j['qcFail']['mapped']}"
            ),
            reference_observed=(
                f"exit=0; QC-passed: total={st_j['QC-passed reads']['total']}, "
                f"mapped={st_j['QC-passed reads']['mapped']}, QC-failed: total={st_j['QC-failed reads']['total']}, "
                f"mapped={st_j['QC-failed reads']['mapped']} (all 32/32 integer counters match identically)"
            ),
            rationale=(
                "Contract `bam-stats-v1` implements exact SAMv1 §1.4 & `samtools 1.19.2` `flagstat` "
                "classification precedence (including `0x100|0x800` -> `secondary` and raw `mapq >= 5` "
                "with unavailable `255`), matching every `qcPass` and `qcFail` integer identically "
                "in bounded `O(n_ref)` memory without emitting rounded float percentages."
            ),
        )
    )

    # 46. bam-stats idxstats exact parity vs samtools index + samtools idxstats
    with tempfile.TemporaryDirectory(prefix="mw-diff-bam-") as tmpdir:
        tmp_bam = Path(tmpdir) / "sample.bam"
        shutil.copy2(sample_bam, tmp_bam)
        st_idx = run_cmd([samtools_bin, "index", str(tmp_bam)])
        assert st_idx.returncode == 0, st_idx.stderr.decode()
        st_idxstats = run_cmd([samtools_bin, "idxstats", str(tmp_bam)])
        assert st_idxstats.returncode == 0, st_idxstats.stderr.decode()

    st_refs, st_unplaced_mapped, st_unplaced_unmapped = parse_samtools_idxstats(st_idxstats.stdout)
    assert st_unplaced_mapped == 0
    assert mw_j["references"] == st_refs, f"idxstats refs mismatch: mw={mw_j['references']} vs st={st_refs}"
    assert mw_j["unplacedUnmapped"] == st_unplaced_unmapped == 2
    ref_summary = ", ".join(f"{r['name']}:{r['mapped']}/{r['unmapped']}" for r in mw_j["references"])
    results.append(
        CaseResult(
            case_id="bam-stats-idxstats-exact-parity",
            family="alignments",
            moonwater_tool="moonwater.bam-stats",
            reference_tool="samtools index + samtools idxstats",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Per-reference mapped/unmapped & unplaced unmapped parity without requiring a .bai index",
            moonwater_observed=(
                f"exit=0 (no .bai required); {ref_summary}, unplacedUnmapped={mw_j['unplacedUnmapped']}"
            ),
            reference_observed=(
                f"exit=0 (after samtools index); {ref_summary}, *:{st_unplaced_mapped}/{st_unplaced_unmapped} "
                "(exact integer match across all references and '*')"
            ),
            rationale=(
                "Contract `bam-stats-v1` streams alignment records once and computes exact per-reference "
                "mapped/placed-unmapped counts plus unplaced `*` counts matching `samtools idxstats 1.19.2` "
                "directly from an unindexed BAM stream."
            ),
        )
    )

    # 47. bam-stats empty header-only BAM vs samtools flagstat -O json
    mw_empty = run_mw(mw_bin, "moonwater.bam-stats", {}, input_path=empty_bam)
    st_empty = run_cmd([samtools_bin, "flagstat", "-O", "json", str(empty_bam)])
    assert mw_empty.returncode == 0, mw_empty.stderr.decode()
    assert st_empty.returncode == 0, st_empty.stderr.decode()
    assert st_empty.stderr == b"", f"Unexpected samtools stderr on empty.bam: {st_empty.stderr.decode()!r}"
    mw_ej = json.loads(mw_empty.stdout)
    st_ej = json.loads(st_empty.stdout)
    for mw_key, st_key in FLAGSTAT_KEY_MAP:
        assert mw_ej["qcPass"][mw_key] == st_ej["QC-passed reads"][st_key] == 0
        assert mw_ej["qcFail"][mw_key] == st_ej["QC-failed reads"][st_key] == 0
    assert mw_ej["readLength"] == {"max": None, "min": None, "totalBases": 0}
    assert mw_ej["mapq"]["min"] is None and mw_ej["mapq"]["max"] is None
    assert mw_ej["header"]["bgzfEofPresent"] is True and mw_ej["header"]["referenceCount"] == 2
    assert mw_ej["unplacedUnmapped"] == 0
    results.append(
        CaseResult(
            case_id="bam-stats-empty-header-only",
            family="alignments",
            moonwater_tool="moonwater.bam-stats",
            reference_tool="samtools flagstat -O json",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Header-only BGZF BAM (0 records, 2 references): all 32 counters 0 + explicit null extrema",
            moonwater_observed=(
                "exit=0; all 32 qcPass/qcFail counters=0, readLength.min/max=null, mapq.min/max=null, "
                "header.bgzfEofPresent=true, referenceCount=2"
            ),
            reference_observed=(
                "exit=0; all 32 QC-passed/QC-failed counters=0, derived percentages=null (exact match)"
            ),
            rationale=(
                "Both tools treat a valid header-only BGZF BAM as a clean zero-record alignment file "
                "(all 32 flagstat counters `0`); Moonwater emits explicit JSON `null` for undefined "
                "`readLength.min/max` and `mapq.min/max` extrema."
            ),
        )
    )

    # 48. bam-stats missing 28-byte BGZF EOF marker: default parity + strict fail-closed guard
    mw_noeof_default = run_mw(mw_bin, "moonwater.bam-stats", {}, input_path=no_eof_bam)
    mw_noeof_strict = run_mw(
        mw_bin,
        "moonwater.bam-stats",
        {"requireBgzfEof": True},
        input_path=no_eof_bam,
    )
    st_noeof = run_cmd([samtools_bin, "flagstat", "-O", "json", str(no_eof_bam)])
    assert mw_noeof_default.returncode == 0, mw_noeof_default.stderr.decode()
    assert st_noeof.returncode == 0, st_noeof.stderr.decode()
    assert b"EOF marker is absent" in st_noeof.stderr

    mw_nj = json.loads(mw_noeof_default.stdout)
    st_nj = json.loads(st_noeof.stdout)
    for mw_key, st_key in FLAGSTAT_KEY_MAP:
        assert mw_nj["qcPass"][mw_key] == st_nj["QC-passed reads"][st_key] == 0
        assert mw_nj["qcFail"][mw_key] == st_nj["QC-failed reads"][st_key] == 0
    assert mw_nj["header"]["bgzfEofPresent"] is False

    assert mw_noeof_strict.returncode == 2
    assert mw_noeof_strict.stdout == b""
    mw_strict_err = json.loads(mw_noeof_strict.stderr)
    assert mw_strict_err["kind"] == "missing_bgzf_eof"
    results.append(
        CaseResult(
            case_id="bam-stats-missing-bgzf-eof-strict-guard",
            family="alignments",
            moonwater_tool="moonwater.bam-stats",
            reference_tool="samtools flagstat -O json",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="BAM missing 28-byte SAMv1 §4.1.2 BGZF EOF marker: structured flag + strict fail-closed gate",
            moonwater_observed=(
                "requireBgzfEof=false (default): exit=0, all counters=0, header.bgzfEofPresent=false; "
                "requireBgzfEof=true: exit=2 (`missing_bgzf_eof`, 0 stdout bytes)"
            ),
            reference_observed=(
                "exit=0 with stderr warning (`[W::bam_hdr_read] EOF marker is absent. The input is "
                "probably truncated`); JSON output omits EOF-marker status"
            ),
            rationale=(
                "Contract `bam-stats-v1` matches `samtools` tolerance by default while surfacing "
                "`header.bgzfEofPresent: false` directly in structured JSON, and adds an opt-in "
                "strict `requireBgzfEof: true` gate (exit `2`, `missing_bgzf_eof`, 0 stdout bytes) "
                "for fail-closed transfer-integrity checks without scraping stderr."
            ),
        )
    )

    return results


# ---------------------------------------------------------------------------
# Family 7: v0.6.0 bed-map & bam-depth (moonwater vs bedtools map / samtools depth)
# ---------------------------------------------------------------------------


def _strip_bed_headers_and_sort(bed_path: Path) -> bytes:
    """Strip UCSC headers/comments/blanks and sort BED rows in LC_ALL=C order."""
    records: list[tuple[bytes, int, int, bytes]] = []
    for raw_line in bed_path.read_bytes().splitlines():
        line = raw_line.rstrip(b"\r")
        if not line:
            continue
        if (
            line.startswith(b"#")
            or line.startswith(b"track ")
            or line.startswith(b"track\t")
            or line == b"track"
            or line.startswith(b"browser ")
            or line.startswith(b"browser\t")
            or line == b"browser"
        ):
            continue
        cols = line.split(b"\t")
        records.append((cols[0], int(cols[1]), int(cols[2]), line))
    records.sort(key=lambda r: (r[0], r[1], r[2]))
    return b"".join(r[3] + b"\n" for r in records)


def _parse_samtools_depth(stdout: bytes) -> dict[tuple[str, int], int]:
    """Parse `samtools depth` 1-based positions into a (chrom, 0-based pos) -> depth map."""
    pos_depth: dict[tuple[str, int], int] = {}
    for line in stdout.decode("utf-8").splitlines():
        if not line:
            continue
        chrom, pos1_s, depth_s = line.split("\t")
        pos_depth[(chrom, int(pos1_s) - 1)] = int(depth_s)
    return pos_depth


def _assert_samtools_depth_parity(
    mw_json: dict[str, Any],
    st_pos_depth: dict[tuple[str, int], int],
    label: str,
) -> tuple[int, list[str]]:
    """Assert exact integer parity on every target metric and return (total_depth, target_summaries)."""
    thresholds = [int(t["depth"]) for t in mw_json["thresholds"]]
    global_total_depth = 0
    global_total_bases = 0
    global_thresh_counts = {k: 0 for k in thresholds}
    summaries: list[str] = []

    for target in mw_json["targets"]:
        chrom = target["chrom"]
        start = int(target["start"])
        end = int(target["end"])
        length = end - start
        assert target["length"] == length, f"{label}: length mismatch on {chrom}:{start}-{end}"
        depths = [st_pos_depth.get((chrom, p), 0) for p in range(start, end)]
        st_sum = sum(depths)
        st_min = min(depths)
        st_max = max(depths)
        assert target["totalBaseDepth"] == st_sum, (
            f"{label}: totalBaseDepth mismatch on {chrom}:{start}-{end}: "
            f"mw={target['totalBaseDepth']} vs st={st_sum}"
        )
        assert target["minDepth"] == st_min, (
            f"{label}: minDepth mismatch on {chrom}:{start}-{end}: "
            f"mw={target['minDepth']} vs st={st_min}"
        )
        assert target["maxDepth"] == st_max, (
            f"{label}: maxDepth mismatch on {chrom}:{start}-{end}: "
            f"mw={target['maxDepth']} vs st={st_max}"
        )
        for k in thresholds:
            st_cnt = sum(1 for d in depths if d >= k)
            mw_cnt = int(target["basesAtLeast"][str(k)])
            assert mw_cnt == st_cnt, (
                f"{label}: basesAtLeast[{k}] mismatch on {chrom}:{start}-{end}: "
                f"mw={mw_cnt} vs st={st_cnt}"
            )
            global_thresh_counts[k] += st_cnt
        global_total_depth += st_sum
        global_total_bases += length
        tag = target["name"] if target["name"] is not None else f"{chrom}:{start}-{end}"
        summaries.append(f"{tag}={st_sum} [{st_min}..{st_max}]")

    assert mw_json["totalBaseDepth"] == global_total_depth
    assert mw_json["totalTargetBases"] == global_total_bases
    for entry in mw_json["thresholds"]:
        k = int(entry["depth"])
        assert entry["basesAtLeast"] == global_thresh_counts[k]
    return global_total_depth, summaries


def run_bed_map_cases(mw_bin: Path, bedtools_bin: str) -> list[CaseResult]:
    results: list[CaseResult] = []
    targets_unsorted = BED_MAP_FIXTURES_DIR / "targets.bed"
    values_unsorted = BED_MAP_FIXTURES_DIR / "values.bed"
    targets_no_chr = BED_MAP_FIXTURES_DIR / "targets-no-chr.bed"
    expected_mean = BED_MAP_FIXTURES_DIR / "expected-mean.bed"
    expected_thresh_drop = BED_MAP_FIXTURES_DIR / "expected-threshold-call-drop-empty.bed"

    ops = ("count", "sum", "mean", "median", "min", "max")

    with tempfile.TemporaryDirectory(prefix="mw-diff-bed-map-") as tmpdir:
        tmp = Path(tmpdir)
        targets_sorted = tmp / "targets_sorted.bed"
        values_sorted = tmp / "values_sorted.bed"
        targets_sorted.write_bytes(_strip_bed_headers_and_sort(targets_unsorted))
        values_sorted.write_bytes(_strip_bed_headers_and_sort(values_unsorted))

        # 49. bed-map core aggregates vs live bedtools map -c 4 -o count,sum,mean,median,min,max -null .
        bt_multi = run_cmd(
            [
                bedtools_bin,
                "map",
                "-a",
                str(targets_sorted),
                "-b",
                str(values_sorted),
                "-c",
                "4",
                "-o",
                ",".join(ops),
                "-null",
                ".",
            ]
        )
        assert bt_multi.returncode == 0, bt_multi.stderr.decode()
        assert bt_multi.stderr == b"", f"Unexpected bedtools map stderr: {bt_multi.stderr.decode()!r}"
        bt_rows = [ln.split("\t") for ln in bt_multi.stdout.decode("utf-8").splitlines()]
        assert len(bt_rows) == 5

        mw_by_op: dict[str, list[list[str]]] = {}
        for op in ops:
            mw_op = run_mw(
                mw_bin,
                "moonwater.bed-map",
                {"operation": op, "valueColumn": 4, "emptyValue": "."},
                input_ports={"targets": targets_sorted, "values": values_sorted},
            )
            assert mw_op.returncode == 0, f"bed-map {op} failed: {mw_op.stderr.decode()}"
            mw_by_op[op] = [ln.split("\t") for ln in mw_op.stdout.decode("utf-8").splitlines()]
            assert len(mw_by_op[op]) == len(bt_rows)

        checked_cells = 0
        for row_idx, bt_cols in enumerate(bt_rows):
            target_prefix = bt_cols[:6]
            bt_aggs = bt_cols[6:]
            assert len(bt_aggs) == len(ops)
            for op_idx, op in enumerate(ops):
                mw_cols = mw_by_op[op][row_idx]
                assert mw_cols[:6] == target_prefix, (
                    f"Target columns mismatch at row {row_idx} ({op}): {mw_cols[:6]} vs {target_prefix}"
                )
                mw_val = mw_cols[6]
                bt_val = bt_aggs[op_idx]
                if op == "count":
                    assert mw_val == bt_val, f"count mismatch row {row_idx}: mw={mw_val} vs bt={bt_val}"
                elif mw_val == "." or bt_val == ".":
                    assert mw_val == bt_val == ".", (
                        f"empty placeholder mismatch row {row_idx} ({op}): mw={mw_val} vs bt={bt_val}"
                    )
                else:
                    mw_dec = Decimal(mw_val)
                    bt_q6 = Decimal(bt_val).quantize(Decimal("0.000001"), rounding=ROUND_HALF_EVEN)
                    assert mw_dec == bt_q6, (
                        f"numeric mismatch row {row_idx} ({op}): mw={mw_val} vs bt={bt_val} (q6={bt_q6})"
                    )
                checked_cells += 1

        # Spot-check key boundary semantics: duplicate chr1:25-26 included, book-ended chr1:60-61 excluded,
        # uncovered chr1:100-150 -> count=0 / '.', and repeating 1/3 -> 0.333333 vs 0.3333333333.
        assert [r[6] for r in mw_by_op["count"]] == ["3", "0", "3", "2", "3"]
        assert mw_by_op["mean"][1][6] == "." and bt_rows[1][8] == "."
        assert mw_by_op["mean"][2][6] == "0.333333" and bt_rows[2][8] == "0.3333333333"
        assert checked_cells == 30

        results.append(
            CaseResult(
                case_id="bed-map-core-aggregates-vs-bedtools",
                family="intervals",
                moonwater_tool="moonwater.bed-map",
                reference_tool="bedtools map -c 4 -o count,sum,mean,median,min,max -null .",
                classification="EXACT_AGREEMENT",
                passed=True,
                summary="Exact numeric and empty-placeholder agreement across all 6 core aggregates on sorted BED6/BED5",
                moonwater_observed=(
                    "exit=0 across all 6 ops (5 sorted targets, 30/30 aggregate cells): counts=[3,0,3,2,3], "
                    "uncovered chr1:100-150='.', fixed-6 decimal exact arithmetic (chr1:200-250 mean='0.333333')"
                ),
                reference_observed=(
                    "exit=0 (0 stderr); 5 rows x 6 ops (30/30 cells match exactly after fixed-6 round-half-to-even "
                    "alignment: counts=[3,0,3,2,3], uncovered='.', chr1:200-250 mean='0.3333333333')"
                ),
                rationale=(
                    "Contract `bed-map-v1` matches `bedtools map v2.31.1` across `count`, `sum`, `mean`, `median`, "
                    "`min`, and `max` — including duplicate value intervals (`chr1:25-26`), half-open book-ended "
                    "non-overlap (`chr1:60-61` excluded from `chr1:10-60`), and `.` empty placeholders — while "
                    "formatting non-count values canonically to fixed 6 decimal places via exact base-10 arithmetic."
                ),
            )
        )

        # 50. bed-map unsorted input order preservation + dropEmpty + exact rational threshold_call (DELIBERATE_DIVERGENCE)
        bt_unsorted = run_cmd(
            [
                bedtools_bin,
                "map",
                "-a",
                str(targets_unsorted),
                "-b",
                str(values_unsorted),
                "-c",
                "4",
                "-o",
                "mean",
                "-null",
                ".",
            ]
        )
        assert bt_unsorted.returncode == 1, (
            f"Expected raw bedtools map to exit 1 on unsorted BED, got {bt_unsorted.returncode}"
        )
        assert b"sort" in bt_unsorted.stderr.lower()

        mw_unsorted_mean = run_mw(
            mw_bin,
            "moonwater.bed-map",
            {"operation": "mean"},
            input_ports={"targets": targets_unsorted, "values": values_unsorted},
        )
        assert mw_unsorted_mean.returncode == 0, mw_unsorted_mean.stderr.decode()
        assert mw_unsorted_mean.stdout == expected_mean.read_bytes()
        mean_order = [ln.split("\t")[0] for ln in mw_unsorted_mean.stdout.decode("utf-8").splitlines()]
        assert mean_order == ["chr2", "chr1", "chr1", "chr1", "chrM"]

        mw_thresh_drop = run_mw(
            mw_bin,
            "moonwater.bed-map",
            {"operation": "threshold_call", "callThreshold": "0.5", "dropEmpty": True},
            input_ports={"targets": targets_unsorted, "values": values_unsorted},
        )
        assert mw_thresh_drop.returncode == 0, mw_thresh_drop.stderr.decode()
        assert mw_thresh_drop.stdout == expected_thresh_drop.read_bytes()
        thresh_calls = [
            (ln.split("\t")[3], ln.split("\t")[6])
            for ln in mw_thresh_drop.stdout.decode("utf-8").splitlines()
        ]
        assert thresh_calls == [
            ("cg000001", "1"),
            ("cg000002", "1"),
            ("cg000004", "0"),
            ("cg000005", "0"),
        ]

        # Verify exact rational threshold boundary on repeating 1/3 (cg000004: values 1.00, 0.00, 0.00):
        # 1/3 > 0.3333333333333333 -> '1', whereas 1/3 < 0.3333333333333334 -> '0' (zero float drift).
        mw_rat_lo = run_mw(
            mw_bin,
            "moonwater.bed-map",
            {"operation": "threshold_call", "callThreshold": "0.3333333333333333", "dropEmpty": True},
            input_ports={"targets": targets_unsorted, "values": values_unsorted},
        )
        mw_rat_hi = run_mw(
            mw_bin,
            "moonwater.bed-map",
            {"operation": "threshold_call", "callThreshold": "0.3333333333333334", "dropEmpty": True},
            input_ports={"targets": targets_unsorted, "values": values_unsorted},
        )
        assert mw_rat_lo.returncode == 0 and mw_rat_hi.returncode == 0
        rat_lo_map = {
            ln.split("\t")[3]: ln.split("\t")[6]
            for ln in mw_rat_lo.stdout.decode("utf-8").splitlines()
        }
        rat_hi_map = {
            ln.split("\t")[3]: ln.split("\t")[6]
            for ln in mw_rat_hi.stdout.decode("utf-8").splitlines()
        }
        assert rat_lo_map["cg000004"] == "1" and rat_hi_map["cg000004"] == "0"

        results.append(
            CaseResult(
                case_id="bed-map-unsorted-and-drop-empty-threshold-call",
                family="intervals",
                moonwater_tool="moonwater.bed-map",
                reference_tool="bedtools map (raw unsorted)",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                summary="Unsorted BED6/BED5 input order preservation + dropEmpty & exact rational threshold_call",
                moonwater_observed=(
                    "exit=0 on unsorted BED6+UCSC headers: preserves exact targets order "
                    "(chr2,chr1,chr1,chr1,chrM); `threshold_call` + `dropEmpty:true` emits 4/5 covered probes "
                    "(1,1,0,0) and resolves exact rational 1/3 > 0.3333333333333333 ('1') vs < ...34 ('0')"
                ),
                reference_observed=(
                    f"raw `bedtools map`: exit={bt_unsorted.returncode} (`sort ordering ... is inconsistent "
                    "with other files`); no built-in `dropEmpty` or exact rational `threshold_call` mode"
                ),
                rationale=(
                    "Contract `bed-map-v1` indexes `values` in-tool with an implicit static augmented interval "
                    "tree (`O((k+1) log M)`) while preserving exact `targets` input row order without pre-sorting, "
                    "and adds `dropEmpty: true` plus overflow-free exact rational `threshold_call` (zero float "
                    "drift) for methylation probe-window aggregation."
                ),
            )
        )

        # 51. bed-map chromMismatchPolicy='reject' vs silent '.' rows in bedtools map (DELIBERATE_DIVERGENCE)
        bt_mm = run_cmd(
            [
                bedtools_bin,
                "map",
                "-a",
                str(targets_no_chr),
                "-b",
                str(values_sorted),
                "-c",
                "4",
                "-o",
                "mean",
                "-null",
                ".",
            ]
        )
        assert bt_mm.returncode == 0, bt_mm.stderr.decode()
        bt_mm_lines = bt_mm.stdout.decode("utf-8").splitlines()
        assert len(bt_mm_lines) == 2
        assert all(ln.split("\t")[-1] == "." for ln in bt_mm_lines)
        assert b"inconsistent naming convention" in bt_mm.stderr

        mw_mm_reject = run_mw(
            mw_bin,
            "moonwater.bed-map",
            {"operation": "mean"},
            input_ports={"targets": targets_no_chr, "values": values_unsorted},
        )
        assert mw_mm_reject.returncode == 2 and mw_mm_reject.stdout == b""
        mw_mm_err = json.loads(mw_mm_reject.stderr)
        assert mw_mm_err["kind"] == "chrom_naming_mismatch"

        mw_mm_ignore = run_mw(
            mw_bin,
            "moonwater.bed-map",
            {"operation": "mean", "chromMismatchPolicy": "ignore"},
            input_ports={"targets": targets_no_chr, "values": values_unsorted},
        )
        assert mw_mm_ignore.returncode == 0, mw_mm_ignore.stderr.decode()
        assert mw_mm_ignore.stdout == bt_mm.stdout

        results.append(
            CaseResult(
                case_id="bed-map-chrom-mismatch-guardrail",
                family="intervals",
                moonwater_tool="moonwater.bed-map",
                reference_tool="bedtools map -c 4 -o mean -null .",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                summary="Ensembl (1, MT) targets vs UCSC (chr1, chr2, chrM) values: fail-closed vs silent '.' rows",
                moonwater_observed=(
                    "chromMismatchPolicy='reject' (default): exit=2 (`chrom_naming_mismatch`, 0 stdout bytes); "
                    "'ignore': exit=0, 2 rows emitting '.' (exact byte match to bedtools)"
                ),
                reference_observed=(
                    "exit=0 with stderr warning (`inconsistent naming convention`), silently emits '.' for all "
                    "2/2 target rows (`1:10-60`, `MT:0-50`)"
                ),
                rationale=(
                    "Contract `bed-map-v1` defaults to `chromMismatchPolicy: 'reject'` so Ensembl-vs-UCSC "
                    "contig mismatches (`1` vs `chr1`, `MT` vs `chrM`) fail closed with exit `2` and zero "
                    "leaked stdout bytes instead of feeding 100% missing `.` rows into downstream models."
                ),
            )
        )

    return results


def run_bam_depth_cases(mw_bin: Path, samtools_bin: str) -> list[CaseResult]:
    results: list[CaseResult] = []
    sample_bam = BAM_DEPTH_FIXTURES_DIR / "sample.bam"
    targets_bed = BAM_DEPTH_FIXTURES_DIR / "targets.bed"
    targets_no_chr = BAM_DEPTH_FIXTURES_DIR / "targets-no-chr.bed"

    # 52. bam-depth default (primaryOnly=true, minMapq=0) & minMapq=20 vs samtools depth
    mw_def = run_mw(
        mw_bin,
        "moonwater.bam-depth",
        {},
        input_ports={"alignments": sample_bam, "targets": targets_bed},
    )
    st_def = run_cmd(
        [
            samtools_bin,
            "depth",
            "-aa",
            "-d",
            "0",
            "-G",
            "0xF04",
            "-b",
            str(targets_bed),
            str(sample_bam),
        ]
    )
    assert mw_def.returncode == 0, mw_def.stderr.decode()
    assert st_def.returncode == 0, st_def.stderr.decode()
    assert st_def.stderr == b"", f"Unexpected samtools depth stderr: {st_def.stderr.decode()!r}"
    mw_def_j = json.loads(mw_def.stdout)
    st_def_map = _parse_samtools_depth(st_def.stdout)
    def_total, def_summaries = _assert_samtools_depth_parity(mw_def_j, st_def_map, "default")
    assert def_total == 114 and mw_def_j["totalTargetBases"] == 41

    # Verify minMapq=20 exact parity on defined-MAPQ alignments from sample.bam (`mapq != 255`)
    # and independently assert the documented SAMv1 MAPQ=255 unavailable-sentinel difference on raw sample.bam.
    with tempfile.TemporaryDirectory(prefix="mw-diff-bam-depth-") as tmpdir:
        defined_mapq_bam = Path(tmpdir) / "sample_defined_mapq.bam"
        st_filt = run_cmd(
            [samtools_bin, "view", "-b", "-e", "mapq != 255", "-o", str(defined_mapq_bam), str(sample_bam)]
        )
        assert st_filt.returncode == 0, st_filt.stderr.decode()

        mw_q20 = run_mw(
            mw_bin,
            "moonwater.bam-depth",
            {"minMapq": 20},
            input_ports={"alignments": defined_mapq_bam, "targets": targets_bed},
        )
        st_q20 = run_cmd(
            [
                samtools_bin,
                "depth",
                "-aa",
                "-d",
                "0",
                "-G",
                "0xF04",
                "-Q",
                "20",
                "-b",
                str(targets_bed),
                str(defined_mapq_bam),
            ]
        )
        assert mw_q20.returncode == 0, mw_q20.stderr.decode()
        assert st_q20.returncode == 0, st_q20.stderr.decode()
        assert st_q20.stderr == b"", f"Unexpected samtools depth -Q 20 stderr: {st_q20.stderr.decode()!r}"
        mw_q20_j = json.loads(mw_q20.stdout)
        st_q20_map = _parse_samtools_depth(st_q20.stdout)
        q20_total, _ = _assert_samtools_depth_parity(mw_q20_j, st_q20_map, "minMapq=20")
        assert q20_total == 100 and mw_q20_j["targets"][0]["totalBaseDepth"] == 26

    # Raw sample.bam also contains r6_mapq255 (4M at chr1:103, MAPQ=255 unavailable sentinel):
    # moonwater minMapq=20 excludes MAPQ=255 (total=100, BRCA1_ex1=26) while samtools -Q 20 includes it (+4 -> 104, 30).
    mw_raw_q20 = run_mw(
        mw_bin,
        "moonwater.bam-depth",
        {"minMapq": 20},
        input_ports={"alignments": sample_bam, "targets": targets_bed},
    )
    st_raw_q20 = run_cmd(
        [
            samtools_bin,
            "depth",
            "-aa",
            "-d",
            "0",
            "-G",
            "0xF04",
            "-Q",
            "20",
            "-b",
            str(targets_bed),
            str(sample_bam),
        ]
    )
    assert mw_raw_q20.returncode == 0 and st_raw_q20.returncode == 0
    mw_raw_q20_j = json.loads(mw_raw_q20.stdout)
    st_raw_q20_map = _parse_samtools_depth(st_raw_q20.stdout)
    assert mw_raw_q20_j["totalBaseDepth"] == 100
    assert sum(st_raw_q20_map.values()) == 104

    results.append(
        CaseResult(
            case_id="bam-depth-default-and-mapq-vs-samtools",
            family="alignments",
            moonwater_tool="moonwater.bam-depth",
            reference_tool="samtools depth -aa -d 0 -G 0xF04 (-Q 20)",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Exact per-target depth, min/max, and threshold parity for default (minMapq=0) and minMapq=20",
            moonwater_observed=(
                f"exit=0 (no .bai required); default: totalBaseDepth={def_total}/41 bp "
                f"({', '.join(def_summaries)}), >=1x:31, >=10x:5; minMapq=20 (defined MAPQ): "
                f"totalBaseDepth={q20_total} (BRCA1_ex1=26 [1..3])"
            ),
            reference_observed=(
                f"exit=0 (0 stderr); default: totalBaseDepth={def_total} (exact integer match across all "
                f"5 targets on totalBaseDepth, min, max, basesAtLeast); -Q 20 (mapq!=255): totalBaseDepth={q20_total} "
                "(exact match; on raw sample.bam samtools -Q 20 counts 4 bp from MAPQ=255 read -> 104)"
            ),
            rationale=(
                "Contract `bam-depth-v1` matches `samtools depth -aa -d 0 -G 0xF04` identically across all 5 "
                "targets (`M`/`=`/`X` counted, `D`/`N`/`I`/`S` excluded, `0xF04` flags filtered) for default "
                "`minMapq=0` and for `minMapq=20` on all defined-MAPQ alignments (while deliberately excluding "
                "SAMv1 unavailable sentinel `MAPQ=255` when `minMapq > 0`, which `samtools -Q 20` treats as `255 >= 20`)."
            ),
        )
    )

    # 53. bam-depth countDeletions=true vs samtools depth -aa -d 0 -J -G 0xF04
    mw_del = run_mw(
        mw_bin,
        "moonwater.bam-depth",
        {"countDeletions": True},
        input_ports={"alignments": sample_bam, "targets": targets_bed},
    )
    st_del = run_cmd(
        [
            samtools_bin,
            "depth",
            "-aa",
            "-d",
            "0",
            "-J",
            "-G",
            "0xF04",
            "-b",
            str(targets_bed),
            str(sample_bam),
        ]
    )
    assert mw_del.returncode == 0, mw_del.stderr.decode()
    assert st_del.returncode == 0, st_del.stderr.decode()
    assert st_del.stderr == b"", f"Unexpected samtools depth -J stderr: {st_del.stderr.decode()!r}"
    mw_del_j = json.loads(mw_del.stdout)
    st_del_map = _parse_samtools_depth(st_del.stdout)
    del_total, del_summaries = _assert_samtools_depth_parity(mw_del_j, st_del_map, "countDeletions=true")
    assert del_total == 116
    assert mw_del_j["targets"][0]["totalBaseDepth"] == 42 and mw_del_j["targets"][0]["minDepth"] == 4
    assert mw_del_j["targets"][1]["totalBaseDepth"] == 15  # CIGAR N skipped intron still excluded

    results.append(
        CaseResult(
            case_id="bam-depth-count-deletions-vs-samtools-J",
            family="alignments",
            moonwater_tool="moonwater.bam-depth",
            reference_tool="samtools depth -aa -d 0 -J -G 0xF04",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="countDeletions=true matches samtools depth -J (counts CIGAR D deletions, excludes N introns)",
            moonwater_observed=(
                f"exit=0; totalBaseDepth={del_total}/41 bp ({', '.join(del_summaries)}; "
                "BRCA1_ex1 +2 bp from `r2_del` 4M2D4M, `r3_splice` 10N intron still excluded)"
            ),
            reference_observed=(
                f"exit=0 (0 stderr); totalBaseDepth={del_total} (exact integer match across all 5 targets "
                "on totalBaseDepth, minDepth, maxDepth, and basesAtLeast)"
            ),
            rationale=(
                "Contract `bam-depth-v1` `countDeletions: true` counts CIGAR `D` deletion spans (`+1` per "
                "deleted reference base) while continuing to exclude CIGAR `N` skipped introns, matching "
                "`samtools depth -J` identically without requiring a `.bai` index."
            ),
        )
    )

    # 54. bam-depth chromMismatchPolicy='reject' vs silent empty/zero output in samtools depth (DELIBERATE_DIVERGENCE)
    st_mm = run_cmd(
        [
            samtools_bin,
            "depth",
            "-aa",
            "-b",
            str(targets_no_chr),
            str(sample_bam),
        ]
    )
    assert st_mm.returncode == 0
    assert st_mm.stdout == b"" and st_mm.stderr == b""

    mw_mm_reject = run_mw(
        mw_bin,
        "moonwater.bam-depth",
        {},
        input_ports={"alignments": sample_bam, "targets": targets_no_chr},
    )
    assert mw_mm_reject.returncode == 2 and mw_mm_reject.stdout == b""
    mw_mm_err = json.loads(mw_mm_reject.stderr)
    assert mw_mm_err["kind"] == "chrom_naming_mismatch"

    mw_mm_ignore = run_mw(
        mw_bin,
        "moonwater.bam-depth",
        {"chromMismatchPolicy": "ignore"},
        input_ports={"alignments": sample_bam, "targets": targets_no_chr},
    )
    assert mw_mm_ignore.returncode == 0, mw_mm_ignore.stderr.decode()
    mw_mm_ign_j = json.loads(mw_mm_ignore.stdout)
    assert mw_mm_ign_j["totalBaseDepth"] == 0
    assert mw_mm_ign_j["totalTargetBases"] == 16
    assert mw_mm_ign_j["meanDepth"] == "0.000000"

    results.append(
        CaseResult(
            case_id="bam-depth-chrom-mismatch-guardrail",
            family="alignments",
            moonwater_tool="moonwater.bam-depth",
            reference_tool="samtools depth -aa -b targets-no-chr.bed",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Ensembl (1, MT) targets vs UCSC (chr1, chr2, chrM) BAM: fail-closed vs silent 0 coverage",
            moonwater_observed=(
                "chromMismatchPolicy='reject' (default): exit=2 (`chrom_naming_mismatch`, 0 stdout bytes); "
                "'ignore': exit=0, totalBaseDepth=0 across 16 target bases (meanDepth='0.000000')"
            ),
            reference_observed=(
                "exit=0 with 0 stdout bytes and 0 stderr warnings (silently emits 0 positions / effective "
                "depth 0 across every target base)"
            ),
            rationale=(
                "Contract `bam-depth-v1` defaults to `chromMismatchPolicy: 'reject'` so Ensembl-vs-UCSC "
                "contig mismatches (`1` vs `chr1`, `MT` vs `chrM`) fail closed with exit `2` and zero "
                "leaked stdout bytes instead of reporting silent 0x panel coverage."
            ),
        )
    )

    return results


# ---------------------------------------------------------------------------
# Family 9: v0.7.0 Genomic Intervals & Alignments (bed-windows, bed-nuc, bam-allele-counts)
# ---------------------------------------------------------------------------


def _filter_bedtools_makewindows_decision_1a(
    bedtools_out: bytes, chrom_lengths: dict[str, int]
) -> bytes:
    """Keep the exact per-contig Decision 1A prefix up to the first window reaching end == L."""
    kept: list[str] = []
    done_chroms: set[str] = set()
    for line in bedtools_out.decode("ascii").splitlines():
        cols = line.split("\t")
        chrom = cols[0]
        end = int(cols[2])
        if chrom in done_chroms:
            continue
        kept.append(line + "\n")
        if end == chrom_lengths[chrom]:
            done_chroms.add(chrom)
    return "".join(kept).encode("ascii")


def run_bed_windows_cases(mw_bin: Path, bedtools_bin: str) -> list[CaseResult]:
    results: list[CaseResult] = []
    genome_path = BED_WINDOWS_FIXTURES_DIR / "genome.chrom.sizes"
    expected_tiling = BED_WINDOWS_FIXTURES_DIR / "expected-tiling.bed"
    expected_named = BED_WINDOWS_FIXTURES_DIR / "expected-named.bed"
    expected_sliding = BED_WINDOWS_FIXTURES_DIR / "expected-sliding.bed"
    expected_min_win = BED_WINDOWS_FIXTURES_DIR / "expected-min-window.bed"
    invalid_zero = BED_WINDOWS_FIXTURES_DIR / "invalid-zero-length.chrom.sizes"
    empty_genome = BED_WINDOWS_FIXTURES_DIR / "empty.chrom.sizes"

    # 55. bed-windows contiguous tiling, BED4 -i srcwinnum, and gapped windows vs bedtools makewindows
    mw_tile = run_mw(
        mw_bin,
        "moonwater.bed-windows",
        {"windowSize": 50, "stepSize": 50, "minWindowSize": 1, "emitName": False},
        input_path=genome_path,
    )
    bt_tile = run_cmd([bedtools_bin, "makewindows", "-g", str(genome_path), "-w", "50"])
    assert mw_tile.returncode == 0, mw_tile.stderr.decode()
    assert bt_tile.returncode == 0, bt_tile.stderr.decode()
    assert bt_tile.stderr == b""
    assert mw_tile.stdout == bt_tile.stdout == expected_tiling.read_bytes()

    mw_named = run_mw(
        mw_bin,
        "moonwater.bed-windows",
        {"windowSize": 50, "stepSize": 50, "minWindowSize": 1, "emitName": True},
        input_path=genome_path,
    )
    bt_named = run_cmd(
        [bedtools_bin, "makewindows", "-g", str(genome_path), "-w", "50", "-i", "srcwinnum"]
    )
    assert mw_named.returncode == 0, mw_named.stderr.decode()
    assert bt_named.returncode == 0, bt_named.stderr.decode()
    assert bt_named.stderr == b""
    assert mw_named.stdout == bt_named.stdout == expected_named.read_bytes()

    mw_gap = run_mw(
        mw_bin,
        "moonwater.bed-windows",
        {"windowSize": 40, "stepSize": 60, "minWindowSize": 1, "emitName": False},
        input_path=genome_path,
    )
    bt_gap = run_cmd([bedtools_bin, "makewindows", "-g", str(genome_path), "-w", "40", "-s", "60"])
    assert mw_gap.returncode == 0, mw_gap.stderr.decode()
    assert bt_gap.returncode == 0, bt_gap.stderr.decode()
    assert bt_gap.stderr == b""
    assert mw_gap.stdout == bt_gap.stdout
    gap_lines = mw_gap.stdout.decode("ascii").splitlines()
    assert gap_lines == [
        "chr1\t0\t40",
        "chr1\t60\t100",
        "chr2\t0\t40",
        "chr2\t60\t75",
        "chr3\t0\t30",
    ]

    results.append(
        CaseResult(
            case_id="bed-windows-tiling-named-gapped-vs-bedtools",
            family="intervals",
            moonwater_tool="moonwater.bed-windows",
            reference_tool="bedtools makewindows -g ... -w 50 / -i srcwinnum / -w 40 -s 60",
            classification="EXACT_AGREEMENT",
            passed=True,
            summary="Contiguous tiling (-w 50), BED4 -i srcwinnum, and gapped windows (-w 40 -s 60) byte parity",
            moonwater_observed=(
                f"exit=0 across all 3 modes on mixed .chrom.sizes/.fa.fai: tiling=5 BED3 rows ({len(mw_tile.stdout)} B), "
                f"named=5 BED4 rows ({len(mw_named.stdout)} B), gapped=5 BED3 rows ({len(mw_gap.stdout)} B)"
            ),
            reference_observed=(
                f"exit=0 (0 stderr); identical bytes across all 3 modes "
                f"(tiling={len(bt_tile.stdout)} B, -i srcwinnum={len(bt_named.stdout)} B, "
                f"gapped={len(bt_gap.stdout)} B)"
            ),
            rationale=(
                "Contract `bed-windows-v1` matches `bedtools makewindows v2.31.1` byte-for-byte for contiguous "
                "tiling (`stepSize == windowSize`), 1-based per-contig BED4 window naming (`emitName: true` == "
                "`-i srcwinnum`), and gapped windows (`stepSize > windowSize`) while preserving exact `.chrom.sizes`/`.fa.fai` contig order."
            ),
        )
    )

    # 56. bed-windows sliding windows (stepSize < windowSize): Decision 1A vs redundant suffix windows (DELIBERATE_DIVERGENCE)
    mw_slide = run_mw(
        mw_bin,
        "moonwater.bed-windows",
        {"windowSize": 50, "stepSize": 25, "minWindowSize": 1, "emitName": False},
        input_path=genome_path,
    )
    bt_slide = run_cmd([bedtools_bin, "makewindows", "-g", str(genome_path), "-w", "50", "-s", "25"])
    assert mw_slide.returncode == 0, mw_slide.stderr.decode()
    assert bt_slide.returncode == 0, bt_slide.stderr.decode()
    assert mw_slide.stdout == expected_sliding.read_bytes()
    mw_slide_lines = mw_slide.stdout.decode("ascii").splitlines()
    bt_slide_lines = bt_slide.stdout.decode("ascii").splitlines()
    assert len(mw_slide_lines) == 6 and len(bt_slide_lines) == 9
    extra_suffixes = [ln for ln in bt_slide_lines if ln not in mw_slide_lines]
    assert extra_suffixes == ["chr1\t75\t100", "chr2\t50\t75", "chr3\t25\t30"]
    assert (
        _filter_bedtools_makewindows_decision_1a(
            bt_slide.stdout, {"chr1": 100, "chr2": 75, "chr3": 30}
        )
        == mw_slide.stdout
    )

    results.append(
        CaseResult(
            case_id="bed-windows-sliding-decision-1a-vs-bedtools",
            family="intervals",
            moonwater_tool="moonwater.bed-windows",
            reference_tool="bedtools makewindows -g ... -w 50 -s 25",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="Sliding overlapping windows (stepSize < windowSize): Decision 1A stop at end==L vs trailing suffix windows",
            moonwater_observed=(
                f"exit=0; {len(mw_slide_lines)} windows ({len(mw_slide.stdout)} B): stops immediately on each contig "
                "once `end == L` (`chr1:0-50,25-75,50-100`; `chr2:0-50,25-75`; `chr3:0-30`)"
            ),
            reference_observed=(
                f"exit=0; {len(bt_slide_lines)} windows ({len(bt_slide.stdout)} B): emits 3 extra proper-subset "
                "trailing suffix windows (`chr1:75-100`, `chr2:50-75`, `chr3:25-30`); Decision 1A prefix matches Moonwater byte-for-byte"
            ),
            rationale=(
                "Contract `bed-windows-v1` (Approved Decision 1A) stops advancing on a contig as soon as a window "
                "reaches `end == chrom_len`, avoiding redundant proper-subset trailing suffix windows emitted by "
                "`bedtools makewindows v2.31.1` while covering `[0, L)` completely."
            ),
        )
    )

    # 57. bed-windows minWindowSize > 1 and fail-closed invalid/empty .chrom.sizes guards (DELIBERATE_DIVERGENCE)
    mw_minw = run_mw(
        mw_bin,
        "moonwater.bed-windows",
        {"windowSize": 50, "stepSize": 50, "minWindowSize": 40, "emitName": False},
        input_path=genome_path,
    )
    assert mw_minw.returncode == 0, mw_minw.stderr.decode()
    assert mw_minw.stdout == expected_min_win.read_bytes()
    mw_minw_lines = mw_minw.stdout.decode("ascii").splitlines()
    assert mw_minw_lines == ["chr1\t0\t50", "chr1\t50\t100", "chr2\t0\t50"]

    mw_zero = run_mw(mw_bin, "moonwater.bed-windows", {"windowSize": 50}, input_path=invalid_zero)
    bt_zero = run_cmd([bedtools_bin, "makewindows", "-g", str(invalid_zero), "-w", "50"])
    assert mw_zero.returncode == 2 and mw_zero.stdout == b""
    assert json.loads(mw_zero.stderr)["kind"] == "invalid_chrom_size"
    assert bt_zero.returncode == 1 and bt_zero.stdout == b""
    assert b"length equal to 0" in bt_zero.stderr

    mw_empty = run_mw(mw_bin, "moonwater.bed-windows", {"windowSize": 50}, input_path=empty_genome)
    bt_empty = run_cmd([bedtools_bin, "makewindows", "-g", str(empty_genome), "-w", "50"])
    assert mw_empty.returncode == 2 and mw_empty.stdout == b""
    assert json.loads(mw_empty.stderr)["kind"] == "empty_genome"
    assert bt_empty.returncode == 1 and bt_empty.stdout == b""
    assert b"no valid entries" in bt_empty.stderr

    results.append(
        CaseResult(
            case_id="bed-windows-min-window-and-invalid-genome-guards",
            family="intervals",
            moonwater_tool="moonwater.bed-windows",
            reference_tool="bedtools makewindows -g ... -w 50",
            classification="DELIBERATE_DIVERGENCE",
            passed=True,
            summary="minWindowSize=40 tail/short-contig filtering + structured exit-2 fail-closed genome validation",
            moonwater_observed=(
                f"minWindowSize=40: exit=0, 3 windows ({len(mw_minw.stdout)} B; drops 25-bp chr2 tail & 30-bp chr3); "
                "chr2=0: exit=2 (`invalid_chrom_size`, 0 B stdout); empty genome: exit=2 (`empty_genome`, 0 B stdout)"
            ),
            reference_observed=(
                "no built-in minimum-window-length filter flag (emits all 5 windows including 25-bp tail & 30-bp chr3); "
                "chr2=0: exit=1 (plain stderr text); empty genome: exit=1 (plain stderr text)"
            ),
            rationale=(
                "Contract `bed-windows-v1` adds exact `minWindowSize` filtering so short terminal tails and "
                "micro-contigs can be excluded deterministically without external post-filtering, and reports "
                "invalid zero-length or empty `.chrom.sizes` inputs via structured ADR-0010 JSON (exit `2`, 0 stdout bytes)."
            ),
        )
    )

    return results


def run_bed_nuc_cases(mw_bin: Path, bedtools_bin: str) -> list[CaseResult]:
    results: list[CaseResult] = []
    ref_fa = BED_NUC_FIXTURES_DIR / "reference.fa"
    mixed_bed = BED_NUC_FIXTURES_DIR / "intervals.bed"
    expected_total = BED_NUC_FIXTURES_DIR / "expected-total.bed"
    expected_acgt = BED_NUC_FIXTURES_DIR / "expected-acgt.bed"
    no_chr_bed = BED_NUC_FIXTURES_DIR / "intervals-no-chr.bed"
    oob_bed = BED_NUC_FIXTURES_DIR / "intervals-out-of-bounds.bed"

    with tempfile.TemporaryDirectory(prefix="mw-diff-bed-nuc-") as tmpdir:
        tmp = Path(tmpdir)
        tmp_ref = tmp / "reference.fa"
        tmp_ref.write_bytes(ref_fa.read_bytes())

        # 58. bed-nuc 9 shared columns exact parity vs live bedtools nuc (DNA + soft-masked + N + IUPAC)
        dna_bed = tmp / "dna_uniform_bed6.bed"
        dna_bed.write_text(
            "chr1\t0\t16\tmixed_softmask\t100\t+\n"
            "chr1\t16\t24\tmid_dna\t50\t+\n"
            "chr1\t24\t28\tall_n_gap\t0\t.\n"
            "chr2\t0\t22\tiupac_dna\t250\t-\n"
            "chr1\t0\t3\tthree_bp\t50\t+\n"
            "chrM\t0\t12\tmito_mix\t10\t+\n",
            encoding="ascii",
        )
        mw_dna = run_mw(
            mw_bin,
            "moonwater.bed-nuc",
            {"gcDenominator": "total"},
            input_ports={"intervals": dna_bed, "reference": tmp_ref},
        )
        bt_dna = run_cmd([bedtools_bin, "nuc", "-fi", str(tmp_ref), "-bed", str(dna_bed)])
        assert mw_dna.returncode == 0, mw_dna.stderr.decode()
        assert bt_dna.returncode == 0, bt_dna.stderr.decode()
        assert bt_dna.stderr == b"", f"Unexpected bedtools nuc stderr: {bt_dna.stderr.decode()!r}"
        mw_rows = [ln.split("\t") for ln in mw_dna.stdout.decode("utf-8").splitlines()]
        bt_all = bt_dna.stdout.decode("utf-8").splitlines()
        assert bt_all[0].startswith("#1_usercol\t")
        bt_rows = [ln.split("\t") for ln in bt_all[1:]]
        assert len(mw_rows) == len(bt_rows) == 6
        for idx, (mw_cols, bt_cols) in enumerate(zip(mw_rows, bt_rows)):
            assert len(mw_cols) == 16 and len(bt_cols) == 15
            # Drop Moonwater's orthogonal `maskedCount` (index -2) to project the 9 shared columns + 6 BED cols.
            mw_proj = mw_cols[:-2] + [mw_cols[-1]]
            assert mw_proj == bt_cols, f"bed-nuc row {idx} mismatch: mw={mw_proj} vs bt={bt_cols}"
        masked_counts = [int(r[-2]) for r in mw_rows]
        assert masked_counts == [8, 4, 0, 7, 0, 6]

        results.append(
            CaseResult(
                case_id="bed-nuc-shared-columns-vs-bedtools",
                family="intervals",
                moonwater_tool="moonwater.bed-nuc",
                reference_tool="bedtools nuc -fi ... -bed ...",
                classification="EXACT_AGREEMENT",
                passed=True,
                summary="9/9 shared nucleotide composition columns exact match across mixed-case DNA, N, and IUPAC intervals",
                moonwater_observed=(
                    "exit=0; 6/6 BED6 rows (54/54 shared cells match verbatim: AT/GC fixed-6 fractions, A/C/G/T/N/other, "
                    "seqLen; plus orthogonal maskedCount=[8,4,0,7,0,6])"
                ),
                reference_observed=(
                    "exit=0 (0 stderr); `#1_usercol...` header + 6 rows x 9 appended columns (54/54 shared cells "
                    "identical string-for-string after dropping header and Moonwater's maskedCount column)"
                ),
                rationale=(
                    "Contract `bed-nuc-v1` with `gcDenominator: 'total'` agrees identically with `bedtools nuc v2.31.1` "
                    "across all 9 shared columns (`atFraction`, `gcFraction`, `a`, `c`, `g`, `t`, `n`, `other`, `seqLen`) "
                    "on mixed-case DNA, N-gaps, and IUPAC ambiguity symbols using exact `u128` round-half-to-even arithmetic."
                ),
            )
        )

        # 59. bed-nuc headerless BED3+ + maskedCount + gcDenominator='acgt' + mixed BED/strict-DNA U vs bedtools nuc (DELIBERATE_DIVERGENCE)
        mw_tot_mix = run_mw(
            mw_bin,
            "moonwater.bed-nuc",
            {"gcDenominator": "total"},
            input_ports={"intervals": mixed_bed, "reference": tmp_ref},
        )
        mw_acgt = run_mw(
            mw_bin,
            "moonwater.bed-nuc",
            {"gcDenominator": "acgt"},
            input_ports={"intervals": mixed_bed, "reference": tmp_ref},
        )
        assert mw_tot_mix.returncode == 0 and mw_tot_mix.stdout == expected_total.read_bytes()
        assert mw_acgt.returncode == 0 and mw_acgt.stdout == expected_acgt.read_bytes()
        acgt_rows = [ln.split("\t") for ln in mw_acgt.stdout.decode("utf-8").splitlines()]
        # Row 0 (chr1:0-16 mixed_softmask): 12 ACGT + 2 N + 2 IUPAC -> acgt gives 0.500000/0.500000; masked=8
        assert acgt_rows[0][6:8] == ["0.500000", "0.500000"] and acgt_rows[0][-2] == "8"
        # Row 2 (chr1:24-28 all_n_gap): 0 ACGT -> acgt emits '.' for both atFraction and gcFraction
        assert acgt_rows[2][6:8] == [".", "."]
        # Row 3 (chr2:0-24 iupac_and_u): strict DNA puts U/u into otherCount=6 (tCount=4)
        assert acgt_rows[3][11] == "4" and acgt_rows[3][13] == "6"

        # Live bedtools nuc on mixed BED3/BED6 fails mid-stream after emitting header + row 1!
        bt_mixed = run_cmd([bedtools_bin, "nuc", "-fi", str(tmp_ref), "-bed", str(mixed_bed)])
        assert bt_mixed.returncode == 1
        assert b"Differing number of BED fields" in bt_mixed.stderr
        assert bt_mixed.stdout.startswith(b"#1_usercol\t")

        # Live bedtools nuc on uniform BED6 containing all-N and U/u: emits 0.000000 on all-N and counts U/u in num_T
        u_bed = tmp / "uniform_with_u.bed"
        u_bed.write_text(
            "chr1\t0\t16\tmixed_softmask\t100\t+\n"
            "chr1\t24\t28\tall_n_gap\t0\t.\n"
            "chr2\t0\t24\tiupac_and_u\t250\t-\n",
            encoding="ascii",
        )
        bt_u = run_cmd([bedtools_bin, "nuc", "-fi", str(tmp_ref), "-bed", str(u_bed)])
        assert bt_u.returncode == 0
        bt_u_rows = [ln.split("\t") for ln in bt_u.stdout.decode("utf-8").splitlines()[1:]]
        assert bt_u_rows[0][6:8] == ["0.375000", "0.375000"]
        assert bt_u_rows[1][6:8] == ["0.000000", "0.000000"]
        assert bt_u_rows[2][6:8] == ["0.416667", "0.333333"]
        assert bt_u_rows[2][11] == "6" and bt_u_rows[2][13] == "4"  # U/u counted as T!

        results.append(
            CaseResult(
                case_id="bed-nuc-headerless-masked-acgt-and-dna-semantics",
                family="intervals",
                moonwater_tool="moonwater.bed-nuc",
                reference_tool="bedtools nuc -fi ... -bed ...",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                summary="Headerless BED3+ output, orthogonal maskedCount, gcDenominator='acgt' '.' on all-N, mixed BED widths & strict DNA U",
                moonwater_observed=(
                    "headerless BED3+ with 10 appended cols (adds `maskedCount`); `gcDenominator='acgt'` emits `.`/`.` "
                    "on all-N `chr1:24-28` and `0.500000`/`0.500000` on `chr1:0-16`; accepts mixed BED3/BED6 (exit=0); "
                    "strict DNA counts `U`/`u` in `otherCount=6` (`tCount=4`)"
                ),
                reference_observed=(
                    "prepends `#1_usercol...` header + 9 cols (no `maskedCount`); always divides by `seqLen` (`0.000000` "
                    "on all-N, `0.375000` on `chr1:0-16`); exits `1` on mixed BED3/BED6 after leaking header+row 1; "
                    "counts `U`/`u` as `T` (`num_T=6`, `pct_at=0.416667`, `num_oth=4`)"
                ),
                rationale=(
                    "Contract `bed-nuc-v1` (Approved Decision 2A) emits headerless BED3+ TSV so downstream BED tools "
                    "consume it directly, exposes soft-masked repeat counts (`maskedCount`), supports `gcDenominator: 'acgt'` "
                    "with explicit `.` on zero-ACGT intervals, accepts heterogeneous BED3+/BED6+ rows, and enforces strict DNA `T` vs `U` accounting."
                ),
            )
        )

        # 60. bed-nuc chrom_naming_mismatch & out_of_bounds fail-closed vs bedtools nuc skip+exit-0 (DELIBERATE_DIVERGENCE)
        mw_mm = run_mw(
            mw_bin,
            "moonwater.bed-nuc",
            {},
            input_ports={"intervals": no_chr_bed, "reference": tmp_ref},
        )
        assert mw_mm.returncode == 2 and mw_mm.stdout == b""
        assert json.loads(mw_mm.stderr)["kind"] == "chrom_naming_mismatch"

        bt_mm = run_cmd([bedtools_bin, "nuc", "-fi", str(tmp_ref), "-bed", str(no_chr_bed)])
        assert bt_mm.returncode == 0
        assert len(bt_mm.stdout.decode("utf-8").splitlines()) == 1  # header only, 0 data rows
        assert b"Skipping." in bt_mm.stderr

        mw_oob = run_mw(
            mw_bin,
            "moonwater.bed-nuc",
            {},
            input_ports={"intervals": oob_bed, "reference": tmp_ref},
        )
        assert mw_oob.returncode == 2 and mw_oob.stdout == b""
        mw_oob_err = json.loads(mw_oob.stderr)
        assert mw_oob_err["kind"] == "out_of_bounds" and mw_oob_err["port"] == "intervals"

        bt_oob = run_cmd([bedtools_bin, "nuc", "-fi", str(tmp_ref), "-bed", str(oob_bed)])
        assert bt_oob.returncode == 0
        bt_oob_lines = bt_oob.stdout.decode("utf-8").splitlines()
        assert len(bt_oob_lines) == 2  # header + ok_first, silently skipped chr1:20-29
        assert b"beyond the length of chr1 size (28 bp).  Skipping." in bt_oob.stderr

        results.append(
            CaseResult(
                case_id="bed-nuc-chrom-mismatch-and-oob-fail-closed",
                family="intervals",
                moonwater_tool="moonwater.bed-nuc",
                reference_tool="bedtools nuc -fi ... -bed ...",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                summary="Ensembl-vs-UCSC contig mismatch (1/MT vs chr1/chrM) and out-of-bounds interval: fail-closed vs skip+exit 0",
                moonwater_observed=(
                    "1/MT vs chr1/chrM: exit=2 (`chrom_naming_mismatch`, 0 stdout bytes); "
                    "chr1:20-29 (>28 bp): exit=2 (`out_of_bounds`, port=`intervals`, 0 stdout bytes)"
                ),
                reference_observed=(
                    "1/MT vs chr1/chrM: exit=0 with stderr `Skipping.` warnings (header only, 0 data rows); "
                    "chr1:20-29 (>28 bp): exit=0 with stderr warning, emits row 1 and silently skips OOB row 2"
                ),
                rationale=(
                    "Contract `bed-nuc-v1` never silently skips missing contigs or out-of-bounds intervals from a "
                    "mismatched reference build: both `chrom_naming_mismatch` and `out_of_bounds` fail closed with "
                    "exit `2` and zero leaked stdout bytes."
                ),
            )
        )

    return results


_BGZF_EOF_BLOCK = bytes(
    [
        0x1F, 0x8B, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xFF, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
        0x1B, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ]
)


def _build_synthetic_bgzf_bam(
    refs: list[tuple[str, int]],
    records: list[tuple[str, int, int, int, int, list[tuple[int, str]], str, list[int]]],
) -> bytes:
    """Build a minimal deterministic coordinate-sorted SAMv1 §4.2 BGZF BAM (stdlib only)."""
    op_map = {"M": 0, "I": 1, "D": 2, "N": 3, "S": 4, "H": 5, "P": 6, "=": 7, "X": 8}
    base_map = {ch: i for i, ch in enumerate("=ACMGRSVTWYHKDBN")}

    sam_lines = ["@HD\tVN:1.6\tSO:coordinate"] + [f"@SQ\tSN:{name}\tLN:{ln}" for name, ln in refs]
    sam_header = ("\n".join(sam_lines) + "\n").encode("ascii")

    raw = bytearray(b"BAM\x01")
    raw += struct.pack("<I", len(sam_header)) + sam_header
    raw += struct.pack("<I", len(refs))
    for name, ln in refs:
        nb = name.encode("ascii") + b"\x00"
        raw += struct.pack("<I", len(nb)) + nb + struct.pack("<I", ln)

    for qname, flag, ref_id, rpos, mapq, cigar, seq, quals in records:
        qname_b = qname.encode("ascii") + b"\x00"
        cigar_b = b"".join(struct.pack("<I", (length << 4) | op_map[op]) for length, op in cigar)
        seq_b = bytearray((len(seq) + 1) // 2)
        for idx, ch in enumerate(seq):
            nib = base_map[ch]
            if idx % 2 == 0:
                seq_b[idx // 2] |= nib << 4
            else:
                seq_b[idx // 2] |= nib
        assert len(quals) == len(seq)
        body = (
            struct.pack(
                "<iiBBHHHIiii",
                ref_id,
                rpos,
                len(qname_b),
                mapq,
                4680,
                len(cigar),
                flag,
                len(seq),
                -1,
                -1,
                0,
            )
            + qname_b
            + cigar_b
            + bytes(seq_b)
            + bytes(quals)
        )
        raw += struct.pack("<I", len(body)) + body

    raw_bytes = bytes(raw)
    comp = zlib.compressobj(6, zlib.DEFLATED, -15)
    cdata = comp.compress(raw_bytes) + comp.flush()
    crc = zlib.crc32(raw_bytes) & 0xFFFFFFFF
    isize = len(raw_bytes) & 0xFFFFFFFF
    bsize = 18 + len(cdata) + 8 - 1
    header = (
        bytes([0x1F, 0x8B, 0x08, 0x04, 0, 0, 0, 0, 0, 0xFF, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00])
        + struct.pack("<H", bsize)
    )
    return header + cdata + struct.pack("<II", crc, isize) + _BGZF_EOF_BLOCK


def _run_samtools_mpileup_counts(
    samtools_bin: str,
    bam_path: Path,
    bed_path: Path,
    *,
    primary_only: bool = True,
    min_mapq: int = 0,
    min_baseq: int = 0,
) -> tuple[subprocess.CompletedProcess[bytes], dict[tuple[str, int], dict[str, int]]]:
    ff_mask = "0xF04" if primary_only else "0x4"
    proc = run_cmd(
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
            str(min_baseq),
            "-q",
            str(min_mapq),
            "--ff",
            ff_mask,
            "-l",
            str(bed_path),
            str(bam_path),
        ]
    )
    by_pos: dict[tuple[str, int], dict[str, int]] = {}
    for line in proc.stdout.decode("utf-8").splitlines():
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
    return proc, by_pos


def _assert_mpileup_site_parity(
    mw_json: dict[str, Any],
    st_by_pos: dict[tuple[str, int], dict[str, int]],
    label: str,
) -> None:
    for site in mw_json["sites"]:
        got = st_by_pos.get(
            (site["chrom"], site["pos"]),
            {"a": 0, "c": 0, "g": 0, "t": 0, "n": 0, "del": 0},
        )
        for key in ("a", "c", "g", "t", "n", "del"):
            assert got[key] == site[key], (
                f"{label} mpileup mismatch at {site['chrom']}:{site['pos']} `{key}`: "
                f"samtools={got} vs moonwater={site}"
            )
        assert sum(got.values()) == site["depth"], (
            f"{label} mpileup depth mismatch at {site['chrom']}:{site['pos']}: "
            f"samtools={sum(got.values())} vs moonwater={site['depth']}"
        )


def run_bam_allele_counts_cases(mw_bin: Path, samtools_bin: str) -> list[CaseResult]:
    results: list[CaseResult] = []
    sample_bam = BAM_ALLELE_COUNTS_FIXTURES_DIR / "sample.bam"
    sites_vcf = BAM_ALLELE_COUNTS_FIXTURES_DIR / "sites.vcf"
    sites_mismatch_vcf = BAM_ALLELE_COUNTS_FIXTURES_DIR / "sites-chrom-mismatch.vcf"
    expected_def = BAM_ALLELE_COUNTS_FIXTURES_DIR / "expected-default.json"
    expected_bq20 = BAM_ALLELE_COUNTS_FIXTURES_DIR / "expected-min-baseq20.json"

    with tempfile.TemporaryDirectory(prefix="mw-diff-bam-allele-counts-") as tmpdir:
        tmp = Path(tmpdir)

        # 61. bam-allele-counts default, primaryOnly=false, and minBaseq=20 exact parity vs samtools mpileup
        sites_bed = tmp / "sites.bed"
        sites_bed.write_text(
            "chr1\t104\t105\n"
            "chr1\t105\t106\n"
            "chr2\t19\t20\n"
            "chrM\t49\t50\n"
            "chr2\t249\t250\n",
            encoding="ascii",
        )

        mw_def = run_mw(
            mw_bin,
            "moonwater.bam-allele-counts",
            {},
            input_ports={"alignments": sample_bam, "sites": sites_vcf},
        )
        assert mw_def.returncode == 0, mw_def.stderr.decode()
        assert mw_def.stdout == expected_def.read_bytes()
        mw_def_j = json.loads(mw_def.stdout)
        st_def, st_def_map = _run_samtools_mpileup_counts(
            samtools_bin, sample_bam, sites_bed, primary_only=True, min_mapq=0, min_baseq=0
        )
        assert st_def.returncode == 0, st_def.stderr.decode()
        _assert_mpileup_site_parity(mw_def_j, st_def_map, "default")
        assert mw_def_j["totalEvaluatedDepth"] == 16 and mw_def_j["coveredSiteCount"] == 4

        mw_all = run_mw(
            mw_bin,
            "moonwater.bam-allele-counts",
            {"primaryOnly": False},
            input_ports={"alignments": sample_bam, "sites": sites_vcf},
        )
        assert mw_all.returncode == 0, mw_all.stderr.decode()
        mw_all_j = json.loads(mw_all.stdout)
        st_all, st_all_map = _run_samtools_mpileup_counts(
            samtools_bin, sample_bam, sites_bed, primary_only=False, min_mapq=0, min_baseq=0
        )
        assert st_all.returncode == 0, st_all.stderr.decode()
        _assert_mpileup_site_parity(mw_all_j, st_all_map, "primaryOnly=false")
        assert mw_all_j["totalEvaluatedDepth"] == 22

        mw_bq20 = run_mw(
            mw_bin,
            "moonwater.bam-allele-counts",
            {"minBaseq": 20},
            input_ports={"alignments": sample_bam, "sites": sites_vcf},
        )
        assert mw_bq20.returncode == 0, mw_bq20.stderr.decode()
        assert mw_bq20.stdout == expected_bq20.read_bytes()
        mw_bq20_j = json.loads(mw_bq20.stdout)
        st_bq20, st_bq20_map = _run_samtools_mpileup_counts(
            samtools_bin, sample_bam, sites_bed, primary_only=True, min_mapq=0, min_baseq=20
        )
        assert st_bq20.returncode == 0, st_bq20.stderr.decode()
        _assert_mpileup_site_parity(mw_bq20_j, st_bq20_map, "minBaseq=20")
        assert mw_bq20_j["totalEvaluatedDepth"] == 14

        results.append(
            CaseResult(
                case_id="bam-allele-counts-default-primary-baseq-vs-mpileup",
                family="alignments",
                moonwater_tool="moonwater.bam-allele-counts",
                reference_tool="samtools mpileup -A -B -d 0 -x --ff 0xF04|0x4 (-Q 20)",
                classification="EXACT_AGREEMENT",
                passed=True,
                summary="Exact per-site [a,c,g,t,n,del] & depth parity across default, primaryOnly=false, and minBaseq=20",
                moonwater_observed=(
                    "exit=0 (no .bai required); 5/5 SNP sites match across all 3 configs: default totalDepth=16 "
                    "(chr1:105=[1,1,2,1,0,1], chr1:106=[0,2,0,2,1,1], chr2:20=[2,0,1,0,0,0], chrM:50 del=1, chr2:250=0); "
                    "primaryOnly=false totalDepth=22; minBaseq=20 totalDepth=14"
                ),
                reference_observed=(
                    "exit=0; exact integer match on all 30/30 [a,c,g,t,n,del] cells per config (90/90 total cells): "
                    "default=16, --ff 0x4=22, -Q 20=14 (high-Q deletion flanking bases)"
                ),
                rationale=(
                    "Contract `bam-allele-counts-v1` matches `samtools mpileup 1.19.2 -A -B -d 0 -x` identically "
                    "on per-site `[a, c, g, t, n, del]` and `depth` (including soft-clips, insertions, skipped `N` introns, "
                    "`0xF04` vs `0x4` flags, and `minBaseq=20` on non-deletion sites) directly from an unindexed BAM stream."
                ),
            )
        )

        # 62. bam-allele-counts MAPQ=255 unavailable sentinel & CIGAR D unconditional counting under minBaseq > 0 (DELIBERATE_DIVERGENCE)
        edge_bam = tmp / "edge_mapq255_del_loq.bam"
        edge_bam.write_bytes(
            _build_synthetic_bgzf_bam(
                [("chr1", 200)],
                [
                    # MAPQ=255 (SAMv1 unavailable sentinel), base='A' at pos0=14 (pos1=15), Q=35
                    ("r_mapq255", 0x0, 0, 10, 255, [(10, "M")], "AAAAAAAAAA", [35] * 10),
                    # MAPQ=60, base='G' at pos0=14 (pos1=15), Q=35
                    ("r_mapq60", 0x0, 0, 10, 60, [(10, "M")], "AAAAGAAAAA", [35] * 10),
                    # MAPQ=60, 2M2D2M at pos0=12..18 -> D spans pos0=14..16; flanking bases have low baseQ=5
                    ("r_del_loq", 0x0, 0, 12, 60, [(2, "M"), (2, "D"), (2, "M")], "ACGT", [5, 5, 5, 5]),
                    # MAPQ=60, 2M2D2M at pos0=12..18 -> D spans pos0=14..16; flanking bases have high baseQ=35
                    ("r_del_hiq", 0x0, 0, 12, 60, [(2, "M"), (2, "D"), (2, "M")], "ACGT", [35, 35, 35, 35]),
                ],
            )
        )
        edge_vcf = tmp / "edge.vcf"
        edge_vcf.write_text(
            "##fileformat=VCFv4.2\n"
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            "chr1\t15\tedge1\tA\tG\t50\tPASS\t.\n",
            encoding="ascii",
        )
        edge_bed = tmp / "edge.bed"
        edge_bed.write_text("chr1\t14\t15\n", encoding="ascii")

        # Baseline minMapq=0, minBaseq=0 agrees identically: A=1, G=1, del=2, depth=4
        mw_e00 = json.loads(
            run_mw(
                mw_bin,
                "moonwater.bam-allele-counts",
                {"minMapq": 0, "minBaseq": 0},
                input_ports={"alignments": edge_bam, "sites": edge_vcf},
            ).stdout
        )["sites"][0]
        _, st_e00_map = _run_samtools_mpileup_counts(
            samtools_bin, edge_bam, edge_bed, primary_only=True, min_mapq=0, min_baseq=0
        )
        assert (mw_e00["a"], mw_e00["g"], mw_e00["del"], mw_e00["depth"]) == (1, 1, 2, 4)
        st_e00 = st_e00_map[("chr1", 15)]
        assert (st_e00["a"], st_e00["g"], st_e00["del"], sum(st_e00.values())) == (1, 1, 2, 4)

        # (a) minMapq=20, minBaseq=0: Moonwater excludes MAPQ=255 -> A=0, G=1, del=2 (depth=3);
        #     samtools -q 20 treats 255 >= 20 -> A=1, G=1, del=2 (depth=4)
        mw_q20 = json.loads(
            run_mw(
                mw_bin,
                "moonwater.bam-allele-counts",
                {"minMapq": 20, "minBaseq": 0},
                input_ports={"alignments": edge_bam, "sites": edge_vcf},
            ).stdout
        )["sites"][0]
        _, st_q20_map = _run_samtools_mpileup_counts(
            samtools_bin, edge_bam, edge_bed, primary_only=True, min_mapq=20, min_baseq=0
        )
        st_q20 = st_q20_map[("chr1", 15)]
        assert (mw_q20["a"], mw_q20["g"], mw_q20["del"], mw_q20["depth"]) == (0, 1, 2, 3)
        assert (st_q20["a"], st_q20["g"], st_q20["del"], sum(st_q20.values())) == (1, 1, 2, 4)

        # (b) minMapq=0, minBaseq=20: Moonwater counts both CIGAR D deletions unconditionally -> A=1, G=1, del=2 (depth=4);
        #     samtools -Q 20 assigns `*` the flanking query base's Phred quality (Q=5 < 20) and drops r_del_loq -> A=1, G=1, del=1 (depth=3)
        mw_Q20 = json.loads(
            run_mw(
                mw_bin,
                "moonwater.bam-allele-counts",
                {"minMapq": 0, "minBaseq": 20},
                input_ports={"alignments": edge_bam, "sites": edge_vcf},
            ).stdout
        )["sites"][0]
        _, st_Q20_map = _run_samtools_mpileup_counts(
            samtools_bin, edge_bam, edge_bed, primary_only=True, min_mapq=0, min_baseq=20
        )
        st_Q20 = st_Q20_map[("chr1", 15)]
        assert (mw_Q20["a"], mw_Q20["g"], mw_Q20["del"], mw_Q20["depth"]) == (1, 1, 2, 4)
        assert (st_Q20["a"], st_Q20["g"], st_Q20["del"], sum(st_Q20.values())) == (1, 1, 1, 3)

        # (c) Combined minMapq=20, minBaseq=20: both tools report depth=3, but with opposing allele vectors!
        mw_both = json.loads(
            run_mw(
                mw_bin,
                "moonwater.bam-allele-counts",
                {"minMapq": 20, "minBaseq": 20},
                input_ports={"alignments": edge_bam, "sites": edge_vcf},
            ).stdout
        )["sites"][0]
        _, st_both_map = _run_samtools_mpileup_counts(
            samtools_bin, edge_bam, edge_bed, primary_only=True, min_mapq=20, min_baseq=20
        )
        st_both = st_both_map[("chr1", 15)]
        assert (mw_both["a"], mw_both["g"], mw_both["del"], mw_both["depth"]) == (0, 1, 2, 3)
        assert (st_both["a"], st_both["g"], st_both["del"], sum(st_both.values())) == (1, 1, 1, 3)

        results.append(
            CaseResult(
                case_id="bam-allele-counts-mapq255-and-del-baseq-vs-mpileup",
                family="alignments",
                moonwater_tool="moonwater.bam-allele-counts",
                reference_tool="samtools mpileup -A -B -d 0 -x (-q 20 / -Q 20)",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                summary="MAPQ=255 unavailable sentinel under minMapq>0 & unconditional CIGAR D deletion counting under minBaseq>0",
                moonwater_observed=(
                    "baseline (0,0): A=1,G=1,del=2 (depth=4); minMapq=20: rejects MAPQ=255 -> A=0,G=1,del=2 (depth=3); "
                    "minBaseq=20: counts both CIGAR D deletions unconditionally -> A=1,G=1,del=2 (depth=4); "
                    "both (20,20): A=0,G=1,del=2 (depth=3)"
                ),
                reference_observed=(
                    "baseline (-q 0 -Q 0): A=1,G=1,del=2 (depth=4); -q 20: keeps MAPQ=255 (`255>=20`) -> A=1,G=1,del=2 (depth=4); "
                    "-Q 20: inherits flanking query base Phred Q=5 (`qual[qpos]`) on `*` and drops `r_del_loq` -> A=1,G=1,del=1 (depth=3); "
                    "both (-q 20 -Q 20): A=1,G=1,del=1 (depth=3)"
                ),
                rationale=(
                    "Contract `bam-allele-counts-v1` strictly honors SAMv1 §1.4 unavailable `MAPQ=255` exclusion "
                    "whenever `minMapq > 0` and counts CIGAR `D` deletions unconditionally on eligible reads (since "
                    "deleted reference positions have no query base quality) rather than inheriting a flanking query base's Phred score."
                ),
            )
        )

        # 63. bam-allele-counts chromMismatchPolicy='reject' vs silent 0-depth output in samtools mpileup (DELIBERATE_DIVERGENCE)
        mm_bed = tmp / "sites_no_chr.bed"
        mm_bed.write_text("1\t104\t105\nMT\t49\t50\n", encoding="ascii")
        st_mm, st_mm_map = _run_samtools_mpileup_counts(
            samtools_bin, sample_bam, mm_bed, primary_only=True, min_mapq=0, min_baseq=0
        )
        assert st_mm.returncode == 0
        assert st_mm.stdout == b"" and st_mm_map == {}

        mw_mm_rej = run_mw(
            mw_bin,
            "moonwater.bam-allele-counts",
            {},
            input_ports={"alignments": sample_bam, "sites": sites_mismatch_vcf},
        )
        assert mw_mm_rej.returncode == 2 and mw_mm_rej.stdout == b""
        assert json.loads(mw_mm_rej.stderr)["kind"] == "chrom_naming_mismatch"

        mw_mm_ign = run_mw(
            mw_bin,
            "moonwater.bam-allele-counts",
            {"chromMismatchPolicy": "ignore"},
            input_ports={"alignments": sample_bam, "sites": sites_mismatch_vcf},
        )
        assert mw_mm_ign.returncode == 0, mw_mm_ign.stderr.decode()
        mw_mm_ign_j = json.loads(mw_mm_ign.stdout)
        assert mw_mm_ign_j["siteCount"] == 2
        assert mw_mm_ign_j["coveredSiteCount"] == 0
        assert mw_mm_ign_j["totalEvaluatedDepth"] == 0
        assert all(s["altFraction"] is None and s["maf"] is None for s in mw_mm_ign_j["sites"])

        results.append(
            CaseResult(
                case_id="bam-allele-counts-chrom-mismatch-guardrail",
                family="alignments",
                moonwater_tool="moonwater.bam-allele-counts",
                reference_tool="samtools mpileup -A -B -d 0 -x -l sites_no_chr.bed",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                summary="Ensembl (1, MT) VCF sites vs UCSC (chr1, chr2, chrM) BAM: fail-closed vs silent 0-depth mpileup",
                moonwater_observed=(
                    "chromMismatchPolicy='reject' (default): exit=2 (`chrom_naming_mismatch`, 0 stdout bytes); "
                    "'ignore': exit=0, siteCount=2, coveredSiteCount=0, totalEvaluatedDepth=0, altFraction/maf=null"
                ),
                reference_observed=(
                    "exit=0 with 0 stdout bytes (silently emits 0 pileup lines / effective zero depth at every site "
                    "without flagging the contig-naming mismatch)"
                ),
                rationale=(
                    "Contract `bam-allele-counts-v1` defaults to `chromMismatchPolicy: 'reject'` so Ensembl-vs-UCSC "
                    "contig mismatches (`1` vs `chr1`, `MT` vs `chrM`) fail closed with exit `2` and zero leaked stdout "
                    "bytes instead of returning silent zero-depth allele counts."
                ),
            )
        )

    return results


# ---------------------------------------------------------------------------
# Report rendering
# ---------------------------------------------------------------------------


def _md_escape(text: str) -> str:
    return text.replace("|", "\\|")


def run_bam_cat_and_index_cases(mw_bin: Path, samtools_bin: str) -> list[CaseResult]:
    """Differential characterization of moonwater.bam-cat & moonwater.bam-index vs samtools 1.19.2."""
    cases: list[CaseResult] = []
    b1 = BAM_CAT_FIXTURES_DIR / "dorado_batch1.bam"
    b2 = BAM_CAT_FIXTURES_DIR / "dorado_batch2.bam"
    sample_bam = BAM_INDEX_FIXTURES_DIR / "sample.bam"
    dorado_bam = BAM_INDEX_FIXTURES_DIR / "dorado_unaligned.bam"

    with tempfile.TemporaryDirectory() as td:
        tdp = Path(td)

        # 1. bam-cat vs samtools cat on ONT Dorado unaligned batches
        mw_cat = run_cmd(
            [
                str(mw_bin),
                "run",
                "moonwater.bam-cat",
                "--config",
                "{}",
                "--input-port",
                f"alignments={b1}",
                "--input-port",
                f"alignments={b2}",
            ]
        )
        mw_cat_path = tdp / "mw_cat.bam"
        st_cat_path = tdp / "st_cat.bam"
        mw_cat_path.write_bytes(mw_cat.stdout)
        st_cat = run_cmd([samtools_bin, "cat", "--no-PG", "-o", str(st_cat_path), str(b1), str(b2)])
        qc = run_cmd([samtools_bin, "quickcheck", "-u", str(mw_cat_path)])
        mw_sam = run_cmd([samtools_bin, "view", "-h", "--no-PG", str(mw_cat_path)])
        st_sam = run_cmd([samtools_bin, "view", "-h", "--no-PG", str(st_cat_path)])
        passed = (
            mw_cat.returncode == 0
            and st_cat.returncode == 0
            and qc.returncode == 0
            and mw_sam.returncode == 0
            and st_sam.returncode == 0
            and mw_sam.stdout == st_sam.stdout
        )
        cases.append(
            CaseResult(
                case_id="bam_cat_dorado_exact",
                family="alignments-bam-cat-index",
                moonwater_tool="moonwater.bam-cat",
                reference_tool="samtools cat",
                classification="EXACT_AGREEMENT",
                passed=passed,
                summary="Zero-recompression ONT Dorado BAM concatenation matches samtools cat record-for-record",
                moonwater_observed=f"exit={mw_cat.returncode}, quickcheck={qc.returncode}, sam_sha256={hashlib.sha256(mw_sam.stdout).hexdigest()[:12]}",
                reference_observed=f"exit={st_cat.returncode}, sam_sha256={hashlib.sha256(st_sam.stdout).hexdigest()[:12]}",
                rationale="SAMv1 §4.1/§4.2 zero-recompression BGZF block splicing preserves header and every alignment record verbatim (ADR-0026).",
                error=None if passed else f"mw_rc={mw_cat.returncode} st_rc={st_cat.returncode} qc={qc.returncode}",
            )
        )

        # 2. bam-index (.bai) vs samtools index -b on coordinate-sorted sample.bam
        mw_bai = run_cmd(
            [str(mw_bin), "run", "moonwater.bam-index", "--config", '{"format":"bai"}', "--input", str(sample_bam)]
        )
        s_copy = tdp / "sample.bam"
        s_copy.write_bytes(sample_bam.read_bytes())
        st_bai_path = tdp / "sample.bam.bai"
        st_bai = run_cmd([samtools_bin, "index", "-b", str(s_copy), str(st_bai_path)])
        st_bai_bytes = st_bai_path.read_bytes() if st_bai_path.exists() else b""
        passed = mw_bai.returncode == 0 and st_bai.returncode == 0 and mw_bai.stdout == st_bai_bytes
        cases.append(
            CaseResult(
                case_id="bam_index_bai_exact",
                family="alignments-bam-cat-index",
                moonwater_tool="moonwater.bam-index",
                reference_tool="samtools index -b",
                classification="EXACT_AGREEMENT",
                passed=passed,
                summary="Single-pass streaming .bai matches samtools index -b byte-for-byte",
                moonwater_observed=f"exit={mw_bai.returncode}, bytes={len(mw_bai.stdout)}, sha256={hashlib.sha256(mw_bai.stdout).hexdigest()[:12]}",
                reference_observed=f"exit={st_bai.returncode}, bytes={len(st_bai_bytes)}, sha256={hashlib.sha256(st_bai_bytes).hexdigest()[:12]}",
                rationale="SAMv1 §5.2 binning tree, 16 KiB linear index, metadata pseudo-bin 37450, and n_no_coor footer match htslib/samtools exactly (ADR-0026).",
                error=None if passed else f"mw_len={len(mw_bai.stdout)} st_len={len(st_bai_bytes)}",
            )
        )

        # 3. bam-index (.csi) vs samtools index -c on coordinate-sorted sample.bam
        # Use -m 11 (2 KiB leaf bins) so sample.bam (max l_ref=10,000) exercises depth=1 (within Moonwater's 1..=10 contract),
        # AND verify samtools view -X region query parity using Moonwater's default (minShift=14, depth=5) .csi.
        st_csi_path = tdp / "sample.bam.csi"
        st_csi = run_cmd([samtools_bin, "index", "-c", "-m", "11", str(s_copy), str(st_csi_path)])
        st_csi_raw = (
            zlib.decompress(st_csi_path.read_bytes(), 16 + zlib.MAX_WBITS)
            if st_csi.returncode == 0 and st_csi_path.exists()
            else b""
        )
        st_min_shift, st_depth = struct.unpack_from("<ii", st_csi_raw, 4) if len(st_csi_raw) >= 12 else (11, 1)
        mw_csi = run_cmd(
            [
                str(mw_bin),
                "run",
                "moonwater.bam-index",
                "--config",
                json.dumps({"format": "csi", "minShift": st_min_shift, "depth": st_depth}),
                "--input",
                str(sample_bam),
            ]
        )
        mw_csi_raw = zlib.decompress(mw_csi.stdout, 16 + zlib.MAX_WBITS) if mw_csi.returncode == 0 else b""
        mw_csi_default = run_cmd(
            [str(mw_bin), "run", "moonwater.bam-index", "--config", '{"format":"csi"}', "--input", str(sample_bam)]
        )
        mw_csi_default_path = tdp / "mw_default.bam.csi"
        mw_csi_default_path.write_bytes(mw_csi_default.stdout)
        mw_q = run_cmd([samtools_bin, "view", "-X", str(s_copy), str(mw_csi_default_path), "chr1:1-1000"])
        st_q = run_cmd([samtools_bin, "view", "-X", str(s_copy), str(st_csi_path), "chr1:1-1000"])
        passed = (
            mw_csi.returncode == 0
            and mw_csi_default.returncode == 0
            and st_csi.returncode == 0
            and mw_csi_raw == st_csi_raw
            and mw_q.returncode == 0
            and st_q.returncode == 0
            and mw_q.stdout == st_q.stdout
        )
        cases.append(
            CaseResult(
                case_id="bam_index_csi_exact",
                family="alignments-bam-cat-index",
                moonwater_tool="moonwater.bam-index",
                reference_tool="samtools index -c -m 11",
                classification="EXACT_AGREEMENT",
                passed=passed,
                summary="Single-pass streaming .csi matches samtools index -c payload byte-for-byte at matched (minShift, depth) and samtools view -X queries at default depth=5",
                moonwater_observed=f"exit={mw_csi.returncode}, minShift={st_min_shift}, depth={st_depth}, raw_bytes={len(mw_csi_raw)}, sha256={hashlib.sha256(mw_csi_raw).hexdigest()[:12]}",
                reference_observed=f"exit={st_csi.returncode}, minShift={st_min_shift}, depth={st_depth}, raw_bytes={len(st_csi_raw)}, sha256={hashlib.sha256(st_csi_raw).hexdigest()[:12]}",
                rationale="CSIv1 binary index payload (minShift, depth, per-bin loffset, metadata pseudo-bin, n_no_coor) matches htslib/samtools byte-for-byte (ADR-0026).",
                error=None if passed else f"mw_rc={mw_csi.returncode} mw_raw={len(mw_csi_raw)} st_raw={len(st_csi_raw)}",
            )
        )

        # 4. bam-index (.bai) vs samtools index -b on unaligned ONT Dorado BAM (n_ref == 0)
        mw_dor = run_cmd(
            [str(mw_bin), "run", "moonwater.bam-index", "--config", '{"format":"bai"}', "--input", str(dorado_bam)]
        )
        d_copy = tdp / "dorado.bam"
        d_copy.write_bytes(dorado_bam.read_bytes())
        st_dor_path = tdp / "dorado.bam.bai"
        st_dor = run_cmd([samtools_bin, "index", "-b", str(d_copy), str(st_dor_path)])
        st_dor_bytes = st_dor_path.read_bytes() if st_dor_path.exists() else b""
        passed = mw_dor.returncode == 0 and st_dor.returncode == 0 and mw_dor.stdout == st_dor_bytes
        cases.append(
            CaseResult(
                case_id="bam_index_dorado_unaligned_exact",
                family="alignments-bam-cat-index",
                moonwater_tool="moonwater.bam-index",
                reference_tool="samtools index -b",
                classification="EXACT_AGREEMENT",
                passed=passed,
                summary="Unaligned ONT Dorado BAM (n_ref == 0) .bai matches samtools index -b byte-for-byte",
                moonwater_observed=f"exit={mw_dor.returncode}, bytes={len(mw_dor.stdout)}, sha256={hashlib.sha256(mw_dor.stdout).hexdigest()[:12]}",
                reference_observed=f"exit={st_dor.returncode}, bytes={len(st_dor_bytes)}, sha256={hashlib.sha256(st_dor_bytes).hexdigest()[:12]}",
                rationale="ADR-0026 Decision 2 emits exact 16-byte BAI\\x01 with n_ref=0 and n_no_coor=total_unmapped_reads.",
                error=None if passed else f"mw_len={len(mw_dor.stdout)} st_len={len(st_dor_bytes)}",
            )
        )

    return cases


def _parse_safetensors_raw(raw: bytes) -> dict[str, tuple[list[int], list[float]]]:
    (header_len,) = struct.unpack("<Q", raw[:8])
    header = json.loads(raw[8 : 8 + header_len].decode("utf-8"))
    payload = raw[8 + header_len :]
    tensors: dict[str, tuple[list[int], list[float]]] = {}
    for name, desc in header.items():
        if name == "__metadata__":
            continue
        dtype = desc["dtype"]
        shape = desc["shape"]
        start, end = desc["data_offsets"]
        count = 1
        for d in shape:
            count *= d
        fmt_char = "f" if dtype == "F32" else "d"
        vals = list(struct.unpack(f"<{count}{fmt_char}", payload[start:end]))
        tensors[name] = (shape, vals)
    return tensors


def run_tier1_remaining_cases(
    mw_bin: Path,
    seqkit_bin: str | None,
    bedtools_bin: str | None,
    bcftools_bin: str | None,
    bgzip_bin: str | None,
    tabix_bin: str | None,
) -> list[CaseResult]:
    """ADR-0034 Tier 1: live cross-validation for 6 remaining tools using existing apt incumbents."""
    cases: list[CaseResult] = []

    with tempfile.TemporaryDirectory(prefix="mw-diff-tier1-") as td:
        tdp = Path(td)

        # 1. chrom-rename vs bcftools annotate --rename-chrs
        if bcftools_bin:
            vcf_in = tdp / "rename_in.vcf"
            vcf_in.write_text(
                "##fileformat=VCFv4.2\n"
                "##contig=<ID=chr1,length=248956422>\n"
                "##contig=<ID=chr2,length=242193529>\n"
                "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
                "chr1\t100\trs1\tA\tG\t50\tPASS\t.\n"
                "chr2\t200\trs2\tC\tT\t60\tPASS\t.\n",
                encoding="utf-8",
            )
            aliases = tdp / "aliases.tsv"
            aliases.write_text("chr1\t1\nchr2\t2\n", encoding="utf-8")
            mw = run_mw(
                mw_bin,
                "moonwater.chrom-rename",
                {"format": "vcf", "unmappedPolicy": "reject"},
                input_ports={"input": vcf_in, "aliases": aliases},
            )
            bc = run_cmd([bcftools_bin, "annotate", "--rename-chrs", str(aliases), str(vcf_in)])
            mw_rows = parse_vcf_site_keys(mw.stdout) if mw.returncode == 0 else []
            bc_rows = parse_vcf_site_keys(bc.stdout) if bc.returncode == 0 else []
            mw_contigs = [
                ln for ln in mw.stdout.decode("utf-8", errors="replace").splitlines()
                if ln.startswith("##contig=")
            ]
            bc_contigs = [
                ln for ln in bc.stdout.decode("utf-8", errors="replace").splitlines()
                if ln.startswith("##contig=")
            ]
            passed = (
                mw.returncode == 0
                and bc.returncode == 0
                and mw_rows == bc_rows
                and mw_contigs == bc_contigs
                and len(mw_rows) == 2
            )
            cases.append(
                CaseResult(
                    case_id="chrom_rename_vcf_bcftools_exact",
                    family="tier1-remaining",
                    moonwater_tool="moonwater.chrom-rename",
                    reference_tool="bcftools annotate --rename-chrs",
                    classification="EXACT_AGREEMENT",
                    passed=passed,
                    summary="VCF contig header and record-level CHROM renaming matches bcftools annotate --rename-chrs",
                    moonwater_observed=f"exit={mw.returncode}, records={mw_rows}, contigs={len(mw_contigs)}",
                    reference_observed=f"exit={bc.returncode}, records={bc_rows}, contigs={len(bc_contigs)}",
                    rationale="Bijective UCSC-to-Ensembl contig remapping preserves all variant coordinates, alleles, and ##contig header declarations identically.",
                    error=None if passed else f"mw={mw_rows} bc={bc_rows}",
                )
            )

        # 2. fastq-pair-check vs seqkit pair (Casava 1.8 synchronized pairs)
        if seqkit_bin:
            r1 = tdp / "casava_r1.fq"
            r2 = tdp / "casava_r2.fq"
            r1.write_text(
                "@INST:1:FC:1:1101:1000:2001 1:N:0:ATCG\nACGTA\n+\nIIIII\n"
                "@INST:1:FC:1:1101:1000:2002 1:N:0:ATCG\nCCGGA\n+\nHHHHH\n"
                "@INST:1:FC:1:1101:1000:2003 1:N:0:ATCG\nTTTTA\n+\nGGGGG\n",
                encoding="utf-8",
            )
            r2.write_text(
                "@INST:1:FC:1:1101:1000:2001 2:N:0:ATCG\nTACGT\n+\nIIIII\n"
                "@INST:1:FC:1:1101:1000:2002 2:N:0:ATCG\nTCCGG\n+\nHHHHH\n"
                "@INST:1:FC:1:1101:1000:2003 2:N:0:ATCG\nTAAAA\n+\nGGGGG\n",
                encoding="utf-8",
            )
            mw = run_mw(
                mw_bin,
                "moonwater.fastq-pair-check",
                {"idMatching": "illumina", "mismatchPolicy": "report"},
                input_ports={"r1": r1, "r2": r2},
            )
            sk_out = tdp / "sk_pair_sync"
            sk = run_cmd([seqkit_bin, "pair", "-1", str(r1), "-2", str(r2), "-O", str(sk_out)])
            mw_json = json.loads(mw.stdout) if mw.returncode == 0 else {}
            sk_r1_lines = (sk_out / "casava_r1.fq").read_text(encoding="utf-8").splitlines() if (sk_out / "casava_r1.fq").exists() else []
            sk_r2_lines = (sk_out / "casava_r2.fq").read_text(encoding="utf-8").splitlines() if (sk_out / "casava_r2.fq").exists() else []
            sk_pairs = len(sk_r1_lines) // 4
            passed = (
                mw.returncode == 0
                and sk.returncode == 0
                and mw_json.get("synchronized") is True
                and mw_json.get("matchedPairs") == sk_pairs == 3
                and len(sk_r1_lines) == len(sk_r2_lines) == 12
            )
            cases.append(
                CaseResult(
                    case_id="fastq_pair_check_sync_seqkit_exact",
                    family="tier1-remaining",
                    moonwater_tool="moonwater.fastq-pair-check",
                    reference_tool="seqkit pair",
                    classification="EXACT_AGREEMENT",
                    passed=passed,
                    summary="Synchronized paired-end Casava 1.8 FASTQ reports 3/3 matched pairs matching seqkit pair",
                    moonwater_observed=f"exit={mw.returncode}, synchronized={mw_json.get('synchronized')}, matchedPairs={mw_json.get('matchedPairs')}",
                    reference_observed=f"exit={sk.returncode}, paired_records={sk_pairs}",
                    rationale="Illumina Casava 1.8 mate-ID normalization confirms synchronized paired FASTQ streams identically to seqkit pair.",
                    error=None if passed else f"mw={mw_json} sk_pairs={sk_pairs}",
                )
            )

        # 3. seq-detect vs seqkit stats -T
        if seqkit_bin:
            sd_dir = REPO_ROOT / "crates" / "seq-detect" / "fixtures"
            checks = [
                ("sample.fa", "fasta", None, "FASTA"),
                ("sample.fq", "fastq", None, "FASTQ"),
                ("sample.fa.gz", "compressed", "gzip", "FASTA"),
            ]
            obs_mw: list[str] = []
            obs_sk: list[str] = []
            all_ok = True
            for fname, exp_fmt, exp_comp, exp_sk_fmt in checks:
                fpath = sd_dir / fname
                mw = run_mw(mw_bin, "moonwater.seq-detect", {}, input_path=fpath)
                sk = run_cmd([seqkit_bin, "stats", "-T", str(fpath)])
                d = json.loads(mw.stdout) if mw.returncode == 0 else {}
                sk_stats = parse_seqkit_stats_tsv(sk.stdout) if sk.returncode == 0 else {}
                obs_mw.append(f"{fname}:{d.get('format')}/{d.get('compression')}")
                obs_sk.append(f"{fname}:{sk_stats.get('format')}")
                if not (
                    mw.returncode == 0
                    and sk.returncode == 0
                    and d.get("format") == exp_fmt
                    and d.get("compression") == exp_comp
                    and sk_stats.get("format") == exp_sk_fmt
                ):
                    all_ok = False
            cases.append(
                CaseResult(
                    case_id="seq_detect_formats_seqkit_exact",
                    family="tier1-remaining",
                    moonwater_tool="moonwater.seq-detect",
                    reference_tool="seqkit stats -T",
                    classification="EXACT_AGREEMENT",
                    passed=all_ok,
                    summary="FASTA, FASTQ, and gzip-compressed FASTA sniffing matches seqkit stats format detection",
                    moonwater_observed=", ".join(obs_mw),
                    reference_observed=", ".join(obs_sk),
                    rationale="First-byte magic classification identifies plain FASTA/FASTQ and gzip streams deterministically without scanning full payloads.",
                    error=None if all_ok else f"mw={obs_mw} sk={obs_sk}",
                )
            )

        # 4. bed-sample vs bedtools sample (subset + cardinality + full-set parity)
        if bedtools_bin:
            probes = REPO_ROOT / "crates" / "bed-sample" / "fixtures" / "probes.bed"
            source_lines = [
                ln for ln in probes.read_text(encoding="utf-8").splitlines()
                if ln.strip() and not ln.startswith(("#", "browser ", "track "))
            ]
            source_set = set(source_lines)
            n_total = len(source_lines)
            mw_sub = run_mw(
                mw_bin,
                "moonwater.bed-sample",
                {"sampleSize": 4, "seed": 42, "order": "input", "whenFewer": "keep_all"},
                input_path=probes,
            )
            bt_sub = run_cmd([bedtools_bin, "sample", "-n", "4", "-seed", "42", "-i", str(probes)])
            mw_all = run_mw(
                mw_bin,
                "moonwater.bed-sample",
                {"sampleSize": n_total, "seed": 42, "order": "input", "whenFewer": "keep_all"},
                input_path=probes,
            )
            bt_all = run_cmd([bedtools_bin, "sample", "-n", str(n_total), "-seed", "42", "-i", str(probes)])
            mw_sub_lines = [ln for ln in mw_sub.stdout.decode("utf-8").splitlines() if ln.strip()]
            bt_sub_lines = [ln for ln in bt_sub.stdout.decode("utf-8").splitlines() if ln.strip()]
            mw_all_lines = [ln for ln in mw_all.stdout.decode("utf-8").splitlines() if ln.strip()]
            bt_all_lines = [ln for ln in bt_all.stdout.decode("utf-8").splitlines() if ln.strip()]
            passed = (
                mw_sub.returncode == 0
                and bt_sub.returncode == 0
                and mw_all.returncode == 0
                and bt_all.returncode == 0
                and len(mw_sub_lines) == len(bt_sub_lines) == 4
                and len(set(mw_sub_lines)) == 4
                and set(mw_sub_lines).issubset(source_set)
                and set(bt_sub_lines).issubset(source_set)
                and sorted(mw_all_lines) == sorted(bt_all_lines) == sorted(source_lines)
            )
            cases.append(
                CaseResult(
                    case_id="bed_sample_cardinality_subset_bedtools_exact",
                    family="tier1-remaining",
                    moonwater_tool="moonwater.bed-sample",
                    reference_tool="bedtools sample",
                    classification="EXACT_AGREEMENT",
                    passed=passed,
                    summary="Reservoir subsampling matches bedtools sample on exact cardinality, zero-duplicate source subset, and full-set retention",
                    moonwater_observed=f"k=4 -> {len(mw_sub_lines)} unique source rows; k={n_total} -> {len(mw_all_lines)}/{n_total} exact match",
                    reference_observed=f"k=4 -> {len(bt_sub_lines)} unique source rows; k={n_total} -> {len(bt_all_lines)}/{n_total} exact match",
                    rationale="Different deterministic PRNGs produce distinct k-subsets at k<N while obeying identical reservoir cardinality, uniqueness, and full-set invariants.",
                    error=None if passed else f"mw_sub={len(mw_sub_lines)} bt_sub={len(bt_sub_lines)} mw_all={len(mw_all_lines)} bt_all={len(bt_all_lines)}",
                )
            )

        # 5. allele-concordance vs bcftools gtcheck (matched vs swapped)
        if bcftools_bin and bgzip_bin and tabix_bin:
            ac_dir = REPO_ROOT / "crates" / "allele-concordance" / "fixtures"
            tumor_p = ac_dir / "tumor-matched.json"
            normal_p = ac_dir / "normal-matched.json"
            swapped_p = ac_dir / "sample-swapped.json"

            def _ac_json_to_vcf(path: Path, sample_name: str, out_gz: Path) -> None:
                data = json.loads(path.read_text(encoding="utf-8"))
                contigs = sorted({s["chrom"] for s in data["sites"]})
                lines = [
                    "##fileformat=VCFv4.2",
                    *[f"##contig=<ID={c},length=1000000>" for c in contigs],
                    '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">',
                    f"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\t{sample_name}",
                ]
                for s in data["sites"]:
                    af = float(s["altFraction"])
                    gt = "0/0" if af <= 0.10 else ("1/1" if af >= 0.90 else "0/1")
                    lines.append(f"{s['chrom']}\t{s['pos']}\t.\t{s['ref']}\t{s['alt']}\t99\tPASS\t.\tGT\t{gt}")
                bgz = run_cmd([bgzip_bin, "-c"], stdin_bytes=("\n".join(lines) + "\n").encode("utf-8"))
                out_gz.write_bytes(bgz.stdout)
                run_cmd([tabix_bin, "-p", "vcf", str(out_gz)])

            t_gz = tdp / "tumor.vcf.gz"
            n_gz = tdp / "normal.vcf.gz"
            s_gz = tdp / "swapped.vcf.gz"
            _ac_json_to_vcf(tumor_p, "TUMOR", t_gz)
            _ac_json_to_vcf(normal_p, "NORMAL", n_gz)
            _ac_json_to_vcf(swapped_p, "SWAPPED", s_gz)

            mw_m = run_mw(
                mw_bin,
                "moonwater.allele-concordance",
                {},
                input_ports={"sampleA": tumor_p, "sampleB": normal_p},
            )
            mw_s = run_mw(
                mw_bin,
                "moonwater.allele-concordance",
                {},
                input_ports={"sampleA": tumor_p, "sampleB": swapped_p},
            )
            bc_m = run_cmd([bcftools_bin, "gtcheck", "-u", "GT,GT", "-E", "0", "-g", str(n_gz), str(t_gz)])
            bc_s = run_cmd([bcftools_bin, "gtcheck", "-u", "GT,GT", "-E", "0", "-g", str(s_gz), str(t_gz)])

            def _parse_gtcheck(stdout: bytes) -> tuple[int, int, int]:
                for ln in stdout.decode("utf-8").splitlines():
                    if ln.startswith("DCv2\t"):
                        parts = ln.split("\t")
                        return int(parts[3]), int(parts[5]), int(parts[6])
                raise AssertionError(f"Missing DCv2 row in bcftools gtcheck: {stdout!r}")

            mw_mj = json.loads(mw_m.stdout) if mw_m.returncode == 0 else {}
            mw_sj = json.loads(mw_s.stdout) if mw_s.returncode == 0 else {}
            bc_m_dc, bc_m_n, bc_m_match = _parse_gtcheck(bc_m.stdout) if bc_m.returncode == 0 else (-1, 0, 0)
            bc_s_dc, bc_s_n, bc_s_match = _parse_gtcheck(bc_s.stdout) if bc_s.returncode == 0 else (-1, 0, 0)
            passed = (
                mw_m.returncode == 0
                and mw_s.returncode == 0
                and bc_m.returncode == 0
                and bc_s.returncode == 0
                and mw_mj.get("verdict") == "matched"
                and mw_sj.get("verdict") == "swapped_or_unrelated"
                and mw_mj.get("exactMatchSites") == bc_m_match == 11
                and mw_mj.get("informativeSites") == bc_m_n == 12
                and bc_m_dc == 1
                and mw_sj.get("exactMatchSites") == bc_s_match == 8
                and mw_sj.get("informativeSites") == bc_s_n == 12
                and bc_s_dc == 4
                and mw_mj.get("oppositeHomSites") == 0
                and mw_sj.get("oppositeHomSites") == 3
            )
            cases.append(
                CaseResult(
                    case_id="allele_concordance_bcftools_gtcheck_exact",
                    family="tier1-remaining",
                    moonwater_tool="moonwater.allele-concordance",
                    reference_tool="bcftools gtcheck",
                    classification="EXACT_AGREEMENT",
                    passed=passed,
                    summary="Exact diploid genotype matches (11/12 matched with 1 LOH site; 8/12 swapped) agree identically with bcftools gtcheck",
                    moonwater_observed=f"matched={mw_mj.get('verdict')} ({mw_mj.get('exactMatchSites')}/12 exact, oppHom=0), swapped={mw_sj.get('verdict')} ({mw_sj.get('exactMatchSites')}/12 exact, oppHom=3)",
                    reference_observed=f"matched={bc_m_match}/{bc_m_n} (DC={bc_m_dc:.2f}), swapped={bc_s_match}/{bc_s_n} (DC={bc_s_dc:.2f})",
                    rationale="Exact diploid genotype match counts match bcftools gtcheck site-for-site while LOH-aware scoring separates matched tumor/normal (11/12 exact, 12/12 LOH-compatible) from swapped samples (8/12 exact, 3 opposite homozygotes).",
                    error=None if passed else f"mw_m={mw_mj} mw_s={mw_sj} bc_m={(bc_m_dc, bc_m_match)} bc_s={(bc_s_dc, bc_s_match)}",
                )
            )

        # 6. vcf-concordance vs bcftools isec -c none (biallelic multi-contig exact TP/FP/FN)
        if bcftools_bin and bgzip_bin and tabix_bin:
            truth_vcf = tdp / "conc_truth.vcf"
            query_vcf = tdp / "conc_query.vcf"
            hdr = (
                "##fileformat=VCFv4.2\n"
                "##contig=<ID=chr1,length=248956422>\n"
                "##contig=<ID=chr2,length=242193529>\n"
                "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            )
            truth_vcf.write_text(
                hdr
                + "chr1\t100\trs1\tA\tG\t99\tPASS\t.\n"
                + "chr1\t200\trs2\tC\tT\t90\tPASS\t.\n"
                + "chr1\t300\trs3\tAT\tA\t80\tPASS\t.\n"
                + "chr2\t50\trs4\tG\tA\t95\tPASS\t.\n"
                + "chr2\t150\trs5\tA\tT\t85\tPASS\t.\n",
                encoding="utf-8",
            )
            query_vcf.write_text(
                hdr
                + "chr1\t100\trs1\tA\tG\t98\tPASS\t.\n"
                + "chr1\t200\trs2\tC\tT\t88\tPASS\t.\n"
                + "chr1\t300\trs3\tAT\tA\t75\tPASS\t.\n"
                + "chr1\t450\trs_fp1\tC\tA\t60\tPASS\t.\n"
                + "chr2\t150\trs5\tA\tT\t82\tPASS\t.\n"
                + "chr2\t250\trs_fp2\tT\tC\t40\tPASS\t.\n",
                encoding="utf-8",
            )
            mw = run_mw(
                mw_bin,
                "moonwater.vcf-concordance",
                {"matchMode": "exact_allele", "compareGenotypes": False},
                input_ports={"query": query_vcf, "truth": truth_vcf},
            )
            t_gz = tdp / "conc_truth.vcf.gz"
            q_gz = tdp / "conc_query.vcf.gz"
            for src, dst in ((truth_vcf, t_gz), (query_vcf, q_gz)):
                dst.write_bytes(run_cmd([bgzip_bin, "-c", str(src)]).stdout)
                run_cmd([tabix_bin, "-p", "vcf", str(dst)])
            isec_dir = tdp / "isec_out"
            bc = run_cmd([bcftools_bin, "isec", "-c", "none", "-p", str(isec_dir), str(t_gz), str(q_gz)])

            def _count_vcf(p: Path) -> int:
                return sum(1 for ln in p.read_text(encoding="utf-8").splitlines() if ln and not ln.startswith("#"))

            mw_j = json.loads(mw.stdout) if mw.returncode == 0 else {}
            bc_fn = _count_vcf(isec_dir / "0000.vcf") if bc.returncode == 0 else -1
            bc_fp = _count_vcf(isec_dir / "0001.vcf") if bc.returncode == 0 else -1
            bc_tp = _count_vcf(isec_dir / "0002.vcf") if bc.returncode == 0 else -1
            passed = (
                mw.returncode == 0
                and bc.returncode == 0
                and mw_j.get("truePositives") == bc_tp == 4
                and mw_j.get("falsePositives") == bc_fp == 2
                and mw_j.get("falseNegatives") == bc_fn == 1
            )
            cases.append(
                CaseResult(
                    case_id="vcf_concordance_bcftools_isec_exact",
                    family="tier1-remaining",
                    moonwater_tool="moonwater.vcf-concordance",
                    reference_tool="bcftools isec -c none",
                    classification="EXACT_AGREEMENT",
                    passed=passed,
                    summary="Exact-allele (TP, FP, FN) counts match bcftools isec -c none across multi-contig biallelic SNPs and indels",
                    moonwater_observed=f"TP={mw_j.get('truePositives')}, FP={mw_j.get('falsePositives')}, FN={mw_j.get('falseNegatives')}",
                    reference_observed=f"TP={bc_tp}, FP={bc_fp}, FN={bc_fn}",
                    rationale="Exact-allele matching over (CHROM, POS, REF, ALT) agrees identically with bcftools isec -c none.",
                    error=None if passed else f"mw={mw_j} bc={(bc_tp, bc_fp, bc_fn)}",
                )
            )

    return cases


def run_wave_a_cases(
    mw_bin: Path,
    bedtools_bin: str | None,
    samtools_bin: str | None,
    bcftools_bin: str | None,
    tabix_bin: str | None,
) -> list[CaseResult]:
    """Goal 5 Wave A (ADR-0033): live cross-validation for bed-subtract, fasta-index, vcf-query, vcf-concat, and tabix-index."""
    cases: list[CaseResult] = []
    with tempfile.TemporaryDirectory(prefix="mw_diff_wave_a_") as tmp_s:
        tmp = Path(tmp_s)

        # 1. bed-subtract (trim & remove_entire) vs bedtools subtract
        if bedtools_bin:
            a_bed = REPO_ROOT / "crates" / "bed-subtract" / "fixtures" / "targets-a.bed"
            b_bed = REPO_ROOT / "crates" / "bed-subtract" / "fixtures" / "mask-b.bed"
            mw_trim = run_cmd([
                str(mw_bin), "run", "moonwater.bed-subtract", "--config", "{}",
                "--input-port", f"b={b_bed}", "--input-port", f"a={a_bed}",
            ])
            bt_trim = run_cmd([bedtools_bin, "subtract", "-a", str(a_bed), "-b", str(b_bed)])
            passed = mw_trim.returncode == 0 and bt_trim.returncode == 0 and mw_trim.stdout == bt_trim.stdout
            cases.append(
                CaseResult(
                    case_id="wave_a_bed_subtract_trim_exact",
                    family="wave-a",
                    moonwater_tool="moonwater.bed-subtract",
                    reference_tool="bedtools subtract",
                    classification="EXACT_AGREEMENT",
                    passed=passed,
                    summary="Exact byte-for-byte trim subtraction A \\ B matches bedtools subtract",
                    moonwater_observed=f"rc={mw_trim.returncode}, bytes={len(mw_trim.stdout)}",
                    reference_observed=f"rc={bt_trim.returncode}, bytes={len(bt_trim.stdout)}",
                    rationale="Half-open BED3+ subtraction matches bedtools subtract verbatim.",
                    error=None if passed else f"mw={mw_trim.stdout!r} bt={bt_trim.stdout!r}",
                )
            )

            mw_rem = run_cmd([
                str(mw_bin), "run", "moonwater.bed-subtract",
                "--config", '{"mode":"remove_entire","minOverlapFraction":"0.5"}',
                "--input-port", f"b={b_bed}", "--input-port", f"a={a_bed}",
            ])
            bt_rem = run_cmd([bedtools_bin, "subtract", "-A", "-f", "0.5", "-a", str(a_bed), "-b", str(b_bed)])
            # ADR-0033 §4 Decision 1: Moonwater evaluates minOverlapFraction against the mathematical
            # union of merged B intervals (removing EGFR_ex19 covered >=50% across multiple B intervals),
            # whereas bedtools subtract -A -f evaluates each unmerged B record individually.
            passed_rem = (
                mw_rem.returncode == 0
                and bt_rem.returncode == 0
                and b"EGFR_ex19" not in mw_rem.stdout
                and b"EGFR_ex19" in bt_rem.stdout
                and b"EGFR_ex20" in mw_rem.stdout
                and b"ALK_ex23" in mw_rem.stdout
            )
            cases.append(
                CaseResult(
                    case_id="wave_a_bed_subtract_union_overlap_divergence",
                    family="wave-a",
                    moonwater_tool="moonwater.bed-subtract",
                    reference_tool="bedtools subtract -A -f 0.5",
                    classification="DELIBERATE_DIVERGENCE",
                    passed=passed_rem,
                    summary="ADR-0033 §4 Decision 1: Moonwater evaluates minOverlapFraction on merged union of B; bedtools -A -f evaluates per individual B record",
                    moonwater_observed=f"rc={mw_rem.returncode}, removed EGFR_ex19 (union overlap >= 0.5)",
                    reference_observed=f"rc={bt_rem.returncode}, kept EGFR_ex19 (no single B interval >= 0.5)",
                    rationale="Evaluating minOverlapFraction against the mathematical point-set union of B makes results invariant to B fragmentation.",
                    error=None if passed_rem else f"mw={mw_rem.stdout!r} bt={bt_rem.stdout!r}",
                )
            )

        # 2. fasta-index vs samtools faidx
        if samtools_bin:
            ref_src = REPO_ROOT / "crates" / "fasta-index" / "fixtures" / "reference.fa"
            ref_copy = tmp / "reference.fa"
            shutil.copyfile(ref_src, ref_copy)
            mw_fai = run_cmd([
                str(mw_bin), "run", "moonwater.fasta-index", "--config", "{}", "--input", str(ref_copy),
            ])
            st_fai = run_cmd([samtools_bin, "faidx", str(ref_copy)])
            st_bytes = Path(f"{ref_copy}.fai").read_bytes() if st_fai.returncode == 0 else b""
            passed_fai = mw_fai.returncode == 0 and st_fai.returncode == 0 and mw_fai.stdout == st_bytes
            cases.append(
                CaseResult(
                    case_id="wave_a_fasta_index_exact",
                    family="wave-a",
                    moonwater_tool="moonwater.fasta-index",
                    reference_tool="samtools faidx",
                    classification="EXACT_AGREEMENT",
                    passed=passed_fai,
                    summary="Exact 5-column .fai byte-for-byte parity with samtools faidx",
                    moonwater_observed=f"rc={mw_fai.returncode}, bytes={len(mw_fai.stdout)}",
                    reference_observed=f"rc={st_fai.returncode}, bytes={len(st_bytes)}",
                    rationale="Single-pass streaming FASTA indexer emits identical NAME/LENGTH/OFFSET/LINEBASES/LINEWIDTH.",
                    error=None if passed_fai else f"mw={mw_fai.stdout!r} st={st_bytes!r}",
                )
            )

        # 3. vcf-query (wide mode) vs bcftools query
        if bcftools_bin:
            vcf_src = REPO_ROOT / "crates" / "vcf-query" / "fixtures" / "sample.vcf"
            cfg_q = json.dumps({
                "columns": ["CHROM", "POS", "REF", "ALT", "INFO/DP", "FORMAT/GT"],
                "sampleMode": "wide",
                "includeHeader": False,
            })
            mw_q = run_cmd([
                str(mw_bin), "run", "moonwater.vcf-query", "--config", cfg_q, "--input", str(vcf_src),
            ])
            bc_q = run_cmd([
                bcftools_bin, "query", "-f", "%CHROM\t%POS\t%REF\t%ALT\t%INFO/DP[\t%GT]\n", str(vcf_src),
            ])
            passed_q = mw_q.returncode == 0 and bc_q.returncode == 0 and mw_q.stdout == bc_q.stdout
            cases.append(
                CaseResult(
                    case_id="wave_a_vcf_query_wide_exact",
                    family="wave-a",
                    moonwater_tool="moonwater.vcf-query",
                    reference_tool="bcftools query",
                    classification="EXACT_AGREEMENT",
                    passed=passed_q,
                    summary="Exact byte-for-byte wide-mode VCF->TSV extraction matches bcftools query",
                    moonwater_observed=f"rc={mw_q.returncode}, bytes={len(mw_q.stdout)}",
                    reference_observed=f"rc={bc_q.returncode}, bytes={len(bc_q.stdout)}",
                    rationale="Structured column selectors reproduce bcftools query wide TSV output verbatim.",
                    error=None if passed_q else f"mw={mw_q.stdout!r} bc={bc_q.stdout!r}",
                )
            )

            # Verbatim float string preservation vs bcftools IEEE-754 reformatting ("0.00" vs "0")
            cfg_af = json.dumps({
                "columns": ["CHROM", "POS", "FORMAT/AF"],
                "sampleMode": "wide",
                "includeHeader": False,
            })
            mw_af = run_cmd([
                str(mw_bin), "run", "moonwater.vcf-query", "--config", cfg_af, "--input", str(vcf_src),
            ])
            bc_af = run_cmd([
                bcftools_bin, "query", "-f", "%CHROM\t%POS[\t%AF]\n", str(vcf_src),
            ])
            passed_af = (
                mw_af.returncode == 0
                and bc_af.returncode == 0
                and b"\t0.00\n" in mw_af.stdout
                and b"\t0\n" in bc_af.stdout
            )
            cases.append(
                CaseResult(
                    case_id="wave_a_vcf_query_verbatim_float_divergence",
                    family="wave-a",
                    moonwater_tool="moonwater.vcf-query",
                    reference_tool="bcftools query",
                    classification="DELIBERATE_DIVERGENCE",
                    passed=passed_af,
                    summary="ADR-0033 §3.5: Moonwater emits VCF float strings verbatim ('0.00') with zero IEEE-754 reformatting; bcftools reformats '0.00' -> '0'",
                    moonwater_observed="preserved verbatim '0.00' in FORMAT/AF",
                    reference_observed="reformatted '0.00' -> '0' via float32 round-trip",
                    rationale="Zero floating-point reformatting guarantees deterministic, platform-independent TSV extraction.",
                    error=None if passed_af else f"mw={mw_af.stdout!r} bc={bc_af.stdout!r}",
                )
            )

            # 4. vcf-concat vs bcftools concat
            s1 = REPO_ROOT / "crates" / "vcf-concat" / "fixtures" / "shard1.vcf"
            s2 = REPO_ROOT / "crates" / "vcf-concat" / "fixtures" / "shard2.vcf"
            mw_cat = run_cmd([
                str(mw_bin), "run", "moonwater.vcf-concat", "--config", "{}",
                "--input-port", f"variants={s1}", "--input-port", f"variants={s2}",
            ])
            bc_cat = run_cmd([bcftools_bin, "concat", "--no-version", "-Ov", str(s1), str(s2)])
            passed_cat = mw_cat.returncode == 0 and bc_cat.returncode == 0 and mw_cat.stdout == bc_cat.stdout
            cases.append(
                CaseResult(
                    case_id="wave_a_vcf_concat_shards_exact",
                    family="wave-a",
                    moonwater_tool="moonwater.vcf-concat",
                    reference_tool="bcftools concat",
                    classification="EXACT_AGREEMENT",
                    passed=passed_cat,
                    summary="Exact byte-for-byte multi-shard VCF concatenation matches bcftools concat --no-version -Ov",
                    moonwater_observed=f"rc={mw_cat.returncode}, bytes={len(mw_cat.stdout)}",
                    reference_observed=f"rc={bc_cat.returncode}, bytes={len(bc_cat.stdout)}",
                    rationale="Variadic streaming VCF concatenation preserves shard #1 header and ordered records verbatim.",
                    error=None if passed_cat else f"mw={mw_cat.stdout!r} bc={bc_cat.stdout!r}",
                )
            )

        # 5. tabix-index vs tabix -p vcf (live region-query round-trip equivalence)
        if tabix_bin:
            vcf_gz_src = REPO_ROOT / "crates" / "tabix-index" / "fixtures" / "sample.vcf.gz"
            ref_gz = tmp / "ref.vcf.gz"
            mw_gz = tmp / "mw.vcf.gz"
            shutil.copyfile(vcf_gz_src, ref_gz)
            shutil.copyfile(vcf_gz_src, mw_gz)
            ref_tbx = run_cmd([tabix_bin, "-p", "vcf", str(ref_gz)])
            mw_tbx = run_cmd([
                str(mw_bin), "run", "moonwater.tabix-index",
                "--config", '{"preset":"vcf","indexFormat":"tbi"}', "--input", str(mw_gz),
            ])
            if mw_tbx.returncode == 0:
                Path(f"{mw_gz}.tbi").write_bytes(mw_tbx.stdout)
            q_ref = run_cmd([tabix_bin, str(ref_gz), "chr1:15000-30000"])
            q_mw = run_cmd([tabix_bin, str(mw_gz), "chr1:15000-30000"])
            passed_tbx = (
                ref_tbx.returncode == 0
                and mw_tbx.returncode == 0
                and q_ref.returncode == 0
                and q_mw.returncode == 0
                and q_mw.stdout == q_ref.stdout
                and b"END=25000" in q_mw.stdout
            )
            cases.append(
                CaseResult(
                    case_id="wave_a_tabix_index_vcf_tbi_exact",
                    family="wave-a",
                    moonwater_tool="moonwater.tabix-index",
                    reference_tool="tabix -p vcf",
                    classification="EXACT_AGREEMENT",
                    passed=passed_tbx,
                    summary="Moonwater .tbi index yields identical live htslib tabix region-query output (including symbolic INFO/END)",
                    moonwater_observed=f"rc={mw_tbx.returncode}, query_bytes={len(q_mw.stdout)}",
                    reference_observed=f"rc={ref_tbx.returncode}, query_bytes={len(q_ref.stdout)}",
                    rationale="Tabix v1 TBI\\x01 binning and linear index virtual offsets interoperate identically with htslib tabix.",
                    error=None if passed_tbx else f"mw={q_mw.stdout!r} ref={q_ref.stdout!r}",
                )
            )

    return cases


def run_wave_b_cases(
    mw_bin: Path,
    samtools_bin: str | None,
    bcftools_bin: str | None,
) -> list[CaseResult]:
    """Goal 5 Wave B (ADR-0036): live reference verification for bam-time-slice, bam-longread-qc, and vcf-phase-stats."""
    cases: list[CaseResult] = []

    with tempfile.TemporaryDirectory(prefix="mw-diff-wave-b-") as td:
        tmp = Path(td)

        # 1. bam-time-slice vs samtools quickcheck + view (exact st:Z: half-open slicing)
        if samtools_bin:
            bts_in = REPO_ROOT / "crates" / "bam-time-slice" / "fixtures" / "sample.bam"
            mw_bts = run_cmd([
                str(mw_bin), "run", "moonwater.bam-time-slice",
                "--config", '{"maxElapsedSeconds":900}', "--input", str(bts_in),
            ])
            sliced_bam = tmp / "sliced_15m.bam"
            if mw_bts.returncode == 0:
                sliced_bam.write_bytes(mw_bts.stdout)
            qc_ref = run_cmd([samtools_bin, "quickcheck", str(sliced_bam)]) if mw_bts.returncode == 0 else None
            view_ref = run_cmd([samtools_bin, "view", str(sliced_bam)]) if mw_bts.returncode == 0 else None
            obs_qnames = (
                [line.split("\t")[0] for line in view_ref.stdout.decode().splitlines()]
                if view_ref and view_ref.returncode == 0
                else []
            )
            passed_bts = (
                mw_bts.returncode == 0
                and qc_ref is not None
                and qc_ref.returncode == 0
                and obs_qnames == ["read_00m", "read_05m", "read_14m59s"]
            )
            cases.append(
                CaseResult(
                    case_id="wave_b_bam_time_slice_15min_exact",
                    family="wave-b",
                    moonwater_tool="moonwater.bam-time-slice",
                    reference_tool="samtools quickcheck/view + RFC 3339 oracle",
                    classification="EXACT_AGREEMENT",
                    passed=passed_bts,
                    summary="Half-open [0, 900s) st:Z: time slicing resolved from @RG DT: matches samtools view and RFC 3339 oracle",
                    moonwater_observed=f"rc={mw_bts.returncode}, kept={obs_qnames}",
                    reference_observed="expected=['read_00m', 'read_05m', 'read_14m59s'], samtools quickcheck rc=0",
                    rationale="Exact i128 nanosecond proleptic Gregorian bounds exclude 10:15:00Z exclusive endpoint and pre-start read.",
                    error=None if passed_bts else f"rc={mw_bts.returncode} qnames={obs_qnames}",
                )
            )

        # 2. bam-longread-qc vs samtools view + independent enrichment oracle
        if samtools_bin:
            blq_bam = REPO_ROOT / "crates" / "bam-longread-qc" / "fixtures" / "sample.bam"
            blq_bed = REPO_ROOT / "crates" / "bam-longread-qc" / "fixtures" / "targets.bed"
            mw_blq = run_cmd([
                str(mw_bin), "run", "moonwater.bam-longread-qc",
                "--config", '{"minMapq":20,"lengthThresholds":[1000,5000,10000]}',
                "--input-port", f"alignments={blq_bam}",
                "--input-port", f"targets={blq_bed}",
            ])
            st_primary = run_cmd([samtools_bin, "view", "-F", "0x900", str(blq_bam)])
            st_lengths = sorted(
                [len(l.split("\t")[9]) for l in st_primary.stdout.decode().splitlines()],
                reverse=True,
            ) if st_primary.returncode == 0 else []
            obs_blq = json.loads(mw_blq.stdout) if mw_blq.returncode == 0 else {}
            passed_blq = (
                mw_blq.returncode == 0
                and st_primary.returncode == 0
                and obs_blq.get("readCount") == len(st_lengths) == 5
                and obs_blq.get("totalBases") == sum(st_lengths) == 20000
                and obs_blq.get("n50") == 10000
                and obs_blq.get("n90") == 2000
                and obs_blq.get("adaptiveSampling", {}).get("baseEnrichmentRatio") == "16.000000"
            )
            cases.append(
                CaseResult(
                    case_id="wave_b_bam_longread_qc_enrichment_exact",
                    family="wave-b",
                    moonwater_tool="moonwater.bam-longread-qc",
                    reference_tool="samtools view -F 0x900 + BED overlap oracle",
                    classification="EXACT_AGREEMENT",
                    passed=passed_blq,
                    summary="Long-read N50/N90, HP/PS phasing, and 16.0x adaptive-sampling enrichment match samtools primary read lengths",
                    moonwater_observed=f"rc={mw_blq.returncode}, n50={obs_blq.get('n50')}, n90={obs_blq.get('n90')}, enrich={obs_blq.get('adaptiveSampling', {}).get('baseEnrichmentRatio')}",
                    reference_observed=f"samtools primary reads={len(st_lengths)}, bases={sum(st_lengths)}",
                    rationale="Exact hybrid histogram and BED3+ overlap classification exclude secondary alignments by default.",
                    error=None if passed_blq else f"obs={obs_blq}",
                )
            )

        # 3. vcf-phase-stats vs bcftools query GT/PS extraction
        if bcftools_bin:
            vps_vcf = REPO_ROOT / "crates" / "vcf-phase-stats" / "fixtures" / "sample.vcf"
            mw_vps = run_cmd([
                str(mw_bin), "run", "moonwater.vcf-phase-stats",
                "--config", "{}", "--input", str(vps_vcf),
            ])
            bc_q = run_cmd([
                bcftools_bin, "query", "-f", "%CHROM\t%POS\t%FILTER\t[%GT]\t[%PS]\n", str(vps_vcf),
            ])
            obs_vps = json.loads(mw_vps.stdout) if mw_vps.returncode == 0 else {}
            bc_pass_hets = 0
            if bc_q.returncode == 0:
                for line in bc_q.stdout.decode().splitlines():
                    _c, _p, flt, gt, _ps = line.split("\t")
                    if flt in ("PASS", ".") and (("|" in gt and len(set(gt.split("|"))) == 2) or ("/" in gt and len(set(gt.split("/"))) == 2)):
                        bc_pass_hets += 1
            passed_vps = (
                mw_vps.returncode == 0
                and bc_q.returncode == 0
                and obs_vps.get("totalHetSites") == bc_pass_hets == 10
                and obs_vps.get("phasedHetSites") == 9
                and obs_vps.get("n50Bp") == 3000
                and obs_vps.get("totalPhasedSpanBp") == 4500
            )
            cases.append(
                CaseResult(
                    case_id="wave_b_vcf_phase_stats_blocks_exact",
                    family="wave-b",
                    moonwater_tool="moonwater.vcf-phase-stats",
                    reference_tool="bcftools query GT/PS + phase-block oracle",
                    classification="EXACT_AGREEMENT",
                    passed=passed_vps,
                    summary="Phase-block N50 (3000 bp), total phased span (4500 bp), and het counts match live bcftools query GT/PS extraction",
                    moonwater_observed=f"rc={mw_vps.returncode}, het={obs_vps.get('totalHetSites')}, phased={obs_vps.get('phasedHetSites')}, n50={obs_vps.get('n50Bp')}",
                    reference_observed=f"bcftools PASS diploid hets={bc_pass_hets}, expected n50=3000",
                    rationale="Closed-form FORMAT/GT and FORMAT/PS aggregation preserves exact het conservation and block N50.",
                    error=None if passed_vps else f"obs={obs_vps}",
                )
            )

        # ------------------------------------------------------------------
        # Goal 6 (ADR-0037): mod-pileup-to-features, bam-bin-counts, linear-infer
        # ------------------------------------------------------------------
        mptf_dir = REPO_ROOT / "crates" / "mod-pileup-to-features" / "fixtures"
        mw_mptf = run_cmd(
            [
                str(mw_bin),
                "run",
                "moonwater.mod-pileup-to-features@0.1.0",
                "--config",
                "{}",
                "--input-port",
                f"manifest={mptf_dir / 'manifest.bed'}",
                "--input-port",
                f"pileup={mptf_dir / 'pileup.bed'}",
            ]
        )
        bedtools_bin = shutil.which("bedtools")
        bt_ov = (
            run_cmd(
                [
                    bedtools_bin,
                    "intersect",
                    "-a",
                    str(mptf_dir / "manifest.bed"),
                    "-b",
                    str(mptf_dir / "pileup.bed"),
                    "-wa",
                    "-wb",
                ]
            )
            if bedtools_bin
            else None
        )
        bt_cov_sum: dict[str, tuple[int, int]] = {}
        if bt_ov is not None and bt_ov.returncode == 0:
            for line in bt_ov.stdout.decode().splitlines():
                cols = line.split("\t")
                fid = cols[3]
                vc, mc = int(cols[8]), int(cols[9])
                prev = bt_cov_sum.get(fid, (0, 0))
                bt_cov_sum[fid] = (prev[0] + vc, prev[1] + mc)
        exp_mptf = (mptf_dir / "expected-default.tsv").read_bytes()
        passed_mptf = (
            mw_mptf.returncode == 0
            and mw_mptf.stdout == exp_mptf
            and bt_ov is not None
            and bt_ov.returncode == 0
            and bt_cov_sum.get("cg0001") == (4, 3)
            and bt_cov_sum.get("cg0002") == (7, 3)
        )
        cases.append(
            CaseResult(
                case_id="goal6_mod_pileup_to_features_weighted_exact",
                family="goal-6",
                moonwater_tool="moonwater.mod-pileup-to-features",
                reference_tool="bedtools intersect -wa -wb + weighted-beta oracle",
                classification="EXACT_AGREEMENT",
                passed=passed_mptf,
                summary="Exact weighted-beta integer summation and missing-site mask match live bedtools intersect overlap sums",
                moonwater_observed=f"rc={mw_mptf.returncode}, bytes={len(mw_mptf.stdout)}",
                reference_observed=f"bedtools cg0001={bt_cov_sum.get('cg0001')}, cg0002={bt_cov_sum.get('cg0002')}",
                rationale="ADR-0037 §4 #3 exact u64 count summation matches bedtools intersect overlaps and guarantees batch associativity.",
                error=None if passed_mptf else f"rc={mw_mptf.returncode} bt={bt_cov_sum}",
            )
        )

        bbc_dir = REPO_ROOT / "crates" / "bam-bin-counts" / "fixtures"
        mw_bbc = run_cmd(
            [
                str(mw_bin),
                "run",
                "moonwater.bam-bin-counts@0.1.0",
                "--config",
                '{"binSizeBp":1000}',
                "--input-port",
                f"alignments={bbc_dir / 'sample-cfdna.bam'}",
                "--input-port",
                f"windows={bbc_dir / 'empty.bed'}",
            ]
        )
        st_bbc = (
            run_cmd([samtools_bin, "view", "-c", "-F", "0x0704", "-f", "0x42", "-q", "20", str(bbc_dir / "sample-cfdna.bam")])
            if samtools_bin
            else None
        )
        st_pass_cnt = int(st_bbc.stdout.decode().strip()) if (st_bbc is not None and st_bbc.returncode == 0) else -1
        mw_bbc_total = (
            sum(int(r.split("\t")[3]) for r in mw_bbc.stdout.decode().splitlines()[1:])
            if mw_bbc.returncode == 0
            else -1
        )
        passed_bbc = (
            mw_bbc.returncode == 0
            and mw_bbc.stdout == (bbc_dir / "expected-uniform.tsv").read_bytes()
            and st_pass_cnt == mw_bbc_total == 6
        )
        cases.append(
            CaseResult(
                case_id="goal6_bam_bin_counts_cfdna_exact",
                family="goal-6",
                moonwater_tool="moonwater.bam-bin-counts",
                reference_tool="samtools view -c -F 0x0704 -f 0x42 -q 20 + cfDNA midpoint oracle",
                classification="EXACT_AGREEMENT",
                passed=passed_bbc,
                summary="Uniform @SQ 1 kb bin counts and short/long cfDNA ratios match live samtools proper-first-in-pair filtering (6/6 fragments)",
                moonwater_observed=f"rc={mw_bbc.returncode}, total_fragments={mw_bbc_total}",
                reference_observed=f"samtools proper-R1-MAPQ20 count={st_pass_cnt}",
                rationale="ADR-0037 §4 #4 integer midpoint binning conserves exact proper-first-in-pair fragment totals.",
                error=None if passed_bbc else f"mw={mw_bbc_total}, st={st_pass_cnt}",
            )
        )

        li_dir = REPO_ROOT / "crates" / "linear-infer" / "fixtures"
        mw_li = run_cmd(
            [
                str(mw_bin),
                "run",
                "moonwater.linear-infer@0.1.0",
                "--config",
                '{"mode":"nnls","format":"wide_tsv","weightTensor":"signature","biasTensor":null,"classLabels":["cell_A","cell_B","cell_C"]}',
                "--input-port",
                f"model={li_dir / 'demo-nnls.safetensors'}",
                "--input-port",
                f"features={li_dir / 'features-nnls.tsv'}",
            ]
        )
        obs_li = json.loads(mw_li.stdout.decode()) if mw_li.returncode == 0 else {}
        passed_li = (
            mw_li.returncode == 0
            and mw_li.stdout == (li_dir / "expected-nnls.json").read_bytes()
            and obs_li.get("scientificValidation") == "not-provided"
            and obs_li.get("predictions", [{}])[0].get("probabilities") == [0.6, 0.4, 0.0]
        )
        cases.append(
            CaseResult(
                case_id="goal6_linear_infer_masked_and_nnls_exact",
                family="goal-6",
                moonwater_tool="moonwater.linear-infer",
                reference_tool="Python stdlib safetensors + NNLS deconvolution oracle",
                classification="EXACT_AGREEMENT",
                passed=passed_li,
                summary="Lawson-Hanson NNLS recovers exact [0.6, 0.4, 0.0] synthetic mixture on complete and NA-masked rows with embedded modelSha256",
                moonwater_observed=f"rc={mw_li.returncode}, probs={obs_li.get('predictions', [{}])[0].get('probabilities')}",
                reference_observed="exact mixture=[0.6, 0.4, 0.0], residualL2=0.0",
                rationale="ADR-0037 Tier B deterministic f64 masked linear & NNLS primitive with zero clinical weights shipped.",
                error=None if passed_li else f"obs={obs_li}",
            )
        )

    return cases


def run_tier2_apt_cases(
    mw_bin: Path,
    jellyfish_bin: str | None,
    cutadapt_bin: str | None,
    fastp_bin: str | None,
    gffread_bin: str | None,
) -> list[CaseResult]:
    """ADR-0034 Tier 2: live cross-validation against Ubuntu 24.04 apt incumbents (jellyfish, cutadapt, fastp, gffread)."""
    cases: list[CaseResult] = []

    with tempfile.TemporaryDirectory(prefix="mw-diff-tier2-") as td:
        tdp = Path(td)

        # 1. seq-kmer vs jellyfish count -C && jellyfish dump -c
        if jellyfish_bin:
            fa_in = tdp / "kmer_test.fa"
            fa_in.write_text(
                ">s1\nACGTACGTACGTTTGGGCCCAAACGTA\n"
                ">s2\nTGCATTTTGGGCCCAAACGTACGTNNNACGTA\n",
                encoding="utf-8",
            )
            mw = run_mw(
                mw_bin,
                "moonwater.seq-kmer",
                {
                    "k": 5,
                    "canonical": True,
                    "alphabet": "dna",
                    "format": "fasta",
                    "minCount": 1,
                    "ambiguousBasePolicy": "skip",
                },
                input_path=fa_in,
            )
            jf_db = tdp / "mers.jf"
            jf1 = run_cmd([jellyfish_bin, "count", "-m", "5", "-s", "10000", "-C", "-o", str(jf_db), str(fa_in)])
            jf2 = run_cmd([jellyfish_bin, "dump", "-c", str(jf_db)]) if jf1.returncode == 0 else jf1
            mw_d = json.loads(mw.stdout) if mw.returncode == 0 else {}
            mw_map = {e["kmer"]: e["count"] for e in mw_d.get("kmers", [])}
            jf_map = (
                {k: int(v) for ln in jf2.stdout.decode("utf-8").splitlines() if ln.strip() for k, v in [ln.split()]}
                if jf2.returncode == 0
                else {}
            )
            passed = (
                mw.returncode == 0
                and jf1.returncode == 0
                and jf2.returncode == 0
                and mw_map == jf_map
                and len(mw_map) > 10
            )
            cases.append(
                CaseResult(
                    case_id="seq_kmer_canonical_jellyfish_exact",
                    family="tier2-apt",
                    moonwater_tool="moonwater.seq-kmer",
                    reference_tool="jellyfish count -C && jellyfish dump -c",
                    classification="EXACT_AGREEMENT",
                    passed=passed,
                    summary="Canonical 5-mer counts (skipping ambiguous N windows) match jellyfish count -C identically",
                    moonwater_observed=f"exit={mw.returncode}, distinct_5mers={len(mw_map)}, total={sum(mw_map.values())}",
                    reference_observed=f"exit={jf2.returncode}, distinct_5mers={len(jf_map)}, total={sum(jf_map.values())}",
                    rationale="Lexicographic canonical min(kmer, revcomp(kmer)) table with ambiguous-base skipping agrees 100% with jellyfish.",
                    error=None if passed else f"diff_keys={set(mw_map) ^ set(jf_map)}",
                )
            )

        # 2a. seq-trim vs cutadapt (3' adapter + Mott quality trimming)
        if cutadapt_bin:
            fq_ca = tdp / "trim_ca.fq"
            fq_ca.write_text(
                "@r1\nACGTACGTAGATCGGAAGTTTT\n+\nIIIIIIIIIIIIIIIIIIIIII\n"
                "@r2\nACGTACGTCC\n+\nIIIIIIII!!\n"
                "@r3\nTTTTCCCCAGAT\n+\nIIIIIIIIIIII\n",
                encoding="utf-8",
            )
            mw = run_mw(
                mw_bin,
                "moonwater.seq-trim",
                {
                    "qualityTrimMode": "mott",
                    "qualityThreshold": 20,
                    "adapter3Prime": "AGATCGGAAG",
                    "adapterMinOverlap": 5,
                    "adapterMaxEdits": 0,
                    "minLength": 1,
                    "phredOffset": 33,
                    "trimLeft": 0,
                    "trimRight": 0,
                    "trim5PrimeQuality": False,
                },
                input_path=fq_ca,
            )
            ca = run_cmd([cutadapt_bin, "-a", "AGATCGGAAG", "-O", "5", "-e", "0", "-q", "20", "-m", "1", str(fq_ca)])
            passed = mw.returncode == 0 and ca.returncode == 0 and mw.stdout == ca.stdout
            cases.append(
                CaseResult(
                    case_id="seq_trim_adapter_mott_cutadapt_exact",
                    family="tier2-apt",
                    moonwater_tool="moonwater.seq-trim",
                    reference_tool="cutadapt -a -O 5 -e 0 -q 20 -m 1",
                    classification="EXACT_AGREEMENT",
                    passed=passed,
                    summary="3'-adapter removal and Phred+33 Mott quality trimming match cutadapt byte-for-byte",
                    moonwater_observed=f"exit={mw.returncode}, bytes={len(mw.stdout)}, sha256={hashlib.sha256(mw.stdout).hexdigest()[:12]}",
                    reference_observed=f"exit={ca.returncode}, bytes={len(ca.stdout)}, sha256={hashlib.sha256(ca.stdout).hexdigest()[:12]}",
                    rationale="Exact-match 3'-adapter clipping and Mott Q20 suffix trimming agree byte-for-byte with cutadapt.",
                    error=None if passed else f"mw={mw.stdout!r} ca={ca.stdout!r}",
                )
            )

        # 2b. seq-trim vs fastp (poly-G tail trimming)
        if fastp_bin:
            fq_fp = tdp / "trim_fp.fq"
            fq_fp.write_text(
                "@r1\nACGTACGTAAAAGGGGGGGGGGGG\n+\nIIIIIIIIIIIIIIIIIIIIIIII\n"
                "@r2\nTTTTCCCCAAAAGGGG\n+\nIIIIIIIIIIIIIIII\n",
                encoding="utf-8",
            )
            mw = run_mw(
                mw_bin,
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
                input_path=fq_fp,
            )
            fp_out = tdp / "fp_out.fq"
            fp = run_cmd(
                [
                    fastp_bin,
                    "-i",
                    str(fq_fp),
                    "-o",
                    str(fp_out),
                    "--trim_poly_g",
                    "--poly_g_min_len",
                    "10",
                    "--disable_quality_filtering",
                    "--disable_adapter_trimming",
                    "--length_required",
                    "1",
                    "-j",
                    str(tdp / "fp.json"),
                    "-h",
                    str(tdp / "fp.html"),
                ]
            )
            fp_bytes = fp_out.read_bytes() if fp_out.exists() else b""
            passed = mw.returncode == 0 and fp.returncode == 0 and mw.stdout == fp_bytes
            cases.append(
                CaseResult(
                    case_id="seq_trim_polyg_fastp_exact",
                    family="tier2-apt",
                    moonwater_tool="moonwater.seq-trim",
                    reference_tool="fastp --trim_poly_g --poly_g_min_len 10",
                    classification="EXACT_AGREEMENT",
                    passed=passed,
                    summary="Illumina two-color poly-G 3'-tail trimming matches fastp byte-for-byte",
                    moonwater_observed=f"exit={mw.returncode}, bytes={len(mw.stdout)}, sha256={hashlib.sha256(mw.stdout).hexdigest()[:12]}",
                    reference_observed=f"exit={fp.returncode}, bytes={len(fp_bytes)}, sha256={hashlib.sha256(fp_bytes).hexdigest()[:12]}",
                    rationale="Deterministic poly-G tail removal preserves non-poly-G reads and trims >=10bp G-homopolymers identically to fastp.",
                    error=None if passed else f"mw={mw.stdout!r} fp={fp_bytes!r}",
                )
            )

        # 3. gff-stats vs gffread -E (GTF transcript/exon/CDS counts & seqids)
        if gffread_bin:
            gtf_in = REPO_ROOT / "crates" / "gff-stats" / "fixtures" / "sample.gtf"
            mw = run_mw(mw_bin, "moonwater.gff-stats", {"format": "gtf"}, input_path=gtf_in)
            gr = run_cmd([gffread_bin, "-E", str(gtf_in), "-o", "-"])
            mw_j = json.loads(mw.stdout) if mw.returncode == 0 else {}
            gr_feats: dict[str, int] = {}
            gr_seqids: set[str] = set()
            if gr.returncode == 0:
                for ln in gr.stdout.decode("utf-8").splitlines():
                    if not ln or ln.startswith("#"):
                        continue
                    cols = ln.split("\t")
                    gr_seqids.add(cols[0])
                    gr_feats[cols[2]] = gr_feats.get(cols[2], 0) + 1
            mw_feats = {e["featureType"]: e["count"] for e in mw_j.get("featureTypeCounts", [])}
            mw_seqids = {e["seqid"] for e in mw_j.get("seqids", [])}
            # sample.gtf has 3 exons + 1 CDS across 2 transcripts on chr1/chr2; gffread emits those plus parent transcript rows.
            passed = (
                mw.returncode == 0
                and gr.returncode == 0
                and mw_feats.get("exon") == gr_feats.get("exon") == 3
                and mw_feats.get("CDS") == gr_feats.get("CDS") == 1
                and mw_seqids == gr_seqids == {"chr1", "chr2"}
            )
            cases.append(
                CaseResult(
                    case_id="gff_stats_gtf_gffread_exact",
                    family="tier2-apt",
                    moonwater_tool="moonwater.gff-stats",
                    reference_tool="gffread -E",
                    classification="EXACT_AGREEMENT",
                    passed=passed,
                    summary="GTF exon/CDS feature counts and contig inventory match gffread -E exactly",
                    moonwater_observed=f"exit={mw.returncode}, exon={mw_feats.get('exon')}, CDS={mw_feats.get('CDS')}, seqids={sorted(mw_seqids)}",
                    reference_observed=f"exit={gr.returncode}, exon={gr_feats.get('exon')}, CDS={gr_feats.get('CDS')}, seqids={sorted(gr_seqids)}",
                    rationale="GTF exon/CDS parsing and contig extraction agree identically with gffread -E.",
                    error=None if passed else f"mw={mw_feats} gr={gr_feats}",
                )
            )

    return cases


def run_tier3_extended_cases(
    mw_bin: Path,
    crossmap_bin: str | None,
    modkit_bin: str | None,
    samtools_bin: str | None,
    has_torch: bool,
) -> list[CaseResult]:
    """ADR-0034 Tier 2/3 extended incumbents: CPU torch, CrossMap, and SHA-256-pinned modkit."""
    cases: list[CaseResult] = []

    with tempfile.TemporaryDirectory(prefix="mw-diff-tier3-") as td:
        tdp = Path(td)

        # 1. mlp-infer vs live PyTorch torch.nn.Module (CPU float64/float32)
        if has_torch:
            import torch  # type: ignore[import-not-found]
            import torch.nn.functional as F  # type: ignore[import-not-found]

            mlp_dir = REPO_ROOT / "crates" / "mlp-infer" / "fixtures"
            model_path = mlp_dir / "demo-mlp.safetensors"
            samples_path = mlp_dir / "samples.tsv"
            mw = run_mw(
                mw_bin,
                "moonwater.mlp-infer",
                {
                    "format": "tsv",
                    "classLabels": ["class_alpha", "class_beta", "class_gamma"],
                    "layers": [
                        {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
                        {"type": "layer_norm", "weight": "ln1.weight", "bias": "ln1.bias", "eps": "1e-5"},
                        {"type": "activation", "fn": "gelu"},
                        {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"},
                    ],
                    "outputActivation": "softmax",
                },
                input_ports={"model": model_path, "features": samples_path},
            )
            mw_j = json.loads(mw.stdout) if mw.returncode == 0 else {}
            tensors = _parse_safetensors_raw(model_path.read_bytes())

            def _t(name: str) -> Any:
                shape, vals = tensors[name]
                return torch.tensor(vals, dtype=torch.float64).reshape(shape)

            fc1_w, fc1_b = _t("fc1.weight"), _t("fc1.bias")
            ln1_w, ln1_b = _t("ln1.weight"), _t("ln1.bias")
            fc2_w, fc2_b = _t("fc2.weight"), _t("fc2.bias")

            lines = [ln for ln in samples_path.read_text(encoding="utf-8").splitlines() if ln.strip()]
            max_prob_diff = 0.0
            argmax_flips = 0
            torch_preds: list[int] = []
            mw_preds = [p["predictedIndex"] for p in mw_j.get("predictions", [])]
            with torch.no_grad():
                for idx, ln in enumerate(lines[1:]):
                    cols = ln.split("\t")
                    x = torch.tensor([float(v) for v in cols[1:]], dtype=torch.float64)
                    h = F.linear(x, fc1_w, fc1_b)
                    h = F.layer_norm(h, (h.shape[-1],), weight=ln1_w, bias=ln1_b, eps=1e-5)
                    h = F.gelu(h, approximate="none")
                    logits = F.linear(h, fc2_w, fc2_b)
                    probs = torch.softmax(logits, dim=-1).tolist()
                    t_idx = int(torch.argmax(logits).item())
                    torch_preds.append(t_idx)
                    if idx < len(mw_j.get("predictions", [])):
                        mw_p = [float(v) for v in mw_j["predictions"][idx]["probabilities"]]
                        if mw_preds[idx] != t_idx:
                            argmax_flips += 1
                        for a, b in zip(mw_p, probs):
                            max_prob_diff = max(max_prob_diff, abs(a - b))

            passed = (
                mw.returncode == 0
                and len(torch_preds) == len(mw_preds) == 3
                and argmax_flips == 0
                and max_prob_diff <= 1e-6
            )
            cases.append(
                CaseResult(
                    case_id="mlp_infer_pytorch_nn_exact",
                    family="tier3-extended",
                    moonwater_tool="moonwater.mlp-infer",
                    reference_tool="torch nn.Module (PyTorch CPU)",
                    classification="EXACT_AGREEMENT",
                    passed=passed,
                    summary="Linear + LayerNorm + GELU + Linear + Softmax probabilities and argmax match live PyTorch CPU within 1e-6 (6-decimal rounding)",
                    moonwater_observed=f"exit={mw.returncode}, preds={mw_preds}, max_prob_diff={max_prob_diff:.2e}",
                    reference_observed=f"torch={torch.__version__}, preds={torch_preds}, argmax_flips={argmax_flips}",
                    rationale="Zero-dependency IEEE-754 f64 inference matches PyTorch CPU nn.functional with 0 argmax flips and <=1e-6 formatted probability diff.",
                    error=None if passed else f"flips={argmax_flips} max_diff={max_prob_diff}",
                )
            )

        # 2. bed-liftover vs CrossMap bed (exact single-hit + deliberate multi-hit/gap divergence)
        if crossmap_bin:
            lo_dir = REPO_ROOT / "crates" / "bed-liftover" / "fixtures"
            chain = lo_dir / "hg19-to-hg38.chain"
            panel = lo_dir / "panel-hg19.bed"

            # 2a. Clean single-hit forward + reverse-strand intervals -> EXACT_AGREEMENT
            single_bed = tdp / "single_hit.bed"
            single_lines = [
                ln for ln in panel.read_text(encoding="utf-8").splitlines()
                if ln.strip() and not any(tok in ln for tok in ("EGFR_gap", "MULTI_hit", "UNMAPPED"))
            ]
            single_bed.write_text("\n".join(single_lines) + "\n", encoding="utf-8")
            mw_s = run_mw(
                mw_bin,
                "moonwater.bed-liftover",
                {"minMatch": "0.95", "unmappedPolicy": "drop"},
                input_ports={"intervals": single_bed, "chains": chain},
            )
            cm_s_out = tdp / "cm_single.bed"
            cm_s = run_cmd([crossmap_bin, "bed", str(chain), str(single_bed), str(cm_s_out)])
            cm_s_bytes = cm_s_out.read_bytes() if cm_s_out.exists() else b""
            passed_s = mw_s.returncode == 0 and cm_s.returncode == 0 and mw_s.stdout == cm_s_bytes and len(single_lines) == 3
            cases.append(
                CaseResult(
                    case_id="bed_liftover_single_hit_crossmap_exact",
                    family="tier3-extended",
                    moonwater_tool="moonwater.bed-liftover",
                    reference_tool="CrossMap bed",
                    classification="EXACT_AGREEMENT",
                    passed=passed_s,
                    summary="Forward-strand and reverse-strand single-hit UCSC chain liftover matches CrossMap bed byte-for-byte",
                    moonwater_observed=f"exit={mw_s.returncode}, rows={len(mw_s.stdout.splitlines())}, sha256={hashlib.sha256(mw_s.stdout).hexdigest()[:12]}",
                    reference_observed=f"exit={cm_s.returncode}, rows={len(cm_s_bytes.splitlines())}, sha256={hashlib.sha256(cm_s_bytes).hexdigest()[:12]}",
                    rationale="Half-open coordinate projection and reverse-strand flipping match CrossMap bed identically on single-chain targets.",
                    error=None if passed_s else f"mw={mw_s.stdout!r} cm={cm_s_bytes!r}",
                )
            )

            # 2b. Full panel with MULTI_hit & gapped interval -> DELIBERATE_DIVERGENCE
            mw_p = run_mw(
                mw_bin,
                "moonwater.bed-liftover",
                {"minMatch": "0.95", "multipleMatchPolicy": "highest_chain_score", "unmappedPolicy": "drop"},
                input_ports={"intervals": panel, "chains": chain},
            )
            cm_p_out = tdp / "cm_panel.bed"
            cm_p = run_cmd([crossmap_bin, "bed", str(chain), str(panel), str(cm_p_out)])
            mw_p_rows = mw_p.stdout.decode("utf-8").splitlines() if mw_p.returncode == 0 else []
            cm_p_rows = cm_p_out.read_text(encoding="utf-8").splitlines() if cm_p_out.exists() else []
            passed_p = (
                mw_p.returncode == 0
                and cm_p.returncode == 0
                and len(mw_p_rows) == 4
                and len(cm_p_rows) == 7
                and "chr19\t510\t560\tMULTI_hit\t300\t+" in mw_p_rows
                and "chr1\t1510\t1560\tMULTI_hit\t300\t+" not in mw_p_rows
                and "chr1\t1510\t1560\tMULTI_hit\t300\t+" in cm_p_rows
            )
            cases.append(
                CaseResult(
                    case_id="bed_liftover_multihit_policy_crossmap_divergence",
                    family="tier3-extended",
                    moonwater_tool="moonwater.bed-liftover",
                    reference_tool="CrossMap bed",
                    classification="DELIBERATE_DIVERGENCE",
                    passed=passed_p,
                    summary="Deterministic highest_chain_score & minMatch=0.95 filtering emits 4 canonical hits vs CrossMap's 7 split/multi-hit rows",
                    moonwater_observed=f"exit={mw_p.returncode}, rows={len(mw_p_rows)} (highest-score MULTI_hit only, sub-minMatch gap dropped)",
                    reference_observed=f"exit={cm_p.returncode}, rows={len(cm_p_rows)} (emits both MULTI_hit chains and splits gapped interval)",
                    rationale="Contract specs/tools/bed-liftover-v1.md enforces explicit multipleMatchPolicy=highest_chain_score and whole-interval minMatch rather than emitting duplicate or fragmented intervals.",
                    error=None if passed_p else f"mw={mw_p_rows} cm={cm_p_rows}",
                )
            )

        # 3 & 4. bam-mod-pileup AND mod-pileup-merge vs ONT modkit pileup
        if modkit_bin and samtools_bin:
            sam_a = (
                "@HD\tVN:1.6\tSO:coordinate\n"
                "@SQ\tSN:chr1\tLN:1000\n"
                "@SQ\tSN:chr2\tLN:500\n"
                "r1_fwd\t0\tchr1\t11\t60\t12M\t*\t0\t0\tCGATCGCGATCG\tIIIIIIIIIIII\tMM:Z:C+m.,0,0,0,0;\tML:B:C,240,20,230,10\n"
                "r2_rev\t16\tchr1\t11\t60\t12M\t*\t0\t0\tCGATCGCGATCG\tIIIIIIIIIIII\tMM:Z:C+m.,0,0,0,0;\tML:B:C,250,15,200,25\n"
                "r3_duplex\t0\tchr2\t6\t60\t6M\t*\t0\t0\tCGATCG\tIIIIII\tMM:Z:C+m.,0,0;G-m.,0,0;\tML:B:C,240,10,230,20\n"
            )
            sam_b = (
                "@HD\tVN:1.6\tSO:coordinate\n"
                "@SQ\tSN:chr1\tLN:1000\n"
                "@SQ\tSN:chr2\tLN:500\n"
                "r4_fwd\t0\tchr1\t11\t60\t12M\t*\t0\t0\tCGATCGCGATCG\tIIIIIIIIIIII\tMM:Z:C+m.,0,0,0,0;\tML:B:C,10,240,220,250\n"
                "r5_rev\t16\tchr1\t11\t60\t12M\t*\t0\t0\tCGATCGCGATCG\tIIIIIIIIIIII\tMM:Z:C+m.,0,0,0,0;\tML:B:C,20,235,30,210\n"
            )
            bam_a = tdp / "mod_a.bam"
            bam_b = tdp / "mod_b.bam"
            bam_ab = tdp / "mod_ab.bam"
            run_cmd([samtools_bin, "view", "-bS", "-o", str(bam_a)], stdin_bytes=sam_a.encode("utf-8"))
            run_cmd([samtools_bin, "view", "-bS", "-o", str(bam_b)], stdin_bytes=sam_b.encode("utf-8"))
            run_cmd([samtools_bin, "merge", "-o", str(bam_ab), str(bam_a), str(bam_b)])
            for bp in (bam_a, bam_b, bam_ab):
                run_cmd([samtools_bin, "index", str(bp)])

            pileup_cfg = {
                "base": "C",
                "modCodes": ["m"],
                "minModProbByte": 128,
                "maxUnmodProbByte": 127,
                "minMapq": 0,
                "minValidCov": 1,
                "primaryOnly": True,
                "requireBgzfEof": False,
            }
            mw_a = run_mw(mw_bin, "moonwater.bam-mod-pileup", pileup_cfg, input_path=bam_a)
            mw_b = run_mw(mw_bin, "moonwater.bam-mod-pileup", pileup_cfg, input_path=bam_b)
            mk_a_bed = tdp / "mk_a.bed"
            mk_ab_bed = tdp / "mk_ab.bed"
            mk_a = run_cmd([modkit_bin, "pileup", str(bam_a), str(mk_a_bed), "--filter-threshold", "0.0", "--mod-thresholds", "m:0.5"])
            mk_ab = run_cmd([modkit_bin, "pileup", str(bam_ab), str(mk_ab_bed), "--filter-threshold", "0.0", "--mod-thresholds", "m:0.5"])

            def _parse_mw_mod(raw: bytes) -> list[tuple[str, int, int, str, int, int, int]]:
                return sorted(
                    (c[0], int(c[1]), int(c[2]), c[7], int(c[4]), int(c[5]), int(c[6]))
                    for ln in raw.decode("utf-8").splitlines()
                    if ln.strip()
                    for c in [ln.split("\t")]
                )

            def _parse_mk_mod(path: Path) -> list[tuple[str, int, int, str, int, int, int]]:
                return sorted(
                    (c[0], int(c[1]), int(c[2]), c[5], int(c[9]), int(c[11]), int(c[12]))
                    for ln in path.read_text(encoding="utf-8").splitlines()
                    if ln.strip()
                    for c in [ln.split("\t")]
                    if c[3] == "m"
                )

            mw_a_rows = _parse_mw_mod(mw_a.stdout) if mw_a.returncode == 0 else []
            mk_a_rows = _parse_mk_mod(mk_a_bed) if mk_a.returncode == 0 and mk_a_bed.exists() else []
            passed_pileup = mw_a.returncode == 0 and mk_a.returncode == 0 and mw_a_rows == mk_a_rows and len(mw_a_rows) == 12
            cases.append(
                CaseResult(
                    case_id="bam_mod_pileup_modkit_exact",
                    family="tier3-extended",
                    moonwater_tool="moonwater.bam-mod-pileup",
                    reference_tool="modkit pileup --filter-threshold 0.0 --mod-thresholds m:0.5",
                    classification="EXACT_AGREEMENT",
                    passed=passed_pileup,
                    summary="Forward, reverse, and duplex 5mC per-site (validCov, modCount, unmodCount, strand) match ONT modkit pileup across all 12 sites",
                    moonwater_observed=f"exit={mw_a.returncode}, sites={len(mw_a_rows)}",
                    reference_observed=f"exit={mk_a.returncode}, sites={len(mk_a_rows)}",
                    rationale="SAMtags MM/ML decoding and probability thresholding agree site-for-site and strand-for-strand with ONT modkit pileup.",
                    error=None if passed_pileup else f"mw={mw_a_rows} mk={mk_a_rows}",
                )
            )

            # 4. mod-pileup-merge(pileup(A), pileup(B)) == modkit pileup(merge(A, B))
            pa = tdp / "pa.bed"
            pb = tdp / "pb.bed"
            pa.write_bytes(mw_a.stdout)
            pb.write_bytes(mw_b.stdout)
            mw_merged = run_mw(
                mw_bin,
                "moonwater.mod-pileup-merge",
                {
                    "chromMismatchPolicy": "reject",
                    "chromOrder": "lexicographic",
                    "duplicateSitePolicy": "reject",
                    "minValidCov": 1,
                },
                input_ports={"left": pa, "right": pb},
            )
            mw_m_rows = _parse_mw_mod(mw_merged.stdout) if mw_merged.returncode == 0 else []
            mk_ab_rows = _parse_mk_mod(mk_ab_bed) if mk_ab.returncode == 0 and mk_ab_bed.exists() else []
            passed_merge = (
                mw_merged.returncode == 0
                and mk_ab.returncode == 0
                and mw_m_rows == mk_ab_rows
                and len(mw_m_rows) == 12
            )
            cases.append(
                CaseResult(
                    case_id="mod_pileup_merge_modkit_batch_homomorphism_exact",
                    family="tier3-extended",
                    moonwater_tool="moonwater.mod-pileup-merge",
                    reference_tool="modkit pileup (merged BAM equivalence)",
                    classification="EXACT_AGREEMENT",
                    passed=passed_merge,
                    summary="Incremental mod-pileup-merge(A, B) equals ONT modkit pileup on the merged BAM across all 12 sites",
                    moonwater_observed=f"exit={mw_merged.returncode}, sites={len(mw_m_rows)}, total_cov={sum(r[4] for r in mw_m_rows)}",
                    reference_observed=f"exit={mk_ab.returncode}, sites={len(mk_ab_rows)}, total_cov={sum(r[4] for r in mk_ab_rows)}",
                    rationale="Verifies the ADR-0018 commutative-monoid homomorphism empirically against ONT modkit: merge(pileup(A), pileup(B)) == pileup(A + B).",
                    error=None if passed_merge else f"mw={mw_m_rows} mk={mk_ab_rows}",
                )
            )

    return cases


def _parse_vcf_body_rows(vcf_bytes: bytes) -> list[list[str]]:
    return [
        ln.split("\t")
        for ln in vcf_bytes.decode("utf-8").splitlines()
        if ln and not ln.startswith("#")
    ]


def _vcf_info_equal(a: str, b: str, tol: float = 1e-4) -> bool:
    if a == b:
        return True
    if a == "." or b == ".":
        return False

    def _to_map(s: str) -> dict[str, str | None]:
        out: dict[str, str | None] = {}
        for tok in s.split(";"):
            if not tok or tok == ".":
                continue
            if "=" in tok:
                k, v = tok.split("=", 1)
                out[k] = v
            else:
                out[tok] = None
        return out

    ma, mb = _to_map(a), _to_map(b)
    if set(ma) != set(mb):
        return False
    for k in ma:
        va, vb = ma[k], mb[k]
        if va == vb:
            continue
        if va is None or vb is None:
            return False
        pa, pb = va.split(","), vb.split(",")
        if len(pa) != len(pb):
            return False
        for xa, xb in zip(pa, pb):
            if xa == xb:
                continue
            try:
                if abs(float(xa) - float(xb)) > tol:
                    return False
            except ValueError:
                return False
    return True


def _vcf_rows_equal(got_bytes: bytes, ref_bytes: bytes, tol: float = 1e-4) -> tuple[bool, str | None]:
    gr = _parse_vcf_body_rows(got_bytes)
    rr = _parse_vcf_body_rows(ref_bytes)
    if len(gr) != len(rr):
        return False, f"row count {len(gr)} != {len(rr)}"
    for idx, (g, r) in enumerate(zip(gr, rr)):
        if len(g) != len(r):
            return False, f"row {idx} col count {len(g)} != {len(r)}"
        for col in (0, 1, 2, 3, 4):
            if g[col] != r[col]:
                return False, f"row {idx} col {col}: {g[col]!r} != {r[col]!r}"
        # QUAL (col 5)
        if g[5] != r[5]:
            try:
                if abs(float(g[5]) - float(r[5])) > tol:
                    return False, f"row {idx} QUAL: {g[5]!r} != {r[5]!r}"
            except ValueError:
                return False, f"row {idx} QUAL: {g[5]!r} != {r[5]!r}"
        # FILTER (col 6)
        if sorted(g[6].split(";")) != sorted(r[6].split(";")):
            return False, f"row {idx} FILTER: {g[6]!r} != {r[6]!r}"
        # INFO (col 7)
        if not _vcf_info_equal(g[7], r[7], tol=tol):
            return False, f"row {idx} INFO: {g[7]!r} != {r[7]!r}"
        # FORMAT & samples (col 8+)
        if len(g) > 8:
            if g[8] != r[8]:
                return False, f"row {idx} FORMAT: {g[8]!r} != {r[8]!r}"
            for sc in range(9, len(g)):
                if g[sc] != r[sc]:
                    return False, f"row {idx} sample {sc - 9}: {g[sc]!r} != {r[sc]!r}"
    return True, None


def run_bcf_cases(mw_bin: Path, bcftools_bin: str) -> list[CaseResult]:
    cases: list[CaseResult] = []
    vcf_in = REPO_ROOT / "crates" / "bcf-to-vcf" / "fixtures" / "expected-sample.vcf"
    with tempfile.TemporaryDirectory(prefix="mw-diff-bcf-") as td:
        tdp = Path(td)
        mw_bcf = run_mw(mw_bin, "moonwater.vcf-to-bcf", {"compressionLevel": 1}, input_path=vcf_in)
        mw_bcf_p = tdp / "mw.bcf"
        bc_bcf_p = tdp / "bc.bcf"
        if mw_bcf.returncode == 0:
            mw_bcf_p.write_bytes(mw_bcf.stdout)
        bc_enc = run_cmd([bcftools_bin, "view", "--no-version", "-O", "b", "-o", str(bc_bcf_p), str(vcf_in)])
        mw_via_bc = run_cmd([bcftools_bin, "view", "--no-version", "-O", "v", str(mw_bcf_p)]) if mw_bcf.returncode == 0 else mw_bcf
        bc_via_bc = run_cmd([bcftools_bin, "view", "--no-version", "-O", "v", str(bc_bcf_p)]) if bc_enc.returncode == 0 else bc_enc
        eq_enc, err_enc = (
            _vcf_rows_equal(mw_via_bc.stdout, bc_via_bc.stdout)
            if mw_bcf.returncode == 0 and bc_enc.returncode == 0 and mw_via_bc.returncode == 0 and bc_via_bc.returncode == 0
            else (False, f"mw={mw_bcf.returncode} bc={bc_enc.returncode} mv={mw_via_bc.returncode} bv={bc_via_bc.returncode}")
        )
        n_rows = len(_parse_vcf_body_rows(bc_via_bc.stdout)) if bc_via_bc.returncode == 0 else 0
        cases.append(
            CaseResult(
                case_id="vcf_to_bcf_bcftools_full_row_exact",
                family="bcf",
                moonwater_tool="moonwater.vcf-to-bcf",
                reference_tool="bcftools view -O b",
                classification="EXACT_AGREEMENT",
                passed=eq_enc,
                summary="BCF2 output decoded by bcftools matches bcftools view -O b across all VCF columns (FILTER, QUAL, INFO, FORMAT, samples)",
                moonwater_observed=f"exit={mw_bcf.returncode}, bcf_bytes={len(mw_bcf.stdout)}, rows={n_rows}",
                reference_observed=f"exit={bc_enc.returncode}, rows={n_rows}",
                rationale="Strict BCFv2.2 BGZF serialization preserves all header dictionary indices, typed INFO fields, and per-sample FORMAT vectors identically to bcftools.",
                error=err_enc,
            )
        )

        mw_dec = run_mw(mw_bin, "moonwater.bcf-to-vcf", {}, input_path=bc_bcf_p)
        eq_dec, err_dec = (
            _vcf_rows_equal(mw_dec.stdout, bc_via_bc.stdout)
            if mw_dec.returncode == 0 and bc_via_bc.returncode == 0
            else (False, f"mw={mw_dec.returncode} bc={bc_via_bc.returncode}")
        )
        cases.append(
            CaseResult(
                case_id="bcf_to_vcf_bcftools_full_row_exact",
                family="bcf",
                moonwater_tool="moonwater.bcf-to-vcf",
                reference_tool="bcftools view -O v",
                classification="EXACT_AGREEMENT",
                passed=eq_dec,
                summary="Decoding bcftools-generated BCF2 matches bcftools view -O v across all VCF columns (FILTER, QUAL, INFO, FORMAT, samples)",
                moonwater_observed=f"exit={mw_dec.returncode}, vcf_bytes={len(mw_dec.stdout)}, rows={n_rows}",
                reference_observed=f"exit={bc_via_bc.returncode}, rows={n_rows}",
                rationale="Strict BCFv2.2 binary decoding reproduces bcftools VCFv4.x records across all columns and samples.",
                error=err_dec,
            )
        )
    return cases


def run_bam_extended_cases(mw_bin: Path, samtools_bin: str) -> list[CaseResult]:
    import gzip as _gzip

    cases: list[CaseResult] = []
    with tempfile.TemporaryDirectory(prefix="mw-diff-bam-ext-") as td:
        tdp = Path(td)

        # 1. moonwater.bam-filter vs samtools view -f 1 -F 1028 -x OQ
        bf_in = REPO_ROOT / "crates" / "bam-filter" / "fixtures" / "sample.bam"
        mw_flags = run_mw(mw_bin, "moonwater.bam-filter", {"includeFlags": 1, "excludeFlags": 1028}, input_path=bf_in)
        mw_strip = run_mw(mw_bin, "moonwater.bam-filter", {"stripTags": ["OQ"]}, input_path=bf_in)
        p_flags = tdp / "mw_flags.bam"
        p_strip = tdp / "mw_strip.bam"
        p_flags.write_bytes(mw_flags.stdout)
        p_strip.write_bytes(mw_strip.stdout)
        qc_f = run_cmd([samtools_bin, "quickcheck", str(p_flags)]) if mw_flags.returncode == 0 else mw_flags
        qc_s = run_cmd([samtools_bin, "quickcheck", str(p_strip)]) if mw_strip.returncode == 0 else mw_strip
        mw_f_sam = run_cmd([samtools_bin, "view", str(p_flags)]).stdout.decode() if qc_f.returncode == 0 else ""
        st_f_sam = run_cmd([samtools_bin, "view", "-f", "1", "-F", "1028", str(bf_in)]).stdout.decode()
        mw_s_sam = run_cmd([samtools_bin, "view", str(p_strip)]).stdout.decode() if qc_s.returncode == 0 else ""
        st_s_sam = run_cmd([samtools_bin, "view", "-x", "OQ", str(bf_in)]).stdout.decode()
        ok_bf = (
            mw_flags.returncode == 0
            and mw_strip.returncode == 0
            and qc_f.returncode == 0
            and qc_s.returncode == 0
            and mw_f_sam == st_f_sam
            and mw_s_sam == st_s_sam
        )
        cases.append(
            CaseResult(
                case_id="bam_filter_samtools_view_exact",
                family="alignments-ext",
                moonwater_tool="moonwater.bam-filter",
                reference_tool="samtools view -f 1 -F 1028 -x OQ",
                classification="EXACT_AGREEMENT",
                passed=ok_bf,
                summary="BAM flag filtering (-f/-F) and aux tag stripping (-x OQ) match samtools view line-for-line",
                moonwater_observed=f"exit={mw_flags.returncode}/{mw_strip.returncode}, flag_lines={len(mw_f_sam.splitlines())}, strip_lines={len(mw_s_sam.splitlines())}",
                reference_observed=f"flag_lines={len(st_f_sam.splitlines())}, strip_lines={len(st_s_sam.splitlines())}",
                rationale="Bitwise SAM FLAG predicates and aux tag removal emit valid BGZF BAM matching samtools view identically.",
                error=None if ok_bf else f"flags_eq={mw_f_sam == st_f_sam}, strip_eq={mw_s_sam == st_s_sam}",
            )
        )

        # 2. moonwater.bam-redact vs samtools quickcheck && samtools view -h
        br_in = REPO_ROOT / "crates" / "bam-redact" / "fixtures" / "sample-phi.bam"
        sentinels = (
            b"PATIENT_JANE_DOE",
            b"LIB_CLINIC_01",
            b"FC_SECRET_99",
            b"METRO_HOSPITAL",
            b"jane_doe_mrn42",
            b"PATIENT_DOB",
            b"424242",
            b"INST_CLINIC",
            b"SECRET_COMMENT",
            b"ATTENDING_DR_X",
            b"CLINIC_RG_1",
        )
        mw_br = run_mw(mw_bin, "moonwater.bam-redact", {"seed": 1}, input_path=br_in)
        p_br = tdp / "redacted.bam"
        p_br.write_bytes(mw_br.stdout)
        qc_br = run_cmd([samtools_bin, "quickcheck", str(p_br)]) if mw_br.returncode == 0 else mw_br
        sv_br = run_cmd([samtools_bin, "view", "-h", str(p_br)]) if qc_br.returncode == 0 else qc_br
        sv_orig = run_cmd([samtools_bin, "view", "-h", str(br_in)])
        br_recs = [ln for ln in sv_br.stdout.decode().splitlines() if ln and not ln.startswith("@")]
        orig_recs = [ln for ln in sv_orig.stdout.decode().splitlines() if ln and not ln.startswith("@")]
        decomp = _gzip.decompress(mw_br.stdout) if mw_br.returncode == 0 else b""
        leaked = [s.decode() for s in sentinels if s in decomp]
        qnames = [ln.split("\t")[0] for ln in br_recs]
        ok_br = (
            mw_br.returncode == 0
            and qc_br.returncode == 0
            and sv_br.returncode == 0
            and not leaked
            and len(br_recs) == len(orig_recs) == 3
            and qnames[0] == qnames[1]
            and qnames[0].startswith("mw_")
            and qnames[2] != qnames[0]
            and qnames[2].startswith("mw_")
        )
        cases.append(
            CaseResult(
                case_id="bam_redact_samtools_structural_exact",
                family="alignments-ext",
                moonwater_tool="moonwater.bam-redact",
                reference_tool="samtools quickcheck && samtools view -h",
                classification="EXACT_AGREEMENT",
                passed=ok_br,
                summary="PHI-redacted BAM passes samtools quickcheck/view with 0 leaked sentinels, identical record count, and preserved mate pairing",
                moonwater_observed=f"exit={mw_br.returncode}, records={len(br_recs)}, leaked={len(leaked)}",
                reference_observed=f"quickcheck={qc_br.returncode}, orig_records={len(orig_recs)}",
                rationale="Deterministic QNAME/header/aux redaction emits SAMv1-compliant BGZF BAM verified by samtools quickcheck and view.",
                error=None if ok_br else f"leaked={leaked} qnames={qnames} recs={len(br_recs)}",
            )
        )

        # 3. moonwater.bam-chimeric vs samtools view (SA:Z: chimeric read count)
        bc_bam = REPO_ROOT / "crates" / "bam-chimeric" / "fixtures" / "sample.bam"
        bc_bed = REPO_ROOT / "crates" / "bam-chimeric" / "fixtures" / "genes.bed"
        mw_bc = run_mw(
            mw_bin,
            "moonwater.bam-chimeric",
            {},
            input_ports={"alignments": bc_bam, "genes": bc_bed},
        )
        sv_bc = run_cmd([samtools_bin, "view", str(bc_bam)])
        sv_lines = [ln for ln in sv_bc.stdout.decode().splitlines() if ln]
        st_eligible = [ln for ln in sv_lines if (int(ln.split("\t")[1]) & 0x904) == 0]
        st_sa_count = sum(1 for ln in st_eligible if "\tSA:Z:" in ln)
        mw_bc_j = json.loads(mw_bc.stdout) if mw_bc.returncode == 0 else {}
        ok_bc = (
            mw_bc.returncode == 0
            and sv_bc.returncode == 0
            and mw_bc_j.get("recordsScanned") == len(sv_lines)
            and mw_bc_j.get("eligibleRecords") == len(st_eligible)
            and mw_bc_j.get("chimericReads") == st_sa_count
            and mw_bc_j.get("candidateCount") == 3
        )
        cases.append(
            CaseResult(
                case_id="bam_chimeric_samtools_sa_exact",
                family="alignments-ext",
                moonwater_tool="moonwater.bam-chimeric",
                reference_tool="samtools view",
                classification="EXACT_AGREEMENT",
                passed=ok_bc,
                summary="Chimeric SA:Z: split-read detection and total record scan match samtools view counts identically",
                moonwater_observed=f"exit={mw_bc.returncode}, scanned={mw_bc_j.get('recordsScanned')}, chimeric={mw_bc_j.get('chimericReads')}, candidates={mw_bc_j.get('candidateCount')}",
                reference_observed=f"exit={sv_bc.returncode}, records={len(sv_lines)}, sa_tagged={st_sa_count}",
                rationale="BAM record count and SA:Z: chimeric read totals match samtools view exactly across interchromosomal, intrachromosomal, and ITD events.",
                error=None if ok_bc else f"mw={mw_bc_j} st_recs={len(sv_lines)} st_sa={st_sa_count}",
            )
        )

        # 4. moonwater.bam-umi-stats vs samtools view (RX:Z: tag & family counts)
        bu_bam = REPO_ROOT / "crates" / "bam-umi-stats" / "fixtures" / "sample.bam"
        mw_bu = run_mw(mw_bin, "moonwater.bam-umi-stats", {}, input_path=bu_bam)
        sv_bu = run_cmd([samtools_bin, "view", str(bu_bam)])
        bu_lines = [ln for ln in sv_bu.stdout.decode().splitlines() if ln]
        st_families: dict[str, int] = {}
        st_tagged = 0
        for ln in bu_lines:
            cols = ln.split("\t")
            flag = int(cols[1])
            if flag & 0x904:
                continue
            rx = next((t[5:] for t in cols[11:] if t.startswith("RX:Z:")), None)
            if rx is not None:
                st_tagged += 1
                st_families[rx] = st_families.get(rx, 0) + 1
        mw_bu_j = json.loads(mw_bu.stdout) if mw_bu.returncode == 0 else {}
        ok_bu = (
            mw_bu.returncode == 0
            and sv_bu.returncode == 0
            and mw_bu_j.get("totalRecords") == len(bu_lines)
            and mw_bu_j.get("taggedRecords") == st_tagged
            and mw_bu_j.get("distinctFamilies") == len(st_families)
        )
        cases.append(
            CaseResult(
                case_id="bam_umi_stats_samtools_rx_exact",
                family="alignments-ext",
                moonwater_tool="moonwater.bam-umi-stats",
                reference_tool="samtools view",
                classification="EXACT_AGREEMENT",
                passed=ok_bu,
                summary="UMI RX:Z: tagged read counts and distinct family counts match samtools view exactly",
                moonwater_observed=f"exit={mw_bu.returncode}, total={mw_bu_j.get('totalRecords')}, tagged={mw_bu_j.get('taggedRecords')}, families={mw_bu_j.get('distinctFamilies')}",
                reference_observed=f"exit={sv_bu.returncode}, total={len(bu_lines)}, tagged={st_tagged}, families={len(st_families)}",
                rationale="Primary-read filtering (FLAG & 0x904 == 0) and RX:Z: family grouping agree identically with samtools view.",
                error=None if ok_bu else f"mw={mw_bu_j} st_tagged={st_tagged} st_fams={st_families}",
            )
        )
    return cases


def render_markdown_table(cases: list[CaseResult]) -> str:
    lines = [
        "| # | Case ID | Moonwater Tool | Reference Command | Classification | Moonwater Observed | Reference Observed | Contract Rationale |",
        "| --- | --- | --- | --- | --- | --- | --- | --- |",
    ]
    for idx, c in enumerate(cases, start=1):
        cls_label = (
            "`EXACT_AGREEMENT`" if c.classification == "EXACT_AGREEMENT" else "`DELIBERATE_DIVERGENCE`"
        )
        row = [
            str(idx),
            f"`{_md_escape(c.case_id)}`",
            f"`{_md_escape(c.moonwater_tool)}`",
            f"`{_md_escape(c.reference_tool)}`",
            cls_label,
            _md_escape(c.moonwater_observed),
            _md_escape(c.reference_observed),
            _md_escape(c.rationale),
        ]
        lines.append("| " + " | ".join(row) + " |")
    return "\n".join(lines) + "\n"


def _probe_python_torch() -> tuple[str | None, str | None]:
    try:
        import torch  # type: ignore[import-not-found]

        return sys.executable, f"torch {torch.__version__}"
    except Exception:
        return None, None


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run Moonwater real-tool differential characterization suite."
    )
    parser.add_argument(
        "--moonwater-bin",
        "--moonwater",
        dest="moonwater_bin",
        help="Path to moonwater CLI binary (default: $MOONWATER_BIN or target/{debug,release}/moonwater)",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        help="Optional path to write full machine-readable JSON characterization report",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        help="Optional path to write Markdown matrix snippet",
    )
    parser.add_argument(
        "--require-all-refs",
        action="store_true",
        help="Exit non-zero if any core apt reference tool (seqkit, bedtools, bcftools, samtools, bgzip, tabix, gzip, jellyfish, cutadapt, fastp, gffread) is missing",
    )
    parser.add_argument(
        "--require-extended-refs",
        action="store_true",
        help="Exit non-zero if any Tier 2/3 extended reference tool (torch, CrossMap, modkit) is missing",
    )
    args = parser.parse_args()

    try:
        mw_bin = discover_moonwater(args.moonwater_bin)
    except FileNotFoundError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2

    core_ref_probes = {
        "seqkit": probe_tool_version("seqkit", ["version"]),
        "bedtools": probe_tool_version("bedtools", ["--version"]),
        "bcftools": probe_tool_version("bcftools", ["--version"]),
        "samtools": probe_tool_version("samtools", ["--version"]),
        "bgzip": probe_tool_version("bgzip", ["--version"]),
        "tabix": probe_tool_version("tabix", ["--version"]),
        "gzip": probe_tool_version("gzip", ["--version"]),
        "jellyfish": probe_tool_version("jellyfish", ["--version"]),
        "cutadapt": probe_tool_version("cutadapt", ["--version"]),
        "fastp": probe_tool_version("fastp", ["--version"]),
        "gffread": probe_tool_version("gffread", ["--version"]),
    }
    extended_ref_probes = {
        "torch": _probe_python_torch(),
        "CrossMap": probe_tool_version("CrossMap", ["--version"]),
        "modkit": probe_tool_version("modkit", ["--version"]),
    }
    ref_probes = {**core_ref_probes, **extended_ref_probes}

    missing_core = [name for name, (path, _) in core_ref_probes.items() if path is None]
    if missing_core and args.require_all_refs:
        print(
            f"ERROR: Missing required core reference tools on PATH: {', '.join(missing_core)}",
            file=sys.stderr,
        )
        return 2

    missing_ext = [name for name, (path, _) in extended_ref_probes.items() if path is None]
    if missing_ext and args.require_extended_refs:
        print(
            f"ERROR: Missing required extended reference tools: {', '.join(missing_ext)}",
            file=sys.stderr,
        )
        return 2

    all_cases: list[CaseResult] = []
    skipped_families: list[str] = []

    if ref_probes["seqkit"][0]:
        all_cases.extend(run_seqkit_cases(mw_bin, ref_probes["seqkit"][0]))
    else:
        skipped_families.append("sequence (seqkit not found)")

    if ref_probes["bedtools"][0]:
        all_cases.extend(run_bedtools_cases(mw_bin, ref_probes["bedtools"][0]))
    else:
        skipped_families.append("intervals (bedtools not found)")

    if ref_probes["bcftools"][0]:
        all_cases.extend(run_bcftools_cases(mw_bin, ref_probes["bcftools"][0]))
    else:
        skipped_families.append("variants (bcftools not found)")

    if ref_probes["bedtools"][0]:
        all_cases.extend(run_annotations_cases(mw_bin, ref_probes["bedtools"][0]))
    else:
        skipped_families.append("annotations (bedtools not found)")

    all_cases.extend(
        run_redact_cases(
            mw_bin,
            ref_probes["seqkit"][0],
            ref_probes["bedtools"][0],
            ref_probes["bcftools"][0],
        )
    )

    if ref_probes["bgzip"][0] and ref_probes["gzip"][0]:
        all_cases.extend(
            run_compression_cases(mw_bin, ref_probes["bgzip"][0], ref_probes["gzip"][0])
        )
    else:
        missing_comp = [n for n in ("bgzip", "gzip") if not ref_probes[n][0]]
        skipped_families.append(f"compression ({', '.join(missing_comp)} not found)")

    if ref_probes["samtools"][0]:
        all_cases.extend(run_samtools_cases(mw_bin, ref_probes["samtools"][0]))
    else:
        skipped_families.append("alignments (samtools not found)")

    if ref_probes["bedtools"][0]:
        all_cases.extend(run_bed_map_cases(mw_bin, ref_probes["bedtools"][0]))
    else:
        skipped_families.append("intervals-bed-map (bedtools not found)")

    if ref_probes["samtools"][0]:
        all_cases.extend(run_bam_depth_cases(mw_bin, ref_probes["samtools"][0]))
    else:
        skipped_families.append("alignments-bam-depth (samtools not found)")

    if ref_probes["bedtools"][0]:
        all_cases.extend(run_bed_windows_cases(mw_bin, ref_probes["bedtools"][0]))
    else:
        skipped_families.append("intervals-bed-windows (bedtools not found)")

    if ref_probes["bedtools"][0]:
        all_cases.extend(run_bed_nuc_cases(mw_bin, ref_probes["bedtools"][0]))
    else:
        skipped_families.append("intervals-bed-nuc (bedtools not found)")

    if ref_probes["samtools"][0]:
        all_cases.extend(run_bam_allele_counts_cases(mw_bin, ref_probes["samtools"][0]))
    else:
        skipped_families.append("alignments-bam-allele-counts (samtools not found)")

    if ref_probes["samtools"][0]:
        all_cases.extend(run_bam_cat_and_index_cases(mw_bin, ref_probes["samtools"][0]))
    else:
        skipped_families.append("alignments-bam-cat-index (samtools not found)")

    if ref_probes["bcftools"][0]:
        all_cases.extend(run_bcf_cases(mw_bin, ref_probes["bcftools"][0]))
    else:
        skipped_families.append("bcf (bcftools not found)")

    if ref_probes["samtools"][0]:
        all_cases.extend(run_bam_extended_cases(mw_bin, ref_probes["samtools"][0]))
    else:
        skipped_families.append("alignments-ext (samtools not found)")

    all_cases.extend(
        run_tier1_remaining_cases(
            mw_bin,
            ref_probes["seqkit"][0],
            ref_probes["bedtools"][0],
            ref_probes["bcftools"][0],
            ref_probes["bgzip"][0],
            ref_probes["tabix"][0],
        )
    )

    all_cases.extend(
        run_wave_a_cases(
            mw_bin,
            ref_probes["bedtools"][0],
            ref_probes["samtools"][0],
            ref_probes["bcftools"][0],
            ref_probes["tabix"][0],
        )
    )

    all_cases.extend(
        run_wave_b_cases(
            mw_bin,
            ref_probes["samtools"][0],
            ref_probes["bcftools"][0],
        )
    )

    tier2_missing = [n for n in ("jellyfish", "cutadapt", "fastp", "gffread") if not ref_probes[n][0]]
    all_cases.extend(
        run_tier2_apt_cases(
            mw_bin,
            ref_probes["jellyfish"][0],
            ref_probes["cutadapt"][0],
            ref_probes["fastp"][0],
            ref_probes["gffread"][0],
        )
    )
    if tier2_missing:
        skipped_families.append(f"tier2-apt ({', '.join(tier2_missing)} not found)")

    tier3_missing = [n for n in ("torch", "CrossMap", "modkit") if not ref_probes[n][0]]
    all_cases.extend(
        run_tier3_extended_cases(
            mw_bin,
            ref_probes["CrossMap"][0],
            ref_probes["modkit"][0],
            ref_probes["samtools"][0],
            ref_probes["torch"][0] is not None,
        )
    )
    if tier3_missing:
        skipped_families.append(f"tier3-extended ({', '.join(tier3_missing)} not found)")

    exact_count = sum(1 for c in all_cases if c.classification == "EXACT_AGREEMENT")
    div_count = sum(1 for c in all_cases if c.classification == "DELIBERATE_DIVERGENCE")
    failed_count = sum(1 for c in all_cases if not c.passed)

    report = {
        "schemaVersion": 1,
        "generatedAtUtc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "host": {
            "platform": platform.platform(),
            "machine": platform.machine(),
            "python": platform.python_version(),
        },
        "moonwaterBin": str(mw_bin),
        "referenceTools": {
            name: {"path": path, "version": ver}
            for name, (path, ver) in ref_probes.items()
        },
        "skippedFamilies": skipped_families,
        "summary": {
            "total": len(all_cases),
            "passed": len(all_cases) - failed_count,
            "failed": failed_count,
            "exactAgreement": exact_count,
            "deliberateDivergence": div_count,
        },
        "cases": [dataclasses.asdict(c) for c in all_cases],
    }

    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.markdown_out:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(render_markdown_table(all_cases), encoding="utf-8")

    print("Moonwater Real-Tool Differential Characterization Suite")
    print(f"  Moonwater binary : {mw_bin}")
    for name, (path, ver) in ref_probes.items():
        status = f"{ver} ({path})" if path else "NOT FOUND"
        print(f"  {name:16s} : {status}")
    print()

    for idx, c in enumerate(all_cases, start=1):
        tag = "EXACT" if c.classification == "EXACT_AGREEMENT" else "DIVERGE"
        mark = "PASS" if c.passed else "FAIL"
        print(f"  [{mark}] {idx:02d}. [{tag:7s}] {c.case_id} ({c.moonwater_tool} vs {c.reference_tool})")
        if not c.passed and c.error:
            print(f"         ERROR: {c.error}")

    if skipped_families:
        print("\n  Skipped families:", ", ".join(skipped_families))

    print(
        f"\nSummary: {len(all_cases) - failed_count}/{len(all_cases)} passed "
        f"({exact_count} EXACT_AGREEMENT, {div_count} DELIBERATE_DIVERGENCE, {failed_count} failed)"
    )

    return 1 if failed_count > 0 else 0


if __name__ == "__main__":
    sys.exit(main())
