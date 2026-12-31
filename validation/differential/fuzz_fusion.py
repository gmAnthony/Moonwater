#!/usr/bin/env python3
"""Seeded malformed-input differential fuzzer for Phase E recipe fusion (ADR-0025).

Zero external dependencies (Python 3.10+ stdlib only). Compiles representative
recipes for all three ADR-0025 fused kernel families in both fused (default) and
unfused (`--no-fuse`) modes and asserts exact equivalence across randomized valid
AND adversarial/malformed inputs:

  1. SeqFilterFanoutKernel: `recipes/fastq-qc-bundle.json`
     (truncated FASTQ, mismatched seq/qual lengths, bad headers, invalid Phred, empty)
  2. VcfPipelineKernel: `recipes/clinical-panel-vcf-qc.json`
     (missing #CHROM, bad POS/QUAL/column count, chr1-vs-1 mismatch, bad BED coords, truncation)
  3. BamFanoutKernel (with hoisted predicates): `recipes/somatic-panel-tumor-normal-qc.json`
     (truncated BGZF blocks, corrupted DEFLATE/CRC32, plain SAM bytes, bad BAM magic/records,
      corrupted auxiliary BED/VCF ports)

For every case, asserts:
  - `fused (1T)` exit code == `unfused (1T)` exit code == `fused (4T)` exit code
  - On exit 0: exact byte-for-byte stdout equality across all three runs
  - On non-zero exit: valid ADR-0010 JSON stderr and identical `exitCode` class

Component conformance only (`scientificValidation: "not-provided"`).
"""

from __future__ import annotations

import argparse
import json
import os
import random
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]

BGZF_EOF_BLOCK = bytes([
    0x1F, 0x8B, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x06, 0x00,
    0x42, 0x43, 0x02, 0x00, 0x1B, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
])


def discover_cli(explicit: str | None) -> Path:
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit))
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin:
        candidates.append(Path(env_bin))
    candidates.extend([
        REPO_ROOT / "target" / "debug" / "moonwater",
        REPO_ROOT / "target" / "release" / "moonwater",
    ])
    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand.resolve()
    raise FileNotFoundError(
        "Could not locate `moonwater` binary. Build with `cargo build -p moonwater-cli --bin moonwater` "
        "or pass --cli-bin."
    )


