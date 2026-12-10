# `moonwater-gff-stats` (`moonwater.gff-stats` v0.1.0)

Exact integer summary statistics over plain-text GFF3 and GTF gene annotations.

- **Contract:** [`specs/tools/gff-stats-v1.md`](../../specs/tools/gff-stats-v1.md)
- **Numerical profile:** Exact (`policy.exact.canonical-json`)
- **Dependencies:** `moonwater-gffio` (internal, 0 external dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **License:** `MIT OR Apache-2.0`

## Usage

```bash
cargo run -p moonwater-gff-stats -- --format gff3 < crates/gff-stats/fixtures/sample.gff3
cargo run -p moonwater-gff-stats -- --format gtf --human < crates/gff-stats/fixtures/sample.gtf
```
