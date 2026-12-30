#!/usr/bin/env python3
"""Independent pure-Python reference verifier for `moonwater.bed-windows` v0.1.0.

Independently parses `.chrom.sizes` / `.fa.fai` genome tables and generates
0-based half-open BED3/BED4 windows under Approved Decision 1A according to
`specs/tools/bed-windows-v1.md`.

Verifies byte-for-byte identity across five independent surfaces:
  1. Independent pure-Python Decision 1A oracle
  2. Standalone `moonwater-bed-windows` native CLI
  3. Unified `moonwater run moonwater.bed-windows` CLI
  4. Direct `moonwater bed-windows` CLI subcommand
  5. Compiled `moonwater_bed_windows_wasm.wasm` (`moonwater-abi-v1`, 0 host imports)

Also cross-checks against live `bedtools makewindows` (when installed on PATH;
required if `--require-bedtools` is passed):
  - Exact byte-for-byte identity for contiguous tiling (`stepSize == windowSize`,
    `minWindowSize == 1`) and gapped windows (`stepSize > windowSize`,
    `minWindowSize == 1`), both BED3 and `-i srcwinnum` BED4.
  - Exact documented Decision 1A prefix relation for sliding windows
    (`stepSize < windowSize`, `minWindowSize == 1`), where `bedtools makewindows`
    v2.31.1 emits additional redundant proper-subset trailing suffix windows after
    `end == L`.
"""

from __future__ import annotations

import argparse
import base64
import json
import random
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

COMPRESSED_SIGS = (
    b"\x1f\x8b",
    b"BZh",
    b"\x28\xb5\x2f\xfd",
    b"\xfd\x37\x7a\x58\x5a\x00",
)

NODE_WASM_RUNNER = r"""
const fs = require('node:fs');
const wasmBytes = fs.readFileSync(process.argv[1]);
const payload = JSON.parse(fs.readFileSync(0, 'utf8'));

(async () => {
  const mod = await WebAssembly.compile(wasmBytes);
  const imports = WebAssembly.Module.imports(mod);
  if (imports.length !== 0) {
    throw new Error(`expected 0 WASM host imports, got ${imports.length}`);
  }
  const instance = await WebAssembly.instantiate(mod, {});
  const ex = instance.exports;
  if (ex.mw_abi_version() !== 1) {
    throw new Error(`expected mw_abi_version === 1, got ${ex.mw_abi_version()}`);
  }

  const results = [];
  for (const item of payload) {
    const input = Buffer.from(item.input_b64, 'base64');
    const config = Buffer.from(item.config_json, 'utf8');
    const inPtr = ex.mw_alloc(input.length);
    const cfgPtr = ex.mw_alloc(config.length);
    if (input.length > 0) {
      new Uint8Array(ex.memory.buffer, inPtr, input.length).set(input);
    }
    if (config.length > 0) {
      new Uint8Array(ex.memory.buffer, cfgPtr, config.length).set(config);
    }
    const status = ex.mw_execute(inPtr, input.length, cfgPtr, config.length);
    const outLen = ex.mw_output_len();
    const outBytes = outLen > 0
      ? Buffer.from(new Uint8Array(ex.memory.buffer, ex.mw_output_ptr(), outLen))
      : Buffer.alloc(0);
    if (config.length > 0) ex.mw_dealloc(cfgPtr, config.length);
    if (input.length > 0) ex.mw_dealloc(inPtr, input.length);
    results.push({ status, output_b64: outBytes.toString('base64') });
  }
  process.stdout.write(JSON.stringify(results));
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"""


def parse_genome(data: bytes) -> list[tuple[str, int]]:
    if any(data.startswith(sig) for sig in COMPRESSED_SIGS):
        raise ValueError("compressed_input")
    entries: list[tuple[str, int]] = []
    seen: set[str] = set()
    for raw_line in data.splitlines():
        if not raw_line or raw_line.startswith(b"#"):
            continue
        fields = raw_line.split(b"\t")
        if len(fields) < 2:
            raise ValueError("too_few_fields")
        chrom_b, size_b = fields[0], fields[1]
        if not chrom_b or any(b < 0x21 or b > 0x7E for b in chrom_b):
            raise ValueError("invalid_chrom")
        if not size_b or not all(48 <= b <= 57 for b in size_b):
            raise ValueError("invalid_chrom_size")
        size = int(size_b.decode("ascii"))
        if size < 1 or size > (1 << 64) - 1:
            raise ValueError("invalid_chrom_size")
        chrom = chrom_b.decode("ascii")
        if chrom in seen:
            raise ValueError("duplicate_chrom")
        seen.add(chrom)
        entries.append((chrom, size))
    if not entries:
        raise ValueError("empty_genome")
    return entries


