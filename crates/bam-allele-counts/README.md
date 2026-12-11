# `moonwater-bam-allele-counts` (`moonwater.bam-allele-counts` v0.1.0)

Exact streaming read-only SAMv1 §4.2 BAM per-site allele counts at plain-text VCF 4.x biallelic SNP sites.

- **Contract:** [`specs/tools/bam-allele-counts-v1.md`](../../specs/tools/bam-allele-counts-v1.md)
- **Numerical profile:** `Exact` (canonical JSON with exact `u64` counts and exact `u128` 6-decimal `round-half-to-even` `altFraction`/`maf` strings; zero floats)
- **Safety:** `#![forbid(unsafe_code)]`
- **Dependencies:** Internal `moonwater-bamio` (reusing ADR-0004 `flate2 1.1.11` / `miniz_oxide` + `crc32fast` under ADR-0012 Option 2A) and internal zero-dependency `moonwater-vcfio` (**0 new external crates** in `Cargo.lock`, zero C dependencies, zero WASM host imports)
- **License:** `MIT OR Apache-2.0`

## Usage

### Standalone CLI

```bash
cargo run -p moonwater-bam-allele-counts -- \
  -a crates/bam-allele-counts/fixtures/sample.bam \
  -s crates/bam-allele-counts/fixtures/sites.vcf
```

### Unified `moonwater` CLI

```bash
moonwater bam-allele-counts \
  --alignments crates/bam-allele-counts/fixtures/sample.bam \
  --sites crates/bam-allele-counts/fixtures/sites.vcf

moonwater run moonwater.bam-allele-counts \
  --config '{}' \
  --input-port alignments=crates/bam-allele-counts/fixtures/sample.bam \
  --input-port sites=crates/bam-allele-counts/fixtures/sites.vcf
```

### Copy-Paste Vendoring

```bash
moonwater vendor moonwater.bam-allele-counts --out ./vendored
```
