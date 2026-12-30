#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.bed-nuc` v0.1.0.

Independently parses plain-text FASTA (`reference`) and plain-text BED3+
(`intervals`) using Python stdlib `fractions.Fraction`, computes exact
6-decimal round-half-to-even AT/GC fractions, A/C/G/T/N/other counts,
soft-masked lowercase repeat counts (`a..=z`), and sequence lengths, and
cross-checks:
  - canonical repository fixtures and fail-closed error cases (with 0 stdout bytes)
  - exact half-to-even rounding ties (e.g. 1/128, 3/128, 5/128, 7/128)
  - seeded randomized multi-chromosome datasets (gcDenominator=total and acgt)
  - standalone `moonwater-bed-nuc`, unified `moonwater run moonwater.bed-nuc`,
    and `moonwater bed-nuc` subcommand byte-for-byte identity
  - native vs `wasm32-unknown-unknown` (`moonwater-abi-v2`, 0 host imports)
    byte-for-byte identity
  - live `bedtools nuc` comparison on all 9 matching columns (`atFraction`,
    `gcFraction`, `a`, `c`, `g`, `t`, `n`, `other`, `seqLen`) when `bedtools`
    is installed (or required via `--require-bedtools`).
"""

from __future__ import annotations

import argparse
import json
import random
import os
import shutil
import subprocess
import sys
import tempfile
from fractions import Fraction
from pathlib import Path


def parse_fasta(data: bytes) -> dict[str, bytes]:
    contigs: dict[str, bytes] = {}
    current_name: str | None = None
    chunks: list[bytes] = []
    for raw_line in data.splitlines():
        if not raw_line:
            continue
        if raw_line.startswith(b">"):
            if current_name is not None:
                contigs[current_name] = b"".join(chunks)
            header = raw_line[1:].strip()
            name = header.split(None, 1)[0].decode("ascii")
            if name in contigs:
                raise ValueError(f"duplicate contig {name!r}")
            current_name = name
            chunks = []
        else:
            if current_name is None:
                raise ValueError("FASTA sequence before header")
            chunks.append(raw_line)
    if current_name is not None:
        contigs[current_name] = b"".join(chunks)
    return contigs


def parse_bed_lines(data: bytes) -> list[tuple[str, int, int, bytes]]:
    rows: list[tuple[str, int, int, bytes]] = []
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
        rows.append((chrom, start, end, raw_line))
    return rows


def format_fraction_fixed6(numer: int, denom: int) -> str:
    if denom == 0:
        return "."
    val = Fraction(numer, denom)
    scaled = val * 1_000_000
    q, r = divmod(scaled.numerator, scaled.denominator)
    twice_r = 2 * r
    if twice_r > scaled.denominator or (twice_r == scaled.denominator and q % 2 == 1):
        q += 1
    whole, micro = divmod(q, 1_000_000)
    return f"{whole}.{micro:06d}"


def reference_bed_nuc(
    intervals_bytes: bytes,
    reference_bytes: bytes,
    gc_denominator: str = "total",
) -> bytes:
    contigs = parse_fasta(reference_bytes)
    intervals = parse_bed_lines(intervals_bytes)
    out_lines: list[bytes] = []

    for chrom, start, end, raw_line in intervals:
        if chrom not in contigs:
            raise KeyError(f"unknown chrom {chrom!r}")
        seq = contigs[chrom]
        if end > len(seq):
            raise IndexError(f"out of bounds {chrom}:{start}-{end} > {len(seq)}")
        sub = seq[start:end]
        a = c = g = t = n = other = masked = 0
        for b in sub:
            if 97 <= b <= 122:
                masked += 1
            if b in (65, 97):
                a += 1
            elif b in (67, 99):
                c += 1
            elif b in (71, 103):
                g += 1
            elif b in (84, 116):
                t += 1
            elif b in (78, 110):
                n += 1
            else:
                other += 1
        seq_len = end - start
        assert a + c + g + t + n + other == seq_len
        denom = seq_len if gc_denominator == "total" else (a + c + g + t)
        at_str = format_fraction_fixed6(a + t, denom)
        gc_str = format_fraction_fixed6(g + c, denom)
        suffix = (
            f"\t{at_str}\t{gc_str}\t{a}\t{c}\t{g}\t{t}\t{n}\t{other}\t{masked}\t{seq_len}\n"
        ).encode("ascii")
        out_lines.append(raw_line + suffix)
    return b"".join(out_lines)


def run_wasm_abi_v2(
    wasm_path: Path,
    intervals: bytes,
    reference: bytes,
    config: dict[str, object],
) -> tuple[int, bytes]:
    node_script = """
