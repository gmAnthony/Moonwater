# Changelog

All notable changes to Project Moonwater are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.8.0] — 2027-01-01

Consolidated **`v1.8.0`** release (**ADR-0031** – **ADR-0039**), completing
**Goals 4, 5, and 6** and shipping **58 microtools across 9 domains** (**44
`released` frozen at `1.0.0`** under ADR-0015, ADR-0023, ADR-0024, and ADR-0035
+ **14 `experimental` at `0.1.0`** across Goal 5 Waves A–C and Goal 6 Phases
6.1–6.2 under ADR-0033, ADR-0036, ADR-0037, ADR-0038, and ADR-0039), **19
curated recipes** (**17 `released` at `1.0.0`** + **2 `experimental` at
`0.1.0`**), **48 zero-host-import streaming WebAssembly modules** (`45`
`moonwater-stream-v1` + `3` variadic `moonwater-stream-v2`), **123
machine-checked Lean 4 specification theorems** covering `58/58` catalog tools
(`0` `sorry`, `0` custom axioms), and continuous live-incumbent differential
verification across `10` pinned community reference tools. Every tool and recipe
retains `scientificValidation: "not-provided"` (zero clinical weights shipped).

### Added

- **Goal 4 (`1.0.0` Graduation & Continuous Verification — ADR-0031, ADR-0032, ADR-0034, ADR-0035):**
  - Graduated `moonwater.bam-cat`, `moonwater.bam-index`, and `recipes/bam-cat-and-index.json` to **`1.0.0` (`released`)** with `>= 100 MiB` benchmark evidence (`44/44` baseline tools & `17/17` baseline recipes frozen at `1.0.0`).
  - Extracted shared pure-Rust `moonwater-bgzf` crate (**ADR-0031**) and expanded live incumbent differential verification (`validation/*/verify_reference.py`), multi-seed randomized differential fuzzing (`validation/differential/fuzz_differential.py`), equivariance/invariance suites, and scheduled CI verification (`.github/workflows/differential-verification.yml`).
- **Goal 5 Wave A (Indexing & Interval/VCF Glue — ADR-0033):**
  - Shipped `moonwater.bed-subtract@0.1.0`, `moonwater.fasta-index@0.1.0`, `moonwater.tabix-index@0.1.0`, `moonwater.vcf-concat@0.1.0`, and `moonwater.vcf-query@0.1.0` with `-wasm` streaming targets and live `bedtools`/`samtools`/`tabix`/`bcftools` reference oracles.
- **Goal 5 Wave B (Real-Time Long-Read & Phasing QC — ADR-0036):**
  - Shipped `moonwater.bam-time-slice@0.1.0`, `moonwater.bam-longread-qc@0.1.0`, and `moonwater.vcf-phase-stats@0.1.0` with `-wasm` streaming targets, live `samtools`/`bcftools` oracles, and audited Nextflow (`nf-core` DSL2), Snakemake 8+, and WDL 1.0 workflow modules (`examples/workflows/`).
