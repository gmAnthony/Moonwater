#!/usr/bin/env python3
"""Independent pure-Python + samtools reference oracle for moonwater.bam-umi-stats@0.1.0."""

from __future__ import annotations

from collections import Counter, defaultdict
from fractions import Fraction
import json
from pathlib import Path
import random
import shutil
import subprocess
import sys
import tempfile

REPO_ROOT = Path(__file__).resolve().parent.parent.parent


def format_ratio_6dp(num: int, den: int) -> str:
    scaled = Fraction(num * 1_000_000, den)
    q = int(scaled)
    rem = scaled - q
    if rem > Fraction(1, 2) or (rem == Fraction(1, 2) and (q & 1) == 1):
        q += 1
    return f"{q // 1_000_000}.{q % 1_000_000:06d}"


def classify_duplex(tag: str) -> tuple[int, str, int] | None:
    if len(tag) >= 3 and tag[-2] == "/" and tag[-1] in ("A", "B"):
        return (0, tag[:-2], 1 if tag[-1] == "A" else 2)
    if tag.count("-") == 1:
        u1, u2 = tag.split("-", 1)
        if u1 and u2 and u1 != u2:
            if u1 < u2:
                return (1, f"{u1}-{u2}", 1)
            return (1, f"{u2}-{u1}", 2)
    return None


