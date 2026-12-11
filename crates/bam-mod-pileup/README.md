# `moonwater-bam-mod-pileup` (`moonwater.bam-mod-pileup` v0.1.0)

Exact streaming SAMv1 §1.7 `MM`/`ML` BAM base-modification pileup microtool (`#![forbid(unsafe_code)]`, optional read-only format adapter reusing `moonwater-bamio` / ADR-0004 `flate2 1.1.11` with **zero new external crates**).

## Contract

- Specification: [`specs/tools/bam-mod-pileup-v1.md`](../../specs/tools/bam-mod-pileup-v1.md)
- Numerical profile: `Exact` (exact `u128` 6-decimal `round-half-to-even` `modFraction`; identical bytes across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`)
- License: `MIT OR Apache-2.0`

## Output Schema (8-column BED3+ TSV)

```text
chrom	start	end	modFraction	validCov	modCount	unmodCount	strand
```

Column 4 (`modFraction`) pipes directly into `moonwater.bed-map` (`valueColumn: 4`, e.g. `operation: "threshold_call"`, `callThreshold: "0.5"`, `dropEmpty: true`).

## Usage

```bash
# Unified CLI
moonwater run moonwater.bam-mod-pileup \
  --config '{"base":"C","modCodes":["m"]}' \
  --input sample-mods.bam

# Combine 5mC + 5hmC probabilities per read/position (matching modkit --convert h m)
moonwater run moonwater.bam-mod-pileup \
  --config '{"base":"C","modCodes":["m","h"]}' \
  --input sample-mods.bam

# Standalone binary
cargo run -p moonwater-bam-mod-pileup -- --mod-codes m,h sample-mods.bam
```
