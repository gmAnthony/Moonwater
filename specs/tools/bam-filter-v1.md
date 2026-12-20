# Contract: `moonwater.bam-filter` (`1.0.0`, `released`)

- **Tool ID:** `moonwater.bam-filter`
- **Version:** `1.0.0` (`maturity: "released"`, ADR-0017 Pillar 2; graduated via ADR-0023)
- **Domain:** `alignments`
- **Kind:** `transform`
- **Classification:** Optional format adapter reusing ADR-0004/ADR-0012 pure-Rust `flate2` (`miniz_oxide` + `crc32fast`) via `moonwater-bamio` (0 new external crates, `#![forbid(unsafe_code)]`, portable across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`).
- **Scientific validation:** `not-provided`.

## 1. Purpose

Streams a SAMv1 §4.2 BGZF/gzip-compressed binary BAM file, preserves the exact SAM header text and reference sequence dictionary, filters alignment records deterministically by SAM bitwise flags (`includeFlags`, `excludeFlags`), mapping quality (`minMapq`), minimum read sequence length (`minReadLength`), and optional 0-based half-open genomic target regions (`regions`), optionally strips or whitelists auxiliary tags (`stripTags` / `keepTags`), and emits a valid deterministic SAMv1 §4.1 BGZF-compressed binary BAM.

## 2. Ports & ABIs

- **Input port:** `alignments` (`bytes`, `semantic.alignments.bam-v1`) — BGZF or RFC 1952 gzip-compressed SAMv1 §4.2 BAM starting with decompressed `BAM\x01`.
- **Output port:** `filtered` (`bytes`, `semantic.alignments.bam-v1`) — deterministic SAMv1 §4.1 BGZF-compressed BAM (`MTIME=0`, `OS=255`, 65,280-byte blocks + 28-byte `BGZF_EOF_BLOCK`).
- **WASM ABIs:** `moonwater-abi-v1` + `moonwater-stream-v1` (`["alignments"]`), emitting compressed BGZF blocks incrementally during `push()` in $O(1)$ per-record RAM.

## 3. Explicit Scientific Configuration (`schema.moonwater.bam-filter.v1`)

Unknown fields fail closed with exit code `3` (`invalid_config`).

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `includeFlags` | integer (`0..=65535`) | `0` | Retain only records where `(flag & includeFlags) == includeFlags` (matches `samtools view -f`). |
| `excludeFlags` | integer (`0..=65535`) | `0` | Exclude records where `(flag & excludeFlags) != 0` (matches `samtools view -F`). |
| `minMapq` | integer (`0..=255`) | `0` | When `minMapq > 0`, exclude records with `mapq == 255` (SAMv1 unavailable sentinel) or `mapq < minMapq`; when `minMapq == 0`, all MAPQ values including `255` are retained. (Explicitly documented difference vs. `samtools view -q`, which treats `255` numerically as `>= minMapq`.) |
| `minReadLength` | integer (`0..=u32::MAX`) | `0` | Retain only records with `l_seq >= minReadLength`. |
| `regions` | `null` \| array of `{"chrom": string, "start": u32, "end": u32}` | `null` | Optional 0-based half-open `[start, end)` target intervals (`start < end`). When `null`, all chromosomes/positions pass; when `[]`, zero records pass (header-only BAM); when non-empty, retains only mapped records (`!is_unmapped()`, `ref_id >= 0`, `pos >= 0`) whose effective CIGAR reference span `[pos, pos + max(ref_consumed, 1))` overlaps at least one interval on matching `chrom`. |
| `chromMismatchPolicy` | `"reject"` \| `"ignore"` | `"reject"` | When `regions` is non-empty, BAM header has references, 0 region chromosomes match the BAM header verbatim, and UCSC vs. Ensembl contig-naming mismatch (`chr1`/`chrM` vs. `1`/`MT`) is detected, `"reject"` fails closed with exit code `2` (`chrom_naming_mismatch`) and 0 output bytes. |
| `stripTags` | `null` \| array of 2-byte ASCII strings | `null` | Drop listed auxiliary tags from surviving records (mutually exclusive with `keepTags`; exit code `3` if both non-null). SAMv1 §4.2.2 `CG:B,I` is always preserved on `CG`-sentinel records to maintain valid BAM framing. |
| `keepTags` | `null` \| array of 2-byte ASCII strings | `null` | Retain only listed auxiliary tags on surviving records (mutually exclusive with `stripTags`). SAMv1 §4.2.2 `CG:B,I` is always preserved on `CG`-sentinel records. |
| `compressionLevel` | integer (`0..=9`) | `6` | BGZF DEFLATE level. |
| `requireBgzfEof` | boolean | `false` | When `true`, rejects inputs missing the trailing 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` with exit code `2` (`missing_bgzf_eof`). |

## 4. Determinism & Differential Characterization

1. **Streaming determinism:** Native CLI, WASI, `moonwater-abi-v1`, and `moonwater-stream-v1` (at any chunk size `1 B .. 4 MiB`) produce byte-for-byte identical BGZF BAM outputs.
2. **Reference parity:** Verified differentially against live `samtools view 1.19.2` (`-f`, `-F`, `-q`, `-x`, and region overlap) across valid records, long `CG:B,I` CIGARs, and header-only outputs, with the explicit `mapq == 255` SAMv1 unavailable-sentinel rule documented and tested.
3. **PHI-safe diagnostics:** Error messages never echo read names, sequences, quality scores, or auxiliary payloads.

## 5. Exit Codes

- `0`: Valid filtered BGZF BAM emitted on stdout.
- `1`: I/O error (`io_error`).
- `2`: Invalid BAM/BGZF/gzip input, malformed auxiliary framing, or `chrom_naming_mismatch`.
- `3`: Invalid configuration (`invalid_config`).
- `4`: Execution limit exceeded (`decompressed_too_large`, `header_text_too_large`, `too_many_references`, `ref_name_too_long`, `overflow`).
