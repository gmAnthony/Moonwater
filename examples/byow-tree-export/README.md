# BYOW Decision-Tree Ensemble Exporter (`moonwater.tree-infer@0.1.0`)

Stdlib-only Python helper (`export_tree.py`) for exporting user-owned frozen **XGBoost**, **LightGBM**, and **scikit-learn** axis-aligned decision-tree ensembles (GBDTs and multi-class vector-leaf random forests) into deterministic HuggingFace `.safetensors` (`format: "moonwater.tree-ensemble.v1"`, `F64` / `F32`) or canonical `moonwater-tree-json-v1` JSON plus a companion `moonwater.tree-infer` JSON config.

> **Honest validation boundary:** Project Moonwater ships zero clinical model weights. All outputs carry `scientificValidation: "not-provided"` and pin `modelSha256` inside ADR-0008 provenance receipts.

## Usage

```bash
python3 examples/byow-tree-export/export_tree.py \
  --source xgboost \
  --input model_dump.json \
  --out-model model.safetensors \
  --out-config config.json
```

## Quick Verification

```bash
python3 examples/byow-tree-export/test_export_tree.py --cli-bin target/debug/moonwater
```
