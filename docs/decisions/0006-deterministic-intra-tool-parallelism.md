# ADR-0006: Deterministic Intra-Tool Parallelism (`--threads <N>`)

- **Date:** 2026-12-09
- **Status:** Accepted
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/seq-kmer`, `crates/seq-revcomp`, `crates/seq-stats`, `crates/seq-qual`, `crates/seq-filter`, `crates/vcf-stats`, `crates/vcf-filter`, `crates/cli`
- **Constitutional basis:** `CONSTITUTION.md` Article 4 (Explicit Inputs and Provenance), Article 5 (Portability and Scheduling Invariance), Article 6 (Composable Contracts and Bounded Execution), Article 9 (Measured Efficiency), and Article 10 (Zero-Dependency Shipped Core)

## Context

ADR-0005 introduced **Layer 1 Concurrency**: bounded edge pipes that run
distinct stages of a linear recipe concurrently in-process with fixed memory
ceilings and blocking backpressure. However, a single compute-heavy microtool
invocation (such as `moonwater.seq-kmer` counting 21-mers or
`moonwater.seq-revcomp` reverse-complementing and formatting multi-megabyte
FASTA/FASTQ streams) still executes on a single CPU core.

Adding intra-tool multi-threading (**Layer 2 Concurrency**) to Moonwater core
microtools introduces strict constraints under the Constitution:

1. **Scheduling invariance (Article 5):** Outputs and error reports for
   `--threads N` (`N >= 1`) MUST be **bit-for-bit identical** to `--threads 1`
   on every supported target, including `wasm32`.
2. **Execution setting vs. scientific config (Articles 4, 6, 9):** Thread count
   is strictly an execution setting, never scientific configuration. Core tools
   must never create hidden threads or silently auto-detect host CPU count.
3. **Zero external dependencies & `#![forbid(unsafe_code)]` (Articles 10, 11):**
   Shipped scientific-core crates must remain zero-dependency (no `rayon`,
   `crossbeam`, or external thread pools), `#![forbid(unsafe_code)]`, and
   `shadcn/ui`-style copy-pasteable.
4. **Bounded memory & deadlock freedom (Article 6):** Parallel queues and
   reorder buffers must enforce strict `O(threads)` batch memory ceilings and
   be provably deadlock-free, including under early input/limit errors and
   downstream `BrokenPipe` cancellation from Layer 1 pipes.

## Decision

### 1. Explicit Execution Setting (`Limits.threads`, Default `1`)

- `threads: usize` lives **exclusively** in execution limit structs
  (`moonwater_seq_kmer::Limits`, `moonwater_seq_revcomp::Limits`, and
  `moonwater_cli::ExecLimits`), defaulting to `DEFAULT_THREADS = 1`.
- Scientific JSON `Config` and tool manifest `configSchema` remain completely
  unchanged.
- `--threads <N>` accepts only an explicit positive integer (`>= 1`). Passing
  `0` or a non-integer fails with `InvalidConfig` (exit code `3`). Host CPU
  count (`std::thread::available_parallelism`) is **never** queried implicitly.
- `threads == 1` executes the exact single-threaded fast path with **zero**
  thread spawns, **zero** channel overhead, and **zero** batch copying.
- On `#[cfg(target_arch = "wasm32")]`, `threads == 0` is rejected identically
  (`InvalidConfig`, exit code `3`), and any `threads >= 1` transparently runs
  the single-threaded path with bit-for-bit identical output.

### 2. Zero-Dependency Standard-Library Primitives

All Layer 2 parallelism uses only Rust `std` primitives under
`#![forbid(unsafe_code)]`: `std::thread::scope`, `std::sync::mpsc::sync_channel`,
`std::sync::{Arc, Mutex}`, and `std::sync::atomic::AtomicU64`. Shipped-core
external dependency counts remain `0`.

### 3. Pattern 1 — Deterministic Parallel Reducer (`crates/seq-kmer`)

Applies to associative/commutative reductions whose canonical output is
order-independent (such as exact k-mer frequency tables).

