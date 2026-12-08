# Tool Contract: `moonwater.seq-detect` v0.1.0

- **Tool ID:** `moonwater.seq-detect`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-08, Anthony Miller)
- **Kind:** `reducer`
- **Domain:** `sequence`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** 0 external dependencies and 0 internal crate dependencies (Rust `std` only)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/seq-detect`)

## 1. Purpose

Inspect the leading bytes of an unknown sequence stream and emit an exact,
canonical JSON classification (`fasta`, `fastq`, `compressed`, `empty`, or
`unknown`) so callers, pipelines, and coding agents can branch or decompress
explicitly instead of relying on silent `"auto"` format guessing inside
downstream microtools.

### When to use
- Determining whether an incoming file or stream begins with plain-text FASTA
  (`>`), plain-text FASTQ (`@`), a known compressed container (`gzip`, `bzip2`,
  `xz`, `zstd`), empty content, or unknown bytes before invoking
  `moonwater.seq-filter`, `moonwater.seq-revcomp`, or `moonwater.seq-stats`
  with an explicit `format`.
- Copying a tiny, self-contained, zero-dependency byte-sniffing module into
  your own Rust project.

### When not to use
- Full-file validation: `moonwater.seq-detect` inspects only the leading bytes
  (and any leading empty lines) and does **not** scan or validate subsequent
  records. Downstream `moonwater-seqio` tools perform full record validation.
- Detecting formats beyond plain-text FASTA/FASTQ and the four compressed
  signatures (`gzip`, `bzip2`, `xz`, `zstd`), such as SAM/BAM/CRAM/VCF/BED or
  character-encoding BOMs.

## 2. Inputs and Outputs

### Input port
- **`bytes`**: `bytes` v1
  - Semantic contract: `semantic.sequence.raw-bytes`

### Output port
- **`detection`**: `moonwater.seq-detect.result` v1
  - Semantic contract: `semantic.sequence.format-detection-v1`
  - Exact canonical JSON object (UTF-8, keys sorted lexicographically, no
    insignificant whitespace, no floating-point numbers):

```json
{"bytesInspected":1,"compression":null,"format":"fasta","leadingEmptyLines":0}
```

#### Output fields
| Field | Type | Domain | Meaning |
| --- | --- | --- | --- |
| `bytesInspected` | `integer` (`u64`) | `>= 0` | Exact number of leading bytes consumed from the stream to reach the classification. |
| `compression` | `string \| null` | `null`, `"gzip"`, `"bzip2"`, `"xz"`, `"zstd"` | Detected compressed container codec when `format == "compressed"`; `null` for all other formats. |
| `format` | `string` | `"fasta"`, `"fastq"`, `"compressed"`, `"empty"`, `"unknown"` | Leading-byte format classification. |
| `leadingEmptyLines` | `integer` (`u64`) | `>= 0` | Number of leading empty lines (`\n` or `\r\n`) skipped before the first non-empty byte or EOF. Always `0` when `format == "compressed"`. |

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
`moonwater.seq-detect` v0.1.0 has no scientific parameters; its JSON config is
the empty object `{}`.

Validation rules:
- `{}` (with optional JSON whitespace) is accepted.
- Any unknown key, non-object JSON, invalid UTF-8, or trailing bytes is
  rejected as `InvalidConfig` (exit code `3`).

### Execution settings (`Limits` — never change scientific results)
- `max_leading_empty_lines: u64` (default `1_000_000`) — caps the number of
  leading empty lines scanned before returning `TooManyLeadingEmptyLines` (exit
  code `4`). Protects against adversarial streams of unbounded blank lines
  without altering the classification of any valid input within the limit.

## 4. Exact Byte-Level Classification Rules

Reading one byte at a time from byte offset 0 (counting every byte read in
`bytesInspected`):

1. **Empty stream:** If EOF is reached at byte offset 0, emit
   `format: "empty"`, `compression: null`, `leadingEmptyLines: 0`,
   `bytesInspected: 0`.
2. **Compressed magic signatures (offset 0 only, matching `moonwater-seqio`):**
   If byte 0 matches the opening byte of one of the four container signatures,
   compare subsequent bytes up to the signature length, stopping immediately on
   first mismatch or EOF:
   - `gzip`: `[0x1f, 0x8b]` (2 bytes)
   - `bzip2`: `b"BZh"` (`[0x42, 0x5a, 0x68]`, 3 bytes)
   - `zstd`: `[0x28, 0xb5, 0x2f, 0xfd]` (4 bytes)
   - `xz`: `[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00]` (6 bytes)
   - If the full signature matches, emit `format: "compressed"`,
     `compression: "<codec>"`, `leadingEmptyLines: 0`, and `bytesInspected`
     equal to the signature length.
   - If the opening byte matched one of the four signatures above but a later
     byte mismatched or EOF was reached before completion, emit
     `format: "unknown"`, `compression: null`, `leadingEmptyLines: 0`, and
     `bytesInspected` equal to the exact count of bytes read up to and including
     the mismatching byte (or EOF).
3. **Leading empty lines (`\n` or `\r\n`):**
   While the current byte is `\n` or `\r`:
   - For `\n`: increment `leadingEmptyLines` (failing with
     `TooManyLeadingEmptyLines` if it would exceed `max_leading_empty_lines`),
     then read the next byte.
   - For `\r`: read the next byte. If it is `\n`, increment `leadingEmptyLines`
     (checking `max_leading_empty_lines`) and read the next byte. Otherwise
     (EOF or any byte other than `\n`), emit `format: "unknown"`,
     `compression: null`, with the current `leadingEmptyLines` and
     `bytesInspected`.
   - If EOF is reached immediately after skipping one or more empty lines, emit
     `format: "empty"`, `compression: null`, with the counted
     `leadingEmptyLines` and `bytesInspected`.
   - Spaces (`0x20`), tabs (`0x09`), and UTF-8 BOMs (`0xEF 0xBB 0xBF`) are
     **not** empty lines and classify as `unknown`.
   - Compressed signatures are **only** recognized at byte offset 0, never after
     leading empty lines (consistent with `moonwater-seqio`).
4. **First non-empty byte:**
   - `>` (`0x3e`) → `format: "fasta"`, `compression: null`.
   - `@` (`0x40`) → `format: "fastq"`, `compression: null`.
   - Any other byte → `format: "unknown"`, `compression: null`.

### Complexity and invariance
- **Time complexity:** `O(K)` where `K` = bytes inspected before the first
  non-empty line or magic mismatch (bounded by `2 * max_leading_empty_lines + 6`);
  `O(1)` when input has no leading blank lines.
- **Space (RAM) complexity:** `O(1)` auxiliary memory. Analytical scaling
  contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte identical canonical JSON across chunk
  sizes (including 1-byte `BufReader`), native targets, `wasm32-wasip1`, and
  browser WASM.
- **Comparison policy:** `policy.exact.canonical-json`.

## 5. Reference Oracle and Validation Plan

1. Hand-derived exact cases covering plain FASTA, plain FASTQ, leading LF and
   CRLF blank lines, empty input, blank-lines-only input, all four compressed
   magic prefixes (`gzip`, `bzip2`, `xz`, `zstd`), partial/truncated magic
   prefixes, compressed magic after a blank line (`unknown`), whitespace-leading
   lines (`unknown`), bare `\r` (`unknown`), UTF-8 BOM (`unknown`), and
   `max_leading_empty_lines` limit enforcement.
2. Buffer-size invariance tests verifying identical output under 1-byte
   `BufReader::with_capacity(1)` and full-slice readers.
3. Independent Python reference verifier
   (`validation/seq-detect/verify_reference.py`) cross-checking all fixtures and
   edge cases byte-for-byte against `moonwater-seq-detect` and `moonwater run`.
