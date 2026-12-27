# Bring-Your-Own-Weights (BYOW) MLP Exporter & Parity Verifier

Zero-dependency Python 3.10+ helper ([`export_mlp.py`](export_mlp.py)) for exporting your own frozen MLP / dense classifier weights into standard HuggingFace `.safetensors` + strict `schema.moonwater.mlp-infer.v1` JSON config, and verifying bit-for-bit parity against `moonwater mlp-infer`.

> **Scientific Honesty Notice (Constitution Articles 2 & 7):**
> - Project Moonwater ships **zero clinical model weights**.
> - Every prediction output embeds `modelSha256` and `scientificValidation: "not-provided"`.
> - Model authors own training, calibration, and biological/clinical validation.

---

## 1. Export from PyTorch (`nn.Sequential`)

```python
import torch
import torch.nn as nn
from export_mlp import export_pytorch_sequential, verify_parity

model = nn.Sequential(
    nn.Linear(4, 16),
    nn.LayerNorm(16, eps=1e-5),
    nn.GELU(),
    nn.Linear(16, 3),
).eval()

bundle = export_pytorch_sequential(
    model,
    out_dir="./exported_mlp",
    feature_names=["cg000001", "cg000002", "cg000003", "cg000004"],
    class_labels=["class_alpha", "class_beta", "class_gamma"],
    output_activation="softmax",
    dtype="F32",  # F32 stores compactly (2x less RAM) while accumulating in exact f64
)

# Verify numerical parity against the native Moonwater CLI
x = torch.tensor([[0.8, 0.1, 0.9, 0.2]])
with torch.no_grad():
    expected_probs = torch.softmax(model(x), dim=-1).tolist()

check = verify_parity(
    bundle["modelPath"],
    bundle["configPath"],
    feature_names=["cg000001", "cg000002", "cg000003", "cg000004"],
    samples=[("sample_1", x[0].tolist())],
    expected_probabilities=expected_probs,
)
print("Parity OK:", check["maxAbsDiff"], "modelSha256:", bundle["modelSha256"])
```

## 2. Export from scikit-learn (`StandardScaler` + `MLPClassifier`)

`export_sklearn_mlp` automatically transposes scikit-learn's `[in, out]` `coefs_` matrices to Moonwater/PyTorch `[out, in]` layout and maps an optional leading `StandardScaler` onto a leading `batch_norm` layer (`(x - runningMean) / sqrt(runningVar + eps)`):

```python
from sklearn.neural_network import MLPClassifier
from sklearn.pipeline import Pipeline
from sklearn.preprocessing import StandardScaler
from export_mlp import export_sklearn_mlp, verify_parity

pipe = Pipeline([
    ("scaler", StandardScaler()),
    ("mlp", MLPClassifier(hidden_layer_sizes=(32,), activation="relu", max_iter=200)),
]).fit(X_train, y_train)

bundle = export_sklearn_mlp(
    pipe,
    out_dir="./exported_sklearn_mlp",
    feature_names=feature_names,
)

check = verify_parity(
    bundle["modelPath"],
    bundle["configPath"],
    feature_names=feature_names,
    samples=[("s1", X_test[0].tolist())],
    expected_probabilities=pipe.predict_proba(X_test[:1]).tolist(),
)
```

## 3. Run Locally Across CLI, Compiled Binary, or Zero-Upload Browser WASM

- **Native CLI (with deterministic multi-threading and ADR-0008 receipt):**
  ```bash
  moonwater mlp-infer \
    --model ./exported_mlp/model.safetensors \
    --config @./exported_mlp/model_config.json \
    --features cohort.tsv \
    --threads auto \
    --receipt receipt.json
  ```
- **End-to-end BAM → methylation → MLP recipe:** swap your `model.safetensors` and `layers`/`featureNames`/`classLabels` into [`recipes/nanopore-methylation-to-mlp-infer.json`](../../recipes/nanopore-methylation-to-mlp-infer.json) or [`examples/browser-pipeline-starter`](../browser-pipeline-starter/README.md) (`@moonwater/wasm`).

## 4. Run the Self-Contained Verification Suite

```bash
python3 examples/byow-mlp-export/test_export_mlp.py --cli-bin ./target/release/moonwater
```
