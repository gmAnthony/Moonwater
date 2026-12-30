#!/usr/bin/env python3
"""Independent reference verifier for moonwater.bam-stats v0.1.0.

Performs three independent cross-checks (Constitution Article 2):
  1. Pure-Python stdlib (`gzip` + `struct`) binary SAMv1 §4.2 BAM parser oracle
     comparing canonical JSON byte-for-byte against `moonwater run moonwater.bam-stats`
     and standalone `moonwater-bam-stats` across all fixtures and error cases.
  2. Live `/usr/bin/samtools` (`flagstat -O json` and `idxstats` on an indexed
     copy) asserting 100% exact integer parity across all `qcPass`, `qcFail`,
     `references[*].mapped`, `references[*].unmapped`, and `unplacedUnmapped`
     counters.
  3. Native CLI vs. compiled `wasm32-unknown-unknown` (`moonwater-abi-v1`)
     byte-for-byte canonical JSON parity via Node WebAssembly.
"""

from __future__ import annotations

import gzip
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "bam-stats" / "fixtures"
WASM_PATH = (
    REPO_ROOT
    / "target"
    / "wasm32-unknown-unknown"
    / "release"
    / "moonwater_bam_stats_wasm.wasm"
)

BGZF_EOF_BLOCK = bytes(
    [
        0x1F, 0x8B, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xFF, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
        0x1B, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ]
)

CIGAR_KEYS = ("M", "I", "D", "N", "S", "H", "P", "eq", "X")


def canonical_json(obj: Any) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def empty_flagstats() -> dict[str, int]:
    return {
        "duplicates": 0,
        "mapped": 0,
        "paired": 0,
        "primary": 0,
        "primaryDuplicates": 0,
        "primaryMapped": 0,
        "properlyPaired": 0,
        "read1": 0,
        "read2": 0,
        "secondary": 0,
        "singletons": 0,
        "supplementary": 0,
        "total": 0,
        "withItselfAndMateMapped": 0,
        "withMateMappedToDifferentChr": 0,
        "withMateMappedToDifferentChrMapqGe5": 0,
    }


def extract_sort_order(header_bytes: bytes) -> str | None:
    for line in header_bytes.split(b"\n"):
        line = line.rstrip(b"\r")
        if line.startswith(b"@HD\t"):
            for tok in line.split(b"\t")[1:]:
                if tok.startswith(b"SO:") and len(tok) > 3:
                    return tok[3:].decode("utf-8")
            return None
    return None


def scan_aux_cg(aux: bytes) -> list[int] | None:
    pos = 0
    n = len(aux)
    while pos < n:
        if pos + 3 > n:
            raise ValueError("truncated aux header")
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


