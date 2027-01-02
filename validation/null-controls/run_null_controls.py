#!/usr/bin/env python3
"""Biological & Statistical Null-Control Gauntlet for Goal 6 primitives (ADR-0037 §2.4).

Complements the syntax-level Ugly-Data Gauntlet (`validation/differential/ugly_data_gauntlet.py`)
with four biological/statistical negative controls executed live against `moonwater`:
  NC-01: Pure-reference control (0% modified BAM + uniform diploid BAM -> beta=0, CV=0, abstain=true)
  NC-02: Depth-gradient control (1x, 5x, 20x, 50x -> monotone variance contraction & missing-site mask)
  NC-03: PCR-jackpot / duplicate-burst control (100x 0x400 duplicates -> invariant vs. explicit shift)
  NC-04: Cross-sample / swapped-manifest control (permuted manifest -> exact feature_id equivariance)

Honest validation boundary: passing synthetic null controls verifies mathematical
sanity and software contract conformance (`scientificValidation: "not-provided"`).
"""

from __future__ import annotations

import argparse
import json
import math
import os
import random
import statistics
import struct
import subprocess
import tempfile
import zlib
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
BGZF_EOF = bytes.fromhex("1f8b08040000000000ff0600424302001b0003000000000000000000")


def find_moonwater_bin(explicit: str | None = None) -> Path:
    if explicit:
        return Path(explicit).resolve()
    env_bin = os.environ.get("MOONWATER_BIN")
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    for rel in ("target/debug/moonwater", "target/release/moonwater"):
        cand = REPO_ROOT / rel
        if cand.is_file():
            return cand
    subprocess.run(["cargo", "build", "-p", "moonwater-cli"], cwd=REPO_ROOT, check=True)
    return REPO_ROOT / "target" / "debug" / "moonwater"


def make_bgzf(raw: bytes) -> bytes:
    out = bytearray()
    for off in range(0, len(raw), 65280):
        chunk = raw[off : off + 65280]
        comp = zlib.compressobj(6, zlib.DEFLATED, -15)
        cdata = comp.compress(chunk) + comp.flush()
        bsize = len(cdata) + 25
        hdr = (
            bytes([31, 139, 8, 4])
            + struct.pack("<I", 0)
            + bytes([0, 255])
            + struct.pack("<H", 6)
            + b"BC"
            + struct.pack("<HH", 2, bsize)
        )
        crc = zlib.crc32(chunk) & 0xFFFFFFFF
        out.extend(hdr + cdata + struct.pack("<II", crc, len(chunk) & 0xFFFFFFFF))
    out.extend(BGZF_EOF)
    return bytes(out)


SEQ_ENCODE = {"=": 0, "A": 1, "C": 2, "M": 3, "G": 4, "R": 5, "S": 6, "V": 7, "T": 8, "N": 15}


def pack_seq(seq: str) -> bytes:
    out = bytearray()
    for i in range(0, len(seq), 2):
        hi = SEQ_ENCODE[seq[i]]
        lo = SEQ_ENCODE[seq[i + 1]] if i + 1 < len(seq) else 0
        out.append((hi << 4) | lo)
    return bytes(out)


def encode_mm_ml_aux(ml_probs: list[int]) -> bytes:
    # MM:Z:C+m.,0,0,...; + ML:B:C,<probs>
    deltas = ",".join("0" for _ in ml_probs)
    mm = f"C+m.,{deltas};".encode("ascii") + b"\x00"
    aux = bytearray()
    aux.extend(b"MMZ")
    aux.extend(mm)
    aux.extend(b"MLBC")
    aux.extend(struct.pack("<I", len(ml_probs)))
    aux.extend(bytes(ml_probs))
    return bytes(aux)


def enc_bam_rec(
    ref_id: int,
    pos: int,
    mapq: int,
    flag: int,
    tlen: int,
    qname: str,
    seq: str,
    aux: bytes = b"",
) -> bytes:
    qn = qname.encode("ascii") + b"\x00"
    cigar = (len(seq) << 4) | 0
    body = bytearray()
    body.extend(struct.pack("<iiBBHHHi", ref_id, pos, len(qn), mapq, 4680, 1, flag, len(seq)))
    body.extend(struct.pack("<iii", ref_id, pos, tlen))
    body.extend(qn)
    body.extend(struct.pack("<I", cigar))
    body.extend(pack_seq(seq))
    body.extend(bytes([30] * len(seq)))
    body.extend(aux)
    return struct.pack("<I", len(body)) + bytes(body)


