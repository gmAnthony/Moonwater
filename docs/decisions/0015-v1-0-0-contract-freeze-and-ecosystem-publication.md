# ADR-0015: `v1.0.0` Contract Freeze, Ecosystem Publication, and Production Release Catalog

- **Date:** 2026-12-14
- **Status:** Accepted (Approved by maintainer)
- **Decision owner:** Anthony Miller
- **Scope:** `v1.0.0` — Graduating 32 Tier A microtools, 12 curated recipes, and Moonwater platform contracts to `1.0.0` (`maturity: "released"`) while keeping Tier B `moonwater.mlp-infer` and `moonwater.nanopore-methylation-to-mlp-infer` at `0.1.0` (`maturity: "experimental"`); adding OIDC npm Trusted Publishing for `@moonwater/wasm` while keeping `crates/*` at `publish = false`; and promoting `web/public/catalog/` to official release snapshot `v1.0.0`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 10 (Strong Self-Containment), 11 (One Core & Inspectable Source), 12 (Versioning, Human Authority, and Release), and 13 (Compiled Recipes & Evidence Catalog)

## 1. Context

Through `v0.9.0` and the `v1.0.0` hardening waves, Project Moonwater has delivered a complete, cohesive, zero-dependency deterministic bioinformatics plumbing substrate across native CLI, `wasm32-wasip1`, browser WebAssembly, Python (`python/moonwater`), and JavaScript/TypeScript (`@moonwater/wasm`):

- **32 closed-form Tier A microtools** across 8 domains (`sequence`, `intervals`, `variants`, `annotations`, `privacy`, `io`, `compression`, `alignments`) plus **1 Tier B generic frozen-model inference runner** (`moonwater.mlp-infer`, domain `inference`, zero clinical weights shipped) and **13 curated linear, fan-out, and multi-port DAG recipes**.
- **Zero new external Rust crates since ADR-0004:** all shipped scientific-core crates remain strictly zero-dependency and `#![forbid(unsafe_code)]`; only the pure-Rust `flate2` backend (`miniz_oxide` + `crc32fast`) is isolated to approved compression and read-only BAM adapters ([ADR-0004](0004-gzip-decompression-adapter-dependency.md), [ADR-0012](0012-optional-format-adapters-evaluation.md)), enforced by `scripts/ci/check-deps.py`.
- **Hardened Tier 2 verification evidence:**
  - Independent Python stdlib reference verifiers across all 33 microtools (`validation/*/verify_reference.py`).
  - Executable **Tier 2b conformance harness** (`validation/tier2b/run_conformance.py`) verifying CLI, WASI, WASM, recipe, and receipt contracts end-to-end.
  - **Adversarial parser & BAM boundary fuzzing** (`crates/cli/tests/adversarial_parsers.rs`, `crates/bamio/tests/adversarial_bamio.rs`) and **18-tool streaming chunk-size invariance verification** (`packages/moonwater-wasm/test/streaming_invariance.test.mjs`) confirming byte-for-bit identical outputs across arbitrary chunk splits and PHI-safe diagnostics (including closing a diagnostic leak in `moonwater.mlp-infer`).
  - Live [Differential Characterization](../differential-characterization.md) against `seqkit`, `bedtools`, `bcftools`, `bgzip`, and `samtools` across synthetic fixtures, scale workloads, and public real genomics slices.
  - **20 audited Lean 4 (`v4.36.0`) Tier 2a specification theorems** ([Formal Verification](../formal-verification.md)) with zero `sorry` and zero custom axioms.
  - Copy-pasteable zero-upload browser portal starter (`examples/browser-pipeline-starter/`) exercising `@moonwater/wasm` end-to-end.

