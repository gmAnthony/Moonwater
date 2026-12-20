#!/usr/bin/env python3
"""Project Moonwater v1.5.0 Cohort Plumbing Real-Data & Offline Burn-In Suite.

Zero external Python dependencies (Python 3.10+ stdlib only; zero external C tools
required offline). Exercises four deterministic zero-PHI cohort burn-in suites:

  Suite 1 — UCSC hg19<->hg38 & hg38<->hs1 Liftover (moonwater.bed-liftover@1.0.0)
  Suite 2 — Multi-Sample Cohort BCFv2.2 (moonwater.vcf-to-bcf@1.0.0 & bcf-to-vcf@1.0.0)
  Suite 3 — ctDNA / Deep Panel UMI (moonwater.seq-trim@1.0.0 & bam-umi-stats@1.0.0)
  Suite 4 — Clinical Panel SV/BND Intervals (moonwater.vcf-bed-intersect@1.0.0 & vcf-stats@1.0.0)

Optionally probes `bcftools`, `samtools`, and `liftOver` on PATH and runs live
cross-tool differential checks whenever present. Optionally inspects fetched
public corpus files under `--public-dir <DIR>` when supplied.

All JSON and Markdown outputs are fully deterministic (no wall-clock timestamps,
no hostnames, no random temp paths).

Scientific honesty notice: Tier 2 component differential & cohort plumbing
burn-in (`scientificValidation: "not-provided"`). Does not constitute clinical
or biological validation.
"""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import dataclasses
from fractions import Fraction
import hashlib
import json
import os
from pathlib import Path
import random
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from typing import Any
import zlib

REPO_ROOT = Path(__file__).resolve().parents[2]
MANIFEST_PATH = Path(__file__).resolve().parent / "public_corpus.json"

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

# BCFv2.2 vector-end sentinels
BCF_INT8_EOV = b"\x81"
BCF_INT16_EOV = b"\x01\x80"
BCF_INT32_EOV = b"\x01\x00\x00\x80"
BCF_FLOAT_EOV = b"\x02\x00\x80\x7f"


@dataclasses.dataclass(frozen=True)
class BurnInCase:
    case_id: str
    suite: str
    domain: str
    tool: str
    reference: str
    classification: str  # EXACT_AGREEMENT | INVARIANT_VERIFIED | FAIL_CLOSED_VERIFIED
    detail: str


# ---------------------------------------------------------------------------
# Subprocess & Tool Discovery Helpers
# ---------------------------------------------------------------------------


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def run_cmd(
    argv: list[str], *, stdin_bytes: bytes | None = None
) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        argv,
        input=stdin_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def resolve_moonwater(explicit: str | None) -> Path:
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
    found = shutil.which("moonwater")
    if found:
        candidates.append(Path(found))
    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand.resolve()
    raise FileNotFoundError(
        "Could not locate executable `moonwater` CLI binary "
        "(pass --cli-bin or set MOONWATER_BIN)."
    )


def probe_external_tool(name: str, args: list[str]) -> dict[str, Any]:
    path = shutil.which(name)
    if not path:
        return {"available": False, "version": "not installed"}
    proc = run_cmd([path, *args])
    lines = [
        ln.strip()
        for ln in (proc.stdout + proc.stderr).decode("utf-8", errors="replace").splitlines()
        if ln.strip()
    ]
    if name in ("samtools", "bcftools") and len(lines) >= 2:
        version = f"{lines[0]} / {lines[1]}"
    elif lines:
        version = lines[0]
    else:
        version = name
    return {"available": True, "version": version}


def run_mw(
    mw: Path,
    tool_id: str,
    config: dict[str, Any],
    *,
    input_path: Path | None = None,
    input_ports: dict[str, Path] | None = None,
    output_path: Path | None = None,
    receipt_path: Path | None = None,
    threads: int | None = None,
    extra_args: list[str] | None = None,
) -> subprocess.CompletedProcess[bytes]:
    argv = [
        str(mw),
        "run",
        tool_id,
        "--config",
        json.dumps(config, sort_keys=True, separators=(",", ":")),
    ]
    if input_path is not None:
        argv.extend(["--input", str(input_path)])
    if input_ports:
        for k in sorted(input_ports):
            argv.extend(["--input-port", f"{k}={input_ports[k]}"])
    if output_path is not None:
        argv.extend(["--output", str(output_path)])
    if receipt_path is not None:
        argv.extend(["--receipt", str(receipt_path)])
    if threads is not None:
        argv.extend(["--threads", str(threads)])
    if extra_args:
        argv.extend(extra_args)
    return run_cmd(argv)


def verify_receipt(
    mw: Path,
    receipt_path: Path,
    *,
    input_path: Path | None = None,
    input_ports: dict[str, Path] | None = None,
    output_path: Path | None = None,
    threads: int | None = None,
) -> dict[str, Any]:
    argv = [str(mw), "verify-receipt", str(receipt_path), "--json"]
    if input_path is not None:
        argv.extend(["--input", str(input_path)])
    if input_ports:
        for k in sorted(input_ports):
            argv.extend(["--input-port", f"{k}={input_ports[k]}"])
    if output_path is not None:
        argv.extend(["--output", str(output_path)])
    if threads is not None:
        argv.extend(["--threads", str(threads)])
    proc = run_cmd(argv)
    if proc.returncode != 0:
        raise AssertionError(
            f"verify-receipt failed (rc={proc.returncode}): "
            f"{proc.stderr.decode('utf-8', errors='replace')}"
        )
    report = json.loads(proc.stdout.decode("utf-8"))
    if not report.get("verified", report.get("ok", False)):
        raise AssertionError(f"verify-receipt reported failure: {report}")
    return report


# ---------------------------------------------------------------------------
# Pure-Python RFC 1952 BGZF & SAMv1 §4.2 BAM Builder (Stdlib Only)
# ---------------------------------------------------------------------------


def encode_bgzf(raw: bytes, *, block_size: int = 65280) -> bytes:
    """Wrap raw bytes in RFC 1952 / SAMv1 §4.1 BGZF blocks + 28-byte EOF marker."""
    out = bytearray()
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


def parse_bgzf_blocks(data: bytes) -> tuple[bytes, int, bool]:
    """Validate and inflate every RFC 1952 BGZF block.

    Returns (decompressed_bytes, non_eof_block_count, has_canonical_eof_marker).
    """
    pos = 0
    out = bytearray()
    data_blocks = 0
    while pos < len(data):
        if pos + 18 > len(data):
            raise AssertionError(f"truncated BGZF header at offset {pos}")
        id1, id2, cm, flg, _mtime, _xfl, _os, xlen = struct.unpack_from("<BBBBIBBH", data, pos)
        if (id1, id2, cm) != (0x1F, 0x8B, 0x08) or (flg & 0x04) == 0:
            raise AssertionError(f"invalid BGZF header at offset {pos}")
        sub_pos = pos + 12
        sub_end = sub_pos + xlen
        bsize = None
        while sub_pos < sub_end:
            si1, si2, slen = struct.unpack_from("<BBH", data, sub_pos)
            sub_pos += 4
            if (si1, si2) == (0x42, 0x43) and slen == 2:
                (bsize,) = struct.unpack_from("<H", data, sub_pos)
            sub_pos += slen
        if bsize is None:
            raise AssertionError(f"missing BC subfield in BGZF block at offset {pos}")
        block_end = pos + bsize + 1
        if block_end > len(data):
            raise AssertionError(f"truncated BGZF block at offset {pos}")
        cdata = data[sub_end : block_end - 8]
        exp_crc, exp_isize = struct.unpack_from("<II", data, block_end - 8)
        inflated = zlib.decompress(cdata, wbits=-15)
        if len(inflated) != exp_isize or (zlib.crc32(inflated) & 0xFFFFFFFF) != exp_crc:
            raise AssertionError(f"BGZF CRC/ISIZE mismatch at offset {pos}")
        if data[pos:block_end] != BGZF_EOF_BLOCK:
            data_blocks += 1
        out.extend(inflated)
        pos = block_end
    has_eof = len(data) >= len(BGZF_EOF_BLOCK) and data[-len(BGZF_EOF_BLOCK) :] == BGZF_EOF_BLOCK
    return bytes(out), data_blocks, has_eof


def _encode_cigar(cigar_str: str) -> list[int]:
    if cigar_str == "*":
        return []
    words: list[int] = []
    pos = 0
    for m in CIGAR_TOKEN_RE.finditer(cigar_str):
        if m.start() != pos:
            raise ValueError(f"bad CIGAR {cigar_str!r}")
        pos = m.end()
        words.append((int(m.group(1)) << 4) | CIGAR_CODE[m.group(2)])
    if pos != len(cigar_str):
        raise ValueError(f"bad CIGAR {cigar_str!r}")
    return words


def _encode_seq(seq_str: str) -> bytes:
    out = bytearray()
    n = len(seq_str)
    for i in range(0, n, 2):
        hi = BASE_CODE[seq_str[i].upper()]
        lo = BASE_CODE[seq_str[i + 1].upper()] if i + 1 < n else 0
        out.append((hi << 4) | lo)
    return bytes(out)


def sam_lines_to_bgzf_bam(sam_lines: list[str]) -> tuple[bytes, int]:
    """Encode SAM text lines to BGZF SAMv1 §4.2 BAM bytes; return (bam_bytes, bgzf_data_blocks)."""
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
                if sn is None or ln is None:
                    raise ValueError(f"malformed @SQ line: {line!r}")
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
        cigar_words = _encode_cigar(fields[5])
        seq_str = fields[9]
        qual_str = fields[10]
        l_seq = 0 if seq_str == "*" else len(seq_str)
        seq_packed = b"" if l_seq == 0 else _encode_seq(seq_str)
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
            if len(parts) != 3 or parts[1] != "Z":
                raise ValueError(f"unsupported aux tag: {tok!r}")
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

    bam_bytes = encode_bgzf(bytes(raw))
    _, n_blocks, has_eof = parse_bgzf_blocks(bam_bytes)
    assert has_eof, "encoded BAM missing canonical 28-byte BGZF EOF marker"
    return bam_bytes, n_blocks


# ---------------------------------------------------------------------------
# Suite 1: UCSC hg19<->hg38 & hg38<->hs1 Liftover (moonwater.bed-liftover@1.0.0)
# ---------------------------------------------------------------------------


@dataclasses.dataclass(frozen=True)
class ChainBlock:
    t_start: int
    t_end: int
    q_start: int


@dataclasses.dataclass(frozen=True)
class ChainRecord:
    score: int
    cid: int
    order: int
    t_name: str
    t_start: int
    t_end: int
    q_name: str
    q_size: int
    q_minus: bool
    blocks: list[ChainBlock]