def make_bam(refs: list[tuple[str, int]], recs: list[bytes]) -> bytes:
    raw = bytearray(b"BAM\x01")
    hdr_txt = "@HD\tVN:1.6\tSO:coordinate\n" + "".join(f"@SQ\tSN:{n}\tLN:{l}\n" for n, l in refs)
    hb = hdr_txt.encode("ascii")
    raw.extend(struct.pack("<I", len(hb)))
    raw.extend(hb)
    raw.extend(struct.pack("<I", len(refs)))
    for n, l in refs:
        nb = n.encode("ascii") + b"\x00"
        raw.extend(struct.pack("<I", len(nb)))
        raw.extend(nb)
        raw.extend(struct.pack("<I", l))
    for r in recs:
        raw.extend(r)
    return make_bgzf(bytes(raw))


def make_safetensors(tensors: list[tuple[str, list[int], list[float]]]) -> bytes:
    payload = bytearray()
    hdr = {}
    for name, shape, vals in tensors:
        s = len(payload)
        for v in vals:
            payload.extend(struct.pack("<d", float(v)))
        e = len(payload)
        hdr[name] = {"dtype": "F64", "shape": shape, "data_offsets": [s, e]}
    hb = json.dumps(hdr, separators=(",", ":")).encode("utf-8")
    return struct.pack("<Q", len(hb)) + hb + bytes(payload)


def run_mw(mw: Path, tool: str, cfg: dict, ports: dict[str, Path], single_input: Path | None = None) -> bytes:
    cmd = [str(mw), "run", tool, "--config", json.dumps(cfg)]
    if single_input is not None:
        cmd.extend(["--input", str(single_input)])
    for k, v in ports.items():
        cmd.extend(["--input-port", f"{k}={v}"])
    res = subprocess.run(cmd, check=True, capture_output=True)
    return res.stdout


