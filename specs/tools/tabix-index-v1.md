# Contract: `moonwater.tabix-index` v1 (`0.1.0`)

- **Tool ID:** `moonwater.tabix-index`
- **Version:** `0.1.0` (`experimental`, Goal 5 Wave A, [ADR-0033](../../docs/decisions/0033-goal-5-wave-a-core-genomics-microtools.md))
- **Scientific Core:** `crates/tabix-index` (reuses `moonwater-bamio` / `moonwater-bgzf`; `0` new external crates, `#![forbid(unsafe_code)]`, `0` WASM host imports)
- **WASM Module:** `crates/tabix-index-wasm` (`moonwater-abi-v1` + `moonwater-stream-v1`, port order `["records"]`)
- **Scientific Validation:** `not-provided`

## 1. Purpose

Single-pass streaming Tabix v1 (`.tbi`, `TBI\x01`) and CSIv1 (`.csi`, `CSI\x01`) binary index generator for BGZF-compressed coordinate-sorted VCF, BED, and GFF3/GTF files, compatible with `htslib`/`tabix`, `bcftools`, and `moonwater slice`.

## 2. Ports (`moonwater-stream-v1`)

| Port | Direction | Type | Contract |
| --- | --- | --- | --- |
| `records` | input | `bytes@1` (`semantic.compression.bgzf-v1`) | BGZF-compressed coordinate-sorted VCF, BED, or GFF3/GTF stream. |
| `index` | output | `bytes@1` (`semantic.index.tabix-v1`) | BGZF-compressed `.tbi` (`TBI\x01`) or `.csi` (`CSI\x01`) binary index terminated with canonical 28-byte `BGZF_EOF_BLOCK`. |

## 3. Scientific Configuration (`schema.moonwater.tabix-index.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `preset` | `"vcf" \| "bed" \| "gff"` | *(required)* | Explicit Tabix format contract (never guessed from filename). Matches Tabix v1 / `htslib` header fields: `"vcf"` (`format=0x2`, `col_seq=1`, `col_beg=2`, `col_end=0`, `meta='#'`, `skip=0`; 1-based closed `POS` with end `POS + len(REF) - 1`, or `INFO/END` for symbolic `<...>` ALT alleles and gVCF `ALT=.` reference blocks failing closed if `INFO/END < POS`), `"bed"` (`format=0x10000` `TBX_UCSC`, `col_seq=1`, `col_beg=2`, `col_end=3`, `meta='#'`, `skip=0`; 0-based half-open `[start, end)`, skipping `#` comment lines only to match `htslib`/`tabix`), `"gff"` (`format=0x0`, `col_seq=1`, `col_beg=4`, `col_end=5`, `meta='#'`, `skip=0`; 1-based closed `[start, end]`). |
| `indexFormat` | `"tbi" \| "csi"` | `"tbi"` | Target binary index format. `"tbi"` emits BGZF-compressed `TBI\x01` (`minShift=14`, `depth=5`, hard coordinate ceiling $2^{29} = 536,870,912$ bp); `"csi"` emits BGZF-compressed `CSI\x01` with Tabix auxiliary header block. |
| `minShift` | `integer` (`1..=30`) | `14` | Lowest-level bin size exponent ($2^{\text{minShift}}$ bp). Must be `14` when `indexFormat == "tbi"`. |
| `depth` | `integer` (`1..=10`) | `5` | Binning tree depth (`minShift + 3 * depth <= 62`). Must be `5` when `indexFormat == "tbi"`. |
| `compressionLevel` | `integer` (`0..=9`) | `6` | Deterministic pure-Rust BGZF DEFLATE compression level for the emitted `.tbi` / `.csi` stream. |
| `requireBgzfEof` | `boolean` | `false` | When `true`, rejects inputs missing the trailing 28-byte `BGZF_EOF_BLOCK` with `missing_bgzf_eof` (exit `2`). |

Unknown JSON configuration keys fail closed with `invalid_config` (exit `3`).

## 4. Strict Framing & Sort-Order Invariants

- Every input block must carry valid BGZF framing (`BC` subfield, valid CRC32 & ISIZE); plain gzip or plain text fails closed with `invalid_bgzf` (exit `2`).
- Chromosomes must be grouped contiguously (re-introducing a previously completed chromosome fails closed with `unsorted_records`, exit `2`).
- Within each chromosome, 0-based start coordinates (`beg`) must be monotonically non-decreasing (`unsorted_records`, exit `2`).
- Coordinates exceeding $2^{29}$ under `"tbi"` fail closed with `coordinate_exceeds_tbi_limit` (exit `2`); coordinates exceeding $2^{\text{minShift} + 3 \cdot \text{depth}}$ under `"csi"` fail closed with `coordinate_exceeds_csi_limit` (exit `2`).

## 5. Structured Error Taxonomy

| `kind` | Exit Code | Cause |
| --- | --- | --- |
| `invalid_config` | `3` | Missing/invalid `preset`, invalid `indexFormat`/`minShift`/`depth`/`compressionLevel`, or unknown key. |
| `invalid_bgzf` | `2` | Plain text, plain gzip, corrupted BGZF header, CRC32 mismatch, or ISIZE mismatch. |
| `missing_bgzf_eof` | `2` | `requireBgzfEof == true` and trailing 28-byte `BGZF_EOF_BLOCK` absent. |
| `truncated_input` | `2` | Incomplete trailing BGZF member. |
| `invalid_record` | `2` | Malformed VCF/BED/GFF line, invalid/empty coordinates, or symbolic VCF `INFO/END < POS`. |
| `unsorted_records` | `2` | Backward start coordinate or re-introduced chromosome. |
| `coordinate_exceeds_tbi_limit` | `2` | Coordinate exceeds $2^{29}$ under `indexFormat == "tbi"`. |
| `coordinate_exceeds_csi_limit` | `2` | Coordinate exceeds $2^{\text{minShift} + 3 \cdot \text{depth}}$ under `indexFormat == "csi"`. |
| `line_too_long` | `4` | Single decompressed record line exceeds `max_line_bytes`. |
| `decompressed_too_large` | `4` | Total decompressed bytes exceed `max_decompressed_bytes`. |
| `index_too_large` | `4` | Uncompressed index payload exceeds `max_index_bytes`. |
| `io_error` | `1` | Underlying host I/O error. |

## 6. Incumbent Verification

Verified against `moonwater-bamio::index::parse_tbi` / `parse_csi`, an independent Python oracle, and live `tabix -p vcf|bed|gff` and `tabix -C -p vcf|bed|gff` (htslib 1.19) — including live `tabix <file> <region>` query round-trip parity using Moonwater-generated `.tbi` and `.csi` files — in `validation/tabix-index/verify_reference.py`.