def parse_ucsc_chains(raw: str) -> list[ChainRecord]:
    chains: list[ChainRecord] = []
    active: dict[str, Any] | None = None
    for line in raw.splitlines():
        s = line.strip()
        if not s or s.startswith("#"):
            continue
        cols = s.split()
        if active is None:
            assert len(cols) == 13 and cols[0] == "chain" and cols[4] == "+"
            active = {
                "score": int(cols[1]),
                "t_name": cols[2],
                "t_size": int(cols[3]),
                "t_start": int(cols[5]),
                "t_end": int(cols[6]),
                "q_name": cols[7],
                "q_size": int(cols[8]),
                "q_minus": cols[9] == "-",
                "q_start": int(cols[10]),
                "q_end": int(cols[11]),
                "cid": int(cols[12]),
                "cur_t": int(cols[5]),
                "cur_q": int(cols[10]),
                "blocks": [],
            }
        else:
            size = int(cols[0])
            blk = ChainBlock(active["cur_t"], active["cur_t"] + size, active["cur_q"])
            active["blocks"].append(blk)
            if len(cols) == 3:
                active["cur_t"] += size + int(cols[1])
                active["cur_q"] += size + int(cols[2])
            else:
                assert len(cols) == 1
                assert blk.t_end == active["t_end"]
                assert active["cur_q"] + size == active["q_end"]
                chains.append(
                    ChainRecord(
                        score=active["score"],
                        cid=active["cid"],
                        order=len(chains),
                        t_name=active["t_name"],
                        t_start=active["t_start"],
                        t_end=active["t_end"],
                        q_name=active["q_name"],
                        q_size=active["q_size"],
                        q_minus=active["q_minus"],
                        blocks=active["blocks"],
                    )
                )
                active = None
    assert active is None
    return chains


def _flip_bed6_strand(extra: str, flip: bool) -> str:
    if not flip or not extra:
        return extra
    parts = extra.split("\t")
    if len(parts) >= 3:
        if parts[2] == "+":
            parts[2] = "-"
        elif parts[2] == "-":
            parts[2] = "+"
    return "\t".join(parts)


def reference_liftover(
    chains_text: str,
    bed_text: str,
    *,
    min_match: str = "0.95",
    unmapped_policy: str = "drop",
    multiple_match_policy: str = "highest_chain_score",
    preserve_extra: bool = True,
) -> tuple[int, str]:
    """Independent exact-rational (fractions.Fraction) UCSC .chain liftover oracle."""
    chains = parse_ucsc_chains(chains_text)
    mm = Fraction(min_match)
    out_lines: list[str] = []

    for raw_line in bed_text.splitlines():
        if not raw_line or raw_line.startswith(("#", "track ", "track\t", "browser ", "browser\t")):
            continue
        cols = raw_line.split("\t")
        chrom, start, end = cols[0], int(cols[1]), int(cols[2])
        extra = "\t".join(cols[3:]) if len(cols) > 3 else ""
        length = end - start

        hits = []
        for ch in chains:
            if ch.t_name != chrom or start >= ch.t_end or end <= ch.t_start:
                continue
            matched = 0
            q_min = None
            q_max = None
            for blk in ch.blocks:
                ov_s = max(start, blk.t_start)
                ov_e = min(end, blk.t_end)
                if ov_s >= ov_e:
                    continue
                d0 = ov_s - blk.t_start
                d1 = ov_e - blk.t_start
                matched += ov_e - ov_s
                if ch.q_minus:
                    qs = ch.q_size - (blk.q_start + d1)
                    qe = ch.q_size - (blk.q_start + d0)
                else:
                    qs = blk.q_start + d0
                    qe = blk.q_start + d1
                q_min = qs if q_min is None else min(q_min, qs)
                q_max = qe if q_max is None else max(q_max, qe)
            if matched > 0 and Fraction(matched, length) >= mm:
                hits.append((ch, q_min, q_max))

        if not hits:
            if unmapped_policy == "reject":
                return 2, ""
            continue
        if len(hits) >= 2 and multiple_match_policy == "reject_ambiguous":
            return 2, ""
        hits.sort(key=lambda item: (-item[0].score, item[0].cid, item[0].order))
        best_ch, qs, qe = hits[0]
        if preserve_extra and extra:
            out_lines.append(f"{best_ch.q_name}\t{qs}\t{qe}\t{_flip_bed6_strand(extra, best_ch.q_minus)}\n")
        else:
            out_lines.append(f"{best_ch.q_name}\t{qs}\t{qe}\n")

    return 0, "".join(out_lines)


def _format_chain(
    score: int,
    t_name: str,
    t_size: int,
    t_start: int,
    q_name: str,
    q_size: int,
    q_strand: str,
    q_start: int,
    blocks: list[tuple[int, int, int]],
    cid: int,
) -> str:
    """Build a valid UCSC .chain block from (size, dt, dq) tuples (last tuple ignores dt/dq)."""
    t_cur = t_start
    q_cur = q_start
    body: list[str] = []
    for idx, (sz, dt, dq) in enumerate(blocks):
        t_cur += sz
        q_cur += sz
        if idx + 1 < len(blocks):
            body.append(f"{sz} {dt} {dq}")
            t_cur += dt
            q_cur += dq
        else:
            body.append(f"{sz}")
    header = f"chain {score} {t_name} {t_size} + {t_start} {t_cur} {q_name} {q_size} {q_strand} {q_start} {q_cur} {cid}"
    return "\n".join([header, *body, ""]) + "\n"


def _build_liftover_fixtures() -> dict[str, str]:
    # Multi-contig hg19->hg38 chains:
    # - chr1: ungapped + asymmetric gapped blocks (dt=12, dq=4 and dt=3, dq=15)
    # - chr7: minus-strand inversion (qStrand = -)
    # - chr17: paralogous overlapping chains (score 50000 vs 12000)
    # - chr22: equal-score tie pair (score 20000, cid 30 vs cid 10 -> cid 10 wins!)
    hg19_to_hg38 = "".join(
        [
            # cid 1: chr1 ungapped 1000..1500 -> chr1 2000..2500 (+)
            _format_chain(80000, "chr1", 250000000, 1000, "chr1", 248956422, "+", 2000, [(500, 0, 0)], 1),
            # cid 2: chr1 asymmetric gapped: [5000..5100) -> [6000..6100), gap dt=12 dq=4, [5112..5212) -> [6104..6204),
            #        gap dt=3 dq=15, [5215..5315) -> [6219..6319)
            _format_chain(
                65000,
                "chr1",
                250000000,
                5000,
                "chr1",
                248956422,
                "+",
                6000,
                [(100, 12, 4), (100, 3, 15), (100, 0, 0)],
                2,
            ),
            # cid 3: chr1 exact rational minMatch boundary block: [8000..8095) + gap 5/5 + [8100..8200)
            #        Interval [8000..8100) => 95/100 matched; [8050..8150) => 95/100; [8045..8145) => 95/100
            _format_chain(
                40000,
                "chr1",
                250000000,
                8000,
                "chr1",
                248956422,
                "+",
                9000,
                [(95, 5, 5), (50, 50, 10), (100, 0, 0)],
                3,
            ),
            # cid 4: chr7 minus-strand inversion (qSize=100000, qStart=10000..10400)
            _format_chain(
                72000,
                "chr7",
                160000000,
                1000,
                "chr7",
                100000,
                "-",
                10000,
                [(200, 10, 5), (190, 0, 0)],
                4,
            ),
            # cid 5 & 6: chr17 paralogous overlapping chains (score 50000 wins over 12000)
            _format_chain(50000, "chr17", 82000000, 2000, "chr17", 83257441, "+", 4000, [(300, 0, 0)], 5),
            _format_chain(12000, "chr17", 82000000, 2050, "chr17_alt", 500000, "-", 1000, [(250, 0, 0)], 6),
            # cid 30 & 10: chr22 equal-score tie (20000 == 20000; lower cid=10 wins deterministically)
            _format_chain(20000, "chr22", 52000000, 3000, "chr22_hi_cid", 50818468, "+", 1500, [(200, 0, 0)], 30),
            _format_chain(20000, "chr22", 52000000, 3000, "chr22_lo_cid", 50818468, "+", 2500, [(200, 0, 0)], 10),
        ]
    )

    bed_hg19_core = (
        "# Zero-PHI synthetic hg19 panel covering ungapped, gapped, minus-strand, and minMatch edges\n"
        "chr1\t1050\t1200\texon_ungapped_bed6\t500\t+\n"
        "chr1\t5020\t5140\texon_asym_gap_dt12_dq4\t600\t+\n"
        "chr1\t5180\t5260\texon_asym_gap_dt3_dq15\t700\t-\n"
        "chr1\t8000\t8100\tboundary_95_of_100\t800\t+\n"
        "chr1\t8095\t8195\tboundary_50_of_100\t850\t+\n"
        "chr1\t8095\t8197\tboundary_49ish_of_102\t855\t-\n"
        "chr7\t1010\t1110\tinv_bed6_plus\t900\t+\n"
        "chr7\t1020\t1150\tinv_bed6_minus\t910\t-\n"
        "chr7\t1250\t1350\tinv_bed6_dot\t920\t.\n"
        "chr7\t1010\t1080\tinv_bed4_only\n"
        "chr7\t1010\t1060\n"
    )

    bed_hg19_paralog = (
        "chr17\t2060\t2200\tparalog_score_tie\t500\t+\n"
        "chr22\t3010\t3150\tequal_score_cid_tie\t500\t-\n"
    )

    bed_hg19_unmapped = (
        "chr1\t1050\t1200\tmapped_ok\t500\t+\n"
        "chr1\t99000\t99100\tunmapped_gap\t100\t+\n"
    )

    # Reverse hg38->hg19 chain (for round-trip ungapped/gapped/minus-strand projection check)
    # Forward chr7: t=[1000..1200) -> q_rev=[10000..10200) => q=[89800..90000)
    #               gap dt=10, dq=5; t=[1210..1400) -> q_rev=[10205..10395) => q=[89605..89795)
    # Inverse chr7: t=[89605..89795) (len 190) -> q_rev=[159998600..159998790) => q=[1210..1400)
    #               gap dt=5, dq=10; t=[89800..90000) (len 200) -> q_rev=[159998800..159999000) => q=[1000..1200)
    hg38_to_hg19 = "".join(
        [
            _format_chain(80000, "chr1", 248956422, 2000, "chr1", 250000000, "+", 1000, [(500, 0, 0)], 1),
            _format_chain(
                65000,
                "chr1",
                248956422,
                6000,
                "chr1",
                250000000,
                "+",
                5000,
                [(100, 4, 12), (100, 15, 3), (100, 0, 0)],
                2,
            ),
            _format_chain(
                72000,
                "chr7",
                100000,
                89605,
                "chr7",
                160000000,
                "-",
                159998600,
                [(190, 5, 10), (200, 0, 0)],
                4,
            ),
        ]
    )

    # Multi-contig hg38->hs1 (T2T-CHM13v2.0) chains with asymmetric gaps, inversions, and paralogs
    hg38_to_hs1 = "".join(
        [
            _format_chain(95000, "chr1", 248956422, 10000, "chr1", 248387328, "+", 12000, [(250, 20, 4), (250, 0, 0)], 101),
            _format_chain(88000, "chr2", 242193529, 4000, "chr2", 242696752, "-", 50000, [(150, 6, 18), (150, 0, 0)], 102),
            _format_chain(70000, "chr22", 50818468, 16000, "chr22", 51324926, "+", 21000, [(400, 10, 0), (100, 0, 0)], 103),
            _format_chain(45000, "chr22", 50818468, 16100, "chr22", 51324926, "-", 8000, [(300, 0, 0)], 104),
            _format_chain(60000, "chrY", 57227415, 2000, "chrY", 62460029, "+", 3000, [(180, 0, 0)], 105),
        ]
    )
    bed_hg38_hs1 = (
        "chr1\t10100\t10350\ths1_asym_dt20_dq4\t500\t+\n"
        "chr2\t4050\t4250\ths1_chr2_inv\t600\t-\n"
        "chr22\t16150\t16350\ths1_chr22_paralog\t700\t+\n"
        "chr22\t16390\t16420\ths1_gap_overlap\t750\t+\n"
        "chrY\t2020\t2150\ths1_chrY_bed6\t800\t+\n"
        "chrY\t2020\t2150\n"
    )
    bed_ensembl_mismatch = "1\t1050\t1200\tensembl_chrom_mismatch\t100\t+\n"

    return {
        "hg19_to_hg38.chain": hg19_to_hg38,
        "hg38_to_hg19.chain": hg38_to_hg19,
        "hg38_to_hs1.chain": hg38_to_hs1,
        "hg19_core.bed": bed_hg19_core,
        "hg19_paralog.bed": bed_hg19_paralog,
        "hg19_unmapped.bed": bed_hg19_unmapped,
        "hg38_hs1.bed": bed_hg38_hs1,
        "ensembl_mismatch.bed": bed_ensembl_mismatch,
    }


