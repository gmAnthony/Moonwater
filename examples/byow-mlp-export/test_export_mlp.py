#!/usr/bin/env python3
"""End-to-end stdlib test suite for `examples/byow-mlp-export/export_mlp.py`.

Exercises pure-Python safetensors export, duck-typed PyTorch `nn.Sequential`
export, duck-typed scikit-learn `Pipeline([StandardScaler, MLPClassifier])`
export, multi-submodel ensembles, and live numerical parity against `moonwater mlp-infer`.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from export_mlp import (  # noqa: E402
    build_mlp_config,
    export_mlp_bundle,
    export_pytorch_sequential,
    export_sklearn_mlp,
    verify_parity,
)

CLI_BIN: str = os.environ.get("MOONWATER_BIN", "moonwater")


def _softmax(xs: list[float]) -> list[float]:
    m = max(xs)
    exps = [math.exp(x - m) for x in xs]
    s = sum(exps)
    return [e / s for e in exps]


def _gelu(x: float) -> float:
    return 0.5 * x * (1.0 + math.erf(x / math.sqrt(2.0)))


# Minimal duck-typed PyTorch modules (no `torch` package required in CI)
class Linear:
    def __init__(self, weight: list[list[float]], bias: list[float] | None = None) -> None:
        self.weight = weight
        self.bias = bias


class LayerNorm:
    def __init__(self, weight: list[float], bias: list[float], eps: float = 1e-5) -> None:
        self.weight = weight
        self.bias = bias
        self.eps = eps


class GELU:
    approximate = "none"


class Dropout:
    pass


class Sequential:
    def __init__(self, *mods: object) -> None:
        self._mods = list(mods)

    def children(self) -> list[object]:
        return list(self._mods)


# Minimal duck-typed scikit-learn Pipeline([StandardScaler, MLPClassifier])
class StandardScaler:
    def __init__(self, mean_: list[float], scale_: list[float]) -> None:
        self.mean_ = mean_
        self.scale_ = scale_


class MLPClassifier:
    def __init__(
        self,
        coefs_: list[list[list[float]]],
        intercepts_: list[list[float]],
        classes_: list[str],
        activation: str = "relu",
        out_activation_: str = "softmax",
    ) -> None:
        self.coefs_ = coefs_
        self.intercepts_ = intercepts_
        self.classes_ = classes_
        self.activation = activation
        self.out_activation_ = out_activation_


class Pipeline:
    def __init__(self, steps: list[tuple[str, object]]) -> None:
        self.steps = steps


class ByowMlpExportTests(unittest.TestCase):
    def test_pytorch_sequential_export_and_cli_parity(self) -> None:
        w1 = [
            [0.5, -0.25, 0.75],
            [-0.5, 0.5, 0.25],
        ]
        b1 = [0.1, -0.2]
        ln_w = [1.2, 0.8]
        ln_b = [0.05, -0.05]
        w2 = [
            [1.0, -0.5],
            [-0.25, 0.75],
            [0.4, 0.6],
        ]
        b2 = [0.0, 0.2, -0.1]

        model = Sequential(
            Linear(w1, b1),
            LayerNorm(ln_w, ln_b, eps=1e-5),
            GELU(),
            Dropout(),
            Linear(w2, b2),
        )

        x = [1.0, 2.0, -1.0]
        # Reference forward pass in pure Python f64
        h = [sum(w1[o][i] * x[i] for i in range(3)) + b1[o] for o in range(2)]
        mean = sum(h) / 2.0
        var = sum((v - mean) ** 2 for v in h) / 2.0
        h = [(h[i] - mean) / math.sqrt(var + 1e-5) * ln_w[i] + ln_b[i] for i in range(2)]
        h = [_gelu(v) for v in h]
        logits = [sum(w2[o][i] * h[i] for i in range(2)) + b2[o] for o in range(3)]
        probs = _softmax(logits)

        with tempfile.TemporaryDirectory() as td:
            bundle = export_pytorch_sequential(
                model,
                td,
                feature_names=["f0", "f1", "f2"],
                class_labels=["alpha", "beta", "gamma"],
                dtype="F32",
            )
            check = verify_parity(
                bundle["modelPath"],
                bundle["configPath"],
                feature_names=["f0", "f1", "f2"],
                samples=[("s1", x)],
                expected_probabilities=[probs],
                expected_logits=[logits],
                cli_bin=CLI_BIN,
                tol=1e-5,
            )
            expected_label = ["alpha", "beta", "gamma"][probs.index(max(probs))]
            self.assertEqual(check["result"]["predictions"][0]["predictedLabel"], expected_label)
            self.assertLessEqual(check["maxAbsDiff"], 1e-5)

    def test_sklearn_standard_scaler_mlp_pipeline_export_and_parity(self) -> None:
        scaler = StandardScaler(mean_=[10.0, 20.0], scale_=[2.0, 5.0])
        # sklearn coefs_ shape is [in_features, out_features]
        c1 = [
            [0.5, -0.4],
            [0.3, 0.8],
        ]
        i1 = [0.1, -0.2]
        c2 = [
            [1.0, -0.5],
            [-0.2, 0.9],
        ]
        i2 = [0.05, -0.05]
        pipe = Pipeline(
            [
                ("scaler", scaler),
                ("mlp", MLPClassifier([c1, c2], [i1, i2], classes_=["neg", "pos"], activation="relu")),
            ]
        )

        x = [12.0, 15.0]  # standardized -> [1.0, -1.0]
        xs = [(x[0] - 10.0) / 2.0, (x[1] - 20.0) / 5.0]
        h = [
            max(0.0, xs[0] * c1[0][0] + xs[1] * c1[1][0] + i1[0]),
            max(0.0, xs[0] * c1[0][1] + xs[1] * c1[1][1] + i1[1]),
        ]
        logits = [
            h[0] * c2[0][0] + h[1] * c2[1][0] + i2[0],
            h[0] * c2[0][1] + h[1] * c2[1][1] + i2[1],
        ]
        probs = _softmax(logits)

        with tempfile.TemporaryDirectory() as td:
            bundle = export_sklearn_mlp(pipe, td, feature_names=["a", "b"], dtype="F64")
            check = verify_parity(
                bundle["modelPath"],
                bundle["configPath"],
                feature_names=["a", "b"],
                samples=[("patient_1", x)],
                expected_probabilities=[probs],
                expected_logits=[logits],
                cli_bin=CLI_BIN,
                tol=1e-5,
            )
            self.assertEqual(check["result"]["predictions"][0]["predictedLabel"], "neg")
            self.assertLessEqual(check["maxAbsDiff"], 1e-5)

    def test_bed_values_ensemble_with_abstention_and_threads_parity(self) -> None:
        tensors = {
            "m0.w": [[1.0, -0.5], [-0.5, 1.0]],
            "m1.w": [[0.8, -0.2], [-0.2, 0.8]],
        }
        cfg = build_mlp_config(
            ensemble_models=[
                [{"type": "linear", "weight": "m0.w"}],
                [{"type": "linear", "weight": "m1.w"}],
            ],
            feature_format="bed_values",
            feature_names=["cg1", "cg2"],
            class_labels=["sub_a", "sub_b"],
            missing_feature_policy="zero",
            feature_encoding="bipolar_threshold",
            bipolar_threshold=0.5,
            temperature=1.25,
            abstention={"minCoveredFeatures": 2, "minConfidence": 0.5, "minMargin": 0.1},
        )
        bed = b"chr1\t10\t20\tcg1\t0.80\nchr1\t30\t40\tcg2\t0.20\n"
        with tempfile.TemporaryDirectory() as td:
            bundle = export_mlp_bundle(tensors, cfg, td, dtype="F32")
            r1 = subprocess.run(
                [
                    CLI_BIN,
                    "mlp-infer",
                    "--model",
                    bundle["modelPath"],
                    "--config",
                    f"@{bundle['configPath']}",
                    "--features",
                    "-",
                    "--threads",
                    "1",
                ],
                input=bed,
                capture_output=True,
                check=True,
            )
            r4 = subprocess.run(
                [
                    CLI_BIN,
                    "mlp-infer",
                    "--model",
                    bundle["modelPath"],
                    "--config",
                    f"@{bundle['configPath']}",
                    "--features",
                    "-",
                    "--threads",
                    "4",
                ],
                input=bed,
                capture_output=True,
                check=True,
            )
            self.assertEqual(r1.stdout, r4.stdout)
            parsed = json.loads(r1.stdout.decode("utf-8"))
            self.assertEqual(parsed["modelSha256"], bundle["modelSha256"])
            self.assertFalse(parsed["predictions"][0]["abstained"])
            self.assertEqual(parsed["predictions"][0]["predictedLabel"], "sub_a")


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--cli-bin", default=None)
    args, remaining = ap.parse_known_args()
    if args.cli_bin:
        CLI_BIN = args.cli_bin
    unittest.main(argv=[sys.argv[0], *remaining], verbosity=2)
