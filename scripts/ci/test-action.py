#!/usr/bin/env python3
"""Self-test for the root composite GitHub Action (`action.yml`).

Pure Python standard library (zero third-party dependencies, no bytecode cache).
Checks:
1. `action.yml` structure: composite runner, zero third-party `uses:` steps,
   required inputs/outputs, references to `scripts/packaging/install.{sh,ps1}`,
   and default `version` matching `crates/cli/Cargo.toml`.
2. Local `file://` mirror end-to-end POSIX flow via `scripts/packaging/install.sh`:
   install -> `doctor --json` -> `check-recipe recipes/fastq-qc-bundle.json --json`
   -> `run-recipe --receipt` -> `verify-receipt --recipe --json`.
3. Fail-closed integrity checks: tampering with a byte in the staged tarball or
   in `SHA256SUMS.txt` causes `install.sh` to exit non-zero without installing.
"""

from __future__ import annotations

import sys

sys.dont_write_bytecode = True

import argparse
import hashlib
import json
import os
import pathlib
import platform
import re
import shutil
import subprocess
import tarfile
import tempfile

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
ACTION_YML = REPO_ROOT / "action.yml"
INSTALL_SH = REPO_ROOT / "scripts" / "packaging" / "install.sh"
INSTALL_PS1 = REPO_ROOT / "scripts" / "packaging" / "install.ps1"
CLI_CARGO_TOML = REPO_ROOT / "crates" / "cli" / "Cargo.toml"
SAMPLE_RECIPE = REPO_ROOT / "recipes" / "fastq-qc-bundle.json"

REQUIRED_INPUTS = (
    "version",
    "base-url",
    "install-dir",
    "doctor",
    "check-recipe",
    "run",
    "verify-receipt",
)
REQUIRED_OUTPUTS = ("version", "binary-path", "doctor-json")


def sha256_file(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def detect_posix_target() -> str:
    system = platform.system()
    machine = platform.machine().lower()
    if system == "Linux" and machine in ("x86_64", "amd64"):
        return "x86_64-unknown-linux-gnu"
    if system == "Linux" and machine in ("aarch64", "arm64"):
        return "aarch64-unknown-linux-gnu"
    if system == "Darwin" and machine in ("arm64", "aarch64"):
        return "aarch64-apple-darwin"
    raise SystemExit(
        f"unsupported POSIX host for test-action.py: {system}/{machine}"
    )


def read_cargo_cli_version() -> str:
    text = CLI_CARGO_TOML.read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"([^"]+)"', text, flags=re.MULTILINE)
    if not match:
        raise AssertionError(f"could not find version in {CLI_CARGO_TOML}")
    return match.group(1)


def extract_top_level_section(text: str, section_name: str) -> str:
    lines = text.splitlines()
    collecting = False
    collected: list[str] = []
    for line in lines:
        if not collecting:
            if line.strip() == f"{section_name}:" and not line.startswith(" "):
                collecting = True
            continue
        if line and not line[0].isspace() and not line.lstrip().startswith("#"):
            break
        collected.append(line)
    return "\n".join(collected)


def verify_action_yml() -> None:
    assert ACTION_YML.is_file(), f"missing {ACTION_YML}"
    assert INSTALL_SH.is_file(), f"missing {INSTALL_SH}"
    assert INSTALL_PS1.is_file(), f"missing {INSTALL_PS1}"

    text = ACTION_YML.read_text(encoding="utf-8")
    for lineno, line in enumerate(text.splitlines(), start=1):
        stripped = line.lstrip()
        if stripped.startswith("#"):
            continue
        if re.match(r"^(?:-\s+)?uses\s*:", stripped):
            raise AssertionError(
                f"action.yml must not reference third-party actions (`uses:` at line {lineno}): {line}"
            )

    assert re.search(
        r'^\s*using\s*:\s*["\']?composite["\']?\s*$', text, flags=re.MULTILINE
    ), "action.yml must declare runs.using: 'composite'"
    assert "scripts/packaging/install.sh" in text, "action.yml missing install.sh invocation"
    assert "scripts/packaging/install.ps1" in text, "action.yml missing install.ps1 invocation"

    inputs_section = extract_top_level_section(text, "inputs")
    assert inputs_section, "action.yml missing top-level inputs: section"
    for name in REQUIRED_INPUTS:
        assert re.search(
            rf"^  {re.escape(name)}\s*:", inputs_section, flags=re.MULTILINE
        ), f"action.yml missing required input '{name}'"

    outputs_section = extract_top_level_section(text, "outputs")
    assert outputs_section, "action.yml missing top-level outputs: section"
    for name in REQUIRED_OUTPUTS:
        assert re.search(
            rf"^  {re.escape(name)}\s*:", outputs_section, flags=re.MULTILINE
        ), f"action.yml missing required output '{name}'"

    version_block_match = re.search(
        r"^  version:\n((?:    .+\n?)+)", inputs_section, flags=re.MULTILINE
    )
    assert version_block_match, "action.yml missing inputs.version block"
    default_match = re.search(
        r'^\s+default\s*:\s*["\']([^"\']+)["\']',
        version_block_match.group(1),
        flags=re.MULTILINE,
    )
    assert default_match, "action.yml inputs.version missing default value"
    expected_cli_version = read_cargo_cli_version()
    assert default_match.group(1) == expected_cli_version, (
        f"action.yml default version '{default_match.group(1)}' does not match "
        f"crates/cli/Cargo.toml version '{expected_cli_version}'"
    )
    print(
        f"PASS action.yml structure (composite, 0 third-party uses, "
        f"default version {expected_cli_version})"
    )


