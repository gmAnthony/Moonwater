#!/usr/bin/env python3
"""Independent pure-Python + optional samtools reference oracle for moonwater.bam-umi-stats@0.1.0."""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from fractions import Fraction
import json
from pathlib import Path
import random
import re
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

REPO_ROOT = Path(__file__).resolve().parent.parent.parent

BGZF_EOF_BLOCK = bytes(
    [
        0x1F, 0x8B, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xFF, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
        0x1B, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ]
)

CIGAR_CODE = {ch: i for i, ch in enumerate("MIDNSHP=X")}
CIGAR_TOKEN_RE = re.compile(r"([0-9]+)([MIDNSHP=X])")
BASE_CODE = {
    "=": 0, "A": 1, "C": 2, "M": 3, "G": 4, "R": 5, "S": 6, "V": 7,
    "T": 8, "W": 9, "Y": 10, "H": 11, "K": 12, "D": 13, "B": 14, "N": 15,
}


def encode_bgzf(raw: bytes) -> bytes:
    """Wrap raw BAM bytes in valid SAMv1 §4.1 BGZF blocks + 28-byte EOF block."""
    out = bytearray()
    block_size = 65280
    for off in range(0, len(raw), block_size):
        chunk = raw[off : off + block_size]
        comp = zlib.compressobj(level=6, method=zlib.DEFLATED, wbits=-15)
        cdata = comp.compress(chunk) + comp.flush()
        bsize = 18 + len(cdata) + 8 - 1
        crc = zlib.crc32(chunk) & 0xFFFFFFFF
        header = struct.pack(
            "<BBBBIBBH2sHH",
            0x1F, 0x8B, 0x08, 0x04, 0, 0, 0xFF, 6, b"BC", 2, bsize,
        )
        trailer = struct.pack("<II", crc, len(chunk))
        out.extend(header)
        out.extend(cdata)
        out.extend(trailer)
    out.extend(BGZF_EOF_BLOCK)
    return bytes(out)


def encode_cigar(cigar_str: str) -> list[int]:
    if cigar_str == "*":
        return []
    words: list[int] = []
    pos = 0
    for m in CIGAR_TOKEN_RE.finditer(cigar_str):
        assert m.start() == pos, f"bad cigar {cigar_str}"
        pos = m.end()
        words.append((int(m.group(1)) << 4) | CIGAR_CODE[m.group(2)])
    assert pos == len(cigar_str), f"bad cigar {cigar_str}"
    return words


def encode_seq(seq_str: str) -> bytes:
    out = bytearray()
    n = len(seq_str)
    for i in range(0, n, 2):
        hi = BASE_CODE[seq_str[i].upper()]
        lo = BASE_CODE[seq_str[i + 1].upper()] if i + 1 < n else 0
        out.append((hi << 4) | lo)
    return bytes(out)


