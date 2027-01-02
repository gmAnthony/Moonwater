#!/usr/bin/env python3
"""Executable Tier 2b Component Conformance Harness for Project Moonwater.

Zero external dependencies (Python 3.10+ stdlib only). Verifies:
  1. Constitution Article 10 dependency boundary (`scripts/ci/check-deps.py`).
  2. All sealed tool manifests and passing golden examples discovered dynamically
     from `web/public/catalog/snapshot.json` (currently 55 tools) via native
     `moonwater run --receipt` + `moonwater verify-receipt` + sealed expected
     asset verification (honoring each example's declared comparisonPolicyRef).
  3. All curated recipes discovered dynamically from `recipes/*.json`
     (currently 19 recipes) via `moonwater check-recipe --json`,
     `moonwater run-recipe --receipt`, and offline `moonwater verify-receipt`.
  4. `@moonwater/wasm` SDK suite, zero-host-import audit across all sealed
     `.wasm` artifacts, and streaming chunk-boundary invariance & adversarial
     zero-trap tests across all `moonwater-stream-v1` tools (currently 45
     streaming WASMs) via `node --test packages/moonwater-wasm/test/*.test.mjs`.
  5. Optional WASI target test suite (`cargo test --target wasm32-wasip1 --workspace`),
     skipped when `--skip-wasi` is provided.

Scientific honesty notice: Tier 2b conformance demonstrates component-level
reproducibility, contract adherence, receipt verification, and portability
(`scientificValidation: "not-provided"`). It does NOT claim biological or
clinical accuracy.
"""

from __future__ import annotations