Keeping stable Tier A contracts indefinitely at `0.1.0` (`experimental`) inside a `dev-` catalog snapshot obscures which contracts are frozen under [Constitution Article 12](../../CONSTITUTION.md#article-12-versioning-human-authority-and-release) and blocks researchers, clinical bioinformaticians, LMIC labs, and AI agents from pinning stable `1.0.0` tools and installing `@moonwater/wasm` cleanly from npm. At the same time, Tier B neural inference (`moonwater.mlp-infer`) was just introduced in `v0.9.0` and benefits from an explicit `0.x` soak period before freezing its layer/config schema.

## 2. Decisions

### 2.1 Decision 1: Graduate 32 Tier A Microtools, 12 Curated Recipes, and Platform Contracts to `1.0.0` (`maturity: "released"`)

Graduate the following surfaces from `0.x` (`experimental`) to **`1.0.0` (`maturity: "released"`)**:

- **All 32 Tier A microtools (8 domains):**
  - *Sequence (8):* `moonwater.seq-detect`, `moonwater.seq-filter`, `moonwater.seq-kmer`, `moonwater.seq-qual`, `moonwater.seq-revcomp`, `moonwater.seq-stats`, `moonwater.seq-trim`, `moonwater.fastq-pair-check`
  - *Intervals (9):* `moonwater.bed-complement`, `moonwater.bed-intersect`, `moonwater.bed-map`, `moonwater.bed-merge`, `moonwater.bed-nuc`, `moonwater.bed-sample`, `moonwater.bed-slop`, `moonwater.bed-stats`, `moonwater.bed-windows`
  - *Variants (5):* `moonwater.vcf-bed-intersect`, `moonwater.vcf-concordance`, `moonwater.vcf-filter`, `moonwater.vcf-normalize`, `moonwater.vcf-stats`
  - *Annotations (2):* `moonwater.gff-stats`, `moonwater.gff-to-bed`
  - *Privacy (1):* `moonwater.redact`
  - *I/O & Contig Harmonization (2):* `moonwater.chrom-rename`, `moonwater.gzip-decompress`
  - *Compression (1):* `moonwater.bgzf-compress`
  - *Alignments (4):* `moonwater.bam-allele-counts`, `moonwater.bam-depth`, `moonwater.bam-mod-pileup`, `moonwater.bam-stats`
- **All 12 Tier A curated recipes:** `moonwater.filter-and-stats`, `moonwater.filter-revcomp-stats`, `moonwater.filter-and-kmer`, `moonwater.fastq-qc-bundle`, `moonwater.bed-merge-and-stats`, `moonwater.vcf-filter-and-stats`, `moonwater.clinical-panel-vcf-qc`, `moonwater.gff-exon-panel-vcf-stats`, `moonwater.nanopore-methylation-probe-prep`, `moonwater.clinical-panel-bam-vcf-qc`, `moonwater.nanopore-multimodal-bam-prep`, and `moonwater.harmonized-window-gc-profile` (each pinning its constituent `1.0.0` Tier A microtools).
- **Platform contracts & distribution interfaces (`1.0.0`):**
  - WebAssembly ABIs: `moonwater-abi-v1` ([ADR-0002](0002-seq-stats-and-wasm-abi-v1.md)), `moonwater-abi-v2` ([ADR-0007](0007-multi-input-contracts-and-wasm-abi-v2.md)), and additive `moonwater-stream-v1` ([ADR-0013](0013-streaming-wasm-abi-and-environment-aware-execution.md)).
  - Execution & composition contracts: ADR-0008 self-certifying SHA-256 provenance receipts (`schemaVersion: "1"`), ADR-0010 Error Contract v2 (`exitCode`/`kind`/`tool`/`step`/`port`/`hint`, `--error-format <json|text>`, PHI-safe diagnostics), and ADR-0011 multi-port acyclic DAG recipes.
  - Distribution packages: unified `moonwater` CLI (`crates/cli` v1.0.0), typed zero-dependency Python SDK (`python/moonwater` v1.0.0), and zero-dependency embeddable JS/TS SDK (`@moonwater/wasm` v1.0.0).

**Explicitly kept at `0.1.0` (`maturity: "experimental"`):**

- **`moonwater.mlp-infer` (`0.1.0`, `maturity: "experimental"`)** ([mlp-infer-v1](../../specs/tools/mlp-infer-v1.md), [ADR-0014](0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md)) and its curated recipe **`moonwater.nanopore-methylation-to-mlp-infer` (`0.1.0`, `maturity: "experimental"`)** remain at `0.1.0` (`experimental`) while composing the graduated `1.0.0` upstream steps (`bam-mod-pileup`, `bed-slop`, `bed-map`, `bed-sample`). This preserves room to refine Tier B inference ergonomics or layer schema with an explicit breaking-change notice during `0.x` without destabilizing frozen Tier A `1.0.0` guarantees.

**SemVer compatibility guarantees under Constitution Article 12:**

- **Frozen `1.0.0` contracts (`maturity: "released"`):**
  - Any breaking change to a tool's input/output syntax, canonical JSON schema, tie-breaking rules, error exit codes, `configSchema` defaults/accepted values, WASM ABI exports, ADR-0008 receipt schema, or ADR-0010 Error Contract v2 kinds requires a **major version increment (`2.0.0`)** and a new recorded ADR.
  - Backwards-compatible additions (new optional config parameters with defaults preserving prior `1.0.0` output byte-for-byte, new microtools, additive ABI exports, or performance improvements preserving exact/declared numerical equivalence) increment the **minor version (`1.x.0`)**.
  - Bug fixes that restore documented contract behavior, tighten PHI-safe diagnostics, or fix parser defects without breaking valid `1.0.0` contracts increment the **patch version (`1.0.x`)**.
  - Execution settings (`--threads`, `--max-*`, chunk size) remain strictly non-scientific and never alter scientific results or receipts.
- **Experimental `0.x` contracts (`maturity: "experimental"`):**
  - Breaking contract or schema changes remain permitted on `0.y.0` minor increments with explicit changelog notices and maintainer approval, until a dedicated graduation ADR promotes the tool to `1.0.0`.

**Honest scientific validation boundary (`scientificValidation: "not-provided"`):**

- Graduating a microtool or recipe to `1.0.0` (`maturity: "released"`) certifies **frozen contract stability, deterministic portability, and Tier 2 component/differential/formal verification**. It is **not** a claim of biological accuracy or clinical/diagnostic assay validation.
- Every tool and recipe (both `released` and `experimental`) retains `scientificValidation: "not-provided"` across manifests, recipes, catalog documents, `llms.txt`, and UI banners ([Constitution Article 2](../../CONSTITUTION.md#article-2-evidence-before-claims) & [Article 13](../../CONSTITUTION.md#article-13-compiled-recipes-and-the-evidence-catalog)).

### 2.2 Decision 2: npm OIDC Trusted Publishing for `@moonwater/wasm`; Keep `crates/*` at `publish = false`

- **Add `.github/workflows/publish-npm.yml` for `@moonwater/wasm`:**
  - Mirrors `.github/workflows/publish-python.yml` using the exact 40-character commit-SHA-pinned GitHub Actions (`actions/checkout`, `actions/setup-node`, `actions/upload-artifact`, `actions/download-artifact`).
  - Supports both `workflow_dispatch` (full build, test, metadata verification, tarball packing dry-run without publishing) and `release: [published]` (automated publication to npm).
  - Enforces zero runtime `dependencies`, `license === "MIT OR Apache-2.0"`, compiled `dist/index.js` + `dist/index.d.ts`, passing `node --test packages/moonwater-wasm/test/*.test.mjs`, tarball inspection, and tag-to-`package.json` version parity (`vX.Y.Z` matches `version`).
  - Publishes via **`npm publish --provenance --access public`** inside the protected `npm` environment with `permissions: { id-token: write, contents: read }` — **zero static `NPM_TOKEN` secrets**.
- **Keep `crates/*` at `publish = false`:**
  - Rust consumers adopt Moonwater core microtools via offline `moonwater vendor <tool-id> --out <dir>` (`shadcn/ui`-style zero-external-dep source files or standalone Cargo path crates), `moonwater copy`, or pinned Git tag dependencies.
  - Keeping workspace crates `publish = false` avoids squatting 60+ internal/WASM package names on `crates.io` while keeping the single-source inspectable vendoring model clean and self-contained. A future crates.io release of selected foundation crates (`moonwater-seqio`, `moonwater-bedio`, `moonwater-vcfio`, `moonwater-gffio`) can be evaluated separately if concrete community demand warrants it.

### 2.3 Decision 3: Official Release Catalog Snapshot `v1.0.0` & Preserved E2E `dev-` Fixture Invariant

- **Production catalog (`web/public/catalog/`):**
  - Promoted from `"dev-2026-12-08"` to official release snapshot **`snapshotId: "v1.0.0"`** (`publishedAt: "2026-12-14T15:00:00.000Z"`).
  - Preserves each tool's and recipe's true manifest `maturity` (`32` `released` Tier A tools at `1.0.0`, `1` `experimental` Tier B tool `moonwater.mlp-infer@0.1.0`; `12` `released` Tier A recipes at `1.0.0`, `1` `experimental` recipe `moonwater.nanopore-methylation-to-mlp-infer@0.1.0`).
  - `web/public/llms.txt` dynamically reports exact maturity counts (`32 released, 1 experimental`) rather than hardcoding `Maturity: experimental`.
- **E2E development-fixture catalog (`web/e2e/fixture-public/catalog/`):**
  - Remains **`snapshotId: "dev-2026-12-08"`** (`publishedAt: "2026-12-08T14:40:00.000Z"`) with the synthetic `dev.byte-census` and `fixture.*` calibration modules intact.
  - Inside `scripts/seal-catalog.mjs`, when `withDevFixtures === true`, tool and recipe maturities are coerced from `"released"` to `"experimental"` strictly within the E2E development-fixture catalog so `validateCatalog`'s fail-closed rule (`dev-*` snapshots must never contain `released` records) continues to be actively enforced and unit-tested.
- **Catalog UI honesty:**
  - Header snapshot badge tooltip distinguishes official release snapshots (`v1.0.0`) from `dev-*` development snapshots.
  - Tool and recipe banners clearly distinguish development fixtures, `released` (`v1.0.0` frozen contract) microtools/recipes, and `experimental` (`0.x`) microtools/recipes, while always keeping **`Not scientifically validated.`** prominent.

## 3. Consequences

- **Stable foundation for downstream pipelines and AI agents:** Users can pin `1.0.0` Tier A microtools, curated recipes, CLI, Python SDK, and `@moonwater/wasm` with explicit SemVer compatibility guarantees under Constitution Article 12.
- **Zero-secret multi-ecosystem releases:** Publishing a `v1.0.0` GitHub Release triggers prebuilt native binaries + Homebrew + LMIC air-gapped offline bundles (`.github/workflows/release.yml`), PyPI OIDC Trusted Publishing (`.github/workflows/publish-python.yml`), and npm OIDC Trusted Publishing (`.github/workflows/publish-npm.yml`) with zero long-lived registry tokens.
- **Strict honesty preserved:** `scientificValidation: "not-provided"` remains unchanged across all 33 tools and 13 recipes; `moonwater.mlp-infer` stays transparently marked `experimental` (`0.1.0`); and `validateCatalog`'s `dev-` snapshot guard remains tested against the Playwright fixture catalog.
- **Zero new external crates (`Cargo.lock` unchanged):** No new Rust or JS/Python runtime dependencies are introduced.

## 4. Verification

- `python3 scripts/ci/check-deps.py` (0 new external Rust crates)
- `scripts/ci/rust.sh fmt`, `scripts/ci/rust.sh clippy`, `scripts/ci/rust.sh test`, `scripts/ci/rust.sh wasm`, and `wasm32-wasip1` Node WASI workspace tests
- `node scripts/seal-catalog.mjs` sealing both `web/public/catalog/` (`snapshotId: "v1.0.0"`, `32` released + `1` experimental tools, `12` released + `1` experimental recipes) and `web/e2e/fixture-public/catalog/` (`snapshotId: "dev-2026-12-08"`)
- `python3 -m unittest discover -s python/tests -v`
- `web/node_modules/.bin/tsc -p packages/moonwater-wasm/tsconfig.json && node --test packages/moonwater-wasm/test/*.test.mjs`
- `web/node_modules/.bin/tsc --noEmit -p examples/browser-pipeline-starter/tsconfig.json && node --test examples/browser-pipeline-starter/test/*.test.mjs`
- `npm --prefix web run lint`, `npm --prefix web test`, `npm --prefix web run build`, and `npm --prefix web run test:e2e`
- `python3 validation/tier2b/run_conformance.py` and `validation/*/verify_reference.py`
