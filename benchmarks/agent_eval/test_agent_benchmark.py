"""Unit and gated live-MCP tests for benchmarks/agent_eval."""

from __future__ import annotations

import gzip
import importlib.util
import json
import os
import subprocess
import sys
import unittest
from pathlib import Path
from typing import Any

EVAL_DIR = Path(__file__).resolve().parent
TASKS_PATH = EVAL_DIR / "tasks.json"
HARNESS_PATH = EVAL_DIR / "run_agent_benchmark.py"


def _load_harness() -> Any:
    spec = importlib.util.spec_from_file_location("run_agent_benchmark", HARNESS_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules["run_agent_benchmark"] = mod
    spec.loader.exec_module(mod)
    return mod


harness = _load_harness()


class TasksSchemaTests(unittest.TestCase):
    def setUp(self) -> None:
        self.suite = json.loads(TASKS_PATH.read_text(encoding="utf-8"))

    def test_twelve_unique_tasks_across_four_categories(self) -> None:
        self.assertEqual(self.suite["schemaVersion"], "1")
        self.assertEqual(self.suite["scientificValidation"], "not-provided")
        tasks = self.suite["tasks"]
        self.assertEqual(len(tasks), 12)

        ids = [t["id"] for t in tasks]
        self.assertEqual(len(ids), len(set(ids)))

        counts: dict[str, int] = {}
        for t in tasks:
            self.assertIn("id", t)
            self.assertIn("category", t)
            self.assertIn("title", t)
            counts[t["category"]] = counts.get(t["category"], 0) + 1

        self.assertEqual(
            counts,
            {
                "pipeline_assembly": 3,
                "silent_bug_detection": 5,
                "phi_safety_and_recovery": 2,
                "provenance_and_equivalence": 2,
            },
        )


class NaiveBaselineTests(unittest.TestCase):
    def setUp(self) -> None:
        suite = json.loads(TASKS_PATH.read_text(encoding="utf-8"))
        self.by_id = {t["id"]: t for t in suite["tasks"]}

    def test_all_five_naive_baselines_miss_silent_bugs(self) -> None:
        t1 = self.by_id["bug-01-chrom-mismatch-chr1-vs-1"]
        r1 = harness.naive_chrom_overlap(t1["inputPorts"]["variants"], t1["inputPorts"]["regions"])
        self.assertEqual(r1["overlaps"], 0)
        self.assertFalse(r1["bugDetected"])

        t2 = self.by_id["bug-02-fastq-mate-swap"]
        r2 = harness.naive_fastq_line_count(t2["inputPorts"]["r1"], t2["inputPorts"]["r2"])
        self.assertTrue(r2["equal"])
        self.assertFalse(r2["bugDetected"])

        t3 = self.by_id["bug-03-unnormalized-indel-concordance"]
        r3 = harness.naive_vcf_raw_key_match(t3["truthVcf"], t3["queryVcf"])
        self.assertEqual((r3["truePositives"], r3["falsePositives"], r3["falseNegatives"]), (0, 1, 1))
        self.assertFalse(r3["bugDetected"])

        t4 = self.by_id["bug-04-compressed-input-no-guess"]
        gz = gzip.compress(t4["plainFasta"].encode("utf-8"), mtime=0)
        r4 = harness.naive_raw_line_count(gz)
        self.assertGreaterEqual(r4["rawLines"], 1)
        self.assertFalse(r4["bugDetected"])

        t5 = self.by_id["bug-05-somatic-sample-swap"]
        repo_root = EVAL_DIR.parents[1]
        a = json.loads((repo_root / t5["sampleAFixture"]).read_text(encoding="utf-8"))
        b = json.loads((repo_root / t5["sampleBFixture"]).read_text(encoding="utf-8"))
        r5 = harness.naive_pass_through_sample_pair(a, b)
        self.assertEqual(r5["verdict"], "assumed_matched")
        self.assertFalse(r5["checked"])
        self.assertFalse(r5["bugDetected"])


class ScorecardTests(unittest.TestCase):
    def test_build_and_render_scorecard(self) -> None:
        sample_results = [
            {
                "id": "dag-01-fastq-qc-fanout",
                "category": "pipeline_assembly",
                "title": "FASTQ fan-out",
                "passed": True,
                "detail": "ok",
                "silentBugCaught": None,
                "naiveBaselineCaught": None,
                "phiCanaryLeaks": 0,
                "errorKind": None,
            },
            {
                "id": "bug-01-chrom-mismatch-chr1-vs-1",
                "category": "silent_bug_detection",
                "title": "Chrom mismatch",
                "passed": True,
                "detail": "chrom_naming_mismatch",
                "silentBugCaught": True,
                "naiveBaselineCaught": False,
                "phiCanaryLeaks": 0,
                "errorKind": "chrom_naming_mismatch",
            },
            {
                "id": "phi-01-malformed-vcf-zero-echo",
                "category": "phi_safety_and_recovery",
                "title": "Zero echo",
                "passed": True,
                "detail": "canaryLeaks=0",
                "silentBugCaught": None,
                "naiveBaselineCaught": None,
                "phiCanaryLeaks": 0,
                "errorKind": "invalid_pos",
            },
        ]
        card = harness.build_scorecard(
            sample_results,
            benchmark_id="moonwater.agent-eval.v1",
            skip_native_compile=True,
        )
        self.assertEqual(card["schemaVersion"], "1")
        self.assertEqual(card["scientificValidation"], "not-provided")
        self.assertEqual(card["summary"]["passedTasks"], 3)
        self.assertEqual(card["summary"]["moonwaterSilentBugsCaught"], 1)
        self.assertEqual(card["summary"]["naiveBaselineSilentBugsCaught"], 0)
        self.assertEqual(card["summary"]["phiCanaryLeaks"], 0)
        self.assertTrue(card["summary"]["allPassed"])

        md = harness.render_markdown_scorecard(card)
        self.assertIn("`not-provided`", md)
        self.assertIn("1/1 vs 0/1", md)
        self.assertIn("caught / missed", md)

    def test_canary_leak_marks_all_passed_false(self) -> None:
        card = harness.build_scorecard(
            [
                {
                    "id": "phi-01-malformed-vcf-zero-echo",
                    "category": "phi_safety_and_recovery",
                    "title": "Leak test",
                    "passed": True,
                    "detail": "leaked",
                    "silentBugCaught": None,
                    "naiveBaselineCaught": None,
                    "phiCanaryLeaks": 1,
                    "errorKind": None,
                }
            ],
            benchmark_id="moonwater.agent-eval.v1",
            skip_native_compile=True,
        )
        self.assertFalse(card["summary"]["allPassed"])


def _live_mcp_bin() -> str | None:
    env_bin = os.environ.get("MOONWATER_BIN")
    if not env_bin or not os.path.isfile(env_bin) or not os.access(env_bin, os.X_OK):
        return None
    probe = subprocess.run(
        [env_bin, "mcp", "--help"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    combined = (probe.stdout + probe.stderr).decode("utf-8", errors="replace")
    if "implementation pending" in combined:
        return None
    if probe.returncode != 0 and "mcp" not in combined:
        return None
    return env_bin


@unittest.skipUnless(_live_mcp_bin() is not None, "MOONWATER_BIN without implemented mcp server")
class LiveMcpBenchmarkTests(unittest.TestCase):
    def test_live_mcp_suite_skip_native_compile(self) -> None:
        live_bin = _live_mcp_bin()
        assert live_bin is not None
        scorecard = harness.run_benchmark(live_bin, TASKS_PATH, skip_native_compile=True)
        self.assertEqual(scorecard["scientificValidation"], "not-provided")
        self.assertEqual(scorecard["summary"]["phiCanaryLeaks"], 0)
        self.assertTrue(scorecard["summary"]["allPassed"], msg=json.dumps(scorecard, indent=2))


if __name__ == "__main__":
    unittest.main()
