# ADR-0019: LMIC Browser-Scale Memory Hardening, Streaming Output Sinks, OPFS `StageCut` Checkpointing, and `.fai`-Indexed WASM Execution

- **Date:** 2026-12-19
- **Status:** Accepted (Approved by maintainer)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/seq-stats`, `crates/vcf-concordance{,-wasm}`, `crates/vcf-normalize{,-wasm}`, `crates/bed-nuc{,-wasm}`, `crates/cli/src/registry.rs`, `python/moonwater`, `packages/moonwater-wasm/src/{sink,abi,recipe,indexed-ref,index}.ts`, `specs/tools/{seq-stats,vcf-concordance}-v1.md`, `web/src/pages/verificationProfiles.ts`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 9 (Measured Efficiency), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), and 12 (Versioning & Human Authority)

## 1. Context

Across `v0.8.0`–`v1.2.0` ([ADR-0013](0013-streaming-wasm-abi-and-environment-aware-execution.md), [ADR-0016](0016-placement-aware-recipe-execution-and-dataflow-profiles.md), [ADR-0017](0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md)), Project Moonwater solved input-side streaming (`moonwater-stream-v1`, `File.slice()`), intra-wave lockstep fusion, and native `.fai` random-access reference loading. Four specific browser-edge and LMIC hardware bottlenecks remained on human-scale datasets:

1. **Sink-side and `StageCut` JS heap buffering in `@moonwater/wasm`:** Even when `runMoonwaterTool` and `runMoonwaterRecipe` stream multi-GB inputs in $O(1)$ RAM, streaming transforms (`bam-redact`, `bam-filter`, `seq-trim`, `bgzf-compress`, `gzip-decompress`) and cross-wave `StageCut` edges still accumulated emitted chunks into `outputChunks: Uint8Array[]` / `new Blob(outputChunks)` in JS heap RAM, risking OOM crashes on 8–16 GB clinic laptops and losing all progress on power interruption.
2. **`moonwater.seq-stats` $O(R)$ length vector:** Storing one `u64` per record in `lengths: Vec<u64>` required ~400 MiB at 50M records and `O(R log R)` sorting, despite exact N50/L50 being computable from an exact length histogram.
3. **Browser WASM ceiling on GRCh38 `vcf-normalize` and `bed-nuc`:** While native `vcf-normalize` and `bed-nuc` supported `--reference-fai` ($O(\text{window})$ RAM), their WASM crates remained `moonwater-abi-v2`-only with a 16–32 MiB whole-buffer ceiling, preventing GRCh38 (~3.1 GB FASTA) execution inside `wasm32`.
4. **`moonwater.vcf-concordance` $O(K_t + K_q)$ materialization:** Comparing WGS-scale VCFs materialized both `truth` and `query` key sets in RAM, and `vcf-concordance-wasm` did not yet support `moonwater-stream-v1`.

## 2. Decisions

### 2.1 Non-Negotiable Constitutional Invariants

- **Zero new external dependencies:** `Cargo.lock` and `@moonwater/wasm` remain unchanged (0 new Rust crates, 0 runtime JS dependencies), mechanically enforced by `scripts/ci/check-deps.py`.
- **`#![forbid(unsafe_code)]` & zero WASM host imports:** All scientific-core crates remain `#![forbid(unsafe_code)]`, and all 28 `moonwater-stream-v1` `.wasm` modules continue to declare `WebAssembly.Module.imports(mod).length === 0`.
- **Frozen `1.0.0` backwards compatibility:** All 32 frozen Tier A tools keep exact `1.0.0` outputs, receipts, and defaults. No approximate sketches (e.g., Count-Min Sketch / Bloom pre-filters) are introduced into `Exact`-profile tools.
- **Privacy by default (Article 3):** OPFS persistence and checkpointing in `@moonwater/wasm` are strictly opt-in; default behavior never persists user data, and `StageCutStore.release(key)` removes temporary files immediately when `keepCheckpoints` is `false`.

### 2.2 Four Approved Pillars

