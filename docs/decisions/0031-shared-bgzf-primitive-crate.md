# ADR-0031: Shared Horizontal `moonwater-bgzf` Primitive Crate

- **Date:** 2026-12-27
- **Status:** Accepted
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/bgzf/`, `crates/bamio/`, `crates/bcfio/`, `crates/bgzf-compress/`, `crates/cli/src/vendor.rs`, `scripts/ci/check-deps.py`, `scripts/seal-catalog.mjs`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts), 10 (Strong Self-Containment), and 11 (`#![forbid(unsafe_code)]`)

## 1. Context

Following ADR-0012 (`moonwater-bamio`, `moonwater-bgzf-compress`) and ADR-0019 (`moonwater-bcfio`), SAMv1 §4.1 BGZF framing had two structural issues:

1. **Sideways plumbing coupling (`bcfio -> bamio`):** `crates/bcfio` (variant binary I/O) depended on `crates/bamio` (alignment binary I/O, CIGAR, auxiliary tags, `.bai`/`.tbi`/`.csi` indexing) solely to reuse `BgzfWriter` and 3 BGZF constants. Vendoring `moonwater.bcf-to-vcf` or `moonwater.vcf-to-bcf` via `moonwater vendor` therefore dragged in the entire 264 KiB `moonwater-bamio` crate.
2. **Triplicated BGZF framing & parallel codecs:** `crates/bamio/src/reader.rs` and `crates/bcfio/src/reader.rs` each maintained separate copies of `PrefixedBgzfReader` (rolling 28-byte EOF tail window) and parallel BGZF block inflaters, while `crates/bgzf-compress/src/lib.rs` maintained a third copy of BGZF block framing and parallel BGZF deflation.

## 2. Decision

Extract a focused horizontal primitive crate, **`crates/bgzf` (`moonwater-bgzf` `1.0.0`)**, owning:

- SAMv1 §4.1 constants (`BGZF_EOF_BLOCK`, `BGZF_MAX_ISIZE`, `BGZF_MAX_BLOCK_SIZE`, `DEFAULT_COMPRESSION_LEVEL`, `MAX_COMPRESSION_LEVEL`) and §4.1.1 `VirtualOffset` (`coffset << 16 | uoffset`).
- Low-level BGZF block probing, framing validation, single-block inflation (`inflate_bgzf_block`), and deterministic single-chunk/byte-slice compression (`compress_bgzf_chunk_into`, `compress_bgzf_bytes_into`).
- Streaming `BgzfWriter<W>` (single-threaded and deterministic parallel native deflation, with exact `BgzfWriteStats`).
- Streaming `BgzfStreamDecoder<R>` (`PrefixedBgzfReader`, rolling 28-byte EOF detection, deterministic parallel BGZF block inflation on native targets, automatic fallback to `MultiGzDecoder` on plain gzip or `wasm32`).

### Dependency DAG after ADR-0031

- `moonwater-bamio` -> `moonwater-bgzf` (re-exporting all existing `1.0.0` public BGZF symbols for 100% API compatibility)
- `moonwater-bcfio` -> `moonwater-bgzf` (**sideways `moonwater-bamio` dependency removed**)
- `moonwater-bgzf-compress` -> `moonwater-bgzf` (reusing `BgzfWriter` directly for both single-threaded and parallel BGZF compression)

## 3. Constitutional & Verification Constraints

- **0 new external dependencies** (Article 10): `moonwater-bgzf` reuses only the exact ADR-0004 pinned `flate2 1.1.11` (`default-features = false, features = ["rust_backend"]`) already allowlisted in `scripts/ci/check-deps.py`.
- **`#![forbid(unsafe_code)]`** enforced across `crates/bgzf` (Article 11).
- **Zero scientific or byte-level behavior changes:** all existing `1.0.0` BAM, BCF, and BGZF outputs, compression levels (ADR-0029), receipts (ADR-0008), and public library exports remain bit-for-bit identical across native, `wasm32-wasip1`, and `wasm32-unknown-unknown`.
- **`moonwater vendor`:** vendoring `bcf-to-vcf` or `vcf-to-bcf` emits `moonwater-bgzf`, `moonwater-bcfio`, and `moonwater-vcfio` without `moonwater-bamio`.
