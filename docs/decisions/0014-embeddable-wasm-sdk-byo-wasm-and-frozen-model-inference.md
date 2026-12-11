# ADR-0014: Embeddable WebAssembly SDK (`@moonwater/wasm`), BYO-WASM Composer Steps, and Frozen-Model MLP Inference (`moonwater.mlp-infer`)

- **Date:** 2026-12-11
- **Status:** Accepted (Approved by maintainer)
- **Decision owner:** Anthony Miller
- **Scope:** `v0.9.0` — `@moonwater/wasm` zero-dependency embeddable JS/TS SDK (Option 1A), Bring-Your-Own WASM steps in the Visual Recipe Composer with strict zero-host-import enforcement & unverified provenance badge (Option 2A), and Tier B generic frozen-model inference runner `moonwater.mlp-infer` (Option 3A)
- **Constitutional basis:** `CONSTITUTION.md` Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 7 (Scientific Configuration & Models), 10 (Strong Self-Containment), 11 (One Core & Inspectable Source), and 13 (Compiled Recipes & Evidence Catalog)

## 1. Context

Through `v0.8.0`, Project Moonwater ships 32 zero-dependency or ADR-0004/ADR-0012-bounded microtools across 8 domains (`sequences`, `intervals`, `variants`, `annotations`, `alignments`, `io`, `compression`, `privacy`), 12 curated recipes, self-certifying SHA-256 provenance receipts, the unified `moonwater` CLI, a typed Python SDK, and the additive streaming WebAssembly ABI (`moonwater-stream-v1`, [ADR-0013](0013-streaming-wasm-abi-and-environment-aware-execution.md)).

Three concrete adoption barriers remain for clinical bioinformaticians, academic labs, and low- and middle-income country (LMIC) research groups building offline, browser-local, and reproducible workflows:

1. **Embedding Moonwater WASM modules outside the catalog app:**
   External web applications, electronic lab notebooks, static portals, and Node.js tools cannot yet invoke Moonwater's `moonwater-abi-v1`, `moonwater-abi-v2`, and `moonwater-stream-v1` modules without reimplementing linear-memory marshaling, multi-port envelope encoding, chunked streaming state machines, and structured error decoding.
2. **Composing user-supplied custom WebAssembly tools alongside official Moonwater steps:**
   Research teams often maintain specialized private or experimental WASM modules conforming to `moonwater-abi-v1` / `moonwater-abi-v2` / `moonwater-stream-v1` that are not part of the official catalog. Without a controlled BYO-WASM path in the Visual Recipe Composer, users either abandon typed recipe composition or run unverified scripts outside Moonwater's sandboxed execution boundary—yet allowing arbitrary WASM imports or blurring official vs. user-supplied provenance would violate Constitution Articles 2, 3, and 13.
3. **Deterministic, offline frozen-model neural inference without heavyweight ML runtimes:**
   Downstream classification workflows—such as Nanopore methylation probe feature vectors assembled by `moonwater.bam-mod-pileup` → `moonwater.bed-slop` → `moonwater.bed-map` → `moonwater.bed-sample`—currently stop at feature extraction. Pulling in an external ONNX runtime or Python deep-learning stack breaks zero-dependency portability, browser offline execution, and `shadcn/ui`-style source inspectability, while shipping clinical weights inside Moonwater would cross Article 2 and Article 7 clinical-validation and redistribution boundaries.

## 2. Decisions

### 2.1 Option 1A: Zero-Dependency Embeddable JS/TS SDK (`@moonwater/wasm`)

Ship `@moonwater/wasm` under `packages/wasm/` as a zero-runtime-dependency, framework-agnostic TypeScript/ESM package targeting modern browsers, Web Workers, and Node.js (`>= 20`):

- **Unified ABI driver:** Supports `moonwater-abi-v1`, `moonwater-abi-v2` (canonical ascending UTF-8 named-port binary envelopes), and `moonwater-stream-v1` (ordered port streaming with bounded chunk sizes and explicit `StreamMeta` execution limits) through a single typed API.
- **Zero-host-import enforcement by default:** Instantiates every Moonwater module with an empty import object (`{}`) and rejects any module declaring non-empty `WebAssembly.Module.imports(mod)` before instantiation, preserving Article 3 offline/no-network guarantees by construction.
- **Environment-aware execution settings only:** Exposes chunk sizing and `StreamMeta` limit presets strictly as explicit execution settings that never alter scientific results (Articles 4 & 5).
- **Zero external runtime dependencies:** Uses only standard WebAssembly, `Uint8Array`, `TextEncoder`/`TextDecoder`, `ReadableStream`, and `crypto.subtle` (or pure-JS fallback where needed), keeping the bundle auditable and offline-ready (Article 10).

### 2.2 Option 2A: Bring-Your-Own WASM (BYO-WASM) Steps in the Visual Recipe Composer

Extend the Visual Recipe Composer to let users attach local `.wasm` modules as custom recipe steps under strict sandbox and honesty guardrails:

- **Strict zero-host-import gate:** Before registering or executing any user-supplied `.wasm` file, the host inspects `WebAssembly.Module.imports(module)`. Any module requesting even a single host import (WASI, JS bindings, network, clock, filesystem, or environment) is rejected fail-closed before instantiation.
- **Explicit ABI verification:** Validates exported `mw_abi_version()` (`1` or `2`), linear-memory exports (`memory`, `mw_alloc`, `mw_dealloc`, `mw_execute`, `mw_output_ptr`, `mw_output_len`), and optional `moonwater-stream-v1` exports (`mw_stream_abi_version() == 1`, `mw_stream_port_order`, etc.).
- **Mandatory unverified provenance badge & explicit content hash:** Every BYO-WASM step computes and pins the raw `.wasm` SHA-256 digest and displays an unmistakable **"Unverified BYO-WASM"** badge in both the Composer UI and exported provenance/receipt metadata. BYO-WASM steps can NEVER inherit official Moonwater catalog conformance badges or `scientificValidation` claims (Constitution Articles 2, 4, and 13).
- **Local-only execution:** BYO `.wasm` bytes stay strictly in browser memory/worker state and are never uploaded or persisted to a remote service (Article 3).

