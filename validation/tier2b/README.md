# Project Moonwater Tier 2b Component Conformance Harness

This directory provides a zero-dependency (Python 3.10+ stdlib only) executable **Tier 2b component conformance** harness for Project Moonwater.

> **Scientific honesty notice (`scientificValidation: "not-provided"`):**
> Tier 2b conformance verifies engineering-level contract adherence, exact/canonical golden reproduction, ADR-0008 provenance receipt integrity, Constitution Article 10 dependency boundaries, zero-host-import WASM isolation, and streaming chunk-boundary invariance. It does **not** establish biological or clinical accuracy.

## What `run_conformance.py` Verifies

1. **Constitution Article 10 Dependency Boundary (`dependencyGate`)**
   Runs `scripts/ci/check-deps.py` to enforce zero external dependencies across all scientific-core crates and strict isolation of ADR-approved optional adapters (`flate2` pure-Rust backend).
2. **All 42 Sealed Tool Manifests & Golden Examples (`sealedTools`)**
   Discovers every passing golden example in `web/public/catalog/snapshot.json` (currently 121 passing examples across 42 tools), verifies its golden asset SHA-256, runs the native `moonwater run` CLI with `--receipt`, verifies exact output conformance under each example's declared `comparisonPolicyRef` (`policy.exact.raw-bytes` or `policy.exact.canonical-json`), and offline-verifies every emitted receipt with `moonwater verify-receipt --json`.
3. **All 16 Curated Recipes (`curatedRecipes`)**
   Validates every recipe in `recipes/*.json` with `moonwater check-recipe --json` (`composition == "compatible"`), executes `moonwater run-recipe --receipt` on deterministic sample inputs, offline-verifies the resulting ADR-0008 recipe receipt with `moonwater verify-receipt --recipe ... --json`, and records per-recipe status (`id`, `version`, `steps`, `receiptVerified`, `status`) in `perRecipe`.
4. **`@moonwater/wasm` SDK, 42-WASM Zero-Host-Import Audit & 32-Tool Streaming Invariance (`wasmSdkAndStreaming`)**
   Runs `node --test packages/moonwater-wasm/test/*.test.mjs`, including:
   - `sdk.test.mjs`, `indexing.test.mjs`, `indexed_ref.test.mjs`, and `sinks_and_opfs.test.mjs`: core SHA-256, canonical JSON, ABI v1/v2 framing, pure-Rust `.fai`/`.bai`/`.tbi`/`.csi` indexing, DAG recipe execution, multi-sink/OPFS adapters, and receipt parity.
   - `streaming_invariance.test.mjs`: 0-host-import & SHA-256 audit of all 42 sealed `.wasm` artifacts, bit-for-bit output and ADR-0008 receipt SHA-256 invariance across single-shot `mw_execute` and prime streaming chunk sizes (`1`, `7`, `67`, default) for all 32 `moonwater-stream-v1` tools, and adversarial zero-trap checks.
5. **WASI Target Workspace Tests (`wasiWorkspace`, optional)**
   Runs `CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs" cargo test --target wasm32-wasip1 --workspace` unless `--skip-wasi` is passed.

## Usage

From the repository root:

```bash
# Full Tier 2b conformance (including WASI workspace tests)
python3 validation/tier2b/run_conformance.py

# Skip WASI tests (fast native + browser-WASM conformance)
python3 validation/tier2b/run_conformance.py --skip-wasi

# Quick mode (first passing golden per tool across all 42 tools + all 16 recipes + WASM suite)
python3 validation/tier2b/run_conformance.py --skip-wasi --quick

# Emit deterministic structured JSON conformance report
python3 validation/tier2b/run_conformance.py --skip-wasi --json /tmp/tier2b-report.json

# Emit an audit-ready Laboratory IQ/OQ Verification Report in Markdown
python3 validation/tier2b/run_conformance.py --skip-wasi --report-md /tmp/moonwater-iq-oq.md

# Point to an explicit prebuilt moonwater CLI binary
python3 validation/tier2b/run_conformance.py --skip-wasi --cli-bin target/release/moonwater --report-md /tmp/moonwater-iq-oq.md

# Unit-test the IQ/OQ Markdown template renderer (stdlib unittest)
python3 -m unittest validation/tier2b/test_iq_oq_report.py -v
```

## Laboratory IQ/OQ Markdown Report (`--report-md`)

