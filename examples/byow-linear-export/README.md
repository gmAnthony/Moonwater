# BYOW Linear & NNLS Exporter (`moonwater.linear-infer@0.1.0`)

Stdlib-only Python helper (`export_linear.py`) for exporting user-owned frozen **masked linear/logistic/softmax classifiers** or **NNLS cell-type deconvolution signature matrices** into deterministic HuggingFace `.safetensors` (`F64` / `F32`) plus a companion `moonwater.linear-infer` JSON config.

> **Honest validation boundary:** Project Moonwater ships zero clinical model weights. All outputs carry `scientificValidation: "not-provided"` and pin `modelSha256` inside ADR-0008 provenance receipts.

## Quick Verification

```bash
python3 examples/byow-linear-export/test_export_linear.py --cli-bin target/debug/moonwater
```
