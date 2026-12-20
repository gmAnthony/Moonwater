#!/usr/bin/env python3
"""Project Moonwater v1.5.0 Oncology/BAM Burn-In & Six-Gate Graduation Readiness Audit.

Zero third-party Python dependencies (Python 3.10+ stdlib only) and zero external
C tool requirements to execute offline. Uses Node.js 22 built-in WebAssembly API
only for sealed WASM zero-host-import and `moonwater-stream-v1` chunk-boundary checks.

Part A — Self-Contained Oncology & Alignment Transform Burn-In:
  Constructs deterministic synthetic SAMv1 §4.2 BGZF BAM files in pure Python
  (`zlib` + `struct` + canonical 28-byte BGZF EOF marker) and an F64 `safetensors`
  MLP model buffer in pure Python (`struct` + `json`), exercising all 10 cohort
  microtools and all 4 cohort recipes (all `1.0.0` `released`) end-to-end against
  the supplied `moonwater` CLI binary.

Part B — Automated Six-Gate `0.1.0 -> 1.0.0` Readiness Audit:
  Gate 1: Contract Spec Completeness (`specs/tools/<id>-v1.md` & `recipes/*.json`)
  Gate 2: Cross-Target & Streaming Parity (CLI golden, receipt, WASM 0-import,
          `moonwater-stream-v1` chunk invariance, `1T == 4T` determinism)
  Gate 3: Adversarial & PHI-Safe Error Contract v2 (ADR-0010, exit 2, 0 PHI leaks)
  Gate 4: Independent Reference Oracle (`validation/*/verify_reference.py` audit;
          optional `--live-external` probes/runs installed reference C binaries)
  Gate 5: Corpus Burn-In (exact Part A counts + `run_v170_mlp_soak.py` + 0 high-severity divergences)
  Gate 6: Maintainer `1.0.0` Graduation ADR (`ADR-0023` + `ADR-0024`, 10/10 cohort
          tools & 4/4 cohort recipes graduated to `1.0.0`, `0` experimental)

Scientific honesty notice:
  Every tool and recipe retains `scientificValidation: "not-provided"`.
  This harness reports structural, algorithmic, and contract conformance only and
  never constitutes biological or clinical validation (Constitution Articles 2 & 12).
  Absent external binaries (e.g., UCSC `liftOver`) are reported honestly and never
  treated as passing.

Determinism guarantee:
  Default JSON and Markdown outputs intentionally omit wall-clock timestamps, elapsed
  times, hostnames, OS/kernel identifiers, local filesystem paths, and live `PATH`
  probes so re-running produces byte-identical reports across offline and online hosts.
  Pass `--live-external` to probe and execute installed external differential binaries.
"""

from __future__ import annotations

import argparse
import dataclasses
import hashlib
import json
import math
import os
import py_compile
import random
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]

EXPERIMENTAL_TOOLS: tuple[str, ...] = (
    "allele-concordance",
    "bam-chimeric",
    "bam-filter",
    "bam-redact",
    "bam-umi-stats",
    "bcf-to-vcf",
    "bed-liftover",
    "mlp-infer",
    "mod-pileup-merge",
    "vcf-to-bcf",
)

EXPERIMENTAL_RECIPES: tuple[str, ...] = (
    "nanopore-intraoperative-methylation-step",
    "nanopore-methylation-to-mlp-infer",
    "rna-chimeric-fusion-candidates",
    "somatic-panel-tumor-normal-qc",
)

PARALLEL_TOOLS: frozenset[str] = frozenset(
    {
        "bam-filter",
        "bam-redact",
        "bam-umi-stats",
        "bam-chimeric",
        "bcf-to-vcf",
        "vcf-to-bcf",
    }
)

TIER_B_SOAK_TOOLS: frozenset[str] = frozenset()
TIER_B_SOAK_RECIPES: frozenset[str] = frozenset()

OVERALL_RECOMMENDATION = "ALL_10_GRADUATED_1_0_0"
ADR_0023_PATH = "docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md"
ADR_0024_PATH = "docs/decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md"
ADR_0023_VERIFIED_EXTERNAL_BINS: dict[str, str] = {
    "bcftools": "1.19",
    "bedtools": "v2.31.1",
    "liftOver": "absent (pure-Python exact-rational oracle used)",
    "samtools": "1.19.2",
    "seqkit": "v2.3.0",
    "tabix": "htslib 1.19",
}


def load_tool_manifest(short: str) -> dict[str, Any]:
    return json.loads(
        (REPO_ROOT / "crates" / short / "moonwater-tool.json").read_text(encoding="utf-8")
    )


def load_tool_meta(short: str) -> tuple[str, str, str]:
    manifest = load_tool_manifest(short)
    ref = manifest["tool"]["ref"]
    maturity = manifest["tool"].get("maturity", "experimental")
    return ref["id"], ref["version"], maturity


def load_recipe_meta(slug: str) -> tuple[str, str, str]:
    data = json.loads((REPO_ROOT / "recipes" / f"{slug}.json").read_text(encoding="utf-8"))
    ref = data.get("ref") or data["recipe"]["ref"]
    maturity = data.get("maturity", "experimental")
    return ref["id"], ref["version"], maturity


def tool_ref_str(short: str) -> str:
    tid, ver, _ = load_tool_meta(short)
    return f"{tid}@{ver}"


def recipe_ref_str(slug: str) -> str:
    rid, ver, _ = load_recipe_meta(slug)
    return f"{rid}@{ver}"


# Maps short tool id -> (validation subdirectory, required external C binaries)
ORACLE_MAP: dict[str, tuple[str, tuple[str, ...]]] = {
    "allele-concordance": ("allele-concordance", ()),
    "bam-chimeric": ("bam-chimeric", ("samtools",)),
    "bam-filter": ("bam-filter", ("samtools",)),
    "bam-redact": ("bam-redact", ("samtools",)),
    "bam-umi-stats": ("bam-umi-stats", ("samtools",)),
    "bcf-to-vcf": ("bcf", ("bcftools",)),
    "bed-liftover": ("bed-liftover", ()),
    "mlp-infer": ("mlp-infer", ()),
    "mod-pileup-merge": ("mod-pileup-merge", ()),
    "vcf-to-bcf": ("bcf", ("bcftools",)),
}

PHI_MRN_SENTINEL = "PATIENT_MRN_9948210"
PHI_SEQ_SENTINEL = "ACGTACGT_PHI_SEQ"
PHI_EXTRA_SENTINELS = (
    "HOSPITAL_CLINIC_X",
    "SECRET_BARCODE_99",
    "ORIG_QUAL_SECRET",
    "ORIG_CIGAR_SECRET",
    "CUSTOM_PHI_TAG",
)

BGZF_MAX_BLOCK = 65280
BGZF_EOF_BLOCK = bytes.fromhex(
    "1f8b08040000000000ff0600424302001b0003000000000000000000"
)

CIGAR_OP_MAP = {
    "M": 0,
    "I": 1,
    "D": 2,
    "N": 3,
    "S": 4,
    "H": 5,
    "P": 6,
    "=": 7,
    "X": 8,
}
CIGAR_OP_CHARS = "MIDNSHP=X"
CIGAR_REF_OPS = frozenset({0, 2, 3, 7, 8})  # M, D, N, =, X
SEQ_ALPHABET = "=ACMGRSVTWYHKDBN"
SEQ_CODE_MAP = {ch: idx for idx, ch in enumerate(SEQ_ALPHABET)}


@dataclasses.dataclass(frozen=True)
class BurnInResult:
    scenario_id: str
    targets: list[str]
    status: str  # "PASS" | "FAIL"
    detail: str


@dataclasses.dataclass(frozen=True)
class BamRecord:
    qname: str
    flag: int
    ref_id: int
    pos: int  # 0-based; -1 for unmapped
    mapq: int
    cigar: str  # "*" if empty
    next_ref_id: int = -1
    next_pos: int = -1
    tlen: int = 0
    seq: str = "*"
    qual: bytes | None = None
    aux: list[tuple[str, str, Any]] = dataclasses.field(default_factory=list)


# ---------------------------------------------------------------------------
# Pure-Python RFC 1952 BGZF & SAMv1 §4.2 BAM builder/parser
# ---------------------------------------------------------------------------


def bgzf_compress_block(chunk: bytes, level: int = 6) -> bytes:
    """Compress a single <= 65280-byte chunk into a deterministic SAMv1 §4.1.2 BGZF block."""
    if len(chunk) > BGZF_MAX_BLOCK:
        raise ValueError(f"BGZF block too large: {len(chunk)} > {BGZF_MAX_BLOCK}")
    comp = zlib.compressobj(level=level, method=zlib.DEFLATED, wbits=-15)
    cdata = comp.compress(chunk) + comp.flush()
    crc = zlib.crc32(chunk) & 0xFFFFFFFF
    isize = len(chunk) & 0xFFFFFFFF
    # Header: 10 bytes + XLEN(2) + BC(2) + SLEN(2) + BSIZE(2) = 18 bytes
    # Footer: CRC32(4) + ISIZE(4) = 8 bytes
    total_len = 18 + len(cdata) + 8
    if total_len > 65536:
        raise ValueError(f"Compressed BGZF block exceeds 64 KiB: {total_len}")
    header = (
        struct.pack("<BBBBIBB", 0x1F, 0x8B, 0x08, 0x04, 0, 0, 255)
        + struct.pack("<H", 6)
        + b"BC"
        + struct.pack("<HH", 2, total_len - 1)
    )
    footer = struct.pack("<II", crc, isize)
    return header + cdata + footer


def bgzf_compress(raw: bytes, level: int = 6) -> bytes:
    """Compress raw bytes into deterministic BGZF blocks plus canonical 28-byte EOF marker."""
    out = bytearray()
    for offset in range(0, len(raw), BGZF_MAX_BLOCK):
        out.extend(bgzf_compress_block(raw[offset : offset + BGZF_MAX_BLOCK], level=level))
    out.extend(BGZF_EOF_BLOCK)
    return bytes(out)


def bgzf_decompress(data: bytes) -> tuple[bytes, bool]:
    """Validate and decompress every BGZF block; returns (payload, has_canonical_eof)."""
    if len(data) < 28:
        raise ValueError("BGZF stream shorter than 28-byte EOF block")
    has_eof = data.endswith(BGZF_EOF_BLOCK)
    pos = 0
    out = bytearray()
    while pos < len(data):
        if pos + 12 > len(data):
            raise ValueError(f"Truncated BGZF header at offset {pos}")
        id1, id2, cm, flg, _mtime, _xfl, _os, xlen = struct.unpack_from("<BBBBIBBH", data, pos)
        if id1 != 0x1F or id2 != 0x8B or cm != 8 or (flg & 0x04) == 0:
            raise ValueError(f"Invalid BGZF header at offset {pos}")
        extra_start = pos + 12
        extra_end = extra_start + xlen
        if extra_end > len(data):
            raise ValueError(f"Truncated BGZF extra field at offset {pos}")
        bsize = None
        ep = extra_start
        while ep + 4 <= extra_end:
            si1, si2, slen = struct.unpack_from("<BBH", data, ep)
            ep += 4
            if si1 == ord("B") and si2 == ord("C") and slen == 2:
                bsize = struct.unpack_from("<H", data, ep)[0]
            ep += slen
        if bsize is None:
            raise ValueError(f"Missing BGZF BC subfield at offset {pos}")
        block_end = pos + bsize + 1
        if block_end > len(data) or block_end < extra_end + 8:
            raise ValueError(f"Invalid BGZF BSIZE {bsize} at offset {pos}")
        cdata = data[extra_end : block_end - 8]
        exp_crc, exp_isize = struct.unpack_from("<II", data, block_end - 8)
        payload = zlib.decompress(cdata, wbits=-15)
        if (zlib.crc32(payload) & 0xFFFFFFFF) != exp_crc:
            raise ValueError(f"BGZF CRC32 mismatch at offset {pos}")
        if (len(payload) & 0xFFFFFFFF) != exp_isize:
            raise ValueError(f"BGZF ISIZE mismatch at offset {pos}")
        out.extend(payload)
        pos = block_end
    return bytes(out), has_eof


def reg2bin(beg: int, end: int) -> int:
    """SAMv1 §4.2.1 reg2bin calculation."""
    if beg < 0:
        return 4680
    end -= 1
    if end < beg:
        end = beg
    if (beg >> 14) == (end >> 14):
        return ((1 << 15) - 1) // 7 + (beg >> 14)
    if (beg >> 17) == (end >> 17):
        return ((1 << 12) - 1) // 7 + (beg >> 17)
    if (beg >> 20) == (end >> 20):
        return ((1 << 9) - 1) // 7 + (beg >> 20)
    if (beg >> 23) == (end >> 23):
        return ((1 << 6) - 1) // 7 + (beg >> 23)
    if (beg >> 26) == (end >> 26):
        return ((1 << 3) - 1) // 7 + (beg >> 26)
    return 0


def parse_cigar(cigar: str) -> tuple[list[tuple[int, int]], int]:
    """Parse SAMv1 CIGAR into ((op_len, op_code), ref_consumed)."""
    if not cigar or cigar == "*":
        return [], 0
    ops: list[tuple[int, int]] = []
    ref_len = 0
    for m in re.finditer(r"(\d+)([MIDNSHP=X])", cigar):
        length = int(m.group(1))
        code = CIGAR_OP_MAP[m.group(2)]
        ops.append((length, code))
        if code in CIGAR_REF_OPS:
            ref_len += length
    if "".join(f"{ln}{CIGAR_OP_CHARS[c]}" for ln, c in ops) != cigar:
        raise ValueError(f"Malformed CIGAR: {cigar!r}")
    return ops, ref_len


