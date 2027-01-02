# ADR-0039: Goal 6 Phase 6.2 — Zero-Dependency Frozen Decision-Tree Ensemble Inference (`moonwater.tree-infer`)

- **Date:** 2026-12-31 (Accepted 2027-01-01)
- **Status:** Accepted (all §4 Recommended defaults approved by maintainer)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Milestone:** [Goal 6: Zero-upload edge oncology workbench & additive BYOW inference](https://github.com/gmAnthony/Moonwater/milestone/6) (Phase 6.2)
- **Scope:** One new Tier B `0.1.0` (`experimental`) frozen-model BYOW microtool (`moonwater.tree-infer@0.1.0`) alongside `moonwater.mlp-infer@1.0.0` and `moonwater.linear-infer@0.1.0`, its `-wasm` streaming target (`moonwater-abi-v2` + `moonwater-stream-v1`, 0 host imports), CLI wiring, offline BYOW exporter (`examples/byow-tree-export/`), independent Python reference oracle, Null-Control Gauntlet & `0.5×/2.0×` Constant-Sensitivity Ledger integration, and Lean 4 formal proofs.
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 7 (Scientific Configuration & Models), 8 (Recipes & Reference Assets), 9 (Measured Efficiency), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), 12 (Versioning & Human Authority), and 13 (Compiled Recipes & Evidence Catalog); [ADR-0014](0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md); [ADR-0037](0037-goal-6-edge-oncology-workbench-and-additive-byow.md).

---

## 1. Context

In [ADR-0037](0037-goal-6-edge-oncology-workbench-and-additive-byow.md) (Goal 6 Phase 6.1), Moonwater shipped `moonwater.mod-pileup-to-features@0.1.0`, `moonwater.bam-bin-counts@0.1.0`, and `moonwater.linear-infer@0.1.0` (masked linear/logistic/softmax + Lawson–Hanson active-set NNLS deconvolution), explicitly deferring `moonwater.tree-infer@0.1.0` to Phase 6.2 after Phase 6.1 burn-in.

With `mlp-infer@1.0.0` (dense neural networks) and `linear-infer@0.1.0` (masked linear/logistic/NNLS) in place, one major closed-form tabular model family used across published open-source methylation, fragmentomics, variant-QC, and translational genomics classifiers remains unsupported at the zero-upload edge: **frozen axis-aligned decision-tree ensembles** (random forests and gradient-boosted decision trees exported from `scikit-learn`, `xgboost`, or `lightgbm`).

Today, evaluating a frozen tree ensemble downstream of `moonwater.mod-pileup-to-features` or `moonwater.bam-bin-counts` forces laboratories to deploy a Python, `xgboost`, `lightgbm`, or ONNX C++ runtime outside Moonwater's zero-import WebAssembly and single-binary CLI boundary. Yet tree ensemble inference itself is a compact, closed-form, loop-bounded traversal over flat numeric arrays—requiring zero autograd, zero linear-algebra BLAS, and zero external C/C++ libraries.

### Four-Gate Anti-Drift Evaluation ([Roadmap](../roadmap.md))

| Gate | Assessment |
| --- | --- |
| **1. Last-Mile Priority Gate** | Completes Moonwater's narrow, audited BYOW tabular triad (`mlp-infer` + `linear-infer` + `tree-infer`) for offline clinical-research and LMIC edge workflows without becoming a general ML framework. |
| **2. Seam & Deployment ROI Gate** | Drops directly into existing `mod-pileup-to-features` and `bam-bin-counts` pipelines across CLI, WASI, and zero-upload browser WASM under one [ADR-0008](0008-self-certifying-provenance-receipts.md) receipt with `modelSha256` attestation and mandatory abstention gates. |
| **3. Honest Oracle Gate** | Closed-form axis-aligned tree traversal with exact `<=` / `<` split semantics, explicit `default_left` missing-value routing, deterministic `f64` leaf summation, independent stdlib Python oracle, and exporter round-trip differential tests against `scikit-learn` / `xgboost` / `lightgbm` on synthetic fixtures. |
| **4. Constitutional Zero-Bloat Gate** | **`0` new external crates** in `Cargo.lock` (no ONNX, XGBoost, LightGBM, or C/C++ runtime), `#![forbid(unsafe_code)]`, **`0` WASM host imports (`{}`)**, and single-file copy-pasteable core (`moonwater vendor`). |