def stage_release_dir(
    release_dir: pathlib.Path,
    cli_bin: pathlib.Path,
    version: str,
    target: str,
) -> pathlib.Path:
    release_dir.mkdir(parents=True, exist_ok=True)
    archive_name = f"moonwater-{version}-{target}.tar.gz"
    archive_path = release_dir / archive_name
    inner_dir = f"moonwater-{version}-{target}"

    with tarfile.open(archive_path, "w:gz") as tf:
        info = tarfile.TarInfo(name=f"{inner_dir}/moonwater")
        info.size = cli_bin.stat().st_size
        info.mode = 0o755
        with cli_bin.open("rb") as fh:
            tf.addfile(info, fh)

    staged_sh = release_dir / "install.sh"
    staged_ps1 = release_dir / "install.ps1"
    shutil.copy2(INSTALL_SH, staged_sh)
    staged_sh.chmod(0o755)
    shutil.copy2(INSTALL_PS1, staged_ps1)

    lines = []
    for fname in ("install.ps1", "install.sh", archive_name):
        lines.append(f"{sha256_file(release_dir / fname)}  {fname}\n")
    (release_dir / "SHA256SUMS.txt").write_text("".join(lines), encoding="utf-8")
    return archive_path


def run_cmd(
    cmd: list[str], *, check: bool = True
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, text=True, capture_output=True, check=check)


def resolve_cli_bin(arg: str | None) -> pathlib.Path:
    raw = arg or os.environ.get("MOONWATER_BIN") or str(REPO_ROOT / "target" / "debug" / "moonwater")
    path = pathlib.Path(raw).resolve()
    if not path.is_file():
        raise SystemExit(f"moonwater CLI binary not found: {path}")
    return path


