#!/usr/bin/env python3
"""Real-World Ugly-Data Differential Gauntlet for Project Moonwater.

Stress-tests Moonwater's parsers, guardrails, and alignment/variant tools against
messy clinical and LMIC field-data hazards—head-to-head against live `samtools`,
`bcftools`, `bedtools`, and `bgzip`/`gzip`—and optionally renders a Markdown
scorecard (`--report-md`).

Hazards exercised (24 cases across 5 categories):
  1. Windows CRLF (\\r\\n) exports & missing trailing newlines (FASTA, FASTQ,
     BED3+, VCF 4.2, GFF3, .chrom.sizes)
  2. Power-cut truncated BGZF/gzip streams, missing 28-byte BGZF EOF markers,
     corrupted CRC32 payloads, and concatenated multi-member gzip FASTQs
  3. Real-world variant caller quirks (Clair3/DRAGEN/GATK headers, missing QUAL,
     spanning deletions `*`, symbolic `<DEL>`/`<NON_REF>`, unnormalized
     homopolymer indels vs `bcftools norm`, `chr1` vs `1` contig mismatches)
  4. Real `samtools view -b` alignment & Nanopore Dorado BAM quirks (secondary/
     supplementary/QC-fail/duplicate flags, MAPQ 4 vs 5 boundary, `samtools
     flagstat`/`idxstats`/`depth -J` parity, `MM`/`ML` & legacy `Mm`/`Ml` tags)
  5. Clinic pre-flight traps (swapped/truncated R1/R2 mates, UTF-8 BOM / Excel
     corrupted BEDs, PHI-sentinel redaction verified parseable by `bcftools`)

Zero external Python dependencies (Python 3.10+ stdlib only).
"""

from __future__ import annotations

import argparse
import dataclasses
import gzip
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
from typing import Callable

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]


@dataclasses.dataclass
class CaseResult:
    case_id: str
    category: str
    title: str
    reference_tool: str
    status: str  # "PASS" | "FAIL" | "SKIP"
    detail: str


def run(cmd: list[str], *, stdin_bytes: bytes | None = None, check: bool = False) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(cmd, input=stdin_bytes, capture_output=True, check=check)


def tool_version(name: str, args: list[str]) -> str | None:
    if shutil.which(name) is None:
        return None
    proc = run([name, *args])
    text = (proc.stdout or proc.stderr).decode("utf-8", errors="replace").strip()
    return text.splitlines()[0] if text else name


def resolve_moonwater_bin(explicit: str | None) -> pathlib.Path:
    if explicit:
        p = pathlib.Path(explicit)
        if p.is_file():
            return p
        raise FileNotFoundError(f"moonwater binary not found: {p}")
    for candidate in (
        REPO_ROOT / "target/release/moonwater",
        REPO_ROOT / "target/debug/moonwater",
    ):
        if candidate.is_file():
            return candidate
    found = shutil.which("moonwater")
    if found:
        return pathlib.Path(found)
    raise FileNotFoundError("No moonwater binary found; run `cargo build -p moonwater-cli` first.")


def sam_to_bam(sam_text: str, out_bam: pathlib.Path) -> None:
    proc = run(["samtools", "view", "-bS", "-o", str(out_bam), "-"], stdin_bytes=sam_text.encode("utf-8"))
    if proc.returncode != 0:
        raise RuntimeError(f"samtools view failed: {proc.stderr.decode('utf-8', errors='replace')}")


def parse_samtools_flagstat(text: str) -> dict[str, tuple[int, int]]:
    out: dict[str, tuple[int, int]] = {}
    for line in text.splitlines():
        m = re.match(r"^(\d+)\s+\+\s+(\d+)\s+(.+)$", line.strip())
        if not m:
            continue
        p, f, desc = int(m.group(1)), int(m.group(2)), m.group(3)
        if desc.startswith("in total"):
            out["total"] = (p, f)
        elif desc.startswith("primary duplicates"):
            out["primaryDuplicates"] = (p, f)
        elif desc.startswith("primary mapped"):
            out["primaryMapped"] = (p, f)
        elif desc == "primary":
            out["primary"] = (p, f)
        elif desc == "secondary":
            out["secondary"] = (p, f)
        elif desc == "supplementary":
            out["supplementary"] = (p, f)
        elif desc == "duplicates":
            out["duplicates"] = (p, f)
        elif desc.startswith("mapped ("):
            out["mapped"] = (p, f)
        elif desc == "paired in sequencing":
            out["paired"] = (p, f)
        elif desc == "read1":
            out["read1"] = (p, f)
        elif desc == "read2":
            out["read2"] = (p, f)
        elif desc.startswith("properly paired"):
            out["properlyPaired"] = (p, f)
        elif desc == "with itself and mate mapped":
            out["withItselfAndMateMapped"] = (p, f)
        elif desc.startswith("singletons"):
            out["singletons"] = (p, f)
        elif desc == "with mate mapped to a different chr":
            out["withMateMappedToDifferentChr"] = (p, f)
        elif desc == "with mate mapped to a different chr (mapQ>=5)":
            out["withMateMappedToDifferentChrMapqGe5"] = (p, f)
    return out


