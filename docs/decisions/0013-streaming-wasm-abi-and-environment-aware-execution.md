# ADR-0013: Streaming WebAssembly ABI (`moonwater-stream-v1`) and Environment-Aware Execution

- **Date:** 2026-12-11
- **Status:** Accepted (2026-12-11, Anthony Miller)
- **Decision owner:** Anthony Miller
- **Scope:** `specs/types/moonwater-stream-v1.md`, `crates/wasm-abi`, `crates/bamio`, `crates/seqio`, streaming `*-wasm` wrappers, and browser Web Worker execution hosts
- **Constitutional basis:** `CONSTITUTION.md` Articles 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 9 (Measured Efficiency), 10 (Strong Self-Containment), and 11 (One Core & Inspectable Source)

## 1. Context

Project Moonwater's existing browser WebAssembly interfaces—`moonwater-abi-v1`
([ADR-0002](0002-seq-stats-and-wasm-abi-v1.md)) and `moonwater-abi-v2`
([ADR-0007](0007-multi-input-contracts-and-wasm-abi-v2.md))—execute every
microtool through a single whole-buffer `mw_execute(...)` call. To invoke a
module, the host must allocate the entire input file (or the entire
multi-input binary envelope) contiguously inside WebAssembly linear memory via
`mw_alloc(len)` before running the tool.

That whole-buffer model works cleanly for small catalog demonstrations and
kilobyte-to-megabyte fixtures, but it hits hard architectural ceilings on
real clinical and research datasets (multi-gigabyte BAM, FASTQ, VCF, and BED
files):

1. **Hard 16 MiB ABI allocation ceiling (`MAX_ALLOC_BYTES`):**
   `crates/wasm-abi` deliberately caps any single `mw_alloc` request at
   `16 MiB` (`16 * 1024 * 1024` bytes) to guard against malformed allocation
   requests in 32-bit WebAssembly linear memory. Whole-buffer `mw_execute`
   cannot even accept a 20 MiB FASTQ or clinical BAM file.
2. **Browser RAM multiplication and 32-bit WASM address space:**
   Materializing an entire file in a browser `ArrayBuffer` and copying it into
   a contiguous `WebAssembly.Memory` buffer requires `>= 2x` the raw file size
   in live heap memory simultaneously, causing tab crashes well before 1 GiB
   on standard workstations and well before 256 MiB on low-memory / LMIC
   laptops and mobile devices.
3. **Multi-input memory asymmetry:**
   Tools such as `moonwater.bam-depth` (`targets` BED + `alignments` BAM) and
   `moonwater.bam-allele-counts` (`sites` VCF + `alignments` BAM) combine a
   small target/site index (kilobytes to a few megabytes) with a multi-gigabyte
   alignment stream. Whole-buffer `moonwater-abi-v2` forces both ports to be
   concatenated into a single contiguous binary envelope before execution even
   begins.

At the same time, Moonwater must preserve 100% backward compatibility with all
existing `moonwater-abi-v1` and `moonwater-abi-v2` modules and hosts, keep
zero host imports (`{}`) for offline privacy by construction (Article 3),
add zero new external dependencies (Article 10), and keep `unsafe` strictly
isolated inside `crates/wasm-abi` (Article 11).

## 2. Decisions

### 2.1 Additive Zero-Host-Import Streaming ABI (`moonwater-stream-v1`)

Introduce `moonwater-stream-v1`, formally specified in
[`specs/types/moonwater-stream-v1.md`](../../specs/types/moonwater-stream-v1.md),
as a strictly additive set of 6 linear-memory exports alongside the existing
`moonwater-abi-v1` (`mw_abi_version() == 1`) or `moonwater-abi-v2`
(`mw_abi_version() == 2`) exports:

1. `mw_stream_abi_version() -> u32` — returns `1` (`STREAM_ABI_VERSION`).
2. `mw_stream_port_order() -> u32` — writes a canonical UTF-8 JSON array of
   port names in required streaming ingestion order (for example
   `["alignments"]` or `["targets","alignments"]`) into the module output
   buffer (`mw_output_ptr` / `mw_output_len`) and returns `STATUS_OK (0)`.
3. `mw_stream_begin(config_ptr, config_len, meta_ptr, meta_len) -> u32` —
   resets any prior session, validates scientific `config` JSON and optional
   execution `meta` JSON (`{}` or empty slice = defaults), initializes a new
   streaming session, clears the output buffer on `0`, and returns `0/2/3/4`.
