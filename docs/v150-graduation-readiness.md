# Moonwater `v1.5.0` Oncology/BAM Burn-In & Six-Gate `0.1.0 -> 1.0.0` Graduation Readiness

> **Scientific honesty notice:** Every microtool and recipe in Project Moonwater retains
> `scientificValidation: "not-provided"`. Passing the checks below certifies structural,
> algorithmic, portability, and contract conformance only — never biological accuracy or
> clinical/diagnostic validation ([Constitution Articles 2 & 12](../CONSTITUTION.md)).

## Summary

- **Audit schema:** `2` (`mode`: `full`)
- **Cohort scope:** 10 graduated `1.0.0` (`released`) + 0 retained `0.1.0` (`experimental`) microtools; 4 graduated `1.0.0` + 0 retained `0.1.0` curated recipes
- **Catalog snapshot:** `v1.7.0`
- **Scientific validation:** `not-provided`
- **Overall graduation status:** **`ALL_10_GRADUATED_1_0_0`** ([ADR-0023](decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md), [ADR-0024](decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md))
- **ADR-0023 verified external binaries (static record):** `samtools` (1.19.2), `bcftools` (1.19), `bedtools` (v2.31.1), `seqkit` (v2.3.0), `tabix` (htslib 1.19), `liftOver` (absent (pure-Python exact-rational oracle used))

### Six-Gate Readiness Roll-Up

| Gate | Name | Status | Summary |
| --- | --- | --- | --- |
| 1 | Contract Spec Completeness | `PASS` | 10/10 tools clean, 4/4 recipes clean |
| 2 | Cross-Target & Streaming Parity | `PASS` | 10/10 tools passed (chunks: `1,13,4096` B) |
| 3 | Adversarial & PHI-Safe Error Contract v2 | `PASS` | 11/11 PHI-baited adversarial cases exited `2` with 0 leaks |
| 4 | Independent Reference Oracle | `PASS` | 10/10 oracles present & syntax-valid; deterministic differential & cohort burn-in verified (`liftOver` absent) |
| 5 | Corpus Burn-In | `PASS` | 9/9 Part A synthetic scenarios passed; 0 high-severity scientific divergences |
| 6 | Maintainer 1.0.0 Graduation ADR | **`APPROVED_ALL_GRADUATED`** | ADR-0023 + ADR-0024 accepted: 10/10 tools & 4/4 recipes graduated to `1.0.0` (`0` experimental) |

## Part A — Self-Contained Oncology & Alignment Transform Burn-In

All synthetic BGZF SAMv1 BAM inputs were constructed in pure Python (`zlib` + `struct` + canonical 28-byte EOF marker) and the synthetic `F64` MLP model buffer was constructed in pure Python (`struct` + `json`), with zero external C tools or pip dependencies.

