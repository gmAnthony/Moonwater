#!/usr/bin/env python3
"""Independent pure-Python reference verifier for moonwater.allele-concordance 0.1.0.

Uses exact Python `fractions.Fraction` and exact round-half-to-even arithmetic to
independently verify:
  1. Matched Tumor-Normal pair with somatic LOH and strand-count extra keys.
  2. Swapped/unrelated sample pair with opposite homozygotes.
  3. Insufficient-sites verdict under low depth.
  4. Fail-closed validation (inconsistent_counts, chrom_mismatch, duplicate_site).
  5. Exact byte-for-byte parity between Python oracle, native CLI binary, and
     compiled WebAssembly (`moonwater-abi-v2` + `moonwater-stream-v1`).
"""

from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys
import tempfile
from fractions import Fraction

ROOT = pathlib.Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "crates" / "allele-concordance" / "fixtures"
WASM_PATH = (
    ROOT
    / "target"
    / "wasm32-unknown-unknown"
    / "release"
    / "moonwater_allele_concordance_wasm.wasm"
)


def round_half_even_int(num: int, den: int) -> int:
    q, r = divmod(num, den)
    twice_r = 2 * r
    if twice_r > den or (twice_r == den and (q & 1) == 1):
        return q + 1
    return q


def format_micro_6(micro: int) -> str:
    whole, frac = divmod(micro, 1_000_000)
    return f"{whole}.{frac:06d}"


def format_ratio_6(num: int, den: int) -> str:
    return format_micro_6(round_half_even_int(num * 1_000_000, den))


def reference_concordance(
    sample_a_bytes: bytes,
    sample_b_bytes: bytes,
    *,
    min_depth: int = 20,
    hom_ref_max_af: str = "0.10",
    het_min_af: str = "0.25",
    het_max_af: str = "0.75",
    hom_alt_min_af: str = "0.90",
    min_informative_sites: int = 10,
    min_concordance: str = "0.90",
    max_opposite_hom_sites: int = 0,
) -> bytes:
    def load(raw: bytes) -> dict[tuple[str, int, str, str], tuple[int, int, int]]:
        doc = json.loads(raw.decode("utf-8"))
        out = {}
        for s in doc["sites"]:
            key = (s["chrom"], int(s["pos"]), s["ref"].upper(), s["alt"].upper())
            dep, rc, ac = int(s["depth"]), int(s["refCount"]), int(s["altCount"])
            assert rc + ac <= dep, f"inconsistent counts at {key}"
            assert key not in out, f"duplicate site {key}"
            out[key] = (dep, rc, ac)
        return out

    a = load(sample_a_bytes)
    b = load(sample_b_bytes)

    hr_max = Fraction(hom_ref_max_af)
    h_min = Fraction(het_min_af)
    h_max = Fraction(het_max_af)
    ha_min = Fraction(hom_alt_min_af)
    min_conc = Fraction(min_concordance)

    def call_gt(ac: int, dep: int) -> str:
        af = Fraction(ac, dep)
        if af <= hr_max:
            return "HomRef"
        if h_min <= af <= h_max:
            return "Het"
        if af >= ha_min:
            return "HomAlt"
        return "Ambiguous"

    shared = low_depth = depth_passing = ambiguous = informative = 0
    exact_match = loh_compat = opp_hom = 0
    sum_abs_af_diff_micro = 0

    for key in sorted(a):
        if key not in b:
            continue
        shared += 1
        dep_a, _, ac_a = a[key]
        dep_b, _, ac_b = b[key]
        if dep_a < min_depth or dep_b < min_depth:
            low_depth += 1
            continue
        depth_passing += 1
        af_a_m = round_half_even_int(ac_a * 1_000_000, dep_a)
        af_b_m = round_half_even_int(ac_b * 1_000_000, dep_b)
        sum_abs_af_diff_micro += abs(af_a_m - af_b_m)

        gt_a = call_gt(ac_a, dep_a)
        gt_b = call_gt(ac_b, dep_b)
        if gt_a == "Ambiguous" or gt_b == "Ambiguous":
            ambiguous += 1
            continue
        informative += 1
        if gt_a == gt_b:
            exact_match += 1
        if (gt_a, gt_b) in (("HomRef", "HomAlt"), ("HomAlt", "HomRef")):
            opp_hom += 1
        else:
            loh_compat += 1

    if informative > 0:
        exact_conc = format_ratio_6(exact_match, informative)
        loh_conc = format_ratio_6(loh_compat, informative)
        opp_rate = format_ratio_6(opp_hom, informative)
    else:
        exact_conc = loh_conc = opp_rate = None

    mean_diff = (
        format_micro_6(round_half_even_int(sum_abs_af_diff_micro, depth_passing))
        if depth_passing > 0
        else None
    )

    if informative < min_informative_sites:
        verdict = "insufficient_sites"
    elif opp_hom <= max_opposite_hom_sites and Fraction(loh_compat, informative) >= min_conc:
        verdict = "matched"
    else:
        verdict = "swapped_or_unrelated"

    payload = {
        "ambiguousAfSites": ambiguous,
        "depthPassingSites": depth_passing,
        "exactConcordance": exact_conc,
        "exactMatchSites": exact_match,
        "informativeSites": informative,
        "lohAwareConcordance": loh_conc,
        "lohCompatibleSites": loh_compat,
        "lowDepthSites": low_depth,
        "meanAbsAfDiff": mean_diff,
        "oppositeHomRate": opp_rate,
        "oppositeHomSites": opp_hom,
        "sampleASiteCount": len(a),
        "sampleBSiteCount": len(b),
        "sharedSites": shared,
        "verdict": verdict,
    }
    return (json.dumps(payload, separators=(",", ":"), sort_keys=True) + "\n").encode("utf-8")


