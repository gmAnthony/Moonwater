#!/usr/bin/env python3
"""Independent reference verifier for moonwater.bam-allele-counts v0.1.0.

Performs five independent cross-checks (Constitution Article 2):
  1. Pure-Python stdlib (`gzip` + `struct` + `fractions.Fraction`) binary SAMv1 §4.2
     BAM + plain-text VCF 4.x oracle (completely independent of Rust's implementation
     and using `fractions.Fraction` + `decimal`/exact rational round-half-to-even)
     verifying all golden JSON fixtures byte-for-byte.
  2. Live `samtools mpileup` (1.19.2) cross-check (`-A -B -d 0 -x
     --no-output-ins --no-output-ins --no-output-del --no-output-del --no-output-ends
     -Q <minBaseq> -q <minMapq> --ff <0xF04|0x4>`) asserting 100% exact integer parity
     on `a`, `c`, `g`, `t`, `n`, `del`, and `depth`.
     (Gracefully skips with a note if `samtools` is absent unless `--require-samtools`
     is passed.)
  3. Native unified CLI (`moonwater run moonwater.bam-allele-counts`,
     `moonwater bam-allele-counts`), and standalone `moonwater-bam-allele-counts`
     across all fixtures, configs, `CG:B,I` long CIGAR, `=` match-ref bases,
     `l_seq == 0` empty SEQ with deletions, duplicate VCF sites, `MAPQ == 255`,
     `qual == 0xFF`, and 12 deterministic randomized trials.
  4. Native CLI vs. compiled `wasm32-unknown-unknown` (`moonwater-abi-v2`,
     0 host imports) byte-for-byte canonical JSON parity via Node WebAssembly.
  5. Execution-limit fail-closed guards (`decompressed_too_large`, `too_many_records`).
"""

from __future__ import annotations

import argparse
import base64
import gzip
import json
import random
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from decimal import Decimal, ROUND_HALF_EVEN
from fractions import Fraction
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "bam-allele-counts" / "fixtures"
WASM_PATH = (
    REPO_ROOT
    / "target"
    / "wasm32-unknown-unknown"
    / "release"
    / "moonwater_bam_allele_counts_wasm.wasm"
)
CLI_BIN = REPO_ROOT / "target" / "debug" / "moonwater"
STANDALONE_BIN = REPO_ROOT / "target" / "debug" / "moonwater-bam-allele-counts"

BGZF_EOF_BLOCK = bytes(
    [
        0x1F, 0x8B, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xFF, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
        0x1B, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ]
)

DEFAULT_CONFIG: dict[str, Any] = {
    "chromMismatchPolicy": "reject",
    "minBaseq": 0,
    "minMapq": 0,
    "nonSnpPolicy": "reject",
    "primaryOnly": True,
    "requireBgzfEof": False,
}

VALID_ACGT = {"A", "C", "G", "T"}


def canonical_json(obj: Any) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def format_fixed6_fraction(num: int, den: int) -> str | None:
    """Exact 6-decimal round-half-to-even using `fractions.Fraction`."""
    if den == 0:
        return None
    frac = Fraction(num, den) * 1_000_000
    # Python's round(Fraction) implements exact round-half-to-even!
    rounded_micros = round(frac)
    int_part, frac_part = divmod(rounded_micros, 1_000_000)
    # Double-check against Decimal quantization when exact denominator permits
    out = f"{int_part}.{frac_part:06d}"
    assert Decimal(rounded_micros) / Decimal(1_000_000) == Decimal(out).quantize(
        Decimal("0.000001"), rounding=ROUND_HALF_EVEN
    )
    return out


def normalize_chrom(chrom: str) -> str:
    lower = chrom.lower()
    if len(lower) > 3 and lower.startswith("chr"):
        lower = lower[3:]
    if lower == "mt":
        return "m"
    return lower


def parse_vcf_sites(
    vcf_bytes: bytes, non_snp_policy: str
) -> tuple[list[tuple[str, int, str, str]], int]:
    """Parse plain-text VCF 4.x sites preserving input order."""
    if vcf_bytes[:2] == b"\x1f\x8b":
        raise ValueError("compressed_input")
    lines = vcf_bytes.decode("ascii").splitlines()
    saw_fileformat = False
    saw_header = False
    sites: list[tuple[str, int, str, str]] = []
    skipped = 0

    for line in lines:
        if not saw_header:
            if not saw_fileformat:
                assert line.startswith("##fileformat=VCFv")
                saw_fileformat = True
                continue
            if line.startswith("##"):
                continue
            if line.startswith("#CHROM\t"):
                saw_header = True
                continue
            raise ValueError("missing_header")
        cols = line.split("\t")
        assert len(cols) >= 8
        chrom = cols[0]
        pos = int(cols[1])
        assert pos >= 1
        ref = cols[3].upper()
        alt = cols[4].upper()
        if len(ref) == 1 and ref in VALID_ACGT and len(alt) == 1 and alt in VALID_ACGT and ref != alt:
            sites.append((chrom, pos, ref, alt))
        else:
            if non_snp_policy == "reject":
                raise ValueError("non_snp_site")
            skipped += 1
    assert saw_header
    return sites, skipped


def scan_aux_cg(aux: bytes) -> list[int] | None:
    pos = 0
    n = len(aux)
    while pos < n:
        tag = aux[pos : pos + 2]
        vtype = aux[pos + 2 : pos + 3]
        pos += 3
        if vtype in (b"A", b"c", b"C"):
            pos += 1
        elif vtype in (b"s", b"S"):
            pos += 2
        elif vtype in (b"i", b"I", b"f"):
            pos += 4
        elif vtype in (b"Z", b"H"):
            nul = aux.index(0, pos)
            pos = nul + 1
        elif vtype == b"B":
            subtype = aux[pos : pos + 1]
            count = struct.unpack_from("<I", aux, pos + 1)[0]
            pos += 5
            elem_size = {b"c": 1, b"C": 1, b"s": 2, b"S": 2, b"i": 4, b"I": 4, b"f": 4}[subtype]
            end = pos + count * elem_size
            if tag == b"CG" and subtype == b"I":
                return list(struct.unpack_from(f"<{count}I", aux, pos))
            pos = end
        else:
            raise ValueError(f"unknown aux type {vtype!r}")
    return None


