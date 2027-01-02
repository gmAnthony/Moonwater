#!/usr/bin/env python3
"""Unit tests for the AMP/CAP/ISO 20397-2 Laboratory IQ/OQ Markdown report generator."""

from __future__ import annotations

import pathlib
import sys
import unittest

TIER2B_DIR = pathlib.Path(__file__).resolve().parent
if str(TIER2B_DIR) not in sys.path:
    sys.path.insert(0, str(TIER2B_DIR))

import run_conformance as rc  # noqa: E402


def make_fixture(
    *,
    tool_count: int = 42,
    streaming_count: int = 32,
    recipe_count: int = 16,
    fail_recipe: bool = False,
    omit_per_recipe: bool = False,
) -> tuple[dict, dict, dict, dict]:
    tools = []
    per_tool_counts = {}
    wasm_info = {}
    for idx in range(tool_count):
        tid = f"moonwater.tool-{idx:02d}"
        is_exp = idx == tool_count - 1
        tools.append(
            {
                "ref": {"id": tid, "version": "0.1.0" if is_exp else "1.0.0"},
                "maturity": "experimental" if is_exp else "released",
            }
        )
        per_tool_counts[tid] = {"checked": 2, "passed": 2}
        wasm_info[tid] = {
            "abiVersion": 1,
            "supportsStreaming": idx < streaming_count,
            "importCount": 0,
            "bytes": 1024,
            "sha256": f"{idx:064x}",
        }

    per_recipe = []
    for idx in range(recipe_count):
        is_failed = fail_recipe and idx == recipe_count - 1
        per_recipe.append(
            {
                "id": f"moonwater.recipe-{idx:02d}",
                "version": "1.0.0",
                "steps": (idx % 4) + 2,
                "receiptVerified": not is_failed,
                "status": "fail" if is_failed else "pass",
            }
        )

    curated_section: dict = {
        "status": "fail" if fail_recipe else "pass",
        "recipeCount": recipe_count,
        "passed": recipe_count - (1 if fail_recipe else 0),
        "failed": 1 if fail_recipe else 0,
        "failures": ["recipe-last.json: verify-receipt failed"] if fail_recipe else [],
    }
    if not omit_per_recipe:
        curated_section["perRecipe"] = per_recipe

    report = {
        "schemaVersion": "1",
        "tier": "2b-component-conformance",
        "scientificValidation": "not-provided",
        "mode": "quick",
        "toolCount": tool_count,
        "streamingToolCount": streaming_count,
        "recipeCount": recipe_count,
        "passed": not fail_recipe,
        "sections": {
            "dependencyGate": {
                "status": "pass",
                "passed": 1,
                "failed": 0,
                "detail": "zero external core dependencies",
                "failures": [],
            },
            "sealedTools": {
                "status": "pass",
                "toolCount": tool_count,
                "toolsCovered": tool_count,
                "examplesChecked": tool_count * 2,
                "passed": tool_count * 2,
                "failed": 0,
                "failures": [],
            },
            "curatedRecipes": curated_section,
            "wasmSdkAndStreaming": {
                "status": "pass",
                "testFiles": ["sdk.test.mjs", "streaming_invariance.test.mjs"],
                "passed": 25,
                "failed": 0,
                "failures": [],
            },
            "wasiWorkspace": {
                "status": "skipped",
                "passed": 0,
                "failed": 0,
                "failures": [],
            },
        },
    }
    snapshot = {"snapshotId": "v1.2.0-test", "tools": tools}
    return report, snapshot, per_tool_counts, wasm_info


