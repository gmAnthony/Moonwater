# `moonwater-gff-to-bed` (`moonwater.gff-to-bed` v0.1.0)

Streaming exact projection from plain-text GFF3 or GTF annotations to canonical
0-based half-open BED3 or BED6 intervals.

- **Contract:** [`specs/tools/gff-to-bed-v1.md`](../../specs/tools/gff-to-bed-v1.md)
- **Numerical profile:** Exact (`policy.exact.raw-bytes`)
- **Dependencies:** `moonwater-gffio` (internal, 0 external dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **License:** `MIT OR Apache-2.0`

## Usage

```bash
cargo run -p moonwater-gff-to-bed -- --format gff3 < crates/gff-to-bed/fixtures/sample.gff3
cargo run -p moonwater-gff-to-bed -- --format gtf --feature-type exon --name-attribute transcript_id < crates/gff-to-bed/fixtures/sample.gtf
```
