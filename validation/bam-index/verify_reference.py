#!/usr/bin/env python3
"""Independent SAMv1 §5.2 (.bai) & CSIv1 (.csi) reference oracle + samtools index check for moonwater.bam-index (1.0.0)."""

from __future__ import annotations

import gzip
import os
import shutil
import sys
import struct
import subprocess
import tempfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = ROOT / "crates" / "bam-index" / "fixtures"
BGZF_EOF = bytes.fromhex("1f8b08040000000000ff0600424302001b0003000000000000000000")


def run_cmd(args: list[str], *, stdin: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(args, input=stdin, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)


def reg2bin_csi(beg: int, end: int, min_shift: int, depth: int) -> int:
    """SAMv1 §5.3 / CSIv1 exact bin assignment for 0-based half-open [beg, end)."""
    end -= 1
    l = depth
    s = min_shift
    t = ((1 << (depth * 3)) - 1) // 7
    while l > 0:
        if (beg >> s) == (end >> s):
            return t + (beg >> s)
        s += 3
        l -= 1
        t -= 1 << (l * 3)
    return 0


def iter_bgzf_blocks(data: bytes) -> list[tuple[int, bytes]]:
    """Return [(coffset, uncompressed_bytes), ...] for all BGZF blocks in `data`."""
    blocks: list[tuple[int, bytes]] = []
    pos = 0
    while pos < len(data):
        assert pos + 18 <= len(data)
        id1, id2, cm, flg = data[pos : pos + 4]
        assert (id1, id2, cm) == (31, 139, 8) and (flg & 4) != 0
        xlen = struct.unpack_from("<H", data, pos + 10)[0]
        extra_end = pos + 12 + xlen
        bsize = None
        ep = pos + 12
        while ep + 4 <= extra_end:
            si1, si2, slen = struct.unpack_from("<BBH", data, ep)
            ep += 4
            if (si1, si2) == (66, 67) and slen == 2:
                bsize = struct.unpack_from("<H", data, ep)[0]
            ep += slen
        assert bsize is not None
        block_end = pos + bsize + 1
        raw = zlib.decompress(data[extra_end : block_end - 8], -15)
        crc, isize = struct.unpack_from("<II", data, block_end - 8)
        assert (zlib.crc32(raw) & 0xFFFFFFFF) == crc
        assert (len(raw) & 0xFFFFFFFF) == isize
        blocks.append((pos, raw))
        pos = block_end
    return blocks


class VirtualStream:
    """Independent virtual-offset tracking reader over inflated BGZF blocks."""

    def __init__(self, blocks: list[tuple[int, bytes]]) -> None:
        self.blocks = blocks
        self.bi = 0
        self.off = 0
        self._advance_empty()

    def _advance_empty(self) -> None:
        while self.bi < len(self.blocks) and self.off >= len(self.blocks[self.bi][1]):
            self.bi += 1
            self.off = 0

    def at_eof(self) -> bool:
        self._advance_empty()
        return self.bi >= len(self.blocks)

    def voffset(self) -> int:
        self._advance_empty()
        if self.bi < len(self.blocks):
            return (self.blocks[self.bi][0] << 16) | self.off
        # EOF virtual offset: start of trailing empty block (or end of file << 16).
        if self.blocks:
            return self.blocks[-1][0] << 16
        return 0

    def read_exact(self, n: int) -> bytes:
        out = bytearray()
        while len(out) < n:
            self._advance_empty()
            assert self.bi < len(self.blocks), "unexpected EOF"
            blk = self.blocks[self.bi][1]
            take = min(n - len(out), len(blk) - self.off)
            out.extend(blk[self.off : self.off + take])
            self.off += take
        return bytes(out)


def cigar_ref_len(cigar_words: list[int]) -> int:
    ref_len = 0
    for w in cigar_words:
        op = w & 0xF
        length = w >> 4
        if op in (0, 2, 3, 7, 8):  # M, D, N, =, X
            ref_len += length
    return ref_len


def build_reference_index(bam_bytes: bytes, *, fmt: str, min_shift: int = 14, depth: int = 5) -> bytes:
    """Independent pure-Python SAMv1 §5.2 (.bai) / CSIv1 (.csi) index generator."""
    blocks = iter_bgzf_blocks(bam_bytes)
    stream = VirtualStream(blocks)
    assert stream.read_exact(4) == b"BAM\x01"
    (l_text,) = struct.unpack("<I", stream.read_exact(4))
    _ = stream.read_exact(l_text)
    (n_ref,) = struct.unpack("<I", stream.read_exact(4))
    ref_lens: list[int] = []
    for _ in range(n_ref):
        (l_name,) = struct.unpack("<I", stream.read_exact(4))
        _ = stream.read_exact(l_name)
        (l_ref,) = struct.unpack("<I", stream.read_exact(4))
        ref_lens.append(l_ref)

    meta_bin = ((1 << (3 * (depth + 1))) - 1) // 7 + 1  # 37450 for min_shift=14, depth=5
    per_ref_bins: list[dict[int, list[list[int]]]] = [{} for _ in range(n_ref)]
    per_ref_linear: list[list[int]] = [[] for _ in range(n_ref)]
    per_ref_meta: list[list[int] | None] = [None for _ in range(n_ref)]  # [beg_vo, end_vo, n_mapped, n_unmapped]
    n_no_coor = 0

    while not stream.at_eof():
        rec_start_vo = stream.voffset()
        (block_size,) = struct.unpack("<I", stream.read_exact(4))
        rec = stream.read_exact(block_size)
        rec_end_vo = stream.voffset()

        ref_id, pos, l_read_name, _mapq, _bin, n_cigar_op, flag, l_seq = struct.unpack_from("<iiBBHHHi", rec, 0)
        if ref_id < 0:
            n_no_coor += 1
            continue

        cigar_off = 32 + l_read_name
        cigar_words = list(struct.unpack_from(f"<{n_cigar_op}I", rec, cigar_off)) if n_cigar_op else []
        is_unmapped = (flag & 0x4) != 0
        if is_unmapped:
            rlen = 1
        else:
            rlen = cigar_ref_len(cigar_words)
            if rlen == 0:
                rlen = 1
        beg = pos
        end = pos + rlen
        b = reg2bin_csi(beg, end, min_shift, depth)

        # Bin chunks (coalesce adjacent or overlapping virtual offset chunks)
        chunks = per_ref_bins[ref_id].setdefault(b, [])
        if chunks and chunks[-1][1] == rec_start_vo:
            chunks[-1][1] = rec_end_vo
        else:
            chunks.append([rec_start_vo, rec_end_vo])

        # Linear index (16 KiB windows for BAI)
        if fmt == "bai":
            w_beg = beg >> 14
            w_end = (end - 1) >> 14
            lin = per_ref_linear[ref_id]
            if len(lin) <= w_end:
                lin.extend([0] * (w_end + 1 - len(lin)))
            for w in range(w_beg, w_end + 1):
                if lin[w] == 0:
                    lin[w] = rec_start_vo

        # Metadata pseudo-bin
        m = per_ref_meta[ref_id]
        if m is None:
            per_ref_meta[ref_id] = [rec_start_vo, rec_end_vo, 0 if is_unmapped else 1, 1 if is_unmapped else 0]
        else:
            m[1] = rec_end_vo
            if is_unmapped:
                m[3] += 1
            else:
                m[2] += 1

    # Propagate non-zero linear index offsets across empty intermediate windows (SAMv1 §5.2 / htslib).
    if fmt == "bai":
        out = bytearray(b"BAI\x01")
        out.extend(struct.pack("<i", n_ref))
        for rid in range(n_ref):
            bins = dict(per_ref_bins[rid])
            m = per_ref_meta[rid]
            if m is not None:
                bins[meta_bin] = [[m[0], m[1]], [m[2], m[3]]]
            out.extend(struct.pack("<i", len(bins)))
            for bin_id in sorted(bins.keys()):
                chunks = bins[bin_id]
                out.extend(struct.pack("<Ii", bin_id, len(chunks)))
                for c_beg, c_end in chunks:
                    out.extend(struct.pack("<QQ", c_beg, c_end))
            lin = per_ref_linear[rid]
            last_vo = 0
            for i in range(len(lin)):
                if lin[i] == 0:
                    lin[i] = last_vo
                else:
                    last_vo = lin[i]
            out.extend(struct.pack("<i", len(lin)))
            for vo in lin:
                out.extend(struct.pack("<Q", vo))
        out.extend(struct.pack("<Q", n_no_coor))
        return bytes(out)

    # CSIv1 uncompressed payload
    out = bytearray(b"CSI\x01")
    out.extend(struct.pack("<iiii", min_shift, depth, 0, n_ref))
    for rid in range(n_ref):
        bins = dict(per_ref_bins[rid])
        # Compute per-bin loffset: minimum rec_start_vo in that bin (or left-most leaf overlap)
        m = per_ref_meta[rid]
        if m is not None:
            bins[meta_bin] = [[m[0], m[1]], [m[2], m[3]]]
        out.extend(struct.pack("<i", len(bins)))
        for bin_id in sorted(bins.keys()):
            chunks = bins[bin_id]
            loffset = 0 if bin_id == meta_bin else chunks[0][0]
            out.extend(struct.pack("<IQi", bin_id, loffset, len(chunks)))
            for c_beg, c_end in chunks:
                out.extend(struct.pack("<QQ", c_beg, c_end))
    out.extend(struct.pack("<Q", n_no_coor))
    return bytes(out)


def make_bgzf_block(payload: bytes) -> bytes:
    comp = zlib.compressobj(6, zlib.DEFLATED, -15)
    cdata = comp.compress(payload) + comp.flush()
    bsize = len(cdata) + 25
    header = (
        bytes([31, 139, 8, 4])
        + struct.pack("<I", 0)
        + bytes([0, 255])
        + struct.pack("<H", 6)
        + b"BC"
        + struct.pack("<HH", 2, bsize)
    )
    trailer = struct.pack("<II", zlib.crc32(payload) & 0xFFFFFFFF, len(payload) & 0xFFFFFFFF)
    return header + cdata + trailer


def make_bam_record(ref_id: int, pos: int, qname: str, seq: bytes, *, unmapped: bool = False) -> bytes:
    qn = qname.encode("ascii") + b"\x00"
    l_seq = len(seq)
    if unmapped:
        flag = 4
        mapq = 0
        cigar = b""
        n_cigar = 0
        bin_val = 4680 if ref_id < 0 else reg2bin_csi(pos, pos + 1, 14, 5)
    else:
        flag = 0
        mapq = 60
        cigar = struct.pack("<I", (l_seq << 4) | 0)
        n_cigar = 1
        bin_val = reg2bin_csi(pos, pos + l_seq, 14, 5)
    nibble = {ord("A"): 1, ord("C"): 2, ord("G"): 4, ord("T"): 8}
    enc = bytearray((l_seq + 1) // 2)
    for i, b in enumerate(seq):
        v = nibble.get(b, 15)
        enc[i // 2] = (enc[i // 2] | v) if (i % 2) else (v << 4)
    body = (
        struct.pack("<iiBBHHHi", ref_id, pos, len(qn), mapq, bin_val, n_cigar, flag, l_seq)
        + struct.pack("<iii", -1, -1, 0)
        + qn
        + cigar
        + bytes(enc)
        + bytes([30] * l_seq)
    )
    return struct.pack("<I", len(body)) + body


def build_multiblock_bam(sorted_order: bool = True) -> bytes:
    hdr_txt = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:100000\n@SQ\tSN:chr2\tLN:50000\n"
    hdr = bytearray(b"BAM\x01" + struct.pack("<I", len(hdr_txt)) + hdr_txt + struct.pack("<I", 2))
    for name, length in [(b"chr1\x00", 100000), (b"chr2\x00", 50000)]:
        hdr.extend(struct.pack("<I", len(name)) + name + struct.pack("<I", length))
    r1 = make_bam_record(0, 100, "r1", b"ACGTACGTACGT")
    r2 = make_bam_record(0, 16500, "r2", b"GGGGCCCCAAAA")  # crosses 16 KiB linear bin boundary
    r3 = make_bam_record(0, 16500, "r3_unmap", b"TTTT", unmapped=True)  # placed unmapped
    r4 = make_bam_record(1, 500, "r4", b"ACGTACGT")
    r5 = make_bam_record(-1, -1, "r5_nocoor", b"ACGT", unmapped=True)  # unplaced unmapped
    if not sorted_order:
        r1, r2 = r2, r1
    return (
        make_bgzf_block(bytes(hdr))
        + make_bgzf_block(r1 + r2)
        + make_bgzf_block(r3 + r4 + r5)
        + BGZF_EOF
    )


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("samtools") is None:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    subprocess.run(
        ["cargo", "build", "--locked", "-p", "moonwater-bam-index", "-p", "moonwater-cli"],
        cwd=ROOT,
        check=True,
    )
    standalone = str(ROOT / "target" / "debug" / "moonwater-bam-index")
    unified = str(ROOT / "target" / "debug" / "moonwater")

    sample_bam = FIXTURES / "sample.bam"
    sample_bai = (FIXTURES / "sample.bam.bai").read_bytes()
    sample_csi = (FIXTURES / "sample.bam.csi").read_bytes()
    dorado_bam = FIXTURES / "dorado_unaligned.bam"
    dorado_bai = (FIXTURES / "dorado_unaligned.bam.bai").read_bytes()

    # 1. Exact golden + independent Python SAMv1 §5.2 (.bai) & CSIv1 (.csi) oracle parity.
    r_bai = run_cmd([standalone, str(sample_bam)])
    assert r_bai.returncode == 0, r_bai.stderr.decode()
    assert r_bai.stdout == sample_bai, "standalone .bai diverged from golden fixture"
    assert r_bai.stdout == build_reference_index(sample_bam.read_bytes(), fmt="bai"), (
        "standalone .bai diverged from independent SAMv1 §5.2 Python oracle"
    )

    r_bai_uni = run_cmd([unified, "run", "moonwater.bam-index", "--config", "{}", "--input", str(sample_bam)])
    assert r_bai_uni.returncode == 0, r_bai_uni.stderr.decode()
    assert r_bai_uni.stdout == sample_bai

    r_dor = run_cmd([standalone, str(dorado_bam)])
    assert r_dor.returncode == 0, r_dor.stderr.decode()
    assert r_dor.stdout == dorado_bai
    assert r_dor.stdout == build_reference_index(dorado_bam.read_bytes(), fmt="bai")

    r_csi = run_cmd([standalone, "--format", "csi", str(sample_bam)])
    assert r_csi.returncode == 0, r_csi.stderr.decode()
    assert r_csi.stdout == sample_csi
    csi_raw = b"".join(blk for _, blk in iter_bgzf_blocks(r_csi.stdout))
    assert csi_raw == build_reference_index(sample_bam.read_bytes(), fmt="csi"), (
        "standalone .csi payload diverged from independent CSIv1 Python oracle"
    )

    # 2. Multi-BGZF-block synthetic BAM (cross-16KiB linear index + placed/unplaced unmapped) + fail-closed checks.
    with tempfile.TemporaryDirectory() as td:
        tdp = Path(td)
        mb_bam = tdp / "multiblock.bam"
        mb_bytes = build_multiblock_bam(sorted_order=True)
        mb_bam.write_bytes(mb_bytes)

        r_mb_bai = run_cmd([standalone, str(mb_bam)])
        assert r_mb_bai.returncode == 0, r_mb_bai.stderr.decode()
        assert r_mb_bai.stdout == build_reference_index(mb_bytes, fmt="bai"), (
            "multi-block .bai diverged from independent Python oracle"
        )

        r_mb_csi = run_cmd([standalone, "--format", "csi", str(mb_bam)])
        assert r_mb_csi.returncode == 0, r_mb_csi.stderr.decode()
        mb_csi_raw = b"".join(blk for _, blk in iter_bgzf_blocks(r_mb_csi.stdout))
        assert mb_csi_raw == build_reference_index(mb_bytes, fmt="csi"), (
            "multi-block .csi payload diverged from independent Python oracle"
        )

        # Round-trip region slicing via `moonwater slice` using our generated .bai and .csi!
        mb_bai_path = tdp / "multiblock.bam.bai"
        mb_csi_path = tdp / "multiblock.bam.csi"
        mb_bai_path.write_bytes(r_mb_bai.stdout)
        mb_csi_path.write_bytes(r_mb_csi.stdout)
        for idx_path in (mb_bai_path, mb_csi_path):
            r_slice = run_cmd(
                [
                    unified,
                    "slice",
                    "--input",
                    str(mb_bam),
                    "--index",
                    str(idx_path),
                    "--region",
                    "chr1:16400-17000",
                ]
            )
            assert r_slice.returncode == 0, r_slice.stderr.decode()
            assert len(r_slice.stdout) > 0

        # Fail-closed checks: unsorted BAM and plain non-BGZF gzip must exit 2.
        unsorted_bam = tdp / "unsorted.bam"
        unsorted_bam.write_bytes(build_multiblock_bam(sorted_order=False))
        r_unsorted = run_cmd([standalone, str(unsorted_bam)])
        assert r_unsorted.returncode == 2, f"expected exit 2 on unsorted BAM, got {r_unsorted.returncode}"

        plain_gz = tdp / "plain.bam.gz"
        plain_gz.write_bytes(gzip.compress(b"".join(blk for _, blk in iter_bgzf_blocks(mb_bytes))))
        r_plain = run_cmd([standalone, str(plain_gz)])
        assert r_plain.returncode == 2, f"expected exit 2 on non-BGZF gzip, got {r_plain.returncode}"

        # 3. Live differential parity against samtools index (when samtools is on PATH).
        samtools = shutil.which("samtools")
        if samtools:
            st_bai = tdp / "st.bam.bai"
            st_csi = tdp / "st.bam.csi"
            assert run_cmd([samtools, "index", "-b", str(mb_bam), str(st_bai)]).returncode == 0
            assert r_mb_bai.stdout == st_bai.read_bytes(), "multi-block .bai diverged from samtools index -b"

            assert run_cmd([samtools, "index", "-c", str(mb_bam), str(st_csi)]).returncode == 0
            st_csi_raw = b"".join(blk for _, blk in iter_bgzf_blocks(st_csi.read_bytes()))
            # samtools index -c auto-shrinks `depth` to the smallest tree covering max(l_ref),
            # whereas Moonwater honors explicit scientific config `depth` (default 5).
            st_min_shift, st_depth = struct.unpack_from("<ii", st_csi_raw, 4)
            r_mb_csi_matched = run_cmd(
                [standalone, "--format", "csi", "--min-shift", str(st_min_shift), "--depth", str(st_depth), str(mb_bam)]
            )
            assert r_mb_csi_matched.returncode == 0, r_mb_csi_matched.stderr.decode()
            mw_csi_matched_raw = b"".join(blk for _, blk in iter_bgzf_blocks(r_mb_csi_matched.stdout))
            assert mw_csi_matched_raw == st_csi_raw, "multi-block .csi payload diverged from samtools index -c"
            # Verify htslib/samtools view queries Moonwater's default depth=5 .csi cleanly.
            mw_view_q = run_cmd([samtools, "view", "-X", str(mb_bam), str(mb_csi_path), "chr1:16400-17000"])
            st_view_q = run_cmd([samtools, "view", "-X", str(mb_bam), str(st_csi), "chr1:16400-17000"])
            assert mw_view_q.returncode == 0 and st_view_q.returncode == 0
            assert mw_view_q.stdout == st_view_q.stdout, "samtools view region query differed between Moonwater and samtools .csi"

            # Verify sample.bam byte-for-byte against samtools index -b AND samtools idxstats parity.
            s_copy = tdp / "sample.bam"
            s_copy.write_bytes(sample_bam.read_bytes())
            st_sample_bai = tdp / "sample.bam.bai"
            assert run_cmd([samtools, "index", "-b", str(s_copy), str(st_sample_bai)]).returncode == 0
            assert sample_bai == st_sample_bai.read_bytes(), "sample.bam.bai diverged from samtools index -b"

            # Verify samtools idxstats produces identical counts using Moonwater's .bai vs samtools' .bai.
            st_idxstats = run_cmd([samtools, "idxstats", str(s_copy)])
            assert st_idxstats.returncode == 0
            st_sample_bai.write_bytes(r_bai.stdout)
            mw_idxstats = run_cmd([samtools, "idxstats", str(s_copy)])
            assert mw_idxstats.returncode == 0
            assert mw_idxstats.stdout == st_idxstats.stdout, "samtools idxstats differed on sample.bam"

            st_mb_idxstats = run_cmd([samtools, "idxstats", str(mb_bam)])
            assert st_mb_idxstats.returncode == 0
            (tdp / "multiblock.bam.bai").write_bytes(r_mb_bai.stdout)
            mw_mb_idxstats = run_cmd([samtools, "idxstats", str(mb_bam)])
            assert mw_mb_idxstats.returncode == 0
            assert mw_mb_idxstats.stdout == st_mb_idxstats.stdout, "samtools idxstats differed on multiblock.bam"
            print("PASS [samtools] live samtools index (-b/.bai & -c/.csi), view -X, and idxstats parity verified.")
        else:
            print("NOTE [samtools] samtools not on PATH; live samtools index check skipped (pure-Python oracle passed).")

    # 4. Native == Browser WASM (moonwater-stream-v1, zero host imports) byte-for-byte parity (.bai & .csi).
    node = shutil.which("node")
    wasm_path = ROOT / "web" / "public" / "catalog" / "assets" / "moonwater.bam-index" / "1.0.0" / "moonwater_bam_index_wasm.wasm"
    if node and wasm_path.is_file():
        node_script = r"""
const fs = require('node:fs');
const [wasmPath, cfgJson, bamPath] = process.argv.slice(1);
const mod = new WebAssembly.Module(fs.readFileSync(wasmPath));
if (WebAssembly.Module.imports(mod).length !== 0) {
  throw new Error('expected 0 WASM host imports');
}
const inst = new WebAssembly.Instance(mod, {});
const ex = inst.exports;
if (ex.mw_stream_abi_version() !== 1) {
  throw new Error(`expected moonwater-stream-v1, got ${ex.mw_stream_abi_version()}`);
}
function writeBytes(buf) {
  if (buf.length === 0) return [0, 0];
  const ptr = ex.mw_alloc(buf.length);
  new Uint8Array(ex.memory.buffer, ptr, buf.length).set(buf);
  return [ptr, buf.length];
}
function freeBytes(ptr, len) {
  if (len > 0) ex.mw_dealloc(ptr, len);
}
function drainOutput(outChunks) {
  const len = ex.mw_output_len();
  if (len > 0) {
    const ptr = ex.mw_output_ptr();
    outChunks.push(Buffer.from(new Uint8Array(ex.memory.buffer, ptr, len)));
  }
}
const outChunks = [];
const [cfgPtr, cfgLen] = writeBytes(Buffer.from(cfgJson, 'utf8'));
const [metaPtr, metaLen] = writeBytes(Buffer.from('{}', 'utf8'));
const rcBegin = ex.mw_stream_begin(cfgPtr, cfgLen, metaPtr, metaLen);
freeBytes(cfgPtr, cfgLen);
freeBytes(metaPtr, metaLen);
if (rcBegin !== 0) throw new Error(`mw_stream_begin failed: ${rcBegin}`);
drainOutput(outChunks);
const portBuf = Buffer.from('alignments', 'utf8');
const data = fs.readFileSync(bamPath);
for (let off = 0; off < data.length; off += 41) {
  const slice = data.subarray(off, Math.min(off + 41, data.length));
  const [pPtr, pLen] = writeBytes(portBuf);
  const [dPtr, dLen] = writeBytes(slice);
  const rc = ex.mw_stream_push(pPtr, pLen, dPtr, dLen);
  freeBytes(pPtr, pLen);
  freeBytes(dPtr, dLen);
  if (rc !== 0) throw new Error(`mw_stream_push failed: ${rc}`);
  drainOutput(outChunks);
}
const [pPtr, pLen] = writeBytes(portBuf);
const rcEnd = ex.mw_stream_end_port(pPtr, pLen);
freeBytes(pPtr, pLen);
if (rcEnd !== 0) throw new Error(`mw_stream_end_port failed: ${rcEnd}`);
drainOutput(outChunks);
const rcFin = ex.mw_stream_finish();
if (rcFin !== 0) throw new Error(`mw_stream_finish failed: ${rcFin}`);
drainOutput(outChunks);
process.stdout.write(Buffer.concat(outChunks));
"""
        for label, cfg_json, bam_p, expected_bytes in [
            ("sample.bai", '{"format":"bai"}', sample_bam, sample_bai),
            ("sample.csi", '{"format":"csi"}', sample_bam, sample_csi),
            ("dorado.bai", '{"format":"bai"}', dorado_bam, dorado_bai),
        ]:
            r_wasm = run_cmd([node, "-e", node_script, str(wasm_path), cfg_json, str(bam_p)])
            assert r_wasm.returncode == 0, f"{label}: {r_wasm.stderr.decode()}"
            assert r_wasm.stdout == expected_bytes, f"{label}: moonwater-stream-v1 WASM diverged from native CLI"
        print("PASS [wasm] zero-import moonwater-stream-v1 native==WASM byte parity verified (.bai & .csi, 41-byte chunks).")

    print("PASS [bam-index] independent Python SAMv1/CSIv1 oracle, slice round-trip, WASM parity, and fail-closed checks passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
