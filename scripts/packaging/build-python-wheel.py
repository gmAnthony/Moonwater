#!/usr/bin/env python3
"""Deterministic PEP 427 platform wheel builder for Project Moonwater.

Builds a zero-dependency platform wheel (`py3-none-<platform>`) that bundles
the pure-Python `moonwater` package together with the compiled native Rust
`moonwater` CLI binary under `moonwater/_bin/`.

Usage:
  build-python-wheel.py [--python-dir python] --binary <PATH>
                        (--target <RUST_TARGET> | --platform-tag <PEP425_PLAT>)
                        --outdir <DIR>

Zero third-party dependencies (standard library only; `tomllib` requires
Python 3.11+).
"""

from __future__ import annotations

import argparse
import base64
import csv
import hashlib
import io
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path
from typing import Any

try:
    import tomllib
except ModuleNotFoundError as exc:  # pragma: no cover
    raise SystemExit(
        "build-python-wheel.py requires Python 3.11+ for stdlib `tomllib`"
    ) from exc

ZIP_TIMESTAMP = (2026, 1, 1, 0, 0, 0)
REGULAR_FILE_MODE = 0o100644 << 16
EXECUTABLE_FILE_MODE = 0o100755 << 16
UNIX_CREATE_SYSTEM = 3

TARGET_TO_PLATFORM: dict[str, str] = {
    "x86_64-unknown-linux-gnu": "manylinux_2_28_x86_64",
    "aarch64-unknown-linux-gnu": "manylinux_2_28_aarch64",
    "x86_64-unknown-linux-musl": "manylinux_2_28_x86_64.musllinux_1_2_x86_64",
    "aarch64-unknown-linux-musl": "manylinux_2_28_aarch64.musllinux_1_2_aarch64",
    "aarch64-apple-darwin": "macosx_11_0_arm64",
    "x86_64-pc-windows-msvc": "win_amd64",
}

LICENSE_FILENAMES = ("LICENSE", "LICENSE-MIT", "LICENSE-APACHE")
PLATFORM_TAG_SEGMENT_RE = re.compile(r"^[a-z0-9_]+$")
MANYLINUX_TAG_RE = re.compile(r"^manylinux_(\d+)_(\d+)_.+$")
GLIBC_VERSION_STR_RE = re.compile(r"GLIBC_(\d+)\.(\d+)(?:\.(\d+))?")
GLIBC_VERSION_BYTES_RE = re.compile(rb"GLIBC_(\d+)\.(\d+)(?:\.(\d+))?")
VERSION_RE = re.compile(r"^[0-9A-Za-z._!+-]+$")


class WheelBuildError(ValueError):
    """Raised when inputs or pyproject.toml metadata are invalid."""


def normalize_dist_name(name: str) -> str:
    normalized = re.sub(r"[-_.]+", "_", name).lower()
    if not normalized or not re.fullmatch(r"[a-z0-9_]+", normalized):
        raise WheelBuildError(f"invalid distribution name: {name!r}")
    return normalized


def resolve_platform_tag(target: str | None, platform_tag: str | None) -> str:
    if target is not None:
        mapped = TARGET_TO_PLATFORM.get(target)
        if mapped is None:
            supported = ", ".join(sorted(TARGET_TO_PLATFORM))
            raise WheelBuildError(
                f"unsupported --target {target!r}; supported targets: {supported}"
            )
        return mapped
    if platform_tag is not None:
        segments = platform_tag.split(".")
        if (
            not segments
            or any(not PLATFORM_TAG_SEGMENT_RE.fullmatch(seg) for seg in segments)
            or len(set(segments)) != len(segments)
        ):
            raise WheelBuildError(
                f"invalid --platform-tag {platform_tag!r}: expected lowercase PEP 425 tag or dot-separated compressed tag set (e.g. manylinux_2_28_x86_64 or manylinux_2_28_x86_64.musllinux_1_2_x86_64)"
            )
        return platform_tag
    raise WheelBuildError("specify either --target or --platform-tag")