### Constitutional Guardrail (Strict Non-Negotiable Boundary)

- **Zero clinical weights shipped:** Moonwater ships **only** tiny synthetic toy fixtures for conformance, null-control, and sensitivity testing. Users supply their own externally validated frozen tree weights (`modelSha256` pinned in canonical output and ADR-0008 receipts).
- **`scientificValidation: "not-provided"`:** `moonwater.tree-infer@0.1.0` is a Tier B generic frozen-model runner (`experimental`); biological/clinical accuracy and laboratory Performance Qualification (PQ) belong solely to the user and model author (Constitution Articles 2 & 7).
- **Not a general ML engine:** Explicitly excludes training, tree fitting, categorical bitset/hash splits beyond numeric axis-aligned predicates, oblivious/non-axis-aligned oblique splits, custom user callbacks, or ONNX graph execution.

---

## 2. Shared Constitutional Invariants for Phase 6.2

- **Deterministic cross-target parity (Constitution Article 5):** Native CLI (`1T` and `NT`), `wasm32-wasip1`, and browser `wasm32-unknown-unknown` (`moonwater-stream-v1` at any chunk size) MUST produce **byte-for-byte identical** canonical JSON outputs for the same model, features, and scientific configuration.
- **Explicit separation of scientific configuration vs. execution settings (Constitution Articles 4 & 5):**
  - Scientific configuration (`featuresFormat`, `linkOverride`, `missingFeaturePolicy`, `treatNanAsMissing`, abstention thresholds) defines inference behavior.
  - Execution settings (`StreamMeta` caps: `maxModelBytes`, `maxNodes`, `maxTrees`, `maxTreeDepth`, `maxInputBytes`, `maxOutputBytes`, `threads`) enforce bounded memory and runtime and MUST NEVER change any valid prediction or abstention outcome.
- **Embedded FIPS 180-4 `modelSha256`:** Computed via Moonwater's pure-Rust SHA-256 over the exact raw `model` input bytes and embedded verbatim in the canonical JSON output, matching `mlp-infer@1.0.0` and `linear-infer@0.1.0`.
- **PHI-safe errors ([ADR-0010](0010-error-contract-v2.md)):** Errors never echo raw sample IDs, feature values, or patient identifiers.

---

## 3. Proposed Microtool Contract: `moonwater.tree-infer@0.1.0`

### 3.1 Ports & Streaming ABI (`moonwater-abi-v2` + `moonwater-stream-v1`, `0` Host Imports)