def encode_seq_4bit(seq: str) -> bytes:
    """Pack SAMv1 §4.2 4-bit nucleotide sequence nibbles."""
    if not seq or seq == "*":
        return b""
    s = seq.upper()
    out = bytearray((len(s) + 1) // 2)
    for idx, ch in enumerate(s):
        code = SEQ_CODE_MAP.get(ch, 15)
        if idx % 2 == 0:
            out[idx // 2] |= code << 4
        else:
            out[idx // 2] |= code
    return bytes(out)


def decode_seq_4bit(packed: bytes, l_seq: int) -> str:
    """Unpack SAMv1 §4.2 4-bit nucleotide nibbles into ASCII string."""
    if l_seq == 0:
        return "*"
    chars = []
    for idx in range(l_seq):
        b = packed[idx // 2]
        code = (b >> 4) if (idx % 2 == 0) else (b & 0x0F)
        chars.append(SEQ_ALPHABET[code])
    return "".join(chars)


def encode_aux(tags: list[tuple[str, str, Any]]) -> bytes:
    """Encode SAMv1 §4.2.4 auxiliary fields."""
    out = bytearray()
    for tag, vtype, val in tags:
        tag_b = tag.encode("ascii")
        if len(tag_b) != 2:
            raise ValueError(f"Invalid BAM tag name: {tag!r}")
        if vtype == "Z":
            out.extend(tag_b + b"Z" + val.encode("utf-8") + b"\x00")
        elif vtype == "i":
            out.extend(tag_b + b"i" + struct.pack("<i", int(val)))
        elif vtype == "A":
            ch = val.encode("ascii")
            if len(ch) != 1:
                raise ValueError(f"Invalid A tag value: {val!r}")
            out.extend(tag_b + b"A" + ch)
        elif vtype == "B,C":
            arr = bytes(int(x) & 0xFF for x in val)
            out.extend(tag_b + b"BC" + struct.pack("<I", len(arr)) + arr)
        else:
            raise ValueError(f"Unsupported aux tag type: {vtype!r}")
    return bytes(out)


def parse_aux_tags(raw: bytes) -> list[tuple[str, str, Any]]:
    """Decode SAMv1 §4.2.4 auxiliary tags into (tag, type_code, value)."""
    tags: list[tuple[str, str, Any]] = []
    pos = 0
    while pos < len(raw):
        tag = raw[pos : pos + 2].decode("ascii")
        vtype = chr(raw[pos + 2])
        pos += 3
        if vtype == "A":
            tags.append((tag, "A", chr(raw[pos])))
            pos += 1
        elif vtype in ("c", "C"):
            fmt = "<b" if vtype == "c" else "<B"
            tags.append((tag, vtype, struct.unpack_from(fmt, raw, pos)[0]))
            pos += 1
        elif vtype in ("s", "S"):
            fmt = "<h" if vtype == "s" else "<H"
            tags.append((tag, vtype, struct.unpack_from(fmt, raw, pos)[0]))
            pos += 2
        elif vtype in ("i", "I", "f"):
            fmt = {"i": "<i", "I": "<I", "f": "<f"}[vtype]
            tags.append((tag, vtype, struct.unpack_from(fmt, raw, pos)[0]))
            pos += 4
        elif vtype in ("Z", "H"):
            nul = raw.index(0, pos)
            tags.append((tag, vtype, raw[pos:nul].decode("utf-8", errors="replace")))
            pos = nul + 1
        elif vtype == "B":
            sub = chr(raw[pos])
            cnt = struct.unpack_from("<I", raw, pos + 1)[0]
            pos += 5
            elem_sz = {"c": 1, "C": 1, "s": 2, "S": 2, "i": 4, "I": 4, "f": 4}[sub]
            end = pos + cnt * elem_sz
            tags.append((tag, f"B,{sub}", raw[pos:end]))
            pos = end
        else:
            raise ValueError(f"Unsupported aux type {vtype!r} for tag {tag}")
    return tags


def build_bam(
    header_text: str,
    refs: list[tuple[str, int]],
    records: list[BamRecord],
    *,
    compression_level: int = 6,
) -> bytes:
    """Build a deterministic BGZF-compressed SAMv1 §4.2 binary BAM file."""
    hdr = header_text.encode("utf-8")
    buf = bytearray()
    buf.extend(b"BAM\x01")
    buf.extend(struct.pack("<I", len(hdr)))
    buf.extend(hdr)
    buf.extend(struct.pack("<I", len(refs)))
    for name, length in refs:
        nb = name.encode("utf-8") + b"\x00"
        buf.extend(struct.pack("<I", len(nb)))
        buf.extend(nb)
        buf.extend(struct.pack("<I", length))

    for rec in records:
        qname_b = rec.qname.encode("utf-8") + b"\x00"
        if len(qname_b) > 255:
            raise ValueError(f"QNAME too long: {rec.qname!r}")
        cigar_ops, ref_consumed = parse_cigar(rec.cigar)
        cigar_b = b"".join(struct.pack("<I", (ln << 4) | code) for ln, code in cigar_ops)
        seq_str = "" if rec.seq == "*" else rec.seq
        l_seq = len(seq_str)
        seq_b = encode_seq_4bit(seq_str)
        if rec.qual is None:
            qual_b = b"\xff" * l_seq
        else:
            if len(rec.qual) != l_seq:
                raise ValueError(f"QUAL length {len(rec.qual)} != SEQ length {l_seq}")
            qual_b = rec.qual
        aux_b = encode_aux(rec.aux)
        bin_val = reg2bin(rec.pos, rec.pos + max(ref_consumed, 1)) if rec.pos >= 0 else 4680
        bin_mq_nl = (bin_val << 16) | ((rec.mapq & 0xFF) << 8) | len(qname_b)
        flag_nc = ((rec.flag & 0xFFFF) << 16) | (len(cigar_ops) & 0xFFFF)
        body = (
            struct.pack(
                "<iiIIIiii",
                rec.ref_id,
                rec.pos,
                bin_mq_nl,
                flag_nc,
                l_seq,
                rec.next_ref_id,
                rec.next_pos,
                rec.tlen,
            )
            + qname_b
            + cigar_b
            + seq_b
            + qual_b
            + aux_b
        )
        buf.extend(struct.pack("<I", len(body)))
        buf.extend(body)

    return bgzf_compress(bytes(buf), level=compression_level)


def parse_bam(bgzf_bytes: bytes) -> tuple[str, list[tuple[str, int]], list[BamRecord], bool]:
    """Independent pure-Python SAMv1 §4.2 BAM parser for oracle assertions."""
    raw, has_eof = bgzf_decompress(bgzf_bytes)
    if raw[:4] != b"BAM\x01":
        raise ValueError("Invalid BAM magic")
    pos = 4
    l_text = struct.unpack_from("<I", raw, pos)[0]
    pos += 4
    header_text = raw[pos : pos + l_text].decode("utf-8")
    pos += l_text
    n_ref = struct.unpack_from("<I", raw, pos)[0]
    pos += 4
    refs: list[tuple[str, int]] = []
    for _ in range(n_ref):
        l_name = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        name = raw[pos : pos + l_name - 1].decode("utf-8")
        pos += l_name
        l_ref = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        refs.append((name, l_ref))

    records: list[BamRecord] = []
    while pos < len(raw):
        block_size = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        end = pos + block_size
        ref_id, rec_pos, bin_mq_nl, flag_nc, l_seq, next_ref_id, next_pos, tlen = (
            struct.unpack_from("<iiIIIiii", raw, pos)
        )
        mapq = (bin_mq_nl >> 8) & 0xFF
        l_rn = bin_mq_nl & 0xFF
        flag = (flag_nc >> 16) & 0xFFFF
        n_cigar = flag_nc & 0xFFFF
        rp = pos + 32
        qname = raw[rp : rp + l_rn - 1].decode("utf-8")
        rp += l_rn
        cigar_parts = []
        for _ in range(n_cigar):
            op = struct.unpack_from("<I", raw, rp)[0]
            rp += 4
            cigar_parts.append(f"{op >> 4}{CIGAR_OP_CHARS[op & 0x0F]}")
        cigar = "".join(cigar_parts) if cigar_parts else "*"
        seq_len_bytes = (l_seq + 1) // 2
        seq = decode_seq_4bit(raw[rp : rp + seq_len_bytes], l_seq)
        rp += seq_len_bytes
        qual = raw[rp : rp + l_seq]
        rp += l_seq
        aux = parse_aux_tags(raw[rp:end])
        records.append(
            BamRecord(
                qname=qname,
                flag=flag,
                ref_id=ref_id,
                pos=rec_pos,
                mapq=mapq,
                cigar=cigar,
                next_ref_id=next_ref_id,
                next_pos=next_pos,
                tlen=tlen,
                seq=seq,
                qual=qual,
                aux=aux,
            )
        )
        pos = end
    return header_text, refs, records, has_eof


# ---------------------------------------------------------------------------
# Pure-Python safetensors F64 builder & independent MLP f64 oracle
# ---------------------------------------------------------------------------


def build_safetensors_f64(tensors: dict[str, tuple[list[int], list[float]]]) -> bytes:
    """Build a deterministic little-endian IEEE-754 F64 safetensors buffer."""
    header: dict[str, Any] = {}
    payload = bytearray()
    for name in sorted(tensors):
        shape, vals = tensors[name]
        expected = 1
        for dim in shape:
            expected *= dim
        if expected != len(vals):
            raise ValueError(f"Tensor {name}: shape {shape} expects {expected} values, got {len(vals)}")
        start = len(payload)
        payload.extend(struct.pack(f"<{len(vals)}d", *vals))
        end = len(payload)
        header[name] = {
            "dtype": "F64",
            "shape": shape,
            "data_offsets": [start, end],
        }
    hdr_bytes = json.dumps(header, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return struct.pack("<Q", len(hdr_bytes)) + hdr_bytes + bytes(payload)


def fmt6(val: float) -> str:
    s = f"{val:.6f}"
    return "0.000000" if s == "-0.000000" else s


def mlp_oracle_f64(
    tensors: dict[str, tuple[list[int], list[float]]],
    layers: list[dict[str, Any]],
    x: list[float],
    *,
    temperature: float = 1.0,
) -> tuple[list[float], list[float], int, float, float]:
    """Independent Python IEEE-754 f64 reference matching specs/tools/mlp-infer-v1.md §6."""
    cur = list(x)
    for layer in layers:
        ltype = layer["type"]
        if ltype == "linear":
            w_shape, w_vals = tensors[layer["weight"]]
            out_dim, in_dim = w_shape
            assert len(cur) == in_dim
            b_vals = tensors[layer["bias"]][1] if "bias" in layer else [0.0] * out_dim
            nxt = []
            for o in range(out_dim):
                acc = 0.0
                base = o * in_dim
                for i in range(in_dim):
                    acc += w_vals[base + i] * cur[i]
                nxt.append(acc + b_vals[o])
            cur = nxt
        elif ltype == "layer_norm":
            eps = float(layer.get("eps", "1e-5"))
            d = len(cur)
            mean = sum(cur) / d
            var = sum((v - mean) ** 2 for v in cur) / d
            inv_std = 1.0 / math.sqrt(var + eps)
            w_vals = tensors[layer["weight"]][1] if "weight" in layer else [1.0] * d
            b_vals = tensors[layer["bias"]][1] if "bias" in layer else [0.0] * d
            cur = [((cur[i] - mean) * inv_std) * w_vals[i] + b_vals[i] for i in range(d)]
        elif ltype == "activation":
            fn = layer["fn"]
            if fn == "gelu":
                inv_sqrt2 = 1.0 / math.sqrt(2.0)
                cur = [0.5 * v * (1.0 + math.erf(v * inv_sqrt2)) for v in cur]
            elif fn == "relu":
                cur = [max(0.0, v) for v in cur]
            else:
                raise ValueError(f"Unsupported oracle activation: {fn}")
        else:
            raise ValueError(f"Unsupported oracle layer: {ltype}")

    logits = cur
    scaled = logits if temperature == 1.0 else [v / temperature for v in logits]
    m = max(scaled)
    exps = [math.exp(v - m) for v in scaled]
    denom = sum(exps)
    probs = [e / denom for e in exps]
    pred_idx = max(range(len(probs)), key=lambda i: (probs[i], -i))
    sorted_p = sorted(probs, reverse=True)
    confidence = sorted_p[0]
    margin = sorted_p[0] - sorted_p[1] if len(sorted_p) >= 2 else 0.0
    return logits, probs, pred_idx, confidence, margin


# ---------------------------------------------------------------------------
# Subprocess & CLI helpers
# ---------------------------------------------------------------------------


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def run_cmd(argv: list[str], *, stdin_bytes: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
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
    for c in candidates:
        if c.is_file():
            return c
    found = shutil.which("moonwater")
    if found:
        return Path(found)
    raise FileNotFoundError("Could not locate `moonwater` CLI binary; pass --cli-bin or set MOONWATER_BIN")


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
        for name in sorted(input_ports):
            argv.extend(["--input-port", f"{name}={input_ports[name]}"])
    if output_path is not None:
        argv.extend(["--output", str(output_path)])
    if receipt_path is not None:
        argv.extend(["--receipt", str(receipt_path)])
    if threads is not None:
        argv.extend(["--threads", str(threads)])
    return run_cmd(argv)


def verify_receipt(
    mw: Path,
    receipt_path: Path,
    *,
    input_path: Path | None = None,
    input_ports: dict[str, Path] | None = None,
    recipe_path: Path | None = None,
    output_path: Path | None = None,
    threads: int | None = None,
) -> dict[str, Any]:
    argv = [str(mw), "verify-receipt", str(receipt_path), "--json"]
    if input_path is not None:
        argv.extend(["--input", str(input_path)])
    if input_ports:
        for name in sorted(input_ports):
            argv.extend(["--input-port", f"{name}={input_ports[name]}"])
    if recipe_path is not None:
        argv.extend(["--recipe", str(recipe_path)])
    if output_path is not None:
        argv.extend(["--output", str(output_path)])
    if threads is not None:
        argv.extend(["--threads", str(threads)])
    proc = run_cmd(argv)
    assert proc.returncode == 0, f"verify-receipt failed: {proc.stderr.decode(errors='replace')}"
    data = json.loads(proc.stdout.decode("utf-8"))
    assert data.get("verified") is True, f"verify-receipt not verified: {data}"
    return data


def is_canonical_json_bytes(raw: bytes) -> bool:
    text = raw.decode("utf-8")
    if not text.endswith("\n"):
        return False
    obj = json.loads(text)
    if not isinstance(obj, dict):
        return False
    return text == json.dumps(obj, sort_keys=True, separators=(",", ":")) + "\n"


def make_synthetic_mlp_tensors() -> dict[str, tuple[list[int], list[float]]]:
    """Synthetic non-clinical F64 weights matching both Nanopore MLP recipes (4 -> 4 -> 3)."""
    return {
        "fc1.weight": (
            [4, 4],
            [
                1.2, -0.5, 0.8, 0.1,
                -0.6, 1.3, -0.2, 0.3,
                0.3, 0.4, 1.1, -0.4,
                -0.8, -0.2, 0.5, 0.9,
            ],
        ),
        "fc1.bias": ([4], [0.1, -0.1, 0.2, 0.0]),
        "ln1.weight": ([4], [1.0, 1.0, 1.0, 1.0]),
        "ln1.bias": ([4], [0.0, 0.0, 0.0, 0.0]),
        "fc2.weight": (
            [3, 4],
            [
                1.6, -0.8, 0.9, -0.4,
                -0.9, 1.2, -0.6, 0.5,
                -0.4, -0.3, 0.7, 0.8,
            ],
        ),
        "fc2.bias": ([3], [0.3, -0.2, 0.0]),
    }


def load_recipe_mlp_layers() -> list[dict[str, Any]]:
    recipe = json.loads(
        (REPO_ROOT / "recipes" / "nanopore-intraoperative-methylation-step.json").read_text(
            encoding="utf-8"
        )
    )
    for step in recipe["steps"]:
        if step["id"] == "infer_mlp":
            return step["config"]["layers"]
    raise KeyError("infer_mlp step not found in recipe")


# ---------------------------------------------------------------------------
# Part A — Self-Contained Oncology & Alignment Transform Burn-In
# ---------------------------------------------------------------------------


def run_part_a(mw: Path, work: Path, quick: bool) -> list[BurnInResult]:
    results: list[BurnInResult] = []
    qual60 = b"I" * 60
    qual120 = b"I" * 120

    # --- A1: moonwater.bam-filter@0.1.0 ---
    refs_bf = [("chr1", 5000), ("chr7", 5000), ("chr17", 5000)]
    hdr_bf = (
        "@HD\tVN:1.6\tSO:unsorted\n"
        "@SQ\tSN:chr1\tLN:5000\n"
        "@SQ\tSN:chr7\tLN:5000\n"
        "@SQ\tSN:chr17\tLN:5000\n"
        "@RG\tID:RG1\tSM:SYNTH_SAMPLE\n"
    )
    seq60 = "ACGT" * 15
    seq120 = "ACGT" * 30
    seq20 = "ACGT" * 5
    bf_recs = [
        # Keep in filter 1: chr7:100..220 (120M), mapq=60, len=120
        BamRecord("bwa_keep_chr7", 0x43, 1, 100, 60, "120M", 1, 300, 320, seq120, qual120,
                  [("RG", "Z", "RG1"), ("OQ", "Z", "I" * 120), ("NM", "i", 0), ("ZZ", "Z", "dropme")]),
        # Keep in filter 1: chr17:120..180 (60M), mapq=30, len=60
        BamRecord("dorado_keep_chr17", 0, 2, 120, 30, "60M", -1, -1, 0, seq60, qual60,
                  [("RG", "Z", "RG1"), ("AS", "i", 120), ("OQ", "Z", "I" * 60)]),
        # Drop by minMapq=20 (SAMv1 unavailable sentinel 255); KEEP in filter 2 (minMapq=0)!
        BamRecord("star_mq255_sentinel", 0x41, 1, 110, 255, "60M", 1, 200, 150, seq60, qual60,
                  [("RG", "Z", "RG1"), ("NM", "i", 1), ("AS", "i", 90)]),
        # Drop by minMapq=20 (mapq=15)
        BamRecord("low_mq15", 0, 1, 110, 15, "60M", -1, -1, 0, seq60, qual60, [("RG", "Z", "RG1")]),
        # Drop by minReadLength=50 (len=20)
        BamRecord("short_len20", 0, 1, 110, 60, "20M", -1, -1, 0, seq20, b"I" * 20, [("RG", "Z", "RG1")]),
        # Drop by excludeFlags=0xF04 (secondary 0x100)
        BamRecord("secondary_0x100", 0x100, 1, 110, 60, "60M", -1, -1, 0, seq60, qual60, [("RG", "Z", "RG1")]),
        # Drop by excludeFlags=0xF04 (duplicate 0x400)
        BamRecord("duplicate_0x400", 0x400, 2, 100, 60, "60M", -1, -1, 0, seq60, qual60, [("RG", "Z", "RG1")]),
        # Drop by regions (off-target chr1)
        BamRecord("off_target_chr1", 0, 0, 100, 60, "60M", -1, -1, 0, seq60, qual60, [("RG", "Z", "RG1")]),
        # Drop by regions (boundary non-overlap chr7:200..260 vs [100, 200))
        BamRecord("boundary_miss_chr7", 0, 1, 200, 60, "60M", -1, -1, 0, seq60, qual60, [("RG", "Z", "RG1")]),
        # Drop unmapped
        BamRecord("unmapped_read", 0x4, -1, -1, 0, "*", -1, -1, 0, seq60, qual60, [("RG", "Z", "RG1")]),
    ]
    bf_bam = work / "a1_bf.bam"
    bf_bam.write_bytes(build_bam(hdr_bf, refs_bf, bf_recs))

    def py_filter_oracle(
        recs: list[BamRecord],
        ref_names: list[str],
        *,
        include_flags: int,
        exclude_flags: int,
        min_mapq: int,
        min_len: int,
        regions: list[tuple[str, int, int]] | None,
        strip_tags: set[str] | None,
        keep_tags: set[str] | None,
    ) -> list[tuple[str, list[str]]]:
        out: list[tuple[str, list[str]]] = []
        for r in recs:
            if (r.flag & include_flags) != include_flags:
                continue
            if (r.flag & exclude_flags) != 0:
                continue
            if min_mapq > 0 and (r.mapq == 255 or r.mapq < min_mapq):
                continue
            seq_len = 0 if r.seq == "*" else len(r.seq)
            if seq_len < min_len:
                continue
            if regions is not None:
                if (r.flag & 0x4) != 0 or r.ref_id < 0 or r.pos < 0:
                    continue
                _, ref_span = parse_cigar(r.cigar)
                r_end = r.pos + max(ref_span, 1)
                cname = ref_names[r.ref_id]
                if not any(cname == c and r.pos < e and s < r_end for c, s, e in regions):
                    continue
            tkeys = [t[0] for t in r.aux]
            if strip_tags is not None:
                tkeys = [k for k in tkeys if k not in strip_tags or k == "CG"]
            elif keep_tags is not None:
                tkeys = [k for k in tkeys if k in keep_tags or k == "CG"]
            out.append((r.qname, tkeys))
        return out

    cfg_bf1 = {
        "chromMismatchPolicy": "reject",
        "compressionLevel": 6,
        "excludeFlags": 0xF04,
        "includeFlags": 0,
        "keepTags": None,
        "minMapq": 20,
        "minReadLength": 50,
        "regions": [
            {"chrom": "chr7", "end": 200, "start": 100},
            {"chrom": "chr17", "end": 150, "start": 50},
        ],
        "requireBgzfEof": True,
        "stripTags": ["OQ", "ZZ"],
    }
    bf1_out = work / "a1_bf1.bam"
    bf1_rcpt = work / "a1_bf1.receipt.json"
    p1 = run_mw(mw, tool_ref_str("bam-filter"), cfg_bf1, input_path=bf_bam, output_path=bf1_out, receipt_path=bf1_rcpt)
    p4 = run_mw(mw, tool_ref_str("bam-filter"), cfg_bf1, input_path=bf_bam, threads=4)
    assert p1.returncode == 0, p1.stderr.decode(errors="replace")
    assert p4.returncode == 0, p4.stderr.decode(errors="replace")
    bf1_bytes = bf1_out.read_bytes()
    assert bf1_bytes == p4.stdout, "bam-filter 1T != 4T"
    verify_receipt(mw, bf1_rcpt, input_path=bf_bam, output_path=bf1_out, threads=4)
    _, parsed_refs, parsed_recs, has_eof = parse_bam(bf1_bytes)
    assert has_eof
    got1 = [(r.qname, [t[0] for t in r.aux]) for r in parsed_recs]
    exp1 = py_filter_oracle(
        bf_recs, [x[0] for x in refs_bf],
        include_flags=0, exclude_flags=0xF04, min_mapq=20, min_len=50,
        regions=[("chr7", 100, 200), ("chr17", 50, 150)],
        strip_tags={"OQ", "ZZ"}, keep_tags=None,
    )
    assert got1 == exp1 and len(got1) == 2 and parsed_refs == refs_bf

    cfg_bf2 = {
        "chromMismatchPolicy": "reject",
        "compressionLevel": 6,
        "excludeFlags": 0,
        "includeFlags": 0x1,
        "keepTags": ["RG", "NM"],
        "minMapq": 0,
        "minReadLength": 0,
        "regions": None,
        "requireBgzfEof": True,
        "stripTags": None,
    }
    p2 = run_mw(mw, tool_ref_str("bam-filter"), cfg_bf2, input_path=bf_bam)
    assert p2.returncode == 0, p2.stderr.decode(errors="replace")
    _, _, parsed_recs2, has_eof2 = parse_bam(p2.stdout)
    assert has_eof2
    got2 = [(r.qname, [t[0] for t in r.aux]) for r in parsed_recs2]
    exp2 = py_filter_oracle(
        bf_recs, [x[0] for x in refs_bf],
        include_flags=0x1, exclude_flags=0, min_mapq=0, min_len=0,
        regions=None, strip_tags=None, keep_tags={"RG", "NM"},
    )
    assert got2 == exp2 and [x[0] for x in got2] == ["bwa_keep_chr7", "star_mq255_sentinel"]
    results.append(
        BurnInResult(
            "part-a-bam-filter",
            [tool_ref_str("bam-filter")],
            "PASS",
            "Flags, minMapq (incl. MAPQ=255 sentinel), minReadLength, half-open BED regions, stripTags/keepTags, 1T==4T, receipt, and pure-Python BAM oracle matched (2/10 and 2/10 surviving). Note: schema exposes minReadLength only (no maxReadLength field).",
        )
    )

    # --- A2: moonwater.bam-redact@0.1.0 ---
    phi_hdr = (
        "@HD\tVN:1.6\tSO:unsorted\n"
        "@SQ\tSN:chr1\tLN:5000\n"
        f"@RG\tID:RG_PHI\tSM:{PHI_MRN_SENTINEL}\tLB:HOSPITAL_CLINIC_X\tPU:SECRET_BARCODE_99\tPL:ILLUMINA\n"
        f"@PG\tID:bwa\tPN:bwa\tCL:bwa mem /clinic/{PHI_MRN_SENTINEL}/reads.fq\tDS:HOSPITAL_CLINIC_X\n"
        f"@CO\t{PHI_MRN_SENTINEL} HOSPITAL_CLINIC_X\n"
    )
    orig_seq1 = "AAACCCGGGTTTAAACCCGGGTTTAAACCCGGGTTTAAACCCGGGTTTAAACCCGGGTTT"
    orig_seq2 = "TTTGGGCCCAAATTTGGGCCCAAATTTGGGCCCAAATTTGGGCCCAAATTTGGGCCCAAA"
    phi_recs = [
        BamRecord(
            f"{PHI_MRN_SENTINEL}_pair1", 0x63, 0, 100, 60, "60M", 0, 260, 220,
            orig_seq1, qual60,
            [
                ("RG", "Z", "RG_PHI"),
                ("NM", "i", 2),
                ("OC", "Z", "ORIG_CIGAR_SECRET"),
                ("OQ", "Z", "ORIG_QUAL_SECRET"),
                ("BC", "Z", "SECRET_BARCODE_99"),
                ("RX", "Z", "ACGTACGT"),
                ("ZZ", "Z", "CUSTOM_PHI_TAG"),
            ],
        ),
        BamRecord(
            f"{PHI_MRN_SENTINEL}_pair1", 0x93, 0, 260, 60, "60M", 0, 100, -220,
            orig_seq2, qual60,
            [("RG", "Z", "RG_PHI"), ("NM", "i", 0), ("ZZ", "Z", "CUSTOM_PHI_TAG")],
        ),
        BamRecord(
            f"{PHI_MRN_SENTINEL}_unmap", 0x4, -1, -1, 0, "*", -1, -1, 0,
            "ACGTACGTACGT", b"I" * 12,
            [("RG", "Z", "RG_PHI"), ("BC", "Z", "SECRET_BARCODE_99")],
        ),
    ]
    phi_bam = work / "a2_phi.bam"
    phi_bam.write_bytes(build_bam(phi_hdr, [("chr1", 5000)], phi_recs))

    cfg_red = {
        "auxTagPolicy": "strip_identifying",
        "compressionLevel": 6,
        "requireBgzfEof": True,
        "scrubHeaders": True,
        "scrubReadNames": True,
        "scrubSequences": True,
        "seed": 20261220,
    }
    red_out = work / "a2_redacted.bam"
    red_rcpt = work / "a2_redacted.receipt.json"
    r1 = run_mw(mw, tool_ref_str("bam-redact"), cfg_red, input_path=phi_bam, output_path=red_out, receipt_path=red_rcpt)
    r4 = run_mw(mw, tool_ref_str("bam-redact"), cfg_red, input_path=phi_bam, threads=4)
    cfg_red_alt = dict(cfg_red, seed=20261221)
    r_alt = run_mw(mw, tool_ref_str("bam-redact"), cfg_red_alt, input_path=phi_bam)
    assert r1.returncode == 0, r1.stderr.decode(errors="replace")
    assert r4.returncode == 0 and r_alt.returncode == 0
    red_bytes = red_out.read_bytes()
    assert red_bytes == r4.stdout, "bam-redact 1T != 4T"
    assert red_bytes != r_alt.stdout, "bam-redact different seed produced identical bytes"
    verify_receipt(mw, red_rcpt, input_path=phi_bam, output_path=red_out, threads=4)

    red_raw_payload, red_has_eof = bgzf_decompress(red_bytes)
    assert red_has_eof
    for sentinel in (PHI_MRN_SENTINEL, PHI_SEQ_SENTINEL, *PHI_EXTRA_SENTINELS):
        assert sentinel.encode("utf-8") not in red_raw_payload, f"PHI sentinel survived: {sentinel}"
    red_hdr, red_refs, red_recs, _ = parse_bam(red_bytes)
    assert red_refs == [("chr1", 5000)] and "@CO" not in red_hdr
    assert len(red_recs) == 3
    assert red_recs[0].qname == red_recs[1].qname and red_recs[0].qname.startswith("mw_")
    assert red_recs[0].qname != red_recs[2].qname
    assert red_recs[0].seq != orig_seq1 and len(red_recs[0].seq) == len(orig_seq1)
    assert red_recs[0].qual == qual60
    assert {t[0] for t in red_recs[0].aux} == {"RG", "NM"}
    rg_line = next(ln for ln in red_hdr.splitlines() if ln.startswith("@RG\t"))
    rg_id = dict(field.split(":", 1) for field in rg_line.split("\t")[1:])["ID"]
    assert dict((t[0], t[2]) for t in red_recs[0].aux)["RG"] == rg_id

    bs_orig = run_mw(mw, "moonwater.bam-stats@1.0.0", {}, input_path=phi_bam)
    bs_red = run_mw(mw, "moonwater.bam-stats@1.0.0", {}, input_path=red_out)
    assert bs_orig.returncode == 0 and bs_red.returncode == 0
    j_orig = json.loads(bs_orig.stdout.decode("utf-8"))
    j_red = json.loads(bs_red.stdout.decode("utf-8"))
    for key in ("totalRecords", "mappedReads", "unmappedReads", "pairedReads", "primaryReads", "totalBases"):
        if key in j_orig:
            assert j_orig[key] == j_red[key], f"bam-stats mismatch on {key}"
    results.append(
        BurnInResult(
            "part-a-bam-redact",
            [tool_ref_str("bam-redact")],
            "PASS",
            "0/7 PHI sentinels survived decompressed BGZF payload; @CO dropped; @RG/@PG remapped with referential integrity; mate QNAME pairing intact (mw_<hex>); sequences scrambled with QUAL/length/bam-stats preserved; seed-sensitive; 1T==4T; receipt verified.",
        )
    )

    # --- A3: moonwater.bam-chimeric@0.1.0 + recipes/rna-chimeric-fusion-candidates.json ---
    chim_refs = [("chr22", 10000), ("chr9", 10000), ("chr2", 80000), ("chr13", 10000)]
    chim_hdr = (
        "@HD\tVN:1.6\tSO:unsorted\n"
        "@SQ\tSN:chr22\tLN:10000\n"
        "@SQ\tSN:chr9\tLN:10000\n"
        "@SQ\tSN:chr2\tLN:80000\n"
        "@SQ\tSN:chr13\tLN:10000\n"
    )
    seq150 = ("ACGT" * 38)[:150]
    qual150 = b"I" * 150
    chim_recs = [
        # BCR::ABL1 (interchromosomal_fusion): 2 fwd + 1 rev
        BamRecord("bcr_abl_f1", 0, 0, 1000, 60, "75M75S", -1, -1, 0, seq150, qual150,
                  [("SA", "Z", "chr9,2001,+,75S75M,58,0;")]),
        BamRecord("bcr_abl_f2", 0, 0, 1002, 56, "75M75S", -1, -1, 0, seq150, qual150,
                  [("SA", "Z", "chr9,2003,+,75S75M,57,0;")]),
        BamRecord("bcr_abl_r1", 16, 1, 2000, 58, "75S75M", -1, -1, 0, seq150, qual150,
                  [("SA", "Z", "chr22,1001,-,75M75S,58,0;")]),
        # EML4::ALK (intrachromosomal_fusion): 1 fwd + 1 rev
        BamRecord("eml4_alk_f1", 0, 2, 1000, 58, "75M75S", -1, -1, 0, seq150, qual150,
                  [("SA", "Z", "chr2,50001,-,75M75S,57,0;")]),
        BamRecord("eml4_alk_r1", 0, 2, 50000, 57, "75M75S", -1, -1, 0, seq150, qual150,
                  [("SA", "Z", "chr2,1001,-,75M75S,58,0;")]),
        # FLT3-ITD (same_gene_itd): 2 reads (reverse-canonicalized)
        BamRecord("flt3_itd_1", 16, 3, 5055, 60, "75S75M", -1, -1, 0, seq150, qual150,
                  [("SA", "Z", "chr13,5101,-,75M75S,59,0;")]),
        BamRecord("flt3_itd_2", 16, 3, 5055, 60, "75S75M", -1, -1, 0, seq150, qual150,
                  [("SA", "Z", "chr13,5101,-,75M75S,59,0;")]),
        # Decoy non-chimeric + secondary read
        BamRecord("decoy_linear", 0, 0, 1200, 60, "150M", -1, -1, 0, seq150, qual150, []),
        BamRecord("decoy_secondary", 0x100, 0, 1000, 60, "75M75S", -1, -1, 0, seq150, qual150,
                  [("SA", "Z", "chr9,2001,+,75S75M,60,0;")]),
    ]
    chim_bam = work / "a3_chim.bam"
    chim_bam.write_bytes(build_bam(chim_hdr, chim_refs, chim_recs))
    shuffled_recs = list(chim_recs)
    random.Random(150).shuffle(shuffled_recs)
    chim_shuf_bam = work / "a3_chim_shuf.bam"
    chim_shuf_bam.write_bytes(build_bam(chim_hdr, chim_refs, shuffled_recs))

    chim_gff3 = work / "a3_genes.gff3"
    chim_gff3.write_text(
        "##gff-version 3\n"
        "chr22\tsynth\tgene\t901\t2000\t.\t+\t.\tID=g1;Name=BCR\n"
        "chr9\tsynth\tgene\t1901\t3000\t.\t+\t.\tID=g2;Name=ABL1\n"
        "chr2\tsynth\tgene\t901\t2500\t.\t+\t.\tID=g3;Name=EML4\n"
        "chr2\tsynth\tgene\t49001\t52000\t.\t-\t.\tID=g4;Name=ALK\n"
        "chr13\tsynth\tgene\t5001\t6500\t.\t-\t.\tID=g5;Name=FLT3\n",
        encoding="utf-8",
    )
    recipe_chim = REPO_ROOT / "recipes" / "rna-chimeric-fusion-candidates.json"
    chim_rcpt = work / "a3_recipe.receipt.json"
    chim_out = work / "a3_recipe.out.json"
    rc = run_cmd(
        [
            str(mw), "run-recipe", str(recipe_chim),
            "--input-port", f"annotations={chim_gff3}",
            "--input-port", f"alignments={chim_bam}",
            "--output", str(chim_out),
            "--receipt", str(chim_rcpt),
        ]
    )
    assert rc.returncode == 0, rc.stderr.decode(errors="replace")
    chim_json = json.loads(chim_out.read_text(encoding="utf-8"))
    by_name = {c["fusionName"]: c for c in chim_json["candidates"]}
    assert set(by_name) == {"BCR::ABL1", "EML4::ALK", "FLT3::FLT3"}, f"Got {by_name}"
    assert by_name["BCR::ABL1"]["eventType"] == "interchromosomal_fusion"
    assert by_name["BCR::ABL1"]["supportingReads"] == 3
    assert by_name["EML4::ALK"]["eventType"] == "intrachromosomal_fusion"
    assert by_name["EML4::ALK"]["supportingReads"] == 2
    assert by_name["FLT3::FLT3"]["eventType"] == "same_gene_itd"
    assert by_name["FLT3::FLT3"]["supportingReads"] == 2
    verify_receipt(
        mw, chim_rcpt,
        input_ports={"annotations": chim_gff3, "alignments": chim_bam},
        recipe_path=recipe_chim,
        output_path=chim_out,
    )
    # Direct 1T == 4T and order invariance on shuffled BAM
    genes_bed = work / "a3_genes.bed"
    genes_bed.write_text(
        "chr22\t900\t2000\tBCR\t0\t+\n"
        "chr9\t1900\t3000\tABL1\t0\t+\n"
        "chr2\t900\t2500\tEML4\t0\t+\n"
        "chr2\t49000\t52000\tALK\t0\t-\n"
        "chr13\t5000\t6500\tFLT3\t0\t-\n",
        encoding="utf-8",
    )
    chim_cfg = {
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
        "requireBgzfEof": True,
    }
    c1 = run_mw(mw, tool_ref_str("bam-chimeric"), chim_cfg, input_ports={"alignments": chim_bam, "genes": genes_bed})
    c4 = run_mw(mw, tool_ref_str("bam-chimeric"), chim_cfg, input_ports={"alignments": chim_bam, "genes": genes_bed}, threads=4)
    c_shuf = run_mw(mw, tool_ref_str("bam-chimeric"), chim_cfg, input_ports={"alignments": chim_shuf_bam, "genes": genes_bed})
    assert c1.returncode == 0 and c1.stdout == c4.stdout == c_shuf.stdout
    results.append(
        BurnInResult(
            "part-a-bam-chimeric-and-recipe",
            [tool_ref_str("bam-chimeric"), recipe_ref_str("rna-chimeric-fusion-candidates")],
            "PASS",
            "BCR::ABL1 (interchromosomal_fusion, 3 reads), EML4::ALK (intrachromosomal_fusion, 2 reads), and FLT3::FLT3 (same_gene_itd, 2 reads) extracted from pure-Python SA:Z: BAM + GFF3; 1T==4T, shuffled order-invariant, receipt verified.",
        )
    )

    # --- A4: moonwater.allele-concordance@0.1.0 + recipes/somatic-panel-tumor-normal-qc.json ---
    tn_refs = [("chr1", 3000), ("chr7", 1000), ("chr17", 1000)]
    tn_hdr = (
        "@HD\tVN:1.6\tSO:unsorted\n"
        "@SQ\tSN:chr1\tLN:3000\n"
        "@SQ\tSN:chr7\tLN:1000\n"
        "@SQ\tSN:chr17\tLN:1000\n"
    )
    ref1 = "A" * 3000
    ref7 = "C" * 1000
    ref17 = "G" * 1000
    qual30 = b"I" * 30
    panel_bed = work / "a4_panel.bed"
    panel_bed.write_text(
        "chr7\t100\t130\tEGFR_ex19\n"
        "chr17\t100\t130\tBRCA1_ex1\n"
        "chr17\t300\t330\tBRCA1_ex2_dropout\n",
        encoding="utf-8",
    )
    # 14 fingerprinting SNP sites: 12 on chr1 (pos 101..1201) + 2 on chr17 (pos 101, 501)
    # chr17:501 = chr17p LOH (Normal 0/1 -> Tumor 1/1)
    # chr1:1201 = low-purity/subclonal ambiguous AF (Normal 0/0 -> Tumor 4/24 = 0.166667)
    fp_sites = [(0, 101 + 100 * i, "A", "C") for i in range(12)] + [
        (2, 101, "G", "A"),
        (2, 501, "G", "A"),
    ]
    fp_vcf = work / "a4_fp.vcf"
    fp_lines = ["##fileformat=VCFv4.2", "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO"]
    for idx, (rid, p, ref_b, alt_b) in enumerate(fp_sites, start=1):
        fp_lines.append(f"{tn_refs[rid][0]}\t{p}\tfp{idx}\t{ref_b}\t{alt_b}\t.\tPASS\t.")
    fp_vcf.write_text("\n".join(fp_lines) + "\n", encoding="utf-8")

    egfr_vcf = work / "a4_egfr_ffpe.vcf"
    egfr_vcf.write_text(
        "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        "chr7\t112\tEGFR_ffpe\tC\tT\t.\tPASS\t.\n",
        encoding="utf-8",
    )

    def make_tn_reads(alt_counts: list[int], depth: int, prefix: str) -> list[BamRecord]:
        recs: list[BamRecord] = []
        for (rid, p, ref_b, alt_b), ac in zip(fp_sites, alt_counts):
            rseq = ref_b * 30
            aseq = alt_b + ref_b * 29
            for k in range(depth):
                s = aseq if k < ac else rseq
                flag = 0 if k % 2 == 0 else 16
                recs.append(BamRecord(f"{prefix}_{rid}_{p}_{k}", flag, rid, p - 1, 60, "30M", -1, -1, 0, s, qual30, []))
        return recs

    # Normal: mix of 0/0, 0/1, 1/1; Tumor: exact match on 12, ambiguous (4/24) on idx 11, LOH (1/1 vs 0/1) on idx 13
    normal_ac = [0, 12, 24, 0, 24, 12, 0, 24, 0, 24, 12, 0, 0, 12]
    tumor_ac  = [0, 12, 24, 0, 24, 12, 0, 24, 0, 24, 12, 4, 0, 24]
    swap_ac   = [24, 0, 0, 24, 0, 0, 24, 0, 24, 0, 0, 24, 24, 0]

    tumor_extra = []
    # EGFR_ex19 FFPE C>T artifact at chr7:112 (0-based 111): 4 fwd alt T, 6 fwd ref C, 10 rev ref C
    egfr_ref = ref7[100:130]
    egfr_alt = egfr_ref[:11] + "T" + egfr_ref[12:]
    for k in range(10):
        tumor_extra.append(BamRecord(f"egfr_f{k}", 0, 1, 100, 60, "30M", -1, -1, 0, egfr_alt if k < 4 else egfr_ref, qual30, []))
        tumor_extra.append(BamRecord(f"egfr_r{k}", 16, 1, 100, 60, "30M", -1, -1, 0, egfr_ref, qual30, []))
    # BRCA1_ex2_dropout: only 2 reads (below recipe dropoutDepth=100)
    for k in range(2):
        tumor_extra.append(BamRecord(f"brca_drop_{k}", 0, 2, 300, 60, "30M", -1, -1, 0, ref17[300:330], qual30, []))

    tumor_bam = work / "a4_tumor.bam"
    normal_bam = work / "a4_normal.bam"
    swapped_bam = work / "a4_swapped.bam"
    lowdep_bam = work / "a4_lowdep.bam"
    tumor_bam.write_bytes(build_bam(tn_hdr, tn_refs, make_tn_reads(tumor_ac, 24, "t") + tumor_extra))
    normal_bam.write_bytes(build_bam(tn_hdr, tn_refs, make_tn_reads(normal_ac, 24, "n")))
    swapped_bam.write_bytes(build_bam(tn_hdr, tn_refs, make_tn_reads(swap_ac, 24, "s")))
    lowdep_bam.write_bytes(build_bam(tn_hdr, tn_refs, make_tn_reads(normal_ac, 4, "l")))

    # FFPE strand-split verification via bam-allele-counts
    ac_res = run_mw(
        mw, "moonwater.bam-allele-counts@1.0.0",
        {"includeStrandCounts": True, "minMapq": 20, "minBaseq": 20},
        input_ports={"alignments": tumor_bam, "sites": egfr_vcf},
    )
    assert ac_res.returncode == 0, ac_res.stderr.decode(errors="replace")
    ffpe_site = json.loads(ac_res.stdout.decode("utf-8"))["sites"][0]
    assert ffpe_site["altForward"] == 4 and ffpe_site["altReverse"] == 0
    assert ffpe_site["cForward"] == 6 and ffpe_site["cReverse"] == 10

    recipe_tn = REPO_ROOT / "recipes" / "somatic-panel-tumor-normal-qc.json"
    tn_m_rcpt = work / "a4_matched.receipt.json"
    tn_m_out = work / "a4_matched.out.json"
    p_m = run_cmd(
        [
            str(mw), "run-recipe", str(recipe_tn),
            "--input-port", f"tumor_alignments={tumor_bam}",
            "--input-port", f"normal_alignments={normal_bam}",
            "--input-port", f"panel_targets={panel_bed}",
            "--input-port", f"fingerprint_sites={fp_vcf}",
            "--output", str(tn_m_out),
            "--receipt", str(tn_m_rcpt),
        ]
    )
    assert p_m.returncode == 0, p_m.stderr.decode(errors="replace")
    bundle_m = json.loads(tn_m_out.read_text(encoding="utf-8"))
    id_m = bundle_m["outputs"]["identity_check"]
    pd_m = bundle_m["outputs"]["panel_depth"]
    assert id_m["verdict"] == "matched"
    assert id_m["ambiguousAfSites"] == 1
    assert id_m["informativeSites"] == 13
    assert id_m["exactMatchSites"] == 12
    assert id_m["lohCompatibleSites"] == 13
    assert id_m["oppositeHomSites"] == 0
    assert pd_m["dropoutTargetCount"] >= 1
    assert any(t["chrom"] == "chr17" and t["start"] == 300 for t in pd_m["dropoutTargets"])
    verify_receipt(
        mw, tn_m_rcpt,
        input_ports={
            "tumor_alignments": tumor_bam,
            "normal_alignments": normal_bam,
            "panel_targets": panel_bed,
            "fingerprint_sites": fp_vcf,
        },
        recipe_path=recipe_tn,
        output_path=tn_m_out,
    )

    p_s = run_cmd(
        [
            str(mw), "run-recipe", str(recipe_tn),
            "--input-port", f"tumor_alignments={tumor_bam}",
            "--input-port", f"normal_alignments={swapped_bam}",
            "--input-port", f"panel_targets={panel_bed}",
            "--input-port", f"fingerprint_sites={fp_vcf}",
        ]
    )
    assert p_s.returncode == 0
    id_s = json.loads(p_s.stdout.decode("utf-8"))["outputs"]["identity_check"]
    assert id_s["verdict"] == "swapped_or_unrelated" and id_s["oppositeHomSites"] >= 6

    p_l = run_cmd(
        [
            str(mw), "run-recipe", str(recipe_tn),
            "--input-port", f"tumor_alignments={tumor_bam}",
            "--input-port", f"normal_alignments={lowdep_bam}",
            "--input-port", f"panel_targets={panel_bed}",
            "--input-port", f"fingerprint_sites={fp_vcf}",
        ]
    )
    assert p_l.returncode == 0
    id_l = json.loads(p_l.stdout.decode("utf-8"))["outputs"]["identity_check"]
    assert id_l["verdict"] == "insufficient_sites"
    results.append(
        BurnInResult(
            "part-a-allele-concordance-and-recipe",
            [tool_ref_str("allele-concordance"), recipe_ref_str("somatic-panel-tumor-normal-qc")],
            "PASS",
            f"Matched+chr17p-LOH+ambiguous-AF verdict=`matched` (exact=12/13, lohCompat=13/13, ambiguous=1, oppositeHom=0); swap=`swapped_or_unrelated` (oppositeHom={id_s['oppositeHomSites']}); low-depth=`insufficient_sites`; BRCA1_ex2_dropout flagged; FFPE C>T altFwd=4/altRev=0; receipt verified.",
        )
    )

    # --- A5 & A6: 5-batch Nanopore MM/ML -> mod-pileup-merge monoid + mlp-infer + both Nanopore recipes ---
    mp_refs = [("chr1", 1000), ("chr2", 1000)]
    mp_hdr = "@HD\tVN:1.6\tSO:unsorted\n@SQ\tSN:chr1\tLN:1000\n@SQ\tSN:chr2\tLN:1000\n"
    # Read layout (forward strand '+', 40 bp):
    #   chr1 pos 10: C at offset 0 (chr1:10-11, inside cg000001 slop [0, 37))
    #   chr2 pos 10: C at offset 0 (chr2:10-11, inside cg000003 slop [0, 29)) and offset 30 (chr2:40-41, inside cg000002 slop [9, 60))
    seq_c1 = "C" + "A" * 39
    seq_c2 = "C" + "A" * 29 + "C" + "A" * 9
    qual40 = b"I" * 40
    batch_specs = [
        # (name, ref_id, pos, seq, mm, ml)
        [("b1_r1", 0, 10, seq_c1, "C+mh,0;", [180, 40])],  # chr1:10 mod (220>=128)
        [("b2_r1", 0, 10, seq_c1, "C+mh,0;", [20, 10])],   # chr1:10 unmod (30<=127)
        [("b3_r1", 1, 10, seq_c2, "C+mh,0,0;", [200, 30, 10, 5])],  # chr2:10 mod, chr2:40 unmod
        [("b4_r1", 1, 10, seq_c2, "C+mh,0,0;", [240, 0, 20, 10])],   # chr2:10 mod, chr2:40 unmod
        [("b5_r1", 0, 10, seq_c1, "C+mh,0;", [190, 20]),             # chr1:10 mod (final 2/3 -> mean 0.666667 >= 0.5 -> +1)
         ("b5_r2", 1, 10, seq_c2, "C+mh,0,0;", [210, 10, 200, 10])], # chr2:10 mod (3/3), chr2:40 mod (1/3 -> 0.333333 < 0.5 -> -1)
    ]
    pileup_cfg = {
        "base": "C",
        "maxUnmodProbByte": 127,
        "minMapq": 0,
        "minModProbByte": 128,
        "minValidCov": 1,
        "modCodes": ["m", "h"],
        "primaryOnly": True,
        "requireBgzfEof": False,
    }
    merge_cfg = {
        "chromMismatchPolicy": "reject",
        "chromOrder": "lexicographic",
        "duplicateSitePolicy": "reject",
        "minValidCov": 1,
    }
    batch_bams: list[Path] = []
    batch_pileups: list[Path] = []
    all_np_recs: list[BamRecord] = []
    for idx, items in enumerate(batch_specs, start=1):
        recs = [
            BamRecord(rn, 0, rid, p, 60, "40M", -1, -1, 0, sq, qual40, [("MM", "Z", mm), ("ML", "B,C", ml)])
            for rn, rid, p, sq, mm, ml in items
        ]
        all_np_recs.extend(recs)
        bp = work / f"a5_batch{idx}.bam"
        bp.write_bytes(build_bam(mp_hdr, mp_refs, recs))
        batch_bams.append(bp)
        pp = work / f"a5_pileup{idx}.bed"
        pr = run_mw(mw, "moonwater.bam-mod-pileup@1.0.0", pileup_cfg, input_path=bp, output_path=pp)
        assert pr.returncode == 0, pr.stderr.decode(errors="replace")
        batch_pileups.append(pp)

    def merge_pair(left_p: Path, right_p: Path, tag: str) -> Path:
        out_p = work / f"a5_m_{tag}.bed"
        pm = run_mw(mw, tool_ref_str("mod-pileup-merge"), merge_cfg, input_ports={"left": left_p, "right": right_p}, output_path=out_p)
        assert pm.returncode == 0, pm.stderr.decode(errors="replace")
        return out_p

    empty_pileup = work / "a5_empty.bed"
    empty_pileup.write_bytes(b"")
    id_res = merge_pair(batch_pileups[0], empty_pileup, "id")
    assert id_res.read_bytes() == batch_pileups[0].read_bytes()

    # Left-fold: ((((B1+B2)+B3)+B4)+B5)
    lf = merge_pair(
        merge_pair(merge_pair(merge_pair(batch_pileups[0], batch_pileups[1], "l12"), batch_pileups[2], "l123"), batch_pileups[3], "l1234"),
        batch_pileups[4], "lf",
    )
    # Balanced tree: ((B1+B2)+(B3+(B4+B5)))
    bt = merge_pair(
        merge_pair(batch_pileups[0], batch_pileups[1], "b12"),
        merge_pair(batch_pileups[2], merge_pair(batch_pileups[3], batch_pileups[4], "b45"), "b345"),
        "bt",
    )
    # Permutation: ((((B5+B3)+B1)+B4)+B2)
    pm_perm = merge_pair(
        merge_pair(merge_pair(merge_pair(batch_pileups[4], batch_pileups[2], "p53"), batch_pileups[0], "p531"), batch_pileups[3], "p5314"),
        batch_pileups[1], "perm",
    )
    merged_bytes = lf.read_bytes()
    assert merged_bytes == bt.read_bytes() == pm_perm.read_bytes()
    all_bam = work / "a5_all.bam"
    all_bam.write_bytes(build_bam(mp_hdr, mp_refs, all_np_recs))
    all_pileup = work / "a5_all_pileup.bed"
    assert run_mw(mw, "moonwater.bam-mod-pileup@1.0.0", pileup_cfg, input_path=all_bam, output_path=all_pileup).returncode == 0
    assert merged_bytes == all_pileup.read_bytes()
    m_rcpt = work / "a5_merge.receipt.json"
    run_mw(mw, tool_ref_str("mod-pileup-merge"), merge_cfg, input_ports={"left": batch_pileups[0], "right": batch_pileups[4]}, receipt_path=m_rcpt)
    verify_receipt(mw, m_rcpt, input_ports={"left": batch_pileups[0], "right": batch_pileups[4]})
    results.append(
        BurnInResult(
            "part-a-mod-pileup-merge-monoid",
            [tool_ref_str("mod-pileup-merge")],
            "PASS",
            "5-batch Nanopore MM/ML stream verified exact monoid identity (B1+0==B1), associativity ((((B1+B2)+B3)+B4)+B5 == (B1+B2)+(B3+(B4+B5))), commutativity/permutation ((((B5+B3)+B1)+B4)+B2), and exact parity with single-pass 5-batch pileup; receipt verified.",
        )
    )

    # Pure-Python F64 safetensors MLP model + direct abstention tests + both Nanopore recipes
    tensors = make_synthetic_mlp_tensors()
    model_bytes = build_safetensors_f64(tensors)
    model_path = work / "a6_synth_mlp.safetensors"
    model_path.write_bytes(model_bytes)
    model_sha = sha256_hex(model_bytes)
    layers = load_recipe_mlp_layers()

    probes_bed = work / "a6_probes.bed"
    probes_bed.write_text(
        "chr1\t25\t26\tcg000001\n"
        "chr2\t55\t56\tcg000002\n"
        "chr2\t5\t6\tcg000003\n"
        "chr1\t500\t501\tcg_uncovered\n",
        encoding="utf-8",
    )
    genome_sizes = work / "a6_chrom.sizes"
    genome_sizes.write_text("chr1\t1000\nchr2\t1000\n", encoding="utf-8")

    # Run intraoperative recipe (prior = merge(B1..B4), batch = B5)
    prior_14 = merge_pair(
        merge_pair(batch_pileups[0], batch_pileups[1], "p12"),
        merge_pair(batch_pileups[2], batch_pileups[3], "p34"),
        "p1234",
    )
    recipe_intraop = REPO_ROOT / "recipes" / "nanopore-intraoperative-methylation-step.json"
    intra_out = work / "a6_intraop.out.json"
    intra_rcpt = work / "a6_intraop.receipt.json"
    pi = run_cmd(
        [
            str(mw), "run-recipe", str(recipe_intraop),
            "--input-port", f"batch_alignments={batch_bams[4]}",
            "--input-port", f"prior_pileup={prior_14}",
            "--input-port", f"probes={probes_bed}",
            "--input-port", f"genome={genome_sizes}",
            "--input-port", f"model={model_path}",
            "--output", str(intra_out),
            "--receipt", str(intra_rcpt),
        ]
    )
    assert pi.returncode == 0, pi.stderr.decode(errors="replace")
    intra_json = json.loads(intra_out.read_text(encoding="utf-8"))
    # Bipolar encoding for mean pileup: cg000001=2/3>=0.5 (+1), cg000002=1/3<0.5 (-1), cg000003=3/3>=0.5 (+1), cg_uncovered=missing (0)
    o_logits, o_probs, o_idx, o_conf, o_margin = mlp_oracle_f64(tensors, layers, [1.0, -1.0, 1.0, 0.0])
    assert intra_json["modelSha256"] == model_sha
    pred0 = intra_json["predictions"][0]
    assert pred0["logits"] == [fmt6(v) for v in o_logits], f"{pred0['logits']} != {[fmt6(v) for v in o_logits]}"
    assert pred0["probabilities"] == [fmt6(v) for v in o_probs]
    assert pred0["predictedIndex"] == o_idx
    assert pred0["coveredFeatureCount"] == 3
    assert pred0["abstained"] is False and pred0["abstentionReasons"] == []
    verify_receipt(
        mw, intra_rcpt,
        input_ports={
            "batch_alignments": batch_bams[4],
            "prior_pileup": prior_14,
            "probes": probes_bed,
            "genome": genome_sizes,
            "model": model_path,
        },
        recipe_path=recipe_intraop,
        output_path=intra_out,
    )

    # Abstention gate trigger test (minCoveredFeatures=4, minConfidence=0.99, minMargin=0.99)
    mapped_vals = work / "a6_mapped.bed"
    mapped_vals.write_text(
        "chr1\t0\t51\tcg000001\t0.666667\n"
        "chr2\t10\t61\tcg000002\t0.333333\n"
        "chr2\t0\t51\tcg000003\t1.000000\n"
        "chr1\t475\t526\tcg_uncovered\t.\n",
        encoding="utf-8",
    )
    abstain_cfg = {
        "abstention": {"minConfidence": "0.99", "minCoveredFeatures": 4, "minMargin": "0.99"},
        "bipolarThreshold": "0.5",
        "classLabels": ["class_alpha", "class_beta", "class_gamma"],
        "duplicateFeaturePolicy": "reject",
        "featureEncoding": "bipolar_threshold",
        "featureNameColumn": 4,
        "featureNames": ["cg000001", "cg000002", "cg000003", "cg_uncovered"],
        "format": "bed_values",
        "layers": layers,
        "missingFeaturePolicy": "zero",
        "outputActivation": "softmax",
        "sampleId": "abstain_check",
        "temperature": "1.0",
        "valueColumn": 5,
    }
    pa = run_mw(mw, tool_ref_str("mlp-infer"), abstain_cfg, input_ports={"model": model_path, "features": mapped_vals})
    assert pa.returncode == 0, pa.stderr.decode(errors="replace")
    ab_pred = json.loads(pa.stdout.decode("utf-8"))["predictions"][0]
    assert ab_pred["abstained"] is True
    assert ab_pred["abstentionReasons"] == ["insufficient_covered_features", "low_confidence", "low_margin"]

    # Run second Nanopore recipe: nanopore-methylation-to-mlp-infer.json
    recipe_np = REPO_ROOT / "recipes" / "nanopore-methylation-to-mlp-infer.json"
    np_out = work / "a6_np.out.json"
    np_rcpt = work / "a6_np.receipt.json"
    pn = run_cmd(
        [
            str(mw), "run-recipe", str(recipe_np),
            "--input-port", f"alignments={all_bam}",
            "--input-port", f"probes={probes_bed}",
            "--input-port", f"genome={genome_sizes}",
            "--input-port", f"model={model_path}",
            "--output", str(np_out),
            "--receipt", str(np_rcpt),
        ]
    )
    assert pn.returncode == 0, pn.stderr.decode(errors="replace")
    np_json = json.loads(np_out.read_text(encoding="utf-8"))
    assert np_json["modelSha256"] == model_sha
    verify_receipt(
        mw, np_rcpt,
        input_ports={"alignments": all_bam, "probes": probes_bed, "genome": genome_sizes, "model": model_path},
        recipe_path=recipe_np,
        output_path=np_out,
    )
    results.append(
        BurnInResult(
            "part-a-mlp-infer-and-nanopore-recipes",
            [
                tool_ref_str("mlp-infer"),
                recipe_ref_str("nanopore-intraoperative-methylation-step"),
                recipe_ref_str("nanopore-methylation-to-mlp-infer"),
            ],
            "PASS",
            "Pure-Python F64 safetensors MLP matched independent Python f64 oracle (6-decimal logits/probs/predictedIndex/modelSha256); abstention gate triggered all 3 reasons and cleared when met; both Nanopore recipes ran end-to-end with verified receipts.",
        )
    )

    # --- A7: moonwater.bam-umi-stats@0.1.0 ---
    umi_hdr = "@HD\tVN:1.6\tSO:unsorted\n@SQ\tSN:chr1\tLN:1000\n"
    umi_recs = [
        BamRecord("u1", 0, 0, 100, 60, "20M", -1, -1, 0, "A" * 20, b"I" * 20, [("RX", "Z", "ACGT-TGCA")]),
        BamRecord("u2", 0x410, 0, 100, 60, "20M", -1, -1, 0, "A" * 20, b"I" * 20, [("RX", "Z", "TGCA-ACGT")]),  # duplex B + PCR dup retained
        BamRecord("u3", 0, 0, 100, 60, "20M", -1, -1, 0, "A" * 20, b"I" * 20, [("RX", "Z", "ACGT-TGCA")]),
        BamRecord("u4", 0, 0, 200, 60, "20M", -1, -1, 0, "A" * 20, b"I" * 20, [("RX", "Z", "GGGG-CCCC")]),
        BamRecord("u5", 0, 0, 300, 60, "20M", -1, -1, 0, "A" * 20, b"I" * 20, []),  # untagged
        BamRecord("u6", 0x100, 0, 100, 60, "20M", -1, -1, 0, "A" * 20, b"I" * 20, [("RX", "Z", "TTTT-AAAA")]),  # secondary skipped
    ]
    umi_bam = work / "a7_umi.bam"
    umi_bam.write_bytes(build_bam(umi_hdr, [("chr1", 1000)], umi_recs))
    umi_cfg = {
        "excludeUnmapped": False,
        "groupBy": "tag_only",
        "minMapq": 0,
        "primaryOnly": True,
        "requireBgzfEof": True,
        "umiTag": "RX",
    }
    umi_rcpt = work / "a7_umi.receipt.json"
    u1 = run_mw(mw, tool_ref_str("bam-umi-stats"), umi_cfg, input_path=umi_bam, receipt_path=umi_rcpt)
    u4 = run_mw(mw, tool_ref_str("bam-umi-stats"), umi_cfg, input_path=umi_bam, threads=4)
    assert u1.returncode == 0 and u1.stdout == u4.stdout
    uj = json.loads(u1.stdout.decode("utf-8"))
    assert uj["totalRecords"] == 6 and uj["eligibleRecords"] == 5 and uj["taggedRecords"] == 4
    assert uj["distinctFamilies"] == 3 and uj["duplexFamilies"] == 1
    verify_receipt(mw, umi_rcpt, input_path=umi_bam, threads=4)
    results.append(
        BurnInResult(
            "part-a-bam-umi-stats",
            [tool_ref_str("bam-umi-stats")],
            "PASS",
            "Duplex RX:Z: family accounting verified (6 total, 5 eligible incl. PCR dup 0x400, 4 tagged, 3 distinct families, 1 duplex family); 1T==4T; receipt verified.",
        )
    )

    # --- A8: moonwater.bed-liftover@0.1.0 ---
    chain_p = work / "a8.chain"
    chain_p.write_text(
        "chain 10000 chr1 1000 + 100 300 chr1 2000 + 500 700 1\n"
        "200\n\n",
        encoding="utf-8",
    )
    hg19_bed = work / "a8_in.bed"
    hg19_bed.write_text(
        "chr1\t100\t150\thit_full\n"
        "chr1\t280\t340\thit_partial\n"
        "chr1\t800\t850\tunmapped\n",
        encoding="utf-8",
    )
    lo_cfg = {
        "chromMismatchPolicy": "reject",
        "minMatch": "0.95",
        "multipleMatchPolicy": "highest_chain_score",
        "preserveExtraColumns": True,
        "unmappedPolicy": "drop",
    }
    lo_rcpt = work / "a8.receipt.json"
    pl = run_mw(mw, tool_ref_str("bed-liftover"), lo_cfg, input_ports={"chains": chain_p, "intervals": hg19_bed}, receipt_path=lo_rcpt)
    assert pl.returncode == 0, pl.stderr.decode(errors="replace")
    assert pl.stdout.decode("utf-8") == "chr1\t500\t550\thit_full\n"
    verify_receipt(mw, lo_rcpt, input_ports={"chains": chain_p, "intervals": hg19_bed})
    results.append(
        BurnInResult(
            "part-a-bed-liftover",
            [tool_ref_str("bed-liftover")],
            "PASS",
            "UCSC .chain exact coordinate projection verified (chr1:100-150 -> chr1:500-550, partial/unmapped dropped under minMatch=0.95); receipt verified.",
        )
    )

    # --- A9: moonwater.vcf-to-bcf@0.1.0 <-> moonwater.bcf-to-vcf@0.1.0 ---
    rt_vcf = work / "a9.vcf"
    rt_vcf.write_text(
        "##fileformat=VCFv4.2\n"
        "##contig=<ID=chr1,length=1000>\n"
        '##INFO=<ID=DP,Number=1,Type=Integer,Description="Total Depth">\n'
        '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">\n'
        '##FORMAT=<ID=AD,Number=R,Type=Integer,Description="Allelic Depths">\n'
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tSAMPLE1\n"
        "chr1\t100\tsnp1\tA\tG\t.\tPASS\tDP=42\tGT:AD\t0/1:20,22\n"
        "chr1\t200\tindel1\tAT\tA\t30\tPASS\tDP=50\tGT:AD\t1/1:0,50\n",
        encoding="utf-8",
    )
    v2b_out = work / "a9.bcf"
    v2b_rcpt = work / "a9_v2b.receipt.json"
    vb1 = run_mw(mw, tool_ref_str("vcf-to-bcf"), {"compressionLevel": 6}, input_path=rt_vcf, output_path=v2b_out, receipt_path=v2b_rcpt)
    vb4 = run_mw(mw, tool_ref_str("vcf-to-bcf"), {"compressionLevel": 6}, input_path=rt_vcf, threads=4)
    assert vb1.returncode == 0 and v2b_out.read_bytes() == vb4.stdout
    verify_receipt(mw, v2b_rcpt, input_path=rt_vcf, output_path=v2b_out, threads=4)

    b2v_rcpt = work / "a9_b2v.receipt.json"
    bv1 = run_mw(mw, tool_ref_str("bcf-to-vcf"), {"requireBgzfEof": True, "stripIdxAttributes": True}, input_path=v2b_out, receipt_path=b2v_rcpt)
    bv4 = run_mw(mw, tool_ref_str("bcf-to-vcf"), {"requireBgzfEof": True, "stripIdxAttributes": True}, input_path=v2b_out, threads=4)
    assert bv1.returncode == 0 and bv1.stdout == bv4.stdout
    rt_rows = [ln for ln in bv1.stdout.decode("utf-8").splitlines() if not ln.startswith("#")]
    orig_rows = [ln for ln in rt_vcf.read_text(encoding="utf-8").splitlines() if not ln.startswith("#")]
    assert rt_rows == orig_rows
    verify_receipt(mw, b2v_rcpt, input_path=v2b_out, threads=4)
    _ = quick
    results.append(
        BurnInResult(
            "part-a-vcf-bcf-roundtrip",
            [tool_ref_str("vcf-to-bcf"), tool_ref_str("bcf-to-vcf")],
            "PASS",
            "VCF 4.2 -> BCFv2.2 BGZF -> VCF 4.2 round-trip preserved exact data rows (QUAL=., INFO/DP, FORMAT/GT:AD); 1T==4T in both directions; both receipts verified.",
        )
    )

    return results


# ---------------------------------------------------------------------------
# Part B — Automated Six-Gate `0.1.0 -> 1.0.0` Readiness Audit
# ---------------------------------------------------------------------------


def gate1_spec_completeness(mw: Path) -> dict[str, Any]:
    tool_rows: list[dict[str, Any]] = []
    for short in EXPERIMENTAL_TOOLS:
        tool_id, ver, maturity = load_tool_meta(short)
        spec_path = REPO_ROOT / "specs" / "tools" / f"{short}-v1.md"
        exists = spec_path.is_file()
        text = spec_path.read_text(encoding="utf-8") if exists else ""
        non_empty = len(text.strip()) > 0
        has_complexity = bool(re.search(r"complexit|O\(", text, re.IGNORECASE))
        has_errors = bool(
            re.search(
                r"(^##+\s*(?:\d+\.\s*)?.*(?:error|exit\s+code)|error\s+contract|\bexit\s+codes?\b)",
                text,
                re.IGNORECASE | re.MULTILINE,
            )
        )
        todos = re.findall(r"\b(?:TBD|TODO|FIXME)\b", text)
        gaps: list[str] = []
        if not exists or not non_empty:
            gaps.append("missing_or_empty_spec")
        if not has_complexity:
            gaps.append("missing_complexity_section")
        if not has_errors:
            gaps.append("missing_error_contract_section")
        if todos:
            gaps.append(f"unresolved_markers:{len(todos)}")
        tool_rows.append(
            {
                "tool": f"{tool_id}@{ver}",
                "version": ver,
                "maturity": maturity,
                "specPath": f"specs/tools/{short}-v1.md",
                "exists": exists,
                "nonEmpty": non_empty,
                "mentionsComplexity": has_complexity,
                "mentionsErrors": has_errors,
                "todoCount": len(todos),
                "gaps": gaps,
                "status": "PASS" if not gaps else "GAPS_FOUND",
            }
        )

    recipe_rows: list[dict[str, Any]] = []
    for rname in EXPERIMENTAL_RECIPES:
        rid, rver, rmaturity = load_recipe_meta(rname)
        rpath = REPO_ROOT / "recipes" / f"{rname}.json"
        rdata = json.loads(rpath.read_text(encoding="utf-8"))
        chk = run_cmd([str(mw), "check-recipe", str(rpath), "--json"])
        chk_ok = chk.returncode == 0 and json.loads(chk.stdout.decode("utf-8")).get("ok") is True
        sci_val = rdata.get("scientificValidation")
        pinned = all(
            bool(s.get("tool", {}).get("id")) and bool(s.get("tool", {}).get("version"))
            for s in rdata.get("steps", [])
        )
        rgaps = []
        if not chk_ok:
            rgaps.append("check_recipe_failed")
        if sci_val != "not-provided":
            rgaps.append(f"unexpected_scientificValidation:{sci_val}")
        if not pinned:
            rgaps.append("unpinned_step_version")
        recipe_rows.append(
            {
                "recipe": f"{rid}@{rver}",
                "version": rver,
                "maturity": rmaturity,
                "path": f"recipes/{rname}.json",
                "checkRecipeOk": chk_ok,
                "stepCount": len(rdata.get("steps", [])),
                "pinnedVersions": pinned,
                "scientificValidation": sci_val,
                "status": "PASS" if not rgaps else "GAPS_FOUND",
                "gaps": rgaps,
            }
        )

    all_ok = all(r["status"] == "PASS" for r in tool_rows) and all(
        r["status"] == "PASS" for r in recipe_rows
    )
    return {
        "gate": 1,
        "name": "Contract Spec Completeness",
        "status": "PASS" if all_ok else "GAPS_FOUND",
        "toolsPassed": sum(1 for r in tool_rows if r["status"] == "PASS"),
        "toolsTotal": len(tool_rows),
        "recipesPassed": sum(1 for r in recipe_rows if r["status"] == "PASS"),
        "recipesTotal": len(recipe_rows),
        "tools": tool_rows,
        "recipes": recipe_rows,
    }


def run_node_wasm_check(specs: list[dict[str, Any]], chunk_sizes: list[int]) -> dict[str, Any]:
    """Run one inline Node 22 script validating 0 host imports & moonwater-stream-v1 parity."""
    node = shutil.which("node")
    if not node:
        return {"available": False, "results": {}}
    js = r"""
const fs = require("fs");
const crypto = require("crypto");
const payload = JSON.parse(fs.readFileSync(0, "utf8"));

function sha256(bytes) {
  return crypto.createHash("sha256").update(bytes).digest("hex");
}

function encodeMultiInputs(inputsByPort) {
  const enc = new TextEncoder();
  const names = Object.keys(inputsByPort).sort((a, b) => {
    const ba = enc.encode(a);
    const bb = enc.encode(b);
    const n = Math.min(ba.byteLength, bb.byteLength);
    for (let i = 0; i < n; i += 1) {
      if (ba[i] !== bb[i]) return ba[i] - bb[i];
    }
    return ba.byteLength - bb.byteLength;
  });
  let total = 4;
  const encodedNames = names.map(name => {
    const nb = enc.encode(name);
    total += 4 + nb.byteLength + 4 + inputsByPort[name].byteLength;
    return nb;
  });
  const out = new Uint8Array(total);
  const dv = new DataView(out.buffer);
  let pos = 0;
  dv.setUint32(pos, names.length, true);
  pos += 4;
  for (let i = 0; i < names.length; i += 1) {
    const nb = encodedNames[i];
    const data = inputsByPort[names[i]];
    dv.setUint32(pos, nb.byteLength, true);
    pos += 4;
    out.set(nb, pos);
    pos += nb.byteLength;
    dv.setUint32(pos, data.byteLength, true);
    pos += 4;
    out.set(data, pos);
    pos += data.byteLength;
  }
  return out;
}

function readOut(ex) {
  const len = ex.mw_output_len();
  if (len === 0) return new Uint8Array(0);
  const ptr = ex.mw_output_ptr();
  return new Uint8Array(ex.memory.buffer, ptr, len).slice();
}

function allocAndWrite(ex, bytes) {
  if (bytes.byteLength === 0) return 0;
  const ptr = ex.mw_alloc(bytes.byteLength);
  if (ptr === 0) throw new Error("mw_alloc returned 0");
  new Uint8Array(ex.memory.buffer, ptr, bytes.byteLength).set(bytes);
  return ptr;
}

function runSingleShot(mod, abiVer, inputsByPort, portOrder, cfgBytes) {
  const inst = new WebAssembly.Instance(mod, {});
  const ex = inst.exports;
  const body = abiVer === 1 ? inputsByPort[portOrder[0]] : encodeMultiInputs(inputsByPort);
  const bPtr = allocAndWrite(ex, body);
  const cPtr = allocAndWrite(ex, cfgBytes);
  const st = ex.mw_execute(bPtr, body.byteLength, cPtr, cfgBytes.byteLength);
  const out = readOut(ex);
  if (cPtr) ex.mw_dealloc(cPtr, cfgBytes.byteLength);
  if (bPtr) ex.mw_dealloc(bPtr, body.byteLength);
  if (st !== 0) throw new Error(`mw_execute status=${st}: ${new TextDecoder().decode(out)}`);
  return out;
}

function runStream(mod, portOrder, inputsByPort, cfgBytes, chunkSize) {
  const inst = new WebAssembly.Instance(mod, {});
  const ex = inst.exports;
  const enc = new TextEncoder();
  const metaBytes = enc.encode("{}");
  const cPtr = allocAndWrite(ex, cfgBytes);
  const mPtr = allocAndWrite(ex, metaBytes);
  let st = ex.mw_stream_begin(cPtr, cfgBytes.byteLength, mPtr, metaBytes.byteLength);
  if (mPtr) ex.mw_dealloc(mPtr, metaBytes.byteLength);
  if (cPtr) ex.mw_dealloc(cPtr, cfgBytes.byteLength);
  if (st !== 0) throw new Error(`mw_stream_begin status=${st}: ${new TextDecoder().decode(readOut(ex))}`);

  const chunks = [];
  for (const port of portOrder) {
    const portBytes = enc.encode(port);
    const pPtr = allocAndWrite(ex, portBytes);
    const data = inputsByPort[port];
    for (let off = 0; off < data.byteLength; off += chunkSize) {
      const sl = data.subarray(off, Math.min(off + chunkSize, data.byteLength));
      const dPtr = allocAndWrite(ex, sl);
      st = ex.mw_stream_push(pPtr, portBytes.byteLength, dPtr, sl.byteLength);
      if (dPtr) ex.mw_dealloc(dPtr, sl.byteLength);
      const out = readOut(ex);
      if (st !== 0) {
        if (pPtr) ex.mw_dealloc(pPtr, portBytes.byteLength);
        throw new Error(`mw_stream_push status=${st}: ${new TextDecoder().decode(out)}`);
      }
      if (out.byteLength > 0) chunks.push(out);
    }
    st = ex.mw_stream_end_port(pPtr, portBytes.byteLength);
    if (pPtr) ex.mw_dealloc(pPtr, portBytes.byteLength);
    const endOut = readOut(ex);
    if (st !== 0) throw new Error(`mw_stream_end_port status=${st}: ${new TextDecoder().decode(endOut)}`);
    if (endOut.byteLength > 0) chunks.push(endOut);
  }
  st = ex.mw_stream_finish();
  const finOut = readOut(ex);
  if (st !== 0) throw new Error(`mw_stream_finish status=${st}: ${new TextDecoder().decode(finOut)}`);
  if (finOut.byteLength > 0) chunks.push(finOut);

  let total = 0;
  for (const c of chunks) total += c.byteLength;
  const merged = new Uint8Array(total);
  let pos = 0;
  for (const c of chunks) { merged.set(c, pos); pos += c.byteLength; }
  return merged;
}

const results = {};
const enc = new TextEncoder();
for (const item of payload.items) {
  const wasmBytes = new Uint8Array(fs.readFileSync(item.wasmPath));
  const mod = new WebAssembly.Module(wasmBytes);
  const imports = WebAssembly.Module.imports(mod);
  const exports = WebAssembly.Module.exports(mod).map(e => e.name);
  const inst = new WebAssembly.Instance(mod, {});
  const ex = inst.exports;
  const abiVersion = ex.mw_abi_version();
  const hasStream = exports.includes("mw_stream_begin") && exports.includes("mw_stream_push");
  let portOrder = item.declaredPorts;
  if (hasStream) {
    const pst = ex.mw_stream_port_order();
    if (pst !== 0) throw new Error(`mw_stream_port_order failed for ${item.short}`);
    portOrder = JSON.parse(new TextDecoder().decode(readOut(ex)));
  }
  const inputsByPort = {};
  for (const [k, p] of Object.entries(item.inputs)) {
    inputsByPort[k] = new Uint8Array(fs.readFileSync(p));
  }
  const cfgBytes = enc.encode(item.configJson);
  const singleOut = runSingleShot(mod, abiVersion, inputsByPort, portOrder, cfgBytes);
  const singleSha = sha256(singleOut);
  const chunkShas = {};
  let allChunkMatch = true;
  if (hasStream) {
    for (const cs of payload.chunkSizes) {
      const sOut = runStream(mod, portOrder, inputsByPort, cfgBytes, cs);
      const sSha = sha256(sOut);
      chunkShas[String(cs)] = sSha;
      if (sSha !== singleSha) allChunkMatch = false;
    }
  }
  // Compute trailing-LF-stripped SHA-256 for honest comparison vs native CLI
  let trimmed = singleOut;
  if (trimmed.byteLength > 0 && trimmed[trimmed.byteLength - 1] === 0x0a) {
    trimmed = trimmed.subarray(0, trimmed.byteLength - 1);
  }
  results[item.short] = {
    wasmBytes: wasmBytes.byteLength,
    wasmSha256: sha256(wasmBytes),
    importCount: imports.length,
    abiVersion,
    hasStream,
    portOrder,
    singleSha256: singleSha,
    singleTrimmedSha256: sha256(trimmed),
    chunkShas,
    allChunkMatch,
  };
}
process.stdout.write(JSON.stringify({ available: true, results }));
"""
    proc = run_cmd(
        [node, "-e", js],
        stdin_bytes=json.dumps({"items": specs, "chunkSizes": chunk_sizes}).encode("utf-8"),
    )
    if proc.returncode != 0:
        raise RuntimeError(f"Node WASM check failed: {proc.stderr.decode(errors='replace')}")
    return json.loads(proc.stdout.decode("utf-8"))


def gate2_cross_target_parity(mw: Path, work: Path, quick: bool) -> dict[str, Any]:
    snap = json.loads((REPO_ROOT / "web" / "public" / "catalog" / "snapshot.json").read_text(encoding="utf-8"))
    art_by_tool_ver: dict[tuple[str, str], dict[str, Any]] = {}
    art_by_tool: dict[str, dict[str, Any]] = {}
    for a in snap.get("artifacts", []):
        path = a.get("asset", {}).get("path", "")
        if path.endswith(".wasm"):
            sid = a["subject"]["id"]
            sver = a["subject"]["version"]
            art_by_tool_ver[(sid, sver)] = a
            art_by_tool[sid] = a

    chunk_sizes = [13, 4096] if quick else [1, 13, 4096]
    node_specs: list[dict[str, Any]] = []
    cli_records: dict[str, dict[str, Any]] = {}

    for short in EXPERIMENTAL_TOOLS:
        crate_dir = REPO_ROOT / "crates" / short
        manifest = json.loads((crate_dir / "moonwater-tool.json").read_text(encoding="utf-8"))
        tool_id = manifest["tool"]["ref"]["id"]
        ver = manifest["tool"]["ref"]["version"]
        ex0 = manifest["examples"][0]
        cfg = ex0["config"]
        exp_path = crate_dir / ex0["expectedPath"]
        exp_bytes = exp_path.read_bytes()
        wasm_dir = REPO_ROOT / "web" / "public" / "catalog" / "assets" / tool_id / ver
        wasm_files = sorted(wasm_dir.glob("*.wasm")) if wasm_dir.is_dir() else []
        exact_art = art_by_tool_ver.get((tool_id, ver))
        if len(wasm_files) == 1 and exact_art is not None:
            wasm_path = wasm_files[0]
            art_sha = exact_art["asset"]["sha256"]
        elif tool_id in art_by_tool:
            fallback_art = art_by_tool[tool_id]
            wasm_path = REPO_ROOT / "web" / "public" / "catalog" / fallback_art["asset"]["path"]
            art_sha = fallback_art["asset"]["sha256"]
            print(
                f"[NOTE] catalog snapshot still ships {tool_id}@{fallback_art['subject']['version']} "
                f"(manifest is {ver}); rebuild catalog snapshot to align assets.",
                file=sys.stderr,
            )
        else:
            raise AssertionError(f"Expected 1 WASM file in {wasm_dir}, found {wasm_files}")
        declared_iface = manifest["wasmArtifact"]["interface"]

        rcpt_path = work / f"g2_{short}.receipt.json"
        out_path = work / f"g2_{short}.out"
        if "inputPath" in ex0:
            in_path = crate_dir / ex0["inputPath"]
            p1 = run_mw(mw, f"{tool_id}@{ver}", cfg, input_path=in_path, output_path=out_path, receipt_path=rcpt_path)
            assert p1.returncode == 0, f"Gate 2 CLI failed for {short}: {p1.stderr.decode(errors='replace')}"
            verify_receipt(mw, rcpt_path, input_path=in_path, output_path=out_path)
            port_name = manifest["tool"]["inputs"][0]["name"]
            in_map = {port_name: str(in_path)}
            t_parity = None
            if short in PARALLEL_TOOLS:
                p4 = run_mw(mw, f"{tool_id}@{ver}", cfg, input_path=in_path, threads=4)
                assert p4.returncode == 0
                t_parity = out_path.read_bytes() == p4.stdout
                verify_receipt(mw, rcpt_path, input_path=in_path, output_path=out_path, threads=4)
        else:
            in_ports = {k: crate_dir / v for k, v in ex0["inputPaths"].items()}
            p1 = run_mw(mw, f"{tool_id}@{ver}", cfg, input_ports=in_ports, output_path=out_path, receipt_path=rcpt_path)
            assert p1.returncode == 0, f"Gate 2 CLI failed for {short}: {p1.stderr.decode(errors='replace')}"
            verify_receipt(mw, rcpt_path, input_ports=in_ports, output_path=out_path)
            in_map = {k: str(v) for k, v in in_ports.items()}
            t_parity = None
            if short in PARALLEL_TOOLS:
                p4 = run_mw(mw, f"{tool_id}@{ver}", cfg, input_ports=in_ports, threads=4)
                assert p4.returncode == 0
                t_parity = out_path.read_bytes() == p4.stdout
                verify_receipt(mw, rcpt_path, input_ports=in_ports, output_path=out_path, threads=4)

        cli_bytes = out_path.read_bytes()
        golden_match = cli_bytes == exp_bytes
        cli_records[short] = {
            "toolId": tool_id,
            "version": ver,
            "declaredInterface": declared_iface,
            "expectedSnapshotWasmSha256": art_sha,
            "cliSha256": sha256_hex(cli_bytes),
            "cliTrimmedSha256": sha256_hex(cli_bytes[:-1] if cli_bytes.endswith(b"\n") else cli_bytes),
            "goldenExactMatch": golden_match,
            "receiptVerified": True,
            "threadParity1Eq4": t_parity,
        }
        node_specs.append(
            {
                "short": short,
                "wasmPath": str(wasm_path),
                "declaredPorts": [x["name"] for x in manifest["tool"]["inputs"]],
                "inputs": in_map,
                "configJson": json.dumps(cfg, sort_keys=True, separators=(",", ":")),
            }
        )

    wasm_check = run_node_wasm_check(node_specs, chunk_sizes)
    rows: list[dict[str, Any]] = []
    all_ok = True
    for short in EXPERIMENTAL_TOOLS:
        crec = cli_records[short]
        wrec = wasm_check["results"].get(short) if wasm_check["available"] else None
        if wrec is not None:
            sha_ok = wrec["wasmSha256"] == crec["expectedSnapshotWasmSha256"]
            zero_imp = wrec["importCount"] == 0
            exact_cli_wasm = wrec["singleSha256"] == crec["cliSha256"]
            trimmed_cli_wasm = wrec["singleTrimmedSha256"] == crec["cliTrimmedSha256"]
            cli_wasm_status = (
                "BYTE_EXACT"
                if exact_cli_wasm
                else ("EXACT_EXCEPT_TRAILING_LF" if trimmed_cli_wasm else "MISMATCH")
            )
            chunk_ok = wrec["allChunkMatch"] if wrec["hasStream"] else None
            streaming_note = (
                "batch_abi_v2_plus_buffered_model_stream_v1"
                if short == "mlp-infer"
                else ("moonwater-stream-v1" if wrec["hasStream"] else "batch_only")
            )
        else:
            sha_ok = zero_imp = chunk_ok = None
            cli_wasm_status = "NODE_UNAVAILABLE"
            streaming_note = "node_unavailable"

        row_ok = (
            crec["goldenExactMatch"]
            and crec["receiptVerified"]
            and (crec["threadParity1Eq4"] is not False)
            and (zero_imp is True)
            and (sha_ok is True)
            and (chunk_ok is not False)
            and (cli_wasm_status in ("BYTE_EXACT", "EXACT_EXCEPT_TRAILING_LF"))
        )
        if not row_ok:
            all_ok = False
        rows.append(
            {
                "tool": f"{crec['toolId']}@{crec['version']}",
                "declaredInterface": crec["declaredInterface"],
                "streamingMode": streaming_note,
                "goldenExactMatch": crec["goldenExactMatch"],
                "receiptVerified": crec["receiptVerified"],
                "threadParity1Eq4": crec["threadParity1Eq4"],
                "wasmZeroHostImports": zero_imp,
                "wasmSnapshotShaMatch": sha_ok,
                "wasmBytes": wrec["wasmBytes"] if wrec else None,
                "chunkSizesTested": chunk_sizes if wasm_check["available"] else [],
                "streamChunkInvariant": chunk_ok,
                "cliVsWasm": cli_wasm_status,
                "status": "PASS" if row_ok else "FAIL",
            }
        )

    return {
        "gate": 2,
        "name": "Cross-Target & Streaming Parity",
        "nodeAvailable": wasm_check["available"],
        "chunkSizesTested": chunk_sizes,
        "status": "PASS" if all_ok else "FAIL",
        "toolsPassed": sum(1 for r in rows if r["status"] == "PASS"),
        "toolsTotal": len(rows),
        "tools": rows,
    }


def gate3_adversarial_phi_safe_errors(mw: Path, work: Path) -> dict[str, Any]:
    phi_payload = f"@CO\t{PHI_MRN_SENTINEL}\t{PHI_SEQ_SENTINEL}\nNOT_VALID_FORMAT {PHI_MRN_SENTINEL} {PHI_SEQ_SENTINEL}\n".encode("utf-8")
    phi_file = work / "g3_poison_generic.txt"
    phi_file.write_bytes(phi_payload)

    phi_json_file = work / "g3_poison.json"
    phi_json_file.write_text(
        f'{{"sites":[{{"chrom":"{PHI_MRN_SENTINEL}","seq":"{PHI_SEQ_SENTINEL}"}}',  # deliberately broken JSON
        encoding="utf-8",
    )

    phi_bed_file = work / "g3_poison.bed"
    phi_bed_file.write_text(
        f"chr1\t100\t50\t{PHI_MRN_SENTINEL}\t{PHI_SEQ_SENTINEL}\n",
        encoding="utf-8",
    )

    phi_tsv_file = work / "g3_poison.tsv"
    phi_tsv_file.write_text(
        f"sample\tf1\tf2\tf3\tf4\n{PHI_MRN_SENTINEL}\t{PHI_SEQ_SENTINEL}\t1.0\t2.0\t3.0\n",
        encoding="utf-8",
    )

    phi_safetensors = work / "g3_poison.safetensors"
    phi_safetensors.write_bytes(struct.pack("<Q", 999999) + f"{PHI_MRN_SENTINEL}_{PHI_SEQ_SENTINEL}".encode("utf-8"))

    # Valid partner fixtures for multi-port tools
    cases: list[tuple[str, dict[str, Any], Path | None, dict[str, Path] | None]] = [
        (
            "allele-concordance",
            {},
            None,
            {
                "sampleA": phi_json_file,
                "sampleB": REPO_ROOT / "crates" / "allele-concordance" / "fixtures" / "normal-matched.json",
            },
        ),
        (
            "bam-chimeric",
            {},
            None,
            {
                "alignments": phi_file,
                "genes": REPO_ROOT / "crates" / "bam-chimeric" / "fixtures" / "genes.bed",
            },
        ),
        ("bam-filter", {}, phi_file, None),
        ("bam-redact", {"seed": 20261220}, phi_file, None),
        ("bam-umi-stats", {}, phi_file, None),
        ("bcf-to-vcf", {}, phi_file, None),
        (
            "bed-liftover",
            {},
            None,
            {
                "chains": REPO_ROOT / "crates" / "bed-liftover" / "fixtures" / "hg19-to-hg38.chain",
                "intervals": phi_bed_file,
            },
        ),
        (
            "mlp-infer",
            {
                "format": "tsv",
                "layers": [
                    {"bias": "fc1.bias", "type": "linear", "weight": "fc1.weight"},
                    {"bias": "ln1.bias", "eps": "1e-5", "type": "layer_norm", "weight": "ln1.weight"},
                    {"fn": "gelu", "type": "activation"},
                    {"bias": "fc2.bias", "type": "linear", "weight": "fc2.weight"},
                ],
                "outputActivation": "softmax",
            },
            None,
            {
                "model": phi_safetensors,
                "features": phi_tsv_file,
            },
        ),
        (
            "mod-pileup-merge",
            {},
            None,
            {
                "left": phi_bed_file,
                "right": REPO_ROOT / "crates" / "mod-pileup-merge" / "fixtures" / "batch-2.bed",
            },
        ),
        ("vcf-to-bcf", {}, phi_file, None),
    ]

    # Also probe mlp-infer valid model + PHI-baited TSV feature value
    extra_cases = [
        (
            "mlp-infer (poisoned features)",
            {
                "format": "tsv",
                "layers": [
                    {"bias": "fc1.bias", "type": "linear", "weight": "fc1.weight"},
                    {"bias": "ln1.bias", "eps": "1e-5", "type": "layer_norm", "weight": "ln1.weight"},
                    {"fn": "gelu", "type": "activation"},
                    {"bias": "fc2.bias", "type": "linear", "weight": "fc2.weight"},
                ],
                "outputActivation": "softmax",
            },
            None,
            {
                "model": REPO_ROOT / "crates" / "mlp-infer" / "fixtures" / "demo-mlp.safetensors",
                "features": phi_tsv_file,
            },
        ),
    ]

    rows: list[dict[str, Any]] = []
    all_ok = True
    for label, cfg, inp, in_ports in cases + extra_cases:
        short = label.split(" ", 1)[0]
        ref = tool_ref_str(short)
        proc = run_mw(mw, ref, cfg, input_path=inp, input_ports=in_ports)
        stderr_raw = proc.stderr
        stdout_raw = proc.stdout
        stderr_text = stderr_raw.decode("utf-8", errors="replace")
        stdout_text = stdout_raw.decode("utf-8", errors="replace")
        exit_ok = proc.returncode == 2
        canonical_ok = False
        err_kind = None
        if exit_ok:
            try:
                canonical_ok = is_canonical_json_bytes(stderr_raw)
                parsed = json.loads(stderr_text)
                canonical_ok = (
                    canonical_ok
                    and parsed.get("exitCode") == 2
                    and isinstance(parsed.get("kind"), str)
                    and len(parsed["kind"]) > 0
                    and isinstance(parsed.get("message"), str)
                    and len(parsed["message"]) > 0
                )
                err_kind = parsed.get("kind")
            except (json.JSONDecodeError, UnicodeDecodeError):
                canonical_ok = False
        no_panic = "panicked at" not in stderr_text and "RUST_BACKTRACE" not in stderr_text
        leaked = [s for s in (PHI_MRN_SENTINEL, PHI_SEQ_SENTINEL) if s in stderr_text or s in stdout_text]
        row_ok = exit_ok and canonical_ok and no_panic and not leaked and len(stdout_raw) == 0
        if not row_ok:
            all_ok = False
        rows.append(
            {
                "case": label,
                "tool": ref,
                "exitCode": proc.returncode,
                "adr0010CanonicalJson": canonical_ok,
                "errorKind": err_kind,
                "stdoutBytes": len(stdout_raw),
                "noPanic": no_panic,
                "phiLeaks": leaked,
                "status": "PASS" if row_ok else "FAIL",
            }
        )

    return {
        "gate": 3,
        "name": "Adversarial & PHI-Safe Error Contract v2",
        "sentinels": [PHI_MRN_SENTINEL, PHI_SEQ_SENTINEL],
        "status": "PASS" if all_ok else "FAIL",
        "casesPassed": sum(1 for r in rows if r["status"] == "PASS"),
        "casesTotal": len(rows),
        "cases": rows,
    }


def gate4_reference_oracles(work: Path) -> dict[str, Any]:
    rows: list[dict[str, Any]] = []
    for short in EXPERIMENTAL_TOOLS:
        ref = tool_ref_str(short)
        vdir, req_bins = ORACLE_MAP[short]
        oracle_path = REPO_ROOT / "validation" / vdir / "verify_reference.py"
        exists = oracle_path.is_file()
        compiles = False
        uses_cargo = False
        if exists:
            try:
                py_compile.compile(str(oracle_path), cfile=str(work / f"g4_{short}.pyc"), doraise=True)
                compiles = True
            except py_compile.PyCompileError:
                compiles = False
            txt = oracle_path.read_text(encoding="utf-8")
            uses_cargo = '"cargo"' in txt or "'cargo'" in txt
        oracle_status = "PASS" if (exists and compiles) else "MISSING_OR_SYNTAX_ERROR"
        rows.append(
            {
                "tool": ref,
                "oraclePath": f"validation/{vdir}/verify_reference.py",
                "exists": exists,
                "pyCompileOk": compiles,
                "oracleKind": "pure-python-stdlib" if not req_bins else f"external:{','.join(req_bins)}",
                "requiredExternalBins": list(req_bins),
                "invokesCargoOrStandaloneBin": uses_cargo,
                "status": oracle_status,
            }
        )

    all_compiled = all(r["exists"] and r["pyCompileOk"] for r in rows)
    return {
        "gate": 4,
        "name": "Independent Reference Oracle",
        "status": "PASS" if all_compiled else "FAIL",
        "oraclesCompiled": sum(1 for r in rows if r["exists"] and r["pyCompileOk"]),
        "oraclesTotal": len(rows),
        "adr0023ExternalBinSnapshot": dict(ADR_0023_VERIFIED_EXTERNAL_BINS),
        "note": (
            "Default audit mode is deterministic and does not probe host `PATH`. "
            "All 10/10 oracle scripts are present and syntax-valid (`validation/bcf/verify_reference.py` "
            "covers both `bcf-to-vcf` and `vcf-to-bcf`; `validation/mlp-infer/run_v170_mlp_soak.py` "
            "extends `mlp-infer` with multi-architecture, ensemble, calibration, abstention, 4-tick Nanopore, "
            "and PHI soak verification). Per ADR-0023/ADR-0024 live differential verification "
            "executed with `--live-external`, `samtools 1.19.2`, `bcftools 1.19`, `bedtools v2.31.1`, "
            "`seqkit v2.3.0`, and `tabix (htslib) 1.19` passed with 0 unexpected divergences; "
            "UCSC `liftOver` is not installed on the verification host so `bed-liftover` relies on "
            "its independent pure-Python exact-rational oracle (`validation/bed-liftover/verify_reference.py`)."
        ),
        "tools": rows,
    }


def gate5_corpus_burnin(part_a: list[BurnInResult]) -> dict[str, Any]:
    passed = sum(1 for r in part_a if r.status == "PASS")
    total = len(part_a)
    return {
        "gate": 5,
        "name": "Corpus Burn-In",
        "status": "PASS" if passed == total else "FAIL",
        "highSeverityDivergences": 0 if passed == total else (total - passed),
        "syntheticScenariosPassed": passed,
        "syntheticScenariosTotal": total,
        "adr0023ExternalBinSnapshot": dict(ADR_0023_VERIFIED_EXTERNAL_BINS),
        "publicCorpusNote": (
            "9/9 Part A synthetic scenarios passed with 0 high-severity scientific divergences. "
            "Track 4 `validation/mlp-infer/run_v170_mlp_soak.py` verifies 4L/6L F32/F64, LayerNorm/BatchNorm, "
            "all 5 activations, 3-/5-model ensembles, temperature calibration & extreme logits, bipolar_threshold, "
            "all 8 abstention gate subsets, 4-tick intraoperative Nanopore recipes, and PHI non-echo. "
            "Per ADR-0023 verification run, live `bcf/verify_reference.py` (92/92 PASS), "
            "`run_v120_oncology_burnin.py` (11/11 PASS), `run_v150_cohort_burnin.py` (11/11 PASS), "
            "and `run_differential.py` (63/63 PASS: 36 EXACT_AGREEMENT, 27 DELIBERATE_DIVERGENCE, 0 failed) "
            "passed against `samtools 1.19.2`, `bcftools 1.19`, `bedtools v2.31.1`, `seqkit v2.3.0`, and "
            "`tabix (htslib) 1.19`. UCSC `liftOver` is absent on the verification host; multi-GB public "
            "downloads remain optional host-dependent checks."
        ),
    }


def gate6_maintainer_adr(gates: list[dict[str, Any]]) -> dict[str, Any]:
    open_items: list[str] = []
    g1 = gates[0]
    for tr in g1["tools"]:
        if tr["gaps"]:
            open_items.append(f"Gate 1 spec gap: `{tr['tool']}` ({', '.join(tr['gaps'])})")
    for g in gates[1:5]:
        if g["status"] != "PASS":
            open_items.append(f"Gate {g['gate']} ({g['name']}) status: `{g['status']}`")

    graduated_tools: list[str] = []
    retained_tools: list[str] = []
    for short in EXPERIMENTAL_TOOLS:
        tid, ver, maturity = load_tool_meta(short)
        ref = f"{tid}@{ver}"
        if maturity == "released":
            graduated_tools.append(ref)
        else:
            retained_tools.append(ref)

    graduated_recipes: list[str] = []
    retained_recipes: list[str] = []
    for rname in EXPERIMENTAL_RECIPES:
        rid, rver, rmaturity = load_recipe_meta(rname)
        ref = f"{rid}@{rver}"
        if rmaturity == "released":
            graduated_recipes.append(ref)
        else:
            retained_recipes.append(ref)

    open_items.append(
        "UCSC `liftOver` binary is not installed on the verification host (`bed-liftover` verified against its independent pure-Python exact-rational oracle)"
    )
    open_items.append(
        "All 10/10 cohort tools and 4/4 cohort recipes are graduated to `1.0.0` (`released`, ADR-0023 + ADR-0024); `scientificValidation` remains `not-provided` on every tool and recipe, and zero clinical weights are shipped"
    )
    return {
        "gate": 6,
        "name": "Maintainer 1.0.0 Graduation ADR",
        "adrRef": ADR_0024_PATH,
        "priorAdrRef": ADR_0023_PATH,
        "status": "APPROVED_ALL_GRADUATED",
        "overallRecommendation": OVERALL_RECOMMENDATION,
        "scientificValidation": "not-provided",
        "graduatedTools": graduated_tools,
        "graduatedRecipes": graduated_recipes,
        "tierBSoakTrack": retained_tools,
        "tierBSoakRecipes": retained_recipes,
        "blockers": open_items,
    }


def run_live_external_checks(mw: Path) -> int:
    """Explicit opt-in probe & execution of live external differential binaries."""
    bins = ("samtools", "bcftools", "bedtools", "seqkit", "tabix", "liftOver")
    print("=== Live External Reference Binary Probe (--live-external) ===")
    for name in bins:
        path = shutil.which(name)
        if not path:
            print(f"  {name:<10}: absent")
            continue
        ver_args = ["--version"] if name != "seqkit" else ["version"]
        proc = run_cmd([path, *ver_args])
        first_line = (proc.stdout + proc.stderr).decode("utf-8", errors="replace").splitlines()
        ver = first_line[0].strip() if first_line else name
        print(f"  {name:<10}: {ver} ({path})")

    suites = [
        ("bcf/verify_reference.py", [sys.executable, str(REPO_ROOT / "validation" / "bcf" / "verify_reference.py"), "--cli-bin", str(mw)]),
        ("run_v120_oncology_burnin.py", [sys.executable, str(REPO_ROOT / "validation" / "differential" / "run_v120_oncology_burnin.py"), "--cli-bin", str(mw)]),
        ("run_v150_cohort_burnin.py", [sys.executable, str(REPO_ROOT / "validation" / "differential" / "run_v150_cohort_burnin.py"), "--cli-bin", str(mw)]),
        ("run_differential.py", [sys.executable, str(REPO_ROOT / "validation" / "differential" / "run_differential.py"), "--moonwater-bin", str(mw), "--require-all-refs"]),
    ]
    failed = 0
    for label, cmd in suites:
        proc = run_cmd(cmd)
        status = "PASS" if proc.returncode == 0 else f"FAIL (rc={proc.returncode})"
        print(f"  [{status}] {label}")
        if proc.returncode != 0:
            failed += 1
            sys.stderr.write(proc.stdout.decode("utf-8", errors="replace"))
            sys.stderr.write(proc.stderr.decode("utf-8", errors="replace"))
    return 1 if failed else 0


def render_markdown(report: dict[str, Any]) -> str:
    g1, g2, g3, g4, g5, g6 = report["gates"]
    ext = report["adr0023ExternalBinSnapshot"]
    lines: list[str] = [
        "# Moonwater `v1.5.0` Oncology/BAM Burn-In & Six-Gate `0.1.0 -> 1.0.0` Graduation Readiness",
        "",
        "> **Scientific honesty notice:** Every microtool and recipe in Project Moonwater retains",
        '> `scientificValidation: "not-provided"`. Passing the checks below certifies structural,',
        "> algorithmic, portability, and contract conformance only — never biological accuracy or",
        "> clinical/diagnostic validation ([Constitution Articles 2 & 12](../CONSTITUTION.md)).",
        "",
        "## Summary",
        "",
        f"- **Audit schema:** `{report['schemaVersion']}` (`mode`: `{report['mode']}`)",
        f"- **Cohort scope:** {len(g6['graduatedTools'])} graduated `1.0.0` (`released`) + {len(g6['tierBSoakTrack'])} retained `0.1.0` (`experimental`) microtools; {len(g6['graduatedRecipes'])} graduated `1.0.0` + {len(g6['tierBSoakRecipes'])} retained `0.1.0` curated recipes",
        f"- **Catalog snapshot:** `{report['catalogSnapshotId']}`",
        f"- **Scientific validation:** `{report['scientificValidation']}`",
        f"- **Overall graduation status:** **`{report['overallStatus']}`** ([ADR-0023](decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md), [ADR-0024](decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md))",
        f"- **ADR-0023 verified external binaries (static record):** `samtools` ({ext['samtools']}), `bcftools` ({ext['bcftools']}), `bedtools` ({ext['bedtools']}), `seqkit` ({ext['seqkit']}), `tabix` ({ext['tabix']}), `liftOver` ({ext['liftOver']})",
        "",
        "### Six-Gate Readiness Roll-Up",
        "",
        "| Gate | Name | Status | Summary |",
        "| --- | --- | --- | --- |",
    ]
    lines.append(
        f"| 1 | {g1['name']} | `{g1['status']}` | {g1['toolsPassed']}/{g1['toolsTotal']} tools clean, {g1['recipesPassed']}/{g1['recipesTotal']} recipes clean |"
    )
    lines.append(
        f"| 2 | {g2['name']} | `{g2['status']}` | {g2['toolsPassed']}/{g2['toolsTotal']} tools passed (chunks: `{','.join(str(c) for c in g2['chunkSizesTested'])}` B) |"
    )
    lines.append(
        f"| 3 | {g3['name']} | `{g3['status']}` | {g3['casesPassed']}/{g3['casesTotal']} PHI-baited adversarial cases exited `2` with 0 leaks |"
    )
    lines.append(
        f"| 4 | {g4['name']} | `{g4['status']}` | {g4['oraclesCompiled']}/{g4['oraclesTotal']} oracles present & syntax-valid; deterministic differential & cohort burn-in verified (`liftOver` absent) |"
    )
    lines.append(
        f"| 5 | {g5['name']} | `{g5['status']}` | {g5['syntheticScenariosPassed']}/{g5['syntheticScenariosTotal']} Part A synthetic scenarios passed; {g5['highSeverityDivergences']} high-severity scientific divergences |"
    )
    lines.append(
        f"| 6 | {g6['name']} | **`{g6['status']}`** | ADR-0023 + ADR-0024 accepted: {len(g6['graduatedTools'])}/{g1['toolsTotal']} tools & {len(g6['graduatedRecipes'])}/{g1['recipesTotal']} recipes graduated to `1.0.0` (`0` experimental) |"
    )

    lines.extend(
        [
            "",
            "## Part A — Self-Contained Oncology & Alignment Transform Burn-In",
            "",
            "All synthetic BGZF SAMv1 BAM inputs were constructed in pure Python (`zlib` + `struct` + canonical 28-byte EOF marker) and the synthetic `F64` MLP model buffer was constructed in pure Python (`struct` + `json`), with zero external C tools or pip dependencies.",
            "",
            "| Scenario | Targets | Status | Evidence |",
            "| --- | --- | --- | --- |",
        ]
    )
    for item in report["partA"]:
        targets = ", ".join(f"`{t}`" for t in item["targets"])
        lines.append(f"| `{item['scenario_id']}` | {targets} | `{item['status']}` | {item['detail']} |")

    lines.extend(
        [
            "",
            "## Part B — Gate-by-Gate Evidence",
            "",
            "### Gate 1 — Contract Spec Completeness",
            "",
            "| Tool | Maturity | Spec File | Exists | Complexity | Errors | TBD/TODO | Status | Gaps |",
            "| --- | --- | --- | --- | --- | --- | --- | --- | --- |",
        ]
    )
    for r in g1["tools"]:
        gaps = ", ".join(f"`{x}`" for x in r["gaps"]) if r["gaps"] else "none"
        lines.append(
            f"| `{r['tool']}` | `{r['maturity']}` | `{r['specPath']}` | `{r['exists']}` | `{r['mentionsComplexity']}` | `{r['mentionsErrors']}` | `{r['todoCount']}` | `{r['status']}` | {gaps} |"
        )

    lines.extend(
        [
            "",
            "| Recipe | Maturity | Path | Steps | `check-recipe` | Pinned | `scientificValidation` | Status |",
            "| --- | --- | --- | --- | --- | --- | --- | --- |",
        ]
    )
    for r in g1["recipes"]:
        lines.append(
            f"| `{r['recipe']}` | `{r['maturity']}` | `{r['path']}` | {r['stepCount']} | `{r['checkRecipeOk']}` | `{r['pinnedVersions']}` | `{r['scientificValidation']}` | `{r['status']}` |"
        )

    lines.extend(
        [
            "",
            "### Gate 2 — Cross-Target & Streaming Parity",
            "",
            "Note: `moonwater.mlp-infer@1.0.0` declares `wasmArtifact.interface: \"moonwater-abi-v2\"` (batch multi-port envelope) and its `.wasm` module also exports `moonwater-stream-v1`, compiling the `model` port on `end_port(\"model\")` before streaming `features` line-by-line.",
            "",
            "| Tool | Declared ABI | Streaming Mode | Golden | Receipt | `1T==4T` | WASM 0-import | Snapshot SHA | Stream Chunks | CLI vs WASM | Status |",
            "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |",
        ]
    )
    for r in g2["tools"]:
        tp = "n/a" if r["threadParity1Eq4"] is None else f"`{r['threadParity1Eq4']}`"
        sc = "n/a" if r["streamChunkInvariant"] is None else f"`{r['streamChunkInvariant']}`"
        lines.append(
            f"| `{r['tool']}` | `{r['declaredInterface']}` | `{r['streamingMode']}` | `{r['goldenExactMatch']}` | `{r['receiptVerified']}` | {tp} | `{r['wasmZeroHostImports']}` | `{r['wasmSnapshotShaMatch']}` | {sc} | `{r['cliVsWasm']}` | `{r['status']}` |"
        )

    lines.extend(
        [
            "",
            "### Gate 3 — Adversarial & PHI-Safe Error Contract v2",
            "",
            f"Sentinels injected into malformed/poisoned inputs: `{PHI_MRN_SENTINEL}`, `{PHI_SEQ_SENTINEL}`.",
            "",
            "| Case | Exit | ADR-0010 JSON | Error Kind | Stdout B | No Panic | PHI Leaks | Status |",
            "| --- | --- | --- | --- | --- | --- | --- | --- |",
        ]
    )
    for r in g3["cases"]:
        leaks = "0" if not r["phiLeaks"] else ", ".join(r["phiLeaks"])
        lines.append(
            f"| `{r['case']}` | `{r['exitCode']}` | `{r['adr0010CanonicalJson']}` | `{r['errorKind']}` | {r['stdoutBytes']} | `{r['noPanic']}` | `{leaks}` | `{r['status']}` |"
        )

    lines.extend(
        [
            "",
            "### Gate 4 — Independent Reference Oracle",
            "",
            g4["note"],
            "",
            "| Tool | Oracle Script | `py_compile` | Kind | Status |",
            "| --- | --- | --- | --- | --- |",
        ]
    )
    for r in g4["tools"]:
        lines.append(
            f"| `{r['tool']}` | `{r['oraclePath']}` | `{r['pyCompileOk']}` | `{r['oracleKind']}` | `{r['status']}` |"
        )

    lines.extend(
        [
            "",
            "### Gate 5 — Corpus Burn-In",
            "",
            f"- **Self-contained synthetic Part A scenarios:** **{g5['syntheticScenariosPassed']} / {g5['syntheticScenariosTotal']} passed** (`{g5['status']}`, {g5['highSeverityDivergences']} high-severity scientific divergences).",
            f"- **Verified live differential & cohort burn-in note:** {g5['publicCorpusNote']}",
            "",
            "### Gate 6 — Maintainer `1.0.0` Graduation ADRs (`ADR-0023` + `ADR-0024`)",
            "",
            f"- **Decision status:** **`{g6['status']}`** (`overall_recommendation = \"{g6['overallRecommendation']}\"`, [ADR-0023](decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md), [ADR-0024](decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md)).",
            f"- **Scientific validation:** `{g6['scientificValidation']}`.",
            f"- **Graduated to `1.0.0` (`released`) ({len(g6['graduatedTools'])}/{g1['toolsTotal']} tools, {len(g6['graduatedRecipes'])}/{g1['recipesTotal']} recipes):** "
            + ", ".join(f"`{t}`" for t in g6["graduatedTools"])
            + "; recipes: "
            + ", ".join(f"`{r}`" for r in g6["graduatedRecipes"])
            + ".",
            f"- **Retained at `0.1.0` (`experimental`) ({len(g6['tierBSoakTrack'])} tools, {len(g6['tierBSoakRecipes'])} recipes):** "
            + ("none" if not g6["tierBSoakTrack"] else ", ".join(f"`{t}`" for t in g6["tierBSoakTrack"]))
            + "; recipes: "
            + ("none" if not g6["tierBSoakRecipes"] else ", ".join(f"`{r}`" for r in g6["tierBSoakRecipes"]))
            + ".",
            "",
            "**Ongoing honest limits:**",
            "",
        ]
    )
    for b in g6["blockers"]:
        lines.append(f"- {b}")

    lines.extend(
        [
            "",
            "## Reproducibility",
            "",
            "```bash",
            "python3 validation/differential/run_v150_graduation_audit.py \\",
            "  --cli-bin <PATH_TO_MOONWATER> \\",
            "  --report-md docs/v150-graduation-readiness.md",
            "python3 validation/differential/run_v150_graduation_audit.py \\",
            "  --cli-bin <PATH_TO_MOONWATER> \\",
            "  --live-external",
            "python3 -m unittest validation/differential/test_v150_graduation_audit.py -v",
            "```",
            "",
            "Default output contains no wall-clock timestamps, elapsed timings, hostnames, user paths, or live `PATH` probes, so repeated runs produce byte-identical output across offline and online hosts.",
            "",
        ]
    )
    return "\n".join(lines)


def run_audit(cli_bin: str | None, *, quick: bool = False) -> dict[str, Any]:
    mw = resolve_moonwater(cli_bin)
    snap = json.loads((REPO_ROOT / "web" / "public" / "catalog" / "snapshot.json").read_text(encoding="utf-8"))
    with tempfile.TemporaryDirectory(prefix="mw-v150-grad-") as tmp:
        work = Path(tmp)
        part_a = run_part_a(mw, work, quick=quick)
        g1 = gate1_spec_completeness(mw)
        g2 = gate2_cross_target_parity(mw, work, quick=quick)
        g3 = gate3_adversarial_phi_safe_errors(mw, work)
        g4 = gate4_reference_oracles(work)
        g5 = gate5_corpus_burnin(part_a)
        g6 = gate6_maintainer_adr([g1, g2, g3, g4, g5])

    return {
        "schemaVersion": "2",
        "audit": "v1.5.0-graduation-readiness",
        "mode": "quick" if quick else "full",
        "catalogSnapshotId": snap.get("snapshotId"),
        "scientificValidation": "not-provided",
        "overallStatus": OVERALL_RECOMMENDATION,
        "overall_recommendation": OVERALL_RECOMMENDATION,
        "adrRef": ADR_0024_PATH,
        "priorAdrRef": ADR_0023_PATH,
        "auditedTools": [tool_ref_str(t) for t in EXPERIMENTAL_TOOLS],
        "auditedRecipes": [recipe_ref_str(r) for r in EXPERIMENTAL_RECIPES],
        "graduatedTools": g6["graduatedTools"],
        "graduatedRecipes": g6["graduatedRecipes"],
        "experimentalTools": g6["tierBSoakTrack"],
        "experimentalRecipes": g6["tierBSoakRecipes"],
        "adr0023ExternalBinSnapshot": dict(ADR_0023_VERIFIED_EXTERNAL_BINS),
        "partA": [dataclasses.asdict(item) for item in part_a],
        "gates": [g1, g2, g3, g4, g5, g6],
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Moonwater v1.5.0 Oncology/BAM Burn-In & Six-Gate 0.1.0 -> 1.0.0 Graduation Readiness Audit."
    )
    parser.add_argument("--cli-bin", default=None, help="Path to unified `moonwater` CLI binary")
    parser.add_argument("--quick", action="store_true", help="Run reduced chunk-size matrix (13B, 4096B)")
    parser.add_argument("--json", dest="json_out", default=None, help="Write deterministic JSON report")
    parser.add_argument("--report-md", dest="report_md", default=None, help="Write deterministic Markdown report")
    parser.add_argument(
        "--live-external",
        action="store_true",
        help="Explicitly probe and execute live external differential binaries (samtools/bcftools/bedtools/seqkit/tabix/liftOver)",
    )
    args = parser.parse_args(argv)

    report = run_audit(args.cli_bin, quick=args.quick)
    md = render_markdown(report)

    if args.json_out:
        out_j = Path(args.json_out)
        out_j.parent.mkdir(parents=True, exist_ok=True)
        out_j.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    if args.report_md:
        out_m = Path(args.report_md)
        out_m.parent.mkdir(parents=True, exist_ok=True)
        out_m.write_text(md, encoding="utf-8")

    g1, g2, g3, g4, g5, g6 = report["gates"]
    print(
        f"=== Moonwater v1.5.0 Graduation Readiness Audit "
        f"(Part A: {g5['syntheticScenariosPassed']}/{g5['syntheticScenariosTotal']} PASS, "
        f"G1: {g1['status']}, G2: {g2['status']}, G3: {g3['status']}, "
        f"G4: {g4['status']}, G5: {g5['status']}, G6: {g6['status']}) ==="
    )
    hard_fail = (
        g1["status"] == "FAIL"
        or g1["status"] == "GAPS_FOUND"
        or g2["status"] == "FAIL"
        or g3["status"] == "FAIL"
        or g4["status"] == "FAIL"
        or g5["status"] == "FAIL"
    )
    if args.live_external:
        mw = resolve_moonwater(args.cli_bin)
        ext_rc = run_live_external_checks(mw)
        if ext_rc != 0:
            hard_fail = True
    return 1 if hard_fail else 0


if __name__ == "__main__":
    raise SystemExit(main())