| Scenario | Targets | Status | Evidence |
| --- | --- | --- | --- |
| `part-a-bam-filter` | `moonwater.bam-filter@1.0.0` | `PASS` | Flags, minMapq (incl. MAPQ=255 sentinel), minReadLength, half-open BED regions, stripTags/keepTags, 1T==4T, receipt, and pure-Python BAM oracle matched (2/10 and 2/10 surviving). Note: schema exposes minReadLength only (no maxReadLength field). |
| `part-a-bam-redact` | `moonwater.bam-redact@1.0.0` | `PASS` | 0/7 PHI sentinels survived decompressed BGZF payload; @CO dropped; @RG/@PG remapped with referential integrity; mate QNAME pairing intact (mw_<hex>); sequences scrambled with QUAL/length/bam-stats preserved; seed-sensitive; 1T==4T; receipt verified. |
| `part-a-bam-chimeric-and-recipe` | `moonwater.bam-chimeric@1.0.0`, `moonwater.rna-chimeric-fusion-candidates@1.0.0` | `PASS` | BCR::ABL1 (interchromosomal_fusion, 3 reads), EML4::ALK (intrachromosomal_fusion, 2 reads), and FLT3::FLT3 (same_gene_itd, 2 reads) extracted from pure-Python SA:Z: BAM + GFF3; 1T==4T, shuffled order-invariant, receipt verified. |
| `part-a-allele-concordance-and-recipe` | `moonwater.allele-concordance@1.0.0`, `moonwater.somatic-panel-tumor-normal-qc@1.0.0` | `PASS` | Matched+chr17p-LOH+ambiguous-AF verdict=`matched` (exact=12/13, lohCompat=13/13, ambiguous=1, oppositeHom=0); swap=`swapped_or_unrelated` (oppositeHom=10); low-depth=`insufficient_sites`; BRCA1_ex2_dropout flagged; FFPE C>T altFwd=4/altRev=0; receipt verified. |
| `part-a-mod-pileup-merge-monoid` | `moonwater.mod-pileup-merge@1.0.0` | `PASS` | 5-batch Nanopore MM/ML stream verified exact monoid identity (B1+0==B1), associativity ((((B1+B2)+B3)+B4)+B5 == (B1+B2)+(B3+(B4+B5))), commutativity/permutation ((((B5+B3)+B1)+B4)+B2), and exact parity with single-pass 5-batch pileup; receipt verified. |
| `part-a-mlp-infer-and-nanopore-recipes` | `moonwater.mlp-infer@1.0.0`, `moonwater.nanopore-intraoperative-methylation-step@1.0.0`, `moonwater.nanopore-methylation-to-mlp-infer@1.0.0` | `PASS` | Pure-Python F64 safetensors MLP matched independent Python f64 oracle (6-decimal logits/probs/predictedIndex/modelSha256); abstention gate triggered all 3 reasons and cleared when met; both Nanopore recipes ran end-to-end with verified receipts. |
| `part-a-bam-umi-stats` | `moonwater.bam-umi-stats@1.0.0` | `PASS` | Duplex RX:Z: family accounting verified (6 total, 5 eligible incl. PCR dup 0x400, 4 tagged, 3 distinct families, 1 duplex family); 1T==4T; receipt verified. |
| `part-a-bed-liftover` | `moonwater.bed-liftover@1.0.0` | `PASS` | UCSC .chain exact coordinate projection verified (chr1:100-150 -> chr1:500-550, partial/unmapped dropped under minMatch=0.95); receipt verified. |
| `part-a-vcf-bcf-roundtrip` | `moonwater.vcf-to-bcf@1.0.0`, `moonwater.bcf-to-vcf@1.0.0` | `PASS` | VCF 4.2 -> BCFv2.2 BGZF -> VCF 4.2 round-trip preserved exact data rows (QUAL=., INFO/DP, FORMAT/GT:AD); 1T==4T in both directions; both receipts verified. |

## Part B — Gate-by-Gate Evidence

### Gate 1 — Contract Spec Completeness

