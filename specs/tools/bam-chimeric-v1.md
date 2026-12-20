# Contract: `moonwater.bam-chimeric` v1.0.0

- **Tool ID:** `moonwater.bam-chimeric`
- **Version:** `1.0.0` (`released`, ADR-0018 Phase 2; graduated via ADR-0023)
- **Domain / Kind:** `alignments` / `reducer`
- **Numerical Profile:** Exact (zero floating-point operations; exact `u64`/`u128` arithmetic and exact 6-decimal round-half-to-even string ratios)
- **Dependency Classification:** Optional read-only format adapter reusing `moonwater-bamio` (ADR-0004 / ADR-0012 Option 2A pure-Rust `flate2 1.1.11`, zero C dependencies, zero new external crates in `Cargo.lock`) and zero-dependency `moonwater-bedio`; `#![forbid(unsafe_code)]`; portable across native, `wasm32-unknown-unknown` (0 host imports), and `wasm32-wasip1`.
- **Execution Interfaces:** Native CLI (`moonwater-bam-chimeric` / `moonwater run moonwater.bam-chimeric`), `moonwater-abi-v2`, and `moonwater-stream-v1` (`STREAM_PORT_ORDER = ["genes", "alignments"]`).
- **Scientific Validation:** `not-provided` (structural and algorithmic conformance only; not a validated clinical fusion diagnostic).

## 1. Purpose & Scope

`moonwater.bam-chimeric` extracts, canonicalizes, clusters, and gene-annotates chimeric split-read breakpoint junctions directly from a BGZF/gzip SAMv1 §4.2 binary BAM stream carrying SAMv1 `SA:Z:` chimeric/supplementary auxiliary tags (as emitted by `minimap2`, `STAR`, or `bwa-mem`) paired with an optional or populated BED3+ gene/exon annotation track (e.g., piped directly from `moonwater.gff-to-bed`).

### In Scope
- Streaming single-pass extraction of split-read breakpoints from primary alignments carrying `SA:Z:` tags (`minimap2` / `STAR` / `bwa-mem` chimeric RNA fusion and `NASVar` fusion/ITD outputs).
- Exact SAMv1 §4.2.2 `CG:B,I` long-CIGAR decoding on BAM records and strict SAMv1 CIGAR parsing on `SA:Z:` partner entries.
- Strand-exact query-coordinate projection on the original 5'→3' sequenced read, supporting both clean splits, unaligned insertion gaps, and breakpoint microhomology, as well as multi-segment (`>= 3` segments) long-read chimeras.
- Explicit orientation canonicalization (`canonicalizeOrientation = true` default for unstranded DNA/cDNA; `false` for stranded direct RNA).
- Order-independent connected-component breakpoint clustering (`L_inf <= clusterDistance` on `(bp5p, bp3p)`), exact weighted lower-median representative breakpoints, and deterministic gene annotation via 1-bp aligned anchor bases against BED4+ intervals.
- Explicit oncology classification into `interchromosomal_fusion`, `intrachromosomal_fusion`, `same_gene_itd` (e.g., `FLT3-ITD`), `interchromosomal_chimera`, and `intrachromosomal_chimera`.
- Silent chromosome-naming mismatch guardrail (`chromMismatchPolicy = "reject"` default) catching `chr1`/`chrM` vs `1`/`MT` mismatches between BAM `@SQ` headers and BED `genes`.

### Out of Scope
- Upstream alignment (`minimap2`, `STAR`), statistical fusion scoring, expression quantification, discordant read-pair spanning evidence without `SA:Z:`, or clinical variant/fusion interpretation.
- Plain-text SAM, binary CRAM, uncompressed BAM, or compressed BED streams (rejected fail-closed with exit code `2`).

## 2. Inputs & Outputs

### Named Input Ports (`moonwater-abi-v2` / `moonwater-stream-v1`)
Streaming port ingestion order: `["genes", "alignments"]` (small BED gene table indexed first so multi-GB BAM files stream in `O(1)` per-record working memory).

1. **`alignments`** (`bytes` v1, semantic contract `semantic.alignments.bam-v1`, required):
   - BGZF-compressed (SAMv1 §4.1) or RFC 1952 gzip-compressed SAMv1 §4.2 binary BAM stream starting with `BAM\x01`.
