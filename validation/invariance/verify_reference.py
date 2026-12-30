#!/usr/bin/env python3
"""Equivariance & Invariance verification suite (Goal 4 / Tier 2b).

Verifies scientific contract invariants that must hold identically regardless of
compression framing, representation ordering, or strand orientation:
  1. BGZF compression-level invariance (levels 1, 6, 9):
     - bam-stats, bam-depth, bam-mod-pileup, bam-allele-counts, bam-umi-stats
     - bam-index (.bai region slice equivalence via samtools view -X)
     - vcf-stats, seq-stats (via moonwater.bgzf-compress levels 1, 6, 9)
  2. Read-order & QNAME permutation invariance (5 deterministic seeds):
     - bam-stats, bam-depth, bam-allele-counts, bam-mod-pileup produce
       byte-identical output when aligned BAM records are shuffled and QNAMEs
       are deterministically relabeled.
  3. Reverse-complement involution & strand-symmetry equivariance:
     - seq-revcomp(seq-revcomp(x)) == x across FASTA & FASTQ (IUPAC + Phred)
     - seq-stats(seq-revcomp(x)) == seq-stats(x)
     - seq-kmer(seq-revcomp(x)) == seq-kmer(x) (canonical k=5, FASTA & FASTQ)
  4. Input-order permutation invariance for set/interval tools:
     - bed-merge, bed-stats, bed-intersect (B shuffled / A+B shuffled),
       bed-subtract (B shuffled), bed-complement (genome order) across 5 seeds.
"""

from __future__ import annotations

import json
import random
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent


def run_cmd(cmd: list[str], *, stdin_bytes: bytes | None = None) -> bytes:
    proc = subprocess.run(cmd, input=stdin_bytes, capture_output=True)
    if proc.returncode != 0:
        raise RuntimeError(
            f"command failed ({proc.returncode}): {' '.join(cmd)}\n"
            f"stderr:\n{proc.stderr.decode('utf-8', errors='replace')}"
        )
    return proc.stdout


def recompress_bam_bgzf_level(samtools: str, src_bam: Path, dst_bam: Path, level: int) -> None:
    """Re-encode BAM via SAM -> BAM at explicit BGZF compression level."""
    sam_bytes = run_cmd([samtools, "view", "-h", str(src_bam)])
    run_cmd([samtools, "view", "-b", "-l", str(level), "-o", str(dst_bam), "-"], stdin_bytes=sam_bytes)


