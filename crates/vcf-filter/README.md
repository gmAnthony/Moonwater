# `moonwater-vcf-filter`

Exact, zero-dependency, `#![forbid(unsafe_code)]` streaming VCF 4.x variant
record filter microtool (`moonwater.vcf-filter` v0.1.0).

Streams plain-text VCF 4.x input in `O(H + L_max)` memory, preserving all
validated `##` meta-information lines and the `#CHROM` header verbatim
(normalized to `\n`) and emitting matching data rows verbatim in original
input order. Evaluates `QUAL >= minQual` with exact arbitrary-precision
base-10 decimal comparison (zero floating-point drift).

## Usage

```bash
cargo run -p moonwater-vcf-filter -- --pass-only --biallelic-only --min-qual 30 --missing-qual drop < variants.vcf
```

Or through the unified `moonwater` CLI:

```bash
moonwater run moonwater.vcf-filter \
  --config '{"biallelicOnly":true,"chrom":"","minQual":30,"missingQualPolicy":"drop","passOnly":true,"variantType":"all"}' \
  --input variants.vcf
```

Or compose with `moonwater.vcf-stats` via the curated two-step recipe:

```bash
moonwater run-recipe recipes/vcf-filter-and-stats.json --input variants.vcf
```

See [specs/tools/vcf-filter-v1.md](../../specs/tools/vcf-filter-v1.md) for the
full scientific contract.

## License

Dual-licensed under `MIT OR Apache-2.0`.
