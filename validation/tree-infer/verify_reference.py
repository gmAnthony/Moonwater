#!/usr/bin/env python3
"""Independent pure-Python stdlib oracle for moonwater.tree-infer@0.1.0 (ADR-0039)."""

from __future__ import annotations

import argparse
from decimal import Decimal, ROUND_HALF_EVEN
import hashlib
import json
import math
import os
import struct
import subprocess
import tempfile
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "tree-infer" / "fixtures"

ABSTAIN_CONFIG = {
    "minObservedFeatures": 3,
    "minObservedFraction": "0.75",
    "maxMissingSplitsFraction": "0.5",
    "minTopProbability": "0.9",
    "minTopMargin": "0.7",
}


def find_moonwater_bin(cli_bin: str | None = None) -> Path:
    if cli_bin:
        return Path(cli_bin).resolve()
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    for rel in ("target/debug/moonwater", "target/release/moonwater"):
        cand = REPO_ROOT / rel
        if cand.is_file():
            return cand
    subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=REPO_ROOT, check=True)
    return REPO_ROOT / "target" / "debug" / "moonwater"


def fmt_6dp(val: float) -> str:
    # Exact round-half-to-even to 6 decimal places matching Rust f64::round_ties_even.
    d = Decimal.from_float(val * 1_000_000.0).quantize(Decimal("1"), rounding=ROUND_HALF_EVEN)
    v = float(d) / 1_000_000.0
    if v == 0.0:
        v = 0.0
    return f"{v:.6f}"


def load_safetensors_tree(path: Path) -> tuple[str, dict[str, Any]]:
    raw = path.read_bytes()
    sha = hashlib.sha256(raw).hexdigest()
    hlen = struct.unpack_from("<Q", raw, 0)[0]
    hdr = json.loads(raw[8 : 8 + hlen].decode("utf-8"))
    payload = raw[8 + hlen :]
    meta = hdr["__metadata__"]
    assert meta["format"] == "moonwater.tree-ensemble.v1"

    def decode(name: str) -> tuple[list[int], list[Any]]:
        info = hdr[name]
        s, e = info["data_offsets"]
        dt = info["dtype"]
        if dt == "F64":
            vals = [struct.unpack_from("<d", payload, off)[0] for off in range(s, e, 8)]
        elif dt == "F32":
            vals = [float(struct.unpack_from("<f", payload, off)[0]) for off in range(s, e, 4)]
        elif dt == "I32":
            vals = [struct.unpack_from("<i", payload, off)[0] for off in range(s, e, 4)]
        elif dt == "U8":
            vals = list(payload[s:e])
        else:
            raise ValueError(f"unexpected dtype {dt}")
        return info["shape"], vals

    model: dict[str, Any] = {
        "model_format": "safetensors",
        "feature_names": json.loads(meta["feature_names"]),
        "class_labels": json.loads(meta["class_labels"]) if "class_labels" in meta else None,
        "split_operator": meta["split_operator"],
        "link": meta["link"],
        "tree_roots": decode("tree_roots")[1],
        "tree_class_index": decode("tree_class_index")[1],
        "tree_weights": decode("tree_weights")[1],
        "base_scores": decode("base_scores")[1],
        "feature_indices": decode("feature_indices")[1],
        "thresholds": decode("thresholds")[1],
        "left_children": decode("left_children")[1],
        "right_children": decode("right_children")[1],
        "node_flags": decode("node_flags")[1],
        "leaf_values": None,
        "leaf_indices": None,
    }
    if "leaf_values" in hdr:
        sh, flat = decode("leaf_values")
        n_l, n_o = sh
        model["leaf_values"] = [flat[i * n_o : (i + 1) * n_o] for i in range(n_l)]
        model["leaf_indices"] = decode("leaf_indices")[1]
    return sha, model


def load_json_tree(path: Path) -> tuple[str, dict[str, Any]]:
    raw = path.read_bytes()
    sha = hashlib.sha256(raw).hexdigest()
    doc = json.loads(raw.decode("utf-8"))
    assert doc["format"] == "moonwater-tree-json-v1"
    return sha, {
        "model_format": "json",
        "feature_names": doc["featureNames"],
        "class_labels": doc.get("classLabels"),
        "split_operator": doc["splitOperator"],
        "link": doc["link"],
        "tree_roots": doc["treeRoots"],
        "tree_class_index": doc["treeClassIndex"],
        "tree_weights": doc["treeWeights"],
        "base_scores": doc["baseScores"],
        "feature_indices": doc["featureIndices"],
        "thresholds": doc["thresholds"],
        "left_children": doc["leftChildren"],
        "right_children": doc["rightChildren"],
        "node_flags": doc["nodeFlags"],
        "leaf_values": doc.get("leafValues"),
        "leaf_indices": doc.get("leafIndices"),
    }


