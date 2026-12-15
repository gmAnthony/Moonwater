# ADR-0016: Placement-Aware Recipe Execution, Declarative Microtool Data-Flow Profiles, and Visual Stream Telemetry

- **Date:** 2026-12-14
- **Status:** Accepted (Approved by maintainer, 2026-12-14)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `docs/decisions/0016-*`, `crates/*/moonwater-tool.json`, `crates/*/src/{lib,main}.rs`, `formal/lean/Moonwater/RecipeDag.lean`, `crates/cli/src/{pipe,registry,sha256,main}.rs`, `crates/wasm-abi/src/lib.rs`, `crates/*-wasm/src/lib.rs`, `packages/moonwater-wasm/src/*`, `web/src/{catalog,components,workbench,composer,pages}/*`, `scripts/seal-catalog.mjs`, `benchmarks/`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1, 2, 4, 5, 6, 9, 10, 11, 12, and 13

## 1. Context

Across `v0.1.0`–`v1.0.0`, Project Moonwater established four foundational execution guarantees:

1. **Edge-owned bounded streaming on 1-input trees** ([ADR-0005](0005-bounded-edge-pipes-and-backpressure.md), [ADR-0009](0009-single-pass-fanout-recipes.md)) via `bounded_pipe` and `bounded_fanout` in `crates/cli/src/pipe.rs`.
2. **Deterministic intra-tool `--threads <N>` parallelism** ([ADR-0006](0006-deterministic-intra-tool-parallelism.md)) across 8 tools.
3. **Deadlock-free multi-port acyclic DAG execution** ([ADR-0011](0011-multi-port-recipes-and-dag-execution.md)) backed by Lean 4 theorems in `formal/lean/Moonwater/RecipeDag.lean`.
4. **Zero-host-import streaming WebAssembly (`moonwater-stream-v1`)** ([ADR-0013](0013-streaming-wasm-abi-and-environment-aware-execution.md)) across 18 `.wasm` modules and `@moonwater/wasm` ([ADR-0014](0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md)).

Because CI already proves bit-for-bit chunk-size invariance (`1 B == 13 B == 64 KiB == single_shot`) and thread-count invariance (`1T == NT`) under [Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees), buffer sizes, queue depths, wave boundaries, and thread allocation are strictly **execution settings**—they can be optimized dynamically from placement inside a recipe without altering scientific results or [ADR-0008](0008-self-certifying-provenance-receipts.md) provenance receipts.

However, a mechanical-sympathy audit of the `v1.0.0` native CLI, `@moonwater/wasm` SDK, and browser Worker execution paths identifies **six concrete buffer-sizing, message-passing, and intermediate-materialization bottlenecks** that risk exhausting RAM or starving downstream stages on real multi-gigabyte recipes:

### 1.1 All-or-Nothing DAG Materialization Cliff

In `crates/cli/src/registry.rs` (`run_recipe_with_pipe`, `run_recipe_dag_single_input`, `run_recipe_multi`), **any** recipe declaring `"inputs"` or having any step with `in-degree >= 2` bypasses `bounded_pipe` streaming completely and materializes every intermediate step's entire output into an in-memory `Vec<u8>`.

- In `recipes/nanopore-methylation-probe-prep.json`, `expand_probes` (`moonwater.bed-slop`) produces a small target BED (`targets` port), while `pileup` (`moonwater.bam-mod-pileup` on a multi-GB Nanopore BAM) emits a multi-gigabyte genome-wide bedMethyl stream into `map_probes.values` before `sample_probes`. There is no reconverging diamond cycle here, yet `pileup` materializes its entire output in RAM before `map_probes` reads byte 0.
- Similarly, in `recipes/clinical-panel-bam-vcf-qc.json`, the 4-step variant spine (`norm_vcf -> filter_vcf -> intersect.variants -> variant_qc`) materializes full intermediate VCF buffers even though `merge_panel` only needs to complete before `intersect.regions` and `panel_depth.targets`.
- [ADR-0011](0011-multi-port-recipes-and-dag-execution.md) did this to prevent circular-wait deadlocks on reconverging diamonds (`A -> {L, R} -> J`) when join `J` drains one port to EOF before reading the other. A placement-aware **stage-cut planner** only needs to materialize **build/index ports and diamond cut-edges** while streaming every **probe-port spine** concurrently over bounded pipes.

### 1.2 WASM Step-to-Step Intermediate Heap Accumulation

In `packages/moonwater-wasm/src/recipe.ts` (`runMoonwaterRecipe`) and `web/src/workbench/adapter.ts` (`executeStream`), even when two adjacent steps both export `moonwater-stream-v1` (e.g., `gzip-decompress -> seq-filter -> seq-stats`), step 1 runs to completion first, pushing every emitted output slice into `outputChunks: Uint8Array[]` and wrapping `new Blob(outputChunks)` in JS heap RAM before step 2 starts.

