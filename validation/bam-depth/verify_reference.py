#!/usr/bin/env python3
"""Independent reference verifier for moonwater.bam-depth v0.1.0.

Performs three independent cross-checks (Constitution Article 2):
  1. Pure-Python stdlib (`gzip` + `struct`) binary SAMv1 §4.2 BAM + BED3+ oracle
     computing direct per-base coverage arrays (independent of Rust's augmented
     interval tree and difference-array algorithm) and comparing canonical JSON
     byte-for-byte against `moonwater run moonwater.bam-depth`, standalone
     `moonwater-bam-depth`, and golden fixtures.
  2. Live `samtools depth` (1.19.2) cross-check (`-aa -G 0xF04`, `-J` for
     `countDeletions: true`, `-g 0x700` for `primaryOnly: false`, and `-Q 20`
     for `minMapq: 20`) asserting 100% exact integer parity across per-target
     `totalBaseDepth`, `minDepth`, `maxDepth`, and `basesAtLeast`.
     (Gracefully skips with a note if `samtools` is absent unless `--require-samtools`
     is passed.)
  3. Native CLI vs. compiled `wasm32-unknown-unknown` (`moonwater-abi-v2`,
     0 host imports) byte-for-byte canonical JSON parity via Node WebAssembly.
"""

from __future__ import annotations

import argparse
import gzip
import json
import random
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
FIXTURES = REPO_ROOT / "crates" / "bam-depth" / "fixtures"
WASM_PATH = (
    REPO_ROOT
    / "target"
    / "wasm32-unknown-unknown"
    / "release"
    / "moonwater_bam_depth_wasm.wasm"
)
CLI_BIN = REPO_ROOT / "target" / "debug" / "moonwater"
STANDALONE_BIN = REPO_ROOT / "target" / "debug" / "moonwater-bam-depth"

BGZF_EOF_BLOCK = bytes(
    [
        0x1F, 0x8B, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xFF, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
        0x1B, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ]
)

DEFAULT_CONFIG: dict[str, Any] = {
    "chromMismatchPolicy": "reject",
    "countDeletions": False,
    "depthThresholds": [1, 10, 20, 30],
    "minMapq": 0,
    "primaryOnly": True,
    "requireBgzfEof": False,
}


def canonical_json(obj: Any) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def format_fixed6_ratio(num: int, den: int) -> str | None:
    if den == 0:
        return None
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


def parse_bed_targets(bed_bytes: bytes) -> list[tuple[str, int, int, str | None]]:
    targets: list[tuple[str, int, int, str | None]] = []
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
        if len(parts) < 3:
            raise ValueError("too_few_fields")
        chrom = parts[0].decode("ascii")
        start = int(parts[1].decode("ascii"))
        end = int(parts[2].decode("ascii"))
        assert start < end
        name: str | None = None
        if len(parts) >= 4 and len(parts[3]) > 0:
            name = parts[3].decode("utf-8")
        targets.append((chrom, start, end, name))
    return targets


def scan_aux_cg(aux: bytes) -> list[int] | None:
    pos = 0
    n = len(aux)
    while pos < n:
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


