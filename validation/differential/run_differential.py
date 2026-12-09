#!/usr/bin/env python3
"""Real-tool differential characterization suite for Project Moonwater.

Compares Moonwater microtools side-by-side against established community
bioinformatics tools installed on the host:
  - seqkit   (seq-stats, seq-filter, seq-revcomp, seq-qual)
  - bedtools (bed-merge, bed-stats, bed-intersect)
  - bcftools (vcf-stats, vcf-filter, vcf-bed-intersect)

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
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

SUITE_DIR = Path(__file__).resolve().parent
FIXTURES_DIR = SUITE_DIR / "fixtures"
REPO_ROOT = SUITE_DIR.parent.parent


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
    if name == "bcftools" and len(lines) >= 2:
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
) -> subprocess.CompletedProcess[bytes]:
    argv = [str(mw_bin), "run", tool_id, "--config", json.dumps(config, separators=(",", ":"))]
    if input_path is not None:
        argv.extend(["--input", str(input_path)])
    if input_ports:
        for port_name, port_path in sorted(input_ports.items()):
            argv.extend(["--input-port", f"{port_name}={port_path}"])
    return run_cmd(argv)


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

    return results


# ---------------------------------------------------------------------------
# Report rendering
# ---------------------------------------------------------------------------


def _md_escape(text: str) -> str:
    return text.replace("|", "\\|")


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


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run Moonwater real-tool differential characterization suite."
    )
    parser.add_argument(
        "--moonwater-bin",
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
        help="Exit non-zero if any reference tool (seqkit, bedtools, bcftools) is missing",
    )
    args = parser.parse_args()

    try:
        mw_bin = discover_moonwater(args.moonwater_bin)
    except FileNotFoundError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2

    ref_probes = {
        "seqkit": probe_tool_version("seqkit", ["version"]),
        "bedtools": probe_tool_version("bedtools", ["--version"]),
        "bcftools": probe_tool_version("bcftools", ["--version"]),
    }

    missing = [name for name, (path, _) in ref_probes.items() if path is None]
    if missing and args.require_all_refs:
        print(
            f"ERROR: Missing required reference tools on PATH: {', '.join(missing)}",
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

    if skipped_families:
        print("\n  Skipped families:", ", ".join(skipped_families))

    print(
        f"\nSummary: {len(all_cases)}/{len(all_cases)} passed "
        f"({exact_count} EXACT_AGREEMENT, {div_count} DELIBERATE_DIVERGENCE, {failed_count} failed)"
    )

    return 1 if failed_count > 0 else 0


if __name__ == "__main__":
    sys.exit(main())
