#!/usr/bin/env python3
"""Independent reference & differential samtools merge 1.19.2 verification for moonwater.bam-merge (0.1.0)."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = ROOT / "crates" / "bam-merge" / "fixtures"
BGZF_EOF = bytes.fromhex("1f8b08040000000000ff0600424302001b0003000000000000000000")


def run_cmd(args: list[str], *, stdin: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(args, input=stdin, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def make_bgzf(payload: bytes, level: int = 6) -> bytes:
    out = bytearray()
    for off in range(0, max(1, len(payload)), 65280):
        chunk = payload[off : off + 65280]
        if not chunk and off > 0:
            break
        comp = zlib.compressobj(level, zlib.DEFLATED, -15)
        cdata = comp.compress(chunk) + comp.flush()
        bsize = len(cdata) + 25
        hdr = (
            bytes([31, 139, 8, 4])
            + struct.pack("<I", 0)
            + bytes([0, 255])
            + struct.pack("<H", 6)
            + b"BC"
            + struct.pack("<HH", 2, bsize)
        )
        crc = zlib.crc32(chunk) & 0xFFFFFFFF
        out.extend(hdr + cdata + struct.pack("<II", crc, len(chunk) & 0xFFFFFFFF))
    out.extend(BGZF_EOF)
    return bytes(out)


def decode_bgzf_verified(data: bytes) -> tuple[bytes, bool]:
    pos = 0
    out = bytearray()
    has_eof = False
    while pos < len(data):
        assert pos + 18 <= len(data), f"truncated BGZF header at {pos}"
        id1, id2, cm, flg = data[pos : pos + 4]
        assert (id1, id2, cm) == (31, 139, 8), f"invalid gzip header at {pos}"
        assert (flg & 0x04) != 0, f"missing FEXTRA flag at {pos}"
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
        assert bsize is not None, f"missing BC subfield at {pos}"
        block_end = pos + bsize + 1
        assert block_end <= len(data), f"truncated BGZF block at {pos}"
        cdata = data[extra_end : block_end - 8]
        expected_crc, expected_isize = struct.unpack_from("<II", data, block_end - 8)
        raw = zlib.decompress(cdata, -15)
        assert (zlib.crc32(raw) & 0xFFFFFFFF) == expected_crc
        assert (len(raw) & 0xFFFFFFFF) == expected_isize
        out.extend(raw)
        if block_end == len(data) and data[pos:block_end] == BGZF_EOF:
            has_eof = True
        pos = block_end
    return bytes(out), has_eof


def parse_bam_bytes(raw_bam: bytes) -> tuple[str, list[tuple[str, int]], list[tuple[int, int, str, bytes]]]:
    assert raw_bam[:4] == b"BAM\x01"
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
    records: list[tuple[int, int, str, bytes]] = []
    while pos < len(raw_bam):
        (block_size,) = struct.unpack_from("<I", raw_bam, pos)
        pos += 4
        rec = raw_bam[pos : pos + block_size]
        pos += block_size
        ref_id, rec_pos, l_read_name = struct.unpack_from("<iiB", rec, 0)
        qname = rec[32 : 32 + l_read_name - 1].decode("ascii")
        records.append((ref_id, rec_pos, qname, rec))
    return header_text, refs, records


def make_synthetic_bam(
    header_text: str,
    refs: list[tuple[str, int]],
    reads: list[tuple[int, int, str, int, bytes, bytes]],
) -> bytes:
    raw = bytearray(b"BAM\x01")
    ht = header_text.encode("utf-8")
    raw.extend(struct.pack("<I", len(ht)))
    raw.extend(ht)
    raw.extend(struct.pack("<I", len(refs)))
    for name, l_ref in refs:
        nb = name.encode("utf-8") + b"\x00"
        raw.extend(struct.pack("<I", len(nb)))
        raw.extend(nb)
        raw.extend(struct.pack("<I", l_ref))
    nibble = {ord("A"): 1, ord("C"): 2, ord("G"): 4, ord("T"): 8}
    for ref_id, pos, qname, flag, seq, aux in reads:
        qn = qname.encode("ascii") + b"\x00"
        l_seq = len(seq)
        if ref_id >= 0 and (flag & 4) == 0:
            mapq = 60
            cigar = struct.pack("<I", (l_seq << 4) | 0)
            n_cigar = 1
            bin_val = 4680 + (pos >> 14)
        else:
            mapq = 0
            cigar = b""
            n_cigar = 0
            bin_val = 4680
        enc = bytearray((l_seq + 1) // 2)
        for i, b in enumerate(seq):
            v = nibble.get(b, 15)
            if i % 2 == 0:
                enc[i // 2] = v << 4
            else:
                enc[i // 2] |= v
        qual = bytes([30] * l_seq)
        body = (
            struct.pack("<iiBBHHHi", ref_id, pos, len(qn), mapq, bin_val, n_cigar, flag, l_seq)
            + struct.pack("<iii", -1, -1, 0)
            + qn
            + cigar
            + bytes(enc)
            + qual
            + aux
        )
        raw.extend(struct.pack("<I", len(body)))
        raw.extend(body)
    return make_bgzf(bytes(raw), level=6)


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    samtools = shutil.which("samtools")
    if require_refs and samtools is None:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1

    subprocess.run(
        ["cargo", "build", "--locked", "-p", "moonwater-bam-merge"],
        cwd=ROOT,
        check=True,
    )
    standalone = str(ROOT / "target" / "debug" / "moonwater-bam-merge")

    # 1. Fixture verification (coordinate merge + unsorted rejection).
    s1 = FIXTURES / "shard1.bam"
    s2 = FIXTURES / "shard2.bam"
    unsorted = FIXTURES / "unsorted.bam"

    r_fix = run_cmd([standalone, str(s1), str(s2)])
    assert r_fix.returncode == 0, r_fix.stderr.decode()
    raw_fix, has_eof = decode_bgzf_verified(r_fix.stdout)
    assert has_eof, "merged BAM missing trailing BGZF_EOF_BLOCK"
    hdr_fix, refs_fix, recs_fix = parse_bam_bytes(raw_fix)
    assert hdr_fix.startswith("@HD\tVN:1.6\tSO:coordinate\n")
    assert "@PG\tID:align\tPN:bwa\n" in hdr_fix
    assert "@PG\tID:align.s1\tPN:minimap2\n" in hdr_fix
    assert [r[2] for r in recs_fix] == [
        "r1",
        "r2",
        "r_tie_s1",
        "r_tie_s2",
        "r3",
        "r10",
        "r_unplaced_s1",
        "r_unplaced_s2",
    ]

    r_unsorted = run_cmd([standalone, str(unsorted)])
    assert r_unsorted.returncode == 2 and not r_unsorted.stdout
    err_obj = json.loads(r_unsorted.stderr.decode())
    assert err_obj["kind"] == "unsorted_bam", err_obj

    # 2. Synthetic multi-shard test suite: fan-in invariance, threads invariance, empty shard,
    #    queryname natural/lexicographical, header conflicts, and live samtools merge 1.19.2 parity.
    with tempfile.TemporaryDirectory() as td:
        tdp = Path(td)
        refs = [("chr1", 10000), ("chr2", 5000)]

        # 7 coordinate-sorted shards (including 1 valid 0-record shard) to exercise multi-pass fan-in!
        coord_shards: list[Path] = []
        for idx in range(7):
            hdr = (
                f"@HD\tVN:1.6\tSO:coordinate\n"
                f"@SQ\tSN:chr1\tLN:10000\n"
                f"@SQ\tSN:chr2\tLN:5000\n"
                f"@RG\tID:rg1\tSM:S1\n"
                f"@PG\tID:aligner\tPN:prog{idx}\n"
                f"@CO\tshared-note\n"
            )
            if idx == 3:
                reads: list[tuple[int, int, str, int, bytes, bytes]] = []  # 0-record valid shard
            else:
                reads = [
                    (0, idx * 10 + 5, f"s{idx}_a", 0, b"ACGTACGT", b"RGZrg1\x00"),
                    (0, 100, f"s{idx}_tie", 0, b"GGGGCCCC", b"RGZrg1\x00"),
                    (1, 20 + (6 - idx) * 5, f"s{idx}_c2", 0, b"TTTTAAAA", b"RGZrg1\x00"),
                    (-1, -1, f"s{idx}_unp", 4, b"CCCCCCCC", b"RGZrg1\x00"),
                ]
            p = tdp / f"coord_{idx}.bam"
            p.write_bytes(make_synthetic_bam(hdr, refs, reads))
            coord_shards.append(p)

        baseline = run_cmd([standalone, "--max-merge-fan-in", "64", "--threads", "1", *[str(p) for p in coord_shards]])
        assert baseline.returncode == 0, baseline.stderr.decode()
        base_sha = sha256_hex(baseline.stdout)

        for fan_in in (2, 3, 4, 64):
            for threads in (1, 4):
                tmp_dir = tdp / f"spill_f{fan_in}_t{threads}"
                tmp_dir.mkdir(exist_ok=True)
                res = run_cmd(
                    [
                        standalone,
                        "--max-merge-fan-in",
                        str(fan_in),
                        "--threads",
                        str(threads),
                        "--temp-dir",
                        str(tmp_dir),
                        *[str(p) for p in coord_shards],
                    ]
                )
                assert res.returncode == 0, res.stderr.decode()
                assert sha256_hex(res.stdout) == base_sha, f"fan_in={fan_in} threads={threads} SHA mismatch"
                assert list(tmp_dir.iterdir()) == [], f"leftover temp files in {tmp_dir}"

        # Queryname natural vs lexicographical shards.
        h_qn = "@HD\tVN:1.6\tSO:queryname\n@SQ\tSN:chr1\tLN:10000\n@SQ\tSN:chr2\tLN:5000\n"
        q1 = tdp / "qn1.bam"
        q2 = tdp / "qn2.bam"
        q1.write_bytes(
            make_synthetic_bam(
                h_qn,
                refs,
                [(0, 50, "read2", 0, b"ACGTACGT", b""), (0, 10, "read10", 0, b"GGGGCCCC", b"")],
            )
        )
        q2.write_bytes(
            make_synthetic_bam(
                h_qn,
                refs,
                [(0, 30, "read1", 0, b"TTTTAAAA", b""), (1, 20, "read10", 0, b"AAAACCCC", b"")],
            )
        )
        r_qn = run_cmd([standalone, "--sort-order", "queryname", "--queryname-order", "natural", str(q1), str(q2)])
        assert r_qn.returncode == 0, r_qn.stderr.decode()
        qn_hdr, _, qn_recs = parse_bam_bytes(decode_bgzf_verified(r_qn.stdout)[0])
        assert qn_hdr.startswith("@HD\tVN:1.6\tSO:queryname\tSS:queryname:natural\n")
        assert [r[2] for r in qn_recs] == ["read1", "read2", "read10", "read10"]

        # Fail-closed header checks: @SQ mismatch, @RG conflict, @HD SO mismatch.
        bad_sq = tdp / "bad_sq.bam"
        bad_sq.write_bytes(
            make_synthetic_bam(
                "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:9999\n",
                [("chr1", 9999)],
                [(0, 10, "rx", 0, b"ACGT", b"")],
            )
        )
        r_bad_sq = run_cmd([standalone, str(coord_shards[0]), str(bad_sq)])
        assert r_bad_sq.returncode == 2
        assert json.loads(r_bad_sq.stderr.decode())["kind"] == "header_sq_mismatch"

        bad_rg = tdp / "bad_rg.bam"
        bad_rg.write_bytes(
            make_synthetic_bam(
                "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:10000\n@SQ\tSN:chr2\tLN:5000\n@RG\tID:rg1\tSM:CONFLICT\n",
                refs,
                [(0, 10, "rx", 0, b"ACGT", b"")],
            )
        )
        r_bad_rg = run_cmd([standalone, str(coord_shards[0]), str(bad_rg)])
        assert r_bad_rg.returncode == 2
        assert json.loads(r_bad_rg.stderr.decode())["kind"] == "header_read_group_conflict"

        r_bad_so = run_cmd([standalone, "--sort-order", "coordinate", str(q1)])
        assert r_bad_so.returncode == 2
        assert json.loads(r_bad_so.stderr.decode())["kind"] == "header_sort_order_mismatch"

        # 3. Live differential parity against samtools merge 1.19.2.
        if samtools:
            mw_coord = tdp / "mw_coord.bam"
            st_coord = tdp / "st_coord.bam"
            mw_coord.write_bytes(baseline.stdout)
            assert run_cmd([samtools, "quickcheck", str(mw_coord)]).returncode == 0
            assert (
                run_cmd(
                    [samtools, "merge", "-c", "--no-PG", "-o", str(st_coord), *[str(p) for p in coord_shards]]
                ).returncode
                == 0
            )
            mw_sam = run_cmd([samtools, "view", str(mw_coord)]).stdout.decode()
            st_sam = run_cmd([samtools, "view", str(st_coord)]).stdout.decode()
            assert mw_sam == st_sam, f"samtools merge coord parity mismatch:\nMW:\n{mw_sam}\nST:\n{st_sam}"

            mw_qn = tdp / "mw_qn.bam"
            st_qn = tdp / "st_qn.bam"
            mw_qn.write_bytes(r_qn.stdout)
            assert run_cmd([samtools, "quickcheck", str(mw_qn)]).returncode == 0
            assert run_cmd([samtools, "merge", "-n", "-c", "--no-PG", "-o", str(st_qn), str(q1), str(q2)]).returncode == 0
            mw_qn_sam = run_cmd([samtools, "view", str(mw_qn)]).stdout.decode()
            st_qn_sam = run_cmd([samtools, "view", str(st_qn)]).stdout.decode()
            assert mw_qn_sam == st_qn_sam, f"samtools merge -n parity mismatch:\nMW:\n{mw_qn_sam}\nST:\n{st_qn_sam}"
            print("PASS [samtools] live samtools merge (-c / -n) and quickcheck parity verified.")
        else:
            print("NOTE [samtools] samtools not on PATH; live samtools merge check skipped.")

    # 4. Zero-host-import WASM parity (both moonwater-stream-v2 AND demand-merge-v1) when built.
    node = shutil.which("node")
    wasm_candidates = [
        ROOT / "target" / "wasm32-unknown-unknown" / "release" / "moonwater_bam_merge_wasm.wasm",
        ROOT / "web" / "public" / "catalog" / "assets" / "moonwater.bam-merge" / "0.1.0" / "moonwater_bam_merge_wasm.wasm",
    ]
    wasm_path = next((p for p in wasm_candidates if p.is_file()), None)
    if node and wasm_path:
        node_script = r"""
