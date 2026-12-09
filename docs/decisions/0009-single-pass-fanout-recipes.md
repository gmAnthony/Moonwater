# ADR-0009: Single-Pass Fan-Out ("Tee") Recipes

- **Date:** 2026-12-09
- **Status:** Accepted
- **Decision owner:** Anthony Miller
- **Scope:** `crates/cli` (`crates/cli/src/pipe.rs`, `crates/cli/src/registry.rs`), `recipes/fastq-qc-bundle.json`, `web/src/workbench/recipeRunner.ts`, `web/src/catalog/validate.ts`, `web/src/pages/RecipePages.tsx`
- **Constitutional basis:** `CONSTITUTION.md` Article 5 (Portability and Scheduling Invariance) and Article 6 (Composable Contracts and Bounded Execution)

## Context

ADR-0005 introduced bounded edge pipes (`bounded_pipe`) for linear in-process
recipe chains (`step_0 -> step_1 -> ... -> step_k`). In everyday bioinformatics
QC workflows, however, researchers routinely run multiple independent analyses
on the same filtered stream—for example, taking plain-text or gzip-compressed
FASTQ reads, filtering them once with `moonwater.seq-filter`, and feeding that
single filtered stream concurrently into `moonwater.seq-stats`,
`moonwater.seq-qual`, and `moonwater.seq-kmer`.

Without native fan-out ("tee") support in the recipe orchestrator, users must
either:

1. Read and decompress the input file $K$ separate times (paying $K\times$ I/O,
   $K\times$ gzip/BGZF decompression, and $K\times$ upstream filtering), or
2. Materialize an intermediate filtered FASTQ file on disk (requiring $O(B)$
   disk space and external orchestration).

This ADR extends Moonwater's edge-owned bounded streaming architecture from
linear chains to **single-root fan-out trees** while preserving zero external
dependencies, `#![forbid(unsafe_code)]`, bounded memory, mathematical deadlock
freedom, deterministic error precedence, and bit-for-bit equivalence across
native multi-threaded streaming, single-threaded `wasm32`, browser WASM, and
independent branch execution.

## Decision

### 1. Zero-Copy Bounded Fan-Out Edge (`bounded_fanout`)

`crates/cli/src/pipe.rs` adds a zero-dependency, `#![forbid(unsafe_code)]`
1-to-$K$ streaming fan-out edge:

```rust
pub fn bounded_fanout(
    num_sinks: usize,
    chunk_bytes: usize,
    max_chunks: usize,
) -> (FanoutWriter, Vec<FanoutReader>, Vec<PipeCloseFlag>)
```

- **Zero per-sink byte copying:** `FanoutWriter` accumulates incoming writes up
  to `chunk_bytes` (default `64 KiB`), wraps the filled `Vec<u8>` in an
  `Arc<Vec<u8>>`, and sends `Arc::clone(&chunk)` into each of the $K$ bounded
  `std::sync::mpsc::sync_channel::<Arc<Vec<u8>>>(max_chunks)` queues (default
  `max_chunks = 16`). Every sink reads directly from the shared immutable byte
  slice via `FanoutReader: Read + BufRead` with no extra `BufReader` layer and
  zero per-sink payload copies.
- **Strictly bounded memory:** Each sink independently holds at most
  `max_chunks` queued references ($\le 1\text{ MiB}$ at default settings) plus
  at most one active chunk being read. Across all $K$ sinks, total in-flight
  heap bytes are strictly bounded to $O(K \cdot \text{max\_chunks} \cdot \text{chunk\_bytes})$
  in the worst case (when one sink lags by a full queue while others advance),
  and converge to $\approx 1\text{ MiB}$ shared total when sinks consume near
  lockstep because all $K$ channels reference the same `Arc<Vec<u8>>` buffers.
- **Early-drop cancellation:** If any sink $j$ drops its `FanoutReader` before
  EOF (for example, due to a scientific input error or an execution limit),
  `tx[j].send(...)` fails immediately. `FanoutWriter` records
  `closed_by_downstream = true` on sink $j$'s `PipeCloseFlag`, marks the shared
  `stream_aborted` flag, drops all $K$ senders (`abort()`), and returns
  `io::ErrorKind::BrokenPipe`. Remaining sibling `FanoutReader`s drain any
  already-queued chunks, observe clean EOF (while recording `saw_aborted_eof =
  true` for error precedence), and exit without blocking.

### 2. Deadlock-Freedom Theorem (Single-Root Fan-Out Trees)

A recipe is accepted by `check_recipe` and `resolveRecipePipeline` if and only
if its directed step graph is a **cycle-free single-root tree**:

1. **Single incoming edge per step:** Every step has $\text{in-degree} \le 1$.
   Reconverging fan-in / diamond DAGs ($\text{in-degree} > 1$) are **explicitly
   rejected** (`EXIT_CONFIG`) until a dedicated non-linear join scheduler ADR
   is approved.
2. **Unique root:** Exactly one step has $\text{in-degree} = 0$, and every step
   is reachable from that root (no cycles, no disconnected components).
3. **One or more terminal sinks:** At least one step has $\text{out-degree} = 0$.

**Deadlock-freedom proof sketch:**

- Because the graph is a finite directed tree with edges oriented strictly from
  parent to child, there is no cycle and no node reads from two bounded edges
  simultaneously.
