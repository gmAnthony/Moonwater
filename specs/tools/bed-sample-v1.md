# Tool Contract: `moonwater.bed-sample` v0.1.0

- **Tool ID:** `moonwater.bed-sample`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-10)
- **Kind:** `transform`
- **Domain:** `intervals`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-bedio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in `crates/bed-sample` and `crates/bedio`
- **WebAssembly ABI:** `moonwater-abi-v1` (single input port, 0 host imports)
- **Scientific validation:** `not-provided`

## 1. Purpose

`moonwater.bed-sample` performs exact, deterministic, single-pass uniform
without-replacement reservoir sampling (**Algorithm R** with **SplitMix64** and
**Lemire's unbiased `u128` rejection method**) over plain-text BED3+ interval
streams in `O(min(N, sampleSize) * L_max)` memory, preserving all BED3+
columns verbatim.

Given an explicit `sampleSize` (`>= 0`) and an explicit unsigned 64-bit `seed`
(zero hidden defaults, zero ambient randomness, zero floating-point arithmetic),
every `k`-element subset of the `N` valid input records has exact equal
probability `1 / C(N, k)` (for `k = min(N, sampleSize)`). Output records can be
emitted either in their original input order (`order: "input"`) or in a
canonical deterministic Fisher-Yates permutation (`order: "shuffled"`).

### When to use
- Deterministically downsampling large BED3+ probe, peak, or target interval
  files in a single streaming pass with `O(sampleSize)` RAM (for example,
  reproducible train/validation splits, QC subsampling, or browser-sized
  fixtures).
- Preserving arbitrary BED4+ annotation columns (such as `name`, `score`,
  `strand`, call labels, or probe IDs) verbatim without reformatting.
- Deterministically shuffling an entire BED3+ file by setting
  `sampleSize >= N`, `whenFewer: "keep_all"`, and `order: "shuffled"`.
- Auditing or copying a clean, zero-dependency, `#![forbid(unsafe_code)]`
  reservoir sampler directly into a Rust pipeline (`crates/bed-sample/src/lib.rs`).

### When not to use
- On compressed inputs (`.gz`, BGZF, `.bz2`, `.xz`, `.zst`) directly without
  decompressing at the pipeline boundary first (for example via
  `moonwater.gzip-decompress` or `moonwater run --decompress gzip`).
  `moonwater-bedio` rejects compressed container magic bytes at offset 0 with
  exit code `2`.
- When weighted sampling, stratified per-chromosome sampling, or sampling with
  replacement is required.
- When cryptographic randomness is required (`SplitMix64` is a fast, exact,
  non-cryptographic PRNG).

## 2. Inputs and Outputs

### Input port
- **`intervals`**: `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text
    tab-separated BED3+ genomic intervals validated strictly by
    `moonwater-bedio`:
    - At least 3 tab-separated columns: `chrom` (non-empty printable ASCII
      `0x21..=0x7E`), `start` (unsigned base-10 `u64`), `end` (unsigned base-10
      `u64`) with strict 0-based half-open invariant `start < end`.
    - Blank lines (`\n`, `\r\n`) and UCSC comment/header lines (`#`, `track `,
      `track\t`, `browser `, `browser\t`) are skipped deterministically.
    - Compressed container signatures (gzip, bzip2, zstd, xz) at byte offset 0
      are rejected deterministically with exit code `2`.
    - All columns beyond column 3 (BED4, BED5, BED6, BED12, or arbitrary
      BED3+ extra columns) are retained verbatim in the sampled line bytes.