const fs = require('node:fs');
const wasmPath = process.argv[1];
const intervals = fs.readFileSync(process.argv[2]);
const reference = fs.readFileSync(process.argv[3]);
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
    { name: Buffer.from('intervals', 'utf8'), data: intervals },
    { name: Buffer.from('reference', 'utf8'), data: reference },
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
        iv_path = tmp / "intervals.bed"
        ref_path = tmp / "reference.fa"
        out_path = tmp / "out.bin"
        iv_path.write_bytes(intervals)
        ref_path.write_bytes(reference)
        cfg_json = json.dumps(config, separators=(",", ":"), sort_keys=True)
        res = subprocess.run(
            [
                "node",
                "-e",
                node_script,
                str(wasm_path),
                str(iv_path),
                str(ref_path),
                cfg_json,
                str(out_path),
            ],
            capture_output=True,
            check=True,
        )
        return int(res.stdout.decode("ascii").strip()), out_path.read_bytes()


def compare_with_bedtools_nuc(
    bedtools_bin: str,
    tmp: Path,
    intervals_bytes: bytes,
    reference_bytes: bytes,
    moonwater_out: bytes,
    label: str,
) -> None:
    """Compare all 9 shared columns against live `bedtools nuc`.

    `bedtools nuc` emits a `#...` header line and 9 columns:
      [atFraction, gcFraction, A, C, G, T, N, other, seqLen]
    `moonwater.bed-nuc` is headerless and emits 10 columns, inserting
    `maskedCount` at index -2 (between `other` and `seqLen`).
    """
    fa_path = tmp / f"{label}.fa"
    bed_path = tmp / f"{label}.bed"
    fa_path.write_bytes(reference_bytes)
    bed_path.write_bytes(intervals_bytes)

    res = subprocess.run(
        [bedtools_bin, "nuc", "-fi", str(fa_path), "-bed", str(bed_path)],
        capture_output=True,
        check=True,
    )
    bt_lines = [
        ln for ln in res.stdout.decode("utf-8").splitlines() if ln and not ln.startswith("#")
    ]
    mw_lines = [ln for ln in moonwater_out.decode("utf-8").splitlines() if ln]
    if len(bt_lines) != len(mw_lines):
        raise AssertionError(
            f"[{label}] line count mismatch vs bedtools nuc: mw={len(mw_lines)} bt={len(bt_lines)}"
        )

    for idx, (mw_line, bt_line) in enumerate(zip(mw_lines, bt_lines)):
        mw_cols = mw_line.split("\t")
        bt_cols = bt_line.split("\t")
        # Drop Moonwater's `maskedCount` (second-to-last column) to compare the exact 9 shared columns + prefix.
        mw_projected = mw_cols[:-2] + [mw_cols[-1]]
        if mw_projected != bt_cols:
            raise AssertionError(
                f"[{label}] row {idx} mismatch vs bedtools nuc:\n"
                f"  moonwater (9-col proj): {mw_projected}\n"
                f"  bedtools nuc:           {bt_cols}"
            )


