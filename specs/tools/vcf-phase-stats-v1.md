# Tool Contract: `moonwater.vcf-phase-stats` v0.1.0 (`experimental`)

- **Tool ID:** `moonwater.vcf-phase-stats`
- **Version:** `0.1.0` (`experimental`)
- **Domain:** `variants`
- **Kind:** `reducer`
- **Governing ADR:** [ADR-0036](../../docs/decisions/0036-goal-5-wave-b-longread-and-phasing-qc.md) (Accepted 2026-12-30)
- **Numerical profile:** Exact integer counts + exact `u128` 6-decimal round-half-to-even ratios
- **Scientific validation:** `not-provided`

## 1. Purpose

Zero-dependency, single-pass streaming closed-form phase-block QC calculator over plain-text VCF 4.2/4.3 files with `FORMAT/GT` and `FORMAT/PS` fields, reporting genome-wide and per-chromosome phased heterozygous site fractions, multi-site and singleton phase-block counts, total phased span, exact N50/NG50 block span, and largest block metrics.

## 2. Ports & Streaming ABI

- **ABIs:** `moonwater-abi-v1` + `moonwater-stream-v1` (`STREAM_PORT_ORDER = ["variants"]`, `0` WASM host imports, `0` external crates).
- **Input port `variants`:** `semantic.variants.plain-text-vcf` (plain-text VCF 4.x; compressed input rejected fail-closed).
- **Output port `summary`:** `moonwater.vcf-phase-stats.summary` (`json.canonical-v1`, alphabetically sorted keys).

## 3. Scientific Configuration (`schema.moonwater.vcf-phase-stats.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `sample` | `string \| null` | `null` | Target sample column name. Auto-selects the sole sample in single-sample VCFs; fails closed with `ambiguous_sample` (exit `3`) on multi-sample VCFs when `null` (ADR-0036 §4 Decision #3). |
| `passOnly` | `boolean` | `true` | Count only records with `FILTER == "PASS"` or `"."`. |
| `snpOnly` | `boolean` | `false` | Restrict evaluation to single-nucleotide variants (`len(REF) == 1` and every ALT allele has `len == 1` and is not `*` or `.`). |
| `genomeLengthBp` | `integer >= 1 \| null` | `null` | Optional reference genome length for exact `ng50Bp` (`null` when omitted). |
| `allowImplicitChromBlock` | `boolean` | `false` | When `true`, assign `|`-phased heterozygous sites lacking `FORMAT/PS` to an implicit per-chromosome block; when `false` (default), count under `phasedWithoutPsSites` and exclude from `PS` blocks (ADR-0036 §4 Decision #4). |

## 4. Exact Semantics & Invariants

- A diploid genotype `GT` is a **heterozygous site** iff it has exactly two non-missing non-negative integer allele indices `a != b` separated by `|` (**phased**) or `/` (**unphased**).
- Each phase block `(chrom, ps)` spans `max_pos - min_pos` for blocks with `>= 2` sites (`multiSiteBlocks`); single-site blocks (`variant_count == 1`) have span `0` (`singletonBlocks`).
- Exact N50 is the largest span `L` in descending order whose cumulative span is `>= ceil(totalPhasedSpanBp / 2)` (or `0` if `totalPhasedSpanBp == 0`). Exact NG50 uses `ceil(genomeLengthBp / 2)` (or `0` if `totalPhasedSpanBp < ceil(genomeLengthBp / 2)`).
- **Conservation laws:** `totalHetSites == phasedHetSites + unphasedHetSites`, `phasedHetSites == phasedWithPsSites + phasedWithoutPsSites`, and `n50Bp <= maxBlockSpanBp`.
