# Tool Contract: `moonwater.fastq-pair-check` v0.1.0

- **Tool ID:** `moonwater.fastq-pair-check`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-09, Anthony Miller)
- **Kind:** `reducer`
- **Domain:** `sequence`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/fastq-pair-check`)
- **WASM ABI:** `moonwater-abi-v2` (`specs/types/moonwater-abi-v2.md`)

## 1. Purpose

Audit a pair of plain-text four-line FASTQ read streams (`r1` and `r2`) in
single-pass lockstep to verify that Read 1 and Read 2 records are synchronized
by read identifier and record count before downstream alignment, quantification,
or variant calling.

### When to use
- Running a streaming `O(L_max)`-RAM pre-flight synchronization check on paired-end
  Illumina or SRA plain-text FASTQ streams (`r1` and `r2`) to catch truncated
  files, dropped reads, swapped R1/R2 inputs, or out-of-order read pairs.
- Producing an exact machine-readable audit report (`mismatchPolicy = "report"`,
  default) summarizing exact record/base counts, matched pairs, total mismatch
  count, and the first divergence location.
- Gating a pipeline with fail-fast rejection (`mismatchPolicy = "reject"`) that
  exits immediately with exit code `2` (`pair_mismatch`) at the first
  desynchronized record without reading the remainder of either file.
- Copying `crates/fastq-pair-check/src/lib.rs` directly into a Rust project as a
  zero-external-dependency, `#![forbid(unsafe_code)]` microtool.

### When not to use
- Compressed inputs (`.fastq.gz`, BGZF, `.bz2`, `.xz`, `.zst`) directly:
  decompress at the caller/pipeline boundary first (for example via
  `moonwater.gzip-decompress`); `moonwater-seqio` rejects compressed signatures
  at byte offset 0 with `CompressedInput`.
- FASTA files or interleaved single-file paired-end FASTQ: `fastq-pair-check`
  v0.1.0 strictly validates two separate four-line unwrapped FASTQ streams
  (`r1` and `r2`).
- Re-sorting or repairing out-of-order FASTQ pairs: `fastq-pair-check` is a
  constant-buffer streaming auditor, never an in-memory pair repairer.

## 2. Inputs and Outputs

### Input ports
Canonical `moonwater-abi-v2` ascending UTF-8 port order: `"r1"`, `"r2"`.

- **`r1`** (required): `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fasta-or-fastq` — plain-text
    four-line unwrapped FASTQ Read 1 stream parsed strictly via
    `moonwater_seqio::FastqReader`.
  - Compressed signatures at byte 0, non-FASTQ headers (including FASTA `>`),
    truncated records, missing/mismatched `+` lines, non-graphic sequence/quality
    bytes, and sequence/quality length mismatches are rejected.
  - Primary read ID token (header bytes before the first ASCII space `0x20` or
    tab `0x09`) must be non-empty valid UTF-8; empty or non-UTF-8 read IDs are
    rejected with `Error::InvalidReadId` (exit code `2`, kind `"invalid_read_id"`).
- **`r2`** (required): `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fasta-or-fastq` — plain-text
    four-line unwrapped FASTQ Read 2 stream parsed strictly via
    `moonwater_seqio::FastqReader`, with the same validation rules as `r1`.

### Output port
- **`report`** (required): `moonwater.fastq-pair-check.report` v1
  - Semantic contract: `semantic.sequence.exact-pair-audit-v1`
  - Comparison policy: `policy.exact.canonical-json`
  - Exact canonical UTF-8 JSON object with lexicographically sorted keys, exact
    unsigned integers, exact booleans, JSON-escaped strings, explicit `null`,
    zero floating-point values, and no trailing newline in the library/WASM
    canonical representation (CLI appends `\n` on stdout):

```json
{"firstMismatch":null,"idMatching":"illumina","matchedPairs":3,"mismatchCount":0,"mismatchPolicy":"report","r1Bases":15,"r1Records":3,"r2Bases":15,"r2Records":3,"synchronized":true}
```

When `firstMismatch` is non-null:

```json
{"kind":"id_mismatch","r1Id":"read_2","r2Id":"read_3","record":1}
```

| Top-level field | Type | Meaning |
| --- | --- | --- |
| `firstMismatch` | `object \| null` | First mismatch encountered in lockstep order (`null` iff `synchronized == true`). |
| `idMatching` | `string` | Resolved `idMatching` configuration (`"illumina"` or `"exact"`). |
| `matchedPairs` | `uint64` | Number of paired record indices `i < min(r1Records, r2Records)` whose read IDs matched under `idMatching`. |
| `mismatchCount` | `uint64` | Total number of mismatched pair indices plus unpaired trailing records (`|r1Records - r2Records|`). |
| `mismatchPolicy` | `string` | Resolved `mismatchPolicy` configuration (`"report"` or `"reject"`). |
| `r1Bases` | `uint64` | Exact total sequence bytes across all records read from `r1`. |
| `r1Records` | `uint64` | Exact total FASTQ records read from `r1`. |
| `r2Bases` | `uint64` | Exact total sequence bytes across all records read from `r2`. |
| `r2Records` | `uint64` | Exact total FASTQ records read from `r2`. |
| `synchronized` | `boolean` | `true` iff `mismatchCount == 0` (equivalently `mismatchCount == 0 && r1Records == r2Records`). |