4. `mw_stream_push(port_ptr, port_len, chunk_ptr, chunk_len) -> u32` —
   pushes a bounded byte chunk (`chunk_len <= MAX_ALLOC_BYTES = 16 MiB`) to
   named UTF-8 port `port`, writing any newly emitted output bytes (possibly
   0 bytes) into the output buffer and returning `0/2/3/4`. Any non-zero
   return clears/poisons the session and writes canonical `AbiError` JSON.
5. `mw_stream_end_port(port_ptr, port_len) -> u32` — signals EOF on named
   port `port`, rejecting unknown, duplicate, or out-of-order ports with
   `STATUS_CONFIG (3)` and flushing any port-completion output bytes.
6. `mw_stream_finish() -> u32` — verifies all declared ports reached EOF,
   flushes final output/summary bytes into the output buffer, clears the
   session, and returns `0/2/3/4`.

Key properties:

- **100% backwards-compatible:** Existing hosts calling `mw_abi_version()` and
  `mw_execute(...)` continue to work identically. Streaming-capable hosts
  feature-detect `mw_stream_abi_version() == 1`.
- **Zero host imports (`{}`):** Streaming modules still import nothing from
  JavaScript or the OS. All chunk I/O (`File.slice`, `ReadableStream`,
  filesystem reads) stays in the host; the WASM module remains a pure,
  sandboxed, offline state machine (Article 3).
- **Explicit separation of scientific `config` and execution `meta`:**
  `mw_stream_begin` takes `config` (typed scientific configuration) and `meta`
  (`StreamMeta` execution limits: `maxDecompressedBytes`, `maxInputBytes`,
  `maxOutputBytes`, `maxLineBytes`, `maxRecordBytes`, `maxRecords`) as
  separate arguments. Unknown keys or non-integers in `meta` fail closed with
  `STATUS_CONFIG (3)`. Execution `meta` limits guard memory and resource use
  only; they NEVER alter scientific semantics (Articles 4 & 5).
- **Single isolated `unsafe` boundary:** `crates/wasm-abi` implements
  `StreamMeta`, `StreamSession`, and `stream_*_abi` by reusing its single
  reviewed `borrow_host_slice` / `OUTPUT` / `RefCell` boundary. Every
  scientific microtool crate remains `#![forbid(unsafe_code)]`.

### 2.2 Explicit Three-Class Memory Taxonomy

