# Contract: `moonwater.bam-sort` (`0.1.0`, `experimental`)

- **Tool ID:** `moonwater.bam-sort`
- **Version:** `0.1.0` (`maturity: "experimental"`, approved 2027-01-01 under [ADR-0038](../../docs/decisions/0038-goal-5-wave-c-bam-merge-and-bounded-spill-bam-sort.md))
- **Domain:** `alignments`
- **Kind:** `transform`
- **Numerical profile:** `exact`
- **Classification:** Optional format adapter reusing `moonwater-bamio` and `moonwater-bam-merge` (ADR-0004/ADR-0012/ADR-0031 pure-Rust `flate2` / `miniz_oxide` + `crc32fast`, 0 new external crates, `#![forbid(unsafe_code)]`, zero WASM host imports `{}` across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`).
- **Scientific validation:** `not-provided`.

---

## 1. Purpose

Performs deterministic, bounded-memory external merge sort of unsorted (or differently sorted) SAMv1 §4.1 BGZF-compressed (or RFC 1952 gzip-compressed) SAMv1 §4.2 binary BAM streams into `"coordinate"` or `"queryname"` order.

Uses a zero-spill fast path when all alignment records fit within `maxMemoryBytes`, and automatically spills sorted runs through `SpillStore` (native RAII temporary directory or browser OPFS) and merges them via `moonwater.bam-merge` when records exceed `maxMemoryBytes`.

---

## 2. Ports & ABIs

| Direction | Port | Type | Semantic Contract | Description |
| --- | --- | --- | --- | --- |
| Input | `alignments` | `bytes` v1 | `semantic.alignments.bam-v1` | Input BGZF/gzip SAMv1 §4.2 binary BAM stream. |
| Output | `sorted` | `bytes` v1 | `semantic.alignments.bam-v1` | Deterministically sorted SAMv1 §4.1 BGZF BAM terminated by canonical 28-byte `BGZF_EOF_BLOCK`. |

- **Standard WASM ABIs:** [`moonwater-abi-v1`](../types/moonwater-abi-v1.md) (`mw_execute`) and [`moonwater-stream-v1`](../types/moonwater-stream-v1.md) (`["alignments"]`) for bounded inputs.
- **Additive Zero-Host-Import OPFS Spill-Sort ABI (`ADR-0038` §3.3):** Exports `mw_sort_begin`, `mw_sort_push`, `mw_sort_ack_spill`, `mw_sort_finish`, `mw_sort_abort` with `WebAssembly.Module.imports(mod).length === 0`. Emits `STATUS_SPILL_RUN_READY (10)` whenever linear memory reaches `maxMemoryBytes` and `STATUS_OK (0)` (zero-spill direct output) or `STATUS_FINAL_SPILL_RUN (13)` on finish.

---

## 3. Explicit Scientific Configuration (`schema.moonwater.bam-sort.v1`)

Unknown or duplicate fields fail closed with exit code `3` (`invalid_config`).

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `sortOrder` | `"coordinate"` \| `"queryname"` | `"coordinate"` | Target sort order. |
| `querynameOrder` | `"natural"` \| `"lexicographical"` | `"natural"` | Queryname comparator used when `sortOrder == "queryname"` (`"natural"` = SAMv1 `SS:queryname:natural` / `strnum_cmp`; `"lexicographical"` = strict unsigned UTF-8 byte order). |
| `compressionLevel` | integer (`0..=9`) | `6` | Output BGZF DEFLATE compression level (ADR-0029; deterministic BGZF framing `MTIME=0`, `XFL=0`, `OS=255`). |
| `requireBgzfEof` | boolean | `false` | When `true`, rejects any input BAM lacking the trailing 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` with exit code `2` (`missing_bgzf_eof`). |

---

## 4. Exact Sort, Header Normalization & Invariance Semantics

### 4.1 Sort Keys & Stability
1. **Coordinate order (`sortOrder == "coordinate"`):** Sorts by `(ref_id_rank, pos)` ascending, where `ref_id >= 0 => ref_id as u32` and `ref_id == -1 => u32::MAX` (unplaced unmapped records strictly follow all placed records per SAMv1 §1.3).
2. **Queryname order (`sortOrder == "queryname"`):** Sorts `QNAME` bytes under `querynameOrder` (`"natural"` `strnum_cmp` or `"lexicographical"`).
3. **Strict Stability:** Every input record receives its 0-based `input_ordinal`. Equal sort keys break ties strictly by `input_ordinal` ascending, turning the comparator into a strict total order.

### 4.2 Header Normalization
- Updates `@HD` `SO:` to `coordinate` or `queryname`.
- Strips stale `GO:` and incompatible `SS:` tags from `@HD`, and sets `SS:queryname:<natural|lexicographical>` when `sortOrder == "queryname"`.
- Preserves existing `@HD VN:` (defaulting to `VN:1.6` if absent) and any other non-`SO:`/`GO:`/`SS:` `@HD` tags, as well as all `@SQ`, `@RG`, `@PG`, and `@CO` lines verbatim in original order.
- If the input BAM lacks an `@HD` line, prepends `@HD\tVN:1.6\tSO:<order>[...]`.

### 4.3 External Spill-Budget, Fan-In & Thread Invariance
Because:
1. Each contiguous run $r$ holds strictly earlier `input_ordinal`s than run $r+1$,
2. Each run is sorted by the strict total order `(sort_key, input_ordinal)`, and
3. `moonwater.bam-merge` merges runs stably by `(sort_key, run_index, in_run_ordinal)` across contiguous fan-in groups,

the output record sequence—and every compressed BGZF output byte—is **mathematically bit-for-bit identical** regardless of `maxMemoryBytes`, `maxMergeFanIn`, `spillCompressionLevel`, `tempDir`, `threads`, or execution target (native CLI, `wasm32-wasip1`, or browser OPFS WASM).

---

## 5. Execution Settings (Zero Effect on Output Bytes)

| Setting | Default | Bounds | Semantics |
| --- | --- | --- | --- |
| `maxDecompressedBytes` | `4 GiB` | `>= 0` | Decompression-bomb guard on input stream (`limit_exceeded`, exit `4`). |
| `maxMemoryBytes` | `256 MiB` native / `32 MiB` browser | `>= 64 KiB` | Arena buffer cap per sorted run; a single record exceeding `maxMemoryBytes` fails closed with `limit_exceeded` (exit `4`). |
| `maxMergeFanIn` | `64` | `>= 2` | Max open spilled runs per merge pass before multi-pass contiguous-group reduction. |
| `maxSpillBytes` | `16 GiB` | `>= 0` | Maximum active temporary spill storage across live runs (`spill_limit_exceeded`, exit `4`). |
| `spillCompressionLevel` | `1` | `0..=1` | Ephemeral BGZF level for temporary spilled runs only. |
| `tempDir` | OS temp dir | optional | Native parent directory for private RAII spill subdirectory with PHI-safe `mw-run-000001.tmp` filenames. |
| `threads` | `1` | `>= 1` | Deterministic parallel run sort + parallel BGZF inflation/deflation (`1T == NT` byte identity). |

---

## 6. Exit Codes & Error Kinds

| Exit Code | Meaning | Canonical Error Kinds |
| --- | --- | --- |
| `0` | Success; deterministically sorted BGZF BAM emitted | — |
| `1` | Host I/O error | `io_error` |
| `2` | Invalid input BAM/BGZF or truncated stream | `invalid_bgzf`, `invalid_bam`, `missing_bgzf_eof`, `truncated_input` |
| `3` | Invalid configuration or ABI protocol error | `invalid_config` |
| `4` | Execution resource or counter limit exceeded | `spill_limit_exceeded`, `limit_exceeded`, `overflow` |