def run_suite_1_liftover(
    mw: Path, work: Path, ext_tools: dict[str, dict[str, Any]], public_dir: Path | None
) -> tuple[list[BurnInCase], list[dict[str, Any]]]:
    cases: list[BurnInCase] = []
    pub_checks: list[dict[str, Any]] = []
    fx = _build_liftover_fixtures()
    files: dict[str, Path] = {}
    for name, content in fx.items():
        p = work / name
        p.write_text(content, encoding="utf-8")
        files[name] = p

    # 1a. hg19->hg38 core across minMatch thresholds (0.50, 0.95, 1.0) & preserveExtraColumns
    matrix_checks = 0
    for mm in ("0.50", "0.95", "1.0"):
        for preserve in (True, False):
            cfg = {
                "minMatch": mm,
                "unmappedPolicy": "drop",
                "multipleMatchPolicy": "highest_chain_score",
                "chromMismatchPolicy": "reject",
                "preserveExtraColumns": preserve,
            }
            ref_rc, ref_out = reference_liftover(
                fx["hg19_to_hg38.chain"],
                fx["hg19_core.bed"],
                min_match=mm,
                unmapped_policy="drop",
                multiple_match_policy="highest_chain_score",
                preserve_extra=preserve,
            )
            proc = run_mw(
                mw,
                "moonwater.bed-liftover",
                cfg,
                input_ports={"chains": files["hg19_to_hg38.chain"], "intervals": files["hg19_core.bed"]},
            )
            assert proc.returncode == ref_rc, f"bed-liftover rc mismatch: {proc.stderr.decode()}"
            assert proc.stdout.decode("utf-8") == ref_out, (
                f"bed-liftover mismatch mm={mm} preserve={preserve}:\nGOT:\n{proc.stdout.decode()}\nEXP:\n{ref_out}"
            )
            matrix_checks += 1

    # Also verify BED6 strand flipping happened on minus-strand chain & BED3/BED4 stayed intact
    def_out = run_mw(
        mw,
        "moonwater.bed-liftover",
        {"minMatch": "0.95"},
        input_ports={"chains": files["hg19_to_hg38.chain"], "intervals": files["hg19_core.bed"]},
    ).stdout.decode("utf-8")
    assert "inv_bed6_plus\t900\t-" in def_out
    assert "inv_bed6_minus\t910\t+" in def_out
    assert "inv_bed6_dot\t920\t." in def_out
    assert "boundary_95_of_100" in def_out
    assert "boundary_50_of_100" not in def_out

    # Round-trip hg19 -> hg38 -> hg19 check on subset covered by exact inverse chains
    rt_in = work / "rt_hg19.bed"
    rt_in.write_text(
        "chr1\t1050\t1200\trt_ungapped\t100\t+\n"
        "chr1\t5020\t5140\trt_asym_gap\t200\t-\n"
        "chr7\t1010\t1110\trt_inv_strand\t300\t+\n",
        encoding="utf-8",
    )
    fwd = run_mw(
        mw,
        "moonwater.bed-liftover",
        {"minMatch": "0.50"},
        input_ports={"chains": files["hg19_to_hg38.chain"], "intervals": rt_in},
    )
    assert fwd.returncode == 0
    mid = work / "rt_hg38.bed"
    mid.write_bytes(fwd.stdout)
    back = run_mw(
        mw,
        "moonwater.bed-liftover",
        {"minMatch": "0.50"},
        input_ports={"chains": files["hg38_to_hg19.chain"], "intervals": mid},
    )
    assert back.returncode == 0 and back.stdout == rt_in.read_bytes(), (
        f"round-trip hg19->hg38->hg19 mismatch:\n{back.stdout.decode()}\nvs\n{rt_in.read_text()}"
    )

    cases.append(
        BurnInCase(
            "s1-liftover-hg19-hg38-matrix-and-rt",
            "suite-1-liftover",
            "intervals",
            "moonwater.bed-liftover@1.0.0",
            "exact fractions.Fraction oracle",
            "EXACT_AGREEMENT",
            f"{matrix_checks}/{matrix_checks} hg19->hg38 checks byte-exact across minMatch 0.50/0.95/1.0, asymmetric dt!=dq gaps, minus-strand BED6 flips (BED3/BED4 untouched), plus exact hg19->hg38->hg19 round-trip.",
        )
    )

    # 1b. hg38->hs1 (T2T-CHM13v2.0) liftover matrix + ADR-0008 verify-receipt
    hs1_checks = 0
    for mm in ("0.50", "0.95", "1.0"):
        cfg = {"minMatch": mm, "unmappedPolicy": "drop", "multipleMatchPolicy": "highest_chain_score"}
        ref_rc, ref_out = reference_liftover(
            fx["hg38_to_hs1.chain"], fx["hg38_hs1.bed"], min_match=mm
        )
        out_p = work / f"hs1_out_{mm}.bed"
        rec_p = work / f"hs1_rec_{mm}.json"
        proc = run_mw(
            mw,
            "moonwater.bed-liftover",
            cfg,
            input_ports={"chains": files["hg38_to_hs1.chain"], "intervals": files["hg38_hs1.bed"]},
            output_path=out_p,
            receipt_path=rec_p if mm == "0.95" else None,
        )
        assert proc.returncode == ref_rc, proc.stderr.decode()
        assert out_p.read_text(encoding="utf-8") == ref_out
        if mm == "0.95":
            verify_receipt(
                mw,
                rec_p,
                input_ports={"chains": files["hg38_to_hs1.chain"], "intervals": files["hg38_hs1.bed"]},
                output_path=out_p,
            )
        hs1_checks += 1
    cases.append(
        BurnInCase(
            "s1-liftover-hg38-hs1-and-receipt",
            "suite-1-liftover",
            "intervals",
            "moonwater.bed-liftover@1.0.0",
            "exact fractions.Fraction oracle + ADR-0008",
            "EXACT_AGREEMENT",
            f"{hs1_checks}/{hs1_checks} hg38->hs1 checks byte-exact across multi-contig gaps/inversions/paralogs + ADR-0008 verify-receipt verified.",
        )
    )

    # 1c. Multi-chain paralog overlaps, unmapped policies, contig mismatch, and unsupported enum fail-closed
    p_hi = run_mw(
        mw,
        "moonwater.bed-liftover",
        {"multipleMatchPolicy": "highest_chain_score"},
        input_ports={"chains": files["hg19_to_hg38.chain"], "intervals": files["hg19_paralog.bed"]},
    )
    _, ref_par = reference_liftover(
        fx["hg19_to_hg38.chain"], fx["hg19_paralog.bed"], multiple_match_policy="highest_chain_score"
    )
    assert p_hi.returncode == 0 and p_hi.stdout.decode("utf-8") == ref_par
    assert "chr17\t4060\t4200\tparalog_score_tie" in ref_par
    assert "chr22_lo_cid\t2510\t2650\tequal_score_cid_tie" in ref_par

    p_ambig = run_mw(
        mw,
        "moonwater.bed-liftover",
        {"multipleMatchPolicy": "reject_ambiguous"},
        input_ports={"chains": files["hg19_to_hg38.chain"], "intervals": files["hg19_paralog.bed"]},
    )
    assert p_ambig.returncode == 2 and p_ambig.stdout == b""

    p_drop = run_mw(
        mw,
        "moonwater.bed-liftover",
        {"unmappedPolicy": "drop"},
        input_ports={"chains": files["hg19_to_hg38.chain"], "intervals": files["hg19_unmapped.bed"]},
    )
    assert p_drop.returncode == 0 and p_drop.stdout.decode("utf-8").count("\n") == 1

    p_rej = run_mw(
        mw,
        "moonwater.bed-liftover",
        {"unmappedPolicy": "reject"},
        input_ports={"chains": files["hg19_to_hg38.chain"], "intervals": files["hg19_unmapped.bed"]},
    )
    assert p_rej.returncode == 2 and p_rej.stdout == b""

    p_mm = run_mw(
        mw,
        "moonwater.bed-liftover",
        {"chromMismatchPolicy": "reject"},
        input_ports={"chains": files["hg19_to_hg38.chain"], "intervals": files["ensembl_mismatch.bed"]},
    )
    assert p_mm.returncode == 2 and p_mm.stdout == b""

    # Verify schema honesty: invalid enum `first_chain` rejected fail-closed (exit code 3)
    p_bad_enum = run_mw(
        mw,
        "moonwater.bed-liftover",
        {"multipleMatchPolicy": "first_chain"},
        input_ports={"chains": files["hg19_to_hg38.chain"], "intervals": files["hg19_paralog.bed"]},
    )
    assert p_bad_enum.returncode == 3

    cases.append(
        BurnInCase(
            "s1-liftover-policies-fail-closed",
            "suite-1-liftover",
            "intervals",
            "moonwater.bed-liftover@1.0.0",
            "policy matrix (contract enums)",
            "FAIL_CLOSED_VERIFIED",
            "Verified highest_chain_score (plus equal-score lower-cid tie-break), reject_ambiguous (rc=2, 0 B), unmappedPolicy drop/reject, chromMismatchPolicy=reject (chr1 vs 1, rc=2), and unsupported enum first_chain rejected (rc=3; contract exposes highest_chain_score|reject_ambiguous).",
        )
    )

    # 1d. Optional live UCSC liftOver cross-check
    if ext_tools["liftOver"]["available"]:
        mapped_p = work / "ucsc_mapped.bed"
        unmap_p = work / "ucsc_unmapped.bed"
        lo = run_cmd(
            [
                "liftOver",
                "-minMatch=0.95",
                str(files["hg19_core.bed"]),
                str(files["hg19_to_hg38.chain"]),
                str(mapped_p),
                str(unmap_p),
            ]
        )
        assert lo.returncode == 0, lo.stderr.decode()
        assert mapped_p.read_text(encoding="utf-8") == def_out
        cases.append(
            BurnInCase(
                "s1-liftover-live-ucsc",
                "suite-1-liftover",
                "intervals",
                "moonwater.bed-liftover@1.0.0",
                "live liftOver -minMatch=0.95",
                "EXACT_AGREEMENT",
                "Byte-exact match against live UCSC liftOver binary on hg19_core.bed.",
            )
        )

    # 1e. Optional fetched public chain files
    if public_dir is not None:
        for fname in ("hg19ToHg38.over.chain", "hg38ToHs1.over.chain"):
            cand = public_dir / fname
            if cand.is_file():
                probe_bed = work / f"pub_probe_{fname}.bed"
                probe_bed.write_text("chr1\t1000000\t1001000\tpub_probe\t100\t+\n", encoding="utf-8")
                proc = run_mw(
                    mw,
                    "moonwater.bed-liftover",
                    {"minMatch": "0.95"},
                    input_ports={"chains": cand, "intervals": probe_bed},
                )
                assert proc.returncode == 0, proc.stderr.decode()
                pub_checks.append(
                    {"file": fname, "tool": "moonwater.bed-liftover", "status": "passed"}
                )

    return cases, pub_checks