def check_bgzf_level_invariance(mw: Path, samtools: str, tmp: Path) -> int:
    """Check 1: BGZF compression levels 1, 6, 9 produce identical tool outputs."""
    checks = 0

    # 1a. BAM tools over sample.bam (coordinate-sorted) re-encoded at levels 1, 6, 9
    src_bam = ROOT / "crates/bam-index/fixtures/sample.bam"
    bam_levels: dict[int, Path] = {}
    for lvl in (1, 6, 9):
        p = tmp / f"sample_l{lvl}.bam"
        recompress_bam_bgzf_level(samtools, src_bam, p, lvl)
        bam_levels[lvl] = p
    # Verify compressed byte streams actually differ across levels 1 vs 9
    assert bam_levels[1].read_bytes() != bam_levels[9].read_bytes(), (
        "expected BGZF level 1 and level 9 BAM bytes to differ"
    )

    # bam-stats
    out_stats = {
        lvl: run_cmd([str(mw), "run", "moonwater.bam-stats", "--config", "{}", "--input", str(p)])
        for lvl, p in bam_levels.items()
    }
    assert out_stats[1] == out_stats[6] == out_stats[9], "bam-stats varied across BGZF levels"
    checks += 1

    # bam-depth
    bed_path = tmp / "regions.bed"
    bed_path.write_text("chr1\t0\t1000\nchr2\t0\t1000\n", encoding="utf-8")
    out_depth = {
        lvl: run_cmd([
            str(mw), "run", "moonwater.bam-depth",
            "--config", "{}",
            "--input-port", f"alignments={p}",
            "--input-port", f"targets={bed_path}",
        ])
        for lvl, p in bam_levels.items()
    }
    assert out_depth[1] == out_depth[6] == out_depth[9], "bam-depth varied across BGZF levels"
    checks += 1

    # bam-allele-counts
    vcf_path = tmp / "sites.vcf"
    vcf_path.write_text(
        "##fileformat=VCFv4.2\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        "chr1\t105\t.\tA\tG\t50\tPASS\t.\n"
        "chr2\t55\t.\tC\tT\t50\tPASS\t.\n",
        encoding="utf-8",
    )
    out_ac = {
        lvl: run_cmd([
            str(mw), "run", "moonwater.bam-allele-counts",
            "--config", "{}",
            "--input-port", f"alignments={p}",
            "--input-port", f"sites={vcf_path}",
        ])
        for lvl, p in bam_levels.items()
    }
    assert out_ac[1] == out_ac[6] == out_ac[9], "bam-allele-counts varied across BGZF levels"
    checks += 1

    # bam-index (.bai): virtual offsets change across levels, so sliced reads must be invariant
    bai_queries: dict[int, bytes] = {}
    for lvl, p in bam_levels.items():
        bai_p = tmp / f"sample_l{lvl}.bam.bai"
        run_cmd([
            str(mw), "run", "moonwater.bam-index",
            "--config", '{"format":"bai"}',
            "--input", str(p),
            "--output", str(bai_p),
        ])
        bai_queries[lvl] = run_cmd([samtools, "view", "-X", str(p), str(bai_p), "chr1:1-500"])
    assert bai_queries[1] == bai_queries[6] == bai_queries[9], "bam-index slice varied across BGZF levels"
    checks += 1

    # bam-mod-pileup on methylation fixture re-encoded at levels 1, 6, 9
    mod_bam = ROOT / "crates/bam-mod-pileup/fixtures/sample-mods.bam"
    assert mod_bam.exists(), f"missing fixture {mod_bam}"
    mod_outs: dict[int, bytes] = {}
    for lvl in (1, 6, 9):
        p = tmp / f"mod_l{lvl}.bam"
        recompress_bam_bgzf_level(samtools, mod_bam, p, lvl)
        mod_outs[lvl] = run_cmd([
            str(mw), "run", "moonwater.bam-mod-pileup", "--config", "{}", "--input", str(p)
        ])
    assert mod_outs[1] == mod_outs[6] == mod_outs[9], "bam-mod-pileup varied across BGZF levels"
    checks += 1

    # bam-umi-stats on UMI fixture re-encoded at levels 1, 6, 9
    umi_bam = ROOT / "crates/bam-umi-stats/fixtures/sample.bam"
    assert umi_bam.exists(), f"missing fixture {umi_bam}"
    umi_outs: dict[int, bytes] = {}
    for lvl in (1, 6, 9):
        p = tmp / f"umi_l{lvl}.bam"
        recompress_bam_bgzf_level(samtools, umi_bam, p, lvl)
        umi_outs[lvl] = run_cmd([
            str(mw), "run", "moonwater.bam-umi-stats", "--config", "{}", "--input", str(p)
        ])
    assert umi_outs[1] == umi_outs[6] == umi_outs[9], "bam-umi-stats varied across BGZF levels"
    checks += 1

    # 1b. VCF & FASTQ compressed via moonwater.bgzf-compress at levels 1, 6, 9
    vcf_src = ROOT / "crates/vcf-stats/fixtures/sample.vcf"
    vcf_outs: dict[int, bytes] = {}
    for lvl in (1, 6, 9):
        gz_p = tmp / f"sample_l{lvl}.vcf.gz"
        run_cmd([
            str(mw), "run", "moonwater.bgzf-compress",
            "--config", json.dumps({"compressionLevel": lvl}),
            "--input", str(vcf_src),
            "--output", str(gz_p),
        ])
        vcf_outs[lvl] = run_cmd([
            str(mw), "run", "moonwater.vcf-stats", "--config", "{}", "--decompress", "gzip", "--input", str(gz_p)
        ])
    assert vcf_outs[1] == vcf_outs[6] == vcf_outs[9], "vcf-stats varied across BGZF levels"
    checks += 1

    fq_src = ROOT / "crates/seq-stats/fixtures/sample-reads.fq"
    fq_outs: dict[int, bytes] = {}
    for lvl in (1, 6, 9):
        gz_p = tmp / f"sample_l{lvl}.fastq.gz"
        run_cmd([
            str(mw), "run", "moonwater.bgzf-compress",
            "--config", json.dumps({"compressionLevel": lvl}),
            "--input", str(fq_src),
            "--output", str(gz_p),
        ])
        fq_outs[lvl] = run_cmd([
            str(mw), "run", "moonwater.seq-stats", "--config", '{"format":"fastq"}', "--decompress", "gzip", "--input", str(gz_p)
        ])
    assert fq_outs[1] == fq_outs[6] == fq_outs[9], "seq-stats varied across BGZF levels"
    checks += 1

    return checks


