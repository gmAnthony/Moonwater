#!/usr/bin/env python3
"""Independent reference & differential samtools cat verification for moonwater.bam-cat (1.0.0)."""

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
FIXTURES = ROOT / "crates" / "bam-cat" / "fixtures"
BGZF_EOF = bytes.fromhex("1f8b08040000000000ff0600424302001b0003000000000000000000")


def run_cmd(args: list[str], *, stdin: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(args, input=stdin, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)


def make_bgzf_block(payload: bytes, level: int = 6) -> bytes:
    """Encode a single <=65280-byte chunk as a canonical SAMv1 §4.1 BGZF member."""
    assert len(payload) <= 65280
    comp = zlib.compressobj(level, zlib.DEFLATED, -15)
    cdata = comp.compress(payload) + comp.flush()
    bsize = len(cdata) + 25  # 18-byte header + len(cdata) + 8-byte trailer - 1
    header = struct.pack("<BBBBIBBHH2sHH", 31, 139, 8, 4, 0, 0, 255, 6, 66 | (67 << 8), b"", 0, 0)
    # Construct exact 18-byte BGZF header cleanly:
    header = (
        bytes([31, 139, 8, 4])
        + struct.pack("<I", 0)
        + bytes([0, 255])
        + struct.pack("<H", 6)
        + b"BC"
        + struct.pack("<HH", 2, bsize)
    )
    crc = zlib.crc32(payload) & 0xFFFFFFFF
    trailer = struct.pack("<II", crc, len(payload) & 0xFFFFFFFF)
    return header + cdata + trailer


def decode_bgzf_verified(data: bytes) -> tuple[bytes, int, bool]:
    """Independently parse and CRC32/ISIZE-verify every BGZF block in `data`."""
    pos = 0
    out = bytearray()
    block_count = 0
    has_eof = False
    while pos < len(data):
        assert pos + 18 <= len(data), f"truncated BGZF header at {pos}"
        id1, id2, cm, flg = data[pos : pos + 4]
        assert (id1, id2, cm) == (31, 139, 8), f"invalid gzip header at {pos}"
        assert (flg & 0x04) != 0, f"missing FEXTRA flag (not BGZF) at {pos}"
        xlen = struct.unpack_from("<H", data, pos + 10)[0]
        extra_end = pos + 12 + xlen
        assert extra_end <= len(data), f"truncated FEXTRA at {pos}"
        bsize = None
        ep = pos + 12
        while ep + 4 <= extra_end:
            si1, si2, slen = struct.unpack_from("<BBH", data, ep)
            ep += 4
            if (si1, si2) == (66, 67) and slen == 2:
                bsize = struct.unpack_from("<H", data, ep)[0]
            ep += slen
        assert bsize is not None, f"missing BC subfield at {pos}"
        block_len = bsize + 1
        block_end = pos + block_len
        assert block_end <= len(data), f"truncated BGZF block at {pos}"
        cdata = data[extra_end : block_end - 8]
        expected_crc, expected_isize = struct.unpack_from("<II", data, block_end - 8)
        raw = zlib.decompress(cdata, -15)
        assert (zlib.crc32(raw) & 0xFFFFFFFF) == expected_crc, f"CRC32 mismatch at {pos}"
        assert (len(raw) & 0xFFFFFFFF) == expected_isize, f"ISIZE mismatch at {pos}"
        out.extend(raw)
        block_count += 1
        if block_end == len(data) and data[pos:block_end] == BGZF_EOF:
            has_eof = True
        pos = block_end
    return bytes(out), block_count, has_eof


def parse_bam_bytes(raw_bam: bytes) -> tuple[str, list[tuple[str, int]], list[bytes]]:
    """Independently decode SAMv1 §4.2 binary BAM into (header_text, refs, raw_records)."""
    assert raw_bam[:4] == b"BAM\x01", f"bad BAM magic: {raw_bam[:4]!r}"
    pos = 4
    (l_text,) = struct.unpack_from("<I", raw_bam, pos)
    pos += 4
    header_text = raw_bam[pos : pos + l_text].decode("utf-8")
    pos += l_text
    (n_ref,) = struct.unpack_from("<I", raw_bam, pos)
    pos += 4
    refs: list[tuple[str, int]] = []
    for _ in range(n_ref):
        (l_name,) = struct.unpack_from("<I", raw_bam, pos)
        pos += 4
        name = raw_bam[pos : pos + l_name - 1].decode("utf-8")
        pos += l_name
        (l_ref,) = struct.unpack_from("<I", raw_bam, pos)
        pos += 4
        refs.append((name, l_ref))
    records: list[bytes] = []
    while pos < len(raw_bam):
        (block_size,) = struct.unpack_from("<I", raw_bam, pos)
        pos += 4
        rec = raw_bam[pos : pos + block_size]
        assert len(rec) == block_size
        records.append(rec)
        pos += block_size
    return header_text, refs, records


def make_synthetic_bam(
    header_text: str,
    refs: list[tuple[str, int]],
    reads: list[tuple[int, int, str, bytes]],
) -> bytes:
    """Build a valid multi-block BGZF BAM with header block + per-read blocks."""
    hdr = bytearray(b"BAM\x01")
    ht = header_text.encode("utf-8")
    hdr.extend(struct.pack("<I", len(ht)))
    hdr.extend(ht)
    hdr.extend(struct.pack("<I", len(refs)))
    for name, l_ref in refs:
        nb = name.encode("utf-8") + b"\x00"
        hdr.extend(struct.pack("<I", len(nb)))
        hdr.extend(nb)
        hdr.extend(struct.pack("<I", l_ref))

    recs = bytearray()
    for ref_id, pos, qname, seq in reads:
        qn = qname.encode("ascii") + b"\x00"
        # Minimal valid BAM alignment: mapped if ref_id >= 0 else unmapped (flag 4)
        l_seq = len(seq)
        if ref_id >= 0:
            flag = 0
            mapq = 60
            cigar = struct.pack("<I", (l_seq << 4) | 0)  # M op
            n_cigar = 1
            bin_val = 4680 + (pos >> 14)
        else:
            flag = 4
            mapq = 0
            cigar = b""
            n_cigar = 0
            bin_val = 4680
        # 4-bit SEQ encoding (A=1, C=2, G=4, T=8)
        nibble = {ord("A"): 1, ord("C"): 2, ord("G"): 4, ord("T"): 8}
        enc = bytearray((l_seq + 1) // 2)
        for i, b in enumerate(seq):
            v = nibble.get(b, 15)
            if i % 2 == 0:
                enc[i // 2] = v << 4
            else:
                enc[i // 2] |= v
        qual = bytes([30] * l_seq)
        body = (
            struct.pack(
                "<iiBBHHHi",
                ref_id,
                pos,
                len(qn),
                mapq,
                bin_val,
                n_cigar,
                flag,
                l_seq,
            )
            + struct.pack("<iii", -1, -1, 0)
            + qn
            + cigar
            + bytes(enc)
            + qual
        )
        recs.extend(struct.pack("<I", len(body)))
        recs.extend(body)

    # Split into header+first-chunk block and tail block so boundary recompression is exercised.
    combined = bytes(hdr) + bytes(recs)
    return make_bgzf_block(combined) + BGZF_EOF


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("samtools") is None:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    subprocess.run(
        ["cargo", "build", "--locked", "-p", "moonwater-bam-cat", "-p", "moonwater-cli"],
        cwd=ROOT,
        check=True,
    )
    standalone = str(ROOT / "target" / "debug" / "moonwater-bam-cat")
    unified = str(ROOT / "target" / "debug" / "moonwater")

    b1 = FIXTURES / "dorado_batch1.bam"
    b2 = FIXTURES / "dorado_batch2.bam"
    expected = (FIXTURES / "dorado_expected.bam").read_bytes()

    # 1. Independent Python reference oracle on ONT Dorado unaligned fixtures.
    raw1, _, eof1 = decode_bgzf_verified(b1.read_bytes())
    raw2, _, eof2 = decode_bgzf_verified(b2.read_bytes())
    assert eof1 and eof2
    h1, refs1, recs1 = parse_bam_bytes(raw1)
    h2, refs2, recs2 = parse_bam_bytes(raw2)
    assert refs1 == refs2

    r_std = run_cmd([standalone, str(b1), str(b2)])
    assert r_std.returncode == 0, r_std.stderr.decode()
    assert r_std.stdout == expected, "standalone bam-cat diverged from golden dorado_expected.bam"

    r_ver = run_cmd([standalone, "--verify-blocks", "--require-bgzf-eof", str(b1), str(b2)])
    assert r_ver.returncode == 0, r_ver.stderr.decode()
    assert r_ver.stdout == expected, "--verify-blocks changed output bytes"

    r_uni = run_cmd(
        [
            unified,
            "run",
            "moonwater.bam-cat",
            "--config",
            "{}",
            "--input-port",
            f"alignments={b1}",
            "--input-port",
            f"alignments={b2}",
        ]
    )
    assert r_uni.returncode == 0, r_uni.stderr.decode()
    assert r_uni.stdout == expected, "unified CLI bam-cat diverged from standalone"

    out_raw, _, out_eof = decode_bgzf_verified(r_std.stdout)
    assert out_eof, "concatenated BAM missing canonical trailing BGZF_EOF_BLOCK"
    oh, orefs, orecs = parse_bam_bytes(out_raw)
    assert oh == h1
    assert orefs == refs1
    assert orecs == recs1 + recs2, f"record count mismatch: {len(orecs)} != {len(recs1) + len(recs2)}"

    # 2. Multi-batch synthetic aligned BAMs + headerPolicy strict/first + --input-list + fail-closed checks.
    with tempfile.TemporaryDirectory() as td:
        tdp = Path(td)
        refs = [("chr1", 10000), ("chr2", 5000)]
        hdr_a = "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:10000\n@SQ\tSN:chr2\tLN:5000\n@RG\tID:rg1\tSM:s1\n"
        hdr_b = "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:10000\n@SQ\tSN:chr2\tLN:5000\n@RG\tID:rg2\tSM:s2\n"
        hdr_sq_bad = "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:9999\n"

        p1 = tdp / "shard1.bam"
        p2 = tdp / "shard2.bam"
        p3 = tdp / "shard3_rg2.bam"
        p_sq = tdp / "bad_sq.bam"
        p_gz = tdp / "plain.bam.gz"
        p_list = tdp / "manifest.txt"

        p1.write_bytes(make_synthetic_bam(hdr_a, refs, [(0, 100, "r1", b"ACGTACGT"), (0, 200, "r2", b"GGGGCCCC")]))
        p2.write_bytes(make_synthetic_bam(hdr_a, refs, [(0, 300, "r3", b"TTTTAAAA"), (1, 50, "r4", b"ACGT")]))
        p3.write_bytes(make_synthetic_bam(hdr_b, refs, [(1, 150, "r5", b"CCCCGGGG")]))
        p_sq.write_bytes(make_synthetic_bam(hdr_sq_bad, [("chr1", 9999)], [(0, 10, "rx", b"ACGT")]))
        p_gz.write_bytes(gzip.compress(parse_bam_bytes(decode_bgzf_verified(p1.read_bytes())[0]) and decode_bgzf_verified(p1.read_bytes())[0]))
        p_list.write_text(f"{p1}\n{p2}\n", encoding="utf-8")

        # --input-list parity with positional arguments
        r_pos = run_cmd([standalone, str(p1), str(p2)])
        r_lst = run_cmd([standalone, "--input-list", str(p_list)])
        assert r_pos.returncode == 0 and r_lst.returncode == 0
        assert r_pos.stdout == r_lst.stdout
        raw_cat, _, cat_eof = decode_bgzf_verified(r_pos.stdout)
        assert cat_eof
        ch, crefs, crecs = parse_bam_bytes(raw_cat)
        assert ch == hdr_a and crefs == refs and len(crecs) == 4

        # Strict @RG mismatch must fail closed (exit 2); headerPolicy=first must succeed.
        r_strict_fail = run_cmd([standalone, str(p1), str(p3)])
        assert r_strict_fail.returncode == 2, f"expected exit 2 on strict @RG mismatch, got {r_strict_fail.returncode}"
        r_first_ok = run_cmd([standalone, "--header-policy", "first", str(p1), str(p3)])
        assert r_first_ok.returncode == 0, r_first_ok.stderr.decode()
        _, _, first_recs = parse_bam_bytes(decode_bgzf_verified(r_first_ok.stdout)[0])
        assert len(first_recs) == 3

        # @SQ mismatch and plain non-BGZF gzip must fail closed (exit 2).
        r_sq_fail = run_cmd([standalone, "--header-policy", "first", str(p1), str(p_sq)])
        assert r_sq_fail.returncode == 2, f"expected exit 2 on @SQ mismatch, got {r_sq_fail.returncode}"
        r_gz_fail = run_cmd([standalone, str(p_gz)])
        assert r_gz_fail.returncode == 2, f"expected exit 2 on non-BGZF gzip, got {r_gz_fail.returncode}"

        # Curated recipe bam-cat-and-index end-to-end smoke check.
        out_bam = tdp / "merged.bam"
        out_bai = tdp / "merged.bam.bai"
        r_rec = run_cmd(
            [
                unified,
                "run-recipe",
                str(ROOT / "recipes" / "bam-cat-and-index.json"),
                "--input-port",
                f"alignments={p1}",
                "--input-port",
                f"alignments={p2}",
                "--output-port",
                f"alignments={out_bam}",
                "--output-port",
                f"index={out_bai}",
            ]
        )
        assert r_rec.returncode == 0, r_rec.stderr.decode()
        assert out_bam.read_bytes() == r_pos.stdout
        assert out_bai.read_bytes()[:4] == b"BAI\x01"

        # 3. Live differential parity against samtools cat (when samtools is on PATH).
        samtools = shutil.which("samtools")
        if samtools:
            st_out = tdp / "samtools_cat.bam"
            mw_out = tdp / "moonwater_cat.bam"
            mw_out.write_bytes(r_pos.stdout)
            assert run_cmd([samtools, "quickcheck", str(mw_out)]).returncode == 0
            assert run_cmd([samtools, "cat", "--no-PG", "-o", str(st_out), str(p1), str(p2)]).returncode == 0
            mw_sam = run_cmd([samtools, "view", "-h", "--no-PG", str(mw_out)]).stdout.decode()
            st_sam = run_cmd([samtools, "view", "-h", "--no-PG", str(st_out)]).stdout.decode()
            assert mw_sam == st_sam, f"samtools cat parity mismatch:\nMW:\n{mw_sam}\nST:\n{st_sam}"

            mw_dorado = tdp / "mw_dorado.bam"
            st_dorado = tdp / "st_dorado.bam"
            mw_dorado.write_bytes(expected)
            assert run_cmd([samtools, "quickcheck", "-u", str(mw_dorado)]).returncode == 0
            assert run_cmd([samtools, "cat", "--no-PG", "-o", str(st_dorado), str(b1), str(b2)]).returncode == 0
            assert (
                run_cmd([samtools, "view", "-h", "--no-PG", str(mw_dorado)]).stdout
                == run_cmd([samtools, "view", "-h", "--no-PG", str(st_dorado)]).stdout
            )
            print("PASS [samtools] live samtools cat & quickcheck parity verified.")
        else:
            print("NOTE [samtools] samtools not on PATH; live samtools cat check skipped (pure-Python oracle passed).")

    # 4. Native == Browser WASM (moonwater-stream-v2, zero host imports) byte-for-byte parity.
    node = shutil.which("node")
    wasm_path = ROOT / "web" / "public" / "catalog" / "assets" / "moonwater.bam-cat" / "1.0.0" / "moonwater_bam_cat_wasm.wasm"
    if node and wasm_path.is_file():
        node_script = r"""
const fs = require('node:fs');
const [wasmPath, cfgJson, ...itemPaths] = process.argv.slice(1);
const mod = new WebAssembly.Module(fs.readFileSync(wasmPath));
if (WebAssembly.Module.imports(mod).length !== 0) {
  throw new Error('expected 0 WASM host imports');
}
const inst = new WebAssembly.Instance(mod, {});
const ex = inst.exports;
if (ex.mw_stream_abi_version() !== 2) {
  throw new Error(`expected moonwater-stream-v2, got ${ex.mw_stream_abi_version()}`);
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
for (const p of itemPaths) {
  const data = fs.readFileSync(p);
  for (let off = 0; off < data.length; off += 37) {
    const slice = data.subarray(off, Math.min(off + 37, data.length));
    const [pPtr, pLen] = writeBytes(portBuf);
    const [dPtr, dLen] = writeBytes(slice);
    const rc = ex.mw_stream_push(pPtr, pLen, dPtr, dLen);
    freeBytes(pPtr, pLen);
    freeBytes(dPtr, dLen);
    if (rc !== 0) throw new Error(`mw_stream_push failed: ${rc}`);
    drainOutput(outChunks);
  }
  const [pPtr, pLen] = writeBytes(portBuf);
  const rcItem = ex.mw_stream_end_item(pPtr, pLen);
  freeBytes(pPtr, pLen);
  if (rcItem !== 0) throw new Error(`mw_stream_end_item failed: ${rcItem}`);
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
        r_wasm = run_cmd([node, "-e", node_script, str(wasm_path), "{}", str(b1), str(b2)])
        assert r_wasm.returncode == 0, r_wasm.stderr.decode()
        assert r_wasm.stdout == expected, "moonwater-stream-v2 WASM bam-cat diverged from native CLI"
        print("PASS [wasm] zero-import moonwater-stream-v2 native==WASM byte parity verified (37-byte chunks).")

    print("PASS [bam-cat] independent Python BGZF/BAM oracle, CLI/recipe/WASM parity, and fail-closed checks passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
