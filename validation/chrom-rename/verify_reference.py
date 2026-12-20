#!/usr/bin/env python3
"""Independent pure-Python reference oracle for `moonwater.chrom-rename` v0.1.0.

Independently implements the complete `specs/tools/chrom-rename-v1.md` contract
in pure Python stdlib and verifies byte-for-byte parity across:
  1. Standalone `moonwater-chrom-rename` CLI
  2. Unified `moonwater run moonwater.chrom-rename` CLI
  3. Unified `moonwater chrom-rename` subcommand (including `--decompress gzip`)
  4. Release WASM module (`moonwater-abi-v2`, asserting 0 host imports) via Node.js

Covers all 4 formats (`bed`, `vcf`, `gff`, `chrom_sizes`), all 3 `unmappedPolicy`
modes (`reject`, `keep`, `drop`), CRLF normalization, VCF `##contig=<...,ID=OLD,...>`,
GFF `##sequence-region` and `##FASTA` cutoff, `.fa.fai` preservation, randomized
stress datasets, and fail-closed error cases (verifying exit codes & 0 stdout bytes).
"""

from __future__ import annotations

import gzip
import json
import random
import subprocess
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURES_DIR = REPO_ROOT / "crates" / "chrom-rename" / "fixtures"

COMPRESSED_SIGS = (
    b"\x1f\x8b",  # gzip / BGZF
    b"BZh",  # bzip2
    b"\x28\xb5\x2f\xfd",  # zstd
    b"\xfd\x37\x7a\x58\x5a\x00",  # xz
)

VCF_FIXED_COLS = [b"#CHROM", b"POS", b"ID", b"REF", b"ALT", b"QUAL", b"FILTER", b"INFO"]


class OracleError(Exception):
    def __init__(self, exit_code: int, kind: str, message: str) -> None:
        super().__init__(message)
        self.exit_code = exit_code
        self.kind = kind


def is_valid_chrom(raw: bytes) -> bool:
    return len(raw) > 0 and all(0x21 <= b <= 0x7E for b in raw)


def parse_u64_strict(raw: bytes) -> int | None:
    if not raw or not all(48 <= b <= 57 for b in raw):
        return None
    val = int(raw.decode("ascii"))
    return val if val <= (1 << 64) - 1 else None


def split_physical_lines(data: bytes) -> list[bytes]:
    if not data:
        return []
    lines: list[bytes] = []
    start = 0
    n = len(data)
    while start < n:
        nl = data.find(b"\n", start)
        if nl == -1:
            chunk = data[start:]
            start = n
        else:
            chunk = data[start:nl]
            start = nl + 1
        if chunk.endswith(b"\r"):
            chunk = chunk[:-1]
        lines.append(chunk)
    return lines


def check_not_compressed(data: bytes, port: str) -> None:
    if any(data.startswith(sig) for sig in COMPRESSED_SIGS):
        raise OracleError(2, "compressed_input", f"{port} is compressed")


def parse_aliases_oracle(data: bytes) -> dict[bytes, bytes]:
    check_not_compressed(data, "aliases")
    mapping: dict[bytes, bytes] = {}
    for line_no, line in enumerate(split_physical_lines(data), start=1):
        if b"\x00" in line:
            raise OracleError(2, "binary_input", f"NUL byte in aliases line {line_no}")
        if not line or line.startswith(b"#"):
            continue
        cols = line.split(b"\t")
        if len(cols) != 2:
            raise OracleError(2, "invalid_alias_columns", f"line {line_no} has {len(cols)} cols")
        old_name, new_name = cols
        if not is_valid_chrom(old_name) or not is_valid_chrom(new_name):
            raise OracleError(2, "invalid_alias_name", f"invalid alias name on line {line_no}")
        if old_name in mapping:
            raise OracleError(2, "duplicate_alias_key", f"duplicate alias key on line {line_no}")
        mapping[old_name] = new_name
    return mapping


