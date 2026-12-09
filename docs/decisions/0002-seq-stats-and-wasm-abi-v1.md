# ADR-0002: `moonwater.seq-stats` v0.1.0 Contract and `moonwater-abi-v1` Unsafe FFI Boundary

- **Date:** 2026-12-07
- **Status:** Accepted
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/wasm-abi`, `crates/seq-stats`, `crates/seq-stats-wasm`, and `web/` workbench `moonwater-abi-v1` adapter

## Decisions

1. **Approved tool contract (`specs/tools/seq-stats-v1.md`)**:
   - Explicit `format: "fasta" | "fastq"` scientific configuration (automatic
     format detection is deferred to a separate composable microtool).
   - 100% `Exact` canonical JSON output using exact integer counts
     (`recordCount`, `emptyRecordCount`, `totalBases`, `minLength`, `maxLength`,
     `n50`, `l50`, `gcBases`, `calledBases`, `baseCounts.{a,c,g,t,u,n,other}`)
     and explicit `null` for undefined summary statistics (`minLength`/`maxLength`
     when `recordCount == 0`; `n50`/`l50` when `totalBases == 0`).
   - Exact integer N50/L50 (`2 * cum >= totalBases` in `u128`), with explicit
     `max_record_bytes` and `max_records` execution limits.
   - Derived floating-point helpers (`mean_length`, `gc_fraction_total`,
     `gc_fraction_called`) exposed on the Rust `Stats` struct and optional CLI
     `--human` output without altering the exact canonical JSON schema.
2. **Approved WASM ABI (`specs/types/moonwater-abi-v1.md`) and isolated `unsafe` boundary (Constitution Article 11)**:
   - Zero-import (`{}`) dynamic linear-memory ABI (`mw_abi_version`, `mw_alloc`,
     `mw_dealloc`, `mw_execute`, `mw_output_ptr`, `mw_output_len`) with
     structured JSON errors (status codes `0`, `2`, `3`, `4`).
   - Approved one small, shared `unsafe` FFI boundary in `crates/wasm-abi`
     subject to the safety invariants documented in
     `specs/types/moonwater-abi-v1.md`, allowing `crates/seq-stats` and future
     microtools to remain `#![forbid(unsafe_code)]`.
