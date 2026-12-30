#!/usr/bin/env python3
"""Independent Python oracle + live samtools/bedtools verifier for moonwater.bam-longread-qc (ADR-0036)."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
from decimal import Decimal, ROUND_HALF_EVEN
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "bam-longread-qc" / "fixtures"
CIGAR_RE = re.compile(r"(\d+)([MIDNSHP=X])")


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


def ratio_6dp(num: int, den: int) -> str:
    if den == 0:
        return "0.000000"
    val = (Decimal(num) / Decimal(den)).quantize(Decimal("0.000001"), rounding=ROUND_HALF_EVEN)
    return f"{val:.6f}"


def parse_merged_bed(bed_path: Path) -> dict[str, list[tuple[int, int]]]:
    by_chrom: dict[str, list[tuple[int, int]]] = {}
    for raw in bed_path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith(("#", "track ", "browser ")):
            continue
        cols = line.split("\t")
        by_chrom.setdefault(cols[0], []).append((int(cols[1]), int(cols[2])))
    merged: dict[str, list[tuple[int, int]]] = {}
    for chrom, ivs in by_chrom.items():
        ivs.sort()
        out: list[tuple[int, int]] = []
        for s, e in ivs:
            if out and s <= out[-1][1]:
                out[-1] = (out[-1][0], max(out[-1][1], e))
            else:
                out.append((s, e))
        merged[chrom] = out
    return merged


def overlap_bp(intervals: list[tuple[int, int]], s: int, e: int) -> int:
    tot = 0
    for a, b in intervals:
        if b <= s:
            continue
        if a >= e:
            break
        tot += min(b, e) - max(a, s)
    return tot


def oracle_longread_qc(bam_path: Path, bed_path: Path, cfg: dict) -> dict:
    min_mapq = int(cfg.get("minMapq", 0))
    inc_sec = bool(cfg.get("includeSecondary", False))
    inc_supp = bool(cfg.get("includeSupplementary", False))
    thresholds = list(cfg.get("lengthThresholds", [1000, 5000, 10000, 20000, 50000, 100000]))
    min_ov = int(cfg.get("minTargetOverlapBp", 1))
    merged = parse_merged_bed(bed_path)
    has_targets = bool(merged)
    target_span = sum(e - s for ivs in merged.values() for s, e in ivs)

    sam_lines = subprocess.check_output(["samtools", "view", str(bam_path)], text=True).splitlines()
    lengths: list[int] = []
    mapped_reads = mapped_bases = qc_reads = qc_bases = unmapped_reads = 0
    hp_tagged = hp1 = hp2 = hp_other = ps_tagged = 0
    on_reads = on_bases = off_reads = off_bases = 0

    for line in sam_lines:
        cols = line.split("\t")
        flag = int(cols[1])
        if not inc_sec and (flag & 0x100):
            continue
        if not inc_supp and (flag & 0x800):
            continue
        seq = cols[9]
        rlen = 0 if seq == "*" else len(seq)
        lengths.append(rlen)
        for tok in cols[11:]:
            if tok.startswith("HP:i:"):
                hp_tagged += 1
                v = int(tok[5:])
                if v == 1:
                    hp1 += 1
                elif v == 2:
                    hp2 += 1
                else:
                    hp_other += 1
            elif tok.startswith("PS:i:"):
                ps_tagged += 1
        if flag & 0x4:
            unmapped_reads += 1
            continue
        mapped_reads += 1
        mapped_bases += rlen
        mapq = int(cols[4])
        if min_mapq > 0 and (mapq == 255 or mapq < min_mapq):
            continue
        qc_reads += 1
        qc_bases += rlen
        if has_targets:
            chrom = cols[2]
            pos0 = int(cols[3]) - 1
            ref_len = sum(int(n) for n, op in CIGAR_RE.findall(cols[5]) if op in "MDN=X")
            ov = overlap_bp(merged.get(chrom, []), pos0, pos0 + ref_len)
            if ov >= min_ov:
                on_reads += 1
                on_bases += rlen
            else:
                off_reads += 1
                off_bases += rlen

    read_count = len(lengths)
    total_bases = sum(lengths)
    lengths.sort(reverse=True)
    n50 = n90 = 0
    if total_bases > 0:
        t50 = (total_bases + 1) // 2
        t90 = (total_bases * 90 + 99) // 100
        cum = 0
        for l in lengths:
            cum += l
            if n50 == 0 and cum >= t50:
                n50 = l
            if n90 == 0 and cum >= t90:
                n90 = l
                break

    adapt = None
    if has_targets:
        enrich = None
        if on_reads > 0 and off_bases > 0:
            enrich = ratio_6dp(on_bases * off_reads, on_reads * off_bases)
        adapt = {
            "baseEnrichmentRatio": enrich,
            "offTargetBases": off_bases,
            "offTargetMeanLength": ratio_6dp(off_bases, off_reads),
            "offTargetReads": off_reads,
            "onTargetBaseFraction": ratio_6dp(on_bases, on_bases + off_bases),
            "onTargetBases": on_bases,
            "onTargetMeanLength": ratio_6dp(on_bases, on_reads),
            "onTargetReads": on_reads,
            "targetSpanBp": target_span,
        }

    return {
        "adaptiveSampling": adapt,
        "bgzfEofPresent": True,
        "mappedBases": mapped_bases,
        "mappedQcPassBases": qc_bases,
        "mappedQcPassReads": qc_reads,
        "mappedReads": mapped_reads,
        "maxLength": max(lengths) if lengths else 0,
        "meanLength": ratio_6dp(total_bases, read_count),
        "minLength": min(lengths) if lengths else 0,
        "n50": n50,
        "n90": n90,
        "phasing": {
            "hp1Reads": hp1,
            "hp2Reads": hp2,
            "hpOtherReads": hp_other,
            "hpTaggedReads": hp_tagged,
            "phasedFraction": ratio_6dp(hp_tagged, read_count),
            "psTaggedReads": ps_tagged,
        },
        "readCount": read_count,
        "thresholdYields": [
            {
                "minLength": t,
                "readCount": sum(1 for l in lengths if l >= t),
                "totalBases": sum(l for l in lengths if l >= t),
            }
            for t in thresholds
        ],
        "totalBases": total_bases,
        "unmappedReads": unmapped_reads,
    }


def main() -> int:
    if not shutil.which("samtools"):
        print("FAIL: samtools is required for bam-longread-qc verification", file=sys.stderr)
        return 1
    mw = find_moonwater_bin()
    bam = FIXTURES / "sample.bam"
    cases = [
        (
            "panel",
            FIXTURES / "targets.bed",
            {"minMapq": 20, "lengthThresholds": [1000, 5000, 10000]},
            FIXTURES / "expected-panel.json",
        ),
        ("no-panel", FIXTURES / "empty.bed", {}, FIXTURES / "expected-all.json"),
        ("include-secondary", FIXTURES / "targets.bed", {"includeSecondary": True}, None),
    ]
    for name, bed, cfg, golden in cases:
        raw = subprocess.check_output(
            [
                str(mw),
                "run",
                "moonwater.bam-longread-qc@0.1.0",
                "--config",
                json.dumps(cfg),
                "--input-port",
                f"alignments={bam}",
                "--input-port",
                f"targets={bed}",
            ]
        )
        if golden is not None:
            assert raw == golden.read_bytes(), f"{name}: golden bytes mismatch"
        obs = json.loads(raw)
        exp = oracle_longread_qc(bam, bed, cfg)
        assert obs == exp, f"{name}: obs={obs} != exp={exp}"

    print(f"PASS bam-longread-qc verification ({len(cases)}/3 cases matched independent Python + samtools oracle)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
