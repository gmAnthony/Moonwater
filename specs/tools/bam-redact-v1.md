# Contract: `moonwater.bam-redact` (`1.0.0`, `released`)

- **Tool ID:** `moonwater.bam-redact`
- **Version:** `1.0.0` (`maturity: "released"`, ADR-0017 Pillar 2; graduated via ADR-0023)
- **Domain:** `privacy`
- **Kind:** `transform`
- **Classification:** Optional format adapter reusing ADR-0004/ADR-0012 pure-Rust `flate2` (`miniz_oxide` + `crc32fast`) via `moonwater-bamio` (0 new external crates, `#![forbid(unsafe_code)]`, portable across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`).
- **Scientific validation:** `not-provided` (deterministic structural redaction only; NOT cryptographic anonymization or HIPAA Safe Harbor certification).

## 1. Purpose

Streams a SAMv1 §4.2 BGZF/gzip-compressed binary BAM file and emits a valid, deterministic SAMv1 §4.1 BGZF-compressed binary BAM with clinical PHI scrubbed from headers (`@RG`, `@PG`, `@CO`), read names (`QNAME`), biological sequences (`SEQ`), and auxiliary tags—preserving exact alignment structure (coordinates, CIGAR/`CG:B,I`, MAPQ, flags, mate-pair `QNAME` identity, `@RG` referential integrity, and `QUAL`) so labs and clinics can share structural bug reproducers locally without uploading patient data.

## 2. Ports & ABIs

- **Input port:** `alignments` (`bytes`, `semantic.alignments.bam-v1`) — BGZF or RFC 1952 gzip-compressed SAMv1 §4.2 BAM starting with decompressed `BAM\x01`.
- **Output port:** `redacted` (`bytes`, `semantic.alignments.bam-v1`) — deterministic SAMv1 §4.1 BGZF-compressed BAM (`MTIME=0`, `OS=255`, 65,280-byte blocks + 28-byte `BGZF_EOF_BLOCK`).
- **WASM ABIs:** `moonwater-abi-v1` + `moonwater-stream-v1` (`["alignments"]`), emitting compressed BGZF blocks incrementally during `push()` in $O(1)$ per-record RAM.

## 3. Explicit Scientific Configuration (`schema.moonwater.bam-redact.v1`)

Unknown fields fail closed with exit code `3` (`invalid_config`).

| Field | Type | Required / Default | Semantics |
| --- | --- | --- | --- |
| `seed` | integer (`0..=2^64-1`) | **Required** (no default) | Explicit deterministic `SplitMix64` seed (Constitution Article 4). |
| `scrubHeaders` | boolean | Optional (`true`) | Scrubs `@RG` identifying fields (`ID`, `SM`, `LB`, `PU`, `DS`, `CN`, `DT`, `FO`, `KS`, `PG`, `PI`, `PM`) to deterministic pseudonyms while preserving `PL` and remapping record `RG:Z:` tags; rewrites `@PG` (`ID`/`PP` remapped, `CL` → `CL:redacted`, `DS` → `DS:redacted`); drops all `@CO` lines; preserves `@HD` and `@SQ` verbatim. |
| `scrubReadNames` | boolean | Optional (`true`) | Hashes raw `QNAME` deterministically via keyed `SplitMix64` (keyed by `seed`) to `mw_<16-hex>` (19 ASCII bytes). Identical `QNAME`s (mate pairs, secondary, supplementary alignments) always map to the exact same redacted `QNAME` in $O(1)$ RAM. |
| `scrubSequences` | boolean | Optional (`true`) | Deterministically scrambles `A`/`C`/`G`/`T` 4-bit nibbles (`1, 2, 4, 8`) via `SplitMix64` seeded by `(seed, record_index)` while preserving `=` (`0`), `N` (`15`), ambiguity nibbles, read length (`l_seq`), CIGAR, MAPQ, flags, coordinates, and `QUAL`. |
| `auxTagPolicy` | `"strip_identifying"` \| `"strip_all"` \| `"keep_all"` | Optional (`"strip_identifying"`) | Fail-closed auxiliary tag handling: `"strip_identifying"` retains only an explicit structural allowlist (`RG` remapped when `scrubHeaders=true`, `NH`, `HI`, `AS`, `XS`, `MQ`, `MC`, `SA`, `CG`, `MM`, `ML`, `Mm`, `Ml`, `NM`, `ms`, `tp`, `cm`, `s1`, `s2`, `de`, `rl`) and drops all other tags (including free-text, barcode, original-sequence, and custom PHI tags); `"strip_all"` drops all tags except SAMv1 §4.2.2 `CG:B,I` on `CG`-sentinel records; `"keep_all"` retains all tags verbatim (still remapping `RG:Z:` when `scrubHeaders=true`). |
| `compressionLevel` | integer (`0..=9`) | Optional (`6`) | BGZF DEFLATE level. |
| `requireBgzfEof` | boolean | Optional (`false`) | When `true`, rejects inputs missing the trailing 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` with exit code `2` (`missing_bgzf_eof`). |

## 4. Determinism & Privacy Guarantees

1. **Deterministic `SplitMix64`:** Identical `(input, config)` produces byte-for-byte identical BGZF BAM output across native CLI, WASI, `moonwater-abi-v1`, and `moonwater-stream-v1` (at any chunk size `1 B .. 4 MiB`).
2. **PHI-Safe Diagnostics (Constitution Article 3):** Error messages never echo `QNAME`, `SEQ`, `QUAL`, `@RG`/`@PG`/`@CO` values, or auxiliary tag payloads.
3. **Header & Record Limits (Exit Code `4`):** Enforces explicit `max_decompressed_bytes`, `max_header_text_bytes`, `max_references`, and `max_ref_name_bytes` execution limits without changing valid outputs.

## 5. Exit Codes

- `0`: Valid redacted BGZF BAM emitted on stdout.
- `1`: I/O error (`io_error`).
- `2`: Invalid BAM/BGZF/gzip input or malformed auxiliary framing (`invalid_bam_magic`, `invalid_gzip`, `missing_bgzf_eof`, `truncated_bam_header`, `truncated_bam_record`, `invalid_record_framing`, `invalid_read_name`, `invalid_ref_id`, `invalid_cigar_op`, `invalid_aux_data`).
- `3`: Invalid configuration (`invalid_config`).
- `4`: Execution limit exceeded (`decompressed_too_large`, `header_text_too_large`, `too_many_references`, `ref_name_too_long`, `overflow`).
