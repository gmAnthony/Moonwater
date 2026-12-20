#!/usr/bin/env python3
"""Track 4 v1.7.0 multi-architecture numerical, calibration & soak suite for `moonwater.mlp-infer@1.0.0`.

Zero third-party Python dependencies (Python 3.10+ stdlib only).
Independently implements the `specs/tools/mlp-infer-v1.md` v1.0.0 IEEE-754 `f64`
contract and checks byte-for-byte parity against `moonwater run moonwater.mlp-infer@1.0.0`,
both Nanopore 1.0.0 recipes, ADR-0008 receipts, PHI-safe ADR-0010 errors, and
(when a 1.0.0 or caller-supplied WASM binary is available) `moonwater-abi-v2` +
`moonwater-stream-v1` (0 host imports, chunk invariance).

Scientific honesty notice:
  Every tool and recipe retains `scientificValidation: "not-provided"`.
  Zero clinical weights are shipped; all models and BAMs here are synthetic
  non-clinical fixtures verifying numerical equivalence and contract conformance.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import random
import struct
import subprocess
import sys
import tempfile
import zlib
from dataclasses import asdict, dataclass
from decimal import Decimal, ROUND_HALF_EVEN
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
TOOL_REF = "moonwater.mlp-infer@1.0.0"
RECIPE_INTRAOP = REPO_ROOT / "recipes" / "nanopore-intraoperative-methylation-step.json"
RECIPE_NP_MLP = REPO_ROOT / "recipes" / "nanopore-methylation-to-mlp-infer.json"

QUANT_6 = Decimal("0.000001")
SQRT_2_OVER_PI = math.sqrt(2.0 / math.pi)
INV_SQRT_2 = 1.0 / math.sqrt(2.0)

BGZF_EOF_BLOCK = bytes.fromhex(
    "1f8b08040000000000ff0600424302001b0003000000000000000000"
)
CIGAR_OP_MAP = {"M": 0, "I": 1, "D": 2, "N": 3, "S": 4, "H": 5, "P": 6, "=": 7, "X": 8}

PHI_SENTINELS = (
    "PATIENT_MRN_9948210",
    "ACGTACGT_PHI_SEQ",
    "SECRET_BARCODE_99",
    "HOSPITAL_CLINIC_X",
)


@dataclass(frozen=True)
class SoakRecord:
    group: str
    case_id: str
    status: str
    detail: str


class OracleError(Exception):
    def __init__(self, exit_code: int, kind: str, message: str) -> None:
        super().__init__(message)
        self.exit_code = exit_code
        self.kind = kind


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def format_f64_6(x: float) -> str:
    if not math.isfinite(x):
        raise OracleError(2, "non_finite_output", f"non-finite value {x!r}")
    d = Decimal.from_float(x).quantize(QUANT_6, rounding=ROUND_HALF_EVEN)
    s = f"{d:.6f}"
    return "0.000000" if s == "-0.000000" else s


def sigmoid_f64(x: float) -> float:
    if x >= 0.0:
        return 1.0 / (1.0 + math.exp(-x))
    ex = math.exp(x)
    return ex / (1.0 + ex)


def apply_activation(x: float, fn_name: str) -> float:
    if fn_name == "relu":
        return x if x > 0.0 else 0.0
    if fn_name == "sigmoid":
        return sigmoid_f64(x)
    if fn_name == "tanh":
        return math.tanh(x)
    if fn_name == "gelu_tanh":
        return 0.5 * x * (1.0 + math.tanh(SQRT_2_OVER_PI * (x + 0.044715 * x * x * x)))
    if fn_name == "gelu":
        return 0.5 * x * (1.0 + math.erf(x * INV_SQRT_2))
    raise OracleError(3, "invalid_config", f"unsupported activation {fn_name}")


def make_safetensors(tensors: list[tuple[str, str, list[int], list[float]]]) -> bytes:
    header: dict[str, Any] = {}
    payload = bytearray()
    for name, dtype, shape, vals in tensors:
        start = len(payload)
        fmt = "<f" if dtype == "F32" else "<d"
        for v in vals:
            payload.extend(struct.pack(fmt, v))
        end = len(payload)
        header[name] = {"dtype": dtype, "shape": shape, "data_offsets": [start, end]}
    hbytes = json.dumps(header, separators=(",", ":"), sort_keys=True).encode("utf-8")
    return struct.pack("<Q", len(hbytes)) + hbytes + bytes(payload)


def parse_safetensors_oracle(
    raw: bytes,
) -> tuple[str, dict[str, tuple[list[int], list[float]]]]:
    if len(raw) < 8:
        raise OracleError(2, "malformed_safetensors", "shorter than 8 bytes")
    (header_len,) = struct.unpack("<Q", raw[:8])
    if header_len == 0 or header_len > len(raw) - 8:
        raise OracleError(2, "malformed_safetensors", "header len out of bounds")
    header = json.loads(raw[8 : 8 + header_len].decode("utf-8"))
    payload = raw[8 + header_len :]
    tensors: dict[str, tuple[list[int], list[float]]] = {}
    for name, desc in header.items():
        if name == "__metadata__":
            continue
        dtype = desc["dtype"]
        shape = desc["shape"]
        start, end = desc["data_offsets"]
        if dtype not in ("F32", "F64"):
            raise OracleError(2, "unsupported_dtype", f"unsupported dtype {dtype}")
        count = 1
        for d in shape:
            count *= d
        fmt = f"<{count}{'f' if dtype == 'F32' else 'd'}"
        vals = list(struct.unpack(fmt, payload[start:end]))
        for v in vals:
            if not math.isfinite(v):
                raise OracleError(2, "non_finite_weight", f"non-finite weight in {name}")
        tensors[name] = (shape, vals)
    return sha256_hex(raw), tensors


def forward_stack_oracle(
    vec: list[float],
    layers: list[dict[str, Any]],
    tensors: dict[str, tuple[list[int], list[float]]],
) -> list[float]:
    cur = list(vec)
    for layer in layers:
        ltype = layer["type"]
        if ltype == "linear":
            (out_f, in_f), w_vals = tensors[layer["weight"]]
            b_name = layer.get("bias")
            b_vals = tensors[b_name][1] if b_name is not None else None
            nxt: list[float] = []
            for o in range(out_f):
                acc = 0.0
                base = o * in_f
                for i in range(in_f):
                    acc += w_vals[base + i] * cur[i]
                if b_vals is not None:
                    acc += b_vals[o]
                if not math.isfinite(acc):
                    raise OracleError(2, "non_finite_output", "non-finite linear output")
                nxt.append(acc)
            cur = nxt
        elif ltype == "layer_norm":
            eps = float(layer.get("eps", 1e-5))
            d = float(len(cur))
            mean = 0.0
            for v in cur:
                mean += v
            mean /= d
            var_sum = 0.0
            for v in cur:
                diff = v - mean
                var_sum += diff * diff
            inv_std = 1.0 / math.sqrt(var_sum / d + eps)
            w_vals = tensors[layer["weight"]][1] if layer.get("weight") is not None else None
            b_vals = tensors[layer["bias"]][1] if layer.get("bias") is not None else None
            nxt = []
            for i, v in enumerate(cur):
                y = (v - mean) * inv_std
                if w_vals is not None:
                    y *= w_vals[i]
                if b_vals is not None:
                    y += b_vals[i]
                if not math.isfinite(y):
                    raise OracleError(2, "non_finite_output", "non-finite layer_norm output")
                nxt.append(y)
            cur = nxt
        elif ltype == "batch_norm":
            eps = float(layer.get("eps", 1e-5))
            rm = tensors[layer["runningMean"]][1]
            rv = tensors[layer["runningVar"]][1]
            for v in rv:
                if v < 0.0:
                    raise OracleError(2, "invalid_batch_norm_var", "negative runningVar")
            w_vals = tensors[layer["weight"]][1] if layer.get("weight") is not None else None
            b_vals = tensors[layer["bias"]][1] if layer.get("bias") is not None else None
            nxt = []
            for i, v in enumerate(cur):
                y = (v - rm[i]) / math.sqrt(rv[i] + eps)
                if w_vals is not None:
                    y *= w_vals[i]
                if b_vals is not None:
                    y += b_vals[i]
                if not math.isfinite(y):
                    raise OracleError(2, "non_finite_output", "non-finite batch_norm output")
                nxt.append(y)
            cur = nxt
        elif ltype == "activation":
            fn = layer["fn"]
            nxt = []
            for v in cur:
                y = apply_activation(v, fn)
                if not math.isfinite(y):
                    raise OracleError(2, "non_finite_output", "non-finite activation output")
                nxt.append(y)
            cur = nxt
        else:
            raise OracleError(3, "invalid_config", f"unknown layer type {ltype}")
    return cur


def apply_out_act(
    logits: list[float], output_activation: str, temperature: float
) -> list[float] | None:
    if output_activation == "none":
        return None
    scaled = [l if temperature == 1.0 else (l / temperature) for l in logits]
    for v in scaled:
        if not math.isfinite(v):
            raise OracleError(2, "non_finite_output", "non-finite scaled logit")
    if output_activation == "softmax":
        m = max(scaled)
        exps = [math.exp(v - m) for v in scaled]
        s = sum(exps)
        probs = [e / s for e in exps]
        for p in probs:
            if not math.isfinite(p):
                raise OracleError(2, "non_finite_output", "non-finite softmax prob")
        return probs
    if output_activation == "sigmoid":
        probs = [sigmoid_f64(v) for v in scaled]
        for p in probs:
            if not math.isfinite(p):
                raise OracleError(2, "non_finite_output", "non-finite sigmoid prob")
        return probs
    raise OracleError(3, "invalid_config", f"bad outputActivation {output_activation}")


def infer_oracle(
    model_bytes: bytes, features_bytes: bytes, config: dict[str, Any]
) -> bytes:
    model_sha, tensors = parse_safetensors_oracle(model_bytes)
    if "ensembleModels" in config and config["ensembleModels"] is not None:
        stacks: list[list[dict[str, Any]]] = config["ensembleModels"]
    else:
        stacks = [config["layers"]]

    dims: list[tuple[int, int]] = []
    for stack in stacks:
        in_dim: int | None = None
        cur_dim: int | None = None
        for layer in stack:
            ltype = layer["type"]
            if ltype == "linear":
                out_f, in_f = tensors[layer["weight"]][0]
                if cur_dim is None:
                    in_dim = in_f
                elif cur_dim != in_f:
                    raise OracleError(2, "shape_mismatch", "linear shape mismatch")
                cur_dim = out_f
            elif ltype == "layer_norm":
                for k in ("weight", "bias"):
                    if layer.get(k) is not None:
                        d = tensors[layer[k]][0][0]
                        if cur_dim is None:
                            in_dim = cur_dim = d
                        elif cur_dim != d:
                            raise OracleError(2, "shape_mismatch", "ln shape mismatch")
            elif ltype == "batch_norm":
                d = tensors[layer["runningMean"]][0][0]
                if cur_dim is None:
                    in_dim = cur_dim = d
                elif cur_dim != d:
                    raise OracleError(2, "shape_mismatch", "bn shape mismatch")
        assert in_dim is not None and cur_dim is not None
        dims.append((in_dim, cur_dim))
    input_dim, output_dim = dims[0]
    for d in dims[1:]:
        if d != (input_dim, output_dim):
            raise OracleError(2, "shape_mismatch", "ensemble dim mismatch")

    fmt = config.get("format", "tsv")
    out_act = config.get("outputActivation", "softmax")
    ens_agg = config.get("ensembleAggregation", "mean_probabilities")
    temperature = float(config.get("temperature", 1.0))
    feat_enc = config.get("featureEncoding", "raw")
    bipolar_thr = float(config.get("bipolarThreshold", 0.5))
    abst_cfg = config.get("abstention")
    feat_names = config.get("featureNames")
    class_labels = config.get("classLabels")
    sample_id_cfg = config.get("sampleId", "sample_1")
    feat_col = config.get("featureNameColumn", 4)
    val_col = config.get("valueColumn", 5)
    missing_pol = config.get("missingFeaturePolicy", "reject")
    dup_pol = config.get("duplicateFeaturePolicy", "reject")

    text = features_bytes.decode("utf-8")
    lines = [ln.rstrip("\r") for ln in text.split("\n")]
    if text.endswith("\n"):
        lines.pop()

    samples: list[tuple[str, list[float], int]] = []
    if fmt == "tsv":
        header = lines[0].split("\t")
        col_map = {n: i for i, n in enumerate(header[1:], start=1)}
        selected = (
            [col_map[n] for n in feat_names]
            if feat_names is not None
            else list(range(1, len(header)))
        )
        for line in lines[1:]:
            if not line:
                continue
            cols = line.split("\t")
            vec = []
            for idx in selected:
                v = float(cols[idx])
                if feat_enc == "bipolar_threshold":
                    v = 1.0 if v >= bipolar_thr else -1.0
                vec.append(v)
            samples.append((cols[0], vec, len(vec)))
    elif fmt == "bed_values":
        assert feat_names is not None
        name_to_idx = {n: i for i, n in enumerate(feat_names)}
        vals = [0.0] * input_dim
        seen = [False] * input_dim
        covered = [False] * input_dim
        for line in lines:
            if (
                not line
                or line.startswith("#")
                or line == "track"
                or line.startswith(("track ", "track\t"))
                or line == "browser"
                or line.startswith(("browser ", "browser\t"))
            ):
                continue
            cols = line.split("\t")
            fname = cols[feat_col - 1]
            raw_v = cols[val_col - 1]
            if fname in name_to_idx:
                idx = name_to_idx[fname]
                if seen[idx] and dup_pol == "reject":
                    raise OracleError(2, "duplicate_feature", f"dup {fname}")
                if raw_v == ".":
                    if missing_pol == "reject":
                        raise OracleError(2, "missing_feature_value", f"missing . {fname}")
                    val, is_obs = 0.0, False
                else:
                    parsed = float(raw_v)
                    val = (
                        (1.0 if parsed >= bipolar_thr else -1.0)
                        if feat_enc == "bipolar_threshold"
                        else parsed
                    )
                    is_obs = True
                vals[idx] = val
                seen[idx] = True
                covered[idx] = is_obs
        for i, s in enumerate(seen):
            if not s and missing_pol == "reject":
                raise OracleError(2, "missing_feature", f"missing {feat_names[i]}")
        samples.append((sample_id_cfg, vals, sum(1 for c in covered if c)))
    else:
        raise OracleError(3, "invalid_config", f"unsupported format {fmt}")

    preds: list[dict[str, Any]] = []
    for sid, vec, cov_count in samples:
        if len(stacks) == 1:
            logits = forward_stack_oracle(vec, stacks[0], tensors)
            probs = apply_out_act(logits, out_act, temperature)
        else:
            m = float(len(stacks))
            sum_logits = [0.0] * output_dim
            sum_probs = (
                [0.0] * output_dim
                if ens_agg == "mean_probabilities" and out_act != "none"
                else None
            )
            for stack in stacks:
                lk = forward_stack_oracle(vec, stack, tensors)
                for i in range(output_dim):
                    sum_logits[i] += lk[i]
                if sum_probs is not None:
                    pk = apply_out_act(lk, out_act, temperature)
                    assert pk is not None
                    for i in range(output_dim):
                        sum_probs[i] += pk[i]
            logits = [s / m for s in sum_logits]
            if sum_probs is not None:
                probs = [s / m for s in sum_probs]
            else:
                probs = apply_out_act(logits, out_act, temperature)

        rank_scores = (
            probs
            if (len(stacks) > 1 and ens_agg == "mean_probabilities" and probs is not None)
            else logits
        )
        best_idx = 0
        best_val = rank_scores[0]
        for idx in range(1, len(rank_scores)):
            if rank_scores[idx] > best_val:
                best_val = rank_scores[idx]
                best_idx = idx
        pred_label = class_labels[best_idx] if class_labels is not None else None
        entry: dict[str, Any] = {
            "logits": [format_f64_6(v) for v in logits],
            "predictedIndex": best_idx,
            "predictedLabel": pred_label,
            "probabilities": [format_f64_6(v) for v in probs] if probs is not None else None,
            "sampleId": sid,
        }
        if abst_cfg is not None:
            conf_scores = probs if probs is not None else logits
            top1 = -math.inf
            top2 = -math.inf
            for v in conf_scores:
                if v >= top1:
                    top2 = top1
                    top1 = v
                elif v > top2:
                    top2 = v
            confidence = top1
            top_margin = (top1 - top2) if len(conf_scores) >= 2 else 0.0
            min_cov = int(abst_cfg.get("minCoveredFeatures", 0))
            min_conf = float(abst_cfg.get("minConfidence", 0.0))
            min_margin = float(abst_cfg.get("minMargin", 0.0))
            reasons: list[str] = []
            if cov_count < min_cov:
                reasons.append("insufficient_covered_features")
            if confidence < min_conf:
                reasons.append("low_confidence")
            if top_margin < min_margin:
                reasons.append("low_margin")
            entry["abstained"] = bool(reasons)
            entry["abstentionReasons"] = reasons
            entry["confidence"] = format_f64_6(confidence)
            entry["coveredFeatureCount"] = cov_count
            entry["topMargin"] = format_f64_6(top_margin)
        preds.append(entry)

    report = {
        "classLabels": class_labels,
        "inputDim": input_dim,
        "modelSha256": model_sha,
        "outputActivation": out_act,
        "outputDim": output_dim,
        "predictions": preds,
        "sampleCount": len(preds),
    }
    return (json.dumps(report, separators=(",", ":"), sort_keys=True) + "\n").encode("utf-8")


# ---------------------------------------------------------------------------
# Pure-Python BGZF SAMv1 BAM builder for 4-tick Nanopore simulation
# ---------------------------------------------------------------------------


def _bgzf_block(payload: bytes) -> bytes:
    assert len(payload) <= 65280
    comp = zlib.compressobj(level=6, method=zlib.DEFLATED, wbits=-15)
    body = comp.compress(payload) + comp.flush()
    bsize = 18 + len(body) + 8 - 1
    header = struct.pack("<BBBBIBBHHBBH", 0x1F, 0x8B, 0x08, 0x04, 0, 0, 255, 6, 66, 67, 2, bsize)
    crc = zlib.crc32(payload) & 0xFFFFFFFF
    return header + body + struct.pack("<II", crc, len(payload))


def _encode_seq(seq: str) -> bytes:
    lut = {"=": 0, "A": 1, "C": 2, "M": 3, "G": 4, "R": 5, "S": 6, "V": 7, "T": 8, "W": 9, "Y": 10, "H": 11, "K": 12, "D": 13, "B": 14, "N": 15}
    out = bytearray()
    for i in range(0, len(seq), 2):
        hi = lut[seq[i]]
        lo = lut[seq[i + 1]] if i + 1 < len(seq) else 0
        out.append((hi << 4) | lo)
    return bytes(out)


def _encode_bam_record(
    qname: str,
    ref_id: int,
    pos0: int,
    seq: str,
    mm: str,
    ml: list[int],
    mapq: int = 60,
    flag: int = 0,
) -> bytes:
    qn = qname.encode("ascii") + b"\x00"
    cigar = struct.pack("<I", (len(seq) << 4) | CIGAR_OP_MAP["M"])
    enc_seq = _encode_seq(seq)
    qual = bytes([40] * len(seq))
    aux = (
        b"MMZ" + mm.encode("ascii") + b"\x00"
        + b"MLBC" + struct.pack("<I", len(ml)) + bytes(ml)
    )
    bin_val = 4681
    l_seq = len(seq)
    # Exact SAMv1 §4.2 32-byte fixed header:
    # refID(i32), pos(i32), l_read_name(u8), mapq(u8), bin(u16), n_cigar_op(u16),
    # flag(u16), l_seq(u32), next_refID(i32), next_pos(i32), tlen(i32)
    fixed = struct.pack(
        "<iiBBHHHIiii",
        ref_id,
        pos0,
        len(qn),
        mapq,
        bin_val,
        1,
        flag,
        l_seq,
        -1,
        -1,
        0,
    )
    rec = fixed + qn + cigar + enc_seq + qual + aux
    return struct.pack("<I", len(rec)) + rec


def build_bgzf_bam(header_text: str, refs: list[tuple[str, int]], recs: list[bytes]) -> bytes:
    hb = header_text.encode("ascii")
    raw = bytearray(b"BAM\x01")
    raw.extend(struct.pack("<I", len(hb)))
    raw.extend(hb)
    raw.extend(struct.pack("<I", len(refs)))
    for name, length in refs:
        nb = name.encode("ascii") + b"\x00"
        raw.extend(struct.pack("<I", len(nb)))
        raw.extend(nb)
        raw.extend(struct.pack("<I", length))
    for r in recs:
        raw.extend(r)
    blocks = bytearray()
    for off in range(0, len(raw), 65280):
        blocks.extend(_bgzf_block(bytes(raw[off : off + 65280])))
    blocks.extend(BGZF_EOF_BLOCK)
    return bytes(blocks)


def resolve_moonwater(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit)
        if not p.is_file():
            raise FileNotFoundError(f"moonwater binary not found: {p}")
        return p
    for cand in (
        Path(os.environ["MOONWATER_BIN"]) if "MOONWATER_BIN" in os.environ else None,
        Path("/tmp/mw-target-s3/release/moonwater"),
        Path("/tmp/mw-target-s3/debug/moonwater"),
        REPO_ROOT / "target" / "release" / "moonwater",
        REPO_ROOT / "target" / "debug" / "moonwater",
    ):
        if cand is not None and cand.is_file():
            return cand
    raise FileNotFoundError("Could not locate moonwater CLI binary; pass --cli-bin")


def resolve_wasm_100(explicit: str | None) -> tuple[Path | None, str]:
    if explicit:
        p = Path(explicit)
        if not p.is_file():
            return None, f"explicit wasm not found: {p}"
        return p, "explicit"
    sealed_100 = (
        REPO_ROOT
        / "web"
        / "public"
        / "catalog"
        / "assets"
        / "moonwater.mlp-infer"
        / "1.0.0"
        / "moonwater_mlp_infer_wasm.wasm"
    )
    if sealed_100.is_file():
        return sealed_100, "sealed-1.0.0"
    fresh_s3 = Path(
        "/tmp/mw-target-s3/wasm32-unknown-unknown/release/moonwater_mlp_infer_wasm.wasm"
    )
    if fresh_s3.is_file():
        return fresh_s3, "fresh-build-1.0.0"
    fresh_repo = (
        REPO_ROOT
        / "target"
        / "wasm32-unknown-unknown"
        / "release"
        / "moonwater_mlp_infer_wasm.wasm"
    )
    if fresh_repo.is_file():
        return fresh_repo, "repo-target-build"
    return None, "skipped (no 1.0.0 wasm built or sealed yet; only 0.1.0 sealed asset present)"


def run_cli_infer(
    mw: Path, model_path: Path, feat_path: Path, config_raw: str | dict[str, Any]
) -> subprocess.CompletedProcess[bytes]:
    cfg_str = (
        config_raw
        if isinstance(config_raw, str)
        else json.dumps(config_raw, separators=(",", ":"), sort_keys=True)
    )
    return subprocess.run(
        [
            str(mw),
            "run",
            TOOL_REF,
            "--config",
            cfg_str,
            "--input-port",
            f"model={model_path}",
            "--input-port",
            f"features={feat_path}",
        ],
        capture_output=True,
        check=False,
    )


def assert_clean_numerics(stdout: bytes, case_id: str) -> None:
    txt = stdout.decode("utf-8")
    for bad in ("NaN", "Infinity", '"-inf"', '"inf"', '"-0.000000"'):
        if bad in txt:
            raise AssertionError(f"{case_id}: forbidden token {bad} in output: {txt}")


def check_adr0010_error(
    proc: subprocess.CompletedProcess[bytes],
    expected_exit: int,
    expected_kind: str | None,
    case_id: str,
) -> None:
    if proc.returncode != expected_exit:
        raise AssertionError(
            f"{case_id}: expected exit {expected_exit}, got {proc.returncode}, stderr={proc.stderr.decode(errors='replace')}"
        )
    if proc.stdout != b"":
        raise AssertionError(f"{case_id}: expected 0 stdout bytes on error, got {len(proc.stdout)}")
    stderr_txt = proc.stderr.decode("utf-8", errors="replace")
    if "panicked at" in stderr_txt or "RUST_BACKTRACE" in stderr_txt:
        raise AssertionError(f"{case_id}: panic detected in stderr: {stderr_txt}")
    for s in PHI_SENTINELS:
        if s in stderr_txt or s in proc.stdout.decode("utf-8", errors="replace"):
            raise AssertionError(f"{case_id}: PHI sentinel leak `{s}` detected!")
    if not proc.stderr.endswith(b"\n"):
        raise AssertionError(f"{case_id}: stderr missing trailing LF")
    parsed = json.loads(stderr_txt)
    canonical = (json.dumps(parsed, sort_keys=True, separators=(",", ":")) + "\n").encode("utf-8")
    if proc.stderr != canonical:
        raise AssertionError(f"{case_id}: stderr not canonical ADR-0010 JSON: {stderr_txt}")
    if parsed.get("exitCode") != expected_exit:
        raise AssertionError(f"{case_id}: exitCode mismatch: {parsed}")
    if expected_kind is not None and parsed.get("kind") != expected_kind:
        raise AssertionError(f"{case_id}: expected kind={expected_kind}, got {parsed.get('kind')}")


def run_wasm_parity(
    wasm_path: Path, cases: list[tuple[str, bytes, bytes, dict[str, Any], bytes]]
) -> None:
    js = r"""
