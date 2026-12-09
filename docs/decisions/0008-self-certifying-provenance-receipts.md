# ADR-0008: Self-Certifying Execution Provenance Receipts (`--receipt` & `moonwater verify-receipt`)

- **Date:** 2026-12-09
- **Status:** Accepted
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/cli` (`crates/cli/src/sha256.rs`, `crates/cli/src/receipt.rs`, `crates/cli/src/lib.rs`, `crates/cli/src/main.rs`, `crates/cli/tests/receipt.rs`) and `skills/moonwater/SKILL.md`
- **Constitutional basis:** `CONSTITUTION.md` Article 3 (Privacy and Execution Boundaries), Article 4 (Explicit Inputs, Outputs, and Provenance), Article 5 (Portability and Numerical Guarantees), Article 8 (Recipes and Reference Assets), Article 10 (Strong Self-Containment), Article 11 (Inspectable Source & Safe Code), and Article 12 (Versioning)

## Context

Every Moonwater microtool and linear recipe declares an exact numerical profile
and deterministic serialization across supported targets (`native`,
`wasm32-unknown-unknown`, `wasm32-wasip1`) and thread counts (ADR-0005,
ADR-0006, ADR-0007). However, without a portable content-addressed record of a
run's inputs, pinned tool or recipe identity, scientific configuration, and
output digest, a researcher, clinical auditor, or downstream AI agent cannot
independently verify offline that an output artifact was produced by an exact
Moonwater invocation on untampered inputs.

Existing workflow provenance logs often suffer from three defects:
1. They embed wall-clock timestamps, local file paths, usernames, or hospital
   hostnames—breaking determinism and risking accidental PHI metadata leakage.
2. They mix execution settings (thread count, memory budgets) into scientific
   identity, breaking verification across machines.
3. They pull in large cryptographic or serialization dependency trees.

## Decisions

### 1. Zero-Dependency Pure-Rust FIPS 180-4 SHA-256 (`crates/cli/src/sha256.rs`)

- Implement textbook FIPS 180-4 SHA-256 directly in `crates/cli/src/sha256.rs`
  with `#![forbid(unsafe_code)]` and **zero external dependencies**
  (Constitution Article 10).
- Validate the implementation in unit tests (running on both native and
  `wasm32-wasip1`) against official NIST FIPS 180-4 test vectors (`""`,
  `"abc"`, `"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"`,
  1,000,000 × `'a'`, block-boundary lengths, and 1-byte streaming chunk
  equivalence).
- Provide streaming I/O adapters (`HashingBufReader<R: BufRead>`,
  `SharedHashingBufReader<R: BufRead>`, and `HashingWriter<W: Write>`) that
  compute `(sha256_hex, byte_count)` on-the-fly in `O(1)` extra memory as bytes
  stream through `run_tool`, `run_tool_multi`, and `run_recipe`.
- After a single-input tool or recipe succeeds, drain any unread trailing bytes
  from the input `HashingBufReader` in `O(1)` memory (so early-stopping tools
  such as `moonwater.seq-detect` still bind the full input stream SHA-256).

### 2. Canonical, Deterministic, Privacy-Safe Receipt Schema (`schemaVersion: "1"`)

Receipts are serialized as compact canonical JSON with lexicographically sorted
keys via `crate::json::JsonValue` (plus a trailing `\n` when written to a file).

#### Tool receipt (`kind: "tool"`)

```json
{
  "config": {"format": "fasta"},
  "decompress": null,
  "inputs": {
    "sequences": {"bytes": 102, "sha256": "<64-lowercase-hex>"}
  },
  "kind": "tool",
  "moonwaterVersion": "0.1.0",
  "output": {"bytes": 176, "sha256": "<64-lowercase-hex>"},
  "schemaVersion": "1",
  "tool": {"id": "moonwater.seq-stats", "version": "0.1.0"}
}
```

- `inputs` is keyed by each tool's exact declared input port name from its
  embedded manifest (`tool_input_ports(tool)`), making single-input tools
  (e.g. `"sequences"`, `"intervals"`, `"variants"`, `"bytes"`, `"reads"`,
  `"compressed"`) and multi-input tools (e.g. `"a"`, `"b"` for
  `moonwater.bed-intersect`) 100% uniform.
- `config` stores the canonicalized scientific JSON configuration object.
- `decompress` is `"gzip"` when `--decompress gzip` was used, or `null`
  otherwise. When `"gzip"`, the raw input stream is hashed **before**
  decompression so the receipt binds the actual `.gz` artifact on disk that the
  verifier passes back to `verify-receipt`.

#### Recipe receipt (`kind: "recipe"`)

```json
{
  "decompress": null,
  "inputs": {
    "input": {"bytes": 102, "sha256": "<64-lowercase-hex>"}
  },
  "kind": "recipe",
  "moonwaterVersion": "0.1.0",
  "output": {"bytes": 176, "sha256": "<64-lowercase-hex>"},
  "recipe": {
    "id": "moonwater.filter-revcomp-stats",
    "sha256": "<canonical-recipe-sha256>",
    "version": "0.1.0"
  },
  "schemaVersion": "1"
}
```

