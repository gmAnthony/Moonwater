#!/usr/bin/env python3
"""Independent pure-Python reference verifier for `moonwater.bed-sample` v0.1.0.

Independently implements bit-for-bit `SplitMix64`, Lemire's unbiased 128-bit
multiply-high rejection `next_bounded`, Algorithm R reservoir sampling,
canonical input-order sorting, and Fisher-Yates shuffling according to
`specs/tools/bed-sample-v1.md`.

Verifies byte-for-byte identity across four independent execution surfaces:
  1. Independent pure-Python reference oracle
  2. Standalone `moonwater-bed-sample` native CLI
  3. Unified `moonwater run moonwater.bed-sample` CLI
  4. Compiled `moonwater_bed_sample_wasm.wasm` (`moonwater-abi-v1`, 0 host imports)
"""

from __future__ import annotations

import base64
import json
import random
import subprocess
import sys
import tempfile
from pathlib import Path

MASK64 = (1 << 64) - 1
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


class SplitMix64:
    """Exact 64-bit SplitMix64 PRNG + Lemire unbiased u128 rejection (`specs/tools/bed-sample-v1.md` §4)."""

    def __init__(self, seed: int) -> None:
        self.state = seed & MASK64

    def next_u64(self) -> int:
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK64
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK64
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK64
        return (z ^ (z >> 31)) & MASK64

    def next_bounded(self, bound: int) -> int:
        assert bound > 0
        x = self.next_u64()
        m = x * bound
        low = m & MASK64
        if low < bound:
            t = ((-bound) & MASK64) % bound
            while low < t:
                x = self.next_u64()
                m = x * bound
                low = m & MASK64
        return m >> 64


def parse_bed_lines(data: bytes) -> list[bytes]:
    if any(data.startswith(sig) for sig in COMPRESSED_SIGS):
        raise ValueError("compressed_input")
    records: list[bytes] = []
    for raw_line in data.splitlines():
        if not raw_line:
            continue
        if (
            raw_line.startswith(b"#")
            or raw_line.startswith(b"track ")
            or raw_line.startswith(b"track\t")
            or raw_line.startswith(b"browser ")
            or raw_line.startswith(b"browser\t")
        ):
            continue
        fields = raw_line.split(b"\t")
        if len(fields) < 3:
            raise ValueError("too_few_fields")
        chrom, start_raw, end_raw = fields[0], fields[1], fields[2]
        if not chrom or any(b < 0x21 or b > 0x7E for b in chrom):
            raise ValueError("invalid_chrom")
        if not start_raw or not all(48 <= b <= 57 for b in start_raw):
            raise ValueError("invalid_start")
        if not end_raw or not all(48 <= b <= 57 for b in end_raw):
            raise ValueError("invalid_end")
        start = int(start_raw.decode("ascii"))
        end = int(end_raw.decode("ascii"))
        if start >= end:
            raise ValueError("empty_or_inverted_interval")
        records.append(raw_line)
    return records


def reference_bed_sample(
    data: bytes,
    sample_size: int,
    seed: int,
    order: str = "input",
    when_fewer: str = "keep_all",
) -> bytes:
    records = parse_bed_lines(data)
    rng = SplitMix64(seed)
    reservoir: list[tuple[int, bytes]] = []

    for i, line in enumerate(records):
        if sample_size == 0:
            continue
        if i < sample_size:
            reservoir.append((i, line))
        else:
            j = rng.next_bounded(i + 1)
            if j < sample_size:
                reservoir[j] = (i, line)

    if when_fewer == "reject" and len(records) < sample_size:
        raise ValueError("insufficient_records")

    reservoir.sort(key=lambda pair: pair[0])

    if order == "shuffled" and len(reservoir) > 1:
        for idx in range(len(reservoir) - 1, 0, -1):
            swap_idx = rng.next_bounded(idx + 1)
            reservoir[idx], reservoir[swap_idx] = reservoir[swap_idx], reservoir[idx]

    return b"".join(line + b"\n" for _, line in reservoir)


