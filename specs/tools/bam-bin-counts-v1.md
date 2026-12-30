# `moonwater.bam-bin-counts` Contract (v0.1.0)

- **Tool ID:** `moonwater.bam-bin-counts`
- **Version:** `0.1.0` (`experimental`)
- **Domain / Kind:** `alignments` / `reducer`
- **Governing ADR:** [ADR-0037](../../docs/decisions/0037-goal-6-edge-oncology-workbench-and-additive-byow.md) (Approved 2026-12-30)
- **Scientific validation:** `not-provided` (Tier A deterministic read/fragment binner)
- **Numerical profile:** Exact integer fragment midpoints + `u128` 6-decimal round-half-to-even ratio formatting

## 1. Purpose

Single-pass streaming fixed-window BAM read/fragment binner and cell-free DNA (cfDNA) fragment-length QC reducer supporting both uniform `@SQ`-derived genomic bins (`binSizeBp`) and pre-annotated BED3+ windows with optional `gc` and `mappability` passthrough columns.

## 2. Inputs & Outputs (`moonwater-abi-v2` + `moonwater-stream-v1`)

- **Streaming port order:** `["windows", "alignments"]`
- **Input `windows`** (`semantic.intervals.plain-text-bed3`): Optional BED3+ window list (may be empty `0` bytes to auto-generate uniform bins of `binSizeBp` directly from the BAM `@SQ` header). Columns 4 and 5 (when present) are passed through verbatim as `gc` and `mappability`.
- **Input `alignments`** (`semantic.alignments.bam-v1`): BGZF or gzip-compressed SAMv1 §4.2 binary BAM.
- **Output `bins`** (`semantic.intervals.plain-text-bed3`): Canonical TSV (`chrom\tstart\tend\tcount\tshort_count\tlong_count\tshort_long_ratio`, plus `\tgc\tmappability` when annotations are present in `windows`).

## 3. Scientific Configuration (`schema.moonwater.bam-bin-counts.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `binSizeBp` | integer `>= 1000` | `100000` | Uniform bin width in bp when `windows` port is empty. |
| `minMapq` | integer `0..=255` | `20` | Minimum alignment MAPQ required to count a record. |
| `excludeFlags` | integer `0..=65535` | `1796` (`0x0704`) | Bitwise SAM flags excluded (default: unmapped \| secondary \| QC-fail \| duplicate). |
| `pairedEndMode` | `"proper_first_in_pair"` \| `"all_reads"` | `"proper_first_in_pair"` | Paired-end cfDNA midpoint counting using `abs(TLEN)` vs. all-read alignment midpoint counting. |
| `shortFragmentRange` | `[u32, u32]` | `[90, 150]` | Inclusive short-fragment length range in bp. |
| `longFragmentRange` | `[u32, u32]` | `[151, 220]` | Inclusive long-fragment length range in bp. |
| `maxFragmentLength` | integer `>= 1` | `1000` | Upper `abs(TLEN)` guardrail in `proper_first_in_pair` mode. |
| `chromMismatchPolicy` | `"reject"` \| `"ignore"` | `"reject"` | Reject silent UCSC vs. Ensembl contig mismatch when `windows` is non-empty. |
| `requireBgzfEof` | boolean | `false` | Require trailing 28-byte SAMv1 BGZF EOF marker. |

## 4. Fragment Midpoint Specification (ADR-0037 §4 #4)

Under `proper_first_in_pair`, a record is counted if `(flag & excludeFlags) == 0`, `mapq >= minMapq`, `(flag & 0x2) != 0`, `(flag & 0x40) != 0`, `tlen != 0`, and `abs(tlen) <= maxFragmentLength`:
- If `tlen > 0`: `mid = pos + abs(tlen) / 2`
- If `tlen < 0`: `mid = (pos + ref_len) - abs(tlen) / 2`
- Clamped to `[0, contig_len - 1]`.

Under `all_reads`, `mid = min(pos + ref_len / 2, contig_len - 1)` and fragment length is `ref_len` (or `l_seq` if `ref_len == 0`).
