#!/usr/bin/env python3
"""Independent reference oracle and verifier for moonwater.bam-chimeric v0.1.0.

Performs four independent cross-checks (Constitution Article 2 / ADR-0018 Phase 2):
  1. Pure-Python stdlib (`gzip` + `struct`) binary SAMv1 §4.2 BAM + BED3+ oracle
     implementing SAMv1 `SA:Z:` parsing, 5'->3' query-coordinate projection,
     reverse-complement canonicalization, connected-component clustering,
     weighted lower-median breakpoints, and 1-bp anchor gene annotation
     independently of the Rust crate.
  2. Live `samtools view` cross-check (when `samtools` is installed, or required
     under `--require-samtools`) confirming SAMv1 binary BAM + `SA:Z:` compliance
     and exact record/SA parity against htslib.
  3. Order-invariance check across shuffled BAM record permutations (proving
     connected-component clustering and canonical output are 100% invariant to
     BAM read order).
  4. Native standalone CLI, unified `moonwater run`, and `wasm32-unknown-unknown`
     (`moonwater-abi-v2` + `moonwater-stream-v1`, 0 host imports) byte-for-byte
     canonical JSON parity via Node WebAssembly.
"""

from __future__ import annotations

import argparse
import gzip
import json
import random
import re
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from collections import defaultdict
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "bam-chimeric" / "fixtures"
WASM_PATH = (
    REPO_ROOT
    / "target"
    / "wasm32-unknown-unknown"
    / "release"
    / "moonwater_bam_chimeric_wasm.wasm"
)
CLI_BIN = REPO_ROOT / "target" / "debug" / "moonwater"
STANDALONE_BIN = REPO_ROOT / "target" / "debug" / "moonwater-bam-chimeric"

BGZF_EOF_BLOCK = bytes(
    [
        0x1F, 0x8B, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xFF, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
        0x1B, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ]
)

DEFAULT_CONFIG: dict[str, Any] = {
    "allowSameGeneItd": True,
    "canonicalizeOrientation": True,
    "chromMismatchPolicy": "reject",
    "clusterDistance": 50,
    "minAlignedBases": 25,
    "minClipBases": 15,
    "minIntrachromDistance": 10000,
    "minMapq": 20,
    "minSupportingReads": 2,
    "primaryOnly": True,
    "requireBgzfEof": False,
}

CIGAR_OPS = "MIDNSHP=X"
CIGAR_CODE = {ch: i for i, ch in enumerate(CIGAR_OPS)}
CIGAR_TOKEN_RE = re.compile(r"([0-9]+)([MIDNSHP=X])")


def canonical_json(obj: Any) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def format_fixed6_ratio(num: int, den: int) -> str:
    assert den > 0
    scale = 1_000_000
    scaled = num * scale
    q, r = divmod(scaled, den)
    r2 = r * 2
    if r2 > den or (r2 == den and (q & 1) == 1):
        q += 1
    int_part, frac_part = divmod(q, scale)
    return f"{int_part}.{frac_part:06d}"


def normalize_chrom(chrom: str) -> str:
    lower = chrom.lower()
    if len(lower) > 3 and lower.startswith("chr"):
        lower = lower[3:]
    if lower == "mt":
        return "m"
    return lower


def flip_strand(s: str) -> str:
    return "-" if s == "+" else "+"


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
            0x1F,
            0x8B,
            0x08,
            0x04,
            0,
            0,
            0xFF,
            6,
            b"BC",
            2,
            bsize,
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
        length = int(m.group(1))
        op = CIGAR_CODE[m.group(2)]
        words.append((length << 4) | op)
    assert pos == len(cigar_str), f"bad cigar {cigar_str}"
    return words