| `firstMismatch` field | Type | Meaning |
| --- | --- | --- |
| `kind` | `string` | One of `"id_mismatch"`, `"invalid_mate_suffix"`, `"r1_extra_records"`, or `"r2_extra_records"`. |
| `r1Id` | `string \| null` | Primary read ID token from `r1` at `record`, or `null` when `r1` reached EOF early (`"r2_extra_records"`). |
| `r2Id` | `string \| null` | Primary read ID token from `r2` at `record`, or `null` when `r2` reached EOF early (`"r1_extra_records"`). |
| `record` | `uint64` | 0-based lockstep record index where the first mismatch occurred. |

### Exact conservation laws
For every successful `PairAuditReport`:

1. `matchedPairs + mismatchCount == max(r1Records, r2Records)`
2. `synchronized == (mismatchCount == 0)`
3. `firstMismatch.is_none() == synchronized`
4. Under `mismatchPolicy == "reject"`, any `Ok(report)` guarantees
   `synchronized == true`, `mismatchCount == 0`, `firstMismatch == null`, and
   `matchedPairs == r1Records == r2Records`.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `idMatching` | `enum` (`string`) | `"illumina" \| "exact"` | `"illumina"` | Rule for extracting and comparing primary read IDs between `r1` and `r2`. |
| `mismatchPolicy` | `enum` (`string`) | `"report" \| "reject"` | `"report"` | Whether mismatches are accumulated into a full-stream audit JSON report (`"report"`) or fail fast at the first mismatch (`"reject"`). |

Validation rules:
- Must be a valid UTF-8 JSON object containing both `"idMatching"` and
  `"mismatchPolicy"` with exact allowed string values.
- Missing keys, unknown keys, duplicate keys, non-string values, unknown enum
  values, non-object JSON, invalid UTF-8, or trailing bytes are rejected as
  `Error::InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_record_bytes: usize` — forwarded to `moonwater_seqio::ReaderLimits` for
  both `r1` and `r2` (default `1 GiB` native, `5 MiB` browser WASM).
- `max_records: usize` — maximum FASTQ records allowed per stream (`r1` and `r2`
  enforced independently; default `50_000_000` native, `500_000` browser WASM).
- Exceeding either limit returns a structured limit error (exit code `4`, WASM
  `STATUS_LIMIT = 4`) rather than silently truncating or OOMing.

## 4. Exact Read ID Matching and Lockstep Semantics

### Primary read ID extraction
For each FASTQ record, the primary read ID token is `record.id()`: the prefix of
the `@` header line before the first ASCII space (`0x20`) or tab (`0x09`), or the
entire header if neither occurs.
- If the token is empty (`""`) or not valid UTF-8, auditing fails immediately
  with `Error::InvalidReadId { port, record, reason }` (exit code `2`, WASM
  `STATUS_INPUT = 2`, kind `"invalid_read_id"`).

### Matching rules
- **`idMatching = "exact"`**:
  - The pair at index `record` matches iff `r1_token == r2_token` byte-for-byte.
  - Otherwise it is recorded as `MismatchKind::IdMismatch` (`"id_mismatch"`).
- **`idMatching = "illumina"`**:
  1. If `r1_token` ends with `"/2"` or equals `"/1"` (no base ID before `"/1"`),
     the pair fails with `MismatchKind::InvalidMateSuffix`
     (`"invalid_mate_suffix"`).
  2. If `r2_token` ends with `"/1"` or equals `"/2"` (no base ID before `"/2"`),
     the pair fails with `MismatchKind::InvalidMateSuffix`
     (`"invalid_mate_suffix"`).
  3. Otherwise strip an optional trailing `"/1"` from `r1_token` (yielding
     non-empty `r1_base`) and an optional trailing `"/2"` from `r2_token`
     (yielding non-empty `r2_base`).
  4. The pair matches iff `r1_base == r2_base` byte-for-byte; otherwise it fails
     with `MismatchKind::IdMismatch` (`"id_mismatch"`).

This supports both modern Illumina Casava 1.8+ headers
(`@INST:1:FC:1:1101:1000:2000 1:N:0:ATCG` / `2:N:0:ATCG`, where the primary
token before the space is identical) and legacy Illumina/SRA mate suffixes
(`@read_1/1` / `@read_1/2`), while actively detecting swapped R1/R2 inputs
(`@read_1/2` in `r1` or `@read_1/1` in `r2`).

### Lockstep traversal and EOF handling
At each 0-based index `record = 0, 1, 2, ...`:
1. If `r1` has not reached EOF, read the next FASTQ record from `r1`, enforce
   `max_records`, and validate its primary read ID token.
2. If `r2` has not reached EOF, read the next FASTQ record from `r2`, enforce
   `max_records`, and validate its primary read ID token.
