"""Zero-dependency stdlib tests for self-contained platform wheels and CLI wrapper resolution."""

from __future__ import annotations

import base64
import csv
import email.parser
import hashlib
import io
import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

from moonwater import MoonwaterBinaryNotFoundError, resolve_binary

REPO_ROOT = Path(__file__).resolve().parents[2]
PYTHON_DIR = REPO_ROOT / "python"
BUILD_WHEEL_SCRIPT = REPO_ROOT / "scripts" / "packaging" / "build-python-wheel.py"

TARGET_PLATFORMS: dict[str, tuple[str, str]] = {
    "x86_64-unknown-linux-gnu": ("manylinux_2_28_x86_64", "moonwater"),
    "aarch64-unknown-linux-gnu": ("manylinux_2_28_aarch64", "moonwater"),
    "x86_64-unknown-linux-musl": (
        "manylinux_2_28_x86_64.musllinux_1_2_x86_64",
        "moonwater",
    ),
    "aarch64-unknown-linux-musl": (
        "manylinux_2_28_aarch64.musllinux_1_2_aarch64",
        "moonwater",
    ),
    "aarch64-apple-darwin": ("macosx_11_0_arm64", "moonwater"),
    "x86_64-pc-windows-msvc": ("win_amd64", "moonwater.exe"),
}

MUSL_BINARY = REPO_ROOT / "target" / "x86_64-unknown-linux-musl" / "release" / "moonwater"


def _find_native_binary() -> Path:
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin:
        candidate = Path(env_bin)
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate
    for rel in ("target/debug/moonwater", "target/release/moonwater"):
        candidate = REPO_ROOT / rel
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate
    raise FileNotFoundError(
        "native moonwater binary not found; set MOONWATER_BIN or build moonwater-cli"
    )


def _record_sha256(data: bytes) -> str:
    encoded = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode("ascii")
    return f"sha256={encoded}"


def _extract_wheel_preserving_modes(wheel_path: Path, dest: Path) -> None:
    with zipfile.ZipFile(wheel_path) as zf:
        for info in zf.infolist():
            target = dest / info.filename
            if info.is_dir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(zf.read(info.filename))
            mode = (info.external_attr >> 16) & 0o777
            if mode:
                os.chmod(target, mode)


