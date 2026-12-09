#!/usr/bin/env python3
"""Validate and atomically apply Moonwater benchmark reports to tool manifests.

Zero-dependency (Python 3.10+ stdlib only) same-machine manifest updater for
``crates/*/moonwater-tool.json`` manifests.

Usage:
  # 1. Measure all 11 tools on one quiet machine (e.g., Apple M1)
  python3 benchmarks/run_benchmarks.py --preset standard --out benchmarks/results/local-standard.json

  # 2. Preview validation without writing files
  python3 scripts/apply-benchmarks.py --dry-run benchmarks/results/local-standard.json

  # 3. Atomically update all matching crates/*/moonwater-tool.json manifests
  python3 scripts/apply-benchmarks.py --require-all benchmarks/results/local-standard.json

  # 4. Seal the catalog locally (or push a branch for CI's `Seal catalog` workflow)
  node scripts/seal-catalog.mjs
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import tempfile
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_CRATES_DIR = REPO_ROOT / "crates"

REQUIRED_STRING_FIELDS: tuple[str, ...] = (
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
)

REQUIRED_METRIC_INT_FIELDS: tuple[str, ...] = (
    "inputBytes",
    "inputRecords",
    "medianNanoseconds",
    "iqrNanoseconds",
    "peakMemoryBytes",
    "artifactBytes",
    "runs",
)

OPTIONAL_METRIC_INT_FIELDS: tuple[str, ...] = ("throughputBytesPerSecond",)
VALID_TARGETS: frozenset[str] = frozenset({"native", "wasm"})
VALID_PEAK_KINDS: frozenset[str] = frozenset({"rss", "wasm-linear-memory"})


class BenchmarkValidationError(ValueError):
    """Raised when a benchmark report or entry violates catalog manifest schema rules."""


def _is_exact_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _assert_no_floats(value: Any, path: str) -> None:
    """Recursively reject floating-point numbers (CLI manifest parser is exact-integer)."""
    if isinstance(value, float):
        raise BenchmarkValidationError(
            f"{path}: floating-point values are forbidden in catalog manifests (got {value!r})"
        )
    if isinstance(value, dict):
        for k, v in value.items():
            _assert_no_floats(v, f"{path}.{k}")
    elif isinstance(value, list):
        for idx, item in enumerate(value):
            _assert_no_floats(item, f"{path}[{idx}]")


def validate_benchmark_entry(entry: Any, *, tool_id: str, index: int) -> None:
    """Validate one catalog `Benchmark` entry strictly against Moonwater manifest rules."""
    prefix = f"catalogBenchmarks[{tool_id!r}][{index}]"
    if not isinstance(entry, dict):
        raise BenchmarkValidationError(f"{prefix}: expected JSON object, got {type(entry).__name__}")

    _assert_no_floats(entry, prefix)

    for field in REQUIRED_STRING_FIELDS:
        if field not in entry:
            raise BenchmarkValidationError(f"{prefix}: missing required field {field!r}")
        val = entry[field]
        if not isinstance(val, str) or not val.strip():
            raise BenchmarkValidationError(
                f"{prefix}.{field}: expected non-empty string, got {val!r}"
            )

    if entry["status"] != "measured":
        raise BenchmarkValidationError(
            f"{prefix}.status: expected 'measured', got {entry['status']!r}"
        )

    if "note" in entry and (not isinstance(entry["note"], str) or not entry["note"].strip()):
        raise BenchmarkValidationError(f"{prefix}.note: expected non-empty string when present")

    if "metrics" not in entry:
        raise BenchmarkValidationError(f"{prefix}: missing required field 'metrics'")
    metrics = entry["metrics"]
    if not isinstance(metrics, dict):
        raise BenchmarkValidationError(
            f"{prefix}.metrics: expected JSON object, got {type(metrics).__name__}"
        )

    target = metrics.get("target")
    if target not in VALID_TARGETS:
        raise BenchmarkValidationError(
            f"{prefix}.metrics.target: expected one of {sorted(VALID_TARGETS)}, got {target!r}"
        )

    case = metrics.get("case")
    if not isinstance(case, str) or not case.strip():
        raise BenchmarkValidationError(
            f"{prefix}.metrics.case: expected non-empty string, got {case!r}"
        )

    peak_kind = metrics.get("peakMemoryKind")
    if peak_kind not in VALID_PEAK_KINDS:
        raise BenchmarkValidationError(
            f"{prefix}.metrics.peakMemoryKind: expected one of {sorted(VALID_PEAK_KINDS)}, got {peak_kind!r}"
        )

    for field in REQUIRED_METRIC_INT_FIELDS:
        if field not in metrics:
            raise BenchmarkValidationError(f"{prefix}.metrics: missing required field {field!r}")
        val = metrics[field]
        if not _is_exact_int(val) or val < 0:
            raise BenchmarkValidationError(
                f"{prefix}.metrics.{field}: expected non-negative exact integer, got {val!r}"
            )

    if metrics["runs"] < 1:
        raise BenchmarkValidationError(
            f"{prefix}.metrics.runs: expected integer >= 1, got {metrics['runs']!r}"
        )

    for field in OPTIONAL_METRIC_INT_FIELDS:
        if field in metrics:
            val = metrics[field]
            if not _is_exact_int(val) or val < 0:
                raise BenchmarkValidationError(
                    f"{prefix}.metrics.{field}: expected non-negative exact integer, got {val!r}"
                )


def load_and_validate_report(
    report_path: Path,
    *,
    selected_tools: set[str] | None = None,
) -> dict[str, list[dict[str, Any]]]:
    """Load a benchmark JSON report and validate its `catalogBenchmarks` payload."""
    try:
        raw = json.loads(report_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise BenchmarkValidationError(f"failed to read benchmark report {report_path}: {exc}") from exc

    if not isinstance(raw, dict):
        raise BenchmarkValidationError("benchmark report root must be a JSON object")

    catalog_benchmarks = raw.get("catalogBenchmarks")
    if not isinstance(catalog_benchmarks, dict) or not catalog_benchmarks:
        raise BenchmarkValidationError(
            f"no non-empty 'catalogBenchmarks' mapping found in {report_path}"
        )

    validated: dict[str, list[dict[str, Any]]] = {}
    seen_ids: set[str] = set()

    for tool_id, entries in sorted(catalog_benchmarks.items()):
        if not isinstance(tool_id, str) or not tool_id.strip():
            raise BenchmarkValidationError(f"invalid tool ID key: {tool_id!r}")
        if selected_tools is not None and tool_id not in selected_tools:
            continue
        if not isinstance(entries, list) or not entries:
            raise BenchmarkValidationError(
                f"catalogBenchmarks[{tool_id!r}] must be a non-empty list of benchmark entries"
            )
        for idx, entry in enumerate(entries):
            validate_benchmark_entry(entry, tool_id=tool_id, index=idx)
            bid = entry["id"]
            if bid in seen_ids:
                raise BenchmarkValidationError(f"duplicate benchmark id across report: {bid!r}")
            seen_ids.add(bid)
        validated[tool_id] = entries

    if selected_tools is not None:
        missing = sorted(selected_tools - set(validated.keys()))
        if missing:
            raise BenchmarkValidationError(
                "requested --tools not present in report: " + ", ".join(missing)
            )

    if not validated:
        raise BenchmarkValidationError("no benchmark entries selected for application")

    return validated


def _normalize_tool_filter(tools_arg: str | None) -> set[str] | None:
    if tools_arg is None:
        return None
    selected: set[str] = set()
    for token in tools_arg.split(","):
        tok = token.strip()
        if not tok:
            continue
        if not tok.startswith("moonwater."):
            tok = f"moonwater.{tok}"
        selected.add(tok)
    if not selected:
        raise BenchmarkValidationError("--tools produced an empty tool filter")
    return selected


def _atomic_write_text(target: Path, content: str) -> None:
    """Write `content` (UTF-8) to a sibling temp file, fsync, and atomically replace `target`."""
    fd, tmp_name = tempfile.mkstemp(
        dir=str(target.parent),
        prefix=f".{target.name}.",
        suffix=".tmp",
    )
    tmp_path = Path(tmp_name)
    try:
        with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as fh:
            fh.write(content)
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp_path, target)
    except Exception:
        if tmp_path.exists():
            tmp_path.unlink()
        raise


def apply_benchmarks_to_manifests(
    catalog_benchmarks: dict[str, list[dict[str, Any]]],
    *,
    crates_dir: Path = DEFAULT_CRATES_DIR,
    dry_run: bool = False,
    check: bool = False,
    require_all: bool = False,
) -> tuple[list[Path], list[Path]]:
    """Apply validated `catalogBenchmarks` to matching `crates/*/moonwater-tool.json` manifests.

    Returns ``(changed_paths, unchanged_paths)``.
    """
    manifest_paths = sorted(crates_dir.glob("*/moonwater-tool.json"))
    if not manifest_paths:
        raise BenchmarkValidationError(f"no crates/*/moonwater-tool.json manifests found under {crates_dir}")

    manifests_by_tool: dict[str, tuple[Path, dict[str, Any], str]] = {}
    for manifest_path in manifest_paths:
        raw_text = manifest_path.read_text(encoding="utf-8")
        manifest = json.loads(raw_text)
        tool_id = manifest.get("tool", {}).get("ref", {}).get("id")
        if isinstance(tool_id, str) and tool_id:
            manifests_by_tool[tool_id] = (manifest_path, manifest, raw_text)

    unknown_tools = sorted(set(catalog_benchmarks.keys()) - set(manifests_by_tool.keys()))
    if unknown_tools:
        raise BenchmarkValidationError(
            "benchmark report contains unknown tool ID(s) with no matching manifest: "
            + ", ".join(unknown_tools)
        )

    if require_all:
        missing_tools = sorted(set(manifests_by_tool.keys()) - set(catalog_benchmarks.keys()))
        if missing_tools:
            raise BenchmarkValidationError(
                "--require-all failed; report is missing benchmarks for: "
                + ", ".join(missing_tools)
            )

    changed: list[Path] = []
    unchanged: list[Path] = []

    for tool_id, entries in sorted(catalog_benchmarks.items()):
        manifest_path, manifest, original_text = manifests_by_tool[tool_id]
        updated_manifest = dict(manifest)
        updated_manifest["benchmarks"] = entries
        rendered = json.dumps(updated_manifest, indent=2) + "\n"
        if rendered == original_text:
            unchanged.append(manifest_path)
            continue
        changed.append(manifest_path)
        if not dry_run and not check:
            _atomic_write_text(manifest_path, rendered)

    return changed, unchanged


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Validate a Moonwater benchmark JSON report and atomically update "
            "crates/*/moonwater-tool.json manifests."
        )
    )
    parser.add_argument(
        "report",
        type=Path,
        help="Path to JSON report emitted by `benchmarks/run_benchmarks.py --out <file.json>`.",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Validate the report and print which manifests would change without writing files.",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="Validate the report and exit non-zero if any matching manifest differs from the report.",
    )
    parser.add_argument(
        "--tools",
        type=str,
        default=None,
        help="Comma-separated subset of tool IDs (short or full, e.g. 'seq-kmer,vcf-filter').",
    )
    parser.add_argument(
        "--require-all",
        action="store_true",
        help="Fail unless the report supplies measured benchmarks for every crates/*/moonwater-tool.json.",
    )
    parser.add_argument(
        "--crates-dir",
        type=Path,
        default=DEFAULT_CRATES_DIR,
        help="Override path to the crates/ directory (default: repository crates/).",
    )
    return parser.parse_args(argv)


def _display_path(path: Path, crates_dir: Path) -> str:
    try:
        return str(path.relative_to(crates_dir.parent))
    except ValueError:
        return str(path)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        selected_tools = _normalize_tool_filter(args.tools)
        catalog_benchmarks = load_and_validate_report(
            args.report, selected_tools=selected_tools
        )
        changed, unchanged = apply_benchmarks_to_manifests(
            catalog_benchmarks,
            crates_dir=args.crates_dir,
            dry_run=args.dry_run,
            check=args.check,
            require_all=args.require_all,
        )
    except BenchmarkValidationError as exc:
        print(f"[apply-benchmarks] ERROR: {exc}", file=sys.stderr)
        return 1

    total_entries = sum(len(v) for v in catalog_benchmarks.values())
    print(
        f"[apply-benchmarks] Validated {total_entries} measured benchmark entries "
        f"across {len(catalog_benchmarks)} tool(s)."
    )

    if args.check:
        if changed:
            print(
                f"[apply-benchmarks] Out of date ({len(changed)} manifest(s) would change):",
                file=sys.stderr,
            )
            for path in changed:
                print(f"  - {_display_path(path, args.crates_dir)}", file=sys.stderr)
            return 1
        print(
            f"[apply-benchmarks] OK: all {len(unchanged)} matching manifest(s) already match the report."
        )
        return 0

    if args.dry_run:
        for path in changed:
            print(f"[apply-benchmarks] Would update {_display_path(path, args.crates_dir)}")
        for path in unchanged:
            print(f"[apply-benchmarks] Unchanged {_display_path(path, args.crates_dir)}")
        print("[apply-benchmarks] Dry run complete; no files were modified.")
        return 0

    for path in changed:
        print(f"[apply-benchmarks] Updated {_display_path(path, args.crates_dir)}")
    for path in unchanged:
        print(f"[apply-benchmarks] Unchanged {_display_path(path, args.crates_dir)}")

    print(
        "[apply-benchmarks] Next step to seal the catalog:\n"
        "  node scripts/seal-catalog.mjs\n"
        "  (or commit the updated crates/*/moonwater-tool.json files and push a PR so CI's `Seal catalog` workflow seals them automatically)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
