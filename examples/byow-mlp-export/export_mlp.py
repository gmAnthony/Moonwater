#!/usr/bin/env python3
"""Zero-dependency BYOW (Bring Your Own Weights) exporter & parity verifier
for `moonwater.mlp-infer` v1.0.0.

Pure Python 3.10+ stdlib only (no `safetensors`, `numpy`, `torch`, or
`scikit-learn` required to write valid HuggingFace `.safetensors` files or
verify parity against `moonwater mlp-infer`). When `torch` or `scikit-learn`
models are passed, duck-typed inspection extracts frozen weights directly.

Scientific honesty notice (Constitution Articles 2 & 7):
- `moonwater.mlp-infer` is a Tier B generic frozen-model MLP runner
  (`scientificValidation: "not-provided"`).
- Researchers supply their own frozen weights and own assay/clinical validation.

License: MIT OR Apache-2.0
"""

from __future__ import annotations

import hashlib
import json
import math
import shutil
import struct
import subprocess
from pathlib import Path
from typing import Any, Sequence


def _flatten_and_shape(data: Any) -> tuple[list[float], list[int]]:
    """Convert nested Python lists, NumPy arrays, or PyTorch tensors to `(flat, shape)`."""
    if hasattr(data, "detach"):
        data = data.detach()
    if hasattr(data, "cpu"):
        data = data.cpu()
    if hasattr(data, "tolist"):
        data = data.tolist()

    if not isinstance(data, (list, tuple)):
        raise ValueError(f"expected sequence/array for tensor, got {type(data).__name__}")

    shape: list[int] = []
    cur: Any = data
    while isinstance(cur, (list, tuple)):
        shape.append(len(cur))
        if len(cur) == 0:
            raise ValueError("tensor dimensions must be non-empty")
        cur = cur[0]

    flat: list[float] = []

    def _walk(node: Any, depth: int) -> None:
        if depth == len(shape):
            val = float(node)
            if not math.isfinite(val):
                raise ValueError(f"non-finite tensor value {val!r}")
            flat.append(val)
            return
        if not isinstance(node, (list, tuple)) or len(node) != shape[depth]:
            raise ValueError(f"ragged tensor at axis {depth}; expected length {shape[depth]}")
        for item in node:
            _walk(item, depth + 1)

    _walk(data, 0)
    return flat, shape


