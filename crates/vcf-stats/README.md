# `moonwater-vcf-stats`

Exact, zero-dependency, `#![forbid(unsafe_code)]` streaming VCF 4.x variant
summary statistics microtool (`moonwater.vcf-stats` v0.1.0).

Streams plain-text VCF 4.x input in `O(L_max + C)` memory and computes exact
integer genome-wide and per-chromosome variant statistics (`sampleCount`,
`chromCount`, `recordCount`, `passCount`, `snpCount`, `tsCount`, `tvCount`,
`indelCount`, `mnpCount`, `multiallelicCount`, `otherCount`, and ASCII-sorted
`chromosomes`) as canonical UTF-8 JSON with zero floating-point drift.

## Usage

```bash
cargo run -p moonwater-vcf-stats -- < variants.vcf
cargo run -p moonwater-vcf-stats -- --human variants.vcf
```

Or through the unified `moonwater` CLI:

```bash
moonwater run moonwater.vcf-stats --config '{}' --input variants.vcf
```

See [specs/tools/vcf-stats-v1.md](../../specs/tools/vcf-stats-v1.md) for the
full scientific contract.

## License

Dual-licensed under `MIT OR Apache-2.0`.
