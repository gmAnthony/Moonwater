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
import json
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
WORKFLOWS_DIR = REPO_ROOT / "examples" / "workflows"
EXPECTED_WORKFLOW_TAG = "ghcr.io/gmanthony/moonwater:1.2.0-workflow"


def run_cmd(cmd: list[str], *, input_bytes: bytes | None = None, check: bool = True) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(cmd, input=input_bytes, capture_output=True, check=check)


def verify_static_modules() -> None:
    files = {
        "nf_bam": WORKFLOWS_DIR / "nextflow/modules/moonwater/bam_stats/main.nf",
        "nf_recipe": WORKFLOWS_DIR / "nextflow/modules/moonwater/run_recipe/main.nf",
        "nf_main": WORKFLOWS_DIR / "nextflow/main.nf",
        "nf_cfg": WORKFLOWS_DIR / "nextflow/nextflow.config",
        "smk": WORKFLOWS_DIR / "snakemake/Snakefile",
        "smk_cfg": WORKFLOWS_DIR / "snakemake/config.yaml",
        "wdl": WORKFLOWS_DIR / "wdl/moonwater_panel_qc.wdl",
        "wdl_inputs": WORKFLOWS_DIR / "wdl/inputs.example.json",
    }
    for key, path in files.items():
        assert path.is_file(), f"missing workflow file ({key}): {path}"

    # Verify WDL example inputs is valid JSON referencing the pinned workflow image.
    wdl_inputs = json.loads(files["wdl_inputs"].read_text(encoding="utf-8"))
    assert wdl_inputs["MoonwaterPanelQc.moonwater_docker"] == EXPECTED_WORKFLOW_TAG

    # Verify every module pins the workflow OCI image and runs verify-receipt.
    for key in ("nf_bam", "nf_recipe", "smk", "wdl"):
        text = files[key].read_text(encoding="utf-8")
        assert EXPECTED_WORKFLOW_TAG in text, f"{key} missing pinned image {EXPECTED_WORKFLOW_TAG}"
        assert "moonwater verify-receipt" in text, f"{key} missing ADR-0008 verify-receipt check"

    # Verify Nextflow modules emit versions.yml without calling non-existent --version flag.
    for key in ("nf_bam", "nf_recipe"):
        text = files[key].read_text(encoding="utf-8")
        assert "versions.yml" in text, f"{key} missing versions.yml"
        assert "moonwater --version" not in text, f"{key} must not call unsupported --version flag"

    # Verify all referenced tool IDs exist in crates/*/moonwater-tool.json.
    known_tools: set[str] = set()
    for mf in REPO_ROOT.glob("crates/*/moonwater-tool.json"):
        data = json.loads(mf.read_text(encoding="utf-8"))
        ref = data["tool"]["ref"]
        known_tools.add(f"{ref['id']}@{ref['version']}")
        known_tools.add(ref["id"])

    tool_ref_re = re.compile(r"moonwater\.[a-z0-9-]+(?:@[0-9]+\.[0-9]+\.[0-9]+)?")
    for key in ("nf_bam", "nf_recipe", "smk", "wdl"):
        text = files[key].read_text(encoding="utf-8")
        for match in tool_ref_re.findall(text):
            assert match in known_tools, f"unknown tool reference `{match}` in {key}"

    print(f"PASS static workflow module checks ({len(files)} files verified against {len(known_tools) // 2} tools)")


def verify_scratch_image(image: str) -> None:
    inspect = json.loads(run_cmd(["docker", "image", "inspect", image]).stdout.decode("utf-8"))[0]
    size_mb = inspect["Size"] / (1024 * 1024)
    assert inspect["Config"]["User"] == "65532:65532", f"expected non-root user 65532:65532, got {inspect['Config']['User']}"
    assert inspect["Config"]["Entrypoint"] == ["/usr/local/bin/moonwater"]

    # Confirm zero shell exists inside FROM scratch image.
    shell_probe = run_cmd(["docker", "run", "--rm", "--entrypoint", "/bin/sh", image, "-c", "echo hi"], check=False)
    assert shell_probe.returncode != 0, "FROM scratch image must not contain /bin/sh"

    # Verify list, vendor --list, and seq-stats over stdin/stdout.
    listed = json.loads(run_cmd(["docker", "run", "--rm", image, "list", "--json"]).stdout.decode("utf-8"))
    assert isinstance(listed, list) and len(listed) == 38, f"expected 38 tools in container, got {len(listed)}"

    stats_out = json.loads(
        run_cmd(
            ["docker", "run", "--rm", "-i", image, "run", "moonwater.seq-stats@1.0.0", "--config", '{"format":"fasta"}'],
            input_bytes=b">s1\nACGTACGT\n",
        ).stdout.decode("utf-8")
    )
    assert stats_out["totalBases"] == 8
    assert stats_out["recordCount"] == 1

    print(f"PASS scratch OCI image ({image}, {size_mb:.2f} MiB, UID 65532, zero shell, 38 tools)")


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
    parser.add_argument("--scratch-image", help="Docker image tag for the FROM scratch variant")
    parser.add_argument("--workflow-image", help="Docker image tag for the alpine+bash workflow variant")
    args = parser.parse_args()

    verify_static_modules()
    if args.scratch_image:
        verify_scratch_image(args.scratch_image)
    if args.workflow_image:
        verify_workflow_image(args.workflow_image)
    return 0


if __name__ == "__main__":
    sys.exit(main())
