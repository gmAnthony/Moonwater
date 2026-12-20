# Tool Contract: `moonwater.vcf-to-bcf` (`1.0.0`)

- **Tool ID:** `moonwater.vcf-to-bcf`
- **Version:** `1.0.0` (`released`, ADR-0019 Phase 2C; graduated via ADR-0023, `scientificValidation: "not-provided"`)
- **Domain:** `variants`
- **Kind:** `transform`
- **ADR Reference:** `docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md` (Phase 2C), `ADR-0004`, & `ADR-0023`
- **Specification Pin:** GA4GH VCFv4.2/4.3 & BCFv2.2 binary format (`hts-specs`)
- **Safety & Portability:** `#![forbid(unsafe_code)]`, 0 new external crates (reuses `moonwater-bcfio` and `moonwater-bamio::BgzfWriter` via ADR-0004 pure-Rust `flate2`/`miniz_oxide`/`crc32fast`), 0 C dependencies, 0 WASM host imports (`moonwater-abi-v1` + `moonwater-stream-v1 ["variants"]`).

## Ports

- **Input `variants`** (`bytes`, `semantic.variants.plain-text-vcf4`): Plain-text VCF 4.x stream. Compressed inputs (gzip/BGZF, bzip2, xz, zstd) are detected at byte offset 0 and rejected fail-closed (exit `2`).
- **Output `bcf`** (`bytes`, `semantic.variants.bcf-v1`): Deterministic BGZF-compressed GA4GH BCFv2.2 stream (`BCF\x02\x02`, `MTIME=0, XFL=0, OS=255`, canonical 28-byte SAMv1 §4.1.2 BGZF EOF block).

## Configuration (`schema.moonwater.vcf-to-bcf.v1`)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `compressionLevel` | integer (`0..=9`) | `6` | Pure-Rust DEFLATE compression level for BGZF blocks. |

## Execution Settings (Non-Scientific)

- `--threads <N>` (native CLI only, default `1`): Worker threads for deterministic parallel BGZF block compression. Produces byte-identical BCF output (identical SHA-256) for all `N >= 1`.
- `--max-line-bytes <N>` (default 1 MiB) and `--max-records <N>` (default 50,000,000): Defensive execution bounds (exit `4` when exceeded under ADR-0010 and `crates/cli/src/registry.rs`).

## Semantics

1. Ensures `##FILTER=<ID=PASS,Description="All filters passed",IDX=0>` is present and stamps deterministic `IDX=<n>` attributes onto `##contig`, `##FILTER`, `##INFO`, and `##FORMAT` header lines in the emitted BCF header text.
2. Fails closed (exit `2`) on undeclared contigs (`##contig`), undeclared `FILTER`/`INFO`/`FORMAT` tags, malformed numeric fields, integers falling inside BCFv2.2 reserved `int32` sentinel ranges, or sample count mismatches.
3. Automatically chooses the narrowest safe BCF integer width (`int8`, `int16`, `int32`) avoiding BCF reserved missing/EOV sentinel ranges, pads variable-ploidy `GT` and variable-length `FORMAT` vectors with EOV sentinels, NUL-pads fixed-width `FORMAT` strings (`stride = max_len + 1`, matching `bcftools`), and computes `rlen = END - POS + 1` when `INFO/END >= POS`.
4. `moonwater-stream-v1 ["variants"]` emits completed 65,280-byte BGZF blocks incrementally during `push()` in `O(1)` per-record RAM with exact byte-for-byte chunk invariance.

## Analytical Complexity

- **Time:** `O(B)` single-pass streaming time over uncompressed VCF input bytes `B` (header dictionary indexing plus linear per-record binary encoding and bounded-block BGZF compression).
- **Space:** `O(H + L)` auxiliary memory proportional to header dictionary size `H` (`##contig`, `##FILTER`, `##INFO`, `##FORMAT`, and sample names) and single-record line buffer `L <= max_line_bytes` (plus bounded BGZF compression block buffers), independent of total variant record count.

## Error Contract & Exit Codes

Under the unified `moonwater` CLI (`crates/cli/src/registry.rs`, ADR-0010 Error Contract v2), errors emit canonical PHI-safe JSON on `stderr` with 0 bytes on `stdout`:

| Exit Code | Error Kind(s) | Meaning |
| --- | --- | --- |
| `0` | — | Success; deterministic BGZF BCFv2.2 emitted on `stdout`. |
| `1` | `io_error` | File or stream I/O failure. (Note: `map_vcf_to_bcf_err` checks `is_limit()` before `exit_code() == 1`, and standalone `moonwater-vcf-to-bcf` calls `Error::exit_code()` directly where `LineTooLong`/`LimitExceeded`/`Io` currently return `1` and `InvalidConfig` returns `2`.) |
| `2` | `compressed_input`, `invalid_utf8`, `not_gzip`, `invalid_header`, `invalid_record`, `undeclared_contig`, `undeclared_tag`, `truncated_input` | Malformed VCF header/record, compressed input at byte 0, undeclared contig or `FILTER`/`INFO`/`FORMAT` tag, or invalid numeric/sample count encoding (with 1-based record/line index where applicable). |
| `3` | `invalid_config`, `invalid_usage` | Invalid JSON config (e.g. unknown/duplicate key or out-of-range `compressionLevel`). |
| `4` | `line_too_long`, `limit_exceeded` | Execution resource limit exceeded (`max_line_bytes`, `max_header_bytes`, `max_records`, or BCFv2.2 field/length bounds). |

## Verification

- Live differential verification (`moonwater vcf-to-bcf | bcftools 1.19 view -Ov`) in `validation/bcf/verify_reference.py`.
- Component conformance only; `scientificValidation` is `"not-provided"`.
