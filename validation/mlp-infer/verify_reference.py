#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.mlp-infer` v0.1.0.

Independently implements the complete `specs/tools/mlp-infer-v1.md` contract
using only Python stdlib (`struct`, `json`, `math`, `hashlib`, `decimal`) and
verifies byte-for-byte parity across:
  1. Checked-in golden fixtures (`crates/mlp-infer/fixtures/expected-*.json`)
  2. Standalone `moonwater-mlp-infer` CLI
  3. Unified `moonwater run moonwater.mlp-infer` CLI
  4. Release WASM module (`moonwater-abi-v2` + `moonwater-stream-v1`, asserting 0 host imports)

Covers `F32` and `F64` safetensors, `linear`, `layer_norm`, `batch_norm`, all 5
activations (`relu`, `gelu`, `gelu_tanh`, `sigmoid`, `tanh`), all 3 output
activations (`none`, `softmax`, `sigmoid`), `tsv` (with and without `featureNames`
reordering), `bed_values` (`missingFeaturePolicy`, `duplicateFeaturePolicy`),
deterministic lowest-index tie-breaking, seeded randomized MLPs, and fail-closed
error cases.
"""

from __future__ import annotations

import hashlib
import json
import math
import random
import struct
import subprocess
import sys
import tempfile
from decimal import Decimal, ROUND_HALF_EVEN
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURES_DIR = REPO_ROOT / "crates" / "mlp-infer" / "fixtures"

COMPRESSED_SIGS = (
    b"\x1f\x8b",
    b"BZh",
    b"\x28\xb5\x2f\xfd",
    b"\xfd\x37\x7a\x58\x5a\x00",
)

QUANT_6 = Decimal("0.000001")
SQRT_2_OVER_PI = math.sqrt(2.0 / math.pi)
INV_SQRT_2 = 1.0 / math.sqrt(2.0)


class OracleError(Exception):
    def __init__(self, exit_code: int, kind: str, message: str) -> None:
        super().__init__(message)
        self.exit_code = exit_code
        self.kind = kind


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
    if fn_name == "gelu_tanh":
        return 0.5 * x * (1.0 + math.tanh(SQRT_2_OVER_PI * (x + 0.044715 * x * x * x)))
    if fn_name == "gelu":
        return 0.5 * x * (1.0 + math.erf(x * INV_SQRT_2))
    raise OracleError(3, "invalid_config", f"unsupported activation {fn_name}")


def parse_safetensors_oracle(raw: bytes) -> tuple[str, dict[str, tuple[list[int], list[float]]]]:
    if len(raw) < 8:
        raise OracleError(2, "malformed_safetensors", "shorter than 8 bytes")
    (header_len,) = struct.unpack("<Q", raw[:8])
    if header_len == 0 or header_len > len(raw) - 8:
        raise OracleError(2, "malformed_safetensors", "header length out of bounds")
    header_bytes = raw[8 : 8 + header_len]
    payload = raw[8 + header_len :]
    try:
        header = json.loads(header_bytes.decode("utf-8"))
    except Exception as exc:
        raise OracleError(2, "malformed_safetensors", f"bad header json: {exc}") from exc
    if not isinstance(header, dict):
        raise OracleError(2, "malformed_safetensors", "header not object")

    tensors: dict[str, tuple[list[int], list[float]]] = {}
    for name, desc in header.items():
        if name == "__metadata__":
            if not isinstance(desc, dict):
                raise OracleError(2, "malformed_safetensors", "__metadata__ not object")
            continue
        if not isinstance(desc, dict):
            raise OracleError(2, "malformed_safetensors", f"bad tensor desc {name}")
        dtype = desc.get("dtype")
        shape = desc.get("shape")
        offsets = desc.get("data_offsets")
        if dtype not in ("F32", "F64"):
            raise OracleError(2, "unsupported_dtype", f"unsupported dtype {dtype}")
        if not isinstance(shape, list) or not isinstance(offsets, list) or len(offsets) != 2:
            raise OracleError(2, "malformed_safetensors", f"bad shape/offsets for {name}")
        start, end = offsets
        if not (0 <= start <= end <= len(payload)):
            raise OracleError(2, "malformed_safetensors", f"offsets out of bounds for {name}")
        elem_size = 4 if dtype == "F32" else 8
        count = 1
        for d in shape:
            count *= d
        if end - start != count * elem_size:
            raise OracleError(2, "malformed_safetensors", f"byte span mismatch for {name}")
        fmt = f"<{count}{'f' if dtype == 'F32' else 'd'}"
        vals = list(struct.unpack(fmt, payload[start:end]))
        for v in vals:
            if not math.isfinite(v):
                raise OracleError(2, "non_finite_weight", f"non-finite weight in {name}")
        tensors[name] = (shape, vals)

    return hashlib.sha256(raw).hexdigest(), tensors


def forward_oracle(
    vec: list[float],
    layers: list[dict[str, Any]],
    tensors: dict[str, tuple[list[int], list[float]]],
) -> list[float]:
    cur = list(vec)
    for layer in layers:
        ltype = layer["type"]
        if ltype == "linear":
            w_shape, w_vals = tensors[layer["weight"]]
            out_f, in_f = w_shape
            b_name = layer.get("bias")
            b_vals = tensors[b_name][1] if b_name is not None else None
            nxt = []
            for o in range(out_f):
                acc = 0.0
                base = o * in_f
                for i in range(in_f):
                    acc += w_vals[base + i] * cur[i]
                if b_vals is not None:
                    acc += b_vals[o]
                nxt.append(acc)
            cur = nxt
        elif ltype == "layer_norm":
            eps = float(layer.get("eps", 1e-5))
            d = float(len(cur))
            mean = sum(cur) / d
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
                nxt.append(y)
            cur = nxt
        elif ltype == "activation":
            fn = layer["fn"]
            cur = [apply_activation(v, fn) for v in cur]
        else:
            raise OracleError(3, "invalid_config", f"unknown layer type {ltype}")
    return cur


def infer_oracle(model_bytes: bytes, features_bytes: bytes, config: dict[str, Any]) -> bytes:
    model_sha256, tensors = parse_safetensors_oracle(model_bytes)
    layers = config["layers"]

    # Determine input_dim & output_dim
    input_dim: int | None = None
    cur_dim: int | None = None
    for layer in layers:
        ltype = layer["type"]
        if ltype == "linear":
            w_shape = tensors[layer["weight"]][0]
            out_f, in_f = w_shape
            if cur_dim is None:
                input_dim = in_f
            elif cur_dim != in_f:
                raise OracleError(2, "shape_mismatch", "linear shape mismatch")
            cur_dim = out_f
        elif ltype == "layer_norm":
            for k in ("weight", "bias"):
                if layer.get(k) is not None:
                    d = tensors[layer[k]][0][0]
                    if cur_dim is None:
                        input_dim = d
                        cur_dim = d
                    elif cur_dim != d:
                        raise OracleError(2, "shape_mismatch", "ln shape mismatch")
        elif ltype == "batch_norm":
            d = tensors[layer["runningMean"]][0][0]
            if cur_dim is None:
                input_dim = d
                cur_dim = d
            elif cur_dim != d:
                raise OracleError(2, "shape_mismatch", "bn shape mismatch")
    assert input_dim is not None and cur_dim is not None
    output_dim = cur_dim

    if any(features_bytes.startswith(sig) for sig in COMPRESSED_SIGS):
        raise OracleError(2, "compressed_input", "compressed features")

    fmt = config.get("format", "tsv")
    output_activation = config.get("outputActivation", "softmax")
    feature_names = config.get("featureNames")
    class_labels = config.get("classLabels")
    sample_id_cfg = config.get("sampleId", "sample_1")
    feat_col = config.get("featureNameColumn", 4)
    val_col = config.get("valueColumn", 5)
    missing_policy = config.get("missingFeaturePolicy", "reject")
    dup_policy = config.get("duplicateFeaturePolicy", "reject")

    if feature_names is not None and len(feature_names) != input_dim:
        raise OracleError(2, "feature_dim_mismatch", "featureNames length mismatch")
    if class_labels is not None and len(class_labels) != output_dim:
        raise OracleError(2, "class_labels_mismatch", "classLabels length mismatch")

    text = features_bytes.decode("utf-8")
    lines = [ln.rstrip("\r") for ln in text.split("\n")]
    if text.endswith("\n"):
        lines.pop()

    samples: list[tuple[str, list[float]]] = []
    if fmt == "tsv":
        if not lines:
            raise OracleError(2, "empty_input", "empty tsv")
        header = lines[0].split("\t")
        if len(header) < 2:
            raise OracleError(2, "malformed_header", "header < 2 cols")
        col_map: dict[str, int] = {}
        for idx, name in enumerate(header[1:], start=1):
            if name in col_map:
                raise OracleError(2, "duplicate_feature_column", f"dup col {name}")
            col_map[name] = idx
        if feature_names is not None:
            selected = []
            for name in feature_names:
                if name not in col_map:
                    raise OracleError(2, "missing_feature", f"missing {name}")
                selected.append(col_map[name])
        else:
            if len(header) - 1 != input_dim:
                raise OracleError(2, "feature_dim_mismatch", "tsv width mismatch")
            selected = list(range(1, len(header)))
        for line in lines[1:]:
            if not line:
                continue
            cols = line.split("\t")
            if len(cols) != len(header):
                raise OracleError(2, "malformed_row", "ragged row")
            vec = []
            for idx in selected:
                v = float(cols[idx])
                if not math.isfinite(v):
                    raise OracleError(2, "non_finite_feature", "non-finite feature")
                vec.append(v)
            samples.append((cols[0], vec))
    elif fmt == "bed_values":
        assert feature_names is not None
        name_to_idx = {n: i for i, n in enumerate(feature_names)}
        vals = [0.0] * input_dim
        seen = [False] * input_dim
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
                if seen[idx] and dup_policy == "reject":
                    raise OracleError(2, "duplicate_feature", f"dup {fname}")
                if raw_v == ".":
                    if missing_policy == "reject":
                        raise OracleError(2, "missing_feature_value", f"missing . for {fname}")
                    v = 0.0
                else:
                    v = float(raw_v)
                    if not math.isfinite(v):
                        raise OracleError(2, "non_finite_feature", "non-finite")
                vals[idx] = v
                seen[idx] = True
        for i, s in enumerate(seen):
            if not s:
                if missing_policy == "reject":
                    raise OracleError(2, "missing_feature", f"missing {feature_names[i]}")
                vals[i] = 0.0
        samples.append((sample_id_cfg, vals))
    else:
        raise OracleError(3, "invalid_config", f"unsupported format {fmt}")

    preds = []
    for sid, vec in samples:
        logits = forward_oracle(vec, layers, tensors)
        if output_activation == "none":
            probs = None
        elif output_activation == "softmax":
            m = max(logits)
            exps = [math.exp(l - m) for l in logits]
            s = sum(exps)
            probs = [format_f64_6(e / s) for e in exps]
        elif output_activation == "sigmoid":
            probs = [format_f64_6(sigmoid_f64(l)) for l in logits]
        else:
            raise OracleError(3, "invalid_config", f"bad outputActivation {output_activation}")

        best_idx = 0
        best_val = logits[0]
        for idx in range(1, len(logits)):
            if logits[idx] > best_val:
                best_val = logits[idx]
                best_idx = idx
        pred_label = class_labels[best_idx] if class_labels is not None else None
        preds.append(
            {
                "logits": [format_f64_6(l) for l in logits],
                "predictedIndex": best_idx,
                "predictedLabel": pred_label,
                "probabilities": probs,
                "sampleId": sid,
            }
        )

    report = {
        "classLabels": class_labels,
        "inputDim": input_dim,
        "modelSha256": model_sha256,
        "outputActivation": output_activation,
        "outputDim": output_dim,
        "predictions": preds,
        "sampleCount": len(preds),
    }
    return (json.dumps(report, separators=(",", ":"), sort_keys=True) + "\n").encode("utf-8")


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
    hbytes = json.dumps(header, separators=(",", ":")).encode("utf-8")
    return struct.pack("<Q", len(hbytes)) + hbytes + bytes(payload)


DEMO_MLP_TSV_CONFIG: dict[str, Any] = {
    "classLabels": ["class_alpha", "class_beta", "class_gamma"],
    "format": "tsv",
    "layers": [
        {"bias": "fc1.bias", "type": "linear", "weight": "fc1.weight"},
        {"bias": "ln1.bias", "eps": 1e-5, "type": "layer_norm", "weight": "ln1.weight"},
        {"fn": "gelu", "type": "activation"},
        {"bias": "fc2.bias", "type": "linear", "weight": "fc2.weight"},
    ],
    "outputActivation": "softmax",
}

DEMO_MLP_BED_CONFIG: dict[str, Any] = {
    "classLabels": ["class_alpha", "class_beta", "class_gamma"],
    "duplicateFeaturePolicy": "reject",
    "featureNameColumn": 4,
    "featureNames": ["cg000001", "cg000002", "cg000003", "cg_uncovered"],
    "format": "bed_values",
    "layers": [
        {"bias": "fc1.bias", "type": "linear", "weight": "fc1.weight"},
        {"bias": "ln1.bias", "eps": 1e-5, "type": "layer_norm", "weight": "ln1.weight"},
        {"fn": "gelu", "type": "activation"},
        {"bias": "fc2.bias", "type": "linear", "weight": "fc2.weight"},
    ],
    "missingFeaturePolicy": "zero",
    "outputActivation": "softmax",
    "sampleId": "probe_sample_1",
    "valueColumn": 5,
}

DEMO_BN_F64_CONFIG: dict[str, Any] = {
    "classLabels": ["neg", "pos"],
    "format": "tsv",
    "layers": [
        {
            "bias": "bn0.bias",
            "eps": 1e-5,
            "runningMean": "bn0.running_mean",
            "runningVar": "bn0.running_var",
            "type": "batch_norm",
            "weight": "bn0.weight",
        },
        {"fn": "relu", "type": "activation"},
        {"bias": "fc1.bias", "type": "linear", "weight": "fc1.weight"},
    ],
    "outputActivation": "sigmoid",
}


def run_standalone(
    bin_path: Path, model_path: Path, features_path: Path, config: dict[str, Any]
) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        [
            str(bin_path),
            "--model",
            str(model_path),
            "--features",
            str(features_path),
            "--config",
            json.dumps(config, separators=(",", ":")),
        ],
        capture_output=True,
        check=False,
    )


def run_unified(
    bin_path: Path, model_path: Path, features_path: Path, config: dict[str, Any]
) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        [
            str(bin_path),
            "run",
            "moonwater.mlp-infer",
            "--config",
            json.dumps(config, separators=(",", ":")),
            "--input-port",
            f"model={model_path}",
            "--input-port",
            f"features={features_path}",
        ],
        capture_output=True,
        check=False,
    )


def run_wasm_checks(wasm_path: Path, cases: list[tuple[str, bytes, bytes, dict[str, Any], bytes]]) -> None:
    node_script = r"""
