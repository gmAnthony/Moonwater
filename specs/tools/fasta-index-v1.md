# `moonwater.fasta-index` v1 Contract (`0.1.0`, Experimental)

- **Tool ID:** `moonwater.fasta-index`
- **Version:** `0.1.0` (`experimental`, [ADR-0033](../../docs/decisions/0033-goal-5-wave-a-indexing-and-interval-vcf-glue.md))
- **Numerical profile:** Exact (64-bit byte offsets, base counts, and line widths)
- **Scientific validation:** `not-provided` (component conformance only)
- **Dependencies:** `0` external crates (`std` only, `#![forbid(unsafe_code)]`, `0` WASM host imports)

## Purpose

Single-pass streaming plain-text FASTA `.fai` index builder emitting the exact 5-column SAMtools/htslib `.fai` TSV (`NAME\tLENGTH\tOFFSET\tLINEBASES\tLINEWIDTH`) with strict fail-closed verification of random-access line-width invariants.

## Input and Output Ports

`moonwater-stream-v1` port ingestion order: `["fasta"]`.

- **`fasta` (required):** Plain-text FASTA stream (LF or CRLF line endings; UTF-8 header names). Compressed streams are rejected fail-closed at byte 0 (`compressed_input`, exit `2`).
- **`index` (output):** 5-column `\t`-separated, `\n`-terminated `.fai` TSV in exact input contig order.

## Exact `.fai` Semantics

- **`NAME`:** First ASCII whitespace-delimited token after `>` on each header line (non-empty, valid UTF-8, no control characters, unique across the file).
- **`LENGTH`:** Exact total sequence base count for the contig (excluding `\r` and `\n`).
- **`OFFSET`:** Exact 0-based raw byte offset immediately following the header line's newline (counting `\r` bytes verbatim on CRLF files).
- **`LINEBASES`:** Base byte count on the first sequence line (`0` for an empty 0-bp record when `allowEmptySequences: true`).
- **`LINEWIDTH`:** Raw byte width of the first sequence line including its line terminator (`\n` = `+1`, `\r\n` = `+2`, `0` for a 0-bp record, or `LINEBASES` if a single sequence line ends at EOF without a newline).
- **Random-access invariant (fail closed):** Every sequence line byte must be printable non-whitespace ASCII (`0x21..=0x7E`); whitespace, control bytes, and non-ASCII bytes fail closed with `invalid_sequence_byte`. Every non-final sequence line of a contig must share identical `LINEBASES` and `LINEWIDTH` (mixing LF/CRLF or inconsistent interior wrapping fails closed with `inconsistent_line_width`). Blank lines inside a sequence record fail closed (`blank_line_in_sequence`).

## Scientific Configuration (`schema.moonwater.fasta-index.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `allowEmptySequences` | `boolean` | `false` | When `false` (default, ADR-0033 §4 Decision 2), 0-bp FASTA entries fail closed (`empty_sequence`, exit `2`). When `true`, emits `NAME\t0\tOFFSET\t0\t0`. |

## Error Contract (Exit Codes)

- `1` (`io_error`): I/O error reading FASTA or writing `.fai`.
- `2` (invalid input): `compressed_input`, `invalid_utf8`, `missing_fasta_header`, `empty_sequence_name`, `invalid_sequence_name`, `duplicate_sequence_name`, `empty_sequence`, `invalid_sequence_byte`, `inconsistent_line_width`, `blank_line_in_sequence`.
- `3` (`invalid_config`): malformed JSON, duplicate/unknown config key, or invalid value type.
- `4` (limit): `line_too_long`, `too_many_records`, `overflow`.