def check_bam_permutation_invariance(mw: Path, samtools: str, tmp: Path) -> int:
    """Check 2: Read-order and QNAME permutation invariance for order-independent reducers."""
    checks = 0
    src_bam = ROOT / "crates/bam-index/fixtures/sample.bam"
    sam_text = run_cmd([samtools, "view", "-h", str(src_bam)]).decode("utf-8")
    header_lines = [l for l in sam_text.splitlines() if l.startswith("@")]
    # Clear SO:coordinate in @HD for shuffled BAMs so header stays honest
    header_unsorted = [
        "@HD\tVN:1.6\tSO:unsorted" if l.startswith("@HD") else l
        for l in header_lines
    ]
    body_lines = [l for l in sam_text.splitlines() if l and not l.startswith("@")]
    assert len(body_lines) >= 3

    bed_path = tmp / "perm_regions.bed"
    bed_path.write_text("chr1\t0\t1000\nchr2\t0\t1000\n", encoding="utf-8")

    base_unsorted_bam = tmp / "base_unsorted.bam"
    run_cmd(
        [samtools, "view", "--no-PG", "-b", "-o", str(base_unsorted_bam), "-"],
        stdin_bytes=("\n".join(header_unsorted + body_lines) + "\n").encode("utf-8"),
    )
    base_stats_orig = json.loads(
        run_cmd([str(mw), "run", "moonwater.bam-stats", "--config", "{}", "--input", str(src_bam)])
    )
    base_stats = run_cmd([str(mw), "run", "moonwater.bam-stats", "--config", "{}", "--input", str(base_unsorted_bam)])
    base_stats_parsed = json.loads(base_stats)
    for k in ("cigarOps", "mapq", "qcFail", "qcPass", "readLength", "references", "unplacedUnmapped"):
        assert base_stats_parsed[k] == base_stats_orig[k]
    base_depth = run_cmd([
        str(mw), "run", "moonwater.bam-depth",
        "--config", "{}",
        "--input-port", f"alignments={src_bam}",
        "--input-port", f"targets={bed_path}",
    ])
    sites_vcf = tmp / "perm_sites.vcf"
    sites_vcf.write_text(
        "##fileformat=VCFv4.2\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        "chr1\t105\t.\tA\tG\t50\tPASS\t.\n"
        "chr2\t55\t.\tC\tT\t50\tPASS\t.\n",
        encoding="utf-8",
    )
    base_ac = run_cmd([
        str(mw), "run", "moonwater.bam-allele-counts",
        "--config", "{}",
        "--input-port", f"alignments={src_bam}",
        "--input-port", f"sites={sites_vcf}",
    ])

    for seed in range(5):
        rng = random.Random(202600 + seed)
        permuted = list(body_lines)
        rng.shuffle(permuted)
        # Relabel QNAMEs uniquely per permutation
        relabeled = []
        for idx, line in enumerate(permuted):
            cols = line.split("\t")
            cols[0] = f"perm_s{seed}_r{idx:04d}"
            relabeled.append("\t".join(cols))
        sam_perm = ("\n".join(header_unsorted + relabeled) + "\n").encode("utf-8")
        perm_bam = tmp / f"perm_{seed}.bam"
        run_cmd([samtools, "view", "--no-PG", "-b", "-o", str(perm_bam), "-"], stdin_bytes=sam_perm)

        p_stats = run_cmd([str(mw), "run", "moonwater.bam-stats", "--config", "{}", "--input", str(perm_bam)])
        assert p_stats == base_stats, f"bam-stats not permutation/QNAME invariant (seed={seed})"

        p_depth = run_cmd([
            str(mw), "run", "moonwater.bam-depth",
            "--config", "{}",
            "--input-port", f"alignments={perm_bam}",
            "--input-port", f"targets={bed_path}",
        ])
        assert p_depth == base_depth, f"bam-depth not permutation/QNAME invariant (seed={seed})"

        p_ac = run_cmd([
            str(mw), "run", "moonwater.bam-allele-counts",
            "--config", "{}",
            "--input-port", f"alignments={perm_bam}",
            "--input-port", f"sites={sites_vcf}",
        ])
        assert p_ac == base_ac, f"bam-allele-counts not permutation/QNAME invariant (seed={seed})"
        checks += 3

    # Also test bam-mod-pileup on shuffled & QNAME-relabeled methylation reads
    mod_bam = ROOT / "crates/bam-mod-pileup/fixtures/sample-mods.bam"
    assert mod_bam.exists(), f"missing fixture {mod_bam}"
    mod_sam = run_cmd([samtools, "view", "-h", str(mod_bam)]).decode("utf-8")
    m_hdr = [
        "@HD\tVN:1.6\tSO:unsorted" if l.startswith("@HD") else l
        for l in mod_sam.splitlines() if l.startswith("@")
    ]
    m_body = [l for l in mod_sam.splitlines() if l and not l.startswith("@")]
    base_mod = run_cmd([
        str(mw), "run", "moonwater.bam-mod-pileup", "--config", "{}", "--input", str(mod_bam)
    ])
    for seed in range(3):
        rng = random.Random(303600 + seed)
        permuted = list(m_body)
        rng.shuffle(permuted)
        relabeled = []
        for idx, line in enumerate(permuted):
            cols = line.split("\t")
            cols[0] = f"modperm_s{seed}_r{idx:04d}"
            relabeled.append("\t".join(cols))
        p_bam = tmp / f"mod_perm_{seed}.bam"
        run_cmd(
            [samtools, "view", "--no-PG", "-b", "-o", str(p_bam), "-"],
            stdin_bytes=("\n".join(m_hdr + relabeled) + "\n").encode("utf-8"),
        )
        p_mod = run_cmd([
            str(mw), "run", "moonwater.bam-mod-pileup", "--config", "{}", "--input", str(p_bam)
        ])
        assert p_mod == base_mod, f"bam-mod-pileup not permutation/QNAME invariant (seed={seed})"
        checks += 1

    return checks


