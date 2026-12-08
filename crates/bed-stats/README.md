# `moonwater-bed-stats`

Exact, zero-dependency, `#![forbid(unsafe_code)]` genomic interval summary
statistics microtool (`moonwater.bed-stats` v0.1.0).

Accepts unsorted plain-text BED3+ input and computes exact integer genome-wide
and per-chromosome statistics (`intervalCount`, `totalBases`, `mergedBases`,
`mergedIntervalCount`, `chromCount`, `minLength`, exact discrete lower
`medianLength`, `maxLength`, and sorted `chromosomes`) as canonical UTF-8 JSON.

## Usage

```bash
cargo run -p moonwater-bed-stats -- < intervals.bed
cargo run -p moonwater-bed-stats -- --human intervals.bed
```

Or through the unified `moonwater` CLI:

```bash
moonwater run moonwater.bed-stats --config '{}' --input intervals.bed
```

See [specs/tools/bed-stats-v1.md](../../specs/tools/bed-stats-v1.md) for the
full scientific contract.

## License

Dual-licensed under `MIT OR Apache-2.0`.