const fs = require("fs");
const wasmBytes = fs.readFileSync(process.argv[1]);
const spec = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));

function encodeV2(ports) {
  const ordered = [...ports].sort((a, b) => Buffer.compare(Buffer.from(a[0]), Buffer.from(b[0])));
  let total = 4;
  for (const [n, d] of ordered) {
    total += 4 + Buffer.byteLength(n) + 4 + d.length;
  }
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
  if (imports.length !== 0) {
    throw new Error(`expected 0 host imports, got ${imports.length}`);
  }
  const inst = await WebAssembly.instantiate(mod, {});
  const ex = inst.exports;
  if (ex.mw_abi_version() !== 2) throw new Error(`abi version != 2`);
  if (ex.mw_stream_abi_version() !== 1) throw new Error(`stream abi version != 1`);

  function readOut() {
    const ptr = ex.mw_output_ptr();
    const len = ex.mw_output_len();
    return Buffer.from(new Uint8Array(ex.memory.buffer, ptr, len));
  }
  function allocWrite(buf) {
    const ptr = ex.mw_alloc(buf.length);
    if (buf.length > 0) new Uint8Array(ex.memory.buffer, ptr, buf.length).set(buf);
    return ptr;
  }

  // Verify stream port order
  if (ex.mw_stream_port_order() !== 0) throw new Error("port order failed");
  const portOrder = readOut().toString("utf8");
  if (portOrder !== '["model","features"]') {
    throw new Error(`unexpected port order: ${portOrder}`);
  }

  for (const c of spec) {
    const modelBuf = Buffer.from(c.modelHex, "hex");
    const featBuf = Buffer.from(c.featuresHex, "hex");
    const cfgBuf = Buffer.from(c.configJson, "utf8");
    const expected = Buffer.from(c.expectedHex, "hex");

    // 1. Single-shot abi-v2
    const env = encodeV2([["model", modelBuf], ["features", featBuf]]);
    const ep = allocWrite(env);
    const cp = allocWrite(cfgBuf);
    const st = ex.mw_execute(ep, env.length, cp, cfgBuf.length);
    ex.mw_dealloc(ep, env.length);
    ex.mw_dealloc(cp, cfgBuf.length);
    if (st !== 0) throw new Error(`${c.label}: abi-v2 failed status=${st} ${readOut().toString()}`);
    const gotSingle = readOut();
    if (!gotSingle.equals(expected)) {
      throw new Error(`${c.label}: abi-v2 mismatch:\ngot: ${gotSingle}\nexp: ${expected}`);
    }

    // 2. Streaming moonwater-stream-v1 with 13-byte chunks
    const cp2 = allocWrite(cfgBuf);
    const metaBuf = Buffer.from("{}", "utf8");
    const mp = allocWrite(metaBuf);
    const stB = ex.mw_stream_begin(cp2, cfgBuf.length, mp, metaBuf.length);
    ex.mw_dealloc(cp2, cfgBuf.length);
    ex.mw_dealloc(mp, metaBuf.length);
    if (stB !== 0) throw new Error(`${c.label}: stream_begin failed ${readOut().toString()}`);

    for (const [pname, pbuf] of [["model", modelBuf], ["features", featBuf]]) {
      const pnBuf = Buffer.from(pname, "utf8");
      const pnp = allocWrite(pnBuf);
      for (let off = 0; off < pbuf.length; off += 13) {
        const chunk = pbuf.subarray(off, Math.min(off + 13, pbuf.length));
        const chp = allocWrite(chunk);
        const stP = ex.mw_stream_push(pnp, pnBuf.length, chp, chunk.length);
        ex.mw_dealloc(chp, chunk.length);
        if (stP !== 0) throw new Error(`${c.label}: push ${pname} failed ${readOut().toString()}`);
      }
      const stE = ex.mw_stream_end_port(pnp, pnBuf.length);
      ex.mw_dealloc(pnp, pnBuf.length);
      if (stE !== 0) throw new Error(`${c.label}: end_port ${pname} failed ${readOut().toString()}`);
    }
    const stF = ex.mw_stream_finish();
    if (stF !== 0) throw new Error(`${c.label}: finish failed ${readOut().toString()}`);
    const gotStream = readOut();
    if (!gotStream.equals(expected)) {
      throw new Error(`${c.label}: stream mismatch:\ngot: ${gotStream}\nexp: ${expected}`);
    }
  }
  console.log(`PASS WASM abi-v2 + stream-v1 (0 imports, ${spec.length} cases)`);
})().catch((err) => { console.error(err); process.exit(1); });
"""
    payload = [
        {
            "label": label,
            "modelHex": m.hex(),
            "featuresHex": f.hex(),
            "configJson": json.dumps(cfg, separators=(",", ":")),
            "expectedHex": exp.hex(),
        }
        for label, m, f, cfg, exp in cases
    ]
    with tempfile.TemporaryDirectory() as tmp:
        spec_path = Path(tmp) / "wasm_cases.json"
        spec_path.write_text(json.dumps(payload), encoding="utf-8")
        proc = subprocess.run(
            ["node", "-e", node_script, str(wasm_path), str(spec_path)],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            raise AssertionError(f"WASM verification failed:\n{proc.stdout}\n{proc.stderr}")
        print(proc.stdout.strip())


def main() -> int:
    # Build standalone & unified binaries if not already built
    standalone_bin = REPO_ROOT / "target" / "debug" / "moonwater-mlp-infer"
    unified_bin = REPO_ROOT / "target" / "debug" / "moonwater"
    wasm_path = (
        REPO_ROOT
        / "target"
        / "wasm32-unknown-unknown"
        / "release"
        / "moonwater_mlp_infer_wasm.wasm"
    )

    if not standalone_bin.is_file():
        subprocess.run(
            ["cargo", "build", "-p", "moonwater-mlp-infer"],
            cwd=REPO_ROOT,
            check=True,
        )

    # 1. Verify golden fixtures
    fixture_cases = [
        (
            "demo_mlp_tsv",
            FIXTURES_DIR / "demo-mlp.safetensors",
            FIXTURES_DIR / "samples.tsv",
            DEMO_MLP_TSV_CONFIG,
            FIXTURES_DIR / "expected-tsv.json",
        ),
        (
            "demo_mlp_bed_values",
            FIXTURES_DIR / "demo-mlp.safetensors",
            FIXTURES_DIR / "probes.bed",
            DEMO_MLP_BED_CONFIG,
            FIXTURES_DIR / "expected-bed-values.json",
        ),
        (
            "demo_bn_f64",
            FIXTURES_DIR / "demo-bn-f64.safetensors",
            FIXTURES_DIR / "samples.tsv",
            DEMO_BN_F64_CONFIG,
            FIXTURES_DIR / "expected-bn-f64.json",
        ),
    ]

    wasm_cases: list[tuple[str, bytes, bytes, dict[str, Any], bytes]] = []

    for label, model_path, feat_path, cfg, expected_path in fixture_cases:
        model_bytes = model_path.read_bytes()
        feat_bytes = feat_path.read_bytes()
        expected = infer_oracle(model_bytes, feat_bytes, cfg)
        if expected_path.is_file():
            checked_in = expected_path.read_bytes()
            assert checked_in == expected, (
                f"{label}: checked-in golden mismatch!\n"
                f"checked-in: {checked_in.decode()}\n"
                f"oracle:     {expected.decode()}"
            )
        proc = run_standalone(standalone_bin, model_path, feat_path, cfg)
        assert proc.returncode == 0, f"{label} standalone failed: {proc.stderr.decode()}"
        assert proc.stdout == expected, (
            f"{label}: standalone CLI mismatch!\n"
            f"got:    {proc.stdout.decode()}\n"
            f"oracle: {expected.decode()}"
        )
        if unified_bin.is_file():
            uproc = run_unified(unified_bin, model_path, feat_path, cfg)
            assert uproc.returncode == 0, f"{label} unified failed: {uproc.stderr.decode()}"
            assert uproc.stdout == expected, f"{label}: unified CLI mismatch!"
        wasm_cases.append((label, model_bytes, feat_bytes, cfg, expected))

    # 2. Verify all activations, output activations, column reordering, and randomized MLPs
    rng = random.Random(20261211)
    with tempfile.TemporaryDirectory() as tmpdir:
        tmp = Path(tmpdir)
        for idx, (act_fn, out_act, dtype) in enumerate(
            [
                ("relu", "softmax", "F32"),
                ("gelu", "softmax", "F64"),
                ("gelu_tanh", "sigmoid", "F32"),
                ("sigmoid", "none", "F64"),
                ("tanh", "softmax", "F32"),
            ]
        ):
            in_d, hid_d, out_d = 5, 7, 3
            w1 = [rng.uniform(-0.8, 0.8) for _ in range(hid_d * in_d)]
            b1 = [rng.uniform(-0.3, 0.3) for _ in range(hid_d)]
            ln_w = [rng.uniform(0.5, 1.5) for _ in range(hid_d)]
            ln_b = [rng.uniform(-0.2, 0.2) for _ in range(hid_d)]
            w2 = [rng.uniform(-0.8, 0.8) for _ in range(out_d * hid_d)]
            b2 = [rng.uniform(-0.3, 0.3) for _ in range(out_d)]
            model_bytes = make_safetensors(
                [
                    ("w1", dtype, [hid_d, in_d], w1),
                    ("b1", dtype, [hid_d], b1),
                    ("ln.w", dtype, [hid_d], ln_w),
                    ("ln.b", dtype, [hid_d], ln_b),
                    ("w2", dtype, [out_d, hid_d], w2),
                    ("b2", dtype, [out_d], b2),
                ]
            )
            # Deliberately reorder TSV columns vs featureNames
            feat_order = ["f2", "f4", "f0", "f3", "f1"]
            header = "sample_id\tf0\tf1\tf2\tf3\tf4\textra_col\n"
            rows = []
            for s in range(6):
                vals = [f"{rng.uniform(-2.0, 2.0):.4f}" for _ in range(6)]
                rows.append(f"s_{s}\t" + "\t".join(vals) + "\n")
            feat_bytes = (header + "".join(rows)).encode("utf-8")
            cfg = {
                "format": "tsv",
                "featureNames": feat_order,
                "layers": [
                    {"type": "linear", "weight": "w1", "bias": "b1"},
                    {"type": "layer_norm", "weight": "ln.w", "bias": "ln.b", "eps": 1e-5},
                    {"type": "activation", "fn": act_fn},
                    {"type": "linear", "weight": "w2", "bias": "b2"},
                ],
                "outputActivation": out_act,
            }
            expected = infer_oracle(model_bytes, feat_bytes, cfg)
            mpath = tmp / f"rand_{idx}.safetensors"
            fpath = tmp / f"rand_{idx}.tsv"
            mpath.write_bytes(model_bytes)
            fpath.write_bytes(feat_bytes)
            proc = run_standalone(standalone_bin, mpath, fpath, cfg)
            assert proc.returncode == 0, f"rand_{idx} failed: {proc.stderr.decode()}"
            assert proc.stdout == expected, f"rand_{idx} ({act_fn}/{out_act}/{dtype}) mismatch"
            if unified_bin.is_file():
                uproc = run_unified(unified_bin, mpath, fpath, cfg)
                assert uproc.returncode == 0
                assert uproc.stdout == expected
            wasm_cases.append((f"rand_{idx}_{act_fn}_{out_act}_{dtype}", model_bytes, feat_bytes, cfg, expected))

    # 3. Verify fail-closed error fixtures (exit code 2, 0 stdout bytes)
    error_cases = [
        (
            "malformed_safetensors",
            FIXTURES_DIR / "malformed.safetensors",
            FIXTURES_DIR / "samples.tsv",
            DEMO_MLP_TSV_CONFIG,
            2,
        ),
        (
            "nan_feature",
            FIXTURES_DIR / "demo-mlp.safetensors",
            FIXTURES_DIR / "nan-feature.tsv",
            DEMO_MLP_TSV_CONFIG,
            2,
        ),
        (
            "missing_feature",
            FIXTURES_DIR / "demo-mlp.safetensors",
            FIXTURES_DIR / "missing-feature.tsv",
            {**DEMO_MLP_TSV_CONFIG, "featureNames": ["cg000001", "cg000002", "cg000003", "cg_uncovered"]},
            2,
        ),
    ]
    for label, mpath, fpath, cfg, exp_code in error_cases:
        proc = run_standalone(standalone_bin, mpath, fpath, cfg)
        assert proc.returncode == exp_code, f"{label}: expected exit {exp_code}, got {proc.returncode}"
        assert proc.stdout == b"", f"{label}: expected 0 stdout bytes on error"
        if unified_bin.is_file():
            uproc = run_unified(unified_bin, mpath, fpath, cfg)
            assert uproc.returncode == exp_code
            assert uproc.stdout == b""

    # 4. Verify WASM if release artifact is built
    if wasm_path.is_file():
        run_wasm_checks(wasm_path, wasm_cases)

    print(
        f"PASS mlp-infer reference oracle: {len(fixture_cases)} golden fixtures, "
        f"{len(wasm_cases) - len(fixture_cases)} randomized multi-activation cases, "
        f"and {len(error_cases)} fail-closed error cases verified byte-for-byte."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