- Decompressing a 1.5 GiB `.fastq.gz` into 6 GiB of FASTQ forces `outputChunks` to hold 6 GiB in Worker memory (crashing the browser tab) even though `seq-filter` and `seq-stats` each require `O(1)` working memory.
- Furthermore, when `outputTotalBytes <= STREAM_INLINE_OUTPUT_LIMIT_BYTES` (`32 MiB`), `adapter.ts` and `web/src/workbench/calibration.worker.ts` allocate up to three copies (`outputChunks`, `concatChunks`, and `.slice().buffer` for `postMessage` transfer).

### 1.3 Browser Main-Thread ↔ Worker Ping-Pong and `postMessage` Storms

In `web/src/workbench/useRecipeRunner.ts`, `web/src/workbench/recipeRunner.ts`, and `web/src/workbench/calibration.worker.ts` (as well as `web/src/composer/useMixedComposerRunner.ts`):

- `runRecipePipeline` runs its step loop on the **UI main thread**. For every step `i`, it slices and posts `moduleBytes` to `'prepare'` (recompiling `.wasm` from scratch without a Worker-side `WebAssembly.Module` cache), transfers step `i`'s input into the Worker, transfers step `i`'s output back to the main thread, and transfers that same payload back into the Worker for step `i + 1`.
- `calibration.worker.ts` emits `{ type: 'progress' }` via `postMessage` on **every chunk**, resetting `window.setTimeout` and triggering a full `steps` snapshot clone + React `setState` on every boundary crossing. Under smaller chunks (`64–256 KiB`) on multi-GB datasets, this creates tens of thousands of redundant IPC round-trips and UI renders.

### 1.4 Per-Chunk WASM Linear-Memory Allocation Churn

Inside `crates/wasm-abi/src/lib.rs` (`StreamSession::push` and `stream_push_slice`) and all 18 streaming `*-wasm` wrapper crates, every `mw_stream_push` allocates a fresh `Vec::new()`, grows it through repeated `dlmalloc` reallocations inside 32-bit WASM linear memory, overwrites the `OUTPUT` `RefCell<Vec<u8>>`, and drops the previous chunk buffer on the next push.

### 1.5 Native CLI Boundary Buffer Mismatches, Per-Line Mutex Hashing, and Non-Recycled Fan-Out Buffers

- **Boundary buffer mismatch (`8 KiB` vs. `64 KiB` / `256 KiB`):** File and stdio boundaries in `crates/cli/src/main.rs` (and standalone tool CLIs) use Rust's default `8 KiB` `BufReader::new` / `BufWriter::new`, requiring 8 syscalls to fill a `64 KiB` edge pipe chunk and 32 syscalls to fill a `256 KiB` [ADR-0006](0006-deterministic-intra-tool-parallelism.md) batch.
- **Inverted `HashingWriter` layering & per-line mutex locks:** With `--receipt`, `HashingWriter` in `crates/cli/src/sha256.rs` wraps a `BufWriter` rather than sitting underneath a `256 KiB` `BufWriter`, and `SharedHashingBufReader::consume` acquires an `Arc<Mutex<(Sha256, u64)>>` lock on every line `consume()` call—turning millions of 40-byte records into millions of mutex locks and tiny SHA-256 updates.
- **`FanoutWriter` allocation churn & tight asymmetric slack:** Unlike `PipeWriter` (which recycles `Vec<u8>` buffers via `recycle_rx`), `FanoutWriter` in `crates/cli/src/pipe.rs` allocates a new `64 KiB` `Vec<u8>` + `Arc` per chunk (`16,384` heap allocations per GiB). Meanwhile, default `16 × 64 KiB = 1 MiB` slack stalls lightweight `O(1)` siblings (`seq-stats`, `seq-qual`) behind `heavy` consumers (`seq-kmer` hash-table resizes) even though deeper `Arc` queue slack shares a **single** byte buffer across all `K` sinks.

### 1.6 Placement-Blind `--threads <N>` Oversubscription

In `crates/cli/src/registry.rs`, passing `--threads N` uniformly to all concurrent stages in a fan-out or streaming tree spawns `S * N + S` threads competing for `N` cores (for example, 36 active threads on an 8-core host in `recipes/fastq-qc-bundle.json`) while multiplying thread-local `HashMap`s and `2 * N * 256 KiB` batch buffers on lightweight stages that are already I/O-bound.

---

## 2. Decisions

### 2.1 Decision 1: Preserve Standalone Plug-and-Play Simplicity + Publish Declarative `dataFlow` Profiles

Moonwater's core thesis ([CONSTITUTION.md](../../CONSTITUTION.md) Articles 6, 10, 11) is that every microtool can be copied, vendored, or dropped into an external pipeline (`shadcn/ui` style) without adopting Moonwater's orchestrator. Placement-aware optimization **must never compromise that isolation**:

