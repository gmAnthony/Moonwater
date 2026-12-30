# `moonwater.mod-pileup-to-features` Contract (v0.1.0)

- **Tool ID:** `moonwater.mod-pileup-to-features`
- **Version:** `0.1.0` (`experimental`)
- **Domain / Kind:** `intervals` / `reducer`
- **Governing ADR:** [ADR-0037](../../docs/decisions/0037-goal-6-edge-oncology-workbench-and-additive-byow.md) (Approved 2026-12-30)
- **Scientific validation:** `not-provided` (Tier A deterministic feature projection component)
- **Numerical profile:** Exact `u64` count summation + `u128` 6-decimal round-half-to-even ratio formatting (`format_ratio_6dp`)

## 1. Purpose

Projects 8-column bedMethyl pileup rows (`moonwater.bam-mod-pileup` / `moonwater.mod-pileup-merge` output) onto an ordered BED4+ probe/CpG manifest (`chrom`, `start`, `end`, `feature_id`), emitting a deterministic feature vector with explicit missing-site mask (`observed` `0`/`1`) and exact coverage metadata consumable by `moonwater.linear-infer` and `moonwater.mlp-infer`.

## 2. Inputs & Outputs (`moonwater-abi-v2` + `moonwater-stream-v1`)

- **Streaming port order:** `["manifest", "pileup"]`
- **Input `manifest`** (`semantic.intervals.plain-text-bed3`): Ordered plain-text BED4+ probe manifest. Column 4 (`feature_id`) is required and must be unique across all rows (duplicates fail closed with `duplicate_feature_id`).
- **Input `pileup`** (`semantic.intervals.plain-text-bed3`): Plain-text 8-column bedMethyl (`chrom\tstart\tend\tmod_fraction\tn_valid\tn_mod\tn_unmod\tstrand`).
- **Output `features`** (`semantic.inference.feature-table-v1`): Ordered feature projection in `tsv`, `mlp_tsv`, or `json` format.

## 3. Scientific Configuration (`schema.moonwater.mod-pileup-to-features.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `minValidCoverage` | integer `>= 1` | `1` | Minimum summed `n_valid` across overlapping sites for `observed = 1`. |
| `aggregation` | `"weighted_beta"` \| `"binary_call"` | `"weighted_beta"` | Coverage-weighted `sum(n_mod) / sum(n_valid)` (associative across `mod-pileup-merge`), or thresholded `0.000000` / `1.000000`. |
| `binaryThreshold` | number `[0.0, 1.0]` | `0.5` | Cutoff for `binary_call` (`weighted_beta >= binaryThreshold`). |
| `missingPolicy` | `"mask_and_emit_na"` \| `"impute_constant"` \| `"reject"` | `"mask_and_emit_na"` | Policy for probes with `valid_cov < minValidCoverage`. |
| `missingValue` | non-empty string | `"NA"` | Token emitted for unobserved probes under `mask_and_emit_na`. |
| `imputeValue` | finite number | `0.0` | Constant formatted to 6 decimals under `impute_constant`. |
| `outputFormat` | `"tsv"` \| `"mlp_tsv"` \| `"json"` | `"tsv"` | Canonical output format (`tsv` feeds `linear-infer`; `mlp_tsv` feeds `mlp-infer` or `linear-infer` `wide_tsv`). |
| `sampleId` | non-empty string | `"sample_1"` | Sample identifier emitted in `mlp_tsv` and `json`. |
| `minObservedFraction` | number `[0.0, 1.0]` \| `null` | `null` | Optional minimum observed probe fraction guardrail. |
| `belowMinObservedPolicy` | `"warn"` \| `"reject"` | `"warn"` | Whether falling below `minObservedFraction` records `belowMinObserved: true` (`warn`) or fails closed (`reject`, exit `2`). |
| `chromMismatchPolicy` | `"reject"` \| `"ignore"` | `"reject"` | Reject silent UCSC (`chr1`) vs. Ensembl (`1`) chromosome naming mismatches. |

## 4. Guarantees & Fail-Closed Error Kinds

- Zero external crates (`moonwater-bedio` only), `#![forbid(unsafe_code)]`, `0` WASM host imports.
- Exact `feature_id` permutation equivariance and pileup row-order invariance.
- Error kinds: `invalid_config`, `compressed_input`, `empty_manifest`, `missing_feature_id`, `duplicate_feature_id`, `invalid_manifest`, `invalid_pileup`, `chrom_naming_mismatch`, `missing_features`, `below_min_observed`, `limit_exceeded`, `io_error`.