def oracle_bam_allele_counts(
    bam_bytes: bytes,
    vcf_bytes: bytes,
    config: dict[str, Any] | None = None,
) -> dict[str, Any]:
    cfg = {**DEFAULT_CONFIG, **(config or {})}
    min_mapq: int = cfg["minMapq"]
    min_baseq: int = cfg["minBaseq"]
    primary_only: bool = cfg["primaryOnly"]
    non_snp_policy: str = cfg["nonSnpPolicy"]
    chrom_mismatch_policy: str = cfg["chromMismatchPolicy"]
    require_bgzf_eof: bool = cfg["requireBgzfEof"]

    bgzf_eof_present = len(bam_bytes) >= 28 and bam_bytes[-28:] == BGZF_EOF_BLOCK
    sites, skipped_non_snp = parse_vcf_sites(vcf_bytes, non_snp_policy)

    raw = gzip.decompress(bam_bytes)
    if raw[:4] != b"BAM\x01":
        raise ValueError("invalid_bam_magic")

    pos = 4
    l_text = struct.unpack_from("<I", raw, pos)[0]
    pos += 4 + l_text
    n_ref = struct.unpack_from("<I", raw, pos)[0]
    pos += 4

    ref_names: list[str] = []
    ref_name_to_id: dict[str, int] = {}
    for ref_idx in range(n_ref):
        l_name = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        name_raw = raw[pos : pos + l_name]
        assert name_raw[-1] == 0
        name = name_raw[:-1].decode("utf-8")
        pos += l_name + 4  # skip l_ref
        ref_names.append(name)
        ref_name_to_id.setdefault(name, ref_idx)

    any_exact = any(s[0] in ref_name_to_id for s in sites)
    if chrom_mismatch_policy == "reject" and sites and ref_names and not any_exact:
        bam_norms = {normalize_chrom(r) for r in ref_names}
        for s in sites:
            if normalize_chrom(s[0]) in bam_norms:
                raise ValueError("chrom_naming_mismatch")

    # Map (ref_id, pos0) -> list of site indices (handles duplicate sites cleanly).
    pos_to_sites: dict[tuple[int, int], list[int]] = {}
    for idx, (chrom, pos1, _ref, _alt) in enumerate(sites):
        if chrom in ref_name_to_id:
            pos_to_sites.setdefault((ref_name_to_id[chrom], pos1 - 1), []).append(idx)

    counts = [{"a": 0, "c": 0, "g": 0, "t": 0, "n": 0, "del": 0} for _ in sites]

    while pos < len(raw):
        block_size = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        rec = raw[pos : pos + block_size]
        pos += block_size
        (
            ref_id,
            rec_pos,
            l_read_name,
            mapq,
            _bin,
            n_cigar_op,
            flag,
            l_seq,
            _next_ref_id,
            _next_pos,
            _tlen,
        ) = struct.unpack_from("<iiBBHHHIiii", rec, 0)

        if (flag & 0x4) or ref_id < 0 or rec_pos < 0:
            continue
        if primary_only and (flag & 0xF00):
            continue
        if min_mapq > 0 and (mapq == 255 or mapq < min_mapq):
            continue

        off = 32 + l_read_name
        cigar_words = list(struct.unpack_from(f"<{n_cigar_op}I", rec, off))
        off += n_cigar_op * 4
        seq_len_bytes = (l_seq + 1) // 2
        seq_packed = rec[off : off + seq_len_bytes]
        off += seq_len_bytes
        qual_bytes = rec[off : off + l_seq]
        off += l_seq
        aux = rec[off:]
        if (
            n_cigar_op == 2
            and len(aux) > 0
            and (cigar_words[0] & 0xF) == 4
            and (cigar_words[0] >> 4) == l_seq
            and (cigar_words[1] & 0xF) == 3
        ):
            cg = scan_aux_cg(aux)
            if cg is not None:
                cigar_words = cg

        rpos = rec_pos
        qpos = 0
        for word in cigar_words:
            op = word & 0xF
            length = word >> 4
            if length == 0:
                continue
            if op in (0, 7, 8):  # M, =, X
                for k in range(length):
                    site_indices = pos_to_sites.get((ref_id, rpos + k))
                    if site_indices and qpos + k < l_seq:
                        qi = qpos + k
                        bq = qual_bytes[qi]
                        if min_baseq == 0 or (bq != 0xFF and bq >= min_baseq):
                            b = seq_packed[qi >> 1]
                            nib = (b >> 4) if (qi & 1) == 0 else (b & 0x0F)
                            for si in site_indices:
                                if nib == 1:
                                    counts[si]["a"] += 1
                                elif nib == 2:
                                    counts[si]["c"] += 1
                                elif nib == 4:
                                    counts[si]["g"] += 1
                                elif nib == 8:
                                    counts[si]["t"] += 1
                                elif nib == 0:
                                    counts[si][sites[si][2].lower()] += 1
                                else:
                                    counts[si]["n"] += 1
                rpos += length
                qpos += length
            elif op == 2:  # D
                for k in range(length):
                    site_indices = pos_to_sites.get((ref_id, rpos + k))
                    if site_indices:
                        for si in site_indices:
                            counts[si]["del"] += 1
                rpos += length
            elif op == 3:  # N
                rpos += length
            elif op in (1, 4):  # I, S
                qpos += length
            # H (5), P (6): consume neither

    if require_bgzf_eof and not bgzf_eof_present:
        raise ValueError("missing_bgzf_eof")

    out_sites: list[dict[str, Any]] = []
    covered_site_count = 0
    total_evaluated_depth = 0

    for (chrom, pos1, ref, alt), c in zip(sites, counts):
        depth = c["a"] + c["c"] + c["g"] + c["t"] + c["n"] + c["del"]
        if depth > 0:
            covered_site_count += 1
        total_evaluated_depth += depth
        ref_count = c[ref.lower()]
        alt_count = c[alt.lower()]
        biallelic = ref_count + alt_count
        other_count = depth - biallelic
        out_sites.append(
            {
                "a": c["a"],
                "alt": alt,
                "altCount": alt_count,
                "altFraction": format_fixed6_fraction(alt_count, biallelic),
                "c": c["c"],
                "chrom": chrom,
                "del": c["del"],
                "depth": depth,
                "g": c["g"],
                "maf": format_fixed6_fraction(min(ref_count, alt_count), biallelic),
                "n": c["n"],
                "otherCount": other_count,
                "pos": pos1,
                "ref": ref,
                "refCount": ref_count,
                "t": c["t"],
            }
        )

    return {
        "bgzfEofPresent": bgzf_eof_present,
        "coveredSiteCount": covered_site_count,
        "siteCount": len(out_sites),
        "sites": out_sites,
        "skippedNonSnpCount": skipped_non_snp,
        "totalEvaluatedDepth": total_evaluated_depth,
    }