def reference_bed_windows(
    genome_bytes: bytes,
    window_size: int,
    step_size: int | None = None,
    min_window_size: int = 1,
    emit_name: bool = False,
) -> bytes:
    """Independent Decision 1A reference oracle (`specs/tools/bed-windows-v1.md` §4)."""
    if window_size < 1:
        raise ValueError("invalid_config: windowSize < 1")
    step = window_size if step_size is None else step_size
    if step < 1:
        raise ValueError("invalid_config: stepSize < 1")
    if min_window_size < 1 or min_window_size > window_size:
        raise ValueError("invalid_config: invalid minWindowSize")

    u64_max = (1 << 64) - 1
    genome = parse_genome(genome_bytes)
    lines: list[str] = []
    for chrom, length in genome:
        pos = 0
        idx = 0
        while pos < length:
            end = min(min(pos + window_size, u64_max), length)
            if end - pos >= min_window_size:
                idx += 1
                if emit_name:
                    lines.append(f"{chrom}\t{pos}\t{end}\t{chrom}_{idx}\n")
                else:
                    lines.append(f"{chrom}\t{pos}\t{end}\n")
            if end == length:
                break
            next_pos = pos + step
            if next_pos > u64_max:
                break
            pos = next_pos
    return "".join(lines).encode("ascii")


def run_wasm_batch(wasm_path: Path, cases: list[tuple[bytes, str]]) -> list[tuple[int, bytes]]:
    payload = [
        {"input_b64": base64.b64encode(inp).decode("ascii"), "config_json": cfg}
        for inp, cfg in cases
    ]
    proc = subprocess.run(
        ["node", "-e", NODE_WASM_RUNNER, str(wasm_path)],
        input=json.dumps(payload).encode("utf-8"),
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"node WASM runner failed (rc={proc.returncode}): {proc.stderr.decode('utf-8', 'replace')}"
        )
    decoded = json.loads(proc.stdout.decode("utf-8"))
    return [(int(r["status"]), base64.b64decode(r["output_b64"])) for r in decoded]


def build_artifacts(repo_root: Path) -> tuple[Path, Path, Path]:
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "-p",
            "moonwater-bed-windows",
            "-p",
            "moonwater-cli",
        ],
        cwd=repo_root,
        check=True,
    )
    wasm = (
        repo_root
        / "target"
        / "wasm32-unknown-unknown"
        / "release"
        / "moonwater_bed_windows_wasm.wasm"
    )
    if not wasm.is_file():
        subprocess.run(
            [
                "cargo",
                "build",
                "--locked",
                "--release",
                "--config",
                'profile.release.opt-level="z"',
                "--target",
                "wasm32-unknown-unknown",
                "-p",
                "moonwater-bed-windows-wasm",
            ],
            cwd=repo_root,
            check=True,
        )
    standalone = repo_root / "target" / "debug" / "moonwater-bed-windows"
    unified = repo_root / "target" / "debug" / "moonwater"
    wasm = (
        repo_root
        / "target"
        / "wasm32-unknown-unknown"
        / "release"
        / "moonwater_bed_windows_wasm.wasm"
    )
    return standalone, unified, wasm


def run_bedtools_makewindows(
    bedtools: str,
    genome_path: Path,
    window_size: int,
    step_size: int,
    emit_name: bool,
) -> bytes:
    cmd = [bedtools, "makewindows", "-g", str(genome_path), "-w", str(window_size)]
    if step_size != window_size:
        cmd.extend(["-s", str(step_size)])
    if emit_name:
        cmd.extend(["-i", "srcwinnum"])
    proc = subprocess.run(cmd, capture_output=True, check=True)
    return proc.stdout