def oracle_bam_depth(
    bam_bytes: bytes,
    bed_bytes: bytes,
    config: dict[str, Any] | None = None,
) -> dict[str, Any]:
    cfg = {**DEFAULT_CONFIG, **(config or {})}
    min_mapq: int = cfg["minMapq"]
    primary_only: bool = cfg["primaryOnly"]
    count_deletions: bool = cfg["countDeletions"]
    thresholds: list[int] = list(cfg["depthThresholds"])
    chrom_mismatch_policy: str = cfg["chromMismatchPolicy"]
    require_bgzf_eof: bool = cfg["requireBgzfEof"]

    bgzf_eof_present = len(bam_bytes) >= 28 and bam_bytes[-28:] == BGZF_EOF_BLOCK
    targets = parse_bed_targets(bed_bytes)

    raw = gzip.decompress(bam_bytes)
    if raw[:4] != b"BAM\x01":
        raise ValueError("invalid_bam_magic")

    pos = 4
    l_text = struct.unpack_from("<I", raw, pos)[0]
    pos += 4 + l_text
    n_ref = struct.unpack_from("<I", raw, pos)[0]
    pos += 4

    ref_names: list[str] = []
    ref_name_to_id: dict[str, int] = {}
    for ref_idx in range(n_ref):
        l_name = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        name_raw = raw[pos : pos + l_name]
        assert name_raw[-1] == 0
        name = name_raw[:-1].decode("utf-8")
        pos += l_name + 4  # skip l_ref
        ref_names.append(name)
        ref_name_to_id.setdefault(name, ref_idx)

    # Check chromMismatchPolicy
    any_exact = any(t[0] in ref_name_to_id for t in targets)
    if chrom_mismatch_policy == "reject" and targets and ref_names and not any_exact:
        bam_norms = {normalize_chrom(r) for r in ref_names}
        for t in targets:
            if normalize_chrom(t[0]) in bam_norms:
                raise ValueError("chrom_naming_mismatch")

    # Direct per-base arrays (deliberately independent of Rust's diff-array + interval tree).
    per_target_arrays: list[list[int]] = [[0] * (t[2] - t[1]) for t in targets]
    targets_by_ref: dict[int, list[int]] = {}
    for idx, t in enumerate(targets):
        if t[0] in ref_name_to_id:
            targets_by_ref.setdefault(ref_name_to_id[t[0]], []).append(idx)

    while pos < len(raw):
        block_size = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        rec = raw[pos : pos + block_size]
        pos += block_size
        (
            ref_id,
            rec_pos,
            l_read_name,
            mapq,
            _bin,
            n_cigar_op,
            flag,
            l_seq,
            _next_ref_id,
            _next_pos,
            _tlen,
        ) = struct.unpack_from("<iiBBHHHIiii", rec, 0)

        if (flag & 0x4) or ref_id < 0 or rec_pos < 0:
            continue
        if primary_only and (flag & 0xF00):
            continue
        if min_mapq > 0 and (mapq == 255 or mapq < min_mapq):
            continue

        off = 32 + l_read_name
        cigar_words = list(struct.unpack_from(f"<{n_cigar_op}I", rec, off))
        off += n_cigar_op * 4 + (l_seq + 1) // 2 + l_seq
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

        t_indices = targets_by_ref.get(ref_id)
        if not t_indices:
            continue

        cur = rec_pos
        for word in cigar_words:
            op = word & 0xF
            length = word >> 4
            if length == 0:
                continue
            if op in (0, 7, 8) or (op == 2 and count_deletions):
                seg_start = cur
                seg_end = cur + length
                for ti in t_indices:
                    _, ts, te, _ = targets[ti]
                    a = max(seg_start, ts)
                    b = min(seg_end, te)
                    if a < b:
                        arr = per_target_arrays[ti]
                        for p in range(a - ts, b - ts):
                            arr[p] += 1
                cur = seg_end
            elif op in (2, 3):
                cur += length
            # I (1), S (4), H (5), P (6): do not advance reference

    if require_bgzf_eof and not bgzf_eof_present:
        raise ValueError("missing_bgzf_eof")

    total_target_bases = sum(t[2] - t[1] for t in targets)
    global_total_base_depth = 0
    global_thr_counts = {k: 0 for k in thresholds}
    out_targets: list[dict[str, Any]] = []

    for idx, (chrom, start, end, name) in enumerate(targets):
        arr = per_target_arrays[idx]
        length = end - start
        t_sum = sum(arr)
        t_min = min(arr)
        t_max = max(arr)
        t_bases_at_least: dict[str, int] = {}
        for k in thresholds:
            cnt = sum(1 for d in arr if d >= k)
            t_bases_at_least[str(k)] = cnt
            global_thr_counts[k] += cnt
        global_total_base_depth += t_sum
        out_targets.append(
            {
                "basesAtLeast": t_bases_at_least,
                "chrom": chrom,
                "end": end,
                "length": length,
                "maxDepth": t_max,
                "meanDepth": format_fixed6_ratio(t_sum, length),
                "minDepth": t_min,
                "name": name,
                "start": start,
                "totalBaseDepth": t_sum,
            }
        )

    out_thresholds = [
        {
            "basesAtLeast": global_thr_counts[k],
            "depth": k,
            "fractionAtLeast": format_fixed6_ratio(global_thr_counts[k], total_target_bases),
        }
        for k in thresholds
    ]

    return {
        "bgzfEofPresent": bgzf_eof_present,
        "meanDepth": format_fixed6_ratio(global_total_base_depth, total_target_bases)
        if targets
        else None,
        "targetCount": len(targets),
        "targets": out_targets,
        "thresholds": out_thresholds,
        "totalBaseDepth": global_total_base_depth,
        "totalTargetBases": total_target_bases,
    }