- **Bounded work-stealing batch queue:** The calling thread parses FASTA/FASTQ
  records sequentially with `moonwater-seqio` into flat packed batches
  (`BATCH_TARGET_BYTES = 256 KiB`, recycled via a non-blocking return channel
  to eliminate per-read heap allocations) and sends them through a bounded
  `sync_channel(2 * threads)`. `N` scoped worker threads pull batches through
  `Arc<Mutex<Receiver<SeqBatch>>>`, providing automatic load balancing across
  skewed read/contig lengths (lock acquired once per ~256 KiB batch) and
  blocking kernel backpressure when workers fall behind.
- **No `Send` bound on `reader`:** Because the calling thread owns `R: BufRead`,
  the public `count_kmers<R: BufRead>` signature remains 100% backward
  compatible (including `!Send` readers such as `StdinLock`).
- **Thread-local accumulation & fail-fast limits:** Each worker maintains its
  own `KmerAccumulator` (`HashMap<u64, u64, KmerBuildHasher>` + `record_count`,
  `total_kmers`, `skipped_bases`). Checking `local.counts.len() >= max_distinct`
  fails fast without ever false-positiving because `|local| <= |union|`.
- **Exact single-thread error precedence:** Every error carries its exact
  0-based global `record_idx` (both reader `SeqIo` errors and worker
  `InvalidBase` / limit errors). Workers update a shared `AtomicU64`
  `earliest_error_record` via `fetch_min` so the reader and other workers skip
  records strictly after the fence while allowing earlier in-flight records
  (`< earliest_error_record`) to finish. After joining, the error with the
  globally smallest `record_idx` is returned, guaranteeing exact equivalence
  with `threads == 1` even when an `InvalidBase` precedes a later `SeqIo`
  syntax error.
- **Deterministic merge:** When all records succeed, worker accumulators merge
  into the largest worker map using `checked_add` (catching `u64` overflow) and
  enforcing `merged.counts.len() <= limits.max_distinct_kmers` on the exact
  union, followed by the existing numeric radix sort (`sort_kmer_pairs`) and
  canonical JSON serialization.

### 4. Pattern 2 — Deterministic Order-Preserving Parallel Transform (`crates/seq-revcomp`)

Applies to per-record transforms that must emit records in exact input order.

- **Single-coordinator I/O (zero `Send` bounds on `R` or `W`):** The calling
  thread owns both `R: BufRead` and `W: Write` (preserving full backward
  compatibility for `!Send` handles such as `StdinLock`/`StdoutLock`).
- **Strict global in-flight batch budget (`max_in_flight = 2 * threads`):**
  The calling thread packs parsed FASTA/FASTQ records into flat contiguous
  batches (`BATCH_TARGET_BYTES = 256 KiB`, recycled via a non-blocking return
  channel) tagged with monotonic `batch_id = 0, 1, 2, ...`. Workers pull
  batches via `Arc<Mutex<Receiver>>`, reverse-complement sequences (and reverse
  FASTQ quality bytes) in place, serialize each batch directly into its own
  `Vec<u8>` via `FastaWriter`/`FastqWriter`, and return
  `(batch_id, Result<FormattedBatch, Error>)` to `out_tx`.
- **Deadlock-freedom & bounded-memory invariant:**
  The calling thread enforces `in_flight + reorder_buf.len() <= max_in_flight`
  at all times, where both `work_tx` and `out_tx` have capacity `max_in_flight`:
  1. `work_tx.send()` is only called when `in_flight < max_in_flight`, so the
     coordinator **never blocks** sending work.
  2. Every batch in `out_tx` is counted in `in_flight <= max_in_flight`, so
     workers **never block** sending results to `out_tx`.
  3. The coordinator always flushes ready `next_write_batch` entries from its
     `BTreeMap<u64, _>` reorder buffer before blocking, so whenever it blocks
     on `out_rx.recv()`, `in_flight >= 1` is guaranteed and at least one worker
     makes forward progress.
  4. Total resident batch memory across `work_queue + workers + out_queue +
     reorder_buf` is strictly bounded to `O(threads * BATCH_TARGET_BYTES)`
     (plus `O(L_max)` if an individual record exceeds `BATCH_TARGET_BYTES`).
