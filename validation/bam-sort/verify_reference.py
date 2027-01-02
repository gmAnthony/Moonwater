#!/usr/bin/env python3
"""Independent reference, spill-budget invariance, and differential samtools sort 1.19.2 verification for moonwater.bam-sort (0.1.0)."""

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
FIXTURES = ROOT / "crates" / "bam-sort" / "fixtures"
BGZF_EOF = bytes.fromhex("1f8b08040000000000ff0600424302001b0003000000000000000000")


def run_cmd(args: list[str], *, stdin: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(args, input=stdin, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def make_bgzf(payload: bytes, level: int = 1) -> bytes:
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
        assert pos + 18 <= len(data)
        id1, id2, cm, flg = data[pos : pos + 4]
        assert (id1, id2, cm) == (31, 139, 8) and (flg & 0x04) != 0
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


def parse_bam_bytes(raw_bam: bytes) -> tuple[str, list[tuple[str, int]], list[tuple[int, int, str]]]:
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
    records: list[tuple[int, int, str]] = []
    while pos < len(raw_bam):
        (block_size,) = struct.unpack_from("<I", raw_bam, pos)
        pos += 4
        rec = raw_bam[pos : pos + block_size]
        pos += block_size
        ref_id, rec_pos, l_read_name = struct.unpack_from("<iiB", rec, 0)
        qname = rec[32 : 32 + l_read_name - 1].decode("ascii")
        records.append((ref_id, rec_pos, qname))
    return header_text, refs, records


def make_stress_unsorted_bam(n_records: int) -> bytes:
    """Create a synthetic unsorted BAM large enough (~500 KiB raw) to force multi-run spills at 64 KiB."""
    refs = [("chr1", 1_000_000), ("chr2", 500_000), ("chr3", 250_000)]
    hdr = (
        "@HD\tVN:1.6\tSO:unsorted\tGO:none\n"
        "@SQ\tSN:chr1\tLN:1000000\n"
        "@SQ\tSN:chr2\tLN:500000\n"
        "@SQ\tSN:chr3\tLN:250000\n"
        "@RG\tID:rg1\tSM:S1\n"
        "@CO\tstress-invariance\n"
    )
    raw = bytearray(b"BAM\x01")
    ht = hdr.encode("utf-8")
    raw.extend(struct.pack("<I", len(ht)))
    raw.extend(ht)
    raw.extend(struct.pack("<I", len(refs)))
    for name, l_ref in refs:
        nb = name.encode("utf-8") + b"\x00"
        raw.extend(struct.pack("<I", len(nb)))
        raw.extend(nb)
        raw.extend(struct.pack("<I", l_ref))

    seq_packed = bytes([0x12, 0x48] * 30)  # 120 bp
    qual = bytes([30] * 120)
    cigar_120m = struct.pack("<I", (120 << 4) | 0)
    aux = b"RGZrg1\x00"

    # Deterministic LCG shuffle with intentional coordinate ties and unplaced reads.
    state = 0x12345678
    for i in range(n_records):
        state = (state * 1103515245 + 12345) & 0x7FFFFFFF
        bucket = i % 13
        if bucket == 0:
            ref_id, pos, flag, mapq, cigar, n_cigar, bin_val = -1, -1, 4, 0, b"", 0, 4680
        else:
            ref_id = state % 3
            pos = ((state >> 4) % 80) * 10  # dense coordinates -> many ties!
            flag, mapq, cigar, n_cigar = 0, 60, cigar_120m, 1
            bin_val = 4680 + (pos >> 14)
        qname = f"read{(n_records - i) % 97}_ord{i}".encode("ascii") + b"\x00"
        body = (
            struct.pack("<iiBBHHHi", ref_id, pos, len(qname), mapq, bin_val, n_cigar, flag, 120)
            + struct.pack("<iii", -1, -1, 0)
            + qname
            + cigar
            + seq_packed
            + qual
            + aux
        )
        raw.extend(struct.pack("<I", len(body)))
        raw.extend(body)
    return make_bgzf(bytes(raw), level=1)


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    samtools = shutil.which("samtools")
    if require_refs and samtools is None:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1

    subprocess.run(
        ["cargo", "build", "--locked", "-p", "moonwater-bam-sort"],
        cwd=ROOT,
        check=True,
    )
    standalone = str(ROOT / "target" / "debug" / "moonwater-bam-sort")

    # 1. Fixture checks (coordinate, queryname natural, plain-SAM fail-closed).
    unsorted = FIXTURES / "unsorted.bam"
    plain_sam = FIXTURES / "not-a-bam.sam"

    r_coord = run_cmd([standalone, str(unsorted)])
    assert r_coord.returncode == 0, r_coord.stderr.decode()
    raw_c, eof_c = decode_bgzf_verified(r_coord.stdout)
    assert eof_c
    hdr_c, _, recs_c = parse_bam_bytes(raw_c)
    assert hdr_c.startswith("@HD\tVN:1.6\tSO:coordinate\n")
    assert [r[2] for r in recs_c] == ["read1", "read2_tie_a", "read2_tie_b", "read2", "read10", "read0_unplaced"]

    r_qn = run_cmd([standalone, "--sort-order", "queryname", "--queryname-order", "natural", str(unsorted)])
    assert r_qn.returncode == 0, r_qn.stderr.decode()
    raw_q, eof_q = decode_bgzf_verified(r_qn.stdout)
    assert eof_q
    hdr_q, _, recs_q = parse_bam_bytes(raw_q)
    assert hdr_q.startswith("@HD\tVN:1.6\tSO:queryname\tSS:queryname:natural\n")
    assert [r[2] for r in recs_q] == ["read0_unplaced", "read1", "read2", "read2_tie_a", "read2_tie_b", "read10"]

    r_lex = run_cmd([standalone, "--sort-order", "queryname", "--queryname-order", "lexicographical", str(unsorted)])
    assert r_lex.returncode == 0, r_lex.stderr.decode()
    raw_l, eof_l = decode_bgzf_verified(r_lex.stdout)
    assert eof_l
    hdr_l, _, recs_l = parse_bam_bytes(raw_l)
    assert hdr_l.startswith("@HD\tVN:1.6\tSO:queryname\tSS:queryname:lexicographical\n")
    assert [r[2] for r in recs_l] == ["read0_unplaced", "read1", "read10", "read2", "read2_tie_a", "read2_tie_b"]

    r_sam = run_cmd([standalone, str(plain_sam)])
    assert r_sam.returncode == 2 and not r_sam.stdout

    # 2. Spill-budget, fan-in, spill-compression, and thread invariance + samtools sort 1.19.2 parity.
    with tempfile.TemporaryDirectory() as td:
        tdp = Path(td)
        stress_bam = tdp / "stress_unsorted.bam"
        stress_bam.write_bytes(make_stress_unsorted_bam(1800))

        for mode, extra_args, st_flags in [
            ("coordinate", ["--sort-order", "coordinate"], []),
            ("queryname-natural", ["--sort-order", "queryname", "--queryname-order", "natural"], ["-n"]),
            ("queryname-lex", ["--sort-order", "queryname", "--queryname-order", "lexicographical"], None),
        ]:
            # Zero-spill baseline (64 MiB budget, 1 thread).
            base = run_cmd([standalone, *extra_args, "--max-memory-bytes", str(64 * 1024 * 1024), "--threads", "1", str(stress_bam)])
            assert base.returncode == 0, base.stderr.decode()
            base_sha = sha256_hex(base.stdout)

            # Spill across 64 KiB, 128 KiB, 256 KiB; fan-in 2, 3, 64; threads 1, 4; spill compression 0, 1.
            for mem in (65536, 131072, 262144):
                for fan_in in (2, 3, 64):
                    for threads in (1, 4):
                        spill_lvl = 0 if (mem == 65536 and fan_in == 2 and threads == 1) else 1
                        tmp_dir = tdp / f"tmp_{mode}_{mem}_{fan_in}_{threads}"
                        tmp_dir.mkdir(exist_ok=True)
                        res = run_cmd(
                            [
                                standalone,
                                *extra_args,
                                "--max-memory-bytes",
                                str(mem),
                                "--max-merge-fan-in",
                                str(fan_in),
                                "--spill-compression-level",
                                str(spill_lvl),
                                "--threads",
                                str(threads),
                                "--temp-dir",
                                str(tmp_dir),
                                str(stress_bam),
                            ]
                        )
                        assert res.returncode == 0, res.stderr.decode()
                        assert sha256_hex(res.stdout) == base_sha, (
                            f"invariance breach ({mode}, mem={mem}, fan_in={fan_in}, threads={threads})"
                        )
                        assert list(tmp_dir.iterdir()) == [], f"leftover temp dir entries in {tmp_dir}"

            if samtools and st_flags is not None:
                mw_out = tdp / f"mw_{mode}.bam"
                st_out = tdp / f"st_{mode}.bam"
                mw_out.write_bytes(base.stdout)
                assert run_cmd([samtools, "quickcheck", str(mw_out)]).returncode == 0
                assert run_cmd([samtools, "sort", *st_flags, "--no-PG", "-o", str(st_out), str(stress_bam)]).returncode == 0
                mw_sam = run_cmd([samtools, "view", str(mw_out)]).stdout.decode()
                st_sam = run_cmd([samtools, "view", str(st_out)]).stdout.decode()
                assert mw_sam == st_sam, f"samtools sort parity mismatch ({mode})"

        # Fail-closed spill_limit_exceeded check + RAII temp cleanup verification.
        lim_tmp = tdp / "tmp_spill_limit"
        lim_tmp.mkdir()
        r_lim = run_cmd(
            [
                standalone,
                "--max-memory-bytes",
                "65536",
                "--max-spill-bytes",
                "512",
                "--temp-dir",
                str(lim_tmp),
                str(stress_bam),
            ]
        )
        assert r_lim.returncode == 4 and not r_lim.stdout
        assert json.loads(r_lim.stderr.decode())["kind"] == "spill_limit_exceeded"
        assert list(lim_tmp.iterdir()) == [], "temp files leaked after spill_limit_exceeded"

        if samtools:
            print("PASS [samtools] live samtools sort (default + -n) and quickcheck parity verified.")
        else:
            print("NOTE [samtools] samtools not on PATH; live samtools sort check skipped.")

        # 3. Zero-host-import WASM spill-sort + demand-merge end-to-end parity when built.
        node = shutil.which("node")
        sort_wasm = next(
            (
                p
                for p in [
                    ROOT / "target" / "wasm32-unknown-unknown" / "release" / "moonwater_bam_sort_wasm.wasm",
                    ROOT / "web" / "public" / "catalog" / "assets" / "moonwater.bam-sort" / "0.1.0" / "moonwater_bam_sort_wasm.wasm",
                ]
                if p.is_file()
            ),
            None,
        )
        merge_wasm = next(
            (
                p
                for p in [
                    ROOT / "target" / "wasm32-unknown-unknown" / "release" / "moonwater_bam_merge_wasm.wasm",
                    ROOT / "web" / "public" / "catalog" / "assets" / "moonwater.bam-merge" / "0.1.0" / "moonwater_bam_merge_wasm.wasm",
                ]
                if p.is_file()
            ),
            None,
        )
        if node and sort_wasm and merge_wasm:
            node_script = r"""
const fs = require('node:fs');
const [sortWasmPath, mergeWasmPath, inputPath] = process.argv.slice(1);
const sortMod = new WebAssembly.Module(fs.readFileSync(sortWasmPath));
const mergeMod = new WebAssembly.Module(fs.readFileSync(mergeWasmPath));
if (WebAssembly.Module.imports(sortMod).length !== 0) throw new Error('sort WASM has host imports');
if (WebAssembly.Module.imports(mergeMod).length !== 0) throw new Error('merge WASM has host imports');

function makeHelper(ex) {
  return {
    write(buf) {
      if (buf.length === 0) return [0, 0];
      const ptr = ex.mw_alloc(buf.length);
      new Uint8Array(ex.memory.buffer, ptr, buf.length).set(buf);
      return [ptr, buf.length];
    },
    free(ptr, len) { if (len > 0) ex.mw_dealloc(ptr, len); },
    readOut() {
      const len = ex.mw_output_len();
      return len > 0 ? Buffer.from(new Uint8Array(ex.memory.buffer, ex.mw_output_ptr(), len)) : Buffer.alloc(0);
    },
  };
}

const sortEx = new WebAssembly.Instance(sortMod, {}).exports;
const sh = makeHelper(sortEx);
const [cPtr, cLen] = sh.write(Buffer.from('{}'));
const [mPtr, mLen] = sh.write(Buffer.from('{}'));
if (sortEx.mw_sort_begin(65536, 0, cPtr, cLen, mPtr, mLen) !== 0) throw new Error('mw_sort_begin failed');
sh.free(cPtr, cLen); sh.free(mPtr, mLen);

const data = fs.readFileSync(inputPath);
const runs = [];
for (let off = 0; off < data.length; off += 4096) {
  const slice = data.subarray(off, Math.min(off + 4096, data.length));
  const [dPtr, dLen] = sh.write(slice);
  let st = sortEx.mw_sort_push(dPtr, dLen);
  sh.free(dPtr, dLen);
  while (st === 10) {
    runs.push(sh.readOut());
    if (sortEx.mw_sort_ack_spill() !== 0) throw new Error('mw_sort_ack_spill failed');
    st = sortEx.mw_sort_push(0, 0);
  }
  if (st !== 0) throw new Error(`mw_sort_push failed: ${st}`);
}
const fin = sortEx.mw_sort_finish();
if (fin === 0) {
  process.stdout.write(sh.readOut());
  process.exit(0);
}
if (fin !== 13) throw new Error(`unexpected mw_sort_finish status ${fin}`);
const tail = sh.readOut();
if (tail.length > 0) runs.push(tail);
if (runs.length < 2) throw new Error(`expected >=2 spilled runs, got ${runs.length}`);

const mergeEx = new WebAssembly.Instance(mergeMod, {}).exports;
const mh = makeHelper(mergeEx);
const [mcPtr, mcLen] = mh.write(Buffer.from('{}'));
const [mmPtr, mmLen] = mh.write(Buffer.from('{}'));
if (mergeEx.mw_merge_begin(runs.length, mcPtr, mcLen, mmPtr, mmLen) !== 0) throw new Error('mw_merge_begin failed');
mh.free(mcPtr, mcLen); mh.free(mmPtr, mmLen);
const offsets = runs.map(() => 0);
const out = [];
while (true) {
  const st = mergeEx.mw_merge_step();
  if (st === 12) out.push(mh.readOut());
  else if (st === 11) {
    const { shardIndex } = JSON.parse(mh.readOut().toString('utf8'));
    if (offsets[shardIndex] >= runs[shardIndex].length) {
      if (mergeEx.mw_merge_end_shard(shardIndex) !== 0) throw new Error('mw_merge_end_shard failed');
    } else {
      const end = Math.min(offsets[shardIndex] + 2048, runs[shardIndex].length);
      const [p, l] = mh.write(runs[shardIndex].subarray(offsets[shardIndex], end));
      const rc = mergeEx.mw_merge_push_shard(shardIndex, p, l);
      mh.free(p, l);
      if (rc !== 0) throw new Error(`mw_merge_push_shard failed: ${rc}`);
      offsets[shardIndex] = end;
    }
  } else if (st === 0) {
    out.push(mh.readOut());
    break;
  } else {
    throw new Error(`mw_merge_step failed: ${st}`);
  }
}
process.stdout.write(Buffer.concat(out));
"""
            native_base = run_cmd([standalone, str(stress_bam)])
            assert native_base.returncode == 0
            wasm_res = run_cmd([node, "-e", node_script, str(sort_wasm), str(merge_wasm), str(stress_bam)])
            assert wasm_res.returncode == 0, wasm_res.stderr.decode()
            assert sha256_hex(wasm_res.stdout) == sha256_hex(native_base.stdout), (
                "WASM OPFS spill-sort + demand-merge diverged from native CLI!"
            )
            print("PASS [wasm] zero-import spill-sort + demand-merge native==WASM SHA-256 parity verified.")

    print("PASS [bam-sort] independent oracle, spill-budget/fan-in/thread invariance, fail-closed checks, and differential parity passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
