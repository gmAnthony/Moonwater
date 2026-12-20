# Moonwater `v1.5.0` Oncology/BAM Burn-In & Six-Gate `0.1.0 -> 1.0.0` Graduation Readiness

> **Scientific honesty notice:** Every microtool and recipe in Project Moonwater retains
> `scientificValidation: "not-provided"`. Passing the checks below certifies structural,
> algorithmic, portability, and contract conformance only — never biological accuracy or
> clinical/diagnostic validation ([Constitution Articles 2 & 12](../CONSTITUTION.md)).

## Summary

- **Audit schema:** `1` (`mode`: `full`)
- **Experimental scope:** 10 `0.1.0` microtools + 4 `0.1.0` curated recipes
- **Catalog snapshot:** `v1.4.0`
- **Scientific validation:** `not-provided`
- **Overall graduation status:** **`AWAITING_MAINTAINER_APPROVAL`**
- **External binaries on audit host:** `samtools` (absent), `bcftools` (absent), `liftOver` (absent)

### Six-Gate Readiness Roll-Up

| Gate | Name | Status | Summary |
| --- | --- | --- | --- |
| 1 | Contract Spec Completeness | `GAPS_FOUND` | 7/10 tools clean, 4/4 recipes clean |
| 2 | Cross-Target & Streaming Parity | `PASS` | 10/10 tools passed (chunks: `1,13,4096` B) |
| 3 | Adversarial & PHI-Safe Error Contract v2 | `PASS` | 11/11 PHI-baited adversarial cases exited `2` with 0 leaks |
| 4 | Independent Reference Oracle | `PARTIAL_EXTERNAL_BINS_ABSENT` | 10/10 oracles present & syntax-valid; external C bins absent where required |
| 5 | Corpus Burn-In | `PASS_SYNTHETIC_ONLY` | 9/9 Part A synthetic scenarios passed (public corpus optional) |
| 6 | Maintainer 1.0.0 Graduation ADR | **`AWAITING_MAINTAINER_APPROVAL`** | Human maintainer ADR required under Constitution Article 12 |

## Part A — Self-Contained Oncology & Alignment Transform Burn-In

All synthetic BGZF SAMv1 BAM inputs were constructed in pure Python (`zlib` + `struct` + canonical 28-byte EOF marker) and the synthetic `F64` MLP model buffer was constructed in pure Python (`struct` + `json`), with zero external C tools or pip dependencies.

| Scenario | Targets | Status | Evidence |
| --- | --- | --- | --- |
| `part-a-bam-filter` | `moonwater.bam-filter@0.1.0` | `PASS` | Flags, minMapq (incl. MAPQ=255 sentinel), minReadLength, half-open BED regions, stripTags/keepTags, 1T==4T, receipt, and pure-Python BAM oracle matched (2/10 and 2/10 surviving). Note: schema exposes minReadLength only (no maxReadLength field). |
| `part-a-bam-redact` | `moonwater.bam-redact@0.1.0` | `PASS` | 0/7 PHI sentinels survived decompressed BGZF payload; @CO dropped; @RG/@PG remapped with referential integrity; mate QNAME pairing intact (mw_<hex>); sequences scrambled with QUAL/length/bam-stats preserved; seed-sensitive; 1T==4T; receipt verified. |
| `part-a-bam-chimeric-and-recipe` | `moonwater.bam-chimeric@0.1.0`, `moonwater.rna-chimeric-fusion-candidates@0.1.0` | `PASS` | BCR::ABL1 (interchromosomal_fusion, 3 reads), EML4::ALK (intrachromosomal_fusion, 2 reads), and FLT3::FLT3 (same_gene_itd, 2 reads) extracted from pure-Python SA:Z: BAM + GFF3; 1T==4T, shuffled order-invariant, receipt verified. |
| `part-a-allele-concordance-and-recipe` | `moonwater.allele-concordance@0.1.0`, `moonwater.somatic-panel-tumor-normal-qc@0.1.0` | `PASS` | Matched+chr17p-LOH+ambiguous-AF verdict=`matched` (exact=12/13, lohCompat=13/13, ambiguous=1, oppositeHom=0); swap=`swapped_or_unrelated` (oppositeHom=10); low-depth=`insufficient_sites`; BRCA1_ex2_dropout flagged; FFPE C>T altFwd=4/altRev=0; receipt verified. |
| `part-a-mod-pileup-merge-monoid` | `moonwater.mod-pileup-merge@0.1.0` | `PASS` | 5-batch Nanopore MM/ML stream verified exact monoid identity (B1+0==B1), associativity ((((B1+B2)+B3)+B4)+B5 == (B1+B2)+(B3+(B4+B5))), commutativity/permutation ((((B5+B3)+B1)+B4)+B2), and exact parity with single-pass 5-batch pileup; receipt verified. |
| `part-a-mlp-infer-and-nanopore-recipes` | `moonwater.mlp-infer@0.1.0`, `moonwater.nanopore-intraoperative-methylation-step@0.1.0`, `moonwater.nanopore-methylation-to-mlp-infer@0.1.0` | `PASS` | Pure-Python F64 safetensors MLP matched independent Python f64 oracle (6-decimal logits/probs/predictedIndex/modelSha256); abstention gate triggered all 3 reasons and cleared when met; both Nanopore recipes ran end-to-end with verified receipts. |
| `part-a-bam-umi-stats` | `moonwater.bam-umi-stats@0.1.0` | `PASS` | Duplex RX:Z: family accounting verified (6 total, 5 eligible incl. PCR dup 0x400, 4 tagged, 3 distinct families, 1 duplex family); 1T==4T; receipt verified. |
| `part-a-bed-liftover` | `moonwater.bed-liftover@0.1.0` | `PASS` | UCSC .chain exact coordinate projection verified (chr1:100-150 -> chr1:500-550, partial/unmapped dropped under minMatch=0.95); receipt verified. |
| `part-a-vcf-bcf-roundtrip` | `moonwater.vcf-to-bcf@0.1.0`, `moonwater.bcf-to-vcf@0.1.0` | `PASS` | VCF 4.2 -> BCFv2.2 BGZF -> VCF 4.2 round-trip preserved exact data rows (QUAL=., INFO/DP, FORMAT/GT:AD); 1T==4T in both directions; both receipts verified. |

