#!/usr/bin/env python3
"""Parity test verifying export_tree.py outputs run identically in `moonwater run moonwater.tree-infer`."""

from __future__ import annotations

import argparse
import json
import math
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))

import export_tree  # noqa: E402

CLI_BIN: Path = REPO_ROOT / "target" / "debug" / "moonwater"


def _run_tree_infer(model_path: Path, features_path: Path, config: dict[str, object]) -> dict[str, object]:
    res = subprocess.run(
        [
            str(CLI_BIN),
            "run",
            "moonwater.tree-infer@0.1.0",
            "--config",
            json.dumps(config),
            "--input-port",
            f"model={model_path}",
            "--input-port",
            f"features={features_path}",
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    return json.loads(res.stdout)


class ByowTreeExportTests(unittest.TestCase):
    def test_xgboost_lt_boundary_and_default_left_routing(self) -> None:
        xgb_dump = {
            "feature_names": ["cg1", "cg2"],
            "class_labels": ["neg", "pos"],
            "link": "sigmoid",
            "base_scores": [0.0],
            "trees": [
                {
                    "nodeid": 0,
                    "split": "cg1",
                    "split_condition": 0.5,
                    "yes": 1,
                    "no": 2,
                    "missing": 1,  # default_left = True
                    "children": [
                        {"nodeid": 1, "leaf": -2.0},
                        {
                            "nodeid": 2,
                            "split": "cg2",
                            "split_condition": 0.75,
                            "yes": 3,
                            "no": 4,
                            "missing": 4,  # default_left = False
                            "children": [
                                {"nodeid": 3, "leaf": 0.5},
                                {"nodeid": 4, "leaf": 2.0},
                            ],
                        },
                    ],
                }
            ],
        }
        spec = export_tree.from_xgboost_json(xgb_dump)
        self.assertEqual(spec.split_operator, "lt")

        with tempfile.TemporaryDirectory() as tmp:
            td = Path(tmp)
            st_path = td / "xgb.safetensors"
            js_path = td / "xgb.json"
            st_sha = export_tree.export_ensemble_safetensors(spec, st_path)
            js_sha = export_tree.export_ensemble_json(spec, js_path)

            feats = td / "wide.tsv"
            feats.write_text(
                "sample_id\tcg1\tcg2\n"
                "eq_boundary\t0.5\t0.75\n"
                "below_boundary\t0.499999\t0.0\n"
                "na_default_left\tNA\t0.0\n"
                "na_default_right\t0.9\tNA\n",
                encoding="utf-8",
            )

            out_st = _run_tree_infer(st_path, feats, {"format": "wide_tsv"})
            out_js = _run_tree_infer(js_path, feats, {"format": "wide_tsv", "modelFormat": "json"})

            self.assertEqual(out_st["modelSha256"], st_sha)
            self.assertEqual(out_js["modelSha256"], js_sha)
            self.assertEqual(out_st["scientificValidation"], "not-provided")
            self.assertEqual(out_st["splitOperator"], "lt")
            # Safetensors and canonical JSON predictions must match identically.
            self.assertEqual(out_st["predictions"], out_js["predictions"])

            preds = {p["sampleId"]: p for p in out_st["predictions"]}
            # Under "lt": x == 0.5 -> right; x == 0.75 -> right -> leaf 2.0
            self.assertAlmostEqual(preds["eq_boundary"]["rawScores"][0], 2.0, places=6)
            self.assertEqual(preds["eq_boundary"]["predictedClass"], "pos")
            # Below threshold -> left -> leaf -2.0
            self.assertAlmostEqual(preds["below_boundary"]["rawScores"][0], -2.0, places=6)
            self.assertEqual(preds["below_boundary"]["predictedClass"], "neg")
            # cg1 NA -> missing=yes (default_left) -> leaf -2.0
            self.assertAlmostEqual(preds["na_default_left"]["rawScores"][0], -2.0, places=6)
            self.assertEqual(preds["na_default_left"]["missingSplitsTraversed"], 1)
            # cg1=0.9 -> right, cg2 NA -> missing=no (default_right) -> leaf 2.0
            self.assertAlmostEqual(preds["na_default_right"]["rawScores"][0], 2.0, places=6)
            self.assertEqual(preds["na_default_right"]["missingSplitsTraversed"], 1)

    def test_lightgbm_le_boundary_difference_from_xgboost(self) -> None:
        lgb_dump = {
            "feature_names": ["cg1", "cg2"],
            "class_labels": ["neg", "pos"],
            "num_tree_per_iteration": 1,
            "objective": "binary",
            "tree_info": [
                {
                    "tree_index": 0,
                    "tree_structure": {
                        "split_feature": 0,
                        "threshold": 0.5,
                        "decision_type": "<=",
                        "default_left": False,
                        "left_child": {"leaf_value": -2.0},
                        "right_child": {"leaf_value": 2.0},
                    },
                }
            ],
        }
        spec = export_tree.from_lightgbm_json(lgb_dump)
        self.assertEqual(spec.split_operator, "le")

        with tempfile.TemporaryDirectory() as tmp:
            td = Path(tmp)
            st_path = td / "lgb.safetensors"
            st_sha = export_tree.export_ensemble_safetensors(spec, st_path)
            feats = td / "feats.tsv"
            feats.write_text(
                "feature_id\tvalue\tobserved\tvalid_cov\tmod_count\n"
                "cg1\t0.500000\t1\t10\t5\n"
                "cg2\t0.000000\t1\t10\t0\n",
                encoding="utf-8",
            )
            out = _run_tree_infer(st_path, feats, {"format": "feature_tsv"})
            self.assertEqual(out["modelSha256"], st_sha)
            self.assertEqual(out["splitOperator"], "le")
            # Under "le": x == 0.5 <= 0.5 is TRUE -> goes LEFT -> leaf -2.0 (opposite of XGBoost "lt"!)
            p0 = out["predictions"][0]
            self.assertAlmostEqual(p0["rawScores"][0], -2.0, places=6)
            expected_p1 = 1.0 / (1.0 + math.exp(2.0))
            self.assertAlmostEqual(p0["probabilities"][1], expected_p1, places=6)
            self.assertEqual(p0["predictedClass"], "neg")

    def test_sklearn_vector_leaf_multiclass_random_forest(self) -> None:
        sk_dict = {
            "feature_names": ["f0", "f1", "f2"],
            "class_labels": ["cls_A", "cls_B", "cls_C"],
            "link": "mean_proba",
            "vector_leaves": True,
            "trees": [
                {
                    "feature": [0, -2, -2],
                    "threshold": [0.5, -2.0, -2.0],
                    "children_left": [1, -1, -1],
                    "children_right": [2, -1, -1],
                    "value": [[10.0, 10.0, 10.0], [8.0, 1.0, 1.0], [1.0, 7.0, 2.0]],
                    "missing_go_to_left": [True, False, False],
                },
                {
                    "feature": [1, -2, -2],
                    "threshold": [0.5, -2.0, -2.0],
                    "children_left": [1, -1, -1],
                    "children_right": [2, -1, -1],
                    "value": [[10.0, 10.0, 10.0], [6.0, 2.0, 2.0], [2.0, 2.0, 6.0]],
                    "missing_go_to_left": [False, False, False],
                },
            ],
        }
        spec = export_tree.from_sklearn_dict(sk_dict)
        self.assertEqual(spec.split_operator, "le")
        self.assertEqual(spec.tree_class_index, [-1, -1])

        with tempfile.TemporaryDirectory() as tmp:
            td = Path(tmp)
            st_path = td / "rf.safetensors"
            st_sha = export_tree.export_ensemble_safetensors(spec, st_path)
            feats = td / "wide.tsv"
            feats.write_text(
                "sample_id\tf0\tf1\tf2\n"
                "s1\t0.5\t0.5\t0.0\n"
                "s2\tNA\tNA\t0.0\n",
                encoding="utf-8",
            )
            out = _run_tree_infer(st_path, feats, {"format": "wide_tsv"})
            self.assertEqual(out["modelSha256"], st_sha)
            self.assertEqual(out["link"], "mean_proba")
            p1, p2 = out["predictions"]
            self.assertEqual(p1["predictedClass"], "cls_A")
            self.assertEqual(p1["probabilities"], [0.7, 0.15, 0.15])
            self.assertEqual(p2["predictedClass"], "cls_A")
            self.assertEqual(p2["probabilities"], [0.5, 0.15, 0.35])
            self.assertEqual(p2["missingSplitsTraversed"], 2)


def main() -> int:
    global CLI_BIN
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli-bin", help="Path to moonwater CLI binary")
    args, _remaining = parser.parse_known_args()
    if args.cli_bin:
        CLI_BIN = Path(args.cli_bin).resolve()
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(ByowTreeExportTests)
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    return 0 if result.wasSuccessful() else 1


if __name__ == "__main__":
    raise SystemExit(main())
