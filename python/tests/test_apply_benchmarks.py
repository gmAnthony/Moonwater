"""Unit tests for scripts/apply-benchmarks.py (zero-dependency stdlib unittest)."""

from __future__ import annotations

import copy
import importlib.util
import io
import json
import shutil
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT_PATH = REPO_ROOT / "scripts" / "apply-benchmarks.py"
CRATES_DIR = REPO_ROOT / "crates"

ALL_TWELVE_TOOLS: tuple[str, ...] = (
    "moonwater.allele-concordance",
    "moonwater.bam-allele-counts",
    "moonwater.bam-bin-counts",
    "moonwater.bam-cat",
    "moonwater.bam-chimeric",
    "moonwater.bam-depth",
    "moonwater.bam-filter",
    "moonwater.bam-index",
    "moonwater.bam-longread-qc",
    "moonwater.bam-merge",
    "moonwater.bam-mod-pileup",
    "moonwater.bam-redact",
    "moonwater.bam-sort",
    "moonwater.bam-stats",
    "moonwater.bam-time-slice",
    "moonwater.bam-umi-stats",
    "moonwater.bcf-to-vcf",
    "moonwater.bed-complement",
    "moonwater.bed-intersect",
    "moonwater.bed-liftover",
    "moonwater.bed-map",
    "moonwater.bed-merge",
    "moonwater.bed-nuc",
    "moonwater.bed-sample",
    "moonwater.bed-slop",
    "moonwater.bed-stats",
    "moonwater.bed-subtract",
    "moonwater.bed-windows",
    "moonwater.bgzf-compress",
    "moonwater.chrom-rename",
    "moonwater.fasta-index",
    "moonwater.fastq-pair-check",
    "moonwater.gff-stats",
    "moonwater.gff-to-bed",
    "moonwater.gzip-decompress",
    "moonwater.linear-infer",
    "moonwater.mlp-infer",
    "moonwater.mod-pileup-merge",
    "moonwater.mod-pileup-to-features",
    "moonwater.redact",
    "moonwater.seq-detect",
    "moonwater.seq-filter",
    "moonwater.seq-kmer",
    "moonwater.seq-qual",
    "moonwater.seq-revcomp",
    "moonwater.seq-stats",
    "moonwater.seq-trim",
    "moonwater.tabix-index",
    "moonwater.tree-infer",
    "moonwater.vcf-bed-intersect",
    "moonwater.vcf-concat",
    "moonwater.vcf-concordance",
    "moonwater.vcf-filter",
    "moonwater.vcf-normalize",
    "moonwater.vcf-phase-stats",
    "moonwater.vcf-query",
    "moonwater.vcf-stats",
    "moonwater.vcf-to-bcf",
)


def _load_module() -> Any:
    spec = importlib.util.spec_from_file_location("apply_benchmarks", SCRIPT_PATH)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


apply_benchmarks = _load_module()


def _make_entry(tool_id: str, target: str = "native") -> dict[str, Any]:
    short = tool_id.removeprefix("moonwater.")
    peak_kind = "rss" if target == "native" else "wasm-linear-memory"
    metrics: dict[str, Any] = {
        "target": target,
        "case": "synthetic workload",
        "inputBytes": 1_000_000,
        "inputRecords": 10_000,
        "medianNanoseconds": 12_345_000,
        "iqrNanoseconds": 456_000,
        "peakMemoryBytes": 8_388_608,
        "peakMemoryKind": peak_kind,
        "artifactBytes": 350_000,
        "runs": 7,
    }
    if tool_id != "moonwater.seq-detect":
        metrics["throughputBytesPerSecond"] = 81_004_455

    return {
        "id": f"bench-{short}-{target}-synthetic",
        "workload": f"{short} synthetic workload (preset=standard)",
        "inputSize": "1.00 MB (10,000 records)",
        "machine": "Apple M1 (8 logical CPUs, 16.0 GiB RAM), Darwin 25.6.0 (arm64)",
        "threads": "1 (single-threaded)" if target == "native" else "1 (single-threaded Node V8 WebAssembly)",
        "buildSettings": "cargo build --release (opt-level=z); rustc 1.97.0",
        "method": "CLI wall-clock via Python time.perf_counter_ns + os.wait4 ru_maxrss",
        "repetitions": "1 warmup + 7 timed runs",
        "variability": "median 12.35 ms, IQR 0.46 ms",
        "result": "12.35 ms median (81.0 MB/s)",
        "peakMemory": "8.0 MiB median RSS",
        "artifactSize": "341.8 KiB native binary",
        "status": "measured",
        "note": "Recorded at git deadbeef1234 on 2026-12-09T00:00:00Z.",
        "metrics": metrics,
    }


def _make_full_report(tool_ids: tuple[str, ...] = ALL_TWELVE_TOOLS) -> dict[str, Any]:
    return {
        "schemaVersion": "1",
        "preset": "standard",
        "catalogBenchmarks": {
            tid: [_make_entry(tid, "native"), _make_entry(tid, "wasm")]
            for tid in tool_ids
        },
    }