def check_revcomp_symmetry(mw: Path, tmp: Path) -> int:
    """Check 3: seq-revcomp involution and seq-stats strand-symmetry equivariance."""
    checks = 0
    rng = random.Random(4042026)
    iupac = "ACGTRYSWKMBDHVNacgtryswkmbdhvn"

    # 3a. FASTA with IUPAC codes
    fa_lines = []
    for i in range(25):
        length = rng.randint(1, 220)
        seq = "".join(rng.choice(iupac) for _ in range(length))
        fa_lines.append(f">seq_{i:02d} len={length}\n{seq}\n")
    fa_path = tmp / "iupac.fa"
    fa_bytes = "".join(fa_lines).encode("ascii")
    fa_path.write_bytes(fa_bytes)

    fa_cfg = '{"alphabet":"dna","format":"fasta","lineWidth":0,"unknownBytePolicy":"reject"}'
    rc1 = run_cmd([str(mw), "run", "moonwater.seq-revcomp", "--config", fa_cfg, "--input", str(fa_path)])
    rc1_path = tmp / "iupac_rc1.fa"
    rc1_path.write_bytes(rc1)
    rc2 = run_cmd([str(mw), "run", "moonwater.seq-revcomp", "--config", fa_cfg, "--input", str(rc1_path)])
    assert rc2 == fa_bytes, "seq-revcomp is not involutive on FASTA with IUPAC codes"
    checks += 1

    def assert_revcomp_stats_equivariant(orig: dict, rc: dict, label: str) -> None:
        # Exact strand equivariance: A<->T and C<->G swap; N/U/other and all summary stats are invariant.
        expected_bc = {
            "a": orig["baseCounts"]["t"],
            "t": orig["baseCounts"]["a"],
            "c": orig["baseCounts"]["g"],
            "g": orig["baseCounts"]["c"],
            "n": orig["baseCounts"]["n"],
            "u": orig["baseCounts"]["u"],
            "other": orig["baseCounts"]["other"],
        }
        assert rc["baseCounts"] == expected_bc, f"{label} baseCounts equivariance failed"
        for k in ("calledBases", "emptyRecordCount", "gcBases", "l50", "maxLength", "minLength", "n50", "recordCount", "totalBases"):
            assert rc[k] == orig[k], f"{label} invariant {k} failed: {orig[k]} != {rc[k]}"

    s_orig = json.loads(run_cmd([str(mw), "run", "moonwater.seq-stats", "--config", '{"format":"fasta"}', "--input", str(fa_path)]))
    s_rc = json.loads(run_cmd([str(mw), "run", "moonwater.seq-stats", "--config", '{"format":"fasta"}', "--input", str(rc1_path)]))
    assert_revcomp_stats_equivariant(s_orig, s_rc, "FASTA")
    checks += 1

    # 3b. FASTQ with varied Phred scores
    fq_lines = []
    for i in range(25):
        length = rng.randint(5, 180)
        seq = "".join(rng.choice("ACGTNacgtn") for _ in range(length))
        qual = "".join(chr(rng.randint(33, 73)) for _ in range(length))
        fq_lines.append(f"@read_{i:02d}\n{seq}\n+\n{qual}\n")
    fq_path = tmp / "reads.fq"
    fq_bytes = "".join(fq_lines).encode("ascii")
    fq_path.write_bytes(fq_bytes)

    fq_cfg = '{"alphabet":"dna","format":"fastq","lineWidth":0,"unknownBytePolicy":"reject"}'
    fq_rc1 = run_cmd([str(mw), "run", "moonwater.seq-revcomp", "--config", fq_cfg, "--input", str(fq_path)])
    fq_rc1_path = tmp / "reads_rc1.fq"
    fq_rc1_path.write_bytes(fq_rc1)
    fq_rc2 = run_cmd([str(mw), "run", "moonwater.seq-revcomp", "--config", fq_cfg, "--input", str(fq_rc1_path)])
    assert fq_rc2 == fq_bytes, "seq-revcomp is not involutive on FASTQ"
    checks += 1

    fs_orig = json.loads(run_cmd([str(mw), "run", "moonwater.seq-stats", "--config", '{"format":"fastq"}', "--input", str(fq_path)]))
    fs_rc = json.loads(run_cmd([str(mw), "run", "moonwater.seq-stats", "--config", '{"format":"fastq"}', "--input", str(fq_rc1_path)]))
    assert_revcomp_stats_equivariant(fs_orig, fs_rc, "FASTQ")
    checks += 1

    # 3c. Canonical seq-kmer (k=5) invariance under reverse-complement (FASTA & FASTQ)
    kmer_fa_cfg = '{"k":5,"canonical":true,"alphabet":"dna","format":"fasta","minCount":1,"ambiguousBasePolicy":"skip"}'
    km_fa_orig = run_cmd([str(mw), "run", "moonwater.seq-kmer", "--config", kmer_fa_cfg, "--input", str(fa_path)])
    km_fa_rc = run_cmd([str(mw), "run", "moonwater.seq-kmer", "--config", kmer_fa_cfg, "--input", str(rc1_path)])
    assert km_fa_rc == km_fa_orig, "seq-kmer (canonical, FASTA) not revcomp invariant"
    kmer_fq_cfg = '{"k":5,"canonical":true,"alphabet":"dna","format":"fastq","minCount":1,"ambiguousBasePolicy":"skip"}'
    km_fq_orig = run_cmd([str(mw), "run", "moonwater.seq-kmer", "--config", kmer_fq_cfg, "--input", str(fq_path)])
    km_fq_rc = run_cmd([str(mw), "run", "moonwater.seq-kmer", "--config", kmer_fq_cfg, "--input", str(fq_rc1_path)])
    assert km_fq_rc == km_fq_orig, "seq-kmer (canonical, FASTQ) not revcomp invariant"
    checks += 2

    return checks


