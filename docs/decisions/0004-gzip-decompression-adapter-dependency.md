# ADR-0004: Approved Optional Adapter Dependency for RFC 1952 Gzip / BGZF Decompression

- **Date:** 2026-12-08
- **Status:** Accepted
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/gzip-decompress`, `crates/gzip-decompress-wasm`, `crates/cli`, and `scripts/ci/check-deps.py`
- **Constitutional basis:** `CONSTITUTION.md` Article 10 (External Dependencies — Optional Adapter Classification)

## Context

Real-world bioinformatics FASTA, FASTQ, and BED datasets are overwhelmingly
distributed as RFC 1952 gzip or multi-member BGZF (`.fa.gz`, `.fq.gz`,
`.bed.gz`). Moonwater's scientific-core parsers (`moonwater-seqio`,
`moonwater-bedio`) and core microtools (`seq-*`, `bed-*`) intentionally reject
compressed streams at byte offset 0 and remain strictly zero-dependency so they
stay small, auditable, and copy-pasteable.

Constitution Article 10 explicitly anticipates this boundary:

> Only consider an external dependency when replicating the needed capability
> cleanly would require more than a few days of focused engineering or involves
> specialized, high-risk machinery (for example, DEFLATE/BGZF decompression...).
> Classify dependencies separately: **Shipped core** (zero dependencies by
> default) vs. **Optional adapter** (CLI wrappers, decompression shims...).

Implementing RFC 1951 DEFLATE inflation, Huffman tree decoding, CRC32
verification, and RFC 1952 multi-member/BGZF framing from scratch would add
high-risk codec maintenance burden with no scientific benefit over a minimal,
battle-tested pure-Rust decoder.

## Decision

1. **Keep all scientific-core crates strictly zero-dependency**, enforced
   mechanically in CI by `scripts/ci/check-deps.py`:
   - `moonwater-seqio`, `moonwater-bedio`, `moonwater-wasm-abi`, `calibration`,
     and all `moonwater-seq-*` / `moonwater-bed-*` crates MUST have **0**
     external crates in their transitive dependency closure.
2. **Approve `flate2` (`default-features = false, features = ["rust_backend"]`)**
   strictly as an **Optional Adapter** dependency for
   `moonwater-gzip-decompress` (and its thin WASM/CLI wrappers
   `moonwater-gzip-decompress-wasm` and `moonwater-cli`).

## Dependency Inventory (Constitution Article 10)

Resolved exact transitive closure pinned in `Cargo.lock` (6 pure-Rust crates, 0 C dependencies, 0 build scripts requiring C compilers):

| Crate | Pinned Version | License | Role |
| --- | --- | --- | --- |
| `flate2` | `1.1.11` | `MIT OR Apache-2.0` | RFC 1952 single- and multi-member gzip / BGZF `MultiGzDecoder` streaming wrapper (`default-features = false, features = ["rust_backend"]`) |
| `miniz_oxide` | `0.9.1` | `MIT OR Zlib OR Apache-2.0` | Pure-Rust RFC 1951 DEFLATE inflation engine (`#![forbid(unsafe_code)]`) |
| `crc32fast` | `1.5.6` | `MIT OR Apache-2.0` | IEEE CRC32 trailer verification (SIMD on native x86/aarch64, pure Rust on WASM) |
| `adler2` | `2.0.1` | `0BSD OR MIT OR Apache-2.0` | Pure-Rust Adler-32 checksum used by `miniz_oxide` |
| `simd-adler32` | `0.3.10` | `MIT` | Optional Adler-32 helper pulled by `miniz_oxide` default features |
| `cfg-if` | `1.0.5` | `MIT OR Apache-2.0` | Macro helper used by `crc32fast` |

- **Targets verified:** native (`x86_64-unknown-linux-gnu`), `wasm32-unknown-unknown` (`moonwater_gzip_decompress_wasm.wasm` = `122,091 B` under `opt-level = "z"`, **0 host imports**), and `wasm32-wasip1` (under Node WASI).
- **Build requirements:** standard Rust toolchain only (`MSRV 1.67.0` for `flate2`; Moonwater pins `1.97.0`). No `cc`, `cmake`, or system `libz`.
- **Security & maintenance history:** `flate2` (maintained by `rust-lang`/`flate2-rs`) and `miniz_oxide` (maintained by `Frommi`, widely audited and fuzzed via OSS-Fuzz/cargo-fuzz across the Rust ecosystem) are the standard pure-Rust DEFLATE stack. Memory exhaustion from decompression bombs is mitigated in `moonwater-gzip-decompress` via an explicit incremental `max_output_bytes` execution limit (default 1 GiB native, 10 MiB browser WASM).

## Alternatives Considered

1. **Browser `DecompressionStream('gzip')` + CLI-only adapter:** Would avoid
   shipping DEFLATE in WASM, but cannot compose as a portable `moonwater-abi-v1`
   recipe step and exhibits browser-specific inconsistencies on concatenated
   multi-member BGZF streams.
2. **Direct `miniz_oxide` + hand-written RFC 1952 framing:** Saves 3 tiny crates
   (`flate2`, `crc32fast`, `cfg-if`), but shifts RFC 1952 header flag parsing
   (`FEXTRA`, `FNAME`, `FCOMMENT`, `FHCRC`, BGZF `BC` subfields, multi-member
   concatenation, and CRC32/ISIZE trailer validation) into custom code.
3. **C `libz` / `zlib-ng` / `zlib-rs` backends:** C backends break zero-C-toolchain
   WASM portability; `zlib-rs` uses substantial `unsafe` code across inflation.

## Replacement / Fork Strategy

All `flate2` calls are isolated behind a single streaming function
(`moonwater_gzip_decompress::decompress` in `crates/gzip-decompress/src/lib.rs`).
No `flate2` types appear in Moonwater's public API. If `flate2` or `miniz_oxide`
ever becomes unmaintained or fails audit, the backend can be swapped or forked
behind `decompress` without altering the tool contract, CLI, WASM ABI, or any
downstream scientific-core crate.