1. **Zero orchestrator coupling in scientific-core crates (`crates/<tool>/src/lib.rs`):**
   - Core microtool libraries remain pure synchronous `BufRead -> Write` transforms/reducers (plus internal push decoders where needed for `moonwater-stream-v1`) with **zero** internal queues, **zero** recipe-placement awareness, **zero** external dependencies, and `#![forbid(unsafe_code)]`.
   - External callers plugging a single microtool into Unix pipes, Nextflow, Snakemake, Python, Rust, or custom JS apps retain full ownership of cross-component buffering and scheduling.
2. **Mechanical sympathy out of the box for standalone consumers:**
   - Standalone CLI binaries (`crates/*/src/main.rs`) and `crates/cli/src/main.rs` upgrade boundary `BufReader`/`BufWriter` buffers to `256 KiB` (`BOUNDARY_IO_BUF_BYTES = 256 * 1024`).
   - Direct Rust library crate docstrings state whether callers should pass a buffered `Write` (e.g. `BufWriter`) on transform paths.
   - Standalone `.wasm` modules automatically inherit reusable linear-memory scratch output buffers via `crates/wasm-abi` without changing any exported symbol.
3. **Additive Declarative `dataFlow` Profile (`1.x` SemVer minor-compatible under [ADR-0015](0015-v1-0-0-contract-freeze-and-ecosystem-publication.md)):**
   - Every microtool declares an optional, purely descriptive `dataFlow` metadata block—never affecting scientific outputs or requiring orchestrator coupling—published in three synchronized places:
     1. A concise `//! Data-flow:` note in the microtool's copyable `src/lib.rs` header comment.
     2. An additive `dataFlow` object in `crates/*/moonwater-tool.json`, `moonwater describe --json`, and catalog `documents.json`.
     3. A structured **Data-Flow Profile** callout inside each tool's **Contract** tab on `moonwater.dev`.
   - Schema of `dataFlow`:
     - `memoryClass`: `"O(1)-streaming" | "O(targets)-bounded-state" | "full-reference-or-sort"` (extending [ADR-0013](0013-streaming-wasm-abi-and-environment-aware-execution.md) §2.2 across all 33 tools).
     - `inputPorts`: ordered array `{ port: string, role: "stream-probe" | "materialize-index" | "materialize-all" | "lockstep-stream" }`, specifying required ingestion order (matching `mw_stream_port_order()` where streaming is exported) and whether each port can stream incrementally (`stream-probe`), must reach EOF first to build an index (`materialize-index`), must be fully materialized (`materialize-all`), or advances in lockstep (`lockstep-stream`).
     - `emission`: `"incremental-records" | "on-port-eof" | "summary-at-finish" | "early-prefix"`.
     - `pipelineBreaker`: `boolean` (`true` when downstream cannot receive byte 0 until a port finishes—e.g. global sort in `moonwater.bed-merge` or reservoir completion in `moonwater.bed-sample`).
     - `volumeProfile`: `"expanding" | "preserving" | "filtering" | "fixed-summary"` (execution hint describing expected output-to-input byte ratio).
     - `computeWeight`: `"light" | "moderate" | "heavy"` (strictly execution-only hint for thread-budget allocation).
     - `hostGuidance`: concise 1–2 sentence guidance for external pipeline builders (port drain order, backpressure/expansion behavior, recommended boundary buffer size).

#### Archetype Classification of All 33 Shipped Microtools