## Part B — Gate-by-Gate Evidence

### Gate 1 — Contract Spec Completeness

| Tool | Spec File | Exists | Complexity | Errors | TBD/TODO | Status | Gaps |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `moonwater.allele-concordance@0.1.0` | `specs/tools/allele-concordance-v1.md` | `True` | `False` | `True` | `0` | `GAPS_FOUND` | `missing_complexity_section` |
| `moonwater.bam-chimeric@0.1.0` | `specs/tools/bam-chimeric-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.bam-filter@0.1.0` | `specs/tools/bam-filter-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.bam-redact@0.1.0` | `specs/tools/bam-redact-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.bam-umi-stats@0.1.0` | `specs/tools/bam-umi-stats-v1.md` | `True` | `False` | `False` | `0` | `GAPS_FOUND` | `missing_complexity_section`, `missing_error_contract_section` |
| `moonwater.bcf-to-vcf@0.1.0` | `specs/tools/bcf-to-vcf-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.bed-liftover@0.1.0` | `specs/tools/bed-liftover-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.mlp-infer@0.1.0` | `specs/tools/mlp-infer-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.mod-pileup-merge@0.1.0` | `specs/tools/mod-pileup-merge-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.vcf-to-bcf@0.1.0` | `specs/tools/vcf-to-bcf-v1.md` | `True` | `True` | `False` | `0` | `GAPS_FOUND` | `missing_error_contract_section` |

| Recipe | Path | Steps | `check-recipe` | Pinned | `scientificValidation` | Status |
| --- | --- | --- | --- | --- | --- | --- |
| `moonwater.nanopore-intraoperative-methylation-step@0.1.0` | `recipes/nanopore-intraoperative-methylation-step.json` | 5 | `True` | `True` | `not-provided` | `PASS` |
| `moonwater.nanopore-methylation-to-mlp-infer@0.1.0` | `recipes/nanopore-methylation-to-mlp-infer.json` | 5 | `True` | `True` | `not-provided` | `PASS` |
| `moonwater.rna-chimeric-fusion-candidates@0.1.0` | `recipes/rna-chimeric-fusion-candidates.json` | 2 | `True` | `True` | `not-provided` | `PASS` |
| `moonwater.somatic-panel-tumor-normal-qc@0.1.0` | `recipes/somatic-panel-tumor-normal-qc.json` | 4 | `True` | `True` | `not-provided` | `PASS` |

### Gate 2 — Cross-Target & Streaming Parity

Note: `moonwater.mlp-infer@0.1.0` declares `wasmArtifact.interface: "moonwater-abi-v2"` (batch multi-port envelope) and its sealed `.wasm` module also exports `moonwater-stream-v1`, compiling the `model` port on `end_port("model")` before streaming `features` line-by-line.