- Every terminal leaf (sink) reads exclusively from its single incoming edge
  (`PipeReader` or `FanoutReader`) and writes into an in-memory sink buffer (or
  directly to the caller's `Write` for a linear chain). A leaf never blocks on
  any sibling branch.
- By structural induction bottom-up from the leaves: every leaf drains its
  incoming queue to EOF or terminates with an error (dropping its reader). For
  any internal node $u$ with children $c_1, \dots, c_k$, every child $c_j$'s
  subtree drains independently, so every bounded `send()` from $u$ to $c_j$
  either succeeds or returns `Err` when $c_j$ drops its reader.
- On error or panic in any stage, Rust RAII drops both its incoming reader and
  its outgoing writer(s). Dropping a writer delivers EOF to its subtree;
  dropping a reader causes its parent's `send()` to return `BrokenPipe`, which
  calls `abort()` and delivers EOF to all sibling subtrees. Every thread
  terminates cleanly in finite time with zero deadlock.

### 3. Config-Refined Semantic Contract Compatibility

Port edges validate exact `(type.id, type.version)` match and semantic contract
compatibility:

- Exact `semanticContractRef` equality is always compatible.
- **FASTQ refinement:** An upstream port declaring
  `semantic.sequence.plain-text-fasta-or-fastq` (such as
  `moonwater.seq-filter.filtered`) is compatible with a downstream port
  requiring `semantic.sequence.plain-text-fastq` (such as
  `moonwater.seq-qual.reads`) **if and only if** the upstream step's validated
  config explicitly pins `"format": "fastq"`. Wiring a `format: "fasta"` step
  into `moonwater.seq-qual` is rejected at recipe validation time
  (`EXIT_CONFIG`).

### 4. Deterministic Multi-Sink Output Bundle

- **Single-sink linear chains (`sinks.len() == 1`):** Unchanged. The single
  terminal step writes its raw output bytes verbatim to the recipe output.
- **Multi-sink fan-out trees (`sinks.len() >= 2`):**
  - Every terminal sink MUST declare a structured JSON output port
    (`type.id != "bytes"`, e.g. `moonwater.seq-stats.summary`,
    `moonwater.seq-qual.summary`, `moonwater.seq-kmer.counts`,
    `moonwater.bed-stats.summary`, `moonwater.vcf-stats.summary`,
    `moonwater.seq-detect.result`). Multi-sink recipes with raw `bytes`
    terminal sinks are rejected at validation time (`EXIT_CONFIG`).
  - Once all stages succeed, each terminal sink's canonical JSON output is
    parsed and assembled into a single deterministic canonical JSON bundle with
    lexicographically sorted keys and a trailing `\n` (matching the canonical
    JSON output convention of single JSON tools):

```json
{"outputs":{"kmer":{...},"qual":{...},"stats":{...}},"recipe":{"id":"moonwater.fastq-qc-bundle","version":"0.1.0"},"schemaVersion":"1"}
```

  - Keys inside `outputs` are the terminal `step.id` strings sorted
    lexicographically; each value is the exact parsed JSON output of that
    terminal step.
  - Because the bundle is a single deterministic byte stream, fan-out recipes
    compose seamlessly with `--decompress gzip` (decompressing once before the
    root step), `--threads <N>` (Layer 2 intra-tool parallelism inside stages),
    and `--receipt` / `moonwater verify-receipt`.

### 5. Deterministic Error Precedence

Across concurrent tree stages (`select_tree_outputs`), stages are inspected in
deterministic topological order (BFS from root, children ordered by declaration
order in `recipe.steps`):

1. A stage error is classified as **secondary** if either:
   - it is `EXIT_IO` and at least one outgoing `PipeCloseFlag` observed
     `closed_by_downstream() == true` (upstream `BrokenPipe` cancellation), or
   - the stage's incoming reader observed `saw_aborted_eof() == true` (sibling
     or descendant truncated mid-record solely because an upstream writer
     aborted).
2. The earliest **primary** (non-secondary) error in topological order wins.
   Thus an upstream malformed-input error takes precedence over downstream
   truncations, while a downstream sink failure (such as `seq-kmer` hitting
   `max_distinct_kmers`, `EXIT_LIMIT = 4`, or `seq-qual` rejecting an invalid
   Phred score, `EXIT_INPUT = 2`) cleanly cancels the upstream producer and
   sibling sinks and surfaces the exact root-cause error.

### 6. Portability & Equivalence

- **Native CLI (`crates/cli`):** Runs the tree concurrently via
  `std::thread::scope`, wiring `bounded_pipe` for out-degree 1 edges and
  `bounded_fanout` for out-degree $\ge 2$ edges.
- **`wasm32` (`wasm32-wasip1`, `wasm32-unknown-unknown`):** `run_recipe` falls
  back cleanly to `run_recipe_buffered`, evaluating the tree sequentially in
  topological order (freeing intermediate parent buffers as soon as their last
  child finishes) and emitting the exact same canonical JSON bundle.
- **Browser WASM Recipe Runner (`web/src/workbench/recipeRunner.ts`):** Plans
  and executes single-root fan-out trees step-by-step in topological order
  inside the isolated Web Worker, routing each step's input from its parent's
  `outputBytes` and assembling the identical canonical JSON bundle (`+ "\n"`).
- **Tested equivalence:** CI verifies bit-for-bit equality between concurrent
  streaming (including tight `64 B × 2` backpressure pipes and `--threads 4`),
  sequential buffered execution, browser WASM execution, and running each
  branch independently.
