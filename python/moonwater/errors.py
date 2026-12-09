"""Structured exception hierarchy matching Moonwater's CLI error contract.

All errors emitted by the ``moonwater`` CLI carry a deterministic contract exit
code and a compact JSON object on stderr:

- ``1``: I/O error (``MoonwaterIoError``)
- ``2``: Invalid input or malformed biological record (``MoonwaterInputError``)
- ``3``: Invalid configuration, CLI usage, or recipe (``MoonwaterConfigError``)
- ``4``: Resource or arithmetic limit exceeded (``MoonwaterLimitError``)
"""

from __future__ import annotations

import json
from collections.abc import Sequence

EXIT_OK: int = 0
EXIT_IO: int = 1
EXIT_INPUT: int = 2
EXIT_CONFIG: int = 3
EXIT_LIMIT: int = 4


class MoonwaterError(Exception):
    """Base exception for all Moonwater CLI and Python adapter errors."""

    def __init__(
        self,
        message: str,
        *,
        exit_code: int | None = None,
        kind: str = "moonwater_error",
        line: int | None = None,
        record: int | None = None,
        tool: str | None = None,
        step: str | None = None,
        port: str | None = None,
        hint: str | None = None,
        stderr: str | None = None,
    ) -> None:
        self.exit_code: int | None = exit_code
        self.kind: str = kind
        self.message: str = message
        self.line: int | None = line
        self.record: int | None = record
        self.tool: str | None = tool
        self.step: str | None = step
        self.port: str | None = port
        self.hint: str | None = hint
        self.stderr: str | None = stderr
        super().__init__(self._format_message())

    def _format_message(self) -> str:
        parts: list[str] = [f"[{self.kind}"]
        if self.exit_code is not None:
            parts.append(f" exit={self.exit_code}")
        if self.tool is not None:
            parts.append(f" tool={self.tool}")
        if self.step is not None:
            parts.append(f" step={self.step}")
        if self.port is not None:
            parts.append(f" port={self.port}")
        if self.line is not None:
            parts.append(f" line={self.line}")
        if self.record is not None:
            parts.append(f" record={self.record}")
        parts.append(f"] {self.message}")
        return "".join(parts)


class MoonwaterIoError(MoonwaterError):
    """Raised when ``moonwater`` exits with code 1 (I/O failure)."""

    def __init__(
        self,
        message: str,
        *,
        exit_code: int | None = EXIT_IO,
        kind: str = "io_error",
        line: int | None = None,
        record: int | None = None,
        tool: str | None = None,
        step: str | None = None,
        port: str | None = None,
        hint: str | None = None,
        stderr: str | None = None,
    ) -> None:
        super().__init__(
            message,
            exit_code=exit_code,
            kind=kind,
            line=line,
            record=record,
            tool=tool,
            step=step,
            port=port,
            hint=hint,
            stderr=stderr,
        )


class MoonwaterInputError(MoonwaterError):
    """Raised when ``moonwater`` exits with code 2 (malformed or rejected input)."""

    def __init__(
        self,
        message: str,
        *,
        exit_code: int | None = EXIT_INPUT,
        kind: str = "input_error",
        line: int | None = None,
        record: int | None = None,
        tool: str | None = None,
        step: str | None = None,
        port: str | None = None,
        hint: str | None = None,
        stderr: str | None = None,
    ) -> None:
        super().__init__(
            message,
            exit_code=exit_code,
            kind=kind,
            line=line,
            record=record,
            tool=tool,
            step=step,
            port=port,
            hint=hint,
            stderr=stderr,
        )


class MoonwaterConfigError(MoonwaterError):
    """Raised when ``moonwater`` exits with code 3 (invalid config, usage, or recipe)."""

    def __init__(
        self,
        message: str,
        *,
        exit_code: int | None = EXIT_CONFIG,
        kind: str = "invalid_config",
        line: int | None = None,
        record: int | None = None,
        tool: str | None = None,
        step: str | None = None,
        port: str | None = None,
        hint: str | None = None,
        stderr: str | None = None,
    ) -> None:
        super().__init__(
            message,
            exit_code=exit_code,
            kind=kind,
            line=line,
            record=record,
            tool=tool,
            step=step,
            port=port,
            hint=hint,
            stderr=stderr,
        )


