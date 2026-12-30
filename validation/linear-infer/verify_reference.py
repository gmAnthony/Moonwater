#!/usr/bin/env python3
"""Independent pure-Python stdlib oracle for moonwater.linear-infer (ADR-0037)."""

from __future__ import annotations

import hashlib
import json
import math
import os
import struct
import subprocess
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "linear-infer" / "fixtures"


def find_moonwater_bin() -> Path:
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    for rel in ("target/debug/moonwater", "target/release/moonwater"):
        cand = REPO_ROOT / rel
        if cand.is_file():
            return cand
    subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=REPO_ROOT, check=True)
    return REPO_ROOT / "target" / "debug" / "moonwater"


def load_safetensors(path: Path) -> tuple[str, dict[str, tuple[list[int], list[float]]]]:
    raw = path.read_bytes()
    sha = hashlib.sha256(raw).hexdigest()
    hlen = struct.unpack_from("<Q", raw, 0)[0]
    hdr = json.loads(raw[8 : 8 + hlen].decode("utf-8"))
    payload = raw[8 + hlen :]
    out: dict[str, tuple[list[int], list[float]]] = {}
    for name, info in hdr.items():
        if name == "__metadata__":
            continue
        s, e = info["data_offsets"]
        dt = info["dtype"]
        fmt = "<d" if dt == "F64" else "<f"
        step = 8 if dt == "F64" else 4
        vals = [struct.unpack_from(fmt, payload, off)[0] for off in range(s, e, step)]
        out[name] = (info["shape"], vals)
    return sha, out


def main() -> int:
    mw = find_moonwater_bin()

    # 1. Masked linear + softmax + 4/2 renormalization
    lin_model = FIXTURES / "demo-linear.safetensors"
    lin_feats = FIXTURES / "features-masked.tsv"
    lin_cfg = {
        "classLabels": ["synthetic_pos", "synthetic_neg"],
        "featureNames": ["cg0001", "cg0002", "cg0003", "cg0004"],
        "minObservedFeatures": 2,
        "minTopProbability": 0.9,
    }
    sha, tensors = load_safetensors(lin_model)
    w_shape, w_vals = tensors["weight"]
    _, b_vals = tensors["bias"]
    assert w_shape == [2, 4]
    # Observed: cg0001=1.0, cg0002=0.8; scale = 4/2 = 2.0
    logits = [
        (w_vals[0] * 1.0 + w_vals[1] * 0.8) * 2.0 + b_vals[0],
        (w_vals[4] * 1.0 + w_vals[5] * 0.8) * 2.0 + b_vals[1],
    ]
    mz = max(logits)
    exps = [math.exp(z - mz) for z in logits]
    probs = [e / sum(exps) for e in exps]

    res = subprocess.run(
        [
            str(mw),
            "run",
            "moonwater.linear-infer@0.1.0",
            "--config",
            json.dumps(lin_cfg),
            "--input-port",
            f"model={lin_model}",
            "--input-port",
            f"features={lin_feats}",
        ],
        check=True,
        capture_output=True,
    )
    assert res.stdout == (FIXTURES / "expected-linear.json").read_bytes()
    doc = json.loads(res.stdout.decode("utf-8"))
    assert doc["modelSha256"] == sha
    assert doc["scientificValidation"] == "not-provided"
    p0 = doc["predictions"][0]
    assert abs(p0["logits"][0] - logits[0]) < 1e-6
    assert abs(p0["probabilities"][0] - probs[0]) < 1e-6
    assert p0["abstain"] is False
    assert p0["predictedClass"] == "synthetic_pos"

    # 2. Abstention gate exits 0 with abstain: true and predictedClass: null
    abs_cfg = dict(lin_cfg, minObservedFeatures=3, minObservedFraction=0.75)
    res_abs = subprocess.run(
        [
            str(mw),
            "run",
            "moonwater.linear-infer@0.1.0",
            "--config",
            json.dumps(abs_cfg),
            "--input-port",
            f"model={lin_model}",
            "--input-port",
            f"features={lin_feats}",
        ],
        check=True,
        capture_output=True,
    )
    doc_abs = json.loads(res_abs.stdout.decode("utf-8"))
    pa = doc_abs["predictions"][0]
    assert pa["abstain"] is True
    assert pa["predictedClass"] is None
    assert pa["abstainReasons"] == [
        "insufficient_observed_features",
        "insufficient_observed_fraction",
    ]

    # 3. NNLS deconvolution oracle
    nnls_model = FIXTURES / "demo-nnls.safetensors"
    nnls_feats = FIXTURES / "features-nnls.tsv"
    nnls_cfg = {
        "mode": "nnls",
        "format": "wide_tsv",
        "weightTensor": "signature",
        "biasTensor": None,
        "classLabels": ["cell_A", "cell_B", "cell_C"],
    }
    nnls_sha, _ = load_safetensors(nnls_model)
    res_nnls = subprocess.run(
        [
            str(mw),
            "run",
            "moonwater.linear-infer@0.1.0",
            "--config",
            json.dumps(nnls_cfg),
            "--input-port",
            f"model={nnls_model}",
            "--input-port",
            f"features={nnls_feats}",
        ],
        check=True,
        capture_output=True,
    )
    assert res_nnls.stdout == (FIXTURES / "expected-nnls.json").read_bytes()
    doc_n = json.loads(res_nnls.stdout.decode("utf-8"))
    assert doc_n["modelSha256"] == nnls_sha
    for p in doc_n["predictions"]:
        assert p["probabilities"] == [0.6, 0.4, 0.0]
        assert p["residualL2"] == 0.0

    print("PASS linear-infer verification (masked linear + abstention gate + NNLS deconvolution matched independent Python oracle)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