def load_pyproject(python_dir: Path) -> dict[str, Any]:
    pyproject_path = python_dir / "pyproject.toml"
    if not pyproject_path.is_file():
        raise WheelBuildError(f"pyproject.toml not found at {pyproject_path}")
    data = tomllib.loads(pyproject_path.read_text(encoding="utf-8"))
    project = data.get("project")
    if not isinstance(project, dict):
        raise WheelBuildError(f"missing [project] table in {pyproject_path}")

    deps = project.get("dependencies", [])
    if deps != []:
        raise WheelBuildError(
            f"moonwater Python package must have zero runtime dependencies; found {deps!r}"
        )
    return project


def find_license_files(python_dir: Path) -> list[tuple[str, bytes]]:
    search_roots = [python_dir.resolve(), python_dir.resolve().parent]
    found: list[tuple[str, bytes]] = []
    for filename in sorted(LICENSE_FILENAMES):
        for root in search_roots:
            candidate = root / filename
            if candidate.is_file():
                found.append((filename, candidate.read_bytes()))
                break
    return found


def render_metadata(
    project: dict[str, Any],
    python_dir: Path,
    license_names: list[str],
) -> bytes:
    name = project.get("name")
    version = project.get("version")
    if not isinstance(name, str) or not name:
        raise WheelBuildError("missing or invalid project.name in pyproject.toml")
    if not isinstance(version, str) or not VERSION_RE.fullmatch(version):
        raise WheelBuildError(f"missing or invalid project.version in pyproject.toml: {version!r}")

    headers: list[str] = [
        "Metadata-Version: 2.4",
        f"Name: {name}",
        f"Version: {version}",
    ]

    description = project.get("description")
    if isinstance(description, str) and description:
        headers.append(f"Summary: {description}")

    authors = project.get("authors")
    if isinstance(authors, list):
        author_names = [a["name"] for a in authors if isinstance(a, dict) and isinstance(a.get("name"), str)]
        author_emails: list[str] = []
        for a in authors:
            if isinstance(a, dict) and isinstance(a.get("email"), str):
                if isinstance(a.get("name"), str):
                    author_emails.append(f"{a['name']} <{a['email']}>")
                else:
                    author_emails.append(a["email"])
        if author_names and not author_emails:
            headers.append(f"Author: {', '.join(author_names)}")
        if author_emails:
            headers.append(f"Author-email: {', '.join(author_emails)}")

    license_val = project.get("license")
    if license_val is not None:
        if not isinstance(license_val, str) or not license_val:
            raise WheelBuildError(
                f"expected PEP 639 SPDX string for project.license, got {license_val!r}"
            )
        headers.append(f"License-Expression: {license_val}")

    for lic_name in license_names:
        headers.append(f"License-File: {lic_name}")

    keywords = project.get("keywords")
    if isinstance(keywords, list) and keywords:
        headers.append(f"Keywords: {','.join(str(k) for k in keywords)}")

    classifiers = project.get("classifiers")
    if isinstance(classifiers, list):
        for classifier in classifiers:
            headers.append(f"Classifier: {classifier}")

    requires_python = project.get("requires-python")
    if isinstance(requires_python, str) and requires_python:
        headers.append(f"Requires-Python: {requires_python}")

    urls = project.get("urls")
    if isinstance(urls, dict):
        for label, url in urls.items():
            headers.append(f"Project-URL: {label}, {url}")

    body = ""
    readme = project.get("readme")
    if isinstance(readme, str) and readme:
        readme_path = python_dir / readme
        if not readme_path.is_file():
            raise WheelBuildError(f"declared readme file not found: {readme_path}")
        content_type = "text/markdown" if readme_path.suffix.lower() in {".md", ".markdown"} else "text/plain"
        headers.append(f"Description-Content-Type: {content_type}")
        body = readme_path.read_text(encoding="utf-8")
        if not body.endswith("\n"):
            body += "\n"

    text = "\n".join(headers) + "\n\n" + body
    return text.encode("utf-8")


