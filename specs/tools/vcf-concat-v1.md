# Contract: `moonwater.vcf-concat` v1 (`0.1.0`)

- **Tool ID:** `moonwater.vcf-concat`
- **Version:** `0.1.0` (`experimental`, Goal 5 Wave A, [ADR-0033](../../docs/decisions/0033-goal-5-wave-a-core-genomics-microtools.md))
- **Scientific Core:** `crates/vcf-concat` (`moonwater-vcfio` only, `0` external crates, `#![forbid(unsafe_code)]`, `0` WASM host imports)
- **WASM Module:** `crates/vcf-concat-wasm` (`moonwater-stream-v2` variadic streaming ABI, `mw_stream_abi_version() == 2`, [ADR-0026](../../docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md))
- **Scientific Validation:** `not-provided`

## 1. Purpose

Single-pass variadic streaming concatenation of ordered plain-text VCF 4.x shards (such as per-chromosome or per-interval variant caller shards) into one valid plain-text VCF 4.x stream under a single [ADR-0008](../../docs/decisions/0008-self-certifying-provenance-receipts.md) provenance receipt.

## 2. Ports (`moonwater-stream-v2`)

| Port | Direction | Type | Variadic | Contract |
| --- | --- | --- | --- | --- |
| `variants` | input | `bytes@1` (`semantic.variants.vcf-v1`) | `true` (`minItems: 1`) | Ordered sequence of plain-text VCF 4.x shards (`\n` or `\r\n`). |
| `concatenated` | output | `bytes@1` (`semantic.variants.vcf-v1`) | `false` | Valid plain-text VCF 4.x stream with canonical `\n` line endings. |

Input order is explicit (repeated `--input-port variants=...` or `--input-list variants=...`, or sequential `mw_stream_push` / `mw_stream_end_item` calls in `moonwater-stream-v2`).

## 3. Scientific Configuration (`schema.moonwater.vcf-concat.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `headerPolicy` | `"strict" \| "first"` | `"strict"` | `"strict"` emits shard #1's header verbatim and verifies every subsequent shard matches shard #1's `#CHROM` column count and sample names in exact order (`sample_header_mismatch`) and declares no conflicting `Type`/`Number` definitions on shared `##INFO` or `##FORMAT` IDs (`header_definition_conflict`). `"first"` emits shard #1's header verbatim and requires exact `#CHROM` column count and sample equality only. |
| `allowOverlaps` | `boolean` | `false` | When `false`, enforces non-overlapping contiguous chromosome grouping and monotonic non-decreasing `POS` across emitted records (`overlapping_shards` if a previously finished chromosome reappears or `POS < last_pos`). When `true`, concatenates shards verbatim without coordinate ordering checks (never sorts). |
| `allowDuplicatePositions` | `boolean` | `true` | Applies when `allowOverlaps == false`: `true` permits multiple records at identical `(CHROM, POS)` (standard multi-record VCF); `false` rejects identical `(CHROM, POS)` with `overlapping_shards`. |

Unknown JSON configuration keys fail closed with `invalid_config` (exit `3`).

## 4. Streaming & Memory Invariants

- Emits shard #1's validated header immediately upon completion of shard #1's `#CHROM` line (or at shard #1 EOF for header-only shards) without buffering subsequent shards (ADR-0033 §4 Decision #4).
- Validates every subsequent shard's header and streams variant lines verbatim with canonical `\n` terminators in $O(\text{header} + L_{\max} + C)$ memory (where $C$ is the number of distinct chromosomes seen when `allowOverlaps == false`).
- Chunk-invariant across arbitrary push boundaries (`1` byte through full-shard buffers).

## 5. Execution Limits (Non-Scientific)

- `max_line_bytes` (default `1_048_576`): fails closed with `line_too_long` (exit `4`).
- `max_records` (default `50_000_000`, cumulative across shards): fails closed with `too_many_records` (exit `4`).
- `max_items` (default `100_000` shards): fails closed with `too_many_items` (exit `4`).

## 6. Structured Error Taxonomy

| `kind` | Exit Code | Cause |
| --- | --- | --- |
| `invalid_config` | `3` | Malformed JSON, wrong field type, or unknown key. |
| `too_few_input_items` | `3` | Zero shards supplied before `finish()`. |
| `unterminated_stream_item` | `3` | Shard bytes pushed without terminating `end_item()`. |
| `compressed_input` | `2` | Any shard begins with gzip/bzip2/xz/zstd magic bytes. |
| `empty_input` | `2` | Any shard is empty (0 bytes). |
| `invalid_header` | `2` | Missing `##fileformat=`, missing `#CHROM`, or malformed header. |
| `invalid_record` | `2` | Malformed VCF data record or column count mismatch. |
| `sample_header_mismatch` | `2` | Shard `k >= 2` differs from shard #1 in `#CHROM` column count or ordered sample names. |
| `header_definition_conflict` | `2` | Under `headerPolicy == "strict"`, shard `k >= 2` redeclares an `##INFO` or `##FORMAT` ID with a different `Type` or `Number`. |
| `overlapping_shards` | `2` | Under `allowOverlaps == false`, a record moves backward in `POS`, re-introduces a finished `CHROM`, or repeats `(CHROM, POS)` when `allowDuplicatePositions == false`. |
| `line_too_long` | `4` | Line exceeds `max_line_bytes`. |
| `too_many_records` | `4` | Cumulative variant count exceeds `max_records`. |
| `too_many_items` | `4` | Shard count exceeds `max_items`. |
| `io_error` | `1` | Underlying host I/O error. |

## 7. Incumbent Verification

Verified against an independent Python oracle and live `bcftools concat --no-version -Ov` (1.19) across randomized multi-shard suites (including header-only shards and CRLF inputs) in `validation/vcf-concat/verify_reference.py`.
