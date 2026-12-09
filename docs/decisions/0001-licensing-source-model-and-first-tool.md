# ADR-0001: Licensing, Copy-Pasteable Source Model, Dependency Threshold, and First Microtool

- **Date:** 2026-12-07
- **Status:** Accepted
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** Moonwater core microtools, companion catalog specification, and Phase 1 milestone

## Decisions

1. **Core license (`MIT OR Apache-2.0`)**: All Moonwater core microtool crates
   and shared core libraries (including `crates/seqio`) are dual-licensed under
   `MIT OR Apache-2.0`, matching standard Rust ecosystem practice and
   `calibration/`.
2. **Public, inspectable, copy-pasteable source (`shadcn/ui` model)**: Core
   microtools are developed as clean, self-contained, readable Rust source that
   users may inspect, copy directly into their own projects, and adapt, while
   canonical repository changes remain curated by a small invited maintainer
   group. Every copyable source module carries a concise provenance header
   noting that upstream Moonwater conformance evidence applies only to the
   unmodified version. Optional private extensions, model weights, or restricted
   datasets remain permitted with explicit redistribution metadata.
3. **Self-containment threshold (Article 10)**: Shipped scientific-core crates
   default to zero external dependencies. Introducing an external dependency is
   considered only when replicating the capability cleanly would require more
   than a few days of focused engineering or involves specialized/high-risk
   machinery (e.g., DEFLATE/BGZF, BAM/CRAM, ONNX inference, cryptographic
   primitives).
4. **First real scientific microtool (`seq-stats`)**: Phase 1 starts with
   `seq-stats`—a streaming FASTA/FASTQ summary statistics microtool built on
   `moonwater-seqio`—to exercise the real tool ABI, native + WASM portability,
   differential validation against pinned reference tools, automated catalog
   sealing, and the catalog `Source` tab before expanding into additional
   bioinformatics domains.

## Rationale

- Zero-dependency, concise implementations maximize optimization control,
  portability, auditability, and copy-paste adoption.
- Starting with `seq-stats` builds directly on the existing `moonwater-seqio`
  crate and proves every part of the end-to-end architecture (exact + numerical
  fields, streaming contract, WASM adapter, reference differential testing, and
  copyable source) on a widely understood bioinformatics operation.
