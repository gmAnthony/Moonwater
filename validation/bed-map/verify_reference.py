#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.bed-map` v0.1.0.

Independently parses plain-text BED3+ `targets` and BED3+/BED4+ `values` using
Python stdlib `decimal.Decimal` and `fractions.Fraction`, evaluates exact
half-open overlap aggregations (`count`, `sum`, `mean`, `median`, `min`, `max`,
`threshold_call`) with exact 6-decimal round-half-to-even formatting, and
cross-checks:
  - canonical repository fixtures and fail-closed error cases
  - seeded randomized multi-chromosome datasets (including negative values,
    scientific notation, exact midpoint/threshold ties, spanning intervals,
    book-ended boundaries, duplicate values, `valueColumn=5`, `dropEmpty`,
    custom `emptyValue`, and `chromMismatchPolicy`)
  - standalone `moonwater-bed-map` vs unified `moonwater run moonwater.bed-map`
  - native vs `wasm32-unknown-unknown` (`moonwater-abi-v2`, 0 host imports)
    byte-for-byte identity
  - live `/usr/bin/bedtools map` comparison on `count`, `sum`, `mean`,
    `median`, `min`, and `max` (when installed)
"""

from __future__ import annotations

import json
import random
import os
import shutil
import subprocess
import sys
import tempfile
from decimal import Decimal, InvalidOperation, ROUND_HALF_EVEN
from fractions import Fraction
from pathlib import Path

OPERATIONS = ("count", "sum", "mean", "median", "min", "max", "threshold_call")


def parse_bed_lines(data: bytes) -> list[tuple[str, int, int, bytes, list[bytes]]]:
    rows: list[tuple[str, int, int, bytes, list[bytes]]] = []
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
            raise ValueError(f"too few fields: {raw_line!r}")
        chrom = fields[0].decode("ascii")
        start = int(fields[1].decode("ascii"))
        end = int(fields[2].decode("ascii"))
        if start < 0 or start >= end:
            raise ValueError(f"invalid interval [{start}, {end})")
        rows.append((chrom, start, end, raw_line, fields))
    return rows


def parse_exact_fraction(token: bytes) -> Fraction:
    s = token.decode("ascii")
    if not s or s != s.strip():
        raise ValueError(f"invalid decimal token {s!r}")
    try:
        dec = Decimal(s)
    except InvalidOperation as exc:
        raise ValueError(f"invalid decimal {s!r}") from exc
    if not dec.is_finite():
        raise ValueError(f"non-finite decimal {s!r}")
    return Fraction(dec)


def format_fraction_fixed6(val: Fraction) -> str:
    neg = val < 0
    num = abs(val.numerator) * 1_000_000
    den = val.denominator
    q, r = divmod(num, den)
    if 2 * r > den or (2 * r == den and q % 2 == 1):
        q += 1
    whole, micro = divmod(q, 1_000_000)
    # Cross-check with high-precision Decimal for finite decimal fractions
    if den == 1:
        assert f"{whole}.{micro:06d}" == str(
            Decimal(abs(val.numerator)).quantize(
                Decimal("0.000001"), rounding=ROUND_HALF_EVEN
            )
        )
    if neg and q > 0:
        return f"-{whole}.{micro:06d}"
    return f"{whole}.{micro:06d}"


def reference_bed_map(
    targets_bytes: bytes,
    values_bytes: bytes,
    operation: str = "mean",
    value_column: int = 4,
    call_threshold: str = "0.5",
    empty_value: str = ".",
    drop_empty: bool = False,
) -> bytes:
    target_rows = parse_bed_lines(targets_bytes)
    value_rows = parse_bed_lines(values_bytes)
    thresh = parse_exact_fraction(call_threshold.encode("ascii"))

    values_by_chrom: dict[str, list[tuple[int, int, Fraction]]] = {}
    for chrom, start, end, _raw, fields in value_rows:
        if operation == "count":
            val = Fraction(0)
        else:
            if len(fields) < value_column:
                raise ValueError(f"missing column {value_column}")
            val = parse_exact_fraction(fields[value_column - 1])
        values_by_chrom.setdefault(chrom, []).append((start, end, val))

    out_lines: list[bytes] = []
    for chrom, t_start, t_end, raw_line, _fields in target_rows:
        hits = [
            val
            for v_start, v_end, val in values_by_chrom.get(chrom, ())
            if t_start < v_end and v_start < t_end
        ]
        if not hits:
            if drop_empty:
                continue
            agg = "0" if operation == "count" else empty_value
        elif operation == "count":
            agg = str(len(hits))
        elif operation == "sum":
            agg = format_fraction_fixed6(sum(hits, Fraction(0)))
        elif operation == "mean":
            agg = format_fraction_fixed6(sum(hits, Fraction(0)) / len(hits))
        elif operation == "median":
            ordered = sorted(hits)
            mid = len(ordered) // 2
            med = (
                ordered[mid]
                if len(ordered) % 2 == 1
                else (ordered[mid - 1] + ordered[mid]) / 2
            )
            agg = format_fraction_fixed6(med)
        elif operation == "min":
            agg = format_fraction_fixed6(min(hits))
        elif operation == "max":
            agg = format_fraction_fixed6(max(hits))
        elif operation == "threshold_call":
            mean_val = sum(hits, Fraction(0)) / len(hits)
            agg = "1" if mean_val >= thresh else "0"
        else:
            raise ValueError(f"unknown operation {operation}")

        out_lines.append(raw_line + b"\t" + agg.encode("utf-8") + b"\n")
    return b"".join(out_lines)


def run_wasm_abi_v2(
    wasm_path: Path, targets: bytes, values: bytes, config: dict[str, object]
) -> tuple[int, bytes]:
    node_script = """
