# `moonwater-fastq-pair-check`

Exact streaming `O(L_max)`-RAM 2-input paired-end FASTQ (`R1`/`R2`) lockstep
synchronization auditor (`moonwater.fastq-pair-check` v0.1.0).

- **Contract:** [`specs/tools/fastq-pair-check-v1.md`](../../specs/tools/fastq-pair-check-v1.md)
- **Numerical profile:** Exact (canonical JSON, zero floating-point values)
- **Dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **License:** `MIT OR Apache-2.0`

## Standalone CLI

```bash
cargo run -p moonwater-fastq-pair-check -- \
  --r1 crates/fastq-pair-check/fixtures/sync-r1.fq \
  --r2 crates/fastq-pair-check/fixtures/sync-r2.fq \
  --id-matching illumina \
  --mismatch-policy report
```

## Unified CLI

```bash
moonwater run moonwater.fastq-pair-check \
  --config '{"idMatching":"illumina","mismatchPolicy":"report"}' \
  --input-port r1=crates/fastq-pair-check/fixtures/sync-r1.fq \
  --input-port r2=crates/fastq-pair-check/fixtures/sync-r2.fq
```
