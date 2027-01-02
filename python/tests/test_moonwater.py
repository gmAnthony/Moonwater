"""Zero-dependency stdlib unittest suite for the Moonwater Python interface.

Exercises all 32 shipped microtools against the canonical repository fixtures
and goldens, all pinned recipes (linear, ADR-0009 fan-out bundles, and
ADR-0011 multi-port DAGs), discovery/vendoring commands, binary resolution
precedence, explicit ``None`` preservation on empty inputs, provenance
receipts, and all structured error classes.
"""

from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import moonwater
from moonwater import (
    EXIT_CONFIG,
    EXIT_INPUT,
    EXIT_IO,
    EXIT_LIMIT,
    BamAlleleCountsResult,
    BamAlleleCountsSite,
    BamCigarOps,
    BamDepthResult,
    BamDepthTarget,
    BamDepthThreshold,
    BamFlagCounts,
    BamHeaderInfo,
    BamMapqStats,
    BamReadLengthStats,
    BamReferenceStat,
    BamStatsResult,
    BedStatsResult,
    DoctorCheck,
    DoctorResult,
    ExecLimits,
    FastqFirstMismatch,
    FastqPairCheckResult,
    GffFeatureTypeCount,
    GffSeqidStat,
    GffStatsResult,
    GffStrandCounts,
    Moonwater,
    MoonwaterBinaryNotFoundError,
    MoonwaterConfigError,
    MoonwaterInputError,
    MoonwaterIoError,
    MoonwaterLimitError,
    SeqDetectResult,
    SeqKmerResult,
    SeqQualResult,
    SeqStatsResult,
    VcfConcordanceChromStat,
    VcfConcordanceGenotypeStats,
    VcfConcordanceResult,
    resolve_binary,
)

REPO_ROOT = Path(__file__).resolve().parents[2]
CRATES_DIR = REPO_ROOT / "crates"
RECIPES_DIR = REPO_ROOT / "recipes"


def _load_json(path: Path) -> dict[str, object]:
    return json.loads(path.read_text(encoding="utf-8"))


class BinaryResolutionTests(unittest.TestCase):
    def test_explicit_binary_takes_precedence_over_env_and_path(self) -> None:
        real_bin = resolve_binary()
        with mock.patch.dict(
            os.environ,
            {"MOONWATER_BIN": "/nonexistent/env/moonwater", "PATH": ""},
            clear=False,
        ):
            self.assertEqual(resolve_binary(real_bin), real_bin)
            client = Moonwater(binary=Path(real_bin))
            self.assertEqual(client.binary_path, real_bin)
            self.assertEqual(len(client.list_tools()), 58)

    def test_env_var_takes_precedence_over_path(self) -> None:
        real_bin = resolve_binary()
        with mock.patch.dict(
            os.environ,
            {"MOONWATER_BIN": real_bin, "PATH": ""},
            clear=False,
        ):
            self.assertEqual(resolve_binary(), real_bin)

    def test_path_discovery_when_no_explicit_or_env(self) -> None:
        real_bin = Path(resolve_binary())
        with mock.patch.dict(
            os.environ,
            {"PATH": str(real_bin.parent)},
            clear=False,
        ):
            os.environ.pop("MOONWATER_BIN", None)
            self.assertEqual(Path(resolve_binary()).resolve(), real_bin.resolve())

    def test_missing_binary_raises_binary_not_found_error(self) -> None:
        with self.assertRaises(MoonwaterBinaryNotFoundError) as ctx:
            Moonwater(binary="/nonexistent/path/to/moonwater").list_tools()
        self.assertIsNone(ctx.exception.exit_code)
        self.assertEqual(ctx.exception.kind, "binary_not_found")

        with mock.patch.dict(
            os.environ,
            {"MOONWATER_BIN": "/nonexistent/env/moonwater"},
            clear=False,
        ):
            with self.assertRaises(MoonwaterBinaryNotFoundError):
                resolve_binary()

        with mock.patch.dict(os.environ, {"PATH": ""}, clear=False):
            os.environ.pop("MOONWATER_BIN", None)
            with self.assertRaises(MoonwaterBinaryNotFoundError):
                resolve_binary()


class DiscoveryAndVendorTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()

    def test_list_tools_and_describe(self) -> None:
        tools = moonwater.list_tools()
        ids = {entry["ref"]["id"] for entry in tools}
        self.assertEqual(
            ids,
            {
                "moonwater.allele-concordance",
                "moonwater.bam-allele-counts",
                "moonwater.bam-bin-counts",
                "moonwater.bam-cat",
                "moonwater.bam-chimeric",
                "moonwater.bam-depth",
                "moonwater.bam-filter",
                "moonwater.bam-index",
                "moonwater.bam-longread-qc",
                "moonwater.bam-merge",
                "moonwater.bam-mod-pileup",
                "moonwater.bam-redact",
                "moonwater.bam-sort",
                "moonwater.bam-stats",
                "moonwater.bam-time-slice",
                "moonwater.bam-umi-stats",
                "moonwater.bcf-to-vcf",
                "moonwater.bed-complement",
                "moonwater.bed-intersect",
                "moonwater.bed-liftover",
                "moonwater.bed-map",
                "moonwater.bed-merge",
                "moonwater.bed-nuc",
                "moonwater.bed-sample",
                "moonwater.bed-slop",
                "moonwater.bed-stats",
                "moonwater.bed-subtract",
                "moonwater.bed-windows",
                "moonwater.bgzf-compress",
                "moonwater.chrom-rename",
                "moonwater.fasta-index",
                "moonwater.fastq-pair-check",
                "moonwater.gff-stats",
                "moonwater.gff-to-bed",
                "moonwater.gzip-decompress",
                "moonwater.linear-infer",
                "moonwater.mlp-infer",
                "moonwater.mod-pileup-merge",
                "moonwater.mod-pileup-to-features",
                "moonwater.redact",
                "moonwater.seq-detect",
                "moonwater.seq-filter",
                "moonwater.seq-kmer",
                "moonwater.seq-qual",
                "moonwater.seq-revcomp",
                "moonwater.seq-stats",
                "moonwater.seq-trim",
                "moonwater.tabix-index",
                "moonwater.tree-infer",
                "moonwater.vcf-bed-intersect",
                "moonwater.vcf-concat",
                "moonwater.vcf-concordance",
                "moonwater.vcf-filter",
                "moonwater.vcf-normalize",
                "moonwater.vcf-phase-stats",
                "moonwater.vcf-query",
                "moonwater.vcf-stats",
                "moonwater.vcf-to-bcf",
            },
        )

        manifest = moonwater.describe("moonwater.seq-filter@1.0.0")
        self.assertEqual(manifest["tool"]["ref"]["id"], "moonwater.seq-filter")
        self.assertEqual(manifest["tool"]["ref"]["version"], "1.0.0")
        self.assertIn("resolvedDefaults", manifest["tool"])

    def test_vendor_list_and_vendor_single_file_and_path_crates(self) -> None:
        entries = moonwater.vendor_list()
        self.assertEqual(len(entries), 58)
        by_id = {entry["id"]: entry for entry in entries}
        self.assertEqual(by_id["moonwater.chrom-rename"]["layout"], "single-file")
        self.assertEqual(by_id["moonwater.linear-infer"]["layout"], "single-file")
        self.assertEqual(by_id["moonwater.mlp-infer"]["layout"], "single-file")
        self.assertEqual(by_id["moonwater.tree-infer"]["layout"], "single-file")
        self.assertEqual(by_id["moonwater.seq-detect"]["layout"], "single-file")
        self.assertEqual(by_id["moonwater.seq-stats"]["layout"], "path-crates")

        with tempfile.TemporaryDirectory() as tmp:
            single_out = Path(tmp) / "detect"
            res = moonwater.vendor("moonwater.seq-detect", single_out)
            self.assertEqual(res["tool"], "moonwater.seq-detect@1.0.0")
            self.assertEqual(res["layout"], "single-file")
            self.assertEqual(res["license"], "MIT OR Apache-2.0")
            self.assertEqual(res["externalDependencies"], 0)
            self.assertTrue((single_out / "seq_detect.rs").is_file())
            self.assertTrue((single_out / "README.md").is_file())

            # Refuses overwrite without force=True (exit code 2 -> MoonwaterInputError)
            with self.assertRaises(MoonwaterInputError) as ctx:
                self.client.vendor("moonwater.seq-detect", single_out)
            self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)
            self.assertEqual(ctx.exception.kind, "file_exists")

            # Overwrites cleanly with force=True
            forced = self.client.vendor("moonwater.seq-detect", single_out, force=True)
            self.assertEqual(forced["tool"], "moonwater.seq-detect@1.0.0")

            # Path-crates tool emits shared parser crate + tool crate
            crates_out = Path(tmp) / "stats"
            stats_res = self.client.vendor("moonwater.seq-stats@1.0.0", crates_out)
            self.assertEqual(stats_res["layout"], "path-crates")
            self.assertTrue((crates_out / "moonwater-seqio" / "Cargo.toml").is_file())
            self.assertTrue((crates_out / "moonwater-seq-stats" / "src" / "lib.rs").is_file())


class MicrotoolFixtureConformanceTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()

    def test_seq_detect_fixtures_and_empty(self) -> None:
        fx = CRATES_DIR / "seq-detect" / "fixtures"
        cases = [
            ("sample.fa", "expected-sample-fa.json"),
            ("sample.fq", "expected-sample-fq.json"),
            ("sample.fa.gz", "expected-sample-gz.json"),
            ("unknown.txt", "expected-unknown.json"),
        ]
        for input_name, expected_name in cases:
            expected = _load_json(fx / expected_name)
            from_path = moonwater.seq_detect(fx / input_name)
            from_bytes = self.client.seq_detect((fx / input_name).read_bytes())
            self.assertIsInstance(from_path, SeqDetectResult)
            self.assertEqual(from_path, from_bytes)
            self.assertEqual(from_path.to_dict(), expected)

        empty = moonwater.seq_detect(b"")
        self.assertEqual(empty.format, "empty")
        self.assertIsNone(empty.compression)
        self.assertEqual(empty.bytes_inspected, 0)
        self.assertEqual(empty.leading_empty_lines, 0)

    def test_seq_stats_fixtures_and_explicit_none(self) -> None:
        fx = CRATES_DIR / "seq-stats" / "fixtures"

        mixed_expected = _load_json(fx / "expected-mixed-contigs.json")
        mixed_path = moonwater.seq_stats(fx / "mixed-contigs.fa", format="fasta")
        mixed_bytes = self.client.seq_stats(
            (fx / "mixed-contigs.fa").read_bytes(), format="fasta"
        )
        self.assertIsInstance(mixed_path, SeqStatsResult)
        self.assertEqual(mixed_path, mixed_bytes)
        self.assertEqual(mixed_path.to_dict(), mixed_expected)
        self.assertAlmostEqual(mixed_path.mean_length or 0.0, 25 / 4)
        self.assertAlmostEqual(mixed_path.gc_fraction_total or 0.0, 8 / 25)
        self.assertAlmostEqual(mixed_path.gc_fraction_called or 0.0, 8 / 16)

        reads_expected = _load_json(fx / "expected-sample-reads.json")
        reads_res = moonwater.seq_stats(fx / "sample-reads.fq", format="fastq")
        self.assertEqual(reads_res.to_dict(), reads_expected)

        empty_expected = _load_json(fx / "expected-empty.json")
        empty_res = moonwater.seq_stats(fx / "empty.fa", format="fasta")
        self.assertEqual(empty_res.to_dict(), empty_expected)
        self.assertEqual(empty_res.record_count, 0)
        self.assertIsNone(empty_res.min_length)
        self.assertIsNone(empty_res.max_length)
        self.assertIsNone(empty_res.n50)
        self.assertIsNone(empty_res.l50)
        self.assertIsNone(empty_res.mean_length)
        self.assertIsNone(empty_res.gc_fraction_total)
        self.assertIsNone(empty_res.gc_fraction_called)

    def test_seq_qual_fixtures_and_explicit_none(self) -> None:
        fx = CRATES_DIR / "seq-qual" / "fixtures"

        p33_expected = _load_json(fx / "expected-sample-phred33.json")
        p33_path = moonwater.seq_qual(fx / "sample-phred33.fq", encoding="phred33")
        p33_bytes = self.client.seq_qual(
            (fx / "sample-phred33.fq").read_bytes(), encoding="phred33"
        )
        self.assertIsInstance(p33_path, SeqQualResult)
        self.assertEqual(p33_path, p33_bytes)
        self.assertEqual(p33_path.to_dict(), p33_expected)
        self.assertAlmostEqual(p33_path.mean_q or 0.0, 321 / 10)

        p64_expected = _load_json(fx / "expected-sample-phred64.json")
        p64_res = moonwater.seq_qual(fx / "sample-phred64.fq", encoding="phred64")
        self.assertEqual(p64_res.to_dict(), p64_expected)

        empty_expected = _load_json(fx / "expected-empty.json")
        empty_res = moonwater.seq_qual(fx / "empty.fq", encoding="phred33")
        self.assertEqual(empty_res.to_dict(), empty_expected)
        self.assertIsNone(empty_res.min_q)
        self.assertIsNone(empty_res.max_q)
        self.assertIsNone(empty_res.median_q)
        self.assertIsNone(empty_res.mean_q)
        self.assertEqual(empty_res.q_histogram, ())

        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.seq_qual(fx / "invalid-phred64.fq", encoding="phred64")
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx.exception.kind, "invalid_quality_score")
        self.assertEqual(ctx.exception.record, 0)

    def test_seq_filter_fixtures(self) -> None:
        fx = CRATES_DIR / "seq-filter" / "fixtures"

        fa_expected = (fx / "expected-contigs.fa").read_bytes()
        fa_path = moonwater.seq_filter(
            fx / "contigs.fa", format="fasta", min_length=5, max_n_bases=2
        )
        fa_bytes = self.client.seq_filter(
            (fx / "contigs.fa").read_bytes(),
            format="fasta",
            min_length=5,
            max_n_bases=2,
        )
        self.assertEqual(fa_path, fa_expected)
        self.assertEqual(fa_bytes, fa_expected)

        fq_expected = (fx / "expected-reads.fq").read_bytes()
        fq_res = moonwater.seq_filter(
            fx / "reads.fq", format="fastq", min_length=5, max_n_bases=2
        )
        self.assertEqual(fq_res, fq_expected)

    def test_seq_revcomp_fixtures(self) -> None:
        fx = CRATES_DIR / "seq-revcomp" / "fixtures"

        dna_expected = (fx / "expected-dna-iupac.fa").read_bytes()
        self.assertEqual(
            moonwater.seq_revcomp(fx / "dna-iupac.fa", format="fasta", alphabet="dna"),
            dna_expected,
        )
        self.assertEqual(
            self.client.seq_revcomp(
                (fx / "dna-iupac.fa").read_bytes(), format="fasta", alphabet="dna"
            ),
            dna_expected,
        )

        fq_expected = (fx / "expected-reads.fq").read_bytes()
        self.assertEqual(
            moonwater.seq_revcomp(fx / "reads.fq", format="fastq", alphabet="dna"),
            fq_expected,
        )

        rna_expected = (fx / "expected-rna-sample.fa").read_bytes()
        self.assertEqual(
            moonwater.seq_revcomp(fx / "rna-sample.fa", format="fasta", alphabet="rna"),
            rna_expected,
        )

        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.seq_revcomp(
                fx / "invalid-dna-uracil.fa",
                format="fasta",
                alphabet="dna",
                unknown_byte_policy="reject",
            )
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx.exception.kind, "invalid_alphabet_byte")
        self.assertEqual(ctx.exception.record, 0)

    def test_seq_kmer_fixtures(self) -> None:
        fx = CRATES_DIR / "seq-kmer" / "fixtures"

        dna_expected = _load_json(fx / "expected-sample-dna.json")
        dna_path = moonwater.seq_kmer(
            fx / "sample-dna.fa",
            format="fasta",
            alphabet="dna",
            k=3,
            canonical=True,
            ambiguous_base_policy="skip",
            min_count=1,
        )
        dna_bytes = self.client.seq_kmer(
            (fx / "sample-dna.fa").read_bytes(),
            format="fasta",
            alphabet="dna",
            k=3,
            canonical=True,
            ambiguous_base_policy="skip",
            min_count=1,
        )
        self.assertIsInstance(dna_path, SeqKmerResult)
        self.assertEqual(dna_path, dna_bytes)
        self.assertEqual(dna_path.to_dict(), dna_expected)

        rna_expected = _load_json(fx / "expected-sample-rna.json")
        rna_res = moonwater.seq_kmer(
            fx / "sample-rna.fq",
            format="fastq",
            alphabet="rna",
            k=3,
            canonical=False,
            ambiguous_base_policy="skip",
            min_count=1,
        )
        self.assertEqual(rna_res.to_dict(), rna_expected)

        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.seq_kmer(
                fx / "invalid-n-reject.fa",
                format="fasta",
                alphabet="dna",
                k=3,
                ambiguous_base_policy="reject",
            )
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx.exception.kind, "invalid_base")

    def test_bed_merge_fixtures(self) -> None:
        fx = CRATES_DIR / "bed-merge" / "fixtures"

        self.assertEqual(
            moonwater.bed_merge(fx / "unsorted.bed", distance=0),
            (fx / "expected-unsorted-d0.bed").read_bytes(),
        )
        self.assertEqual(
            self.client.bed_merge((fx / "unsorted.bed").read_bytes(), distance=5),
            (fx / "expected-unsorted-d5.bed").read_bytes(),
        )
        self.assertEqual(
            moonwater.bed_merge(fx / "empty.bed", distance=0),
            (fx / "expected-empty.bed").read_bytes(),
        )

        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.bed_merge(fx / "malformed-inverted.bed")
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx.exception.kind, "empty_or_inverted_interval")

    def test_bed_stats_fixtures_and_explicit_none(self) -> None:
        fx = CRATES_DIR / "bed-stats" / "fixtures"

        unsorted_expected = _load_json(fx / "expected-unsorted.json")
        unsorted_path = moonwater.bed_stats(fx / "unsorted.bed")
        unsorted_bytes = self.client.bed_stats((fx / "unsorted.bed").read_bytes())
        self.assertIsInstance(unsorted_path, BedStatsResult)
        self.assertEqual(unsorted_path, unsorted_bytes)
        self.assertEqual(unsorted_path.to_dict(), unsorted_expected)
        self.assertAlmostEqual(unsorted_path.mean_length or 0.0, 83 / 7)
        self.assertAlmostEqual(unsorted_path.mean_merged_length or 0.0, 80 / 5)
        self.assertAlmostEqual(unsorted_path.redundancy_ratio or 0.0, 83 / 80)

        even_expected = _load_json(fx / "expected-even-median.json")
        self.assertEqual(
            moonwater.bed_stats(fx / "even-median.bed").to_dict(),
            even_expected,
        )

        empty_expected = _load_json(fx / "expected-empty.json")
        empty_res = moonwater.bed_stats(fx / "empty.bed")
        self.assertEqual(empty_res.to_dict(), empty_expected)
        self.assertEqual(empty_res.interval_count, 0)
        self.assertEqual(empty_res.chromosomes, ())
        self.assertIsNone(empty_res.min_length)
        self.assertIsNone(empty_res.median_length)
        self.assertIsNone(empty_res.max_length)
        self.assertIsNone(empty_res.mean_length)
        self.assertIsNone(empty_res.mean_merged_length)
        self.assertIsNone(empty_res.redundancy_ratio)

        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.bed_stats(fx / "malformed-empty-interval.bed")
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx.exception.kind, "empty_or_inverted_interval")

    def test_bgzf_compress_fixtures_and_roundtrip(self) -> None:
        fx = CRATES_DIR / "bgzf-compress" / "fixtures"
        fa_in = (fx / "sample.fa").read_bytes()
        fa_expected = (fx / "expected-sample-fa.bgz").read_bytes()
        bed_in = (fx / "sample.bed").read_bytes()
        bed_expected = (fx / "expected-sample-bed.gz").read_bytes()
        empty_expected = (fx / "expected-empty.bgz").read_bytes()

        got_fa = moonwater.bgzf_compress(fx / "sample.fa", format="bgzf", compression_level=6)
        self.assertEqual(got_fa, fa_expected)
        self.assertEqual(moonwater.gzip_decompress(got_fa), fa_in)

        got_bed = self.client.bgzf_compress(bed_in, format="gzip", compression_level=6)
        self.assertEqual(got_bed, bed_expected)
        self.assertEqual(moonwater.gzip_decompress(got_bed), bed_in)

        got_empty = moonwater.bgzf_compress(b"")
        self.assertEqual(got_empty, empty_expected)
        self.assertEqual(moonwater.gzip_decompress(got_empty), b"")

        with self.assertRaises(MoonwaterConfigError) as ctx:
            moonwater.bgzf_compress(fa_in, compression_level=10)
        self.assertEqual(ctx.exception.exit_code, EXIT_CONFIG)

    def test_gzip_decompress_fixtures(self) -> None:
        fx = CRATES_DIR / "gzip-decompress" / "fixtures"

        expected_fa = (fx / "expected-sample.fa").read_bytes()
        self.assertEqual(moonwater.gzip_decompress(fx / "sample.fa.gz"), expected_fa)
        self.assertEqual(
            self.client.gzip_decompress((fx / "sample.fa.gz").read_bytes()),
            expected_fa,
        )

        expected_bed = (fx / "expected-bgzf-multi.bed").read_bytes()
        self.assertEqual(
            moonwater.gzip_decompress(fx / "bgzf-multi.bed.gz"),
            expected_bed,
        )

        for bad_name in (
            "invalid-plain.txt",
            "invalid-corrupt-crc.gz",
            "invalid-truncated.gz",
            "invalid-trailing-garbage.gz",
        ):
            with self.assertRaises(MoonwaterInputError) as ctx:
                moonwater.gzip_decompress(fx / bad_name)
            self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)
            self.assertEqual(ctx.exception.kind, "invalid_gzip")

        with self.assertRaises(MoonwaterInputError) as empty_ctx:
            moonwater.gzip_decompress(b"")
        self.assertEqual(empty_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(empty_ctx.exception.kind, "empty_input")


class RecipeTests(unittest.TestCase):
    def test_all_six_recipes_check_and_run(self) -> None:
        import gzip

        contigs_path = CRATES_DIR / "seq-filter" / "fixtures" / "contigs.fa"
        reads_path = CRATES_DIR / "seq-filter" / "fixtures" / "reads.fq"
        bed_path = CRATES_DIR / "bed-merge" / "fixtures" / "unsorted.bed"
        vcf_path = CRATES_DIR / "vcf-filter" / "fixtures" / "sample.vcf"

        # Confirm every curated recipe in recipes/*.json is covered.
        recipe_files = sorted(p.name for p in RECIPES_DIR.glob("*.json"))
        self.assertEqual(len(recipe_files), 19)

        cases = [
            (
                "filter-and-stats.json",
                "moonwater.filter-and-stats",
                2,
                contigs_path,
                json.loads(
                    '{"baseCounts":{"a":4,"c":5,"g":5,"n":0,"other":0,"t":4,"u":0},'
                    '"calledBases":18,"emptyRecordCount":0,"gcBases":10,"l50":1,'
                    '"maxLength":10,"minLength":8,"n50":10,"recordCount":2,"totalBases":18}'
                ),
            ),
            (
                "filter-revcomp-stats.json",
                "moonwater.filter-revcomp-stats",
                3,
                contigs_path,
                json.loads(
                    '{"baseCounts":{"a":4,"c":5,"g":5,"n":0,"other":0,"t":4,"u":0},'
                    '"calledBases":18,"emptyRecordCount":0,"gcBases":10,"l50":1,'
                    '"maxLength":10,"minLength":8,"n50":10,"recordCount":2,"totalBases":18}'
                ),
            ),
            (
                "filter-and-kmer.json",
                "moonwater.filter-and-kmer",
                2,
                contigs_path,
                json.loads(
                    '{"alphabet":"dna","canonical":true,"distinctKmers":6,"emittedKmers":4,'
                    '"k":4,"kmers":[{"count":2,"kmer":"ACGT"},{"count":2,"kmer":"CGTA"},'
                    '{"count":2,"kmer":"CTAG"},{"count":4,"kmer":"GCTA"}],"minCount":2,'
                    '"recordCount":2,"skippedBases":0,"totalKmers":12}'
                ),
            ),
            (
                "bed-merge-and-stats.json",
                "moonwater.bed-merge-and-stats",
                2,
                bed_path,
                json.loads(
                    '{"chromCount":3,"chromosomes":['
                    '{"chrom":"chr1","intervalCount":2,"mergedBases":25,"mergedIntervalCount":2,"totalBases":25},'
                    '{"chrom":"chr10","intervalCount":1,"mergedBases":10,"mergedIntervalCount":1,"totalBases":10},'
                    '{"chrom":"chr2","intervalCount":2,"mergedBases":45,"mergedIntervalCount":2,"totalBases":45}],'
                    '"intervalCount":5,"maxLength":30,"medianLength":15,"mergedBases":80,'
                    '"mergedIntervalCount":5,"minLength":10,"totalBases":80}'
                ),
            ),
            (
                "vcf-filter-and-stats.json",
                "moonwater.vcf-filter-and-stats",
                2,
                vcf_path,
                json.loads(
                    '{"chromCount":3,"chromosomes":['
                    '{"chrom":"chr1","indelCount":1,"mnpCount":0,"multiallelicCount":0,"otherCount":0,"passCount":3,"recordCount":3,"snpCount":2,"tsCount":2,"tvCount":0},'
                    '{"chrom":"chr10","indelCount":0,"mnpCount":0,"multiallelicCount":0,"otherCount":1,"passCount":1,"recordCount":1,"snpCount":0,"tsCount":0,"tvCount":0},'
                    '{"chrom":"chr2","indelCount":0,"mnpCount":1,"multiallelicCount":0,"otherCount":0,"passCount":1,"recordCount":1,"snpCount":0,"tsCount":0,"tvCount":0}],'
                    '"indelCount":1,"mnpCount":1,"multiallelicCount":0,"otherCount":1,'
                    '"passCount":5,"recordCount":5,"sampleCount":2,"snpCount":2,"tsCount":2,"tvCount":0}'
                ),
            ),
        ]

        for filename, expected_id, expected_steps, fixture, expected_obj in cases:
            recipe_path = RECIPES_DIR / filename
            report = moonwater.check_recipe(recipe_path)
            self.assertTrue(report["ok"])
            self.assertEqual(report["composition"], "compatible")
            self.assertEqual(report["recipe"]["id"], expected_id)
            self.assertEqual(report["scientificValidation"], "not-provided")
            self.assertEqual(len(report["steps"]), expected_steps)

            out_from_path = moonwater.run_recipe(recipe_path, input_path=fixture)
            out_from_bytes = moonwater.run_recipe(
                recipe_path, input_bytes=fixture.read_bytes()
            )
            self.assertEqual(json.loads(out_from_path.decode("utf-8")), expected_obj)
            self.assertEqual(out_from_path, out_from_bytes)

        # 6th curated recipe: ADR-0009 1-to-3 fan-out recipes/fastq-qc-bundle.json
        bundle_recipe = RECIPES_DIR / "fastq-qc-bundle.json"
        bundle_check = moonwater.check_recipe(bundle_recipe)
        self.assertTrue(bundle_check["ok"])
        self.assertEqual(bundle_check["composition"], "compatible")
        self.assertEqual(bundle_check["recipe"]["id"], "moonwater.fastq-qc-bundle")
        self.assertEqual(bundle_check["scientificValidation"], "not-provided")
        self.assertEqual(len(bundle_check["steps"]), 4)
        self.assertEqual(bundle_check.get("topology"), "fanout")

        reads_raw = reads_path.read_bytes()
        bundle_from_path = moonwater.run_recipe(bundle_recipe, input_path=reads_path)
        bundle_from_bytes = moonwater.run_recipe(bundle_recipe, input_bytes=reads_raw)
        self.assertEqual(bundle_from_path, bundle_from_bytes)

        # Verify bundle matches independent filter -> (stats, qual, kmer) runs exactly
        filtered_reads = moonwater.seq_filter(
            reads_raw,
            format="fastq",
            min_length=1,
            max_length=1_000_000_000,
            max_n_bases=1_000_000_000,
            line_width=0,
        )
        expected_bundle = {
            "outputs": {
                "kmer": moonwater.seq_kmer(
                    filtered_reads,
                    format="fastq",
                    alphabet="dna",
                    k=4,
                    canonical=True,
                    ambiguous_base_policy="skip",
                    min_count=2,
                ).to_dict(),
                "qual": moonwater.seq_qual(
                    filtered_reads,
                    encoding="phred33",
                ).to_dict(),
                "stats": moonwater.seq_stats(
                    filtered_reads,
                    format="fastq",
                ).to_dict(),
            },
            "recipe": {"id": "moonwater.fastq-qc-bundle", "version": "1.0.0"},
            "schemaVersion": "1",
        }
        self.assertEqual(json.loads(bundle_from_path.decode("utf-8")), expected_bundle)

        # Opt-in gzip decompression + ADR-0008 provenance receipt on fastq-qc-bundle
        reads_gz = gzip.compress(reads_raw, mtime=0)
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            gz_in = tmp_dir / "reads.fq.gz"
            gz_in.write_bytes(reads_gz)
            bundle_out_path = tmp_dir / "bundle.json"
            bundle_receipt = tmp_dir / "bundle.receipt.json"

            bundle_gz_stdout = moonwater.run_recipe(
                bundle_recipe,
                input_path=gz_in,
                output_path=bundle_out_path,
                receipt_path=bundle_receipt,
                decompress="gzip",
            )
            self.assertEqual(bundle_gz_stdout, b"")
            self.assertEqual(bundle_out_path.read_bytes(), bundle_from_path)

            verified_bundle = moonwater.verify_receipt(
                bundle_receipt,
                recipe_path=bundle_recipe,
                input_path=gz_in,
                output_path=bundle_out_path,
            )
            self.assertTrue(verified_bundle.verified)
            self.assertEqual(verified_bundle.kind, "recipe")
            self.assertEqual(verified_bundle.recipe_id, "moonwater.fastq-qc-bundle")
            self.assertIs(verified_bundle.recipe_match, True)
            self.assertIs(verified_bundle.output_match, True)

        # 7th curated recipe: ADR-0011 multi-port DAG recipes/clinical-panel-vcf-qc.json
        clinical_recipe = RECIPES_DIR / "clinical-panel-vcf-qc.json"
        clinical_check = moonwater.check_recipe(clinical_recipe)
        self.assertTrue(clinical_check["ok"])
        self.assertEqual(clinical_check["composition"], "compatible")
        self.assertEqual(clinical_check["recipe"]["id"], "moonwater.clinical-panel-vcf-qc")
        self.assertEqual(len(clinical_check["steps"]), 4)
        self.assertEqual(clinical_check.get("topology"), "dag")

        clinical_vcf = (
            b"##fileformat=VCFv4.2\n"
            b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            b"chr1\t105\t.\tA\tG\t50\tPASS\t.\n"
            b"chr1\t110\t.\tC\tT\t15\tPASS\t.\n"
            b"chr1\t500\t.\tT\tC\t80\tPASS\t.\n"
            b"chr2\t205\t.\tC\tG\t35\tPASS\t.\n"
        )
        clinical_panel = b"chr2\t200\t220\nchr1\t100\t120\n"
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            vcf_in = tmp_dir / "variants.vcf"
            panel_in = tmp_dir / "panel.bed"
            out_file = tmp_dir / "clinical-stats.json"
            receipt_file = tmp_dir / "clinical-stats.receipt.json"
            vcf_in.write_bytes(clinical_vcf)
            panel_in.write_bytes(clinical_panel)

            clinical_bytes_out = moonwater.run_recipe(
                clinical_recipe,
                input_ports={"variants": clinical_vcf, "panel": clinical_panel},
            )
            clinical_path_stdout = moonwater.run_recipe(
                clinical_recipe,
                input_ports={"variants": vcf_in, "panel": panel_in},
                output_path=out_file,
                receipt_path=receipt_file,
            )
            self.assertEqual(clinical_path_stdout, b"")
            self.assertEqual(out_file.read_bytes(), clinical_bytes_out)
            clinical_parsed = json.loads(clinical_bytes_out.decode("utf-8"))
            self.assertEqual(clinical_parsed["recordCount"], 2)
            self.assertEqual(clinical_parsed["snpCount"], 2)

            verified_clinical = moonwater.verify_receipt(
                receipt_file,
                recipe_path=clinical_recipe,
                input_ports={"variants": vcf_in, "panel": panel_in},
                output_path=out_file,
            )
            self.assertTrue(verified_clinical.verified)
            self.assertEqual(verified_clinical.kind, "recipe")
            self.assertEqual(verified_clinical.recipe_id, "moonwater.clinical-panel-vcf-qc")
            self.assertEqual(set(verified_clinical.inputs.keys()), {"panel", "variants"})
            self.assertIs(verified_clinical.output_match, True)

            # Reject combining input_ports with input_bytes or input_path.
            with self.assertRaises(MoonwaterConfigError):
                moonwater.run_recipe(
                    clinical_recipe,
                    input_bytes=clinical_vcf,
                    input_ports={"variants": clinical_vcf, "panel": clinical_panel},
                )

        # 8th curated recipe: ADR-0011 multi-port DAG recipes/gff-exon-panel-vcf-stats.json
        gff_recipe = RECIPES_DIR / "gff-exon-panel-vcf-stats.json"
        gff_check = moonwater.check_recipe(gff_recipe)
        self.assertTrue(gff_check["ok"])
        self.assertEqual(gff_check["recipe"]["id"], "moonwater.gff-exon-panel-vcf-stats")
        self.assertEqual(len(gff_check["steps"]), 4)
        self.assertEqual(gff_check.get("topology"), "dag")

        gff_bytes = (
            b"##gff-version 3\n"
            b"chr1\tsrc\texon\t101\t120\t.\t+\t.\tID=e1\n"
            b"chr1\tsrc\tCDS\t490\t510\t.\t+\t0\tID=c1\n"
        )
        gff_out = moonwater.run_recipe(
            gff_recipe,
            input_ports={"annotations": gff_bytes, "variants": clinical_vcf},
        )
        gff_parsed = json.loads(gff_out.decode("utf-8"))
        self.assertEqual(gff_parsed["recordCount"], 2)

        # 9th curated recipe: ADR-0011 multi-port DAG recipes/nanopore-methylation-probe-prep.json
        meth_recipe = RECIPES_DIR / "nanopore-methylation-probe-prep.json"
        meth_check = moonwater.check_recipe(meth_recipe)
        self.assertTrue(meth_check["ok"])
        self.assertEqual(meth_check["composition"], "compatible")
        self.assertEqual(
            meth_check["recipe"]["id"], "moonwater.nanopore-methylation-probe-prep"
        )
        self.assertEqual(meth_check["scientificValidation"], "not-provided")
        self.assertEqual(len(meth_check["steps"]), 4)
        self.assertEqual(meth_check.get("topology"), "dag")

        meth_bam = (
            CRATES_DIR / "bam-mod-pileup" / "fixtures" / "sample-mods.bam"
        ).read_bytes()
        meth_probes = (
            b"chr1\t10\t12\tcg000001\n"
            b"chr2\t34\t35\tcg000002\n"
            b"chr2\t2\t4\tcg000003\n"
            b"chr1\t500\t502\tcg_uncovered\n"
        )
        meth_genome = b"chr1\t1000\nchr2\t500\n"
        meth_out = moonwater.run_recipe(
            meth_recipe,
            input_ports={
                "alignments": meth_bam,
                "probes": meth_probes,
                "genome": meth_genome,
            },
        )
        self.assertEqual(
            meth_out.decode("utf-8"),
            "chr1\t0\t37\tcg000001\t1\n"
            "chr2\t9\t60\tcg000002\t0\n"
            "chr2\t0\t29\tcg000003\t1\n",
        )

        # 10th curated recipe: ADR-0011 dual-sink DAG recipes/clinical-panel-bam-vcf-qc.json
        bam_vcf_recipe = RECIPES_DIR / "clinical-panel-bam-vcf-qc.json"
        bam_vcf_check = moonwater.check_recipe(bam_vcf_recipe)
        self.assertTrue(bam_vcf_check["ok"])
        self.assertEqual(bam_vcf_check["composition"], "compatible")
        self.assertEqual(
            bam_vcf_check["recipe"]["id"], "moonwater.clinical-panel-bam-vcf-qc"
        )
        self.assertEqual(bam_vcf_check["scientificValidation"], "not-provided")
        self.assertEqual(len(bam_vcf_check["steps"]), 6)
        self.assertEqual(bam_vcf_check.get("topology"), "dag")

        depth_bam = (
            CRATES_DIR / "bam-depth" / "fixtures" / "sample.bam"
        ).read_bytes()
        panel_bed = (
            b"chr2\t20\t25\tTP53_ex4\n"
            b"chr1\t110\t120\tBRCA1_ex2\n"
            b"chr1\t100\t110\tBRCA1_ex1\n"
            b"chrM\t10\t16\tMT_ND1\n"
        )
        chr1_seq = bytearray(b"A" * 320)
        chr1_seq[104] = ord("A")
        chr1_seq[109] = ord("C")
        chr1_seq[112] = ord("G")
        chr1_seq[114] = ord("G")
        chr1_seq[119] = ord("C")
        chr1_seq[299] = ord("T")
        chr2_seq = bytearray(b"C" * 100)
        chr2_seq[22] = ord("G")
        panel_ref = (
            b">chr1\n"
            + bytes(chr1_seq)
            + b"\n>chr2\n"
            + bytes(chr2_seq)
            + b"\n>chrM\n"
            + (b"T" * 64)
            + b"\n"
        )
        panel_vcf = (
            b"##fileformat=VCFv4.2\n"
            b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            b"chr1\t105\t.\tA\tG\t50\tPASS\t.\n"
            b"chr1\t110\t.\tC\tT\t15\tPASS\t.\n"
            b"chr1\t113\t.\tG\tA,T\t60\tPASS\t.\n"
            b"chr1\t118\t.\tAA\tA\t45\tPASS\t.\n"
            b"chr1\t300\t.\tT\tC\t80\tPASS\t.\n"
            b"chr2\t22\t.\tC\tG\t35\tPASS\t.\n"
            b"chr2\t23\t.\tG\tA\t70\tLowQual\t.\n"
        )
        bam_vcf_out = moonwater.run_recipe(
            bam_vcf_recipe,
            input_ports={
                "alignments": depth_bam,
                "panel": panel_bed,
                "variants": panel_vcf,
                "reference": panel_ref,
            },
        )
        bam_vcf_parsed = json.loads(bam_vcf_out.decode("utf-8"))
        self.assertEqual(
            bam_vcf_parsed["recipe"],
            {"id": "moonwater.clinical-panel-bam-vcf-qc", "version": "1.0.0"},
        )
        self.assertEqual(
            set(bam_vcf_parsed["outputs"].keys()), {"panel_depth", "variant_qc"}
        )
        self.assertEqual(bam_vcf_parsed["outputs"]["panel_depth"]["targetCount"], 3)
        self.assertEqual(bam_vcf_parsed["outputs"]["variant_qc"]["recordCount"], 3)
        self.assertEqual(bam_vcf_parsed["outputs"]["variant_qc"]["snpCount"], 2)
        self.assertEqual(bam_vcf_parsed["outputs"]["variant_qc"]["indelCount"], 1)

        # 11th curated recipe: ADR-0009/0011 3-sink single-pass BAM fan-out DAG
        multimodal_recipe = RECIPES_DIR / "nanopore-multimodal-bam-prep.json"
        multimodal_check = moonwater.check_recipe(multimodal_recipe)
        self.assertTrue(multimodal_check["ok"])
        self.assertEqual(multimodal_check["composition"], "compatible")
        self.assertEqual(
            multimodal_check["recipe"]["id"], "moonwater.nanopore-multimodal-bam-prep"
        )
        self.assertEqual(multimodal_check["scientificValidation"], "not-provided")
        self.assertEqual(len(multimodal_check["steps"]), 5)
        self.assertEqual(multimodal_check.get("topology"), "dag")

        allele_bam = (
            CRATES_DIR / "bam-allele-counts" / "fixtures" / "sample.bam"
        ).read_bytes()
        allele_sites = (
            CRATES_DIR / "bam-allele-counts" / "fixtures" / "sites-with-indels.vcf"
        ).read_bytes()
        multimodal_out = moonwater.run_recipe(
            multimodal_recipe,
            input_ports={
                "alignments": allele_bam,
                "genome": b"chr1\t200000\nchr2\t50000\n",
                "repeats": b"chr1\t100000\t200000\n",
                "sites": allele_sites,
            },
        )
        multimodal_parsed = json.loads(multimodal_out.decode("utf-8"))
        self.assertEqual(
            multimodal_parsed["recipe"],
            {"id": "moonwater.nanopore-multimodal-bam-prep", "version": "1.0.0"},
        )
        self.assertEqual(
            set(multimodal_parsed["outputs"].keys()),
            {"allele_counts", "bam_qc", "binned_depth"},
        )
        self.assertEqual(multimodal_parsed["outputs"]["binned_depth"]["targetCount"], 2)
        self.assertGreater(multimodal_parsed["outputs"]["bam_qc"]["qcPass"]["total"], 0)
        self.assertGreater(
            multimodal_parsed["outputs"]["allele_counts"]["skippedNonSnpCount"], 0
        )

        # 12th curated recipe: Decision 4A chrom-rename -> bed-windows -> bed-intersect -> bed-nuc
        harmonized_recipe = RECIPES_DIR / "harmonized-window-gc-profile.json"
        harmonized_check = moonwater.check_recipe(harmonized_recipe)
        self.assertTrue(harmonized_check["ok"])
        self.assertEqual(harmonized_check["composition"], "compatible")
        self.assertEqual(
            harmonized_check["recipe"]["id"], "moonwater.harmonized-window-gc-profile"
        )
        self.assertEqual(harmonized_check["scientificValidation"], "not-provided")
        self.assertEqual(len(harmonized_check["steps"]), 4)
        self.assertEqual(harmonized_check.get("topology"), "dag")

        harmonized_out = moonwater.run_recipe(
            harmonized_recipe,
            input_ports={
                "genome": b"NC_060925.1\t20\n2\t10\n",
                "aliases": b"NC_060925.1\tchr1\n2\tchr2\n",
                "repeats": b"chr2\t0\t10\n",
                "reference": b">chr1\nACGTacgtNNNNACGTACGT\n>chr2\nGGGGGGGGGG\n",
            },
        )
        self.assertEqual(
            harmonized_out.decode("utf-8"),
            "chr1\t0\t20\t0.400000\t0.400000\t4\t4\t4\t4\t4\t0\t4\t20\n",
        )

        # 13th curated recipe: Nanopore BAM 5mC+5hmC -> bed-slop -> bed-map -> bed-sample -> mlp-infer
        mlp_recipe = RECIPES_DIR / "nanopore-methylation-to-mlp-infer.json"
        mlp_check = moonwater.check_recipe(mlp_recipe)
        self.assertTrue(mlp_check["ok"])
        self.assertEqual(mlp_check["composition"], "compatible")
        self.assertEqual(
            mlp_check["recipe"]["id"], "moonwater.nanopore-methylation-to-mlp-infer"
        )
        self.assertEqual(mlp_check["scientificValidation"], "not-provided")
        self.assertEqual(len(mlp_check["steps"]), 5)
        self.assertEqual(mlp_check.get("topology"), "dag")

        mlp_out = moonwater.run_recipe(
            mlp_recipe,
            input_ports={
                "alignments": CRATES_DIR / "bam-mod-pileup" / "fixtures" / "sample-mods.bam",
                "probes": (
                    b"chr1\t10\t12\tcg000001\n"
                    b"chr2\t34\t35\tcg000002\n"
                    b"chr2\t2\t4\tcg000003\n"
                    b"chr1\t500\t502\tcg_uncovered\n"
                ),
                "genome": b"chr1\t1000\nchr2\t1000\n",
                "model": CRATES_DIR / "mlp-infer" / "fixtures" / "demo-mlp.safetensors",
            },
        )
        mlp_parsed = json.loads(mlp_out.decode("utf-8"))
        self.assertEqual(mlp_parsed["sampleCount"], 1)
        self.assertEqual(mlp_parsed["predictions"][0]["sampleId"], "nanopore_sample_1")
        self.assertEqual(mlp_parsed["predictions"][0]["predictedLabel"], "class_alpha")

        # Opt-in gzip and BGZF decompression on vcf-filter-and-stats recipe
        vcf_raw = vcf_path.read_bytes()
        vcf_recipe = RECIPES_DIR / "vcf-filter-and-stats.json"
        expected_vcf_recipe_out = moonwater.run_recipe(vcf_recipe, input_bytes=vcf_raw)
        self.assertEqual(
            moonwater.run_recipe(
                vcf_recipe,
                input_bytes=gzip.compress(vcf_raw, mtime=0),
                decompress="gzip",
            ),
            expected_vcf_recipe_out,
        )
        self.assertEqual(
            moonwater.run_recipe(
                vcf_recipe,
                input_bytes=_encode_bgzf_stream(vcf_raw, block_size=128),
                decompress="gzip",
            ),
            expected_vcf_recipe_out,
        )

        # Output file path support on run_recipe
        with tempfile.TemporaryDirectory() as tmp:
            out_file = Path(tmp) / "recipe-out.json"
            stdout = moonwater.run_recipe(
                RECIPES_DIR / "filter-and-stats.json",
                input_path=contigs_path,
                output_path=out_file,
            )
            self.assertEqual(stdout, b"")
            self.assertEqual(
                json.loads(out_file.read_text(encoding="utf-8"))["recordCount"],
                2,
            )


class ErrorAndValidationTests(unittest.TestCase):
    def test_io_error_exit_1(self) -> None:
        with self.assertRaises(MoonwaterIoError) as ctx:
            moonwater.run(
                "moonwater.seq-stats",
                {"format": "fasta"},
                input_path="/nonexistent/moonwater-missing-input.fa",
            )
        self.assertEqual(ctx.exception.exit_code, EXIT_IO)
        self.assertEqual(ctx.exception.kind, "io_error")

    def test_input_error_exit_2_preserves_line_and_record(self) -> None:
        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.seq_stats(b"@r1\nACGT\n+\n!!\n", format="fastq")
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx.exception.kind, "length_mismatch")
        self.assertEqual(ctx.exception.line, 4)
        self.assertEqual(ctx.exception.record, 0)

    def test_config_errors_exit_3(self) -> None:
        # Invalid scientific config enum
        with self.assertRaises(MoonwaterConfigError) as ctx:
            moonwater.run("moonwater.seq-stats", {"format": "bam"}, input_bytes=b"")
        self.assertEqual(ctx.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(ctx.exception.kind, "invalid_config")

        # Unknown tool
        with self.assertRaises(MoonwaterConfigError) as ctx2:
            moonwater.describe("moonwater.nonexistent")
        self.assertEqual(ctx2.exception.exit_code, EXIT_CONFIG)

        # lineWidth > 0 rejected on FASTQ
        with self.assertRaises(MoonwaterConfigError) as ctx3:
            moonwater.seq_filter(b"", format="fastq", line_width=60)
        self.assertEqual(ctx3.exception.exit_code, EXIT_CONFIG)

        # k=0 rejected by seq-kmer
        with self.assertRaises(MoonwaterConfigError) as ctx4:
            moonwater.seq_kmer(b"", format="fasta", k=0)
        self.assertEqual(ctx4.exception.exit_code, EXIT_CONFIG)

        # Providing both input_bytes and input_path is rejected
        with self.assertRaises(MoonwaterConfigError) as ctx5:
            moonwater.run(
                "moonwater.seq-detect",
                {},
                input_bytes=b">a\nACGT\n",
                input_path="ignored.fa",
            )
        self.assertEqual(ctx5.exception.exit_code, EXIT_CONFIG)

    def test_limit_errors_exit_4(self) -> None:
        # max_records on bed-stats
        bed_fixture = CRATES_DIR / "bed-stats" / "fixtures" / "unsorted.bed"
        with self.assertRaises(MoonwaterLimitError) as ctx:
            moonwater.bed_stats(bed_fixture, limits=ExecLimits(max_records=2))
        self.assertEqual(ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(ctx.exception.kind, "too_many_records")

        # max_output_bytes on gzip-decompress
        gz_fixture = CRATES_DIR / "gzip-decompress" / "fixtures" / "sample.fa.gz"
        with self.assertRaises(MoonwaterLimitError) as ctx2:
            moonwater.gzip_decompress(gz_fixture, limits=ExecLimits(max_output_bytes=10))
        self.assertEqual(ctx2.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(ctx2.exception.kind, "output_too_large")

        # max_distinct_kmers on seq-kmer
        with self.assertRaises(MoonwaterLimitError) as ctx3:
            moonwater.seq_kmer(
                b">a\nACGTACGT\n",
                format="fasta",
                k=3,
                limits=ExecLimits(max_distinct_kmers=1),
            )
        self.assertEqual(ctx3.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(ctx3.exception.kind, "too_many_distinct_kmers")

        # max_leading_empty_lines on seq-detect
        with self.assertRaises(MoonwaterLimitError) as ctx4:
            moonwater.seq_detect(
                b"\n\n>a\nACGT\n",
                limits=ExecLimits(max_leading_empty_lines=1),
            )
        self.assertEqual(ctx4.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(ctx4.exception.kind, "too_many_leading_empty_lines")

        # max_record_bytes on seq-stats
        with self.assertRaises(MoonwaterLimitError) as ctx5:
            moonwater.seq_stats(
                b">a\nACGTACGTACGT\n",
                format="fasta",
                limits=ExecLimits(max_record_bytes=5),
            )
        self.assertEqual(ctx5.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(ctx5.exception.kind, "record_too_large")

    def test_explicit_parameters_and_input_type_guards(self) -> None:
        # Required explicit format / encoding cannot be omitted
        with self.assertRaises(TypeError):
            moonwater.seq_stats(b">a\nACGT\n")  # type: ignore[call-arg]
        with self.assertRaises(TypeError):
            moonwater.seq_qual(b"@r\nA\n+\nI\n")  # type: ignore[call-arg]

        # Passing str instead of bytes | Path is rejected explicitly
        with self.assertRaises(TypeError):
            moonwater.seq_detect(">a\nACGT\n")  # type: ignore[arg-type]

        # Output file support in low-level run()
        with tempfile.TemporaryDirectory() as tmp:
            out_file = Path(tmp) / "stats.json"
            stdout = moonwater.run(
                "moonwater.seq-stats",
                {"format": "fasta"},
                input_bytes=b">a\nACGT\n",
                output_path=out_file,
            )
            self.assertEqual(stdout, b"")
            self.assertEqual(json.loads(out_file.read_text(encoding="utf-8"))["totalBases"], 4)


def _encode_bgzf_stream(raw_bytes: bytes, block_size: int = 128) -> bytes:
    """Encode deterministic multi-member BGZF blocks with an empty 28-byte EOF block."""
    import struct
    import zlib

    def _block(chunk: bytes) -> bytes:
        comp = zlib.compressobj(6, zlib.DEFLATED, -zlib.MAX_WBITS)
        cdata = comp.compress(chunk) + comp.flush()
        bsize = 18 + len(cdata) + 8 - 1
        header = struct.pack(
            "<BBBBIBBHBBHH",
            0x1F,
            0x8B,
            8,
            4,
            0,
            0,
            255,
            6,
            0x42,
            0x43,
            2,
            bsize,
        )
        trailer = struct.pack("<II", zlib.crc32(chunk) & 0xFFFFFFFF, len(chunk))
        return header + cdata + trailer

    parts = [
        _block(raw_bytes[off : off + block_size])
        for off in range(0, len(raw_bytes), block_size)
    ]
    parts.append(_block(b""))
    return b"".join(parts)


class VcfFilterTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "vcf-filter" / "fixtures"

    def test_vcf_filter_fixtures_path_and_bytes(self) -> None:
        sample_path = self.fx / "sample.vcf"
        sample_bytes = sample_path.read_bytes()

        # PASS pure SNPs (keeps missing QUAL by default)
        expected_snps = (self.fx / "expected-pass-snps.vcf").read_bytes()
        snps_path = moonwater.vcf_filter(sample_path, pass_only=True, variant_type="snp")
        snps_bytes = self.client.vcf_filter(sample_bytes, pass_only=True, variant_type="snp")
        self.assertEqual(snps_path, expected_snps)
        self.assertEqual(snps_bytes, expected_snps)

        # PASS biallelic with exact QUAL >= 30 and dropping missing QUAL
        expected_q30 = (self.fx / "expected-biallelic-q30.vcf").read_bytes()
        q30_path = moonwater.vcf_filter(
            sample_path,
            pass_only=True,
            biallelic_only=True,
            min_qual=30,
            missing_qual_policy="drop",
        )
        q30_bytes = self.client.vcf_filter(
            sample_bytes,
            pass_only=True,
            biallelic_only=True,
            min_qual=30,
            missing_qual_policy="drop",
        )
        self.assertEqual(q30_path, expected_q30)
        self.assertEqual(q30_bytes, expected_q30)

        # Without pass_only, FILTER='.' with QUAL=30.000 is also retained
        q30_all_filter = moonwater.vcf_filter(
            sample_path,
            biallelic_only=True,
            min_qual=30,
            missing_qual_policy="drop",
        )
        self.assertEqual(
            q30_all_filter,
            expected_q30 + b"chr10\t80\trs10\tA\tC\t30.000\t.\tDP=15\tGT\t0/1\t0/0\n",
        )

        # Header-only input preserves validated header verbatim
        expected_hdr = (self.fx / "expected-header-only.vcf").read_bytes()
        self.assertEqual(
            moonwater.vcf_filter(
                self.fx / "header-only.vcf",
                pass_only=True,
                biallelic_only=True,
                variant_type="snp",
                min_qual=30,
                missing_qual_policy="drop",
            ),
            expected_hdr,
        )

    def test_vcf_filter_chrom_exact_and_zero_match(self) -> None:
        sample_path = self.fx / "sample.vcf"
        lines = sample_path.read_text(encoding="utf-8").splitlines(keepends=True)
        header_bytes = "".join(line for line in lines if line.startswith("#")).encode("utf-8")
        chr2_bytes = "".join(
            line for line in lines if line.startswith("#") or line.startswith("chr2\t")
        ).encode("utf-8")

        self.assertEqual(moonwater.vcf_filter(sample_path, chrom="chr2"), chr2_bytes)
        # Zero matching records still emits valid VCF header verbatim
        self.assertEqual(moonwater.vcf_filter(sample_path, chrom="chrUn"), header_bytes)

    def test_vcf_filter_rejects_malformed_and_enforces_limits(self) -> None:
        import gzip

        with self.assertRaises(MoonwaterInputError) as ctx_qual:
            moonwater.vcf_filter(self.fx / "invalid-qual.vcf")
        self.assertEqual(ctx_qual.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx_qual.exception.kind, "invalid_qual")

        with self.assertRaises(MoonwaterInputError) as ctx_hdr:
            moonwater.vcf_filter(self.fx / "invalid-missing-header.vcf")
        self.assertEqual(ctx_hdr.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx_hdr.exception.kind, "missing_header")

        # Never auto-guesses compressed VCF without explicit decompress="gzip"
        gz_vcf = gzip.compress((self.fx / "sample.vcf").read_bytes(), mtime=0)
        with self.assertRaises(MoonwaterInputError) as ctx_gz:
            moonwater.vcf_filter(gz_vcf)
        self.assertEqual(ctx_gz.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx_gz.exception.kind, "compressed_input")

        # Enforces ExecLimits(max_records=...)
        with self.assertRaises(MoonwaterLimitError) as ctx_lim:
            moonwater.vcf_filter(
                self.fx / "sample.vcf",
                limits=ExecLimits(max_records=2),
            )
        self.assertEqual(ctx_lim.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(ctx_lim.exception.kind, "too_many_records")

    def test_vcf_filter_rejects_invalid_config(self) -> None:
        sample_path = self.fx / "sample.vcf"

        with self.assertRaises(MoonwaterConfigError) as ctx_neg:
            moonwater.vcf_filter(sample_path, min_qual=-1)
        self.assertEqual(ctx_neg.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(ctx_neg.exception.kind, "invalid_config")

        with self.assertRaises(MoonwaterConfigError) as ctx_vt:
            moonwater.vcf_filter(
                sample_path,
                variant_type="bogus",  # type: ignore[arg-type]
            )
        self.assertEqual(ctx_vt.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(ctx_vt.exception.kind, "invalid_config")

        with self.assertRaises(MoonwaterConfigError) as ctx_chrom:
            moonwater.vcf_filter(sample_path, chrom="chr 1")
        self.assertEqual(ctx_chrom.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(ctx_chrom.exception.kind, "invalid_config")

    def test_vcf_filter_decompress_gzip_and_bgzf(self) -> None:
        import gzip

        plain_vcf = (self.fx / "sample.vcf").read_bytes()
        expected = (self.fx / "expected-biallelic-q30.vcf").read_bytes()
        gz_vcf = gzip.compress(plain_vcf, mtime=0)
        bgzf_vcf = _encode_bgzf_stream(plain_vcf, block_size=128)

        self.assertEqual(
            moonwater.vcf_filter(
                gz_vcf,
                pass_only=True,
                biallelic_only=True,
                min_qual=30,
                missing_qual_policy="drop",
                decompress="gzip",
            ),
            expected,
        )
        self.assertEqual(
            self.client.vcf_filter(
                bgzf_vcf,
                pass_only=True,
                biallelic_only=True,
                min_qual=30,
                missing_qual_policy="drop",
                decompress="gzip",
            ),
            expected,
        )

        with tempfile.TemporaryDirectory() as tmp:
            gz_path = Path(tmp) / "sample.vcf.gz"
            gz_path.write_bytes(gz_vcf)
            self.assertEqual(
                moonwater.vcf_filter(
                    gz_path,
                    pass_only=True,
                    biallelic_only=True,
                    min_qual=30,
                    missing_qual_policy="drop",
                    decompress="gzip",
                ),
                expected,
            )


class VcfStatsTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "vcf-stats" / "fixtures"

    def test_vcf_stats_sample_fixture_path_and_bytes(self) -> None:
        expected = _load_json(self.fx / "expected-sample.json")
        from_path = moonwater.vcf_stats(self.fx / "sample.vcf")
        from_bytes = self.client.vcf_stats((self.fx / "sample.vcf").read_bytes())

        self.assertIsInstance(from_path, moonwater.VcfStatsResult)
        self.assertEqual(from_path, from_bytes)
        self.assertEqual(from_path.to_dict(), expected)
        self.assertEqual(from_path.sample_count, 3)
        self.assertEqual(from_path.chrom_count, 3)
        self.assertEqual(from_path.record_count, 10)
        self.assertEqual(from_path.pass_count, 7)
        self.assertEqual(from_path.snp_count, 5)
        self.assertEqual(from_path.ts_count, 3)
        self.assertEqual(from_path.tv_count, 2)
        self.assertEqual(from_path.indel_count, 2)
        self.assertEqual(from_path.mnp_count, 1)
        self.assertEqual(from_path.multiallelic_count, 1)
        self.assertEqual(from_path.other_count, 5)
        self.assertAlmostEqual(from_path.ti_tv_ratio or 0.0, 3 / 2)
        self.assertAlmostEqual(from_path.pass_rate or 0.0, 7 / 10)
        self.assertEqual([c.chrom for c in from_path.chromosomes], ["chr1", "chr10", "chr2"])
        self.assertTrue(all(isinstance(c, moonwater.ChromVcfStats) for c in from_path.chromosomes))

    def test_vcf_stats_header_only_preserves_sample_count_and_none_ratios(self) -> None:
        expected = _load_json(self.fx / "expected-header-only.json")
        res = moonwater.vcf_stats(self.fx / "header-only.vcf")
        self.assertIsInstance(res, moonwater.VcfStatsResult)
        self.assertEqual(res.to_dict(), expected)
        self.assertEqual(res.sample_count, 2)
        self.assertEqual(res.chrom_count, 0)
        self.assertEqual(res.record_count, 0)
        self.assertEqual(res.chromosomes, ())
        self.assertIsNone(res.ti_tv_ratio)
        self.assertIsNone(res.pass_rate)

    def test_vcf_stats_rejects_malformed_and_enforces_limits(self) -> None:
        import gzip

        with self.assertRaises(MoonwaterInputError) as ctx_hdr:
            moonwater.vcf_stats(self.fx / "invalid-missing-header.vcf")
        self.assertEqual(ctx_hdr.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx_hdr.exception.kind, "missing_header")

        with self.assertRaises(MoonwaterInputError) as ctx_pos:
            moonwater.vcf_stats(self.fx / "invalid-pos-zero.vcf")
        self.assertEqual(ctx_pos.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx_pos.exception.kind, "invalid_pos")

        with self.assertRaises(MoonwaterInputError) as ctx_empty:
            moonwater.vcf_stats(b"")
        self.assertEqual(ctx_empty.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx_empty.exception.kind, "empty_input")

        # Never auto-guesses compressed VCF without explicit decompress="gzip"
        gz_vcf = gzip.compress((self.fx / "sample.vcf").read_bytes(), mtime=0)
        with self.assertRaises(MoonwaterInputError) as ctx_gz:
            moonwater.vcf_stats(gz_vcf)
        self.assertEqual(ctx_gz.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx_gz.exception.kind, "compressed_input")

        # Enforces ExecLimits(max_records=...)
        with self.assertRaises(MoonwaterLimitError) as ctx_lim:
            moonwater.vcf_stats(
                self.fx / "sample.vcf",
                limits=ExecLimits(max_records=2),
            )
        self.assertEqual(ctx_lim.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(ctx_lim.exception.kind, "too_many_records")


class OptInDecompressBoundaryTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.gz_fx = CRATES_DIR / "gzip-decompress" / "fixtures"
        self.vcf_fx = CRATES_DIR / "vcf-stats" / "fixtures"

    def test_decompress_gzip_single_member_and_bgzf_across_helpers_and_recipes(self) -> None:
        import gzip

        # seq_stats on single-member gzip (Path and bytes)
        plain_fa = (self.gz_fx / "expected-sample.fa").read_bytes()
        expected_seq_stats = moonwater.seq_stats(plain_fa, format="fasta")
        self.assertEqual(
            moonwater.seq_stats(
                self.gz_fx / "sample.fa.gz",
                format="fasta",
                decompress="gzip",
            ),
            expected_seq_stats,
        )
        self.assertEqual(
            self.client.seq_stats(
                (self.gz_fx / "sample.fa.gz").read_bytes(),
                format="fasta",
                decompress="gzip",
            ),
            expected_seq_stats,
        )

        # bed_merge and bed_stats on multi-member BGZF
        plain_bed = (self.gz_fx / "expected-bgzf-multi.bed").read_bytes()
        self.assertEqual(
            moonwater.bed_merge(
                self.gz_fx / "bgzf-multi.bed.gz",
                distance=0,
                decompress="gzip",
            ),
            moonwater.bed_merge(plain_bed, distance=0),
        )
        self.assertEqual(
            moonwater.bed_stats(self.gz_fx / "bgzf-multi.bed.gz", decompress="gzip"),
            moonwater.bed_stats(plain_bed),
        )

        # vcf_stats on both single-member gzip and multi-member BGZF
        plain_vcf = (self.vcf_fx / "sample.vcf").read_bytes()
        expected_vcf = moonwater.vcf_stats(plain_vcf)
        gz_vcf = gzip.compress(plain_vcf, mtime=0)
        bgzf_vcf = _encode_bgzf_stream(plain_vcf, block_size=128)
        self.assertEqual(
            moonwater.vcf_stats(gz_vcf, decompress="gzip"),
            expected_vcf,
        )
        self.assertEqual(
            moonwater.vcf_stats(bgzf_vcf, decompress="gzip"),
            expected_vcf,
        )

        # Low-level run() with decompress="gzip"
        run_out = moonwater.run(
            "moonwater.vcf-stats",
            {},
            input_bytes=bgzf_vcf,
            decompress="gzip",
        )
        self.assertEqual(json.loads(run_out.decode("utf-8")), expected_vcf.to_dict())

        # run_recipe() with single-member gzip FASTA and BGZF BED
        contigs_raw = (CRATES_DIR / "seq-filter" / "fixtures" / "contigs.fa").read_bytes()
        contigs_gz = gzip.compress(contigs_raw, mtime=0)
        self.assertEqual(
            moonwater.run_recipe(
                RECIPES_DIR / "filter-and-stats.json",
                input_bytes=contigs_gz,
                decompress="gzip",
            ),
            moonwater.run_recipe(
                RECIPES_DIR / "filter-and-stats.json",
                input_bytes=contigs_raw,
            ),
        )
        self.assertEqual(
            moonwater.run_recipe(
                RECIPES_DIR / "bed-merge-and-stats.json",
                input_path=self.gz_fx / "bgzf-multi.bed.gz",
                decompress="gzip",
            ),
            moonwater.run_recipe(
                RECIPES_DIR / "bed-merge-and-stats.json",
                input_bytes=plain_bed,
            ),
        )

        # Remaining plain-text wrappers also forward decompress="gzip"
        fq_raw = (CRATES_DIR / "seq-qual" / "fixtures" / "sample-phred33.fq").read_bytes()
        fq_gz = gzip.compress(fq_raw, mtime=0)
        self.assertEqual(
            moonwater.seq_qual(fq_gz, encoding="phred33", decompress="gzip"),
            moonwater.seq_qual(fq_raw, encoding="phred33"),
        )
        self.assertEqual(
            moonwater.seq_filter(
                contigs_gz,
                format="fasta",
                min_length=5,
                max_n_bases=2,
                decompress="gzip",
            ),
            moonwater.seq_filter(
                contigs_raw,
                format="fasta",
                min_length=5,
                max_n_bases=2,
            ),
        )
        self.assertEqual(
            moonwater.seq_revcomp(self.gz_fx / "sample.fa.gz", format="fasta", decompress="gzip"),
            moonwater.seq_revcomp(plain_fa, format="fasta"),
        )
        self.assertEqual(
            moonwater.seq_kmer(self.gz_fx / "sample.fa.gz", format="fasta", k=3, decompress="gzip"),
            moonwater.seq_kmer(plain_fa, format="fasta", k=3),
        )

    def test_decompress_rejects_plain_corrupt_truncated_and_empty(self) -> None:
        # Plain text rejected when decompress="gzip" is explicitly requested
        with self.assertRaises(MoonwaterInputError) as ctx_plain:
            moonwater.seq_stats(b">a\nACGT\n", format="fasta", decompress="gzip")
        self.assertEqual(ctx_plain.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx_plain.exception.kind, "invalid_gzip")

        # Empty input rejected
        with self.assertRaises(MoonwaterInputError) as ctx_empty:
            moonwater.vcf_stats(b"", decompress="gzip")
        self.assertEqual(ctx_empty.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx_empty.exception.kind, "empty_input")

        # Corrupt CRC, truncated stream, trailing garbage all rejected with exit 2
        for bad_name in (
            "invalid-plain.txt",
            "invalid-corrupt-crc.gz",
            "invalid-truncated.gz",
            "invalid-trailing-garbage.gz",
        ):
            with self.assertRaises(MoonwaterInputError) as ctx_bad:
                moonwater.seq_stats(
                    self.gz_fx / bad_name,
                    format="fasta",
                    decompress="gzip",
                )
            self.assertEqual(ctx_bad.exception.exit_code, EXIT_INPUT)
            self.assertEqual(ctx_bad.exception.kind, "invalid_gzip")

    def test_decompress_enforces_max_output_bytes_bomb_limit(self) -> None:
        with self.assertRaises(MoonwaterLimitError) as ctx_tool:
            moonwater.seq_stats(
                self.gz_fx / "sample.fa.gz",
                format="fasta",
                decompress="gzip",
                limits=ExecLimits(max_output_bytes=10),
            )
        self.assertEqual(ctx_tool.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(ctx_tool.exception.kind, "output_too_large")

        with self.assertRaises(MoonwaterLimitError) as ctx_recipe:
            moonwater.run_recipe(
                RECIPES_DIR / "bed-merge-and-stats.json",
                input_path=self.gz_fx / "bgzf-multi.bed.gz",
                decompress="gzip",
                limits=ExecLimits(max_output_bytes=10),
            )
        self.assertEqual(ctx_recipe.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(ctx_recipe.exception.kind, "output_too_large")

    def test_decompress_rejects_invalid_codec_and_self_combination(self) -> None:
        # Unknown codec rejected by CLI with exit 3
        with self.assertRaises(MoonwaterConfigError) as ctx_codec:
            moonwater.seq_stats(
                b"",
                format="fasta",
                decompress="bzip2",  # type: ignore[arg-type]
            )
        self.assertEqual(ctx_codec.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(ctx_codec.exception.kind, "invalid_config")

        with self.assertRaises(MoonwaterConfigError) as ctx_empty_codec:
            moonwater.vcf_stats(
                b"",
                decompress="",  # type: ignore[arg-type]
            )
        self.assertEqual(ctx_empty_codec.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(ctx_empty_codec.exception.kind, "invalid_config")

        # Non-string decompress value rejected cleanly with TypeError
        with self.assertRaises(TypeError):
            moonwater.vcf_stats(
                b"",
                decompress=True,  # type: ignore[arg-type]
            )

        # Combining decompress="gzip" with moonwater.gzip-decompress rejected with exit 3
        with self.assertRaises(MoonwaterConfigError) as ctx_self:
            moonwater.run(
                "moonwater.gzip-decompress",
                {},
                input_path=self.gz_fx / "sample.fa.gz",
                decompress="gzip",
            )
        self.assertEqual(ctx_self.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(ctx_self.exception.kind, "invalid_config")


class DeterministicThreadsTests(unittest.TestCase):
    """ADR-0006 execution-setting parity: --threads N == --threads 1 bit-for-bit."""

    def setUp(self) -> None:
        self.client = Moonwater()

    def test_seq_kmer_threads_4_matches_threads_1_bit_for_bit(self) -> None:
        fx = CRATES_DIR / "seq-kmer" / "fixtures"
        # Build a multi-record FASTA payload large enough to span multiple worker batches.
        base_dna = (fx / "sample-dna.fa").read_bytes()
        multi_dna = b"".join(
            f">rec_{i}\nACGTACGTNNTTGCATGCATGCGTACGTACGTA\n".encode("ascii")
            for i in range(400)
        ) + base_dna

        res_1 = self.client.seq_kmer(
            multi_dna,
            format="fasta",
            alphabet="dna",
            k=5,
            canonical=True,
            ambiguous_base_policy="skip",
            min_count=1,
            limits=ExecLimits(threads=1),
        )
        res_4 = self.client.seq_kmer(
            multi_dna,
            format="fasta",
            alphabet="dna",
            k=5,
            canonical=True,
            ambiguous_base_policy="skip",
            min_count=1,
            limits=ExecLimits(threads=4),
        )
        self.assertEqual(res_4, res_1)
        self.assertEqual(res_4.to_dict(), res_1.to_dict())

        # Also check raw canonical JSON stdout bytes via low-level run().
        cfg = {
            "format": "fasta",
            "alphabet": "dna",
            "k": 5,
            "canonical": True,
            "ambiguousBasePolicy": "skip",
            "minCount": 1,
        }
        raw_1 = self.client.run(
            "moonwater.seq-kmer",
            cfg,
            input_bytes=multi_dna,
            limits=ExecLimits(threads=1),
        )
        raw_4 = self.client.run(
            "moonwater.seq-kmer",
            cfg,
            input_bytes=multi_dna,
            limits=ExecLimits(threads=4),
        )
        self.assertEqual(raw_4, raw_1)

    def test_seq_revcomp_threads_4_matches_threads_1_bit_for_bit(self) -> None:
        fx = CRATES_DIR / "seq-revcomp" / "fixtures"
        base_fa = (fx / "dna-iupac.fa").read_bytes()
        multi_fa = base_fa * 100
        out_fa_1 = self.client.seq_revcomp(
            multi_fa,
            format="fasta",
            alphabet="dna",
            limits=ExecLimits(threads=1),
        )
        out_fa_4 = self.client.seq_revcomp(
            multi_fa,
            format="fasta",
            alphabet="dna",
            limits=ExecLimits(threads=4),
        )
        self.assertEqual(out_fa_4, out_fa_1)

        base_fq = (fx / "reads.fq").read_bytes()
        multi_fq = base_fq * 100
        out_fq_1 = self.client.seq_revcomp(
            multi_fq,
            format="fastq",
            alphabet="dna",
            limits=ExecLimits(threads=1),
        )
        out_fq_4 = self.client.seq_revcomp(
            multi_fq,
            format="fastq",
            alphabet="dna",
            limits=ExecLimits(threads=4),
        )
        self.assertEqual(out_fq_4, out_fq_1)

    def test_run_recipe_filter_revcomp_stats_threads_4_matches_threads_1_bit_for_bit(
        self,
    ) -> None:
        contigs = (CRATES_DIR / "seq-filter" / "fixtures" / "contigs.fa").read_bytes()
        multi_contigs = contigs * 100
        recipe_path = RECIPES_DIR / "filter-revcomp-stats.json"

        out_1 = self.client.run_recipe(
            recipe_path,
            input_bytes=multi_contigs,
            limits=ExecLimits(threads=1),
        )
        out_4 = self.client.run_recipe(
            recipe_path,
            input_bytes=multi_contigs,
            limits=ExecLimits(threads=4),
        )
        self.assertEqual(out_4, out_1)

        # Also verify filter-and-kmer recipe (Layer 1 + Layer 2 seq-kmer).
        kmer_recipe = RECIPES_DIR / "filter-and-kmer.json"
        self.assertEqual(
            self.client.run_recipe(
                kmer_recipe,
                input_bytes=multi_contigs,
                limits=ExecLimits(threads=4),
            ),
            self.client.run_recipe(
                kmer_recipe,
                input_bytes=multi_contigs,
                limits=ExecLimits(threads=1),
            ),
        )

    def test_threads_zero_raises_config_error_exit_3_and_rejects_non_int(self) -> None:
        with self.assertRaises(MoonwaterConfigError) as ctx_kmer:
            self.client.seq_kmer(
                b">a\nACGT\n",
                format="fasta",
                k=3,
                limits=ExecLimits(threads=0),
            )
        self.assertEqual(ctx_kmer.exception.exit_code, EXIT_CONFIG)

        with self.assertRaises(MoonwaterConfigError) as ctx_revcomp:
            self.client.seq_revcomp(
                b">a\nACGT\n",
                format="fasta",
                limits=ExecLimits(threads=0),
            )
        self.assertEqual(ctx_revcomp.exception.exit_code, EXIT_CONFIG)

        with self.assertRaises(MoonwaterConfigError) as ctx_recipe:
            self.client.run_recipe(
                RECIPES_DIR / "filter-revcomp-stats.json",
                input_bytes=b">a\nACGTACGT\n",
                limits=ExecLimits(threads=0),
            )
        self.assertEqual(ctx_recipe.exception.exit_code, EXIT_CONFIG)

        # Consistent ExecLimits type validation (reject bool and str)
        with self.assertRaises(TypeError):
            ExecLimits(threads=True)  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            ExecLimits(threads="4")  # type: ignore[arg-type]


class BedIntersectTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "bed-intersect" / "fixtures"

    def test_bed_intersect_modes_paths_bytes_and_mixed(self) -> None:
        a_path = self.fx / "a.bed"
        b_path = self.fx / "b.bed"
        a_bytes = a_path.read_bytes()
        b_bytes = b_path.read_bytes()

        cases = [
            ("intersect", self.fx / "expected-intersect.bed"),
            ("keep-a", self.fx / "expected-keep-a.bed"),
            ("exclude-a", self.fx / "expected-exclude-a.bed"),
        ]
        for mode, expected_path in cases:
            expected = expected_path.read_bytes()
            self.assertEqual(moonwater.bed_intersect(a_path, b_path, mode=mode), expected)  # type: ignore[arg-type]
            self.assertEqual(self.client.bed_intersect(a_bytes, b_bytes, mode=mode), expected)  # type: ignore[arg-type]
            self.assertEqual(moonwater.bed_intersect(a_bytes, b_path, mode=mode), expected)  # type: ignore[arg-type]
            self.assertEqual(moonwater.bed_intersect(a_path, b_bytes, mode=mode), expected)  # type: ignore[arg-type]

        # Header-only empty BED input emits 0 bytes.
        self.assertEqual(
            moonwater.bed_intersect(self.fx / "empty.bed", b_path, mode="intersect"),
            (self.fx / "expected-empty.bed").read_bytes(),
        )

        # Low-level run_multi accepts str paths and output_path.
        with tempfile.TemporaryDirectory() as tmp:
            out_file = Path(tmp) / "out.bed"
            stdout = moonwater.run_multi(
                "moonwater.bed-intersect",
                {"mode": "intersect"},
                input_ports={"a": str(a_path), "b": str(b_path)},
                output_path=out_file,
            )
            self.assertEqual(stdout, b"")
            self.assertEqual(
                out_file.read_bytes(),
                (self.fx / "expected-intersect.bed").read_bytes(),
            )

    def test_bed_intersect_errors_limits_and_type_guards(self) -> None:
        b_path = self.fx / "b.bed"
        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.bed_intersect(self.fx / "invalid-inverted.bed", b_path)
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx.exception.kind, "empty_or_inverted_interval")

        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.bed_intersect(
                self.fx / "a.bed",
                b_path,
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)

        with self.assertRaises(TypeError):
            moonwater.bed_intersect("chr1\t0\t10\n", b_path)  # type: ignore[arg-type]


class VcfBedIntersectTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "vcf-bed-intersect" / "fixtures"

    def test_vcf_bed_intersect_keep_exclude_and_empty_bed(self) -> None:
        vcf_path = self.fx / "variants.vcf"
        bed_path = self.fx / "panel.bed"
        vcf_bytes = vcf_path.read_bytes()
        bed_bytes = bed_path.read_bytes()

        expected_keep = (self.fx / "expected-keep.vcf").read_bytes()
        self.assertEqual(moonwater.vcf_bed_intersect(vcf_path, bed_path, mode="keep"), expected_keep)
        self.assertEqual(self.client.vcf_bed_intersect(vcf_bytes, bed_bytes, mode="keep"), expected_keep)
        self.assertEqual(moonwater.vcf_bed_intersect(vcf_bytes, bed_path, mode="keep"), expected_keep)
        self.assertEqual(moonwater.vcf_bed_intersect(vcf_path, bed_bytes, mode="keep"), expected_keep)

        expected_exclude = (self.fx / "expected-exclude.vcf").read_bytes()
        self.assertEqual(
            moonwater.vcf_bed_intersect(vcf_path, bed_path, mode="exclude"),
            expected_exclude,
        )

        expected_empty = (self.fx / "expected-empty-keep.vcf").read_bytes()
        self.assertEqual(
            moonwater.vcf_bed_intersect(vcf_path, self.fx / "empty.bed", mode="keep"),
            expected_empty,
        )

    def test_vcf_bed_intersect_chrom_naming_mismatch_and_errors(self) -> None:
        vcf_path = self.fx / "variants.vcf"
        mismatch_bed = self.fx / "mismatch-no-chr.bed"

        # Default policy rejects silent chr1 vs 1 / chrM vs MT mismatch with exit 2.
        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.vcf_bed_intersect(vcf_path, mismatch_bed)
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ctx.exception.kind, "chrom_naming_mismatch")

        # Explicit ignore policy bypasses the guardrail and returns header-only VCF in keep mode.
        ignored = moonwater.vcf_bed_intersect(
            vcf_path,
            mismatch_bed,
            mode="keep",
            chrom_mismatch_policy="ignore",
        )
        self.assertEqual(ignored, (self.fx / "expected-empty-keep.vcf").read_bytes())

        # Malformed VCF POS=0 rejected with exit 2.
        with self.assertRaises(MoonwaterInputError) as pos_ctx:
            moonwater.vcf_bed_intersect(self.fx / "invalid-pos.vcf", self.fx / "panel.bed")
        self.assertEqual(pos_ctx.exception.exit_code, EXIT_INPUT)

        with self.assertRaises(TypeError):
            moonwater.vcf_bed_intersect(str(vcf_path), self.fx / "panel.bed")  # type: ignore[arg-type]


class ProvenanceReceiptTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()

    def test_single_tool_receipt_across_thread_counts_and_output_check(self) -> None:
        fasta = CRATES_DIR / "seq-filter" / "fixtures" / "contigs.fa"
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            receipt_path = tmp_dir / "kmer.receipt.json"
            out_path = tmp_dir / "kmer.out.json"

            self.client.run(
                "moonwater.seq-kmer",
                {
                    "alphabet": "dna",
                    "ambiguousBasePolicy": "skip",
                    "canonical": True,
                    "format": "fasta",
                    "k": 4,
                    "minCount": 1,
                },
                input_path=fasta,
                output_path=out_path,
                receipt_path=receipt_path,
                limits=ExecLimits(threads=1),
            )
            self.assertTrue(receipt_path.is_file())
            receipt_data = json.loads(receipt_path.read_text(encoding="utf-8"))
            self.assertEqual(receipt_data["schemaVersion"], "1")
            self.assertEqual(receipt_data["kind"], "tool")
            self.assertIsNone(receipt_data["decompress"])

            # Verify at --threads 4 without output_path (output_match is None).
            res_no_out = moonwater.verify_receipt(
                receipt_path,
                input_path=fasta,
                limits=ExecLimits(threads=4),
            )
            self.assertIsInstance(res_no_out, moonwater.ReceiptVerificationResult)
            self.assertTrue(res_no_out.verified)
            self.assertTrue(res_no_out.input_match)
            self.assertTrue(res_no_out.recomputed_match)
            self.assertIsNone(res_no_out.output_match)
            self.assertEqual(res_no_out.tool_id, "moonwater.seq-kmer")
            self.assertEqual(res_no_out.tool_version, "1.0.0")
            self.assertIn("sequences", res_no_out.inputs)

            # Verify at --threads 4 with output_path (output_match is True).
            res_with_out = self.client.verify_receipt(
                receipt_path,
                input_bytes=fasta.read_bytes(),
                output_path=out_path,
                limits=ExecLimits(threads=4),
            )
            self.assertTrue(res_with_out.verified)
            self.assertIs(res_with_out.output_match, True)
            self.assertEqual(res_with_out.to_dict()["outputMatch"], True)

    def test_multi_input_receipt_generate_and_verify(self) -> None:
        a_path = CRATES_DIR / "bed-intersect" / "fixtures" / "a.bed"
        b_path = CRATES_DIR / "bed-intersect" / "fixtures" / "b.bed"
        with tempfile.TemporaryDirectory() as tmp:
            receipt_path = Path(tmp) / "bed-intersect.receipt.json"
            out_bytes = moonwater.bed_intersect(
                a_path,
                b_path,
                mode="intersect",
                receipt_path=receipt_path,
            )
            self.assertEqual(
                out_bytes,
                (CRATES_DIR / "bed-intersect" / "fixtures" / "expected-intersect.bed").read_bytes(),
            )

            # Verify with file paths and with in-memory bytes ports.
            verified_paths = moonwater.verify_receipt(
                receipt_path,
                input_ports={"a": a_path, "b": b_path},
            )
            self.assertTrue(verified_paths.verified)
            self.assertEqual(set(verified_paths.inputs.keys()), {"a", "b"})

            verified_bytes = self.client.verify_receipt(
                receipt_path,
                input_ports={"a": a_path.read_bytes(), "b": b_path.read_bytes()},
            )
            self.assertEqual(verified_bytes, verified_paths)

    def test_recipe_and_gzip_receipts_and_tamper_detection(self) -> None:
        contigs = CRATES_DIR / "seq-filter" / "fixtures" / "contigs.fa"
        recipe = RECIPES_DIR / "filter-and-stats.json"
        gz_fasta = CRATES_DIR / "gzip-decompress" / "fixtures" / "sample.fa.gz"

        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)

            # 1. Recipe receipt
            recipe_out = tmp_dir / "recipe-out.json"
            recipe_receipt = tmp_dir / "recipe.receipt.json"
            moonwater.run_recipe(
                recipe,
                input_path=contigs,
                output_path=recipe_out,
                receipt_path=recipe_receipt,
            )
            recipe_verified = moonwater.verify_receipt(
                recipe_receipt,
                recipe_path=recipe,
                input_path=contigs,
                output_path=recipe_out,
            )
            self.assertTrue(recipe_verified.verified)
            self.assertEqual(recipe_verified.kind, "recipe")
            self.assertIs(recipe_verified.recipe_match, True)
            self.assertIs(recipe_verified.output_match, True)
            self.assertEqual(recipe_verified.recipe_id, "moonwater.filter-and-stats")
            self.assertEqual(recipe_verified.to_dict()["recipeMatch"], True)

            # 2. Gzip opt-in receipt binds raw compressed bytes
            gz_receipt = tmp_dir / "gz.receipt.json"
            moonwater.seq_stats(
                gz_fasta,
                format="fasta",
                decompress="gzip",
                receipt_path=gz_receipt,
            )
            gz_raw = json.loads(gz_receipt.read_text(encoding="utf-8"))
            self.assertEqual(gz_raw["decompress"], "gzip")
            self.assertEqual(gz_raw["inputs"]["sequences"]["bytes"], gz_fasta.stat().st_size)

            gz_verified = moonwater.verify_receipt(gz_receipt, input_path=gz_fasta)
            self.assertTrue(gz_verified.verified)

            # 3. Tamper detection: modified output.sha256 in receipt -> exit 2
            tampered_receipt = tmp_dir / "tampered.receipt.json"
            tampered_obj = dict(gz_raw)
            orig_sha = tampered_obj["output"]["sha256"]
            flipped = orig_sha[:-1] + ("0" if orig_sha[-1] != "0" else "1")
            tampered_obj["output"] = {**tampered_obj["output"], "sha256": flipped}
            tampered_receipt.write_text(json.dumps(tampered_obj) + "\n", encoding="utf-8")
            with self.assertRaises(MoonwaterInputError) as tamper_ctx:
                moonwater.verify_receipt(tampered_receipt, input_path=gz_fasta)
            self.assertEqual(tamper_ctx.exception.exit_code, EXIT_INPUT)
            self.assertEqual(tamper_ctx.exception.kind, "receipt_mismatch")

            # 4. Tamper detection: modified output file -> exit 2
            bad_out = tmp_dir / "bad-recipe-out.json"
            bad_out.write_bytes(recipe_out.read_bytes() + b" ")
            with self.assertRaises(MoonwaterInputError) as out_ctx:
                moonwater.verify_receipt(
                    recipe_receipt,
                    recipe_path=recipe,
                    input_path=contigs,
                    output_path=bad_out,
                )
            self.assertEqual(out_ctx.exception.exit_code, EXIT_INPUT)
            self.assertEqual(out_ctx.exception.kind, "receipt_mismatch")

            # 5. Tamper detection: tampered input bytes -> exit 2
            with self.assertRaises(MoonwaterInputError) as in_ctx:
                moonwater.verify_receipt(
                    recipe_receipt,
                    recipe_path=recipe,
                    input_bytes=contigs.read_bytes() + b"\n",
                )
            self.assertEqual(in_ctx.exception.exit_code, EXIT_INPUT)
            self.assertEqual(in_ctx.exception.kind, "receipt_mismatch")

            # 6. Malformed receipt JSON -> exit 2 invalid_receipt
            bad_receipt = tmp_dir / "invalid.receipt.json"
            bad_receipt.write_text("{not valid json", encoding="utf-8")
            with self.assertRaises(MoonwaterInputError) as bad_ctx:
                moonwater.verify_receipt(bad_receipt, input_path=gz_fasta)
            self.assertEqual(bad_ctx.exception.exit_code, EXIT_INPUT)
            self.assertEqual(bad_ctx.exception.kind, "invalid_receipt")

            # 7. Invalid Python invocation combining input_ports and input_path -> exit 3
            with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
                moonwater.verify_receipt(
                    gz_receipt,
                    input_path=gz_fasta,
                    input_ports={"sequences": gz_fasta},
                )
            self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)


class FastqPairCheckTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "fastq-pair-check" / "fixtures"

    def test_sync_mismatch_and_truncated_fixtures(self) -> None:
        sync_r1 = self.fx / "sync-r1.fq"
        sync_r2 = self.fx / "sync-r2.fq"
        expected_sync = _load_json(self.fx / "expected-sync.json")

        from_paths = moonwater.fastq_pair_check(sync_r1, sync_r2)
        from_bytes = self.client.fastq_pair_check(sync_r1.read_bytes(), sync_r2.read_bytes())
        from_mixed_a = moonwater.fastq_pair_check(sync_r1.read_bytes(), sync_r2)
        from_mixed_b = moonwater.fastq_pair_check(sync_r1, sync_r2.read_bytes())

        self.assertIsInstance(from_paths, FastqPairCheckResult)
        self.assertEqual(from_paths, from_bytes)
        self.assertEqual(from_paths, from_mixed_a)
        self.assertEqual(from_paths, from_mixed_b)
        self.assertEqual(from_paths.to_dict(), expected_sync)
        self.assertTrue(from_paths.synchronized)
        self.assertIsNone(from_paths.first_mismatch)
        self.assertEqual(from_paths.matched_pairs, 3)
        self.assertEqual(from_paths.mismatch_count, 0)
        self.assertEqual(from_paths.r1_records, 3)
        self.assertEqual(from_paths.r2_records, 3)
        self.assertEqual(from_paths.r1_bases, 15)
        self.assertEqual(from_paths.r2_bases, 15)

        # Desynchronized R1/R2 report
        expected_mismatch = _load_json(self.fx / "expected-mismatch-report.json")
        mismatch_res = moonwater.fastq_pair_check(
            self.fx / "mismatch-r1.fq",
            self.fx / "mismatch-r2.fq",
            id_matching="illumina",
            mismatch_policy="report",
        )
        self.assertEqual(mismatch_res.to_dict(), expected_mismatch)
        self.assertFalse(mismatch_res.synchronized)
        self.assertIsInstance(mismatch_res.first_mismatch, FastqFirstMismatch)
        assert mismatch_res.first_mismatch is not None
        self.assertEqual(mismatch_res.first_mismatch.kind, "id_mismatch")
        self.assertEqual(mismatch_res.first_mismatch.r1_id, "read_2/1")
        self.assertEqual(mismatch_res.first_mismatch.r2_id, "read_3/2")
        self.assertEqual(mismatch_res.first_mismatch.record, 1)

        # Truncated R2 report (r2_id is explicit None)
        expected_trunc = _load_json(self.fx / "expected-truncated-report.json")
        trunc_res = self.client.fastq_pair_check(
            sync_r1,
            self.fx / "truncated-r2.fq",
            id_matching="illumina",
            mismatch_policy="report",
        )
        self.assertEqual(trunc_res.to_dict(), expected_trunc)
        self.assertFalse(trunc_res.synchronized)
        assert trunc_res.first_mismatch is not None
        self.assertEqual(trunc_res.first_mismatch.kind, "r1_extra_records")
        self.assertEqual(trunc_res.first_mismatch.r1_id, "SRR001.2/1")
        self.assertIsNone(trunc_res.first_mismatch.r2_id)
        self.assertEqual(trunc_res.first_mismatch.record, 1)

    def test_reject_policy_exact_matching_and_errors(self) -> None:
        sync_r1 = self.fx / "sync-r1.fq"
        sync_r2 = self.fx / "sync-r2.fq"

        # mismatch_policy="reject" on desynchronized pair exits 2 (pair_mismatch)
        with self.assertRaises(MoonwaterInputError) as reject_ctx:
            moonwater.fastq_pair_check(
                self.fx / "mismatch-r1.fq",
                self.fx / "mismatch-r2.fq",
                mismatch_policy="reject",
            )
        self.assertEqual(reject_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(reject_ctx.exception.kind, "pair_mismatch")

        # id_matching="exact": Casava 1.8+ record 0 matches, legacy /1 vs /2 records 1 & 2 mismatch
        exact_res = moonwater.fastq_pair_check(
            sync_r1,
            sync_r2,
            id_matching="exact",
            mismatch_policy="report",
        )
        self.assertFalse(exact_res.synchronized)
        self.assertEqual(exact_res.id_matching, "exact")
        self.assertEqual(exact_res.matched_pairs, 1)
        self.assertEqual(exact_res.mismatch_count, 2)
        assert exact_res.first_mismatch is not None
        self.assertEqual(exact_res.first_mismatch.kind, "id_mismatch")
        self.assertEqual(exact_res.first_mismatch.r1_id, "SRR001.2/1")
        self.assertEqual(exact_res.first_mismatch.r2_id, "SRR001.2/2")
        self.assertEqual(exact_res.first_mismatch.record, 1)

        # Malformed FASTQ (invalid-r1.fq) exits 2
        with self.assertRaises(MoonwaterInputError) as invalid_ctx:
            moonwater.fastq_pair_check(self.fx / "invalid-r1.fq", sync_r2)
        self.assertEqual(invalid_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(invalid_ctx.exception.kind, "length_mismatch")

        # ExecLimits(max_records=1) exits 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.fastq_pair_check(
                sync_r1,
                sync_r2,
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.kind, "too_many_records")

        # Passing str instead of bytes | Path is explicitly rejected
        with self.assertRaises(TypeError):
            moonwater.fastq_pair_check(str(sync_r1), sync_r2)  # type: ignore[arg-type]

    def test_receipt_generation_and_verification(self) -> None:
        sync_r1 = self.fx / "sync-r1.fq"
        sync_r2 = self.fx / "sync-r2.fq"

        with tempfile.TemporaryDirectory() as tmp:
            receipt_path = Path(tmp) / "fastq-pair-check.receipt.json"
            res = moonwater.fastq_pair_check(
                sync_r1,
                sync_r2,
                id_matching="illumina",
                mismatch_policy="report",
                receipt_path=receipt_path,
            )
            self.assertTrue(res.synchronized)
            self.assertTrue(receipt_path.is_file())

            verified_paths = moonwater.verify_receipt(
                receipt_path,
                input_ports={"r1": sync_r1, "r2": sync_r2},
            )
            self.assertTrue(verified_paths.verified)
            self.assertTrue(verified_paths.input_match)
            self.assertTrue(verified_paths.recomputed_match)
            self.assertEqual(verified_paths.tool_id, "moonwater.fastq-pair-check")
            self.assertEqual(verified_paths.tool_version, "1.0.0")
            self.assertEqual(set(verified_paths.inputs.keys()), {"r1", "r2"})

            verified_bytes = self.client.verify_receipt(
                receipt_path,
                input_ports={"r1": sync_r1.read_bytes(), "r2": sync_r2.read_bytes()},
            )
            self.assertEqual(verified_bytes, verified_paths)


class ErrorContractV2Tests(unittest.TestCase):
    def test_error_from_process_parses_v2_context_and_preserves_legacy_formatting(self) -> None:
        from moonwater.errors import error_from_process

        # Legacy v1 payload without tool/step/port/hint keeps exact legacy format string.
        legacy = error_from_process(
            EXIT_INPUT,
            b'{"exitCode":2,"kind":"length_mismatch","line":4,"message":"bad len","record":0}\n',
        )
        self.assertIsInstance(legacy, MoonwaterInputError)
        self.assertEqual(str(legacy), "[length_mismatch exit=2 line=4 record=0] bad len")
        self.assertIsNone(legacy.tool)
        self.assertIsNone(legacy.step)
        self.assertIsNone(legacy.port)
        self.assertIsNone(legacy.hint)

        # Full Error Contract v2 payload populates tool, step, port, line, record, hint.
        v2 = error_from_process(
            EXIT_LIMIT,
            json.dumps(
                {
                    "exitCode": 4,
                    "hint": "Increase the relevant --max-* execution limit if this input size is expected.",
                    "kind": "too_many_distinct_kmers",
                    "line": 12,
                    "message": "limit hit",
                    "port": "sequences",
                    "record": 3,
                    "step": "kmer",
                    "tool": "moonwater.seq-kmer",
                }
            ).encode("utf-8"),
        )
        self.assertIsInstance(v2, MoonwaterLimitError)
        self.assertEqual(v2.tool, "moonwater.seq-kmer")
        self.assertEqual(v2.step, "kmer")
        self.assertEqual(v2.port, "sequences")
        self.assertEqual(v2.line, 12)
        self.assertEqual(v2.record, 3)
        self.assertEqual(
            v2.hint,
            "Increase the relevant --max-* execution limit if this input size is expected.",
        )
        self.assertIn("tool=moonwater.seq-kmer", str(v2))
        self.assertIn("step=kmer", str(v2))
        self.assertIn("port=sequences", str(v2))

    def test_live_cli_populates_tool_port_step_hint_and_refined_config_kinds(self) -> None:
        # 1. Multi-input BED port error reports tool, port, line, record.
        with self.assertRaises(MoonwaterInputError) as bed_ctx:
            moonwater.bed_intersect(
                b"chr1\t10\t20\n",
                b"chr1\t0\t5\nchr1\t20\t10\n",
            )
        self.assertEqual(bed_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(bed_ctx.exception.kind, "empty_or_inverted_interval")
        self.assertEqual(bed_ctx.exception.tool, "moonwater.bed-intersect")
        self.assertEqual(bed_ctx.exception.port, "b")
        self.assertEqual(bed_ctx.exception.line, 2)
        self.assertEqual(bed_ctx.exception.record, 1)

        # 2. vcf-bed-intersect chrom_naming_mismatch includes tool + actionable hint.
        vcf_fx = CRATES_DIR / "vcf-bed-intersect" / "fixtures"
        with self.assertRaises(MoonwaterInputError) as mm_ctx:
            moonwater.vcf_bed_intersect(
                vcf_fx / "variants.vcf",
                vcf_fx / "mismatch-no-chr.bed",
            )
        self.assertEqual(mm_ctx.exception.kind, "chrom_naming_mismatch")
        self.assertEqual(mm_ctx.exception.tool, "moonwater.vcf-bed-intersect")
        self.assertIsNotNone(mm_ctx.exception.hint)
        assert mm_ctx.exception.hint is not None
        self.assertIn("chromMismatchPolicy", mm_ctx.exception.hint)

        # 3. Fan-out recipe sink limit error reports step, tool, and limit hint.
        with self.assertRaises(MoonwaterLimitError) as fan_ctx:
            moonwater.run_recipe(
                RECIPES_DIR / "fastq-qc-bundle.json",
                input_bytes=b"@r1\nACGTACGTACGTACGT\n+\nIIIIIIIIIIIIIIII\n",
                limits=ExecLimits(max_distinct_kmers=1),
            )
        self.assertEqual(fan_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(fan_ctx.exception.kind, "too_many_distinct_kmers")
        self.assertEqual(fan_ctx.exception.step, "kmer")
        self.assertEqual(fan_ctx.exception.tool, "moonwater.seq-kmer")
        self.assertEqual(
            fan_ctx.exception.hint,
            "Increase the relevant --max-* execution limit if this input size is expected.",
        )

        # 4. Refined EXIT_CONFIG kinds: unknown_tool, incompatible_recipe, unsupported_topology.
        with self.assertRaises(MoonwaterConfigError) as unk_ctx:
            moonwater.describe("moonwater.nonexistent")
        self.assertEqual(unk_ctx.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(unk_ctx.exception.kind, "unknown_tool")
        self.assertEqual(unk_ctx.exception.tool, "moonwater.nonexistent")
        self.assertEqual(
            unk_ctx.exception.hint,
            "Run `moonwater list --json` to see available microtools.",
        )

        with tempfile.TemporaryDirectory() as tmp:
            bad_ports = Path(tmp) / "bad-ports.json"
            bad_ports.write_text(
                json.dumps(
                    {
                        "ref": {"id": "bad.ports", "version": "1.0.0"},
                        "steps": [
                            {
                                "id": "stats",
                                "tool": {"id": "moonwater.seq-stats", "version": "1.0.0"},
                                "config": {"format": "fasta"},
                            },
                            {
                                "id": "filter",
                                "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"},
                                "config": {
                                    "format": "fasta",
                                    "lineWidth": 0,
                                    "maxLength": 100,
                                    "maxNBases": 0,
                                    "minLength": 0,
                                },
                            },
                        ],
                        "edges": [
                            {
                                "fromStep": "stats",
                                "fromPort": "stats",
                                "toStep": "filter",
                                "toPort": "sequences",
                            }
                        ],
                    }
                ),
                encoding="utf-8",
            )
            with self.assertRaises(MoonwaterConfigError) as inc_ctx:
                moonwater.check_recipe(bad_ports)
            self.assertEqual(inc_ctx.exception.exit_code, EXIT_CONFIG)
            self.assertEqual(inc_ctx.exception.kind, "incompatible_recipe")
            self.assertEqual(inc_ctx.exception.step, "filter")
            self.assertEqual(inc_ctx.exception.tool, "moonwater.seq-filter")
            self.assertEqual(inc_ctx.exception.port, "sequences")

            cycle_recipe = Path(tmp) / "cycle.json"
            cycle_recipe.write_text(
                json.dumps(
                    {
                        "ref": {"id": "bad.cycle", "version": "1.0.0"},
                        "steps": [
                            {
                                "id": "filter",
                                "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"},
                                "config": {
                                    "format": "fasta",
                                    "lineWidth": 0,
                                    "maxLength": 1000,
                                    "maxNBases": 10,
                                    "minLength": 1,
                                },
                            },
                        ],
                        "edges": [
                            {
                                "fromStep": "filter",
                                "fromPort": "filtered",
                                "toStep": "filter",
                                "toPort": "sequences",
                            },
                        ],
                    }
                ),
                encoding="utf-8",
            )
            with self.assertRaises(MoonwaterConfigError) as topo_ctx:
                moonwater.check_recipe(cycle_recipe)
            self.assertEqual(topo_ctx.exception.exit_code, EXIT_CONFIG)
            self.assertEqual(topo_ctx.exception.kind, "unsupported_topology")
            self.assertEqual(topo_ctx.exception.step, "filter")
            self.assertEqual(
                topo_ctx.exception.hint,
                "Recipes must form a valid acyclic DAG (no cycles or self-loops; declare `inputs` for multi-input recipes).",
            )


class RedactTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "redact" / "fixtures"

    def test_redact_all_four_formats_paths_bytes_and_gzip(self) -> None:
        import gzip

        # FASTQ keep qualities
        fq_path = self.fx / "sample.fq"
        expected_fq_keep = (self.fx / "expected-fastq-keep.fq").read_bytes()
        self.assertEqual(
            moonwater.redact(fq_path, format="fastq", seed=42),
            expected_fq_keep,
        )
        self.assertEqual(
            self.client.redact(fq_path.read_bytes(), format="fastq", seed=42),
            expected_fq_keep,
        )

        # FASTQ scramble qualities + opt-in decompress="gzip"
        expected_fq_scramble = (self.fx / "expected-fastq-scramble.fq").read_bytes()
        self.assertEqual(
            moonwater.redact(fq_path, format="fastq", seed=42, qualities="scramble"),
            expected_fq_scramble,
        )
        fq_gz = gzip.compress(fq_path.read_bytes(), mtime=0)
        self.assertEqual(
            moonwater.redact(
                fq_gz,
                format="fastq",
                seed=42,
                qualities="scramble",
                decompress="gzip",
            ),
            expected_fq_scramble,
        )

        # FASTA
        fa_path = self.fx / "sample.fa"
        expected_fa = (self.fx / "expected-fasta.fa").read_bytes()
        self.assertEqual(moonwater.redact(fa_path, format="fasta", seed=42), expected_fa)
        self.assertEqual(
            self.client.redact(fa_path.read_bytes(), format="fasta", seed=42),
            expected_fa,
        )

        # BED pseudonymize + random_offset
        bed_path = self.fx / "sample.bed"
        expected_bed = (self.fx / "expected-bed-pseudonymize.bed").read_bytes()
        self.assertEqual(
            moonwater.redact(
                bed_path,
                format="bed",
                seed=42,
                chrom_policy="pseudonymize",
                coordinate_shift="random_offset",
            ),
            expected_bed,
        )

        # VCF clear INFO + pseudonymize vs preserve_shape + keep chroms
        vcf_path = self.fx / "sample.vcf"
        expected_vcf_clear = (self.fx / "expected-vcf-clear.vcf").read_bytes()
        self.assertEqual(
            moonwater.redact(
                vcf_path,
                format="vcf",
                seed=42,
                chrom_policy="pseudonymize",
                info_policy="clear",
            ),
            expected_vcf_clear,
        )
        expected_vcf_shape = (self.fx / "expected-vcf-shape.vcf").read_bytes()
        self.assertEqual(
            self.client.redact(
                vcf_path.read_bytes(),
                format="vcf",
                seed=42,
                chrom_policy="keep",
                info_policy="preserve_shape",
            ),
            expected_vcf_shape,
        )

    def test_redact_receipt_and_fail_closed_errors(self) -> None:
        import gzip

        vcf_path = self.fx / "sample.vcf"
        with tempfile.TemporaryDirectory() as tmp:
            receipt_path = Path(tmp) / "redact.receipt.json"
            out = moonwater.redact(
                vcf_path,
                format="vcf",
                seed=42,
                chrom_policy="pseudonymize",
                info_policy="clear",
                receipt_path=receipt_path,
            )
            self.assertEqual(out, (self.fx / "expected-vcf-clear.vcf").read_bytes())
            receipt_data = json.loads(receipt_path.read_text(encoding="utf-8"))
            self.assertEqual(receipt_data["moonwaterVersion"], moonwater.__version__)
            verified = moonwater.verify_receipt(receipt_path, input_path=vcf_path)
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.redact")
            self.assertEqual(verified.tool_version, "1.0.0")

        # Truncated FASTQ rejected with ADR-0010 tool and location context
        with self.assertRaises(MoonwaterInputError) as trunc_ctx:
            moonwater.redact(self.fx / "invalid-truncated.fq", format="fastq", seed=42)
        self.assertEqual(trunc_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(trunc_ctx.exception.tool, "moonwater.redact")
        self.assertIsNotNone(trunc_ctx.exception.line)

        # Compressed bytes without decompress="gzip" rejected with hint
        with self.assertRaises(MoonwaterInputError) as comp_ctx:
            moonwater.redact(
                gzip.compress(b"@r1\nACGT\n+\nIIII\n", mtime=0),
                format="fastq",
                seed=42,
            )
        self.assertEqual(comp_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(comp_ctx.exception.kind, "compressed_input")
        self.assertEqual(comp_ctx.exception.tool, "moonwater.redact")
        self.assertIsNotNone(comp_ctx.exception.hint)

        # Invalid format config exits 3 with ADR-0010 tool context
        with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
            moonwater.redact(
                b"@r1\nACGT\n+\nIIII\n",
                format="bam",  # type: ignore[arg-type]
                seed=42,
            )
        self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(cfg_ctx.exception.kind, "invalid_config")
        self.assertEqual(cfg_ctx.exception.tool, "moonwater.redact")

        # ExecLimits(max_records=1) exits 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.redact(
                self.fx / "sample.fq",
                format="fastq",
                seed=42,
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.tool, "moonwater.redact")
        self.assertIsNotNone(lim_ctx.exception.hint)


class SeqTrimTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "seq-trim" / "fixtures"

    def test_seq_trim_fixtures_paths_bytes_gzip_and_threads(self) -> None:
        import gzip

        mott_path = self.fx / "reads-mott-adapter.fq"
        expected_mott = (self.fx / "expected-mott-adapter.fq").read_bytes()

        from_path = moonwater.seq_trim(
            mott_path,
            phred_offset=33,
            adapter_3prime="AGATCGGAAG",
            adapter_min_overlap=5,
            quality_trim_mode="mott",
            quality_threshold=20,
            min_length=6,
        )
        from_bytes = self.client.seq_trim(
            mott_path.read_bytes(),
            phred_offset=33,
            adapter_3prime="AGATCGGAAG",
            adapter_min_overlap=5,
            quality_trim_mode="mott",
            quality_threshold=20,
            min_length=6,
        )
        self.assertEqual(from_path, expected_mott)
        self.assertEqual(from_bytes, expected_mott)

        # Opt-in decompress="gzip"
        mott_gz = gzip.compress(mott_path.read_bytes(), mtime=0)
        self.assertEqual(
            moonwater.seq_trim(
                mott_gz,
                phred_offset=33,
                adapter_3prime="AGATCGGAAG",
                adapter_min_overlap=5,
                quality_trim_mode="mott",
                quality_threshold=20,
                min_length=6,
                decompress="gzip",
            ),
            expected_mott,
        )

        # Fixed crop + 5'/3' tail_threshold fixture
        tail_path = self.fx / "reads-tail-crop.fq"
        expected_tail = (self.fx / "expected-tail-crop.fq").read_bytes()
        self.assertEqual(
            moonwater.seq_trim(
                tail_path,
                phred_offset=33,
                trim_left=2,
                trim_right=1,
                quality_trim_mode="tail_threshold",
                quality_threshold=20,
                trim_5prime_quality=True,
                min_length=4,
            ),
            expected_tail,
        )

        # ADR-0006 deterministic --threads 1 == --threads 4 across multi-batch FASTQ
        multi_fq = mott_path.read_bytes() * 200
        out_1 = moonwater.seq_trim(
            multi_fq,
            phred_offset=33,
            adapter_3prime="AGATCGGAAG",
            quality_trim_mode="mott",
            quality_threshold=20,
            min_length=6,
            threads=1,
        )
        out_4 = moonwater.seq_trim(
            multi_fq,
            phred_offset=33,
            adapter_3prime="AGATCGGAAG",
            quality_trim_mode="mott",
            quality_threshold=20,
            min_length=6,
            threads=4,
        )
        out_4_limits = self.client.seq_trim(
            multi_fq,
            phred_offset=33,
            adapter_3prime="AGATCGGAAG",
            quality_trim_mode="mott",
            quality_threshold=20,
            min_length=6,
            limits=ExecLimits(threads=4),
        )
        self.assertEqual(out_4, out_1)
        self.assertEqual(out_4_limits, out_1)
        self.assertEqual(out_1, expected_mott * 200)

    def test_seq_trim_receipt_across_threads_and_fail_closed_errors(self) -> None:
        mott_path = self.fx / "reads-mott-adapter.fq"
        with tempfile.TemporaryDirectory() as tmp:
            receipt_path = Path(tmp) / "seq-trim.receipt.json"
            out = moonwater.seq_trim(
                mott_path,
                phred_offset=33,
                adapter_3prime="AGATCGGAAG",
                quality_trim_mode="mott",
                quality_threshold=20,
                min_length=6,
                threads=1,
                receipt_path=receipt_path,
            )
            self.assertEqual(out, (self.fx / "expected-mott-adapter.fq").read_bytes())
            verified = moonwater.verify_receipt(
                receipt_path,
                input_path=mott_path,
                limits=ExecLimits(threads=4),
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.seq-trim")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertIn("reads", verified.inputs)

        # Invalid Phred+33 quality byte on second read rejected under phred_offset=64 (fail-closed)
        with self.assertRaises(MoonwaterInputError) as phred_ctx:
            moonwater.seq_trim(self.fx / "invalid-phred64.fq", phred_offset=64)
        self.assertEqual(phred_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(phred_ctx.exception.kind, "invalid_quality_score")
        self.assertEqual(phred_ctx.exception.tool, "moonwater.seq-trim")
        self.assertEqual(phred_ctx.exception.record, 1)

        # trim_5prime_quality=True with mott rejected (exit 3)
        with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
            moonwater.seq_trim(
                mott_path,
                phred_offset=33,
                quality_trim_mode="mott",
                trim_5prime_quality=True,
            )
        self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(cfg_ctx.exception.kind, "invalid_config")
        self.assertEqual(cfg_ctx.exception.tool, "moonwater.seq-trim")

        # threads=0 exits 3; conflicting threads & limits.threads exits 3; bool threads raises TypeError
        with self.assertRaises(MoonwaterConfigError) as t0_ctx:
            moonwater.seq_trim(mott_path, phred_offset=33, threads=0)
        self.assertEqual(t0_ctx.exception.exit_code, EXIT_CONFIG)

        with self.assertRaises(MoonwaterConfigError):
            moonwater.seq_trim(
                mott_path,
                phred_offset=33,
                threads=2,
                limits=ExecLimits(threads=4),
            )

        with self.assertRaises(TypeError):
            moonwater.seq_trim(mott_path, phred_offset=33, threads=True)  # type: ignore[arg-type]

        # ExecLimits(max_records=1) exits 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.seq_trim(
                mott_path,
                phred_offset=33,
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.tool, "moonwater.seq-trim")
        self.assertIsNotNone(lim_ctx.exception.hint)


class BedComplementTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "bed-complement" / "fixtures"

    def test_bed_complement_fixtures_paths_bytes_and_mixed(self) -> None:
        iv_path = self.fx / "intervals.bed"
        genome_path = self.fx / "genome.chrom.sizes"
        iv_bytes = iv_path.read_bytes()
        genome_bytes = genome_path.read_bytes()

        expected_genome = (self.fx / "expected-genome-order.bed").read_bytes()
        self.assertEqual(
            moonwater.bed_complement(iv_path, genome_path, chrom_order="genome"),
            expected_genome,
        )
        self.assertEqual(
            self.client.bed_complement(iv_bytes, genome_bytes, chrom_order="genome"),
            expected_genome,
        )
        self.assertEqual(
            moonwater.bed_complement(iv_bytes, genome_path, chrom_order="genome"),
            expected_genome,
        )
        self.assertEqual(
            moonwater.bed_complement(iv_path, genome_bytes, chrom_order="genome"),
            expected_genome,
        )

        expected_lex = (self.fx / "expected-lexicographic.bed").read_bytes()
        self.assertEqual(
            moonwater.bed_complement(iv_path, genome_path, chrom_order="lexicographic"),
            expected_lex,
        )

        expected_empty = (self.fx / "expected-empty-genome.bed").read_bytes()
        self.assertEqual(
            moonwater.bed_complement(self.fx / "empty.bed", genome_path),
            expected_empty,
        )

    def test_bed_complement_receipt_and_fail_closed_errors(self) -> None:
        iv_path = self.fx / "intervals.bed"
        genome_path = self.fx / "genome.chrom.sizes"

        with tempfile.TemporaryDirectory() as tmp:
            receipt_path = Path(tmp) / "bed-complement.receipt.json"
            out = moonwater.bed_complement(
                iv_path,
                genome_path,
                chrom_order="genome",
                receipt_path=receipt_path,
            )
            self.assertEqual(out, (self.fx / "expected-genome-order.bed").read_bytes())
            verified = moonwater.verify_receipt(
                receipt_path,
                input_ports={"intervals": iv_path, "genome": genome_path},
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bed-complement")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertEqual(set(verified.inputs.keys()), {"intervals", "genome"})

        # Contig naming mismatch rejected fail-closed with ADR-0010 tool/hint
        with self.assertRaises(MoonwaterInputError) as mm_ctx:
            moonwater.bed_complement(self.fx / "mismatch-intervals.bed", genome_path)
        self.assertEqual(mm_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(mm_ctx.exception.kind, "chrom_naming_mismatch")
        self.assertEqual(mm_ctx.exception.tool, "moonwater.bed-complement")
        self.assertIsNotNone(mm_ctx.exception.hint)

        # Out-of-bounds interval end > chrom_size rejected fail-closed with port="intervals"
        with self.assertRaises(MoonwaterInputError) as oob_ctx:
            moonwater.bed_complement(self.fx / "oob-intervals.bed", genome_path)
        self.assertEqual(oob_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(oob_ctx.exception.kind, "coordinate_out_of_bounds")
        self.assertEqual(oob_ctx.exception.tool, "moonwater.bed-complement")
        self.assertEqual(oob_ctx.exception.port, "intervals")
        self.assertIsNotNone(oob_ctx.exception.line)
        self.assertIsNotNone(oob_ctx.exception.record)

        # ExecLimits(max_records=1) exits 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.bed_complement(
                iv_path,
                genome_path,
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.tool, "moonwater.bed-complement")
        self.assertIsNotNone(lim_ctx.exception.hint)

        # Type guard: str rejected in favor of bytes | Path
        with self.assertRaises(TypeError):
            moonwater.bed_complement(str(iv_path), genome_path)  # type: ignore[arg-type]


class BedSlopTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "bed-slop" / "fixtures"

    def test_bed_slop_fixtures_paths_bytes_and_mixed(self) -> None:
        iv_path = self.fx / "intervals.bed"
        genome_path = self.fx / "genome.chrom.sizes"
        iv_bytes = iv_path.read_bytes()
        genome_bytes = genome_path.read_bytes()

        expected_unstranded = (self.fx / "expected-unstranded.bed").read_bytes()
        self.assertEqual(
            moonwater.bed_slop(iv_path, genome_path, left=5, right=10, strand_aware=False),
            expected_unstranded,
        )
        self.assertEqual(
            self.client.bed_slop(iv_bytes, genome_bytes, left=5, right=10, strand_aware=False),
            expected_unstranded,
        )
        self.assertEqual(
            moonwater.bed_slop(iv_bytes, genome_path, left=5, right=10, strand_aware=False),
            expected_unstranded,
        )
        self.assertEqual(
            moonwater.bed_slop(iv_path, genome_bytes, left=5, right=10, strand_aware=False),
            expected_unstranded,
        )

        expected_stranded = (self.fx / "expected-strand-aware.bed").read_bytes()
        self.assertEqual(
            moonwater.bed_slop(iv_path, genome_path, left=5, right=10, strand_aware=True),
            expected_stranded,
        )

        expected_bed3 = (self.fx / "expected-bed3.bed").read_bytes()
        self.assertEqual(
            moonwater.bed_slop(self.fx / "bed3-intervals.bed", genome_path, left=15, right=10),
            expected_bed3,
        )

    def test_bed_slop_receipt_and_fail_closed_errors(self) -> None:
        iv_path = self.fx / "intervals.bed"
        genome_path = self.fx / "genome.chrom.sizes"

        with tempfile.TemporaryDirectory() as tmp:
            receipt_path = Path(tmp) / "bed-slop.receipt.json"
            out = moonwater.bed_slop(
                iv_path,
                genome_path,
                left=5,
                right=10,
                strand_aware=True,
                receipt_path=receipt_path,
            )
            self.assertEqual(out, (self.fx / "expected-strand-aware.bed").read_bytes())
            verified = moonwater.verify_receipt(
                receipt_path,
                input_ports={"intervals": iv_path, "genome": genome_path},
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bed-slop")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertEqual(set(verified.inputs.keys()), {"intervals", "genome"})

        # Invalid '.' strand under strand_aware=True rejected with port="intervals"
        with self.assertRaises(MoonwaterInputError) as strand_ctx:
            moonwater.bed_slop(
                self.fx / "invalid-strand.bed",
                genome_path,
                left=5,
                right=10,
                strand_aware=True,
            )
        self.assertEqual(strand_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(strand_ctx.exception.kind, "invalid_strand")
        self.assertEqual(strand_ctx.exception.tool, "moonwater.bed-slop")
        self.assertEqual(strand_ctx.exception.port, "intervals")
        self.assertIsNotNone(strand_ctx.exception.line)
        self.assertIsNotNone(strand_ctx.exception.record)

        # Contig naming mismatch rejected fail-closed
        with self.assertRaises(MoonwaterInputError) as mm_ctx:
            moonwater.bed_slop(
                self.fx / "mismatch-intervals.bed",
                genome_path,
                left=5,
                right=10,
            )
        self.assertEqual(mm_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(mm_ctx.exception.kind, "chrom_naming_mismatch")
        self.assertEqual(mm_ctx.exception.tool, "moonwater.bed-slop")
        self.assertIsNotNone(mm_ctx.exception.hint)

        # Out-of-bounds interval end > chrom_size rejected fail-closed
        with self.assertRaises(MoonwaterInputError) as oob_ctx:
            moonwater.bed_slop(
                self.fx / "oob-intervals.bed",
                genome_path,
                left=5,
                right=10,
            )
        self.assertEqual(oob_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(oob_ctx.exception.kind, "coordinate_out_of_bounds")
        self.assertEqual(oob_ctx.exception.tool, "moonwater.bed-slop")
        self.assertEqual(oob_ctx.exception.port, "intervals")
        self.assertIsNotNone(oob_ctx.exception.line)
        self.assertIsNotNone(oob_ctx.exception.record)

        # ExecLimits(max_records=1) exits 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.bed_slop(
                iv_path,
                genome_path,
                left=5,
                right=10,
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.tool, "moonwater.bed-slop")
        self.assertIsNotNone(lim_ctx.exception.hint)

        # Type guard: str rejected in favor of bytes | Path
        with self.assertRaises(TypeError):
            moonwater.bed_slop(iv_path, str(genome_path))  # type: ignore[arg-type]


class VcfNormalizeTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "vcf-normalize" / "fixtures"

    def test_vcf_normalize_fixtures_paths_bytes_and_mixed(self) -> None:
        var_path = self.fx / "variants.vcf"
        ref_path = self.fx / "reference.fa"
        var_bytes = var_path.read_bytes()
        ref_bytes = ref_path.read_bytes()
        expected = (self.fx / "expected-normalized.vcf").read_bytes()

        self.assertEqual(moonwater.vcf_normalize(var_path, ref_path), expected)
        self.assertEqual(self.client.vcf_normalize(var_bytes, ref_bytes), expected)
        self.assertEqual(moonwater.vcf_normalize(var_bytes, ref_path), expected)
        self.assertEqual(moonwater.vcf_normalize(var_path, ref_bytes), expected)

        # Idempotency: normalizing normalized output is byte-for-byte identical
        self.assertEqual(moonwater.vcf_normalize(expected, ref_bytes), expected)

        # Explicit ref_mismatch_policy="skip" drops mismatched records cleanly
        expected_skip = (self.fx / "expected-ref-mismatch-skip.vcf").read_bytes()
        self.assertEqual(
            moonwater.vcf_normalize(
                self.fx / "variants-ref-mismatch.vcf",
                ref_path,
                ref_mismatch_policy="skip",
            ),
            expected_skip,
        )

    def test_vcf_normalize_receipt_and_fail_closed_errors(self) -> None:
        var_path = self.fx / "variants.vcf"
        ref_path = self.fx / "reference.fa"

        with tempfile.TemporaryDirectory() as tmp:
            receipt_path = Path(tmp) / "vcf-normalize.receipt.json"
            out = moonwater.vcf_normalize(
                var_path,
                ref_path,
                ref_mismatch_policy="reject",
                chrom_mismatch_policy="reject",
                receipt_path=receipt_path,
            )
            self.assertEqual(out, (self.fx / "expected-normalized.vcf").read_bytes())
            verified = moonwater.verify_receipt(
                receipt_path,
                input_ports={"variants": var_path, "reference": ref_path},
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.vcf-normalize")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertEqual(set(verified.inputs.keys()), {"variants", "reference"})

        # REF mismatch rejected fail-closed with port="variants" and ADR-0010 fields
        with self.assertRaises(MoonwaterInputError) as ref_ctx:
            moonwater.vcf_normalize(self.fx / "variants-ref-mismatch.vcf", ref_path)
        self.assertEqual(ref_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ref_ctx.exception.kind, "ref_mismatch")
        self.assertEqual(ref_ctx.exception.tool, "moonwater.vcf-normalize")
        self.assertEqual(ref_ctx.exception.port, "variants")
        self.assertIsNotNone(ref_ctx.exception.line)
        self.assertIsNotNone(ref_ctx.exception.record)
        self.assertIsNotNone(ref_ctx.exception.hint)

        # Silent chromosome-naming mismatch rejected fail-closed
        with self.assertRaises(MoonwaterInputError) as mm_ctx:
            moonwater.vcf_normalize(self.fx / "variants-chrom-mismatch.vcf", ref_path)
        self.assertEqual(mm_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(mm_ctx.exception.kind, "chrom_naming_mismatch")
        self.assertEqual(mm_ctx.exception.tool, "moonwater.vcf-normalize")
        self.assertIsNotNone(mm_ctx.exception.hint)

        # Coordinate out of reference contig bounds rejected fail-closed
        with self.assertRaises(MoonwaterInputError) as oob_ctx:
            moonwater.vcf_normalize(self.fx / "variants-oob.vcf", ref_path)
        self.assertEqual(oob_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(oob_ctx.exception.kind, "coordinate_out_of_bounds")
        self.assertEqual(oob_ctx.exception.tool, "moonwater.vcf-normalize")
        self.assertEqual(oob_ctx.exception.port, "variants")

        # ExecLimits(max_records=1) exits 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.vcf_normalize(
                var_path,
                ref_path,
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.tool, "moonwater.vcf-normalize")
        self.assertIsNotNone(lim_ctx.exception.hint)

        # Invalid ref_mismatch_policy rejected with exit 3
        with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
            moonwater.vcf_normalize(
                var_path,
                ref_path,
                ref_mismatch_policy="overwrite",  # type: ignore[arg-type]
            )
        self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(cfg_ctx.exception.tool, "moonwater.vcf-normalize")

        # Type guard: str rejected in favor of bytes | Path
        with self.assertRaises(TypeError):
            moonwater.vcf_normalize(str(var_path), ref_path)  # type: ignore[arg-type]


class VcfConcordanceTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "vcf-concordance" / "fixtures"

    def test_vcf_concordance_fixtures_modes_paths_bytes_and_mixed(self) -> None:
        truth_path = self.fx / "truth.vcf"
        query_path = self.fx / "query.vcf"
        truth_bytes = truth_path.read_bytes()
        query_bytes = query_path.read_bytes()

        expected_exact = _load_json(self.fx / "expected-exact-allele.json")
        res = moonwater.vcf_concordance(truth_path, query_path)
        self.assertIsInstance(res, VcfConcordanceResult)
        self.assertEqual(res.to_dict(), expected_exact)
        self.assertEqual(res.match_mode, "exact_allele")
        self.assertEqual(res.true_positives, 5)
        self.assertEqual(res.false_positives, 2)
        self.assertEqual(res.false_negatives, 2)
        self.assertEqual(len(res.by_chrom), 2)
        self.assertIsInstance(res.by_chrom[0], VcfConcordanceChromStat)
        self.assertIsInstance(res.genotype_stats, VcfConcordanceGenotypeStats)
        assert res.genotype_stats is not None
        self.assertEqual(res.genotype_stats.compared, 4)
        self.assertEqual(res.genotype_stats.concordant, 2)
        self.assertEqual(res.genotype_stats.discordant, 2)
        self.assertEqual(res.genotype_stats.missing, 1)
        self.assertEqual(res.genotype_stats.concordance_rate, 0.5)

        # Bytes and mixed Path/bytes equivalence
        self.assertEqual(self.client.vcf_concordance(truth_bytes, query_bytes), res)
        self.assertEqual(moonwater.vcf_concordance(truth_bytes, query_path), res)
        self.assertEqual(moonwater.vcf_concordance(truth_path, query_bytes), res)

        # PASS-only, phase-sensitive, and site_pos modes
        res_pass = moonwater.vcf_concordance(truth_path, query_path, pass_only=True)
        self.assertEqual(res_pass.to_dict(), _load_json(self.fx / "expected-pass-only.json"))

        res_phased = moonwater.vcf_concordance(truth_path, query_path, phase_sensitive=True)
        self.assertEqual(
            res_phased.to_dict(),
            _load_json(self.fx / "expected-phase-sensitive.json"),
        )

        res_site = moonwater.vcf_concordance(truth_path, query_path, match_mode="site_pos")
        self.assertEqual(res_site.to_dict(), _load_json(self.fx / "expected-site-pos.json"))

        # Explicit None preservation on header-only VCFs
        header_only = self.fx / "header-only.vcf"
        res_empty = moonwater.vcf_concordance(header_only, header_only)
        self.assertEqual(res_empty.to_dict(), _load_json(self.fx / "expected-header-only.json"))
        self.assertIsNone(res_empty.precision)
        self.assertIsNone(res_empty.recall)
        self.assertIsNone(res_empty.f1)
        assert res_empty.genotype_stats is not None
        self.assertIsNone(res_empty.genotype_stats.concordance_rate)

        # compare_genotypes=False accepts sites-only VCFs and returns genotype_stats=None
        sites_only = self.fx / "sites-only.vcf"
        res_sites = moonwater.vcf_concordance(
            sites_only,
            sites_only,
            compare_genotypes=False,
        )
        self.assertIsNone(res_sites.genotype_stats)
        self.assertEqual(res_sites.true_positives, res_sites.truth_count)

    def test_vcf_concordance_receipt_and_fail_closed_errors(self) -> None:
        truth_path = self.fx / "truth.vcf"
        query_path = self.fx / "query.vcf"

        with tempfile.TemporaryDirectory() as tmp:
            receipt_path = Path(tmp) / "vcf-concordance.receipt.json"
            res = moonwater.vcf_concordance(
                truth_path,
                query_path,
                match_mode="exact_allele",
                receipt_path=receipt_path,
            )
            self.assertEqual(res.to_dict(), _load_json(self.fx / "expected-exact-allele.json"))
            verified = moonwater.verify_receipt(
                receipt_path,
                input_ports={"truth": truth_path, "query": query_path},
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.vcf-concordance")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertEqual(set(verified.inputs.keys()), {"truth", "query"})

        # Contig naming mismatch rejected fail-closed with ADR-0010 tool/hint
        with self.assertRaises(MoonwaterInputError) as mm_ctx:
            moonwater.vcf_concordance(truth_path, self.fx / "query-chrom-mismatch.vcf")
        self.assertEqual(mm_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(mm_ctx.exception.kind, "chrom_naming_mismatch")
        self.assertEqual(mm_ctx.exception.tool, "moonwater.vcf-concordance")
        self.assertIsNotNone(mm_ctx.exception.hint)

        # Missing sample column when compare_genotypes=True rejected with port="query"
        with self.assertRaises(MoonwaterInputError) as sample_ctx:
            moonwater.vcf_concordance(truth_path, self.fx / "sites-only.vcf")
        self.assertEqual(sample_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(sample_ctx.exception.kind, "missing_sample")
        self.assertEqual(sample_ctx.exception.tool, "moonwater.vcf-concordance")
        self.assertEqual(sample_ctx.exception.port, "query")
        self.assertIsNotNone(sample_ctx.exception.hint)

        # ExecLimits(max_records=1) exits 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.vcf_concordance(
                truth_path,
                query_path,
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.tool, "moonwater.vcf-concordance")
        self.assertIsNotNone(lim_ctx.exception.hint)

        # Type guard: str rejected in favor of bytes | Path
        with self.assertRaises(TypeError):
            moonwater.vcf_concordance(truth_path, str(query_path))  # type: ignore[arg-type]


class GffStatsTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "gff-stats" / "fixtures"

    def test_gff_stats_gff3_gtf_empty_bytes_and_gzip(self) -> None:
        import gzip

        gff3_path = self.fx / "sample.gff3"
        gtf_path = self.fx / "sample.gtf"
        empty_path = self.fx / "empty.gff3"

        expected_gff3 = _load_json(self.fx / "expected-gff3.json")
        res_gff3 = moonwater.gff_stats(gff3_path, format="gff3")
        self.assertIsInstance(res_gff3, GffStatsResult)
        self.assertEqual(res_gff3.to_dict(), expected_gff3)
        self.assertEqual(res_gff3.record_count, 6)
        self.assertEqual(res_gff3.seqid_count, 3)
        self.assertIsInstance(res_gff3.feature_type_counts[0], GffFeatureTypeCount)
        self.assertIsInstance(res_gff3.seqids[0], GffSeqidStat)
        self.assertIsInstance(res_gff3.strand_counts, GffStrandCounts)
        self.assertAlmostEqual(res_gff3.mean_length or 0.0, 891 / 6)

        # Bytes input matches Path input
        self.assertEqual(self.client.gff_stats(gff3_path.read_bytes(), format="gff3"), res_gff3)

        # Explicit opt-in gzip decompression
        gz_bytes = gzip.compress(gff3_path.read_bytes())
        self.assertEqual(
            moonwater.gff_stats(gz_bytes, format="gff3", decompress="gzip"),
            res_gff3,
        )

        # GTF fixture
        res_gtf = moonwater.gff_stats(gtf_path, format="gtf")
        self.assertEqual(res_gtf.to_dict(), _load_json(self.fx / "expected-gtf.json"))

        # Empty / directive-only GFF3 preserves explicit None for min/median/max/mean
        res_empty = moonwater.gff_stats(empty_path, format="gff3")
        self.assertEqual(res_empty.to_dict(), _load_json(self.fx / "expected-empty.json"))
        self.assertIsNone(res_empty.min_length)
        self.assertIsNone(res_empty.median_length)
        self.assertIsNone(res_empty.max_length)
        self.assertIsNone(res_empty.mean_length)

    def test_gff_stats_receipt_and_fail_closed_errors(self) -> None:
        import gzip

        gff3_path = self.fx / "sample.gff3"

        with tempfile.TemporaryDirectory() as tmp:
            receipt_path = Path(tmp) / "gff-stats.receipt.json"
            res = moonwater.gff_stats(gff3_path, format="gff3", receipt_path=receipt_path)
            self.assertEqual(res.to_dict(), _load_json(self.fx / "expected-gff3.json"))
            verified = moonwater.verify_receipt(receipt_path, input_path=gff3_path)
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.gff-stats")
            self.assertEqual(verified.tool_version, "1.0.0")

        # Malformed 0-based start coordinate rejected fail-closed with ADR-0010 tool/line/record
        with self.assertRaises(MoonwaterInputError) as bad_ctx:
            moonwater.gff_stats(self.fx / "malformed-zero-start.gff3", format="gff3")
        self.assertEqual(bad_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(bad_ctx.exception.kind, "invalid_interval")
        self.assertEqual(bad_ctx.exception.tool, "moonwater.gff-stats")
        self.assertEqual(bad_ctx.exception.line, 2)
        self.assertEqual(bad_ctx.exception.record, 0)

        # Compressed input without explicit decompress="gzip" fails closed (exit 2)
        with self.assertRaises(MoonwaterInputError) as gz_ctx:
            moonwater.gff_stats(gzip.compress(gff3_path.read_bytes()), format="gff3")
        self.assertEqual(gz_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(gz_ctx.exception.kind, "compressed_input")
        self.assertEqual(gz_ctx.exception.tool, "moonwater.gff-stats")
        self.assertIsNotNone(gz_ctx.exception.hint)

        # ExecLimits(max_records=1) exits 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.gff_stats(
                gff3_path,
                format="gff3",
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.tool, "moonwater.gff-stats")
        self.assertIsNotNone(lim_ctx.exception.hint)

        # Invalid format rejected with exit 3
        with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
            moonwater.gff_stats(gff3_path, format="gff2")  # type: ignore[arg-type]
        self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(cfg_ctx.exception.tool, "moonwater.gff-stats")


class GffToBedTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "gff-to-bed" / "fixtures"

    def test_gff_to_bed_gff3_gtf_bed3_bed6_bytes_and_gzip(self) -> None:
        import gzip

        gff3_path = self.fx / "sample.gff3"
        gtf_path = self.fx / "sample.gtf"

        expected_gff3_bed6 = (self.fx / "expected-gff3-bed6.bed").read_bytes()
        self.assertEqual(
            moonwater.gff_to_bed(gff3_path, format="gff3"),
            expected_gff3_bed6,
        )
        self.assertEqual(
            self.client.gff_to_bed(gff3_path.read_bytes(), format="gff3"),
            expected_gff3_bed6,
        )

        # Explicit opt-in gzip decompression
        gz_bytes = gzip.compress(gff3_path.read_bytes())
        self.assertEqual(
            moonwater.gff_to_bed(gz_bytes, format="gff3", decompress="gzip"),
            expected_gff3_bed6,
        )

        # GFF3 exons -> BED3
        expected_gff3_bed3 = (self.fx / "expected-gff3-exons-bed3.bed").read_bytes()
        self.assertEqual(
            moonwater.gff_to_bed(
                gff3_path,
                format="gff3",
                feature_type="exon",
                bed_columns=3,
            ),
            expected_gff3_bed3,
        )

        # GTF exons -> BED6 with transcript_id name attribute
        expected_gtf_bed6 = (self.fx / "expected-gtf-exons-bed6.bed").read_bytes()
        self.assertEqual(
            moonwater.gff_to_bed(
                gtf_path,
                format="gtf",
                feature_type="exon",
                bed_columns=6,
                name_attribute="transcript_id",
            ),
            expected_gtf_bed6,
        )

    def test_gff_to_bed_receipt_and_fail_closed_errors(self) -> None:
        import gzip

        gff3_path = self.fx / "sample.gff3"

        with tempfile.TemporaryDirectory() as tmp:
            receipt_path = Path(tmp) / "gff-to-bed.receipt.json"
            out = moonwater.gff_to_bed(
                gff3_path,
                format="gff3",
                feature_type="exon",
                bed_columns=3,
                receipt_path=receipt_path,
            )
            self.assertEqual(out, (self.fx / "expected-gff3-exons-bed3.bed").read_bytes())
            verified = moonwater.verify_receipt(receipt_path, input_path=gff3_path)
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.gff-to-bed")
            self.assertEqual(verified.tool_version, "1.0.0")

        # Malformed inverted coordinates (start > end) rejected fail-closed with ADR-0010 tool/line/record
        with self.assertRaises(MoonwaterInputError) as bad_ctx:
            moonwater.gff_to_bed(self.fx / "malformed-inverted.gff3", format="gff3")
        self.assertEqual(bad_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(bad_ctx.exception.kind, "invalid_interval")
        self.assertEqual(bad_ctx.exception.tool, "moonwater.gff-to-bed")
        self.assertEqual(bad_ctx.exception.line, 2)
        self.assertEqual(bad_ctx.exception.record, 0)

        # Compressed input without decompress="gzip" fails closed
        with self.assertRaises(MoonwaterInputError) as gz_ctx:
            moonwater.gff_to_bed(gzip.compress(gff3_path.read_bytes()), format="gff3")
        self.assertEqual(gz_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(gz_ctx.exception.kind, "compressed_input")
        self.assertEqual(gz_ctx.exception.tool, "moonwater.gff-to-bed")
        self.assertIsNotNone(gz_ctx.exception.hint)

        # Invalid bed_columns (e.g. 4) rejected with exit 3
        with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
            moonwater.gff_to_bed(
                gff3_path,
                format="gff3",
                bed_columns=4,  # type: ignore[arg-type]
            )
        self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(cfg_ctx.exception.tool, "moonwater.gff-to-bed")

        # ExecLimits(max_records=1) exits 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.gff_to_bed(
                gff3_path,
                format="gff3",
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.tool, "moonwater.gff-to-bed")
        self.assertIsNotNone(lim_ctx.exception.hint)


class BamStatsTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "bam-stats" / "fixtures"

    def test_sdk_version_is_1_7_0(self) -> None:
        self.assertEqual(moonwater.__version__, "1.8.0")

    def test_bam_stats_sample_empty_and_no_eof(self) -> None:
        sample_path = self.fx / "sample.bam"
        expected_sample = _load_json(self.fx / "expected-sample.json")

        res_path = moonwater.bam_stats(sample_path)
        res_bytes = self.client.bam_stats(sample_path.read_bytes())
        self.assertIsInstance(res_path, BamStatsResult)
        self.assertEqual(res_path, res_bytes)
        self.assertEqual(res_path.to_dict(), expected_sample)
        self.assertIsInstance(res_path.header, BamHeaderInfo)
        self.assertIsInstance(res_path.qc_pass, BamFlagCounts)
        self.assertIsInstance(res_path.qc_fail, BamFlagCounts)
        self.assertIsInstance(res_path.read_length, BamReadLengthStats)
        self.assertIsInstance(res_path.mapq, BamMapqStats)
        self.assertIsInstance(res_path.cigar_ops, BamCigarOps)
        self.assertEqual(len(res_path.references), 3)
        self.assertIsInstance(res_path.references[0], BamReferenceStat)
        self.assertTrue(res_path.header.bgzf_eof_present)
        self.assertEqual(res_path.header.reference_count, 3)
        self.assertEqual(res_path.header.sort_order, "coordinate")
        self.assertEqual(res_path.qc_pass.total, 12)
        self.assertEqual(res_path.qc_fail.total, 2)
        self.assertEqual(res_path.read_length.min, 4)
        self.assertEqual(res_path.read_length.max, 12)
        self.assertEqual(res_path.read_length.total_bases, 94)
        self.assertEqual(res_path.mapq.mapped_count, 11)
        self.assertEqual(res_path.cigar_ops.m, 74)
        self.assertEqual(res_path.cigar_ops.eq, 2)
        self.assertEqual(res_path.unplaced_unmapped, 2)

        # Header-only empty.bam preserves explicit None for read_length and mapq bounds
        empty_res = moonwater.bam_stats(self.fx / "empty.bam")
        self.assertEqual(empty_res.to_dict(), _load_json(self.fx / "expected-empty.json"))
        self.assertTrue(empty_res.header.bgzf_eof_present)
        self.assertEqual(empty_res.header.reference_count, 2)
        self.assertEqual(empty_res.qc_pass.total, 0)
        self.assertEqual(empty_res.qc_fail.total, 0)
        self.assertIsNone(empty_res.read_length.min)
        self.assertIsNone(empty_res.read_length.max)
        self.assertIsNone(empty_res.mapq.min)
        self.assertIsNone(empty_res.mapq.max)

        # no-eof.bam succeeds when require_bgzf_eof=False and reports bgzf_eof_present=False
        no_eof_res = moonwater.bam_stats(self.fx / "no-eof.bam")
        self.assertEqual(no_eof_res.to_dict(), _load_json(self.fx / "expected-no-eof.json"))
        self.assertFalse(no_eof_res.header.bgzf_eof_present)

    def test_bam_stats_errors_limits_and_receipt(self) -> None:
        sample_path = self.fx / "sample.bam"
        no_eof_path = self.fx / "no-eof.bam"

        # require_bgzf_eof=True fails closed on no-eof.bam with exit 2 (missing_bgzf_eof)
        with self.assertRaises(MoonwaterInputError) as eof_ctx:
            moonwater.bam_stats(no_eof_path, require_bgzf_eof=True)
        self.assertEqual(eof_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(eof_ctx.exception.kind, "missing_bgzf_eof")
        self.assertEqual(eof_ctx.exception.tool, "moonwater.bam-stats")

        # Plain-text SAM and truncated BAM fail closed with exit 2
        with self.assertRaises(MoonwaterInputError) as sam_ctx:
            moonwater.bam_stats(self.fx / "not-a-bam.sam")
        self.assertEqual(sam_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(sam_ctx.exception.kind, "invalid_bam_magic")

        with self.assertRaises(MoonwaterInputError) as trunc_ctx:
            moonwater.bam_stats(self.fx / "truncated.bam")
        self.assertEqual(trunc_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(trunc_ctx.exception.kind, "truncated_bam_record")

        # max_decompressed_bytes=32 fails closed with exit 4 (decompressed_too_large)
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.bam_stats(sample_path, max_decompressed_bytes=32)
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.kind, "decompressed_too_large")
        self.assertEqual(lim_ctx.exception.tool, "moonwater.bam-stats")

        # ExecLimits(max_decompressed_bytes=32) also triggers exit 4
        with self.assertRaises(MoonwaterLimitError) as lim2_ctx:
            moonwater.bam_stats(sample_path, limits=ExecLimits(max_decompressed_bytes=32))
        self.assertEqual(lim2_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim2_ctx.exception.kind, "decompressed_too_large")

        # Conflicting max_decompressed_bytes or bool type rejected cleanly
        with self.assertRaises(MoonwaterConfigError):
            moonwater.bam_stats(
                sample_path,
                max_decompressed_bytes=32,
                limits=ExecLimits(max_decompressed_bytes=64),
            )
        with self.assertRaises(TypeError):
            moonwater.bam_stats(sample_path, max_decompressed_bytes=True)  # type: ignore[arg-type]

        # ADR-0008 receipt round-trip via both `receipt=` and `receipt_path=`
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bam-stats.receipt.json"
            res = moonwater.bam_stats(
                sample_path,
                require_bgzf_eof=True,
                receipt=receipt_file,
            )
            self.assertEqual(res.to_dict(), _load_json(self.fx / "expected-sample.json"))
            verified = moonwater.verify_receipt(receipt_file, input_path=sample_path)
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bam-stats")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertTrue(verified.input_match)
            self.assertTrue(verified.recomputed_match)

            receipt_file2 = Path(tmp) / "bam-stats-alt.receipt.json"
            res2 = self.client.bam_stats(sample_path, receipt_path=receipt_file2)
            self.assertEqual(res2, res)
            verified2 = moonwater.verify_receipt(receipt_file2, input_path=sample_path)
            self.assertTrue(verified2.verified)


class BedMapTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "bed-map" / "fixtures"

    def test_bed_map_operations_paths_bytes_and_mixed(self) -> None:
        targets_path = self.fx / "targets.bed"
        values_path = self.fx / "values.bed"
        targets_bytes = targets_path.read_bytes()
        values_bytes = values_path.read_bytes()

        expected_mean = (self.fx / "expected-mean.bed").read_text(encoding="utf-8")
        out_path = moonwater.bed_map(targets_path, values_path)
        self.assertIsInstance(out_path, str)
        self.assertEqual(out_path, expected_mean)
        self.assertEqual(self.client.bed_map(targets_bytes, values_bytes), expected_mean)
        self.assertEqual(moonwater.bed_map(targets_bytes, values_path), expected_mean)
        self.assertEqual(moonwater.bed_map(targets_path, values_bytes), expected_mean)

        expected_thresh = (
            self.fx / "expected-threshold-call-drop-empty.bed"
        ).read_text(encoding="utf-8")
        self.assertEqual(
            moonwater.bed_map(
                targets_path,
                values_path,
                operation="threshold_call",
                call_threshold="0.5",
                drop_empty=True,
            ),
            expected_thresh,
        )

        expected_count = (self.fx / "expected-count.bed").read_text(encoding="utf-8")
        self.assertEqual(
            moonwater.bed_map(targets_path, values_path, operation="count"),
            expected_count,
        )

        # Empty targets emits empty string while validating values
        self.assertEqual(moonwater.bed_map(self.fx / "empty.bed", values_path), "")

    def test_bed_map_receipt_and_fail_closed_errors(self) -> None:
        targets_path = self.fx / "targets.bed"
        values_path = self.fx / "values.bed"

        # Fail-closed chrom_naming_mismatch
        with self.assertRaises(MoonwaterInputError) as mm_ctx:
            moonwater.bed_map(self.fx / "targets-no-chr.bed", values_path)
        self.assertEqual(mm_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(mm_ctx.exception.kind, "chrom_naming_mismatch")
        self.assertEqual(mm_ctx.exception.tool, "moonwater.bed-map")
        self.assertIsNotNone(mm_ctx.exception.hint)

        # Explicit chrom_mismatch_policy="ignore" succeeds with placeholder
        ignored = moonwater.bed_map(
            self.fx / "targets-no-chr.bed",
            values_path,
            chrom_mismatch_policy="ignore",
            empty_value="NA",
        )
        self.assertIn("\tNA\n", ignored)

        # Malformed numeric value rejected fail-closed with port="values"
        with self.assertRaises(MoonwaterInputError) as num_ctx:
            moonwater.bed_map(targets_path, self.fx / "malformed-value.bed")
        self.assertEqual(num_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(num_ctx.exception.kind, "invalid_numeric_value")
        self.assertEqual(num_ctx.exception.tool, "moonwater.bed-map")
        self.assertEqual(num_ctx.exception.port, "values")

        # ExecLimits(max_records=1) exits 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.bed_map(
                targets_path,
                values_path,
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.tool, "moonwater.bed-map")

        # Type guard: str rejected in favor of bytes | Path
        with self.assertRaises(TypeError):
            moonwater.bed_map(str(targets_path), values_path)  # type: ignore[arg-type]

        # ADR-0008 receipt round-trip via `receipt=` and `receipt_path=`
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bed-map.receipt.json"
            out = moonwater.bed_map(
                targets_path,
                values_path,
                operation="threshold_call",
                call_threshold="0.5",
                drop_empty=True,
                receipt=receipt_file,
            )
            self.assertEqual(
                out,
                (self.fx / "expected-threshold-call-drop-empty.bed").read_text(
                    encoding="utf-8"
                ),
            )
            verified = moonwater.verify_receipt(
                receipt_file,
                input_ports={"targets": targets_path, "values": values_path},
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bed-map")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertEqual(set(verified.inputs.keys()), {"targets", "values"})


class BedSampleTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "bed-sample" / "fixtures"

    def test_bed_sample_modes_paths_bytes_and_gzip(self) -> None:
        import gzip

        probes_path = self.fx / "probes.bed"
        probes_bytes = probes_path.read_bytes()

        expected_input = (self.fx / "expected-input-order.bed").read_text(encoding="utf-8")
        out_path = moonwater.bed_sample(probes_path, sample_size=4, seed=42)
        self.assertIsInstance(out_path, str)
        self.assertEqual(out_path, expected_input)
        self.assertEqual(
            self.client.bed_sample(probes_bytes, sample_size=4, seed=42),
            expected_input,
        )

        # Shuffled order
        expected_shuffled = (self.fx / "expected-shuffled.bed").read_text(encoding="utf-8")
        self.assertEqual(
            moonwater.bed_sample(probes_path, sample_size=4, seed=42, order="shuffled"),
            expected_shuffled,
        )

        # when_fewer="keep_all" when sample_size > N
        expected_keep_all = (self.fx / "expected-keep-all.bed").read_text(encoding="utf-8")
        self.assertEqual(
            moonwater.bed_sample(
                probes_path, sample_size=20, seed=42, when_fewer="keep_all"
            ),
            expected_keep_all,
        )

        # Opt-in decompress="gzip"
        probes_gz = gzip.compress(probes_bytes, mtime=0)
        self.assertEqual(
            moonwater.bed_sample(
                probes_gz, sample_size=4, seed=42, decompress="gzip"
            ),
            expected_input,
        )

        # Empty input with sample_size=0 succeeds with empty string
        self.assertEqual(
            moonwater.bed_sample(self.fx / "empty.bed", sample_size=0, seed=42),
            "",
        )

    def test_bed_sample_receipt_and_fail_closed_errors(self) -> None:
        probes_path = self.fx / "probes.bed"

        # when_fewer="reject" fails closed with insufficient_records (exit 2)
        with self.assertRaises(MoonwaterInputError) as ins_ctx:
            moonwater.bed_sample(
                probes_path, sample_size=20, seed=42, when_fewer="reject"
            )
        self.assertEqual(ins_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(ins_ctx.exception.kind, "insufficient_records")
        self.assertEqual(ins_ctx.exception.tool, "moonwater.bed-sample")

        # Malformed BED fails closed even when sample_size=0
        with self.assertRaises(MoonwaterInputError) as bad_ctx:
            moonwater.bed_sample(self.fx / "malformed.bed", sample_size=0, seed=42)
        self.assertEqual(bad_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(bad_ctx.exception.kind, "empty_or_inverted_interval")
        self.assertEqual(bad_ctx.exception.tool, "moonwater.bed-sample")

        # ExecLimits(max_records=2) exits 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.bed_sample(
                probes_path,
                sample_size=2,
                seed=42,
                limits=ExecLimits(max_records=2),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.tool, "moonwater.bed-sample")

        # ADR-0008 receipt round-trip
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bed-sample.receipt.json"
            out = moonwater.bed_sample(
                probes_path,
                sample_size=4,
                seed=42,
                order="shuffled",
                receipt_path=receipt_file,
            )
            self.assertEqual(
                out,
                (self.fx / "expected-shuffled.bed").read_text(encoding="utf-8"),
            )
            verified = moonwater.verify_receipt(receipt_file, input_path=probes_path)
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bed-sample")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertIn("intervals", verified.inputs)


class BamModPileupTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "bam-mod-pileup" / "fixtures"

    def test_bam_mod_pileup_5mc_5hmc_high_conf_and_no_mods(self) -> None:
        sample_path = self.fx / "sample-mods.bam"
        expected_5mc = (self.fx / "expected-5mc.bed").read_text(encoding="utf-8")

        out_path = moonwater.bam_mod_pileup(sample_path)
        self.assertIsInstance(out_path, str)
        self.assertEqual(out_path, expected_5mc)
        self.assertEqual(
            self.client.bam_mod_pileup(sample_path.read_bytes()),
            expected_5mc,
        )

        # Combined 5mC + 5hmC probabilities
        expected_5mc_5hmc = (self.fx / "expected-5mc-5hmc.bed").read_text(
            encoding="utf-8"
        )
        self.assertEqual(
            moonwater.bam_mod_pileup(sample_path, base="C", mod_codes=("m", "h")),
            expected_5mc_5hmc,
        )

        # High-confidence thresholds
        expected_high = (self.fx / "expected-high-conf.bed").read_text(encoding="utf-8")
        self.assertEqual(
            moonwater.bam_mod_pileup(
                sample_path,
                min_mod_prob_byte=192,
                max_unmod_prob_byte=63,
            ),
            expected_high,
        )

        # Valid BAM without MM/ML tags emits empty string cleanly
        self.assertEqual(moonwater.bam_mod_pileup(self.fx / "no-mods.bam"), "")

    def test_bam_mod_pileup_errors_limits_and_receipt(self) -> None:
        sample_path = self.fx / "sample-mods.bam"

        # Malformed MM/ML tag fails closed with invalid_mod_tag (exit 2)
        with self.assertRaises(MoonwaterInputError) as mod_ctx:
            moonwater.bam_mod_pileup(self.fx / "bad-mm.bam")
        self.assertEqual(mod_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(mod_ctx.exception.kind, "invalid_mod_tag")
        self.assertEqual(mod_ctx.exception.tool, "moonwater.bam-mod-pileup")

        # Plain-text SAM fails closed with invalid_bam_magic (exit 2)
        with self.assertRaises(MoonwaterInputError) as sam_ctx:
            moonwater.bam_mod_pileup(self.fx / "not-a-bam.sam")
        self.assertEqual(sam_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(sam_ctx.exception.kind, "invalid_bam_magic")

        # max_decompressed_bytes=32 fails closed with decompressed_too_large (exit 4)
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.bam_mod_pileup(sample_path, max_decompressed_bytes=32)
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.kind, "decompressed_too_large")
        self.assertEqual(lim_ctx.exception.tool, "moonwater.bam-mod-pileup")

        # Raw str for mod_codes rejected with TypeError
        with self.assertRaises(TypeError):
            moonwater.bam_mod_pileup(sample_path, mod_codes="mh")

        # Invalid thresholds (max_unmod_prob_byte >= min_mod_prob_byte) exit 3
        with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
            moonwater.bam_mod_pileup(
                sample_path, min_mod_prob_byte=100, max_unmod_prob_byte=100
            )
        self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(cfg_ctx.exception.kind, "invalid_config")

        # ADR-0008 receipt round-trip
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bam-mod-pileup.receipt.json"
            out = moonwater.bam_mod_pileup(
                sample_path,
                mod_codes=("m", "h"),
                receipt=receipt_file,
            )
            self.assertEqual(
                out,
                (self.fx / "expected-5mc-5hmc.bed").read_text(encoding="utf-8"),
            )
            verified = moonwater.verify_receipt(receipt_file, input_path=sample_path)
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bam-mod-pileup")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertIn("alignments", verified.inputs)


class BamDepthTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "bam-depth" / "fixtures"

    def test_bam_depth_default_deletions_empty_and_mixed_inputs(self) -> None:
        bam_path = self.fx / "sample.bam"
        targets_path = self.fx / "targets.bed"
        bam_bytes = bam_path.read_bytes()
        targets_bytes = targets_path.read_bytes()

        expected_default = _load_json(self.fx / "expected-default.json")
        res = moonwater.bam_depth(bam_path, targets_path)
        self.assertIsInstance(res, BamDepthResult)
        self.assertEqual(res.to_dict(), expected_default)
        self.assertTrue(res.bgzf_eof_present)
        self.assertEqual(res.target_count, 5)
        self.assertEqual(res.total_target_bases, 41)
        self.assertEqual(res.total_base_depth, 114)
        self.assertEqual(res.mean_depth, "2.780488")
        self.assertEqual(len(res.thresholds), 4)
        self.assertIsInstance(res.thresholds[0], BamDepthThreshold)
        self.assertEqual(res.thresholds[0].depth, 1)
        self.assertEqual(res.thresholds[0].bases_at_least, 31)
        self.assertEqual(res.thresholds[0].fraction_at_least, "0.756098")
        self.assertEqual(len(res.targets), 5)
        self.assertIsInstance(res.targets[0], BamDepthTarget)
        self.assertEqual(res.targets[0].name, "BRCA1_ex1")
        self.assertIsNone(res.targets[3].name)
        self.assertEqual(res.targets[2].bases_at_least["10"], 5)

        # Bytes and mixed Path/bytes equivalence
        self.assertEqual(self.client.bam_depth(bam_bytes, targets_bytes), res)
        self.assertEqual(moonwater.bam_depth(bam_bytes, targets_path), res)
        self.assertEqual(moonwater.bam_depth(bam_path, targets_bytes), res)

        # count_deletions=True matches golden
        res_del = moonwater.bam_depth(bam_path, targets_path, count_deletions=True)
        self.assertEqual(
            res_del.to_dict(),
            _load_json(self.fx / "expected-with-deletions.json"),
        )

        # Empty BED preserves explicit None for mean_depth and fraction_at_least
        res_empty = moonwater.bam_depth(bam_path, self.fx / "empty.bed")
        self.assertEqual(
            res_empty.to_dict(),
            _load_json(self.fx / "expected-empty.json"),
        )
        self.assertIsNone(res_empty.mean_depth)
        self.assertEqual(res_empty.target_count, 0)
        self.assertEqual(res_empty.targets, ())
        for thr in res_empty.thresholds:
            self.assertIsNone(thr.fraction_at_least)

    def test_bam_depth_errors_limits_and_receipt(self) -> None:
        bam_path = self.fx / "sample.bam"
        targets_path = self.fx / "targets.bed"

        # Fail-closed chrom_naming_mismatch
        with self.assertRaises(MoonwaterInputError) as mm_ctx:
            moonwater.bam_depth(bam_path, self.fx / "targets-no-chr.bed")
        self.assertEqual(mm_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(mm_ctx.exception.kind, "chrom_naming_mismatch")
        self.assertEqual(mm_ctx.exception.tool, "moonwater.bam-depth")
        self.assertIsNotNone(mm_ctx.exception.hint)

        # Explicit chrom_mismatch_policy="ignore" succeeds with zero depth
        res_ignored = moonwater.bam_depth(
            bam_path,
            self.fx / "targets-no-chr.bed",
            chrom_mismatch_policy="ignore",
        )
        self.assertEqual(res_ignored.total_base_depth, 0)

        # max_decompressed_bytes=32 fails closed with decompressed_too_large (exit 4)
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.bam_depth(bam_path, targets_path, max_decompressed_bytes=32)
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.kind, "decompressed_too_large")
        self.assertEqual(lim_ctx.exception.tool, "moonwater.bam-depth")

        # Invalid depth_thresholds (unsorted) exits 3
        with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
            moonwater.bam_depth(bam_path, targets_path, depth_thresholds=(20, 10))
        self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(cfg_ctx.exception.kind, "invalid_config")

        # Type guard: str rejected for alignments/targets
        with self.assertRaises(TypeError):
            moonwater.bam_depth(str(bam_path), targets_path)  # type: ignore[arg-type]

        # ADR-0008 receipt round-trip
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bam-depth.receipt.json"
            res = moonwater.bam_depth(
                bam_path,
                targets_path,
                count_deletions=True,
                receipt_path=receipt_file,
            )
            self.assertEqual(
                res.to_dict(),
                _load_json(self.fx / "expected-with-deletions.json"),
            )
            verified = moonwater.verify_receipt(
                receipt_file,
                input_ports={"alignments": bam_path, "targets": targets_path},
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bam-depth")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertEqual(set(verified.inputs.keys()), {"alignments", "targets"})


class BedWindowsTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "bed-windows" / "fixtures"

    def test_bed_windows_tiling_sliding_min_window_named_gzip_and_output_path(self) -> None:
        import gzip

        genome_path = self.fx / "genome.chrom.sizes"
        genome_bytes = genome_path.read_bytes()

        expected_tiling = (self.fx / "expected-tiling.bed").read_bytes()
        out_path = moonwater.bed_windows(genome_path, window_size=50)
        self.assertIsInstance(out_path, bytes)
        self.assertEqual(out_path, expected_tiling)
        self.assertEqual(
            self.client.bed_windows(genome_bytes, window_size=50),
            expected_tiling,
        )

        # Sliding windows (Decision 1A terminal clamping)
        expected_sliding = (self.fx / "expected-sliding.bed").read_bytes()
        self.assertEqual(
            moonwater.bed_windows(genome_path, window_size=50, step_size=25),
            expected_sliding,
        )

        # min_window_size drops short tail windows and contigs
        expected_min = (self.fx / "expected-min-window.bed").read_bytes()
        self.assertEqual(
            moonwater.bed_windows(
                genome_path, window_size=50, step_size=50, min_window_size=40
            ),
            expected_min,
        )

        # emit_name emits BED4 {chrom}_{idx}
        expected_named = (self.fx / "expected-named.bed").read_bytes()
        self.assertEqual(
            moonwater.bed_windows(genome_path, window_size=50, emit_name=True),
            expected_named,
        )

        # Opt-in decompress="gzip"
        genome_gz = gzip.compress(genome_bytes, mtime=0)
        self.assertEqual(
            moonwater.bed_windows(
                genome_gz, window_size=50, emit_name=True, decompress="gzip"
            ),
            expected_named,
        )

        # output_path writes exact BED bytes to disk
        with tempfile.TemporaryDirectory() as tmp:
            out_file = Path(tmp) / "windows.bed"
            res = moonwater.bed_windows(
                genome_path, window_size=50, emit_name=True, output_path=out_file
            )
            self.assertEqual(res, b"")
            self.assertEqual(out_file.read_bytes(), expected_named)

    def test_bed_windows_errors_limits_type_guards_and_receipt(self) -> None:
        genome_path = self.fx / "genome.chrom.sizes"

        # Empty genome fails closed (exit 2)
        with self.assertRaises(MoonwaterInputError) as empty_ctx:
            moonwater.bed_windows(self.fx / "empty.chrom.sizes", window_size=50)
        self.assertEqual(empty_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(empty_ctx.exception.kind, "empty_genome")
        self.assertEqual(empty_ctx.exception.tool, "moonwater.bed-windows")

        # Zero-length contig fails closed (exit 2)
        with self.assertRaises(MoonwaterInputError) as zero_ctx:
            moonwater.bed_windows(
                self.fx / "invalid-zero-length.chrom.sizes", window_size=50
            )
        self.assertEqual(zero_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(zero_ctx.exception.tool, "moonwater.bed-windows")

        # min_window_size > window_size fails closed (exit 3)
        with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
            moonwater.bed_windows(genome_path, window_size=50, min_window_size=60)
        self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(cfg_ctx.exception.kind, "invalid_config")

        # max_input_bytes via kwarg and via ExecLimits both trigger exit 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.bed_windows(genome_path, window_size=50, max_input_bytes=16)
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.kind, "input_too_large")
        self.assertEqual(lim_ctx.exception.tool, "moonwater.bed-windows")

        with self.assertRaises(MoonwaterLimitError) as lim2_ctx:
            moonwater.bed_windows(
                genome_path,
                window_size=50,
                limits=ExecLimits(max_input_bytes=16),
            )
        self.assertEqual(lim2_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim2_ctx.exception.kind, "input_too_large")

        # Conflicting max_input_bytes raises MoonwaterConfigError; bool raises TypeError
        with self.assertRaises(MoonwaterConfigError):
            moonwater.bed_windows(
                genome_path,
                window_size=50,
                max_input_bytes=16,
                limits=ExecLimits(max_input_bytes=32),
            )
        with self.assertRaises(TypeError):
            moonwater.bed_windows(genome_path, window_size=50, max_input_bytes=True)  # type: ignore[arg-type]

        # Type guard: bare str rejected in favor of bytes | Path
        with self.assertRaises(TypeError):
            moonwater.bed_windows(str(genome_path), window_size=50)  # type: ignore[arg-type]

        # ADR-0008 receipt round-trip
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bed-windows.receipt.json"
            out = moonwater.bed_windows(
                genome_path,
                window_size=50,
                step_size=25,
                receipt_path=receipt_file,
            )
            self.assertEqual(out, (self.fx / "expected-sliding.bed").read_bytes())
            verified = moonwater.verify_receipt(receipt_file, input_path=genome_path)
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bed-windows")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertIn("genome", verified.inputs)


class BedNucTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "bed-nuc" / "fixtures"

    def test_bed_nuc_total_acgt_mixed_inputs_and_output_path(self) -> None:
        iv_path = self.fx / "intervals.bed"
        ref_path = self.fx / "reference.fa"
        iv_bytes = iv_path.read_bytes()
        ref_bytes = ref_path.read_bytes()

        expected_total = (self.fx / "expected-total.bed").read_bytes()
        out_path = moonwater.bed_nuc(iv_path, ref_path)
        self.assertIsInstance(out_path, bytes)
        self.assertEqual(out_path, expected_total)
        self.assertEqual(self.client.bed_nuc(iv_bytes, ref_bytes), expected_total)
        self.assertEqual(moonwater.bed_nuc(iv_bytes, ref_path), expected_total)
        self.assertEqual(moonwater.bed_nuc(iv_path, ref_bytes), expected_total)

        expected_acgt = (self.fx / "expected-acgt.bed").read_bytes()
        self.assertEqual(
            moonwater.bed_nuc(iv_path, ref_path, gc_denominator="acgt"),
            expected_acgt,
        )

        # Empty BED emits 0 bytes while validating reference
        self.assertEqual(moonwater.bed_nuc(self.fx / "empty.bed", ref_path), b"")

        # output_path writes exact BED3+ TSV bytes to disk
        with tempfile.TemporaryDirectory() as tmp:
            out_file = Path(tmp) / "nuc.bed"
            res = moonwater.bed_nuc(
                iv_path, ref_path, gc_denominator="acgt", output_path=out_file
            )
            self.assertEqual(res, b"")
            self.assertEqual(out_file.read_bytes(), expected_acgt)

    def test_bed_nuc_errors_limits_type_guards_and_receipt(self) -> None:
        iv_path = self.fx / "intervals.bed"
        ref_path = self.fx / "reference.fa"

        # Fail-closed chrom_naming_mismatch
        with self.assertRaises(MoonwaterInputError) as mm_ctx:
            moonwater.bed_nuc(self.fx / "intervals-no-chr.bed", ref_path)
        self.assertEqual(mm_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(mm_ctx.exception.kind, "chrom_naming_mismatch")
        self.assertEqual(mm_ctx.exception.tool, "moonwater.bed-nuc")
        self.assertIsNotNone(mm_ctx.exception.hint)

        # Fail-closed out_of_bounds
        with self.assertRaises(MoonwaterInputError) as oob_ctx:
            moonwater.bed_nuc(self.fx / "intervals-out-of-bounds.bed", ref_path)
        self.assertEqual(oob_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(oob_ctx.exception.kind, "out_of_bounds")
        self.assertEqual(oob_ctx.exception.tool, "moonwater.bed-nuc")
        self.assertEqual(oob_ctx.exception.port, "intervals")

        # Fail-closed unknown_chrom
        with self.assertRaises(MoonwaterInputError) as unk_ctx:
            moonwater.bed_nuc(self.fx / "intervals-missing-chrom.bed", ref_path)
        self.assertEqual(unk_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(unk_ctx.exception.kind, "unknown_chrom")
        self.assertEqual(unk_ctx.exception.tool, "moonwater.bed-nuc")

        # max_input_bytes limit triggers exit 4 (input_too_large)
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.bed_nuc(
                iv_path,
                ref_path,
                limits=ExecLimits(max_input_bytes=32),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.kind, "input_too_large")
        self.assertEqual(lim_ctx.exception.tool, "moonwater.bed-nuc")

        # Type guard: str rejected in favor of bytes | Path
        with self.assertRaises(TypeError):
            moonwater.bed_nuc(str(iv_path), ref_path)  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            moonwater.bed_nuc(iv_path, str(ref_path))  # type: ignore[arg-type]

        # ADR-0008 receipt round-trip
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bed-nuc.receipt.json"
            out = moonwater.bed_nuc(
                iv_path,
                ref_path,
                gc_denominator="total",
                receipt_path=receipt_file,
            )
            self.assertEqual(out, (self.fx / "expected-total.bed").read_bytes())
            verified = moonwater.verify_receipt(
                receipt_file,
                input_ports={"intervals": iv_path, "reference": ref_path},
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bed-nuc")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertEqual(set(verified.inputs.keys()), {"intervals", "reference"})


class BamAlleleCountsTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "bam-allele-counts" / "fixtures"

    def test_bam_allele_counts_default_baseq_skip_empty_mixed_and_output_path(self) -> None:
        bam_path = self.fx / "sample.bam"
        sites_path = self.fx / "sites.vcf"
        bam_bytes = bam_path.read_bytes()
        sites_bytes = sites_path.read_bytes()

        expected_default = _load_json(self.fx / "expected-default.json")
        res = moonwater.bam_allele_counts(bam_path, sites_path)
        self.assertIsInstance(res, BamAlleleCountsResult)
        self.assertEqual(res.to_dict(), expected_default)
        self.assertTrue(res.bgzf_eof_present)
        self.assertEqual(res.site_count, 5)
        self.assertEqual(res.covered_site_count, 4)
        self.assertEqual(res.skipped_non_snp_count, 0)
        self.assertEqual(res.total_evaluated_depth, 16)
        self.assertEqual(len(res.sites), 5)
        self.assertIsInstance(res.sites[0], BamAlleleCountsSite)
        self.assertEqual(res.sites[0].chrom, "chr1")
        self.assertEqual(res.sites[0].pos, 105)
        self.assertEqual(res.sites[0].ref, "A")
        self.assertEqual(res.sites[0].alt, "G")
        self.assertEqual(res.sites[0].del_count, 1)
        self.assertEqual(res.sites[0].alt_fraction, "0.666667")
        self.assertEqual(res.sites[0].maf, "0.333333")
        # Zero-biallelic sites preserve explicit None for alt_fraction and maf
        self.assertIsNone(res.sites[3].alt_fraction)
        self.assertIsNone(res.sites[3].maf)
        self.assertIsNone(res.sites[4].alt_fraction)
        self.assertIsNone(res.sites[4].maf)

        # Bytes and mixed Path/bytes equivalence
        self.assertEqual(self.client.bam_allele_counts(bam_bytes, sites_bytes), res)
        self.assertEqual(moonwater.bam_allele_counts(bam_bytes, sites_path), res)
        self.assertEqual(moonwater.bam_allele_counts(bam_path, sites_bytes), res)

        # min_baseq=20 matches golden
        res_q20 = moonwater.bam_allele_counts(bam_path, sites_path, min_baseq=20)
        self.assertEqual(
            res_q20.to_dict(),
            _load_json(self.fx / "expected-min-baseq20.json"),
        )

        # non_snp_policy="skip" skips indels/multiallelics cleanly
        res_skip = moonwater.bam_allele_counts(
            bam_path,
            self.fx / "sites-with-indels.vcf",
            non_snp_policy="skip",
        )
        self.assertEqual(
            res_skip.to_dict(),
            _load_json(self.fx / "expected-skip-non-snp.json"),
        )
        self.assertEqual(res_skip.skipped_non_snp_count, 4)

        # Header-only VCF emits 0 sites cleanly
        res_empty = moonwater.bam_allele_counts(bam_path, self.fx / "header-only.vcf")
        self.assertEqual(
            res_empty.to_dict(),
            _load_json(self.fx / "expected-empty.json"),
        )
        self.assertEqual(res_empty.site_count, 0)
        self.assertEqual(res_empty.sites, ())

        # output_path writes canonical JSON to disk AND returns parsed BamAlleleCountsResult
        with tempfile.TemporaryDirectory() as tmp:
            out_file = Path(tmp) / "allele-counts.json"
            res_file = moonwater.bam_allele_counts(
                bam_path, sites_path, output_path=out_file
            )
            self.assertEqual(res_file, res)
            self.assertEqual(
                json.loads(out_file.read_text(encoding="utf-8")), expected_default
            )

    def test_bam_allele_counts_errors_limits_type_guards_and_receipt(self) -> None:
        bam_path = self.fx / "sample.bam"
        sites_path = self.fx / "sites.vcf"

        # Fail-closed non_snp_site under default non_snp_policy="reject"
        with self.assertRaises(MoonwaterInputError) as snp_ctx:
            moonwater.bam_allele_counts(bam_path, self.fx / "sites-with-indels.vcf")
        self.assertEqual(snp_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(snp_ctx.exception.kind, "non_snp_site")
        self.assertEqual(snp_ctx.exception.tool, "moonwater.bam-allele-counts")
        self.assertEqual(snp_ctx.exception.port, "sites")

        # Fail-closed chrom_naming_mismatch
        with self.assertRaises(MoonwaterInputError) as mm_ctx:
            moonwater.bam_allele_counts(bam_path, self.fx / "sites-chrom-mismatch.vcf")
        self.assertEqual(mm_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(mm_ctx.exception.kind, "chrom_naming_mismatch")
        self.assertEqual(mm_ctx.exception.tool, "moonwater.bam-allele-counts")
        self.assertIsNotNone(mm_ctx.exception.hint)

        # Explicit chrom_mismatch_policy="ignore" succeeds with zero depth
        res_ignored = moonwater.bam_allele_counts(
            bam_path,
            self.fx / "sites-chrom-mismatch.vcf",
            chrom_mismatch_policy="ignore",
        )
        self.assertEqual(res_ignored.total_evaluated_depth, 0)

        # max_decompressed_bytes=32 triggers exit 4 (decompressed_too_large)
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.bam_allele_counts(
                bam_path, sites_path, max_decompressed_bytes=32
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.kind, "decompressed_too_large")
        self.assertEqual(lim_ctx.exception.tool, "moonwater.bam-allele-counts")

        # Out-of-range min_baseq=94 triggers exit 3 (invalid_config)
        with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
            moonwater.bam_allele_counts(bam_path, sites_path, min_baseq=94)
        self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)
        self.assertEqual(cfg_ctx.exception.kind, "invalid_config")

        # Type guards: str rejected for alignments/sites; bool rejected for max_decompressed_bytes
        with self.assertRaises(TypeError):
            moonwater.bam_allele_counts(str(bam_path), sites_path)  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            moonwater.bam_allele_counts(bam_path, str(sites_path))  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            moonwater.bam_allele_counts(bam_path, sites_path, max_decompressed_bytes=True)  # type: ignore[arg-type]

        # ADR-0008 receipt round-trip
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bam-allele-counts.receipt.json"
            res = moonwater.bam_allele_counts(
                bam_path,
                sites_path,
                min_baseq=20,
                receipt_path=receipt_file,
            )
            self.assertEqual(
                res.to_dict(),
                _load_json(self.fx / "expected-min-baseq20.json"),
            )
            verified = moonwater.verify_receipt(
                receipt_file,
                input_ports={"alignments": bam_path, "sites": sites_path},
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bam-allele-counts")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertEqual(set(verified.inputs.keys()), {"alignments", "sites"})


class ChromRenameTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "chrom-rename" / "fixtures"

    def test_chrom_rename_all_four_formats_policies_mixed_and_output_path(self) -> None:
        aliases_path = self.fx / "aliases.tsv"
        aliases_bytes = aliases_path.read_bytes()

        # BED reject (Path, bytes, mixed)
        bed_path = self.fx / "sample-mapped.bed"
        bed_bytes = bed_path.read_bytes()
        expected_bed = (self.fx / "expected-bed-reject.bed").read_bytes()
        out_bed = moonwater.chrom_rename(bed_path, aliases_path, format="bed")
        self.assertIsInstance(out_bed, bytes)
        self.assertEqual(out_bed, expected_bed)
        self.assertEqual(
            self.client.chrom_rename(bed_bytes, aliases_bytes, format="bed"),
            expected_bed,
        )
        self.assertEqual(
            moonwater.chrom_rename(bed_bytes, aliases_path, format="bed"),
            expected_bed,
        )
        self.assertEqual(
            moonwater.chrom_rename(bed_path, aliases_bytes, format="bed"),
            expected_bed,
        )

        # BED keep / drop
        self.assertEqual(
            moonwater.chrom_rename(
                self.fx / "sample-unmapped.bed",
                aliases_path,
                format="bed",
                unmapped_policy="keep",
            ),
            (self.fx / "expected-bed-keep.bed").read_bytes(),
        )
        self.assertEqual(
            moonwater.chrom_rename(
                self.fx / "sample-unmapped.bed",
                aliases_path,
                format="bed",
                unmapped_policy="drop",
            ),
            (self.fx / "expected-bed-drop.bed").read_bytes(),
        )

        # VCF reject / drop
        self.assertEqual(
            moonwater.chrom_rename(
                self.fx / "sample.vcf",
                aliases_path,
                format="vcf",
                unmapped_policy="reject",
            ),
            (self.fx / "expected-vcf-reject.vcf").read_bytes(),
        )
        self.assertEqual(
            moonwater.chrom_rename(
                self.fx / "sample.vcf",
                aliases_path,
                format="vcf",
                unmapped_policy="drop",
            ),
            (self.fx / "expected-vcf-drop.vcf").read_bytes(),
        )

        # GFF keep / drop
        self.assertEqual(
            moonwater.chrom_rename(
                self.fx / "sample.gff3",
                aliases_path,
                format="gff",
                unmapped_policy="keep",
            ),
            (self.fx / "expected-gff-keep.gff3").read_bytes(),
        )
        self.assertEqual(
            moonwater.chrom_rename(
                self.fx / "sample.gff3",
                aliases_path,
                format="gff",
                unmapped_policy="drop",
            ),
            (self.fx / "expected-gff-drop.gff3").read_bytes(),
        )

        # chrom_sizes (.fa.fai)
        expected_fai = (self.fx / "expected-chrom-sizes.fa.fai").read_bytes()
        self.assertEqual(
            moonwater.chrom_rename(
                self.fx / "sample.fa.fai",
                aliases_path,
                format="chrom_sizes",
            ),
            expected_fai,
        )

        # output_path writes exact renamed bytes to disk
        with tempfile.TemporaryDirectory() as tmp:
            out_file = Path(tmp) / "renamed.fa.fai"
            res = moonwater.chrom_rename(
                self.fx / "sample.fa.fai",
                aliases_path,
                format="chrom_sizes",
                output_path=out_file,
            )
            self.assertEqual(res, b"")
            self.assertEqual(out_file.read_bytes(), expected_fai)

    def test_chrom_rename_errors_limits_type_guards_and_receipt(self) -> None:
        aliases_path = self.fx / "aliases.tsv"
        bed_path = self.fx / "sample-mapped.bed"

        # Unmapped contig fails closed under unmapped_policy="reject"
        with self.assertRaises(MoonwaterInputError) as unm_ctx:
            moonwater.chrom_rename(
                self.fx / "sample-unmapped.bed",
                aliases_path,
                format="bed",
                unmapped_policy="reject",
            )
        self.assertEqual(unm_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(unm_ctx.exception.kind, "unmapped_chrom")
        self.assertEqual(unm_ctx.exception.tool, "moonwater.chrom-rename")

        # Duplicate output contig in chrom_sizes fails closed
        with self.assertRaises(MoonwaterInputError) as dup_ctx:
            moonwater.chrom_rename(
                self.fx / "chrom-sizes-collision.tsv",
                aliases_path,
                format="chrom_sizes",
            )
        self.assertEqual(dup_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(dup_ctx.exception.kind, "duplicate_output_chrom")
        self.assertEqual(dup_ctx.exception.tool, "moonwater.chrom-rename")

        # Duplicate alias key fails closed
        with self.assertRaises(MoonwaterInputError) as dkey_ctx:
            moonwater.chrom_rename(
                bed_path,
                self.fx / "aliases-duplicate.tsv",
                format="bed",
            )
        self.assertEqual(dkey_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(dkey_ctx.exception.kind, "duplicate_alias_key")

        # max_input_bytes triggers exit 4
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.chrom_rename(
                bed_path,
                aliases_path,
                format="bed",
                limits=ExecLimits(max_input_bytes=16),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.kind, "input_too_large")
        self.assertEqual(lim_ctx.exception.tool, "moonwater.chrom-rename")

        # Type guard: str rejected in favor of bytes | Path
        with self.assertRaises(TypeError):
            moonwater.chrom_rename(str(bed_path), aliases_path, format="bed")  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            moonwater.chrom_rename(bed_path, str(aliases_path), format="bed")  # type: ignore[arg-type]

        # ADR-0008 receipt round-trip
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "chrom-rename.receipt.json"
            out = moonwater.chrom_rename(
                self.fx / "sample.vcf",
                aliases_path,
                format="vcf",
                unmapped_policy="reject",
                receipt_path=receipt_file,
            )
            self.assertEqual(
                out, (self.fx / "expected-vcf-reject.vcf").read_bytes()
            )
            verified = moonwater.verify_receipt(
                receipt_file,
                input_ports={"input": self.fx / "sample.vcf", "aliases": aliases_path},
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.chrom-rename")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertEqual(set(verified.inputs.keys()), {"input", "aliases"})


class MlpInferTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()
        self.fx = CRATES_DIR / "mlp-infer" / "fixtures"
        self.demo_layers = [
            {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
            {
                "type": "layer_norm",
                "weight": "ln1.weight",
                "bias": "ln1.bias",
                "eps": "1e-5",
            },
            {"type": "activation", "fn": "gelu"},
            {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"},
        ]

    def test_mlp_infer_tsv_bed_values_bn_f64_and_output_path(self) -> None:
        model_path = self.fx / "demo-mlp.safetensors"
        samples_path = self.fx / "samples.tsv"
        probes_path = self.fx / "probes.bed"

        res_tsv = moonwater.mlp_infer(
            model_path,
            samples_path,
            layers=self.demo_layers,
            format="tsv",
            output_activation="softmax",
            class_labels=["class_alpha", "class_beta", "class_gamma"],
        )
        self.assertIsInstance(res_tsv, moonwater.MlpInferResult)
        self.assertEqual(res_tsv.sample_count, 3)
        self.assertEqual(res_tsv.input_dim, 4)
        self.assertEqual(res_tsv.output_dim, 3)
        self.assertEqual(
            [p.predicted_label for p in res_tsv.predictions],
            ["class_alpha", "class_beta", "class_gamma"],
        )
        self.assertEqual(
            res_tsv.to_dict(),
            json.loads((self.fx / "expected-tsv.json").read_text(encoding="utf-8")),
        )

        # Bytes inputs match Path inputs identically
        res_bytes = self.client.mlp_infer(
            model_path.read_bytes(),
            samples_path.read_bytes(),
            layers=self.demo_layers,
            format="tsv",
            output_activation="softmax",
            class_labels=["class_alpha", "class_beta", "class_gamma"],
        )
        self.assertEqual(res_bytes, res_tsv)

        # bed_values format with missingFeaturePolicy="zero"
        res_bed = moonwater.mlp_infer(
            model_path,
            probes_path,
            layers=self.demo_layers,
            format="bed_values",
            feature_names=["cg000001", "cg000002", "cg000003", "cg_uncovered"],
            class_labels=["class_alpha", "class_beta", "class_gamma"],
            sample_id="probe_sample_1",
            missing_feature_policy="zero",
        )
        self.assertEqual(
            res_bed.to_dict(),
            json.loads((self.fx / "expected-bed-values.json").read_text(encoding="utf-8")),
        )

        # F64 BatchNorm + ReLU + Linear + sigmoid
        bn_layers = [
            {
                "type": "batch_norm",
                "runningMean": "bn0.running_mean",
                "runningVar": "bn0.running_var",
                "weight": "bn0.weight",
                "bias": "bn0.bias",
                "eps": "1e-5",
            },
            {"type": "activation", "fn": "relu"},
            {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
        ]
        res_bn = moonwater.mlp_infer(
            self.fx / "demo-bn-f64.safetensors",
            samples_path,
            layers=bn_layers,
            format="tsv",
            output_activation="sigmoid",
            class_labels=["neg", "pos"],
        )
        self.assertEqual(
            res_bn.to_dict(),
            json.loads((self.fx / "expected-bn-f64.json").read_text(encoding="utf-8")),
        )

        # output_path writes canonical JSON and returns parsed MlpInferResult
        with tempfile.TemporaryDirectory() as tmp:
            out_file = Path(tmp) / "preds.json"
            res_out = moonwater.mlp_infer(
                model_path,
                samples_path,
                layers=self.demo_layers,
                class_labels=["class_alpha", "class_beta", "class_gamma"],
                output_path=out_file,
            )
            self.assertEqual(res_out, res_tsv)
            self.assertEqual(
                out_file.read_bytes(), (self.fx / "expected-tsv.json").read_bytes()
            )

    def test_mlp_infer_errors_limits_type_guards_and_receipt(self) -> None:
        model_path = self.fx / "demo-mlp.safetensors"
        samples_path = self.fx / "samples.tsv"

        # Malformed safetensors -> EXIT_INPUT
        with self.assertRaises(MoonwaterInputError) as mal_ctx:
            moonwater.mlp_infer(
                self.fx / "malformed.safetensors",
                samples_path,
                layers=self.demo_layers,
            )
        self.assertEqual(mal_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(mal_ctx.exception.kind, "malformed_safetensors")

        # NaN feature -> EXIT_INPUT
        with self.assertRaises(MoonwaterInputError) as nan_ctx:
            moonwater.mlp_infer(
                model_path,
                self.fx / "nan-feature.tsv",
                layers=self.demo_layers,
            )
        self.assertEqual(nan_ctx.exception.exit_code, EXIT_INPUT)
        self.assertEqual(nan_ctx.exception.kind, "non_finite_feature")

        # max_records limit -> EXIT_LIMIT
        with self.assertRaises(MoonwaterLimitError) as lim_ctx:
            moonwater.mlp_infer(
                model_path,
                samples_path,
                layers=self.demo_layers,
                limits=ExecLimits(max_records=1),
            )
        self.assertEqual(lim_ctx.exception.exit_code, EXIT_LIMIT)
        self.assertEqual(lim_ctx.exception.kind, "too_many_records")

        # Type guard: str rejected in favor of bytes | Path
        with self.assertRaises(TypeError):
            moonwater.mlp_infer(str(model_path), samples_path, layers=self.demo_layers)  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            moonwater.mlp_infer(model_path, str(samples_path), layers=self.demo_layers)  # type: ignore[arg-type]

        # ADR-0008 receipt round-trip
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "mlp-infer.receipt.json"
            res = moonwater.mlp_infer(
                model_path,
                samples_path,
                layers=self.demo_layers,
                class_labels=["class_alpha", "class_beta", "class_gamma"],
                receipt_path=receipt_file,
            )
            self.assertEqual(res.sample_count, 3)
            verified = moonwater.verify_receipt(
                receipt_file,
                input_ports={"model": model_path, "features": samples_path},
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.mlp-infer")
            self.assertEqual(verified.tool_version, "1.0.0")
            self.assertEqual(set(verified.inputs.keys()), {"model", "features"})


class BamRedactAndFilterTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()

    def test_bam_redact_fixtures_fail_closed_and_receipt(self) -> None:
        fx = CRATES_DIR / "bam-redact" / "fixtures"
        sample_phi = fx / "sample-phi.bam"

        full_out = moonwater.bam_redact(sample_phi, seed=20261215)
        self.assertEqual(full_out, (fx / "expected-redacted-full.bam").read_bytes())

        headers_only = self.client.bam_redact(
            sample_phi.read_bytes(),
            seed=20261215,
            scrub_sequences=False,
        )
        self.assertEqual(
            headers_only, (fx / "expected-redacted-headers-only.bam").read_bytes()
        )

        # Plain-text SAM rejected fail-closed with EXIT_INPUT
        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.bam_redact(fx / "not-a-bam.sam", seed=20261215)
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)

        # ADR-0008 receipt round-trip
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bam-redact.receipt.json"
            out_bytes = moonwater.bam_redact(
                sample_phi,
                seed=20261215,
                receipt_path=receipt_file,
            )
            out_file = Path(tmp) / "redacted.bam"
            out_file.write_bytes(out_bytes)
            verified = moonwater.verify_receipt(
                receipt_file,
                input_path=sample_phi,
                output_path=out_file,
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bam-redact")
            self.assertEqual(verified.tool_version, "1.0.0")

    def test_bam_filter_fixtures_fail_closed_and_receipt(self) -> None:
        fx = CRATES_DIR / "bam-filter" / "fixtures"
        sample_bam = fx / "sample.bam"

        primary_mq20 = moonwater.bam_filter(
            sample_bam,
            exclude_flags=3844,
            min_mapq=20,
        )
        self.assertEqual(
            primary_mq20, (fx / "expected-primary-mq20.bam").read_bytes()
        )

        region_strip = self.client.bam_filter(
            sample_bam.read_bytes(),
            regions=[{"chrom": "chr1", "start": 95, "end": 115}],
            strip_tags=["OQ"],
        )
        self.assertEqual(
            region_strip, (fx / "expected-region-strip-oq.bam").read_bytes()
        )

        # Plain-text SAM rejected fail-closed with EXIT_INPUT
        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.bam_filter(fx / "not-a-bam.sam")
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)

        # ADR-0008 receipt round-trip
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bam-filter.receipt.json"
            out_bytes = moonwater.bam_filter(
                sample_bam,
                exclude_flags=3844,
                min_mapq=20,
                receipt_path=receipt_file,
            )
            out_file = Path(tmp) / "filtered.bam"
            out_file.write_bytes(out_bytes)
            verified = moonwater.verify_receipt(
                receipt_file,
                input_path=sample_bam,
                output_path=out_file,
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bam-filter")
            self.assertEqual(verified.tool_version, "1.0.0")

    def test_bam_cat_fixtures_fail_closed_and_receipt(self) -> None:
        fx = CRATES_DIR / "bam-cat" / "fixtures"
        batch1 = fx / "dorado_batch1.bam"
        batch2 = fx / "dorado_batch2.bam"
        expected = (fx / "dorado_expected.bam").read_bytes()

        # Path sequence + bytes sequence parity
        out_paths = moonwater.bam_cat([batch1, batch2])
        self.assertEqual(out_paths, expected)

        out_bytes = self.client.bam_cat([batch1.read_bytes(), batch2.read_bytes()])
        self.assertEqual(out_bytes, expected)

        # Empty sequence rejected fail-closed with EXIT_CONFIG
        with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
            moonwater.bam_cat([])
        self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)

        # Plain-text SAM rejected fail-closed with EXIT_INPUT
        with self.assertRaises(MoonwaterInputError) as inp_ctx:
            moonwater.bam_cat([CRATES_DIR / "bam-filter" / "fixtures" / "not-a-bam.sam"])
        self.assertEqual(inp_ctx.exception.exit_code, EXIT_INPUT)

        # ADR-0008 receipt round-trip over variadic input port
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bam-cat.receipt.json"
            out_file = Path(tmp) / "cat.bam"
            cat_out = moonwater.bam_cat(
                [batch1, batch2],
                receipt_path=receipt_file,
            )
            out_file.write_bytes(cat_out)
            verified = moonwater.verify_receipt(
                receipt_file,
                input_ports={"alignments": [batch1, batch2]},
                output_path=out_file,
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bam-cat")
            self.assertEqual(verified.tool_version, "1.0.0")

    def test_bam_index_fixtures_fail_closed_and_receipt(self) -> None:
        fx = CRATES_DIR / "bam-index" / "fixtures"
        sample_bam = fx / "sample.bam"
        dorado_bam = fx / "dorado_unaligned.bam"

        bai_out = moonwater.bam_index(sample_bam)
        self.assertEqual(bai_out, (fx / "sample.bam.bai").read_bytes())

        csi_out = self.client.bam_index(sample_bam.read_bytes(), format="csi")
        self.assertEqual(csi_out, (fx / "sample.bam.csi").read_bytes())

        dorado_bai = moonwater.bam_index(dorado_bam)
        self.assertEqual(dorado_bai, (fx / "dorado_unaligned.bam.bai").read_bytes())

        # Plain-text SAM rejected fail-closed with EXIT_INPUT
        with self.assertRaises(MoonwaterInputError) as inp_ctx:
            moonwater.bam_index(CRATES_DIR / "bam-filter" / "fixtures" / "not-a-bam.sam")
        self.assertEqual(inp_ctx.exception.exit_code, EXIT_INPUT)

        # ADR-0008 receipt round-trip
        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bam-index.receipt.json"
            out_file = Path(tmp) / "sample.bam.bai"
            idx_out = moonwater.bam_index(
                sample_bam,
                receipt_path=receipt_file,
            )
            out_file.write_bytes(idx_out)
            verified = moonwater.verify_receipt(
                receipt_file,
                input_path=sample_bam,
                output_path=out_file,
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bam-index")
            self.assertEqual(verified.tool_version, "1.0.0")

    def test_bcf_to_vcf_and_vcf_to_bcf_roundtrip_and_receipt(self) -> None:
        b2v_fx = CRATES_DIR / "bcf-to-vcf" / "fixtures"
        v2b_fx = CRATES_DIR / "vcf-to-bcf" / "fixtures"
        decoded = moonwater.bcf_to_vcf(b2v_fx / "sample.bcf")
        self.assertEqual(decoded, (b2v_fx / "expected-sample.vcf").read_bytes())

        encoded = moonwater.vcf_to_bcf(v2b_fx / "sample.vcf")
        self.assertEqual(encoded, (v2b_fx / "expected-sample.bcf").read_bytes())
        self.assertEqual(moonwater.bcf_to_vcf(encoded), decoded)

        with self.assertRaises(MoonwaterInputError):
            moonwater.bcf_to_vcf(v2b_fx / "sample.vcf")

        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "bcf.receipt.json"
            out_bytes = moonwater.vcf_to_bcf(
                v2b_fx / "sample.vcf",
                receipt_path=receipt_file,
            )
            out_file = Path(tmp) / "out.bcf"
            out_file.write_bytes(out_bytes)
            verified = moonwater.verify_receipt(
                receipt_file,
                input_path=v2b_fx / "sample.vcf",
                output_path=out_file,
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.vcf-to-bcf")
            self.assertEqual(verified.tool_version, "1.0.0")


class ModPileupMergeAndIntraopTests(unittest.TestCase):
    def setUp(self) -> None:
        self.client = Moonwater()

    def test_mod_pileup_merge_fixtures_commutativity_and_receipt(self) -> None:
        fx = CRATES_DIR / "mod-pileup-merge" / "fixtures"
        b1 = fx / "batch-1.bed"
        b2 = fx / "batch-2.bed"
        expected = (fx / "expected-merged.bed").read_bytes()

        out_ab = moonwater.mod_pileup_merge(b1, b2)
        out_ba = self.client.mod_pileup_merge(b2.read_bytes(), b1.read_bytes())
        self.assertEqual(out_ab, expected)
        self.assertEqual(out_ba, expected)

        out_cov3 = moonwater.mod_pileup_merge(b1, b2, min_valid_cov=3)
        self.assertEqual(out_cov3, (fx / "expected-mincov3.bed").read_bytes())

        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.mod_pileup_merge(b1, fx / "mismatch-ensembl.bed")
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)

        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "merge.receipt.json"
            out_file = Path(tmp) / "merged.bed"
            moonwater.mod_pileup_merge(
                b1,
                b2,
                output_path=out_file,
                receipt_path=receipt_file,
            )
            verified = moonwater.verify_receipt(
                receipt_file,
                input_ports={"left": b1, "right": b2},
                output_path=out_file,
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.mod-pileup-merge")
            self.assertEqual(verified.tool_version, "1.0.0")

    def test_bed_liftover_fixtures_policies_and_receipt(self) -> None:
        fx = CRATES_DIR / "bed-liftover" / "fixtures"
        chains = fx / "hg19-to-hg38.chain"
        panel = fx / "panel-hg19.bed"

        out_default = moonwater.bed_liftover(chains, panel)
        self.assertEqual(out_default, (fx / "expected-default.bed").read_bytes())

        out_m60 = self.client.bed_liftover(
            chains.read_bytes(), panel.read_bytes(), min_match="0.60"
        )
        self.assertEqual(out_m60, (fx / "expected-minmatch60.bed").read_bytes())

        with self.assertRaises(MoonwaterInputError) as ctx:
            moonwater.bed_liftover(chains, panel, multiple_match_policy="reject_ambiguous")
        self.assertEqual(ctx.exception.exit_code, EXIT_INPUT)

        with self.assertRaises(MoonwaterInputError) as ctx_mm:
            moonwater.bed_liftover(chains, fx / "mismatch-ensembl.bed")
        self.assertEqual(ctx_mm.exception.exit_code, EXIT_INPUT)

        with tempfile.TemporaryDirectory() as tmp:
            receipt_file = Path(tmp) / "liftover.receipt.json"
            out_file = Path(tmp) / "lifted.bed"
            moonwater.bed_liftover(
                chains,
                panel,
                output_path=out_file,
                receipt_path=receipt_file,
            )
            verified = moonwater.verify_receipt(
                receipt_file,
                input_ports={"chains": chains, "intervals": panel},
                output_path=out_file,
            )
            self.assertTrue(verified.verified)
            self.assertEqual(verified.tool_id, "moonwater.bed-liftover")
            self.assertEqual(verified.tool_version, "1.0.0")

    def test_mlp_infer_bipolar_temperature_and_abstention(self) -> None:
        fx = CRATES_DIR / "mlp-infer" / "fixtures"
        demo_layers = [
            {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
            {
                "type": "layer_norm",
                "weight": "ln1.weight",
                "bias": "ln1.bias",
                "eps": "1e-5",
            },
            {"type": "activation", "fn": "gelu"},
            {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"},
        ]
        res = moonwater.mlp_infer(
            fx / "demo-mlp.safetensors",
            fx / "probes.bed",
            layers=demo_layers,
            format="bed_values",
            feature_names=["cg000001", "cg000002", "cg000003", "cg_uncovered"],
            class_labels=["class_alpha", "class_beta", "class_gamma"],
            missing_feature_policy="zero",
            feature_encoding="bipolar_threshold",
            bipolar_threshold="0.5",
            temperature="1.5",
            abstention={
                "minCoveredFeatures": 4,
                "minConfidence": "0.50",
                "minMargin": "0.10",
            },
        )
        pred = res.predictions[0]
        self.assertEqual(pred.covered_feature_count, 3)
        self.assertTrue(pred.abstained)
        self.assertIn("insufficient_covered_features", pred.abstention_reasons or ())
        self.assertIsNotNone(pred.confidence)
        self.assertIsNotNone(pred.top_margin)

    def test_bam_chimeric_fixtures_and_rna_fusion_recipe(self) -> None:
        fx = CRATES_DIR / "bam-chimeric" / "fixtures"
        res = moonwater.bam_chimeric(fx / "sample.bam", fx / "genes.bed")
        self.assertTrue(res.bgzf_eof_present)
        self.assertEqual(res.candidate_count, 3)
        fusions = [c.fusion_name for c in res.candidates]
        self.assertEqual(fusions, ["BCR::ABL1", "FLT3::FLT3", "EML4::ALK"])
        self.assertEqual(res.candidates[0].supporting_reads, 3)
        self.assertEqual(res.candidates[0].forward_reads, 2)
        self.assertEqual(res.candidates[0].reverse_reads, 1)
        self.assertEqual(res.candidates[1].event_type, "same_gene_itd")
        self.assertEqual(res.candidates[2].event_type, "intrachromosomal_fusion")

        # Recipe #15: GFF3 -> gff-to-bed -> bam-chimeric end-to-end execution
        gff3 = (
            "##gff-version 3\n"
            "chr22\tref\tgene\t901\t2000\t.\t+\t.\tID=g1;Name=BCR\n"
            "chr9\tref\tgene\t1901\t3000\t.\t+\t.\tID=g2;Name=ABL1\n"
            "chr2\tref\tgene\t901\t2500\t.\t+\t.\tID=g3;Name=EML4\n"
            "chr2\tref\tgene\t49001\t52000\t.\t-\t.\tID=g4;Name=ALK\n"
            "chr13\tref\tgene\t5001\t6500\t.\t-\t.\tID=g5;Name=FLT3\n"
            "chr7\tref\tgene\t10001\t12000\t.\t+\t.\tID=g6;Name=EGFR\n"
        ).encode("utf-8")
        recipe_path = REPO_ROOT / "recipes" / "rna-chimeric-fusion-candidates.json"
        recipe_out = moonwater.run_recipe(
            recipe_path,
            input_ports={
                "annotations": gff3,
                "alignments": fx / "sample.bam",
            },
        )
        self.assertEqual(recipe_out, (fx / "expected-default.json").read_bytes())

    def test_adr0018_phase3_somatic_panel_qc_and_allele_concordance(self) -> None:
        # 1. bam-allele-counts additive include_strand_counts=True
        ac_fx = CRATES_DIR / "bam-allele-counts" / "fixtures"
        ac_res = moonwater.bam_allele_counts(
            ac_fx / "sample.bam",
            ac_fx / "sites.vcf",
            include_strand_counts=True,
        )
        self.assertGreater(len(ac_res.sites), 0)
        for site in ac_res.sites:
            self.assertIsNotNone(site.a_forward)
            self.assertIsNotNone(site.a_reverse)
            self.assertEqual((site.ref_forward or 0) + (site.ref_reverse or 0), site.ref_count)
            self.assertEqual((site.alt_forward or 0) + (site.alt_reverse or 0), site.alt_count)

        # 2. bam-depth additive include_panel_qc=True + dropout_depth
        bd_fx = CRATES_DIR / "bam-depth" / "fixtures"
        bd_res = moonwater.bam_depth(
            bd_fx / "sample.bam",
            bd_fx / "targets.bed",
            include_panel_qc=True,
            dropout_depth=10,
        )
        self.assertIsNotNone(bd_res.eligible_mapped_reads)
        self.assertIsNotNone(bd_res.on_target_reads)
        self.assertEqual(bd_res.dropout_depth, 10)
        self.assertIsNotNone(bd_res.dropout_targets)

        # 3. vcf-filter additive somatic FORMAT/AF & FORMAT/AD on QUAL=. VCF
        somatic_vcf = (
            "##fileformat=VCFv4.2\n"
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tNORMAL\tTUMOR\n"
            "chr7\t55259515\tegfr\tT\tG\t.\tPASS\t.\tGT:AD:AF\t0/0:200,0:0.0\t0/1:190,10:0.05\n"
            "chr12\t25398284\tkras_ad\tC\tA\t.\tPASS\t.\tGT:AD\t0/0:180,0\t0/1:170,30\n"
            "chr17\t7577120\tlow_vaf\tC\tT\t.\tPASS\t.\tGT:AD:AF\t0/0:200,0:0.0\t0/1:195,5:0.025\n"
        ).encode("utf-8")
        filtered = moonwater.vcf_filter(
            somatic_vcf,
            pass_only=True,
            sample_index=1,
            min_vaf="0.05",
            max_vaf="0.50",
            min_alt_reads=5,
        ).decode("utf-8")
        kept_ids = [
            line.split("\t")[2]
            for line in filtered.splitlines()
            if not line.startswith("#")
        ]
        self.assertEqual(kept_ids, ["egfr", "kras_ad"])

        # 4. allele-concordance matched LOH and swapped fixtures
        conc_fx = CRATES_DIR / "allele-concordance" / "fixtures"
        matched = moonwater.allele_concordance(
            conc_fx / "tumor-matched.json",
            conc_fx / "normal-matched.json",
        )
        self.assertEqual(matched.verdict, "matched")
        self.assertEqual(matched.exact_match_sites, 11)
        self.assertEqual(matched.loh_compatible_sites, 12)
        self.assertEqual(matched.opposite_hom_sites, 0)
        self.assertEqual(matched.loh_aware_concordance, "1.000000")

        swapped = moonwater.allele_concordance(
            conc_fx / "tumor-matched.json",
            conc_fx / "sample-swapped.json",
        )
        self.assertEqual(swapped.verdict, "swapped_or_unrelated")
        self.assertEqual(swapped.opposite_hom_sites, 3)

        # 5. Recipe #16 check & dual-sink execution
        recipe_path = REPO_ROOT / "recipes" / "somatic-panel-tumor-normal-qc.json"
        check = moonwater.check_recipe(recipe_path)
        self.assertTrue(check["ok"])
        self.assertEqual(check["composition"], "compatible")
        self.assertEqual(check["recipe"]["id"], "moonwater.somatic-panel-tumor-normal-qc")
        self.assertEqual(len(check["steps"]), 4)

        bundle_bytes = moonwater.run_recipe(
            recipe_path,
            input_ports={
                "tumor_alignments": ac_fx / "sample.bam",
                "normal_alignments": ac_fx / "sample.bam",
                "panel_targets": bd_fx / "targets.bed",
                "fingerprint_sites": ac_fx / "sites.vcf",
            },
        )
        bundle = json.loads(bundle_bytes.decode("utf-8"))
        self.assertIn("outputs", bundle)
        self.assertIn("panel_depth", bundle["outputs"])
        self.assertIn("identity_check", bundle["outputs"])
        self.assertEqual(bundle["outputs"]["panel_depth"]["dropoutDepth"], 100)
        self.assertIn("verdict", bundle["outputs"]["identity_check"])

    def test_wave3d_parallel_bgzf_and_seq_trim_chemistry(self) -> None:
        # 1. seq_trim additive poly-G + Myers approximate 3' adapter matching
        fq = (
            b"@r1\nACGTACGTAGTTCGGAAGAGCGGGGGGGGGG\n+\nIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII\n"
            b"@r2\nTTTTCCCCAGACGGAAGAGCGGGGAGGGG\n+\nIIIIIIIIIIIIIIIIIIIIIIIIIIIII\n"
        )
        out_1t = moonwater.seq_trim(
            fq,
            phred_offset=33,
            poly_g_min_len=8,
            poly_g_max_mismatches=1,
            adapter_3prime="AGATCGGAAGAGC",
            adapter_min_overlap=5,
            adapter_max_edits=2,
            min_length=4,
            threads=1,
        )
        out_4t = moonwater.seq_trim(
            fq,
            phred_offset=33,
            poly_g_min_len=8,
            poly_g_max_mismatches=1,
            adapter_3prime="AGATCGGAAGAGC",
            adapter_min_overlap=5,
            adapter_max_edits=2,
            min_length=4,
            threads=4,
        )
        self.assertEqual(out_1t, out_4t)
        self.assertEqual(
            out_1t,
            b"@r1\nACGTACGT\n+\nIIIIIIII\n@r2\nTTTTCCCC\n+\nIIIIIIII\n",
        )

        # 2. Parallel BGZF compression and BAM reading/writing (1T == 4T)
        multi_payload = b"@x\nACGTACGTNNTTGGCC\n+\nIIIIIIIIIIIIIIII\n" * 4000
        bgz_1t = moonwater.bgzf_compress(multi_payload, limits=ExecLimits(threads=1))
        bgz_4t = moonwater.bgzf_compress(multi_payload, limits=ExecLimits(threads=4))
        self.assertEqual(bgz_1t, bgz_4t)

        sample_bam = CRATES_DIR / "bam-stats" / "fixtures" / "sample.bam"
        self.assertEqual(
            moonwater.bam_stats(sample_bam, limits=ExecLimits(threads=1)),
            moonwater.bam_stats(sample_bam, limits=ExecLimits(threads=4)),
        )
        self.assertEqual(
            moonwater.bam_redact(sample_bam, seed=42, limits=ExecLimits(threads=1)),
            moonwater.bam_redact(sample_bam, seed=42, limits=ExecLimits(threads=4)),
        )

    def test_wave3e_indexing_fai_slice_and_reference_fai(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            ref_fa = CRATES_DIR / "vcf-normalize" / "fixtures" / "reference.fa"
            var_vcf = CRATES_DIR / "vcf-normalize" / "fixtures" / "variants.vcf"

            # 1. Build .fai and extract region via moonwater.faidx
            fai_bytes = moonwater.faidx(ref_fa, build_fai=True)
            fai_path = tmp_path / "ref.fa.fai"
            fai_path.write_bytes(fai_bytes)
            sub_fa = moonwater.faidx(ref_fa, fai_path=fai_path, region="chr1:1-10")
            self.assertTrue(sub_fa.startswith(b">chr1:1-10\n"))

            # 2. vcf_normalize with reference_fai matches full-reference output byte-for-byte
            norm_full = moonwater.vcf_normalize(var_vcf, ref_fa)
            norm_idx = moonwater.vcf_normalize(var_vcf, ref_fa, reference_fai=fai_path)
            self.assertEqual(norm_idx, norm_full)

            # 3. bed_nuc with reference_fai matches full-reference output byte-for-byte
            bn_ref = CRATES_DIR / "bed-nuc" / "fixtures" / "reference.fa"
            bn_bed = CRATES_DIR / "bed-nuc" / "fixtures" / "intervals.bed"
            bn_fai = tmp_path / "bn.fa.fai"
            bn_fai.write_bytes(moonwater.faidx(bn_ref, build_fai=True))
            bn_full = moonwater.bed_nuc(bn_bed, bn_ref)
            bn_idx = moonwater.bed_nuc(bn_bed, bn_ref, reference_fai=bn_fai)
            self.assertEqual(bn_idx, bn_full)

            # 4. slice_region rejects invalid index magic fail-closed (exit 2)
            bad_idx = tmp_path / "bad.bai"
            bad_idx.write_bytes(b"NOT_AN_INDEX")
            with self.assertRaises(MoonwaterInputError):
                moonwater.slice_region(
                    CRATES_DIR / "bam-stats" / "fixtures" / "sample.bam",
                    bad_idx,
                    "chr1:1-100",
                )

    def test_sv_bnd_opt_in_vcf_bed_intersect_and_vcf_stats(self) -> None:
        bed = b"chr1\t500\t600\texon\nchr7\t1490\t1510\tfusion\n"
        vcf = (
            b"##fileformat=VCFv4.2\n"
            b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            b"chr1\t100\tdel1\tN\t<DEL>\t.\tPASS\tSVTYPE=DEL;END=550\n"
            b"chr2\t300\tbnd1\tG\tG[chr7:1500[\t.\tPASS\tSVTYPE=BND\n"
            b"chr2\t400\tsnp1\tA\tG\t50\tPASS\t.\n"
        )
        default_hits = moonwater.vcf_bed_intersect(vcf, bed)
        self.assertNotIn(b"del1", default_hits)
        self.assertNotIn(b"bnd1", default_hits)

        sv_hits = moonwater.vcf_bed_intersect(vcf, bed, use_sv_end=True)
        self.assertIn(b"del1", sv_hits)
        self.assertIn(b"bnd1", sv_hits)
        self.assertNotIn(b"snp1", sv_hits)

        default_stats = moonwater.vcf_stats(vcf)
        self.assertIsNone(default_stats.bnd_count)
        self.assertIsNone(default_stats.sv_type_counts)

        sv_stats = moonwater.vcf_stats(vcf, include_sv_breakdown=True)
        self.assertEqual(sv_stats.bnd_count, 1)
        self.assertEqual(sv_stats.sv_type_counts, {"BND": 1, "DEL": 1})


class BamUmiStatsAndSeqTrimUmiTests(unittest.TestCase):
    def test_seq_trim_inline_umi_extraction_5prime_and_3prime(self) -> None:
        fq = b"@read1 1:N:0:ATCACG\nACGTTTGCTAGCTAAGATCGG\n+\nIIIIIIIIIIIIIIIIIIIII\n"
        out = moonwater.seq_trim(
            fq,
            phred_offset=33,
            umi_length=4,
            umi_skip=2,
            umi_read_end="5prime",
            umi_header_separator="_",
            adapter_3prime="AGATCGGAAG",
            min_length=4,
        )
        self.assertEqual(out, b"@read1_ACGT 1:N:0:ATCACG\nGCTAGCTA\n+\nIIIIIIII\n")

        fq3 = b"@rA desc\nGCTAGCTANACGT\n+\nIIIIIIIIIIIII\n"
        out3 = moonwater.seq_trim(
            fq3,
            phred_offset=33,
            umi_length=4,
            umi_skip=1,
            umi_read_end="3prime",
            umi_header_separator=":UMI:",
            min_length=4,
        )
        self.assertEqual(out3, b"@rA:UMI:ACGT desc\nGCTAGCTA\n+\nIIIIIIII\n")

    def test_bam_umi_stats_rx_mi_and_threads_parity(self) -> None:
        sample = CRATES_DIR / "bam-umi-stats" / "fixtures" / "sample.bam"
        rx = moonwater.bam_umi_stats(sample, umi_tag="RX", group_by="tag_only")
        self.assertEqual(rx["totalRecords"], 8)
        self.assertEqual(rx["eligibleRecords"], 7)
        self.assertEqual(rx["taggedRecords"], 6)
        self.assertEqual(rx["distinctFamilies"], 3)
        self.assertEqual(rx["duplexFamilies"], 1)
        self.assertEqual(rx["meanFamilySize"], "2.000000")
        self.assertEqual(rx["medianFamilySize"], "2.000000")

        mi = moonwater.bam_umi_stats(sample, umi_tag="MI", threads=2)
        self.assertEqual(mi, rx)

    def test_threads_auto_and_validation(self) -> None:
        sample = CRATES_DIR / "bam-stats" / "fixtures" / "sample.bam"
        self.assertEqual(ExecLimits(threads="auto").to_cli_args(), ["--threads", "auto"])
        self.assertEqual(ExecLimits(threads=1).to_cli_args(), ["--threads", "1"])
        self.assertEqual(ExecLimits(threads=None).to_cli_args(), [])

        with self.assertRaises(TypeError):
            ExecLimits(threads="bogus")  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            ExecLimits(threads="AUTO")  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            ExecLimits(threads=True)  # type: ignore[arg-type]

        ref = moonwater.bam_stats(sample, limits=ExecLimits(threads=1))
        self.assertEqual(moonwater.bam_stats(sample, limits=ExecLimits(threads="auto")), ref)
        self.assertEqual(moonwater.bam_stats(sample, limits=ExecLimits(threads=None)), ref)

        umi_ref = moonwater.bam_umi_stats(sample, umi_tag="RX", threads=1)
        self.assertEqual(moonwater.bam_umi_stats(sample, umi_tag="RX", threads="auto"), umi_ref)
        self.assertEqual(moonwater.bam_umi_stats(sample, umi_tag="RX", threads=None), umi_ref)

        with self.assertRaises(TypeError):
            moonwater.seq_trim(b"@r\nACGT\n+\nIIII\n", phred_offset=33, threads="bogus")  # type: ignore[arg-type]

        # slice_region validates threads and forwards explicit 1 / "auto"
        with tempfile.TemporaryDirectory() as tmp:
            bad_idx = Path(tmp) / "bad.bai"
            bad_idx.write_bytes(b"NOT_AN_INDEX")
            for spec in (1, "auto", None):
                with self.assertRaises(MoonwaterInputError):
                    moonwater.slice_region(sample, bad_idx, "chr1:1-100", threads=spec)
            with self.assertRaises(TypeError):
                moonwater.slice_region(sample, bad_idx, "chr1:1-100", threads="bogus")  # type: ignore[arg-type]
            with self.assertRaises(TypeError):
                moonwater.slice_region(sample, bad_idx, "chr1:1-100", threads=True)  # type: ignore[arg-type]



class DoctorTests(unittest.TestCase):
    def test_doctor_client_and_top_level(self) -> None:
        mw = Moonwater()
        for res in (
            mw.doctor(),
            moonwater.doctor(),
            moonwater.doctor(binary=resolve_binary()),
        ):
            self.assertIsInstance(res, DoctorResult)
            self.assertEqual(res.status, "ok")
            self.assertEqual(res.version, "1.8.0")
            self.assertEqual(res.tool_count, 58)
            self.assertEqual(res.scientific_validation, "not-provided")
            self.assertEqual(len(res.checks), 3)
            self.assertEqual(
                [check.name for check in res.checks],
                [
                    "catalog_registry",
                    "sha256_selftest",
                    "execution_and_receipt_roundtrip",
                ],
            )
            for check in res.checks:
                self.assertIsInstance(check, DoctorCheck)
                self.assertEqual(check.status, "ok")
                self.assertTrue(check.ok)
                self.assertTrue(check.detail)
            self.assertEqual(DoctorResult.from_dict(res.to_dict()), res)

        failed = DoctorCheck.from_dict(
            {"name": "synthetic", "ok": False, "detail": "mismatch"}
        )
        self.assertEqual(failed.status, "error")
        self.assertFalse(failed.ok)
        self.assertEqual(
            failed.to_dict(),
            {"detail": "mismatch", "name": "synthetic", "ok": False},
        )


if __name__ == "__main__":
    unittest.main()