def run_cmd(argv: list[str], *, stdin_bytes: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        argv,
        input=stdin_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def compile_pair(cli: Path, recipe_path: Path, out_root: Path, label: str) -> tuple[Path, Path]:
    fused_dir = out_root / f"{label}_fused"
    unfused_dir = out_root / f"{label}_unfused"
    for mode_dir, extra_args in [
        (fused_dir, []),
        (unfused_dir, ["--no-fuse"]),
    ]:
        cmd = [
            str(cli),
            "compile-recipe",
            str(recipe_path),
            "--out",
            str(mode_dir),
            "--target",
            "native",
            "--profile",
            "dev",
            *extra_args,
        ]
        res = run_cmd(cmd)
        if res.returncode != 0:
            raise RuntimeError(
                f"compile-recipe failed for {label} ({extra_args}):\n"
                f"stdout:\n{res.stdout.decode('utf-8', errors='replace')}\n"
                f"stderr:\n{res.stderr.decode('utf-8', errors='replace')}"
            )
    fused_bin = fused_dir / "target" / "debug" / "compiled-recipe"
    unfused_bin = unfused_dir / "target" / "debug" / "compiled-recipe"
    if not fused_bin.is_file() or not unfused_bin.is_file():
        raise FileNotFoundError(f"Expected compiled binaries at {fused_bin} and {unfused_bin}")
    return fused_bin, unfused_bin


def parse_adr0010_error(stderr: bytes, context: str) -> dict[str, Any]:
    text = stderr.decode("utf-8", errors="replace").strip()
    try:
        obj = json.loads(text)
    except json.JSONDecodeError as exc:
        raise AssertionError(f"{context}: stderr is not valid ADR-0010 JSON: {text!r}") from exc
    if not isinstance(obj, dict) or "exitCode" not in obj or "kind" not in obj:
        raise AssertionError(f"{context}: malformed ADR-0010 error object: {obj!r}")
    return obj


def assert_fused_unfused_match(
    *,
    suite: str,
    case_label: str,
    unfused_bin: Path,
    fused_bin: Path,
    args: list[str],
    threads_list: tuple[int, ...] = (1, 4),
) -> tuple[int, str | None]:
    ref = run_cmd([str(unfused_bin), "--threads", "1", *args])
    ref_err = parse_adr0010_error(ref.stderr, f"{suite}/{case_label}/unfused-1T") if ref.returncode != 0 else None

    for threads in threads_list:
        cand = run_cmd([str(fused_bin), "--threads", str(threads), *args])
        if cand.returncode != ref.returncode:
            raise AssertionError(
                f"EXIT CODE DIVERGENCE in {suite}/{case_label} (fused {threads}T vs unfused 1T):\n"
                f"  unfused(1T) rc={ref.returncode} stderr={ref.stderr.decode('utf-8', errors='replace')!r}\n"
                f"  fused({threads}T)  rc={cand.returncode} stderr={cand.stderr.decode('utf-8', errors='replace')!r}"
            )
        if ref.returncode == 0:
            if cand.stdout != ref.stdout:
                raise AssertionError(
                    f"STDOUT DIVERGENCE in {suite}/{case_label} (fused {threads}T vs unfused 1T):\n"
                    f"  unfused: {ref.stdout[:400]!r}\n"
                    f"  fused:   {cand.stdout[:400]!r}"
                )
        else:
            cand_err = parse_adr0010_error(cand.stderr, f"{suite}/{case_label}/fused-{threads}T")
            assert ref_err is not None
            for field in ("exitCode", "kind", "step", "tool", "port", "line", "record"):
                if cand_err.get(field) != ref_err.get(field):
                    raise AssertionError(
                        f"ADR-0010 {field} DIVERGENCE in {suite}/{case_label} (fused {threads}T):\n"
                        f"  unfused={ref_err!r}\n  fused={cand_err!r}"
                    )
    return ref.returncode, (ref_err["kind"] if ref_err else None)


def make_bgzf_block(plain: bytes) -> bytes:
    comp = zlib.compressobj(level=6, method=zlib.DEFLATED, wbits=-15)
    cdata = comp.compress(plain) + comp.flush()
    total_len = 18 + len(cdata) + 8
    header = bytearray([
        0x1F, 0x8B, 0x08, 0x04, 0, 0, 0, 0, 0, 0xFF, 6, 0, ord("B"), ord("C"), 2, 0, 0, 0,
    ])
    struct.pack_into("<H", header, 16, total_len - 1)
    trailer = struct.pack("<II", zlib.crc32(plain) & 0xFFFFFFFF, len(plain))
    return bytes(header) + cdata + trailer


def make_valid_bam(rng: random.Random, n_reads: int = 30) -> bytes:
    sam_header = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:50000\n"
    ref_name = b"chr1\x00"
    header_plain = (
        b"BAM\x01"
        + struct.pack("<I", len(sam_header))
        + sam_header
        + struct.pack("<I", 1)
        + struct.pack("<I", len(ref_name))
        + ref_name
        + struct.pack("<I", 50000)
    )
    records = bytearray()
    pos = 100
    for i in range(n_reads):
        pos += rng.randint(1, 20)
        qname = f"r{i}\x00".encode("ascii")
        seq_len = 20
        cigar = struct.pack("<I", seq_len << 4)  # 20M
        # 4-bit encoded A=1, C=2, G=4, T=8 -> pair bytes
        seq_bytes = bytes([0x12] * (seq_len // 2))
        qual_bytes = bytes([30] * seq_len)
        flag = rng.choice([0, 0, 0, 16, 4, 256])  # mix primary, reverse, unmapped, secondary
        mapq = rng.choice([0, 10, 20, 40, 60])
        ref_id = -1 if (flag & 4) else 0
        rec_pos = -1 if (flag & 4) else pos
        block_size = 32 + len(qname) + len(cigar) + len(seq_bytes) + len(qual_bytes)
        records.extend(struct.pack(
            "<IiiBBHHHiiii",
            block_size, ref_id, rec_pos, len(qname), mapq, 4681, 1, flag, seq_len, -1, -1, 0,
        ))
        records.extend(qname)
        records.extend(cigar)
        records.extend(seq_bytes)
        records.extend(qual_bytes)

    # Split records across 2 BGZF blocks so mid-stream truncation hits block boundaries too.
    mid = len(records) // 2
    return (
        make_bgzf_block(header_plain)
        + make_bgzf_block(bytes(records[:mid]))
        + make_bgzf_block(bytes(records[mid:]))
        + BGZF_EOF_BLOCK
    )


def fuzz_seq_filter_fanout(cli: Path, work: Path, rng: random.Random, cases: int) -> dict[str, int]:
    recipe = REPO_ROOT / "recipes" / "fastq-qc-bundle.json"
    fused, unfused = compile_pair(cli, recipe, work, "seq_fanout")
    stats = {"ok": 0, "err": 0}

    def gen_valid_fastq() -> bytes:
        n_reads = rng.randint(1, 40)
        lines: list[str] = []
        bases = "ACGTNacgt"
        for i in range(n_reads):
            ln = rng.randint(4, 60)
            seq = "".join(rng.choice(bases) for _ in range(ln))
            qual = "".join(chr(rng.randint(33, 73)) for _ in range(ln))
            lines.extend([f"@read_{i}", seq, "+", qual])
        return ("\n".join(lines) + "\n").encode("ascii")

    mutations = [
        "valid",
        "empty",
        "truncate_random",
        "bad_header_prefix",
        "bad_plus_line",
        "seq_qual_len_mismatch",
        "invalid_phred_byte",
        "nul_byte",
    ]
    for idx in range(cases):
        mut = mutations[idx % len(mutations)]
        raw = gen_valid_fastq()
        if mut == "empty":
            raw = b""
        elif mut == "truncate_random":
            cut = rng.randint(1, max(1, len(raw) - 1))
            raw = raw[:cut]
        elif mut == "bad_header_prefix":
            raw = b">" + raw[1:]
        elif mut == "bad_plus_line":
            parts = raw.splitlines(keepends=True)
            if len(parts) >= 3:
                parts[2] = b"-badplus\n"
            raw = b"".join(parts)
        elif mut == "seq_qual_len_mismatch":
            parts = raw.splitlines(keepends=True)
            if len(parts) >= 4:
                parts[3] = parts[3].rstrip(b"\n") + b"II\n"
            raw = b"".join(parts)
        elif mut == "invalid_phred_byte":
            parts = raw.splitlines(keepends=True)
            if len(parts) >= 4:
                parts[3] = b"\x10" + parts[3][1:]
            raw = b"".join(parts)
        elif mut == "nul_byte":
            pos = rng.randint(0, len(raw) - 1)
            raw = raw[:pos] + b"\x00" + raw[pos + 1:]

        fq = work / f"fq_{idx}.fastq"
        fq.write_bytes(raw)
        rc, _ = assert_fused_unfused_match(
            suite="SeqFilterFanout",
            case_label=f"case_{idx}_{mut}",
            unfused_bin=unfused,
            fused_bin=fused,
            args=["--input", str(fq)],
        )
        stats["ok" if rc == 0 else "err"] += 1
    return stats


def fuzz_vcf_pipeline(cli: Path, work: Path, rng: random.Random, cases: int) -> dict[str, int]:
    recipe = REPO_ROOT / "recipes" / "clinical-panel-vcf-qc.json"
    fused, unfused = compile_pair(cli, recipe, work, "vcf_pipe")
    stats = {"ok": 0, "err": 0}

    def gen_valid_pair() -> tuple[bytes, bytes]:
        hdr = [
            "##fileformat=VCFv4.2",
            "##contig=<ID=chr1,length=50000>",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO",
        ]
        recs: list[str] = []
        pos = 100
        for _ in range(rng.randint(2, 35)):
            pos += rng.randint(1, 50)
            ref = rng.choice(["A", "C", "G", "T"])
            alt = rng.choice([b for b in "ACGT" if b != ref])
            qual = rng.choice(["10", "30", "45.5", "99", "."])
            flt = rng.choice(["PASS", "PASS", "LowQual"])
            recs.append(f"chr1\t{pos}\t.\t{ref}\t{alt}\t{qual}\t{flt}\t.")
        vcf = ("\n".join(hdr + recs) + "\n").encode("ascii")
        bed = b"chr1\t50\t2000\tpanel1\nchr1\t2500\t5000\tpanel2\n"
        return vcf, bed

    mutations = [
        "valid",
        "missing_chrom_header",
        "bad_pos_zero",
        "bad_qual_alpha",
        "too_few_columns",
        "chrom_naming_mismatch",
        "bad_bed_coords",
        "truncate_vcf",
    ]
    for idx in range(cases):
        mut = mutations[idx % len(mutations)]
        vcf, bed = gen_valid_pair()
        if mut == "missing_chrom_header":
            vcf = b"chr1\t100\t.\tA\tG\t50\tPASS\t.\n"
        elif mut == "bad_pos_zero":
            lines = vcf.splitlines()
            lines[-1] = b"chr1\t0\t.\tA\tG\t50\tPASS\t."
            vcf = b"\n".join(lines) + b"\n"
        elif mut == "bad_qual_alpha":
            lines = vcf.splitlines()
            lines[-1] = b"chr1\t150\t.\tA\tG\tNaN\tPASS\t."
            vcf = b"\n".join(lines) + b"\n"
        elif mut == "too_few_columns":
            lines = vcf.splitlines()
            lines[-1] = b"chr1\t150\t.\tA\tG"
            vcf = b"\n".join(lines) + b"\n"
        elif mut == "chrom_naming_mismatch":
            vcf = vcf.replace(b"chr1", b"1")
        elif mut == "bad_bed_coords":
            bed = b"chr1\t500\t100\tinvalid\n"
        elif mut == "truncate_vcf":
            cut = rng.randint(1, max(1, len(vcf) - 1))
            vcf = vcf[:cut]

        vcf_p = work / f"v_{idx}.vcf"
        bed_p = work / f"p_{idx}.bed"
        vcf_p.write_bytes(vcf)
        bed_p.write_bytes(bed)
        rc, _ = assert_fused_unfused_match(
            suite="VcfPipeline",
            case_label=f"case_{idx}_{mut}",
            unfused_bin=unfused,
            fused_bin=fused,
            args=["--input-port", f"variants={vcf_p}", "--input-port", f"panel={bed_p}"],
        )
        stats["ok" if rc == 0 else "err"] += 1
    return stats


def fuzz_bam_fanout(cli: Path, work: Path, rng: random.Random, cases: int) -> dict[str, int]:
    recipe = REPO_ROOT / "recipes" / "somatic-panel-tumor-normal-qc.json"
    fused, unfused = compile_pair(cli, recipe, work, "bam_fanout")
    stats = {"ok": 0, "err": 0}

    valid_bed = b"chr1\t100\t800\texon1\n"
    valid_sites = (
        b"##fileformat=VCFv4.2\n"
        b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        b"chr1\t150\t.\tA\tG\t.\tPASS\t.\n"
        b"chr1\t250\t.\tC\tT\t.\tPASS\t.\n"
    )

    mutations = [
        "valid",
        "truncate_bgzf_random",
        "flip_bgzf_payload_byte",
        "plain_sam_bytes",
        "empty_bam",
        "chrom_mismatch_bed",
        "non_snp_site_vcf",
        "strip_bgzf_eof",
    ]
    for idx in range(cases):
        mut = mutations[idx % len(mutations)]
        tumor_bam = make_valid_bam(rng, n_reads=rng.randint(10, 35))
        normal_bam = make_valid_bam(rng, n_reads=rng.randint(10, 25))
        bed = valid_bed
        sites = valid_sites

        if mut == "truncate_bgzf_random":
            cut = rng.randint(1, max(1, len(tumor_bam) - 30))
            tumor_bam = tumor_bam[:cut]
        elif mut == "flip_bgzf_payload_byte":
            arr = bytearray(tumor_bam)
            pos = rng.randint(20, max(20, len(arr) - 30))
            arr[pos] ^= 0xFF
            tumor_bam = bytes(arr)
        elif mut == "plain_sam_bytes":
            tumor_bam = b"@HD\tVN:1.6\n@SQ\tSN:chr1\tLN:50000\n"
        elif mut == "empty_bam":
            tumor_bam = b""
        elif mut == "chrom_mismatch_bed":
            bed = b"1\t100\t800\texon1\n"
        elif mut == "non_snp_site_vcf":
            sites = (
                b"##fileformat=VCFv4.2\n"
                b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
                b"chr1\t150\t.\tAT\tA\t.\tPASS\t.\n"
            )
        elif mut == "strip_bgzf_eof":
            tumor_bam = tumor_bam[: -len(BGZF_EOF_BLOCK)]

        t_p = work / f"t_{idx}.bam"
        n_p = work / f"n_{idx}.bam"
        b_p = work / f"b_{idx}.bed"
        s_p = work / f"s_{idx}.vcf"
        t_p.write_bytes(tumor_bam)
        n_p.write_bytes(normal_bam)
        b_p.write_bytes(bed)
        s_p.write_bytes(sites)
        rc, _ = assert_fused_unfused_match(
            suite="BamFanout",
            case_label=f"case_{idx}_{mut}",
            unfused_bin=unfused,
            fused_bin=fused,
            args=[
                "--input-port", f"tumor_alignments={t_p}",
                "--input-port", f"normal_alignments={n_p}",
                "--input-port", f"panel_targets={b_p}",
                "--input-port", f"fingerprint_sites={s_p}",
            ],
        )
        stats["ok" if rc == 0 else "err"] += 1
    return stats


def verify_vcf_post_filter_multistage_parity(cli: Path, work: Path) -> None:
    """Verify >256 KiB filter->normalize->stats matches unfused 1T == fused 1T == fused 4T on post-filter (line, record)."""
    recipe_path = work / "vcf_post_filter_parity.json"
    recipe_path.write_text(
        json.dumps(
            {
                "ref": {"id": "test.vcf-filter-norm-stats", "version": "0.1.0"},
                "inputs": [
                    {"name": "variants", "toStep": "filt", "toPort": "variants"},
                    {"name": "reference", "toStep": "norm", "toPort": "reference"},
                ],
                "steps": [
                    {
                        "id": "filt",
                        "tool": {"id": "moonwater.vcf-filter", "version": "1.0.0"},
                        "config": {
                            "biallelicOnly": False,
                            "chrom": "",
                            "minQual": 20,
                            "missingQualPolicy": "drop",
                            "passOnly": True,
                            "variantType": "all",
                        },
                    },
                    {
                        "id": "norm",
                        "tool": {"id": "moonwater.vcf-normalize", "version": "1.0.0"},
                        "config": {
                            "chromMismatchPolicy": "reject",
                            "refMismatchPolicy": "reject",
                        },
                    },
                    {
                        "id": "stats",
                        "tool": {"id": "moonwater.vcf-stats", "version": "1.0.0"},
                        "config": {},
                    },
                ],
                "edges": [
                    {"fromStep": "filt", "fromPort": "filtered", "toStep": "norm", "toPort": "variants"},
                    {"fromStep": "norm", "fromPort": "normalized", "toStep": "stats", "toPort": "variants"},
                ],
                "scientificValidation": "not-provided",
            }
        ),
        encoding="utf-8",
    )
    fused, unfused = compile_pair(cli, recipe_path, work, "vcf_post_filter")
    seq = "ACGT" * 4000
    ref_fa = work / "parity_ref.fa"
    ref_fa.write_text(f">chr1\n{seq}\n", encoding="ascii")

    lines = [
        "##fileformat=VCFv4.2",
        "##contig=<ID=chr1,length=16000>",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO",
    ]
    pad_info = "NOTE=" + ("A" * 52)
    idx = 0
    total_bytes = sum(len(x) + 1 for x in lines)
    while total_bytes < 300 * 1024:
        pos = (idx % 15000) + 1
        ref_base = seq[pos - 1]
        alt_base = "G" if ref_base == "A" else "A"
        qual, flt = ("5", "LowQual") if idx % 3 == 0 else ("50", "PASS")
        rec = f"chr1\t{pos}\t.\t{ref_base}\t{alt_base}\t{qual}\t{flt}\t{pad_info}"
        lines.append(rec)
        total_bytes += len(rec) + 1
        idx += 1
    bad_pos = 100
    wrong_ref = "C" if seq[bad_pos - 1] == "A" else "A"
    lines.append(f"chr1\t{bad_pos}\t.\t{wrong_ref}\tG\t50\tPASS\t{pad_info}")

    vcf_p = work / "parity_big.vcf"
    vcf_p.write_text("\n".join(lines) + "\n", encoding="ascii")
    rc, kind = assert_fused_unfused_match(
        suite="VcfPostFilterParity",
        case_label="filter_norm_stats_300k_ref_mismatch",
        unfused_bin=unfused,
        fused_bin=fused,
        args=["--input-port", f"variants={vcf_p}", "--input-port", f"reference={ref_fa}"],
    )
    if rc == 0 or kind != "ref_mismatch":
        raise AssertionError(f"Expected ref_mismatch failure, got rc={rc}, kind={kind!r}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Seeded malformed-input differential fuzzer for Phase E fusion.")
    parser.add_argument("--seed", type=int, default=20261227, help="Deterministic PRNG seed")
    parser.add_argument("--cases", type=int, default=24, help="Cases per fused kernel family")
    parser.add_argument("--cli-bin", type=str, default=None, help="Path to moonwater CLI binary")
    args = parser.parse_args()

    cli = discover_cli(args.cli_bin)
    rng = random.Random(args.seed)

    with tempfile.TemporaryDirectory(prefix="mw-fuzz-fusion-") as tmpdir:
        work = Path(tmpdir)
        seq_stats = fuzz_seq_filter_fanout(cli, work, rng, args.cases)
        vcf_stats = fuzz_vcf_pipeline(cli, work, rng, args.cases)
        bam_stats = fuzz_bam_fanout(cli, work, rng, args.cases)
        verify_vcf_post_filter_multistage_parity(cli, work)

    print(
        f"PASS Phase E fusion differential fuzzing (seed={args.seed}, cases/family={args.cases}): "
        f"SeqFilterFanout={seq_stats}, VcfPipeline={vcf_stats}, BamFanout={bam_stats}, "
        "VcfPostFilterParity=ok"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