def main() -> int:
    parser = argparse.ArgumentParser(description="Validate action.yml and install.sh flow.")
    parser.add_argument("--cli-bin", help="Path to built moonwater CLI binary.")
    parser.add_argument(
        "--version",
        help="Release version to stage (defaults to version reported by --cli-bin doctor --json).",
    )
    args = parser.parse_args()

    verify_action_yml()

    cli_bin = resolve_cli_bin(args.cli_bin)
    target = detect_posix_target()

    pre_doc = json.loads(run_cmd([str(cli_bin), "doctor", "--json"]).stdout)
    assert pre_doc.get("status") == "ok", pre_doc
    version = args.version or pre_doc["version"]
    assert version == pre_doc["version"], (
        f"--version '{version}' does not match binary version '{pre_doc['version']}'"
    )

    with tempfile.TemporaryDirectory(prefix="moonwater-action-test-") as tmp_str:
        tmp = pathlib.Path(tmp_str)
        release_dir = tmp / "release"
        archive_path = stage_release_dir(release_dir, cli_bin, version, target)

        install_dir = tmp / "install"
        res = run_cmd(
            [
                "bash",
                str(INSTALL_SH),
                "--version",
                version,
                "--base-url",
                f"file://{release_dir}",
                "--target",
                target,
                "--install-dir",
                str(install_dir),
            ]
        )
        assert f"Installed moonwater v{version} ({target})" in res.stdout, res.stdout
        installed_bin = install_dir / "moonwater"
        assert installed_bin.is_file(), f"missing installed binary {installed_bin}"

        ver_out = run_cmd([str(installed_bin), "--version"]).stdout.strip()
        assert ver_out == f"moonwater {version}", f"unexpected --version output: {ver_out!r}"

        doctor_out = run_cmd([str(installed_bin), "doctor", "--json"]).stdout
        doctor_json = json.loads(doctor_out)
        assert doctor_json.get("status") == "ok", doctor_json
        assert doctor_json.get("scientificValidation") == "not-provided", doctor_json
        assert doctor_json.get("toolCount") == 42, doctor_json
        assert doctor_json.get("version") == version, doctor_json

        check_out = run_cmd(
            [str(installed_bin), "check-recipe", str(SAMPLE_RECIPE), "--json"]
        ).stdout
        check_json = json.loads(check_out)
        assert check_json.get("ok") is True, check_json
        assert check_json.get("composition") == "compatible", check_json
        assert check_json.get("scientificValidation") == "not-provided", check_json

        fq_path = tmp / "sample.fq"
        fq_path.write_text("@r1\nACGTACGT\n+\nIIIIIIII\n", encoding="utf-8")
        out_path = tmp / "qc.json"
        receipt_path = tmp / "qc.receipt.json"
        run_cmd(
            [
                str(installed_bin),
                "run-recipe",
                str(SAMPLE_RECIPE),
                "--input",
                str(fq_path),
                "--output",
                str(out_path),
                "--receipt",
                str(receipt_path),
            ]
        )
        assert out_path.is_file() and receipt_path.is_file()

        verify_out = run_cmd(
            [
                str(installed_bin),
                "verify-receipt",
                str(receipt_path),
                "--recipe",
                str(SAMPLE_RECIPE),
                "--input",
                str(fq_path),
                "--output",
                str(out_path),
                "--json",
            ]
        ).stdout
        verify_json = json.loads(verify_out)
        assert verify_json.get("verified") is True, verify_json
        assert verify_json.get("inputMatch") is True, verify_json
        assert verify_json.get("outputMatch") is True, verify_json
        assert verify_json.get("recipeMatch") is True, verify_json
        assert verify_json.get("recomputedMatch") is True, verify_json
        print(
            f"PASS install.sh + doctor + check-recipe + run-recipe + verify-receipt "
            f"(v{version}, {target})"
        )

        # Fail-closed test 1: flip one byte inside the staged tarball.
        tamper_tar_dir = tmp / "release-tamper-tar"
        shutil.copytree(release_dir, tamper_tar_dir)
        tampered_archive = tamper_tar_dir / archive_path.name
        data = bytearray(tampered_archive.read_bytes())
        data[-1] ^= 0x01
        tampered_archive.write_bytes(bytes(data))
        tamper_install_1 = tmp / "install-tamper-tar"
        res_bad_tar = run_cmd(
            [
                "bash",
                str(INSTALL_SH),
                "--version",
                version,
                "--base-url",
                f"file://{tamper_tar_dir}",
                "--target",
                target,
                "--install-dir",
                str(tamper_install_1),
            ],
            check=False,
        )
        assert res_bad_tar.returncode != 0, "expected install.sh to fail on tampered tarball"
        assert "checksum mismatch" in res_bad_tar.stderr.lower(), res_bad_tar.stderr
        assert not (tamper_install_1 / "moonwater").exists(), "binary must not be installed on mismatch"

        # Fail-closed test 2: alter SHA256SUMS.txt digest for the staged tarball.
        tamper_sum_dir = tmp / "release-tamper-sum"
        shutil.copytree(release_dir, tamper_sum_dir)
        sums_path = tamper_sum_dir / "SHA256SUMS.txt"
        sum_lines = []
        for line in sums_path.read_text(encoding="utf-8").splitlines(keepends=True):
            if line.strip().endswith(archive_path.name):
                flipped = "0" if line[0] != "0" else "1"
                line = flipped + line[1:]
            sum_lines.append(line)
        sums_path.write_text("".join(sum_lines), encoding="utf-8")
        tamper_install_2 = tmp / "install-tamper-sum"
        res_bad_sum = run_cmd(
            [
                "bash",
                str(INSTALL_SH),
                "--version",
                version,
                "--base-url",
                f"file://{tamper_sum_dir}",
                "--target",
                target,
                "--install-dir",
                str(tamper_install_2),
            ],
            check=False,
        )
        assert res_bad_sum.returncode != 0, "expected install.sh to fail on tampered SHA256SUMS.txt"
        assert "checksum mismatch" in res_bad_sum.stderr.lower(), res_bad_sum.stderr
        assert not (tamper_install_2 / "moonwater").exists(), "binary must not be installed on mismatch"
        print("PASS fail-closed SHA-256 verification (tampered tarball + tampered SHA256SUMS.txt)")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
