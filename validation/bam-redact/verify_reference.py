#!/usr/bin/env python3
"""Independent reference & PHI-sentinel verification for moonwater.bam-redact (0.1.0)."""

from __future__ import annotations

import gzip
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = ROOT / "crates" / "bam-redact" / "fixtures"

PHI_SENTINELS = [
    b"PATIENT_JANE_DOE",
    b"LIB_CLINIC_01",
    b"FC_SECRET_99",
    b"METRO_HOSPITAL",
    b"jane_doe_mrn42",
    b"PATIENT_DOB",
    b"424242",
    b"INST_CLINIC",
    b"SECRET_COMMENT",
    b"ATTENDING_DR_X",
    b"CLINIC_RG_1",
]


def run_cmd(args: list[str], *, stdin: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(args, input=stdin, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("samtools") is None:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    subprocess.run(
        ["cargo", "build", "--locked", "-p", "moonwater-bam-redact", "-p", "moonwater-cli"],
        cwd=ROOT,
        check=True,
    )
    standalone = str(ROOT / "target" / "debug" / "moonwater-bam-redact")
    unified = str(ROOT / "target" / "debug" / "moonwater")
    sample = FIXTURES / "sample-phi.bam"
    exp_full = (FIXTURES / "expected-redacted-full.bam").read_bytes()
    exp_hdr = (FIXTURES / "expected-redacted-headers-only.bam").read_bytes()

    # 1. Standalone vs unified CLI vs golden fixtures byte-for-byte parity.
    r1 = run_cmd([standalone, "--seed", "20261215", str(sample)])
    assert r1.returncode == 0, r1.stderr.decode()
    assert r1.stdout == exp_full, "standalone full redaction diverged from golden"

    r2 = run_cmd([unified, "run", "moonwater.bam-redact", "--config", '{"seed":20261215}', "--input", str(sample)])
    assert r2.returncode == 0, r2.stderr.decode()
    assert r2.stdout == exp_full, "unified full redaction diverged from golden"

    r3 = run_cmd([standalone, "--seed", "20261215", "--keep-sequences", str(sample)])
    assert r3.returncode == 0, r3.stderr.decode()
    assert r3.stdout == exp_hdr, "standalone headers-only diverged from golden"

    r4 = run_cmd(
        [
            unified,
            "run",
            "moonwater.bam-redact",
            "--config",
            '{"seed":20261215,"scrubSequences":false}',
            "--input",
            str(sample),
        ]
    )
    assert r4.returncode == 0, r4.stderr.decode()
    assert r4.stdout == exp_hdr, "unified headers-only diverged from golden"

    # 2. Zero PHI sentinels in decompressed BGZF BAM bytes.
    raw_decomp = gzip.decompress(exp_full)
    for sentinel in PHI_SENTINELS:
        assert sentinel not in raw_decomp, f"PHI sentinel leaked into redacted BAM: {sentinel!r}"

    # 3. Live samtools quickcheck + samtools view structural checks (when samtools is available).
    samtools = shutil.which("samtools")
    if samtools:
        with tempfile.TemporaryDirectory() as td:
            p_full = Path(td) / "full.bam"
            p_full.write_bytes(exp_full)
            qc = run_cmd([samtools, "quickcheck", str(p_full)])
            assert qc.returncode == 0, qc.stderr.decode()
            sv = run_cmd([samtools, "view", "-h", str(p_full)])
            assert sv.returncode == 0, sv.stderr.decode()
            lines = sv.stdout.decode().splitlines()
            rec_lines = [ln for ln in lines if not ln.startswith("@")]
            assert len(rec_lines) == 3
            qnames = [ln.split("\t")[0] for ln in rec_lines]
            assert qnames[0] == qnames[1] and qnames[0].startswith("mw_"), f"mate QNAME mismatch: {qnames}"
            assert qnames[2] != qnames[0] and qnames[2].startswith("mw_")
            assert all("RG:Z:RG_0001" in ln for ln in rec_lines)
        print("PASS [samtools] quickcheck + view structural & mate-pair parity verified.")

    # 4. Fail-closed checks (plain SAM -> exit 2, missing seed -> exit 3, bomb limit -> exit 4).
    err_sam = run_cmd([unified, "run", "moonwater.bam-redact", "--config", '{"seed":1}', "--input", str(FIXTURES / "not-a-bam.sam")])
    assert err_sam.returncode == 2 and not err_sam.stdout
    err_cfg = run_cmd([unified, "run", "moonwater.bam-redact", "--config", "{}", "--input", str(sample)])
    assert err_cfg.returncode == 3 and not err_cfg.stdout
    err_lim = run_cmd([standalone, "--seed", "1", "--max-decompressed-bytes", "32", str(sample)])
    assert err_lim.returncode == 4 and not err_lim.stdout
    payload = json.loads(err_lim.stderr.decode())
    assert payload["kind"] == "decompressed_too_large"

    print("PASS moonwater.bam-redact reference verification (CLI == unified == goldens, zero PHI leakage, fail-closed checks).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
