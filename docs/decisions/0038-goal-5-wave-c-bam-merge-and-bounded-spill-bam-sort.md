# ADR-0038: Goal 5 Wave C — Deterministic k-Way BAM Merge (`bam-merge`) and Bounded-Spill External BAM Sort (`bam-sort`)

- **Date:** 2026-12-31 (Accepted 2027-01-01)
- **Status:** Accepted (all §4 Recommended defaults approved by maintainer)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Milestone:** [Goal 5: Long-read & oncology pipeline plumbing completeness](https://github.com/gmAnthony/Moonwater/milestone/5) (Wave C)
- **Scope:** Two new Tier A `0.1.0` (`experimental`) microtools (`moonwater.bam-merge@0.1.0`, `moonwater.bam-sort@0.1.0`), their `-wasm` zero-import streaming targets (native temporary-file spill + browser OPFS host-managed spill), CLI wiring, independent Python stdlib oracles, live differential verification against `samtools 1.19.2`, and Lean 4 specification proofs.
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 9 (Measured Efficiency), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), 12 (Versioning & Human Authority), and 13 (Compiled Recipes & Evidence Catalog); [ADR-0026](0026-variadic-streaming-ports-bam-cat-and-bam-index.md); [ADR-0029](0029-bgzf-default-compression-level-policy.md); [ADR-0031](0031-shared-bgzf-primitive-crate.md); [ADR-0032](0032-ci-reference-oracle-incumbents.md).

---

## 1. Context

In [ADR-0026](0026-variadic-streaming-ports-bam-cat-and-bam-index.md) §3, Moonwater shipped `moonwater.bam-cat` (zero-recompression concatenation of non-overlapping or unaligned BAMs) and `moonwater.bam-index` (single-pass `.bai`/`.csi` index generation), while explicitly deferring `moonwater.bam-merge` and `moonwater.bam-sort` to a dedicated ADR because both require multi-stream merge coordination and bounded external spill storage.

Across real-time Oxford Nanopore Technologies (ONT) runs, multi-lane short-read sequencing, and local browser/workstation alignment post-processing, two alignment plumbing seams still force users back to external `samtools` installations:

1. **k-Way merging of independently sorted BAM shards (`moonwater.bam-merge`):** `bam-cat` preserves shard order verbatim and therefore cannot combine independently coordinate-sorted or queryname-sorted BAMs whose genomic coordinates overlap (e.g., per-flowcell, per-lane, or per-batch Dorado aligned BAMs) into a globally sorted BAM ready for `bam-index`, `bam-mod-pileup`, or `bam-depth`.
2. **Bounded-memory external sorting of unsorted BAMs (`moonwater.bam-sort`):** Aligners, real-time basecallers, and coordinate-to-queryname transforms routinely emit unsorted or differently ordered BAMs that exceed available RAM (or browser Web Worker heap ceilings). Sorting them offline inside Moonwater—both on native workstations and inside zero-upload browsers via the Origin Private File System (OPFS)—eliminates the final post-alignment `samtools` boundary while keeping execution deterministic and receipt-attested.

### Four-Gate Anti-Drift Evaluation ([Roadmap](../roadmap.md))

| Gate | Assessment |
| --- | --- |
| **1. Last-Mile Priority Gate** | Removes the last routine `samtools merge` / `samtools sort` seam after read alignment across single-binary CLI, WASI, and zero-upload browser OPFS workflows. |
| **2. Seam & Deployment ROI Gate** | Unifies unsorted BAM → `bam-sort` → `bam-index` / `bam-mod-pileup` / `bam-longread-qc` and sharded sorted BAMs → `bam-merge` → `bam-index` under one [ADR-0008](0008-self-certifying-provenance-receipts.md) provenance receipt with identical behavior across CLI and browser. |
| **3. Honest Oracle Gate** | Both tools implement closed-form SAMv1 (`§1.3`, `§4.1`, `§4.2`) total-order and BGZF specifications with independent Python stdlib oracles and live differential cross-validation against pinned `samtools merge 1.19.2` and `samtools sort 1.19.2` ([ADR-0032](0032-ci-reference-oracle-incumbents.md)). |
| **4. Constitutional Zero-Bloat Gate** | **`0` new external crates** in `Cargo.lock` (reusing strictly `moonwater-bamio` and `moonwater-bgzf` under ADR-0004/ADR-0012/ADR-0031), `#![forbid(unsafe_code)]` in all scientific crates, and **`0` WASM host imports (`{}`)** even when spilling sorted runs to browser OPFS. |

