# `moonwater.bgzf-compress` v0.1.0 — Contract

- **Tool ID:** `moonwater.bgzf-compress`
- **Version:** `0.1.0`
- **Domain:** `compression`
- **Kind:** `transform` (optional boundary adapter; Constitution Article 10, ADR-0012 Option 1A reusing ADR-0004)
- **Maturity:** `experimental`
- **ABI:** `moonwater-abi-v1`
- **Numerical profile:** `Exact` (bit-for-bit identical compressed bytes across native Linux/macOS, `wasm32-unknown-unknown`, and `wasm32-wasip1`)
- **Safety:** `#![forbid(unsafe_code)]`
- **License:** `MIT OR Apache-2.0`

## Purpose

Deterministically compresses arbitrary raw byte streams into either:

1. **SAMv1 §4.1 BGZF** (Blocked GNU Zip Format, `"bgzf"` default) — multi-member RFC 1952 blocks bounded strictly to `<= 65,536` bytes per block with canonical `FEXTRA` `BC` subfields and an unconditional trailing 28-byte SAMv1 §4.1.2 empty EOF block, directly compatible with `bgzip`, `tabix`, `samtools`, `bcftools`, `gzip`, and `moonwater.gzip-decompress`; or
2. **Single-member RFC 1952 gzip** (`"gzip"`) — a single deterministic RFC 1952 member with zero ambient metadata, directly compatible with `gzip` and `moonwater.gzip-decompress`.

Separating compression into an explicit output boundary adapter keeps Moonwater's scientific-core parsers (`moonwater-seqio`, `moonwater-bedio`, `moonwater-vcfio`, `moonwater-gffio`) and core microtools strictly zero-dependency while unlocking end-to-end compressed pipelines and self-certifying SHA-256 provenance receipts (ADR-0008).

## Ports & Semantic Contracts

- **Input `uncompressed`:** `bytes` v1, semantic contract `semantic.io.raw-bytes`
  — arbitrary raw byte stream (including empty 0-byte input). Any upstream `bytes` v1 stream (such as plain-text FASTA/FASTQ, BED3+, VCF, or GFF3/GTF) upcasts cleanly into `semantic.io.raw-bytes` in recipe pipelines.
- **Output `compressed`:** `bytes` v1, semantic contract `semantic.io.gzip-stream`
  — deterministic RFC 1952 gzip or SAMv1 §4.1 BGZF compressed byte stream, directly composable with `moonwater.gzip-decompress` and standard genomics tools.

## Scientific Configuration (`schema.moonwater.bgzf-compress.v1`)

Strict JSON object with explicit defaults. Unknown keys, duplicate keys, wrong JSON types, non-integer numbers, or out-of-range values fail with `invalid_config` (CLI exit code `3`, WASM ABI status `3`).

| Field | Type | Constraints | Default | Meaning |
| --- | --- | --- | --- | --- |
| `format` | `enum` | `"bgzf"` \| `"gzip"` | `"bgzf"` | Output container format |
| `compressionLevel` | `integer` | `0..=9` | `6` | DEFLATE compression level (`0` = stored/no compression, `1` = fastest, `6` = balanced default, `9` = highest compression) |

- Empty `{}` resolves deterministically to `{"compressionLevel":6,"format":"bgzf"}`.
- No environment variables (such as `GZIP`), wall-clock timestamps, filenames, or host OS defaults may alter compressed output bytes (Constitution Articles 3 & 4).

## Exact Binary Framing Contract

### Mode `format: "bgzf"` (SAMv1 §4.1)

1. **Deterministic chunking (chunk-size invariant):** The input reader is filled strictly into fixed blocks of at most `65,280` (`0xFF00`) uncompressed bytes (`BGZF_MAX_ISIZE = 65_280`), looping over short reads until either `65,280` bytes are collected or EOF is reached. Output bytes are therefore identical regardless of underlying OS pipe or reader chunk sizes.
2. **Per-block RFC 1952 + BGZF `BC` framing:** For each non-empty chunk `data`:
   - Compress `data` into raw RFC 1951 DEFLATE bytes (`CDATA`) using pure-Rust `flate2::write::DeflateEncoder` (`miniz_oxide 0.9.1`) at `Compression::new(compressionLevel)`.
   - Total block length is `block_len = 18 + cdata.len() + 8`.
   - **Strict `<= 65,536` BGZF block-size invariant (SAMv1 §4.1):** If any pathological incompressible chunk would produce `block_len > 65_536` (`BSIZE > 65_535`), deterministically split `data` into `data[..mid]` and `data[mid..]` (`mid = data.len() / 2`) recursively and emit each sub-block in order so every emitted block strictly satisfies `block_len <= 65_536`.
   - Emit the exact 18-byte header:
     - `ID1 = 0x1f`, `ID2 = 0x8b`
     - `CM = 0x08` (DEFLATE)
     - `FLG = 0x04` (`FEXTRA` set; `FTEXT`, `FHCRC`, `FNAME`, `FCOMMENT` all 0)
     - `MTIME = [0x00, 0x00, 0x00, 0x00]` (zero timestamp)
     - `XFL = 0x00` (fixed deterministic value)
     - `OS = 0xff` (`255` = unknown — zero platform leakage)
     - `XLEN = [0x06, 0x00]` (`6` little-endian)
     - `SI1 = b'B'` (`0x42`), `SI2 = b'C'` (`0x43`)
     - `SLEN = [0x02, 0x00]` (`2` little-endian)
     - `BSIZE = ((block_len - 1) as u16).to_le_bytes()`
   - Emit raw DEFLATE payload `CDATA`.
   - Emit the exact 8-byte trailer:
     - `CRC32`: 4-byte little-endian IEEE CRC32 of `data` (via `flate2::Crc`).
     - `ISIZE`: 4-byte little-endian `(data.len() as u32).to_le_bytes()`.
