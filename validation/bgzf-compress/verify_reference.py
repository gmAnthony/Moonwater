#!/usr/bin/env python3
"""Independent stdlib-only reference oracle for moonwater.bgzf-compress.

Verifies:
  1. Independent SAMv1 §4.1 BGZF block framing (ID1/ID2/CM/FLG/MTIME/XFL/OS/XLEN/
     SI1/SI2/SLEN/BSIZE, BSIZE + 1 == block_len <= 65536, per-block CRC32 & ISIZE,
     canonical trailing 28-byte EOF block) and deterministic RFC 1952 gzip framing.
  2. Exact round-trip decompression across empty, small fixtures, multi-block (>150 KiB),
     and high-entropy incompressible (>150 KiB) payloads for both "bgzf" and "gzip"
     at compression levels 0, 1, 6, and 9.
  3. Live compatibility with system `bgzip` (`bgzip -t`, `bgzip -dc`), system `gzip`
     (`gzip -t`, `gzip -dc`), and `moonwater run moonwater.gzip-decompress`.
  4. Native CLI vs. WebAssembly (`moonwater-abi-v1`, 0 host imports) byte-for-byte
     identity across all test cases.
"""

from __future__ import annotations

import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "bgzf-compress" / "fixtures"
WASM_PATH = (
    REPO_ROOT
    / "target"
    / "wasm32-unknown-unknown"
    / "release"
    / "moonwater_bgzf_compress_wasm.wasm"
)

BGZF_EOF_BLOCK = bytes(
    [
        0x1F, 0x8B, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF,
        0x06, 0x00, 0x42, 0x43, 0x02, 0x00, 0x1B, 0x00, 0x03, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]
)
EMPTY_GZIP_MEMBER = bytes(
    [
        0x1F, 0x8B, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF,
        0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]
)


def splitmix64_bytes(seed: int, length: int) -> bytes:
    """Deterministic high-entropy pseudo-random bytes."""
    mask = (1 << 64) - 1
    state = seed & mask
    out = bytearray()
    while len(out) < length:
        state = (state + 0x9E3779B97F4A7C15) & mask
        z = state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & mask
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & mask
        z = (z ^ (z >> 31)) & mask
        out.extend(struct.pack("<Q", z))
    return bytes(out[:length])


def verify_bgzf_framing(blob: bytes, expected_plain: bytes, label: str) -> int:
    """Independently parse every SAMv1 §4.1 BGZF block and return block count."""
    if len(blob) < 28:
        raise AssertionError(f"{label}: BGZF shorter than 28-byte EOF block ({len(blob)} B)")
    if not blob.endswith(BGZF_EOF_BLOCK):
        raise AssertionError(f"{label}: BGZF does not end with canonical 28-byte EOF block")

    offset = 0
    blocks = 0
    recovered = bytearray()
    while offset < len(blob):
        if offset + 18 > len(blob):
            raise AssertionError(f"{label}: truncated BGZF header at {offset}")
        id1, id2, cm, flg, mtime, xfl, os_byte, xlen, si1, si2, slen, bsize = struct.unpack_from(
            "<BBBBIBBHBBHH", blob, offset
        )
        if (id1, id2, cm, flg) != (0x1F, 0x8B, 0x08, 0x04):
            raise AssertionError(f"{label}: bad RFC 1952 prefix {(id1, id2, cm, flg)} at {offset}")
        if (mtime, xfl, os_byte) != (0, 0, 255):
            raise AssertionError(
                f"{label}: non-deterministic header (mtime={mtime}, xfl={xfl}, os={os_byte})"
            )
        if (xlen, si1, si2, slen) != (6, ord("B"), ord("C"), 2):
            raise AssertionError(f"{label}: bad BC subfield {(xlen, si1, si2, slen)} at {offset}")

        block_len = bsize + 1
        if block_len < 26 or block_len > 65536:
            raise AssertionError(f"{label}: block_len {block_len} outside [26, 65536]")
        if offset + block_len > len(blob):
            raise AssertionError(f"{label}: block extends past EOF at {offset}")

        cdata = blob[offset + 18 : offset + block_len - 8]
        crc_expected, isize_expected = struct.unpack_from("<II", blob, offset + block_len - 8)
        plain = zlib.decompress(cdata, -zlib.MAX_WBITS)
        if len(plain) != isize_expected:
            raise AssertionError(
                f"{label}: block {blocks} ISIZE mismatch ({len(plain)} != {isize_expected})"
            )
        crc_actual = zlib.crc32(plain) & 0xFFFFFFFF
        if crc_actual != crc_expected:
            raise AssertionError(
                f"{label}: block {blocks} CRC32 mismatch ({crc_actual:#x} != {crc_expected:#x})"
            )
        recovered.extend(plain)
        offset += block_len
        blocks += 1

    if bytes(recovered) != expected_plain:
        raise AssertionError(f"{label}: recovered BGZF payload differs from original input")
    return blocks


