# ADR-0022: `v1.6+` Local Compiled Recipe Artifacts, Offline MCP Server, and Deterministic Agent Protocol Benchmark

- **Date:** 2026-12-20
- **Status:** Accepted
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/cli/src/{compile_recipe,mcp,lib,main,vendor}.rs`, `crates/cli/tests/`, `benchmarks/agent_eval/`, `docs/{decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server,roadmap,for-agents}.md`, `skills/moonwater/SKILL.md`, `web/src/pages/roadmapTracks.ts`, `README.md`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 8 (Recipes and Reference Assets), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), 12 (Versioning & Human Authority), and 13 (Compiled Recipes and the Evidence Catalog)

## 1. Context

Project Moonwater ships **42 microtools across 9 domains** (**32 `released` Tier A tools frozen at `1.0.0`** and **10 `experimental` tools at `0.1.0`** pending Gate 6 human graduation), **32 zero-host-import streaming WebAssembly modules** (`moonwater-stream-v1`), **16 curated recipes** (12 `released` `1.0.0` + 4 `experimental` `0.1.0`), and **40 Lean 4 specification theorems**. With the post-`v1.3.0` new-tool freeze active and the `v1.4.0`/`v1.5.0` installation, CLI ergonomics, workbench UX, and workflow subworkflow foundations in place ([ADR-0021](0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md)), two `v1.6+` platform extensions listed in [docs/roadmap.md](../roadmap.md) are ready to ship without adding any new microtool domains or external dependencies:

1. **Local compiled recipe artifacts (`moonwater compile-recipe`, Constitution Article 13 Phase D):** Researchers, clinical engineering teams, and air-gapped LMIC labs needed a local, offline path to turn a validated, version-pinned `recipe.json` into a single inspectable standalone Cargo workspace and target-specific native, WASI, or zero-import WASM artifact with explicit build provenance and reference-equivalence verification.
2. **Official offline Model Context Protocol (MCP) server (`moonwater mcp`):** Desktop and IDE AI agents benefit from a native, strictly offline, path-sandboxed JSON-RPC 2.0 stdio server exposing Moonwater's catalog, schemas, DAG checks, bounded execution, PHI-safe redaction, receipt verification, source vendoring, and recipe compilation—without shelling out to ad hoc pipelines or introducing external SDK dependencies.
3. **Deterministic MCP protocol & policy benchmark (`benchmarks/agent_eval/run_agent_benchmark.py`):** Protocol safety, port-typing enforcement, silent-bug detection against naive shell baselines, PHI-safe error recovery, receipt tamper detection, and compiled-recipe equivalence require a reproducible, stdlib-only verification harness.

## 2. Decisions

### 2.1 Non-Negotiable Guardrails

- **Post-`v1.3.0` new-tool freeze preserved:** Zero new microtools. All **42** sealed microtools and **16** curated recipes remain unchanged; the **10** `0.1.0` tools remain `experimental` pending human Gate 6 graduation approval under Constitution Article 12.
- **Zero new external dependencies (Article 10):** `Cargo.lock` adds zero crates and continues to contain only the 6 pre-approved pure-Rust crates used by ADR-0004/ADR-0012/ADR-0019 compression, BAM, and BCF2 adapters (`adler2` 2.0.1, `cfg-if` 1.0.5, `crc32fast` 1.5.6, `flate2` 1.1.11, `miniz_oxide` 0.9.1, `simd-adler32` 0.3.10). Both `moonwater mcp` and `benchmarks/agent_eval/run_agent_benchmark.py` use zero external libraries (pure Rust `std` and Python stdlib respectively).
- **`#![forbid(unsafe_code)]`, offline-only, and honest validation claims (Articles 2, 3, 11):** Neither `compile-recipe` nor `mcp` opens network sockets, downloads assets, emits telemetry, or alters scientific semantics. Every tool, recipe, compiled artifact, and benchmark report preserves `scientificValidation: "not-provided"`.