2. **`genes`** (`bytes` v1, semantic contract `semantic.intervals.plain-text-bed3`, required):
   - Plain-text tab-separated BED3+ gene/exon intervals conforming to `moonwater-bedio` (0-based half-open `[start, end)` with `start < end`, blank/UCSC header lines skipped, compressed input rejected).
   - Column 4 (if present, valid UTF-8, non-empty, and not `"."`) supplies the gene symbol used for breakpoint annotation.
   - An empty/comment-only `genes` stream is valid (`geneCount = 0`) and emits unannotated chimeric breakpoints (`gene5p: null`, `gene3p: null`, `fusionName: null`).

### Output Port
- **`fusions`** (`moonwater.bam-chimeric.report` v1, semantic contract `semantic.alignments.chimeric-fusions-v1`):
  - Canonical UTF-8 JSON (lexicographically sorted ASCII object keys at every level, exact integers/booleans/strings/nulls, no insignificant whitespace; native CLI appends a single `\n`, WASM omits the trailing `\n`).

## 3. Scientific Configuration (`schema.moonwater.bam-chimeric.v1`)

All fields are optional in JSON config and default to the exact values below. Unknown fields are rejected fail-closed (exit `3`).

| Field | Type | Default | Constraint / Semantics |
| --- | --- | --- | --- |
| `minMapq` | integer | `20` | `0..=255`. Applied symmetrically to the primary alignment AND every `SA:Z:` partner segment. When `> 0`, segments with `mapq == 255` (unavailable sentinel) or `mapq < minMapq` are excluded. |
| `minAlignedBases` | integer | `25` | `>= 1`. Minimum CIGAR reference-aligned match/mismatch bases (`M` + `=` + `X`) required on each chimeric segment. |
| `minClipBases` | integer | `15` | `>= 0`. Minimum total soft+hard clipped bases (`S` + `H`) required on each surviving chimeric segment. |
| `clusterDistance` | integer | `50` | `>= 0`. Maximum `L_inf` breakpoint distance in bp (`|bp5p_i - bp5p_j| <= clusterDistance` and `|bp3p_i - bp3p_j| <= clusterDistance`) for connected-component clustering within the same `(chrom5p, strand5p, chrom3p, strand3p)` key. |
| `minSupportingReads` | integer | `2` | `>= 1`. Minimum supporting split-read junction observations required for a cluster to be emitted. |
| `minIntrachromDistance` | integer | `10000` | `>= 0`. Minimum breakpoint separation `|bp5p - bp3p|` required for same-chromosome clusters unless both endpoints fall in the same annotated gene with `allowSameGeneItd = true`. |
| `allowSameGeneItd` | boolean | `true` | When `true`, same-chromosome clusters whose `gene5p` and `gene3p` resolve to the same non-null gene name are retained regardless of `minIntrachromDistance` and classified as `same_gene_itd`. When `false`, same-gene intrachromosomal clusters are excluded. |
| `canonicalizeOrientation` | boolean | `true` | When `true`, merges each directed junction `(c5, s5, b5) -> (c3, s3, b3)` with its physical reverse-complement `(c3, !s3, b3) -> (c5, !s5, b5)` by choosing the lexicographically smaller tuple `(c5, b5, s5, c3, b3, s3)` (`'+' < '-'`), recording `forwardReads` vs `reverseReads`. When `false`, preserves raw read 5'→3' orientation (`reverseReads = 0`). |
| `primaryOnly` | boolean | `true` | When `true`, excludes secondary (`0x100`), QC-fail (`0x200`), duplicate (`0x400`), and supplementary (`0x800`) records so each chimeric read is counted once via its primary record's `SA:Z:` tag. Unmapped (`0x4`), `ref_id < 0`, and `pos < 0` records are always excluded. |
| `chromMismatchPolicy` | enum | `"reject"` | `"reject"` or `"ignore"`. Under `"reject"`, when `genes` is non-empty, BAM has `>= 1` reference, 0 gene chromosomes match the BAM header verbatim, and at least one pair matches under `moonwater_bedio::normalize_chrom`, fails closed with `chrom_naming_mismatch` (exit `2`). |
| `requireBgzfEof` | boolean | `false` | When `true`, fails closed with `missing_bgzf_eof` (exit `2`) if the trailing 28-byte SAMv1 §4.1.2 BGZF EOF block is absent. |

## 4. Exact Algorithm