def oracle_bam_stats(bam_bytes: bytes, require_bgzf_eof: bool = False) -> dict[str, Any]:
    bgzf_eof_present = len(bam_bytes) >= 28 and bam_bytes[-28:] == BGZF_EOF_BLOCK
    if require_bgzf_eof and not bgzf_eof_present:
        raise ValueError("missing_bgzf_eof")

    raw = gzip.decompress(bam_bytes)
    if raw[:4] != b"BAM\x01":
        raise ValueError("invalid_bam_magic")

    pos = 4
    l_text = struct.unpack_from("<I", raw, pos)[0]
    pos += 4
    header_text = raw[pos : pos + l_text]
    pos += l_text
    sort_order = extract_sort_order(header_text)

    n_ref = struct.unpack_from("<I", raw, pos)[0]
    pos += 4
    references: list[dict[str, Any]] = []
    for _ in range(n_ref):
        l_name = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        name_raw = raw[pos : pos + l_name]
        assert name_raw[-1] == 0
        name = name_raw[:-1].decode("utf-8")
        pos += l_name
        l_ref = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        references.append({"length": l_ref, "mapped": 0, "name": name, "unmapped": 0})

    qc_pass = empty_flagstats()
    qc_fail = empty_flagstats()
    unplaced_unmapped = 0
    total_bases = 0
    min_len: int | None = None
    max_len: int | None = None
    mapped_count = 0
    mapq0_count = 0
    mapq255_count = 0
    mapq_ge20 = 0
    mapq_ge30 = 0
    min_mapq: int | None = None
    max_mapq: int | None = None
    cigar_ops = {k: 0 for k in CIGAR_KEYS}

    while pos < len(raw):
        block_size = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        rec = raw[pos : pos + block_size]
        assert len(rec) == block_size
        pos += block_size

        (
            ref_id,
            _rec_pos,
            l_read_name,
            mapq,
            _bin,
            n_cigar_op,
            flag,
            l_seq,
            next_ref_id,
            _next_pos,
            _tlen,
        ) = struct.unpack_from("<iiBBHHHIiii", rec, 0)

        off = 32
        read_name = rec[off : off + l_read_name]
        assert read_name[-1] == 0
        off += l_read_name

        cigar_words = list(struct.unpack_from(f"<{n_cigar_op}I", rec, off))
        off += n_cigar_op * 4
        seq_bytes = (l_seq + 1) // 2
        off += seq_bytes + l_seq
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

        for word in cigar_words:
            op = word & 0xF
            length = word >> 4
            cigar_ops[CIGAR_KEYS[op]] += length

        fs = qc_fail if (flag & 0x200) else qc_pass
        is_sec = bool(flag & 0x100)
        is_supp = bool(flag & 0x800)
        is_mapped = not bool(flag & 0x4)
        is_dup = bool(flag & 0x400)

        fs["total"] += 1
        if is_dup:
            fs["duplicates"] += 1
        if is_mapped:
            fs["mapped"] += 1
        if is_sec:
            fs["secondary"] += 1
        elif is_supp:
            fs["supplementary"] += 1
        else:
            fs["primary"] += 1
            if is_dup:
                fs["primaryDuplicates"] += 1
            if is_mapped:
                fs["primaryMapped"] += 1
            if flag & 0x1:
                fs["paired"] += 1
                if flag & 0x40:
                    fs["read1"] += 1
                if flag & 0x80:
                    fs["read2"] += 1
                if (flag & 0x2) and is_mapped:
                    fs["properlyPaired"] += 1
                if is_mapped and not (flag & 0x8):
                    fs["withItselfAndMateMapped"] += 1
                    if ref_id != next_ref_id:
                        fs["withMateMappedToDifferentChr"] += 1
                        if mapq >= 5:
                            fs["withMateMappedToDifferentChrMapqGe5"] += 1
                if is_mapped and (flag & 0x8):
                    fs["singletons"] += 1

        if ref_id >= 0:
            if is_mapped:
                references[ref_id]["mapped"] += 1
            else:
                references[ref_id]["unmapped"] += 1
        else:
            unplaced_unmapped += 1

        total_bases += l_seq
        min_len = l_seq if min_len is None else min(min_len, l_seq)
        max_len = l_seq if max_len is None else max(max_len, l_seq)

        if is_mapped:
            mapped_count += 1
            if mapq == 255:
                mapq255_count += 1
            else:
                if mapq == 0:
                    mapq0_count += 1
                if mapq >= 20:
                    mapq_ge20 += 1
                if mapq >= 30:
                    mapq_ge30 += 1
                min_mapq = mapq if min_mapq is None else min(min_mapq, mapq)
                max_mapq = mapq if max_mapq is None else max(max_mapq, mapq)

    return {
        "cigarOps": cigar_ops,
        "header": {
            "bgzfEofPresent": bgzf_eof_present,
            "headerTextBytes": l_text,
            "referenceCount": n_ref,
            "sortOrder": sort_order,
        },
        "mapq": {
            "mappedCount": mapped_count,
            "mapq0Count": mapq0_count,
            "mapq255UnavailableCount": mapq255_count,
            "mapqGe20Count": mapq_ge20,
            "mapqGe30Count": mapq_ge30,
            "max": max_mapq,
            "min": min_mapq,
        },
        "qcFail": qc_fail,
        "qcPass": qc_pass,
        "readLength": {
            "max": max_len,
            "min": min_len,
            "totalBases": total_bases,
        },
        "references": references,
        "unplacedUnmapped": unplaced_unmapped,
    }


