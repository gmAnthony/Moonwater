#!/usr/bin/env python3
"""Unit tests for the v1.5.0 Oncology/BAM Burn-In & Six-Gate Graduation Readiness Audit.

Stdlib `unittest` only (zero third-party Python packages, zero `cargo` calls).
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
AUDIT_SCRIPT = REPO_ROOT / "validation" / "differential" / "run_v150_graduation_audit.py"
DOC_REPORT = REPO_ROOT / "docs" / "v150-graduation-readiness.md"

EXPECTED_TOOLS = (
    "moonwater.allele-concordance@0.1.0",
    "moonwater.bam-chimeric@0.1.0",
    "moonwater.bam-filter@0.1.0",
    "moonwater.bam-redact@0.1.0",
    "moonwater.bam-umi-stats@0.1.0",
    "moonwater.bcf-to-vcf@0.1.0",
    "moonwater.bed-liftover@0.1.0",
    "moonwater.mlp-infer@0.1.0",
    "moonwater.mod-pileup-merge@0.1.0",
    "moonwater.vcf-to-bcf@0.1.0",
)

EXPECTED_RECIPES = (
    "moonwater.nanopore-intraoperative-methylation-step@0.1.0",
    "moonwater.nanopore-methylation-to-mlp-infer@0.1.0",
    "moonwater.rna-chimeric-fusion-candidates@0.1.0",
    "moonwater.somatic-panel-tumor-normal-qc@0.1.0",
)


def _cli_args() -> list[str]:
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin:
        return ["--cli-bin", env_bin]
    return []


class TestV150GraduationAudit(unittest.TestCase):
    def test_deterministic_outputs_and_complete_coverage(self) -> None:
        with tempfile.TemporaryDirectory(prefix="mw-test-grad-") as tmp:
            work = Path(tmp)
            md1 = work / "report1.md"
            md2 = work / "report2.md"
            js1 = work / "report1.json"
            js2 = work / "report2.json"

            p1 = subprocess.run(
                [sys.executable, str(AUDIT_SCRIPT), *_cli_args(), "--quick", "--json", str(js1), "--report-md", str(md1)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            self.assertEqual(p1.returncode, 0, p1.stderr.decode("utf-8", errors="replace"))

            p2 = subprocess.run(
                [sys.executable, str(AUDIT_SCRIPT), *_cli_args(), "--quick", "--json", str(js2), "--report-md", str(md2)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            self.assertEqual(p2.returncode, 0, p2.stderr.decode("utf-8", errors="replace"))

            md1_text = md1.read_text(encoding="utf-8")
            md2_text = md2.read_text(encoding="utf-8")
            js1_text = js1.read_text(encoding="utf-8")
            js2_text = js2.read_text(encoding="utf-8")

            # Byte-identical deterministic outputs across repeated runs
            self.assertEqual(md1_text, md2_text)
            self.assertEqual(js1_text, js2_text)

            # No local home paths or temp directory paths leaked into report
            self.assertNotIn("/home/", md1_text)
            self.assertNotIn("/tmp/", md1_text)
            self.assertNotIn("/home/", js1_text)
            self.assertNotIn("/tmp/", js1_text)

            # All 10 experimental tools and all 4 experimental recipes present
            for tool in EXPECTED_TOOLS:
                self.assertIn(tool, md1_text)
            for recipe in EXPECTED_RECIPES:
                self.assertIn(recipe, md1_text)

            # Scientific honesty & Constitution Article 12 Gate 6 status
            self.assertIn('scientificValidation: "not-provided"', md1_text)
            self.assertIn("AWAITING_MAINTAINER_APPROVAL", md1_text)

            data = json.loads(js1_text)
            self.assertEqual(data["scientificValidation"], "not-provided")
            self.assertEqual(data["overallStatus"], "AWAITING_MAINTAINER_APPROVAL")
            self.assertEqual(data["gates"][5]["gate"], 6)
            self.assertEqual(data["gates"][5]["status"], "AWAITING_MAINTAINER_APPROVAL")
            self.assertEqual(data["gates"][1]["status"], "PASS")
            self.assertEqual(data["gates"][2]["status"], "PASS")
            self.assertEqual(data["gates"][4]["status"], "PASS_SYNTHETIC_ONLY")
            self.assertEqual(len(data["experimentalTools"]), 10)
            self.assertEqual(len(data["experimentalRecipes"]), 4)

    def test_checked_in_report_matches_full_audit(self) -> None:
        self.assertTrue(DOC_REPORT.is_file(), f"Missing generated report: {DOC_REPORT}")
        with tempfile.TemporaryDirectory(prefix="mw-test-grad-full-") as tmp:
            md_full = Path(tmp) / "full.md"
            proc = subprocess.run(
                [sys.executable, str(AUDIT_SCRIPT), *_cli_args(), "--report-md", str(md_full)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr.decode("utf-8", errors="replace"))
            self.assertEqual(
                DOC_REPORT.read_text(encoding="utf-8"),
                md_full.read_text(encoding="utf-8"),
                "docs/v150-graduation-readiness.md drifted from run_v150_graduation_audit.py output",
            )


if __name__ == "__main__":
    unittest.main()
