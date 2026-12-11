# `moonwater-bed-map`

Exact, zero-dependency, `#![forbid(unsafe_code)]` 2-input genomic interval
value mapping and aggregation microtool (`moonwater.bed-map` v0.1.0).

Accepts two unsorted plain-text BED3+ inputs (`targets` and `values`) and
emits `<verbatim_target_bed_columns>\t<aggregate>\n` in exact `targets` input
order using exact base-10 decimal arithmetic (zero IEEE 754 float drift) and
an implicit static augmented interval tree:

- `count`: exact integer count (`0`, `1`, `2`, ...)
- `sum`: exact base-10 sum formatted to 6 decimal places (`round-half-to-even`)
- `mean`: exact arithmetic mean formatted to 6 decimal places (`round-half-to-even`)
- `median`: exact median (midpoint of middle two for even counts) formatted to 6 decimal places (`round-half-to-even`)
- `min`: exact minimum formatted to 6 decimal places (`round-half-to-even`)
- `max`: exact maximum formatted to 6 decimal places (`round-half-to-even`)
- `threshold_call`: exact rational `sum / count >= callThreshold` (`"1"` or `"0"`)

## Usage

```bash
cargo run -p moonwater-bed-map -- -a targets.bed -b values.bed -o mean -c 4
cargo run -p moonwater-bed-map -- -a targets.bed -b values.bed -o threshold_call --call-threshold 0.5 --drop-empty
cargo run -p moonwater-bed-map -- -a targets.bed -b values.bed -o count
```

Or through the unified `moonwater` CLI:

```bash
moonwater run moonwater.bed-map \
  --config '{"operation":"mean","valueColumn":4,"callThreshold":"0.5","emptyValue":".","dropEmpty":false,"chromMismatchPolicy":"reject"}' \
  --input-port targets=targets.bed \
  --input-port values=values.bed
```

See [specs/tools/bed-map-v1.md](../../specs/tools/bed-map-v1.md) for the full
scientific contract.

## License

Dual-licensed under `MIT OR Apache-2.0`.