const fs = require('node:fs');
const wasmPath = process.argv[1];
const targets = fs.readFileSync(process.argv[2]);
const values = fs.readFileSync(process.argv[3]);
const config = Buffer.from(process.argv[4], 'utf8');

function encodeV2(entries) {
  entries.sort((a, b) => Buffer.compare(a.name, b.name));
  let len = 4;
  for (const e of entries) len += 4 + e.name.length + 4 + e.data.length;
  const buf = Buffer.allocUnsafe(len);
  let off = 0;
  buf.writeUInt32LE(entries.length, off); off += 4;
  for (const e of entries) {
    buf.writeUInt32LE(e.name.length, off); off += 4;
    e.name.copy(buf, off); off += e.name.length;
    buf.writeUInt32LE(e.data.length, off); off += 4;
    e.data.copy(buf, off); off += e.data.length;
  }
  return buf;
}

(async () => {
  const wasmBytes = fs.readFileSync(wasmPath);
  const mod = await WebAssembly.compile(wasmBytes);
  const imports = WebAssembly.Module.imports(mod);
  if (imports.length !== 0) {
    console.error('Expected 0 WASM host imports, found ' + imports.length);
    process.exit(99);
  }
  const inst = await WebAssembly.instantiate(mod, {});
  const ex = inst.exports;
  if (ex.mw_abi_version() !== 2) {
    console.error('Expected ABI v2, found ' + ex.mw_abi_version());
    process.exit(98);
  }
  const env = encodeV2([
    { name: Buffer.from('targets', 'utf8'), data: targets },
    { name: Buffer.from('values', 'utf8'), data: values },
  ]);
  const inPtr = ex.mw_alloc(env.length);
  const cfgPtr = ex.mw_alloc(config.length);
  if (env.length > 0) new Uint8Array(ex.memory.buffer, inPtr, env.length).set(env);
  if (config.length > 0) new Uint8Array(ex.memory.buffer, cfgPtr, config.length).set(config);
  const status = ex.mw_execute(inPtr, env.length, cfgPtr, config.length);
  const outLen = ex.mw_output_len();
  const out = outLen > 0 ? Buffer.from(new Uint8Array(ex.memory.buffer, ex.mw_output_ptr(), outLen)) : Buffer.alloc(0);
  if (config.length > 0) ex.mw_dealloc(cfgPtr, config.length);
  if (env.length > 0) ex.mw_dealloc(inPtr, env.length);
  fs.writeFileSync(process.argv[5], out);
  process.stdout.write(String(status));
})();
"""
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        t_path = tmp / "targets.bed"
        v_path = tmp / "values.bed"
        o_path = tmp / "out.bin"
        t_path.write_bytes(targets)
        v_path.write_bytes(values)
        cfg_json = json.dumps(config, separators=(",", ":"), sort_keys=True)
        res = subprocess.run(
            [
                "node",
                "-e",
                node_script,
                str(wasm_path),
                str(t_path),
                str(v_path),
                cfg_json,
                str(o_path),
            ],
            capture_output=True,
            check=True,
        )
        return int(res.stdout.decode("ascii").strip()), o_path.read_bytes()


def compare_with_bedtools(
    bedtools_bin: str,
    tmp: Path,
    targets_sorted: bytes,
    values_sorted: bytes,
    op: str,
    value_col: int,
    moonwater_out: bytes,
) -> None:
    t_path = tmp / "bt_targets.bed"
    v_path = tmp / "bt_values.bed"
    t_path.write_bytes(targets_sorted)
    v_path.write_bytes(values_sorted)

    bt = subprocess.run(
        [
            bedtools_bin,
            "map",
            "-a",
            str(t_path),
            "-b",
            str(v_path),
            "-c",
            str(value_col),
            "-o",
            op,
            "-null",
            ".",
            "-prec",
            "12",
        ],
        capture_output=True,
        check=True,
    )

    mw_lines = moonwater_out.decode("utf-8").splitlines()
    bt_lines = bt.stdout.decode("utf-8").splitlines()
    if len(mw_lines) != len(bt_lines):
        raise AssertionError(
            f"bedtools line count mismatch for {op}: mw={len(mw_lines)} bt={len(bt_lines)}"
        )
    for idx, (mw_line, bt_line) in enumerate(zip(mw_lines, bt_lines)):
        mw_cols = mw_line.split("\t")
        bt_cols = bt_line.split("\t")
        if mw_cols[:-1] != bt_cols[:-1]:
            raise AssertionError(
                f"bedtools target column mismatch at row {idx} ({op}): {mw_cols[:-1]} vs {bt_cols[:-1]}"
            )
        mw_val = mw_cols[-1]
        bt_val = bt_cols[-1]
        if op == "count":
            if mw_val != bt_val:
                raise AssertionError(
                    f"bedtools count mismatch at row {idx}: mw={mw_val} bt={bt_val}"
                )
        elif mw_val == "." or bt_val == ".":
            if mw_val != bt_val:
                raise AssertionError(
                    f"bedtools null mismatch at row {idx} ({op}): mw={mw_val} bt={bt_val}"
                )
        else:
            # bedtools uses IEEE 754 double + %.*g; check numerical agreement within 1e-6.
            diff = abs(Decimal(mw_val) - Decimal(bt_val))
            if diff > Decimal("0.0000011"):
                raise AssertionError(
                    f"bedtools numeric mismatch at row {idx} ({op}): mw={mw_val} bt={bt_val} diff={diff}"
                )


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("bedtools") is None:
        print("ERROR: bedtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    root = Path(__file__).resolve().parents[2]
    standalone_bin = root / "target" / "debug" / "moonwater-bed-map"
    cli_bin = root / "target" / "debug" / "moonwater"
    wasm_path = (
        root
        / "target"
        / "wasm32-unknown-unknown"
        / "release"
        / "moonwater_bed_map_wasm.wasm"
    )

    if not standalone_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-bed-map"], cwd=root, check=True)
    if not cli_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=root, check=True)
    if not wasm_path.exists():
        subprocess.run(
            [
                "cargo",
                "build",
                "-p",
                "moonwater-bed-map-wasm",
                "--release",
                "--config",
                'profile.release.opt-level="z"',
                "--target",
                "wasm32-unknown-unknown",
            ],
            cwd=root,
            check=True,
        )

    bedtools_bin = shutil.which("bedtools")
    bedtools_version = None
    if bedtools_bin:
        bedtools_version = subprocess.run(
            [bedtools_bin, "--version"], capture_output=True, text=True, check=True
        ).stdout.strip()

    fx = root / "crates" / "bed-map" / "fixtures"
    targets_path = fx / "targets.bed"
    values_path = fx / "values.bed"

    fixture_cases = [
        (
            "expected-mean.bed",
            {"operation": "mean", "valueColumn": 4, "callThreshold": "0.5", "emptyValue": ".", "dropEmpty": False, "chromMismatchPolicy": "reject"},
            fx / "expected-mean.bed",
        ),
        (
            "expected-threshold-call-drop-empty.bed",
            {"operation": "threshold_call", "valueColumn": 4, "callThreshold": "0.5", "emptyValue": ".", "dropEmpty": True, "chromMismatchPolicy": "reject"},
            fx / "expected-threshold-call-drop-empty.bed",
        ),
        (
            "expected-count.bed",
            {"operation": "count", "valueColumn": 4, "callThreshold": "0.5", "emptyValue": ".", "dropEmpty": False, "chromMismatchPolicy": "reject"},
            fx / "expected-count.bed",
        ),
    ]

    for label, cfg, golden_path in fixture_cases:
        ref = reference_bed_map(
            targets_path.read_bytes(),
            values_path.read_bytes(),
            operation=str(cfg["operation"]),
            value_column=int(cfg["valueColumn"]),
            call_threshold=str(cfg["callThreshold"]),
            empty_value=str(cfg["emptyValue"]),
            drop_empty=bool(cfg["dropEmpty"]),
        )
        golden = golden_path.read_bytes()
        assert ref == golden, f"golden mismatch for {label}:\nref={ref!r}\ngolden={golden!r}"

        cli_out = subprocess.run(
            [
                str(cli_bin),
                "run",
                "moonwater.bed-map",
                "--config",
                json.dumps(cfg, separators=(",", ":")),
                "--input-port",
                f"targets={targets_path}",
                "--input-port",
                f"values={values_path}",
            ],
            capture_output=True,
            check=True,
        )
        assert cli_out.stdout == ref, f"CLI mismatch for {label}"

        sa_cmd = [
            str(standalone_bin),
            "-a",
            str(targets_path),
            "-b",
            str(values_path),
            "-o",
            str(cfg["operation"]),
            "-c",
            str(cfg["valueColumn"]),
            "--call-threshold",
            str(cfg["callThreshold"]),
            "--empty-value",
            str(cfg["emptyValue"]),
        ]
        if cfg["dropEmpty"]:
            sa_cmd.append("--drop-empty")
        sa_out = subprocess.run(sa_cmd, capture_output=True, check=True)
        assert sa_out.stdout == ref, f"standalone mismatch for {label}"

        wasm_status, wasm_out = run_wasm_abi_v2(
            wasm_path, targets_path.read_bytes(), values_path.read_bytes(), cfg
        )
        assert wasm_status == 0, f"WASM status {wasm_status} for {label}"
        assert wasm_out == ref, f"WASM mismatch for {label}"

    # Verify fail-closed error fixtures across CLI + WASM.
    mm_cli = subprocess.run(
        [
            str(cli_bin),
            "run",
            "moonwater.bed-map",
            "--config",
            "{}",
            "--input-port",
            f"targets={fx / 'targets-no-chr.bed'}",
            "--input-port",
            f"values={values_path}",
        ],
        capture_output=True,
    )
    assert mm_cli.returncode == 2 and mm_cli.stdout == b""
    mm_err = json.loads(mm_cli.stderr.decode("utf-8"))
    assert mm_err["kind"] == "chrom_naming_mismatch"

    # chromMismatchPolicy=ignore succeeds cleanly
    mm_ign = subprocess.run(
        [
            str(cli_bin),
            "run",
            "moonwater.bed-map",
            "--config",
            '{"chromMismatchPolicy":"ignore"}',
            "--input-port",
            f"targets={fx / 'targets-no-chr.bed'}",
            "--input-port",
            f"values={values_path}",
        ],
        capture_output=True,
        check=True,
    )
    assert mm_ign.stdout == b"1\t10\t60\tcg000002\t200\t-\t.\nMT\t0\t50\tcg000005\t500\t+\t.\n"

    bad_cli = subprocess.run(
        [
            str(cli_bin),
            "run",
            "moonwater.bed-map",
            "--config",
            "{}",
            "--input-port",
            f"targets={targets_path}",
            "--input-port",
            f"values={fx / 'malformed-value.bed'}",
        ],
        capture_output=True,
    )
    assert bad_cli.returncode == 2 and bad_cli.stdout == b""
    assert b"not_a_number" not in bad_cli.stderr
    assert json.loads(bad_cli.stderr.decode("utf-8"))["kind"] == "invalid_numeric_value"

    # Randomized multi-chromosome trials across all 7 operations, valueColumn=5,
    # dropEmpty, custom emptyValue, WASM parity, and live bedtools map.
    rng = random.Random(20261210)
    chroms = ["chr1", "chr2", "chr3", "chrX", "chrM"]
    trials = 25
    bedtools_checks = 0

    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        for trial in range(trials):
            t_rows: list[tuple[str, int, int, str]] = []
            for idx in range(rng.randint(8, 35)):
                c = rng.choice(chroms)
                s = rng.randint(0, 400)
                e = s + rng.randint(1, 60)
                t_rows.append((c, s, e, f"{c}\t{s}\t{e}\tprobe_{idx}\t{idx % 100}\t+"))

            v_rows: list[tuple[str, int, int, str]] = []
            # Include one spanning interval on chr1 to stress interval tree pruning.
            v_rows.append(("chr1", 0, 500, "chr1\t0\t500\t0.125\t-2.5e-1"))
            for idx in range(rng.randint(10, 60)):
                c = rng.choice(chroms)
                s = rng.randint(0, 450)
                e = s + rng.randint(1, 30)
                # Mix decimals, negative numbers, exact halves, and scientific notation
                num4 = rng.choice(
                    [
                        "0",
                        "1",
                        "0.5",
                        "0.25",
                        "0.75",
                        "0.3333335",
                        "0.1",
                        "0.2",
                        "-0.5",
                        "-1.25",
                        "1.5e-2",
                        "-5e-7",
                        f"{rng.randint(-5000, 5000) / 1000:.3f}",
                    ]
                )
                num5 = f"{rng.randint(-1000, 1000) / 100:.2f}"
                v_rows.append((c, s, e, f"{c}\t{s}\t{e}\t{num4}\t{num5}"))

            unsorted_t = "\n".join(r[3] for r in t_rows).encode("ascii") + b"\n"
            unsorted_v = "\n".join(r[3] for r in v_rows).encode("ascii") + b"\n"
            t_file = tmp / "t.bed"
            v_file = tmp / "v.bed"
            t_file.write_bytes(unsorted_t)
            v_file.write_bytes(unsorted_v)

            op = OPERATIONS[trial % len(OPERATIONS)]
            val_col = 5 if trial % 3 == 0 else 4
            drop_empty = trial % 4 == 0
            empty_val = "NA" if trial % 5 == 0 else "."
            threshold = "-0.1" if trial % 2 == 0 else "0.5"
            cfg: dict[str, object] = {
                "operation": op,
                "valueColumn": val_col,
                "callThreshold": threshold,
                "emptyValue": empty_val,
                "dropEmpty": drop_empty,
                "chromMismatchPolicy": "ignore",
            }
            ref = reference_bed_map(
                unsorted_t,
                unsorted_v,
                operation=op,
                value_column=val_col,
                call_threshold=threshold,
                empty_value=empty_val,
                drop_empty=drop_empty,
            )

            cli = subprocess.run(
                [
                    str(cli_bin),
                    "run",
                    "moonwater.bed-map",
                    "--config",
                    json.dumps(cfg, separators=(",", ":")),
                    "--input-port",
                    f"targets={t_file}",
                    "--input-port",
                    f"values={v_file}",
                ],
                capture_output=True,
                check=True,
            )
            assert cli.stdout == ref, f"CLI mismatch on randomized trial {trial} ({op})"

            # Check WASM byte-for-byte identity on first 7 trials (all 7 ops)
            if trial < len(OPERATIONS):
                w_status, w_out = run_wasm_abi_v2(wasm_path, unsorted_t, unsorted_v, cfg)
                assert w_status == 0 and w_out == ref, f"WASM mismatch on trial {trial} ({op})"

            # Live bedtools map differential check on sorted inputs for the 6 shared ops
            if bedtools_bin and op != "threshold_call" and not drop_empty and empty_val == ".":
                sorted_t = (
                    "\n".join(r[3] for r in sorted(t_rows, key=lambda r: (r[0], r[1], r[2]))).encode("ascii")
                    + b"\n"
                )
                sorted_v = (
                    "\n".join(r[3] for r in sorted(v_rows, key=lambda r: (r[0], r[1], r[2]))).encode("ascii")
                    + b"\n"
                )
                st_file = tmp / "st.bed"
                sv_file = tmp / "sv.bed"
                st_file.write_bytes(sorted_t)
                sv_file.write_bytes(sorted_v)
                mw_sorted = subprocess.run(
                    [
                        str(cli_bin),
                        "run",
                        "moonwater.bed-map",
                        "--config",
                        json.dumps(cfg, separators=(",", ":")),
                        "--input-port",
                        f"targets={st_file}",
                        "--input-port",
                        f"values={sv_file}",
                    ],
                    capture_output=True,
                    check=True,
                )
                compare_with_bedtools(
                    bedtools_bin, tmp, sorted_t, sorted_v, op, val_col, mw_sorted.stdout
                )
                bedtools_checks += 1

        # Explicit all-6-ops live bedtools map sweep on sorted canonical fixtures!
        if bedtools_bin:
            t_clean = sorted(
                parse_bed_lines(targets_path.read_bytes()),
                key=lambda r: (r[0], r[1], r[2]),
            )
            v_clean = sorted(
                parse_bed_lines(values_path.read_bytes()),
                key=lambda r: (r[0], r[1], r[2]),
            )
            st_bytes = b"".join(r[3] + b"\n" for r in t_clean)
            sv_bytes = b"".join(r[3] + b"\n" for r in v_clean)
            st_file = tmp / "fx_st.bed"
            sv_file = tmp / "fx_sv.bed"
            st_file.write_bytes(st_bytes)
            sv_file.write_bytes(sv_bytes)
            for op in ("count", "sum", "mean", "median", "min", "max"):
                mw = subprocess.run(
                    [
                        str(cli_bin),
                        "run",
                        "moonwater.bed-map",
                        "--config",
                        json.dumps({"operation": op}, separators=(",", ":")),
                        "--input-port",
                        f"targets={st_file}",
                        "--input-port",
                        f"values={sv_file}",
                    ],
                    capture_output=True,
                    check=True,
                )
                compare_with_bedtools(bedtools_bin, tmp, st_bytes, sv_bytes, op, 4, mw.stdout)
                bedtools_checks += 1

    bt_msg = (
        f"live {bedtools_version} map ({bedtools_checks} checks across count/sum/mean/median/min/max)"
        if bedtools_bin
        else "bedtools not installed (skipped live bedtools check)"
    )
    print(
        f"PASS moonwater.bed-map oracle: {len(fixture_cases)} goldens + fail-closed checks + "
        f"{trials} randomized trials + WASM moonwater-abi-v2 (0 host imports, {wasm_path.stat().st_size} B) + {bt_msg}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
