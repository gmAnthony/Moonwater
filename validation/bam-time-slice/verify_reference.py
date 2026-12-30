#!/usr/bin/env python3
"""Independent Python RFC 3339 oracle + live samtools view verifier for moonwater.bam-time-slice (ADR-0036)."""

from __future__ import annotations

import datetime as dt
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "bam-time-slice" / "fixtures"


def find_moonwater_bin() -> Path:
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    for rel in ("target/debug/moonwater", "target/release/moonwater"):
        cand = REPO_ROOT / rel
        if cand.is_file():
            return cand
    subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=REPO_ROOT, check=True)
    return REPO_ROOT / "target" / "debug" / "moonwater"


def parse_rfc3339_ns(raw: str) -> int:
    # Exact Python datetime parser with fractional nanosecond handling
    raw = raw.strip()
    if raw.endswith(("Z", "z")):
        body, tz_str = raw[:-1], "+00:00"
    else:
        for sep_idx in (len(raw) - 6, len(raw) - 5):
            if sep_idx > 10 and raw[sep_idx] in ("+", "-"):
                body, tz_str = raw[:sep_idx], raw[sep_idx:]
                break
        else:
            raise ValueError(f"missing tz: {raw}")
    if len(tz_str) == 5:
        tz_str = tz_str[:3] + ":" + tz_str[3:]
    if "." in body:
        sec_part, frac_part = body.split(".", 1)
        nanos = int(frac_part.ljust(9, "0")[:9])
    else:
        sec_part, nanos = body, 0
    parsed = dt.datetime.fromisoformat(sec_part + tz_str)
    epoch = dt.datetime(1970, 1, 1, tzinfo=dt.timezone.utc)
    delta = parsed.astimezone(dt.timezone.utc) - epoch
    return (delta.days * 86_400 + delta.seconds) * 1_000_000_000 + nanos


def oracle_keep_qnames(bam_path: Path, cfg: dict) -> list[str]:
    sam_text = subprocess.check_output(["samtools", "view", "-h", str(bam_path)], text=True)
    rg_dts: set[int] = set()
    reads: list[tuple[str, str | None]] = []
    for line in sam_text.splitlines():
        if line.startswith("@RG\t"):
            for tok in line.split("\t")[1:]:
                if tok.startswith("DT:"):
                    rg_dts.add(parse_rfc3339_ns(tok[3:]))
        elif not line.startswith("@"):
            cols = line.split("\t")
            qname = cols[0]
            st_val = None
            for tok in cols[11:]:
                if tok.startswith("st:Z:"):
                    st_val = tok[5:]
                    break
            reads.append((qname, st_val))

    mode = cfg.get("mode", "elapsed_seconds")
    if mode == "elapsed_seconds":
        run_start = (
            parse_rfc3339_ns(cfg["runStartUtc"])
            if cfg.get("runStartUtc") is not None
            else next(iter(rg_dts))
        )
        lo = run_start + int(cfg.get("minElapsedSeconds", 0)) * 1_000_000_000
        hi = (
            run_start + int(cfg["maxElapsedSeconds"]) * 1_000_000_000
            if cfg.get("maxElapsedSeconds") is not None
            else None
        )
    else:
        lo = parse_rfc3339_ns(cfg["startUtc"]) if cfg.get("startUtc") else None
        hi = parse_rfc3339_ns(cfg["endUtc"]) if cfg.get("endUtc") else None

    policy = cfg.get("missingTagPolicy", "reject")
    kept: list[str] = []
    for qname, st in reads:
        if st is None:
            if policy == "keep":
                kept.append(qname)
            elif policy == "drop":
                continue
            else:
                raise RuntimeError("missing_st_tag")
        else:
            ts = parse_rfc3339_ns(st)
            if (lo is None or ts >= lo) and (hi is None or ts < hi):
                kept.append(qname)
    return kept


def main() -> int:
    if not shutil.which("samtools"):
        print("FAIL: samtools is required for bam-time-slice verification", file=sys.stderr)
        return 1
    mw = find_moonwater_bin()
    sample = FIXTURES / "sample.bam"
    cases = [
        ("15min-rg-dt", {"maxElapsedSeconds": 900}, FIXTURES / "expected-15min.bam"),
        (
            "utc-window",
            {
                "mode": "utc_window",
                "startUtc": "2026-01-01T10:04:00Z",
                "endUtc": "2026-01-01T10:16:00Z",
            },
            FIXTURES / "expected-utc.bam",
        ),
        (
            "explicit-run-start-offset",
            {
                "runStartUtc": "2026-01-01T05:00:00-05:00",
                "minElapsedSeconds": 300,
                "maxElapsedSeconds": 1000,
            },
            None,
        ),
    ]

    with tempfile.TemporaryDirectory() as tmp:
        for name, cfg, golden in cases:
            out_bam = Path(tmp) / f"{name}.bam"
            subprocess.run(
                [
                    str(mw),
                    "run",
                    "moonwater.bam-time-slice@0.1.0",
                    "--config",
                    json.dumps(cfg),
                    "--input",
                    str(sample),
                    "--output",
                    str(out_bam),
                ],
                check=True,
            )
            if golden is not None:
                assert out_bam.read_bytes() == golden.read_bytes(), f"{name}: golden mismatch"
            subprocess.run(["samtools", "quickcheck", str(out_bam)], check=True)
            obs_lines = subprocess.check_output(["samtools", "view", str(out_bam)], text=True).splitlines()
            obs_qnames = [l.split("\t")[0] for l in obs_lines]
            exp_qnames = oracle_keep_qnames(sample, cfg)
            assert obs_qnames == exp_qnames, f"{name}: obs={obs_qnames} exp={exp_qnames}"

    print(f"PASS bam-time-slice verification ({len(cases)}/3 cases matched independent Python oracle + samtools view)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
