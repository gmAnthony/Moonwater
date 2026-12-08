# `moonwater-bed-merge`

Exact, zero-dependency, `#![forbid(unsafe_code)]` genomic interval sorter and
merger (`moonwater.bed-merge` v0.1.0).

Accepts unsorted plain-text BED3+ input, sorts deterministically by
`(chrom ASCII lexicographical, start asc, end asc)`, and merges overlapping,
book-ended, or within-`distance` intervals on the same chromosome into canonical
plain-text BED3 (`chrom\tstart\tend\n`).

## Usage

```bash
cargo run -p moonwater-bed-merge -- --distance 0 < intervals.bed
cargo run -p moonwater-bed-merge -- --distance 100 intervals.bed
```

Or through the unified `moonwater` CLI:

```bash
moonwater run moonwater.bed-merge --config '{"distance":0}' --input intervals.bed
```

See [specs/tools/bed-merge-v1.md](../../specs/tools/bed-merge-v1.md) for the
full scientific contract.

## License

Dual-licensed under `MIT OR Apache-2.0`.