def sam_lines_to_bam(sam_lines: list[str]) -> bytes:
    """Pure-Python SAMv1 §4.2 binary BAM encoder for test fixture synthesis."""
    header_lines: list[str] = []
    refs: list[tuple[str, int]] = []
    align_lines: list[str] = []
    for line in sam_lines:
        if not line:
            continue
        if line.startswith("@"):
            header_lines.append(line)
            if line.startswith("@SQ\t"):
                sn = None
                ln = None
                for tok in line.split("\t")[1:]:
                    if tok.startswith("SN:"):
                        sn = tok[3:]
                    elif tok.startswith("LN:"):
                        ln = int(tok[3:])
                assert sn is not None and ln is not None
                refs.append((sn, ln))
        else:
            align_lines.append(line)

    raw = bytearray()
    header_text = ("\n".join(header_lines) + "\n").encode("ascii")
    raw.extend(b"BAM\x01")
    raw.extend(struct.pack("<I", len(header_text)))
    raw.extend(header_text)
    raw.extend(struct.pack("<I", len(refs)))
    for name, length in refs:
        name_z = name.encode("ascii") + b"\x00"
        raw.extend(struct.pack("<I", len(name_z)))
        raw.extend(name_z)
        raw.extend(struct.pack("<I", length))

    ref_to_id = {name: idx for idx, (name, _) in enumerate(refs)}
    for line in align_lines:
        fields = line.split("\t")
        qname = fields[0].encode("ascii") + b"\x00"
        flag = int(fields[1])
        rname = fields[2]
        ref_id = -1 if rname == "*" else ref_to_id[rname]
        pos = int(fields[3]) - 1
        mapq = int(fields[4])
        cigar_words = encode_cigar(fields[5])
        seq_str = fields[9]
        qual_str = fields[10]
        l_seq = 0 if seq_str == "*" else len(seq_str)
        seq_packed = b"" if l_seq == 0 else encode_seq(seq_str)
        qual_bytes = (
            b""
            if l_seq == 0
            else (
                bytes([0xFF]) * l_seq
                if qual_str == "*"
                else bytes(ord(c) - 33 for c in qual_str)
            )
        )
        aux = bytearray()
        for tok in fields[11:]:
            parts = tok.split(":", 2)
            assert len(parts) == 3 and parts[1] == "Z", f"unsupported aux tag: {tok}"
            aux.extend(parts[0].encode("ascii"))
            aux.append(ord("Z"))
            aux.extend(parts[2].encode("ascii"))
            aux.append(0)
        body = bytearray()
        body.extend(
            struct.pack(
                "<iiBBHHHIiii",
                ref_id,
                pos,
                len(qname),
                mapq,
                4680,
                len(cigar_words),
                flag,
                l_seq,
                -1,
                -1,
                0,
            )
        )
        body.extend(qname)
        for w in cigar_words:
            body.extend(struct.pack("<I", w))
        body.extend(seq_packed)
        body.extend(qual_bytes)
        body.extend(aux)
        raw.extend(struct.pack("<I", len(body)))
        raw.extend(body)

    return encode_bgzf(bytes(raw))


def format_ratio_6dp(num: int, den: int) -> str:
    scaled = Fraction(num * 1_000_000, den)
    q = int(scaled)
    rem = scaled - q
    if rem > Fraction(1, 2) or (rem == Fraction(1, 2) and (q & 1) == 1):
        q += 1
    return f"{q // 1_000_000}.{q % 1_000_000:06d}"


def classify_duplex(tag: str) -> tuple[int, str, int] | None:
    if len(tag) >= 3 and tag[-2] == "/" and tag[-1] in ("A", "B"):
        return (0, tag[:-2], 1 if tag[-1] == "A" else 2)
    if tag.count("-") == 1:
        u1, u2 = tag.split("-", 1)
        if u1 and u2 and u1 != u2:
            if u1 < u2:
                return (1, f"{u1}-{u2}", 1)
            return (1, f"{u2}-{u1}", 2)
    return None


