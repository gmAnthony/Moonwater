# `moonwater-seq-trim` (`moonwater.seq-trim` v0.1.0)

Explicit, deterministic plain-text FASTQ trimmer with zero hidden heuristics,
100% closed-form integer arithmetic, fail-closed Phred validation, and
ADR-0006 deterministic `--threads <N>` parallelism.

- **Contract:** [`specs/tools/seq-trim-v1.md`](../../specs/tools/seq-trim-v1.md) (Numerical profile: `Exact`)
- **License:** `MIT OR Apache-2.0`
- **Dependencies:** `moonwater-seqio` (internal; 0 external dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **Targets:** native, `wasm32-wasip1`, and `wasm32-unknown-unknown` (via `crates/seq-trim-wasm`)

## Copy-paste usage

`crates/seq-trim/src/lib.rs` is designed to be inspected and copied directly
into your own codebase, or vendored offline via:

```bash
moonwater vendor moonwater.seq-trim --out ./vendor
```

## CLI usage

```bash
cargo run -p moonwater-seq-trim -- \
  --phred-offset 33 \
  --adapter-3-prime AGATCGGAAG \
  --quality-trim-mode mott \
  --quality-threshold 20 \
  --min-length 20 < reads.fq

moonwater run moonwater.seq-trim \
  --config '{"phredOffset":33,"adapter3Prime":"AGATCGGAAG","qualityTrimMode":"mott","qualityThreshold":20,"minLength":20}' \
  --threads 4 --input reads.fq
```