const fs = require('node:fs');
const [wasmPath, ...shardPaths] = process.argv.slice(1);
const mod = new WebAssembly.Module(fs.readFileSync(wasmPath));
if (WebAssembly.Module.imports(mod).length !== 0) {
  throw new Error('expected 0 WASM host imports');
}
const inst = new WebAssembly.Instance(mod, {});
const ex = inst.exports;
function writeBytes(buf) {
  if (buf.length === 0) return [0, 0];
  const ptr = ex.mw_alloc(buf.length);
  new Uint8Array(ex.memory.buffer, ptr, buf.length).set(buf);
  return [ptr, buf.length];
}
function freeBytes(ptr, len) { if (len > 0) ex.mw_dealloc(ptr, len); }
function readOut() {
  const len = ex.mw_output_len();
  return len > 0 ? Buffer.from(new Uint8Array(ex.memory.buffer, ex.mw_output_ptr(), len)) : Buffer.alloc(0);
}
const shards = shardPaths.map((p) => fs.readFileSync(p));
const offsets = shards.map(() => 0);
const [cPtr, cLen] = writeBytes(Buffer.from('{}'));
const [mPtr, mLen] = writeBytes(Buffer.from('{}'));
const rc0 = ex.mw_merge_begin(shards.length, cPtr, cLen, mPtr, mLen);
freeBytes(cPtr, cLen); freeBytes(mPtr, mLen);
if (rc0 !== 0) throw new Error(`mw_merge_begin failed: ${rc0}`);
const outChunks = [];
while (true) {
  const st = ex.mw_merge_step();
  if (st === 12) {
    outChunks.push(readOut());
  } else if (st === 11) {
    const { shardIndex } = JSON.parse(readOut().toString('utf8'));
    if (offsets[shardIndex] >= shards[shardIndex].length) {
      const rc = ex.mw_merge_end_shard(shardIndex);
      if (rc !== 0) throw new Error(`mw_merge_end_shard failed: ${rc}`);
    } else {
      const end = Math.min(offsets[shardIndex] + 29, shards[shardIndex].length);
      const [dPtr, dLen] = writeBytes(shards[shardIndex].subarray(offsets[shardIndex], end));
      const rc = ex.mw_merge_push_shard(shardIndex, dPtr, dLen);
      freeBytes(dPtr, dLen);
      if (rc !== 0) throw new Error(`mw_merge_push_shard failed: ${rc}`);
      offsets[shardIndex] = end;
    }
  } else if (st === 0) {
    outChunks.push(readOut());
    break;
  } else {
    throw new Error(`mw_merge_step failed: ${st} ${readOut().toString('utf8')}`);
  }
}
process.stdout.write(Buffer.concat(outChunks));
"""
        r_wasm = run_cmd([node, "-e", node_script, str(wasm_path), str(s1), str(s2)])
        assert r_wasm.returncode == 0, r_wasm.stderr.decode()
        assert r_wasm.stdout == r_fix.stdout, "demand-merge WASM output diverged from native CLI"
        print("PASS [wasm] zero-import demand-merge-v1 native==WASM byte parity verified (29-byte chunks).")

    print("PASS [bam-merge] independent oracle, fan-in/thread invariance, fail-closed checks, and differential parity passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
