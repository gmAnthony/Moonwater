#!/usr/bin/env python3
"""Reproducible Intraoperative Nanopore Methylation Streaming Benchmark & Reference Oracle.

Models a 5 min -> 45 min intraoperative biopsy workflow (STURGEON / TUCAN / LAMPREY-style,
ADR-0018 Phase 1) with zero external Python dependencies (stdlib only):

1. Synthesizes 9 sequential 5-minute BGZF BAM batches containing SAMv1 §1.7 `MM:Z:C+m?;C+h?;`
   + `ML:B:C` tags across 256 EPIC-style CpG probes (synthetic non-clinical data;
   `scientificValidation: "not-provided"`).
2. Builds a deterministic frozen 3-submodel F32 MLP ensemble (`safetensors`, 256 -> 64 -> 4)
   clearly labeled synthetic non-clinical weights.
3. Executes each 5-minute tick through Moonwater's incremental pipeline:
     bam-mod-pileup (batch t) -> mod-pileup-merge (S_{t-1} + batch t -> S_t)
     -> bed-slop -> bed-map -> mlp-infer (bipolar {-1, 0, +1}, T=1.25, 3-model ensemble,
                                          abstention gate)
4. Cross-checks EVERY tick against:
   (a) Monolithic `moonwater.bam-mod-pileup` on all reads from batches 1..=t (proving exact
       commutative-monoid accumulation with zero drift), AND
   (b) An independent pure-Python IEEE-754 f64 reference oracle (asserting max |Δlogit| < 1e-6,
       max |Δprob| < 1e-6, exact coveredFeatureCount, and exact abstention decisions).
5. Verifies `recipes/nanopore-intraoperative-methylation-step.json` with `moonwater check-recipe`
   and reports measured per-tick wall-clock latencies on the current machine.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import random
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from decimal import Decimal, ROUND_HALF_EVEN
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
RECIPE_PATH = REPO_ROOT / "recipes" / "nanopore-intraoperative-methylation-step.json"
BGZF_EOF = bytes.fromhex("1f8b08040000000000ff0600424302001b0003000000000000000000")
QUANT6 = Decimal("0.000001")

NUM_PROBES = 256
HIDDEN_DIM = 64
NUM_CLASSES = 4
NUM_ENSEMBLE = 3
NUM_TICKS = 9  # 5, 10, ..., 45 minutes
CLASS_LABELS = ["SYNTH_CNS_ALPHA", "SYNTH_CNS_BETA", "SYNTH_CNS_GAMMA", "SYNTH_CNS_DELTA"]
CHROMS = [("chr1", 500_000), ("chr2", 500_000), ("chr3", 500_000), ("chr4", 500_000)]
BASE_NIBBLE = {"A": 1, "C": 2, "G": 4, "T": 8, "N": 15}


# ----------------------------------------------------------------------------
# Pure-Python BGZF BAM Writer (SAMv1 §4.1 / §4.2, zero external deps)
# ----------------------------------------------------------------------------

def bgzf_block(raw: bytes) -> bytes:
    comp = zlib.compressobj(level=6, method=zlib.DEFLATED, wbits=-15)
    cdata = comp.compress(raw) + comp.flush()
    bsize = 18 + 8 + len(cdata) + 8 - 1
    header = struct.pack(
        "<BBBBIBBHBBHH",
        0x1F, 0x8B, 8, 4, 0, 0, 255, 6, 66, 67, 2, bsize,
    )
    crc = zlib.crc32(raw) & 0xFFFFFFFF
    trailer = struct.pack("<II", crc, len(raw) & 0xFFFFFFFF)
    return header + cdata + trailer


def bgzf_compress(raw: bytes) -> bytes:
    out = bytearray()
    step = 65280
    for i in range(0, len(raw), step):
        out.extend(bgzf_block(raw[i : i + step]))
    out.extend(BGZF_EOF)
    return bytes(out)


def encode_seq_nibbles(seq: str) -> bytes:
    out = bytearray((len(seq) + 1) // 2)
    for idx, ch in enumerate(seq):
        nib = BASE_NIBBLE[ch]
        if idx % 2 == 0:
            out[idx // 2] = nib << 4
        else:
            out[idx // 2] |= nib
    return bytes(out)


def bam_header_bytes() -> bytes:
    sam_lines = ["@HD\tVN:1.6\tSO:coordinate"]
    for name, length in CHROMS:
        sam_lines.append(f"@SQ\tSN:{name}\tLN:{length}")
    sam_text = ("\n".join(sam_lines) + "\n").encode("ascii")
    out = bytearray()
    out.extend(b"BAM\x01")
    out.extend(struct.pack("<I", len(sam_text)))
    out.extend(sam_text)
    out.extend(struct.pack("<I", len(CHROMS)))
    for name, length in CHROMS:
        nb = name.encode("ascii") + b"\x00"
        out.extend(struct.pack("<I", len(nb)))
        out.extend(nb)
        out.extend(struct.pack("<I", length))
    return bytes(out)


def bam_record_bytes(
    qname: str,
    flag: int,
    ref_id: int,
    pos: int,
    mapq: int,
    seq: str,
    mm_tag: str,
    ml_bytes: list[int],
) -> bytes:
    qn = qname.encode("ascii") + b"\x00"
    l_seq = len(seq)
    cigar = struct.pack("<I", (l_seq << 4) | 0)  # <l_seq>M
    seq_enc = encode_seq_nibbles(seq)
    qual = bytes([30] * l_seq)
    aux = bytearray()
    aux.extend(b"MMZ")
    aux.extend(mm_tag.encode("ascii"))
    aux.append(0)
    aux.extend(b"MLBC")
    aux.extend(struct.pack("<I", len(ml_bytes)))
    aux.extend(bytes(ml_bytes))

    body = bytearray()
    body.extend(
        struct.pack(
            "<iiBBHHHIii",
            ref_id,
            pos,
            len(qn),
            mapq,
            4680,  # bin placeholder (not consumed by bam-mod-pileup)
            1,     # n_cigar_op
            flag,
            l_seq,
            -1,    # next_ref_id
            -1,    # next_pos
        )
    )
    body.extend(struct.pack("<i", 0))  # tlen
    body.extend(qn)
    body.extend(cigar)
    body.extend(seq_enc)
    body.extend(qual)
    body.extend(aux)
    return struct.pack("<I", len(body)) + bytes(body)


# ----------------------------------------------------------------------------
# Frozen 3-Submodel Ensemble Safetensors Builder (Synthetic Non-Clinical)
# ----------------------------------------------------------------------------

def build_synthetic_ensemble(seed: int = 20261215) -> tuple[bytes, list[list[dict[str, Any]]], dict[str, tuple[list[int], list[float]]]]:
    """Build a synthetic 3-submodel F32 MLP ensemble targeting class 1 (`SYNTH_CNS_BETA`)."""
    rng = random.Random(seed)
    # Synthetic ground-truth methylation signature for class 1 (first half methylated, second unmethylated)
    target_sign = [1.0 if i < NUM_PROBES // 2 else -1.0 for i in range(NUM_PROBES)]

    tensors_meta: dict[str, dict[str, Any]] = {}
    tensors_f64: dict[str, tuple[list[int], list[float]]] = {}
    payload = bytearray()
    ensemble_spec: list[list[dict[str, Any]]] = []

    def add_tensor(name: str, shape: list[int], vals_f32: list[float]) -> None:
        raw = struct.pack(f"<{len(vals_f32)}f", *vals_f32)
        # Re-unpack exact F32 values promoted to IEEE-754 f64 (matching Rust f32 as f64)
        exact_f64 = list(struct.unpack(f"<{len(vals_f32)}f", raw))
        start = len(payload)
        payload.extend(raw)
        end = len(payload)
        tensors_meta[name] = {"dtype": "F32", "shape": shape, "data_offsets": [start, end]}
        tensors_f64[name] = (shape, exact_f64)

    for m in range(NUM_ENSEMBLE):
        p = f"m{m}"
        # Layer 1: [HIDDEN_DIM, NUM_PROBES]
        w1: list[float] = []
        for h in range(HIDDEN_DIM):
            for j in range(NUM_PROBES):
                base = 0.08 * target_sign[j] if h < HIDDEN_DIM // 2 else -0.04 * target_sign[j]
                w1.append(base + rng.uniform(-0.025, 0.025))
        b1 = [rng.uniform(-0.05, 0.05) for _ in range(HIDDEN_DIM)]
        ln_w = [1.0 + rng.uniform(-0.05, 0.05) for _ in range(HIDDEN_DIM)]
        ln_b = [rng.uniform(-0.02, 0.02) for _ in range(HIDDEN_DIM)]

        # Layer 2: [NUM_CLASSES, HIDDEN_DIM] — strongly favors class 1 when target_sign aligns
        w2: list[float] = []
        for c in range(NUM_CLASSES):
            for h in range(HIDDEN_DIM):
                if c == 1:
                    val = 0.22 if h < HIDDEN_DIM // 2 else -0.10
                elif c == 0:
                    val = -0.12 if h < HIDDEN_DIM // 2 else 0.08
                else:
                    val = rng.uniform(-0.06, 0.06)
                w2.append(val + rng.uniform(-0.015, 0.015))
        b2 = [0.05 * (m - 1), 0.15, -0.05, -0.10]

        add_tensor(f"{p}.fc1.weight", [HIDDEN_DIM, NUM_PROBES], w1)
        add_tensor(f"{p}.fc1.bias", [HIDDEN_DIM], b1)
        add_tensor(f"{p}.ln1.weight", [HIDDEN_DIM], ln_w)
        add_tensor(f"{p}.ln1.bias", [HIDDEN_DIM], ln_b)
        add_tensor(f"{p}.fc2.weight", [NUM_CLASSES, HIDDEN_DIM], w2)
        add_tensor(f"{p}.fc2.bias", [NUM_CLASSES], b2)

        ensemble_spec.append(
            [
                {"type": "linear", "weight": f"{p}.fc1.weight", "bias": f"{p}.fc1.bias"},
                {"type": "layer_norm", "weight": f"{p}.ln1.weight", "bias": f"{p}.ln1.bias", "eps": "1e-5"},
                {"type": "activation", "fn": "gelu"},
                {"type": "linear", "weight": f"{p}.fc2.weight", "bias": f"{p}.fc2.bias"},
            ]
        )

    header_json = json.dumps(
        {"__metadata__": {"purpose": "synthetic-non-clinical-intraop-benchmark"}, **tensors_meta},
        separators=(",", ":"),
        sort_keys=True,
    ).encode("utf-8")
    raw_safetensors = struct.pack("<Q", len(header_json)) + header_json + bytes(payload)
    return raw_safetensors, ensemble_spec, tensors_f64


# ----------------------------------------------------------------------------
# Independent Pure-Python Reference Oracle (IEEE-754 f64)
# ----------------------------------------------------------------------------

def ref_forward_submodel(
    x: list[float],
    prefix: str,
    tensors: dict[str, tuple[list[int], list[float]]],
) -> list[float]:
    # Linear 1
    (out1, in1), w1 = tensors[f"{prefix}.fc1.weight"]
    _, b1 = tensors[f"{prefix}.fc1.bias"]
    h = []
    for o in range(out1):
        row_off = o * in1
        acc = 0.0
        for i in range(in1):
            acc += w1[row_off + i] * x[i]
        h.append(acc + b1[o])
    # LayerNorm
    _, ln_w = tensors[f"{prefix}.ln1.weight"]
    _, ln_b = tensors[f"{prefix}.ln1.bias"]
    d = float(len(h))
    mean = sum(h) / d
    var = sum((v - mean) ** 2 for v in h) / d
    inv_std = 1.0 / math.sqrt(var + 1e-5)
    h = [(v - mean) * inv_std * ln_w[i] + ln_b[i] for i, v in enumerate(h)]
    # GELU
    inv_sqrt2 = 1.0 / math.sqrt(2.0)
    h = [0.5 * v * (1.0 + math.erf(v * inv_sqrt2)) for v in h]
    # Linear 2
    (out2, in2), w2 = tensors[f"{prefix}.fc2.weight"]
    _, b2 = tensors[f"{prefix}.fc2.bias"]
    logits = []
    for o in range(out2):
        row_off = o * in2
        acc = 0.0
        for i in range(in2):
            acc += w2[row_off + i] * h[i]
        logits.append(acc + b2[o])
    return logits


def ref_softmax(logits: list[float], temperature: float) -> list[float]:
    scaled = [l / temperature for l in logits]
    m = max(scaled)
    exps = [math.exp(v - m) for v in scaled]
    s = sum(exps)
    return [e / s for e in exps]


def ref_ensemble_predict(
    probe_betas: dict[str, Decimal | None],
    feature_names: list[str],
    tensors: dict[str, tuple[list[int], list[float]]],
    temperature: float,
    min_covered: int,
    min_conf: float,
    min_margin: float,
) -> dict[str, Any]:
    x: list[float] = []
    covered = 0
    for name in feature_names:
        beta = probe_betas.get(name)
        if beta is None:
            x.append(0.0)
        else:
            covered += 1
            x.append(1.0 if float(beta) >= 0.5 else -1.0)

    sum_logits = [0.0] * NUM_CLASSES
    sum_probs = [0.0] * NUM_CLASSES
    for m in range(NUM_ENSEMBLE):
        l_k = ref_forward_submodel(x, f"m{m}", tensors)
        p_k = ref_softmax(l_k, temperature)
        for c in range(NUM_CLASSES):
            sum_logits[c] += l_k[c]
            sum_probs[c] += p_k[c]
    mean_logits = [v / NUM_ENSEMBLE for v in sum_logits]
    mean_probs = [v / NUM_ENSEMBLE for v in sum_probs]
    best_idx = max(range(NUM_CLASSES), key=lambda i: (mean_probs[i], -i))
    sorted_probs = sorted(mean_probs, reverse=True)
    conf = sorted_probs[0]
    margin = sorted_probs[0] - sorted_probs[1]
    reasons: list[str] = []
    if covered < min_covered:
        reasons.append("insufficient_covered_features")
    if conf < min_conf:
        reasons.append("low_confidence")
    if margin < min_margin:
        reasons.append("low_margin")
    return {
        "logits": mean_logits,
        "probabilities": mean_probs,
        "predictedIndex": best_idx,
        "predictedLabel": CLASS_LABELS[best_idx],
        "coveredFeatureCount": covered,
        "confidence": conf,
        "topMargin": margin,
        "abstained": bool(reasons),
        "abstentionReasons": reasons,
    }


def parse_pileup_map(raw: bytes) -> dict[tuple[str, int, str], tuple[str, int, int, int]]:
    out: dict[tuple[str, int, str], tuple[str, int, int, int]] = {}
    if not raw:
        return out
    for line in raw.decode("utf-8").splitlines():
        chrom, start_s, _end_s, frac, cov_s, mod_s, unmod_s, strand = line.split("\t")
        out[(chrom, int(start_s), strand)] = (frac, int(cov_s), int(mod_s), int(unmod_s))
    return out


def run_cli(moonwater_bin: Path, args: list[str]) -> tuple[bytes, float]:
    t0 = time.perf_counter()
    proc = subprocess.run([str(moonwater_bin), *args], capture_output=True, check=False)
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    if proc.returncode != 0:
        raise RuntimeError(
            f"moonwater {' '.join(args[:4])} failed (exit {proc.returncode}): "
            f"{proc.stderr.decode('utf-8', errors='replace')}"
        )
    return proc.stdout, elapsed_ms


def resolve_moonwater_bin(explicit: str | None) -> Path:
    if explicit:
        return Path(explicit).resolve()
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin:
        return Path(env_bin).resolve()
    for candidate in (
        REPO_ROOT / "target" / "release" / "moonwater",
        REPO_ROOT / "target" / "debug" / "moonwater",
    ):
        if candidate.is_file():
            return candidate
    subprocess.run(
        ["cargo", "build", "-p", "moonwater-cli", "--bin", "moonwater"],
        cwd=REPO_ROOT,
        check=True,
    )
    return REPO_ROOT / "target" / "debug" / "moonwater"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--moonwater-bin", default=None, help="Path to moonwater binary")
    parser.add_argument("--json-out", default=None, help="Optional path to write JSON results")
    args = parser.parse_args()

    mw_bin = resolve_moonwater_bin(args.moonwater_bin)

    # 0. Verify 14th curated recipe structural compatibility
    check_out, _ = run_cli(mw_bin, ["check-recipe", str(RECIPE_PATH), "--json"])
    check_doc = json.loads(check_out.decode("utf-8"))
    assert check_doc["composition"] == "compatible", f"recipe check failed: {check_doc}"

    # 1. Build synthetic 256-probe panel + frozen 3-submodel ensemble
    probes: list[tuple[str, int, int, str, int]] = []  # (chrom, start, end, name, ref_id)
    feature_names: list[str] = []
    for idx in range(NUM_PROBES):
        ref_id = idx % len(CHROMS)
        chrom = CHROMS[ref_id][0]
        pos = 1000 + (idx // len(CHROMS)) * 1000
        name = f"cg{idx + 1:06d}"
        probes.append((chrom, pos, pos + 1, name, ref_id))
        feature_names.append(name)

    model_bytes, ensemble_spec, tensors_f64 = build_synthetic_ensemble(seed=20261215)

    # Generate 9 sequential 5-minute BAM batches (5m..45m).
    # Probes unlock gradually across ticks to mimic sparse Nanopore intraoperative accrual.
    rng = random.Random(20261215)
    probe_order = list(range(NUM_PROBES))
    rng.shuffle(probe_order)

    # Allocate ~28 newly covered probes per 5-minute tick (plus re-coverage of already-seen probes)
    hdr = bam_header_bytes()
    all_raw_records: list[bytes] = []
    oracle_site_counts: dict[tuple[str, int, str], list[int]] = {}

    temperature = 1.25
    min_covered = 120
    min_conf = 0.80
    min_margin = 0.20

    with tempfile.TemporaryDirectory(prefix="mw-intraop-") as tmp:
        tmp_dir = Path(tmp)
        genome_path = tmp_dir / "genome.chrom.sizes"
        genome_path.write_text(
            "".join(f"{name}\t{length}\n" for name, length in CHROMS), encoding="utf-8"
        )
        probes_path = tmp_dir / "probes.bed"
        probes_path.write_text(
            "".join(f"{c}\t{s}\t{e}\t{n}\n" for c, s, e, n, _ in probes), encoding="utf-8"
        )
        slopped_path = tmp_dir / "probes.slopped.bed"
        run_cli(
            mw_bin,
            [
                "run",
                "moonwater.bed-slop",
                "--config",
                json.dumps({"left": 25, "right": 25, "strandAware": False}),
                "--input-port",
                f"intervals={probes_path}",
                "--input-port",
                f"genome={genome_path}",
                "--output",
                str(slopped_path),
            ],
        )

        model_path = tmp_dir / "synthetic-ensemble.safetensors"
        model_path.write_bytes(model_bytes)

        mlp_cfg_path = tmp_dir / "mlp-config.json"
        mlp_cfg_path.write_text(
            json.dumps(
                {
                    "format": "bed_values",
                    "ensembleModels": ensemble_spec,
                    "ensembleAggregation": "mean_probabilities",
                    "outputActivation": "softmax",
                    "temperature": str(temperature),
                    "featureEncoding": "bipolar_threshold",
                    "bipolarThreshold": "0.5",
                    "featureNames": feature_names,
                    "classLabels": CLASS_LABELS,
                    "sampleId": "intraop_biopsy_sim",
                    "featureNameColumn": 4,
                    "valueColumn": 5,
                    "missingFeaturePolicy": "zero",
                    "duplicateFeaturePolicy": "reject",
                    "abstention": {
                        "minCoveredFeatures": min_covered,
                        "minConfidence": f"{min_conf:.2f}",
                        "minMargin": f"{min_margin:.2f}",
                    },
                }
            ),
            encoding="utf-8",
        )

        cum_pileup_path = tmp_dir / "cumulative.pileup.bed"
        cum_pileup_path.write_bytes(b"")  # Monoid identity at t=0

        results: list[dict[str, Any]] = []
        read_counter = 0

        print("| Tick | Batch Reads | Covered Probes | Predicted Class | Confidence | Margin | Abstained | Monoid Exact | Max \\|Δprob\\| | Tick Latency (ms) |")
        print("| ---: | ---: | ---: | --- | ---: | ---: | --- | --- | ---: | ---: |")

        for tick_idx in range(NUM_TICKS):
            minute = (tick_idx + 1) * 5
            batch_records: list[bytes] = []

            # Pick newly discovered probes + extra depth reads on previously discovered probes
            start_slot = tick_idx * 26
            end_slot = min(NUM_PROBES, (tick_idx + 1) * 26)
            active_indices = list(probe_order[start_slot:end_slot])
            # Also add depth on up to 30 already-seen probes
            if start_slot > 0:
                re_sample = rng.sample(probe_order[:start_slot], k=min(30, start_slot))
                active_indices.extend(re_sample)

            for p_idx in active_indices:
                chrom, pos, _end, _name, ref_id = probes[p_idx]
                is_methylated_truth = p_idx < NUM_PROBES // 2
                # Emit 2 reads per active probe in this tick (mix of forward & reverse strands, 5mC + 5hmC)
                for _ in range(2):
                    read_counter += 1
                    is_rev = (read_counter % 2) == 1
                    # 21 bp read centered around the CpG site at offset 10
                    read_start = pos - 10
                    if not is_rev:
                        # Forward read: index 10 is 'C' (genomic '+' strand)
                        seq = "ATATATATAT" + "C" + "GATATATATA"
                        flag = 0
                        strand = "+"
                    else:
                        # Reverse read: BAM SEQ index 10 is 'G' -> orig_seq[10] = 'C' (genomic '-' strand)
                        seq = "ATATATATAT" + "G" + "TATATATATA"
                        flag = 16
                        strand = "-"

                    # Synthetic 5mC + 5hmC probability split summing cleanly above/below 128
                    if is_methylated_truth:
                        p_m = rng.randint(150, 220)
                        p_h = rng.randint(10, 30)
                    else:
                        p_m = rng.randint(0, 35)
                        p_h = rng.randint(0, 20)
                    combined = min(255, p_m + p_h)
                    mm_tag = "C+m?,0;C+h?,0;"
                    ml_bytes = [p_m, p_h]
                    rec = bam_record_bytes(
                        f"ont_read_{minute}m_{read_counter}",
                        flag,
                        ref_id,
                        read_start,
                        60,
                        seq,
                        mm_tag,
                        ml_bytes,
                    )
                    batch_records.append(rec)
                    all_raw_records.append(rec)

                    key = (chrom, pos, strand)
                    if key not in oracle_site_counts:
                        oracle_site_counts[key] = [0, 0]
                    if combined >= 128:
                        oracle_site_counts[key][0] += 1
                    else:
                        oracle_site_counts[key][1] += 1

            batch_bam_path = tmp_dir / f"batch_{minute}m.bam"
            batch_bam_path.write_bytes(bgzf_compress(hdr + b"".join(batch_records)))

            batch_pileup_path = tmp_dir / f"batch_{minute}m.pileup.bed"
            next_cum_path = tmp_dir / f"cum_{minute}m.pileup.bed"
            mapped_path = tmp_dir / f"mapped_{minute}m.bed"

            # --- Timed Moonwater incremental tick ---
            _, ms_pileup = run_cli(
                mw_bin,
                [
                    "run",
                    "moonwater.bam-mod-pileup",
                    "--config",
                    json.dumps({"base": "C", "modCodes": ["m", "h"], "minValidCov": 1}),
                    "--input",
                    str(batch_bam_path),
                    "--output",
                    str(batch_pileup_path),
                ],
            )
            _, ms_merge = run_cli(
                mw_bin,
                [
                    "run",
                    "moonwater.mod-pileup-merge",
                    "--config",
                    json.dumps({"minValidCov": 1, "chromOrder": "lexicographic"}),
                    "--input-port",
                    f"left={cum_pileup_path}",
                    "--input-port",
                    f"right={batch_pileup_path}",
                    "--output",
                    str(next_cum_path),
                ],
            )
            _, ms_map = run_cli(
                mw_bin,
                [
                    "run",
                    "moonwater.bed-map",
                    "--config",
                    json.dumps(
                        {
                            "operation": "mean",
                            "valueColumn": 4,
                            "emptyValue": ".",
                            "dropEmpty": False,
                            "chromMismatchPolicy": "reject",
                        }
                    ),
                    "--input-port",
                    f"targets={slopped_path}",
                    "--input-port",
                    f"values={next_cum_path}",
                    "--output",
                    str(mapped_path),
                ],
            )
            mlp_out, ms_mlp = run_cli(
                mw_bin,
                [
                    "run",
                    "moonwater.mlp-infer",
                    "--config-file",
                    str(mlp_cfg_path),
                    "--input-port",
                    f"model={model_path}",
                    "--input-port",
                    f"features={mapped_path}",
                ],
            )
            tick_ms = ms_pileup + ms_merge + ms_map + ms_mlp
            cum_pileup_path = next_cum_path

            # --- Monoid Exactness Verification vs monolithic bam-mod-pileup(1..=t) ---
            mono_bam_path = tmp_dir / f"mono_{minute}m.bam"
            mono_bam_path.write_bytes(bgzf_compress(hdr + b"".join(all_raw_records)))
            mono_pileup_bytes, _ = run_cli(
                mw_bin,
                [
                    "run",
                    "moonwater.bam-mod-pileup",
                    "--config",
                    json.dumps({"base": "C", "modCodes": ["m", "h"], "minValidCov": 1}),
                    "--input",
                    str(mono_bam_path),
                ],
            )
            inc_map = parse_pileup_map(cum_pileup_path.read_bytes())
            mono_map = parse_pileup_map(mono_pileup_bytes)
            assert inc_map == mono_map, f"tick {minute}m: incremental monoid != monolithic bam-mod-pileup!"

            # --- Independent Pure-Python Reference Oracle Verification ---
            probe_betas: dict[str, Decimal | None] = {}
            for chrom, pos, _end, name, _ref_id in probes:
                fracs: list[Decimal] = []
                for strand in ("+", "-"):
                    counts = oracle_site_counts.get((chrom, pos, strand))
                    if counts:
                        m_c, u_c = counts
                        fracs.append(
                            (Decimal(m_c) / Decimal(m_c + u_c)).quantize(QUANT6, rounding=ROUND_HALF_EVEN)
                        )
                if fracs:
                    probe_betas[name] = (sum(fracs) / Decimal(len(fracs))).quantize(
                        QUANT6, rounding=ROUND_HALF_EVEN
                    )
                else:
                    probe_betas[name] = None

            ref_pred = ref_ensemble_predict(
                probe_betas,
                feature_names,
                tensors_f64,
                temperature,
                min_covered,
                min_conf,
                min_margin,
            )
            mw_doc = json.loads(mlp_out.decode("utf-8"))
            mw_pred = mw_doc["predictions"][0]

            max_d_logit = max(
                abs(float(a) - b) for a, b in zip(mw_pred["logits"], ref_pred["logits"])
            )
            max_d_prob = max(
                abs(float(a) - b)
                for a, b in zip(mw_pred["probabilities"], ref_pred["probabilities"])
            )
            assert max_d_logit < 1e-6, f"tick {minute}m: logit drift {max_d_logit}"
            assert max_d_prob < 1e-6, f"tick {minute}m: prob drift {max_d_prob}"
            assert mw_pred["predictedIndex"] == ref_pred["predictedIndex"]
            assert mw_pred["predictedLabel"] == ref_pred["predictedLabel"]
            assert mw_pred["coveredFeatureCount"] == ref_pred["coveredFeatureCount"]
            assert mw_pred["abstained"] == ref_pred["abstained"]
            assert mw_pred["abstentionReasons"] == ref_pred["abstentionReasons"]

            row = {
                "minute": minute,
                "batchReads": len(batch_records),
                "coveredProbes": mw_pred["coveredFeatureCount"],
                "predictedLabel": mw_pred["predictedLabel"],
                "confidence": mw_pred["confidence"],
                "topMargin": mw_pred["topMargin"],
                "abstained": mw_pred["abstained"],
                "abstentionReasons": mw_pred["abstentionReasons"],
                "monoidExact": True,
                "maxDeltaLogit": max_d_logit,
                "maxDeltaProb": max_d_prob,
                "tickLatencyMs": round(tick_ms, 2),
                "breakdownMs": {
                    "bamModPileup": round(ms_pileup, 2),
                    "modPileupMerge": round(ms_merge, 2),
                    "bedMap": round(ms_map, 2),
                    "mlpInfer": round(ms_mlp, 2),
                },
            }
            results.append(row)
            print(
                f"| {minute}m | {len(batch_records)} | {mw_pred['coveredFeatureCount']}/{NUM_PROBES} | "
                f"`{mw_pred['predictedLabel']}` | {mw_pred['confidence']} | {mw_pred['topMargin']} | "
                f"{'YES' if mw_pred['abstained'] else 'NO'} | PASS | {max_d_prob:.2e} | {tick_ms:.1f} |"
            )

        # Assert intraoperative abstention trajectory: early sparse biopsy abstains, late biopsy classifies cleanly
        assert results[0]["abstained"] is True, "expected early 5m sparse tick to abstain"
        assert results[-1]["abstained"] is False, "expected 45m accumulated tick to classify without abstaining"
        assert results[-1]["predictedLabel"] == "SYNTH_CNS_BETA"

        if args.json_out:
            Path(args.json_out).write_text(
                json.dumps(
                    {
                        "schemaVersion": "1",
                        "scientificValidation": "not-provided",
                        "note": "Synthetic non-clinical intraoperative Nanopore methylation benchmark (ADR-0018 Phase 1).",
                        "ticks": results,
                    },
                    indent=2,
                )
                + "\n",
                encoding="utf-8",
            )

    print(
        "\nPASS: All 9 intraoperative ticks (5m -> 45m) verified for exact monoid equivalence, "
        "<1e-6 ensemble numerical parity vs independent Python oracle, and abstention trajectory."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