# ---------------------------------------------------------------------------
# Suite 2: Multi-Sample Cohort BCFv2.2 (vcf-to-bcf & bcf-to-vcf)
# ---------------------------------------------------------------------------


def _float_close(a: str, b: str) -> bool:
    if a == b:
        return True
    try:
        fa = float(a)
        fb = float(b)
    except ValueError:
        return False
    if fa == 0.0 and fb == 0.0:
        return True
    denom = max(abs(fa), abs(fb), 1e-6)
    return abs(fa - fb) / denom <= 1e-5


def _parse_vcf_records(text: str) -> tuple[list[str], list[list[str]]]:
    headers: list[str] = []
    recs: list[list[str]] = []
    for line in text.splitlines():
        if not line or line.startswith("##bcftools_"):
            continue
        if line.startswith("#"):
            headers.append(line)
        else:
            recs.append(line.split("\t"))
    return headers, recs


def compare_vcf_records(actual_text: str, expected_text: str, label: str) -> int:
    _, act = _parse_vcf_records(actual_text)
    _, exp = _parse_vcf_records(expected_text)
    if len(act) != len(exp):
        raise AssertionError(f"[{label}] record count mismatch: {len(act)} != {len(exp)}")
    for idx, (ar, er) in enumerate(zip(act, exp), start=1):
        if len(ar) != len(er):
            raise AssertionError(f"[{label}] rec #{idx} column count mismatch: {len(ar)} != {len(er)}")
        for col in (0, 1, 2, 3, 4, 6):
            if ar[col] != er[col]:
                raise AssertionError(f"[{label}] rec #{idx} col {col}: {ar[col]!r} != {er[col]!r}")
        if not _float_close(ar[5], er[5]):
            raise AssertionError(f"[{label}] rec #{idx} QUAL: {ar[5]!r} != {er[5]!r}")
        a_info = ar[7].split(";") if ar[7] != "." else []
        e_info = er[7].split(";") if er[7] != "." else []
        if len(a_info) != len(e_info):
            raise AssertionError(f"[{label}] rec #{idx} INFO: {ar[7]!r} != {er[7]!r}")
        for ai, ei in zip(a_info, e_info):
            if ai == ei:
                continue
            ak, _, av = ai.partition("=")
            ek, _, ev = ei.partition("=")
            if ak != ek:
                raise AssertionError(f"[{label}] rec #{idx} INFO key: {ai!r} != {ei!r}")
            a_vals = av.split(",")
            e_vals = ev.split(",")
            if len(a_vals) != len(e_vals) or not all(
                _float_close(x, y) for x, y in zip(a_vals, e_vals)
            ):
                raise AssertionError(f"[{label}] rec #{idx} INFO val: {ai!r} != {ei!r}")
        if len(ar) > 8:
            if ar[8] != er[8]:
                raise AssertionError(f"[{label}] rec #{idx} FORMAT: {ar[8]!r} != {er[8]!r}")
            for si, (asamp, esamp) in enumerate(zip(ar[9:], er[9:])):
                af = asamp.split(":")
                ef = esamp.split(":")
                if len(af) != len(ef):
                    raise AssertionError(f"[{label}] rec #{idx} s{si}: {asamp!r} != {esamp!r}")
                for a_tok, e_tok in zip(af, ef):
                    if a_tok == e_tok:
                        continue
                    a_sub = a_tok.split(",")
                    e_sub = e_tok.split(",")
                    if len(a_sub) != len(e_sub) or not all(
                        _float_close(x, y) for x, y in zip(a_sub, e_sub)
                    ):
                        raise AssertionError(f"[{label}] rec #{idx} s{si}: {asamp!r} != {esamp!r}")
    return len(act)


def build_cohort_vcf_24_samples(*, n_samples: int = 24, n_records: int = 160, seed: int = 20261220) -> str:
    """Deterministic zero-PHI 24-sample cohort VCF exercising all BCFv2.2 types & widths."""
    rng = random.Random(seed)
    contigs = [
        ("chr1", 248956422),
        ("chr7", 159345973),
        ("chr17", 83257441),
        ("chr22", 50818468),
        ("chrX", 156040895),
        ("chrY", 57227415),
    ]
    lines = [
        "##fileformat=VCFv4.2",
        "##source=MoonwaterV150CohortBurnIn",
        '##FILTER=<ID=LowQual,Description="Low variant quality">',
        '##FILTER=<ID=StrandBias,Description="Strand bias">',
        '##FILTER=<ID=PanelGap,Description="Low panel depth">',
        '##INFO=<ID=DP,Number=1,Type=Integer,Description="Cohort total depth">',
        '##INFO=<ID=AN,Number=1,Type=Integer,Description="Total allele count">',
        '##INFO=<ID=AC,Number=A,Type=Integer,Description="Alt allele count">',
        '##INFO=<ID=AF,Number=A,Type=Float,Description="Alt allele frequency">',
        '##INFO=<ID=SOMATIC,Number=0,Type=Flag,Description="Somatic flag">',
        '##INFO=<ID=MULTIALLELIC,Number=0,Type=Flag,Description="Multiallelic marker">',
        '##INFO=<ID=GENE,Number=1,Type=String,Description="Target gene">',
        '##INFO=<ID=NOTES,Number=.,Type=String,Description="Free text annotations">',
        '##INFO=<ID=CH,Number=1,Type=Character,Description="Single character code">',
        '##INFO=<ID=NEG,Number=.,Type=Integer,Description="Int8/Int16/Int32 boundaries">',
        '##INFO=<ID=QVEC,Number=.,Type=Float,Description="Float32 vector with missing">',
        '##INFO=<ID=SVTYPE,Number=1,Type=String,Description="SV type">',
        '##INFO=<ID=END,Number=1,Type=Integer,Description="SV end position">',
        '##INFO=<ID=SVLEN,Number=1,Type=Integer,Description="SV length">',
        '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">',
        '##FORMAT=<ID=DP,Number=1,Type=Integer,Description="Sample depth">',
        '##FORMAT=<ID=GQ,Number=1,Type=Integer,Description="Genotype quality">',
        '##FORMAT=<ID=AD,Number=R,Type=Integer,Description="Allelic depths">',
        '##FORMAT=<ID=PL,Number=G,Type=Integer,Description="Phred genotype likelihoods">',
        '##FORMAT=<ID=GL,Number=G,Type=Float,Description="Float32 genotype likelihoods">',
        '##FORMAT=<ID=FT,Number=1,Type=String,Description="Sample filter">',
    ]
    for cname, clen in contigs:
        lines.append(f"##contig=<ID={cname},length={clen}>")
    samples = [f"COHORT_S{i + 1:02d}" for i in range(n_samples)]
    lines.append("#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\t" + "\t".join(samples))

    bases = "ACGT"
    genes = ("SYN_BRCA1", "SYN_TP53", "SYN_EGFR", "SYN_BCR", "SYN_KRAS", "SYN_MLH1")
    chrom_pos = {c: 1000 for c, _ in contigs}

    def pick_ad(n_alleles: int, idx: int) -> str:
        # Cycle through Int8, Int16, Int32 ranges and missing values
        vals: list[str] = []
        for a in range(n_alleles):
            sel = (idx + a) % 10
            if sel == 0:
                vals.append(".")
            elif sel == 1:
                vals.append("0")
            elif sel == 2:
                vals.append(str(rng.randint(1, 120)))  # Int8
            elif sel == 3:
                vals.append(str(rng.randint(200, 12000)))  # Int16
            elif sel == 4:
                vals.append(str(rng.randint(40000, 250000)))  # Int32
            else:
                vals.append(str(rng.randint(1, 90)))
        return ",".join(vals)

    def pick_pl(ploidy: int, n_alt: int, idx: int) -> str:
        if n_alt == 0:
            return "."
        n_g = 2 if (ploidy == 1 and n_alt == 1) else (3 if ploidy == 2 and n_alt == 1 else (6 if n_alt >= 2 else 3))
        if idx % 13 == 0:
            # Force variable-length shorter PL vector (triggers BCFv2.2 vector-end padding)
            return "0,25"
        if idx % 17 == 0:
            return "."
        vals: list[str] = []
        for g in range(n_g):
            if g == 0:
                vals.append("0")
            elif (idx + g) % 9 == 0:
                vals.append(".")
            elif (idx + g) % 7 == 0:
                vals.append(str(rng.randint(40000, 90000)))  # Int32
            elif (idx + g) % 5 == 0:
                vals.append(str(rng.randint(250, 20000)))  # Int16
            else:
                vals.append(str(rng.randint(5, 125)))  # Int8
        return ",".join(vals)

    def pick_gl(ploidy: int, n_alt: int, idx: int) -> str:
        if n_alt == 0 or idx % 11 == 0:
            return "."
        n_g = 2 if (ploidy == 1 and n_alt == 1) else (3 if ploidy == 2 and n_alt == 1 else (6 if n_alt >= 2 else 3))
        vals = ["0" if g == 0 else ("." if (idx + g) % 8 == 0 else f"{-rng.uniform(0.1, 45.0):.3f}") for g in range(n_g)]
        return ",".join(vals)

    for rec_i in range(n_records):
        chrom, _ = contigs[rec_i % len(contigs)]
        pos = chrom_pos[chrom] + rng.randint(20, 120)
        chrom_pos[chrom] = pos
        vid = f"cohort_v_{rec_i + 1:04d}"
        is_sex_haploid = chrom in ("chrX", "chrY")

        kind = rec_i % 12
        info_parts: list[str] = [f"DP={rng.randint(150, 50000)}", f"AN={n_samples * 2}"]
        qual = "." if rec_i % 9 == 0 else ("0" if rec_i % 15 == 0 else f"{rng.uniform(15.0, 240.0):.2f}")
        flt = ("PASS", "PASS", "LowQual", "LowQual;StrandBias", ".", "PanelGap")[rec_i % 6]

        if kind == 9:
            ref = "A"
            alt = "<DEL>"
            end_pos = pos + 450
            info_parts.extend([f"SVTYPE=DEL", f"END={end_pos}", "SVLEN=-450", "SOMATIC"])
            n_alt = 1
        elif kind == 10:
            ref = "G"
            alt = "<DUP>"
            end_pos = pos + 1200
            info_parts.extend([f"SVTYPE=DUP", f"END={end_pos}", "SVLEN=1200"])
            n_alt = 1
        elif kind == 11:
            ref = "C"
            alt = "<INV>"
            end_pos = pos + 800
            info_parts.extend([f"SVTYPE=INV", f"END={end_pos}", "SVLEN=800", "SOMATIC"])
            n_alt = 1
        elif kind in (6, 7):
            # Multi-allelic indel (triggers variable-length AD/PL/GL + MULTIALLELIC flag)
            ref = "AT"
            alt = "A,ATT" if kind == 6 else "A,ATT,ATG"
            n_alt = len(alt.split(","))
            info_parts.append("MULTIALLELIC")
            info_parts.append("AC=" + ",".join(str(rng.randint(1, 20)) for _ in range(n_alt)))
            info_parts.append("AF=" + ",".join(f"{rng.uniform(0.01, 0.45):.4f}" for _ in range(n_alt)))
        elif kind == 8:
            # Multi-allelic SNP + Int8/Int16/Int32 NEG + Float32 QVEC + String vector
            ref = "C"
            alt = "T,G"
            n_alt = 2
            info_parts.extend(
                [
                    "AC=5,2",
                    "AF=0.1042,.",
                    "MULTIALLELIC",
                    f"GENE={genes[rec_i % len(genes)]}",
                    "NOTES=exon1,hotspot",
                    "CH=Z",
                    "NEG=-120,-1,0,127,-32000,32000,-100000,100000,.",
                    "QVEC=0.25,.,-12.5,1024.75",
                ]
            )
        else:
            ref = bases[rec_i % 4]
            alt = bases[(rec_i + 1) % 4]
            n_alt = 1
            if rec_i % 3 == 0:
                info_parts.append("SOMATIC")
            info_parts.extend(
                [
                    f"AC={rng.randint(1, 40)}",
                    f"AF={rng.uniform(0.005, 0.99):.4f}",
                    f"GENE={genes[rec_i % len(genes)]}",
                ]
            )
            if rec_i % 5 == 0:
                info_parts.append("NEG=-128,-127,127,128,-32768,32768")

        fmt = "GT:DP:GQ:AD:PL:GL:FT"
        sample_fields: list[str] = []
        for s_i in range(n_samples):
            if is_sex_haploid and s_i % 2 == 0:
                ploidy = 1
                gt = (".", "0", "1", "2" if n_alt >= 2 else "1")[(rec_i + s_i) % 4]
            elif (rec_i + s_i) % 19 == 0:
                ploidy = 2
                gt = "./." if s_i % 2 == 0 else ".|."
            elif (rec_i + s_i) % 23 == 0:
                ploidy = 2
                gt = "0|." if s_i % 2 == 0 else ".|1"
            elif (rec_i + s_i) % 29 == 0 and n_alt >= 2:
                ploidy = 2
                gt = "1|2"
            else:
                ploidy = 2
                sep = "|" if (rec_i + s_i) % 2 == 0 else "/"
                a0 = (rec_i + s_i) % (n_alt + 1)
                a1 = (rec_i + s_i + 1) % (n_alt + 1)
                gt = f"{a0}{sep}{a1}"

            dp_s = "." if (rec_i + s_i) % 16 == 0 else str(rng.randint(0, 60000) if s_i % 7 == 0 else rng.randint(5, 120))
            gq_s = "." if (rec_i + s_i) % 14 == 0 else str(rng.randint(0, 99))
            ad_s = pick_ad(1 + n_alt, rec_i * 7 + s_i)
            pl_s = pick_pl(ploidy, n_alt, rec_i * 11 + s_i)
            gl_s = pick_gl(ploidy, n_alt, rec_i * 13 + s_i)
            ft_s = ("PASS", ".", "LOW_DP", "FAIL")[(rec_i + s_i) % 4]
            sample_fields.append(":".join([gt, dp_s, gq_s, ad_s, pl_s, gl_s, ft_s]))

        lines.append("\t".join([chrom, str(pos), vid, ref, alt, qual, flt, ";".join(info_parts), fmt, *sample_fields]))

    return "\n".join(lines) + "\n"


