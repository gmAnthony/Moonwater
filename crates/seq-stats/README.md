# moonwater-seq-stats

Exact streaming summary statistics for plain-text FASTA and FASTQ inputs, built
on [`moonwater-seqio`](../seqio/README.md).

- **Contract:** [`specs/tools/seq-stats-v1.md`](../../specs/tools/seq-stats-v1.md)
- **Numerical profile:** `Exact` (canonical JSON contains exact non-negative
  integers and explicit `null` for undefined summary statistics)
- **Dependencies:** `moonwater-seqio` (internal workspace crate; 0 external
  dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **License:** `MIT OR Apache-2.0`

## Complexity

| Dimension | Bound | Notes |
| --- | --- | --- |
| Time | `O(B + R log R)` | Linear scan over all bytes plus in-place unstable sort of per-record lengths for exact N50/L50 |
| Space (RAM) | `O(L_max + R)` | One reused record buffer (bounded by `max_record_bytes`) plus `8 bytes × R` for exact N50/L50 (~400 MiB at 50M records; bounded by `max_records`) |

Variables: `B` = total input bytes, `R` = number of records, `L_max` = largest single record in bytes. (Analytical scaling contract; not a measured benchmark.)

## Library usage (copy-pasteable)

```rust
use moonwater_seq_stats::{compute_stats, Config, Format, Limits};

let input: &[u8] = b">contig1\nGGCCNN\n>contig2\nACGT\n";
let stats = compute_stats(input, &Config::new(Format::Fasta), &Limits::default())?;
assert_eq!(stats.record_count, 2);
assert_eq!(stats.total_bases, 10);
assert_eq!(stats.n50, Some(6));
assert_eq!(stats.l50, Some(1));
assert_eq!(stats.gc_bases, 6);
assert_eq!(stats.called_bases, 8);
```

## CLI usage

```bash
# Canonical exact JSON (default)
cargo run -p moonwater-seq-stats -- --format fasta sample.fa

# Human-readable table with derived mean length and GC% (total and ACGTU)
cargo run -p moonwater-seq-stats -- --format fastq --human sample.fq
```

## Targets and verification

```bash
cargo test -p moonwater-seq-stats
cargo build --release --target wasm32-unknown-unknown -p moonwater-seq-stats-wasm
CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs" \
  cargo test --target wasm32-wasip1 -p moonwater-seq-stats
```