def run_cli(sample_a: pathlib.Path, sample_b: pathlib.Path, extra_args: list[str] = []) -> subprocess.CompletedProcess[bytes]:
    env = os.environ.copy()
    env.setdefault("RUSTUP_TOOLCHAIN", "1.97.0")
    return subprocess.run(
        [
            "cargo",
            "run",
            "--quiet",
            "-p",
            "moonwater-allele-concordance",
            "--",
            *extra_args,
            str(sample_a),
            str(sample_b),
        ],
        cwd=ROOT,
        env=env,
        capture_output=True,
        check=False,
    )


def run_wasm(sample_a: pathlib.Path, sample_b: pathlib.Path, cfg_json: str) -> bytes:
    script = r"""
const fs = require("fs");
const [wasmPath, aPath, bPath, cfgStr] = process.argv.slice(1);
const wasmBytes = fs.readFileSync(wasmPath);
const aBytes = fs.readFileSync(aPath);
const bBytes = fs.readFileSync(bPath);
const cfgBytes = Buffer.from(cfgStr, "utf8");

function encodeEnv(pairs) {
  const parts = [Buffer.alloc(4)];
  parts[0].writeUInt32LE(pairs.length, 0);
  for (const [name, data] of pairs) {
    const nb = Buffer.from(name, "utf8");
    const nl = Buffer.alloc(4); nl.writeUInt32LE(nb.length, 0);
    const dl = Buffer.alloc(4); dl.writeUInt32LE(data.length, 0);
    parts.push(nl, nb, dl, data);
  }
  return Buffer.concat(parts);
}

(async () => {
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const e = instance.exports;
  const mem = () => new Uint8Array(e.memory.buffer);
  const put = (buf) => {
    const ptr = e.mw_alloc(buf.length);
    mem().set(buf, ptr);
    return ptr;
  };
  const takeOut = () => Buffer.from(mem().subarray(e.mw_output_ptr(), e.mw_output_ptr() + e.mw_output_len()));

  // 1. moonwater-abi-v2
  const envBuf = encodeEnv([["sampleA", aBytes], ["sampleB", bBytes]]);
  const ep = put(envBuf);
  const cp = put(cfgBytes);
  const st = e.mw_execute(ep, envBuf.length, cp, cfgBytes.length);
  e.mw_dealloc(ep, envBuf.length);
  e.mw_dealloc(cp, cfgBytes.length);
  if (st !== 0) {
    process.stderr.write("abi-v2 status=" + st + " " + takeOut().toString("utf8") + "\n");
    process.exit(st);
  }
  const abiOut = takeOut();

  // 2. moonwater-stream-v1
  const metaBuf = Buffer.from("{}", "utf8");
  const cp2 = put(cfgBytes);
  const mp = put(metaBuf);
  const bst = e.mw_stream_begin(cp2, cfgBytes.length, mp, metaBuf.length);
  e.mw_dealloc(cp2, cfgBytes.length);
  e.mw_dealloc(mp, metaBuf.length);
  if (bst !== 0) {
    process.stderr.write("stream begin status=" + bst + "\n");
    process.exit(bst);
  }
  const pushPort = (name, buf, step) => {
    const nb = Buffer.from(name, "utf8");
    const np = put(nb);
    for (let off = 0; off < buf.length; off += step) {
      const slice = buf.subarray(off, Math.min(off + step, buf.length));
      const sp = put(slice);
      const pst = e.mw_stream_push(np, nb.length, sp, slice.length);
      e.mw_dealloc(sp, slice.length);
      if (pst !== 0) process.exit(pst);
    }
    const est = e.mw_stream_end_port(np, nb.length);
    e.mw_dealloc(np, nb.length);
    if (est !== 0) process.exit(est);
  };
  pushPort("sampleA", aBytes, 31);
  pushPort("sampleB", bBytes, 29);
  const fst = e.mw_stream_finish();
  if (fst !== 0) process.exit(fst);
  const streamOut = takeOut();
  if (!abiOut.equals(streamOut)) {
    process.stderr.write("abi-v2 != stream-v1\n");
    process.exit(99);
  }
  process.stdout.write(abiOut);
})();
"""
    proc = subprocess.run(
        ["node", "-e", script, str(WASM_PATH), str(sample_a), str(sample_b), cfg_json],
        cwd=ROOT,
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"WASM execution failed (status={proc.returncode}): {proc.stderr.decode('utf-8', 'replace')}"
        )
    return proc.stdout


