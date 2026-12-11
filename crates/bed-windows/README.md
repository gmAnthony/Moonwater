# `moonwater-bed-windows`

Exact, deterministic genomic window generator (`moonwater.bed-windows` v0.1.0)
for plain-text UCSC `.chrom.sizes` and SAMtools `.fa.fai` genome tables.

- Zero external dependencies (`moonwater-bedio` internal only)
- `#![forbid(unsafe_code)]`, zero floating-point arithmetic, overflow-safe `u64`
- Portable across native targets, `wasm32-unknown-unknown`, and `wasm32-wasip1`
- Dual-licensed `MIT OR Apache-2.0` (`src/lib.rs` is designed to be inspected
  and copied directly into your own codebase)

## Usage

```bash
# Standalone CLI
cargo run -p moonwater-bed-windows -- --window-size 50 < genome.chrom.sizes
cargo run -p moonwater-bed-windows -- --window-size 50 --step-size 25 genome.chrom.sizes
cargo run -p moonwater-bed-windows -- --window-size 50 --min-window-size 40 --emit-name genome.chrom.sizes

# Unified moonwater CLI (direct subcommand or generic run)
moonwater bed-windows --window-size 50 --step-size 25 --input genome.chrom.sizes
moonwater run moonwater.bed-windows \
  --config '{"emitName":false,"minWindowSize":1,"stepSize":25,"windowSize":50}' \
  --input genome.chrom.sizes
```

## Contract

See [specs/tools/bed-windows-v1.md](../../specs/tools/bed-windows-v1.md) for the
complete scientific contract, Approved Decision 1A sliding-window termination
semantics, documented comparison with `bedtools makewindows`, exit codes, and
execution limits.
