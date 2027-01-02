# `moonwater` — Zero-Dependency Typed Python Interface

A thin, Python 3.10+ standard-library-only interface to the Moonwater
bioinformatics CLI ([Constitution Article 11](https://moonwater.dev/about/constitution#article-11-one-core-practical-interfaces-and-inspectable-source)).

- **Zero runtime dependencies:** pure Python 3.10+ stdlib (`subprocess`, `json`, `dataclasses`, `pathlib`, `shutil`, `tempfile`, `typing`).
- **One scientific core:** delegates every scientific computation to the compiled Rust `moonwater` executable rather than reimplementing scientific algorithms in Python.
- **Explicit scientific contracts:** never silently guesses sequence format (`"fasta"` vs `"fastq"`), annotation format (`"gff3"` vs `"gtf"`), Phred encoding (`"phred33"` vs `"phred64"`), compression, or mismatched chromosome naming (`chr1` vs `1`); preserves explicit `None` (`null`) values on empty inputs instead of coercing them to `0`.
- **Execution settings separated from scientific parameters:** memory limits, output ceilings, and deterministic thread counts are passed via `ExecLimits` and never alter scientific results of valid inputs.
- **Self-certifying provenance receipts (ADR-0008):** emit and offline-verify canonical `schemaVersion: "1"` SHA-256 provenance receipts (`receipt_path=...` and `verify_receipt(...)`) across single-input tools, multi-input tools, recipes (linear, fan-out, and multi-port DAGs), gzip streams, and varying `--threads`.
- **PEP 561 typed:** ships a `py.typed` marker and frozen dataclass / `TypedDict` models plus dedicated typed helpers for all **44 built-in tools** (**42 `released` at `1.0.0`** + **2 `experimental` at `0.1.0`**: `bam_cat`, `bam_index`), **17 curated recipes** (**16 `released` at `1.0.0`** + `bam-cat-and-index@0.1.0` `experimental`; including ADR-0009 fan-out bundles, ADR-0011 multi-port DAGs, ADR-0018 oncology recipes, and ADR-0026 variadic BAM concatenation/indexing), pure-Rust `.fai`/`.bai`/`.tbi`/`.csi` indexing (`faidx`, `slice_region`, `reference_fai`), per-port gzip decompression (`decompress_ports`), provenance verification, and vendoring.
- **License:** `MIT OR Apache-2.0`.

## Prerequisites & Setup

Install a **self-contained, zero-dependency** platform wheel from PyPI:

```bash
pip install moonwater
```

Published platform wheels bundle the compiled native Rust `moonwater` CLI binary inside `moonwater/_bin/` for:

- Linux `x86_64` (`manylinux_2_28_x86_64`)
- Linux `arm64` (`manylinux_2_28_aarch64`)
- macOS `arm64` (`macosx_11_0_arm64`)
- Windows `x86_64` (`win_amd64`)

A single `pip install moonwater` provides all three interfaces with zero runtime dependencies and no separate Rust or binary installation required:

- Python API: `import moonwater`
- Console script: `moonwater list`
- Module invocation: `python -m moonwater list`

When installing from the pure-Python source distribution (`sdist`) or on an unsupported platform, supply a native `moonwater` binary from [GitHub Releases](https://github.com/gmAnthony/Moonwater/releases) (or build from source with `cargo build --locked -p moonwater-cli --bin moonwater`) on `PATH` or via `MOONWATER_BIN`.

Build from source from the repository root:

```bash
cargo build --locked -p moonwater-cli --bin moonwater
```

Use directly from a local repository checkout without installing packages:

```bash
export PYTHONPATH="$PWD/python"
export MOONWATER_BIN="$PWD/target/debug/moonwater"
```

Or install in editable mode into a Python 3.10+ environment (offline, no dependencies):

```bash
pip install --no-build-isolation --no-deps -e ./python
```

## Binary Discovery Order

`Moonwater` (and the `moonwater` / `python -m moonwater` entrypoints) resolve the native `moonwater` executable deterministically in the following order:

1. Explicit `binary=...` argument passed to `Moonwater(binary="/path/to/moonwater")`.
2. `MOONWATER_BIN` environment variable (locates the executable only—never alters scientific configuration or defaults; useful for overriding a wheel's bundled binary).
3. Bundled platform-wheel binary at `moonwater/_bin/moonwater` (or `moonwater/_bin/moonwater.exe` on Windows), when present and executable.
4. Native `moonwater` on `PATH` (skipping any pip-generated Python console-script wrapper for `moonwater._cli_entry` so `sdist` installs never recurse infinitely).

If the configured or discovered binary cannot be found or executed, `MoonwaterBinaryNotFoundError` is raised (and the `moonwater` / `python -m moonwater` CLI entrypoint writes an ADR-0010 JSON `io_error` object to `stderr` and exits with code `1`).

## Quickstart

```python
from pathlib import Path
import moonwater
from moonwater import ExecLimits, Moonwater

# Module-level helpers (use MOONWATER_BIN or PATH)
det = moonwater.seq_detect(b">contig1\nACGTACGT\n")
assert det.format == "fasta"
assert det.compression is None

stats = moonwater.seq_stats(b">contig1\nACGTACGT\n", format="fasta")
print(stats.record_count, stats.n50, stats.gc_bases, stats.mean_length)

# Explicit None preservation on empty inputs (never coerced to 0)
empty = moonwater.seq_stats(b"", format="fasta")
assert empty.min_length is None
assert empty.n50 is None

# Pass a pathlib.Path to stream directly from disk in Rust
client = Moonwater(binary="./target/debug/moonwater")
bed_summary = client.bed_stats(
    Path("crates/bed-stats/fixtures/unsorted.bed"),
    limits=ExecLimits(max_records=1_000_000),
)
print(bed_summary.chrom_count, bed_summary.merged_bases)

# Deterministic FASTQ trimming (exact 3' adapter + Mott quality trim + --threads)
trimmed_fq = client.seq_trim(
    Path("crates/seq-trim/fixtures/reads-mott-adapter.fq"),
    phred_offset=33,
    adapter_3prime="AGATCGGAAG",
    quality_trim_mode="mott",
    quality_threshold=20,
    min_length=6,
    threads=4,
)

# PHI-safe grammar-preserving structural redaction (non-cryptographic bug reproducers)
redacted_vcf = client.redact(
    Path("crates/redact/fixtures/sample.vcf"),
    format="vcf",
    seed=42,
    chrom_policy="pseudonymize",
    info_policy="clear",
)

# Multi-input paired-end FASTQ lockstep audit (ADR-0007)
pair_audit = client.fastq_pair_check(
    Path("crates/fastq-pair-check/fixtures/sync-r1.fq"),
    Path("crates/fastq-pair-check/fixtures/sync-r2.fq"),
    id_matching="illumina",
    mismatch_policy="report",
)
assert pair_audit.synchronized and pair_audit.matched_pairs == 3

# Genome tiling windows, per-interval GC/AT nucleotide profiling, and contig renaming
windows_bed = client.bed_windows(
    Path("crates/bed-windows/fixtures/genome.chrom.sizes"),
    window_size=50,
    step_size=25,
    emit_name=True,
)
nuc_bed = client.bed_nuc(
    Path("crates/bed-nuc/fixtures/intervals.bed"),
    Path("crates/bed-nuc/fixtures/reference.fa"),
    gc_denominator="total",
)
renamed_vcf = client.chrom_rename(
    Path("crates/chrom-rename/fixtures/sample.vcf"),
    Path("crates/chrom-rename/fixtures/aliases.tsv"),
    format="vcf",
    unmapped_policy="reject",
)

# Exact streaming BAM per-site allele counts at VCF 4.x biallelic SNP sites
allele_counts = client.bam_allele_counts(
    Path("crates/bam-allele-counts/fixtures/sample.bam"),
    Path("crates/bam-allele-counts/fixtures/sites.vcf"),
    min_baseq=20,
)
print(allele_counts.site_count, allele_counts.covered_site_count, allele_counts.sites[0].maf)

# Multi-input BED3+ intersection, complement, and strand-aware slop (ADR-0007)
intersected_bed = client.bed_intersect(
    Path("crates/bed-intersect/fixtures/a.bed"),
    Path("crates/bed-intersect/fixtures/b.bed"),
    mode="intersect",
)
complement_bed = client.bed_complement(
    Path("crates/bed-complement/fixtures/intervals.bed"),
    Path("crates/bed-complement/fixtures/genome.chrom.sizes"),
    chrom_order="genome",
)
slopped_bed = client.bed_slop(
    Path("crates/bed-slop/fixtures/intervals.bed"),
    Path("crates/bed-slop/fixtures/genome.chrom.sizes"),
    left=5,
    right=10,
    strand_aware=True,
)

# Multi-input VCF 4.x × BED3+ panel filter with chromosome-mismatch guardrail
panel_vcf = client.vcf_bed_intersect(
    Path("crates/vcf-bed-intersect/fixtures/variants.vcf"),
    Path("crates/vcf-bed-intersect/fixtures/panel.bed"),
    mode="keep",
    chrom_mismatch_policy="reject",
)

# Exact streaming VCF 4.x variant filtering & statistics
filtered_vcf = client.vcf_filter(
    Path("crates/vcf-filter/fixtures/sample.vcf"),
    pass_only=True,
    biallelic_only=True,
    min_qual=30,
    missing_qual_policy="drop",
)
vcf_summary = client.vcf_stats(filtered_vcf)
print(vcf_summary.record_count, vcf_summary.snp_count, vcf_summary.ti_tv_ratio)

# Multi-input VCF normalization and exact site/allele/genotype concordance
norm_vcf = client.vcf_normalize(
    Path("crates/vcf-normalize/fixtures/variants.vcf"),
    Path("crates/vcf-normalize/fixtures/reference.fa"),
    ref_mismatch_policy="reject",
)
concordance = client.vcf_concordance(
    Path("crates/vcf-concordance/fixtures/truth.vcf"),
    Path("crates/vcf-concordance/fixtures/query.vcf"),
    match_mode="exact_allele",
    compare_genotypes=True,
)
print(concordance.true_positives, concordance.precision, concordance.recall, concordance.f1)

# Exact GFF3/GTF annotation statistics and BED3/BED6 projection
gff_summary = client.gff_stats(
    Path("crates/gff-stats/fixtures/sample.gff3"),
    format="gff3",
)
exon_bed = client.gff_to_bed(
    Path("crates/gff-to-bed/fixtures/sample.gff3"),
    format="gff3",
    feature_type="exon",
    bed_columns=3,
)

# Explicit opt-in gzip / BGZF decompression boundary (never auto-guessed)
gz_stats = client.seq_stats(
    Path("crates/gzip-decompress/fixtures/sample.fa.gz"),
    format="fasta",
    decompress="gzip",
    limits=ExecLimits(max_output_bytes=16 * 1024 * 1024),
)

# Validate and execute linear, 1-to-3 fan-out, and ADR-0011 multi-port DAG recipes
check = client.check_recipe("recipes/fastq-qc-bundle.json")
bundle_json = client.run_recipe(
    "recipes/fastq-qc-bundle.json",
    input_path="crates/seq-filter/fixtures/reads.fq",
)
panel_stats_json = client.run_recipe(
    "recipes/clinical-panel-vcf-qc.json",
    input_ports={
        "variants": Path("crates/vcf-bed-intersect/fixtures/variants.vcf"),
        "panel": Path("crates/vcf-bed-intersect/fixtures/panel.bed"),
    },
)

# Emit and offline-verify a self-certifying ADR-0008 provenance receipt
client.seq_kmer(
    Path("crates/seq-kmer/fixtures/sample-dna.fa"),
    format="fasta",
    k=3,
    receipt_path="kmer.receipt.json",
    limits=ExecLimits(threads=1),
)
report = client.verify_receipt(
    "kmer.receipt.json",
    input_path="crates/seq-kmer/fixtures/sample-dna.fa",
    limits=ExecLimits(threads=4),
)
assert report.verified and report.input_match and report.recomputed_match
```

## Available Helpers (All 33 Shipped Microtools)

| Helper | Tool ID | Input | Return Type |
| --- | --- | --- | --- |
| `seq_detect(data, *, receipt_path=None)` | `moonwater.seq-detect` | `bytes \| Path` | `SeqDetectResult` |
| `seq_stats(data, *, format=..., decompress=None, receipt_path=None)` | `moonwater.seq-stats` | `bytes \| Path` | `SeqStatsResult` |
| `seq_qual(data, *, encoding=..., decompress=None, receipt_path=None)` | `moonwater.seq-qual` | `bytes \| Path` | `SeqQualResult` |
| `seq_filter(data, *, format=..., decompress=None, receipt_path=None, ...)` | `moonwater.seq-filter` | `bytes \| Path` | `bytes` |
| `seq_revcomp(data, *, format=..., decompress=None, receipt_path=None, ...)` | `moonwater.seq-revcomp` | `bytes \| Path` | `bytes` |
| `seq_kmer(data, *, format=..., decompress=None, receipt_path=None, ...)` | `moonwater.seq-kmer` | `bytes \| Path` | `SeqKmerResult` |
| `seq_trim(source, *, phred_offset=..., trim_left=0, trim_right=0, adapter_3prime=None, adapter_min_overlap=5, quality_trim_mode="none", quality_threshold=20, trim_5prime_quality=False, min_length=1, decompress=None, threads=None, limits=None, receipt_path=None)` | `moonwater.seq-trim` | `bytes \| Path` | `bytes` |
| `fastq_pair_check(r1, r2, *, id_matching="illumina", mismatch_policy="report", receipt_path=None)` | `moonwater.fastq-pair-check` | `r1: bytes \| Path`, `r2: bytes \| Path` | `FastqPairCheckResult` |
| `bed_merge(data, *, distance=0, decompress=None, receipt_path=None)` | `moonwater.bed-merge` | `bytes \| Path` | `bytes` |
| `bed_stats(data, *, decompress=None, receipt_path=None)` | `moonwater.bed-stats` | `bytes \| Path` | `BedStatsResult` |
| `bed_intersect(a, b, *, mode="intersect", receipt_path=None)` | `moonwater.bed-intersect` | `a: bytes \| Path`, `b: bytes \| Path` | `bytes` |
| `bed_complement(intervals, genome, *, chrom_order="genome", chrom_mismatch_policy="reject", limits=None, receipt_path=None)` | `moonwater.bed-complement` | `intervals: bytes \| Path`, `genome: bytes \| Path` | `bytes` |
| `bed_slop(intervals, genome, *, left=0, right=0, strand_aware=False, chrom_mismatch_policy="reject", limits=None, receipt_path=None)` | `moonwater.bed-slop` | `intervals: bytes \| Path`, `genome: bytes \| Path` | `bytes` |
| `bed_map(targets, values, *, operation="mean", value_column=4, call_threshold="0.5", empty_value=".", drop_empty=False, chrom_mismatch_policy="reject", receipt=None, receipt_path=None, limits=None)` | `moonwater.bed-map` | `targets: bytes \| Path`, `values: bytes \| Path` | `str` |
| `bed_sample(input_data, *, sample_size=..., seed=..., order="input", when_fewer="keep_all", decompress=None, receipt=None, receipt_path=None, limits=None)` | `moonwater.bed-sample` | `bytes \| Path` | `str` |
| `bed_windows(genome, *, window_size=..., step_size=None, min_window_size=1, emit_name=False, output_path=None, decompress=None, max_input_bytes=None, receipt=None, receipt_path=None, limits=None)` | `moonwater.bed-windows` | `genome: bytes \| Path` | `bytes` |
| `bed_nuc(intervals, reference, *, gc_denominator="total", chrom_mismatch_policy="reject", output_path=None, max_input_bytes=None, receipt=None, receipt_path=None, limits=None)` | `moonwater.bed-nuc` | `intervals: bytes \| Path`, `reference: bytes \| Path` | `bytes` |
| `vcf_filter(data, *, pass_only=False, biallelic_only=False, variant_type="all", min_qual=0, missing_qual_policy="keep", chrom="", decompress=None, receipt_path=None)` | `moonwater.vcf-filter` | `bytes \| Path` | `bytes` |
| `vcf_stats(data, *, decompress=None, receipt_path=None)` | `moonwater.vcf-stats` | `bytes \| Path` | `VcfStatsResult` |
| `vcf_bed_intersect(variants, regions, *, mode="keep", chrom_mismatch_policy="reject", receipt_path=None)` | `moonwater.vcf-bed-intersect` | `variants: bytes \| Path`, `regions: bytes \| Path` | `bytes` |
| `vcf_normalize(variants, reference, *, ref_mismatch_policy="reject", chrom_mismatch_policy="reject", limits=None, receipt_path=None)` | `moonwater.vcf-normalize` | `variants: bytes \| Path`, `reference: bytes \| Path` | `bytes` |
| `vcf_concordance(truth, query, *, match_mode="exact_allele", pass_only=False, compare_genotypes=True, sample_index=0, phase_sensitive=False, chrom_mismatch_policy="reject", limits=None, receipt_path=None)` | `moonwater.vcf-concordance` | `truth: bytes \| Path`, `query: bytes \| Path` | `VcfConcordanceResult` |
| `gff_stats(source, *, format=..., decompress=None, limits=None, receipt_path=None)` | `moonwater.gff-stats` | `bytes \| Path` | `GffStatsResult` |
| `gff_to_bed(source, *, format=..., feature_type="", bed_columns=6, name_attribute="ID", decompress=None, limits=None, receipt_path=None)` | `moonwater.gff-to-bed` | `bytes \| Path` | `bytes` |
| `redact(source, *, format=..., seed=..., qualities="keep", preserve_mate_suffix=True, chrom_policy="keep", coordinate_shift="random_offset", info_policy="clear", decompress=None, limits=None, receipt_path=None)` | `moonwater.redact` | `bytes \| Path` | `bytes` |
| `chrom_rename(input_data, aliases, *, format=..., unmapped_policy="reject", output_path=None, max_input_bytes=None, receipt=None, receipt_path=None, limits=None)` | `moonwater.chrom-rename` | `input_data: bytes \| Path`, `aliases: bytes \| Path` | `bytes` |
| `bgzf_compress(data, *, format="bgzf", compression_level=6, receipt_path=None, limits=None)` | `moonwater.bgzf-compress` | `bytes \| Path` | `bytes` |
| `gzip_decompress(data, *, receipt_path=None)` | `moonwater.gzip-decompress` | `bytes \| Path` | `bytes` |
| `bam_stats(input_data, *, require_bgzf_eof=False, max_decompressed_bytes=None, receipt=None, receipt_path=None, limits=None)` | `moonwater.bam-stats` | `bytes \| Path` | `BamStatsResult` |
| `bam_mod_pileup(input_data, *, base="C", mod_codes=("m",), min_mapq=0, primary_only=True, min_mod_prob_byte=128, max_unmod_prob_byte=127, min_valid_cov=1, require_bgzf_eof=False, max_decompressed_bytes=None, receipt=None, receipt_path=None, limits=None)` | `moonwater.bam-mod-pileup` | `bytes \| Path` | `str` |
| `bam_depth(alignments, targets, *, min_mapq=0, primary_only=True, count_deletions=False, depth_thresholds=(1, 10, 20, 30), chrom_mismatch_policy="reject", require_bgzf_eof=False, max_decompressed_bytes=None, receipt=None, receipt_path=None, limits=None)` | `moonwater.bam-depth` | `alignments: bytes \| Path`, `targets: bytes \| Path` | `BamDepthResult` |
| `bam_allele_counts(alignments, sites, *, min_mapq=0, min_baseq=0, primary_only=True, non_snp_policy="reject", chrom_mismatch_policy="reject", require_bgzf_eof=False, max_decompressed_bytes=None, output_path=None, receipt=None, receipt_path=None, limits=None)` | `moonwater.bam-allele-counts` | `alignments: bytes \| Path`, `sites: bytes \| Path` | `BamAlleleCountsResult` |
| `mlp_infer(model, features, *, format="tsv", layers=..., output_activation="softmax", feature_names=None, class_labels=None, sample_id="sample_1", feature_name_column=4, value_column=5, missing_feature_policy="reject", duplicate_feature_policy="reject", receipt=None, receipt_path=None, limits=None)` | `moonwater.mlp-infer` (`1.0.0`, `released`) | `model: bytes \| Path`, `features: bytes \| Path` | `MlpInferResult` |

Low-level schema-driven methods are also available on `Moonwater` (and at module level):
`list_tools()`, `describe(tool_id)`, `run(tool_id, config, *, receipt_path=None, decompress=None, ...)`, `run_multi(tool_id, config, *, input_ports=..., receipt_path=None, ...)`, `check_recipe(path)`, `run_recipe(path, *, input_bytes=None, input_path=None, input_ports=None, receipt_path=None, decompress=None, ...)`, `verify_receipt(receipt_path, *, input_bytes=None, input_path=None, input_ports=None, recipe_path=None, output_path=None, limits=None)`, `vendor_list()`, and `vendor(tool_id, out_dir, *, force=False)`.

## Multi-Input Microtools (All 13 `moonwater-abi-v2` Tools)

All 13 multi-input tools follow ADR-0007 named port bindings (`--input-port <name>=<PATH>`): `fastq_pair_check`, `bed_intersect`, `bed_complement`, `bed_slop`, `bed_map`, `bed_nuc`, `vcf_bed_intersect`, `vcf_normalize`, `vcf_concordance`, `bam_depth`, `bam_allele_counts`, `chrom_rename`, `mlp_infer`, plus low-level `run_multi`:

- `fastq_pair_check(r1, r2, *, id_matching="illumina", mismatch_policy="report")` audits two plain-text four-line FASTQ streams (`r1` and `r2`) in single-pass `O(L_max)`-RAM lockstep, returning a frozen `FastqPairCheckResult` (with optional `FastqFirstMismatch`) under `mismatch_policy="report"` or failing fast with `MoonwaterInputError` (`exit_code=2`, `kind="pair_mismatch"`) under `mismatch_policy="reject"`.
- `bed_intersect(a, b, *, mode="intersect")` accepts `bytes | Path` for both `a` and `b` across `"intersect"`, `"keep-a"`, and `"exclude-a"`.
- `bed_complement(intervals, genome, *, chrom_order="genome", chrom_mismatch_policy="reject")` computes the exact genomic complement `[0, L_c) \ ⋃ [s_i, e_i)` against a UCSC `.chrom.sizes` or SAMtools `.fa.fai` table, failing closed on contig-naming mismatches (`chr1` vs `1`), unknown contigs, or out-of-bounds coordinates (`end > L_c`).
- `bed_slop(intervals, genome, *, left=0, right=0, strand_aware=False, chrom_mismatch_policy="reject")` stream-extends BED3+ intervals clamped to `[0, L_c]` with optional strand-aware 5'/3' swapping (`strand_aware=True` requires explicit `+`/`-` column 6) and verbatim BED4+ passthrough.
- `bed_map(targets, values, *, operation="mean", value_column=4, call_threshold="0.5", empty_value=".", drop_empty=False, chrom_mismatch_policy="reject")` maps and aggregates exact base-10 numeric values from `values` onto unsorted `targets` (`count`, `sum`, `mean`, `median`, `min`, `max`, or exact rational `threshold_call`), preserving verbatim target BED3+ columns and rejecting silent chromosome-naming mismatches by default.
- `bed_nuc(intervals, reference, *, gc_denominator="total", chrom_mismatch_policy="reject", output_path=None, max_input_bytes=None)` profiles exact per-interval AT/GC fractions (6-decimal `round-half-to-even` via `u128` arithmetic), `A/C/G/T/N/other` base counts, soft-masked lowercase repeat count (`maskedCount`), and interval length across BED3+ intervals against a plain-text FASTA `reference`, failing closed on `chrom_naming_mismatch`, `unknown_chrom`, or `out_of_bounds`.
- `vcf_bed_intersect(variants, regions, *, mode="keep", chrom_mismatch_policy="reject")` intersects VCF 4.x `REF` spans (`[POS - 1, POS - 1 + len(REF))`) against unsorted BED3+ regions, rejecting silent chromosome-naming mismatches (`chr1` vs `1`, `chrM` vs `MT`) with `MoonwaterInputError` (`exit_code=2`, `kind="chrom_naming_mismatch"`) unless `chrom_mismatch_policy="ignore"` is explicitly requested.
- `vcf_normalize(variants, reference, *, ref_mismatch_policy="reject", chrom_mismatch_policy="reject")` performs exact Tan, Abecasis & Kang (2015) joint parsimony and left-alignment of plain-text VCF 4.x `variants` against a plain-text FASTA `reference`, enforcing `REF`-allele verification (`"reject"` or `"skip"`) and silent chromosome-naming mismatch rejection.
- `vcf_concordance(truth, query, *, match_mode="exact_allele", pass_only=False, compare_genotypes=True, sample_index=0, phase_sensitive=False, chrom_mismatch_policy="reject")` computes exact site- or allele-level `TP`/`FP`/`FN`, precision/recall/F1, per-chromosome breakdown, and optional single-sample genotype concordance (`VcfConcordanceResult`), with silent chromosome-naming mismatch rejection.
- `bam_depth(alignments, targets, *, min_mapq=0, primary_only=True, count_deletions=False, depth_thresholds=(1, 10, 20, 30), chrom_mismatch_policy="reject", require_bgzf_eof=False, max_decompressed_bytes=None)` streams a BGZF/gzip SAMv1 §4.2 BAM against plain-text BED3+ `targets` without requiring a `.bai` index, returning a frozen `BamDepthResult` (with `BamDepthThreshold` and `BamDepthTarget`) and rejecting silent UCSC vs Ensembl chromosome-naming mismatches by default.
- `bam_allele_counts(alignments, sites, *, min_mapq=0, min_baseq=0, primary_only=True, non_snp_policy="reject", chrom_mismatch_policy="reject", require_bgzf_eof=False, max_decompressed_bytes=None, output_path=None)` streams a BGZF/gzip SAMv1 §4.2 BAM against plain-text VCF 4.x biallelic SNP `sites` without requiring a `.bai` index, returning a frozen `BamAlleleCountsResult` (with `BamAlleleCountsSite` entries carrying `a`, `c`, `g`, `t`, `n`, `del_count`, `depth`, `ref_count`, `alt_count`, `other_count`, and exact 6-decimal `alt_fraction` / `maf`, preserving explicit `None` when biallelic depth is `0`) and failing closed on `non_snp_site` and `chrom_naming_mismatch` by default.
- `chrom_rename(input_data, aliases, *, format=..., unmapped_policy="reject", output_path=None, max_input_bytes=None)` deterministically renames chromosome/contig identifiers across explicit plain-text `"bed"`, `"vcf"` (including `##contig=<...,ID=OLD,...>` headers), `"gff"` (including `##sequence-region` directives and clean `##FASTA` termination), and `"chrom_sizes"` (2-column `.chrom.sizes` and 5-column `.fa.fai`) streams using a 2-column tab-separated `aliases` table, failing closed on `unmapped_chrom`, `duplicate_alias_key`, and `duplicate_output_chrom`.
- `mlp_infer(model, features, *, format="tsv", layers=..., output_activation="softmax", ...)` (`1.0.0`, `released`) runs deterministic `f64` forward inference on a user-supplied frozen HuggingFace `safetensors` (`F32`/`F64`) MLP over headered TSV feature tables (`format="tsv"`) or BED4+ genomic probe vectors (`format="bed_values"`), returning a frozen `MlpInferResult` with embedded `model_sha256` (zero clinical weights shipped).
- `run_multi(tool_id, config, *, input_ports=..., output_path=None, receipt_path=None, limits=None)` accepts any mapping of port names to `Path`, `str` file paths, or in-memory `bytes` (streaming a single `bytes` port over stdin `-`, or staging multiple `bytes` ports via automatically cleaned-up temporary files).

## Self-Certifying Provenance Receipts (`receipt_path` & `verify_receipt`)

All execution entry points (`run`, `run_multi`, `run_recipe`, and all 33 typed helpers) accept optional `receipt_path: str | Path | None = None` to emit an ADR-0008 `schemaVersion: "1"` canonical JSON receipt on success:

- Contains zero wall-clock timestamps, hostnames, or file paths, and excludes execution settings (`--threads`, resource limits).
- `verify_receipt(...)` invokes `moonwater verify-receipt <receipt> ... --json` offline and returns a frozen `ReceiptVerificationResult` dataclass (`verified`, `input_match`, `recomputed_match`, `output_match`, `inputs`, `output`, and tool/recipe metadata).
- Any tampered input, recipe, receipt, or output file raises `MoonwaterInputError` (`exit_code=2`, `kind="receipt_mismatch"` or `"invalid_receipt"`).

## Curated Recipes (19 Curated Pipelines in `v1.8.0`)

All 19 pinned linear, single-pass fan-out (ADR-0009), multi-port DAG (ADR-0011), and variadic streaming (ADR-0026) recipes under `recipes/` (**17 `released` at `1.0.0`** under ADR-0023, ADR-0024, and ADR-0035 plus **2 `experimental` at `0.1.0`**: `longread-oncology-methylation-byow` and `shallow-wgs-cfdna-preflight` under ADR-0037) can be validated with `check_recipe(...)` and executed in-process over bounded edge pipes (ADR-0005 / ADR-0009 / ADR-0011 / ADR-0026) with `run_recipe(...)` (passing `input_path=`/`input_bytes=` for single-input recipes or `input_ports={...}` for multi-port DAG recipes, plus optional `decompress="gzip"` on single-input recipes and `receipt_path=...` for provenance receipts)—including linear QC pipelines (`filter-and-stats`, `filter-revcomp-stats`, `filter-and-kmer`, `bed-merge-and-stats`, `vcf-filter-and-stats`), single-pass 1→3 fan-out (`fastq-qc-bundle`), multi-port DAG workflows (`clinical-panel-vcf-qc`, `gff-exon-panel-vcf-stats`, `nanopore-methylation-probe-prep`, `clinical-panel-bam-vcf-qc`, `harmonized-window-gc-profile`, `nanopore-multimodal-bam-prep`, `rna-chimeric-fusion-candidates`, `somatic-panel-tumor-normal-qc`, `nanopore-methylation-to-mlp-infer`, `nanopore-intraoperative-methylation-step`, `longread-oncology-methylation-byow`, and `shallow-wgs-cfdna-preflight`), and variadic BAM concatenation + streaming indexing (`bam-cat-and-index`).

### Explicit Opt-In Decompression Boundary (`decompress="gzip"`)

Plain-text microtools and recipes never auto-guess compressed inputs. To process single-member RFC 1952 gzip, multi-member gzip, or BGZF streams without a shell pipeline, pass `decompress="gzip"` explicitly to `run(...)`, `run_recipe(...)`, or any plain-text single-input microtool helper (`seq_stats`, `seq_qual`, `seq_filter`, `seq_revcomp`, `seq_kmer`, `seq_trim`, `bed_merge`, `bed_stats`, `bed_sample`, `bed_windows`, `vcf_filter`, `vcf_stats`, `gff_stats`, `gff_to_bed`, `redact`):

- Forwards `--decompress gzip` to the `moonwater` CLI, which validates the full RFC 1952 / BGZF stream (magic, DEFLATE payload, CRC32/ISIZE, no trailing garbage) before invoking downstream tools.
- Respects `ExecLimits(max_output_bytes=...)` as a decompression-bomb guard (raising `MoonwaterLimitError`, exit `4`, `kind="output_too_large"`).
- Rejects unknown codecs (or combining `decompress="gzip"` with `moonwater.gzip-decompress`) with `MoonwaterConfigError` (exit `3`).
- Rejects plain-text, empty, truncated, or corrupt-CRC payloads when `decompress="gzip"` is requested with `MoonwaterInputError` (exit `2`).

### Execution Settings & Deterministic Parallelism (`ExecLimits`)

Execution settings are passed via `ExecLimits` and are strictly separated from scientific configuration ([Constitution Article 5](https://moonwater.dev/about/constitution#article-5-portability-and-numerical-guarantees), [ADR-0006](https://moonwater.dev/about/decisions/0006-deterministic-intra-tool-parallelism)):

- **Resource ceilings:** `max_record_bytes`, `max_line_bytes`, `max_records`, `max_distinct_kmers`, `max_leading_empty_lines`, `max_input_bytes`, `max_output_bytes`, and `max_decompressed_bytes` bound memory and work without changing valid scientific outputs (exceeding a ceiling raises `MoonwaterLimitError`, exit `4`).
- **Adaptive deterministic multi-threading (`threads`):** `ExecLimits(threads=N)` or `ExecLimits(threads="auto")` (and `threads=...` on `seq_trim(...)`, `bam_umi_stats(...)`, and `slice_region(...)`) forwards `--threads N` or `--threads auto` (`N >= 1`; `None` defers to the native CLI's adaptive `auto` default with 128 KiB small-file bypass, and `1` on `wasm32`). Output is bit-for-bit identical across `1`, `N`, and `auto`, and receipts generated at `threads=1` verify cleanly at `threads=4` or `threads="auto"`. Passing `threads=0` raises `MoonwaterConfigError` (exit `3`).

```python
kmers = client.seq_kmer(
    Path("crates/seq-kmer/fixtures/sample-dna.fa"),
    format="fasta",
    k=3,
    limits=ExecLimits(threads=4, max_distinct_kmers=1_000_000),
)
```

## Structured Error Handling (Error Contract v2, ADR-0010)

Every non-zero exit from `moonwater` is decoded from its structured JSON stderr payload into a typed, PHI-safe exception carrying `.exit_code`, `.kind`, `.message`, `.line`, `.record`, `.tool`, `.step`, `.port`, and `.hint`:

| Exception | Exit Code | Meaning |
| --- | --- | --- |
| `MoonwaterIoError` | `1` | File or stream I/O failure |
| `MoonwaterInputError` | `2` | Malformed FASTA/FASTQ/BED/VCF/GFF/GTF/BAM/genome/alias/gzip input, `pair_mismatch`, `invalid_read_id`, `chrom_naming_mismatch`, `non_snp_site`, `unmapped_chrom`, `duplicate_alias_key`, `duplicate_output_chrom`, `out_of_bounds`, `insufficient_records`, `invalid_mod_tag`, `invalid_value_column`, `invalid_numeric_value`, `unknown_chrom`, `coordinate_out_of_bounds`, `ref_mismatch`, `missing_sample`, `invalid_strand`, `invalid_quality_score`, `invalid_receipt`, `receipt_mismatch`, or rejected alphabet/overwrite |
| `MoonwaterConfigError` | `3` | Refined config/usage/recipe errors (`invalid_usage`, `unknown_tool`, `invalid_config`, `incompatible_recipe`, `unsupported_topology`) including invalid `--decompress` codec or invalid `--threads` (e.g. `0`) |
| `MoonwaterLimitError` | `4` | Execution or arithmetic limit exceeded (`ExecLimits`, including `input_too_large`, `output_too_large`, and `decompressed_too_large`) |
| `MoonwaterBinaryNotFoundError` | `None` | `moonwater` executable could not be found or executed |

## Provenance & Validation Notes

- Exact scientific outputs (`SeqDetectResult`, `SeqStatsResult`, `SeqQualResult`, `SeqKmerResult`, `FastqPairCheckResult`, `BedStatsResult`, `VcfStatsResult`, `VcfConcordanceResult`, `GffStatsResult`, `BamStatsResult`, `BamDepthResult`, `BamAlleleCountsResult`, `ReceiptVerificationResult`, and raw transform bytes/strings) come verbatim from the resolved `moonwater` binary.
- Convenience floating-point properties (`mean_length`, `gc_fraction_total`, `gc_fraction_called`, `mean_q`, `mean_merged_length`, `redundancy_ratio`, `ti_tv_ratio`, `pass_rate`) are derived locally from the exact integer counts and are intentionally excluded from canonical JSON (`to_dict()`).
- `redact(...)` is a non-cryptographic structural scrambler for sharing bug reproducers—it is not an encryption tool or a legal HIPAA Safe Harbor / GDPR anonymization certification.
- Recipe composition checks (`check_recipe`) validate structural port types and semantic contracts; they do not establish whole-workflow scientific validation (`scientificValidation` is surfaced explicitly).

## Running Tests

```bash
cargo build --locked -p moonwater-cli --bin moonwater
PYTHONPATH=python MOONWATER_BIN=$PWD/target/debug/moonwater \
  python3 -m unittest discover -s python/tests -v
```
