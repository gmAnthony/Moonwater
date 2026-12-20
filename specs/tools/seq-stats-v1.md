# Tool Contract: `moonwater.seq-stats` v0.1.0

- **Tool ID:** `moonwater.seq-stats`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-07, Anthony Miller; see [ADR-0002](../../docs/decisions/0002-seq-stats-and-wasm-abi-v1.md))
- **Kind:** `reducer`
- **Domain:** `sequence`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/seq-stats`)

## 1. Purpose

Compute exact summary statistics over a plain-text FASTA or FASTQ stream:
record count, empty-record count, total bases, minimum/maximum sequence length,
N50, L50, and case-insensitive base composition (`A`, `C`, `G`, `T`, `U`, `N`,
`other`, `gcBases`, `calledBases`).

### When to use
- Quick, auditable, exact QC summaries of plain-text FASTA or FASTQ inputs on
  native CLI, Rust library, or small browser WASM fixtures.
- Generating exact numerators and denominators (`totalBases`, `recordCount`,
  `gcBases`, `calledBases`) so downstream scripts or pipelines can compute mean
  length and GC fractions under their preferred denominator without rounding
  drift.

### When not to use
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: decompress at the
  caller/pipeline boundary first; `moonwater-seqio` rejects compressed input
  with `CompressedInput`.
- Automatic format guessing: `seq-stats` requires an explicit `format`
  parameter (`"fasta"` or `"fastq"`). Format detection belongs in a separate
  composable microtool.
- Quality-score statistics (mean Q, Q20/Q30): `moonwater-seqio` intentionally
  does not assume a Phred offset; quality summaries belong in a dedicated
  FASTQ-quality microtool with an explicit Phred-encoding parameter.

## 2. Inputs and Outputs

### Input port
- **`sequences`**: `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fasta-or-fastq` — plain-text
    FASTA or FASTQ bytes interpreted strictly according to `moonwater-seqio`
    rules (printable ASCII `0x21..=0x7E` in sequences/qualities, `\n` or `\r\n`
    line endings, four-line unwrapped FASTQ, no `;` comments in FASTA, no
    compressed input).

### Output port
- **`stats`**: `moonwater.seq-stats.summary` v1
  - Semantic contract: `semantic.sequence.exact-summary-v1` — canonical JSON
    object containing exact non-negative integers and explicit `null` for
    undefined summary statistics.

### Canonical JSON output schema

Keys are emitted in lexicographical order with no insignificant whitespace:

```json
{
  "baseCounts": {
    "a": 10,
    "c": 12,
    "g": 11,
    "n": 2,
    "other": 0,
    "t": 9,
    "u": 0
  },
  "calledBases": 42,
  "emptyRecordCount": 0,
  "gcBases": 23,
  "l50": 2,
  "maxLength": 20,
  "minLength": 4,
  "n50": 15,
  "recordCount": 4,
  "totalBases": 44
}
```

| Field | Type | Definition |
| --- | --- | --- |
| `recordCount` | `u64` | Total number of records read. |
| `emptyRecordCount` | `u64` | Number of records with sequence length `0`. |
| `totalBases` | `u64` | Sum of all sequence lengths across all records. |
| `minLength` | `u64 \| null` | Minimum sequence length across all records; `null` iff `recordCount == 0`. |
| `maxLength` | `u64 \| null` | Maximum sequence length across all records; `null` iff `recordCount == 0`. |
| `n50` | `u64 \| null` | Length $L_m$ of the shortest sequence in the smallest prefix of descending-sorted lengths covering at least half of `totalBases`; `null` iff `totalBases == 0`. |
| `l50` | `u64 \| null` | Count $m$ (1-based) of sequences in that prefix; `null` iff `totalBases == 0`. |
| `baseCounts.a` | `u64` | Count of `A` or `a`. |
| `baseCounts.c` | `u64` | Count of `C` or `c`. |
| `baseCounts.g` | `u64` | Count of `G` or `g`. |
| `baseCounts.t` | `u64` | Count of `T` or `t`. |
| `baseCounts.u` | `u64` | Count of `U` or `u`. |
| `baseCounts.n` | `u64` | Count of `N` or `n`. |
| `baseCounts.other` | `u64` | Count of all other printable ASCII sequence bytes (`0x21..=0x7E`, e.g., IUPAC ambiguity codes `R/Y/S/W/K/M/B/D/H/V`, `-`, `*`, amino acids). |
| `gcBases` | `u64` | Exact `baseCounts.g + baseCounts.c`. |
| `calledBases` | `u64` | Exact `baseCounts.a + baseCounts.c + baseCounts.g + baseCounts.t + baseCounts.u`. |

### Derived ratios (outside the exact canonical JSON)

To keep the canonical scientific output 100% **Exact** across native and
WebAssembly targets (and compatible with exact canonical JSON hashing), floating
ratios are **not** stored in the canonical JSON. Instead:

- The Rust `Stats` struct provides convenience methods derived from the exact
  integers:
  - `mean_length(&self) -> Option<f64>` (`total_bases / record_count`, `None` when `record_count == 0`)
  - `gc_fraction_total(&self) -> Option<f64>` (`gc_bases / total_bases`, `None` when `total_bases == 0`)
  - `gc_fraction_called(&self) -> Option<f64>` (`gc_bases / called_bases`, `None` when `called_bases == 0`)
- The CLI outputs canonical JSON by default; optional human-readable display
  (`--human`) may format derived `meanLength`, `GC% (total)`, and `GC% (ACGTU)`
  from the exact counts.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Values | Default |
| --- | --- | --- | --- |
| `format` | `enum` | `"fasta"`, `"fastq"` | `"fasta"` |

Unknown fields, missing `format`, duplicate keys, nested values, or trailing
bytes are rejected as `CONFIG_ERROR`.

### Execution settings (`Limits` — never change scientific results)
- `max_record_bytes: usize` — forwarded to `moonwater-seqio::ReaderLimits`
  (default `1 GiB` native; bounded by host policy in WASM).
- `max_records: usize` — maximum number of sequence lengths retained to compute
  N50/L50 (default `50_000_000` native; bounded in WASM). Exceeding this limit
  returns a structured `LimitExceeded` error rather than OOMing or approximating
  N50.

## 4. Exact Algorithm and Edge Cases

1. **Streaming pass:** Read records sequentially using `FastaReader` or
   `FastqReader` with a single reused record buffer.
   - Check `recordCount < limits.max_records`; reject with `TooManyRecords` if
     exceeded.
   - Check `totalBases.checked_add(len)`; reject with `LengthOverflow` on `u64`
     overflow.
   - Tally each byte in `record.seq` case-insensitively (`b.to_ascii_uppercase()`
     into `A/C/G/T/U/N/other`).
   - Update `minLength`, `maxLength`, `emptyRecordCount`, and increment the
     exact hybrid length histogram:
     - For `len < 65_536`, increment `dense[len]` in a grow-on-demand
       `Vec<u64>` capped at `65_536` buckets (`<= 512 KiB` max; e.g., ~1.2 KiB
       for 150 bp reads).
     - For `len >= 65_536`, increment `tail[len]` in a sparse
       `BTreeMap<u64, u64>`.
2. **N50 / L50 calculation:**
   - If `totalBases == 0`, set `n50 = None`, `l50 = None`.
   - Otherwise, compute `half = (totalBases as u128).div_ceil(2)` (equivalently
     the smallest integer where `2 * cum >= totalBases as u128`).
   - Iterate exact `(len, count)` buckets in strictly descending length order:
     first `tail.iter().rev()`, then `dense.iter().enumerate().rev()` (skipping
     buckets with `count == 0` or `len == 0`).
   - Accumulate `cum: u128` and `l50_count: u64`. At the first bucket where
     `cum + (len as u128) * (count as u128) >= half`, compute
     `need = half - cum` and `take = need.div_ceil(len as u128)`, and set
     `n50 = Some(len)` and `l50 = Some(l50_count + take as u64)`.
   - This is mathematically identical to sorting all record lengths descending
     and stopping at the first prefix covering at least `ceil(totalBases / 2)`.
3. **Empty input (`recordCount == 0`):**
   - `recordCount = 0`, `emptyRecordCount = 0`, `totalBases = 0`, all base
     counts `0`, `gcBases = 0`, `calledBases = 0`.
   - `minLength = null`, `maxLength = null`, `n50 = null`, `l50 = null`.
4. **All-empty records (e.g., `>a\n>b\n`):**
   - `recordCount = 2`, `emptyRecordCount = 2`, `totalBases = 0`.
   - `minLength = 0`, `maxLength = 0`.
   - `n50 = null`, `l50 = null`.
5. **Time and space complexity (Constitution Article 6):**
   - **Time:** `O(B + R_long log D_long + min(L_max_seq, 65_536))` where `B` = total input bytes, `L_max_seq` = longest sequence length in bases, `R_long` = number of records with length `>= 65_536` bp, and `D_long` = number of distinct sequence lengths `>= 65_536` bp.
   - **Space (RAM):** `O(L_max + min(L_max_seq, 65_536) + D_long)` where `L_max` = largest single record in bytes. Base counting and min/max use `O(1)` auxiliary memory with one reused record buffer (bounded by `max_record_bytes`); exact N50/L50 uses a grow-on-demand dense histogram capped at `512 KiB` (`65_536` `u64` buckets) plus `O(D_long)` sparse `BTreeMap` entries for longer sequences. Total record count remains bounded by `max_records`.
   - No sorting of input is required; parallel worker histograms merge as an exact commutative monoid, and results are invariant to record order, thread count, and read buffer chunk size. (Analytical scaling contract; not a measured benchmark.)

## 5. Error Contract

Every error is structured and never panics:
- **`SeqIo(moonwater_seqio::Error)`** (`INPUT_ERROR`, status `2` in WASM):
  malformed FASTA/FASTQ, compressed input, invalid sequence/quality byte,
  truncated record, length mismatch, etc., preserving 1-based line number and
  0-based record index.
- **`InvalidConfig(String)`** (`CONFIG_ERROR`, status `3` in WASM): invalid or
  incomplete configuration JSON.
- **`TooManyRecords { limit }`** / **`RecordTooLarge { limit }`** /
  **`LengthOverflow`** (`LIMIT_ERROR`, status `4` in WASM): resource or
  arithmetic limit exceeded.

## 6. Reference Oracle and Validation Plan

- **Authoritative specification:** This written contract is authoritative for
  JSON schema, `null` semantics on empty input, `other`/`U`/`N` breakdown, and
  strict `moonwater-seqio` rejection rules.
- **Independent verification:**
  1. Hand-derived exact test cases covering: empty input, single record,
     all-empty records, mixed empty + non-empty records, even/odd `totalBases`
     N50 boundary (e.g., `[6, 4]` where half = 5 -> N50=6, L50=1; `[5, 5]`
     where half = 5 -> N50=5, L50=1; `[4, 4, 2]` where half = 5 -> N50=4,
     L50=2), RNA (`U`/`u`), mixed case, IUPAC ambiguous bases (`R/Y/N`), CRLF,
     and FASTQ inputs.
  2. Property/invariant tests: `sum(baseCounts) == totalBases`,
     `gcBases == g + c`, `calledBases == a + c + g + t + u`, record-order
     invariance, 1-byte buffer chunk invariance, and `minLength <= n50 <= maxLength`.
  3. Independent reference cross-check: differential script in `validation/`
     comparing counts, min/max/total length, N50, and derived GC% against an
     independent Python implementation (and `seqkit stats -a` where installed),
     documenting known differences (e.g., `seqkit` rounds `avg_len`/`GC(%)` and
     prints `0` instead of `null` on empty files).
  4. Multi-target portability: native tests (`cargo test`), `wasm32-wasip1`
     execution under Node (`scripts/wasi-runner.mjs`), and browser Chrome E2E
     execution through the `moonwater-abi-v1` workbench adapter.