---

## 2. Shared Constitutional Invariants for Wave C

- **Initial maturity & validation honesty:** Both tools ship at **`0.1.0` (`experimental`)** with `scientificValidation: "not-provided"`, following [ADR-0026](0026-variadic-streaming-ports-bam-cat-and-bam-index.md) and [ADR-0035](0035-v1-8-0-bam-cat-and-bam-index-1-0-0-graduation.md). No clinical weights or external clinical software integrations are introduced.
- **Exact numerical & byte-level profile (Constitution Article 5):** Both tools declare the **Exact** profile. Output `.bam` bytes MUST be bit-for-bit identical across:
  - single-threaded (`1T`) vs. multi-threaded (`NT`) execution,
  - native CLI (`x86_64`/`aarch64`), `wasm32-wasip1`, and browser `wasm32-unknown-unknown`,
  - any valid execution configuration (`maxMemoryBytes`, `maxMergeFanIn`, `spillCompressionLevel`, chunk sizes, temp directory location).
- **Strict separation of scientific configuration vs. execution settings (Constitution Articles 4 & 5):**
  - Scientific configuration (`sortOrder`, `querynameOrder`, `refDictPolicy`, `rgCollisionPolicy`, `compressionLevel`) defines the mathematical output and is recorded in the scientific result contract.
  - Execution settings (`maxMemoryBytes`, `maxMergeFanIn`, `maxSpillBytes`, `spillCompressionLevel`, `tempDir`, `threads`) control only RAM, file descriptors, and temporary storage—they MUST NEVER alter a single output byte.
- **Deterministic BGZF framing ([ADR-0029](0029-bgzf-default-compression-level-policy.md) & [ADR-0031](0031-shared-bgzf-primitive-crate.md)):** Output BGZF blocks use `moonwater-bgzf` (`MTIME=0`, `OS=255`), default `compressionLevel = 6`, opt-in `0..=9` (with `--compression-level 1` documented for `~3×` faster BAM writes), and canonical 28-byte `BGZF_EOF_BLOCK`.
- **Zero WASM host imports (`{}`) & `#![forbid(unsafe_code)]`:** All scientific crates enforce `#![forbid(unsafe_code)]`. All WASM modules export zero host imports (`WebAssembly.Module.imports(mod).length === 0`); all WASM FFI stays inside `crates/wasm-abi`'s existing reviewed boundary.
- **PHI-safe errors ([ADR-0010](0010-error-contract-v2.md)):** Error messages and temporary spill filenames (`mw-run-000001.tmp`) never include `QNAME`, sequences, qualities, sample names, or auxiliary tag payloads.

---

## 3. Proposed Microtool Contracts

### 3.1 `moonwater.bam-merge@0.1.0`

**Purpose:** Deterministic, streaming k-way merge of `K >= 1` independently coordinate-sorted or queryname-sorted BGZF BAM files into a single globally sorted BGZF BAM.

- **Core crate dependencies:** `moonwater-bamio` + `moonwater-bgzf` (`0` new external crates).
- **Input / Output Ports:**
  - Input port `alignments` (`semantic.alignments.bam-v1`, `variadic: true`, `minItems: 1`, ordered shard sequence `0..K-1`).
  - Output port `merged` (`semantic.alignments.bam-v1`, deterministic BGZF BAM).
  - Supports `moonwater-stream-v2` sequential variadic push (for bounded inputs fitting within `StreamMeta` ceilings) and an additive zero-host-import demand-paged shard-pull state machine (see §3.3) so browser hosts can merge arbitrarily large `File`/OPFS shards in $O(K \cdot 64\text{ KiB})$ RAM without any WASM host imports.