### 2.2 Local Compiled Recipe Artifacts (`moonwater compile-recipe`, Article 13 Phase D)

`moonwater compile-recipe <recipe.json> --out <DIR>` validates a version-pinned recipe, emits an inspectable standalone Cargo workspace alongside `COMPILED_RECIPE_MANIFEST.json`, and optionally compiles it locally:

- **Supported targets & profiles:** `--target native|wasm32-unknown-unknown|wasm32-wasip1`, `--profile release|dev`, `--emit-only` (generate workspace + manifest without invoking Cargo), `--offline` (default; passes offline resolution semantics), `--target-dir <DIR>`, `--force`, `--json`.
- **Reference equivalence & diagnostic inspection:** `--verify-input <FILE>` and repeatable `--verify-input-port <NAME>=<FILE>` cross-check compiled-artifact output against unfused reference recipe execution. The emitted compiled binary accepts `--inspect-intermediates <DIR>` as an explicit diagnostic mode to inspect intermediate step outputs without forcing intermediate materialization in production runs.
- **Honest dataflow plan (no false universal zero-overhead fusion claim):** Following Constitution Article 13 and [ADR-0016](0016-placement-aware-recipe-execution-and-dataflow-profiles.md), generated workspaces and `COMPILED_RECIPE_MANIFEST.json` explicitly distinguish intra-wave `StreamEdge` bounded-pipe streaming from `StageCut` buffers required by sorting, global reductions, incompatible layouts, or branching topologies. Linking steps into a single binary or WASM module is not represented as universal zero-overhead algorithmic fusion.
- **Offline dependency tiers:**
  - **Pure-`std` recipes** (composed exclusively from zero-dependency tools) emit and compile **100% air-gapped with zero external crates**.
  - **ADR-0004 `flate2`-backed recipes** (involving `gzip-decompress`, `bgzf-compress`, `bam-*`, `bcf-to-vcf`, or `vcf-to-bcf`) require only the **6 pre-approved pure-Rust crates** (`adler2`, `cfg-if`, `crc32fast`, `flate2`, `miniz_oxide`, `simd-adler32`) in the local Cargo cache.
- **Manifest & component preservation:** `COMPILED_RECIPE_MANIFEST.json` records the logical recipe identity and digest, pinned component versions and resolved configs, target/ABI/profile, cache key digest, artifact SHA-256 (when built), `StreamEdge`/`StageCut` plan, and `scientificValidation: "not-provided"`.

### 2.3 Official Offline MCP Stdio Server (`moonwater mcp`)

`moonwater mcp` is a zero-dependency, `#![forbid(unsafe_code)]`, strictly offline Model Context Protocol (MCP) JSON-RPC 2.0 server over stdio:

- **Wire framing:** Supports both newline-delimited JSON-RPC and `Content-Length:` header framing on stdin/stdout.
- **Execution guardrails & sandboxing:**
  - `--root <DIR>` sandboxes all filesystem reads and writes strictly beneath the declared directory.
  - `--read-only` disables mutating/side-effecting actions (`moonwater_vendor_tool`, `moonwater_compile_recipe`, and output writes).
  - `--max-inline-bytes <BYTES>` bounds inline response payloads so large bioinformatics outputs cannot blow up client context windows.
- **4 MCP resources:**
  - `moonwater://catalog/tools` — compact catalog summary of all 42 built-in tools
  - `moonwater://catalog/recipes` — catalog listing of all 16 curated recipes
  - `moonwater://catalog/tool/<id>` — full tool contract, `configSchema`, `resolvedDefaults`, ports, and complexity
  - `moonwater://recipes/<id-or-slug>` — pinned recipe manifest JSON