def rewrite_vcf_contig_oracle(
    line: bytes, aliases: dict[bytes, bytes], policy: str
) -> bytes | None:
    if not (line.startswith(b"##contig=<") and line.endswith(b">")):
        return line
    base = len(b"##contig=<")
    inner = line[base:-1]
    seg_start = 0
    in_quotes = False
    escaped = False
    for i in range(len(inner) + 1):
        at_end = i == len(inner)
        if at_end:
            is_sep = True
        else:
            b = inner[i]
            if in_quotes:
                if escaped:
                    escaped = False
                elif b == ord("\\"):
                    escaped = True
                elif b == ord('"'):
                    in_quotes = False
                is_sep = False
            elif b == ord('"'):
                in_quotes = True
                is_sep = False
            else:
                is_sep = b == ord(",")
        if is_sep:
            seg = inner[seg_start:i]
            eq = seg.find(b"=")
            if eq != -1 and seg[:eq] == b"ID":
                val_start = base + seg_start + eq + 1
                val_end = base + i
                if val_start < val_end:
                    old_id = line[val_start:val_end]
                    if old_id in aliases:
                        return line[:val_start] + aliases[old_id] + line[val_end:]
                    if policy == "drop":
                        return None
                    return line
                return line
            seg_start = i + 1
    return line


def rewrite_gff_directive_oracle(
    line: bytes, aliases: dict[bytes, bytes], policy: str
) -> bytes | None:
    prefix = b"##sequence-region"
    if line.startswith(prefix) and len(line) > len(prefix) and line[len(prefix)] in (32, 9):
        pos = len(prefix)
        while pos < len(line) and line[pos] in (32, 9):
            pos += 1
        tok_start = pos
        while pos < len(line) and line[pos] not in (32, 9):
            pos += 1
        tok_end = pos
        if tok_start < tok_end:
            old_id = line[tok_start:tok_end]
            if old_id in aliases:
                return line[:tok_start] + aliases[old_id] + line[tok_end:]
            if policy == "drop":
                return None
            return line
    return line