| Tool | Maturity | Spec File | Exists | Complexity | Errors | TBD/TODO | Status | Gaps |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `moonwater.allele-concordance@1.0.0` | `released` | `specs/tools/allele-concordance-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.bam-chimeric@1.0.0` | `released` | `specs/tools/bam-chimeric-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.bam-filter@1.0.0` | `released` | `specs/tools/bam-filter-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.bam-redact@1.0.0` | `released` | `specs/tools/bam-redact-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.bam-umi-stats@1.0.0` | `released` | `specs/tools/bam-umi-stats-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.bcf-to-vcf@1.0.0` | `released` | `specs/tools/bcf-to-vcf-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.bed-liftover@1.0.0` | `released` | `specs/tools/bed-liftover-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.mlp-infer@1.0.0` | `released` | `specs/tools/mlp-infer-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.mod-pileup-merge@1.0.0` | `released` | `specs/tools/mod-pileup-merge-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |
| `moonwater.vcf-to-bcf@1.0.0` | `released` | `specs/tools/vcf-to-bcf-v1.md` | `True` | `True` | `True` | `0` | `PASS` | none |

| Recipe | Maturity | Path | Steps | `check-recipe` | Pinned | `scientificValidation` | Status |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `moonwater.nanopore-intraoperative-methylation-step@1.0.0` | `released` | `recipes/nanopore-intraoperative-methylation-step.json` | 5 | `True` | `True` | `not-provided` | `PASS` |
| `moonwater.nanopore-methylation-to-mlp-infer@1.0.0` | `released` | `recipes/nanopore-methylation-to-mlp-infer.json` | 5 | `True` | `True` | `not-provided` | `PASS` |
| `moonwater.rna-chimeric-fusion-candidates@1.0.0` | `released` | `recipes/rna-chimeric-fusion-candidates.json` | 2 | `True` | `True` | `not-provided` | `PASS` |
| `moonwater.somatic-panel-tumor-normal-qc@1.0.0` | `released` | `recipes/somatic-panel-tumor-normal-qc.json` | 4 | `True` | `True` | `not-provided` | `PASS` |

### Gate 2 — Cross-Target & Streaming Parity

Note: `moonwater.mlp-infer@1.0.0` declares `wasmArtifact.interface: "moonwater-abi-v2"` (batch multi-port envelope) and its `.wasm` module also exports `moonwater-stream-v1`, compiling the `model` port on `end_port("model")` before streaming `features` line-by-line.

| Tool | Declared ABI | Streaming Mode | Golden | Receipt | `1T==4T` | WASM 0-import | Snapshot SHA | Stream Chunks | CLI vs WASM | Status |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `moonwater.allele-concordance@1.0.0` | `moonwater-abi-v2` | `moonwater-stream-v1` | `True` | `True` | n/a | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.bam-chimeric@1.0.0` | `moonwater-abi-v2` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `EXACT_EXCEPT_TRAILING_LF` | `PASS` |
| `moonwater.bam-filter@1.0.0` | `moonwater-abi-v1` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.bam-redact@1.0.0` | `moonwater-abi-v1` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.bam-umi-stats@1.0.0` | `moonwater-abi-v1` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `EXACT_EXCEPT_TRAILING_LF` | `PASS` |
| `moonwater.bcf-to-vcf@1.0.0` | `moonwater-abi-v1` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.bed-liftover@1.0.0` | `moonwater-abi-v2` | `moonwater-stream-v1` | `True` | `True` | n/a | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.mlp-infer@1.0.0` | `moonwater-abi-v2` | `batch_abi_v2_plus_buffered_model_stream_v1` | `True` | `True` | n/a | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.mod-pileup-merge@1.0.0` | `moonwater-abi-v2` | `moonwater-stream-v1` | `True` | `True` | n/a | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |
| `moonwater.vcf-to-bcf@1.0.0` | `moonwater-abi-v1` | `moonwater-stream-v1` | `True` | `True` | `True` | `True` | `True` | `True` | `BYTE_EXACT` | `PASS` |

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

Default audit mode is deterministic and does not probe host `PATH`. All 10/10 oracle scripts are present and syntax-valid (`validation/bcf/verify_reference.py` covers both `bcf-to-vcf` and `vcf-to-bcf`; `validation/mlp-infer/run_v170_mlp_soak.py` extends `mlp-infer` with multi-architecture, ensemble, calibration, abstention, 4-tick Nanopore, and PHI soak verification). Per ADR-0023/ADR-0024 live differential verification executed with `--live-external`, `samtools 1.19.2`, `bcftools 1.19`, `bedtools v2.31.1`, `seqkit v2.3.0`, and `tabix (htslib) 1.19` passed with 0 unexpected divergences; UCSC `liftOver` is not installed on the verification host so `bed-liftover` relies on its independent pure-Python exact-rational oracle (`validation/bed-liftover/verify_reference.py`).

| Tool | Oracle Script | `py_compile` | Kind | Status |
| --- | --- | --- | --- | --- |
| `moonwater.allele-concordance@1.0.0` | `validation/allele-concordance/verify_reference.py` | `True` | `pure-python-stdlib` | `PASS` |
| `moonwater.bam-chimeric@1.0.0` | `validation/bam-chimeric/verify_reference.py` | `True` | `external:samtools` | `PASS` |
| `moonwater.bam-filter@1.0.0` | `validation/bam-filter/verify_reference.py` | `True` | `external:samtools` | `PASS` |
| `moonwater.bam-redact@1.0.0` | `validation/bam-redact/verify_reference.py` | `True` | `external:samtools` | `PASS` |
| `moonwater.bam-umi-stats@1.0.0` | `validation/bam-umi-stats/verify_reference.py` | `True` | `external:samtools` | `PASS` |
| `moonwater.bcf-to-vcf@1.0.0` | `validation/bcf/verify_reference.py` | `True` | `external:bcftools` | `PASS` |
| `moonwater.bed-liftover@1.0.0` | `validation/bed-liftover/verify_reference.py` | `True` | `pure-python-stdlib` | `PASS` |
| `moonwater.mlp-infer@1.0.0` | `validation/mlp-infer/verify_reference.py` | `True` | `pure-python-stdlib` | `PASS` |
| `moonwater.mod-pileup-merge@1.0.0` | `validation/mod-pileup-merge/verify_reference.py` | `True` | `pure-python-stdlib` | `PASS` |
| `moonwater.vcf-to-bcf@1.0.0` | `validation/bcf/verify_reference.py` | `True` | `external:bcftools` | `PASS` |

### Gate 5 — Corpus Burn-In

- **Self-contained synthetic Part A scenarios:** **9 / 9 passed** (`PASS`, 0 high-severity scientific divergences).
- **Verified live differential & cohort burn-in note:** 9/9 Part A synthetic scenarios passed with 0 high-severity scientific divergences. Track 4 `validation/mlp-infer/run_v170_mlp_soak.py` verifies 4L/6L F32/F64, LayerNorm/BatchNorm, all 5 activations, 3-/5-model ensembles, temperature calibration & extreme logits, bipolar_threshold, all 8 abstention gate subsets, 4-tick intraoperative Nanopore recipes, and PHI non-echo. Per ADR-0023 verification run, live `bcf/verify_reference.py` (92/92 PASS), `run_v120_oncology_burnin.py` (11/11 PASS), `run_v150_cohort_burnin.py` (11/11 PASS), and `run_differential.py` (63/63 PASS: 36 EXACT_AGREEMENT, 27 DELIBERATE_DIVERGENCE, 0 failed) passed against `samtools 1.19.2`, `bcftools 1.19`, `bedtools v2.31.1`, `seqkit v2.3.0`, and `tabix (htslib) 1.19`. UCSC `liftOver` is absent on the verification host; multi-GB public downloads remain optional host-dependent checks.

### Gate 6 — Maintainer `1.0.0` Graduation ADRs (`ADR-0023` + `ADR-0024`)

- **Decision status:** **`APPROVED_ALL_GRADUATED`** (`overall_recommendation = "ALL_10_GRADUATED_1_0_0"`, [ADR-0023](decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md), [ADR-0024](decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md)).
- **Scientific validation:** `not-provided`.
- **Graduated to `1.0.0` (`released`) (10/10 tools, 4/4 recipes):** `moonwater.allele-concordance@1.0.0`, `moonwater.bam-chimeric@1.0.0`, `moonwater.bam-filter@1.0.0`, `moonwater.bam-redact@1.0.0`, `moonwater.bam-umi-stats@1.0.0`, `moonwater.bcf-to-vcf@1.0.0`, `moonwater.bed-liftover@1.0.0`, `moonwater.mlp-infer@1.0.0`, `moonwater.mod-pileup-merge@1.0.0`, `moonwater.vcf-to-bcf@1.0.0`; recipes: `moonwater.nanopore-intraoperative-methylation-step@1.0.0`, `moonwater.nanopore-methylation-to-mlp-infer@1.0.0`, `moonwater.rna-chimeric-fusion-candidates@1.0.0`, `moonwater.somatic-panel-tumor-normal-qc@1.0.0`.
- **Retained at `0.1.0` (`experimental`) (0 tools, 0 recipes):** none; recipes: none.

**Ongoing honest limits:**

- UCSC `liftOver` binary is not installed on the verification host (`bed-liftover` verified against its independent pure-Python exact-rational oracle)
- All 10/10 cohort tools and 4/4 cohort recipes are graduated to `1.0.0` (`released`, ADR-0023 + ADR-0024); `scientificValidation` remains `not-provided` on every tool and recipe, and zero clinical weights are shipped

## Reproducibility

```bash
python3 validation/differential/run_v150_graduation_audit.py \
  --cli-bin <PATH_TO_MOONWATER> \
  --report-md docs/v150-graduation-readiness.md
python3 validation/differential/run_v150_graduation_audit.py \
  --cli-bin <PATH_TO_MOONWATER> \
  --live-external
python3 -m unittest validation/differential/test_v150_graduation_audit.py -v
```

Default output contains no wall-clock timestamps, elapsed timings, hostnames, user paths, or live `PATH` probes, so repeated runs produce byte-identical output across offline and online hosts.