class WheelBundlingTests(unittest.TestCase):
    def _run_build_wheel(
        self,
        binary: Path,
        target: str,
        outdir: Path,
        *,
        verify_linux_abi: bool = False,
        env: dict[str, str] | None = None,
    ) -> subprocess.CompletedProcess[str]:
        cmd = [
            sys.executable,
            str(BUILD_WHEEL_SCRIPT),
            "--python-dir",
            str(PYTHON_DIR),
            "--binary",
            str(binary),
            "--target",
            target,
            "--outdir",
            str(outdir),
        ]
        if verify_linux_abi:
            cmd.append("--verify-linux-abi")
        return subprocess.run(
            cmd,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )

    def _build_wheel(
        self,
        binary: Path,
        target: str,
        outdir: Path,
        *,
        verify_linux_abi: bool = False,
        env: dict[str, str] | None = None,
    ) -> Path:
        proc = self._run_build_wheel(
            binary,
            target,
            outdir,
            verify_linux_abi=verify_linux_abi,
            env=env,
        )
        self.assertEqual(proc.returncode, 0, msg=proc.stderr)
        wheel_path = Path(proc.stdout.strip())
        self.assertTrue(wheel_path.is_file(), f"expected built wheel at {wheel_path}")
        return wheel_path

    def test_all_target_mappings_metadata_modes_and_record(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            fake_bin = tmp_dir / "moonwater-fake"
            fake_bin.write_bytes(b"#!/bin/sh\necho fake\n")
            fake_bin.chmod(0o755)
            outdir = tmp_dir / "wheels"

            for target, (platform_tag, bin_name) in TARGET_PLATFORMS.items():
                with self.subTest(target=target):
                    wheel_path = self._build_wheel(fake_bin, target, outdir)
                    self.assertTrue(
                        wheel_path.name.startswith("moonwater-"),
                        f"unexpected wheel prefix: {wheel_path.name}",
                    )
                    self.assertTrue(
                        wheel_path.name.endswith(f"-py3-none-{platform_tag}.whl"),
                        f"expected tag {platform_tag}, got {wheel_path.name}",
                    )

                    with zipfile.ZipFile(wheel_path) as zf:
                        names = zf.namelist()
                        expected_bin = f"moonwater/_bin/{bin_name}"
                        self.assertIn(expected_bin, names)
                        self.assertIn("moonwater/py.typed", names)
                        self.assertIn("moonwater/_cli_entry.py", names)
                        self.assertIn("moonwater/__main__.py", names)

                        bin_info = zf.getinfo(expected_bin)
                        self.assertEqual(bin_info.create_system, 3)
                        mode = (bin_info.external_attr >> 16) & 0o777
                        self.assertEqual(
                            mode,
                            0o755,
                            f"expected 0o755 on {expected_bin}, got {oct(mode)}",
                        )
                        self.assertEqual(zf.read(expected_bin), fake_bin.read_bytes())

                        wheel_entry = next(n for n in names if n.endswith(".dist-info/WHEEL"))
                        wheel_lines = zf.read(wheel_entry).decode("utf-8").splitlines()
                        self.assertIn("Root-Is-Purelib: false", wheel_lines)
                        expected_tags = [
                            f"Tag: py3-none-{seg}" for seg in platform_tag.split(".")
                        ]
                        actual_tags = [
                            line for line in wheel_lines if line.startswith("Tag: ")
                        ]
                        self.assertEqual(actual_tags, expected_tags)

                        meta_entry = next(n for n in names if n.endswith(".dist-info/METADATA"))
                        meta = email.parser.Parser().parsestr(
                            zf.read(meta_entry).decode("utf-8")
                        )
                        self.assertEqual(meta.get("Name"), "moonwater")
                        self.assertEqual(meta.get_all("Requires-Dist") or [], [])
                        self.assertEqual(
                            meta.get("License-Expression"), "MIT OR Apache-2.0"
                        )

                        ep_entry = next(n for n in names if n.endswith(".dist-info/entry_points.txt"))
                        ep_text = zf.read(ep_entry).decode("utf-8")
                        self.assertIn("[console_scripts]", ep_text)
                        self.assertIn("moonwater = moonwater._cli_entry:main", ep_text)

                        lic_entries = {n for n in names if ".dist-info/licenses/" in n}
                        self.assertTrue(
                            any(n.endswith("/LICENSE-MIT") for n in lic_entries),
                            lic_entries,
                        )
                        self.assertTrue(
                            any(n.endswith("/LICENSE-APACHE") for n in lic_entries),
                            lic_entries,
                        )

                        record_entry = next(n for n in names if n.endswith(".dist-info/RECORD"))
                        rows = list(
                            csv.reader(
                                io.StringIO(
                                    zf.read(record_entry).decode("utf-8"), newline=""
                                )
                            )
                        )
                        seen_names: set[str] = set()
                        for rec_name, rec_hash, rec_size in rows:
                            seen_names.add(rec_name)
                            if rec_name == record_entry:
                                self.assertEqual(rec_hash, "")
                                self.assertEqual(rec_size, "")
                                continue
                            payload = zf.read(rec_name)
                            self.assertEqual(rec_hash, _record_sha256(payload), rec_name)
                            self.assertEqual(rec_size, str(len(payload)), rec_name)
                        self.assertEqual(seen_names, set(names))

    def test_extracted_linux_wheel_runs_bundled_binary_without_env_or_path(self) -> None:
        native_bin = _find_native_binary()
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            wheel_path = self._build_wheel(
                native_bin, "x86_64-unknown-linux-gnu", tmp_dir / "dist"
            )
            extract_dir = tmp_dir / "site-packages"
            extract_dir.mkdir()
            _extract_wheel_preserving_modes(wheel_path, extract_dir)

            bundled = extract_dir / "moonwater" / "_bin" / "moonwater"
            self.assertTrue(bundled.is_file())
            self.assertEqual(stat.S_IMODE(bundled.stat().st_mode), 0o755)

            clean_env = {"PYTHONPATH": str(extract_dir), "PATH": ""}
            check_code = (
                "from pathlib import Path\n"
                "from moonwater import Moonwater, resolve_binary\n"
                "resolved = Path(resolve_binary())\n"
                f"expected = Path({str(bundled)!r})\n"
                "assert resolved.resolve() == expected.resolve(), (resolved, expected)\n"
                "stats = Moonwater().seq_stats(b'>s\\nACGT\\n', format='fasta')\n"
                "assert stats.record_count == 1, stats\n"
                "assert stats.total_bases == 4, stats\n"
                "print('OK', stats.record_count)\n"
            )
            proc = subprocess.run(
                [sys.executable, "-c", check_code],
                env=clean_env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, msg=proc.stdout + proc.stderr)
            self.assertIn("OK 1", proc.stdout)

            cli_proc = subprocess.run(
                [sys.executable, "-m", "moonwater", "list", "--json"],
                env=clean_env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(cli_proc.returncode, 0, msg=cli_proc.stderr)
            tools = json.loads(cli_proc.stdout)
            self.assertIsInstance(tools, list)
            self.assertGreater(len(tools), 0)

    def test_wrapper_skipped_on_path_prevents_recursion_and_falls_through(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            wrapper_dir = tmp_dir / "wrapper-bin"
            native_dir = tmp_dir / "native-bin"
            wrapper_dir.mkdir()
            native_dir.mkdir()

            wrapper = wrapper_dir / "moonwater"
            wrapper.write_text(
                "#!/usr/bin/env python3\n"
                "from moonwater._cli_entry import main\n"
                "raise SystemExit(main())\n",
                encoding="utf-8",
            )
            wrapper.chmod(0o755)

            # With only the wrapper on PATH and no _bin/ or MOONWATER_BIN, fail closed.
            with mock.patch.dict(os.environ, {"PATH": str(wrapper_dir)}, clear=False):
                os.environ.pop("MOONWATER_BIN", None)
                with self.assertRaises(MoonwaterBinaryNotFoundError):
                    resolve_binary()

            # Simulate a Windows .exe launcher appending the script payload after >8192 bytes.
            exe_wrapper_dir = tmp_dir / "exe-wrapper-bin"
            exe_wrapper_dir.mkdir()
            exe_wrapper = exe_wrapper_dir / "moonwater"
            exe_wrapper.write_bytes(b"\x00" * 10000 + b"from moonwater._cli_entry import main\n")
            exe_wrapper.chmod(0o755)
            with mock.patch.dict(os.environ, {"PATH": str(exe_wrapper_dir)}, clear=False):
                os.environ.pop("MOONWATER_BIN", None)
                with self.assertRaises(MoonwaterBinaryNotFoundError):
                    resolve_binary()

            # When a real native binary appears later in PATH, wrapper is skipped and native is found.
            native = native_dir / "moonwater"
            native.write_bytes(b"#!/bin/sh\necho native\n")
            native.chmod(0o755)
            combined_path = os.pathsep.join([str(wrapper_dir), str(exe_wrapper_dir), str(native_dir)])
            with mock.patch.dict(os.environ, {"PATH": combined_path}, clear=False):
                os.environ.pop("MOONWATER_BIN", None)
                self.assertEqual(Path(resolve_binary()).resolve(), native.resolve())

            # _cli_entry.main emits compact ADR-0010 JSON io_error when binary is missing.
            cli_env = {"PYTHONPATH": str(PYTHON_DIR), "PATH": str(wrapper_dir)}
            proc = subprocess.run(
                [sys.executable, "-m", "moonwater", "list"],
                env=cli_env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 1)
            payload = json.loads(proc.stderr)
            self.assertEqual(payload["code"], 1)
            self.assertEqual(payload["kind"], "io_error")
            self.assertIsInstance(payload["message"], str)

    def test_verify_linux_abi_accepts_static_musl_and_rejects_newer_glibc(self) -> None:
        gnu_binary = _find_native_binary()
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)

            # 1. Static musl binary (when built locally or in publish-python.yml) passes
            #    --verify-linux-abi with both objdump and pure-Python scan, and executes doctor().
            if MUSL_BINARY.is_file():
                built_musl_wheel: Path | None = None
                for label, env in (("objdump", None), ("pure-python", {"PATH": ""})):
                    with self.subTest(scanner=label, case="musl-pass"):
                        out_dir = tmp_dir / f"musl-{label}"
                        wheel_path = self._build_wheel(
                            MUSL_BINARY,
                            "x86_64-unknown-linux-musl",
                            out_dir,
                            verify_linux_abi=True,
                            env=env,
                        )
                        self.assertTrue(
                            wheel_path.name.endswith(
                                "-py3-none-manylinux_2_28_x86_64.musllinux_1_2_x86_64.whl"
                            ),
                            wheel_path.name,
                        )
                        built_musl_wheel = wheel_path

                assert built_musl_wheel is not None
                extract_dir = tmp_dir / "musl-site-packages"
                extract_dir.mkdir()
                _extract_wheel_preserving_modes(built_musl_wheel, extract_dir)
                smoke = subprocess.run(
                    [
                        sys.executable,
                        "-c",
                        (
                            "import moonwater; "
                            "r = moonwater.doctor(); "
                            "assert r.status == 'ok' and r.version == '1.7.0', r"
                        ),
                    ],
                    env={"PYTHONPATH": str(extract_dir), "PATH": ""},
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(smoke.returncode, 0, msg=smoke.stdout + smoke.stderr)
            else:
                # CI's standard job only builds the host GNU binary; still verify pure-Python
                # ELF static-binary acceptance using a minimal header-only ELF64 image.
                stub = tmp_dir / "moonwater-static-stub"
                elf_hdr = bytearray(64)
                elf_hdr[0:4] = b"\x7fELF"
                elf_hdr[4] = 2  # ELFCLASS64
                elf_hdr[5] = 1  # ELFDATA2LSB
                elf_hdr[6] = 1  # EV_CURRENT
                elf_hdr[16:18] = (2).to_bytes(2, "little")  # ET_EXEC
                elf_hdr[18:20] = (62).to_bytes(2, "little")  # EM_X86_64
                elf_hdr[20:24] = (1).to_bytes(4, "little")  # EV_CURRENT
                elf_hdr[52:54] = (64).to_bytes(2, "little")  # e_ehsize
                stub.write_bytes(bytes(elf_hdr))
                stub.chmod(0o755)
                wheel_path = self._build_wheel(
                    stub,
                    "x86_64-unknown-linux-musl",
                    tmp_dir / "musl-stub",
                    verify_linux_abi=True,
                    env={"PATH": ""},
                )
                self.assertTrue(
                    wheel_path.name.endswith(
                        "-py3-none-manylinux_2_28_x86_64.musllinux_1_2_x86_64.whl"
                    ),
                    wheel_path.name,
                )

            # 2. Dynamically linked glibc binary newer than 2.28 is rejected under manylinux_2_28.
            for label, env in (("objdump", None), ("pure-python", {"PATH": ""})):
                with self.subTest(scanner=label, case="glibc-manylinux-reject"):
                    reject_dir = tmp_dir / f"reject-gnu-{label}"
                    proc = self._run_build_wheel(
                        gnu_binary,
                        "x86_64-unknown-linux-gnu",
                        reject_dir,
                        verify_linux_abi=True,
                        env=env,
                    )
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertRegex(proc.stderr, r"GLIBC_2\.(29|[3-9]\d)")
                    self.assertIn("GLIBC_2.28", proc.stderr)
                    self.assertFalse(reject_dir.exists())

            # 3. Dynamically linked glibc binary is also rejected for dual-tagged musllinux wheels.
            reject_musl_dir = tmp_dir / "reject-musl"
            proc_musl = self._run_build_wheel(
                gnu_binary,
                "x86_64-unknown-linux-musl",
                reject_musl_dir,
                verify_linux_abi=True,
            )
            self.assertNotEqual(proc_musl.returncode, 0)
            self.assertRegex(proc_musl.stderr, r"GLIBC_2\.\d+")
            self.assertFalse(reject_musl_dir.exists())


if __name__ == "__main__":
    unittest.main()
