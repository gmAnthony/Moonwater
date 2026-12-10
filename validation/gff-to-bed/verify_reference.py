#!/usr/bin/env python3
"""Independent Python reference verifier for `moonwater.gff-to-bed` v0.1.0.

Independently parses GFF3 (including `##FASTA` and RFC 3986 `%XX` percent-decoding)
and GTF (including quoted and unquoted attributes), projects 1-based closed
`[start, end]` coordinates to exact 0-based half-open BED3/BED6 `[start - 1, end)`,
verifies both `moonwater-gff-to-bed` and `moonwater run moonwater.gff-to-bed`
byte-for-byte, and verifies that emitted BED pipes cleanly into
`moonwater.bed-merge` and `moonwater.bed-stats`.
"""

from __future__ import annotations

import json
import math
import subprocess
import sys
from pathlib import Path


def percent_decode_gff3(value: str) -> str:
    raw = value.encode("utf-8")
    out = bytearray()
    i = 0
    hex_bytes = set(b"0123456789abcdefABCDEF")
    while i < len(raw):
        if raw[i] == ord("%") and i + 2 < len(raw) and raw[i + 1] in hex_bytes and raw[i + 2] in hex_bytes:
            out.append(int(raw[i + 1 : i + 3].decode("ascii"), 16))
            i += 3
        else:
            out.append(raw[i])
            i += 1
    return out.decode("utf-8", errors="replace")


def get_gff3_attr(attrs: str, key: str) -> str | None:
    if not key or not attrs or attrs == ".":
        return None
    for seg in attrs.split(";"):
        if not seg or "=" not in seg:
            continue
        k, v = seg.split("=", 1)
        if k == key:
            return percent_decode_gff3(v)
    return None


def get_gtf_attr(attrs: str, key: str) -> str | None:
    if not key or not attrs or attrs == ".":
        return None
    segments: list[str] = []
    cur: list[str] = []
    in_quotes = False
    for ch in attrs:
        if ch == '"':
            in_quotes = not in_quotes
            cur.append(ch)
        elif ch == ";" and not in_quotes:
            segments.append("".join(cur))
            cur = []
        else:
            cur.append(ch)
    segments.append("".join(cur))

    for seg in segments:
        s = seg.strip(" \t")
        if not s:
            continue
        parts = s.split(None, 1)
        if len(parts) < 2:
            continue
        k, raw_val = parts[0], parts[1].strip(" \t")
        if k == key:
            if len(raw_val) >= 2 and raw_val.startswith('"') and raw_val.endswith('"'):
                return raw_val[1:-1]
            return raw_val
    return None


def is_valid_bed_name(name: str) -> bool:
    if not name:
        return False
    for b in name.encode("utf-8"):
        if b < 0x20 or b == 0x7F or b in b" \t\r\n\x0c":
            return False
    return True


