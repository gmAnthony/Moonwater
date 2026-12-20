"""Unit and gated live-CLI tests for v1.6+ compile_recipe and mcp_command SDK extensions."""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any
from unittest import mock

PYTHON_ROOT = Path(__file__).resolve().parents[1]
REPO_ROOT = PYTHON_ROOT.parent
if str(PYTHON_ROOT) not in sys.path:
    sys.path.insert(0, str(PYTHON_ROOT))

import moonwater
from moonwater import (
    EXIT_CONFIG,
    CompiledArtifactInfo,
    CompiledEquivalenceCheck,
    CompiledRecipeResult,
    Moonwater,
    MoonwaterConfigError,
    MoonwaterError,
    compile_recipe,
    mcp_command,
)
from moonwater import types as mw_types


def _sample_emit_only_manifest() -> dict[str, Any]:
    return {
        "abi": "native-cli-v1",
        "artifact": None,
        "builderVersion": "1.6.0",
        "cacheKeySha256": "a" * 64,
        "compiler": None,
        "components": [{"id": "moonwater.seq-stats", "version": "1.0.0"}],
        "emitOnly": True,
        "equivalenceCheck": None,
        "externalDependencies": 0,
        "offline": True,
        "profile": "release",
        "recipe": {
            "id": "moonwater.demo-qc",
            "sha256": "b" * 64,
            "version": "1.0.0",
        },
        "schemaVersion": "1",
        "scientificValidation": "not-provided",
        "target": "native",
        "wavePlan": {"waves": [["stats"]]},
    }


def _sample_compiled_manifest() -> dict[str, Any]:
    return {
        "abi": "native-cli-v1",
        "artifact": {
            "bytes": 524288,
            "path": "bin/moonwater-recipe-demo-qc",
            "sha256": "c" * 64,
        },
        "builderVersion": "1.6.0",
        "cacheKeySha256": "d" * 64,
        "compiler": "rustc 1.97.0",
        "components": [{"id": "moonwater.seq-stats", "version": "1.0.0"}],
        "emitOnly": False,
        "equivalenceCheck": {
            "outputBytes": 142,
            "outputSha256": "e" * 64,
            "status": "matched",
        },
        "externalDependencies": 0,
        "offline": True,
        "profile": "release",
        "recipe": {
            "id": "moonwater.demo-qc",
            "sha256": "f" * 64,
            "version": "1.0.0",
        },
        "schemaVersion": "1",
        "scientificValidation": "not-provided",
        "target": "native",
        "wavePlan": {"waves": [["stats"]]},
    }


class ExportsTests(unittest.TestCase):
    def test_public_exports(self) -> None:
        for name in (
            "CompileProfile",
            "CompileTarget",
            "CompiledArtifactInfo",
            "CompiledEquivalenceCheck",
            "CompiledRecipeResult",
            "compile_recipe",
            "mcp_command",
        ):
            self.assertIn(name, moonwater.__all__)
            self.assertTrue(hasattr(moonwater, name))

        for name in (
            "CompileProfile",
            "CompileTarget",
            "CompiledArtifactInfo",
            "CompiledEquivalenceCheck",
            "CompiledRecipeResult",
        ):
            self.assertIn(name, mw_types.__all__)
            self.assertTrue(hasattr(mw_types, name))