def run_all_targets(
    standalone_bin: Path,
    unified_bin: Path,
    wasm_path: Path | None,
    tmp: Path,
    intervals_bytes: bytes,
    reference_bytes: bytes,
    gc_denominator: str,
    chrom_mismatch_policy: str = "reject",
    label: str = "case",
) -> bytes:
    iv_path = tmp / f"{label}.bed"
    ref_path = tmp / f"{label}.fa"
    iv_path.write_bytes(intervals_bytes)
    ref_path.write_bytes(reference_bytes)

    cfg = {
        "chromMismatchPolicy": chrom_mismatch_policy,
        "gcDenominator": gc_denominator,
    }
    cfg_json = json.dumps(cfg, separators=(",", ":"), sort_keys=True)

    # 1. Standalone CLI
    st = subprocess.run(
        [
            str(standalone_bin),
            "--intervals",
            str(iv_path),
            "--reference",
            str(ref_path),
            "--gc-denominator",
            gc_denominator,
            "--chrom-mismatch-policy",
            chrom_mismatch_policy,
        ],
        capture_output=True,
        check=True,
    )

    # 2. Unified `moonwater run moonwater.bed-nuc`
    un = subprocess.run(
        [
            str(unified_bin),
            "run",
            "moonwater.bed-nuc",
            "--config",
            cfg_json,
            "--input-port",
            f"intervals={iv_path}",
            "--input-port",
            f"reference={ref_path}",
        ],
        capture_output=True,
        check=True,
    )
    if st.stdout != un.stdout:
        raise AssertionError(f"[{label}] standalone != moonwater run")

    # 3. Direct `moonwater bed-nuc` subcommand
    sub = subprocess.run(
        [
            str(unified_bin),
            "bed-nuc",
            "--intervals",
            str(iv_path),
            "--reference",
            str(ref_path),
            "--gc-denominator",
            gc_denominator,
            "--chrom-mismatch-policy",
            chrom_mismatch_policy,
        ],
        capture_output=True,
        check=True,
    )
    if st.stdout != sub.stdout:
        raise AssertionError(f"[{label}] standalone != moonwater bed-nuc")

    # 4. WASM moonwater-abi-v2 (if built)
    if wasm_path is not None and wasm_path.is_file():
        status, wasm_out = run_wasm_abi_v2(wasm_path, intervals_bytes, reference_bytes, cfg)
        if status != 0:
            raise AssertionError(
                f"[{label}] WASM returned status {status}: {wasm_out.decode('utf-8', 'replace')}"
            )
        if wasm_out != st.stdout:
            raise AssertionError(f"[{label}] WASM output != native output")

    return st.stdout


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify moonwater.bed-nuc against Python Fraction oracle and bedtools nuc.")
    parser.add_argument(
        "--require-bedtools",
        action="store_true",
        help="Fail if `bedtools` is not found on PATH.",
    )
    parser.add_argument(
        "--require-refs",
        action="store_true",
        help="Fail if required reference tools are not found on PATH (also via MOONWATER_REQUIRE_REFS=1).",
    )
    parser.add_argument(
        "--skip-build",
        action="store_true",
        help="Skip invoking cargo build before running verification.",
    )
    args = parser.parse_args()
    require_bedtools = args.require_bedtools or args.require_refs or os.environ.get("MOONWATER_REQUIRE_REFS") == "1"
    if require_bedtools and shutil.which("bedtools") is None:
        print("ERROR: bedtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs / --require-bedtools)", file=sys.stderr)
        return 1

    repo_root = Path(__file__).resolve().parents[2]
    fx_dir = repo_root / "crates" / "bed-nuc" / "fixtures"

    if not args.skip_build:
        subprocess.run(
            [
                "cargo",
                "build",
                "--locked",
                "-p",
                "moonwater-bed-nuc",
                "-p",
                "moonwater-cli",
            ],
            cwd=repo_root,
            check=True,
        )
        wasm_out = (
            repo_root
            / "target"
            / "wasm32-unknown-unknown"
            / "release"
            / "moonwater_bed_nuc_wasm.wasm"
        )
        if not wasm_out.is_file():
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
                    "moonwater-bed-nuc-wasm",
                ],
                cwd=repo_root,
                check=True,
            )

    standalone_bin = repo_root / "target" / "debug" / "moonwater-bed-nuc"
    unified_bin = repo_root / "target" / "debug" / "moonwater"
    wasm_path = (
        repo_root
        / "target"
        / "wasm32-unknown-unknown"
        / "release"
        / "moonwater_bed_nuc_wasm.wasm"
    )
    if not wasm_path.is_file():
        raise FileNotFoundError(f"Expected built WASM module at {wasm_path}")

    bedtools_bin = shutil.which("bedtools")
    if args.require_bedtools and bedtools_bin is None:
        print("ERROR: --require-bedtools specified but `bedtools` was not found on PATH", file=sys.stderr)
        return 1

    checks_passed = 0
    bedtools_checks = 0

    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)

        # 1. Repository fixtures (total and acgt)
        ref_fa = (fx_dir / "reference.fa").read_bytes()
        iv_bed = (fx_dir / "intervals.bed").read_bytes()
        exp_total = (fx_dir / "expected-total.bed").read_bytes()
        exp_acgt = (fx_dir / "expected-acgt.bed").read_bytes()

        assert reference_bed_nuc(iv_bed, ref_fa, "total") == exp_total
        assert reference_bed_nuc(iv_bed, ref_fa, "acgt") == exp_acgt

        out_total = run_all_targets(
            standalone_bin, unified_bin, wasm_path, tmp, iv_bed, ref_fa, "total", label="fx_total"
        )
        assert out_total == exp_total
        checks_passed += 1

        out_acgt = run_all_targets(
            standalone_bin, unified_bin, wasm_path, tmp, iv_bed, ref_fa, "acgt", label="fx_acgt"
        )
        assert out_acgt == exp_acgt
        checks_passed += 1

        # 2. Empty BED with non-empty and empty FASTA
        empty_bed = (fx_dir / "empty.bed").read_bytes()
        for fa_label, fa_bytes in [("empty_with_ref", ref_fa), ("empty_with_empty_ref", b"")]:
            out_empty = run_all_targets(
                standalone_bin, unified_bin, wasm_path, tmp, empty_bed, fa_bytes, "total", label=fa_label
            )
            assert out_empty == b""
            checks_passed += 1

        # 3. Fail-closed error fixtures (exit 2 and 0 stdout bytes on native + WASM)
        for err_label, bed_file, expected_kind in [
            ("chrom_mismatch", "intervals-no-chr.bed", "chrom_naming_mismatch"),
            ("oob", "intervals-out-of-bounds.bed", "out_of_bounds"),
            ("missing_chrom", "intervals-missing-chrom.bed", "unknown_chrom"),
        ]:
            bad_bed = (fx_dir / bed_file).read_bytes()
            res = subprocess.run(
                [
                    str(unified_bin),
                    "bed-nuc",
                    "--intervals",
                    str(fx_dir / bed_file),
                    "--reference",
                    str(fx_dir / "reference.fa"),
                ],
                capture_output=True,
            )
            assert res.returncode == 2, f"[{err_label}] expected rc=2, got {res.returncode}"
            assert res.stdout == b"", f"[{err_label}] expected 0 stdout bytes"
            err_obj = json.loads(res.stderr.decode("utf-8"))
            assert err_obj["kind"] == expected_kind, f"[{err_label}] got {err_obj}"

            status, wasm_err_bytes = run_wasm_abi_v2(
                wasm_path,
                bad_bed,
                ref_fa,
                {"chromMismatchPolicy": "reject", "gcDenominator": "total"},
            )
            assert status == 2, f"[{err_label}] WASM expected status 2, got {status}"
            wasm_err = json.loads(wasm_err_bytes.decode("utf-8"))
            assert wasm_err["kind"] == expected_kind, f"[{err_label}] WASM got {wasm_err}"
            checks_passed += 1

        # 4. Exact half-to-even rounding tie suite (1/128, 3/128, 5/128, 7/128, 1/16, 1/32, 1/64)
        tie_fa_lines = []
        tie_bed_lines = []
        for idx, (a_cnt, g_cnt, total_len) in enumerate(
            [
                (1, 0, 128),   # 0.0078125 -> 0.007812 (even)
                (3, 0, 128),   # 0.0234375 -> 0.023438 (odd->up)
                (5, 0, 128),   # 0.0390625 -> 0.039062 (even)
                (7, 0, 128),   # 0.0546875 -> 0.054688 (odd->up)
                (0, 1, 128),   # GC tie even
                (0, 3, 128),   # GC tie odd->up
                (1, 3, 128),   # both AT and GC ties simultaneously
                (1, 2, 3),     # 1/3 and 2/3
                (0, 0, 10),    # all N
            ]
        ):
            n_cnt = total_len - a_cnt - g_cnt
            seq = ("a" * a_cnt) + ("G" * g_cnt) + ("N" * n_cnt)
            tie_fa_lines.append(f">tie_{idx}\n{seq}\n")
            tie_bed_lines.append(f"tie_{idx}\t0\t{total_len}\ttie_{idx}\t0\t+\n")
        tie_fa = "".join(tie_fa_lines).encode("ascii")
        tie_bed = "".join(tie_bed_lines).encode("ascii")
        for mode in ("total", "acgt"):
            expected_tie = reference_bed_nuc(tie_bed, tie_fa, mode)
            observed_tie = run_all_targets(
                standalone_bin, unified_bin, wasm_path, tmp, tie_bed, tie_fa, mode, label=f"ties_{mode}"
            )
            assert observed_tie == expected_tie
            checks_passed += 1
            if mode == "total" and bedtools_bin is not None:
                compare_with_bedtools_nuc(bedtools_bin, tmp, tie_bed, tie_fa, observed_tie, "ties_bt")
                bedtools_checks += 1

        # 5. Seeded randomized multi-chromosome trials (including DNA-only bedtools nuc comparison)
        rng = random.Random(20261211)
        dna_alphabet = "ACGTacgtNnRYrySWswKMkm"
        full_alphabet = dna_alphabet + "Uu"

        for trial in range(6):
            alphabet = dna_alphabet if trial < 4 else full_alphabet
            fa_parts = []
            chrom_lens: dict[str, int] = {}
            for c_idx in range(4):
                cname = f"chr{c_idx + 1}"
                clen = rng.randint(40, 260)
                chrom_lens[cname] = clen
                seq = "".join(rng.choice(alphabet) for _ in range(clen))
                wrap = rng.choice([17, 60, 80])
                wrapped = "\n".join(seq[i : i + wrap] for i in range(0, len(seq), wrap))
                fa_parts.append(f">{cname} trial={trial} len={clen}\n{wrapped}\n")
            trial_fa = "".join(fa_parts).encode("ascii")

            bed_parts = []
            uniform_bed6 = trial < 4
            for r_idx in range(40):
                cname = f"chr{rng.randint(1, 4)}"
                clen = chrom_lens[cname]
                s = rng.randint(0, clen - 1)
                e = rng.randint(s + 1, clen)
                if uniform_bed6 or (r_idx % 2 == 0):
                    strand = rng.choice(["+", "-", "."])
                    bed_parts.append(f"{cname}\t{s}\t{e}\tiv_{r_idx}\t{r_idx * 10}\t{strand}\n")
                else:
                    bed_parts.append(f"{cname}\t{s}\t{e}\n")
            trial_bed = "".join(bed_parts).encode("ascii")

            for mode in ("total", "acgt"):
                expected = reference_bed_nuc(trial_bed, trial_fa, mode)
                observed = run_all_targets(
                    standalone_bin,
                    unified_bin,
                    wasm_path,
                    tmp,
                    trial_bed,
                    trial_fa,
                    mode,
                    label=f"rand_{trial}_{mode}",
                )
                assert observed == expected, f"Mismatch on randomized trial {trial} ({mode})"
                checks_passed += 1
                if mode == "total" and uniform_bed6 and bedtools_bin is not None:
                    compare_with_bedtools_nuc(
                        bedtools_bin, tmp, trial_bed, trial_fa, observed, f"rand_bt_{trial}"
                    )
                    bedtools_checks += 1

    bt_summary = (
        f"; live bedtools nuc ({bedtools_checks} datasets, 9/9 shared columns exact)"
        if bedtools_bin is not None
        else "; bedtools not on PATH (optional comparison skipped)"
    )
    print(
        f"PASS moonwater.bed-nuc reference verification: "
        f"{checks_passed} exact Fraction/CLI/WASM checks passed{bt_summary}."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
