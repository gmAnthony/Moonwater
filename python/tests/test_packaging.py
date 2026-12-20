"""Zero-dependency stdlib unit & integration tests for Moonwater packaging and
LMIC air-gapped offline bundle tooling.
"""

from __future__ import annotations

import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import unittest
import urllib.error
import urllib.request
import zipfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
RENDER_HOMEBREW = REPO_ROOT / "scripts" / "packaging" / "render-homebrew.py"
SERVE_OFFLINE = REPO_ROOT / "scripts" / "packaging" / "serve-offline.py"
VERIFY_OFFLINE = REPO_ROOT / "scripts" / "packaging" / "verify-offline.sh"
VERIFY_OFFLINE_PS1 = REPO_ROOT / "scripts" / "packaging" / "verify-offline.ps1"
INSTALL_SH = REPO_ROOT / "scripts" / "packaging" / "install.sh"
BUILD_OFFLINE_BUNDLE = REPO_ROOT / "scripts" / "build-offline-bundle.mjs"
FORMULA_PATH = REPO_ROOT / "Formula" / "moonwater.rb"
DEPLOY_HEADERS_PATH = REPO_ROOT / "web" / "deploy-headers.txt"
PYPROJECT_PATH = REPO_ROOT / "python" / "pyproject.toml"
PUBLIC_CATALOG_DIR = REPO_ROOT / "web" / "public" / "catalog"


def resolve_moonwater_binary() -> Path:
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin:
        candidate = Path(env_bin)
        if candidate.is_file():
            return candidate
    for rel in ("target/debug/moonwater", "target/release/moonwater"):
        candidate = REPO_ROOT / rel
        if candidate.is_file():
            return candidate
    raise FileNotFoundError(
        "moonwater binary not found; build with `cargo build -p moonwater-cli` or set MOONWATER_BIN"
    )


def load_expected_deploy_headers() -> dict[str, str]:
    headers: dict[str, str] = {}
    for line in DEPLOY_HEADERS_PATH.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        name, value = stripped.split(":", 1)
        headers[name.strip()] = value.strip()
    return headers


def build_fixture_web_dist(dest: Path) -> Path:
    """Create a realistic minimal web/dist tree using committed catalog JSON and a real WASM module."""
    dest.mkdir(parents=True, exist_ok=True)
    (dest / "index.html").write_text(
        "<!doctype html><html><head><title>Moonwater Offline</title></head>"
        "<body><div id='root'>moonwater-offline-spa</div></body></html>\n",
        encoding="utf-8",
    )
    assets_dir = dest / "assets"
    assets_dir.mkdir(parents=True, exist_ok=True)
    (assets_dir / "app.js").write_text("console.log('moonwater');\n", encoding="utf-8")

    catalog_dir = dest / "catalog"
    catalog_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(PUBLIC_CATALOG_DIR / "snapshot.json", catalog_dir / "snapshot.json")
    shutil.copy2(PUBLIC_CATALOG_DIR / "documents.json", catalog_dir / "documents.json")

    seq_stats_src = PUBLIC_CATALOG_DIR / "assets" / "moonwater.seq-stats"
    seq_stats_dst = catalog_dir / "assets" / "moonwater.seq-stats"
    shutil.copytree(seq_stats_src, seq_stats_dst)
    return dest