def run_suite_2_bcf(
    mw: Path, work: Path, ext_tools: dict[str, dict[str, Any]], public_dir: Path | None
) -> tuple[list[BurnInCase], list[dict[str, Any]]]:
    cases: list[BurnInCase] = []
    pub_checks: list[dict[str, Any]] = []

    cohort_vcf_text = build_cohort_vcf_24_samples(n_samples=24, n_records=160)
    vcf_path = work / "cohort_24s.vcf"
    vcf_path.write_text(cohort_vcf_text, encoding="utf-8")

    bcf_t1 = work / "cohort_t1.bcf"
    bcf_t4 = work / "cohort_t4.bcf"
    rec_v2b = work / "v2b_receipt.json"
    p_v2b_1 = run_mw(mw, "moonwater.vcf-to-bcf", {"compressionLevel": 6}, input_path=vcf_path, output_path=bcf_t1, receipt_path=rec_v2b, threads=1)
    p_v2b_4 = run_mw(mw, "moonwater.vcf-to-bcf", {"compressionLevel": 6}, input_path=vcf_path, output_path=bcf_t4, threads=4)
    assert p_v2b_1.returncode == 0, p_v2b_1.stderr.decode()
    assert p_v2b_4.returncode == 0, p_v2b_4.stderr.decode()

    bcf_bytes = bcf_t1.read_bytes()
    assert bcf_bytes == bcf_t4.read_bytes(), "vcf-to-bcf 1T != 4T BGZF bytes"
    bcf_raw, bcf_blocks, bcf_eof = parse_bgzf_blocks(bcf_bytes)
    assert bcf_eof, "vcf-to-bcf output missing canonical 28-byte BGZF EOF marker"
    assert bcf_raw[:5] == b"BCF\x02\x02", f"expected BCFv2.2 magic, got {bcf_raw[:5]!r}"
    assert bcf_blocks >= 2, f"expected multi-block BGZF (>=2 data blocks), got {bcf_blocks}"
    # Verify vector-end padding bytes actually appeared in the multi-sample cohort BCF payload
    assert BCF_INT8_EOV in bcf_raw or BCF_INT16_EOV in bcf_raw or BCF_INT32_EOV in bcf_raw
    verify_receipt(mw, rec_v2b, input_path=vcf_path, output_path=bcf_t1, threads=4)

    vcf_rt_t1 = work / "cohort_rt_t1.vcf"
    vcf_rt_t4 = work / "cohort_rt_t4.vcf"
    rec_b2v = work / "b2v_receipt.json"
    p_b2v_1 = run_mw(
        mw,
        "moonwater.bcf-to-vcf",
        {"requireBgzfEof": True, "stripIdxAttributes": True},
        input_path=bcf_t1,
        output_path=vcf_rt_t1,
        receipt_path=rec_b2v,
        threads=1,
    )
    p_b2v_4 = run_mw(
        mw,
        "moonwater.bcf-to-vcf",
        {"requireBgzfEof": True, "stripIdxAttributes": True},
        input_path=bcf_t1,
        output_path=vcf_rt_t4,
        threads=4,
    )
    assert p_b2v_1.returncode == 0, p_b2v_1.stderr.decode()
    assert p_b2v_4.returncode == 0, p_b2v_4.stderr.decode()
    assert vcf_rt_t1.read_bytes() == vcf_rt_t4.read_bytes(), "bcf-to-vcf 1T != 4T output bytes"
    n_recs = compare_vcf_records(vcf_rt_t1.read_text(encoding="utf-8"), cohort_vcf_text, "cohort24-rt")
    verify_receipt(mw, rec_b2v, input_path=bcf_t1, output_path=vcf_rt_t1, threads=4)

    cases.append(
        BurnInCase(
            "s2-bcf-24sample-roundtrip-and-bgzf",
            "suite-2-bcf",
            "variants",
            "moonwater.vcf-to-bcf@1.0.0 + bcf-to-vcf@1.0.0",
            "exact round-trip + ADR-0008 + 1T==4T",
            "EXACT_AGREEMENT",
            f"24-sample {n_recs}-record cohort (phased/haploid/missing GT, AD/PL/GL vectors, Int8/Int16/Int32/Float32, Flag/String INFO, <DEL>/<DUP>/<INV>, multi-allelic indels) round-tripped cleanly across {bcf_blocks} BGZF blocks; 1T==4T SHA-256 ({sha256_bytes(bcf_bytes)[:12]}); both receipts verified under --threads 4.",
        )
    )

    # Fail-closed error checks
    bad_b2v = run_mw(mw, "moonwater.bcf-to-vcf", {}, input_path=vcf_path)
    assert bad_b2v.returncode == 2
    undecl = work / "undecl.vcf"
    undecl.write_text(
        "##fileformat=VCFv4.2\n##contig=<ID=chr1,length=1000>\n"
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        "chrUnknown\t10\t.\tA\tG\t30\tPASS\t.\n",
        encoding="utf-8",
    )
    bad_v2b = run_mw(mw, "moonwater.vcf-to-bcf", {}, input_path=undecl)
    assert bad_v2b.returncode == 2
    cases.append(
        BurnInCase(
            "s2-bcf-fail-closed-guardrails",
            "suite-2-bcf",
            "variants",
            "moonwater.bcf-to-vcf / vcf-to-bcf",
            "fail-closed exit code 2",
            "FAIL_CLOSED_VERIFIED",
            "bcf-to-vcf rejected plain-text VCF (rc=2); vcf-to-bcf rejected undeclared contig (rc=2).",
        )
    )

    # Optional live bcftools cross-check
    if ext_tools["bcftools"]["available"]:
        ref_bcf = run_cmd(["bcftools", "view", "-Ob", "--no-version", str(vcf_path)])
        assert ref_bcf.returncode == 0, ref_bcf.stderr.decode()
        ref_bcf_p = work / "bcftools_ref.bcf"
        ref_bcf_p.write_bytes(ref_bcf.stdout)
        ref_vcf = run_cmd(["bcftools", "view", "-Ov", "--no-version", str(ref_bcf_p)])
        assert ref_vcf.returncode == 0, ref_vcf.stderr.decode()
        mw_from_bt = run_mw(mw, "moonwater.bcf-to-vcf", {}, input_path=ref_bcf_p)
        assert mw_from_bt.returncode == 0, mw_from_bt.stderr.decode()
        compare_vcf_records(mw_from_bt.stdout.decode("utf-8"), ref_vcf.stdout.decode("utf-8"), "bt->mw")
        bt_from_mw = run_cmd(["bcftools", "view", "-Ov", "--no-version", str(bcf_t1)])
        assert bt_from_mw.returncode == 0, bt_from_mw.stderr.decode()
        compare_vcf_records(bt_from_mw.stdout.decode("utf-8"), ref_vcf.stdout.decode("utf-8"), "mw->bt")
        cases.append(
            BurnInCase(
                "s2-bcf-live-bcftools-parity",
                "suite-2-bcf",
                "variants",
                "moonwater.bcf-to-vcf / vcf-to-bcf",
                "live bcftools view -Ob / -Ov",
                "EXACT_AGREEMENT",
                f"Bidirectional parity verified against live bcftools across all 24 samples and {n_recs} records.",
            )
        )

    if public_dir is not None:
        cand = public_dir / "1000g_grch38_chr22_cohort.bcf"
        if cand.is_file():
            out_v = work / "pub_1000g.vcf"
            p = run_mw(mw, "moonwater.bcf-to-vcf", {}, input_path=cand, output_path=out_v)
            assert p.returncode == 0, p.stderr.decode()
            pub_checks.append(
                {"file": cand.name, "tool": "moonwater.bcf-to-vcf", "status": "passed"}
            )

    return cases, pub_checks


# ---------------------------------------------------------------------------
# Suite 3: ctDNA / Deep Panel UMI (seq-trim UMI + bam-umi-stats)
# ---------------------------------------------------------------------------


def _mott_trim_len(qual_str: str, phred_offset: int, threshold: int) -> int:
    running = 0
    max_sum = 0
    cut_len = len(qual_str)
    for idx in range(len(qual_str) - 1, -1, -1):
        q = ord(qual_str[idx]) - phred_offset
        running += threshold - q
        if running > max_sum:
            max_sum = running
            cut_len = idx
    return cut_len


def _exact_adapter_cut(seq: str, adapter: str, min_overlap: int) -> int:
    su = seq.upper()
    au = adapter.upper()
    n, m = len(su), len(au)
    if n >= m:
        pos = su.find(au)
        if pos != -1:
            return pos
    for ov in range(min(n, m - 1), min_overlap - 1, -1):
        if su.endswith(au[:ov]):
            return n - ov
    return n


