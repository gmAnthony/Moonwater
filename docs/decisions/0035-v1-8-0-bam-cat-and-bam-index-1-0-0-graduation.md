# ADR-0035: `v1.8.0` Tier A `0.1.0 → 1.0.0` Graduation for `bam-cat`, `bam-index`, and `bam-cat-and-index`

- **Date:** 2026-12-30
- **Status:** Accepted (Explicit human maintainer Gate 6 sign-off recorded on 2026-12-30 under Constitution Article 12; `moonwater.bam-cat`, `moonwater.bam-index`, and `recipes/bam-cat-and-index.json` graduated from `0.1.0` to `1.0.0` `released`)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Milestone:** [Goal 4: Full-catalog 1.0.0 verification & continuous evidence](https://github.com/gmAnthony/Moonwater/milestone/4) (`v1.8.0`)
- **Scope:** `crates/bam-cat` (+ `-wasm`), `crates/bam-index` (+ `-wasm`), `recipes/bam-cat-and-index.json`, `benchmarks/run_bam_cat_index_large_bench.py`, `benchmarks/results/v1.8.0-bam-cat-index-large.{json,md}`, `web/e2e/browser-benchmark.spec.ts`, `benchmarks/results/v1.8.0-browser-opfs-bench.{json,md}`, `validation/invariance/verify_reference.py`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 9 (Measured Efficiency), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), and 12 (Versioning & Human Authority); [ADR-0026](0026-variadic-streaming-ports-bam-cat-and-bam-index.md).

---

## 1. Context

[ADR-0026](0026-variadic-streaming-ports-bam-cat-and-bam-index.md) introduced variadic streaming input ports (`moonwater-stream-v2`), named binary recipe outputs, and three Tier A `0.1.0` (`experimental`) components:

- `moonwater.bam-cat@0.1.0` (`specs/tools/bam-cat-v1.md`)
- `moonwater.bam-index@0.1.0` (`specs/tools/bam-index-v1.md`)
- `moonwater.bam-cat-and-index@0.1.0` (`recipes/bam-cat-and-index.json`)

Following the six-gate graduation process established in [ADR-0023](0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md) and [ADR-0024](0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md), this ADR assembles the complete Gates 1–5 verification and benchmark dossier required for human maintainer Gate 6 sign-off to promote all three components to **`1.0.0` (`maturity: "released"`)** under `v1.8.0`.

---

## 2. Six-Gate Graduation Evidence Dossier

### Gate 1 — Contract & Tie-Break Completeness (`PASS`)

- `specs/tools/bam-cat-v1.md` and `specs/tools/bam-index-v1.md` define complete input/output schemas, `@SQ`/`@RG` compatibility policies, BGZF framing/EOF policies, SAMv1 §4.2.2 `CG:B,I` long-CIGAR handling, unaligned `n_ref == 0` policy, chunk coalescing rules (§4.4), complexity bounds, and Error Contract v2 exit codes with zero `TBD` items.
- `specs/types/moonwater-stream-v2.md` freezes the additive variadic streaming ABI (`mw_stream_abi_version() == 2`, `mw_stream_port_specs`, `mw_stream_end_item`).

### Gate 2 — Cross-Target, Streaming & Invariance Parity (`PASS`)

- **Native vs. zero-import WASM (`wasm32-unknown-unknown`):** Verified byte-for-byte in `validation/bam-cat/verify_reference.py` (`37`-byte chunk splits over `moonwater-stream-v2`) and `validation/bam-index/verify_reference.py` (`41`-byte chunk splits over `moonwater-stream-v1` for both `.bai` and `.csi`).
- **Equivariance & Invariance Suite (`validation/invariance/verify_reference.py`, auto-discovered in PR & nightly CI):** `35/35` checks pass across:
  - BGZF compression-level invariance (levels `1`, `6`, `9` across `bam-stats`, `bam-depth`, `bam-allele-counts`, `bam-index` `.bai` slice parity, `bam-mod-pileup`, `bam-umi-stats`, `vcf-stats`, and `seq-stats` — `8` checks),
  - BAM read-order & QNAME permutation invariance across deterministic seeds (`bam-stats`, `bam-depth`, `bam-mod-pileup` — `13` checks),
  - Reverse-complement involution & `A↔T`/`C↔G` strand equivariance (`seq-revcomp`, `seq-stats` across FASTA & FASTQ — `4` checks),
  - BED input-order permutation invariance (`bed-merge`, `bed-stats` — `10` checks).

