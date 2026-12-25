# ADR-0029: Keep Frozen `1.0.0` Default BGZF Compression Level (`6`) and Document Fast Opt-In Levels (Issue #139)

- **Date:** 2026-12-25
- **Status:** Accepted (2026-12-25 — Option 1 approved by maintainer)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Tracking issues:** [gmAnthony/Moonwater#139](https://github.com/gmAnthony/Moonwater/issues/139), [gmAnthony/Moonwater#138](https://github.com/gmAnthony/Moonwater/issues/138)
- **Scope:** `moonwater.bam-filter@1.0.0`, `moonwater.bam-redact@1.0.0`, `moonwater.vcf-to-bcf@1.0.0`, `moonwater.bgzf-compress@1.0.0`, `moonwater.bam-cat@0.1.0`, `moonwater.bam-index@0.1.0` (`format: "csi"`), CLI help text, and documentation
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 9 (Measured Efficiency), 10 (Strong Self-Containment), and 12 (Versioning & Human Authority)

---

## 1. Context & Empirical Evidence

The `>= 100 MiB` per-stage breakdown ([`benchmarks/results/v1.7.0-per-stage-breakdown.md`](../../benchmarks/results/v1.7.0-per-stage-breakdown.md), Issue `#135`) and the post-`#138` byte-identical `vcf-to-bcf` optimization established that single-thread (`1T`) write-path wall time on BGZF-emitting tools is dominated by pure-Rust `miniz_oxide` level-6 DEFLATE:

- `bam-filter` (1T): `82.7%` `bgzf_deflate`
- `bam-redact` (1T): `84.8%` `bgzf_deflate`
- `vcf-to-bcf` (1T, after PR `#158` `2.44×` codec speedup): `60.4%` `bgzf_deflate`

To evaluate changing defaults vs. keeping `1.0.0` contracts frozen, PR `#169` recorded a full level `0..=6` sweep on `103.83 MiB` BAM (`650,000` 150 bp reads) and `107.18 MiB` 4-sample VCF (`1,500,000` records) against live `samtools 1.19.2` and `bcftools 1.19` ([`benchmarks/results/v1.7.0-bgzf-level-sweep-139.md`](../../benchmarks/results/v1.7.0-bgzf-level-sweep-139.md)):

| Tool | Level | Output vs L6 | 1T Speedup vs L6 | 4T Speedup vs L6 | 4T Throughput | Decompressed Payload SHA-256 |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `moonwater-bam-filter` | `6` (default) | `100.0%` (`83.47 MiB`) | `1.00×` | `1.00×` | `35.6 MB/s` | Identical (`319b6e804402`) |
| `moonwater-bam-filter` | **`1`** | **`102.6%`** (`85.60 MiB`) | **`2.98×`** | **`2.61×`** | **`93.0 MB/s`** (`1.38×` faster than `samtools 4T` L6) | Identical (`319b6e804402`) |
| `moonwater-bam-redact` | **`1`** | **`102.4%`** (`110.13 MiB`) | **`3.01×`** | **`2.67×`** | **`76.6 MB/s`** | Identical (`e478ca66e1bb`) |
| `moonwater-vcf-to-bcf` | `6` (default) | `100.0%` (`13.48 MiB`) | `1.00×` | `1.00×` | `85.5 MB/s` | Identical (`5a623184424a`) |
| `moonwater-vcf-to-bcf` | **`3`** | **`105.1%`** (`14.17 MiB`) | **`1.64×`** | **`1.43×`** | **`122.2 MB/s`** (`1.93×` faster than `bcftools 4T` L3) | Identical (`5a623184424a`) |

Every BGZF-emitting Moonwater tool (`bam-filter`, `bam-redact`, `vcf-to-bcf`, `bgzf-compress`, `bam-cat`, and `bam-index --format csi`) **already** exposes explicit scientific configuration `compressionLevel` (`0..=9`, CLI `--compression-level <0..9>`).

---

## 2. Options Considered

1. **Option 1 (Accepted) — Keep `1.0.0` defaults frozen at `compressionLevel = 6`; document fast opt-in levels (`1` for BAM, `3` for BCF):**
   - Preserves **100% bit-for-bit compressed output stability**, existing goldens, and ADR-0008 SHA-256 provenance receipts for all frozen `1.0.0` tools without a `2.0.0` SemVer break.
   - Surfaces `--compression-level 1` (for BAM tools) and `--compression-level 3` (for `vcf-to-bcf`) prominently in CLI `--help` output and documentation so throughput-sensitive users get the `2.6×–3.0×` (BAM) and `1.4×–1.6×` (BCF) speedup explicitly, with exact receipt attestation of the chosen `compressionLevel`.
   - Continues pursuing strictly **byte-identical** non-DEFLATE optimizations (such as `bcfio` binary-to-VCF decoding/formatting in `moonwater.bcf-to-vcf`, where `tool_logic` is `82.1%` of 1T wall time).
2. **Option 2 (Rejected) — Change default `compressionLevel` in a `2.0.0` contract bump:**
   - Creates unnecessary `2.0.0` SemVer churn immediately after the `v1.7.0` `1.0.0` catalog freeze for a knob users can already pass explicitly.
3. **Option 3 (Rejected) — Re-scope ADR-0008 receipts and goldens to hash uncompressed payloads:**
   - Breaks `sha256sum` / `shasum -a 256` file-level auditability on disk for `.bam`/`.bcf`/`.gz` artifacts (a core ADR-0008 guarantee).

---

## 3. Decision

Adopt **Option 1**:

1. **Frozen `1.0.0` default unchanged:** Default `compressionLevel` remains `6` across all shipped `1.0.0` BGZF-emitting tools. No protected contracts, goldens, receipts, or CI gates are altered.
2. **Explicit fast-level guidance:** CLI help strings and documentation explicitly note `--compression-level 1` for BAM write paths (`bam-filter`, `bam-redact`: `~3×` faster 1T, `+2.4%–2.6%` size) and `--compression-level 3` for BCF writes (`vcf-to-bcf`: `~1.6×` faster 1T, `+5.1%` size).
3. **Byte-identical optimization focus:** Ongoing Goal 2 speedups target strictly byte-identical hot paths (zero new external crates, `#![forbid(unsafe_code)]`, unchanged SHA-256 outputs)—starting with `bcfio` / `bcf-to-vcf` binary-to-VCF formatting.
4. **External C/SIMD DEFLATE backends remain parked:** Per [docs/roadmap.md](../roadmap.md), `zlib-rs` / `libdeflate` remain parked unless a separate future Article 10 ADR is approved.

---

## 4. Consequences

- Resolves [gmAnthony/Moonwater#139](https://github.com/gmAnthony/Moonwater/issues/139) with zero SemVer breakage and zero protected-contract churn.
- Establishes the clear completion boundary for [gmAnthony/Moonwater#138](https://github.com/gmAnthony/Moonwater/issues/138): byte-identical codec/formatting speedups are in scope; default-level or deflater byte changes are closed under Option 1.