def run_wasm_batch(wasm_path: Path, cases: list[tuple[bytes, str]]) -> list[tuple[int, bytes]]:
    payload = [
        {
            "input_b64": base64.b64encode(inp).decode("ascii"),
            "config_json": cfg,
        }
        for inp, cfg in cases
    ]
    proc = subprocess.run(
        ["node", "-e", NODE_WASM_RUNNER, str(wasm_path)],
        input=json.dumps(payload).encode("utf-8"),
        capture_output=True,
        check=True,
    )
    decoded = json.loads(proc.stdout.decode("utf-8"))
    return [(int(item["status"]), base64.b64decode(item["output_b64"])) for item in decoded]


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    standalone_bin = root / "target" / "debug" / "moonwater-bed-sample"
    cli_bin = root / "target" / "debug" / "moonwater"
    wasm_path = (
        root
        / "target"
        / "wasm32-unknown-unknown"
        / "release"
        / "moonwater_bed_sample_wasm.wasm"
    )

    if not standalone_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-bed-sample"], cwd=root, check=True)
    if not cli_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=root, check=True)
    if not wasm_path.exists():
        subprocess.run(
            [
                "cargo",
                "build",
                "-p",
                "moonwater-bed-sample-wasm",
                "--release",
                "--config",
                'profile.release.opt-level="z"',
                "--target",
                "wasm32-unknown-unknown",
            ],
            cwd=root,
            check=True,
        )

    fx = root / "crates" / "bed-sample" / "fixtures"
    probes = (fx / "probes.bed").read_bytes()
    empty = (fx / "empty.bed").read_bytes()
    malformed = (fx / "malformed.bed").read_bytes()

    fixture_cases: list[tuple[str, bytes, int, int, str, str, bytes | None]] = [
        (
            "probes input-order (k=4, seed=42)",
            probes,
            4,
            42,
            "input",
            "keep_all",
            (fx / "expected-input-order.bed").read_bytes(),
        ),
        (
            "probes shuffled (k=4, seed=42)",
            probes,
            4,
            42,
            "shuffled",
            "keep_all",
            (fx / "expected-shuffled.bed").read_bytes(),
        ),
        (
            "probes keep-all (k=20, seed=42)",
            probes,
            20,
            42,
            "input",
            "keep_all",
            (fx / "expected-keep-all.bed").read_bytes(),
        ),
        (
            "probes sampleSize=0 (seed=42)",
            probes,
            0,
            42,
            "input",
            "keep_all",
            b"",
        ),
        (
            "empty sampleSize=0 whenFewer=reject",
            empty,
            0,
            42,
            "input",
            "reject",
            b"",
        ),
        (
            "empty sampleSize=5 whenFewer=keep_all",
            empty,
            5,
            42,
            "shuffled",
            "keep_all",
            b"",
        ),
    ]

    wasm_ok_cases: list[tuple[bytes, str]] = []
    wasm_ok_expected: list[tuple[str, bytes]] = []

    for label, payload, sample_size, seed, order, when_fewer, golden in fixture_cases:
        ref = reference_bed_sample(payload, sample_size, seed, order, when_fewer)
        if golden is not None and ref != golden:
            print(
                f"FAIL golden mismatch for {label}:\n  ref={ref!r}\n  golden={golden!r}",
                file=sys.stderr,
            )
            return 1

        cfg_json = json.dumps(
            {
                "order": order,
                "sampleSize": sample_size,
                "seed": seed,
                "whenFewer": when_fewer,
            },
            separators=(",", ":"),
        )
        sa = subprocess.run(
            [
                str(standalone_bin),
                "--sample-size",
                str(sample_size),
                "--seed",
                str(seed),
                "--order",
                order,
                "--when-fewer",
                when_fewer,
            ],
            input=payload,
            capture_output=True,
            check=True,
        )
        if sa.stdout != ref:
            print(
                f"FAIL standalone {label}:\n  expected={ref!r}\n  observed={sa.stdout!r}",
                file=sys.stderr,
            )
            return 1

        cli = subprocess.run(
            [str(cli_bin), "run", "moonwater.bed-sample", "--config", cfg_json],
            input=payload,
            capture_output=True,
            check=True,
        )
        if cli.stdout != ref:
            print(
                f"FAIL moonwater CLI {label}:\n  expected={ref!r}\n  observed={cli.stdout!r}",
                file=sys.stderr,
            )
            return 1

        wasm_ok_cases.append((payload, cfg_json))
        wasm_ok_expected.append((label, ref))
        print(f"PASS bed-sample {label}: {len(ref)}B")

    # Seeded randomized trials across input/shuffled, sampleSize=0, <N, ==N, >N, CRLF, BED3..BED6+
    rng = random.Random(20261210)
    chroms = ["chr1", "chr2", "chr7", "chr17", "chrX", "chrM"]
    calls = ["GAIN", "LOSS", "NEUTRAL", "HOMDEL", "LOH"]

    with tempfile.TemporaryDirectory() as tmp_str:
        tmp = Path(tmp_str)
        for trial in range(30):
            n = rng.choice([0, 1, 2, 5, 10, 25, 60])
            sep = "\r\n" if trial % 3 == 0 else "\n"
            lines = ["# randomized trial", f"track name=trial_{trial}", ""]
            for idx in range(n):
                c = rng.choice(chroms)
                s = rng.randrange(0, 100_000)
                e = s + rng.randrange(1, 5_000)
                if idx % 3 == 0:
                    lines.append(f"{c}\t{s}\t{e}")
                else:
                    call = rng.choice(calls)
                    strand = rng.choice(["+", "-", "."])
                    lines.append(f"{c}\t{s}\t{e}\t{call}\tP{trial:02d}_{idx:03d}\t{strand}")
            payload = (sep.join(lines) + sep).encode("ascii")
            in_file = tmp / f"trial_{trial}.bed"
            in_file.write_bytes(payload)

            sample_size = rng.choice([0, 1, max(0, n // 2), n, n + 5])
            seed = rng.choice([0, 1, 42, (1 << 53) - 1, rng.randrange(0, (1 << 53) - 1)])
            order = rng.choice(["input", "shuffled"])
            when_fewer = "reject" if (sample_size <= n and trial % 2 == 0) else "keep_all"

            ref = reference_bed_sample(payload, sample_size, seed, order, when_fewer)
            cfg_json = json.dumps(
                {
                    "order": order,
                    "sampleSize": sample_size,
                    "seed": seed,
                    "whenFewer": when_fewer,
                },
                separators=(",", ":"),
            )

            sa = subprocess.run(
                [
                    str(standalone_bin),
                    "--sample-size",
                    str(sample_size),
                    "--seed",
                    str(seed),
                    "--order",
                    order,
                    "--when-fewer",
                    when_fewer,
                    str(in_file),
                ],
                capture_output=True,
                check=True,
            )
            assert sa.stdout == ref, f"standalone mismatch on trial {trial}"

            cli = subprocess.run(
                [
                    str(cli_bin),
                    "run",
                    "moonwater.bed-sample",
                    "--config",
                    cfg_json,
                    "--input",
                    str(in_file),
                ],
                capture_output=True,
                check=True,
            )
            assert cli.stdout == ref, f"CLI mismatch on trial {trial}"

            wasm_ok_cases.append((payload, cfg_json))
            wasm_ok_expected.append((f"trial_{trial}", ref))

    # Execute all fixture + randomized cases through WASM moonwater-abi-v1 in one Node call.
    wasm_ok_results = run_wasm_batch(wasm_path, wasm_ok_cases)
    for (label, expected), (status, observed) in zip(wasm_ok_expected, wasm_ok_results, strict=True):
        if status != 0 or observed != expected:
            print(
                f"FAIL WASM {label}: status={status}, expected={expected!r}, observed={observed!r}",
                file=sys.stderr,
            )
            return 1

    # Fail-closed error cases across standalone CLI, unified CLI, and WASM.
    err_cases: list[tuple[str, bytes, str, int, list[str], str]] = [
        (
            "insufficient_records",
            probes,
            '{"order":"input","sampleSize":20,"seed":42,"whenFewer":"reject"}',
            2,
            ["--sample-size", "20", "--seed", "42", "--when-fewer", "reject"],
            "insufficient_records",
        ),
        (
            "malformed_even_when_sample_size_0",
            malformed,
            '{"order":"input","sampleSize":0,"seed":42,"whenFewer":"keep_all"}',
            2,
            ["--sample-size", "0", "--seed", "42"],
            "empty_or_inverted_interval",
        ),
        (
            "compressed_input",
            b"\x1f\x8b\x08\x00\x00\x00",
            '{"order":"input","sampleSize":2,"seed":42,"whenFewer":"keep_all"}',
            2,
            ["--sample-size", "2", "--seed", "42"],
            "compressed_input",
        ),
        (
            "missing_seed_config",
            probes,
            '{"sampleSize":4}',
            3,
            ["--sample-size", "4"],
            "invalid_config",
        ),
        (
            "negative_sample_size",
            probes,
            '{"sampleSize":-1,"seed":42}',
            3,
            ["--sample-size", "-1", "--seed", "42"],
            "invalid_config",
        ),
        (
            "unknown_config_key",
            probes,
            '{"sampleSize":4,"seed":42,"extra":true}',
            3,
            ["--sample-size", "4", "--seed", "42", "--bogus"],
            "invalid_config",
        ),
    ]

    wasm_err_results = run_wasm_batch(
        wasm_path, [(payload, cfg) for _, payload, cfg, _, _, _ in err_cases]
    )
    for (label, payload, cfg, expected_rc, sa_args, expected_kind), (
        wasm_status,
        wasm_out,
    ) in zip(err_cases, wasm_err_results, strict=True):
        sa = subprocess.run([str(standalone_bin), *sa_args], input=payload, capture_output=True)
        if sa.returncode != expected_rc or sa.stdout != b"":
            print(
                f"FAIL standalone error {label}: expected rc={expected_rc} + empty stdout, got rc={sa.returncode} stdout={sa.stdout!r}",
                file=sys.stderr,
            )
            return 1

        cli = subprocess.run(
            [str(cli_bin), "run", "moonwater.bed-sample", "--config", cfg],
            input=payload,
            capture_output=True,
        )
        if cli.returncode != expected_rc or cli.stdout != b"":
            print(
                f"FAIL CLI error {label}: expected rc={expected_rc} + empty stdout, got rc={cli.returncode} stdout={cli.stdout!r}",
                file=sys.stderr,
            )
            return 1
        cli_err = json.loads(cli.stderr.decode("utf-8"))
        if cli_err.get("kind") != expected_kind:
            print(
                f"FAIL CLI error kind {label}: expected {expected_kind!r}, got {cli_err!r}",
                file=sys.stderr,
            )
            return 1

        if wasm_status != expected_rc:
            print(
                f"FAIL WASM error {label}: expected status={expected_rc}, got {wasm_status}",
                file=sys.stderr,
            )
            return 1
        wasm_err = json.loads(wasm_out.decode("utf-8"))
        if wasm_err.get("kind") != expected_kind:
            print(
                f"FAIL WASM error kind {label}: expected {expected_kind!r}, got {wasm_err!r}",
                file=sys.stderr,
            )
            return 1
        print(f"PASS bed-sample fail-closed {label} (exit/status {expected_rc}, kind={expected_kind})")

    print(
        f"PASS bed-sample: {len(fixture_cases)} fixtures + 30 randomized trials + "
        f"{len(err_cases)} fail-closed error checks verified byte-for-byte across Python, standalone CLI, unified CLI, and WASM."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
