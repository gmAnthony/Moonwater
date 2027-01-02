#!/usr/bin/env python3
"""Stdlib-only Bring-Your-Own-Weights (BYOW) exporter for `moonwater.tree-infer@0.1.0`.

Converts frozen axis-aligned decision-tree ensembles from:
  - XGBoost JSON model dumps (`split_operator: "lt"`, per-node `default_left`),
  - LightGBM `dump_model()` JSON (`split_operator: "le"`, per-node `default_left`),
  - scikit-learn tree/forest JSON dicts or live estimators (`DecisionTreeClassifier`,
    `RandomForestClassifier`, `GradientBoostingClassifier`, `HistGradientBoostingClassifier`;
    `split_operator: "le"`, vector leaves for multi-class random forests), and
  - Canonical Moonwater tree dictionaries

into deterministic HuggingFace `.safetensors` (`format: "moonwater.tree-ensemble.v1"`)
and/or canonical JSON (`format: "moonwater-tree-json-v1"`), plus a companion Moonwater
configuration file.

Scientific honesty notice: Project Moonwater ships zero clinical model weights.
This exporter converts user-owned, externally validated frozen tree ensembles for
offline evaluation under `scientificValidation: "not-provided"`.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import struct
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Mapping, Sequence

NODE_FLAG_DEFAULT_LEFT = 0x01
NODE_FLAG_SPLIT_STRICT_LT = 0x02


@dataclass
class TreeEnsembleSpec:
    """Validated flat structure-of-arrays representation of a frozen tree ensemble."""

    feature_names: list[str]
    split_operator: str  # "le" | "lt" | "per_node"
    link: str  # "identity" | "sigmoid" | "softmax" | "mean_proba"
    tree_roots: list[int]
    tree_class_index: list[int]
    tree_weights: list[float]
    base_scores: list[float]
    feature_indices: list[int]
    thresholds: list[float]
    left_children: list[int]
    right_children: list[int]
    node_flags: list[int]
    class_labels: list[str] | None = None
    leaf_values: list[list[float]] | None = None
    leaf_indices: list[int] | None = None
    source_framework: str = "custom"
    exporter: str = "moonwater-byow-tree-export/0.1.0"

    def validate(self) -> None:
        if not self.feature_names or len(set(self.feature_names)) != len(self.feature_names):
            raise ValueError("feature_names must be non-empty and unique")
        if any(not f for f in self.feature_names):
            raise ValueError("feature_names must not contain empty strings")
        if self.split_operator not in ("le", "lt", "per_node"):
            raise ValueError(f"invalid split_operator: {self.split_operator!r}")
        if self.link not in ("identity", "sigmoid", "softmax", "mean_proba"):
            raise ValueError(f"invalid link: {self.link!r}")
        n_trees = len(self.tree_roots)
        n_nodes = len(self.feature_indices)
        n_outputs = len(self.base_scores)
        n_features = len(self.feature_names)
        if n_trees == 0 or n_nodes == 0 or n_outputs == 0:
            raise ValueError("ensemble must have >= 1 tree, node, and output")
        if len(self.tree_class_index) != n_trees or len(self.tree_weights) != n_trees:
            raise ValueError("tree array lengths must match n_trees")
        if not (
            len(self.thresholds) == n_nodes
            and len(self.left_children) == n_nodes
            and len(self.right_children) == n_nodes
            and len(self.node_flags) == n_nodes
        ):
            raise ValueError("node array lengths must match n_nodes")

        for arr_name, arr in (
            ("tree_weights", self.tree_weights),
            ("base_scores", self.base_scores),
            ("thresholds", self.thresholds),
        ):
            for v in arr:
                if not math.isfinite(float(v)):
                    raise ValueError(f"{arr_name} contains non-finite value")

        has_vec = self.leaf_values is not None or self.leaf_indices is not None
        if has_vec:
            if self.leaf_values is None or self.leaf_indices is None:
                raise ValueError("leaf_values and leaf_indices must be both present or both None")
            if len(self.leaf_indices) != n_nodes:
                raise ValueError("leaf_indices length must match n_nodes")
            for row in self.leaf_values:
                if len(row) != n_outputs or any(not math.isfinite(float(v)) for v in row):
                    raise ValueError("leaf_values rows must have length n_outputs and finite floats")

        for u in range(n_nodes):
            fl = self.node_flags[u]
            if fl < 0 or fl > 255 or (fl & ~0x03) != 0:
                raise ValueError(f"node {u} has invalid node_flags={fl}")
            fi = self.feature_indices[u]
            lc = self.left_children[u]
            rc = self.right_children[u]
            if fi == -1:
                if lc != -1 or rc != -1:
                    raise ValueError(f"leaf node {u} must have left=right=-1")
            elif 0 <= fi < n_features:
                if not (u < lc < n_nodes and u < rc < n_nodes):
                    raise ValueError(
                        f"internal node {u} violates topological order: left={lc}, right={rc}"
                    )
            else:
                raise ValueError(f"node {u} feature_index={fi} out of range")


def _pack_tensor(dtype: str, values: Sequence[int | float]) -> bytes:
    if dtype == "F64":
        return b"".join(struct.pack("<d", float(v)) for v in values)
    if dtype == "F32":
        return b"".join(struct.pack("<f", float(v)) for v in values)
    if dtype == "I32":
        return b"".join(struct.pack("<i", int(v)) for v in values)
    if dtype == "U8":
        return bytes(int(v) for v in values)
    raise ValueError(f"unsupported dtype {dtype!r}")


def export_ensemble_safetensors(
    spec: TreeEnsembleSpec,
    out_path: Path,
    *,
    float_dtype: str = "F64",
) -> str:
    """Serialize `TreeEnsembleSpec` to deterministic `.safetensors` and return SHA-256 hex."""
    spec.validate()
    if float_dtype not in ("F32", "F64"):
        raise ValueError(f"unsupported float_dtype {float_dtype!r}; expected 'F32' or 'F64'")

    n_trees = len(spec.tree_roots)
    n_outputs = len(spec.base_scores)
    n_nodes = len(spec.feature_indices)

    raw_tensors: dict[str, tuple[str, list[int], Sequence[int | float]]] = {
        "base_scores": (float_dtype, [n_outputs], spec.base_scores),
        "feature_indices": ("I32", [n_nodes], spec.feature_indices),
        "left_children": ("I32", [n_nodes], spec.left_children),
        "node_flags": ("U8", [n_nodes], spec.node_flags),
        "right_children": ("I32", [n_nodes], spec.right_children),
        "thresholds": (float_dtype, [n_nodes], spec.thresholds),
        "tree_class_index": ("I32", [n_trees], spec.tree_class_index),
        "tree_roots": ("I32", [n_trees], spec.tree_roots),
        "tree_weights": (float_dtype, [n_trees], spec.tree_weights),
    }
    if spec.leaf_values is not None and spec.leaf_indices is not None:
        flat_leaves = [v for row in spec.leaf_values for v in row]
        raw_tensors["leaf_values"] = (float_dtype, [len(spec.leaf_values), n_outputs], flat_leaves)
        raw_tensors["leaf_indices"] = ("I32", [n_nodes], spec.leaf_indices)

    metadata: dict[str, str] = {
        "exporter": spec.exporter,
        "feature_names": json.dumps(spec.feature_names, separators=(",", ":")),
        "format": "moonwater.tree-ensemble.v1",
        "link": spec.link,
        "source_framework": spec.source_framework,
        "split_operator": spec.split_operator,
    }
    if spec.class_labels is not None:
        metadata["class_labels"] = json.dumps(spec.class_labels, separators=(",", ":"))

    payload = bytearray()
    header: dict[str, Any] = {"__metadata__": metadata}
    for name in sorted(raw_tensors):
        dt, shape, vals = raw_tensors[name]
        start = len(payload)
        payload.extend(_pack_tensor(dt, vals))
        end = len(payload)
        header[name] = {"dtype": dt, "shape": shape, "data_offsets": [start, end]}

    header_bytes = json.dumps(header, separators=(",", ":"), sort_keys=True).encode("utf-8")
    raw = struct.pack("<Q", len(header_bytes)) + header_bytes + bytes(payload)
    out_path.write_bytes(raw)
    return hashlib.sha256(raw).hexdigest()


def export_ensemble_json(spec: TreeEnsembleSpec, out_path: Path) -> str:
    """Serialize `TreeEnsembleSpec` to canonical `moonwater-tree-json-v1` JSON and return SHA-256."""
    spec.validate()
    doc: dict[str, Any] = {
        "baseScores": [float(v) for v in spec.base_scores],
        "exporter": spec.exporter,
        "featureIndices": [int(v) for v in spec.feature_indices],
        "featureNames": list(spec.feature_names),
        "format": "moonwater-tree-json-v1",
        "leftChildren": [int(v) for v in spec.left_children],
        "link": spec.link,
        "nodeFlags": [int(v) for v in spec.node_flags],
        "rightChildren": [int(v) for v in spec.right_children],
        "sourceFramework": spec.source_framework,
        "splitOperator": spec.split_operator,
        "thresholds": [float(v) for v in spec.thresholds],
        "treeClassIndex": [int(v) for v in spec.tree_class_index],
        "treeRoots": [int(v) for v in spec.tree_roots],
        "treeWeights": [float(v) for v in spec.tree_weights],
    }
    if spec.class_labels is not None:
        doc["classLabels"] = list(spec.class_labels)
    if spec.leaf_values is not None and spec.leaf_indices is not None:
        doc["leafValues"] = [[float(v) for v in row] for row in spec.leaf_values]
        doc["leafIndices"] = [int(v) for v in spec.leaf_indices]
    raw = (json.dumps(doc, indent=2, sort_keys=True) + "\n").encode("utf-8")
    out_path.write_bytes(raw)
    return hashlib.sha256(raw).hexdigest()


def write_config_json(
    out_path: Path,
    *,
    model_format: str = "safetensors",
    feature_format: str = "feature_tsv",
    link_override: str | None = None,
    missing_feature_policy: str = "route_default",
    treat_nan_as_missing: bool = False,
    sample_id: str = "sample_1",
    min_observed_features: int | None = None,
    min_observed_fraction: float | None = None,
    max_missing_splits_fraction: float | None = None,
    min_top_probability: float | None = None,
    min_top_margin: float | None = None,
) -> None:
    cfg: dict[str, Any] = {
        "format": feature_format,
        "linkOverride": link_override,
        "maxMissingSplitsFraction": max_missing_splits_fraction,
        "minObservedFeatures": min_observed_features,
        "minObservedFraction": min_observed_fraction,
        "minTopMargin": min_top_margin,
        "minTopProbability": min_top_probability,
        "missingFeaturePolicy": missing_feature_policy,
        "modelFormat": model_format,
        "sampleId": sample_id,
        "treatNanAsMissing": treat_nan_as_missing,
    }
    out_path.write_text(json.dumps(cfg, indent=2, sort_keys=True) + "\n", encoding="utf-8")


# ============================================================================
# Framework Converters (XGBoost JSON, LightGBM JSON, scikit-learn)
# ============================================================================


def from_xgboost_json(
    xgb_doc: Any,
    *,
    feature_names: Sequence[str] | None = None,
    class_labels: Sequence[str] | None = None,
    base_scores: Sequence[float] | None = None,
    link: str = "sigmoid",
    num_classes: int = 1,
) -> TreeEnsembleSpec:
    """Convert an XGBoost JSON dump (`dump_model(..., dump_format="json")` or `save_model` JSON).

    XGBoost uses strict `<` splits (`split_operator: "lt"`) and explicit per-node `default_left`.
    Nodes are emitted in pre-order DFS so `left_child > u` and `right_child > u` strictly holds.
    """
    feat_names_list: list[str]
    trees_raw: list[Any]
    is_learner_json = isinstance(xgb_doc, Mapping) and "learner" in xgb_doc

    if is_learner_json:
        learner = xgb_doc["learner"]
        if feature_names is not None:
            feat_names_list = list(feature_names)
        elif learner.get("feature_names"):
            feat_names_list = [str(f) for f in learner["feature_names"]]
        else:
            n_feat = int(learner["learner_model_param"]["num_feature"])
            feat_names_list = [f"f{i}" for i in range(n_feat)]
        n_class_param = int(learner["learner_model_param"].get("num_class", 0))
        n_outputs = n_class_param if n_class_param >= 2 else 1
        base_score_raw = learner["learner_model_param"].get("base_score", "0.5")
        if base_scores is not None:
            bs = [float(x) for x in base_scores]
        else:
            bs_val = float(str(base_score_raw).strip("[]"))
            if link == "sigmoid" and 0.0 < bs_val < 1.0:
                bs = [math.log(bs_val / (1.0 - bs_val))]
            else:
                bs = [bs_val] * n_outputs
        trees_raw = learner["gradient_booster"]["model"]["trees"]
    else:
        if isinstance(xgb_doc, Mapping) and "trees" in xgb_doc:
            trees_raw = list(xgb_doc["trees"])
            if feature_names is None and "feature_names" in xgb_doc:
                feature_names = xgb_doc["feature_names"]
            if class_labels is None and "class_labels" in xgb_doc:
                class_labels = xgb_doc["class_labels"]
            if base_scores is None and "base_scores" in xgb_doc:
                base_scores = xgb_doc["base_scores"]
            if "link" in xgb_doc:
                link = str(xgb_doc["link"])
            if "num_classes" in xgb_doc:
                num_classes = int(xgb_doc["num_classes"])
        elif isinstance(xgb_doc, list):
            trees_raw = xgb_doc
        else:
            raise ValueError("expected XGBoost tree list, wrapper dict, or learner JSON")
        if feature_names is None:
            raise ValueError("feature_names must be provided for XGBoost dump_model JSON")
        feat_names_list = list(feature_names)
        n_outputs = max(1, int(num_classes)) if link in ("softmax", "mean_proba") else (
            len(base_scores) if base_scores is not None else 1
        )
        bs = [float(x) for x in base_scores] if base_scores is not None else [0.0] * n_outputs

    feat_to_idx = {name: i for i, name in enumerate(feat_names_list)}

    tree_roots: list[int] = []
    tree_class_index: list[int] = []
    tree_weights: list[float] = []
    feature_indices: list[int] = []
    thresholds: list[float] = []
    left_children: list[int] = []
    right_children: list[int] = []
    node_flags: list[int] = []

    def emit_recursive_node(node: Mapping[str, Any]) -> int:
        u = len(feature_indices)
        if "leaf" in node:
            feature_indices.append(-1)
            thresholds.append(float(node["leaf"]))
            left_children.append(-1)
            right_children.append(-1)
            node_flags.append(0)
            return u
        split_f = node["split"]
        if isinstance(split_f, int):
            fi = split_f
        elif str(split_f) in feat_to_idx:
            fi = feat_to_idx[str(split_f)]
        elif str(split_f).startswith("f") and str(split_f)[1:].isdigit():
            fi = int(str(split_f)[1:])
        else:
            raise ValueError(f"unknown XGBoost split feature {split_f!r}")
        thr = float(node["split_condition"])
        yes_id = node["yes"]
        no_id = node["no"]
        missing_id = node.get("missing", yes_id)
        default_left = 1 if missing_id == yes_id else 0
        children_by_id = {ch["nodeid"]: ch for ch in node["children"]}
        # Reserve slot u before recursing so left > u and right > u.
        feature_indices.append(fi)
        thresholds.append(thr)
        left_children.append(-1)
        right_children.append(-1)
        node_flags.append(NODE_FLAG_DEFAULT_LEFT if default_left else 0)
        left_idx = emit_recursive_node(children_by_id[yes_id])
        right_idx = emit_recursive_node(children_by_id[no_id])
        left_children[u] = left_idx
        right_children[u] = right_idx
        return u

    def emit_array_tree(tree_obj: Mapping[str, Any]) -> int:
        split_indices = tree_obj["split_indices"]
        split_conditions = tree_obj["split_conditions"]
        lc_arr = tree_obj["left_children"]
        rc_arr = tree_obj["right_children"]
        def_left_arr = tree_obj["default_left"]
        base_weights = tree_obj.get("base_weights", split_conditions)

        def dfs(old_id: int) -> int:
            u = len(feature_indices)
            if lc_arr[old_id] == -1 and rc_arr[old_id] == -1:
                feature_indices.append(-1)
                thresholds.append(float(base_weights[old_id]))
                left_children.append(-1)
                right_children.append(-1)
                node_flags.append(0)
                return u
            feature_indices.append(int(split_indices[old_id]))
            thresholds.append(float(split_conditions[old_id]))
            left_children.append(-1)
            right_children.append(-1)
            node_flags.append(NODE_FLAG_DEFAULT_LEFT if int(def_left_arr[old_id]) != 0 else 0)
            li = dfs(int(lc_arr[old_id]))
            ri = dfs(int(rc_arr[old_id]))
            left_children[u] = li
            right_children[u] = ri
            return u

        return dfs(0)

    for t_idx, tree in enumerate(trees_raw):
        root = emit_array_tree(tree) if is_learner_json else emit_recursive_node(tree)
        tree_roots.append(root)
        tree_class_index.append(t_idx % n_outputs)
        tree_weights.append(1.0)

    return TreeEnsembleSpec(
        feature_names=feat_names_list,
        class_labels=list(class_labels) if class_labels is not None else None,
        split_operator="lt",
        link=link,
        tree_roots=tree_roots,
        tree_class_index=tree_class_index,
        tree_weights=tree_weights,
        base_scores=bs,
        feature_indices=feature_indices,
        thresholds=thresholds,
        left_children=left_children,
        right_children=right_children,
        node_flags=node_flags,
        source_framework="xgboost",
    )


def from_lightgbm_json(
    lgb_doc: Mapping[str, Any],
    *,
    feature_names: Sequence[str] | None = None,
    class_labels: Sequence[str] | None = None,
    base_scores: Sequence[float] | None = None,
    link: str | None = None,
) -> TreeEnsembleSpec:
    """Convert a LightGBM `booster.dump_model()` JSON dictionary.

    LightGBM numeric splits use `<=` (`split_operator: "le"`) and explicit per-node `default_left`.
    """
    feat_names_list = (
        list(feature_names)
        if feature_names is not None
        else [str(f) for f in lgb_doc["feature_names"]]
    )
    n_outputs = int(lgb_doc.get("num_tree_per_iteration", 1))
    obj_name = str(lgb_doc.get("objective", ""))
    if link is None:
        if "binary" in obj_name:
            link = "sigmoid"
        elif "multiclass" in obj_name or n_outputs >= 2:
            link = "softmax"
        else:
            link = "identity"
    bs = [float(x) for x in base_scores] if base_scores is not None else [0.0] * n_outputs
    if class_labels is None and "class_labels" in lgb_doc:
        class_labels = lgb_doc["class_labels"]

    tree_roots: list[int] = []
    tree_class_index: list[int] = []
    tree_weights: list[float] = []
    feature_indices: list[int] = []
    thresholds: list[float] = []
    left_children: list[int] = []
    right_children: list[int] = []
    node_flags: list[int] = []

    def emit_node(node: Mapping[str, Any]) -> int:
        u = len(feature_indices)
        if "leaf_value" in node:
            feature_indices.append(-1)
            thresholds.append(float(node["leaf_value"]))
            left_children.append(-1)
            right_children.append(-1)
            node_flags.append(0)
            return u
        dec_type = str(node.get("decision_type", "<="))
        if dec_type not in ("<=", "no_greater"):
            raise ValueError(
                f"unsupported LightGBM decision_type {dec_type!r}; only numeric '<=' splits are supported"
            )
        fi = int(node["split_feature"])
        thr = float(node["threshold"])
        def_left = bool(node.get("default_left", True))
        feature_indices.append(fi)
        thresholds.append(thr)
        left_children.append(-1)
        right_children.append(-1)
        node_flags.append(NODE_FLAG_DEFAULT_LEFT if def_left else 0)
        li = emit_node(node["left_child"])
        ri = emit_node(node["right_child"])
        left_children[u] = li
        right_children[u] = ri
        return u

    for t_idx, t_info in enumerate(lgb_doc["tree_info"]):
        root = emit_node(t_info["tree_structure"])
        tree_roots.append(root)
        tree_class_index.append(t_idx % n_outputs)
        tree_weights.append(1.0)

    return TreeEnsembleSpec(
        feature_names=feat_names_list,
        class_labels=list(class_labels) if class_labels is not None else None,
        split_operator="le",
        link=link,
        tree_roots=tree_roots,
        tree_class_index=tree_class_index,
        tree_weights=tree_weights,
        base_scores=bs,
        feature_indices=feature_indices,
        thresholds=thresholds,
        left_children=left_children,
        right_children=right_children,
        node_flags=node_flags,
        source_framework="lightgbm",
    )


def from_sklearn_dict(sk_doc: Mapping[str, Any]) -> TreeEnsembleSpec:
    """Convert a scikit-learn tree/forest JSON dict into `TreeEnsembleSpec`.

    Supports vector-leaf classifiers (`RandomForestClassifier`, `DecisionTreeClassifier`,
    emitting `leaf_values` + `leaf_indices` with `link: "mean_proba"` and `split_operator: "le"`)
    as well as scalar-leaf GBDT dicts.
    """
    feat_names = [str(f) for f in sk_doc["feature_names"]]
    class_labels = [str(c) for c in sk_doc["class_labels"]] if sk_doc.get("class_labels") else None
    link = str(sk_doc.get("link", "mean_proba"))
    trees = sk_doc["trees"]
    if not trees:
        raise ValueError("scikit-learn dict must contain at least one tree")

    vector_mode = bool(sk_doc.get("vector_leaves", link == "mean_proba"))
    n_trees = len(trees)
    if vector_mode:
        first_vals = trees[0]["value"]
        n_outputs = len(first_vals[0])
        base_scores = [float(x) for x in sk_doc.get("base_scores", [0.0] * n_outputs)]
        default_weight = 1.0 / n_trees
    else:
        base_scores = [float(x) for x in sk_doc.get("base_scores", [0.0])]
        n_outputs = len(base_scores)
        default_weight = 1.0

    tree_roots: list[int] = []
    tree_class_index: list[int] = []
    tree_weights: list[float] = []
    feature_indices: list[int] = []
    thresholds: list[float] = []
    left_children: list[int] = []
    right_children: list[int] = []
    node_flags: list[int] = []
    leaf_values: list[list[float]] | None = [] if vector_mode else None
    leaf_indices: list[int] | None = [] if vector_mode else None

    for t_idx, tree in enumerate(trees):
        feats = tree["feature"]
        thrs = tree["threshold"]
        lcs = tree["children_left"]
        rcs = tree["children_right"]
        vals = tree["value"]
        missing_left = tree.get("missing_go_to_left")

        def dfs(old_id: int) -> int:
            u = len(feature_indices)
            is_leaf = int(lcs[old_id]) == -1 and int(rcs[old_id]) == -1
            if is_leaf:
                feature_indices.append(-1)
                left_children.append(-1)
                right_children.append(-1)
                node_flags.append(0)
                if vector_mode:
                    assert leaf_values is not None and leaf_indices is not None
                    raw_row = [float(x) for x in vals[old_id]]
                    row_sum = sum(raw_row)
                    if row_sum > 0.0:
                        probs = [x / row_sum for x in raw_row]
                    else:
                        probs = raw_row
                    li = len(leaf_values)
                    leaf_values.append(probs)
                    leaf_indices.append(li)
                    thresholds.append(0.0)
                else:
                    raw_v = vals[old_id]
                    scalar = float(raw_v[0]) if isinstance(raw_v, list) else float(raw_v)
                    thresholds.append(scalar)
                return u

            feature_indices.append(int(feats[old_id]))
            thresholds.append(float(thrs[old_id]))
            left_children.append(-1)
            right_children.append(-1)
            go_left_missing = bool(missing_left[old_id]) if missing_left is not None else True
            node_flags.append(NODE_FLAG_DEFAULT_LEFT if go_left_missing else 0)
            if vector_mode:
                assert leaf_indices is not None
                leaf_indices.append(-1)
            li = dfs(int(lcs[old_id]))
            ri = dfs(int(rcs[old_id]))
            left_children[u] = li
            right_children[u] = ri
            return u

        root = dfs(0)
        tree_roots.append(root)
        tree_class_index.append(-1 if vector_mode else int(tree.get("class_index", t_idx % n_outputs)))
        tree_weights.append(float(tree.get("weight", default_weight)))

    return TreeEnsembleSpec(
        feature_names=feat_names,
        class_labels=class_labels,
        split_operator="le",
        link=link,
        tree_roots=tree_roots,
        tree_class_index=tree_class_index,
        tree_weights=tree_weights,
        base_scores=base_scores,
        feature_indices=feature_indices,
        thresholds=thresholds,
        left_children=left_children,
        right_children=right_children,
        node_flags=node_flags,
        leaf_values=leaf_values,
        leaf_indices=leaf_indices,
        source_framework="scikit-learn",
    )


def from_sklearn_estimator(
    estimator: Any,
    *,
    feature_names: Sequence[str],
    class_labels: Sequence[str] | None = None,
) -> TreeEnsembleSpec:
    """Convert a live fitted `scikit-learn` tree or forest estimator (duck-typed, no hard import)."""
    cls_name = type(estimator).__name__
    labels = (
        list(class_labels)
        if class_labels is not None
        else ([str(c) for c in estimator.classes_] if hasattr(estimator, "classes_") else None)
    )
    if cls_name == "DecisionTreeClassifier":
        t = estimator.tree_
        return from_sklearn_dict(
            {
                "feature_names": list(feature_names),
                "class_labels": labels,
                "link": "mean_proba",
                "vector_leaves": True,
                "trees": [
                    {
                        "feature": [int(x) for x in t.feature],
                        "threshold": [float(x) for x in t.threshold],
                        "children_left": [int(x) for x in t.children_left],
                        "children_right": [int(x) for x in t.children_right],
                        "value": [[float(v) for v in row[0]] for row in t.value],
                    }
                ],
            }
        )
    if cls_name == "RandomForestClassifier":
        trees_payload = []
        for est in estimator.estimators_:
            t = est.tree_
            trees_payload.append(
                {
                    "feature": [int(x) for x in t.feature],
                    "threshold": [float(x) for x in t.threshold],
                    "children_left": [int(x) for x in t.children_left],
                    "children_right": [int(x) for x in t.children_right],
                    "value": [[float(v) for v in row[0]] for row in t.value],
                }
            )
        return from_sklearn_dict(
            {
                "feature_names": list(feature_names),
                "class_labels": labels,
                "link": "mean_proba",
                "vector_leaves": True,
                "trees": trees_payload,
            }
        )
    if cls_name == "GradientBoostingClassifier":
        lr = float(estimator.learning_rate)
        n_est, n_ch = estimator.estimators_.shape
        link = "sigmoid" if n_ch == 1 else "softmax"
        if hasattr(estimator, "init_") and hasattr(estimator.init_, "class_prior_"):
            priors = [float(p) for p in estimator.init_.class_prior_]
            if n_ch == 1:
                p1 = priors[1]
                base_scores = [math.log(p1 / (1.0 - p1))]
            else:
                base_scores = [math.log(max(p, 1e-15)) for p in priors]
        else:
            base_scores = [0.0] * n_ch
        trees_payload = []
        for i in range(n_est):
            for c in range(n_ch):
                t = estimator.estimators_[i, c].tree_
                trees_payload.append(
                    {
                        "feature": [int(x) for x in t.feature],
                        "threshold": [float(x) for x in t.threshold],
                        "children_left": [int(x) for x in t.children_left],
                        "children_right": [int(x) for x in t.children_right],
                        "value": [float(row[0][0]) for row in t.value],
                        "class_index": c,
                        "weight": lr,
                    }
                )
        return from_sklearn_dict(
            {
                "feature_names": list(feature_names),
                "class_labels": labels,
                "link": link,
                "vector_leaves": False,
                "base_scores": base_scores,
                "trees": trees_payload,
            }
        )
    raise ValueError(f"unsupported scikit-learn estimator class {cls_name!r}")


def from_canonical_dict(doc: Mapping[str, Any]) -> TreeEnsembleSpec:
    return TreeEnsembleSpec(
        feature_names=[str(x) for x in doc["featureNames"]],
        class_labels=[str(x) for x in doc["classLabels"]] if doc.get("classLabels") is not None else None,
        split_operator=str(doc["splitOperator"]),
        link=str(doc["link"]),
        tree_roots=[int(x) for x in doc["treeRoots"]],
        tree_class_index=[int(x) for x in doc["treeClassIndex"]],
        tree_weights=[float(x) for x in doc["treeWeights"]],
        base_scores=[float(x) for x in doc["baseScores"]],
        feature_indices=[int(x) for x in doc["featureIndices"]],
        thresholds=[float(x) for x in doc["thresholds"]],
        left_children=[int(x) for x in doc["leftChildren"]],
        right_children=[int(x) for x in doc["rightChildren"]],
        node_flags=[int(x) for x in doc["nodeFlags"]],
        leaf_values=[[float(v) for v in row] for row in doc["leafValues"]]
        if doc.get("leafValues") is not None
        else None,
        leaf_indices=[int(x) for x in doc["leafIndices"]]
        if doc.get("leafIndices") is not None
        else None,
        source_framework=str(doc.get("sourceFramework", "canonical")),
    )


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Export frozen XGBoost, LightGBM, scikit-learn, or canonical tree JSON to Moonwater."
    )
    parser.add_argument(
        "--source",
        choices=["xgboost", "lightgbm", "sklearn", "canonical"],
        required=True,
        help="Input model JSON schema.",
    )
    parser.add_argument("--input", required=True, help="Input model JSON file.")
    parser.add_argument("--out-model", required=True, help="Output .safetensors or .json path.")
    parser.add_argument(
        "--out-format",
        choices=["safetensors", "json"],
        default="safetensors",
        help="Output Moonwater model format.",
    )
    parser.add_argument("--out-config", help="Optional companion Moonwater config JSON path.")
    parser.add_argument("--dtype", choices=["F32", "F64"], default="F64")
    parser.add_argument("--feature-format", choices=["feature_tsv", "wide_tsv"], default="feature_tsv")
    args = parser.parse_args()

    doc = json.loads(Path(args.input).read_text(encoding="utf-8"))
    if args.source == "xgboost":
        spec = from_xgboost_json(doc)
    elif args.source == "lightgbm":
        spec = from_lightgbm_json(doc)
    elif args.source == "sklearn":
        spec = from_sklearn_dict(doc)
    else:
        spec = from_canonical_dict(doc)

    out_model = Path(args.out_model)
    if args.out_format == "safetensors":
        digest = export_ensemble_safetensors(spec, out_model, float_dtype=args.dtype)
    else:
        digest = export_ensemble_json(spec, out_model)

    if args.out_config:
        write_config_json(
            Path(args.out_config),
            model_format=args.out_format,
            feature_format=args.feature_format,
        )

    print(
        f"Exported {args.source} tree ensemble ({args.out_format}, {spec.split_operator}, {spec.link}) SHA-256={digest}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
