"""Typed data models matching Moonwater's exact canonical JSON contracts.

All result models preserve explicit ``None`` (JSON ``null``) for undefined
summary statistics (for example ``min_length``, ``max_length``, ``n50``,
``l50`` on empty inputs) and never coerce ``None`` to ``0``.

Execution settings (:class:`ExecLimits`) are strictly separated from scientific
configuration per Constitution Articles 4 and 5: limits guard memory and
output bounds without ever altering scientific results of valid inputs.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass, field
from typing import Any, Literal, TypedDict, cast

SeqFormat = Literal["fasta", "fastq"]
Alphabet = Literal["dna", "rna"]
PhredEncoding = Literal["phred33", "phred64"]
UnknownBytePolicy = Literal["reject", "keep"]
AmbiguousBasePolicy = Literal["skip", "reject"]
FastqIdMatching = Literal["illumina", "exact"]
FastqMismatchPolicy = Literal["report", "reject"]
FastqMismatchKind = Literal[
    "id_mismatch",
    "invalid_mate_suffix",
    "r1_extra_records",
    "r2_extra_records",
]
VcfVariantType = Literal["all", "snp", "indel", "mnp", "other"]
MissingQualPolicy = Literal["keep", "drop"]
MissingFormatPolicy = Literal["drop", "keep"]
AlleleConcordanceVerdict = Literal["matched", "swapped_or_unrelated", "insufficient_sites"]
BedIntersectMode = Literal["intersect", "keep-a", "exclude-a"]
BedMapOperation = Literal[
    "count", "sum", "mean", "median", "min", "max", "threshold_call"
]
BedNucGcDenominator = Literal["total", "acgt"]
BedSampleOrder = Literal["input", "shuffled"]
BedSampleWhenFewer = Literal["keep_all", "reject"]
BamAlleleCountsNonSnpPolicy = Literal["reject", "skip"]
BamModBase = Literal["A", "C", "G", "T"]
VcfBedIntersectMode = Literal["keep", "exclude"]
RefMismatchPolicy = Literal["reject", "skip"]
ConcordanceMatchMode = Literal["exact_allele", "site_pos"]
GffFormat = Literal["gff3", "gtf"]
GffBedColumns = Literal[3, 6]
ChromMismatchPolicy = Literal["reject", "ignore"]
ChromOrder = Literal["genome", "lexicographic"]
ChromRenameFormat = Literal["bed", "vcf", "gff", "chrom_sizes"]
ChromRenameUnmappedPolicy = Literal["reject", "keep", "drop"]
MlpFeatureFormat = Literal["tsv", "bed_values"]
MlpOutputActivation = Literal["none", "softmax", "sigmoid"]
MlpMissingFeaturePolicy = Literal["reject", "zero"]
MlpDuplicateFeaturePolicy = Literal["reject", "last"]
PhredOffset = Literal[33, 64]
QualityTrimMode = Literal["none", "tail_threshold", "mott"]
RedactFormat = Literal["fasta", "fastq", "bed", "vcf"]
RedactQualities = Literal["keep", "scramble"]
RedactChromPolicy = Literal["keep", "pseudonymize"]
RedactCoordinateShift = Literal["random_offset", "none"]
RedactInfoPolicy = Literal["clear", "preserve_shape"]
ReceiptKind = Literal["tool", "recipe"]
DetectedFormat = Literal["fasta", "fastq", "compressed", "empty", "unknown"]
BgzfFormat = Literal["bgzf", "gzip"]
CompressionCodec = Literal["gzip", "bzip2", "xz", "zstd"]
DecompressCodec = Literal["gzip"]
VendorLayout = Literal["single-file", "path-crates"]
CompileTarget = Literal["native", "wasm32-unknown-unknown", "wasm32-wasip1"]
CompileProfile = Literal["release", "dev"]


def _require_int(data: Mapping[str, Any], key: str) -> int:
    val = data[key]
    if not isinstance(val, int) or isinstance(val, bool):
        raise TypeError(f"expected integer for {key!r}, got {type(val).__name__}")
    return val


def _optional_int(data: Mapping[str, Any], key: str) -> int | None:
    val = data[key]
    if val is None:
        return None
    if not isinstance(val, int) or isinstance(val, bool):
        raise TypeError(f"expected integer or None for {key!r}, got {type(val).__name__}")
    return val


def _optional_float(data: Mapping[str, Any], key: str) -> float | None:
    val = data[key]
    if val is None:
        return None
    if isinstance(val, bool) or not isinstance(val, (int, float)):
        raise TypeError(f"expected float or None for {key!r}, got {type(val).__name__}")
    return float(val)


def _require_bool(data: Mapping[str, Any], key: str) -> bool:
    val = data[key]
    if not isinstance(val, bool):
        raise TypeError(f"expected bool for {key!r}, got {type(val).__name__}")
    return val


def _require_str(data: Mapping[str, Any], key: str) -> str:
    val = data[key]
    if not isinstance(val, str):
        raise TypeError(f"expected str for {key!r}, got {type(val).__name__}")
    return val


def _optional_str(data: Mapping[str, Any], key: str) -> str | None:
    val = data[key]
    if val is None:
        return None
    if not isinstance(val, str):
        raise TypeError(f"expected str or None for {key!r}, got {type(val).__name__}")
    return val


ThreadsSpec = int | Literal["auto"]


@dataclass(frozen=True)
class ExecLimits:
    """Explicit execution settings and resource limits (never alter valid scientific outputs).

    Fields left as ``None`` defer to the ``moonwater`` CLI's built-in defaults
    (for example ``threads=None`` defers to the native CLI's adaptive ``auto``
    default with 128 KiB small-file bypass, and ``1`` on ``wasm32``).
    Per Constitution Article 5 and ADR-0006 (2026-12-20 amendment), ``threads``
    is strictly an execution setting and guarantees bit-for-bit identical output
    across all valid thread counts (``>= 1`` or ``"auto"``).
    """

    max_record_bytes: int | None = None
    max_line_bytes: int | None = None
    max_records: int | None = None
    max_distinct_kmers: int | None = None
    max_leading_empty_lines: int | None = None
    max_input_bytes: int | None = None
    max_output_bytes: int | None = None
    max_decompressed_bytes: int | None = None
    threads: ThreadsSpec | None = None

    def __post_init__(self) -> None:
        for field_name in (
            "max_record_bytes",
            "max_line_bytes",
            "max_records",
            "max_distinct_kmers",
            "max_leading_empty_lines",
            "max_input_bytes",
            "max_output_bytes",
            "max_decompressed_bytes",
        ):
            val = getattr(self, field_name)
            if val is not None and (not isinstance(val, int) or isinstance(val, bool)):
                raise TypeError(
                    f"ExecLimits.{field_name} must be an int or None, got {type(val).__name__}"
                )
        t = self.threads
        if t is not None and t != "auto":
            if not isinstance(t, int) or isinstance(t, bool):
                raise TypeError(
                    f"ExecLimits.threads must be an int, 'auto', or None, got {t!r}"
                )

    def to_cli_args(self) -> list[str]:
        """Render non-``None`` execution settings and limits as ``moonwater`` CLI flags."""
        args: list[str] = []
        flag_map = (
            ("--max-record-bytes", self.max_record_bytes),
            ("--max-line-bytes", self.max_line_bytes),
            ("--max-records", self.max_records),
            ("--max-distinct-kmers", self.max_distinct_kmers),
            ("--max-leading-empty-lines", self.max_leading_empty_lines),
            ("--max-input-bytes", self.max_input_bytes),
            ("--max-output-bytes", self.max_output_bytes),
            ("--max-decompressed-bytes", self.max_decompressed_bytes),
            ("--threads", self.threads),
        )
        for flag, value in flag_map:
            if value is not None:
                args.extend((flag, str(value)))
        return args


@dataclass(frozen=True)
class SeqDetectResult:
    """Exact result of ``moonwater.seq-detect`` v0.1.0."""

    format: DetectedFormat
    compression: CompressionCodec | None
    bytes_inspected: int
    leading_empty_lines: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SeqDetectResult:
        raw_comp = data["compression"]
        if raw_comp is not None and not isinstance(raw_comp, str):
            raise TypeError(
                f"expected str or None for 'compression', got {type(raw_comp).__name__}"
            )
        return cls(
            format=_require_str(data, "format"),  # type: ignore[arg-type]
            compression=raw_comp,  # type: ignore[arg-type]
            bytes_inspected=_require_int(data, "bytesInspected"),
            leading_empty_lines=_require_int(data, "leadingEmptyLines"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "bytesInspected": self.bytes_inspected,
            "compression": self.compression,
            "format": self.format,
            "leadingEmptyLines": self.leading_empty_lines,
        }


@dataclass(frozen=True)
class BaseCounts:
    """Exact case-insensitive base counts from ``moonwater.seq-stats`` v0.1.0."""

    a: int
    c: int
    g: int
    t: int
    u: int
    n: int
    other: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BaseCounts:
        return cls(
            a=_require_int(data, "a"),
            c=_require_int(data, "c"),
            g=_require_int(data, "g"),
            t=_require_int(data, "t"),
            u=_require_int(data, "u"),
            n=_require_int(data, "n"),
            other=_require_int(data, "other"),
        )

    def to_dict(self) -> dict[str, int]:
        return {
            "a": self.a,
            "c": self.c,
            "g": self.g,
            "n": self.n,
            "other": self.other,
            "t": self.t,
            "u": self.u,
        }


@dataclass(frozen=True)
class SeqStatsResult:
    """Exact result of ``moonwater.seq-stats`` v0.1.0."""

    record_count: int
    empty_record_count: int
    total_bases: int
    min_length: int | None
    max_length: int | None
    n50: int | None
    l50: int | None
    base_counts: BaseCounts
    gc_bases: int
    called_bases: int

    @property
    def mean_length(self) -> float | None:
        """Derived ratio ``total_bases / record_count`` (outside canonical JSON)."""
        if self.record_count == 0:
            return None
        return self.total_bases / self.record_count

    @property
    def gc_fraction_total(self) -> float | None:
        """Derived ratio ``gc_bases / total_bases`` (outside canonical JSON)."""
        if self.total_bases == 0:
            return None
        return self.gc_bases / self.total_bases

    @property
    def gc_fraction_called(self) -> float | None:
        """Derived ratio ``gc_bases / called_bases`` (outside canonical JSON)."""
        if self.called_bases == 0:
            return None
        return self.gc_bases / self.called_bases

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SeqStatsResult:
        raw_counts = data["baseCounts"]
        if not isinstance(raw_counts, Mapping):
            raise TypeError(f"expected mapping for 'baseCounts', got {type(raw_counts).__name__}")
        return cls(
            record_count=_require_int(data, "recordCount"),
            empty_record_count=_require_int(data, "emptyRecordCount"),
            total_bases=_require_int(data, "totalBases"),
            min_length=_optional_int(data, "minLength"),
            max_length=_optional_int(data, "maxLength"),
            n50=_optional_int(data, "n50"),
            l50=_optional_int(data, "l50"),
            base_counts=BaseCounts.from_dict(raw_counts),
            gc_bases=_require_int(data, "gcBases"),
            called_bases=_require_int(data, "calledBases"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "baseCounts": self.base_counts.to_dict(),
            "calledBases": self.called_bases,
            "emptyRecordCount": self.empty_record_count,
            "gcBases": self.gc_bases,
            "l50": self.l50,
            "maxLength": self.max_length,
            "minLength": self.min_length,
            "n50": self.n50,
            "recordCount": self.record_count,
            "totalBases": self.total_bases,
        }


@dataclass(frozen=True)
class QualHistogramBin:
    """One sparse histogram entry in :class:`SeqQualResult`."""

    q: int
    count: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> QualHistogramBin:
        return cls(
            q=_require_int(data, "q"),
            count=_require_int(data, "count"),
        )

    def to_dict(self) -> dict[str, int]:
        return {"count": self.count, "q": self.q}


@dataclass(frozen=True)
class SeqQualResult:
    """Exact result of ``moonwater.seq-qual`` v0.1.0."""

    encoding: PhredEncoding
    record_count: int
    empty_record_count: int
    total_bases: int
    sum_q: int
    min_q: int | None
    max_q: int | None
    median_q: int | None
    q20_bases: int
    q30_bases: int
    q_histogram: tuple[QualHistogramBin, ...]

    @property
    def mean_q(self) -> float | None:
        """Derived ratio ``sum_q / total_bases`` (outside canonical JSON)."""
        if self.total_bases == 0:
            return None
        return self.sum_q / self.total_bases

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SeqQualResult:
        raw_hist = data["qHistogram"]
        if not isinstance(raw_hist, list):
            raise TypeError(f"expected list for 'qHistogram', got {type(raw_hist).__name__}")
        return cls(
            encoding=_require_str(data, "encoding"),  # type: ignore[arg-type]
            record_count=_require_int(data, "recordCount"),
            empty_record_count=_require_int(data, "emptyRecordCount"),
            total_bases=_require_int(data, "totalBases"),
            sum_q=_require_int(data, "sumQ"),
            min_q=_optional_int(data, "minQ"),
            max_q=_optional_int(data, "maxQ"),
            median_q=_optional_int(data, "medianQ"),
            q20_bases=_require_int(data, "q20Bases"),
            q30_bases=_require_int(data, "q30Bases"),
            q_histogram=tuple(QualHistogramBin.from_dict(item) for item in raw_hist),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "emptyRecordCount": self.empty_record_count,
            "encoding": self.encoding,
            "maxQ": self.max_q,
            "medianQ": self.median_q,
            "minQ": self.min_q,
            "q20Bases": self.q20_bases,
            "q30Bases": self.q30_bases,
            "qHistogram": [entry.to_dict() for entry in self.q_histogram],
            "recordCount": self.record_count,
            "sumQ": self.sum_q,
            "totalBases": self.total_bases,
        }


@dataclass(frozen=True)
class KmerCount:
    """One exact k-mer frequency entry in :class:`SeqKmerResult`."""

    kmer: str
    count: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> KmerCount:
        return cls(
            kmer=_require_str(data, "kmer"),
            count=_require_int(data, "count"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {"count": self.count, "kmer": self.kmer}


@dataclass(frozen=True)
class SeqKmerResult:
    """Exact result of ``moonwater.seq-kmer`` v0.1.0."""

    alphabet: Alphabet
    canonical: bool
    k: int
    min_count: int
    record_count: int
    total_kmers: int
    distinct_kmers: int
    emitted_kmers: int
    skipped_bases: int
    kmers: tuple[KmerCount, ...]

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> SeqKmerResult:
        raw_kmers = data["kmers"]
        if not isinstance(raw_kmers, list):
            raise TypeError(f"expected list for 'kmers', got {type(raw_kmers).__name__}")
        return cls(
            alphabet=_require_str(data, "alphabet"),  # type: ignore[arg-type]
            canonical=_require_bool(data, "canonical"),
            k=_require_int(data, "k"),
            min_count=_require_int(data, "minCount"),
            record_count=_require_int(data, "recordCount"),
            total_kmers=_require_int(data, "totalKmers"),
            distinct_kmers=_require_int(data, "distinctKmers"),
            emitted_kmers=_require_int(data, "emittedKmers"),
            skipped_bases=_require_int(data, "skippedBases"),
            kmers=tuple(KmerCount.from_dict(item) for item in raw_kmers),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "alphabet": self.alphabet,
            "canonical": self.canonical,
            "distinctKmers": self.distinct_kmers,
            "emittedKmers": self.emitted_kmers,
            "k": self.k,
            "kmers": [entry.to_dict() for entry in self.kmers],
            "minCount": self.min_count,
            "recordCount": self.record_count,
            "skippedBases": self.skipped_bases,
            "totalKmers": self.total_kmers,
        }


@dataclass(frozen=True)
class FastqFirstMismatch:
    """First pair divergence encountered in lockstep order by ``moonwater.fastq-pair-check``."""

    kind: FastqMismatchKind
    r1_id: str | None
    r2_id: str | None
    record: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> FastqFirstMismatch:
        return cls(
            kind=_require_str(data, "kind"),  # type: ignore[arg-type]
            r1_id=_optional_str(data, "r1Id"),
            r2_id=_optional_str(data, "r2Id"),
            record=_require_int(data, "record"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "kind": self.kind,
            "r1Id": self.r1_id,
            "r2Id": self.r2_id,
            "record": self.record,
        }


@dataclass(frozen=True)
class FastqPairCheckResult:
    """Exact result of ``moonwater.fastq-pair-check`` v0.1.0."""

    first_mismatch: FastqFirstMismatch | None
    id_matching: FastqIdMatching
    matched_pairs: int
    mismatch_count: int
    mismatch_policy: FastqMismatchPolicy
    r1_bases: int
    r1_records: int
    r2_bases: int
    r2_records: int
    synchronized: bool

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> FastqPairCheckResult:
        raw_mismatch = data["firstMismatch"]
        if raw_mismatch is None:
            first_mismatch = None
        elif isinstance(raw_mismatch, Mapping):
            first_mismatch = FastqFirstMismatch.from_dict(raw_mismatch)
        else:
            raise TypeError(
                f"expected mapping or None for 'firstMismatch', got {type(raw_mismatch).__name__}"
            )
        return cls(
            first_mismatch=first_mismatch,
            id_matching=_require_str(data, "idMatching"),  # type: ignore[arg-type]
            matched_pairs=_require_int(data, "matchedPairs"),
            mismatch_count=_require_int(data, "mismatchCount"),
            mismatch_policy=_require_str(data, "mismatchPolicy"),  # type: ignore[arg-type]
            r1_bases=_require_int(data, "r1Bases"),
            r1_records=_require_int(data, "r1Records"),
            r2_bases=_require_int(data, "r2Bases"),
            r2_records=_require_int(data, "r2Records"),
            synchronized=_require_bool(data, "synchronized"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "firstMismatch": (
                self.first_mismatch.to_dict() if self.first_mismatch is not None else None
            ),
            "idMatching": self.id_matching,
            "matchedPairs": self.matched_pairs,
            "mismatchCount": self.mismatch_count,
            "mismatchPolicy": self.mismatch_policy,
            "r1Bases": self.r1_bases,
            "r1Records": self.r1_records,
            "r2Bases": self.r2_bases,
            "r2Records": self.r2_records,
            "synchronized": self.synchronized,
        }


@dataclass(frozen=True)
class ChromBedStats:
    """Per-chromosome exact interval summary in :class:`BedStatsResult`."""

    chrom: str
    interval_count: int
    total_bases: int
    merged_bases: int
    merged_interval_count: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ChromBedStats:
        return cls(
            chrom=_require_str(data, "chrom"),
            interval_count=_require_int(data, "intervalCount"),
            total_bases=_require_int(data, "totalBases"),
            merged_bases=_require_int(data, "mergedBases"),
            merged_interval_count=_require_int(data, "mergedIntervalCount"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "chrom": self.chrom,
            "intervalCount": self.interval_count,
            "mergedBases": self.merged_bases,
            "mergedIntervalCount": self.merged_interval_count,
            "totalBases": self.total_bases,
        }


@dataclass(frozen=True)
class BedStatsResult:
    """Exact result of ``moonwater.bed-stats`` v0.1.0."""

    chrom_count: int
    chromosomes: tuple[ChromBedStats, ...]
    interval_count: int
    total_bases: int
    merged_bases: int
    merged_interval_count: int
    min_length: int | None
    median_length: int | None
    max_length: int | None

    @property
    def mean_length(self) -> float | None:
        """Derived ratio ``total_bases / interval_count`` (outside canonical JSON)."""
        if self.interval_count == 0:
            return None
        return self.total_bases / self.interval_count

    @property
    def mean_merged_length(self) -> float | None:
        """Derived ratio ``merged_bases / merged_interval_count`` (outside canonical JSON)."""
        if self.merged_interval_count == 0:
            return None
        return self.merged_bases / self.merged_interval_count

    @property
    def redundancy_ratio(self) -> float | None:
        """Derived ratio ``total_bases / merged_bases`` (outside canonical JSON)."""
        if self.merged_bases == 0:
            return None
        return self.total_bases / self.merged_bases

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BedStatsResult:
        raw_chroms = data["chromosomes"]
        if not isinstance(raw_chroms, list):
            raise TypeError(f"expected list for 'chromosomes', got {type(raw_chroms).__name__}")
        return cls(
            chrom_count=_require_int(data, "chromCount"),
            chromosomes=tuple(ChromBedStats.from_dict(item) for item in raw_chroms),
            interval_count=_require_int(data, "intervalCount"),
            total_bases=_require_int(data, "totalBases"),
            merged_bases=_require_int(data, "mergedBases"),
            merged_interval_count=_require_int(data, "mergedIntervalCount"),
            min_length=_optional_int(data, "minLength"),
            median_length=_optional_int(data, "medianLength"),
            max_length=_optional_int(data, "maxLength"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "chromCount": self.chrom_count,
            "chromosomes": [entry.to_dict() for entry in self.chromosomes],
            "intervalCount": self.interval_count,
            "maxLength": self.max_length,
            "medianLength": self.median_length,
            "mergedBases": self.merged_bases,
            "mergedIntervalCount": self.merged_interval_count,
            "minLength": self.min_length,
            "totalBases": self.total_bases,
        }


@dataclass(frozen=True)
class ChromVcfStats:
    """Per-chromosome exact variant summary in :class:`VcfStatsResult`."""

    chrom: str
    record_count: int
    pass_count: int
    snp_count: int
    ts_count: int
    tv_count: int
    indel_count: int
    mnp_count: int
    multiallelic_count: int
    other_count: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ChromVcfStats:
        return cls(
            chrom=_require_str(data, "chrom"),
            record_count=_require_int(data, "recordCount"),
            pass_count=_require_int(data, "passCount"),
            snp_count=_require_int(data, "snpCount"),
            ts_count=_require_int(data, "tsCount"),
            tv_count=_require_int(data, "tvCount"),
            indel_count=_require_int(data, "indelCount"),
            mnp_count=_require_int(data, "mnpCount"),
            multiallelic_count=_require_int(data, "multiallelicCount"),
            other_count=_require_int(data, "otherCount"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "chrom": self.chrom,
            "indelCount": self.indel_count,
            "mnpCount": self.mnp_count,
            "multiallelicCount": self.multiallelic_count,
            "otherCount": self.other_count,
            "passCount": self.pass_count,
            "recordCount": self.record_count,
            "snpCount": self.snp_count,
            "tsCount": self.ts_count,
            "tvCount": self.tv_count,
        }


@dataclass(frozen=True)
class VcfStatsResult:
    """Exact result of ``moonwater.vcf-stats`` v0.1.0."""

    sample_count: int
    chrom_count: int
    chromosomes: tuple[ChromVcfStats, ...]
    record_count: int
    pass_count: int
    snp_count: int
    ts_count: int
    tv_count: int
    indel_count: int
    mnp_count: int
    multiallelic_count: int
    other_count: int
    bnd_count: int | None = None
    sv_type_counts: dict[str, int] | None = None

    @property
    def ti_tv_ratio(self) -> float | None:
        """Derived ratio ``ts_count / tv_count`` (outside canonical JSON)."""
        if self.tv_count == 0:
            return None
        return self.ts_count / self.tv_count

    @property
    def pass_rate(self) -> float | None:
        """Derived ratio ``pass_count / record_count`` (outside canonical JSON)."""
        if self.record_count == 0:
            return None
        return self.pass_count / self.record_count

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> VcfStatsResult:
        raw_chroms = data["chromosomes"]
        if not isinstance(raw_chroms, list):
            raise TypeError(f"expected list for 'chromosomes', got {type(raw_chroms).__name__}")
        bnd_count = _require_int(data, "bndCount") if "bndCount" in data else None
        sv_type_counts: dict[str, int] | None = None
        if "svTypeCounts" in data:
            raw_sv = data["svTypeCounts"]
            if not isinstance(raw_sv, Mapping):
                raise TypeError(
                    f"expected mapping for 'svTypeCounts', got {type(raw_sv).__name__}"
                )
            sv_type_counts = {str(k): int(v) for k, v in raw_sv.items()}
        return cls(
            sample_count=_require_int(data, "sampleCount"),
            chrom_count=_require_int(data, "chromCount"),
            chromosomes=tuple(ChromVcfStats.from_dict(item) for item in raw_chroms),
            record_count=_require_int(data, "recordCount"),
            pass_count=_require_int(data, "passCount"),
            snp_count=_require_int(data, "snpCount"),
            ts_count=_require_int(data, "tsCount"),
            tv_count=_require_int(data, "tvCount"),
            indel_count=_require_int(data, "indelCount"),
            mnp_count=_require_int(data, "mnpCount"),
            multiallelic_count=_require_int(data, "multiallelicCount"),
            other_count=_require_int(data, "otherCount"),
            bnd_count=bnd_count,
            sv_type_counts=sv_type_counts,
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "chromCount": self.chrom_count,
            "chromosomes": [entry.to_dict() for entry in self.chromosomes],
            "indelCount": self.indel_count,
            "mnpCount": self.mnp_count,
            "multiallelicCount": self.multiallelic_count,
            "otherCount": self.other_count,
            "passCount": self.pass_count,
            "recordCount": self.record_count,
            "sampleCount": self.sample_count,
            "snpCount": self.snp_count,
            "tsCount": self.ts_count,
            "tvCount": self.tv_count,
        }
        if self.bnd_count is not None:
            out["bndCount"] = self.bnd_count
        if self.sv_type_counts is not None:
            out["svTypeCounts"] = dict(self.sv_type_counts)
        return out


@dataclass(frozen=True)
class VcfConcordanceChromStat:
    """Per-chromosome exact concordance breakdown in :class:`VcfConcordanceResult`."""

    chrom: str
    true_positives: int
    false_positives: int
    false_negatives: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> VcfConcordanceChromStat:
        return cls(
            chrom=_require_str(data, "chrom"),
            true_positives=_require_int(data, "truePositives"),
            false_positives=_require_int(data, "falsePositives"),
            false_negatives=_require_int(data, "falseNegatives"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "chrom": self.chrom,
            "falseNegatives": self.false_negatives,
            "falsePositives": self.false_positives,
            "truePositives": self.true_positives,
        }


@dataclass(frozen=True)
class VcfConcordanceGenotypeStats:
    """Single-sample genotype concordance breakdown in :class:`VcfConcordanceResult`."""

    compared: int
    concordant: int
    discordant: int
    missing: int
    concordance_rate: float | None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> VcfConcordanceGenotypeStats:
        return cls(
            compared=_require_int(data, "compared"),
            concordant=_require_int(data, "concordant"),
            discordant=_require_int(data, "discordant"),
            missing=_require_int(data, "missing"),
            concordance_rate=_optional_float(data, "concordanceRate"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "compared": self.compared,
            "concordanceRate": self.concordance_rate,
            "concordant": self.concordant,
            "discordant": self.discordant,
            "missing": self.missing,
        }


@dataclass(frozen=True)
class VcfConcordanceResult:
    """Exact result of ``moonwater.vcf-concordance`` v0.1.0."""

    match_mode: ConcordanceMatchMode
    truth_count: int
    query_count: int
    true_positives: int
    false_positives: int
    false_negatives: int
    precision: float | None
    recall: float | None
    f1: float | None
    by_chrom: tuple[VcfConcordanceChromStat, ...]
    genotype_stats: VcfConcordanceGenotypeStats | None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> VcfConcordanceResult:
        raw_by_chrom = data["byChrom"]
        if not isinstance(raw_by_chrom, list):
            raise TypeError(f"expected list for 'byChrom', got {type(raw_by_chrom).__name__}")
        raw_gt = data["genotypeStats"]
        if raw_gt is None:
            genotype_stats = None
        elif isinstance(raw_gt, Mapping):
            genotype_stats = VcfConcordanceGenotypeStats.from_dict(raw_gt)
        else:
            raise TypeError(
                f"expected mapping or None for 'genotypeStats', got {type(raw_gt).__name__}"
            )
        return cls(
            match_mode=_require_str(data, "matchMode"),  # type: ignore[arg-type]
            truth_count=_require_int(data, "truthCount"),
            query_count=_require_int(data, "queryCount"),
            true_positives=_require_int(data, "truePositives"),
            false_positives=_require_int(data, "falsePositives"),
            false_negatives=_require_int(data, "falseNegatives"),
            precision=_optional_float(data, "precision"),
            recall=_optional_float(data, "recall"),
            f1=_optional_float(data, "f1"),
            by_chrom=tuple(VcfConcordanceChromStat.from_dict(item) for item in raw_by_chrom),
            genotype_stats=genotype_stats,
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "byChrom": [entry.to_dict() for entry in self.by_chrom],
            "f1": self.f1,
            "falseNegatives": self.false_negatives,
            "falsePositives": self.false_positives,
            "genotypeStats": (
                self.genotype_stats.to_dict() if self.genotype_stats is not None else None
            ),
            "matchMode": self.match_mode,
            "precision": self.precision,
            "queryCount": self.query_count,
            "recall": self.recall,
            "truePositives": self.true_positives,
            "truthCount": self.truth_count,
        }


@dataclass(frozen=True)
class GffFeatureTypeCount:
    """Per-feature-type record count in :class:`GffStatsResult`."""

    feature_type: str
    count: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> GffFeatureTypeCount:
        return cls(
            feature_type=_require_str(data, "featureType"),
            count=_require_int(data, "count"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "count": self.count,
            "featureType": self.feature_type,
        }


@dataclass(frozen=True)
class GffSeqidStat:
    """Per-``seqid`` exact annotation summary in :class:`GffStatsResult`."""

    seqid: str
    record_count: int
    total_span_bases: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> GffSeqidStat:
        return cls(
            seqid=_require_str(data, "seqid"),
            record_count=_require_int(data, "recordCount"),
            total_span_bases=_require_int(data, "totalSpanBases"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "recordCount": self.record_count,
            "seqid": self.seqid,
            "totalSpanBases": self.total_span_bases,
        }


@dataclass(frozen=True)
class GffStrandCounts:
    """Exact strand counts (``-``, ``+``, ``?``, ``.``) in :class:`GffStatsResult`."""

    minus: int
    plus: int
    unknown: int
    unstranded: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> GffStrandCounts:
        return cls(
            minus=_require_int(data, "minus"),
            plus=_require_int(data, "plus"),
            unknown=_require_int(data, "unknown"),
            unstranded=_require_int(data, "unstranded"),
        )

    def to_dict(self) -> dict[str, int]:
        return {
            "minus": self.minus,
            "plus": self.plus,
            "unknown": self.unknown,
            "unstranded": self.unstranded,
        }


@dataclass(frozen=True)
class GffStatsResult:
    """Exact result of ``moonwater.gff-stats`` v0.1.0."""

    feature_type_counts: tuple[GffFeatureTypeCount, ...]
    record_count: int
    seqid_count: int
    seqids: tuple[GffSeqidStat, ...]
    strand_counts: GffStrandCounts
    total_span_bases: int
    min_length: int | None
    median_length: int | None
    max_length: int | None

    @property
    def mean_length(self) -> float | None:
        """Derived ratio ``total_span_bases / record_count`` (outside canonical JSON)."""
        if self.record_count == 0:
            return None
        return self.total_span_bases / self.record_count

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> GffStatsResult:
        raw_ft = data["featureTypeCounts"]
        if not isinstance(raw_ft, list):
            raise TypeError(f"expected list for 'featureTypeCounts', got {type(raw_ft).__name__}")
        raw_seqids = data["seqids"]
        if not isinstance(raw_seqids, list):
            raise TypeError(f"expected list for 'seqids', got {type(raw_seqids).__name__}")
        raw_strands = data["strandCounts"]
        if not isinstance(raw_strands, Mapping):
            raise TypeError(
                f"expected mapping for 'strandCounts', got {type(raw_strands).__name__}"
            )
        return cls(
            feature_type_counts=tuple(GffFeatureTypeCount.from_dict(item) for item in raw_ft),
            record_count=_require_int(data, "recordCount"),
            seqid_count=_require_int(data, "seqidCount"),
            seqids=tuple(GffSeqidStat.from_dict(item) for item in raw_seqids),
            strand_counts=GffStrandCounts.from_dict(raw_strands),
            total_span_bases=_require_int(data, "totalSpanBases"),
            min_length=_optional_int(data, "minLength"),
            median_length=_optional_int(data, "medianLength"),
            max_length=_optional_int(data, "maxLength"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "featureTypeCounts": [entry.to_dict() for entry in self.feature_type_counts],
            "maxLength": self.max_length,
            "medianLength": self.median_length,
            "minLength": self.min_length,
            "recordCount": self.record_count,
            "seqidCount": self.seqid_count,
            "seqids": [entry.to_dict() for entry in self.seqids],
            "strandCounts": self.strand_counts.to_dict(),
            "totalSpanBases": self.total_span_bases,
        }


@dataclass(frozen=True)
class BamHeaderInfo:
    """Exact BAM header and BGZF EOF metadata in :class:`BamStatsResult`."""

    bgzf_eof_present: bool
    header_text_bytes: int
    reference_count: int
    sort_order: str | None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamHeaderInfo:
        return cls(
            bgzf_eof_present=_require_bool(data, "bgzfEofPresent"),
            header_text_bytes=_require_int(data, "headerTextBytes"),
            reference_count=_require_int(data, "referenceCount"),
            sort_order=_optional_str(data, "sortOrder"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "bgzfEofPresent": self.bgzf_eof_present,
            "headerTextBytes": self.header_text_bytes,
            "referenceCount": self.reference_count,
            "sortOrder": self.sort_order,
        }


@dataclass(frozen=True)
class BamFlagCounts:
    """Exact ``samtools flagstat``-compatible counters for QC-pass or QC-fail records."""

    duplicates: int
    mapped: int
    paired: int
    primary: int
    primary_duplicates: int
    primary_mapped: int
    properly_paired: int
    read1: int
    read2: int
    secondary: int
    singletons: int
    supplementary: int
    total: int
    with_itself_and_mate_mapped: int
    with_mate_mapped_to_different_chr: int
    with_mate_mapped_to_different_chr_mapq_ge5: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamFlagCounts:
        return cls(
            duplicates=_require_int(data, "duplicates"),
            mapped=_require_int(data, "mapped"),
            paired=_require_int(data, "paired"),
            primary=_require_int(data, "primary"),
            primary_duplicates=_require_int(data, "primaryDuplicates"),
            primary_mapped=_require_int(data, "primaryMapped"),
            properly_paired=_require_int(data, "properlyPaired"),
            read1=_require_int(data, "read1"),
            read2=_require_int(data, "read2"),
            secondary=_require_int(data, "secondary"),
            singletons=_require_int(data, "singletons"),
            supplementary=_require_int(data, "supplementary"),
            total=_require_int(data, "total"),
            with_itself_and_mate_mapped=_require_int(data, "withItselfAndMateMapped"),
            with_mate_mapped_to_different_chr=_require_int(data, "withMateMappedToDifferentChr"),
            with_mate_mapped_to_different_chr_mapq_ge5=_require_int(
                data, "withMateMappedToDifferentChrMapqGe5"
            ),
        )

    def to_dict(self) -> dict[str, int]:
        return {
            "duplicates": self.duplicates,
            "mapped": self.mapped,
            "paired": self.paired,
            "primary": self.primary,
            "primaryDuplicates": self.primary_duplicates,
            "primaryMapped": self.primary_mapped,
            "properlyPaired": self.properly_paired,
            "read1": self.read1,
            "read2": self.read2,
            "secondary": self.secondary,
            "singletons": self.singletons,
            "supplementary": self.supplementary,
            "total": self.total,
            "withItselfAndMateMapped": self.with_itself_and_mate_mapped,
            "withMateMappedToDifferentChr": self.with_mate_mapped_to_different_chr,
            "withMateMappedToDifferentChrMapqGe5": self.with_mate_mapped_to_different_chr_mapq_ge5,
        }


@dataclass(frozen=True)
class BamReadLengthStats:
    """Exact read-length summary across all BAM records in :class:`BamStatsResult`."""

    max: int | None
    min: int | None
    total_bases: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamReadLengthStats:
        return cls(
            max=_optional_int(data, "max"),
            min=_optional_int(data, "min"),
            total_bases=_require_int(data, "totalBases"),
        )

    def to_dict(self) -> dict[str, int | None]:
        return {
            "max": self.max,
            "min": self.min,
            "totalBases": self.total_bases,
        }


@dataclass(frozen=True)
class BamMapqStats:
    """Exact mapping-quality summary across all mapped BAM records in :class:`BamStatsResult`."""

    mapped_count: int
    mapq0_count: int
    mapq255_unavailable_count: int
    mapq_ge20_count: int
    mapq_ge30_count: int
    max: int | None
    min: int | None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamMapqStats:
        return cls(
            mapped_count=_require_int(data, "mappedCount"),
            mapq0_count=_require_int(data, "mapq0Count"),
            mapq255_unavailable_count=_require_int(data, "mapq255UnavailableCount"),
            mapq_ge20_count=_require_int(data, "mapqGe20Count"),
            mapq_ge30_count=_require_int(data, "mapqGe30Count"),
            max=_optional_int(data, "max"),
            min=_optional_int(data, "min"),
        )

    def to_dict(self) -> dict[str, int | None]:
        return {
            "mappedCount": self.mapped_count,
            "mapq0Count": self.mapq0_count,
            "mapq255UnavailableCount": self.mapq255_unavailable_count,
            "mapqGe20Count": self.mapq_ge20_count,
            "mapqGe30Count": self.mapq_ge30_count,
            "max": self.max,
            "min": self.min,
        }


@dataclass(frozen=True)
class BamCigarOps:
    """Exact CIGAR operation base-length totals across all nine SAMv1 operations."""

    d: int
    h: int
    i: int
    m: int
    n: int
    p: int
    s: int
    x: int
    eq: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamCigarOps:
        return cls(
            d=_require_int(data, "D"),
            h=_require_int(data, "H"),
            i=_require_int(data, "I"),
            m=_require_int(data, "M"),
            n=_require_int(data, "N"),
            p=_require_int(data, "P"),
            s=_require_int(data, "S"),
            x=_require_int(data, "X"),
            eq=_require_int(data, "eq"),
        )

    def to_dict(self) -> dict[str, int]:
        return {
            "D": self.d,
            "H": self.h,
            "I": self.i,
            "M": self.m,
            "N": self.n,
            "P": self.p,
            "S": self.s,
            "X": self.x,
            "eq": self.eq,
        }


@dataclass(frozen=True)
class BamReferenceStat:
    """Per-reference exact mapped/unmapped alignment counts (``samtools idxstats`` parity)."""

    length: int
    mapped: int
    name: str
    unmapped: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamReferenceStat:
        return cls(
            length=_require_int(data, "length"),
            mapped=_require_int(data, "mapped"),
            name=_require_str(data, "name"),
            unmapped=_require_int(data, "unmapped"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "length": self.length,
            "mapped": self.mapped,
            "name": self.name,
            "unmapped": self.unmapped,
        }


@dataclass(frozen=True)
class BamStatsResult:
    """Exact result of ``moonwater.bam-stats`` v0.1.0."""

    cigar_ops: BamCigarOps
    header: BamHeaderInfo
    mapq: BamMapqStats
    qc_fail: BamFlagCounts
    qc_pass: BamFlagCounts
    read_length: BamReadLengthStats
    references: tuple[BamReferenceStat, ...]
    unplaced_unmapped: int

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamStatsResult:
        raw_cigar = data["cigarOps"]
        if not isinstance(raw_cigar, Mapping):
            raise TypeError(f"expected mapping for 'cigarOps', got {type(raw_cigar).__name__}")
        raw_header = data["header"]
        if not isinstance(raw_header, Mapping):
            raise TypeError(f"expected mapping for 'header', got {type(raw_header).__name__}")
        raw_mapq = data["mapq"]
        if not isinstance(raw_mapq, Mapping):
            raise TypeError(f"expected mapping for 'mapq', got {type(raw_mapq).__name__}")
        raw_qc_fail = data["qcFail"]
        if not isinstance(raw_qc_fail, Mapping):
            raise TypeError(f"expected mapping for 'qcFail', got {type(raw_qc_fail).__name__}")
        raw_qc_pass = data["qcPass"]
        if not isinstance(raw_qc_pass, Mapping):
            raise TypeError(f"expected mapping for 'qcPass', got {type(raw_qc_pass).__name__}")
        raw_read_len = data["readLength"]
        if not isinstance(raw_read_len, Mapping):
            raise TypeError(f"expected mapping for 'readLength', got {type(raw_read_len).__name__}")
        raw_refs = data["references"]
        if not isinstance(raw_refs, list):
            raise TypeError(f"expected list for 'references', got {type(raw_refs).__name__}")
        return cls(
            cigar_ops=BamCigarOps.from_dict(raw_cigar),
            header=BamHeaderInfo.from_dict(raw_header),
            mapq=BamMapqStats.from_dict(raw_mapq),
            qc_fail=BamFlagCounts.from_dict(raw_qc_fail),
            qc_pass=BamFlagCounts.from_dict(raw_qc_pass),
            read_length=BamReadLengthStats.from_dict(raw_read_len),
            references=tuple(BamReferenceStat.from_dict(item) for item in raw_refs),
            unplaced_unmapped=_require_int(data, "unplacedUnmapped"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "cigarOps": self.cigar_ops.to_dict(),
            "header": self.header.to_dict(),
            "mapq": self.mapq.to_dict(),
            "qcFail": self.qc_fail.to_dict(),
            "qcPass": self.qc_pass.to_dict(),
            "readLength": self.read_length.to_dict(),
            "references": [entry.to_dict() for entry in self.references],
            "unplacedUnmapped": self.unplaced_unmapped,
        }


@dataclass(frozen=True)
class BamDepthThreshold:
    """Global coverage depth threshold summary in :class:`BamDepthResult`."""

    depth: int
    bases_at_least: int
    fraction_at_least: str | None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamDepthThreshold:
        return cls(
            depth=_require_int(data, "depth"),
            bases_at_least=_require_int(data, "basesAtLeast"),
            fraction_at_least=_optional_str(data, "fractionAtLeast"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "basesAtLeast": self.bases_at_least,
            "depth": self.depth,
            "fractionAtLeast": self.fraction_at_least,
        }


@dataclass(frozen=True)
class BamDepthTarget:
    """Per-target exact coverage depth summary in :class:`BamDepthResult`."""

    chrom: str
    start: int
    end: int
    length: int
    name: str | None
    total_base_depth: int
    min_depth: int
    max_depth: int
    mean_depth: str
    bases_at_least: dict[str, int]

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamDepthTarget:
        raw_bal = data["basesAtLeast"]
        if not isinstance(raw_bal, Mapping):
            raise TypeError(
                f"expected mapping for 'basesAtLeast', got {type(raw_bal).__name__}"
            )
        bases_at_least: dict[str, int] = {}
        for key in sorted(raw_bal.keys()):
            if not isinstance(key, str):
                raise TypeError(
                    f"expected str key in 'basesAtLeast', got {type(key).__name__}"
                )
            bases_at_least[key] = _require_int(raw_bal, key)
        return cls(
            chrom=_require_str(data, "chrom"),
            start=_require_int(data, "start"),
            end=_require_int(data, "end"),
            length=_require_int(data, "length"),
            name=_optional_str(data, "name"),
            total_base_depth=_require_int(data, "totalBaseDepth"),
            min_depth=_require_int(data, "minDepth"),
            max_depth=_require_int(data, "maxDepth"),
            mean_depth=_require_str(data, "meanDepth"),
            bases_at_least=bases_at_least,
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "basesAtLeast": {
                key: self.bases_at_least[key] for key in sorted(self.bases_at_least)
            },
            "chrom": self.chrom,
            "end": self.end,
            "length": self.length,
            "maxDepth": self.max_depth,
            "meanDepth": self.mean_depth,
            "minDepth": self.min_depth,
            "name": self.name,
            "start": self.start,
            "totalBaseDepth": self.total_base_depth,
        }


@dataclass(frozen=True)
class BamDepthDropoutTarget:
    """One exon/target interval falling below ``dropoutDepth`` in :class:`BamDepthResult`."""

    index: int
    chrom: str
    start: int
    end: int
    name: str | None
    min_depth: int
    mean_depth: str

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamDepthDropoutTarget:
        return cls(
            index=_require_int(data, "index"),
            chrom=_require_str(data, "chrom"),
            start=_require_int(data, "start"),
            end=_require_int(data, "end"),
            name=_optional_str(data, "name"),
            min_depth=_require_int(data, "minDepth"),
            mean_depth=_require_str(data, "meanDepth"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "chrom": self.chrom,
            "end": self.end,
            "index": self.index,
            "meanDepth": self.mean_depth,
            "minDepth": self.min_depth,
            "name": self.name,
            "start": self.start,
        }


@dataclass(frozen=True)
class BamDepthResult:
    """Exact result of ``moonwater.bam-depth``."""

    bgzf_eof_present: bool
    target_count: int
    total_target_bases: int
    total_base_depth: int
    mean_depth: str | None
    thresholds: tuple[BamDepthThreshold, ...]
    targets: tuple[BamDepthTarget, ...]
    eligible_mapped_reads: int | None = None
    on_target_reads: int | None = None
    on_target_read_fraction: str | None = None
    dropout_depth: int | None = None
    dropout_target_count: int | None = None
    dropout_targets: tuple[BamDepthDropoutTarget, ...] | None = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamDepthResult:
        raw_thresholds = data["thresholds"]
        if not isinstance(raw_thresholds, list):
            raise TypeError(
                f"expected list for 'thresholds', got {type(raw_thresholds).__name__}"
            )
        raw_targets = data["targets"]
        if not isinstance(raw_targets, list):
            raise TypeError(
                f"expected list for 'targets', got {type(raw_targets).__name__}"
            )
        dropout_targets: tuple[BamDepthDropoutTarget, ...] | None = None
        if "dropoutTargets" in data:
            raw_drop = data["dropoutTargets"]
            if not isinstance(raw_drop, list):
                raise TypeError(
                    f"expected list for 'dropoutTargets', got {type(raw_drop).__name__}"
                )
            dropout_targets = tuple(
                BamDepthDropoutTarget.from_dict(item) for item in raw_drop
            )
        return cls(
            bgzf_eof_present=_require_bool(data, "bgzfEofPresent"),
            target_count=_require_int(data, "targetCount"),
            total_target_bases=_require_int(data, "totalTargetBases"),
            total_base_depth=_require_int(data, "totalBaseDepth"),
            mean_depth=_optional_str(data, "meanDepth"),
            thresholds=tuple(
                BamDepthThreshold.from_dict(item) for item in raw_thresholds
            ),
            targets=tuple(BamDepthTarget.from_dict(item) for item in raw_targets),
            eligible_mapped_reads=_require_int(data, "eligibleMappedReads")
            if "eligibleMappedReads" in data
            else None,
            on_target_reads=_require_int(data, "onTargetReads")
            if "onTargetReads" in data
            else None,
            on_target_read_fraction=_optional_str(data, "onTargetReadFraction")
            if "onTargetReadFraction" in data
            else None,
            dropout_depth=_require_int(data, "dropoutDepth")
            if "dropoutDepth" in data
            else None,
            dropout_target_count=_require_int(data, "dropoutTargetCount")
            if "dropoutTargetCount" in data
            else None,
            dropout_targets=dropout_targets,
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "bgzfEofPresent": self.bgzf_eof_present,
            "meanDepth": self.mean_depth,
            "targetCount": self.target_count,
            "targets": [entry.to_dict() for entry in self.targets],
            "thresholds": [entry.to_dict() for entry in self.thresholds],
            "totalBaseDepth": self.total_base_depth,
            "totalTargetBases": self.total_target_bases,
        }
        if self.eligible_mapped_reads is not None:
            out["dropoutDepth"] = self.dropout_depth
            out["dropoutTargetCount"] = self.dropout_target_count
            out["dropoutTargets"] = (
                [entry.to_dict() for entry in self.dropout_targets]
                if self.dropout_targets is not None
                else []
            )
            out["eligibleMappedReads"] = self.eligible_mapped_reads
            out["onTargetReadFraction"] = self.on_target_read_fraction
            out["onTargetReads"] = self.on_target_reads
            return dict(sorted(out.items()))
        return out


@dataclass(frozen=True)
class BamChimericCandidate:
    """One clustered chimeric / gene-fusion candidate in :class:`BamChimericResult`."""

    chrom_5p: str
    bp_5p: int
    bp_5p_min: int
    bp_5p_max: int
    strand_5p: str
    gene_5p: str | None
    chrom_3p: str
    bp_3p: int
    bp_3p_min: int
    bp_3p_max: int
    strand_3p: str
    gene_3p: str | None
    fusion_name: str | None
    event_type: str
    supporting_reads: int
    forward_reads: int
    reverse_reads: int
    mean_mapq_5p: str
    mean_mapq_3p: str
    mean_aligned_bases_5p: str
    mean_aligned_bases_3p: str

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamChimericCandidate:
        return cls(
            chrom_5p=_require_str(data, "chrom5p"),
            bp_5p=_require_int(data, "bp5p"),
            bp_5p_min=_require_int(data, "bp5pMin"),
            bp_5p_max=_require_int(data, "bp5pMax"),
            strand_5p=_require_str(data, "strand5p"),
            gene_5p=_optional_str(data, "gene5p"),
            chrom_3p=_require_str(data, "chrom3p"),
            bp_3p=_require_int(data, "bp3p"),
            bp_3p_min=_require_int(data, "bp3pMin"),
            bp_3p_max=_require_int(data, "bp3pMax"),
            strand_3p=_require_str(data, "strand3p"),
            gene_3p=_optional_str(data, "gene3p"),
            fusion_name=_optional_str(data, "fusionName"),
            event_type=_require_str(data, "eventType"),
            supporting_reads=_require_int(data, "supportingReads"),
            forward_reads=_require_int(data, "forwardReads"),
            reverse_reads=_require_int(data, "reverseReads"),
            mean_mapq_5p=_require_str(data, "meanMapq5p"),
            mean_mapq_3p=_require_str(data, "meanMapq3p"),
            mean_aligned_bases_5p=_require_str(data, "meanAlignedBases5p"),
            mean_aligned_bases_3p=_require_str(data, "meanAlignedBases3p"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "bp3p": self.bp_3p,
            "bp3pMax": self.bp_3p_max,
            "bp3pMin": self.bp_3p_min,
            "bp5p": self.bp_5p,
            "bp5pMax": self.bp_5p_max,
            "bp5pMin": self.bp_5p_min,
            "chrom3p": self.chrom_3p,
            "chrom5p": self.chrom_5p,
            "eventType": self.event_type,
            "forwardReads": self.forward_reads,
            "fusionName": self.fusion_name,
            "gene3p": self.gene_3p,
            "gene5p": self.gene_5p,
            "meanAlignedBases3p": self.mean_aligned_bases_3p,
            "meanAlignedBases5p": self.mean_aligned_bases_5p,
            "meanMapq3p": self.mean_mapq_3p,
            "meanMapq5p": self.mean_mapq_5p,
            "reverseReads": self.reverse_reads,
            "strand3p": self.strand_3p,
            "strand5p": self.strand_5p,
            "supportingReads": self.supporting_reads,
        }


@dataclass(frozen=True)
class BamChimericResult:
    """Exact result of ``moonwater.bam-chimeric`` v0.1.0."""

    bgzf_eof_present: bool
    gene_count: int
    records_scanned: int
    eligible_records: int
    chimeric_reads: int
    junctions_observed: int
    candidate_count: int
    candidates: tuple[BamChimericCandidate, ...]

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamChimericResult:
        raw_candidates = data["candidates"]
        if not isinstance(raw_candidates, list):
            raise TypeError(
                f"expected list for 'candidates', got {type(raw_candidates).__name__}"
            )
        return cls(
            bgzf_eof_present=_require_bool(data, "bgzfEofPresent"),
            gene_count=_require_int(data, "geneCount"),
            records_scanned=_require_int(data, "recordsScanned"),
            eligible_records=_require_int(data, "eligibleRecords"),
            chimeric_reads=_require_int(data, "chimericReads"),
            junctions_observed=_require_int(data, "junctionsObserved"),
            candidate_count=_require_int(data, "candidateCount"),
            candidates=tuple(
                BamChimericCandidate.from_dict(item) for item in raw_candidates
            ),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "bgzfEofPresent": self.bgzf_eof_present,
            "candidateCount": self.candidate_count,
            "candidates": [c.to_dict() for c in self.candidates],
            "chimericReads": self.chimeric_reads,
            "eligibleRecords": self.eligible_records,
            "geneCount": self.gene_count,
            "junctionsObserved": self.junctions_observed,
            "recordsScanned": self.records_scanned,
        }


@dataclass(frozen=True)
class BamAlleleCountsSite:
    """Per-site exact allele count summary in :class:`BamAlleleCountsResult`."""

    chrom: str
    pos: int
    ref: str
    alt: str
    a: int
    c: int
    g: int
    t: int
    n: int
    del_count: int
    depth: int
    ref_count: int
    alt_count: int
    other_count: int
    alt_fraction: str | None
    maf: str | None
    a_forward: int | None = None
    a_reverse: int | None = None
    c_forward: int | None = None
    c_reverse: int | None = None
    g_forward: int | None = None
    g_reverse: int | None = None
    t_forward: int | None = None
    t_reverse: int | None = None
    ref_forward: int | None = None
    ref_reverse: int | None = None
    alt_forward: int | None = None
    alt_reverse: int | None = None
    alt_forward_fraction: str | None = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamAlleleCountsSite:
        has_strand = "aForward" in data
        return cls(
            chrom=_require_str(data, "chrom"),
            pos=_require_int(data, "pos"),
            ref=_require_str(data, "ref"),
            alt=_require_str(data, "alt"),
            a=_require_int(data, "a"),
            c=_require_int(data, "c"),
            g=_require_int(data, "g"),
            t=_require_int(data, "t"),
            n=_require_int(data, "n"),
            del_count=_require_int(data, "del"),
            depth=_require_int(data, "depth"),
            ref_count=_require_int(data, "refCount"),
            alt_count=_require_int(data, "altCount"),
            other_count=_require_int(data, "otherCount"),
            alt_fraction=_optional_str(data, "altFraction"),
            maf=_optional_str(data, "maf"),
            a_forward=_require_int(data, "aForward") if has_strand else None,
            a_reverse=_require_int(data, "aReverse") if has_strand else None,
            c_forward=_require_int(data, "cForward") if has_strand else None,
            c_reverse=_require_int(data, "cReverse") if has_strand else None,
            g_forward=_require_int(data, "gForward") if has_strand else None,
            g_reverse=_require_int(data, "gReverse") if has_strand else None,
            t_forward=_require_int(data, "tForward") if has_strand else None,
            t_reverse=_require_int(data, "tReverse") if has_strand else None,
            ref_forward=_require_int(data, "refForward") if has_strand else None,
            ref_reverse=_require_int(data, "refReverse") if has_strand else None,
            alt_forward=_require_int(data, "altForward") if has_strand else None,
            alt_reverse=_require_int(data, "altReverse") if has_strand else None,
            alt_forward_fraction=_optional_str(data, "altForwardFraction")
            if has_strand
            else None,
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "a": self.a,
            "alt": self.alt,
            "altCount": self.alt_count,
            "altFraction": self.alt_fraction,
            "c": self.c,
            "chrom": self.chrom,
            "del": self.del_count,
            "depth": self.depth,
            "g": self.g,
            "maf": self.maf,
            "n": self.n,
            "otherCount": self.other_count,
            "pos": self.pos,
            "ref": self.ref,
            "refCount": self.ref_count,
            "t": self.t,
        }
        if self.a_forward is not None:
            out["aForward"] = self.a_forward
            out["aReverse"] = self.a_reverse
            out["altForward"] = self.alt_forward
            out["altForwardFraction"] = self.alt_forward_fraction
            out["altReverse"] = self.alt_reverse
            out["cForward"] = self.c_forward
            out["cReverse"] = self.c_reverse
            out["gForward"] = self.g_forward
            out["gReverse"] = self.g_reverse
            out["refForward"] = self.ref_forward
            out["refReverse"] = self.ref_reverse
            out["tForward"] = self.t_forward
            out["tReverse"] = self.t_reverse
            return dict(sorted(out.items()))
        return out


@dataclass(frozen=True)
class BamAlleleCountsResult:
    """Exact result of ``moonwater.bam-allele-counts``."""

    bgzf_eof_present: bool
    site_count: int
    covered_site_count: int
    skipped_non_snp_count: int
    total_evaluated_depth: int
    sites: tuple[BamAlleleCountsSite, ...]

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> BamAlleleCountsResult:
        raw_sites = data["sites"]
        if not isinstance(raw_sites, list):
            raise TypeError(
                f"expected list for 'sites', got {type(raw_sites).__name__}"
            )
        return cls(
            bgzf_eof_present=_require_bool(data, "bgzfEofPresent"),
            site_count=_require_int(data, "siteCount"),
            covered_site_count=_require_int(data, "coveredSiteCount"),
            skipped_non_snp_count=_require_int(data, "skippedNonSnpCount"),
            total_evaluated_depth=_require_int(data, "totalEvaluatedDepth"),
            sites=tuple(BamAlleleCountsSite.from_dict(item) for item in raw_sites),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "bgzfEofPresent": self.bgzf_eof_present,
            "coveredSiteCount": self.covered_site_count,
            "siteCount": self.site_count,
            "sites": [entry.to_dict() for entry in self.sites],
            "skippedNonSnpCount": self.skipped_non_snp_count,
            "totalEvaluatedDepth": self.total_evaluated_depth,
        }


@dataclass(frozen=True)
class AlleleConcordanceResult:
    """Exact result of ``moonwater.allele-concordance`` 0.1.0."""

    sample_a_site_count: int
    sample_b_site_count: int
    shared_sites: int
    low_depth_sites: int
    depth_passing_sites: int
    ambiguous_af_sites: int
    informative_sites: int
    exact_match_sites: int
    loh_compatible_sites: int
    opposite_hom_sites: int
    exact_concordance: str | None
    loh_aware_concordance: str | None
    opposite_hom_rate: str | None
    mean_abs_af_diff: str | None
    verdict: AlleleConcordanceVerdict

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> AlleleConcordanceResult:
        verdict = _require_str(data, "verdict")
        if verdict not in ("matched", "swapped_or_unrelated", "insufficient_sites"):
            raise ValueError(f"unexpected allele-concordance verdict: {verdict!r}")
        return cls(
            sample_a_site_count=_require_int(data, "sampleASiteCount"),
            sample_b_site_count=_require_int(data, "sampleBSiteCount"),
            shared_sites=_require_int(data, "sharedSites"),
            low_depth_sites=_require_int(data, "lowDepthSites"),
            depth_passing_sites=_require_int(data, "depthPassingSites"),
            ambiguous_af_sites=_require_int(data, "ambiguousAfSites"),
            informative_sites=_require_int(data, "informativeSites"),
            exact_match_sites=_require_int(data, "exactMatchSites"),
            loh_compatible_sites=_require_int(data, "lohCompatibleSites"),
            opposite_hom_sites=_require_int(data, "oppositeHomSites"),
            exact_concordance=_optional_str(data, "exactConcordance"),
            loh_aware_concordance=_optional_str(data, "lohAwareConcordance"),
            opposite_hom_rate=_optional_str(data, "oppositeHomRate"),
            mean_abs_af_diff=_optional_str(data, "meanAbsAfDiff"),
            verdict=cast(AlleleConcordanceVerdict, verdict),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "ambiguousAfSites": self.ambiguous_af_sites,
            "depthPassingSites": self.depth_passing_sites,
            "exactConcordance": self.exact_concordance,
            "exactMatchSites": self.exact_match_sites,
            "informativeSites": self.informative_sites,
            "lohAwareConcordance": self.loh_aware_concordance,
            "lohCompatibleSites": self.loh_compatible_sites,
            "lowDepthSites": self.low_depth_sites,
            "meanAbsAfDiff": self.mean_abs_af_diff,
            "oppositeHomRate": self.opposite_hom_rate,
            "oppositeHomSites": self.opposite_hom_sites,
            "sampleASiteCount": self.sample_a_site_count,
            "sampleBSiteCount": self.sample_b_site_count,
            "sharedSites": self.shared_sites,
            "verdict": self.verdict,
        }


@dataclass(frozen=True)
class StreamDigest:
    """Content-addressed SHA-256 digest and exact byte length of a stream (ADR-0008)."""

    bytes: int
    sha256: str

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> StreamDigest:
        return cls(
            bytes=_require_int(data, "bytes"),
            sha256=_require_str(data, "sha256"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "bytes": self.bytes,
            "sha256": self.sha256,
        }


@dataclass(frozen=True)
class ReceiptVerificationResult:
    """Canonical JSON verification report returned by ``moonwater verify-receipt --json`` (ADR-0008)."""

    schema_version: str
    kind: ReceiptKind
    verified: bool
    input_match: bool
    recomputed_match: bool
    output_match: bool | None
    inputs: dict[str, StreamDigest]
    output: StreamDigest
    tool_id: str | None = None
    tool_version: str | None = None
    recipe_id: str | None = None
    recipe_version: str | None = None
    recipe_sha256: str | None = None
    recipe_match: bool | None = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> ReceiptVerificationResult:
        raw_inputs = data["inputs"]
        if not isinstance(raw_inputs, Mapping):
            raise TypeError(f"expected mapping for 'inputs', got {type(raw_inputs).__name__}")
        inputs = {
            str(port): StreamDigest.from_dict(digest)
            for port, digest in sorted(raw_inputs.items())
        }
        raw_output = data["output"]
        if not isinstance(raw_output, Mapping):
            raise TypeError(f"expected mapping for 'output', got {type(raw_output).__name__}")

        raw_output_match = data["outputMatch"]
        if raw_output_match is not None and not isinstance(raw_output_match, bool):
            raise TypeError(
                f"expected bool or None for 'outputMatch', got {type(raw_output_match).__name__}"
            )

        kind = _require_str(data, "kind")
        tool_id: str | None = None
        tool_version: str | None = None
        recipe_id: str | None = None
        recipe_version: str | None = None
        recipe_sha256: str | None = None
        recipe_match: bool | None = None

        if kind == "tool":
            raw_tool = data["tool"]
            if not isinstance(raw_tool, Mapping):
                raise TypeError(f"expected mapping for 'tool', got {type(raw_tool).__name__}")
            tool_id = _require_str(raw_tool, "id")
            tool_version = _require_str(raw_tool, "version")
        elif kind == "recipe":
            raw_recipe = data["recipe"]
            if not isinstance(raw_recipe, Mapping):
                raise TypeError(f"expected mapping for 'recipe', got {type(raw_recipe).__name__}")
            recipe_id = _require_str(raw_recipe, "id")
            recipe_version = _require_str(raw_recipe, "version")
            recipe_sha256 = _require_str(raw_recipe, "sha256")
            recipe_match = _require_bool(data, "recipeMatch")
        else:
            raise ValueError(f"unsupported receipt verification kind: {kind!r}")

        return cls(
            schema_version=_require_str(data, "schemaVersion"),
            kind=kind,  # type: ignore[arg-type]
            verified=_require_bool(data, "verified"),
            input_match=_require_bool(data, "inputMatch"),
            recomputed_match=_require_bool(data, "recomputedMatch"),
            output_match=raw_output_match,
            inputs=inputs,
            output=StreamDigest.from_dict(raw_output),
            tool_id=tool_id,
            tool_version=tool_version,
            recipe_id=recipe_id,
            recipe_version=recipe_version,
            recipe_sha256=recipe_sha256,
            recipe_match=recipe_match,
        )

    def to_dict(self) -> dict[str, Any]:
        payload: dict[str, Any] = {
            "inputMatch": self.input_match,
            "inputs": {port: digest.to_dict() for port, digest in sorted(self.inputs.items())},
            "kind": self.kind,
            "output": self.output.to_dict(),
            "outputMatch": self.output_match,
            "recomputedMatch": self.recomputed_match,
            "schemaVersion": self.schema_version,
            "verified": self.verified,
        }
        if self.kind == "tool":
            payload["tool"] = {
                "id": self.tool_id,
                "version": self.tool_version,
            }
        else:
            payload["recipe"] = {
                "id": self.recipe_id,
                "sha256": self.recipe_sha256,
                "version": self.recipe_version,
            }
            payload["recipeMatch"] = self.recipe_match
        return payload


class ToolRefDict(TypedDict):
    id: str
    version: str


class RecipeStepCheckDict(TypedDict):
    id: str
    tool: str


class RecipeCheckResult(TypedDict):
    """Canonical JSON report returned by ``moonwater check-recipe --json``."""

    ok: bool
    composition: str
    recipe: ToolRefDict
    scientificValidation: str
    steps: list[RecipeStepCheckDict]


@dataclass(frozen=True)
class MlpPrediction:
    """Deterministic per-sample prediction emitted by ``moonwater.mlp-infer``."""

    sample_id: str
    logits: tuple[str, ...]
    probabilities: tuple[str, ...] | None
    predicted_index: int
    predicted_label: str | None
    abstained: bool | None = None
    abstention_reasons: tuple[str, ...] | None = None
    confidence: str | None = None
    covered_feature_count: int | None = None
    top_margin: str | None = None

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> MlpPrediction:
        raw_logits = data["logits"]
        if not isinstance(raw_logits, list) or not all(isinstance(v, str) for v in raw_logits):
            raise TypeError("expected list[str] for 'logits'")
        raw_probs = data["probabilities"]
        probs: tuple[str, ...] | None
        if raw_probs is None:
            probs = None
        elif isinstance(raw_probs, list) and all(isinstance(v, str) for v in raw_probs):
            probs = tuple(raw_probs)
        else:
            raise TypeError("expected list[str] or None for 'probabilities'")
        abstained: bool | None = None
        abstention_reasons: tuple[str, ...] | None = None
        confidence: str | None = None
        covered_feature_count: int | None = None
        top_margin: str | None = None
        if "abstained" in data:
            raw_abs = data["abstained"]
            if not isinstance(raw_abs, bool):
                raise TypeError("expected bool for 'abstained'")
            abstained = raw_abs
            raw_reasons = data["abstentionReasons"]
            if not isinstance(raw_reasons, list) or not all(
                isinstance(v, str) for v in raw_reasons
            ):
                raise TypeError("expected list[str] for 'abstentionReasons'")
            abstention_reasons = tuple(raw_reasons)
            confidence = _require_str(data, "confidence")
            covered_feature_count = _require_int(data, "coveredFeatureCount")
            top_margin = _require_str(data, "topMargin")
        return cls(
            sample_id=_require_str(data, "sampleId"),
            logits=tuple(raw_logits),
            probabilities=probs,
            predicted_index=_require_int(data, "predictedIndex"),
            predicted_label=_optional_str(data, "predictedLabel"),
            abstained=abstained,
            abstention_reasons=abstention_reasons,
            confidence=confidence,
            covered_feature_count=covered_feature_count,
            top_margin=top_margin,
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {}
        if self.abstained is not None:
            out["abstained"] = self.abstained
            out["abstentionReasons"] = list(self.abstention_reasons or ())
            out["confidence"] = self.confidence
            out["coveredFeatureCount"] = self.covered_feature_count
        out["logits"] = list(self.logits)
        out["predictedIndex"] = self.predicted_index
        out["predictedLabel"] = self.predicted_label
        out["probabilities"] = (
            list(self.probabilities) if self.probabilities is not None else None
        )
        out["sampleId"] = self.sample_id
        if self.abstained is not None:
            out["topMargin"] = self.top_margin
        return out


@dataclass(frozen=True)
class MlpInferResult:
    """Canonical JSON report emitted by ``moonwater.mlp-infer`` v1.0.0."""

    model_sha256: str
    input_dim: int
    output_dim: int
    output_activation: MlpOutputActivation
    class_labels: tuple[str, ...] | None
    sample_count: int
    predictions: tuple[MlpPrediction, ...]

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> MlpInferResult:
        raw_labels = data["classLabels"]
        labels: tuple[str, ...] | None
        if raw_labels is None:
            labels = None
        elif isinstance(raw_labels, list) and all(isinstance(v, str) for v in raw_labels):
            labels = tuple(raw_labels)
        else:
            raise TypeError("expected list[str] or None for 'classLabels'")
        raw_preds = data["predictions"]
        if not isinstance(raw_preds, list):
            raise TypeError("expected list for 'predictions'")
        out_act = _require_str(data, "outputActivation")
        if out_act not in ("none", "softmax", "sigmoid"):
            raise TypeError(f"unexpected outputActivation {out_act!r}")
        return cls(
            model_sha256=_require_str(data, "modelSha256"),
            input_dim=_require_int(data, "inputDim"),
            output_dim=_require_int(data, "outputDim"),
            output_activation=out_act,  # type: ignore[arg-type]
            class_labels=labels,
            sample_count=_require_int(data, "sampleCount"),
            predictions=tuple(MlpPrediction.from_dict(p) for p in raw_preds),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "classLabels": list(self.class_labels) if self.class_labels is not None else None,
            "inputDim": self.input_dim,
            "modelSha256": self.model_sha256,
            "outputActivation": self.output_activation,
            "outputDim": self.output_dim,
            "predictions": [p.to_dict() for p in self.predictions],
            "sampleCount": self.sample_count,
        }


@dataclass(frozen=True)
class DoctorCheck:
    """One offline self-check entry reported by ``moonwater doctor --json``."""

    name: str
    status: str
    detail: str

    @property
    def ok(self) -> bool:
        """Derived boolean matching the canonical JSON ``ok`` field."""
        return self.status == "ok"

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> DoctorCheck:
        ok_val = _require_bool(data, "ok")
        return cls(
            name=_require_str(data, "name"),
            status="ok" if ok_val else "error",
            detail=_require_str(data, "detail"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "detail": self.detail,
            "name": self.name,
            "ok": self.ok,
        }


@dataclass(frozen=True)
class DoctorResult:
    """Complete offline self-check report returned by ``moonwater doctor --json``."""

    version: str
    status: str
    tool_count: int
    scientific_validation: str
    checks: tuple[DoctorCheck, ...]

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> DoctorResult:
        raw_checks = data["checks"]
        if not isinstance(raw_checks, list):
            raise TypeError(
                f"expected list for 'checks', got {type(raw_checks).__name__}"
            )
        checks: list[DoctorCheck] = []
        for item in raw_checks:
            if not isinstance(item, Mapping):
                raise TypeError(
                    f"expected mapping for item in 'checks', got {type(item).__name__}"
                )
            checks.append(DoctorCheck.from_dict(item))
        return cls(
            version=_require_str(data, "version"),
            status=_require_str(data, "status"),
            tool_count=_require_int(data, "toolCount"),
            scientific_validation=_require_str(data, "scientificValidation"),
            checks=tuple(checks),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "checks": [check.to_dict() for check in self.checks],
            "scientificValidation": self.scientific_validation,
            "status": self.status,
            "toolCount": self.tool_count,
            "version": self.version,
        }


class VendorListEntry(TypedDict):
    """One tool entry returned by ``moonwater vendor --list --json``."""

    id: str
    version: str
    crateName: str
    layout: VendorLayout
    license: str
    externalDependencies: int
    files: list[str]


class VendorResult(TypedDict):
    """Canonical JSON report returned by ``moonwater vendor <tool> --out <dir> --json``."""

    tool: str
    crateName: str
    layout: VendorLayout
    license: str
    externalDependencies: int
    files: list[str]
    provenanceNotice: str


@dataclass(frozen=True)
class CompiledArtifactInfo:
    """Compiled binary or WASM artifact metadata in ``COMPILED_RECIPE_MANIFEST.json``."""

    path: str
    bytes: int
    sha256: str

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> CompiledArtifactInfo:
        return cls(
            path=_require_str(data, "path"),
            bytes=_require_int(data, "bytes"),
            sha256=_require_str(data, "sha256"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "bytes": self.bytes,
            "path": self.path,
            "sha256": self.sha256,
        }


@dataclass(frozen=True)
class CompiledEquivalenceCheck:
    """Equivalence verification summary recorded when ``--verify-input`` is supplied."""

    status: str
    output_bytes: int
    output_sha256: str

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> CompiledEquivalenceCheck:
        return cls(
            status=_require_str(data, "status"),
            output_bytes=_require_int(data, "outputBytes"),
            output_sha256=_require_str(data, "outputSha256"),
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "outputBytes": self.output_bytes,
            "outputSha256": self.output_sha256,
            "status": self.status,
        }


@dataclass(frozen=True)
class CompiledRecipeResult:
    """Typed view over ``COMPILED_RECIPE_MANIFEST.json`` emitted by ``moonwater compile-recipe --json``."""

    schema_version: str
    recipe_id: str
    recipe_version: str
    recipe_sha256: str
    builder_version: str
    target: CompileTarget
    abi: str
    profile: CompileProfile
    emit_only: bool
    offline: bool
    external_dependencies: int
    cache_key_sha256: str
    scientific_validation: str
    compiler: str | None = None
    artifact: CompiledArtifactInfo | None = None
    equivalence_check: CompiledEquivalenceCheck | None = None
    raw_manifest: dict[str, Any] = field(default_factory=dict)

    @classmethod
    def from_dict(cls, data: Mapping[str, Any]) -> CompiledRecipeResult:
        raw_recipe = data["recipe"]
        if not isinstance(raw_recipe, Mapping):
            raise TypeError(f"expected mapping for 'recipe', got {type(raw_recipe).__name__}")

        target = _require_str(data, "target")
        if target not in ("native", "wasm32-unknown-unknown", "wasm32-wasip1"):
            raise TypeError(f"unexpected compile target {target!r}")

        profile = _require_str(data, "profile")
        if profile not in ("release", "dev"):
            raise TypeError(f"unexpected compile profile {profile!r}")

        raw_compiler = data.get("compiler")
        if raw_compiler is not None and not isinstance(raw_compiler, str):
            raise TypeError(
                f"expected str or None for 'compiler', got {type(raw_compiler).__name__}"
            )

        raw_artifact = data.get("artifact")
        if raw_artifact is None:
            artifact: CompiledArtifactInfo | None = None
        elif isinstance(raw_artifact, Mapping):
            artifact = CompiledArtifactInfo.from_dict(raw_artifact)
        else:
            raise TypeError(
                f"expected mapping or None for 'artifact', got {type(raw_artifact).__name__}"
            )

        raw_equiv = data.get("equivalenceCheck")
        if raw_equiv is None:
            equivalence_check: CompiledEquivalenceCheck | None = None
        elif isinstance(raw_equiv, Mapping):
            equivalence_check = CompiledEquivalenceCheck.from_dict(raw_equiv)
        else:
            raise TypeError(
                "expected mapping or None for 'equivalenceCheck', "
                f"got {type(raw_equiv).__name__}"
            )

        return cls(
            schema_version=_require_str(data, "schemaVersion"),
            recipe_id=_require_str(raw_recipe, "id"),
            recipe_version=_require_str(raw_recipe, "version"),
            recipe_sha256=_require_str(raw_recipe, "sha256"),
            builder_version=_require_str(data, "builderVersion"),
            target=cast(CompileTarget, target),
            abi=_require_str(data, "abi"),
            profile=cast(CompileProfile, profile),
            emit_only=_require_bool(data, "emitOnly"),
            offline=_require_bool(data, "offline"),
            external_dependencies=_require_int(data, "externalDependencies"),
            cache_key_sha256=_require_str(data, "cacheKeySha256"),
            scientific_validation=_require_str(data, "scientificValidation"),
            compiler=raw_compiler,
            artifact=artifact,
            equivalence_check=equivalence_check,
            raw_manifest=dict(data),
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = dict(self.raw_manifest)
        out.update(
            {
                "abi": self.abi,
                "artifact": self.artifact.to_dict() if self.artifact is not None else None,
                "builderVersion": self.builder_version,
                "cacheKeySha256": self.cache_key_sha256,
                "compiler": self.compiler,
                "emitOnly": self.emit_only,
                "equivalenceCheck": (
                    self.equivalence_check.to_dict()
                    if self.equivalence_check is not None
                    else None
                ),
                "externalDependencies": self.external_dependencies,
                "offline": self.offline,
                "profile": self.profile,
                "recipe": {
                    "id": self.recipe_id,
                    "sha256": self.recipe_sha256,
                    "version": self.recipe_version,
                },
                "schemaVersion": self.schema_version,
                "scientificValidation": self.scientific_validation,
                "target": self.target,
            }
        )
        return out


__all__ = [
    "AlleleConcordanceResult",
    "AlleleConcordanceVerdict",
    "Alphabet",
    "AmbiguousBasePolicy",
    "BamAlleleCountsNonSnpPolicy",
    "BamAlleleCountsResult",
    "BamAlleleCountsSite",
    "BamCigarOps",
    "BamDepthDropoutTarget",
    "BamDepthResult",
    "BamDepthTarget",
    "BamDepthThreshold",
    "BamFlagCounts",
    "BamHeaderInfo",
    "BamMapqStats",
    "BamModBase",
    "BamReadLengthStats",
    "BamReferenceStat",
    "BamStatsResult",
    "BaseCounts",
    "BedIntersectMode",
    "BedMapOperation",
    "BedNucGcDenominator",
    "BedSampleOrder",
    "BedSampleWhenFewer",
    "BedStatsResult",
    "BgzfFormat",
    "ChromBedStats",
    "ChromMismatchPolicy",
    "ChromOrder",
    "ChromRenameFormat",
    "ChromRenameUnmappedPolicy",
    "ChromVcfStats",
    "CompileProfile",
    "CompileTarget",
    "CompiledArtifactInfo",
    "CompiledEquivalenceCheck",
    "CompiledRecipeResult",
    "CompressionCodec",
    "ConcordanceMatchMode",
    "DecompressCodec",
    "DetectedFormat",
    "DoctorCheck",
    "DoctorResult",
    "ExecLimits",
    "FastqFirstMismatch",
    "FastqIdMatching",
    "FastqMismatchKind",
    "FastqMismatchPolicy",
    "FastqPairCheckResult",
    "GffBedColumns",
    "GffFeatureTypeCount",
    "GffFormat",
    "GffSeqidStat",
    "GffStatsResult",
    "GffStrandCounts",
    "KmerCount",
    "MissingFormatPolicy",
    "MissingQualPolicy",
    "MlpDuplicateFeaturePolicy",
    "MlpFeatureFormat",
    "MlpInferResult",
    "MlpMissingFeaturePolicy",
    "MlpOutputActivation",
    "MlpPrediction",
    "PhredEncoding",
    "PhredOffset",
    "QualHistogramBin",
    "QualityTrimMode",
    "ReceiptKind",
    "ReceiptVerificationResult",
    "RecipeCheckResult",
    "RecipeStepCheckDict",
    "RedactChromPolicy",
    "RedactCoordinateShift",
    "RedactFormat",
    "RedactInfoPolicy",
    "RedactQualities",
    "RefMismatchPolicy",
    "SeqDetectResult",
    "SeqFormat",
    "SeqKmerResult",
    "SeqQualResult",
    "SeqStatsResult",
    "StreamDigest",
    "ToolRefDict",
    "UnknownBytePolicy",
    "VcfBedIntersectMode",
    "VcfConcordanceChromStat",
    "VcfConcordanceGenotypeStats",
    "VcfConcordanceResult",
    "VcfStatsResult",
    "VcfVariantType",
    "VendorLayout",
    "VendorListEntry",
    "VendorResult",
]
