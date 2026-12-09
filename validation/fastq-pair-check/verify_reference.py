#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.fastq-pair-check` v0.1.0.

Independently parses four-line plain-text FASTQ streams on ports `r1` and `r2`,
computes exact Illumina/exact primary read ID matching, conservation counts
(`matchedPairs + mismatchCount == max(r1Records, r2Records)`), and fail-fast
rejection (`mismatchPolicy="reject"`), and cross-checks all canonical fixtures,
error paths, and 30 seeded randomized trials byte-for-byte against BOTH:
  - standalone `moonwater-fastq-pair-check -1 ... -2 ... --id-matching ... --mismatch-policy ...`
  - unified `moonwater run moonwater.fastq-pair-check --config ... --input-port r1=... --input-port r2=...`
"""

from __future__ import annotations

import json
import random
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any


def parse_fastq_records(data: bytes) -> list[tuple[str, int]]:
    """Parse four-line plain-text FASTQ into `(primary_id, seq_len)` tuples."""
    lines = data.splitlines()
    records: list[tuple[str, int]] = []
    i = 0
    n = len(lines)
    while i < n:
        if not lines[i]:
            i += 1
            continue
        if not lines[i].startswith(b"@"):
            raise ValueError(f"expected '@' header at line {i + 1}")
        if i + 3 >= n:
            raise ValueError(f"truncated FASTQ record at line {i + 1}")
        header = lines[i][1:]
        seq = lines[i + 1]
        plus = lines[i + 2]
        qual = lines[i + 3]
        if not plus.startswith(b"+"):
            raise ValueError(f"missing '+' separator at line {i + 3}")
        if len(plus) > 1 and plus[1:] != header:
            raise ValueError(f"separator mismatch at line {i + 3}")
        if len(seq) != len(qual):
            raise ValueError(f"length mismatch {len(seq)} vs {len(qual)}")
        # Primary token before first space or tab.
        sp = header.find(b" ")
        tb = header.find(b"\t")
        cuts = [c for c in (sp, tb) if c != -1]
        token_bytes = header[: min(cuts)] if cuts else header
        if not token_bytes:
            raise ValueError(f"empty read ID at line {i + 1}")
        token = token_bytes.decode("utf-8")
        records.append((token, len(seq)))
        i += 4
    return records


def compare_ids(r1_id: str, r2_id: str, id_matching: str) -> str | None:
    if id_matching == "exact":
        return None if r1_id == r2_id else "id_mismatch"
    if id_matching == "illumina":
        if r1_id.endswith("/2") or r1_id == "/1":
            return "invalid_mate_suffix"
        if r2_id.endswith("/1") or r2_id == "/2":
            return "invalid_mate_suffix"
        base1 = r1_id[:-2] if r1_id.endswith("/1") else r1_id
        base2 = r2_id[:-2] if r2_id.endswith("/2") else r2_id
        return None if base1 == base2 else "id_mismatch"
    raise ValueError(f"unknown id_matching: {id_matching}")


def reference_pair_check(
    r1_bytes: bytes,
    r2_bytes: bytes,
    id_matching: str,
    mismatch_policy: str,
) -> tuple[int, dict[str, Any] | None]:
    r1_recs = parse_fastq_records(r1_bytes)
    r2_recs = parse_fastq_records(r2_bytes)

    r1_records = 0
    r2_records = 0
    r1_bases = 0
    r2_bases = 0
    matched_pairs = 0
    mismatch_count = 0
    first_mismatch: dict[str, Any] | None = None

    total = max(len(r1_recs), len(r2_recs))
    for idx in range(total):
        has1 = idx < len(r1_recs)
        has2 = idx < len(r2_recs)
        if has1 and has2:
            id1, len1 = r1_recs[idx]
            id2, len2 = r2_recs[idx]
            r1_records += 1
            r2_records += 1
            r1_bases += len1
            r2_bases += len2
            kind = compare_ids(id1, id2, id_matching)
            if kind is None:
                matched_pairs += 1
            else:
                if mismatch_policy == "reject":
                    return 2, {"kind": kind, "r1Id": id1, "r2Id": id2, "record": idx}
                mismatch_count += 1
                if first_mismatch is None:
                    first_mismatch = {
                        "kind": kind,
                        "r1Id": id1,
                        "r2Id": id2,
                        "record": idx,
                    }
        elif has1:
            id1, len1 = r1_recs[idx]
            r1_records += 1
            r1_bases += len1
            if mismatch_policy == "reject":
                return 2, {
                    "kind": "r1_extra_records",
                    "r1Id": id1,
                    "r2Id": None,
                    "record": idx,
                }
            mismatch_count += 1
            if first_mismatch is None:
                first_mismatch = {
                    "kind": "r1_extra_records",
                    "r1Id": id1,
                    "r2Id": None,
                    "record": idx,
                }
        else:
            id2, len2 = r2_recs[idx]
            r2_records += 1
            r2_bases += len2
            if mismatch_policy == "reject":
                return 2, {
                    "kind": "r2_extra_records",
                    "r1Id": None,
                    "r2Id": id2,
                    "record": idx,
                }
            mismatch_count += 1
            if first_mismatch is None:
                first_mismatch = {
                    "kind": "r2_extra_records",
                    "r1Id": None,
                    "r2Id": id2,
                    "record": idx,
                }

    report = {
        "firstMismatch": first_mismatch,
        "idMatching": id_matching,
        "matchedPairs": matched_pairs,
        "mismatchCount": mismatch_count,
        "mismatchPolicy": mismatch_policy,
        "r1Bases": r1_bases,
        "r1Records": r1_records,
        "r2Bases": r2_bases,
        "r2Records": r2_records,
        "synchronized": mismatch_count == 0,
    }
    assert report["matchedPairs"] + report["mismatchCount"] == max(
        report["r1Records"], report["r2Records"]
    )
    return 0, report


def canonical_json(obj: Any) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"))


def run_both_binaries(
    standalone_bin: Path,
    cli_bin: Path,
    r1_path: Path,
    r2_path: Path,
    id_matching: str,
    mismatch_policy: str,
) -> tuple[subprocess.CompletedProcess[bytes], subprocess.CompletedProcess[bytes]]:
    standalone = subprocess.run(
        [
            str(standalone_bin),
            "-1",
            str(r1_path),
            "-2",
            str(r2_path),
            "--id-matching",
            id_matching,
            "--mismatch-policy",
            mismatch_policy,
        ],
        capture_output=True,
        check=False,
    )
    cfg = canonical_json(
        {"idMatching": id_matching, "mismatchPolicy": mismatch_policy}
    )
    unified = subprocess.run(
        [
            str(cli_bin),
            "run",
            "moonwater.fastq-pair-check",
            "--config",
            cfg,
            "--input-port",
            f"r1={r1_path}",
            "--input-port",
            f"r2={r2_path}",
        ],
        capture_output=True,
        check=False,
    )
    return standalone, unified


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    standalone_bin = root / "target" / "debug" / "moonwater-fastq-pair-check"
    cli_bin = root / "target" / "debug" / "moonwater"
    if not standalone_bin.exists() or not cli_bin.exists():
        subprocess.run(
            [
                "cargo",
                "build",
                "-p",
                "moonwater-fastq-pair-check",
                "-p",
                "moonwater-cli",
            ],
            cwd=root,
            check=True,
        )

    fx = root / "crates" / "fastq-pair-check" / "fixtures"

    # 1. Verify all canonical fixtures against both the Python oracle and published goldens.
    fixture_cases = [
        ("sync", fx / "sync-r1.fq", fx / "sync-r2.fq", "illumina", "report", fx / "expected-sync.json"),
        ("sync-reject", fx / "sync-r1.fq", fx / "sync-r2.fq", "illumina", "reject", None),
        ("mismatch-report", fx / "mismatch-r1.fq", fx / "mismatch-r2.fq", "illumina", "report", fx / "expected-mismatch-report.json"),
        ("truncated-report", fx / "sync-r1.fq", fx / "truncated-r2.fq", "illumina", "report", fx / "expected-truncated-report.json"),
        ("mismatch-reject", fx / "mismatch-r1.fq", fx / "mismatch-r2.fq", "illumina", "reject", None),
        ("truncated-reject", fx / "sync-r1.fq", fx / "truncated-r2.fq", "illumina", "reject", None),
        ("sync-exact-report", fx / "sync-r1.fq", fx / "sync-r2.fq", "exact", "report", None),
    ]

    for label, r1_path, r2_path, id_matching, policy, golden_path in fixture_cases:
        want_rc, want_payload = reference_pair_check(
            r1_path.read_bytes(), r2_path.read_bytes(), id_matching, policy
        )
        standalone, unified = run_both_binaries(
            standalone_bin, cli_bin, r1_path, r2_path, id_matching, policy
        )
        assert standalone.returncode == want_rc, (
            f"{label}: standalone rc={standalone.returncode}, want={want_rc}, stderr={standalone.stderr!r}"
        )
        assert unified.returncode == want_rc, (
            f"{label}: unified rc={unified.returncode}, want={want_rc}, stderr={unified.stderr!r}"
        )
        if want_rc == 0:
            want_str = canonical_json(want_payload)
            got_s = standalone.stdout.decode("utf-8").strip()
            got_u = unified.stdout.decode("utf-8").strip()
            assert got_s == want_str, f"{label}: standalone mismatch\n  got:  {got_s}\n  want: {want_str}"
            assert got_u == want_str, f"{label}: unified mismatch\n  got:  {got_u}\n  want: {want_str}"
            if golden_path is not None:
                golden_str = golden_path.read_text(encoding="utf-8").strip()
                assert want_str == golden_str, f"{label}: golden mismatch\n  oracle: {want_str}\n  golden: {golden_str}"
        else:
            assert standalone.stdout == b"", f"{label}: standalone wrote stdout on reject"
            assert unified.stdout == b"", f"{label}: unified wrote stdout on reject"
            err_json = json.loads(unified.stderr.decode("utf-8"))
            assert err_json["kind"] == "pair_mismatch", f"{label}: unexpected kind {err_json}"
            assert err_json["record"] == want_payload["record"], f"{label}: unexpected record {err_json}"

    # 2. Verify malformed FASTQ exits 2 on both binaries.
    standalone, unified = run_both_binaries(
        standalone_bin,
        cli_bin,
        fx / "invalid-r1.fq",
        fx / "sync-r2.fq",
        "illumina",
        "report",
    )
    assert standalone.returncode == 2, f"malformed standalone rc={standalone.returncode}"
    assert unified.returncode == 2, f"malformed unified rc={unified.returncode}"
    err_json = json.loads(unified.stderr.decode("utf-8"))
    assert err_json["kind"] == "length_mismatch", f"unexpected malformed kind: {err_json}"

    # 3. 30 seeded randomized trials across both standalone and unified CLI!
    rng = random.Random(20261209)
    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        for trial in range(30):
            n1 = rng.randint(0, 20)
            n2 = rng.randint(0, 20)
            id_matching = "illumina" if trial % 2 == 0 else "exact"
            policy = "report" if trial % 3 != 2 else "reject"

            r1_chunks: list[str] = []
            r2_chunks: list[str] = []
            for idx in range(max(n1, n2)):
                base = f"tr{trial}_rd{idx}"
                kind_roll = rng.randint(0, 9)
                if kind_roll <= 4:
                    h1, h2 = f"{base}/1", f"{base}/2"
                elif kind_roll <= 6:
                    h1, h2 = f"{base} 1:N:0:ATCG", f"{base} 2:N:0:ATCG"
                elif kind_roll == 7:
                    h1, h2 = f"{base}/2", f"{base}/1"
                elif kind_roll == 8:
                    h1, h2 = f"{base}_x/1", f"{base}_y/2"
                else:
                    h1, h2 = base, base

                if idx < n1:
                    seq_len = rng.randint(0, 12)
                    seq = "".join(rng.choice("ACGTN") for _ in range(seq_len))
                    qual = "I" * seq_len
                    r1_chunks.append(f"@{h1}\n{seq}\n+\n{qual}\n")
                if idx < n2:
                    seq_len = rng.randint(0, 12)
                    seq = "".join(rng.choice("ACGTN") for _ in range(seq_len))
                    qual = "H" * seq_len
                    r2_chunks.append(f"@{h2}\n{seq}\n+\n{qual}\n")

            r1_bytes = "".join(r1_chunks).encode("utf-8")
            r2_bytes = "".join(r2_chunks).encode("utf-8")
            r1_file = tmp_dir / f"t{trial}_r1.fq"
            r2_file = tmp_dir / f"t{trial}_r2.fq"
            r1_file.write_bytes(r1_bytes)
            r2_file.write_bytes(r2_bytes)

            want_rc, want_payload = reference_pair_check(
                r1_bytes, r2_bytes, id_matching, policy
            )
            standalone, unified = run_both_binaries(
                standalone_bin, cli_bin, r1_file, r2_file, id_matching, policy
            )
            assert standalone.returncode == want_rc, (
                f"trial {trial}: standalone rc={standalone.returncode}, want={want_rc}"
            )
            assert unified.returncode == want_rc, (
                f"trial {trial}: unified rc={unified.returncode}, want={want_rc}"
            )
            if want_rc == 0:
                want_str = canonical_json(want_payload)
                assert standalone.stdout.decode("utf-8").strip() == want_str
                assert unified.stdout.decode("utf-8").strip() == want_str
            else:
                assert standalone.stdout == b""
                assert unified.stdout == b""
                err = json.loads(unified.stderr.decode("utf-8"))
                assert err["kind"] == "pair_mismatch"
                assert err["record"] == want_payload["record"]

    print(
        "PASS moonwater.fastq-pair-check reference verifier: "
        f"{len(fixture_cases)} fixture cases, malformed FASTQ rejection, "
        "and 30 seeded randomized trials matched byte-for-byte across standalone and unified CLIs."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
