#!/usr/bin/env python3
"""Stdlib-only Bring-Your-Own-Weights (BYOW) exporter for `moonwater.linear-infer@0.1.0`.

Exports frozen linear/logistic/softmax classifiers (`weight` [C, D] + optional `bias` [C])
and NNLS reference signature matrices (`signature` [D, K]) to HuggingFace `.safetensors`
format (F64 or F32) plus a companion canonical Moonwater JSON configuration file.

Scientific honesty notice: Project Moonwater ships zero clinical model weights.
This exporter converts user-owned, externally validated coefficients for offline
evaluation under `scientificValidation: "not-provided"`.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import struct
from pathlib import Path
from typing import Sequence


def write_safetensors(
    out_path: Path,
    tensors: dict[str, tuple[Sequence[int], Sequence[float]]],
    *,
    dtype: str = "F64",
) -> str:
    """Serialize 1D/2D numeric tensors to deterministic `.safetensors` and return SHA-256 hex."""
    if dtype not in ("F32", "F64"):
        raise ValueError(f"unsupported dtype {dtype!r}; expected 'F32' or 'F64'")
    fmt = "<f" if dtype == "F32" else "<d"
    payload = bytearray()
    header: dict[str, dict[str, object]] = {}
    for name in sorted(tensors):
        shape, flat_vals = tensors[name]
        expected = 1
        for dim in shape:
            if dim <= 0:
                raise ValueError(f"tensor {name!r} has non-positive dimension {dim}")
            expected *= dim
        if len(flat_vals) != expected:
            raise ValueError(
                f"tensor {name!r} expected {expected} elements for shape {list(shape)}, got {len(flat_vals)}"
            )
        start = len(payload)
        for v in flat_vals:
            fv = float(v)
            if fv != fv or fv in (float("inf"), float("-inf")):
                raise ValueError(f"tensor {name!r} contains non-finite value")
            payload.extend(struct.pack(fmt, fv))
        end = len(payload)
        header[name] = {"dtype": dtype, "shape": list(shape), "data_offsets": [start, end]}

    header_bytes = json.dumps(header, separators=(",", ":"), sort_keys=True).encode("utf-8")
    raw = struct.pack("<Q", len(header_bytes)) + header_bytes + bytes(payload)
    out_path.write_bytes(raw)
    return hashlib.sha256(raw).hexdigest()


def export_linear_model(
    weights: Sequence[Sequence[float]],
    bias: Sequence[float] | None,
    *,
    out_safetensors: Path,
    out_config: Path,
    feature_names: Sequence[str] | None = None,
    class_labels: Sequence[str] | None = None,
    activation: str = "softmax",
    feature_format: str = "feature_tsv",
    renormalize_missing: bool = True,
    min_observed_features: int | None = None,
    min_top_probability: float | None = None,
    min_top_margin: float | None = None,
    dtype: str = "F64",
) -> str:
    """Export a 2D [C, D] linear/logistic/softmax classifier + Moonwater config JSON."""
    if not weights or not weights[0]:
        raise ValueError("weights must be a non-empty 2D matrix [C, D]")
    n_classes = len(weights)
    n_features = len(weights[0])
    flat_w: list[float] = []
    for row in weights:
        if len(row) != n_features:
            raise ValueError("all weight rows must have identical feature length")
        flat_w.extend(float(x) for x in row)

    tensors: dict[str, tuple[Sequence[int], Sequence[float]]] = {
        "weight": ([n_classes, n_features], flat_w)
    }
    bias_name: str | None = None
    if bias is not None:
        if len(bias) != n_classes:
            raise ValueError(f"bias length {len(bias)} != n_classes {n_classes}")
        tensors["bias"] = ([n_classes], [float(x) for x in bias])
        bias_name = "bias"

    sha256 = write_safetensors(out_safetensors, tensors, dtype=dtype)
    cfg: dict[str, object] = {
        "mode": "linear",
        "format": feature_format,
        "weightTensor": "weight",
        "biasTensor": bias_name,
        "activation": activation,
        "renormalizeMissing": renormalize_missing,
    }
    if feature_names is not None:
        cfg["featureNames"] = list(feature_names)
    if class_labels is not None:
        cfg["classLabels"] = list(class_labels)
    if min_observed_features is not None:
        cfg["minObservedFeatures"] = int(min_observed_features)
    if min_top_probability is not None:
        cfg["minTopProbability"] = float(min_top_probability)
    if min_top_margin is not None:
        cfg["minTopMargin"] = float(min_top_margin)

    out_config.write_text(json.dumps(cfg, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return sha256


def export_nnls_signature(
    signature_matrix: Sequence[Sequence[float]],
    *,
    out_safetensors: Path,
    out_config: Path,
    feature_names: Sequence[str] | None = None,
    class_labels: Sequence[str] | None = None,
    feature_format: str = "wide_tsv",
    normalize_weights: bool = True,
    dtype: str = "F64",
) -> str:
    """Export a 2D [D, K] NNLS reference signature matrix + Moonwater config JSON."""
    if not signature_matrix or not signature_matrix[0]:
        raise ValueError("signature_matrix must be a non-empty 2D matrix [D, K]")
    n_features = len(signature_matrix)
    n_sigs = len(signature_matrix[0])
    flat_a: list[float] = []
    for row in signature_matrix:
        if len(row) != n_sigs:
            raise ValueError("all signature rows must have identical signature count")
        flat_a.extend(float(x) for x in row)

    sha256 = write_safetensors(
        out_safetensors,
        {"signature": ([n_features, n_sigs], flat_a)},
        dtype=dtype,
    )
    cfg: dict[str, object] = {
        "mode": "nnls",
        "format": feature_format,
        "weightTensor": "signature",
        "biasTensor": None,
        "normalizeWeights": normalize_weights,
    }
    if feature_names is not None:
        cfg["featureNames"] = list(feature_names)
    if class_labels is not None:
        cfg["classLabels"] = list(class_labels)

    out_config.write_text(json.dumps(cfg, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return sha256


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Export frozen linear/logistic or NNLS signature JSON to Moonwater safetensors."
    )
    parser.add_argument("--spec-json", required=True, help="Input JSON containing weights/signature.")
    parser.add_argument("--out-model", required=True, help="Output .safetensors path.")
    parser.add_argument("--out-config", required=True, help="Output Moonwater config JSON path.")
    parser.add_argument("--dtype", choices=["F32", "F64"], default="F64")
    args = parser.parse_args()

    spec = json.loads(Path(args.spec_json).read_text(encoding="utf-8"))
    mode = spec.get("mode", "linear")
    if mode == "linear":
        digest = export_linear_model(
            spec["weights"],
            spec.get("bias"),
            out_safetensors=Path(args.out_model),
            out_config=Path(args.out_config),
            feature_names=spec.get("featureNames"),
            class_labels=spec.get("classLabels"),
            activation=spec.get("activation", "softmax"),
            feature_format=spec.get("format", "feature_tsv"),
            renormalize_missing=spec.get("renormalizeMissing", True),
            min_observed_features=spec.get("minObservedFeatures"),
            min_top_probability=spec.get("minTopProbability"),
            min_top_margin=spec.get("minTopMargin"),
            dtype=args.dtype,
        )
    elif mode == "nnls":
        digest = export_nnls_signature(
            spec["signature"],
            out_safetensors=Path(args.out_model),
            out_config=Path(args.out_config),
            feature_names=spec.get("featureNames"),
            class_labels=spec.get("classLabels"),
            feature_format=spec.get("format", "wide_tsv"),
            normalize_weights=spec.get("normalizeWeights", True),
            dtype=args.dtype,
        )
    else:
        raise ValueError(f"unsupported mode {mode!r}")

    print(f"Exported {mode} safetensors ({args.dtype}) SHA-256={digest}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