Passing `--report-md <path>` generates an audit-ready, AMP / CAP NGS Dry-Bench / ISO 20397-2–oriented **Laboratory Installation & Operational Qualification (IQ/OQ) Verification Report** in Markdown containing:

1. **Execution Envelope (Constitution Article 4):** UTC verification timestamp, hostname redacted by default for PHI/privacy hygiene, OS/architecture, Python/Node.js/`rustc` versions, live `moonwater` CLI version and SHA-256 digest of the tested binary, sealed catalog `snapshotId`, and SHA-256 digests of `web/public/catalog/snapshot.json` and `web/public/catalog/documents.json`.
2. **Tier 2b Verification Summary:** Pass/fail/skipped status and dynamic counts for the Constitution Article 10 dependency gate, all `42/42` sealed tools & passing goldens + ADR-0008 receipts (`121` total passing goldens in full mode; `42` in `--quick` mode), all `16/16` curated recipes, all `42/42` zero-host-import WASMs & `32/32` streaming invariance checks (`41` `node:test` assertions), and optional WASI workspace tests.
3. **AMP / CAP NGS Dry-Bench / ISO 20397-2 Qualification Traceability Matrix:** Maps controls explicitly across:
   - **Installation Qualification (IQ):** binary SHA-256, `snapshot.json` & `documents.json` SHA-256, Constitution Article 10 zero-external-dependency gate, and zero-host-import WASM sandbox audit.
   - **Operational Qualification (OQ):** all 42 sealed tool golden executions + ADR-0008 `verify-receipt` round-trips, all 16 curated multi-step recipes, and `@moonwater/wasm` streaming chunk-boundary invariance.
   - **Performance Qualification (PQ — Laboratory-Owned Tier 3):** explicitly marked **Not Provided by Moonwater** (`scientificValidation: "not-provided"`) — requires site-specific clinical assay specimens, orthogonal truth sets (e.g., GIAB), and Laboratory Director approval.
4. **Tool-by-Tool Verification Matrix:** Every catalog tool (currently 42) with version (`1.0.0` / `0.1.0`), maturity (`released` / `experimental`), verified golden count, WASM ABI + `moonwater-stream-v1` status, host import count (`0`), and pass/fail disposition.
5. **Curated Recipe Verification Matrix:** Every curated multi-step recipe (currently 16) with version, step count, offline ADR-0008 receipt verification status, and pass/fail disposition.
6. **Honest Scope & Regulatory Boundary Notice:** Explicit Tier 2b IQ/OQ vs. Tier 3 Clinical Validation / PQ boundary notice (`scientificValidation: "not-provided"`) listing all `experimental` tools.
7. **Quality Assurance & Laboratory Director Sign-Off:** Review and approval sign-off table.

## JSON Report Schema (`--json`)

The optional JSON output uses deterministic sorted keys and intentionally omits wall-clock timestamps and local absolute paths:

```json
{
  "mode": "quick",
  "passed": true,
  "recipeCount": 16,
  "schemaVersion": "1",
  "scientificValidation": "not-provided",
  "sections": {
    "curatedRecipes": {
      "failed": 0,
      "failures": [],
      "passed": 16,
      "perRecipe": [
        {
          "id": "moonwater.bed-merge-and-stats",
          "receiptVerified": true,
          "status": "pass",
          "steps": 2,
          "version": "1.0.0"
        }
      ],
      "recipeCount": 16,
      "status": "pass"
    },
    "dependencyGate": { "detail": "...", "failed": 0, "failures": [], "passed": 1, "status": "pass" },
    "sealedTools": { "examplesChecked": 42, "failed": 0, "failures": [], "passed": 42, "status": "pass", "toolCount": 42, "toolsCovered": 42 },
    "wasiWorkspace": { "failed": 0, "failures": [], "passed": 0, "status": "skipped" },
    "wasmSdkAndStreaming": {
      "failed": 0,
      "failures": [],
      "passed": 41,
      "status": "pass",
      "testFiles": [
        "indexed_ref.test.mjs",
        "indexing.test.mjs",
        "sdk.test.mjs",
        "sinks_and_opfs.test.mjs",
        "streaming_invariance.test.mjs"
      ]
    }
  },
  "streamingToolCount": 32,
  "tier": "2b-component-conformance",
  "toolCount": 42
}
```

Exit code is `0` only when all enabled sections pass, and `1` on any failure.
