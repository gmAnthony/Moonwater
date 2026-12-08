# Interface Specification: `moonwater` CLI v1

- **Binary:** `moonwater` (`crates/cli`)
- **Version:** `0.1.0`
- **Dependencies:** Zero external dependencies (internal workspace crates only); `#![forbid(unsafe_code)]`
- **Network / ambient state:** Offline; no network, telemetry, environment-variable defaults, or clock dependence ([Constitution Articles 3 & 4](../../CONSTITUTION.md)).

## 1. Design Principles for Agent Adoption

1. **Single schema everywhere:** `moonwater run <tool> --config '<JSON>'` accepts
   the exact same scientific JSON configuration validated by `moonwater-abi-v1`
   WASM modules and `recipe.json` steps—eliminating bespoke flag guessing.
2. **Self-describing discovery:** `moonwater list --json` and
   `moonwater describe <tool> --json` expose embedded, version-pinned tool
   manifests (ports, `configSchema`, `resolvedDefaults`, analytical Big-O
   `complexity`, and examples) in one deterministic call.
3. **Structured stderr errors and stable exit codes:** Every failure emits one
   canonical JSON object to stderr (`{"exitCode":N,"kind":"...","message":"..."}`,
   plus optional `"line"` and `"record"`) so agents can parse and recover
   deterministically:
   - `0` — success
   - `1` — I/O or filesystem error (`io_error`)
   - `2` — scientific or format input rejection (e.g. `compressed_input`, `length_mismatch`, `missing_header`)
   - `3` — invalid CLI usage, invalid scientific config, or incompatible/invalid recipe (`invalid_config`)
   - `4` — execution resource or arithmetic limit exceeded (`record_too_large`, `too_many_records`, `length_overflow`)
4. **Offline copy-paste (`shadcn/ui` workflow):** `moonwater copy <tool> --to <DIR>`
   writes embedded, version-pinned `#![forbid(unsafe_code)]` Rust source files
   (and optionally `seqio` and companion conformance tests) without requiring
   network access or a repository checkout, refusing to overwrite existing files
   unless `--force` is passed.
5. **In-process linear recipe execution:** `moonwater check-recipe` verifies
   pinned tool versions, step configs, port type + semantic contract equality,
   and linear chain topology (explicitly rejecting cycles and unsupported
   branching); `moonwater run-recipe` executes the validated chain in-process.