def oracle_from_sam_lines(
    sam_lines: list[str],
    *,
    umi_tag: str = "RX",
    group_by: str = "tag_only",
    primary_only: bool = True,
    exclude_unmapped: bool = False,
    min_mapq: int = 0,
    bgzf_eof_present: bool = True,
) -> dict:
    total = eligible = skipped = tagged = untagged = 0
    families: Counter[tuple[str, int, bool, str]] = Counter()
    duplex: dict[tuple[str, int, int, str], int] = defaultdict(int)

    for line in sam_lines:
        if not line or line.startswith("@"):
            continue
        fields = line.rstrip("\r\n").split("\t")
        total += 1
        flag = int(fields[1])
        rname = fields[2]
        pos = int(fields[3]) - 1
        mapq = int(fields[4])
        if primary_only and (flag & (0x100 | 0x200 | 0x800)) != 0:
            skipped += 1
            continue
        if exclude_unmapped and (flag & 0x4) != 0:
            skipped += 1
            continue
        if min_mapq > 0 and (mapq == 255 or mapq < min_mapq):
            skipped += 1
            continue
        eligible += 1
        rx = mi = None
        for aux in fields[11:]:
            if aux.startswith("MI:Z:") and len(aux) > 5:
                mi = aux[5:]
            elif aux.startswith("RX:Z:") and len(aux) > 5:
                rx = aux[5:]
        val = rx if umi_tag == "RX" else (mi if umi_tag == "MI" else (mi or rx))
        if not val:
            untagged += 1
            continue
        tagged += 1
        if group_by == "tag_only" or (flag & 0x4) != 0:
            rk, pk, is_rev = "*", -1, False
        else:
            rk, pk, is_rev = rname, pos, bool(flag & 0x10)
        families[(rk, pk, is_rev, val)] += 1
        dup = classify_duplex(val)
        if dup is not None:
            kind, stem, bit = dup
            duplex[(rk, pk, kind, stem)] |= bit

    sizes = sorted(families.values())
    distinct = len(sizes)
    singletons = sum(1 for s in sizes if s == 1)
    multi = distinct - singletons
    duplex_cnt = sum(1 for mask in duplex.values() if mask == 0b11)
    hist_counter = Counter(sizes)
    hist = [
        {"familyCount": c, "familySize": s, "readCount": s * c}
        for s, c in sorted(hist_counter.items())
    ]
    if distinct == 0:
        min_s = max_s = mean_s = med_s = sing_r = None
    else:
        min_s, max_s = sizes[0], sizes[-1]
        mean_s = format_ratio_6dp(tagged, distinct)
        if distinct % 2 == 1:
            med_s = f"{sizes[distinct // 2]}.000000"
        else:
            s2 = sizes[distinct // 2 - 1] + sizes[distinct // 2]
            med_s = f"{s2 // 2}.000000" if s2 % 2 == 0 else f"{s2 // 2}.500000"
        sing_r = format_ratio_6dp(singletons, distinct)
    dup_r = format_ratio_6dp(tagged - distinct, tagged) if tagged > 0 else None
    tag_r = format_ratio_6dp(tagged, eligible) if eligible > 0 else None
    return {
        "bgzfEofPresent": bgzf_eof_present,
        "distinctFamilies": distinct,
        "duplexFamilies": duplex_cnt,
        "duplicationRate": dup_r,
        "eligibleRecords": eligible,
        "familySizeHistogram": hist,
        "maxFamilySize": max_s,
        "meanFamilySize": mean_s,
        "medianFamilySize": med_s,
        "minFamilySize": min_s,
        "multiReadFamilies": multi,
        "singletonFamilies": singletons,
        "singletonRate": sing_r,
        "skippedRecords": skipped,
        "taggedRate": tag_r,
        "taggedRecords": tagged,
        "totalRecords": total,
        "untaggedRecords": untagged,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--require-samtools",
        action="store_true",
        help="Fail if samtools is not on PATH (default: synthesize BAMs in pure Python when absent).",
    )
    parser.add_argument(
        "--require-refs",
        action="store_true",
        help="Fail if required reference tools are not on PATH (also via MOONWATER_REQUIRE_REFS=1).",
    )
    args = parser.parse_args()

    require_samtools = args.require_samtools or args.require_refs or os.environ.get("MOONWATER_REQUIRE_REFS") == "1"
    samtools = shutil.which("samtools")
    if require_samtools and not samtools:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs / --require-samtools)", file=sys.stderr)
        return 1
    if not samtools:
        print("NOTE: samtools not on PATH; synthesizing SAMv1 §4.2 BAM fixtures in pure Python")

    cli_bin = REPO_ROOT / "target" / "debug" / "moonwater-bam-umi-stats"
    if not cli_bin.exists():
        subprocess.run(
            ["cargo", "build", "-p", "moonwater-bam-umi-stats"],
            cwd=REPO_ROOT,
            check=True,
        )

    rng = random.Random(20261219)
    um_pairs = [("ACGT", "TGCA"), ("GCTA", "ATCG"), ("CCGG", "GGCC"), ("AAAA", "CCCC")]
    checks = 0
    samtools_checks = 0
    with tempfile.TemporaryDirectory() as tmpdir:
        tmp = Path(tmpdir)
        for trial in range(15):
            sam_lines = [
                "@HD\tVN:1.6\tSO:coordinate",
                "@SQ\tSN:chr1\tLN:500000",
                "@SQ\tSN:chr2\tLN:500000",
            ]
            n_reads = rng.randint(5, 80)
            for idx in range(n_reads):
                chrom = rng.choice(["chr1", "chr2"])
                pos = rng.choice([101, 201, 501, 901])
                flag = rng.choice([0, 16, 1024, 1040, 256, 2048, 4])
                mapq = 0 if (flag & 4) else rng.choice([0, 15, 30, 60, 255])
                if flag & 4:
                    chrom, pos, cigar = "*", 0, "*"
                else:
                    cigar = "10M"
                tags = []
                if rng.random() < 0.85:
                    u1, u2 = rng.choice(um_pairs)
                    flip = rng.choice([False, True])
                    rx = f"{u2}-{u1}" if flip else f"{u1}-{u2}"
                    mi = f"{rng.randint(1, 6)}/{'B' if flip else 'A'}"
                    tags.append(f"RX:Z:{rx}")
                    if rng.random() < 0.8:
                        tags.append(f"MI:Z:{mi}")
                tail = ("\t" + "\t".join(tags)) if tags else ""
                sam_lines.append(
                    f"r{trial}_{idx}\t{flag}\t{chrom}\t{pos}\t{mapq}\t{cigar}\t*\t0\t0\tACGTACGTAC\tIIIIIIIIII{tail}"
                )

            bam_path = tmp / f"t{trial}.bam"
            bam_path.write_bytes(sam_lines_to_bam(sam_lines))

            # If samtools is installed, verify our pure-Python BAM parses identically through htslib
            # AND also test against samtools-encoded BAMs.
            bam_variants = [bam_path]
            if samtools:
                sam_path = tmp / f"t{trial}.sam"
                sam_path.write_text("\n".join(sam_lines) + "\n", encoding="utf-8")
                st_bam = tmp / f"t{trial}_st.bam"
                subprocess.run(
                    [samtools, "view", "-bS", "-o", str(st_bam), str(sam_path)],
                    check=True,
                )
                view_out = subprocess.run(
                    [samtools, "view", "-h", "--no-PG", str(bam_path)],
                    check=True,
                    capture_output=True,
                    text=True,
                )
                assert view_out.stdout.splitlines() == sam_lines, (
                    f"pure-Python BAM diverged from SAM on trial {trial}"
                )
                samtools_checks += 1
                bam_variants.append(st_bam)

            for umi_tag in ("RX", "MI", "auto"):
                for group_by in ("tag_only", "coord_and_tag"):
                    min_mapq = rng.choice([0, 20])
                    exclude_unmapped = rng.choice([False, True])
                    expected = oracle_from_sam_lines(
                        sam_lines,
                        umi_tag=umi_tag,
                        group_by=group_by,
                        primary_only=True,
                        exclude_unmapped=exclude_unmapped,
                        min_mapq=min_mapq,
                    )
                    threads = str(rng.choice([1, 2]))
                    for candidate_bam in bam_variants:
                        cmd = [
                            str(cli_bin),
                            "--umi-tag",
                            umi_tag,
                            "--group-by",
                            group_by,
                            "--min-mapq",
                            str(min_mapq),
                            "--threads",
                            threads,
                        ]
                        if exclude_unmapped:
                            cmd.append("--exclude-unmapped")
                        cmd.append(str(candidate_bam))
                        proc = subprocess.run(cmd, check=True, capture_output=True, text=True)
                        got = json.loads(proc.stdout)
                        if got != expected:
                            print(
                                f"MISMATCH trial={trial} bam={candidate_bam.name} tag={umi_tag} group={group_by}",
                                file=sys.stderr,
                            )
                            print("GOT:", json.dumps(got, sort_keys=True), file=sys.stderr)
                            print("EXP:", json.dumps(expected, sort_keys=True), file=sys.stderr)
                            return 1
                    checks += 1

    st_note = f" + {samtools_checks} live samtools cross-checks" if samtools else " (pure-Python BAM mode)"
    print(f"PASS validation/bam-umi-stats/verify_reference.py ({checks} randomized checks{st_note}).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
