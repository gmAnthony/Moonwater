# Tool Contract: `moonwater.seq-qual` v0.1.0

- **Tool ID:** `moonwater.seq-qual`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-08, Anthony Miller)
- **Kind:** `reducer`
- **Domain:** `sequence`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/seq-qual`)

## 1. Purpose

Stream-compute exact Phred quality summary statistics over plain-text FASTQ
reads using an explicit ASCII quality encoding (`phred33` or `phred64`),
emitting exact integer totals (`sumQ`, `q20Bases`, `q30Bases`, `minQ`, `maxQ`,
`medianQ`, and sparse `qHistogram`) in $O(1)$ auxiliary memory beyond the
single reused record buffer.

### When to use
- Auditing per-base Phred quality distributions, exact Q20/Q30 base counts,
  exact `sumQ` (for drift-free downstream `meanQ = sumQ / totalBases`), and
  exact discrete `medianQ` over plain-text FASTQ streams.
- Verifying that every quality byte in a FASTQ stream falls within the declared
  Phred encoding range (`phred33` or `phred64`).

### When not to use
- FASTA files (FASTA carries no quality scores).
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: inspect with
  `moonwater.seq-detect` and decompress at the caller/pipeline boundary first.
- Quality trimming or read-level quality filtering (transforms belong in a
  dedicated trimming/filtering tool, keeping reducers and transforms distinct).

## 2. Inputs and Outputs

### Input port
- **`reads`**: `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fastq`

### Output port
- **`qual`**: `moonwater.seq-qual.summary` v1
  - Semantic contract: `semantic.sequence.exact-quality-summary-v1`
  - Exact canonical JSON object (UTF-8, keys sorted lexicographically, no
    insignificant whitespace, no floating-point numbers):

```json
{"emptyRecordCount":0,"encoding":"phred33","maxQ":40,"medianQ":35,"minQ":10,"q20Bases":9,"q30Bases":7,"qHistogram":[{"count":1,"q":10},{"count":2,"q":25},{"count":7,"q":40}],"recordCount":2,"sumQ":340,"totalBases":10}
```

#### Output fields
| Field | Type | Domain | Meaning |
| --- | --- | --- | --- |
| `emptyRecordCount` | `integer` (`u64`) | `>= 0` | Number of FASTQ records with `0` quality bases. |
| `encoding` | `string` | `"phred33"`, `"phred64"` | Echo of the configured Phred encoding. |
| `maxQ` | `integer \| null` | `0..=93` or `null` | Highest observed Phred score; `null` when `totalBases == 0`. |
| `medianQ` | `integer \| null` | `0..=93` or `null` | Exact discrete lower median: smallest integer `q` such that `2 * sum_{i <= q} count[i] >= totalBases`; `null` when `totalBases == 0`. |
| `minQ` | `integer \| null` | `0..=93` or `null` | Lowest observed Phred score; `null` when `totalBases == 0`. |
| `q20Bases` | `integer` (`u64`) | `>= 0` | Exact count of bases with `Q >= 20` ($\le 1\%$ nominal base-call error). |
| `q30Bases` | `integer` (`u64`) | `>= 0` | Exact count of bases with `Q >= 30` ($\le 0.1\%$ nominal base-call error). |
| `qHistogram` | `array<{count,q}>` | sorted asc by `q` | Sparse exact histogram containing one `{"count": N, "q": Q}` entry per Phred score `Q` with `N > 0`. |
| `recordCount` | `integer` (`u64`) | `>= 0` | Total FASTQ records parsed. |
| `sumQ` | `integer` (`u64`) | `>= 0` | Exact sum of all decoded Phred scores ($\sum_q q \cdot \text{count}[q]$), enabling exact `meanQ = sumQ / totalBases` without intermediate rounding. |
| `totalBases` | `integer` (`u64`) | `>= 0` | Total quality bases tallied across all records. |

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `encoding` | `enum` | `"phred33"`, `"phred64"` | `"phred33"` | Explicit Phred ASCII offset (`phred33`: ASCII 33..=126 → Q 0..=93; `phred64`: ASCII 64..=126 → Q 0..=62). Never auto-guessed. |

Validation rules:
- Missing `encoding`, unknown keys, duplicate keys, unsupported encoding
  values, non-object JSON, invalid UTF-8, or trailing bytes are rejected as
  `InvalidConfig` (exit code `3`).

### Execution settings (`Limits` — never change scientific results)
- `max_record_bytes: usize` — forwarded to `moonwater-seqio::ReaderLimits`
  (default `1 GiB` native; `5 MiB` in browser WASM).

## 4. Exact Quality Decoding & Streaming Complexity

For each FASTQ record read in input order via `moonwater-seqio::FastqReader`:
1. `moonwater-seqio` validates four-line unwrapped FASTQ structure, exact
   `seq.len() == qual.len()`, and graphic ASCII (`0x21..=0x7E`) in sequence and
   quality lines.
2. Check `total_bases.checked_add(qual.len() as u64)` (failing with
   `LengthOverflow` on `u64` overflow).
3. Under `encoding`:
   - `phred33`: valid quality bytes are `33..=126` (`'!'..='~'`), decoded as
     `q = byte - 33` (`0..=93`).
   - `phred64`: valid quality bytes are `64..=126` (`'@'..='~'`), decoded as
     `q = byte - 64` (`0..=62`). Any byte `< 64` fails immediately with
     `InvalidQualityScore` (exit code `2`), reporting the 0-based `record`,
     0-based `position`, offending byte, and `encoding`.
4. Tally each quality byte into a fixed `[u64; 256]` stack histogram (branchless
   inner loop).
5. At EOF, derive `minQ`, `maxQ`, `medianQ`, `sumQ` (with checked `u64`
   arithmetic), `q20Bases`, `q30Bases`, and sorted `qHistogram` directly from
   the histogram in $O(1)$ time.

### Complexity and invariance
- **Time complexity:** `O(B)` where `B` = total input bytes (single streaming
  pass with a branchless 256-entry byte histogram; final summary derivation is
  $O(1)$ over at most 94 bins).
- **Space (RAM) complexity:** `O(L_max)` where `L_max` = largest single FASTQ
  record in bytes (`O(1)` records in memory using one reused record buffer
  bounded by `max_record_bytes` plus a fixed 2 KiB stack histogram). Analytical
  scaling contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte identical canonical JSON across chunk
  sizes (including 1-byte `BufReader`), native targets, `wasm32-wasip1`, and
  browser WASM.
- **Comparison policy:** `policy.exact.canonical-json`.

## 5. Reference Oracle and Validation Plan

1. Hand-derived exact `phred33` and `phred64` cases covering empty input,
   all-empty FASTQ records, exact boundary scores (`Q=0`, `Q=19`, `Q=20`,
   `Q=29`, `Q=30`, `Q=62`, `Q=93`), even and odd total-base lower-median
   boundaries, `@`-leading quality lines, CRLF line endings, and rejection of
   `phred33` bytes (`< 64`) when `encoding == "phred64"`.
2. Randomized property/invariant tests: `sum(qHistogram.count) == totalBases`,
   `q30Bases <= q20Bases <= totalBases`, `minQ <= medianQ <= maxQ`, record-order
   invariance, and 1-byte `BufReader` chunk invariance.
3. Independent Python reference verifier (`validation/seq-qual/verify_reference.py`)
   cross-checking all fixtures and edge cases byte-for-byte against
   `moonwater-seq-qual` and `moonwater run`.