def verify_gzip_framing(blob: bytes, expected_plain: bytes, label: str) -> None:
    """Independently verify deterministic single-member RFC 1952 gzip framing."""
    if len(blob) < 20:
        raise AssertionError(f"{label}: gzip shorter than 20 B ({len(blob)} B)")
    if len(expected_plain) == 0 and blob != EMPTY_GZIP_MEMBER:
        raise AssertionError(f"{label}: empty gzip did not match canonical 20-byte empty member")

    id1, id2, cm, flg, mtime, xfl, os_byte = struct.unpack_from("<BBBBIBB", blob, 0)
    if (id1, id2, cm, flg, mtime, xfl, os_byte) != (0x1F, 0x8B, 0x08, 0x00, 0, 0, 255):
        raise AssertionError(
            f"{label}: non-deterministic gzip header {(id1, id2, cm, flg, mtime, xfl, os_byte)}"
        )

    cdata = blob[10:-8]
    crc_expected, isize_expected = struct.unpack_from("<II", blob, len(blob) - 8)
    plain = zlib.decompress(cdata, -zlib.MAX_WBITS)
    if plain != expected_plain:
        raise AssertionError(f"{label}: recovered gzip payload differs from original input")
    crc_actual = zlib.crc32(plain) & 0xFFFFFFFF
    if crc_actual != crc_expected:
        raise AssertionError(f"{label}: gzip CRC32 mismatch ({crc_actual:#x} != {crc_expected:#x})")
    if (len(plain) & 0xFFFFFFFF) != isize_expected:
        raise AssertionError(
            f"{label}: gzip ISIZE mismatch ({len(plain) & 0xFFFFFFFF} != {isize_expected})"
        )


def run_wasm(wasm_path: Path, payload: bytes, config: dict[str, object]) -> bytes:
    """Invoke moonwater-abi-v1 WASM module in Node with zero host imports."""
    node_script = """
const fs = require('node:fs');
const [wasmPath, inPath, cfgJson, outPath] = process.argv.slice(1);
(async () => {
  const wasm = fs.readFileSync(wasmPath);
  const mod = await WebAssembly.compile(wasm);
  const imports = WebAssembly.Module.imports(mod);
  if (imports.length !== 0) {
    throw new Error(`expected 0 WASM host imports, got ${imports.length}`);
  }
  const instance = await WebAssembly.instantiate(mod, {});
  const ex = instance.exports;
  if (ex.mw_abi_version() !== 1) {
    throw new Error(`unexpected mw_abi_version ${ex.mw_abi_version()}`);
  }
  const input = fs.readFileSync(inPath);
  const cfg = Buffer.from(cfgJson, 'utf8');
  const inPtr = ex.mw_alloc(input.length);
  const cfgPtr = ex.mw_alloc(cfg.length);
  if (input.length > 0) new Uint8Array(ex.memory.buffer, inPtr, input.length).set(input);
  if (cfg.length > 0) new Uint8Array(ex.memory.buffer, cfgPtr, cfg.length).set(cfg);
  const status = ex.mw_execute(inPtr, input.length, cfgPtr, cfg.length);
  const outLen = ex.mw_output_len();
  const out = outLen > 0
    ? Buffer.from(new Uint8Array(ex.memory.buffer, ex.mw_output_ptr(), outLen))
    : Buffer.alloc(0);
  if (cfg.length > 0) ex.mw_dealloc(cfgPtr, cfg.length);
  if (input.length > 0) ex.mw_dealloc(inPtr, input.length);
  if (status !== 0) {
    throw new Error(`WASM returned status ${status}: ${out.toString('utf8')}`);
  }
  fs.writeFileSync(outPath, out);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"""
    with tempfile.TemporaryDirectory() as tmp:
        in_path = Path(tmp) / "in.bin"
        out_path = Path(tmp) / "out.bin"
        in_path.write_bytes(payload)
        subprocess.run(
            ["node", "-e", node_script, str(wasm_path), str(in_path), json.dumps(config), str(out_path)],
            check=True,
        )
        return out_path.read_bytes()