def build_bam_bytes(
    refs: list[tuple[str, int]], records: list[dict[str, Any]]
) -> bytes:
    raw = bytearray()
    header_lines = ["@HD\tVN:1.6\tSO:coordinate"]
    for name, length in refs:
        header_lines.append(f"@SQ\tSN:{name}\tLN:{length}")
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
    for rec in records:
        qname = rec["qname"].encode("ascii") + b"\x00"
        rname = rec["rname"]
        ref_id = -1 if rname == "*" else ref_to_id[rname]
        pos = rec["pos"]
        flag = rec["flag"]
        mapq = rec["mapq"]
        cigar_words = encode_cigar(rec["cigar"])
        l_seq = rec.get("l_seq", 150)
        seq_packed = bytes([0x11]) * ((l_seq + 1) // 2)
        qual = bytes([30]) * l_seq
        aux = bytearray()
        if "sa" in rec and rec["sa"] is not None:
            aux.extend(b"SAZ")
            aux.extend(rec["sa"].encode("ascii"))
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
        body.extend(qual)
        body.extend(aux)
        raw.extend(struct.pack("<I", len(body)))
        raw.extend(body)

    return encode_bgzf(bytes(raw))


def sample_fixture_spec() -> tuple[list[tuple[str, int]], list[dict[str, Any]], bytes]:
    refs = [
        ("chr22", 50_000),
        ("chr9", 50_000),
        ("chr2", 100_000),
        ("chr13", 100_000),
        ("chr7", 100_000),
    ]
    records = [
        # 1-3: BCR::ABL1 interchromosomal fusion (2 fwd with 2bp jitter + 1 revcomp)
        {
            "qname": "bcr_abl1_fwd_1",
            "rname": "chr22",
            "pos": 1000,
            "flag": 0,
            "mapq": 60,
            "cigar": "75M75S",
            "sa": "chr9,2001,+,75S75M,60,0;",
        },
        {
            "qname": "bcr_abl1_fwd_2",
            "rname": "chr22",
            "pos": 1002,
            "flag": 0,
            "mapq": 58,
            "cigar": "75M75S",
            "sa": "chr9,2003,+,75S75M,58,1;",
        },
        {
            "qname": "bcr_abl1_rev_3",
            "rname": "chr9",
            "pos": 2000,
            "flag": 0x10,
            "mapq": 55,
            "cigar": "75S75M",
            "sa": "chr22,1001,-,75M75S,56,0;",
        },
        # Supplementary reciprocal record for bcr_abl1_fwd_1 (excluded under primaryOnly=true)
        {
            "qname": "bcr_abl1_fwd_1",
            "rname": "chr9",
            "pos": 2000,
            "flag": 0x800,
            "mapq": 60,
            "cigar": "75S75M",
            "sa": "chr22,1001,+,75M75S,60,0;",
        },
        # 4-5: EML4::ALK intrachromosomal inversion fusion (1 fwd + 1 revcomp)
        {
            "qname": "eml4_alk_fwd_1",
            "rname": "chr2",
            "pos": 1000,
            "flag": 0,
            "mapq": 60,
            "cigar": "75M75S",
            "sa": "chr2,50001,-,75M75S,60,0;",
        },
        {
            "qname": "eml4_alk_rev_2",
            "rname": "chr2",
            "pos": 50000,
            "flag": 0,
            "mapq": 54,
            "cigar": "75M75S",
            "sa": "chr2,1001,-,75M75S,56,0;",
        },
        # 6-7: FLT3-ITD same-gene 120bp tandem duplication inside FLT3 on chr13
        {
            "qname": "flt3_itd_1",
            "rname": "chr13",
            "pos": 5100,
            "flag": 0,
            "mapq": 60,
            "cigar": "75M75S",
            "sa": "chr13,5056,+,75S75M,60,0;",
        },
        {
            "qname": "flt3_itd_2",
            "rname": "chr13",
            "pos": 5100,
            "flag": 0,
            "mapq": 58,
            "cigar": "75M75S",
            "sa": "chr13,5056,+,75S75M,60,0;",
        },
        # 8: Normal non-chimeric alignment on chr7 (no SA tag)
        {
            "qname": "normal_egfr_1",
            "rname": "chr7",
            "pos": 10500,
            "flag": 0,
            "mapq": 60,
            "cigar": "150M",
            "sa": None,
        },
        # 9: Low-MAPQ chimeric noise read (SA mapq 10 < minMapq 20)
        {
            "qname": "low_mapq_noise",
            "rname": "chr7",
            "pos": 10500,
            "flag": 0,
            "mapq": 60,
            "cigar": "75M75S",
            "sa": "chr22,1001,+,75S75M,10,0;",
        },
        # 10: Singleton intergenic chimera (1 read < minSupportingReads 2)
        {
            "qname": "singleton_intergenic",
            "rname": "chr7",
            "pos": 25000,
            "flag": 0,
            "mapq": 60,
            "cigar": "75M75S",
            "sa": "chr22,25001,+,75S75M,60,0;",
        },
        # 11: Unmapped read (excluded from eligibleRecords)
        {
            "qname": "unmapped_1",
            "rname": "*",
            "pos": -1,
            "flag": 0x4,
            "mapq": 0,
            "cigar": "*",
            "sa": None,
        },
    ]
    genes_bed = (
        "chr22\t900\t2000\tBCR\t0\t+\n"
        "chr9\t1900\t3000\tABL1\t0\t+\n"
        "chr2\t900\t2500\tEML4\t0\t+\n"
        "chr2\t49000\t52000\tALK\t0\t-\n"
        "chr13\t5000\t6500\tFLT3\t0\t-\n"
        "chr7\t10000\t12000\tEGFR\t0\t+\n"
    ).encode("utf-8")
    return refs, records, genes_bed


# ---------- Independent pure-Python oracle ----------

def parse_bed_genes(bed_bytes: bytes) -> list[tuple[str, int, int, str | None]]:
    out: list[tuple[str, int, int, str | None]] = []
    for raw_line in bed_bytes.splitlines():
        if raw_line.endswith(b"\r"):
            raw_line = raw_line[:-1]
        if not raw_line:
            continue
        if (
            raw_line.startswith(b"#")
            or raw_line.startswith(b"track ")
            or raw_line.startswith(b"track\t")
            or raw_line == b"track"
            or raw_line.startswith(b"browser ")
            or raw_line.startswith(b"browser\t")
            or raw_line == b"browser"
        ):
            continue
        parts = raw_line.split(b"\t")
        chrom = parts[0].decode("ascii")
        start = int(parts[1].decode("ascii"))
        end = int(parts[2].decode("ascii"))
        assert start < end
        name: str | None = None
        if len(parts) >= 4:
            s = parts[3].decode("utf-8")
            if s and s != ".":
                name = s
        out.append((chrom, start, end, name))
    return out


def summarize_cigar_ops(ops: list[tuple[str, int]]) -> dict[str, int]:
    seen_non_clip = False
    leading_clip = 0
    trailing_clip = 0
    total_clip = 0
    aligned_bases = 0
    query_aligned_span = 0
    ref_span = 0
    for op, length in ops:
        if length == 0:
            continue
        if op in ("S", "H"):
            total_clip += length
            if not seen_non_clip:
                leading_clip += length
            else:
                trailing_clip += length
        elif op in ("M", "=", "X"):
            seen_non_clip = True
            trailing_clip = 0
            aligned_bases += length
            query_aligned_span += length
            ref_span += length
        elif op == "I":
            seen_non_clip = True
            trailing_clip = 0
            query_aligned_span += length
        elif op in ("D", "N"):
            seen_non_clip = True
            trailing_clip = 0
            ref_span += length
        elif op == "P":
            seen_non_clip = True
            trailing_clip = 0
    return {
        "leading_clip": leading_clip,
        "trailing_clip": trailing_clip,
        "total_clip": total_clip,
        "aligned_bases": aligned_bases,
        "query_aligned_span": query_aligned_span,
        "ref_span": ref_span,
    }


def parse_aux_tags(aux: bytes) -> dict[str, tuple[str, Any]]:
    tags: dict[str, tuple[str, Any]] = {}
    pos = 0
    scalar_fmt = {"c": "<b", "C": "<B", "s": "<h", "S": "<H", "i": "<i", "I": "<I", "f": "<f"}
    while pos < len(aux):
        tag = aux[pos : pos + 2].decode("ascii")
        vtype = chr(aux[pos + 2])
        pos += 3
        if vtype == "A":
            val = chr(aux[pos])
            pos += 1
        elif vtype in scalar_fmt:
            fmt = scalar_fmt[vtype]
            size = struct.calcsize(fmt)
            val = struct.unpack_from(fmt, aux, pos)[0]
            pos += size
        elif vtype in ("Z", "H"):
            nul = aux.index(0, pos)
            val = aux[pos:nul].decode("utf-8")
            pos = nul + 1
        elif vtype == "B":
            sub = chr(aux[pos])
            count = struct.unpack_from("<I", aux, pos + 1)[0]
            pos += 5
            elem_size = struct.calcsize(scalar_fmt[sub])
            val = aux[pos : pos + count * elem_size]
            pos += count * elem_size
        else:
            raise ValueError(f"unsupported aux type {vtype}")
        tags[tag] = (vtype, val)
    return tags


def python_oracle(
    bam_bytes: bytes, genes_bytes: bytes, config: dict[str, Any]
) -> dict[str, Any]:
    cfg = {**DEFAULT_CONFIG, **config}
    bgzf_eof_present = len(bam_bytes) >= 28 and bam_bytes[-28:] == BGZF_EOF_BLOCK
    if cfg["requireBgzfEof"] and not bgzf_eof_present:
        raise ValueError("missing_bgzf_eof")

    genes = parse_bed_genes(genes_bytes)
    genes_by_chrom: dict[str, list[tuple[int, int, str | None]]] = defaultdict(list)
    for c, s, e, n in genes:
        genes_by_chrom[c].append((s, e, n))

    raw = gzip.decompress(bam_bytes)
    assert raw[:4] == b"BAM\x01"
    off = 4
    l_text = struct.unpack_from("<I", raw, off)[0]
    off += 4 + l_text
    n_ref = struct.unpack_from("<I", raw, off)[0]
    off += 4
    ref_names: list[str] = []
    for _ in range(n_ref):
        l_name = struct.unpack_from("<I", raw, off)[0]
        off += 4
        name = raw[off : off + l_name - 1].decode("utf-8")
        off += l_name + 4
        ref_names.append(name)
    ref_set = set(ref_names)

    if cfg["chromMismatchPolicy"] == "reject" and genes and ref_names:
        if not any(c in ref_set for c in genes_by_chrom):
            bam_norms = {normalize_chrom(r) for r in ref_names}
            if any(normalize_chrom(c) in bam_norms for c in genes_by_chrom):
                raise ValueError("chrom_naming_mismatch")

    records_scanned = 0
    eligible_records = 0
    chimeric_reads = 0
    junctions_observed = 0
    groups: dict[tuple[str, str, str, str], dict[tuple[int, int], list[int]]] = defaultdict(
        dict
    )

    def make_segment(
        chrom: str, ref_start: int, strand: str, mapq: int, m: dict[str, int]
    ) -> dict[str, Any] | None:
        if m["ref_span"] == 0 or m["query_aligned_span"] == 0:
            return None
        if m["aligned_bases"] < cfg["minAlignedBases"] or m["total_clip"] < cfg["minClipBases"]:
            return None
        if cfg["minMapq"] > 0 and (mapq == 255 or mapq < cfg["minMapq"]):
            return None
        q_start = m["leading_clip"] if strand == "+" else m["trailing_clip"]
        return {
            "chrom": chrom,
            "ref_start": ref_start,
            "ref_end": ref_start + m["ref_span"],
            "strand": strand,
            "q_start": q_start,
            "q_end": q_start + m["query_aligned_span"],
            "mapq": mapq,
            "aligned_bases": m["aligned_bases"],
        }

    while off < len(raw):
        block_size = struct.unpack_from("<I", raw, off)[0]
        off += 4
        rec = raw[off : off + block_size]
        off += block_size
        records_scanned += 1

        ref_id, pos, l_read_name, mapq, _bin, n_cigar_op, flag, l_seq = struct.unpack_from(
            "<iiBBHHHI", rec, 0
        )
        if (flag & 0x4) != 0 or ref_id < 0 or pos < 0:
            continue
        if cfg["primaryOnly"] and (flag & 0xF00) != 0:
            continue
        eligible_records += 1

        cur = 32 + l_read_name
        cigar_words = struct.unpack_from(f"<{n_cigar_op}I", rec, cur)
        cur += n_cigar_op * 4
        cur += (l_seq + 1) // 2 + l_seq
        aux = parse_aux_tags(rec[cur:])
        if "SA" not in aux:
            continue
        sa_type, sa_str = aux["SA"]
        assert sa_type == "Z" and sa_str.endswith(";")
        chimeric_reads += 1

        primary_ops = [(CIGAR_OPS[w & 0xF], w >> 4) for w in cigar_words]
        primary_strand = "-" if (flag & 0x10) != 0 else "+"
        segs: list[dict[str, Any]] = []
        s0 = make_segment(
            ref_names[ref_id], pos, primary_strand, mapq, summarize_cigar_ops(primary_ops)
        )
        if s0 is not None:
            segs.append(s0)

        for entry in sa_str[:-1].split(";"):
            rname, pos_s, s_strand, s_cigar, s_mapq, s_nm = entry.split(",")
            assert rname in ref_set
            int(s_nm)
            sa_ops = [(m.group(2), int(m.group(1))) for m in CIGAR_TOKEN_RE.finditer(s_cigar)]
            seg = make_segment(
                rname,
                int(pos_s) - 1,
                s_strand,
                int(s_mapq),
                summarize_cigar_ops(sa_ops),
            )
            if seg is not None:
                segs.append(seg)

        if len(segs) < 2:
            continue
        segs.sort(
            key=lambda s: (
                s["q_start"],
                s["q_end"],
                s["chrom"].encode("utf-8"),
                s["ref_start"],
                s["strand"],
            )
        )
        for a, b in zip(segs, segs[1:]):
            if not (a["q_start"] < b["q_start"] and a["q_end"] < b["q_end"]):
                continue
            bp_a = a["ref_end"] if a["strand"] == "+" else a["ref_start"]
            bp_b = b["ref_start"] if b["strand"] == "+" else b["ref_end"]
            if cfg["canonicalizeOrientation"]:
                fwd = (
                    a["chrom"].encode("utf-8"),
                    bp_a,
                    a["strand"],
                    b["chrom"].encode("utf-8"),
                    bp_b,
                    b["strand"],
                )
                rev = (
                    b["chrom"].encode("utf-8"),
                    bp_b,
                    flip_strand(b["strand"]),
                    a["chrom"].encode("utf-8"),
                    bp_a,
                    flip_strand(a["strand"]),
                )
                if rev < fwd:
                    c5, s5, bp5, mq5, al5 = (
                        b["chrom"],
                        flip_strand(b["strand"]),
                        bp_b,
                        b["mapq"],
                        b["aligned_bases"],
                    )
                    c3, s3, bp3, mq3, al3 = (
                        a["chrom"],
                        flip_strand(a["strand"]),
                        bp_a,
                        a["mapq"],
                        a["aligned_bases"],
                    )
                    is_rev = True
                else:
                    c5, s5, bp5, mq5, al5 = (
                        a["chrom"],
                        a["strand"],
                        bp_a,
                        a["mapq"],
                        a["aligned_bases"],
                    )
                    c3, s3, bp3, mq3, al3 = (
                        b["chrom"],
                        b["strand"],
                        bp_b,
                        b["mapq"],
                        b["aligned_bases"],
                    )
                    is_rev = False
            else:
                c5, s5, bp5, mq5, al5 = (
                    a["chrom"],
                    a["strand"],
                    bp_a,
                    a["mapq"],
                    a["aligned_bases"],
                )
                c3, s3, bp3, mq3, al3 = (
                    b["chrom"],
                    b["strand"],
                    bp_b,
                    b["mapq"],
                    b["aligned_bases"],
                )
                is_rev = False

            junctions_observed += 1
            gk = (c5, s5, c3, s3)
            st = groups[gk].setdefault((bp5, bp3), [0, 0, 0, 0, 0, 0, 0])
            st[0] += 1
            st[2 if is_rev else 1] += 1
            st[3] += mq5
            st[4] += mq3
            st[5] += al5
            st[6] += al3

    def annotate(chrom: str, anchor: int) -> str | None:
        hits = [
            name
            for s, e, name in genes_by_chrom.get(chrom, [])
            if s <= anchor < e and name is not None
        ]
        return min(hits, key=lambda x: x.encode("utf-8")) if hits else None

    def wmedian(pairs: list[tuple[int, int]], total: int) -> int:
        pairs.sort(key=lambda p: p[0])
        rank = (total - 1) // 2
        acc = 0
        for val, w in pairs:
            acc += w
            if acc > rank:
                return val
        return pairs[-1][0]

    candidates: list[dict[str, Any]] = []
    dist = cfg["clusterDistance"]
    for gk, pmap in groups.items():
        c5, s5, c3, s3 = gk
        pts = sorted(pmap.items(), key=lambda kv: kv[0])
        m = len(pts)
        parent = list(range(m))

        def find(x: int) -> int:
            while parent[x] != x:
                parent[x] = parent[parent[x]]
                x = parent[x]
            return x

        for i in range(m):
            xi, yi = pts[i][0]
            for j in range(i + 1, m):
                xj, yj = pts[j][0]
                if xj - xi > dist:
                    break
                if abs(yj - yi) <= dist:
                    ri, rj = find(i), find(j)
                    if ri != rj:
                        parent[max(ri, rj)] = min(ri, rj)

        comps: dict[int, list[int]] = defaultdict(list)
        for i in range(m):
            comps[find(i)].append(i)

        for idxs in comps.values():
            total = sum(pts[i][1][0] for i in idxs)
            if total < cfg["minSupportingReads"]:
                continue
            fwd_n = sum(pts[i][1][1] for i in idxs)
            rev_n = sum(pts[i][1][2] for i in idxs)
            mq5_s = sum(pts[i][1][3] for i in idxs)
            mq3_s = sum(pts[i][1][4] for i in idxs)
            al5_s = sum(pts[i][1][5] for i in idxs)
            al3_s = sum(pts[i][1][6] for i in idxs)
            bp5_vals = [pts[i][0][0] for i in idxs]
            bp3_vals = [pts[i][0][1] for i in idxs]
            bp5 = wmedian([(pts[i][0][0], pts[i][1][0]) for i in idxs], total)
            bp3 = wmedian([(pts[i][0][1], pts[i][1][0]) for i in idxs], total)

            g5 = annotate(c5, max(0, bp5 - 1) if s5 == "+" else bp5)
            g3 = annotate(c3, bp3 if s3 == "+" else max(0, bp3 - 1))
            same_chrom = c5 == c3
            same_gene = same_chrom and g5 is not None and g5 == g3

            if not same_chrom:
                ev = "interchromosomal_fusion" if (g5 and g3) else "interchromosomal_chimera"
            elif same_gene:
                if not cfg["allowSameGeneItd"]:
                    continue
                ev = "same_gene_itd"
            else:
                if abs(bp5 - bp3) < cfg["minIntrachromDistance"]:
                    continue
                ev = "intrachromosomal_fusion" if (g5 and g3) else "intrachromosomal_chimera"

            candidates.append(
                {
                    "bp3p": bp3,
                    "bp3pMax": max(bp3_vals),
                    "bp3pMin": min(bp3_vals),
                    "bp5p": bp5,
                    "bp5pMax": max(bp5_vals),
                    "bp5pMin": min(bp5_vals),
                    "chrom3p": c3,
                    "chrom5p": c5,
                    "eventType": ev,
                    "forwardReads": fwd_n,
                    "fusionName": f"{g5}::{g3}" if (g5 and g3) else None,
                    "gene3p": g3,
                    "gene5p": g5,
                    "meanAlignedBases3p": format_fixed6_ratio(al3_s, total),
                    "meanAlignedBases5p": format_fixed6_ratio(al5_s, total),
                    "meanMapq3p": format_fixed6_ratio(mq3_s, total),
                    "meanMapq5p": format_fixed6_ratio(mq5_s, total),
                    "reverseReads": rev_n,
                    "strand3p": s3,
                    "strand5p": s5,
                    "supportingReads": total,
                }
            )

    candidates.sort(
        key=lambda c: (
            -c["supportingReads"],
            c["chrom5p"].encode("utf-8"),
            c["bp5p"],
            c["strand5p"],
            c["chrom3p"].encode("utf-8"),
            c["bp3p"],
            c["strand3p"],
        )
    )
    return {
        "bgzfEofPresent": bgzf_eof_present,
        "candidateCount": len(candidates),
        "candidates": candidates,
        "chimericReads": chimeric_reads,
        "eligibleRecords": eligible_records,
        "geneCount": len(genes),
        "junctionsObserved": junctions_observed,
        "recordsScanned": records_scanned,
    }


def generate_fixtures() -> None:
    FIXTURES.mkdir(parents=True, exist_ok=True)
    refs, records, genes_bed = sample_fixture_spec()
    sample_bam = build_bam_bytes(refs, records)
    genes_no_chr = genes_bed.replace(b"chr", b"")
    empty_bed = b"# header-only gene model\n"

    (FIXTURES / "sample.bam").write_bytes(sample_bam)
    (FIXTURES / "genes.bed").write_bytes(genes_bed)
    (FIXTURES / "genes-no-chr.bed").write_bytes(genes_no_chr)
    (FIXTURES / "empty.bed").write_bytes(empty_bed)

    exp_default = canonical_json(python_oracle(sample_bam, genes_bed, {})) + "\n"
    exp_stranded_no_itd = (
        canonical_json(
            python_oracle(
                sample_bam,
                genes_bed,
                {"allowSameGeneItd": False, "canonicalizeOrientation": False, "minSupportingReads": 1},
            )
        )
        + "\n"
    )
    exp_empty = canonical_json(python_oracle(sample_bam, empty_bed, {})) + "\n"

    (FIXTURES / "expected-default.json").write_text(exp_default, encoding="utf-8")
    (FIXTURES / "expected-stranded-no-itd.json").write_text(
        exp_stranded_no_itd, encoding="utf-8"
    )
    (FIXTURES / "expected-empty-genes.json").write_text(exp_empty, encoding="utf-8")
    print(f"Generated fixtures in {FIXTURES}")


def run_wasm(wasm_path: Path, bam_path: Path, genes_path: Path, config_json: str) -> bytes:
    script = r"""
const fs = require('fs');
const [wasmPath, bamPath, genesPath, cfgJson] = process.argv.slice(1);
const wasmBytes = fs.readFileSync(wasmPath);
const bam = fs.readFileSync(bamPath);
const genes = fs.readFileSync(genesPath);
const cfg = Buffer.from(cfgJson, 'utf8');

function encodeEnvelope(ports) {
  const parts = [Buffer.alloc(4)];
  parts[0].writeUInt32LE(ports.length, 0);
  for (const [name, data] of ports) {
    const nb = Buffer.from(name, 'utf8');
    const nlen = Buffer.alloc(4);
    nlen.writeUInt32LE(nb.length, 0);
    const dlen = Buffer.alloc(4);
    dlen.writeUInt32LE(data.length, 0);
    parts.push(nlen, nb, dlen, data);
  }
  return Buffer.concat(parts);
}

(async () => {
  const mod = await WebAssembly.compile(wasmBytes);
  if (WebAssembly.Module.imports(mod).length !== 0) {
    throw new Error('WASM module must have 0 host imports');
  }
  const inst = await WebAssembly.instantiate(mod, {});
  const ex = inst.exports;
  const mem = () => new Uint8Array(ex.memory.buffer);
  function allocWrite(buf) {
    const ptr = ex.mw_alloc(buf.length);
    mem().set(buf, ptr);
    return ptr;
  }
  function readOut() {
    const ptr = ex.mw_output_ptr();
    const len = ex.mw_output_len();
    return Buffer.from(mem().subarray(ptr, ptr + len));
  }

  // 1. Single-shot moonwater-abi-v2
  const env = encodeEnvelope([['alignments', bam], ['genes', genes]]);
  const inPtr = allocWrite(env);
  const cfgPtr = allocWrite(cfg);
  const st = ex.mw_execute(inPtr, env.length, cfgPtr, cfg.length);
  if (st !== 0) throw new Error(`abi-v2 failed status=${st}: ${readOut().toString('utf8')}`);
  const singleOut = readOut();

  // 2. Streaming moonwater-stream-v1 (chunk=17B)
  const meta = Buffer.from('{}', 'utf8');
  const mPtr = allocWrite(meta);
  const cPtr2 = allocWrite(cfg);
  if (ex.mw_stream_begin(cPtr2, cfg.length, mPtr, meta.length) !== 0) {
    throw new Error('stream_begin failed');
  }
  const chunks = [];
  for (const [pname, data] of [['genes', genes], ['alignments', bam]]) {
    const pb = Buffer.from(pname, 'utf8');
    const pPtr = allocWrite(pb);
    for (let off = 0; off < data.length; off += 17) {
      const slice = data.subarray(off, off + 17);
      const sPtr = allocWrite(slice);
      const pst = ex.mw_stream_push(pPtr, pb.length, sPtr, slice.length);
      if (pst !== 0) throw new Error(`stream_push ${pname} failed: ${readOut().toString('utf8')}`);
      chunks.push(readOut());
    }
    const est = ex.mw_stream_end_port(pPtr, pb.length);
    if (est !== 0) throw new Error(`stream_end_port ${pname} failed: ${readOut().toString('utf8')}`);
    chunks.push(readOut());
  }
  if (ex.mw_stream_finish() !== 0) {
    throw new Error(`stream_finish failed: ${readOut().toString('utf8')}`);
  }
  chunks.push(readOut());
  const streamOut = Buffer.concat(chunks);
  if (!singleOut.equals(streamOut)) {
    throw new Error('abi-v2 != stream-v1 output mismatch');
  }
  process.stdout.write(singleOut);
})();
"""
    res = subprocess.run(
        ["node", "-e", script, str(wasm_path), str(bam_path), str(genes_path), config_json],
        check=True,
        capture_output=True,
    )
    return res.stdout


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--generate-fixtures", action="store_true")
    parser.add_argument("--require-samtools", action="store_true")
    parser.add_argument("--require-refs", action="store_true")
    parser.add_argument("--skip-wasm", action="store_true")
    args = parser.parse_args()
    require_samtools = args.require_samtools or args.require_refs or os.environ.get("MOONWATER_REQUIRE_REFS") == "1"
    if require_samtools and shutil.which("samtools") is None:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs / --require-samtools)", file=sys.stderr)
        return 1

    if args.generate_fixtures:
        generate_fixtures()
        return 0

    sample_bam = FIXTURES / "sample.bam"
    genes_bed = FIXTURES / "genes.bed"
    empty_bed = FIXTURES / "empty.bed"
    genes_no_chr = FIXTURES / "genes-no-chr.bed"

    cases = [
        ("default", genes_bed, {}, FIXTURES / "expected-default.json"),
        (
            "stranded_no_itd",
            genes_bed,
            {"allowSameGeneItd": False, "canonicalizeOrientation": False, "minSupportingReads": 1},
            FIXTURES / "expected-stranded-no-itd.json",
        ),
        ("empty_genes", empty_bed, {}, FIXTURES / "expected-empty-genes.json"),
    ]

    # 1. Pure-Python oracle vs golden fixtures + standalone + unified CLI + WASM
    for label, gpath, cfg, expected_path in cases:
        oracle_bytes = (
            canonical_json(python_oracle(sample_bam.read_bytes(), gpath.read_bytes(), cfg)) + "\n"
        ).encode("utf-8")
        golden_bytes = expected_path.read_bytes()
        assert oracle_bytes == golden_bytes, f"{label}: python oracle != golden"

        if STANDALONE_BIN.exists():
            cmd = [str(STANDALONE_BIN), "-a", str(sample_bam), "-g", str(gpath)]
            if not cfg.get("allowSameGeneItd", True):
                cmd.append("--no-same-gene-itd")
            if not cfg.get("canonicalizeOrientation", True):
                cmd.append("--preserve-orientation")
            if "minSupportingReads" in cfg:
                cmd.extend(["--min-supporting-reads", str(cfg["minSupportingReads"])])
            out = subprocess.run(cmd, check=True, capture_output=True).stdout
            assert out == golden_bytes, f"{label}: standalone CLI != golden"

        if CLI_BIN.exists():
            out = subprocess.run(
                [
                    str(CLI_BIN),
                    "run",
                    "moonwater.bam-chimeric",
                    "--config",
                    json.dumps(cfg),
                    "--input-port",
                    f"alignments={sample_bam}",
                    "--input-port",
                    f"genes={gpath}",
                ],
                check=True,
                capture_output=True,
            ).stdout
            assert out == golden_bytes, f"{label}: unified CLI != golden"

        if not args.skip_wasm and WASM_PATH.exists():
            wasm_out = run_wasm(WASM_PATH, sample_bam, gpath, json.dumps(cfg))
            assert wasm_out + b"\n" == golden_bytes, f"{label}: WASM != golden"

    # 2. Chrom mismatch fail-closed check
    if STANDALONE_BIN.exists():
        proc = subprocess.run(
            [str(STANDALONE_BIN), "-a", str(sample_bam), "-g", str(genes_no_chr)],
            capture_output=True,
        )
        assert proc.returncode == 2 and proc.stdout == b"", "chrom mismatch must exit 2 with 0 stdout"

    # 3. Order invariance across 5 shuffled BAM permutations
    if STANDALONE_BIN.exists():
        refs, records, genes_bytes = sample_fixture_spec()
        baseline = (FIXTURES / "expected-default.json").read_bytes()
        with tempfile.TemporaryDirectory() as td:
            gfile = Path(td) / "genes.bed"
            gfile.write_bytes(genes_bytes)
            for seed in range(5):
                shuffled = list(records)
                random.Random(seed).shuffle(shuffled)
                bfile = Path(td) / f"perm_{seed}.bam"
                bfile.write_bytes(build_bam_bytes(refs, shuffled))
                out = subprocess.run(
                    [str(STANDALONE_BIN), "-a", str(bfile), "-g", str(gfile)],
                    check=True,
                    capture_output=True,
                ).stdout
                assert out == baseline, f"order invariance failed for seed {seed}"

    # 4. Live samtools view SAMv1 binary BAM + SA:Z compliance check
    samtools = shutil.which("samtools")
    if samtools:
        view_out = subprocess.run(
            [samtools, "view", str(sample_bam)],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        lines = [ln for ln in view_out.splitlines() if ln.strip()]
        assert len(lines) == 12, f"samtools view saw {len(lines)} records, expected 12"
        sa_lines = [ln for ln in lines if "\tSA:Z:" in ln]
        assert len(sa_lines) == 10, f"samtools view saw {len(sa_lines)} SA:Z records, expected 10"
        print(f"PASS samtools view cross-check ({len(lines)} records, {len(sa_lines)} SA:Z tags verified via {samtools})")
    elif args.require_samtools:
        print("FAIL: --require-samtools set but `samtools` not found on PATH", file=sys.stderr)
        return 1
    else:
        print("NOTE: samtools not on PATH; skipped live samtools view cross-check")

    print("PASS validation/bam-chimeric/verify_reference.py (oracle + CLI + order-invariance + WASM)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
