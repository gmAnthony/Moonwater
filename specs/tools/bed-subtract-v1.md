# `moonwater.bed-subtract` v1 Contract (`0.1.0`, Experimental)

- **Tool ID:** `moonwater.bed-subtract`
- **Version:** `0.1.0` (`experimental`, [ADR-0033](../../docs/decisions/0033-goal-5-wave-a-indexing-and-interval-vcf-glue.md))
- **Numerical profile:** Exact (0-based half-open integer coordinates; 128-bit exact rational cross-multiplication for `minOverlapFraction`)
- **Scientific validation:** `not-provided` (component conformance only)
- **Dependencies:** `moonwater-bedio` only (`0` external crates, `#![forbid(unsafe_code)]`, `0` WASM host imports)

## Purpose

Computes exact half-open interval subtraction $A \setminus B$ over plain-text BED3+ streams, matching `bedtools subtract` semantics on valid inputs with Moonwater's fail-closed parsing and contig-mismatch guardrails.

## Input and Output Ports

`moonwater-stream-v1` port ingestion order: `["b", "a"]`.

- **`b` (required, materialized first):** Plain-text BED3+ exclusion intervals conforming to `moonwater-bedio`. Merged per chromosome into canonical disjoint half-open intervals before streaming `a`.
- **`a` (required, streamed second):** Plain-text BED3+ query intervals conforming to `moonwater-bedio`. Streamed in $O(1)$ per-record memory against `b`'s canonical disjoint index.
- **`subtracted` (output):** Plain-text BED3+ `\n`-terminated intervals in input order of `a`, with trimmed fragments ordered left-to-right.

## Scientific Configuration (`schema.moonwater.bed-subtract.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `mode` | `"trim"` \| `"remove_entire"` | `"trim"` | `"trim"` removes overlapping portions of `b` from each `a` interval (emitting `0`, `1`, or `k` surviving non-empty fragments); `"remove_entire"` drops the entire `a` interval if its overlap with `b` meets `minOverlapFraction` (`bedtools subtract -A`). |
| `minOverlapFraction` | `string \| null` | `null` | Exact base-10 decimal in `(0, 1]` (up to 18 fractional digits). Applied to the **union** of all merged `b` intervals overlapping `a` via exact 128-bit integer cross-multiplication `overlap_bases * den >= a_len * num` (ADR-0033 §4 Decision 1). When `null`, any overlap $\ge 1$ bp qualifies. |
| `chromMismatchPolicy` | `"reject"` \| `"ignore"` | `"reject"` | When `"reject"`, fails closed (`chrom_naming_mismatch`, exit `2`) if `a` and `b` are both non-empty, share `0` exact contig names, and share $\ge 1$ contig name after `bedio::normalize_chrom` (e.g., `chr1` vs `1`). |
| `preserveExtraColumns` | `boolean` | `true` | When `true`, preserves BED4+ columns from `a` verbatim on every emitted fragment; when `false`, emits canonical BED3. |

## Error Contract (Exit Codes)

- `1` (`io_error`): I/O error reading inputs or writing output.
- `2` (invalid input): `compressed_input`, `chrom_naming_mismatch`, `too_few_fields`, `invalid_chrom`, `invalid_start`, `invalid_end`, `empty_or_inverted_interval`.
- `3` (`invalid_config`): malformed JSON, unknown key, invalid enum, or out-of-range `minOverlapFraction`.
- `4` (limit): `line_too_long`, `too_many_records`, `overflow`.