1. **Exact Hybrid Length Histogram in `moonwater.seq-stats@1.0.0`:**
   - Replace `lengths: Vec<u64>` with a lazy dense bucket array (`dense: Vec<u64>`, grown on demand up to `65_536` entries / `<= 512 KiB`) plus a sparse `BTreeMap<u64, u64>` tail for lengths `>= 65_536`.
   - Compute exact N50/L50 in `u128` arithmetic without sorting, and merge worker accumulators in `O(dense.len() + tail.len())` while preserving `Limits::max_records` enforcement, `1T == NT` determinism, and exact `1.0.0` canonical JSON output.
2. **Opt-In Sorted Streaming Mode (`assumeSorted`) & `moonwater-stream-v1` for `moonwater.vcf-concordance@1.0.0`:**
   - Add additive optional config field `"assumeSorted": false` (default preserves exact `1.0.0` unsorted behavior) and structured fail-closed error `unsorted_input` (exit code `2`, WASM `STATUS_INPUT = 2`, PHI-safe diagnostics).
   - When `assumeSorted: true`, execute a two-cursor merge-join over non-decreasing ASCII `(CHROM, POS)` in `O(L_max + K_pos + C)` RAM while producing byte-for-byte identical reports and guardrails (`chrom_naming_mismatch`, `missing_sample`, duplicate-key first-occurrence tie-breaking).
   - Add `moonwater-stream-v1` (`["truth", "query"]`) to `moonwater-vcf-concordance-wasm`.
3. **Browser-Scale `moonwater-stream-v1` & `.fai` Contig-Sliced Execution for `vcf-normalize` and `bed-nuc`:**
   - Add `VcfNormalizeStream` / `BedNucStream` and `moonwater-stream-v1` (`["reference", "variants"]` and `["reference", "intervals"]`) to `moonwater-vcf-normalize-wasm` and `moonwater-bed-nuc-wasm` (lifting total streaming WASM coverage from **25 → 28**).
   - Add zero-dependency `runIndexedVcfNormalize` and `runIndexedBedNuc` to `@moonwater/wasm` (`packages/moonwater-wasm/src/indexed-ref.ts`) pairing `parseFaiIndex` + `sliceFastaBlob` (`Blob.slice()`) with per-contig `moonwater-stream-v1` sessions so 3.1 GB GRCh38 FASTA references execute in `O(single contig)` RAM with zero host imports and full `.fai`-level `chromMismatchPolicy` checks.
4. **Streaming Output Sinks & Opt-In OPFS `StageCut` / Checkpoint Store in `@moonwater/wasm`:**
   - Add `packages/moonwater-wasm/src/sink.ts` exporting `StreamOutputSink`, `createWritableStreamSink`, `createOpfsFileSink` (supporting Worker `FileSystemSyncAccessHandle` and `FileSystemWritableFileStream`), `createSyncAccessSource`, `StageCutStore`, `createOpfsStageStore`, and `createMemoryStageStore`.
   - Extend `runMoonwaterTool` and `runMoonwaterRecipe` with optional `outputSink`, `stageStore`, and `resumeFromCheckpoints`: when provided, emitted chunks stream directly to the sink with async backpressure without accumulating `outputChunks` in JS heap RAM, while computing identical `IncrementalSha256` digests and ADR-0008 receipts.
   - `createOpfsStageStore` commits a tiny `.meta.json` sidecar (`{ key, bytes, sha256 }`) only after data flush and verifies streaming SHA-256 on `getCommitted(key)`—failing closed (recomputing safely) on any partial or corrupted checkpoint after power loss.

## 3. Consequences

- **End-to-end bounded browser RAM:** Multi-gigabyte transforms, multi-wave DAGs, 100M-read FASTQ stats, GRCh38 VCF normalization / BED GC profiling, and sorted WGS VCF concordance all operate within strict memory bounds on 8–16 GB LMIC laptops without wasm64, Relaxed SIMD, or host-imported WASM capabilities.
- **Zero dependency bloat:** `Cargo.lock` and `@moonwater/wasm` add zero external dependencies.
- **Deferred intentionally:** Approximate k-mer sketches (`Count-Min Sketch` / Bloom pre-filters) remain excluded from `Exact`-profile `moonwater.seq-kmer@1.0.0`, and `wasm32-wasip2` Component Model adapters remain deferred unless concrete polyglot in-process embedding demand justifies a pure-compute (zero-WASI-I/O) WIT world.