### Gate 3 — Adversarial & PHI-Safe Robustness (`PASS`)

- Fail-closed rejection verified on non-BGZF plain gzip (`invalid_bgzf`, exit code `2`), `@SQ` / `@RG` mismatches (`header_read_group_mismatch`, exit code `2`), unsorted BAMs (`unsorted_bam`, exit code `2`), contigs exceeding the $2^{29}$ bp `.bai` limit (`coordinate_exceeds_bai_limit`, exit code `2`), and truncated BGZF streams (`truncated_input`, exit code `2`).
- Zero raw `QNAME`, sequence, quality, or auxiliary tag PHI tokens appear in error payloads.

### Gate 4 — Independent Python Oracles & Live `samtools 1.19.2` Differential/Fuzz Verification (`PASS`)

- `python3 validation/bam-cat/verify_reference.py` — **PASS**: independent stdlib Python BGZF/BAM oracle + live `samtools cat` & `samtools quickcheck` parity + `recipes/bam-cat-and-index.json` end-to-end check + zero-import WASM parity.
- `python3 validation/bam-index/verify_reference.py` — **PASS**: independent stdlib Python SAMv1 §5.2 / CSIv1 oracle + live `samtools index -b` / `-c`, `samtools view -X`, and `samtools idxstats` parity + zero-import WASM parity.
- `validation/differential/run_differential.py --require-all-refs` & `validation/differential/fuzz_differential.py --require-all-refs` — both include live `bam-cat` and `bam-index` suites running on every PR (`.github/workflows/ci.yml`) and nightly (`.github/workflows/differential-verification.yml`).

### Gate 5 — `>= 100 MiB` Native Benchmarks & Automated Real-Browser Chrome Web Worker/OPFS Benchmarks (`PASS`)

#### 5.1 Large-Scale (`105.22 MiB`) Native Benchmarks vs. Live `samtools 1.19.2`

Recorded via `RUSTUP_TOOLCHAIN=1.97.0 python3 benchmarks/run_bam_cat_index_large_bench.py --warmups 1 --repeats 5` on `INTEL(R) XEON(R) PLATINUM 8581C CPU @ 2.10GHz` (4 logical CPUs, Linux 6.18.65 x86_64, `rustc 1.97.0`, `samtools 1.19.2`) over 4 coordinate-sorted BGZF BAM shards (`chr1`–`chr4`, 3,280,000 reads, 150 bp, `105.22 MiB` total). Full JSON & Markdown artifacts live in [`benchmarks/results/v1.8.0-bam-cat-index-large.md`](../../benchmarks/results/v1.8.0-bam-cat-index-large.md).

| Workload (`105.22 MiB`) | Variant | Wall Median (ms) | IQR (ms) | Throughput (MiB/s) | Peak RSS (MiB) | Parity Gate |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| `bam-cat` (4 shards) | `moonwater_bam_cat_default` | `111.43` | `11.58` | `944.26` | `4.66` | `PASS` (`samtools view` SHA-256 identical) |
| `bam-cat` (4 shards) | `moonwater_bam_cat_verify_blocks` | `1461.38` | `50.01` | `72.00` | `4.73` | `PASS` (full inflate + CRC32 verification) |
| `bam-cat` (4 shards) | `samtools_cat` | `119.87` | `4.97` | `877.80` | `2.20` | reference (`1.08×` slower wall vs Moonwater) |
| `bam-index` (`.bai`) | `moonwater_bam_index_bai_1T` | `1691.35` | `15.88` | `62.21` | `6.41` | `PASS` (`idxstats` + 5 `view -X` regions identical) |
| `bam-index` (`.bai`) | `samtools_index_bai_1T` | `737.37` | `14.50` | `142.69` | `3.54` | reference (`0.44×` wall; C `zlib` inflate) |
| `bam-index` (`.bai`) | `samtools_index_bai_4T` | `446.44` | `33.72` | `235.68` | `4.62` | reference (`0.26×` wall; multi-threaded C `zlib`) |
| `bam-index` (`.csi`) | `moonwater_bam_index_csi_1T` | `1722.20` | `36.71` | `61.10` | `6.98` | `PASS` (4 `view -X` regions identical) |
| `bam-index` (`.csi`) | `samtools_index_csi_1T` | `740.40` | `20.27` | `142.11` | `3.48` | reference (`0.43×` wall) |
| `bam-index` (`.csi`) | `samtools_index_csi_4T` | `457.00` | `78.50` | `230.24` | `4.59` | reference (`0.27×` wall) |
| `bam-cat-and-index` | `moonwater_recipe_bam_cat_and_index` | `1737.13` | `119.12` | `60.57` | `11.07` | `PASS` (single-pass BAM + `.bai` + receipt) |
| `samtools cat` + `index` | `samtools_cat_plus_index_1T` | `869.41` | `41.08` | `121.02` | `3.47` | reference (`0.50×` wall; 2 processes, no receipt) |
| `samtools cat` + `index` | `samtools_cat_plus_index_4T` | `584.79` | `29.60` | `179.92` | `4.55` | reference (`0.34×` wall; 2 processes, no receipt) |

