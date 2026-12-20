"""Zero-dependency stdlib unittest suite for Pillar 2 real-data differential corpus tooling.

Covers:
  - Schema & completeness validation of `validation/differential/public_corpus.json`
  - Deterministic seeded offline scale corpus generation (`MANIFEST.sha256` byte stability)
  - `--verify` verification pass & tamper/missing/corrupt-header detection
  - `--list` CLI subcommand & JSON emission
  - Live side-by-side execution of `run_real_corpus.py --mode scale` against
    installed `seqkit`, `bedtools`, and `bcftools` (skipping cleanly when any
    optional reference binary is absent from PATH).
"""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DIFF_DIR = REPO_ROOT / "validation" / "differential"
MANIFEST_PATH = DIFF_DIR / "public_corpus.json"
FETCH_SCRIPT = DIFF_DIR / "fetch_public_corpus.py"
RUNNER_SCRIPT = DIFF_DIR / "run_real_corpus.py"

if str(DIFF_DIR) not in sys.path:
    sys.path.insert(0, str(DIFF_DIR))

import fetch_public_corpus as corpus_lib  # noqa: E402


def _has_all_refs() -> bool:
    return all(shutil.which(name) is not None for name in ("seqkit", "bedtools", "bcftools"))


def _has_moonwater_bin() -> bool:
    for cand in (
        REPO_ROOT / "target" / "release" / "moonwater",
        REPO_ROOT / "target" / "debug" / "moonwater",
    ):
        if cand.is_file():
            return True
    return shutil.which("moonwater") is not None


