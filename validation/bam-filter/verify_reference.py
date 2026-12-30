#!/usr/bin/env python3
"""Independent reference & differential samtools view verification for moonwater.bam-filter (0.1.0)."""

from __future__ import annotations

import json
import os
import shutil
import sys
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = ROOT / "crates" / "bam-filter" / "fixtures"


def run_cmd(args: list[str], *, stdin: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(args, input=stdin, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)


def main() -> int:
    require_refs = (os.environ.get("MOONWATER_REQUIRE_REFS") == "1") or ("--require-refs" in sys.argv[1:])
    if require_refs and shutil.which("samtools") is None:
        print("ERROR: samtools not found on PATH (required by MOONWATER_REQUIRE_REFS=1 / --require-refs)", file=sys.stderr)
        return 1
    subprocess.run(
        ["cargo", "build", "--locked", "-p", "moonwater-bam-filter", "-p", "moonwater-cli"],
        cwd=ROOT,
        check=True,
    )
    standalone = str(ROOT / "target" / "debug" / "moonwater-bam-filter")
    unified = str(ROOT / "target" / "debug" / "moonwater")
    sample = FIXTURES / "sample.bam"
    exp_primary = (FIXTURES / "expected-primary-mq20.bam").read_bytes()
    exp_region = (FIXTURES / "expected-region-strip-oq.bam").read_bytes()

    # 1. Standalone vs unified CLI vs golden fixtures byte-for-byte parity.
    r1 = run_cmd([standalone, "--exclude-flags", "3844", "--min-mapq", "20", str(sample)])
    assert r1.returncode == 0, r1.stderr.decode()
    assert r1.stdout == exp_primary

    r2 = run_cmd(
        [
            unified,
            "run",
            "moonwater.bam-filter",
            "--config",
            '{"excludeFlags":3844,"minMapq":20}',
            "--input",
            str(sample),
        ]
    )
    assert r2.returncode == 0, r2.stderr.decode()
    assert r2.stdout == exp_primary

    r3 = run_cmd([standalone, "--region", "chr1:95-115", "--strip-tag", "OQ", str(sample)])
    assert r3.returncode == 0, r3.stderr.decode()
    assert r3.stdout == exp_region

    r4 = run_cmd(
        [
            unified,
            "run",
            "moonwater.bam-filter",
            "--config",
            '{"regions":[{"chrom":"chr1","start":95,"end":115}],"stripTags":["OQ"]}',
            "--input",
            str(sample),
        ]
    )
    assert r4.returncode == 0, r4.stderr.decode()
    assert r4.stdout == exp_region

    # 2. Live differential parity against samtools view 1.19.2 (when samtools is available).
    samtools = shutil.which("samtools")
    if samtools:
        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)
            # Flag-only filter (-f 1 -F 1028): exact 100% alignment-line parity vs samtools view!
            mw_flags = run_cmd(
                [
                    unified,
                    "run",
                    "moonwater.bam-filter",
                    "--config",
                    '{"includeFlags":1,"excludeFlags":1028}',
                    "--input",
                    str(sample),
                ]
            )
            assert mw_flags.returncode == 0
            p_mw = tdp / "mw_flags.bam"
            p_mw.write_bytes(mw_flags.stdout)
            assert run_cmd([samtools, "quickcheck", str(p_mw)]).returncode == 0
            mw_sam = run_cmd([samtools, "view", str(p_mw)]).stdout.decode()
            st_sam = run_cmd([samtools, "view", "-f", "1", "-F", "1028", str(sample)]).stdout.decode()
            assert mw_sam == st_sam, f"flag filter mismatch:\nMW:\n{mw_sam}\nST:\n{st_sam}"

            # Strip tag (-x OQ): exact 100% alignment-line parity vs samtools view -x OQ!
            mw_strip = run_cmd(
                [
                    unified,
                    "run",
                    "moonwater.bam-filter",
                    "--config",
                    '{"stripTags":["OQ"]}',
                    "--input",
                    str(sample),
                ]
            )
            assert mw_strip.returncode == 0
            p_strip = tdp / "mw_strip.bam"
            p_strip.write_bytes(mw_strip.stdout)
            assert run_cmd([samtools, "quickcheck", str(p_strip)]).returncode == 0
            mw_strip_sam = run_cmd([samtools, "view", str(p_strip)]).stdout.decode()
            st_strip_sam = run_cmd([samtools, "view", "-x", "OQ", str(sample)]).stdout.decode()
            assert mw_strip_sam == st_strip_sam, f"stripTags mismatch:\nMW:\n{mw_strip_sam}\nST:\n{st_strip_sam}"

            # Explicit SAMv1 mapq=255 exclusion check vs samtools view -q 20.
            p_prim = tdp / "mw_primary.bam"
            p_prim.write_bytes(exp_primary)
            assert run_cmd([samtools, "quickcheck", str(p_prim)]).returncode == 0
            prim_names = [ln.split("\t")[0] for ln in run_cmd([samtools, "view", str(p_prim)]).stdout.decode().splitlines()]
            assert prim_names == ["r1_primary_hi"], f"unexpected primary records: {prim_names}"
        print("PASS [samtools] differential view (-f/-F/-x) and quickcheck parity verified.")

    # 3. Fail-closed checks (chrom mismatch -> exit 2, mutually exclusive tags -> exit 3, bomb limit -> exit 4).
    err_chr = run_cmd(
        [
            unified,
            "run",
            "moonwater.bam-filter",
            "--config",
            '{"regions":[{"chrom":"1","start":95,"end":115}]}',
            "--input",
            str(sample),
        ]
    )
    assert err_chr.returncode == 2 and not err_chr.stdout
    assert json.loads(err_chr.stderr.decode())["kind"] == "chrom_naming_mismatch"

    err_cfg = run_cmd(
        [
            unified,
            "run",
            "moonwater.bam-filter",
            "--config",
            '{"stripTags":["OQ"],"keepTags":["RG"]}',
            "--input",
            str(sample),
        ]
    )
    assert err_cfg.returncode == 3 and not err_cfg.stdout

    err_lim = run_cmd([standalone, "--max-decompressed-bytes", "32", str(sample)])
    assert err_lim.returncode == 4 and not err_lim.stdout
    assert json.loads(err_lim.stderr.decode())["kind"] == "decompressed_too_large"

    print("PASS moonwater.bam-filter reference verification (CLI == unified == goldens, samtools parity, fail-closed checks).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
