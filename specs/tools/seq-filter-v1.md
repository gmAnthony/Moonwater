# Tool Contract: `moonwater.seq-filter` v0.1.0

- **Tool ID:** `moonwater.seq-filter`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-08, Anthony Miller)
- **Kind:** `transform`
- **Domain:** `sequence`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/seq-filter`)

## 1. Purpose

Stream-filter plain-text FASTA or FASTQ records by exact sequence length
bounds (`minLength`, `maxLength`) and maximum case-insensitive `N`/`n` base
count (`maxNBases`), emitting validated canonical FASTA or FASTQ that composes
directly with downstream `moonwater-seqio` tools such as `moonwater.seq-stats`.

### When to use
- Filtering reads or contigs by exact length and `N`-content before computing
  summary statistics or running downstream analyses.
- Composing a two-step QC recipe (`moonwater.seq-filter` → `moonwater.seq-stats`)
  with $O(1)$ record memory.

### When not to use
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: decompress at the
  caller/pipeline boundary first.
- Quality-score filtering (mean Q, sliding-window trim): quality decoding
  requires an explicit Phred offset and belongs in a dedicated quality microtool.

## 2. Inputs and Outputs

### Input port
- **`sequences`**: `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fasta-or-fastq`

### Output port
- **`filtered`**: `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fasta-or-fastq`
  - Exact canonical plain-text FASTA (using `\n` line endings and `lineWidth`)
    or four-line FASTQ (using `\n` line endings and bare `+`), preserving
    original record order, verbatim headers, sequence case, and raw FASTQ
    quality bytes.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Bounds | Default | Meaning |
| --- | --- | --- | --- | --- |
| `format` | `enum` | `"fasta"`, `"fastq"` | `"fasta"` | Explicit input and output format (never auto-guessed). |
| `minLength` | `integer` | `0..=1_000_000_000` | `0` | Inclusive minimum sequence length (`seq.len() >= minLength`). |
| `maxLength` | `integer` | `0..=1_000_000_000` | `1_000_000_000` | Inclusive maximum sequence length (`seq.len() <= maxLength`). Must satisfy `maxLength >= minLength`. |
| `maxNBases` | `integer` | `0..=1_000_000_000` | `1_000_000_000` | Inclusive maximum count of `N` or `n` bytes in the sequence (`n_count <= maxNBases`). |
| `lineWidth` | `integer` | `0..=1_000_000` | `0` | FASTA sequence wrap width: `0` means unwrapped single-line FASTA; `n > 0` wraps at `n` bases. Must be `0` when `format == "fastq"`. |

Validation rules:
- `maxLength < minLength` is rejected as `InvalidConfig`.
- `format == "fastq"` with `lineWidth > 0` is rejected as `InvalidConfig`
  (prevents silently ignored wrapping parameters).
- Missing required fields, unknown keys, duplicate keys, nested objects/arrays,
  or trailing bytes are rejected as `InvalidConfig`.

### Execution settings (`Limits` — never change scientific results)
- `max_record_bytes: usize` — forwarded to `moonwater-seqio::ReaderLimits`
  (default `1 GiB` native; `5 MiB` in browser WASM).

## 4. Exact Filtering Semantics and Streaming Complexity

For each record read in input order:
1. Compute `len = record.seq.len()` and `n_bases = count of b'N' | b'n' in record.seq`.
2. Keep the record if and only if:
   `len >= minLength && len <= maxLength && n_bases <= maxNBases`.
3. Write kept records immediately through `FastaWriter` or `FastqWriter`; drop
   non-matching records without writing any bytes.
4. Empty input (or input where all records are filtered out) produces `0` output
   bytes.

- **Time complexity:** `O(B)` where `B` = total input bytes (single streaming pass).
- **Space (RAM) complexity:** `O(L_max)` where `L_max` = largest single record in bytes (`O(1)` records in memory using one reused record buffer bounded by `max_record_bytes`, independent of total input size). Analytical scaling contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte output across chunk sizes (including
  1-byte `BufReader`), native targets, `wasm32-wasip1`, and browser WASM.
- **Comparison policy:** `policy.exact.raw-bytes`.

## 5. Reference Oracle and Validation Plan

1. Hand-derived exact FASTA & FASTQ cases (empty input, all kept, all dropped,
   boundary equality `len == minLength`, `len == maxLength`, `n == maxNBases`,
   case-insensitive `n`/`N`, FASTA line wrapping, CRLF normalization, bare `+`
   FASTQ separator, `@`-leading quality lines).
2. Randomized property/invariant tests: `records_kept + records_dropped == records_read`,
   every emitted record satisfies all predicates when re-parsed by `moonwater-seqio`,
   idempotence (filtering the output a second time with the same config produces
   identical bytes), and 1-byte `BufReader` chunk invariance.
3. Independent Python reference verifier (`validation/seq-filter/verify_reference.py`)
   checking both standalone `moonwater-seq-filter` and the live two-step recipe
   pipe (`moonwater-seq-filter | moonwater-seq-stats`).