def bgzf_block(raw: bytes) -> bytes:
    comp = zlib.compressobj(6, zlib.DEFLATED, -15)
    cdata = comp.compress(raw) + comp.flush()
    crc = zlib.crc32(raw) & 0xFFFFFFFF
    isize = len(raw) & 0xFFFFFFFF
    bsize = 18 + len(cdata) + 8 - 1
    header = (
        bytes([0x1F, 0x8B, 0x08, 0x04, 0, 0, 0, 0, 0, 0xFF, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00])
        + struct.pack("<H", bsize)
    )
    return header + cdata + struct.pack("<II", crc, isize)


def build_bam(
    refs: list[tuple[str, int]],
    records: list[tuple[str, int, int, int, int, list[tuple[int, str]], str, bytes]],
    with_eof: bool = True,
) -> bytes:
    op_map = {"M": 0, "I": 1, "D": 2, "N": 3, "S": 4, "H": 5, "P": 6, "=": 7, "X": 8}
    table = {ch: i for i, ch in enumerate("=ACMGRSVTWYHKDBN")}

    sam_lines = ["@HD\tVN:1.6\tSO:coordinate"]
    for name, length in refs:
        sam_lines.append(f"@SQ\tSN:{name}\tLN:{length}")
    sam_header = ("\n".join(sam_lines) + "\n").encode("ascii")

    raw = bytearray(b"BAM\x01")
    raw += struct.pack("<I", len(sam_header)) + sam_header
    raw += struct.pack("<I", len(refs))
    for name, length in refs:
        nb = name.encode("ascii") + b"\x00"
        raw += struct.pack("<I", len(nb)) + nb + struct.pack("<I", length)

    for qname, flag, ref_id, rpos, mapq, cigar, seq, aux in records:
        qname_b = qname.encode("ascii") + b"\x00"
        cigar_b = b"".join(struct.pack("<I", (length << 4) | op_map[op]) for length, op in cigar)
        seq_b = bytearray((len(seq) + 1) // 2)
        for idx, ch in enumerate(seq):
            nib = table[ch]
            if idx % 2 == 0:
                seq_b[idx // 2] |= nib << 4
            else:
                seq_b[idx // 2] |= nib
        qual_b = bytes([30] * len(seq))
        body = (
            struct.pack(
                "<iiBBHHHIiii",
                ref_id,
                rpos,
                len(qname_b),
                mapq,
                4680,
                len(cigar),
                flag,
                len(seq),
                -1,
                -1,
                0,
            )
            + qname_b
            + cigar_b
            + bytes(seq_b)
            + qual_b
            + aux
        )
        raw += struct.pack("<I", len(body)) + body

    out = bgzf_block(bytes(raw))
    if with_eof:
        out += BGZF_EOF_BLOCK
    return out


def run_cli(bam_path: Path, bed_path: Path, config: dict[str, Any]) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        [
            str(CLI_BIN),
            "run",
            "moonwater.bam-depth",
            "--config",
            canonical_json(config),
            "--input-port",
            f"alignments={bam_path}",
            "--input-port",
            f"targets={bed_path}",
        ],
        capture_output=True,
        check=False,
    )


def run_standalone(
    bam_path: Path,
    bed_path: Path,
    config: dict[str, Any],
) -> subprocess.CompletedProcess[bytes]:
    args = [str(STANDALONE_BIN), "-a", str(bam_path), "-t", str(bed_path)]
    if config.get("minMapq", 0) != 0:
        args += ["--min-mapq", str(config["minMapq"])]
    if not config.get("primaryOnly", True):
        args.append("--include-non-primary")
    if config.get("countDeletions", False):
        args.append("--count-deletions")
    if "depthThresholds" in config:
        args += ["--depth-thresholds", ",".join(str(x) for x in config["depthThresholds"])]
    if "chromMismatchPolicy" in config:
        args += ["--chrom-mismatch", config["chromMismatchPolicy"]]
    if config.get("requireBgzfEof", False):
        args.append("--require-bgzf-eof")
    return subprocess.run(args, capture_output=True, check=False)


def run_wasm_batch(cases: list[dict[str, Any]]) -> list[dict[str, Any]]:
    node_script = r"""
const fs = require('node:fs');
const wasmPath = process.argv[1];
const cases = JSON.parse(fs.readFileSync(0, 'utf8'));

function encodeV2(namedInputs) {
  const entries = Object.entries(namedInputs).map(([name, b64]) => ({
    name,
    nameBytes: Buffer.from(name, 'utf8'),
    dataBytes: Buffer.from(b64, 'base64'),
  }));
  entries.sort((a, b) => Buffer.compare(a.nameBytes, b.nameBytes));
  let total = 4;
  for (const e of entries) total += 4 + e.nameBytes.length + 4 + e.dataBytes.length;
  const out = Buffer.allocUnsafe(total);
  let off = 0;
  out.writeUInt32LE(entries.length, off); off += 4;
  for (const e of entries) {
    out.writeUInt32LE(e.nameBytes.length, off); off += 4;
    e.nameBytes.copy(out, off); off += e.nameBytes.length;
    out.writeUInt32LE(e.dataBytes.length, off); off += 4;
    e.dataBytes.copy(out, off); off += e.dataBytes.length;
  }
  return out;
}

(async () => {
  const wasmBytes = fs.readFileSync(wasmPath);
  const mod = await WebAssembly.compile(wasmBytes);
  const imports = WebAssembly.Module.imports(mod);
  if (imports.length !== 0) {
    throw new Error(`Expected 0 WASM host imports, got ${imports.length}: ${JSON.stringify(imports)}`);
  }
  const instance = await WebAssembly.instantiate(mod, {});
  const ex = instance.exports;
  if (ex.mw_abi_version() !== 2) {
    throw new Error(`Expected mw_abi_version === 2, got ${ex.mw_abi_version()}`);
  }
  const results = [];
  for (const c of cases) {
    const env = encodeV2(c.inputs);
    const cfg = Buffer.from(c.configJson, 'utf8');
    const inPtr = ex.mw_alloc(env.length);
    const cfgPtr = ex.mw_alloc(cfg.length);
    if (env.length > 0) new Uint8Array(ex.memory.buffer, inPtr, env.length).set(env);
    if (cfg.length > 0) new Uint8Array(ex.memory.buffer, cfgPtr, cfg.length).set(cfg);
    const status = ex.mw_execute(inPtr, env.length, cfgPtr, cfg.length);
    const outLen = ex.mw_output_len();
    const out = outLen > 0
      ? Buffer.from(new Uint8Array(ex.memory.buffer, ex.mw_output_ptr(), outLen)).toString('utf8')
      : '';
    if (cfg.length > 0) ex.mw_dealloc(cfgPtr, cfg.length);
    if (env.length > 0) ex.mw_dealloc(inPtr, env.length);
    results.push({ status, output: out });
  }
  process.stdout.write(JSON.stringify({ wasmBytes: wasmBytes.length, results }));
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"""
    import base64

    payload = [
        {
            "inputs": {
                k: base64.b64encode(v).decode("ascii") for k, v in c["inputs"].items()
            },
            "configJson": canonical_json(c["config"]),
        }
        for c in cases
    ]
    proc = subprocess.run(
        ["node", "-e", node_script, str(WASM_PATH)],
        input=json.dumps(payload).encode("utf-8"),
        capture_output=True,
        check=True,
    )
    return json.loads(proc.stdout.decode("utf-8"))


def check_samtools_depth(
    samtools: str,
    bam_path: Path,
    bed_path: Path,
    expected_summary: dict[str, Any],
    *,
    primary_only: bool = True,
    count_deletions: bool = False,
    min_mapq: int = 0,
    label: str = "",
) -> None:
    cmd = [samtools, "depth", "-aa", "-b", str(bed_path)]
    if primary_only:
        cmd += ["-G", "0xF04"]
    else:
        # Remove default SECONDARY|QCFAIL|DUP (0x700) so only UNMAP (0x4) is excluded.
        cmd += ["-g", "0x700"]
    if count_deletions:
        cmd.append("-J")
    if min_mapq > 0:
        cmd += ["-Q", str(min_mapq)]
    cmd.append(str(bam_path))

    out = subprocess.check_output(cmd, text=True)
    # Build (chrom, 0-based pos) -> depth map from samtools depth output.
    pos_depth: dict[tuple[str, int], int] = {}
    for line in out.splitlines():
        if not line:
            continue
        chrom, pos1, depth_s = line.split("\t")
        pos_depth[(chrom, int(pos1) - 1)] = int(depth_s)

    thresholds = [t["depth"] for t in expected_summary["thresholds"]]
    for target in expected_summary["targets"]:
        chrom = target["chrom"]
        start = target["start"]
        end = target["end"]
        depths = [pos_depth.get((chrom, p), 0) for p in range(start, end)]
        assert sum(depths) == target["totalBaseDepth"], (
            f"{label} samtools mismatch on {chrom}:{start}-{end} totalBaseDepth: "
            f"samtools={sum(depths)} vs moonwater={target['totalBaseDepth']}"
        )
        assert min(depths) == target["minDepth"], (
            f"{label} samtools mismatch on {chrom}:{start}-{end} minDepth"
        )
        assert max(depths) == target["maxDepth"], (
            f"{label} samtools mismatch on {chrom}:{start}-{end} maxDepth"
        )
        for k in thresholds:
            cnt = sum(1 for d in depths if d >= k)
            assert cnt == target["basesAtLeast"][str(k)], (
                f"{label} samtools mismatch on {chrom}:{start}-{end} basesAtLeast[{k}]"
            )


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify moonwater.bam-depth v0.1.0")
    parser.add_argument(
        "--require-samtools",
        action="store_true",
        help="Fail if `samtools` is not installed on PATH.",
    )
    parser.add_argument(
        "--require-refs",
        action="store_true",
        help="Fail if required reference tools are not installed on PATH (also via MOONWATER_REQUIRE_REFS=1).",
    )
    parser.add_argument(
        "--write-goldens",
        action="store_true",
        help="Write canonical golden fixtures from the independent Python oracle.",
    )
    args = parser.parse_args()
    require_samtools = args.require_samtools or args.require_refs or os.environ.get("MOONWATER_REQUIRE_REFS") == "1"
    if require_samtools and shutil.which("samtools") is None:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs / --require-samtools)", file=sys.stderr)
        return 1

    sample_bam = (FIXTURES / "sample.bam").read_bytes()
    targets_bed = (FIXTURES / "targets.bed").read_bytes()
    targets_no_chr_bed = (FIXTURES / "targets-no-chr.bed").read_bytes()
    empty_bed = (FIXTURES / "empty.bed").read_bytes()

    expected_default = oracle_bam_depth(sample_bam, targets_bed, DEFAULT_CONFIG)
    expected_del = oracle_bam_depth(
        sample_bam, targets_bed, {**DEFAULT_CONFIG, "countDeletions": True}
    )
    expected_empty = oracle_bam_depth(sample_bam, empty_bed, DEFAULT_CONFIG)

    if args.write_goldens:
        (FIXTURES / "expected-default.json").write_text(
            canonical_json(expected_default) + "\n", encoding="utf-8"
        )
        (FIXTURES / "expected-with-deletions.json").write_text(
            canonical_json(expected_del) + "\n", encoding="utf-8"
        )
        (FIXTURES / "expected-empty.json").write_text(
            canonical_json(expected_empty) + "\n", encoding="utf-8"
        )
        print("Wrote canonical golden fixtures from independent Python oracle.")
        return 0

    # 1. Verify golden files match independent Python oracle byte-for-byte.
    for fname, obj in [
        ("expected-default.json", expected_default),
        ("expected-with-deletions.json", expected_del),
        ("expected-empty.json", expected_empty),
    ]:
        disk = (FIXTURES / fname).read_text(encoding="utf-8")
        want = canonical_json(obj) + "\n"
        assert disk == want, f"Golden mismatch in {fname}:\ndisk={disk}\nwant={want}"
    print("PASS [1/5] Independent Python oracle matches all golden JSON fixtures byte-for-byte.")

    # 2. Verify live samtools depth 1.19.2 parity (if installed, or required).
    samtools = shutil.which("samtools")
    if samtools is None:
        if args.require_samtools:
            print("FAIL: --require-samtools set but `samtools` not found on PATH.", file=sys.stderr)
            return 1
        print("SKIP [2/5] `samtools` not found on PATH (pass --require-samtools to enforce).")
    else:
        ver_line = subprocess.check_output(
            [samtools, "--version"], text=True, errors="replace"
        ).splitlines()[0]
        check_samtools_depth(
            samtools,
            FIXTURES / "sample.bam",
            FIXTURES / "targets.bed",
            expected_default,
            primary_only=True,
            count_deletions=False,
            min_mapq=0,
            label="default",
        )
        check_samtools_depth(
            samtools,
            FIXTURES / "sample.bam",
            FIXTURES / "targets.bed",
            expected_del,
            primary_only=True,
            count_deletions=True,
            min_mapq=0,
            label="countDeletions=true",
        )
        expected_non_primary = oracle_bam_depth(
            sample_bam, targets_bed, {**DEFAULT_CONFIG, "primaryOnly": False}
        )
        check_samtools_depth(
            samtools,
            FIXTURES / "sample.bam",
            FIXTURES / "targets.bed",
            expected_non_primary,
            primary_only=False,
            count_deletions=False,
            min_mapq=0,
            label="primaryOnly=false",
        )
        # Also verify minMapq=20 on a BAM without unavailable mapq=255 against samtools depth -Q 20.
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            mq_bam = build_bam(
                [("chr1", 500)],
                [
                    ("r_hi", 0x0, 0, 10, 60, [(10, "M")], "A" * 10, b""),
                    ("r_lo", 0x0, 0, 10, 19, [(10, "M")], "G" * 10, b""),
                    ("r_del", 0x0, 0, 10, 40, [(3, "M"), (2, "D"), (5, "M")], "T" * 8, b""),
                    ("r_eq", 0x0, 0, 12, 20, [(8, "M")], "C" * 8, b""),
                ],
            )
            mq_bed = b"chr1\t10\t20\tex1\nchr1\t50\t60\tex2\n"
            mq_bam_p = td_path / "mq.bam"
            mq_bed_p = td_path / "mq.bed"
            mq_bam_p.write_bytes(mq_bam)
            mq_bed_p.write_bytes(mq_bed)
            mq_exp = oracle_bam_depth(
                mq_bam, mq_bed, {**DEFAULT_CONFIG, "minMapq": 20, "depthThresholds": [0, 1, 2, 3]}
            )
            check_samtools_depth(
                samtools,
                mq_bam_p,
                mq_bed_p,
                mq_exp,
                primary_only=True,
                count_deletions=False,
                min_mapq=20,
                label="minMapq=20",
            )
        print(f"PASS [2/5] Live {ver_line} depth parity verified (default, -J countDeletions, primaryOnly=false, -Q 20).")

    # 3. Verify native unified CLI and standalone CLI across fixtures, configs, CG:B,I, and randomized trials.
    assert CLI_BIN.exists(), f"Missing unified CLI binary at {CLI_BIN} (run cargo build first)"
    assert STANDALONE_BIN.exists(), f"Missing standalone binary at {STANDALONE_BIN}"

    matrix = [
        ("default", FIXTURES / "sample.bam", FIXTURES / "targets.bed", DEFAULT_CONFIG),
        ("countDeletions", FIXTURES / "sample.bam", FIXTURES / "targets.bed", {**DEFAULT_CONFIG, "countDeletions": True}),
        ("primaryOnly=false", FIXTURES / "sample.bam", FIXTURES / "targets.bed", {**DEFAULT_CONFIG, "primaryOnly": False}),
        ("minMapq=20", FIXTURES / "sample.bam", FIXTURES / "targets.bed", {**DEFAULT_CONFIG, "minMapq": 20}),
        ("customThresholds", FIXTURES / "sample.bam", FIXTURES / "targets.bed", {**DEFAULT_CONFIG, "depthThresholds": [0, 1, 5, 10]}),
        ("emptyBed", FIXTURES / "sample.bam", FIXTURES / "empty.bed", DEFAULT_CONFIG),
        ("ignoreMismatch", FIXTURES / "sample.bam", FIXTURES / "targets-no-chr.bed", {**DEFAULT_CONFIG, "chromMismatchPolicy": "ignore"}),
    ]

    for label, bam_p, bed_p, cfg in matrix:
        want = canonical_json(oracle_bam_depth(bam_p.read_bytes(), bed_p.read_bytes(), cfg)) + "\n"
        r_cli = run_cli(bam_p, bed_p, cfg)
        assert r_cli.returncode == 0, f"CLI failed ({label}): {r_cli.stderr.decode()}"
        assert r_cli.stdout.decode("utf-8") == want, f"CLI mismatch ({label})"

        r_bin = run_standalone(bam_p, bed_p, cfg)
        assert r_bin.returncode == 0, f"Standalone failed ({label}): {r_bin.stderr.decode()}"
        assert r_bin.stdout.decode("utf-8") == want, f"Standalone mismatch ({label})"

    # Error checks: chrom_naming_mismatch (exit 2, 0 stdout bytes)
    mm = run_cli(FIXTURES / "sample.bam", FIXTURES / "targets-no-chr.bed", DEFAULT_CONFIG)
    assert mm.returncode == 2 and mm.stdout == b"", f"Expected mismatch exit 2 + 0 stdout: {mm}"
    assert json.loads(mm.stderr.decode("utf-8"))["kind"] == "chrom_naming_mismatch"

    # Synthetic CG:B,I long-CIGAR + randomized trials
    rng = random.Random(20261210)
    with tempfile.TemporaryDirectory() as td:
        td_path = Path(td)
        # CG:B,I record: sentinel 10S12N + CG:B,I [5M, 2D, 5M]
        cg_words = [((5 << 4) | 0), ((2 << 4) | 2), ((5 << 4) | 0)]
        cg_aux = b"CG" + b"B" + b"I" + struct.pack("<I", len(cg_words)) + struct.pack(f"<{len(cg_words)}I", *cg_words)
        cg_bam = build_bam(
            [("chr1", 500)],
            [("long_cigar_read", 0x0, 0, 20, 60, [(10, "S"), (12, "N")], "A" * 10, cg_aux)],
        )
        cg_bed = b"chr1\t18\t35\tcg_target\n"
        (td_path / "cg.bam").write_bytes(cg_bam)
        (td_path / "cg.bed").write_bytes(cg_bed)
        for cd in (False, True):
            cfg = {**DEFAULT_CONFIG, "countDeletions": cd, "depthThresholds": [1, 2]}
            want = canonical_json(oracle_bam_depth(cg_bam, cg_bed, cfg)) + "\n"
            res = run_cli(td_path / "cg.bam", td_path / "cg.bed", cfg)
            assert res.returncode == 0 and res.stdout.decode("utf-8") == want

        # 12 deterministic randomized trials (overlapping targets, mixed CIGAR ops, flags, MAPQs)
        for trial in range(12):
            refs = [("chr1", 400), ("chr2", 300), ("chrX", 200)]
            recs = []
            for r_idx in range(35):
                rid = rng.randrange(len(refs))
                rpos = rng.randrange(0, 180)
                flag = rng.choice([0x0, 0x0, 0x0, 0x10, 0x100, 0x200, 0x400, 0x800, 0x4])
                mapq = rng.choice([0, 5, 19, 20, 60, 255])
                cigar = []
                qlen = 0
                for _ in range(rng.randint(1, 5)):
                    op = rng.choice(["M", "=", "X", "D", "N", "I", "S"])
                    ln = rng.randint(1, 6)
                    cigar.append((ln, op))
                    if op in ("M", "=", "X", "I", "S"):
                        qlen += ln
                recs.append((f"t{trial}_r{r_idx}", flag, rid, rpos, mapq, cigar, "A" * qlen, b""))
            recs.sort(key=lambda x: (x[2], x[3]))
            tbam = build_bam(refs, recs, with_eof=(trial % 2 == 0))
            bed_lines = []
            for t_idx in range(rng.randint(1, 8)):
                ch = rng.choice(["chr1", "chr2", "chrX"])
                st = rng.randrange(0, 170)
                en = st + rng.randint(1, 30)
                if t_idx % 2 == 0:
                    bed_lines.append(f"{ch}\t{st}\t{en}\treg_{t_idx}\n")
                else:
                    bed_lines.append(f"{ch}\t{st}\t{en}\n")
            tbed = "".join(bed_lines).encode("utf-8")
            bp = td_path / f"t{trial}.bam"
            tp = td_path / f"t{trial}.bed"
            bp.write_bytes(tbam)
            tp.write_bytes(tbed)
            cfg = {
                "chromMismatchPolicy": "reject",
                "countDeletions": bool(trial % 2),
                "depthThresholds": [0, 1, 2, 5],
                "minMapq": rng.choice([0, 10, 20]),
                "primaryOnly": bool((trial // 2) % 2),
                "requireBgzfEof": False,
            }
            want = canonical_json(oracle_bam_depth(tbam, tbed, cfg)) + "\n"
            res = run_cli(bp, tp, cfg)
            assert res.returncode == 0, f"trial {trial} failed: {res.stderr.decode()}"
            assert res.stdout.decode("utf-8") == want, f"trial {trial} mismatch"

    print("PASS [3/5] Native unified CLI & standalone CLI match oracle across all fixtures, CG:B,I, and 12 randomized trials.")

    # 4. Verify WASM moonwater-abi-v2 byte-for-byte parity (if WASM artifact is built).
    if not WASM_PATH.exists():
        print(f"FAIL: missing WASM artifact at {WASM_PATH} (run scripts/ci/rust.sh wasm first)", file=sys.stderr)
        return 1

    wasm_cases = [
        {"inputs": {"alignments": sample_bam, "targets": targets_bed}, "config": DEFAULT_CONFIG, "want_status": 0, "want_body": canonical_json(expected_default)},
        {"inputs": {"alignments": sample_bam, "targets": targets_bed}, "config": {**DEFAULT_CONFIG, "countDeletions": True}, "want_status": 0, "want_body": canonical_json(expected_del)},
        {"inputs": {"alignments": sample_bam, "targets": empty_bed}, "config": DEFAULT_CONFIG, "want_status": 0, "want_body": canonical_json(expected_empty)},
        {"inputs": {"alignments": sample_bam, "targets": targets_no_chr_bed}, "config": DEFAULT_CONFIG, "want_status": 2, "want_kind": "chrom_naming_mismatch"},
        {"inputs": {"alignments": sample_bam, "targets": targets_bed}, "config": {**DEFAULT_CONFIG, "depthThresholds": [10, 1]}, "want_status": 3, "want_kind": "invalid_config"},
    ]
    wasm_res = run_wasm_batch(wasm_cases)
    for idx, (case, got) in enumerate(zip(wasm_cases, wasm_res["results"])):
        assert got["status"] == case["want_status"], f"WASM case {idx} status {got['status']} != {case['want_status']}"
        if case["want_status"] == 0:
            assert got["output"] == case["want_body"], f"WASM case {idx} body mismatch"
        else:
            err_obj = json.loads(got["output"])
            assert err_obj["kind"] == case["want_kind"], f"WASM case {idx} kind {err_obj}"
    print(f"PASS [4/5] WASM moonwater-abi-v2 ({wasm_res['wasmBytes']} B, 0 host imports) matches native & oracle byte-for-byte.")

    # 5. Verify execution limit fail-closed exits (exit 4).
    lim_bam = subprocess.run(
        [
            str(CLI_BIN),
            "run",
            "moonwater.bam-depth",
            "--config",
            "{}",
            "--max-decompressed-bytes",
            "32",
            "--input-port",
            f"alignments={FIXTURES / 'sample.bam'}",
            "--input-port",
            f"targets={FIXTURES / 'targets.bed'}",
        ],
        capture_output=True,
        check=False,
    )
    assert lim_bam.returncode == 4 and lim_bam.stdout == b""
    assert json.loads(lim_bam.stderr.decode("utf-8"))["kind"] == "decompressed_too_large"

    lim_bases = subprocess.run(
        [
            str(STANDALONE_BIN),
            "-a",
            str(FIXTURES / "sample.bam"),
            "-t",
            str(FIXTURES / "targets.bed"),
            "--max-total-target-bases",
            "10",
        ],
        capture_output=True,
        check=False,
    )
    assert lim_bases.returncode == 4 and lim_bases.stdout == b""
    print("PASS [5/5] Execution-limit fail-closed guards (decompressed_too_large & target_bases_too_large) verified.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
