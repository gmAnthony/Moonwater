#!/usr/bin/env python3
"""High-dimensional numerical equivalence & CLI==WASM parity harness for `moonwater.mlp-infer`.

Zero external dependencies required (Python 3.10+ stdlib only; automatically runs
live `torch` `nn.Module` float64/float32 checks too when `torch` is installed,
and honestly reports `torchAvailable: false` otherwise).

Verifies three realistic high-dimensional frozen-model architectures across ALL
THREE execution paths:
  1. Independent pure-Python IEEE-754 f64 oracle (+ optional live `torch` nn.Module)
  2. Native Rust `moonwater run moonwater.mlp-infer@1.0.0 --receipt` + `verify-receipt`
  3. Sealed WebAssembly `moonwater_mlp_infer_wasm.wasm` via Node 22 + `@moonwater/wasm`
     (`runMoonwaterTool`, `moonwater-stream-v1`, 0 host imports), asserting exact
     byte-for-byte CLI == WASM output AND identical ADR-0008 SHA-256 receipt.

Models tested:
  - Model 1 (`Methylation-4096-F32`): 4096 -> 128 -> 32 -> 8
    (Linear + LayerNorm + GELU + Linear + LayerNorm + GELU + Linear + Softmax, F32),
    evaluated on 25 synthetic samples in `tsv` mode AND 1 sample in `bed_values` BED4+ mode.
  - Model 2 (`BatchNorm-1024-F64`): 1024 -> 64 -> 4
    (Linear + BatchNorm(eval) + ReLU + Linear + Sigmoid, F64),
    evaluated on 25 synthetic samples in `tsv` mode.
  - Model 3 (`Near-Tie-Boundary-256`): 256 -> 32 -> 6
    (Linear + Tanh + Linear + Softmax, F32),
    evaluated on 20 synthetic samples including tightly spaced near-tie logits and exact ties,
    verifying 6-decimal round-half-to-even stability and 0 argmax flips.

Scientific honesty notice: Numerical equivalence verifies deterministic arithmetic
reproducibility (`scientificValidation: "not-provided"`, `maturity: "released"`).
It does NOT claim clinical or biological validation of any model.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import math
import operator
import os
import platform
import random
import struct
import subprocess
import sys
import tempfile
import time
from decimal import Decimal, ROUND_HALF_EVEN
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_WASM_PATH = (
    REPO_ROOT
    / "web"
    / "public"
    / "catalog"
    / "assets"
    / "moonwater.mlp-infer"
    / "1.0.0"
    / "moonwater_mlp_infer_wasm.wasm"
)
WASM_SDK_ENTRY = REPO_ROOT / "packages" / "moonwater-wasm" / "dist" / "index.js"

QUANT_6 = Decimal("0.000001")
SQRT_2_OVER_PI = math.sqrt(2.0 / math.pi)
INV_SQRT_2 = 1.0 / math.sqrt(2.0)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def format_f64_6(x: float) -> str:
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
    if fn_name == "gelu":
        return 0.5 * x * (1.0 + math.erf(x * INV_SQRT_2))
    if fn_name == "gelu_tanh":
        return 0.5 * x * (1.0 + math.tanh(SQRT_2_OVER_PI * (x + 0.044715 * x * x * x)))
    raise ValueError(f"Unsupported activation: {fn_name}")


def make_safetensors(tensors: list[tuple[str, str, list[int], list[float]]]) -> bytes:
    """Serialize tensors into deterministic little-endian safetensors format."""
    header: dict[str, Any] = {}
    payload = bytearray()
    for name, dtype, shape, vals in tensors:
        start = len(payload)
        fmt_char = "f" if dtype == "F32" else "d"
        payload.extend(struct.pack(f"<{len(vals)}{fmt_char}", *vals))
        end = len(payload)
        header[name] = {"dtype": dtype, "shape": shape, "data_offsets": [start, end]}
    hbytes = json.dumps(header, separators=(",", ":"), sort_keys=True).encode("utf-8")
    return struct.pack("<Q", len(hbytes)) + hbytes + bytes(payload)


def parse_safetensors(raw: bytes) -> tuple[str, dict[str, tuple[list[int], list[float]]]]:
    (header_len,) = struct.unpack("<Q", raw[:8])
    header = json.loads(raw[8 : 8 + header_len].decode("utf-8"))
    payload = raw[8 + header_len :]
    tensors: dict[str, tuple[list[int], list[float]]] = {}
    for name, desc in header.items():
        if name == "__metadata__":
            continue
        dtype = desc["dtype"]
        shape = desc["shape"]
        start, end = desc["data_offsets"]
        count = 1
        for d in shape:
            count *= d
        fmt_char = "f" if dtype == "F32" else "d"
        vals = list(struct.unpack(f"<{count}{fmt_char}", payload[start:end]))
        tensors[name] = (shape, vals)
    return sha256_bytes(raw), tensors


def forward_oracle_f64(
    vec: list[float],
    layers: list[dict[str, Any]],
    tensors: dict[str, tuple[list[int], list[float]]],
) -> list[float]:
    """Independent IEEE-754 f64 forward pass matching `specs/tools/mlp-infer-v1.md`."""
    cur = list(vec)
    for layer in layers:
        ltype = layer["type"]
        if ltype == "linear":
            w_shape, w_vals = tensors[layer["weight"]]
            out_f, in_f = w_shape
            b_vals = tensors[layer["bias"]][1] if layer.get("bias") is not None else None
            nxt: list[float] = []
            for o in range(out_f):
                base = o * in_f
                # Left-to-right IEEE-754 f64 dot product accumulation
                acc = sum(map(operator.mul, w_vals[base : base + in_f], cur))
                if b_vals is not None:
                    acc += b_vals[o]
                nxt.append(acc)
            cur = nxt
        elif ltype == "layer_norm":
            eps = float(layer.get("eps", 1e-5))
            d = float(len(cur))
            mean = sum(cur) / d
            var_sum = sum((v - mean) * (v - mean) for v in cur)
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
                nxt.append(y)
            cur = nxt
        elif ltype == "batch_norm":
            eps = float(layer.get("eps", 1e-5))
            rm = tensors[layer["runningMean"]][1]
            rv = tensors[layer["runningVar"]][1]
            w_vals = tensors[layer["weight"]][1] if layer.get("weight") is not None else None
            b_vals = tensors[layer["bias"]][1] if layer.get("bias") is not None else None
            nxt = []
            for i, v in enumerate(cur):
                y = (v - rm[i]) / math.sqrt(rv[i] + eps)
                if w_vals is not None:
                    y *= w_vals[i]
                if b_vals is not None:
                    y += b_vals[i]
                nxt.append(y)
            cur = nxt
        elif ltype == "activation":
            fn = layer["fn"]
            cur = [apply_activation(v, fn) for v in cur]
        else:
            raise ValueError(f"Unknown layer type: {ltype}")
    return cur


def run_oracle(
    model_bytes: bytes,
    samples: list[tuple[str, list[float]]],
    config: dict[str, Any],
) -> tuple[bytes, list[dict[str, Any]]]:
    """Run independent f64 oracle returning (canonical JSON bytes, raw unrounded per-sample dicts)."""
    model_sha256, tensors = parse_safetensors(model_bytes)
    layers = config["layers"]
    out_act = config["outputActivation"]
    class_labels = config.get("classLabels")

    input_dim = tensors[layers[0]["weight"]][0][1]
    output_dim = 0
    for layer in layers:
        if layer["type"] == "linear":
            output_dim = tensors[layer["weight"]][0][0]

    preds_json: list[dict[str, Any]] = []
    raw_results: list[dict[str, Any]] = []
    for sid, vec in samples:
        logits = forward_oracle_f64(vec, layers, tensors)
        if out_act == "softmax":
            m = max(logits)
            exps = [math.exp(x - m) for x in logits]
            s = sum(exps)
            raw_probs = [e / s for e in exps]
            probs_str: list[str] | None = [format_f64_6(p) for p in raw_probs]
        elif out_act == "sigmoid":
            raw_probs = [sigmoid_f64(x) for x in logits]
            probs_str = [format_f64_6(p) for p in raw_probs]
        else:
            raw_probs = []
            probs_str = None

        best_idx = 0
        best_val = logits[0]
        for i in range(1, len(logits)):
            if logits[i] > best_val:
                best_val = logits[i]
                best_idx = i
        pred_label = class_labels[best_idx] if class_labels is not None else None

        preds_json.append(
            {
                "logits": [format_f64_6(x) for x in logits],
                "predictedIndex": best_idx,
                "predictedLabel": pred_label,
                "probabilities": probs_str,
                "sampleId": sid,
            }
        )
        raw_results.append(
            {
                "sampleId": sid,
                "logits": logits,
                "probabilities": raw_probs,
                "predictedIndex": best_idx,
            }
        )

    report = {
        "classLabels": class_labels,
        "inputDim": input_dim,
        "modelSha256": model_sha256,
        "outputActivation": out_act,
        "outputDim": output_dim,
        "predictions": preds_json,
        "sampleCount": len(preds_json),
    }
    return (json.dumps(report, separators=(",", ":"), sort_keys=True) + "\n").encode("utf-8"), raw_results


def try_run_torch(
    model_bytes: bytes,
    samples: list[tuple[str, list[float]]],
    config: dict[str, Any],
    weight_dtype: str,
) -> dict[str, Any] | None:
    """Optionally run live PyTorch nn.Module in float64 (and float32 for F32 models)."""
    try:
        import torch  # type: ignore[import-not-found]
        import torch.nn as nn  # type: ignore[import-not-found]
    except ImportError:
        return None

    _, tensors = parse_safetensors(model_bytes)
    layers_cfg = config["layers"]
    out_act = config["outputActivation"]

    def build_and_eval(dtype: Any) -> list[dict[str, Any]]:
        modules: list[Any] = []
        for layer in layers_cfg:
            ltype = layer["type"]
            if ltype == "linear":
                w_shape, w_vals = tensors[layer["weight"]]
                out_f, in_f = w_shape
                has_bias = layer.get("bias") is not None
                mod = nn.Linear(in_f, out_f, bias=has_bias, dtype=dtype)
                with torch.no_grad():
                    mod.weight.copy_(torch.tensor(w_vals, dtype=dtype).view(out_f, in_f))
                    if has_bias:
                        mod.bias.copy_(torch.tensor(tensors[layer["bias"]][1], dtype=dtype))
                modules.append(mod)
            elif ltype == "layer_norm":
                w_vals = tensors[layer["weight"]][1]
                b_vals = tensors[layer["bias"]][1]
                mod = nn.LayerNorm(len(w_vals), eps=float(layer.get("eps", 1e-5)), dtype=dtype)
                with torch.no_grad():
                    mod.weight.copy_(torch.tensor(w_vals, dtype=dtype))
                    mod.bias.copy_(torch.tensor(b_vals, dtype=dtype))
                modules.append(mod)
            elif ltype == "batch_norm":
                rm = tensors[layer["runningMean"]][1]
                rv = tensors[layer["runningVar"]][1]
                w_vals = tensors[layer["weight"]][1]
                b_vals = tensors[layer["bias"]][1]
                mod = nn.BatchNorm1d(len(rm), eps=float(layer.get("eps", 1e-5)), dtype=dtype)
                mod.eval()
                with torch.no_grad():
                    mod.running_mean.copy_(torch.tensor(rm, dtype=dtype))
                    mod.running_var.copy_(torch.tensor(rv, dtype=dtype))
                    mod.weight.copy_(torch.tensor(w_vals, dtype=dtype))
                    mod.bias.copy_(torch.tensor(b_vals, dtype=dtype))
                modules.append(mod)
            elif ltype == "activation":
                fn = layer["fn"]
                if fn == "relu":
                    modules.append(nn.ReLU())
                elif fn == "gelu":
                    modules.append(nn.GELU(approximate="none"))
                elif fn == "gelu_tanh":
                    modules.append(nn.GELU(approximate="tanh"))
                elif fn == "tanh":
                    modules.append(nn.Tanh())
                elif fn == "sigmoid":
                    modules.append(nn.Sigmoid())
        net = nn.Sequential(*modules)
        net.eval()
        x = torch.tensor([vec for _, vec in samples], dtype=dtype)
        with torch.no_grad():
            logits_t = net(x)
            if out_act == "softmax":
                probs_t = torch.softmax(logits_t, dim=-1)
            elif out_act == "sigmoid":
                probs_t = torch.sigmoid(logits_t)
            else:
                probs_t = None
        out: list[dict[str, Any]] = []
        for idx, (sid, _) in enumerate(samples):
            lg = [float(v) for v in logits_t[idx].tolist()]
            pr = [float(v) for v in probs_t[idx].tolist()] if probs_t is not None else []
            best_i = 0
            best_v = lg[0]
            for j in range(1, len(lg)):
                if lg[j] > best_v:
                    best_v = lg[j]
                    best_i = j
            out.append({"sampleId": sid, "logits": lg, "probabilities": pr, "predictedIndex": best_i})
        return out

    res: dict[str, Any] = {
        "torchVersion": str(torch.__version__),
        "float64": build_and_eval(torch.float64),
    }
    if weight_dtype == "F32":
        res["float32"] = build_and_eval(torch.float32)
    return res


def run_wasm_via_sdk(
    wasm_path: Path,
    model_path: Path,
    features_path: Path,
    config: dict[str, Any],
    moonwater_version: str,
) -> dict[str, Any]:
    """Execute `moonwater_mlp_infer_wasm.wasm` through `@moonwater/wasm` (`runMoonwaterTool`)."""
    node_code = r"""
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const [sdkPath, wasmPath, modelPath, featuresPath, cfgJson, mwVersion] = process.argv.slice(1);
const sdk = await import(pathToFileURL(sdkPath).href);

