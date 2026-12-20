# Contract: `moonwater.allele-concordance` v1 (`1.0.0`)

- **Tool ID:** `moonwater.allele-concordance`
- **Version:** `1.0.0` (`released`, ADR-0018 Phase 3; graduated via ADR-0023)
- **Domain:** `alignments` (`kind: "reducer"`)
- **Numerical profile:** Exact (`u128` rational comparisons & 6-decimal round-half-to-even ratios; zero floating-point arithmetic)
- **Dependencies:** `0` external dependencies (pure Rust `std` only), `#![forbid(unsafe_code)]`, portable (`native` + `wasm32-unknown-unknown` + `wasm32-wasip1`)
- **Scientific validation:** `not-provided` (structural sample-identity concordance primitive only; not clinical/CAP/CLIA validation)

## 1. Purpose

Deterministic, zero-dependency sample-identity concordance checker comparing two `moonwater.bam-allele-counts.summary` v1 JSON reports across a biallelic fingerprinting SNP panel.

Designed specifically for **oncology Tumor–Normal swap detection** at the browser/clinic edge before launching expensive somatic variant calling:

- **LOH-aware concordance:** In paired somatic oncology assays, germline heterozygous SNPs (`0/1` in Normal) frequently undergo Loss of Heterozygosity (LOH) in the Tumor (`0/0` or `1/1`). Under naive germline concordance, LOH falsely flags matched patient samples as swapped. A genuine sample swap between unrelated individuals produces **opposite homozygotes** (`0/0` vs `1/1`), whereas somatic LOH never converts `0/0` into `1/1`.
- Composes directly with two upstream `moonwater.bam-allele-counts` steps (with either `includeStrandCounts: false` or `includeStrandCounts: true`) inside `recipes/somatic-panel-tumor-normal-qc.json`.

## 2. Ports & Streaming ABI

- **Inputs (`moonwater-abi-v2` + `moonwater-stream-v1`, port order `["sampleA", "sampleB"]`):**
  - `sampleA`: `moonwater.bam-allele-counts.summary` v1 (`semantic.alignments.exact-allele-counts-v1`)
  - `sampleB`: `moonwater.bam-allele-counts.summary` v1 (`semantic.alignments.exact-allele-counts-v1`)
- **Output:**
  - `concordance`: `moonwater.allele-concordance.summary` v1 (`semantic.alignments.sample-concordance-v1`)

## 3. Configuration (`schema.moonwater.allele-concordance.v1`)

All fields are optional in JSON config (omitted fields resolve to defaults); unknown keys, duplicate keys, nested values, and trailing bytes are rejected (`InvalidConfig`, exit code 3):

| Field | Type | Bounds | Default | Semantics |
| --- | --- | --- | --- | --- |
| `minDepth` | integer | `1..=1000000000` | `20` | Minimum site `depth` required in both `sampleA` and `sampleB`. |
| `homRefMaxAf` | decimal string | `[0, 1]`, `<= 12` frac digits | `"0.10"` | `altCount / depth <= homRefMaxAf` calls `HomRef` (`0/0`). |
| `hetMinAf` | decimal string | `[0, 1]`, `<= 12` frac digits | `"0.25"` | Lower inclusive bound for `Het` (`0/1`). |
| `hetMaxAf` | decimal string | `[0, 1]`, `<= 12` frac digits | `"0.75"` | Upper inclusive bound for `Het` (`0/1`). |
| `homAltMinAf` | decimal string | `[0, 1]`, `<= 12` frac digits | `"0.90"` | `altCount / depth >= homAltMinAf` calls `HomAlt` (`1/1`). |
| `minInformativeSites` | integer | `1..=1000000000` | `10` | Minimum informative sites required to emit `"matched"` or `"swapped_or_unrelated"`. |
| `minConcordance` | decimal string | `[0, 1]`, `<= 12` frac digits | `"0.90"` | Minimum `lohAwareConcordance` required for `"matched"`. |
| `maxOppositeHomSites` | integer | `0..=1000000000` | `0` | Maximum allowed opposite-homozygote sites for `"matched"`. |

**Ordering invariant:** `0 <= homRefMaxAf < hetMinAf <= hetMaxAf < homAltMinAf <= 1`.

## 4. Exact Semantics & Fail-Closed Rules

