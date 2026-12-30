#!/usr/bin/env python3
"""Parity test verifying export_linear.py outputs run identically in `moonwater run moonwater.linear-infer`."""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))

import export_linear  # noqa: E402

CLI_BIN: Path = REPO_ROOT / "target" / "debug" / "moonwater"


class ByowLinearExportTests(unittest.TestCase):
    def test_linear_softmax_and_abstention_cli_parity(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            td = Path(tmp)
            model_path = td / "lin.safetensors"
            cfg_path = td / "lin.config.json"
            digest = export_linear.export_linear_model(
                weights=[[2.0, 2.0, -1.0, -1.0], [-2.0, -2.0, 1.0, 1.0]],
                bias=[0.0, 0.0],
                out_safetensors=model_path,
                out_config=cfg_path,
                feature_names=["cg1", "cg2", "cg3", "cg4"],
                class_labels=["alpha", "beta"],
                min_observed_features=2,
                min_top_probability=0.9,
            )
            feats = td / "feats.tsv"
            feats.write_text(
                "feature_id\tvalue\tobserved\tvalid_cov\tmod_count\n"
                "cg1\t1.0\t1\t5\t5\n"
                "cg2\t0.8\t1\t5\t4\n"
                "cg3\tNA\t0\t0\t0\n"
                "cg4\tNA\t0\t0\t0\n",
                encoding="utf-8",
            )
            res = subprocess.run(
                [
                    str(CLI_BIN),
                    "run",
                    "moonwater.linear-infer@0.1.0",
                    "--config",
                    cfg_path.read_text(encoding="utf-8"),
                    "--input-port",
                    f"model={model_path}",
                    "--input-port",
                    f"features={feats}",
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            payload = json.loads(res.stdout)
            self.assertEqual(payload["modelSha256"], digest)
            self.assertEqual(payload["scientificValidation"], "not-provided")
            pred = payload["predictions"][0]
            self.assertFalse(pred["abstain"])
            self.assertEqual(pred["predictedClass"], "alpha")
            self.assertAlmostEqual(pred["logits"][0], 7.2, places=6)

    def test_nnls_deconvolution_cli_parity(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            td = Path(tmp)
            model_path = td / "nnls.safetensors"
            cfg_path = td / "nnls.config.json"
            digest = export_linear.export_nnls_signature(
                signature_matrix=[
                    [1.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [0.0, 0.0, 1.0],
                    [1.0, 1.0, 0.0],
                ],
                out_safetensors=model_path,
                out_config=cfg_path,
                class_labels=["type_A", "type_B", "type_C"],
            )
            feats = td / "wide.tsv"
            feats.write_text(
                "sample_id\tcg1\tcg2\tcg3\tcg4\n"
                "s1\t0.25\t0.75\t0.0\t1.0\n",
                encoding="utf-8",
            )
            res = subprocess.run(
                [
                    str(CLI_BIN),
                    "run",
                    "moonwater.linear-infer@0.1.0",
                    "--config",
                    cfg_path.read_text(encoding="utf-8"),
                    "--input-port",
                    f"model={model_path}",
                    "--input-port",
                    f"features={feats}",
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            payload = json.loads(res.stdout)
            self.assertEqual(payload["modelSha256"], digest)
            pred = payload["predictions"][0]
            self.assertEqual(pred["predictedClass"], "type_B")
            self.assertAlmostEqual(pred["probabilities"][0], 0.25, places=6)
            self.assertAlmostEqual(pred["probabilities"][1], 0.75, places=6)
            self.assertAlmostEqual(pred["probabilities"][2], 0.0, places=6)


def main() -> int:
    global CLI_BIN
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli-bin", help="Path to moonwater CLI binary")
    args, remaining = parser.parse_known_args()
    if args.cli_bin:
        CLI_BIN = Path(args.cli_bin).resolve()
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(ByowLinearExportTests)
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    return 0 if result.wasSuccessful() else 1


if __name__ == "__main__":
    raise SystemExit(main())
