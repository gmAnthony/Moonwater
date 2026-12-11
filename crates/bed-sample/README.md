# `moonwater-bed-sample`

Exact, zero-dependency, `#![forbid(unsafe_code)]` single-pass reservoir sampler
for plain-text BED3+ intervals (`moonwater.bed-sample` v0.1.0).

Uses **Algorithm R**, exact 64-bit **SplitMix64** (matching `moonwater.redact`),
and **Lemire's unbiased `u128` rejection method** (zero floating-point math) to
sample `sampleSize` intervals uniformly without replacement in `O(sampleSize)`
memory while preserving all BED3+ columns verbatim.

## Usage

```bash
cargo run -p moonwater-bed-sample -- --sample-size 4 --seed 42 < probes.bed
cargo run -p moonwater-bed-sample -- --sample-size 4 --seed 42 --order shuffled probes.bed
cargo run -p moonwater-bed-sample -- --sample-size 20 --seed 42 --when-fewer reject probes.bed
```

Or through the unified `moonwater` CLI:

```bash
moonwater run moonwater.bed-sample \
  --config '{"order":"input","sampleSize":4,"seed":42,"whenFewer":"keep_all"}' \
  --input probes.bed
```

See [specs/tools/bed-sample-v1.md](../../specs/tools/bed-sample-v1.md) for the
full scientific contract.

## License

Dual-licensed under `MIT OR Apache-2.0`.
