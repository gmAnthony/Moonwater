# ADR-0030: Standalone Zero-Import WASM SHA-256 Helper (`moonwater-sha256.wasm`) for Browser & Node Streaming Receipts (Issue #141)

- **Date:** 2026-12-25
- **Status:** Accepted (2026-12-25 — Option B approved by maintainer)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Tracking issue:** [gmAnthony/Moonwater#141](https://github.com/gmAnthony/Moonwater/issues/141)
- **Scope:** `crates/sha256-wasm`, `packages/moonwater-wasm/src/sha256.ts`, `packages/moonwater-wasm/src/sha256Wasm.ts`, `web/src/workbench/sha256.ts`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 9 (Measured Efficiency), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), and 12 (Versioning & Human Authority)

---

## 1. Context & Empirical Evidence

Profiling streaming `moonwater-stream-v1` runs in [`benchmarks/results/v1.7.0-wasm-sha256-profile.md`](../../benchmarks/results/v1.7.0-wasm-sha256-profile.md) (Issue `#141`) showed that pure-TypeScript `IncrementalSha256` (`packages/moonwater-wasm/src/sha256.ts`, `58.1 MiB/s`) consumes:

- **`85.2%`** of `moonwater.seq-stats` end-to-end streaming wall time (`1,723.78 ms` of `2,022.34 ms` on `100.84 MiB` FASTQ), and
- **`42.9%`** of `moonwater.bam-stats` end-to-end streaming wall time (`1,778.46 ms` of `4,148.31 ms` on `103.75 MiB` BAM).

Benchmarking a zero-dependency, zero-host-import Rust FIPS 180-4 SHA-256 WASM module (`opt-level = 3`) showed `118–121 MiB/s` (`2.03×–2.08×` faster than pure TypeScript), delivering **`1.73×`** end-to-end speedup on `seq-stats` and **`1.27×–1.29×`** on `bam-stats` with bit-for-bit identical ADR-0008 receipts.

---

## 2. Options Considered

1. **Option A (Deferred) — Additive `mw_sha256_{init,update,final}` exports in `moonwater-stream-v1`:**
   - Avoids copying chunks into a separate WASM memory, but requires a protected-contract update to `specs/types/moonwater-stream-v1.md`, adds `~+3.8 KiB` to every sealed tool `.wasm` (`~+160 KiB` across the catalog), requires resealing all 44 catalog `.wasm` artifacts, and still leaves external inputs, StageCut spills, and `abi-v1`/`abi-v2` modules needing a separate host hasher.
2. **Option B (Accepted) — Single shared standalone zero-import `moonwater-sha256.wasm` helper:**
   - Ships one tiny `#![forbid(unsafe_code)]`, `0`-dependency, `0`-host-import standalone WASM module embedded directly inside `packages/moonwater-wasm` (re-exported by `web/src/workbench/sha256.ts`).
   - Requires **zero changes** to `specs/types/moonwater-stream-v1.md`, `specs/types/moonwater-stream-v2.md`, or any of the 44 sealed catalog `.wasm` binaries.
   - Accelerates **every** `IncrementalSha256` and `sha256Hex` call uniformly—streaming `moonwater-stream-v1`, variadic `moonwater-stream-v2`, whole-buffer `abi-v1`/`abi-v2`, OPFS StageCut verification, and standalone receipts.
   - Retains the pure-TypeScript `IncrementalSha256` implementation as an automatic, transparent fallback if synchronous WASM compilation is ever unavailable in a restricted host environment.

---

## 3. Decision

Adopt **Option B**:

- Add a tiny zero-dependency Rust crate (`crates/sha256-wasm`, `cdylib`, `0` external crates, `0` WASM host imports, zero `unsafe {}` blocks with all compression logic inside `#[forbid(unsafe_code)] pub mod core`, fixed static 256 KiB linear-memory transfer buffer with no allocator) compiled to `wasm32-unknown-unknown` (`opt-level = 3`).
- The compiled `.wasm` binary is **`2,889` bytes** (`2.82 KiB`, `<= 4,096 B`), well under Chrome and Firefox's 4 KiB synchronous main-thread `new WebAssembly.Module(bytes)` threshold, so it embeds directly inside `packages/moonwater-wasm/src/sha256Wasm.ts` and initializes synchronously on browser main threads, Web Workers, and Node 22+ with zero external file fetches.
- Expose a **stateless** block-compression ABI (`mw_sha256_state_ptr`, `mw_sha256_buf_ptr`, `mw_sha256_buf_cap`, `mw_sha256_compress_blocks`) so each `IncrementalSha256` instance keeps its own 32-byte `Int32Array(8)` state and 64-byte remainder in JS, supporting unlimited concurrent hashers with zero slot exhaustion and zero `.dispose()` lifecycle burden while accelerating all multi-block updates (`>= 256` bytes) in 256 KiB WASM batches.
- Verify bit-for-bit NIST FIPS 180-4 and SHAVS parity against `node:crypto` OpenSSL SHA-256 and pure-TS `IncrementalSha256({ useWasm: false })`, including chunk sizes `1 B` through `4 MiB`, block-padding boundaries (`0, 1, 55, 56, 57, 63, 64, 65, 119, 120, 128`), non-destructive idempotent `digestHex()`, and `> 4 GiB`-safe 64-bit length accounting.

---

## 4. Consequences

- Resolves [gmAnthony/Moonwater#141](https://github.com/gmAnthony/Moonwater/issues/141) with **0 new external Rust or JS dependencies**, **0 WASM host imports**, and **0 protected-contract edits**.
- Automatically accelerates both `@moonwater/wasm` and `moonwater.dev` (`web/src/workbench/sha256.ts` re-exports `IncrementalSha256` directly from `@moonwater/wasm`).
