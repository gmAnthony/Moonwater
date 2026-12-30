#!/usr/bin/env python3
"""Independent pure-Python Tan, Abecasis & Kang (2015) oracle & live bcftools norm
differential verifier for `moonwater.vcf-normalize` v0.1.0.

Cross-checks:
  1. Independent pure-Python Tan et al. Algorithm 1 reference implementation
  2. Standalone `moonwater-vcf-normalize -v <VCF> -f <FASTA> ...`
  3. Unified `moonwater run moonwater.vcf-normalize --input-port reference=... --input-port variants=...`
  4. Live `bcftools norm -f <FASTA> -c e` and `-c x` (when `bcftools` is on PATH)

Covers all canonical fixtures, POS=1 boundaries, multiallelic sites, wrapped
FASTA lines, non-nucleotide pass-through (*, <DEL>, ., breakends), REF mismatch
reject/skip policies, silent chrom-naming mismatch guardrail (0 leaked bytes),
coordinate-out-of-bounds rejection, and seeded randomized repeat/homopolymer
stress trials.
"""

from __future__ import annotations

import json
import random
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURES = REPO_ROOT / "crates" / "vcf-normalize" / "fixtures"
NUC_BASES = set("ACGTNacgtn")


def normalize_chrom(chrom: str) -> str:
    lower = chrom.lower()
    stripped = lower[3:] if len(lower) > 3 and lower.startswith("chr") else lower
    return "m" if stripped == "mt" else stripped


def is_nucleotide(allele: str) -> bool:
    return bool(allele) and all(ch in NUC_BASES for ch in allele)


def parse_fasta(data: bytes) -> dict[str, str]:
    contigs: dict[str, str] = {}
    cur_name: str | None = None
    chunks: list[str] = []
    for raw_line in data.splitlines():
        if not raw_line:
            continue
        if raw_line.startswith(b">"):
            if cur_name is not None:
                contigs[cur_name] = "".join(chunks)
            header = raw_line[1:].decode("ascii")
            token = header.split()[0] if header and not header[0].isspace() else ""
            if not token:
                raise ValueError("invalid_chrom")
            if token in contigs:
                raise ValueError(f"duplicate_chrom:{token}")
            cur_name = token
            chunks = []
        else:
            if cur_name is None:
                raise ValueError("missing_header")
            chunks.append(raw_line.decode("ascii").upper())
    if cur_name is not None:
        contigs[cur_name] = "".join(chunks)
    if not contigs:
        raise ValueError("empty_reference")
    return contigs


def oracle_normalize(
    vcf_bytes: bytes,
    fasta_bytes: bytes,
    ref_mismatch_policy: str = "reject",
    chrom_mismatch_policy: str = "reject",
) -> bytes:
    reference = parse_fasta(fasta_bytes)
    norm_to_min: dict[str, str] = {}
    for chrom in sorted(reference):
        norm_to_min.setdefault(normalize_chrom(chrom), chrom)

    lines = vcf_bytes.splitlines()
    out_lines: list[bytes] = []
    header_done = False
    matched_exact = False

    for raw in lines:
        if not header_done:
            if not raw and not out_lines:
                continue
            out_lines.append(raw)
            if raw.startswith(b"#CHROM\t"):
                header_done = True
            continue

        cols = raw.decode("ascii").split("\t")
        chrom = cols[0]
        pos = int(cols[1])
        ref = cols[3]
        alt_raw = cols[4]

        if chrom not in reference:
            if not matched_exact and chrom_mismatch_policy == "reject":
                if normalize_chrom(chrom) in norm_to_min:
                    raise ValueError("chrom_naming_mismatch")
            raise ValueError(f"unknown_chrom:{chrom}")
        matched_exact = True

        seq = reference[chrom]
        start0 = pos - 1
        end0 = start0 + len(ref)
        if end0 > len(seq):
            raise ValueError("coordinate_out_of_bounds")

        if ref.upper() != seq[start0:end0]:
            if ref_mismatch_policy == "reject":
                raise ValueError("ref_mismatch")
            continue

        alts = alt_raw.split(",")
        if alt_raw == "." or not is_nucleotide(ref) or not all(is_nucleotide(a) for a in alts):
            out_lines.append(raw)
            continue

        alleles = [ref.upper()] + [a.upper() for a in alts]
        if all(a == alleles[0] for a in alleles[1:]):
            out_lines.append(raw)
            continue

        # Exact Tan, Abecasis & Kang (2015) Algorithm 1
        while all(a[-1] == alleles[0][-1] for a in alleles):
            last_base = alleles[0][-1]
            alleles = [a[:-1] for a in alleles]
            if any(len(a) == 0 for a in alleles):
                if pos == 1:
                    alleles = [a + last_base for a in alleles]
                    break
                pos -= 1
                left_base = seq[pos - 1]
                alleles = [left_base + a for a in alleles]

        while all(len(a) >= 2 and a[0] == alleles[0][0] for a in alleles):
            alleles = [a[1:] for a in alleles]
            pos += 1

        new_ref = alleles[0]
        new_alt = ",".join(alleles[1:])
        if pos == int(cols[1]) and new_ref == ref and new_alt == alt_raw:
            out_lines.append(raw)
        else:
            cols[1] = str(pos)
            cols[3] = new_ref
            cols[4] = new_alt
            out_lines.append("\t".join(cols).encode("ascii"))

    return b"\n".join(out_lines) + b"\n"