class MoonwaterLimitError(MoonwaterError):
    """Raised when ``moonwater`` exits with code 4 (execution or arithmetic limit exceeded)."""

    def __init__(
        self,
        message: str,
        *,
        exit_code: int | None = EXIT_LIMIT,
        kind: str = "limit_exceeded",
        line: int | None = None,
        record: int | None = None,
        tool: str | None = None,
        step: str | None = None,
        port: str | None = None,
        hint: str | None = None,
        stderr: str | None = None,
    ) -> None:
        super().__init__(
            message,
            exit_code=exit_code,
            kind=kind,
            line=line,
            record=record,
            tool=tool,
            step=step,
            port=port,
            hint=hint,
            stderr=stderr,
        )


class MoonwaterBinaryNotFoundError(MoonwaterError):
    """Raised when the ``moonwater`` CLI executable cannot be located or executed."""

    def __init__(self, message: str) -> None:
        super().__init__(
            message,
            exit_code=None,
            kind="binary_not_found",
            line=None,
            record=None,
            tool=None,
            step=None,
            port=None,
            hint=None,
            stderr=None,
        )


def _optional_int(value: object) -> int | None:
    if isinstance(value, int) and not isinstance(value, bool):
        return value
    return None


def _optional_str(value: object) -> str | None:
    if isinstance(value, str) and value:
        return value
    return None


def _parse_stderr_json(stderr_text: str) -> dict[str, object] | None:
    stripped = stderr_text.strip()
    if not stripped:
        return None
    candidates = [stripped]
    lines = [line.strip() for line in stripped.splitlines() if line.strip()]
    if len(lines) > 1:
        candidates.append(lines[-1])
    for candidate in candidates:
        try:
            parsed = json.loads(candidate)
        except json.JSONDecodeError:
            continue
        if isinstance(parsed, dict):
            return parsed
    return None


def error_from_process(
    returncode: int,
    stderr_bytes: bytes,
    command: Sequence[str] | None = None,
) -> MoonwaterError:
    """Convert a non-zero ``moonwater`` subprocess result into a typed exception."""
    stderr_text = stderr_bytes.decode("utf-8", errors="replace").strip()
    payload = _parse_stderr_json(stderr_text)

    if payload is not None:
        parsed_code = _optional_int(payload.get("exitCode"))
        exit_code = parsed_code if parsed_code is not None else returncode
        raw_kind = payload.get("kind")
        kind = raw_kind if isinstance(raw_kind, str) and raw_kind else "moonwater_error"
        raw_message = payload.get("message")
        message = (
            raw_message
            if isinstance(raw_message, str) and raw_message
            else stderr_text or f"moonwater exited with status {returncode}"
        )
        line = _optional_int(payload.get("line"))
        record = _optional_int(payload.get("record"))
        tool = _optional_str(payload.get("tool"))
        step = _optional_str(payload.get("step"))
        port = _optional_str(payload.get("port"))
        hint = _optional_str(payload.get("hint"))
    else:
        exit_code = returncode
        kind = {
            EXIT_IO: "io_error",
            EXIT_INPUT: "input_error",
            EXIT_CONFIG: "invalid_config",
            EXIT_LIMIT: "limit_exceeded",
        }.get(returncode, "moonwater_error")
        if stderr_text:
            message = stderr_text
        elif command:
            message = f"command {list(command)!r} failed with exit code {returncode}"
        else:
            message = f"moonwater exited with code {returncode}"
        line = None
        record = None
        tool = None
        step = None
        port = None
        hint = None

    cls_by_code: dict[int, type[MoonwaterError]] = {
        EXIT_IO: MoonwaterIoError,
        EXIT_INPUT: MoonwaterInputError,
        EXIT_CONFIG: MoonwaterConfigError,
        EXIT_LIMIT: MoonwaterLimitError,
    }
    exc_cls = cls_by_code.get(returncode, MoonwaterError)
    return exc_cls(
        message,
        exit_code=exit_code,
        kind=kind,
        line=line,
        record=record,
        tool=tool,
        step=step,
        port=port,
        hint=hint,
        stderr=stderr_text or None,
    )


__all__ = [
    "EXIT_CONFIG",
    "EXIT_INPUT",
    "EXIT_IO",
    "EXIT_LIMIT",
    "EXIT_OK",
    "MoonwaterBinaryNotFoundError",
    "MoonwaterConfigError",
    "MoonwaterError",
    "MoonwaterInputError",
    "MoonwaterIoError",
    "MoonwaterLimitError",
    "error_from_process",
]
