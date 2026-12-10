# `moonwater-vcf-concordance` (`moonwater.vcf-concordance` v0.1.0)

Exact, zero-external-dependency site-level and exact-allele-level VCF 4.x variant
and single-sample genotype concordance microtool for Project Moonwater.

- **Contract:** [`specs/tools/vcf-concordance-v1.md`](../../specs/tools/vcf-concordance-v1.md)
- **License:** `MIT OR Apache-2.0`
- **Dependencies:** `moonwater-vcfio` (internal only; 0 external dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **Targets:** native, `wasm32-unknown-unknown` (`moonwater-abi-v2`), `wasm32-wasip1`

## Scope Disclaimer

`moonwater.vcf-concordance` performs exact coordinate/allele and genotype set
comparison—it is **not** a haplotype-graph benchmarking engine (such as `hap.py`
or `rtg vcfeval`). Normalize both VCF inputs against the same reference FASTA
with `moonwater.vcf-normalize` prior to comparison. Clinical and biological
validation always belongs to the laboratory or study
(`scientificValidation: "not-provided"`).

## Usage

### Standalone CLI

```bash
cargo run -p moonwater-vcf-concordance -- -t truth.vcf -q query.vcf
cargo run -p moonwater-vcf-concordance -- -t truth.vcf -q query.vcf --match-mode site_pos --pass-only
cargo run -p moonwater-vcf-concordance -- -t truth.vcf -q query.vcf --phase-sensitive --sample-index 0
```

### Unified `moonwater` CLI

```bash
moonwater run moonwater.vcf-concordance \
  --config '{"chromMismatchPolicy":"reject","compareGenotypes":true,"matchMode":"exact_allele","passOnly":false,"phaseSensitive":false,"sampleIndex":0}' \
  --input-port truth=truth.vcf \
  --input-port query=query.vcf
```

### Verification

```bash
python3 validation/vcf-concordance/verify_reference.py
```
