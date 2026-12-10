# `moonwater-vcf-normalize` (`moonwater.vcf-normalize` v0.1.0)

Exact Tan, Abecasis & Kang (2015) Algorithm 1 joint parsimony and
left-alignment of plain-text VCF 4.x variants against an explicit plain-text
FASTA reference, with fail-closed `REF` verification (`refMismatchPolicy`) and
silent chromosome-naming mismatch protection (`chromMismatchPolicy`).

- **Contract:** [`specs/tools/vcf-normalize-v1.md`](../../specs/tools/vcf-normalize-v1.md)
- **License:** `MIT OR Apache-2.0`
- **Dependencies:** `moonwater-vcfio`, `moonwater-seqio` (internal, 0 external dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **Targets:** native, `wasm32-wasip1`, `wasm32-unknown-unknown` (`moonwater-abi-v2`)

## Standalone CLI

```bash
cargo run -p moonwater-vcf-normalize -- \
  -v crates/vcf-normalize/fixtures/variants.vcf \
  -f crates/vcf-normalize/fixtures/reference.fa
```

Drop `REF`-mismatched records instead of failing closed (matching `bcftools norm -c x`):

```bash
cargo run -p moonwater-vcf-normalize -- \
  -v crates/vcf-normalize/fixtures/variants-ref-mismatch.vcf \
  -f crates/vcf-normalize/fixtures/reference.fa \
  --ref-mismatch skip
```

## Unified CLI

```bash
moonwater run moonwater.vcf-normalize \
  --input-port variants=crates/vcf-normalize/fixtures/variants.vcf \
  --input-port reference=crates/vcf-normalize/fixtures/reference.fa \
  --config '{"chromMismatchPolicy":"reject","refMismatchPolicy":"reject"}'
```

## Verification

```bash
cargo test -p moonwater-vcf-normalize
python3 validation/vcf-normalize/verify_reference.py
```
