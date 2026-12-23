#!/usr/bin/env python3
"""Validate all 4 offline MCP client config templates over live stdio.

Pure Python standard library (zero third-party dependencies, no bytecode cache).
For each template in `examples/mcp/`:
1. Parses JSON and verifies expected client schema (`mcpServers` or `servers`
   with `"type": "stdio"` for VS Code), `--root`, `--read-only`, and
   `--max-inline-bytes`, with zero network URLs or secret env vars.
2. Substitutes the placeholder workspace path and binary path, launches
   `moonwater mcp` with the template's exact CLI flags over stdio, and verifies:
   - `initialize`
   - `notifications/initialized`
   - `tools/list` (10 tools including `moonwater_doctor` and `moonwater_vendor_tool`)
   - `resources/list` (`moonwater://catalog/tools`, `moonwater://catalog/recipes`, and recipes)
   - `tools/call` `moonwater_doctor` (`status == "ok"`, `scientificValidation == "not-provided"`)
   - `tools/call` `moonwater_vendor_tool` is blocked by `--read-only` (`kind == "read_only_mode"`, `exitCode == 3`, no files written)
"""

from __future__ import annotations

import sys

sys.dont_write_bytecode = True

import argparse
import json
import os
import pathlib
import subprocess
import tempfile
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
MCP_DIR = pathlib.Path(__file__).resolve().parent

PLACEHOLDER_ROOT = "/path/to/workspace"

EXPECTED_TOOLS = {
    "moonwater_doctor",
    "moonwater_list_tools",
    "moonwater_describe_tool",
    "moonwater_check_recipe",
    "moonwater_run_tool",
    "moonwater_run_recipe",
    "moonwater_verify_receipt",
    "moonwater_redact_reproducer",
    "moonwater_vendor_tool",
    "moonwater_compile_recipe",
}

CONFIG_SPECS = (
    ("claude_desktop_config.json", "mcpServers", False),
    ("cursor_mcp.json", "mcpServers", False),
    ("vscode_mcp.json", "servers", True),
    ("gemini_settings.json", "mcpServers", False),
)


def resolve_cli_bin(arg: str | None) -> pathlib.Path:
    raw = arg or os.environ.get("MOONWATER_BIN") or str(REPO_ROOT / "target" / "debug" / "moonwater")
    path = pathlib.Path(raw).resolve()
    if not path.is_file():
        raise SystemExit(f"moonwater CLI binary not found: {path}")
    return path


def send_rpc(proc: subprocess.Popen[str], payload: dict[str, Any]) -> None:
    assert proc.stdin is not None
    proc.stdin.write(json.dumps(payload, separators=(",", ":")) + "\n")
    proc.stdin.flush()


def recv_rpc(proc: subprocess.Popen[str], label: str) -> dict[str, Any]:
    assert proc.stdout is not None
    line = proc.stdout.readline()
    if not line:
        stderr = proc.stderr.read() if proc.stderr is not None else ""
        raise AssertionError(f"EOF waiting for RPC response ({label}); stderr={stderr!r}")
    return json.loads(line)


