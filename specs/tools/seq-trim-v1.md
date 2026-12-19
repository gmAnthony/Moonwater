# Tool Contract: `moonwater.seq-trim` v0.1.0

- **Tool ID:** `moonwater.seq-trim`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-09, Anthony Miller)
- **Kind:** `transform`
- **Domain:** `sequence`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/seq-trim`)

## 1. Purpose

Explicit, deterministic plain-text FASTQ trimmer with zero hidden heuristics,
100% closed-form integer arithmetic, fail-closed Phred validation, and
ADR-0006 deterministic `--threads <N>` parallelism. Performs fixed end
cropping, exact full and partial-suffix 3' adapter trimming, exact 3'/5'
threshold or Mott quality trimming, and minimum-length filtering in a single
declared stage order while emitting canonical four-line FASTQ that composes
directly with `moonwater.seq-qual`, `moonwater.seq-stats`,
`moonwater.seq-kmer`, `moonwater.seq-filter`, and `moonwater.seq-revcomp`.

### When to use
- Auditing or executing deterministic FASTQ trimming where every crop,
  adapter cut, quality threshold, Mott recurrence, tie-breaker, and length
  filter must be explicit and byte-for-byte reproducible across native,
  multi-threaded (`--threads N`), WASI, and browser WebAssembly targets.
- Composing FASTQ preprocessing ahead of `moonwater.seq-qual`,
  `moonwater.seq-stats`, `moonwater.seq-kmer`, `moonwater.seq-filter`, or
  `moonwater.seq-revcomp`.

### When not to use
- FASTA files (FASTA carries no per-base Phred quality strings).
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: decompress at the
  caller/pipeline boundary first (for example via `moonwater.gzip-decompress`
  or `moonwater run --decompress gzip`).
- Fuzzy/mismatch-tolerant or indel-tolerant adapter alignment, paired-end
  overlap consensus trimming, or poly-G/poly-X auto-detection (none of those
  heuristics are performed by `moonwater.seq-trim` v0.1.0).

## 2. Inputs and Outputs

### Input port
- **`reads`**: `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fastq`
  - Strict four-line unwrapped plain-text FASTQ parsed by `moonwater-seqio`
    (rejects FASTA, gzip/compressed magic bytes, truncated records, missing `+`
    separators, `seq.len() != qual.len()`, and non-graphic ASCII bytes outside
    `0x21..=0x7E`).

### Output port
- **`trimmed`**: `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fastq`
  - Canonical four-line unwrapped FASTQ (`@<header>\n<trimmed_seq>\n+\n<trimmed_qual>\n`)
    preserving original read order, verbatim headers, and original ASCII case
    of retained sequence bases, normalizing line breaks to LF (`\n`) and the
    separator line to bare `+`.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)

All scientific parameters are explicit; no environment variable, clock,
platform default, or auto-detected quality offset ever alters scientific
output.

| JSON Field | Rust Type | Domain | Default | Meaning |
| --- | --- | --- | --- | --- |
| `phredOffset` | `u8` | `33 \| 64` | **required** (manifest default: `33`) | Explicit Phred ASCII offset (`33`: ASCII `33..=126` → `Q 0..=93`; `64`: ASCII `64..=126` → `Q 0..=62`). Never auto-guessed; required in JSON and CLI. |
| `trimLeft` | `u64` | `0..=1_000_000_000` | `0` | Fixed number of bases to crop from the 5' end. |
| `trimRight` | `u64` | `0..=1_000_000_000` | `0` | Fixed number of bases to crop from the 3' end. |
| `polyGMinLen` | `Option<u64>` | `null` or `1..=1_000_000_000` | `null` | Additive (ADR-0017 Pillar 4, default-off): optional minimum 3' poly-G tail length for two-color chemistry dark-cycle trimming (Illumina NextSeq/NovaSeq, Element Aviti). |
| `polyGMaxMismatches` | `u64` | `0..=256` (`< polyGMinLen`, or `0` when `polyGMinLen` is `null`) | `0` | Additive (ADR-0017 Pillar 4): maximum non-`G` bases permitted inside a trimmed 3' poly-G tail (`0` = strictly contiguous `G` run). |
| `adapter3Prime` | `Option<String>` | `null` or `1..=256` ASCII `[ACGTUNacgtun]` (`1..=64` when `adapterMaxEdits > 0`) | `null` | Optional explicit 3' adapter sequence. Matched case-insensitively after normalizing to uppercase. `""` or any non-`A/C/G/T/U/N` character is rejected (`EXIT_CONFIG = 3`). |
| `adapterMinOverlap` | `u64` | `1..=256` | `5` | Minimum suffix-prefix overlap length when matching a partial 3' adapter prefix at the read's 3' end. |
| `adapterMaxEdits` | `u64` | `0..=63` (`< adapter3Prime.len()`, or `0` when `adapter3Prime` is `null`) | `0` | Additive (ADR-0017 Pillar 4, default `0` = exact `1.0.0` matching): maximum Levenshtein edit distance for pure-Rust `u64` Myers bit-vector 3' adapter matching (for adapters `<= 64` bp). |
| `qualityTrimMode` | `enum` | `"none"`, `"tail_threshold"`, `"mott"` | `"none"` | Quality trimming algorithm applied after adapter trimming. |
| `qualityThreshold` | `u8` | `0..=93` | `20` | Phred quality threshold `T` used by `"tail_threshold"` and `"mott"`. |
| `trim5PrimeQuality` | `bool` | `true \| false` | `false` | When `true` and `qualityTrimMode == "tail_threshold"`, also trims leading 5' bases with `Q < qualityThreshold`. Rejected (`EXIT_CONFIG = 3`) if `true` when `qualityTrimMode` is `"none"` or `"mott"`. |
| `minLength` | `u64` | `0..=1_000_000_000` | `1` | Minimum trimmed read length required to keep the read (`trimmed_len >= minLength`). `0` retains 0-bp reads. |

#### Configuration validation rules (`EXIT_CONFIG = 3`)
- `phredOffset` must be present in JSON (`parse_config`) and CLI
  (`--phred-offset`) and must equal `33` or `64`.
- `polyGMinLen`: `null` disables poly-G tail trimming; any integer must satisfy
  `1 <= polyGMinLen <= 1_000_000_000`.
- `polyGMaxMismatches`: must be `0` when `polyGMinLen` is `null`; when
  `polyGMinLen` is set, must satisfy `0 <= polyGMaxMismatches <= 256` and
  `polyGMaxMismatches < polyGMinLen`.
- `adapter3Prime`: `null` disables adapter trimming; any string must be
  non-empty (`1..=256` bytes) and contain only ASCII `A`, `C`, `G`, `T`, `U`,
  `N` (case-insensitive). Empty string `""` is rejected.
- `adapterMinOverlap` must satisfy `1 <= adapterMinOverlap <= 256`. (If
  `adapterMinOverlap >= adapter3Prime.len()`, full matches still trim in
  Stage 3a while shorter partial suffix overlaps in Stage 3b do not trigger.)
- `adapterMaxEdits`: must be `0` when `adapter3Prime` is `null`; when
  `adapterMaxEdits > 0`, must satisfy `adapter3Prime.len() <= 64`,
  `adapterMaxEdits <= 63`, and `adapterMaxEdits < adapter3Prime.len()`.
- `qualityThreshold` must satisfy `0 <= qualityThreshold <= 93`.
- `trim5PrimeQuality == true` is permitted **only** when
  `qualityTrimMode == "tail_threshold"` (fail-closed rejection for `"none"` and
  `"mott"`).
- `trimLeft`, `trimRight`, and `minLength` must satisfy `<= 1_000_000_000`.
- Unknown JSON keys, duplicate keys, wrong JSON types (including floats or
  negative integers), invalid UTF-8, or trailing bytes are rejected.

### Execution settings (`Limits` — never change scientific results)
- `max_record_bytes: usize` — maximum bytes held for a single FASTQ record by
  `moonwater-seqio` (default `1 GiB` native; `5 MiB` in browser WASM).
- `max_records: usize` — maximum number of FASTQ records processed before
  failing with `TooManyRecords` (`EXIT_LIMIT = 4`, default `50_000_000`).
- `threads: usize` — explicit worker thread count `>= 1` (default `1`
  single-threaded fast path; ADR-0006 Pattern 2 when `> 1` on native targets;
  ignored on `wasm32` where execution stays single-threaded). `threads == 0`
  fails with `InvalidConfig` (`EXIT_CONFIG = 3`).

## 4. Exact Per-Read Stage Order and Closed-Form Semantics

For each FASTQ record `(header, seq, qual)` at 0-based index `record_idx`:

### Stage 1: Fail-closed Phred validation (full original read)
Scan `qual` left-to-right (`position = 0..qual.len()`). Every byte `b` must
satisfy `phredOffset <= b <= 126`. The first byte violating this bound fails
immediately with `Error::InvalidQualityScore { phred_offset, byte, record, position }`
(`EXIT_INPUT = 2`, error kind `"invalid_quality_score"`), **even if that base
would have been removed by Stages 2–4**. Corrupt FASTQ encodings are never
silently hidden by trimming.

### Stage 1b: Optional inline UMI extraction (`umiLength`, `umiSkip`, `umiReadEnd`, `umiHeaderSeparator`)
Additive ADR-0019 Phase 2B feature, disabled by default (`umiLength == 0`) so all
`1.0.0` invocations remain bit-for-bit identical:
- `umiLength`: integer `0..=64` (default `0`).
- `umiSkip`: integer `0..=64` (default `0`); rejected with exit `3` if
  `umiSkip > 0 && umiLength == 0`.
- `umiReadEnd`: `"5prime"` (default) | `"3prime"`.
- `umiHeaderSeparator`: printable non-whitespace ASCII string of length `1..=8`
  (`0x21..=0x7E`, default `"_"`).

When `umiLength > 0`:
1. If `seq.len() < umiLength + umiSkip`, the read cannot supply a complete UMI
   plus spacer and is dropped (`records_dropped += 1`).
2. Otherwise:
   - For `"5prime"`, the extracted UMI slice is `seq[0..umiLength]` (exact
     original case) and the post-UMI body is `[umiLength + umiSkip, n)`.
   - For `"3prime"`, the extracted UMI slice is `seq[n - umiLength..n]` and the
     post-UMI body is `[0, n - umiLength - umiSkip)`.
3. If the read survives Stage 5 (`minLength`), `<umiHeaderSeparator><UMI>` is
   appended immediately to the read identifier (before the first ASCII space `' '`
   or tab `'\t'` in the header line, preserving any Casava/description suffix
   verbatim).

### Stage 2: Fixed end cropping (`trimLeft`, `trimRight`)
Applied to the post-UMI read body `[body_lo, body_hi)` of length `body_len = body_hi - body_lo`.
Let `left = min(trimLeft, body_len)`, `right = min(trimRight, body_len)`.
- If `left + right >= body_len`, the remaining slice is empty (`start = body_lo, end = body_lo`).
- Otherwise, `start = body_lo + left` and `end = body_hi - right`.

### Stage 2b: Two-color chemistry 3' poly-G tail trimming (`polyGMinLen`, `polyGMaxMismatches`)
If `polyGMinLen` is `Some(min_len)` and `end > start`:
Let `R = seq[start..end]` (length `len = end - start`). Scan `idx` from
`len - 1` down to `0` tracking `mismatches` (count of bytes with
`upper(R[k]) != b'G'` in `R[idx..len]`):
- Whenever `upper(R[idx]) == b'G'` and `(len - idx) >= min_len` (with
  `mismatches <= polyGMaxMismatches`), record `best_cut = idx`.
- Whenever `upper(R[idx]) != b'G'`, increment `mismatches`; if
  `mismatches > polyGMaxMismatches`, stop scanning.
- Cut to `end = start + best_cut`.

Running Stage 2b before Stage 3 strips dark-cycle `G` tails read past the 3'
adapter on short inserts (Illumina NextSeq/NovaSeq, Element Aviti), exposing
the true 3' adapter suffix. When `polyGMinLen` is `null` (default), Stage 2b is
a no-op.

### Stage 3: 3' adapter trimming (`adapter3Prime`, `adapterMinOverlap`, `adapterMaxEdits`)
If `adapter3Prime` is `Some(adapter)`: let `R = seq[start..end]` (length
`len = end - start`) and `A = uppercase(adapter)` (length `m >= 1`). Byte
comparisons normalize each byte of `R` with ASCII uppercase (`to_ascii_uppercase`),
while keeping original case in the emitted read:

#### When `adapterMaxEdits == 0` (exact `1.0.0` default):
1. **Leftmost full exact match:** If `len >= m`, find the smallest index
   `i in 0..=(len - m)` such that `upper(R[i..i+m]) == A[0..m]`. If found, cut
   the read to `R[0..i]` (`end = start + i`) and finish Stage 3.
2. **Longest exact 3' suffix-prefix overlap:** Otherwise, let
   `max_ov = min(len, m - 1)`. Scan `ov` from `max_ov` down to
   `adapterMinOverlap` inclusive. For the largest `ov` such that
   `upper(R[len - ov..len]) == A[0..ov]`, cut the read to `R[0..len - ov]`
   (`end = start + len - ov`) and finish Stage 3.
3. Otherwise, leave `start` and `end` unchanged.

#### When `1 <= adapterMaxEdits < m <= 64` (pure-Rust Myers `u64` bit-vector matching):
Let `D(i, j) = min_{0 <= s <= j} Levenshtein(A[0..i], upper(R[s..j]))` be the
exact semi-global unit-cost Levenshtein edit distance (`D(0, j) = 0`, `D(i, 0) = i`):
1. **Stage 3a (Minimum-edit full adapter match):** Across all `end_pos in 1..=len`,
   find the minimum `d = D(m, end_pos) <= adapterMaxEdits`, breaking ties by
   leftmost `end_pos`. If found, find the largest `L in 1..=min(end_pos, m + d)`
   (leftmost start `cut = end_pos - L`) such that exact global
   `Levenshtein(A[0..m], upper(R[cut..end_pos])) == d`, cut to `end = start + cut`,
   and finish Stage 3.
2. **Stage 3b (Partial 3' suffix-prefix overlap with proportional integer edit cap):**
   Otherwise, if `len >= adapterMinOverlap` and `adapterMinOverlap < m`, scan
   adapter prefix length `p` from `m - 1` down to `adapterMinOverlap` inclusive.
   Let `budget = floor(adapterMaxEdits * p / m)` (exact integer division). For
   the largest `p` such that `d = D(p, len) <= budget` and the largest
   `L in 1..=min(len, p + d)` achieving exact global
   `Levenshtein(A[0..p], upper(R[len - L..len])) == d` satisfies
   `L >= adapterMinOverlap`, cut to `end = start + len - L` and finish Stage 3.
3. Otherwise, leave `start` and `end` unchanged.

### Stage 4: Quality trimming (`qualityTrimMode`)
Let `Q = qual[start..end]` (length `len = end - start`), decoded as exact
integers `q[k] = Q[k] - phredOffset` (`0..=93`), with threshold
`T = qualityThreshold`.

- **`"none"`**: no-op.
- **`"tail_threshold"`**:
  1. While `end > start` and `(qual[end - 1] - phredOffset) < T`, decrement `end -= 1`.
  2. If `trim5PrimeQuality == true`: while `start < end` and
     `(qual[start] - phredOffset) < T`, increment `start += 1`.
- **`"mott"`** (Cutadapt full right-to-left global argmax 3' Mott algorithm in exact `i64`):
  ```text
  running = 0i64
  max_sum = 0i64
  cut_len = len
  for i in (0..len).rev():
      running += (T as i64) - (q[i] as i64)
      if running > max_sum:        # strict `>` tie-break: keeps rightmost cut (longer read)
          max_sum = running
          cut_len = i
  end = start + cut_len
  ```
  **Tie-breaking and comparison to BWA:**
  - Strict `running > max_sum` ensures that a base with `q[i] == T` directly
    preceding a low-quality tail is retained rather than trimmed away, and
    ties between equal-sum suffix cuts keep the rightmost cut (longest read).
  - Unlike BWA's `bwa_trim_read` early-stop variant (which stops scanning when
    `running < 0` and can therefore be trapped by a single high-quality base at
    the extreme 3' tip), this full right-to-left global argmax recurrence
    (matching cutadapt's 3' Mott algorithm) evaluates all suffix cuts across
    the read and finds the true maximum-deficit 3' suffix.

### Stage 5: Minimum length filter (`minLength`)
Let `trimmed_len = (end - start) as u64`.
- If `trimmed_len >= minLength`: emit
  `@<header>\n<seq[start..end]>\n+\n<qual[start..end]>\n`.
- Otherwise: drop the read.

## 5. Errors and Exit Codes

| Exit Code | Error Kind | Trigger |
| --- | --- | --- |
| `0` | — | Success |
| `1` | `io_error` | Underlying reader/writer I/O error |
| `2` | `invalid_quality_score` | Any quality byte `< phredOffset` or `> 126` (reports 0-based `record`, `position`, offending byte, `phredOffset`) |
| `2` | `compressed_input`, `missing_header`, `length_mismatch`, `truncated_record`, `missing_separator`, `separator_mismatch`, `invalid_sequence_byte`, `invalid_quality_byte`, ... | Strict `moonwater-seqio` FASTQ parse error |
| `3` | `invalid_config` | Missing/invalid `phredOffset`, empty/non-nucleotide `adapter3Prime`, invalid `adapterMinOverlap`, `qualityThreshold > 93`, `trim5PrimeQuality: true` outside `"tail_threshold"`, unknown/duplicate JSON keys, or `threads == 0` |
| `4` | `record_too_large`, `too_many_records` | Execution limit `max_record_bytes` or `max_records` exceeded |

## 6. Complexity and Determinism Guarantees

- **Time complexity:**
  - Without `adapter3Prime`: `O(B)` where `B` = total input bytes.
  - With `adapter3Prime` of length `M <= 256`: `O(B * M)` worst-case exact scan
    (linear in `B` for fixed adapter length `M`).
- **Space (RAM) complexity:**
  - Single-threaded (`threads == 1`): `O(L_max)` where `L_max` = largest single
    FASTQ record in bytes (`O(1)` records in memory using one reused
    `FastqRecord` buffer bounded by `max_record_bytes`).
  - Multi-threaded (`threads > 1`, native only): `O(threads * batch_bytes + L_max)`
    with strict bounded in-flight budget `in_flight + reorder_buf.len() <= 2 * threads`
    (ADR-0006 Pattern 2; deadlock-free bounded reorder buffer).
- **Multi-thread determinism (ADR-0006):**
  - Output bytes and `TrimReport` counts are **bit-for-bit identical** across
    `threads = 1, 2, 4, 8, ...` and across arbitrary reader chunk boundaries
    (including 1-byte `BufReader`), native targets, `wasm32-wasip1`, and
    browser WASM.
  - Error precedence is **identical** across `threads = 1` and `threads > 1`:
    the lowest-index failing record wins (`InvalidQualityScore` at record `i`
    beats `InvalidQualityScore`, `SeqIoError`, or `TooManyRecords` at any
    record `j > i`).
- **Comparison policy:** `policy.exact.raw-bytes`.

## 7. Reference Oracle and Validation Plan

1. Hand-derived unit & integration tests (`crates/seq-trim/tests/trim.rs`)
   covering every stage independently and in combination: Phred+33 and
   Phred+64 validation, fixed `trimLeft`/`trimRight` (including over-trimming
   to empty), full & partial 3' adapter matching (case-insensitive, leftmost
   full match beating longer/later matches, longest suffix-prefix overlap,
   `adapterMinOverlap` boundary), `tail_threshold` (3' only and 5'+3'),
   `mott` (including single high-Q base at 3' tip, `Q == threshold` tie
   retention, full-read low-Q trim), `minLength` (`0` and `> 0`), 1-byte
   `BufReader` chunk invariance, `max_records` limits, and bit-for-bit
   `1T == 2T == 4T == 8T` equivalence including error precedence.
2. Independent pure-Python reference oracle
   (`validation/seq-trim/verify_reference.py`) cross-checking standalone
   `moonwater-seq-trim`, `moonwater run moonwater.seq-trim`, and multi-thread
   `--threads 1` vs `--threads 4` byte-for-byte.
3. End-to-end browser WASM execution in Chromium (`web/e2e/seq-trim.spec.ts`)
   exercising Mott + adapter trimming and invalid Phred score rejection.
