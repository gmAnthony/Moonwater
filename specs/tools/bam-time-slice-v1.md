# Tool Contract: `moonwater.bam-time-slice` v0.1.0 (`experimental`)

- **Tool ID:** `moonwater.bam-time-slice`
- **Version:** `0.1.0` (`experimental`)
- **Domain:** `alignments`
- **Kind:** `transform`
- **Governing ADR:** [ADR-0036](../../docs/decisions/0036-goal-5-wave-b-longread-and-phasing-qc.md) (Accepted 2026-12-30)
- **Numerical profile:** Exact integer (`i128` nanoseconds since `1970-01-01T00:00:00Z`)
- **Scientific validation:** `not-provided`

## 1. Purpose

Deterministic, single-pass streaming SAMv1 §4.2 BAM slicer selecting alignment records whose `st:Z:` read start timestamp falls within an explicit half-open run-relative (`elapsed_seconds`) or UTC (`utc_window`) interval `[start, end)`. Operates purely on explicit RFC 3339 timestamps inside the BAM and JSON configuration with zero host wall-clock or timezone dependence.

## 2. Ports & Streaming ABI

- **ABIs:** `moonwater-abi-v1` + `moonwater-stream-v1` (`STREAM_PORT_ORDER = ["alignments"]`, `0` WASM host imports).
- **Input port `alignments`:** `semantic.alignments.bam-v1` (BGZF or RFC 1952 gzip SAMv1 §4.2 BAM).
- **Output port `sliced`:** `semantic.alignments.bam-v1` (deterministic BGZF BAM with `MTIME=0`, `OS=255`, header preserved verbatim, trailing 28-byte BGZF EOF block).

## 3. Scientific Configuration (`schema.moonwater.bam-time-slice.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `mode` | `"elapsed_seconds" \| "utc_window"` | `"elapsed_seconds"` | Window evaluation mode. |
| `runStartUtc` | `string \| null` | `null` | Explicit RFC 3339 run start timestamp (`elapsed_seconds` only). When `null`, resolved strictly from unique `@RG DT:` header entries (ADR-0036 §4 Decision #1). |
| `minElapsedSeconds` | `integer >= 0` | `0` | Inclusive lower elapsed seconds bound (`elapsed_seconds` only). |
| `maxElapsedSeconds` | `integer >= 1 \| null` | `null` | Exclusive upper elapsed seconds bound (`elapsed_seconds` only; must satisfy `min < max` when set). |
| `startUtc` | `string \| null` | `null` | Inclusive UTC RFC 3339 lower bound (`utc_window` only). |
| `endUtc` | `string \| null` | `null` | Exclusive UTC RFC 3339 upper bound (`utc_window` only; must satisfy `startUtc < endUtc` when both set). |
| `missingTagPolicy` | `"reject" \| "drop" \| "keep"` | `"reject"` | Policy when a BAM record lacks `st:Z:` (ADR-0036 §4 Decision #2). |
| `compressionLevel` | `integer 0..=9` | `6` | Output BGZF compression level (ADR-0029). |
| `requireBgzfEof` | `boolean` | `false` | Require trailing 28-byte BGZF EOF marker on input. |

## 4. Exact Semantics & Error Contract

- Timestamps are parsed via exact proleptic Gregorian integer arithmetic into signed `i128` nanoseconds since Unix epoch (supporting `Z`/`z`, `±HH:MM`, `±HHMM`, and up to 9 fractional digits).
- A record with valid `st:Z:` timestamp `ts` is retained iff `lo.is_none_or(|l| ts >= l) && hi.is_none_or(|h| ts < h)`.
- Missing `@RG DT:` (when `runStartUtc` is `null`) fails closed with `missing_run_start` (exit `2`); multiple distinct `@RG DT:` timestamps fail closed with `ambiguous_run_start` (exit `2`).
- Missing `st:Z:` under default `"reject"` fails closed with `missing_st_tag` (exit `2`); malformed or non-string `st` tags fail closed with `invalid_timestamp` (exit `2`).
- All error diagnostics are PHI-safe and never echo `QNAME`, sequences, qualities, or raw auxiliary tag payloads.
