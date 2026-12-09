# ADR-0005: Bounded Edge Pipes and Backpressure for In-Process Recipe Streaming

- **Date:** 2026-12-08
- **Status:** Accepted
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/cli` (`crates/cli/src/pipe.rs`, `crates/cli/src/registry.rs`, `crates/cli/src/main.rs`)
- **Constitutional basis:** `CONSTITUTION.md` Article 5 (Portability and Scheduling Invariance) and Article 6 (Composable Contracts and Bounded Execution)

## Context

Every Moonwater microtool library operates over synchronous streaming traits
(`std::io::BufRead` → `std::io::Write`), keeping single-tool memory bounded
(`O(1)` or `O(L_max)` for streaming transforms and reducers). Previously,
`moonwater_cli::run_recipe` materialized each intermediate step's full output
into a `Vec<u8>` before starting the next step, which would exhaust RAM on
multi-gigabyte inputs even when every step in the recipe is streaming.

Two architectural questions arise when connecting streaming stages in-process:

1. Should backpressure queues live **inside every microtool** or **on each
   boundary (edge) between microtools**?
2. How should backpressure, cancellation, error precedence, and single-threaded
   WASM portability behave when a downstream stage is slower than an upstream
   stage?

## Decision

1. **Edge-owned bounded pipes — NEVER intrinsic per-component queues:**
   - Core microtools remain pure synchronous `BufRead -> Write` functions with
     **zero** internal threads, queues, or channels. This preserves `shadcn/ui`
     copy-pasteability, keeps `.wasm` modules small and single-threaded, and
     avoids double-buffering when callers use OS pipes or in-memory slices.
   - The pipeline orchestrator (`crates/cli/src/pipe.rs`, `#![forbid(unsafe_code)]`,
     zero external dependencies) owns a single bounded byte pipe on every edge
     `step_i -> step_{i+1}`.

2. **Blocking backpressure with fixed memory ceiling and chunk recycling:**
   - Each edge uses a bounded `std::sync::mpsc::sync_channel::<Vec<u8>>` with
     default `PIPE_CHUNK_BYTES = 64 KiB` and `PIPE_CAPACITY_CHUNKS = 16`
     (**1 MiB max in-flight per edge**), paired with a chunk-recycling return
     channel so steady-state streaming performs zero repeated heap allocations.
   - When a downstream consumer is slower than its upstream producer, all 16
     slots fill and `PipeWriter::write()` blocks the producer thread in the OS
     kernel (zero busy-wait, strictly bounded RAM). Short micro-stalls (such as
     hash-table resizes) are absorbed by the 1 MiB edge buffer without starving
     adjacent stages.

3. **Deadlock freedom & deterministic error precedence:**
   - Linear recipes (`step 0 -> step 1 -> ... -> step k`) form a cycle-free
     chain. Rust RAII guarantees both `PipeWriter` and `PipeReader` drop on
     return (`Ok` or `Err`), so every blocked peer wakes with EOF or
     `BrokenPipe` and deadlock is impossible.
   - **Error priority:** When multiple stages fail, the orchestrator reports the
     earliest stage in pipeline order whose failure was **not** a secondary
     `BrokenPipe` caused by downstream closing the pipe. Thus:
     - An upstream scientific/input error (e.g. malformed FASTQ at line 42)
       takes precedence over a spurious downstream `TruncatedRecord`.
     - A downstream scientific/limit error (e.g. `max_distinct_kmers` exceeded)
       closes its `PipeReader`, cancels upstream with `BrokenPipe`, and surfaces
       the downstream root-cause `CliError`.
   - **Future non-linear (diamond) DAGs:** Bounded blocking edges can deadlock
     on diamond graphs (fan-out reconverging into a 2-input join). Bounded edge
     streaming is therefore scoped strictly to linear chains until a dedicated
     non-linear scheduler ADR is approved.

4. **Portability & tested equivalence (Constitution Article 5):**
   - On native targets (`#[cfg(not(target_arch = "wasm32"))]`), `run_recipe`
     executes stages concurrently via `std::thread::scope` connected by bounded
     edge pipes.
   - On `wasm32` targets (`wasm32-wasip1`, `wasm32-unknown-unknown`),
     `run_recipe` falls back cleanly to sequential in-memory chaining.
   - Native bounded-pipe execution is tested in CI for **bit-for-bit identical
     output** and **identical error classification** against sequential buffered
     execution, including under artificially tight backpressure (`2 × 64 B`
     pipes) and slow-consumer stalls.