def load_features(
    path: Path,
    feature_names: list[str],
    fmt: str,
    sample_id: str = "sample_1",
    treat_nan_as_missing: bool = False,
) -> list[tuple[str, list[float], list[bool]]]:
    fmap = {n: i for i, n in enumerate(feature_names)}
    lines = path.read_text(encoding="utf-8").splitlines()
    if fmt == "feature_tsv":
        vals = [0.0] * len(feature_names)
        obs = [False] * len(feature_names)
        for line in lines[1:]:
            cols = line.split("\t")
            fid, raw_v, raw_o = cols[0], cols[1], cols[2]
            if fid not in fmap:
                continue
            if raw_o == "1":
                fv = float(raw_v)
                if math.isnan(fv) and treat_nan_as_missing:
                    continue
                vals[fmap[fid]] = 0.0 if fv == 0.0 else fv
                obs[fmap[fid]] = True
        return [(sample_id, vals, obs)]
    hdr = lines[0].split("\t")
    col_map = [fmap.get(c) for c in hdr[1:]]
    samples = []
    for line in lines[1:]:
        cols = line.split("\t")
        sid = cols[0]
        vals = [0.0] * len(feature_names)
        obs = [False] * len(feature_names)
        for cell, idx in zip(cols[1:], col_map):
            if idx is None or cell in ("", "NA", "."):
                continue
            fv = float(cell)
            if math.isnan(fv) and treat_nan_as_missing:
                continue
            vals[idx] = 0.0 if fv == 0.0 else fv
            obs[idx] = True
        samples.append((sid, vals, obs))
    return samples


