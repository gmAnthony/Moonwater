# moonwater-seq-filter

Exact $O(1)$-record-memory streaming FASTA and FASTQ filter microtool built on
[`moonwater-seqio`](../seqio/README.md).

- **Contract:** [`specs/tools/seq-filter-v1.md`](../../specs/tools/seq-filter-v1.md)
- **Numerical profile:** `Exact` (`policy.exact.raw-bytes`)
- **Dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **License:** `MIT OR Apache-2.0`

## CLI usage and composition

```bash
# Filter contigs >= 5 bp with at most 2 N bases, then pipe directly into seq-stats
cargo run -p moonwater-seq-filter -- \
  --format fasta --min-length 5 --max-n-bases 2 sample.fa \
| cargo run -p moonwater-seq-stats -- --format fasta
```

## Targets and verification

```bash
cargo test -p moonwater-seq-filter
cargo build --release --target wasm32-unknown-unknown -p moonwater-seq-filter-wasm
CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs" \
  cargo test --target wasm32-wasip1 -p moonwater-seq-filter
```
