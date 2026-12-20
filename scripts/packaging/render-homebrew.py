#!/usr/bin/env python3
"""Deterministic Homebrew formula generator for Project Moonwater.

Usage:
  render-homebrew.py --version <VER> --checksums <SHA256SUMS.txt>
                     [--repo gmAnthony/Moonwater]
                     [--out Formula/moonwater.rb | --check Formula/moonwater.rb]

Zero external dependencies (Python 3.10+ standard library only).
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

DEFAULT_REPO = "gmAnthony/Moonwater"
TARGET_MACOS_ARM64 = "aarch64-apple-darwin"
TARGET_LINUX_ARM64 = "aarch64-unknown-linux-gnu"
TARGET_LINUX_X86_64 = "x86_64-unknown-linux-gnu"
REQUIRED_TARGETS = (TARGET_MACOS_ARM64, TARGET_LINUX_X86_64)

VERSION_RE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(?:[.-][0-9A-Za-z.-]+)?$")
REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")
SHA256_RE = re.compile(r"^[0-9a-fA-F]{64}$")
CHECKSUM_LINE_RE = re.compile(r"^([0-9a-fA-F]+)\s+\*?(.+)$")


class FormulaRenderError(ValueError):
    """Raised when input arguments or SHA256SUMS.txt are invalid."""


def validate_version(version: str) -> str:
    if not VERSION_RE.fullmatch(version):
        raise FormulaRenderError(
            f"invalid --version `{version}`: expected semver without leading `v` (e.g. 0.2.0)"
        )
    return version


def validate_repo(repo: str) -> str:
    if not REPO_RE.fullmatch(repo):
        raise FormulaRenderError(
            f"invalid --repo `{repo}`: expected `owner/name` format"
        )
    return repo


def parse_checksums(text: str) -> dict[str, str]:
    """Parse SHA256SUMS.txt into `{filename: lowercase_sha256}`.

    Rejects malformed lines, non-64-hex digests, or conflicting duplicate entries.
    """
    checksums: dict[str, str] = {}
    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        match = CHECKSUM_LINE_RE.match(line)
        if not match:
            raise FormulaRenderError(
                f"SHA256SUMS line {line_no}: malformed entry `{raw_line}`"
            )
        digest, raw_filename = match.group(1), match.group(2).strip()
        if not SHA256_RE.fullmatch(digest):
            raise FormulaRenderError(
                f"SHA256SUMS line {line_no}: expected 64-hex SHA-256 digest, got `{digest}` ({len(digest)} chars)"
            )
        normalized_digest = digest.lower()
        filename = raw_filename[2:] if raw_filename.startswith("./") else raw_filename
        if not filename or "/" in filename or "\\" in filename:
            filename = Path(filename).name
        if not filename:
            raise FormulaRenderError(
                f"SHA256SUMS line {line_no}: empty filename in `{raw_line}`"
            )
        existing = checksums.get(filename)
        if existing is not None and existing != normalized_digest:
            raise FormulaRenderError(
                f"SHA256SUMS line {line_no}: conflicting digests for `{filename}`"
            )
        checksums[filename] = normalized_digest
    return checksums


def render_formula(
    version: str,
    checksums: dict[str, str],
    repo: str = DEFAULT_REPO,
    require_linux_arm64: bool = False,
) -> str:
    """Render deterministic Ruby Homebrew formula for `moonwater`."""
    validate_version(version)
    validate_repo(repo)

    digests: dict[str, str] = {}
    targets = (
        (TARGET_MACOS_ARM64, TARGET_LINUX_ARM64, TARGET_LINUX_X86_64)
        if require_linux_arm64
        else REQUIRED_TARGETS
    )
    for target in targets:
        tarball = f"moonwater-{version}-{target}.tar.gz"
        digest = checksums.get(tarball)
        if digest is None:
            raise FormulaRenderError(
                f"missing required tarball `{tarball}` in SHA256SUMS.txt"
            )
        if not SHA256_RE.fullmatch(digest):
            raise FormulaRenderError(
                f"invalid SHA-256 digest for `{tarball}`: `{digest}`"
            )
        digests[target] = digest.lower()

    linux_arm_tarball = f"moonwater-{version}-{TARGET_LINUX_ARM64}.tar.gz"
    if TARGET_LINUX_ARM64 not in digests and linux_arm_tarball in checksums:
        linux_arm_digest = checksums[linux_arm_tarball]
        if not SHA256_RE.fullmatch(linux_arm_digest):
            raise FormulaRenderError(
                f"invalid SHA-256 digest for `{linux_arm_tarball}`: `{linux_arm_digest}`"
            )
        digests[TARGET_LINUX_ARM64] = linux_arm_digest.lower()

    base_url = f"https://github.com/{repo}/releases/download/v{version}"
    macos_tarball = f"moonwater-{version}-{TARGET_MACOS_ARM64}.tar.gz"
    linux_tarball = f"moonwater-{version}-{TARGET_LINUX_X86_64}.tar.gz"

    linux_blocks = []
    if TARGET_LINUX_ARM64 in digests:
        linux_blocks.append(
            "    on_arm do\n"
            f'      url "{base_url}/{linux_arm_tarball}"\n'
            f'      sha256 "{digests[TARGET_LINUX_ARM64]}"\n'
            "    end\n"
        )
    linux_blocks.append(
        "    on_intel do\n"
        f'      url "{base_url}/{linux_tarball}"\n'
        f'      sha256 "{digests[TARGET_LINUX_X86_64]}"\n'
        "    end\n"
    )
    linux_body = "\n".join(linux_blocks)

    return (
        "# typed: false\n"
        "# frozen_string_literal: true\n"
        "\n"
        "# Generated by scripts/packaging/render-homebrew.py from release SHA256SUMS.txt.\n"
        "# Do not edit by hand; regenerate via:\n"
        "#   python3 scripts/packaging/render-homebrew.py --version <VER> "
        "--checksums <SHA256SUMS.txt> --out Formula/moonwater.rb\n"
        "\n"
        "class Moonwater < Formula\n"
        '  desc "Zero-dependency, offline bioinformatics microtool CLI with provenance receipts"\n'
        '  homepage "https://moonwater.dev"\n'
        f'  version "{version}"\n'
        '  license any_of: ["MIT", "Apache-2.0"]\n'
        "\n"
        "  on_macos do\n"
        "    on_arm do\n"
        f'      url "{base_url}/{macos_tarball}"\n'
        f'      sha256 "{digests[TARGET_MACOS_ARM64]}"\n'
        "    end\n"
        "  end\n"
        "\n"
        "  on_linux do\n"
        f"{linux_body}"
        "  end\n"
        "\n"
        "  def install\n"
        '    bin.install "moonwater"\n'
        "  end\n"
        "\n"
        "  test do\n"
        '    list_output = shell_output("#{bin}/moonwater list --json")\n'
        '    assert_match "moonwater.seq-stats", list_output\n'
        "\n"
        '    fasta = testpath/"sample.fa"\n'
        '    fasta.write(">s1\\nACGTACGT\\n")\n'
        "    stats_output = shell_output(\n"
        '      "#{bin}/moonwater run moonwater.seq-stats " \\\n'
        "      \"--config '{\\\"format\\\":\\\"fasta\\\"}' --input #{fasta}\",\n"
        "    )\n"
        "    assert_match '\"recordCount\":1', stats_output\n"
        "    assert_match '\"totalBases\":8', stats_output\n"
        "  end\n"
        "end\n"
    )


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Render or verify Formula/moonwater.rb from release SHA256SUMS.txt."
    )
    parser.add_argument(
        "--version",
        required=True,
        help="Release version without leading `v` (e.g. 0.2.0).",
    )
    parser.add_argument(
        "--checksums",
        required=True,
        type=Path,
        help="Path to release SHA256SUMS.txt.",
    )
    parser.add_argument(
        "--repo",
        default=DEFAULT_REPO,
        help=f"GitHub repository in owner/name format (default: {DEFAULT_REPO}).",
    )
    parser.add_argument(
        "--require-linux-arm64",
        action="store_true",
        help=f"Fail if {TARGET_LINUX_ARM64} tarball digest is absent from SHA256SUMS.txt.",
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--out",
        type=Path,
        help="Write rendered formula to this path (default: print to stdout).",
    )
    mode.add_argument(
        "--check",
        type=Path,
        help="Verify that an existing formula file matches the rendered output byte-for-byte.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    try:
        if not args.checksums.is_file():
            raise FormulaRenderError(f"checksums file not found: {args.checksums}")
        checksum_text = args.checksums.read_text(encoding="utf-8")
        checksums = parse_checksums(checksum_text)
        rendered = render_formula(
            args.version,
            checksums,
            repo=args.repo,
            require_linux_arm64=args.require_linux_arm64,
        )
    except FormulaRenderError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    if args.check is not None:
        if not args.check.is_file():
            print(f"error: formula file not found for --check: {args.check}", file=sys.stderr)
            return 1
        actual = args.check.read_text(encoding="utf-8")
        if actual != rendered:
            print(
                f"error: {args.check} does not match rendered formula for v{args.version}",
                file=sys.stderr,
            )
            return 1
        print(f"PASS: {args.check} matches rendered Homebrew formula for v{args.version}")
        return 0

    if args.out is not None:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(rendered, encoding="utf-8")
        print(f"Wrote {args.out} for v{args.version}")
        return 0

    sys.stdout.write(rendered)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
