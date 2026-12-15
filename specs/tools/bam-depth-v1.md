# `moonwater.bam-depth` v0.1.0 — Contract

- **Tool ID:** `moonwater.bam-depth`
- **Version:** `0.1.0`
- **Domain:** `alignments`
- **Kind:** `reducer` (optional format adapter; Constitution Article 10, ADR-0012 Option 2A reusing `moonwater-bamio` / ADR-0004 `flate2 1.1.11` and internal `moonwater-bedio`; **0 new external crates** in `Cargo.lock`)
- **Maturity:** `experimental`
- **Numerical profile:** `Exact` (identical canonical JSON bytes across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`)
- **WebAssembly ABI:** `moonwater-abi-v2` (2 named input ports: `alignments` and `targets`; 0 host imports)
- **License:** `MIT OR Apache-2.0`
- **Safety:** `#![forbid(unsafe_code)]`

## Purpose

Computes exact per-base alignment coverage depth across BED3+ target intervals (clinical gene panels, capture exons, amplicons, or genomic regions) from a binary SAMv1 §4.2 BAM stream (BGZF- or RFC 1952 gzip-compressed) without requiring a `.bai` index, external C libraries, or floating-point rounding drift.

For every target interval (preserved in exact BED input order) and across the entire target set, emits exact canonical JSON containing:

- `bgzfEofPresent`: whether the trailing 28-byte SAMv1 §4.1.2 BGZF EOF block was present on the `alignments` stream.
- Global summary: `targetCount`, `totalTargetBases`, `totalBaseDepth`, exact 6-decimal `round-half-to-even` `meanDepth` (string or `null`), and `thresholds` (`depth`, `basesAtLeast`, and exact 6-decimal `round-half-to-even` `fractionAtLeast` string or `null`).
- Per-target exact metrics in BED input order: `chrom`, `start`, `end`, `length`, optional BED column-4 `name`, `totalBaseDepth`, `minDepth`, `maxDepth`, exact 6-decimal `round-half-to-even` `meanDepth` string, and `basesAtLeast` map for each requested threshold.

## Ports & Semantic Contracts

- **Input `alignments`:** `bytes` v1, semantic contract `semantic.alignments.bam-v1` — binary SAMv1 §4.2 BAM byte stream wrapped in BGZF (SAMv1 §4.1) or RFC 1952 gzip. Plain-text SAM, CRAM, uncompressed BAM, or corrupt gzip streams fail closed with exit code `2`.
- **Input `targets`:** `bytes` v1, semantic contract `semantic.intervals.plain-text-bed3` — plain-text tab-separated BED3+ intervals parsed by `moonwater-bedio` (0-based half-open `[start, end)` with `start < end`, blank lines and UCSC `browser`/`track`/`#` comment lines skipped, compressed input rejected with exit code `2`). Preserves exact input row order and optional column 4 `name`.
  - **Column 4 `name` rule:** If a BED row has 4 or more tab-separated columns and column 4 is non-empty valid UTF-8, `name` is that string verbatim; if the row has exactly 3 columns or column 4 is empty, `name` is `null`; non-UTF-8 bytes in column 4 fail closed with `invalid_target_name` (exit code `2`).
- **Output `depth`:** `moonwater.bam-depth.summary` v1, semantic contract `semantic.alignments.exact-depth-v1` — canonical UTF-8 JSON depth summary containing exact unsigned integers, booleans, exact 6-decimal `round-half-to-even` strings, target strings, and explicit `null` sentinels only (no IEEE 754 floating-point values).

## Scientific Configuration (`schema.moonwater.bam-depth.v1`)

Strict JSON object accepting only the following keys:

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `minMapq` | `integer` (`0..=255`) | `0` | Minimum mapping quality required for a read to contribute depth. When `minMapq == 0`, reads of any `MAPQ` (including unavailable `255`) are eligible. When `minMapq > 0`, reads with `mapq == 255` (SAMv1 unavailable sentinel) or `mapq < minMapq` are excluded. |
| `primaryOnly` | `boolean` | `true` | When `true`, excludes reads with any of flags `0x4` (unmapped), `0x100` (secondary), `0x200` (QC-fail), `0x400` (duplicate), or `0x800` (supplementary) — flag mask `0xF04`. When `false`, secondary, QC-fail, duplicate, and supplementary alignments are included, while unmapped (`0x4`), unplaced (`ref_id < 0`), or unpositioned (`pos < 0`) records are still always excluded. |
| `countDeletions` | `boolean` | `false` | When `false`, only reference-aligned CIGAR operations `M`, `=`, and `X` contribute `+1` per-base depth (`D` advances reference position without incrementing depth). When `true`, deletion operations `D` also contribute `+1` across their spanned reference bases (matching `samtools depth -J`). Skipped introns `N` always advance reference position without contributing depth; `I`, `S`, `H`, and `P` never advance reference position or contribute depth. |
| `depthThresholds` | `array<integer>` (non-empty, strictly increasing `u64` >= 0) | `[1, 10, 20, 30]` | Coverage depth thresholds `k` for `basesAtLeast` and `fractionAtLeast`. Empty arrays, unsorted arrays, duplicate values, negative values, non-integers, or values `> u64::MAX` fail closed with `invalid_config` (exit code `3`). |
| `chromMismatchPolicy` | `"reject" \| "ignore"` | `"reject"` | Guardrail against silent UCSC (`chr1`, `chrX`, `chrM`) vs Ensembl (`1`, `X`, `MT`) chromosome naming mismatches between `alignments` BAM header and `targets` BED. Under `"reject"`, if `targets` is non-empty, the BAM header has `>= 1` reference sequences, `0` target chromosomes match any BAM header reference name exactly, and at least one `(bam_chrom, target_chrom)` pair matches after canonical contig normalization, fails closed with `chrom_naming_mismatch` (exit code `2`) and `0` stdout bytes. Under `"ignore"`, matches strictly by exact chromosome name. |
| `requireBgzfEof` | `boolean` | `false` | When `false`, accepts valid BGZF or RFC 1952 gzipped BAM streams without the trailing 28-byte SAMv1 §4.1.2 BGZF EOF marker and reports `bgzfEofPresent` accurately. When `true`, absence of the 28-byte EOF marker fails closed with `missing_bgzf_eof` (exit code `2`). |

- `{}` resolves to:
  ```json
  {"chromMismatchPolicy":"reject","countDeletions":false,"depthThresholds":[1,10,20,30],"minMapq":0,"primaryOnly":true,"requireBgzfEof":false}
  ```
- Unknown keys, duplicate keys, wrong JSON types, non-object JSON, invalid UTF-8, or trailing bytes fail closed with `invalid_config` (exit code `3`).

## Canonical Contig Normalization (`chromMismatchPolicy: "reject"`)

Uses `moonwater_bedio::normalize_chrom` (identical to `moonwater.vcf-bed-intersect` and `moonwater.bed-map`):

1. ASCII-lowercase the contig name.
2. If length `> 3` and the string starts with `"chr"`, strip the leading `"chr"`.
3. Map `"mt"` to `"m"` so `"chrM"`, `"M"`, `"MT"`, and `"chrMT"` all normalize to `"m"`.

When `chromMismatchPolicy == "reject"`, `targets` has `>= 1` interval, the BAM header has `>= 1` reference sequence, and `0` target chromosomes appear verbatim in the BAM header dictionary, `moonwater.bam-depth` checks whether any BAM reference and BED target share a normalized contig name. If so, it fails closed with `chrom_naming_mismatch` (exit code `2`) and writes `0` output bytes. If no pair matches even after normalization (for example, disjoint contigs `chr1` vs `chr2`), execution succeeds with `0` depth on those targets.

## Exact Per-Base Depth Semantics & Algorithm

Authoritative specification: SAMv1 (§1.4, §4.1, §4.2) and `samtools depth 1.19.2` (`-aa -b <targets.bed> -G 0xF04 -Q <minMapq>`, plus `-J` when `countDeletions == true`, and `-g 0x700` when `primaryOnly == false`).

Documented divergence from `samtools depth 1.19.2`:
- **`MAPQ == 255` (SAMv1 unavailable sentinel) when `minMapq > 0`:** SAMv1 defines `255` as "mapping quality is not available." Under `moonwater.bam-depth`, when `minMapq > 0`, reads with `mapq == 255` are explicitly excluded rather than treated as passing `255 >= minMapq`. When `minMapq == 0`, reads with `mapq == 255` are included.
- **Overlapping BED rows:** Each BED row in `targets` is evaluated independently and reported in exact BED input order. `totalTargetBases`, `totalBaseDepth`, and `thresholds[*].basesAtLeast` are exact sums across all BED rows in `targets` (so `totalTargetBases == sum(t.length)`, `totalBaseDepth == sum(t.totalBaseDepth)`, and `thresholds[j].basesAtLeast == sum(t.basesAtLeast[k])`).

### Read Eligibility Filter

For each BAM alignment record:

1. Exclude if `(flag & 0x4) != 0` (unmapped), `ref_id < 0` (unplaced), or `pos < 0`.
2. If `primaryOnly == true`, exclude if `(flag & 0xF00) != 0` (secondary `0x100`, QC-fail `0x200`, duplicate `0x400`, or supplementary `0x800`).
3. If `minMapq > 0`, exclude if `mapq == 255` or `mapq < minMapq`.

### CIGAR Walking & Difference-Array Accumulation

For each surviving read:

1. Resolve effective CIGAR operations via `BamRecordBuf::effective_cigar_ops()` (transparently supporting SAMv1 §4.2.2 `CG:B,I` long CIGARs).
2. Initialize `ref_pos = pos as u64`.
3. Walk `(op, len)` operations (skipping `len == 0`):
   - `M`, `=`, `X`: reference-aligned segment `[ref_pos, ref_pos + len)` adds `+1` depth across every overlapping target on `ref_id` over the clipped half-open range `[max(seg_start, t.start), min(seg_end, t.end))`; advance `ref_pos += len`.
   - `D`: if `countDeletions == true`, adds `+1` over `[ref_pos, ref_pos + len)`; either way advance `ref_pos += len`.
   - `N`: never adds depth; advance `ref_pos += len`.
   - `I`, `S`, `H`, `P`: never adds depth and never advances `ref_pos`.
4. Consecutive counted operations (including across non-reference-consuming `I`/`S`/`H`/`P`) are coalesced into contiguous reference segments before querying the per-`ref_id` implicit static augmented interval tree (`O((k + 1) log T_r)` time per segment where `T_r` is targets on `ref_id` and `k` is overlapping targets).
5. Each matched target `t = [start, end)` of length `L = end - start` owns a contiguous `L + 1` slice in a flat `Vec<i64>` difference array. Applying `+1` to `[a, b)` updates `diff[a] += 1; diff[b] -= 1` in `O(1)` time.
6. After streaming all BAM records and validating `bam_reader.finish(config.require_bgzf_eof)`, each target's difference array is prefix-summed once to produce exact per-base depths `d[0..L]`:
   - `totalBaseDepth = sum(d[i])` (`u64`, checked addition).
   - `minDepth = min(d[i])`, `maxDepth = max(d[i])`.
   - `meanDepth = format_fixed6_ratio(totalBaseDepth, L)`.
   - `basesAtLeast[k] = count(i where d[i] >= k)` for every `k` in `depthThresholds`.
   - Targets on chromosomes absent from the BAM header have all-zero depth (`totalBaseDepth = 0`, `minDepth = 0`, `maxDepth = 0`, `meanDepth = "0.000000"`, `basesAtLeast[0] = L`, `basesAtLeast[k > 0] = 0`).

### Exact 6-Decimal `round-half-to-even` Formatting

Every `meanDepth` and `fractionAtLeast` string is computed from exact integer numerator `num: u64` and positive denominator `den: u64` using exact `u128` arithmetic (zero floating-point operations):

1. `scaled = (num as u128) * 1_000_000`
2. `q = scaled / (den as u128)`, `r = scaled % (den as u128)`
3. If `2 * r > den` or (`2 * r == den` and `q % 2 == 1`), increment `q += 1` (banker's rounding / round-half-to-even).
4. Format as `"{int}.{frac:06}"` where `int = q / 1_000_000` and `frac = q % 1_000_000`.

When `totalTargetBases == 0` (i.e., `targetCount == 0`), top-level `meanDepth` and every `thresholds[*].fractionAtLeast` are serialized as JSON `null`.

## Canonical JSON Output Schema

All JSON object keys at every nesting level (including string keys inside each target's `basesAtLeast` map) are serialized in strictly lexicographical ASCII order with no insignificant whitespace (`to_canonical_json()`); native CLI output appends a trailing `\n`.

```json
{
  "bgzfEofPresent": true,
  "meanDepth": "2.500000",
  "targetCount": 1,
  "targets": [
    {
      "basesAtLeast": {"1": 10, "10": 0, "20": 0, "30": 0},
      "chrom": "chr1",
      "end": 110,
      "length": 10,
      "maxDepth": 3,
      "meanDepth": "2.500000",
      "minDepth": 2,
      "name": "exon1",
      "start": 100,
      "totalBaseDepth": 25
    }
  ],
  "thresholds": [
    {"basesAtLeast": 10, "depth": 1, "fractionAtLeast": "1.000000"},
    {"basesAtLeast": 0, "depth": 10, "fractionAtLeast": "0.000000"},
    {"basesAtLeast": 0, "depth": 20, "fractionAtLeast": "0.000000"},
    {"basesAtLeast": 0, "depth": 30, "fractionAtLeast": "0.000000"}
  ],
  "totalBaseDepth": 25,
  "totalTargetBases": 10
}
```

Note:
- `thresholds` array elements are ordered in strictly ascending numeric `depth` order (matching `depthThresholds`).
- `targets[*].basesAtLeast` object keys are decimal threshold strings sorted in strictly lexicographical ASCII order to satisfy canonical JSON (`policy.exact.canonical-json`).

## Execution Limits (Not Scientific Configuration)

Execution limits guard against decompression bombs and untrusted memory exhaustion; they never alter valid scientific outputs within the limits:

- `max_decompressed_bytes` (`u64`):
  - Native CLI default: `4_294_967_296` (4 GiB), overridable via `--max-decompressed-bytes <BYTES>`.
  - Browser WASM (`moonwater-abi-v2`) cap: `67_108_864` (64 MiB).
  - Exceeding fails closed with `decompressed_too_large` (exit code `4`).
- `max_total_target_bases` (`u64`):
  - Native CLI default: `33_554_432` (32 Mi bases, ~256 MiB difference array), overridable via `--max-total-target-bases <BASES>` on the standalone binary.
  - Browser WASM (`moonwater-abi-v2`) cap: `4_194_304` (4 Mi bases, ~32 MiB difference array).
  - Checked incrementally while reading `targets`; exceeding fails closed with `target_bases_too_large` (exit code `4`) before allocating difference arrays.
- `max_line_bytes` (`usize`): default `1_048_576` (1 MiB per BED line); exceeding fails with `line_too_long` (exit code `4`).
- `max_records` (`usize`): native default `50_000_000` (browser WASM: `500_000`) BED target rows; exceeding fails with `too_many_records` (exit code `4`).
- `max_references` (`u32`): default `10_000_000`; `max_ref_name_bytes` (`usize`): default `1_048_576`; `max_header_text_bytes` (`usize`): default `67_108_864`.

## PHI-Safe Diagnostics Invariant (Constitution Article 3, ADR-0010)

Error messages MUST NEVER echo raw BAM read names (`QNAME`), biological sequences (`SEQ`), quality strings (`QUAL`), SAM header lines, auxiliary tag payloads, or raw BED column-4 target names. Diagnostics report only structural coordinates (1-based `line` and/or 0-based `record` index when applicable), byte/base limits, and fixed grammar error descriptions.

## Error Semantics

| Condition | Rust `Error` | Machine `kind` | CLI Exit | WASM Status |
| --- | --- | --- | ---: | ---: |
| Malformed/compressed/empty BAM, invalid `BAM\x01` magic, bad gzip/CRC32, truncated header/record, invalid `ref_id`/CIGAR/aux, or missing BGZF EOF when required | `Error::BamIo` | `moonwater-bamio` kind (e.g. `invalid_bam_magic`, `invalid_gzip`, `missing_bgzf_eof`, `truncated_bam_record`, `invalid_cigar_op`) | `2` | `2` |
| Malformed/compressed BED3+ input on port `targets` | `Error::BedIo` | `moonwater-bedio` kind (e.g. `compressed_input`, `too_few_fields`, `empty_or_inverted_interval`) | `2` | `2` |
| Non-UTF-8 bytes in BED column 4 `name` | `Error::InvalidTargetName` | `invalid_target_name` | `2` | `2` |
| Silent UCSC vs Ensembl chromosome naming mismatch under `chromMismatchPolicy: "reject"` | `Error::ChromNamingMismatch` | `chrom_naming_mismatch` | `2` | `2` |
| Invalid JSON config, unknown/duplicate key, out-of-range `minMapq`, empty/unsorted/duplicate `depthThresholds` | `Error::InvalidConfig` | `invalid_config` | `3` | `3` |
| Decompressed BAM bytes exceed `max_decompressed_bytes` | `Error::BamIo(DecompressedTooLarge)` | `decompressed_too_large` | `4` | `4` |
| Total BED target bases exceed `max_total_target_bases` | `Error::TargetBasesTooLarge` | `target_bases_too_large` | `4` | `4` |
| BED line/record limits or BAM header limits exceeded | `Error::BedIo` / `Error::BamIo` | `line_too_long` / `too_many_records` / `too_many_references` / `ref_name_too_long` / `header_text_too_large` | `4` | `4` |
| Exact integer counter or coordinate arithmetic overflow | `Error::Overflow` | `overflow` | `4` | `4` |
| Underlying read/write I/O failure | `Error::Io` / `Error::BamIo(Io)` / `Error::BedIo(Io)` | `io_error` | `1` | `4` |

## Analytical Complexity

- **Time:** `O(B_bam_in + B_bam_out + B_bed + T log T + S log T + L_total * K)` where `B_bam_in` / `B_bam_out` are compressed/decompressed BAM bytes, `B_bed` is BED bytes, `T` is target count, `S` is coalesced aligned CIGAR segments across surviving reads (plus overlapping target touches), `L_total` is `totalTargetBases`, and `K` is `depthThresholds.len()`.
- **Space:** `O(R + T + L_total)` where `R` is BAM header reference count, `T` is target count, and `L_total` is `totalTargetBases` (bounded by `max_total_target_bases`; zero per-read heap retention).

## Dependency & Safety Classification

- Crate `moonwater-bam-depth` enforces `#![forbid(unsafe_code)]`.
- Depends only on internal `moonwater-bamio` (reusing ADR-0004 `flate2 1.1.11` / `miniz_oxide 0.9.1` + `crc32fast 1.5.6` under ADR-0012 Option 2A) and zero-dependency internal `moonwater-bedio`: **0 new external crates** in `Cargo.lock`, zero C dependencies, zero WASM host imports.

## Additive Oncology Extension (ADR-0018 Phase 3)

- Optional config keys `includePanelQc` (boolean, default `false`; CLI `--include-panel-qc`) and `dropoutDepth` (integer `0..=1_000_000_000`, default `0`; CLI `--dropout-depth <N>`).
- When `includePanelQc == false` (default), canonical JSON output is byte-for-byte identical to frozen `1.0.0`.
- When `includePanelQc == true`, the top-level JSON report additionally emits strictly ASCII-sorted `dropoutDepth`, `dropoutTargetCount`, `dropoutTargets` (every target with `minDepth < dropoutDepth`, reporting `chrom`, `end`, `index`, `meanDepth`, `minDepth`, `name`, `start`), `eligibleMappedReads`, `onTargetReadFraction` (exact 6-decimal round-half-to-even `onTargetReads / eligibleMappedReads` or `null`), and `onTargetReads`.

