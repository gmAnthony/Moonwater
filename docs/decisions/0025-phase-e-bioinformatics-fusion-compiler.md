# ADR-0025: Constitution Article 13 Phase E Bioinformatics Fusion Compiler (`compile-recipe --fuse`)

- **Date:** 2026-12-22 (amended 2026-12-24)
- **Status:** Accepted (2026-12-24 — Phase E.1–E.4 merged; `--fuse` promoted to default-on with `--no-fuse` opt-out across native, WASI, and browser `CompiledRecipeStream`)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/cli/src/fusion.rs`, `crates/cli/src/compile_recipe.rs`, `crates/cli/src/lib.rs`, `crates/cli/src/mcp.rs`, `crates/cli/tests/compile_recipe.rs`, `crates/bam-{stats,depth,allele-counts}/src/lib.rs`, `crates/seq-{stats,qual,kmer}/src/lib.rs`, `crates/vcfio/src/{lib,reader}.rs`, `crates/vcf-{normalize,filter,bed-intersect,stats}/src/lib.rs`, `docs/decisions/0025-phase-e-bioinformatics-fusion-compiler.md`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 7 (Scientific Configuration and Models), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), 12 (Versioning & Human Authority), and 13 (Compiled Recipes and the Evidence Catalog)

## 1. Context

`moonwater compile-recipe` ([ADR-0022](0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md), [ADR-0024](0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md)) compiles validated Moonwater recipe DAGs into standalone offline native binaries, `wasm32-wasip1` modules, and zero-host-import `wasm32-unknown-unknown` browser modules. Prior to Phase E, every compiled recipe step still communicated through byte-stream edges (`BoundedPipe` / `FanoutPipe` on native; full in-memory buffers on `wasm32`), causing three concrete overheads on multi-step BAM, FASTQ/FASTA, and VCF pipelines:

1. **Duplicate BGZF decompression & full-file RAM materialization on BAM fan-outs:** In recipes such as `recipes/somatic-panel-tumor-normal-qc.json` and `recipes/nanopore-multimodal-bam-prep.json`, fanning one BAM input into 2–3 consumers buffered the entire BAM file in RAM (`Arc<[u8]>`) and ran independent BGZF DEFLATE inflaters and BAM decoders for every consumer.
2. **Redundant VCF text serialization & serial parser throttling:** In linear VCF chains (`vcf-normalize → vcf-filter → vcf-bed-intersect → vcf-stats`), each stage parsed all tab-delimited columns, serialized passing records back into UTF-8 text lines across `BoundedPipe`, and forced the next stage to re-parse the exact same records—while single-threaded `VcfReader` line parsing bottlenecked multi-core runs.
3. **High WebAssembly linear memory amplification:** On single-threaded `wasm32-wasip1`, unfused `execute_topological` had to materialize every intermediate stream and fanned-out input in full inside 32-bit `WebAssembly.Memory`.

Instead of building a separate bioinformatics programming language or introducing external compiler/JIT dependencies, Project Moonwater addresses these overheads directly inside `moonwater compile-recipe` as a safe, deterministic, domain-specific Rust-to-Rust fusion pass (Constitution Article 13 Phase E).

## 2. Decisions

### 2.1 Opt-In `--fuse` Flag & Zero-Regression Default

- `moonwater compile-recipe` adds an opt-in `--fuse` flag (default `false`; `CompileOptions::fuse` defaults to `false`, including in `moonwater mcp`).
- When `--fuse` is omitted, generated workspaces, manifests, and standalone binaries remain unchanged.
- When `--fuse` is enabled, the static fusion planner (`crates/cli/src/fusion.rs`) analyzes the validated DAG and wave schedule and records a machine-readable `fusionPlan` summary in `compile-manifest.json` (kernel count, fused/unfused step lists, eliminated BGZF decodes, eliminated parses/serializations, hoisted predicates, and field masks).
- Any recipe or wave that does not match a proven fusion pattern falls back transparently to standard execution.
- Passing `--inspect-intermediates <DIR>` at runtime on a fused binary automatically falls back to unfused topological execution so per-step `<step_id>.out` artifacts remain exact and inspectable.

### 2.2 Three Proven Single-Pass Fusion Kernels (Phase E.1 + E.2)

All three kernels emit safe, readable, copyable Rust (`#![forbid(unsafe_code)]`, zero external dependencies) that reuses 100% of each microtool's existing internal scientific accumulators and validation engines:

| Pass | Kernel | Matched Pattern | Key Optimizations & Safety Proofs |
| --- | --- | --- | --- |
| **Pass 1** | `BamFanoutKernel` | Shared BAM external input fanning out to ≥ 2 consumers in `{bam-stats, bam-depth, bam-allele-counts}` | Single streaming `BamReader` with deterministic parallel BGZF inflation (`.with_threads(limits.threads)` on native; `1T` on `wasm32`), eliminating `Arc<[u8]>` full-file buffering and redundant BGZF decodes. Hoists `HoistedBamPredicate` (`mapped_only`, `primary_only`, `min_mapq`) **only** when statically proven safe for *every* consumer (e.g., hoisted on `somatic-panel-tumor-normal-qc`, never hoisted on `nanopore-multimodal-bam-prep` because `bam-stats` counts unmapped/secondary reads). |
| **Pass 2** | `SeqFilterFanoutKernel` | `seq-filter` fanning out to ≥ 1 consumers in `{seq-stats, seq-qual, seq-kmer}` (FASTA or FASTQ) | Single-pass `FastaReader`/`FastqReader` loop with static `SeqFieldMask` (`reads_header`, `reads_seq`, `reads_qual`), feeding borrowed slices directly to record sinks in L1 cache with zero intermediate FASTA/FASTQ serialization or `FanoutPipe` threads. |
| **Pass 3** | `VcfPipelineKernel` | Linear chain `[vcf-normalize \| vcf-filter \| vcf-bed-intersect]+ → vcf-stats` | Single `VcfReader` pass mutating `VcfRecord` (`pos`, `ref_allele`, `alt_raw`) in place during `vcf-normalize` without touching `INFO`/`FORMAT` in `raw_line`, eliminating all intermediate VCF text serializations and re-parses. On native targets with `threads > 1` (and when no stage prior to `vcf-filter` can silently drop records, e.g., `refMismatchPolicy == "reject"`), splits raw VCF lines into 256 KiB chunks via `VcfReader::read_raw_chunk` and runs `parse → normalize → filter → intersect → stats` across `limits.threads` scoped workers with lock-free shared `&self` FASTA/BED indices, an `AtomicU64` earliest-error fence, deterministic `UnknownChrom` vs. `ChromNamingMismatch` resolution, and associative reduction. |

### 2.3 Additive Record-Stage Public Library APIs

To avoid duplicating any scientific logic inside codegen, the following purely additive, semver-minor-compatible public record-stage APIs are exposed on existing `1.0.0` library crates (zero breaking changes to any existing CLI, config, output, or error contract):

- `moonwater-bam-stats`: `BamStatsRecordSink`
- `moonwater-bam-depth`: `BamDepthRecordSink`
- `moonwater-bam-allele-counts`: `BamAlleleCountsRecordSink`
- `moonwater-seq-stats`: `SeqStatsRecordSink`
- `moonwater-seq-qual`: `SeqQualRecordSink`
- `moonwater-seq-kmer`: `SeqKmerRecordSink`
- `moonwater-vcfio`: `VcfReader::read_raw_chunk`, `parse_record_line`
- `moonwater-vcf-normalize`: `VcfNormalizeRecordStage`, `VcfNormalizeWorkerScratch`
- `moonwater-vcf-filter`: `VcfFilterRecordStage`
- `moonwater-vcf-bed-intersect`: `VcfBedIntersectRecordStage`, `VcfBedIntersectWorkerState`
- `moonwater-vcf-stats`: `VcfStatsRecordSink`

These APIs are documented as stable additive library surfaces so copy-paste (`shadcn/ui`-style) users can compose their own fused pipelines in pure Rust without depending on `moonwater-cli`.

### 2.4 Explicit Constitutional Invariants Preserved

- **0 new external dependencies** (Article 10).
- **`#![forbid(unsafe_code)]`** preserved across all scientific-core crates, `moonwater-cli`, and generated fused runner code (Article 11).
- **Offline, deterministic, bit-for-bit parity (Articles 3, 4, 5):** Every fused binary produces byte-for-byte identical canonical JSON and valid ADR-0008 provenance receipts (`moonwater verify-receipt`) across native `1T`, native `NT`, `wasm32-wasip1`, and unfused execution, as well as matching exit codes and error semantics (`ref_mismatch`, `invalid_qual`, `unknown_chrom`, `chrom_naming_mismatch`, truncated BAM).
- **0 browser WASM host imports:** `--target wasm32-unknown-unknown --fuse` compiles with `WebAssembly.Module.imports(mod).length === 0`.
- **`scientificValidation: "not-provided"`:** Fusion is a semantics-preserving execution optimization only; it does not claim clinical or biological validation (Article 2).

## 3. Consequences, Honest Limits & Follow-Up Scope

- **Measured gains (4-vCPU Linux `x86_64` & Node 22 V8 `wasm32-wasip1`, release profile, ABBA interleaved, exact SHA-256 parity):**
  - Native multi-core (`default`): `1.61×` wall-clock speedup and `3.53×` lower peak RSS (`54.5 → 15.4 MiB`) on `somatic-panel-tumor-normal-qc`; `1.82×–2.67×` wall-clock speedups and `1.48×–1.75×` less total CPU across `clinical-panel-vcf-qc`, `clinical-panel-bam-vcf-qc`, and `vcf-filter-and-stats`.
  - WebAssembly (`wasm32-wasip1`, V8): `1.50×–2.19×` speedups across all 6 benchmarked BAM, VCF, and FASTQ recipes, and `3.6×–95.7×` lower WebAssembly linear memory (`fastq-qc-bundle`: `149.6 → 1.56 MiB`; `vcf-filter-and-stats`: `41.6 → 1.56 MiB`; `somatic-panel-tumor-normal-qc`: `65.1 → 6.38 MiB`) with exact native == WASM SHA-256 parity.