def reference_gff_to_bed(
    data: bytes,
    fmt: str,
    feature_type: str = "",
    bed_columns: int = 6,
    name_attribute: str = "ID",
) -> bytes:
    lines_out: list[str] = []
    for raw_line in data.splitlines():
        if not raw_line:
            continue
        if fmt == "gff3" and raw_line == b"##FASTA":
            break
        if raw_line.startswith(b"#"):
            continue
        cols = raw_line.split(b"\t")
        if len(cols) != 9:
            raise ValueError(f"expected 9 fields, found {len(cols)}")
        seqid = cols[0].decode("ascii")
        ftype = cols[2].decode("ascii")
        start = int(cols[3].decode("ascii"))
        end = int(cols[4].decode("ascii"))
        if start < 1 or start > end:
            raise ValueError(f"invalid interval [{start}, {end}]")
        score = cols[5].decode("ascii")
        if score != "." and not math.isfinite(float(score)):
            raise ValueError(f"invalid score {score!r}")
        strand = cols[6].decode("ascii")
        if strand not in {"+", "-", ".", "?"}:
            raise ValueError(f"invalid strand {strand!r}")
        attrs = cols[8].decode("utf-8")

        if feature_type and ftype != feature_type:
            continue

        bed_start = start - 1
        bed_end = end
        if bed_columns == 3:
            lines_out.append(f"{seqid}\t{bed_start}\t{bed_end}\n")
        elif bed_columns == 6:
            if not name_attribute:
                extracted = None
            elif fmt == "gff3":
                extracted = get_gff3_attr(attrs, name_attribute)
            else:
                extracted = get_gtf_attr(attrs, name_attribute)
            bed_name = extracted if (extracted is not None and is_valid_bed_name(extracted)) else "."
            bed_score = "0" if score == "." else score
            bed_strand = "." if strand in {".", "?"} else strand
            lines_out.append(f"{seqid}\t{bed_start}\t{bed_end}\t{bed_name}\t{bed_score}\t{bed_strand}\n")
        else:
            raise ValueError(f"unsupported bed_columns {bed_columns}")

    return "".join(lines_out).encode("utf-8")


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    conv_bin = root / "target" / "debug" / "moonwater-gff-to-bed"
    cli_bin = root / "target" / "debug" / "moonwater"
    if not conv_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-gff-to-bed"], cwd=root, check=True)
    if not cli_bin.exists():
        subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=root, check=True)

    fixtures_dir = root / "crates" / "gff-to-bed" / "fixtures"
    cases = [
        (
            "sample.gff3 (BED6)",
            (fixtures_dir / "sample.gff3").read_bytes(),
            {"format": "gff3", "featureType": "", "bedColumns": 6, "nameAttribute": "ID"},
            (fixtures_dir / "expected-gff3-bed6.bed").read_bytes(),
        ),
        (
            "sample.gtf (exons BED6)",
            (fixtures_dir / "sample.gtf").read_bytes(),
            {"format": "gtf", "featureType": "exon", "bedColumns": 6, "nameAttribute": "transcript_id"},
            (fixtures_dir / "expected-gtf-exons-bed6.bed").read_bytes(),
        ),
        (
            "sample.gff3 (exons BED3)",
            (fixtures_dir / "sample.gff3").read_bytes(),
            {"format": "gff3", "featureType": "exon", "bedColumns": 3, "nameAttribute": "ID"},
            (fixtures_dir / "expected-gff3-exons-bed3.bed").read_bytes(),
        ),
        (
            "gtf-quoted-semicolon-and-unquoted",
            (
                b'chr1\tHAVANA\texon\t11\t30\t.\t+\t.\tgene_name "foo;bar"; gene_id ENSG99;\r\n'
                b'chr1\tHAVANA\texon\t21\t40\t10\t-\t.\tgene_id "ENSG99"; note "a;b"\r\n'
            ),
            {"format": "gtf", "featureType": "exon", "bedColumns": 6, "nameAttribute": "gene_id"},
            None,
        ),
    ]

    for name, payload, cfg, golden in cases:
        ref = reference_gff_to_bed(
            payload,
            fmt=str(cfg["format"]),
            feature_type=str(cfg["featureType"]),
            bed_columns=int(cfg["bedColumns"]),
            name_attribute=str(cfg["nameAttribute"]),
        )
        if golden is not None and ref != golden:
            print(
                f"FAIL golden mismatch for {name}:\n  ref={ref!r}\n  golden={golden!r}",
                file=sys.stderr,
            )
            return 1

        standalone_args = [
            str(conv_bin),
            "--format",
            str(cfg["format"]),
            "--feature-type",
            str(cfg["featureType"]),
            "--bed-columns",
            str(cfg["bedColumns"]),
            "--name-attribute",
            str(cfg["nameAttribute"]),
        ]
        proc = subprocess.run(standalone_args, input=payload, capture_output=True, check=True)
        if proc.stdout != ref:
            print(
                f"FAIL standalone {name}:\n  expected: {ref!r}\n  observed: {proc.stdout!r}",
                file=sys.stderr,
            )
            return 1

        cfg_json = json.dumps(cfg, sort_keys=True, separators=(",", ":"))
        cli_proc = subprocess.run(
            [str(cli_bin), "run", "moonwater.gff-to-bed", "--config", cfg_json],
            input=payload,
            capture_output=True,
            check=True,
        )
        if cli_proc.stdout != ref:
            print(
                f"FAIL moonwater CLI {name}:\n  expected: {ref!r}\n  observed: {cli_proc.stdout!r}",
                file=sys.stderr,
            )
            return 1
        print(f"PASS gff-to-bed {name} ({len(ref)} B)")

    # Compositional check: pipe gff-to-bed output directly into bed-merge and bed-stats!
    gff3_bytes = (fixtures_dir / "sample.gff3").read_bytes()
    bed6_proc = subprocess.run(
        [
            str(cli_bin),
            "run",
            "moonwater.gff-to-bed",
            "--config",
            '{"bedColumns":6,"featureType":"","format":"gff3","nameAttribute":"ID"}',
        ],
        input=gff3_bytes,
        capture_output=True,
        check=True,
    )
    merged_proc = subprocess.run(
        [str(cli_bin), "run", "moonwater.bed-merge", "--config", '{"distance":0}'],
        input=bed6_proc.stdout,
        capture_output=True,
        check=True,
    )
    expected_merged = b"chr1\t100\t200\nchr2\t4\t5\n"
    if merged_proc.stdout != expected_merged:
        print(
            f"FAIL gff-to-bed | bed-merge:\n  expected: {expected_merged!r}\n  observed: {merged_proc.stdout!r}",
            file=sys.stderr,
        )
        return 1
    print("PASS gff-to-bed | bed-merge composition")

    stats_proc = subprocess.run(
        [str(cli_bin), "run", "moonwater.bed-stats", "--config", "{}"],
        input=bed6_proc.stdout,
        capture_output=True,
        check=True,
    )
    stats_obj = json.loads(stats_proc.stdout.decode("utf-8"))
    # Intervals from sample.gff3: [100,200) (100), [100,150) (50), [120,180) (60), [4,5) (1) => total=211, merged=101
    if stats_obj["intervalCount"] != 4 or stats_obj["totalBases"] != 211 or stats_obj["mergedBases"] != 101:
        print(f"FAIL gff-to-bed | bed-stats unexpected summary: {stats_obj}", file=sys.stderr)
        return 1
    print("PASS gff-to-bed | bed-stats composition")

    bad = subprocess.run(
        [str(conv_bin), "--format", "gff3"],
        input=(fixtures_dir / "malformed-inverted.gff3").read_bytes(),
        capture_output=True,
    )
    if bad.returncode != 2:
        print(
            f"FAIL expected exit 2 for malformed-inverted.gff3, got {bad.returncode}",
            file=sys.stderr,
        )
        return 1
    print("PASS gff-to-bed malformed-inverted.gff3 rejected (exit 2)")

    bad_cfg = subprocess.run(
        [str(cli_bin), "run", "moonwater.gff-to-bed", "--config", '{"format":"gff3","bedColumns":4}'],
        input=b"",
        capture_output=True,
    )
    if bad_cfg.returncode != 3:
        print(
            f"FAIL expected exit 3 for bedColumns=4, got {bad_cfg.returncode}",
            file=sys.stderr,
        )
        return 1
    print("PASS gff-to-bed invalid bedColumns=4 rejected (exit 3)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
