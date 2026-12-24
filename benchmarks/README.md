# Project Moonwater Benchmark Harness

Zero-dependency, reproducible benchmark suite measuring **elapsed time**,
**throughput**, **variability (median + IQR)**, **peak memory (RSS / WASM
linear memory)**, **artifact size**, and **WASM compile/copy/execute breakdown**
in accordance with [CONSTITUTION.md](../CONSTITUTION.md) (Article 9).

## Quick start

Run from the repository root (requires Rust, Python 3.10+, and Node 22):

```bash
# Fast smoke benchmark (~3 MB synthetic datasets, takes a few seconds)
python3 benchmarks/run_benchmarks.py --preset quick

# Standard workload (~75.5 MB FASTQ + ~32.2 MB FASTA + ~11.3 MB BED3 + ~16 MB VCF + ~25 MB GFF3 + gzip/BGZF), saving full JSON + Markdown
python3 benchmarks/run_benchmarks.py \
  --preset standard \
  --out benchmarks/results/local-standard.json \
  --markdown benchmarks/results/local-standard.md

# Compare workspace default opt-level=3 against size-optimized native opt-level="z"
python3 benchmarks/run_benchmarks.py --preset standard --native-opt-level z --skip-wasm

# Include pure-Python stdlib baselines (FASTQ stats, FASTQ revcomp, FASTQ SplitMix64 redact, FASTQ 3' adapter + Mott seq-trim, paired FASTQ pair-check, VCF 4.2 Decimal filter, VCF 4.2 stats, VCF normalize, VCF concordance, BED3 intersect, BED3 complement, BED6 strand-aware slop, VCF x BED intersect, GFF3 stats, GFF3 exons -> BED6; plus single-threaded `seqkit -j 1` if installed)
python3 benchmarks/run_benchmarks.py --preset standard --compare-references

# Run a targeted subset of suites (`--suites` and `--only` are aliases)
python3 benchmarks/run_benchmarks.py --preset quick --suites vcf-normalize,vcf-concordance,gff-stats,gff-to-bed,recipes
```

## Presets

| Preset | Native FASTQ | Native FASTA | Native BED3 | Native VCF 4.2 | Native GFF3 | WASM FASTQ / FASTA / BED3 / VCF / GFF3 | Warmup (Native / WASM) + Reps |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `quick` | 10k reads (~3.0 MB) | 400 contigs (~2.6 MB) | 50k intervals (~1.1 MB) | 25k records (~1.6 MB) | 25k features (~2.5 MB) | 5k / 250 / 25k / 10k / 10k | 1 / 3 + 5 |
| `standard` | 250k reads (~75.5 MB) | 5k contigs (~32.2 MB) | 500k intervals (~11.3 MB) | 250k records (~16.0 MB) | 250k features (~25.0 MB) | 30k / 1k / 100k / 50k / 50k | 1 / 3 + 7 |
| `large` | 1M reads (~302 MB) | 20k contigs (~129 MB) | 2M intervals (~45.2 MB) | 1M records (~64.1 MB) | 1M features (~100 MB) | 50k / 1.5k / 200k / 100k / 100k | 1 / 3 + 7 |

All workloads are generated on the fly in a temporary directory from a fixed
seed (`--seed 20261208`) so large test files are never committed to Git:

- **FASTA/FASTQ template pool**: drawn from a 262 KiB mixed-case DNA pool (~1% N),
  plus a dedicated **skewed `seq-kmer` FASTQ** workload (~1% point substitutions
  over a 64 KiB template pool) to stress hash tables with singleton sequencing-error
  21-mers alongside solid repeats, a **trimmable `seq-trim` FASTQ** workload
  (150 bp Phred+33 reads with full/partial 3' `AGATCGGAAG` adapter tails and
  low-quality 3' tails with occasional high-Q tip bases to exercise global argmax
  Mott), a **low-N streaming FASTA** workload (~75% of contigs have `<= 2` `N`
  bases) so multi-step recipes using `maxNBases=2` stream real multi-megabyte
  payloads across every stage, and a **paired-end R1/R2 FASTQ** workload
  (`fastq_reads // 2` synchronized pairs alternating modern Illumina Casava 1.8+
  and legacy `/1` & `/2` headers) for 2-input `fastq-pair-check` (`report`,
  `reject`).