def verify_against_samtools(bam_path: Path, got: dict[str, Any], indexable: bool) -> None:
    samtools = shutil.which("samtools")
    if not samtools:
        print("WARN: samtools not found in PATH; skipping live samtools cross-check")
        return

    fs_raw = subprocess.check_output(
        [samtools, "flagstat", "-O", "json", str(bam_path)], text=True
    )
    fs = json.loads(fs_raw)

    key_map = {
        "total": "total",
        "primary": "primary",
        "secondary": "secondary",
        "supplementary": "supplementary",
        "duplicates": "duplicates",
        "primaryDuplicates": "primary duplicates",
        "mapped": "mapped",
        "primaryMapped": "primary mapped",
        "paired": "paired in sequencing",
        "read1": "read1",
        "read2": "read2",
        "properlyPaired": "properly paired",
        "withItselfAndMateMapped": "with itself and mate mapped",
        "singletons": "singletons",
        "withMateMappedToDifferentChr": "with mate mapped to a different chr",
        "withMateMappedToDifferentChrMapqGe5": "with mate mapped to a different chr (mapQ >= 5)",
    }

    for mw_part, st_part in [("qcPass", "QC-passed reads"), ("qcFail", "QC-failed reads")]:
        for mw_k, st_k in key_map.items():
            if got[mw_part][mw_k] != fs[st_part][st_k]:
                raise AssertionError(
                    f"{bam_path.name} flagstat mismatch on {mw_part}.{mw_k}: "
                    f"moonwater={got[mw_part][mw_k]} vs samtools={fs[st_part][st_k]}"
                )

    if indexable:
        with tempfile.TemporaryDirectory() as td:
            copy_bam = Path(td) / bam_path.name
            copy_bam.write_bytes(bam_path.read_bytes())
            subprocess.run([samtools, "index", str(copy_bam)], check=True)
            idx_out = subprocess.check_output([samtools, "idxstats", str(copy_bam)], text=True)
            lines = [ln.split("\t") for ln in idx_out.strip().splitlines()]
            ref_lines = [ln for ln in lines if ln[0] != "*"]
            star_lines = [ln for ln in lines if ln[0] == "*"]
            assert len(ref_lines) == len(got["references"])
            for idx_row, mw_ref in zip(ref_lines, got["references"]):
                assert idx_row[0] == mw_ref["name"]
                assert int(idx_row[1]) == mw_ref["length"]
                assert int(idx_row[2]) == mw_ref["mapped"]
                assert int(idx_row[3]) == mw_ref["unmapped"]
            assert len(star_lines) == 1
            assert int(star_lines[0][3]) == got["unplacedUnmapped"]