class TestIqOqReport(unittest.TestCase):
    def render(self, **kwargs) -> str:
        report, snapshot, per_tool_counts, wasm_info = make_fixture(**kwargs)
        return rc.render_iq_oq_markdown(
            report=report,
            snapshot=snapshot,
            cli_bin=pathlib.Path("/usr/local/bin/moonwater"),
            cli_version="1.7.0",
            cli_sha256="a" * 64,
            snapshot_sha256="b" * 64,
            documents_sha256="c" * 64,
            per_tool_counts=per_tool_counts,
            wasm_info=wasm_info,
        )

    def test_docstring_has_no_stale_counts(self) -> None:
        doc = rc.__doc__ or ""
        self.assertNotIn("33 sealed", doc)
        self.assertNotIn("13 curated", doc)
        self.assertNotIn("18-tool", doc)
        self.assertNotIn("33-WASM", doc)
        self.assertNotIn("42 tools", doc)
        self.assertNotIn("16 recipes", doc)
        self.assertNotIn("52 tools", doc)
        self.assertNotIn("17 recipes", doc)
        self.assertNotIn("55 tools", doc)
        self.assertIn("58 tools", doc)
        self.assertIn("19 recipes", doc)
        self.assertIn("48", doc)

    def test_42_tool_structure_and_traceability_matrix(self) -> None:
        md = self.render(tool_count=42, streaming_count=32, recipe_count=16)

        for heading in (
            "# Project Moonwater — Laboratory Installation & Operational Qualification (IQ/OQ) Verification Report",
            "## 1. Execution Envelope (Constitution Article 4)",
            "## 2. Tier 2b Verification Summary",
            "## 3. AMP / CAP NGS Dry-Bench / ISO 20397-2 Qualification Traceability Matrix",
            "## 4. Tool-by-Tool Verification Matrix",
            "## 5. Curated Recipe Verification Matrix",
            "## 6. Honest Scope & Regulatory Boundary Notice",
            "## 7. Quality Assurance & Laboratory Director Sign-Off",
        ):
            self.assertIn(heading, md)

        # IQ / OQ / PQ controls
        self.assertIn("Installation Qualification (IQ)", md)
        self.assertIn("Operational Qualification (OQ)", md)
        self.assertIn("Performance Qualification (PQ — Laboratory-Owned Tier 3)", md)
        self.assertIn("`aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa`", md)
        self.assertIn("`bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb`", md)
        self.assertIn("`cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc`", md)
        self.assertIn("Constitution Article 10", md)
        self.assertIn("`42/42` zero-host-import WASMs", md)
        self.assertIn("`32/32` streaming tools", md)
        self.assertIn("`16/16` curated recipes verified", md)
        self.assertIn("ADR-0008", md)
        self.assertIn("GIAB", md)
        self.assertIn("Laboratory Director", md)

        # Regulatory honesty notice
        self.assertIn('scientificValidation: "not-provided"', md)
        self.assertIn("**Not Provided by Moonwater**", md)
        self.assertIn("moonwater.tool-41@0.1.0", md)

        # Dynamic matrix rows present
        self.assertIn("| 42 | `moonwater.tool-41` | `0.1.0` | `experimental` | `2/2` |", md)
        self.assertIn("| 16 | `moonwater.recipe-15` | `1.0.0` | `5` | **Verified** | **PASS** |", md)
        self.assertNotIn("### Recorded Failures", md)

    def test_counts_are_dynamic(self) -> None:
        md = self.render(tool_count=3, streaming_count=1, recipe_count=2)
        self.assertIn("`3/3` tools covered; `6/6` passing golden examples", md)
        self.assertIn("`2/2` curated recipes verified", md)
        self.assertIn("`1/1` streaming tools", md)
        self.assertIn("`3/3` zero-host-import WASMs", md)
        self.assertIn("across all 3 tools and 2 curated recipes", md)
        self.assertNotIn("`42/42`", md)
        self.assertNotIn("`16/16`", md)

    def test_failure_and_recipe_matrix_status(self) -> None:
        md = self.render(tool_count=4, streaming_count=2, recipe_count=3, fail_recipe=True)
        self.assertIn("> **Qualification Outcome:** **`FAIL`**", md)
        self.assertIn("### Recorded Failures", md)
        self.assertIn("- `[curatedRecipes]` recipe-last.json: verify-receipt failed", md)
        self.assertIn("| 3 | `moonwater.recipe-02` | `1.0.0` | `4` | **No** | **FAIL** |", md)

    def test_empty_per_recipe_fallback(self) -> None:
        md = self.render(tool_count=2, streaming_count=1, recipe_count=2, omit_per_recipe=True)
        self.assertIn("_no per-recipe details recorded_", md)


if __name__ == "__main__":
    unittest.main()