- **BED3+/BED6 interval pairs, `.chrom.sizes`, & targets**: 24 human-like
  chromosomes (`chr1`..`chr22`, `chrX`, `chrY`) with hotspot clusters (~35–50%
  overlapping/touching) emitted in both shuffled and pre-sorted ASCII
  `(chrom, start, end)` order, paired with a 24-chromosome `.chrom.sizes` table
  (`60_000_000` bp per chromosome) for 2-input `bed-complement`, a 24-chromosome
  unsorted **BED6+ stranded** workload (`+`/`-` strands including boundary-clamped
  intervals near `0` and `L_c`) for 2-input `bed-slop`, and a paired target BED3
  mask (half the interval count sharing hotspot centers) for 2-input
  `bed-intersect` (`intersect`, `keep-a`, `exclude-a`).
- **VCF 4.2 multi-sample stream, target panel BED3, reference-matched normalize pair, & truth/query concordance pair**:
  24 human-like chromosomes (`chr1`..`chr22`, `chrX`, `chrY`) with 4 sample
  genotype columns (`S1`..`S4`), exercising biallelic SNPs (~2:1 Ti/Tv with
  occasional lowercase bases), indels, MNPs, multiallelic sites (including
  spanning deletion `*`), non-variant `.`, symbolic `<DEL>`, IUPAC `N`,
  `REF == ALT`, and `PASS` / `LowQual` / `.` filters, paired with an unsorted
  clinical-panel BED3 covering ~40% of the variant coordinate span for 2-input
  `vcf-bed-intersect` (`keep`, `exclude`), `recipes/clinical-panel-vcf-qc.json`,
  and `redact` VCF 4.2 (`infoPolicy=clear`). Separate deterministic workloads
  generate a 4-contig repeat-rich FASTA reference (`chr1`..`chr4`, 1 MiB) +
  reference-verified VCF 4.2 with right-padded indels, homopolymer/tandem-repeat
  left-alignment, padded MNPs, multiallelic sites, and symbolic `<DEL>` for
  2-input `vcf-normalize`, plus a 24-chrom truth × query VCF 4.2 pair (~75%
  shared sites, concordant/discordant/missing diploid `GT`) for 2-input
  `vcf-concordance`.
- **GFF3 gene annotations**: 24 human-like chromosomes (`chr1`..`chr22`, `chrX`,
  `chrY`) with `gene`, `mRNA`, `exon` (~50%), and `CDS` features, mixed strands
  (`+`/`-`/`.`/`?`), CDS phases, numeric/`.` scores, and GFF3 attributes
  (including `%20` percent-encoding) for `gff-stats`, `gff-to-bed` (exons →
  BED6), and the ADR-0011 multi-port DAG recipe
  `recipes/gff-exon-panel-vcf-stats.json`.
- **Gzip & BGZF compressed streams**: deterministic level-6 single-member RFC 1952
  gzip of the synthetic FASTQ workload and genuine multi-member BGZF (64 KiB
  uncompressed blocks with `FEXTRA` `BC` subfields + final 28-byte empty BGZF EOF
  block) of the unsorted BED3 workload. For WebAssembly runs, uncompressed inputs
  are sliced at complete record/line boundaries to stay safely below the 10 MiB
  `WASM_MAX_OUTPUT_BYTES` decompression-bomb ceiling.

## What is measured