def validate_template(
    filename: str,
    root_key: str,
    require_stdio_type: bool,
    cli_bin: pathlib.Path,
) -> None:
    cfg_path = MCP_DIR / filename
    assert cfg_path.is_file(), f"missing MCP config template: {cfg_path}"
    data = json.loads(cfg_path.read_text(encoding="utf-8"))
    assert root_key in data and "moonwater" in data[root_key], (
        f"{filename}: expected {root_key}.moonwater"
    )
    entry = data[root_key]["moonwater"]
    assert "env" not in entry, f"{filename}: must not define ambient env vars"
    assert "url" not in entry, f"{filename}: offline stdio config must not define url"
    if require_stdio_type:
        assert entry.get("type") == "stdio", f"{filename}: expected type='stdio'"
    assert entry.get("command") == "moonwater", (
        f"{filename}: expected command='moonwater', got {entry.get('command')!r}"
    )

    args = entry.get("args")
    assert isinstance(args, list) and args and args[0] == "mcp", (
        f"{filename}: args must start with 'mcp', got {args!r}"
    )
    assert "--root" in args, f"{filename}: missing --root"
    assert "--read-only" in args, f"{filename}: missing --read-only"
    assert "--max-inline-bytes" in args, f"{filename}: missing --max-inline-bytes"
    root_idx = args.index("--root")
    assert root_idx + 1 < len(args) and args[root_idx + 1] == PLACEHOLDER_ROOT, (
        f"{filename}: expected --root {PLACEHOLDER_ROOT}"
    )

    inline_idx = args.index("--max-inline-bytes")
    assert inline_idx + 1 < len(args), f"{filename}: missing value for --max-inline-bytes"
    inline_val = int(args[inline_idx + 1])
    assert 1 <= inline_val <= 16_777_216, f"{filename}: out-of-range --max-inline-bytes {inline_val}"

    with tempfile.TemporaryDirectory(prefix="moonwater-mcp-cfg-") as ws_str:
        ws = pathlib.Path(ws_str)
        launch_args = [str(cli_bin)] + [
            str(ws) if tok == PLACEHOLDER_ROOT else tok for tok in args
        ]
        proc = subprocess.Popen(
            launch_args,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            # 1. initialize
            send_rpc(
                proc,
                {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {},
                        "clientInfo": {"name": "test_mcp_configs", "version": "1.0.0"},
                    },
                },
            )
            init_resp = recv_rpc(proc, f"{filename}:initialize")
            assert init_resp.get("id") == 1 and "result" in init_resp, init_resp
            init_res = init_resp["result"]
            assert "moonwater" in init_res.get("serverInfo", {}).get("name", "").lower(), init_res
            assert "tools" in init_res.get("capabilities", {}), init_res
            assert "resources" in init_res.get("capabilities", {}), init_res

            send_rpc(proc, {"jsonrpc": "2.0", "method": "notifications/initialized"})

            # 2. tools/list
            send_rpc(proc, {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})
            tools_resp = recv_rpc(proc, f"{filename}:tools/list")
            tools = tools_resp["result"]["tools"]
            tool_names = {t["name"] for t in tools}
            assert tool_names == EXPECTED_TOOLS, (
                f"{filename}: unexpected tool set {sorted(tool_names)}"
            )

            # 3. resources/list
            send_rpc(proc, {"jsonrpc": "2.0", "id": 3, "method": "resources/list", "params": {}})
            res_resp = recv_rpc(proc, f"{filename}:resources/list")
            uris = {r["uri"] for r in res_resp["result"]["resources"]}
            assert "moonwater://catalog/tools" in uris, uris
            assert "moonwater://catalog/recipes" in uris, uris
            assert len(uris) >= 18, f"{filename}: expected 2 catalog + 16 recipe URIs, got {len(uris)}"

            # 4. moonwater_doctor
            send_rpc(
                proc,
                {
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": {"name": "moonwater_doctor", "arguments": {}},
                },
            )
            doc_resp = recv_rpc(proc, f"{filename}:moonwater_doctor")
            doc_res = doc_resp["result"]
            assert doc_res.get("isError") is False, doc_res
            doc_sc = doc_res["structuredContent"]
            assert doc_sc.get("status") == "ok", doc_sc
            assert doc_sc.get("scientificValidation") == "not-provided", doc_sc
            assert doc_sc.get("toolCount") == 44, doc_sc

            # 5. Confirm --read-only blocks moonwater_vendor_tool
            blocked_dir = ws / "should-not-exist"
            send_rpc(
                proc,
                {
                    "jsonrpc": "2.0",
                    "id": 5,
                    "method": "tools/call",
                    "params": {
                        "name": "moonwater_vendor_tool",
                        "arguments": {
                            "tool": "moonwater.seq-detect",
                            "out_dir": str(blocked_dir),
                        },
                    },
                },
            )
            vendor_resp = recv_rpc(proc, f"{filename}:moonwater_vendor_tool")
            vendor_res = vendor_resp["result"]
            assert vendor_res.get("isError") is True, vendor_res
            vendor_err = vendor_res["structuredContent"]
            assert vendor_err.get("kind") == "read_only_mode", vendor_err
            assert vendor_err.get("exitCode") == 3, vendor_err
            assert not blocked_dir.exists(), f"{filename}: --read-only wrote {blocked_dir}"

            if proc.stdin is not None:
                proc.stdin.close()
            exit_code = proc.wait(timeout=10)
            assert exit_code == 0, f"{filename}: mcp exited with {exit_code}"
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)

    print(
        f"PASS {filename} (initialize -> tools/list[10] -> resources/list[{len(uris)}] "
        f"-> doctor[ok] -> vendor_tool[read_only_mode blocked])"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="Validate examples/mcp/*.json over live stdio.")
    parser.add_argument("--cli-bin", help="Path to built moonwater CLI binary.")
    args = parser.parse_args()

    cli_bin = resolve_cli_bin(args.cli_bin)
    for filename, root_key, require_stdio_type in CONFIG_SPECS:
        validate_template(filename, root_key, require_stdio_type, cli_bin)
    print(f"PASS all {len(CONFIG_SPECS)} offline MCP templates validated against {cli_bin.name}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