- **Core crate dependencies:** Zero external crates (`std`-only pure Rust, `#![forbid(unsafe_code)]`, single-module `moonwater vendor` layout).
- **Streaming port order:** `["model", "features"]` (identical to `mlp-infer@1.0.0` and `linear-infer@0.1.0`).
  - Input port `model` (`semantic.inference.safetensors-v1` primary, optional canonical JSON per Open Decision #1): validated, topologically verified, compiled into compact flat node arrays, hashed (`modelSha256`), and its raw input buffer released on `end_port("model")`.
  - Input port `features` (`semantic.inference.feature-table-v1`):
    - `feature_tsv` (default): 5-column TSV emitted directly by `moonwater.mod-pileup-to-features@0.1.0` (`feature_id\tvalue\tobserved\tvalid_cov\tmod_count`).
    - `wide_tsv`: headered multi-sample TSV (`sample_id\t<f1>\t...`) where `NA`, `.`, or empty cells denote unobserved features (`observed = 0`), enabling direct streaming evaluation row-by-row in $O(D + N_{\text{nodes}})$ working memory.
  - Output port `predictions` (`semantic.inference.predictions-v1`): Canonical JSON prediction report with lexicographically sorted keys, 6-decimal round-half-to-even string formatting (`-0.000000` normalized to `0.000000`), trailing `\n`, `modelSha256`, and `scientificValidation: "not-provided"`.

### 3.2 Compact Deterministic Model Representation (Zero Custom Runtime)

Reusing the pure-Rust HuggingFace `.safetensors` header/tensor parser established in [ADR-0014](0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md) and [ADR-0037](0037-goal-6-edge-oncology-workbench-and-additive-byow.md) (avoiding a new general-purpose binary format per Constitution Article 8), a frozen tree ensemble is stored as flat structure-of-arrays (SoA) little-endian tensors plus canonical `__metadata__` JSON:

- **Ensemble tensors:**
  - `tree_roots` (`I32`, shape `[n_trees]`): root node index in `0..n_nodes` for each tree `t`.
  - `tree_class_index` (`I32`, shape `[n_trees]`): target output channel `0..n_outputs-1` for scalar-leaf trees (or `-1` for multi-output vector-leaf trees; see Open Decision #3).
  - `tree_weights` (`F64` or `F32`, shape `[n_trees]`): explicit multiplicative weight per tree (e.g., `1.0` for GBDT with shrinkage folded into leaves, `1.0 / n_trees` for random-forest averaging).
  - `base_scores` (`F64` or `F32`, shape `[n_outputs]`): additive per-output bias/intercept prior to link activation.
- **Flat node arrays (length `n_nodes`, `0`-indexed):**
  - `feature_indices` (`I32`, shape `[n_nodes]`): `-1` marks a **leaf node**; `0 <= f < n_features` marks an internal split node.
  - `thresholds` (`F64` or `F32`, shape `[n_nodes]`): split threshold for internal nodes, or scalar leaf value for scalar-leaf trees (promoted to exact IEEE-754 `f64` at load time).
  - `left_children` (`I32`, shape `[n_nodes]`): left child node index (`-1` on leaves).
  - `right_children` (`I32`, shape `[n_nodes]`): right child node index (`-1` on leaves).
  - `node_flags` (`U8`, shape `[n_nodes]`): explicit per-node bitmask:
    - Bit `0` (`0x01`): `default_left` (`1` → route missing/`NA` feature to `left_children[u]`; `0` → route missing/`NA` feature to `right_children[u]`).
    - Bit `1` (`0x02`): `split_strict_lt` (`0` → `x <= threshold`; `1` → `x < threshold`; used when `split_operator == "per_node"`).
    - Bits `2..7`: reserved, MUST be `0` (non-zero reserved bits fail closed with `invalid_model`, exit code `2`).
  - Optional `leaf_values` (`F64`/`F32`, shape `[n_leaves, n_outputs]`) + `leaf_indices` (`I32`, shape `[n_nodes]`): enables zero-duplication multi-class probability leaves exported from `scikit-learn` random forests (see Open Decision #3).
- **Required `__metadata__` keys:**
  - `format`: `"moonwater.tree-ensemble.v1"`
  - `feature_names`: canonical JSON array of distinct non-empty UTF-8 feature identifiers defining indices `0..n_features-1`
  - `class_labels`: optional JSON array of length `n_outputs` (or `2` when `link == "sigmoid"` and `n_outputs == 1`)
  - `split_operator`: `"le"` | `"lt"` | `"per_node"` (required; never silently defaulted — see Open Decision #2)
  - `link`: `"identity"` | `"sigmoid"` | `"softmax"` | `"mean_proba"`
  - `exporter` / `source_framework` (informational provenance only; never alters math).
- **Fail-Closed Load-Time Invariants (exit code `2`, `invalid_model`):**
  1. All tensor shapes, lengths, and `data_offsets` match strictly; every `F32`/`F64` value in `thresholds`, `leaf_values`, `tree_weights`, and `base_scores` MUST be finite (no `NaN`/`Inf`).
  2. **Strict topological acyclicity:** For every internal node `u` (`feature_indices[u] >= 0`), `left_children[u] > u`, `right_children[u] > u`, and both indices are `< n_nodes`. This guarantees in $O(N_{\text{nodes}})$ linear validation time that every traversal terminates without cycles, recursion, or stack overflow in at most `max_depth <= n_nodes` loop iterations.
  3. Every leaf node (`feature_indices[u] == -1`) has `left_children[u] == -1 && right_children[u] == -1`.
  4. Duplicate feature names in `feature_names` or out-of-range `tree_class_index` fail closed.

### 3.3 Exact Split Semantics, Missing-Value (`NA`) Routing, & Aggregation

1. **Split predicate (`<=` vs `<`):**
   - For an observed finite feature value `x` (with `-0.0` normalized to `+0.0`):
     - Under `"le"` (`scikit-learn` / `LightGBM` convention): go left iff `x <= threshold`, else right.
     - Under `"lt"` (`XGBoost` convention): go left iff `x < threshold`, else right.
     - Under `"per_node"`: consult bit `1` (`0x02`) of `node_flags[u]`.
2. **Missing-value (`NA`) routing:**
   - When the split feature is unobserved (`observed == 0` in `feature_tsv`, or `NA`/`.`/empty in `wide_tsv`):
     - Under `missingFeaturePolicy: "route_default"` (default): branch to `left_children[u]` if `(node_flags[u] & 0x01) != 0` else `right_children[u]`, and increment `missingSplitsTraversed`.
     - Under `missingFeaturePolicy: "reject"`: fail closed with exit code `2` (`missing_required_feature`).
   - Literal floating-point `NaN`/`Inf`/`-Inf` tokens fail closed with exit code `2` (`non_finite_feature`) by default (matching `mlp-infer` and `linear-infer`), unless `treatNanAsMissing: true` is explicitly configured (see Open Decision #5).
3. **Deterministic `f64` Ensemble Aggregation & Link Functions:**
   - Accumulators initialize to `scores[c] = base_scores[c]` (`f64`).
   - Trees are evaluated in strictly ascending index order `t = 0 .. n_trees - 1`, adding `tree_weights[t] * leaf_val` into `scores[c]` in fixed order (eliminating floating-point reassociation drift across targets or threads; `1T == NT` bit-identical).
   - Link functions:
     - `"identity"`: raw scores preserved (`probabilities: null`; regression / log-odds mode).
     - `"sigmoid"` (`n_outputs == 1`): numerically stable logistic `p1 = 1 / (1 + exp(-z))` for `z >= 0` and `exp(z) / (1 + exp(z))` for `z < 0`, emitting 2-class probabilities `[1 - p1, p1]`.
     - `"softmax"` (`n_outputs >= 2`): max-shifted `exp(z_c - max_z) / sum_j exp(z_j - max_z)`.
     - `"mean_proba"` (`n_outputs >= 2`): averages per-tree non-negative probability outputs (failing closed if any leaf probability is negative or total probability mass is `<= 0`, normalizing by sum of tree weights).
   - **Argmax tie-breaking:** Deterministic lowest-class-index wins (identical to `mlp-infer` and `linear-infer`).

### 3.4 Non-Error Abstention Gates (Matching ADR-0037 §4 #2)

Preserving exact consistency with `moonwater.linear-infer@0.1.0` ([ADR-0037](0037-goal-6-edge-oncology-workbench-and-additive-byow.md) §4 #2):

- **Configured gates (all optional, default `null`):**
  - `minObservedFeatures`: `u64` — abstains (`"insufficient_observed_features"`) if `observedFeatureCount < minObservedFeatures`.
  - `minObservedFraction`: `f64` in `[0.0, 1.0]` — abstains (`"low_observed_fraction"`) if `observedFeatureCount / totalModelFeatures < minObservedFraction`.
  - `maxMissingSplitsFraction`: `f64` in `[0.0, 1.0]` — abstains (`"excessive_missing_splits"`) if `totalSplitsTraversed > 0` and `missingSplitsTraversed / totalSplitsTraversed > maxMissingSplitsFraction` (see Open Decision #4).
  - `minTopProbability`: `f64` in `[0.0, 1.0]` — abstains (`"low_top_probability"`) if `topProbability < minTopProbability` (classification link modes).
  - `minTopMargin`: `f64` in `[0.0, 1.0]` — abstains (`"low_top_margin"`) if `(topProbability - secondProbability) < minTopMargin` (classification link modes).
- **Non-error output contract:** When one or more gates trigger, `moonwater.tree-infer` exits with code **`0`** (never exit code `2`, which is reserved for malformed inputs/models) and emits:
  - `"abstain": true`
  - `"predictedClass": null`
  - `"predictedIndex": null`
  - `"abstainReasons": [...]` (fixed canonical order matching gate order above)
  - Full audit payload preserved: `rawScores`, `probabilities`, `observedFeatureCount`, `totalModelFeatures`, `missingSplitsTraversed`, `totalSplitsTraversed`, `modelSha256`, and `scientificValidation: "not-provided"`.

### 3.5 BYOW Exporter (`examples/byow-tree-export/`), Verification, & Lean 4 Proofs

1. **Offline BYOW Exporter (`examples/byow-tree-export/`):**
   - Mirroring `examples/byow-linear-export/`, ships a pure-Python exporter (`export_tree.py`, `README.md`, `test_export_tree.py`) converting frozen trained ensembles from:
     - **XGBoost** JSON model dumps (`split_operator: "lt"`, per-node `default_left`),
     - **LightGBM** JSON/text model dumps (`split_operator: "le"`, per-node `default_left`),
     - **scikit-learn** `DecisionTreeClassifier`, `RandomForestClassifier`, `GradientBoostingClassifier`, and `HistGradientBoostingClassifier` (`split_operator: "le"`, `missing_go_to_left` / deterministic fallback).
   - Strictly an offline example script; adds **zero** runtime dependencies to Moonwater's Rust crates or `Cargo.lock`.
   - `test_export_tree.py` verifies exported synthetic models end-to-end against `moonwater run moonwater.tree-infer`, including exact threshold-equality boundary inputs (`x == threshold`), missing-value (`NA`) branches, and `modelSha256` receipt matching.
2. **Null-Control Gauntlet & `0.5× / 2.0×` Constant-Sensitivity Ledger:**
   - Extends [`validation/null-controls/run_null_controls.py`](../../validation/null-controls/run_null_controls.py) with `tree-infer` biological/statistical controls:
     - **All-missing / zero-coverage control:** 0% observed features (`feature_tsv` with `observed=0`) triggers deterministic `abstain: true` (exit `0`) under `minObservedFraction` and `maxMissingSplitsFraction` while still routing deterministically via `default_left`.
     - **Feature-order permutation equivariance:** Shuffling `feature_tsv` rows or `wide_tsv` columns produces **byte-identical** JSON output.
     - **Unused-feature invariance & boundary precision:** Perturbing features unreferenced by any tree split produces exact `0.0` score delta; flipping `x == threshold` under `"le"` vs `"lt"` switches branches exactly as specified.
   - Extends [`validation/null-controls/generate_sensitivity_ledger.py`](../../validation/null-controls/generate_sensitivity_ledger.py) and [`docs/constant-sensitivity-ledger.md`](../constant-sensitivity-ledger.md) with automated `0.5× / 2.0×` perturbation rows for `tree-infer` abstention thresholds (`minTopProbability`, `minTopMargin`, `minObservedFraction`, `maxMissingSplitsFraction`).
3. **Lean 4 Specification Proofs (`formal/lean/Moonwater/TreeInference.lean`, audited by `VerifyAxioms.lean`):**
   - **Traversal Termination & Bounds Safety:** Every topologically ordered node array (`left[u] > u`, `right[u] > u`, valid bounds) reaches a valid leaf (`feature_index == -1`) in strictly bounded steps `<= n_nodes`.
   - **Decision-Path Determinism & Unreferenced-Feature Invariance:** Tree evaluation is a pure total function of `(tree, feature_map, observed_mask)`; modifying any feature outside the set of referenced split features leaves the leaf index and ensemble output identically unchanged.
   - **Abstention Monotonicity:** Tightening any abstention threshold (`minObservedFeatures' >= minObservedFeatures`, `minObservedFraction' >= minObservedFraction`, `maxMissingSplitsFraction' <= maxMissingSplitsFraction`, `minTopProbability' >= minTopProbability`, `minTopMargin' >= minTopMargin`) preserves abstention (`abstain(loose) = true -> abstain(strict) = true`), proving a stricter safety gate can never silently convert an abstention into a class call.

---

## 4. Open Contract Questions (Decisions Required Before Implementation)

Please approve or override the **(Recommended)** defaults below before implementation begins:

1. **Primary model serialization format (`.safetensors` vs. JSON):**
   - **(Recommended) Option A — HuggingFace `.safetensors` (`semantic.inference.safetensors-v1`) as primary format, with optional `modelFormat: "json"` (`moonwater-tree-json-v1`) for tiny human-inspectable fixtures:** Reuses `mlp-infer`/`linear-infer`'s audited zero-dependency `.safetensors` parser, obeys Constitution Article 8 (no bespoke binary format), and keeps 1,000+ tree ensembles compact and fast to load in browser WASM.
   - **Option B — Canonical JSON only:** Maximum human readability, but ~5×–10× larger files and significantly higher parse latency/memory for multi-hundred-tree ensembles in Web Workers.

2. **Split predicate semantics (`<=` vs `<`):**
   - **(Recommended) Option A — Explicit model-declared `split_operator` (`"le"` for `scikit-learn`/`LightGBM`, `"lt"` for `XGBoost`, or `"per_node"` via `node_flags` bit `0x02`), failing closed if omitted:** Guarantees exact boundary fidelity at `x == threshold` across all three upstream libraries without mutating exported thresholds.
   - **Option B — Fixed `x <= threshold` only:** Simplifies traversal by one branch, but requires XGBoost exporters to perturb thresholds by `nextafter`, introducing edge-case boundary divergence.

3. **Random-forest multi-class leaf encoding (scalar vs. vector leaves):**
   - **(Recommended) Option A — Support both scalar leaves (`tree_class_index` + `thresholds` leaf slot, native to GBDT) and optional vector leaves (`leaf_values` `[n_leaves, n_outputs]`, native to `scikit-learn` `RandomForestClassifier`):** Avoids duplicating identical split topologies $C\times$ when exporting multi-class random forests while adding minimal code (~30 lines).
   - **Option B — Scalar leaves only:** Simpler tensor schema, but expands a $C$-class `scikit-learn` random forest by $C\times$ in node count and traversal work.

4. **Tree-specific missing-split abstention gate (`maxMissingSplitsFraction`):**
   - **(Recommended) Option A — Add optional `maxMissingSplitsFraction` alongside ADR-0037's four gates (`minObservedFeatures`, `minObservedFraction`, `minTopProbability`, `minTopMargin`) and always emit `missingSplitsTraversed` / `totalSplitsTraversed` in canonical JSON:** Directly measures whether the *actually queried* discriminative split features were observed during sparse real-time Nanopore/cfDNA runs, rather than only global manifest coverage.
   - **Option B — Keep strictly the four ADR-0037 gates from `linear-infer`:** Minimizes config surface area, but cannot abstain when high-leverage split features are missing despite acceptable global probe coverage.

5. **Handling of literal `NaN` / `Inf` tokens in `features` input:**
   - **(Recommended) Option A — Fail closed (`non_finite_feature`, exit code `2`) on literal `NaN`/`Inf`/`-Inf` by default, distinguishing them from explicit missing markers (`observed == 0`, `NA`, `.`, empty cell), with explicit opt-in `treatNanAsMissing: true`:** Preserves exact consistency with `mlp-infer` and `linear-infer` (preventing upstream numerical bugs from silently triggering missing-value branches) while offering an explicit opt-in for pandas-exported TSVs containing literal `NaN`.
   - **Option B — Silently map literal `NaN` strings to missing (`NA`) by default:** Convenient for pandas tables, but blurs genuine missingness with upstream `0/0` arithmetic bugs.