def _read_elf_interps(data: bytes, binary_path: Path) -> list[str]:
    if len(data) < 52 or data[:4] != b"\x7fELF":
        raise WheelBuildError(
            f"Linux wheel binary is not a valid ELF file: {binary_path}"
        )
    ei_class = data[4]
    ei_data = data[5]
    if ei_class not in (1, 2) or ei_data not in (1, 2):
        raise WheelBuildError(
            f"unsupported ELF header (class={ei_class}, data={ei_data}) in {binary_path}"
        )
    endian = "<" if ei_data == 1 else ">"
    if ei_class == 2:
        if len(data) < 64:
            raise WheelBuildError(f"truncated ELF64 header in {binary_path}")
        phoff = struct.unpack_from(endian + "Q", data, 32)[0]
        phentsize, phnum = struct.unpack_from(endian + "HH", data, 54)
    else:
        phoff = struct.unpack_from(endian + "I", data, 28)[0]
        phentsize, phnum = struct.unpack_from(endian + "HH", data, 42)

    min_phentsize = 56 if ei_class == 2 else 32
    if phnum > 0 and phentsize < min_phentsize:
        raise WheelBuildError(
            f"invalid ELF program header entry size {phentsize} in {binary_path}"
        )

    interps: list[str] = []
    for idx in range(phnum):
        off = phoff + idx * phentsize
        if off + phentsize > len(data):
            raise WheelBuildError(f"truncated ELF program header table in {binary_path}")
        p_type = struct.unpack_from(endian + "I", data, off)[0]
        if p_type != 3:  # PT_INTERP
            continue
        if ei_class == 2:
            p_offset, _, _, p_filesz = struct.unpack_from(endian + "QQQQ", data, off + 8)
        else:
            p_offset, _, _, p_filesz = struct.unpack_from(endian + "IIII", data, off + 4)
        if p_offset + p_filesz > len(data):
            raise WheelBuildError(f"truncated PT_INTERP segment in {binary_path}")
        raw_interp = data[p_offset : p_offset + p_filesz].rstrip(b"\x00")
        interps.append(raw_interp.decode("ascii", errors="replace"))
    return interps