def reference_seq_trim_umi(
    fastq_text: str,
    *,
    phred_offset: int = 33,
    umi_length: int = 0,
    umi_skip: int = 0,
    umi_read_end: str = "5prime",
    umi_header_separator: str = "_",
    adapter_3_prime: str | None = None,
    adapter_min_overlap: int = 5,
    quality_trim_mode: str = "none",
    quality_threshold: int = 20,
    min_length: int = 1,
) -> str:
    lines = fastq_text.splitlines()
    out: list[str] = []
    for i in range(0, len(lines), 4):
        header = lines[i][1:]
        seq = lines[i + 1]
        qual = lines[i + 3]
        n = len(seq)
        if umi_length > 0:
            consumed = umi_length + umi_skip
            if n < consumed:
                continue
            if umi_read_end == "5prime":
                umi = seq[:umi_length]
                body_lo, body_hi = consumed, n
            else:
                umi = seq[n - umi_length :]
                body_lo, body_hi = 0, n - consumed
            split = len(header)
            for idx, ch in enumerate(header):
                if ch in (" ", "\t"):
                    split = idx
                    break
            header = f"{header[:split]}{umi_header_separator}{umi}{header[split:]}"
            seq = seq[body_lo:body_hi]
            qual = qual[body_lo:body_hi]
        if adapter_3_prime and seq:
            cut = _exact_adapter_cut(seq, adapter_3_prime, adapter_min_overlap)
            seq, qual = seq[:cut], qual[:cut]
        if quality_trim_mode == "mott" and seq:
            cut = _mott_trim_len(qual, phred_offset, quality_threshold)
            seq, qual = seq[:cut], qual[:cut]
        if len(seq) >= min_length:
            out.append(f"@{header}\n{seq}\n+\n{qual}\n")
    return "".join(out)


def _format_ratio_6dp(num: int, den: int) -> str:
    scaled = Fraction(num * 1_000_000, den)
    q = int(scaled)
    rem = scaled - q
    if rem > Fraction(1, 2) or (rem == Fraction(1, 2) and (q & 1) == 1):
        q += 1
    return f"{q // 1_000_000}.{q % 1_000_000:06d}"


def _classify_duplex(tag: str) -> tuple[int, str, int] | None:
    if len(tag) >= 3 and tag[-2] == "/" and tag[-1] in ("A", "B"):
        return (0, tag[:-2], 1 if tag[-1] == "A" else 2)
    if tag.count("-") == 1:
        u1, u2 = tag.split("-", 1)
        if u1 and u2 and u1 != u2:
            return (1, f"{u1}-{u2}", 1) if u1 < u2 else (1, f"{u2}-{u1}", 2)
    return None