class CompiledRecipeTypesTests(unittest.TestCase):
    def test_emit_only_roundtrip_preserves_none_and_raw_manifest(self) -> None:
        raw = _sample_emit_only_manifest()
        result = CompiledRecipeResult.from_dict(raw)

        self.assertEqual(result.schema_version, "1")
        self.assertEqual(result.recipe_id, "moonwater.demo-qc")
        self.assertEqual(result.recipe_version, "1.0.0")
        self.assertEqual(result.recipe_sha256, "b" * 64)
        self.assertEqual(result.builder_version, "1.6.0")
        self.assertEqual(result.target, "native")
        self.assertEqual(result.abi, "native-cli-v1")
        self.assertEqual(result.profile, "release")
        self.assertTrue(result.emit_only)
        self.assertTrue(result.offline)
        self.assertEqual(result.external_dependencies, 0)
        self.assertEqual(result.cache_key_sha256, "a" * 64)
        self.assertEqual(result.scientific_validation, "not-provided")
        self.assertIsNone(result.compiler)
        self.assertIsNone(result.artifact)
        self.assertIsNone(result.equivalence_check)
        self.assertEqual(result.raw_manifest["wavePlan"], {"waves": [["stats"]]})
        self.assertEqual(result.raw_manifest["components"], [{"id": "moonwater.seq-stats", "version": "1.0.0"}])

        encoded = result.to_dict()
        self.assertEqual(encoded, raw)
        self.assertIsNone(encoded["compiler"])
        self.assertIsNone(encoded["artifact"])
        self.assertIsNone(encoded["equivalenceCheck"])
        self.assertEqual(CompiledRecipeResult.from_dict(encoded), result)

    def test_omitted_optional_fields_decode_as_none_and_serialize_explicitly(self) -> None:
        raw = _sample_emit_only_manifest()
        del raw["compiler"]
        del raw["artifact"]
        del raw["equivalenceCheck"]

        result = CompiledRecipeResult.from_dict(raw)
        self.assertIsNone(result.compiler)
        self.assertIsNone(result.artifact)
        self.assertIsNone(result.equivalence_check)

        encoded = result.to_dict()
        self.assertIn("compiler", encoded)
        self.assertIn("artifact", encoded)
        self.assertIn("equivalenceCheck", encoded)
        self.assertIsNone(encoded["compiler"])
        self.assertIsNone(encoded["artifact"])
        self.assertIsNone(encoded["equivalenceCheck"])

    def test_native_compiled_manifest_with_equivalence_check(self) -> None:
        raw = _sample_compiled_manifest()
        result = CompiledRecipeResult.from_dict(raw)

        self.assertFalse(result.emit_only)
        self.assertEqual(result.compiler, "rustc 1.97.0")
        self.assertEqual(
            result.artifact,
            CompiledArtifactInfo(
                path="bin/moonwater-recipe-demo-qc",
                bytes=524288,
                sha256="c" * 64,
            ),
        )
        self.assertEqual(
            result.equivalence_check,
            CompiledEquivalenceCheck(
                status="matched",
                output_bytes=142,
                output_sha256="e" * 64,
            ),
        )
        self.assertEqual(result.to_dict(), raw)
        self.assertEqual(CompiledRecipeResult.from_dict(result.to_dict()), result)

    def test_strict_decoder_rejects_bad_types(self) -> None:
        base = _sample_compiled_manifest()

        bad_target = dict(base, target="riscv64")
        with self.assertRaises(TypeError):
            CompiledRecipeResult.from_dict(bad_target)

        bad_profile = dict(base, profile="debug")
        with self.assertRaises(TypeError):
            CompiledRecipeResult.from_dict(bad_profile)

        bad_bool_int = dict(base, externalDependencies=False)
        with self.assertRaises(TypeError):
            CompiledRecipeResult.from_dict(bad_bool_int)

        bad_recipe = dict(base, recipe="not-a-dict")
        with self.assertRaises(TypeError):
            CompiledRecipeResult.from_dict(bad_recipe)

        bad_compiler = dict(base, compiler=123)
        with self.assertRaises(TypeError):
            CompiledRecipeResult.from_dict(bad_compiler)

        bad_artifact = dict(base, artifact="bin/foo")
        with self.assertRaises(TypeError):
            CompiledRecipeResult.from_dict(bad_artifact)

        bad_equiv = dict(base, equivalenceCheck=True)
        with self.assertRaises(TypeError):
            CompiledRecipeResult.from_dict(bad_equiv)

        bad_artifact_bytes = dict(base, artifact={"bytes": True, "path": "a", "sha256": "b"})
        with self.assertRaises(TypeError):
            CompiledRecipeResult.from_dict(bad_artifact_bytes)


class CompileRecipeClientTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.fake_bin = Path(self.tmp.name) / "moonwater"
        self.fake_bin.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        self.fake_bin.chmod(0o755)
        self.client = Moonwater(binary=self.fake_bin)

    def test_compile_recipe_path_and_all_optional_flags(self) -> None:
        manifest = _sample_compiled_manifest()
        completed = subprocess.CompletedProcess(
            args=[],
            returncode=0,
            stdout=json.dumps(manifest).encode("utf-8"),
            stderr=b"",
        )
        recipe_path = Path(self.tmp.name) / "recipe.json"
        out_dir = Path(self.tmp.name) / "out"
        target_dir = Path(self.tmp.name) / "target-cache"
        variants = Path(self.tmp.name) / "variants.vcf"
        panel = Path(self.tmp.name) / "panel.bed"

        with mock.patch("moonwater.cli.subprocess.run", return_value=completed) as run_mock:
            res = self.client.compile_recipe(
                recipe_path,
                out_dir,
                target="wasm32-wasip1",
                profile="dev",
                emit_only=True,
                target_dir=target_dir,
                no_offline=True,
                verify_input_ports={"variants": variants, "panel": panel},
                force=True,
            )

        self.assertIsInstance(res, CompiledRecipeResult)
        self.assertEqual(res.to_dict(), manifest)
        cmd = run_mock.call_args.args[0]
        self.assertEqual(
            cmd,
            [
                str(self.fake_bin),
                "compile-recipe",
                str(recipe_path),
                "--out",
                str(out_dir),
                "--target",
                "wasm32-wasip1",
                "--profile",
                "dev",
                "--json",
                "--emit-only",
                "--target-dir",
                str(target_dir),
                "--no-offline",
                "--verify-input-port",
                f"panel={panel}",
                "--verify-input-port",
                f"variants={variants}",
                "--force",
            ],
        )

    def test_compile_recipe_mapping_writes_canonical_tempfile_and_cleans_up(self) -> None:
        manifest = _sample_emit_only_manifest()
        captured: dict[str, Any] = {}

        def _fake_run(cmd: list[str], **_kwargs: Any) -> subprocess.CompletedProcess[bytes]:
            captured["cmd"] = cmd
            tmp_recipe = Path(cmd[2])
            captured["tmp_recipe"] = tmp_recipe
            captured["exists_during_run"] = tmp_recipe.is_file()
            captured["content"] = tmp_recipe.read_text(encoding="utf-8")
            return subprocess.CompletedProcess(
                args=cmd,
                returncode=0,
                stdout=json.dumps(manifest).encode("utf-8"),
                stderr=b"",
            )

        recipe_dict = {
            "scientificValidation": "not-provided",
            "ref": {"version": "1.0.0", "id": "moonwater.demo"},
        }
        verify_in = Path(self.tmp.name) / "reads.fq"
        out_dir = Path(self.tmp.name) / "out_map"

        with mock.patch("moonwater.cli.subprocess.run", side_effect=_fake_run):
            res = self.client.compile_recipe(
                recipe_dict,
                out_dir,
                target="wasm32-unknown-unknown",
                verify_input=verify_in,
            )

        self.assertTrue(captured["exists_during_run"])
        self.assertFalse(captured["tmp_recipe"].exists())
        self.assertEqual(
            captured["content"],
            '{"ref":{"id":"moonwater.demo","version":"1.0.0"},"scientificValidation":"not-provided"}',
        )
        self.assertEqual(
            captured["cmd"],
            [
                str(self.fake_bin),
                "compile-recipe",
                str(captured["tmp_recipe"]),
                "--out",
                str(out_dir),
                "--target",
                "wasm32-unknown-unknown",
                "--profile",
                "release",
                "--json",
                "--verify-input",
                str(verify_in),
            ],
        )
        self.assertTrue(res.emit_only)
        self.assertIsNone(res.artifact)

    def test_top_level_compile_recipe_helper(self) -> None:
        manifest = _sample_emit_only_manifest()
        completed = subprocess.CompletedProcess(
            args=[],
            returncode=0,
            stdout=json.dumps(manifest).encode("utf-8"),
            stderr=b"",
        )
        with (
            mock.patch.dict(os.environ, {"MOONWATER_BIN": str(self.fake_bin)}, clear=False),
            mock.patch("moonwater.cli.subprocess.run", return_value=completed) as run_mock,
        ):
            res = compile_recipe("recipe.json", "out_dir", emit_only=True)
        self.assertIsInstance(res, CompiledRecipeResult)
        self.assertEqual(
            run_mock.call_args.args[0],
            [
                str(self.fake_bin),
                "compile-recipe",
                "recipe.json",
                "--out",
                "out_dir",
                "--target",
                "native",
                "--profile",
                "release",
                "--json",
                "--emit-only",
            ],
        )

    def test_compile_recipe_validation_and_error_handling(self) -> None:
        with mock.patch("moonwater.cli.subprocess.run") as run_mock:
            with self.assertRaises(MoonwaterConfigError) as ctx:
                self.client.compile_recipe(
                    "r.json",
                    "out",
                    verify_input="in.fq",
                    verify_input_ports={"a": "a.fq"},
                )
            self.assertEqual(ctx.exception.exit_code, EXIT_CONFIG)

            with self.assertRaises(MoonwaterConfigError):
                self.client.compile_recipe("r.json", "out", target="arm64")  # type: ignore[arg-type]

            with self.assertRaises(MoonwaterConfigError):
                self.client.compile_recipe("r.json", "out", profile="fast")  # type: ignore[arg-type]

            with self.assertRaises(MoonwaterConfigError):
                self.client.compile_recipe("r.json", "out", verify_input_ports={})

            with self.assertRaises(MoonwaterConfigError):
                self.client.compile_recipe("r.json", "out", verify_input_ports={"": "a.fq"})

            with self.assertRaises(TypeError):
                self.client.compile_recipe(123, "out")  # type: ignore[arg-type]

            with self.assertRaises(TypeError):
                self.client.compile_recipe(
                    "r.json",
                    "out",
                    verify_input_ports={"a": b"bytes-not-allowed"},  # type: ignore[dict-item]
                )

            run_mock.assert_not_called()

        bad_json = subprocess.CompletedProcess(
            args=[],
            returncode=0,
            stdout=b"not-json",
            stderr=b"",
        )
        with mock.patch("moonwater.cli.subprocess.run", return_value=bad_json):
            with self.assertRaises(MoonwaterError) as err_ctx:
                self.client.compile_recipe("r.json", "out")
            self.assertEqual(err_ctx.exception.kind, "invalid_output")

        cli_err = subprocess.CompletedProcess(
            args=[],
            returncode=3,
            stdout=b"",
            stderr=b'{"exitCode":3,"kind":"invalid_config","message":"bad recipe"}',
        )
        with mock.patch("moonwater.cli.subprocess.run", return_value=cli_err):
            with self.assertRaises(MoonwaterConfigError) as cfg_ctx:
                self.client.compile_recipe("r.json", "out")
            self.assertEqual(cfg_ctx.exception.exit_code, EXIT_CONFIG)


class McpCommandTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.fake_bin = Path(self.tmp.name) / "moonwater"
        self.fake_bin.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        self.fake_bin.chmod(0o755)
        self.client = Moonwater(binary=self.fake_bin)

    def test_mcp_command_default_and_options(self) -> None:
        self.assertEqual(self.client.mcp_command(), [str(self.fake_bin), "mcp"])

        root_dir = Path(self.tmp.name) / "workspace"
        self.assertEqual(
            self.client.mcp_command(root=root_dir, read_only=True, max_inline_bytes=65536),
            [
                str(self.fake_bin),
                "mcp",
                "--root",
                str(root_dir),
                "--read-only",
                "--max-inline-bytes",
                "65536",
            ],
        )

        with mock.patch.dict(os.environ, {"MOONWATER_BIN": str(self.fake_bin)}, clear=False):
            self.assertEqual(
                mcp_command(read_only=True, max_inline_bytes=1024),
                [str(self.fake_bin), "mcp", "--read-only", "--max-inline-bytes", "1024"],
            )

    def test_mcp_command_rejects_invalid_max_inline_bytes(self) -> None:
        for bad_bool_or_type in (True, False, "1024", 1.5):
            with self.assertRaises(TypeError):
                self.client.mcp_command(max_inline_bytes=bad_bool_or_type)  # type: ignore[arg-type]

        for bad_val in (0, -1, -4096):
            with self.assertRaises(MoonwaterConfigError) as ctx:
                self.client.mcp_command(max_inline_bytes=bad_val)
            self.assertEqual(ctx.exception.exit_code, EXIT_CONFIG)


def _live_compile_recipe_bin() -> str | None:
    env_bin = os.environ.get("MOONWATER_BIN")
    if not env_bin or not os.path.isfile(env_bin) or not os.access(env_bin, os.X_OK):
        return None
    probe = subprocess.run(
        [env_bin, "compile-recipe", "--help"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    combined = (probe.stdout + probe.stderr).decode("utf-8", errors="replace")
    if "implementation pending" in combined:
        return None
    if probe.returncode != 0 and "compile-recipe" not in combined:
        return None
    return env_bin


@unittest.skipUnless(_live_compile_recipe_bin() is not None, "MOONWATER_BIN without implemented compile-recipe")
class LiveCompileRecipeTests(unittest.TestCase):
    def test_live_emit_only_fastq_qc_bundle(self) -> None:
        live_bin = _live_compile_recipe_bin()
        assert live_bin is not None
        client = Moonwater(binary=live_bin)
        recipe_path = REPO_ROOT / "recipes" / "fastq-qc-bundle.json"
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "compiled"
            res = client.compile_recipe(recipe_path, out_dir, emit_only=True)
            self.assertEqual(res.recipe_id, "moonwater.fastq-qc-bundle")
            self.assertTrue(res.emit_only)
            self.assertIsNone(res.artifact)
            self.assertEqual(res.external_dependencies, 0)
            self.assertEqual(res.scientific_validation, "not-provided")
            self.assertTrue((out_dir / "COMPILED_RECIPE_MANIFEST.json").is_file())


if __name__ == "__main__":
    unittest.main()
