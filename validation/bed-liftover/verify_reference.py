#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.bed-liftover` v0.1.0.

Cross-checks the Rust binary (`moonwater-bed-liftover`) byte-for-byte against an
independent exact-rational (`fractions.Fraction`) implementation of UCSC `.chain`
coordinate projection across fixtures, policy matrices, and randomized tests.
"""

from __future__ import annotations

import json
import random
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from fractions import Fraction
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES_DIR = REPO_ROOT / "crates" / "bed-liftover" / "fixtures"


@dataclass(frozen=True)
class Block:
    t_start: int
    t_end: int
    q_start: int


@dataclass(frozen=True)
class Chain:
    score: int
    cid: int
    order: int
    t_name: str
    t_start: int
    t_end: int
    q_name: str
    q_size: int
    q_minus: bool
    blocks: list[Block]


def parse_chains(raw: str) -> list[Chain]:
    chains: list[Chain] = []
    active = None
    for line in raw.splitlines():
        s = line.strip()
        if not s or s.startswith("#"):
            continue
        cols = s.split()
        if active is None:
            assert len(cols) == 13 and cols[0] == "chain"
            assert cols[4] == "+"
            active = {
                "score": int(cols[1]),
                "t_name": cols[2],
                "t_size": int(cols[3]),
                "t_start": int(cols[5]),
                "t_end": int(cols[6]),
                "q_name": cols[7],
                "q_size": int(cols[8]),
                "q_minus": cols[9] == "-",
                "q_start": int(cols[10]),
                "q_end": int(cols[11]),
                "cid": int(cols[12]),
                "cur_t": int(cols[5]),
                "cur_q": int(cols[10]),
                "blocks": [],
            }
        else:
            size = int(cols[0])
            b = Block(active["cur_t"], active["cur_t"] + size, active["cur_q"])
            active["blocks"].append(b)
            if len(cols) == 3:
                active["cur_t"] += size + int(cols[1])
                active["cur_q"] += size + int(cols[2])
            else:
                assert len(cols) == 1
                assert b.t_end == active["t_end"]
                assert active["cur_q"] + size == active["q_end"]
                chains.append(
                    Chain(
                        score=active["score"],
                        cid=active["cid"],
                        order=len(chains),
                        t_name=active["t_name"],
                        t_start=active["t_start"],
                        t_end=active["t_end"],
                        q_name=active["q_name"],
                        q_size=active["q_size"],
                        q_minus=active["q_minus"],
                        blocks=active["blocks"],
                    )
                )
                active = None
    assert active is None
    return chains


def flip_extra_strand(extra: str, flip: bool) -> str:
    if not flip or not extra:
        return extra
    parts = extra.split("\t")
    if len(parts) >= 3:
        if parts[2] == "+":
            parts[2] = "-"
        elif parts[2] == "-":
            parts[2] = "+"
    return "\t".join(parts)


def reference_liftover(
    chains_text: str,
    bed_text: str,
    *,
    min_match: str = "0.95",
    unmapped_policy: str = "drop",
    multiple_match_policy: str = "highest_chain_score",
    preserve_extra: bool = True,
) -> tuple[int, str]:
    chains = parse_chains(chains_text)
    mm = Fraction(min_match)
    out_lines: list[str] = []

    for raw_line in bed_text.splitlines():
        if not raw_line or raw_line.startswith(("#", "track ", "track\t", "browser ", "browser\t")):
            continue
        cols = raw_line.split("\t")
        chrom, start, end = cols[0], int(cols[1]), int(cols[2])
        extra = "\t".join(cols[3:]) if len(cols) > 3 else ""
        length = end - start

        hits = []
        for ch in chains:
            if ch.t_name != chrom or start >= ch.t_end or end <= ch.t_start:
                continue
            matched = 0
            q_min = None
            q_max = None
            for blk in ch.blocks:
                ov_s = max(start, blk.t_start)
                ov_e = min(end, blk.t_end)
                if ov_s >= ov_e:
                    continue
                d0 = ov_s - blk.t_start
                d1 = ov_e - blk.t_start
                matched += ov_e - ov_s
                if ch.q_minus:
                    qs = ch.q_size - (blk.q_start + d1)
                    qe = ch.q_size - (blk.q_start + d0)
                else:
                    qs = blk.q_start + d0
                    qe = blk.q_start + d1
                q_min = qs if q_min is None else min(q_min, qs)
                q_max = qe if q_max is None else max(q_max, qe)
            if matched > 0 and Fraction(matched, length) >= mm:
                hits.append((ch, q_min, q_max))

        if not hits:
            if unmapped_policy == "reject":
                return 2, ""
            continue
        if len(hits) >= 2 and multiple_match_policy == "reject_ambiguous":
            return 2, ""
        hits.sort(key=lambda item: (-item[0].score, item[0].cid, item[0].order))
        best_ch, qs, qe = hits[0]
        if preserve_extra and extra:
            ex = flip_extra_strand(extra, best_ch.q_minus)
            out_lines.append(f"{best_ch.q_name}\t{qs}\t{qe}\t{ex}\n")
        else:
            out_lines.append(f"{best_ch.q_name}\t{qs}\t{qe}\n")

    return 0, "".join(out_lines)


def run_rust(bin_path: Path, chains_path: Path, bed_path: Path, cfg: dict) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        [
            str(bin_path),
            "--chains",
            str(chains_path),
            "--intervals",
            str(bed_path),
            "--config",
            json.dumps(cfg),
        ],
        capture_output=True,
        check=False,
    )


def main() -> int:
    build = subprocess.run(
        ["cargo", "build", "-p", "moonwater-bed-liftover", "--quiet"],
        cwd=REPO_ROOT,
        check=False,
    )
    if build.returncode != 0:
        return build.returncode
    bin_path = REPO_ROOT / "target" / "debug" / "moonwater-bed-liftover"

    # 1. Fixture verification
    chain_p = FIXTURES_DIR / "hg19-to-hg38.chain"
    bed_p = FIXTURES_DIR / "panel-hg19.bed"
    chain_txt = chain_p.read_text(encoding="utf-8")
    bed_txt = bed_p.read_text(encoding="utf-8")

    for cfg, expected_path in [
        ({}, FIXTURES_DIR / "expected-default.bed"),
        ({"minMatch": "0.60"}, FIXTURES_DIR / "expected-minmatch60.bed"),
    ]:
        ref_code, ref_out = reference_liftover(
            chain_txt, bed_txt, min_match=cfg.get("minMatch", "0.95")
        )
        assert ref_code == 0
        assert ref_out == expected_path.read_text(encoding="utf-8")
        res = run_rust(bin_path, chain_p, bed_p, cfg)
        assert res.returncode == 0, res.stderr.decode()
        assert res.stdout.decode("utf-8") == ref_out

    # 2. Policy matrix + randomized chains/intervals
    rng = random.Random(20261219)
    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        for trial in range(25):
            chain_lines: list[str] = []
            for cid in range(1, 9):
                t_chr = f"chr{rng.choice([1, 2, 3])}"
                q_chr = f"chr{rng.choice([1, 2, 3, 7])}"
                q_strand = rng.choice(["+", "-"])
                t_start = rng.randint(0, 300)
                q_start = rng.randint(0, 300)
                t_cur, q_cur = t_start, q_start
                blk_lines = []
                n_blks = rng.randint(1, 4)
                for b_idx in range(n_blks):
                    sz = rng.randint(15, 60)
                    t_cur += sz
                    q_cur += sz
                    if b_idx + 1 < n_blks:
                        dt = rng.randint(0, 15)
                        dq = rng.randint(0, 15)
                        blk_lines.append(f"{sz} {dt} {dq}")
                        t_cur += dt
                        q_cur += dq
                    else:
                        blk_lines.append(f"{sz}")
                t_size = t_cur + rng.randint(50, 200)
                q_size = q_cur + rng.randint(50, 200)
                score = rng.randint(100, 10000)
                chain_lines.append(
                    f"chain {score} {t_chr} {t_size} + {t_start} {t_cur} "
                    f"{q_chr} {q_size} {q_strand} {q_start} {q_cur} {cid}"
                )
                chain_lines.extend(blk_lines)
                chain_lines.append("")
            c_txt = "\n".join(chain_lines)

            bed_lines = []
            for idx in range(20):
                ch = f"chr{rng.choice([1, 2, 3])}"
                s = rng.randint(0, 500)
                e = s + rng.randint(5, 80)
                strand = rng.choice(["+", "-", "."])
                bed_lines.append(f"{ch}\t{s}\t{e}\tfeat_{idx}\t{idx * 10}\t{strand}")
            b_txt = "\n".join(bed_lines) + "\n"

            cp = tmp_dir / f"t{trial}.chain"
            bp = tmp_dir / f"t{trial}.bed"
            cp.write_text(c_txt, encoding="utf-8")
            bp.write_text(b_txt, encoding="utf-8")

            for mm in ("0.50", "0.95", "1.0"):
                for mult in ("highest_chain_score", "reject_ambiguous"):
                    for preserve in (True, False):
                        cfg = {
                            "minMatch": mm,
                            "unmappedPolicy": "drop",
                            "multipleMatchPolicy": mult,
                            "chromMismatchPolicy": "ignore",
                            "preserveExtraColumns": preserve,
                        }
                        ref_code, ref_out = reference_liftover(
                            c_txt,
                            b_txt,
                            min_match=mm,
                            unmapped_policy="drop",
                            multiple_match_policy=mult,
                            preserve_extra=preserve,
                        )
                        res = run_rust(bin_path, cp, bp, cfg)
                        assert res.returncode == ref_code, (
                            f"trial {trial} cfg={cfg} expected rc={ref_code}, got {res.returncode}: {res.stderr.decode()}"
                        )
                        if ref_code == 0:
                            assert res.stdout.decode("utf-8") == ref_out, (
                                f"trial {trial} cfg={cfg} stdout mismatch"
                            )

    print("PASS: bed-liftover verified against independent exact-rational Python oracle (fixtures + 25 randomized trials x 12 configs = 300 checks).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
