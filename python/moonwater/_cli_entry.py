"""Console-script entrypoint forwarding to the native ``moonwater`` binary.

Invoked via the ``moonwater`` console script or ``python -m moonwater``.
Resolves the native executable using :func:`moonwater.cli.resolve_binary` and
transparently delegates execution without reimplementing any CLI logic.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from collections.abc import Sequence

from .cli import resolve_binary
from .errors import EXIT_IO, MoonwaterBinaryNotFoundError


def _emit_io_error(message: str) -> int:
    payload = {"code": EXIT_IO, "kind": "io_error", "message": message}
    sys.stderr.write(json.dumps(payload, separators=(",", ":")) + "\n")
    sys.stderr.flush()
    return EXIT_IO


def main(argv: Sequence[str] | None = None) -> int:
    """Resolve and execute the native ``moonwater`` CLI binary."""
    try:
        bin_path = resolve_binary()
    except MoonwaterBinaryNotFoundError as exc:
        return _emit_io_error(exc.message)

    args = sys.argv[1:] if argv is None else list(argv)
    cmd = [bin_path, *args]

    if argv is None and os.name != "nt":
        try:
            os.execv(bin_path, cmd)
        except OSError as exc:
            return _emit_io_error(f"failed to execute moonwater binary {bin_path!r}: {exc}")

    try:
        return subprocess.call(cmd)
    except OSError as exc:
        return _emit_io_error(f"failed to execute moonwater binary {bin_path!r}: {exc}")
