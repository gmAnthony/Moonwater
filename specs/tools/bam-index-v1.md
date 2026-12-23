# Contract: `moonwater.bam-index` (`0.1.0`, `experimental`)

- **Tool ID:** `moonwater.bam-index`
- **Version:** `0.1.0` (`maturity: "experimental"`, approved 2026-12-23 under [ADR-0026](../../docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md))
- **Domain:** `alignments`
- **Kind:** `transform`
- **Numerical profile:** `exact`
- **Classification:** Optional format adapter reusing ADR-0004/ADR-0012 pure-Rust `flate2` (`miniz_oxide` + `crc32fast`) via `moonwater-bamio` (0 new external crates, `#![forbid(unsafe_code)]`, zero WASM host imports, portable across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`).
- **Scientific validation:** `not-provided`.

---

## 1. Purpose

Streams a coordinate-sorted SAMv1 §4.1 BGZF-compressed SAMv1 §4.2 binary BAM file in a single forward pass, strictly verifies coordinate sort order, and emits an exact SAMv1 §5.2 `.bai` or CSIv1 `.csi` binary virtual-offset index compatible with `samtools view`, `htslib`, and `moonwater slice`.

---

## 2. Ports & ABIs

| Direction | Port | Type | Semantic Contract | Description |
| --- | --- | --- | --- | --- |
| Input | `alignments` | `bytes` v1 | `semantic.alignments.bam-v1` | Coordinate-sorted SAMv1 §4.1 BGZF-compressed SAMv1 §4.2 binary BAM stream. |
| Output | `index` | `bytes` v1 | `semantic.alignments.bam-index-v1` | Uncompressed SAMv1 §5.2 `.bai` (`BAI\x01`) or BGZF-compressed CSIv1 `.csi` (`CSI\x01`). |

- **WASM ABIs:** `moonwater-abi-v1` + `moonwater-stream-v1` (`["alignments"]`), ingesting arbitrary-sized BAM streams in $O(n_{\text{ref}} + \text{populated\_bins} + \text{linear\_windows})$ RAM and emitting the completed index on `mw_stream_finish`.

---

## 3. Explicit Scientific Configuration (`schema.moonwater.bam-index.v1`)

Unknown fields fail closed with exit code `3` (`invalid_config`).

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `format` | `"bai"` \| `"csi"` | `"bai"` | Target binary index format: uncompressed SAMv1 §5.2 `.bai` or BGZF-compressed CSIv1 `.csi`. |
| `minShift` | integer (`1..=30`) | `14` | Size of the lowest-level bin ($2^{\text{minShift}}$ bp). For `format: "bai"`, MUST be `14` (any other value fails closed with exit code `3`). |
| `depth` | integer (`1..=10`) | `5` | Number of binning levels below the root. Must satisfy `minShift + 3 * depth <= 62` (and `depth <= 10` so maximum bin ID fits in `u32`). For `format: "bai"`, MUST be `5` (any other value fails closed with exit code `3`). |
| `compressionLevel` | integer (`0..=9`) | `6` | BGZF DEFLATE compression level for `format: "csi"` (deterministic BGZF header: `MTIME=0`, `XFL=0`, `OS=255` + 28-byte `BGZF_EOF_BLOCK`). Ignored for uncompressed `format: "bai"` (still validated to be in `0..=9`). |
| `requireBgzfEof` | boolean | `false` | When `true`, rejects BAM inputs missing the trailing 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` with exit code `2` (`missing_bgzf_eof`). |

---

## 4. Exact Indexing & Verification Semantics

### 4.1 Strict BGZF Requirement (Fail Closed)
1. Virtual file offsets `voffset = (coffset << 16) | uoffset` (SAMv1 §4.1.1) are defined solely over SAMv1 §4.1 BGZF blocks (`coffset` = 48-bit compressed block start offset in the BAM stream; `uoffset` = 16-bit byte offset inside the inflated block).
2. Plain non-BGZF RFC 1952 gzip streams (lacking the `BC` subfield), uncompressed BAM, plain-text SAM, CRAM, and corrupt/truncated BGZF blocks fail closed with exit code `2` (`invalid_bgzf` / `invalid_bam`).
3. If the BAM stream exceeds the 48-bit `coffset` ceiling ($2^{48}$ bytes), fail closed with exit code `4` (`overflow`).

### 4.2 Reference Span, `CG:B,I` Long CIGARs, and Binning
For each BAM alignment record starting at virtual offset `rec_beg` and ending at `rec_end` (the exact virtual offset of the first byte of the next record, or the end of the final block):

1. **Unplaced unmapped records (`ref_id == -1`):**
   - Increments `n_no_coor` (64-bit unsigned count emitted in the optional/standard footer of `.bai` and `.csi`).
   - Must satisfy `pos == -1` (or if `pos >= 0` with `ref_id == -1`, still treated as unplaced under SAMv1 §4.2).
2. **Placed records (`0 <= ref_id < n_ref`):**
   - `pos` MUST be `>= 0` (otherwise fail closed with `invalid_bam`, exit code `2`).
   - **Reference end coordinate `end`:**
     - If unmapped (`flag & 0x4 != 0`): `end = pos + 1` (SAMv1 §4.2.1 placed-unmapped 1-bp span).
     - If mapped (`flag & 0x4 == 0`): compute `rlen = sum(len)` over CIGAR operations consuming reference (`M`, `D`, `N`, `=`, `X`).
       - **SAMv1 §4.2.2 long-CIGAR support (critical for ONT ultra-long reads):** If `n_cigar_op == 2` and the first CIGAR op is `S` with length `l_seq` and second is `N` with length `rlen` (the `CG:B,I` sentinel pattern), scan the record's auxiliary tags for `CG:B,I` and compute `rlen` from the real CIGAR array in `CG:B,I`.
       - `end = pos + max(rlen, 1)` (zero-reference-consuming mapped CIGARs span `[pos, pos + 1)` per SAMv1 §4.2.1).
   - **Coordinate ceiling check:**
     - For `format: "bai"`: `max_coord = 1u64 << 29` (`536,870,912`). If any reference length `l_ref > max_coord` or any alignment `end > max_coord`, fail closed with exit code `2` (`coordinate_exceeds_bai_limit`).
     - For `format: "csi"`: `max_coord = 1u64 << (minShift + 3 * depth)`. If any reference length `l_ref > max_coord` or `end > max_coord`, fail closed with exit code `2` (`coordinate_exceeds_csi_limit`).
   - **Bin calculation:**
     - Exact generalized CSIv1 §3 `reg2bin(beg, end, minShift, depth)` (which reduces identically to SAMv1 §5.3 `reg2bin(beg, end)` for `minShift = 14, depth = 5`):
       - `beg = pos`, `end_incl = end - 1`.
       - Find lowest level `l` (from `depth` down to `0`) where `(beg >> (minShift + 3 * (depth - l))) == (end_incl >> (minShift + 3 * (depth - l)))`, with bin offset `((1 << (3 * l)) - 1) / 7 + (beg >> (minShift + 3 * (depth - l)))`.
   - **Metadata pseudo-bin (`meta_bin = ((1 << (3 * depth + 3)) - 1) / 7 + 1`, which is `37450` for `.bai`):**
     - Tracks exact SAMv1 §5.2.1 / CSIv1 metadata for each reference `r` that has at least one placed record:
       - Chunk 0: `(ref_beg_voffset, ref_end_voffset)` (first record start to last record end on reference `r`).
       - Chunk 1: `(n_mapped, n_unmapped)` (64-bit unsigned counts of mapped vs. placed-unmapped records on reference `r`).
   - **Linear index / per-bin `loffset`:**
     - **`.bai`:** 16 KiB (`1 << 14`) linear index array `ioffset[w]`. For every 16 KiB window `w` covered by `[pos >> 14 ..= (end - 1) >> 14]` (for mapped records; placed unmapped records do not shrink `ioffset`? Note: align exact `htslib` rule—in `htslib` `hts_idx_push`, placed records update `ioffset` for `beg..end`, verified differentially against `samtools index`!), `ioffset[w]` records the minimum `rec_beg` virtual offset overlapping window `w`, with trailing empty windows omitted and interior empty windows filled deterministically per SAMv1 §5.2 (`0` or preceding `ioffset` — exact parity verified against `samtools index`).
     - **`.csi`:** Per-bin `loffset` equals the minimum `rec_beg` virtual offset of any record overlapping that bin's genomic interval (exact `htslib` CSIv1 rule).

### 4.3 Strict Coordinate Sort-Order Verification (Fail Closed)
`moonwater.bam-index` **never** trusts `@HD SO:` blindly ([Constitution Article 6](../../CONSTITUTION.md#L252-L253)):

1. Let the sort key of a record be:
   - Placed record (`0 <= ref_id < n_ref`): `(0u8, ref_id as u32, pos as u32)`.
   - Unplaced record (`ref_id == -1`): `(1u8, u32::MAX, u32::MAX)`.
2. For every consecutive pair of records `(prev, cur)`, `prev_key <= cur_key` MUST hold.
3. Any violation fails closed with exit code `2` (`unsorted_bam`) reporting the 1-based record number without echoing PHI (`QNAME`, sequence, tags).
4. **Unaligned BAMs (`n_ref == 0`, all records `ref_id == -1`):**
   - Every record has sort key `(1, u32::MAX, u32::MAX)` (monotonically non-decreasing).
   - Emits a valid 0-reference `.bai` (`BAI\x01`, `n_ref = 0`, `n_no_coor = total_records`) or `.csi` (`CSI\x01`, `minShift`, `depth`, `l_aux = 0`, `n_ref = 0`, `n_no_coor = total_records`).

### 4.4 Deterministic Chunk Coalescing & Serialization
1. Within each populated bin of reference `r`, consecutive record spans are coalesced into contiguous chunks `(chunk_beg, chunk_end)` whenever `prev_chunk.end == cur_rec.beg` (and adjacent BGZF-block chunks with the same `bin` follow the exact `htslib` single-bin chunk-merging rule: extend `last_chunk.end = rec_end` whenever the current record's `bin` equals the previous record's `bin`, or start a new chunk when `bin` changes — verified differentially against `samtools index`!).
2. Bins within each reference are serialized in strictly ascending `u32` `bin` ID order (with `meta_bin` emitted last as `37450` / `((1 << (3*depth+3))-1)/7 + 1`).
3. Both `.bai` and `.csi` unconditionally emit the 8-byte `u64_le` `n_no_coor` footer.
4. For `.csi`, the binary CSIv1 payload is compressed with `moonwater-bamio::BgzfWriter` (`MTIME=0`, `XFL=0`, `OS=255`, `compressionLevel`, trailing 28-byte `BGZF_EOF_BLOCK`).

---

## 5. Memory Complexity & Execution Limits

- **RAM complexity:** $O(n_{\text{ref}} + \text{populated\_bins} + \text{chunks} + \text{linear\_windows})$ — typically `< 15 MiB` for a 60–100 GB human WGS BAM, independent of total read count.
- **Execution limits:**
  - `max_header_text_bytes` (default `64 MiB`)
  - `max_references` (default `10_000_000`)
  - `max_ref_name_bytes` (default `1 MiB`)
  - `max_decompressed_bytes` (configurable; default `4 GiB` in `Limits::default()`, explicitly raised or unbounded via `--max-decompressed-bytes` / `StreamMeta` for multi-GB BAMs).
  - `max_index_bytes` (default `256 MiB` output ceiling matching `DEFAULT_MAX_INDEX_BYTES` in `moonwater-bamio::index`).
- **PHI-safe diagnostics:** Error messages never echo `QNAME`, sequences, qualities, or auxiliary tag values.

---

## 6. Determinism & Differential Characterization

1. **Cross-target byte identity:** Native CLI, `wasm32-wasip1`, and `wasm32-unknown-unknown` (`moonwater-abi-v1` and `moonwater-stream-v1` at any chunk size `1 B .. 16 MiB`) MUST produce byte-for-byte identical `.bai` and `.csi` files.
2. **Reference parity (`samtools index`):**
   - Verified differentially against live `samtools index` (`.bai` and `-c` `.csi`) across:
     - Multi-chromosome coordinate-sorted BAMs with mapped, placed-unmapped, and unplaced-unmapped reads.
     - Reads spanning multiple 16 KiB bins and higher-level bins.
     - Ultra-long ONT reads using SAMv1 §4.2.2 `CG:B,I` long CIGARs.
     - Empty header-only BAMs and `n_ref == 0` unaligned BAMs.
     - Contigs exceeding 512 Mbp (`.bai` fail-closed vs. `.csi` success).
     - Unsorted BAMs (out-of-order `ref_id`, out-of-order `pos`, mapped record after unplaced unmapped record) — all fail closed with exit code `2`.
   - Round-trip verification: indices generated by `moonwater.bam-index` MUST be accepted by both `samtools view` and `moonwater slice` / `moonwater_bamio::index::slice_bam_region` with 100% record-for-record parity across randomized genomic region queries.

---

## 7. Exit Codes & Error Kinds

| Exit Code | Meaning | Canonical Error Kinds |
| --- | --- | --- |
| `0` | Success; valid `.bai` or `.csi` emitted | — |
| `1` | Host I/O error | `io_error` |
| `2` | Invalid BAM/BGZF, unsorted records, or coordinate ceiling exceeded | `invalid_bgzf`, `invalid_bam`, `missing_bgzf_eof`, `unsorted_bam`, `coordinate_exceeds_bai_limit`, `coordinate_exceeds_csi_limit`, `truncated_input` |
| `3` | Invalid configuration | `invalid_config` |
| `4` | Defensive execution limit exceeded | `decompressed_too_large`, `header_text_too_large`, `too_many_references`, `ref_name_too_long`, `limit_exceeded`, `overflow` |