const fs = require("fs");
const wasmBytes = fs.readFileSync(process.argv[1]);
const spec = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));

function encodeV2(ports) {
  const ordered = [...ports].sort((a, b) => Buffer.compare(Buffer.from(a[0]), Buffer.from(b[0])));
  let total = 4;
  for (const [n, d] of ordered) total += 4 + Buffer.byteLength(n) + 4 + d.length;
  const out = Buffer.alloc(total);
  let pos = 0;
  out.writeUInt32LE(ordered.length, pos); pos += 4;
  for (const [n, d] of ordered) {
    const nb = Buffer.from(n, "utf8");
    out.writeUInt32LE(nb.length, pos); pos += 4;
    nb.copy(out, pos); pos += nb.length;
    out.writeUInt32LE(d.length, pos); pos += 4;
    d.copy(out, pos); pos += d.length;
  }
  return out;
}

(async () => {
  const mod = await WebAssembly.compile(wasmBytes);
  const imports = WebAssembly.Module.imports(mod);
  if (imports.length !== 0) throw new Error(`expected 0 host imports, got ${imports.length}`);
  const inst = await WebAssembly.instantiate(mod, {});
  const ex = inst.exports;
  if (ex.mw_abi_version() !== 2) throw new Error("abi version != 2");
  if (ex.mw_stream_abi_version() !== 1) throw new Error("stream abi version != 1");

  const readOut = () => Buffer.from(new Uint8Array(ex.memory.buffer, ex.mw_output_ptr(), ex.mw_output_len()));
  const allocWrite = (buf) => {
    const ptr = ex.mw_alloc(buf.length);
    if (buf.length > 0) new Uint8Array(ex.memory.buffer, ptr, buf.length).set(buf);
    return ptr;
  };
  if (ex.mw_stream_port_order() !== 0) throw new Error("port order failed");
  if (readOut().toString("utf8") !== '["model","features"]') throw new Error("bad port order");

  for (const c of spec) {
    const modelBuf = Buffer.from(c.modelHex, "hex");
    const featBuf = Buffer.from(c.featuresHex, "hex");
    const cfgBuf = Buffer.from(c.configJson, "utf8");
    const expected = Buffer.from(c.expectedHex, "hex");

    const env = encodeV2([["model", modelBuf], ["features", featBuf]]);
    const ep = allocWrite(env), cp = allocWrite(cfgBuf);
    const st = ex.mw_execute(ep, env.length, cp, cfgBuf.length);
    ex.mw_dealloc(ep, env.length); ex.mw_dealloc(cp, cfgBuf.length);
    if (st !== 0) throw new Error(`${c.label}: abi-v2 status=${st} ${readOut().toString()}`);
    if (!readOut().equals(expected)) throw new Error(`${c.label}: abi-v2 byte mismatch`);

    for (const chunkSize of [13, 65536]) {
      const cp2 = allocWrite(cfgBuf), mp = allocWrite(Buffer.from("{}", "utf8"));
      if (ex.mw_stream_begin(cp2, cfgBuf.length, mp, 2) !== 0) throw new Error(`${c.label}: stream_begin failed`);
      ex.mw_dealloc(cp2, cfgBuf.length); ex.mw_dealloc(mp, 2);
      for (const [pname, pbuf] of [["model", modelBuf], ["features", featBuf]]) {
        const pnBuf = Buffer.from(pname, "utf8"), pnp = allocWrite(pnBuf);
        for (let off = 0; off < pbuf.length; off += chunkSize) {
          const chunk = pbuf.subarray(off, Math.min(off + chunkSize, pbuf.length));
          const chp = allocWrite(chunk);
          const stP = ex.mw_stream_push(pnp, pnBuf.length, chp, chunk.length);
          ex.mw_dealloc(chp, chunk.length);
          if (stP !== 0) throw new Error(`${c.label}: push ${pname} chunk=${chunkSize} failed ${readOut().toString()}`);
        }
        const stE = ex.mw_stream_end_port(pnp, pnBuf.length);
        ex.mw_dealloc(pnp, pnBuf.length);
        if (stE !== 0) throw new Error(`${c.label}: end_port ${pname} failed ${readOut().toString()}`);
      }
      if (ex.mw_stream_finish() !== 0) throw new Error(`${c.label}: stream_finish failed ${readOut().toString()}`);
      if (!readOut().equals(expected)) throw new Error(`${c.label}: stream chunk=${chunkSize} mismatch`);
    }
  }
  console.log(`PASS WASM ${spec.length}`);
})().catch((e) => { console.error(e); process.exit(1); });
"""
    payload = [
        {
            "label": label,
            "modelHex": m.hex(),
            "featuresHex": f.hex(),
            "configJson": json.dumps(cfg, separators=(",", ":"), sort_keys=True),
            "expectedHex": exp.hex(),
        }
        for label, m, f, cfg, exp in cases
    ]
    with tempfile.TemporaryDirectory() as td:
        sp = Path(td) / "cases.json"
        sp.write_text(json.dumps(payload), encoding="utf-8")
        proc = subprocess.run(["node", "-e", js, str(wasm_path), str(sp)], capture_output=True, text=True, check=False)
        if proc.returncode != 0:
            raise AssertionError(f"WASM parity failed: {proc.stdout}\n{proc.stderr}")


def run_soak(cli_bin: str | None = None, wasm_path: str | None = None) -> dict[str, Any]:
    mw = resolve_moonwater(cli_bin)
    rng = random.Random(20261220)
    records: list[SoakRecord] = []
    wasm_cases: list[tuple[str, bytes, bytes, dict[str, Any], bytes]] = []

    with tempfile.TemporaryDirectory(prefix="mw-v170-mlp-soak-") as td:
        work = Path(td)

        def check_case(
            group: str,
            case_id: str,
            model_bytes: bytes,
            feat_bytes: bytes,
            cfg: dict[str, Any],
            *,
            add_wasm: bool = False,
            detail: str = "byte-exact vs Python f64 oracle",
        ) -> dict[str, Any]:
            mp = work / f"{case_id}.safetensors"
            fp = work / f"{case_id}.feat"
            mp.write_bytes(model_bytes)
            fp.write_bytes(feat_bytes)
            expected = infer_oracle(model_bytes, feat_bytes, cfg)
            proc = run_cli_infer(mw, mp, fp, cfg)
            if proc.returncode != 0:
                raise AssertionError(
                    f"{group}/{case_id}: CLI exit={proc.returncode} stderr={proc.stderr.decode(errors='replace')}"
                )
            assert_clean_numerics(proc.stdout, case_id)
            if proc.stdout != expected:
                raise AssertionError(
                    f"{group}/{case_id}: MISMATCH!\ngot: {proc.stdout.decode()}\nexp: {expected.decode()}"
                )
            if add_wasm:
                wasm_cases.append((case_id, model_bytes, feat_bytes, cfg, expected))
            records.append(SoakRecord(group, case_id, "PASS", detail))
            return json.loads(proc.stdout.decode("utf-8"))

        # ------------------------------------------------------------------
        # Group 1: 4-layer & 6-layer F32/F64 models, norms, all 5 activations
        # ------------------------------------------------------------------
        activations = ("relu", "gelu", "gelu_tanh", "sigmoid", "tanh")
        for idx, act in enumerate(activations):
            for dtype in ("F32", "F64"):
                for depth in (4, 6):
                    cid = f"arch_{depth}L_{dtype}_{act}"
                    in_d, h1, h2, out_d = 6, 8, 5, 4
                    tensors: list[tuple[str, str, list[int], list[float]]] = [
                        ("fc1.w", dtype, [h1, in_d], [rng.uniform(-0.6, 0.6) for _ in range(h1 * in_d)]),
                        ("ln1.w", dtype, [h1], [rng.uniform(0.5, 1.5) for _ in range(h1)]),
                        ("ln1.b", dtype, [h1], [rng.uniform(-0.2, 0.2) for _ in range(h1)]),
                        ("fc2.w", dtype, [h2, h1], [rng.uniform(-0.6, 0.6) for _ in range(h2 * h1)]),
                        ("fc2.b", dtype, [h2], [rng.uniform(-0.2, 0.2) for _ in range(h2)]),
                        ("bn2.rm", dtype, [h2], [rng.uniform(-0.3, 0.3) for _ in range(h2)]),
                        # Explicitly include runningVar = 0.0 boundary on lane 0!
                        ("bn2.rv", dtype, [h2], [0.0] + [rng.uniform(0.05, 1.2) for _ in range(h2 - 1)]),
                        ("bn2.w", dtype, [h2], [rng.uniform(0.7, 1.3) for _ in range(h2)]),
                        ("bn2.b", dtype, [h2], [rng.uniform(-0.1, 0.1) for _ in range(h2)]),
                        ("fc3.w", dtype, [out_d, h2], [rng.uniform(-0.6, 0.6) for _ in range(out_d * h2)]),
                        ("fc3.b", dtype, [out_d], [rng.uniform(-0.2, 0.2) for _ in range(out_d)]),
                    ]
                    if depth == 4:
                        layers: list[dict[str, Any]] = [
                            {"type": "linear", "weight": "fc1.w"},  # no bias
                            {"type": "layer_norm", "weight": "ln1.w", "bias": "ln1.b", "eps": 1e-4},
                            {"type": "activation", "fn": act},
                            {"type": "linear", "weight": "fc2.w", "bias": "fc2.b"},
                        ]
                        cur_out_d = h2
                    else:
                        layers = [
                            {"type": "linear", "weight": "fc1.w"},  # no bias
                            {"type": "layer_norm", "eps": 1e-6},  # non-affine custom eps
                            {"type": "activation", "fn": act},
                            {"type": "linear", "weight": "fc2.w", "bias": "fc2.b"},
                            {
                                "type": "batch_norm",
                                "runningMean": "bn2.rm",
                                "runningVar": "bn2.rv",
                                "weight": "bn2.w",
                                "bias": "bn2.b",
                                "eps": 1e-3,
                            },
                            {"type": "linear", "weight": "fc3.w", "bias": "fc3.b"},
                        ]
                        cur_out_d = out_d
                    out_act = ("softmax", "sigmoid", "none")[(idx + (0 if dtype == "F32" else 1)) % 3]
                    feat_order = ["f3", "f0", "f5", "f1", "f4", "f2"]
                    header = "sample_id\tf0\tf1\tf2\tf3\tf4\tf5\textra\n"
                    rows = [
                        f"s{s}\t" + "\t".join(f"{rng.uniform(-2.0, 2.0):.5f}" for _ in range(7)) + "\n"
                        for s in range(4)
                    ]
                    cfg = {
                        "format": "tsv",
                        "featureNames": feat_order,
                        "layers": layers,
                        "outputActivation": out_act,
                        "classLabels": [f"c{k}" for k in range(cur_out_d)],
                    }
                    check_case(
                        "arch_depth_norm_activations",
                        cid,
                        make_safetensors(tensors),
                        (header + "".join(rows)).encode("utf-8"),
                        cfg,
                        add_wasm=(idx == 0 and depth == 6),
                        detail=f"{depth}L {dtype} {act} out={out_act} (runningVar=0.0 boundary on 6L)",
                    )

        # Negative batch_norm runningVar fail-closed exit 2
        neg_bn_model = work / "neg_bn.safetensors"
        neg_bn_model.write_bytes(
            make_safetensors(
                [
                    ("rm", "F64", [2], [0.0, 0.0]),
                    ("rv", "F64", [2], [0.5, -1e-9]),
                    ("w", "F64", [2, 2], [1.0, 0.0, 0.0, 1.0]),
                ]
            )
        )
        neg_bn_feat = work / "neg_bn.tsv"
        neg_bn_feat.write_text("sample_id\tf0\tf1\ns0\t1.0\t2.0\n", encoding="utf-8")
        proc_neg = run_cli_infer(
            mw,
            neg_bn_model,
            neg_bn_feat,
            {
                "format": "tsv",
                "layers": [
                    {"type": "batch_norm", "runningMean": "rm", "runningVar": "rv"},
                    {"type": "linear", "weight": "w"},
                ],
                "outputActivation": "softmax",
            },
        )
        check_adr0010_error(proc_neg, 2, "invalid_batch_norm_var", "batch_norm_negative_running_var")
        records.append(SoakRecord("arch_depth_norm_activations", "batch_norm_negative_running_var", "PASS", "exit 2 invalid_batch_norm_var"))

        # ------------------------------------------------------------------
        # Group 2: 3-model & 5-model ensembles + lowest-index tie-breaking
        # ------------------------------------------------------------------
        for m_count in (3, 5):
            for agg in ("mean_probabilities", "mean_logits"):
                for out_act in ("softmax", "sigmoid", "none"):
                    cid = f"ensemble_{m_count}m_{agg}_{out_act}"
                    in_d, h_d, out_d = 4, 5, 3
                    e_tensors: list[tuple[str, str, list[int], list[float]]] = []
                    e_stacks: list[list[dict[str, Any]]] = []
                    for k in range(m_count):
                        dtype = "F32" if k % 2 == 0 else "F64"
                        e_tensors.extend(
                            [
                                (f"m{k}.w1", dtype, [h_d, in_d], [rng.uniform(-0.7, 0.7) for _ in range(h_d * in_d)]),
                                (f"m{k}.b1", dtype, [h_d], [rng.uniform(-0.2, 0.2) for _ in range(h_d)]),
                                (f"m{k}.w2", dtype, [out_d, h_d], [rng.uniform(-0.7, 0.7) for _ in range(out_d * h_d)]),
                                (f"m{k}.b2", dtype, [out_d], [rng.uniform(-0.2, 0.2) for _ in range(out_d)]),
                            ]
                        )
                        e_stacks.append(
                            [
                                {"type": "linear", "weight": f"m{k}.w1", "bias": f"m{k}.b1"},
                                {"type": "activation", "fn": activations[k % len(activations)]},
                                {"type": "linear", "weight": f"m{k}.w2", "bias": f"m{k}.b2"},
                            ]
                        )
                    feat_bytes = (
                        "sample_id\tf0\tf1\tf2\tf3\n"
                        "s0\t1.0\t-0.5\t0.25\t0.75\n"
                        "s1\t-1.2\t0.4\t1.5\t-0.3\n"
                        "s2\t0.0\t0.0\t0.0\t0.0\n"
                    ).encode("utf-8")
                    cfg = {
                        "format": "tsv",
                        "ensembleModels": e_stacks,
                        "ensembleAggregation": agg,
                        "outputActivation": out_act,
                        "classLabels": ["c0", "c1", "c2"],
                    }
                    check_case(
                        "ensembles_and_ties",
                        cid,
                        make_safetensors(e_tensors),
                        feat_bytes,
                        cfg,
                        add_wasm=(m_count == 3 and out_act == "softmax"),
                        detail=f"{m_count}-model mixed F32/F64 {agg} {out_act}",
                    )

        # Exact lowest-index tie-breaking cases (classes 1==2 tie, classes 0==2 tie)
        tie_cases = [
            ("tie_single_1_2", [[{"type": "linear", "weight": "w0"}]], "mean_probabilities", "softmax", [0.1, 2.0, 2.0], 1),
            ("tie_single_0_2_none", [[{"type": "linear", "weight": "w0"}]], "mean_probabilities", "none", [1.5, -0.5, 1.5], 0),
            ("tie_ens3_mean_probs_1_2", [[{"type": "linear", "weight": "w0"}], [{"type": "linear", "weight": "w1"}], [{"type": "linear", "weight": "w2"}]], "mean_probabilities", "softmax", None, 1),
            ("tie_ens3_mean_logits_0_2", [[{"type": "linear", "weight": "l0"}], [{"type": "linear", "weight": "l1"}], [{"type": "linear", "weight": "l2"}]], "mean_logits", "softmax", None, 0),
        ]
        for cid, stacks, agg, out_act, direct_logits, exp_idx in tie_cases:
            if direct_logits is not None:
                t_list = [("w0", "F64", [3, 1], direct_logits)]
            elif cid == "tie_ens3_mean_probs_1_2":
                # Submodel 0: [-1, 2, 0]; Submodel 1: [-1, 0, 2]; Submodel 2: [-1, 1, 1] -> exact tie between idx 1 and 2!
                t_list = [
                    ("w0", "F64", [3, 1], [-1.0, 2.0, 0.0]),
                    ("w1", "F64", [3, 1], [-1.0, 0.0, 2.0]),
                    ("w2", "F64", [3, 1], [-1.0, 1.0, 1.0]),
                ]
            else:
                # Mean logits: (2+0+1)/3=1, (-1+-1+-1)/3=-1, (0+2+1)/3=1 -> exact tie between idx 0 and 2!
                t_list = [
                    ("l0", "F64", [3, 1], [2.0, -1.0, 0.0]),
                    ("l1", "F64", [3, 1], [0.0, -1.0, 2.0]),
                    ("l2", "F64", [3, 1], [1.0, -1.0, 1.0]),
                ]
            cfg = {"format": "tsv", "outputActivation": out_act, "classLabels": ["a", "b", "c"]}
            if len(stacks) == 1:
                cfg["layers"] = stacks[0]
            else:
                cfg["ensembleModels"] = stacks
                cfg["ensembleAggregation"] = agg
            res = check_case("ensembles_and_ties", cid, make_safetensors(t_list), b"sample_id\tx\ns0\t1.0\n", cfg, detail=f"lowest-index tie -> {exp_idx}")
            assert res["predictions"][0]["predictedIndex"] == exp_idx, f"{cid}: expected idx {exp_idx}, got {res['predictions'][0]['predictedIndex']}"

        # Mutually exclusive layers + ensembleModels exit 3
        me_m = work / "me.safetensors"
        me_m.write_bytes(make_safetensors([("w", "F64", [2, 1], [1.0, 2.0])]))
        me_f = work / "me.tsv"
        me_f.write_text("sample_id\tx\ns0\t1.0\n", encoding="utf-8")
        check_adr0010_error(
            run_cli_infer(
                mw,
                me_m,
                me_f,
                {"format": "tsv", "layers": [{"type": "linear", "weight": "w"}], "ensembleModels": [[{"type": "linear", "weight": "w"}]]},
            ),
            3,
            "invalid_config",
            "layers_and_ensemble_mutually_exclusive",
        )
        records.append(SoakRecord("ensembles_and_ties", "layers_and_ensemble_mutually_exclusive", "PASS", "exit 3 invalid_config"))

        # Mismatched ensemble submodel outputDim exit 2
        mm_m = work / "mm_ens.safetensors"
        mm_m.write_bytes(
            make_safetensors([("w0", "F64", [2, 1], [1.0, 2.0]), ("w1", "F64", [3, 1], [1.0, 2.0, 3.0])])
        )
        check_adr0010_error(
            run_cli_infer(
                mw,
                mm_m,
                me_f,
                {"format": "tsv", "ensembleModels": [[{"type": "linear", "weight": "w0"}], [{"type": "linear", "weight": "w1"}]]},
            ),
            2,
            "shape_mismatch",
            "ensemble_dim_mismatch",
        )
        records.append(SoakRecord("ensembles_and_ties", "ensemble_dim_mismatch", "PASS", "exit 2 shape_mismatch"))

        # ------------------------------------------------------------------
        # Group 3: Temperature calibration, extreme logits, -0.000000 norm
        # ------------------------------------------------------------------
        temps = (0.05, 0.5, 1.0, 2.5, 100.0)
        cal_model = make_safetensors([("w", "F64", [3, 1], [2.4, 0.8, -1.2])])
        for t_val in temps:
            for out_act in ("softmax", "sigmoid"):
                cid = f"temp_{str(t_val).replace('.', 'p')}_{out_act}"
                check_case(
                    "temperature_and_stability",
                    cid,
                    cal_model,
                    b"sample_id\tx\ns0\t1.0\n",
                    {
                        "format": "tsv",
                        "layers": [{"type": "linear", "weight": "w"}],
                        "outputActivation": out_act,
                        "temperature": str(t_val),
                    },
                    add_wasm=(t_val in (0.05, 100.0) and out_act == "softmax"),
                    detail=f"temperature={t_val} {out_act}",
                )

        # Extreme logits stability (no NaN/Inf overflow/underflow)
        ext1 = make_safetensors([("w", "F64", [2, 1], [-1000.0, 1000.0])])
        ext2 = make_safetensors([("w", "F64", [3, 1], [-1e6, 0.0, -1e6])])
        for label, m_bytes in (("extreme_1000", ext1), ("extreme_1e6", ext2)):
            for t_val in temps:
                for out_act in ("softmax", "sigmoid"):
                    cid = f"{label}_t{str(t_val).replace('.', 'p')}_{out_act}"
                    res = check_case(
                        "temperature_and_stability",
                        cid,
                        m_bytes,
                        b"sample_id\tx\ns0\t1.0\n",
                        {
                            "format": "tsv",
                            "layers": [{"type": "linear", "weight": "w"}],
                            "outputActivation": out_act,
                            "temperature": str(t_val),
                        },
                        detail=f"{label} t={t_val} {out_act} finite",
                    )
                    for p in res["predictions"][0]["probabilities"]:
                        assert math.isfinite(float(p))

        # Explicit "-0.000000" -> "0.000000" normalization check
        neg_zero_model = make_safetensors([("w", "F64", [3, 1], [-1e-12, -0.0, -4e-7])])
        res_nz = check_case(
            "temperature_and_stability",
            "normalize_negative_zero",
            neg_zero_model,
            b"sample_id\tx\ns0\t1.0\n",
            {"format": "tsv", "layers": [{"type": "linear", "weight": "w"}], "outputActivation": "softmax"},
            detail="-1e-12 / -0.0 / -4e-7 normalized to 0.000000",
        )
        assert res_nz["predictions"][0]["logits"] == ["0.000000", "0.000000", "0.000000"]

        # Invalid temperatures exit 3
        for t_bad in ("0.0", "-1.0", "NaN", "inf"):
            check_adr0010_error(
                run_cli_infer(
                    mw,
                    me_m,
                    me_f,
                    {"format": "tsv", "layers": [{"type": "linear", "weight": "w"}], "temperature": t_bad},
                ),
                3,
                "invalid_config",
                f"invalid_temperature_{t_bad}",
            )
            records.append(SoakRecord("temperature_and_stability", f"invalid_temperature_{t_bad}", "PASS", "exit 3 invalid_config"))

        # ------------------------------------------------------------------
        # Group 4: bipolar_threshold, bed_values policies, all 8 abstention subsets + outputDim==1
        # ------------------------------------------------------------------
        bp_model = make_safetensors(
            [
                ("w", "F64", [3, 4], [1.5, -1.0, 0.8, 0.5, -1.2, 1.3, -0.5, 0.2, 0.1, 0.2, 0.3, -0.4]),
                ("b", "F64", [3], [0.1, -0.1, 0.0]),
            ]
        )
        bp_bed = (
            "# comment line\n"
            "track name=soak\n"
            "chr1\t10\t20\tcg0\t0.5\n"     # exact boundary == threshold -> +1.0
            "chr1\t30\t40\tcg1\t0.499999\n"  # < threshold -> -1.0
            "chr1\t50\t60\tcg2\t.\n"       # dot -> 0.0 (uncovered)
            "chr1\t70\t80\tunrelated\t0.9\n"  # ignored
            # cg3 missing -> 0.0 (uncovered)
        ).encode("utf-8")
        bp_base_cfg: dict[str, Any] = {
            "format": "bed_values",
            "featureNames": ["cg0", "cg1", "cg2", "cg3"],
            "featureEncoding": "bipolar_threshold",
            "bipolarThreshold": "0.5",
            "missingFeaturePolicy": "zero",
            "duplicateFeaturePolicy": "reject",
            "layers": [{"type": "linear", "weight": "w", "bias": "b"}],
            "outputActivation": "softmax",
            "classLabels": ["c0", "c1", "c2"],
            "sampleId": "bipolar_bed_1",
        }
        res_bp = check_case(
            "bipolar_and_abstention",
            "bipolar_bed_boundary_and_missing",
            bp_model,
            bp_bed,
            {**bp_base_cfg, "abstention": {"minCoveredFeatures": 1, "minConfidence": "0.0", "minMargin": "0.0"}},
            add_wasm=True,
            detail="==0.5 -> +1, 0.499999 -> -1, '.' & missing -> 0 (covered=2)",
        )
        assert res_bp["predictions"][0]["coveredFeatureCount"] == 2

        # abstention: null omits all 5 keys
        res_no_abs = check_case(
            "bipolar_and_abstention",
            "abstention_null_omits_keys",
            bp_model,
            bp_bed,
            bp_base_cfg,
            detail="abstention=null omits 5 keys (0.1.0 byte compat)",
        )
        for k in ("abstained", "abstentionReasons", "confidence", "coveredFeatureCount", "topMargin"):
            assert k not in res_no_abs["predictions"][0]

        # duplicateFeaturePolicy: "last" (numeric -> dot un-covers; dot -> numeric covers!)
        dup_bed = (
            "chr1\t10\t20\tcg0\t0.1\n"
            "chr1\t12\t22\tcg0\t0.9\n"  # overwrites -1 -> +1 (covered)
            "chr1\t30\t40\tcg1\t0.8\n"
            "chr1\t32\t42\tcg1\t.\n"    # overwrites +1 -> 0 (NOT covered!)
            "chr1\t50\t60\tcg2\t.\n"
            "chr1\t52\t62\tcg2\t0.2\n"  # overwrites . -> -1 (covered)
        ).encode("utf-8")
        res_dup_last = check_case(
            "bipolar_and_abstention",
            "bed_duplicate_policy_last",
            bp_model,
            dup_bed,
            {
                **bp_base_cfg,
                "duplicateFeaturePolicy": "last",
                "abstention": {"minCoveredFeatures": 2, "minConfidence": "0.0", "minMargin": "0.0"},
            },
            detail="last policy updates both value & covered flag (covered=2)",
        )
        assert res_dup_last["predictions"][0]["coveredFeatureCount"] == 2

        # duplicateFeaturePolicy: "reject" fail-closed exit 2
        dup_p = work / "dup.bed"
        dup_p.write_bytes(dup_bed)
        bp_mp = work / "bp.safetensors"
        bp_mp.write_bytes(bp_model)
        check_adr0010_error(
            run_cli_infer(mw, bp_mp, dup_p, bp_base_cfg),
            2,
            "duplicate_feature",
            "bed_duplicate_policy_reject",
        )
        records.append(SoakRecord("bipolar_and_abstention", "bed_duplicate_policy_reject", "PASS", "exit 2 duplicate_feature"))

        # TSV bipolar_threshold
        check_case(
            "bipolar_and_abstention",
            "bipolar_tsv",
            bp_model,
            b"sample_id\tcg0\tcg1\tcg2\tcg3\ns0\t0.5\t0.49\t1.0\t0.0\n",
            {
                "format": "tsv",
                "featureEncoding": "bipolar_threshold",
                "bipolarThreshold": "0.5",
                "layers": [{"type": "linear", "weight": "w", "bias": "b"}],
                "outputActivation": "softmax",
                "abstention": {"minCoveredFeatures": 4, "minConfidence": "0.0", "minMargin": "0.0"},
            },
            detail="TSV bipolar_threshold coveredFeatureCount=4",
        )

        # ALL 8 subsets (2^3) of the 3 abstention gates!
        # Using bp_bed (covered=2), compute exact confidence & topMargin first:
        base_conf = float(res_bp["predictions"][0]["confidence"])
        base_margin = float(res_bp["predictions"][0]["topMargin"])
        assert 0.0 < base_conf < 0.999 and 0.0 < base_margin < 0.999
        for mask in range(8):
            fail_cov = bool(mask & 1)
            fail_conf = bool(mask & 2)
            fail_margin = bool(mask & 4)
            gate = {
                "minCoveredFeatures": 3 if fail_cov else 2,
                "minConfidence": f"{min(1.0, base_conf + 0.01):.6f}" if fail_conf else f"{max(0.0, base_conf - 0.01):.6f}",
                "minMargin": f"{min(1.0, base_margin + 0.01):.6f}" if fail_margin else f"{max(0.0, base_margin - 0.01):.6f}",
            }
            exp_reasons: list[str] = []
            if fail_cov:
                exp_reasons.append("insufficient_covered_features")
            if fail_conf:
                exp_reasons.append("low_confidence")
            if fail_margin:
                exp_reasons.append("low_margin")
            cid = f"abstention_subset_{mask:03b}"
            r_sub = check_case(
                "bipolar_and_abstention",
                cid,
                bp_model,
                bp_bed,
                {**bp_base_cfg, "abstention": gate},
                detail=f"reasons={exp_reasons}",
            )
            assert r_sub["predictions"][0]["abstained"] is bool(exp_reasons)
            assert r_sub["predictions"][0]["abstentionReasons"] == exp_reasons

        # outputDim == 1 abstention edge case (topMargin == 0.000000)
        d1_model = make_safetensors([("w", "F64", [1, 2], [0.8, -0.3])])
        for min_m, exp_abstain in (("0.0", False), ("0.01", True)):
            cid = f"abstention_outdim1_margin_{min_m.replace('.', 'p')}"
            r_d1 = check_case(
                "bipolar_and_abstention",
                cid,
                d1_model,
                b"sample_id\tx0\tx1\ns0\t1.0\t0.0\n",
                {
                    "format": "tsv",
                    "layers": [{"type": "linear", "weight": "w"}],
                    "outputActivation": "sigmoid",
                    "abstention": {"minCoveredFeatures": 2, "minConfidence": "0.5", "minMargin": min_m},
                },
                detail=f"outputDim=1 topMargin=0.000000 abstained={exp_abstain}",
            )
            assert r_d1["predictions"][0]["topMargin"] == "0.000000"
            assert r_d1["predictions"][0]["abstained"] is exp_abstain

        # ------------------------------------------------------------------
        # Group 5: 4-tick intraoperative Nanopore biopsy simulation + PHI suite
        # ------------------------------------------------------------------
        # Exact probe layout matching recipes/nanopore-intraoperative-methylation-step.json:
        #   featureNames: ["cg000001", "cg000002", "cg000003", "cg_uncovered"]
        #   slop ±25 bp, minCoveredFeatures=3, minConfidence=0.80, minMargin=0.15, bipolarThreshold=0.5
        np_refs = [("chr1", 1000), ("chr2", 1000)]
        np_hdr = "@HD\tVN:1.6\tSO:unsorted\n@SQ\tSN:chr1\tLN:1000\n@SQ\tSN:chr2\tLN:1000\n"
        probes_bed = work / "np_probes.bed"
        probes_bed.write_text(
            "chr1\t25\t26\tcg000001\n"
            "chr2\t55\t56\tcg000002\n"
            "chr2\t5\t6\tcg000003\n"
            "chr1\t500\t501\tcg_uncovered\n",
            encoding="utf-8",
        )
        genome_sizes = work / "np_chrom.sizes"
        genome_sizes.write_text("chr1\t1000\nchr2\t1000\n", encoding="utf-8")

        # Synthetic 4->6->3 model matching exact layer names of both Nanopore recipes
        # Strong separation on bipolar [+1, -1, +1, 0] -> class_beta with confidence > 0.90!
        np_tensors: list[tuple[str, str, list[int], list[float]]] = [
            ("fc1.weight", "F64", [6, 4], [
                1.2, -0.8, 0.9, 0.2,
                -0.6, 1.1, -0.4, 0.1,
                0.8, 0.5, 0.7, -0.3,
                -1.0, -0.6, 0.5, 0.4,
                0.4, -1.2, 1.1, 0.0,
                0.7, 0.2, -0.9, 0.5,
            ]),
            ("fc1.bias", "F64", [6], [0.1, -0.1, 0.05, 0.0, 0.15, -0.05]),
            ("ln1.weight", "F64", [6], [1.0, 1.0, 1.0, 1.0, 1.0, 1.0]),
            ("ln1.bias", "F64", [6], [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            ("fc2.weight", "F64", [3, 6], [
                -0.8, 0.9, -0.5, 0.6, -0.9, 0.3,
                1.4, -1.1, 0.7, -0.8, 1.5, -0.4,
                -0.6, 0.2, -0.2, 0.2, -0.6, 0.1,
            ]),
            ("fc2.bias", "F64", [3], [-0.1, 0.2, -0.1]),
        ]
        np_model_bytes = make_safetensors(np_tensors)
        np_model_path = work / "np_synth.safetensors"
        np_model_path.write_bytes(np_model_bytes)
        np_layers = json.loads(RECIPE_INTRAOP.read_text(encoding="utf-8"))["steps"][4]["config"]["layers"]
        np_abs = json.loads(RECIPE_INTRAOP.read_text(encoding="utf-8"))["steps"][4]["config"]["abstention"]

        seq_c1 = "C" + "A" * 39
        seq_c2 = "C" + "A" * 29 + "C" + "A" * 9
        # 4 sequential ticks accumulating coverage across probes:
        #   Tick 1: cg000001 mod (1/1 -> +1) -> covered=1 (abstained!)
        #   Tick 2: cg000003 mod (1/1 -> +1) -> covered=2 (abstained!)
        #   Tick 3: cg000002 unmod (0/1 -> -1) -> covered=3 (clears abstention!)
        #   Tick 4: reinforce cg000001 mod (2/2 -> +1), cg000002 unmod (0/2 -> -1), cg000003 mod (2/2 -> +1) -> covered=3 (still confident & abstained=false!)
        tick_batches = [
            [_encode_bam_record("t1_r1", 0, 10, seq_c1, "C+mh,0;", [220, 10])],
            [_encode_bam_record("t2_r1", 1, 10, seq_c1, "C+mh,0;", [230, 10])],
            [_encode_bam_record("t3_r1", 1, 10, seq_c2, "C+mh,0,0;", [220, 10, 15, 5])],
            [
                _encode_bam_record("t4_r1", 0, 10, seq_c1, "C+mh,0;", [240, 5]),
                _encode_bam_record("t4_r2", 1, 10, seq_c2, "C+mh,0,0;", [235, 5, 10, 5]),
            ],
        ]

        expected_tick_state = [
            ([1.0, 0.0, 0.0, 0.0], 1, True),
            ([1.0, 0.0, 1.0, 0.0], 2, True),
            ([1.0, -1.0, 1.0, 0.0], 3, False),
            ([1.0, -1.0, 1.0, 0.0], 3, False),
        ]
        prior_pileup = work / "np_prior_0.bed"
        prior_pileup.write_bytes(b"")
        all_recs: list[bytes] = []
        for t_idx, (recs, (exp_vec, exp_cov, exp_abs)) in enumerate(
            zip(tick_batches, expected_tick_state), start=1
        ):
            all_recs.extend(recs)
            bam_p = work / f"tick{t_idx}.bam"
            bam_p.write_bytes(build_bgzf_bam(np_hdr, np_refs, recs))
            out_p = work / f"tick{t_idx}.out.json"
            rcpt_p = work / f"tick{t_idx}.receipt.json"
            pr = subprocess.run(
                [
                    str(mw),
                    "run-recipe",
                    str(RECIPE_INTRAOP),
                    "--input-port", f"batch_alignments={bam_p}",
                    "--input-port", f"prior_pileup={prior_pileup}",
                    "--input-port", f"probes={probes_bed}",
                    "--input-port", f"genome={genome_sizes}",
                    "--input-port", f"model={np_model_path}",
                    "--output", str(out_p),
                    "--receipt", str(rcpt_p),
                ],
                capture_output=True,
                check=False,
            )
            if pr.returncode != 0:
                raise AssertionError(f"tick{t_idx} failed: {pr.stderr.decode(errors='replace')}")
            got_bytes = out_p.read_bytes()
            assert_clean_numerics(got_bytes, f"tick{t_idx}")
            # Independent oracle prediction for expected bipolar vector & coverage
            synth_bed = "".join(
                f"chr1\t{i*10}\t{i*10+1}\t{name}\t{'.' if v == 0.0 else ('0.9' if v > 0 else '0.1')}\n"
                for i, (name, v) in enumerate(zip(["cg000001", "cg000002", "cg000003", "cg_uncovered"], exp_vec))
            ).encode("utf-8")
            exp_json = infer_oracle(
                np_model_bytes,
                synth_bed,
                {
                    "format": "bed_values",
                    "featureNames": ["cg000001", "cg000002", "cg000003", "cg_uncovered"],
                    "featureEncoding": "bipolar_threshold",
                    "bipolarThreshold": "0.5",
                    "missingFeaturePolicy": "zero",
                    "duplicateFeaturePolicy": "reject",
                    "layers": np_layers,
                    "outputActivation": "softmax",
                    "temperature": "1.0",
                    "classLabels": ["class_alpha", "class_beta", "class_gamma"],
                    "sampleId": "intraop_tick_sample",
                    "abstention": np_abs,
                },
            )
            if got_bytes != exp_json:
                raise AssertionError(
                    f"tick{t_idx} mismatch!\ngot: {got_bytes.decode()}\nexp: {exp_json.decode()}"
                )
            pred = json.loads(got_bytes.decode("utf-8"))["predictions"][0]
            assert pred["coveredFeatureCount"] == exp_cov, f"tick{t_idx} cov={pred['coveredFeatureCount']} != {exp_cov}"
            assert pred["abstained"] is exp_abs, f"tick{t_idx} abstained={pred['abstained']} != {exp_abs}"
            # Verify ADR-0008 receipt
            vr = subprocess.run(
                [
                    str(mw),
                    "verify-receipt",
                    str(rcpt_p),
                    "--recipe", str(RECIPE_INTRAOP),
                    "--input-port", f"batch_alignments={bam_p}",
                    "--input-port", f"prior_pileup={prior_pileup}",
                    "--input-port", f"probes={probes_bed}",
                    "--input-port", f"genome={genome_sizes}",
                    "--input-port", f"model={np_model_path}",
                    "--output", str(out_p),
                    "--json",
                ],
                capture_output=True,
                check=False,
            )
            if vr.returncode != 0 or json.loads(vr.stdout.decode()).get("verified") is not True:
                raise AssertionError(f"tick{t_idx} receipt verification failed: {vr.stdout.decode()} {vr.stderr.decode()}")

            # Advance cumulative pileup using moonwater.bam-mod-pileup + mod-pileup-merge
            bp_bed = work / f"tick{t_idx}_pileup.bed"
            p_mp = subprocess.run(
                [
                    str(mw), "run", "moonwater.bam-mod-pileup@1.0.0",
                    "--config", json.dumps({"base": "C", "maxUnmodProbByte": 127, "minMapq": 0, "minModProbByte": 128, "minValidCov": 1, "modCodes": ["m", "h"], "primaryOnly": True, "requireBgzfEof": False}),
                    "--input", str(bam_p),
                    "--output", str(bp_bed),
                ],
                capture_output=True,
                check=False,
            )
            assert p_mp.returncode == 0
            next_prior = work / f"np_prior_{t_idx}.bed"
            p_mg = subprocess.run(
                [
                    str(mw), "run", "moonwater.mod-pileup-merge@1.0.0",
                    "--config", json.dumps({"chromMismatchPolicy": "reject", "chromOrder": "lexicographic", "duplicateSitePolicy": "reject", "minValidCov": 1}),
                    "--input-port", f"left={prior_pileup}",
                    "--input-port", f"right={bp_bed}",
                    "--output", str(next_prior),
                ],
                capture_output=True,
                check=False,
            )
            assert p_mg.returncode == 0
            prior_pileup = next_prior
            records.append(
                SoakRecord(
                    "intraop_4tick_and_phi",
                    f"intraop_tick_{t_idx}",
                    "PASS",
                    f"covered={exp_cov} abstained={exp_abs} conf={pred['confidence']} receipt=verified",
                )
            )

        # Second recipe: nanopore-methylation-to-mlp-infer@1.0.0 on combined 4-tick BAM
        all_bam = work / "np_all_4ticks.bam"
        all_bam.write_bytes(build_bgzf_bam(np_hdr, np_refs, all_recs))
        np_out = work / "np_recipe.out.json"
        np_rcpt = work / "np_recipe.receipt.json"
        pn = subprocess.run(
            [
                str(mw), "run-recipe", str(RECIPE_NP_MLP),
                "--input-port", f"alignments={all_bam}",
                "--input-port", f"probes={probes_bed}",
                "--input-port", f"genome={genome_sizes}",
                "--input-port", f"model={np_model_path}",
                "--output", str(np_out),
                "--receipt", str(np_rcpt),
            ],
            capture_output=True,
            check=False,
        )
        if pn.returncode != 0:
            raise AssertionError(f"nanopore-methylation-to-mlp-infer failed: {pn.stderr.decode(errors='replace')}")
        assert_clean_numerics(np_out.read_bytes(), "nanopore_methylation_to_mlp_infer")
        exp_np = infer_oracle(
            np_model_bytes,
            b"chr1\t0\t1\tcg000001\t1.0\nchr2\t0\t1\tcg000002\t0.0\nchr2\t0\t1\tcg000003\t1.0\n",
            {
                "format": "bed_values",
                "featureNames": ["cg000001", "cg000002", "cg000003", "cg_uncovered"],
                "missingFeaturePolicy": "zero",
                "duplicateFeaturePolicy": "reject",
                "layers": np_layers,
                "outputActivation": "softmax",
                "classLabels": ["class_alpha", "class_beta", "class_gamma"],
                "sampleId": "nanopore_sample_1",
            },
        )
        if np_out.read_bytes() != exp_np:
            raise AssertionError(f"nanopore-methylation-to-mlp-infer mismatch!\ngot: {np_out.read_text()}\nexp: {exp_np.decode()}")
        vr_np = subprocess.run(
            [
                str(mw), "verify-receipt", str(np_rcpt),
                "--recipe", str(RECIPE_NP_MLP),
                "--input-port", f"alignments={all_bam}",
                "--input-port", f"probes={probes_bed}",
                "--input-port", f"genome={genome_sizes}",
                "--input-port", f"model={np_model_path}",
                "--output", str(np_out),
                "--json",
            ],
            capture_output=True,
            check=False,
        )
        assert vr_np.returncode == 0 and json.loads(vr_np.stdout.decode()).get("verified") is True
        records.append(SoakRecord("intraop_4tick_and_phi", "nanopore_methylation_to_mlp_infer_1_0_0", "PASS", "byte-exact + ADR-0008 receipt verified"))

        # PHI-baited adversarial biological-data inputs (ADR-0010 §5: 0 panics, 0 PHI leaks)
        # Note: ADR-0010 §5 non-echo applies to biological data inputs; unknown `--config` keys
        # are echoed intentionally across all tools (e.g. "unknown config key `bogusUnknownKey`").
        phi_cases = [
            ("phi_malformed_safetensors", b"BAD_ST_" + PHI_SENTINELS[0].encode(), b"sample_id\tx\ns0\t1.0\n", {"format": "tsv", "layers": [{"type": "linear", "weight": "w"}]}, 2, "malformed_safetensors", True),
            ("phi_bad_safetensors_tensor_key", struct.pack("<Q", len(json.dumps({PHI_SENTINELS[0]: {"dtype": "F64", "shape": [1], "data_offsets": [0, 8]}}).encode())) + json.dumps({PHI_SENTINELS[0]: {"dtype": "F64", "shape": [1], "data_offsets": [0, 8]}}).encode() + struct.pack("<d", float("nan")), b"sample_id\tx\ns0\t1.0\n", {"format": "tsv", "layers": [{"type": "linear", "weight": "w"}]}, 2, "non_finite_weight", True),
            ("phi_bad_tsv_value", make_safetensors([("w", "F64", [1, 1], [1.0])]), f"sample_id\tx\n{PHI_SENTINELS[0]}\t{PHI_SENTINELS[1]}_{PHI_SENTINELS[2]}\n".encode(), {"format": "tsv", "layers": [{"type": "linear", "weight": "w"}]}, 2, "invalid_feature_value", True),
            ("phi_bad_tsv_dup_col", make_safetensors([("w", "F64", [1, 1], [1.0])]), f"sample_id\t{PHI_SENTINELS[0]}\t{PHI_SENTINELS[0]}\ns0\t1.0\t2.0\n".encode(), {"format": "tsv", "layers": [{"type": "linear", "weight": "w"}]}, 2, "duplicate_feature_column", True),
            ("phi_nan_feature", make_safetensors([("w", "F64", [1, 1], [1.0])]), f"sample_id\tx\n{PHI_SENTINELS[0]}\tNaN\n".encode(), {"format": "tsv", "layers": [{"type": "linear", "weight": "w"}]}, 2, "non_finite_feature", True),
            ("phi_bad_bed_chrom", make_safetensors([("w", "F64", [1, 1], [1.0])]), f"{PHI_SENTINELS[3]} BAD\t0\t1\tcg0\t0.5\n".encode(), {"format": "bed_values", "featureNames": ["cg0"], "layers": [{"type": "linear", "weight": "w"}]}, 2, "malformed_bed", True),
            ("phi_bad_bed_value", make_safetensors([("w", "F64", [1, 1], [1.0])]), f"chr1\t0\t1\tcg0\t{PHI_SENTINELS[0]}_{PHI_SENTINELS[2]}\n".encode(), {"format": "bed_values", "featureNames": ["cg0"], "layers": [{"type": "linear", "weight": "w"}]}, 2, "invalid_feature_value", True),
            ("cfg_unknown_key", make_safetensors([("w", "F64", [1, 1], [1.0])]), b"sample_id\tx\ns0\t1.0\n", '{"format":"tsv","layers":[{"type":"linear","weight":"w"}],"bogusUnknownKey":1}', 3, "invalid_config", False),
            ("cfg_duplicate_key", make_safetensors([("w", "F64", [1, 1], [1.0])]), b"sample_id\tx\ns0\t1.0\n", '{"format":"tsv","format":"tsv","layers":[{"type":"linear","weight":"w"}]}', 3, "invalid_config", False),
        ]
        for cid, mb, fb, cfg, exp_exit, exp_kind, is_phi in phi_cases:
            mp = work / f"{cid}.safetensors"
            fp = work / f"{cid}.feat"
            mp.write_bytes(mb)
            fp.write_bytes(fb)
            proc = run_cli_infer(mw, mp, fp, cfg)
            check_adr0010_error(proc, exp_exit, exp_kind, cid)
            detail = (
                f"exit {exp_exit} {exp_kind}, 0 PHI leaks"
                if is_phi
                else f"exit {exp_exit} {exp_kind} (config validation)"
            )
            records.append(SoakRecord("intraop_4tick_and_phi", cid, "PASS", detail))

    # Optional Node WASM parity check
    resolved_wasm, wasm_source = resolve_wasm_100(wasm_path)
    wasm_status = "skipped"
    if resolved_wasm is not None:
        run_wasm_parity(resolved_wasm, wasm_cases)
        wasm_status = f"PASS ({len(wasm_cases)} cases, 0 host imports, chunks 13/65536 B, source={wasm_source})"
    else:
        wasm_status = wasm_source

    passed = sum(1 for r in records if r.status == "PASS")
    return {
        "schemaVersion": "1",
        "suite": "v1.7.0-mlp-infer-soak",
        "toolRef": TOOL_REF,
        "scientificValidation": "not-provided",
        "scenariosPassed": passed,
        "scenariosTotal": len(records),
        "wasmParity": wasm_status,
        "groups": {
            g: sum(1 for r in records if r.group == g and r.status == "PASS")
            for g in dict.fromkeys(r.group for r in records)
        },
        "records": [asdict(r) for r in records],
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--cli-bin", help="Path to moonwater CLI binary")
    ap.add_argument("--wasm-path", help="Optional path to moonwater_mlp_infer_wasm.wasm")
    ap.add_argument("--json", dest="json_out", help="Optional path to write JSON report")
    args = ap.parse_args(argv)
    report = run_soak(cli_bin=args.cli_bin, wasm_path=args.wasm_path)
    if args.json_out:
        Path(args.json_out).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(
        f"PASS v1.7.0 mlp-infer soak: {report['scenariosPassed']}/{report['scenariosTotal']} scenarios passed "
        f"(groups={report['groups']}); WASM: {report['wasmParity']}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