def main() -> int:
    require_bgzip = (
        "--require-bgzip" in sys.argv[1:]
        or "--require-refs" in sys.argv[1:]
        or os.environ.get("MOONWATER_REQUIRE_REFS") == "1"
    )
    if require_bgzip and (shutil.which("bgzip") is None or shutil.which("gzip") is None):
        print("ERROR: bgzip/gzip not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs / --require-bgzip)", file=sys.stderr)
        return 1
    # Build native binaries + WASM module cleanly.
    subprocess.run(
        [
            "cargo",
            "build",
            "--quiet",
            "--locked",
            "-p",
            "moonwater-bgzf-compress",
            "-p",
            "moonwater-cli",
        ],
        cwd=REPO_ROOT,
        check=True,
    )
    if not WASM_PATH.is_file():
        subprocess.run(
            [
                "cargo",
                "build",
                "--quiet",
                "--locked",
                "--release",
                "--config",
                'profile.release.opt-level="z"',
                "--target",
                "wasm32-unknown-unknown",
                "-p",
                "moonwater-bgzf-compress-wasm",
            ],
            cwd=REPO_ROOT,
            check=True,
        )

    require_bgzip = "--require-bgzip" in sys.argv[1:]
    bgzf_bin = REPO_ROOT / "target" / "debug" / "moonwater-bgzf-compress"
    moonwater_bin = REPO_ROOT / "target" / "debug" / "moonwater"
    sys_bgzip = shutil.which("bgzip")
    sys_gzip = shutil.which("gzip")
    if not sys_gzip:
        print("FAIL: system gzip is required for live verification", file=sys.stderr)
        return 1
    if not sys_bgzip:
        if require_bgzip:
            print("FAIL: --require-bgzip set but bgzip not found on PATH", file=sys.stderr)
            return 1
        print(
            "NOTE: system bgzip not found on PATH; running independent Python SAMv1 §4.1 "
            "BGZF framing oracle + system gzip + moonwater.gzip-decompress + WASM parity."
        )

    # 1. Verify golden fixtures match standalone CLI, unified CLI, and WASM byte-for-byte.
    for in_name, exp_name, fmt, level in [
        ("sample.fa", "expected-sample-fa.bgz", "bgzf", 6),
        ("sample.bed", "expected-sample-bed.gz", "gzip", 6),
        ("empty.txt", "expected-empty.bgz", "bgzf", 6),
    ]:
        plain = (FIXTURES / in_name).read_bytes()
        expected = (FIXTURES / exp_name).read_bytes()
        cfg = {"format": fmt, "compressionLevel": level}
        cli_out = subprocess.run(
            [str(bgzf_bin), "--format", fmt, "--compression-level", str(level)],
            input=plain,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=True,
        ).stdout
        mw_out = subprocess.run(
            [str(moonwater_bin), "run", "moonwater.bgzf-compress", "--config", json.dumps(cfg)],
            input=plain,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=True,
        ).stdout
        wasm_out = run_wasm(WASM_PATH, plain, cfg)
        if not (cli_out == mw_out == wasm_out == expected):
            print(f"FAIL golden mismatch for {in_name} ({fmt} L{level})", file=sys.stderr)
            return 1
        print(f"PASS golden {in_name} -> {exp_name} ({len(plain)} B -> {len(expected)} B, native==CLI==WASM)")

    # 2. Comprehensive matrix: empty, small, multi-block (>150 KiB), incompressible (>150 KiB).
    multi_block_text = (b">seq_001\nACGTACGTNNTTGGCCAA\n+\nIIIIIIIIIIIIIIIIII\n" * 4000)[:160_000]
    incompressible = splitmix64_bytes(0xC0FFEE_1234_5678, 160_000)

    cases = [
        ("empty", b""),
        ("small_fasta", (FIXTURES / "sample.fa").read_bytes()),
        ("multi_block_160k", multi_block_text),
        ("incompressible_160k", incompressible),
    ]

    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        for name, payload in cases:
            for fmt in ("bgzf", "gzip"):
                for level in (0, 1, 6, 9):
                    label = f"{name}/{fmt}/L{level}"
                    cfg = {"format": fmt, "compressionLevel": level}

                    # Run native standalone CLI (1T and 4T parity).
                    native_out = subprocess.run(
                        [str(bgzf_bin), "--format", fmt, "--compression-level", str(level), "--threads", "1"],
                        input=payload,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        check=True,
                    ).stdout
                    native_4t = subprocess.run(
                        [str(bgzf_bin), "--format", fmt, "--compression-level", str(level), "--threads", "4"],
                        input=payload,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        check=True,
                    ).stdout
                    if native_4t != native_out:
                        raise AssertionError(
                            f"{label}: standalone --threads 4 ({len(native_4t)} B) != --threads 1 ({len(native_out)} B)"
                        )
                    mw_4t = subprocess.run(
                        [
                            str(moonwater_bin),
                            "run",
                            "moonwater.bgzf-compress",
                            "--config",
                            json.dumps(cfg),
                            "--threads",
                            "4",
                        ],
                        input=payload,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        check=True,
                    ).stdout
                    if mw_4t != native_out:
                        raise AssertionError(
                            f"{label}: moonwater run --threads 4 ({len(mw_4t)} B) != --threads 1 ({len(native_out)} B)"
                        )

                    # Independent Python framing + CRC32 + ISIZE + EOF verification.
                    if fmt == "bgzf":
                        n_blocks = verify_bgzf_framing(native_out, payload, label)
                    else:
                        verify_gzip_framing(native_out, payload, label)
                        n_blocks = 1

                    # Live system gzip -t and gzip -dc verification (works for both bgzf & gzip).
                    out_file = tmp_dir / f"{name}.{fmt}.L{level}.gz"
                    out_file.write_bytes(native_out)
                    subprocess.run([sys_gzip, "-t", str(out_file)], check=True)
                    gzip_dec = subprocess.run(
                        [sys_gzip, "-dc", str(out_file)],
                        stdout=subprocess.PIPE,
                        check=True,
                    ).stdout
                    if gzip_dec != payload:
                        raise AssertionError(f"{label}: system gzip -dc mismatch")

                    # Live system bgzip -t and bgzip -dc verification for BGZF outputs (when installed).
                    if fmt == "bgzf" and sys_bgzip:
                        subprocess.run([sys_bgzip, "-t", str(out_file)], check=True)
                        bgzip_dec = subprocess.run(
                            [sys_bgzip, "-dc", str(out_file)],
                            stdout=subprocess.PIPE,
                            check=True,
                        ).stdout
                        if bgzip_dec != payload:
                            raise AssertionError(f"{label}: system bgzip -dc mismatch")

                    # Round-trip through moonwater.gzip-decompress.
                    mw_dec = subprocess.run(
                        [str(moonwater_bin), "run", "moonwater.gzip-decompress", "--config", "{}"],
                        input=native_out,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        check=True,
                    ).stdout
                    if mw_dec != payload:
                        raise AssertionError(f"{label}: moonwater.gzip-decompress mismatch")

                    # Byte-for-byte Native == WASM determinism check.
                    wasm_out = run_wasm(WASM_PATH, payload, cfg)
                    if wasm_out != native_out:
                        raise AssertionError(
                            f"{label}: WASM output ({len(wasm_out)} B) != native ({len(native_out)} B)"
                        )

                    ref_note = "live bgzip/gzip & moonwater verified" if (fmt == "bgzf" and sys_bgzip) else "live gzip & moonwater verified"
                    print(
                        f"PASS {label}: {len(payload)} B -> {len(native_out)} B "
                        f"({n_blocks} member(s), 1T==4T==WASM, {ref_note})"
                    )

    # 3. Verify invalid config fails with exit code 3 (level > 9 and threads == 0).
    for bad_args, desc in [
        (["--compression-level", "10"], "--compression-level 10"),
        (["--threads", "0"], "--threads 0"),
    ]:
        bad = subprocess.run(
            [str(bgzf_bin), *bad_args],
            input=b"ACGT",
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        if bad.returncode != 3:
            print(f"FAIL invalid {desc}: expected exit 3, got {bad.returncode}", file=sys.stderr)
            return 1
        print(f"PASS invalid {desc} rejected (exit 3)")
    print(f"WASM artifact size: {WASM_PATH.stat().st_size} bytes (0 host imports)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
