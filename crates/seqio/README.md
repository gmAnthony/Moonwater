# moonwater-seqio

Streaming FASTA and FASTQ readers and writers shared by Moonwater microtools. It is format plumbing, not a scientific tool: it imposes no sequence alphabet and decodes no quality scores.

## Contract

| | FASTA | FASTQ |
| --- | --- | --- |
| Record | `>` header line, then zero or more sequence lines, concatenated | Exactly four lines: `@` header, sequence, `+` (optionally repeating the header), quality |
| Bytes | Header kept byte for byte. Sequence bytes must be printable ASCII `0x21..=0x7E`; case kept | Same for header and sequence. Quality bytes printable ASCII, same length as the sequence, returned raw |
| Line endings | `\n` or `\r\n`; final line break optional | Same |
| Empty lines | Skipped anywhere | Skipped between records only |
| Empty sequence | Allowed | Allowed |
| Rejected | Text before the first `>`, `;` comment lines, other bytes in sequences | Wrapped (multi-line) FASTQ, `+` line naming another record, length mismatch, truncated records |
| Both | Compressed input (gzip, bzip2, xz, zstd signatures) is rejected with `ErrorKind::CompressedInput`. Records over `ReaderLimits::max_record_bytes` (default 1 GiB) are rejected, never truncated. After any error a reader refuses to continue. |

Every failure is an `Error` with an `ErrorKind`, a 1-based line number, and a 0-based record index where they apply. Bad input never panics.

Writers validate a whole record before writing any of it, so everything they write reads back unchanged. `FastaWriter` takes an explicit `LineWidth` (`Unwrapped` or `Wrap(n)`); there is no implicit default. `FastqWriter` always writes four lines with a bare `+`.

## API

```rust
use moonwater_seqio::{FastqReader, FastqRecord, FastqWriter};

let mut reader = FastqReader::new(std::io::stdin().lock());
let mut writer = FastqWriter::new(std::io::stdout().lock());
let mut record = FastqRecord::default();       // buffers reused across records
while reader.read_record(&mut record)? {
    if record.seq.len() >= 50 {
        writer.write(&record)?;
    }
}
writer.flush()?;
```

Both readers also implement `Iterator<Item = Result<Record, Error>>` with owned records, yielding at most one error.

## Complexity

| Operation | Time | Space (RAM) | Notes |
| --- | --- | --- | --- |
| `FastaReader` / `FastqReader` (`read_record`) | `O(B)` | `O(L_max)` | Single reused record buffer bounded by `ReaderLimits::max_record_bytes`; `O(1)` records in memory |
| `FastaWriter` / `FastqWriter` | `O(B)` | `O(1)` | Validates in place and writes directly to the caller's `Write` sink |

Variables: `B` = total bytes processed, `L_max` = largest single record in bytes. (Analytical scaling contract; not a measured benchmark.)

## Dependencies and targets

No dependencies and `#![forbid(unsafe_code)]`. The same source builds for native targets and `wasm32-unknown-unknown`, and the test suite runs on `wasm32-wasip1` under Node's built-in WASI:

```bash
cargo test -p moonwater-seqio
cargo build --release --target wasm32-unknown-unknown -p moonwater-seqio
CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs" \
  cargo test --target wasm32-wasip1 -p moonwater-seqio
```

## Validation so far

Hand-written cases for each accepted and rejected form, writer round trips, and fixed-seed randomized tests: 1,000 generated round trips with CRLF and blank-line noise, and 10,000 mutated inputs checked for no panic, at most one error, and identical results with a 1-byte read buffer. No coverage-guided fuzzing yet, and no comparison against a reference implementation (for example seqkit or Biopython) yet; both are planned before any tool built on this crate claims compatibility.

## License and open decisions

- **License**: Dual-licensed `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md), [Constitution Article 11](../../CONSTITUTION.md#article-11-one-core-practical-interfaces-and-inspectable-source)).
- **Compressed input**: Not yet decided. `moonwater-seqio` remains plain-text and zero-dependency; decompression (e.g., gzip/bgzf at the CLI or adapter boundary) needs a recorded maintainer decision ([Constitution Article 10](../../CONSTITUTION.md#article-10-strong-self-containment-deliberate-exceptions)).
