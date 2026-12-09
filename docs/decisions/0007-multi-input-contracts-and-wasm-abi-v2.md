# ADR-0007: Multi-Input Tool Contracts, `moonwater-abi-v2`, and `moonwater.bed-intersect` v0.1.0

- **Date:** 2026-12-09
- **Status:** Accepted
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/wasm-abi`, `crates/bed-intersect`, `crates/bed-intersect-wasm`, `crates/cli`, `scripts/seal-catalog.mjs`, and `web/` catalog & browser workbench

## Context

Moonwater's first 11 microtools each consume a single input stream and emit a
single output stream, executing over `moonwater-abi-v1` (ADR-0002) in the
browser and `--input <PATH>` (or stdin) in the unified `moonwater` CLI.

Real genomic workflows require multi-input operations—starting with interval
intersection (`moonwater.bed-intersect` taking two BED3+ streams `a` and `b`).
Extending Moonwater to multi-input microtools must preserve 100% backward
compatibility with all existing `moonwater-abi-v1` tools, maintain zero external
dependencies in all shipped scientific-core crates (Constitution Article 10),
and avoid introducing any new `unsafe` code outside the single reviewed FFI
boundary in `crates/wasm-abi` (Constitution Article 11).

## Decisions

1. **Preserve `moonwater-abi-v1` untouched:**
   - All 11 existing single-input microtools continue exporting `moonwater-abi-v1`
     (`mw_abi_version() == 1`) with zero changes to their ABI, CLI invocation,
     or sealed catalog schema (`Example.input`).

2. **Introduce `moonwater-abi-v2` (`specs/types/moonwater-abi-v2.md`) in `crates/wasm-abi`:**
   - Uses the exact same 6 linear-memory exports (`memory`,
     `mw_abi_version() -> 2`, `mw_alloc`, `mw_dealloc`,
     `mw_execute(inputs_ptr, inputs_len, config_ptr, config_len) -> u32`,
     `mw_output_ptr`, `mw_output_len`), zero host imports (`{}`), and exact same
     status codes (`0 = OK`, `2 = INPUT_ERROR`, `3 = CONFIG_ERROR`,
     `4 = LIMIT_ERROR`).
   - Encodes named input ports in `inputs_ptr..inputs_ptr + inputs_len` using a
     canonical little-endian binary envelope with ports sorted in strictly
     ascending UTF-8 byte order:
     - `u32_le port_count`
     - Repeated `port_count` times: `u32_le name_len`, `u8[name_len] port_name`
       (non-empty valid UTF-8), `u32_le data_len`, `u8[data_len] port_bytes`.
     - No trailing bytes permitted.
   - `encode_multi_inputs` and `decode_multi_inputs` are pure safe Rust with
     checked arithmetic; `execute_abi_v2` reuses `crates/wasm-abi`'s single
     existing `borrow_host_slice` boundary with no new `unsafe` invariants.
   - Any framing, truncation, trailing-byte, empty/non-UTF-8 name, duplicate,
     or unsorted-port violation returns `STATUS_CONFIG = 3` with structured JSON.

3. **Approve `moonwater.bed-intersect` v0.1.0 (`specs/tools/bed-intersect-v1.md`):**
   - Exact numerical profile, `#![forbid(unsafe_code)]`, zero external
     dependencies (`moonwater-bedio` internal only), dual-licensed
     `MIT OR Apache-2.0`.
   - Two required input ports (`a`, `b`, both `semantic.intervals.plain-text-bed3`)
     and one output port (`intersected`, `semantic.intervals.plain-text-bed3`,
     `policy.exact.raw-bytes`).
   - Strict JSON configuration with `mode: "intersect" | "keep-a" | "exclude-a"`
     (default `"intersect"`), fully permutation-invariant and deterministic
     under ascending ASCII chromosome order (`chrom.as_bytes()`).

4. **Unified CLI named-port execution (`--input-port <NAME>=<PATH>`):**
   - `moonwater run <tool-id>` accepts repeatable `--input-port <name>=<PATH>`.
   - Multi-input tools require all declared required ports via `--input-port`,
     permit at most one port to read stdin (`-`), and reject `--input`,
     missing/unknown/duplicate ports, or `--decompress` with `EXIT_CONFIG = 3`.
   - Single-input tools keep `--input` and stdin unchanged (and also accept a
     matching `--input-port <port>=<PATH>` when `--input` is omitted).

5. **Additive catalog & browser workbench multi-input support:**
   - Sealed catalog `Example` records support either single-input `input: Asset`
     (unchanged for all v1 tools) or multi-input `inputs: Record<string, Asset>`
     validated against `tool.inputs`, with canonical `fixtureSha256 =
     sha256(utf8(canonicalJson({ [port]: asset.sha256 })))`.
   - `web/` registers `MoonwaterAbiV2Adapter` (`moonwater-abi-v2`) in the
     isolated execution worker and renders per-port fixture/upload controls on
     multi-input tool pages.

## Consequences

- Multi-input scientific tools can ship end-to-end across Rust core, standalone
  CLI, unified `moonwater` CLI, offline `moonwater vendor`, WASM/browser
  workbench, and catalog sealing with zero new external dependencies.
- Future multi-input tools (for example, BED subtract/closest, paired-end
  FASTQ operations, or region-masked VCF filtering) reuse `moonwater-abi-v2`,
  `--input-port`, and `Example.inputs` directly.
