# `moonwater.tree-infer` Contract (v0.1.0)

- **Tool ID:** `moonwater.tree-infer`
- **Version:** `0.1.0` (`experimental`)
- **Domain / Kind:** `inference` / `reducer`
- **Governing ADR:** [ADR-0039](../../docs/decisions/0039-goal-6-phase-6-2-frozen-tree-inference.md) (Accepted 2027-01-01)
- **Scientific validation:** `not-provided` (Tier B generic frozen-model BYOW inference; zero clinical weights shipped)
- **Numerical profile:** Numerically equivalent; deterministic IEEE-754 `f64` with 6-decimal round-half-to-even formatting (`-0.000000` normalized to `0.000000`)

## 1. Purpose

Additive zero-dependency frozen-model bring-your-own-weights (BYOW) inference primitive alongside `moonwater.mlp-infer@1.0.0` and `moonwater.linear-infer@0.1.0`, evaluating user-supplied frozen **axis-aligned decision-tree ensembles** (GBDTs and multi-class random forests exported from `XGBoost`, `LightGBM`, or `scikit-learn`).

Every report embeds `modelSha256` (exact FIPS 180-4 SHA-256 of raw `model` input bytes) and `scientificValidation: "not-provided"`. Project Moonwater ships zero clinical model weights.

## 2. Inputs & Outputs (`moonwater-abi-v2` + `moonwater-stream-v1`)

- **Streaming port order:** `["model", "features"]`
- **Input `model`** (`semantic.inference.safetensors-v1` primary, or canonical JSON when `modelFormat: "json"`):
  - **Primary `.safetensors` (`format: "moonwater.tree-ensemble.v1"`):**
    - Tensors: `tree_roots` (`I32`, `[n_trees]`), `tree_class_index` (`I32`, `[n_trees]`), `tree_weights` (`F64`/`F32`, `[n_trees]`), `base_scores` (`F64`/`F32`, `[n_outputs]`), `feature_indices` (`I32`, `[n_nodes]`), `thresholds` (`F64`/`F32`, `[n_nodes]`), `left_children` (`I32`, `[n_nodes]`), `right_children` (`I32`, `[n_nodes]`), `node_flags` (`U8`, `[n_nodes]`), plus optional vector-leaf pair `leaf_values` (`F64`/`F32`, `[n_leaves, n_outputs]`) and `leaf_indices` (`I32`, `[n_nodes]`).
    - Required `__metadata__` keys: `format` (`"moonwater.tree-ensemble.v1"`), `feature_names` (JSON array of unique non-empty strings), `split_operator` (`"le"` | `"lt"` | `"per_node"`, required — never silently defaulted), `link` (`"identity"` | `"sigmoid"` | `"softmax"` | `"mean_proba"`), and optional `class_labels` (JSON string array).
  - **Canonical JSON (`modelFormat: "json"`, `format: "moonwater-tree-json-v1"`):**
    - Exact equivalent structure using camelCase JSON fields (`featureNames`, `classLabels`, `splitOperator`, `link`, `treeRoots`, `treeClassIndex`, `treeWeights`, `baseScores`, `featureIndices`, `thresholds`, `leftChildren`, `rightChildren`, `nodeFlags`, optional `leafValues`, `leafIndices`).
  - **Fail-closed load-time checks (exit code `2`, `invalid_model`):**
    1. All float values in `thresholds`, `leaf_values`, `tree_weights`, and `base_scores` MUST be finite.
    2. Strict topological acyclicity: for every internal node `u` (`feature_indices[u] >= 0`), `0 <= feature_indices[u] < n_features`, `u < left_children[u] < n_nodes`, and `u < right_children[u] < n_nodes`.
    3. Every leaf node (`feature_indices[u] == -1`) MUST have `left_children[u] == -1 && right_children[u] == -1`.
    4. Reserved bits in `node_flags`: `(node_flags[u] & !0x03) == 0`.
    5. Valid `tree_roots`, valid `tree_class_index` (`-1` only when vector leaves are present), and valid `leaf_indices` for vector-leaf trees.
- **Input `features`** (`semantic.inference.feature-table-v1`):
  - `feature_tsv` (default): 5-column TSV directly from `moonwater.mod-pileup-to-features` (`feature_id\tvalue\tobserved\tvalid_cov\tmod_count`).
  - `wide_tsv`: headered multi-sample TSV (`sample_id\t<f1>\t...`) where `NA`, `.`, or empty cells mark unobserved features.
- **Output `predictions`** (`semantic.inference.predictions-v1`): Canonical JSON prediction report with lexicographically sorted keys, 6-decimal round-half-to-even formatting, and trailing `\n`.

## 3. Exact Traversal, Missing-Value Routing, & Link Functions

1. **Numeric normalization:** Observed finite feature values normalize `-0.0` to `+0.0`.
2. **Split predicate:**
   - `"le"`: go left iff `x <= threshold`.
   - `"lt"`: go left iff `x < threshold`.
   - `"per_node"`: go left iff `x < threshold` when `(node_flags[u] & 0x02) != 0`, else `x <= threshold`.
3. **Missing-value (`NA`) policy:**
   - Under `missingFeaturePolicy: "route_default"` (default): go left iff `(node_flags[u] & 0x01) != 0` and increment `missingSplitsTraversed`.
   - Under `missingFeaturePolicy: "reject"`: fail closed with exit code `2` (`missing_required_feature`).
   - Literal `NaN`/`Inf`/`-Inf` tokens fail closed with exit code `2` (`non_finite_feature`) by default; setting `treatNanAsMissing: true` maps literal `NaN` (never `Inf`/`-Inf`) to missing.
4. **Deterministic `f64` aggregation & links:**
   - Initialize `rawScores[c] = base_scores[c]` and accumulate `tree_weights[t] * leaf_val` in strictly ascending tree order `t = 0..n_trees-1`.
   - `"identity"`: `probabilities: null`, `predictedClass: null`, `predictedIndex: null`.
   - `"sigmoid"` (`n_outputs == 1`): numerically stable logistic emitting `[1 - p1, p1]`.
   - `"softmax"` (`n_outputs >= 2`): max-shifted softmax.
   - `"mean_proba"` (`n_outputs >= 2`): weighted average of non-negative per-tree probability leaves (failing closed on negative leaves or non-positive weight sum / probability mass).
   - **Argmax tie-breaking:** Deterministic lowest class index wins.

## 4. Non-Error Abstention Gates (ADR-0039 §3.4)

When any configured abstention threshold triggers, `moonwater.tree-infer` exits with code **`0`** and emits `"abstain": true`, `"predictedClass": null`, `"predictedIndex": null`, and `"abstainReasons"` in fixed canonical gate order:

1. `minObservedFeatures` → `"insufficient_observed_features"` (`observedFeatureCount < minObservedFeatures`)
2. `minObservedFraction` → `"low_observed_fraction"` (`observedFeatureCount / totalModelFeatures < minObservedFraction`)
3. `maxMissingSplitsFraction` → `"excessive_missing_splits"` (`totalSplitsTraversed > 0` and `missingSplitsTraversed / totalSplitsTraversed > maxMissingSplitsFraction`)
4. `minTopProbability` → `"low_top_probability"` (`topProbability < minTopProbability`, classification link modes)
5. `minTopMargin` → `"low_top_margin"` (`topMargin < minTopMargin`, classification link modes)

All audit fields (`rawScores`, `probabilities`, `observedFeatureCount`, `totalModelFeatures`, `missingSplitsTraversed`, `totalSplitsTraversed`, `modelSha256`, `scientificValidation: "not-provided"`) are preserved verbatim.