| Archetype | Memory Class & Port Roles | Emission & Breaker | Volume & Compute Weight | Shipped Microtools |
| --- | --- | --- | --- | --- |
| **1. Single-Input Streaming Transforms** | `O(1)-streaming` (`redact`/`bed-windows` `O(targets)-bounded-state`); 1 `stream-probe` port (`bed-windows`: `genome` `materialize-index`) | `incremental-records`, `pipelineBreaker: false` | `filtering`: [seq-filter](../../specs/tools/seq-filter-v1.md), [vcf-filter](../../specs/tools/vcf-filter-v1.md), [seq-trim](../../specs/tools/seq-trim-v1.md), [gff-to-bed](../../specs/tools/gff-to-bed-v1.md), [bgzf-compress](../../specs/tools/bgzf-compress-v1.md); `preserving`: [seq-revcomp](../../specs/tools/seq-revcomp-v1.md), [redact](../../specs/tools/redact-v1.md); `expanding`: [gzip-decompress](../../specs/tools/gzip-decompress-v1.md), [bed-windows](../../specs/tools/bed-windows-v1.md) | 9 tools (`light`/`moderate`; `bgzf-compress` `heavy`) |
| **2. Single-Input Streaming Reducers & Prefix Detectors** | `O(1)-streaming` (`bam-stats`, `seq-qual`, `vcf-stats`, `seq-detect`) or `O(targets)-bounded-state` (`seq-kmer`, `seq-stats`, `bed-stats`, `gff-stats`) | `summary-at-finish` (or `early-prefix` for [seq-detect](../../specs/tools/seq-detect-v1.md)), `pipelineBreaker: false` | `fixed-summary`; `light`–`moderate` ([seq-kmer](../../specs/tools/seq-kmer-v1.md) `heavy`) | [seq-stats](../../specs/tools/seq-stats-v1.md), [seq-qual](../../specs/tools/seq-qual-v1.md), [seq-kmer](../../specs/tools/seq-kmer-v1.md), [seq-detect](../../specs/tools/seq-detect-v1.md), [bed-stats](../../specs/tools/bed-stats-v1.md), [vcf-stats](../../specs/tools/vcf-stats-v1.md), [gff-stats](../../specs/tools/gff-stats-v1.md), [bam-stats](../../specs/tools/bam-stats-v1.md) |
| **3. Single-Input Sort / Pileup / Reservoir Pipeline Breakers** | `full-reference-or-sort` (`bed-merge`) or `O(targets)-bounded-state` (`bam-mod-pileup` streaming `alignments`, `bed-sample` `K * L_max`) | `on-port-eof`, `pipelineBreaker: true` | `preserving` ([bam-mod-pileup](../../specs/tools/bam-mod-pileup-v1.md), `heavy`) / `filtering` ([bed-merge](../../specs/tools/bed-merge-v1.md), [bed-sample](../../specs/tools/bed-sample-v1.md); `light`–`moderate`) | [bam-mod-pileup](../../specs/tools/bam-mod-pileup-v1.md), [bed-merge](../../specs/tools/bed-merge-v1.md), [bed-sample](../../specs/tools/bed-sample-v1.md) |
| **4. Asymmetric 2-Input Index-Then-Stream Transforms** | `O(targets)-bounded-state` (or `full-reference-or-sort` for FASTA-indexed `vcf-normalize`, `bed-nuc`); `materialize-index` port first, `stream-probe` port second | `incremental-records` once index port reaches EOF, or `on-port-eof` (`pipelineBreaker: true` for [bed-map](../../specs/tools/bed-map-v1.md), [bed-nuc](../../specs/tools/bed-nuc-v1.md)) | `preserving` / `filtering` / `expanding` (`bed-nuc`); `light`–`moderate` | [vcf-bed-intersect](../../specs/tools/vcf-bed-intersect-v1.md) (`regions`, `variants`), [bed-map](../../specs/tools/bed-map-v1.md) (`targets`, `values`), [bed-slop](../../specs/tools/bed-slop-v1.md) (`genome`, `intervals`), [chrom-rename](../../specs/tools/chrom-rename-v1.md) (`aliases`, `input`), [vcf-normalize](../../specs/tools/vcf-normalize-v1.md) (`reference`, `variants`), [bed-nuc](../../specs/tools/bed-nuc-v1.md) (`reference`, `intervals`) |
| **5. Asymmetric 2-Input Index-Then-Stream Reducers** | `O(targets)-bounded-state`; `materialize-index` port first, `stream-probe` port second | `summary-at-finish`, `pipelineBreaker: false` on probe port | `fixed-summary`; `moderate`–`heavy` | [bam-depth](../../specs/tools/bam-depth-v1.md) (`targets`, `alignments`), [bam-allele-counts](../../specs/tools/bam-allele-counts-v1.md) (`sites`, `alignments`), [mlp-infer](../../specs/tools/mlp-infer-v1.md) (`model`, `features`) |
| **6. Lockstep / Dual-Materialized 2-Input Tools** | `O(1)-streaming` lockstep ([fastq-pair-check](../../specs/tools/fastq-pair-check-v1.md): `r1`, `r2` `lockstep-stream`) or `full-reference-or-sort` ([bed-complement](../../specs/tools/bed-complement-v1.md), [bed-intersect](../../specs/tools/bed-intersect-v1.md), [vcf-concordance](../../specs/tools/vcf-concordance-v1.md): `materialize-all` / `materialize-index`) | `on-port-eof` / `summary-at-finish`, `pipelineBreaker: true` (`fastq-pair-check` `pipelineBreaker: false`) | `filtering` / `expanding` / `fixed-summary`; `light`–`moderate` | [fastq-pair-check](../../specs/tools/fastq-pair-check-v1.md), [bed-complement](../../specs/tools/bed-complement-v1.md), [bed-intersect](../../specs/tools/bed-intersect-v1.md), [vcf-concordance](../../specs/tools/vcf-concordance-v1.md) |

---

### 2.2 Decision 2: Wave-Decomposed Stage-Cut DAG Streaming & Lean 4 Proof Extension

Replace the binary split between "streaming trees" and "fully materialized DAGs" with a **Wave-Decomposed Stage-Cut Planner** deterministic across native CLI, `@moonwater/wasm`, and browser Workers:

