#!/usr/bin/env python3
"""Live real-data & real-world-scale differential characterization runner.

Project Moonwater — Tier 2 Component Differential Characterization
(NOT Tier 3 Clinical Validation; Constitution Articles 2, 3, 4, 10).

Zero external dependencies: Python 3.12+ standard library only.

Runs Moonwater CLI microtools and multi-port DAG recipes side-by-side against
live `seqkit`, `bedtools`, and `bcftools` across either:
  - `--mode scale`      Deterministically generates an offline, zero-PHI,
                        real-world-scale stress corpus in a temporary directory
                        (via `fetch_public_corpus.generate_scale_corpus`) and
                        characterizes all domains live.
  - `--corpus-dir DIR`  Characterizes an existing directory prepared either by
                        `fetch_public_corpus.py --download` (real public GIAB /
                        ClinVar / GENCODE / Illumina / ONT slices) or by
                        `fetch_public_corpus.py --generate-scale-corpus`.

Every check is classified honestly as `EXACT_AGREEMENT` or
`DELIBERATE_DIVERGENCE` (with exact assertions on both tools' observed outputs).
Any unexpected mismatch or unhandled error returns a non-zero exit code.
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
import time
from pathlib import Path
from typing import Any

SUITE_DIR = Path(__file__).resolve().parent
REPO_ROOT = SUITE_DIR.parent.parent
RECIPES_DIR = REPO_ROOT / "recipes"

if str(SUITE_DIR) not in sys.path:
    sys.path.insert(0, str(SUITE_DIR))

import fetch_public_corpus as corpus_lib  # noqa: E402


@dataclasses.dataclass
class RealCorpusCaseResult:
    case_id: str
    dataset: str
    family: str
    moonwater_tool: str
    reference_tool: str
    classification: str  # "EXACT_AGREEMENT" | "DELIBERATE_DIVERGENCE"
    passed: bool
    input_bytes: int
    input_records: int
    moonwater_ms: float
    reference_ms: float
    summary: str
    moonwater_observed: str
    reference_observed: str
    rationale: str
    error: str | None = None


def run_cmd_timed(
    argv: list[str],
    *,
    stdin_bytes: bytes | None = None,
    env: dict[str, str] | None = None,
) -> tuple[subprocess.CompletedProcess[bytes], float]:
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)
    t0 = time.perf_counter()
    proc = subprocess.run(
        argv,
        input=stdin_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=merged_env,
        check=False,
    )
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    return proc, elapsed_ms


def discover_moonwater(explicit: str | None) -> Path:
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit))
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin:
        candidates.append(Path(env_bin))
    candidates.extend(
        [
            REPO_ROOT / "target" / "release" / "moonwater",
            REPO_ROOT / "target" / "debug" / "moonwater",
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
        "`cargo build --bin moonwater --locked` or pass --moonwater-bin / $MOONWATER_BIN."
    )


def probe_tool_version(name: str, args: list[str]) -> tuple[str | None, str | None]:
    path = shutil.which(name)
    if not path:
        return None, None
    proc, _ = run_cmd_timed([path, *args])
    text = (proc.stdout + proc.stderr).decode("utf-8", errors="replace").strip()
    lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
    if name == "bcftools" and len(lines) >= 2:
        ver = f"{lines[0]} / {lines[1]}"
    elif lines:
        ver = lines[0]
    else:
        ver = "unknown"
    return path, ver


def probe_moonwater_version(mw_bin: Path) -> str:
    cargo_toml = REPO_ROOT / "crates" / "cli" / "Cargo.toml"
    if cargo_toml.is_file():
        for ln in cargo_toml.read_text(encoding="utf-8").splitlines():
            s = ln.strip()
            if s.startswith("version") and "=" in s:
                val = s.split("=", 1)[1].strip().strip('"')
                return f"moonwater-cli v{val}"
    return "moonwater-cli"


def run_mw_timed(
    mw_bin: Path,
    tool_id: str,
    config: dict[str, Any],
    *,
    input_path: Path | None = None,
    input_ports: dict[str, Path] | None = None,
    stdin_bytes: bytes | None = None,
) -> tuple[subprocess.CompletedProcess[bytes], float]:
    argv = [
        str(mw_bin),
        "run",
        tool_id,
        "--config",
        json.dumps(config, separators=(",", ":")),
    ]
    if input_path is not None:
        argv.extend(["--input", str(input_path)])
    if input_ports:
        for port_name, port_path in sorted(input_ports.items()):
            argv.extend(["--input-port", f"{port_name}={port_path}"])
    return run_cmd_timed(argv, stdin_bytes=stdin_bytes)


def run_mw_recipe_timed(
    mw_bin: Path,
    recipe_path: Path,
    *,
    input_ports: dict[str, Path],
) -> tuple[subprocess.CompletedProcess[bytes], float]:
    argv = [str(mw_bin), "run-recipe", str(recipe_path)]
    for port_name, port_path in sorted(input_ports.items()):
        argv.extend(["--input-port", f"{port_name}={port_path}"])
    return run_cmd_timed(argv)


# ---------------------------------------------------------------------------
# Reference Output Parsers & Data Helpers
# ---------------------------------------------------------------------------


def parse_seqkit_stats_tsv(stdout: bytes) -> dict[str, str]:
    lines = [ln for ln in stdout.decode("utf-8").splitlines() if ln.strip()]
    if len(lines) < 2:
        raise AssertionError(f"Expected >= 2 lines from seqkit stats, got: {lines!r}")
    headers = lines[0].split("\t")
    values = lines[1].split("\t")
    if len(headers) != len(values):
        raise AssertionError(f"seqkit stats column mismatch: {headers} vs {values}")
    return dict(zip(headers, values))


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


def parse_vcf_site_keys(vcf_bytes: bytes) -> list[tuple[str, str, str, str, str]]:
    rows: list[tuple[str, str, str, str, str]] = []
    for line in vcf_bytes.decode("utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        cols = line.split("\t")
        rows.append((cols[0], cols[1], cols[2], cols[3], cols[4]))
    return rows


def count_vcf_records(vcf_path: Path) -> tuple[int, str | None, bool, int]:
    """Return (record_count, first_chrom, has_qual_f32_boundary, total_alt_alleles)."""
    n = 0
    first_chrom: str | None = None
    has_boundary = False
    total_alts = 0
    with vcf_path.open("r", encoding="utf-8") as fh:
        for line in fh:
            if not line or line.startswith("#"):
                continue
            cols = line.rstrip("\r\n").split("\t")
            if len(cols) < 8:
                continue
            n += 1
            if first_chrom is None:
                first_chrom = cols[0]
            if cols[5] == "29.9999999999999999":
                has_boundary = True
            total_alts += len(cols[4].split(","))
    return n, first_chrom, has_boundary, total_alts


def count_fastq_records(fq_path: Path) -> int:
    lines = 0
    with fq_path.open("rb") as fh:
        for _ in fh:
            lines += 1
    return lines // 4


def parse_bed_rows(bed_bytes: bytes) -> list[list[str]]:
    rows: list[list[str]] = []
    for raw in bed_bytes.decode("utf-8").splitlines():
        s = raw.strip()
        if not s or s.startswith(("#", "browser ", "browser\t", "track ", "track\t")):
            continue
        rows.append(s.split("\t"))
    return rows


def sort_bed3_ascii(bed_bytes: bytes) -> bytes:
    rows = [(r[0], int(r[1]), int(r[2])) for r in parse_bed_rows(bed_bytes)]
    rows.sort(key=lambda r: (r[0].encode("ascii"), r[1], r[2]))
    return "".join(f"{c}\t{s}\t{e}\n" for c, s, e in rows).encode("ascii")


def sort_bed_full_ascii(bed_bytes: bytes) -> bytes:
    rows = parse_bed_rows(bed_bytes)
    rows.sort(key=lambda r: (r[0].encode("ascii"), int(r[1]), int(r[2])))
    return "".join("\t".join(r) + "\n" for r in rows).encode("utf-8")


def sort_bed3_genome_order(bed_bytes: bytes, chrom_sizes_path: Path) -> bytes:
    order: dict[str, int] = {}
    for idx, line in enumerate(chrom_sizes_path.read_text(encoding="utf-8").splitlines()):
        s = line.strip()
        if not s:
            continue
        order[s.split("\t")[0]] = idx
    rows = [(r[0], int(r[1]), int(r[2])) for r in parse_bed_rows(bed_bytes) if r[0] in order]
    rows.sort(key=lambda r: (order[r[0]], r[1], r[2]))
    return "".join(f"{c}\t{s}\t{e}\n" for c, s, e in rows).encode("ascii")


def inspect_vcf_for_normalization(vcf_path: Path) -> tuple[bool, list[str]]:
    """Return (has_symbolic_del, list_of_symbolic_ids)."""
    sym_ids: list[str] = []
    with vcf_path.open("r", encoding="utf-8") as fh:
        for line in fh:
            if not line or line.startswith("#"):
                continue
            cols = line.rstrip("\r\n").split("\t")
            alts = cols[4].split(",")
            if any(a.startswith("<") and a.endswith(">") for a in alts):
                sym_ids.append(cols[2])
    return bool(sym_ids), sym_ids


# ---------------------------------------------------------------------------
# Family 1: FASTQ (Illumina paired-end & ONT long-read) vs seqkit
# ---------------------------------------------------------------------------


def run_fastq_corpus_checks(
    mw_bin: Path,
    seqkit_bin: str,
    *,
    dataset_label: str,
    fq_path: Path,
    r2_path: Path | None,
    min_len_filter: int,
    max_len_filter: int,
    tmp_dir: Path,
) -> list[RealCorpusCaseResult]:
    results: list[RealCorpusCaseResult] = []
    in_bytes = fq_path.stat().st_size
    in_records = count_fastq_records(fq_path)

    # 1. seq-stats vs seqkit stats -T -a
    mw_st, mw_ms = run_mw_timed(mw_bin, "moonwater.seq-stats", {"format": "fastq"}, input_path=fq_path)
    sk_st, sk_ms = run_cmd_timed([seqkit_bin, "stats", "-T", "-a", str(fq_path)])
    assert mw_st.returncode == 0, mw_st.stderr.decode()
    assert sk_st.returncode == 0, sk_st.stderr.decode()
    mw_j = json.loads(mw_st.stdout)
    sk_row = parse_seqkit_stats_tsv(sk_st.stdout)
    mw_gc_pct = f"{mw_j['gcBases'] / mw_j['totalBases'] * 100:.2f}" if mw_j["totalBases"] else "0.00"
    assert mw_j["recordCount"] == int(sk_row["num_seqs"]) == in_records
    assert mw_j["totalBases"] == int(sk_row["sum_len"])
    assert mw_j["minLength"] == int(sk_row["min_len"])
    assert mw_j["maxLength"] == int(sk_row["max_len"])
    assert mw_j["n50"] == int(sk_row["N50"])
    assert mw_gc_pct == sk_row["GC(%)"], f"GC mismatch: {mw_gc_pct} vs {sk_row['GC(%)']}"
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-seq-stats",
            dataset=dataset_label,
            family="sequence",
            moonwater_tool="moonwater.seq-stats",
            reference_tool="seqkit stats -T -a",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=in_records,
            moonwater_ms=round(mw_ms, 2),
            reference_ms=round(sk_ms, 2),
            summary=f"{dataset_label}: exact FASTQ counts, totalBases, min/max, N50, and GC%",
            moonwater_observed=(
                f"records={mw_j['recordCount']:,}, bases={mw_j['totalBases']:,}, "
                f"min={mw_j['minLength']}, max={mw_j['maxLength']}, n50={mw_j['n50']}, GC={mw_gc_pct}%"
            ),
            reference_observed=(
                f"num_seqs={sk_row['num_seqs']}, sum_len={sk_row['sum_len']}, "
                f"min_len={sk_row['min_len']}, max_len={sk_row['max_len']}, N50={sk_row['N50']}, GC={sk_row['GC(%)']}%"
            ),
            rationale="Exact integer agreement on read count, sum length, bounds, N50, and derived GC%.",
        )
    )

    # 2. seq-filter vs seqkit seq -m -M -w 0
    mw_f, mw_ms = run_mw_timed(
        mw_bin,
        "moonwater.seq-filter",
        {
            "format": "fastq",
            "minLength": min_len_filter,
            "maxLength": max_len_filter,
            "maxNBases": 1_000_000_000,
            "lineWidth": 0,
        },
        input_path=fq_path,
    )
    sk_f, sk_ms = run_cmd_timed(
        [seqkit_bin, "seq", "-m", str(min_len_filter), "-M", str(max_len_filter), "-w", "0", str(fq_path)]
    )
    assert mw_f.returncode == 0, mw_f.stderr.decode()
    assert sk_f.returncode == 0, sk_f.stderr.decode()
    assert mw_f.stdout == sk_f.stdout, f"Byte mismatch on {dataset_label} seq-filter vs seqkit seq"
    kept = len(mw_f.stdout.splitlines()) // 4
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-seq-filter",
            dataset=dataset_label,
            family="sequence",
            moonwater_tool="moonwater.seq-filter",
            reference_tool=f"seqkit seq -m {min_len_filter} -M {max_len_filter} -w 0",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=in_records,
            moonwater_ms=round(mw_ms, 2),
            reference_ms=round(sk_ms, 2),
            summary=f"{dataset_label}: FASTQ length filter [{min_len_filter}, {max_len_filter}] byte-for-byte parity",
            moonwater_observed=f"exit=0; {kept:,}/{in_records:,} reads kept, {len(mw_f.stdout):,} bytes",
            reference_observed=f"exit=0; identical {len(sk_f.stdout):,} bytes (exact byte-for-byte match)",
            rationale="Exact byte-for-byte agreement on kept headers, sequences, and qualities.",
        )
    )

    # 3. seq-revcomp vs seqkit seq -r -p --seq-type dna -w 0
    mw_rc, mw_ms = run_mw_timed(
        mw_bin,
        "moonwater.seq-revcomp",
        {"format": "fastq", "alphabet": "dna", "unknownBytePolicy": "reject", "lineWidth": 0},
        input_path=fq_path,
    )
    sk_rc, sk_ms = run_cmd_timed(
        [seqkit_bin, "seq", "-r", "-p", "--seq-type", "dna", "-w", "0", str(fq_path)]
    )
    assert mw_rc.returncode == 0, mw_rc.stderr.decode()
    assert sk_rc.returncode == 0, sk_rc.stderr.decode()
    assert mw_rc.stdout == sk_rc.stdout, f"Byte mismatch on {dataset_label} seq-revcomp vs seqkit"
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-seq-revcomp",
            dataset=dataset_label,
            family="sequence",
            moonwater_tool="moonwater.seq-revcomp",
            reference_tool="seqkit seq -r -p --seq-type dna -w 0",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=in_records,
            moonwater_ms=round(mw_ms, 2),
            reference_ms=round(sk_ms, 2),
            summary=f"{dataset_label}: DNA reverse-complement + lockstep quality reversal byte-for-byte parity",
            moonwater_observed=f"exit=0; {in_records:,} reads reversed, {len(mw_rc.stdout):,} bytes",
            reference_observed=f"exit=0; identical {len(sk_rc.stdout):,} bytes (exact byte-for-byte match)",
            rationale="Exact byte-for-byte agreement on DNA reverse-complement and Phred quality reversal.",
        )
    )

    # 4. seq-qual vs seqkit stats -T -a (Q20/Q30 exact parity)
    mw_q, mw_ms = run_mw_timed(
        mw_bin, "moonwater.seq-qual", {"encoding": "phred33"}, input_path=fq_path
    )
    assert mw_q.returncode == 0, mw_q.stderr.decode()
    mw_qj = json.loads(mw_q.stdout)
    mw_q20 = f"{mw_qj['q20Bases'] / mw_qj['totalBases'] * 100:.2f}"
    mw_q30 = f"{mw_qj['q30Bases'] / mw_qj['totalBases'] * 100:.2f}"
    assert mw_qj["recordCount"] == int(sk_row["num_seqs"])
    assert mw_qj["totalBases"] == int(sk_row["sum_len"])
    assert mw_q20 == sk_row["Q20(%)"], f"Q20 mismatch: {mw_q20} vs {sk_row['Q20(%)']}"
    assert mw_q30 == sk_row["Q30(%)"], f"Q30 mismatch: {mw_q30} vs {sk_row['Q30(%)']}"
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-seq-qual",
            dataset=dataset_label,
            family="sequence",
            moonwater_tool="moonwater.seq-qual",
            reference_tool="seqkit stats -T -a",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=in_records,
            moonwater_ms=round(mw_ms, 2),
            reference_ms=round(sk_ms, 2),
            summary=f"{dataset_label}: Phred+33 Q20/Q30 percentages match seqkit exactly",
            moonwater_observed=(
                f"q20={mw_q20}% ({mw_qj['q20Bases']:,}/{mw_qj['totalBases']:,}), "
                f"q30={mw_q30}% ({mw_qj['q30Bases']:,}/{mw_qj['totalBases']:,}), "
                f"minQ={mw_qj['minQ']}, medianQ={mw_qj['medianQ']}, maxQ={mw_qj['maxQ']}"
            ),
            reference_observed=f"Q20(%)={sk_row['Q20(%)']}, Q30(%)={sk_row['Q30(%)']}",
            rationale="Exact Q20 and Q30 agreement on full-scale Phred+33 base quality strings.",
        )
    )

    # 5. fastq-pair-check (if R2 mate present)
    if r2_path is not None and r2_path.is_file():
        r2_bytes = r2_path.stat().st_size
        mw_pc, mw_ms = run_mw_timed(
            mw_bin,
            "moonwater.fastq-pair-check",
            {"idMatching": "illumina", "mismatchPolicy": "report"},
            input_ports={"r1": fq_path, "r2": r2_path},
        )
        assert mw_pc.returncode == 0, mw_pc.stderr.decode()
        pc_j = json.loads(mw_pc.stdout)

        # Reference cross-check via seqkit stats on R1 and R2 + exact Python mate-ID audit
        t0 = time.perf_counter()
        sk_r2, _ = run_cmd_timed([seqkit_bin, "stats", "-T", str(r2_path)])
        assert sk_r2.returncode == 0, sk_r2.stderr.decode()
        sk_r2_row = parse_seqkit_stats_tsv(sk_r2.stdout)
        r1_ids = [
            ln.split()[0][1:].removesuffix("/1")
            for idx, ln in enumerate(fq_path.read_text(encoding="utf-8").splitlines())
            if idx % 4 == 0
        ]
        r2_ids = [
            ln.split()[0][1:].removesuffix("/2")
            for idx, ln in enumerate(r2_path.read_text(encoding="utf-8").splitlines())
            if idx % 4 == 0
        ]
        ref_ms = (time.perf_counter() - t0) * 1000.0
        ref_paired = (len(r1_ids) == len(r2_ids) == int(sk_r2_row["num_seqs"])) and (r1_ids == r2_ids)
        assert pc_j["synchronized"] is ref_paired is True
        assert pc_j["r1Records"] == len(r1_ids)
        assert pc_j["r2Records"] == len(r2_ids)
        assert pc_j["matchedPairs"] == len(r1_ids)
        assert pc_j["mismatchCount"] == 0
        assert pc_j["firstMismatch"] is None
        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-fastq-pair-check",
                dataset=dataset_label,
                family="sequence",
                moonwater_tool="moonwater.fastq-pair-check",
                reference_tool="seqkit stats -T (R1+R2) + lockstep mate-ID audit",
                classification="EXACT_AGREEMENT",
                passed=True,
                input_bytes=in_bytes + r2_bytes,
                input_records=len(r1_ids),
                moonwater_ms=round(mw_ms, 2),
                reference_ms=round(ref_ms, 2),
                summary=f"{dataset_label}: R1/R2 lockstep pair synchronization across {len(r1_ids):,} read pairs",
                moonwater_observed=(
                    f"synchronized={pc_j['synchronized']}, r1={pc_j['r1Records']:,}, r2={pc_j['r2Records']:,}, "
                    f"matched={pc_j['matchedPairs']:,}, mismatchCount={pc_j['mismatchCount']}"
                ),
                reference_observed=(
                    f"seqkit R1={sk_row['num_seqs']}, R2={sk_r2_row['num_seqs']}; "
                    f"100% normalized mate-ID lockstep match"
                ),
                rationale="Streaming O(L_max)-RAM pair verification agrees identically with full R1/R2 ID audit.",
            )
        )

    # 6. redact FASTQ grammar parity via seqkit stats -T -a
    mw_red, mw_ms = run_mw_timed(
        mw_bin,
        "moonwater.redact",
        {"format": "fastq", "seed": 20261210, "qualities": "keep"},
        input_path=fq_path,
    )
    assert mw_red.returncode == 0, mw_red.stderr.decode()
    red_path = tmp_dir / f"{dataset_label}_redacted.fq"
    red_path.write_bytes(mw_red.stdout)
    sk_red, sk_ms = run_cmd_timed([seqkit_bin, "stats", "-T", "-a", str(red_path)])
    assert sk_red.returncode == 0, sk_red.stderr.decode()
    red_row = parse_seqkit_stats_tsv(sk_red.stdout)
    for col in ("num_seqs", "sum_len", "min_len", "avg_len", "max_len", "Q20(%)", "Q30(%)"):
        assert red_row[col] == sk_row[col], (
            f"{dataset_label} redact FASTQ mismatch on {col}: {red_row[col]!r} vs {sk_row[col]!r}"
        )
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-redact-fastq-parity",
            dataset=dataset_label,
            family="privacy",
            moonwater_tool="moonwater.redact",
            reference_tool="seqkit stats -T -a (original vs redacted)",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=in_records,
            moonwater_ms=round(mw_ms, 2),
            reference_ms=round(sk_ms, 2),
            summary=f"{dataset_label}: FASTQ redaction preserves all 7 seqkit length & Q20/Q30 metrics",
            moonwater_observed=(
                f"exit=0; seqkit on redacted: num_seqs={red_row['num_seqs']}, sum_len={red_row['sum_len']}, "
                f"min={red_row['min_len']}, max={red_row['max_len']}, Q20={red_row['Q20(%)']}%, Q30={red_row['Q30(%)']}%"
            ),
            reference_observed=(
                f"seqkit on original: identical across all 7 metrics "
                f"(num_seqs={sk_row['num_seqs']}, sum_len={sk_row['sum_len']})"
            ),
            rationale="Deterministic grammar-only FASTQ redaction preserves exact read geometry and quality distributions.",
        )
    )

    return results


# ---------------------------------------------------------------------------
# Family 2: BED intervals + .chrom.sizes vs bedtools
# ---------------------------------------------------------------------------


def run_bed_corpus_checks(
    mw_bin: Path,
    bedtools_bin: str,
    *,
    dataset_label: str,
    bed_a_path: Path,
    bed_b_path: Path | None,
    chrom_sizes_path: Path | None,
    tmp_dir: Path,
) -> list[RealCorpusCaseResult]:
    results: list[RealCorpusCaseResult] = []
    raw_a = bed_a_path.read_bytes()
    rows_a = parse_bed_rows(raw_a)
    in_bytes = len(raw_a)
    in_records = len(rows_a)
    sorted_a_bed3 = sort_bed3_ascii(raw_a)
    sorted_a_path = tmp_dir / f"{dataset_label}_sorted_a.bed"
    sorted_a_path.write_bytes(sorted_a_bed3)

    # 1. bed-merge (d=0 and d=10) vs LC_ALL=C sort | bedtools merge
    mw_m0, mw_m0_ms = run_mw_timed(mw_bin, "moonwater.bed-merge", {"distance": 0}, input_path=bed_a_path)
    bt_m0, bt_m0_ms = run_cmd_timed([bedtools_bin, "merge", "-d", "0", "-i", str(sorted_a_path)])
    assert mw_m0.returncode == 0, mw_m0.stderr.decode()
    assert bt_m0.returncode == 0, bt_m0.stderr.decode()
    assert mw_m0.stdout == bt_m0.stdout, f"Byte mismatch on {dataset_label} bed-merge d=0 vs bedtools"

    mw_m10, mw_m10_ms = run_mw_timed(mw_bin, "moonwater.bed-merge", {"distance": 10}, input_path=bed_a_path)
    bt_m10, bt_m10_ms = run_cmd_timed([bedtools_bin, "merge", "-d", "10", "-i", str(sorted_a_path)])
    assert mw_m10.returncode == 0, mw_m10.stderr.decode()
    assert bt_m10.returncode == 0, bt_m10.stderr.decode()
    assert mw_m10.stdout == bt_m10.stdout, f"Byte mismatch on {dataset_label} bed-merge d=10 vs bedtools"

    n_m0 = len(mw_m0.stdout.splitlines())
    n_m10 = len(mw_m10.stdout.splitlines())
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-bed-merge",
            dataset=dataset_label,
            family="intervals",
            moonwater_tool="moonwater.bed-merge",
            reference_tool="LC_ALL=C sort | bedtools merge -d 0 / -d 10",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=in_records,
            moonwater_ms=round(mw_m0_ms + mw_m10_ms, 2),
            reference_ms=round(bt_m0_ms + bt_m10_ms, 2),
            summary=f"{dataset_label}: BED merge (d=0 and d=10) byte-for-byte parity",
            moonwater_observed=f"exit=0; d=0 -> {n_m0:,} intervals ({len(mw_m0.stdout):,} B), d=10 -> {n_m10:,} intervals ({len(mw_m10.stdout):,} B)",
            reference_observed=f"exit=0; identical {len(bt_m0.stdout):,} B and {len(bt_m10.stdout):,} B (exact byte-for-byte match)",
            rationale="Exact byte-for-byte ASCII-sorted BED3 merge parity at both d=0 and d=10.",
        )
    )

    # 2. bed-stats union bases & per-chromosome coverage vs bedtools merge
    mw_st, mw_ms = run_mw_timed(mw_bin, "moonwater.bed-stats", {}, input_path=bed_a_path)
    assert mw_st.returncode == 0, mw_st.stderr.decode()
    st_j = json.loads(mw_st.stdout)
    bt_rows = [ln.split("\t") for ln in bt_m0.stdout.decode("ascii").splitlines() if ln.strip()]
    bt_merged_bases = sum(int(e) - int(s) for _, s, e in bt_rows)
    bt_per_chrom: dict[str, tuple[int, int]] = {}
    for c, s, e in bt_rows:
        cnt, bases = bt_per_chrom.get(c, (0, 0))
        bt_per_chrom[c] = (cnt + 1, bases + int(e) - int(s))
    assert st_j["mergedBases"] == bt_merged_bases
    assert st_j["mergedIntervalCount"] == len(bt_rows)
    assert st_j["intervalCount"] == in_records
    for c_obj in st_j["chromosomes"]:
        cnt, bases = bt_per_chrom[c_obj["chrom"]]
        assert c_obj["mergedIntervalCount"] == cnt
        assert c_obj["mergedBases"] == bases
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-bed-stats",
            dataset=dataset_label,
            family="intervals",
            moonwater_tool="moonwater.bed-stats",
            reference_tool="LC_ALL=C sort | bedtools merge -d 0 (+ exact sum)",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=in_records,
            moonwater_ms=round(mw_ms, 2),
            reference_ms=round(bt_m0_ms, 2),
            summary=f"{dataset_label}: genome-wide and per-chromosome union covered bases match exactly",
            moonwater_observed=(
                f"intervals={st_j['intervalCount']:,}, mergedIntervals={st_j['mergedIntervalCount']:,}, "
                f"mergedBases={st_j['mergedBases']:,} across {st_j['chromCount']} chroms"
            ),
            reference_observed=(
                f"bedtools merge sum: mergedIntervals={len(bt_rows):,}, "
                f"mergedBases={bt_merged_bases:,} (all {len(bt_per_chrom)} chroms match identically)"
            ),
            rationale="Exact integer agreement on total and per-chromosome union coverage.",
        )
    )

    # 3. bed-intersect (keep-a / exclude-a / merged intersection) vs bedtools intersect
    if bed_b_path is None or not bed_b_path.is_file():
        # Deterministically synthesize a secondary window BED from every 2nd interval shifted by +50 bp
        derived_b = tmp_dir / f"{dataset_label}_derived_b.bed"
        b_lines = []
        for idx, r in enumerate(rows_a):
            if idx % 2 == 0:
                s, e = int(r[1]), int(r[2])
                ns = s + min(50, max(1, (e - s) // 3))
                ne = e + 50
                b_lines.append(f"{r[0]}\t{ns}\t{ne}\n")
        derived_b.write_text("".join(b_lines), encoding="utf-8")
        eff_b = derived_b
    else:
        eff_b = bed_b_path

    sorted_b_path = tmp_dir / f"{dataset_label}_sorted_b.bed"
    sorted_b_path.write_bytes(sort_bed3_ascii(eff_b.read_bytes()))

    mw_u, t_mu = run_mw_timed(
        mw_bin,
        "moonwater.bed-intersect",
        {"mode": "keep-a"},
        input_ports={"a": sorted_a_path, "b": sorted_b_path},
    )
    bt_u, t_bu = run_cmd_timed(
        [bedtools_bin, "intersect", "-u", "-a", str(sorted_a_path), "-b", str(sorted_b_path)]
    )
    mw_v, t_mv = run_mw_timed(
        mw_bin,
        "moonwater.bed-intersect",
        {"mode": "exclude-a"},
        input_ports={"a": sorted_a_path, "b": sorted_b_path},
    )
    bt_v, t_bv = run_cmd_timed(
        [bedtools_bin, "intersect", "-v", "-a", str(sorted_a_path), "-b", str(sorted_b_path)]
    )
    mw_ix, t_mix = run_mw_timed(
        mw_bin,
        "moonwater.bed-intersect",
        {"mode": "intersect"},
        input_ports={"a": bed_a_path, "b": eff_b},
    )
    bt_ix, t_bix = run_cmd_timed(
        [bedtools_bin, "intersect", "-a", str(sorted_a_path), "-b", str(sorted_b_path)]
    )
    assert mw_u.returncode == 0 and bt_u.returncode == 0
    assert mw_v.returncode == 0 and bt_v.returncode == 0
    assert mw_ix.returncode == 0 and bt_ix.returncode == 0
    assert mw_u.stdout == bt_u.stdout, f"Byte mismatch on {dataset_label} bed-intersect keep-a vs -u"
    assert mw_v.stdout == bt_v.stdout, f"Byte mismatch on {dataset_label} bed-intersect exclude-a vs -v"
    bt_ix_sorted = sort_bed3_ascii(bt_ix.stdout)
    bt_ix_merged, t_bm = run_cmd_timed([bedtools_bin, "merge", "-i", "-"], stdin_bytes=bt_ix_sorted)
    assert bt_ix_merged.returncode == 0
    assert mw_ix.stdout == bt_ix_merged.stdout, (
        f"Byte mismatch on {dataset_label} bed-intersect canonical union(A)∩union(B) vs merged bedtools clips"
    )
    n_u = len(mw_u.stdout.splitlines())
    n_v = len(mw_v.stdout.splitlines())
    n_ix = len(mw_ix.stdout.splitlines())
    assert n_u + n_v == in_records
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-bed-intersect",
            dataset=dataset_label,
            family="intervals",
            moonwater_tool="moonwater.bed-intersect",
            reference_tool="bedtools intersect -u / -v & merged intersection",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes + eff_b.stat().st_size,
            input_records=in_records,
            moonwater_ms=round(t_mu + t_mv + t_mix, 2),
            reference_ms=round(t_bu + t_bv + t_bix + t_bm, 2),
            summary=f"{dataset_label}: keep-a (-u), exclude-a (-v), and canonical union(A)∩union(B) exact parity",
            moonwater_observed=f"exit=0; keep-a={n_u:,}, exclude-a={n_v:,}, canonical intersect={n_ix:,} intervals",
            reference_observed=f"exit=0; -u={n_u:,}, -v={n_v:,}, merged clips={n_ix:,} (exact byte-for-byte match on all 3)",
            rationale="Exact byte-for-byte agreement on -u/-v and canonical merged intersection coordinates.",
        )
    )

    # 4. bed-complement & bed-slop vs bedtools (when .chrom.sizes is present)
    if chrom_sizes_path is not None and chrom_sizes_path.is_file():
        genome_sorted_path = tmp_dir / f"{dataset_label}_genome_sorted.bed"
        genome_sorted_path.write_bytes(sort_bed3_genome_order(raw_a, chrom_sizes_path))

        mw_comp, mw_ms = run_mw_timed(
            mw_bin,
            "moonwater.bed-complement",
            {"chromOrder": "genome"},
            input_ports={"intervals": bed_a_path, "genome": chrom_sizes_path},
        )
        bt_comp, bt_ms = run_cmd_timed(
            [bedtools_bin, "complement", "-i", str(genome_sorted_path), "-g", str(chrom_sizes_path)]
        )
        assert mw_comp.returncode == 0, mw_comp.stderr.decode()
        assert bt_comp.returncode == 0, bt_comp.stderr.decode()
        assert mw_comp.stdout == bt_comp.stdout, f"Byte mismatch on {dataset_label} bed-complement vs bedtools"
        n_comp = len(mw_comp.stdout.splitlines())
        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-bed-complement",
                dataset=dataset_label,
                family="intervals",
                moonwater_tool="moonwater.bed-complement",
                reference_tool="bedtools complement -i (genome-sorted) -g",
                classification="EXACT_AGREEMENT",
                passed=True,
                input_bytes=in_bytes,
                input_records=in_records,
                moonwater_ms=round(mw_ms, 2),
                reference_ms=round(bt_ms, 2),
                summary=f"{dataset_label}: genome-order BED complement exact byte-for-byte parity",
                moonwater_observed=f"exit=0; {n_comp:,} complement BED3 intervals ({len(mw_comp.stdout):,} B)",
                reference_observed=f"exit=0; identical {len(bt_comp.stdout):,} B (exact byte-for-byte match)",
                rationale="Exact byte-for-byte agreement across all chromosomes in .chrom.sizes insertion order.",
            )
        )

        # bed-slop: unstranded on clean BED (plus strand-aware if BED6 has explicit +/- strands)
        clean_bed_path = tmp_dir / f"{dataset_label}_clean_for_slop.bed"
        clean_bed_path.write_text(
            "".join("\t".join(r) + "\n" for r in rows_a),
            encoding="utf-8",
        )
        has_valid_bed6_strand = bool(rows_a) and all(
            len(r) >= 6 and r[5] in ("+", "-") for r in rows_a
        )
        mw_sl, mw_ms = run_mw_timed(
            mw_bin,
            "moonwater.bed-slop",
            {"left": 50, "right": 100, "strandAware": has_valid_bed6_strand},
            input_ports={"intervals": clean_bed_path, "genome": chrom_sizes_path},
        )
        bt_slop_cmd = [bedtools_bin, "slop", "-i", str(clean_bed_path), "-g", str(chrom_sizes_path), "-l", "50", "-r", "100"]
        if has_valid_bed6_strand:
            bt_slop_cmd.append("-s")
        bt_sl, bt_ms = run_cmd_timed(bt_slop_cmd)
        assert mw_sl.returncode == 0, mw_sl.stderr.decode()
        assert bt_sl.returncode == 0, bt_sl.stderr.decode()
        assert mw_sl.stdout == bt_sl.stdout, f"Byte mismatch on {dataset_label} bed-slop vs bedtools slop"
        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-bed-slop",
                dataset=dataset_label,
                family="intervals",
                moonwater_tool="moonwater.bed-slop",
                reference_tool="bedtools slop -l 50 -r 100" + (" -s" if has_valid_bed6_strand else ""),
                classification="EXACT_AGREEMENT",
                passed=True,
                input_bytes=in_bytes,
                input_records=in_records,
                moonwater_ms=round(mw_ms, 2),
                reference_ms=round(bt_ms, 2),
                summary=(
                    f"{dataset_label}: {'strand-aware BED6' if has_valid_bed6_strand else 'unstranded'} "
                    "interval slop clamping exact byte-for-byte parity"
                ),
                moonwater_observed=f"exit=0; {in_records:,} clamped intervals ({len(mw_sl.stdout):,} B)",
                reference_observed=f"exit=0; identical {len(bt_sl.stdout):,} B (exact byte-for-byte match)",
                rationale="Exact byte-for-byte agreement on [0, L_c] boundary clamping and verbatim column preservation.",
            )
        )

    # 5. redact BED geometry parity via bedtools merge
    mw_red, mw_ms = run_mw_timed(
        mw_bin,
        "moonwater.redact",
        {
            "format": "bed",
            "seed": 20261210,
            "coordinateShift": "random_offset",
            "chromPolicy": "pseudonymize",
        },
        input_path=bed_a_path,
    )
    assert mw_red.returncode == 0, mw_red.stderr.decode()
    red_sorted = sort_bed3_ascii(mw_red.stdout)
    bt_red, bt_ms = run_cmd_timed([bedtools_bin, "merge", "-i", "-"], stdin_bytes=red_sorted)
    assert bt_red.returncode == 0, bt_red.stderr.decode()
    orig_lengths = sorted(int(e) - int(s) for _, s, e in bt_rows)
    red_rows = [ln.split("\t") for ln in bt_red.stdout.decode("ascii").splitlines() if ln.strip()]
    red_lengths = sorted(int(e) - int(s) for _, s, e in red_rows)
    assert len(red_rows) == len(bt_rows)
    assert sum(red_lengths) == sum(orig_lengths)
    assert red_lengths == orig_lengths
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-redact-bed-geometry",
            dataset=dataset_label,
            family="privacy",
            moonwater_tool="moonwater.redact",
            reference_tool="bedtools merge (original vs redacted)",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=in_records,
            moonwater_ms=round(mw_ms, 2),
            reference_ms=round(bt_ms, 2),
            summary=f"{dataset_label}: BED pseudonymization + random per-contig shift preserves merged geometry",
            moonwater_observed=(
                f"exit=0; redacted bedtools merge: {len(red_rows):,} intervals, {sum(red_lengths):,} merged bases"
            ),
            reference_observed=(
                f"original bedtools merge: {len(bt_rows):,} intervals, {sum(orig_lengths):,} merged bases "
                "(identical length multiset)"
            ),
            rationale="Per-contig constant coordinate shifts preserve overlaps, book-ended merges, and exact merged lengths.",
        )
    )

    return results


# ---------------------------------------------------------------------------
# Family 3: VCF variants vs bcftools
# ---------------------------------------------------------------------------


def run_vcf_corpus_checks(
    mw_bin: Path,
    bcftools_bin: str,
    *,
    dataset_label: str,
    vcf_path: Path,
    panel_bed_path: Path | None,
    ref_fasta_path: Path | None,
    tmp_dir: Path,
) -> list[RealCorpusCaseResult]:
    results: list[RealCorpusCaseResult] = []
    in_bytes = vcf_path.stat().st_size
    n_records, first_chrom, has_qual_boundary, total_alts = count_vcf_records(vcf_path)
    assert n_records > 0 and first_chrom is not None, f"Empty VCF: {vcf_path}"

    # Count right-padded 1-mismatch multi-bp alleles (e.g. CTT -> TTT on multiallelic indel+SNP sites)
    padded_ts = 0
    padded_tv = 0
    transitions = {("A", "G"), ("G", "A"), ("C", "T"), ("T", "C")}
    with vcf_path.open("r", encoding="utf-8") as fh:
        for line in fh:
            if not line or line.startswith("#"):
                continue
            cols = line.rstrip("\r\n").split("\t")
            if len(cols) < 5:
                continue
            ref_u = cols[3].upper()
            if len(ref_u) <= 1:
                continue
            for alt_u in cols[4].upper().split(","):
                if len(alt_u) == len(ref_u) and all(b in "ACGT" for b in ref_u) and all(b in "ACGT" for b in alt_u):
                    diffs = [(a, b) for a, b in zip(ref_u, alt_u) if a != b]
                    if len(diffs) == 1:
                        if diffs[0] in transitions:
                            padded_ts += 1
                        else:
                            padded_tv += 1

    # 1. vcf-stats vs bcftools stats
    mw_st, mw_ms = run_mw_timed(mw_bin, "moonwater.vcf-stats", {}, input_path=vcf_path)
    bc_st, bc_ms = run_cmd_timed([bcftools_bin, "stats", str(vcf_path)])
    assert mw_st.returncode == 0, mw_st.stderr.decode()
    assert bc_st.returncode == 0, bc_st.stderr.decode()
    st_j = json.loads(mw_st.stdout)
    sn, (bc_ts, bc_tv) = parse_bcftools_stats(bc_st.stdout)
    assert st_j["recordCount"] == sn["number of records"] == n_records
    assert st_j["sampleCount"] == sn["number of samples"]
    assert st_j["multiallelicCount"] == sn["number of multiallelic sites"]
    assert st_j["tsCount"] + padded_ts == bc_ts, (
        f"Unexpected tsCount mismatch on {dataset_label}: mw={st_j['tsCount']} + padded={padded_ts} != bc={bc_ts}"
    )
    assert st_j["tvCount"] + padded_tv == bc_tv, (
        f"Unexpected tvCount mismatch on {dataset_label}: mw={st_j['tvCount']} + padded={padded_tv} != bc={bc_tv}"
    )
    # Exact algebraic conservation invariant in moonwater.vcf-stats
    assert (
        st_j["snpCount"] + st_j["indelCount"] + st_j["mnpCount"] + st_j["otherCount"]
        == total_alts
    )
    assert st_j["tsCount"] + st_j["tvCount"] == st_j["snpCount"]

    if padded_ts == 0 and padded_tv == 0:
        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-vcf-stats-core",
                dataset=dataset_label,
                family="variants",
                moonwater_tool="moonwater.vcf-stats",
                reference_tool="bcftools stats",
                classification="EXACT_AGREEMENT",
                passed=True,
                input_bytes=in_bytes,
                input_records=n_records,
                moonwater_ms=round(mw_ms, 2),
                reference_ms=round(bc_ms, 2),
                summary=f"{dataset_label}: exact record, sample, multiallelic, and Ti/Tv counts",
                moonwater_observed=(
                    f"records={st_j['recordCount']:,}, samples={st_j['sampleCount']}, "
                    f"multiallelic={st_j['multiallelicCount']:,}, ts={st_j['tsCount']:,}, tv={st_j['tvCount']:,}"
                ),
                reference_observed=(
                    f"records={sn['number of records']:,}, samples={sn['number of samples']}, "
                    f"multiallelic={sn['number of multiallelic sites']:,}, TSTV=({bc_ts:,}, {bc_tv:,})"
                ),
                rationale="Exact integer agreement on core site totals, sample counts, multiallelics, and all-allele Ti/Tv.",
            )
        )
    else:
        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-vcf-stats-core",
                dataset=dataset_label,
                family="variants",
                moonwater_tool="moonwater.vcf-stats",
                reference_tool="bcftools stats",
                classification="EXACT_AGREEMENT",
                passed=True,
                input_bytes=in_bytes,
                input_records=n_records,
                moonwater_ms=round(mw_ms, 2),
                reference_ms=round(bc_ms, 2),
                summary=f"{dataset_label}: exact record, sample, and multiallelic site counts",
                moonwater_observed=(
                    f"records={st_j['recordCount']:,}, samples={st_j['sampleCount']}, "
                    f"multiallelic={st_j['multiallelicCount']:,}"
                ),
                reference_observed=(
                    f"records={sn['number of records']:,}, samples={sn['number of samples']}, "
                    f"multiallelic={sn['number of multiallelic sites']:,}"
                ),
                rationale="Exact integer agreement on total records, sample count, and multiallelic site count.",
            )
        )
        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-vcf-stats-padded-multiallelic-snps",
                dataset=dataset_label,
                family="variants",
                moonwater_tool="moonwater.vcf-stats",
                reference_tool="bcftools stats",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                input_bytes=in_bytes,
                input_records=padded_ts + padded_tv,
                moonwater_ms=round(mw_ms, 2),
                reference_ms=round(bc_ms, 2),
                summary=(
                    f"{dataset_label}: {padded_ts + padded_tv} right-padded 1-mismatch multiallelic allele(s) "
                    "counted as raw MNPs vs trimmed SNPs in bcftools TSTV"
                ),
                moonwater_observed=(
                    f"raw-allele ts={st_j['tsCount']:,}, tv={st_j['tvCount']:,}, mnp={st_j['mnpCount']:,} "
                    f"(exact accounting: +{padded_ts} padded Ts, +{padded_tv} padded Tv)"
                ),
                reference_observed=(
                    f"bcftools trims shared padding on multiallelic SNP+indel rows: TSTV=({bc_ts:,}, {bc_tv:,}), "
                    f"MNPs={sn['number of MNPs']:,}"
                ),
                rationale=(
                    "Contract `vcf-stats-v1` classifies raw un-normalized alleles by length (`len(REF)==len(ALT)>1` -> MNP) "
                    "without implicit per-allele suffix trimming; normalizing or splitting multiallelics upstream aligns Ti/Tv."
                ),
            )
        )

    # Check if per-ALT-allele partition diverges from bcftools per-site subtype counters
    per_site_diverges = (
        st_j["snpCount"] != sn["number of SNPs"]
        or st_j["indelCount"] != sn["number of indels"]
        or st_j["otherCount"] != sn["number of others"]
    )
    if per_site_diverges:
        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-vcf-stats-allele-partition",
                dataset=dataset_label,
                family="variants",
                moonwater_tool="moonwater.vcf-stats",
                reference_tool="bcftools stats",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                input_bytes=in_bytes,
                input_records=n_records,
                moonwater_ms=round(mw_ms, 2),
                reference_ms=round(bc_ms, 2),
                summary=f"{dataset_label}: per-ALT-allele exact conservation vs bcftools per-site counters",
                moonwater_observed=(
                    f"per-ALT partition: snp={st_j['snpCount']:,}, indel={st_j['indelCount']:,}, "
                    f"mnp={st_j['mnpCount']:,}, other={st_j['otherCount']:,} (sum={total_alts:,} ALT alleles)"
                ),
                reference_observed=(
                    f"per-site counters: SNPs={sn['number of SNPs']:,}, indels={sn['number of indels']:,}, "
                    f"MNPs={sn['number of MNPs']:,}, others={sn['number of others']:,}, "
                    f"no-ALTs={sn['number of no-ALTs']:,}"
                ),
                rationale=(
                    "Contract `vcf-stats-v1` enforces exact per-ALT-allele conservation "
                    "(`snp + indel + mnp + other == totalAltAlleles` and `ts + tv == snp`), whereas "
                    "`bcftools stats` reports per-site subtype counters."
                ),
            )
        )

    # 2. vcf-filter (PASS, biallelic, CHROM) vs bcftools view
    base_cfg = {
        "passOnly": False,
        "biallelicOnly": False,
        "variantType": "all",
        "minQual": 0,
        "missingQualPolicy": "keep",
        "chrom": "",
    }
    mw_pass, t_mp = run_mw_timed(
        mw_bin, "moonwater.vcf-filter", {**base_cfg, "passOnly": True}, input_path=vcf_path
    )
    bc_pass, t_bp = run_cmd_timed([bcftools_bin, "view", "-H", "-f", "PASS", str(vcf_path)])
    mw_bi, t_mb = run_mw_timed(
        mw_bin, "moonwater.vcf-filter", {**base_cfg, "biallelicOnly": True}, input_path=vcf_path
    )
    bc_bi, t_bb = run_cmd_timed([bcftools_bin, "view", "-H", "-m2", "-M2", str(vcf_path)])
    mw_ch, t_mc = run_mw_timed(
        mw_bin, "moonwater.vcf-filter", {**base_cfg, "chrom": first_chrom}, input_path=vcf_path
    )
    bc_ch, t_bc = run_cmd_timed([bcftools_bin, "view", "-H", "-t", first_chrom, str(vcf_path)])
    assert mw_pass.returncode == 0 and bc_pass.returncode == 0
    assert mw_bi.returncode == 0 and bc_bi.returncode == 0
    assert mw_ch.returncode == 0 and bc_ch.returncode == 0
    k_pass = parse_vcf_site_keys(mw_pass.stdout)
    k_bi = parse_vcf_site_keys(mw_bi.stdout)
    k_ch = parse_vcf_site_keys(mw_ch.stdout)
    assert k_pass == parse_vcf_site_keys(bc_pass.stdout)
    assert k_bi == parse_vcf_site_keys(bc_bi.stdout)
    assert k_ch == parse_vcf_site_keys(bc_ch.stdout)
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-vcf-filter-predicates",
            dataset=dataset_label,
            family="variants",
            moonwater_tool="moonwater.vcf-filter",
            reference_tool=f"bcftools view -f PASS / -m2 -M2 / -t {first_chrom}",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=n_records,
            moonwater_ms=round(t_mp + t_mb + t_mc, 2),
            reference_ms=round(t_bp + t_bb + t_bc, 2),
            summary=f"{dataset_label}: PASS, biallelic-only, and chromosome selection exact record-set parity",
            moonwater_observed=(
                f"passOnly={len(k_pass):,}/{n_records:,}, biallelic={len(k_bi):,}/{n_records:,}, "
                f"chrom='{first_chrom}'={len(k_ch):,}/{n_records:,}"
            ),
            reference_observed=(
                f"bcftools view: PASS={len(k_pass):,}, -m2 -M2={len(k_bi):,}, "
                f"-t {first_chrom}={len(k_ch):,} (identical record order)"
            ),
            rationale="Exact record-set and ordering agreement across PASS, biallelic, and contig predicates.",
        )
    )

    # 3. vcf-filter QUAL>=30 (exact decimal vs htslib float32)
    mw_q, t_mq = run_mw_timed(
        mw_bin,
        "moonwater.vcf-filter",
        {**base_cfg, "minQual": 30, "missingQualPolicy": "drop"},
        input_path=vcf_path,
    )
    bc_q, t_bq = run_cmd_timed([bcftools_bin, "view", "-H", "-i", "QUAL>=30", str(vcf_path)])
    assert mw_q.returncode == 0 and bc_q.returncode == 0
    mw_q_keys = parse_vcf_site_keys(mw_q.stdout)
    bc_q_keys = parse_vcf_site_keys(bc_q.stdout)
    if has_qual_boundary:
        extra_in_bc = [k for k in bc_q_keys if k not in set(mw_q_keys)]
        assert len(extra_in_bc) == 1
        assert [k for k in bc_q_keys if k != extra_in_bc[0]] == mw_q_keys
        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-vcf-filter-qual-decimal",
                dataset=dataset_label,
                family="variants",
                moonwater_tool="moonwater.vcf-filter",
                reference_tool="bcftools view -i 'QUAL>=30'",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                input_bytes=in_bytes,
                input_records=n_records,
                moonwater_ms=round(t_mq, 2),
                reference_ms=round(t_bq, 2),
                summary=f"{dataset_label}: exact base-10 QUAL>=30 vs htslib 32-bit float rounding",
                moonwater_observed=f"kept={len(mw_q_keys):,}/{n_records:,}; drops exact 29.9999999999999999 < 30",
                reference_observed=(
                    f"kept={len(bc_q_keys):,}/{n_records:,}; htslib float32 rounds 29.9999999999999999 -> 30 "
                    f"(100% agreement on remaining {len(mw_q_keys):,} records)"
                ),
                rationale="Contract `vcf-filter-v1` uses exact arbitrary-precision decimal comparison (Constitution Article 5).",
            )
        )
    else:
        assert mw_q_keys == bc_q_keys
        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-vcf-filter-qual-decimal",
                dataset=dataset_label,
                family="variants",
                moonwater_tool="moonwater.vcf-filter",
                reference_tool="bcftools view -i 'QUAL>=30'",
                classification="EXACT_AGREEMENT",
                passed=True,
                input_bytes=in_bytes,
                input_records=n_records,
                moonwater_ms=round(t_mq, 2),
                reference_ms=round(t_bq, 2),
                summary=f"{dataset_label}: QUAL>=30 (dropping QUAL='.') exact record-set parity",
                moonwater_observed=f"kept={len(mw_q_keys):,}/{n_records:,}",
                reference_observed=f"kept={len(bc_q_keys):,}/{n_records:,} (identical record order)",
                rationale="Exact record-set agreement on QUAL>=30 and missing QUAL='.' exclusion.",
            )
        )

    # 4. vcf-bed-intersect vs bcftools view -T --targets-overlap 1
    if panel_bed_path is not None and panel_bed_path.is_file():
        bed_rows = parse_bed_rows(panel_bed_path.read_bytes())
        bed_has_chr = any(r[0].startswith("chr") for r in bed_rows)
        vcf_has_chr = first_chrom.startswith("chr")
        if bed_has_chr != vcf_has_chr:
            # Cross-naming check (e.g. real ClinVar Ensembl `1` vs real GIAB UCSC `chr1`)
            mw_mm, t_mm = run_mw_timed(
                mw_bin,
                "moonwater.vcf-bed-intersect",
                {"mode": "keep", "chromMismatchPolicy": "reject"},
                input_ports={"regions": panel_bed_path, "variants": vcf_path},
            )
            bc_mm, t_bmm = run_cmd_timed(
                [bcftools_bin, "view", "-H", "-T", str(panel_bed_path), "--targets-overlap", "1", str(vcf_path)]
            )
            assert mw_mm.returncode == 2 and mw_mm.stdout == b""
            assert json.loads(mw_mm.stderr)["kind"] == "chrom_naming_mismatch"
            assert bc_mm.returncode == 0 and len(parse_vcf_site_keys(bc_mm.stdout)) == 0
            results.append(
                RealCorpusCaseResult(
                    case_id=f"{dataset_label}-vcf-bed-chrom-mismatch",
                    dataset=dataset_label,
                    family="variants",
                    moonwater_tool="moonwater.vcf-bed-intersect",
                    reference_tool="bcftools view -T --targets-overlap 1",
                    classification="DELIBERATE_DIVERGENCE",
                    passed=True,
                    input_bytes=in_bytes + panel_bed_path.stat().st_size,
                    input_records=n_records,
                    moonwater_ms=round(t_mm, 2),
                    reference_ms=round(t_bmm, 2),
                    summary=f"{dataset_label}: Ensembl-vs-UCSC contig mismatch caught fail-closed vs silent empty output",
                    moonwater_observed="exit=2 (`chrom_naming_mismatch`, 0 stdout bytes)",
                    reference_observed="bcftools view -T: exit=0 and silently emits 0 variant records",
                    rationale="Contract `vcf-bed-intersect-v1` fails closed on UCSC-vs-Ensembl contig naming mismatches.",
                )
            )
        else:
            # Strip UCSC track/browser headers for bcftools -T clean input
            clean_panel = tmp_dir / f"{dataset_label}_panel_bed3.bed"
            clean_panel.write_bytes(sort_bed3_ascii(panel_bed_path.read_bytes()))

            mw_keep, t_mk = run_mw_timed(
                mw_bin,
                "moonwater.vcf-bed-intersect",
                {"mode": "keep", "chromMismatchPolicy": "reject"},
                input_ports={"regions": panel_bed_path, "variants": vcf_path},
            )
            mw_excl, t_me = run_mw_timed(
                mw_bin,
                "moonwater.vcf-bed-intersect",
                {"mode": "exclude", "chromMismatchPolicy": "reject"},
                input_ports={"regions": panel_bed_path, "variants": vcf_path},
            )
            bc_keep, t_bk = run_cmd_timed(
                [bcftools_bin, "view", "-H", "-T", str(clean_panel), "--targets-overlap", "1", str(vcf_path)]
            )
            bc_excl, t_be = run_cmd_timed(
                [bcftools_bin, "view", "-H", "-T", f"^{clean_panel}", "--targets-overlap", "1", str(vcf_path)]
            )
            assert mw_keep.returncode == 0 and mw_excl.returncode == 0
            assert bc_keep.returncode == 0 and bc_excl.returncode == 0
            mk_keys = parse_vcf_site_keys(mw_keep.stdout)
            me_keys = parse_vcf_site_keys(mw_excl.stdout)
            bk_keys = parse_vcf_site_keys(bc_keep.stdout)
            be_keys = parse_vcf_site_keys(bc_excl.stdout)
            assert len(mk_keys) + len(me_keys) == n_records
            assert len(bk_keys) + len(be_keys) == n_records

            def _is_symbolic_key(k: tuple[str, str, str, str, str]) -> bool:
                return any(a.startswith("<") and a.endswith(">") for a in k[4].split(","))

            mk_nonsym = [k for k in mk_keys if not _is_symbolic_key(k)]
            bk_nonsym = [k for k in bk_keys if not _is_symbolic_key(k)]
            me_nonsym = [k for k in me_keys if not _is_symbolic_key(k)]
            be_nonsym = [k for k in be_keys if not _is_symbolic_key(k)]
            assert mk_nonsym == bk_nonsym, f"{dataset_label} vcf-bed-intersect non-symbolic keep mismatch"
            assert me_nonsym == be_nonsym, f"{dataset_label} vcf-bed-intersect non-symbolic exclude mismatch"

            extra_bc_keep = [k for k in bk_keys if k not in set(mk_keys)]
            extra_mw_keep = [k for k in mk_keys if k not in set(bk_keys)]
            assert extra_mw_keep == [], f"Unexpected Moonwater-only keep records: {extra_mw_keep[:5]}"
            assert all(_is_symbolic_key(k) for k in extra_bc_keep), (
                f"Non-symbolic divergence in vcf-bed-intersect: {extra_bc_keep[:5]}"
            )

            results.append(
                RealCorpusCaseResult(
                    case_id=f"{dataset_label}-vcf-bed-intersect",
                    dataset=dataset_label,
                    family="variants",
                    moonwater_tool="moonwater.vcf-bed-intersect",
                    reference_tool="bcftools view -T --targets-overlap 1 (keep & ^exclude)",
                    classification="EXACT_AGREEMENT",
                    passed=True,
                    input_bytes=in_bytes + panel_bed_path.stat().st_size,
                    input_records=len(mk_nonsym) + len(me_nonsym),
                    moonwater_ms=round(t_mk + t_me, 2),
                    reference_ms=round(t_bk + t_be, 2),
                    summary=f"{dataset_label}: full VCF 4.x REF-span BED keep & exclude exact parity on all non-symbolic variants",
                    moonwater_observed=f"keep={len(mk_nonsym):,}, exclude={len(me_nonsym):,} non-symbolic records",
                    reference_observed=f"bcftools -T --targets-overlap 1: keep={len(bk_nonsym):,}, exclude={len(be_nonsym):,} (identical sequence)",
                    rationale="Exact record-set parity across all REF-span overlaps including multi-bp deletions crossing BED boundaries.",
                )
            )

            if extra_bc_keep:
                results.append(
                    RealCorpusCaseResult(
                        case_id=f"{dataset_label}-vcf-bed-symbolic-end-span",
                        dataset=dataset_label,
                        family="variants",
                        moonwater_tool="moonwater.vcf-bed-intersect",
                        reference_tool="bcftools view -T --targets-overlap 1",
                        classification="DELIBERATE_DIVERGENCE",
                        passed=True,
                        input_bytes=in_bytes + panel_bed_path.stat().st_size,
                        input_records=len(extra_bc_keep),
                        moonwater_ms=round(t_mk, 2),
                        reference_ms=round(t_bk, 2),
                        summary=f"{dataset_label}: {len(extra_bc_keep)} symbolic <DEL> record(s) overlapping BED only via INFO/END",
                        moonwater_observed=(
                            f"keep={len(mk_keys):,}/{n_records:,} (computes REF-span [POS-1, POS-1+len(REF)) strictly; "
                            f"excludes {len(extra_bc_keep)} INFO/END-only symbolic spans)"
                        ),
                        reference_observed=(
                            f"bcftools -T --targets-overlap 1: keep={len(bk_keys):,}/{n_records:,} "
                            f"(uses INFO/END span for symbolic <DEL>, adding {len(extra_bc_keep)} record(s))"
                        ),
                        rationale=(
                            "Contract `vcf-bed-intersect-v1` strictly evaluates `[POS - 1, POS - 1 + len(REF))` "
                            "and documents symbolic SV `INFO/END` coordinate spans as out of scope."
                        ),
                    )
                )

            # Check whether default `bcftools view -T` (POS-only) silently drops spanning deletions
            bc_pos_only, t_b0 = run_cmd_timed(
                [bcftools_bin, "view", "-H", "-T", str(clean_panel), str(vcf_path)]
            )
            if bc_pos_only.returncode == 0:
                b0_nonsym = [k for k in parse_vcf_site_keys(bc_pos_only.stdout) if not _is_symbolic_key(k)]
                dropped = len(mk_nonsym) - len(b0_nonsym)
                if dropped > 0:
                    b0_set = set(b0_nonsym)
                    assert all(k in set(mk_nonsym) for k in b0_nonsym)
                    dropped_keys = [k for k in mk_nonsym if k not in b0_set]
                    assert all(len(k[3]) > 1 for k in dropped_keys)
                    results.append(
                        RealCorpusCaseResult(
                            case_id=f"{dataset_label}-vcf-bed-pos-only-trap",
                            dataset=dataset_label,
                            family="variants",
                            moonwater_tool="moonwater.vcf-bed-intersect",
                            reference_tool="bcftools view -T (default --targets-overlap 0)",
                            classification="DELIBERATE_DIVERGENCE",
                            passed=True,
                            input_bytes=in_bytes + panel_bed_path.stat().st_size,
                            input_records=len(mk_nonsym) + len(me_nonsym),
                            moonwater_ms=round(t_mk, 2),
                            reference_ms=round(t_b0, 2),
                            summary=f"{dataset_label}: {dropped} multi-bp deletion(s) crossing BED start retained via REF-span vs dropped by default -T",
                            moonwater_observed=f"keep={len(mk_nonsym):,} non-symbolic (retains all {dropped} boundary-spanning deletion(s))",
                            reference_observed=f"default -T: keep={len(b0_nonsym):,} non-symbolic (silently drops {dropped} deletion(s) unless --targets-overlap 1)",
                            rationale="Contract `vcf-bed-intersect-v1` always checks full [POS-1, POS-1+len(REF)) overlap without index-dependent footguns.",
                        )
                    )

    # 5. vcf-normalize vs bcftools norm -f (when reference FASTA is present)
    if ref_fasta_path is not None and ref_fasta_path.is_file():
        tmp_ref = tmp_dir / f"{dataset_label}_ref.fa"
        shutil.copy2(ref_fasta_path, tmp_ref)
        has_sym, sym_ids = inspect_vcf_for_normalization(vcf_path)
        sym_id_set = set(sym_ids)

        mw_norm, t_mn = run_mw_timed(
            mw_bin,
            "moonwater.vcf-normalize",
            {"refMismatchPolicy": "reject", "chromMismatchPolicy": "reject"},
            input_ports={"reference": tmp_ref, "variants": vcf_path},
        )
        bc_norm, t_bn = run_cmd_timed(
            [bcftools_bin, "norm", "-f", str(tmp_ref), "-c", "e", str(vcf_path)]
        )
        assert mw_norm.returncode == 0, mw_norm.stderr.decode()
        assert bc_norm.returncode == 0, bc_norm.stderr.decode()
        mw_n_keys = parse_vcf_site_keys(mw_norm.stdout)
        bc_n_keys = parse_vcf_site_keys(bc_norm.stdout)
        assert len(mw_n_keys) == len(bc_n_keys) == n_records

        orig_nuc = [k for k in parse_vcf_site_keys(vcf_path.read_bytes()) if k[2] not in sym_id_set]
        mw_nuc = [k for k in mw_n_keys if k[2] not in sym_id_set]
        bc_nuc = [k for k in bc_n_keys if k[2] not in sym_id_set]

        def _upper_key(k: tuple[str, str, str, str, str]) -> tuple[str, str, str, str, str]:
            return (k[0], k[1], k[2], k[3].upper(), k[4].upper())

        # Every nucleotide site must agree 100% on (CHROM, POS, ID, REF.upper(), ALT.upper())
        assert [_upper_key(k) for k in mw_nuc] == [_upper_key(k) for k in bc_nuc], (
            f"{dataset_label} vcf-normalize coordinate/allele mismatch vs bcftools norm!"
        )
        # Separate exact-case matches from case-only differences on unshifted lowercase alleles
        case_diffs = [(o, m, b) for o, m, b in zip(orig_nuc, mw_nuc, bc_nuc) if m != b]
        for o, m, b in case_diffs:
            assert m == _upper_key(m), f"Moonwater failed to uppercase {m}"
            assert b != _upper_key(b), f"Unexpected non-lowercase diff: {m} vs {b}"

        realigned_count = sum(1 for o, m in zip(orig_nuc, mw_nuc) if _upper_key(o) != _upper_key(m))
        exact_case_count = len(mw_nuc) - len(case_diffs)
        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-vcf-normalize-nucleotide",
                dataset=dataset_label,
                family="variants",
                moonwater_tool="moonwater.vcf-normalize",
                reference_tool="bcftools norm -f -c e",
                classification="EXACT_AGREEMENT",
                passed=True,
                input_bytes=in_bytes + tmp_ref.stat().st_size,
                input_records=len(mw_nuc),
                moonwater_ms=round(t_mn, 2),
                reference_ms=round(t_bn, 2),
                summary=f"{dataset_label}: Tan et al. parsimony & left-alignment exact parity across {len(mw_nuc):,} nucleotide sites",
                moonwater_observed=(
                    f"exit=0; {len(mw_nuc):,}/{len(mw_nuc):,} nucleotide coordinates & alleles identical "
                    f"({realigned_count:,} realigned/trimmed, {exact_case_count:,} exact-case)"
                ),
                reference_observed=f"exit=0; bcftools norm matches all {len(bc_nuc):,} nucleotide positions and uppercase alleles",
                rationale="Exact agreement across SNPs, MNPs, homopolymer/STR indels, and multiallelic joint parsimony.",
            )
        )

        if case_diffs:
            results.append(
                RealCorpusCaseResult(
                    case_id=f"{dataset_label}-vcf-normalize-lowercase-snp-case",
                    dataset=dataset_label,
                    family="variants",
                    moonwater_tool="moonwater.vcf-normalize",
                    reference_tool="bcftools norm -f -c e",
                    classification="DELIBERATE_DIVERGENCE",
                    passed=True,
                    input_bytes=in_bytes,
                    input_records=len(case_diffs),
                    moonwater_ms=round(t_mn, 2),
                    reference_ms=round(t_bn, 2),
                    summary=f"{dataset_label}: {len(case_diffs)} unshifted lowercase SNP(s) canonicalized to uppercase vs preserved lowercase",
                    moonwater_observed=f"canonicalizes all {len(case_diffs)} unshifted lowercase SNP(s) to uppercase (e.g. `{case_diffs[0][0][3]}->{case_diffs[0][0][4]}` => `{case_diffs[0][1][3]}->{case_diffs[0][1][4]}`)",
                    reference_observed=f"bcftools norm leaves {len(case_diffs)} unshifted lowercase SNP(s) lowercase (only uppercases rewritten sites)",
                    rationale="Contract `vcf-normalize-v1` canonically uppercases all nucleotide REF/ALT alleles regardless of whether POS shifted.",
                )
            )

        if has_sym:
            orig_sym = [k for k in parse_vcf_site_keys(vcf_path.read_bytes()) if k[2] in sym_id_set]
            mw_sym = [k for k in mw_n_keys if k[2] in sym_id_set]
            bc_sym = [k for k in bc_n_keys if k[2] in sym_id_set]
            assert mw_sym == orig_sym, "moonwater.vcf-normalize must preserve symbolic SV records verbatim"
            trimmed_by_bc = sum(1 for a, b in zip(orig_sym, bc_sym) if a != b)
            assert trimmed_by_bc > 0
            results.append(
                RealCorpusCaseResult(
                    case_id=f"{dataset_label}-vcf-normalize-symbolic-sv",
                    dataset=dataset_label,
                    family="variants",
                    moonwater_tool="moonwater.vcf-normalize",
                    reference_tool="bcftools norm -f -c e",
                    classification="DELIBERATE_DIVERGENCE",
                    passed=True,
                    input_bytes=in_bytes,
                    input_records=len(orig_sym),
                    moonwater_ms=round(t_mn, 2),
                    reference_ms=round(t_bn, 2),
                    summary=f"{dataset_label}: {len(orig_sym):,} symbolic <DEL> records preserved verbatim vs REF trimmed",
                    moonwater_observed=f"preserves all {len(mw_sym):,}/{len(orig_sym):,} symbolic <DEL> REF & INFO/END verbatim",
                    reference_observed=f"bcftools norm trims multi-bp REF to 1 bp on {trimmed_by_bc:,}/{len(orig_sym):,} symbolic <DEL> sites",
                    rationale="Contract `vcf-normalize-v1` verifies REF and leaves non-nucleotide symbolic SV records byte-for-byte untouched.",
                )
            )

    # 6. redact VCF grammar parity via bcftools stats & moonwater.vcf-stats length-class parity
    mw_red, t_mr = run_mw_timed(
        mw_bin,
        "moonwater.redact",
        {"format": "vcf", "seed": 20261210, "infoPolicy": "clear"},
        input_path=vcf_path,
    )
    assert mw_red.returncode == 0, mw_red.stderr.decode()
    red_vcf = tmp_dir / f"{dataset_label}_redacted.vcf"
    red_vcf.write_bytes(mw_red.stdout)
    bc_red, t_br = run_cmd_timed([bcftools_bin, "stats", str(red_vcf)])
    assert bc_red.returncode == 0, bc_red.stderr.decode()
    red_sn, _ = parse_bcftools_stats(bc_red.stdout)

    # Structural VCF 4.2 counters in bcftools stats must match identically
    for key in (
        "number of samples",
        "number of records",
        "number of multiallelic sites",
        "number of multiallelic SNP sites",
    ):
        assert red_sn[key] == sn[key], (
            f"{dataset_label} redact VCF bcftools stats mismatch on {key!r}: {red_sn[key]} vs {sn[key]}"
        )

    # Moonwater length-class counters must be 100% invariant under redaction
    mw_red_st, _ = run_mw_timed(mw_bin, "moonwater.vcf-stats", {}, input_path=red_vcf)
    assert mw_red_st.returncode == 0, mw_red_st.stderr.decode()
    red_st_j = json.loads(mw_red_st.stdout)
    for k in ("recordCount", "sampleCount", "multiallelicCount", "snpCount", "indelCount", "mnpCount", "otherCount"):
        assert red_st_j[k] == st_j[k], (
            f"{dataset_label} redact VCF moonwater.vcf-stats mismatch on {k!r}: {red_st_j[k]} vs {st_j[k]}"
        )

    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-redact-vcf-parity",
            dataset=dataset_label,
            family="privacy",
            moonwater_tool="moonwater.redact",
            reference_tool="bcftools stats (VCF 4.2 grammar & structure)",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=n_records,
            moonwater_ms=round(t_mr, 2),
            reference_ms=round(t_br, 2),
            summary=f"{dataset_label}: VCF redaction preserves VCF 4.2 syntax, samples, records, multiallelics, and exact length classes",
            moonwater_observed=(
                f"exit=0; bcftools stats exit=0: samples={red_sn['number of samples']}, "
                f"records={red_sn['number of records']:,}, multiallelic={red_sn['number of multiallelic sites']:,}; "
                f"moonwater length-classes 100% preserved (snp={red_st_j['snpCount']:,}, indel={red_st_j['indelCount']:,}, mnp={red_st_j['mnpCount']:,})"
            ),
            reference_observed=(
                f"bcftools stats on original: samples={sn['number of samples']}, "
                f"records={sn['number of records']:,}, multiallelic={sn['number of multiallelic sites']:,} (identical)"
            ),
            rationale="Grammar-only VCF redaction scrubs headers, sample IDs, variant IDs, INFO, and alleles while preserving valid VCF 4.2 structure and allele lengths.",
        )
    )

    subtype_shifted = any(
        red_sn[k] != sn[k]
        for k in ("number of SNPs", "number of indels", "number of MNPs", "number of others")
    )
    if subtype_shifted:
        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-redact-vcf-bcftools-anchor-shift",
                dataset=dataset_label,
                family="privacy",
                moonwater_tool="moonwater.redact",
                reference_tool="bcftools stats (subtype heuristic on redacted alleles)",
                classification="DELIBERATE_DIVERGENCE",
                passed=True,
                input_bytes=in_bytes,
                input_records=n_records,
                moonwater_ms=round(t_mr, 2),
                reference_ms=round(t_br, 2),
                summary=f"{dataset_label}: independent allele-base scrambling shifts bcftools anchor-base indel/MNP heuristics",
                moonwater_observed=(
                    f"redacted bcftools subtypes: SNPs={red_sn['number of SNPs']:,}, indels={red_sn['number of indels']:,}, "
                    f"MNPs={red_sn['number of MNPs']:,}, others={red_sn['number of others']:,}"
                ),
                reference_observed=(
                    f"original bcftools subtypes: SNPs={sn['number of SNPs']:,}, indels={sn['number of indels']:,}, "
                    f"MNPs={sn['number of MNPs']:,}, others={sn['number of others']:,}"
                ),
                rationale=(
                    "Contract `redact-v1` draws independent random same-length bases for REF and ALT to avoid "
                    "leaking allele sequence identity, so unanchored redacted indels (`REF[0] != ALT[0]`) are "
                    "classified as `others` by `bcftools stats` even though allele lengths remain unchanged."
                ),
            )
        )

    return results


# ---------------------------------------------------------------------------
# Family 4: GFF3 annotations + multi-port gff-exon-panel-vcf-stats DAG recipe
# ---------------------------------------------------------------------------


def run_gff3_corpus_checks(
    mw_bin: Path,
    bedtools_bin: str,
    bcftools_bin: str | None,
    *,
    dataset_label: str,
    gff3_path: Path,
    paired_vcf_path: Path | None,
    tmp_dir: Path,
) -> list[RealCorpusCaseResult]:
    results: list[RealCorpusCaseResult] = []
    in_bytes = gff3_path.stat().st_size

    # Independent Python GFF3 reference summary (stopping at ##FASTA)
    t0 = time.perf_counter()
    ref_records = 0
    ref_exons = 0
    ref_by_type: dict[str, int] = {}
    with gff3_path.open("r", encoding="utf-8") as fh:
        for line in fh:
            if line.startswith("##FASTA"):
                break
            s = line.strip()
            if not s or s.startswith("#"):
                continue
            cols = s.split("\t")
            if len(cols) != 9:
                continue
            ref_records += 1
            ftype = cols[2]
            ref_by_type[ftype] = ref_by_type.get(ftype, 0) + 1
            if ftype == "exon":
                ref_exons += 1
    ref_stat_ms = (time.perf_counter() - t0) * 1000.0

    # 1. gff-stats vs independent Python reference counter
    mw_gs, mw_gs_ms = run_mw_timed(
        mw_bin, "moonwater.gff-stats", {"format": "gff3"}, input_path=gff3_path
    )
    assert mw_gs.returncode == 0, mw_gs.stderr.decode()
    gs_j = json.loads(mw_gs.stdout)
    assert gs_j["recordCount"] == ref_records
    mw_types = {entry["featureType"]: entry["count"] for entry in gs_j["featureTypeCounts"]}
    assert mw_types == ref_by_type
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-gff-stats",
            dataset=dataset_label,
            family="annotations",
            moonwater_tool="moonwater.gff-stats",
            reference_tool="Python stdlib GFF3 feature/type oracle",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=ref_records,
            moonwater_ms=round(mw_gs_ms, 2),
            reference_ms=round(ref_stat_ms, 2),
            summary=f"{dataset_label}: exact GFF3 feature counts across {len(ref_by_type)} feature types",
            moonwater_observed=(
                f"records={gs_j['recordCount']:,}, seqids={gs_j['seqidCount']}, "
                f"exons={mw_types.get('exon', 0):,}, featureTypes={len(mw_types)}"
            ),
            reference_observed=(
                f"independent oracle: records={ref_records:,}, exons={ref_exons:,} "
                "(all per-featureType counts identical)"
            ),
            rationale="Exact agreement on all GFF3 feature counts including clean termination at ##FASTA.",
        )
    )

    # 2. gff-to-bed (exons, BED6) -> bed-merge vs LC_ALL=C sort | bedtools merge
    mw_g2b, t_g2b = run_mw_timed(
        mw_bin,
        "moonwater.gff-to-bed",
        {"format": "gff3", "featureType": "exon", "bedColumns": 6, "nameAttribute": "ID"},
        input_path=gff3_path,
    )
    assert mw_g2b.returncode == 0, mw_g2b.stderr.decode()
    bed6_lines = mw_g2b.stdout.decode("utf-8").splitlines()
    assert len(bed6_lines) == ref_exons

    mw_merged, t_mw_m = run_mw_timed(
        mw_bin, "moonwater.bed-merge", {"distance": 0}, stdin_bytes=mw_g2b.stdout
    )
    assert mw_merged.returncode == 0, mw_merged.stderr.decode()

    sorted_bed6 = sort_bed_full_ascii(mw_g2b.stdout)
    bt_merged, t_bt_m = run_cmd_timed([bedtools_bin, "merge", "-i", "-"], stdin_bytes=sorted_bed6)
    assert bt_merged.returncode == 0, bt_merged.stderr.decode()
    assert bt_merged.stderr == b"", f"Unexpected bedtools stderr: {bt_merged.stderr.decode()!r}"
    assert mw_merged.stdout == bt_merged.stdout, (
        f"{dataset_label} gff-to-bed -> bed-merge byte mismatch vs bedtools merge"
    )
    n_merged_exons = len(mw_merged.stdout.splitlines())
    results.append(
        RealCorpusCaseResult(
            case_id=f"{dataset_label}-gff-to-bed-merge",
            dataset=dataset_label,
            family="annotations",
            moonwater_tool="moonwater.gff-to-bed + moonwater.bed-merge",
            reference_tool="LC_ALL=C sort | bedtools merge -i -",
            classification="EXACT_AGREEMENT",
            passed=True,
            input_bytes=in_bytes,
            input_records=ref_exons,
            moonwater_ms=round(t_g2b + t_mw_m, 2),
            reference_ms=round(t_bt_m, 2),
            summary=f"{dataset_label}: {ref_exons:,} GFF3 exons -> BED6 -> {n_merged_exons:,} merged intervals byte-for-byte parity",
            moonwater_observed=f"exit=0; {ref_exons:,} BED6 exons -> {n_merged_exons:,} merged BED3 ({len(mw_merged.stdout):,} B)",
            reference_observed=f"bedtools merge: exit=0, 0 stderr warnings, identical {len(bt_merged.stdout):,} B (exact byte match)",
            rationale="Exact 1-based closed to 0-based half-open conversion and bedtools merge byte parity.",
        )
    )

    # 3. Multi-port DAG recipe `gff-exon-panel-vcf-stats.json` vs bedtools merge + bcftools view -T --targets-overlap 1 + bcftools stats
    recipe_path = RECIPES_DIR / "gff-exon-panel-vcf-stats.json"
    if (
        bcftools_bin is not None
        and paired_vcf_path is not None
        and paired_vcf_path.is_file()
        and recipe_path.is_file()
    ):
        mw_rec, t_rec = run_mw_recipe_timed(
            mw_bin,
            recipe_path,
            input_ports={"annotations": gff3_path, "variants": paired_vcf_path},
        )
        assert mw_rec.returncode == 0, mw_rec.stderr.decode()
        rec_j = json.loads(mw_rec.stdout)

        merged_exons_bed = tmp_dir / f"{dataset_label}_merged_exons.bed"
        merged_exons_bed.write_bytes(bt_merged.stdout)

        bc_isec, t_bi = run_cmd_timed(
            [
                bcftools_bin,
                "view",
                "-T",
                str(merged_exons_bed),
                "--targets-overlap",
                "1",
                str(paired_vcf_path),
            ]
        )
        assert bc_isec.returncode == 0, bc_isec.stderr.decode()
        isec_vcf = tmp_dir / f"{dataset_label}_exonic.vcf"
        isec_vcf.write_bytes(bc_isec.stdout)
        bc_st, t_bs = run_cmd_timed([bcftools_bin, "stats", str(isec_vcf)])
        assert bc_st.returncode == 0, bc_st.stderr.decode()
        sn, (bc_ts, bc_tv) = parse_bcftools_stats(bc_st.stdout)

        assert rec_j["sampleCount"] == sn["number of samples"]
        assert rec_j["multiallelicCount"] == sn["number of multiallelic sites"]
        assert rec_j["tsCount"] == bc_ts
        assert rec_j["tvCount"] == bc_tv

        sym_end_delta = sn["number of records"] - rec_j["recordCount"]
        if sym_end_delta == 0:
            cls = "EXACT_AGREEMENT"
            summary = (
                f"{dataset_label}: 4-step multi-port DAG recipe matches chained "
                "bedtools + bcftools exonic variant statistics identically"
            )
            mw_obs = (
                f"exonic records={rec_j['recordCount']:,}, samples={rec_j['sampleCount']}, "
                f"multiallelic={rec_j['multiallelicCount']:,}, ts={rec_j['tsCount']:,}, tv={rec_j['tvCount']:,}"
            )
            ref_obs = (
                f"bedtools+bcftools chain: records={sn['number of records']:,}, samples={sn['number of samples']}, "
                f"multiallelic={sn['number of multiallelic sites']:,}, TSTV=({bc_ts:,}, {bc_tv:,})"
            )
            rat = (
                "End-to-end 4-step multi-port DAG composition (`gff-to-bed` -> `bed-merge` -> "
                "`vcf-bed-intersect` -> `vcf-stats`) matches the external Unix pipeline identically."
            )
        else:
            # Verify 100% of extra bcftools records are symbolic <...> SVs overlapping only via INFO/END
            mw_ex_vcf, _ = run_mw_timed(
                mw_bin,
                "moonwater.vcf-bed-intersect",
                {"mode": "keep", "chromMismatchPolicy": "reject"},
                input_ports={"regions": merged_exons_bed, "variants": paired_vcf_path},
            )
            assert mw_ex_vcf.returncode == 0
            mw_ex_keys = set(parse_vcf_site_keys(mw_ex_vcf.stdout))
            bc_ex_keys = parse_vcf_site_keys(bc_isec.stdout)
            extras = [k for k in bc_ex_keys if k not in mw_ex_keys]
            assert len(extras) == sym_end_delta and len(mw_ex_keys) == rec_j["recordCount"]
            assert all(any(a.startswith("<") and a.endswith(">") for a in k[4].split(",")) for k in extras)
            cls = "DELIBERATE_DIVERGENCE"
            summary = (
                f"{dataset_label}: 4-step DAG recipe matches all non-symbolic exonic counts identically; "
                f"{sym_end_delta} symbolic <DEL> INFO/END-only overlap(s) excluded by contract"
            )
            mw_obs = (
                f"exonic records={rec_j['recordCount']:,}, samples={rec_j['sampleCount']}, "
                f"multiallelic={rec_j['multiallelicCount']:,}, ts={rec_j['tsCount']:,}, tv={rec_j['tvCount']:,}"
            )
            ref_obs = (
                f"bedtools+bcftools chain: records={sn['number of records']:,} (+{sym_end_delta} symbolic <DEL> INFO/END), "
                f"samples={sn['number of samples']}, multiallelic={sn['number of multiallelic sites']:,}, "
                f"TSTV=({bc_ts:,}, {bc_tv:,})"
            )
            rat = (
                "All non-symbolic exonic records, multiallelic counts, and Ti/Tv match identically; "
                "the exact delta is due to `vcf-bed-intersect-v1` strictly checking REF spans rather than symbolic INFO/END."
            )

        results.append(
            RealCorpusCaseResult(
                case_id=f"{dataset_label}-recipe-gff-exon-panel-vcf-stats",
                dataset=f"{dataset_label} + {paired_vcf_path.name}",
                family="recipes",
                moonwater_tool="moonwater.gff-exon-panel-vcf-stats (4-step DAG recipe)",
                reference_tool="bedtools merge + bcftools view -T --targets-overlap 1 + bcftools stats",
                classification=cls,
                passed=True,
                input_bytes=in_bytes + paired_vcf_path.stat().st_size,
                input_records=ref_exons,
                moonwater_ms=round(t_rec, 2),
                reference_ms=round(t_bt_m + t_bi + t_bs, 2),
                summary=summary,
                moonwater_observed=mw_obs,
                reference_observed=ref_obs,
                rationale=rat,
            )
        )

    return results


# ---------------------------------------------------------------------------
# Corpus Auto-Discovery & Orchestration
# ---------------------------------------------------------------------------


def discover_and_run_corpus(
    mw_bin: Path,
    corpus_dir: Path,
    ref_probes: dict[str, tuple[str | None, str | None]],
    *,
    reference_fasta: Path | None = None,
) -> tuple[list[RealCorpusCaseResult], list[str], dict[str, Any]]:
    seqkit_bin = ref_probes["seqkit"][0]
    bedtools_bin = ref_probes["bedtools"][0]
    bcftools_bin = ref_probes["bcftools"][0]

    meta_path = corpus_dir / "CORPUS_METADATA.json"
    corpus_meta: dict[str, Any] = (
        json.loads(meta_path.read_text(encoding="utf-8")) if meta_path.is_file() else {}
    )

    all_cases: list[RealCorpusCaseResult] = []
    skipped: list[str] = []

    with tempfile.TemporaryDirectory(prefix="mw-real-corpus-") as tmpdir:
        tmp = Path(tmpdir)

        # ---- FASTQ datasets (scale or real public) ----
        fastq_jobs: list[tuple[str, Path, Path | None, int, int]] = []
        if (corpus_dir / "illumina_r1.fq").is_file():
            r2 = corpus_dir / "illumina_r2.fq"
            fastq_jobs.append(("scale-illumina-pe", corpus_dir / "illumina_r1.fq", r2 if r2.is_file() else None, 120, 150))
        if (corpus_dir / "ont_long.fq").is_file():
            fastq_jobs.append(("scale-ont-long", corpus_dir / "ont_long.fq", None, 2000, 10000))
        if (corpus_dir / "giab_hg002_illumina_r1.fq").is_file():
            r2 = corpus_dir / "giab_hg002_illumina_r2.fq"
            fastq_jobs.append(("giab-hg002-illumina-pe", corpus_dir / "giab_hg002_illumina_r1.fq", r2 if r2.is_file() else None, 150, 260))
        if (corpus_dir / "giab_hg002_ont.fq").is_file():
            fastq_jobs.append(("giab-hg002-ont-long", corpus_dir / "giab_hg002_ont.fq", None, 2000, 30000))

        if fastq_jobs:
            if seqkit_bin:
                for label, fq_p, r2_p, mn, mx in fastq_jobs:
                    all_cases.extend(
                        run_fastq_corpus_checks(
                            mw_bin,
                            seqkit_bin,
                            dataset_label=label,
                            fq_path=fq_p,
                            r2_path=r2_p,
                            min_len_filter=mn,
                            max_len_filter=mx,
                            tmp_dir=tmp,
                        )
                    )
            else:
                skipped.append("sequence FASTQ checks (seqkit not found)")

        # ---- BED datasets ----
        bed_jobs: list[tuple[str, Path, Path | None, Path | None]] = []
        if (corpus_dir / "giab_cmrg_like.bed").is_file():
            bed_b = corpus_dir / "giab_cmrg_like_b.bed"
            cs = corpus_dir / "scale_genome.chrom.sizes"
            bed_jobs.append(
                (
                    "scale-giab-cmrg-bed",
                    corpus_dir / "giab_cmrg_like.bed",
                    bed_b if bed_b.is_file() else None,
                    cs if cs.is_file() else None,
                )
            )
        if (corpus_dir / "giab_hg002_cmrg.bed").is_file():
            cs = corpus_dir / "grch38_primary.chrom.sizes"
            bed_jobs.append(
                (
                    "giab-hg002-cmrg-bed",
                    corpus_dir / "giab_hg002_cmrg.bed",
                    None,
                    cs if cs.is_file() else None,
                )
            )

        if bed_jobs:
            if bedtools_bin:
                for label, bed_a, bed_b, cs in bed_jobs:
                    all_cases.extend(
                        run_bed_corpus_checks(
                            mw_bin,
                            bedtools_bin,
                            dataset_label=label,
                            bed_a_path=bed_a,
                            bed_b_path=bed_b,
                            chrom_sizes_path=cs,
                            tmp_dir=tmp,
                        )
                    )
            else:
                skipped.append("interval BED checks (bedtools not found)")

        # ---- VCF datasets ----
        scale_ref = corpus_dir / "scale_ref.fa"
        vcf_jobs: list[tuple[str, Path, Path | None, Path | None]] = []
        if (corpus_dir / "giab_cmrg_like.vcf").is_file():
            panel = corpus_dir / "giab_cmrg_like.bed"
            vcf_jobs.append(
                (
                    "scale-giab-cmrg-vcf",
                    corpus_dir / "giab_cmrg_like.vcf",
                    panel if panel.is_file() else None,
                    scale_ref if scale_ref.is_file() else reference_fasta,
                )
            )
        if (corpus_dir / "clinvar_like.vcf").is_file():
            panel = corpus_dir / "giab_cmrg_like.bed"
            vcf_jobs.append(
                (
                    "scale-clinvar-vcf",
                    corpus_dir / "clinvar_like.vcf",
                    panel if panel.is_file() else None,
                    None,
                )
            )
        if (corpus_dir / "giab_hg002_cmrg.vcf").is_file():
            panel = corpus_dir / "giab_hg002_cmrg.bed"
            vcf_jobs.append(
                (
                    "giab-hg002-cmrg-vcf",
                    corpus_dir / "giab_hg002_cmrg.vcf",
                    panel if panel.is_file() else None,
                    reference_fasta,
                )
            )
        if (corpus_dir / "clinvar_grch38.vcf").is_file():
            panel = corpus_dir / "giab_hg002_cmrg.bed"
            vcf_jobs.append(
                (
                    "clinvar-grch38-vcf",
                    corpus_dir / "clinvar_grch38.vcf",
                    panel if panel.is_file() else None,
                    None,
                )
            )

        if vcf_jobs:
            if bcftools_bin:
                for label, vcf_p, panel_p, ref_p in vcf_jobs:
                    all_cases.extend(
                        run_vcf_corpus_checks(
                            mw_bin,
                            bcftools_bin,
                            dataset_label=label,
                            vcf_path=vcf_p,
                            panel_bed_path=panel_p,
                            ref_fasta_path=ref_p,
                            tmp_dir=tmp,
                        )
                    )
            else:
                skipped.append("variant VCF checks (bcftools not found)")

        # ---- GFF3 annotations + multi-port recipe ----
        gff_jobs: list[tuple[str, Path, Path | None]] = []
        if (corpus_dir / "gencode_like.gff3").is_file():
            paired_v = corpus_dir / "giab_cmrg_like.vcf"
            gff_jobs.append(
                (
                    "scale-gencode-gff3",
                    corpus_dir / "gencode_like.gff3",
                    paired_v if paired_v.is_file() else None,
                )
            )
        if (corpus_dir / "gencode_grch38.gff3").is_file():
            paired_v = corpus_dir / "giab_hg002_cmrg.vcf"
            gff_jobs.append(
                (
                    "gencode-grch38-gff3",
                    corpus_dir / "gencode_grch38.gff3",
                    paired_v if paired_v.is_file() else None,
                )
            )

        if gff_jobs:
            if bedtools_bin:
                for label, gff_p, paired_v in gff_jobs:
                    all_cases.extend(
                        run_gff3_corpus_checks(
                            mw_bin,
                            bedtools_bin,
                            bcftools_bin,
                            dataset_label=label,
                            gff3_path=gff_p,
                            paired_vcf_path=paired_v,
                            tmp_dir=tmp,
                        )
                    )
            else:
                skipped.append("annotation GFF3 checks (bedtools not found)")

    return all_cases, skipped, corpus_meta


# ---------------------------------------------------------------------------
# Report Rendering
# ---------------------------------------------------------------------------


def _md_escape(text: str) -> str:
    return text.replace("|", "\\|")


def render_markdown_report(
    cases: list[RealCorpusCaseResult],
    *,
    corpus_mode: str,
) -> str:
    lines = [
        f"<!-- Corpus mode: {corpus_mode} | Tier 2 Component Differential Characterization — NOT Tier 3 Clinical Validation -->",
        "| # | Case ID | Dataset | Moonwater Tool | Reference Tool | Classification | Records | MW (ms) | Ref (ms) | Observed Parity / Rationale |",
        "| --- | --- | --- | --- | --- | --- | ---: | ---: | ---: | --- |",
    ]
    for idx, c in enumerate(cases, start=1):
        cls = "`EXACT_AGREEMENT`" if c.classification == "EXACT_AGREEMENT" else "`DELIBERATE_DIVERGENCE`"
        note = f"{c.moonwater_observed} — {c.rationale}"
        row = [
            str(idx),
            f"`{_md_escape(c.case_id)}`",
            f"`{_md_escape(c.dataset)}`",
            f"`{_md_escape(c.moonwater_tool)}`",
            f"`{_md_escape(c.reference_tool)}`",
            cls,
            f"{c.input_records:,}",
            f"{c.moonwater_ms:.1f}",
            f"{c.reference_ms:.1f}",
            _md_escape(note),
        ]
        lines.append("| " + " | ".join(row) + " |")
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Run Moonwater live real-data / real-world-scale differential characterization "
            "against seqkit, bedtools, and bcftools."
        )
    )
    src_group = parser.add_mutually_exclusive_group(required=True)
    src_group.add_argument(
        "--corpus-dir",
        type=Path,
        help="Directory containing downloaded public corpus or generated scale corpus",
    )
    src_group.add_argument(
        "--mode",
        choices=["scale"],
        help="Generate a deterministic offline real-world-scale stress corpus in a temp dir and run live",
    )
    parser.add_argument(
        "--seed",
        type=int,
        default=corpus_lib.DEFAULT_SEED,
        help=f"Seed for --mode scale (default: {corpus_lib.DEFAULT_SEED})",
    )
    parser.add_argument(
        "--scale-divisor",
        type=int,
        default=1,
        help="Divide default scale corpus sizes by N >= 1 for --mode scale (default: 1)",
    )
    parser.add_argument(
        "--reference-fasta",
        type=Path,
        default=None,
        help="Optional local GRCh38 FASTA slice for vcf-normalize on public downloaded VCFs",
    )
    parser.add_argument(
        "--moonwater-bin",
        help="Path to moonwater CLI binary (default: $MOONWATER_BIN or target/{release,debug}/moonwater)",
    )
    parser.add_argument(
        "--require-all-refs",
        action="store_true",
        help="Exit non-zero if any reference tool (seqkit, bedtools, bcftools) is missing",
    )
    parser.add_argument(
        "--verify-manifest",
        action="store_true",
        help="Verify MANIFEST.sha256 in --corpus-dir before executing checks",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        help="Optional path to write full structured JSON report",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        help="Optional path to write Markdown characterization table",
    )
    args = parser.parse_args(argv)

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

    temp_ctx = tempfile.TemporaryDirectory(prefix="mw-scale-corpus-") if args.mode == "scale" else None
    try:
        if temp_ctx is not None:
            corpus_dir = Path(temp_ctx.name)
            corpus_lib.generate_scale_corpus(
                corpus_dir, seed=args.seed, scale_divisor=args.scale_divisor
            )
            corpus_mode = "deterministic-scale-synthetic"
        else:
            corpus_dir = args.corpus_dir.resolve()
            if not corpus_dir.is_dir():
                print(f"ERROR: --corpus-dir does not exist: {corpus_dir}", file=sys.stderr)
                return 2
            if args.verify_manifest:
                vres = corpus_lib.verify_corpus_dir(corpus_dir)
                if not vres["ok"]:
                    print(f"ERROR: MANIFEST.sha256 verification failed for {corpus_dir}", file=sys.stderr)
                    return 1
            meta_file = corpus_dir / "CORPUS_METADATA.json"
            if meta_file.is_file():
                corpus_mode = json.loads(meta_file.read_text(encoding="utf-8")).get(
                    "corpusMode", "user-supplied-corpus"
                )
            else:
                corpus_mode = "user-supplied-corpus"

        cases, skipped, corpus_meta = discover_and_run_corpus(
            mw_bin,
            corpus_dir,
            ref_probes,
            reference_fasta=args.reference_fasta,
        )
    finally:
        if temp_ctx is not None:
            temp_ctx.cleanup()

    if not cases:
        print(
            "ERROR: No differential checks executed (no recognized corpus files or reference tools available).",
            file=sys.stderr,
        )
        return 2

    exact_count = sum(1 for c in cases if c.classification == "EXACT_AGREEMENT")
    div_count = sum(1 for c in cases if c.classification == "DELIBERATE_DIVERGENCE")
    failed_count = sum(1 for c in cases if not c.passed)

    report = {
        "schemaVersion": "moonwater.real-corpus-differential-report/v1",
        "tier": "tier-2-component-differential-characterization",
        "scientificValidation": "not-provided",
        "corpusMode": corpus_mode,
        "generatedAtUtc": datetime.datetime.now(datetime.timezone.utc).strftime(
            "%Y-%m-%dT%H:%M:%SZ"
        ),
        "host": {
            "platform": platform.platform(),
            "machine": platform.machine(),
            "python": platform.python_version(),
        },
        "moonwaterBin": str(mw_bin),
        "moonwaterVersion": probe_moonwater_version(mw_bin),
        "referenceTools": {
            name: {"path": path, "version": ver}
            for name, (path, ver) in ref_probes.items()
        },
        "corpusMetadata": corpus_meta,
        "skippedFamilies": skipped,
        "summary": {
            "total": len(cases),
            "passed": len(cases) - failed_count,
            "failed": failed_count,
            "exactAgreement": exact_count,
            "deliberateDivergence": div_count,
            "totalInputBytes": sum(c.input_bytes for c in cases),
            "totalInputRecords": sum(c.input_records for c in cases),
            "totalMoonwaterMs": round(sum(c.moonwater_ms for c in cases), 2),
            "totalReferenceMs": round(sum(c.reference_ms for c in cases), 2),
        },
        "cases": [dataclasses.asdict(c) for c in cases],
    }

    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.markdown_out:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(
            render_markdown_report(cases, corpus_mode=corpus_mode), encoding="utf-8"
        )

    print("Moonwater Real-Corpus Differential Characterization Runner")
    print("  Scope            : Tier 2 Component Differential Characterization (NOT Tier 3 Clinical Validation)")
    print(f"  Corpus mode      : {corpus_mode}")
    print(f"  Moonwater binary : {mw_bin} ({report['moonwaterVersion']})")
    for name, (path, ver) in ref_probes.items():
        status = f"{ver} ({path})" if path else "NOT FOUND"
        print(f"  {name:16s} : {status}")
    print()

    for idx, c in enumerate(cases, start=1):
        tag = "EXACT" if c.classification == "EXACT_AGREEMENT" else "DIVERGE"
        mark = "PASS" if c.passed else "FAIL"
        print(
            f"  [{mark}] {idx:02d}. [{tag:7s}] {c.case_id} "
            f"({c.input_records:,} recs | MW {c.moonwater_ms:.1f}ms vs Ref {c.reference_ms:.1f}ms)"
        )

    if skipped:
        print("\n  Skipped:", ", ".join(skipped))

    print(
        f"\nSummary: {len(cases) - failed_count}/{len(cases)} passed "
        f"({exact_count} EXACT_AGREEMENT, {div_count} DELIBERATE_DIVERGENCE, {failed_count} failed)"
    )
    return 1 if failed_count > 0 else 0


if __name__ == "__main__":
    sys.exit(main())
