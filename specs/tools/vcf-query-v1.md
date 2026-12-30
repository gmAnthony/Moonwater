# `moonwater.vcf-query` Contract (`v1`)

- **Tool ID:** `moonwater.vcf-query`
- **Version:** `0.1.0` (`experimental`, [ADR-0033](../../docs/decisions/0033-goal-5-wave-a-indexing-and-interval-vcf-glue.md))
- **Domain:** `variants`
- **Kind:** `transform`
- **License:** `MIT OR Apache-2.0`
- **Dependencies:** `moonwater-vcfio` only (`0` external crates, `#![forbid(unsafe_code)]`, `0` WASM host imports)
- **Scientific validation:** `not-provided`

---

## 1. Purpose

Deterministic, single-pass streaming plain-text VCF 4.x → TSV extractor replacing fragile `bcftools query -f` shell quoting with an explicit, schema-validated JSON column list (`columns`).

---

## 2. Inputs & Outputs

- **Input port `variants`** (`bytes` v1, `semantic.variants.vcf-v1`): Plain-text VCF 4.x. Compressed input (gzip, bzip2, xz, zstd) is rejected fail-closed with exit code `2` (`compressed_input`).
- **Output port `table`** (`bytes` v1, `text/tab-separated-values`): Canonical UTF-8 TSV with `\n` line endings.
- **WASM interfaces:** `moonwater-abi-v1` + `moonwater-stream-v1`, port order `["variants"]`, zero host imports (`{}`).

---

## 3. Scientific Configuration (`schema.moonwater.vcf-query.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `columns` | `string[]` (non-empty) | `["CHROM","POS","REF","ALT","QUAL","FILTER"]` | Ordered literal list of output columns. Allowed selectors: `"CHROM"`, `"POS"`, `"ID"`, `"REF"`, `"ALT"`, `"QUAL"`, `"FILTER"`, `"SAMPLE"` (valid only in `sampleMode: "long"`), `"INFO/<KEY>"`, `"FORMAT/<KEY>"`. |
| `sampleMode` | `"long" \| "wide"` | `"long"` | Controls sample expansion when any `FORMAT/<KEY>` or `"SAMPLE"` selector is present. Under `"long"`, emits one row per `(variant, selected_sample)` with `"SAMPLE"` emitted only where explicitly placed in `columns` (ADR-0033 §4 Decision 5). Under `"wide"`, emits one row per variant, expanding each `"FORMAT/<KEY>"` across selected samples as `<SAMPLE>:<KEY>` in exact selected sample order (`"SAMPLE"` selector is rejected with `invalid_config`). |
| `samples` | `string[] \| null` | `null` | When `null`, selects all VCF sample columns in `#CHROM` header order. When an array, must be non-empty with unique names; selects strictly those samples in the requested order and fails closed with `unknown_sample` (exit `2`) if any requested sample is absent from `#CHROM`. |
| `includeHeader` | `boolean` | `true` | When `true`, emits the exact TSV header row before data rows (including on header-only 0-record VCFs). |
| `missingValue` | `string` | `"."` | Replacement string for missing `INFO/<KEY>` (non-Flag) or missing/`.` `FORMAT/<KEY>` values. Must not contain `\t`, `\r`, or `\n`. |
| `allowUndeclaredTags` | `boolean` | `true` | When `false`, fails closed with `undeclared_tag` (exit `2`) if any `INFO/<KEY>` or `FORMAT/<KEY>` selector is not declared in `##INFO=<ID=...>` / `##FORMAT=<ID=...>` header lines. |

Unknown configuration keys fail closed with `invalid_config` (exit `3`).

---

## 4. Extraction & Tie-Breaking Semantics

1. **Fixed site columns (`CHROM`, `POS`, `ID`, `REF`, `ALT`, `QUAL`, `FILTER`):** Emitted verbatim as exact VCF tokens (zero floating-point reformatting).
2. **`INFO/<KEY>`:**
   - If the VCF header declares `##INFO=<ID=<KEY>,...,Type=Flag,...>`, emits `"1"` when `<KEY>` is present in `INFO` and `"0"` when absent.
   - Otherwise, scans semicolon-delimited `INFO` entries in left-to-right order for exact key match `<KEY>=<VALUE>` (emitting `<VALUE>`, or `missingValue` if `<VALUE>` is empty or `"."`) or bare `<KEY>` flag (emitting `"1"`). When absent (or `INFO == "."`), emits `missingValue`.
3. **`FORMAT/<KEY>`:**
   - Requires the VCF header to declare `>= 1` sample column; otherwise fails closed with `no_samples_for_format_column` (exit `2`).
   - Locates exact colon-delimited index `idx` of `<KEY>` in the record's `FORMAT` column (column 9). For each selected sample column, extracts the `idx`-th colon-delimited subfield; if `idx` is absent from `FORMAT`, omitted via trailing truncation (VCF 4.2 §1.6.2), empty, or `"."`, emits `missingValue`, else emits verbatim.
4. **Header-only VCFs (`0` variant records):** Still validates `samples`, `no_samples_for_format_column`, and `allowUndeclaredTags`, and emits the TSV header row when `includeHeader: true`.

---

## 5. Complexity & Execution Limits

- **Time:** $O(B + R \cdot S \cdot C)$ where $B$ is input bytes, $R$ is variant records, $S$ is selected samples (when expanding), and $C$ is output columns.
- **Space:** $O(H + L_{\max})$ where $H$ is header metadata and $L_{\max}$ is the longest VCF line (`max_line_bytes`, default `1 MiB`).
- **Limits:** `max_line_bytes` (default `1 MiB`), `max_records` (default `50,000,000`) — execution guards only; never alter valid scientific outputs.

---

## 6. Exit Codes & Error Kinds

| Exit Code | Meaning | Canonical Error Kinds |
| --- | --- | --- |
| `0` | Success; canonical TSV written | — |
| `1` | Host I/O error | `io_error` |
| `2` | Invalid VCF, compressed input, missing samples, unknown sample, or undeclared tag | `compressed_input`, `empty_input`, `invalid_utf8`, `invalid_header`, `invalid_record`, `no_samples_for_format_column`, `unknown_sample`, `undeclared_tag`, `after_error` |
| `3` | Invalid configuration | `invalid_config` |
| `4` | Execution limit exceeded | `line_too_long`, `too_many_records` |