| Tool | Declared ABI | Streaming Mode | Golden | Receipt | `1T==4T` | WASM 0-import | Snapshot SHA | Stream Chunks | CLI vs WASM | Status |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `moonwater.allele-concordance@0.1.0` | `moonwater-abi-v2` | `moonwater-stream-v1` | `True` | `True` | n/a | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.bam-chimeric@0.1.0` | `moonwater-abi-v2` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `EXACT_EXCEPT_TRAILING_LF` | `PASS` |
| `moonwater.bam-filter@0.1.0` | `moonwater-abi-v1` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.bam-redact@0.1.0` | `moonwater-abi-v1` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.bam-umi-stats@0.1.0` | `moonwater-abi-v1` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `EXACT_EXCEPT_TRAILING_LF` | `PASS` |
| `moonwater.bcf-to-vcf@0.1.0` | `moonwater-abi-v1` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.bed-liftover@0.1.0` | `moonwater-abi-v2` | `moonwater-stream-v1` | `True` | `True` | n/a | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.mlp-infer@0.1.0` | `moonwater-abi-v2` | `batch_abi_v2_plus_buffered_model_stream_v1` | `True` | `True` | n/a | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.mod-pileup-merge@0.1.0` | `moonwater-abi-v2` | `moonwater-stream-v1` | `True` | `True` | n/a | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.vcf-to-bcf@0.1.0` | `moonwater-abi-v1` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |

### Gate 3 — Adversarial & PHI-Safe Error Contract v2

Sentinels injected into malformed/poisoned inputs: `PATIENT_MRN_9948210`, `ACGTACGT_PHI_SEQ`.

| Case | Exit | ADR-0010 JSON | Error Kind | Stdout B | No Panic | PHI Leaks | Status |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `allele-concordance` | `2` | `True` | `invalid_site` | 0 | `True` | `0` | `PASS` |
| `bam-chimeric` | `2` | `True` | `invalid_bam_magic` | 0 | `True` | `0` | `PASS` |
| `bam-filter` | `2` | `True` | `invalid_bam_magic` | 0 | `True` | `0` | `PASS` |
| `bam-redact` | `2` | `True` | `invalid_bam_magic` | 0 | `True` | `0` | `PASS` |
| `bam-umi-stats` | `2` | `True` | `invalid_bam_magic` | 0 | `True` | `0` | `PASS` |
| `bcf-to-vcf` | `2` | `True` | `not_gzip` | 0 | `True` | `0` | `PASS` |
| `bed-liftover` | `2` | `True` | `empty_or_inverted_interval` | 0 | `True` | `0` | `PASS` |
| `mlp-infer` | `2` | `True` | `malformed_safetensors` | 0 | `True` | `0` | `PASS` |
| `mod-pileup-merge` | `2` | `True` | `malformed_row` | 0 | `True` | `0` | `PASS` |
| `vcf-to-bcf` | `2` | `True` | `invalid_header` | 0 | `True` | `0` | `PASS` |
| `mlp-infer (poisoned features)` | `2` | `True` | `invalid_feature_value` | 0 | `True` | `0` | `PASS` |

### Gate 4 — Independent Reference Oracle

validation/bcf/verify_reference.py covers both bcf-to-vcf and vcf-to-bcf. Pure-Python oracles that invoke `cargo build` or standalone `target/*` binaries were compiled-checked (not executed) in offline no-`cargo` mode; equivalent pure-Python checks against `--cli-bin` ran inside Part A. Absent external C binaries (`samtools`/`bcftools`/`liftOver`) are never reported as passing.

| Tool | Oracle Script | `py_compile` | Kind | Missing External Bins | Status |
| --- | --- | --- | --- | --- | --- |
| `moonwater.allele-concordance@0.1.0` | `validation/allele-concordance/verify_reference.py` | `True` | `pure-python-stdlib` | none | `ORACLE_PRESENT_NOT_RUN_NO_CARGO` |
| `moonwater.bam-chimeric@0.1.0` | `validation/bam-chimeric/verify_reference.py` | `True` | `external:samtools` | `samtools` | `ORACLE_PRESENT_EXTERNAL_BIN_ABSENT` |
| `moonwater.bam-filter@0.1.0` | `validation/bam-filter/verify_reference.py` | `True` | `external:samtools` | `samtools` | `ORACLE_PRESENT_EXTERNAL_BIN_ABSENT` |
| `moonwater.bam-redact@0.1.0` | `validation/bam-redact/verify_reference.py` | `True` | `external:samtools` | `samtools` | `ORACLE_PRESENT_EXTERNAL_BIN_ABSENT` |
| `moonwater.bam-umi-stats@0.1.0` | `validation/bam-umi-stats/verify_reference.py` | `True` | `external:samtools` | `samtools` | `ORACLE_PRESENT_EXTERNAL_BIN_ABSENT` |
| `moonwater.bcf-to-vcf@0.1.0` | `validation/bcf/verify_reference.py` | `True` | `external:bcftools` | `bcftools` | `ORACLE_PRESENT_EXTERNAL_BIN_ABSENT` |
| `moonwater.bed-liftover@0.1.0` | `validation/bed-liftover/verify_reference.py` | `True` | `pure-python-stdlib` | none | `ORACLE_PRESENT_NOT_RUN_NO_CARGO` |
| `moonwater.mlp-infer@0.1.0` | `validation/mlp-infer/verify_reference.py` | `True` | `pure-python-stdlib` | none | `ORACLE_PRESENT_NOT_RUN_NO_CARGO` |
| `moonwater.mod-pileup-merge@0.1.0` | `validation/mod-pileup-merge/verify_reference.py` | `True` | `pure-python-stdlib` | none | `ORACLE_PRESENT_NOT_RUN_NO_CARGO` |
| `moonwater.vcf-to-bcf@0.1.0` | `validation/bcf/verify_reference.py` | `True` | `external:bcftools` | `bcftools` | `ORACLE_PRESENT_EXTERNAL_BIN_ABSENT` |

### Gate 5 — Corpus Burn-In

- **Self-contained synthetic Part A scenarios:** **9 / 9 passed** (`PASS_SYNTHETIC_ONLY`).
- **External corpus note:** External multi-GB public downloads (`validation/differential/fetch_public_corpus.py`, `run_real_corpus.py`) and live `samtools`/`bcftools`/`liftOver` differential runs remain optional host-dependent checks and were not executed offline.

### Gate 6 — Maintainer `1.0.0` Graduation ADR

- **Decision status:** **`AWAITING_MAINTAINER_APPROVAL`** (Constitution Article 12 — AI agents cannot self-approve `1.0.0` graduation).
- **Scientific validation:** `not-provided`.
- **Tier A `1.0.0` graduation candidates (9 tools, 2 recipes):** `moonwater.allele-concordance@0.1.0`, `moonwater.bam-chimeric@0.1.0`, `moonwater.bam-filter@0.1.0`, `moonwater.bam-redact@0.1.0`, `moonwater.bam-umi-stats@0.1.0`, `moonwater.bcf-to-vcf@0.1.0`, `moonwater.bed-liftover@0.1.0`, `moonwater.mod-pileup-merge@0.1.0`, `moonwater.vcf-to-bcf@0.1.0`; recipes: `moonwater.rna-chimeric-fusion-candidates@0.1.0`, `moonwater.somatic-panel-tumor-normal-qc@0.1.0`.
- **Tier B `v1.5+` multi-architecture soak track (1 tool, 2 recipes):** `moonwater.mlp-infer@0.1.0`; recipes: `moonwater.nanopore-intraoperative-methylation-step@0.1.0`, `moonwater.nanopore-methylation-to-mlp-infer@0.1.0`.

**Open items before signing a `1.0.0` graduation ADR:**

- Gate 1 spec gap: `moonwater.allele-concordance@0.1.0` (missing_complexity_section)
- Gate 1 spec gap: `moonwater.bam-umi-stats@0.1.0` (missing_complexity_section, missing_error_contract_section)
- Gate 1 spec gap: `moonwater.vcf-to-bcf@0.1.0` (missing_error_contract_section)
- Gate 4/5 optional host-dependent differential binaries absent on audit host: `bcftools`, `liftOver`, `samtools`
- Tier B `moonwater.mlp-infer@0.1.0` (and recipes `nanopore-intraoperative-methylation-step`, `nanopore-methylation-to-mlp-infer`) remains on the `v1.5+` multi-architecture soak track
- Signed maintainer `1.0.0` graduation ADR required under Constitution Article 12

## Reproducibility

```bash
python3 validation/differential/run_v150_graduation_audit.py \
  --cli-bin <PATH_TO_MOONWATER> \
  --report-md docs/v150-graduation-readiness.md
python3 -m unittest validation/differential/test_v150_graduation_audit.py -v
```

Output contains no wall-clock timestamps, elapsed timings, hostnames, or user paths, so repeated runs produce byte-identical output.
