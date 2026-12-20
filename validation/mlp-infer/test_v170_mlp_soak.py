#!/usr/bin/env python3
"""Unit test wrapper for Track 4 v1.7.0 `moonwater.mlp-infer@1.0.0` soak suite."""

from __future__ import annotations

import os
import sys
import unittest
from pathlib import Path

MLP_VAL_DIR = Path(__file__).resolve().parent
if str(MLP_VAL_DIR) not in sys.path:
    sys.path.insert(0, str(MLP_VAL_DIR))

import run_v170_mlp_soak as soak  # noqa: E402


class TestV170MlpSoak(unittest.TestCase):
    def test_full_soak_suite(self) -> None:
        cli_bin = os.environ.get("MOONWATER_BIN")
        wasm_path = os.environ.get("MOONWATER_MLP_WASM")
        report = soak.run_soak(cli_bin=cli_bin, wasm_path=wasm_path)
        self.assertEqual(report["toolRef"], "moonwater.mlp-infer@1.0.0")
        self.assertEqual(report["scientificValidation"], "not-provided")
        self.assertEqual(report["scenariosPassed"], report["scenariosTotal"])
        self.assertGreaterEqual(report["scenariosTotal"], 90)
        self.assertEqual(report["groups"]["arch_depth_norm_activations"], 21)
        self.assertEqual(report["groups"]["ensembles_and_ties"], 18)
        self.assertEqual(report["groups"]["temperature_and_stability"], 35)
        self.assertGreaterEqual(report["groups"]["bipolar_and_abstention"], 15)
        self.assertEqual(report["groups"]["intraop_4tick_and_phi"], 14)


if __name__ == "__main__":
    unittest.main()
