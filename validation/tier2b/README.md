# Project Moonwater Tier 2b Component Conformance Harness

This directory provides a zero-dependency (Python 3.10+ stdlib only) executable **Tier 2b component conformance** harness for Project Moonwater.

> **Scientific honesty notice (`scientificValidation: "not-provided"`):**
> Tier 2b conformance verifies engineering-level contract adherence, exact/canonical golden reproduction, ADR-0008 provenance receipt integrity, Constitution Article 10 dependency boundaries, zero-host-import WASM isolation, and streaming chunk-boundary invariance. It does **not** establish biological or clinical accuracy.

## What `run_conformance.py` Verifies

1. **Constitution Article 10 Dependency Boundary (`dependencyGate`)**
   Runs `scripts/ci/check-deps.py` to enforce zero external dependencies across all scientific-core crates and strict isolation of ADR-approved optional adapters (`flate2` pure-Rust backend).
2. **All 33 Sealed Tool Manifests & Golden Examples (`sealedTools`)**
   Discovers every passing golden example in `web/public/catalog/snapshot.json`, verifies its golden asset SHA-256, runs the native `moonwater run` CLI with `--receipt`, verifies exact output conformance under each example's declared `comparisonPolicyRef` (`policy.exact.raw-bytes` or `policy.exact.canonical-json`), and offline-verifies every emitted receipt with `moonwater verify-receipt --json`.
3. **All 13 Curated Recipes (`curatedRecipes`)**
   Validates every recipe in `recipes/*.json` with `moonwater check-recipe --json` (`composition == "compatible"`), executes `moonwater run-recipe --receipt` on deterministic sample inputs, and offline-verifies the resulting ADR-0008 recipe receipt with `moonwater verify-receipt --recipe ... --json`.
4. **`@moonwater/wasm` SDK, 33-WASM Zero-Host-Import Audit & 18-Tool Streaming Invariance (`wasmSdkAndStreaming`)**
   Runs `node --test packages/moonwater-wasm/test/*.test.mjs`, including:
   - `sdk.test.mjs`: core SHA-256, canonical JSON, ABI v1/v2 framing, DAG recipe execution, receipt parity.
   - `streaming_invariance.test.mjs`: 0-host-import & SHA-256 audit of all 33 sealed `.wasm` artifacts, bit-for-bit output and ADR-0008 receipt SHA-256 invariance across single-shot `mw_execute` and prime streaming chunk sizes (`1`, `7`, `67`, default) for all 18 `moonwater-stream-v1` tools, and adversarial zero-trap checks.
5. **WASI Target Workspace Tests (`wasiWorkspace`, optional)**
   Runs `CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs" cargo test --target wasm32-wasip1 --workspace` unless `--skip-wasi` is passed.

## Usage

From the repository root:

```bash
# Full Tier 2b conformance (including WASI workspace tests)
python3 validation/tier2b/run_conformance.py

# Skip WASI tests (fast native + browser-WASM conformance)
python3 validation/tier2b/run_conformance.py --skip-wasi

# Quick mode (first passing golden per tool across all 33 tools + all 13 recipes + WASM suite)
python3 validation/tier2b/run_conformance.py --skip-wasi --quick

# Emit deterministic structured JSON conformance report
python3 validation/tier2b/run_conformance.py --skip-wasi --json /tmp/tier2b-report.json

# Emit an audit-ready Laboratory IQ/OQ Verification Report in Markdown
python3 validation/tier2b/run_conformance.py --skip-wasi --report-md /tmp/moonwater-iq-oq.md

# Point to an explicit prebuilt moonwater CLI binary
python3 validation/tier2b/run_conformance.py --skip-wasi --cli-bin target/release/moonwater --report-md /tmp/moonwater-iq-oq.md
```

## Laboratory IQ/OQ Markdown Report (`--report-md`)

Passing `--report-md <path>` generates an audit-ready **Laboratory Installation & Operational Qualification (IQ/OQ) Verification Report** in Markdown containing:

1. **Execution Envelope (Constitution Article 4):** UTC verification timestamp, hostname redacted by default for PHI/privacy hygiene, OS/architecture, Python/Node.js/`rustc` versions, live `moonwater` CLI version and SHA-256 digest of the tested binary, sealed catalog `snapshotId`, and SHA-256 digests of `web/public/catalog/snapshot.json` and `web/public/catalog/documents.json`.
2. **Tier 2b Verification Summary:** Pass/fail/skipped status and exact counts for the Constitution Article 10 dependency gate, all `33/33` sealed tools & `101/101` passing goldens + ADR-0008 receipts, all `13/13` curated recipes, all `33/33` zero-host-import WASMs & `18/18` streaming invariance checks, and optional WASI workspace tests.
3. **Tool-by-Tool Verification Matrix:** Every catalog tool with version (`1.0.0` / `0.1.0`), maturity (`released` / `experimental`), verified golden count, WASM ABI + `moonwater-stream-v1` status, host import count (`0`), and pass/fail disposition.
4. **Honest Scope & Sign-Off Block:** Explicit Tier 2b IQ/OQ vs. Tier 3 Clinical Validation boundary notice (`scientificValidation: "not-provided"`) and a QA / Laboratory Director review sign-off table.

## JSON Report Schema (`--json`)

The optional JSON output uses deterministic sorted keys and intentionally omits wall-clock timestamps and local absolute paths:

```json
{
  "mode": "full",
  "passed": true,
  "recipeCount": 13,
  "schemaVersion": "1",
  "scientificValidation": "not-provided",
  "sections": {
    "curatedRecipes": { "failed": 0, "failures": [], "passed": 13, "recipeCount": 13, "status": "pass" },
    "dependencyGate": { "detail": "...", "failed": 0, "failures": [], "passed": 1, "status": "pass" },
    "sealedTools": { "examplesChecked": 101, "failed": 0, "failures": [], "passed": 101, "status": "pass", "toolCount": 33, "toolsCovered": 33 },
    "wasiWorkspace": { "failed": 0, "failures": [], "passed": 0, "status": "skipped" },
    "wasmSdkAndStreaming": { "failed": 0, "failures": [], "passed": 21, "status": "pass", "testFiles": ["sdk.test.mjs", "streaming_invariance.test.mjs"] }
  },
  "streamingToolCount": 18,
  "tier": "2b-component-conformance",
  "toolCount": 33
}
```

Exit code is `0` only when all enabled sections pass, and `1` on any failure.