const wasmBuf = readFileSync(wasmPath);
const wasmBytes = new Uint8Array(wasmBuf.buffer, wasmBuf.byteOffset, wasmBuf.byteLength);
const info = await sdk.inspectMoonwaterModule(wasmBytes);
if (info.importCount !== 0) {
  throw new Error(`Expected 0 WASM host imports, got ${info.importCount}`);
}
if (!info.supportsStreaming) {
  throw new Error('Expected moonwater-stream-v1 support on moonwater_mlp_infer_wasm.wasm');
}

const modelBuf = readFileSync(modelPath);
const featBuf = readFileSync(featuresPath);
const modelBytes = new Uint8Array(modelBuf.buffer, modelBuf.byteOffset, modelBuf.byteLength);
const featBytes = new Uint8Array(featBuf.buffer, featBuf.byteOffset, featBuf.byteLength);

const config = JSON.parse(cfgJson);
const res = await sdk.runMoonwaterTool({
  module: wasmBytes,
  tool: { id: 'moonwater.mlp-infer', version: '1.0.0' },
  inputs: { model: modelBytes, features: featBytes },
  config,
  moonwaterVersion: mwVersion,
});

const outBytes = res.outputBytes ?? new Uint8Array(await res.outputBlob.arrayBuffer());
process.stdout.write(JSON.stringify({
  importCount: info.importCount,
  abiVersion: info.abiVersion,
  supportsStreaming: info.supportsStreaming,
  streamed: res.streamed,
  outputBase64: Buffer.from(outBytes).toString('base64'),
  outputSha256: res.outputDigest.sha256,
  receiptJson: res.receiptJson,
}));
"""
    proc = subprocess.run(
        [
            "node",
            "--input-type=module",
            "-e",
            node_code,
            str(WASM_SDK_ENTRY),
            str(wasm_path),
            str(model_path),
            str(features_path),
            json.dumps(config, separators=(",", ":"), sort_keys=True),
            moonwater_version,
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"Node @moonwater/wasm execution failed (rc={proc.returncode}): "
            f"{proc.stderr.decode('utf-8', errors='replace')}"
        )
    return json.loads(proc.stdout.decode("utf-8"))


def init_matrix(rng: random.Random, out_f: int, in_f: int, scale: float | None = None) -> list[float]:
    std = scale if scale is not None else (1.0 / math.sqrt(in_f))
    return [rng.gauss(0.0, std) for _ in range(out_f * in_f)]


def format_tsv(feature_names: list[str], samples: list[tuple[str, list[float]]]) -> bytes:
    lines = ["sample_id\t" + "\t".join(feature_names)]
    for sid, vec in samples:
        lines.append(sid + "\t" + "\t".join(f"{v:.6f}" for v in vec))
    return ("\n".join(lines) + "\n").encode("ascii")


def format_bed_values(feature_names: list[str], vec: list[float]) -> bytes:
    lines: list[str] = []
    for idx, (fname, val) in enumerate(zip(feature_names, vec)):
        chrom = f"chr{(idx % 22) + 1}"
        start = (idx // 22) * 50 + 10
        lines.append(f"{chrom}\t{start}\t{start + 2}\t{fname}\t{val:.6f}")
    return ("\n".join(lines) + "\n").encode("ascii")


def build_models(seed: int) -> list[dict[str, Any]]:
    rng = random.Random(seed)
    cases: list[dict[str, Any]] = []

    # ------------------------------------------------------------------
    # Model 1: Methylation-4096-F32 (4096 -> 128 -> 32 -> 8)
    # Linear + LayerNorm + GELU + Linear + LayerNorm + GELU + Linear + Softmax (F32)
    # ------------------------------------------------------------------
    m1_tensors = [
        ("fc1.weight", "F32", [128, 4096], init_matrix(rng, 128, 4096)),
        ("fc1.bias", "F32", [128], [rng.uniform(-0.1, 0.1) for _ in range(128)]),
        ("ln1.weight", "F32", [128], [rng.uniform(0.85, 1.15) for _ in range(128)]),
        ("ln1.bias", "F32", [128], [rng.uniform(-0.05, 0.05) for _ in range(128)]),
        ("fc2.weight", "F32", [32, 128], init_matrix(rng, 32, 128)),
        ("fc2.bias", "F32", [32], [rng.uniform(-0.1, 0.1) for _ in range(32)]),
        ("ln2.weight", "F32", [32], [rng.uniform(0.85, 1.15) for _ in range(32)]),
        ("ln2.bias", "F32", [32], [rng.uniform(-0.05, 0.05) for _ in range(32)]),
        ("fc3.weight", "F32", [8, 32], init_matrix(rng, 8, 32)),
        ("fc3.bias", "F32", [8], [rng.uniform(-0.2, 0.2) for _ in range(8)]),
    ]
    m1_bytes = make_safetensors(m1_tensors)
    m1_features = [f"cg{i:06d}" for i in range(1, 4097)]
    m1_labels = [f"meth_class_{i}" for i in range(8)]
    m1_layers = [
        {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
        {"type": "layer_norm", "weight": "ln1.weight", "bias": "ln1.bias", "eps": "1e-5"},
        {"type": "activation", "fn": "gelu"},
        {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"},
        {"type": "layer_norm", "weight": "ln2.weight", "bias": "ln2.bias", "eps": "1e-5"},
        {"type": "activation", "fn": "gelu"},
        {"type": "linear", "weight": "fc3.weight", "bias": "fc3.bias"},
    ]
    # 25 synthetic methylation beta-value samples in [0.0, 1.0] (parsed to exact 6dp floats for zero input parse drift)
    m1_tsv_samples = [
        (f"meth_s{s:02d}", [round(rng.betavariate(0.6, 0.6), 6) for _ in range(4096)])
        for s in range(25)
    ]
    m1_tsv_cfg = {
        "classLabels": m1_labels,
        "format": "tsv",
        "layers": m1_layers,
        "outputActivation": "softmax",
    }
    cases.append(
        {
            "caseId": "Methylation-4096-F32-tsv",
            "modelName": "Methylation-4096-F32",
            "architecture": "4096->128->32->8 (Linear+LN+GELU x2 + Linear+Softmax)",
            "weightDtype": "F32",
            "format": "tsv",
            "modelBytes": m1_bytes,
            "featuresBytes": format_tsv(m1_features, m1_tsv_samples),
            "samples": m1_tsv_samples,
            "config": m1_tsv_cfg,
        }
    )

    m1_bed_vec = [round(rng.betavariate(0.6, 0.6), 6) for _ in range(4096)]
    m1_bed_cfg = {
        "classLabels": m1_labels,
        "duplicateFeaturePolicy": "reject",
        "featureNameColumn": 4,
        "featureNames": m1_features,
        "format": "bed_values",
        "layers": m1_layers,
        "missingFeaturePolicy": "reject",
        "outputActivation": "softmax",
        "sampleId": "meth_bed_01",
        "valueColumn": 5,
    }
    cases.append(
        {
            "caseId": "Methylation-4096-F32-bed",
            "modelName": "Methylation-4096-F32",
            "architecture": "4096->128->32->8 (BED4+ 4096 probes, Linear+LN+GELU x2 + Linear+Softmax)",
            "weightDtype": "F32",
            "format": "bed_values",
            "modelBytes": m1_bytes,
            "featuresBytes": format_bed_values(m1_features, m1_bed_vec),
            "samples": [("meth_bed_01", m1_bed_vec)],
            "config": m1_bed_cfg,
        }
    )

    # ------------------------------------------------------------------
    # Model 2: BatchNorm-1024-F64 (1024 -> 64 -> 4)
    # Linear + BatchNorm(eval) + ReLU + Linear + Sigmoid (F64)
    # ------------------------------------------------------------------
    m2_tensors = [
        ("fc1.weight", "F64", [64, 1024], init_matrix(rng, 64, 1024)),
        ("fc1.bias", "F64", [64], [rng.uniform(-0.1, 0.1) for _ in range(64)]),
        ("bn1.weight", "F64", [64], [rng.uniform(0.7, 1.3) for _ in range(64)]),
        ("bn1.bias", "F64", [64], [rng.uniform(-0.2, 0.2) for _ in range(64)]),
        ("bn1.running_mean", "F64", [64], [rng.uniform(-0.3, 0.3) for _ in range(64)]),
        ("bn1.running_var", "F64", [64], [rng.uniform(0.2, 2.0) for _ in range(64)]),
        ("fc2.weight", "F64", [4, 64], init_matrix(rng, 4, 64)),
        ("fc2.bias", "F64", [4], [rng.uniform(-0.2, 0.2) for _ in range(4)]),
    ]
    m2_bytes = make_safetensors(m2_tensors)
    m2_features = [f"feat_{i:04d}" for i in range(1024)]
    m2_samples = [
        (f"bn_s{s:02d}", [round(rng.gauss(0.0, 1.0), 6) for _ in range(1024)])
        for s in range(25)
    ]
    m2_cfg = {
        "classLabels": ["sig_0", "sig_1", "sig_2", "sig_3"],
        "format": "tsv",
        "layers": [
            {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
            {
                "type": "batch_norm",
                "weight": "bn1.weight",
                "bias": "bn1.bias",
                "runningMean": "bn1.running_mean",
                "runningVar": "bn1.running_var",
                "eps": "1e-5",
            },
            {"type": "activation", "fn": "relu"},
            {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"},
        ],
        "outputActivation": "sigmoid",
    }
    cases.append(
        {
            "caseId": "BatchNorm-1024-F64-tsv",
            "modelName": "BatchNorm-1024-F64",
            "architecture": "1024->64->4 (Linear+BatchNorm(eval)+ReLU + Linear+Sigmoid)",
            "weightDtype": "F64",
            "format": "tsv",
            "modelBytes": m2_bytes,
            "featuresBytes": format_tsv(m2_features, m2_samples),
            "samples": m2_samples,
            "config": m2_cfg,
        }
    )

    # ------------------------------------------------------------------
    # Model 3: Near-Tie-Boundary-256 (256 -> 32 -> 6)
    # Linear + Tanh + Linear + Softmax (F32), 20 samples including tightly spaced near-ties
    # ------------------------------------------------------------------
    fc2_w_rows = [init_matrix(rng, 1, 32) for _ in range(6)]
    # Craft controlled near-tie and exact-tie structure across output classes:
    # - Rows 0 and 1 share identical weights except a small 5e-5 perturbation on dim 0
    #   and identical high bias (+2.0), producing near-tie winning logits separated by ~1e-5..5e-5.
    # - Rows 2 and 3 are strictly identical with bias +1.8, exercising exact ties on inputs
    #   where row 2/3 exceed row 0/1 (or deterministic near-tie ordering).
    fc2_w_rows[1] = list(fc2_w_rows[0])
    fc2_w_rows[1][0] += 5e-5
    fc2_w_rows[3] = list(fc2_w_rows[2])
    fc2_w_flat = [v for row in fc2_w_rows for v in row]
    fc2_b = [2.0, 2.0 + 1e-5, 1.95, 1.95, 0.2, -0.3]

    m3_tensors = [
        ("fc1.weight", "F32", [32, 256], init_matrix(rng, 32, 256)),
        ("fc1.bias", "F32", [32], [rng.uniform(-0.1, 0.1) for _ in range(32)]),
        ("fc2.weight", "F32", [6, 32], fc2_w_flat),
        ("fc2.bias", "F32", [6], fc2_b),
    ]
    m3_bytes = make_safetensors(m3_tensors)
    m3_features = [f"nt_{i:03d}" for i in range(256)]
    m3_samples = [
        (f"tie_s{s:02d}", [round(rng.gauss(0.0, 1.0), 6) for _ in range(256)])
        for s in range(20)
    ]
    m3_cfg = {
        "classLabels": [f"cls_{i}" for i in range(6)],
        "format": "tsv",
        "layers": [
            {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
            {"type": "activation", "fn": "tanh"},
            {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"},
        ],
        "outputActivation": "softmax",
    }
    cases.append(
        {
            "caseId": "Near-Tie-Boundary-256-tsv",
            "modelName": "Near-Tie-Boundary-256",
            "architecture": "256->32->6 (Linear+Tanh + Linear+Softmax, near-tie logits)",
            "weightDtype": "F32",
            "format": "tsv",
            "modelBytes": m3_bytes,
            "featuresBytes": format_tsv(m3_features, m3_samples),
            "samples": m3_samples,
            "config": m3_cfg,
        }
    )

    return cases


def discover_cli(explicit: str | None) -> Path:
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit))
    candidates.extend(
        [
            REPO_ROOT / "target" / "debug" / "moonwater",
            REPO_ROOT / "target" / "release" / "moonwater",
        ]
    )
    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand.resolve()
    raise FileNotFoundError("Could not locate executable `moonwater` CLI binary.")


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="High-dimensional numerical equivalence & CLI==WASM parity harness for moonwater.mlp-infer."
    )
    parser.add_argument("--seed", type=int, default=20261214, help="Deterministic seed (default: 20261214).")
    parser.add_argument(
        "--cli-bin",
        default=str(REPO_ROOT / "target" / "debug" / "moonwater"),
        help="Path to `moonwater` CLI binary.",
    )
    parser.add_argument(
        "--wasm-path",
        default=str(DEFAULT_WASM_PATH),
        help="Path to sealed `moonwater_mlp_infer_wasm.wasm`.",
    )
    parser.add_argument("--json", dest="json_out", default=None, help="Optional JSON report path.")
    parser.add_argument(
        "--require-torch",
        action="store_true",
        help="Exit non-zero if PyTorch (torch) is not installed.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv if argv is not None else sys.argv[1:])

    try:
        import torch  # type: ignore[import-not-found]

        torch_available = True
        torch_version: str | None = str(torch.__version__)
    except ImportError:
        torch_available = False
        torch_version = None

    require_torch = args.require_torch or os.environ.get("MOONWATER_REQUIRE_TORCH") == "1"
    if require_torch and not torch_available:
        print(
            "ERROR: PyTorch (`torch`) is not installed (required by --require-torch / MOONWATER_REQUIRE_TORCH=1)",
            file=sys.stderr,
        )
        return 1

    cli_bin = discover_cli(args.cli_bin)
    wasm_path = Path(args.wasm_path).resolve()
    if not wasm_path.is_file():
        print(f"ERROR: WASM artifact not found at {wasm_path}", file=sys.stderr)
        return 1
    if not WASM_SDK_ENTRY.is_file():
        print(f"ERROR: @moonwater/wasm dist not found at {WASM_SDK_ENTRY}", file=sys.stderr)
        return 1

    print("=== Project Moonwater `moonwater.mlp-infer` Numerical Equivalence Harness ===")
    print(f"  Seed             : {args.seed}")
    print(f"  Moonwater binary : {cli_bin}")
    print(f"  Sealed WASM      : {wasm_path.relative_to(REPO_ROOT)}")
    print(f"  PyTorch installed: {torch_available}" + (f" ({torch_version})" if torch_version else " (pure-Python IEEE-754 f64 oracle active)"))
    print("  Scientific validation: not-provided (`maturity: released`, Tier 2 numerical equivalence)")
    print()

    t_start = time.monotonic()
    cases = build_models(args.seed)
    results: list[dict[str, Any]] = []

    with tempfile.TemporaryDirectory(prefix="moonwater-mlp-equiv-") as tmp:
        tmp_dir = Path(tmp)
        for idx, c in enumerate(cases):
            t_case = time.monotonic()
            model_path = tmp_dir / f"case_{idx}.safetensors"
            feat_path = tmp_dir / f"case_{idx}.features"
            out_path = tmp_dir / f"case_{idx}.out.json"
            receipt_path = tmp_dir / f"case_{idx}.receipt.json"

            model_path.write_bytes(c["modelBytes"])
            feat_path.write_bytes(c["featuresBytes"])
            cfg_json = json.dumps(c["config"], separators=(",", ":"), sort_keys=True)

            # 1. Pure-Python IEEE-754 f64 oracle
            oracle_bytes, oracle_raw = run_oracle(c["modelBytes"], c["samples"], c["config"])

            # 1b. Optional live PyTorch nn.Module oracle
            torch_eval = try_run_torch(c["modelBytes"], c["samples"], c["config"], c["weightDtype"])

            # 2. Native Rust CLI + ADR-0008 receipt + offline verify-receipt
            r_cli = subprocess.run(
                [
                    str(cli_bin),
                    "run",
                    "moonwater.mlp-infer@1.0.0",
                    "--config",
                    cfg_json,
                    "--input-port",
                    f"model={model_path}",
                    "--input-port",
                    f"features={feat_path}",
                    "--output",
                    str(out_path),
                    "--receipt",
                    str(receipt_path),
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            assert r_cli.returncode == 0, f"{c['caseId']} CLI failed: {r_cli.stderr.decode()}"
            cli_bytes = out_path.read_bytes()
            cli_receipt_bytes = receipt_path.read_bytes()
            cli_receipt_obj = json.loads(cli_receipt_bytes.decode("utf-8"))
            mw_version = cli_receipt_obj["moonwaterVersion"]

            r_verify = subprocess.run(
                [
                    str(cli_bin),
                    "verify-receipt",
                    str(receipt_path),
                    "--input-port",
                    f"model={model_path}",
                    "--input-port",
                    f"features={feat_path}",
                    "--output",
                    str(out_path),
                    "--json",
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            assert r_verify.returncode == 0, f"{c['caseId']} verify-receipt failed: {r_verify.stderr.decode()}"
            verify_obj = json.loads(r_verify.stdout.decode("utf-8"))
            receipt_verified = verify_obj.get("verified") is True
            assert receipt_verified, f"{c['caseId']} receipt not verified: {verify_obj}"

            # 3. Sealed WebAssembly via Node 22 + @moonwater/wasm (moonwater-stream-v1, 0 imports)
            wasm_res = run_wasm_via_sdk(wasm_path, model_path, feat_path, c["config"], mw_version)
            import base64

            wasm_bytes = base64.b64decode(wasm_res["outputBase64"])
            wasm_receipt_bytes = wasm_res["receiptJson"].encode("utf-8")

            cli_vs_wasm_byte_identical = cli_bytes == wasm_bytes
            cli_vs_wasm_receipt_identical = cli_receipt_bytes == wasm_receipt_bytes
            assert cli_vs_wasm_byte_identical, f"{c['caseId']}: CLI != WASM output bytes!"
            assert cli_vs_wasm_receipt_identical, (
                f"{c['caseId']}: CLI != WASM receipt!\nCLI : {cli_receipt_bytes.decode()}\nWASM: {wasm_receipt_bytes.decode()}"
            )

            # 4. Numerical comparison: CLI formatted 6-decimal outputs vs unrounded f64 oracle
            cli_doc = json.loads(cli_bytes.decode("utf-8"))
            oracle_doc = json.loads(oracle_bytes.decode("utf-8"))
            oracle_6dp_byte_identical = cli_bytes == oracle_bytes

            max_abs_logit_diff = 0.0
            max_abs_prob_diff = 0.0
            max_abs_formatted_logit_diff = 0.0
            argmax_flips = 0
            min_top2_gap = float("inf")

            for pred_cli, pred_oracle_raw, pred_oracle_6dp in zip(
                cli_doc["predictions"], oracle_raw, oracle_doc["predictions"]
            ):
                cli_logits = [float(x) for x in pred_cli["logits"]]
                ora_logits = pred_oracle_raw["logits"]
                ora_6dp_logits = [float(x) for x in pred_oracle_6dp["logits"]]

                sorted_ora = sorted(ora_logits, reverse=True)
                if len(sorted_ora) >= 2:
                    min_top2_gap = min(min_top2_gap, sorted_ora[0] - sorted_ora[1])

                for cl, ol, o6 in zip(cli_logits, ora_logits, ora_6dp_logits):
                    max_abs_logit_diff = max(max_abs_logit_diff, abs(cl - ol))
                    max_abs_formatted_logit_diff = max(max_abs_formatted_logit_diff, abs(cl - o6))

                if pred_cli["probabilities"] is not None:
                    cli_probs = [float(x) for x in pred_cli["probabilities"]]
                    for cp, op in zip(cli_probs, pred_oracle_raw["probabilities"]):
                        max_abs_prob_diff = max(max_abs_prob_diff, abs(cp - op))

                if pred_cli["predictedIndex"] != pred_oracle_raw["predictedIndex"]:
                    argmax_flips += 1

            # Assert 6-decimal quantization bound (<= 5.0e-7 + tiny erf tolerance <= 1e-6) & 0 argmax flips
            assert argmax_flips == 0, f"{c['caseId']}: {argmax_flips} argmax flips!"
            assert max_abs_logit_diff <= 1e-6, (
                f"{c['caseId']}: maxAbsLogitDiff={max_abs_logit_diff:.3e} exceeds 1e-6"
            )
            assert max_abs_prob_diff <= 1e-6, (
                f"{c['caseId']}: maxAbsProbDiff={max_abs_prob_diff:.3e} exceeds 1e-6"
            )

            torch_summary: dict[str, Any] | None = None
            if torch_eval is not None:
                t64_logit_diff = 0.0
                t64_prob_diff = 0.0
                t64_flips = 0
                for pred_cli, t_raw in zip(cli_doc["predictions"], torch_eval["float64"]):
                    for cl, tl in zip((float(x) for x in pred_cli["logits"]), t_raw["logits"]):
                        t64_logit_diff = max(t64_logit_diff, abs(cl - tl))
                    if pred_cli["probabilities"] is not None:
                        for cp, tp in zip(
                            (float(x) for x in pred_cli["probabilities"]), t_raw["probabilities"]
                        ):
                            t64_prob_diff = max(t64_prob_diff, abs(cp - tp))
                    if pred_cli["predictedIndex"] != t_raw["predictedIndex"]:
                        t64_flips += 1
                torch_summary = {
                    "torchVersion": torch_eval["torchVersion"],
                    "float64MaxAbsLogitDiff": t64_logit_diff,
                    "float64MaxAbsProbDiff": t64_prob_diff,
                    "float64ArgmaxFlips": t64_flips,
                }
                assert t64_flips == 0, f"{c['caseId']}: torch float64 had {t64_flips} argmax flips!"
                assert t64_logit_diff <= 1e-5, f"{c['caseId']}: torch float64 max|dLogit|={t64_logit_diff:.3e} > 1e-5"
                assert t64_prob_diff <= 1e-5, f"{c['caseId']}: torch float64 max|dProb|={t64_prob_diff:.3e} > 1e-5"
                if "float32" in torch_eval:
                    t32_logit_diff = 0.0
                    t32_prob_diff = 0.0
                    t32_flips = 0
                    for pred_cli, t_raw in zip(cli_doc["predictions"], torch_eval["float32"]):
                        for cl, tl in zip((float(x) for x in pred_cli["logits"]), t_raw["logits"]):
                            t32_logit_diff = max(t32_logit_diff, abs(cl - tl))
                        if pred_cli["probabilities"] is not None:
                            for cp, tp in zip(
                                (float(x) for x in pred_cli["probabilities"]), t_raw["probabilities"]
                            ):
                                t32_prob_diff = max(t32_prob_diff, abs(cp - tp))
                        if pred_cli["predictedIndex"] != t_raw["predictedIndex"]:
                            t32_flips += 1
                    torch_summary["float32MaxAbsLogitDiff"] = t32_logit_diff
                    torch_summary["float32MaxAbsProbDiff"] = t32_prob_diff
                    torch_summary["float32ArgmaxFlips"] = t32_flips
                    assert t32_logit_diff <= 1e-3, f"{c['caseId']}: torch float32 max|dLogit|={t32_logit_diff:.3e} > 1e-3"
                    assert t32_prob_diff <= 1e-3, f"{c['caseId']}: torch float32 max|dProb|={t32_prob_diff:.3e} > 1e-3"

            case_summary = {
                "caseId": c["caseId"],
                "modelName": c["modelName"],
                "architecture": c["architecture"],
                "weightDtype": c["weightDtype"],
                "format": c["format"],
                "outputActivation": c["config"]["outputActivation"],
                "inputDim": cli_doc["inputDim"],
                "outputDim": cli_doc["outputDim"],
                "sampleCount": cli_doc["sampleCount"],
                "modelBytes": len(c["modelBytes"]),
                "modelSha256": cli_doc["modelSha256"],
                "outputSha256": sha256_bytes(cli_bytes),
                "receiptSha256": sha256_bytes(cli_receipt_bytes),
                "minTop2LogitGap": min_top2_gap if math.isfinite(min_top2_gap) else None,
                "maxAbsLogitDiff": max_abs_logit_diff,
                "maxAbsProbDiff": max_abs_prob_diff,
                "maxAbsFormattedLogitDiff": max_abs_formatted_logit_diff,
                "oracleExact6dpByteIdentical": oracle_6dp_byte_identical,
                "argmaxFlips": argmax_flips,
                "cliVsWasmByteIdentical": cli_vs_wasm_byte_identical,
                "cliVsWasmReceiptIdentical": cli_vs_wasm_receipt_identical,
                "receiptVerified": receipt_verified,
                "wasmHostImports": wasm_res["importCount"],
                "wasmStreamed": wasm_res["streamed"],
                "torchMetrics": torch_summary,
                "elapsedSec": round(time.monotonic() - t_case, 3),
            }
            results.append(case_summary)
            print(
                f"  [PASS] {c['caseId']:<28} | n={cli_doc['sampleCount']:>2} | "
                f"max|dLogit|={max_abs_logit_diff:.2e} | max|dProb|={max_abs_prob_diff:.2e} | "
                f"flips={argmax_flips} | CLI==WASM={cli_vs_wasm_byte_identical} | "
                f"receipt={receipt_verified} ({case_summary['elapsedSec']:.2f}s)"
            )

    total_elapsed = round(time.monotonic() - t_start, 3)
    report: dict[str, Any] = {
        "schemaVersion": "1",
        "tier": "2-component-numerical-equivalence",
        "tool": {"id": "moonwater.mlp-infer", "version": "1.0.0", "maturity": "released"},
        "scientificValidation": "not-provided",
        "recordedAtUtc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "platform": f"{platform.platform()} ({platform.machine()})",
        "pythonVersion": platform.python_version(),
        "seed": args.seed,
        "torchAvailable": torch_available,
        "torchVersion": torch_version,
        "wasmSha256": sha256_bytes(wasm_path.read_bytes()),
        "totalCases": len(results),
        "totalSamples": sum(r["sampleCount"] for r in results),
        "totalArgmaxFlips": sum(r["argmaxFlips"] for r in results),
        "allCliVsWasmByteIdentical": all(r["cliVsWasmByteIdentical"] for r in results),
        "allCliVsWasmReceiptIdentical": all(r["cliVsWasmReceiptIdentical"] for r in results),
        "allReceiptsVerified": all(r["receiptVerified"] for r in results),
        "maxAbsLogitDiffOverall": max(r["maxAbsLogitDiff"] for r in results),
        "maxAbsProbDiffOverall": max(r["maxAbsProbDiff"] for r in results),
        "totalElapsedSec": total_elapsed,
        "cases": results,
    }

    if args.json_out:
        out_file = Path(args.json_out)
        out_file.parent.mkdir(parents=True, exist_ok=True)
        out_file.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        print(f"\nWrote JSON report to {out_file}")

    print(
        f"\nPASS: {len(results)}/{len(results)} high-dimensional MLP equivalence suites "
        f"({report['totalSamples']} samples, 0 argmax flips, CLI==WASM output & receipt 100% identical, "
        f"torchAvailable={torch_available}, {total_elapsed:.2f}s)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
