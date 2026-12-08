# `moonwater-seq-revcomp` (`moonwater.seq-revcomp` v0.1.0)

Exact, zero-dependency, $O(1)$-record-memory streaming DNA/RNA reverse-complement
microtool for plain-text FASTA and FASTQ.

- **Contract:** [`specs/tools/seq-revcomp-v1.md`](../../specs/tools/seq-revcomp-v1.md) (Numerical profile: `Exact`)
- **License:** `MIT OR Apache-2.0`
- **Dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **Targets:** native, `wasm32-wasip1`, and `wasm32-unknown-unknown` (via `crates/seq-revcomp-wasm`)

## Complexity (analytical)

| Metric | Bound | Variables |
| --- | --- | --- |
| Time | `O(B)` | `B` = total input bytes (single pass with in-place complement and reversal) |
| Space (RAM) | `O(L_max)` | `L_max` = largest single record in bytes (`O(1)` records in memory using one reused record buffer bounded by `max_record_bytes`) |

*Analytical scaling contract derived from the algorithm in `src/lib.rs`, not a measured benchmark.*

## Copy-paste adoption (`shadcn/ui` style)

`src/lib.rs` is a single self-contained module using only `moonwater-seqio`.
Copy it directly—or run `moonwater copy moonwater.seq-revcomp --to ./src/moonwater --with-seqio --with-tests`.
If you modify the copied file, update its provenance notice because upstream
Moonwater conformance evidence applies only to the unmodified `0.1.0` source.

## CLI usage

```bash
# Reverse-complement DNA FASTA
cargo run -p moonwater-seq-revcomp -- --format fasta --alphabet dna < input.fa

# Reverse-complement RNA FASTQ (reverses qualities in lockstep)
moonwater run moonwater.seq-revcomp \
  --config '{"format":"fastq","alphabet":"rna","unknownBytePolicy":"reject","lineWidth":0}' \
  --input reads.fq
```