def oracle_infer_bytes(
    model_sha: str,
    model: dict[str, Any],
    features_path: Path,
    cfg: dict[str, Any],
) -> bytes:
    fmt = cfg.get("format", "feature_tsv")
    eff_link = cfg.get("linkOverride") or model["link"]
    treat_nan = bool(cfg.get("treatNanAsMissing", False))
    samples = load_features(
        features_path,
        model["feature_names"],
        fmt,
        sample_id=str(cfg.get("sampleId", "sample_1")),
        treat_nan_as_missing=treat_nan,
    )

    n_features = len(model["feature_names"])
    n_outputs = len(model["base_scores"])
    n_trees = len(model["tree_roots"])
    n_nodes = len(model["feature_indices"])
    split_op = model["split_operator"]

    weight_sums = [0.0] * n_outputs
    for t in range(n_trees):
        tc = model["tree_class_index"][t]
        w = model["tree_weights"][t]
        if tc == -1:
            for c in range(n_outputs):
                weight_sums[c] += w
        else:
            weight_sums[tc] += w

    pred_chunks: list[str] = []
    for sid, vals, obs in samples:
        scores = list(model["base_scores"])
        total_splits = 0
        missing_splits = 0
        for t in range(n_trees):
            u = model["tree_roots"][t]
            while model["feature_indices"][u] != -1:
                f = model["feature_indices"][u]
                total_splits += 1
                fl = model["node_flags"][u]
                if obs[f]:
                    x = vals[f]
                    thr = model["thresholds"][u]
                    if split_op == "le":
                        go_left = x <= thr
                    elif split_op == "lt":
                        go_left = x < thr
                    else:
                        go_left = (x < thr) if (fl & 0x02) else (x <= thr)
                else:
                    missing_splits += 1
                    go_left = bool(fl & 0x01)
                u = model["left_children"][u] if go_left else model["right_children"][u]

            w = model["tree_weights"][t]
            tc = model["tree_class_index"][t]
            if tc == -1:
                li = model["leaf_indices"][u]
                for c in range(n_outputs):
                    scores[c] += w * model["leaf_values"][li][c]
            else:
                scores[tc] += w * model["thresholds"][u]

        obs_cnt = sum(1 for b in obs if b)
        obs_frac = obs_cnt / n_features
        miss_frac = (missing_splits / total_splits) if total_splits > 0 else 0.0

        probs: list[float] | None
        if eff_link == "identity":
            probs = None
        elif eff_link == "sigmoid":
            z = scores[0]
            p1 = (1.0 / (1.0 + math.exp(-z))) if z >= 0.0 else (math.exp(z) / (1.0 + math.exp(z)))
            probs = [1.0 - p1, p1]
        elif eff_link == "softmax":
            mz = max(scores)
            exps = [math.exp(z - mz) for z in scores]
            s = sum(exps)
            probs = [e / s for e in exps]
        else:  # mean_proba
            probs = [scores[c] / weight_sums[c] for c in range(n_outputs)]

        top_idx: int | None = None
        top_p: float | None = None
        top_m: float | None = None
        if probs is not None:
            top_idx = 0
            top_p = probs[0]
            for idx in range(1, len(probs)):
                if probs[idx] > top_p:
                    top_p = probs[idx]
                    top_idx = idx
            second = max(p for i, p in enumerate(probs) if i != top_idx) if len(probs) >= 2 else 0.0
            top_m = max(0.0, top_p - second) if len(probs) >= 2 else top_p

        reasons: list[str] = []
        if cfg.get("minObservedFeatures") is not None and obs_cnt < int(cfg["minObservedFeatures"]):
            reasons.append("insufficient_observed_features")
        if cfg.get("minObservedFraction") is not None and obs_frac < float(cfg["minObservedFraction"]):
            reasons.append("low_observed_fraction")
        if (
            cfg.get("maxMissingSplitsFraction") is not None
            and total_splits > 0
            and miss_frac > float(cfg["maxMissingSplitsFraction"])
        ):
            reasons.append("excessive_missing_splits")
        if cfg.get("minTopProbability") is not None and top_p is not None and top_p < float(cfg["minTopProbability"]):
            reasons.append("low_top_probability")
        if cfg.get("minTopMargin") is not None and top_m is not None and top_m < float(cfg["minTopMargin"]):
            reasons.append("low_top_margin")

        abstain = len(reasons) > 0
        if abstain or top_idx is None:
            pred_idx_s = "null"
            pred_cls_s = "null"
        else:
            pred_idx_s = str(top_idx)
            lbl = model["class_labels"][top_idx] if model["class_labels"] else f"class_{top_idx}"
            pred_cls_s = json.dumps(lbl)

        probs_s = "null" if probs is None else "[" + ",".join(fmt_6dp(p) for p in probs) + "]"
        raw_s = "[" + ",".join(fmt_6dp(v) for v in scores) + "]"
        tm_s = "null" if top_m is None else fmt_6dp(top_m)
        tp_s = "null" if top_p is None else fmt_6dp(top_p)
        reasons_s = "[" + ",".join(json.dumps(r) for r in reasons) + "]"

        pred_chunks.append(
            "{"
            f"\"abstain\":{'true' if abstain else 'false'},"
            f"\"abstainReasons\":{reasons_s},"
            f"\"missingSplitsFraction\":{fmt_6dp(miss_frac)},"
            f"\"missingSplitsTraversed\":{missing_splits},"
            f"\"observedFeatureCount\":{obs_cnt},"
            f"\"observedFraction\":{fmt_6dp(obs_frac)},"
            f"\"predictedClass\":{pred_cls_s},"
            f"\"predictedIndex\":{pred_idx_s},"
            f"\"probabilities\":{probs_s},"
            f"\"rawScores\":{raw_s},"
            f"\"sampleId\":{json.dumps(sid)},"
            f"\"topMargin\":{tm_s},"
            f"\"topProbability\":{tp_s},"
            f"\"totalModelFeatures\":{n_features},"
            f"\"totalSplitsTraversed\":{total_splits}"
            "}"
        )

    out = (
        "{"
        f"\"link\":{json.dumps(eff_link)},"
        f"\"modelFormat\":{json.dumps(model['model_format'])},"
        f"\"modelSha256\":{json.dumps(model_sha)},"
        f"\"nFeatures\":{n_features},"
        f"\"nNodes\":{n_nodes},"
        f"\"nOutputs\":{n_outputs},"
        f"\"nTrees\":{n_trees},"
        f"\"predictions\":[{','.join(pred_chunks)}],"
        f"\"sampleCount\":{len(samples)},"
        f"\"scientificValidation\":\"not-provided\","
        f"\"splitOperator\":{json.dumps(split_op)}"
        "}\n"
    )
    return out.encode("utf-8")


