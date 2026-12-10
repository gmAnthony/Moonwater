#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.vcf-concordance` v0.1.0.

Cross-checks:
  1. Independent pure-Python implementation of `specs/tools/vcf-concordance-v1.md`
  2. Standalone `moonwater-vcf-concordance -t <TRUTH> -q <QUERY> ...`
  3. Unified `moonwater run moonwater.vcf-concordance --input-port truth=... --input-port query=...`

Covers all canonical fixtures, exact_allele and site_pos modes, passOnly,
compareGenotypes (true/false), phaseSensitive (true/false), sampleIndex,
multiallelic decomposition, ALT='.' exclusion, header-only VCFs (null rates),
chromMismatchPolicy (reject/ignore), missing_sample rejection, and seeded
randomized stress trials.
"""

from __future__ import annotations

import json
import random
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURES = REPO_ROOT / "crates" / "vcf-concordance" / "fixtures"


def normalize_chrom(chrom: str) -> str:
    lower = chrom.lower()
    stripped = lower[3:] if len(lower) > 3 and lower.startswith("chr") else lower
    return "m" if stripped == "mt" else stripped


def format_rate_6dp(num: int, den: int) -> str:
    if den == 0:
        return "null"
    scale = 1_000_000
    q, r = divmod(num * scale, den)
    if 2 * r > den or (2 * r == den and q % 2 == 1):
        q += 1
    return f"{q // scale}.{q % scale:06d}"


def parse_gt_token(gt_raw: str) -> tuple[list[int], list[str]] | None:
    if not gt_raw or gt_raw == ".":
        return None
    alleles: list[int] = []
    seps: list[str] = []
    cur: list[str] = []
    for ch in gt_raw:
        if ch in ("/", "|"):
            tok = "".join(cur)
            if not tok or tok == "." or not tok.isascii() or not tok.isdigit():
                return None
            alleles.append(int(tok))
            seps.append(ch)
            cur = []
        else:
            cur.append(ch)
    tok = "".join(cur)
    if not tok or tok == "." or not tok.isascii() or not tok.isdigit():
        return None
    alleles.append(int(tok))
    return alleles, seps


def extract_gt(cols: list[str], sample_index: int) -> tuple[list[int], list[str]] | None:
    fmt = cols[8].split(":")
    try:
        gt_idx = fmt.index("GT")
    except ValueError:
        return None
    sample_fields = cols[9 + sample_index].split(":")
    if gt_idx >= len(sample_fields):
        return None
    return parse_gt_token(sample_fields[gt_idx])


def classify_exact_allele(
    parsed: tuple[list[int], list[str]] | None,
    a_idx: int,
    phase_sensitive: bool,
) -> Any:
    if parsed is None:
        return ("missing",)
    alleles, seps = parsed

    def role(idx: int) -> str:
        if idx == 0:
            return "ref"
        if idx == a_idx:
            return "alt"
        return "other"

    if phase_sensitive:
        return ("phased", tuple(seps), tuple(role(i) for i in alleles))
    if len(alleles) == 2:
        r1, r2 = role(alleles[0]), role(alleles[1])
        if (r1, r2) == ("ref", "ref"):
            return ("unphased", "hom_ref")
        if (r1, r2) in (("ref", "alt"), ("alt", "ref")):
            return ("unphased", "het")
        if (r1, r2) == ("alt", "alt"):
            return ("unphased", "hom_alt")
        return ("unphased", "other")
    return ("unphased", "other")


def classify_site_pos(
    parsed: tuple[list[int], list[str]] | None,
    ref_upper: str,
    alts_upper: list[str],
    phase_sensitive: bool,
) -> Any:
    if parsed is None:
        return ("missing",)
    alleles, seps = parsed
    resolved: list[str] = []
    for idx in alleles:
        if idx == 0:
            resolved.append(ref_upper)
        elif 1 <= idx <= len(alts_upper) and alts_upper[idx - 1] != ".":
            resolved.append(alts_upper[idx - 1])
        else:
            return ("missing",)
    if phase_sensitive:
        return ("phased", tuple(seps), tuple(resolved))
    return ("unphased", tuple(sorted(resolved)))


def parse_vcf_callset(
    vcf_bytes: bytes,
    port: str,
    match_mode: str,
    pass_only: bool,
    compare_genotypes: bool,
    sample_index: int,
    phase_sensitive: bool,
) -> tuple[dict[tuple[Any, ...], Any], set[str]]:
    lines = vcf_bytes.decode("utf-8").splitlines()
    header_cols: list[str] | None = None
    data_start = 0
    for idx, line in enumerate(lines):
        if line.startswith("##"):
            continue
        if line.startswith("#CHROM\t"):
            header_cols = line.split("\t")
            data_start = idx + 1
            break
    if header_cols is None:
        raise ValueError(f"missing_header:{port}")

    sample_count = max(0, len(header_cols) - 9) if len(header_cols) >= 9 else 0
    if compare_genotypes and sample_count <= sample_index:
        raise ValueError(f"missing_sample:{port}")

    variants: dict[tuple[Any, ...], Any] = {}
    chroms: set[str] = set()

    for line in lines[data_start:]:
        cols = line.split("\t")
        chrom = cols[0]
        pos = int(cols[1])
        ref_u = cols[3].upper()
        alt_raw = cols[4]
        flt = cols[6]

        if pass_only and flt != "PASS":
            continue
        if alt_raw == ".":
            continue

        alts = alt_raw.split(",")
        parsed_gt = extract_gt(cols, sample_index) if compare_genotypes else None

        if match_mode == "exact_allele":
            for zero_idx, alt in enumerate(alts):
                if alt == ".":
                    continue
                a_idx = zero_idx + 1
                key = (chrom, pos, ref_u, alt.upper())
                chroms.add(chrom)
                if key not in variants:
                    variants[key] = (
                        classify_exact_allele(parsed_gt, a_idx, phase_sensitive)
                        if compare_genotypes
                        else ("disabled",)
                    )
        elif match_mode == "site_pos":
            if not any(a != "." for a in alts):
                continue
            key = (chrom, pos)
            chroms.add(chrom)
            if key not in variants:
                variants[key] = (
                    classify_site_pos(
                        parsed_gt,
                        ref_u,
                        [a.upper() for a in alts],
                        phase_sensitive,
                    )
                    if compare_genotypes
                    else ("disabled",)
                )
        else:
            raise ValueError(f"invalid_match_mode:{match_mode}")

    return variants, chroms


def oracle_concordance_json_line(
    truth_bytes: bytes,
    query_bytes: bytes,
    match_mode: str = "exact_allele",
    pass_only: bool = False,
    compare_genotypes: bool = True,
    sample_index: int = 0,
    phase_sensitive: bool = False,
    chrom_mismatch_policy: str = "reject",
) -> bytes:
    truth_vars, truth_chroms = parse_vcf_callset(
        truth_bytes,
        "truth",
        match_mode,
        pass_only,
        compare_genotypes,
        sample_index,
        phase_sensitive,
    )
    query_vars, query_chroms = parse_vcf_callset(
        query_bytes,
        "query",
        match_mode,
        pass_only,
        compare_genotypes,
        sample_index,
        phase_sensitive,
    )

    if chrom_mismatch_policy == "reject" and truth_chroms and query_chroms:
        if not (truth_chroms & query_chroms):
            q_norms = {normalize_chrom(c) for c in query_chroms}
            if any(normalize_chrom(c) in q_norms for c in truth_chroms):
                raise ValueError("chrom_naming_mismatch")

    tp = 0
    fn = 0
    fp = 0
    per_chrom: dict[str, list[int]] = {}  # [tp, fp, fn]
    gt_conc = 0
    gt_disc = 0
    gt_miss = 0

    for key, t_gt in truth_vars.items():
        chrom = key[0]
        if key in query_vars:
            tp += 1
            per_chrom.setdefault(chrom, [0, 0, 0])[0] += 1
            if compare_genotypes:
                q_gt = query_vars[key]
                if t_gt == ("missing",) or q_gt == ("missing",):
                    gt_miss += 1
                elif t_gt == q_gt:
                    gt_conc += 1
                else:
                    gt_disc += 1
        else:
            fn += 1
            per_chrom.setdefault(chrom, [0, 0, 0])[2] += 1

    for key in query_vars:
        if key not in truth_vars:
            fp += 1
            per_chrom.setdefault(key[0], [0, 0, 0])[1] += 1

    by_chrom_parts = []
    for chrom in sorted(per_chrom):
        c_tp, c_fp, c_fn = per_chrom[chrom]
        by_chrom_parts.append(
            f'{{"chrom":{json.dumps(chrom)},"falseNegatives":{c_fn},"falsePositives":{c_fp},"truePositives":{c_tp}}}'
        )

    f1_str = format_rate_6dp(2 * tp, 2 * tp + fp + fn)
    prec_str = format_rate_6dp(tp, tp + fp)
    rec_str = format_rate_6dp(tp, tp + fn)

    if compare_genotypes:
        compared = gt_conc + gt_disc
        rate_str = format_rate_6dp(gt_conc, compared)
        gt_str = (
            f'{{"compared":{compared},"concordanceRate":{rate_str},'
            f'"concordant":{gt_conc},"discordant":{gt_disc},"missing":{gt_miss}}}'
        )
    else:
        gt_str = "null"

    line = (
        f'{{"byChrom":[{",".join(by_chrom_parts)}],"f1":{f1_str},'
        f'"falseNegatives":{fn},"falsePositives":{fp},"genotypeStats":{gt_str},'
        f'"matchMode":{json.dumps(match_mode)},"precision":{prec_str},'
        f'"queryCount":{tp + fp},"recall":{rec_str},'
        f'"truePositives":{tp},"truthCount":{tp + fn}}}\n'
    )
    return line.encode("utf-8")


def run_standalone(
    standalone_bin: Path,
    truth_path: Path,
    query_path: Path,
    cfg: dict[str, Any],
) -> subprocess.CompletedProcess[bytes]:
    cmd = [
        str(standalone_bin),
        "-t",
        str(truth_path),
        "-q",
        str(query_path),
        "--match-mode",
        cfg["matchMode"],
        "--sample-index",
        str(cfg["sampleIndex"]),
        "--chrom-mismatch",
        cfg["chromMismatchPolicy"],
    ]
    if cfg["passOnly"]:
        cmd.append("--pass-only")
    if not cfg["compareGenotypes"]:
        cmd.append("--no-genotypes")
    if cfg["phaseSensitive"]:
        cmd.append("--phase-sensitive")
    return subprocess.run(cmd, capture_output=True, check=False)


def run_unified(
    unified_bin: Path,
    truth_path: Path,
    query_path: Path,
    cfg: dict[str, Any],
) -> subprocess.CompletedProcess[bytes]:
    cmd = [
        str(unified_bin),
        "run",
        "moonwater.vcf-concordance",
        "--config",
        json.dumps(cfg, separators=(",", ":"), sort_keys=True),
        "--input-port",
        f"truth={truth_path}",
        "--input-port",
        f"query={query_path}",
    ]
    return subprocess.run(cmd, capture_output=True, check=False)


def main() -> int:
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "-p",
            "moonwater-vcf-concordance",
            "-p",
            "moonwater-cli",
        ],
        cwd=REPO_ROOT,
        check=True,
    )
    standalone_bin = REPO_ROOT / "target" / "debug" / "moonwater-vcf-concordance"
    unified_bin = REPO_ROOT / "target" / "debug" / "moonwater"

    # 1. Verify all canonical fixtures against oracle + golden files + both CLIs
    fixture_cases: list[tuple[str, Path, Path, dict[str, Any], Path]] = [
        (
            "exact-allele-default",
            FIXTURES / "truth.vcf",
            FIXTURES / "query.vcf",
            {
                "chromMismatchPolicy": "reject",
                "compareGenotypes": True,
                "matchMode": "exact_allele",
                "passOnly": False,
                "phaseSensitive": False,
                "sampleIndex": 0,
            },
            FIXTURES / "expected-exact-allele.json",
        ),
        (
            "pass-only",
            FIXTURES / "truth.vcf",
            FIXTURES / "query.vcf",
            {
                "chromMismatchPolicy": "reject",
                "compareGenotypes": True,
                "matchMode": "exact_allele",
                "passOnly": True,
                "phaseSensitive": False,
                "sampleIndex": 0,
            },
            FIXTURES / "expected-pass-only.json",
        ),
        (
            "site-pos",
            FIXTURES / "truth.vcf",
            FIXTURES / "query.vcf",
            {
                "chromMismatchPolicy": "reject",
                "compareGenotypes": True,
                "matchMode": "site_pos",
                "passOnly": False,
                "phaseSensitive": False,
                "sampleIndex": 0,
            },
            FIXTURES / "expected-site-pos.json",
        ),
        (
            "phase-sensitive",
            FIXTURES / "truth.vcf",
            FIXTURES / "query.vcf",
            {
                "chromMismatchPolicy": "reject",
                "compareGenotypes": True,
                "matchMode": "exact_allele",
                "passOnly": False,
                "phaseSensitive": True,
                "sampleIndex": 0,
            },
            FIXTURES / "expected-phase-sensitive.json",
        ),
        (
            "header-only",
            FIXTURES / "header-only.vcf",
            FIXTURES / "header-only.vcf",
            {
                "chromMismatchPolicy": "reject",
                "compareGenotypes": True,
                "matchMode": "exact_allele",
                "passOnly": False,
                "phaseSensitive": False,
                "sampleIndex": 0,
            },
            FIXTURES / "expected-header-only.json",
        ),
    ]

    for label, truth_p, query_p, cfg, golden_p in fixture_cases:
        want = oracle_concordance_json_line(
            truth_p.read_bytes(),
            query_p.read_bytes(),
            match_mode=cfg["matchMode"],
            pass_only=cfg["passOnly"],
            compare_genotypes=cfg["compareGenotypes"],
            sample_index=cfg["sampleIndex"],
            phase_sensitive=cfg["phaseSensitive"],
            chrom_mismatch_policy=cfg["chromMismatchPolicy"],
        )
        golden = golden_p.read_bytes()
        assert want == golden, f"{label}: oracle diverged from golden:\n  oracle: {want!r}\n  golden: {golden!r}"

        s_res = run_standalone(standalone_bin, truth_p, query_p, cfg)
        assert s_res.returncode == 0, f"{label} standalone failed: {s_res.stderr.decode()}"
        assert s_res.stdout == want, f"{label} standalone diverged:\n  got:  {s_res.stdout!r}\n  want: {want!r}"

        u_res = run_unified(unified_bin, truth_p, query_p, cfg)
        assert u_res.returncode == 0, f"{label} unified failed: {u_res.stderr.decode()}"
        assert u_res.stdout == want, f"{label} unified diverged:\n  got:  {u_res.stdout!r}\n  want: {want!r}"

    # 2. Verify sampleIndex=1 and compareGenotypes=false on fixtures
    extra_cases = [
        (
            "sample-index-1",
            FIXTURES / "truth.vcf",
            FIXTURES / "query.vcf",
            {
                "chromMismatchPolicy": "reject",
                "compareGenotypes": True,
                "matchMode": "exact_allele",
                "passOnly": False,
                "phaseSensitive": False,
                "sampleIndex": 1,
            },
        ),
        (
            "compare-genotypes-false-sites-only",
            FIXTURES / "truth.vcf",
            FIXTURES / "sites-only.vcf",
            {
                "chromMismatchPolicy": "reject",
                "compareGenotypes": False,
                "matchMode": "exact_allele",
                "passOnly": False,
                "phaseSensitive": False,
                "sampleIndex": 0,
            },
        ),
        (
            "chrom-mismatch-ignore",
            FIXTURES / "truth.vcf",
            FIXTURES / "query-chrom-mismatch.vcf",
            {
                "chromMismatchPolicy": "ignore",
                "compareGenotypes": True,
                "matchMode": "exact_allele",
                "passOnly": False,
                "phaseSensitive": False,
                "sampleIndex": 0,
            },
        ),
    ]
    for label, truth_p, query_p, cfg in extra_cases:
        want = oracle_concordance_json_line(
            truth_p.read_bytes(),
            query_p.read_bytes(),
            match_mode=cfg["matchMode"],
            pass_only=cfg["passOnly"],
            compare_genotypes=cfg["compareGenotypes"],
            sample_index=cfg["sampleIndex"],
            phase_sensitive=cfg["phaseSensitive"],
            chrom_mismatch_policy=cfg["chromMismatchPolicy"],
        )
        s_res = run_standalone(standalone_bin, truth_p, query_p, cfg)
        assert s_res.returncode == 0 and s_res.stdout == want, f"{label} standalone mismatch"
        u_res = run_unified(unified_bin, truth_p, query_p, cfg)
        assert u_res.returncode == 0 and u_res.stdout == want, f"{label} unified mismatch"

    # 3. Verify fail-closed errors: chrom_naming_mismatch and missing_sample (truth & query)
    default_cfg = {
        "chromMismatchPolicy": "reject",
        "compareGenotypes": True,
        "matchMode": "exact_allele",
        "passOnly": False,
        "phaseSensitive": False,
        "sampleIndex": 0,
    }
    err_cases = [
        ("chrom_naming_mismatch", FIXTURES / "truth.vcf", FIXTURES / "query-chrom-mismatch.vcf", None),
        ("missing_sample", FIXTURES / "truth.vcf", FIXTURES / "sites-only.vcf", "query"),
        ("missing_sample", FIXTURES / "sites-only.vcf", FIXTURES / "query.vcf", "truth"),
    ]
    for expected_kind, truth_p, query_p, expected_port in err_cases:
        s_res = run_standalone(standalone_bin, truth_p, query_p, default_cfg)
        assert s_res.returncode == 2 and s_res.stdout == b"", f"standalone {expected_kind} failed"
        u_res = run_unified(unified_bin, truth_p, query_p, default_cfg)
        assert u_res.returncode == 2 and u_res.stdout == b"", f"unified {expected_kind} failed"
        err_json = json.loads(u_res.stderr.decode("utf-8"))
        assert err_json["kind"] == expected_kind, f"got {err_json}"
        assert err_json["tool"] == "moonwater.vcf-concordance"
        if expected_port is not None:
            assert err_json["port"] == expected_port, f"got {err_json}"

    # 4. Seeded randomized differential trials across all config flags
    rng = random.Random(20261210)
    chroms = ["chr1", "chr2", "chrM"]
    bases = ["A", "C", "G", "T"]
    gts = ["0/0", "0/1", "1/0", "1/1", "0|1", "1|0", "1/2", "1|2", "2|1", "./.", ".|1", "1"]

    with tempfile.TemporaryDirectory(prefix="mw-vcf-conc-ref-") as tmp:
        tmp_dir = Path(tmp)
        trials = 0
        for t in range(16):
            def make_vcf(count: int) -> bytes:
                rows = [
                    "##fileformat=VCFv4.2",
                    "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2",
                ]
                for _ in range(count):
                    c = rng.choice(chroms)
                    pos = rng.randint(1, 12)
                    ref = rng.choice(bases)
                    if rng.random() < 0.15:
                        alt = "."
                    elif rng.random() < 0.35:
                        a1 = rng.choice([b for b in bases if b != ref])
                        a2 = rng.choice([b for b in bases if b != ref and b != a1])
                        alt = f"{a1},{a2}"
                    else:
                        alt = rng.choice([b for b in bases if b != ref])
                    flt = "PASS" if rng.random() < 0.7 else "LowQual"
                    gt1 = rng.choice(gts)
                    gt2 = rng.choice(gts)
                    rows.append(f"{c}\t{pos}\t.\t{ref}\t{alt}\t50\t{flt}\t.\tGT\t{gt1}\t{gt2}")
                return ("\n".join(rows) + "\n").encode("utf-8")

            t_path = tmp_dir / f"t_{t}.vcf"
            q_path = tmp_dir / f"q_{t}.vcf"
            t_bytes = make_vcf(rng.randint(0, 14))
            q_bytes = make_vcf(rng.randint(0, 14))
            t_path.write_bytes(t_bytes)
            q_path.write_bytes(q_bytes)

            cfg = {
                "chromMismatchPolicy": "ignore",
                "compareGenotypes": rng.choice([True, False]),
                "matchMode": rng.choice(["exact_allele", "site_pos"]),
                "passOnly": rng.choice([True, False]),
                "phaseSensitive": rng.choice([True, False]),
                "sampleIndex": rng.choice([0, 1]),
            }
            want = oracle_concordance_json_line(
                t_bytes,
                q_bytes,
                match_mode=cfg["matchMode"],
                pass_only=cfg["passOnly"],
                compare_genotypes=cfg["compareGenotypes"],
                sample_index=cfg["sampleIndex"],
                phase_sensitive=cfg["phaseSensitive"],
                chrom_mismatch_policy=cfg["chromMismatchPolicy"],
            )
            s_res = run_standalone(standalone_bin, t_path, q_path, cfg)
            u_res = run_unified(unified_bin, t_path, q_path, cfg)
            assert s_res.returncode == 0 and s_res.stdout == want, (
                f"trial {t} standalone diverged:\n  got:  {s_res.stdout!r}\n  want: {want!r}"
            )
            assert u_res.returncode == 0 and u_res.stdout == want, (
                f"trial {t} unified diverged:\n  got:  {u_res.stdout!r}\n  want: {want!r}"
            )
            trials += 1

    print(
        f"PASS vcf-concordance reference verifier: {len(fixture_cases)} golden fixtures, "
        f"{len(extra_cases)} extra cases, {len(err_cases)} fail-closed error checks, "
        f"and {trials} seeded randomized trials matched byte-for-byte across oracle, standalone CLI, and unified CLI."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