- **Scientific Configuration (`schema.moonwater.bam-merge.v1`):**
  - `sortOrder`: `"coordinate"` (default) | `"queryname"`.
  - `querynameOrder`: `"natural"` (default; SAMv1 `SS:queryname:natural` / `samtools` `strnum_cmp`) | `"lexicographical"` (strict unsigned UTF-8 byte order; used only when `sortOrder == "queryname"` — see Open Decision #3).
  - `refDictPolicy`: `"strict"` (default; requires exact `@SQ` `(SN, LN)` equality and identical `ref_id` ordering across all `K` shards, matching `bam-cat` ADR-0026 — see Open Decision #2).
  - `rgCollisionPolicy`: `"reject"` (default; deduplicates byte-identical `@RG` lines in first-seen shard order and fails closed with `header_read_group_conflict`, exit code `2`, if two shards define the same `@RG ID:` with differing fields — see Open Decision #2).
  - `pgCollisionPolicy`: `"deduplicate_or_suffix"` (default; preserves identical `@PG` lines once and deterministically disambiguates colliding `@PG ID:` header entries with `.s<shard_idx>` without mutating alignment record `PG:Z:` tags unless explicitly requested in a future contract).
  - `compressionLevel`: `u32` (`0..=9`, default `6` per [ADR-0029](0029-bgzf-default-compression-level-policy.md)).
- **Header Merging & `@HD SO:` Validation:**
  - Validates `@HD SO:` on every shard: if present and contradictory to `sortOrder` (e.g., `SO:unsorted` or `SO:queryname` when merging in `"coordinate"` mode), fails closed with `header_sort_order_mismatch` (exit code `2`). Missing `@HD` or `SO:unknown` is permitted only because empirical record-level monotonicity is strictly enforced on every record.
  - Emits a canonical merged header: `@HD\tVN:1.6\tSO:<coordinate|queryname>` (plus `\tSS:queryname:<natural|lexicographical>` when `sortOrder == "queryname"`), followed by validated `@SQ` dictionary, deterministically merged `@RG`, `@PG`, and `@CO` lines (preserving first-seen order without duplicates).
- **Sort Key & Deterministic Tie-Breaking:**
  - **Coordinate key:** `(ref_id_rank, pos)` where `ref_id >= 0` maps to `ref_id as u32` and unplaced unmapped records (`ref_id == -1`) map to `u32::MAX` (placed strictly after all mapped/placed records per SAMv1 §1.3), then `pos: i32` ascending.
  - **Queryname key:** `QNAME` byte slice compared under `querynameOrder` (`"natural"` or `"lexicographical"`).
  - **Tie-breaker:** When two shards yield records with identical sort keys, ties break deterministically by `(shard_index, in_shard_ordinal)` (see Open Decision #1).
- **Fail-Closed Out-of-Order Rejection (Constitution Article 6):**
  - Never trusts `@HD SO:` blindly. On every shard `s`, `bam-merge` tracks the previous record's sort key and verifies `prev_key <= curr_key`. Any out-of-order record immediately poisons the session and fails closed with `unsorted_bam` (exit code `2`), reporting only `shardIndex` and `recordIndex` (PHI-safe).
- **Execution Settings (Zero Effect on Output Bytes):**
  - `maxMergeFanIn`: `usize` (default `64`, minimum `2`). When `K > maxMergeFanIn`, native CLI and browser OPFS hosts execute a deterministic **contiguous-group multi-pass merge tree** (`[0..F)`, `[F..2F)`, …) into ephemeral spill files before the final merge pass. Because `(key, shard_index, in_shard_ordinal)` is associative across contiguous shard partitions, multi-pass fan-in output is **byte-for-byte identical** to a single $K$-way merge.
  - `threads`: `usize` (default `1`; parallel BGZF inflation of active shard blocks and parallel `moonwater-bgzf` output deflation with strict `1T == NT` byte identity).
- **Error kinds:** `invalid_config`, `invalid_bgzf`, `invalid_bam`, `header_sq_mismatch`, `header_read_group_conflict`, `header_sort_order_mismatch`, `unsorted_bam`, `truncated_input`, `spill_limit_exceeded`, `limit_exceeded`, `io_error`.

---

### 3.2 `moonwater.bam-sort@0.1.0`

**Purpose:** Deterministic, bounded-memory external merge sort of unsorted (or differently sorted) BGZF BAM files in `"coordinate"` or `"queryname"` order.

- **Core crate dependencies:** `moonwater-bamio` + `moonwater-bgzf` + `moonwater-bam-merge` (`0` new external crates).
- **Ports (`moonwater-stream-v1` / host-orchestrated OPFS spill):**
  - Input port `alignments` (`semantic.alignments.bam-v1`, BGZF BAM).
  - Output port `sorted` (`semantic.alignments.bam-v1`, deterministic BGZF BAM).
- **Scientific Configuration (`schema.moonwater.bam-sort.v1`):**
  - `sortOrder`: `"coordinate"` (default) | `"queryname"`.
  - `querynameOrder`: `"natural"` (default) | `"lexicographical"` (applicable when `sortOrder == "queryname"`).
  - `compressionLevel`: `u32` (`0..=9`, default `6` per [ADR-0029](0029-bgzf-default-compression-level-policy.md)).
- **Header Normalization:**
  - Updates `@HD` `SO:` to `coordinate` or `queryname` (removing stale `GO:` / incompatible `SS:` tags and setting `SS:queryname:<natural|lexicographical>` in queryname mode), while preserving `@SQ`, `@RG`, `@PG`, and `@CO` lines verbatim in original order.
- **Deterministic Sort & Spill-Budget Invariance:**
  - Each decoded alignment record retains its raw BAM payload bytes plus compact sort key extracted in a single pass without allocating per-record tag hash maps.
  - Records accumulate in a contiguous arena buffer until adding the next record would exceed the execution setting `maxMemoryBytes` (with overflow-checked arithmetic; a single record larger than `maxMemoryBytes` fails closed with `limit_exceeded`, exit code `4`).
  - Each full run is sorted stably in-memory by `(sort_key, in_run_ordinal)` (parallel deterministic merge-sort across `threads` on native when `threads > 1`, strictly identical to `1T` stable sort).
  - **Zero-spill fast path:** If EOF is reached within the first run, the sorted records are written directly to the final `BgzfWriter` with zero temporary storage I/O.
  - **External-spill path:** Each full run is serialized to a temporary spill handle via `SpillStore` (native temp file or browser OPFS file). At input EOF, all runs `0..R-1` are merged via `moonwater-bam-merge`'s exact k-way merge (with contiguous-group multi-pass reduction if `R > maxMergeFanIn`).
  - **Guaranteed Spill-Budget Invariance:** Because run $r$ contains strictly earlier input ordinals than run $r+1$, in-run sorting is stable, and `bam-merge` breaks ties by `(shard_index, in_shard_ordinal)`, the emitted record sequence—and therefore every compressed output BGZF byte—is **mathematically identical** regardless of `maxMemoryBytes`, `maxMergeFanIn`, `spillCompressionLevel`, or `threads`.
- **Execution Settings (Zero Effect on Output Bytes):**
  - `maxMemoryBytes`: `u64` (default `268_435_456` / `256 MiB` native CLI; `33_554_432` / `32 MiB` browser Web Worker; minimum `65_536` / `64 KiB`).
  - `maxMergeFanIn`: `usize` (default `64`, minimum `2`).
  - `maxSpillBytes`: `u64` (default `17_179_869_184` / `16 GiB` native CLI; explicit quota-checked OPFS ceiling in browser; fails closed with `STATUS_LIMIT (4)` / `spill_limit_exceeded` if exceeded).
  - `spillCompressionLevel`: `u32` (`0` uncompressed or `1` fast BGZF for temporary runs; default `1` to minimize disk/OPFS footprint; strictly ephemeral and never affects final output bytes).
  - `tempDir`: optional native host path (defaults to OS temp dir under a unique process-scoped subdirectory; cleaned up unconditionally via RAII drop guards).
  - `threads`: `usize` (default `1`; deterministic parallel run sort + parallel BGZF encode/decode).

---

### 3.3 Spill Abstraction & Zero-Host-Import WASM Architecture

To honor **both** Constitution Article 6 (bounded external storage for global sort/merge) and Constitution Article 3 / [ADR-0014](0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md) (**`0` WASM host imports `{}`**), spill I/O is cleanly split at the adapter boundary:

1. **Core Rust `SpillStore` Trait (`crates/bam-sort`, `#![forbid(unsafe_code)]`):**
   - Pure trait abstracting run creation (`create_run` → `Write`), finalization (`finish_run` → `Handle`), reopening (`open_run` → `Read`), and deterministic cleanup (`remove_run`).
   - **Native CLI (`crates/cli`):** `FsSpillStore` backed by private temporary files with opaque PHI-safe names (`mw-run-000001.tmp`), byte-budget accounting against `maxSpillBytes`, and RAII cleanup on both success and error/poison paths.
   - **WASI / Unit Tests:** `MemorySpillStore` (bounded `Vec<Vec<u8>>` enforcing `maxSpillBytes`) or WASI preopened temp directory when explicitly provided.
2. **Zero-Host-Import Browser WASM + OPFS (`crates/bam-sort-wasm`, `crates/bam-merge-wasm`, `packages/moonwater-wasm/src/sink.ts`):**
   - Neither WASM module imports any filesystem, WASI, or JS host functions (`WebAssembly.Module.imports(mod)` is strictly `[]`).
   - **Phase 1 — Chunked Run Generation (`bam-sort-wasm`):** The Web Worker streams input BAM slices (`File.slice()`) into `bam-sort-wasm`. Whenever linear-memory record buffers hit `maxMemoryBytes`, `bam-sort-wasm` sorts the run in memory and returns a structured status (`STATUS_SPILL_RUN_READY`) with run bytes drained in bounded chunks via `mw_output_ptr()`/`mw_output_len()`. The Worker writes each run to an ephemeral OPFS file (`FileSystemSyncAccessHandle`) and signals `mw_sort_ack_spill()`, releasing linear memory before ingesting the next chunk. If the entire input fits in one run, no OPFS spill file is created and the final sorted BGZF BAM drains straight to the user's output disk sink.
   - **Phase 2 — Demand-Paged k-Way Merge (`bam-merge-wasm`):** For `R >= 2` spilled OPFS runs (or standalone multi-file `bam-merge` in the browser), the Worker initializes `bam-merge-wasm` with shard count `K` (`<= maxMergeFanIn`). On each step `mw_merge_step()`, the WASM min-heap either emits compressed output BGZF chunks to `mw_output_ptr()`/`mw_output_len()`, or returns a structured `NEED_SHARD_CHUNK(shard_idx)` request. The Worker slices the next `64 KiB` chunk from OPFS handle / `File` `shard_idx` and calls `mw_merge_push_shard(shard_idx, chunk)`. If `K > maxMergeFanIn`, the Worker runs deterministic contiguous-group intermediate merge passes into OPFS and removes all temporary OPFS spill files inside a `finally` block.
   - **Provenance & Offline Guarantee:** The entire sort/merge runs locally inside the browser Worker with zero network access, bounded Worker RAM (`~maxMemoryBytes + O(K * 64 KiB)`), and exact byte-for-byte SHA-256 identity with the native `moonwater` CLI.

---

### 3.4 Verification, Differential Oracles, & Lean 4 Formal Proofs

1. **Live Differential Oracles ([ADR-0032](0032-ci-reference-oracle-incumbents.md)):**
   - `validation/bam-merge/verify_reference.py`: cross-validates `moonwater.bam-merge` against live `samtools merge 1.19.2` across coordinate and queryname modes, multi-shard ties, unplaced unmapped records (`ref_id == -1`), empty shards, `@RG`/`@PG` headers, and fail-closed out-of-order / `@SQ`-mismatch rejection.
   - `validation/bam-sort/verify_reference.py`: cross-validates `moonwater.bam-sort` against live `samtools sort 1.19.2` (default coordinate and `-n` queryname) across reverse-sorted, random-shuffled, multi-contig, long-read (`CG:B,I`), unmapped-only, and tied-coordinate inputs.
   - **Spill-budget & target-parity invariance suite (`validation/invariance/`):** Verifies exact output `.bam` SHA-256 equality across `maxMemoryBytes ∈ {64 KiB, 256 KiB, 1 MiB, 64 MiB}`, `maxMergeFanIn ∈ {2, 3, 64}`, `threads ∈ {1, 4}`, native CLI, `wasm32-wasip1`, and browser `wasm32-unknown-unknown` (OPFS spill mock + Playwright E2E).
   - **Ugly-Data Gauntlet extension:** Adds truncated BGZF, corrupt BAM record lengths, out-of-order shards with lying `@HD SO:coordinate`, colliding `@RG` attributes, and oversized single-record limit rejections.
2. **Lean 4 Specification Proofs (`formal/lean/Moonwater/ExternalSortMerge.lean`, audited by `VerifyAxioms.lean`):**
   - **k-Way Merge Sortedness:** Given $K$ individually sorted lists under a total preorder $\preceq$, `kwayMerge` outputs a globally sorted list.
   - **k-Way Merge Conservation (Permutation / Multiset Preservation):** Every record in the input shards appears in `kwayMerge` with exact preserved multiplicity (zero dropped or duplicated reads).
   - **External Merge-Sort Correctness:** Partitioning any input list into arbitrary non-empty contiguous runs, stably sorting each run, and stably k-way merging produces a sorted permutation (`List.Perm`) of the input.
   - **Spill-Budget & Fan-In Invariance Theorem:** For any two arbitrary contiguous partitions $P_1, P_2$ of the same input list and any contiguous merge-tree fan-in $F \ge 2$, the resulting output lists are **propositionally equal** (`externalSort P1 F1 xs = externalSort P2 F2 xs`).

---

## 4. Open Contract Questions (Decisions Required Before Implementation)

Please approve or override the **(Recommended)** defaults below before implementation begins:

1. **Deterministic tie-breaking for equal sort keys in `bam-merge` and `bam-sort`:**
   - **(Recommended) Option A — Stable input/shard order `(sort_key, shard_index, in_shard_ordinal)`:** Matches `samtools merge` / `samtools sort` stability, adds zero per-record comparison overhead, and makes `bam-sort` output strictly invariant to `maxMemoryBytes` and `maxMergeFanIn` under contiguous-group merge trees.
   - **Option B — Full canonical content tie-breaker `(sort_key, qname, flag, rnext, pnext, tlen, raw_record_bytes)`:** Makes `bam-merge` invariant to shard permutation, at the cost of diverging from `samtools` stability on duplicate coordinates and extra per-tie decoding cost.

2. **`bam-merge` `@SQ` reference dictionary & `@RG` header collision defaults:**
   - **(Recommended) Option A — Strict `@SQ` equality (`refDictPolicy: "strict"`) and fail-closed `@RG` conflict (`rgCollisionPolicy: "reject"`):** Requires identical `@SQ` `(SN, LN)` sequences across all shards (matching `bam-cat` ADR-0026), deduplicates byte-identical `@RG` lines, and fails closed (exit code `2`) if two shards declare the same `@RG ID:` with conflicting attributes.
   - **Option B — Automatic `@SQ` union remapping & `@RG ID:` renaming:** Rewrites `ref_id`/`next_ref_id` and `RG:Z:` auxiliary tags on the fly (higher complexity and mutates read payloads silently).

3. **`queryname` sort order convention (`natural` vs. `lexicographical`):**
   - **(Recommended) Option A — Default `querynameOrder: "natural"` (`samtools sort -n` `strnum_cmp`, SAMv1 `SS:queryname:natural`) with explicit opt-in `"lexicographical"` (`SS:queryname:lexicographical`):** Gives out-of-the-box differential parity with `samtools sort -n` / `samtools merge -n` while explicitly exposing byte-lexicographic ordering and stamping `@HD SS:` honestly.
   - **Option B — Strict ASCII byte-lexicographical only:** Simpler comparator, but diverges from `samtools sort -n` whenever read names contain variable-width numeric suffixes (e.g., `read2` vs. `read10`).

4. **Browser WASM external-spill & k-way merge ABI surface (0-host-import preservation):**
   - **(Recommended) Option A — Additive zero-host-import demand-paged state machine (`crates/wasm-abi` + `packages/moonwater-wasm` OPFS driver):** Keeps `WebAssembly.Module.imports(mod)` strictly empty (`{}`) while enabling multi-gigabyte browser OPFS sorting (`bam-sort-wasm` yields sorted runs to OPFS) and merging (`bam-merge-wasm` requests chunks by `shard_idx`), alongside standard `moonwater-stream-v2` sequential push for small in-memory merges.
   - **Option B — In-memory WASM only for Wave C (`STATUS_LIMIT` above browser RAM cap):** Defers browser OPFS spill to a subsequent ADR and limits large-file external sort/merge to native CLI.

5. **Empty (header-only, 0-record) shards and unplaced unmapped records (`ref_id == -1`):**
   - **(Recommended) Option A — Accept valid 0-record shards (after header validation) and place `ref_id == -1` strictly after all placed records (`ref_id >= 0`):** Matches SAMv1 §1.3, `samtools merge`/`sort`, and `moonwater.bam-index` ([ADR-0026](0026-variadic-streaming-ports-bam-cat-and-bam-index.md) §4 #2) so unaligned/empty flowcell batches compose cleanly without special-casing.
   - **Option B — Reject 0-record shards fail-closed:** Prevents silent empty-shard inputs, at the cost of breaking batch pipelines where an adaptive-sampling or time-sliced shard legitimately has zero matching reads.
