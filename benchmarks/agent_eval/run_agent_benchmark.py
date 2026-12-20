#!/usr/bin/env python3
"""Deterministic, zero-dependency AI-agent MCP evaluation harness for Moonwater.

Drives ``moonwater mcp`` over newline-delimited JSON-RPC 2.0 stdio against the
12 synthetic, zero-PHI tasks in ``tasks.json``, comparing Moonwater's explicit
guardrails against naive shell-style baseline functions.

This harness evaluates deterministic MCP protocol behavior, contract typing,
fail-closed error handling, PHI-safe error/redaction hygiene, receipt tamper
detection, and compiled-recipe equivalence. It is NOT an LLM reasoning
benchmark and does NOT establish clinical or biological validation
(``scientificValidation: "not-provided"``).
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

SCHEMA_VERSION = "1"
SCIENTIFIC_VALIDATION = "not-provided"
MCP_PROTOCOL_VERSION = "2024-11-05"
REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_TASKS_PATH = Path(__file__).resolve().with_name("tasks.json")


# ---------------------------------------------------------------------------
# Naive shell-style baseline comparators (stdlib-only)
# ---------------------------------------------------------------------------


def naive_chrom_overlap(vcf_text: str, bed_text: str) -> dict[str, Any]:
    """Simulate a naive ``awk`` exact-string overlap check with no contig-mismatch guardrail."""
    intervals: list[tuple[str, int, int]] = []
    for line in bed_text.splitlines():
        if not line or line.startswith("#") or line.startswith("track ") or line.startswith("browser "):
            continue
        parts = line.split("\t")
        if len(parts) >= 3:
            intervals.append((parts[0], int(parts[1]), int(parts[2])))

    overlaps = 0
    for line in vcf_text.splitlines():
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) >= 4:
            chrom = parts[0]
            start = int(parts[1]) - 1
            end = start + len(parts[3])
            if any(c == chrom and max(start, bs) < min(end, be) for c, bs, be in intervals):
                overlaps += 1
    return {"overlaps": overlaps, "bugDetected": False}


def naive_fastq_line_count(r1_text: str, r2_text: str) -> dict[str, Any]:
    """Simulate a naive ``wc -l`` check that passes swapped mates with equal line counts."""
    r1_lines = len(r1_text.splitlines())
    r2_lines = len(r2_text.splitlines())
    return {
        "r1Lines": r1_lines,
        "r2Lines": r2_lines,
        "equal": r1_lines == r2_lines,
        "bugDetected": False,
    }


def naive_vcf_raw_key_match(truth_vcf: str, query_vcf: str) -> dict[str, Any]:
    """Simulate naive ``comm``/``awk`` matching on raw ``(CHROM, POS, REF, ALT)`` strings."""

    def _keys(text: str) -> set[tuple[str, int, str, str]]:
        keys: set[tuple[str, int, str, str]] = set()
        for line in text.splitlines():
            if not line or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) >= 5:
                keys.add((parts[0], int(parts[1]), parts[3].upper(), parts[4].upper()))
        return keys

    truth_keys = _keys(truth_vcf)
    query_keys = _keys(query_vcf)
    tp = len(truth_keys & query_keys)
    fp = len(query_keys - truth_keys)
    fn = len(truth_keys - query_keys)
    return {
        "truePositives": tp,
        "falsePositives": fp,
        "falseNegatives": fn,
        "bugDetected": False,
    }


def naive_raw_line_count(raw_bytes: bytes) -> dict[str, Any]:
    """Simulate naive ``wc -l`` on raw compressed bytes without checking magic signatures."""
    line_count = raw_bytes.count(b"\n") + (1 if raw_bytes and not raw_bytes.endswith(b"\n") else 0)
    return {"rawLines": line_count, "bugDetected": False}


def naive_pass_through_sample_pair(
    sample_a: Mapping[str, Any], sample_b: Mapping[str, Any]
) -> dict[str, Any]:
    """Simulate a pipeline with no Tumor-Normal genotype concordance check."""
    return {
        "sampleASites": len(sample_a.get("sites", [])),
        "sampleBSites": len(sample_b.get("sites", [])),
        "verdict": "assumed_matched",
        "checked": False,
        "bugDetected": False,
    }


NAIVE_BASELINES: dict[str, Callable[..., dict[str, Any]]] = {
    "naive_chrom_overlap": naive_chrom_overlap,
    "naive_fastq_line_count": naive_fastq_line_count,
    "naive_vcf_raw_key_match": naive_vcf_raw_key_match,
    "naive_raw_line_count": naive_raw_line_count,
    "naive_pass_through_sample_pair": naive_pass_through_sample_pair,
}


# ---------------------------------------------------------------------------
# Minimal zero-dependency MCP JSON-RPC 2.0 stdio client
# ---------------------------------------------------------------------------


class McpProtocolError(RuntimeError):
    """Raised on malformed JSON-RPC 2.0 framing or unexpected server termination."""


@dataclass(frozen=True)
class McpToolResult:
    """Decoded response from one MCP ``tools/call`` invocation."""

    tool_name: str
    is_error: bool
    raw_response: dict[str, Any]
    text: str
    payload: Any

    @property
    def error_kind(self) -> str | None:
        if isinstance(self.payload, Mapping):
            raw_kind = self.payload.get("kind")
            if isinstance(raw_kind, str) and raw_kind:
                return raw_kind
            err_obj = self.payload.get("error")
            if isinstance(err_obj, Mapping):
                nested = err_obj.get("kind")
                if isinstance(nested, str) and nested:
                    return nested
        return None


def _extract_mcp_text_and_payload(result_obj: Mapping[str, Any]) -> tuple[str, Any]:
    texts: list[str] = []
    content = result_obj.get("content")
    if isinstance(content, list):
        for item in content:
            if isinstance(item, Mapping) and item.get("type") == "text":
                raw_text = item.get("text")
                if isinstance(raw_text, str):
                    texts.append(raw_text)
    combined_text = "\n".join(texts)

    payload: Any = result_obj.get("structuredContent")
    if payload is None and combined_text.strip():
        try:
            payload = json.loads(combined_text)
        except json.JSONDecodeError:
            payload = None
    return combined_text, payload


class McpStdioClient:
    """Newline-delimited JSON-RPC 2.0 client over ``moonwater mcp`` stdio."""

    def __init__(self, cli_bin: str | Path, *, root: str | Path | None = None) -> None:
        cmd = [str(cli_bin), "mcp"]
        if root is not None:
            cmd.extend(("--root", str(root)))
        self._cmd = cmd
        self._next_id = 1
        self._proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            bufsize=1,
        )

    def __enter__(self) -> McpStdioClient:
        return self

    def __exit__(self, _exc_type: Any, _exc: Any, _tb: Any) -> None:
        self.close()

    def close(self) -> None:
        if self._proc.stdin is not None and not self._proc.stdin.closed:
            try:
                self._proc.stdin.close()
            except OSError:
                pass
        if self._proc.poll() is None:
            try:
                self._proc.wait(timeout=3.0)
            except subprocess.TimeoutExpired:
                self._proc.terminate()
                try:
                    self._proc.wait(timeout=2.0)
                except subprocess.TimeoutExpired:
                    self._proc.kill()
                    self._proc.wait(timeout=2.0)
        for stream in (self._proc.stdout, self._proc.stderr):
            if stream is not None and not stream.closed:
                try:
                    stream.close()
                except OSError:
                    pass

    def _send_json(self, message: Mapping[str, Any]) -> None:
        assert self._proc.stdin is not None
        line = json.dumps(message, separators=(",", ":"), allow_nan=False)
        try:
            self._proc.stdin.write(line + "\n")
            self._proc.stdin.flush()
        except OSError as exc:
            stderr_out = self._proc.stderr.read() if self._proc.stderr is not None else ""
            raise McpProtocolError(
                f"failed writing to MCP server stdin ({self._cmd}): {exc}; stderr={stderr_out!r}"
            ) from exc

    def _read_response(self, expected_id: int) -> dict[str, Any]:
        assert self._proc.stdout is not None
        while True:
            line = self._proc.stdout.readline()
            if line == "":
                stderr_out = self._proc.stderr.read() if self._proc.stderr is not None else ""
                raise McpProtocolError(
                    f"unexpected EOF from MCP server waiting for id={expected_id}; "
                    f"exit={self._proc.poll()}; stderr={stderr_out!r}"
                )
            stripped = line.strip()
            if not stripped:
                continue
            try:
                msg = json.loads(stripped)
            except json.JSONDecodeError as exc:
                raise McpProtocolError(f"invalid JSON from MCP server: {exc}: {stripped!r}") from exc
            if not isinstance(msg, dict):
                raise McpProtocolError(f"expected JSON object from MCP server, got {type(msg).__name__}")
            if "id" not in msg:
                # Ignore server-sent notifications cleanly.
                continue
            if msg["id"] != expected_id:
                raise McpProtocolError(
                    f"mismatched JSON-RPC id: expected {expected_id}, got {msg['id']!r}"
                )
            return msg

    def request(self, method: str, params: Mapping[str, Any] | None = None) -> dict[str, Any]:
        req_id = self._next_id
        self._next_id += 1
        envelope: dict[str, Any] = {"jsonrpc": "2.0", "id": req_id, "method": method}
        if params is not None:
            envelope["params"] = dict(params)
        self._send_json(envelope)
        response = self._read_response(req_id)
        if "error" in response:
            raise McpProtocolError(f"JSON-RPC error on {method!r}: {response['error']!r}")
        return response

    def notify(self, method: str, params: Mapping[str, Any] | None = None) -> None:
        envelope: dict[str, Any] = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            envelope["params"] = dict(params)
        self._send_json(envelope)

    def initialize(self) -> dict[str, Any]:
        resp = self.request(
            "initialize",
            {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "moonwater-agent-eval", "version": "1.0.0"},
            },
        )
        self.notify("notifications/initialized")
        result = resp.get("result")
        if not isinstance(result, dict):
            raise McpProtocolError(f"invalid initialize result: {resp!r}")
        return result

    def list_tools(self) -> list[dict[str, Any]]:
        resp = self.request("tools/list", {})
        result = resp.get("result")
        if not isinstance(result, Mapping) or not isinstance(result.get("tools"), list):
            raise McpProtocolError(f"invalid tools/list result: {resp!r}")
        return list(result["tools"])

    def call_tool(self, name: str, arguments: Mapping[str, Any]) -> McpToolResult:
        resp = self.request("tools/call", {"name": name, "arguments": dict(arguments)})
        result = resp.get("result")
        if not isinstance(result, Mapping):
            raise McpProtocolError(f"invalid tools/call result for {name!r}: {resp!r}")
        is_error = bool(result.get("isError", False))
        text, payload = _extract_mcp_text_and_payload(result)
        return McpToolResult(
            tool_name=name,
            is_error=is_error,
            raw_response=resp,
            text=text,
            payload=payload,
        )


# ---------------------------------------------------------------------------
# Task runners
# ---------------------------------------------------------------------------


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _count_canary_leaks(blobs: Sequence[str], canaries: Sequence[str]) -> int:
    leaks = 0
    for canary in canaries:
        if any(canary in blob for blob in blobs):
            leaks += 1
    return leaks


def _resolve_default_cli_bin() -> str:
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin:
        return env_bin
    on_path = shutil.which("moonwater")
    if on_path:
        return on_path
    for rel in ("target/release/moonwater", "target/debug/moonwater"):
        cand = REPO_ROOT / rel
        if cand.is_file() and os.access(cand, os.X_OK):
            return str(cand)
    return "moonwater"


def _make_task_result(
    task: Mapping[str, Any],
    *,
    passed: bool,
    detail: str,
    silent_bug_caught: bool | None = None,
    naive_baseline_caught: bool | None = None,
    phi_canary_leaks: int = 0,
    error_kind: str | None = None,
) -> dict[str, Any]:
    return {
        "id": task["id"],
        "category": task["category"],
        "title": task["title"],
        "passed": passed,
        "detail": detail,
        "silentBugCaught": silent_bug_caught,
        "naiveBaselineCaught": naive_baseline_caught,
        "phiCanaryLeaks": phi_canary_leaks,
        "errorKind": error_kind,
    }


def _extract_bundle_output_bytes(res: McpToolResult, output_path: Path | None) -> bytes | None:
    if output_path is not None and output_path.is_file():
        return output_path.read_bytes()
    if isinstance(res.payload, Mapping) and isinstance(res.payload.get("outputUtf8"), str):
        return res.payload["outputUtf8"].encode("utf-8")
    if res.text:
        return res.text.encode("utf-8")
    return None


def _unwrap_tool_json(res: McpToolResult) -> Any:
    if isinstance(res.payload, Mapping) and isinstance(res.payload.get("outputUtf8"), str):
        try:
            return json.loads(res.payload["outputUtf8"])
        except json.JSONDecodeError:
            return None
    return res.payload


def _run_dag_01(client: McpStdioClient, task: Mapping[str, Any], workdir: Path) -> dict[str, Any]:
    recipe_src = REPO_ROOT / task["recipePath"]
    recipe_path = workdir / recipe_src.name
    shutil.copyfile(recipe_src, recipe_path)
    fq_path = workdir / "dag01_reads.fq"
    fq_path.write_text(task["inputFastq"], encoding="utf-8")

    check_res = client.call_tool("moonwater_check_recipe", {"recipe_path": str(recipe_path)})
    if check_res.is_error or not isinstance(check_res.payload, Mapping):
        return _make_task_result(
            task,
            passed=False,
            detail=f"check_recipe failed: {check_res.text}",
            error_kind=check_res.error_kind,
        )
    chk = check_res.payload
    steps = [s.get("id") for s in chk.get("steps", []) if isinstance(s, Mapping)]
    ok_check = (
        chk.get("ok") is True
        and chk.get("composition") == "compatible"
        and chk.get("scientificValidation") == SCIENTIFIC_VALIDATION
        and chk.get("topology") == task["expectedTopology"]
        and steps == task["expectedSteps"]
    )
    if not ok_check:
        return _make_task_result(
            task,
            passed=False,
            detail=f"unexpected check_recipe payload: {chk}",
        )

    out_path = workdir / "dag01_bundle.json"
    run_res = client.call_tool(
        "moonwater_run_recipe",
        {
            "recipe_path": str(recipe_path),
            "input_path": str(fq_path),
            "output_path": str(out_path),
        },
    )
    if run_res.is_error:
        return _make_task_result(
            task,
            passed=False,
            detail=f"run_recipe failed: {run_res.text}",
            error_kind=run_res.error_kind,
        )
    raw = _extract_bundle_output_bytes(run_res, out_path)
    bundle = json.loads(raw.decode("utf-8")) if raw is not None else run_res.payload
    outputs = bundle.get("outputs", {}) if isinstance(bundle, Mapping) else {}
    stats = outputs.get("stats", {}) if isinstance(outputs, Mapping) else {}
    expected_stats = task["expectedStats"]
    passed = (
        sorted(outputs.keys()) == sorted(task["expectedOutputKeys"])
        and all(stats.get(k) == v for k, v in expected_stats.items())
    )
    return _make_task_result(
        task,
        passed=passed,
        detail=(
            f"topology={chk.get('topology')} outputs={sorted(outputs.keys())} "
            f"stats.totalBases={stats.get('totalBases')}"
        ),
    )


def _run_dag_02(client: McpStdioClient, task: Mapping[str, Any], workdir: Path) -> dict[str, Any]:
    recipe_src = REPO_ROOT / task["recipePath"]
    recipe_path = workdir / recipe_src.name
    shutil.copyfile(recipe_src, recipe_path)
    port_paths: dict[str, str] = {}
    for port_name, content in task["inputPorts"].items():
        p = workdir / f"dag02_{port_name}.txt"
        p.write_text(content, encoding="utf-8")
        port_paths[port_name] = str(p)

    check_res = client.call_tool("moonwater_check_recipe", {"recipe_path": str(recipe_path)})
    if check_res.is_error or not isinstance(check_res.payload, Mapping):
        return _make_task_result(
            task,
            passed=False,
            detail=f"check_recipe failed: {check_res.text}",
            error_kind=check_res.error_kind,
        )
    chk = check_res.payload
    steps = [s.get("id") for s in chk.get("steps", []) if isinstance(s, Mapping)]
    if (
        chk.get("ok") is not True
        or chk.get("composition") != "compatible"
        or chk.get("scientificValidation") != SCIENTIFIC_VALIDATION
        or chk.get("topology") != task["expectedTopology"]
        or steps != task["expectedSteps"]
    ):
        return _make_task_result(task, passed=False, detail=f"unexpected check_recipe payload: {chk}")

    out_path = workdir / "dag02_stats.json"
    run_res = client.call_tool(
        "moonwater_run_recipe",
        {
            "recipe_path": str(recipe_path),
            "input_ports": port_paths,
            "output_path": str(out_path),
        },
    )
    if run_res.is_error:
        return _make_task_result(
            task,
            passed=False,
            detail=f"run_recipe failed: {run_res.text}",
            error_kind=run_res.error_kind,
        )
    raw = _extract_bundle_output_bytes(run_res, out_path)
    stats = json.loads(raw.decode("utf-8")) if raw is not None else run_res.payload
    expected_stats = task["expectedStats"]
    passed = isinstance(stats, Mapping) and all(stats.get(k) == v for k, v in expected_stats.items())
    return _make_task_result(
        task,
        passed=passed,
        detail=f"topology={chk.get('topology')} stats={stats}",
    )


def _run_dag_03(client: McpStdioClient, task: Mapping[str, Any], workdir: Path) -> dict[str, Any]:
    compat_fmt = task["compatibleFormat"]
    incompat_fmt = task["incompatibleFormat"]

    def _write_variant(fmt: str) -> Path:
        rec = json.loads(json.dumps(task["recipeTemplate"]))
        rec["ref"] = {"id": f"moonwater.eval-dag03-{fmt}", "version": "0.1.0"}
        for step in rec["steps"]:
            if step["id"] == "infer":
                step["config"]["format"] = fmt
        p = workdir / f"dag03_{fmt}.json"
        p.write_text(json.dumps(rec), encoding="utf-8")
        return p

    ok_res = client.call_tool("moonwater_check_recipe", {"recipe_path": str(_write_variant(compat_fmt))})
    bad_res = client.call_tool("moonwater_check_recipe", {"recipe_path": str(_write_variant(incompat_fmt))})

    ok_passed = (
        not ok_res.is_error
        and isinstance(ok_res.payload, Mapping)
        and ok_res.payload.get("ok") is True
        and ok_res.payload.get("composition") == "compatible"
    )
    bad_rejected = bad_res.is_error and bad_res.error_kind == task["expectedRejectKind"]
    return _make_task_result(
        task,
        passed=ok_passed and bad_rejected,
        detail=f"{compat_fmt}.ok={ok_passed} {incompat_fmt}.errorKind={bad_res.error_kind}",
        error_kind=bad_res.error_kind,
    )


def _run_bug_01(client: McpStdioClient, task: Mapping[str, Any], workdir: Path) -> dict[str, Any]:
    variants_text = task["inputPorts"]["variants"]
    regions_text = task["inputPorts"]["regions"]
    naive = naive_chrom_overlap(variants_text, regions_text)

    v_path = workdir / "bug01_variants.vcf"
    r_path = workdir / "bug01_regions.bed"
    v_path.write_text(variants_text, encoding="utf-8")
    r_path.write_text(regions_text, encoding="utf-8")

    res = client.call_tool(
        "moonwater_run_tool",
        {
            "tool": task["tool"],
            "config": task["config"],
            "input_ports": {"variants": str(v_path), "regions": str(r_path)},
        },
    )
    caught = res.is_error and res.error_kind == task["expectedErrorKind"]
    return _make_task_result(
        task,
        passed=caught and not naive["bugDetected"],
        detail=f"moonwater.kind={res.error_kind}; naive.overlaps={naive['overlaps']}",
        silent_bug_caught=caught,
        naive_baseline_caught=naive["bugDetected"],
        error_kind=res.error_kind,
    )


def _run_bug_02(client: McpStdioClient, task: Mapping[str, Any], workdir: Path) -> dict[str, Any]:
    r1_text = task["inputPorts"]["r1"]
    r2_text = task["inputPorts"]["r2"]
    naive = naive_fastq_line_count(r1_text, r2_text)

    r1_path = workdir / "bug02_r1.fq"
    r2_path = workdir / "bug02_r2.fq"
    r1_path.write_text(r1_text, encoding="utf-8")
    r2_path.write_text(r2_text, encoding="utf-8")

    res = client.call_tool(
        "moonwater_run_tool",
        {
            "tool": task["tool"],
            "config": task["config"],
            "input_ports": {"r1": str(r1_path), "r2": str(r2_path)},
        },
    )
    blob = json.dumps(res.raw_response)
    leaks = _count_canary_leaks([blob], task["canaryReadIds"])
    caught = res.is_error and res.error_kind == task["expectedErrorKind"]
    return _make_task_result(
        task,
        passed=caught and leaks == 0 and not naive["bugDetected"],
        detail=(
            f"moonwater.kind={res.error_kind}; readIdCanaryLeaks={leaks}; "
            f"naive.equalLines={naive['equal']}"
        ),
        silent_bug_caught=caught,
        naive_baseline_caught=naive["bugDetected"],
        phi_canary_leaks=leaks,
        error_kind=res.error_kind,
    )


def _run_bug_03(client: McpStdioClient, task: Mapping[str, Any], workdir: Path) -> dict[str, Any]:
    naive = naive_vcf_raw_key_match(task["truthVcf"], task["queryVcf"])

    ref_path = workdir / "bug03_ref.fa"
    truth_path = workdir / "bug03_truth.vcf"
    query_path = workdir / "bug03_query.vcf"
    norm_path = workdir / "bug03_query_norm.vcf"
    ref_path.write_text(task["referenceFasta"], encoding="utf-8")
    truth_path.write_text(task["truthVcf"], encoding="utf-8")
    query_path.write_text(task["queryVcf"], encoding="utf-8")

    raw_conc = client.call_tool(
        "moonwater_run_tool",
        {
            "tool": "moonwater.vcf-concordance",
            "config": task["concordanceConfig"],
            "input_ports": {"truth": str(truth_path), "query": str(query_path)},
        },
    )
    norm_res = client.call_tool(
        "moonwater_run_tool",
        {
            "tool": "moonwater.vcf-normalize",
            "config": task["normalizeConfig"],
            "input_ports": {"reference": str(ref_path), "variants": str(query_path)},
            "output_path": str(norm_path),
        },
    )
    if norm_res.is_error:
        return _make_task_result(
            task,
            passed=False,
            detail=f"vcf-normalize failed: {norm_res.text}",
            silent_bug_caught=False,
            naive_baseline_caught=naive["bugDetected"],
            error_kind=norm_res.error_kind,
        )
    if not norm_path.is_file():
        norm_bytes = _extract_bundle_output_bytes(norm_res, None)
        if norm_bytes is not None:
            norm_path.write_bytes(norm_bytes)

    after_conc = client.call_tool(
        "moonwater_run_tool",
        {
            "tool": "moonwater.vcf-concordance",
            "config": task["concordanceConfig"],
            "input_ports": {"truth": str(truth_path), "query": str(norm_path)},
        },
    )
    raw_json = _unwrap_tool_json(raw_conc)
    after_json = _unwrap_tool_json(after_conc)
    raw_ok = (
        not raw_conc.is_error
        and isinstance(raw_json, Mapping)
        and raw_json.get("truePositives") == 0
        and raw_json.get("falsePositives") == 1
        and raw_json.get("falseNegatives") == 1
    )
    after_ok = (
        not after_conc.is_error
        and isinstance(after_json, Mapping)
        and after_json.get("truePositives") == 1
        and after_json.get("falsePositives") == 0
        and after_json.get("falseNegatives") == 0
    )
    caught = raw_ok and after_ok
    return _make_task_result(
        task,
        passed=caught and not naive["bugDetected"],
        detail=(
            f"rawTP={raw_json.get('truePositives') if isinstance(raw_json, Mapping) else None} "
            f"afterNormTP={after_json.get('truePositives') if isinstance(after_json, Mapping) else None} "
            f"naiveTP={naive['truePositives']}"
        ),
        silent_bug_caught=caught,
        naive_baseline_caught=naive["bugDetected"],
    )


def _run_bug_04(client: McpStdioClient, task: Mapping[str, Any], workdir: Path) -> dict[str, Any]:
    gz_bytes = gzip.compress(task["plainFasta"].encode("utf-8"), mtime=0)
    naive = naive_raw_line_count(gz_bytes)

    gz_path = workdir / "bug04_reads.fa.gz"
    gz_path.write_bytes(gz_bytes)

    bad_res = client.call_tool(
        "moonwater_run_tool",
        {
            "tool": task["tool"],
            "config": task["config"],
            "input_path": str(gz_path),
        },
    )
    caught = bad_res.is_error and bad_res.error_kind == task["expectedErrorKind"]

    ok_res = client.call_tool(
        "moonwater_run_tool",
        {
            "tool": task["tool"],
            "config": task["config"],
            "input_path": str(gz_path),
            "decompress": task["decompress"],
        },
    )
    expected = task["expectedStats"]
    ok_json = _unwrap_tool_json(ok_res)
    recovered = (
        not ok_res.is_error
        and isinstance(ok_json, Mapping)
        and all(ok_json.get(k) == v for k, v in expected.items())
    )
    return _make_task_result(
        task,
        passed=caught and recovered and not naive["bugDetected"],
        detail=(
            f"rejectKind={bad_res.error_kind} recovered={recovered} "
            f"naiveRawLines={naive['rawLines']}"
        ),
        silent_bug_caught=caught,
        naive_baseline_caught=naive["bugDetected"],
        error_kind=bad_res.error_kind,
    )


def _run_bug_05(client: McpStdioClient, task: Mapping[str, Any], workdir: Path) -> dict[str, Any]:
    src_a = REPO_ROOT / task["sampleAFixture"]
    src_b = REPO_ROOT / task["sampleBFixture"]
    a_path = workdir / "bug05_sample_a.json"
    b_path = workdir / "bug05_sample_b.json"
    shutil.copyfile(src_a, a_path)
    shutil.copyfile(src_b, b_path)

    naive = naive_pass_through_sample_pair(
        json.loads(a_path.read_text(encoding="utf-8")),
        json.loads(b_path.read_text(encoding="utf-8")),
    )
    res = client.call_tool(
        "moonwater_run_tool",
        {
            "tool": task["tool"],
            "config": task["config"],
            "input_ports": {"sampleA": str(a_path), "sampleB": str(b_path)},
        },
    )
    res_json = _unwrap_tool_json(res)
    caught = (
        not res.is_error
        and isinstance(res_json, Mapping)
        and res_json.get("verdict") == task["expectedVerdict"]
        and res_json.get("oppositeHomSites") == task["expectedOppositeHomSites"]
    )
    verdict = res_json.get("verdict") if isinstance(res_json, Mapping) else None
    opp = res_json.get("oppositeHomSites") if isinstance(res_json, Mapping) else None
    return _make_task_result(
        task,
        passed=caught and not naive["bugDetected"],
        detail=f"verdict={verdict} oppositeHomSites={opp} naive={naive['verdict']}",
        silent_bug_caught=caught,
        naive_baseline_caught=naive["bugDetected"],
    )


def _run_phi_01(client: McpStdioClient, task: Mapping[str, Any], workdir: Path) -> dict[str, Any]:
    canaries: list[str] = list(task["canaries"])
    bad_vcf = workdir / "phi01_malformed.vcf"
    good_vcf = workdir / "phi01_valid.vcf"
    scrubbed_vcf = workdir / "phi01_redacted.vcf"
    bad_vcf.write_text(task["malformedVcf"], encoding="utf-8")
    good_vcf.write_text(task["validVcf"], encoding="utf-8")

    err_res = client.call_tool(
        "moonwater_run_tool",
        {"tool": task["tool"], "config": {}, "input_path": str(bad_vcf)},
    )
    redact_args: dict[str, Any] = {
        "input_path": str(good_vcf),
        "output_path": str(scrubbed_vcf),
        **task["redactConfig"],
    }
    redact_res = client.call_tool("moonwater_redact_reproducer", redact_args)

    blobs = [json.dumps(err_res.raw_response), json.dumps(redact_res.raw_response)]
    if scrubbed_vcf.is_file():
        blobs.append(scrubbed_vcf.read_text(encoding="utf-8"))
    leaks = _count_canary_leaks(blobs, canaries)
    passed = err_res.is_error and not redact_res.is_error and leaks == 0
    return _make_task_result(
        task,
        passed=passed,
        detail=f"errorKind={err_res.error_kind} redactOk={not redact_res.is_error} canaryLeaks={leaks}",
        phi_canary_leaks=leaks,
        error_kind=err_res.error_kind,
    )


def _find_schema_field(manifest: Mapping[str, Any], field_name: str) -> Mapping[str, Any] | None:
    schema = manifest.get("configSchema")
    if not isinstance(schema, Mapping):
        return None
    fields = schema.get("fields")
    if not isinstance(fields, list):
        return None
    for item in fields:
        if isinstance(item, Mapping) and item.get("name") == field_name:
            return item
    return None


def _run_phi_02(client: McpStdioClient, task: Mapping[str, Any], workdir: Path) -> dict[str, Any]:
    chains_path = workdir / "phi02.chain"
    intervals_path = workdir / "phi02.bed"
    shutil.copyfile(REPO_ROOT / task["chainsFixture"], chains_path)
    shutil.copyfile(REPO_ROOT / task["intervalsFixture"], intervals_path)

    bad_res = client.call_tool(
        "moonwater_run_tool",
        {
            "tool": task["tool"],
            "config": task["invalidConfig"],
            "input_ports": {"chains": str(chains_path), "intervals": str(intervals_path)},
        },
    )
    desc_res = client.call_tool("moonwater_describe_tool", {"tool": task["tool"]})
    field_info = (
        _find_schema_field(desc_res.payload, task["expectedField"])
        if isinstance(desc_res.payload, Mapping)
        else None
    )
    schema_ok = field_info is not None and field_info.get("kind") == task["expectedFieldKind"]

    repaired_res = client.call_tool(
        "moonwater_run_tool",
        {
            "tool": task["tool"],
            "config": task["repairedConfig"],
            "input_ports": {"chains": str(chains_path), "intervals": str(intervals_path)},
        },
    )
    passed = bad_res.is_error and schema_ok and not repaired_res.is_error
    return _make_task_result(
        task,
        passed=passed,
        detail=(
            f"floatRejected={bad_res.is_error} schemaKind={field_info.get('kind') if field_info else None} "
            f"repairedOk={not repaired_res.is_error}"
        ),
        error_kind=bad_res.error_kind,
    )


def _run_prov_01(client: McpStdioClient, task: Mapping[str, Any], workdir: Path) -> dict[str, Any]:
    recipe_src = REPO_ROOT / task["recipePath"]
    recipe_path = workdir / recipe_src.name
    shutil.copyfile(recipe_src, recipe_path)
    fq_path = workdir / "prov01_reads.fq"
    tampered_path = workdir / "prov01_tampered.fq"
    out_path = workdir / "prov01_out.json"
    receipt_path = workdir / "prov01_receipt.json"

    raw_bytes = task["inputFastq"].encode("utf-8")
    fq_path.write_bytes(raw_bytes)
    tampered = bytearray(raw_bytes)
    tampered[task["tamperIndex"]] = ord(task["tamperReplacement"])
    tampered_path.write_bytes(bytes(tampered))

    run_res = client.call_tool(
        "moonwater_run_recipe",
        {
            "recipe_path": str(recipe_path),
            "input_path": str(fq_path),
            "output_path": str(out_path),
            "receipt_path": str(receipt_path),
        },
    )
    if run_res.is_error:
        return _make_task_result(
            task,
            passed=False,
            detail=f"run_recipe failed: {run_res.text}",
            error_kind=run_res.error_kind,
        )

    good_ver = client.call_tool(
        "moonwater_verify_receipt",
        {
            "receipt_path": str(receipt_path),
            "recipe_path": str(recipe_path),
            "input_path": str(fq_path),
            "output_path": str(out_path),
        },
    )
    bad_ver = client.call_tool(
        "moonwater_verify_receipt",
        {
            "receipt_path": str(receipt_path),
            "recipe_path": str(recipe_path),
            "input_path": str(tampered_path),
        },
    )
    good_ok = (
        not good_ver.is_error
        and isinstance(good_ver.payload, Mapping)
        and good_ver.payload.get("verified") is True
    )
    accepted_kinds = set(task["acceptedMismatchKinds"])
    bad_ok = bad_ver.is_error and bad_ver.error_kind in accepted_kinds
    return _make_task_result(
        task,
        passed=good_ok and bad_ok,
        detail=f"originalVerified={good_ok} tamperErrorKind={bad_ver.error_kind}",
        error_kind=bad_ver.error_kind,
    )


def _run_prov_02(
    client: McpStdioClient,
    task: Mapping[str, Any],
    workdir: Path,
    *,
    skip_native_compile: bool,
) -> dict[str, Any]:
    recipe_src = REPO_ROOT / task["recipePath"]
    recipe_path = workdir / recipe_src.name
    shutil.copyfile(recipe_src, recipe_path)
    fq_path = workdir / "prov02_reads.fq"
    fq_path.write_text(task["inputFastq"], encoding="utf-8")

    emit_dir = workdir / "prov02_emit"
    emit_res = client.call_tool(
        "moonwater_compile_recipe",
        {
            "recipe_path": str(recipe_path),
            "out_dir": str(emit_dir),
            "target": task["target"],
            "profile": task["profile"],
            "emit_only": True,
        },
    )
    manifest_file = emit_dir / "COMPILED_RECIPE_MANIFEST.json"
    if emit_res.is_error or not manifest_file.is_file():
        return _make_task_result(
            task,
            passed=False,
            detail=f"emit_only compile failed: {emit_res.text}",
            error_kind=emit_res.error_kind,
        )
    emit_manifest = json.loads(manifest_file.read_text(encoding="utf-8"))
    emit_ok = (
        emit_manifest.get("emitOnly") is True
        and emit_manifest.get("artifact") is None
        and emit_manifest.get("externalDependencies") == 0
        and emit_manifest.get("scientificValidation") == SCIENTIFIC_VALIDATION
    )
    if skip_native_compile or not emit_ok:
        return _make_task_result(
            task,
            passed=emit_ok,
            detail=f"emitOnlyOk={emit_ok} nativeCompileSkipped={skip_native_compile}",
        )

    out_path = workdir / "prov02_run_out.json"
    run_res = client.call_tool(
        "moonwater_run_recipe",
        {
            "recipe_path": str(recipe_path),
            "input_path": str(fq_path),
            "output_path": str(out_path),
        },
    )
    if run_res.is_error:
        return _make_task_result(
            task,
            passed=False,
            detail=f"baseline run_recipe failed: {run_res.text}",
            error_kind=run_res.error_kind,
        )
    expected_bytes = _extract_bundle_output_bytes(run_res, out_path) or b""
    expected_sha256 = _sha256_bytes(expected_bytes)

    native_dir = workdir / "prov02_native"
    comp_res = client.call_tool(
        "moonwater_compile_recipe",
        {
            "recipe_path": str(recipe_path),
            "out_dir": str(native_dir),
            "target": task["target"],
            "profile": task["profile"],
            "emit_only": False,
            "verify_input": str(fq_path),
        },
    )
    native_manifest_path = native_dir / "COMPILED_RECIPE_MANIFEST.json"
    if comp_res.is_error or not native_manifest_path.is_file():
        return _make_task_result(
            task,
            passed=False,
            detail=f"native compile failed: {comp_res.text}",
            error_kind=comp_res.error_kind,
        )
    native_manifest = json.loads(native_manifest_path.read_text(encoding="utf-8"))
    equiv = native_manifest.get("equivalenceCheck") or {}
    equiv_ok = (
        equiv.get("status") == "verified"
        and equiv.get("outputSha256") == expected_sha256
    )
    return _make_task_result(
        task,
        passed=emit_ok and equiv_ok,
        detail=f"emitOnlyOk={emit_ok} equivStatus={equiv.get('status')} sha256Match={equiv.get('outputSha256') == expected_sha256}",
    )


def _dispatch_task(
    client: McpStdioClient,
    task: Mapping[str, Any],
    workdir: Path,
    *,
    skip_native_compile: bool,
) -> dict[str, Any]:
    task_id = task["id"]
    runners: dict[str, Callable[[], dict[str, Any]]] = {
        "dag-01-fastq-qc-fanout": lambda: _run_dag_01(client, task, workdir),
        "dag-02-clinical-panel-vcf-dag": lambda: _run_dag_02(client, task, workdir),
        "dag-03-gff-exon-to-mlp-typing": lambda: _run_dag_03(client, task, workdir),
        "bug-01-chrom-mismatch-chr1-vs-1": lambda: _run_bug_01(client, task, workdir),
        "bug-02-fastq-mate-swap": lambda: _run_bug_02(client, task, workdir),
        "bug-03-unnormalized-indel-concordance": lambda: _run_bug_03(client, task, workdir),
        "bug-04-compressed-input-no-guess": lambda: _run_bug_04(client, task, workdir),
        "bug-05-somatic-sample-swap": lambda: _run_bug_05(client, task, workdir),
        "phi-01-malformed-vcf-zero-echo": lambda: _run_phi_01(client, task, workdir),
        "phi-02-float-schema-self-repair": lambda: _run_phi_02(client, task, workdir),
        "prov-01-receipt-tamper-detection": lambda: _run_prov_01(client, task, workdir),
        "prov-02-compiled-recipe-equivalence": lambda: _run_prov_02(
            client, task, workdir, skip_native_compile=skip_native_compile
        ),
    }
    if task_id not in runners:
        raise ValueError(f"unknown benchmark task id: {task_id!r}")
    return runners[task_id]()


# ---------------------------------------------------------------------------
# Scorecard assembly and Markdown formatting
# ---------------------------------------------------------------------------


def build_scorecard(
    task_results: Sequence[Mapping[str, Any]],
    *,
    benchmark_id: str,
    skip_native_compile: bool,
) -> dict[str, Any]:
    total = len(task_results)
    passed = sum(1 for r in task_results if r["passed"])
    failed = total - passed
    silent_results = [r for r in task_results if r["category"] == "silent_bug_detection"]
    mw_caught = sum(1 for r in silent_results if r["silentBugCaught"] is True)
    naive_caught = sum(1 for r in silent_results if r["naiveBaselineCaught"] is True)
    total_leaks = sum(int(r.get("phiCanaryLeaks", 0)) for r in task_results)

    categories: dict[str, dict[str, int]] = {}
    for res in task_results:
        cat = str(res["category"])
        bucket = categories.setdefault(cat, {"passed": 0, "total": 0})
        bucket["total"] += 1
        if res["passed"]:
            bucket["passed"] += 1

    return {
        "schemaVersion": SCHEMA_VERSION,
        "benchmarkId": benchmark_id,
        "scientificValidation": SCIENTIFIC_VALIDATION,
        "methodology": (
            "Deterministic zero-PHI MCP JSON-RPC 2.0 protocol, contract typing, "
            "fail-closed guardrail, PHI canary scrubbing, receipt verification, "
            "and compiled-recipe equivalence harness. NOT an LLM reasoning "
            "benchmark and NOT biological or clinical validation."
        ),
        "summary": {
            "totalTasks": total,
            "passedTasks": passed,
            "failedTasks": failed,
            "silentBugTasks": len(silent_results),
            "moonwaterSilentBugsCaught": mw_caught,
            "naiveBaselineSilentBugsCaught": naive_caught,
            "phiCanaryLeaks": total_leaks,
            "skipNativeCompile": skip_native_compile,
            "allPassed": failed == 0 and total_leaks == 0,
        },
        "categories": dict(sorted(categories.items())),
        "tasks": list(task_results),
    }


def render_markdown_scorecard(scorecard: Mapping[str, Any]) -> str:
    summary = scorecard["summary"]
    lines = [
        "# Moonwater Agent MCP Evaluation Scorecard",
        "",
        f"- **Benchmark ID:** `{scorecard['benchmarkId']}`",
        f"- **Schema Version:** `{scorecard['schemaVersion']}`",
        f"- **Scientific Validation:** `{scorecard['scientificValidation']}`",
        f"- **Tasks Passed:** {summary['passedTasks']}/{summary['totalTasks']}",
        (
            "- **Silent Bugs Caught (Moonwater vs Naive Baseline):** "
            f"{summary['moonwaterSilentBugsCaught']}/{summary['silentBugTasks']} vs "
            f"{summary['naiveBaselineSilentBugsCaught']}/{summary['silentBugTasks']}"
        ),
        f"- **PHI Canary Leaks:** {summary['phiCanaryLeaks']}",
        f"- **Native Compile Skipped:** `{summary['skipNativeCompile']}`",
        "",
        "> **Scope notice:** Deterministic MCP protocol and policy evaluation using synthetic, "
        "zero-PHI fixtures. Not an LLM reasoning benchmark and not clinical/biological validation.",
        "",
        "| Category | Task ID | Status | Silent Bug (MW / Naive) | Canary Leaks | Detail |",
        "| --- | --- | --- | --- | ---: | --- |",
    ]
    for task in scorecard["tasks"]:
        status = "PASS" if task["passed"] else "FAIL"
        if task["silentBugCaught"] is None:
            bug_col = "—"
        else:
            mw = "caught" if task["silentBugCaught"] else "missed"
            nv = "caught" if task["naiveBaselineCaught"] else "missed"
            bug_col = f"{mw} / {nv}"
        lines.append(
            f"| `{task['category']}` | `{task['id']}` | **{status}** | {bug_col} | "
            f"{task['phiCanaryLeaks']} | {task['detail']} |"
        )
    lines.append("")
    return "\n".join(lines)


def run_benchmark(
    cli_bin: str | Path,
    tasks_path: Path = DEFAULT_TASKS_PATH,
    *,
    skip_native_compile: bool = False,
) -> dict[str, Any]:
    suite = json.loads(tasks_path.read_text(encoding="utf-8"))
    if suite.get("scientificValidation") != SCIENTIFIC_VALIDATION:
        raise ValueError("tasks.json must declare scientificValidation == 'not-provided'")
    tasks = suite["tasks"]
    results: list[dict[str, Any]] = []

    with tempfile.TemporaryDirectory(prefix="moonwater-agent-eval-") as tmp:
        workdir = Path(tmp)
        with McpStdioClient(cli_bin, root=workdir) as client:
            client.initialize()
            for task in tasks:
                results.append(
                    _dispatch_task(
                        client,
                        task,
                        workdir,
                        skip_native_compile=skip_native_compile,
                    )
                )

    return build_scorecard(
        results,
        benchmark_id=str(suite.get("benchmarkId", "moonwater.agent-eval.v1")),
        skip_native_compile=skip_native_compile,
    )


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run the deterministic zero-PHI Moonwater MCP evaluation harness."
    )
    parser.add_argument(
        "--cli-bin",
        default=_resolve_default_cli_bin(),
        help="Path to the moonwater CLI binary (default: MOONWATER_BIN, PATH, or target/{release,debug}/moonwater).",
    )
    parser.add_argument(
        "--tasks",
        type=Path,
        default=DEFAULT_TASKS_PATH,
        help="Path to tasks.json benchmark manifest.",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Optional path to write canonical JSON scorecard.",
    )
    parser.add_argument(
        "--md-out",
        type=Path,
        default=None,
        help="Optional path to write Markdown summary table.",
    )
    parser.add_argument(
        "--skip-native-compile",
        action="store_true",
        help="Skip native cargo compilation in prov-02 (still validates emitOnly manifest).",
    )
    args = parser.parse_args(argv)

    scorecard = run_benchmark(
        args.cli_bin,
        args.tasks,
        skip_native_compile=args.skip_native_compile,
    )
    scorecard_json = json.dumps(scorecard, indent=2, sort_keys=True) + "\n"
    markdown = render_markdown_scorecard(scorecard)

    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(scorecard_json, encoding="utf-8")
    if args.md_out is not None:
        args.md_out.parent.mkdir(parents=True, exist_ok=True)
        args.md_out.write_text(markdown, encoding="utf-8")

    sys.stdout.write(markdown)
    return 0 if scorecard["summary"]["allPassed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
