# moonwater-cli (`moonwater`)

Unified, schema-driven, zero-dependency CLI designed for both coding agents and
researchers.

- **Contract:** [`specs/types/moonwater-cli-v1.md`](../../specs/types/moonwater-cli-v1.md)
- **Agent skill:** [`skills/moonwater/SKILL.md`](../../skills/moonwater/SKILL.md)
- **Safety:** `#![forbid(unsafe_code)]`, 0 external dependencies, offline

## Commands

```bash
# 1. Discover tools, ports, defaults, and analytical Big-O complexity
cargo run -p moonwater-cli -- list --json

# 2. Inspect exact JSON config schema, examples, and contracts for one tool
cargo run -p moonwater-cli -- describe moonwater.seq-stats --json

# 3. Run any tool with its exact scientific JSON config (same schema as WASM & recipes)
cargo run -p moonwater-cli -- run moonwater.seq-stats \
  --config '{"format":"fasta"}' \
  --input crates/seq-stats/fixtures/mixed-contigs.fa

# 4. Validate and execute a multi-step recipe in-process (zero shell pipes or temp files)
cargo run -p moonwater-cli -- check-recipe recipes/filter-and-stats.json --json
cargo run -p moonwater-cli -- run-recipe recipes/filter-and-stats.json \
  --input crates/seq-filter/fixtures/contigs.fa

# 5. Copy raw source (+ seqio + conformance tests) or vendor ready-to-compile crates offline
cargo run -p moonwater-cli -- copy moonwater.seq-stats \
  --to ./vendor/moonwater --with-seqio --with-tests --json
cargo run -p moonwater-cli -- vendor --list
cargo run -p moonwater-cli -- vendor moonwater.seq-qual --out ./vendor/moonwater
```