1. **Edge Classification (`StageCut` vs. `StreamEdge`):**
   Given a validated acyclic recipe DAG `G = (V, E)`:
   - An edge `e = (u, fromPort) -> (v, toPort)` MUST be marked `StageCut` (materialized between waves) if any of the following holds:
     1. `(v, toPort)` has `role != "stream-probe"` in `v`'s `dataFlow.inputPorts` (e.g., `materialize-index`, `materialize-all`, or `lockstep-stream`),
     2. `u` is a `pipelineBreaker: true` step whose downstream wave benefits from clean materialization or `v` has `in-degree(G) >= 2` where `u` also feeds another wave,
     3. Placing `e` inside the same wave as `v` would give any node `in_degree_in_wave > 1`, violate wave convexity (a path through an earlier wave cannot re-enter an upstream node of the same wave), or connect two branches of a reconverging diamond inside one wave.
   - Otherwise, `e` is a **`StreamEdge`** feeding `v`'s `stream-probe` port concurrently within the same wave (`wave(u) == wave(v)`).
2. **Demand-Driven Wave Assignment:**
   - Compute longest-`StageCut`-path depth `wave(v)` from recipe roots, then apply **demand-driven pull alignment**: an external-input or single-consumer streaming root with no `StageCut` outgoing constraint shifts forward to match its `StreamEdge` consumer's `wave(v)`.
   - Thus external multi-GB BAM or FASTQ readers **never start early** into a buffer; they begin reading directly inside Wave `w` only after all Wave `< w` index/panel inputs (`targets`, `regions`, `sites`, `aliases`, `reference`, `model`) are already built!
3. **Intra-Wave Streaming Trees:**
   - Within each Wave `w`, every connected component of `StreamEdge`s has **at most one `StreamEdge` entering any node** (`in_degree_in_wave <= 1`), forming one or more **disjoint single-root directed streaming trees** (`bounded_pipe` / `bounded_fanout` on native CLI; lockstep multi-instance `moonwater-stream-v1` on WASM).
   - Reference-counted `Arc<[u8]>` / Worker-local buffers carry `StageCut` outputs from Wave `< w` to Wave `w` and drop immediately when `remaining_consumers == 0`.
4. **Concrete Examples:**
   - `moonwater.fastq-qc-bundle`: Single Wave 0 (`seq-filter -> {seq-stats, seq-qual, seq-kmer}`) — zero materialization, identical to [ADR-0009](0009-single-pass-fanout-recipes.md).
   - `moonwater.nanopore-methylation-probe-prep`:
     - *Wave 0:* `expand_probes` (`bed-slop` on `probes` + `genome`) materializes `StageCut` edge `expand_probes.slopped -> map_probes.targets`.
     - *Wave 1:* `pileup` (`bam-mod-pileup` on multi-GB `alignments`) streams directly into `map_probes.values` -> `sample_probes.intervals` in **`O(chunkBytes)` intermediate edge RAM** instead of materializing gigabytes of bedMethyl text.
   - `moonwater.clinical-panel-bam-vcf-qc`:
     - *Wave 0:* `merge_panel` (`bed-merge`) materializes `StageCut` edges to `panel_depth.targets` and `intersect.regions`; `norm_vcf` (`vcf-normalize`, holding FASTA reference) materializes `StageCut` edge to `filter_vcf.variants` (or streams downstream once reference is indexed).
     - *Wave 1:* `panel_depth` streams multi-GB `alignments` against materialized `targets`, while `filter_vcf -> intersect.variants -> variant_qc` streams VCF records concurrently over bounded pipes.
   - *Reconverging Diamond (`A -> {L, R} -> J`):* Either `L -> J` or `R -> J` (or `A`'s build branch) is cut into Wave `w - 1 -> w`, eliminating circular wait by construction.
5. **Formal Lean 4 Proof Extension (`formal/lean/Moonwater/RecipeDag.lean`):**
   - Extend the zero-dependency, zero-`sorry`, zero-axiom Lean 4 specification model ([Formal Verification](../formal-verification.md)) with a wave-assigned DAG model (`WavePlan`), proving:
     1. `wavePlan_stageCut_strict`: Every `StageCut` edge satisfies `wave(e.src) < wave(e.dst)`.
     2. `wavePlan_streamEdge_same_wave`: Every `StreamEdge` satisfies `wave(e.src) = wave(e.dst)`.
     3. `wavePlan_stream_in_degree_le_one`: Every wave subgraph restricted to `StreamEdge`s has `in_degree <= 1` per node (reducing intra-wave deadlock freedom to [ADR-0009](0009-single-pass-fanout-recipes.md) finite directed trees).
     4. `wavePlan_all_stageCuts_ready` & `wavePlan_terminates`: Executing waves `0 .. maxWave` guarantees every `StageCut` input to Wave `w` is materialized prior to launching Wave `w` and all steps complete in finite waves with zero circular wait.
6. **Bit-for-Bit Scientific & Error-Precedence Equivalence ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees)):**
   - Wave-decomposed execution must produce **byte-for-byte identical outputs**, **identical ADR-0008 receipts**, and **identical ADR-0010 primary error precedence** (checked against the topological sequential oracle `run_recipe_buffered` / `run_recipe_multi` across arbitrary chunk sizes and `--threads N`).