### 4.1 Record Eligibility & `SA:Z:` Parsing
1. Increment `recordsScanned` for every decoded BAM record.
2. Exclude records with `is_unmapped()` (`0x4`), `ref_id < 0`, or `pos < 0`. Under `primaryOnly = true`, also exclude records with `(flag & 0xF00) != 0`.
3. Increment `eligibleRecords` for every surviving record.
4. Inspect SAMv1 auxiliary tags via `AuxIter`:
   - If tag `SA` is present:
     - Its value MUST be `AuxValue::String` (`Z`), non-empty valid UTF-8. Otherwise fail closed with `invalid_sa_tag` (exit `2`).
     - Parse semicolon-delimited entries `rname,pos,strand,CIGAR,mapQ,NM;` (a trailing `;` is required per SAMv1 `(rname,pos,strand,CIGAR,mapQ,NM;)+`, and empty intermediate entries are rejected).
     - Validate `rname` is non-empty, not `"*"`, and exists in the BAM header `@SQ` dictionary (unknown reference fails closed with `unknown_sa_reference`, exit `2`).
     - Validate `pos` is a positive integer `>= 1` (`ref_start = pos - 1`), `strand` is `"+"` or `"-"`, `CIGAR` is a valid non-empty SAMv1 CIGAR string (`[0-9]+[MIDNSHP=X]+`, zero-length ops rejected), `mapQ` is an integer in `0..=255`, and `NM` is a non-negative integer.
     - Reject duplicate `SA` tags on a single record with `invalid_sa_tag` (exit `2`).
   - Records without an `SA` tag are non-chimeric and skipped cleanly.
   - Records with a valid `SA:Z:` tag increment `chimericReads`.

### 4.2 Query-Coordinate Projection & Junction Extraction
For each alignment segment (the primary BAM record plus every parsed `SA:Z:` entry):
- Compute from its CIGAR (left-to-right on the reference):
  - `leading_clip`: sum of leading `S`/`H` lengths before the first non-clip operation.
  - `trailing_clip`: sum of trailing `S`/`H` lengths after the last non-clip operation.
  - `total_clip`: sum of all `S`/`H` lengths.
  - `aligned_bases`: sum of `M`, `=`, `X` lengths.
  - `query_aligned_span`: sum of `M`, `I`, `=`, `X` lengths.
  - `ref_span`: sum of `M`, `D`, `N`, `=`, `X` lengths (`ref_end = ref_start + ref_span`).
- Keep the segment iff:
  - `ref_span >= 1` and `query_aligned_span >= 1`,
  - `aligned_bases >= minAlignedBases`,
  - `total_clip >= minClipBases`, and
  - `minMapq == 0 || (mapq != 255 && mapq >= minMapq)`.
- Project onto the original 5'→3' sequenced read coordinates `[q_start, q_end)`:
  - If `strand == '+'`: `q_start = leading_clip`, `q_end = leading_clip + query_aligned_span`.
  - If `strand == '-'`: `q_start = trailing_clip`, `q_end = trailing_clip + query_aligned_span`.
- Sort surviving segments by `(q_start, q_end, chrom, ref_start, strand)`.
- For every adjacent pair `(seg_a, seg_b)` with `seg_a.q_start < seg_b.q_start && seg_a.q_end < seg_b.q_end`:
  - `bp5p = if seg_a.strand == '+' { seg_a.ref_end } else { seg_a.ref_start }`
  - `bp3p = if seg_b.strand == '+' { seg_b.ref_start } else { seg_b.ref_end }`
  - Increment `junctionsObserved`.
  - Canonicalize orientation if `canonicalizeOrientation == true`:
    - Let forward tuple `F = (c5, bp5p, s5, c3, bp3p, s3)` and reverse-complement tuple `R = (c3, bp3p, flip(s3), c5, bp5p, flip(s5))`.
    - If `R < F` (byte-lexicographic chrom, ascending bp, `'+' < '-'`), emit under `R` with `is_reverse = true` (swapping `(mapq5p, aligned5p)` and `(mapq3p, aligned3p)` accordingly); otherwise emit under `F` with `is_reverse = false`.
  - Aggregate exact per-point counts `(count, forward_count, reverse_count, mapq5p_sum, mapq3p_sum, aligned5p_sum, aligned3p_sum)` keyed by `(chrom5p, strand5p, chrom3p, strand3p, bp5p, bp3p)`. Enforces execution cap `max_unique_breakpoints` (fail closed exit `4`).

