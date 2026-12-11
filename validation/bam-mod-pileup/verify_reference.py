#!/usr/bin/env python3
"""Independent reference verifier for moonwater.bam-mod-pileup v0.1.0.

Performs independent cross-checks (Constitution Article 2):
  1. Pure-Python stdlib (`gzip` + `struct` + `decimal.Decimal` ROUND_HALF_EVEN)
     SAMv1 §4.2 BAM + SAMv1 §1.7 MM/ML (and legacy Mm/Ml) binary parser oracle
     verifying byte-for-byte identity across:
       Python oracle == golden == standalone CLI == `moonwater run` == WASM (`moonwater-abi-v1`).
  2. Tests `sample-mods.bam` across:
       - default 5mC (`["m"]`) -> `expected-5mc.bed`
       - combined 5mC + 5hmC (`["m", "h"]`) -> `expected-5mc-5hmc.bed`
       - high-confidence (`minModProbByte: 192, maxUnmodProbByte: 63`) -> `expected-high-conf.bed`
       - `minMapq: 20`
       - `primaryOnly: false`
       - `minValidCov: 2`
  3. Tests `no-mods.bam` (0-byte empty output, exit 0).
  4. Tests fail-closed errors (`bad-mm.bam` -> exit 2 `invalid_mod_tag` with PHI check,
     `not-a-bam.sam` -> exit 2 `invalid_bam_magic`), and `--max-decompressed-bytes` (exit 4).
  5. Verifies WASM module has 0 host imports (`WebAssembly.Module.imports(mod).length === 0`).
"""

from __future__ import annotations

import decimal
import gzip
import json
import struct
import subprocess
import sys
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES = REPO_ROOT / "crates" / "bam-mod-pileup" / "fixtures"
WASM_PATH = (
    REPO_ROOT
    / "target"
    / "wasm32-unknown-unknown"
    / "release"
    / "moonwater_bam_mod_pileup_wasm.wasm"
)
MOONWATER_BIN = REPO_ROOT / "target" / "debug" / "moonwater"
STANDALONE_BIN = REPO_ROOT / "target" / "debug" / "moonwater-bam-mod-pileup"

SEQ_DECODE = "=ACMGRSVTWYHKDBN"
COMP = {
    "A": "T", "C": "G", "G": "C", "T": "A", "U": "A",
    "M": "K", "K": "M", "R": "Y", "Y": "R", "S": "S",
    "W": "W", "V": "B", "B": "V", "H": "D", "D": "H",
    "N": "N", "=": "=",
}
BGZF_EOF_BLOCK = bytes([
    0x1F, 0x8B, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00,
    0x00, 0xFF, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
    0x1B, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
])


def format_fraction_exact(mod_count: int, valid_cov: int) -> str:
    ctx = decimal.Context(prec=50, rounding=decimal.ROUND_HALF_EVEN)
    val = ctx.divide(decimal.Decimal(mod_count), decimal.Decimal(valid_cov))
    q = val.quantize(decimal.Decimal("0.000001"), rounding=decimal.ROUND_HALF_EVEN)
    return f"{q:.6f}"


def parse_aux_tags(aux: bytes) -> list[tuple[bytes, bytes, Any]]:
    pos = 0
    n = len(aux)
    out: list[tuple[bytes, bytes, Any]] = []
    while pos < n:
        if pos + 3 > n:
            raise ValueError("truncated aux header")
        tag = aux[pos : pos + 2]
        vtype = aux[pos + 2 : pos + 3]
        pos += 3
        if vtype == b"A":
            out.append((tag, vtype, aux[pos]))
            pos += 1
        elif vtype == b"c":
            out.append((tag, vtype, struct.unpack_from("<b", aux, pos)[0]))
            pos += 1
        elif vtype == b"C":
            out.append((tag, vtype, aux[pos]))
            pos += 1
        elif vtype == b"s":
            out.append((tag, vtype, struct.unpack_from("<h", aux, pos)[0]))
            pos += 2
        elif vtype == b"S":
            out.append((tag, vtype, struct.unpack_from("<H", aux, pos)[0]))
            pos += 2
        elif vtype == b"i":
            out.append((tag, vtype, struct.unpack_from("<i", aux, pos)[0]))
            pos += 4
        elif vtype == b"I":
            out.append((tag, vtype, struct.unpack_from("<I", aux, pos)[0]))
            pos += 4
        elif vtype == b"f":
            out.append((tag, vtype, struct.unpack_from("<f", aux, pos)[0]))
            pos += 4
        elif vtype in (b"Z", b"H"):
            nul = aux.index(0, pos)
            out.append((tag, vtype, aux[pos:nul]))
            pos = nul + 1
        elif vtype == b"B":
            subtype = aux[pos : pos + 1]
            count = struct.unpack_from("<I", aux, pos + 1)[0]
            pos += 5
            elem_size = {b"c": 1, b"C": 1, b"s": 2, b"S": 2, b"i": 4, b"I": 4, b"f": 4}[subtype]
            payload = aux[pos : pos + count * elem_size]
            pos += count * elem_size
            out.append((tag, b"B" + subtype, payload))
        else:
            raise ValueError(f"unknown aux type {vtype!r}")
    return out