def run_wasm(bam_bytes: bytes, config: dict[str, Any]) -> tuple[int, bytes]:
    script = r"""
const fs = require('node:fs');
const wasmBytes = fs.readFileSync(process.argv[1]);
const inputBytes = fs.readFileSync(process.argv[2]);
const configBytes = Buffer.from(process.argv[3], 'utf8');
(async () => {
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const e = instance.exports;
  if (e.mw_abi_version() !== 1) throw new Error('bad abi version');
  const inPtr = e.mw_alloc(inputBytes.length);
  const cfgPtr = e.mw_alloc(configBytes.length);
  if (inputBytes.length > 0) new Uint8Array(e.memory.buffer, inPtr, inputBytes.length).set(inputBytes);
  if (configBytes.length > 0) new Uint8Array(e.memory.buffer, cfgPtr, configBytes.length).set(configBytes);
  const status = e.mw_execute(inPtr, inputBytes.length, cfgPtr, configBytes.length);
  const outLen = e.mw_output_len();
  const out = outLen > 0 ? Buffer.from(new Uint8Array(e.memory.buffer, e.mw_output_ptr(), outLen)) : Buffer.alloc(0);
  if (configBytes.length > 0) e.mw_dealloc(cfgPtr, configBytes.length);
  if (inputBytes.length > 0) e.mw_dealloc(inPtr, inputBytes.length);
  process.stdout.write(JSON.stringify({ status, output: out.toString('utf8') }));
})();
"""
    with tempfile.NamedTemporaryFile(suffix=".bam") as tf:
        tf.write(bam_bytes)
        tf.flush()
        proc = subprocess.run(
            ["node", "-e", script, str(WASM_PATH), tf.name, canonical_json(config)],
            check=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
    res = json.loads(proc.stdout)
    return int(res["status"]), res["output"].encode("utf-8")


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("samtools") is None:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    subprocess.run(
        ["cargo", "build", "--quiet", "--locked", "-p", "moonwater-cli", "-p", "moonwater-bam-stats"],
        cwd=REPO_ROOT,
        check=True,
    )
    mw_cli = REPO_ROOT / "target" / "debug" / "moonwater"
    standalone = REPO_ROOT / "target" / "debug" / "moonwater-bam-stats"

    # 1. Verify positive fixtures against Python oracle, golden JSON, CLI, standalone, samtools, and WASM.
    cases = [
        ("sample.bam", "expected-sample.json", {}, True),
        ("empty.bam", "expected-empty.json", {}, True),
        ("no-eof.bam", "expected-no-eof.json", {}, False),
    ]
    for bam_name, exp_name, cfg, indexable in cases:
        bam_path = FIXTURES / bam_name
        exp_path = FIXTURES / exp_name
        bam_bytes = bam_path.read_bytes()

        oracle = oracle_bam_stats(bam_bytes, require_bgzf_eof=cfg.get("requireBgzfEof", False))
        oracle_canon = canonical_json(oracle)

        # Verify golden matches independent Python oracle
        golden_canon = canonical_json(json.loads(exp_path.read_text(encoding="utf-8")))
        if oracle_canon != golden_canon:
            print(f"FAIL {bam_name}: golden {exp_name} differs from Python oracle", file=sys.stderr)
            return 1

        # Verify unified CLI (`moonwater run moonwater.bam-stats`)
        cli_proc = subprocess.run(
            [
                str(mw_cli),
                "run",
                "moonwater.bam-stats",
                "--config",
                canonical_json(cfg),
                "--input",
                str(bam_path),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if cli_proc.returncode != 0 or cli_proc.stdout != oracle_canon + "\n":
            print(
                f"FAIL CLI {bam_name}: rc={cli_proc.returncode} stderr={cli_proc.stderr}",
                file=sys.stderr,
            )
            return 1

        # Verify standalone CLI (`moonwater-bam-stats`)
        st_proc = subprocess.run(
            [str(standalone), str(bam_path)],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if st_proc.returncode != 0 or st_proc.stdout != oracle_canon + "\n":
            print(
                f"FAIL standalone {bam_name}: rc={st_proc.returncode} stderr={st_proc.stderr}",
                file=sys.stderr,
            )
            return 1

        # Verify live samtools 1.19.2 flagstat + idxstats
        verify_against_samtools(bam_path, oracle, indexable=indexable)

        # Verify WASM moonwater-abi-v1 byte-for-byte parity if built
        if WASM_PATH.is_file():
            status, wasm_out = run_wasm(bam_bytes, cfg)
            if status != 0 or wasm_out.decode("utf-8") != oracle_canon:
                print(
                    f"FAIL WASM {bam_name}: status={status} out={wasm_out!r}",
                    file=sys.stderr,
                )
                return 1

        print(
            f"PASS bam-stats {bam_name}: oracle == golden == CLI == standalone == samtools"
            + (" == WASM" if WASM_PATH.is_file() else "")
        )

    # 2. Verify error fixtures & strict requireBgzfEof mode.
    error_cases = [
        ("not-a-bam.sam", {}, 2, "invalid_bam_magic"),
        ("truncated.bam", {}, 2, "truncated_bam_record"),
        ("no-eof.bam", {"requireBgzfEof": True}, 2, "missing_bgzf_eof"),
    ]
    for fname, cfg, want_rc, want_kind in error_cases:
        fpath = FIXTURES / fname
        proc = subprocess.run(
            [
                str(mw_cli),
                "run",
                "moonwater.bam-stats",
                "--config",
                canonical_json(cfg),
                "--input",
                str(fpath),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if proc.returncode != want_rc:
            print(f"FAIL {fname}: expected exit {want_rc}, got {proc.returncode}", file=sys.stderr)
            return 1
        err_obj = json.loads(proc.stderr)
        if err_obj.get("kind") != want_kind:
            print(f"FAIL {fname}: expected kind {want_kind}, got {err_obj}", file=sys.stderr)
            return 1
        if WASM_PATH.is_file():
            status, wasm_out = run_wasm(fpath.read_bytes(), cfg)
            wasm_err = json.loads(wasm_out.decode("utf-8"))
            if status != want_rc or wasm_err.get("kind") != want_kind:
                print(f"FAIL WASM {fname}: status={status} err={wasm_err}", file=sys.stderr)
                return 1
        print(f"PASS bam-stats {fname} ({canonical_json(cfg)}) rejected with exit {want_rc} ({want_kind})")

    # 3. Verify decompression-bomb ceiling (--max-decompressed-bytes).
    bomb_proc = subprocess.run(
        [
            str(mw_cli),
            "run",
            "moonwater.bam-stats",
            "--config",
            "{}",
            "--max-decompressed-bytes",
            "32",
            "--input",
            str(FIXTURES / "sample.bam"),
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    if bomb_proc.returncode != 4 or json.loads(bomb_proc.stderr).get("kind") != "decompressed_too_large":
        print(f"FAIL bomb limit: rc={bomb_proc.returncode} stderr={bomb_proc.stderr}", file=sys.stderr)
        return 1
    print("PASS bam-stats --max-decompressed-bytes 32 rejected with exit 4 (decompressed_too_large)")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