- **Goal 5 Wave C (External-Spill Alignment Sort & Merge — ADR-0038):**
  - Shipped `moonwater.bam-merge@0.1.0` (deterministic k-way coordinate/queryname BAM merge with `strnum_cmp` natural order, fail-closed monotonicity checks, and multi-pass contiguous-group merge trees) and bounded-spill `moonwater.bam-sort@0.1.0` (RAII `FsSpillStore` on native + zero-host-import browser OPFS spill-sort / demand-paged merge ABI in `moonwater-wasm-abi` and `@moonwater/wasm`'s `runOpfsBamSort` / `runOpfsBamMerge`), verified bit-for-bit invariant across spill budgets, fan-in, threads, and native/WASM targets and cross-validated against live `samtools 1.19.2`.
- **Goal 6 Phases 6.1–6.2 (Zero-Upload Edge Oncology Workbench & Additive BYOW Inference — ADR-0037, ADR-0039):**
  - Shipped `moonwater.mod-pileup-to-features@0.1.0`, `moonwater.bam-bin-counts@0.1.0`, `moonwater.linear-infer@0.1.0` (masked linear/logistic/softmax + Lawson–Hanson active-set NNLS deconvolution + `examples/byow-linear-export/`), and `moonwater.tree-infer@0.1.0` (zero-dependency frozen axis-aligned GBDT / random-forest evaluator supporting `.safetensors` + canonical JSON, `le`/`lt`/`per_node` splits, `default_left` missing routing, scalar/vector leaves, all 5 non-error abstention gates, and `examples/byow-tree-export/`).
  - Extended Phase E single-pass BAM fan-out fusion (`moonwater compile-recipe`), shipped 2 curated `0.1.0` experimental recipes (`recipes/longread-oncology-methylation-byow.json`, `recipes/shallow-wgs-cfdna-preflight.json`), added the 5-case Biological Null-Control Gauntlet (`validation/null-controls/run_null_controls.py`) and 10-parameter `0.5× / 2.0×` Constant-Sensitivity Ledger (`docs/constant-sensitivity-ledger.md`), and expanded Lean 4 formal verification to **123 theorems** (`ExternalSortMerge.lean` & `TreeInference.lean`).

## [1.7.0] — 2026-12-26

Consolidated **`v1.7.0`** release (**ADR-0024** – **ADR-0030**), shipping **44
microtools across 9 domains** (**42 `released` frozen at `1.0.0`** under
ADR-0015, ADR-0023, and ADR-0024 Gate 6 sign-off + **2 `experimental` at
`0.1.0`** under ADR-0026: `moonwater.bam-cat` and `moonwater.bam-index`) and
**17 curated recipes** (**16 `released` at `1.0.0`** +
`bam-cat-and-index@0.1.0`), with **34 zero-host-import streaming WebAssembly
modules** (`moonwater-stream-v1` + variadic `moonwater-stream-v2`). Adds
default-on Phase E recipe fusion (`moonwater compile-recipe`), compiled browser
WASM (`moonwater-stream-v1` + `abi-v2`), crash-resumable opt-in OPFS `StageCut`
+ disk-sink Recipe Runner with route code-splitting, an embedded `2,889 B`
zero-import WASM SHA-256 helper (`crates/sha256-wasm`), the evidence-bound home
page & design system (`docs/design-system.md`), Goal 1 `>= 100 MiB`
reference-paired benchmarks (`benchmarks/results/v1.7.0-large.md`), the
zero-third-party composite GitHub Action (`action.yml`), offline MCP client
templates (`examples/mcp/`), the pure-Python BYOW MLP `.safetensors` exporter
(`examples/byow-mlp-export/`), Constitution `v0.9`, and byte-identical native
and WASM hot-path speedups across text parsers, BCF codecs, `bed-map`, and
`mlp-infer`. Retains **40 Lean 4 theorems** (zero `sorry`), **0 new external
dependencies**, **0 third-party GitHub Actions in `action.yml`**,
`#![forbid(unsafe_code)]`, **0 browser WASM host imports**, **0 network
capability**, and `scientificValidation: "not-provided"` everywhere.

### Added
- **Architecture Decision Records (`ADR-0024` – `ADR-0030`, published on `/about/decisions`):**
  - `docs/decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md` (**Accepted**): full-catalog `1.0.0` freeze across the 42 baseline microtools and 16 curated recipes, compiled browser WASM, OPFS `StageCut` + disk-sink Recipe Runner, composite GitHub Action, and offline MCP templates.
  - `docs/decisions/0025-phase-e-bioinformatics-fusion-compiler.md` (**Accepted**): default-on Phase E.1–E.4 fusion in `moonwater compile-recipe` (`BamFanout`, `SeqFilterFanout`, `VcfPipeline`) across native, `wasm32-wasip1`, and browser streaming `CompiledRecipeStream` (`--no-fuse` opt-out), beating `samtools`+`bedtools`+`bcftools` by `2.45×–14.89×` on `>= 100 MB` workloads (`benchmarks/results/v1.7.0-phase-e-large-fusion.md`).
  - `docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md` (**Accepted**): additive variadic streaming ABI (`moonwater-stream-v2`), named binary recipe outputs, zero-recompression `moonwater.bam-cat@0.1.0`, single-pass streaming `.bai`/`.csi` indexer `moonwater.bam-index@0.1.0`, and `recipes/bam-cat-and-index.json` (bringing catalog totals to **44 microtools** — 42 `released` at `1.0.0`, 2 `experimental` at `0.1.0` — and **17 recipes**, with **34 streaming WASM modules**).
  - `docs/decisions/0027-lazy-bam-record-view-spike.md` (**Accepted**): empirical `#135` decision dropping Tier 2 deferred BAM verification and retaining Tier 1 synchronous zero-copy `BamRecordView` as an optional follow-up.
  - `docs/decisions/0028-host-profiling-and-non-core-dependencies.md` (**Accepted**): pre-approved host profiling & reference oracle tools (`perf`, `valgrind`, `samtools`, `bcftools`, `bedtools`, `seqkit`, `bgzip`, etc.) while keeping shipped scientific-core crates strictly zero-dependency.
  - `docs/decisions/0029-bgzf-default-compression-level-policy.md` (**Accepted — Issue #139 Option 1**): keeps `1.0.0` default BGZF `compressionLevel = 6` frozen (zero SemVer or receipt churn), documents opt-in `--compression-level 1` for BAM (`~3×` faster 1T, `+2.4–2.6%` size) and `--compression-level 3` for BCF (`~1.6×` faster 1T, `+5.1%` size), and directs ongoing speedups to strictly byte-identical non-DEFLATE hot paths.
  - `docs/decisions/0030-standalone-wasm-sha256-helper.md` (**Accepted — Issue #141 Option B**): new zero-dependency, zero-host-import `crates/sha256-wasm` (`2,889 B` raw `.wasm`, `<= 4 KiB` browser sync-compile limit) embedded directly inside `@moonwater/wasm` (`packages/moonwater-wasm/src/sha256Wasm.ts`, re-exported by `web/src/workbench/sha256.ts`), accelerating `IncrementalSha256` (`121 MiB/s`, `1.63×–2.08×` faster than pure TS) with automatic pure-TS fallback and zero ABI or catalog churn.
- **Compiled browser WASM (`moonwater-stream-v1` + `abi-v2`):** compiled recipes support streaming zero-host-import browser WASM emission targeting `moonwater-stream-v1` + `moonwater-abi-v2` alongside native and WASI targets.
- **OPFS `StageCut` & disk-sink Recipe Runner + evidence-bound home page & design system:** browser Recipe Runner integrates opt-in, crash-resumable OPFS `StageCut` checkpoints and streaming output-to-disk sinks alongside route-level code-splitting, the `/` home page (`web/src/pages/HomePage.tsx`), and the shared design system (`docs/design-system.md`).
- **Composite GitHub Action (`action.yml`) & offline MCP quickstart templates (`examples/mcp/`):**
  - Root **`action.yml`** (`uses: gmAnthony/Moonwater@v1.7.0`, `runs.using: "composite"`, **zero third-party GitHub Actions**) wrapping `scripts/packaging/install.{sh,ps1}` with fail-closed `SHA256SUMS.txt` verification and optional `doctor`, `check-recipe`, `verify-receipt`, and `run` steps (outputs: `version`, `binary-path`, `doctor-json`), validated by `scripts/ci/test-action.py`.
  - Offline, read-only-by-default MCP templates under **`examples/mcp/`** (`claude_desktop_config.json`, `cursor_mcp.json`, `vscode_mcp.json`, `gemini_settings.json`, `README.md`) defaulting to `--root` + `--read-only` + `--max-inline-bytes 262144`, paired with pure-stdlib live stdio validator **`examples/mcp/test_mcp_configs.py`** (both self-tests wired into `.github/workflows/ci.yml`).
- **BYOW MLP exporter & parity verifier (`examples/byow-mlp-export/`):** zero-dependency pure-Python HuggingFace `.safetensors` + `schema.moonwater.mlp-infer.v1` exporter for PyTorch `nn.Sequential` and scikit-learn `Pipeline([StandardScaler, MLPClassifier])` (mapping `StandardScaler` onto a leading `batch_norm` layer) with live CLI numerical parity verification (`test_export_mlp.py`).
- **Cohort, compiled-recipe, and Goal 1 `>= 100 MiB` benchmark infrastructure (`#134`, `#135`, `#137`, `#139`):** recorded `quick`, `standard`, and `--preset large` (`>= 100 MiB` BAM, VCF, BCF, FASTQ, FASTQ.gz, and sorted BED4 corpora vs live `samtools 1.19.2`, `bcftools 1.19`, `bedtools v2.31.1`, `seqkit v2.3.0`, `bgzip 1.19`, `gzip 1.12`) reports under `benchmarks/results/`, BYO multi-GB benchmarker (`benchmarks/run_byo_large_bench.py`), and BGZF level `0..=6` sweep (`benchmarks/run_bgzf_level_sweep.py`).

### Changed
- **Final baseline `0.1.0 → 1.0.0` contract graduation (ADR-0024, explicit Gate 6 maintainer sign-off):**
  - Promoted **`moonwater.mlp-infer`** (plus `crates/mlp-infer-wasm` and manifest) and both Nanopore recipes (**`nanopore-intraoperative-methylation-step`**, **`nanopore-methylation-to-mlp-infer`**) from `0.1.0` (`experimental`) to **`1.0.0` (`maturity: "released"`)** — freezing all 42 baseline microtools and 16 curated recipes at `1.0.0` before ADR-0026 added the 2 `0.1.0` ONT BAM tools and 1 recipe. Zero clinical model weights shipped; `scientificValidation` remains `"not-provided"`.
- **Constitution `v0.9` & Agentic Development Guide `v0.3`:** removed volatile catalog counts and release numbers from `CONSTITUTION.md` so it changes only when governing policy changes, and codified in Article 12 that every new public component carries an ADR or rationale document under `docs/decisions/`.
- **Adaptive `--threads <N|auto>` default on native CLIs (ADR-0006 Amendment, 2026-12-20):** `moonwater` (`run`, shortcuts, `run-recipe`, `verify-receipt`, `slice`), compiled native recipe CLIs, all 20 thread-capable standalone CLIs (including `moonwater.mlp-infer`), and the Python SDK (`ExecLimits.threads: int | Literal["auto"] | None`) accept `auto` and default to `auto` on native (128 KiB small-file bypass; `1` on `wasm32`; Rust library `Limits::default().threads == 1` unchanged).
- **Byte-identical parser, codec, interval, inference, and WASM speedups (0 new external crates, `#![forbid(unsafe_code)]` scientific core):**
  - Switched native and WASM release builds (`scripts/ci/rust.sh`, `compile-recipe`, oracle scripts) to `opt-level = 3` (`1.18×–1.79×` faster WASM, smaller total raw `.wasm` footprint) and removed redundant StageCut JS SHA-256 passes.
  - Reused `flate2::{Compress, Decompress}` states across BGZF blocks in `bamio`, `bgzf-compress`, and `bcfio`; eliminated per-record allocations via `BcfCodecScratch`, `encode_record_into`, and stack-array VCF column splitting; added bounded parallel record loops for `vcf-to-bcf`, `bcf-to-vcf`, and `bam-redact` with `1T == NT == auto` bit-for-bit identity and earliest-error precedence.
  - Safe SWAR/SIMD-friendly newline & delimiter scanning + zero-copy FASTQ/chunk-parallel stats across `vcfio`, `seqio`, `seq-stats`, `seq-qual`, `seq-filter`, `bedio`, and `gffio` (`2.8×–5.0×` native FASTQ speedup; `2.5×` WASM).
  - Byte-identical `bcfio` / `bcf-to-vcf` decoding & formatting optimization (256-entry direct-mapped `f32` cache, 2-digit integer formatter, diploid `INT8` GT fast path, single-pass `FORMAT` header emission, zero-memset `BcfReader` fast path, and 256 KiB batched byte output): `1.58×` faster at 1T (beating `bcftools view -O v` at both 1T and 4T) with bit-for-bit identical output.
  - Byte-identical `vcf-to-bcf` 1T codec optimization (`2.44×` faster non-DEFLATE work, `-32.1%` 1T core time).
  - Byte-identical `bed-map` target-indexed native streaming engine + single-pass `ExactDecimal` fast path + cached chrom-ID lookup: cut `102 MiB` (4.2M-interval BED4) peak RSS from `257.8 MiB` to `10.2 MiB` (`25×` lower) and latency from `1,257 ms` to `790 ms` (`1.41×` faster than `bedtools map`, flipping all 5 large-scale BED tools to wins over `bedtools v2.31.1`) while shrinking `moonwater_bed_map_wasm.wasm` by `16.7 KiB`.
  - Byte-identical `mlp-infer` compact `F32` linear weight storage (`2×` lower weight RAM in native & WASM while accumulating strictly in left-to-right `f64`), precomputed `BatchNorm` denominators, per-sample `ForwardScratch` + zero-copy line scanning, and additive deterministic `--threads <N|auto>` across native multi-sample TSV batches and multi-submodel ensembles (`196.3 ms` → `155.3 ms` at 4T on 5k-sample TSV, bit-identical output).
- **Roadmap restructured as goals; work tracked in GitHub Issues:** `docs/roadmap.md` and `/about/roadmap` (`web/src/pages/roadmapTracks.ts`) track the North Star, scope tiers, anti-drift gates, evidence ladder, non-goals, and Goals 1–3 mapped to GitHub Milestones 1–3.
- **Distribution & documentation bump (`1.7.0`):** bumped `crates/cli/Cargo.toml`, `python/pyproject.toml`, `python/moonwater/__init__.py`, `packages/moonwater-wasm/package.json`, `action.yml`, `scripts/seal-catalog.mjs`, `examples/workflows/**`, package READMEs, `README.md`, `skills/moonwater/SKILL.md`, `docs/roadmap.md`, `docs/for-agents.md`, `docs/distribution.md`, and `docs/ecosystem-comparison.md`. Audited `.github/workflows/{release,publish-python,publish-npm,publish-oci}.yml` (all dynamically resolve versions with zero stale pins).

### Fixed
- Corrected `crates/bcfio` `is_limit()` classification so resource-limit errors preserve their contract exit-code boundary rather than collapsing into generic I/O errors.
- Streamed `--decompress gzip` in `O(1)` RAM in `moonwater` CLI and fixed BGZF `BC` subfield struct packing in `benchmarks/run_v170_cohort_bench.py`.

## [1.6.0] — 2026-12-20

Consolidated release bringing together the **Track 1** `v1.4.0` distribution &
zero-upload browser UX foundation (**ADR-0020**, **ADR-0021**), the **Track 2**
`v1.5.0` Tier A `0.1.0 → 1.0.0` contract graduation (**ADR-0023**), the
**Track 3** `v1.5.0` workflow & clinical-governance drop-in packs (**ADR-0021**),
and the **Track 4** `v1.6+` local compiled recipes, offline MCP server, and
agent protocol benchmark (**ADR-0022**), plus `v1.6.0` polish. Freezes **41 of
42 microtools** and **14 of 16 curated recipes** at **`1.0.0` (`maturity:
"released"`)** under Constitution Article 12 SemVer guarantees, while keeping
Tier B `moonwater.mlp-infer@0.1.0` and its 2 Nanopore MLP recipes
(`nanopore-intraoperative-methylation-step`, whose `mod-pileup-merge` step pin
advances to `1.0.0`, and `nanopore-methylation-to-mlp-infer`) at **`0.1.0`
(`maturity: "experimental"`)**. Retains **32 `moonwater-stream-v1` WASM
modules** (`0` host imports), **40 Lean 4 theorems** (zero `sorry`), **0 new
external dependencies**, the post-`v1.3.0` new-tool freeze (**42 microtools**
total), `#![forbid(unsafe_code)]`, **0 network capability**, and
`scientificValidation: "not-provided"` everywhere.

### Added
- **Architecture Decision Records:** `docs/decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md` and `docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md` (published on `/about/decisions`).
- **Track 4 — Local compiled recipes, offline MCP stdio server & protocol benchmark (ADR-0022, 0 new microtools, 0 new external crates):**
  - **`moonwater compile-recipe` (Constitution Article 13 Phase D):** validates version-pinned `recipe.json` manifests and emits an inspectable standalone Cargo workspace + `COMPILED_RECIPE_MANIFEST.json` (`native`, `wasm32-unknown-unknown`, `wasm32-wasip1`; `--emit-only`, `--offline` default, `--verify-input`/`--verify-input-port`, diagnostic `--inspect-intermediates <DIR>`). Explicitly distinguishes intra-wave `StreamEdge` bounded-pipe streaming from `StageCut` buffers (no claim of universal zero-overhead fusion). Pure-`std` recipes compile 100% air-gapped with 0 external crates; ADR-0004 `flate2`-backed recipes require only the 6 pre-approved pure-Rust crates in local cache.
  - **`ExtFanoutGroup` compiled external-input fan-out streaming:** compiled recipes generated by `moonwater compile-recipe` stream shared external input ports concurrently across multiple consumer steps via `ExtFanoutGroup` bounded pipes rather than redundant full-file re-reads.
  - **Zero-dependency offline MCP stdio server (`moonwater mcp`):** `#![forbid(unsafe_code)]`, strictly offline JSON-RPC 2.0 server supporting newline-delimited and `Content-Length:` framing with `--root <DIR>` sandboxing, `--read-only`, and `--max-inline-bytes <BYTES>`, exposing **4 resources** (`moonwater://catalog/tools`, `moonwater://catalog/recipes`, `moonwater://catalog/tool/<id>`, `moonwater://recipes/<id-or-slug>`) and **10 tools** (`moonwater_doctor`, `moonwater_list_tools`, `moonwater_describe_tool`, `moonwater_check_recipe`, `moonwater_run_tool`, `moonwater_run_recipe`, `moonwater_verify_receipt`, `moonwater_redact_reproducer`, `moonwater_vendor_tool`, `moonwater_compile_recipe`).
  - **12-task deterministic MCP protocol & policy benchmark (`benchmarks/agent_eval/run_agent_benchmark.py`):** stdlib Python harness covering pipeline assembly & port typing, 5 silent-bug detections vs. a naive shell baseline, PHI-safe error recovery & scrubbing, and receipt tamper detection & compiled-recipe equivalence (explicitly **not** an LLM reasoning benchmark or clinical validation).
- **Visual Recipe Composer `compile-recipe` export:** exports validated recipes directly with copy-pasteable `moonwater compile-recipe` commands from the browser composer (`/recipes/composer`).
- **`wasm32-wasip1` WASI hub parity test & release workflow smoke checks:** adds cross-target WASI parity coverage alongside release workflow smoke checks.

### Changed
- **Track 2 — Tier A `0.1.0 → 1.0.0` contract graduation (ADR-0023, explicit Gate 6 maintainer sign-off):**
  - Promoted **9 Tier A microtools** (plus matching `*-wasm` crates, provenance headers, manifests, CLI registry/vendor tables, and internal shared codec `crates/bcfio` `1.0.0`) from `0.1.0` (`experimental`) to **`1.0.0` (`released`)**: `allele-concordance`, `bam-chimeric`, `bam-filter`, `bam-redact`, `bam-umi-stats`, `bcf-to-vcf`, `bed-liftover`, `mod-pileup-merge`, and `vcf-to-bcf`.
  - Promoted **2 Tier A curated recipes** from `0.1.0` (`experimental`) to **`1.0.0` (`released`)**: `rna-chimeric-fusion-candidates` (`bam-chimeric@1.0.0`) and `somatic-panel-tumor-normal-qc` (`allele-concordance@1.0.0`).
  - Updated `nanopore-intraoperative-methylation-step@0.1.0` to pin `moonwater.mod-pileup-merge@1.0.0` while keeping the recipe and `nanopore-methylation-to-mlp-infer@0.1.0` at `0.1.0` (`experimental`) alongside Tier B `moonwater.mlp-infer@0.1.0`.
  - Closed Gate 1/4/5/6 readiness tracking in `docs/v150-graduation-readiness.md`, running live differential verification against installed reference binaries **`samtools 1.19.2`** (`htslib 1.19`), **`bcftools 1.19`** (`htslib 1.19`), **`bedtools v2.31.1`**, **`seqkit v2.3.0`**, and **`tabix (htslib) 1.19`** (UCSC `liftOver` is not installed on the verification host; exact pass/skip counts are recorded in `docs/v150-graduation-readiness.md` and the PR evidence report).
- **Track 1 — PyPI maturity promotion & distribution version bump (`1.6.0`):**
  - Promoted PyPI Trove classifier from `Development Status :: 4 - Beta` to **`Development Status :: 5 - Production/Stable`** (`python/pyproject.toml`).
  - Bumped `moonwater` CLI (`crates/cli/Cargo.toml`), `python/moonwater`, `@moonwater/wasm`, OCI tags (`ghcr.io/gmanthony/moonwater:1.6.0` and `:1.6.0-workflow`), catalog snapshot (`v1.6.0`), `CONSTITUTION.md` (`v0.7`), `README.md`, `skills/moonwater/SKILL.md`, `docs/roadmap.md`, `docs/for-agents.md`, `docs/distribution.md`, and `docs/ecosystem-comparison.md`.
- Note: Track 1 (`ADR-0020` / `ADR-0021` install, CLI ergonomics, and disk-sink UX) and Track 3 (`ADR-0021` Nextflow/Snakemake/WDL Pre-Flight QC subworkflows and AMP/CAP/ISO 20397-2 IQ/OQ/PQ report templates) were first introduced under `1.4.0` below and are consolidated into the `1.6.0` release line.

## [1.4.0] — 2026-12-20

Consolidates the `v1.3.0-dev` clinical/cohort plumbing and LMIC memory-hardening
waves (**ADR-0019**, **ADR-0020**) together with the `v1.4.0` zero-friction
installation, CLI ergonomics, and browser workbench UX wave (**ADR-0021**) into
the official **`1.4.0`** release (alongside the `v1.5.0` Pre-Flight QC workflow
subworkflows, AMP/CAP/ISO 20397-2 IQ/OQ/PQ report templates, and preparation for
the upcoming Track 2 real-data burn-in and `0.1.0 → 1.0.0` graduation audit
harness). Brings the catalog to **42 microtools** (**32 `released` Tier A tools
frozen at `1.0.0`** + **10 `experimental` tools at `0.1.0`**), **32
`moonwater-stream-v1` WASM modules** (`0` host imports), **16 curated recipes**
(**12 `released` at `1.0.0`** + **4 `experimental` at `0.1.0`**), **121 passing
golden evidence records**, **40 Lean 4 theorems** (zero `sorry`), and **0 new
external dependencies** across Rust, Python, and `@moonwater/wasm`. Every tool
and recipe retains `scientificValidation: "not-provided"`.

### Added
- **Architecture Decision Records:** `docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md`, `docs/decisions/0020-streaming-memory-hardening-and-opfs-sinks.md`, and `docs/decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md` (published on `/about/decisions`).
- **Clinical & cohort plumbing primitives (ADR-0019, 0 new external crates):**
  - **`moonwater.bed-liftover@0.1.0`** (`experimental`, `intervals`, `0` external deps): streaming 2-input (`chains`, `intervals`) UCSC `.chain` coordinate liftover with exact `u128` base-10 `minMatch`, BED6 strand flipping on minus destination chains, and explicit `unmappedPolicy`/`multipleMatchPolicy`/`chromMismatchPolicy` guardrails (`moonwater-abi-v2` + `moonwater-stream-v1`).
  - **Additive UMI extraction in `moonwater.seq-trim@1.0.0`:** opt-in `umiLength`, `umiSkip`, `umiReadEnd`, and `umiHeaderSeparator` (default `umiLength: 0` disabled, preserving frozen `1.0.0` behavior byte-for-byte).
  - **`moonwater.bam-umi-stats@0.1.0`** (`experimental`, `alignments`, reuses `moonwater-bamio`): streaming SAMv1 BAM UMI (`RX`/`MI`) family-size histogram, duplication fraction, and duplex QC summary (`moonwater-abi-v1` + `moonwater-stream-v1`, `--threads <N>`).
  - **Pure-Rust GA4GH BCFv2.2 codec (`moonwater-bcfio`, `moonwater.bcf-to-vcf@0.1.0`, `moonwater.vcf-to-bcf@0.1.0`, `experimental`, `variants`):** streaming binary BCFv2.2 ↔ plain-text VCF 4.x encoder/decoder reusing ADR-0004 pure-Rust `flate2` with `bcftools`-compatible IDX dictionaries, `moonwater-stream-v1`, and deterministic parallel BGZF (`--threads <N>`).
  - **Opt-in SV/BND interval & breakdown semantics:** additive `useSvEnd: false` (default) in `moonwater.vcf-bed-intersect@1.0.0` for symbolic `INFO/END` spans and `BND` mate coordinates, and additive `includeSvBreakdown: false` (default; CLI shortcut `--include-sv-breakdown`) in `moonwater.vcf-stats@1.0.0`.
- **LMIC browser-scale memory hardening & OPFS sinks (ADR-0020, 0 new external crates):**
  - **Exact hybrid length histogram in `moonwater.seq-stats@1.0.0`:** replaced the `O(R)` length vector with a lazy dense array (`<= 65,536` entries) plus sparse `BTreeMap<u64, u64>` tail, computing exact `u128` N50/L50 without sorting while preserving `1T == NT` and exact `1.0.0` JSON output.
  - **Opt-in sorted streaming in `moonwater.vcf-concordance@1.0.0`:** added `assumeSorted: false` (default) two-cursor merge-join with fail-closed `unsorted_input` rejection (`exit 2`), plus `moonwater-stream-v1` (`["truth","query"]`).
  - **GRCh38-scale `.fai`-sliced WASM execution (29 → 32 streaming WASMs):** added `moonwater-stream-v1` to `vcf-normalize` (`["reference","variants"]`) and `bed-nuc` (`["reference","intervals"]`), plus zero-dependency `runIndexedVcfNormalize` and `runIndexedBedNuc` in `@moonwater/wasm`.
  - **Streaming output sinks & opt-in OPFS `StageCut` checkpointing in `@moonwater/wasm`:** exported `StreamOutputSink`, `StageCutStore`, `createWritableStreamSink`, `createOpfsFileSink`, `createSyncAccessSource`, `createOpfsStageStore` (SHA-256-verified sidecars, opt-in only), and `createMemoryStageStore`; wired `outputSink`, `stageStore`, and `resumeFromCheckpoints` into `runMoonwaterTool` and `runMoonwaterRecipe`.
- **Zero-friction install, CLI ergonomics & workbench UX (ADR-0021, 0 new external deps):**
  - **4-target release matrix & checksum-verifying installers:** expanded releases and LMIC air-gapped offline bundles to `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`, and `x86_64-pc-windows-msvc` (`.zip` + `verify-offline.ps1`); added zero-telemetry fail-closed `scripts/packaging/install.sh` and `scripts/packaging/install.ps1`; extended `render-homebrew.py` with Linux `arm64` and secret-gated `gmAnthony/homebrew-tap` sync.
  - **Self-contained Python wheels & `Moonwater.doctor()`:** added stdlib `scripts/packaging/build-python-wheel.py`, `[project.scripts] moonwater`, static zero-glibc musl Linux wheel hardening (`manylinux_2_28_*.musllinux_1_2_*` alongside `macosx_11_0_arm64` and `win_amd64` + pure-Python `sdist`), and `Moonwater.doctor()` in `python/moonwater`.
  - **Human-friendly CLI ergonomics:** added `moonwater --version` / `-V` / `version`, offline privacy-safe `moonwater doctor [--json]` (catalog registry, NIST FIPS 180-4 SHA-256 vectors, in-memory `seq-stats` receipt round-trip), `--echo-config`, single trailing positional `[FILE]` on `moonwater run`, and 6 explicit zero-guessing single-file shortcuts (`seq-stats --format`, `bam-stats`, `vcf-stats`, `bed-stats`, `gff-stats --format`, `seq-detect`).
  - **`moonwater.dev` streaming disk sinks, CLI snippets & QC summary cards:** wired transferable ACK-paced `Stream output to disk` (`window.showSaveFilePicker`), live POSIX-escaped `<CliCommandSnippet />`, and printable contract-only `<QcSummaryCard />` components (`scientificValidation: "not-provided"`).
- **Pre-Flight QC subworkflows, IQ/OQ templates & `v1.5.0` burn-in / graduation readiness suite:** added drop-in Nextflow DSL2, Snakemake, and WDL 1.1 Pre-Flight QC subworkflows (`examples/workflows/`), enhanced `validation/tier2b/run_conformance.py --report-md` with the 42-tool / 16-recipe AMP/CAP/ISO 20397-2 IQ/OQ/PQ traceability matrix, added `validation/differential/{run_v150_cohort_burnin.py,run_v150_graduation_audit.py}` (+ `public_corpus.json` cohort entries), added Rust `SplitMix64` adversarial fuzzing & PHI-safety audit `crates/cli/tests/adversarial_v150_experimental.rs`, and generated `docs/v150-graduation-readiness.md` (Gate 6 remains `AWAITING_MAINTAINER_APPROVAL`).

### Fixed
- **PHI-safe error diagnostics in `moonwater-bcfio` and `moonwater-vcf-to-bcf` (ADR-0010 / Constitution Article 3):** Track 2C adversarial fuzzing (`crates/cli/tests/adversarial_v150_experimental.rs`) caught raw header `ID` and VCF `POS` echoing (plus sibling raw-token interpolation sites in `crates/bcfio/src/{error,header,codec}.rs` and `crates/vcf-to-bcf/src/lib.rs`). All raw input tokens were removed from error messages in favor of 1-based line/record/field indices without changing scientific outputs or goldens.

### Changed
- **Distribution release bump (`1.4.0`):** Bumped `moonwater` CLI, `python/moonwater`, `@moonwater/wasm`, `MOONWATER_VERSION`, OCI tags (`ghcr.io/gmanthony/moonwater:1.4.0` and `:1.4.0-workflow`), receipt test/E2E pins, and official `web/public/catalog/` snapshot (`v1.4.0`) while keeping all 32 Tier A tools and 12 Tier A recipes frozen at **`1.0.0` (`maturity: "released"`)** (`10` tools and `4` recipes at `0.1.0` `experimental`, `scientificValidation: "not-provided"` everywhere).
- Synced `README.md`, `skills/moonwater/SKILL.md`, `docs/for-agents.md`, `docs/distribution.md`, `docs/ecosystem-comparison.md`, `packages/moonwater-wasm/README.md`, `examples/oncology-preflight-portal/`, and `web/src/pages/AboutPages.tsx` (`121 passing goldens`, pluralized `experimental microtools`).

## [1.2.0] — 2026-12-16

Ships **ADR-0017** (all five pillars: browser-edge streaming completeness,
pure-Rust BGZF BAM writing & alignment transforms, real-world ugly-data
hardening, deterministic parallel BGZF & `seq-trim` sequencing chemistry, and
pure-Rust `.fai`/`.bai`/`.tbi`/`.csi` random-access indexing) and **ADR-0018**
(all three Oncology Track phases: real-time intraoperative Nanopore methylation
accumulation & calibrated classifier abstention, deterministic `SA:Z:` chimeric
gene-fusion/ITD extraction, and targeted somatic panel / FFPE QC hardening),
bringing the catalog to **38 microtools** (**32 `released` Tier A tools frozen
at `1.0.0`** + **6 `experimental` tools at `0.1.0`**, **25 streaming
`moonwater-stream-v1` WASM modules**) and **16 curated recipes** (**12
`released` at `1.0.0`** + **4 `experimental` at `0.1.0`**) with **zero new
external dependencies** in `Cargo.lock`, Python, or `@moonwater/wasm`. Every
tool and recipe retains `scientificValidation: "not-provided"`.

### Added
- **Architecture Decision Records:** `docs/decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md` and `docs/decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md` (published on `/about/decisions`).
- **Signed multi-arch OCI containers & drop-in workflow modules (`Dockerfile`, `.github/workflows/publish-oci.yml`, `examples/workflows/`):** Multi-arch (`linux/amd64`, `linux/arm64`) `FROM scratch` (`ghcr.io/gmanthony/moonwater:1.2.0`, UID `65532`, zero shell) and workflow (`ghcr.io/gmanthony/moonwater:1.2.0-workflow`) OCI images with SLSA build-provenance attestations, plus verified Nextflow DSL2, Snakemake 8+, and WDL 1.1 starter modules.
- **Public discoverability, Ecosystem Comparison & Real-World Ugly-Data Gauntlet:** Surfaced GitHub repository, Releases, CI, Lean 4 proof sources, shared format crates, npm, and PyPI links across `moonwater.dev` and `/llms.txt`; published `docs/ecosystem-comparison.md` (`biowasm`/`Aioli`, `noodles`, `htslib`); switched PyPI Trove status to `Development Status :: 4 - Beta`; and added the 28-case live differential Ugly-Data Gauntlet (`validation/differential/ugly_data_gauntlet.py`, `docs/ugly-data-gauntlet.md`).
- **Browser-edge streaming completeness & lockstep per-port `.gz`/BGZF (ADR-0017 Pillar 1):** Added `moonwater-stream-v1` to `moonwater.redact` and `moonwater.fastq-pair-check`, added true $O(1)$-RAM lockstep per-port `.gz`/BGZF streaming decompression in `@moonwater/wasm` and `moonwater.dev`, and added repeatable `--decompress-port <port>=gzip` with backwards-compatible ADR-0008 per-port receipts in `moonwater` CLI and `python/moonwater`.
- **Pure-Rust streaming BGZF BAM writer & alignment transforms (ADR-0017 Pillar 2):** Extended `moonwater-bamio` with `#![forbid(unsafe_code)]` streaming `BgzfWriter`/`BamWriter`, optional SAM header text retention, and zero-copy `AuxRawIter`; shipped **`moonwater.bam-redact@0.1.0`** (`experimental`, $O(1)$-RAM BAM `@RG`/`@PG`/`@CO`/`QNAME`/`SEQ`/tag scrubber preserving mate linkage) and **`moonwater.bam-filter@0.1.0`** (`experimental`, flags/MAPQ/length/regions/tags differentially verified vs. `samtools view`).
- **Oncology Phase 1 — Real-time intraoperative Nanopore methylation loop (ADR-0018):** Shipped **`moonwater.mod-pileup-merge@0.1.0`** (`experimental`, 0 external deps, exact commutative monoid merger for 8-column `bam-mod-pileup` count tables), extended **`moonwater.mlp-infer@0.1.0`** with additive `featureEncoding: "bipolar_threshold"`, calibrated softmax `temperature`, multi-submodel `ensembleModels`, and explicit abstention gates (`minCoveredFeatures`, `minConfidence`, `minMargin`), and added `recipes/nanopore-intraoperative-methylation-step.json` + `validation/oncology/benchmark_intraoperative_methylation.py`.
- **Oncology Phase 2 — Deterministic chimeric `SA:Z:` gene-fusion & ITD extractor (ADR-0018):** Shipped **`moonwater.bam-chimeric@0.1.0`** (`experimental`, strand-exact 5'→3' query projection, reverse-complement canonicalization, order-independent breakpoint clustering, 1-bp aligned anchor gene annotation, and `same_gene_itd` detection) and curated recipe `recipes/rna-chimeric-fusion-candidates.json` (`gff-to-bed` → `bam-chimeric`).
- **Oncology Phase 3 — Targeted somatic panel & FFPE hardening (ADR-0018):** Added additive strand-split counts (`includeStrandCounts`) to `moonwater.bam-allele-counts@1.0.0`, on-target read fraction & exon drop-out flags (`includePanelQc`, `dropoutDepth`) to `moonwater.bam-depth@1.0.0`, exact base-10 somatic `FORMAT/AF` & `FORMAT/AD` VAF/alt-read filtering to `moonwater.vcf-filter@1.0.0`, zero-dependency LOH-aware Tumor–Normal SNP fingerprinting **`moonwater.allele-concordance@0.1.0`** (`experimental`), and curated 4-step dual-sink recipe `recipes/somatic-panel-tumor-normal-qc.json`.
- **Deterministic parallel BGZF (`--threads <N>`) & `seq-trim` sequencing chemistry (ADR-0017 Pillar 4):** Added `#![forbid(unsafe_code)]`, 0-new-crate multi-threaded BGZF block inflation/deflation (`1T == NT` bit-for-bit) across `moonwater-bamio` (all 7 BAM tools) and `moonwater.bgzf-compress`, plus additive two-color **poly-G tail trimming** (`polyGMinLen`, `polyGMaxMismatches`) and pure-Rust `u64` **Myers bit-vector approximate 3' adapter matching** (`adapterMaxEdits`) in `moonwater.seq-trim@1.0.0`.
- **Pure-Rust `.fai`/`.bai`/`.tbi`/`.csi` random-access indexing & GRCh38-safe reference loading (ADR-0017 Pillar 5):** Added zero-dependency SAMtools `.fai` indexing (`moonwater-seqio::fai`, `moonwater faidx`) and `--reference-fai` bounded-RAM reference loading to `vcf-normalize` (~64 KiB window cache) and `bed-nuc` (256 KiB streaming); added pure-Rust SAMv1 `.bai`, Tabix `.tbi`, and CSIv1 `.csi` readers + BGZF region slicers (`moonwater-bamio::index`, `moonwater slice`, Python `faidx()`/`slice_region()`); added zero-dependency `Blob.slice()` random-access slicers (`parseFaiIndex`, `sliceFastaBlob`, `parseBaiIndex`/`parseTbiIndex`/`parseCsiIndex`/`parseGenomicIndex`, `sliceIndexedBamBlob`, `sliceIndexedTabixBlob`) to `@moonwater/wasm`; and verified live against `samtools 1.19.2` and `tabix 1.19` (`specs/types/genomic-index-v1.md`, `validation/indexing/verify_reference.py`).

### Changed
- **Distribution release bump (`1.2.0`):** Bumped `moonwater` CLI, `python/moonwater`, `@moonwater/wasm`, `MOONWATER_VERSION`, workflow starter OCI pins (`1.2.0-workflow`), and official `web/public/catalog/` snapshot (`v1.2.0`) while keeping all 32 Tier A tools and 12 Tier A recipes frozen at **`1.0.0` (`maturity: "released"`)** (`6` new/Tier-B tools and `4` recipes at `0.1.0` `experimental`, `scientificValidation: "not-provided"` everywhere).

## [1.1.0] — 2026-12-14

Ships **ADR-0016** — placement-aware recipe execution, declarative per-tool
`dataFlow` contract profiles, WASM scratch-buffer reuse & lockstep wave
streaming, and interactive visual data-flow simulation while preserving all
frozen `1.0.0` Tier A microtool and curated recipe contracts bit-for-bit. Zero
new external dependencies in Rust, Python, or `@moonwater/wasm`.

### Added
- **Architecture Decision Record:** `docs/decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md` (published automatically on `/about/decisions`).
- **4 Lean 4 (`v4.36.0`) `WavePlan` formal specification theorems (`24` total):** Added `EdgeKind`, `WavePlan`, `ValidWavePlan`, `wavePlan_stageCut_ready`, `wavePlan_stream_no_fanin`, `wavePlan_no_cross_wave_cycle`, and `wavePlan_completes_all` in `formal/lean/Moonwater/RecipeDag.lean` & `VerifyAxioms.lean` (zero `sorry`, zero custom axioms).
- **Declarative `documentation.dataFlow` profiles across all 33 tools:** Sealed `memoryClass`, `inputPorts` roles (`stream-probe`, `lockstep-stream`, `materialize-index`, `materialize-all`), `emission`, `pipelineBreaker`, `volumeProfile`, `computeWeight`, and `hostGuidance` across all 33 `crates/*/moonwater-tool.json` manifests, `//! Data-flow:` headers in all 33 `crates/*/src/lib.rs` microtool sources, `moonwater list --json` / `moonwater describe --json`, catalog validation (`validateCatalog`), and the tool **Contract** UI tab.
- **Additive `@moonwater/wasm` streaming & wave APIs (`packages/moonwater-wasm/`):** Added `createMoonwaterStreamSession`, `tryCreateMoonwaterStreamSession`, and `planRecipeWaves`, plus lockstep multi-instance `moonwater-stream-v1` wave decomposition in `runMoonwaterRecipe` reusing linear-memory `portBuffers` & `chunkPtr` scratch across pushes.
- **Visual Recipe Composer & Recipe Detail data-flow overlays (`web/src/composer/dataFlowPlan.ts`, `ComposerCanvas.tsx`, `RecipeComposerPage.tsx`, `RecipePages.tsx`):** Added cycle-guarded static wave/edge classification (`W0`/`W1` badges, `stream`/`index`/`buffer` port role pills, solid lockstep stream vs. dashed `StageCut` wires, header `StageCut` fill bars), deterministic byte-packet simulator (`Simulate flow`, `Play`/`Pause`/`Step`/`Reset`, `prefers-reduced-motion` pause), explicit separation between `Simulated flow · structural preview` and `Live execution telemetry`, and read-only wave plans on recipe detail pages.

### Changed
- **Native placement-aware wave executor & buffer sizing (`crates/cli`):** Upgraded pipe/reader buffers to 256 KiB, added batched hashing in `SharedHashingBufReader`, chunk recycling in `bounded_fanout`, streaming `BedMapStream`, and wave planning via `plan_recipe_waves` / `execute_recipe_waves_native`.
- **Zero-allocation WASM push/finish paths (`crates/wasm-abi`, `crates/gzip-decompress`, all 18 streaming `*-wasm` crates):** Reused `OUTPUT` and decompression `Vec<u8>` scratch buffers across chunks while preserving the exact `moonwater-stream-v1` C ABI signatures and scientific goldens.
- **Browser Worker & lockstep recipe runner (`web/src/workbench/`):** Added 16-entry `WebAssembly.Module` LRU cache, `40 ms` progress coalescing, Worker-resident `'run-recipe'` / `'cancel-recipe'` execution, lockstep multi-instance `runRecipePipeline` wave decomposition, and uncompleted-step status rollback on failure.
- **Distribution release bump (`1.1.0`):** Bumped `moonwater` CLI, `python/moonwater`, `@moonwater/wasm`, `MOONWATER_VERSION`, and official `web/public/catalog/` snapshot (`v1.1.0`) while keeping all 32 Tier A tools and 12 curated recipes at **`1.0.0` (`maturity: "released"`)** (`moonwater.mlp-infer` and its recipe at `0.1.0`, `scientificValidation: "not-provided"` everywhere).

## [1.0.0] — 2026-12-14

Ships **ADR-0015** — Project Moonwater's `v1.0.0` contract freeze and ecosystem
publication release, graduating **32 Tier A microtools** across 8 domains,
**12 curated recipes**, and all platform contracts (`moonwater-abi-v1`/`v2`,
`moonwater-stream-v1`, ADR-0008 receipts, ADR-0010 Error Contract v2, ADR-0011
multi-port DAG recipes, unified `moonwater` CLI, `python/moonwater`, and
`@moonwater/wasm`) to **`1.0.0` (`maturity: "released"`)** with strict
Constitution Article 12 SemVer guarantees, while keeping Tier B
`moonwater.mlp-infer` and `moonwater.nanopore-methylation-to-mlp-infer` at
**`0.1.0` (`maturity: "experimental"`)** and preserving
`scientificValidation: "not-provided"` everywhere. Zero new external Rust crates
in `Cargo.lock`.

### Added

#### Wave 1 — Adversarial Robustness, Streaming Chunk Invariance & Tier 2b Conformance Harness
- **Adversarial parser & BAM fuzzing suites** (`crates/cli/tests/adversarial_parsers.rs`, `crates/bamio/tests/adversarial_bamio.rs`): deterministic adversarial boundary tests covering truncated/corrupted FASTA, FASTQ, BED, VCF, GFF3/GTF, BGZF/gzip, BAM, and `safetensors` inputs to verify zero panics, bounded memory, and PHI-safe structured errors.
- **18-tool streaming chunk-size invariance suite** (`packages/moonwater-wasm/test/streaming_invariance.test.mjs`): verifies bit-for-bit identical scientific outputs and ADR-0008 receipts across arbitrary `moonwater-stream-v1` chunk splits across all 18 streaming WASM microtools.
- **Executable Tier 2b conformance harness** (`validation/tier2b/run_conformance.py`, `validation/tier2b/README.md`): single-command automated conformance verifier exercising native CLI, WASI, WASM, recipe composition, error contracts, and receipt verification end-to-end.

#### Wave 2 — Copy-Pasteable Browser Starter & Documentation Polish
- **Zero-upload `@moonwater/wasm` browser portal starter** (`examples/browser-pipeline-starter/`): self-contained, copy-pasteable Vite + `@moonwater/wasm` starter app streaming local Nanopore BAM methylation through frozen-model MLP inference with ADR-0008 receipts (`scientificValidation: "not-provided"`, zero clinical weights shipped), backed by automated TypeScript and Node 22 tests in CI.

#### Wave 3 — ADR-0015 Contract Freeze, Production Release Catalog & npm Trusted Publishing
- **Architecture Decision Record**:
  - `docs/decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md` (published automatically on `/about/decisions`).
- **npm OIDC Trusted Publishing workflow** (`.github/workflows/publish-npm.yml`): mirrors `.github/workflows/publish-python.yml` using 40-char SHA-pinned actions, `workflow_dispatch` dry-runs + `release: [published]`, zero runtime dependency and `MIT OR Apache-2.0` checks, tarball inspection, tag-to-version parity check, and `npm publish --provenance --access public` (zero static `NPM_TOKEN`). Rust workspace crates remain `publish = false` (`moonwater vendor` / pinned git dependencies).
- **Official `v1.0.0` production release catalog snapshot**:
  - Promoted `web/public/catalog/` from `"dev-2026-12-08"` to official release snapshot **`v1.0.0`** (`publishedAt: "2026-12-14T15:00:00.000Z"`) preserving true `released` / `experimental` maturities and dynamic maturity counts in `web/public/llms.txt` (`32 released, 1 experimental`).
  - Kept `web/e2e/fixture-public/catalog/` at `"dev-2026-12-08"` (coercing tool/recipe maturities to `"experimental"` strictly inside the E2E fixture catalog) so `validateCatalog`'s `dev-` snapshot invariant and `dev.byte-census` calibration fixtures remain enforced.
  - Updated `moonwater.dev` snapshot tooltip, `released` status badges, and tool/recipe banners to distinguish fixtures, `released` (`v1.0.0` frozen contract) records, and `experimental` (`0.x`) records while keeping `Not scientifically validated.` prominent.

### Changed

- Graduated all **32 Tier A microtools** and **12 Tier A curated recipes** from `0.1.0` (`experimental`) to **`1.0.0` (`released`)** across manifests, source provenance headers, recipe pins, CLI registry, Python SDK, `@moonwater/wasm`, catalog validation, unit tests, and Playwright E2E specs.
- Kept **`moonwater.mlp-infer`** and **`moonwater.nanopore-methylation-to-mlp-infer`** at **`0.1.0` (`experimental`)** (with upstream recipe steps pinned to their graduated `1.0.0` Tier A microtools).
- Bumped distribution version from `0.9.0` to **`1.0.0`** across `crates/cli`, `python/pyproject.toml`, `python/moonwater`, `packages/moonwater-wasm`, ADR-0008 receipts (`moonwaterVersion: "1.0.0"`), `README.md`, `docs/roadmap.md`, and `skills/moonwater/SKILL.md`.

### Fixed

- Hardened PHI-safe error diagnostics in `crates/mlp-infer/src/lib.rs` so malformed feature values never echo raw user input tokens in error messages (Constitution Article 3).

## [0.9.0] — 2026-12-14

Ships **ADR-0014** — completing the browser-runnable end-to-end pipeline and
embeddable SDK milestone across **33 microtools** (**9 domains**, **18 streaming
`moonwater-stream-v1` WASM modules**) and **13 curated recipes**, with **0
external dependencies** across all 59 scientific-core crates and **zero new
external crates** in `Cargo.lock`:

### Added

#### ADR-0014: `@moonwater/wasm` SDK, BYO-WASM Composer Steps & Tier B Frozen-Model Inference
- **Architecture Decision Record**:
  - `docs/decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md` (published automatically on `/about/decisions`).
- **Zero-Dependency Embeddable `@moonwater/wasm` JS/TS SDK (`packages/moonwater-wasm/`, Option 1A)**:
  - Pure TypeScript ESM package (`0` runtime dependencies, `.d.ts` declarations, runs in Chrome/Firefox/Safari browsers and Node 22+) exporting `inspectMoonwaterModule`, `encodeMultiInputs`, `runMoonwaterTool`, `runMoonwaterRecipe`, `IncrementalSha256`, `resolveBrowserExecutionProfile`, and ADR-0008 `buildToolReceipt`/`buildRecipeReceipt`/`parseReceiptJson`/`compareReceiptVerification`.
  - Deduplicated `web/src/` core primitives (`hash.ts`, `sha256.ts`, `environment.ts`, `receipt.ts`) to re-export directly from `packages/moonwater-wasm/src/` as a single source of truth, backed by a standalone Node 22 test suite (`packages/moonwater-wasm/test/sdk.test.mjs`) running against real sealed `.wasm` binaries and curated recipes.
- **Bring-Your-Own WASM Steps in the Visual Recipe Composer (`web/src/composer/`, Option 2A)**:
  - Fail-closed `inspectByoWasmModule` enforcing **zero host imports** (`WebAssembly.Module.imports(mod).length === 0`), validating Moonwater ABI conformance (`moonwater-abi-v1`, `moonwater-abi-v2`, `moonwater-stream-v1`), and computing exact module SHA-256.
  - Visual Recipe Composer UI (`<FolderOpen /> Select .wasm module`, amber `User-supplied WASM · unverified` badges, `customArtifact` serialization/re-import with fail-closed SHA-256 verification on re-attachment) and mixed catalog + BYO-WASM local Chrome execution emitting `provenance: "browser-byo-wasm"` custom run reports while keeping catalog ADR-0008 `schemaVersion: "1"` CLI receipts strictly reserved for sealed catalog tools.
- **Tier B Generic Frozen-Model Inference Microtool (`moonwater.mlp-infer` v0.1.0, Tool #33, Domain `"inference"`, Option 3A)**:
  - Pure-Rust, `#![forbid(unsafe_code)]`, zero-dependency (`0` external crates, `0` internal crate deps) deterministic `f64` MLP/dense neural network inference runner (`crates/mlp-infer`, `crates/mlp-infer-wasm`, `specs/tools/mlp-infer-v1.md`) supporting HuggingFace `safetensors` (`F32`/`F64`, rejecting NaN/Inf weights fail-closed), `Linear`, `LayerNorm`, `BatchNorm` (eval), `ReLU`, `GELU` (Cody `erf`), `GELU_tanh`, `Sigmoid`, `Tanh`, `Softmax`/`Sigmoid`/`none` output activations, exact 6-decimal round-half-to-even JSON formatting, embedded `modelSha256`, and both `tsv` multi-sample and `bed_values` BED4+ genomic probe inputs (Decision 4A format-resolved port typing).
  - Exports both `moonwater-abi-v2` and `moonwater-stream-v1` (`["model","features"]`, `0` host imports, `230.8 KiB` WASM), verified byte-for-byte against an independent pure-Python stdlib reference oracle (`validation/mlp-infer/verify_reference.py`), registered in the unified CLI (`moonwater mlp-infer`, `vendor`), typed Python SDK (`moonwater.mlp_infer`, `MlpInferResult`, `MlpPrediction`), and benchmark harness (`benchmarks/run_benchmarks.py`).
  - **Zero clinical weights shipped by Moonwater** (`scientificValidation: "not-provided"`).
- **13th Curated Recipe (`recipes/nanopore-methylation-to-mlp-infer.json`)**:
  - 5-step end-to-end multi-port DAG composing `bam-mod-pileup` + `bed-slop` → `bed-map` → `bed-sample` → `mlp-infer` (`format: "bed_values"`, `missingFeaturePolicy: "zero"`) running offline in both native CLI and Chrome WASM (4/5 steps streaming via `moonwater-stream-v1`) under one ADR-0008 provenance receipt.
- **Public Repository Hygiene & Agent-First Discovery**:
  - Added root `LICENSE-MIT`, `LICENSE-APACHE`, `SECURITY.md`, and `CONTRIBUTING.md`.
  - Added `docs/for-agents.md` published at `/about/agents`, refreshed `skills/moonwater/SKILL.md` to `v0.9.0`, and auto-generated deterministic `/llms.txt` inside `scripts/seal-catalog.mjs` (drift-checked in CI).

### Changed

- Refreshed unified Apple M1 `standard`-preset benchmarks across all 33 microtools (including `moonwater.mlp-infer`) and re-sealed the catalog under pinned `rustc 1.97.0`.
- Updated distribution version from `0.8.0` to `0.9.0` across `crates/cli/Cargo.toml`, `Cargo.lock`, `python/pyproject.toml`, `python/moonwater`, `packages/moonwater-wasm`, `README.md`, `python/README.md`, `docs/roadmap.md`, and test suites.
- Added `@moonwater/wasm` build & Node 22 test verification step to `.github/workflows/ci.yml`.

## [0.8.0] — 2026-12-11

Ships **ADR-0013 (`moonwater-stream-v1`)** — Moonwater's additive, zero-host-import
chunked streaming WebAssembly ABI and environment-aware browser execution runtime
across **17 streaming WASM microtools** and the **browser multi-port DAG recipe
runner** — breaking both the `16 MiB` `mw_alloc` linear-memory allocation ceiling
and the `64 MiB` single-shot BAM/gzip decompression cap in Chrome while keeping
scientific outputs 100% bit-for-bit identical across every environment and chunk
size (Constitution Articles 4 & 5), with **0 new external crates** in `Cargo.lock`.
All 32 sealed microtool contracts remain backwards-compatible at `0.1.0` with
maturity `experimental` and `scientificValidation: "not-provided"`.

### Added

#### ADR-0013 Streaming WebAssembly ABI (`moonwater-stream-v1`) & Push Decoders
- **Architecture Decision Record & Spec**:
  - `docs/decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md` (published automatically on `/about/decisions`) and `specs/types/moonwater-stream-v1.md`.
- **Additive Zero-Host-Import Streaming ABI (`crates/wasm-abi`)**:
  - Exports `mw_stream_abi_version` (`1`), `mw_stream_port_order`, `mw_stream_begin`, `mw_stream_push`, `mw_stream_end_port`, and `mw_stream_finish` alongside untouched legacy `mw_abi_version` (`1`/`2`) and `mw_execute`.
  - Strict zero-dependency `StreamMeta` JSON parser with explicit execution-setting ceilings (`maxDecompressedBytes = 4 GiB`, `maxOutputBytes = 4 GiB`, `maxLineBytes = 1 MiB`, `maxRecordBytes = 1 GiB`, `maxRecords = 50,000,000`).
- **Push-Streaming Core Decoders (`#![forbid(unsafe_code)]`, 0 new external crates)**:
  - `crates/bamio/src/push.rs` (`PushBamDecoder` over compacting `O(1)`-RAM `DecompSink`, rolling 28-byte BGZF EOF tracker, incremental `max_decompressed_bytes`, and `CG:B,I` long CIGAR support), verified 100% parity against `BamReader` across `1 B`, `13 B`, `64 B`, and full chunks.
  - `crates/seqio/src/push.rs` (`PushSeqDecoder` for FASTA/FASTQ), verified 100% parity against `SeqReader` across arbitrary chunk boundaries and 16,000 differential fuzz runs.
  - Embedded `push.rs` in `crates/cli/src/vendor.rs` for standalone vendored `seqio` / `bamio` exports.

#### 17 Streaming WASM Microtools (Zero Host Imports, Zero New External Crates)
- **All 4 clinical BAM microtools** (default `4 GiB` streaming `maxDecompressedBytes`):
  - `moonwater.bam-stats` (`["alignments"]`), `moonwater.bam-depth` (`["targets","alignments"]`), `moonwater.bam-allele-counts` (`["sites","alignments"]`), and `moonwater.bam-mod-pileup` (`["alignments"]`).
- **13 high-volume FASTQ/FASTA, VCF, BED, Contig & GZIP microtools** (incremental chunked output emitted during `push()` on transforms so multi-GB browser transforms stay `O(1)` RAM):
  - `moonwater.seq-stats` (`["sequences"]`), `moonwater.seq-filter` (`["sequences"]`), `moonwater.seq-qual` (`["reads"]`), `moonwater.seq-revcomp` (`["sequences"]`), `moonwater.seq-trim` (`["reads"]`), `moonwater.seq-kmer` (`["sequences"]`), `moonwater.vcf-filter` (`["variants"]`), `moonwater.vcf-stats` (`["variants"]`), `moonwater.vcf-bed-intersect` (`["regions","variants"]`), `moonwater.chrom-rename` (`["aliases","input"]`), `moonwater.bed-map` (`["targets","values"]`), `moonwater.bed-sample` (`["intervals"]`), and `moonwater.gzip-decompress` (`["compressed"]`).

#### Environment-Aware Browser & Multi-Port DAG Recipe Streaming (`web/`)
- **Environment-aware chunk sizing (`web/src/workbench/environment.ts`)**: reads `navigator.deviceMemory` (`<=2 GiB -> 1 MiB`, `4 GiB -> 2 MiB`, `>=8 GiB -> 4 MiB`, fallback `4 GiB`; clamped `[64 KiB, 8 MiB]`) strictly as an execution setting with explicit Constitution Article 5 UI disclosure.
- **Zero-dependency `IncrementalSha256` (`web/src/workbench/sha256.ts`)**: 64-bit `BigInt` length padding (safe `>4 GiB`) verified against NIST vectors and Web Crypto `crypto.subtle.digest` for CLI-identical ADR-0008 provenance receipts over `File.slice()`.
- **Tool Workbench & Multi-Port DAG Recipe Runner (`adapter.ts`, `calibration.worker.ts`, `useWorkbench.ts`, `recipeRunner.ts`, `useRecipeRunner.ts`, `ToolPage.tsx`, `RecipePages.tsx`, `ComposerRunnerPanel.tsx`)**:
  - Passes raw local `File` handles zero-copy into the Web Worker (`File.slice()`), streams intermediate `Blob` edges between streaming DAG steps without hitting the `5 MiB` legacy buffer limit or `16 MiB` `mw_alloc` ceiling, reuses external fan-out `File` handles zero-copy across multiple consumer steps (e.g., 3-sink BAM fan-out in `nanopore-multimodal-bam-prep`), renders live streaming progress + `Streaming · <size> chunks (execution setting only)` badges, and supports `Download streamed output` (`Blob`) + verified ADR-0008 receipts.
- **Chrome Playwright E2E (`web/e2e/streaming-wasm.spec.ts`)**: verifies streaming an **18.1 MB (`>17 MiB`) FASTQ** past the `16 MiB` WASM allocation ceiling through both single-tool (`moonwater.seq-stats`) and 4-step fan-out DAG (`moonwater.fastq-qc-bundle`) execution, `>6 MiB` incremental `Blob` transform output (`moonwater.seq-filter`), single-port/multi-port BAM streaming, and `nanopore-multimodal-bam-prep` / `nanopore-methylation-probe-prep` recipe streaming with verified ADR-0008 receipts.

### Changed

- Updated distribution version from `0.7.0` to `0.8.0` across `crates/cli/Cargo.toml`, `Cargo.lock`, `python/pyproject.toml`, `python/moonwater`, browser ADR-0008 receipts (`web/src/workbench/receipt.ts`), `README.md`, `docs/roadmap.md`, and test suites.

## [0.7.0] — 2026-12-11

Expands Project Moonwater from 28 to **32 microtools** across **8 domains**
and from 10 to **12 curated recipes** with **0 external dependencies** across
all 57 scientific-core crates and **zero new external crates** in `Cargo.lock`
(reusing `moonwater-bedio`, `moonwater-seqio`, `moonwater-vcfio`, and
`moonwater-bamio` / ADR-0004 pure-Rust `flate2`), ships `moonwater.bed-windows`,
`moonwater.bed-nuc`, `moonwater.bam-allele-counts`, and `moonwater.chrom-rename`
for deterministic multi-modal nanopore and cytogenetics preparation (genome-wide
CNV binning, per-window GC/AT content, B-allele frequency pileup, and
cross-build contig harmonization), adds contract-checked **external input port
fan-out** across CLI, browser runner, and Visual Recipe Composer, expands the
live real-tool differential suite to **63 / 63 passing cases** across **22**
characterized tools, publishes **101 unified Apple M1 benchmark entries across
all 32 microtools**, and brings the `moonwater` CLI (`v0.7.0`), typed Python
SDK (`python/moonwater` v0.7.0), benchmark harness (`benchmarks/run_benchmarks.py`),
Chrome WASM E2E suite, and browser ADR-0008 receipts to full 32-tool parity. All
individual sealed microtool contracts remain backwards-compatible at `0.1.0`
with maturity `experimental` and `scientificValidation: "not-provided"`.

### Added

#### 4 New Multi-Modal Nanopore & Cytogenetics Prep Microtools (28 → 32 Tools, Zero New External Crates)
- `moonwater.bed-windows` (`crates/bed-windows`, `crates/bed-windows-wasm`, `moonwater-abi-v1`, domain `intervals`): exact `O(G + L_max)`-RAM fixed-width or sliding-window genome tiler across `.chrom.sizes` / `.fa.fai` inputs (`windowSize`, optional `stepSize`, `minWindowSize`, `emitName`) emitting canonical 0-based half-open BED3/BED4 windows (`bedtools makewindows` parity with Decision 1A sliding-window termination, `0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater.bed-nuc` (`crates/bed-nuc`, `crates/bed-nuc-wasm`, `moonwater-abi-v2`, domain `intervals`): exact 2-input (`intervals`, `reference`) headerless BED3+ genomic interval GC/AT content and nucleotide counter (`atFraction`, `gcFraction`, `aCount`, `cCount`, `gCount`, `tCount`, `nCount`, `otherCount`, `maskedCount`, `seqLen`) with explicit `gcDenominator` (`total` / `acgt`) and fail-closed `out_of_bounds`, `unknown_chrom`, and `chromMismatchPolicy` guardrails (`bedtools nuc` parity, `0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater.bam-allele-counts` (`crates/bam-allele-counts`, `crates/bam-allele-counts-wasm`, `moonwater-abi-v2`, domain `alignments`, ADR-0012 Option 2A): streaming 2-input (`alignments`, `sites`) read-only SAMv1 §4.2 BAM per-site allele read-count pileup (`a`/`c`/`g`/`t`/`n`/`del`, `refCount`/`altCount`, exact 6-decimal round-half-to-even `altFraction` and `maf` for B-allele frequency / LOH & mosaicism prep) across VCF 4.x SNP panels with `minMapq`, `minBaseq`, `primaryOnly`, explicit `nonSnpPolicy` (`reject`/`skip`), `CG:B,I` long CIGARs, and fail-closed `chromMismatchPolicy` without requiring a `.bai` index (`0` new external crates, `#![forbid(unsafe_code)]`).
- `moonwater.chrom-rename` (`crates/chrom-rename`, `crates/chrom-rename-wasm`, `moonwater-abi-v2`, domain `io`): pure-`std`, `single-file`-vendoreable 2-input (`input`, `aliases`) chromosome/contig renamer for plain-text BED3+, VCF 4.x (including `##contig=<ID=...>` headers), GFF3/GTF (including `##sequence-region` directives), and `.chrom.sizes`/`.fa.fai` files with explicit `format` and `unmappedPolicy` (`reject`/`keep`/`drop`), fail-closed `duplicate_alias_key` and `duplicate_output_chrom` collision rejection, and config-resolved format-specific semantic contracts (Decision 4A) in `check-recipe` and Visual Recipe Composer (`0` external crates, `#![forbid(unsafe_code)]`).

#### External Input Port Fan-out & 2 Showcase Multi-Port DAG Recipes (10 → 12 Curated Recipes)
- Added contract-checked external input port fan-out across CLI (`crates/cli/src/registry.rs`, `main.rs`), catalog validation (`web/src/catalog/validate.ts`), browser recipe execution (`web/src/workbench/recipeRunner.ts`), and Visual Recipe Composer (`web/src/composer/model.ts`, `RecipePages.tsx`) so one named external input stream can feed multiple compatible steps in a single pass with deduplicated `--input-port` CLI export and ADR-0008 receipt verification.
- `recipes/nanopore-multimodal-bam-prep.json` (`moonwater.nanopore-multimodal-bam-prep`): 4-input (`alignments` fanning out to 3 sinks, `genome`, `repeats`, `sites`), 5-step, 3-sink canonical JSON DAG (`bam-stats` + `bed-windows → bed-intersect → bam-depth` + `bam-allele-counts`) inspired by `jwanglab/nasvar`.
- `recipes/harmonized-window-gc-profile.json` (`moonwater.harmonized-window-gc-profile`): 4-input (`genome`, `aliases`, `repeats`, `reference`), 4-step DAG showcasing Decision 4A format-resolved port typing (`chrom-rename (format=chrom_sizes) → bed-windows → bed-intersect (exclude-a) → bed-nuc`).
- Added CLI integration tests (`crates/cli/tests/v070_recipes.rs`), Python 12-recipe tests (`python/tests/test_moonwater.py`), and Chrome WASM E2E specs (`web/e2e/v070-tools.spec.ts`).

#### Expanded 63-Case Live Real-Tool Differential Suite
- Expanded `validation/differential/run_differential.py` and `docs/differential-characterization.md` to **63 / 63 passing live cases** (`36` exact agreements, `27` deliberate divergences, `0` failures) across **22** characterized tools, adding live `bedtools makewindows v2.31.1` (`bed-windows`), live `bedtools nuc v2.31.1` (`bed-nuc`), and live `samtools mpileup 1.19.2` (`bam-allele-counts`, characterizing `MAPQ=255`, `samtools -Q` flanking-baseQ deletion inheritance, and fail-closed `chrom_naming_mismatch`).

#### Unified Apple M1 Benchmarks & Full 32-Tool SDK / Distribution Parity
- Refreshed **101 unified measured benchmark entries across all 32 microtools** on a single Apple M1 reference machine (16 GiB RAM, Darwin 25.6.0, `rustc 1.97.0`, `opt-level=z`, `lto=true`, Node v23.5.0), including native + WASM measurements for `chrom-rename` (`274.23 MB/s` native / `292.0 MB/s` WASM core on VCF 4.2, `100.4 KiB .wasm`), `bam-allele-counts` (`95.29 MB/s` native / `62.37 MB/s` WASM core, `2.9 MiB` RSS, `219.1 KiB .wasm`), `bed-nuc` (`16.2 MB/s` native / `13.8 MB/s` WASM core, `113.1 KiB .wasm`), and `bed-windows` (`12.63 ms` median on 24-chrom 10 kb BED4, `88.8 KiB .wasm`).
- Python SDK (`python/moonwater` v0.7.0): added typed `bed_windows`, `bed_nuc`, `bam_allele_counts`, and `chrom_rename` helpers on `Moonwater` and module-level exports, frozen dataclasses (`BamAlleleCountsSite`, `BamAlleleCountsResult`), typed literals (`BedNucGcDenominator`, `BamAlleleCountsNonSnpPolicy`, `ChromRenameFormat`, `ChromRenameUnmappedPolicy`), `ExecLimits.max_input_bytes` (`--max-input-bytes`), and comprehensive `unittest` coverage (`100` passing tests).
- Benchmark harness (`benchmarks/run_benchmarks.py`): added deterministic synthetic workloads, pre-timing output verification, native + WASM (`moonwater-abi-v1`/`v2`) benchmarks, pure-Python stdlib reference baselines, and `catalogBenchmarks` emission across all **32 microtools** (including `moonwater.chrom-` prefix discovery).
- Updated distribution version from `0.6.0` to `0.7.0` across `crates/cli/Cargo.toml`, `Cargo.lock`, `python/pyproject.toml`, `python/moonwater`, and browser ADR-0008 receipts (`web/src/workbench/receipt.ts` and receipt tests/specs), and synced `README.md`, `python/README.md`, `skills/moonwater/SKILL.md`, and `docs/roadmap.md` (including the Three-Tier Rewrite Policy and Tier 2b verification harness scope).

## [0.6.0] — 2026-12-10

Expands Project Moonwater from 24 to **28 microtools** across **7 domains**
and from 8 to **10 curated recipes** with **0 external dependencies** across
all 51 scientific-core crates and **zero new external crates** in `Cargo.lock`
(reusing `moonwater-bedio` and the pure-Rust ADR-0004 / ADR-0012 `flate2`
boundary), extracts the shared read-only SAMv1 §4.2 BAM streaming crate
(`moonwater-bamio`), ships `moonwater.bed-map`, `moonwater.bed-sample`,
`moonwater.bam-mod-pileup`, and `moonwater.bam-depth`, adds two end-to-end
real-pipeline multi-port DAG showcase recipes (Nanopore methylation probe prep
following `UMCUGenetics/tucan` / `sturgeon` upstream conventions and dual-sink
clinical panel BAM + VCF QC), expands the live real-tool differential suite to
**54 / 54 passing cases** across **19** characterized tools, publishes **91
unified Apple M1 benchmark entries across all 28 microtools**, and brings the
`moonwater` CLI, typed Python SDK (`python/moonwater` v0.6.0), benchmark
harness (`benchmarks/run_benchmarks.py`), Chrome WASM E2E suite, and browser
ADR-0008 receipts to full 28-tool parity. All individual sealed microtool
contracts remain backwards-compatible at `0.1.0` with maturity `experimental`
and `scientificValidation: "not-provided"`.

### Added

#### Shared SAMv1 BAM Foundation & 4 New Microtools (24 → 28 Tools, Zero New External Crates)
- `moonwater-bamio` (`crates/bamio`): shared streaming, `#![forbid(unsafe_code)]` read-only SAMv1 §4.2 BAM header, record, CIGAR/long-CIGAR (`CG:B,I`), and auxiliary tag (`MM`/`ML`, `Mm`/`Ml`) reader reusing ADR-0004 pure-Rust `flate2` (`0` new external crates in `Cargo.lock`, `0` WASM host imports) powering `bam-stats`, `bam-mod-pileup`, and `bam-depth`.
- `moonwater.bed-map` (`crates/bed-map`, `crates/bed-map-wasm`, `moonwater-abi-v2`, domain `intervals`): deterministic 2-input (`targets`, `values`) interval value mapping and aggregation (`count`, `sum`, `mean`, `median`, `min`, `max`, and exact rational `threshold_call` evaluating `sum / count >= callThreshold`) using exact base-10 decimal arithmetic (zero IEEE 754 drift), verbatim BED3+ target passthrough, optional `dropEmpty`, and fail-closed `chromMismatchPolicy` guardrails (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater.bed-sample` (`crates/bed-sample`, `crates/bed-sample-wasm`, `moonwater-abi-v1`, domain `intervals`): exact deterministic single-pass reservoir sampler (Algorithm R + `SplitMix64` + Lemire unbiased `u128` rejection, zero floating-point arithmetic) with explicit `sampleSize` and `seed`, `order` (`input` / `shuffled`), `whenFewer` (`keep_all` / `reject`), and verbatim BED3+ column passthrough (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater.bam-mod-pileup` (`crates/bam-mod-pileup`, `crates/bam-mod-pileup-wasm`, `moonwater-abi-v1`, domain `alignments`, ADR-0012 Option 2A): streaming read-only SAMv1 §1.7 `MM`/`ML` (and legacy `Mm`/`Ml`) BAM base-modification pileup (5mC, combined 5mC+5hmC, 6mA) projecting per-read calls through CIGAR alignments onto 0-based genomic coordinates and emitting 8-column BED3+ TSV (`modFraction`, `validCov`, `modCount`, `unmodCount`, `strand`) composable directly with `moonwater.bed-map`.
- `moonwater.bam-depth` (`crates/bam-depth`, `crates/bam-depth-wasm`, `moonwater-abi-v2`, domain `alignments`, ADR-0012 Option 2A): streaming 2-input (`alignments`, `targets`) read-only SAMv1 §4.2 BAM per-base coverage depth across BED3+ clinical panels without requiring a `.bai` index, emitting exact `meanDepth`/`minDepth`/`maxDepth`, configurable `depthThresholds` (`basesAtLeast`/`fractionAtLeast`), `countDeletions` (`samtools depth -J` parity), `CG:B,I` long CIGAR support, and fail-closed `chromMismatchPolicy` guardrails.

#### Real-Pipeline Multi-Port DAG Showcase Recipes (8 → 10 Curated Recipes)
- `recipes/nanopore-methylation-probe-prep.json` (`moonwater.nanopore-methylation-probe-prep`): 3-input (`alignments`, `probes`, `genome`), 4-step DAG (`bam-mod-pileup → bed-slop (±25 bp) → bed-map (threshold_call >= 0.5, dropEmpty) → bed-sample (k=10,000, input order)`) implementing deterministic upstream methylation probe preparation matching `UMCUGenetics/tucan` / `sturgeon` data-prep conventions.
- `recipes/clinical-panel-bam-vcf-qc.json` (`moonwater.clinical-panel-bam-vcf-qc`): 4-input (`alignments`, `panel`, `variants`, `reference`), 6-step dual-sink DAG combining `bed-merge → bam-depth` and `vcf-normalize → vcf-filter → vcf-bed-intersect → vcf-stats` into one canonical ADR-0009 JSON bundle and ADR-0008 provenance receipt.
- Added CLI integration tests (`crates/cli/tests/v060_recipes.rs`), Python SDK recipe checks (`python/tests/test_moonwater.py`), and Chrome WASM E2E coverage (`web/e2e/v060-tools.spec.ts`) across all four `v0.6.0` microtools and Visual Recipe Composer recipe imports.

#### Expanded 54-Case Live Real-Tool Differential Suite
- Expanded `validation/differential/run_differential.py` and `docs/differential-characterization.md` to **54 / 54 passing live cases** (`33` exact agreements, `21` deliberate divergences, `0` failures) across **19** characterized tools, adding live `bedtools map v2.31.1` checks for `moonwater.bed-map` and live `samtools depth 1.19.2` checks for `moonwater.bam-depth` (characterizing `MAPQ=255` unavailable-sentinel handling and fail-closed contig-mismatch detection vs. silent zero-depth output).

#### Unified Apple M1 Benchmarks & Full 28-Tool SDK / Distribution Parity
- Refreshed **91 unified measured benchmark entries across all 28 microtools** on a single Apple M1 reference machine (16 GiB RAM, Darwin 25.6.0, `rustc 1.97.0`, `opt-level=z`, `lto=true`, Node v23.5.0), including native + WASM measurements for `bed-sample` (`283.74 MB/s` native / `264.46 MB/s` WASM core, `74.0 KiB .wasm`), `bed-map` (`92.71 MB/s` native / `87.82 MB/s` WASM core, `137.0 KiB .wasm`), `bam-depth` (`89.99 MB/s` native / `59.61 MB/s` WASM core, `228.1 KiB .wasm`), and `bam-mod-pileup` (`16.27 MB/s` native / `9.95 MB/s` WASM core, `186.7 KiB .wasm`).
- Python SDK (`python/moonwater` v0.6.0): added typed `bed_map`, `bed_sample`, `bam_mod_pileup`, and `bam_depth` helpers on `Moonwater` and module-level exports, frozen dataclasses (`BamDepthThreshold`, `BamDepthTarget`, `BamDepthResult`), typed literals (`BedMapOperation`, `BedSampleOrder`, `BedSampleWhenFewer`, `BamModBase`), and thorough `unittest` coverage (`92` passing tests) across happy paths, fail-closed errors (`chrom_naming_mismatch`, `insufficient_records`, `invalid_mod_tag`), `max_decompressed_bytes` limits, and ADR-0008 receipt verification.
- Benchmark harness (`benchmarks/run_benchmarks.py`): added deterministic synthetic workload generators (including zero-dependency BGZF SAMv1 §1.7 `MM`/`ML` BAM generation), pre-timing output verification, native + WASM (`moonwater-abi-v1`/`v2`) benchmarks, pure-Python stdlib baselines, and `catalogBenchmarks` emission across all 28 microtools.
- Updated distribution version to `0.6.0` across `crates/cli/Cargo.toml`, `Cargo.lock`, `python/pyproject.toml`, `python/moonwater`, and browser ADR-0008 receipts (`web/src/workbench/receipt.ts`), and synced `README.md`, `python/README.md`, `skills/moonwater/SKILL.md`, and `docs/roadmap.md`.

## [0.5.0] — 2026-12-10

Expands Project Moonwater from 22 to **24 microtools** across **7 domains**
(adding the `alignments` domain) while preserving **0 external dependencies**
across all 47 scientific-core crates and **0 new external crates** in
`Cargo.lock` (reusing the ADR-0004 pure-Rust `flate2` backend per
[ADR-0012](docs/decisions/0012-optional-format-adapters-evaluation.md)), ships
the **Offline Visual Recipe Composer** (`/recipes/composer`) on `moonwater.dev`,
establishes a **Public Real-Data Differential Corpus** & scale harness under
`validation/differential/` alongside an expanded **48-case** live real-tool
differential suite, publishes **81 unified Apple M1 benchmark entries across
all 24 microtools**, and delivers full 24-tool parity across the `moonwater`
CLI, typed Python SDK (`python/moonwater` v0.5.0), benchmark harness, and
Chrome WASM E2E test suite. All individual sealed microtool contracts remain
backwards-compatible at `0.1.0` with maturity `experimental` and
`scientificValidation: "not-provided"`.

### Added

#### 2 Optional Format Adapters with Zero New External Crates (22 → 24 Tools, ADR-0012)
- Recorded and accepted [ADR-0012](docs/decisions/0012-optional-format-adapters-evaluation.md) approving pure-Rust optional boundary adapters that reuse ADR-0004 `flate2 1.1.11` (`miniz_oxide 0.9.1` + `crc32fast 1.5.6`, `#![forbid(unsafe_code)]`, zero C dependencies, zero WASM host imports, 0 new external crates in `Cargo.lock`).
- `moonwater.bgzf-compress` (`crates/bgzf-compress`, `crates/bgzf-compress-wasm`, `moonwater-abi-v1`, domain `compression`, ADR-0012 Option 1A): deterministic streaming SAMv1 §4.1 BGZF (`65,280`-byte block chunking with strict `BSIZE + 1 <= 65,536` enforcement and unconditional canonical 28-byte EOF marker) and single-member RFC 1952 gzip compression (`MTIME=0`, `XFL=0`, `OS=255`, configurable `compressionLevel: 0..=9`), preserving cross-platform SHA-256 provenance receipts.
- `moonwater.bam-stats` (`crates/bam-stats`, `crates/bam-stats-wasm`, `moonwater-abi-v1`, domain `alignments`, ADR-0012 Option 2A): single-pass `O(n_ref)`-memory streaming read-only SAMv1 §4.2 BAM alignment summary emitting exact `samtools 1.19.2`-compatible `qcPass`/`qcFail` flagstat counters, per-reference mapped/unmapped `idxstats` counts (without requiring `.bai`), header metadata (`bgzfEofPresent`, `headerTextBytes`, `referenceCount`, `sortOrder`), `readLength`, `mapq`, and `cigarOps` (including SAMv1 §4.2.2 `CG:B,I` long CIGARs), with fail-closed container/record validation, `--max-decompressed-bytes` execution limit (4 GiB native CLI default / 64 MiB browser WASM cap), and PHI-safe diagnostics.

#### Offline Visual Recipe Composer on `moonwater.dev`
- Added client-side **Visual Recipe Composer** (`/recipes/composer`, `web/src/pages/RecipeComposerPage.tsx`, `web/src/composer/`) enabling interactive node-graph authoring of linear, 1→N fan-out (ADR-0009), and multi-port acyclic DAG (ADR-0011) recipes with clean wires at rest, hover/selected midpoint controls, live port type and semantic-contract compatibility checks, direct zero-upload Chrome WASM execution on locally selected files, canonical recipe JSON export/import, and ready-to-run `moonwater run-recipe` CLI commands (100% offline, zero accounts, zero uploads).

#### Public Real-Data Differential Corpus & Expanded 48-Case Live Suite
- Added reproducible public real-data differential manifest, opt-in fetcher, and characterization harness (`validation/differential/public_corpus.json`, `validation/differential/fetch_public_corpus.py`, `validation/differential/run_real_corpus.py`) verifying Moonwater microtools and multi-port DAG recipes live against `seqkit`, `bedtools`, and `bcftools` across multi-megabyte deterministic offline scale workloads (`41/41` passing) and opt-in public real genomics slices (`36/36` passing across NIST GIAB HG002 CMRG, NCBI ClinVar GRCh38, GENCODE v50, and GIAB Illumina/ONT FASTQ).
- Expanded the live real-tool differential suite (`validation/differential/run_differential.py`, `docs/differential-characterization.md`) to **48 / 48 passing cases** (`30` exact agreements, `18` deliberate divergences, `0` failures) across **17** characterized tools by adding live `bgzip 1.19`/`gzip 1.12` checks for `moonwater.bgzf-compress` and live `samtools 1.19.2` (`flagstat` + `idxstats`) checks for `moonwater.bam-stats`.

#### Full 24-Tool SDK, Unified Benchmarks, Chrome WASM E2E, & Release Parity
- Python SDK (`python/moonwater` v0.5.0): added typed `bgzf_compress` and `bam_stats` helpers on `Moonwater` and module-level exports, frozen dataclasses (`BamHeaderInfo`, `BamFlagCounts`, `BamReadLengthStats`, `BamMapqStats`, `BamCigarOps`, `BamReferenceStat`, `BamStatsResult`), `ExecLimits.max_decompressed_bytes` (`--max-decompressed-bytes`), and full `unittest` conformance, limit, error, and ADR-0008 receipt round-trip coverage (`84/84` tests).
- Benchmark harness & unified Apple M1 measurements (`benchmarks/run_benchmarks.py`, `crates/*/moonwater-tool.json`): added deterministic synthetic SAMv1 BAM generation (`generate_bam`), pre-timing correctness verification, native + `moonwater-abi-v1` WASM benchmarks, pure-Python stdlib baselines for `moonwater.bgzf-compress` (`bgzf` + `gzip`) and `moonwater.bam-stats`, and **81 unified Apple M1 benchmark entries across all 24 microtools**.
- Browser Chrome WASM E2E (`web/e2e/adapters-v050.spec.ts`) & zero-upload file picker UX: added live Chrome WASM E2E coverage for `moonwater.bgzf-compress` and `moonwater.bam-stats` (`49/49` Playwright specs), fixed Vite raw `/catalog/assets/*.gz` serving, and updated local file picker controls across the workbench, recipes, and composer to `"Select file"` with folder icons to reflect zero-upload local execution accurately.
- Updated distribution version to `0.5.0` across `crates/cli`, `Cargo.lock`, `python/pyproject.toml`, `python/moonwater`, and browser ADR-0008 receipts (`web/src/workbench/receipt.ts`), and synced `README.md`, `skills/moonwater/SKILL.md`, and `docs/roadmap.md`.

## [0.4.0] — 2026-12-10

Expands Project Moonwater from 18 to **22 microtools** across **6 domains**
(adding the `annotations` domain) and from 6 to **8 curated recipes**, ships
exact variant normalization (`moonwater.vcf-normalize`), exact site/allele and
genotype concordance (`moonwater.vcf-concordance`), a zero-dependency streaming
GFF3/GTF annotation core (`moonwater-gffio`, `moonwater.gff-stats`,
`moonwater.gff-to-bed`), multi-port acyclic DAG recipe execution
([ADR-0011](docs/decisions/0011-multi-port-recipes-and-dag-execution.md)), a
zero-dependency **Lean 4 Formal Verification Pilot** with **20 audited
machine-checked Tier 2a theorems** surfaced with inspectable proof sources on
`moonwater.dev` ([docs/formal-verification.md](docs/formal-verification.md)),
an expanded **42-case** live real-tool differential characterization suite, and
**75 unified Apple M1 benchmark entries across all 22 microtools** alongside
full 22-tool / 8-recipe parity in the Python SDK and benchmark harness. All
individual sealed microtool contracts remain backwards-compatible at `0.1.0`.

### Added

#### 4 New Microtools, Shared GFF3/GTF Parser, & Browser WASM Modules (18 → 22 Tools)
- `moonwater.vcf-normalize` (`crates/vcf-normalize`, `crates/vcf-normalize-wasm`, `moonwater-abi-v2`, domain `variants`): exact 2-input (`variants`, `reference`) Tan, Abecasis & Kang (2015) Algorithm 1 joint parsimony and left-alignment of plain-text VCF 4.x records against a FASTA reference, enforcing explicit `refMismatchPolicy` (`reject`/`skip`) and `chromMismatchPolicy` (`reject`/`ignore`) guardrails (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater.vcf-concordance` (`crates/vcf-concordance`, `crates/vcf-concordance-wasm`, `moonwater-abi-v2`, domain `variants`): exact 2-input (`truth`, `query`) site-level (`site_pos`) or allele-level (`exact_allele`) variant concordance (`TP`/`FP`/`FN`, deterministic `u128` 6-decimal round-half-to-even `precision`/`recall`/`f1`, per-chromosome `byChrom`, optional single-sample `genotypeStats` with `phaseSensitive`) plus silent contig-naming mismatch rejection (`0` external crates, `#![forbid(unsafe_code)]`; explicitly not a haplotype-graph benchmarking engine).
- `moonwater-gffio` (`crates/gffio`): zero-dependency, `#![forbid(unsafe_code)]` streaming plain-text 9-column GFF3 and GTF parser with strict 1-based closed coordinate (`1 <= start <= end`), score/strand/phase/attribute validation, `##FASTA` termination, and compressed-input rejection.
- `moonwater.gff-stats` (`crates/gff-stats`, `crates/gff-stats-wasm`, `moonwater-abi-v1`, domain `annotations`): exact GFF3/GTF annotation summary statistics (`featureTypeCounts`, `seqids`, `strandCounts`, `totalSpanBases`, `minLength`, exact discrete lower `medianLength`, `maxLength`; explicit `format`).
- `moonwater.gff-to-bed` (`crates/gff-to-bed`, `crates/gff-to-bed-wasm`, `moonwater-abi-v1`, domain `annotations`): streaming `O(L_max)`-RAM GFF3/GTF-to-BED3/BED6 projection (`[start - 1, end)`) with optional exact `featureType` filter and deterministic column-9 `nameAttribute` decoding.

#### Multi-Port DAG Recipes (ADR-0011) & 2 New Curated Recipes (6 → 8 Recipes)
- Multi-port recipe wiring (`inputs[]`, `edges[].toPort`) and deadlock-free topological acyclic DAG execution across the `moonwater` CLI, browser WASM recipe runner, Python SDK (`run_recipe(input_ports=...)`), and ADR-0008 provenance receipts ([ADR-0011](docs/decisions/0011-multi-port-recipes-and-dag-execution.md)).
- 7th curated recipe: `recipes/clinical-panel-vcf-qc.json` (`moonwater.clinical-panel-vcf-qc`, ports `variants` + `panel`: `vcf-filter` + `bed-merge` → `vcf-bed-intersect` → `vcf-stats`).
- 8th curated recipe: `recipes/gff-exon-panel-vcf-stats.json` (`moonwater.gff-exon-panel-vcf-stats`, ports `annotations` + `variants`: `gff-to-bed` → `bed-merge` + `variants` → `vcf-bed-intersect` → `vcf-stats`).

#### Lean 4 Formal Verification Pilot (Tier 2a) & Inspectable Proof UI
- Zero-dependency, zero-`sorry`, zero-custom-axiom Lean 4 (`v4.36.0`) formal verification pilot (`formal/lean/`, [docs/formal-verification.md](docs/formal-verification.md)) auditing **20 machine-checked Tier 2a specification theorems** across four modules: `IntervalAlgebra` (`bed-merge`, `bed-complement`, `bed-slop`), `VcfNormalize` (Tan et al. termination, reference preservation, haplotype sequence equivalence, and parsimony), `ParallelMonoid` (ADR-0006 `--threads` monoid and arbitrary-partition invariance for `seq-stats`), and `RecipeDag` (ADR-0011 DAG forward-edge ordering, staged input readiness / deadlock freedom, termination, and ADR-0009 tree precondition).
- Inspectable proof browser on `moonwater.dev` (`/about/validation/formal`) with Copy / Download `.lean` controls and collapsed-by-default Tier 2a proof disclosures on covered tool `Validation` tabs, clearly separated from component conformance and Tier 3 clinical validation.

#### Differential Characterization, Python SDK & Unified 22-Tool Benchmarks
- Real-tool differential characterization (`validation/differential/`, `docs/differential-characterization.md`): expanded to **42 live cases** (`26` exact agreements, `16` documented deliberate divergences, `0` failures) across 15 tools verified live against `seqkit v2.3.0`, `bedtools v2.31.1`, and `bcftools 1.19`, adding live `vcf-normalize` vs `bcftools norm` and `gff-to-bed` → `bedtools merge` checks.
- Python SDK (`python/moonwater` v0.4.0): added typed `vcf_normalize`, `vcf_concordance`, `gff_stats`, and `gff_to_bed` methods on `Moonwater` and module-level exports, frozen result dataclasses (`VcfConcordanceResult`, `VcfConcordanceChromStat`, `VcfConcordanceGenotypeStats`, `GffStatsResult`, `GffFeatureTypeCount`, `GffSeqidStat`, `GffStrandCounts`) and literals (`RefMismatchPolicy`, `ConcordanceMatchMode`, `GffFormat`, `GffBedColumns`), and comprehensive `unittest` coverage including opt-in gzip, ADR-0008 receipts, and ADR-0010 error assertions.
- Benchmark harness & unified Apple M1 measurements (`benchmarks/run_benchmarks.py`, `crates/*/moonwater-tool.json`): added native + WASM (`moonwater-abi-v1`/`moonwater-abi-v2`) benchmarks and pure-Python stdlib baselines for `vcf-normalize`, `vcf-concordance`, `gff-stats`, and `gff-to-bed`, native multi-port DAG benchmarks for `clinical-panel-vcf-qc` and `gff-exon-panel-vcf-stats`, and **75 unified Apple M1 benchmark entries across all 22 microtools**.
- Updated distribution version to `0.4.0` across `crates/cli`, `Cargo.lock`, `python/pyproject.toml`, `python/moonwater`, and browser ADR-0008 receipts (`web/src/workbench/receipt.ts`).

## [0.3.0] — 2026-12-09

Expands Project Moonwater from 14 to **18 microtools** across **5 domains**
(adding the `privacy` domain), introduces **Error Contract v2** with
presentation-only `--error-format <json|text>` and PHI-safe structured
diagnostics ([ADR-0010](docs/decisions/0010-error-contract-v2.md)), ships the
deterministic grammar-preserving anonymizer (`moonwater.redact`), adds exact
FASTQ trimming (`moonwater.seq-trim`) and 2-input genomic interval algebra
(`moonwater.bed-complement`, `moonwater.bed-slop`), expands Layer-2
deterministic `--threads <N>` coverage to **8 microtools**, adds Homebrew, PyPI
Trusted Publishing, and self-verifying **LMIC air-gapped offline bundles**,
expands the live real-tool differential suite to **35 cases**, refreshes **67**
unified Apple M1 benchmarks across all **18 microtools**, expands the public
Roadmap through `v1.0.0`, and achieves full 18-tool parity across the
zero-dependency Python SDK and benchmark harness. All individual sealed
microtool contracts remain backwards-compatible at `0.1.0`.

### Added

#### Error Contract v2 & PHI-Safe Diagnostics (ADR-0010)
- Extended canonical CLI stderr JSON with optional structured context (`tool`, `step`, `port`, `hint`) alongside `exitCode`, `kind`, `message`, `line`, and `record` ([ADR-0010](docs/decisions/0010-error-contract-v2.md)).
- Refined `EXIT_CONFIG` (`3`) into stable machine-actionable kinds (`invalid_usage`, `unknown_tool`, `invalid_config`, `incompatible_recipe`, `unsupported_topology`) across CLI and Python SDK (`MoonwaterError.{tool,step,port,hint}`).
- Added global presentation-only `--error-format <json|text>` flag (default `json`) without altering exit codes, stdout, receipts, or scientific outputs.
- Enforced tested PHI-safe diagnostics across CLI and core crates so errors never echo raw biological sequences, quality strings, or patient/sample payloads.

#### 4 New Microtools & Browser WASM Modules (14 → 18 Tools)
- `moonwater.redact` (`crates/redact`, `crates/redact-wasm`, `moonwater-abi-v1`, domain `privacy`): deterministic, grammar-preserving non-cryptographic anonymizer (*"keep the grammar, remove the biology"*) for plain-text FASTA, FASTQ, BED3+, and VCF 4.x bug reproducers using explicit `format` and `SplitMix64` `seed`, optional contig pseudonymization, deterministic per-contig coordinate shifts, and VCF INFO clearing/shape preservation (`0` external crates, `#![forbid(unsafe_code)]`; explicitly not encryption or HIPAA/GDPR certification).
- `moonwater.seq-trim` (`crates/seq-trim`, `crates/seq-trim-wasm`, `moonwater-abi-v1`, domain `sequence`): exact, fail-closed plain-text FASTQ trimmer supporting explicit `phredOffset` (`33` or `64`), fixed 5'/3' cropping (`trimLeft`/`trimRight`), exact full and partial-suffix 3' adapter cutting (`adapter3Prime`/`adapterMinOverlap`), `tail_threshold` and full right-to-left global argmax `mott` quality trimming, `minLength` filtering, and Layer-2 deterministic `--threads <N>` parallelism (expanding Layer-2 coverage to **8 microtools**; `0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater.bed-complement` (`crates/bed-complement`, `crates/bed-complement-wasm`, `moonwater-abi-v2`, domain `intervals`): deterministic 2-input (`intervals`, `genome`) exact genomic interval complement `[0, L_c) \ union_i [s_i, e_i)` against UCSC `.chrom.sizes` or SAMtools `.fa.fai` tables with `chromOrder` (`genome`/`lexicographic`) and fail-closed `chromMismatchPolicy`, unknown-contig, and out-of-bounds guardrails (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater.bed-slop` (`crates/bed-slop`, `crates/bed-slop-wasm`, `moonwater-abi-v2`, domain `intervals`): streaming `O(G + L_max)`-RAM 2-input (`intervals`, `genome`) BED3+ interval extension clamped strictly to `[0, L_c]` with optional fail-closed strand-aware 5'/3' swapping (`strandAware`), verbatim BED4+ passthrough, and reference-build guardrails (`0` external crates, `#![forbid(unsafe_code)]`).
- Shared `.chrom.sizes` / `.fa.fai` genome-table parsing and canonical contig normalization added to `moonwater-bedio` (`crates/bedio`, `0` external crates).

#### Distribution, LMIC Air-Gapped Offline Bundles & Expanded Roadmap
- Packaging & zero-friction distribution ([docs/distribution.md](docs/distribution.md)): deterministic Homebrew formula (`Formula/moonwater.rb`, `scripts/packaging/render-homebrew.py`), PyPI Trusted Publishing metadata (`python/pyproject.toml`), and automated **LMIC air-gapped offline bundles** (`scripts/build-offline-bundle.mjs`, `scripts/packaging/verify-offline.sh`, `scripts/packaging/serve-offline.py`) bundling native CLI binaries, `SHA256SUMS.txt`, and the full offline static `moonwater.dev` catalog.
- Expanded public Roadmap (`docs/roadmap.md`) through `v1.0.0` documenting Moonwater's scope criteria, three-tier evidence ladder, ecosystem stewardship, and upcoming `v0.4.0`–`v1.0.0` horizons.

#### Differential Characterization, Python SDK & Unified 18-Tool Benchmarks
- Real-tool differential characterization (`validation/differential/`, `docs/differential-characterization.md`): expanded to **35 live cases** (`22` exact agreements, `13` documented deliberate divergences, `0` failures) across 13 tools verified live against `seqkit v2.3.0`, `bedtools v2.31.1`, and `bcftools 1.19`, covering `bed-complement`, `bed-slop`, and `redact` downstream grammar/geometry invariance.
- Python SDK (`python/moonwater` v0.3.0): added typed `redact`, `seq_trim` (with `threads` and `ExecLimits`), `bed_complement`, and `bed_slop` methods on `Moonwater` and module-level exports, typed literal aliases (`RedactFormat`, `RedactQualities`, `RedactChromPolicy`, `RedactCoordinateShift`, `RedactInfoPolicy`, `PhredOffset`, `QualityTrimMode`, `ChromOrder`), full `unittest` conformance & ADR-0010 error coverage, and bumped distribution version to `0.3.0`.
- Benchmark harness & unified Apple M1 measurements (`benchmarks/run_benchmarks.py`, `crates/*/moonwater-tool.json`): added native + WASM (`moonwater-abi-v1` / `moonwater-abi-v2`) benchmarks, pure-Python stdlib reference baselines for all 4 new tools, `seq-trim` ADR-0006 `--threads` deterministic scaling sweep (8 Layer-2 tools total), and **67 unified Apple M1 benchmark entries across all 18 microtools**.
- Updated distribution version to `0.3.0` across `crates/cli`, `python/moonwater`, and browser ADR-0008 receipts (`web/src/workbench/receipt.ts`).

## [0.2.0] — 2026-12-09

Expands Project Moonwater from 11 to **14 microtools** and 5 to **6 curated
recipes**, introduces multi-input `moonwater-abi-v2` contracts (ADR-0007),
self-certifying SHA-256 provenance receipts across CLI and browser (ADR-0008),
single-pass 1-to-N fan-out recipes (ADR-0009), expanded Layer-2 deterministic
`--threads` coverage across 7 microtools (ADR-0006), a live real-tool
differential characterization suite against `seqkit`/`bedtools`/`bcftools`,
unified Apple M1 benchmarks across all 14 tools, and public Constitution v0.5,
Roadmap, Decisions, and Differential pages on `moonwater.dev`. All individual
sealed microtool contracts remain backwards-compatible at `0.1.0`.

### Added

#### Multi-Input WebAssembly ABI & 3 New Multi-Input Microtools (ADR-0007)
- `moonwater-wasm-abi` (`crates/wasm-abi`): added canonical little-endian multi-input `moonwater-abi-v2` framing (`mw_abi_version() == 2`, zero host imports; [ADR-0007](docs/decisions/0007-multi-input-contracts-and-wasm-abi-v2.md)), alongside CLI `--input-port <name>=<path>` and browser `MoonwaterAbiV2Adapter`.
- `moonwater.bed-intersect` (`crates/bed-intersect`, `crates/bed-intersect-wasm`): deterministic 2-input (`a`, `b`) BED3+ interval intersection and overlap filter (`mode`: `intersect`, `keep-a`, `exclude-a`; `0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater.vcf-bed-intersect` (`crates/vcf-bed-intersect`, `crates/vcf-bed-intersect-wasm`): streaming 2-input (`variants`, `regions`) VCF 4.x × BED3+ panel filter (`mode`: `keep`, `exclude`) with an explicit `chromMismatchPolicy` (`reject`/`ignore`) guardrail catching silent `chr1` vs `1` / `chrM` vs `MT` naming mismatches (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater.fastq-pair-check` (`crates/fastq-pair-check`, `crates/fastq-pair-check-wasm`): streaming $O(L_{\max})$-RAM 2-input (`r1`, `r2`) paired-end FASTQ lockstep synchronization auditor (`idMatching`: `illumina`/`exact`, `mismatchPolicy`: `report`/`reject`) detecting swapped mates, ID mismatches, and truncated files (`0` external crates, `#![forbid(unsafe_code)]`).

#### Single-Pass 1-to-N Fan-Out ("Tee") Recipes (ADR-0009)
- In-process bounded 1-to-N fan-out tee streaming in `moonwater run-recipe` and browser `recipeRunner` ([ADR-0009](docs/decisions/0009-single-pass-fanout-recipes.md)), emitting a deterministic canonical JSON bundle (`schemaVersion: "1"`) across all terminal sinks with zero intermediate temp files.
- 6th curated recipe: `recipes/fastq-qc-bundle.json` (`moonwater.fastq-qc-bundle`), streaming `seq-filter` concurrently into `seq-stats`, `seq-qual`, and `seq-kmer` in a single pass.

#### Self-Certifying Execution Provenance Receipts (ADR-0008)
- CLI `--receipt <FILE>` on `moonwater run` (single-input and multi-input `--input-port`) and `moonwater run-recipe`, plus offline `moonwater verify-receipt` ([ADR-0008](docs/decisions/0008-self-certifying-provenance-receipts.md)): emits privacy-safe canonical `schemaVersion: "1"` SHA-256 receipts with zero timestamps, hostnames, file paths, or execution settings (`--threads`/limits excluded, so receipts verify identically across thread counts).
- Browser workbench receipt download (`Download receipt (.json)`) and offline in-browser receipt verification panel (`Verify receipt`), byte-for-byte compatible with the `moonwater` CLI.

#### Expanded Layer-2 Deterministic Multi-Threading (ADR-0006)
- Expanded explicit `--threads <N>` deterministic intra-tool parallelism from 2 to **7 microtools** (`seq-kmer`, `seq-revcomp`, `seq-stats`, `seq-qual`, `seq-filter`, `vcf-stats`, `vcf-filter`), preserving bit-for-bit identical stdout and error precedence against `--threads 1` using pure Rust `std` under `#![forbid(unsafe_code)]`.

#### Differential Characterization, Python SDK, Benchmarks & Public Site Docs
- Real-tool differential characterization (`validation/differential/`, `docs/differential-characterization.md`): 24-case executable suite verified live against `seqkit v2.3.0`, `bedtools v2.31.1`, and `bcftools 1.19` (15 exact agreements, 9 explicitly documented deliberate divergences).
- Python SDK (`python/moonwater` v0.2.0): full 14-tool and 6-recipe parity including `run_multi`, `bed_intersect`, `vcf_bed_intersect`, `fastq_pair_check` (`FastqPairCheckResult`, `FastqFirstMismatch`), `receipt_path`, and `verify_receipt` (`ReceiptVerificationResult`, `StreamDigest`).
- Benchmark harness & unified Apple M1 measurements (`benchmarks/run_benchmarks.py`, `crates/*/moonwater-tool.json`): full 14-tool and 6-recipe coverage including `moonwater-abi-v2` multi-input WASM framing, 7-tool ADR-0006 `--threads` scaling sweeps, pure-Python stdlib baselines, ADR-0009 single-pass 1→3 fan-out vs. 3-pass sequential comparison, and 57 unified Apple M1 benchmark entries across all 14 microtools.
- Governance & public transparency on `moonwater.dev`: `CONSTITUTION.md` v0.5, `docs/roadmap.md`, all 9 Architecture Decision Records (`/about/decisions`), and the Differential Characterization report (`/about/validation/differential`) published directly on the site with zero private-repo dead links.

### Fixed
- Stabilized `moonwater-seq-kmer` `wasm32-wasip1` debug tests under Node V8 by using a compact synthetic input and `[1, 4]` thread matrix on `#[cfg(target_arch = "wasm32")]` while retaining full multi-batch stress coverage on native targets.

## [0.1.0] — 2026-12-09

Initial public experimental release of Project Moonwater: zero-dependency,
`#![forbid(unsafe_code)]`, dual-licensed (`MIT OR Apache-2.0`) Rust
bioinformatics microtools with explicit scientific contracts, portable native +
WASM + WASI builds, a unified CLI, a typed Python SDK, and a companion static
catalog with a local browser WebAssembly workbench.

> **Maturity & validation notice:** Every microtool and recipe in `v0.1.0` is
> labeled `experimental` with `scientificValidation: "not-provided"`. All
> microtools and curated recipes are cross-checked byte-for-byte against
> independent Python reference verifiers (`validation/`) on synthetic fixtures
> (component conformance only); whole-workflow scientific validation is not
> claimed.

### Added

#### Shared Zero-Dependency I/O Crates & WASM ABI
- `moonwater-seqio` (`crates/seqio`): streaming plain-text FASTA and four-line unwrapped FASTQ readers and writers (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater-bedio` (`crates/bedio`): streaming plain-text BED3+ reader and canonical BED3 writer (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater-vcfio` (`crates/vcfio`): streaming plain-text VCF 4.x header and record reader for native and WebAssembly targets (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater-wasm-abi` (`crates/wasm-abi`): isolated `moonwater-abi-v1` linear-memory FFI boundary with zero host imports.

#### 11 Shipped Microtools & Browser WASM Wrappers
- **Sequence (`0` external crates):**
  - `moonwater.seq-detect` (`crates/seq-detect`, `crates/seq-detect-wasm`): $O(1)$-space leading-byte format and compression detector (`fasta`, `fastq`, `compressed` gzip/bzip2/xz/zstd, `empty`, `unknown`).
  - `moonwater.seq-stats` (`crates/seq-stats`, `crates/seq-stats-wasm`): exact FASTA/FASTQ summary statistics (`recordCount`, lengths, N50/L50, case-insensitive base counts, GC/called counts, explicit `null` on empty input).
  - `moonwater.seq-qual` (`crates/seq-qual`, `crates/seq-qual-wasm`): exact Phred+33 / Phred+64 FASTQ quality summary (`minQ`/`medianQ`/`maxQ`, `sumQ`, `q20Bases`/`q30Bases`, sparse `qHistogram`).
  - `moonwater.seq-filter` (`crates/seq-filter`, `crates/seq-filter-wasm`): streaming FASTA/FASTQ filter by exact length and `N`-base bounds with optional FASTA line wrapping.
  - `moonwater.seq-revcomp` (`crates/seq-revcomp`, `crates/seq-revcomp-wasm`): streaming DNA/RNA IUPAC reverse-complement with case preservation and lockstep FASTQ quality reversal.
  - `moonwater.seq-kmer` (`crates/seq-kmer`, `crates/seq-kmer-wasm`): exact 2-bit-packed DNA/RNA canonical and strand-specific $k$-mer counter ($1 \le k \le 31$, explicit `skip`/`reject` ambiguous-base policy, `minCount`).
- **Intervals (`0` external crates):**
  - `moonwater.bed-merge` (`crates/bed-merge`, `crates/bed-merge-wasm`): deterministic BED3+ interval sorter and merger (`distance: 0..=1_000_000_000`, ASCII chromosome order).
  - `moonwater.bed-stats` (`crates/bed-stats`, `crates/bed-stats-wasm`): genome-wide and per-chromosome BED3+ interval statistics (union `mergedBases`, `mergedIntervalCount`, discrete lower `medianLength`).
- **Variants (`0` external crates):**
  - `moonwater.vcf-filter` (`crates/vcf-filter`, `crates/vcf-filter-wasm`): streaming VCF 4.x variant filter by `PASS`, biallelic status, strict site `variantType`, exact arbitrary-precision decimal `minQual`, orthogonal `missingQualPolicy`, and exact `chrom` match.
  - `moonwater.vcf-stats` (`crates/vcf-stats`, `crates/vcf-stats-wasm`): streaming VCF 4.x genome-wide and per-chromosome variant statistics (SNPs, Ts/Tv, indels, MNPs, multiallelic, other, `PASS` counts, sample count).
- **Compression Boundary Adapter (ADR-0004):**
  - `moonwater.gzip-decompress` (`crates/gzip-decompress`, `crates/gzip-decompress-wasm`): streaming RFC 1952 single-member gzip, multi-member gzip, and BGZF decompressor (`flate2` `rust_backend` isolated to this adapter and CLI per [ADR-0004](docs/decisions/0004-gzip-decompression-adapter-dependency.md), bounded by `max_output_bytes`).

#### 5 Curated Multi-Step Recipes (`recipes/`)
- `recipes/filter-and-stats.json` (`seq-filter` → `seq-stats`, FASTA).
- `recipes/filter-revcomp-stats.json` (`seq-filter` → `seq-revcomp` → `seq-stats`, FASTA).
- `recipes/filter-and-kmer.json` (`seq-filter` → `seq-kmer`, FASTA).
- `recipes/bed-merge-and-stats.json` (`bed-merge` → `bed-stats`, BED3+).
- `recipes/vcf-filter-and-stats.json` (`vcf-filter` → `vcf-stats`, VCF 4.x).

#### Unified `moonwater` CLI, Concurrency Layers & Offline Vendoring
- `moonwater-cli` (`crates/cli`): schema-driven `list`, `describe`, `run`, `check-recipe`, `run-recipe`, `copy` (`--with-seqio`, `--with-bedio`, `--with-vcfio`, `--with-tests`), and offline `vendor` (`--list`, `--out`, `--force`) with structured JSON errors on stderr and stable exit codes (`0`/`1`/`2`/`3`/`4`).
- Explicit opt-in `--decompress gzip` I/O boundary flag on `run` and `run-recipe` (never auto-guessed; guarded by `--max-output-bytes`).
- **Layer 1 Concurrency ([ADR-0005](docs/decisions/0005-bounded-edge-pipes-and-backpressure.md)):** in-process concurrent recipe execution over bounded recycled-chunk edge pipes with blocking backpressure and zero intermediate temp files.
- **Layer 2 Concurrency ([ADR-0006](docs/decisions/0006-deterministic-intra-tool-parallelism.md)):** explicit `--threads <N>` execution setting (`N >= 1`, default `1`, never auto-detects host CPU count) in `seq-kmer`, `seq-revcomp`, and recipes using only Rust `std` under `#![forbid(unsafe_code)]` with bit-for-bit identical output to `--threads 1`.
- Ready-to-load coding-agent skill at `skills/moonwater/SKILL.md`.

#### Zero-Dependency Typed Python SDK (`python/`)
- `python/moonwater`: pure Python 3.10+ stdlib-only, PEP 561 typed subprocess wrapper over `moonwater` covering all 11 microtools, all 5 curated recipes, `decompress="gzip"`, `ExecLimits` (including `threads`), `vendor`, explicit `None` preservation, and typed contract exceptions, backed by a stdlib `unittest` suite (`python/tests/`).

#### Companion Static Catalog, WASM Workbench & Live Recipe Runner (`web/`)
- Searchable static Vite + React + TypeScript catalog of all 11 versioned tool contracts and 5 curated recipes with an inspectable **Source** tab, isolated Web Worker WASM workbench, live browser recipe runner, and automated catalog sealing (`scripts/seal-catalog.mjs`).

#### Benchmarks, Verification & Supply-Chain Protections
- Reproducible zero-dependency benchmark harness (`benchmarks/run_benchmarks.py`, `benchmarks/wasm_bench.mjs`) measuring native CLIs, ADR-0005 recipe execution strategies, ADR-0006 `--threads` scaling with SHA-256 verification, and WASM compile/copy/execute breakdowns—with unified Apple M1 (`rustc 1.97.0`) `standard` benchmarks sealed across all 11 tool manifests.
- Zero-dependency atomic manifest updater (`scripts/apply-benchmarks.py`) with strict catalog-schema validation (`--dry-run`, `--check`, `--tools`, `--require-all`).
- Constitution Article 10 dependency boundary guard (`scripts/ci/check-deps.py`), Node `wasm32-wasip1` test runner (`scripts/wasi-runner.mjs`), independent Python reference verifiers (`validation/`), SHA-pinned GitHub Actions workflows, and automated native CLI release tarballs + `SHA256SUMS.txt` (`.github/workflows/release.yml`).