def decode_seq(packed: bytes, l_seq: int) -> str:
    chars: list[str] = []
    for i in range(l_seq):
        b = packed[i >> 1]
        nib = (b >> 4) if (i & 1) == 0 else (b & 0xF)
        chars.append(SEQ_DECODE[nib])
    return "".join(chars)


def oracle_bam_mod_pileup(bam_bytes: bytes, config: dict[str, Any]) -> str:
    base = config.get("base", "C")
    mod_codes = set(config.get("modCodes", ["m"]))
    min_mapq = int(config.get("minMapq", 0))
    primary_only = bool(config.get("primaryOnly", True))
    min_mod_prob = int(config.get("minModProbByte", 128))
    max_unmod_prob = int(config.get("maxUnmodProbByte", 127))
    min_valid_cov = int(config.get("minValidCov", 1))
    require_bgzf_eof = bool(config.get("requireBgzfEof", False))

    if require_bgzf_eof and not (len(bam_bytes) >= 28 and bam_bytes[-28:] == BGZF_EOF_BLOCK):
        raise ValueError("missing_bgzf_eof")

    raw = gzip.decompress(bam_bytes)
    if raw[:4] != b"BAM\x01":
        raise ValueError("invalid_bam_magic")

    pos = 4
    l_text = struct.unpack_from("<I", raw, pos)[0]
    pos += 4 + l_text
    n_ref = struct.unpack_from("<I", raw, pos)[0]
    pos += 4
    ref_names: list[str] = []
    for _ in range(n_ref):
        l_name = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        name = raw[pos : pos + l_name - 1].decode("utf-8")
        pos += l_name + 4
        ref_names.append(name)

    comp_base = COMP[base]
    # (ref_id, ref_pos, strand_ord, strand_char) -> [mod_count, unmod_count]
    counts: dict[tuple[int, int, str], list[int]] = {}

    while pos < len(raw):
        block_size = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        rec = raw[pos : pos + block_size]
        pos += block_size

        ref_id, rec_pos, l_rn, mapq, _bin, n_cigar, flag, l_seq, _nrid, _npos, _tlen = (
            struct.unpack_from("<iiBBHHHIiii", rec, 0)
        )
        if (flag & 0x4) != 0 or ref_id < 0 or rec_pos < 0:
            continue
        if primary_only and (flag & (0x100 | 0x200 | 0x400 | 0x800)) != 0:
            continue
        if min_mapq > 0 and (mapq == 255 or mapq < min_mapq):
            continue

        off = 32 + l_rn
        cigar_words = list(struct.unpack_from(f"<{n_cigar}I", rec, off))
        off += n_cigar * 4
        seq_bytes = (l_seq + 1) // 2
        seq_str = decode_seq(rec[off : off + seq_bytes], l_seq)
        off += seq_bytes + l_seq
        aux_tags = parse_aux_tags(rec[off:])

        # Long CIGAR CG:B,I resolution
        if (
            n_cigar == 2
            and (cigar_words[0] & 0xF) == 4
            and (cigar_words[0] >> 4) == l_seq
            and (cigar_words[1] & 0xF) == 3
        ):
            for tag, vtype, payload in aux_tags:
                if tag == b"CG" and vtype == b"BI":
                    cigar_words = list(struct.unpack(f"<{len(payload)//4}I", payload))
                    break

        tags_by_name = {tag: (vtype, payload) for tag, vtype, payload in aux_tags}
        if b"MM" in tags_by_name:
            mm_vtype, mm_raw = tags_by_name[b"MM"]
            assert mm_vtype == b"Z"
            ml_raw = tags_by_name[b"ML"][1] if b"ML" in tags_by_name else b""
        elif b"Mm" in tags_by_name:
            mm_vtype, mm_raw = tags_by_name[b"Mm"]
            assert mm_vtype == b"Z"
            ml_raw = tags_by_name[b"Ml"][1] if b"Ml" in tags_by_name else b""
        else:
            continue

        is_rev = (flag & 0x10) != 0
        orig_seq = "".join(COMP[ch] for ch in reversed(seq_str)) if is_rev else seq_str

        probs = [0] * l_seq
        called_plus = [False] * l_seq
        called_minus = [False] * l_seq
        implicit_plus = False
        implicit_minus = False

        mm_str = mm_raw.decode("ascii")
        ml_cursor = 0
        if mm_str:
            trimmed = mm_str[:-1] if mm_str.endswith(";") else mm_str
            for series in trimmed.split(";"):
                mm_base = "T" if series[0] == "U" else series[0]
                mm_strand = series[1]
                idx = 2
                if series[idx].isalpha():
                    mods: list[str] = []
                    while idx < len(series) and series[idx].isalpha():
                        mods.append(series[idx])
                        idx += 1
                else:
                    while idx < len(series) and series[idx].isdigit():
                        idx += 1
                    mods = ["<chebi>"]

                is_implicit = True
                if idx < len(series) and series[idx] in (".", "?"):
                    is_implicit = series[idx] == "."
                    idx += 1

                deltas: list[int] = []
                if idx < len(series):
                    assert series[idx] == ","
                    deltas = [int(tok) for tok in series[idx + 1 :].split(",")]

                genomic_is_plus = (mm_strand == "+") != is_rev
                if mm_base == "N":
                    targets_base = True
                else:
                    called_b = mm_base if mm_strand == "+" else COMP[mm_base]
                    targets_base = called_b == base

                matching_mods = [m in mod_codes for m in mods]
                active = targets_base and any(matching_mods)
                if active and is_implicit:
                    if genomic_is_plus:
                        implicit_plus = True
                    else:
                        implicit_minus = True

                q_orig = 0
                expected_bam_base = base if genomic_is_plus else comp_base
                for skip in deltas:
                    if mm_base == "N":
                        sel = q_orig + skip
                        if sel >= l_seq:
                            raise ValueError("delta out of range")
                        q_orig = sel + 1
                    else:
                        found = -1
                        rem = skip
                        while q_orig < l_seq:
                            if orig_seq[q_orig] == mm_base:
                                if rem == 0:
                                    found = q_orig
                                    q_orig += 1
                                    break
                                rem -= 1
                            q_orig += 1
                        if found < 0:
                            raise ValueError("delta out of range")
                        sel = found

                    if ml_cursor + len(mods) > len(ml_raw):
                        raise ValueError("ML too short")
                    if active:
                        q_bam = (l_seq - 1 - sel) if is_rev else sel
                        if mm_base != "N" or seq_str[q_bam] == expected_bam_base:
                            for m_i, wanted in enumerate(matching_mods):
                                if wanted:
                                    probs[q_bam] = min(255, probs[q_bam] + ml_raw[ml_cursor + m_i])
                            if genomic_is_plus:
                                called_plus[q_bam] = True
                            else:
                                called_minus[q_bam] = True
                    ml_cursor += len(mods)

        if ml_cursor != len(ml_raw):
            raise ValueError("ML length mismatch")

        # Project via CIGAR
        q_bam = 0
        r_pos = rec_pos
        for word in cigar_words:
            op = word & 0xF
            length = word >> 4
            if op in (0, 7, 8):  # M, =, X
                for _ in range(length):
                    if q_bam < l_seq:
                        cp = called_plus[q_bam] or (implicit_plus and seq_str[q_bam] == base)
                        cm = called_minus[q_bam] or (implicit_minus and seq_str[q_bam] == comp_base)
                        strand = "+" if cp else ("-" if cm else None)
                        if strand is not None:
                            p = probs[q_bam]
                            if p >= min_mod_prob:
                                slot = counts.setdefault((ref_id, r_pos, strand), [0, 0])
                                slot[0] += 1
                            elif p <= max_unmod_prob:
                                slot = counts.setdefault((ref_id, r_pos, strand), [0, 0])
                                slot[1] += 1
                    q_bam += 1
                    r_pos += 1
            elif op in (1, 4):  # I, S
                q_bam += length
            elif op in (2, 3):  # D, N
                r_pos += length

    lines: list[str] = []
    for (ref_id, r_pos, strand), (mc, uc) in sorted(
        counts.items(), key=lambda kv: (kv[0][0], kv[0][1], 0 if kv[0][2] == "+" else 1)
    ):
        vc = mc + uc
        if vc < min_valid_cov:
            continue
        frac = format_fraction_exact(mc, vc)
        lines.append(f"{ref_names[ref_id]}\t{r_pos}\t{r_pos + 1}\t{frac}\t{vc}\t{mc}\t{uc}\t{strand}\n")
    return "".join(lines)