### Output port
- **`sampled`**: `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text BED3+
    stream containing the `min(N, sampleSize)` sampled records, each emitted
    with its exact validated input line bytes verbatim and normalized LF (`\n`)
    line terminator.
  - Strictly **fail-closed**: no bytes are written to stdout / the output buffer
    until the entire input stream has been consumed, validated, and checked
    against `whenFewer`. Any input, config, limit, or `insufficient_records`
    error emits 0 output bytes.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)

| Field | Type | Bounds / Values | Required in JSON | Default | Meaning |
| --- | --- | --- | --- | --- | --- |
| `sampleSize` | `integer` | `0..=u64::MAX` (`0..=1000000000` in browser/JSON schema) | **Yes** | `5` (catalog UI default) | Exact target number of BED records to sample without replacement (`>= 0`). |
| `seed` | `integer` | `0..=u64::MAX` (`0..=9007199254740991` in browser/JSON schema) | **Yes** | `42` (catalog UI default) | Explicit unsigned 64-bit `SplitMix64` PRNG seed (Constitution Article 4: zero ambient randomness or hidden seed default). |
| `order` | `enum` | `"input"`, `"shuffled"` | No | `"input"` | `"input"` emits surviving records in their original ascending input record order; `"shuffled"` applies a canonical deterministic Fisher-Yates shuffle to the surviving records. |
| `whenFewer` | `enum` | `"keep_all"`, `"reject"` | No | `"keep_all"` | Behavior when total valid input records `N < sampleSize`: `"keep_all"` emits all `N` records according to `order`; `"reject"` fails closed with exit code `2` (`insufficient_records`) and 0 output bytes. |

Validation rules (`parse_config`):
- `sampleSize` and `seed` MUST be explicitly present in JSON configuration.
  Omitting either field fails deterministically with `Error::InvalidConfig`
  (exit code `3`, WASM `STATUS_CONFIG = 3`).
- Optional fields (`order`, `whenFewer`) default to `"input"` and `"keep_all"`
  respectively when omitted, and are strictly enum-checked whenever present.
- Unknown keys, duplicate keys, wrong JSON types, negative or fractional
  numbers, leading zeros in JSON integers, `u64` overflow, non-object JSON,
  invalid UTF-8, or trailing bytes fail deterministically with
  `Error::InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — maximum single input line length forwarded to
  `moonwater-bedio` (default `1 MiB` native and browser WASM).
- `max_records: usize` — maximum total valid BED records read from the input
  stream forwarded to `moonwater-bedio` (default `50_000_000` native; `500_000`
  browser WASM).
- Exceeding either limit fails deterministically with exit code `4` (WASM
  `STATUS_LIMIT = 4`) and 0 output bytes.
- Memory safety: the reservoir is grown on demand as valid records arrive and
  never pre-allocates `sampleSize` slots blindly, so a large `sampleSize` on a
  small file never exhausts memory. Because `bedio` enforces `max_records`,
  reservoir length is strictly bounded by `min(sampleSize, max_records)`.

## 4. Exact Deterministic Algorithm

Zero floating-point operations are used anywhere in the algorithm.

### 4.1 PRNG (`SplitMix64`)

Identical bit-for-bit to `moonwater.redact` (`specs/tools/redact-v1.md` §4),
with all arithmetic wrapping modulo `2^64`:

```text
state_0 = seed

next_u64():
    state = (state + 0x9E3779B97F4A7C15) mod 2^64
    z = state
    z = ((z XOR (z >> 30)) * 0xBF58476D1CE4E5B9) mod 2^64
    z = ((z XOR (z >> 27)) * 0x94D049BB133111EB) mod 2^64
    return (z XOR (z >> 31)) mod 2^64
```

### 4.2 Unbiased Bounded Integer (`next_bounded`)

For any positive bound `bound: u64` (`1 <= bound <= 2^64 - 1`), `next_bounded`
returns an exact uniformly distributed integer in `0..bound` using **Lemire's
unbiased 128-bit multiply-high rejection method** (Daniel Lemire, *Fast Random
Integer Generation in an Interval*, ACM TOMACS 2019, Algorithm 5):

```text
next_bounded(bound):   // requires bound > 0
    x = next_u64()
    m = u128(x) * u128(bound)
    l = m mod 2^64
    if l < bound:
        t = ((2^64 - bound) mod 2^64) mod bound   // equivalent to bound.wrapping_neg() % bound
        while l < t:
            x = next_u64()
            m = u128(x) * u128(bound)
            l = m mod 2^64
    return floor(m / 2^64)                        // (m >> 64) as u64
```

Because `2^64 - t` is an exact multiple of `bound`, every integer in `0..bound`
has identical exact probability `1 / bound` with zero modulo bias.

### 4.3 Single-Pass Algorithm R Reservoir Sampling

Initialize `rng = SplitMix64(seed)`, `reservoir = []`, and `total_records = 0`.

For each valid BED3+ record yielded by `BedReader` with 0-based record index
`i = 0, 1, 2, ...` and raw validated line bytes `record_bytes` (excluding
trailing `\n` or `\r\n`):

1. If `sampleSize == 0`:
   - Do not modify `reservoir` and make 0 PRNG draws.
   - Continue consuming and validating all remaining records so malformed BED
     input and execution limits still fail closed.
2. Else if `i < sampleSize`:
   - Append `(i, record_bytes)` to `reservoir` (0 PRNG draws).
3. Else (`i >= sampleSize`):
   - Draw `j = rng.next_bounded(i + 1)`.
   - If `j < sampleSize`:
     - Replace `reservoir[j] = (i, record_bytes)`.
4. Increment `total_records = i + 1`.

### 4.4 EOF Check, Canonical Ordering, and Emission

After the input stream reaches clean EOF (`N = total_records`):