def run_tool(
    cli_bin: Path,
    standalone: bool,
    model_path: Path,
    features_path: Path,
    cfg: dict[str, Any],
    *,
    expect_rc: int = 0,
) -> subprocess.CompletedProcess[bytes]:
    if standalone:
        cmd = [
            str(cli_bin),
            "--model",
            str(model_path),
            "--features",
            str(features_path),
            "--config",
            json.dumps(cfg),
        ]
    else:
        cmd = [
            str(cli_bin),
            "run",
            "moonwater.tree-infer@0.1.0",
            "--config",
            json.dumps(cfg),
            "--input-port",
            f"model={model_path}",
            "--input-port",
            f"features={features_path}",
        ]
    res = subprocess.run(cmd, capture_output=True)
    if res.returncode != expect_rc:
        raise AssertionError(
            f"expected exit {expect_rc}, got {res.returncode}\ncmd={cmd}\nstderr={res.stderr.decode('utf-8', 'replace')}"
        )
    return res


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli-bin", help="Path to moonwater CLI binary")
    parser.add_argument(
        "--standalone-bin",
        help="Path to standalone moonwater-tree-infer binary (for pre-integration verification)",
    )
    args = parser.parse_args()

    standalone = args.standalone_bin is not None
    bin_path = Path(args.standalone_bin).resolve() if standalone else find_moonwater_bin(args.cli_bin)

    # 1. GBDT sigmoid + "lt" exact boundary (x == threshold)
    gbdt_model = FIXTURES / "demo-gbdt.safetensors"
    obs_feats = FIXTURES / "features-observed.tsv"
    gbdt_sha, gbdt_parsed = load_safetensors_tree(gbdt_model)
    expected_gbdt = oracle_infer_bytes(gbdt_sha, gbdt_parsed, obs_feats, {})
    assert expected_gbdt == (FIXTURES / "expected-gbdt.json").read_bytes()
    res_gbdt = run_tool(bin_path, standalone, gbdt_model, obs_feats, {})
    assert res_gbdt.stdout == expected_gbdt

    # 2. All 5 abstention gates + missing default_left routing (exit 0)
    miss_feats = FIXTURES / "features-missing.tsv"
    expected_abs = oracle_infer_bytes(gbdt_sha, gbdt_parsed, miss_feats, ABSTAIN_CONFIG)
    assert expected_abs == (FIXTURES / "expected-abstain.json").read_bytes()
    res_abs = run_tool(bin_path, standalone, gbdt_model, miss_feats, ABSTAIN_CONFIG)
    assert res_abs.stdout == expected_abs

    # 3. Vector-leaf 3-class Random Forest (mean_proba + "le" boundary + wide_tsv)
    rf_model = FIXTURES / "demo-rf-vec.safetensors"
    wide_feats = FIXTURES / "wide-samples.tsv"
    rf_sha, rf_parsed = load_safetensors_tree(rf_model)
    rf_cfg = {"format": "wide_tsv"}
    expected_rf = oracle_infer_bytes(rf_sha, rf_parsed, wide_feats, rf_cfg)
    assert expected_rf == (FIXTURES / "expected-rf.json").read_bytes()
    res_rf = run_tool(bin_path, standalone, rf_model, wide_feats, rf_cfg)
    assert res_rf.stdout == expected_rf

    # 4. Canonical JSON model parity (moonwater-tree-json-v1)
    json_model = FIXTURES / "demo-tree.json"
    json_sha, json_parsed = load_json_tree(json_model)
    json_cfg = {"modelFormat": "json"}
    expected_json = oracle_infer_bytes(json_sha, json_parsed, obs_feats, json_cfg)
    res_json = run_tool(bin_path, standalone, json_model, obs_feats, json_cfg)
    assert res_json.stdout == expected_json
    assert json.loads(res_json.stdout)["predictions"] == json.loads(expected_gbdt)["predictions"]

    # 5. missingFeaturePolicy=reject fails closed (exit 2)
    run_tool(
        bin_path,
        standalone,
        gbdt_model,
        miss_feats,
        {"missingFeaturePolicy": "reject"},
        expect_rc=2,
    )

    # 6. Literal NaN fails closed by default, routes via default_left when treatNanAsMissing=true
    with tempfile.TemporaryDirectory() as tmp:
        nan_tsv = Path(tmp) / "nan.tsv"
        nan_tsv.write_text(
            "sample_id\tcg0001\tcg0002\tcg0003\tcg0004\n"
            "s_nan\t0.8\tNaN\tNaN\t0.1\n",
            encoding="utf-8",
        )
        run_tool(bin_path, standalone, gbdt_model, nan_tsv, {"format": "wide_tsv"}, expect_rc=2)
        nan_cfg = {"format": "wide_tsv", "treatNanAsMissing": True}
        res_nan = run_tool(bin_path, standalone, gbdt_model, nan_tsv, nan_cfg, expect_rc=0)
        assert res_nan.stdout == oracle_infer_bytes(gbdt_sha, gbdt_parsed, nan_tsv, nan_cfg)

    print(
        "PASS tree-infer verification (GBDT sigmoid/lt + 5 abstention gates + vector-leaf RF mean_proba/le + canonical JSON + NaN/reject policies matched independent Python oracle byte-for-byte)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
