"""Thin, zero-dependency Python client for the ``moonwater`` CLI.

This module contains only process orchestration, explicit parameter marshaling,
and typed response decoding—never alternative scientific algorithms
(Constitution Article 11).

Binary resolution order (deterministic; never alters scientific configuration):
    1. Explicit ``binary`` path argument passed to :class:`Moonwater`
    2. ``MOONWATER_BIN`` environment variable
    3. Bundled platform-wheel binary at ``moonwater/_bin/moonwater`` (or ``moonwater.exe`` on Windows)
    4. Native ``moonwater`` on ``PATH`` (skipping Python console-script wrappers)
"""

from __future__ import annotations

import contextlib
import json
import os
import shutil
import subprocess
import tempfile
from collections.abc import Mapping, Sequence
from dataclasses import replace
from pathlib import Path
from typing import Any, Literal, cast

from .errors import (
    EXIT_CONFIG,
    MoonwaterBinaryNotFoundError,
    MoonwaterConfigError,
    MoonwaterError,
    error_from_process,
)
from .types import (
    AlleleConcordanceResult,
    Alphabet,
    AmbiguousBasePolicy,
    BamAlleleCountsNonSnpPolicy,
    BamAlleleCountsResult,
    BamChimericResult,
    BamDepthResult,
    BamModBase,
    BamStatsResult,
    BedIntersectMode,
    BedMapOperation,
    BedNucGcDenominator,
    BedSampleOrder,
    BedSampleWhenFewer,
    BedStatsResult,
    BgzfFormat,
    ChromMismatchPolicy,
    ChromOrder,
    ChromRenameFormat,
    ChromRenameUnmappedPolicy,
    CompileProfile,
    CompileTarget,
    CompiledRecipeResult,
    ConcordanceMatchMode,
    DecompressCodec,
    DoctorResult,
    ExecLimits,
    FastqIdMatching,
    FastqMismatchPolicy,
    FastqPairCheckResult,
    GffBedColumns,
    GffFormat,
    GffStatsResult,
    MissingFormatPolicy,
    MissingQualPolicy,
    MlpDuplicateFeaturePolicy,
    MlpFeatureFormat,
    MlpInferResult,
    MlpMissingFeaturePolicy,
    MlpOutputActivation,
    PhredEncoding,
    PhredOffset,
    QualityTrimMode,
    ReceiptVerificationResult,
    RecipeCheckResult,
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
    ThreadsSpec,
    UnknownBytePolicy,
    VcfBedIntersectMode,
    VcfConcordanceResult,
    VcfStatsResult,
    VcfVariantType,
    VendorListEntry,
    VendorResult,
)

DataInput = bytes | Path
SinglePortInput = bytes | Path | str
PortInput = SinglePortInput | Sequence[SinglePortInput]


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


_BUNDLED_WRAPPER_MARKER = b"moonwater._cli_entry"


def _bundled_binary_path() -> Path:
    exe_name = "moonwater.exe" if os.name == "nt" else "moonwater"
    return Path(__file__).resolve().parent / "_bin" / exe_name


def _is_python_entrypoint_wrapper(path: str) -> bool:
    """Return True if ``path`` looks like a pip-generated ``moonwater._cli_entry`` wrapper.

    Checks up to the first 8192 bytes (POSIX script launchers) and the last 8192
    bytes when larger (Windows ``.exe`` launchers appending a zip payload at EOF).
    """
    try:
        with open(path, "rb") as fh:
            head = fh.read(8192)
            if _BUNDLED_WRAPPER_MARKER in head:
                return True
            fh.seek(0, os.SEEK_END)
            size = fh.tell()
            if size > 8192:
                fh.seek(max(0, size - 8192))
                tail = fh.read(8192)
                if _BUNDLED_WRAPPER_MARKER in tail:
                    return True
    except OSError:
        return False
    return False


def _which_native_moonwater() -> str | None:
    """Search ``PATH`` for a native ``moonwater`` executable, skipping Python wrappers."""
    raw_path = os.environ.get("PATH", "")
    if not raw_path:
        return None
    for entry in raw_path.split(os.pathsep):
        if not entry:
            continue
        candidate = shutil.which("moonwater", path=entry)
        if candidate is None:
            continue
        if _is_python_entrypoint_wrapper(candidate):
            continue
        return candidate
    return None