3. If both `r1` and `r2` are at EOF, stop and return `PairAuditReport`.
4. If both produced a record, accumulate `r1Records`, `r1Bases`, `r2Records`,
   `r2Bases` (checked `u64`), evaluate the ID match rule, and increment either
   `matchedPairs` or `mismatchCount` (or return `Error::PairMismatch`
   immediately under `mismatchPolicy = "reject"`).
5. If `r1` produced a record and `r2` is at EOF, accumulate `r1Records` and
   `r1Bases`, classify as `MismatchKind::R1ExtraRecords` (`r1Id = Some(...)`,
   `r2Id = None`), and either fail fast (`"reject"`) or increment
   `mismatchCount` and continue draining `r1` (`"report"`).
6. Symmetrically, if `r2` produced a record and `r1` is at EOF, accumulate
   `r2Records` and `r2Bases`, classify as `MismatchKind::R2ExtraRecords`
   (`r1Id = None`, `r2Id = Some(...)`), and either fail fast (`"reject"`) or
   increment `mismatchCount` and continue draining `r2` (`"report"`).

### Empty inputs
When both `r1` and `r2` contain 0 FASTQ records (empty or blank lines only):
- `r1Records = 0`, `r2Records = 0`, `r1Bases = 0`, `r2Bases = 0`,
  `matchedPairs = 0`, `mismatchCount = 0`, `firstMismatch = null`,
  `synchronized = true`.
- Succeeds under both `mismatchPolicy = "report"` and `mismatchPolicy = "reject"`.

## 5. Error Contract

| Condition | Native CLI exit | WASM status | Structured `kind` |
| --- | --- | --- | --- |
| Invalid JSON config, missing/unknown/duplicate key, bad CLI flag, or missing/unknown WASM port | `3` | `3` (`STATUS_CONFIG`) | `"invalid_config"` |
| Pair mismatch under `mismatchPolicy = "reject"` | `2` | `2` (`STATUS_INPUT`) | `"pair_mismatch"` |
| Empty or non-UTF-8 primary read ID | `2` | `2` (`STATUS_INPUT`) | `"invalid_read_id"` |
| Malformed/compressed FASTQ on `r1` or `r2` | `2` | `2` (`STATUS_INPUT`) | `moonwater-seqio` error kind (e.g. `"compressed_input"`, `"missing_header"`, `"truncated_record"`, `"length_mismatch"`) |
| Record exceeds `max_record_bytes` | `4` | `4` (`STATUS_LIMIT`) | `"record_too_large"` |
| Stream exceeds `max_records` | `4` | `4` (`STATUS_LIMIT`) | `"too_many_records"` |
| `u64` record/base counter overflow | `4` | `4` (`STATUS_LIMIT`) | `"overflow"` |
| Underlying OS I/O failure | `1` | `2` (`STATUS_INPUT`) | `"io_error"` |

## 6. Complexity

- **Time:** `O(B_1 + B_2)` — single sequential pass over all bytes in `r1` and
  `r2` (under `mismatchPolicy = "reject"`, terminates immediately at the first
  mismatch).
- **Space:** `O(L_max)` — two reused `FastqRecord` buffers bounded by
  `max_record_bytes`, plus at most one stored `firstMismatch` record whose ID
  strings are bounded by `L_max`.
- **Variables:** `B_1, B_2` = input bytes on ports `r1` and `r2`; `L_max` =
  maximum single FASTQ record size in bytes across `r1` and `r2`.

## 7. Validation Plan

1. **Unit & integration tests (`crates/fastq-pair-check/tests/pair_check.rs`):**
   - Synchronized modern Illumina Casava 1.8+ and legacy `/1` / `/2` fixtures.
   - Swapped mates (`/2` in `r1` or `/1` in `r2`) detected as `invalid_mate_suffix`.
   - Bare `/1` in `r1` and bare `/2` in `r2` rejected as `invalid_mate_suffix`.
   - `exact` vs `illumina` behavioral distinction on legacy `/1` / `/2` headers.
   - Mid-stream ID mismatch, truncated `r2` (`r1_extra_records`), and truncated
     `r1` (`r2_extra_records`).
   - `report` vs `reject` behavior (including fail-fast on `"reject"` before a
     malformed record later in the stream, and exact exit code `2`).
   - Empty `r1` + `r2`, CRLF endings, 1-byte `BufReader` boundary stress, empty
     and non-UTF-8 read IDs, compressed/malformed FASTQ, `max_record_bytes` and
     `max_records` limits, strict config rejection, and 40 seeded randomized
     conservation-law property tests.
2. **Independent Python reference verifier (`validation/fastq-pair-check/verify_reference.py`):**
   - Pure Python stdlib oracle cross-checking all fixtures, `reject` exit `2`,
     malformed FASTQ exit `2`, and 30 seeded randomized trials across both the
     standalone binary and `moonwater run moonwater.fastq-pair-check --input-port r1=... --input-port r2=...`.
3. **Target & Browser verification:**
   - Native (`cargo test`), WASI (`wasm32-wasip1`), browser WASM
     (`wasm32-unknown-unknown` `moonwater-abi-v2`), standalone offline vendoring,
     and live Chrome Playwright E2E test.
