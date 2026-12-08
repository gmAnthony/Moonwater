#!/usr/bin/env python3
"""Independent Python stdlib gzip reference verifier for moonwater.gzip-decompress."""

from __future__ import annotations

import gzip
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "gzip-decompress" / "fixtures"


def run_tool(args: list[str], stdin_bytes: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        ["cargo", "run", "--quiet", "--locked", "-p", "moonwater-gzip-decompress", "--", *args],
        cwd=REPO_ROOT,
        input=stdin_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )


def main() -> int:
    # Build once cleanly before running checks.
    subprocess.run(
        ["cargo", "build", "--quiet", "--locked", "-p", "moonwater-gzip-decompress"],
        cwd=REPO_ROOT,
        check=True,
    )

    # 1. Positive fixtures cross-checked against Python stdlib gzip.decompress.
    for gz_name, exp_name in [
        ("sample.fa.gz", "expected-sample.fa"),
        ("bgzf-multi.bed.gz", "expected-bgzf-multi.bed"),
    ]:
        gz_path = FIXTURES / gz_name
        exp_path = FIXTURES / exp_name
        gz_bytes = gz_path.read_bytes()
        expected = exp_path.read_bytes()
        ref = gzip.decompress(gz_bytes)
        if ref != expected:
            print(f"FAIL {gz_name}: Python reference disagrees with golden {exp_name}", file=sys.stderr)
            return 1

        res = run_tool([str(gz_path)])
        if res.returncode != 0 or res.stdout != ref:
            print(
                f"FAIL {gz_name}: rc={res.returncode} stderr={res.stderr.decode('utf-8', 'replace')}",
                file=sys.stderr,
            )
            return 1
        print(f"PASS gzip-decompress {gz_name} ({len(gz_bytes)} B -> {len(ref)} B)")

    # 2. Negative malformed / empty inputs must fail with exit code 2.
    empty_res = run_tool([], stdin_bytes=b"")
    if empty_res.returncode != 2:
        print(f"FAIL empty input: expected exit 2, got {empty_res.returncode}", file=sys.stderr)
        return 1
    print("PASS gzip-decompress empty input rejected (exit 2)")

    for bad_name in [
        "invalid-plain.txt",
        "invalid-truncated.gz",
        "invalid-corrupt-crc.gz",
        "invalid-trailing-garbage.gz",
    ]:
        bad_path = FIXTURES / bad_name
        res = run_tool([str(bad_path)])
        if res.returncode != 2:
            print(f"FAIL {bad_name}: expected exit 2, got {res.returncode}", file=sys.stderr)
            return 1
        print(f"PASS gzip-decompress {bad_name} rejected (exit 2)")

    # 3. Decompression bomb / max_output_bytes limit must fail with exit code 4.
    bomb_payload = b"A" * 10_000
    bomb_gz = gzip.compress(bomb_payload, mtime=0)
    limit_res = run_tool(["--max-output-bytes", "1024"], stdin_bytes=bomb_gz)
    if limit_res.returncode != 4:
        print(f"FAIL bomb limit: expected exit 4, got {limit_res.returncode}", file=sys.stderr)
        return 1
    print(f"PASS gzip-decompress bomb limit ({len(bomb_gz)} B -> 10000 B > 1024 B rejected, exit 4)")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