def _collect_glibc_versions(binary_path: Path, data: bytes) -> list[tuple[tuple[int, int, int], str]]:
    found: dict[tuple[int, int, int], str] = {}
    objdump = shutil.which("objdump")
    used_objdump = False
    if objdump is not None:
        proc = subprocess.run(
            [objdump, "-T", os.fspath(binary_path)],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode == 0:
            used_objdump = True
            for match in GLIBC_VERSION_STR_RE.finditer(proc.stdout):
                maj, min_ = int(match.group(1)), int(match.group(2))
                patch = int(match.group(3)) if match.group(3) is not None else 0
                found[(maj, min_, patch)] = match.group(0)

    if not used_objdump:
        for match in GLIBC_VERSION_BYTES_RE.finditer(data):
            maj, min_ = int(match.group(1)), int(match.group(2))
            patch = int(match.group(3)) if match.group(3) is not None else 0
            found[(maj, min_, patch)] = match.group(0).decode("ascii")

    return sorted(found.items(), key=lambda item: item[0])


def verify_linux_abi(binary_path: Path, platform_tag: str) -> None:
    tags = platform_tag.split(".")
    manylinux_limits: list[tuple[str, int, int]] = []
    musllinux_tags: list[str] = []
    for tag in tags:
        m = MANYLINUX_TAG_RE.fullmatch(tag)
        if m is not None:
            manylinux_limits.append((tag, int(m.group(1)), int(m.group(2))))
        elif tag.startswith("musllinux_"):
            musllinux_tags.append(tag)

    if not manylinux_limits and not musllinux_tags:
        return

    data = binary_path.read_bytes()
    interps = _read_elf_interps(data, binary_path)
    glibc_versions = _collect_glibc_versions(binary_path, data)

    for tag, max_maj, max_min in manylinux_limits:
        offending = [
            label
            for (maj, min_, _patch), label in glibc_versions
            if (maj, min_) > (max_maj, max_min)
        ]
        if offending:
            raise WheelBuildError(
                f"Linux ABI check failed for {binary_path} tagged {tag}: "
                f"references glibc symbol versions newer than GLIBC_{max_maj}.{max_min}: "
                f"{', '.join(offending)}"
            )

    for tag in musllinux_tags:
        if glibc_versions:
            labels = [label for _, label in glibc_versions]
            raise WheelBuildError(
                f"Linux ABI check failed for {binary_path} tagged {tag}: "
                f"binary references glibc symbol versions: {', '.join(labels)}"
            )
        glibc_interps = [interp for interp in interps if "ld-linux" in interp]
        if glibc_interps:
            raise WheelBuildError(
                f"Linux ABI check failed for {binary_path} tagged {tag}: "
                f"binary uses glibc PT_INTERP loader: {', '.join(glibc_interps)}"
            )


def render_wheel_file(platform_tag: str) -> bytes:
    lines = [
        "Wheel-Version: 1.0",
        "Generator: moonwater-build-python-wheel",
        "Root-Is-Purelib: false",
    ]
    for tag in platform_tag.split("."):
        lines.append(f"Tag: py3-none-{tag}")
    return ("\n".join(lines) + "\n").encode("utf-8")


def render_entry_points(project: dict[str, Any]) -> bytes | None:
    scripts = project.get("scripts")
    if not scripts:
        return None
    if not isinstance(scripts, dict):
        raise WheelBuildError(f"invalid [project.scripts] table: {scripts!r}")
    lines = ["[console_scripts]"]
    for script_name, target in sorted(scripts.items()):
        lines.append(f"{script_name} = {target}")
    return ("\n".join(lines) + "\n").encode("utf-8")


def collect_package_files(python_dir: Path) -> list[tuple[str, bytes, int]]:
    pkg_dir = python_dir / "moonwater"
    if not pkg_dir.is_dir():
        raise WheelBuildError(f"package directory not found: {pkg_dir}")

    entries: list[tuple[str, bytes, int]] = []
    for path in sorted(pkg_dir.rglob("*")):
        if not path.is_file():
            continue
        rel = path.relative_to(python_dir)
        parts = rel.parts
        if "__pycache__" in parts or "_bin" in parts:
            continue
        if path.suffix in {".py"} or path.name == "py.typed":
            arcname = rel.as_posix()
            entries.append((arcname, path.read_bytes(), REGULAR_FILE_MODE))
    if not any(arcname == "moonwater/__init__.py" for arcname, _, _ in entries):
        raise WheelBuildError(f"missing moonwater/__init__.py under {pkg_dir}")
    if not any(arcname == "moonwater/py.typed" for arcname, _, _ in entries):
        raise WheelBuildError(f"missing moonwater/py.typed under {pkg_dir}")
    return entries


def record_digest(data: bytes) -> str:
    digest = hashlib.sha256(data).digest()
    encoded = base64.urlsafe_b64encode(digest).rstrip(b"=").decode("ascii")
    return f"sha256={encoded}"


def build_wheel(
    *,
    python_dir: Path,
    binary_path: Path,
    platform_tag: str,
    outdir: Path,
    check_linux_abi: bool = False,
) -> Path:
    if not binary_path.is_file():
        raise WheelBuildError(f"native binary not found: {binary_path}")

    if check_linux_abi:
        verify_linux_abi(binary_path, platform_tag)

    project = load_pyproject(python_dir)
    dist_name = normalize_dist_name(str(project["name"]))
    version = str(project["version"])
    dist_info = f"{dist_name}-{version}.dist-info"
    wheel_name = f"{dist_name}-{version}-py3-none-{platform_tag}.whl"

    is_windows = platform_tag.startswith("win") or binary_path.suffix.lower() == ".exe"
    bundled_bin_name = "moonwater.exe" if is_windows else "moonwater"
    bundled_bin_arcname = f"moonwater/_bin/{bundled_bin_name}"

    license_files = find_license_files(python_dir)
    license_names = [lic_name for lic_name, _ in license_files]

    entries: list[tuple[str, bytes, int]] = collect_package_files(python_dir)
    entries.append((bundled_bin_arcname, binary_path.read_bytes(), EXECUTABLE_FILE_MODE))
    entries.append((f"{dist_info}/METADATA", render_metadata(project, python_dir, license_names), REGULAR_FILE_MODE))
    entries.append((f"{dist_info}/WHEEL", render_wheel_file(platform_tag), REGULAR_FILE_MODE))

    entry_points = render_entry_points(project)
    if entry_points is not None:
        entries.append((f"{dist_info}/entry_points.txt", entry_points, REGULAR_FILE_MODE))

    for lic_name, lic_bytes in license_files:
        entries.append((f"{dist_info}/licenses/{lic_name}", lic_bytes, REGULAR_FILE_MODE))

    entries.sort(key=lambda item: item[0])

    record_arcname = f"{dist_info}/RECORD"
    record_buf = io.StringIO(newline="")
    writer = csv.writer(record_buf, lineterminator="\n")
    for arcname, payload, _ in entries:
        writer.writerow([arcname, record_digest(payload), str(len(payload))])
    writer.writerow([record_arcname, "", ""])
    record_bytes = record_buf.getvalue().encode("utf-8")

    outdir.mkdir(parents=True, exist_ok=True)
    wheel_path = outdir / wheel_name

    fd, tmp_name = tempfile.mkstemp(prefix=f".{wheel_name}.", suffix=".tmp", dir=outdir)
    os.close(fd)
    tmp_path = Path(tmp_name)
    try:
        with zipfile.ZipFile(tmp_path, mode="w", compression=zipfile.ZIP_DEFLATED) as zf:
            for arcname, payload, mode in entries:
                info = zipfile.ZipInfo(filename=arcname, date_time=ZIP_TIMESTAMP)
                info.compress_type = zipfile.ZIP_DEFLATED
                info.create_system = UNIX_CREATE_SYSTEM
                info.external_attr = mode
                zf.writestr(info, payload)
            rec_info = zipfile.ZipInfo(filename=record_arcname, date_time=ZIP_TIMESTAMP)
            rec_info.compress_type = zipfile.ZIP_DEFLATED
            rec_info.create_system = UNIX_CREATE_SYSTEM
            rec_info.external_attr = REGULAR_FILE_MODE
            zf.writestr(rec_info, record_bytes)
        os.replace(tmp_path, wheel_path)
    except Exception:
        tmp_path.unlink(missing_ok=True)
        raise

    return wheel_path


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build a deterministic zero-dependency moonwater platform wheel (PEP 427)."
    )
    parser.add_argument(
        "--python-dir",
        type=Path,
        default=Path("python"),
        help="Path to the Python package directory containing pyproject.toml (default: python)",
    )
    parser.add_argument(
        "--binary",
        type=Path,
        required=True,
        help="Path to the compiled native moonwater CLI executable to bundle under moonwater/_bin/",
    )
    plat_group = parser.add_mutually_exclusive_group(required=True)
    plat_group.add_argument(
        "--target",
        help="Rust target triple to map to a PEP 425 platform tag",
    )
    plat_group.add_argument(
        "--platform-tag",
        help="Explicit PEP 425 platform tag (e.g. manylinux_2_28_x86_64)",
    )
    parser.add_argument(
        "--outdir",
        type=Path,
        required=True,
        help="Output directory where the .whl file will be written",
    )
    parser.add_argument(
        "--verify-linux-abi",
        action="store_true",
        help="Verify Linux ELF PT_INTERP and GLIBC symbol versions satisfy manylinux/musllinux tags",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        platform_tag = resolve_platform_tag(args.target, args.platform_tag)
        wheel_path = build_wheel(
            python_dir=args.python_dir,
            binary_path=args.binary,
            platform_tag=platform_tag,
            outdir=args.outdir,
            check_linux_abi=args.verify_linux_abi,
        )
    except WheelBuildError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    print(wheel_path)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