def run_standalone(
    bin_path: Path,
    vcf_path: Path,
    ref_path: Path,
    ref_mismatch: str = "reject",
    chrom_mismatch: str = "reject",
) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        [
            str(bin_path),
            "-v",
            str(vcf_path),
            "-f",
            str(ref_path),
            "--ref-mismatch",
            ref_mismatch,
            "--chrom-mismatch",
            chrom_mismatch,
        ],
        capture_output=True,
        check=False,
    )


def run_unified(
    bin_path: Path,
    vcf_path: Path,
    ref_path: Path,
    ref_mismatch: str = "reject",
    chrom_mismatch: str = "reject",
) -> subprocess.CompletedProcess[bytes]:
    cfg = json.dumps(
        {
            "chromMismatchPolicy": chrom_mismatch,
            "refMismatchPolicy": ref_mismatch,
        },
        separators=(",", ":"),
    )
    return subprocess.run(
        [
            str(bin_path),
            "run",
            "moonwater.vcf-normalize",
            "--config",
            cfg,
            "--input-port",
            f"reference={ref_path}",
            "--input-port",
            f"variants={vcf_path}",
        ],
        capture_output=True,
        check=False,
    )


def extract_vcf_records(
    vcf_bytes: bytes, *, upper_alleles: bool = False
) -> list[tuple[str, str, str, str, str]]:
    """Return list of (CHROM, POS, ID, REF, ALT) tuples from VCF data lines."""
    out: list[tuple[str, str, str, str, str]] = []
    for line in vcf_bytes.decode("ascii").splitlines():
        if not line or line.startswith("#"):
            continue
        cols = line.split("\t")
        ref = cols[3].upper() if upper_alleles else cols[3]
        alt = cols[4].upper() if upper_alleles else cols[4]
        out.append((cols[0], cols[1], cols[2], ref, alt))
    return out


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("bcftools") is None:
        print("ERROR: bcftools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    build = subprocess.run(
        [
            "cargo",
            "build",
            "-p",
            "moonwater-vcf-normalize",
            "-p",
            "moonwater-cli",
            "--locked",
        ],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    if build.returncode != 0:
        print(build.stderr, file=sys.stderr)
        return build.returncode

    standalone = REPO_ROOT / "target" / "debug" / "moonwater-vcf-normalize"
    unified = REPO_ROOT / "target" / "debug" / "moonwater"
    bcftools = shutil.which("bcftools")

    ref_path = FIXTURES / "reference.fa"
    ref_bytes = ref_path.read_bytes()

    # 1. Verify standard fixture against Python oracle + expected golden + standalone + unified
    variants_path = FIXTURES / "variants.vcf"
    expected_norm = (FIXTURES / "expected-normalized.vcf").read_bytes()
    oracle_out = oracle_normalize(variants_path.read_bytes(), ref_bytes)
    assert oracle_out == expected_norm, "Python oracle diverged from expected-normalized.vcf"

    s_res = run_standalone(standalone, variants_path, ref_path)
    u_res = run_unified(unified, variants_path, ref_path)
    assert s_res.returncode == 0, s_res.stderr.decode()
    assert u_res.returncode == 0, u_res.stderr.decode()
    assert s_res.stdout == expected_norm
    assert u_res.stdout == expected_norm

    # 2. Verify refMismatchPolicy = skip and reject
    mm_path = FIXTURES / "variants-ref-mismatch.vcf"
    expected_skip = (FIXTURES / "expected-ref-mismatch-skip.vcf").read_bytes()
    assert oracle_normalize(mm_path.read_bytes(), ref_bytes, ref_mismatch_policy="skip") == expected_skip

    s_skip = run_standalone(standalone, mm_path, ref_path, ref_mismatch="skip")
    u_skip = run_unified(unified, mm_path, ref_path, ref_mismatch="skip")
    assert s_skip.returncode == 0 and s_skip.stdout == expected_skip
    assert u_skip.returncode == 0 and u_skip.stdout == expected_skip

    s_rej = run_standalone(standalone, mm_path, ref_path, ref_mismatch="reject")
    u_rej = run_unified(unified, mm_path, ref_path, ref_mismatch="reject")
    assert s_rej.returncode == 2
    assert u_rej.returncode == 2
    u_rej_err = json.loads(u_rej.stderr.decode())
    assert u_rej_err["kind"] == "ref_mismatch"
    assert u_rej_err["port"] == "variants"
    assert u_rej_err["tool"] == "moonwater.vcf-normalize"

    # 3. Verify silent chrom_naming_mismatch leaks 0 bytes
    cm_path = FIXTURES / "variants-chrom-mismatch.vcf"
    s_cm = run_standalone(standalone, cm_path, ref_path)
    u_cm = run_unified(unified, cm_path, ref_path)
    assert s_cm.returncode == 2 and s_cm.stdout == b""
    assert u_cm.returncode == 2 and u_cm.stdout == b""
    assert json.loads(u_cm.stderr.decode())["kind"] == "chrom_naming_mismatch"

    # 4. Verify coordinate_out_of_bounds
    oob_path = FIXTURES / "variants-oob.vcf"
    s_oob = run_standalone(standalone, oob_path, ref_path)
    u_oob = run_unified(unified, oob_path, ref_path)
    assert s_oob.returncode == 2 and s_oob.stdout == b""
    assert u_oob.returncode == 2 and u_oob.stdout == b""
    assert json.loads(u_oob.stderr.decode())["kind"] == "coordinate_out_of_bounds"

    # 5. Live bcftools norm 1.19 cross-check on fixture records (all nucleotide + * + breakend)
    bcftools_checked = 0
    if bcftools:
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            tmp_ref = td_path / "reference.fa"
            tmp_ref.write_bytes(ref_bytes)
            # Filter out symbolic <DEL> (documented divergence where bcftools trims REF on <DEL>)
            compat_lines = [
                line
                for line in variants_path.read_text(encoding="ascii").splitlines()
                if "<DEL>" not in line
            ]
            compat_vcf = td_path / "compat.vcf"
            compat_vcf.write_text("\n".join(compat_lines) + "\n", encoding="ascii")

            bcf = subprocess.run(
                [bcftools, "norm", "-f", str(tmp_ref), "-c", "e", "-O", "v", str(compat_vcf)],
                capture_output=True,
                check=False,
            )
            assert bcf.returncode == 0, bcf.stderr.decode()
            mw_compat = run_standalone(standalone, compat_vcf, ref_path)
            assert mw_compat.returncode == 0
            # bcftools norm buffers and sorts records within its realignment window (-w);
            # moonwater.vcf-normalize preserves exact input order, so compare exact
            # (CHROM, POS, ID, REF, ALT) multiset keyed by unique record ID.
            assert sorted(extract_vcf_records(mw_compat.stdout)) == sorted(
                extract_vcf_records(bcf.stdout)
            )
            bcftools_checked += len(extract_vcf_records(bcf.stdout))

            # Cross-check refMismatchPolicy=skip vs bcftools norm -c x
            bcf_skip = subprocess.run(
                [bcftools, "norm", "-f", str(tmp_ref), "-c", "x", "-O", "v", str(mm_path)],
                capture_output=True,
                check=False,
            )
            assert bcf_skip.returncode == 0, bcf_skip.stderr.decode()
            assert sorted(extract_vcf_records(s_skip.stdout)) == sorted(
                extract_vcf_records(bcf_skip.stdout)
            )
            bcftools_checked += len(extract_vcf_records(bcf_skip.stdout))

            # Cross-check refMismatchPolicy=reject vs bcftools norm -c e
            bcf_rej = subprocess.run(
                [bcftools, "norm", "-f", str(tmp_ref), "-c", "e", "-O", "v", str(mm_path)],
                capture_output=True,
                check=False,
            )
            assert bcf_rej.returncode != 0

    # 6. Seeded randomized repeat/homopolymer stress trials against Python oracle + bcftools norm
    rng = random.Random(20261210)
    total_random_variants = 0
    with tempfile.TemporaryDirectory() as td:
        td_path = Path(td)
        for trial in range(15):
            # Build 2 repeat-rich contigs with homopolymers + dinuc/trinuc repeats
            contigs: dict[str, str] = {}
            fa_lines: list[str] = []
            for cname in ("chr1", "chr2"):
                seq_parts: list[str] = []
                while sum(len(p) for p in seq_parts) < 160:
                    motif = "".join(rng.choice("ACGT") for _ in range(rng.choice([1, 1, 2, 3])))
                    seq_parts.append(motif * rng.randint(2, 7))
                seq = "".join(seq_parts)[:160]
                contigs[cname] = seq
                fa_lines.append(f">{cname} trial={trial}")
                wrap = rng.choice([20, 40, 60, 160])
                for i in range(0, len(seq), wrap):
                    fa_lines.append(seq[i : i + wrap])

            fa_path = td_path / f"trial_{trial}.fa"
            fa_bytes = ("\n".join(fa_lines) + "\n").encode("ascii")
            fa_path.write_bytes(fa_bytes)

            vcf_lines = [
                "##fileformat=VCFv4.2",
                "##contig=<ID=chr1,length=160>",
                "##contig=<ID=chr2,length=160>",
                "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO",
            ]
            for idx in range(40):
                cname = rng.choice(["chr1", "chr2"])
                seq = contigs[cname]
                # Include heavy POS=1..5 coverage to stress contig-start edge cases
                pos0 = rng.randint(0, 5) if idx < 8 else rng.randint(0, len(seq) - 10)
                ref_len = rng.randint(1, min(7, len(seq) - pos0))
                ref_allele = seq[pos0 : pos0 + ref_len]
                n_alts = rng.choice([1, 1, 2, 3])
                alts: list[str] = []
                for _ in range(n_alts):
                    # Ensure distinct ALT != REF so bcftools -c e doesn't reject duplicate alleles
                    for _attempt in range(20):
                        alt_len = rng.randint(1, 8)
                        if rng.random() < 0.65:
                            # Mutate by repeating/truncating local bases to induce deep left shifts
                            cand = (ref_allele * 3)[:alt_len]
                            if rng.random() < 0.4:
                                k = rng.randrange(len(cand))
                                cand = cand[:k] + rng.choice("ACGT") + cand[k + 1 :]
                        else:
                            cand = "".join(rng.choice("ACGT") for _ in range(alt_len))
                        if cand != ref_allele and cand not in alts:
                            alts.append(cand)
                            break
                if not alts:
                    alts = ["G" if ref_allele != "G" else "A"]
                # Occasionally mix lowercase input alleles
                out_ref = ref_allele.lower() if rng.random() < 0.15 else ref_allele
                out_alts = [a.lower() if rng.random() < 0.15 else a for a in alts]
                vcf_lines.append(
                    f"{cname}\t{pos0 + 1}\tv{trial}_{idx}\t{out_ref}\t{','.join(out_alts)}\t50\tPASS\t."
                )

            vcf_path = td_path / f"trial_{trial}.vcf"
            vcf_bytes = ("\n".join(vcf_lines) + "\n").encode("ascii")
            vcf_path.write_bytes(vcf_bytes)

            expected = oracle_normalize(vcf_bytes, fa_bytes)
            s_out = run_standalone(standalone, vcf_path, fa_path)
            u_out = run_unified(unified, vcf_path, fa_path)
            assert s_out.returncode == 0, s_out.stderr.decode()
            assert u_out.returncode == 0, u_out.stderr.decode()
            assert s_out.stdout == expected, f"standalone mismatch on trial {trial}"
            assert u_out.stdout == expected, f"unified mismatch on trial {trial}"

            if bcftools:
                bcf_out = subprocess.run(
                    [bcftools, "norm", "-f", str(fa_path), "-c", "e", "-O", "v", str(vcf_path)],
                    capture_output=True,
                    check=False,
                )
                assert bcf_out.returncode == 0, bcf_out.stderr.decode()
                assert sorted(
                    extract_vcf_records(s_out.stdout, upper_alleles=True)
                ) == sorted(
                    extract_vcf_records(bcf_out.stdout, upper_alleles=True)
                ), f"bcftools norm divergence on trial {trial}"
                bcftools_checked += len(extract_vcf_records(bcf_out.stdout))

            total_random_variants += 40

    bcf_note = (
        f"; live bcftools norm matched 100% across {bcftools_checked} records"
        if bcftools
        else "; bcftools not found on PATH"
    )
    print(
        f"PASS vcf-normalize reference verification: all fixtures + 15 randomized "
        f"repeat/homopolymer trials ({total_random_variants} variants) matched "
        f"standalone CLI and unified CLI byte-for-byte{bcf_note}."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
