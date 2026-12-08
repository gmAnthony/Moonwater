#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.seq-detect` v0.1.0.

Independently implements the leading-byte rules in `specs/tools/seq-detect-v1.md`
and verifies that `moonwater-seq-detect` matches canonical JSON byte-for-byte
across all fixtures and edge cases.
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

SIGNATURES: dict[int, tuple[bytes, str]] = {
    0x1F: (b"\x1f\x8b", "gzip"),
    ord("B"): (b"BZh", "bzip2"),
    0x28: (b"\x28\xb5\x2f\xfd", "zstd"),
    0xFD: (b"\xfd\x37\x7a\x58\x5a\x00", "xz"),
}


def reference_detect(data: bytes) -> dict[str, object]:
    if not data:
        return {
            "bytesInspected": 0,
            "compression": None,
            "format": "empty",
            "leadingEmptyLines": 0,
        }

    first = data[0]
    if first in SIGNATURES:
        sig, codec = SIGNATURES[first]
        inspected = 1
        for expected in sig[1:]:
            if inspected >= len(data):
                return {
                    "bytesInspected": inspected,
                    "compression": None,
                    "format": "unknown",
                    "leadingEmptyLines": 0,
                }
            actual = data[inspected]
            inspected += 1
            if actual != expected:
                return {
                    "bytesInspected": inspected,
                    "compression": None,
                    "format": "unknown",
                    "leadingEmptyLines": 0,
                }
        return {
            "bytesInspected": inspected,
            "compression": codec,
            "format": "compressed",
            "leadingEmptyLines": 0,
        }

    idx = 0
    leading_empty = 0
    while idx < len(data):
        b = data[idx]
        idx += 1
        if b == ord("\n"):
            leading_empty += 1
            continue
        if b == ord("\r"):
            if idx < len(data) and data[idx] == ord("\n"):
                idx += 1
                leading_empty += 1
                continue
            return {
                "bytesInspected": idx + (1 if idx < len(data) else 0),
                "compression": None,
                "format": "unknown",
                "leadingEmptyLines": leading_empty,
            }
        if b == ord(">"):
            return {
                "bytesInspected": idx,
                "compression": None,
                "format": "fasta",
                "leadingEmptyLines": leading_empty,
            }
        if b == ord("@"):
            return {
                "bytesInspected": idx,
                "compression": None,
                "format": "fastq",
                "leadingEmptyLines": leading_empty,
            }
        return {
            "bytesInspected": idx,
            "compression": None,
            "format": "unknown",
            "leadingEmptyLines": leading_empty,
        }

    return {
        "bytesInspected": idx,
        "compression": None,
        "format": "empty",
        "leadingEmptyLines": leading_empty,
    }


def canonical_json(obj: dict[str, object]) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"))


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    detect_bin = root / "target" / "debug" / "moonwater-seq-detect"
    if not detect_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-seq-detect"], cwd=root, check=True)

    fixtures_dir = root / "crates" / "seq-detect" / "fixtures"
    cases: list[tuple[str, bytes, str | None]] = [
        (
            "fixture sample.fa",
            (fixtures_dir / "sample.fa").read_bytes(),
            (fixtures_dir / "expected-sample-fa.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "fixture sample.fq",
            (fixtures_dir / "sample.fq").read_bytes(),
            (fixtures_dir / "expected-sample-fq.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "fixture sample.fa.gz",
            (fixtures_dir / "sample.fa.gz").read_bytes(),
            (fixtures_dir / "expected-sample-gz.json").read_text(encoding="utf-8").strip(),
        ),
        (
            "fixture unknown.txt",
            (fixtures_dir / "unknown.txt").read_bytes(),
            (fixtures_dir / "expected-unknown.json").read_text(encoding="utf-8").strip(),
        ),
        ("empty", b"", None),
        ("crlf-and-lf-blanks-fasta", b"\r\n\n\r\n>c1\nACGT\n", None),
        ("blanks-only", b"\n\r\n", None),
        ("bzip2-magic", b"BZh91AY&SY", None),
        ("zstd-magic", b"\x28\xb5\x2f\xfd\x00", None),
        ("xz-magic", b"\xfd\x37\x7a\x58\x5a\x00rest", None),
        ("partial-gzip", b"\x1f", None),
        ("mismatched-xz", b"\xfd\x37\x7a\x00", None),
        ("gzip-after-blank-line", b"\n\x1f\x8b", None),
        ("bare-cr-before-fasta", b"\r>a\n", None),
        ("leading-space", b" >a\nACGT\n", None),
        ("utf8-bom", b"\xef\xbb\xbf>a\nACGT\n", None),
    ]

    for name, payload, golden in cases:
        ref = canonical_json(reference_detect(payload))
        if golden is not None and ref != golden:
            print(f"FAIL golden mismatch for {name}: ref={ref} golden={golden}", file=sys.stderr)
            return 1
        proc = subprocess.run(
            [str(detect_bin)],
            input=payload,
            capture_output=True,
            check=True,
        )
        observed = proc.stdout.decode("utf-8").strip()
        if observed != ref:
            print(f"FAIL {name}:\n  expected: {ref}\n  observed: {observed}", file=sys.stderr)
            return 1
        print(f"PASS seq-detect {name}: {observed}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