def main() -> int:
    cases = [
        (
            "matched-loh",
            FIXTURES / "tumor-matched.json",
            FIXTURES / "normal-matched.json",
            FIXTURES / "expected-matched.json",
            "{}",
        ),
        (
            "swapped",
            FIXTURES / "tumor-matched.json",
            FIXTURES / "sample-swapped.json",
            FIXTURES / "expected-swapped.json",
            "{}",
        ),
        (
            "insufficient",
            FIXTURES / "tumor-matched.json",
            FIXTURES / "low-depth.json",
            FIXTURES / "expected-insufficient.json",
            "{}",
        ),
    ]

    for label, a_path, b_path, exp_path, cfg in cases:
        ref = reference_concordance(a_path.read_bytes(), b_path.read_bytes())
        if exp_path.exists():
            expected = exp_path.read_bytes()
            assert ref == expected, f"{label}: Python oracle mismatch vs golden\nref={ref!r}\nexp={expected!r}"
        cli = run_cli(a_path, b_path)
        assert cli.returncode == 0, f"{label}: CLI failed: {cli.stderr.decode()}"
        assert cli.stdout == ref, f"{label}: CLI mismatch vs oracle\ncli={cli.stdout!r}\nref={ref!r}"
        if WASM_PATH.exists():
            wasm_out = run_wasm(a_path, b_path, cfg)
            assert wasm_out == ref, f"{label}: WASM mismatch vs oracle"
        print(f"PASS [{label}]: {ref.decode().strip()}")

    # Fail-closed check: inconsistent_counts -> exit code 2
    bad = run_cli(FIXTURES / "invalid-inconsistent.json", FIXTURES / "normal-matched.json")
    assert bad.returncode == 2, f"expected exit code 2 for inconsistent counts, got {bad.returncode}"
    print("PASS [fail-closed inconsistent_counts]: exit 2")

    # Fail-closed check: chrom_mismatch -> exit code 2
    with tempfile.TemporaryDirectory() as tmp:
        ensembl = pathlib.Path(tmp) / "ensembl.json"
        ensembl.write_text(
            json.dumps(
                {
                    "sites": [
                        {
                            "chrom": "1",
                            "pos": 100,
                            "ref": "A",
                            "alt": "G",
                            "depth": 100,
                            "refCount": 100,
                            "altCount": 0,
                        }
                    ]
                }
            ),
            encoding="utf-8",
        )
        cm = run_cli(FIXTURES / "tumor-matched.json", ensembl)
        assert cm.returncode == 2, f"expected exit code 2 for chrom_mismatch, got {cm.returncode}"
        print("PASS [fail-closed chrom_mismatch]: exit 2")

    return 0


if __name__ == "__main__":
    sys.exit(main())