def oracle_rename(
    input_bytes: bytes,
    aliases_bytes: bytes,
    fmt: str,
    policy: str = "reject",
) -> bytes:
    if fmt not in ("bed", "vcf", "gff", "chrom_sizes"):
        raise OracleError(3, "invalid_config", f"bad format {fmt}")
    if policy not in ("reject", "keep", "drop"):
        raise OracleError(3, "invalid_config", f"bad policy {policy}")

    aliases = parse_aliases_oracle(aliases_bytes)
    check_not_compressed(input_bytes, "input")
    lines = split_physical_lines(input_bytes)
    out: list[bytes] = []

    if fmt == "bed":
        for line in lines:
            if (
                not line
                or line.startswith(b"#")
                or line == b"track"
                or line.startswith(b"track ")
                or line.startswith(b"track\t")
                or line == b"browser"
                or line.startswith(b"browser ")
                or line.startswith(b"browser\t")
            ):
                out.append(line + b"\n")
                continue
            cols = line.split(b"\t")
            if len(cols) < 3:
                raise OracleError(2, "too_few_fields", "BED < 3 cols")
            chrom = cols[0]
            if not is_valid_chrom(chrom):
                raise OracleError(2, "invalid_chrom", "bad BED chrom")
            start = parse_u64_strict(cols[1])
            end = parse_u64_strict(cols[2])
            if start is None or end is None or start >= end:
                raise OracleError(2, "empty_or_inverted_interval", "bad BED interval")
            if chrom in aliases:
                out.append(aliases[chrom] + line[len(chrom) :] + b"\n")
            elif policy == "reject":
                raise OracleError(2, "unmapped_chrom", f"unmapped {chrom!r}")
            elif policy == "keep":
                out.append(line + b"\n")

    elif fmt == "vcf":
        idx = 0
        while idx < len(lines) and not lines[idx]:
            idx += 1
        if idx >= len(lines):
            raise OracleError(2, "missing_fileformat", "empty VCF")
        ff_line = lines[idx]
        if not ff_line.startswith(b"##fileformat=VCFv"):
            raise OracleError(2, "missing_fileformat", "missing fileformat")
        ff_val = ff_line[len(b"##fileformat=") :]
        if len(ff_val) <= len(b"VCFv") or not is_valid_chrom(ff_val):
            raise OracleError(2, "missing_fileformat", "bad fileformat")
        out.append(ff_line + b"\n")
        idx += 1

        header_cols: int | None = None
        while idx < len(lines):
            line = lines[idx]
            idx += 1
            if not line:
                raise OracleError(2, "empty_line", "empty line in VCF header")
            if line.startswith(b"##"):
                rewritten = rewrite_vcf_contig_oracle(line, aliases, policy)
                if rewritten is not None:
                    out.append(rewritten + b"\n")
            elif line.startswith(b"#"):
                cols = line.split(b"\t")
                if len(cols) < 8 or cols[:8] != VCF_FIXED_COLS:
                    raise OracleError(2, "invalid_header", "bad #CHROM header")
                if len(cols) > 8:
                    if cols[8] != b"FORMAT":
                        raise OracleError(2, "invalid_header", "col 9 != FORMAT")
                    for sample in cols[9:]:
                        if not sample:
                            raise OracleError(2, "invalid_header", "empty sample")
                        s = sample.decode("utf-8")
                        if any(ord(ch) < 32 or ord(ch) == 127 for ch in s):
                            raise OracleError(2, "invalid_header", "ctrl sample")
                header_cols = len(cols)
                out.append(line + b"\n")
                break
            else:
                raise OracleError(2, "missing_header", "data before #CHROM")

        if header_cols is None:
            raise OracleError(2, "missing_header", "missing #CHROM")

        while idx < len(lines):
            line = lines[idx]
            idx += 1
            if not line:
                raise OracleError(2, "empty_line", "empty line in VCF body")
            if line.startswith(b"#"):
                raise OracleError(2, "invalid_header", "header in VCF body")
            cols = line.split(b"\t")
            if len(cols) < 8 or len(cols) != header_cols:
                raise OracleError(2, "column_count_mismatch", "VCF col mismatch")
            chrom, pos_raw, ref_col, alt_col = cols[0], cols[1], cols[3], cols[4]
            pos = parse_u64_strict(pos_raw)
            if (
                not is_valid_chrom(chrom)
                or pos is None
                or pos == 0
                or not is_valid_chrom(ref_col)
                or not is_valid_chrom(alt_col)
            ):
                raise OracleError(2, "malformed_vcf", "invalid VCF row")
            if chrom in aliases:
                out.append(aliases[chrom] + line[len(chrom) :] + b"\n")
            elif policy == "reject":
                raise OracleError(2, "unmapped_chrom", f"unmapped {chrom!r}")
            elif policy == "keep":
                out.append(line + b"\n")

    elif fmt == "gff":
        for line in lines:
            if not line:
                out.append(b"\n")
                continue
            if line == b"##FASTA":
                break
            if line.startswith(b"#"):
                rewritten = rewrite_gff_directive_oracle(line, aliases, policy)
                if rewritten is not None:
                    out.append(rewritten + b"\n")
                continue
            cols = line.split(b"\t")
            if len(cols) != 9:
                raise OracleError(2, "invalid_gff_cols", f"expected 9 cols, got {len(cols)}")
            seqid = cols[0]
            if not is_valid_chrom(seqid):
                raise OracleError(2, "invalid_seqid", "bad GFF seqid")
            if any(len(cols[c]) == 0 for c in (1, 2, 5, 6, 7, 8)):
                raise OracleError(2, "invalid_gff_field", "empty GFF col")
            start = parse_u64_strict(cols[3])
            end = parse_u64_strict(cols[4])
            if start is None or end is None or start == 0 or start > end:
                raise OracleError(2, "invalid_interval", "bad GFF coords")
            if seqid in aliases:
                out.append(aliases[seqid] + line[len(seqid) :] + b"\n")
            elif policy == "reject":
                raise OracleError(2, "unmapped_chrom", f"unmapped {seqid!r}")
            elif policy == "keep":
                out.append(line + b"\n")

    elif fmt == "chrom_sizes":
        seen_out: set[bytes] = set()
        for line in lines:
            if not line or line.startswith(b"#"):
                continue
            cols = line.split(b"\t")
            if len(cols) < 2:
                raise OracleError(2, "too_few_fields", "chrom_sizes < 2 cols")
            chrom = cols[0]
            size = parse_u64_strict(cols[1])
            if not is_valid_chrom(chrom) or size is None or size == 0:
                raise OracleError(2, "invalid_chrom_sizes", "bad chrom_sizes row")
            if chrom in aliases:
                target = aliases[chrom]
            elif policy == "reject":
                raise OracleError(2, "unmapped_chrom", f"unmapped {chrom!r}")
            elif policy == "keep":
                target = chrom
            else:
                continue
            if target in seen_out:
                raise OracleError(2, "duplicate_output_chrom", f"dup output {target!r}")
            seen_out.add(target)
            out.append(target + line[len(chrom) :] + b"\n")

    return b"".join(out)