def run_wasm(wasm_path: Path, bam_path: Path, config: dict[str, Any]) -> tuple[int, bytes, int]:
    script = """
    const fs = require('fs');
    const wasmBytes = fs.readFileSync(process.argv[1]);
    const inputBytes = fs.readFileSync(process.argv[2]);
    const configBytes = Buffer.from(process.argv[3], 'utf8');
    (async () => {
      const mod = await WebAssembly.compile(wasmBytes);
      const importsCount = WebAssembly.Module.imports(mod).length;
      const instance = await WebAssembly.instantiate(mod, {});
      const ex = instance.exports;
      if (ex.mw_abi_version() !== 1) throw new Error('bad abi version');
      const inPtr = ex.mw_alloc(inputBytes.length);
      const cfgPtr = ex.mw_alloc(configBytes.length);
      if (inputBytes.length > 0) new Uint8Array(ex.memory.buffer, inPtr, inputBytes.length).set(inputBytes);
      if (configBytes.length > 0) new Uint8Array(ex.memory.buffer, cfgPtr, configBytes.length).set(configBytes);
      const status = ex.mw_execute(inPtr, inputBytes.length, cfgPtr, configBytes.length);
      const outLen = ex.mw_output_len();
      const outBytes = outLen > 0
        ? Buffer.from(new Uint8Array(ex.memory.buffer, ex.mw_output_ptr(), outLen))
        : Buffer.alloc(0);
      if (cfgPtr) ex.mw_dealloc(cfgPtr, configBytes.length);
      if (inPtr) ex.mw_dealloc(inPtr, inputBytes.length);
      process.stdout.write(JSON.stringify({
        status,
        importsCount,
        outputB64: outBytes.toString('base64'),
      }));
    })().catch((e) => { console.error(e); process.exit(1); });
    """
    proc = subprocess.run(
        ["node", "-e", script, str(wasm_path), str(bam_path), json.dumps(config)],
        check=True,
        capture_output=True,
        text=True,
    )
    import base64
    payload = json.loads(proc.stdout)
    return payload["status"], base64.b64decode(payload["outputB64"]), payload["importsCount"]