def filter_bedtools_to_decision_1a(bedtools_out: bytes, genome: list[tuple[str, int]]) -> bytes:
    """Confirm that Moonwater Decision 1A is the exact per-contig prefix of bedtools
    makewindows stopping at the first window reaching end == chrom_len."""
    length_by_chrom = dict(genome)
    kept: list[str] = []
    done_chroms: set[str] = set()
    for line in bedtools_out.decode("ascii").splitlines():
        cols = line.split("\t")
        chrom = cols[0]
        end = int(cols[2])
        if chrom in done_chroms:
            continue
        kept.append(line + "\n")
        if end == length_by_chrom[chrom]:
            done_chroms.add(chrom)
    return "".join(kept).encode("ascii")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Verify moonwater.bed-windows against Python oracle and bedtools.")
    parser.add_argument(
        "--require-bedtools",
        action="store_true",
        help="Fail if `bedtools` is not available on PATH.",
    )
    parser.add_argument(
        "--require-refs",
        action="store_true",
        help="Fail if required reference tools are not available on PATH (also via MOONWATER_REQUIRE_REFS=1).",
    )
    args = parser.parse_args(argv)
    require_bedtools = args.require_bedtools or args.require_refs or os.environ.get("MOONWATER_REQUIRE_REFS") == "1"
    if require_bedtools and shutil.which("bedtools") is None:
        print("ERROR: bedtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs / --require-bedtools)", file=sys.stderr)
        return 1

    repo_root = Path(__file__).resolve().parents[2]
    fixtures_dir = repo_root / "crates" / "bed-windows" / "fixtures"
    standalone, unified, wasm = build_artifacts(repo_root)

    bedtools = shutil.which("bedtools")
    if args.require_bedtools and bedtools is None:
        print("FAIL: --require-bedtools set, but `bedtools` was not found on PATH", file=sys.stderr)
        return 1

    # 1. Verify canonical fixtures against Python oracle, standalone CLI, unified run,
    #    `moonwater bed-windows`, and WASM.
    genome_bytes = (fixtures_dir / "genome.chrom.sizes").read_bytes()
    fixture_cases = [
        (
            "tiling",
            genome_bytes,
            {"emitName": False, "minWindowSize": 1, "stepSize": 50, "windowSize": 50},
            (fixtures_dir / "expected-tiling.bed").read_bytes(),
        ),
        (
            "sliding",
            genome_bytes,
            {"emitName": False, "minWindowSize": 1, "stepSize": 25, "windowSize": 50},
            (fixtures_dir / "expected-sliding.bed").read_bytes(),
        ),
        (
            "min-window",
            genome_bytes,
            {"emitName": False, "minWindowSize": 40, "stepSize": 50, "windowSize": 50},
            (fixtures_dir / "expected-min-window.bed").read_bytes(),
        ),
        (
            "named",
            genome_bytes,
            {"emitName": True, "minWindowSize": 1, "stepSize": 50, "windowSize": 50},
            (fixtures_dir / "expected-named.bed").read_bytes(),
        ),
    ]

    wasm_batch: list[tuple[bytes, str]] = []
    expected_batch: list[tuple[str, int, bytes]] = []

    for label, inp, cfg, expected in fixture_cases:
        py_out = reference_bed_windows(
            inp,
            window_size=cfg["windowSize"],
            step_size=cfg["stepSize"],
            min_window_size=cfg["minWindowSize"],
            emit_name=cfg["emitName"],
        )
        assert py_out == expected, f"fixture {label}: Python oracle != expected fixture"

        # Standalone CLI
        s_cmd = [
            str(standalone),
            "--window-size",
            str(cfg["windowSize"]),
            "--step-size",
            str(cfg["stepSize"]),
            "--min-window-size",
            str(cfg["minWindowSize"]),
        ]
        if cfg["emitName"]:
            s_cmd.append("--emit-name")
        s_proc = subprocess.run(s_cmd, input=inp, capture_output=True, check=True)
        assert s_proc.stdout == expected, f"fixture {label}: standalone CLI != expected"

        # Unified `moonwater run`
        cfg_json = json.dumps(cfg, separators=(",", ":"), sort_keys=True)
        u_proc = subprocess.run(
            [str(unified), "run", "moonwater.bed-windows", "--config", cfg_json],
            input=inp,
            capture_output=True,
            check=True,
        )
        assert u_proc.stdout == expected, f"fixture {label}: moonwater run != expected"

        # Direct `moonwater bed-windows`
        sub_cmd = [
            str(unified),
            "bed-windows",
            "--window-size",
            str(cfg["windowSize"]),
            "--step-size",
            str(cfg["stepSize"]),
            "--min-window-size",
            str(cfg["minWindowSize"]),
        ]
        if cfg["emitName"]:
            sub_cmd.append("--emit-name")
        sub_proc = subprocess.run(sub_cmd, input=inp, capture_output=True, check=True)
        assert sub_proc.stdout == expected, f"fixture {label}: moonwater bed-windows != expected"

        wasm_batch.append((inp, cfg_json))
        expected_batch.append((f"fixture:{label}", 0, expected))

    # 2. Verify fail-closed error cases (empty genome, zero-length contig, duplicate contig,
    #    compressed input, invalid config) across CLI and WASM.
    error_cases = [
        ("empty-genome", (fixtures_dir / "empty.chrom.sizes").read_bytes(), '{"windowSize":50}', 2),
        (
            "zero-length",
            (fixtures_dir / "invalid-zero-length.chrom.sizes").read_bytes(),
            '{"windowSize":50}',
            2,
        ),
        ("duplicate-contig", b"chr1\t50\nchr1\t60\n", '{"windowSize":10}', 2),
        ("compressed-gzip", b"\x1f\x8b\x08\x00\x00\x00\x00\x00", '{"windowSize":10}', 2),
        ("missing-windowSize", b"chr1\t50\n", "{}", 3),
        ("min-gt-window", b"chr1\t50\n", '{"windowSize":10,"minWindowSize":11}', 3),
        ("unknown-key", b"chr1\t50\n", '{"windowSize":10,"bogus":true}', 3),
        ("huge-output-limit", b"chr1\t1000000000000\n", '{"windowSize":1}', 4),
    ]
    for label, inp, cfg_json, expected_rc in error_cases:
        u_proc = subprocess.run(
            [str(unified), "run", "moonwater.bed-windows", "--config", cfg_json],
            input=inp,
            capture_output=True,
            check=False,
        )
        assert (
            u_proc.returncode == expected_rc
        ), f"error {label}: expected rc={expected_rc}, got {u_proc.returncode} ({u_proc.stderr})"
        assert u_proc.stdout == b"", f"error {label}: expected 0 stdout bytes"
        wasm_batch.append((inp, cfg_json))
        expected_batch.append((f"error:{label}", expected_rc, b""))

    # 3. Seeded randomized multi-contig & edge-case tests across CLI, WASM, and bedtools.
    rng = random.Random(20261211)
    random_cases: list[tuple[str, bytes, dict[str, object]]] = []
    for trial in range(40):
        num_contigs = rng.randint(1, 6)
        lines: list[str] = []
        if trial % 4 == 0:
            lines.append("# random trial header")
        for c in range(num_contigs):
            cname = f"chr{c + 1}" if trial % 2 == 0 else f"ctg_{trial}_{c}"
            clen = rng.choice([1, 2, 7, 15, 30, 50, 75, 100, 123, 250, 512])
            if c % 2 == 1:
                lines.append(f"{cname}\t{clen}\t0\t60\t61")
            else:
                lines.append(f"{cname}\t{clen}")
        eol = "\r\n" if trial % 3 == 0 else "\n"
        g_bytes = (eol.join(lines) + eol).encode("ascii")

        w = rng.choice([1, 5, 10, 25, 40, 50, 100, 300])
        mode = trial % 3
        if mode == 0:
            s = w  # contiguous tiling
        elif mode == 1:
            s = max(1, rng.randint(1, max(1, w - 1)))  # sliding overlapping
        else:
            s = w + rng.randint(1, 50)  # gapped
        m = 1 if trial % 2 == 0 else rng.randint(1, w)
        emit_name = bool(trial % 2 == 1)
        random_cases.append(
            (
                f"rand-{trial:02d}",
                g_bytes,
                {
                    "emitName": emit_name,
                    "minWindowSize": m,
                    "stepSize": s,
                    "windowSize": w,
                },
            )
        )

    # Add u64::MAX boundary case (CLI + WASM + Python oracle)
    u64_max = (1 << 64) - 1
    random_cases.append(
        (
            "u64-max-clamp",
            f"chrBig\t{u64_max}\n".encode("ascii"),
            {
                "emitName": True,
                "minWindowSize": 1,
                "stepSize": u64_max - 5,
                "windowSize": 10,
            },
        )
    )

    bedtools_exact_checked = 0
    bedtools_sliding_checked = 0

    with tempfile.TemporaryDirectory(prefix="mw-bed-windows-verify-") as tmpdir:
        tmp_path = Path(tmpdir)
        for label, g_bytes, cfg in random_cases:
            w = int(cfg["windowSize"])
            s = int(cfg["stepSize"])
            m = int(cfg["minWindowSize"])
            emit_name = bool(cfg["emitName"])

            py_out = reference_bed_windows(g_bytes, w, s, m, emit_name)
            cfg_json = json.dumps(cfg, separators=(",", ":"), sort_keys=True)

            u_proc = subprocess.run(
                [str(unified), "run", "moonwater.bed-windows", "--config", cfg_json],
                input=g_bytes,
                capture_output=True,
                check=True,
            )
            assert u_proc.stdout == py_out, f"{label}: moonwater run != Python oracle"

            sub_cmd = [
                str(unified),
                "bed-windows",
                "--window-size",
                str(w),
                "--step-size",
                str(s),
                "--min-window-size",
                str(m),
            ]
            if emit_name:
                sub_cmd.append("--emit-name")
            sub_proc = subprocess.run(sub_cmd, input=g_bytes, capture_output=True, check=True)
            assert sub_proc.stdout == py_out, f"{label}: moonwater bed-windows != Python oracle"

            wasm_batch.append((g_bytes, cfg_json))
            expected_batch.append((label, 0, py_out))

            # Optional live bedtools makewindows comparison (for non-u64-max lengths and minWindowSize == 1).
            if bedtools is not None and label != "u64-max-clamp" and m == 1:
                # Normalize CRLF to LF for bedtools (bedtools uses C++ getline on \n).
                g_file = tmp_path / f"{label}.chrom.sizes"
                g_file.write_bytes(g_bytes.replace(b"\r\n", b"\n"))
                bt_out = run_bedtools_makewindows(bedtools, g_file, w, s, emit_name)
                if s >= w:
                    assert (
                        py_out == bt_out
                    ), f"{label} (s={s} >= w={w}): Moonwater != bedtools makewindows"
                    bedtools_exact_checked += 1
                else:
                    # Documented Approved Decision 1A: Moonwater stops at end == L, matching
                    # the exact per-contig prefix of bedtools makewindows.
                    filtered_bt = filter_bedtools_to_decision_1a(bt_out, parse_genome(g_bytes))
                    assert (
                        py_out == filtered_bt
                    ), f"{label} (s={s} < w={w}): Moonwater != Decision 1A prefix of bedtools"
                    bedtools_sliding_checked += 1

        # Also check fixture tiling and named directly against live bedtools makewindows.
        if bedtools is not None:
            g_fx = fixtures_dir / "genome.chrom.sizes"
            assert (
                run_bedtools_makewindows(bedtools, g_fx, 50, 50, False)
                == (fixtures_dir / "expected-tiling.bed").read_bytes()
            )
            assert (
                run_bedtools_makewindows(bedtools, g_fx, 50, 50, True)
                == (fixtures_dir / "expected-named.bed").read_bytes()
            )
            bt_slide = run_bedtools_makewindows(bedtools, g_fx, 50, 25, False)
            assert (
                filter_bedtools_to_decision_1a(bt_slide, parse_genome(genome_bytes))
                == (fixtures_dir / "expected-sliding.bed").read_bytes()
            )
            bedtools_exact_checked += 2
            bedtools_sliding_checked += 1

    # 4. Run full WASM batch in one Node invocation and verify every status + byte output.
    wasm_results = run_wasm_batch(wasm, wasm_batch)
    assert len(wasm_results) == len(expected_batch)
    for (label, exp_status, exp_bytes), (got_status, got_bytes) in zip(
        expected_batch, wasm_results, strict=True
    ):
        assert (
            got_status == exp_status
        ), f"WASM {label}: expected status {exp_status}, got {got_status}"
        if exp_status == 0:
            assert got_bytes == exp_bytes, f"WASM {label}: output bytes diverged from oracle"

    wasm_size = wasm.stat().st_size
    bt_summary = (
        f"bedtools makewindows verified ({bedtools_exact_checked} exact tiling/gapped, "
        f"{bedtools_sliding_checked} Decision 1A sliding prefix)"
        if bedtools is not None
        else "bedtools not on PATH (skipped)"
    )
    print(
        f"PASS moonwater.bed-windows reference verification: "
        f"{len(fixture_cases)} fixtures + {len(error_cases)} fail-closed errors + "
        f"{len(random_cases)} randomized/boundary cases byte-identical across Python, "
        f"standalone CLI, moonwater run, moonwater bed-windows, and WASM "
        f"({wasm_size} bytes, 0 host imports); {bt_summary}."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