- **Honest limits recorded:**
  1. **Browser `moonwater-stream-v1` push-streaming (`CompiledRecipeStream`) is not yet fused:** On `--target wasm32-unknown-unknown --fuse`, whole-buffer `moonwater-abi-v2` invokes the fused kernels via `execute_recipe_{single,multi}`, whereas incremental `moonwater-stream-v1` (`CompiledRecipeStream`) continues to run unfused step streams. Fusing `CompiledRecipeStream` is deferred to Phase E.3.
  2. **Memory-bandwidth contention on large-array `BamFanoutKernel`:** On this 4-vCPU VM, `nanopore-multimodal-bam-prep` (32 Mb `bam-depth` array, ~226 MiB RSS) ran faster fused at `--threads 1` than `--threads auto` (`1.68×` vs. `1.11×` over unfused) due to L3/DRAM contention between 4 BGZF inflate threads and the depth array. `limits.threads` remains explicitly user-controlled rather than silently overridden.
  3. **Single-thread wall-clock vs. CPU accounting:** Under `--threads 1`, unfused multi-step pipelines still spawn one OS thread per step, whereas fused `--threads 1` runs strictly on 1 core (using ~`1.63×–1.84×` less total CPU while occasionally trailing multi-threaded unfused wall time on short VCF pipelines).
  4. **WASM `.wasm` binary size:** Fused `wasm32-wasip1` modules are ~3–6% larger than unfused (`+12–43 KiB`) because the unfused fallback remains compiled in to support `--inspect-intermediates`.
  5. **Browser runtime benchmarks:** WASM measurements were collected on `wasm32-wasip1` in Node.js 22 V8; interactive Chromium/Firefox/Safari Web Worker benchmarks remain future work.

## 4. Phase E.4 Amendment (2026-12-24 — Maintainer Decisions)

Following the large-scale (`>= 100 MB`) fusion benchmarks (`benchmarks/results/v1.7.0-phase-e-large-fusion.md`), the WASM `opt-level` × `+simd128` matrix (`benchmarks/results/v1.7.0-wasm-opt-simd-matrix.md`, Issue `#140`), and the safe SWAR/64-byte bitmask `vcfio` adoption (`benchmarks/results/v1.7.0-vcf-swar-delimiter-spike.md`, Issue `#142`), the maintainer approved three follow-up changes:

1. **Incremental browser streaming fusion (`CompiledRecipeStream` / `moonwater-stream-v1`):**
   - Added zero-dependency, `#![forbid(unsafe_code)]` `PushVcfDecoder` to `crates/vcfio/src/push.rs` (sharing the safe SWAR/64-byte bitmask scanner with `VcfReader`).
   - Wired all three fused kernel families (`SeqFilterFanout`, `BamFanout`, `VcfPipeline`) directly into `CompiledRecipeStream` (`emit_fused_stream_kernels_rust`), resolving honest limit #1 above so `moonwater-stream-v1` push-streaming executes fused single-pass kernels with constant per-record memory across arbitrary chunk sizes (including 1-byte chunks) and order-independent port delivery.
2. **WASM Release Profile Option A (`opt-level = 3`, Issue `#140`):**
   - Switched both `scripts/ci/rust.sh wasm` and `compile-recipe --target wasm32-*` from Pareto-dominated `opt-level = "z"` to `opt-level = 3` (baseline, no `+simd128`), delivering `1.18×–1.79×` additional WASM throughput on top of fusion with zero browser-floor regression (`+simd128` remains deferred). Across all 42 sealed catalog `.wasm` modules (`rustc 1.97.0`), total raw size actually decreased from `7,536,687 B` (`7.188 MiB`) to `7,116,229 B` (`6.787 MiB`, `−5.58%`), while gzip-9 increased slightly from `2,561,812 B` (`2.443 MiB`) to `2,684,884 B` (`2.561 MiB`, `+4.80%`, `+2.9 KiB`/tool).
3. **Fusion Enabled by Default (`--no-fuse` Opt-Out):**
   - Graduated Phase E fusion to default-on across `moonwater compile-recipe` (CLI `--fuse` accepted explicitly, `--no-fuse` opts out), MCP `moonwater_compile_recipe` (`fuse` defaults to `true`, pass `false` to opt out), and Visual Composer CLI export (toggle defaults to `fused`, emitting `--no-fuse` when disabled).

