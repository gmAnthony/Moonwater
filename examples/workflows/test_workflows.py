#!/usr/bin/env python3
"""Verify Moonwater OCI images (scratch + workflow) and workflow starter modules.

Checks:
1. Structural & contract checks on Nextflow, Snakemake, and WDL starter modules
   (pinned GHCR workflow image tag, valid tool IDs/versions, ADR-0008 receipt
   emission and verification, valid JSON configs).
2. Optional live Docker smoke tests against `--scratch-image` and
   `--workflow-image`:
   - Verifies `scratch` runs `list`, `vendor --list`, `run`, `run-recipe`, and
     `verify-receipt` with non-root UID 65532 and ZERO `/bin/sh`.
   - Verifies `workflow` runs the exact `/bin/bash` module script bodies from
     Nextflow/Snakemake/WDL end-to-end on real repo fixtures (`bam-stats` and
     `clinical-panel-vcf-qc`), emitting & verifying ADR-0008 receipts and
     matching `versions.yml` extraction.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
WORKFLOWS_DIR = REPO_ROOT / "examples" / "workflows"
CATALOG_DIR = REPO_ROOT / "web" / "public" / "catalog"
SNAPSHOT_PATH = CATALOG_DIR / "snapshot.json"
EXPECTED_WORKFLOW_TAG = "ghcr.io/gmanthony/moonwater:1.7.0-workflow"

WORKFLOW_FILES: dict[str, pathlib.Path] = {
    "nf_bam": WORKFLOWS_DIR / "nextflow/modules/moonwater/bam_stats/main.nf",
    "nf_recipe": WORKFLOWS_DIR / "nextflow/modules/moonwater/run_recipe/main.nf",
    "nf_preflight": WORKFLOWS_DIR / "nextflow/subworkflows/moonwater/preflight_qc/main.nf",
    "nf_longread_qc": WORKFLOWS_DIR / "nextflow/modules/moonwater/bam_longread_qc/main.nf",
    "nf_bin_counts": WORKFLOWS_DIR / "nextflow/modules/moonwater/bam_bin_counts/main.nf",
    "nf_phase_stats": WORKFLOWS_DIR / "nextflow/modules/moonwater/vcf_phase_stats/main.nf",
    "nf_methylation_byow": WORKFLOWS_DIR / "nextflow/modules/moonwater/methylation_byow/main.nf",
    "nf_longread_glue": WORKFLOWS_DIR / "nextflow/subworkflows/moonwater/longread_oncology_glue/main.nf",
    "nf_main": WORKFLOWS_DIR / "nextflow/main.nf",
    "nf_cfg": WORKFLOWS_DIR / "nextflow/nextflow.config",
    "smk": WORKFLOWS_DIR / "snakemake/Snakefile",
    "smk_cfg": WORKFLOWS_DIR / "snakemake/config.yaml",
    "smk_preflight": WORKFLOWS_DIR / "snakemake/preflight_qc.smk",
    "smk_longread_glue": WORKFLOWS_DIR / "snakemake/longread_oncology_glue.smk",
    "wdl": WORKFLOWS_DIR / "wdl/moonwater_panel_qc.wdl",
    "wdl_inputs": WORKFLOWS_DIR / "wdl/inputs.example.json",
    "wdl_preflight": WORKFLOWS_DIR / "wdl/moonwater_preflight_qc.wdl",
    "wdl_longread_glue": WORKFLOWS_DIR / "wdl/moonwater_longread_oncology_glue.wdl",
}


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def run_cmd(
    cmd: list[str],
    *,
    input_bytes: bytes | None = None,
    check: bool = True,
) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(cmd, input=input_bytes, capture_output=True, check=check)


def load_tool_and_recipe_refs() -> tuple[set[str], set[str], int]:
    """Return (known_tool_refs, known_recipe_refs, tool_manifest_count)."""
    manifests = sorted(REPO_ROOT.glob("crates/*/moonwater-tool.json"))
    known_tools: set[str] = set()
    for mf in manifests:
        data = json.loads(mf.read_text(encoding="utf-8"))
        ref = data["tool"]["ref"]
        known_tools.add(f"{ref['id']}@{ref['version']}")
        known_tools.add(ref["id"])

    known_recipes: set[str] = set()
    for rf in sorted(REPO_ROOT.glob("recipes/*.json")):
        data = json.loads(rf.read_text(encoding="utf-8"))
        ref = data["ref"]
        known_recipes.add(f"{ref['id']}@{ref['version']}")
        known_recipes.add(ref["id"])

    return known_tools, known_recipes, len(manifests)


def _assert_balanced_delimiters(text: str, label: str, *, check_wdl_cmd: bool = False) -> None:
    assert text.count("{") == text.count("}"), f"{label}: unbalanced curly braces"
    if check_wdl_cmd:
        assert text.count("<<<") == text.count(">>>") and text.count("<<<") > 0, (
            f"{label}: unbalanced WDL command <<< >>> delimiters"
        )


def verify_static_modules() -> None:
    for key, path in WORKFLOW_FILES.items():
        assert path.is_file(), f"missing workflow file ({key}): {path}"

    # Verify WDL example inputs is valid JSON referencing the pinned workflow image.
    wdl_inputs = json.loads(WORKFLOW_FILES["wdl_inputs"].read_text(encoding="utf-8"))
    assert wdl_inputs["MoonwaterPanelQc.moonwater_docker"] == EXPECTED_WORKFLOW_TAG

    # Verify every executable module/subworkflow pins the workflow OCI image and runs verify-receipt.
    exec_module_keys = (
        "nf_bam",
        "nf_recipe",
        "nf_preflight",
        "nf_longread_qc",
        "nf_bin_counts",
        "nf_phase_stats",
        "nf_methylation_byow",
        "smk",
        "smk_preflight",
        "smk_longread_glue",
        "wdl",
        "wdl_preflight",
        "wdl_longread_glue",
    )
    for key in exec_module_keys:
        text = WORKFLOW_FILES[key].read_text(encoding="utf-8")
        assert EXPECTED_WORKFLOW_TAG in text, f"{key} missing pinned image {EXPECTED_WORKFLOW_TAG}"
        assert "moonwater verify-receipt" in text, f"{key} missing ADR-0008 verify-receipt check"

    # Verify Nextflow modules emit versions.yml without calling --version, have stub blocks,
    # and balanced braces.
    nf_process_keys = (
        "nf_bam",
        "nf_recipe",
        "nf_preflight",
        "nf_longread_qc",
        "nf_bin_counts",
        "nf_phase_stats",
        "nf_methylation_byow",
    )
    for key in nf_process_keys:
        text = WORKFLOW_FILES[key].read_text(encoding="utf-8")
        assert "versions.yml" in text, f"{key} missing versions.yml"
        assert "moonwater --version" not in text, f"{key} must not call unsupported --version flag"
        assert "stub:" in text, f"{key} missing stub block"
        _assert_balanced_delimiters(text, key)

    # Verify Pre-Flight QC subworkflows cover all four gates and honest validation notice.
    required_gate_tokens = (
        "moonwater.fastq-pair-check@1.0.0",
        "fastq-qc-bundle.json",
        "moonwater.bam-stats@1.0.0",
        "moonwater.bam-depth@1.0.0",
        "clinical-panel-vcf-qc.json",
    )
    for key in ("nf_preflight", "smk_preflight", "wdl_preflight"):
        text = WORKFLOW_FILES[key].read_text(encoding="utf-8")
        for token in required_gate_tokens:
            assert token in text, f"{key} missing pre-flight gate reference `{token}`"
        assert "not-provided" in text, f"{key} missing scientificValidation not-provided notice"

    nf_pre_text = WORKFLOW_FILES["nf_preflight"].read_text(encoding="utf-8")
    for token in (
        "workflow MOONWATER_PREFLIGHT_QC",
        "MOONWATER_FASTQ_PAIR_CHECK",
        "MOONWATER_FASTQ_QC_BUNDLE",
        "MOONWATER_BAM_PANEL_QC",
        "MOONWATER_CLINICAL_PANEL_VCF_QC",
        "take:",
        "emit:",
    ):
        assert token in nf_pre_text, f"nf_preflight missing nf-core DSL2 element `{token}`"

    smk_pre_text = WORKFLOW_FILES["smk_preflight"].read_text(encoding="utf-8")
    for token in (
        "rule moonwater_fastq_pair_check:",
        "rule moonwater_fastq_qc_bundle:",
        "rule moonwater_bam_panel_qc:",
        "rule moonwater_clinical_panel_vcf_qc:",
        "rule moonwater_preflight_qc_manifest:",
    ):
        assert token in smk_pre_text, f"smk_preflight missing rule `{token}`"

    wdl_pre_text = WORKFLOW_FILES["wdl_preflight"].read_text(encoding="utf-8")
    for token in (
        "version 1.1",
        "workflow MoonwaterPreflightQc",
        "task FastqPairCheck",
        "task FastqQcBundle",
        "task BamPanelQc",
        "task ClinicalPanelVcfQc",
        "docker: container_image",
    ):
        assert token in wdl_pre_text, f"wdl_preflight missing WDL 1.1 element `{token}`"
    _assert_balanced_delimiters(wdl_pre_text, "wdl_preflight", check_wdl_cmd=True)

    # Verify Goal 5/6 Long-Read & Oncology Glue modules across Nextflow, Snakemake, and WDL 1.0.
    goal56_tool_tokens = (
        "moonwater.bam-longread-qc@0.1.0",
        "moonwater.bam-bin-counts@0.1.0",
        "moonwater.vcf-phase-stats@0.1.0",
        "moonwater.bam-mod-pileup@1.0.0",
        "moonwater.mod-pileup-to-features@0.1.0",
        "moonwater.linear-infer@0.1.0",
    )

    # Nextflow Goal 5/6 modules + subworkflow
    nf_glue_text = WORKFLOW_FILES["nf_longread_glue"].read_text(encoding="utf-8")
    _assert_balanced_delimiters(nf_glue_text, "nf_longread_glue")
    assert EXPECTED_WORKFLOW_TAG in nf_glue_text, "nf_longread_glue missing pinned image reference"
    assert "not-provided" in nf_glue_text, "nf_longread_glue missing not-provided notice"
    for token in (
        "workflow MOONWATER_LONGREAD_ONCOLOGY_GLUE",
        "MOONWATER_BAM_LONGREAD_QC",
        "MOONWATER_BAM_BIN_COUNTS",
        "MOONWATER_VCF_PHASE_STATS",
        "MOONWATER_METHYLATION_BYOW",
        "take:",
        "emit:",
    ):
        assert token in nf_glue_text, f"nf_longread_glue missing nf-core DSL2 element `{token}`"
    include_paths = re.findall(
        r"^include\s+\{[^}]+\}\s+from\s+'([^']+)'", nf_glue_text, re.MULTILINE
    )
    assert len(include_paths) == 4, f"expected 4 module includes in nf_longread_glue, got {include_paths}"
    for include_path in include_paths:
        resolved = (WORKFLOW_FILES["nf_longread_glue"].parent / f"{include_path}.nf").resolve()
        assert resolved.is_file(), f"nf_longread_glue broken include path: {include_path}"
    for key, expected_tool in (
        ("nf_longread_qc", "moonwater.bam-longread-qc@0.1.0"),
        ("nf_bin_counts", "moonwater.bam-bin-counts@0.1.0"),
        ("nf_phase_stats", "moonwater.vcf-phase-stats@0.1.0"),
    ):
        text = WORKFLOW_FILES[key].read_text(encoding="utf-8")
        assert expected_tool in text, f"{key} missing `{expected_tool}`"
        assert "not-provided" in text, f"{key} missing scientificValidation not-provided notice"
    nf_meth_text = WORKFLOW_FILES["nf_methylation_byow"].read_text(encoding="utf-8")
    for expected_tool in (
        "moonwater.bam-mod-pileup@1.0.0",
        "moonwater.mod-pileup-to-features@0.1.0",
        "moonwater.linear-infer@0.1.0",
    ):
        assert expected_tool in nf_meth_text, f"nf_methylation_byow missing `{expected_tool}`"
    assert "not-provided" in nf_meth_text, "nf_methylation_byow missing not-provided notice"

    # Snakemake Goal 5/6 ruleset
    smk_glue_text = WORKFLOW_FILES["smk_longread_glue"].read_text(encoding="utf-8")
    for token in goal56_tool_tokens:
        assert token in smk_glue_text, f"smk_longread_glue missing tool ref `{token}`"
    for token in (
        "rule moonwater_longread_oncology_glue_all:",
        "rule moonwater_bam_longread_qc:",
        "rule moonwater_bam_bin_counts:",
        "rule moonwater_vcf_phase_stats:",
        "rule moonwater_bam_mod_pileup:",
        "rule moonwater_mod_pileup_to_features:",
        "rule moonwater_linear_infer:",
        "rule moonwater_longread_oncology_manifest:",
        '"clinicalWeightsShipped": False',
        '"scientificValidation": "not-provided"',
    ):
        assert token in smk_glue_text, f"smk_longread_glue missing element `{token}`"

    # WDL 1.0 Goal 5/6 workflow
    wdl_glue_text = WORKFLOW_FILES["wdl_longread_glue"].read_text(encoding="utf-8")
    assert wdl_glue_text.startswith("version 1.0\n"), "wdl_longread_glue must start with `version 1.0`"
    _assert_balanced_delimiters(wdl_glue_text, "wdl_longread_glue", check_wdl_cmd=True)
    for token in goal56_tool_tokens:
        assert token in wdl_glue_text, f"wdl_longread_glue missing tool ref `{token}`"
    for token in (
        "workflow MoonwaterLongreadOncologyGlue",
        "task BamLongreadQc",
        "task BamBinCounts",
        "task VcfPhaseStats",
        "task BamModPileup",
        "task ModPileupToFeatures",
        "task LinearInfer",
        "docker: container_image",
        "not-provided",
    ):
        assert token in wdl_glue_text, f"wdl_longread_glue missing WDL 1.0 element `{token}`"

    # Verify all referenced tool/recipe IDs exist in crates/*/moonwater-tool.json or recipes/*.json.
    known_tools, known_recipes, tool_count = load_tool_and_recipe_refs()
    known_refs = known_tools | known_recipes
    tool_ref_re = re.compile(r"moonwater\.[a-z0-9-]+(?:@[0-9]+\.[0-9]+\.[0-9]+)?")
    for key in (*exec_module_keys, "nf_longread_glue"):
        text = WORKFLOW_FILES[key].read_text(encoding="utf-8")
        for match in tool_ref_re.findall(text):
            assert match in known_refs, f"unknown tool or recipe reference `{match}` in {key}"

    recipe_count = len(known_recipes) // 2
    print(
        f"PASS static workflow module checks ({len(WORKFLOW_FILES)} files verified against "
        f"{tool_count} tools and {recipe_count} recipes)"
    )


def _stage_catalog_asset(asset_meta: dict[str, object], dest: pathlib.Path) -> pathlib.Path:
    rel_path = str(asset_meta["path"])
    expected_sha256 = str(asset_meta["sha256"])
    src = CATALOG_DIR / rel_path
    assert src.is_file(), f"missing catalog fixture: {src}"
    raw = src.read_bytes()
    actual_sha256 = sha256_bytes(raw)
    assert actual_sha256 == expected_sha256, (
        f"fixture SHA-256 mismatch for {rel_path}: {actual_sha256} != {expected_sha256}"
    )
    dest.write_bytes(raw)
    return dest


def _assert_receipt_verified(
    cli_bin: pathlib.Path,
    receipt_path: pathlib.Path,
    extra_args: list[str],
    *,
    label: str,
    expect_recipe: bool = False,
) -> dict[str, object]:
    res = run_cmd(
        [str(cli_bin), "verify-receipt", str(receipt_path), *extra_args, "--json"]
    )
    doc = json.loads(res.stdout.decode("utf-8"))
    assert doc.get("verified") is True, f"{label}: verify-receipt returned {doc!r}"
    assert doc.get("inputMatch") is True, f"{label}: inputMatch != True ({doc!r})"
    assert doc.get("outputMatch") is True, f"{label}: outputMatch != True ({doc!r})"
    assert doc.get("recomputedMatch") is True, f"{label}: recomputedMatch != True ({doc!r})"
    if expect_recipe:
        assert doc.get("recipeMatch") is True, f"{label}: recipeMatch != True ({doc!r})"
    return doc


def run_cli_preflight_e2e(cli_bin: pathlib.Path) -> None:
    """Execute every Pre-Flight QC gate and verify-receipt against sealed catalog fixtures."""
    resolved_cli = cli_bin.resolve()
    assert resolved_cli.is_file(), f"--cli-bin not found: {resolved_cli}"
    assert SNAPSHOT_PATH.is_file(), f"missing catalog snapshot: {SNAPSHOT_PATH}"

    snapshot = json.loads(SNAPSHOT_PATH.read_text(encoding="utf-8"))
    examples_by_id = {ex["id"]: ex for ex in snapshot.get("examples", [])}

    pair_ex = examples_by_id["ex-fastq-pair-check-sync"]
    fastq_ex = examples_by_id["ex-seq-stats-fastq"]
    bam_ex = examples_by_id["ex-bam-depth-default"]
    vcf_ex = examples_by_id["ex-vcf-bed-intersect-keep"]

    fastq_recipe_src = REPO_ROOT / "recipes" / "fastq-qc-bundle.json"
    vcf_recipe_src = REPO_ROOT / "recipes" / "clinical-panel-vcf-qc.json"
    assert fastq_recipe_src.is_file(), f"missing recipe: {fastq_recipe_src}"
    assert vcf_recipe_src.is_file(), f"missing recipe: {vcf_recipe_src}"

    with tempfile.TemporaryDirectory(prefix="mw-preflight-e2e-") as tmp:
        tmp_path = pathlib.Path(tmp)
        r1 = _stage_catalog_asset(pair_ex["inputs"]["r1"], tmp_path / "sample_R1.fq")
        r2 = _stage_catalog_asset(pair_ex["inputs"]["r2"], tmp_path / "sample_R2.fq")
        reads = _stage_catalog_asset(fastq_ex["input"], tmp_path / "sample.fq")
        bam = _stage_catalog_asset(bam_ex["inputs"]["alignments"], tmp_path / "sample.bam")
        bam_panel = _stage_catalog_asset(bam_ex["inputs"]["targets"], tmp_path / "bam-panel.bed")
        vcf = _stage_catalog_asset(vcf_ex["inputs"]["variants"], tmp_path / "sample.vcf")
        vcf_panel = _stage_catalog_asset(vcf_ex["inputs"]["regions"], tmp_path / "vcf-panel.bed")
        fastq_recipe = tmp_path / "fastq-qc-bundle.json"
        vcf_recipe = tmp_path / "clinical-panel-vcf-qc.json"
        shutil.copy(fastq_recipe_src, fastq_recipe)
        shutil.copy(vcf_recipe_src, vcf_recipe)

        # Gate 1: moonwater.fastq-pair-check@1.0.0
        pair_out = tmp_path / "sample.fastq-pair-check.json"
        pair_rcpt = tmp_path / "sample.fastq-pair-check.receipt.json"
        run_cmd(
            [
                str(resolved_cli),
                "run",
                "moonwater.fastq-pair-check@1.0.0",
                "--config",
                '{"idMatching":"illumina","mismatchPolicy":"reject"}',
                "--input-port",
                f"r1={r1}",
                "--input-port",
                f"r2={r2}",
                "--output",
                str(pair_out),
                "--receipt",
                str(pair_rcpt),
            ]
        )
        _assert_receipt_verified(
            resolved_cli,
            pair_rcpt,
            ["--input-port", f"r1={r1}", "--input-port", f"r2={r2}", "--output", str(pair_out)],
            label="fastq-pair-check",
        )
        pair_doc = json.loads(pair_out.read_text(encoding="utf-8"))
        assert pair_doc["synchronized"] is True
        assert pair_doc["mismatchCount"] == 0

        # Gate 2: recipes/fastq-qc-bundle.json
        fq_bundle_out = tmp_path / "sample.fastq-qc-bundle.json"
        fq_bundle_rcpt = tmp_path / "sample.fastq-qc-bundle.receipt.json"
        fq_check = json.loads(
            run_cmd([str(resolved_cli), "check-recipe", str(fastq_recipe), "--json"]).stdout.decode(
                "utf-8"
            )
        )
        assert fq_check["composition"] == "compatible"
        run_cmd(
            [
                str(resolved_cli),
                "run-recipe",
                str(fastq_recipe),
                "--input",
                str(reads),
                "--threads",
                "2",
                "--output",
                str(fq_bundle_out),
                "--receipt",
                str(fq_bundle_rcpt),
            ]
        )
        _assert_receipt_verified(
            resolved_cli,
            fq_bundle_rcpt,
            [
                "--recipe",
                str(fastq_recipe),
                "--input",
                str(reads),
                "--output",
                str(fq_bundle_out),
                "--threads",
                "2",
            ],
            label="fastq-qc-bundle",
            expect_recipe=True,
        )
        fq_bundle_doc = json.loads(fq_bundle_out.read_text(encoding="utf-8"))
        assert set(fq_bundle_doc["outputs"].keys()) == {"stats", "qual", "kmer"}

        # Gate 3a: moonwater.bam-stats@1.0.0
        bam_stats_out = tmp_path / "sample.bam-stats.json"
        bam_stats_rcpt = tmp_path / "sample.bam-stats.receipt.json"
        run_cmd(
            [
                str(resolved_cli),
                "run",
                "moonwater.bam-stats@1.0.0",
                "--config",
                '{"requireBgzfEof":false}',
                "--input",
                str(bam),
                "--output",
                str(bam_stats_out),
                "--receipt",
                str(bam_stats_rcpt),
            ]
        )
        _assert_receipt_verified(
            resolved_cli,
            bam_stats_rcpt,
            ["--input", str(bam), "--output", str(bam_stats_out)],
            label="bam-stats",
        )
        bam_stats_doc = json.loads(bam_stats_out.read_text(encoding="utf-8"))
        assert "qcPass" in bam_stats_doc and "header" in bam_stats_doc

        # Gate 3b: moonwater.bam-depth@1.0.0
        bam_depth_out = tmp_path / "sample.bam-depth.json"
        bam_depth_rcpt = tmp_path / "sample.bam-depth.receipt.json"
        run_cmd(
            [
                str(resolved_cli),
                "run",
                "moonwater.bam-depth@1.0.0",
                "--config",
                '{"chromMismatchPolicy":"reject","countDeletions":false,'
                '"depthThresholds":[1,10,20,30],"dropoutDepth":10,'
                '"includePanelQc":true,"minMapq":0,"primaryOnly":true,'
                '"requireBgzfEof":false}',
                "--input-port",
                f"alignments={bam}",
                "--input-port",
                f"targets={bam_panel}",
                "--output",
                str(bam_depth_out),
                "--receipt",
                str(bam_depth_rcpt),
            ]
        )
        _assert_receipt_verified(
            resolved_cli,
            bam_depth_rcpt,
            [
                "--input-port",
                f"alignments={bam}",
                "--input-port",
                f"targets={bam_panel}",
                "--output",
                str(bam_depth_out),
            ],
            label="bam-depth",
        )
        bam_depth_doc = json.loads(bam_depth_out.read_text(encoding="utf-8"))
        assert "meanDepth" in bam_depth_doc and "onTargetReadFraction" in bam_depth_doc
        assert "dropoutTargetCount" in bam_depth_doc

        # Gate 4: recipes/clinical-panel-vcf-qc.json
        vcf_qc_out = tmp_path / "sample.panel-vcf-qc.json"
        vcf_qc_rcpt = tmp_path / "sample.panel-vcf-qc.receipt.json"
        vcf_check = json.loads(
            run_cmd([str(resolved_cli), "check-recipe", str(vcf_recipe), "--json"]).stdout.decode(
                "utf-8"
            )
        )
        assert vcf_check["composition"] == "compatible"
        run_cmd(
            [
                str(resolved_cli),
                "run-recipe",
                str(vcf_recipe),
                "--input-port",
                f"variants={vcf}",
                "--input-port",
                f"panel={vcf_panel}",
                "--threads",
                "2",
                "--output",
                str(vcf_qc_out),
                "--receipt",
                str(vcf_qc_rcpt),
            ]
        )
        _assert_receipt_verified(
            resolved_cli,
            vcf_qc_rcpt,
            [
                "--recipe",
                str(vcf_recipe),
                "--input-port",
                f"variants={vcf}",
                "--input-port",
                f"panel={vcf_panel}",
                "--output",
                str(vcf_qc_out),
                "--threads",
                "2",
            ],
            label="clinical-panel-vcf-qc",
            expect_recipe=True,
        )
        vcf_qc_doc = json.loads(vcf_qc_out.read_text(encoding="utf-8"))
        assert "recordCount" in vcf_qc_doc

    print(
        f"PASS native CLI Pre-Flight QC E2E ({resolved_cli.name}: "
        "4 gates / 5 executions + ADR-0008 verify-receipt --json)"
    )


def run_cli_longread_oncology_e2e(cli_bin: pathlib.Path) -> None:
    """Execute every Goal 5/6 Long-Read & Oncology Glue command and verify ADR-0008 receipts."""
    resolved_cli = cli_bin.resolve()
    assert resolved_cli.is_file(), f"--cli-bin not found: {resolved_cli}"
    assert SNAPSHOT_PATH.is_file(), f"missing catalog snapshot: {SNAPSHOT_PATH}"

    snapshot = json.loads(SNAPSHOT_PATH.read_text(encoding="utf-8"))
    examples_by_id = {ex["id"]: ex for ex in snapshot.get("examples", [])}

    lr_ex = examples_by_id["ex-bam-longread-qc-panel"]
    bin_ex = examples_by_id["ex-bam-bin-counts-annotated"]
    phase_ex = examples_by_id["ex-vcf-phase-stats-ng50"]
    mod_ex = examples_by_id["ex-bam-mod-pileup-5mc"]
    feat_ex = examples_by_id["ex-mod-pileup-to-features-default"]
    infer_ex = examples_by_id["ex-linear-infer-masked-softmax"]

    # Verify Nextflow versions.yml version extraction via `moonwater describe` for all 6 tools.
    expected_versions = {
        "moonwater.bam-longread-qc": "0.1.0",
        "moonwater.bam-bin-counts": "0.1.0",
        "moonwater.vcf-phase-stats": "0.1.0",
        "moonwater.bam-mod-pileup": "1.0.0",
        "moonwater.mod-pileup-to-features": "0.1.0",
        "moonwater.linear-infer": "0.1.0",
    }
    for tool_id, expected_ver in expected_versions.items():
        first_line = (
            run_cmd([str(resolved_cli), "describe", tool_id])
            .stdout.decode("utf-8")
            .splitlines()[0]
        )
        assert first_line == f"{tool_id}@{expected_ver}", (
            f"unexpected describe header for {tool_id}: {first_line!r}"
        )

    with tempfile.TemporaryDirectory(prefix="mw-longread-oncology-e2e-") as tmp:
        tmp_path = pathlib.Path(tmp)
        lr_bam = _stage_catalog_asset(lr_ex["inputs"]["alignments"], tmp_path / "longread.bam")
        lr_targets = _stage_catalog_asset(lr_ex["inputs"]["targets"], tmp_path / "targets.bed")
        cfdna_bam = _stage_catalog_asset(bin_ex["inputs"]["alignments"], tmp_path / "cfdna.bam")
        cfdna_windows = _stage_catalog_asset(bin_ex["inputs"]["windows"], tmp_path / "windows.bed")
        phased_vcf = _stage_catalog_asset(phase_ex["input"], tmp_path / "phased.vcf")
        mod_bam = _stage_catalog_asset(mod_ex["input"], tmp_path / "mods.bam")
        manifest_bed = _stage_catalog_asset(feat_ex["inputs"]["manifest"], tmp_path / "manifest.bed")
        byow_model = _stage_catalog_asset(
            infer_ex["inputs"]["model"], tmp_path / "byow-linear.safetensors"
        )

        # 1. moonwater.bam-longread-qc@0.1.0
        lr_out = tmp_path / "sample01.bam-longread-qc.json"
        lr_rcpt = tmp_path / "sample01.bam-longread-qc.receipt.json"
        run_cmd(
            [
                str(resolved_cli),
                "run",
                "moonwater.bam-longread-qc@0.1.0",
                "--config",
                '{"chromMismatchPolicy":"reject","includeSecondary":false,'
                '"includeSupplementary":false,"lengthThresholds":[1000,5000,10000],'
                '"minMapq":20,"minTargetOverlapBp":1,"requireBgzfEof":false}',
                "--input-port",
                f"alignments={lr_bam}",
                "--input-port",
                f"targets={lr_targets}",
                "--output",
                str(lr_out),
                "--receipt",
                str(lr_rcpt),
            ]
        )
        _assert_receipt_verified(
            resolved_cli,
            lr_rcpt,
            [
                "--input-port",
                f"alignments={lr_bam}",
                "--input-port",
                f"targets={lr_targets}",
                "--output",
                str(lr_out),
            ],
            label="bam-longread-qc",
        )
        lr_doc = json.loads(lr_out.read_text(encoding="utf-8"))
        assert lr_doc["n50"] == 10000
        assert lr_doc["adaptiveSampling"]["onTargetReads"] == 2
        assert lr_doc["phasing"]["hpTaggedReads"] == 2

        # 2. moonwater.bam-bin-counts@0.1.0
        bin_out = tmp_path / "sample01.bam-bin-counts.tsv"
        bin_rcpt = tmp_path / "sample01.bam-bin-counts.receipt.json"
        run_cmd(
            [
                str(resolved_cli),
                "run",
                "moonwater.bam-bin-counts@0.1.0",
                "--config",
                '{"binSizeBp":100000,"chromMismatchPolicy":"reject","excludeFlags":1796,'
                '"longFragmentRange":[151,220],"maxFragmentLength":1000,"minMapq":20,'
                '"pairedEndMode":"proper_first_in_pair","requireBgzfEof":false,'
                '"shortFragmentRange":[90,150]}',
                "--input-port",
                f"alignments={cfdna_bam}",
                "--input-port",
                f"windows={cfdna_windows}",
                "--output",
                str(bin_out),
                "--receipt",
                str(bin_rcpt),
            ]
        )
        _assert_receipt_verified(
            resolved_cli,
            bin_rcpt,
            [
                "--input-port",
                f"alignments={cfdna_bam}",
                "--input-port",
                f"windows={cfdna_windows}",
                "--output",
                str(bin_out),
            ],
            label="bam-bin-counts",
        )
        bin_lines = bin_out.read_text(encoding="utf-8").splitlines()
        assert bin_lines[0] == (
            "chrom\tstart\tend\tcount\tshort_count\tlong_count\tshort_long_ratio\tgc\tmappability"
        )
        assert len(bin_lines) == 4

        # 3. moonwater.vcf-phase-stats@0.1.0
        phase_out = tmp_path / "sample01.vcf-phase-stats.json"
        phase_rcpt = tmp_path / "sample01.vcf-phase-stats.receipt.json"
        run_cmd(
            [
                str(resolved_cli),
                "run",
                "moonwater.vcf-phase-stats@0.1.0",
                "--config",
                '{"allowImplicitChromBlock":true,"genomeLengthBp":6000,'
                '"passOnly":true,"sample":null,"snpOnly":false}',
                "--input",
                str(phased_vcf),
                "--output",
                str(phase_out),
                "--receipt",
                str(phase_rcpt),
            ]
        )
        _assert_receipt_verified(
            resolved_cli,
            phase_rcpt,
            ["--input", str(phased_vcf), "--output", str(phase_out)],
            label="vcf-phase-stats",
        )
        phase_doc = json.loads(phase_out.read_text(encoding="utf-8"))
        assert phase_doc["n50Bp"] == 3000
        assert phase_doc["ng50Bp"] == 3000
        assert phase_doc["phasedHetSites"] == 9

        # 4a. moonwater.bam-mod-pileup@1.0.0 -> 4b. mod-pileup-to-features@0.1.0 -> 4c. linear-infer@0.1.0
        pileup_out = tmp_path / "sample01.mod-pileup.bed"
        pileup_rcpt = tmp_path / "sample01.mod-pileup.receipt.json"
        run_cmd(
            [
                str(resolved_cli),
                "run",
                "moonwater.bam-mod-pileup@1.0.0",
                "--config",
                '{"base":"C","maxUnmodProbByte":127,"minMapq":0,"minModProbByte":128,'
                '"minValidCov":1,"modCodes":["m"],"primaryOnly":true,"requireBgzfEof":false}',
                "--input",
                str(mod_bam),
                "--output",
                str(pileup_out),
                "--receipt",
                str(pileup_rcpt),
            ]
        )
        _assert_receipt_verified(
            resolved_cli,
            pileup_rcpt,
            ["--input", str(mod_bam), "--output", str(pileup_out)],
            label="bam-mod-pileup",
        )
        pileup_lines = pileup_out.read_text(encoding="utf-8").splitlines()
        assert len(pileup_lines) >= 10

        features_out = tmp_path / "sample01.mod-features.tsv"
        features_rcpt = tmp_path / "sample01.mod-features.receipt.json"
        run_cmd(
            [
                str(resolved_cli),
                "run",
                "moonwater.mod-pileup-to-features@0.1.0",
                "--config",
                '{"aggregation":"weighted_beta","chromMismatchPolicy":"reject",'
                '"minValidCoverage":1,"missingPolicy":"mask_and_emit_na",'
                '"outputFormat":"tsv","sampleId":"sample01"}',
                "--input-port",
                f"manifest={manifest_bed}",
                "--input-port",
                f"pileup={pileup_out}",
                "--output",
                str(features_out),
                "--receipt",
                str(features_rcpt),
            ]
        )
        _assert_receipt_verified(
            resolved_cli,
            features_rcpt,
            [
                "--input-port",
                f"manifest={manifest_bed}",
                "--input-port",
                f"pileup={pileup_out}",
                "--output",
                str(features_out),
            ],
            label="mod-pileup-to-features",
        )
        feature_lines = features_out.read_text(encoding="utf-8").splitlines()
        assert feature_lines[0] == "feature_id\tvalue\tobserved\tvalid_cov\tmod_count"
        assert len(feature_lines) == 6  # header + 4 observed CpGs + 1 uncovered masked site

        pred_out = tmp_path / "sample01.linear-infer.json"
        pred_rcpt = tmp_path / "sample01.linear-infer.receipt.json"
        run_cmd(
            [
                str(resolved_cli),
                "run",
                "moonwater.linear-infer@0.1.0",
                "--config",
                '{"activation":"softmax","biasTensor":"bias",'
                '"classLabels":["synthetic_pos","synthetic_neg"],'
                '"featureNames":["cg0001","cg0002","cg0003","cg0004"],'
                '"format":"feature_tsv","minObservedFeatures":2,"minTopProbability":null,'
                '"mode":"linear","renormalizeMissing":true,"sampleId":"sample01",'
                '"temperature":"1.0","weightTensor":"weight"}',
                "--input-port",
                f"model={byow_model}",
                "--input-port",
                f"features={features_out}",
                "--output",
                str(pred_out),
                "--receipt",
                str(pred_rcpt),
            ]
        )
        _assert_receipt_verified(
            resolved_cli,
            pred_rcpt,
            [
                "--input-port",
                f"model={byow_model}",
                "--input-port",
                f"features={features_out}",
                "--output",
                str(pred_out),
            ],
            label="linear-infer",
        )
        pred_doc = json.loads(pred_out.read_text(encoding="utf-8"))
        assert pred_doc["scientificValidation"] == "not-provided"
        assert pred_doc["modelSha256"] == sha256_bytes(byow_model.read_bytes())
        assert pred_doc["inputDim"] == 4
        assert pred_doc["predictions"][0]["observedFeatures"] == 4
        assert pred_doc["predictions"][0]["abstain"] is False

    print(
        f"PASS native CLI Goal 5/6 Long-Read & Oncology Glue E2E ({resolved_cli.name}: "
        "6 tools incl. 3-step methylation BYOW chain + ADR-0008 verify-receipt --json)"
    )


def verify_scratch_image(image: str) -> None:
    inspect = json.loads(run_cmd(["docker", "image", "inspect", image]).stdout.decode("utf-8"))[0]
    size_mb = inspect["Size"] / (1024 * 1024)
    assert inspect["Config"]["User"] == "65532:65532", f"expected non-root user 65532:65532, got {inspect['Config']['User']}"
    assert inspect["Config"]["Entrypoint"] == ["/usr/local/bin/moonwater"]

    # Confirm zero shell exists inside FROM scratch image.
    shell_probe = run_cmd(["docker", "run", "--rm", "--entrypoint", "/bin/sh", image, "-c", "echo hi"], check=False)
    assert shell_probe.returncode != 0, "FROM scratch image must not contain /bin/sh"

    # Verify list count dynamically against crates/*/moonwater-tool.json manifests.
    manifests = list(REPO_ROOT.glob("crates/*/moonwater-tool.json"))
    listed = json.loads(run_cmd(["docker", "run", "--rm", image, "list", "--json"]).stdout.decode("utf-8"))
    assert isinstance(listed, list) and len(listed) == len(manifests), (
        f"expected {len(manifests)} tools in container, got {len(listed)}"
    )

    stats_out = json.loads(
        run_cmd(
            ["docker", "run", "--rm", "-i", image, "run", "moonwater.seq-stats@1.0.0", "--config", '{"format":"fasta"}'],
            input_bytes=b">s1\nACGTACGT\n",
        ).stdout.decode("utf-8")
    )
    assert stats_out["totalBases"] == 8
    assert stats_out["recordCount"] == 1

    print(f"PASS scratch OCI image ({image}, {size_mb:.2f} MiB, UID 65532, zero shell, {len(listed)} tools)")


def verify_workflow_image(image: str) -> None:
    inspect = json.loads(run_cmd(["docker", "image", "inspect", image]).stdout.decode("utf-8"))[0]
    size_mb = inspect["Size"] / (1024 * 1024)

    bam_fixture = REPO_ROOT / "crates/bam-stats/fixtures/sample.bam"
    vcf_fixture = REPO_ROOT / "crates/vcf-bed-intersect/fixtures/variants.vcf"
    bed_fixture = REPO_ROOT / "crates/vcf-bed-intersect/fixtures/panel.bed"
    recipe_fixture = REPO_ROOT / "recipes/clinical-panel-vcf-qc.json"

    for path in (bam_fixture, vcf_fixture, bed_fixture, recipe_fixture):
        assert path.is_file(), f"missing fixture: {path}"

    with tempfile.TemporaryDirectory(prefix="mw-wf-test-") as tmp:
        tmp_path = pathlib.Path(tmp)
        shutil.copy(bam_fixture, tmp_path / "sample.bam")
        shutil.copy(vcf_fixture, tmp_path / "sample.vcf")
        shutil.copy(bed_fixture, tmp_path / "panel.bed")
        shutil.copy(recipe_fixture, tmp_path / "clinical-panel-vcf-qc.json")

        # Execute the exact bash commands embedded in our Nextflow / Snakemake / WDL modules.
        script = r"""
        set -euo pipefail
        cd /work

        # 1. Single-tool BAM stats + ADR-0008 receipt verification (Nextflow / Snakemake / WDL)
        moonwater run moonwater.bam-stats@1.0.0 \
          --config '{"requireBgzfEof":false}' \
          --input sample.bam \
          --output sample.bam-stats.json \
          --receipt sample.bam-stats.receipt.json
        moonwater verify-receipt sample.bam-stats.receipt.json \
          --input sample.bam \
          --output sample.bam-stats.json > /dev/null

        # 2. Multi-port DAG recipe with --threads 2 + ADR-0008 receipt verification
        moonwater check-recipe clinical-panel-vcf-qc.json > /dev/null
        moonwater run-recipe clinical-panel-vcf-qc.json \
          --input-port variants=sample.vcf \
          --input-port panel=panel.bed \
          --threads 2 \
          --output sample.panel-vcf-qc.json \
          --receipt sample.panel-vcf-qc.receipt.json
        moonwater verify-receipt sample.panel-vcf-qc.receipt.json \
          --recipe clinical-panel-vcf-qc.json \
          --input-port variants=sample.vcf \
          --input-port panel=panel.bed \
          --output sample.panel-vcf-qc.json \
          --threads 2 > /dev/null

        # 3. Verify Nextflow versions.yml version extraction command (pipefail-safe)
        ver="$(moonwater describe moonwater.bam-stats | awk -F'@' 'NR==1 {print $2}')"
        test "$ver" = "1.0.0"
        """
        run_cmd(["docker", "run", "--rm", "-v", f"{tmp_path}:/work", image, "/bin/bash", "-euo", "pipefail", "-c", script])

        bam_stats = json.loads((tmp_path / "sample.bam-stats.json").read_text(encoding="utf-8"))
        bam_receipt = json.loads((tmp_path / "sample.bam-stats.receipt.json").read_text(encoding="utf-8"))
        panel_qc = json.loads((tmp_path / "sample.panel-vcf-qc.json").read_text(encoding="utf-8"))
        panel_receipt = json.loads((tmp_path / "sample.panel-vcf-qc.receipt.json").read_text(encoding="utf-8"))

        assert "qcPass" in bam_stats and "header" in bam_stats
        assert bam_receipt["schemaVersion"] == "1"
        assert "recordCount" in panel_qc
        assert panel_receipt["schemaVersion"] == "1"

    print(f"PASS workflow OCI image ({image}, {size_mb:.2f} MiB, /bin/bash + BAM stats + multi-port DAG + ADR-0008 receipts)")


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify Moonwater OCI images and workflow modules.")
    parser.add_argument(
        "--cli-bin",
        type=pathlib.Path,
        help="Path to native moonwater CLI binary for Pre-Flight QC & Goal 5/6 E2E checks",
    )
    parser.add_argument("--scratch-image", help="Docker image tag for the FROM scratch variant")
    parser.add_argument("--workflow-image", help="Docker image tag for the alpine+bash workflow variant")
    args = parser.parse_args()

    verify_static_modules()
    if args.cli_bin:
        run_cli_preflight_e2e(args.cli_bin)
        run_cli_longread_oncology_e2e(args.cli_bin)
    if args.scratch_image:
        verify_scratch_image(args.scratch_image)
    if args.workflow_image:
        verify_workflow_image(args.workflow_image)
    return 0


if __name__ == "__main__":
    sys.exit(main())