- **Exact earliest-error precedence & Layer 1 composition:**
  The coordinator emits batches strictly in `batch_id` order `0, 1, 2, ...`.
  Worker failures update an `AtomicU64` `earliest_error_batch` fence via
  `fetch_min` so reading and later batches halt promptly, while earlier batches
  still finish and are checked first. Reader `SeqIo` errors attach to the batch
  index immediately following any already-parsed prefix batch, so an earlier
  `InvalidAlphabetByte` always takes precedence over a later `SeqIo` error.
  If `writer.write_all` fails (e.g. `BrokenPipe` when a downstream Layer 1
  recipe stage closes its pipe early), the coordinator immediately drops
  `work_tx` and `out_rx`, unblocking all workers cleanly without deadlock.

### 5. CLI & Recipe Integration (`crates/cli`)

- `moonwater run` and `moonwater run-recipe` accept `--threads <N>` (default
  `1`), forwarding `ExecLimits.threads` to all Layer-2-enabled tools
  (`moonwater.seq-kmer`, `moonwater.seq-revcomp`, `moonwater.seq-stats`,
  `moonwater.seq-qual`, `moonwater.seq-filter`, `moonwater.vcf-stats`, and
  `moonwater.vcf-filter`).
- All seven standalone tool CLIs (`moonwater-seq-kmer`, `moonwater-seq-revcomp`,
  `moonwater-seq-stats`, `moonwater-seq-qual`, `moonwater-seq-filter`,
  `moonwater-vcf-stats`, and `moonwater-vcf-filter`) accept the same
  `--threads <N>` execution flag and reject `0` with exit code `3`.
- Layer 1 (`run_recipe` bounded edge pipes) and Layer 2 (`--threads N`) compose
  cleanly: stages run concurrently across bounded edge pipes while eligible
  stages parallelize internally with bit-for-bit identical results.

## Implementation Status

| Tool ID | Crate | Pattern | Parallel Work | Deterministic Output / Error Guarantee |
| --- | --- | --- | --- | --- |
| `moonwater.seq-kmer` | `crates/seq-kmer` | Pattern 1 (Parallel Reducer) | 2-bit k-mer encoding + thread-local hash maps | `AtomicU64` earliest-record fence, `checked_add` union merge, exact `max_distinct_kmers`, numeric radix sort |
| `moonwater.seq-revcomp` | `crates/seq-revcomp` | Pattern 2 (Order-Preserving Transform) | In-place IUPAC reverse-complement + FASTA/FASTQ serialization | Bounded `2 * threads` in-flight budget, `BTreeMap` ordered emit, `AtomicU64` earliest-batch fence |
| `moonwater.seq-stats` | `crates/seq-stats` | Pattern 1 (Parallel Reducer) | Base composition 256-bin histogram + per-record length collection | Coordinator-enforced `max_records`, `checked_add` histogram merge, exact N50/L50 sort over merged lengths |
| `moonwater.seq-qual` | `crates/seq-qual` | Pattern 1 (Parallel Reducer) | Phred+33/+64 byte validation + thread-local 94-bin histogram | `AtomicU64` earliest-record fence (`InvalidQualityScore` vs `SeqIo`), `checked_add` 94-bin merge |
| `moonwater.seq-filter` | `crates/seq-filter` | Pattern 2 (Order-Preserving Transform) | Length & `N`/`n` predicate evaluation + FASTA/FASTQ serialization | Bounded `2 * threads` in-flight budget, `BTreeMap` ordered emit, exact `FilterReport` sums |
| `moonwater.vcf-stats` | `crates/vcf-stats` | Pattern 1 (Parallel Reducer) | ALT allele classification (`snp`/`ts`/`tv`/`indel`/`mnp`/`multiallelic`/`other`) into thread-local chromosome maps | `checked_add` per-chromosome & genome-wide merge, ascending ASCII chromosome sort |
| `moonwater.vcf-filter` | `crates/vcf-filter` | Pattern 2 (Order-Preserving Transform) | Exact decimal `QUAL` comparison, strict `variantType`, `passOnly`/`biallelicOnly`/`chrom` predicates + verbatim line serialization | Bounded `2 * threads` in-flight budget, `BTreeMap` ordered emit, `AtomicU64` earliest-batch fence (`InvalidQual` vs `VcfIo`) |

