# `moonwater-chrom-rename` (`moonwater.chrom-rename` v0.1.0)

Exact, zero-dependency chromosome/contig renamer for plain-text **BED3+**,
**VCF 4.x**, **GFF3/GTF**, and **`.chrom.sizes` / `.fa.fai`** files.

- **Contract:** [`specs/tools/chrom-rename-v1.md`](../../specs/tools/chrom-rename-v1.md)
- **Numerical profile:** `Exact`
- **Maturity:** `experimental` (`scientificValidation: "not-provided"`)
- **Dependencies:** none (pure Rust `std` only; 0 external dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **License:** `MIT OR Apache-2.0`

## Copy-pasteable usage

Copy `src/lib.rs` directly into your project (or run
`moonwater vendor moonwater.chrom-rename --out ./src/moonwater`):

```rust
use moonwater_chrom_rename::{rename_chroms, Config, Format, Limits, UnmappedPolicy};

let bed: &[u8] = b"NC_060925.1\t10\t50\tgeneA\nMT\t0\t20\tgeneM\n";
let aliases: &[u8] = b"NC_060925.1\tchr1\nMT\tchrM\n";
let config = Config::with_unmapped_policy(Format::Bed, UnmappedPolicy::Reject);
let mut out = Vec::new();
rename_chroms(bed, aliases, &mut out, &config, &Limits::default())?;
assert_eq!(out, b"chr1\t10\t50\tgeneA\nchrM\t0\t20\tgeneM\n");
```

## CLI examples

```bash
# Standalone binary
cargo run -p moonwater-chrom-rename -- \
  --format vcf --aliases aliases.tsv --input variants.vcf --unmapped-policy reject

# Unified Moonwater CLI (subcommand with optional --decompress gzip & --receipt)
moonwater chrom-rename --format bed --aliases aliases.tsv --input regions.bed --unmapped-policy keep

# Unified Moonwater CLI (generic multi-port runner)
moonwater run moonwater.chrom-rename \
  --config '{"format":"gff","unmappedPolicy":"drop"}' \
  --input-port input=annotations.gff3 \
  --input-port aliases=aliases.tsv
```