def build_standalone_args(config: dict[str, Any], bam_path: Path) -> list[str]:
    args = [str(STANDALONE_BIN)]
    if "base" in config:
        args += ["--base", str(config["base"])]
    if "modCodes" in config:
        args += ["--mod-codes", ",".join(config["modCodes"])]
    if "minMapq" in config:
        args += ["--min-mapq", str(config["minMapq"])]
    if config.get("primaryOnly") is False:
        args.append("--include-non-primary")
    if "minModProbByte" in config:
        args += ["--min-mod-prob-byte", str(config["minModProbByte"])]
    if "maxUnmodProbByte" in config:
        args += ["--max-unmod-prob-byte", str(config["maxUnmodProbByte"])]
    if "minValidCov" in config:
        args += ["--min-valid-cov", str(config["minValidCov"])]
    if config.get("requireBgzfEof") is True:
        args.append("--require-bgzf-eof")
    args.append(str(bam_path))
    return args


def main() -> int:
    for p in (MOONWATER_BIN, STANDALONE_BIN, WASM_PATH):
        if not p.is_file():
            print(f"ERROR: missing built artifact {p}", file=sys.stderr)
            return 1

    sample_bam = FIXTURES / "sample-mods.bam"
    sample_bytes = sample_bam.read_bytes()

    cases: list[tuple[str, Path, dict[str, Any], Path | None]] = [
        ("sample-5mc-default", sample_bam, {}, FIXTURES / "expected-5mc.bed"),
        ("sample-5mc-5hmc", sample_bam, {"modCodes": ["m", "h"]}, FIXTURES / "expected-5mc-5hmc.bed"),
        (
            "sample-high-conf",
            sample_bam,
            {"minModProbByte": 192, "maxUnmodProbByte": 63},
            FIXTURES / "expected-high-conf.bed",
        ),
        ("sample-min-mapq-20", sample_bam, {"minMapq": 20}, None),
        ("sample-primary-false", sample_bam, {"primaryOnly": False}, None),
        ("sample-min-cov-2", sample_bam, {"minValidCov": 2}, None),
        ("no-mods", FIXTURES / "no-mods.bam", {}, None),
    ]

    for label, bam_path, cfg, golden_path in cases:
        oracle_out = oracle_bam_mod_pileup(bam_path.read_bytes(), cfg)
        if golden_path is not None:
            golden_out = golden_path.read_text(encoding="utf-8")
            assert oracle_out == golden_out, f"{label}: oracle != golden\n{oracle_out}\nvs\n{golden_out}"

        # Standalone CLI
        sa = subprocess.run(build_standalone_args(cfg, bam_path), check=True, capture_output=True)
        assert sa.stdout.decode("utf-8") == oracle_out, f"{label}: standalone CLI != oracle"

        # Unified CLI
        mw = subprocess.run(
            [
                str(MOONWATER_BIN),
                "run",
                "moonwater.bam-mod-pileup",
                "--config",
                json.dumps(cfg),
                "--input",
                str(bam_path),
            ],
            check=True,
            capture_output=True,
        )
        assert mw.stdout.decode("utf-8") == oracle_out, f"{label}: moonwater run != oracle"

        # WASM moonwater-abi-v1
        status, wasm_out, imports_count = run_wasm(WASM_PATH, bam_path, cfg)
        assert imports_count == 0, f"WASM module has {imports_count} host imports (expected 0)"
        assert status == 0, f"{label}: WASM returned status {status}"
        assert wasm_out.decode("utf-8") == oracle_out, f"{label}: WASM != oracle"
        print(f"PASS {label}: {len(oracle_out.splitlines())} sites (oracle == cli == moonwater == wasm)")

    # Fail-closed error cases
    for label, path, expected_kind in [
        ("bad-mm", FIXTURES / "bad-mm.bam", "invalid_mod_tag"),
        ("not-a-bam", FIXTURES / "not-a-bam.sam", "invalid_bam_magic"),
    ]:
        mw = subprocess.run(
            [
                str(MOONWATER_BIN),
                "run",
                "moonwater.bam-mod-pileup",
                "--config",
                "{}",
                "--input",
                str(path),
            ],
            capture_output=True,
            text=True,
        )
        assert mw.returncode == 2, f"{label}: expected exit 2, got {mw.returncode}"
        err = json.loads(mw.stderr)
        assert err["kind"] == expected_kind, f"{label}: expected {expected_kind}, got {err}"
        assert "PATIENT_SECRET_QNAME_001" not in mw.stderr
        assert "CGATCGAT" not in mw.stderr

        sa = subprocess.run([str(STANDALONE_BIN), str(path)], capture_output=True, text=True)
        assert sa.returncode == 2, f"{label}: standalone expected exit 2, got {sa.returncode}"
        assert "PATIENT_SECRET_QNAME_001" not in sa.stderr

        status, wasm_err, _ = run_wasm(WASM_PATH, path, {})
        assert status == 2, f"{label}: WASM expected status 2, got {status}"
        assert expected_kind in wasm_err.decode("utf-8")
        print(f"PASS error {label}: exit/status=2 kind={expected_kind} (PHI-safe)")

    # Decompression bomb limit (--max-decompressed-bytes)
    bomb_mw = subprocess.run(
        [
            str(MOONWATER_BIN),
            "run",
            "moonwater.bam-mod-pileup",
            "--config",
            "{}",
            "--max-decompressed-bytes",
            "32",
            "--input",
            str(sample_bam),
        ],
        capture_output=True,
        text=True,
    )
    assert bomb_mw.returncode == 4, f"bomb limit expected exit 4, got {bomb_mw.returncode}"
    assert json.loads(bomb_mw.stderr)["kind"] == "decompressed_too_large"

    bomb_sa = subprocess.run(
        [str(STANDALONE_BIN), "--max-decompressed-bytes", "32", str(sample_bam)],
        capture_output=True,
        text=True,
    )
    assert bomb_sa.returncode == 4, f"standalone bomb limit expected exit 4, got {bomb_sa.returncode}"
    print("PASS bomb limit: --max-decompressed-bytes=32 -> exit 4 (decompressed_too_large)")

    assert len(sample_bytes) > 0
    print("ALL bam-mod-pileup reference oracle checks PASSED.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