def _copy_manifests_to_tmp(tmp_crates: Path) -> None:
    for manifest_path in sorted(CRATES_DIR.glob("*/moonwater-tool.json")):
        dst = tmp_crates / manifest_path.parent.name / manifest_path.name
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(manifest_path, dst)


def _run_cli(*args: str) -> tuple[int, str, str]:
    out_buf = io.StringIO()
    err_buf = io.StringIO()
    with redirect_stdout(out_buf), redirect_stderr(err_buf):
        rc = apply_benchmarks.main(list(args))
    return rc, out_buf.getvalue(), err_buf.getvalue()


class ApplyBenchmarksTests(unittest.TestCase):
    def test_dry_run_validates_without_modifying_any_manifests(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            tmp_crates = tmp_dir / "crates"
            _copy_manifests_to_tmp(tmp_crates)
            before = {
                p.relative_to(tmp_crates): p.read_text(encoding="utf-8")
                for p in tmp_crates.glob("*/moonwater-tool.json")
            }

            report_path = tmp_dir / "bench.json"
            report_path.write_text(json.dumps(_make_full_report(), indent=2), encoding="utf-8")

            rc, stdout, stderr = _run_cli(
                "--dry-run",
                "--require-all",
                "--crates-dir",
                str(tmp_crates),
                str(report_path),
            )
            self.assertEqual(rc, 0, msg=stderr)
            self.assertIn("Dry run complete; no files were modified.", stdout)
            self.assertIn("Validated 116 measured benchmark entries across 58 tool(s).", stdout)

            after = {
                p.relative_to(tmp_crates): p.read_text(encoding="utf-8")
                for p in tmp_crates.glob("*/moonwater-tool.json")
            }
            self.assertEqual(before, after)

    def test_apply_updates_all_32_manifests_atomically_and_check_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            tmp_crates = tmp_dir / "crates"
            _copy_manifests_to_tmp(tmp_crates)

            report = _make_full_report()
            report_path = tmp_dir / "bench.json"
            report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")

            # Before apply, --check fails because manifests differ from the synthetic report.
            rc_before, _, err_before = _run_cli(
                "--check",
                "--require-all",
                "--crates-dir",
                str(tmp_crates),
                str(report_path),
            )
            self.assertEqual(rc_before, 1)
            self.assertIn("Out of date", err_before)

            # Apply all 58 manifests atomically.
            rc_apply, out_apply, err_apply = _run_cli(
                "--require-all",
                "--crates-dir",
                str(tmp_crates),
                str(report_path),
            )
            self.assertEqual(rc_apply, 0, msg=err_apply)
            self.assertIn("node scripts/seal-catalog.mjs", out_apply)

            # Verify every manifest was updated with indent=2 + trailing newline and no stray .tmp files.
            manifests = sorted(tmp_crates.glob("*/moonwater-tool.json"))
            self.assertEqual(len(manifests), 58)
            for manifest_path in manifests:
                raw_text = manifest_path.read_text(encoding="utf-8")
                self.assertTrue(raw_text.endswith("\n"))
                parsed = json.loads(raw_text)
                tool_id = parsed["tool"]["ref"]["id"]
                self.assertEqual(parsed["benchmarks"], report["catalogBenchmarks"][tool_id])
                self.assertEqual(raw_text, json.dumps(parsed, indent=2) + "\n")
                self.assertEqual(list(manifest_path.parent.glob("*.tmp")), [])

            # After apply, --check succeeds cleanly.
            rc_after, out_after, err_after = _run_cli(
                "--check",
                "--require-all",
                "--crates-dir",
                str(tmp_crates),
                str(report_path),
            )
            self.assertEqual(rc_after, 0, msg=err_after)
            self.assertIn("OK: all 58 matching manifest(s) already match the report.", out_after)

    def test_tools_filter_updates_only_selected_manifests(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            tmp_crates = tmp_dir / "crates"
            _copy_manifests_to_tmp(tmp_crates)
            original_seq_stats = (tmp_crates / "seq-stats" / "moonwater-tool.json").read_text(
                encoding="utf-8"
            )

            report = _make_full_report()
            report_path = tmp_dir / "bench.json"
            report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")

            rc, stdout, stderr = _run_cli(
                "--tools",
                "seq-kmer,moonwater.vcf-filter",
                "--crates-dir",
                str(tmp_crates),
                str(report_path),
            )
            self.assertEqual(rc, 0, msg=stderr)
            self.assertIn("across 2 tool(s).", stdout)

            self.assertEqual(
                json.loads((tmp_crates / "seq-kmer" / "moonwater-tool.json").read_text(encoding="utf-8"))[
                    "benchmarks"
                ],
                report["catalogBenchmarks"]["moonwater.seq-kmer"],
            )
            self.assertEqual(
                json.loads((tmp_crates / "vcf-filter" / "moonwater-tool.json").read_text(encoding="utf-8"))[
                    "benchmarks"
                ],
                report["catalogBenchmarks"]["moonwater.vcf-filter"],
            )
            # Unselected manifest untouched.
            self.assertEqual(
                (tmp_crates / "seq-stats" / "moonwater-tool.json").read_text(encoding="utf-8"),
                original_seq_stats,
            )

    def test_validation_rejects_missing_fields_floats_bools_and_bad_status(self) -> None:
        base_entry = _make_entry("moonwater.seq-kmer", "native")

        invalid_cases: list[tuple[str, dict[str, Any]]] = []

        # Missing required top-level string fields
        for field in (
            "id",
            "workload",
            "inputSize",
            "machine",
            "threads",
            "buildSettings",
            "method",
            "repetitions",
            "variability",
            "result",
            "peakMemory",
            "artifactSize",
            "status",
            "metrics",
        ):
            e = copy.deepcopy(base_entry)
            del e[field]
            invalid_cases.append((f"missing-{field}", e))

        # Non-"measured" status
        e_status = copy.deepcopy(base_entry)
        e_status["status"] = "illustrative"
        invalid_cases.append(("status-illustrative", e_status))

        # Float in metrics integer fields
        e_float_ns = copy.deepcopy(base_entry)
        e_float_ns["metrics"]["medianNanoseconds"] = 12345.5
        invalid_cases.append(("float-medianNanoseconds", e_float_ns))

        e_float_tp = copy.deepcopy(base_entry)
        e_float_tp["metrics"]["throughputBytesPerSecond"] = 1000.0
        invalid_cases.append(("float-throughput", e_float_tp))

        # Bool masquerading as int
        e_bool = copy.deepcopy(base_entry)
        e_bool["metrics"]["runs"] = True
        invalid_cases.append(("bool-runs", e_bool))

        # Zero runs / negative int
        e_zero_runs = copy.deepcopy(base_entry)
        e_zero_runs["metrics"]["runs"] = 0
        invalid_cases.append(("zero-runs", e_zero_runs))

        e_neg = copy.deepcopy(base_entry)
        e_neg["metrics"]["peakMemoryBytes"] = -1
        invalid_cases.append(("negative-peakMemoryBytes", e_neg))

        # Invalid target / peakMemoryKind
        e_target = copy.deepcopy(base_entry)
        e_target["metrics"]["target"] = "wasi"
        invalid_cases.append(("bad-target", e_target))

        e_peak = copy.deepcopy(base_entry)
        e_peak["metrics"]["peakMemoryKind"] = "heap"
        invalid_cases.append(("bad-peakMemoryKind", e_peak))

        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            tmp_crates = tmp_dir / "crates"
            _copy_manifests_to_tmp(tmp_crates)

            for label, bad_entry in invalid_cases:
                with self.subTest(case=label):
                    bad_report = {
                        "schemaVersion": "1",
                        "catalogBenchmarks": {"moonwater.seq-kmer": [bad_entry]},
                    }
                    rpath = tmp_dir / f"{label}.json"
                    rpath.write_text(json.dumps(bad_report), encoding="utf-8")
                    rc, _, stderr = _run_cli(
                        "--dry-run",
                        "--crates-dir",
                        str(tmp_crates),
                        str(rpath),
                    )
                    self.assertEqual(rc, 1, msg=f"expected failure for {label}")
                    self.assertIn("ERROR:", stderr)

            # Duplicate benchmark ID across two tools
            dup_report = {
                "schemaVersion": "1",
                "catalogBenchmarks": {
                    "moonwater.seq-kmer": [copy.deepcopy(base_entry)],
                    "moonwater.seq-revcomp": [copy.deepcopy(base_entry)],
                },
            }
            dup_path = tmp_dir / "dup.json"
            dup_path.write_text(json.dumps(dup_report), encoding="utf-8")
            rc_dup, _, err_dup = _run_cli(
                "--dry-run",
                "--crates-dir",
                str(tmp_crates),
                str(dup_path),
            )
            self.assertEqual(rc_dup, 1)
            self.assertIn("duplicate benchmark id", err_dup)

            # --require-all fails on partial report
            partial_report = _make_full_report(("moonwater.seq-kmer",))
            partial_path = tmp_dir / "partial.json"
            partial_path.write_text(json.dumps(partial_report), encoding="utf-8")
            rc_part, _, err_part = _run_cli(
                "--dry-run",
                "--require-all",
                "--crates-dir",
                str(tmp_crates),
                str(partial_path),
            )
            self.assertEqual(rc_part, 1)
            self.assertIn("--require-all failed", err_part)

    def test_every_tool_manifest_matches_catalog_tool_prefixes(self) -> None:
        run_bench_path = REPO_ROOT / "benchmarks" / "run_benchmarks.py"
        spec = importlib.util.spec_from_file_location("run_benchmarks_mod", run_bench_path)
        assert spec is not None and spec.loader is not None
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        prefixes = mod.CATALOG_TOOL_PREFIXES
        missing: list[str] = []
        for manifest_path in sorted(CRATES_DIR.glob("*/moonwater-tool.json")):
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            tid = manifest["tool"]["ref"]["id"]
            if not tid.startswith(prefixes):
                missing.append(tid)
        self.assertEqual(
            missing,
            [],
            msg=f"Tool manifests missing from benchmarks/run_benchmarks.py CATALOG_TOOL_PREFIXES: {missing}",
        )


if __name__ == "__main__":
    unittest.main()