def check_bed_permutation_invariance(mw: Path, tmp: Path) -> int:
    """Check 4: BED set-algebra input-order invariance across 5 seeds."""
    checks = 0
    intervals = [
        "chr1\t10\t50",
        "chr1\t40\t90",
        "chr1\t120\t200",
        "chr2\t5\t30",
        "chr2\t30\t60",
        "chr3\t100\t500",
        "chr3\t250\t350",
    ]
    b_intervals = [
        "chr1\t20\t60",
        "chr1\t150\t180",
        "chr2\t0\t40",
        "chr3\t200\t300",
        "chr3\t400\t450",
    ]
    base_bed = tmp / "base.bed"
    base_bed.write_text("\n".join(intervals) + "\n", encoding="utf-8")
    base_b = tmp / "base_b.bed"
    base_b.write_text("\n".join(b_intervals) + "\n", encoding="utf-8")
    genome_sizes = tmp / "genome.sizes"
    genome_sizes.write_text("chr1\t1000\nchr2\t1000\nchr3\t1000\n", encoding="utf-8")

    base_merge = run_cmd([str(mw), "run", "moonwater.bed-merge", "--config", '{"distance":0}', "--input", str(base_bed)])
    base_stats = run_cmd([str(mw), "run", "moonwater.bed-stats", "--config", "{}", "--input", str(base_bed)])
    base_isec = run_cmd([
        str(mw), "run", "moonwater.bed-intersect",
        "--config", '{"mode":"intersect"}',
        "--input-port", f"a={base_bed}",
        "--input-port", f"b={base_b}",
    ])
    base_isec_sorted = sorted(base_isec.decode("utf-8").splitlines())
    base_sub = run_cmd([
        str(mw), "run", "moonwater.bed-subtract",
        "--config", '{"mode":"trim"}',
        "--input-port", f"a={base_bed}",
        "--input-port", f"b={base_b}",
    ])
    base_comp = run_cmd([
        str(mw), "run", "moonwater.bed-complement",
        "--config", '{"chromOrder":"genome"}',
        "--input-port", f"intervals={base_bed}",
        "--input-port", f"genome={genome_sizes}",
    ])

    for seed in range(5):
        rng = random.Random(5052026 + seed)
        shuffled = list(intervals)
        rng.shuffle(shuffled)
        shuf_bed = tmp / f"shuf_{seed}.bed"
        shuf_bed.write_text("\n".join(shuffled) + "\n", encoding="utf-8")

        shuffled_b = list(b_intervals)
        rng.shuffle(shuffled_b)
        shuf_b = tmp / f"shuf_b_{seed}.bed"
        shuf_b.write_text("\n".join(shuffled_b) + "\n", encoding="utf-8")

        m_out = run_cmd([str(mw), "run", "moonwater.bed-merge", "--config", '{"distance":0}', "--input", str(shuf_bed)])
        s_out = run_cmd([str(mw), "run", "moonwater.bed-stats", "--config", "{}", "--input", str(shuf_bed)])
        assert m_out == base_merge, f"bed-merge not input-order invariant (seed={seed})"
        assert s_out == base_stats, f"bed-stats not input-order invariant (seed={seed})"

        # bed-intersect: shuffling B alone is byte-identical; shuffling both A and B preserves sorted multiset.
        isec_b = run_cmd([
            str(mw), "run", "moonwater.bed-intersect",
            "--config", '{"mode":"intersect"}',
            "--input-port", f"a={base_bed}",
            "--input-port", f"b={shuf_b}",
        ])
        assert isec_b == base_isec, f"bed-intersect not B-order invariant (seed={seed})"
        isec_ab = run_cmd([
            str(mw), "run", "moonwater.bed-intersect",
            "--config", '{"mode":"intersect"}',
            "--input-port", f"a={shuf_bed}",
            "--input-port", f"b={shuf_b}",
        ])
        assert sorted(isec_ab.decode("utf-8").splitlines()) == base_isec_sorted, (
            f"bed-intersect not A+B multiset invariant (seed={seed})"
        )

        # bed-subtract: shuffling B alone is byte-identical.
        sub_b = run_cmd([
            str(mw), "run", "moonwater.bed-subtract",
            "--config", '{"mode":"trim"}',
            "--input-port", f"a={base_bed}",
            "--input-port", f"b={shuf_b}",
        ])
        assert sub_b == base_sub, f"bed-subtract not B-order invariant (seed={seed})"

        # bed-complement: genome-ordered output is byte-identical when intervals are shuffled.
        comp_out = run_cmd([
            str(mw), "run", "moonwater.bed-complement",
            "--config", '{"chromOrder":"genome"}',
            "--input-port", f"intervals={shuf_bed}",
            "--input-port", f"genome={genome_sizes}",
        ])
        assert comp_out == base_comp, f"bed-complement not input-order invariant (seed={seed})"
        checks += 6

    return checks


def main() -> int:
    samtools = shutil.which("samtools")
    if not samtools:
        print("ERROR: samtools not found on PATH", file=sys.stderr)
        return 1

    mw = ROOT / "target/release/moonwater"
    if not mw.exists():
        mw = ROOT / "target/debug/moonwater"
    if not mw.exists():
        run_cmd(["cargo", "build", "--locked", "-p", "moonwater-cli"])
        mw = ROOT / "target/debug/moonwater"

    with tempfile.TemporaryDirectory(prefix="mw_invariance_") as tmp_str:
        tmp = Path(tmp_str)
        c1 = check_bgzf_level_invariance(mw, samtools, tmp)
        c2 = check_bam_permutation_invariance(mw, samtools, tmp)
        c3 = check_revcomp_symmetry(mw, tmp)
        c4 = check_bed_permutation_invariance(mw, tmp)
        total = c1 + c2 + c3 + c4
        print(
            f"PASS [invariance] {total} equivariance & invariance checks passed "
            f"(BGZF levels={c1}, BAM permutation/QNAME={c2}, revcomp/strand={c3}, BED order={c4})."
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
