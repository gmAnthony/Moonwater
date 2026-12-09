"""Zero-dependency typed Python interface to the Moonwater bioinformatics CLI.

Delegates all scientific execution to the compiled Rust ``moonwater`` binary
(Constitution Article 11) with explicit scientific parameters, strict
separation of execution limits, and structured contract exceptions.
"""

from __future__ import annotations

from collections.abc import Mapping
from pathlib import Path
from typing import Any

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
    Alphabet,
    AmbiguousBasePolicy,
    BaseCounts,
    BedIntersectMode,
    BedStatsResult,
    ChromBedStats,
    ChromMismatchPolicy,
    ChromVcfStats,
    CompressionCodec,
    DecompressCodec,
    DetectedFormat,
    ExecLimits,
    FastqFirstMismatch,
    FastqIdMatching,
    FastqMismatchKind,
    FastqMismatchPolicy,
    FastqPairCheckResult,
    KmerCount,
    MissingQualPolicy,
    PhredEncoding,
    QualHistogramBin,
    ReceiptKind,
    ReceiptVerificationResult,
    RecipeCheckResult,
    RecipeStepCheckDict,
    SeqDetectResult,
    SeqFormat,
    SeqKmerResult,
    SeqQualResult,
    SeqStatsResult,
    StreamDigest,
    ToolRefDict,
    UnknownBytePolicy,
    VcfBedIntersectMode,
    VcfStatsResult,
    VcfVariantType,
    VendorLayout,
    VendorListEntry,
    VendorResult,
)

__version__ = "0.2.0"

_DEFAULT_CLIENT = Moonwater()


def list_tools() -> list[dict[str, Any]]:
    """Return machine-readable metadata for all built-in microtools."""
    return _DEFAULT_CLIENT.list_tools()


def describe(tool_id: str) -> dict[str, Any]:
    """Return the full contract manifest JSON for ``tool_id``."""
    return _DEFAULT_CLIENT.describe(tool_id)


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
    output_path: str | Path | None = None,
    receipt_path: str | Path | None = None,
    decompress: DecompressCodec | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Validate and execute a linear recipe in-process."""
    return _DEFAULT_CLIENT.run_recipe(
        recipe_path,
        input_bytes=input_bytes,
        input_path=input_path,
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
    decompress: DecompressCodec | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Stream-filter plain-text VCF 4.x variant records by FILTER, biallelic status, variant type, QUAL, and CHROM."""
    return _DEFAULT_CLIENT.vcf_filter(
        data,
        pass_only=pass_only,
        biallelic_only=biallelic_only,
        variant_type=variant_type,
        min_qual=min_qual,
        missing_qual_policy=missing_qual_policy,
        chrom=chrom,
        decompress=decompress,
        receipt_path=receipt_path,
        limits=limits,
    )


def vcf_stats(
    data: DataInput,
    *,
    decompress: DecompressCodec | None = None,
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> VcfStatsResult:
    """Compute exact genome-wide and per-chromosome VCF 4.x variant statistics."""
    return _DEFAULT_CLIENT.vcf_stats(
        data,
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
    receipt_path: str | Path | None = None,
    limits: ExecLimits | None = None,
) -> bytes:
    """Filter plain-text VCF 4.x variants against unsorted BED3+ regions using exact REF-span overlap."""
    return _DEFAULT_CLIENT.vcf_bed_intersect(
        variants,
        regions,
        mode=mode,
        chrom_mismatch_policy=chrom_mismatch_policy,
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


__all__ = [
    "Alphabet",
    "AmbiguousBasePolicy",
    "BaseCounts",
    "BedIntersectMode",
    "BedStatsResult",
    "ChromBedStats",
    "ChromMismatchPolicy",
    "ChromVcfStats",
    "CompressionCodec",
    "DataInput",
    "DecompressCodec",
    "DetectedFormat",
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
    "KmerCount",
    "MissingQualPolicy",
    "Moonwater",
    "MoonwaterBinaryNotFoundError",
    "MoonwaterConfigError",
    "MoonwaterError",
    "MoonwaterInputError",
    "MoonwaterIoError",
    "MoonwaterLimitError",
    "PhredEncoding",
    "PortInput",
    "QualHistogramBin",
    "ReceiptKind",
    "ReceiptVerificationResult",
    "RecipeCheckResult",
    "RecipeStepCheckDict",
    "SeqDetectResult",
    "SeqFormat",
    "SeqKmerResult",
    "SeqQualResult",
    "SeqStatsResult",
    "StreamDigest",
    "ToolRefDict",
    "UnknownBytePolicy",
    "VcfBedIntersectMode",
    "VcfStatsResult",
    "VcfVariantType",
    "VendorLayout",
    "VendorListEntry",
    "VendorResult",
    "__version__",
    "bed_intersect",
    "bed_merge",
    "bed_stats",
    "check_recipe",
    "describe",
    "fastq_pair_check",
    "gzip_decompress",
    "list_tools",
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
    "vcf_bed_intersect",
    "vcf_filter",
    "vcf_stats",
    "vendor",
    "vendor_list",
    "verify_receipt",
]
