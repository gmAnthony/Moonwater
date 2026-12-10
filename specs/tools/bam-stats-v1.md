# `moonwater.bam-stats` v0.1.0 — Contract

- **Tool ID:** `moonwater.bam-stats`
- **Version:** `0.1.0`
- **Domain:** `alignments`
- **Kind:** `reducer` (optional format adapter; Constitution Article 10, ADR-0012 Option 2A reusing ADR-0004 `flate2 1.1.11` / `miniz_oxide 0.9.1`)
- **Maturity:** `experimental`
- **Numerical profile:** `Exact` (identical canonical JSON bytes across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`)
- **License:** `MIT OR Apache-2.0`

## Purpose

Streams a binary SAMv1 §4.2 BAM alignment file (BGZF-compressed or single-/multi-member RFC 1952 gzipped BAM) in bounded `O(n_ref)` memory (zero per-read heap retention) and emits exact integer alignment summary statistics as canonical JSON:

- Exact `samtools flagstat` (`1.19.2`) counters partitioned into `qcPass` and `qcFail`.
- Exact per-reference mapped/unmapped counts plus `unplacedUnmapped` matching `samtools idxstats` (`1.19.2`) without requiring a `.bai` index.
- Exact BAM header metadata (`bgzfEofPresent`, `headerTextBytes`, `referenceCount`, `sortOrder`).
- Exact read-length summary (`min`, `max`, `totalBases`), `MAPQ` summary (`mappedCount`, `mapq0Count`, `mapq255UnavailableCount`, `mapqGe20Count`, `mapqGe30Count`, `min`, `max`), and CIGAR operation base-length totals across all nine SAMv1 operations (`M`, `I`, `D`, `N`, `S`, `H`, `P`, `=` as `eq`, `X`), including SAMv1 §4.2.2 `CG:B,I` long-CIGAR tags.

## Ports & Semantic Contracts

- **Input `alignments`:** `bytes` v1, semantic contract `semantic.alignments.bam-v1` — binary SAMv1 §4.2 BAM byte stream wrapped in BGZF (SAMv1 §4.1) or RFC 1952 gzip.
- **Output `stats`:** `moonwater.bam-stats.summary` v1, semantic contract `semantic.alignments.exact-summary-v1` — canonical UTF-8 JSON alignment summary containing exact unsigned integers, booleans, strings, and explicit `null` sentinels only (no floating-point values).

## Scientific Configuration (`schema.moonwater.bam-stats.v1`)

Strict JSON object accepting only the following key:

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `requireBgzfEof` | `boolean` | `false` | When `false`, accepts valid BGZF or RFC 1952 gzipped BAM streams even if the trailing 28-byte SAMv1 §4.1.2 BGZF EOF marker is absent (matching `samtools` tolerance while still verifying every RFC 1952 member's CRC32/ISIZE and exact SAMv1 record framing) and reports `header.bgzfEofPresent` accurately. When `true`, fails closed with exit code `2` (`missing_bgzf_eof`) if the trailing 28-byte BGZF EOF marker is absent. |

- `{}` resolves to `{"requireBgzfEof":false}`.
- Unknown keys, duplicate keys, wrong JSON types, non-object JSON, invalid UTF-8, or trailing bytes fail closed with `invalid_config` (exit code `3`).

## Container Framing & BGZF EOF Detection

1. **Leading magic check:**
   - Empty 0-byte input, plain-text SAM (e.g., starting with `@`), CRAM (starting with `CRAM`), uncompressed BAM, or any non-gzip input (not starting with `0x1f 0x8b`) fails closed with `invalid_bam_magic` (exit code `2`).
2. **RFC 1952 / BGZF inflation:**
   - Uses `flate2::bufread::MultiGzDecoder` (`rust_backend` / `miniz_oxide 0.9.1` + `crc32fast 1.5.6`) to inflate single-member gzip, concatenated multi-member gzip, and BGZF streams while validating every member's DEFLATE stream, CRC32 checksum, and ISIZE trailer.
   - Corrupt DEFLATE data, CRC32/ISIZE mismatches, truncated gzip members, or trailing non-gzip bytes after a member fail closed with `invalid_gzip` (exit code `2`).
3. **28-byte BGZF EOF marker detection:**
   - A streaming wrapper over the raw compressed input maintains a fixed 28-byte rolling tail buffer.
   - After the BAM record loop drains the decompressed stream to EOF (forcing `MultiGzDecoder` to consume and validate any trailing empty BGZF EOF block), `header.bgzfEofPresent` is `true` if and only if at least 28 raw bytes were read and the final 28 raw bytes equal the exact SAMv1 §4.1.2 empty BGZF EOF block:
     ```text
     1f 8b 08 04 00 00 00 00 00 ff 06 00 42 43 02 00 1b 00 03 00 00 00 00 00 00 00 00 00
     ```
   - If `requireBgzfEof` is `true` and `header.bgzfEofPresent` is `false`, fails closed with `missing_bgzf_eof` (exit code `2`).

## SAMv1 §4.2 Binary Parsing & Strict Validation

All multi-byte integers are little-endian per SAMv1 §4.2. All arithmetic uses checked `u64` operations so untrusted inputs can never wrap or trigger unchecked allocations.

### Header

1. **Magic:** Exact 4 bytes `b"BAM\x01"`. Fewer than 4 decompressed bytes or any other magic fails closed with `invalid_bam_magic` (exit code `2`).
2. **SAM header text (`l_text: u32`):**
   - Streams exact `l_text` bytes in bounded `O(1)` memory (truncation fails with `truncated_bam_header`, exit code `2`).
   - Scans the first `@HD\t...` line (lines split on `\n`, stripping optional trailing `\r`) for the first tab-delimited `SO:<val>` field; if `<val>` is non-empty valid UTF-8, `header.sortOrder` is `Some(<val>)` (for example `"coordinate"`, `"queryname"`, `"unsorted"`, `"unknown"`), otherwise `null`.
   - `header.headerTextBytes` records exact `l_text as u64`.
3. **Reference sequence dictionary (`n_ref: u32`):**
   - `n_ref` must not exceed `Limits::max_references` (otherwise `too_many_references`, exit code `4`).
   - For each reference `0..n_ref`:
     - Read `l_name: u32`. Must satisfy `l_name >= 2` (at least 1 non-NUL character plus trailing NUL) and `l_name <= Limits::max_ref_name_bytes` (otherwise `invalid_bam_header` exit `2` or `ref_name_too_long` exit `4`).
     - Read `l_name` bytes; verify final byte is `0x00`, prefix `..l_name-1` contains no interior NUL bytes and is valid UTF-8.
     - Read `l_ref: u32` (reference length).
   - `header.referenceCount` records exact `n_ref as u64`.

### Alignment Records

Streamed strictly to decompressed EOF with zero per-read heap retention:

1. **Framing:** Attempt to read 4-byte `block_size: u32`.
   - 0 bytes available at record boundary: clean EOF.
   - 1–3 bytes available: fail closed with `truncated_bam_record` (exit code `2`).
   - `block_size < 32`: fail closed with `invalid_bam_record` (exit code `2`).
2. **Fixed 32-byte record header:**
   - `ref_id: i32` — must be `-1` or `0 <= ref_id < n_ref` (otherwise `invalid_ref_id`, exit code `2`).
   - `pos: i32` — 0-based leftmost coordinate (`-1` for unmapped).
   - `l_read_name: u8` — must be `>= 1` (otherwise `invalid_bam_record`, exit code `2`).
   - `mapq: u8` — mapping quality (`255` = unavailable per SAMv1).
   - `bin: u16` — BAI index bin.
   - `n_cigar_op: u16` — number of standard CIGAR operations.
   - `flag: u16` — SAM bitwise FLAG.
   - `l_seq: u32` — read sequence length (`0` permitted for `*`).
   - `next_ref_id: i32` — must be `-1` or `0 <= next_ref_id < n_ref` (otherwise `invalid_ref_id`, exit code `2`).
   - `next_pos: i32` — 0-based mate coordinate.
   - `tlen: i32` — template length.
3. **Checked variable-section bounds:**
   - Using checked `u64` arithmetic:
     `min_size = 32 + l_read_name + n_cigar_op * 4 + (l_seq + 1) / 2 + l_seq`
   - Must satisfy `min_size <= block_size as u64` (otherwise `invalid_bam_record`, exit code `2`).
   - Let `aux_bytes = (block_size as u64) - min_size`.
4. **Read name (`l_read_name` bytes):**
   - Read into a stack `[u8; 256]` buffer; verify `read_name[l_read_name - 1] == 0x00` (otherwise `invalid_bam_record`, exit code `2`).
5. **CIGAR (`n_cigar_op * 4` bytes) & SAMv1 §4.2.2 `CG:B,I` Long-CIGAR Support:**
   - Each 32-bit little-endian word encodes `op = word & 0xF` and `len = (word >> 4) as u64`.
   - Any `op > 8` fails closed with `invalid_cigar_op` (exit code `2`).
   - **SAMv1 §4.2.2 long-CIGAR (`> 65,535` ops):** When `n_cigar_op == 2`, `cigar[0] == ((l_seq << 4) | 4)` (`<l_seq>S`), `(cigar[1] & 0xF) == 3` (`<ref_len>N`), and `aux_bytes > 0`, `moonwater.bam-stats` scans the record's auxiliary tags strictly per SAMv1 §4.2.4 for a `CG` tag with type `B`, subtype `I` (`u32` array). If found, the real CIGAR words inside `CG:B,I` are validated (`op <= 8`) and accumulated into `cigarOps` in place of the two sentinel operations; otherwise, the two standard CIGAR words are accumulated. Malformed auxiliary framing encountered while scanning a `CG`-candidate record fails closed with `invalid_aux_data` (exit code `2`).
6. **SEQ + QUAL + auxiliary bytes:**
   - Streamed and discarded via a fixed stack scratch buffer (never echoed in diagnostics). Truncation before `block_size` bytes fails closed with `truncated_bam_record` (exit code `2`).

## Scientific Accumulator Definitions (`samtools 1.19.2` Parity)

Authoritative reference: SAMv1 specification (§1.4, §4.1, §4.2) and `samtools 1.19.2` (`flagstat` and `idxstats`). Verified directly against `/usr/bin/samtools 1.19.2`.

### Flagstat Counters (`qcPass` and `qcFail`)

Every record is partitioned by `qc_fail = (flag & 0x200) != 0` into `qcFail` (if true) or `qcPass` (if false). Within the selected partition:

- `is_secondary = (flag & 0x100) != 0`
- `is_supplementary = (flag & 0x800) != 0`
- `is_mapped = (flag & 0x4) == 0`
- `is_dup = (flag & 0x400) != 0`

Exact update order (matching `samtools 1.19.2` `bam_stat.c`):

1. `total += 1`
2. `if is_dup { duplicates += 1 }`
3. `if is_mapped { mapped += 1 }`
4. Secondary / supplementary / primary classification (note: when both `0x100` and `0x800` are set on one record, `samtools 1.19.2` classifies it as `secondary`, not `supplementary` or `primary`):
   - `if is_secondary { secondary += 1 }`
   - `else if is_supplementary { supplementary += 1 }`
   - `else`:
     - `primary += 1`
     - `if is_dup { primaryDuplicates += 1 }`
     - `if is_mapped { primaryMapped += 1 }`
     - `if (flag & 0x1) != 0`:
       - `paired += 1`
       - `if (flag & 0x40) != 0 { read1 += 1 }`
       - `if (flag & 0x80) != 0 { read2 += 1 }`
       - `if (flag & 0x2) != 0 && is_mapped { properlyPaired += 1 }`
       - `if is_mapped && (flag & 0x8) == 0 { withItselfAndMateMapped += 1 }`
       - `if is_mapped && (flag & 0x8) != 0 { singletons += 1 }`
       - `if is_mapped && (flag & 0x8) == 0 && ref_id != next_ref_id`:
         - `withMateMappedToDifferentChr += 1`
         - `if mapq >= 5 { withMateMappedToDifferentChrMapqGe5 += 1 }` (raw `u8` comparison, matching `samtools 1.19.2` where unavailable `255 >= 5` is true).

### Per-Reference Counts (`references` and `unplacedUnmapped`)

Matches `samtools idxstats 1.19.2` across all records (including QC-fail, secondary, and supplementary):

- If `ref_id >= 0`:
  - If `(flag & 0x4) == 0`: `references[ref_id].mapped += 1`
  - Else: `references[ref_id].unmapped += 1` (placed unmapped mate)
- If `ref_id == -1`:
  - `unplacedUnmapped += 1` (all unplaced records count toward `*` unmapped, matching `samtools idxstats 1.19.2`).

### Read Length Summary (`readLength`)

Computed across all records (`qcPass.total + qcFail.total`):

- `totalBases`: exact sum of `l_seq as u64`.
- `min`, `max`: exact minimum and maximum `l_seq as u64`, or `null` when total records == `0`.

### Mapping Quality Summary (`mapq`)

Computed across all mapped records (`(flag & 0x4) == 0`, both QC-pass and QC-fail):

- `mappedCount`: total mapped records (`== qcPass.mapped + qcFail.mapped`).
- `mapq0Count`: mapped records with `mapq == 0`.
- `mapq255UnavailableCount`: mapped records with `mapq == 255` (SAMv1 unavailable sentinel).
- `mapqGe20Count`: mapped records with `20 <= mapq < 255`.
- `mapqGe30Count`: mapped records with `30 <= mapq < 255`.
- `min`, `max`: minimum and maximum `mapq` among mapped records with `mapq != 255`, or `null` if no mapped record has available MAPQ (`mapq != 255`).

### CIGAR Operation Totals (`cigarOps`)

Exact sum of operation lengths across all records:

- `M` (op 0), `I` (op 1), `D` (op 2), `N` (op 3), `S` (op 4), `H` (op 5), `P` (op 6), `eq` (op 7, SAM `=`), `X` (op 8).

## Canonical JSON Output Schema

All object keys are serialized in strictly lexicographical ASCII order with no insignificant whitespace (`to_canonical_json()`); native CLI output appends a trailing `\n`.

```json
{
  "cigarOps": {"D":0,"H":0,"I":0,"M":0,"N":0,"P":0,"S":0,"X":0,"eq":0},
  "header": {"bgzfEofPresent":true,"headerTextBytes":0,"referenceCount":0,"sortOrder":null},
  "mapq": {"mappedCount":0,"mapq0Count":0,"mapq255UnavailableCount":0,"mapqGe20Count":0,"mapqGe30Count":0,"max":null,"min":null},
  "qcFail": {"duplicates":0,"mapped":0,"paired":0,"primary":0,"primaryDuplicates":0,"primaryMapped":0,"properlyPaired":0,"read1":0,"read2":0,"secondary":0,"singletons":0,"supplementary":0,"total":0,"withItselfAndMateMapped":0,"withMateMappedToDifferentChr":0,"withMateMappedToDifferentChrMapqGe5":0},
  "qcPass": {"duplicates":0,"mapped":0,"paired":0,"primary":0,"primaryDuplicates":0,"primaryMapped":0,"properlyPaired":0,"read1":0,"read2":0,"secondary":0,"singletons":0,"supplementary":0,"total":0,"withItselfAndMateMapped":0,"withMateMappedToDifferentChr":0,"withMateMappedToDifferentChrMapqGe5":0},
  "readLength": {"max":null,"min":null,"totalBases":0},
  "references": [{"length":1000,"mapped":0,"name":"chr1","unmapped":0}],
  "unplacedUnmapped": 0
}
```

## Execution Limits (Not Scientific Configuration)

Execution limits guard against decompression bombs and untrusted allocations; they never alter scientific results of valid inputs within the limits:

- `max_decompressed_bytes` (`u64`):
  - Native CLI default: `4_294_967_296` (4 GiB), overridable via `--max-decompressed-bytes <BYTES>`.
  - Browser WASM (`moonwater-abi-v1`) cap: `67_108_864` (64 MiB).
  - Checked incrementally on every decompressed read chunk; exceeding it fails closed with `decompressed_too_large` (exit code `4`).
- `max_references` (`usize`): default `10_000_000`; exceeding fails with `too_many_references` (exit code `4`).
- `max_ref_name_bytes` (`usize`): default `1_048_576` (1 MiB); exceeding fails with `ref_name_too_long` (exit code `4`).

## PHI-Safe Diagnostics Invariant (Constitution Article 3, ADR-0010)

Error messages MUST NEVER echo raw read names (`QNAME`), biological sequences (`SEQ`), quality strings (`QUAL`), SAM header lines, reference names, or auxiliary tag payloads. Diagnostics report only structural coordinates (0-based `record` index when applicable), byte counts/limits, and fixed grammar error descriptions.

## Error Semantics

| Condition | Rust `Error` | Machine `kind` | CLI Exit | WASM Status |
| --- | --- | --- | ---: | ---: |
| Empty input, plain-text SAM, CRAM, non-gzip bytes, or decompressed magic != `BAM\x01` | `Error::InvalidBamMagic` | `invalid_bam_magic` | `2` | `2` |
| Corrupt DEFLATE, bad CRC32/ISIZE, truncated gzip member, or trailing non-gzip garbage | `Error::InvalidGzip` | `invalid_gzip` | `2` | `2` |
| `requireBgzfEof: true` and trailing 28-byte BGZF EOF block absent | `Error::MissingBgzfEof` | `missing_bgzf_eof` | `2` | `2` |
| Truncated BAM header (`l_text`, `n_ref`, or reference entry) | `Error::TruncatedBamHeader` | `truncated_bam_header` | `2` | `2` |
| Malformed BAM header (`l_name < 2`, missing NUL, interior NUL, invalid UTF-8) | `Error::InvalidBamHeader` | `invalid_bam_header` | `2` | `2` |
| Truncated BAM alignment record (1–3 trailing bytes or EOF inside record) | `Error::TruncatedBamRecord` | `truncated_bam_record` | `2` | `2` |
| Invalid `block_size < 32`, `l_read_name == 0`, missing NUL terminator, or variable-section overflow | `Error::InvalidBamRecord` | `invalid_bam_record` | `2` | `2` |
| Out-of-range `ref_id` or `next_ref_id` (`< -1` or `>= n_ref`) | `Error::InvalidRefId` | `invalid_ref_id` | `2` | `2` |
| CIGAR operation code `> 8` | `Error::InvalidCigarOp` | `invalid_cigar_op` | `2` | `2` |
| Malformed auxiliary tag framing encountered while scanning `CG` long-CIGAR candidate | `Error::InvalidAuxData` | `invalid_aux_data` | `2` | `2` |
| Malformed, unknown, duplicate, or wrong-type JSON config | `Error::InvalidConfig` | `invalid_config` | `3` | `3` |
| Decompressed stream exceeds `max_decompressed_bytes` | `Error::DecompressedTooLarge` | `decompressed_too_large` | `4` | `4` |
| Reference count exceeds `max_references` | `Error::TooManyReferences` | `too_many_references` | `4` | `4` |
| Reference name length exceeds `max_ref_name_bytes` | `Error::RefNameTooLong` | `ref_name_too_long` | `4` | `4` |
| Exact `u64` counter overflow | `Error::Overflow` | `overflow` | `4` | `4` |
| Underlying read/write I/O failure | `Error::Io` | `io_error` | `1` | `4` |

## Analytical Complexity

- **Time:** `O(B_in + B_out)` where `B_in` is compressed input bytes and `B_out` is decompressed BAM bytes.
- **Space:** `O(n_ref)` where `n_ref` is the number of reference sequences in the BAM header dictionary (plus constant ~80 KiB streaming I/O and DEFLATE buffers; zero per-read heap allocation).

## Dependency & Safety Classification

- Crate `moonwater-bam-stats` enforces `#![forbid(unsafe_code)]`.
- Reuses `flate2` `1.1.11` (`default-features = false, features = ["rust_backend"]`), recorded under Constitution Article 10 in ADR-0004 and ADR-0012 Option 2A (**0 new external crates** in `Cargo.lock`).
- Zero C dependencies; zero WASM host imports; portable across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
