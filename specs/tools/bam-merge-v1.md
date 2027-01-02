# Contract: `moonwater.bam-merge` (`0.1.0`, `experimental`)

- **Tool ID:** `moonwater.bam-merge`
- **Version:** `0.1.0` (`maturity: "experimental"`, approved 2027-01-01 under [ADR-0038](../../docs/decisions/0038-goal-5-wave-c-bam-merge-and-bounded-spill-bam-sort.md))
- **Domain:** `alignments`
- **Kind:** `transform`
- **Numerical profile:** `exact`
- **Classification:** Optional format adapter reusing ADR-0004/ADR-0012/ADR-0031 pure-Rust `flate2` (`miniz_oxide` + `crc32fast`) via `moonwater-bamio` (0 new external crates, `#![forbid(unsafe_code)]`, zero WASM host imports `{}` across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`).
- **Scientific validation:** `not-provided`.

---

## 1. Purpose

Deterministically merges `K >= 1` independently coordinate-sorted or queryname-sorted SAMv1 §4.1 BGZF-compressed (or RFC 1952 gzip-compressed) SAMv1 §4.2 binary BAM shards into a single globally sorted deterministic BGZF BAM stream.

Unlike `moonwater.bam-cat` (which preserves shard order verbatim without re-sorting), `moonwater.bam-merge` performs an ordered k-way min-heap merge across overlapping shards while verifying per-shard monotonicity on every record and enforcing strict header compatibility.

---

## 2. Ports & ABIs

| Direction | Port | Type | Variadic | Semantic Contract | Description |
| --- | --- | --- | --- | --- | --- |
| Input | `alignments` | `bytes` v1 | Yes (`minItems: 1`) | `semantic.alignments.bam-v1` | Ordered sequence of `K >= 1` independently sorted SAMv1 BAM shards (`0..K-1`). |
| Output | `merged` | `bytes` v1 | No | `semantic.alignments.bam-v1` | Globally sorted deterministic SAMv1 §4.1 BGZF BAM terminated by canonical 28-byte `BGZF_EOF_BLOCK`. |

- **Standard WASM ABI:** [`moonwater-stream-v2`](../types/moonwater-stream-v2.md) (`[{"minItems":1,"name":"alignments","variadic":true}]`) for bounded variadic merges.
- **Additive Zero-Host-Import Demand-Paged Merge ABI (`ADR-0038` §3.3):** Exports `mw_merge_begin`, `mw_merge_step`, `mw_merge_push_shard`, `mw_merge_end_shard`, `mw_merge_abort` with `WebAssembly.Module.imports(mod).length === 0`, enabling browser OPFS hosts to merge arbitrarily large shards in $O(K \cdot 64\text{ KiB})$ RAM.
- **CLI inputs:** Positional `<BAM1> [BAM2 ...]`, repeatable `--input-port alignments=<PATH>`, and/or `--input-list <MANIFEST_PATH>`.

---

## 3. Explicit Scientific Configuration (`schema.moonwater.bam-merge.v1`)

Unknown or duplicate fields fail closed with exit code `3` (`invalid_config`).

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `sortOrder` | `"coordinate"` \| `"queryname"` | `"coordinate"` | Target global sort order enforced on inputs and emitted in output. |
| `querynameOrder` | `"natural"` \| `"lexicographical"` | `"natural"` | Queryname comparator used when `sortOrder == "queryname"` (`"natural"` = SAMv1 `SS:queryname:natural` / `strnum_cmp`; `"lexicographical"` = unsigned UTF-8 byte order). |
| `refDictPolicy` | `"strict"` | `"strict"` | Requires exact binary `@SQ` `(SN, LN)` equality and identical `ref_id` ordering across all `K` shards. |
| `rgCollisionPolicy` | `"reject"` | `"reject"` | Deduplicates byte-identical `@RG` lines in first-seen shard order and fails closed with `header_read_group_conflict` if two shards define the same `@RG ID:` with differing fields. |
| `pgCollisionPolicy` | `"deduplicate_or_suffix"` | `"deduplicate_or_suffix"` | Preserves identical `@PG` lines once and deterministically disambiguates colliding `@PG ID:` entries with `.s<shard_idx>` without mutating alignment record `PG:Z:` tags. |
| `compressionLevel` | integer (`0..=9`) | `6` | Output BGZF DEFLATE compression level (ADR-0029; deterministic BGZF framing `MTIME=0`, `XFL=0`, `OS=255`). |
| `requireBgzfEof` | boolean | `false` | When `true`, rejects any shard lacking the trailing 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` with exit code `2` (`missing_bgzf_eof`). |

---

## 4. Exact Merge, Ordering & Header Semantics

### 4.1 Sort Keys & Stable Tie-Breaking
1. **Coordinate key (`sortOrder == "coordinate"`):** `(ref_id_rank, pos)` ascending, where:
   - `ref_id >= 0` maps to `ref_id as u32`,
   - unplaced unmapped records (`ref_id == -1`) map to `u32::MAX` (strictly after all placed records per SAMv1 §1.3),
   - `pos: i32` compares ascending.
2. **Queryname key (`sortOrder == "queryname"`):**
   - **`"natural"` (`strnum_cmp`):** Compares `QNAME` bytes left-to-right; whenever both current bytes are ASCII digits (`0..=9`), advances past leading `'0'`s in each numeric run, compares the remaining non-zero digit runs by length first and then byte-by-byte, and continues after both runs when numerically equal.
   - **`"lexicographical"`:** Strict unsigned byte slice comparison (`a.cmp(b)`).
3. **Deterministic Tie-Breaker:** Equal sort keys break ties strictly by `(shard_index, in_shard_ordinal)` ascending (0-based shard index and 0-based within-shard record index).

### 4.2 Fail-Closed Monotonicity Verification
- `@HD SO:` is never trusted blindly.
- On every shard `s`, `moonwater.bam-merge` tracks `prev_key` and checks `curr_key >= prev_key` for every record.
- Any out-of-order record immediately poisons the session and fails closed with `unsorted_bam` (exit code `2`), reporting only PHI-safe `shardIndex` and `recordIndex`.
- Valid 0-record (header-only) shards are accepted after header validation and gzip/BGZF EOF verification.

### 4.3 Header Validation & Canonical Merging
1. **`@HD SO:` compatibility:** Every shard's `@HD SO:` (if present) must match `sortOrder` or be `SO:unknown`. Contradictory `SO:` values (e.g., `SO:unsorted` or `SO:queryname` during coordinate merge) fail closed with `header_sort_order_mismatch` (exit code `2`).
2. **`@SQ` reference dictionary:** Exact `(SN, LN)` equality at every `ref_id` across shards `0..K-1`; any mismatch fails closed with `header_sq_mismatch` (exit code `2`).
3. **`@RG` lines:** Byte-identical `@RG` lines are deduplicated in first-seen order; same `@RG ID:` with differing fields fails closed with `header_read_group_conflict` (exit code `2`).
4. **`@PG` lines:** Byte-identical `@PG` lines are deduplicated; colliding `@PG ID:` entries from shard `s` are deterministically suffixed `.s<s>` (updating same-shard `PP:` links when their parent in the same shard was suffixed).
5. **`@CO` lines:** Preserved in first-seen order without duplicates.
6. **Canonical output header:** Emits `@HD\tVN:1.6\tSO:coordinate` (or `@HD\tVN:1.6\tSO:queryname\tSS:queryname:<natural|lexicographical>`), followed by `@SQ`, merged `@RG`, merged `@PG`, and merged `@CO` lines.

---

## 5. Execution Settings & Fan-In Invariance

Execution settings control only memory, file descriptors, temporary spill storage, and concurrency—they **MUST NEVER** alter a single output byte:

- `maxDecompressedBytes`: per-shard decompressed byte ceiling (default `4 GiB`).
- `maxMergeFanIn`: maximum open shards per merge pass (default `64`, minimum `2`). When `K > maxMergeFanIn`, executes a deterministic **contiguous-group multi-pass merge tree** (`[0..F)`, `[F..2F)`, …) via `SpillStore` (`FsSpillStore` with PHI-safe `mw-run-000001.tmp` filenames and RAII cleanup on native, `MemorySpillStore` in memory, or OPFS in browser), feeding all original `0..K-1` headers into one shared `HeaderMerger` during Pass 1 so the output header and record order are bit-for-bit identical to a single $K$-way pass.
- `maxSpillBytes`: active temporary spill byte cap (default `16 GiB`; fails closed with `spill_limit_exceeded`, exit code `4`).
- `spillCompressionLevel`: `0` or `1` (default `1`) for temporary intermediate pass files only.
- `threads`: worker threads `>= 1` (default `1`; parallel BGZF inflation/deflation with strict `1T == NT` byte identity).

---

## 6. Exit Codes & Error Kinds

| Exit Code | Meaning | Canonical Error Kinds |
| --- | --- | --- |
| `0` | Success; globally sorted BGZF BAM emitted | — |
| `1` | Host I/O error | `io_error` |
| `2` | Invalid input BAM/BGZF, header conflict, or unsorted shard | `invalid_bgzf`, `invalid_bam`, `missing_bgzf_eof`, `header_sq_mismatch`, `header_read_group_conflict`, `header_sort_order_mismatch`, `unsorted_bam`, `truncated_input` |
| `3` | Invalid configuration or ABI protocol error | `invalid_config`, `too_few_input_items`, `unterminated_stream_item` |
| `4` | Execution resource or counter limit exceeded | `spill_limit_exceeded`, `limit_exceeded`, `overflow` |
