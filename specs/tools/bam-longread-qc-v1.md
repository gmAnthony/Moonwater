# Tool Contract: `moonwater.bam-longread-qc` v0.1.0 (`experimental`)

- **Tool ID:** `moonwater.bam-longread-qc`
- **Version:** `0.1.0` (`experimental`)
- **Domain:** `alignments`
- **Kind:** `reducer`
- **Governing ADR:** [ADR-0036](../../docs/decisions/0036-goal-5-wave-b-longread-and-phasing-qc.md) (Accepted 2026-12-30)
- **Numerical profile:** Exact integer counts + exact `u128` 6-decimal round-half-to-even ratios
- **Scientific validation:** `not-provided`

## 1. Purpose

Single-pass streaming long-read and adaptive-sampling enrichment QC reducer over BGZF/gzip SAMv1 §4.2 BAM files with optional BED3+ target regions (`targets`), computing exact hybrid-histogram read-length N50/N90, yield-by-length thresholds, haplotype phasing tag (`HP:i:`/`PS:i:`) fractions, and on-target vs. off-target enrichment metrics.

## 2. Ports & Streaming ABI

- **ABIs:** `moonwater-abi-v2` + `moonwater-stream-v1` (`STREAM_PORT_ORDER = ["targets", "alignments"]`, `0` WASM host imports).
- **Input port `targets`:** `semantic.intervals.plain-text-bed3` (plain-text BED3+; may be empty `0` bytes when no adaptive-sampling panel is supplied).
- **Input port `alignments`:** `semantic.alignments.bam-v1` (BGZF or RFC 1952 gzip SAMv1 §4.2 BAM).
- **Output port `summary`:** `moonwater.bam-longread-qc.summary` (`json.canonical-v1`, alphabetically sorted keys).

## 3. Scientific Configuration (`schema.moonwater.bam-longread-qc.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `minMapq` | `integer 0..=255` | `0` | Minimum MAPQ for `mappedQcPass` and `adaptiveSampling` classification (`255` excluded when `minMapq > 0`). All eligible reads remain in overall `readCount`/`totalBases`/`n50`/`n90`. |
| `includeSecondary` | `boolean` | `false` | Include secondary (`0x100`) alignments in read totals. |
| `includeSupplementary` | `boolean` | `false` | Include supplementary (`0x800`) alignments in read totals. |
| `lengthThresholds` | `integer[]` | `[1000, 5000, 10000, 20000, 50000, 100000]` | Non-empty strictly ascending unique positive thresholds for `thresholdYields`. |
| `minTargetOverlapBp` | `integer >= 1` | `1` | Minimum overlapping reference bases between a mapped QC-pass alignment and merged `targets` to classify as `onTarget`. |
| `chromMismatchPolicy` | `"reject" \| "ignore"` | `"reject"` | Fail closed with `chrom_naming_mismatch` (exit `2`) when `targets` is non-empty and UCSC vs. Ensembl contig mismatch is detected. |
| `requireBgzfEof` | `boolean` | `false` | Require trailing 28-byte BGZF EOF marker on input. |

## 4. Exact Metrics & Invariants

- **N50 / N90:** Exact descending cumulative base-sum over hybrid histogram (`[u64; 65_536]` + `BTreeMap<u64, u64>`): first read length reaching `ceil(totalBases * 50 / 100)` (N50) and `ceil(totalBases * 90 / 100)` (N90), or `0` when `totalBases == 0`.
- **Conservation laws:** `readCount == mappedReads + unmappedReads`, `mappedQcPassReads <= mappedReads`, `hpTaggedReads == hp1Reads + hp2Reads + hpOtherReads`, and when `targets` is non-empty: `onTargetReads + offTargetReads == mappedQcPassReads` and `onTargetBases + offTargetBases == mappedQcPassBases`.
- **`baseEnrichmentRatio`:** Exact 6-decimal round-half-to-even ratio of mean on-target read length to mean off-target read length (`(onTargetBases * offTargetReads) / (onTargetReads * offTargetBases)`), or `null` when `onTargetReads == 0` or `offTargetBases == 0`.
