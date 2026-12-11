# `moonwater-bed-nuc` (`moonwater.bed-nuc` v0.1.0)

Exact 2-input genomic interval nucleotide composition profiler over plain-text
BED3+ intervals (`intervals`) and a plain-text FASTA reference (`reference`),
preserving input row order and all extra BED columns verbatim while appending
10 exact tab-separated columns (`atFraction`, `gcFraction`, `aCount`, `cCount`,
`gCount`, `tCount`, `nCount`, `otherCount`, `maskedCount`, `seqLen`).

- **Contract:** [`specs/tools/bed-nuc-v1.md`](../../specs/tools/bed-nuc-v1.md)
- **Numerical profile:** `Exact` (`u128` `round-half-to-even` to 6 decimal places; zero IEEE 754 floats)
- **Safety:** `#![forbid(unsafe_code)]`
- **Dependencies:** `moonwater-bedio`, `moonwater-seqio` (internal workspace crates; 0 external dependencies)
- **License:** `MIT OR Apache-2.0`
- **Scientific validation:** `not-provided` (component conformance only)

## Quick usage

```bash
# Standalone CLI (default gcDenominator=total)
cargo run -p moonwater-bed-nuc -- \
  --intervals crates/bed-nuc/fixtures/intervals.bed \
  --reference crates/bed-nuc/fixtures/reference.fa

# ACGT-only denominator (emits `.` on all-N intervals)
cargo run -p moonwater-bed-nuc -- \
  --intervals crates/bed-nuc/fixtures/intervals.bed \
  --reference crates/bed-nuc/fixtures/reference.fa \
  --gc-denominator acgt

# Unified Moonwater CLI (subcommand or schema-driven `run`)
cargo run -p moonwater-cli -- bed-nuc \
  --intervals crates/bed-nuc/fixtures/intervals.bed \
  --reference crates/bed-nuc/fixtures/reference.fa

cargo run -p moonwater-cli -- run moonwater.bed-nuc \
  --config '{"gcDenominator":"total","chromMismatchPolicy":"reject"}' \
  --input-port intervals=crates/bed-nuc/fixtures/intervals.bed \
  --input-port reference=crates/bed-nuc/fixtures/reference.fa
```

## Verification

```bash
cargo test -p moonwater-bed-nuc -p moonwater-bed-nuc-wasm
python3 validation/bed-nuc/verify_reference.py --require-bedtools
```
