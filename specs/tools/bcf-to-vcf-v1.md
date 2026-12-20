# Tool Contract: `moonwater.bcf-to-vcf` (`1.0.0`)

- **Tool ID:** `moonwater.bcf-to-vcf`
- **Version:** `1.0.0` (`released`, ADR-0019 Phase 2C; graduated via ADR-0023, `scientificValidation: "not-provided"`)
- **Domain:** `variants`
- **Kind:** `transform`
- **ADR Reference:** `docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md` (Phase 2C), `ADR-0004`, & `ADR-0023`
- **Specification Pin:** GA4GH VCFv4.2/4.3 & BCFv2.2 binary format (`hts-specs`)
- **Safety & Portability:** `#![forbid(unsafe_code)]`, 0 new external crates (reuses `moonwater-bcfio` and ADR-0004 pure-Rust `flate2`/`miniz_oxide`/`crc32fast`), 0 C dependencies, 0 WASM host imports (`moonwater-abi-v1` + `moonwater-stream-v1 ["bcf"]`).

## Ports

- **Input `bcf`** (`bytes`, `semantic.variants.bcf-v1`): BGZF (SAMv1 §4.1) or RFC 1952 gzip-compressed GA4GH BCFv2.1/v2.2 stream (`BCF\x02\x01` or `BCF\x02\x02`). Non-gzip, uncompressed, and non-BCF streams fail closed with exit code `2`.
- **Output `variants`** (`bytes`, `semantic.variants.plain-text-vcf4`): Plain-text VCF 4.x stream with LF (`\n`) line endings.

## Configuration (`schema.moonwater.bcf-to-vcf.v1`)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `requireBgzfEof` | boolean | `false` | If `true`, fail closed (exit `2`) unless the input ends with the canonical 28-byte SAMv1 §4.1.2 BGZF EOF block. |
| `stripIdxAttributes` | boolean | `true` | If `true`, strip `,IDX=<n>` dictionary attributes from `##contig`, `##FILTER`, `##INFO`, and `##FORMAT` header lines in the emitted VCF (matching `bcftools view -Ov`). |

## Execution Settings (Non-Scientific)

- `--threads <N>` (native CLI only, default `1`): Worker threads for deterministic parallel BGZF block inflation. Produces byte-identical VCF output for all `N >= 1`.
- `--max-decompressed-bytes <N>` (default 4 GiB native / 64 MiB legacy WASM): Decompression-bomb guard (exit `4` when exceeded under ADR-0010 unified CLI and `crates/cli/src/registry.rs`).

## Semantics

1. Honors BCFv2.2 §6.2.1 dictionaries: `##contig` uses an independent 0-based integer dictionary; `##FILTER`, `##INFO`, and `##FORMAT` share a unified string dictionary with implicit `IDX=0 => "PASS"`. Explicit `IDX=<n>` attributes are respected verbatim.
2. Decodes all BCFv2.2 typed values (`int8`, `int16`, `int32`, `float32`, `char`, `Flag`/missing, overflow lengths `>= 15`), missing sentinels (`INT*_MISSING`, `0x7F800001`), end-of-vector sentinels (`INT*_EOV`, `0x7F800002`), and `FORMAT/GT` phased/unphased/missing/variable-ploidy genotypes.
3. Emits 8-column sites-only VCF when `n_sample == 0`, and `FORMAT` + sample columns when `n_sample > 0`.
4. `moonwater-stream-v1 ["bcf"]` streams decoded VCF bytes incrementally in `O(1)` per-record RAM with exact byte-for-byte chunk invariance.

## Verification

- Live differential verification against `bcftools 1.19 view -Ob` / `view -Ov` in `validation/bcf/verify_reference.py`.
- Component conformance only; `scientificValidation` is `"not-provided"`.