3. **Unconditional canonical 28-byte BGZF EOF marker (SAMv1 §4.1.2):** After all input chunks (including for 0-byte empty input), emit:
   ```text
   1f 8b 08 04 00 00 00 00 00 ff 06 00 42 43 02 00 1b 00 03 00 00 00 00 00 00 00 00 00
   ```
   For 0-byte input, the entire BGZF output is exactly these 28 bytes.

### Mode `format: "gzip"` (Single-Member RFC 1952)

1. **Empty 0-byte input:** Emits the canonical 20-byte empty RFC 1952 gzip member across all compression levels `0..=9`:
   ```text
   1f 8b 08 00 00 00 00 00 00 ff 03 00 00 00 00 00 00 00 00 00
   ```
2. **Non-empty input:**
   - Emit the exact 10-byte deterministic RFC 1952 header:
     - `ID1 = 0x1f`, `ID2 = 0x8b`, `CM = 0x08`, `FLG = 0x00` (no `FEXTRA`, `FNAME`, `FCOMMENT`, `FHCRC`), `MTIME = [0, 0, 0, 0]`, `XFL = 0x00`, `OS = 0xff`.
   - Stream input in fixed 64 KiB chunks through `flate2::write::DeflateEncoder` (`Compression::new(compressionLevel)`) while accumulating IEEE CRC32 (`flate2::Crc`) and `total_uncompressed_bytes`.
   - Finish the DEFLATE stream and emit the 8-byte RFC 1952 trailer:
     - `CRC32`: 4-byte little-endian IEEE CRC32 of the complete uncompressed input.
     - `ISIZE`: 4-byte little-endian `(total_uncompressed_bytes as u32).to_le_bytes()` (modulo `2^32` per RFC 1952 §2.3.1).

## Determinism & Privacy Guarantees (Articles 3, 4 & 5)

- **Zero ambient metadata:** `MTIME = 0`, `XFL = 0`, `OS = 255`, no `FNAME`, no `FCOMMENT`, no clock or environment variable reads.
- **Cross-target & thread-count byte identity:** Identical inputs and configuration produce bit-for-bit identical `.bgz`/`.gz` output bytes across `--threads 1, 2, 4, 8, ...`, Linux, macOS, `wasm32-wasip1`, and browser `wasm32-unknown-unknown` (backed by pinned pure-Rust `miniz_oxide 0.9.1`).
- **Round-trip identity:** For every input `x` and valid config, `moonwater.gzip-decompress(moonwater.bgzf-compress(x)) == x`, `bgzip -dc` succeeds on `"bgzf"` outputs (`bgzip -t` passes), and `gzip -dc` succeeds on both `"bgzf"` and `"gzip"` outputs (`gzip -t` passes).

## Execution Settings (`Limits` — never alter output bytes)

- `threads: usize` — explicit worker thread count `>= 1` (default `1` single-threaded fast path; ADR-0006 Pattern 2 / ADR-0017 Pillar 4 parallel BGZF block deflation in `"bgzf"` mode on native targets; single-threaded on `wasm32` and in single-member `"gzip"` mode). `threads == 0` fails closed with `Error::InvalidConfig` (CLI exit code `3`).

## Error Semantics

| Condition | Rust `Error` | Machine `kind` | CLI Exit | WASM Status |
| --- | --- | --- | ---: | ---: |
| Malformed JSON, unknown/duplicate key, wrong type, `compressionLevel` outside `0..=9`, or `threads == 0` | `Error::InvalidConfig` | `invalid_config` | `3` | `3` |
| Underlying read/write I/O failure | `Error::Io` | `io_error` | `1` | `4` |

Empty 0-byte input is **valid** (not an error) and produces the canonical 28-byte BGZF EOF block (`"bgzf"`) or canonical 20-byte empty gzip member (`"gzip"`).

## Analytical Complexity

- **Time:** `O(B_in)` where `B_in` is uncompressed input bytes (linear streaming compression; constant-factor dependent on `compressionLevel`, parallelized across BGZF blocks with `--threads <N>`).
- **Space:** `O(1)` streaming auxiliary memory for `--threads 1` (fixed `65,280`-byte input chunk buffer + bounded per-block output buffer `<= 65,536` bytes + `miniz_oxide` compressor state), or bounded `O(threads * 65,536)` in-flight block memory for `--threads > 1`. Browser WASM (`moonwater-abi-v1`) linear memory holds the input and compressed output buffers.

## Dependency & Safety Classification

- Crate itself enforces `#![forbid(unsafe_code)]`.
- Reuses **only** the already-approved ADR-0004 optional adapter dependency `flate2` `1.1.11` (`default-features = false, features = ["rust_backend"]`, pure-Rust `miniz_oxide 0.9.1` + `crc32fast 1.5.6`), recorded in `docs/decisions/0012-optional-format-adapters-evaluation.md` (Option 1A) — **0 new external crates** in `Cargo.lock`.
- Zero C dependencies; zero WASM host imports.
