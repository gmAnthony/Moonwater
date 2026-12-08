# `moonwater.gzip-decompress` v0.1.0 — Contract

- **Tool ID:** `moonwater.gzip-decompress`
- **Version:** `0.1.0`
- **Domain:** `io`
- **Kind:** `transform` (optional boundary adapter; Constitution Article 10, ADR-0004)
- **Maturity:** `experimental`
- **Numerical profile:** `Exact` (bit-for-bit identical decompressed bytes across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`)
- **License:** `MIT OR Apache-2.0`

## Purpose

Decompresses RFC 1952 single-member gzip, concatenated multi-member gzip, and
BGZF (Blocked GNU Zip Format, including the standard 28-byte empty EOF block)
byte streams into exact uncompressed raw bytes while enforcing an explicit
decompression-bomb output ceiling (`max_output_bytes`).

Separating decompression into an explicit boundary adapter keeps Moonwater's
scientific-core parsers (`moonwater-seqio`, `moonwater-bedio`) and core
microtools strictly zero-dependency and format-explicit.

## Ports & Semantic Contracts

- **Input `compressed`:** `bytes` v1, semantic contract `semantic.io.gzip-stream`
  — RFC 1952 gzip or BGZF compressed byte stream.
- **Output `decompressed`:** `bytes` v1, semantic contract `semantic.io.raw-bytes`
  — exact uncompressed byte stream recovered from all members. Does **not**
  validate downstream file syntax (FASTA, FASTQ, BED, etc.); callers inspect
  with `moonwater.seq-detect` or pass explicitly to a format-validating tool.

## Scientific Configuration (`schema.moonwater.gzip-decompress.v1`)

Strict empty JSON object `{}` (no scientific tuning knobs; unknown keys fail
with exit code `3`).

- Multi-member concatenated gzip and BGZF streams are always decoded in member
  order per RFC 1952 Section 2.2.
- Non-gzip trailing bytes after a valid member are never silently ignored; they
  always fail with `invalid_gzip` (exit code `2`).

## Execution Limits (Not Scientific Configuration)

- `max_output_bytes` (`usize`):
  - Native CLI default: `1_073_741_824` (1 GiB), overridable via
    `--max-output-bytes <BYTES>`.
  - Browser WASM (`moonwater-abi-v1`) cap: `10_485_760` (10 MiB).
  - Checked incrementally per 64 KiB output chunk before writing/allocating
    past the bound. Exceeding the ceiling fails with `output_too_large`
    (CLI exit code `4`, WASM ABI status `4`) without modifying valid outputs
    within the limit.

## Error Semantics

| Condition | Rust `Error` | Machine `kind` | CLI Exit | WASM Status |
| --- | --- | --- | ---: | ---: |
| Empty 0-byte input | `Error::EmptyInput` | `empty_input` | `2` | `2` |
| Missing `0x1f 0x8b` magic, truncated stream, corrupt DEFLATE/CRC32/ISIZE, trailing garbage | `Error::InvalidGzip` | `invalid_gzip` | `2` | `2` |
| Malformed or unknown JSON config | `Error::InvalidConfig` | `invalid_config` | `3` | `3` |
| Output exceeds `max_output_bytes` | `Error::OutputTooLarge` | `output_too_large` | `4` | `4` |
| Underlying read/write I/O failure | `Error::Io` | `io_error` | `1` | `4` |

## Analytical Complexity

- **Time:** `O(B_in + B_out)` where `B_in` is compressed input bytes and `B_out`
  is decompressed output bytes.
- **Space:** `O(1)` streaming auxiliary memory (64 KiB I/O chunk buffer +
  32 KiB DEFLATE sliding window; WASM linear memory materializes input + output
  bounded by `max_output_bytes`).

## Dependency & Safety Classification

- Crate itself enforces `#![forbid(unsafe_code)]`.
- Depends on `flate2` `1.1.11` (`default-features = false, features = ["rust_backend"]`),
  recorded as an approved optional adapter dependency in
  `docs/decisions/0004-gzip-decompression-adapter-dependency.md`.
- Zero C dependencies; zero WASM host imports.
