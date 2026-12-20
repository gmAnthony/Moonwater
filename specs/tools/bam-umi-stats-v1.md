# Tool Specification: `moonwater.bam-umi-stats` (`1.0.0`, `released`)

- **Tool ID:** `moonwater.bam-umi-stats`
- **Version:** `1.0.0` (`released`, ADR-0019 Phase 2B; graduated via ADR-0023)
- **Numerical Profile:** Exact (`u64` / `u128` integer counts & exact base-10 6-decimal round-half-to-even ratios; zero floating-point arithmetic)
- **Dependencies:** Internal `moonwater-bamio` (ADR-0012 / ADR-0004 pure-Rust `flate2` / `miniz_oxide` + `crc32fast`; 0 new external crates, 0 C dependencies, `#![forbid(unsafe_code)]`)
- **Portability:** `native` + `wasm32-unknown-unknown` (`moonwater-abi-v1` + `moonwater-stream-v1`, 0 host imports) + `wasm32-wasip1`
- **Scientific Validation:** `not-provided`

## Purpose

Deterministically streams a BGZF- or gzip-compressed SAMv1 §4.2 binary BAM alignment stream and computes exact UMI (Unique Molecular Identifier) family-size and duplex molecule QC summaries over SAMtags `RX:Z:` and `MI:Z:` auxiliary tags—supporting liquid biopsy ctDNA and deep somatic oncology panels both in CLI pipelines (`--threads <N>`) and offline in browser WASM.

## Inputs & Outputs

- **Input port `alignments`** (`bytes@1`, `semantic.alignments.bam-v1`): BGZF- or gzip-compressed SAMv1 §4.2 binary BAM stream (`BAM\x01`). Plain-text SAM, uncompressed BAM, CRAM, and corrupt/truncated gzip fail closed with exit `2`.
- **Output port `summary`** (`moonwater.bam-umi-stats.summary@1`, `semantic.alignments.umi-family-stats-v1`): Canonical deterministic JSON object (lexicographically sorted keys, no trailing whitespace, exact 6-decimal string ratios or `null` when denominators are zero).

## Scientific Configuration (`schema.moonwater.bam-umi-stats.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `umiTag` | enum `"RX" \| "MI" \| "auto"` | `"RX"` | Auxiliary string tag (`Z` type) inspected per eligible record. `"auto"` checks `MI` first and falls back to `RX`. Non-`Z` or empty string tag values are treated as untagged. |
| `groupBy` | enum `"tag_only" \| "coord_and_tag"` | `"tag_only"` | `"tag_only"` groups reads strictly by exact UMI tag bytes (standard for `MI:Z:` family IDs or single-amplicon `RX:Z:`). `"coord_and_tag"` groups reads by `(ref_id, pos, is_reverse, tag)` so identical raw `RX` barcodes at distinct alignment loci remain separate families. |
| `primaryOnly` | boolean | `true` | When `true`, excludes secondary (`0x100`), QC-fail (`0x200`), and supplementary (`0x800`) alignments while **retaining** PCR duplicates (`0x400`) so UMI family sizes remain accurate. |
| `excludeUnmapped` | boolean | `false` | When `true`, excludes unmapped (`0x4`) alignments before tag inspection. |
| `minMapq` | integer `0..=255` | `0` | Minimum mapping quality. When `> 0`, excludes both `mapq < minMapq` and SAMv1 unavailable sentinel `mapq == 255`. |
| `requireBgzfEof` | boolean | `false` | When `true`, fails closed with exit `2` (`missing_bgzf_eof`) if the 28-byte SAMv1 §4.1.2 BGZF EOF marker is absent. |

## Exact Counting & Duplex Rules

1. **Eligibility:** Every BAM record increments `totalRecords`. Records passing `primaryOnly`, `excludeUnmapped`, and `minMapq` increment `eligibleRecords`; excluded records increment `skippedRecords` (`eligibleRecords + skippedRecords == totalRecords`).
2. **Tag Extraction:** On each eligible record, scan auxiliary fields once for the configured `umiTag` (`Z` string type with length `>= 1`). Eligible records with a non-empty tag increment `taggedRecords` and increment the count of their family key; eligible records without one increment `untaggedRecords` (`taggedRecords + untaggedRecords == eligibleRecords`).
3. **Duplex Molecule Detection:**
   - If the extracted tag ends with `/A` or `/B` with a non-empty stem (SAMtags / `fgbio` `MI` duplex convention, e.g., `42/A` and `42/B`), the molecule stem is `(coord_prefix, stem)` with strand `A` or `B`.
   - Otherwise, if the extracted tag contains exactly one `'-'` splitting two non-empty unequal parts `u1 != u2` (SAMtags duplex `RX` convention, e.g., `ACGT-TGCA` and `TGCA-ACGT`), the canonical molecule stem is `(coord_prefix, min(u1, u2), max(u1, u2))` with strand `A` if `u1 < u2` else `B`.
   - Note: Under `coord_and_tag`, paired duplex strands map on opposite template strands, so the duplex stem uses `(ref_id, pos)` without `is_reverse` (or `None` under `tag_only`), allowing opposite-strand reads at the same coordinate to pair into a duplex molecule!
   - `duplexFamilies` is the exact count of distinct molecule stems observed on **both** strand `A` (`>= 1` read) and strand `B` (`>= 1` read).
