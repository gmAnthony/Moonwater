#!/usr/bin/env python3
"""Independent Python reference oracle & live samtools faidx check for `moonwater.fasta-index`."""

from __future__ import annotations

import json
from pathlib import Path
import random
import os
import shutil
import subprocess
import sys
import tempfile

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURES = REPO_ROOT / "crates" / "fasta-index" / "fixtures"


def oracle_fai(raw: bytes, *, allow_empty: bool = False) -> bytes:
    lines = raw.splitlines(keepends=True)
    offset = 0
    rows: list[str] = []
    cur: dict | None = None
    seen: set[str] = set()

    def flush() -> None:
        nonlocal cur
        if cur is None:
            return
        if cur["length"] == 0 and not allow_empty:
            raise ValueError("empty_sequence")
        rows.append(
            f"{cur['name']}\t{cur['length']}\t{cur['offset']}\t{cur['lb'] or 0}\t{cur['lw'] or 0}\n"
        )
        cur = None

    for raw_line in lines:
        raw_len = len(raw_line)
        has_lf = raw_line.endswith(b"\n")
        content = raw_line[:-1] if has_lf else raw_line
        if content.endswith(b"\r"):
            content = content[:-1]
        next_off = offset + raw_len
        if content.startswith(b">"):
            flush()
            name = content[1:].decode("utf-8").split()[0]
            if name in seen:
                raise ValueError("duplicate_sequence_name")
            seen.add(name)
            cur = {"name": name, "offset": next_off, "length": 0, "lb": None, "lw": None, "short": False}
        else:
            if cur is None:
                raise ValueError("missing_fasta_header")
            if not content:
                raise ValueError("blank_line_in_sequence")
            bases = len(content)
            if cur["lb"] is None:
                cur["lb"] = bases
                cur["lw"] = raw_len
                if not has_lf:
                    cur["short"] = True
            else:
                if cur["short"] or bases > cur["lb"]:
                    raise ValueError("inconsistent_line_width")
                if bases < cur["lb"] or not has_lf:
                    cur["short"] = True
                elif raw_len != cur["lw"]:
                    raise ValueError("inconsistent_line_width")
            cur["length"] += bases
        offset = next_off

    flush()
    return "".join(rows).encode("utf-8")


def run_tool(raw: bytes, cfg: dict) -> bytes:
    with tempfile.TemporaryDirectory() as td:
        fp = Path(td) / "in.fa"
        fp.write_bytes(raw)
        proc = subprocess.run(
            [
                "cargo",
                "run",
                "-q",
                "-p",
                "moonwater-fasta-index",
                "--",
                "--config",
                json.dumps(cfg),
                str(fp),
            ],
            cwd=REPO_ROOT,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=True,
        )
        return proc.stdout


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("samtools") is None:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    # 1. Golden fixture parity
    ref_raw = (FIXTURES / "reference.fa").read_bytes()
    ref_fai = (FIXTURES / "reference.fa.fai").read_bytes()
    assert oracle_fai(ref_raw) == ref_fai == run_tool(ref_raw, {})

    empty_raw = (FIXTURES / "empty-contig.fa").read_bytes()
    empty_fai = (FIXTURES / "empty-contig.fa.fai").read_bytes()
    assert oracle_fai(empty_raw, allow_empty=True) == empty_fai == run_tool(
        empty_raw, {"allowEmptySequences": True}
    )

    # 2. Live samtools faidx cross-check (LF + CRLF + 20 randomized wrapped references)
    samtools = shutil.which("samtools")
    if samtools:
        rng = random.Random(20261230)
        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)
            for case in range(20):
                eol = b"\r\n" if case % 2 == 1 else b"\n"
                chunks: list[bytes] = []
                for c in range(rng.randint(1, 6)):
                    width = rng.choice([4, 10, 20, 60])
                    total = rng.randint(1, width * 4 + 3)
                    seq = "".join(rng.choices("ACGTNacgt", k=total)).encode("ascii")
                    desc = b" synthetic desc" if c % 2 == 0 else b""
                    chunks.append(f">ctg_{c}".encode("ascii") + desc + eol)
                    for i in range(0, len(seq), width):
                        chunks.append(seq[i : i + width] + eol)
                raw = b"".join(chunks)
                fp = tdp / f"rand_{case}.fa"
                fp.write_bytes(raw)
                subprocess.run([samtools, "faidx", str(fp)], check=True)
                st_fai = (tdp / f"rand_{case}.fa.fai").read_bytes()
                mw_fai = run_tool(raw, {})
                or_fai = oracle_fai(raw)
                assert mw_fai == st_fai == or_fai, f"mismatch on random FASTA case {case}"
        print("PASS: moonwater.fasta-index matches Python oracle and live samtools faidx (20/20 randomized LF/CRLF + goldens)")
    else:
        print("PASS: moonwater.fasta-index matches Python oracle (samtools not on PATH)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