- `recipe.sha256` is the SHA-256 digest of the recipe JSON's canonical
  serialization (`parse_json(recipe_text)?.to_canonical_string()`), invariant
  to formatting/whitespace changes while detecting any change to pinned tool
  versions, step configs, edges, or metadata.

#### Constitutional Invariants

1. **Execution settings excluded (Articles 4 & 5):** `--threads` and resource
   limits (`--max-record-bytes`, `--max-line-bytes`, `--max-records`,
   `--max-distinct-kmers`, `--max-leading-empty-lines`, `--max-output-bytes`)
   are execution settings, not scientific configuration, and MUST NOT appear in
   the receipt identity. Consequently, a receipt generated at `--threads 1`
   verifies cleanly at `--threads 4` (and across Linux, macOS, and WASM).
2. **Zero timestamps, hostnames, or file paths (Articles 3 & 4):** Receipts
   never include wall-clock times, hostnames, usernames, or filesystem paths.
   Running the same tool on identical bytes from different directories or hosts
   produces **byte-for-byte identical** receipt JSON, preventing accidental PHI
   metadata leakage (e.g. patient filenames or hospital hostnames).
3. **Provenance version compatibility (Article 12):** `moonwaterVersion`
   records the CLI version that emitted the receipt. During verification,
   `verify-receipt` resolves the exact pinned `tool.id@tool.version` (or pinned
   recipe steps) rather than requiring `moonwaterVersion` equality, because a
   CLI provenance version update alone is not a scientific breaking change.
4. **Integrity vs authenticity (Article 4):** SHA-256 receipts prove content
   integrity and deterministic reproduction against the pinned Moonwater
   implementation. They do **not** establish publisher identity or biological
   validation (`scientificValidation: "not-provided"`).

### 3. CLI Integration & Verification Semantics (`crates/cli/src/main.rs`)

- **`--receipt <PATH>` on `moonwater run` and `moonwater run-recipe`:**
  - Supported for single-input tools, multi-input tools (`--input-port`),
    recipes, and opt-in `--decompress gzip`.
  - Written **only after** execution succeeds and output has been completely
    flushed (`Ok(())`). Failed runs (input, config, limit, or I/O errors) MUST
    NOT create or overwrite the receipt file.
- **`moonwater verify-receipt <RECEIPT_PATH>`:**
  - Accepts `--input <PATH>` (or stdin), repeatable `--input-port <NAME>=<PATH>`,
    optional `--output <PATH>`, `--recipe <PATH>` (required for recipe
    receipts), `--threads <N>`, execution limits, and `--json`.
  - Strictly parses and validates the receipt (`schemaVersion == "1"`, exact
    allowed keys, 64-character lowercase hex SHA-256 digests, non-negative byte
    counts).
  - Re-executes the pinned tool or recipe offline in `O(1)` extra output RAM
    (`HashingWriter<io::Sink>`), checking:
    1. Recipe canonical SHA-256, ID, and version (when `kind == "recipe"`).
    2. Input stream SHA-256 and byte length for every input port (including
       draining the raw input stream on tool error to distinguish tampered
       inputs from execution-limit errors).
    3. Recomputed output SHA-256 and byte length against `receipt.output`.
    4. Existing `--output <PATH>` file SHA-256 and byte length against
       `receipt.output` when `--output` is provided.
  - **Exit codes:**
    - `0` (`EXIT_OK`): all required checks passed (`--json` emits canonical
      verification report with `"verified":true`, `"inputMatch":true`,
      `"recomputedMatch":true`, and `"outputMatch":true|null`).
    - `1` (`EXIT_IO`): filesystem I/O failure reading receipt, inputs, recipe,
      or output file.
    - `2` (`EXIT_INPUT`): malformed receipt (`kind: "invalid_receipt"`) or any
      hash/byte mismatch (`kind: "receipt_mismatch"` reporting exact field,
      expected SHA-256/bytes, and observed SHA-256/bytes).
    - `3` (`EXIT_CONFIG`): CLI usage error, missing `--recipe` / port bindings,
      or unknown pinned tool/version.
    - `4` (`EXIT_LIMIT`): execution limit exceeded on untampered inputs during
      re-execution.

## Consequences

- Every deterministic `moonwater run` and `moonwater run-recipe` invocation can
  emit a tiny, deterministic, privacy-safe receipt verified offline without
  external dependencies or network access.
- Composability across ADRs is preserved: ADR-0004 (`--decompress gzip`),
  ADR-0005 (bounded streaming recipes), ADR-0006 (`--threads`), and ADR-0007
  (`--input-port`) all work seamlessly with ADR-0008 receipts.
- Future signed attestations (e.g. detached signatures over canonical receipt
  bytes) can layer cleanly on top of `schemaVersion: "1"` without modifying the
  core receipt format.
