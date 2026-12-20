#!/usr/bin/env python3
"""Stdlib unittest suite for v1.5.0 public corpus manifest and cohort burn-in runner."""

from __future__ import annotations

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SUITE_DIR = Path(__file__).resolve().parent
MANIFEST_PATH = SUITE_DIR / "public_corpus.json"
FETCH_SCRIPT = SUITE_DIR / "fetch_public_corpus.py"
BURNIN_SCRIPT = SUITE_DIR / "run_v150_cohort_burnin.py"

REQUIRED_DATASET_FIELDS = {
    "id",
    "name",
    "domain",
    "format",
    "compressed",
    "sourceOrganization",
    "license",
    "phiStatus",
    "url",
    "recommendedSliceRegion",
    "defaultMaxRecords",
    "localFiles",
    "coveredTools",
    "referenceTools",
    "verificationNotes",
}


def _load_burnin_module():
    spec = importlib.util.spec_from_file_location("run_v150_cohort_burnin", BURNIN_SCRIPT)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


def _resolve_moonwater_bin() -> Path:
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin:
        return Path(env_bin)
    for rel in ("target/release/moonwater", "target/debug/moonwater"):
        cand = SUITE_DIR.parents[1] / rel
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand
    raise FileNotFoundError("Set MOONWATER_BIN to an executable moonwater CLI binary.")