class TestRenderHomebrew(unittest.TestCase):
    SAMPLE_MACOS_SHA = "a" * 64
    SAMPLE_LINUX_SHA = "b" * 64
    SAMPLE_OFFLINE_SHA = "c" * 64

    def _sample_checksums_text(self) -> str:
        return (
            f"{self.SAMPLE_MACOS_SHA}  moonwater-0.3.0-aarch64-apple-darwin.tar.gz\n"
            f"{self.SAMPLE_LINUX_SHA}  moonwater-0.3.0-x86_64-unknown-linux-gnu.tar.gz\n"
            f"{self.SAMPLE_OFFLINE_SHA}  moonwater-offline-0.3.0-x86_64-unknown-linux-gnu.tar.gz\n"
        )

    def test_render_and_check_roundtrip_and_drift_detection(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            sums = tmp_path / "SHA256SUMS.txt"
            formula = tmp_path / "moonwater.rb"
            sums.write_text(self._sample_checksums_text(), encoding="utf-8")

            render = subprocess.run(
                [
                    sys.executable,
                    str(RENDER_HOMEBREW),
                    "--version",
                    "0.3.0",
                    "--checksums",
                    str(sums),
                    "--repo",
                    "gmAnthony/Moonwater",
                    "--out",
                    str(formula),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(render.returncode, 0, msg=render.stderr)

            content = formula.read_text(encoding="utf-8")
            self.assertIn("class Moonwater < Formula", content)
            self.assertIn('version "0.3.0"', content)
            self.assertIn(
                'url "https://github.com/gmAnthony/Moonwater/releases/download/v0.3.0/moonwater-0.3.0-aarch64-apple-darwin.tar.gz"',
                content,
            )
            self.assertIn(f'sha256 "{self.SAMPLE_MACOS_SHA}"', content)
            self.assertIn(
                'url "https://github.com/gmAnthony/Moonwater/releases/download/v0.3.0/moonwater-0.3.0-x86_64-unknown-linux-gnu.tar.gz"',
                content,
            )
            self.assertIn(f'sha256 "{self.SAMPLE_LINUX_SHA}"', content)
            self.assertIn('bin.install "moonwater"', content)
            self.assertIn("moonwater list --json", content)
            self.assertIn("moonwater run moonwater.seq-stats", content)

            check_ok = subprocess.run(
                [
                    sys.executable,
                    str(RENDER_HOMEBREW),
                    "--version",
                    "0.3.0",
                    "--checksums",
                    str(sums),
                    "--check",
                    str(formula),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(check_ok.returncode, 0, msg=check_ok.stderr)

            # Mutate formula and verify --check detects drift.
            formula.write_text(content + "# drifted\n", encoding="utf-8")
            check_drift = subprocess.run(
                [
                    sys.executable,
                    str(RENDER_HOMEBREW),
                    "--version",
                    "0.3.0",
                    "--checksums",
                    str(sums),
                    "--check",
                    str(formula),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(check_drift.returncode, 0)

    def test_rejects_malformed_and_missing_digests(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)

            # Short/invalid hex digest
            bad_hex = tmp_path / "bad_hex.txt"
            bad_hex.write_text(
                "deadbeef  moonwater-0.3.0-aarch64-apple-darwin.tar.gz\n"
                f"{self.SAMPLE_LINUX_SHA}  moonwater-0.3.0-x86_64-unknown-linux-gnu.tar.gz\n",
                encoding="utf-8",
            )
            proc = subprocess.run(
                [
                    sys.executable,
                    str(RENDER_HOMEBREW),
                    "--version",
                    "0.3.0",
                    "--checksums",
                    str(bad_hex),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("64-hex", proc.stderr)

            # Missing linux target
            missing_target = tmp_path / "missing.txt"
            missing_target.write_text(
                f"{self.SAMPLE_MACOS_SHA}  moonwater-0.3.0-aarch64-apple-darwin.tar.gz\n",
                encoding="utf-8",
            )
            proc_missing = subprocess.run(
                [
                    sys.executable,
                    str(RENDER_HOMEBREW),
                    "--version",
                    "0.3.0",
                    "--checksums",
                    str(missing_target),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(proc_missing.returncode, 0)
            self.assertIn("x86_64-unknown-linux-gnu", proc_missing.stderr)

            # Invalid version (leading v)
            good_sums = tmp_path / "good.txt"
            good_sums.write_text(self._sample_checksums_text(), encoding="utf-8")
            proc_ver = subprocess.run(
                [
                    sys.executable,
                    str(RENDER_HOMEBREW),
                    "--version",
                    "v0.3.0",
                    "--checksums",
                    str(good_sums),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(proc_ver.returncode, 0)

    def test_committed_formula_exists_and_is_valid(self) -> None:
        self.assertTrue(FORMULA_PATH.is_file(), "Formula/moonwater.rb must exist")
        text = FORMULA_PATH.read_text(encoding="utf-8")
        self.assertTrue(len(text.strip()) > 0)
        self.assertIn("class Moonwater < Formula", text)
        self.assertIn("on_macos do", text)
        self.assertIn("on_linux do", text)
        self.assertIn('bin.install "moonwater"', text)

        sha_matches = re.findall(r'sha256 "([0-9a-f]{64})"', text)
        self.assertEqual(len(sha_matches), 2, "Formula must pin 2 64-hex SHA-256 digests")

        ruby = shutil.which("ruby")
        if ruby is not None:
            check = subprocess.run(
                [ruby, "-c", str(FORMULA_PATH)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(check.returncode, 0, msg=check.stderr)

    def test_render_three_target_linux_arm64_and_require_flag(self) -> None:
        sample_linux_arm_sha = "d" * 64
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            sums_two = tmp_path / "SHA256SUMS-2.txt"
            sums_two.write_text(
                f"{self.SAMPLE_MACOS_SHA}  moonwater-1.4.0-aarch64-apple-darwin.tar.gz\n"
                f"{self.SAMPLE_LINUX_SHA}  moonwater-1.4.0-x86_64-unknown-linux-gnu.tar.gz\n",
                encoding="utf-8",
            )

            # --require-linux-arm64 must fail closed when aarch64-unknown-linux-gnu is absent.
            missing_arm = subprocess.run(
                [
                    sys.executable,
                    str(RENDER_HOMEBREW),
                    "--version",
                    "1.4.0",
                    "--checksums",
                    str(sums_two),
                    "--require-linux-arm64",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(missing_arm.returncode, 0)
            self.assertIn("aarch64-unknown-linux-gnu", missing_arm.stderr)

            sums_three = tmp_path / "SHA256SUMS-3.txt"
            sums_three.write_text(
                f"{self.SAMPLE_MACOS_SHA}  moonwater-1.4.0-aarch64-apple-darwin.tar.gz\n"
                f"{sample_linux_arm_sha}  moonwater-1.4.0-aarch64-unknown-linux-gnu.tar.gz\n"
                f"{self.SAMPLE_LINUX_SHA}  moonwater-1.4.0-x86_64-unknown-linux-gnu.tar.gz\n"
                f"{self.SAMPLE_OFFLINE_SHA}  moonwater-offline-1.4.0-x86_64-unknown-linux-gnu.tar.gz\n",
                encoding="utf-8",
            )
            formula = tmp_path / "moonwater.rb"
            render = subprocess.run(
                [
                    sys.executable,
                    str(RENDER_HOMEBREW),
                    "--version",
                    "1.4.0",
                    "--checksums",
                    str(sums_three),
                    "--require-linux-arm64",
                    "--out",
                    str(formula),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(render.returncode, 0, msg=render.stderr)

            content = formula.read_text(encoding="utf-8")
            self.assertIn("on_macos do", content)
            self.assertIn("on_linux do", content)
            linux_section = content.split("on_linux do", 1)[1].split("def install", 1)[0]
            self.assertIn("on_arm do", linux_section)
            self.assertIn("on_intel do", linux_section)
            self.assertIn("moonwater-1.4.0-aarch64-unknown-linux-gnu.tar.gz", linux_section)
            self.assertIn(f'sha256 "{sample_linux_arm_sha}"', linux_section)
            self.assertIn("moonwater-1.4.0-x86_64-unknown-linux-gnu.tar.gz", linux_section)
            self.assertIn(f'sha256 "{self.SAMPLE_LINUX_SHA}"', linux_section)
            self.assertEqual(len(re.findall(r'sha256 "([0-9a-f]{64})"', content)), 3)

            # Without --require-linux-arm64, auto-detect produces byte-identical 3-target output.
            auto_render = subprocess.run(
                [
                    sys.executable,
                    str(RENDER_HOMEBREW),
                    "--version",
                    "1.4.0",
                    "--checksums",
                    str(sums_three),
                    "--check",
                    str(formula),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(auto_render.returncode, 0, msg=auto_render.stderr)

            ruby = shutil.which("ruby")
            if ruby is not None:
                check = subprocess.run(
                    [ruby, "-c", str(formula)],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(check.returncode, 0, msg=check.stderr)


class TestOfflineBundleBuilder(unittest.TestCase):
    def test_build_extract_verify_and_detect_tampering(self) -> None:
        binary = resolve_moonwater_binary()
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            web_dist = build_fixture_web_dist(tmp_path / "web-dist")
            out_tar = tmp_path / "moonwater-offline-0.2.0-x86_64-unknown-linux-gnu.tar.gz"

            build = subprocess.run(
                [
                    "node",
                    str(BUILD_OFFLINE_BUNDLE),
                    "--version",
                    "0.2.0",
                    "--target",
                    "x86_64-unknown-linux-gnu",
                    "--binary",
                    str(binary),
                    "--web-dist",
                    str(web_dist),
                    "--out",
                    str(out_tar),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(build.returncode, 0, msg=build.stderr)
            self.assertTrue(out_tar.is_file())
            self.assertIn("Built offline bundle:", build.stdout)

            extract_dir = tmp_path / "extracted"
            extract_dir.mkdir()
            with tarfile.open(out_tar, "r:gz") as tf:
                tf.extractall(extract_dir, filter="data")

            bundle_root = extract_dir / "moonwater-offline-0.2.0-x86_64-unknown-linux-gnu"
            self.assertTrue((bundle_root / "bin" / "moonwater").is_file())
            self.assertTrue((bundle_root / "web" / "index.html").is_file())
            self.assertTrue((bundle_root / "web" / "catalog" / "snapshot.json").is_file())
            self.assertTrue((bundle_root / "web" / "catalog" / "documents.json").is_file())
            self.assertTrue((bundle_root / "scripts" / "serve-offline.py").is_file())
            self.assertTrue((bundle_root / "verify-offline.sh").is_file())
            self.assertTrue((bundle_root / "README-OFFLINE.md").is_file())
            self.assertTrue((bundle_root / "SHA256SUMS.txt").is_file())

            # Verify deterministic sorted order in SHA256SUMS.txt.
            sum_lines = (bundle_root / "SHA256SUMS.txt").read_text(encoding="utf-8").splitlines()
            rel_paths = [line.split("  ", 1)[1] for line in sum_lines]
            self.assertEqual(rel_paths, sorted(rel_paths))
            self.assertIn("bin/moonwater", rel_paths)
            self.assertIn("scripts/serve-offline.py", rel_paths)
            self.assertIn("web/catalog/snapshot.json", rel_paths)
            self.assertIn("web/catalog/documents.json", rel_paths)
            self.assertTrue(
                any(p.endswith(".wasm") for p in rel_paths),
                "SHA256SUMS.txt must include sealed .wasm assets",
            )

            # Verify-offline.sh must pass cleanly on untampered bundle.
            verify = subprocess.run(
                [str(bundle_root / "verify-offline.sh")],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(verify.returncode, 0, msg=verify.stdout + verify.stderr)
            self.assertIn("PASS: Moonwater offline bundle verified successfully.", verify.stdout)

            # Tampering with a checksummed file must cause verify-offline.sh to fail.
            snap = bundle_root / "web" / "catalog" / "snapshot.json"
            snap.write_bytes(snap.read_bytes() + b"\n")
            verify_tampered = subprocess.run(
                [str(bundle_root / "verify-offline.sh")],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(verify_tampered.returncode, 0)

    def test_build_windows_zip_offline_bundle(self) -> None:
        binary = resolve_moonwater_binary()
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            win_bin = tmp_path / "moonwater.exe"
            shutil.copy2(binary, win_bin)
            web_dist = build_fixture_web_dist(tmp_path / "web-dist")
            out_zip = tmp_path / "moonwater-offline-1.4.0-x86_64-pc-windows-msvc.zip"

            build = subprocess.run(
                [
                    "node",
                    str(BUILD_OFFLINE_BUNDLE),
                    "--version",
                    "1.4.0",
                    "--target",
                    "x86_64-pc-windows-msvc",
                    "--binary",
                    str(win_bin),
                    "--web-dist",
                    str(web_dist),
                    "--out",
                    str(out_zip),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(build.returncode, 0, msg=build.stderr)
            self.assertTrue(out_zip.is_file())

            prefix = "moonwater-offline-1.4.0-x86_64-pc-windows-msvc/"
            with zipfile.ZipFile(out_zip, "r") as zf:
                infos = zf.infolist()
                names = [info.filename for info in infos]
                self.assertEqual(names, sorted(names))
                for info in infos:
                    self.assertTrue(info.filename.startswith(prefix))
                    self.assertNotIn("\\", info.filename)
                    self.assertEqual(info.date_time, (2026, 1, 1, 0, 0, 0))

                rel_names = {name[len(prefix):] for name in names}
                self.assertIn("bin/moonwater.exe", rel_names)
                self.assertNotIn("bin/moonwater", rel_names)
                self.assertIn("verify-offline.ps1", rel_names)
                self.assertIn("verify-offline.sh", rel_names)
                self.assertIn("scripts/serve-offline.py", rel_names)
                self.assertIn("BUNDLE_MANIFEST.json", rel_names)
                self.assertIn("SHA256SUMS.txt", rel_names)
                self.assertIn("README-OFFLINE.md", rel_names)
                self.assertIn("web/catalog/snapshot.json", rel_names)
                self.assertIn("web/catalog/documents.json", rel_names)

                manifest = json.loads(zf.read(f"{prefix}BUNDLE_MANIFEST.json").decode("utf-8"))
                self.assertEqual(manifest["version"], "1.4.0")
                self.assertEqual(manifest["target"], "x86_64-pc-windows-msvc")
                self.assertEqual(manifest["binary"], "bin/moonwater.exe")
                self.assertEqual(manifest["archiveFormat"], "zip")
                self.assertIn("verify-offline.ps1", manifest["verifyScripts"])

                sum_lines = zf.read(f"{prefix}SHA256SUMS.txt").decode("utf-8").splitlines()
                rel_paths = [line.split("  ", 1)[1] for line in sum_lines]
                self.assertEqual(rel_paths, sorted(rel_paths))
                for expected_rel in (
                    "BUNDLE_MANIFEST.json",
                    "bin/moonwater.exe",
                    "scripts/serve-offline.py",
                    "verify-offline.ps1",
                    "verify-offline.sh",
                    "web/catalog/snapshot.json",
                    "web/catalog/documents.json",
                ):
                    self.assertIn(expected_rel, rel_paths)
                self.assertTrue(any(p.endswith(".wasm") for p in rel_paths))

                for line in sum_lines:
                    expected_sha, rel = line.split("  ", 1)
                    observed_sha = hashlib.sha256(zf.read(f"{prefix}{rel}")).hexdigest()
                    self.assertEqual(observed_sha, expected_sha, msg=f"SHA-256 mismatch for {rel}")


class TestServeOffline(unittest.TestCase):
    def test_headers_mime_spa_fallback_and_404s(self) -> None:
        expected_headers = load_expected_deploy_headers()
        self.assertIn("Content-Security-Policy", expected_headers)
        self.assertEqual(expected_headers["Referrer-Policy"], "no-referrer")
        self.assertEqual(expected_headers["X-Content-Type-Options"], "nosniff")

        with tempfile.TemporaryDirectory() as tmp:
            web_root = build_fixture_web_dist(Path(tmp) / "web")
            wasm_files = sorted((web_root / "catalog" / "assets").rglob("*.wasm"))
            self.assertTrue(len(wasm_files) > 0, "fixture must contain at least one .wasm file")
            wasm_rel = wasm_files[0].relative_to(web_root).as_posix()

            proc = subprocess.Popen(
                [
                    sys.executable,
                    str(SERVE_OFFLINE),
                    "--root",
                    str(web_root),
                    "--host",
                    "127.0.0.1",
                    "--port",
                    "0",
                    "--quiet",
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                assert proc.stdout is not None
                banner = proc.stdout.readline()
                match = re.search(r"http://127\.0\.0\.1:(\d+)/", banner)
                self.assertIsNotNone(match, msg=f"unexpected server banner: {banner!r}")
                port = int(match.group(1))
                base = f"http://127.0.0.1:{port}"

                def assert_security_headers(resp_headers: dict[str, str]) -> None:
                    lower = {k.lower(): v for k, v in resp_headers.items()}
                    for name, expected_val in expected_headers.items():
                        self.assertEqual(
                            lower.get(name.lower()),
                            expected_val,
                            msg=f"header mismatch for {name}",
                        )

                # 1. SPA routes (including dotted tool IDs) return index.html + strict headers.
                for spa_route in ("/tools", "/tools/moonwater.seq-stats", "/recipes/moonwater.filter-and-stats", "/about/privacy"):
                    with urllib.request.urlopen(f"{base}{spa_route}", timeout=5) as resp:
                        self.assertEqual(resp.status, 200)
                        self.assertTrue(resp.headers.get("Content-Type", "").startswith("text/html"))
                        assert_security_headers(dict(resp.headers.items()))
                        body = resp.read().decode("utf-8")
                        self.assertIn("moonwater-offline-spa", body)

                # 2. Catalog JSON serves exact file with application/json + security headers.
                with urllib.request.urlopen(f"{base}/catalog/snapshot.json", timeout=5) as resp:
                    self.assertEqual(resp.status, 200)
                    self.assertTrue(
                        resp.headers.get("Content-Type", "").startswith("application/json")
                    )
                    assert_security_headers(dict(resp.headers.items()))
                    parsed = json.loads(resp.read().decode("utf-8"))
                    self.assertIsInstance(parsed.get("tools"), list)
                    self.assertGreater(len(parsed["tools"]), 0)

                # 3. WASM asset serves exact bytes with application/wasm MIME type.
                expected_wasm_sha = hashlib.sha256(wasm_files[0].read_bytes()).hexdigest()
                with urllib.request.urlopen(f"{base}/{wasm_rel}", timeout=5) as resp:
                    self.assertEqual(resp.status, 200)
                    self.assertEqual(resp.headers.get("Content-Type"), "application/wasm")
                    assert_security_headers(dict(resp.headers.items()))
                    observed_sha = hashlib.sha256(resp.read()).hexdigest()
                    self.assertEqual(observed_sha, expected_wasm_sha)

                # 4. Missing /catalog/ and /assets/ paths MUST return 404 (never SPA fallback).
                for missing_path in ("/catalog/nope.json", "/assets/missing.js"):
                    with self.assertRaises(urllib.error.HTTPError) as ctx:
                        urllib.request.urlopen(f"{base}{missing_path}", timeout=5)
                    self.assertEqual(ctx.exception.code, 404)
                    assert_security_headers(dict(ctx.exception.headers.items()))
                    ctx.exception.close()
            finally:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
                if proc.stdout is not None:
                    proc.stdout.close()
                if proc.stderr is not None:
                    proc.stderr.close()


class TestPythonPackagingMetadata(unittest.TestCase):
    def test_pyproject_metadata_and_zero_runtime_deps(self) -> None:
        self.assertTrue(PYPROJECT_PATH.is_file())
        data = tomllib.loads(PYPROJECT_PATH.read_text(encoding="utf-8"))

        project = data["project"]
        self.assertEqual(project["name"], "moonwater")
        self.assertEqual(project["dependencies"], [])
        self.assertEqual(project["license"], "MIT OR Apache-2.0")
        self.assertEqual(project["requires-python"], ">=3.10")
        self.assertEqual(project["urls"]["Homepage"], "https://moonwater.dev")
        self.assertTrue((REPO_ROOT / "python" / "moonwater" / "py.typed").is_file())

    def test_python_readme_has_no_relative_links(self) -> None:
        readme = (REPO_ROOT / "python" / "README.md").read_text(encoding="utf-8")
        links = re.findall(r"\[[^\]]+\]\(([^)]+)\)", readme)
        self.assertGreater(len(links), 0)
        relative = [href for href in links if not href.startswith(("https://", "http://", "#"))]
        self.assertEqual(
            relative,
            [],
            msg=f"python/README.md must use absolute URLs so links do not 404 on PyPI: {relative}",
        )


class TestInstallScript(unittest.TestCase):
    @staticmethod
    def _host_target() -> str:
        system = platform.system()
        machine = platform.machine().lower()
        if system == "Linux" and machine in ("x86_64", "amd64"):
            return "x86_64-unknown-linux-gnu"
        if system == "Linux" and machine in ("aarch64", "arm64"):
            return "aarch64-unknown-linux-gnu"
        if system == "Darwin" and machine in ("arm64", "aarch64"):
            return "aarch64-apple-darwin"
        raise unittest.SkipTest(f"unsupported host target for install.sh test: {system}/{machine}")

    def test_install_sh_syntax_and_executable(self) -> None:
        self.assertTrue(INSTALL_SH.is_file())
        self.assertTrue(os.access(INSTALL_SH, os.X_OK), "install.sh must be executable")
        check = subprocess.run(
            ["bash", "-n", str(INSTALL_SH)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(check.returncode, 0, msg=check.stderr)

    def test_install_sh_end_to_end_and_tamper_rejection(self) -> None:
        binary = resolve_moonwater_binary()
        target = self._host_target()
        version = "0.1.0"
        pkg = f"moonwater-{version}-{target}"
        archive_name = f"{pkg}.tar.gz"

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            stage_dir = tmp_path / "stage" / pkg
            stage_dir.mkdir(parents=True)
            staged_bin = stage_dir / "moonwater"
            shutil.copy2(binary, staged_bin)
            staged_bin.chmod(0o755)

            release_dir = tmp_path / "release"
            release_dir.mkdir()
            archive_path = release_dir / archive_name
            with tarfile.open(archive_path, "w:gz") as tf:
                tf.add(stage_dir, arcname=pkg)

            digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
            (release_dir / "SHA256SUMS.txt").write_text(
                f"{digest}  {archive_name}\n",
                encoding="utf-8",
            )

            # 1. Clean end-to-end offline install via file:// base URL.
            install_dir = tmp_path / "bin"
            install_dir.mkdir()
            ok = subprocess.run(
                [
                    str(INSTALL_SH),
                    "--version",
                    version,
                    "--base-url",
                    f"file://{release_dir}",
                    "--install-dir",
                    str(install_dir),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(ok.returncode, 0, msg=ok.stdout + ok.stderr)
            installed_bin = install_dir / "moonwater"
            self.assertTrue(installed_bin.is_file())
            self.assertTrue(os.access(installed_bin, os.X_OK))
            self.assertIn(digest, ok.stdout)

            smoke = subprocess.run(
                [str(installed_bin), "list", "--json"],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(smoke.returncode, 0, msg=smoke.stderr)
            self.assertIn("moonwater.seq-stats", smoke.stdout)

            # 2. Flip a single byte in the archive: install.sh must fail closed
            #    and leave the destination directory completely empty.
            data = bytearray(archive_path.read_bytes())
            data[-1] ^= 0x01
            archive_path.write_bytes(bytes(data))

            tampered_dir = tmp_path / "bin-tampered"
            tampered_dir.mkdir()
            bad = subprocess.run(
                [
                    str(INSTALL_SH),
                    "--version",
                    version,
                    "--base-url",
                    f"file://{release_dir}",
                    "--install-dir",
                    str(tampered_dir),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(bad.returncode, 0)
            self.assertIn("checksum mismatch", bad.stderr.lower())
            self.assertEqual(list(tampered_dir.iterdir()), [])

            # 3. --base-url with --version latest must fail closed.
            latest_err = subprocess.run(
                [
                    str(INSTALL_SH),
                    "--version",
                    "latest",
                    "--base-url",
                    f"file://{release_dir}",
                    "--install-dir",
                    str(tampered_dir),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(latest_err.returncode, 0)
            self.assertIn("--version", latest_err.stderr)

            # 4. Unsupported target (e.g. Intel macOS) must fail closed cleanly.
            intel_mac = subprocess.run(
                [
                    str(INSTALL_SH),
                    "--version",
                    version,
                    "--base-url",
                    f"file://{release_dir}",
                    "--target",
                    "x86_64-apple-darwin",
                    "--install-dir",
                    str(tampered_dir),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(intel_mac.returncode, 0)
            self.assertIn("unsupported target", intel_mac.stderr.lower())


if __name__ == "__main__":
    unittest.main()