- **Native CLI (`os.wait4` + `time.perf_counter_ns`):**
  - Wall-clock median, IQR, min, max, throughput in SI `MB/s` ($10^6$ B/s), and
    records/s in **warm OS page cache (in-RAM)** after warmup (includes OS
    process spawn and buffered file I/O; short-lived `seq-detect` CLI runs are
    explicitly noted as startup-dominated; `gzip-decompress` throughput is
    reported on compressed input bytes).
  - Per-process Peak RSS via `ru_maxrss` (Linux KiB and macOS bytes normalized
    automatically). *Note: timed native runs are launched via a minimal
    persistent `python3 -I -S` spawner started before workload generation so
    Linux `wait4(ru_maxrss)` is never polluted by harness data-generation or
    JSON-validation memory; on Linux it retains only a ~8–9 MiB floor when the
    Rust child uses less memory, and RSS above that floor reflects actual child
    growth.*
  - Release executable size on disk.
  - Covers all 22 shipped microtools—`moonwater-bed-complement` (unsorted BED3
    × `.chrom.sizes` in genome order), `moonwater-bed-intersect` (`intersect`,
    `keep-a`, `exclude-a`), `moonwater-bed-merge`, `moonwater-bed-slop` (BED6
    strand-aware `-l 100 -r 250 -s` × `.chrom.sizes`), `moonwater-bed-stats`,
    `moonwater-fastq-pair-check` (`illumina` `report` and `reject`),
    `moonwater-gff-stats` (24-chrom GFF3), `moonwater-gff-to-bed` (GFF3 exons
    → BED6), `moonwater-gzip-decompress` (single-member gzip FASTQ +
    multi-member BGZF BED3), `moonwater-redact` (FASTQ `qualities=keep` +
    VCF 4.2 `infoPolicy=clear`), `moonwater-seq-detect` (1 KB vs multi-MB to
    empirically check $O(1)$ scaling), `moonwater-seq-filter`,
    `moonwater-seq-kmer` (uniform template pool + skewed ~1% error spectrum),
    `moonwater-seq-qual`, `moonwater-seq-revcomp`, `moonwater-seq-stats`,
    `moonwater-seq-trim` (exact 3' adapter + global argmax Mott Q20),
    `moonwater-vcf-bed-intersect` (`keep`, `exclude`),
    `moonwater-vcf-concordance` (`exact_allele` + diploid GT),
    `moonwater-vcf-filter` (24-chrom, 4-sample VCF 4.2 with PASS biallelic
    `QUAL>=30` and pure-SNP filters), `moonwater-vcf-normalize` (Tan et al.
    Algorithm 1 left-alignment against 4-contig FASTA), and
    `moonwater-vcf-stats` (24-chrom, 4-sample VCF 4.2)—plus all 8 curated
    in-process recipes (`recipes/bed-merge-and-stats.json`,
    `recipes/clinical-panel-vcf-qc.json`, `recipes/fastq-qc-bundle.json`,
    `recipes/filter-and-stats.json`, `recipes/filter-and-kmer.json`,
    `recipes/filter-revcomp-stats.json`,
    `recipes/gff-exon-panel-vcf-stats.json`, and
    `recipes/vcf-filter-and-stats.json`).
- **ADR-0005 Recipe Execution Comparison (`recipes` suite):**
  - Compares three execution strategies on the 3-step `filter-revcomp-stats`
    FASTA pipeline (streaming ~75% of contigs across both edges), the 2-step
    `bed-merge-and-stats` BED3 pipeline, and the 2-step `vcf-filter-and-stats`
    VCF 4.2 pipeline (streaming ~75% of records across the edge), verifying
    byte-for-byte identical canonical JSON stdout across all three modes before
    timing:
    1. **`moonwater run-recipe` (ADR-0005 bounded edge pipes):** single process
       running concurrent stages connected by 1 MiB bounded recycled-chunk pipes
       (`16 × 64 KiB`), 0 intermediate temp-file bytes, `single-process-maxrss`.
    2. **Sequential standalone binaries + temp files:** runs each standalone
       binary sequentially through intermediate temp files, reporting total wall
       time, `max(ru_maxrss)` across stages (`max-stage-maxrss`), and exact
       intermediate temp-file bytes written.
    3. **Multi-process OS pipe chain (`os.pipe()` without shell overhead):**
       spawns standalone binaries concurrently connected by kernel pipes,
       reporting wall time, `sum(ru_maxrss)` across concurrent stages as an
       upper bound (`sum-concurrent-stages-maxrss`; shared libc/text pages are
       not deduplicated), and `maxSingleStageMedianPeakRssBytes`.
- **ADR-0009 Single-Pass Fan-Out Comparison (`recipes` suite, `fanoutComparison`):**
  - Compares `moonwater run-recipe recipes/fastq-qc-bundle.json` (single-pass
    1→3 fan-out tee reading and filtering FASTQ once and streaming concurrently
    into `seq-stats`, `seq-qual`, and `seq-kmer`) against running 3 separate
    sequential OS-pipe passes (`seq-filter | seq-stats`, `seq-filter | seq-qual`,
    `seq-filter | seq-kmer`), verifying exact canonical JSON bundle equivalence
    before timing and reporting wall-clock median/IQR, throughput, speedup vs.
    3-pass, and peak RSS.
- **Deterministic Multi-Threading Scaling (`--thread-counts`, ADR-0006):**
  - Measures all 8 Layer-2 microtools—`moonwater-seq-kmer`, `moonwater-seq-revcomp`,
    `moonwater-seq-stats`, `moonwater-seq-qual`, `moonwater-seq-filter`,
    `moonwater-seq-trim`, `moonwater-vcf-stats`, and `moonwater-vcf-filter`—across
    explicit `--threads <N>` counts (default: `1` and `min(4, os.cpu_count())`
    when `cpu_count >= 2`; override with `--thread-counts 1,2,4,8` or
    `--thread-counts none` to skip).
  - Verifies **bit-for-bit identical stdout SHA-256** against `--threads 1`
    before timing, records entries in the report's `threadingScaling` array
    (including `speedupVsSingleThread` and `outputSha256`), and prints a
    Markdown scaling table. Catalog `Benchmark` entries remain single-threaded
    (`1 (single-threaded)`) for apples-to-apples cross-tool comparison.
- **WebAssembly (`benchmarks/wasm_bench.mjs` on Node V8):**
  - Supports both single-input `moonwater-abi-v1` (`--input <PATH>`) and
    multi-input `moonwater-abi-v2` (`--input-port <name>=<PATH>`, ADR-0007
    canonical little-endian envelope framing across `bed-complement`,
    `bed-intersect`, `bed-slop`, `vcf-bed-intersect`, `vcf-normalize`,
    `vcf-concordance`, and `fastq-pair-check`).
  - Cold `WebAssembly.compile` time (`compileMs`).
  - Host envelope framing (v2) + allocation + buffer copy into WASM linear memory
    (`copyInMs`).
  - Pure in-memory `mw_execute` core time (`executeMs`, plus core `MB/s`) after
    3 V8 tier-up warmup runs (Liftoff → TurboFan steady state).
  - Output extraction + `mw_dealloc` (`copyOutMs`, plus end-to-end `MB/s`).
  - Peak WASM linear memory size (`memory.buffer.byteLength`), `.wasm` byte size,
    and verification of `0` host imports across all 22 WASM modules.

## Publishing same-machine measured results into the catalog

Per Constitution Article 9, **do not publish timings from noisy shared CI
runners as official catalog budgets**. To refresh **all 22** tool manifests
from one quiet local machine (for example an Apple M1 before tagging a release)
with strict catalog-schema validation and atomic writes, run:

```bash
# Measure all 22 tools and atomically update every crates/*/moonwater-tool.json
python3 benchmarks/run_benchmarks.py --preset standard --out benchmarks/results/local-standard.json \
  && python3 scripts/apply-benchmarks.py --require-all benchmarks/results/local-standard.json
```

Useful `scripts/apply-benchmarks.py` options:

```bash
# Validate and preview changes without modifying manifests
python3 scripts/apply-benchmarks.py --dry-run benchmarks/results/local-standard.json

# Verify manifests already match a saved benchmark report (exits non-zero if out of date)
python3 scripts/apply-benchmarks.py --check benchmarks/results/local-standard.json

# Apply only a subset of tools (short names or full moonwater.<id>)
python3 scripts/apply-benchmarks.py --tools vcf-normalize,vcf-concordance,gff-stats,gff-to-bed benchmarks/results/local-standard.json
```

(`npm run bench:publish` / `--apply-to-manifests` also remains available as a
shortcut.) After updating `crates/*/moonwater-tool.json`, seal the catalog
locally with `node scripts/seal-catalog.mjs` (or `npm run seal`)—or commit the
updated manifests on a branch and open a PR so `.github/workflows/seal.yml`
(`Seal catalog`) automatically rebuilds WASM, re-seals the web catalog, and runs
CI validation.