4. **Summary Statistics (Exact Integer / `u128` Round-Half-to-Even):**
   - `distinctFamilies`: number of distinct family keys with count `>= 1`.
   - `singletonFamilies`: number of families with count `== 1`.
   - `multiReadFamilies`: number of families with count `>= 2` (`singletonFamilies + multiReadFamilies == distinctFamilies`).
   - `minFamilySize` / `maxFamilySize`: exact `u64` extrema, or `null` when `distinctFamilies == 0`.
   - `meanFamilySize`: exact 6-decimal round-half-to-even `taggedRecords / distinctFamilies`, or `null`.
   - `medianFamilySize`: exact 6-decimal median across all `distinctFamilies` family sizes (exact `.000000` or `.500000`), or `null`.
   - `duplicationRate`: exact 6-decimal `(taggedRecords - distinctFamilies) / taggedRecords`, or `null` when `taggedRecords == 0`.
   - `singletonRate`: exact 6-decimal `singletonFamilies / distinctFamilies`, or `null` when `distinctFamilies == 0`.
   - `taggedRate`: exact 6-decimal `taggedRecords / eligibleRecords`, or `null` when `eligibleRecords == 0`.
   - `familySizeHistogram`: sparse array of `{"familySize": s, "familyCount": c, "readCount": s * c}` ordered ascending by `familySize`.

## Execution Limits (Constitution Articles 4 & 6)

- `max_decompressed_bytes`: default 4 GiB native / 64 MiB legacy WASM / stream meta cap (`exit 4`, `decompressed_too_large`).
- `max_families`: default `5_000_000` native / `500_000` WASM (`exit 4`, `too_many_families`).
- `max_references`, `max_ref_name_bytes`, `max_header_text_bytes`: enforced via `moonwater-bamio` (`exit 4`).
- `threads`: explicit worker threads `>= 1` for deterministic parallel BGZF inflation (`moonwater-bamio`). Never alters scientific output.

## Analytical Complexity

- **Time:** `O(B + F log F)` worst-case time where `B` is decompressed BAM byte volume (single-pass record scan with expected `O(1)` `HashMap` updates per family and duplex stem) and `F` is the number of distinct family keys (`tag` under `groupBy: "tag_only"`, or `(ref_id, pos, is_reverse, tag)` under `groupBy: "coord_and_tag"`), with `O(F log F)` exact `BTreeMap` histogram/median construction at finalize.
- **Space:** `O(R + F)` auxiliary memory bounded by `max_references` (`R`) and `max_families` (`F`), plus bounded BGZF block buffers.

## Error Contract & Exit Codes

Under the unified `moonwater` CLI (`crates/cli/src/registry.rs`, ADR-0010 Error Contract v2), errors emit canonical PHI-safe JSON on `stderr` with 0 bytes on `stdout` (never echoing read names, sequences, or raw UMI tag payloads):

| Exit Code | Error Kind(s) | Meaning |
| --- | --- | --- |
| `0` | — | Success; canonical UMI family-size summary JSON emitted on `stdout`. |
| `1` | `io_error` | File or stream I/O failure on CLI open/write. (Note: `map_bam_umi_stats_err` currently routes `Error::Bam(err)` non-limit variants to exit `2`.) |
| `2` | `moonwater-bamio` input/framing errors (`invalid_bam_magic`, `invalid_gzip`, `missing_bgzf_eof`, truncated/malformed BAM records or aux tags) | Malformed BAM/BGZF/gzip stream or record (with 1-based record index where available). |
| `3` | `invalid_config`, `invalid_usage` | Invalid JSON config (e.g. invalid `umiTag`, invalid `groupBy`, out-of-range `minMapq`, or unknown/duplicate keys). |
| `4` | `decompressed_too_large`, `too_many_families`, `too_many_references`, `ref_name_too_long`, `header_text_too_large`, `integer_overflow` | Execution resource limit or exact integer counter bound exceeded. |
