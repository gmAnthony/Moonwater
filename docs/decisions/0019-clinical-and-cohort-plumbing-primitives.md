# ADR-0019: Clinical & Cohort Plumbing Primitives (`bed-liftover`, UMI QC, Pure-Rust BCF2, Opt-In SV/BND Intervals)

- **Status:** Accepted
- **Date:** 2026-12-19
- **Deciders:** Project Moonwater Maintainers
- **Scope:** `crates/bed-liftover`, `crates/bed-liftover-wasm`, `crates/seq-trim`, `crates/bam-umi-stats`, `crates/bam-umi-stats-wasm`, `crates/bcfio`, `crates/bcf-to-vcf`, `crates/bcf-to-vcf-wasm`, `crates/vcf-to-bcf`, `crates/vcf-to-bcf-wasm`, `crates/vcf-bed-intersect`, `crates/vcf-stats`, `crates/cli`, `python/moonwater`, `specs/tools/`, `validation/`
- **Constitution:** Articles 1, 2, 5, 7, 10, 11, 12

---

## Context

Following the `v1.2.0` release ([ADR-0017](0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0018](0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md)), external senior bioinformatics review identified four remaining deterministic plumbing gaps that still force clinical oncology and cohort workflows back into heavy external containers (`liftOver`, `fgbio`/`umi_tools`, `bcftools` binary BCF2, and custom SV interval parsers):

1. **Reference build harmonization (`hg19`/`GRCh37` ↔ `hg38`/`GRCh38`):** LMIC clinical panels and legacy oncology BED targets routinely mix GRCh37 and GRCh38 coordinates, requiring deterministic UCSC `.chain` coordinate liftover without C binaries.
2. **Molecular barcoding (UMI) chemistry & duplex/simplex QC:** Liquid biopsy ctDNA and deep somatic panels rely on inline read UMIs (`seq-trim`) and aligned `RX`/`MI` BAM family-size metrics (`bam-umi-stats`) to verify library complexity and consensus readiness.
3. **Binary Variant Call Format (BCF2.2):** Biobank and clinical cohorts store variants as BGZF-compressed binary BCF2 (`BCF\x02\x02`), which previously required `bcftools view` before entering Moonwater's VCF microtools.
4. **Structural variant (`SVTYPE` / `INFO/END` / `BND`) interval semantics:** Frozen `1.0.0` `vcf-bed-intersect` and `vcf-stats` treat VCF records by `[POS - 1, POS - 1 + len(REF))` only, which misses symbolic structural variants (`<DEL>`, `<DUP>`, `<INV>`, `<CNV>`) with `INFO/END` and breakend (`BND`) mate coordinates unless explicitly opted in.

---

## Decision

We approve a four-phase incremental expansion delivered as separate pull requests, preserving **zero new external crates** (`Cargo.lock` external dependency set remains strictly ADR-0004 `flate2` / `miniz_oxide` / `crc32fast`), **`#![forbid(unsafe_code)]`**, **zero-host-import WebAssembly** (`moonwater-abi-v2` / `moonwater-stream-v1`), and **frozen `1.0.0` backwards compatibility** on all existing released tools.

All newly introduced microtools ship at **`0.1.0` (`maturity: "experimental"`)** with `scientificValidation: "not-provided"` until real-world oncology corpus burn-in justifies maintainer promotion.

### Phase 2A — `moonwater.bed-liftover@0.1.0` (Zero-Dependency UCSC `.chain` Coordinate Liftover)
- **Dependencies:** Pure Rust `std` + internal `moonwater-bedio` only (**0 external dependencies**).
- **ABI:** `moonwater-abi-v2` + `moonwater-stream-v1` (port order `["chains", "intervals"]`; materializes chain index in memory, streams BED intervals in $O(1)$ per-record RAM).
- **Approved scientific semantics (`specs/tools/bed-liftover-v1.md`):**
  - Exact UCSC `.chain` coordinate convention: `tName`/`tStart`/`tEnd` (`tStrand == '+'`) is the source coordinate system lifted *from*; `qName`/`qStart`/`qEnd` (`qStrand` `+` or `-`) is the destination coordinate system lifted *to*.
  - `minMatch`: exact base-10 decimal string in `(0, 1]`, default `"0.95"` (UCSC `liftOver` parity, evaluated with exact `u128` cross-multiplication, zero floats).
  - `unmappedPolicy`: `"drop"` (default) | `"reject"` (exit 2 on any unmapped interval).
  - `multipleMatchPolicy`: `"highest_chain_score"` (default, deterministic tie-break by chain `id` ascending then input order) | `"reject_ambiguous"` (fail-closed exit 2 if `≥ 2` distinct chains satisfy `minMatch`).
  - `chromMismatchPolicy`: `"reject"` (default) | `"ignore"` (UCSC `chr1` vs Ensembl `1` guardrail).
  - `preserveExtraColumns`: `true` (default) | `false`. When `true`, preserves BED4+ columns verbatim and flips BED6 strand (`+` ↔ `-`) when projecting onto a `-` destination chain (`qStrand == '-'`).