def oracle_from_sam_lines(
    sam_lines: list[str],
    *,
    umi_tag: str = "RX",
    group_by: str = "tag_only",
    primary_only: bool = True,
    exclude_unmapped: bool = False,
    min_mapq: int = 0,
    bgzf_eof_present: bool = True,
) -> dict:
    total = eligible = skipped = tagged = untagged = 0
    families: Counter[tuple[str, int, bool, str]] = Counter()
    duplex: dict[tuple[str, int, int, str], int] = defaultdict(int)

    for line in sam_lines:
        if not line or line.startswith("@"):
            continue
        fields = line.rstrip("\r\n").split("\t")
        total += 1
        flag = int(fields[1])
        rname = fields[2]
        pos = int(fields[3]) - 1
        mapq = int(fields[4])
        if primary_only and (flag & (0x100 | 0x200 | 0x800)) != 0:
            skipped += 1
            continue
        if exclude_unmapped and (flag & 0x4) != 0:
            skipped += 1
            continue
        if min_mapq > 0 and (mapq == 255 or mapq < min_mapq):
            skipped += 1
            continue
        eligible += 1
        rx = mi = None
        for aux in fields[11:]:
            if aux.startswith("MI:Z:") and len(aux) > 5:
                mi = aux[5:]
            elif aux.startswith("RX:Z:") and len(aux) > 5:
                rx = aux[5:]
        val = rx if umi_tag == "RX" else (mi if umi_tag == "MI" else (mi or rx))
        if not val:
            untagged += 1
            continue
        tagged += 1
        if group_by == "tag_only" or (flag & 0x4) != 0:
            rk, pk, is_rev = "*", -1, False
        else:
            rk, pk, is_rev = rname, pos, bool(flag & 0x10)
        families[(rk, pk, is_rev, val)] += 1
        dup = classify_duplex(val)
        if dup is not None:
            kind, stem, bit = dup
            duplex[(rk, pk, kind, stem)] |= bit

    sizes = sorted(families.values())
    distinct = len(sizes)
    singletons = sum(1 for s in sizes if s == 1)
    multi = distinct - singletons
    duplex_cnt = sum(1 for mask in duplex.values() if mask == 0b11)
    hist_counter = Counter(sizes)
    hist = [
        {"familyCount": c, "familySize": s, "readCount": s * c}
        for s, c in sorted(hist_counter.items())
    ]
    if distinct == 0:
        min_s = max_s = mean_s = med_s = sing_r = None
    else:
        min_s, max_s = sizes[0], sizes[-1]
        mean_s = format_ratio_6dp(tagged, distinct)
        if distinct % 2 == 1:
            med_s = f"{sizes[distinct // 2]}.000000"
        else:
            s2 = sizes[distinct // 2 - 1] + sizes[distinct // 2]
            med_s = f"{s2 // 2}.000000" if s2 % 2 == 0 else f"{s2 // 2}.500000"
        sing_r = format_ratio_6dp(singletons, distinct)
    dup_r = format_ratio_6dp(tagged - distinct, tagged) if tagged > 0 else None
    tag_r = format_ratio_6dp(tagged, eligible) if eligible > 0 else None
    return {
        "bgzfEofPresent": bgzf_eof_present,
        "distinctFamilies": distinct,
        "duplexFamilies": duplex_cnt,
        "duplicationRate": dup_r,
        "eligibleRecords": eligible,
        "familySizeHistogram": hist,
        "maxFamilySize": max_s,
        "meanFamilySize": mean_s,
        "medianFamilySize": med_s,
        "minFamilySize": min_s,
        "multiReadFamilies": multi,
        "singletonFamilies": singletons,
        "singletonRate": sing_r,
        "skippedRecords": skipped,
        "taggedRate": tag_r,
        "taggedRecords": tagged,
        "totalRecords": total,
        "untaggedRecords": untagged,
    }


def main() -> int:
    samtools = shutil.which("samtools")
    if not samtools:
        print("samtools required for BAM fixture synthesis", file=sys.stderr)
        return 1

    cli_bin = REPO_ROOT / "target" / "debug" / "moonwater-bam-umi-stats"
    if not cli_bin.exists():
        subprocess.run(
            ["cargo", "build", "-p", "moonwater-bam-umi-stats"],
            cwd=REPO_ROOT,
            check=True,
        )

    rng = random.Random(20261219)
    um_pairs = [("ACGT", "TGCA"), ("GCTA", "ATCG"), ("CCGG", "GGCC"), ("AAAA", "CCCC")]
    checks = 0
    with tempfile.TemporaryDirectory() as tmpdir:
        tmp = Path(tmpdir)
        for trial in range(15):
            sam_lines = [
                "@HD\tVN:1.6\tSO:coordinate",
                "@SQ\tSN:chr1\tLN:500000",
                "@SQ\tSN:chr2\tLN:500000",
            ]
            n_reads = rng.randint(5, 80)
            for idx in range(n_reads):
                chrom = rng.choice(["chr1", "chr2"])
                pos = rng.choice([101, 201, 501, 901])
                flag = rng.choice([0, 16, 1024, 1040, 256, 2048, 4])
                mapq = 0 if (flag & 4) else rng.choice([0, 15, 30, 60, 255])
                if flag & 4:
                    chrom, pos, cigar = "*", 0, "*"
                else:
                    cigar = "10M"
                tags = []
                if rng.random() < 0.85:
                    u1, u2 = rng.choice(um_pairs)
                    flip = rng.choice([False, True])
                    rx = f"{u2}-{u1}" if flip else f"{u1}-{u2}"
                    mi = f"{rng.randint(1, 6)}/{'B' if flip else 'A'}"
                    tags.append(f"RX:Z:{rx}")
                    if rng.random() < 0.8:
                        tags.append(f"MI:Z:{mi}")
                tail = ("\t" + "\t".join(tags)) if tags else ""
                sam_lines.append(
                    f"r{trial}_{idx}\t{flag}\t{chrom}\t{pos}\t{mapq}\t{cigar}\t*\t0\t0\tACGTACGTAC\tIIIIIIIIII{tail}"
                )
            sam_path = tmp / f"t{trial}.sam"
            bam_path = tmp / f"t{trial}.bam"
            sam_path.write_text("\n".join(sam_lines) + "\n", encoding="utf-8")
            subprocess.run(
                [samtools, "view", "-bS", "-o", str(bam_path), str(sam_path)],
                check=True,
            )
            for umi_tag in ("RX", "MI", "auto"):
                for group_by in ("tag_only", "coord_and_tag"):
                    min_mapq = rng.choice([0, 20])
                    exclude_unmapped = rng.choice([False, True])
                    expected = oracle_from_sam_lines(
                        sam_lines,
                        umi_tag=umi_tag,
                        group_by=group_by,
                        primary_only=True,
                        exclude_unmapped=exclude_unmapped,
                        min_mapq=min_mapq,
                    )
                    cmd = [
                        str(cli_bin),
                        "--umi-tag",
                        umi_tag,
                        "--group-by",
                        group_by,
                        "--min-mapq",
                        str(min_mapq),
                        "--threads",
                        str(rng.choice([1, 2])),
                    ]
                    if exclude_unmapped:
                        cmd.append("--exclude-unmapped")
                    cmd.append(str(bam_path))
                    proc = subprocess.run(cmd, check=True, capture_output=True, text=True)
                    got = json.loads(proc.stdout)
                    if got != expected:
                        print(f"MISMATCH trial={trial} tag={umi_tag} group={group_by}", file=sys.stderr)
                        print("GOT:", json.dumps(got, sort_keys=True), file=sys.stderr)
                        print("EXP:", json.dumps(expected, sort_keys=True), file=sys.stderr)
                        return 1
                    checks += 1

    print(f"bam-umi-stats reference verification passed ({checks} randomized BAM checks vs samtools/Python oracle).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