class TestPublicCorpusManifest(unittest.TestCase):
    def test_schema_and_entries(self) -> None:
        data = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
        self.assertEqual(data["schemaVersion"], "moonwater.differential-corpus/v1")
        self.assertEqual(data["scientificValidation"], "not-provided")
        self.assertIs(data["optInDownloadOnly"], True)
        self.assertIsInstance(data["datasets"], list)

        ids = [d["id"] for d in data["datasets"]]
        self.assertEqual(len(ids), len(set(ids)), "duplicate dataset IDs found")

        expected_original = {
            "giab-hg002-cmrg-vcf",
            "giab-hg002-cmrg-bed",
            "clinvar-grch38-vcf",
            "gencode-grch38-gff3",
            "giab-hg002-illumina-fastq",
            "giab-hg002-ont-fastq",
        }
        expected_v150 = {
            "ucsc-hg19-to-hg38-chain",
            "ucsc-hg38-to-hs1-chain",
            "1000g-grch38-chr22-bcf",
            "public-umi-amplicon-bam",
        }
        self.assertTrue(expected_original.issubset(ids))
        self.assertTrue(expected_v150.issubset(ids))

        for ds in data["datasets"]:
            missing = REQUIRED_DATASET_FIELDS - set(ds.keys())
            self.assertFalse(missing, f"{ds['id']} missing required fields: {missing}")
            self.assertTrue(ds["url"].startswith("https://"), f"{ds['id']} url must be https")
            self.assertIsInstance(ds["compressed"], bool)
            self.assertIsInstance(ds["defaultMaxRecords"], int)
            self.assertGreater(ds["defaultMaxRecords"], 0)
            self.assertTrue(ds["localFiles"])
            self.assertTrue(ds["coveredTools"])
            self.assertTrue(ds["referenceTools"])

        by_id = {d["id"]: d for d in data["datasets"]}
        self.assertEqual(by_id["ucsc-hg19-to-hg38-chain"]["format"], "chain")
        self.assertEqual(by_id["ucsc-hg38-to-hs1-chain"]["format"], "chain")
        self.assertEqual(by_id["1000g-grch38-chr22-bcf"]["format"], "bcf")
        self.assertEqual(by_id["public-umi-amplicon-bam"]["format"], "bam")

    def test_fetch_public_corpus_list_compatible(self) -> None:
        proc = subprocess.run(
            [sys.executable, str(FETCH_SCRIPT), "--list"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        for ds_id in (
            "ucsc-hg19-to-hg38-chain",
            "ucsc-hg38-to-hs1-chain",
            "1000g-grch38-chr22-bcf",
            "public-umi-amplicon-bam",
        ):
            self.assertIn(ds_id, proc.stdout)


class TestV150BurnInHelpers(unittest.TestCase):
    def setUp(self) -> None:
        self.mod = _load_burnin_module()

    def test_bgzf_roundtrip_multi_block(self) -> None:
        payload = (b"ACGT" * 25_000)  # 100 KB -> 2 BGZF blocks
        encoded = self.mod.encode_bgzf(payload)
        decoded, n_blocks, has_eof = self.mod.parse_bgzf_blocks(encoded)
        self.assertEqual(decoded, payload)
        self.assertEqual(n_blocks, 2)
        self.assertTrue(has_eof)

    def test_liftover_oracle_exact_fraction_and_strand(self) -> None:
        chain = self.mod._format_chain(1000, "chr1", 500, 0, "chr1", 500, "-", 0, [(95, 5, 5), (100, 0, 0)], 1)
        bed = "chr1\t0\t100\tf1\t10\t+\nchr1\t0\t100\tf2\t20\n"
        rc_95, out_95 = self.mod.reference_liftover(chain, bed, min_match="0.95")
        self.assertEqual(rc_95, 0)
        self.assertIn("f1\t10\t-\n", out_95)
        self.assertIn("f2\t20\n", out_95)
        rc_96, out_96 = self.mod.reference_liftover(chain, bed, min_match="0.96")
        self.assertEqual(rc_96, 0)
        self.assertEqual(out_96, "")

    def test_umi_oracle_palindrome_not_duplex(self) -> None:
        sam = [
            "@HD\tVN:1.6\tSO:unsorted",
            "@SQ\tSN:chr1\tLN:1000",
            "r1\t0\tchr1\t10\t60\t4M\t*\t0\t0\tACGT\tIIII\tRX:Z:ACGT-ACGT",
            "r2\t16\tchr1\t10\t60\t4M\t*\t0\t0\tACGT\tIIII\tRX:Z:ACGT-ACGT",
            "r3\t0\tchr1\t20\t60\t4M\t*\t0\t0\tACGT\tIIII\tRX:Z:AAAA-CCCC",
            "r4\t16\tchr1\t20\t60\t4M\t*\t0\t0\tACGT\tIIII\tRX:Z:CCCC-AAAA",
        ]
        res = self.mod.oracle_umi_stats(sam, umi_tag="RX", group_by="coord_and_tag")
        self.assertEqual(res["duplexFamilies"], 1)


class TestV150BurnInEndToEnd(unittest.TestCase):
    def test_deterministic_end_to_end(self) -> None:
        mw_bin = _resolve_moonwater_bin()
        with tempfile.TemporaryDirectory(prefix="mw-test-v150-") as tmp:
            j1 = Path(tmp) / "run1.json"
            j2 = Path(tmp) / "run2.json"
            md = Path(tmp) / "report.md"

            for out_j, out_md in ((j1, md), (j2, None)):
                cmd = [sys.executable, str(BURNIN_SCRIPT), "--cli-bin", str(mw_bin), "--json", str(out_j)]
                if out_md is not None:
                    cmd.extend(["--report-md", str(out_md)])
                proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, check=False)
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)

            raw1 = j1.read_text(encoding="utf-8")
            raw2 = j2.read_text(encoding="utf-8")
            self.assertEqual(raw1, raw2, "JSON report must be byte-for-byte deterministic")

            report = json.loads(raw1)
            self.assertEqual(report["scientificValidation"], "not-provided")
            self.assertEqual(report["casesFailed"], 0)
            self.assertEqual(report["casesPassed"], report["casesTotal"])
            suites = {c["suite"] for c in report["cases"]}
            self.assertEqual(
                suites,
                {"suite-1-liftover", "suite-2-bcf", "suite-3-umi", "suite-4-sv-bnd"},
            )
            for tool in ("bcftools", "samtools", "liftOver"):
                self.assertIn(tool, report["externalReferenceTools"])
                self.assertIn("available", report["externalReferenceTools"][tool])

            md_text = md.read_text(encoding="utf-8")
            self.assertIn('`not-provided`', md_text)
            self.assertIn("suite-1-liftover", md_text)
            self.assertIn("suite-4-sv-bnd", md_text)


if __name__ == "__main__":
    unittest.main()