NODE_WASM_RUNNER = r"""
const fs = require('node:fs');
const wasmPath = process.argv[2];
const inputPath = process.argv[3];
const aliasesPath = process.argv[4];
const configJson = process.argv[5];

function encodeAbiV2(entries) {
  const encoded = entries.map(([name, buf]) => ({
    nameBytes: Buffer.from(name, 'utf8'),
    dataBytes: buf,
  }));
  encoded.sort((a, b) => Buffer.compare(a.nameBytes, b.nameBytes));
  let total = 4;
  for (const e of encoded) total += 4 + e.nameBytes.length + 4 + e.dataBytes.length;
  const out = Buffer.allocUnsafe(total);
  let off = 0;
  out.writeUInt32LE(encoded.length, off);
  off += 4;
  for (const e of encoded) {
    out.writeUInt32LE(e.nameBytes.length, off);
    off += 4;
    e.nameBytes.copy(out, off);
    off += e.nameBytes.length;
    out.writeUInt32LE(e.dataBytes.length, off);
    off += 4;
    e.dataBytes.copy(out, off);
    off += e.dataBytes.length;
  }
  return out;
}

(async () => {
  const wasmBytes = fs.readFileSync(wasmPath);
  const mod = new WebAssembly.Module(wasmBytes);
  const imports = WebAssembly.Module.imports(mod);
  if (imports.length !== 0) {
    console.error(`Expected 0 WASM host imports, found ${imports.length}`);
    process.exit(99);
  }
  const instance = await WebAssembly.instantiate(mod, {});
  const ex = instance.exports;
  if (ex.mw_abi_version() !== 2) {
    console.error(`Expected mw_abi_version() === 2, got ${ex.mw_abi_version()}`);
    process.exit(98);
  }
  const env = encodeAbiV2([
    ['input', fs.readFileSync(inputPath)],
    ['aliases', fs.readFileSync(aliasesPath)],
  ]);
  const cfg = Buffer.from(configJson, 'utf8');
  const envPtr = ex.mw_alloc(env.length);
  const cfgPtr = ex.mw_alloc(cfg.length);
  if (env.length > 0) new Uint8Array(ex.memory.buffer, envPtr, env.length).set(env);
  if (cfg.length > 0) new Uint8Array(ex.memory.buffer, cfgPtr, cfg.length).set(cfg);
  const status = ex.mw_execute(envPtr, env.length, cfgPtr, cfg.length);
  const outLen = ex.mw_output_len();
  const output = outLen > 0
    ? Buffer.from(new Uint8Array(ex.memory.buffer, ex.mw_output_ptr(), outLen))
    : Buffer.alloc(0);
  if (cfg.length > 0) ex.mw_dealloc(cfgPtr, cfg.length);
  if (env.length > 0) ex.mw_dealloc(envPtr, env.length);
  if (status === 0) {
    process.stdout.write(output);
  } else {
    process.stderr.write(output);
  }
  process.exit(status);
})();
"""


