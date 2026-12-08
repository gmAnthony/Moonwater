# `moonwater-seq-detect` (`moonwater.seq-detect` v0.1.0)

Exact, zero-dependency leading-byte format detector for FASTA, FASTQ, and
compressed sequence streams (`gzip`, `bzip2`, `xz`, `zstd`).

- **Contract:** [`specs/tools/seq-detect-v1.md`](../../specs/tools/seq-detect-v1.md) (Numerical profile: `Exact`)
- **License:** `MIT OR Apache-2.0`
- **Dependencies:** none (`std` only; 0 external dependencies and 0 internal dependencies)
- **Safety:** `#![forbid(unsafe_code)]`
- **Targets:** native, `wasm32-wasip1`, and `wasm32-unknown-unknown` (via `crates/seq-detect-wasm`)

## Complexity (analytical)

| Metric | Bound | Variables |
| --- | --- | --- |
| Time | `O(K)` | `K` = bytes inspected before the first non-empty line or magic mismatch (`<= 2 * max_leading_empty_lines + 6`; `O(1)` when no leading blank lines) |
| Space (RAM) | `O(1)` | Constant auxiliary memory; never buffers or scans the body of the file |

*Analytical scaling contract derived from the algorithm in `src/lib.rs`, not a measured benchmark.*

## Copy-paste adoption (`shadcn/ui` style)

`src/lib.rs` is a single self-contained file with zero dependencies (it does
not even require `moonwater-seqio`). You can copy it directly into your Rust
project—or run `moonwater copy moonwater.seq-detect --to ./src/moonwater`. If
you modify the copied file, update its provenance notice because upstream
Moonwater conformance evidence applies only to the unmodified `0.1.0` source.

## CLI usage

```bash
# Canonical JSON output (default)
cargo run -p moonwater-seq-detect -- crates/seq-detect/fixtures/sample.fa
# {"bytesInspected":1,"compression":null,"format":"fasta","leadingEmptyLines":0}

# Or via the unified agent-friendly CLI
moonwater run moonwater.seq-detect --config '{}' --input sample.fq.gz
# {"bytesInspected":2,"compression":"gzip","format":"compressed","leadingEmptyLines":0}
```

## Scope note

`moonwater-seq-detect` inspects only the leading signature (and any leading
empty lines) so callers can branch or decompress explicitly before invoking
downstream tools. It does **not** validate full record bodies; downstream
`moonwater-seqio` tools (`seq-filter`, `seq-revcomp`, `seq-stats`) perform
full record validation.