def oracle_umi_stats(
    sam_lines: list[str],
    *,
    umi_tag: str = "RX",
    group_by: str = "tag_only",
    primary_only: bool = True,
    exclude_unmapped: bool = False,
    min_mapq: int = 0,
    bgzf_eof_present: bool = True,
) -> dict[str, Any]:
    total = eligible = skipped = tagged = untagged = 0
    families: Counter[tuple[str, int, bool, str]] = Counter()
    duplex: dict[tuple[str, int, int, str], int] = defaultdict(int)

    for line in sam_lines:
        if not line or line.startswith("@"):
            continue
        fields = line.split("\t")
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
        dup = _classify_duplex(val)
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
        mean_s = _format_ratio_6dp(tagged, distinct)
        if distinct % 2 == 1:
            med_s = f"{sizes[distinct // 2]}.000000"
        else:
            s2 = sizes[distinct // 2 - 1] + sizes[distinct // 2]
            med_s = f"{s2 // 2}.000000" if s2 % 2 == 0 else f"{s2 // 2}.500000"
        sing_r = _format_ratio_6dp(singletons, distinct)
    return {
        "bgzfEofPresent": bgzf_eof_present,
        "distinctFamilies": distinct,
        "duplexFamilies": duplex_cnt,
        "duplicationRate": _format_ratio_6dp(tagged - distinct, tagged) if tagged > 0 else None,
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
        "taggedRate": _format_ratio_6dp(tagged, eligible) if eligible > 0 else None,
        "taggedRecords": tagged,
        "totalRecords": total,
        "untaggedRecords": untagged,
    }


def build_umi_panel_sam_500_reads(seed: int = 20261221) -> list[str]:
    """Synthesize exactly 500 ctDNA/amplicon reads across multi-block BGZF payload."""
    rng = random.Random(seed)
    sam_lines = [
        "@HD\tVN:1.6\tSO:coordinate",
        "@SQ\tSN:chr1\tLN:500000",
        "@SQ\tSN:chr7\tLN:500000",
        "@SQ\tSN:chr17\tLN:500000",
        "@RG\tID:CTDNA1\tSM:SYN_CTDNA_01\tLB:DUPLEX_PANEL",
    ]
    bases = "ACGT"
    seq_150_pool = ["".join(rng.choice(bases) for _ in range(150)) for _ in range(20)]
    qual_150 = "I" * 150
    reads: list[str] = []

    def add_read(
        qname: str,
        flag: int,
        chrom: str,
        pos: int,
        mapq: int,
        rx: str | None = None,
        mi: str | None = None,
    ) -> None:
        cigar = "*" if (flag & 4) else "150M"
        rname = "*" if (flag & 4) else chrom
        rpos = 0 if (flag & 4) else pos
        seq = seq_150_pool[len(reads) % len(seq_150_pool)]
        tags = ["RG:Z:CTDNA1"]
        if rx is not None:
            tags.append(f"RX:Z:{rx}")
        if mi is not None:
            tags.append(f"MI:Z:{mi}")
        reads.append(
            f"{qname}\t{flag}\t{rname}\t{rpos}\t{mapq}\t{cigar}\t*\t0\t0\t{seq}\t{qual_150}\t" + "\t".join(tags)
        )

    # 1. Duplex MI/A + MI/B & RX <u1>-<u2>/<u2>-<u1> paired families (240 reads total: 15 pairs x 16 reads/pair)
    duplex_pairs = [
        ("chr7", 55249001, "ACGTAC", "TGCATG"),
        ("chr7", 55249051, "CCGTTA", "AATTGG"),
        ("chr17", 7577101, "GGATCA", "CTAGTC"),
        ("chr17", 7577201, "ATCGAT", "GCTAGC"),
        ("chr1", 120001, "TTGACC", "CAGTCA"),
    ]
    for d_idx in range(15):
        chrom, base_pos, u1, u2 = duplex_pairs[d_idx % len(duplex_pairs)]
        pos = base_pos + (d_idx // 5) * 10
        stem = f"DUP{d_idx + 1:03d}"
        # 8 reads on /A strand (2 primary + 6 PCR dup 0x400)
        for k in range(8):
            fl = 0 if k < 2 else 1024
            add_read(f"dup_{d_idx}_A_{k}", fl, chrom, pos, 60, rx=f"{u1}-{u2}", mi=f"{stem}/A")
        # 8 reads on /B strand (reverse strand, 2 primary + 6 PCR dup 0x400)
        for k in range(8):
            fl = 16 if k < 2 else 1040
            add_read(f"dup_{d_idx}_B_{k}", fl, chrom, pos, 60, rx=f"{u2}-{u1}", mi=f"{stem}/B")

    # 2. Simplex families + palindromic non-duplex <u1>-<u1> (120 reads: 20 families x 6 reads)
    for s_idx in range(20):
        chrom = ("chr1", "chr7", "chr17")[s_idx % 3]
        pos = 20000 + s_idx * 100
        u = f"{bases[s_idx % 4]}{bases[(s_idx + 1) % 4]}ACGT"
        rx = f"{u}-{u}" if s_idx % 4 == 0 else f"{u}-NNNNAA"
        mi = f"SIM{s_idx + 1:03d}/A"
        for k in range(6):
            fl = 0 if k == 0 else 1024
            add_read(f"sim_{s_idx}_{k}", fl, chrom, pos, 40 if s_idx % 5 != 0 else 10, rx=rx, mi=mi)

    # 3. Singleton error tails (80 reads)
    for t_idx in range(80):
        u1 = "".join(bases[(t_idx // (4**p)) % 4] for p in range(4)) + "AG"
        u2 = "".join(bases[((t_idx + 17) // (4**p)) % 4] for p in range(4)) + "CT"
        add_read(f"sng_{t_idx:03d}", 0 if t_idx % 2 == 0 else 16, "chr1", 50000 + t_idx, 60, rx=f"{u1}-{u2}", mi=f"SNG{t_idx:03d}/A")

    # 4. Untagged reads (20 reads)
    for u_idx in range(20):
        add_read(f"untag_{u_idx:02d}", 0, "chr7", 80000 + u_idx, 60)

    # 5. Secondary (0x100), QC-fail (0x200), supplementary (0x800), unmapped (0x4), MAPQ=255 (40 reads)
    specials = [
        (0x100, "chr1", 90001, 60),
        (0x200, "chr1", 90002, 60),
        (0x800, "chr7", 90003, 60),
        (0x4, "*", 0, 0),
        (0, "chr17", 90005, 255),
    ]
    for f_idx in range(40):
        fl, ch, ps, mq = specials[f_idx % len(specials)]
        add_read(f"filt_{f_idx:02d}", fl, ch, ps, mq, rx="AAAAAC-TTTTTG", mi=f"FLT{f_idx:02d}/A")

    assert len(reads) == 500, f"expected 500 synthesized reads, got {len(reads)}"
    sam_lines.extend(reads)
    return sam_lines


def run_suite_3_umi(
    mw: Path, work: Path, ext_tools: dict[str, dict[str, Any]], public_dir: Path | None
) -> tuple[list[BurnInCase], list[dict[str, Any]]]:
    cases: list[BurnInCase] = []
    pub_checks: list[dict[str, Any]] = []

    # 3a. seq-trim inline 5' & 3' UMI extraction + spacer + adapter + Mott Q20 + 1T==4T + receipt
    rng = random.Random(20261222)
    bases = "ACGT"
    fq_lines: list[str] = []
    for i in range(120):
        if i % 20 == 0:
            # Too short for umiLength + umiSkip -> must be dropped
            seq = "ACGTAC"
        else:
            body_len = 48 + (i % 15)
            body = "".join(rng.choice(bases) for _ in range(body_len))
            if i % 5 == 0:
                body += "AGATCGGA"  # partial 3' adapter
            umi5 = "".join(rng.choice(bases) for _ in range(8))
            spacer = "AT"
            umi3 = "".join(rng.choice(bases) for _ in range(6))
            seq = f"{umi5}{spacer}{body}CGA{umi3}"
        qual = ("I" * max(0, len(seq) - 4)) + ("#" * min(4, len(seq)))
        desc = f" 1:N:0:ATCACG" if i % 2 == 0 else ""
        fq_lines.append(f"@CTDNA_{i:04d}{desc}\n{seq}\n+\n{qual}\n")
    fq_text = "".join(fq_lines)
    fq_path = work / "ctdna_umi.fq"
    fq_path.write_text(fq_text, encoding="utf-8")

    umi_configs = [
        (
            "5prime",
            {
                "phredOffset": 33,
                "umiLength": 8,
                "umiSkip": 2,
                "umiReadEnd": "5prime",
                "umiHeaderSeparator": "_",
                "adapter3Prime": "AGATCGGAAGAGC",
                "adapterMinOverlap": 6,
                "qualityTrimMode": "mott",
                "qualityThreshold": 20,
                "minLength": 12,
            },
        ),
        (
            "3prime",
            {
                "phredOffset": 33,
                "umiLength": 6,
                "umiSkip": 3,
                "umiReadEnd": "3prime",
                "umiHeaderSeparator": ":",
                "qualityTrimMode": "mott",
                "qualityThreshold": 20,
                "minLength": 12,
            },
        ),
    ]
    for label, cfg in umi_configs:
        out_t1 = work / f"umi_trim_{label}_t1.fq"
        out_t4 = work / f"umi_trim_{label}_t4.fq"
        rec_p = work / f"umi_trim_{label}_rec.json"
        p1 = run_mw(mw, "moonwater.seq-trim", cfg, input_path=fq_path, output_path=out_t1, receipt_path=rec_p, threads=1)
        p4 = run_mw(mw, "moonwater.seq-trim", cfg, input_path=fq_path, output_path=out_t4, threads=4)
        assert p1.returncode == 0, p1.stderr.decode()
        assert p4.returncode == 0, p4.stderr.decode()
        assert out_t1.read_bytes() == out_t4.read_bytes(), f"seq-trim UMI {label} 1T != 4T"
        expected = reference_seq_trim_umi(
            fq_text,
            phred_offset=cfg["phredOffset"],
            umi_length=cfg["umiLength"],
            umi_skip=cfg["umiSkip"],
            umi_read_end=cfg["umiReadEnd"],
            umi_header_separator=cfg["umiHeaderSeparator"],
            adapter_3_prime=cfg.get("adapter3Prime"),
            adapter_min_overlap=cfg.get("adapterMinOverlap", 5),
            quality_trim_mode=cfg["qualityTrimMode"],
            quality_threshold=cfg["qualityThreshold"],
            min_length=cfg["minLength"],
        )
        assert out_t1.read_text(encoding="utf-8") == expected, f"seq-trim UMI {label} mismatch"
        verify_receipt(mw, rec_p, input_path=fq_path, output_path=out_t1, threads=4)

    cases.append(
        BurnInCase(
            "s3-seq-trim-inline-umi-5p-3p",
            "suite-3-umi",
            "sequence",
            "moonwater.seq-trim@1.0.0",
            "independent Python UMI+Mott oracle + 1T==4T",
            "EXACT_AGREEMENT",
            "Exact byte-for-byte parity across 120 ctDNA reads for 5' (8bp+2bp skip, `_` sep, adapter+Mott Q20) and 3' (6bp+3bp skip, `:` sep, Mott Q20) inline UMI extraction + Casava description preservation + ADR-0008 receipts.",
        )
    )

    # 3b. Synthesized 500-read multi-block BGZF BAM -> bam-umi-stats
    sam_lines = build_umi_panel_sam_500_reads()
    bam_bytes, n_blocks = sam_lines_to_bgzf_bam(sam_lines)
    assert n_blocks >= 2, f"expected multi-block BGZF BAM (>=2 data blocks), got {n_blocks}"
    bam_path = work / "ctdna_panel_500.bam"
    bam_path.write_bytes(bam_bytes)

    umi_matrix = [
        {"umiTag": "RX", "groupBy": "tag_only", "primaryOnly": True, "excludeUnmapped": False, "minMapq": 0, "requireBgzfEof": True},
        {"umiTag": "RX", "groupBy": "coord_and_tag", "primaryOnly": True, "excludeUnmapped": True, "minMapq": 20, "requireBgzfEof": True},
        {"umiTag": "MI", "groupBy": "coord_and_tag", "primaryOnly": True, "excludeUnmapped": False, "minMapq": 0, "requireBgzfEof": True},
        {"umiTag": "auto", "groupBy": "coord_and_tag", "primaryOnly": False, "excludeUnmapped": True, "minMapq": 20, "requireBgzfEof": True},
    ]
    for idx, cfg in enumerate(umi_matrix):
        out_t1 = work / f"umi_stats_{idx}_t1.json"
        out_t4 = work / f"umi_stats_{idx}_t4.json"
        rec_p = work / f"umi_stats_{idx}_rec.json"
        p1 = run_mw(mw, "moonwater.bam-umi-stats", cfg, input_path=bam_path, output_path=out_t1, receipt_path=rec_p if idx == 1 else None, threads=1)
        p4 = run_mw(mw, "moonwater.bam-umi-stats", cfg, input_path=bam_path, output_path=out_t4, threads=4)
        assert p1.returncode == 0, p1.stderr.decode()
        assert p4.returncode == 0, p4.stderr.decode()
        assert out_t1.read_bytes() == out_t4.read_bytes(), f"bam-umi-stats cfg {idx} 1T != 4T"
        got = json.loads(out_t1.read_text(encoding="utf-8"))
        exp = oracle_umi_stats(
            sam_lines,
            umi_tag=cfg["umiTag"],
            group_by=cfg["groupBy"],
            primary_only=cfg["primaryOnly"],
            exclude_unmapped=cfg["excludeUnmapped"],
            min_mapq=cfg["minMapq"],
            bgzf_eof_present=True,
        )
        assert got == exp, f"bam-umi-stats mismatch cfg={cfg}:\nGOT: {got}\nEXP: {exp}"
        if idx == 1:
            assert got["duplexFamilies"] == 15
            verify_receipt(mw, rec_p, input_path=bam_path, output_path=out_t1, threads=4)

    cases.append(
        BurnInCase(
            "s3-bam-umi-stats-500-read-bgzf",
            "suite-3-umi",
            "alignments",
            "moonwater.bam-umi-stats@1.0.0",
            "independent Python UMI aggregator + 1T==4T",
            "EXACT_AGREEMENT",
            f"500-read pure-Python BGZF BAM ({n_blocks} blocks, canonical EOF) matched exact oracle across 4 RX/MI/auto + tag_only/coord_and_tag + flag/MAPQ configs (15 duplex /A+/B & RX pairs, simplex PCR duplicates retained, singletons, secondary/supp/QC-fail/unmapped filtered); 1T==4T & receipt verified.",
        )
    )

    if ext_tools["samtools"]["available"]:
        view = run_cmd(["samtools", "view", "-h", "--no-PG", str(bam_path)])
        assert view.returncode == 0, view.stderr.decode()
        assert view.stdout.decode("utf-8").splitlines() == sam_lines
        cases.append(
            BurnInCase(
                "s3-bam-umi-live-samtools-parse",
                "suite-3-umi",
                "alignments",
                "pure-Python BGZF BAM builder",
                "live samtools view -h",
                "EXACT_AGREEMENT",
                "Synthesized 500-read BGZF BAM decoded identically by live samtools/htslib.",
            )
        )

    if public_dir is not None:
        cand = public_dir / "public_umi_amplicon.bam"
        if cand.is_file():
            p = run_mw(mw, "moonwater.bam-umi-stats", {"umiTag": "auto"}, input_path=cand)
            assert p.returncode == 0, p.stderr.decode()
            pub_checks.append(
                {"file": cand.name, "tool": "moonwater.bam-umi-stats", "status": "passed"}
            )

    return cases, pub_checks


# ---------------------------------------------------------------------------
# Suite 4: Clinical Panel SV/BND Intervals (vcf-bed-intersect & vcf-stats)
# ---------------------------------------------------------------------------


def _parse_info_kv(info: str) -> dict[str, str]:
    out: dict[str, str] = {}
    if info == ".":
        return out
    for entry in info.split(";"):
        if "=" in entry:
            k, v = entry.split("=", 1)
            out[k] = v
    return out


def _parse_bnd_mate(alt: str) -> tuple[str, int] | None:
    bracket = "[" if "[" in alt else ("]" if "]" in alt else "")
    if not bracket:
        return None
    other = "]" if bracket == "[" else "["
    if other in alt:
        return None
    parts = alt.split(bracket)
    if len(parts) != 3:
        return None
    prefix, interior, suffix = parts
    if bool(prefix) == bool(suffix) or ":" not in interior:
        return None
    mate_chrom, pos_str = interior.rsplit(":", 1)
    if not mate_chrom or not pos_str.isdigit():
        return None
    pos = int(pos_str)
    return (mate_chrom, pos) if pos >= 1 else None


def _is_symbolic(alt: str) -> bool:
    return len(alt) >= 3 and alt.startswith("<") and alt.endswith(">")


def _overlaps_any(bed_intervals: list[tuple[str, int, int]], chrom: str, start: int, end: int) -> bool:
    return any(c == chrom and max(start, bs) < min(end, be) for c, bs, be in bed_intervals)


def oracle_vcf_bed_intersect_sv(
    vcf_text: str, bed_text: str, *, mode: str = "keep", use_sv_end: bool = False
) -> str:
    bed_ivs: list[tuple[str, int, int]] = []
    for line in bed_text.splitlines():
        if not line or line.startswith(("#", "track ", "track\t", "browser ", "browser\t")):
            continue
        cols = line.split("\t")
        bed_ivs.append((cols[0], int(cols[1]), int(cols[2])))

    out: list[str] = []
    for line in vcf_text.splitlines():
        if not line:
            continue
        if line.startswith("#"):
            out.append(line + "\n")
            continue
        cols = line.split("\t")
        chrom, pos, ref, alt_raw, info = cols[0], int(cols[1]), cols[3], cols[4], cols[7]
        v_start = pos - 1
        default_end = v_start + len(ref)
        if not use_sv_end:
            hit = _overlaps_any(bed_ivs, chrom, v_start, default_end)
        else:
            kv = _parse_info_kv(info)
            alts = [] if alt_raw == "." else alt_raw.split(",")
            any_sym = any(_is_symbolic(a) for a in alts)
            mates = [m for a in alts if (m := _parse_bnd_mate(a)) is not None]
            has_svtype = bool(kv.get("SVTYPE")) and kv.get("SVTYPE") != "."
            local_end = default_end
            if any_sym or (has_svtype and not mates):
                end_s = kv.get("END", "")
                if end_s.isdigit() and int(end_s) >= pos:
                    local_end = int(end_s)
            hit = _overlaps_any(bed_ivs, chrom, v_start, local_end)
            for mc, mp in mates:
                hit = hit or _overlaps_any(bed_ivs, mc, mp - 1, mp)
        if (hit if mode == "keep" else not hit):
            out.append(line + "\n")
    return "".join(out)


def oracle_sv_stats(vcf_text: str) -> tuple[int, dict[str, int]]:
    bnd_count = 0
    sv_counts: Counter[str] = Counter()
    for line in vcf_text.splitlines():
        if not line or line.startswith("#"):
            continue
        cols = line.split("\t")
        alt_raw, info = cols[4], cols[7]
        kv = _parse_info_kv(info)
        info_sv = kv.get("SVTYPE")
        if info_sv == ".":
            info_sv = None
        alts = [] if alt_raw == "." else alt_raw.split(",")
        has_bnd = any(_parse_bnd_mate(a) is not None for a in alts)
        syms: list[str] = []
        for a in alts:
            if _is_symbolic(a):
                base = a[1:-1].split(":", 1)[0]
                if base and base not in syms:
                    syms.append(base)
        is_bnd = info_sv == "BND" or has_bnd
        if is_bnd:
            bnd_count += 1
        if info_sv:
            sv_counts[info_sv] += 1
        elif is_bnd:
            sv_counts["BND"] += 1
        else:
            for s in syms:
                sv_counts[s] += 1
    return bnd_count, dict(sorted(sv_counts.items()))


def run_suite_4_sv_bnd(mw: Path, work: Path) -> list[BurnInCase]:
    cases: list[BurnInCase] = []
    panel_bed = (
        "chr17\t1000\t1200\tTP53_ex5\n"
        "chr1\t5000\t5200\tNRAS_ex2\n"
        "chr22\t23600\t23650\tBCR_bcr\n"
        "chr7\t55249\t55260\tEGFR_ex19\n"
        "chr7\t55255\t55280\tEGFR_ex19_ov\n"
    )
    sv_vcf = (
        "##fileformat=VCFv4.2\n"
        "##contig=<ID=chr1,length=100000>\n"
        "##contig=<ID=chr7,length=100000>\n"
        "##contig=<ID=chr9,length=150000>\n"
        "##contig=<ID=chr17,length=100000>\n"
        "##contig=<ID=chr22,length=100000>\n"
        '##INFO=<ID=SVTYPE,Number=1,Type=String,Description="SV type">\n'
        '##INFO=<ID=END,Number=1,Type=Integer,Description="SV end">\n'
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        "chr17\t1050\tsnp_in\tA\tG\t60\tPASS\t.\n"
        "chr17\t998\tdel_ref_span\tATGCA\tA\t55\tPASS\t.\n"
        "chr17\t800\tcnv_del_end_hits\tN\t<DEL>\t40\tPASS\tSVTYPE=DEL;END=1150\n"
        "chr1\t4800\tcnv_dup_end_hits\tN\t<DUP>\t45\tPASS\tSVTYPE=DUP;END=5050\n"
        "chr7\t55000\tinv_end_hits\tN\t<INV>\t50\tPASS\tSVTYPE=INV;END=55252\n"
        "chr1\t2000\tcnv_outside\tN\t<CNV>\t30\tPASS\tSVTYPE=CNV;END=2500\n"
        "chr7\t55200\tsvtype_non_sym_hits\tA\tG\t35\tPASS\tSVTYPE=DEL;END=55255\n"
        "chr9\t133700\tbnd_mate_hits_bcr_r\tA\tA[chr22:23620[\t70\tPASS\tSVTYPE=BND\n"
        "chr9\t133750\tbnd_mate_hits_bcr_l\tG\t]chr22:23640]G\t72\tPASS\tSVTYPE=BND\n"
        "chr22\t23610\tbnd_local_hits_t\tC\tC]chr9:140000]\t68\tPASS\t.\n"
        "chr1\t9000\tbnd_outside_both\tT\t[chr9:90000[T\t20\tLowQual\t.\n"
        "chr17\t500\tbnd_intrachr_mate_hits\tC\tC[chr17:1100[\t66\tPASS\tSVTYPE=BND\n"
    )
    bed_p = work / "sv_panel.bed"
    vcf_p = work / "sv_panel.vcf"
    bed_p.write_text(panel_bed, encoding="utf-8")
    vcf_p.write_text(sv_vcf, encoding="utf-8")

    results: dict[tuple[bool, str], list[str]] = {}
    for use_sv in (False, True):
        for mode in ("keep", "exclude"):
            cfg = {"chromMismatchPolicy": "reject", "mode": mode, "useSvEnd": use_sv}
            out_p = work / f"sv_isect_{int(use_sv)}_{mode}.vcf"
            rec_p = work / f"sv_isect_{int(use_sv)}_{mode}_rec.json"
            proc = run_mw(
                mw,
                "moonwater.vcf-bed-intersect",
                cfg,
                input_ports={"regions": bed_p, "variants": vcf_p},
                output_path=out_p,
                receipt_path=rec_p if (use_sv and mode == "keep") else None,
            )
            assert proc.returncode == 0, proc.stderr.decode()
            got = out_p.read_text(encoding="utf-8")
            exp = oracle_vcf_bed_intersect_sv(sv_vcf, panel_bed, mode=mode, use_sv_end=use_sv)
            assert got == exp, f"vcf-bed-intersect mismatch useSvEnd={use_sv} mode={mode}:\n{got}\nvs\n{exp}"
            ids = [ln.split("\t")[2] for ln in got.splitlines() if ln and not ln.startswith("#")]
            results[(use_sv, mode)] = ids
            if use_sv and mode == "keep":
                verify_receipt(mw, rec_p, input_ports={"regions": bed_p, "variants": vcf_p}, output_path=out_p)

    # Confirm exact partition conservation and distinct SV/BND behavior
    all_ids = [ln.split("\t")[2] for ln in sv_vcf.splitlines() if ln and not ln.startswith("#")]
    for use_sv in (False, True):
        kept = set(results[(use_sv, "keep")])
        excl = set(results[(use_sv, "exclude")])
        assert kept.isdisjoint(excl) and (kept | excl) == set(all_ids)
    assert len(results[(False, "keep")]) == 3  # snp_in, del_ref_span, bnd_local_hits_t
    assert len(results[(True, "keep")]) == 10  # adds 4 INFO/END SVs + 3 mate-hit BNDs

    cases.append(
        BurnInCase(
            "s4-vcf-bed-intersect-sv-end-and-bnd",
            "suite-4-sv-bnd",
            "variants",
            "moonwater.vcf-bed-intersect@1.0.0",
            "independent Python SV/BND oracle + ADR-0008",
            "EXACT_AGREEMENT",
            "Verified keep/exclude partition conservation and useSvEnd false (3/12 kept) vs true (10/12 kept) across <DEL>/<DUP>/<INV>/<CNV> INFO/END, non-symbolic SVTYPE+END, and 4-orientation BND mate breakends; receipt verified.",
        )
    )

    # vcf-stats: includeSvBreakdown false (no extra keys) vs true + 1T==4T + receipt
    st_off = run_mw(mw, "moonwater.vcf-stats", {"includeSvBreakdown": False}, input_path=vcf_p)
    assert st_off.returncode == 0, st_off.stderr.decode()
    off_obj = json.loads(st_off.stdout.decode("utf-8"))
    assert "bndCount" not in off_obj and "svTypeCounts" not in off_obj

    st_on_1 = work / "sv_stats_on_t1.json"
    st_on_4 = work / "sv_stats_on_t4.json"
    st_rec = work / "sv_stats_rec.json"
    p_on1 = run_mw(mw, "moonwater.vcf-stats", {"includeSvBreakdown": True}, input_path=vcf_p, output_path=st_on_1, receipt_path=st_rec, threads=1)
    p_on4 = run_mw(mw, "moonwater.vcf-stats", {"includeSvBreakdown": True}, input_path=vcf_p, output_path=st_on_4, threads=4)
    assert p_on1.returncode == 0 and p_on4.returncode == 0
    assert st_on_1.read_bytes() == st_on_4.read_bytes()
    on_obj = json.loads(st_on_1.read_text(encoding="utf-8"))
    exp_bnd, exp_sv_types = oracle_sv_stats(sv_vcf)
    assert on_obj["bndCount"] == exp_bnd == 5
    assert on_obj["svTypeCounts"] == exp_sv_types == {"BND": 5, "CNV": 1, "DEL": 2, "DUP": 1, "INV": 1}
    verify_receipt(mw, st_rec, input_path=vcf_p, output_path=st_on_1, threads=4)

    cases.append(
        BurnInCase(
            "s4-vcf-stats-sv-breakdown",
            "suite-4-sv-bnd",
            "variants",
            "moonwater.vcf-stats@1.0.0",
            "independent Python SV/BND oracle + 1T==4T",
            "EXACT_AGREEMENT",
            "Confirmed includeSvBreakdown=false omits extra keys (1.0.0 compat), includeSvBreakdown=true emits exact bndCount=5 & sorted svTypeCounts (BND=5, CNV=1, DEL=2, DUP=1, INV=1); 1T==4T & receipt verified.",
        )
    )
    return cases


# ---------------------------------------------------------------------------
# Entrypoint & Deterministic Report Rendering
# ---------------------------------------------------------------------------


def render_markdown(report: dict[str, Any]) -> str:
    ext = report["externalReferenceTools"]
    ext_summary = ", ".join(
        f"`{k}` ({'available: ' + v['version'] if v['available'] else 'not installed'})"
        for k, v in sorted(ext.items())
    )
    lines = [
        "# Moonwater v1.5.0 Cohort Plumbing Real-Data & Offline Burn-In Scorecard",
        "",
        f"- **Tier:** `{report['tier']}`",
        f"- **Scientific Validation:** `{report['scientificValidation']}` (component differential & cohort plumbing burn-in only; NOT clinical or biological validation)",
        f"- **External Reference Tools:** {ext_summary}",
        f"- **Result:** **{report['casesPassed']} / {report['casesTotal']} passed**",
        "",
        "| Case ID | Suite | Domain | Tool | Reference / Invariant | Class | Detail |",
        "| --- | --- | --- | --- | --- | --- | --- |",
    ]
    for c in report["cases"]:
        lines.append(
            f"| `{c['case_id']}` | `{c['suite']}` | {c['domain']} | `{c['tool']}` | `{c['reference']}` | `{c['classification']}` | {c['detail']} |"
        )
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Moonwater v1.5.0 Cohort Plumbing Real-Data & Offline Burn-In Suite."
    )
    parser.add_argument("--cli-bin", default=None, help="Path to unified moonwater CLI binary")
    parser.add_argument("--public-dir", default=None, help="Optional directory containing fetched public corpus files")
    parser.add_argument("--json", dest="json_out", default=None, help="Path to write deterministic JSON report")
    parser.add_argument("--report-md", dest="report_md", default=None, help="Path to write deterministic Markdown scorecard")
    args = parser.parse_args(argv)

    mw = resolve_moonwater(args.cli_bin)
    pub_dir = Path(args.public_dir) if args.public_dir else None

    ext_tools = {
        "bcftools": probe_external_tool("bcftools", ["--version"]),
        "samtools": probe_external_tool("samtools", ["--version"]),
        "liftOver": probe_external_tool("liftOver", []),
    }

    all_cases: list[BurnInCase] = []
    public_checks: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory(prefix="mw-v150-cohort-") as tmp:
        work = Path(tmp)
        c1, p1 = run_suite_1_liftover(mw, work, ext_tools, pub_dir)
        all_cases.extend(c1)
        public_checks.extend(p1)

        c2, p2 = run_suite_2_bcf(mw, work, ext_tools, pub_dir)
        all_cases.extend(c2)
        public_checks.extend(p2)

        c3, p3 = run_suite_3_umi(mw, work, ext_tools, pub_dir)
        all_cases.extend(c3)
        public_checks.extend(p3)

        c4 = run_suite_4_sv_bnd(mw, work)
        all_cases.extend(c4)

    # Sort cases deterministically by case_id for stable diffs
    all_cases.sort(key=lambda c: c.case_id)
    report: dict[str, Any] = {
        "schemaVersion": "1",
        "tier": "tier-2-v150-cohort-burnin",
        "scientificValidation": "not-provided",
        "externalReferenceTools": ext_tools,
        "publicCorpusChecked": bool(public_checks),
        "publicCorpusChecks": public_checks,
        "casesTotal": len(all_cases),
        "casesPassed": len(all_cases),
        "casesFailed": 0,
        "cases": [dataclasses.asdict(c) for c in all_cases],
    }

    if args.json_out:
        out_p = Path(args.json_out)
        out_p.parent.mkdir(parents=True, exist_ok=True)
        out_p.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")

    if args.report_md:
        md_p = Path(args.report_md)
        md_p.parent.mkdir(parents=True, exist_ok=True)
        md_p.write_text(render_markdown(report), encoding="utf-8")

    print(
        f"=== Moonwater v1.5.0 Cohort Plumbing Burn-In "
        f"({report['casesPassed']}/{report['casesTotal']} PASS, scientificValidation=not-provided) ==="
    )
    ext_line = ", ".join(
        f"{k}={'yes' if v['available'] else 'absent'}" for k, v in sorted(ext_tools.items())
    )
    print(f"  External reference tools: {ext_line}")
    for c in all_cases:
        print(f"  [PASS] {c.case_id:<38} ({c.classification}): {c.detail}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
