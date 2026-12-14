"""Zero-dependency stdlib unit & integration tests for Moonwater packaging and
LMIC air-gapped offline bundle tooling.
"""

from __future__ import annotations

import hashlib
import json
import os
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
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
RENDER_HOMEBREW = REPO_ROOT / "scripts" / "packaging" / "render-homebrew.py"
SERVE_OFFLINE = REPO_ROOT / "scripts" / "packaging" / "serve-offline.py"
VERIFY_OFFLINE = REPO_ROOT / "scripts" / "packaging" / "verify-offline.sh"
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


if __name__ == "__main__":
    unittest.main()