### 2.3 Option 3A: Tier B Generic Frozen-Model MLP Inference (`moonwater.mlp-infer` v0.1.0)

Introduce Project Moonwater's 33rd microtool and 9th domain (`"inference"`): `moonwater.mlp-infer` v0.1.0, formally specified in [`specs/tools/mlp-infer-v1.md`](../../specs/tools/mlp-infer-v1.md).

- **Tier B generic frozen-model runner (zero clinical weights shipped):**
  `moonwater.mlp-infer` executes user-supplied frozen feed-forward neural network weights stored in the open HuggingFace `safetensors` binary format. Project Moonwater ships **only** small synthetic, non-clinical test fixtures—never clinical diagnostic weights—and declares `maturity: "experimental"` and `scientificValidation: "not-provided"` (Articles 2 & 7).
- **Zero external dependencies & `#![forbid(unsafe_code)]`:**
  `crates/mlp-infer/src/lib.rs` is a single inspectable, copy-pasteable Rust `std`-only module (`moonwater vendor` single-file layout) containing:
  - A strict pure-Rust `safetensors` binary header and `F32`/`F64` little-endian tensor parser (rejecting truncated buffers, out-of-bounds `data_offsets`, unsupported dtypes, and any `NaN`/`Inf` weight fail-closed with exit code `2` / `STATUS_INPUT = 2`).
  - A pure-Rust FIPS 180-4 SHA-256 implementation computing `"modelSha256"` over the exact raw `model` safetensors bytes and embedding it directly in the canonical output JSON for model-identity provenance (Article 4).
  - Deterministic IEEE-754 `f64` forward layers: `linear`, `layer_norm` (population variance), `batch_norm` (frozen eval mode; negative `runningVar` rejected fail-closed), and elementwise activations (`relu`, `gelu` via high-accuracy `< 1e-15` pure-Rust rational Chebyshev `erf`, `gelu_tanh`, numerically stable `sigmoid`, and `tanh`), followed by `outputActivation` (`none`, max-shifted `softmax`, or `sigmoid`).
  - Deterministic canonical JSON output (`moonwater.mlp-infer.predictions` v1) with lexicographically sorted keys, 6-decimal round-half-to-even string formatting (`"-0.000000"` normalized to `"0.000000"`), and deterministic lowest-index tie-breaking for `predictedIndex`.
- **Two-port streaming ABI (`moonwater-abi-v2` + `moonwater-stream-v1`, 0 host imports):**
  Declares `STREAM_PORT_ORDER = &["model", "features"]`. In streaming sessions, `model` is validated, compiled into layer weight buffers, hashed (`modelSha256`), and its raw safetensors byte buffer is released on `end_port("model")` before `features` streams line-by-line in `O(inputDim)` working memory (Class 2 bounded-state streaming under ADR-0013).
- **Format-resolved `features` port typing (Decision 4A):**
  - `format: "tsv"` (default): headered UTF-8 feature table (`semantic.inference.feature-table-v1`), supporting optional `featureNames` reordering/selection and fail-closed rejection of missing features, duplicate columns, ragged rows, and non-finite inputs.
  - `format: "bed_values"`: dynamically resolves `features` to `semantic.intervals.plain-text-bed3` in `moonwater check-recipe` and recipe composition so upstream BED feature pipelines (`moonwater.bam-mod-pileup` → `moonwater.bed-slop` → `moonwater.bed-map` → `moonwater.bed-sample`) compose directly into `moonwater.mlp-infer` in a single typed DAG (`recipes/nanopore-methylation-to-mlp-infer.json`, 13th curated recipe) with one self-certifying SHA-256 receipt.
- **Explicit scope honesty (Article 2 & Article 7):**
  `moonwater.mlp-infer` supports explicit dense/MLP architectures (`linear`, `layer_norm`, `batch_norm`, standard activations) in `F32`/`F64` `safetensors` only. It is NOT a general ONNX/transformer/CNN runtime, performs NO training or cohort normalization, and makes NO clinical or biological accuracy claims. Independent Python stdlib reference validation (`validation/mlp-infer/verify_reference.py`) verifies numerical and serialization parity across native CLI, unified `moonwater` CLI, and WASM.

## 3. Consequences

- **Zero new external crates (`Cargo.lock` unchanged):** `crates/mlp-infer` and `crates/mlp-infer-wasm` add zero external Rust dependencies (`scripts/ci/check-deps.py` preserves the exact 6 ADR-0004 external crates isolated to approved adapters/CLI).
- **Zero new `unsafe` code:** Both `crates/mlp-infer` and `crates/mlp-infer-wasm` enforce `#![forbid(unsafe_code)]`; all WASM linear-memory FFI remains isolated in `crates/wasm-abi`.
- **End-to-end offline browser and CLI genomics-to-inference workflows:** Researchers can now embed Moonwater tools via `@moonwater/wasm`, safely test custom zero-import BYO-WASM steps with explicit unverified provenance, and compose BAM methylation extraction through frozen-model MLP classification in a single auditable receipt.
- **Honest scientific boundaries preserved:** All 33 tools and 13 curated recipes remain `experimental` with `scientificValidation: "not-provided"`, and no clinical or proprietary model weights are bundled or redistributed.