def resolve_binary(binary: str | Path | None = None) -> str:
    """Resolve the ``moonwater`` executable path deterministically.

    Resolution order:
        1. Explicit ``binary`` argument (if not ``None``)
        2. ``MOONWATER_BIN`` environment variable (locates binary only; never
           alters scientific configuration)
        3. Bundled wheel binary at ``moonwater/_bin/moonwater`` (or
           ``moonwater.exe`` on Windows) if present and executable
        4. Native ``moonwater`` on ``PATH`` (skipping Python console-script
           wrappers to prevent recursion)

    Raises:
        MoonwaterBinaryNotFoundError: If no executable binary can be resolved.
    """
    if binary is not None:
        return _validate_candidate(os.fspath(binary), "explicit binary argument")

    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin is not None and env_bin != "":
        return _validate_candidate(env_bin, "MOONWATER_BIN")

    bundled = _bundled_binary_path()
    if bundled.is_file() and os.access(bundled, os.X_OK):
        return os.fspath(bundled)

    found = _which_native_moonwater()
    if found is not None:
        return found

    raise MoonwaterBinaryNotFoundError(
        "could not locate the native `moonwater` CLI executable: install a "
        "self-contained `moonwater` platform wheel, pass `binary=...`, set "
        "`MOONWATER_BIN`, or install native `moonwater` on PATH "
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


def _encode_config_json(config: Mapping[str, Any]) -> str:
    try:
        return json.dumps(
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


def _prepare_input_ports(
    input_ports: Mapping[str, PortInput],
    stack: contextlib.ExitStack,
) -> tuple[list[str], bytes | None]:
    """Encode named input ports as ``--input-port <name>=<path>`` CLI args.

    Supports ``Path`` / ``str`` filesystem paths, in-memory ``bytes`` (using
    stdin ``-`` when a single bytes item is passed, or automatically cleaned-up
    temporary files inside ``stack`` when multiple bytes items are supplied),
    and variadic ``Sequence`` values (emitted as repeated ``--input-port``
    flags in caller order per ADR-0026).
    """
    if not isinstance(input_ports, Mapping) or not input_ports:
        raise MoonwaterConfigError(
            "`input_ports` must be a non-empty mapping of port names to Path, str, bytes, or sequences thereof",
            exit_code=EXIT_CONFIG,
        )

    # Preserve sorted port-name order while keeping exact item order within variadic ports.
    items: list[tuple[str, str, str | bytes]] = []
    bytes_count = 0
    for port_name, value in sorted(input_ports.items()):
        if not isinstance(port_name, str) or not port_name:
            raise MoonwaterConfigError(
                "input port names must be non-empty strings",
                exit_code=EXIT_CONFIG,
            )
        if isinstance(value, (Path, str)):
            items.append((port_name, "path", os.fspath(value)))
        elif isinstance(value, (bytes, bytearray, memoryview)):
            items.append((port_name, "bytes", bytes(value)))
            bytes_count += 1
        elif isinstance(value, Sequence):
            if not value:
                raise MoonwaterConfigError(
                    f"variadic input port {port_name!r} must be a non-empty sequence",
                    exit_code=EXIT_CONFIG,
                )
            for idx, elem in enumerate(value):
                if isinstance(elem, (Path, str)):
                    items.append((port_name, "path", os.fspath(elem)))
                elif isinstance(elem, (bytes, bytearray, memoryview)):
                    items.append((port_name, "bytes", bytes(elem)))
                    bytes_count += 1
                else:
                    raise TypeError(
                        f"input port {port_name!r}[{idx}] must be `bytes`, `Path`, or `str`, not {type(elem).__name__}"
                    )
        else:
            raise TypeError(
                f"input port {port_name!r} must be `bytes`, `Path`, `str`, or a sequence thereof, not {type(value).__name__}"
            )

    stdin_payload: bytes | None = None
    tmp_dir: Path | None = None
    if bytes_count > 1:
        tmp_dir = Path(
            stack.enter_context(tempfile.TemporaryDirectory(prefix="moonwater-ports-"))
        )

    args: list[str] = []
    bytes_idx = 0
    for port_name, kind, payload in items:
        if kind == "path":
            assert isinstance(payload, str)
            args.extend(("--input-port", f"{port_name}={payload}"))
        else:
            assert isinstance(payload, bytes)
            if bytes_count == 1:
                args.extend(("--input-port", f"{port_name}=-"))
                stdin_payload = payload
            else:
                assert tmp_dir is not None
                tmp_file = tmp_dir / f"port_{bytes_idx}.bin"
                tmp_file.write_bytes(payload)
                bytes_idx += 1
                args.extend(("--input-port", f"{port_name}={os.fspath(tmp_file)}"))
    return args, stdin_payload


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

    def doctor(self) -> DoctorResult:
        """Run offline CLI self-checks via ``moonwater doctor --json``."""
        out = self._exec(["doctor", "--json"])
        payload = _decode_json_output(out, "moonwater doctor --json")
        if not isinstance(payload, dict):
            raise MoonwaterError(
                "expected JSON object from `moonwater doctor --json`",
                kind="invalid_output",
            )
        return DoctorResult.from_dict(payload)

    def run(
        self,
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
        if input_bytes is not None and input_path is not None:
            raise MoonwaterConfigError(
                "specify only one of `input_bytes` or `input_path`",
                exit_code=EXIT_CONFIG,
            )
        config_json = _encode_config_json(config)

        args: list[str] = ["run", tool_id, "--config", config_json]
        args.extend(_decompress_cli_args(decompress))
        if input_path is not None:
            args.extend(("--input", os.fspath(input_path)))
        if output_path is not None:
            args.extend(("--output", os.fspath(output_path)))
        if receipt_path is not None:
            args.extend(("--receipt", os.fspath(receipt_path)))
        if limits is not None:
            args.extend(limits.to_cli_args())

        stdin_payload = None if input_path is not None else (input_bytes if input_bytes is not None else b"")
        return self._exec(args, stdin_bytes=stdin_payload)

    def run_multi(
        self,
        tool_id: str,
        config: Mapping[str, Any],
        *,
        input_ports: Mapping[str, PortInput],
        output_path: str | Path | None = None,
        receipt_path: str | Path | None = None,
        reference_fai: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Execute a multi-input microtool with named ``input_ports`` bindings (ADR-0007)."""
        config_json = _encode_config_json(config)

        with contextlib.ExitStack() as stack:
            port_args, stdin_payload = _prepare_input_ports(input_ports, stack)
            args: list[str] = ["run", tool_id, "--config", config_json, *port_args]
            if reference_fai is not None:
                args.extend(("--reference-fai", os.fspath(reference_fai)))
            if output_path is not None:
                args.extend(("--output", os.fspath(output_path)))
            if receipt_path is not None:
                args.extend(("--receipt", os.fspath(receipt_path)))
            if limits is not None:
                args.extend(limits.to_cli_args())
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
        input_ports: Mapping[str, PortInput] | None = None,
        output_path: str | Path | None = None,
        receipt_path: str | Path | None = None,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Validate and execute a linear, fan-out, or multi-port DAG recipe via ``moonwater run-recipe``."""
        if input_ports is not None and (input_bytes is not None or input_path is not None):
            raise MoonwaterConfigError(
                "cannot combine `input_ports` with `input_bytes` or `input_path`",
                exit_code=EXIT_CONFIG,
            )
        if input_bytes is not None and input_path is not None:
            raise MoonwaterConfigError(
                "specify only one of `input_bytes` or `input_path`",
                exit_code=EXIT_CONFIG,
            )

        with contextlib.ExitStack() as stack:
            args: list[str] = ["run-recipe", os.fspath(recipe_path)]
            args.extend(_decompress_cli_args(decompress))
            stdin_payload: bytes | None = None
            if input_ports is not None:
                port_args, stdin_payload = _prepare_input_ports(input_ports, stack)
                args.extend(port_args)
            elif input_path is not None:
                args.extend(("--input", os.fspath(input_path)))
            else:
                stdin_payload = input_bytes if input_bytes is not None else b""

            if output_path is not None:
                args.extend(("--output", os.fspath(output_path)))
            if receipt_path is not None:
                args.extend(("--receipt", os.fspath(receipt_path)))
            if limits is not None:
                args.extend(limits.to_cli_args())

            return self._exec(args, stdin_bytes=stdin_payload)

    def verify_receipt(
        self,
        receipt_path: str | Path,
        *,
        input_bytes: bytes | None = None,
        input_path: str | Path | None = None,
        input_ports: Mapping[str, PortInput] | None = None,
        recipe_path: str | Path | None = None,
        output_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> ReceiptVerificationResult:
        """Offline-verify an ADR-0008 provenance receipt via ``moonwater verify-receipt --json``.

        Raises ``MoonwaterInputError`` (exit code 2) on malformed receipts or any
        input, recipe, recomputed output, or supplied output digest mismatch.
        """
        if input_ports is not None and (input_bytes is not None or input_path is not None):
            raise MoonwaterConfigError(
                "cannot combine `input_ports` with `input_bytes` or `input_path`",
                exit_code=EXIT_CONFIG,
            )
        if input_bytes is not None and input_path is not None:
            raise MoonwaterConfigError(
                "specify only one of `input_bytes` or `input_path`",
                exit_code=EXIT_CONFIG,
            )

        with contextlib.ExitStack() as stack:
            args: list[str] = ["verify-receipt", os.fspath(receipt_path)]
            stdin_payload: bytes | None = None
            if input_ports is not None:
                port_args, stdin_payload = _prepare_input_ports(input_ports, stack)
                args.extend(port_args)
            elif input_path is not None:
                args.extend(("--input", os.fspath(input_path)))
            else:
                stdin_payload = input_bytes if input_bytes is not None else b""

            if recipe_path is not None:
                args.extend(("--recipe", os.fspath(recipe_path)))
            if output_path is not None:
                args.extend(("--output", os.fspath(output_path)))
            if limits is not None:
                args.extend(limits.to_cli_args())
            args.append("--json")

            out = self._exec(args, stdin_bytes=stdin_payload)

        payload = _decode_json_output(out, "moonwater verify-receipt --json")
        if not isinstance(payload, dict):
            raise MoonwaterError(
                "expected JSON object from `moonwater verify-receipt --json`",
                kind="invalid_output",
            )
        return ReceiptVerificationResult.from_dict(payload)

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

    def compile_recipe(
        self,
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
        if target not in ("native", "wasm32-unknown-unknown", "wasm32-wasip1"):
            raise MoonwaterConfigError(
                f"invalid compile target {target!r}; expected 'native', "
                "'wasm32-unknown-unknown', or 'wasm32-wasip1'",
                exit_code=EXIT_CONFIG,
            )
        if profile not in ("release", "dev"):
            raise MoonwaterConfigError(
                f"invalid compile profile {profile!r}; expected 'release' or 'dev'",
                exit_code=EXIT_CONFIG,
            )
        if verify_input is not None and verify_input_ports is not None:
            raise MoonwaterConfigError(
                "specify only one of `verify_input` or `verify_input_ports`",
                exit_code=EXIT_CONFIG,
            )

        with contextlib.ExitStack() as stack:
            if isinstance(recipe, Mapping):
                recipe_json = _encode_config_json(recipe)
                tmp_dir = Path(
                    stack.enter_context(tempfile.TemporaryDirectory(prefix="moonwater-recipe-"))
                )
                recipe_file = tmp_dir / "recipe.json"
                recipe_file.write_text(recipe_json, encoding="utf-8")
                recipe_path = os.fspath(recipe_file)
            elif isinstance(recipe, (str, Path)):
                recipe_path = os.fspath(recipe)
            else:
                raise TypeError(
                    "recipe must be a Mapping, `str`, or `pathlib.Path`, not "
                    f"{type(recipe).__name__}"
                )

            args: list[str] = [
                "compile-recipe",
                recipe_path,
                "--out",
                os.fspath(out_dir),
                "--target",
                target,
                "--profile",
                profile,
                "--json",
            ]
            if emit_only:
                args.append("--emit-only")
            if target_dir is not None:
                args.extend(("--target-dir", os.fspath(target_dir)))
            if no_offline:
                args.append("--no-offline")
            if verify_input is not None:
                args.extend(("--verify-input", os.fspath(verify_input)))
            if verify_input_ports is not None:
                if not isinstance(verify_input_ports, Mapping) or not verify_input_ports:
                    raise MoonwaterConfigError(
                        "`verify_input_ports` must be a non-empty mapping of port names to paths",
                        exit_code=EXIT_CONFIG,
                    )
                for port_name, port_path in sorted(verify_input_ports.items()):
                    if not isinstance(port_name, str) or not port_name:
                        raise MoonwaterConfigError(
                            "verify_input_ports keys must be non-empty strings",
                            exit_code=EXIT_CONFIG,
                        )
                    if not isinstance(port_path, (str, Path)):
                        raise TypeError(
                            f"verify_input_ports[{port_name!r}] must be `Path` or `str`, "
                            f"not {type(port_path).__name__}"
                        )
                    args.extend(("--verify-input-port", f"{port_name}={os.fspath(port_path)}"))
            if force:
                args.append("--force")

            out = self._exec(args)

        payload = _decode_json_output(out, "moonwater compile-recipe --json")
        if not isinstance(payload, dict):
            raise MoonwaterError(
                "expected JSON object from `moonwater compile-recipe --json`",
                kind="invalid_output",
            )
        return CompiledRecipeResult.from_dict(payload)

    def mcp_command(
        self,
        *,
        root: str | Path | None = None,
        read_only: bool = False,
        max_inline_bytes: int | None = None,
    ) -> list[str]:
        """Build the stdio argv list for ``moonwater mcp`` suitable for any MCP client config."""
        if max_inline_bytes is not None:
            if isinstance(max_inline_bytes, bool) or not isinstance(max_inline_bytes, int):
                raise TypeError(
                    "max_inline_bytes must be a positive integer or None, "
                    f"got {type(max_inline_bytes).__name__}"
                )
            if max_inline_bytes <= 0:
                raise MoonwaterConfigError(
                    f"max_inline_bytes must be positive, got {max_inline_bytes}",
                    exit_code=EXIT_CONFIG,
                )

        cmd: list[str] = [self.binary_path, "mcp"]
        if root is not None:
            cmd.extend(("--root", os.fspath(root)))
        if read_only:
            cmd.append("--read-only")
        if max_inline_bytes is not None:
            cmd.extend(("--max-inline-bytes", str(max_inline_bytes)))
        return cmd

    # ------------------------------------------------------------------
    # Typed high-level helpers for all 32 shipped microtools
    # ------------------------------------------------------------------

    def _run_data(
        self,
        tool_id: str,
        config: Mapping[str, Any],
        data: DataInput,
        *,
        output_path: str | Path | None = None,
        decompress: DecompressCodec | None = None,
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        input_bytes, input_path = _split_data_input(data)
        return self.run(
            tool_id,
            config,
            input_bytes=input_bytes,
            input_path=input_path,
            output_path=output_path,
            receipt_path=receipt_path,
            decompress=decompress,
            limits=limits,
        )

    def seq_detect(
        self,
        data: DataInput,
        *,
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> SeqDetectResult:
        """Inspect leading bytes to classify FASTA, FASTQ, compressed, empty, or unknown."""
        raw = self._run_data(
            "moonwater.seq-detect",
            {},
            data,
            receipt_path=receipt_path,
            limits=limits,
        )
        payload = _decode_json_output(raw, "moonwater.seq-detect")
        return SeqDetectResult.from_dict(payload)

    def seq_stats(
        self,
        data: DataInput,
        *,
        format: SeqFormat,
        decompress: DecompressCodec | None = None,
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> SeqStatsResult:
        """Compute exact FASTA/FASTQ summary statistics (explicit ``format`` required)."""
        raw = self._run_data(
            "moonwater.seq-stats",
            {"format": format},
            data,
            decompress=decompress,
            receipt_path=receipt_path,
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
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> SeqQualResult:
        """Compute exact FASTQ Phred quality statistics (explicit ``encoding`` required)."""
        raw = self._run_data(
            "moonwater.seq-qual",
            {"encoding": encoding},
            data,
            decompress=decompress,
            receipt_path=receipt_path,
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
        receipt_path: str | Path | None = None,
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
            receipt_path=receipt_path,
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
        receipt_path: str | Path | None = None,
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
            receipt_path=receipt_path,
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
        receipt_path: str | Path | None = None,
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
            receipt_path=receipt_path,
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
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Sort and merge plain-text BED3+ intervals within ``distance`` bases."""
        return self._run_data(
            "moonwater.bed-merge",
            {"distance": distance},
            data,
            decompress=decompress,
            receipt_path=receipt_path,
            limits=limits,
        )

    def bed_stats(
        self,
        data: DataInput,
        *,
        decompress: DecompressCodec | None = None,
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> BedStatsResult:
        """Compute exact genome-wide and per-chromosome BED3+ interval statistics."""
        raw = self._run_data(
            "moonwater.bed-stats",
            {},
            data,
            decompress=decompress,
            receipt_path=receipt_path,
            limits=limits,
        )
        payload = _decode_json_output(raw, "moonwater.bed-stats")
        return BedStatsResult.from_dict(payload)

    def bed_intersect(
        self,
        a: DataInput,
        b: DataInput,
        *,
        mode: BedIntersectMode = "intersect",
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Deterministically intersect or overlap-filter two unsorted BED3+ streams (``a`` and ``b``)."""
        _split_data_input(a)
        _split_data_input(b)
        return self.run_multi(
            "moonwater.bed-intersect",
            {"mode": mode},
            input_ports={"a": a, "b": b},
            receipt_path=receipt_path,
            limits=limits,
        )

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
        cfg: dict[str, Any] = {
            "passOnly": pass_only,
            "biallelicOnly": biallelic_only,
            "variantType": variant_type,
            "minQual": min_qual,
            "missingQualPolicy": missing_qual_policy,
            "chrom": chrom,
        }
        if sample_index != 0 or min_vaf or max_vaf or min_alt_reads > 0 or missing_format_policy != "drop":
            cfg["sampleIndex"] = sample_index
            cfg["minVaf"] = min_vaf
            cfg["maxVaf"] = max_vaf
            cfg["minAltReads"] = min_alt_reads
            cfg["missingFormatPolicy"] = missing_format_policy
        return self._run_data(
            "moonwater.vcf-filter",
            cfg,
            data,
            decompress=decompress,
            receipt_path=receipt_path,
            limits=limits,
        )

    def vcf_stats(
        self,
        data: DataInput,
        *,
        include_sv_breakdown: bool = False,
        decompress: DecompressCodec | None = None,
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> VcfStatsResult:
        """Compute exact genome-wide and per-chromosome VCF 4.x variant statistics."""
        config: dict[str, Any] = {"includeSvBreakdown": True} if include_sv_breakdown else {}
        raw = self._run_data(
            "moonwater.vcf-stats",
            config,
            data,
            decompress=decompress,
            receipt_path=receipt_path,
            limits=limits,
        )
        payload = _decode_json_output(raw, "moonwater.vcf-stats")
        return VcfStatsResult.from_dict(payload)

    def vcf_bed_intersect(
        self,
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
        _split_data_input(variants)
        _split_data_input(regions)
        config: dict[str, Any] = {
            "mode": mode,
            "chromMismatchPolicy": chrom_mismatch_policy,
        }
        if use_sv_end:
            config["useSvEnd"] = True
        return self.run_multi(
            "moonwater.vcf-bed-intersect",
            config,
            input_ports={"variants": variants, "regions": regions},
            receipt_path=receipt_path,
            limits=limits,
        )

    def fastq_pair_check(
        self,
        r1: DataInput,
        r2: DataInput,
        *,
        id_matching: FastqIdMatching = "illumina",
        mismatch_policy: FastqMismatchPolicy = "report",
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> FastqPairCheckResult:
        """Audit two plain-text paired-end FASTQ streams (``r1`` and ``r2``) in single-pass lockstep."""
        _split_data_input(r1)
        _split_data_input(r2)
        raw = self.run_multi(
            "moonwater.fastq-pair-check",
            {
                "idMatching": id_matching,
                "mismatchPolicy": mismatch_policy,
            },
            input_ports={"r1": r1, "r2": r2},
            receipt_path=receipt_path,
            limits=limits,
        )
        payload = _decode_json_output(raw, "moonwater.fastq-pair-check")
        return FastqPairCheckResult.from_dict(payload)

    def bgzf_compress(
        self,
        data: DataInput,
        *,
        format: BgzfFormat = "bgzf",
        compression_level: int = 6,
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Deterministically compress raw bytes into SAMv1 BGZF or single-member RFC 1952 gzip."""
        return self._run_data(
            "moonwater.bgzf-compress",
            {
                "format": format,
                "compressionLevel": compression_level,
            },
            data,
            receipt_path=receipt_path,
            limits=limits,
        )

    def gzip_decompress(
        self,
        data: DataInput,
        *,
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Decompress RFC 1952 single-member, multi-member gzip, or BGZF streams."""
        return self._run_data(
            "moonwater.gzip-decompress",
            {},
            data,
            receipt_path=receipt_path,
            limits=limits,
        )

    def redact(
        self,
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
        return self._run_data(
            "moonwater.redact",
            {
                "format": format,
                "seed": seed,
                "qualities": qualities,
                "preserveMateSuffix": preserve_mate_suffix,
                "chromPolicy": chrom_policy,
                "coordinateShift": coordinate_shift,
                "infoPolicy": info_policy,
            },
            source,
            decompress=decompress,
            receipt_path=receipt_path,
            limits=limits,
        )

    def seq_trim(
        self,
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
        effective_limits = limits
        if threads is not None:
            if threads != "auto" and (not isinstance(threads, int) or isinstance(threads, bool)):
                raise TypeError(
                    f"threads must be an int, 'auto', or None, got {threads!r}"
                )
            if effective_limits is None:
                effective_limits = ExecLimits(threads=threads)
            elif effective_limits.threads is not None and effective_limits.threads != threads:
                raise MoonwaterConfigError(
                    "cannot pass conflicting `threads` and `limits.threads`",
                    exit_code=EXIT_CONFIG,
                )
            else:
                effective_limits = replace(effective_limits, threads=threads)

        config: dict[str, Any] = {
            "phredOffset": phred_offset,
            "trimLeft": trim_left,
            "trimRight": trim_right,
            "adapter3Prime": adapter_3prime,
            "adapterMinOverlap": adapter_min_overlap,
            "qualityTrimMode": quality_trim_mode,
            "qualityThreshold": quality_threshold,
            "trim5PrimeQuality": trim_5prime_quality,
            "minLength": min_length,
        }
        if umi_length != 0:
            config["umiLength"] = umi_length
        if umi_skip != 0:
            config["umiSkip"] = umi_skip
        if umi_read_end != "5prime":
            config["umiReadEnd"] = umi_read_end
        if umi_header_separator != "_":
            config["umiHeaderSeparator"] = umi_header_separator
        if poly_g_min_len is not None:
            config["polyGMinLen"] = poly_g_min_len
        if poly_g_max_mismatches != 0:
            config["polyGMaxMismatches"] = poly_g_max_mismatches
        if adapter_max_edits != 0:
            config["adapterMaxEdits"] = adapter_max_edits

        return self._run_data(
            "moonwater.seq-trim",
            config,
            source,
            decompress=decompress,
            receipt_path=receipt_path,
            limits=effective_limits,
        )

    def bed_complement(
        self,
        intervals: DataInput,
        genome: DataInput,
        *,
        chrom_order: ChromOrder = "genome",
        chrom_mismatch_policy: ChromMismatchPolicy = "reject",
        limits: ExecLimits | None = None,
        receipt_path: str | Path | None = None,
    ) -> bytes:
        """Compute the exact genomic complement of unsorted BED3+ ``intervals`` against a ``genome`` table."""
        _split_data_input(intervals)
        _split_data_input(genome)
        return self.run_multi(
            "moonwater.bed-complement",
            {
                "chromOrder": chrom_order,
                "chromMismatchPolicy": chrom_mismatch_policy,
            },
            input_ports={"intervals": intervals, "genome": genome},
            receipt_path=receipt_path,
            limits=limits,
        )

    def bed_slop(
        self,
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
        _split_data_input(intervals)
        _split_data_input(genome)
        return self.run_multi(
            "moonwater.bed-slop",
            {
                "left": left,
                "right": right,
                "strandAware": strand_aware,
                "chromMismatchPolicy": chrom_mismatch_policy,
            },
            input_ports={"intervals": intervals, "genome": genome},
            receipt_path=receipt_path,
            limits=limits,
        )

    def vcf_normalize(
        self,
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
        _split_data_input(variants)
        _split_data_input(reference)
        return self.run_multi(
            "moonwater.vcf-normalize",
            {
                "refMismatchPolicy": ref_mismatch_policy,
                "chromMismatchPolicy": chrom_mismatch_policy,
            },
            input_ports={"variants": variants, "reference": reference},
            reference_fai=reference_fai,
            receipt_path=receipt_path,
            limits=limits,
        )

    def vcf_concordance(
        self,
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
        _split_data_input(truth)
        _split_data_input(query)
        cfg: dict[str, object] = {
            "matchMode": match_mode,
            "passOnly": pass_only,
            "compareGenotypes": compare_genotypes,
            "sampleIndex": sample_index,
            "phaseSensitive": phase_sensitive,
            "chromMismatchPolicy": chrom_mismatch_policy,
        }
        if assume_sorted:
            cfg["assumeSorted"] = True
        raw = self.run_multi(
            "moonwater.vcf-concordance",
            cfg,
            input_ports={"truth": truth, "query": query},
            receipt_path=receipt_path,
            limits=limits,
        )
        payload = _decode_json_output(raw, "moonwater.vcf-concordance")
        return VcfConcordanceResult.from_dict(payload)

    def gff_stats(
        self,
        source: DataInput,
        *,
        format: GffFormat,
        decompress: DecompressCodec | None = None,
        limits: ExecLimits | None = None,
        receipt_path: str | Path | None = None,
    ) -> GffStatsResult:
        """Compute exact GFF3/GTF annotation summary statistics (explicit ``format`` required)."""
        raw = self._run_data(
            "moonwater.gff-stats",
            {"format": format},
            source,
            decompress=decompress,
            receipt_path=receipt_path,
            limits=limits,
        )
        payload = _decode_json_output(raw, "moonwater.gff-stats")
        return GffStatsResult.from_dict(payload)

    def gff_to_bed(
        self,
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
        return self._run_data(
            "moonwater.gff-to-bed",
            {
                "format": format,
                "featureType": feature_type,
                "bedColumns": bed_columns,
                "nameAttribute": name_attribute,
            },
            source,
            decompress=decompress,
            receipt_path=receipt_path,
            limits=limits,
        )

    @staticmethod
    def _resolve_receipt(
        receipt: str | Path | None,
        receipt_path: str | Path | None,
    ) -> str | Path | None:
        if receipt is not None and receipt_path is not None:
            if os.fspath(receipt) != os.fspath(receipt_path):
                raise MoonwaterConfigError(
                    "cannot pass conflicting `receipt` and `receipt_path`",
                    exit_code=EXIT_CONFIG,
                )
        return receipt if receipt is not None else receipt_path

    @staticmethod
    def _resolve_decompressed_limit(
        max_decompressed_bytes: int | None,
        limits: ExecLimits | None,
    ) -> ExecLimits | None:
        effective_limits = limits
        if max_decompressed_bytes is not None:
            if not isinstance(max_decompressed_bytes, int) or isinstance(
                max_decompressed_bytes, bool
            ):
                raise TypeError(
                    "max_decompressed_bytes must be an int or None, got "
                    f"{type(max_decompressed_bytes).__name__}"
                )
            if effective_limits is None:
                effective_limits = ExecLimits(
                    max_decompressed_bytes=max_decompressed_bytes
                )
            elif (
                effective_limits.max_decompressed_bytes is not None
                and effective_limits.max_decompressed_bytes != max_decompressed_bytes
            ):
                raise MoonwaterConfigError(
                    "cannot pass conflicting `max_decompressed_bytes` and `limits.max_decompressed_bytes`",
                    exit_code=EXIT_CONFIG,
                )
            else:
                effective_limits = replace(
                    effective_limits, max_decompressed_bytes=max_decompressed_bytes
                )
        return effective_limits

    def bam_stats(
        self,
        input_data: DataInput,
        *,
        require_bgzf_eof: bool = False,
        max_decompressed_bytes: int | None = None,
        receipt: str | Path | None = None,
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> BamStatsResult:
        """Compute exact streaming SAMv1 §4.2 BAM alignment statistics (flagstat, idxstats, MAPQ, CIGAR)."""
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_decompressed_limit(
            max_decompressed_bytes, limits
        )
        raw = self._run_data(
            "moonwater.bam-stats",
            {"requireBgzfEof": require_bgzf_eof},
            input_data,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )
        payload = _decode_json_output(raw, "moonwater.bam-stats")
        return BamStatsResult.from_dict(payload)

    def bam_umi_stats(
        self,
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
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_decompressed_limit(
            max_decompressed_bytes, limits
        )
        if threads is not None:
            effective_limits = (
                ExecLimits(threads=threads)
                if effective_limits is None
                else replace(effective_limits, threads=threads)
            )
        raw = self._run_data(
            "moonwater.bam-umi-stats",
            {
                "umiTag": umi_tag,
                "groupBy": group_by,
                "primaryOnly": primary_only,
                "excludeUnmapped": exclude_unmapped,
                "minMapq": min_mapq,
                "requireBgzfEof": require_bgzf_eof,
            },
            input_data,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )
        return _decode_json_output(raw, "moonwater.bam-umi-stats")

    def bed_map(
        self,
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
        _split_data_input(targets)
        _split_data_input(values)
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        raw = self.run_multi(
            "moonwater.bed-map",
            {
                "operation": operation,
                "valueColumn": value_column,
                "callThreshold": call_threshold,
                "emptyValue": empty_value,
                "dropEmpty": drop_empty,
                "chromMismatchPolicy": chrom_mismatch_policy,
            },
            input_ports={"targets": targets, "values": values},
            receipt_path=effective_receipt,
            limits=limits,
        )
        return raw.decode("utf-8")

    def bed_sample(
        self,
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
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        raw = self._run_data(
            "moonwater.bed-sample",
            {
                "sampleSize": sample_size,
                "seed": seed,
                "order": order,
                "whenFewer": when_fewer,
            },
            input_data,
            decompress=decompress,
            receipt_path=effective_receipt,
            limits=limits,
        )
        return raw.decode("utf-8")

    def bam_mod_pileup(
        self,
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
        if isinstance(mod_codes, (str, bytes)):
            raise TypeError(
                "mod_codes must be a sequence of modification code strings (e.g. ('m',)), "
                f"not {type(mod_codes).__name__}"
            )
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_decompressed_limit(
            max_decompressed_bytes, limits
        )
        raw = self._run_data(
            "moonwater.bam-mod-pileup",
            {
                "base": base,
                "modCodes": list(mod_codes),
                "minMapq": min_mapq,
                "primaryOnly": primary_only,
                "minModProbByte": min_mod_prob_byte,
                "maxUnmodProbByte": max_unmod_prob_byte,
                "minValidCov": min_valid_cov,
                "requireBgzfEof": require_bgzf_eof,
            },
            input_data,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )
        return raw.decode("utf-8")

    def bam_redact(
        self,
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
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_decompressed_limit(
            max_decompressed_bytes, limits
        )
        return self._run_data(
            "moonwater.bam-redact",
            {
                "seed": seed,
                "scrubHeaders": scrub_headers,
                "scrubReadNames": scrub_read_names,
                "scrubSequences": scrub_sequences,
                "auxTagPolicy": aux_tag_policy,
                "compressionLevel": compression_level,
                "requireBgzfEof": require_bgzf_eof,
            },
            input_data,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )

    def bam_filter(
        self,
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
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_decompressed_limit(
            max_decompressed_bytes, limits
        )
        return self._run_data(
            "moonwater.bam-filter",
            {
                "includeFlags": include_flags,
                "excludeFlags": exclude_flags,
                "minMapq": min_mapq,
                "minReadLength": min_read_length,
                "regions": list(regions) if regions is not None else None,
                "chromMismatchPolicy": chrom_mismatch_policy,
                "stripTags": list(strip_tags) if strip_tags is not None else None,
                "keepTags": list(keep_tags) if keep_tags is not None else None,
                "compressionLevel": compression_level,
                "requireBgzfEof": require_bgzf_eof,
            },
            input_data,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )

    def bam_cat(
        self,
        alignments: Sequence[SinglePortInput],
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
        if (
            not isinstance(alignments, Sequence)
            or isinstance(alignments, (str, bytes, bytearray, memoryview))
            or not alignments
        ):
            raise MoonwaterConfigError(
                "`alignments` must be a non-empty sequence of BAM paths or bytes",
                exit_code=EXIT_CONFIG,
            )
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_decompressed_limit(
            max_decompressed_bytes, limits
        )
        return self.run_multi(
            "moonwater.bam-cat",
            {
                "headerPolicy": header_policy,
                "verifyBlocks": verify_blocks,
                "compressionLevel": compression_level,
                "requireBgzfEof": require_bgzf_eof,
            },
            input_ports={"alignments": list(alignments)},
            output_path=output_path,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )

    def bam_index(
        self,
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
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_decompressed_limit(
            max_decompressed_bytes, limits
        )
        return self._run_data(
            "moonwater.bam-index",
            {
                "format": format,
                "minShift": min_shift,
                "depth": depth,
                "compressionLevel": compression_level,
                "requireBgzfEof": require_bgzf_eof,
            },
            input_data,
            output_path=output_path,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )

    def bcf_to_vcf(
        self,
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
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_decompressed_limit(
            max_decompressed_bytes, limits
        )
        return self._run_data(
            "moonwater.bcf-to-vcf",
            {
                "requireBgzfEof": require_bgzf_eof,
                "stripIdxAttributes": strip_idx_attributes,
            },
            input_data,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )

    def vcf_to_bcf(
        self,
        input_data: DataInput,
        *,
        compression_level: int = 6,
        receipt: str | Path | None = None,
        receipt_path: str | Path | None = None,
        limits: ExecLimits | None = None,
    ) -> bytes:
        """Convert a plain-text VCF 4.x stream to deterministic BGZF GA4GH BCFv2.2."""
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        return self._run_data(
            "moonwater.vcf-to-bcf",
            {
                "compressionLevel": compression_level,
            },
            input_data,
            receipt_path=effective_receipt,
            limits=limits,
        )

    def bam_depth(
        self,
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
        _split_data_input(alignments)
        _split_data_input(targets)
        if isinstance(depth_thresholds, (str, bytes)):
            raise TypeError(
                "depth_thresholds must be a sequence of integers (e.g. (1, 10, 20, 30)), "
                f"not {type(depth_thresholds).__name__}"
            )
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_decompressed_limit(
            max_decompressed_bytes, limits
        )
        cfg: dict[str, Any] = {
            "minMapq": min_mapq,
            "primaryOnly": primary_only,
            "countDeletions": count_deletions,
            "depthThresholds": list(depth_thresholds),
            "chromMismatchPolicy": chrom_mismatch_policy,
            "requireBgzfEof": require_bgzf_eof,
        }
        if include_panel_qc or dropout_depth > 0:
            cfg["includePanelQc"] = include_panel_qc
            cfg["dropoutDepth"] = dropout_depth
        raw = self.run_multi(
            "moonwater.bam-depth",
            cfg,
            input_ports={"alignments": alignments, "targets": targets},
            receipt_path=effective_receipt,
            limits=effective_limits,
        )
        payload = _decode_json_output(raw, "moonwater.bam-depth")
        return BamDepthResult.from_dict(payload)

    def bam_chimeric(
        self,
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
        _split_data_input(alignments)
        _split_data_input(genes)
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_decompressed_limit(
            max_decompressed_bytes, limits
        )
        raw = self.run_multi(
            "moonwater.bam-chimeric",
            {
                "minMapq": min_mapq,
                "minAlignedBases": min_aligned_bases,
                "minClipBases": min_clip_bases,
                "clusterDistance": cluster_distance,
                "minSupportingReads": min_supporting_reads,
                "minIntrachromDistance": min_intrachrom_distance,
                "allowSameGeneItd": allow_same_gene_itd,
                "canonicalizeOrientation": canonicalize_orientation,
                "primaryOnly": primary_only,
                "chromMismatchPolicy": chrom_mismatch_policy,
                "requireBgzfEof": require_bgzf_eof,
            },
            input_ports={"alignments": alignments, "genes": genes},
            receipt_path=effective_receipt,
            limits=effective_limits,
        )
        payload = _decode_json_output(raw, "moonwater.bam-chimeric")
        return BamChimericResult.from_dict(payload)

    @staticmethod
    def _resolve_input_limit(
        max_input_bytes: int | None,
        limits: ExecLimits | None,
    ) -> ExecLimits | None:
        effective_limits = limits
        if max_input_bytes is not None:
            if not isinstance(max_input_bytes, int) or isinstance(
                max_input_bytes, bool
            ):
                raise TypeError(
                    "max_input_bytes must be an int or None, got "
                    f"{type(max_input_bytes).__name__}"
                )
            if effective_limits is None:
                effective_limits = ExecLimits(max_input_bytes=max_input_bytes)
            elif (
                effective_limits.max_input_bytes is not None
                and effective_limits.max_input_bytes != max_input_bytes
            ):
                raise MoonwaterConfigError(
                    "cannot pass conflicting `max_input_bytes` and `limits.max_input_bytes`",
                    exit_code=EXIT_CONFIG,
                )
            else:
                effective_limits = replace(
                    effective_limits, max_input_bytes=max_input_bytes
                )
        return effective_limits

    def bed_windows(
        self,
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
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_input_limit(max_input_bytes, limits)
        config: dict[str, Any] = {
            "windowSize": window_size,
            "minWindowSize": min_window_size,
            "emitName": emit_name,
        }
        if step_size is not None:
            config["stepSize"] = step_size
        return self._run_data(
            "moonwater.bed-windows",
            config,
            genome,
            output_path=output_path,
            decompress=decompress,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )

    def bed_nuc(
        self,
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
        _split_data_input(intervals)
        _split_data_input(reference)
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_input_limit(max_input_bytes, limits)
        return self.run_multi(
            "moonwater.bed-nuc",
            {
                "gcDenominator": gc_denominator,
                "chromMismatchPolicy": chrom_mismatch_policy,
            },
            input_ports={"intervals": intervals, "reference": reference},
            reference_fai=reference_fai,
            output_path=output_path,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )

    def bam_allele_counts(
        self,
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
        _split_data_input(alignments)
        _split_data_input(sites)
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_decompressed_limit(
            max_decompressed_bytes, limits
        )
        cfg: dict[str, Any] = {
            "minMapq": min_mapq,
            "minBaseq": min_baseq,
            "primaryOnly": primary_only,
            "nonSnpPolicy": non_snp_policy,
            "chromMismatchPolicy": chrom_mismatch_policy,
            "requireBgzfEof": require_bgzf_eof,
        }
        if include_strand_counts:
            cfg["includeStrandCounts"] = True
        raw = self.run_multi(
            "moonwater.bam-allele-counts",
            cfg,
            input_ports={"alignments": alignments, "sites": sites},
            output_path=output_path,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )
        json_bytes = Path(output_path).read_bytes() if output_path is not None else raw
        payload = _decode_json_output(json_bytes, "moonwater.bam-allele-counts")
        return BamAlleleCountsResult.from_dict(payload)

    def allele_concordance(
        self,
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
        _split_data_input(sample_a)
        _split_data_input(sample_b)
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        raw = self.run_multi(
            "moonwater.allele-concordance",
            {
                "minDepth": min_depth,
                "homRefMaxAf": hom_ref_max_af,
                "hetMinAf": het_min_af,
                "hetMaxAf": het_max_af,
                "homAltMinAf": hom_alt_min_af,
                "minInformativeSites": min_informative_sites,
                "minConcordance": min_concordance,
                "maxOppositeHomSites": max_opposite_hom_sites,
            },
            input_ports={"sampleA": sample_a, "sampleB": sample_b},
            output_path=output_path,
            receipt_path=effective_receipt,
            limits=limits,
        )
        json_bytes = Path(output_path).read_bytes() if output_path is not None else raw
        payload = _decode_json_output(json_bytes, "moonwater.allele-concordance")
        return AlleleConcordanceResult.from_dict(payload)

    def chrom_rename(
        self,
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
        _split_data_input(input_data)
        _split_data_input(aliases)
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_input_limit(max_input_bytes, limits)
        return self.run_multi(
            "moonwater.chrom-rename",
            {
                "format": format,
                "unmappedPolicy": unmapped_policy,
            },
            input_ports={"input": input_data, "aliases": aliases},
            output_path=output_path,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )

    def mlp_infer(
        self,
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
        _split_data_input(model)
        _split_data_input(features)
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        effective_limits = self._resolve_input_limit(max_input_bytes, limits)
        config: dict[str, Any] = {
            "format": format,
            "outputActivation": output_activation,
            "sampleId": sample_id,
            "featureNameColumn": feature_name_column,
            "valueColumn": value_column,
            "missingFeaturePolicy": missing_feature_policy,
            "duplicateFeaturePolicy": duplicate_feature_policy,
        }
        if layers is not None:
            config["layers"] = [dict(layer) for layer in layers]
        if ensemble_models is not None:
            config["ensembleModels"] = [
                [dict(layer) for layer in stack] for stack in ensemble_models
            ]
        if ensemble_aggregation is not None:
            config["ensembleAggregation"] = ensemble_aggregation
        if temperature is not None:
            config["temperature"] = temperature
        if feature_encoding is not None:
            config["featureEncoding"] = feature_encoding
        if bipolar_threshold is not None:
            config["bipolarThreshold"] = bipolar_threshold
        if abstention is not None:
            config["abstention"] = dict(abstention)
        if feature_names is not None:
            config["featureNames"] = list(feature_names)
        if class_labels is not None:
            config["classLabels"] = list(class_labels)
        raw = self.run_multi(
            "moonwater.mlp-infer",
            config,
            input_ports={"model": model, "features": features},
            output_path=output_path,
            receipt_path=effective_receipt,
            limits=effective_limits,
        )
        json_bytes = Path(output_path).read_bytes() if output_path is not None else raw
        payload = _decode_json_output(json_bytes, "moonwater.mlp-infer")
        return MlpInferResult.from_dict(payload)

    def mod_pileup_merge(
        self,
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
        _split_data_input(left)
        _split_data_input(right)
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        return self.run_multi(
            "moonwater.mod-pileup-merge",
            {
                "minValidCov": min_valid_cov,
                "chromMismatchPolicy": chrom_mismatch_policy,
                "duplicateSitePolicy": duplicate_site_policy,
                "chromOrder": chrom_order,
            },
            input_ports={"left": left, "right": right},
            output_path=output_path,
            receipt_path=effective_receipt,
            limits=limits,
        )

    def bed_liftover(
        self,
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
        _split_data_input(chains)
        _split_data_input(intervals)
        effective_receipt = self._resolve_receipt(receipt, receipt_path)
        return self.run_multi(
            "moonwater.bed-liftover",
            {
                "minMatch": min_match,
                "unmappedPolicy": unmapped_policy,
                "multipleMatchPolicy": multiple_match_policy,
                "chromMismatchPolicy": chrom_mismatch_policy,
                "preserveExtraColumns": preserve_extra_columns,
            },
            input_ports={"chains": chains, "intervals": intervals},
            output_path=output_path,
            receipt_path=effective_receipt,
            limits=limits,
        )

    def slice_region(
        self,
        input_path: str | Path,
        index_path: str | Path,
        region: str,
        *,
        include_header: bool = True,
        threads: ThreadsSpec | None = None,
        output_path: str | Path | None = None,
        max_decompressed_bytes: int | None = None,
    ) -> bytes:
        """Random-access slice an indexed BAM (`.bai`/`.csi`) or Tabix (`.tbi`/`.csi`) file via ``moonwater slice``."""
        if threads is not None and threads != "auto":
            if not isinstance(threads, int) or isinstance(threads, bool):
                raise TypeError(
                    f"threads must be an int, 'auto', or None, got {threads!r}"
                )
        args: list[str] = [
            "slice",
            "--input",
            os.fspath(input_path),
            "--index",
            os.fspath(index_path),
            "--region",
            region,
        ]
        if not include_header:
            args.append("--no-header")
        if threads is not None:
            args.extend(("--threads", str(threads)))
        if output_path is not None:
            args.extend(("--output", os.fspath(output_path)))
        if max_decompressed_bytes is not None:
            args.extend(("--max-decompressed-bytes", str(max_decompressed_bytes)))
        return self._exec(args)

    def faidx(
        self,
        fasta_path: str | Path,
        *,
        fai_path: str | Path | None = None,
        region: str | None = None,
        build_fai: bool = False,
        line_width: int = 60,
        output_path: str | Path | None = None,
    ) -> bytes:
        """Build a SAMtools `.fai` index or extract an `O(window)` FASTA region via ``moonwater faidx``."""
        args: list[str] = ["faidx", "--fasta", os.fspath(fasta_path)]
        if build_fai:
            args.append("--build-fai")
        if fai_path is not None:
            args.extend(("--fai", os.fspath(fai_path)))
        if region is not None:
            args.extend(("--region", region))
        if line_width != 60:
            args.extend(("--line-width", str(line_width)))
        if output_path is not None:
            args.extend(("--output", os.fspath(output_path)))
        return self._exec(args)


__all__ = [
    "DataInput",
    "Moonwater",
    "PortInput",
    "resolve_binary",
]
