"""Zero-dependency typed Python interface to the Moonwater bioinformatics CLI.

Delegates all scientific execution to the compiled Rust ``moonwater`` binary
(Constitution Article 11) with explicit scientific parameters, strict
separation of execution limits, and structured contract exceptions.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any, Literal

from .cli import DataInput, Moonwater, PortInput, resolve_binary
from .errors import (
    EXIT_CONFIG,
    EXIT_INPUT,
    EXIT_IO,
    EXIT_LIMIT,
    EXIT_OK,
    MoonwaterBinaryNotFoundError,
    MoonwaterConfigError,
    MoonwaterError,
    MoonwaterInputError,
    MoonwaterIoError,
    MoonwaterLimitError,
)
from .types import (
    AlleleConcordanceResult,
    AlleleConcordanceVerdict,
    Alphabet,
    AmbiguousBasePolicy,
    BamAlleleCountsNonSnpPolicy,
    BamAlleleCountsResult,
    BamAlleleCountsSite,
    BamChimericCandidate,
    BamChimericResult,
    BamCigarOps,
    BamDepthDropoutTarget,
    BamDepthResult,
    BamDepthTarget,
    BamDepthThreshold,
    BamFlagCounts,
    BamHeaderInfo,
    BamMapqStats,
    BamModBase,
    BamReadLengthStats,
    BamReferenceStat,
    BamStatsResult,
    BaseCounts,
    BedIntersectMode,
    BedMapOperation,
    BedNucGcDenominator,
    BedSampleOrder,
    BedSampleWhenFewer,
    BedStatsResult,
    BgzfFormat,
    ChromBedStats,
    ChromMismatchPolicy,
    ChromOrder,
    ChromRenameFormat,
    ChromRenameUnmappedPolicy,
    ChromVcfStats,
    CompileProfile,
    CompileTarget,
    CompiledArtifactInfo,
    CompiledEquivalenceCheck,
    CompiledRecipeResult,
    CompressionCodec,
    ConcordanceMatchMode,
    DecompressCodec,
    DetectedFormat,
    DoctorCheck,
    DoctorResult,
    ExecLimits,
    FastqFirstMismatch,
    FastqIdMatching,
    FastqMismatchKind,
    FastqMismatchPolicy,
    FastqPairCheckResult,
    GffBedColumns,
    GffFeatureTypeCount,
    GffFormat,
    GffSeqidStat,
    GffStatsResult,
    GffStrandCounts,
    KmerCount,
    MissingFormatPolicy,
    MissingQualPolicy,
    MlpDuplicateFeaturePolicy,
    MlpFeatureFormat,
    MlpInferResult,
    MlpMissingFeaturePolicy,
    MlpOutputActivation,
    MlpPrediction,
    PhredEncoding,
    PhredOffset,
    QualHistogramBin,
    QualityTrimMode,
    ReceiptKind,
    ReceiptVerificationResult,
    RecipeCheckResult,
    RecipeStepCheckDict,
    RedactChromPolicy,
    RedactCoordinateShift,
    RedactFormat,
    RedactInfoPolicy,
    RedactQualities,
    RefMismatchPolicy,
    SeqDetectResult,
    SeqFormat,
    SeqKmerResult,
    SeqQualResult,
    SeqStatsResult,
    StreamDigest,
    ThreadsSpec,
    ToolRefDict,
    UnknownBytePolicy,
    VcfBedIntersectMode,
    VcfConcordanceChromStat,
    VcfConcordanceGenotypeStats,
    VcfConcordanceResult,
    VcfStatsResult,
    VcfVariantType,
    VendorLayout,
    VendorListEntry,
    VendorResult,
)

__version__ = "1.7.0"

_DEFAULT_CLIENT = Moonwater()


def list_tools() -> list[dict[str, Any]]:
    """Return machine-readable metadata for all built-in microtools."""
    return _DEFAULT_CLIENT.list_tools()


def describe(tool_id: str) -> dict[str, Any]:
    """Return the full contract manifest JSON for ``tool_id``."""
    return _DEFAULT_CLIENT.describe(tool_id)


def doctor(*, binary: str | Path | None = None) -> DoctorResult:
    """Run offline CLI self-checks via ``moonwater doctor --json``."""
    client = _DEFAULT_CLIENT if binary is None else Moonwater(binary=binary)
    return client.doctor()


def run(
    tool_id: str,
    config: Mapping[str, Any],
    *,
    input_bytes: bytes | None = None,
    input_path: str | Path | None = None,
    output_path: str | Path | None = None,
    receipt_path: str | Path | None = None,
    decompress: DecompressCodec | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Execute one single-input microtool with an explicit JSON configuration."""
    return _DEFAULT_CLIENT.run(
        tool_id,
        config,
        input_bytes=input_bytes,
        input_path=input_path,
        output_path=output_path,
        receipt_path=receipt_path,
        decompress=decompress,
        limits=limits,
    )


