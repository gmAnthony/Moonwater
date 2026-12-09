# `moonwater-vcf-bed-intersect`

Exact, zero-dependency, `#![forbid(unsafe_code)]` 2-input VCF 4.x × BED3+
overlap filter microtool (`moonwater.vcf-bed-intersect` v0.1.0) with a
built-in guardrail against silent chromosome-naming mismatches (`chr1` vs `1`,
`chrX` vs `X`, `chrM` vs `MT`/`M`).

Accepts a plain-text VCF 4.x stream (`variants`) and unsorted plain-text BED3+
regions (`regions`), evaluates exact VCF 4.x `REF`-span overlap
`[POS - 1, POS - 1 + REF.len())` against `union(regions)`, and emits verbatim
VCF 4.x header lines and matching data rows in original VCF input order:

- `mode = "keep"` (default): emit variants overlapping at least one BED interval
- `mode = "exclude"`: emit variants overlapping no BED interval (e.g., blacklist exclusion)
- `chromMismatchPolicy = "reject"` (default): reject with exit code `2` and 0 output bytes if VCF and BED share 0 exact chromosomes while canonical normalized contig names match
- `chromMismatchPolicy = "ignore"`: bypass the contig-naming guardrail

## Usage

```bash
cargo run -p moonwater-vcf-bed-intersect -- -v variants.vcf -r panel.bed --mode keep
cargo run -p moonwater-vcf-bed-intersect -- -v variants.vcf -r blacklist.bed --mode exclude
cargo run -p moonwater-vcf-bed-intersect -- -v variants.vcf -r no-chr.bed --chrom-mismatch ignore
```

Or through the unified `moonwater` CLI:

```bash
moonwater run moonwater.vcf-bed-intersect \
  --config '{"chromMismatchPolicy":"reject","mode":"keep"}' \
  --input-port regions=panel.bed \
  --input-port variants=variants.vcf
```

See [specs/tools/vcf-bed-intersect-v1.md](../../specs/tools/vcf-bed-intersect-v1.md)
for the full scientific contract.

## License

Dual-licensed under `MIT OR Apache-2.0`.
