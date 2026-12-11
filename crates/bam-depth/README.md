# `moonwater-bam-depth` (`moonwater.bam-depth` v0.1.0)

Exact streaming read-only SAMv1 §4.2 BAM per-base target coverage depth microtool.

- **Contract:** [`specs/tools/bam-depth-v1.md`](../../specs/tools/bam-depth-v1.md)
- **Numerical profile:** `Exact` (canonical JSON with exact `u64` counts and exact `u128` 6-decimal `round-half-to-even` strings; zero floats)
- **Safety:** `#![forbid(unsafe_code)]`
- **Dependencies:** Internal `moonwater-bamio` (reusing ADR-0004 `flate2 1.1.11` / `miniz_oxide` + `crc32fast` under ADR-0012 Option 2A) and internal zero-dependency `moonwater-bedio` (**0 new external crates** in `Cargo.lock`, zero C dependencies, zero WASM host imports)
- **License:** `MIT OR Apache-2.0`

## Usage

### Standalone CLI

```bash
cargo run -p moonwater-bam-depth -- \
  -a crates/bam-depth/fixtures/sample.bam \
  -t crates/bam-depth/fixtures/targets.bed
```

### Unified `moonwater` CLI

```bash
moonwater run moonwater.bam-depth \
  --config '{}' \
  --input-port alignments=crates/bam-depth/fixtures/sample.bam \
  --input-port targets=crates/bam-depth/fixtures/targets.bed
```

### Copy-Paste Vendoring

```bash
moonwater vendor moonwater.bam-depth --out ./vendored
```