---

### 2.3 Decision 3: Placement-Aware Native CLI & WASM Mechanical-Sympathy Execution

#### 2.3.1 Native CLI & `crates/cli` Pipe Mechanics

1. **Aligned `256 KiB` External I/O & Inverted Hashing Stack (`crates/cli/src/{main,sha256}.rs`, standalone tool `main.rs`):**
   - Increase file/stdio boundary buffers from Rust's `8 KiB` default to `256 KiB` (`BufReader::with_capacity(262_144, ...)` and `BufWriter::with_capacity(262_144, ...)`), matching [ADR-0006](0006-deterministic-intra-tool-parallelism.md) `BATCH_TARGET_BYTES = 256 KiB` and aligning cleanly with `64 KiB` BGZF blocks.
   - Layer output hashing *underneath* buffering (`BufWriter::with_capacity(262_144, HashingWriter::new(out))`) so SHA-256 receives contiguous `256 KiB` blocks instead of per-record `write_all` calls.
   - Eliminate per-line `Arc<Mutex<(Sha256, u64)>>` locking in `SharedHashingBufReader` by keeping `Sha256` local to the owning reader and publishing `(sha256, bytes)` once into a `Mutex<Option<(String, u64)>>` when `SharedHashingBufReader` drops or reaches EOF (with an explicit `snapshot` fallback only when needed).
2. **`FanoutWriter` Zero-Allocation Recycling (`crates/cli/src/pipe.rs`):**
   - Pair `FanoutWriter` with a non-blocking recycle return channel `recycle_tx`/`recycle_rx` (`SyncSender<Vec<u8>>`), matching `PipeWriter`.
   - When `FanoutReader` advances past `self.current: Option<Arc<Vec<u8>>>`, call `Arc::try_unwrap(arc)`; whichever reader drops the last reference reclaims the `Vec<u8>`, clears it, and returns it to `FanoutWriter`—reducing steady-state heap allocations on 1-to-K edges to **zero**.
3. **Placement-Aware Edge Pipe Sizing (`pipe_params_for_edge` in `crates/cli`):**
   Instead of a fixed `64 KiB × 16` (`1 MiB`) constant on every edge, compute `(chunk_bytes, max_chunks)` from edge placement and `dataFlow`:
   - *Baseline linear streaming edge:* `64 KiB × 16` (`1 MiB`).
   - *High-expansion producer or bulk binary edge (`volumeProfile == "expanding"` or upstream `gzip-decompress` / `bam-mod-pileup`):* `128 KiB × 16` (`2 MiB`) to amortize channel/syscall crossings.
   - *High-selectivity filtering producer (`volumeProfile == "filtering"`, e.g. `vcf-filter`, `seq-filter`, `vcf-bed-intersect`):* `32 KiB × 32` (`1 MiB` ceiling, half chunk latency) so sparse surviving records reach downstream workers promptly without sitting idle in a `64 KiB` partial buffer.
   - *1-to-K fan-out edge containing any `heavy` consumer (e.g. `seq-kmer`) alongside `light`/`moderate` siblings:* `64 KiB × 64` (`4 MiB` shared `Arc` ceiling—**not** `K × 4 MiB` when siblings track closely) to absorb downstream `HashMap` resize stalls without throttling fast branches.
   - All custom test overrides (`run_recipe_with_pipe(..., chunk_bytes, max_chunks)`) remain respected for tight backpressure tests (`64 B × 2`).
4. **Cost-Weighted `--threads <N>` Budget Partitioning (`crates/cli/src/registry.rs`):**
   - Keep `DEFAULT_THREADS = 1` ([ADR-0006](0006-deterministic-intra-tool-parallelism.md): `std::thread::available_parallelism` is **never** probed).
   - When `--threads N` (`N >= 2`) is passed to `run-recipe`, partition the explicit budget `N` across the `S` concurrently executing Layer-2-capable stages within the active streaming wave proportional to `computeWeight` (`light = 1`, `moderate = 2`, `heavy = 4`), guaranteeing every stage gets `>= 1` thread and `sum(worker_threads_in_wave) <= max(N, S_parallel)` instead of `S_parallel * N`.
   - Sequential wave steps (single active tool at a time) still receive the full explicit `N`.

#### 2.3.2 WASM Linear-Memory Scratch Reuse, Lockstep Multi-Instance Streaming, and Worker-Resident DAGs

