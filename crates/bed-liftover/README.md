# `moonwater-bed-liftover` (`moonwater.bed-liftover` v0.1.0)

Zero-dependency, `#![forbid(unsafe_code)]` UCSC `.chain` coordinate liftover for plain-text BED3+ intervals ([ADR-0019](../../docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md), [`specs/tools/bed-liftover-v1.md`](../../specs/tools/bed-liftover-v1.md)).

- **Exact base-10 arithmetic:** Evaluates `minMatch` (default `"0.95"`, matching UCSC `liftOver`) using exact `u128` cross-multiplication with zero floating-point drift.
- **Explicit policies:** `unmappedPolicy` (`drop` | `reject`), `multipleMatchPolicy` (`highest_chain_score` | `reject_ambiguous`), `chromMismatchPolicy` (`reject` | `ignore`), and `preserveExtraColumns` (`true` preserves BED4+ and automatically flips BED6 strand on `-` destination chains).
- **Streaming WASM:** Exports `moonwater-abi-v2` + `moonwater-stream-v1` (ports `["chains", "intervals"]`, zero host imports).
- **Copy-pasteable (`MIT OR Apache-2.0`):** `moonwater vendor moonwater.bed-liftover --out ./vendor`.
- **Scientific validation:** `not-provided` (component conformance only).