def main() -> int:
    parser = argparse.ArgumentParser(description="Run Goal 6 Biological Null-Control Gauntlet.")
    parser.add_argument("--cli-bin", help="Path to moonwater CLI binary.")
    args = parser.parse_args()
    mw = find_moonwater_bin(args.cli_bin)

    with tempfile.TemporaryDirectory() as tmp:
        td = Path(tmp)
        empty_bed = td / "empty.bed"
        empty_bed.write_bytes(b"")

        # ------------------------------------------------------------------
        # NC-01: Pure-reference control
        #   - Zero-modification BAM (all ML=0) -> 0.000000 across all CpGs
        #   - Uniform diploid BAM (exact 4 fragments per 1kb bin) -> CV == 0.0
        #   - Neutral calibrated toy model on all-zero vector -> abstain: true
        # ------------------------------------------------------------------
        seq_cpg = "CGCGCGCG"  # 4 C bases at offsets 0,2,4,6
        no_mod_recs = [
            enc_bam_rec(0, 100, 60, 0x0, 0, f"nomod_{i}", seq_cpg, encode_mm_ml_aux([0, 0, 0, 0]))
            for i in range(10)
        ]
        no_mod_bam = td / "no-mods.bam"
        no_mod_bam.write_bytes(make_bam([("chr1", 4000)], no_mod_recs))

        pileup_bytes = run_mw(mw, "moonwater.bam-mod-pileup@1.0.0", {"base": "C", "modCodes": ["m"]}, {}, single_input=no_mod_bam)
        pileup_p = td / "nomod.bed"
        pileup_p.write_bytes(pileup_bytes)
        manifest_p = td / "manifest.bed"
        manifest_p.write_text(
            "chr1\t100\t101\tcg1\nchr1\t102\t103\tcg2\nchr1\t104\t105\tcg3\nchr1\t106\t107\tcg4\n",
            encoding="utf-8",
        )
        feat_bytes = run_mw(mw, "moonwater.mod-pileup-to-features@0.1.0", {}, {"manifest": manifest_p, "pileup": pileup_p})
        feat_p = td / "nomod-features.tsv"
        feat_p.write_bytes(feat_bytes)
        for row in feat_bytes.decode("utf-8").splitlines()[1:]:
            cols = row.split("\t")
            assert cols[1] == "0.000000" and cols[2] == "1" and cols[4] == "0", cols

        # Uniform diploid BAM: 4 proper first-in-pair fragments in every 1000-bp bin
        unif_recs = []
        for b in range(4):
            for k in range(4):
                unif_recs.append(
                    enc_bam_rec(0, b * 1000 + 100 + k * 50, 60, 0x43, 160, f"u_{b}_{k}", "A" * 50)
                )
        unif_bam = td / "uniform-diploid.bam"
        unif_bam.write_bytes(make_bam([("chr1", 4000)], unif_recs))
        bins_tsv = run_mw(
            mw,
            "moonwater.bam-bin-counts@0.1.0",
            {"binSizeBp": 1000},
            {"alignments": unif_bam, "windows": empty_bed},
        ).decode("utf-8")
        counts = [int(r.split("\t")[3]) for r in bins_tsv.splitlines()[1:]]
        assert counts == [4, 4, 4, 4], counts
        assert statistics.pstdev(counts) == 0.0

        # Calibrated neutral toy model (zero bias, symmetric weights) -> softmax=[0.5, 0.5] -> abstain: true!
        toy_model = td / "neutral.safetensors"
        toy_model.write_bytes(make_safetensors([
            ("weight", [2, 4], [2.0, 2.0, 2.0, 2.0, -2.0, -2.0, -2.0, -2.0]),
            ("bias", [2], [0.0, 0.0]),
        ]))
        inf_doc = json.loads(
            run_mw(
                mw,
                "moonwater.linear-infer@0.1.0",
                {
                    "classLabels": ["class_A", "class_B"],
                    "featureNames": ["cg1", "cg2", "cg3", "cg4"],
                    "minTopProbability": 0.75,
                },
                {"model": toy_model, "features": feat_p},
            ).decode("utf-8")
        )
        assert inf_doc["predictions"][0]["abstain"] is True
        assert inf_doc["predictions"][0]["predictedClass"] is None
        assert "low_top_probability" in inf_doc["predictions"][0]["abstainReasons"]
        print("[PASS] NC-01 Pure-reference control: 0.000000 beta across all CpGs, CV=0.0 diploid bins, abstain=true on neutral toy model")

        # ------------------------------------------------------------------
        # NC-02: Depth-gradient control (1x, 5x, 20x, 50x)
        #   - Deterministic Bernoulli(p=0.5) draws across 20 probes -> monotone MSE contraction
        #   - Exact missing-site mask transition when minValidCoverage=10
        # ------------------------------------------------------------------
        rng = random.Random(20261230)
        n_probes = 20
        dg_manifest = td / "dg_manifest.bed"
        dg_manifest.write_text(
            "".join(f"chr1\t{i * 10}\t{i * 10 + 1}\tcg_{i:02d}\n" for i in range(n_probes)),
            encoding="utf-8",
        )
        # Pre-generate 50x draws per probe so lower depths are nested subsamples
        draws = [[1 if rng.random() < 0.5 else 0 for _ in range(50)] for _ in range(n_probes)]
        mses: dict[int, float] = {}
        observed_at_min10: dict[int, int] = {}
        for depth in (1, 5, 20, 50):
            pileup_lines = []
            for i in range(n_probes):
                n_mod = sum(draws[i][:depth])
                n_unmod = depth - n_mod
                frac = f"{n_mod / depth:.6f}"
                pileup_lines.append(f"chr1\t{i * 10}\t{i * 10 + 1}\t{frac}\t{depth}\t{n_mod}\t{n_unmod}\t+")
            dp = td / f"dg_{depth}x.bed"
            dp.write_text("\n".join(pileup_lines) + "\n", encoding="utf-8")
            out_1 = run_mw(mw, "moonwater.mod-pileup-to-features@0.1.0", {"minValidCoverage": 1}, {"manifest": dg_manifest, "pileup": dp}).decode("utf-8")
            betas = [float(r.split("\t")[1]) for r in out_1.splitlines()[1:]]
            mses[depth] = sum((b - 0.5) ** 2 for b in betas) / n_probes

            out_10 = json.loads(
                run_mw(
                    mw,
                    "moonwater.mod-pileup-to-features@0.1.0",
                    {"minValidCoverage": 10, "outputFormat": "json"},
                    {"manifest": dg_manifest, "pileup": dp},
                ).decode("utf-8")
            )
            observed_at_min10[depth] = out_10["observedCount"]

        assert mses[1] > mses[5] > mses[20] > mses[50], mses
        assert observed_at_min10 == {1: 0, 5: 0, 20: 20, 50: 20}, observed_at_min10
        print(
            f"[PASS] NC-02 Depth-gradient control: monotone MSE contraction "
            f"(1x={mses[1]:.4f} > 5x={mses[5]:.4f} > 20x={mses[20]:.4f} > 50x={mses[50]:.4f}) & exact minValidCoverage=10 mask"
        )

        # ------------------------------------------------------------------
        # NC-03: PCR-jackpot / duplicate-burst control (100x 0x400 duplicates)
        # ------------------------------------------------------------------
        dup_recs = list(unif_recs) + [
            enc_bam_rec(0, 150, 60, 0x443, 120, f"pcr_dup_{k}", "A" * 50)
            for k in range(100)
        ]
        dup_bam = td / "pcr-jackpot.bam"
        dup_bam.write_bytes(make_bam([("chr1", 4000)], dup_recs))
        bins_excl = run_mw(
            mw,
            "moonwater.bam-bin-counts@0.1.0",
            {"binSizeBp": 1000, "excludeFlags": 0x0704},
            {"alignments": dup_bam, "windows": empty_bed},
        )
        assert bins_excl == bins_tsv.encode("utf-8"), "default excludeFlags must be invariant to 100x 0x400 duplicates"

        bins_keep = run_mw(
            mw,
            "moonwater.bam-bin-counts@0.1.0",
            {"binSizeBp": 1000, "excludeFlags": 0x0304},
            {"alignments": dup_bam, "windows": empty_bed},
        ).decode("utf-8")
        kept_counts = [int(r.split("\t")[3]) for r in bins_keep.splitlines()[1:]]
        assert kept_counts == [104, 4, 4, 4], kept_counts
        print("[PASS] NC-03 PCR-jackpot control: byte-identical invariance under 0x0704 vs. exact +100 shift under 0x0304")

        # ------------------------------------------------------------------
        # NC-04: Cross-sample / swapped-manifest control (manifest permutation equivariance)
        # ------------------------------------------------------------------
        orig_manifest = REPO_ROOT / "crates/mod-pileup-to-features/fixtures/manifest.bed"
        orig_pileup = REPO_ROOT / "crates/mod-pileup-to-features/fixtures/pileup.bed"
        shuf_lines = orig_manifest.read_text(encoding="utf-8").splitlines()
        random.Random(99).shuffle(shuf_lines)
        shuf_manifest = td / "shuf_manifest.bed"
        shuf_manifest.write_text("\n".join(shuf_lines) + "\n", encoding="utf-8")

        f_orig = run_mw(mw, "moonwater.mod-pileup-to-features@0.1.0", {}, {"manifest": orig_manifest, "pileup": orig_pileup})
        f_shuf = run_mw(mw, "moonwater.mod-pileup-to-features@0.1.0", {}, {"manifest": shuf_manifest, "pileup": orig_pileup})
        map_orig = {r.split("\t")[0]: r for r in f_orig.decode("utf-8").splitlines()[1:]}
        map_shuf = {r.split("\t")[0]: r for r in f_shuf.decode("utf-8").splitlines()[1:]}
        assert map_orig == map_shuf

        # Downstream linear-infer with explicit featureNames is bit-identical across manifest permutations!
        f_orig_p = td / "f_orig.tsv"
        f_shuf_p = td / "f_shuf.tsv"
        f_orig_p.write_bytes(f_orig)
        f_shuf_p.write_bytes(f_shuf)
        lin_model = REPO_ROOT / "crates/linear-infer/fixtures/demo-linear.safetensors"
        lin_cfg = {
            "classLabels": ["synthetic_pos", "synthetic_neg"],
            "featureNames": ["cg0001", "cg0002", "cg0003", "cg0004"],
        }
        inf_orig = run_mw(mw, "moonwater.linear-infer@0.1.0", lin_cfg, {"model": lin_model, "features": f_orig_p})
        inf_shuf = run_mw(mw, "moonwater.linear-infer@0.1.0", lin_cfg, {"model": lin_model, "features": f_shuf_p})
        assert inf_orig == inf_shuf
        print("[PASS] NC-04 Swapped-manifest control: exact feature_id equivariance and bit-identical downstream linear-infer output")

        # ------------------------------------------------------------------
        # NC-05: Frozen tree-ensemble null controls (ADR-0039 §3.5)
        #   - All-missing (0% observed) triggers deterministic abstain=true (exit 0)
        #   - Feature-row permutation produces byte-identical canonical JSON
        #   - Perturbing unreferenced feature yields exact 0.0 score delta
        # ------------------------------------------------------------------
        tree_model = REPO_ROOT / "crates/tree-infer/fixtures/demo-gbdt.safetensors"
        tree_all_missing = td / "tree_all_missing.tsv"
        tree_all_missing.write_text(
            "feature_id\tvalue\tobserved\tvalid_cov\tmod_count\n"
            "f0\tNA\t0\t0\t0\n"
            "f1\tNA\t0\t0\t0\n"
            "f2\tNA\t0\t0\t0\n"
            "f3\tNA\t0\t0\t0\n",
            encoding="utf-8",
        )
        t_miss_doc = json.loads(
            run_mw(
                mw,
                "moonwater.tree-infer@0.1.0",
                {"minObservedFraction": "0.5", "maxMissingSplitsFraction": "0.25"},
                {"model": tree_model, "features": tree_all_missing},
            ).decode("utf-8")
        )
        tp = t_miss_doc["predictions"][0]
        assert tp["abstain"] is True and tp["predictedClass"] is None, tp
        assert "low_observed_fraction" in tp["abstainReasons"], tp
        assert "excessive_missing_splits" in tp["abstainReasons"], tp

        # Feature-order permutation equivariance + unreferenced feature invariance
        tree_obs = REPO_ROOT / "crates/tree-infer/fixtures/features-observed.tsv"
        obs_lines = tree_obs.read_text(encoding="utf-8").splitlines()
        perm_lines = [obs_lines[0]] + list(reversed(obs_lines[1:]))
        tree_perm = td / "tree_perm.tsv"
        tree_perm.write_text("\n".join(perm_lines) + "\n", encoding="utf-8")
        t_orig_bytes = run_mw(mw, "moonwater.tree-infer@0.1.0", {}, {"model": tree_model, "features": tree_obs})
        t_perm_bytes = run_mw(mw, "moonwater.tree-infer@0.1.0", {}, {"model": tree_model, "features": tree_perm})
        assert t_orig_bytes == t_perm_bytes, "tree-infer must be byte-identical across feature row permutations"

        # Perturb unreferenced feature f3 (demo-gbdt only splits on f0, f1, f2)
        perturbed_lines = [
            "f3\t9999.0\t1\t50\t50" if ln.startswith("f3\t") else ln
            for ln in obs_lines
        ]
        tree_unref = td / "tree_unref.tsv"
        tree_unref.write_text("\n".join(perturbed_lines) + "\n", encoding="utf-8")
        t_unref_bytes = run_mw(mw, "moonwater.tree-infer@0.1.0", {}, {"model": tree_model, "features": tree_unref})
        assert t_orig_bytes == t_unref_bytes, "unreferenced feature perturbation must produce exact 0.0 delta"
        print("[PASS] NC-05 Tree-infer null controls: 0%-observed abstention, row-permutation byte identity, and exact unreferenced-feature invariance")

    print("Biological Null-Control Gauntlet summary: 5/5 passed, 0 failed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