1. **Reusable Output Scratch Buffer in `crates/wasm-abi`:**
   - Update `crates/wasm-abi/src/lib.rs` (`StreamSession` internal trait: `push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>)` and `end_port(&mut self, port: &str, out: &mut Vec<u8>)`) so `ActiveStreamSession` owns one persistent `out_scratch: Vec<u8>` buffer passed cleanly to `OUTPUT` / reused via `std::mem::swap` across calls—eliminating per-chunk heap allocation churn in all 18 streaming `*-wasm` crates while keeping the 6 exported C ABI functions of `moonwater-stream-v1` **100% frozen**.
2. **Worker-Resident Full-DAG Execution & `WebAssembly.Module` Cache (`packages/moonwater-wasm`, `web/src/workbench`):**
   - Move `runRecipePipeline` execution orchestration into the isolated Web Worker (`calibration.worker.ts` / dedicated `recipe.worker.ts`) via a single `'run-recipe'` command with an internal per-`tool@version` `WebAssembly.Module` cache, eliminating main-thread step ping-pong, duplicate `.wasm` transfers, and repeated module compilation.
   - Coalesce Worker-to-UI `progress` `postMessage` notifications to a **`40 ms` (~25 Hz) minimum cadence** (always flushing on port EOF and step completion) so multi-GB runs avoid React re-render and timer storms.
3. **Lockstep Multi-Instance Streaming Trees (Eliminating Intermediate `Blob` / `outputChunks` Accumulation):**
   - For every intra-wave streaming tree where all nodes support `moonwater-stream-v1` (and for `stream-probe` spines fed by already-materialized `StageCut` index ports):
     - Instantiate all active wave `WebAssembly.Instance`s simultaneously (from cached modules), call `mw_stream_begin` with `meta` limits, and push all Wave `< w` `StageCut` index ports to EOF first (releasing those index buffers before streaming the primary probe port).
     - As the wave root (or external `File.slice()` source) pushes chunks of `chunkBytes`, whenever any stage `u` emits `outLen > 0` in `[mw_output_ptr() .. mw_output_ptr() + outLen]`, the Worker copies directly from `u.memory.buffer` into each `StreamEdge` child `v`'s pre-allocated `chunkPtr` (sub-chunking to `v.chunkBufLen` if an `expanding` stage produces `outLen > chunkBytes`, or feeding `IncrementalSha256` directly if `u` is a terminal sink) and invokes `v.mw_stream_push` in topological lockstep.
     - Peak intermediate edge RAM drops from **`O(decompressed_stream_bytes)` to `O(active_stages * chunkBytes)`** (e.g., `~4–12 MiB` total for a 3-step `10 GiB` FASTQ or BAM pipeline).
     - Each instance's `chunkBytes` is dynamically scaled within `[MIN_STREAM_CHUNK_BYTES (64 KiB), MAX_STREAM_CHUNK_BYTES (8 MiB)]` by dividing the `navigator.deviceMemory` profile's byte budget across concurrently live instances in the wave (`floor_pow2_or_clamp(profile.chunkBytes / active_wave_instances)`), while preserving strict chunk invariance.
     - Mixed waves containing non-streaming `moonwater-abi-v1`/`v2` or BYO-WASM steps automatically cut cleanly at `StageCut` boundaries using the existing `assertAssetBudget`-guarded buffered path.

---

### 2.4 Decision 4 (Follow-On Phase 4): Visual Data-Flow & Simulated Byte-Packet Mode in `/recipes/composer`

Following implementation and benchmarking of Phases 1–3, add a truthful **Data-Flow Inspector & Simulator** to the Visual Recipe Composer (`web/src/composer/ComposerCanvas.tsx`) and curated Recipe Pages (`web/src/pages/RecipePages.tsx`):

1. **Static Placement & Data-Flow Overlay (driven by `dataFlow` + Wave Planner):**
   - Display **Wave badges** (`Wave 0`, `Wave 1`, …) on step nodes, **role badges** on ports (`Probe`, `Index First`, `Lockstep`), and distinct wire treatments on edges:
     - *Solid streaming wire:* Fused `StreamEdge` (`O(chunkBytes)` bounded pipe / lockstep WASM).
     - *Branching tee wire:* Zero-copy `1→K` `Arc` fan-out with queue slack indicator.
     - *Dashed barrier wire `[||]`:* `StageCut` edge requiring upstream completion / index build before downstream Wave `w` begins.