1. **Short-input policy (`whenFewer`):**
   - If `whenFewer == "reject"` and `N < sampleSize`:
     return `Error::InsufficientRecords { requested: sampleSize, available: N }`
     (exit code `2`, kind `"insufficient_records"`, 0 output bytes).
   - Note: when `sampleSize == 0` and `N == 0`, `0 < 0` is false, so sampling 0
     records from an empty BED succeeds and emits 0 bytes under both policies.
2. **Canonical input-order sort:**
   - Sort `reservoir` by original 0-based record index `i` ascending.
   - All stored indices `i` are strictly distinct, making this order unique and
     independent of reservoir slot placement.
3. **Optional Fisher-Yates shuffle (`order == "shuffled"`):**
   - Let `m = reservoir.len()`.
   - If `order == "shuffled"` and `m > 1`:
     for `idx` from `m - 1` down to `1` inclusive (using the same `rng`
     instance continued immediately after Algorithm R):
     ```text
     swap_idx = rng.next_bounded(idx + 1)
     swap(reservoir[idx], reservoir[swap_idx])
     ```
   - Sorting by original index `i` before Fisher-Yates guarantees that
     `"shuffled"` output is canonical and depends solely on the sampled subset's
     input order and the exact `SplitMix64` stream.
   - When `N <= sampleSize` and `whenFewer == "keep_all"`, 0 Algorithm R draws
     occur before Fisher-Yates, producing an exact uniform permutation of all
     `N` input records.
4. **Emission:**
   - For each `(_, record_bytes)` in `reservoir` in final order, write
     `record_bytes` followed by a single LF byte (`0x0A`, `\n`), then flush.

## 5. Complexity

- **Time:** `O(B + K log K)` where `B` is total input bytes and
  `K = min(N, sampleSize)` is the number of retained records (single pass over
  input plus sorting `K` reservoir entries and optional `O(K)` Fisher-Yates).
- **Space:** `O(K * L_max)` where `K = min(N, sampleSize)` and `L_max` is the
  maximum line length in bytes (`<= max_line_bytes`). When `sampleSize == 0`,
  space is `O(L_max)`.

## 6. Exit Codes and PHI-Safe Diagnostics

| Exit / ABI Status | Kind | Meaning |
| --- | --- | --- |
| `0` (`STATUS_OK`) | — | Success; sampled BED3+ stream written to stdout / output buffer. |
| `1` | `io_error` | Host I/O error (native CLI only). |
| `2` (`STATUS_INPUT`) | `insufficient_records`, `compressed_input`, `too_few_fields`, `invalid_chrom`, `invalid_start`, `invalid_end`, `empty_or_inverted_interval` | Invalid/compressed BED3+ input or `total_records < sampleSize` under `whenFewer: "reject"`. Always emits 0 output bytes. |
| `3` (`STATUS_CONFIG`) | `invalid_config` | Missing required `sampleSize`/`seed`, invalid enum/type, unknown/duplicate key, or invalid CLI flags. |
| `4` (`STATUS_LIMIT`) | `line_too_long`, `too_many_records` | Execution limit exceeded (`max_line_bytes` or `max_records`). |

**PHI-safe diagnostics (ADR-0010):** `Error::InsufficientRecords` reports only
numeric `requested` and `available` counts and never echoes contig names or
BED4+ annotation columns.

## 7. Validation Plan

- **Independent Python reference oracle (`validation/bed-sample/verify_reference.py`):**
  independently implements `SplitMix64`, Lemire's `u128` `next_bounded`,
  Algorithm R, input-order sorting, and Fisher-Yates shuffle in pure Python
  stdlib and verifies **byte-for-byte identity** across:
  1. Independent Python oracle
  2. Standalone `moonwater-bed-sample` CLI
  3. Unified `moonwater run moonwater.bed-sample` CLI
  4. Compiled WebAssembly `moonwater_bed_sample_wasm.wasm` (`moonwater-abi-v1`)
  across all catalog fixtures, randomized multi-seed trials (`order="input"` /
  `"shuffled"`, `sampleSize=0`, `whenFewer="keep_all"` / `"reject"`), and
  fail-closed error cases.
- **Unit & integration tests (`crates/bed-sample/tests/sample.rs`):** exact
  determinism, seed sensitivity, statistical uniformity sanity check across
  independent seeds, `sampleSize == 0` malformed-input rejection,
  `whenFewer == "keep_all"` vs `"reject"`, CRLF/UCSC header normalization,
  1-byte chunked reader invariance, and invalid config exit code `3`.
- **Cross-target verification:** native Rust tests, `wasm32-wasip1` WASI tests,
  `wasm32-unknown-unknown` release build (0 host imports), and catalog sealing
  check.