### 4.3 Order-Independent Connected-Component Clustering & Gene Annotation
1. Within each `(chrom5p, strand5p, chrom3p, strand3p)` group, sort distinct `(bp5p, bp3p)` points ascending by `(bp5p, bp3p)`.
2. Build exact connected components via disjoint-set union (union-find) linking any pair `(i, j)` with `bp5p[j] - bp5p[i] <= clusterDistance` and `|bp3p[j] - bp3p[i]| <= clusterDistance`.
3. For each connected component:
   - Sum `supportingReads`, `forwardReads`, `reverseReads`, `mapq5p_sum`, `mapq3p_sum`, `aligned5p_sum`, `aligned3p_sum`, and compute exact `bp5pMin`, `bp5pMax`, `bp3pMin`, `bp3pMax`.
   - Exclude clusters with `supportingReads < minSupportingReads`.
   - Representative `bp5p` = exact weighted lower median of observed `bp5p` values (element at 0-based rank `(supportingReads - 1) / 2` in ascending sorted multiset).
   - Representative `bp3p` = exact weighted lower median of observed `bp3p` values (element at 0-based rank `(supportingReads - 1) / 2` in ascending sorted multiset).
   - Annotate `gene5p` using the 1-bp aligned anchor base of the 5' breakpoint (`bp5p.saturating_sub(1)` if `strand5p == '+'` else `bp5p`) and `gene3p` using the 1-bp aligned anchor base of the 3' breakpoint (`bp3p` if `strand3p == '+'` else `bp3p.saturating_sub(1)`). Among all BED intervals `[start, end)` on that chromosome containing the anchor base with a non-empty non-`"."` column-4 name, choose the byte-lexicographically smallest gene name.
   - Compute `same_gene = (chrom5p == chrom3p) && gene5p.is_some() && gene5p == gene3p`.
   - Apply intrachromosomal filter & `eventType`:
     - If `chrom5p != chrom3p`: keep; `eventType = "interchromosomal_fusion"` if both genes are present else `"interchromosomal_chimera"`.
     - If `same_gene`: keep iff `allowSameGeneItd == true`; `eventType = "same_gene_itd"`.
     - Otherwise (`chrom5p == chrom3p && !same_gene`): keep iff `bp5p.abs_diff(bp3p) >= minIntrachromDistance`; `eventType = "intrachromosomal_fusion"` if both genes are present else `"intrachromosomal_chimera"`.
   - `fusionName = Some(format!("{g5}::{g3}"))` when both `gene5p` and `gene3p` are `Some`, else `None`.
   - Format `meanMapq5p`, `meanMapq3p`, `meanAlignedBases5p`, `meanAlignedBases3p` as exact 6-decimal round-half-to-even strings via exact `u128` arithmetic (`num / supportingReads`).
4. Sort surviving `candidates` by `supportingReads` descending, then `(chrom5p, bp5p, strand5p, chrom3p, bp3p, strand3p)` ascending.

## 5. Execution Limits & Error Contract (v2)

Execution limits never alter valid scientific outputs:
- `max_decompressed_bytes`: `4 GiB` native (`64 MiB` legacy WASM; streaming WASM defaults to `StreamMeta` cap).
- `max_line_bytes`: `1 MiB` for BED `genes`.
- `max_records`: `50,000,000` native (`500,000` browser WASM) for BED `genes`.
- `max_unique_breakpoints`: `1,000,000` native (`200,000` browser WASM); exceeded -> `too_many_breakpoints` (exit `4`).

Error exit codes & PHI safety:
- `0`: success.
- `1`: I/O error (`io_error`).
- `2`: invalid input (`invalid_bam`, `invalid_gzip`, `missing_bgzf_eof`, `invalid_sa_tag`, `unknown_sa_reference`, `chrom_naming_mismatch`, `invalid_gene_name`, `compressed_input`, BED parse errors). Diagnostics **never** echo read names (`QNAME`), raw sequences, or raw `SA:Z:` strings.
- `3`: invalid config (`invalid_config`).
- `4`: execution limit exceeded (`decompressed_too_large`, `line_too_long`, `too_many_records`, `too_many_breakpoints`, `overflow`).