## Consequences and Trade-offs

- **Positive:**
  - Exact byte-for-byte output and error equivalence across `threads = 1, 2, 4, 8`
    and `wasm32`, verified by automated CI tests.
  - Zero external crates added; `#![forbid(unsafe_code)]` preserved; public
    library signatures remain backward-compatible without adding `Send` bounds.
  - Strictly bounded `O(threads)` batch memory and mathematically deadlock-free
    reordering.
- **Trade-offs (documented honestly):**
  - Peak working memory scales linearly with `threads`: Pattern 1 reducers
    maintain `threads` local accumulators (for `seq-kmer`, up to
    `threads * max_distinct_kmers` entries in the worst case before merge), and
    Pattern 2 transforms hold up to `2 * threads` batches (~512 KiB per thread)
    in flight.
  - Input parsing remains sequential on the calling thread; speedup saturates
    once single-thread FASTA/FASTQ/VCF line parsing dominates per-record
    compute (e.g., very fast passes on tiny records or low-core hosts).
  - In a multi-stage recipe (`moonwater run-recipe --threads N`), each
    Layer-2-enabled stage receives `N` worker threads in addition to the stage
    coordination threads; users choosing explicit `--threads` in multi-stage
    recipes should size `N` to their machine budget.

## Amendment (2026-12-20, v1.7.0): Adaptive `--threads auto` Default on Native CLIs

- **Motivation:** Native CLI users running Moonwater on multi-core workstations
  or CI runners should not silently remain pinned to a single core while
  comparing against multi-threaded C baselines (`samtools -@`, `bcftools
  --threads`). At the same time, tiny files should avoid thread-pool spawn
  overhead, and embedded library callers / browser `wasm32` hosts must retain
  strict single-threaded defaults unless explicitly configured.
- **Decision:**
  1. **Native CLIs default to `--threads auto`:** `moonwater` (`run`,
     `seq-stats`/`bam-stats`/`vcf-stats` shortcuts, `run-recipe`,
     `verify-receipt`, `slice`), compiled native recipe CLIs generated by
     `moonwater compile-recipe`, and all 19 thread-capable standalone tool CLIs
     accept `--threads <N|auto>` and default to `auto`.
  2. **Environment-adaptive resolution with 128 KiB small-file bypass:** On
     non-`wasm32` targets, `auto` resolves to
     `std::thread::available_parallelism().map(NonZeroUsize::get).unwrap_or(1)`,
     respecting OS CPU affinity and Linux cgroup quotas. When every provided
     input path is a regular file strictly smaller than `128 KiB` (`131_072`
     bytes), `auto` resolves to `1` to avoid thread-pool spawn overhead. On
     `wasm32`, `auto` always resolves to `1`.
  3. **Library defaults unchanged:** `Limits::default().threads == 1` across
     every Rust library crate and `ExecLimits::default().threads == 1` in
     `crates/cli/src/registry.rs` remain `1` so embedded callers never spawn
     hidden threads unexpectedly.
  4. **Strict determinism & error contract preserved:** `1T == NT == auto`
     bit-for-bit across all outputs and ADR-0008 SHA-256 provenance receipts;
     `--threads 0`, non-integer non-`auto` values, and uppercase `AUTO` are
     rejected with `invalid_config` (exit code `3` in `moonwater`).
  5. **Python SDK alignment:** `ExecLimits.threads` accepts
     `int | Literal["auto"] | None` (`None` defers to the native CLI's adaptive
     `auto` default; `0` continues to forward to the CLI and raise
     `MoonwaterConfigError` with exit code `3`).