1. **Input validation:** Both `sampleA` and `sampleB` must be valid UTF-8 JSON objects containing a `"sites"` array. Each site object must provide `chrom` (non-empty printable ASCII), `pos` (`>= 1`), `ref` (`A|C|G|T`, case-normalized uppercase), `alt` (`A|C|G|T != ref`), `depth` (`u64`), `refCount` (`u64`), and `altCount` (`u64`). Extra fields (such as `includeStrandCounts: true` strand counters) are ignored cleanly.
2. **Count consistency:** Every site must satisfy `refCount + altCount <= depth` (else `inconsistent_counts`, exit code 2).
3. **Duplicate site rejection:** Duplicate `(chrom, pos, ref, alt)` keys within a single sample fail closed (`duplicate_site`, exit code 2).
4. **Contig mismatch guardrail:** If both samples have `>= 1` sites and `sharedSites == 0`, and normalizing `"chr"` prefixes would yield `>= 1` overlapping sites, fail closed (`chrom_mismatch`, exit code 2).
5. **Exact genotype classification:** On each shared site where `depthA >= minDepth` and `depthB >= minDepth` (`depthPassingSites += 1`), each sample's exact allele fraction `altCount / depth` is compared against the 12-decimal scaled thresholds via exact `u128` cross-multiplication:
   - `HomRef`: `altCount * 10^12 <= homRefMaxAf_scaled * depth`
   - `Het`: `hetMinAf_scaled * depth <= altCount * 10^12 <= hetMaxAf_scaled * depth`
   - `HomAlt`: `altCount * 10^12 >= homAltMinAf_scaled * depth`
   - Otherwise `Ambiguous` (e.g., subclonal copy-number shift in `(0.10, 0.25)` or `(0.75, 0.90)`).
6. **Informative sites & concordance:**
   - If either sample is `Ambiguous`, `ambiguousAfSites += 1`.
   - Otherwise `informativeSites += 1`:
     - `exactMatchSites += 1` iff `gtA == gtB`.
     - `oppositeHomSites += 1` iff `(gtA, gtB)` is `(HomRef, HomAlt)` or `(HomAlt, HomRef)`.
     - `lohCompatibleSites += 1` iff NOT opposite homozygote (`informativeSites - oppositeHomSites`).
7. **Exact 6-decimal ratios (round-half-to-even):**
   - `exactConcordance = exactMatchSites / informativeSites` (or `null` if `informativeSites == 0`)
   - `lohAwareConcordance = lohCompatibleSites / informativeSites` (or `null` if `informativeSites == 0`)
   - `oppositeHomRate = oppositeHomSites / informativeSites` (or `null` if `informativeSites == 0`)
   - `meanAbsAfDiff`: mean over all `depthPassingSites` of `|af6(sampleA) - af6(sampleB)|`, where `af6 = round_half_even(altCount * 10^6, depth)` matches `bam-allele-counts`'s exact 6-decimal `altFraction` (or `null` if `depthPassingSites == 0`).
8. **Verdict:**
   - `"insufficient_sites"` when `informativeSites < minInformativeSites`
   - `"matched"` when `informativeSites >= minInformativeSites`, `oppositeHomSites <= maxOppositeHomSites`, and `lohCompatibleSites * 10^12 >= minConcordance_scaled * informativeSites`
   - `"swapped_or_unrelated"` otherwise.

## 5. Canonical JSON Output

Strictly ascending ASCII keys, compact JSON followed by `\n`:

```json
{"ambiguousAfSites":0,"depthPassingSites":12,"exactConcordance":"0.916667","exactMatchSites":11,"informativeSites":12,"lohAwareConcordance":"1.000000","lohCompatibleSites":12,"lowDepthSites":0,"meanAbsAfDiff":"0.050833","oppositeHomRate":"0.000000","oppositeHomSites":0,"sampleASiteCount":12,"sampleBSiteCount":12,"sharedSites":12,"verdict":"matched"}
```

## 6. Analytical Complexity

- **Time:** Single-pass JSON parse of `sampleA` and `sampleB` into coordinate-keyed `BTreeMap<(chrom, pos, ref, alt), SiteCounts>` maps followed by ordered comparison: `O((N_A + N_B) log(N_A + N_B))` worst-case comparison bound (linear `O(N_A + N_B)` JSON scan and merge traversal, where `N_A, N_B <= max_sites`).
- **Space:** `O(N_A + N_B)` memory bounded by `max_sites` per sample (mapped from CLI `max_records`, default `1_000_000` in library / CLI limit) and bounded raw JSON input buffers `<= max_input_bytes` per port (mapped from CLI `max_decompressed_bytes`, default `64 MiB` in library).

## Error Contract & Exit Codes

Under the unified `moonwater` CLI (`crates/cli/src/registry.rs`, ADR-0010 Error Contract v2), errors emit canonical PHI-safe JSON on `stderr` with 0 bytes on `stdout`. Diagnostics never echo raw `chrom`, `ref`, `alt`, or JSON values (site-level diagnostics report the 0-based `sites` array index):

| Exit Code | Error Kind(s) | Meaning |
| --- | --- | --- |
| `0` | — | Success; canonical concordance JSON summary emitted on `stdout`. |
| `1` | `io_error` | File or stream I/O failure. |
| `2` | `invalid_json`, `invalid_site`, `duplicate_site`, `inconsistent_counts`, `chrom_mismatch` | Malformed JSON/UTF-8, schema violation, duplicate `(chrom, pos, ref, alt)` key, `refCount + altCount > depth`, or `chr`-prefix contig naming mismatch. |
| `3` | `invalid_config`, `invalid_usage` | Invalid JSON config (unknown/duplicate key, out-of-range threshold, or violated ordering invariant). |
| `4` | `input_too_large`, `too_many_sites` | Execution limit exceeded (`max_input_bytes` mapped from CLI `max_decompressed_bytes`, or `max_sites` mapped from CLI `max_records`). |