2. **Interactive `Simulate flow` Byte-Packet Walkthrough:**
   - Users can toggle **Simulate flow** (play / pause / single-step / speed controls, plus accessible `prefers-reduced-motion` step-through mode) to watch synthetic byte packets traverse the graph wave-by-wave:
     - *Wave gating:* Wave 0 `materialize-index` / `pipelineBreaker` ports accumulate incoming packets into an `[Indexing…]` progress bar until EOF turns the gate `[Index Ready]`, unlocking Wave 1 probe streams.
     - *Volume transformation:* Packets visually multiply after `expanding` steps (`gzip-decompress`, `bam-mod-pileup`), thin after `filtering` steps (`seq-filter`, `vcf-filter`), fan out simultaneously as synchronized cloned packets across `1→K` tees (with a simulated queue fill gauge on slow `heavy` consumers like `seq-kmer`), and collapse into a single summary badge at `reducer` sinks.
   - **Honest labeling ([Catalog Specification](../catalog-specification.md) §8):** The simulator explicitly badges itself as **`Simulated flow · structural preview (derived from declared dataFlow contracts)`** and stays strictly separate from **`Live execution telemetry`** (which overlays real Worker `bytesProcessed`, `chunkBytes`, and elapsed step timings during an actual WASM run).

---

## 3. Phased Delivery & Acceptance Plan

| Phase | Deliverables | Primary Verification Gates |
| --- | --- | --- |
| **Phase 1: `dataFlow` Contracts & Lean 4 Wave Proof** | Add `//! Data-flow:` headers in `crates/*/src/lib.rs`, additive `dataFlow` fields in all 33 `crates/*/moonwater-tool.json` manifests, `moonwater describe --json` + `documents.json` schema updates, Contract-tab rendering, and Lean 4 `WavePlan` theorems in `formal/lean/Moonwater/RecipeDag.lean`. | `scripts/ci/check-formal.sh`, `node scripts/seal-catalog.mjs`, `npm --prefix web test`, `scripts/ci/check-deps.py`. |
| **Phase 2: Native CLI Mechanical Sympathy & Wave-Decomposed DAG Streaming** | `256 KiB` external I/O + `BufWriter<HashingWriter>` + lock-free `SharedHashingBufReader`; `FanoutWriter` `Arc::try_unwrap` recycling + placement-aware pipe sizing; wave-decomposed `bounded_pipe`/`bounded_fanout` DAG execution in `crates/cli/src/registry.rs`; cost-weighted `--threads N` partitioning; multi-MB recipe benchmarks in `benchmarks/run_benchmarks.py`. | `scripts/ci/rust.sh fmt/clippy/test/wasm`, `wasm32-wasip1` tests, byte-for-bit `run_recipe` vs `run_recipe_buffered` vs `run_recipe_multi` parity tests (including `64 B × 2` tight pipes and error precedence), before/after `benchmarks/run_benchmarks.py --suites recipes` measurements. |
| **Phase 3: WASM Scratch Reuse, Lockstep Multi-Instance Streaming & Worker-Resident DAGs** | Persistent `&mut Vec<u8>` scratch output across `crates/wasm-abi` & all 18 `*-wasm` crates; Worker-resident wave-decomposed lockstep streaming in `packages/moonwater-wasm` & `web/src/workbench` with `WebAssembly.Module` caching and `40 ms` coalesced progress IPC; Node/Chrome multi-MB recipe RAM & throughput benchmarks. | `tsc` + `node --test packages/moonwater-wasm/test/*.test.mjs`, 18-tool chunk invariance, `npm --prefix web run lint/test/build/test:e2e`, `validation/tier2b/run_conformance.py`, measured Worker heap/RSS and elapsed-time comparison. |
| **Phase 4: Visual Data-Flow & Simulated Byte-Packet UI (Follow-On)** | Static wave/edge/port data-flow overlay, `Simulate flow` byte-packet animation with reduced-motion step controls, and live telemetry wiring in `/recipes/composer` and recipe pages. | `npm --prefix web run lint`, `npm --prefix web test`, `npm --prefix web run build`, Playwright E2E coverage in `web/e2e/recipe-composer.spec.ts`. |

---

## 4. Constitutional & Compatibility Guarantees

- **Zero new external crates (`Cargo.lock` unchanged):** All changes use Rust `std`, existing workspace crates, and zero-dependency TypeScript (`scripts/ci/check-deps.py` passes with 0 additions).
- **`#![forbid(unsafe_code)]` preserved:** All scientific-core crates and `crates/cli` remain `#![forbid(unsafe_code)]`; `unsafe` remains strictly confined to `crates/wasm-abi`.
- **Frozen `1.0.0` SemVer compliance ([ADR-0015](0015-v1-0-0-contract-freeze-and-ecosystem-publication.md)):** All 6 `moonwater-stream-v1` C exports, `moonwater-abi-v1`/`v2`, ADR-0008 receipts, ADR-0010 Error Contract v2, and scientific outputs remain 100% backwards-compatible and byte-for-byte identical. `dataFlow` manifest fields and `//! Data-flow:` docs are strictly additive minor (`1.x`) enhancements.
- **No fabricated performance claims ([Constitution Article 9](../../CONSTITUTION.md#article-9-measured-efficiency)):** All throughput, latency, and peak-RAM improvements will be reported strictly from measured before/after benchmark runs on reproducible workloads once Phases 2 and 3 execute.