- **10 MCP tools:**
  - `moonwater_doctor` — offline privacy-safe self-check (catalog registry, NIST SHA-256 vectors, in-memory `seq-stats` receipt round-trip)
  - `moonwater_list_tools` — list built-in microtools, domains, ports, ABIs, and maturity
  - `moonwater_describe_tool` — inspect exact `configSchema`, defaults, ports, and semantic contracts for one tool
  - `moonwater_check_recipe` — validate pinned versions, configs, ports, and acyclic DAG topology
  - `moonwater_run_tool` — bounded local microtool execution with explicit config, ports, and opt-in decompression
  - `moonwater_run_recipe` — bounded local linear, fan-out, and multi-port DAG recipe execution
  - `moonwater_verify_receipt` — offline [ADR-0008](0008-self-certifying-provenance-receipts.md) SHA-256 provenance receipt verification
  - `moonwater_redact_reproducer` — deterministic local PHI-safe bug-reproducer scrubbing (non-cryptographic; explicit `seed`)
  - `moonwater_vendor_tool` — emit clean, zero-dependency `shadcn/ui`-style Rust source inside `--root`
  - `moonwater_compile_recipe` — emit/compile a standalone recipe workspace inside `--root`

### 2.4 Deterministic MCP Protocol & Policy Benchmark (`benchmarks/agent_eval/run_agent_benchmark.py`)

A 12-task deterministic stdlib Python harness exercises `moonwater mcp` directly over stdio to measure:

- **Pipeline assembly & port typing** (schema discovery, multi-port wiring, format-resolved port rules)
- **5 silent-bug detections vs. naive shell baseline** (fail-closed rejection of silent failure modes such as contig naming mismatches, mate swaps, or unnormalized/compressed inputs)
- **PHI-safe error recovery & scrubbing** (structured [ADR-0010](0010-error-contract-v2.md) diagnostics without raw sequence leaks, plus deterministic `moonwater_redact_reproducer` recovery)
- **Receipt tamper detection & compiled-recipe equivalence** (offline `moonwater_verify_receipt` tampering checks and compiled-vs-reference parity)

This harness is **strictly a deterministic MCP protocol & policy benchmark**. It is **not** an LLM reasoning benchmark and **not** biological or clinical validation.

## 3. Parked Non-Goals

The following items remain explicitly parked or permanently out of scope:

- **Hosted cloud recipe build service** (Constitution Article 13 — local compilation remains the sole shipped path)
- **CRAM 3.0 / 3.1 codec** ([ADR-0012](0012-optional-format-adapters-evaluation.md))
- **Heuristic UMI duplex/simplex consensus calling** (`fgumi`/`fgbio` boundary)
- **General ML frameworks / additional model runners** (ONNX, GBDT, CNNs — Constitution Article 7)
- **Tier C aligners, basecallers, and statistical variant callers** (`BWA-MEM`, `Minimap2`, `STAR`, `Dorado`, `GATK`, `Mutect2`, `DeepVariant`, `hap.py`/`rtg vcfeval`)

## 4. Consequences & Honest Verification Limits

- **No scientific-contract drift:** Zero edits to sealed microtool semantics, `recipes/*.json`, or ADR-0008 receipt schemas. All 42 tools and 16 recipes keep `scientificValidation: "not-provided"`, and all 10 `0.1.0` tools remain `experimental` pending human Gate 6 graduation.
- **No false fusion or benchmark claims:** `compile-recipe` explicitly labels `StreamEdge` bounded-pipe streaming versus `StageCut` buffers in `COMPILED_RECIPE_MANIFEST.json`, and `benchmarks/agent_eval/run_agent_benchmark.py` reports deterministic protocol/policy conformance rather than LLM accuracy or clinical Assay/PQ validity.
- **Air-gapped boundary precision:** Pure-`std` compiled recipes build with zero external crates offline, whereas ADR-0004 `flate2`-backed recipes rely on the 6 pre-approved pure-Rust crates already present in the local Cargo cache.
- **Open items outside this ADR:** Release-run matrix verification (`ubuntu-24.04-arm`, `macos-15`, `windows-2022`), live `> 1 GiB` Chrome disk-sink benchmarking, `v1.5.0` public real-data corpus burn-in, and the human Gate 6 `0.1.0 → 1.0.0` graduation ADR remain separate milestones.