**Honest Performance & Format Notes:**
1. **`bam-cat` wins on zero-recompression throughput (`944.26 MiB/s` vs `877.80 MiB/s`) at `4.66 MiB` RSS** while additionally enforcing strict `@SQ` and `@RG` compatibility across shards.
2. **`bam-index` pure-Rust inflate trade-off:** `moonwater.bam-index` runs single-threaded pure-Rust `miniz_oxide` (`#![forbid(unsafe_code)]`, `6.41 MiB` RSS on a `105.22 MiB` BAM) at `62.21 MiB/s` vs C `zlib` `samtools index` (`142.69 MiB/s` 1T / `235.68 MiB/s` 4T). Because `bam-cat-and-index` pipelines both steps in one pass, total recipe wall time (`1737.13 ms`) adds `< 3%` over indexing alone while emitting a single ADR-0008 receipt.
3. **`.bai` chunk coalescing vs `htslib` `compress_binning`:** On large multi-bin contigs, `htslib` runs a post-pass `compress_binning` heuristic that promotes child-bin chunks into parent bins (`158,032 B` vs Moonwater's `590,480 B` on the 200 Mbp synthetic corpus). Both files are 100% SAMv1 §5.2 compliant with identical 16 KiB linear-index `ioffset`s, identical `samtools idxstats`, and identical `samtools view -X` slices across all contigs and bin boundaries.

#### 5.2 Real-Browser Chrome Web Worker & OPFS Streaming Benchmarks

Recorded via `MOONWATER_WRITE_BROWSER_BENCH=1 npx playwright test e2e/browser-benchmark.spec.ts` (Chromium `156.0.8078.4`, 1 warmup + 3 timed runs, full report in [`benchmarks/results/v1.8.0-browser-opfs-bench.md`](../../benchmarks/results/v1.8.0-browser-opfs-bench.md)):

| Browser Workload | Input Size | Wall Median (ms) | Spread (ms) | Throughput (MiB/s) | Receipt Verified |
| --- | ---: | ---: | ---: | ---: | :---: |
| `seq-stats-worker-17mib` (`File.slice()` Web Worker) | `17.27 MiB` | `332.84` | `114.71` | `51.88` | `PASS` |
| `seq-filter-worker-6mib` (streaming transform + Blob) | `5.84 MiB` | `524.71` | `559.30` | `11.12` | `PASS` |
| `bam-cat-and-index-worker` (`stream-v2` dual binary outputs) | `0.4 KiB` | `132.95` | `27.70` | — | `PASS` |
| `opfs-stagecut-cold` (OPFS checkpoint write) | `54.8 KiB` | `358.12` | `93.79` | `0.15` | `PASS` |
| `opfs-stagecut-warm-resume` (reload + OPFS resume + disk sink) | `54.8 KiB` | `359.96` | `86.25` | `0.15` | `PASS` |

---

## 3. Decision (Accepted 2026-12-30 — Gate 6 Approved)

With explicit maintainer sign-off on Gate 6:

1. Promote `moonwater.bam-cat`, `moonwater.bam-index`, and `recipes/bam-cat-and-index.json` from `0.1.0` (`experimental`) to **`1.0.0` (`released`)** under Constitution Article 12 SemVer guarantees (retaining `scientificValidation: "not-provided"`).
2. Re-seal the catalog under pinned Rust `1.97.0` with updated manifests, copyable source provenance headers, CLI/Python/`@moonwater/wasm` tests, and browser E2E checks.
3. Preserve all constitutional invariants: `0` new external Rust crates, `#![forbid(unsafe_code)]`, `0` WASM host imports, offline deterministic execution, and honest reporting of throughput and format trade-offs.