def run_multi(
    tool_id: str,
    config: Mapping[str, Any],
    *,
    input_ports: Mapping[str, PortInput],
    output_path: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Execute a multi-input microtool with named ``input_ports`` bindings (ADR-0007)."""
    return _DEFAULT_CLIENT.run_multi(
        tool_id,
        config,
        input_ports=input_ports,
        output_path=output_path,
        receipt_path=receipt_path,
        limits=limits,
    )


def check_recipe(recipe_path: str | Path) -> RecipeCheckResult:
    """Validate a pinned recipe JSON file's tool versions, configs, and port contracts."""
    return _DEFAULT_CLIENT.check_recipe(recipe_path)


def run_recipe(
    recipe_path: str | Path,
    *,
    input_bytes: bytes | None = None,
    input_path: str | Path | None = None,
    input_ports: Mapping[str, PortInput] | None = None,
    output_path: str | Path | None = None,
    receipt_path: str | Path | None = None,
    decompress: DecompressCodec | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Validate and execute a linear, fan-out, or multi-port DAG recipe in-process."""
    return _DEFAULT_CLIENT.run_recipe(
        recipe_path,
        input_bytes=input_bytes,
        input_path=input_path,
        input_ports=input_ports,
        output_path=output_path,
        receipt_path=receipt_path,
        decompress=decompress,
        limits=limits,
    )


def verify_receipt(
    receipt_path: str | Path,
    *,
    input_bytes: bytes | None = None,
    input_path: str | Path | None = None,
    input_ports: Mapping[str, PortInput] | None = None,
    recipe_path: str | Path | None = None,
    output_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> ReceiptVerificationResult:
    """Offline-verify an ADR-0008 provenance receipt via ``moonwater verify-receipt --json``."""
    return _DEFAULT_CLIENT.verify_receipt(
        receipt_path,
        input_bytes=input_bytes,
        input_path=input_path,
        input_ports=input_ports,
        recipe_path=recipe_path,
        output_path=output_path,
        limits=limits,
    )


def vendor_list() -> list[VendorListEntry]:
    """List all vendoreable microtools and the exact files emitted for each."""
    return _DEFAULT_CLIENT.vendor_list()


def vendor(
    tool_id: str,
    out_dir: str | Path,
    *,
    force: bool = False,
) -> VendorResult:
    """Emit a ready-to-compile vendored Rust copy of ``tool_id`` into ``out_dir``."""
    return _DEFAULT_CLIENT.vendor(tool_id, out_dir, force=force)


def compile_recipe(
    recipe: Mapping[str, Any] | str | Path,
    out_dir: str | Path,
    *,
    target: CompileTarget = "native",
    profile: CompileProfile = "release",
    emit_only: bool = False,
    target_dir: str | Path | None = None,
    no_offline: bool = False,
    verify_input: str | Path | None = None,
    verify_input_ports: Mapping[str, str | Path] | None = None,
    force: bool = False,
) -> CompiledRecipeResult:
    """Validate and locally compile a version-pinned recipe via ``moonwater compile-recipe --json``."""
    return _DEFAULT_CLIENT.compile_recipe(
        recipe,
        out_dir,
        target=target,
        profile=profile,
        emit_only=emit_only,
        target_dir=target_dir,
        no_offline=no_offline,
        verify_input=verify_input,
        verify_input_ports=verify_input_ports,
        force=force,
    )


def mcp_command(
    *,
    root: str | Path | None = None,
    read_only: bool = False,
    max_inline_bytes: int | None = None,
) -> list[str]:
    """Build the stdio argv list for ``moonwater mcp`` suitable for any MCP client config."""
    return _DEFAULT_CLIENT.mcp_command(
        root=root,
        read_only=read_only,
        max_inline_bytes=max_inline_bytes,
    )


def seq_detect(
    data: DataInput,
    *,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> SeqDetectResult:
    """Inspect leading bytes to classify FASTA, FASTQ, compressed, empty, or unknown."""
    return _DEFAULT_CLIENT.seq_detect(
        data,
        receipt_path=receipt_path,
        limits=limits,
    )


def seq_stats(
    data: DataInput,
    *,
    format: SeqFormat,
    decompress: DecompressCodec | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> SeqStatsResult:
    """Compute exact FASTA/FASTQ summary statistics (explicit ``format`` required)."""
    return _DEFAULT_CLIENT.seq_stats(
        data,
        format=format,
        decompress=decompress,
        receipt_path=receipt_path,
        limits=limits,
    )


def seq_qual(
    data: DataInput,
    *,
    encoding: PhredEncoding,
    decompress: DecompressCodec | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> SeqQualResult:
    """Compute exact FASTQ Phred quality statistics (explicit ``encoding`` required)."""
    return _DEFAULT_CLIENT.seq_qual(
        data,
        encoding=encoding,
        decompress=decompress,
        receipt_path=receipt_path,
        limits=limits,
    )


def seq_filter(
    data: DataInput,
    *,
    format: SeqFormat,
    min_length: int = 0,
    max_length: int = 1_000_000_000,
    max_n_bases: int = 1_000_000_000,
    line_width: int = 0,
    decompress: DecompressCodec | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Filter plain-text FASTA/FASTQ records by exact length and N-base bounds."""
    return _DEFAULT_CLIENT.seq_filter(
        data,
        format=format,
        min_length=min_length,
        max_length=max_length,
        max_n_bases=max_n_bases,
        line_width=line_width,
        decompress=decompress,
        receipt_path=receipt_path,
        limits=limits,
    )


def seq_revcomp(
    data: DataInput,
    *,
    format: SeqFormat,
    alphabet: Alphabet = "dna",
    unknown_byte_policy: UnknownBytePolicy = "reject",
    line_width: int = 0,
    decompress: DecompressCodec | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Reverse-complement DNA or RNA FASTA/FASTQ records using full IUPAC tables."""
    return _DEFAULT_CLIENT.seq_revcomp(
        data,
        format=format,
        alphabet=alphabet,
        unknown_byte_policy=unknown_byte_policy,
        line_width=line_width,
        decompress=decompress,
        receipt_path=receipt_path,
        limits=limits,
    )


def seq_kmer(
    data: DataInput,
    *,
    format: SeqFormat,
    alphabet: Alphabet = "dna",
    k: int = 21,
    canonical: bool = True,
    ambiguous_base_policy: AmbiguousBasePolicy = "skip",
    min_count: int = 1,
    decompress: DecompressCodec | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> SeqKmerResult:
    """Count exact 2-bit-packed DNA or RNA k-mers (1 <= k <= 31)."""
    return _DEFAULT_CLIENT.seq_kmer(
        data,
        format=format,
        alphabet=alphabet,
        k=k,
        canonical=canonical,
        ambiguous_base_policy=ambiguous_base_policy,
        min_count=min_count,
        decompress=decompress,
        receipt_path=receipt_path,
        limits=limits,
    )


def bed_merge(
    data: DataInput,
    *,
    distance: int = 0,
    decompress: DecompressCodec | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Sort and merge plain-text BED3+ intervals within ``distance`` bases."""
    return _DEFAULT_CLIENT.bed_merge(
        data,
        distance=distance,
        decompress=decompress,
        receipt_path=receipt_path,
        limits=limits,
    )


def bed_stats(
    data: DataInput,
    *,
    decompress: DecompressCodec | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> BedStatsResult:
    """Compute exact genome-wide and per-chromosome BED3+ interval statistics."""
    return _DEFAULT_CLIENT.bed_stats(
        data,
        decompress=decompress,
        receipt_path=receipt_path,
        limits=limits,
    )


def bed_intersect(
    a: DataInput,
    b: DataInput,
    *,
    mode: BedIntersectMode = "intersect",
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Deterministically intersect or overlap-filter two unsorted BED3+ streams (``a`` and ``b``)."""
    return _DEFAULT_CLIENT.bed_intersect(
        a,
        b,
        mode=mode,
        receipt_path=receipt_path,
        limits=limits,
    )


def vcf_filter(
    data: DataInput,
    *,
    pass_only: bool = False,
    biallelic_only: bool = False,
    variant_type: VcfVariantType = "all",
    min_qual: int = 0,
    missing_qual_policy: MissingQualPolicy = "keep",
    chrom: str = "",
    sample_index: int = 0,
    min_vaf: str = "",
    max_vaf: str = "",
    min_alt_reads: int = 0,
    missing_format_policy: MissingFormatPolicy = "drop",
    decompress: DecompressCodec | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Stream-filter plain-text VCF 4.x variant records by FILTER, biallelic status, variant type, QUAL, CHROM, and optional somatic FORMAT/AF or AD."""
    return _DEFAULT_CLIENT.vcf_filter(
        data,
        pass_only=pass_only,
        biallelic_only=biallelic_only,
        variant_type=variant_type,
        min_qual=min_qual,
        missing_qual_policy=missing_qual_policy,
        chrom=chrom,
        sample_index=sample_index,
        min_vaf=min_vaf,
        max_vaf=max_vaf,
        min_alt_reads=min_alt_reads,
        missing_format_policy=missing_format_policy,
        decompress=decompress,
        receipt_path=receipt_path,
        limits=limits,
    )


def vcf_stats(
    data: DataInput,
    *,
    include_sv_breakdown: bool = False,
    decompress: DecompressCodec | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> VcfStatsResult:
    """Compute exact genome-wide and per-chromosome VCF 4.x variant statistics."""
    return _DEFAULT_CLIENT.vcf_stats(
        data,
        include_sv_breakdown=include_sv_breakdown,
        decompress=decompress,
        receipt_path=receipt_path,
        limits=limits,
    )


def vcf_bed_intersect(
    variants: DataInput,
    regions: DataInput,
    *,
    mode: VcfBedIntersectMode = "keep",
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    use_sv_end: bool = False,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Filter plain-text VCF 4.x variants against unsorted BED3+ regions using exact REF-span (or opt-in SV/BND) overlap."""
    return _DEFAULT_CLIENT.vcf_bed_intersect(
        variants,
        regions,
        mode=mode,
        chrom_mismatch_policy=chrom_mismatch_policy,
        use_sv_end=use_sv_end,
        receipt_path=receipt_path,
        limits=limits,
    )


def fastq_pair_check(
    r1: DataInput,
    r2: DataInput,
    *,
    id_matching: FastqIdMatching = "illumina",
    mismatch_policy: FastqMismatchPolicy = "report",
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> FastqPairCheckResult:
    """Audit two plain-text paired-end FASTQ streams (``r1`` and ``r2``) in single-pass lockstep."""
    return _DEFAULT_CLIENT.fastq_pair_check(
        r1,
        r2,
        id_matching=id_matching,
        mismatch_policy=mismatch_policy,
        receipt_path=receipt_path,
        limits=limits,
    )


def bgzf_compress(
    data: DataInput,
    *,
    format: BgzfFormat = "bgzf",
    compression_level: int = 6,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Deterministically compress raw bytes into SAMv1 BGZF or single-member RFC 1952 gzip."""
    return _DEFAULT_CLIENT.bgzf_compress(
        data,
        format=format,
        compression_level=compression_level,
        receipt_path=receipt_path,
        limits=limits,
    )


def gzip_decompress(
    data: DataInput,
    *,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Decompress RFC 1952 single-member, multi-member gzip, or BGZF streams."""
    return _DEFAULT_CLIENT.gzip_decompress(
        data,
        receipt_path=receipt_path,
        limits=limits,
    )


def redact(
    source: DataInput,
    *,
    format: RedactFormat,
    seed: int,
    qualities: RedactQualities = "keep",
    preserve_mate_suffix: bool = True,
    chrom_policy: RedactChromPolicy = "keep",
    coordinate_shift: RedactCoordinateShift = "random_offset",
    info_policy: RedactInfoPolicy = "clear",
    decompress: DecompressCodec | None = None,
    limits: ExecLimits | None = None,
    receipt_path: str | Path | None = None,
) -> bytes:
    """Deterministically redact plain-text FASTA, FASTQ, BED3+, or VCF 4.x records (non-cryptographic)."""
    return _DEFAULT_CLIENT.redact(
        source,
        format=format,
        seed=seed,
        qualities=qualities,
        preserve_mate_suffix=preserve_mate_suffix,
        chrom_policy=chrom_policy,
        coordinate_shift=coordinate_shift,
        info_policy=info_policy,
        decompress=decompress,
        limits=limits,
        receipt_path=receipt_path,
    )


def seq_trim(
    source: DataInput,
    *,
    phred_offset: PhredOffset,
    umi_length: int = 0,
    umi_skip: int = 0,
    umi_read_end: Literal["5prime", "3prime"] = "5prime",
    umi_header_separator: str = "_",
    trim_left: int = 0,
    trim_right: int = 0,
    poly_g_min_len: int | None = None,
    poly_g_max_mismatches: int = 0,
    adapter_3prime: str | None = None,
    adapter_min_overlap: int = 5,
    adapter_max_edits: int = 0,
    quality_trim_mode: QualityTrimMode = "none",
    quality_threshold: int = 20,
    trim_5prime_quality: bool = False,
    min_length: int = 1,
    decompress: DecompressCodec | None = None,
    threads: ThreadsSpec | None = None,
    limits: ExecLimits | None = None,
    receipt_path: str | Path | None = None,
) -> bytes:
    """Deterministically trim plain-text FASTQ reads (optional UMI extraction, fixed crop, optional poly-G, exact/Myers 3' adapter, quality/Mott, min length)."""
    return _DEFAULT_CLIENT.seq_trim(
        source,
        phred_offset=phred_offset,
        umi_length=umi_length,
        umi_skip=umi_skip,
        umi_read_end=umi_read_end,
        umi_header_separator=umi_header_separator,
        trim_left=trim_left,
        trim_right=trim_right,
        poly_g_min_len=poly_g_min_len,
        poly_g_max_mismatches=poly_g_max_mismatches,
        adapter_3prime=adapter_3prime,
        adapter_min_overlap=adapter_min_overlap,
        adapter_max_edits=adapter_max_edits,
        quality_trim_mode=quality_trim_mode,
        quality_threshold=quality_threshold,
        trim_5prime_quality=trim_5prime_quality,
        min_length=min_length,
        decompress=decompress,
        threads=threads,
        limits=limits,
        receipt_path=receipt_path,
    )


def bed_complement(
    intervals: DataInput,
    genome: DataInput,
    *,
    chrom_order: ChromOrder = "genome",
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    limits: ExecLimits | None = None,
    receipt_path: str | Path | None = None,
) -> bytes:
    """Compute the exact genomic complement of unsorted BED3+ ``intervals`` against a ``genome`` table."""
    return _DEFAULT_CLIENT.bed_complement(
        intervals,
        genome,
        chrom_order=chrom_order,
        chrom_mismatch_policy=chrom_mismatch_policy,
        limits=limits,
        receipt_path=receipt_path,
    )


def bed_slop(
    intervals: DataInput,
    genome: DataInput,
    *,
    left: int = 0,
    right: int = 0,
    strand_aware: bool = False,
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    limits: ExecLimits | None = None,
    receipt_path: str | Path | None = None,
) -> bytes:
    """Deterministically extend plain-text BED3+ ``intervals`` clamped to ``genome`` chromosome sizes."""
    return _DEFAULT_CLIENT.bed_slop(
        intervals,
        genome,
        left=left,
        right=right,
        strand_aware=strand_aware,
        chrom_mismatch_policy=chrom_mismatch_policy,
        limits=limits,
        receipt_path=receipt_path,
    )


def vcf_normalize(
    variants: DataInput,
    reference: DataInput,
    *,
    ref_mismatch_policy: RefMismatchPolicy = "reject",
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    reference_fai: str | Path | None = None,
    limits: ExecLimits | None = None,
    receipt_path: str | Path | None = None,
) -> bytes:
    """Left-align and parsimoniously normalize plain-text VCF 4.x ``variants`` against a FASTA ``reference``."""
    return _DEFAULT_CLIENT.vcf_normalize(
        variants,
        reference,
        ref_mismatch_policy=ref_mismatch_policy,
        chrom_mismatch_policy=chrom_mismatch_policy,
        reference_fai=reference_fai,
        limits=limits,
        receipt_path=receipt_path,
    )


def vcf_concordance(
    truth: DataInput,
    query: DataInput,
    *,
    match_mode: ConcordanceMatchMode = "exact_allele",
    pass_only: bool = False,
    compare_genotypes: bool = True,
    sample_index: int = 0,
    phase_sensitive: bool = False,
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    assume_sorted: bool = False,
    limits: ExecLimits | None = None,
    receipt_path: str | Path | None = None,
) -> VcfConcordanceResult:
    """Compute exact site/allele and single-sample genotype concordance between ``truth`` and ``query`` VCFs."""
    return _DEFAULT_CLIENT.vcf_concordance(
        truth,
        query,
        match_mode=match_mode,
        pass_only=pass_only,
        compare_genotypes=compare_genotypes,
        sample_index=sample_index,
        phase_sensitive=phase_sensitive,
        chrom_mismatch_policy=chrom_mismatch_policy,
        assume_sorted=assume_sorted,
        limits=limits,
        receipt_path=receipt_path,
    )


def gff_stats(
    source: DataInput,
    *,
    format: GffFormat,
    decompress: DecompressCodec | None = None,
    limits: ExecLimits | None = None,
    receipt_path: str | Path | None = None,
) -> GffStatsResult:
    """Compute exact GFF3/GTF annotation summary statistics (explicit ``format`` required)."""
    return _DEFAULT_CLIENT.gff_stats(
        source,
        format=format,
        decompress=decompress,
        limits=limits,
        receipt_path=receipt_path,
    )


def gff_to_bed(
    source: DataInput,
    *,
    format: GffFormat,
    feature_type: str = "",
    bed_columns: GffBedColumns = 6,
    name_attribute: str = "ID",
    decompress: DecompressCodec | None = None,
    limits: ExecLimits | None = None,
    receipt_path: str | Path | None = None,
) -> bytes:
    """Stream-project plain-text GFF3 or GTF annotations into exact 0-based half-open BED3 or BED6 intervals."""
    return _DEFAULT_CLIENT.gff_to_bed(
        source,
        format=format,
        feature_type=feature_type,
        bed_columns=bed_columns,
        name_attribute=name_attribute,
        decompress=decompress,
        limits=limits,
        receipt_path=receipt_path,
    )


def bam_stats(
    input_data: DataInput,
    *,
    require_bgzf_eof: bool = False,
    max_decompressed_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> BamStatsResult:
    """Compute exact streaming SAMv1 §4.2 BAM alignment statistics (flagstat, idxstats, MAPQ, CIGAR)."""
    return _DEFAULT_CLIENT.bam_stats(
        input_data,
        require_bgzf_eof=require_bgzf_eof,
        max_decompressed_bytes=max_decompressed_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bam_umi_stats(
    input_data: DataInput,
    *,
    umi_tag: Literal["RX", "MI", "auto"] = "RX",
    group_by: Literal["tag_only", "coord_and_tag"] = "tag_only",
    primary_only: bool = True,
    exclude_unmapped: bool = False,
    min_mapq: int = 0,
    require_bgzf_eof: bool = False,
    threads: ThreadsSpec | None = None,
    max_decompressed_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> dict[str, Any]:
    """Compute exact streaming SAMv1 BAM UMI (RX/MI) family-size and duplex QC stats (1.0.0)."""
    return _DEFAULT_CLIENT.bam_umi_stats(
        input_data,
        umi_tag=umi_tag,
        group_by=group_by,
        primary_only=primary_only,
        exclude_unmapped=exclude_unmapped,
        min_mapq=min_mapq,
        require_bgzf_eof=require_bgzf_eof,
        threads=threads,
        max_decompressed_bytes=max_decompressed_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bed_map(
    targets: DataInput,
    values: DataInput,
    *,
    operation: BedMapOperation = "mean",
    value_column: int = 4,
    call_threshold: str = "0.5",
    empty_value: str = ".",
    drop_empty: bool = False,
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> str:
    """Map and aggregate numeric BED4+ ``values`` onto BED3+ ``targets`` using exact base-10 arithmetic."""
    return _DEFAULT_CLIENT.bed_map(
        targets,
        values,
        operation=operation,
        value_column=value_column,
        call_threshold=call_threshold,
        empty_value=empty_value,
        drop_empty=drop_empty,
        chrom_mismatch_policy=chrom_mismatch_policy,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bed_sample(
    input_data: DataInput,
    *,
    sample_size: int,
    seed: int,
    order: BedSampleOrder = "input",
    when_fewer: BedSampleWhenFewer = "keep_all",
    decompress: DecompressCodec | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> str:
    """Deterministically reservoir-sample plain-text BED3+ intervals without replacement (Algorithm R + SplitMix64)."""
    return _DEFAULT_CLIENT.bed_sample(
        input_data,
        sample_size=sample_size,
        seed=seed,
        order=order,
        when_fewer=when_fewer,
        decompress=decompress,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bam_mod_pileup(
    input_data: DataInput,
    *,
    base: BamModBase = "C",
    mod_codes: Sequence[str] = ("m",),
    min_mapq: int = 0,
    primary_only: bool = True,
    min_mod_prob_byte: int = 128,
    max_unmod_prob_byte: int = 127,
    min_valid_cov: int = 1,
    require_bgzf_eof: bool = False,
    max_decompressed_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> str:
    """Compute exact streaming SAMv1 §1.7 MM/ML BAM base-modification pileup as 8-column BED3+ TSV."""
    return _DEFAULT_CLIENT.bam_mod_pileup(
        input_data,
        base=base,
        mod_codes=mod_codes,
        min_mapq=min_mapq,
        primary_only=primary_only,
        min_mod_prob_byte=min_mod_prob_byte,
        max_unmod_prob_byte=max_unmod_prob_byte,
        min_valid_cov=min_valid_cov,
        require_bgzf_eof=require_bgzf_eof,
        max_decompressed_bytes=max_decompressed_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bam_redact(
    input_data: DataInput,
    *,
    seed: int,
    scrub_headers: bool = True,
    scrub_read_names: bool = True,
    scrub_sequences: bool = True,
    aux_tag_policy: str = "strip_identifying",
    compression_level: int = 6,
    require_bgzf_eof: bool = False,
    max_decompressed_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Deterministically scrub PHI from a BGZF/gzip SAMv1 BAM stream and return redacted BGZF BAM bytes."""
    return _DEFAULT_CLIENT.bam_redact(
        input_data,
        seed=seed,
        scrub_headers=scrub_headers,
        scrub_read_names=scrub_read_names,
        scrub_sequences=scrub_sequences,
        aux_tag_policy=aux_tag_policy,
        compression_level=compression_level,
        require_bgzf_eof=require_bgzf_eof,
        max_decompressed_bytes=max_decompressed_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bam_filter(
    input_data: DataInput,
    *,
    include_flags: int = 0,
    exclude_flags: int = 0,
    min_mapq: int = 0,
    min_read_length: int = 0,
    regions: Sequence[Mapping[str, Any]] | None = None,
    chrom_mismatch_policy: str = "reject",
    strip_tags: Sequence[str] | None = None,
    keep_tags: Sequence[str] | None = None,
    compression_level: int = 6,
    require_bgzf_eof: bool = False,
    max_decompressed_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Stream-filter a BGZF/gzip SAMv1 BAM by flags, MAPQ, read length, regions, and tags."""
    return _DEFAULT_CLIENT.bam_filter(
        input_data,
        include_flags=include_flags,
        exclude_flags=exclude_flags,
        min_mapq=min_mapq,
        min_read_length=min_read_length,
        regions=regions,
        chrom_mismatch_policy=chrom_mismatch_policy,
        strip_tags=strip_tags,
        keep_tags=keep_tags,
        compression_level=compression_level,
        require_bgzf_eof=require_bgzf_eof,
        max_decompressed_bytes=max_decompressed_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bam_cat(
    alignments: Sequence[bytes | Path | str],
    *,
    header_policy: Literal["strict", "first"] = "strict",
    verify_blocks: bool = False,
    compression_level: int = 6,
    require_bgzf_eof: bool = False,
    max_decompressed_bytes: int | None = None,
    output_path: str | Path | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Zero-recompression streaming concatenation of ordered BGZF SAMv1 BAM streams (ADR-0026)."""
    return _DEFAULT_CLIENT.bam_cat(
        alignments,
        header_policy=header_policy,
        verify_blocks=verify_blocks,
        compression_level=compression_level,
        require_bgzf_eof=require_bgzf_eof,
        max_decompressed_bytes=max_decompressed_bytes,
        output_path=output_path,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bam_index(
    input_data: DataInput,
    *,
    format: Literal["bai", "csi"] = "bai",
    min_shift: int = 14,
    depth: int = 5,
    compression_level: int = 6,
    require_bgzf_eof: bool = False,
    max_decompressed_bytes: int | None = None,
    output_path: str | Path | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Build a SAMv1 §5.2 `.bai` or CSIv1 `.csi` virtual-offset index from a BGZF BAM stream (ADR-0026)."""
    return _DEFAULT_CLIENT.bam_index(
        input_data,
        format=format,
        min_shift=min_shift,
        depth=depth,
        compression_level=compression_level,
        require_bgzf_eof=require_bgzf_eof,
        max_decompressed_bytes=max_decompressed_bytes,
        output_path=output_path,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bcf_to_vcf(
    input_data: DataInput,
    *,
    require_bgzf_eof: bool = False,
    strip_idx_attributes: bool = True,
    max_decompressed_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Convert a BGZF/gzip GA4GH BCFv2.2 stream to plain-text VCF 4.x."""
    return _DEFAULT_CLIENT.bcf_to_vcf(
        input_data,
        require_bgzf_eof=require_bgzf_eof,
        strip_idx_attributes=strip_idx_attributes,
        max_decompressed_bytes=max_decompressed_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def vcf_to_bcf(
    input_data: DataInput,
    *,
    compression_level: int = 6,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Convert a plain-text VCF 4.x stream to deterministic BGZF GA4GH BCFv2.2."""
    return _DEFAULT_CLIENT.vcf_to_bcf(
        input_data,
        compression_level=compression_level,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bam_depth(
    alignments: DataInput,
    targets: DataInput,
    *,
    min_mapq: int = 0,
    primary_only: bool = True,
    count_deletions: bool = False,
    depth_thresholds: Sequence[int] = (1, 10, 20, 30),
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    require_bgzf_eof: bool = False,
    include_panel_qc: bool = False,
    dropout_depth: int = 0,
    max_decompressed_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> BamDepthResult:
    """Compute exact streaming SAMv1 §4.2 BAM per-base coverage depth across BED3+ ``targets``."""
    return _DEFAULT_CLIENT.bam_depth(
        alignments,
        targets,
        min_mapq=min_mapq,
        primary_only=primary_only,
        count_deletions=count_deletions,
        depth_thresholds=depth_thresholds,
        chrom_mismatch_policy=chrom_mismatch_policy,
        require_bgzf_eof=require_bgzf_eof,
        include_panel_qc=include_panel_qc,
        dropout_depth=dropout_depth,
        max_decompressed_bytes=max_decompressed_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bam_chimeric(
    alignments: DataInput,
    genes: DataInput,
    *,
    min_mapq: int = 20,
    min_aligned_bases: int = 25,
    min_clip_bases: int = 15,
    cluster_distance: int = 50,
    min_supporting_reads: int = 2,
    min_intrachrom_distance: int = 10000,
    allow_same_gene_itd: bool = True,
    canonicalize_orientation: bool = True,
    primary_only: bool = True,
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    require_bgzf_eof: bool = False,
    max_decompressed_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> BamChimericResult:
    """Extract, cluster, and gene-annotate chimeric SAMv1 SA:Z breakpoints from BAM + BED3+ ``genes``."""
    return _DEFAULT_CLIENT.bam_chimeric(
        alignments,
        genes,
        min_mapq=min_mapq,
        min_aligned_bases=min_aligned_bases,
        min_clip_bases=min_clip_bases,
        cluster_distance=cluster_distance,
        min_supporting_reads=min_supporting_reads,
        min_intrachrom_distance=min_intrachrom_distance,
        allow_same_gene_itd=allow_same_gene_itd,
        canonicalize_orientation=canonicalize_orientation,
        primary_only=primary_only,
        chrom_mismatch_policy=chrom_mismatch_policy,
        require_bgzf_eof=require_bgzf_eof,
        max_decompressed_bytes=max_decompressed_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bed_windows(
    genome: DataInput,
    *,
    window_size: int,
    step_size: int | None = None,
    min_window_size: int = 1,
    emit_name: bool = False,
    output_path: str | Path | None = None,
    decompress: DecompressCodec | None = None,
    max_input_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Partition a ``.chrom.sizes`` or ``.fa.fai`` ``genome`` table into exact BED3/BED4 windows."""
    return _DEFAULT_CLIENT.bed_windows(
        genome,
        window_size=window_size,
        step_size=step_size,
        min_window_size=min_window_size,
        emit_name=emit_name,
        output_path=output_path,
        decompress=decompress,
        max_input_bytes=max_input_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bed_nuc(
    intervals: DataInput,
    reference: DataInput,
    *,
    gc_denominator: BedNucGcDenominator = "total",
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    reference_fai: str | Path | None = None,
    output_path: str | Path | None = None,
    max_input_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Profile exact per-interval nucleotide composition (AT/GC fractions, A/C/G/T/N/other, masked, length)."""
    return _DEFAULT_CLIENT.bed_nuc(
        intervals,
        reference,
        gc_denominator=gc_denominator,
        chrom_mismatch_policy=chrom_mismatch_policy,
        reference_fai=reference_fai,
        output_path=output_path,
        max_input_bytes=max_input_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bam_allele_counts(
    alignments: DataInput,
    sites: DataInput,
    *,
    min_mapq: int = 0,
    min_baseq: int = 0,
    primary_only: bool = True,
    non_snp_policy: BamAlleleCountsNonSnpPolicy = "reject",
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    require_bgzf_eof: bool = False,
    include_strand_counts: bool = False,
    max_decompressed_bytes: int | None = None,
    output_path: str | Path | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> BamAlleleCountsResult:
    """Compute exact streaming SAMv1 §4.2 BAM per-site allele counts at VCF 4.x biallelic SNP ``sites``."""
    return _DEFAULT_CLIENT.bam_allele_counts(
        alignments,
        sites,
        min_mapq=min_mapq,
        min_baseq=min_baseq,
        primary_only=primary_only,
        non_snp_policy=non_snp_policy,
        chrom_mismatch_policy=chrom_mismatch_policy,
        require_bgzf_eof=require_bgzf_eof,
        include_strand_counts=include_strand_counts,
        max_decompressed_bytes=max_decompressed_bytes,
        output_path=output_path,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def allele_concordance(
    sample_a: DataInput,
    sample_b: DataInput,
    *,
    min_depth: int = 20,
    hom_ref_max_af: str = "0.10",
    het_min_af: str = "0.25",
    het_max_af: str = "0.75",
    hom_alt_min_af: str = "0.90",
    min_informative_sites: int = 10,
    min_concordance: str = "0.90",
    max_opposite_hom_sites: int = 0,
    output_path: str | Path | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> AlleleConcordanceResult:
    """Compare two ``moonwater.bam-allele-counts`` JSON summaries for LOH-aware Tumor-Normal identity concordance."""
    return _DEFAULT_CLIENT.allele_concordance(
        sample_a,
        sample_b,
        min_depth=min_depth,
        hom_ref_max_af=hom_ref_max_af,
        het_min_af=het_min_af,
        het_max_af=het_max_af,
        hom_alt_min_af=hom_alt_min_af,
        min_informative_sites=min_informative_sites,
        min_concordance=min_concordance,
        max_opposite_hom_sites=max_opposite_hom_sites,
        output_path=output_path,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def chrom_rename(
    input_data: DataInput,
    aliases: DataInput,
    *,
    format: ChromRenameFormat,
    unmapped_policy: ChromRenameUnmappedPolicy = "reject",
    output_path: str | Path | None = None,
    max_input_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Deterministically rename chromosomes/contigs across BED3+, VCF 4.x, GFF3/GTF, or ``.chrom.sizes``/``.fa.fai``."""
    return _DEFAULT_CLIENT.chrom_rename(
        input_data,
        aliases,
        format=format,
        unmapped_policy=unmapped_policy,
        output_path=output_path,
        max_input_bytes=max_input_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def mlp_infer(
    model: DataInput,
    features: DataInput,
    *,
    layers: Sequence[Mapping[str, Any]] | None = None,
    ensemble_models: Sequence[Sequence[Mapping[str, Any]]] | None = None,
    ensemble_aggregation: str | None = None,
    format: MlpFeatureFormat = "tsv",
    output_activation: MlpOutputActivation = "softmax",
    temperature: float | str | None = None,
    feature_encoding: str | None = None,
    bipolar_threshold: float | str | None = None,
    abstention: Mapping[str, Any] | None = None,
    feature_names: Sequence[str] | None = None,
    class_labels: Sequence[str] | None = None,
    sample_id: str = "sample_1",
    feature_name_column: int = 4,
    value_column: int = 5,
    missing_feature_policy: MlpMissingFeaturePolicy = "reject",
    duplicate_feature_policy: MlpDuplicateFeaturePolicy = "reject",
    output_path: str | Path | None = None,
    max_input_bytes: int | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> MlpInferResult:
    """Run deterministic frozen-model MLP/dense inference over TSV or BED4+ features."""
    return _DEFAULT_CLIENT.mlp_infer(
        model,
        features,
        layers=layers,
        ensemble_models=ensemble_models,
        ensemble_aggregation=ensemble_aggregation,
        format=format,
        output_activation=output_activation,
        temperature=temperature,
        feature_encoding=feature_encoding,
        bipolar_threshold=bipolar_threshold,
        abstention=abstention,
        feature_names=feature_names,
        class_labels=class_labels,
        sample_id=sample_id,
        feature_name_column=feature_name_column,
        value_column=value_column,
        missing_feature_policy=missing_feature_policy,
        duplicate_feature_policy=duplicate_feature_policy,
        output_path=output_path,
        max_input_bytes=max_input_bytes,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def mod_pileup_merge(
    left: DataInput,
    right: DataInput,
    *,
    min_valid_cov: int = 1,
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    duplicate_site_policy: str = "reject",
    chrom_order: str = "lexicographic",
    output_path: str | Path | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Deterministically merge two 8-column ``moonwater.bam-mod-pileup`` BED3+ tables via exact monoid summation."""
    return _DEFAULT_CLIENT.mod_pileup_merge(
        left,
        right,
        min_valid_cov=min_valid_cov,
        chrom_mismatch_policy=chrom_mismatch_policy,
        duplicate_site_policy=duplicate_site_policy,
        chrom_order=chrom_order,
        output_path=output_path,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


def bed_liftover(
    chains: DataInput,
    intervals: DataInput,
    *,
    min_match: str = "0.95",
    unmapped_policy: str = "drop",
    multiple_match_policy: str = "highest_chain_score",
    chrom_mismatch_policy: ChromMismatchPolicy = "reject",
    preserve_extra_columns: bool = True,
    output_path: str | Path | None = None,
    receipt: str | Path | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Deterministically lift plain-text BED3+ intervals across builds using a UCSC `.chain` file."""
    return _DEFAULT_CLIENT.bed_liftover(
        chains,
        intervals,
        min_match=min_match,
        unmapped_policy=unmapped_policy,
        multiple_match_policy=multiple_match_policy,
        chrom_mismatch_policy=chrom_mismatch_policy,
        preserve_extra_columns=preserve_extra_columns,
        output_path=output_path,
        receipt=receipt,
        receipt_path=receipt_path,
        limits=limits,
    )


__all__ = [
    "AlleleConcordanceResult",
    "AlleleConcordanceVerdict",
    "Alphabet",
    "AmbiguousBasePolicy",
    "BamAlleleCountsNonSnpPolicy",
    "BamAlleleCountsResult",
    "BamAlleleCountsSite",
    "BamChimericCandidate",
    "BamChimericResult",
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
    "DataInput",
    "DecompressCodec",
    "DetectedFormat",
    "DoctorCheck",
    "DoctorResult",
    "EXIT_CONFIG",
    "EXIT_INPUT",
    "EXIT_IO",
    "EXIT_LIMIT",
    "EXIT_OK",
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
    "Moonwater",
    "MoonwaterBinaryNotFoundError",
    "MoonwaterConfigError",
    "MoonwaterError",
    "MoonwaterInputError",
    "MoonwaterIoError",
    "MoonwaterLimitError",
    "PhredEncoding",
    "PhredOffset",
    "PortInput",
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
    "__version__",
    "allele_concordance",
    "bam_allele_counts",
    "bam_cat",
    "bam_chimeric",
    "bam_depth",
    "bam_filter",
    "bam_index",
    "bam_mod_pileup",
    "bam_redact",
    "bam_stats",
    "bam_umi_stats",
    "bcf_to_vcf",
    "bed_complement",
    "bed_intersect",
    "bed_liftover",
    "bed_map",
    "bed_merge",
    "bed_nuc",
    "bed_sample",
    "bed_slop",
    "bed_stats",
    "bed_windows",
    "bgzf_compress",
    "check_recipe",
    "chrom_rename",
    "compile_recipe",
    "describe",
    "doctor",
    "faidx",
    "fastq_pair_check",
    "gff_stats",
    "gff_to_bed",
    "gzip_decompress",
    "list_tools",
    "mcp_command",
    "mlp_infer",
    "mod_pileup_merge",
    "redact",
    "resolve_binary",
    "run",
    "run_multi",
    "run_recipe",
    "seq_detect",
    "seq_filter",
    "seq_kmer",
    "seq_qual",
    "seq_revcomp",
    "seq_stats",
    "seq_trim",
    "slice_region",
    "ThreadsSpec",
    "vcf_bed_intersect",
    "vcf_concordance",
    "vcf_filter",
    "vcf_normalize",
    "vcf_stats",
    "vcf_to_bcf",
    "vendor",
    "vendor_list",
    "verify_receipt",
]


def slice_region(
    input_path: str | Path,
    index_path: str | Path,
    region: str,
    *,
    include_header: bool = True,
    threads: ThreadsSpec | None = None,
    output_path: str | Path | None = None,
    max_decompressed_bytes: int | None = None,
) -> bytes:
    """Random-access slice an indexed BAM (`.bai`/`.csi`) or Tabix (`.tbi`/`.csi`) file."""
    return _DEFAULT_CLIENT.slice_region(
        input_path,
        index_path,
        region,
        include_header=include_header,
        threads=threads,
        output_path=output_path,
        max_decompressed_bytes=max_decompressed_bytes,
    )


def faidx(
    fasta_path: str | Path,
    *,
    fai_path: str | Path | None = None,
    region: str | None = None,
    build_fai: bool = False,
    line_width: int = 60,
    output_path: str | Path | None = None,
) -> bytes:
    """Build a SAMtools `.fai` index or extract an `O(window)` FASTA region."""
    return _DEFAULT_CLIENT.faidx(
        fasta_path,
        fai_path=fai_path,
        region=region,
        build_fai=build_fai,
        line_width=line_width,
        output_path=output_path,
    )
