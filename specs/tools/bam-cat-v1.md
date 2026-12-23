# Contract: `moonwater.bam-cat` (`0.1.0`, `experimental`)

- **Tool ID:** `moonwater.bam-cat`
- **Version:** `0.1.0` (`maturity: "experimental"`, approved 2026-12-23 under [ADR-0026](../../docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md))
- **Domain:** `alignments`
- **Kind:** `transform`
- **Numerical profile:** `exact`
- **Classification:** Optional format adapter reusing ADR-0004/ADR-0012 pure-Rust `flate2` (`miniz_oxide` + `crc32fast`) via `moonwater-bamio` (0 new external crates, `#![forbid(unsafe_code)]`, zero WASM host imports, portable across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`).
- **Scientific validation:** `not-provided`.

---

## 1. Purpose

Concatenates one or more ordered SAMv1 §4.1 BGZF-compressed SAMv1 §4.2 binary BAM files (such as ONT Dorado/MinKNOW batch unaligned BAMs or sharded aligned BAMs) into a single valid BGZF BAM stream using **zero-recompression BGZF block splicing** in $O(\text{header} + 64\text{ KiB})$ streaming memory.

Records are appended in exact input-file and within-file order. `moonwater.bam-cat` does **not** re-sort records and does **not** rewrite alignment payloads or auxiliary tags.

---

## 2. Ports & ABIs

| Direction | Port | Type | Variadic | Semantic Contract | Description |
| --- | --- | --- | --- | --- | --- |
| Input | `alignments` | `bytes` v1 | Yes (`minItems: 1`) | `semantic.alignments.bam-v1` | Ordered sequence of 1 or more SAMv1 §4.1 BGZF-compressed SAMv1 §4.2 BAM streams. |
| Output | `concatenated` | `bytes` v1 | No | `semantic.alignments.bam-v1` | Deterministic SAMv1 §4.1 BGZF-compressed BAM terminated by a single 28-byte `BGZF_EOF_BLOCK`. |

- **WASM ABI:** [`moonwater-stream-v2`](../types/moonwater-stream-v2.md) (`[{"minItems":1,"name":"alignments","variadic":true}]`), emitting BGZF blocks incrementally during `mw_stream_push` / `mw_stream_end_item` / `mw_stream_finish`.
- **CLI inputs:**
  - Repeatable `--input-port alignments=<PATH>` in explicit order, and/or
  - `--input-list alignments=<MANIFEST_PATH>` (UTF-8 newline-delimited paths, one per non-empty line, in exact order).

---

## 3. Explicit Scientific Configuration (`schema.moonwater.bam-cat.v1`)

Unknown fields fail closed with exit code `3` (`invalid_config`).

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `headerPolicy` | `"strict"` \| `"first"` | `"strict"` | Header compatibility policy across inputs `2..N` (see §4). |
| `verifyBlocks` | boolean | `false` | When `false`, validates BGZF member headers and copies body BGZF blocks verbatim (matching `samtools cat`). When `true`, inflates every BGZF block to validate DEFLATE stream, CRC32 checksum, and `ISIZE` trailer while still emitting the verified raw BGZF blocks. |
| `compressionLevel` | integer (`0..=9`) | `6` | DEFLATE compression level used **only** when re-compressing the single header/record boundary BGZF block of inputs `2..N` (deterministic BGZF header: `MTIME=0`, `XFL=0`, `OS=255`). Does not re-compress non-boundary body blocks. |
| `requireBgzfEof` | boolean | `false` | When `true`, rejects any input BAM missing the trailing 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` with exit code `2` (`missing_bgzf_eof`). |

---

## 4. Exact Concatenation & Header Semantics

### 4.1 BGZF Input Framing Contract (Fail Closed)
1. Every input item MUST be a non-empty sequence of valid SAMv1 §4.1 BGZF members (`ID1=0x1f`, `ID2=0x8b`, `CM=8`, `FLG & 0x04 != 0` (`FEXTRA`), `BC` extra subfield with `SLEN=2`, `BSIZE + 1 <= 65,536`, exact member length).
2. Plain non-BGZF RFC 1952 gzip streams (lacking the BGZF `BC` subfield), uncompressed BAM, plain-text SAM, CRAM, empty 0-byte items, and truncated BGZF members fail closed with exit code `2` (`invalid_bgzf` / `invalid_bam`).
3. Trailing empty BGZF EOF block(s) (`ISIZE == 0`, matching the 28-byte `BGZF_EOF_BLOCK`) at the end of each input item are stripped so intermediate EOF markers never appear inside the concatenated output stream.
4. Any non-empty BGZF block occurring *after* an empty `BGZF_EOF_BLOCK` inside a single input item is preserved (matching BGZF multi-member specification) or validated identically—only the terminal EOF block(s) at item end are stripped before splicing the next item.

### 4.2 Reference Dictionary Equality (Always Enforced)
1. Input #1's binary BAM header (`BAM\x01`, `l_text`, `text`, `n_ref`, and `[(name_i, l_ref_i)]`) is parsed and validated against execution limits (`max_header_text_bytes`, `max_references`, `max_ref_name_bytes`).
2. Every subsequent input `k >= 2` MUST have the **exact same binary reference dictionary**:
   - `n_ref_k == n_ref_1`, and
   - for all `0 <= i < n_ref_1`: `name_k[i] == name_1[i]` (exact UTF-8 byte equality) and `l_ref_k[i] == l_ref_1[i]`.
3. Any mismatch fails closed with exit code `2` (`reference_dictionary_mismatch`) and never silently remaps `ref_id`.
4. Unaligned BAMs (e.g., Dorado basecalls) have `n_ref == 0` in every input and satisfy this check trivially.

### 4.3 `headerPolicy`
- **`"strict"` (default):**
  - Emits input #1's header verbatim (including `@HD`, `@SQ`, `@RG`, `@PG`, `@CO`).
  - Parses `@RG` lines from input #1's SAM header text to build the set of declared read-group `ID` values (`\tID:<value>`).
  - For every input `k >= 2`, extracts all `@RG` `ID` values from input `k`'s SAM header text; if any `@RG` `ID` in input `k` is **not** present in input #1's `@RG` `ID` set, fails closed with exit code `2` (`header_read_group_mismatch`).
  - Prevents accidental mixing of distinct barcodes, samples, or runs that would otherwise produce dangling `RG:Z:` auxiliary tags.
- **`"first"` (`samtools cat` parity):**
  - Emits input #1's header verbatim.
  - Enforces §4.2 binary reference dictionary equality only; ignores differences in `@HD`, `@RG`, `@PG`, and `@CO` header text lines.
- **Sort-order tag (`@HD SO:`):**
  - Input #1's `@HD` line is preserved verbatim in both modes. `moonwater.bam-cat` does not inspect or enforce alignment sort order. Downstream coordinate-dependent tools (including `moonwater.bam-index`) verify actual record ordering independently.

### 4.4 Zero-Recompression Splicing Algorithm
1. **Input #1 (`k == 1`):**
   - Stream BGZF blocks through a 1-block trailing lookahead (so the terminal 28-byte `BGZF_EOF_BLOCK`, if present, is withheld rather than emitted).
   - While reading the leading block(s) of input #1, inflate a copy of those leading blocks solely to parse and validate the BAM header + reference dictionary + `@RG` ID set.
   - Emit all non-terminal-EOF BGZF blocks of input #1 **byte-for-byte verbatim** (if `verifyBlocks == true`, inflate and verify CRC32/ISIZE on each block before emitting its raw bytes).
2. **Inputs `k >= 2`:**
   - Inflate only the leading BGZF block(s) of input `k` until the exact byte boundary `header_end_offset` immediately following the binary reference dictionary is reached.
   - Validate §4.2 (`@SQ`) and §4.3 (`@RG` under `"strict"`).
   - **Boundary block:** Let `tail = inflated_boundary_block[header_end_uoffset..]`.
     - If `tail` is non-empty (meaning alignment record bytes begin inside the same BGZF block where the header ended), compress `tail` into one deterministic BGZF block (using `compressionLevel`, `MTIME=0`, `XFL=0`, `OS=255`) and emit it.
     - If `tail` is empty (header ended cleanly on a BGZF block boundary), emit 0 boundary bytes.
   - **Remaining body blocks:** Stream all remaining non-terminal-EOF BGZF blocks of input `k` **byte-for-byte verbatim** (validating DEFLATE/CRC32/ISIZE first when `verifyBlocks == true`).
   - If input `k` contains 0 alignment records (header-only BAM), 0 body bytes are emitted for input `k` (still validated for `@SQ`/`@RG` and optional `requireBgzfEof`).
3. **Finalization (`mw_stream_finish`):**
   - Emit exactly one canonical 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK`.

---

## 5. Memory Complexity & Execution Limits

- **RAM complexity:** $O(\text{header\_bytes} + \text{BGZF\_MAX\_BLOCK\_SIZE})$ — independent of input file sizes and number of input files.
- **Execution limits (never alter valid outputs):**
  - `max_header_text_bytes` (default `64 MiB` per input)
  - `max_references` (default `10_000_000`)
  - `max_ref_name_bytes` (default `1 MiB`)
  - `max_items` (default `100_000` input BAMs)
  - `max_input_bytes` / `max_output_bytes` (configurable `StreamMeta` ceilings; unlimited by default on native CLI, explicitly configurable on WASM).
- **PHI-safe diagnostics:** Error messages never echo read names (`QNAME`), sequences, quality scores, `@RG`/`@CO` values, or auxiliary payloads; they report only input item index (1-based), structural error kind, and safe byte/block offsets.

---

## 6. Determinism & Differential Characterization

1. **Cross-target byte identity:** Native CLI, `wasm32-wasip1`, and `wasm32-unknown-unknown` (`moonwater-stream-v2` at any chunk size `1 B .. 16 MiB`) MUST produce byte-for-byte identical output BAMs and identical SHA-256 digests.
2. **Reference parity (`samtools cat`):**
   - Decompressed BAM stream (header + all binary alignment records) MUST be 100% byte-for-byte identical to `samtools cat` across:
     - Unaligned Dorado-style BAMs (`n_ref == 0`, `MM`/`ML` tags, empty header-only batches).
     - Aligned BAMs (single-block and multi-block headers, headers straddling BGZF block boundaries, `CG:B,I` long-CIGAR records).
     - Single-input passthrough (`N == 1`) and large multi-batch inputs (`N >= 100`).
   - Explicit documented difference vs. `samtools cat`:
     - Under default `headerPolicy: "strict"`, `moonwater.bam-cat` rejects undeclared `@RG` IDs in inputs `2..N` rather than silently dropping them (`headerPolicy: "first"` matches `samtools cat`).
     - Compressed bytes of the single re-compressed header/record boundary block per input `k >= 2` use deterministic `miniz_oxide` DEFLATE (`MTIME=0`, `OS=255`), which may differ in compressed representation from `libdeflate`/`zlib` while decompressing to identical bytes.

---

## 7. Exit Codes & Error Kinds

| Exit Code | Meaning | Canonical Error Kinds |
| --- | --- | --- |
| `0` | Success; valid BGZF BAM emitted | — |
| `1` | Host I/O error | `io_error` |
| `2` | Invalid input BAM/BGZF or contract mismatch | `invalid_bgzf`, `invalid_bam`, `missing_bgzf_eof`, `reference_dictionary_mismatch`, `header_read_group_mismatch`, `truncated_input` |
| `3` | Invalid configuration or ABI protocol error | `invalid_config`, `too_few_input_items`, `unterminated_stream_item` |
| `4` | Defensive execution limit exceeded | `header_text_too_large`, `too_many_references`, `ref_name_too_long`, `too_many_items`, `limit_exceeded`, `overflow` |
