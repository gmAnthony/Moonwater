# `moonwater-seq-kmer` (`moonwater.seq-kmer` v0.1.0)

Exact, zero-dependency 2-bit-packed DNA/RNA canonical $k$-mer counter
($1 \le k \le 31$) for plain-text FASTA and FASTQ.

- **Contract:** [`specs/tools/seq-kmer-v1.md`](../../specs/tools/seq-kmer-v1.md) (Numerical profile: `Exact`)
- **License:** `MIT OR Apache-2.0`
- **Dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **Targets:** native, `wasm32-wasip1`, and `wasm32-unknown-unknown` (via `crates/seq-kmer-wasm`)

## Complexity (analytical)

| Metric | Bound | Variables |
| --- | --- | --- |
| Time | `O(B + U log U)` | `B` = total input bytes (rolling 2-bit updates run in `O(1)` per base); `U` = distinct valid `k`-mers observed (final lexicographical sort) |
| Space (RAM) | `O(L_max + U)` | `L_max` = largest single record in bytes (reused buffer bounded by `max_record_bytes`); `U` = distinct `k`-mers stored (`<= min(total_kmers, 4^k)`, bounded by `max_distinct_kmers`) |

*Analytical scaling contract derived from the algorithm in `src/lib.rs`, not a measured benchmark.*

## Copy-paste adoption (`shadcn/ui` style)

Copy `src/lib.rs` directly or run:

```bash
moonwater copy moonwater.seq-kmer --to ./src/moonwater --with-seqio --with-tests
```

If you modify the copied source, update its provenance notice because upstream
Moonwater conformance evidence applies only to the unmodified `0.1.0` source.

## CLI usage

```bash
# Canonical JSON output (default)
cargo run -p moonwater-seq-kmer -- --format fasta --k 3 < crates/seq-kmer/fixtures/sample-dna.fa

# Or via the unified agent-friendly CLI
moonwater run moonwater.seq-kmer \
  --config '{"format":"fasta","alphabet":"dna","k":21,"canonical":true,"ambiguousBasePolicy":"skip","minCount":1}' \
  --input contigs.fa
```
