#!/usr/bin/env python3
"""Offline local static HTTP server for Moonwater air-gapped bundles.

Binds strictly to 127.0.0.1 by default, serves the bundled static `web/`
directory with the exact Content-Security-Policy and security headers from
`web/deploy-headers.txt`, sets accurate MIME types (including `application/wasm`
for `.wasm`), and performs SPA fallback to `index.html` for client-side routes
(`/tools/...`, `/recipes/...`, `/about/...`) while returning 404 for missing
`/catalog/` or `/assets/` files.

Zero external dependencies (Python 3.10+ standard library only).
Makes zero outbound network requests and writes no telemetry or user data.
"""

from __future__ import annotations

import argparse
import mimetypes
import posixpath
import sys
import urllib.parse
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

# Exact headers matching web/deploy-headers.txt and web/vite.config.ts.
SECURITY_HEADERS: tuple[tuple[str, str], ...] = (
    (
        "Content-Security-Policy",
        "default-src 'self'; "
        "script-src 'self' 'wasm-unsafe-eval'; "
        "style-src 'self'; "
        "img-src 'self' data:; "
        "font-src 'self'; "
        "connect-src 'self'; "
        "worker-src 'self'; "
        "object-src 'none'; "
        "base-uri 'self'; "
        "frame-ancestors 'none'; "
        "form-action 'none'",
    ),
    ("Referrer-Policy", "no-referrer"),
    ("X-Content-Type-Options", "nosniff"),
)

EXPLICIT_MIME_TYPES: dict[str, str] = {
    ".wasm": "application/wasm",
    ".html": "text/html; charset=utf-8",
    ".htm": "text/html; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
    ".mjs": "text/javascript; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".json": "application/json; charset=utf-8",
    ".svg": "image/svg+xml",
    ".png": "image/png",
    ".ico": "image/x-icon",
    ".woff2": "font/woff2",
    ".woff": "font/woff",
    ".ttf": "font/ttf",
    ".rs": "text/plain; charset=utf-8",
    ".toml": "text/plain; charset=utf-8",
    ".md": "text/markdown; charset=utf-8",
    ".txt": "text/plain; charset=utf-8",
    ".fa": "text/plain; charset=utf-8",
    ".fasta": "text/plain; charset=utf-8",
    ".fq": "text/plain; charset=utf-8",
    ".fastq": "text/plain; charset=utf-8",
    ".bed": "text/plain; charset=utf-8",
    ".vcf": "text/plain; charset=utf-8",
}

NO_FALLBACK_PREFIXES: tuple[str, ...] = ("/catalog", "/assets")


def guess_content_type(path: Path) -> str:
    ext = path.suffix.lower()
    if ext in EXPLICIT_MIME_TYPES:
        return EXPLICIT_MIME_TYPES[ext]
    guessed, _ = mimetypes.guess_type(str(path))
    if guessed:
        return guessed
    return "application/octet-stream"


def is_no_fallback_path(clean_path: str) -> bool:
    for prefix in NO_FALLBACK_PREFIXES:
        if clean_path == prefix or clean_path.startswith(prefix + "/"):
            return True
    return False


def resolve_request_target(root: Path, raw_target: str) -> Path | None:
    """Resolve an HTTP request path under `root` with SPA fallback and traversal guard.

    Returns the file Path to serve, or None if 404 should be returned.
    """
    parsed = urllib.parse.urlsplit(raw_target)
    unquoted = urllib.parse.unquote(parsed.path)
    if "\x00" in unquoted:
        return None

    # Reject raw traversal segments before normalization.
    raw_segments = [seg for seg in unquoted.split("/") if seg]
    if any(seg == ".." for seg in raw_segments):
        return None

    normalized = posixpath.normpath(unquoted if unquoted.startswith("/") else "/" + unquoted)
    if not normalized.startswith("/"):
        return None

    rel = normalized.lstrip("/")
    root_resolved = root.resolve()
    candidate = (root_resolved / rel).resolve() if rel else root_resolved

    try:
        candidate.relative_to(root_resolved)
    except ValueError:
        return None

    if candidate.is_file():
        return candidate

    if candidate.is_dir():
        dir_index = candidate / "index.html"
        if dir_index.is_file():
            return dir_index

    if is_no_fallback_path(normalized):
        return None

    root_index = root_resolved / "index.html"
    if root_index.is_file():
        return root_index

    return None


class OfflineHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(self, server_address: tuple[str, int], web_root: Path, quiet: bool = False):
        self.web_root = web_root.resolve()
        self.quiet = quiet
        super().__init__(server_address, OfflineRequestHandler)


class OfflineRequestHandler(BaseHTTPRequestHandler):
    server: OfflineHTTPServer

    def _send_security_headers(self) -> None:
        for name, value in SECURITY_HEADERS:
            self.send_header(name, value)

    def _handle_request(self, send_body: bool) -> None:
        target = resolve_request_target(self.server.web_root, self.path)
        if target is None:
            body = b"404 Not Found\n"
            self.send_response(HTTPStatus.NOT_FOUND)
            self._send_security_headers()
            self.send_header("Content-Type", "text/plain; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if send_body:
                self.wfile.write(body)
            return

        try:
            data = target.read_bytes()
        except OSError:
            body = b"500 Internal Server Error\n"
            self.send_response(HTTPStatus.INTERNAL_SERVER_ERROR)
            self._send_security_headers()
            self.send_header("Content-Type", "text/plain; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if send_body:
                self.wfile.write(body)
            return

        content_type = guess_content_type(target)
        self.send_response(HTTPStatus.OK)
        self._send_security_headers()
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if send_body:
            self.wfile.write(data)

    def do_GET(self) -> None:  # noqa: N802
        self._handle_request(send_body=True)

    def do_HEAD(self) -> None:  # noqa: N802
        self._handle_request(send_body=False)

    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        if not self.server.quiet:
            super().log_message(format, *args)


def default_web_root() -> Path:
    return Path(__file__).resolve().parent.parent / "web"


def create_server(
    root: Path,
    host: str = "127.0.0.1",
    port: int = 8080,
    quiet: bool = False,
) -> OfflineHTTPServer:
    resolved = root.resolve()
    if not resolved.is_dir():
        raise FileNotFoundError(f"web root directory not found: {resolved}")
    if not (resolved / "index.html").is_file():
        raise FileNotFoundError(f"index.html not found in web root: {resolved}")
    return OfflineHTTPServer((host, port), resolved, quiet=quiet)


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Serve the bundled offline Moonwater catalog and WASM workbench locally "
            "(loopback-only by default, strict CSP headers, zero outbound network calls)."
        )
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=default_web_root(),
        help="Path to the static web directory (default: ../web relative to this script).",
    )
    parser.add_argument(
        "--host",
        default="127.0.0.1",
        help="Bind host address (default: 127.0.0.1; keep loopback for privacy).",
    )
    parser.add_argument(
        "--port",
        type=int,
        default=8080,
        help="Bind TCP port (default: 8080; pass 0 for an ephemeral OS-assigned port).",
    )
    parser.add_argument(
        "--quiet",
        action="store_true",
        help="Suppress per-request access logs.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    if not (0 <= args.port <= 65535):
        print(f"error: invalid port `{args.port}` (expected 0..65535)", file=sys.stderr)
        return 1

    try:
        server = create_server(args.root, host=args.host, port=args.port, quiet=args.quiet)
    except (FileNotFoundError, OSError) as exc:
        print(f"error: failed to start offline server: {exc}", file=sys.stderr)
        return 1

    bound_host, bound_port = server.server_address[:2]
    print(
        f"Moonwater offline catalog listening on http://{bound_host}:{bound_port}/ "
        f"(root: {server.web_root})",
        flush=True,
    )
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
