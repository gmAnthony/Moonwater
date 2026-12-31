#!/usr/bin/env python3
"""Opt-in public real-data corpus fetcher, verifier, and offline scale generator.

Project Moonwater — Tier 2 Component Differential Characterization
(NOT Tier 3 Clinical Validation; Constitution Articles 2, 3, 4, 10).

Zero external dependencies: Python 3.12+ standard library only.

Subcommands / Modes (explicit opt-in only; never downloads automatically):
  --list                        List all pinned public genomics datasets in the manifest.
  --download                    Explicitly fetch selected public datasets (streaming with
                                byte/record guardrails) into --out-dir and write
                                MANIFEST.sha256 + CORPUS_METADATA.json.
  --verify <DIR>                Verify every file in <DIR> against MANIFEST.sha256 and
                                validate format headers (VCF/BED/GFF3/FASTQ/FASTA/.chrom.sizes/chain/BCF/BAM).
  --generate-scale-corpus <DIR> Deterministically generate an offline, zero-PHI,
                                real-world-scale stress corpus (GIAB-CMRG-shaped VCF+BED+FASTA,
                                ClinVar-shaped INFO-rich VCF, GENCODE-shaped hierarchical GFF3,
                                5,000 paired Illumina reads, 250 ONT 1-15 kbp reads) with
                                deterministic MANIFEST.sha256.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import random
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
import zlib
from pathlib import Path
from typing import Any, Iterator

SUITE_DIR = Path(__file__).resolve().parent
DEFAULT_MANIFEST = SUITE_DIR / "public_corpus.json"
DEFAULT_SEED = 20261210
USER_AGENT = "Moonwater-Differential-Corpus/1.2.0 (https://moonwater.dev)"
BGZF_EOF_BLOCK = bytes([
    0x1F, 0x8B, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x06, 0x00,
    0x42, 0x43, 0x02, 0x00, 0x1B, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
])


# ---------------------------------------------------------------------------
# Manifest & Hashing Helpers
# ---------------------------------------------------------------------------


def load_manifest(path: Path = DEFAULT_MANIFEST) -> dict[str, Any]:
    data = json.loads(path.read_text(encoding="utf-8"))
    if data.get("schemaVersion") != "moonwater.differential-corpus/v1":
        raise ValueError(
            f"Unsupported corpus manifest schemaVersion: {data.get('schemaVersion')!r}"
        )
    return data


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(1 << 16)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def write_manifest_sha256(out_dir: Path, filenames: list[str]) -> dict[str, dict[str, Any]]:
    """Write deterministic `MANIFEST.sha256` (sorted filenames) and return file stats."""
    entries: dict[str, dict[str, Any]] = {}
    lines: list[str] = []
    for rel in sorted(dict.fromkeys(filenames)):
        fpath = out_dir / rel
        digest = sha256_file(fpath)
        size = fpath.stat().st_size
        entries[rel] = {"sha256": digest, "bytes": size}
        lines.append(f"{digest}  {rel}\n")
    (out_dir / "MANIFEST.sha256").write_text("".join(lines), encoding="utf-8")
    return entries


def parse_manifest_sha256(manifest_path: Path) -> list[tuple[str, str]]:
    pairs: list[tuple[str, str]] = []
    for lineno, raw in enumerate(manifest_path.read_text(encoding="utf-8").splitlines(), start=1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(None, 1)
        if len(parts) != 2 or not re.fullmatch(r"[0-9a-fA-F]{64}", parts[0]):
            raise ValueError(f"Malformed MANIFEST.sha256 entry at line {lineno}: {raw!r}")
        pairs.append((parts[0].lower(), parts[1].strip()))
    return pairs


def parse_region(region: str | None) -> tuple[str, int | None, int | None] | None:
    if not region:
        return None
    if ":" not in region:
        return (region, None, None)
    chrom, coords = region.split(":", 1)
    if "-" not in coords:
        pos = int(coords.replace(",", ""))
        return (chrom, pos, pos)
    s_str, e_str = coords.split("-", 1)
    start = int(s_str.replace(",", ""))
    end = int(e_str.replace(",", ""))
    if start < 1 or end < start:
        raise ValueError(f"Invalid genomic region {region!r}: expected 1 <= start <= end")
    return (chrom, start, end)


# ---------------------------------------------------------------------------
# Streaming HTTP + Multi-Member Gzip/BGZF Decompression (Stdlib Only)
# ---------------------------------------------------------------------------


def iter_stream_lines(
    url: str,
    *,
    compressed: bool,
    max_download_bytes: int,
    timeout_seconds: int = 30,
) -> Iterator[bytes]:
    """Stream lines over HTTPS with strict compressed-byte guardrails.

    Handles both single-member gzip and multi-member BGZF streams cleanly using
    only Python's stdlib ``zlib``.
    """
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    downloaded = 0
    buf = b""
    decomp = zlib.decompressobj(16 + zlib.MAX_WBITS) if compressed else None

    resp = None
    last_err: Exception | None = None
    for attempt in range(3):
        try:
            resp = urllib.request.urlopen(req, timeout=timeout_seconds)
            break
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            last_err = exc
            if attempt < 2:
                import time

                time.sleep(0.5 * (attempt + 1))
    if resp is None:
        assert last_err is not None
        raise last_err

    truncated = False
    with resp:
        while True:
            remaining = max_download_bytes - downloaded
            if remaining <= 0:
                truncated = True
                break
            chunk = resp.read(min(65536, remaining))
            if not chunk:
                break
            downloaded += len(chunk)

            if decomp is None:
                data = chunk
            else:
                out_parts: list[bytes] = []
                pending = chunk
                while pending:
                    try:
                        out_parts.append(decomp.decompress(pending))
                    except zlib.error:
                        # Incomplete or truncated tail when stopping early at byte limit
                        truncated = True
                        pending = b""
                        break
                    if decomp.eof:
                        leftover = decomp.unused_data
                        decomp = zlib.decompressobj(16 + zlib.MAX_WBITS)
                        pending = leftover
                    else:
                        pending = b""
                data = b"".join(out_parts)

            if not data:
                continue
            buf += data
            while True:
                nl = buf.find(b"\n")
                if nl == -1:
                    break
                line = buf[: nl + 1]
                buf = buf[nl + 1 :]
                yield line

    if buf and not truncated:
        yield buf


def _fetch_vcf_with_bcftools(
    url: str,
    region: str,
    dest: Path,
    max_records: int,
) -> tuple[int, str] | None:
    """Use local bcftools view for remote indexed region slicing if available."""
    bcftools = shutil.which("bcftools")
    if not bcftools:
        return None
    proc = subprocess.run(
        [bcftools, "view", "-r", region, url],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if proc.returncode != 0 or not proc.stdout:
        return None
    records = 0
    out_lines: list[bytes] = []
    for raw in proc.stdout.splitlines(keepends=True):
        if raw.startswith(b"#"):
            out_lines.append(raw)
        else:
            if records >= max_records:
                break
            out_lines.append(raw)
            records += 1
    dest.write_bytes(b"".join(out_lines))
    return records, f"bcftools view -r {region}"


def _stream_download_vcf(
    url: str,
    dest: Path,
    *,
    compressed: bool,
    max_records: int,
    max_download_bytes: int,
    region: str | None,
) -> tuple[int, str]:
    parsed_region = parse_region(region)
    if region:
        bc_res = _fetch_vcf_with_bcftools(url, region, dest, max_records)
        if bc_res is not None:
            return bc_res

    records = 0
    saw_header = False
    with dest.open("wb") as fh:
        for line in iter_stream_lines(
            url, compressed=compressed, max_download_bytes=max_download_bytes
        ):
            if line.startswith(b"#"):
                if line.startswith(b"#CHROM"):
                    saw_header = True
                fh.write(line)
                continue
            if parsed_region is not None:
                cols = line.split(b"\t", 3)
                if len(cols) < 2:
                    continue
                chrom = cols[0].decode("utf-8", errors="replace")
                try:
                    pos = int(cols[1])
                except ValueError:
                    continue
                r_chr, r_start, r_end = parsed_region
                if chrom != r_chr:
                    continue
                if r_start is not None and pos < r_start:
                    continue
                if r_end is not None and pos > r_end:
                    continue
            fh.write(line)
            records += 1
            if records >= max_records:
                break
    if not saw_header:
        raise RuntimeError(f"Downloaded VCF from {url} did not contain a #CHROM header line")
    method = f"stdlib-stream (max_records={max_records}" + (
        f", region={region})" if region else ")"
    )
    return records, method


def _stream_download_bed(
    url: str,
    dest: Path,
    *,
    compressed: bool,
    max_records: int,
    max_download_bytes: int,
    region: str | None,
) -> tuple[int, str]:
    parsed_region = parse_region(region)
    records = 0
    with dest.open("wb") as fh:
        for line in iter_stream_lines(
            url, compressed=compressed, max_download_bytes=max_download_bytes
        ):
            stripped = line.strip()
            if not stripped:
                continue
            if stripped.startswith((b"#", b"browser ", b"browser\t", b"track ", b"track\t")):
                fh.write(line)
                continue
            if parsed_region is not None:
                cols = stripped.split(b"\t")
                if len(cols) < 3:
                    continue
                chrom = cols[0].decode("utf-8", errors="replace")
                start, end = int(cols[1]), int(cols[2])
                r_chr, r_start, r_end = parsed_region
                if chrom != r_chr:
                    continue
                if r_start is not None and end <= r_start - 1:
                    continue
                if r_end is not None and start >= r_end:
                    continue
            fh.write(line if line.endswith(b"\n") else line + b"\n")
            records += 1
            if records >= max_records:
                break
    method = f"stdlib-stream (max_records={max_records}" + (
        f", region={region})" if region else ")"
    )
    return records, method


def _stream_download_gff3(
    url: str,
    dest: Path,
    *,
    compressed: bool,
    max_records: int,
    max_download_bytes: int,
    region: str | None,
) -> tuple[int, str]:
    parsed_region = parse_region(region)
    records = 0
    saw_version = False
    with dest.open("wb") as fh:
        for line in iter_stream_lines(
            url, compressed=compressed, max_download_bytes=max_download_bytes
        ):
            if line.startswith(b"##FASTA"):
                break
            if line.startswith(b"#"):
                if line.startswith(b"##gff-version"):
                    saw_version = True
                fh.write(line)
                continue
            if not line.strip():
                continue
            if parsed_region is not None:
                cols = line.split(b"\t")
                if len(cols) < 5:
                    continue
                chrom = cols[0].decode("utf-8", errors="replace")
                start, end = int(cols[3]), int(cols[4])
                r_chr, r_start, r_end = parsed_region
                if chrom != r_chr:
                    continue
                if r_start is not None and end < r_start:
                    continue
                if r_end is not None and start > r_end:
                    continue
            fh.write(line if line.endswith(b"\n") else line + b"\n")
            records += 1
            if records >= max_records:
                break
    if not saw_version:
        raise RuntimeError(f"Downloaded GFF3 from {url} did not contain ##gff-version header")
    method = f"stdlib-stream (max_records={max_records}" + (
        f", region={region})" if region else ")"
    )
    return records, method


def _stream_download_fastq(
    url: str,
    dest: Path,
    *,
    compressed: bool,
    max_records: int,
    max_download_bytes: int,
) -> tuple[int, str]:
    records = 0
    buf: list[bytes] = []
    with dest.open("wb") as fh:
        for line in iter_stream_lines(
            url, compressed=compressed, max_download_bytes=max_download_bytes
        ):
            buf.append(line if line.endswith(b"\n") else line + b"\n")
            if len(buf) == 4:
                if not buf[0].startswith(b"@") or not buf[2].startswith(b"+"):
                    raise RuntimeError(f"Malformed FASTQ record streamed from {url}")
                if len(buf[1].rstrip(b"\r\n")) != len(buf[3].rstrip(b"\r\n")):
                    # Truncated final record at stream boundary; stop cleanly
                    buf.clear()
                    break
                for part in buf:
                    fh.write(part)
                buf.clear()
                records += 1
                if records >= max_records:
                    break
    if records == 0:
        raise RuntimeError(f"Zero complete FASTQ records downloaded from {url}")
    return records, f"stdlib-stream (max_records={max_records})"


def _make_bgzf_block(plain: bytes) -> bytes:
    comp = zlib.compressobj(level=6, method=zlib.DEFLATED, wbits=-15)
    cdata = comp.compress(plain) + comp.flush()
    total_len = 18 + len(cdata) + 8
    header = bytearray([
        0x1F, 0x8B, 0x08, 0x04, 0, 0, 0, 0, 0, 0xFF, 6, 0, ord("B"), ord("C"), 2, 0, 0, 0,
    ])
    struct.pack_into("<H", header, 16, total_len - 1)
    trailer = struct.pack("<II", zlib.crc32(plain) & 0xFFFFFFFF, len(plain))
    return bytes(header) + cdata + trailer


def _write_bgzf_framed(fh: Any, raw_bytes: bytes, block_size: int = 65536) -> None:
    for off in range(0, len(raw_bytes), block_size):
        fh.write(_make_bgzf_block(raw_bytes[off : off + block_size]))
    fh.write(BGZF_EOF_BLOCK)


def _iter_bgzf_blocks(
    url: str,
    *,
    max_download_bytes: int,
    timeout_seconds: int = 60,
) -> Iterator[tuple[bytes, bytes]]:
    """Yield `(raw_block_bytes, inflated_plain_bytes)` for complete BGZF blocks."""
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    downloaded = 0
    buf = bytearray()
    with urllib.request.urlopen(req, timeout=timeout_seconds) as resp:
        eof_upstream = False
        while True:
            while len(buf) >= 12:
                if buf[0] != 0x1F or buf[1] != 0x8B or (buf[3] & 0x04) == 0:
                    raise RuntimeError(f"Stream from {url} is not valid BGZF")
                xlen = struct.unpack_from("<H", buf, 10)[0]
                hdr_end = 12 + xlen
                if len(buf) < hdr_end:
                    break
                bsize: int | None = None
                pos = 12
                while pos + 4 <= hdr_end:
                    si1, si2, slen = buf[pos], buf[pos + 1], struct.unpack_from("<H", buf, pos + 2)[0]
                    pos += 4
                    if si1 == 66 and si2 == 67 and slen == 2 and pos + 2 <= hdr_end:
                        bsize = struct.unpack_from("<H", buf, pos)[0] + 1
                        break
                    pos += slen
                if bsize is None or bsize < hdr_end + 8:
                    raise RuntimeError(f"BGZF block from {url} missing valid BC/BSIZE subfield")
                if len(buf) < bsize:
                    break
                raw_block = bytes(buf[:bsize])
                del buf[:bsize]
                cdata = raw_block[hdr_end:-8]
                plain = zlib.decompress(cdata, wbits=-15)
                yield raw_block, plain

            remaining = max_download_bytes - downloaded
            if remaining <= 0 or eof_upstream:
                break
            chunk = resp.read(min(65536, remaining))
            if not chunk:
                eof_upstream = True
                continue
            downloaded += len(chunk)
            buf.extend(chunk)


def _stream_download_chain(
    url: str,
    dest: Path,
    *,
    compressed: bool,
    max_records: int,
    max_download_bytes: int,
    region: str | None,
) -> tuple[int, str]:
    parsed_region = parse_region(region)
    records = 0
    keep_block = False
    pending_block: list[bytes] = []

    def flush_block(fh: Any) -> bool:
        nonlocal records
        if not pending_block:
            return False
        if keep_block:
            for ln in pending_block:
                fh.write(ln)
            records += 1
        pending_block.clear()
        return records >= max_records

    with dest.open("wb") as fh:
        for line in iter_stream_lines(
            url, compressed=compressed, max_download_bytes=max_download_bytes
        ):
            if line.startswith(b"#") and not pending_block:
                fh.write(line)
                continue
            if line.startswith(b"chain "):
                if flush_block(fh):
                    break
                parts = line.split()
                if len(parts) < 12:
                    raise RuntimeError(f"Malformed chain header from {url}: {line[:80]!r}")
                keep_block = True
                if parsed_region is not None:
                    r_chr, r_start, r_end = parsed_region
                    t_name = parts[2].decode("utf-8", errors="replace")
                    t_start = int(parts[5])
                    t_end = int(parts[6])
                    if t_name != r_chr:
                        keep_block = False
                    elif r_start is not None and t_end <= r_start - 1:
                        keep_block = False
                    elif r_end is not None and t_start >= r_end:
                        keep_block = False
                pending_block.append(line if line.endswith(b"\n") else line + b"\n")
            elif pending_block:
                pending_block.append(line if line.endswith(b"\n") else line + b"\n")
                if not line.strip():
                    if flush_block(fh):
                        break
        else:
            flush_block(fh)
    if records == 0:
        raise RuntimeError(f"Zero complete chain blocks downloaded from {url}")
    method = f"stdlib-stream (max_records={max_records}" + (f", region={region})" if region else ")")
    return records, method


def _stream_download_bcf(
    url: str,
    dest: Path,
    *,
    compressed: bool,
    max_records: int,
    max_download_bytes: int,
    region: str | None,
    timeout_seconds: int,
) -> tuple[int, str]:
    # Peek first block / bytes to distinguish native BCFv2.2 from upstream BGZF VCF.
    if compressed:
        req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
        with urllib.request.urlopen(req, timeout=timeout_seconds) as resp:
            peek_raw = resp.read(65536)
        try:
            decomp = zlib.decompressobj(16 + zlib.MAX_WBITS)
            peek_plain = decomp.decompress(peek_raw)
        except zlib.error:
            peek_plain = b""
    else:
        req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
        with urllib.request.urlopen(req, timeout=timeout_seconds) as resp:
            peek_plain = resp.read(64)

    if peek_plain.startswith(b"BCF\x02\x02"):
        if compressed:
            written = 0
            with dest.open("wb") as fh:
                saw_eof = False
                for raw_block, plain in _iter_bgzf_blocks(
                    url, max_download_bytes=max_download_bytes, timeout_seconds=timeout_seconds
                ):
                    fh.write(raw_block)
                    if not plain and raw_block == BGZF_EOF_BLOCK:
                        saw_eof = True
                    else:
                        written += len(plain)
                if not saw_eof:
                    fh.write(BGZF_EOF_BLOCK)
            return written, f"bgzf-stream-bcf (max_download_bytes={max_download_bytes})"
        req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
        with urllib.request.urlopen(req, timeout=timeout_seconds) as resp:
            raw = resp.read(max_download_bytes)
        with dest.open("wb") as fh:
            _write_bgzf_framed(fh, raw)
        return len(raw), f"raw-bcf-to-bgzf (max_download_bytes={max_download_bytes})"

    # Upstream is VCF/VCF.gz (e.g. 1000g-grch38-chr22-bcf): slice up to max_records & 24 samples, convert to BCFv2.2.
    with tempfile.TemporaryDirectory(prefix="mw-bcf-conv-") as tmp:
        tmp_vcf = Path(tmp) / "slice.vcf"
        tmp_sub = Path(tmp) / "slice_24s.vcf"
        records, vcf_method = _stream_download_vcf(
            url,
            tmp_vcf,
            compressed=compressed,
            max_records=max_records,
            max_download_bytes=max_download_bytes,
            region=region,
        )
        with tmp_vcf.open("rb") as src, tmp_sub.open("wb") as out:
            for line in src:
                if line.startswith(b"##"):
                    out.write(line)
                    continue
                cols = line.rstrip(b"\r\n").split(b"\t")
                if len(cols) > 9 + 24:
                    cols = cols[: 9 + 24]
                out.write(b"\t".join(cols) + b"\n")
        repo_root = SUITE_DIR.parents[1]
        mw_candidates = [
            repo_root / "target" / "release" / "moonwater",
            repo_root / "target" / "debug" / "moonwater",
        ]
        mw_bin = next((p for p in mw_candidates if p.is_file() and os.access(p, os.X_OK)), None)
        if mw_bin is None:
            mw_which = shutil.which("moonwater")
            mw_bin = Path(mw_which) if mw_which else None
        if mw_bin is not None:
            conv = subprocess.run(
                [str(mw_bin), "run", "moonwater.vcf-to-bcf", "--config", "{}", "--input", str(tmp_sub), "--output", str(dest)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            if conv.returncode != 0:
                raise RuntimeError(f"moonwater vcf-to-bcf failed: {conv.stderr.decode('utf-8', errors='replace')}")
            return records, f"{vcf_method} + moonwater.vcf-to-bcf"
        bcftools = shutil.which("bcftools")
        if bcftools is not None:
            conv = subprocess.run(
                [bcftools, "view", "-Ob", "-o", str(dest), str(tmp_sub)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            if conv.returncode != 0:
                raise RuntimeError(f"bcftools view -Ob failed: {conv.stderr.decode('utf-8', errors='replace')}")
            return records, f"{vcf_method} + bcftools view -Ob"
        raise RuntimeError(
            "Converting upstream VCF to BCFv2.2 requires either `moonwater` or `bcftools` on PATH"
        )


def _stream_download_bam(
    url: str,
    dest: Path,
    *,
    max_records: int,
    max_download_bytes: int,
    timeout_seconds: int = 60,
) -> tuple[int, str]:
    plain = bytearray()
    for _, block_plain in _iter_bgzf_blocks(
        url, max_download_bytes=max_download_bytes, timeout_seconds=timeout_seconds
    ):
        plain.extend(block_plain)
    if len(plain) < 12 or plain[:4] != b"BAM\x01":
        raise RuntimeError(f"Downloaded BAM from {url} missing BAM\\x01 magic")

    pos = 4
    l_text = struct.unpack_from("<I", plain, pos)[0]
    pos += 4 + l_text
    if pos + 4 > len(plain):
        raise RuntimeError(f"Truncated BAM header from {url}")
    n_ref = struct.unpack_from("<I", plain, pos)[0]
    pos += 4
    for _ in range(n_ref):
        if pos + 4 > len(plain):
            raise RuntimeError(f"Truncated BAM ref dict from {url}")
        l_name = struct.unpack_from("<I", plain, pos)[0]
        pos += 4 + l_name + 4
        if pos > len(plain):
            raise RuntimeError(f"Truncated BAM ref entry from {url}")

    records = 0
    while records < max_records and pos + 4 <= len(plain):
        block_size = struct.unpack_from("<I", plain, pos)[0]
        if pos + 4 + block_size > len(plain):
            break
        pos += 4 + block_size
        records += 1

    with dest.open("wb") as fh:
        _write_bgzf_framed(fh, bytes(plain[:pos]))
    return records, f"bgzf-stream-bam (max_records={max_records})"


def cmd_download(
    manifest: dict[str, Any],
    out_dir: Path,
    dataset_ids: list[str] | None,
    *,
    max_download_mb: float,
    max_records_override: int | None,
    region: str | None,
    timeout_seconds: int,
) -> dict[str, Any]:
    datasets_by_id = {d["id"]: d for d in manifest["datasets"]}
    selected_ids = dataset_ids if dataset_ids else [d["id"] for d in manifest["datasets"]]
    unknown = [ds_id for ds_id in selected_ids if ds_id not in datasets_by_id]
    if unknown:
        raise ValueError(
            f"Unknown dataset id(s): {', '.join(unknown)}. "
            f"Valid ids: {', '.join(datasets_by_id)}"
        )

    out_dir.mkdir(parents=True, exist_ok=True)
    max_download_bytes = int(max_download_mb * 1024 * 1024)
    written_files: list[str] = []
    dataset_reports: list[dict[str, Any]] = []

    for ds_id in selected_ids:
        ds = datasets_by_id[ds_id]
        fmt = ds["format"]
        compressed = bool(ds.get("compressed", False))
        max_records = max_records_override or int(ds.get("defaultMaxRecords", 5000))
        local_files: list[str] = list(ds["localFiles"])
        fetched_at = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

        try:
            if fmt == "vcf":
                dest = out_dir / local_files[0]
                rec_count, method = _stream_download_vcf(
                    ds["url"],
                    dest,
                    compressed=compressed,
                    max_records=max_records,
                    max_download_bytes=max_download_bytes,
                    region=region,
                )
                written_files.append(local_files[0])
                rec_info: Any = rec_count
            elif fmt == "bed":
                dest = out_dir / local_files[0]
                rec_count, method = _stream_download_bed(
                    ds["url"],
                    dest,
                    compressed=compressed,
                    max_records=max_records,
                    max_download_bytes=max_download_bytes,
                    region=region,
                )
                written_files.append(local_files[0])
                # Also write official GRCh38 primary contig lengths for bed-complement / bed-slop
                chrom_sizes_name = "grch38_primary.chrom.sizes"
                chrom_sizes_path = out_dir / chrom_sizes_name
                chrom_lines = [
                    f"{entry['chrom']}\t{entry['length']}\n"
                    for entry in manifest["grch38PrimaryContigLengths"]
                ]
                chrom_sizes_path.write_text("".join(chrom_lines), encoding="utf-8")
                written_files.append(chrom_sizes_name)
                rec_info = rec_count
            elif fmt == "gff3":
                dest = out_dir / local_files[0]
                rec_count, method = _stream_download_gff3(
                    ds["url"],
                    dest,
                    compressed=compressed,
                    max_records=max_records,
                    max_download_bytes=max_download_bytes,
                    region=region,
                )
                written_files.append(local_files[0])
                rec_info = rec_count
            elif fmt == "fastq":
                dest = out_dir / local_files[0]
                rec_count, method = _stream_download_fastq(
                    ds["url"],
                    dest,
                    compressed=compressed,
                    max_records=max_records,
                    max_download_bytes=max_download_bytes,
                )
                written_files.append(local_files[0])
                rec_info = rec_count
            elif fmt == "fastq-paired":
                dest_r1 = out_dir / local_files[0]
                dest_r2 = out_dir / local_files[1]
                c1, method = _stream_download_fastq(
                    ds["url"],
                    dest_r1,
                    compressed=compressed,
                    max_records=max_records,
                    max_download_bytes=max_download_bytes,
                )
                c2, _ = _stream_download_fastq(
                    ds["secondaryUrl"],
                    dest_r2,
                    compressed=compressed,
                    max_records=c1,
                    max_download_bytes=max_download_bytes,
                )
                if c1 != c2:
                    # Trim R1 down to min(c1, c2) if R2 hit byte cap earlier
                    pair_limit = min(c1, c2)
                    for p in (dest_r1, dest_r2):
                        lines = p.read_bytes().splitlines(keepends=True)
                        p.write_bytes(b"".join(lines[: pair_limit * 4]))
                    rec_info = pair_limit
                else:
                    rec_info = c1
                written_files.extend(local_files[:2])
            elif fmt == "chain":
                dest = out_dir / local_files[0]
                rec_count, method = _stream_download_chain(
                    ds["url"],
                    dest,
                    compressed=compressed,
                    max_records=max_records,
                    max_download_bytes=max_download_bytes,
                    region=region,
                )
                written_files.append(local_files[0])
                rec_info = rec_count
            elif fmt == "bcf":
                dest = out_dir / local_files[0]
                rec_count, method = _stream_download_bcf(
                    ds["url"],
                    dest,
                    compressed=compressed,
                    max_records=max_records,
                    max_download_bytes=max_download_bytes,
                    region=region,
                    timeout_seconds=timeout_seconds,
                )
                written_files.append(local_files[0])
                rec_info = rec_count
            elif fmt == "bam":
                dest = out_dir / local_files[0]
                rec_count, method = _stream_download_bam(
                    ds["url"],
                    dest,
                    max_records=max_records,
                    max_download_bytes=max_download_bytes,
                    timeout_seconds=timeout_seconds,
                )
                written_files.append(local_files[0])
                rec_info = rec_count
            else:
                raise ValueError(f"Unsupported dataset format {fmt!r}")
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            raise RuntimeError(
                f"Failed to download {ds_id} from {ds['url']}: {exc}. "
                "For offline or restricted environments, use `--generate-scale-corpus`."
            ) from exc

        dataset_reports.append(
            {
                "id": ds_id,
                "name": ds["name"],
                "format": fmt,
                "sourceOrganization": ds["sourceOrganization"],
                "license": ds["license"],
                "phiStatus": ds["phiStatus"],
                "url": ds["url"],
                "secondaryUrl": ds.get("secondaryUrl"),
                "fetchedAtUtc": fetched_at,
                "records": rec_info,
                "sliceMethod": method,
                "files": local_files,
            }
        )

    sha_entries = write_manifest_sha256(out_dir, written_files)
    meta = {
        "schemaVersion": "moonwater.differential-corpus-instance/v1",
        "corpusMode": "public-download",
        "tier": "tier-2-component-differential-characterization",
        "scientificValidation": "not-provided",
        "manifestSchemaVersion": manifest["schemaVersion"],
        "generatedAtUtc": datetime.datetime.now(datetime.timezone.utc).strftime(
            "%Y-%m-%dT%H:%M:%SZ"
        ),
        "maxDownloadMb": max_download_mb,
        "region": region,
        "datasets": dataset_reports,
        "files": sha_entries,
    }
    (out_dir / "CORPUS_METADATA.json").write_text(
        json.dumps(meta, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    return meta


# ---------------------------------------------------------------------------
# Deterministic Real-World-Scale Offline Stress Corpus Generator
# ---------------------------------------------------------------------------


def _build_scale_reference(rng: random.Random, chrom_len: int) -> dict[str, str]:
    """Build deterministic multi-contig reference FASTA rich in homopolymers & STRs."""
    bases = "ACGT"
    chroms: dict[str, str] = {}
    for chrom in ("chr1", "chr2", "chr10", "chr17"):
        chunks: list[str] = []
        pos = 0
        while pos < chrom_len:
            rem = chrom_len - pos
            roll = rng.random()
            if roll < 0.12 and rem >= 12:
                # Homopolymer run (6-11 bp)
                b = rng.choice(bases)
                run_len = rng.randint(6, min(11, rem))
                chunks.append(b * run_len)
                pos += run_len
            elif roll < 0.24 and rem >= 16:
                # Dinucleotide tandem repeat (e.g. CACACACACA or GTGTGTGTGT)
                motif = rng.choice(("CA", "GT", "AT", "GA", "CT", "TG"))
                reps = rng.randint(4, min(8, rem // 2))
                chunks.append(motif * reps)
                pos += reps * 2
            elif roll < 0.30 and rem >= 18:
                # Trinucleotide tandem repeat (CAG, CGG, GAA)
                motif = rng.choice(("CAG", "CGG", "GAA", "CCG"))
                reps = rng.randint(3, min(6, rem // 3))
                chunks.append(motif * reps)
                pos += reps * 3
            else:
                block_len = min(rng.randint(25, 60), rem)
                chunks.append("".join(rng.choice(bases) for _ in range(block_len)))
                pos += block_len
        chroms[chrom] = "".join(chunks)
    return chroms


def _write_wrapped_fasta(path: Path, chroms: dict[str, str], width: int = 60) -> None:
    parts: list[str] = []
    for chrom, seq in chroms.items():
        parts.append(f">{chrom} synthetic_grch38_scale_contig len={len(seq)}\n")
        for i in range(0, len(seq), width):
            parts.append(seq[i : i + width] + "\n")
    path.write_text("".join(parts), encoding="utf-8")


def _alt_base(ref_b: str, rng: random.Random, *, prefer_transition: bool = False) -> str:
    transitions = {"A": "G", "G": "A", "C": "T", "T": "C"}
    transversions = {
        "A": ("C", "T"),
        "G": ("C", "T"),
        "C": ("A", "G"),
        "T": ("A", "G"),
    }
    if prefer_transition:
        return transitions[ref_b]
    if rng.random() < 0.67:
        return transitions[ref_b]
    return rng.choice(transversions[ref_b])


def _generate_giab_cmrg_like_vcf(
    rng: random.Random,
    chroms: dict[str, str],
    n_records: int,
) -> tuple[str, list[tuple[str, int, int]]]:
    """Generate GIAB-CMRG-shaped multi-sample phased VCF anchored to scale_ref.fa.

    Returns (vcf_text, boundary_deletion_spans) so BED generation can place
    target exons that specifically intersect multi-bp deletion REF spans!
    """
    header = [
        "##fileformat=VCFv4.2",
        "##source=MoonwaterDeterministicScaleCorpus/v0.5.0",
        "##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Approximate read depth\">",
        "##INFO=<ID=CMRG_GENE,Number=1,Type=String,Description=\"Synthetic CMRG-like gene label\">",
        "##INFO=<ID=SVTYPE,Number=1,Type=String,Description=\"Type of structural variant\">",
        "##INFO=<ID=END,Number=1,Type=Integer,Description=\"End position of symbolic variant\">",
        "##FILTER=<ID=LowQual,Description=\"Low variant quality\">",
        "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">",
        "##FORMAT=<ID=DP,Number=1,Type=Integer,Description=\"Sample depth\">",
        "##FORMAT=<ID=GQ,Number=1,Type=Integer,Description=\"Genotype quality\">",
    ]
    for chrom, seq in chroms.items():
        header.append(f"##contig=<ID={chrom},length={len(seq)}>")
    header.append("#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tHG002_SYN\tHG003_SYN\tHG004_SYN")

    chrom_names = list(chroms.keys())
    per_chrom = max(10, n_records // len(chrom_names))
    genes = ("SYN_BRCA1", "SYN_PMS2", "SYN_STRC", "SYN_CYP2D6", "SYN_SMN1", "SYN_NEB", "SYN_GBA1", "SYN_TP53")
    gt_pool = ("0|1", "1|0", "1|1", "0/1", "0|0")

    rows: list[str] = []
    boundary_dels: list[tuple[str, int, int]] = []
    rec_idx = 0

    for c_idx, chrom in enumerate(chrom_names):
        seq = chroms[chrom]
        seq_len = len(seq)
        step = max(20, (seq_len - 200) // (per_chrom + 2))
        for j in range(per_chrom):
            rec_idx += 1
            pos1 = 30 + j * step + rng.randint(0, max(1, step // 3))
            if pos1 + 40 >= seq_len:
                break
            p0 = pos1 - 1
            gene = genes[(c_idx * 2 + (j // 20)) % len(genes)]
            dp = rng.randint(18, 95)
            vid = f"syn_cmrg_{rec_idx:05d}"

            # Deterministic mix of variant classes
            kind = j % 20
            qual_str = f"{rng.uniform(35.0, 250.0):.1f}"
            flt = "PASS" if (j % 9 != 0) else "LowQual"
            info = f"DP={dp};CMRG_GENE={gene}"
            gts = [
                f"{rng.choice(gt_pool)}:{rng.randint(10, 45)}:{rng.randint(25, 99)}"
                for _ in range(3)
            ]

            if j == 1 and c_idx == 0:
                # Exact decimal QUAL boundary (29.9999999999999999 < 30 vs f32 30.0)
                ref = seq[p0]
                alt = _alt_base(ref, rng, prefer_transition=True)
                qual_str = "29.9999999999999999"
                flt = "PASS"
                vid = "syn_qual_boundary_exact"
            elif j == 2 and c_idx == 0:
                # Exact 30.0 boundary & scientific notation 3e1
                ref = seq[p0]
                alt = _alt_base(ref, rng)
                qual_str = "3e1"
                flt = "PASS"
            elif kind in (0, 1, 2, 3, 4, 5, 6, 7, 8, 9):
                # Standard SNP (occasional lowercase allele)
                ref = seq[p0]
                alt = _alt_base(ref, rng)
                if j % 23 == 0:
                    ref = ref.lower()
                    alt = alt.lower()
            elif kind in (10, 11):
                # Right-padded / unnormalized deletion (exercises Tan et al. left-align + trim!)
                del_len = rng.randint(1, 6)
                pad_r = rng.randint(1, 3)
                ref = seq[p0 : p0 + 1 + del_len + pad_r]
                alt = seq[p0] + seq[p0 + 1 + del_len : p0 + 1 + del_len + pad_r]
                if del_len >= 4 and len(boundary_dels) < 24:
                    boundary_dels.append((chrom, p0, p0 + len(ref)))
            elif kind in (12, 13):
                # Right-padded / unnormalized insertion (exercises Tan et al. left-align + trim!)
                ins_len = rng.randint(1, 8)
                pad_r = rng.randint(1, 2)
                ins_seq = seq[p0 + 1 : p0 + 1 + ins_len] if rng.random() < 0.5 else "".join(
                    rng.choice("ACGT") for _ in range(ins_len)
                )
                ref = seq[p0 : p0 + 1 + pad_r]
                alt = seq[p0] + ins_seq + seq[p0 + 1 : p0 + 1 + pad_r]
            elif kind == 14:
                # 2-3 bp MNP (occasionally padded)
                mnp_len = rng.choice((2, 3))
                ref_core = seq[p0 : p0 + mnp_len]
                alt_core = "".join(_alt_base(b, rng) for b in ref_core)
                if j % 2 == 0:
                    # Add 1bp right pad so normalization trims it
                    pad = seq[p0 + mnp_len]
                    ref = ref_core + pad
                    alt = alt_core + pad
                else:
                    ref = ref_core
                    alt = alt_core
            elif kind == 15:
                # Pure multiallelic SNP site (e.g., C -> A,T)
                ref = seq[p0]
                alts = [b for b in "ACGT" if b != ref]
                rng.shuffle(alts)
                alt = f"{alts[0]},{alts[1]}"
                gts = [f"1|2:{rng.randint(12, 40)}:90", f"0|1:{rng.randint(12, 40)}:85", f"0|2:{rng.randint(12, 40)}:80"]
            elif kind == 16:
                # Mixed multiallelic site (SNP + indel) — exercises vcf-filter strict variantType!
                ref = seq[p0]
                snp_alt = _alt_base(ref, rng)
                ins_alt = ref + "".join(rng.choice("ACGT") for _ in range(rng.randint(2, 4)))
                alt = f"{snp_alt},{ins_alt}"
                gts = [f"1|2:{rng.randint(12, 40)}:88", f"0|1:{rng.randint(12, 40)}:80", f"0|0:{rng.randint(12, 40)}:95"]
            elif kind == 17:
                # Multiallelic indel pair (joint parsimony normalization!)
                pad_r = 1
                ref = seq[p0 : p0 + 3 + pad_r]
                a1 = seq[p0] + seq[p0 + 2 : p0 + 3 + pad_r]
                a2 = seq[p0 : p0 + 2] + rng.choice("ACGT") + seq[p0 + 2 : p0 + 3 + pad_r]
                if a1 == ref or a2 == ref or a1 == a2:
                    a1 = seq[p0] + seq[p0 + 3 : p0 + 3 + pad_r]
                    a2 = seq[p0] + "A" + seq[p0 + 1 : p0 + 3 + pad_r]
                alt = f"{a1},{a2}"
                gts = [f"1|2:{rng.randint(12, 40)}:80", f"0|1:{rng.randint(12, 40)}:75", f"0|2:{rng.randint(12, 40)}:75"]
            elif kind == 18:
                # Spanning deletion '*' (or missing QUAL='.')
                ref = seq[p0]
                if j % 36 == 18:
                    alt = "*"
                    qual_str = "."
                else:
                    alt = _alt_base(ref, rng)
                    qual_str = "."
            else:
                # Symbolic <DEL> with multi-bp REF & INFO/END (exercises deliberate vcf-normalize divergence!)
                ref = seq[p0 : p0 + 4]
                alt = "<DEL>"
                end_pos = pos1 + rng.randint(50, 120)
                info = f"DP={dp};CMRG_GENE={gene};SVTYPE=DEL;END={end_pos}"

            rows.append(
                "\t".join(
                    [chrom, str(pos1), vid, ref, alt, qual_str, flt, info, "GT:DP:GQ", *gts]
                )
            )

    return "\n".join(header + rows) + "\n", boundary_dels


def _generate_clinvar_like_vcf(
    rng: random.Random,
    chroms: dict[str, str],
    n_records: int,
) -> str:
    """Generate ClinVar-shaped INFO-rich site-only VCF 4.2."""
    header = [
        "##fileformat=VCFv4.2",
        "##source=MoonwaterClinVarShapedScaleCorpus/v0.5.0",
        "##INFO=<ID=ALLELEID,Number=1,Type=Integer,Description=\"Synthetic ClinVar Allele ID\">",
        "##INFO=<ID=CLNSIG,Number=.,Type=String,Description=\"Clinical significance\">",
        "##INFO=<ID=CLNVC,Number=1,Type=String,Description=\"Variant type\">",
        "##INFO=<ID=GENEINFO,Number=1,Type=String,Description=\"Gene symbol and ID\">",
        "##INFO=<ID=MC,Number=.,Type=String,Description=\"Molecular consequence\">",
        "##INFO=<ID=SVTYPE,Number=1,Type=String,Description=\"Structural variant type\">",
        "##INFO=<ID=END,Number=1,Type=Integer,Description=\"End position\">",
        "##FILTER=<ID=LowQual,Description=\"Low quality\">",
    ]
    for chrom, seq in chroms.items():
        header.append(f"##contig=<ID={chrom},length={len(seq)}>")
    header.append("#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO")

    chrom_names = list(chroms.keys())
    per_chrom = max(10, n_records // len(chrom_names))
    clnsigs = (
        "Pathogenic",
        "Likely_pathogenic",
        "Uncertain_significance",
        "Likely_benign",
        "Benign",
        "Conflicting_classifications_of_pathogenicity",
    )
    genes = ("BRCA1:672", "TP53:7157", "LDLR:3949", "MYBPC3:4607", "SCN5A:6331", "MSH2:4436")
    mcs = (
        "SO:0001583|missense_variant",
        "SO:0001587|nonsense",
        "SO:0001589|frameshift_variant",
        "SO:0001819|synonymous_variant",
        "SO:0001575|splice_donor_variant",
    )

    rows: list[str] = []
    rec_idx = 0
    for c_idx, chrom in enumerate(chrom_names):
        seq = chroms[chrom]
        seq_len = len(seq)
        step = max(15, (seq_len - 200) // (per_chrom + 2))
        for j in range(per_chrom):
            rec_idx += 1
            pos1 = 25 + j * step + rng.randint(0, max(1, step // 3))
            if pos1 + 30 >= seq_len:
                break
            p0 = pos1 - 1
            allele_id = 100000 + rec_idx
            sig = rng.choice(clnsigs)
            gene = genes[(c_idx + j) % len(genes)]
            mc = rng.choice(mcs)
            vid = f"CV_SYN_{allele_id}"
            flt = "PASS" if (j % 11 != 0) else ("LowQual" if j % 22 == 0 else ".")
            qual_str = f"{rng.uniform(25.0, 120.0):.2f}" if (j % 13 != 0) else "."

            kind = j % 25
            if j == 3 and c_idx == 0:
                ref = seq[p0]
                alt = _alt_base(ref, rng)
                qual_str = "29.9999999999999999"
                flt = "PASS"
                clnvc = "single_nucleotide_variant"
            elif kind < 16:
                ref = seq[p0]
                alt = _alt_base(ref, rng)
                clnvc = "single_nucleotide_variant"
            elif kind < 20:
                # Deletion or insertion
                if kind % 2 == 0:
                    dlen = rng.randint(1, 12)
                    ref = seq[p0 : p0 + 1 + dlen]
                    alt = seq[p0]
                    clnvc = "Deletion"
                else:
                    ilen = rng.randint(1, 15)
                    ref = seq[p0]
                    alt = seq[p0] + "".join(rng.choice("ACGT") for _ in range(ilen))
                    clnvc = "Insertion"
            elif kind == 20:
                ref = seq[p0 : p0 + 2]
                alt = "".join(_alt_base(b, rng) for b in ref)
                clnvc = "Microsatellite"
            elif kind == 21:
                # Pure SNP multiallelic
                ref = seq[p0]
                alts = [b for b in "ACGT" if b != ref]
                rng.shuffle(alts)
                alt = f"{alts[0]},{alts[1]}"
                clnvc = "single_nucleotide_variant"
            elif kind == 22:
                # Mixed SNP + indel multiallelic
                ref = seq[p0]
                alt = f"{_alt_base(ref, rng)},{ref}AT"
                clnvc = "Indel"
            elif kind == 23:
                ref = seq[p0]
                alt = "<DEL>"
                clnvc = "Deletion"
            else:
                ref = seq[p0]
                alt = f"{ref}]chr2:{min(seq_len - 10, pos1 + 500)}]"
                clnvc = "Translocation"

            info = f"ALLELEID={allele_id};CLNSIG={sig};CLNVC={clnvc};GENEINFO={gene};MC={mc}"
            if alt == "<DEL>":
                info += f";SVTYPE=DEL;END={pos1 + 80}"
            rows.append("\t".join([chrom, str(pos1), vid, ref, alt, qual_str, flt, info]))

    return "\n".join(header + rows) + "\n"


def _generate_scale_beds(
    rng: random.Random,
    chroms: dict[str, str],
    n_intervals_a: int,
    n_intervals_b: int,
    boundary_dels: list[tuple[str, int, int]],
) -> tuple[str, str]:
    """Generate unsorted BED6 panel A (with UCSC headers, overlaps, book-ended, d=10/11) and BED3 B."""
    chrom_names = list(chroms.keys())
    rows_a: list[tuple[str, int, int, str, int, str]] = []

    # Plant intervals whose start lands *inside* multi-bp deletion REF spans [del_s, del_e)
    # so del_s < bed_start < del_e (catches bcftools view -T default POS-only trap!).
    for idx, (chrom, del_s, del_e) in enumerate(boundary_dels):
        if del_e - del_s >= 4:
            bed_s = del_s + 2
            bed_e = min(len(chroms[chrom]), bed_s + 180)
            strand = "+" if idx % 2 == 0 else "-"
            rows_a.append((chrom, bed_s, bed_e, f"cmrg_del_span_{idx:03d}", 500, strand))

    # Plant explicit book-ended and distance=10 / distance=11 clusters on chr1
    rows_a.extend(
        [
            ("chr1", 500, 650, "cluster_be_1", 600, "+"),
            ("chr1", 650, 800, "cluster_be_2", 600, "-"),
            ("chr1", 810, 900, "cluster_d10", 600, "+"),
            ("chr1", 911, 1000, "cluster_d11", 600, "-"),
        ]
    )

    # Fill remaining intervals with realistic clusters + overlaps + duplicates
    for i in range(max(0, n_intervals_a - len(rows_a))):
        chrom = chrom_names[i % len(chrom_names)]
        c_len = len(chroms[chrom])
        start = rng.randint(0, c_len - 600)
        width = rng.randint(40, 450)
        end = min(c_len, start + width)
        strand = "+" if rng.random() < 0.5 else "-"
        rows_a.append((chrom, start, end, f"cmrg_hc_{i:05d}", rng.randint(100, 1000), strand))
        if i % 17 == 0 and start + 20 < end:
            # Overlapping alternate capture probe
            ov_s = start + rng.randint(5, max(6, (end - start) // 2))
            ov_e = min(c_len, end + rng.randint(20, 150))
            rows_a.append((chrom, ov_s, ov_e, f"cmrg_hc_{i:05d}_ov", 750, strand))

    rng.shuffle(rows_a)
    lines_a = [
        "browser position chr1:1-50000",
        'track name="moonwater_scale_cmrg_hc" description="Deterministic zero-PHI GIAB-like BED6"',
        "# Synthetic high-confidence panel intervals (unsorted, overlapping, BED6)",
    ]
    for c, s, e, name, score, strand in rows_a:
        lines_a.append(f"{c}\t{s}\t{e}\t{name}\t{score}\t{strand}")

    rows_b: list[tuple[str, int, int]] = []
    for i in range(n_intervals_b):
        chrom = chrom_names[i % len(chrom_names)]
        c_len = len(chroms[chrom])
        start = rng.randint(0, c_len - 800)
        end = min(c_len, start + rng.randint(80, 600))
        rows_b.append((chrom, start, end))
    rng.shuffle(rows_b)
    lines_b = [f"{c}\t{s}\t{e}" for c, s, e in rows_b]

    return "\n".join(lines_a) + "\n", "\n".join(lines_b) + "\n"


def _generate_gencode_like_gff3(
    rng: random.Random,
    chroms: dict[str, str],
    target_features: int,
) -> str:
    """Generate GENCODE-shaped hierarchical GFF3 with %-encoded attributes & ##FASTA."""
    lines = ["##gff-version 3", "#!genome-build GRCh38.synthetic-scale"]
    for chrom, seq in chroms.items():
        lines.append(f"##sequence-region {chrom} 1 {len(seq)}")

    chrom_names = list(chroms.keys())
    # Each gene emits ~1 gene + 2 transcripts + ~8 exons + ~5 CDS + ~2 UTR = ~18 features
    n_genes = max(8, target_features // 18)
    feature_count = 0

    for g_idx in range(n_genes):
        chrom = chrom_names[g_idx % len(chrom_names)]
        c_len = len(chroms[chrom])
        genes_per_chr = max(1, n_genes // len(chrom_names))
        slot = (g_idx // len(chrom_names))
        stride = max(2000, (c_len - 4000) // (genes_per_chr + 1))
        g_start = 100 + slot * stride + rng.randint(0, 300)
        g_end = min(c_len - 50, g_start + rng.randint(1200, min(3500, max(1300, stride - 400))))
        if g_end <= g_start + 300:
            continue
        strand = "+" if g_idx % 2 == 0 else "-"
        gid = f"ENSG_SYN_{g_idx + 1:06d}.1"
        gname = f"SYN_GENE_{g_idx + 1}" + ("%2Falt" if g_idx % 7 == 0 else "")
        lines.append(
            f"{chrom}\tGENCODE_SYN\tgene\t{g_start}\t{g_end}\t.\t{strand}\t.\t"
            f"ID={gid};gene_id={gid};gene_type=protein_coding;gene_name={gname}"
        )
        feature_count += 1

        # Two alternatively spliced transcripts with overlapping & book-ended exons
        for t_idx in (1, 2):
            tid = f"ENST_SYN_{g_idx + 1:06d}_{t_idx}.1"
            t_start = g_start + (0 if t_idx == 1 else rng.randint(0, 80))
            t_end = g_end - (0 if t_idx == 1 else rng.randint(0, 80))
            lines.append(
                f"{chrom}\tGENCODE_SYN\ttranscript\t{t_start}\t{t_end}\t.\t{strand}\t.\t"
                f"ID={tid};Parent={gid};transcript_type=protein_coding"
            )
            feature_count += 1

            n_exons = rng.randint(3, 5)
            span = max(200, (t_end - t_start) // n_exons)
            for e_idx in range(n_exons):
                e_s = t_start + e_idx * span + (0 if (e_idx == 0 or t_idx == 1) else rng.randint(0, 30))
                e_e = min(t_end, e_s + rng.randint(90, max(100, span - 25)))
                if e_e <= e_s:
                    continue
                eid = f"exon%3A{tid}%2F{e_idx + 1}"
                score = "." if e_idx % 3 != 0 else str(rng.randint(50, 900))
                lines.append(
                    f"{chrom}\tGENCODE_SYN\texon\t{e_s}\t{e_e}\t{score}\t{strand}\t.\t"
                    f"ID={eid};Parent={tid};exon_number={e_idx + 1}"
                )
                feature_count += 1

                if e_e - e_s >= 45:
                    cds_s = e_s + (15 if e_idx == 0 else 0)
                    cds_e = e_e - (15 if e_idx == n_exons - 1 else 0)
                    if cds_e > cds_s:
                        phase = str((e_idx) % 3)
                        lines.append(
                            f"{chrom}\tGENCODE_SYN\tCDS\t{cds_s}\t{cds_e}\t.\t{strand}\t{phase}\t"
                            f"ID=CDS%3A{tid}%2F{e_idx + 1};Parent={tid}"
                        )
                        feature_count += 1
                    if e_idx == 0 and cds_s > e_s:
                        utr_type = "five_prime_UTR" if strand == "+" else "three_prime_UTR"
                        lines.append(
                            f"{chrom}\tGENCODE_SYN\t{utr_type}\t{e_s}\t{cds_s - 1}\t.\t{strand}\t.\t"
                            f"ID=UTR%3A{tid}%2F{e_idx + 1};Parent={tid}"
                        )
                        feature_count += 1

    # Append a small trailing ##FASTA section (must be ignored by GFF3 parsers!)
    lines.append("##FASTA")
    lines.append(">chr1_tail_anchor")
    lines.append(chroms["chr1"][:120])
    return "\n".join(lines) + "\n"


def _generate_illumina_paired_fastq(
    rng: random.Random,
    n_pairs: int,
    read_len: int = 150,
) -> tuple[str, str]:
    """Generate realistic paired-end Illumina Casava 1.8 FASTQ files."""
    bases = "ACGT"
    high_q = "GHIJIIHGGFEDCBA@?>=<;:987654"  # Q31-Q41 down to Q19-Q30
    mid_q = "56789:;<=>?@ABCDEF"  # Q20-Q37
    low_q = "+,-./0123456789:"  # Q10-Q25 (includes '+'=Q10 and '4'=Q19, '5'=Q20)

    r1_parts: list[str] = []
    r2_parts: list[str] = []

    for i in range(n_pairs):
        tile = 1101 + (i // 500)
        x = 1000 + (i * 37) % 25000
        y = 1000 + (i * 53) % 25000
        base_id = f"SYNINST:1:FC001:1:{tile}:{x}:{y}"

        for mate, out in ((1, r1_parts), (2, r2_parts)):
            # Vary occasional read length slightly (120..150 bp) for seq-filter testing
            rlen = read_len if (i % 15 != 0) else rng.randint(95, 135)
            seq_chars = [rng.choice(bases) for _ in range(rlen)]
            if i % 29 == 0:
                # Sprinkle a few N bases
                for _ in range(rng.randint(1, 4)):
                    seq_chars[rng.randrange(rlen)] = "N"
            seq = "".join(seq_chars)

            # Build quality profile with realistic 3' decay + deliberate '@'/'+' leading bytes
            q_chars: list[str] = []
            for pos in range(rlen):
                if pos == 0 and i % 10 == 0:
                    q_chars.append("@")  # Q31 '@' leading quality
                elif pos == 0 and i % 10 == 5:
                    q_chars.append("+")  # Q10 '+' leading quality
                elif pos < int(rlen * 0.65):
                    q_chars.append(rng.choice(high_q))
                elif pos < int(rlen * 0.85):
                    q_chars.append(rng.choice(mid_q))
                else:
                    q_chars.append(rng.choice(low_q))
            qual = "".join(q_chars)

            out.append(f"@{base_id} {mate}:N:0:ATCACG\n{seq}\n+\n{qual}\n")

    return "".join(r1_parts), "".join(r2_parts)


def _generate_ont_long_fastq(
    rng: random.Random,
    n_reads: int,
    min_len: int = 1000,
    max_len: int = 15000,
) -> str:
    """Generate ONT-shaped variable-length (1-15 kbp) long-read FASTQ."""
    bases = "ACGT"
    ont_q = "()*+,-./0123456789:;<=>?@ABC"  # Q7-Q34 centered around Q15-Q22
    # Prebuild 64-bp tiles to keep generation fast and deterministic
    seq_tiles = ["".join(rng.choice(bases) for _ in range(64)) for _ in range(256)]
    qual_tiles = ["".join(rng.choice(ont_q) for _ in range(64)) for _ in range(256)]

    parts: list[str] = []
    span = max(1, max_len - min_len)
    mid_lo = min_len + int(span * 0.20)
    mid_hi = min_len + int(span * 0.55)
    for i in range(n_reads):
        # Mix short, medium, and long reads across [min_len, max_len]
        if i % 5 == 0:
            rlen = rng.randint(mid_hi, max_len)
        elif i % 2 == 0:
            rlen = rng.randint(mid_lo, mid_hi)
        else:
            rlen = rng.randint(min_len, mid_lo)

        n_tiles = (rlen // 64) + 1
        seq = "".join(rng.choice(seq_tiles) for _ in range(n_tiles))[:rlen]
        qual = "".join(rng.choice(qual_tiles) for _ in range(n_tiles))[:rlen]
        if i % 4 == 0:
            qual = "@" + qual[1:]
        elif i % 4 == 2:
            qual = "+" + qual[1:]

        uuid_hex = f"{i:08x}-550e-4000-a000-{rng.getrandbits(48):012x}"
        ch = 1 + (i % 512)
        parts.append(
            f"@{uuid_hex} runid=syn_ont_20261210 read={i + 1} ch={ch} start_time=2026-12-10T00:00:00Z\n"
            f"{seq}\n+\n{qual}\n"
        )
    return "".join(parts)


def generate_scale_corpus(
    out_dir: Path,
    *,
    seed: int = DEFAULT_SEED,
    scale_divisor: int = 1,
) -> dict[str, Any]:
    """Deterministically generate a real-world-scale offline stress corpus."""
    if scale_divisor < 1:
        raise ValueError("scale_divisor must be >= 1")
    rng = random.Random(seed)
    out_dir.mkdir(parents=True, exist_ok=True)

    chrom_len = max(12000, 120000 // scale_divisor)
    n_giab_vcf = max(120, 2000 // scale_divisor)
    n_clinvar_vcf = max(150, 2500 // scale_divisor)
    n_bed_a = max(100, 1200 // scale_divisor)
    n_bed_b = max(80, 800 // scale_divisor)
    n_gff_features = max(200, 3000 // scale_divisor)
    n_illumina_pairs = max(100, 5000 // scale_divisor)
    n_ont_reads = max(20, 250 // scale_divisor)
    ont_max_len = 15000 if scale_divisor == 1 else max(2500, 15000 // min(scale_divisor, 5))

    chroms = _build_scale_reference(rng, chrom_len)

    ref_fa_path = out_dir / "scale_ref.fa"
    _write_wrapped_fasta(ref_fa_path, chroms)

    chrom_sizes_path = out_dir / "scale_genome.chrom.sizes"
    chrom_sizes_path.write_text(
        "".join(f"{c}\t{len(s)}\n" for c, s in chroms.items()),
        encoding="utf-8",
    )

    giab_vcf_text, boundary_dels = _generate_giab_cmrg_like_vcf(rng, chroms, n_giab_vcf)
    (out_dir / "giab_cmrg_like.vcf").write_text(giab_vcf_text, encoding="utf-8")

    clinvar_vcf_text = _generate_clinvar_like_vcf(rng, chroms, n_clinvar_vcf)
    (out_dir / "clinvar_like.vcf").write_text(clinvar_vcf_text, encoding="utf-8")

    bed_a_text, bed_b_text = _generate_scale_beds(
        rng, chroms, n_bed_a, n_bed_b, boundary_dels
    )
    (out_dir / "giab_cmrg_like.bed").write_text(bed_a_text, encoding="utf-8")
    (out_dir / "giab_cmrg_like_b.bed").write_text(bed_b_text, encoding="utf-8")

    gff3_text = _generate_gencode_like_gff3(rng, chroms, n_gff_features)
    (out_dir / "gencode_like.gff3").write_text(gff3_text, encoding="utf-8")

    r1_text, r2_text = _generate_illumina_paired_fastq(rng, n_illumina_pairs)
    (out_dir / "illumina_r1.fq").write_text(r1_text, encoding="utf-8")
    (out_dir / "illumina_r2.fq").write_text(r2_text, encoding="utf-8")

    ont_text = _generate_ont_long_fastq(rng, n_ont_reads, min_len=1000, max_len=ont_max_len)
    (out_dir / "ont_long.fq").write_text(ont_text, encoding="utf-8")

    generated_files = [
        "scale_ref.fa",
        "scale_genome.chrom.sizes",
        "giab_cmrg_like.vcf",
        "clinvar_like.vcf",
        "giab_cmrg_like.bed",
        "giab_cmrg_like_b.bed",
        "gencode_like.gff3",
        "illumina_r1.fq",
        "illumina_r2.fq",
        "ont_long.fq",
    ]
    sha_entries = write_manifest_sha256(out_dir, generated_files)
    meta = {
        "schemaVersion": "moonwater.differential-corpus-instance/v1",
        "corpusMode": "deterministic-scale-synthetic",
        "tier": "tier-2-component-differential-characterization",
        "scientificValidation": "not-provided",
        "phiStatus": "zero-phi-deterministic-synthetic",
        "seed": seed,
        "scaleDivisor": scale_divisor,
        "files": sha_entries,
        "totalBytes": sum(v["bytes"] for v in sha_entries.values()),
    }
    (out_dir / "CORPUS_METADATA.json").write_text(
        json.dumps(meta, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    return meta


# ---------------------------------------------------------------------------
# Verification (--verify)
# ---------------------------------------------------------------------------


def _check_format_header(path: Path) -> tuple[bool, str]:
    """Validate basic structural header/first-record sanity for each supported format."""
    name = path.name.lower()
    with path.open("rb") as fh:
        sample = fh.read(65536)
    if not sample:
        return False, "empty file (0 bytes)"
    lines = sample.decode("utf-8", errors="replace").splitlines()
    if not lines:
        return False, "no lines found"

    if name.endswith(".vcf"):
        if not lines[0].startswith("##fileformat=VCF"):
            return False, f"VCF missing ##fileformat=VCF header (saw {lines[0][:40]!r})"
        if not any(ln.startswith("#CHROM\tPOS\tID\tREF\tALT") for ln in lines):
            return False, "VCF missing #CHROM header line within first 64 KiB"
        return True, "VCFv4 header verified"

    if name.endswith(".gff3") or name.endswith(".gff"):
        if not any(ln.startswith("##gff-version 3") for ln in lines[:5]):
            return False, f"GFF3 missing ##gff-version 3 pragma (saw {lines[0][:40]!r})"
        return True, "GFF3 header verified"

    if name.endswith(".bed"):
        for ln in lines:
            s = ln.strip()
            if not s or s.startswith(("#", "browser ", "browser\t", "track ", "track\t")):
                continue
            cols = s.split("\t")
            if len(cols) < 3:
                return False, f"BED record has < 3 tab columns: {s[:60]!r}"
            try:
                start, end = int(cols[1]), int(cols[2])
            except ValueError:
                return False, f"BED coordinates are not integers: {s[:60]!r}"
            if start < 0 or end <= start:
                return False, f"BED invalid coordinates [start={start}, end={end})"
            return True, f"BED ({len(cols)} cols) verified"
        return False, "BED contains no data records in first 64 KiB"

    if name.endswith((".fq", ".fastq")):
        if len(lines) < 4:
            return False, "FASTQ has fewer than 4 lines"
        if not lines[0].startswith("@"):
            return False, f"FASTQ record 1 missing '@' header (saw {lines[0][:40]!r})"
        if not lines[2].startswith("+"):
            return False, f"FASTQ record 1 missing '+' separator (saw {lines[2][:40]!r})"
        if len(lines[1]) != len(lines[3]):
            return False, f"FASTQ record 1 seq/qual length mismatch ({len(lines[1])} vs {len(lines[3])})"
        return True, "FASTQ header & record 1 verified"

    if name.endswith((".fa", ".fasta")):
        if not lines[0].startswith(">"):
            return False, f"FASTA missing '>' header (saw {lines[0][:40]!r})"
        if len(lines) < 2 or not lines[1].strip():
            return False, "FASTA missing sequence line"
        return True, "FASTA header verified"

    if name.endswith(".chrom.sizes"):
        cols = lines[0].split("\t")
        if len(cols) != 2 or not cols[1].isdigit() or int(cols[1]) <= 0:
            return False, f"Invalid .chrom.sizes row: {lines[0][:60]!r}"
        return True, ".chrom.sizes header verified"

    if name.endswith(".chain"):
        for ln in lines:
            s = ln.strip()
            if not s or s.startswith("#"):
                continue
            if not s.startswith("chain "):
                return False, f"CHAIN first data line missing 'chain ' prefix (saw {s[:40]!r})"
            cols = s.split()
            if len(cols) < 12:
                return False, f"CHAIN header has fewer than 12 tokens ({len(cols)}): {s[:60]!r}"
            try:
                _score = int(cols[1])
                t_size = int(cols[3])
                t_start = int(cols[5])
                t_end = int(cols[6])
            except ValueError:
                return False, f"CHAIN header has non-integer coordinates: {s[:60]!r}"
            if not (0 <= t_start < t_end <= t_size):
                return False, (
                    f"CHAIN invalid target coordinates "
                    f"(tStart={t_start}, tEnd={t_end}, tSize={t_size})"
                )
            return True, "UCSC chain header verified"
        return False, "CHAIN contains no data records in first 64 KiB"

    if name.endswith(".bcf"):
        if sample.startswith(b"\x1f\x8b"):
            try:
                decomp = zlib.decompressobj(16 + zlib.MAX_WBITS)
                plain = decomp.decompress(sample)
            except zlib.error as exc:
                return False, f"BCF gzip/BGZF decompression failed: {exc}"
        else:
            plain = sample
        if not plain.startswith(b"BCF\x02\x02"):
            return False, f"BCF missing BCF\\x02\\x02 magic (saw {plain[:8]!r})"
        return True, "BCFv2.2 header verified"

    if name.endswith(".bam"):
        if sample[:4] != b"\x1f\x8b\x08\x04":
            return False, f"BAM missing BGZF magic \\x1f\\x8b\\x08\\x04 (saw {sample[:4]!r})"
        try:
            decomp = zlib.decompressobj(16 + zlib.MAX_WBITS)
            plain = decomp.decompress(sample)
        except zlib.error as exc:
            return False, f"BAM BGZF decompression failed: {exc}"
        if not plain.startswith(b"BAM\x01"):
            return False, f"BAM missing BAM\\x01 magic (saw {plain[:8]!r})"
        return True, "BAM/BGZF header verified"

    return True, "generic file present"


def verify_corpus_dir(corpus_dir: Path) -> dict[str, Any]:
    manifest_path = corpus_dir / "MANIFEST.sha256"
    if not manifest_path.is_file():
        return {
            "ok": False,
            "corpusDir": str(corpus_dir),
            "error": f"Missing MANIFEST.sha256 in {corpus_dir}",
            "files": [],
        }

    try:
        entries = parse_manifest_sha256(manifest_path)
    except ValueError as exc:
        return {
            "ok": False,
            "corpusDir": str(corpus_dir),
            "error": str(exc),
            "files": [],
        }

    file_checks: list[dict[str, Any]] = []
    all_ok = len(entries) > 0
    for expected_sha, rel in entries:
        fpath = corpus_dir / rel
        if not fpath.is_file():
            all_ok = False
            file_checks.append(
                {
                    "file": rel,
                    "ok": False,
                    "error": "missing file",
                    "expectedSha256": expected_sha,
                    "actualSha256": None,
                }
            )
            continue

        actual_sha = sha256_file(fpath)
        hash_ok = actual_sha == expected_sha
        fmt_ok, fmt_msg = _check_format_header(fpath)
        ok = hash_ok and fmt_ok
        if not ok:
            all_ok = False
        file_checks.append(
            {
                "file": rel,
                "ok": ok,
                "bytes": fpath.stat().st_size,
                "expectedSha256": expected_sha,
                "actualSha256": actual_sha,
                "hashMatch": hash_ok,
                "formatCheck": fmt_msg,
                "formatOk": fmt_ok,
            }
        )

    return {
        "ok": all_ok,
        "corpusDir": str(corpus_dir),
        "verifiedFiles": sum(1 for f in file_checks if f["ok"]),
        "totalFiles": len(file_checks),
        "files": file_checks,
    }


# ---------------------------------------------------------------------------
# CLI Entrypoint
# ---------------------------------------------------------------------------


def print_dataset_list(manifest: dict[str, Any]) -> None:
    print(f"Moonwater Public Differential Corpus Manifest ({manifest['schemaVersion']})")
    print(f"Notice: {manifest['clinicalValidationNotice']}\n")
    for idx, ds in enumerate(manifest["datasets"], start=1):
        print(f"{idx}. {ds['id']} — {ds['name']}")
        print(f"   Domain / Format : {ds['domain']} / {ds['format']} (compressed={ds.get('compressed', False)})")
        print(f"   Source / License: {ds['sourceOrganization']} | {ds['license']}")
        print(f"   PHI Status      : {ds['phiStatus']}")
        print(f"   URL             : {ds['url']}")
        if ds.get("secondaryUrl"):
            print(f"   Secondary URL   : {ds['secondaryUrl']}")
        print(f"   Slice Region    : {ds['recommendedSliceRegion']}")
        print(f"   Moonwater Tools : {', '.join(ds['coveredTools'])}")
        print(f"   Reference Tools : {', '.join(ds['referenceTools'])}")
        print(f"   Fetch Command   : python3 validation/differential/fetch_public_corpus.py --download --dataset {ds['id']} --out-dir /tmp/mw-public-corpus")
        print()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Opt-in public genomics corpus fetcher, SHA-256 verifier, and offline "
            "deterministic scale stress corpus generator for Project Moonwater."
        )
    )
    parser.add_argument(
        "--manifest",
        type=Path,
        default=DEFAULT_MANIFEST,
        help=f"Path to public_corpus.json manifest (default: {DEFAULT_MANIFEST})",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        help="Destination directory for --download (or optional alias for --generate-scale-corpus)",
    )
    parser.add_argument(
        "--dataset",
        action="append",
        help="Dataset ID to download (repeatable; omit to download all datasets in manifest)",
    )
    mode_group = parser.add_mutually_exclusive_group(required=True)
    mode_group.add_argument(
        "--list",
        action="store_true",
        help="List pinned public datasets, licenses, covered tools, and opt-in fetch commands",
    )
    mode_group.add_argument(
        "--download",
        action="store_true",
        help="Explicitly opt in to fetching selected public datasets into --out-dir",
    )
    mode_group.add_argument(
        "--verify",
        type=Path,
        metavar="DIR",
        help="Verify local files in DIR against MANIFEST.sha256 and check format headers",
    )
    mode_group.add_argument(
        "--generate-scale-corpus",
        type=Path,
        nargs="?",
        const=Path(""),
        metavar="DIR",
        help="Deterministically generate an offline zero-PHI real-world-scale stress corpus in DIR (or --out-dir)",
    )
    parser.add_argument(
        "--seed",
        type=int,
        default=DEFAULT_SEED,
        help=f"Deterministic PRNG seed for --generate-scale-corpus (default: {DEFAULT_SEED})",
    )
    parser.add_argument(
        "--scale-divisor",
        type=int,
        default=1,
        help="Divide default scale corpus record counts by N >= 1 (default: 1 = full scale)",
    )
    parser.add_argument(
        "--max-download-mb",
        type=float,
        default=25.0,
        help="Per-file compressed download cap in MiB for --download (default: 25.0)",
    )
    parser.add_argument(
        "--max-records",
        type=int,
        default=None,
        help="Optional per-dataset record limit override for --download",
    )
    parser.add_argument(
        "--region",
        type=str,
        default=None,
        help="Optional genomic region filter for --download (e.g., chr1:1-5000000)",
    )
    parser.add_argument(
        "--timeout",
        type=int,
        default=30,
        help="HTTP read timeout in seconds for --download (default: 30)",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        help="Optional path to write machine-readable JSON result summary",
    )
    args = parser.parse_args(argv)

    def _maybe_write_json(obj: dict[str, Any]) -> None:
        if args.json_out:
            args.json_out.parent.mkdir(parents=True, exist_ok=True)
            args.json_out.write_text(
                json.dumps(obj, indent=2, sort_keys=True) + "\n", encoding="utf-8"
            )

    if args.list:
        manifest = load_manifest(args.manifest)
        print_dataset_list(manifest)
        _maybe_write_json(manifest)
        return 0

    if args.download:
        if not args.out_dir:
            print("ERROR: --download requires --out-dir <DIR>.", file=sys.stderr)
            return 2
        manifest = load_manifest(args.manifest)
        try:
            meta = cmd_download(
                manifest,
                args.out_dir,
                args.dataset,
                max_download_mb=args.max_download_mb,
                max_records_override=args.max_records,
                region=args.region,
                timeout_seconds=args.timeout,
            )
        except (ValueError, RuntimeError) as exc:
            print(f"ERROR: {exc}", file=sys.stderr)
            return 1
        _maybe_write_json(meta)
        print(f"Downloaded {len(meta['datasets'])} dataset(s) into {args.out_dir}")
        for ds in meta["datasets"]:
            print(f"  - {ds['id']}: records={ds['records']}, files={', '.join(ds['files'])}")
        print(f"Wrote {args.out_dir / 'MANIFEST.sha256'} and {args.out_dir / 'CORPUS_METADATA.json'}")
        return 0

    if args.verify is not None:
        result = verify_corpus_dir(args.verify)
        _maybe_write_json(result)
        if result["ok"]:
            print(
                f"VERIFIED: {result['verifiedFiles']}/{result['totalFiles']} files match "
                f"MANIFEST.sha256 and passed format header checks in {args.verify}"
            )
            return 0
        print(f"VERIFICATION FAILED for {args.verify}", file=sys.stderr)
        if "error" in result:
            print(f"  {result['error']}", file=sys.stderr)
        for f in result.get("files", []):
            if not f["ok"]:
                print(
                    f"  FAIL {f['file']}: hashMatch={f.get('hashMatch')}, "
                    f"formatOk={f.get('formatOk')} ({f.get('formatCheck') or f.get('error')})",
                    file=sys.stderr,
                )
        return 1

    if args.generate_scale_corpus is not None:
        target_dir = (
            args.generate_scale_corpus
            if str(args.generate_scale_corpus) not in ("", ".")
            else args.out_dir
        )
        if not target_dir:
            print(
                "ERROR: --generate-scale-corpus requires a target directory (positional or --out-dir).",
                file=sys.stderr,
            )
            return 2
        meta = generate_scale_corpus(
            target_dir, seed=args.seed, scale_divisor=args.scale_divisor
        )
        _maybe_write_json(meta)
        print(
            f"Generated deterministic zero-PHI scale corpus (seed={args.seed}, "
            f"divisor={args.scale_divisor}) in {target_dir} ({meta['totalBytes']:,} bytes)"
        )
        for fname, info in sorted(meta["files"].items()):
            print(f"  - {fname:28s} {info['bytes']:10,d} bytes  sha256={info['sha256'][:16]}...")
        return 0

    return 2


if __name__ == "__main__":
    sys.exit(main())