Under [Constitution Article 6](../../CONSTITUTION.md#article-6-composable-contracts-and-bounded-execution),
Moonwater does not promise memory independent of input size without explicit
assumptions. Every streaming tool contract classifies its working memory into
one of three classes:

| Memory Class | Working Memory Bound | Streaming Behavior & Examples |
| --- | --- | --- |
| **Class 1: `O(1)` streaming** | Constant state plus bounded line/record scratch buffer (`~128 KiB` + max single record/line) | Streams single input in one pass and emits output incrementally or as a fixed-size summary. Examples: `seq-stats`, `seq-filter`, `seq-trim`, `seq-revcomp`, `seq-qual`, `gzip-decompress`, `bgzf-compress`, and `bam-stats` (`O(n_ref)` header dictionary + `O(1)` per-record accumulators). |
| **Class 2: `O(targets/k)` bounded-state** | Proportional to declared secondary index/table (`O(\|targets\|)`, `O(\|sites\|)`, `O(k-mers)`, or `O(n_ref)`), strictly guarded by explicit execution limits (`maxRecords`, `maxRecordBytes`, `maxDecompressedBytes`) | Uses `mw_stream_port_order()` to ingest the smaller indexed port first (e.g. `["targets","alignments"]` or `["sites","alignments"]`), then streams the large primary alignment/read port in `O(1)` incremental passes without buffering alignments. Examples: `bam-depth`, `bam-allele-counts`, `bam-mod-pileup`, `seq-kmer`, `bed-intersect`, `vcf-bed-intersect`. |
| **Class 3: Full-reference / sort-bound** | Proportional to full reference sequence or full unsorted input set | Operations requiring global sorting, whole-genome random access, or cohort-wide materialization. Bounded strictly by explicit execution limits (`STATUS_LIMIT = 4` when exceeded) or native external storage; must fail cleanly when a browser environment cannot satisfy the contract rather than silently degrading scientific results. |

### 2.3 Environment-Aware Host Chunk Sizing (Execution Setting Only)

Browser and native streaming hosts may adapt push chunk sizes (within
`1 B ..= MAX_ALLOC_BYTES (16 MiB)`) and output backpressure watermarks to the
local device profile—for example, consulting `navigator.deviceMemory` in
browser Web Workers:

- Low-memory / LMIC profile (e.g. `navigator.deviceMemory <= 2` GiB or
  unavailable): smaller push chunks (e.g. `256 KiB`–`512 KiB`) and tighter
  execution-limit defaults passed explicitly in `meta` JSON.
- Mid-tier profile (e.g. `4` GiB): moderate push chunks (e.g. `1 MiB`–`2 MiB`).
- High-memory workstation profile (e.g. `>= 8` GiB): larger push chunks (e.g.
  `4 MiB`, reducing JS-to-WASM boundary overhead).

Under [Constitution Articles 4 and 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees):

1. Chunk sizing and device memory hints are **strictly execution settings**.
   They may alter buffering, peak RAM, and throughput, and NEVER alter
   scientific results, rounding, tie-breaking, record ordering, or error
   classification.
2. WebAssembly modules themselves NEVER probe `navigator.deviceMemory`,
   environment variables, or clocks (they have zero host imports `{}`). All
   execution limits are passed explicitly by the host via `meta` JSON in
   `mw_stream_begin` and recorded in execution provenance, not scientific
   result equality.
3. If an input exceeds the environment's explicit execution limit, the module
   fails closed with `STATUS_LIMIT = 4` rather than truncating or approximating.

### 2.4 Push-Based Streaming Parsers in `crates/bamio` and `crates/seqio`

To drive `moonwater-stream-v1` sessions without blocking `Read`/`BufRead` I/O
(which cannot suspend across asynchronous JS/WASM `mw_stream_push` calls),
Moonwater adds push-based incremental decoders alongside the existing pull
readers:

- **`crates/bamio` (`PushBamDecoder`):** `#![forbid(unsafe_code)]`, zero new
  external crates (reusing the ADR-0004/ADR-0012 pure-Rust `flate2` /
  `miniz_oxide` DEFLATE engine). Preserves exact parity with `BamReader`
  (4-byte magic validation, rolling 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK`
  detection, `require_bgzf_eof`, incremental `max_decompressed_bytes`
  enforcement guarding against gzip bombs, `@HD SO:` extraction, `CG:B,I`
  long CIGARs, and all SAMv1 §4.2.4 auxiliary tags) while compacting its
  decompressed buffer so peak memory stays `O(1)` (`~128 KiB` + max single
  record).
- **`crates/seqio` (`PushSeqDecoder`):** `#![forbid(unsafe_code)]`, strictly
  zero external dependencies. Supports both `Format::Fasta` and
  `Format::Fastq` with `ReaderLimits`, preserving exact parity with
  `FastaReader` and `FastqReader` for all records, line numbers, record
  indices, compressed-input rejection, and error kinds across arbitrary push
  boundaries.

### 2.5 Mandatory CI Chunk-Invariance Invariant

Because host chunk sizes vary across devices and streaming sources, chunk
invariance is a mandatory CI acceptance gate under Constitution Article 5:

```text
single_shot == chunked_13B == chunked_64KiB
```

Specifically:

- Every push-based format parser (`PushBamDecoder`, `PushSeqDecoder`) MUST be
  tested in CI for exact equivalence against its pull reader (`BamReader`,
  `FastaReader`, `FastqReader`) when fed in `1 B`, `13 B`, `64 B`, and
  full-buffer chunks across valid and malformed fixtures (identical records,
  headers, `bgzf_eof_present`, and error variants/positions).
- Every `moonwater-stream-v1` WASM session MUST produce byte-for-byte
  identical output (and identical error status/kind on malformed input)
  between whole-buffer `mw_execute`, single-chunk streaming, `13 B` prime
  chunking, and `64 KiB` chunking.

## 3. Consequences

- **Multi-gigabyte local browser analysis becomes feasible** without uploads,
  server infrastructure, or exceeding 32-bit WASM linear memory on Class 1
  and Class 2 tools.
- **Zero new external crates (`Cargo.lock` unchanged):** `crates/wasm-abi`
  and `crates/seqio` remain strictly zero-dependency scientific-core crates;
  `crates/bamio` remains an ADR-0012 optional adapter reusing only ADR-0004
  `flate2` (`scripts/ci/check-deps.py` passes unchanged).
- **Zero new `unsafe` in microtools:** All streaming linear-memory marshaling
  stays inside `crates/wasm-abi`, reusing `borrow_host_slice`.
- **Incremental rollout:** Tools can adopt `moonwater-stream-v1`
  independently while preserving `moonwater-abi-v1` / `moonwater-abi-v2`
  compatibility for all existing callers and sealed catalog examples.
