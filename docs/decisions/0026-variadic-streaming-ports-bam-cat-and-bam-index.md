# ADR-0026: Variadic Streaming Input Ports (`moonwater-stream-v2`), Named Binary Recipe Outputs, `moonwater.bam-cat`, and `moonwater.bam-index`

- **Date:** 2026-12-23
- **Status:** Accepted (Approved by maintainer on 2026-12-23)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `specs/types/moonwater-stream-v2.md`, `specs/tools/bam-cat-v1.md`, `specs/tools/bam-index-v1.md`, `crates/wasm-abi`, `crates/bamio`, `crates/bam-cat` (+ `-wasm`), `crates/bam-index` (+ `-wasm`), `crates/cli`, `recipes/bam-cat-and-index.json`, `packages/moonwater-wasm`, `web/`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 9 (Measured Efficiency), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), 12 (Versioning & Human Authority), and 13 (Compiled Recipes and the Evidence Catalog)

---

## 1. Context

Oxford Nanopore Technologies (ONT) sequencers running MinKNOW and Dorado routinely emit runs as dozens to thousands of small batch `.bam` files (commonly unaligned basecalled BAMs with `MM`/`ML` modification tags, or sharded aligned BAMs). In low-to-middle income country (LMIC) laboratories and browser-first clinical portals, consolidating those batch BAMs into a single BAM—and indexing coordinate-sorted BAMs (`.bai` / `.csi`) for random-access slicing—currently forces users out of Moonwater and back into native `samtools` / Conda / Docker installations.

This creates three concrete gaps in the `v1.7.0` catalog:

1. **No BAM concatenation microtool:** All 8 existing BAM microtools consume a single BAM input (`bam-stats`, `bam-depth`, `bam-allele-counts`, `bam-mod-pileup`, `bam-filter`, `bam-redact`, `bam-chimeric`, `bam-umi-stats`). Plain byte concatenation (`cat *.bam`) produces corrupt BAMs because every input carries its own binary `BAM\x01` header and trailing 28-byte `BGZF_EOF_BLOCK`.
2. **No `.bai` / `.csi` index writer:** `moonwater-bamio` ([ADR-0017](0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md) Pillar 5) reads `.bai`, `.tbi`, and `.csi` indices and slices indexed BAMs, but cannot generate `.bai` or `.csi` indices.
3. **Fixed-arity input ports & JSON-only multi-sink recipes:**
   - [`moonwater-abi-v2`](../../specs/types/moonwater-abi-v2.md) and [`moonwater-stream-v1`](../../specs/types/moonwater-stream-v1.md) assume a fixed list of named single-stream ports, and `moonwater run` rejects duplicate `--input-port` names.
   - Multi-sink recipes ([ADR-0009](0009-single-pass-fanout-recipes.md), [ADR-0011](0011-multi-port-recipes-and-dag-execution.md)) currently restrict 2+ terminal sinks to structured JSON bundles, preventing a single-pass recipe from emitting two binary files (e.g., `merged.bam` + `merged.bam.bai`/`.csi`).

### Four-Gate Anti-Drift Evaluation ([Roadmap](../roadmap.md))

The post-`v1.3.0` freeze on new microtools remains the default rule. Lifting the freeze for `moonwater.bam-cat` and `moonwater.bam-index` passes all four anti-drift gates:

1. **Last-Mile Priority Gate:** Unblocks an active, immediate LMIC / ONT Dorado browser-WASM workflow where users otherwise must install `samtools` just to consolidate run output.
2. **Seam & Deployment ROI Gate:** Eliminates the `samtools` boundary for ONT batch consolidation and BAM indexing across zero-upload browsers (`@moonwater/wasm` + OPFS / disk sinks) and single-binary CLI runs under one [ADR-0008](0008-self-certifying-provenance-receipts.md) provenance receipt.
3. **Honest Oracle Gate:** Both tools implement closed-form SAMv1 (`§4.1`, `§4.2`, `§5.2`) and `CSIv1` specifications with exact integer semantics and live differential oracles (`samtools cat`, `samtools index`).
4. **Constitutional Zero-Bloat Gate:** `0` new external Rust crates in `Cargo.lock` (reusing strictly `moonwater-bamio`'s existing ADR-0004/ADR-0012 pure-Rust `flate2` boundary), `#![forbid(unsafe_code)]` in all scientific crates, and `0` WASM host imports (`{}`).

---

## 2. Decisions

### 2.1 Non-Negotiable Constitutional Invariants

- **Zero new external dependencies:** `Cargo.lock` remains unchanged (`scripts/ci/check-deps.py` passes with zero new crates).
- **100% backwards compatibility for frozen `1.0.0` catalog:** All 42 existing `1.0.0` microtools, 16 existing `1.0.0` recipes, `moonwater-abi-v1`, `moonwater-abi-v2`, and `moonwater-stream-v1` remain untouched.
- **Explicit burn-in maturity (`0.1.0` `experimental`):** Following [ADR-0017](0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), `moonwater.bam-cat`, `moonwater.bam-index`, and `moonwater.bam-cat-and-index` ship initially at `0.1.0` (`maturity: "experimental"`) until differential characterization against pinned `samtools` and real ONT Dorado corpus burn-in justify a separate `1.0.0` graduation ADR. Every tool and recipe retains `scientificValidation: "not-provided"`.
- **WASM-first with native/WASI parity:** All new tools and ABI extensions must produce bit-for-bit identical outputs across native CLI, `wasm32-wasip1`, and `wasm32-unknown-unknown` browser Web Workers.

---

### 2.2 Variadic Streaming Input Ports (`moonwater-stream-v2`)

Defined in [`specs/types/moonwater-stream-v2.md`](../../specs/types/moonwater-stream-v2.md):

1. **Additive WASM streaming ABI (`mw_stream_abi_version() == 2`):**
   - Preserves all 6 `moonwater-stream-v1` exports and adds two exports in `crates/wasm-abi` (reusing the single reviewed `borrow_host_slice` FFI boundary, adding zero new `unsafe` invariants):
     - `mw_stream_port_specs() -> u32`: returns canonical UTF-8 JSON describing each port in required ingestion order, e.g., `[{"minItems":1,"name":"alignments","variadic":true}]`.
     - `mw_stream_end_item(port_ptr: u32, port_len: u32) -> u32`: signals EOF of the current item on the active variadic port, flushing any emitted bytes without closing the port so subsequent `mw_stream_push` calls begin item `k + 1`.
   - `mw_stream_end_port` seals the variadic port once all items have been ended and verifies `completed_items >= minItems`.
   - `StreamMeta` adds an optional execution limit `maxItems` (default `100_000`; strictly an execution guard, never altering valid scientific output).
   - Existing `moonwater-stream-v1` modules (`mw_stream_abi_version() == 1`) remain 100% valid and unchanged.
2. **Tool manifest schema (`moonwater-tool.json`):**
   - Input port objects gain optional `"variadic": boolean` (default `false`) and `"minItems": integer` (default `1` when `variadic: true`).
3. **Unified CLI (`moonwater run` & `moonwater run-recipe`):**
   - For ports declared `variadic: true`, `--input-port <name>=<PATH>` may be repeated in explicit order (order is scientifically significant for concatenation and preserved verbatim).
   - Add `--input-list <name>=<MANIFEST_PATH>` (UTF-8 newline-delimited list of file paths, one path per non-empty line, strictly ordered; avoids OS `ARG_MAX` limits when combining hundreds or thousands of ONT batch BAMs).
   - Non-variadic ports continue to reject duplicate `--input-port` with `EXIT_CONFIG (3)`.
4. **Browser WASM (`@moonwater/wasm` & `web/`):**
   - Hosts stream one `File` / `Blob` at a time via `File.slice()` (`<= 16 MiB` chunks) → `mw_stream_push` → `mw_stream_end_item` → next file → `mw_stream_end_port` → `mw_stream_finish`, draining emitted BGZF output bytes straight to a streaming disk sink (OPFS / `FileSystemWritableFileStream` via `packages/moonwater-wasm/src/sink.ts`) in $O(1)$ RAM.
   - Input file ordering in the UI must be explicit and visible to the user (defaulting to deterministic UTF-8 code-unit lexicographic filename sort with manual reorder controls; never silent OS-dependent enumeration order).
5. **ADR-0008 Provenance Receipts:**
   - Variadic input ports record an ordered array of per-item `{ sha256, bytes }` digests (hashed incrementally while streaming) plus total item count so both file contents and concatenation order are cryptographically attested.

---

### 2.3 `moonwater.bam-cat@0.1.0` (`specs/tools/bam-cat-v1.md`)

A pure-Rust, `#![forbid(unsafe_code)]`, zero-recompression BGZF BAM concatenator designed primarily for large multi-batch ONT Dorado unaligned BAMs and sharded aligned BAMs:

- **Zero-recompression BGZF block splicing:**
  - Input #1: validates BGZF framing and binary `BAM\x01` header + `@SQ` reference dictionary, then streams all BGZF blocks verbatim while stripping only the trailing 28-byte `BGZF_EOF_BLOCK`.
  - Inputs #2…#N: inflates *only* the leading header BGZF block(s) to validate `@SQ` and `@RG` contracts, re-compresses *only* the single boundary BGZF block straddling the end of the binary header and the start of alignment record #1, and raw-copies all remaining BGZF blocks verbatim (stripping only the trailing 28-byte `BGZF_EOF_BLOCK`).
  - Finalizes with a single canonical 28-byte `BGZF_EOF_BLOCK`.
  - Executes in strictly $O(\text{header} + 64\text{ KiB})$ RAM regardless of total BAM size (100+ GB) or batch count.
- **Strict BGZF input requirement:** Every input must be valid SAMv1 §4.1 BGZF (`BC` subfield present in every member). Non-BGZF plain gzip fails closed with exit code `2` (`invalid_bgzf`) so zero-recompression semantics remain predictable and fast.
- **Exact `@SQ` reference dictionary equality:** Every input must match input #1's binary reference dictionary (`n_ref` and every `(name, length)` in exact `ref_id` order). Unaligned Dorado BAMs (`n_ref == 0` in all inputs) satisfy this trivially.
- **Header policy (`headerPolicy`, default `"strict"`):**
  - `"strict"` (default): emits input #1's SAM header verbatim and fails closed (`header_read_group_mismatch`, exit code `2`) if any subsequent input declares an `@RG` `ID:` not present in input #1's header—catching accidental cross-barcode or cross-flow-cell mixing without breaking single-pass streaming.
  - `"first"`: emits input #1's SAM header verbatim and enforces `@SQ` equality only, ignoring `@RG`/`@PG`/`@CO` differences (matching `samtools cat` parity).
- **Explicit block verification toggle (`verifyBlocks`, default `false`):**
  - `false`: validates BGZF member headers/framing (`ID1/ID2/CM/FLG/BC/BSIZE`) and copies compressed payloads verbatim (matching `samtools cat` throughput).
  - `true`: inflates every BGZF block to verify its DEFLATE stream, CRC32 checksum, and `ISIZE` trailer while still emitting the verified raw BGZF blocks (for strict integrity checks over unreliable clinic storage/transfers).
- **Sort-order honesty:** Preserves input #1's `@HD` line verbatim; explicitly documents that `bam-cat` does not re-sort records.

---

### 2.4 `moonwater.bam-index@0.1.0` (`specs/tools/bam-index-v1.md`)

A pure-Rust, `#![forbid(unsafe_code)]`, single-pass streaming `.bai` (SAMv1 §5.2) and `.csi` (CSIv1) index generator reusing `moonwater-bamio`:

- **Single-pass streaming over BGZF virtual offsets:** Tracks each BGZF block's compressed file offset (`coffset`) and each record's in-block uncompressed offset (`uoffset`) to form exact 64-bit `VirtualOffset`s (`coffset << 16 | uoffset`). Fails closed (`invalid_bgzf`, exit code `2`) on non-BGZF plain gzip because virtual offsets are undefined without BGZF block boundaries.
- **Minimal record parsing (ONT long-read safe):** Reads only the fixed 32-byte BAM record core + CIGAR (`n_cigar_op`) to compute reference span and bin—skipping `SEQ`, `QUAL`, and unrelated auxiliary tags—while checking SAMv1 §4.2.2 `CG:B,I` sentinel records so ultra-long ONT reads (>65,535 CIGAR ops) receive exact reference end positions and bin assignments.
- **Strict coordinate-sort verification:** Enforces exact `(ref_id, pos)` monotonicity on every record (unplaced unmapped records `ref_id == -1` permitted only after all placed records) and fails closed with `unsorted_bam` (exit code `2`), never trusting `@HD SO:` blindly ([Constitution Article 6](../../CONSTITUTION.md#L252-L253)).
- **Both `.bai` and `.csi`:**
  - `format: "bai"` (default): uncompressed SAMv1 §5.2 `BAI\x01` index (`min_shift = 14`, `depth = 5`, 16 KiB `ioffset` linear index, pseudo-bin `37450` mapped/unmapped metadata, `n_no_coor` footer). Fails closed with `coordinate_exceeds_bai_limit` if any reference length or alignment end exceeds $2^{29} = 536,870,912$ bp.
  - `format: "csi"`: BGZF-compressed CSIv1 `CSI\x01` index with configurable `minShift` (default `14`) and `depth` (default `5`), supporting arbitrary contig lengths (`minShift + 3 * depth <= 62`), per-bin `loffset`, metadata pseudo-bin, and `n_no_coor` footer.
- **Exact chunk-coalescing & differential parity:** Produces valid `.bai` and `.csi` indices verified differentially against `samtools index` via both direct structure comparison and round-trip region slicing (`samtools view` + `moonwater slice`).

---

### 2.5 Named Binary Recipe Outputs & Curated Recipe `moonwater.bam-cat-and-index@0.1.0`

1. **Additive `"outputs"` binding in recipe schema:**
   - Recipes gain an optional `"outputs"` array mirroring `"inputs"` ([ADR-0011](0011-multi-port-recipes-and-dag-execution.md)):
     ```json
     "outputs": [
       { "name": "alignments", "fromStep": "concat", "fromPort": "concatenated" },
       { "name": "index", "fromStep": "index", "fromPort": "index" }
     ]
     ```
   - Allows any step output (including an intermediate step like `concat` that also feeds `index`) to be emitted as a named binary or JSON recipe output in a single pass—with zero changes to existing single-sink or ADR-0009 JSON-bundle recipes when `"outputs"` is omitted.
   - **CLI:** `moonwater run-recipe <recipe> --output-port alignments=merged.bam --output-port index=merged.bam.bai` (rejects `--output` when multiple named binary outputs exist).
   - **Browser (`@moonwater/wasm` / OPFS Recipe Runner):** Streams each named output concurrently to its own sink (OPFS / `FileSystemWritableFileStream` / `Uint8Array`).
   - **ADR-0008 Receipts:** Records a sorted map of `{ "<name>": { "sha256": "...", "bytes": N } }` digests across all named recipe outputs.
2. **Curated recipe `recipes/bam-cat-and-index.json` (`0.1.0`, `experimental`):**
   - Streams variadic `alignments` → `moonwater.bam-cat` → fans out in a single pass to named output `alignments` (`merged.bam`) and `moonwater.bam-index` → named output `index` (`merged.bam.bai` / `.csi`), emitting both files with one provenance receipt.
   - *(Usage note documented in recipe summary: `bam-index` requires globally coordinate-sorted output, so `bam-cat-and-index` applies to coordinate-sorted non-overlapping shards or unaligned BAMs under the approved `n_ref == 0` policy; for unsorted or overlapping per-batch aligned BAMs, run `bam-cat` alone or sort upstream.)*

---

## 3. Explicitly Deferred Scope

- **`moonwater.bam-merge` (k-way merge of independently coordinate-sorted BAMs):** Deferred to a separate ADR if demand arises; requires multi-open-stream concurrent pulling (`O(K)` readers + FD-bounded fan-in).
- **`moonwater.bam-sort` (external coordinate/queryname merge-sort):** Deferred; requires bounded temporary spill storage across native/OPFS.
- **Multi-run `@RG`/`@PG` header merging (`headerPolicy: "merge-headers"`):** Deferred; can be added later without breaking `"strict"` or `"first"` by pre-scanning leading header blocks while still raw-copying all alignment body blocks.

---

## 4. Recorded Maintainer Decisions (Approved 2026-12-23)

1. **`bam-cat` non-BGZF plain gzip inputs:** **Approved** — reject plain RFC 1952 gzip lacking the BGZF `BC` subfield with exit code `2` (`invalid_bgzf`), matching `samtools cat` and preserving guaranteed zero-recompression.
2. **`bam-index` on unaligned BAMs (`n_ref == 0`):** **Approved** — emit a valid 0-reference SAMv1 §5.2 `.bai` / CSIv1 `.csi` containing `n_ref = 0` and exact `n_no_coor = total_unmapped_reads`.
3. **Header policy default on `bam-cat`:** **Approved** — default `headerPolicy` to `"strict"` (input #1 header verbatim + verify all `@RG` IDs in inputs `2..N` exist in input #1) with `"first"` as opt-in `samtools cat` parity.
4. **Delivery phasing:** **Approved** — ship in three independently verifiable PRs:
   - **PR 1:** `moonwater-stream-v2` variadic ABI + `moonwater.bam-cat@0.1.0` (core + WASM + CLI + `@moonwater/wasm` + browser OPFS/disk-sink multi-file UI).
   - **PR 2:** `moonwater.bam-index@0.1.0` (`.bai` + `.csi` core + WASM + CLI + differential tests vs. `samtools index`).
   - **PR 3:** Named binary recipe `"outputs"` (`--output-port`) + `recipes/bam-cat-and-index.json` + browser multi-sink runner wiring.
