# Tool Contract: `moonwater.mlp-infer` v1.0.0

- **Tool ID:** `moonwater.mlp-infer`
- **Version:** `1.0.0`
- **Status:** Approved (2026-12-11, [ADR-0014](../../docs/decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md)); graduated to `1.0.0` (`released`) in `v1.7.0` (ADR-0024)
- **Kind:** `reducer`
- **Domain:** `inference`
- **Numerical profile:** `Numerically equivalent` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees)) — deterministic IEEE-754 `f64` forward pass with explicit left-to-right summation order, pure-Rust Cody rational Chebyshev `erf` (`< 1e-15` max absolute error vs IEEE `f64` `math.erf`), exact 6-decimal round-half-to-even string serialization (`"-0.000000"` normalized to `"0.000000"`), and deterministic lowest-index tie-breaking for `predictedIndex`.
- **Maturity:** `released`
- **Scientific validation:** `not-provided`
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** none (Rust `std` only; 0 external dependencies, 0 internal workspace crate dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in `crates/mlp-infer` and `crates/mlp-infer-wasm`
- **WebAssembly ABI:** `moonwater-abi-v2` + `moonwater-stream-v1` (0 host imports; `STREAM_PORT_ORDER = ["model", "features"]`; portable across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`)

## 1. Purpose

`moonwater.mlp-infer` is a Tier B generic, deterministic, offline frozen-model
multi-layer perceptron (MLP / dense neural network) inference runner. Given a
user-supplied frozen model stored in HuggingFace `safetensors` binary format
(`F32` or `F64` weights) and either a headered feature table (`format: "tsv"`)
or a single-sample genomic probe/feature BED4+ table (`format: "bed_values"`),
it validates every tensor shape, dtype, and finiteness invariant, executes the
explicitly declared layer stack in IEEE-754 `f64`, and emits canonical JSON
predictions embedding the exact SHA-256 content digest of the raw `model` bytes
(`modelSha256`).

Project Moonwater ships **zero clinical weights**; bundled fixtures are strictly
synthetic non-clinical models for conformance verification.

### When to use
- Running deterministic, auditable, zero-dependency forward inference on frozen
  MLP / dense classifiers exported to `safetensors` (`F32` or `F64`) across CLI,
  Python, and browser WebAssembly without external ML runtimes.
- Composing directly downstream of genomic feature-preparation pipelines such as
  `moonwater.bam-mod-pileup` → `moonwater.bed-slop` → `moonwater.bed-map` →
  `moonwater.bed-sample` via `format: "bed_values"` in a single self-certifying
  Moonwater recipe receipt.
- Copying `crates/mlp-infer/src/lib.rs` directly into an external Rust crate
  (`moonwater vendor moonwater.mlp-infer --out <DIR>`, single-file layout).

### When not to use
- For model architectures outside explicit dense/MLP stacks (convolutions,
  attention/transformers, recurrent cells, residual skip graphs, quantization,
  or arbitrary ONNX graphs).
- For quantized/half-precision tensor dtypes (`F16`, `BF16`, `I8`, `I32`, `I64`,
  `U8`, `BOOL`)—export frozen weights to `F32` or `F64` `safetensors` first.
- For training, fine-tuning, cross-validation, or cohort-level feature
  standardization (Article 7).
- As a claim of clinical or biological validity without independent validation
  of both the preprocessing pipeline and the user-supplied frozen model weights.

## 2. Inputs, Outputs, and Decision 4A Dynamic Port Typing

### Declared ports (`moonwater-abi-v2` and `moonwater-stream-v1`)

Streaming ingestion order (`mw_stream_port_order()`): `["model", "features"]`.

| Direction | Port name | Type | Required | Declared Semantic Contract |
| --- | --- | --- | --- | --- |
| Input | `model` | `bytes` v1 | Yes | `semantic.inference.safetensors-v1` |
| Input | `features` | `bytes` v1 | Yes | `semantic.inference.feature-table-v1` |
| Output | `predictions` | `moonwater.mlp-infer.predictions` v1 | Yes | `semantic.inference.predictions-v1` |

### Format-Resolved Semantic Port Typing (Decision 4A)

In `moonwater check-recipe`, `moonwater run-recipe`, and typed recipe
composition, `moonwater.mlp-infer`'s `features` input port resolves dynamically
from `config.format`:

| `config.format` | Effective Semantic Contract (`features`) |
| --- | --- |
| `"tsv"` (or omitted) | `semantic.inference.feature-table-v1` |
| `"bed_values"` | `semantic.intervals.plain-text-bed3` |

Consequently:
- Wiring `bed-sample.sampled -> mlp-infer (format="bed_values").features` or
  `bed-map.mapped -> mlp-infer (format="bed_values").features` passes recipe
  validation (`composition: "compatible"`).
- Wiring `bed-sample.sampled -> mlp-infer (format="tsv").features` fails closed
  as an incompatible semantic contract.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`schema.moonwater.mlp-infer.v1`)

| Field | Type | Values / Constraints | Required | Default | Meaning |
| --- | --- | --- | --- | --- | --- |
| `format` | `enum` | `"tsv"`, `"bed_values"` | No | `"tsv"` | Explicit input feature representation (never auto-detected). |
| `layers` | `array<object>` | Non-empty; must include `>= 1` `"linear"` layer (mutually exclusive with `ensembleModels`) | Yes (unless `ensembleModels` set) | — | Explicit ordered sequence of forward layers for a single model (see §3.1). |
| `ensembleModels` | `array<array<object>> \| null` | Non-empty array of valid layer stacks, all sharing identical `(inputDim, outputDim)` (mutually exclusive with `layers`) | No | `null` | Optional multi-submodel ensemble packed inside the single `safetensors` `model` artifact (ADR-0018). |
| `ensembleAggregation` | `enum` | `"mean_probabilities"`, `"mean_logits"` | No | `"mean_probabilities"` | How submodel outputs combine when `ensembleModels` is non-null. |
| `outputActivation` | `enum` | `"none"`, `"softmax"`, `"sigmoid"` | No | `"softmax"` | Output probability transform applied to final logits. |
| `temperature` | `number \| string` | Finite positive `f64` (`> 0.0`) | No | `1.0` | Softmax temperature scaling (`softmax(logits / temperature)`); default `1.0` preserves exact unscaled behavior. |
| `featureEncoding` | `enum` | `"raw"`, `"bipolar_threshold"` | No | `"raw"` | Feature value mapping. `"raw"` passes numeric values unchanged. `"bipolar_threshold"` maps observed values `>= bipolarThreshold` to `+1.0`, `< bipolarThreshold` to `-1.0`, and missing/`.` entries (under `missingFeaturePolicy: "zero"`) to `0.0` (Sturgeon/TUCAN sparse `{-1, 0, +1}` CpG encoding). |
| `bipolarThreshold` | `number \| string` | Finite `f64` | No | `0.5` | Threshold used when `featureEncoding == "bipolar_threshold"`. |
| `abstention` | `object \| null` | `{"minCoveredFeatures": int >= 0?, "minConfidence": f64 in [0, 1]?, "minMargin": f64 in [0, 1]?}` | No | `null` | Optional intraoperative abstention gate (ADR-0018). When `null`, existing prediction JSON keys are emitted unchanged; when non-null, emits `abstained`, `abstentionReasons`, `confidence`, `coveredFeatureCount`, and `topMargin` on every prediction. |
| `featureNames` | `array<string> \| null` | Non-empty unique non-empty strings when non-null | Required if `format == "bed_values"` | `null` | Exact feature names defining model input order. |
| `classLabels` | `array<string> \| null` | Non-empty array of non-empty strings; length must equal `outputDim` | No | `null` | Optional human-readable class labels mapped to `predictedIndex`. |
| `sampleId` | `string` | Non-empty UTF-8 string | No | `"sample_1"` | Sample identifier emitted when `format == "bed_values"`. |
| `featureNameColumn` | `integer` | `>= 1`, must differ from `valueColumn` | No | `4` | 1-based BED column containing the feature/probe name (`bed_values` only). |
| `valueColumn` | `integer` | `>= 1`, must differ from `featureNameColumn` | No | `5` | 1-based BED column containing the numeric feature value (`bed_values` only). |
| `missingFeaturePolicy` | `enum` | `"reject"`, `"zero"` | No | `"reject"` | Policy for missing features or `.` values in `bed_values` mode. |
| `duplicateFeaturePolicy` | `enum` | `"reject"`, `"last"` | No | `"reject"` | Policy for duplicate matching feature names in `bed_values` mode. |

Strict JSON rules:
- Config JSON must be a valid UTF-8 JSON object with no unknown keys, no
  duplicate keys, and no trailing bytes; violations fail closed with
  `InvalidConfig` (exit code `3`, `STATUS_CONFIG = 3`).
- Exactly one of `layers` or `ensembleModels` must be provided.

#### 3.1 Layer Specifications (`layers[i]`)

Every element of `layers` must be a JSON object with a `"type"` discriminator
and no unknown or duplicate keys:

1. **`linear`**:
   `{"type": "linear", "weight": "<tensor>", "bias": "<tensor>"?}`
   - `weight`: required non-empty tensor name; rank-2 `[out_features, in_features]` with `out_features > 0` and `in_features > 0`.
   - `bias`: optional non-empty tensor name (or `null`); rank-1 `[out_features]`.
2. **`layer_norm`**:
   `{"type": "layer_norm", "weight": "<tensor>"?, "bias": "<tensor>"?, "eps": 1e-5?}`
   - `weight`: optional non-empty tensor name (or `null`); rank-1 `[dim]`.
   - `bias`: optional non-empty tensor name (or `null`); rank-1 `[dim]`.
   - `eps`: optional finite positive `f64` (`> 0.0`, default `1e-5`).
3. **`batch_norm`**:
   `{"type": "batch_norm", "weight": "<tensor>"?, "bias": "<tensor>"?, "runningMean": "<tensor>", "runningVar": "<tensor>", "eps": 1e-5?}`
   - `runningMean`: required non-empty tensor name; rank-1 `[dim]`.
   - `runningVar`: required non-empty tensor name; rank-1 `[dim]`, every entry MUST satisfy `runningVar[i] >= 0.0` (negative variance fails closed with `invalid_batch_norm_var`, exit code `2`).
   - `weight`, `bias`: optional non-empty tensor names (or `null`); rank-1 `[dim]`.
   - `eps`: optional finite positive `f64` (`> 0.0`, default `1e-5`).
4. **`activation`**:
   `{"type": "activation", "fn": "relu" | "gelu" | "gelu_tanh" | "sigmoid" | "tanh"}`
   - Preserves vector dimension.

Dimension chaining:
- Track `inputDim` (dimension entering the first dimensioned layer) and
  `currentDim` (output dimension of the latest dimensioned layer).
- Every subsequent dimensioned layer MUST match `currentDim`; mismatches fail
  closed with `shape_mismatch` (exit code `2`).
- After the final layer, `outputDim = currentDim`.
- If `featureNames` is provided, `featureNames.len()` MUST equal `inputDim`
  (else `feature_dim_mismatch`, exit code `2`).
- If `classLabels` is provided, `classLabels.len()` MUST equal `outputDim`
  (else `class_labels_mismatch`, exit code `2`).

### Execution settings (`Limits` — never alter valid scientific outputs)

| Field | Default (native) | Default (browser WASM single-shot) | Meaning |
| --- | --- | --- | --- |
| `max_header_bytes` | `16_777_216` (16 MiB) | `4_194_304` (4 MiB) | Maximum `safetensors` JSON header length `N`. |
| `max_model_bytes` | `268_435_456` (256 MiB) | `16_777_216` (16 MiB) | Maximum raw `model` byte size. |
| `max_input_bytes` | `268_435_456` (256 MiB) | `16_777_216` (16 MiB) | Maximum raw `features` byte size. |
| `max_line_bytes` | `1_048_576` (1 MiB) | `1_048_576` (1 MiB) | Maximum single line length in `features`. |
| `max_records` | `50_000_000` | `500_000` | Maximum TSV sample rows or BED feature rows. |
| `max_output_bytes` | `1_073_741_824` (1 GiB) | `33_554_432` (32 MiB) | Maximum serialized JSON output size. |

Exceeding any execution limit fails closed with exit code `4` (`STATUS_LIMIT = 4`)
and writes `0` bytes to the output stream.

## 4. `safetensors` Binary Contract (`semantic.inference.safetensors-v1`)

1. `model.len() >= 8`; bytes `0..8` decode as little-endian `u64` header length `N`.
2. `N == 0` or `N > (model.len() - 8) as u64` fails closed (`malformed_safetensors`, exit code `2`).
3. `N > max_header_bytes as u64` fails closed (`header_too_large`, exit code `4`).
4. Bytes `8 .. 8 + N` MUST be valid UTF-8 and a strict JSON object with no duplicate keys.
5. Optional `"__metadata__"` key MUST map to a JSON object and is skipped.
6. Every other key maps to a tensor descriptor object containing exact keys `"dtype"`, `"shape"`, and `"data_offsets"`:
   - `"dtype"` MUST be `"F32"` (4 bytes/elem) or `"F64"` (8 bytes/elem); other dtypes fail closed (`unsupported_dtype`, exit code `2`).
   - `"shape"` MUST be a JSON array of non-negative integers whose product does not overflow `usize`.
   - `"data_offsets"` MUST be a 2-element JSON array `[start, end]` of non-negative integers satisfying `start <= end <= payload.len()` and `(end - start) == product(shape) * dtype_bytes`.
7. Every element of every tensor in the file is decoded in little-endian IEEE-754 order and checked for finiteness; any `NaN`, `+Inf`, or `-Inf` fails closed (`non_finite_weight`, exit code `2`).
8. Missing referenced tensor names fail closed (`missing_tensor`, exit code `2`).
9. Exact FIPS 180-4 SHA-256 is computed over all raw `model` bytes and emitted as lowercase 64-char hex `"modelSha256"`.

## 5. Feature Input Contracts

Both formats reject compressed container magic (`gzip`, `bzip2`, `zstd`, `xz`) at
byte offset 0 (`compressed_input`, exit code `2`), NUL bytes, and invalid UTF-8
(`invalid_utf8` / `malformed_features`, exit code `2`). Both accept `\r\n` and `\n`
line endings with optional final newline.

### 5.1 Headered TSV (`format == "tsv"`, `semantic.inference.feature-table-v1`)

- Line 1 MUST be a non-empty tab-separated header with `>= 2` columns:
  `<sample_id_col>\t<feat_1>\t<feat_2>...`
- Column 0 name and all feature column names MUST be non-empty. Duplicate
  feature column names in columns `1..` fail closed (`duplicate_feature_column`,
  exit code `2`).
- If `featureNames` is provided: each requested name is matched by exact
  column-name equality in any column order. Any missing required feature fails
  closed (`missing_feature`, exit code `2`).
- If `featureNames` is omitted: columns `1..` in file order MUST have count
  equal to `inputDim` (else `feature_dim_mismatch`, exit code `2`).
- Each subsequent non-empty line MUST have exact column count equal to the
  header width, a non-empty `sample_id` in column 0, and finite `f64` values in
  each selected feature column (`NaN`/`Inf` fails closed with
  `non_finite_feature`, non-numeric text with `invalid_feature_value`, exit code `2`).
- Empty lines after the header are skipped. Header-only TSV emits `sampleCount: 0, predictions: []`.

### 5.2 Genomic BED4+ Feature Values (`format == "bed_values"`, `semantic.intervals.plain-text-bed3`)

- Requires non-empty `featureNames` in config.
- Blank lines, `#` comment lines, and UCSC `track`/`browser` header lines are skipped.
- Every data line MUST be valid BED3+ (`chrom` printable non-whitespace ASCII,
  `start` and `end` ASCII `u64` with `start < end`) with at least
  `max(3, featureNameColumn, valueColumn)` tab-separated columns (else
  `malformed_bed`, exit code `2`).
- Rows whose feature name (column `featureNameColumn`) is not in `featureNames`
  are ignored.
- Duplicate matching feature names follow `duplicateFeaturePolicy`:
  - `"reject"` (default): fail closed (`duplicate_feature`, exit code `2`).
  - `"last"`: retain the latest value encountered in stream order.
- Value `.` in column `valueColumn` follows `missingFeaturePolicy`:
  - `"reject"` (default): fail closed (`missing_feature_value`, exit code `2`).
  - `"zero"`: assign `0.0`.
- Non-`.` values MUST parse as finite `f64` (`NaN`/`Inf` -> `non_finite_feature`,
  non-numeric -> `invalid_feature_value`, exit code `2`).
- At EOF, any required feature never observed follows `missingFeaturePolicy`:
  - `"reject"` (default): fail closed (`missing_feature`, exit code `2`).
  - `"zero"`: assign `0.0`.
- Evaluates the single assembled vector under `config.sampleId` (`sampleCount: 1`).

## 6. Exact Mathematical Semantics & Output Format

All arithmetic executes in IEEE-754 `f64` without FMA contraction or fast-math:

- **`linear`**: for `o in 0..out_features`:
  `y[o] = (sum_{i=0..in_features-1} W[o * in_features + i] * x[i]) + b[o]`
  (summing strictly in ascending index order `i = 0, 1, ..., in_features - 1`,
  adding `b[o]` once at the end when `bias` is present).
- **`layer_norm`**: `mean = (sum_i x[i]) / d`, `var = (sum_i (x[i] - mean)^2) / d`
  (population variance), `inv_std = 1.0 / sqrt(var + eps)`,
  `y[i] = (x[i] - mean) * inv_std`, then optionally `* weight[i]` and `+ bias[i]`.
- **`batch_norm`**: `y[i] = (x[i] - runningMean[i]) / sqrt(runningVar[i] + eps)`,
  then optionally `* weight[i]` and `+ bias[i]`.
- **Activations**:
  - `relu(x) = max(0.0, x)`
  - `sigmoid(x) = 1 / (1 + exp(-x))` for `x >= 0`, `exp(x) / (1 + exp(x))` for `x < 0`
  - `tanh(x) = tanh(x)`
  - `gelu_tanh(x) = 0.5 * x * (1.0 + tanh(sqrt(2 / pi) * (x + 0.044715 * x^3)))`
  - `gelu(x) = 0.5 * x * (1.0 + erf(x / sqrt(2)))` using Cody (1969) rational
    Chebyshev `erf` (`< 1e-15` max absolute error vs IEEE `f64` `math.erf`)
- **Output activation & temperature scaling**:
  - `"none"`: `probabilities = null`
  - `"softmax"`: `scaled[i] = if temperature == 1.0 { logits[i] } else { logits[i] / temperature }`, `m = max_i scaled[i]`, `e[i] = exp(scaled[i] - m)`, `probabilities[i] = e[i] / sum_j e[j]`
  - `"sigmoid"`: `probabilities[i] = sigmoid(if temperature == 1.0 { logits[i] } else { logits[i] / temperature })`
- **Multi-submodel ensembles (`ensembleModels`)**:
  - All submodels MUST share identical `(inputDim, outputDim)` (else `shape_mismatch`, exit `2`).
  - Under `"mean_probabilities"` (default): evaluate each submodel $k \in \{0..M-1\}$ to obtain `logits_k` and `probs_k`, then average elementwise (`logits[i] = (sum_k logits_k[i]) / M`, `probabilities[i] = (sum_k probs_k[i]) / M`); `predictedIndex` breaks ties by lowest index on `probabilities` (or `logits` if `outputActivation == "none"`).
  - Under `"mean_logits"`: average `logits_k` elementwise first, then apply output activation once.
- **Bipolar sparse encoding (`featureEncoding == "bipolar_threshold"`)**:
  - For each observed feature value `v`: `encoded = if v >= bipolarThreshold { 1.0 } else { -1.0 }`.
  - In `bed_values` mode, missing features and `.` entries under `missingFeaturePolicy == "zero"` remain `0.0` (unobserved), cleanly separating unmethylated (`-1.0`), uncovered (`0.0`), and methylated (`+1.0`).
- **Abstention gate (`abstention != null`)**:
  - `coveredFeatureCount`: in `bed_values` mode, exact count of required features observed with a non-`.` numeric value; in `tsv` mode, `inputDim` (all columns are explicitly present in TSV rows).
  - `scores`: `probabilities` if present, else `logits`. `confidence = max_i scores[i]`; `topMargin = top1 - top2` (or `0.0` if `outputDim == 1`).
  - `abstentionReasons`: deterministic sorted list including `"insufficient_covered_features"` if `coveredFeatureCount < minCoveredFeatures`, `"low_confidence"` if `confidence < minConfidence`, and `"low_margin"` if `topMargin < minMargin`.
  - `abstained`: `!abstentionReasons.is_empty()`.
  - When `abstention` is `null` (default), none of these 5 keys are emitted, preserving exact `0.1.0` JSON output bytes.
- **Non-finite guard**: if any intermediate or final logit/probability becomes `NaN` or `Inf`, fail closed (`non_finite_output`, exit code `2`).
- **`predictedIndex`**: `argmax_i scores[i]` (logits for single model or `mean_logits`, probabilities for `mean_probabilities`), breaking exact ties deterministically by lowest index `i`.
- **`predictedLabel`**: `classLabels[predictedIndex]` when `classLabels` is provided, else `null`.
- **Float serialization**: every value in `logits`, `probabilities`, `confidence`, and `topMargin` is formatted as a JSON string with exactly 6 decimal places using round-half-to-even on the IEEE-754 `f64` value, normalizing `"-0.000000"` to `"0.000000"`.

### Canonical Output JSON (`moonwater.mlp-infer.predictions` v1)

Compact UTF-8 JSON with keys sorted lexicographically:

```json
{
  "classLabels": ["class_a", "class_b"],
  "inputDim": 4,
  "modelSha256": "<64-char lowercase hex>",
  "outputActivation": "softmax",
  "outputDim": 2,
  "predictions": [
    {
      "logits": ["1.234567", "-0.456789"],
      "predictedIndex": 0,
      "predictedLabel": "class_a",
      "probabilities": ["0.844398", "0.155602"],
      "sampleId": "sample_1"
    }
  ],
  "sampleCount": 1
}
```

## 7. Streaming Contract & Memory Complexity (`moonwater-stream-v1`)

- **Memory Class:** Class 2 (`O(|model| + |features_row| + |predictions|)`) bounded-state streaming ([ADR-0013](../../docs/decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md)).
- Port `"model"` MUST be streamed and ended first (`end_port("model")`). On `end_port("model")`, the safetensors binary is validated, compiled into layer weight vectors, and its raw byte buffer is freed immediately.
- Port `"features"` is then streamed line-by-line in `O(inputDim)` scratch memory (`tsv` evaluates each row immediately; `bed_values` accumulates a single `O(inputDim)` feature vector and evaluates on `end_port("features")`).
- Final canonical JSON is emitted on `finish()`.
- **Chunk invariance:** `single_shot == stream(13 B) == stream(64 KiB)` byte-for-byte on both valid and error inputs.

## 8. Error Codes

| Exit / ABI Status | Kinds |
| --- | --- |
| `0` (`STATUS_OK`) | Success |
| `1` (CLI only) | `io_error` |
| `2` (`STATUS_INPUT`) | `malformed_safetensors`, `unsupported_dtype`, `non_finite_weight`, `missing_tensor`, `shape_mismatch`, `invalid_batch_norm_var`, `feature_dim_mismatch`, `class_labels_mismatch`, `compressed_input`, `invalid_utf8`, `empty_input`, `malformed_header`, `duplicate_feature_column`, `missing_feature`, `malformed_row`, `malformed_bed`, `duplicate_feature`, `missing_feature_value`, `non_finite_feature`, `invalid_feature_value`, `non_finite_output` |
| `3` (`STATUS_CONFIG`) | `invalid_config`, `invalid_usage` |
| `4` (`STATUS_LIMIT`) | `header_too_large`, `model_too_large`, `input_too_large`, `line_too_long`, `too_many_records`, `output_too_large` |