def run_all_surfaces(
    standalone_bin: Path,
    moonwater_bin: Path,
    wasm_path: Path,
    node_script: Path,
    input_bytes: bytes,
    aliases_bytes: bytes,
    fmt: str,
    policy: str,
    tmp: Path,
    label: str,
    expected_status: int = 0,
    expected_bytes: bytes | None = None,
) -> None:
    in_path = tmp / f"{label}.input"
    al_path = tmp / f"{label}.aliases"
    in_path.write_bytes(input_bytes)
    al_path.write_bytes(aliases_bytes)
    cfg_json = json.dumps({"format": fmt, "unmappedPolicy": policy}, separators=(",", ":"))

    # 1. Standalone CLI
    r_standalone = subprocess.run(
        [
            str(standalone_bin),
            "--format",
            fmt,
            "--unmapped-policy",
            policy,
            "--input",
            str(in_path),
            "--aliases",
            str(al_path),
        ],
        capture_output=True,
        check=False,
    )
    # 2. Unified `moonwater run`
    r_run = subprocess.run(
        [
            str(moonwater_bin),
            "run",
            "moonwater.chrom-rename",
            "--config",
            cfg_json,
            "--input-port",
            f"input={in_path}",
            "--input-port",
            f"aliases={al_path}",
        ],
        capture_output=True,
        check=False,
    )
    # 3. Unified `moonwater chrom-rename` subcommand
    r_sub = subprocess.run(
        [
            str(moonwater_bin),
            "chrom-rename",
            "--format",
            fmt,
            "--unmapped-policy",
            policy,
            "--input",
            str(in_path),
            "--aliases",
            str(al_path),
        ],
        capture_output=True,
        check=False,
    )
    # 4. WASM moonwater-abi-v2 via Node (0 host imports)
    r_wasm = subprocess.run(
        ["node", str(node_script), str(wasm_path), str(in_path), str(al_path), cfg_json],
        capture_output=True,
        check=False,
    )

    for surface, proc in (
        ("standalone", r_standalone),
        ("moonwater-run", r_run),
        ("moonwater-subcommand", r_sub),
        ("wasm-abi-v2", r_wasm),
    ):
        assert proc.returncode == expected_status, (
            f"[{label}] {surface} expected exit {expected_status}, got {proc.returncode}; "
            f"stderr={proc.stderr!r}"
        )
        if expected_status == 0:
            assert expected_bytes is not None
            assert proc.stdout == expected_bytes, (
                f"[{label}] {surface} output mismatch!\n"
                f"expected={expected_bytes!r}\nactual  ={proc.stdout!r}"
            )
        else:
            assert proc.stdout == b"", (
                f"[{label}] {surface} leaked {len(proc.stdout)} stdout bytes on error!"
            )


def generate_random_cases(seed: int) -> list[tuple[str, str, str, bytes, bytes]]:
    rng = random.Random(seed)
    alias_pairs = [
        (b"1", b"chr1"),
        (b"2", b"chr2"),
        (b"NC_060925.1", b"chr1"),
        (b"MT", b"chrM"),
        (b"X", b"chrX"),
    ]
    aliases_bytes = b"# randomized aliases\n\n" + b"\n".join(
        old + b"\t" + new for old, new in alias_pairs
    ) + b"\n"
    mapped_chroms = [b"1", b"2", b"MT", b"X"]
    all_chroms = mapped_chroms + [b"GL000192.1", b"KI270442.1"]

    cases: list[tuple[str, str, str, bytes, bytes]] = []

    # BED stress (keep & drop with unmapped, reject with mapped)
    for policy in ("reject", "keep", "drop"):
        pool = mapped_chroms if policy == "reject" else all_chroms
        bed_lines = [b"# random bed", b'track name="rand"', b""]
        for idx in range(40):
            c = rng.choice(pool)
            s = rng.randint(0, 10000)
            e = s + rng.randint(1, 500)
            bed_lines.append(f"{c.decode()}\t{s}\t{e}\tfeat_{idx}\t{idx % 100}\t+".encode())
        sep = b"\r\n" if policy == "keep" else b"\n"
        cases.append((f"rand-bed-{policy}", "bed", policy, sep.join(bed_lines) + sep, aliases_bytes))

    # VCF stress (with unused decoy header contig)
    for policy in ("reject", "keep", "drop"):
        pool = mapped_chroms if policy == "reject" else all_chroms
        vcf_lines = [
            b"##fileformat=VCFv4.2",
            b'##contig=<ID=1,length=100000,Description="a,ID=fake">',
            b"##contig=<assembly=GRCh38,ID=MT,length=16569>",
            b"##contig=<ID=GL000192.1,length=5000>",
            b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1",
        ]
        for idx in range(30):
            c = rng.choice(pool)
            pos = rng.randint(1, 50000)
            vcf_lines.append(f"{c.decode()}\t{pos}\trs{idx}\tA\tG\t50\tPASS\tDP={idx+1}\tGT\t0/1".encode())
        cases.append((f"rand-vcf-{policy}", "vcf", policy, b"\n".join(vcf_lines) + b"\n", aliases_bytes))

    # GFF3 stress (with ##sequence-region and ##FASTA cutoff)
    for policy in ("reject", "keep", "drop"):
        pool = mapped_chroms if policy == "reject" else all_chroms
        gff_lines = [
            b"##gff-version 3",
            b"##sequence-region 1 1 100000",
            b"##sequence-region GL000192.1 1 5000",
            b"##sequence-region\tMT\t1\t16569",
        ]
        for idx in range(30):
            c = rng.choice(pool)
            s = rng.randint(1, 50000)
            e = s + rng.randint(0, 400)
            gff_lines.append(f"{c.decode()}\tsrc\texon\t{s}\t{e}\t.\t+\t.\tID=e{idx}".encode())
        gff_lines.extend([b"##FASTA", b">1", b"ACGTACGT"])
        cases.append((f"rand-gff-{policy}", "gff", policy, b"\n".join(gff_lines) + b"\n", aliases_bytes))

    # chrom_sizes stress (unique targets)
    for policy in ("reject", "keep", "drop"):
        pool = mapped_chroms if policy == "reject" else all_chroms
        cs_lines = [b"# genome sizes", b""]
        for idx, c in enumerate(pool):
            cs_lines.append(f"{c.decode()}\t{(idx + 1) * 1000}\t{idx * 100}\t60\t61".encode())
        cases.append((f"rand-sizes-{policy}", "chrom_sizes", policy, b"\n".join(cs_lines) + b"\n", aliases_bytes))

    return cases


