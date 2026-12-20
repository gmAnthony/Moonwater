# Offline Agent MCP Quickstart Templates (`moonwater mcp`)

Copy-pasteable, zero-network stdio configurations for connecting AI desktop and
IDE clients to Project Moonwater's official offline Model Context Protocol
(MCP) server (`moonwater mcp`, [ADR-0022](../../docs/decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)).

> **Security & validation posture (Constitution Articles 2 & 3):**
> `moonwater mcp` is a zero-dependency, `#![forbid(unsafe_code)]`, strictly
> offline JSON-RPC 2.0 stdio server with zero network capability and zero
> telemetry. It auto-detects both newline-delimited JSON-RPC 2.0 and LSP
> `Content-Length:` header framing per message. Every tool output retains
> `scientificValidation: "not-provided"`.

---

## 1. Included Client Templates

Replace `/path/to/workspace` with the absolute directory containing the local
bioinformatics files you want to expose to the agent. If `moonwater` is not on
the GUI app's `PATH`, replace `"moonwater"` with the absolute path to the
binary (for example `/home/you/.local/bin/moonwater` or
`C:\\Users\\you\\.moonwater\\bin\\moonwater.exe`).

| Template File | Client | Typical Destination | Root JSON Key |
| --- | --- | --- | --- |
| [`claude_desktop_config.json`](claude_desktop_config.json) | Claude Desktop | `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS), `~/.config/Claude/claude_desktop_config.json` (Linux), `%APPDATA%\Claude\claude_desktop_config.json` (Windows) | `mcpServers` |
| [`cursor_mcp.json`](cursor_mcp.json) | Cursor | `.cursor/mcp.json` (project) or `~/.cursor/mcp.json` (user) | `mcpServers` |
| [`vscode_mcp.json`](vscode_mcp.json) | VS Code | `.vscode/mcp.json` (workspace) | `servers` (`"type": "stdio"`) |
| [`gemini_settings.json`](gemini_settings.json) | Gemini CLI | `~/.gemini/settings.json` or `.gemini/settings.json` | `mcpServers` |

---

## 2. CLI Flags & Sandbox Controls

All flags below match `moonwater mcp --help` (`crates/cli/src/mcp.rs`):

| Flag | Default | Purpose |
| --- | --- | --- |
| `--root <DIR>` | *(unset)* | Canonicalizes `<DIR>` and sandboxes all filesystem path arguments strictly inside `<DIR>`, rejecting symlink escapes and `..` traversal with `sandbox_violation`. Always set `--root` for desktop/IDE agents. |
| `--read-only` | `false` | Disables all filesystem writes (`output_path`, `receipt_path`), `moonwater_vendor_tool`, and `moonwater_compile_recipe` (returns structured error `kind: "read_only_mode"`, `exitCode: 3`). Inline execution, recipe validation, receipt verification, and inline `moonwater_redact_reproducer` continue to work. |
| `--max-inline-bytes <BYTES>` | `1048576` (1 MiB) | Bounds inline UTF-8/binary previews returned in MCP tool responses (`1..=16777216`). Templates default to `262144` (256 KiB) to avoid bloating agent context windows. |

---

## 3. Read-Only (Default) vs. Writable Workspace Preset

### Read-Only Preset *(Recommended Default — shipped in all 4 templates)*

Use this preset for discovery, QC inspection, receipt verification, inline
reproducer redaction, and safe exploration:

```json
["mcp", "--root", "/path/to/workspace", "--read-only", "--max-inline-bytes", "262144"]
```

### Writable Workspace Preset *(Opt-In)*

Remove `"--read-only"` **only** when you intentionally allow the agent to write
`output_path`/`receipt_path` artifacts, emit zero-dependency vendored Rust code
(`moonwater_vendor_tool`), or emit/compile standalone recipe workspaces
(`moonwater_compile_recipe`) strictly inside `--root`:

```json
["mcp", "--root", "/path/to/workspace", "--max-inline-bytes", "262144"]
```

---

## 4. Exposed Tools & Resources

- **10 tools:** `moonwater_doctor`, `moonwater_list_tools`,
  `moonwater_describe_tool`, `moonwater_check_recipe`, `moonwater_run_tool`,
  `moonwater_run_recipe`, `moonwater_verify_receipt`,
  `moonwater_redact_reproducer`, `moonwater_vendor_tool` *(blocked under
  `--read-only`)*, `moonwater_compile_recipe` *(blocked under `--read-only`)*.
- **Resources (2 catalog + 16 curated recipes via 4 URI patterns):**
  `moonwater://catalog/tools`, `moonwater://catalog/recipes`,
  `moonwater://catalog/tool/<id>`, and `moonwater://recipes/<id-or-slug>`.

---

## 5. Automated Live Stdio Validation

Run the pure-stdlib live stdio validator against a built `moonwater` binary (it
parses all 4 templates, substitutes `--root` and binary path, exercises
`initialize` → `tools/list` → `resources/list` → `moonwater_doctor`, and
verifies `--read-only` blocks `moonwater_vendor_tool`):

```bash
python3 examples/mcp/test_mcp_configs.py --cli-bin "$PWD/target/debug/moonwater"
```
