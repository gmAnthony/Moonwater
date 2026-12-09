"""Thin, zero-dependency Python client for the ``moonwater`` CLI.

This module contains only process orchestration, explicit parameter marshaling,
and typed response decoding—never alternative scientific algorithms
(Constitution Article 11).

Binary resolution order (deterministic; never alters scientific configuration):
    1. Explicit ``binary`` path argument passed to :class:`Moonwater`
    2. ``MOONWATER_BIN`` environment variable
    3. ``shutil.which("moonwater")`` on ``PATH``
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any, cast

from .errors import (
    EXIT_CONFIG,
    MoonwaterBinaryNotFoundError,
    MoonwaterConfigError,
    MoonwaterError,
    error_from_process,
)
from .types import (
    Alphabet,
    AmbiguousBasePolicy,
    BedStatsResult,
    DecompressCodec,
    ExecLimits,
    MissingQualPolicy,
    PhredEncoding,
    RecipeCheckResult,
    SeqDetectResult,
    SeqFormat,
    SeqKmerResult,
    SeqQualResult,
    SeqStatsResult,
    UnknownBytePolicy,
    VcfStatsResult,
    VcfVariantType,
    VendorListEntry,
    VendorResult,
)

DataInput = bytes | Path


def _is_explicit_path(candidate: str) -> bool:
    if os.sep in candidate:
        return True
    if os.altsep is not None and os.altsep in candidate:
        return True
    return False


def _validate_candidate(candidate: str, source: str) -> str:
    if not candidate:
        raise MoonwaterBinaryNotFoundError(
            f"empty moonwater executable path from {source}"
        )
    if _is_explicit_path(candidate):
        if os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            return candidate
        raise MoonwaterBinaryNotFoundError(
            f"moonwater executable not found or not executable at {candidate!r} (from {source})"
        )
    resolved = shutil.which(candidate)
    if resolved is not None:
        return resolved
    raise MoonwaterBinaryNotFoundError(
        f"moonwater executable {candidate!r} (from {source}) was not found on PATH"
    )


def resolve_binary(binary: str | Path | None = None) -> str:
    """Resolve the ``moonwater`` executable path deterministically.

    Resolution order:
        1. Explicit ``binary`` argument (if not ``None``)
        2. ``MOONWATER_BIN`` environment variable (locates binary only; never
           alters scientific configuration)
        3. ``shutil.which("moonwater")`` on ``PATH``

    Raises:
        MoonwaterBinaryNotFoundError: If no executable binary can be resolved.
    """
    if binary is not None:
        return _validate_candidate(os.fspath(binary), "explicit binary argument")

    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin is not None and env_bin != "":
        return _validate_candidate(env_bin, "MOONWATER_BIN")

    found = shutil.which("moonwater")
    if found is not None:
        return found

    raise MoonwaterBinaryNotFoundError(
        "could not locate the `moonwater` CLI executable: pass `binary=...`, "
        "set `MOONWATER_BIN`, or install `moonwater` on PATH "
        "(e.g. `cargo build --locked -p moonwater-cli --bin moonwater`)"
    )


def _decode_json_output(raw: bytes, context: str) -> Any:
    try:
        return json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise MoonwaterError(
            f"failed to decode JSON output from {context}: {exc}",
            kind="invalid_output",
        ) from exc


def _split_data_input(data: DataInput) -> tuple[bytes | None, Path | None]:
    if isinstance(data, Path):
        return None, data
    if isinstance(data, bytes):
        return data, None
    if isinstance(data, (bytearray, memoryview)):
        return bytes(data), None
    raise TypeError(
        "data must be `bytes` or `pathlib.Path`, not "
        f"{type(data).__name__} (encode text as UTF-8 bytes or wrap file paths in Path(...))"
    )


def _decompress_cli_args(decompress: DecompressCodec | None) -> list[str]:
    if decompress is None:
        return []
    if not isinstance(decompress, str):
        raise TypeError(
            "decompress must be a codec string (e.g. 'gzip') or None, not "
            f"{type(decompress).__name__}"
        )
    return ["--decompress", decompress]


class Moonwater:
    """Typed subprocess client for the Moonwater bioinformatics CLI.

    The client delegates all scientific execution to the ``moonwater`` binary
    without duplicating scientific algorithms in Python.
    """

    def __init__(self, binary: str | Path | None = None) -> None:
        self._binary: str | Path | None = binary

    @property
    def binary_path(self) -> str:
        """Resolved path to the ``moonwater`` CLI executable."""
        return resolve_binary(self._binary)

    def _exec(
        self,
        args: Sequence[str],
        *,
        stdin_bytes: bytes | None = None,
    ) -> bytes:
        exe = resolve_binary(self._binary)
        cmd = [exe, *args]
        try:
            if stdin_bytes is None:
                proc = subprocess.run(
                    cmd,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    check=False,
                )
            else:
                proc = subprocess.run(
                    cmd,
                    input=stdin_bytes,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    check=False,
                )
        except (FileNotFoundError, PermissionError) as exc:
            raise MoonwaterBinaryNotFoundError(
                f"failed to execute moonwater binary {exe!r}: {exc}"
            ) from exc

        if proc.returncode != 0:
            raise error_from_process(proc.returncode, proc.stderr, cmd)
        return proc.stdout

    # ------------------------------------------------------------------
    # Low-level schema-driven CLI methods
    # ------------------------------------------------------------------

    def list_tools(self) -> list[dict[str, Any]]:
        """Return machine-readable metadata for all built-in microtools."""
        out = self._exec(["list", "--json"])
        parsed = _decode_json_output(out, "moonwater list --json")
        if not isinstance(parsed, list):
            raise MoonwaterError(
                "expected JSON array from `moonwater list --json`",
                kind="invalid_output",
            )
        return cast(list[dict[str, Any]], parsed)

    def describe(self, tool_id: str) -> dict[str, Any]:
        """Return the full contract manifest JSON for ``tool_id`` (or ``tool_id@version``)."""
        out = self._exec(["describe", tool_id, "--json"])
        parsed = _decode_json_output(out, f"moonwater describe {tool_id} --json")
        if not isinstance(parsed, dict):
            raise MoonwaterError(
                f"expected JSON object from `moonwater describe {tool_id} --json`",
                kind="invalid_output",
            )
        return cast(dict[str, Any], parsed)

    def run(
        self,
        tool_id: str,
        config: Mapping[str, Any],
        *,
        input_bytes: bytes | None = None,
        input_path: str | Path | None = None,
        output_path: str | Path | None = None,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Execute one microtool with an explicit JSON configuration."""
        if input_bytes is not None and input_path is not None:
            raise MoonwaterConfigError(
                "specify only one of `input_bytes` or `input_path`",
                exit_code=EXIT_CONFIG,
            )
        try:
            config_json = json.dumps(
                config,
                separators=(",", ":"),
                sort_keys=True,
                allow_nan=False,
            )
        except (TypeError, ValueError) as exc:
            raise MoonwaterConfigError(
                f"config is not valid canonical JSON: {exc}",
                exit_code=EXIT_CONFIG,
            ) from exc

        args: list[str] = ["run", tool_id, "--config", config_json]
        args.extend(_decompress_cli_args(decompress))
        if input_path is not None:
            args.extend(("--input", os.fspath(input_path)))
        if output_path is not None:
            args.extend(("--output", os.fspath(output_path)))
        if limits is not None:
            args.extend(limits.to_cli_args())

        stdin_payload = None if input_path is not None else (input_bytes if input_bytes is not None else b"")
        return self._exec(args, stdin_bytes=stdin_payload)

    def check_recipe(self, recipe_path: str | Path) -> RecipeCheckResult:
        """Validate a pinned recipe JSON file's tool versions, configs, and port contracts."""
        out = self._exec(["check-recipe", os.fspath(recipe_path), "--json"])
        parsed = _decode_json_output(out, "moonwater check-recipe --json")
        if not isinstance(parsed, dict):
            raise MoonwaterError(
                "expected JSON object from `moonwater check-recipe --json`",
                kind="invalid_output",
            )
        return cast(RecipeCheckResult, parsed)

    def run_recipe(
        self,
        recipe_path: str | Path,
        *,
        input_bytes: bytes | None = None,
        input_path: str | Path | None = None,
        output_path: str | Path | None = None,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Validate and execute a linear recipe in-process via ``moonwater run-recipe``."""
        if input_bytes is not None and input_path is not None:
            raise MoonwaterConfigError(
                "specify only one of `input_bytes` or `input_path`",
                exit_code=EXIT_CONFIG,
            )
        args: list[str] = ["run-recipe", os.fspath(recipe_path)]
        args.extend(_decompress_cli_args(decompress))
        if input_path is not None:
            args.extend(("--input", os.fspath(input_path)))
        if output_path is not None:
            args.extend(("--output", os.fspath(output_path)))
        if limits is not None:
            args.extend(limits.to_cli_args())

        stdin_payload = None if input_path is not None else (input_bytes if input_bytes is not None else b"")
        return self._exec(args, stdin_bytes=stdin_payload)

    def vendor_list(self) -> list[VendorListEntry]:
        """List all vendoreable microtools and the exact files emitted for each."""
        out = self._exec(["vendor", "--list", "--json"])
        parsed = _decode_json_output(out, "moonwater vendor --list --json")
        if not isinstance(parsed, list):
            raise MoonwaterError(
                "expected JSON array from `moonwater vendor --list --json`",
                kind="invalid_output",
            )
        return cast(list[VendorListEntry], parsed)

    def vendor(
        self,
        tool_id: str,
        out_dir: str | Path,
        *,
        force: bool = False,
    ) -> VendorResult:
        """Emit a ready-to-compile vendored Rust copy of ``tool_id`` into ``out_dir``."""
        args: list[str] = ["vendor", tool_id, "--out", os.fspath(out_dir)]
        if force:
            args.append("--force")
        args.append("--json")
        out = self._exec(args)
        parsed = _decode_json_output(out, f"moonwater vendor {tool_id} --json")
        if not isinstance(parsed, dict):
            raise MoonwaterError(
                f"expected JSON object from `moonwater vendor {tool_id} --json`",
                kind="invalid_output",
            )
        return cast(VendorResult, parsed)

    # ------------------------------------------------------------------
    # Typed high-level helpers for all 11 shipped microtools
    # ------------------------------------------------------------------

    def _run_data(
        self,
        tool_id: str,
        config: Mapping[str, Any],
        data: DataInput,
        *,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        input_bytes, input_path = _split_data_input(data)
        return self.run(
            tool_id,
            config,
            input_bytes=input_bytes,
            input_path=input_path,
            decompress=decompress,
            limits=limits,
        )

    def seq_detect(
        self,
        data: DataInput,
        *,
        limits: ExecLimits | None = None,
    ) -> SeqDetectResult:
        """Inspect leading bytes to classify FASTA, FASTQ, compressed, empty, or unknown."""
        raw = self._run_data("moonwater.seq-detect", {}, data, limits=limits)
        payload = _decode_json_output(raw, "moonwater.seq-detect")
        return SeqDetectResult.from_dict(payload)

    def seq_stats(
        self,
        data: DataInput,
        *,
        format: SeqFormat,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> SeqStatsResult:
        """Compute exact FASTA/FASTQ summary statistics (explicit ``format`` required)."""
        raw = self._run_data(
            "moonwater.seq-stats",
            {"format": format},
            data,
            decompress=decompress,
            limits=limits,
        )
        payload = _decode_json_output(raw, "moonwater.seq-stats")
        return SeqStatsResult.from_dict(payload)

    def seq_qual(
        self,
        data: DataInput,
        *,
        encoding: PhredEncoding,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> SeqQualResult:
        """Compute exact FASTQ Phred quality statistics (explicit ``encoding`` required)."""
        raw = self._run_data(
            "moonwater.seq-qual",
            {"encoding": encoding},
            data,
            decompress=decompress,
            limits=limits,
        )
        payload = _decode_json_output(raw, "moonwater.seq-qual")
        return SeqQualResult.from_dict(payload)

    def seq_filter(
        self,
        data: DataInput,
        *,
        format: SeqFormat,
        min_length: int = 0,
        max_length: int = 1_000_000_000,
        max_n_bases: int = 1_000_000_000,
        line_width: int = 0,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Filter plain-text FASTA/FASTQ records by exact length and N-base bounds."""
        return self._run_data(
            "moonwater.seq-filter",
            {
                "format": format,
                "minLength": min_length,
                "maxLength": max_length,
                "maxNBases": max_n_bases,
                "lineWidth": line_width,
            },
            data,
            decompress=decompress,
            limits=limits,
        )

    def seq_revcomp(
        self,
        data: DataInput,
        *,
        format: SeqFormat,
        alphabet: Alphabet = "dna",
        unknown_byte_policy: UnknownBytePolicy = "reject",
        line_width: int = 0,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Reverse-complement DNA or RNA FASTA/FASTQ records using full IUPAC tables."""
        return self._run_data(
            "moonwater.seq-revcomp",
            {
                "format": format,
                "alphabet": alphabet,
                "unknownBytePolicy": unknown_byte_policy,
                "lineWidth": line_width,
            },
            data,
            decompress=decompress,
            limits=limits,
        )

    def seq_kmer(
        self,
        data: DataInput,
        *,
        format: SeqFormat,
        alphabet: Alphabet = "dna",
        k: int = 21,
        canonical: bool = True,
        ambiguous_base_policy: AmbiguousBasePolicy = "skip",
        min_count: int = 1,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> SeqKmerResult:
        """Count exact 2-bit-packed DNA or RNA k-mers (1 <= k <= 31)."""
        raw = self._run_data(
            "moonwater.seq-kmer",
            {
                "format": format,
                "alphabet": alphabet,
                "k": k,
                "canonical": canonical,
                "ambiguousBasePolicy": ambiguous_base_policy,
                "minCount": min_count,
            },
            data,
            decompress=decompress,
            limits=limits,
        )
        payload = _decode_json_output(raw, "moonwater.seq-kmer")
        return SeqKmerResult.from_dict(payload)

    def bed_merge(
        self,
        data: DataInput,
        *,
        distance: int = 0,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Sort and merge plain-text BED3+ intervals within ``distance`` bases."""
        return self._run_data(
            "moonwater.bed-merge",
            {"distance": distance},
            data,
            decompress=decompress,
            limits=limits,
        )

    def bed_stats(
        self,
        data: DataInput,
        *,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> BedStatsResult:
        """Compute exact genome-wide and per-chromosome BED3+ interval statistics."""
        raw = self._run_data(
            "moonwater.bed-stats",
            {},
            data,
            decompress=decompress,
            limits=limits,
        )
        payload = _decode_json_output(raw, "moonwater.bed-stats")
        return BedStatsResult.from_dict(payload)

    def vcf_filter(
        self,
        data: DataInput,
        *,
        pass_only: bool = False,
        biallelic_only: bool = False,
        variant_type: VcfVariantType = "all",
        min_qual: int = 0,
        missing_qual_policy: MissingQualPolicy = "keep",
        chrom: str = "",
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Stream-filter plain-text VCF 4.x variant records by FILTER, biallelic status, variant type, QUAL, and CHROM."""
        return self._run_data(
            "moonwater.vcf-filter",
            {
                "passOnly": pass_only,
                "biallelicOnly": biallelic_only,
                "variantType": variant_type,
                "minQual": min_qual,
                "missingQualPolicy": missing_qual_policy,
                "chrom": chrom,
            },
            data,
            decompress=decompress,
            limits=limits,
        )

    def vcf_stats(
        self,
        data: DataInput,
        *,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> VcfStatsResult:
        """Compute exact genome-wide and per-chromosome VCF 4.x variant statistics."""
        raw = self._run_data(
            "moonwater.vcf-stats",
            {},
            data,
            decompress=decompress,
            limits=limits,
        )
        payload = _decode_json_output(raw, "moonwater.vcf-stats")
        return VcfStatsResult.from_dict(payload)

    def gzip_decompress(
        self,
        data: DataInput,
        *,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Decompress RFC 1952 single-member, multi-member gzip, or BGZF streams."""
        return self._run_data("moonwater.gzip-decompress", {}, data, limits=limits)


__all__ = [
    "DataInput",
    "Moonwater",
    "resolve_binary",
]
