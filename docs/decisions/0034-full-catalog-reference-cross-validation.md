# ADR-0034: Full-Catalog Reference Cross-Validation (All 44 Microtools)

- **Date:** 2026-12-30
- **Status:** Accepted (Approved by maintainer on 2026-12-30 across all three tiers, closing [#178](https://github.com/gmAnthony/Moonwater/issues/178))
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `validation/differential/run_differential.py`, `.github/workflows/ci.yml`, `.github/workflows/differential-verification.yml`, `web/src/verification/levels-scan.ts`, `web/src/verification/levels.json`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 2 (Evidence Before Claims), 10 (Strong Self-Containment — Deliberate Exceptions), and 12 (Versioning & Human Authority)

---

## 1. Context

Following [ADR-0032](0032-ci-reference-oracle-incumbents.md), 31 / 44 shipped Moonwater microtools were cross-validated live against pinned community bioinformatics incumbents (`samtools`, `bcftools`, `bedtools`, `seqkit`, `bgzip`/`tabix`, `gzip`). Thirteen catalog tools still had only internal Python reference oracles and unit tests without live external incumbent cross-validation:

- `chrom-rename`, `fastq-pair-check`, `seq-detect`, `bed-sample`, `allele-concordance`, `vcf-concordance`
- `seq-kmer`, `seq-trim`, `gff-stats`, `mlp-infer`
- `bed-liftover`, `bam-mod-pileup`, `mod-pileup-merge`

To reach **44 / 44 (100%) catalog cross-validation** without bloating PR CI or introducing restrictive licenses (such as UCSC `liftOver`'s non-commercial terms), three additive tiers of non-shipped test oracles were proposed under Constitution Article 10 and approved by the maintainer.

---

## 2. Decision

Approve all three tiers of **CI/test-only reference oracles** (strictly non-shipped; zero impact on Moonwater's zero-dependency Rust crates, `Cargo.lock`, static binaries, Python wheels, or zero-import WASM artifacts):

### Tier 1 — Existing Ubuntu 24.04 Apt Incumbents (PR CI + Nightly, 0 new packages)
Add live differential characterization cases in `validation/differential/run_differential.py` (enforced by `--require-all-refs`) using already-approved ADR-0032 packages:

| Moonwater Tool | Reference Incumbent | Verification Basis |
| --- | --- | --- |
| `moonwater.chrom-rename` | `bcftools annotate --rename-chrs` | Exact contig-header and record-level VCF contig renaming parity |
| `moonwater.fastq-pair-check` | `seqkit pair` | Exact synchronized pair count & mismatched pair overlap parity |
| `moonwater.seq-detect` | `seqkit stats -T` | Exact FASTA, FASTQ, and gzip-compressed FASTA format classification |
| `moonwater.bed-sample` | `bedtools sample` | Exact cardinality, source-membership, zero-duplicate subset, and full-set parity |
| `moonwater.allele-concordance` | `bcftools gtcheck` | Exact matched-sample (`0` discordant) vs swapped-sample discordance parity |
| `moonwater.vcf-concordance` | `bcftools isec -c none` | Exact `(TP, FP, FN)` parity on biallelic multi-contig VCFs |

### Tier 2 — Additional Ubuntu 24.04 Apt Incumbents (PR CI + Nightly) & CPU PyTorch (Nightly)
Add four small Ubuntu 24.04 `apt` packages (~1.7 MiB total download) to PR CI (`.github/workflows/ci.yml`) and nightly CI (`.github/workflows/differential-verification.yml`), enforced under `--require-all-refs`, plus CPU-only `torch` in nightly CI under `--require-extended-refs`:

| Moonwater Tool | Reference Incumbent | Package / Pin | Gate |
| --- | --- | --- | --- |
| `moonwater.seq-kmer` | `jellyfish` (`2.3.1`) | Ubuntu 24.04 apt (`jellyfish`) | PR CI + Nightly (`--require-all-refs`) |
| `moonwater.seq-trim` | `cutadapt` (`4.4`) + `fastp` (`0.23.4`) | Ubuntu 24.04 apt (`cutadapt`, `fastp`) | PR CI + Nightly (`--require-all-refs`) |
| `moonwater.gff-stats` | `gffread` (`0.12.7`) | Ubuntu 24.04 apt (`gffread`) | PR CI + Nightly (`--require-all-refs`) |
| `moonwater.mlp-infer` | `torch` (CPU-only `nn.Module`) | PyTorch CPU wheel (`--index-url https://download.pytorch.org/whl/cpu`) | Nightly (`--require-extended-refs`) |

### Tier 3 — Specialized Extended Incumbents (Nightly CI, `--require-extended-refs`)
Install two permissively licensed / SHA-256-pinned specialized incumbents exclusively in the nightly differential workflow (`.github/workflows/differential-verification.yml`):

| Moonwater Tool | Reference Incumbent | Package / License / Pin | Gate |
| --- | --- | --- | --- |
| `moonwater.bed-liftover` | `CrossMap` (`0.7.4` PyPI / GPLv2, avoids UCSC `liftOver` non-commercial license) | `pip install CrossMap==0.7.4` | Nightly (`--require-extended-refs`) |
| `moonwater.bam-mod-pileup` | ONT `modkit` (`v0.6.4` MPL-2.0) | SHA-256-pinned release tarball `modkit_v0.6.4_u16_x86_64.tar.gz` (`fb332c691431bd336eb0a81cbca17d2a35caf442ac48277ed3e296c2fe061d80`) | Nightly (`--require-extended-refs`) |
| `moonwater.mod-pileup-merge` | ONT `modkit` (`v0.6.4`) + `samtools merge` | Verifies `mod-pileup-merge(bam-mod-pileup(A), bam-mod-pileup(B)) == modkit pileup(A + B)` | Nightly (`--require-extended-refs`) |

---

## 3. Hard Boundaries & Evidence Honesty

1. **Zero shipped-core impact:** `scripts/ci/check-deps.py` remains untouched and mandatory. None of the Tier 1–3 reference binaries or Python packages are ever linked into or shipped with Moonwater's Rust workspace, CLI binaries, Python SDK, or zero-import WASM artifacts.
2. **Explicit divergence recording:** Where Moonwater's approved contract deliberately diverges from an incumbent (for example, `bed-liftover` deterministic `multipleMatchPolicy: "highest_chain_score"` vs `CrossMap bed` emitting multiple hits and splitting gapped intervals), both tools run live and the exact difference is asserted as `DELIBERATE_DIVERGENCE`.
3. **Component verification only:** 44 / 44 cross-validation establishes Tier 2b empirical conformance against pinned external reference binaries; it never claims Tier 3 clinical or biological validation (`scientificValidation: "not-provided"`).

---

## 4. Consequences

- **PR CI:** Live cross-validation expands from 31 / 44 to **40 / 44 tools** on every Rust or validation PR with ~3 seconds of extra apt setup.
- **Nightly CI:** Live cross-validation reaches **44 / 44 tools (100% of the shipped catalog)** via `--require-all-refs --require-extended-refs`.
- **Verification matrix (`web/src/verification/levels.json`):** `levels-scan.ts` recognizes the approved Tier 2/3 incumbents automatically so the catalog verification page reflects all 44 / 44 cross-checked tools honestly without hand-edited claims.
