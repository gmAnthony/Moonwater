# `moonwater-seq-qual` (`moonwater.seq-qual` v0.1.0)

Exact, zero-dependency, $O(1)$-record-memory streaming Phred quality summary
microtool for plain-text FASTQ (`phred33` and `phred64`).

- **Contract:** [`specs/tools/seq-qual-v1.md`](../../specs/tools/seq-qual-v1.md) (Numerical profile: `Exact`)
- **License:** `MIT OR Apache-2.0`
- **Dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **Targets:** native, `wasm32-wasip1`, and `wasm32-unknown-unknown` (via `crates/seq-qual-wasm`)

## Complexity (analytical)

| Metric | Bound | Variables |
| --- | --- | --- |
| Time | `O(B)` | `B` = total input bytes (single streaming pass with a branchless 256-entry stack histogram; final summary derivation scans at most 94 Phred bins) |
| Space (RAM) | `O(L_max)` | `L_max` = largest single FASTQ record in bytes (`O(1)` records in memory using one reused record buffer bounded by `max_record_bytes` + 2 KiB stack histogram) |

*Analytical scaling contract derived from the algorithm in `src/lib.rs`, not a measured benchmark.*

## Copy-paste adoption (`shadcn/ui` style)

Copy `src/lib.rs` directly or run:

```bash
moonwater copy moonwater.seq-qual --to ./src/moonwater --with-seqio --with-tests
```

If you modify the copied source, update its provenance notice because upstream
Moonwater conformance evidence applies only to the unmodified `0.1.0` source.

## CLI usage

```bash
# Canonical JSON output (default)
cargo run -p moonwater-seq-qual -- --encoding phred33 < crates/seq-qual/fixtures/sample-phred33.fq

# Or via the unified agent-friendly CLI
moonwater run moonwater.seq-qual --config '{"encoding":"phred33"}' --input reads.fq
```