def write_safetensors(
    tensors: dict[str, Any],
    out_path: str | Path,
    *,
    dtype: str = "F32",
    metadata: dict[str, str] | None = None,
) -> str:
    """Write a standard HuggingFace `.safetensors` file (`F32` or `F64`) using stdlib only.

    Returns the lowercase SHA-256 hex digest of the written `.safetensors` file
    (which matches `modelSha256` emitted by `moonwater.mlp-infer`).
    """
    if dtype not in ("F32", "F64"):
        raise ValueError(f"unsupported dtype {dtype!r}; expected 'F32' or 'F64'")
    if not tensors:
        raise ValueError("tensors dict must be non-empty")

    fmt_char = "<f" if dtype == "F32" else "<d"
    header: dict[str, Any] = {}
    if metadata is not None:
        header["__metadata__"] = {str(k): str(v) for k, v in metadata.items()}

    payload = bytearray()
    for name in sorted(tensors.keys()):
        if name == "__metadata__":
            raise ValueError("tensor name '__metadata__' is reserved")
        flat, shape = _flatten_and_shape(tensors[name])
        start = len(payload)
        pack_fmt = f"{fmt_char[0]}{len(flat)}{fmt_char[1]}"
        raw_bytes = struct.pack(pack_fmt, *flat)
        if dtype == "F32":
            # Verify F32 cast stayed finite (no overflow to +/-inf)
            for idx in range(0, len(raw_bytes), 4):
                v = struct.unpack_from("<f", raw_bytes, idx)[0]
                if not math.isfinite(v):
                    raise ValueError(f"tensor {name!r} overflowed F32 to non-finite value")
        payload.extend(raw_bytes)
        end = len(payload)
        header[name] = {
            "dtype": dtype,
            "shape": shape,
            "data_offsets": [start, end],
        }

    header_bytes = json.dumps(header, separators=(",", ":")).encode("utf-8")
    out_bytes = struct.pack("<Q", len(header_bytes)) + header_bytes + bytes(payload)
    path = Path(out_path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(out_bytes)
    return hashlib.sha256(out_bytes).hexdigest()


def build_mlp_config(
    *,
    layers: list[dict[str, Any]] | None = None,
    ensemble_models: list[list[dict[str, Any]]] | None = None,
    ensemble_aggregation: str = "mean_probabilities",
    feature_format: str = "tsv",
    output_activation: str = "softmax",
    temperature: float | None = None,
    feature_names: Sequence[str] | None = None,
    class_labels: Sequence[str] | None = None,
    sample_id: str | None = None,
    feature_name_column: int | None = None,
    value_column: int | None = None,
    missing_feature_policy: str | None = None,
    duplicate_feature_policy: str | None = None,
    feature_encoding: str | None = None,
    bipolar_threshold: float | None = None,
    abstention: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Build a strict `schema.moonwater.mlp-infer.v1` configuration dict."""
    if (layers is None) == (ensemble_models is None):
        raise ValueError("provide exactly one of `layers` or `ensemble_models`")

    cfg: dict[str, Any] = {
        "format": feature_format,
        "outputActivation": output_activation,
    }
    if layers is not None:
        cfg["layers"] = layers
    else:
        cfg["ensembleModels"] = ensemble_models
        cfg["ensembleAggregation"] = ensemble_aggregation
    if temperature is not None:
        cfg["temperature"] = temperature
    if feature_names is not None:
        cfg["featureNames"] = list(feature_names)
    if class_labels is not None:
        cfg["classLabels"] = list(class_labels)
    if sample_id is not None:
        cfg["sampleId"] = sample_id
    if feature_name_column is not None:
        cfg["featureNameColumn"] = feature_name_column
    if value_column is not None:
        cfg["valueColumn"] = value_column
    if missing_feature_policy is not None:
        cfg["missingFeaturePolicy"] = missing_feature_policy
    if duplicate_feature_policy is not None:
        cfg["duplicateFeaturePolicy"] = duplicate_feature_policy
    if feature_encoding is not None:
        cfg["featureEncoding"] = feature_encoding
    if bipolar_threshold is not None:
        cfg["bipolarThreshold"] = bipolar_threshold
    if abstention is not None:
        cfg["abstention"] = abstention
    return cfg


def export_mlp_bundle(
    tensors: dict[str, Any],
    config: dict[str, Any],
    out_dir: str | Path,
    *,
    model_filename: str = "model.safetensors",
    config_filename: str = "model_config.json",
    dtype: str = "F32",
    metadata: dict[str, str] | None = None,
) -> dict[str, Any]:
    """Write `model.safetensors` and `model_config.json` into `out_dir`."""
    out = Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    model_path = out / model_filename
    config_path = out / config_filename
    sha256 = write_safetensors(tensors, model_path, dtype=dtype, metadata=metadata)
    config_path.write_text(json.dumps(config, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return {
        "modelPath": str(model_path),
        "configPath": str(config_path),
        "modelSha256": sha256,
        "dtype": dtype,
    }


def _standard_scaler_to_batch_norm(
    scaler: Any, prefix: str, tensors: dict[str, Any], eps: float = 1e-12
) -> dict[str, Any]:
    """Map a fitted scikit-learn `StandardScaler` onto a leading `batch_norm` layer.

    Moonwater `batch_norm` computes `(x - runningMean) / sqrt(runningVar + eps)`.
    When `scaler.var_` is available (or `scaler.scale_`), setting
    `runningVar = max(0.0, scale^2 - eps)` reproduces `(x - mean) / scale` cleanly
    (exact up to `eps = 1e-12` when `scale > 0`).
    """
    mean_flat, mean_shape = _flatten_and_shape(scaler.mean_)
    if len(mean_shape) != 1:
        raise ValueError("StandardScaler.mean_ must be 1D")

    if hasattr(scaler, "scale_") and scaler.scale_ is not None:
        scale_flat, _ = _flatten_and_shape(scaler.scale_)
        var_flat = [max(0.0, s * s - eps) for s in scale_flat]
    elif hasattr(scaler, "var_") and scaler.var_ is not None:
        var_raw, _ = _flatten_and_shape(scaler.var_)
        var_flat = [max(0.0, v - eps) if v > eps else v for v in var_raw]
    else:
        raise ValueError("StandardScaler must expose `scale_` or `var_`")

    mean_key = f"{prefix}.running_mean"
    var_key = f"{prefix}.running_var"
    tensors[mean_key] = mean_flat
    tensors[var_key] = var_flat
    return {
        "type": "batch_norm",
        "runningMean": mean_key,
        "runningVar": var_key,
        "eps": eps,
    }


def export_pytorch_sequential(
    model: Any,
    out_dir: str | Path,
    *,
    feature_names: Sequence[str] | None = None,
    class_labels: Sequence[str] | None = None,
    output_activation: str = "softmax",
    feature_format: str = "tsv",
    dtype: str = "F32",
    standard_scaler: Any | None = None,
    extra_config: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Export a frozen PyTorch `nn.Sequential` (or list of modules) to Moonwater.

    Supported modules (matched by class name so `torch` is optional):
    - `Linear` (`weight`, optional `bias`)
    - `LayerNorm` (optional `weight`, `bias`, `eps`)
    - `BatchNorm1d` (`running_mean`, `running_var`, optional `weight`, `bias`, `eps`)
    - `ReLU`, `GELU` (`approximate="none"` or `"tanh"`), `Sigmoid`, `Tanh`
    - `Dropout` / `Identity` (skipped cleanly in inference mode)
    """
    tensors: dict[str, Any] = {}
    layers: list[dict[str, Any]] = []

    if standard_scaler is not None:
        layers.append(_standard_scaler_to_batch_norm(standard_scaler, "scaler", tensors))

    modules = list(model.children()) if hasattr(model, "children") else list(model)
    for idx, mod in enumerate(modules):
        cls = type(mod).__name__
        prefix = f"layer_{idx}"
        if cls in ("Dropout", "Identity"):
            continue
        if cls == "Linear":
            w_key = f"{prefix}.weight"
            tensors[w_key] = mod.weight
            spec: dict[str, Any] = {"type": "linear", "weight": w_key}
            if getattr(mod, "bias", None) is not None:
                b_key = f"{prefix}.bias"
                tensors[b_key] = mod.bias
                spec["bias"] = b_key
            layers.append(spec)
        elif cls == "LayerNorm":
            spec = {"type": "layer_norm", "eps": float(getattr(mod, "eps", 1e-5))}
            if getattr(mod, "weight", None) is not None:
                w_key = f"{prefix}.weight"
                tensors[w_key] = mod.weight
                spec["weight"] = w_key
            if getattr(mod, "bias", None) is not None:
                b_key = f"{prefix}.bias"
                tensors[b_key] = mod.bias
                spec["bias"] = b_key
            layers.append(spec)
        elif cls == "BatchNorm1d":
            rm_key = f"{prefix}.running_mean"
            rv_key = f"{prefix}.running_var"
            tensors[rm_key] = mod.running_mean
            tensors[rv_key] = mod.running_var
            spec = {
                "type": "batch_norm",
                "runningMean": rm_key,
                "runningVar": rv_key,
                "eps": float(getattr(mod, "eps", 1e-5)),
            }
            if getattr(mod, "weight", None) is not None:
                w_key = f"{prefix}.weight"
                tensors[w_key] = mod.weight
                spec["weight"] = w_key
            if getattr(mod, "bias", None) is not None:
                b_key = f"{prefix}.bias"
                tensors[b_key] = mod.bias
                spec["bias"] = b_key
            layers.append(spec)
        elif cls == "ReLU":
            layers.append({"type": "activation", "fn": "relu"})
        elif cls == "GELU":
            approx = getattr(mod, "approximate", "none")
            fn = "gelu_tanh" if approx == "tanh" else "gelu"
            layers.append({"type": "activation", "fn": fn})
        elif cls == "Sigmoid":
            layers.append({"type": "activation", "fn": "sigmoid"})
        elif cls == "Tanh":
            layers.append({"type": "activation", "fn": "tanh"})
        else:
            raise ValueError(
                f"unsupported PyTorch module {cls!r} at index {idx}; "
                "moonwater.mlp-infer supports Linear, LayerNorm, BatchNorm1d, ReLU, GELU, Sigmoid, Tanh"
            )

    cfg = build_mlp_config(
        layers=layers,
        feature_format=feature_format,
        output_activation=output_activation,
        feature_names=feature_names,
        class_labels=class_labels,
        **(extra_config or {}),
    )
    return export_mlp_bundle(
        tensors,
        cfg,
        out_dir,
        dtype=dtype,
        metadata={"exported_by": "moonwater-byow-mlp-export", "source": "pytorch"},
    )


def _transpose_2d(matrix: Any) -> list[list[float]]:
    flat, shape = _flatten_and_shape(matrix)
    if len(shape) != 2:
        raise ValueError(f"expected 2D matrix, got shape {shape}")
    rows, cols = shape
    return [[flat[r * cols + c] for r in range(rows)] for c in range(cols)]


def export_sklearn_mlp(
    estimator: Any,
    out_dir: str | Path,
    *,
    feature_names: Sequence[str] | None = None,
    class_labels: Sequence[str] | None = None,
    feature_format: str = "tsv",
    dtype: str = "F64",
    extra_config: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Export a fitted scikit-learn `MLPClassifier`, `MLPRegressor`, or
    `Pipeline([StandardScaler, MLPClassifier|MLPRegressor])` to Moonwater.

    Transposes scikit-learn's `[in_features, out_features]` `coefs_` matrices
    into Moonwater/PyTorch `[out_features, in_features]` layout and maps an
    optional leading `StandardScaler` step onto `batch_norm`.
    """
    scaler = None
    mlp = estimator
    if hasattr(estimator, "steps"):
        steps = list(estimator.steps)
        if len(steps) == 2 and type(steps[0][1]).__name__ == "StandardScaler":
            scaler = steps[0][1]
            mlp = steps[1][1]
        elif len(steps) == 1:
            mlp = steps[0][1]
        else:
            raise ValueError(
                "Pipeline must contain `[MLP]` or `[StandardScaler, MLP]`"
            )

    if not hasattr(mlp, "coefs_") or not hasattr(mlp, "intercepts_"):
        raise ValueError("estimator must be a fitted MLPClassifier or MLPRegressor with coefs_/intercepts_")

    act_map = {
        "relu": "relu",
        "tanh": "tanh",
        "logistic": "sigmoid",
        "identity": None,
    }
    act_name = getattr(mlp, "activation", "relu")
    if act_name not in act_map:
        raise ValueError(f"unsupported sklearn MLP activation {act_name!r}")
    hidden_act = act_map[act_name]

    out_act_raw = getattr(mlp, "out_activation_", "softmax")
    out_act_map = {
        "softmax": "softmax",
        "logistic": "sigmoid",
        "identity": "none",
    }
    if out_act_raw not in out_act_map:
        raise ValueError(f"unsupported sklearn out_activation_ {out_act_raw!r}")
    output_activation = out_act_map[out_act_raw]

    tensors: dict[str, Any] = {}
    layers: list[dict[str, Any]] = []
    if scaler is not None:
        layers.append(_standard_scaler_to_batch_norm(scaler, "scaler", tensors))

    coefs = list(mlp.coefs_)
    intercepts = list(mlp.intercepts_)
    if len(coefs) != len(intercepts) or not coefs:
        raise ValueError("coefs_ and intercepts_ must be non-empty and same length")

    for idx, (w_mat, b_vec) in enumerate(zip(coefs, intercepts)):
        w_key = f"fc{idx + 1}.weight"
        b_key = f"fc{idx + 1}.bias"
        tensors[w_key] = _transpose_2d(w_mat)
        tensors[b_key] = b_vec
        layers.append({"type": "linear", "weight": w_key, "bias": b_key})
        is_last = idx == len(coefs) - 1
        if not is_last and hidden_act is not None:
            layers.append({"type": "activation", "fn": hidden_act})

    if class_labels is None and hasattr(mlp, "classes_") and output_activation == "softmax":
        class_labels = [str(c) for c in mlp.classes_]

    cfg = build_mlp_config(
        layers=layers,
        feature_format=feature_format,
        output_activation=output_activation,
        feature_names=feature_names,
        class_labels=class_labels,
        **(extra_config or {}),
    )
    return export_mlp_bundle(
        tensors,
        cfg,
        out_dir,
        dtype=dtype,
        metadata={"exported_by": "moonwater-byow-mlp-export", "source": "sklearn"},
    )


def verify_parity(
    model_path: str | Path,
    config_path: str | Path,
    feature_names: Sequence[str],
    samples: Sequence[tuple[str, Sequence[float]]],
    expected_probabilities: Sequence[Sequence[float]] | None = None,
    expected_logits: Sequence[Sequence[float]] | None = None,
    *,
    cli_bin: str | Path | None = None,
    tol: float = 1e-5,
) -> dict[str, Any]:
    """Run `moonwater mlp-infer` on `samples` and verify exact numerical parity.

    Returns the parsed canonical JSON output from `moonwater mlp-infer` plus
    `maxAbsDiff` against expected probabilities/logits.
    """
    exe = str(cli_bin) if cli_bin is not None else (shutil.which("moonwater") or "moonwater")
    lines = ["\t".join(["sample_id", *feature_names])]
    for sid, vals in samples:
        if len(vals) != len(feature_names):
            raise ValueError(f"sample {sid!r} has {len(vals)} values, expected {len(feature_names)}")
        lines.append("\t".join([sid, *(f"{float(v):.12g}" for v in vals)]))
    tsv_bytes = ("\n".join(lines) + "\n").encode("utf-8")

    proc = subprocess.run(
        [
            exe,
            "mlp-infer",
            "--model",
            str(model_path),
            "--config",
            f"@{config_path}",
            "--features",
            "-",
        ],
        input=tsv_bytes,
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"moonwater mlp-infer failed (rc={proc.returncode}): {proc.stderr.decode('utf-8', 'replace')}"
        )

    out = json.loads(proc.stdout.decode("utf-8"))
    expected_sha = hashlib.sha256(Path(model_path).read_bytes()).hexdigest()
    if out.get("modelSha256") != expected_sha:
        raise AssertionError(f"modelSha256 mismatch: {out.get('modelSha256')} != {expected_sha}")

    max_diff = 0.0
    preds = out["predictions"]
    if len(preds) != len(samples):
        raise AssertionError(f"expected {len(samples)} predictions, got {len(preds)}")

    if expected_probabilities is not None:
        for pred, exp in zip(preds, expected_probabilities):
            got = [float(x) for x in pred["probabilities"]]
            for g, e in zip(got, exp):
                max_diff = max(max_diff, abs(g - float(e)))
    if expected_logits is not None:
        for pred, exp in zip(preds, expected_logits):
            got = [float(x) for x in pred["logits"]]
            for g, e in zip(got, exp):
                max_diff = max(max_diff, abs(g - float(e)))

    if max_diff > tol:
        raise AssertionError(f"numerical parity exceeded tol={tol}: maxAbsDiff={max_diff}")

    return {"result": out, "maxAbsDiff": max_diff}