import argparse
import datetime
import glob
import hashlib
import json
import os
import platform
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
CATALOG_DIR = REPO_ROOT / "web" / "public" / "catalog"
SNAPSHOT_PATH = CATALOG_DIR / "snapshot.json"
DOCUMENTS_PATH = CATALOG_DIR / "documents.json"
RECIPES_DIR = REPO_ROOT / "recipes"
WASM_PKG_DIR = REPO_ROOT / "packages" / "moonwater-wasm"
CHECK_DEPS_SCRIPT = REPO_ROOT / "scripts" / "ci" / "check-deps.py"
WASI_RUNNER_SCRIPT = REPO_ROOT / "scripts" / "wasi-runner.mjs"


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def canonical_json_bytes(data: bytes) -> bytes:
    parsed = json.loads(data.decode("utf-8"))
    return json.dumps(parsed, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode(
        "utf-8"
    )


def run_cmd(
    cmd: list[str],
    *,
    cwd: Path = REPO_ROOT,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        cmd,
        cwd=str(cwd),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def resolve_cli_binary(explicit_path: str | None) -> Path:
    if explicit_path:
        candidate = Path(explicit_path).resolve()
        if not candidate.is_file():
            raise FileNotFoundError(f"--cli-bin not found: {candidate}")
        return candidate

    debug_bin = REPO_ROOT / "target" / "debug" / "moonwater"
    release_bin = REPO_ROOT / "target" / "release" / "moonwater"
    if debug_bin.is_file():
        return debug_bin
    if release_bin.is_file():
        return release_bin

    print("Building debug moonwater CLI (`cargo build --bin moonwater`)...", flush=True)
    res = run_cmd(["cargo", "build", "--bin", "moonwater"])
    if res.returncode != 0:
        sys.stderr.write(res.stderr.decode("utf-8", errors="replace"))
        raise RuntimeError("Failed to build `moonwater` CLI binary")
    if not debug_bin.is_file():
        raise FileNotFoundError(f"Built CLI binary not found at {debug_bin}")
    return debug_bin


def check_dependencies_gate() -> dict[str, Any]:
    res = run_cmd([sys.executable, str(CHECK_DEPS_SCRIPT)])
    ok = res.returncode == 0
    detail = (res.stdout.decode("utf-8", errors="replace").strip() or
              res.stderr.decode("utf-8", errors="replace").strip())
    return {
        "status": "pass" if ok else "fail",
        "passed": 1 if ok else 0,
        "failed": 0 if ok else 1,
        "detail": detail,
        "failures": [] if ok else [detail or f"check-deps.py exited {res.returncode}"],
    }


def check_sealed_tools(
    cli_bin: Path,
    snapshot: dict[str, Any],
    *,
    quick: bool,
    tool_metrics: dict[str, Any] | None = None,
) -> dict[str, Any]:
    tools = snapshot.get("tools", [])
    examples = snapshot.get("examples", [])

    # Verify crate manifests match catalog count.
    crate_manifests = sorted(REPO_ROOT.glob("crates/*/moonwater-tool.json"))
    failures: list[str] = []
    if len(crate_manifests) != len(tools):
        failures.append(
            f"manifest count mismatch: {len(crate_manifests)} crates/*/moonwater-tool.json "
            f"vs {len(tools)} tools in snapshot.json"
        )

    passing_examples = [ex for ex in examples if ex.get("expected") is not None]
    if quick:
        seen_tools: set[str] = set()
        selected: list[dict[str, Any]] = []
        for ex in passing_examples:
            key = f"{ex['subject']['id']}@{ex['subject']['version']}"
            if key not in seen_tools:
                seen_tools.add(key)
                selected.append(ex)
        examples_to_run = selected
    else:
        examples_to_run = passing_examples

    covered_tools: set[str] = set()
    passed_count = 0
    per_tool: dict[str, dict[str, int]] = {
        t["ref"]["id"]: {"checked": 0, "passed": 0} for t in tools
    }
    observed_cli_version: str | None = None

    with tempfile.TemporaryDirectory(prefix="moonwater-tier2b-tools-") as tmp:
        tmp_dir = Path(tmp)
        for idx, ex in enumerate(examples_to_run):
            tool_id = ex["subject"]["id"]
            tool_ver = ex["subject"]["version"]
            tool_ref = f"{tool_id}@{tool_ver}"
            ex_id = ex["id"]
            covered_tools.add(tool_ref)
            per_tool.setdefault(tool_id, {"checked": 0, "passed": 0})["checked"] += 1

            out_path = tmp_dir / f"ex_{idx}.out"
            receipt_path = tmp_dir / f"ex_{idx}.receipt.json"
            config_str = json.dumps(ex.get("config", {}), sort_keys=True, separators=(",", ":"))

            run_args = [
                str(cli_bin),
                "run",
                tool_ref,
                "--config",
                config_str,
                "--output",
                str(out_path),
                "--receipt",
                str(receipt_path),
            ]
            verify_args = [
                str(cli_bin),
                "verify-receipt",
                str(receipt_path),
                "--output",
                str(out_path),
                "--json",
            ]

            if "input" in ex:
                in_path = CATALOG_DIR / ex["input"]["path"]
                run_args += ["--input", str(in_path)]
                verify_args += ["--input", str(in_path)]
            elif "inputs" in ex:
                for port_name in sorted(ex["inputs"].keys()):
                    raw_port_val = ex["inputs"][port_name]
                    items = raw_port_val if isinstance(raw_port_val, list) else [raw_port_val]
                    for item in items:
                        port_path = CATALOG_DIR / item["path"]
                        binding = f"{port_name}={port_path}"
                        run_args += ["--input-port", binding]
                        verify_args += ["--input-port", binding]
            else:
                failures.append(f"{ex_id}: missing input/inputs in snapshot.json")
                continue

            r_run = run_cmd(run_args)
            if r_run.returncode != 0:
                stderr = r_run.stderr.decode("utf-8", errors="replace").strip()
                failures.append(f"{ex_id} ({tool_ref}): run failed (rc={r_run.returncode}): {stderr}")
                continue

            actual_bytes = out_path.read_bytes()
            expected_meta = ex["expected"]
            expected_path = CATALOG_DIR / expected_meta["path"]
            expected_bytes = expected_path.read_bytes()

            # Check sealed golden asset SHA-256 first.
            if sha256_bytes(expected_bytes) != expected_meta["sha256"]:
                failures.append(
                    f"{ex_id}: golden asset {expected_meta['path']} SHA-256 does not match snapshot.json"
                )
                continue

            policy = ex.get("comparisonPolicyRef", "policy.exact.raw-bytes")
            if policy == "policy.exact.raw-bytes":
                matched = actual_bytes == expected_bytes
            elif policy == "policy.exact.canonical-json":
                # CLI appends a trailing newline to canonical JSON; require exact canonical JSON bytes.
                try:
                    matched = (
                        actual_bytes.rstrip(b"\n") == expected_bytes.rstrip(b"\n")
                        and canonical_json_bytes(actual_bytes) == canonical_json_bytes(expected_bytes)
                    )
                except Exception as exc:
                    failures.append(f"{ex_id}: invalid JSON comparison ({exc})")
                    continue
            else:
                failures.append(f"{ex_id}: unsupported comparisonPolicyRef `{policy}`")
                continue

            if not matched:
                failures.append(
                    f"{ex_id} ({tool_ref}): output diverged from golden {expected_meta['path']} "
                    f"(policy={policy}, actual={len(actual_bytes)}B, expected={len(expected_bytes)}B)"
                )
                continue

            r_verify = run_cmd(verify_args)
            if r_verify.returncode != 0:
                stderr = r_verify.stderr.decode("utf-8", errors="replace").strip()
                failures.append(
                    f"{ex_id} ({tool_ref}): verify-receipt failed (rc={r_verify.returncode}): {stderr}"
                )
                continue

            try:
                verify_doc = json.loads(r_verify.stdout.decode("utf-8"))
            except Exception as exc:
                failures.append(f"{ex_id} ({tool_ref}): verify-receipt invalid JSON: {exc}")
                continue

            if verify_doc.get("verified") is not True:
                failures.append(f"{ex_id} ({tool_ref}): verify-receipt returned verified != true")
                continue

            if observed_cli_version is None:
                try:
                    receipt_obj = json.loads(receipt_path.read_text(encoding="utf-8"))
                    mv = receipt_obj.get("moonwaterVersion")
                    if isinstance(mv, str) and mv:
                        observed_cli_version = mv
                except Exception:
                    pass

            passed_count += 1
            per_tool[tool_id]["passed"] += 1

    expected_tool_refs = {f"{t['ref']['id']}@{t['ref']['version']}" for t in tools}
    missing_tools = sorted(expected_tool_refs - covered_tools)
    if missing_tools:
        failures.append(f"tools with 0 verified passing examples: {', '.join(missing_tools)}")

    if tool_metrics is not None:
        tool_metrics["perTool"] = per_tool
        tool_metrics["cliVersion"] = observed_cli_version

    return {
        "status": "pass" if not failures else "fail",
        "toolCount": len(tools),
        "toolsCovered": len(covered_tools),
        "examplesChecked": len(examples_to_run),
        "passed": passed_count,
        "failed": len(failures),
        "failures": failures,
    }


def prepare_recipe_inputs(recipe_name: str, work_dir: Path) -> tuple[str, Path | dict[str, Path]]:
    """Return ('single', Path) or ('multi', {port: Path}) sample inputs for each curated recipe."""
    if recipe_name == "bed-merge-and-stats.json":
        return ("single", REPO_ROOT / "crates" / "bed-merge" / "fixtures" / "unsorted.bed")

    if recipe_name in (
        "filter-and-stats.json",
        "filter-revcomp-stats.json",
        "filter-and-kmer.json",
    ):
        return ("single", REPO_ROOT / "crates" / "seq-filter" / "fixtures" / "contigs.fa")

    if recipe_name == "fastq-qc-bundle.json":
        return ("single", REPO_ROOT / "crates" / "seq-stats" / "fixtures" / "sample-reads.fq")

    if recipe_name == "vcf-filter-and-stats.json":
        return ("single", REPO_ROOT / "crates" / "vcf-filter" / "fixtures" / "sample.vcf")

    if recipe_name == "clinical-panel-vcf-qc.json":
        vcf = work_dir / "clinical-variants.vcf"
        panel = work_dir / "clinical-panel.bed"
        vcf.write_text(
            "##fileformat=VCFv4.2\n"
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            "chr1\t105\t.\tA\tG\t50\tPASS\t.\n"
            "chr1\t110\t.\tC\tT\t15\tPASS\t.\n"
            "chr1\t118\t.\tAT\tA\t45\tPASS\t.\n"
            "chr2\t205\t.\tC\tG\t35\tPASS\t.\n",
            encoding="utf-8",
        )
        panel.write_text(
            "chr2\t200\t220\tgeneB\n"
            "chr1\t110\t120\texon2\n"
            "chr1\t100\t112\texon1\n",
            encoding="utf-8",
        )
        return ("multi", {"variants": vcf, "panel": panel})

    if recipe_name == "gff-exon-panel-vcf-stats.json":
        gff = work_dir / "ann.gff3"
        vcf = work_dir / "exon-variants.vcf"
        gff.write_text(
            "##gff-version 3\n"
            "chr1\tsrc\tgene\t1\t500\t.\t+\t.\tID=g1\n"
            "chr1\tsrc\texon\t101\t115\t.\t+\t.\tID=e1\n"
            "chr1\tsrc\texon\t110\t120\t.\t+\t.\tID=e2\n"
            "chr1\tsrc\tCDS\t300\t350\t.\t+\t0\tID=c1\n",
            encoding="utf-8",
        )
        vcf.write_text(
            "##fileformat=VCFv4.2\n"
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            "chr1\t105\t.\tA\tG\t40\tPASS\t.\n"
            "chr1\t120\t.\tC\tT\t40\tPASS\t.\n"
            "chr1\t121\t.\tG\tA\t40\tPASS\t.\n",
            encoding="utf-8",
        )
        return ("multi", {"annotations": gff, "variants": vcf})

    if recipe_name == "clinical-panel-bam-vcf-qc.json":
        panel = work_dir / "bam-panel.bed"
        ref = work_dir / "bam-ref.fa"
        vcf = work_dir / "bam-variants.vcf"
        panel.write_text(
            "chr2\t20\t25\tTP53_ex4\n"
            "chr1\t110\t120\tBRCA1_ex2\n"
            "chr1\t100\t110\tBRCA1_ex1\n"
            "chrM\t10\t16\tMT_ND1\n",
            encoding="utf-8",
        )
        chr1 = bytearray(b"A" * 320)
        chr1[104] = ord("A")
        chr1[109] = ord("C")
        chr1[112] = ord("G")
        chr1[114] = ord("G")
        chr1[119] = ord("C")
        chr1[299] = ord("T")
        chr2 = bytearray(b"C" * 100)
        chr2[21] = ord("C")
        chr2[22] = ord("G")
        chrm = b"T" * 64
        ref.write_bytes(b">chr1\n" + bytes(chr1) + b"\n>chr2\n" + bytes(chr2) + b"\n>chrM\n" + chrm + b"\n")
        vcf.write_text(
            "##fileformat=VCFv4.2\n"
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
            "chr1\t105\t.\tA\tG\t50\tPASS\t.\n"
            "chr1\t118\t.\tAA\tA\t45\tPASS\t.\n"
            "chr2\t22\t.\tC\tG\t35\tPASS\t.\n",
            encoding="utf-8",
        )
        return (
            "multi",
            {
                "alignments": REPO_ROOT / "crates" / "bam-depth" / "fixtures" / "sample.bam",
                "panel": panel,
                "variants": vcf,
                "reference": ref,
            },
        )

    if recipe_name == "nanopore-methylation-probe-prep.json":
        probes = work_dir / "probes.bed"
        genome = work_dir / "genome.chrom.sizes"
        probes.write_text(
            "chr1\t10\t12\tcg000001\n"
            "chr2\t34\t35\tcg000002\n"
            "chr2\t2\t4\tcg000003\n"
            "chr1\t500\t502\tcg_uncovered\n",
            encoding="utf-8",
        )
        genome.write_text("chr1\t1000\nchr2\t1000\n", encoding="utf-8")
        return (
            "multi",
            {
                "alignments": REPO_ROOT / "crates" / "bam-mod-pileup" / "fixtures" / "sample-mods.bam",
                "probes": probes,
                "genome": genome,
            },
        )

    if recipe_name == "nanopore-methylation-to-mlp-infer.json":
        probes = work_dir / "mlp-probes.bed"
        genome = work_dir / "mlp-genome.chrom.sizes"
        probes.write_text(
            "chr1\t10\t12\tcg000001\n"
            "chr2\t34\t35\tcg000002\n"
            "chr2\t2\t4\tcg000003\n"
            "chr1\t500\t502\tcg_uncovered\n",
            encoding="utf-8",
        )
        genome.write_text("chr1\t1000\nchr2\t1000\n", encoding="utf-8")
        return (
            "multi",
            {
                "alignments": REPO_ROOT / "crates" / "bam-mod-pileup" / "fixtures" / "sample-mods.bam",
                "probes": probes,
                "genome": genome,
                "model": REPO_ROOT / "crates" / "mlp-infer" / "fixtures" / "demo-mlp.safetensors",
            },
        )

    if recipe_name == "nanopore-multimodal-bam-prep.json":
        genome = work_dir / "mm-genome.chrom.sizes"
        repeats = work_dir / "mm-repeats.bed"
        genome.write_text("chr1\t250000\nchr2\t150000\nchrM\t16569\n", encoding="utf-8")
        repeats.write_text("chr1\t150000\t160000\trepeat_centromere\n", encoding="utf-8")
        return (
            "multi",
            {
                "alignments": REPO_ROOT / "crates" / "bam-allele-counts" / "fixtures" / "sample.bam",
                "genome": genome,
                "repeats": repeats,
                "sites": REPO_ROOT / "crates" / "bam-allele-counts" / "fixtures" / "sites-with-indels.vcf",
            },
        )

    if recipe_name == "harmonized-window-gc-profile.json":
        genome = work_dir / "harm-genome.fa.fai"
        aliases = work_dir / "harm-aliases.tsv"
        repeats = work_dir / "harm-repeats.bed"
        ref = work_dir / "harm-ref.fa"
        genome.write_text(
            "NC_060925.1\t250000\t6\t250000\t250001\n"
            "MT\t100\t250013\t100\t101\n",
            encoding="utf-8",
        )
        aliases.write_text("# RefSeq + Ensembl to UCSC\nNC_060925.1\tchr1\nMT\tchrM\n", encoding="utf-8")
        repeats.write_text("chr1\t120000\t125000\trepeat_line1\n", encoding="utf-8")
        chr1_seq = (
            b"A" * 50_000
            + b"C" * 25_000
            + b"g" * 25_000
            + b"N" * 100_000
            + b"T" * 30_000
            + b"G" * 10_000
            + b"N" * 10_000
        )
        chrm_seq = b"a" * 25 + b"c" * 25 + b"G" * 25 + b"T" * 25
        ref.write_bytes(b">chr1\n" + chr1_seq + b"\n>chrM\n" + chrm_seq + b"\n")
        return (
            "multi",
            {
                "genome": genome,
                "aliases": aliases,
                "repeats": repeats,
                "reference": ref,
            },
        )

    if recipe_name == "nanopore-intraoperative-methylation-step.json":
        probes = work_dir / "intraop-probes.bed"
        genome = work_dir / "intraop-genome.chrom.sizes"
        probes.write_text(
            "chr1\t10\t12\tcg000001\n"
            "chr2\t34\t35\tcg000002\n"
            "chr2\t2\t4\tcg000003\n"
            "chr1\t500\t502\tcg_uncovered\n",
            encoding="utf-8",
        )
        genome.write_text("chr1\t1000\nchr2\t1000\n", encoding="utf-8")
        return (
            "multi",
            {
                "batch_alignments": REPO_ROOT / "crates" / "bam-mod-pileup" / "fixtures" / "sample-mods.bam",
                "prior_pileup": REPO_ROOT / "crates" / "mod-pileup-merge" / "fixtures" / "batch-1.bed",
                "probes": probes,
                "genome": genome,
                "model": REPO_ROOT / "crates" / "mlp-infer" / "fixtures" / "demo-mlp.safetensors",
            },
        )

    if recipe_name == "rna-chimeric-fusion-candidates.json":
        gff = work_dir / "fusion-genes.gff3"
        gff.write_text(
            "##gff-version 3\n"
            "chr22\tsrc\tgene\t901\t2000\t.\t+\t.\tID=g1;Name=BCR\n"
            "chr9\tsrc\tgene\t1901\t3000\t.\t+\t.\tID=g2;Name=ABL1\n"
            "chr2\tsrc\tgene\t901\t2500\t.\t+\t.\tID=g3;Name=EML4\n"
            "chr2\tsrc\tgene\t49001\t52000\t.\t-\t.\tID=g4;Name=ALK\n"
            "chr13\tsrc\tgene\t5001\t6500\t.\t-\t.\tID=g5;Name=FLT3\n"
            "chr7\tsrc\tgene\t10001\t12000\t.\t+\t.\tID=g6;Name=EGFR\n",
            encoding="utf-8",
        )
        return (
            "multi",
            {
                "annotations": gff,
                "alignments": REPO_ROOT / "crates" / "bam-chimeric" / "fixtures" / "sample.bam",
            },
        )

    if recipe_name == "somatic-panel-tumor-normal-qc.json":
        return (
            "multi",
            {
                "tumor_alignments": REPO_ROOT / "crates" / "bam-allele-counts" / "fixtures" / "sample.bam",
                "normal_alignments": REPO_ROOT / "crates" / "bam-allele-counts" / "fixtures" / "sample.bam",
                "panel_targets": REPO_ROOT / "crates" / "bam-depth" / "fixtures" / "targets.bed",
                "fingerprint_sites": REPO_ROOT / "crates" / "bam-allele-counts" / "fixtures" / "sites.vcf",
            },
        )

    if recipe_name == "bam-cat-and-index.json":
        return (
            "multi",
            {
                "alignments": [
                    REPO_ROOT / "crates" / "bam-cat" / "fixtures" / "dorado_batch1.bam",
                    REPO_ROOT / "crates" / "bam-cat" / "fixtures" / "dorado_batch2.bam",
                ],
            },
        )

    if recipe_name == "longread-oncology-methylation-byow.json":
        return (
            "multi",
            {
                "alignments": REPO_ROOT / "crates" / "bam-mod-pileup" / "fixtures" / "sample-mods.bam",
                "targets": REPO_ROOT / "crates" / "bam-longread-qc" / "fixtures" / "targets.bed",
                "windows": REPO_ROOT / "crates" / "bam-bin-counts" / "fixtures" / "windows.bed",
                "prior_pileup": REPO_ROOT / "crates" / "mod-pileup-merge" / "fixtures" / "batch-1.bed",
                "manifest": REPO_ROOT / "crates" / "mod-pileup-to-features" / "fixtures" / "manifest.bed",
                "model": REPO_ROOT / "crates" / "linear-infer" / "fixtures" / "demo-linear.safetensors",
            },
        )

    if recipe_name == "shallow-wgs-cfdna-preflight.json":
        return (
            "multi",
            {
                "alignments": REPO_ROOT / "crates" / "bam-bin-counts" / "fixtures" / "sample-cfdna.bam",
                "windows": REPO_ROOT / "crates" / "bam-bin-counts" / "fixtures" / "windows.bed",
            },
        )

    raise KeyError(f"No Tier 2b sample inputs registered for recipe `{recipe_name}`")


def check_recipes(cli_bin: Path, documents: dict[str, Any]) -> dict[str, Any]:
    recipe_paths = sorted(RECIPES_DIR.glob("*.json"))
    catalog_recipes = documents.get("recipes", [])
    failures: list[str] = []

    if len(recipe_paths) != len(catalog_recipes):
        failures.append(
            f"recipe count mismatch: {len(recipe_paths)} files in recipes/ vs "
            f"{len(catalog_recipes)} in documents.json"
        )

    passed_count = 0
    per_recipe: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory(prefix="moonwater-tier2b-recipes-") as tmp:
        tmp_dir = Path(tmp)
        for idx, recipe_path in enumerate(recipe_paths):
            name = recipe_path.name
            recipe_id = recipe_path.stem
            recipe_version = "unknown"
            step_count = 0
            try:
                recipe_doc = json.loads(recipe_path.read_text(encoding="utf-8"))
                ref = recipe_doc.get("ref", {})
                if isinstance(ref.get("id"), str) and ref["id"]:
                    recipe_id = ref["id"]
                if isinstance(ref.get("version"), str) and ref["version"]:
                    recipe_version = ref["version"]
                steps = recipe_doc.get("steps")
                if isinstance(steps, list):
                    step_count = len(steps)
            except Exception as exc:
                failures.append(f"{name}: failed reading recipe JSON: {exc}")
                per_recipe.append(
                    {
                        "id": recipe_id,
                        "version": recipe_version,
                        "steps": step_count,
                        "receiptVerified": False,
                        "status": "fail",
                    }
                )
                continue

            r_check = run_cmd([str(cli_bin), "check-recipe", str(recipe_path), "--json"])
            if r_check.returncode != 0:
                stderr = r_check.stderr.decode("utf-8", errors="replace").strip()
                failures.append(f"{name}: check-recipe failed (rc={r_check.returncode}): {stderr}")
                per_recipe.append(
                    {
                        "id": recipe_id,
                        "version": recipe_version,
                        "steps": step_count,
                        "receiptVerified": False,
                        "status": "fail",
                    }
                )
                continue
            try:
                check_doc = json.loads(r_check.stdout.decode("utf-8"))
            except Exception as exc:
                failures.append(f"{name}: check-recipe returned invalid JSON: {exc}")
                per_recipe.append(
                    {
                        "id": recipe_id,
                        "version": recipe_version,
                        "steps": step_count,
                        "receiptVerified": False,
                        "status": "fail",
                    }
                )
                continue
            if check_doc.get("composition") != "compatible":
                failures.append(
                    f"{name}: check-recipe composition={check_doc.get('composition')!r}, expected 'compatible'"
                )
                per_recipe.append(
                    {
                        "id": recipe_id,
                        "version": recipe_version,
                        "steps": step_count,
                        "receiptVerified": False,
                        "status": "fail",
                    }
                )
                continue

            sub_dir = tmp_dir / f"r_{idx}"
            sub_dir.mkdir(parents=True, exist_ok=True)
            try:
                mode, binding = prepare_recipe_inputs(name, sub_dir)
            except Exception as exc:
                failures.append(f"{name}: failed preparing inputs: {exc}")
                per_recipe.append(
                    {
                        "id": recipe_id,
                        "version": recipe_version,
                        "steps": step_count,
                        "receiptVerified": False,
                        "status": "fail",
                    }
                )
                continue

            declared_outputs = recipe_doc.get("outputs")
            has_named_outputs = isinstance(declared_outputs, list) and len(declared_outputs) > 0
            receipt_path = sub_dir / "recipe.receipt.json"

            run_args = [
                str(cli_bin),
                "run-recipe",
                str(recipe_path),
                "--receipt",
                str(receipt_path),
            ]
            verify_args = [
                str(cli_bin),
                "verify-receipt",
                str(receipt_path),
                "--recipe",
                str(recipe_path),
                "--json",
            ]
            if has_named_outputs:
                for out_binding in declared_outputs:
                    out_name = out_binding["name"]
                    out_file = sub_dir / f"out_{out_name}"
                    o_arg = f"{out_name}={out_file}"
                    run_args += ["--output-port", o_arg]
                    verify_args += ["--output-port", o_arg]
            else:
                out_path = sub_dir / "recipe.out"
                run_args += ["--output", str(out_path)]
                verify_args += ["--output", str(out_path)]

            if mode == "single":
                assert isinstance(binding, Path)
                run_args += ["--input", str(binding)]
                verify_args += ["--input", str(binding)]
            else:
                assert isinstance(binding, dict)
                for port_name in sorted(binding.keys()):
                    val = binding[port_name]
                    items = val if isinstance(val, list) else [val]
                    for item in items:
                        b_arg = f"{port_name}={item}"
                        run_args += ["--input-port", b_arg]
                        verify_args += ["--input-port", b_arg]

            r_run = run_cmd(run_args)
            if r_run.returncode != 0:
                stderr = r_run.stderr.decode("utf-8", errors="replace").strip()
                failures.append(f"{name}: run-recipe failed (rc={r_run.returncode}): {stderr}")
                per_recipe.append(
                    {
                        "id": recipe_id,
                        "version": recipe_version,
                        "steps": step_count,
                        "receiptVerified": False,
                        "status": "fail",
                    }
                )
                continue

            r_verify = run_cmd(verify_args)
            if r_verify.returncode != 0:
                stderr = r_verify.stderr.decode("utf-8", errors="replace").strip()
                failures.append(f"{name}: verify-receipt failed (rc={r_verify.returncode}): {stderr}")
                per_recipe.append(
                    {
                        "id": recipe_id,
                        "version": recipe_version,
                        "steps": step_count,
                        "receiptVerified": False,
                        "status": "fail",
                    }
                )
                continue
            try:
                verify_doc = json.loads(r_verify.stdout.decode("utf-8"))
            except Exception as exc:
                failures.append(f"{name}: verify-receipt returned invalid JSON: {exc}")
                per_recipe.append(
                    {
                        "id": recipe_id,
                        "version": recipe_version,
                        "steps": step_count,
                        "receiptVerified": False,
                        "status": "fail",
                    }
                )
                continue
            if verify_doc.get("verified") is not True:
                failures.append(f"{name}: verify-receipt returned verified != true")
                per_recipe.append(
                    {
                        "id": recipe_id,
                        "version": recipe_version,
                        "steps": step_count,
                        "receiptVerified": False,
                        "status": "fail",
                    }
                )
                continue

            passed_count += 1
            per_recipe.append(
                {
                    "id": recipe_id,
                    "version": recipe_version,
                    "steps": step_count,
                    "receiptVerified": True,
                    "status": "pass",
                }
            )

    return {
        "status": "pass" if not failures else "fail",
        "recipeCount": len(recipe_paths),
        "passed": passed_count,
        "failed": len(failures),
        "perRecipe": per_recipe,
        "failures": failures,
    }


def check_wasm_sdk_and_streaming() -> dict[str, Any]:
    test_files = sorted(glob.glob(str(WASM_PKG_DIR / "test" / "*.test.mjs")))
    if not test_files:
        return {
            "status": "fail",
            "passed": 0,
            "failed": 1,
            "testFiles": [],
            "failures": ["No test files found under packages/moonwater-wasm/test/*.test.mjs"],
        }

    # Ensure dist/ exists (build with local tsc if needed).
    if not (WASM_PKG_DIR / "dist" / "index.js").is_file():
        env = os.environ.copy()
        web_bin = REPO_ROOT / "web" / "node_modules" / ".bin"
        if web_bin.is_dir():
            env["PATH"] = f"{web_bin}{os.pathsep}{env.get('PATH', '')}"
        r_build = run_cmd(["npm", "--prefix", str(WASM_PKG_DIR), "run", "build"], env=env)
        if r_build.returncode != 0:
            err = r_build.stderr.decode("utf-8", errors="replace").strip()
            return {
                "status": "fail",
                "passed": 0,
                "failed": 1,
                "testFiles": [Path(f).name for f in test_files],
                "failures": [f"@moonwater/wasm build failed: {err}"],
            }

    res = run_cmd(["node", "--test", *test_files])
    stdout = res.stdout.decode("utf-8", errors="replace")
    stderr = res.stderr.decode("utf-8", errors="replace")

    # Parse TAP summary lines (`# pass N`, `# fail N`) when available.
    passed_tests = 0
    failed_tests = 0
    for line in stdout.splitlines():
        s = line.strip()
        if s.startswith("# pass "):
            try:
                passed_tests = int(s.split()[2])
            except ValueError:
                pass
        elif s.startswith("# fail "):
            try:
                failed_tests = int(s.split()[2])
            except ValueError:
                pass

    ok = res.returncode == 0 and failed_tests == 0 and passed_tests > 0
    failures: list[str] = []
    if not ok:
        failures.append(
            f"node --test exited {res.returncode} (pass={passed_tests}, fail={failed_tests}): "
            f"{stderr.strip() or stdout[-400:].strip()}"
        )

    return {
        "status": "pass" if ok else "fail",
        "testFiles": [Path(f).name for f in test_files],
        "passed": passed_tests,
        "failed": failed_tests if not ok else 0,
        "failures": failures,
    }


def check_wasi_workspace() -> dict[str, Any]:
    env = os.environ.copy()
    env["CARGO_TARGET_WASM32_WASIP1_RUNNER"] = f"node {WASI_RUNNER_SCRIPT}"
    res = run_cmd(["cargo", "test", "--target", "wasm32-wasip1", "--workspace"], env=env)
    ok = res.returncode == 0
    failures: list[str] = []
    if not ok:
        stderr = res.stderr.decode("utf-8", errors="replace")
        stdout = res.stdout.decode("utf-8", errors="replace")
        failures.append(
            f"cargo test --target wasm32-wasip1 --workspace exited {res.returncode}: "
            f"{(stderr or stdout)[-600:].strip()}"
        )
    return {
        "status": "pass" if ok else "fail",
        "passed": 1 if ok else 0,
        "failed": 0 if ok else 1,
        "failures": failures,
    }


def inspect_wasm_artifacts(snapshot: dict[str, Any]) -> dict[str, dict[str, Any]]:
    """Inspect all sealed .wasm artifacts via @moonwater/wasm returning per-tool ABI metadata."""
    node_probe = (
        "import { readFileSync } from 'node:fs';"
        "import { inspectMoonwaterModule } from './packages/moonwater-wasm/dist/index.js';"
        "const snap = JSON.parse(readFileSync('./web/public/catalog/snapshot.json', 'utf8'));"
        "const out = {};"
        "for (const a of snap.artifacts) {"
        "  if (!a.asset?.path?.endsWith('.wasm')) continue;"
        "  const bytes = readFileSync('./web/public/catalog/' + a.asset.path);"
        "  const info = await inspectMoonwaterModule("
        "    new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength),"
        "    { allowImports: true }"
        "  );"
        "  out[a.subject.id] = {"
        "    abiVersion: info.abiVersion,"
        "    supportsStreaming: info.supportsStreaming,"
        "    importCount: info.importCount,"
        "    bytes: a.asset.bytes,"
        "    sha256: a.asset.sha256,"
        "  };"
        "}"
        "console.log(JSON.stringify(out));"
    )
    res = run_cmd(["node", "--input-type=module", "-e", node_probe])
    if res.returncode == 0:
        try:
            parsed = json.loads(res.stdout.decode("utf-8").strip())
            if isinstance(parsed, dict):
                return parsed
        except Exception:
            pass
    return {}


def probe_cmd_version(cmd: list[str]) -> str:
    res = run_cmd(cmd)
    if res.returncode == 0:
        text = (res.stdout or res.stderr).decode("utf-8", errors="replace").strip()
        if text:
            return text.splitlines()[0].strip()
    return "unavailable"


def render_iq_oq_markdown(
    *,
    report: dict[str, Any],
    snapshot: dict[str, Any],
    cli_bin: Path,
    cli_version: str,
    cli_sha256: str,
    snapshot_sha256: str,
    documents_sha256: str,
    per_tool_counts: dict[str, dict[str, int]],
    wasm_info: dict[str, dict[str, Any]],
) -> str:
    """Render an audit-ready Laboratory IQ/OQ Verification Report in Markdown."""
    utc_now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    os_arch = f"{platform.platform()} ({platform.machine()})"
    py_ver = platform.python_version()
    node_ver = probe_cmd_version(["node", "--version"])
    rustc_ver = probe_cmd_version(["rustc", "--version"])

    snapshot_id = snapshot.get("snapshotId", "unknown")
    overall_status = "PASS" if report["passed"] else "FAIL"
    sections = report["sections"]
    dg = sections["dependencyGate"]
    st = sections["sealedTools"]
    cr = sections["curatedRecipes"]
    ws = sections["wasmSdkAndStreaming"]
    ww = sections["wasiWorkspace"]

    zero_import_count = sum(1 for info in wasm_info.values() if info.get("importCount") == 0)
    total_wasm_count = len(wasm_info)
    streaming_count = report["streamingToolCount"]

    def status_badge(s: str) -> str:
        return s.upper()

    lines: list[str] = [
        "# Project Moonwater — Laboratory Installation & Operational Qualification (IQ/OQ) Verification Report",
        "",
        f"> **Qualification Outcome:** **`{overall_status}`** | **Tier:** `2b-component-conformance` | **Scientific Validation:** `not-provided`",
        ">",
        "> **Scope Notice (Constitution Article 2):** This AMP / CAP NGS Dry-Bench / ISO 20397-2–oriented template records deterministic Installation Qualification (IQ) and Operational Qualification (OQ) component verification — binary integrity, Constitution Article 10 dependency boundaries, sealed golden reproduction, ADR-0008 SHA-256 provenance receipt verification, curated multi-step recipes, zero-host-import WebAssembly isolation, and streaming chunk-boundary invariance. It does **not** constitute Tier 3 Performance Qualification (PQ) or biological/clinical validation for any laboratory-developed test (LDT) or clinical assay.",
        "",
        "## 1. Execution Envelope (Constitution Article 4)",
        "",
        "| Field | Recorded Value |",
        "| --- | --- |",
        f"| **Verification Timestamp (UTC)** | `{utc_now}` |",
        "| **Hostname** | _Redacted by default (PHI/privacy hygiene)_ |",
        f"| **Operating System & Architecture** | `{os_arch}` |",
        f"| **Python Runtime** | `Python {py_ver}` (stdlib only; zero external packages) |",
        f"| **Node.js Runtime** | `{node_ver}` |",
        f"| **Rust Compiler (`rustc`)** | `{rustc_ver}` |",
        f"| **`moonwater` CLI Version** | `{cli_version}` |",
        f"| **`moonwater` CLI Binary SHA-256** | `{cli_sha256}` |",
        f"| **Sealed Catalog `snapshotId`** | `{snapshot_id}` |",
        f"| **`snapshot.json` SHA-256** | `{snapshot_sha256}` |",
        f"| **`documents.json` SHA-256** | `{documents_sha256}` |",
        f"| **Verification Mode** | `{report['mode']}` (`{'WASI skipped (--skip-wasi)' if ww['status'] == 'skipped' else 'WASI enabled'}`) |",
        "",
        "## 2. Tier 2b Verification Summary",
        "",
        "| # | Qualification Check | Status | Verified Counts / Evidence |",
        "| ---: | --- | :---: | --- |",
        f"| 1 | **Constitution Article 10 Dependency Gate** (`scripts/ci/check-deps.py`) | **{status_badge(dg['status'])}** | {dg['passed']}/{dg['passed'] + dg['failed']} gate passed (`{dg['detail']}`) |",
        f"| 2 | **Sealed Tool Goldens & ADR-0008 Receipts** (`moonwater run --receipt` + `verify-receipt`) | **{status_badge(st['status'])}** | `{st['toolsCovered']}/{st['toolCount']}` tools covered; `{st['passed']}/{st['examplesChecked']}` passing golden examples + receipts verified |",
        f"| 3 | **Curated Multi-Tool Recipes** (`check-recipe` + `run-recipe --receipt` + `verify-receipt`) | **{status_badge(cr['status'])}** | `{cr['passed']}/{cr['recipeCount']}` curated recipes verified |",
        f"| 4 | **`@moonwater/wasm` SDK, Zero-Host-Import Audit & Streaming Invariance** (`node --test`) | **{status_badge(ws['status'])}** | `{zero_import_count}/{total_wasm_count}` zero-host-import WASMs; `{streaming_count}/{streaming_count}` streaming tools (`moonwater-stream-v1`); `{ws['passed']}` `node:test` assertions passed |",
        f"| 5 | **WASI Target Workspace Tests** (`wasm32-wasip1`) | **{status_badge(ww['status'])}** | {'Skipped by operator (`--skip-wasi`)' if ww['status'] == 'skipped' else ('Workspace WASI suite passed' if ww['status'] == 'pass' else 'Workspace WASI suite failed')} |",
        "",
    ]

    all_failures: list[tuple[str, str]] = []
    for sec_name, sec in sections.items():
        for err in sec.get("failures", []):
            all_failures.append((sec_name, err))
    if all_failures:
        lines.extend(["### Recorded Failures", ""])
        for sec_name, err in all_failures:
            lines.append(f"- `[{sec_name}]` {err}")
        lines.append("")

    wasm_sandbox_status = (
        "PASS"
        if total_wasm_count > 0 and zero_import_count == total_wasm_count
        else "FAIL"
    )
    lines.extend(
        [
            "## 3. AMP / CAP NGS Dry-Bench / ISO 20397-2 Qualification Traceability Matrix",
            "",
            "| Phase | Control Objective | Moonwater Verification Control | Status | Evidence / Owner |",
            "| --- | --- | --- | :---: | --- |",
            f"| **Installation Qualification (IQ)** | Executable binary identity & integrity | `moonwater` binary SHA-256 digest | **RECORDED** | `{cli_sha256}` (Moonwater harness) |",
            f"| **Installation Qualification (IQ)** | Sealed catalog & schema identity | `snapshot.json` & `documents.json` SHA-256 (`snapshotId={snapshot_id}`) | **RECORDED** | `snapshot.json`: `{snapshot_sha256}`; `documents.json`: `{documents_sha256}` |",
            f"| **Installation Qualification (IQ)** | Supply-chain & zero-external-dependency boundary | Constitution Article 10 gate (`scripts/ci/check-deps.py`) | **{status_badge(dg['status'])}** | `{dg['detail']}` |",
            f"| **Installation Qualification (IQ)** | Sandboxed execution / zero host I/O | Zero-host-import audit across all sealed `.wasm` artifacts | **{wasm_sandbox_status}** | `{zero_import_count}/{total_wasm_count}` WASM modules with `0` host imports |",
            f"| **Operational Qualification (OQ)** | Deterministic tool outputs & offline provenance | All {st['toolCount']} sealed tools golden runs + ADR-0008 `verify-receipt` round-trips | **{status_badge(st['status'])}** | `{st['toolsCovered']}/{st['toolCount']}` tools; `{st['passed']}/{st['examplesChecked']}` examples + receipts verified |",
            f"| **Operational Qualification (OQ)** | Multi-step pipeline DAG composition & receipts | All {cr['recipeCount']} curated recipes (`check-recipe` + `run-recipe` + `verify-receipt`) | **{status_badge(cr['status'])}** | `{cr['passed']}/{cr['recipeCount']}` recipes verified |",
            f"| **Operational Qualification (OQ)** | Chunk-boundary streaming determinism & zero-trap safety | `@moonwater/wasm` `moonwater-stream-v1` invariance suite (`node --test`) | **{status_badge(ws['status'])}** | `{streaming_count}/{streaming_count}` streaming tools; `{ws['passed']}` assertions passed |",
            "| **Performance Qualification (PQ — Laboratory-Owned Tier 3)** | End-to-end clinical assay accuracy, LoD, sensitivity/specificity & regulatory readiness | Site-specific clinical specimens, orthogonal truth sets (e.g., GIAB), and assay validation protocol | **NOT PROVIDED** | **Not Provided by Moonwater** (`scientificValidation: \"not-provided\"`) — owned and signed off by the **Laboratory Director** |",
            "",
            "## 4. Tool-by-Tool Verification Matrix",
            "",
            "| # | Tool ID | Version | Maturity | Examples Verified | WASM ABI & Streaming | Host Imports | Status |",
            "| ---: | --- | :---: | :---: | :---: | --- | :---: | :---: |",
        ]
    )

    sorted_tools = sorted(snapshot.get("tools", []), key=lambda t: t["ref"]["id"])
    for idx, tool in enumerate(sorted_tools, start=1):
        tid = tool["ref"]["id"]
        tver = tool["ref"]["version"]
        maturity = tool.get("maturity", "unknown")
        counts = per_tool_counts.get(tid, {"checked": 0, "passed": 0})
        checked = counts["checked"]
        passed = counts["passed"]
        winfo = wasm_info.get(tid)
        if winfo is not None:
            abi_v = winfo.get("abiVersion")
            if winfo.get("supportsStreaming"):
                abi_str = f"`moonwater-abi-v{abi_v}` + `moonwater-stream-v1`"
            else:
                abi_str = f"`moonwater-abi-v{abi_v}` (batch)"
            imp_count = winfo.get("importCount")
            imp_str = f"`{imp_count}`"
            wasm_ok = imp_count == 0
        else:
            abi_str = "_not inspected_"
            imp_str = "N/A"
            wasm_ok = False
        row_ok = checked > 0 and passed == checked and wasm_ok
        row_status = "PASS" if row_ok else "FAIL"
        lines.append(
            f"| {idx} | `{tid}` | `{tver}` | `{maturity}` | `{passed}/{checked}` | {abi_str} | {imp_str} | **{row_status}** |"
        )

    lines.extend(
        [
            "",
            "## 5. Curated Recipe Verification Matrix",
            "",
            "| # | Recipe ID | Version | Steps | Receipt Verified | Status |",
            "| ---: | --- | :---: | ---: | :---: | :---: |",
        ]
    )

    per_recipe = sorted(cr.get("perRecipe", []), key=lambda item: str(item.get("id", "")))
    if per_recipe:
        for idx, rec in enumerate(per_recipe, start=1):
            rid = rec.get("id", "unknown")
            rver = rec.get("version", "unknown")
            steps = rec.get("steps", 0)
            rcpt_ok = rec.get("receiptVerified") is True
            rcpt_str = "**Verified**" if rcpt_ok else "**No**"
            rec_status = "PASS" if rec.get("status") == "pass" and rcpt_ok else "FAIL"
            lines.append(
                f"| {idx} | `{rid}` | `{rver}` | `{steps}` | {rcpt_str} | **{rec_status}** |"
            )
    else:
        lines.append("| - | _no per-recipe details recorded_ | - | - | - | - |")

    experimental_tools = [
        f"`{t['ref']['id']}@{t['ref']['version']}`"
        for t in sorted_tools
        if t.get("maturity") == "experimental"
    ]
    exp_clause = (
        f" (currently {', '.join(experimental_tools)})" if experimental_tools else ""
    )

    lines.extend(
        [
            "",
            "## 6. Honest Scope & Regulatory Boundary Notice",
            "",
            f"- **What this IQ/OQ report establishes (Tier 2b Component Conformance):** Installed binary and catalog cryptographic identity (SHA-256), Constitution Article 10 zero-external-dependency compliance across scientific-core crates, exact reproduction of sealed golden outputs and offline ADR-0008 SHA-256 provenance receipts across all {st['toolCount']} tools and {cr['recipeCount']} curated recipes, zero-host-import WebAssembly sandboxing, and chunk-boundary streaming invariance.",
            f"- **What this IQ/OQ report does NOT establish (Tier 3 Clinical Validation / PQ):** This report carries `scientificValidation: \"not-provided\"`. Performance Qualification (PQ) is **Not Provided by Moonwater**. It does **not** validate clinical sensitivity, specificity, limit of detection, biological accuracy, or regulatory clearance (FDA/IVDR/CLIA/CAP/ISO 15189/ISO 20397-2) for any diagnostic workflow or specimen cohort. Any tool marked `experimental`{exp_clause} is subject to interface revision and requires independent model- and assay-specific validation prior to clinical use.",
            "",
            "## 7. Quality Assurance & Laboratory Director Sign-Off",
            "",
            "| Role | Name & Credentials | Disposition | Signature | Date (UTC) |",
            "| --- | --- | --- | --- | --- |",
            "| **Verification Analyst / Bioinformatician** | | [ ] Approved  [ ] Rejected | | |",
            "| **Quality Assurance Reviewer** | | [ ] Approved  [ ] Rejected | | |",
            "| **Laboratory Director** | | [ ] Approved  [ ] Rejected | | |",
            "",
        ]
    )
    return "\n".join(lines)


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Project Moonwater Tier 2b executable component conformance harness."
    )
    parser.add_argument(
        "--json",
        dest="json_out",
        default=None,
        help="Optional output path for deterministic structured JSON conformance report.",
    )
    parser.add_argument(
        "--report-md",
        dest="report_md",
        default=None,
        help="Optional output path for an audit-ready Laboratory IQ/OQ Verification Report in Markdown.",
    )
    parser.add_argument(
        "--skip-wasi",
        action="store_true",
        help="Skip `cargo test --target wasm32-wasip1 --workspace`.",
    )
    parser.add_argument(
        "--quick",
        action="store_true",
        help="Run a fast subset (first passing golden example per tool, still covering all sealed tools and curated recipes).",
    )
    parser.add_argument(
        "--cli-bin",
        default=None,
        help="Path to `moonwater` CLI binary (defaults to target/debug or target/release, building debug if absent).",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv if argv is not None else sys.argv[1:])

    snapshot_raw = SNAPSHOT_PATH.read_bytes()
    documents_raw = DOCUMENTS_PATH.read_bytes()
    snapshot = json.loads(snapshot_raw.decode("utf-8"))
    documents = json.loads(documents_raw.decode("utf-8"))
    cli_bin = resolve_cli_binary(args.cli_bin)

    print("=== Project Moonwater Tier 2b Component Conformance Harness ===")
    print("Scientific validation: not-provided (component conformance only)")
    print()

    sections: dict[str, dict[str, Any]] = {}
    tool_metrics: dict[str, Any] = {}

    print("[1/5] Zero-external-dependency gate (Constitution Article 10)...", flush=True)
    sections["dependencyGate"] = check_dependencies_gate()
    print(f"      -> {sections['dependencyGate']['status'].upper()}: {sections['dependencyGate']['detail']}")

    mode_label = "quick (1 example/tool)" if args.quick else "full (all passing goldens)"
    print(f"[2/5] Sealed tool goldens & ADR-0008 receipts ({mode_label})...", flush=True)
    sections["sealedTools"] = check_sealed_tools(
        cli_bin, snapshot, quick=args.quick, tool_metrics=tool_metrics
    )
    st = sections["sealedTools"]
    print(
        f"      -> {st['status'].upper()}: {st['passed']}/{st['examplesChecked']} passing examples "
        f"across {st['toolsCovered']}/{st['toolCount']} tools verified"
    )

    print("[3/5] Curated recipes (check-recipe + run-recipe + verify-receipt)...", flush=True)
    sections["curatedRecipes"] = check_recipes(cli_bin, documents)
    cr = sections["curatedRecipes"]
    print(f"      -> {cr['status'].upper()}: {cr['passed']}/{cr['recipeCount']} recipes verified")

    print("[4/5] @moonwater/wasm SDK, zero-host-import audit & streaming invariance...", flush=True)
    sections["wasmSdkAndStreaming"] = check_wasm_sdk_and_streaming()
    ws = sections["wasmSdkAndStreaming"]
    print(
        f"      -> {ws['status'].upper()}: {ws['passed']} node:test checks passed "
        f"({', '.join(ws['testFiles'])})"
    )

    if args.skip_wasi:
        print("[5/5] WASI target workspace tests... SKIPPED (--skip-wasi)")
        sections["wasiWorkspace"] = {
            "status": "skipped",
            "passed": 0,
            "failed": 0,
            "failures": [],
        }
    else:
        print("[5/5] WASI target workspace tests (wasm32-wasip1)...", flush=True)
        sections["wasiWorkspace"] = check_wasi_workspace()
        ww = sections["wasiWorkspace"]
        print(f"      -> {ww['status'].upper()}")

    wasm_info = inspect_wasm_artifacts(snapshot)
    streaming_tool_count = sum(1 for info in wasm_info.values() if info.get("supportsStreaming"))
    tool_count = len(snapshot.get("tools", []))
    recipe_count = len(sorted(RECIPES_DIR.glob("*.json")))

    overall_ok = all(sec["status"] in ("pass", "skipped") for sec in sections.values())

    report: dict[str, Any] = {
        "schemaVersion": "1",
        "tier": "2b-component-conformance",
        "scientificValidation": "not-provided",
        "mode": "quick" if args.quick else "full",
        "toolCount": tool_count,
        "streamingToolCount": streaming_tool_count,
        "recipeCount": recipe_count,
        "passed": overall_ok,
        "sections": sections,
    }

    if args.json_out:
        out_file = Path(args.json_out)
        out_file.parent.mkdir(parents=True, exist_ok=True)
        out_file.write_text(
            json.dumps(report, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )
        print(f"\nWrote structured conformance report to {out_file}")

    if args.report_md:
        cli_version = tool_metrics.get("cliVersion") or "unknown"
        cli_sha256 = sha256_bytes(cli_bin.read_bytes())
        md_text = render_iq_oq_markdown(
            report=report,
            snapshot=snapshot,
            cli_bin=cli_bin,
            cli_version=cli_version,
            cli_sha256=cli_sha256,
            snapshot_sha256=sha256_bytes(snapshot_raw),
            documents_sha256=sha256_bytes(documents_raw),
            per_tool_counts=tool_metrics.get("perTool", {}),
            wasm_info=wasm_info,
        )
        md_file = Path(args.report_md)
        md_file.parent.mkdir(parents=True, exist_ok=True)
        md_file.write_text(md_text, encoding="utf-8")
        print(f"Wrote Laboratory IQ/OQ Markdown report to {md_file}")

    print()
    if overall_ok:
        print(
            f"PASS Tier 2b conformance: {tool_count} tools ({streaming_tool_count} streaming), "
            f"{recipe_count} recipes."
        )
        return 0

    print("FAIL Tier 2b conformance:", file=sys.stderr)
    for sec_name, sec in sections.items():
        for err in sec.get("failures", []):
            print(f"  [{sec_name}] {err}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