def main() -> int:
    # Ensure binaries and release WASM exist.
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "-p",
            "moonwater-chrom-rename",
            "-p",
            "moonwater-cli",
        ],
        cwd=REPO_ROOT,
        check=True,
    )
    wasm_path = (
        REPO_ROOT
        / "target"
        / "wasm32-unknown-unknown"
        / "release"
        / "moonwater_chrom_rename_wasm.wasm"
    )
    if not wasm_path.is_file():
        subprocess.run(
            [
                "cargo",
                "build",
                "--locked",
                "--release",
                "--config",
                'profile.release.opt-level="z"',
                "--target",
                "wasm32-unknown-unknown",
                "-p",
                "moonwater-chrom-rename-wasm",
            ],
            cwd=REPO_ROOT,
            check=True,
        )

    standalone_bin = REPO_ROOT / "target" / "debug" / "moonwater-chrom-rename"
    moonwater_bin = REPO_ROOT / "target" / "debug" / "moonwater"
    wasm_path = (
        REPO_ROOT
        / "target"
        / "wasm32-unknown-unknown"
        / "release"
        / "moonwater_chrom_rename_wasm.wasm"
    )
    assert standalone_bin.is_file(), f"missing {standalone_bin}"
    assert moonwater_bin.is_file(), f"missing {moonwater_bin}"
    assert wasm_path.is_file(), f"missing {wasm_path}"

    aliases = (FIXTURES_DIR / "aliases.tsv").read_bytes()
    checked_cases = 0

    with tempfile.TemporaryDirectory(prefix="mw-chrom-rename-verify-") as tmpdir:
        tmp = Path(tmpdir)
        node_script = tmp / "run_wasm_v2.cjs"
        node_script.write_text(NODE_WASM_RUNNER, encoding="utf-8")

        # 1. Canonical repository fixtures (must match BOTH oracle AND committed golden files)
        fixture_cases = [
            ("fx-bed-reject", "bed", "reject", "sample-mapped.bed", "expected-bed-reject.bed"),
            ("fx-bed-keep", "bed", "keep", "sample-unmapped.bed", "expected-bed-keep.bed"),
            ("fx-bed-drop", "bed", "drop", "sample-unmapped.bed", "expected-bed-drop.bed"),
            ("fx-vcf-reject", "vcf", "reject", "sample.vcf", "expected-vcf-reject.vcf"),
            ("fx-vcf-keep", "vcf", "keep", "sample.vcf", "expected-vcf-reject.vcf"),
            ("fx-vcf-drop", "vcf", "drop", "sample.vcf", "expected-vcf-drop.vcf"),
            ("fx-gff-keep", "gff", "keep", "sample.gff3", "expected-gff-keep.gff3"),
            ("fx-gff-drop", "gff", "drop", "sample.gff3", "expected-gff-drop.gff3"),
            ("fx-fai-reject", "chrom_sizes", "reject", "sample.fa.fai", "expected-chrom-sizes.fa.fai"),
        ]
        for label, fmt, policy, in_name, exp_name in fixture_cases:
            in_bytes = (FIXTURES_DIR / in_name).read_bytes()
            golden = (FIXTURES_DIR / exp_name).read_bytes()
            oracle_out = oracle_rename(in_bytes, aliases, fmt, policy)
            assert oracle_out == golden, f"oracle vs golden mismatch on {label}"
            run_all_surfaces(
                standalone_bin,
                moonwater_bin,
                wasm_path,
                node_script,
                in_bytes,
                aliases,
                fmt,
                policy,
                tmp,
                label,
                expected_status=0,
                expected_bytes=oracle_out,
            )
            checked_cases += 1

        # 2. Seeded randomized stress tests across all 4 formats x 3 policies
        for label, fmt, policy, in_bytes, al_bytes in generate_random_cases(seed=20261211):
            oracle_out = oracle_rename(in_bytes, al_bytes, fmt, policy)
            run_all_surfaces(
                standalone_bin,
                moonwater_bin,
                wasm_path,
                node_script,
                in_bytes,
                al_bytes,
                fmt,
                policy,
                tmp,
                label,
                expected_status=0,
                expected_bytes=oracle_out,
            )
            checked_cases += 1

        # 3. Fail-closed error cases (exit code 2, strictly 0 stdout bytes on all 4 surfaces)
        gz_bytes = gzip.compress(b"1\t10\t20\n")
        error_cases = [
            ("err-bed-unmapped", "bed", "reject", (FIXTURES_DIR / "sample-unmapped.bed").read_bytes(), aliases),
            ("err-gff-unmapped", "gff", "reject", (FIXTURES_DIR / "sample.gff3").read_bytes(), aliases),
            ("err-dup-alias", "bed", "reject", b"1\t0\t10\n", (FIXTURES_DIR / "aliases-duplicate.tsv").read_bytes()),
            ("err-alias-cols", "bed", "reject", b"1\t0\t10\n", b"1 chr1\n"),
            ("err-alias-ws", "bed", "reject", b"1\t0\t10\n", b"1\tchr 1\n"),
            ("err-sizes-dup-out", "chrom_sizes", "reject", (FIXTURES_DIR / "chrom-sizes-collision.tsv").read_bytes(), aliases),
            ("err-sizes-keep-collision", "chrom_sizes", "keep", b"1\t1000\nchr1\t1000\n", aliases),
            ("err-bed-malformed", "bed", "reject", (FIXTURES_DIR / "malformed.bed").read_bytes(), aliases),
            ("err-vcf-no-header", "vcf", "reject", b"1\t10\t.\tA\tG\t50\tPASS\t.\n", aliases),
            ("err-gff-zero-start", "gff", "reject", b"1\ts\texon\t0\t10\t.\t+\t.\tID=1\n", aliases),
            ("err-gzip-input", "bed", "reject", gz_bytes, aliases),
            ("err-gzip-aliases", "bed", "reject", b"1\t0\t10\n", gz_bytes),
        ]
        for label, fmt, policy, in_bytes, al_bytes in error_cases:
            try:
                oracle_rename(in_bytes, al_bytes, fmt, policy)
            except OracleError as exc:
                assert exc.exit_code == 2
            else:
                raise AssertionError(f"oracle unexpectedly accepted {label}")
            run_all_surfaces(
                standalone_bin,
                moonwater_bin,
                wasm_path,
                node_script,
                in_bytes,
                al_bytes,
                fmt,
                policy,
                tmp,
                label,
                expected_status=2,
            )
            checked_cases += 1

        # 4. Verify `moonwater chrom-rename --decompress gzip` on gzipped BED
        gz_bed_path = tmp / "mapped.bed.gz"
        gz_bed_path.write_bytes(gzip.compress((FIXTURES_DIR / "sample-mapped.bed").read_bytes()))
        al_path = tmp / "aliases.tsv"
        al_path.write_bytes(aliases)
        proc_gz = subprocess.run(
            [
                str(moonwater_bin),
                "chrom-rename",
                "--format",
                "bed",
                "--aliases",
                str(al_path),
                "--input",
                str(gz_bed_path),
                "--decompress",
                "gzip",
            ],
            capture_output=True,
            check=False,
        )
        assert proc_gz.returncode == 0, proc_gz.stderr
        assert proc_gz.stdout == (FIXTURES_DIR / "expected-bed-reject.bed").read_bytes()
        checked_cases += 1

    wasm_size = wasm_path.stat().st_size
    print(
        f"PASS moonwater.chrom-rename reference verification: {checked_cases} cases verified "
        f"byte-for-byte across standalone CLI, `moonwater run`, `moonwater chrom-rename`, "
        f"and WASM moonwater-abi-v2 ({wasm_size} bytes, 0 host imports)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
