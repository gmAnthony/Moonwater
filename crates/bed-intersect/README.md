# `moonwater-bed-intersect`

Exact, zero-dependency, `#![forbid(unsafe_code)]` 2-input genomic interval
intersection and overlap filtering microtool (`moonwater.bed-intersect` v0.1.0).

Accepts two unsorted plain-text BED3+ inputs (`a` and `b`) and emits canonical
sorted plain-text BED3 (`chrom\tstart\tend\n`) in one of three exact modes:

- `intersect`: canonical disjoint `union(A) ∩ union(B)`
- `keep-a`: sorted raw `A` intervals overlapping at least one interval in `B` (each matching `A` record emitted once)
- `exclude-a`: sorted raw `A` intervals overlapping no interval in `B`

## Usage

```bash
cargo run -p moonwater-bed-intersect -- -a a.bed -b b.bed --mode intersect
cargo run -p moonwater-bed-intersect -- -a a.bed -b b.bed --mode keep-a
cargo run -p moonwater-bed-intersect -- -a a.bed -b b.bed --mode exclude-a
```

Or through the unified `moonwater` CLI:

```bash
moonwater run moonwater.bed-intersect \
  --config '{"mode":"intersect"}' \
  --input-port a=a.bed \
  --input-port b=b.bed
```

See [specs/tools/bed-intersect-v1.md](../../specs/tools/bed-intersect-v1.md) for
the full scientific contract.

## License

Dual-licensed under `MIT OR Apache-2.0`.
