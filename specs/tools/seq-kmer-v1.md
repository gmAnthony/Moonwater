# Tool Contract: `moonwater.seq-kmer` v0.1.0

- **Tool ID:** `moonwater.seq-kmer`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-08, Anthony Miller)
- **Kind:** `reducer`
- **Domain:** `sequence`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/seq-kmer`)

## 1. Purpose

Count exact 2-bit-packed DNA or RNA $k$-mers ($k \in [1, 31]$) over plain-text
FASTA or FASTQ streams with explicit canonicalization (`canonical: true | false`),
explicit ambiguous-base handling (`ambiguousBasePolicy: "skip" | "reject"`),
and explicit minimum-count filtering (`minCount`), emitting deterministic
lexicographically sorted canonical JSON.

### When to use
- Computing exact canonical or strand-specific $k$-mer frequency tables over
  DNA or RNA contigs/reads up to $k = 31$ without approximate sketching or
  probabilistic Bloom-filter false positives.
- Composing with `moonwater.seq-filter` and `moonwater.seq-revcomp` via the
  shared `semantic.sequence.plain-text-fasta-or-fastq` contract.

### When not to use
- $k > 31$ (2-bit packed keys fit strictly in 62 bits of a `u64` for $k \le 31$).
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: inspect with
  `moonwater.seq-detect` and decompress at the caller/pipeline boundary first.
- Out-of-core disk-backed counting of billions of distinct $k$-mers exceeding
  available RAM (use `max_distinct_kmers` to cap in-memory hash table growth).

## 2. Inputs and Outputs

### Input port
- **`sequences`**: `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fasta-or-fastq`

### Output port
- **`kmers`**: `moonwater.seq-kmer.counts` v1
  - Semantic contract: `semantic.sequence.exact-kmer-counts-v1`
  - Exact canonical JSON object (UTF-8, keys sorted lexicographically, no
    insignificant whitespace, `kmers` array sorted strictly ascending
    lexicographically by uppercase `kmer`):

```json
{"alphabet":"dna","canonical":true,"distinctKmers":3,"emittedKmers":3,"k":3,"kmers":[{"count":2,"kmer":"AAA"},{"count":1,"kmer":"ACG"},{"count":1,"kmer":"CGT"}],"minCount":1,"recordCount":2,"skippedBases":1,"totalKmers":4}
```

#### Output fields
| Field | Type | Domain | Meaning |
| --- | --- | --- | --- |
| `alphabet` | `string` | `"dna"`, `"rna"` | Echo of the configured 4-base alphabet. |
| `canonical` | `boolean` | `true`, `false` | Echo of the configured canonicalization setting. |
| `distinctKmers` | `integer` (`u64`) | `>= 0` | Total unique valid $k$-mers observed across the stream (before `minCount` filtering). |
| `emittedKmers` | `integer` (`u64`) | `>= 0` | Number of entries emitted in `kmers` (unique $k$-mers with `count >= minCount`). |
| `k` | `integer` (`u64`) | `1..=31` | Echo of configured $k$-mer length. |
| `kmers` | `array<{count,kmer}>` | sorted asc by `kmer` | Uppercase $k$-mer strings and exact counts for all distinct $k$-mers with `count >= minCount`. |
| `minCount` | `integer` (`u64`) | `>= 1` | Echo of configured inclusive minimum count threshold. |
| `recordCount` | `integer` (`u64`) | `>= 0` | Total FASTA/FASTQ records read. |
| `skippedBases` | `integer` (`u64`) | `>= 0` | Number of sequence bytes outside the 4-base alphabet skipped under `ambiguousBasePolicy == "skip"` (always `0` under `"reject"`). |
| `totalKmers` | `integer` (`u64`) | `>= 0` | Total valid $k$-mer occurrences counted across all records (before `minCount` filtering). |

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Bounds / Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `format` | `enum` | `"fasta"`, `"fastq"` | `"fasta"` | Explicit input format (never auto-guessed). |
| `alphabet` | `enum` | `"dna"`, `"rna"` | `"dna"` | Explicit 4-base alphabet (`dna`: `A/C/G/T`, case-insensitive; `rna`: `A/C/G/U`, case-insensitive). |
| `k` | `integer` | `1..=31` | `21` | Exact $k$-mer length. |
| `canonical` | `boolean` | `true`, `false` | `true` | Collapse each $k$-mer with its reverse-complement, choosing the lexicographically smaller sequence (`min(fwd, rc)`). |
| `ambiguousBasePolicy` | `enum` | `"skip"`, `"reject"` | `"skip"` | Policy for bytes outside the 4-base alphabet (e.g. `N`, IUPAC ambiguity codes, `U` in DNA, `T` in RNA, gaps). `"skip"` breaks sliding windows across ambiguous bases (matching Jellyfish/KMC); `"reject"` fails with `InvalidBase` (exit code `2`). |
| `minCount` | `integer` | `1..=1_000_000_000` | `1` | Inclusive minimum occurrence count required to include a $k$-mer in `kmers`. |

Validation rules:
- `k == 0` or `k > 31` is rejected as `InvalidConfig`.
- `minCount == 0` or `minCount > 1_000_000_000` is rejected as `InvalidConfig`.
- Missing required fields, unknown keys, duplicate keys, wrong JSON types, or
  trailing bytes are rejected as `InvalidConfig` (exit code `3`).

### Execution settings (`Limits` — never change scientific results)
- `max_record_bytes: usize` — forwarded to `moonwater-seqio::ReaderLimits`
  (default `1 GiB` native; `5 MiB` in browser WASM).
- `max_distinct_kmers: usize` — maximum distinct $k$-mer keys held in the
  in-memory hash map (default `10_000_000` native; `500_000` in browser WASM).
  Exceeding this cap fails cleanly with `TooManyDistinctKmers` (exit code `4`)
  rather than silently dropping $k$-mers.

## 4. Exact 2-Bit Rolling Encoding & Complexity

Bases are mapped case-insensitively via a compile-time 256-entry lookup table:
- DNA: `A`/`a` → `0` (`00`), `C`/`c` → `1` (`01`), `G`/`g` → `2` (`10`), `T`/`t` → `3` (`11`).
- RNA: `A`/`a` → `0` (`00`), `C`/`c` → `1` (`01`), `G`/`g` → `2` (`10`), `U`/`u` → `3` (`11`).
- Every other byte maps to sentinel `0xFF`.

Because `0 < 1 < 2 < 3` matches ASCII order `'A' < 'C' < 'G' < 'T'/'U'`, numeric
`u64` ordering of packed $k$-mers equals exact lexicographical ASCII ordering,
and the 2-bit complement of any base `b` is `b ^ 3`.

For each record (window state resets at every record boundary):
1. Initialize `fwd = 0`, `rc = 0`, `valid_run = 0`, `mask = (1u64 << (2 * k)) - 1`,
   `rc_shift = 2 * (k - 1)`.
2. For each byte `b` at 0-based `position`:
   - If `code == 0xFF`:
     - Under `"skip"`: reset `fwd = 0; rc = 0; valid_run = 0; skipped_bases += 1`.
     - Under `"reject"`: abort with `InvalidBase { alphabet, byte: b, record, position }`.
   - Else:
     - `fwd = ((fwd << 2) | u64::from(code)) & mask`
     - `rc = (rc >> 2) | (u64::from(code ^ 3) << rc_shift)`
     - `valid_run += 1`
     - If `valid_run >= k`:
       - `key = if canonical { fwd.min(rc) } else { fwd }`
       - Increment `counts[key]` (enforcing `max_distinct_kmers` before inserting
         a new key, and checked `u64` addition on `total_kmers`).
3. At EOF, collect entries with `count >= minCount`, sort strictly ascending by
   packed `u64` key (exact lexicographical order), and decode each key to
   uppercase ASCII (`A/C/G/T` or `A/C/G/U`).

### Complexity and invariance
- **Time complexity:** `O(B + U log U)` where `B` = total input bytes and `U` =
  distinct valid $k$-mers observed (rolling 2-bit updates run in $O(1)$ per
  base; final sort is $O(U \log U)$).
- **Space (RAM) complexity:** `O(L_max + U)` where `L_max` = largest single
  record in bytes and `U` = distinct valid $k$-mers observed ($\le \min(\text{totalKmers}, 4^k)$,
  bounded by `max_distinct_kmers`). Analytical scaling contract; not a measured
  benchmark.
- **Invariance:** Exact byte-for-byte identical canonical JSON across chunk
  sizes (including 1-byte `BufReader`), record order, native targets,
  `wasm32-wasip1`, and browser WASM. Under `canonical: true`, reverse-complementing
  an entire DNA/RNA file with `moonwater.seq-revcomp` yields the **exact same**
  canonical $k$-mer table!
- **Comparison policy:** `policy.exact.canonical-json`.

## 5. Reference Oracle and Validation Plan

1. Hand-derived exact DNA & RNA FASTA/FASTQ cases covering `k = 1`, `k = 3`,
   `k = 31` (maximum width), `canonical: true` vs `false`, `ambiguousBasePolicy: "skip"`
   vs `"reject"`, `minCount > 1`, empty input, records shorter than `k`, mixed
   case, and `max_distinct_kmers` limit enforcement.
2. Randomized property/invariant tests:
   - Exact equivalence between 2-bit rolling counter and naive string slicing.
   - Canonical reverse-complement invariance: `seq-kmer(canonical=true, x) == seq-kmer(canonical=true, seq-revcomp(x))` across 100 randomized DNA/RNA inputs!
   - Record-order invariance and 1-byte `BufReader` chunk invariance.
3. Independent Python reference verifier (`validation/seq-kmer/verify_reference.py`)
   checking standalone `moonwater-seq-kmer` and the composed 2-step recipe
   (`recipes/filter-and-kmer.json`).