### Phase 2B — Additive UMI Extraction (`seq-trim@1.0.0`) & `moonwater.bam-umi-stats@0.1.0`
- **Additive `seq-trim@1.0.0` config (default disabled, preserving frozen `1.0.0` byte-for-byte):**
  - `umiLength: 0` (default `0` = disabled), `umiSkip: 0`, `umiReadEnd: "5prime"` (`"5prime"` | `"3prime"`), `umiHeaderSeparator: "_"` — extracts inline UMI bases (and optional spacer) prior to adapter/quality trimming and appends the exact UMI token to the read header identifier.
- **`moonwater.bam-umi-stats@0.1.0` (`experimental`, reuses `moonwater-bamio`, 0 new external crates):**
  - Streaming SAMv1 BAM UMI family-size QC over `RX:Z:` / `MI:Z:` auxiliary tags (`moonwater-abi-v1` + `moonwater-stream-v1`, `--threads <N>`), reporting exact total/tagged/untagged reads, distinct UMI families, singleton/duplex/family-size histogram, mean/median family size, and estimated duplication fraction via exact base-10 arithmetic.

### Phase 2C — Pure-Rust BCF2 Codec (`moonwater-bcfio`, `bcf-to-vcf@0.1.0`, `vcf-to-bcf@0.1.0`)
- **Dependencies:** Reuses solely ADR-0004 `flate2` (`miniz_oxide` + `crc32fast`) + internal `moonwater-vcfio` / `moonwater-bamio` BGZF framing (**0 new external crates**, `#![forbid(unsafe_code)]`).
- **Scope:** Complete GA4GH BCFv2.2 header dictionary (`##contig`, `##INFO`, `##FILTER`, `##FORMAT`, `#CHROM` samples), typed binary site/INFO/FORMAT record codec (int8/16/32, float32, char/string, missing/end-of-vector sentinels, GT allele/phase encoding), streaming `moonwater.bcf-to-vcf@0.1.0` and `moonwater.vcf-to-bcf@0.1.0` (`moonwater-abi-v1` + `moonwater-stream-v1`, `--threads <N>`), differentially verified live against `bcftools view -Ob` / `bcftools view -Ov`.

### Phase 2D — Additive Structural Variant (`SVTYPE` / `INFO/END` / `BND`) Interval Support
- **Backwards compatibility:** Strictly opt-in (`useSvEnd: false` default) in frozen `1.0.0` `moonwater.vcf-bed-intersect` and `moonwater.vcf-stats`, guaranteeing bit-for-bit preservation of all existing `1.0.0` invocations.
- **When `useSvEnd: true`:**
  - Symbolic alleles (`<DEL>`, `<DUP>`, `<INV>`, `<CNV>`, etc.) with valid integer `INFO/END >= POS` span 0-based half-open `[POS - 1, END)`.
  - Breakend (`BND`) records matching VCF 4.x bracketed mate syntax (`t[p[`, `t]p]`, `[p[t`, `]p]t`) project both the local 1 bp breakend `[POS - 1, POS)` and the mate coordinate `[mate_pos - 1, mate_pos)` on `mate_chrom` in `vcf-bed-intersect`, and populate explicit `svTypeCounts` / `bndCount` breakdowns in `vcf-stats`.

---

## Consequences

- **Positive:** Closes all four remaining senior-bioinformatics plumbing gaps (build liftover, UMI QC, binary BCF2, SV/BND intervals) inside Moonwater's zero-C, zero-unsafe, browser-runnable WASM architecture with zero new external crates.
- **Trade-offs:** Keeps `0.1.0` tools explicitly `experimental` until real clinical burn-in; `bed-liftover` materializes `.chain` files in RAM (human whole-genome `.chain` files are ~5–15 MB uncompressed, fitting comfortably inside both CLI and browser WASM linear memory).
- **Constitution compliance:** Article 10 dependency guard (`scripts/ci/check-deps.py`) permits `flate2` reuse only in approved adapter crates (`moonwater-bam-umi-stats*`, `moonwater-bcfio`, `moonwater-bcf-to-vcf*`, `moonwater-vcf-to-bcf*`); `moonwater-bed-liftover*` remains strictly 0 external dependencies.
