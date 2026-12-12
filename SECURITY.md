# Security Policy

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for suspected security vulnerabilities.

Instead, report vulnerabilities privately through **GitHub Private Vulnerability Reporting** on the repository's **Security** tab (`Security → Advisories → Report a vulnerability`).

Please include:

- The affected crate, CLI command, `@moonwater/wasm` API, or `moonwater.dev` component and version.
- Minimal reproduction steps or a synthetic input demonstrating the issue.
- Your assessment of the impact (for example: panic/DoS on malformed input, unbounded memory allocation bypassing execution limits, receipt/hash integrity bypass, or CSP/origin isolation issue).

## Never Attach Patient Data or PHI

Never attach real patient genomics data, identifiable clinical records, or Protected Health Information (PHI) to a public issue, pull request, or vulnerability report.

Before sharing a reproducer derived from real sequencing, interval, or variant data, scrub it locally first with `moonwater redact` (or construct a minimal synthetic reproducer). Note that `moonwater redact` is a grammar-preserving anonymizer for bug reproducers—not legal HIPAA/GDPR de-identification certification.

## Scope & Honest Security Boundaries

Moonwater's design follows [CONSTITUTION.md](CONSTITUTION.md):

- **Offline and local by construction (Article 3):** `moonwater.dev`, `@moonwater/wasm`, the `moonwater` CLI, and the Python SDK perform all processing locally on your machine with zero telemetry and zero file uploads.
- **Memory safety & minimal `unsafe` (Article 11):** All scientific-core crates and the CLI enforce `#![forbid(unsafe_code)]`. The sole reviewed `unsafe` linear-memory FFI boundary is isolated to `crates/wasm-abi`.
- **Zero-host-import WebAssembly:** All shipped Moonwater `.wasm` modules and Bring-Your-Own WASM (BYO-WASM) steps in the Visual Recipe Composer enforce zero WebAssembly host imports (`WebAssembly.Module.imports(mod).length === 0`) and run inside Web Workers under strict Content Security Policy headers.
- **WASM is not a general OS kernel sandbox:** Browser Web Workers and WebAssembly linear memory provide strong memory isolation and zero host-API access, not a hardened multi-tenant OS sandbox against hardware side channels or malicious browser exploits. User-supplied BYO-WASM modules are explicitly marked unverified by the Moonwater catalog and never emit sealed catalog ADR-0008 CLI receipts.
- **Decompression & allocation guardrails:** Opt-in gzip/BGZF decompression and `moonwater-stream-v1` streaming sessions enforce explicit fail-closed resource ceilings (`maxDecompressedBytes`, `maxOutputBytes`, `maxLineBytes`, `maxRecordBytes`, `maxRecords`, `MAX_ALLOC_BYTES`) returning `EXIT_LIMIT` (`4`). Bypassing these limits with a crafted input is in scope as a security bug.
- **No clinical validation claims (Article 2):** Moonwater microtools are deterministic software primitives (`scientificValidation: "not-provided"`). Clinical or diagnostic fitness belongs to the validating laboratory or study.