class PublicCorpusManifestTests(unittest.TestCase):
    def test_manifest_schema_and_pinned_datasets(self) -> None:
        manifest = corpus_lib.load_manifest(MANIFEST_PATH)
        self.assertEqual(manifest["schemaVersion"], "moonwater.differential-corpus/v1")
        self.assertEqual(manifest["tier"], "tier-2-component-differential-characterization")
        self.assertEqual(manifest["scientificValidation"], "not-provided")
        self.assertTrue(manifest["optInDownloadOnly"])
        self.assertEqual(manifest["referenceAssembly"], "GRCh38")
        self.assertEqual(len(manifest["grch38PrimaryContigLengths"]), 25)

        datasets = manifest["datasets"]
        ids = {ds["id"] for ds in datasets}
        expected_ids = {
            "giab-hg002-cmrg-vcf",
            "giab-hg002-cmrg-bed",
            "clinvar-grch38-vcf",
            "gencode-grch38-gff3",
            "giab-hg002-illumina-fastq",
            "giab-hg002-ont-fastq",
            "ucsc-hg19-to-hg38-chain",
            "ucsc-hg38-to-hs1-chain",
            "1000g-grch38-chr22-bcf",
            "public-umi-amplicon-bam",
        }
        self.assertEqual(ids, expected_ids)

        required_fields = {
            "id",
            "name",
            "domain",
            "format",
            "sourceOrganization",
            "license",
            "phiStatus",
            "url",
            "recommendedSliceRegion",
            "coveredTools",
            "referenceTools",
            "verificationNotes",
            "localFiles",
        }
        for ds in datasets:
            self.assertTrue(required_fields.issubset(ds.keys()), f"Missing fields in {ds['id']}")
            self.assertTrue(ds["url"].startswith("https://"), ds["url"])
            self.assertIn(
                ds["phiStatus"],
                {
                    "public-open-consent-benchmark",
                    "public-reference-annotation",
                    "public-reference-assembly",
                },
            )
            self.assertGreater(len(ds["coveredTools"]), 0)
            self.assertGreater(len(ds["referenceTools"]), 0)
            self.assertGreater(len(ds["localFiles"]), 0)

    def test_list_cli_emits_json(self) -> None:
        with tempfile.TemporaryDirectory(prefix="mw-corpus-list-") as tmp:
            json_out = Path(tmp) / "listed.json"
            proc = subprocess.run(
                [sys.executable, str(FETCH_SCRIPT), "--list", "--json-out", str(json_out)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr.decode())
            self.assertIn(b"giab-hg002-cmrg-vcf", proc.stdout)
            self.assertIn(b"clinvar-grch38-vcf", proc.stdout)
            self.assertIn(b"gencode-grch38-gff3", proc.stdout)
            loaded = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(loaded["schemaVersion"], "moonwater.differential-corpus/v1")


class ScaleCorpusDeterminismAndVerifyTests(unittest.TestCase):
    def test_seeded_scale_corpus_is_byte_deterministic(self) -> None:
        with tempfile.TemporaryDirectory(prefix="mw-scale-det-") as tmp:
            dir_a = Path(tmp) / "run_a"
            dir_b = Path(tmp) / "run_b"
            dir_c = Path(tmp) / "run_different_seed"

            corpus_lib.generate_scale_corpus(dir_a, seed=20261210, scale_divisor=20)
            corpus_lib.generate_scale_corpus(dir_b, seed=20261210, scale_divisor=20)
            corpus_lib.generate_scale_corpus(dir_c, seed=999999, scale_divisor=20)

            manifest_a = (dir_a / "MANIFEST.sha256").read_text(encoding="utf-8")
            manifest_b = (dir_b / "MANIFEST.sha256").read_text(encoding="utf-8")
            manifest_c = (dir_c / "MANIFEST.sha256").read_text(encoding="utf-8")
            self.assertEqual(manifest_a, manifest_b)
            self.assertNotEqual(manifest_a, manifest_c)

            ver_a = corpus_lib.verify_corpus_dir(dir_a)
            self.assertTrue(ver_a["ok"], ver_a)
            self.assertEqual(ver_a["verifiedFiles"], 10)
            self.assertEqual(ver_a["totalFiles"], 10)

    def test_verify_detects_tampering_missing_and_bad_headers(self) -> None:
        with tempfile.TemporaryDirectory(prefix="mw-scale-tamper-") as tmp:
            corpus_dir = Path(tmp) / "corpus"
            corpus_lib.generate_scale_corpus(corpus_dir, seed=20261210, scale_divisor=25)

            # 1. Clean CLI --verify exits 0
            clean_proc = subprocess.run(
                [sys.executable, str(FETCH_SCRIPT), "--verify", str(corpus_dir)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            self.assertEqual(clean_proc.returncode, 0, clean_proc.stderr.decode())
            self.assertIn(b"VERIFIED: 10/10", clean_proc.stdout)

            # 2. Tamper one byte in giab_cmrg_like.vcf -> --verify fails
            vcf_path = corpus_dir / "giab_cmrg_like.vcf"
            orig_bytes = vcf_path.read_bytes()
            vcf_path.write_bytes(orig_bytes + b"# tampered\n")
            tamper_res = corpus_lib.verify_corpus_dir(corpus_dir)
            self.assertFalse(tamper_res["ok"])
            by_name = {f["file"]: f for f in tamper_res["files"]}
            self.assertFalse(by_name["giab_cmrg_like.vcf"]["hashMatch"])

            tamper_proc = subprocess.run(
                [sys.executable, str(FETCH_SCRIPT), "--verify", str(corpus_dir)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            self.assertNotEqual(tamper_proc.returncode, 0)

            # 3. Missing file -> --verify fails
            vcf_path.unlink()
            missing_res = corpus_lib.verify_corpus_dir(corpus_dir)
            self.assertFalse(missing_res["ok"])
            by_name = {f["file"]: f for f in missing_res["files"]}
            self.assertEqual(by_name["giab_cmrg_like.vcf"]["error"], "missing file")

            # 4. Corrupt format header even with refreshed SHA-256 -> --verify fails
            vcf_path.write_bytes(b"NOT_A_VCF_HEADER\nchr1\t10\t.\tA\tG\t50\tPASS\t.\n")
            corpus_lib.write_manifest_sha256(
                corpus_dir, [f["file"] for f in tamper_res["files"]]
            )
            header_res = corpus_lib.verify_corpus_dir(corpus_dir)
            self.assertFalse(header_res["ok"])
            by_name = {f["file"]: f for f in header_res["files"]}
            self.assertTrue(by_name["giab_cmrg_like.vcf"]["hashMatch"])
            self.assertFalse(by_name["giab_cmrg_like.vcf"]["formatOk"])


class LiveScaleDifferentialRunnerTests(unittest.TestCase):
    @unittest.skipUnless(
        _has_all_refs() and _has_moonwater_bin(),
        "Requires moonwater binary plus seqkit, bedtools, and bcftools on PATH",
    )
    def test_run_real_corpus_scale_mode_end_to_end(self) -> None:
        with tempfile.TemporaryDirectory(prefix="mw-runner-e2e-") as tmp:
            json_out = Path(tmp) / "report.json"
            md_out = Path(tmp) / "report.md"
            proc = subprocess.run(
                [
                    sys.executable,
                    str(RUNNER_SCRIPT),
                    "--mode",
                    "scale",
                    "--scale-divisor",
                    "10",
                    "--require-all-refs",
                    "--json-out",
                    str(json_out),
                    "--markdown-out",
                    str(md_out),
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
            )
            self.assertEqual(
                proc.returncode,
                0,
                f"stdout:\n{proc.stdout.decode()}\nstderr:\n{proc.stderr.decode()}",
            )
            report = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(report["schemaVersion"], "moonwater.real-corpus-differential-report/v1")
            self.assertEqual(report["tier"], "tier-2-component-differential-characterization")
            self.assertEqual(report["scientificValidation"], "not-provided")
            self.assertEqual(report["corpusMode"], "deterministic-scale-synthetic")
            self.assertEqual(report["summary"]["failed"], 0)
            self.assertGreaterEqual(report["summary"]["exactAgreement"], 25)
            self.assertGreaterEqual(report["summary"]["deliberateDivergence"], 8)
            self.assertEqual(report["summary"]["total"], report["summary"]["passed"])
            md_text = md_out.read_text(encoding="utf-8")
            self.assertIn("Tier 2 Component Differential Characterization", md_text)
            self.assertIn("EXACT_AGREEMENT", md_text)
            self.assertIn("DELIBERATE_DIVERGENCE", md_text)


if __name__ == "__main__":
    unittest.main()
