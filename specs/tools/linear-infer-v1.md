# `moonwater.linear-infer` Contract (v0.1.0)

- **Tool ID:** `moonwater.linear-infer`
- **Version:** `0.1.0` (`experimental`)
- **Domain / Kind:** `inference` / `reducer`
- **Governing ADR:** [ADR-0037](../../docs/decisions/0037-goal-6-edge-oncology-workbench-and-additive-byow.md) (Approved 2026-12-30)
- **Scientific validation:** `not-provided` (Tier B generic frozen-model BYOW inference; zero clinical weights shipped)
- **Numerical profile:** Numerically equivalent; deterministic IEEE-754 `f64` with 6-decimal round-half-to-even formatting

## 1. Purpose

Additive zero-dependency frozen-model bring-your-own-weights (BYOW) inference primitive alongside `moonwater.mlp-infer@1.0.0`, evaluating user-supplied HuggingFace `.safetensors` (`F32`/`F64`) models in two closed-form modes:
1. **`linear` (Masked Linear / Logistic / Softmax):** Evaluates $z = W x_{\text{obs}} + b$ over observed features (`observed == 1`), optionally renormalizing partial coverage by $D / |O|$, with `softmax`, `sigmoid`, or `identity` link.
2. **`nnls` (Lawson–Hanson Active-Set NNLS Deconvolution):** Solves $\min_{w \ge 0} \|A_{\text{obs}} w - y_{\text{obs}}\|_2^2$ deterministically with strict lowest-index pivot tie-breaking for cell-type/tissue proportion deconvolution.

Every report embeds `modelSha256` (exact FIPS 180-4 SHA-256 of raw `model` bytes) and `scientificValidation: "not-provided"`.

## 2. Inputs & Outputs (`moonwater-abi-v2` + `moonwater-stream-v1`)

- **Streaming port order:** `["model", "features"]`
- **Input `model`** (`semantic.inference.safetensors-v1`): HuggingFace `.safetensors` binary (`F32` or `F64` little-endian tensors; NaN/Inf weights fail closed).
- **Input `features`** (`semantic.inference.feature-table-v1`):
  - `feature_tsv` (default): 5-column TSV directly from `moonwater.mod-pileup-to-features` (`feature_id\tvalue\tobserved\tvalid_cov\tmod_count`).
  - `wide_tsv`: headered multi-sample TSV (`sample_id\t<f1>\t...`) where `NA`, `.`, or empty cells mark unobserved features.
- **Output `predictions`** (`semantic.inference.predictions-v1`): Canonical JSON prediction report with trailing `\n`.

## 3. Abstention Gates (ADR-0037 §4 #2)

When any configured abstention threshold triggers (`minObservedFeatures`, `minObservedFraction`, `minTopProbability`, `minTopMargin`), `moonwater.linear-infer` exits with code **`0`** and emits:
- `"abstain": true`
- `"predictedClass": null`
- `"predictedIndex": null`
- `"abstainReasons": [...]` (ordered deterministic reason codes)
while preserving raw `logits`, `probabilities` (and `rawWeights`/`residualL2` in `nnls` mode) for auditability.