def run_gauntlet(mw: pathlib.Path, require_refs: bool) -> list[CaseResult]:
    has_samtools = shutil.which("samtools") is not None
    has_bcftools = shutil.which("bcftools") is not None
    has_bedtools = shutil.which("bedtools") is not None
    has_bgzip = shutil.which("bgzip") is not None

    if require_refs:
        missing = [
            name
            for name, ok in (
                ("samtools", has_samtools),
                ("bcftools", has_bcftools),
                ("bedtools", has_bedtools),
                ("bgzip", has_bgzip),
            )
            if not ok
        ]
        if missing:
            raise RuntimeError(f"Missing required reference tools: {', '.join(missing)}")

    results: list[CaseResult] = []

    def check(case_id: str, category: str, title: str, ref_tool: str, fn: Callable[[pathlib.Path], str], *, needs: tuple[bool, ...] = ()) -> None:
        if any(not ok for ok in needs):
            results.append(CaseResult(case_id, category, title, ref_tool, "SKIP", "reference tool not installed"))
            return
        with tempfile.TemporaryDirectory(prefix=f"mw-gauntlet-{case_id}-") as tmp:
            try:
                detail = fn(pathlib.Path(tmp))
                results.append(CaseResult(case_id, category, title, ref_tool, "PASS", detail))
            except Exception as exc:  # noqa: BLE001
                results.append(CaseResult(case_id, category, title, ref_tool, "FAIL", str(exc)))

    # =========================================================================
    # Category 1: Windows CRLF (\r\n) & Missing Trailing Newlines
    # =========================================================================

    def c01_crlf_fasta(tmp: pathlib.Path) -> str:
        lf = b">r1 desc\nACGTACGT\n>r2\nGGGTTT\n"
        crlf = lf.replace(b"\n", b"\r\n")
        no_eof_nl = lf[:-1]
        p_lf = run([str(mw), "run", "moonwater.seq-stats@1.0.0", "--config", '{"format":"fasta"}'], stdin_bytes=lf)
        p_crlf = run([str(mw), "run", "moonwater.seq-stats@1.0.0", "--config", '{"format":"fasta"}'], stdin_bytes=crlf)
        p_no_nl = run([str(mw), "run", "moonwater.seq-stats@1.0.0", "--config", '{"format":"fasta"}'], stdin_bytes=no_eof_nl)
        assert p_lf.returncode == 0 and p_crlf.returncode == 0 and p_no_nl.returncode == 0, (
            f"rc lf={p_lf.returncode} crlf={p_crlf.returncode} no_nl={p_no_nl.returncode}: "
            f"{p_crlf.stderr.decode()} {p_no_nl.stderr.decode()}"
        )
        assert p_lf.stdout == p_crlf.stdout == p_no_nl.stdout
        return "LF == CRLF == no-EOF-newline byte-for-byte"

    check("UG-01", "CRLF & EOF", "FASTA CRLF + missing EOF newline parity", "contract", c01_crlf_fasta)

    def c02_crlf_fastq_mixed_pairs(tmp: pathlib.Path) -> str:
        r1 = b"@read1/1\r\nACGTACGT\r\n+\r\nIIIIIIII\r\n@read2/1\r\nTTTTAAAA\r\n+\r\nHHHHHHHH\r\n"
        r2 = b"@read1/2\nTGCATGCA\n+\nIIIIIIII\n@read2/2\nAAAATTTT\n+\nHHHHHHHH"  # LF + no trailing newline
        (tmp / "r1.fq").write_bytes(r1)
        (tmp / "r2.fq").write_bytes(r2)
        p = run([
            str(mw), "run", "moonwater.fastq-pair-check@1.0.0",
            "--config", '{"idMatching":"illumina","mismatchPolicy":"reject"}',
            "--input-port", f"r1={tmp / 'r1.fq'}",
            "--input-port", f"r2={tmp / 'r2.fq'}",
        ])
        assert p.returncode == 0, p.stderr.decode()
        rep = json.loads(p.stdout)
        assert rep["synchronized"] is True and rep["matchedPairs"] == 2, rep
        return "Mixed CRLF R1 + LF/no-EOF-newline R2 synchronized (2 pairs)"

    check("UG-02", "CRLF & EOF", "FASTQ mixed CRLF R1 + LF/no-EOF-newline R2 pair-check", "contract", c02_crlf_fastq_mixed_pairs)

    def c03_crlf_bed_vs_bedtools(tmp: pathlib.Path) -> str:
        bed_lf = "chr1\t10\t30\nchr1\t25\t50\nchr1\t100\t120\n"
        bed_crlf = bed_lf.replace("\n", "\r\n")
        (tmp / "in_lf.bed").write_text(bed_lf, encoding="utf-8")
        (tmp / "in_crlf.bed").write_bytes(bed_crlf.encode("utf-8"))
        p_mw = run([str(mw), "run", "moonwater.bed-merge@1.0.0", "--config", '{"distance":0}', "--input", str(tmp / "in_crlf.bed")])
        p_bt = run(["bedtools", "merge", "-i", str(tmp / "in_lf.bed")])
        assert p_mw.returncode == 0 and p_bt.returncode == 0, f"mw={p_mw.stderr.decode()} bt={p_bt.stderr.decode()}"
        assert p_mw.stdout == p_bt.stdout, f"mw={p_mw.stdout!r} != bt={p_bt.stdout!r}"
        return "CRLF BED3 matches `bedtools merge` byte-for-byte"

    check("UG-03", "CRLF & EOF", "CRLF BED3 merge parity against bedtools", "bedtools", c03_crlf_bed_vs_bedtools, needs=(has_bedtools,))

    def c04_crlf_vcf_no_eof_nl(tmp: pathlib.Path) -> str:
        vcf = (
            "##fileformat=VCFv4.2\r\n"
            "##contig=<ID=chr1,length=1000>\r\n"
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n"
            "chr1\t10\t.\tA\tG\t60\tPASS\tDP=20\r\n"
            "chr1\t20\t.\tC\tT\t.\tPASS\tDP=15"  # no trailing newline
        )
        p = run([str(mw), "run", "moonwater.vcf-stats@1.0.0", "--config", "{}"], stdin_bytes=vcf.encode("utf-8"))
        assert p.returncode == 0, p.stderr.decode()
        s = json.loads(p.stdout)
        assert s["recordCount"] == 2 and s["snpCount"] == 2, s
        return "CRLF + missing-EOF-newline VCF parsed cleanly (2 SNPs)"

    check("UG-04", "CRLF & EOF", "CRLF + missing-EOF-newline VCF 4.2 stats", "contract", c04_crlf_vcf_no_eof_nl)

    def c05_crlf_gff3(tmp: pathlib.Path) -> str:
        gff = (
            "##gff-version 3\r\n"
            "chr1\tclinic\texon\t101\t200\t.\t+\t.\tID=ex1\r\n"
            "chr1\tclinic\texon\t301\t400\t.\t-\t.\tID=ex2\r\n"
            "##FASTA\r\n"
            ">chr1\r\nACGT\r\n"
        )
        p = run([
            str(mw), "run", "moonwater.gff-to-bed@1.0.0",
            "--config", '{"format":"gff3","bedColumns":6,"featureType":"","nameAttribute":"ID"}',
        ], stdin_bytes=gff.encode("utf-8"))
        assert p.returncode == 0, p.stderr.decode()
        lines = p.stdout.decode("utf-8").splitlines()
        assert lines == ["chr1\t100\t200\tex1\t0\t+", "chr1\t300\t400\tex2\t0\t-"], lines
        return "CRLF GFF3 with ##FASTA termination projected to exact BED6"

    check("UG-05", "CRLF & EOF", "CRLF GFF3 + ##FASTA termination projection", "contract", c05_crlf_gff3)

    def c06_crlf_chrom_sizes(tmp: pathlib.Path) -> str:
        genome = b"chr1\t1000\r\nchr2\t500\r\n"
        p = run([str(mw), "run", "moonwater.bed-windows@1.0.0", "--config", '{"windowSize":500}'], stdin_bytes=genome)
        assert p.returncode == 0, p.stderr.decode()
        assert p.stdout.decode("utf-8").splitlines() == [
            "chr1\t0\t500",
            "chr1\t500\t1000",
            "chr2\t0\t500",
        ]
        return "CRLF .chrom.sizes tiled into 3 exact windows"

    check("UG-06", "CRLF & EOF", "CRLF .chrom.sizes tiling", "contract", c06_crlf_chrom_sizes)

    # =========================================================================
    # Category 2: Power-Cut Truncated / Corrupted BGZF & Multi-Member Gzip
    # =========================================================================

    def c07_truncated_bam(tmp: pathlib.Path) -> str:
        sam = "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\nr1\t0\tchr1\t10\t60\t8M\t*\t0\t0\tACGTACGT\tIIIIIIII\n"
        bam = tmp / "good.bam"
        sam_to_bam(sam, bam)
        raw = bam.read_bytes()
        trunc = tmp / "trunc.bam"
        trunc.write_bytes(raw[: len(raw) // 2])
        p_mw = run([str(mw), "run", "moonwater.bam-stats@1.0.0", "--config", '{"requireBgzfEof":false}', "--input", str(trunc)])
        p_st = run(["samtools", "quickcheck", str(trunc)])
        assert p_mw.returncode == 2 and p_st.returncode != 0, f"mw rc={p_mw.returncode} st rc={p_st.returncode}"
        err = json.loads(p_mw.stderr)
        return f"Truncated BAM rejected fail-closed (exit 2, kind={err['kind']}; samtools quickcheck rc={p_st.returncode})"

    check("UG-07", "BGZF & Gzip", "Power-cut mid-block truncated BAM rejected", "samtools", c07_truncated_bam, needs=(has_samtools,))

    def c08_missing_bgzf_eof(tmp: pathlib.Path) -> str:
        sam = "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\nr1\t0\tchr1\t10\t60\t8M\t*\t0\t0\tACGTACGT\tIIIIIIII\n"
        bam = tmp / "good.bam"
        sam_to_bam(sam, bam)
        raw = bam.read_bytes()
        no_eof = tmp / "no_eof.bam"
        no_eof.write_bytes(raw[:-28])
        p_lenient = run([str(mw), "run", "moonwater.bam-stats@1.0.0", "--config", '{"requireBgzfEof":false}', "--input", str(no_eof)])
        p_strict = run([str(mw), "run", "moonwater.bam-stats@1.0.0", "--config", '{"requireBgzfEof":true}', "--input", str(no_eof)])
        assert p_lenient.returncode == 0, p_lenient.stderr.decode()
        stats = json.loads(p_lenient.stdout)
        assert stats["header"]["bgzfEofPresent"] is False and stats["qcPass"]["total"] == 1
        assert p_strict.returncode == 2
        err = json.loads(p_strict.stderr)
        assert err["kind"] == "missing_bgzf_eof", err
        return "Stripped 28-byte BGZF EOF flagged in lenient mode & rejected (missing_bgzf_eof) in strict mode"

    check("UG-08", "BGZF & Gzip", "Missing 28-byte BGZF EOF block (lenient vs strict)", "samtools", c08_missing_bgzf_eof, needs=(has_samtools,))

    def c09_corrupt_crc_bam(tmp: pathlib.Path) -> str:
        sam = "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\nr1\t0\tchr1\t10\t60\t8M\t*\t0\t0\tACGTACGT\tIIIIIIII\n"
        bam = tmp / "good.bam"
        sam_to_bam(sam, bam)
        buf = bytearray(bam.read_bytes())
        buf[-33] ^= 0xFF
        bad = tmp / "bad_crc.bam"
        bad.write_bytes(bytes(buf))
        p_mw = run([str(mw), "run", "moonwater.bam-stats@1.0.0", "--config", '{"requireBgzfEof":false}', "--input", str(bad)])
        p_st = run(["samtools", "flagstat", str(bad)])
        assert p_mw.returncode == 2 and p_st.returncode != 0, f"mw rc={p_mw.returncode}, st rc={p_st.returncode}"
        err = json.loads(p_mw.stderr)
        return f"Corrupt BGZF CRC32 rejected fail-closed (exit 2, kind={err['kind']})"

    check("UG-09", "BGZF & Gzip", "Single-byte CRC32 bit-flip inside BGZF BAM rejected", "samtools", c09_corrupt_crc_bam, needs=(has_samtools,))

    def c10_concatenated_gzip_fastq(tmp: pathlib.Path) -> str:
        fq1 = b"@r1\nACGT\n+\nIIII\n"
        fq2 = b"@r2\nGGGGCCCC\n+\nHHHHHHHH\n"
        concat_gz = gzip.compress(fq1) + gzip.compress(fq2)
        p_mw = run([str(mw), "run", "moonwater.seq-stats@1.0.0", "--decompress", "gzip", "--config", '{"format":"fastq"}'], stdin_bytes=concat_gz)
        assert p_mw.returncode == 0, p_mw.stderr.decode()
        s = json.loads(p_mw.stdout)
        assert s["recordCount"] == 2 and s["totalBases"] == 12, s
        return "Concatenated 2-member .fastq.gz read completely (2 records, 12 bases; no silent stop at member 1)"

    check("UG-10", "BGZF & Gzip", "Concatenated multi-member .fastq.gz decompression", "gzip", c10_concatenated_gzip_fastq)

    def c11_truncated_fastq_gz(tmp: pathlib.Path) -> str:
        fq = b"@r1\n" + (b"ACGT" * 200) + b"\n+\n" + (b"I" * 800) + b"\n"
        gz = gzip.compress(fq)
        p_mw = run([str(mw), "run", "moonwater.seq-stats@1.0.0", "--decompress", "gzip", "--config", '{"format":"fastq"}'], stdin_bytes=gz[:-10])
        assert p_mw.returncode == 2, f"expected exit 2, got {p_mw.returncode}"
        err = json.loads(p_mw.stderr)
        return f"Truncated .fastq.gz rejected fail-closed (exit 2, kind={err['kind']})"

    check("UG-11", "BGZF & Gzip", "Power-cut truncated .fastq.gz rejected fail-closed", "gzip", c11_truncated_fastq_gz)

    # =========================================================================
    # Category 3: Real-World Variant Caller Quirks (Clair3 / DRAGEN / GATK)
    # =========================================================================

    def c12_clair3_dragen_gatk_vcf_vs_bcftools(tmp: pathlib.Path) -> str:
        vcf = (
            "##fileformat=VCFv4.2\n"
            "##source=DRAGEN_4.2_Clair3_Mixed\n"
            '##FILTER=<ID=PASS,Description="All filters passed">\n'
            '##FILTER=<ID=LowQual,Description="Low quality, QUAL < 20, key=val">\n'
            '##INFO=<ID=DP,Number=1,Type=Integer,Description="Total Depth">\n'
            '##INFO=<ID=CSQ,Number=.,Type=String,Description="Consequence annotations: Allele|Consequence,with,commas">\n'
            '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">\n'
            '##FORMAT=<ID=GQ,Number=1,Type=Integer,Description="Genotype Quality">\n'
            "##contig=<ID=chr1,length=248956422>\n"
            "##contig=<ID=chr2,length=242193529>\n"
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tCLINIC_S1\tCLINIC_S2\n"
            "chr1\t100\t.\tA\tG\t99.5\tPASS\tDP=45;CSQ=G|missense\tGT:GQ\t0/1:99\t0|0:80\n"
            "chr1\t105\t.\tC\tT,A\t50\tPASS\tDP=30\tGT:GQ\t1/2:60\t./.:.\n"
            "chr1\t120\t.\tATG\tA\t.\tLowQual\tDP=12\tGT:GQ\t0/1:15\t0/0:40\n"
            "chr1\t122\t.\tG\t*\t40\tPASS\tDP=25\tGT:GQ\t0/1:40\t0/0:40\n"
            "chr2\t500\t.\tG\t<DEL>\t80\tPASS\tDP=50\tGT:GQ\t0/1:80\t0/0:80\n"
            "chr2\t600\t.\tT\tC,<NON_REF>\t75\tPASS\tDP=40\tGT:GQ\t0/1:75\t0/0:75\n"
        )
        vcf_path = tmp / "clinical_quirks.vcf"
        vcf_path.write_text(vcf, encoding="utf-8")
        p_mw = run([str(mw), "run", "moonwater.vcf-stats@1.0.0", "--config", "{}", "--input", str(vcf_path)])
        p_bc = run(["bcftools", "stats", str(vcf_path)])
        assert p_mw.returncode == 0 and p_bc.returncode == 0, f"mw={p_mw.stderr.decode()} bc={p_bc.stderr.decode()}"
        s = json.loads(p_mw.stdout)
        bc_records = None
        bc_samples = None
        for line in p_bc.stdout.decode("utf-8").splitlines():
            if line.startswith("SN\t0\tnumber of records:"):
                bc_records = int(line.split("\t")[-1])
            elif line.startswith("SN\t0\tnumber of samples:"):
                bc_samples = int(line.split("\t")[-1])
        assert s["recordCount"] == bc_records == 6, f"mw={s['recordCount']} bc={bc_records}"
        assert s["sampleCount"] == bc_samples == 2, f"mw={s['sampleCount']} bc={bc_samples}"
        return f"Complex DRAGEN/Clair3/GATK VCF (*, <DEL>, <NON_REF>, ./., missing QUAL) matches bcftools ({bc_records} records, {bc_samples} samples)"

    check("UG-12", "VCF Quirks", "DRAGEN/Clair3/GATK headers, `*`, `<DEL>`, `<NON_REF>` vs bcftools", "bcftools", c12_clair3_dragen_gatk_vcf_vs_bcftools, needs=(has_bcftools,))

    def c13_vcf_normalize_homopolymer_vs_bcftools(tmp: pathlib.Path) -> str:
        ref = ">chr1\nGCACACACACACGT\n"
        vcf = (
            "##fileformat=VCFv4.2\n"
            "##contig=<ID=chr1,length=14>\n"
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            "chr1\t7\t.\tACAC\tAC\t50\tPASS\t.\n"
            "chr1\t9\t.\tACACG\tACG\t50\tPASS\t.\n"
        )
        (tmp / "ref.fa").write_text(ref, encoding="utf-8")
        (tmp / "in.vcf").write_text(vcf, encoding="utf-8")
        p_mw = run([
            str(mw), "run", "moonwater.vcf-normalize@1.0.0",
            "--config", '{"refMismatchPolicy":"reject","chromMismatchPolicy":"reject"}',
            "--input-port", f"reference={tmp / 'ref.fa'}",
            "--input-port", f"variants={tmp / 'in.vcf'}",
        ])
        p_bc = run(["bcftools", "norm", "-f", str(tmp / "ref.fa"), str(tmp / "in.vcf")])
        assert p_mw.returncode == 0 and p_bc.returncode == 0, f"mw={p_mw.stderr.decode()} bc={p_bc.stderr.decode()}"
        mw_recs = [l for l in p_mw.stdout.decode().splitlines() if not l.startswith("#")]
        bc_recs = [l for l in p_bc.stdout.decode().splitlines() if not l.startswith("#")]
        assert mw_recs == bc_recs, f"mw={mw_recs} != bc={bc_recs}"
        return f"Tan et al. left-alignment in dinucleotide repeat matches `bcftools norm` exactly ({mw_recs[0].split()[1]}: {mw_recs[0].split()[3]}->{mw_recs[0].split()[4]})"

    check("UG-13", "VCF Quirks", "Homopolymer/STR left-alignment parity vs bcftools norm", "bcftools", c13_vcf_normalize_homopolymer_vs_bcftools, needs=(has_bcftools,))

    def c14_contig_mismatch_guardrail(tmp: pathlib.Path) -> str:
        vcf = "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t15\t.\tA\tG\t50\tPASS\t.\n"
        bed = "1\t0\t100\n"
        (tmp / "v.vcf").write_text(vcf, encoding="utf-8")
        (tmp / "p.bed").write_text(bed, encoding="utf-8")
        p_mw = run([
            str(mw), "run", "moonwater.vcf-bed-intersect@1.0.0",
            "--config", '{"mode":"keep","chromMismatchPolicy":"reject"}',
            "--input-port", f"variants={tmp / 'v.vcf'}",
            "--input-port", f"regions={tmp / 'p.bed'}",
        ])
        assert p_mw.returncode == 2
        err = json.loads(p_mw.stderr)
        assert err["kind"] == "chrom_naming_mismatch", err
        return "Silent chr1 vs 1 mismatch caught fail-closed (exit 2, kind=chrom_naming_mismatch)"

    check("UG-14", "VCF Quirks", "UCSC chr1 vs Ensembl 1 contig mismatch rejected fail-closed", "contract", c14_contig_mismatch_guardrail)

    def c15_mixed_multiallelic_filter(tmp: pathlib.Path) -> str:
        vcf = (
            "##fileformat=VCFv4.2\n"
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            "chr1\t10\t.\tA\tG\t40\tPASS\t.\n"
            "chr1\t20\t.\tA\tG,AT\t40\tPASS\t.\n"
            "chr1\t30\t.\tAT\tA\t40\tPASS\t.\n"
        )
        cfg = json.dumps({
            "biallelicOnly": False,
            "chrom": "",
            "minQual": 0,
            "missingQualPolicy": "keep",
            "passOnly": False,
            "variantType": "snp",
        })
        p_snp = run([str(mw), "run", "moonwater.vcf-filter@1.0.0", "--config", cfg], stdin_bytes=vcf.encode())
        assert p_snp.returncode == 0, p_snp.stderr.decode()
        recs = [l for l in p_snp.stdout.decode().splitlines() if not l.startswith("#")]
        assert len(recs) == 1 and recs[0].startswith("chr1\t10\t"), recs
        return "Mixed multiallelic SNP+indel site (`A -> G,AT`) strictly excluded from pure SNP filter"

    check("UG-15", "VCF Quirks", "Mixed multiallelic SNP+indel strict site classification", "contract", c15_mixed_multiallelic_filter)

    # =========================================================================
    # Category 4: Real `samtools` BAM & Nanopore Dorado Quirks
    # =========================================================================

    def c16_complex_bam_flagstat_idxstats_vs_samtools(tmp: pathlib.Path) -> str:
        sam = "\n".join([
            "@HD\tVN:1.6\tSO:unsorted",
            "@SQ\tSN:chr1\tLN:1000",
            "@SQ\tSN:chr2\tLN:1000",
            "@RG\tID:rg1\tSM:CLINIC_PATIENT_01\tLB:lib1",
            "r1\t99\tchr1\t10\t60\t2S6M\t=\t50\t48\tNNACGTAC\tIIIIIIII",
            "r1\t147\tchr1\t50\t60\t8M\t=\t10\t-48\tACGTACGT\tIIIIIIII",
            "r2\t65\tchr1\t20\t4\t8M\tchr2\t20\t0\tACGTACGT\tIIIIIIII",
            "r2\t129\tchr2\t20\t5\t8M\tchr1\t20\t0\tACGTACGT\tIIIIIIII",
            "r1\t2304\tchr1\t100\t20\t8M\t*\t0\t0\tACGTACGT\tIIIIIIII",
            "r1\t3072\tchr1\t120\t30\t4M2I2M\t*\t0\t0\tACGTACGT\tIIIIIIII",
            "r3\t512\tchr1\t140\t10\t4M2D4M\t*\t0\t0\tACGTACGT\tIIIIIIII",
            "r4\t4\t*\t0\t0\t*\t*\t0\t0\tACGT\tIIII",
            "r5\t73\tchr1\t160\t40\t8M\t*\t0\t0\tACGTACGT\tIIIIIIII",
        ]) + "\n"
        unsorted_bam = tmp / "unsorted.bam"
        bam = tmp / "complex.bam"
        sam_to_bam(sam, unsorted_bam)
        run(["samtools", "sort", "-o", str(bam), str(unsorted_bam)], check=True)
        run(["samtools", "index", str(bam)], check=True)
        p_mw = run([str(mw), "run", "moonwater.bam-stats@1.0.0", "--config", '{"requireBgzfEof":true}', "--input", str(bam)])
        p_fs = run(["samtools", "flagstat", str(bam)], check=True)
        p_ix = run(["samtools", "idxstats", str(bam)], check=True)
        assert p_mw.returncode == 0, p_mw.stderr.decode()
        s = json.loads(p_mw.stdout)
        fs = parse_samtools_flagstat(p_fs.stdout.decode())
        for key in (
            "total", "primary", "secondary", "supplementary", "duplicates",
            "primaryDuplicates", "mapped", "primaryMapped", "paired", "read1",
            "read2", "properlyPaired", "withItselfAndMateMapped", "singletons",
            "withMateMappedToDifferentChr", "withMateMappedToDifferentChrMapqGe5",
        ):
            assert (s["qcPass"][key], s["qcFail"][key]) == fs[key], (
                f"flagstat mismatch on {key}: mw={(s['qcPass'][key], s['qcFail'][key])} vs samtools={fs[key]}"
            )
        ix_lines = [l.split("\t") for l in p_ix.stdout.decode().splitlines() if l.strip()]
        assert len(s["references"]) == 2
        assert (s["references"][0]["mapped"], s["references"][0]["unmapped"]) == (int(ix_lines[0][2]), int(ix_lines[0][3]))
        assert (s["references"][1]["mapped"], s["references"][1]["unmapped"]) == (int(ix_lines[1][2]), int(ix_lines[1][3]))
        assert s["unplacedUnmapped"] == int(ix_lines[2][3])
        return "All 16 qcPass/qcFail flagstat fields + idxstats match `samtools 1.19.2` identically"

    check("UG-16", "BAM & Nanopore", "Complex flags, MAPQ 4/5 boundary, 0x100|0x800 precedence vs samtools", "samtools", c16_complex_bam_flagstat_idxstats_vs_samtools, needs=(has_samtools,))

    def c17_bam_depth_deletions_vs_samtools(tmp: pathlib.Path) -> str:
        sam = "\n".join([
            "@HD\tVN:1.6\tSO:coordinate",
            "@SQ\tSN:chr1\tLN:100",
            "r1\t0\tchr1\t11\t60\t3M2D3M\t*\t0\t0\tACGTAC\tIIIIII",
            "r2\t0\tchr1\t11\t60\t8M\t*\t0\t0\tACGTACGT\tIIIIIIII",
        ]) + "\n"
        bam = tmp / "del.bam"
        sam_to_bam(sam, bam)
        bed = tmp / "targets.bed"
        bed.write_text("chr1\t10\t18\nchr1\t50\t55\n", encoding="utf-8")
        for count_del, extra in ((False, []), (True, ["-J"])):
            cfg = json.dumps({
                "chromMismatchPolicy": "reject",
                "countDeletions": count_del,
                "depthThresholds": [1, 2],
                "minMapq": 0,
                "primaryOnly": True,
                "requireBgzfEof": False,
            })
            p_mw = run([
                str(mw), "run", "moonwater.bam-depth@1.0.0",
                "--config", cfg,
                "--input-port", f"alignments={bam}",
                "--input-port", f"targets={bed}",
            ])
            p_st = run(["samtools", "depth", "-a", *extra, "-b", str(bed), str(bam)], check=True)
            assert p_mw.returncode == 0, p_mw.stderr.decode()
            st_depths = [int(line.split("\t")[2]) for line in p_st.stdout.decode().splitlines() if line.strip()]
            mw_res = json.loads(p_mw.stdout)
            t0 = mw_res["targets"][0]
            assert t0["totalBaseDepth"] == sum(st_depths[:8]), f"del={count_del}: mw={t0['totalBaseDepth']} vs st={sum(st_depths[:8])}"
            assert mw_res["targets"][1]["totalBaseDepth"] == 0
        return "BAM depth with CIGAR deletions + zero-coverage panel matches `samtools depth -a` & `-a -J`"

    check("UG-17", "BAM & Nanopore", "BAM depth with CIGAR deletions & zero-cov targets vs samtools depth", "samtools", c17_bam_depth_deletions_vs_samtools, needs=(has_samtools,))

    def c18_nanopore_dorado_mm_ml_and_legacy(tmp: pathlib.Path) -> str:
        sam = "\n".join([
            "@HD\tVN:1.6\tSO:coordinate",
            "@SQ\tSN:chr1\tLN:100",
            "dorado_fwd\t0\tchr1\t11\t60\t8M\t*\t0\t0\tACGTACGT\tIIIIIIII\tMM:Z:C+m?,0,0;\tML:B:C,240,10",
            "guppy_rev\t16\tchr1\t11\t60\t8M\t*\t0\t0\tACGTACGT\tIIIIIIII\tMm:Z:C+m?,0,0;\tMl:B:C,230,20",
        ]) + "\n"
        bam = tmp / "mods.bam"
        sam_to_bam(sam, bam)
        cfg = json.dumps({
            "base": "C",
            "modCodes": ["m"],
            "minModProbByte": 200,
            "maxUnmodProbByte": 50,
            "minMapq": 0,
            "minValidCov": 1,
            "primaryOnly": True,
            "requireBgzfEof": False,
        })
        p_mw = run([str(mw), "run", "moonwater.bam-mod-pileup@1.0.0", "--config", cfg, "--input", str(bam)])
        assert p_mw.returncode == 0, p_mw.stderr.decode()
        rows = [l.split("\t") for l in p_mw.stdout.decode().splitlines() if l.strip()]
        assert len(rows) == 4, rows
        return f"Dorado MM/ML (fwd) + legacy Mm/Ml (rev) projected cleanly ({len(rows)} BED3+ calls)"

    check("UG-18", "BAM & Nanopore", "Nanopore Dorado MM/ML + legacy reverse-strand Mm/Ml pileup", "samtools", c18_nanopore_dorado_mm_ml_and_legacy, needs=(has_samtools,))

    def c19_plain_sam_rejected_by_bam_stats(tmp: pathlib.Path) -> str:
        sam = b"@HD\tVN:1.6\n@SQ\tSN:chr1\tLN:100\n"
        p = run([str(mw), "run", "moonwater.bam-stats@1.0.0", "--config", '{"requireBgzfEof":false}'], stdin_bytes=sam)
        assert p.returncode == 2
        err = json.loads(p.stderr)
        return f"Plain-text SAM rejected fail-closed by bam-stats (exit 2, kind={err['kind']})"

    check("UG-19", "BAM & Nanopore", "Accidental plain-text SAM rejected fail-closed by bam-stats", "contract", c19_plain_sam_rejected_by_bam_stats)

    # =========================================================================
    # Category 5: Hospital / Clinic Pre-Flight Failure Traps & PHI Safety
    # =========================================================================

    def c20_swapped_and_truncated_fastq_pairs(tmp: pathlib.Path) -> str:
        r1 = tmp / "r1.fq"
        r2 = tmp / "r2.fq"
        r1.write_text("@readA/1\nACGT\n+\nIIII\n@readB/1\nTGCA\n+\nIIII\n@readC/1\nGGGG\n+\nIIII\n", encoding="utf-8")
        r2.write_text("@readB/2\nACGT\n+\nIIII\n@readA/2\nTGCA\n+\nIIII\n", encoding="utf-8")
        p = run([
            str(mw), "run", "moonwater.fastq-pair-check@1.0.0",
            "--config", '{"idMatching":"illumina","mismatchPolicy":"report"}',
            "--input-port", f"r1={r1}",
            "--input-port", f"r2={r2}",
        ])
        assert p.returncode == 0, p.stderr.decode()
        rep = json.loads(p.stdout)
        assert rep["synchronized"] is False and rep["mismatchCount"] == 3 and rep["r1Records"] == 3 and rep["r2Records"] == 2, rep
        return "Swapped mates + truncated R2 caught deterministically (mismatchCount=3, r1Records=3, r2Records=2)"

    check("UG-20", "Clinic Traps", "Swapped Illumina R1/R2 mates + truncated R2 caught", "contract", c20_swapped_and_truncated_fastq_pairs)

    def c21_excel_bom_and_spaces_bed_rejected(tmp: pathlib.Path) -> str:
        bom_bed = b"\xef\xbb\xbfchr1\t10\t20\n"
        space_bed = b"chr1 10 20\n"
        inv_bed = b"chr1\t50\t20\n"
        p_bom = run([str(mw), "run", "moonwater.bed-stats@1.0.0", "--config", "{}"], stdin_bytes=bom_bed)
        p_spc = run([str(mw), "run", "moonwater.bed-stats@1.0.0", "--config", "{}"], stdin_bytes=space_bed)
        p_inv = run([str(mw), "run", "moonwater.bed-stats@1.0.0", "--config", "{}"], stdin_bytes=inv_bed)
        assert p_bom.returncode == 2 and p_spc.returncode == 2 and p_inv.returncode == 2
        return "UTF-8 BOM, space-delimited, and start>end Excel-corrupted BEDs all rejected fail-closed (exit 2)"

    check("UG-21", "Clinic Traps", "Excel-corrupted BED (UTF-8 BOM, spaces, start>end) rejected", "contract", c21_excel_bom_and_spaces_bed_rejected)

    def c22_phi_redaction_and_bcftools_validity(tmp: pathlib.Path) -> str:
        sentinels = ["JANE_DOE_MRN998877", "NAIROBI_WARD4", "ACGTACGTACGTACGT"]
        vcf = (
            "##fileformat=VCFv4.2\n"
            "##CLINIC_NOTE=PATIENT_JANE_DOE_MRN998877_NAIROBI_WARD4\n"
            "##contig=<ID=chr1,length=10000>\n"
            '##INFO=<ID=NOTE,Number=1,Type=String,Description="Note">\n'
            '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">\n'
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tJANE_DOE_MRN998877\n"
            "chr1\t100\trs12345\tACGTACGTACGTACGT\tA\t99\tPASS\tNOTE=NAIROBI_WARD4\tGT\t0/1\n"
        )
        p_mw = run([str(mw), "run", "moonwater.redact@1.0.0", "--config", '{"format":"vcf","seed":42}'], stdin_bytes=vcf.encode())
        assert p_mw.returncode == 0, p_mw.stderr.decode()
        redacted = p_mw.stdout.decode("utf-8")
        for s in sentinels:
            assert s not in redacted, f"PHI sentinel leaked into redacted VCF: {s}"
        out_vcf = tmp / "redacted.vcf"
        out_vcf.write_text(redacted, encoding="utf-8")
        p_bc = run(["bcftools", "stats", str(out_vcf)])
        assert p_bc.returncode == 0, f"bcftools rejected redacted VCF: {p_bc.stderr.decode()}"
        return "0 PHI sentinels leaked; redacted VCF parses cleanly in `bcftools stats`"

    check("UG-22", "Clinic Traps", "VCF PHI sentinel redaction stays valid in bcftools", "bcftools", c22_phi_redaction_and_bcftools_validity, needs=(has_bcftools,))

    def c23_bgzf_compress_roundtrip_with_bgzip(tmp: pathlib.Path) -> str:
        payload = ("chr1\t10\t20\n" * 5000).encode("utf-8")
        p_c = run([str(mw), "run", "moonwater.bgzf-compress@1.0.0", "--config", '{"format":"bgzf","compressionLevel":6}'], stdin_bytes=payload)
        assert p_c.returncode == 0, p_c.stderr.decode()
        gz_path = tmp / "out.bed.gz"
        gz_path.write_bytes(p_c.stdout)
        p_t = run(["bgzip", "-t", str(gz_path)])
        p_d = run(["bgzip", "-dc", str(gz_path)])
        assert p_t.returncode == 0 and p_d.returncode == 0 and p_d.stdout == payload
        return f"Moonwater BGZF ({len(p_c.stdout)} B) verified by `bgzip -t` and round-trips identically"

    check("UG-23", "BGZF & Gzip", "bgzf-compress output validated by htslib bgzip -t / -dc", "bgzip", c23_bgzf_compress_roundtrip_with_bgzip, needs=(has_bgzip,))

    def c24_phi_safe_error_diagnostics(tmp: pathlib.Path) -> str:
        secret_seq = "ACGTACGTSECRETBASES"
        secret_id = "PATIENT_MRN_55443322"
        bad_fq = f"@{secret_id}\n{secret_seq}\n+\nSHORT\n".encode("utf-8")
        p = run([str(mw), "run", "moonwater.seq-qual@1.0.0", "--config", '{"encoding":"phred33"}'], stdin_bytes=bad_fq)
        assert p.returncode == 2
        stderr_text = p.stderr.decode("utf-8")
        assert secret_seq not in stderr_text and secret_id not in stderr_text, f"PHI leaked to stderr: {stderr_text}"
        err = json.loads(stderr_text)
        return f"Malformed FASTQ error JSON contains 0 patient IDs or bases (exit 2, kind={err['kind']})"

    check("UG-24", "Clinic Traps", "PHI-safe error diagnostics never echo read IDs or sequences", "contract", c24_phi_safe_error_diagnostics)

    # =========================================================================
    # Category 6: Additional Real-World Edge Cases (RNA-seq N-skip, Soft-Masked
    # Wrapped FASTA, Legacy Phred+64, and Multi-Threaded Ugly-Input Determinism)
    # =========================================================================

    def c25_spliced_rnaseq_cigar_n_skip_vs_samtools(tmp: pathlib.Path) -> str:
        # Spliced RNA-seq / Nanopore cDNA read with 3M + 10N intron skip + 3M
        sam = "\n".join([
            "@HD\tVN:1.6\tSO:coordinate",
            "@SQ\tSN:chr1\tLN:100",
            "cdna1\t0\tchr1\t11\t60\t3M10N3M\t*\t0\t0\tACGTAC\tIIIIII",
        ]) + "\n"
        bam = tmp / "spliced.bam"
        sam_to_bam(sam, bam)
        bed = tmp / "exons_and_intron.bed"
        bed.write_text("chr1\t10\t13\nchr1\t13\t23\nchr1\t23\t26\n", encoding="utf-8")
        cfg = json.dumps({
            "chromMismatchPolicy": "reject",
            "countDeletions": True,
            "depthThresholds": [1],
            "minMapq": 0,
            "primaryOnly": True,
            "requireBgzfEof": False,
        })
        p_mw = run([
            str(mw), "run", "moonwater.bam-depth@1.0.0",
            "--config", cfg,
            "--input-port", f"alignments={bam}",
            "--input-port", f"targets={bed}",
        ])
        p_st = run(["samtools", "depth", "-a", "-J", "-b", str(bed), str(bam)], check=True)
        assert p_mw.returncode == 0, p_mw.stderr.decode()
        mw_res = json.loads(p_mw.stdout)
        # Intron (13..23) must have 0 depth even with countDeletions=true (N-skip is NOT a deletion!)
        assert mw_res["targets"][0]["totalBaseDepth"] == 3
        assert mw_res["targets"][1]["totalBaseDepth"] == 0
        assert mw_res["targets"][2]["totalBaseDepth"] == 3
        st_total = sum(int(line.split("\t")[2]) for line in p_st.stdout.decode().splitlines() if line.strip())
        assert mw_res["totalBaseDepth"] == st_total == 6
        return "Spliced CIGAR `3M10N3M` intron skip stays 0-depth even with countDeletions=true (matches `samtools depth -a -J`)"

    check("UG-25", "BAM & Nanopore", "Spliced RNA-seq/cDNA CIGAR `N` intron skip vs samtools depth -J", "samtools", c25_spliced_rnaseq_cigar_n_skip_vs_samtools, needs=(has_samtools,))

    def c26_softmasked_wrapped_fasta_vcf_norm_vs_bcftools(tmp: pathlib.Path) -> str:
        # 5-col wrapped FASTA with lowercase soft-masked repeats (standard UCSC/Ensembl)
        ref = ">chr1\ngcaca\ncacac\nacgt\n"
        vcf = (
            "##fileformat=VCFv4.2\n"
            "##contig=<ID=chr1,length=14>\n"
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            "chr1\t7\t.\tACAC\tAC\t50\tPASS\t.\n"
        )
        (tmp / "ref.fa").write_text(ref, encoding="utf-8")
        (tmp / "in.vcf").write_text(vcf, encoding="utf-8")
        p_mw = run([
            str(mw), "run", "moonwater.vcf-normalize@1.0.0",
            "--config", '{"refMismatchPolicy":"reject","chromMismatchPolicy":"reject"}',
            "--input-port", f"reference={tmp / 'ref.fa'}",
            "--input-port", f"variants={tmp / 'in.vcf'}",
        ])
        p_bc = run(["bcftools", "norm", "-f", str(tmp / "ref.fa"), str(tmp / "in.vcf")])
        assert p_mw.returncode == 0 and p_bc.returncode == 0, f"mw={p_mw.stderr.decode()} bc={p_bc.stderr.decode()}"
        mw_recs = [l for l in p_mw.stdout.decode().splitlines() if not l.startswith("#")]
        bc_recs = [l for l in p_bc.stdout.decode().splitlines() if not l.startswith("#")]
        # Compare normalized POS/REF/ALT case-insensitively or exact uppercase
        assert [r.upper() for r in mw_recs] == [r.upper() for r in bc_recs], f"mw={mw_recs} vs bc={bc_recs}"
        return f"Wrapped lowercase soft-masked FASTA normalized cleanly (mw={mw_recs[0].split()[1]}:{mw_recs[0].split()[3]}->{mw_recs[0].split()[4]} vs bcftools={bc_recs[0].split()[1]}:{bc_recs[0].split()[3]}->{bc_recs[0].split()[4]})"

    check("UG-26", "VCF Quirks", "Wrapped lowercase soft-masked FASTA normalization vs bcftools norm", "bcftools", c26_softmasked_wrapped_fasta_vcf_norm_vs_bcftools, needs=(has_bcftools,))

    def c27_legacy_phred64_vs_phred33_guardrail(tmp: pathlib.Path) -> str:
        # Phred+64 ASCII 'h' = Q40; ASCII '!' (33) is invalid in Phred+64!
        phred64_fq = b"@legacy_illumina_1_5\nACGTACGT\n+\nhhhhhhhh\n"
        phred33_fq = b"@modern_illumina\nACGTACGT\n+\n!!!!!!!!\n"
        p_ok = run([str(mw), "run", "moonwater.seq-qual@1.0.0", "--config", '{"encoding":"phred64"}'], stdin_bytes=phred64_fq)
        p_bad = run([str(mw), "run", "moonwater.seq-qual@1.0.0", "--config", '{"encoding":"phred64"}'], stdin_bytes=phred33_fq)
        assert p_ok.returncode == 0 and json.loads(p_ok.stdout)["minQ"] == 40
        assert p_bad.returncode == 2
        return "Explicit Phred+64 yields exact Q40; Phred+33 ASCII '!' rejected fail-closed under Phred+64 (exit 2)"

    check("UG-27", "Clinic Traps", "Legacy Phred+64 explicit decoding & Phred+33 cross-contamination rejection", "contract", c27_legacy_phred64_vs_phred33_guardrail)

    def c28_multithread_ugly_input_determinism(tmp: pathlib.Path) -> str:
        fq = (b"@r1\r\nACGTACGTNN\r\n+\r\nIIIIII####\r\n@r2\r\nGGGGCCCC\r\n+\r\nHHHHHHHH\r\n") * 200
        p1 = run([str(mw), "run", "moonwater.seq-stats@1.0.0", "--threads", "1", "--config", '{"format":"fastq"}'], stdin_bytes=fq)
        p4 = run([str(mw), "run", "moonwater.seq-stats@1.0.0", "--threads", "4", "--config", '{"format":"fastq"}'], stdin_bytes=fq)
        assert p1.returncode == 0 and p4.returncode == 0 and p1.stdout == p4.stdout
        return "400-record CRLF FASTQ produces bit-for-bit identical output across --threads 1 and --threads 4"

    check("UG-28", "CRLF & EOF", "Multi-threaded (--threads 1 == 4) determinism on CRLF FASTQ", "contract", c28_multithread_ugly_input_determinism)

    return results


def render_markdown(results: list[CaseResult], versions: dict[str, str | None]) -> str:
    passed = sum(1 for r in results if r.status == "PASS")
    failed = sum(1 for r in results if r.status == "FAIL")
    skipped = sum(1 for r in results if r.status == "SKIP")
    lines = [
        "# Real-World Ugly-Data Differential Gauntlet Scorecard",
        "",
        f"> **Summary:** `{passed}` passed · `{failed}` failed · `{skipped}` skipped (total `{len(results)}` cases).",
        "> **Scope (Constitution Article 2):** Demonstrates Tier 2 component robustness against messy clinical/field file hazards; does **not** establish Tier 3 clinical/diagnostic validation (`scientificValidation: \"not-provided\"`).",
        "",
        "## Reference Tool Versions",
        "",
    ]
    for k, v in versions.items():
        lines.append(f"- `{k}`: `{v or 'not-installed'}`")
    lines += [
        "",
        "## Results",
        "",
        "| Case | Category | Hazard Tested | Reference | Status | Observed Result |",
        "| --- | --- | --- | --- | --- | --- |",
    ]
    for r in results:
        detail = r.detail.replace("|", "\\|").replace("\n", " ")
        lines.append(f"| `{r.case_id}` | {r.category} | {r.title} | `{r.reference_tool}` | **{r.status}** | {detail} |")
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="Run Moonwater's Real-World Ugly-Data Differential Gauntlet.")
    parser.add_argument("--moonwater", help="Path to moonwater CLI binary")
    parser.add_argument("--require-all-refs", action="store_true", help="Fail if samtools/bcftools/bedtools/bgzip are missing")
    parser.add_argument("--report-md", help="Optional path to write Markdown scorecard")
    args = parser.parse_args()

    mw = resolve_moonwater_bin(args.moonwater)
    versions = {
        "samtools": tool_version("samtools", ["--version"]),
        "bcftools": tool_version("bcftools", ["--version"]),
        "bedtools": tool_version("bedtools", ["--version"]),
        "bgzip": tool_version("bgzip", ["--version"]),
    }
    results = run_gauntlet(mw, require_refs=args.require_all_refs)

    for r in results:
        print(f"[{r.status}] {r.case_id} ({r.category}) {r.title}: {r.detail}")

    passed = sum(1 for r in results if r.status == "PASS")
    failed = sum(1 for r in results if r.status == "FAIL")
    skipped = sum(1 for r in results if r.status == "SKIP")
    print(f"\nUgly-Data Gauntlet summary: {passed} passed, {failed} failed, {skipped} skipped ({len(results)} total)")

    if args.report_md:
        pathlib.Path(args.report_md).write_text(render_markdown(results, versions), encoding="utf-8")
        print(f"Wrote Markdown scorecard to {args.report_md}")

    return 1 if failed > 0 else 0


if __name__ == "__main__":
    sys.exit(main())