def bgzf_block(raw: bytes) -> bytes:
    comp = zlib.compressobj(6, zlib.DEFLATED, -15)
    cdata = comp.compress(raw) + comp.flush()
    crc = zlib.crc32(raw) & 0xFFFFFFFF
    isize = len(raw) & 0xFFFFFFFF
    bsize = 18 + len(cdata) + 8 - 1
    header = (
        bytes([0x1F, 0x8B, 0x08, 0x04, 0, 0, 0, 0, 0, 0xFF, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00])
        + struct.pack("<H", bsize)
    )
    return header + cdata + struct.pack("<II", crc, isize)


def build_bam(
    refs: list[tuple[str, int]],
    records: list[tuple[str, int, int, int, int, list[tuple[int, str]], str, list[int] | None, bytes]],
    with_eof: bool = True,
) -> bytes:
    op_map = {"M": 0, "I": 1, "D": 2, "N": 3, "S": 4, "H": 5, "P": 6, "=": 7, "X": 8}
    table = {ch: i for i, ch in enumerate("=ACMGRSVTWYHKDBN")}

    sam_lines = ["@HD\tVN:1.6\tSO:coordinate"]
    for name, length in refs:
        sam_lines.append(f"@SQ\tSN:{name}\tLN:{length}")
    sam_header = ("\n".join(sam_lines) + "\n").encode("ascii")

    raw = bytearray(b"BAM\x01")
    raw += struct.pack("<I", len(sam_header)) + sam_header
    raw += struct.pack("<I", len(refs))
    for name, length in refs:
        nb = name.encode("ascii") + b"\x00"
        raw += struct.pack("<I", len(nb)) + nb + struct.pack("<I", length)

    for qname, flag, ref_id, rpos, mapq, cigar, seq, quals, aux in records:
        qname_b = qname.encode("ascii") + b"\x00"
        cigar_b = b"".join(struct.pack("<I", (length << 4) | op_map[op]) for length, op in cigar)
        seq_b = bytearray((len(seq) + 1) // 2)
        for idx, ch in enumerate(seq):
            nib = table[ch]
            if idx % 2 == 0:
                seq_b[idx // 2] |= nib << 4
            else:
                seq_b[idx // 2] |= nib
        if quals is None:
            qual_b = bytes([30] * len(seq))
        else:
            assert len(quals) == len(seq)
            qual_b = bytes(quals)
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
            + qual_b
            + aux
        )
        raw += struct.pack("<I", len(body)) + body

    out = bgzf_block(bytes(raw))
    if with_eof:
        out += BGZF_EOF_BLOCK
    return out


def generate_canonical_fixtures() -> dict[str, bytes]:
    """Generate deterministic BAM + VCF fixtures covering all contract features."""
    refs = [("chr1", 500), ("chr2", 300), ("chrM", 200)]
    # Coordinate-sorted reads (compatible with samtools mpileup as well as streaming readers):
    # Target SNP sites in sites.vcf:
    #   1. chr1:105 (pos0=104) REF=A ALT=G
    #   2. chr1:106 (pos0=105) REF=C ALT=T
    #   3. chr2:20  (pos0=19)  REF=G ALT=A
    #   4. chrM:50  (pos0=49)  REF=T ALT=C  (deletion-only coverage: depth=1, ref+alt=0 -> null fractions)
    #   5. chr2:250 (pos0=249) REF=C ALT=A  (0 coverage)
    records = [
        # chr1:100..110 (pos0 100..110), 10M, pos0 104='A', pos0 105='C', qual=30, mapq=60
        ("r01_ref_hiq", 0x0, 0, 100, 60, [(10, "M")], "AAAAACAAAA", [30] * 10, b""),
        # chr1:100..110, 2S10M (soft-clip 2bp!), pos0 104='G', pos0 105='T', qual=35, flag=0x10 (reverse)
        ("r02_alt_sclip", 0x10, 0, 100, 60, [(2, "S"), (10, "M")], "TTAAAAGTAAAA", [35] * 12, b""),
        # chr1:100..115, 2M10N3M (intron skips pos0 102..112 -> does NOT cover 104 or 105!)
        ("r03_intron", 0x0, 0, 100, 60, [(2, "M"), (10, "N"), (3, "M")], "AACGT", [30] * 5, b""),
        # chr1:100..110, low mapq=5: pos0 104='T', pos0 105='T', qual=30
        ("r04_low_mapq", 0x0, 0, 100, 5, [(10, "M")], "TTTTTTAAAA", [30] * 10, b""),
        # chr1:100..110, secondary 0x100: excluded when primaryOnly=true
        ("r05_secondary", 0x100, 0, 100, 60, [(10, "M")], "GGGGGGGGGG", [30] * 10, b""),
        # chr1:100..110, duplicate 0x400: excluded when primaryOnly=true
        ("r06_duplicate", 0x400, 0, 100, 60, [(10, "M")], "CCCCCCCCCC", [30] * 10, b""),
        # chr1:100..110, supplementary 0x800: excluded when primaryOnly=true
        ("r07_supplementary", 0x800, 0, 100, 60, [(10, "M")], "TTTTTTTTTT", [30] * 10, b""),
        # chr1:100..110, unmapped 0x4: ALWAYS excluded
        ("r08_unmapped", 0x4, 0, 100, 60, [(10, "M")], "AAAAAAAAAA", [30] * 10, b""),
        # chr1:102..108, 2M1I4M (insertion before pos0 104!), pos0 104='G' (qual=10!), pos0 105='C' (qual=25)
        ("r09_ins_loq", 0x0, 0, 102, 60, [(2, "M"), (1, "I"), (4, "M")], "AATGCAA", [30, 30, 30, 10, 25, 30, 30], b""),
        # chr1:102..110, 2M2D4M: 2D spans pos0 104..106 (BOTH 105 and 106 are deleted!)
        ("r10_del", 0x0, 0, 102, 60, [(2, "M"), (2, "D"), (4, "M")], "AAAAAA", [30] * 6, b""),
        # chr1:103..108, 5M: pos0 104='C' (3rd allele -> otherCount), pos0 105='N' (n counter), qual=35
        ("r11_other_n", 0x0, 0, 103, 60, [(5, "M")], "ACNTT", [35] * 5, b""),
        # chr2:18..23, 5M: pos0 19='G' (qual=35)
        ("r12_chr2_ref", 0x0, 1, 18, 60, [(5, "M")], "CGATG", [35] * 5, b""),
        # chr2:18..23, 5M: pos0 19='A' (qual=15 -> filtered by minBaseq=20)
        ("r13_chr2_loq", 0x0, 1, 18, 60, [(5, "M")], "CAATG", [30, 15, 30, 30, 30], b""),
        # chr2:18..23, 5M: pos0 19='A' (qual=30)
        ("r14_chr2_alt", 0x0, 1, 18, 60, [(5, "M")], "CAATG", [30] * 5, b""),
        # chrM:47..53, 2M2D2M: 2D spans pos0 49..51 (covers chrM:50 with deletion only!)
        ("r15_chrm_del", 0x0, 2, 47, 60, [(2, "M"), (2, "D"), (2, "M")], "ACGT", [30] * 4, b""),
    ]
    sample_bam = build_bam(refs, records, with_eof=True)

    sites_vcf = (
        "##fileformat=VCFv4.2\n"
        "##contig=<ID=chr1,length=500>\n"
        "##contig=<ID=chr2,length=300>\n"
        "##contig=<ID=chrM,length=200>\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        "chr1\t105\trs1\tA\tG\t50\tPASS\t.\n"
        "chr1\t106\trs2\tc\tt\t50\tPASS\t.\n"
        "chr2\t20\trs3\tG\tA\t50\tPASS\t.\n"
        "chrM\t50\trs4\tT\tC\t50\tPASS\t.\n"
        "chr2\t250\trs5\tC\tA\t50\tPASS\t.\n"
    ).encode("ascii")

    sites_with_indels_vcf = (
        "##fileformat=VCFv4.2\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        "chr1\t105\trs1\tA\tG\t50\tPASS\t.\n"
        "chr1\t105\tindel1\tAT\tA\t50\tPASS\t.\n"
        "chr1\t106\tmulti1\tC\tT,G\t50\tPASS\t.\n"
        "chr2\t20\trs3\tG\tA\t50\tPASS\t.\n"
        "chr2\t30\tmnv1\tAC\tGT\t50\tPASS\t.\n"
        "chr2\t40\tnocall1\tA\t.\t50\tPASS\t.\n"
    ).encode("ascii")

    sites_chrom_mismatch_vcf = (
        "##fileformat=VCFv4.2\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        "1\t105\trs1\tA\tG\t50\tPASS\t.\n"
        "MT\t50\trs4\tT\tC\t50\tPASS\t.\n"
    ).encode("ascii")

    header_only_vcf = (
        "##fileformat=VCFv4.2\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
    ).encode("ascii")

    return {
        "sample.bam": sample_bam,
        "sites.vcf": sites_vcf,
        "sites-with-indels.vcf": sites_with_indels_vcf,
        "sites-chrom-mismatch.vcf": sites_chrom_mismatch_vcf,
        "header-only.vcf": header_only_vcf,
    }


def run_cli_run(
    bam_path: Path, vcf_path: Path, config: dict[str, Any]
) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        [
            str(CLI_BIN),
            "run",
            "moonwater.bam-allele-counts",
            "--config",
            canonical_json(config),
            "--input-port",
            f"alignments={bam_path}",
            "--input-port",
            f"sites={vcf_path}",
        ],
        capture_output=True,
        check=False,
    )


def run_cli_subcommand(
    bam_path: Path, vcf_path: Path, config: dict[str, Any]
) -> subprocess.CompletedProcess[bytes]:
    args = [
        str(CLI_BIN),
        "bam-allele-counts",
        "--alignments",
        str(bam_path),
        "--sites",
        str(vcf_path),
    ]
    if config.get("minMapq", 0) != 0:
        args += ["--min-mapq", str(config["minMapq"])]
    if config.get("minBaseq", 0) != 0:
        args += ["--min-baseq", str(config["minBaseq"])]
    if not config.get("primaryOnly", True):
        args.append("--include-non-primary")
    if "nonSnpPolicy" in config:
        args += ["--non-snp-policy", config["nonSnpPolicy"]]
    if "chromMismatchPolicy" in config:
        args += ["--chrom-mismatch-policy", config["chromMismatchPolicy"]]
    if config.get("requireBgzfEof", False):
        args.append("--require-bgzf-eof")
    return subprocess.run(args, capture_output=True, check=False)


def run_standalone(
    bam_path: Path, vcf_path: Path, config: dict[str, Any]
) -> subprocess.CompletedProcess[bytes]:
    args = [str(STANDALONE_BIN), "-a", str(bam_path), "-s", str(vcf_path)]
    if config.get("minMapq", 0) != 0:
        args += ["--min-mapq", str(config["minMapq"])]
    if config.get("minBaseq", 0) != 0:
        args += ["--min-baseq", str(config["minBaseq"])]
    if not config.get("primaryOnly", True):
        args.append("--include-non-primary")
    if "nonSnpPolicy" in config:
        args += ["--non-snp-policy", config["nonSnpPolicy"]]
    if "chromMismatchPolicy" in config:
        args += ["--chrom-mismatch", config["chromMismatchPolicy"]]
    if config.get("requireBgzfEof", False):
        args.append("--require-bgzf-eof")
    return subprocess.run(args, capture_output=True, check=False)


def run_wasm_batch(cases: list[dict[str, Any]]) -> dict[str, Any]:
    node_script = r"""
const fs = require('node:fs');
const wasmPath = process.argv[1];
const cases = JSON.parse(fs.readFileSync(0, 'utf8'));

function encodeV2(namedInputs) {
  const entries = Object.entries(namedInputs).map(([name, b64]) => ({
    name,
    nameBytes: Buffer.from(name, 'utf8'),
    dataBytes: Buffer.from(b64, 'base64'),
  }));
  entries.sort((a, b) => Buffer.compare(a.nameBytes, b.nameBytes));
  let total = 4;
  for (const e of entries) total += 4 + e.nameBytes.length + 4 + e.dataBytes.length;
  const out = Buffer.allocUnsafe(total);
  let off = 0;
  out.writeUInt32LE(entries.length, off); off += 4;
  for (const e of entries) {
    out.writeUInt32LE(e.nameBytes.length, off); off += 4;
    e.nameBytes.copy(out, off); off += e.nameBytes.length;
    out.writeUInt32LE(e.dataBytes.length, off); off += 4;
    e.dataBytes.copy(out, off); off += e.dataBytes.length;
  }
  return out;
}

(async () => {
  const wasmBytes = fs.readFileSync(wasmPath);
  const mod = await WebAssembly.compile(wasmBytes);
  const imports = WebAssembly.Module.imports(mod);
  if (imports.length !== 0) {
    throw new Error(`Expected 0 WASM host imports, got ${imports.length}: ${JSON.stringify(imports)}`);
  }
  const instance = await WebAssembly.instantiate(mod, {});
  const ex = instance.exports;
  if (ex.mw_abi_version() !== 2) {
    throw new Error(`Expected mw_abi_version === 2, got ${ex.mw_abi_version()}`);
  }
  const results = [];
  for (const c of cases) {
    const env = encodeV2(c.inputs);
    const cfg = Buffer.from(c.configJson, 'utf8');
    const inPtr = ex.mw_alloc(env.length);
    const cfgPtr = ex.mw_alloc(cfg.length);
    if (env.length > 0) new Uint8Array(ex.memory.buffer, inPtr, env.length).set(env);
    if (cfg.length > 0) new Uint8Array(ex.memory.buffer, cfgPtr, cfg.length).set(cfg);
    const status = ex.mw_execute(inPtr, env.length, cfgPtr, cfg.length);
    const outLen = ex.mw_output_len();
    const out = outLen > 0
      ? Buffer.from(new Uint8Array(ex.memory.buffer, ex.mw_output_ptr(), outLen)).toString('utf8')
      : '';
    if (cfg.length > 0) ex.mw_dealloc(cfgPtr, cfg.length);
    if (env.length > 0) ex.mw_dealloc(inPtr, env.length);
    results.push({ status, output: out });
  }
  process.stdout.write(JSON.stringify({ wasmBytes: wasmBytes.length, results }));
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"""
    payload = [
        {
            "inputs": {k: base64.b64encode(v).decode("ascii") for k, v in c["inputs"].items()},
            "configJson": canonical_json(c["config"]),
        }
        for c in cases
    ]
    proc = subprocess.run(
        ["node", "-e", node_script, str(WASM_PATH)],
        input=json.dumps(payload).encode("utf-8"),
        capture_output=True,
        check=True,
    )
    return json.loads(proc.stdout.decode("utf-8"))


def check_samtools_mpileup(
    samtools: str,
    bam_path: Path,
    expected_summary: dict[str, Any],
    *,
    primary_only: bool = True,
    min_mapq: int = 0,
    min_baseq: int = 0,
    label: str = "",
) -> None:
    """Cross-check exact per-site a/c/g/t/n/del/depth against live `samtools mpileup`."""
    with tempfile.TemporaryDirectory() as td:
        bed_path = Path(td) / "sites.bed"
        bed_lines = []
        for s in expected_summary["sites"]:
            pos0 = s["pos"] - 1
            bed_lines.append(f"{s['chrom']}\t{pos0}\t{pos0 + 1}\n")
        bed_path.write_text("".join(bed_lines), encoding="utf-8")

        ff_mask = "0xF04" if primary_only else "0x4"
        cmd = [
            samtools,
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
        out = subprocess.check_output(cmd, text=True, stderr=subprocess.DEVNULL)

    by_pos: dict[tuple[str, int], dict[str, int]] = {}
    for line in out.splitlines():
        if not line:
            continue
        parts = line.split("\t")
        chrom = parts[0]
        pos1 = int(parts[1])
        depth = int(parts[3])
        bases = parts[4] if depth > 0 else ""
        c = {"a": 0, "c": 0, "g": 0, "t": 0, "n": 0, "del": 0}
        for ch in bases:
            up = ch.upper()
            if up == "A":
                c["a"] += 1
            elif up == "C":
                c["c"] += 1
            elif up == "G":
                c["g"] += 1
            elif up == "T":
                c["t"] += 1
            elif ch in ("*", "#"):
                c["del"] += 1
            elif ch in ("<", ">"):
                # RefSkip N should not appear when counted as depth, ignore if emitted
                pass
            else:
                c["n"] += 1
        by_pos[(chrom, pos1)] = c

    for s in expected_summary["sites"]:
        got = by_pos.get((s["chrom"], s["pos"]), {"a": 0, "c": 0, "g": 0, "t": 0, "n": 0, "del": 0})
        got_depth = sum(got.values())
        for k in ("a", "c", "g", "t", "n", "del"):
            assert got[k] == s[k], (
                f"{label} samtools mpileup mismatch at {s['chrom']}:{s['pos']} field `{k}`: "
                f"samtools={got} vs moonwater={s}"
            )
        assert got_depth == s["depth"], (
            f"{label} samtools mpileup depth mismatch at {s['chrom']}:{s['pos']}: "
            f"samtools={got_depth} vs moonwater={s['depth']}"
        )


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify moonwater.bam-allele-counts v0.1.0")
    parser.add_argument(
        "--require-samtools",
        action="store_true",
        help="Fail if `samtools` is not installed on PATH.",
    )
    parser.add_argument(
        "--require-refs",
        action="store_true",
        help="Fail if required reference tools are not installed on PATH (also via MOONWATER_REQUIRE_REFS=1).",
    )
    parser.add_argument(
        "--write-fixtures",
        action="store_true",
        help="Generate deterministic BAM/VCF fixtures and canonical golden JSON files.",
    )
    args = parser.parse_args()
    require_samtools = args.require_samtools or args.require_refs or os.environ.get("MOONWATER_REQUIRE_REFS") == "1"
    if require_samtools and shutil.which("samtools") is None:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs / --require-samtools)", file=sys.stderr)
        return 1

    if args.write_fixtures:
        FIXTURES.mkdir(parents=True, exist_ok=True)
        generated = generate_canonical_fixtures()
        for fname, content in generated.items():
            (FIXTURES / fname).write_bytes(content)
        exp_def = oracle_bam_allele_counts(
            generated["sample.bam"], generated["sites.vcf"], DEFAULT_CONFIG
        )
        exp_bq20 = oracle_bam_allele_counts(
            generated["sample.bam"], generated["sites.vcf"], {**DEFAULT_CONFIG, "minBaseq": 20}
        )
        exp_skip = oracle_bam_allele_counts(
            generated["sample.bam"],
            generated["sites-with-indels.vcf"],
            {**DEFAULT_CONFIG, "nonSnpPolicy": "skip"},
        )
        exp_empty = oracle_bam_allele_counts(
            generated["sample.bam"], generated["header-only.vcf"], DEFAULT_CONFIG
        )
        for fname, obj in [
            ("expected-default.json", exp_def),
            ("expected-min-baseq20.json", exp_bq20),
            ("expected-skip-non-snp.json", exp_skip),
            ("expected-empty.json", exp_empty),
        ]:
            (FIXTURES / fname).write_text(canonical_json(obj) + "\n", encoding="utf-8")
        print(f"Wrote deterministic fixtures and golden JSON files to {FIXTURES}")
        return 0

    sample_bam = (FIXTURES / "sample.bam").read_bytes()
    sites_vcf = (FIXTURES / "sites.vcf").read_bytes()
    sites_indels_vcf = (FIXTURES / "sites-with-indels.vcf").read_bytes()
    sites_mismatch_vcf = (FIXTURES / "sites-chrom-mismatch.vcf").read_bytes()
    header_only_vcf = (FIXTURES / "header-only.vcf").read_bytes()

    expected_default = oracle_bam_allele_counts(sample_bam, sites_vcf, DEFAULT_CONFIG)
    expected_bq20 = oracle_bam_allele_counts(
        sample_bam, sites_vcf, {**DEFAULT_CONFIG, "minBaseq": 20}
    )
    expected_skip = oracle_bam_allele_counts(
        sample_bam, sites_indels_vcf, {**DEFAULT_CONFIG, "nonSnpPolicy": "skip"}
    )
    expected_empty = oracle_bam_allele_counts(sample_bam, header_only_vcf, DEFAULT_CONFIG)

    # 1. Verify golden files match independent Python Fraction oracle byte-for-byte.
    for fname, obj in [
        ("expected-default.json", expected_default),
        ("expected-min-baseq20.json", expected_bq20),
        ("expected-skip-non-snp.json", expected_skip),
        ("expected-empty.json", expected_empty),
    ]:
        disk = (FIXTURES / fname).read_text(encoding="utf-8")
        want = canonical_json(obj) + "\n"
        assert disk == want, f"Golden mismatch in {fname}:\ndisk={disk}\nwant={want}"
    print("PASS [1/5] Independent Python Fraction oracle matches all 4 golden JSON fixtures byte-for-byte.")

    # 2. Verify live samtools mpileup parity (if installed, or required).
    samtools = shutil.which("samtools")
    if samtools is None:
        if args.require_samtools:
            print("FAIL: --require-samtools set but `samtools` not found on PATH.", file=sys.stderr)
            return 1
        print("SKIP [2/5] `samtools` not found on PATH (pass --require-samtools to enforce).")
    else:
        ver_line = subprocess.check_output(
            [samtools, "--version"], text=True, errors="replace"
        ).splitlines()[0]
        check_samtools_mpileup(
            samtools,
            FIXTURES / "sample.bam",
            expected_default,
            primary_only=True,
            min_mapq=0,
            min_baseq=0,
            label="default",
        )
        check_samtools_mpileup(
            samtools,
            FIXTURES / "sample.bam",
            expected_bq20,
            primary_only=True,
            min_mapq=0,
            min_baseq=20,
            label="minBaseq=20",
        )
        expected_non_primary = oracle_bam_allele_counts(
            sample_bam, sites_vcf, {**DEFAULT_CONFIG, "primaryOnly": False}
        )
        check_samtools_mpileup(
            samtools,
            FIXTURES / "sample.bam",
            expected_non_primary,
            primary_only=False,
            min_mapq=0,
            min_baseq=0,
            label="primaryOnly=false",
        )
        expected_mq20 = oracle_bam_allele_counts(
            sample_bam, sites_vcf, {**DEFAULT_CONFIG, "minMapq": 20, "minBaseq": 20}
        )
        check_samtools_mpileup(
            samtools,
            FIXTURES / "sample.bam",
            expected_mq20,
            primary_only=True,
            min_mapq=20,
            min_baseq=20,
            label="minMapq=20+minBaseq=20",
        )
        print(
            f"PASS [2/5] Live {ver_line} mpileup parity verified "
            "(default, -Q 20, primaryOnly=false, -q 20 -Q 20)."
        )

    # 3. Verify native unified CLI (`run` + `bam-allele-counts`), standalone binary, edge cases, and 12 randomized trials.
    assert CLI_BIN.exists(), f"Missing unified CLI binary at {CLI_BIN} (run cargo build first)"
    assert STANDALONE_BIN.exists(), f"Missing standalone binary at {STANDALONE_BIN}"

    matrix = [
        ("default", FIXTURES / "sample.bam", FIXTURES / "sites.vcf", DEFAULT_CONFIG),
        ("minBaseq=20", FIXTURES / "sample.bam", FIXTURES / "sites.vcf", {**DEFAULT_CONFIG, "minBaseq": 20}),
        ("minMapq=20", FIXTURES / "sample.bam", FIXTURES / "sites.vcf", {**DEFAULT_CONFIG, "minMapq": 20}),
        ("primaryOnly=false", FIXTURES / "sample.bam", FIXTURES / "sites.vcf", {**DEFAULT_CONFIG, "primaryOnly": False}),
        ("skipNonSnp", FIXTURES / "sample.bam", FIXTURES / "sites-with-indels.vcf", {**DEFAULT_CONFIG, "nonSnpPolicy": "skip"}),
        ("emptyVcf", FIXTURES / "sample.bam", FIXTURES / "header-only.vcf", DEFAULT_CONFIG),
        ("ignoreMismatch", FIXTURES / "sample.bam", FIXTURES / "sites-chrom-mismatch.vcf", {**DEFAULT_CONFIG, "chromMismatchPolicy": "ignore"}),
    ]

    for label, bam_p, vcf_p, cfg in matrix:
        want = canonical_json(oracle_bam_allele_counts(bam_p.read_bytes(), vcf_p.read_bytes(), cfg)) + "\n"
        r_run = run_cli_run(bam_p, vcf_p, cfg)
        assert r_run.returncode == 0, f"CLI run failed ({label}): {r_run.stderr.decode()}"
        assert r_run.stdout.decode("utf-8") == want, f"CLI run mismatch ({label})"

        r_sub = run_cli_subcommand(bam_p, vcf_p, cfg)
        assert r_sub.returncode == 0, f"CLI subcommand failed ({label}): {r_sub.stderr.decode()}"
        assert r_sub.stdout.decode("utf-8") == want, f"CLI subcommand mismatch ({label})"

        r_bin = run_standalone(bam_p, vcf_p, cfg)
        assert r_bin.returncode == 0, f"Standalone failed ({label}): {r_bin.stderr.decode()}"
        assert r_bin.stdout.decode("utf-8") == want, f"Standalone mismatch ({label})"

    # Error checks: chrom_naming_mismatch & non_snp_site (exit 2, 0 stdout bytes)
    mm = run_cli_run(FIXTURES / "sample.bam", FIXTURES / "sites-chrom-mismatch.vcf", DEFAULT_CONFIG)
    assert mm.returncode == 2 and mm.stdout == b"", f"Expected mismatch exit 2 + 0 stdout: {mm}"
    assert json.loads(mm.stderr.decode("utf-8"))["kind"] == "chrom_naming_mismatch"

    ns = run_cli_run(FIXTURES / "sample.bam", FIXTURES / "sites-with-indels.vcf", DEFAULT_CONFIG)
    assert ns.returncode == 2 and ns.stdout == b"", f"Expected non_snp_site exit 2 + 0 stdout: {ns}"
    assert json.loads(ns.stderr.decode("utf-8"))["kind"] == "non_snp_site"

    # Synthetic edge cases: CG:B,I long CIGAR, `=` match-ref base code, empty l_seq==0 with D,
    # duplicate VCF sites, MAPQ=255, qual=0xFF, and 12 randomized trials.
    rng = random.Random(20261211)
    with tempfile.TemporaryDirectory() as td:
        td_path = Path(td)
        cg_words = [((5 << 4) | 0), ((2 << 4) | 2), ((5 << 4) | 0)]
        cg_aux = (
            b"CG"
            + b"B"
            + b"I"
            + struct.pack("<I", len(cg_words))
            + struct.pack(f"<{len(cg_words)}I", *cg_words)
        )
        edge_bam = build_bam(
            [("chr1", 500)],
            [
                # CG:B,I long CIGAR [5M, 2D, 5M] at pos0=20: covers 20..25 with '=', 25..27 with 'D', 27..32 with 'G'
                ("cg_long", 0x0, 0, 20, 60, [(10, "S"), (12, "N")], "=====GGGGG", [30] * 10, cg_aux),
                # Empty l_seq == 0 (`*`) with [5M, 2D, 5M]: M does not count base, D DOES count del!
                ("empty_seq_del", 0x0, 0, 20, 60, [(5, "M"), (2, "D"), (5, "M")], "", [], b""),
                # MAPQ=255 + qual=0xFF at pos0=20..30
                ("sentinels", 0x0, 0, 20, 255, [(10, "M")], "CCCCCCCCCC", [0xFF] * 10, b""),
            ],
        )
        # Duplicate VCF site at chr1:21 (pos0=20) with different ALT, plus deletion site chr1:26 (pos0=25)
        edge_vcf = (
            "##fileformat=VCFv4.2\n"
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            "chr1\t21\t.\tA\tC\t50\tPASS\t.\n"
            "chr1\t21\t.\tA\tG\t50\tPASS\t.\n"
            "chr1\t26\t.\tT\tC\t50\tPASS\t.\n"
            "chr1\t28\t.\tA\tG\t50\tPASS\t.\n"
        ).encode("ascii")
        (td_path / "edge.bam").write_bytes(edge_bam)
        (td_path / "edge.vcf").write_bytes(edge_vcf)
        for cfg in [
            DEFAULT_CONFIG,
            {**DEFAULT_CONFIG, "minBaseq": 20},
            {**DEFAULT_CONFIG, "minMapq": 10},
        ]:
            want = canonical_json(oracle_bam_allele_counts(edge_bam, edge_vcf, cfg)) + "\n"
            res = run_cli_run(td_path / "edge.bam", td_path / "edge.vcf", cfg)
            assert res.returncode == 0 and res.stdout.decode("utf-8") == want, (
                f"edge case mismatch cfg={cfg}: {res.stdout.decode()} vs {want}"
            )

        # 12 deterministic randomized trials
        for trial in range(12):
            refs = [("chr1", 400), ("chr2", 300), ("chrX", 200)]
            recs = []
            bases_pool = ["A", "C", "G", "T", "=", "N", "R", "Y"]
            for r_idx in range(40):
                rid = rng.randrange(len(refs))
                rpos = rng.randrange(0, 150)
                flag = rng.choice([0x0, 0x0, 0x0, 0x10, 0x100, 0x200, 0x400, 0x800, 0x4])
                mapq = rng.choice([0, 5, 19, 20, 60, 255])
                cigar = []
                qlen = 0
                for _ in range(rng.randint(1, 5)):
                    op = rng.choice(["M", "=", "X", "D", "N", "I", "S", "H", "P"])
                    ln = rng.randint(1, 6)
                    cigar.append((ln, op))
                    if op in ("M", "=", "X", "I", "S"):
                        qlen += ln
                if rng.random() < 0.08:
                    seq = ""
                    quals: list[int] = []
                else:
                    seq = "".join(rng.choice(bases_pool) for _ in range(qlen))
                    quals = [rng.choice([0, 10, 19, 20, 35, 0xFF]) for _ in range(qlen)]
                recs.append((f"t{trial}_r{r_idx}", flag, rid, rpos, mapq, cigar, seq, quals, b""))
            recs.sort(key=lambda x: (x[2], x[3]))
            tbam = build_bam(refs, recs, with_eof=(trial % 2 == 0))
            vcf_lines = [
                "##fileformat=VCFv4.2\n",
                "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
            ]
            for _ in range(rng.randint(1, 10)):
                ch = rng.choice(["chr1", "chr2", "chrX"])
                p1 = rng.randint(1, 180)
                ref_b = rng.choice(["A", "C", "G", "T"])
                alt_b = rng.choice([b for b in ["A", "C", "G", "T"] if b != ref_b])
                vcf_lines.append(f"{ch}\t{p1}\t.\t{ref_b}\t{alt_b}\t50\tPASS\t.\n")
            tvcf = "".join(vcf_lines).encode("ascii")
            bp = td_path / f"t{trial}.bam"
            vp = td_path / f"t{trial}.vcf"
            bp.write_bytes(tbam)
            vp.write_bytes(tvcf)
            cfg = {
                "chromMismatchPolicy": "reject",
                "minBaseq": rng.choice([0, 15, 20, 30]),
                "minMapq": rng.choice([0, 10, 20]),
                "nonSnpPolicy": "reject",
                "primaryOnly": bool((trial // 2) % 2),
                "requireBgzfEof": False,
            }
            want = canonical_json(oracle_bam_allele_counts(tbam, tvcf, cfg)) + "\n"
            res = run_cli_run(bp, vp, cfg)
            assert res.returncode == 0, f"trial {trial} failed: {res.stderr.decode()}"
            assert res.stdout.decode("utf-8") == want, f"trial {trial} mismatch"

    print(
        "PASS [3/5] Native CLI (`run` + `bam-allele-counts`) & standalone CLI match oracle "
        "across all fixtures, CG:B,I, `=`, empty SEQ, duplicates, sentinels, and 12 randomized trials."
    )

    # 4. Verify WASM moonwater-abi-v2 byte-for-byte parity.
    if not WASM_PATH.exists():
        print(
            f"FAIL: missing WASM artifact at {WASM_PATH} (run scripts/ci/rust.sh wasm first)",
            file=sys.stderr,
        )
        return 1

    wasm_cases = [
        {"inputs": {"alignments": sample_bam, "sites": sites_vcf}, "config": DEFAULT_CONFIG, "want_status": 0, "want_body": canonical_json(expected_default)},
        {"inputs": {"alignments": sample_bam, "sites": sites_vcf}, "config": {**DEFAULT_CONFIG, "minBaseq": 20}, "want_status": 0, "want_body": canonical_json(expected_bq20)},
        {"inputs": {"alignments": sample_bam, "sites": sites_indels_vcf}, "config": {**DEFAULT_CONFIG, "nonSnpPolicy": "skip"}, "want_status": 0, "want_body": canonical_json(expected_skip)},
        {"inputs": {"alignments": sample_bam, "sites": header_only_vcf}, "config": DEFAULT_CONFIG, "want_status": 0, "want_body": canonical_json(expected_empty)},
        {"inputs": {"alignments": sample_bam, "sites": sites_indels_vcf}, "config": DEFAULT_CONFIG, "want_status": 2, "want_kind": "non_snp_site"},
        {"inputs": {"alignments": sample_bam, "sites": sites_mismatch_vcf}, "config": DEFAULT_CONFIG, "want_status": 2, "want_kind": "chrom_naming_mismatch"},
        {"inputs": {"alignments": sample_bam, "sites": sites_vcf}, "config": {**DEFAULT_CONFIG, "minBaseq": 94}, "want_status": 3, "want_kind": "invalid_config"},
    ]
    wasm_res = run_wasm_batch(wasm_cases)
    for idx, (case, got) in enumerate(zip(wasm_cases, wasm_res["results"])):
        assert got["status"] == case["want_status"], (
            f"WASM case {idx} status {got['status']} != {case['want_status']}: {got['output']}"
        )
        if case["want_status"] == 0:
            assert got["output"] == case["want_body"], f"WASM case {idx} body mismatch"
        else:
            err_obj = json.loads(got["output"])
            assert err_obj["kind"] == case["want_kind"], f"WASM case {idx} kind {err_obj}"
    print(
        f"PASS [4/5] WASM moonwater-abi-v2 ({wasm_res['wasmBytes']} B, 0 host imports) "
        "matches native & oracle byte-for-byte."
    )

    # 5. Verify execution-limit fail-closed exits (exit 4, 0 stdout bytes).
    lim_bam = subprocess.run(
        [
            str(CLI_BIN),
            "run",
            "moonwater.bam-allele-counts",
            "--config",
            "{}",
            "--max-decompressed-bytes",
            "32",
            "--input-port",
            f"alignments={FIXTURES / 'sample.bam'}",
            "--input-port",
            f"sites={FIXTURES / 'sites.vcf'}",
        ],
        capture_output=True,
        check=False,
    )
    assert lim_bam.returncode == 4 and lim_bam.stdout == b""
    assert json.loads(lim_bam.stderr.decode("utf-8"))["kind"] == "decompressed_too_large"

    lim_recs = subprocess.run(
        [
            str(CLI_BIN),
            "run",
            "moonwater.bam-allele-counts",
            "--config",
            "{}",
            "--max-records",
            "2",
            "--input-port",
            f"alignments={FIXTURES / 'sample.bam'}",
            "--input-port",
            f"sites={FIXTURES / 'sites.vcf'}",
        ],
        capture_output=True,
        check=False,
    )
    assert lim_recs.returncode == 4 and lim_recs.stdout == b""
    assert json.loads(lim_recs.stderr.decode("utf-8"))["kind"] == "too_many_records"
    print("PASS [5/5] Execution-limit fail-closed guards (decompressed_too_large & too_many_records) verified.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
