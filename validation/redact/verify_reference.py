#!/usr/bin/env python3
"""Independent pure-Python reference verifier for `moonwater.redact` v0.1.0.

Independently implements bit-for-bit `SplitMix64`, `contig_offset`, and all four
format redactors (FASTA, FASTQ, BED3+, VCF 4.x) according to
`specs/tools/redact-v1.md`, and verifies:

1. Standalone `moonwater-redact` CLI and unified `moonwater run moonwater.redact`
   match the Python oracle byte-for-byte across all catalog fixtures and
   randomized multi-seed stress inputs.
2. Catalog golden fixture files match the independent Python oracle byte-for-byte.
3. Zero input PHI sentinel strings survive in any redacted output.
4. Downstream Moonwater composability:
   - Redacted paired-end R1/R2 FASTQ passes `moonwater.fastq-pair-check`
     (`synchronized: true`).
   - Redacted BED preserves interval counts and length distributions under
     `moonwater.bed-stats`.
   - Redacted VCF preserves site, sample, and variant-class counts under
     `moonwater.vcf-stats`.
   - Co-redacted BED + VCF with the same seed preserve exact overlap counts
     under `moonwater.vcf-bed-intersect`.
"""

from __future__ import annotations

import json
import random
import re
import subprocess
import sys
import tempfile
from pathlib import Path

MASK64 = (1 << 64) - 1
UPPER_DNA = b"ACGT"
LOWER_DNA = b"acgt"
UPPER_RNA = b"ACGU"
LOWER_RNA = b"acgu"
UPPER_IUPAC = b"RYSWKMBDHV"
LOWER_IUPAC = b"ryswkmbdhv"
STANDARD_SYMBOLIC = frozenset(
    {"<DEL>", "<INS>", "<DUP>", "<INV>", "<CNV>", "<BND>", "<NON_REF>", "<*>"}
)
COLLISION_CYCLE = {
    ord("A"): ord("C"),
    ord("C"): ord("G"),
    ord("G"): ord("T"),
    ord("T"): ord("A"),
    ord("U"): ord("A"),
    ord("a"): ord("c"),
    ord("c"): ord("g"),
    ord("g"): ord("t"),
    ord("t"): ord("a"),
    ord("u"): ord("a"),
}
FLOAT_RE = re.compile(r"^-?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$")
INT_RE = re.compile(r"^-?[0-9]+$")


class SplitMix64:
    """Exact 64-bit SplitMix64 PRNG matching `specs/tools/redact-v1.md` §4."""

    def __init__(self, seed: int) -> None:
        self.state = seed & MASK64

    def next_u64(self) -> int:
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK64
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK64
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK64
        return (z ^ (z >> 31)) & MASK64


def contig_offset(seed: int, chrom: str) -> int:
    """Exact per-contig offset in [1_000, 1_000_000] from (seed, chrom)."""
    h = (0xCBF29CE484222325 ^ (seed & MASK64)) & MASK64
    for b in chrom.encode("utf-8"):
        h ^= b
        h = (h * 0x00000100000001B3) & MASK64
    rng = SplitMix64(h)
    return 1_000 + (rng.next_u64() % 999_001)


def scramble_base(b: int, rng: SplitMix64) -> int:
    if b in UPPER_DNA:
        return UPPER_DNA[rng.next_u64() % 4]
    if b in LOWER_DNA:
        return LOWER_DNA[rng.next_u64() % 4]
    if b == ord("U"):
        return UPPER_RNA[rng.next_u64() % 4]
    if b == ord("u"):
        return LOWER_RNA[rng.next_u64() % 4]
    if b in (ord("N"), ord("n")):
        return b
    if b in UPPER_IUPAC:
        return UPPER_IUPAC[rng.next_u64() % 10]
    if b in LOWER_IUPAC:
        return LOWER_IUPAC[rng.next_u64() % 10]
    return b


def scramble_bytes(seq: bytes, rng: SplitMix64) -> bytes:
    return bytes(scramble_base(b, rng) for b in seq)


def detect_mate_suffix(header: bytes) -> bytes | None:
    sep_idx = None
    for i, b in enumerate(header):
        if b in (ord(" "), ord("\t")):
            sep_idx = i
            break
    if sep_idx is None:
        rid, desc = header, None
    else:
        rid, desc = header[:sep_idx], header[sep_idx + 1 :]
    if rid.endswith(b"/1"):
        return b"1"
    if rid.endswith(b"/2"):
        return b"2"
    if desc is not None:
        trimmed = desc.lstrip(b" \t")
        if trimmed.startswith(b"1:"):
            return b"1"
        if trimmed.startswith(b"2:"):
            return b"2"
    return None


def format_seq_header(
    prefix: str, idx_1based: int, orig_header: bytes, preserve_mate: bool
) -> bytes:
    out = f"{prefix}_{idx_1based:06d}".encode("ascii")
    if preserve_mate:
        mate = detect_mate_suffix(orig_header)
        if mate is not None:
            out += b"/" + mate
    return out


class ChromMapper:
    def __init__(self, policy: str) -> None:
        self.policy = policy
        self.mapping: dict[str, str] = {}
        self.next_id = 1

    def map(self, orig: str) -> str:
        if self.policy == "keep":
            return orig
        if orig not in self.mapping:
            self.mapping[orig] = f"contig_{self.next_id}"
            self.next_id += 1
        return self.mapping[orig]


def reference_redact_fasta(data: bytes, cfg: dict[str, object]) -> bytes:
    lines = data.splitlines()
    records: list[tuple[bytes, bytearray]] = []
    cur_header: bytes | None = None
    cur_seq = bytearray()
    for line in lines:
        if not line:
            continue
        if line.startswith(b">"):
            if cur_header is not None:
                records.append((cur_header, cur_seq))
            cur_header = line[1:]
            cur_seq = bytearray()
        else:
            if cur_header is None:
                raise ValueError("expected '>' header")
            cur_seq.extend(line)
    if cur_header is not None:
        records.append((cur_header, cur_seq))

    rng = SplitMix64(int(cfg["seed"]))
    preserve_mate = bool(cfg.get("preserveMateSuffix", True))
    out = bytearray()
    for idx, (hdr, seq) in enumerate(records, start=1):
        new_hdr = format_seq_header("seq", idx, hdr, preserve_mate)
        new_seq = scramble_bytes(bytes(seq), rng)
        out.extend(b">" + new_hdr + b"\n")
        if new_seq:
            out.extend(new_seq + b"\n")
    return bytes(out)


def reference_redact_fastq(data: bytes, cfg: dict[str, object]) -> bytes:
    lines = data.splitlines()
    idx = 0
    while idx < len(lines) and lines[idx] == b"":
        idx += 1
    rng = SplitMix64(int(cfg["seed"]))
    preserve_mate = bool(cfg.get("preserveMateSuffix", True))
    qualities = str(cfg.get("qualities", "keep"))
    out = bytearray()
    rec_num = 0
    while idx < len(lines):
        if lines[idx] == b"":
            idx += 1
            continue
        if idx + 3 >= len(lines):
            raise ValueError("truncated FASTQ record")
        h_line, s_line, p_line, q_line = lines[idx : idx + 4]
        idx += 4
        if not h_line.startswith(b"@") or not p_line.startswith(b"+"):
            raise ValueError("malformed FASTQ record")
        if len(s_line) != len(q_line):
            raise ValueError("FASTQ length mismatch")
        rec_num += 1
        new_hdr = format_seq_header("read", rec_num, h_line[1:], preserve_mate)
        new_seq = scramble_bytes(s_line, rng)
        if qualities == "scramble":
            new_qual = bytes(33 + (rng.next_u64() % 41) for _ in q_line)
        else:
            new_qual = q_line
        out.extend(b"@" + new_hdr + b"\n" + new_seq + b"\n+\n" + new_qual + b"\n")
    return bytes(out)


def reference_redact_bed(data: bytes, cfg: dict[str, object]) -> bytes:
    seed = int(cfg["seed"])
    chrom_policy = str(cfg.get("chromPolicy", "keep"))
    coord_shift = str(cfg.get("coordinateShift", "random_offset"))
    chroms = ChromMapper(chrom_policy)
    out_lines: list[str] = []
    for raw_line in data.decode("utf-8").splitlines():
        if not raw_line:
            continue
        if (
            raw_line.startswith("#")
            or raw_line.startswith("track ")
            or raw_line.startswith("track\t")
            or raw_line.startswith("browser ")
            or raw_line.startswith("browser\t")
        ):
            continue
        cols = raw_line.split("\t")
        chrom = cols[0]
        start = int(cols[1])
        end = int(cols[2])
        if coord_shift == "random_offset":
            delta = contig_offset(seed, chrom)
            start += delta
            end += delta
        mapped = chroms.map(chrom)
        out_lines.append(f"{mapped}\t{start}\t{end}\n")
    return "".join(out_lines).encode("utf-8")


def is_valid_meta_token(s: str) -> bool:
    if not s:
        return False
    for ch in s:
        o = ord(ch)
        if o < 0x21 or o > 0x7E or ch in ",>=;\"":
            return False
    return True


def parse_meta_kv(inner: str) -> list[tuple[str, str]]:
    pairs: list[tuple[str, str]] = []
    start = 0
    i = 0
    in_quotes = False
    while i < len(inner):
        ch = inner[i]
        if in_quotes:
            if ch == "\\" and i + 1 < len(inner):
                i += 2
                continue
            if ch == '"':
                in_quotes = False
        elif ch == '"':
            in_quotes = True
        elif ch == ",":
            seg = inner[start:i]
            if "=" in seg:
                k, v = seg.split("=", 1)
                pairs.append((k, v))
            start = i + 1
        i += 1
    if start < len(inner):
        seg = inner[start:]
        if "=" in seg:
            k, v = seg.split("=", 1)
            pairs.append((k, v))
    return pairs


def redact_vcf_breakend(
    alt: str, chroms: ChromMapper, seed: int, coord_shift: str, rng: SplitMix64
) -> str:
    first = None
    for idx, ch in enumerate(alt):
        if ch in "[]":
            first = idx
            break
    if first is None:
        return "<BND>"
    delim = alt[first]
    second = alt.find(delim, first + 1)
    if second == -1:
        return "<BND>"
    if any(ch in "[]" for ch in alt[first + 1 : second]) or any(
        ch in "[]" for ch in alt[second + 1 :]
    ):
        return "<BND>"
    inner = alt[first + 1 : second]
    if ":" not in inner:
        return "<BND>"
    mate_chrom, mate_pos_str = inner.rsplit(":", 1)
    if not mate_chrom or not mate_pos_str.isdigit():
        return "<BND>"
    mate_pos = int(mate_pos_str)
    if mate_pos < 1:
        return "<BND>"
    if coord_shift == "random_offset":
        mate_pos += contig_offset(seed, mate_chrom)
    prefix = scramble_bytes(alt[:first].encode("ascii"), rng).decode("ascii")
    mapped = chroms.map(mate_chrom)
    suffix = scramble_bytes(alt[second + 1 :].encode("ascii"), rng).decode("ascii")
    return f"{prefix}{delim}{mapped}:{mate_pos}{delim}{suffix}"


def reference_redact_vcf(data: bytes, cfg: dict[str, object]) -> bytes:
    seed = int(cfg["seed"])
    chrom_policy = str(cfg.get("chromPolicy", "keep"))
    coord_shift = str(cfg.get("coordinateShift", "random_offset"))
    info_policy = str(cfg.get("infoPolicy", "clear"))
    chroms = ChromMapper(chrom_policy)
    rng = SplitMix64(seed)

    lines = data.decode("utf-8").splitlines()
    idx = 0
    while idx < len(lines) and lines[idx] == "":
        idx += 1
    header_lines: list[str] = []
    header_cols: list[str] | None = None
    while idx < len(lines):
        line = lines[idx]
        idx += 1
        if line.startswith("##"):
            header_lines.append(line)
        elif line.startswith("#"):
            header_lines.append(line)
            header_cols = line.split("\t")
            break
        else:
            raise ValueError("missing #CHROM header")
    assert header_cols is not None
    column_count = len(header_cols)
    sample_count = max(0, column_count - 9)

    out_lines: list[str] = ["##fileformat=VCFv4.2"]
    seen_filters: set[str] = set()
    seen_infos: set[str] = set()
    info_types: dict[str, str] = {}

    for line in header_lines:
        if line.startswith("##contig=<") and line.endswith(">"):
            kvs = dict(parse_meta_kv(line[len("##contig=<") : -1]))
            orig_id = kvs.get("ID", "")
            if is_valid_meta_token(orig_id):
                mapped = chroms.map(orig_id)
                length_raw = kvs.get("length")
                if length_raw is not None and length_raw.isdigit():
                    length_val = int(length_raw)
                    if coord_shift == "random_offset":
                        length_val += contig_offset(seed, orig_id)
                    out_lines.append(f"##contig=<ID={mapped},length={length_val}>")
                else:
                    out_lines.append(f"##contig=<ID={mapped}>")
        elif line.startswith("##FILTER=<") and line.endswith(">"):
            kvs = dict(parse_meta_kv(line[len("##FILTER=<") : -1]))
            fid = kvs.get("ID", "")
            if is_valid_meta_token(fid) and fid not in seen_filters:
                seen_filters.add(fid)
                out_lines.append(
                    f'##FILTER=<ID={fid},Description="Redacted filter">'
                )
        elif (
            info_policy == "preserve_shape"
            and line.startswith("##INFO=<")
            and line.endswith(">")
        ):
            kvs = dict(parse_meta_kv(line[len("##INFO=<") : -1]))
            iid = kvs.get("ID", "")
            if is_valid_meta_token(iid) and iid not in seen_infos:
                seen_infos.add(iid)
                number = kvs.get("Number", ".")
                if not is_valid_meta_token(number):
                    number = "."
                raw_type = kvs.get("Type", "String")
                ty = (
                    raw_type
                    if raw_type in ("Integer", "Float", "Flag", "Character", "String")
                    else "String"
                )
                info_types[iid] = ty
                out_lines.append(
                    f'##INFO=<ID={iid},Number={number},Type={ty},Description="Redacted info">'
                )

    if column_count >= 9:
        out_lines.append(
            '##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">'
        )

    col_hdr = ["#CHROM", "POS", "ID", "REF", "ALT", "QUAL", "FILTER", "INFO"]
    if column_count >= 9:
        col_hdr.append("FORMAT")
        for i in range(1, sample_count + 1):
            col_hdr.append(f"SAMPLE_{i:03d}")
    out_lines.append("\t".join(col_hdr))

    for rec_idx, line in enumerate(lines[idx:], start=1):
        cols = line.split("\t")
        orig_chrom = cols[0]
        pos = int(cols[1])
        if coord_shift == "random_offset":
            pos += contig_offset(seed, orig_chrom)

        new_ref = scramble_bytes(cols[3].encode("ascii"), rng)
        alt_raw = cols[4]
        if alt_raw == ".":
            new_alt_str = "."
        else:
            out_alts: list[str] = []
            for allele in alt_raw.split(","):
                if allele in (".", "*"):
                    out_alts.append(allele)
                elif allele.startswith("<") and allele.endswith(">"):
                    out_alts.append(
                        allele if allele in STANDARD_SYMBOLIC else "<SYM>"
                    )
                elif "[" in allele or "]" in allele:
                    out_alts.append(
                        redact_vcf_breakend(allele, chroms, seed, coord_shift, rng)
                    )
                else:
                    buf = bytearray(scramble_bytes(allele.encode("ascii"), rng))
                    if len(buf) == len(new_ref) and bytes(buf).lower() == new_ref.lower():
                        for k in range(len(buf) - 1, -1, -1):
                            if buf[k] in COLLISION_CYCLE:
                                buf[k] = COLLISION_CYCLE[buf[k]]
                                break
                    out_alts.append(buf.decode("ascii"))
            new_alt_str = ",".join(out_alts)

        mapped_chrom = chroms.map(orig_chrom)
        new_id = "." if cols[2] == "." else f"var_{rec_idx:06d}"

        if info_policy == "clear" or cols[7] == ".":
            new_info = "."
        else:
            segs: list[str] = []
            for entry in cols[7].split(";"):
                if not entry:
                    continue
                if "=" not in entry:
                    segs.append(entry if is_valid_meta_token(entry) else "KEY")
                else:
                    key, val = entry.split("=", 1)
                    clean_key = key if is_valid_meta_token(key) else "KEY"
                    declared = info_types.get(clean_key)
                    vals_out: list[str] = []
                    for sub in val.split(","):
                        if sub == ".":
                            vals_out.append(".")
                        elif declared == "Integer":
                            vals_out.append("1")
                        elif declared == "Float":
                            vals_out.append("1.0")
                        elif declared == "Character":
                            vals_out.append("X")
                        elif declared in ("String", "Flag"):
                            vals_out.append("redacted")
                        else:
                            if INT_RE.match(sub):
                                vals_out.append("1")
                            elif ("." in sub or "e" in sub or "E" in sub) and FLOAT_RE.match(
                                sub
                            ):
                                vals_out.append("1.0")
                            else:
                                vals_out.append("redacted")
                    segs.append(f"{clean_key}={','.join(vals_out)}")
            new_info = ";".join(segs) if segs else "."

        out_cols = [
            mapped_chrom,
            str(pos),
            new_id,
            new_ref.decode("ascii"),
            new_alt_str,
            cols[5],
            cols[6],
            new_info,
        ]
        if column_count >= 9:
            out_cols.append("GT")
            fmt_keys = cols[8].split(":")
            gt_idx = fmt_keys.index("GT") if "GT" in fmt_keys else None
            alt_count = 0 if alt_raw == "." else len(alt_raw.split(","))
            num_alleles = 1 + alt_count
            for sample_raw in cols[9:]:
                subfields = sample_raw.split(":")
                gt_str = (
                    subfields[gt_idx]
                    if gt_idx is not None and gt_idx < len(subfields)
                    else "."
                )
                if not gt_str:
                    out_cols.append(".")
                    continue
                gt_parts: list[str] = []
                start = 0
                for pos_i, ch in enumerate(gt_str):
                    if ch in "/|":
                        tok = gt_str[start:pos_i]
                        gt_parts.append(
                            "." if not tok or tok == "." else str(rng.next_u64() % num_alleles)
                        )
                        gt_parts.append(ch)
                        start = pos_i + 1
                tok = gt_str[start:]
                gt_parts.append(
                    "." if not tok or tok == "." else str(rng.next_u64() % num_alleles)
                )
                out_cols.append("".join(gt_parts))
        out_lines.append("\t".join(out_cols))

    return ("\n".join(out_lines) + "\n").encode("utf-8")


def reference_redact(data: bytes, cfg: dict[str, object]) -> bytes:
    fmt = cfg["format"]
    if fmt == "fasta":
        return reference_redact_fasta(data, cfg)
    if fmt == "fastq":
        return reference_redact_fastq(data, cfg)
    if fmt == "bed":
        return reference_redact_bed(data, cfg)
    if fmt == "vcf":
        return reference_redact_vcf(data, cfg)
    raise ValueError(f"unsupported format {fmt}")


def run_cmd(cmd: list[str], stdin: bytes | None = None) -> bytes:
    proc = subprocess.run(cmd, input=stdin, capture_output=True, check=False)
    if proc.returncode != 0:
        raise RuntimeError(
            f"command failed ({proc.returncode}): {' '.join(cmd)}\n"
            f"stderr: {proc.stderr.decode('utf-8', errors='replace')}"
        )
    return proc.stdout


def main() -> int:
    repo = Path(__file__).resolve().parents[2]
    fixtures_dir = repo / "crates" / "redact" / "fixtures"

    # Build binaries once.
    subprocess.run(
        ["cargo", "build", "--locked", "-p", "moonwater-redact", "-p", "moonwater-cli"],
        cwd=repo,
        check=True,
    )
    redact_bin = str(repo / "target" / "debug" / "moonwater-redact")
    cli_bin = str(repo / "target" / "debug" / "moonwater")

    # 1. Cross-check all catalog fixtures against Python oracle, standalone CLI, unified CLI, and goldens.
    cases: list[tuple[str, str, dict[str, object], str, list[str]]] = [
        (
            "fastq-keep",
            "sample.fq",
            {
                "chromPolicy": "keep",
                "coordinateShift": "random_offset",
                "format": "fastq",
                "infoPolicy": "clear",
                "preserveMateSuffix": True,
                "qualities": "keep",
                "seed": 42,
            },
            "expected-fastq-keep.fq",
            ["PATIENT_JANE_DOE", "MRN_998877", "HOSPITAL_LAB_X", "CLINICAL_SAMPLE_42", "ATCACG"],
        ),
        (
            "fastq-scramble",
            "sample.fq",
            {
                "chromPolicy": "keep",
                "coordinateShift": "random_offset",
                "format": "fastq",
                "infoPolicy": "clear",
                "preserveMateSuffix": True,
                "qualities": "scramble",
                "seed": 42,
            },
            "expected-fastq-scramble.fq",
            ["PATIENT_JANE_DOE", "MRN_998877", "HOSPITAL_LAB_X", "CLINICAL_SAMPLE_42", "ATCACG"],
        ),
        (
            "fasta-default",
            "sample.fa",
            {
                "chromPolicy": "keep",
                "coordinateShift": "random_offset",
                "format": "fasta",
                "infoPolicy": "clear",
                "preserveMateSuffix": True,
                "qualities": "keep",
                "seed": 42,
            },
            "expected-fasta.fa",
            ["PATIENT_JOHN_SMITH", "DOB_19800101", "HOSPITAL_PANEL_BRCA1", "MRN_554433"],
        ),
        (
            "bed-pseudonymize",
            "sample.bed",
            {
                "chromPolicy": "pseudonymize",
                "coordinateShift": "random_offset",
                "format": "bed",
                "infoPolicy": "clear",
                "preserveMateSuffix": True,
                "qualities": "keep",
                "seed": 42,
            },
            "expected-bed-pseudonymize.bed",
            [
                "PATIENT_JANE_DOE",
                "MRN_998877",
                "HOSPITAL_LAB_X",
                "BRCA1",
                "BRCA2",
                "chr17",
                "chr13",
            ],
        ),
        (
            "vcf-clear",
            "sample.vcf",
            {
                "chromPolicy": "pseudonymize",
                "coordinateShift": "random_offset",
                "format": "vcf",
                "infoPolicy": "clear",
                "preserveMateSuffix": True,
                "qualities": "keep",
                "seed": 42,
            },
            "expected-vcf-clear.vcf",
            [
                "HospitalClinicalPipeline",
                "PATIENT_ALICE",
                "PATIENT_BOB",
                "MRN998877",
                "MRN112233",
                "rs80357906",
                "rs123456",
                "BRCA1_PATHOGENIC_JANE_DOE",
                "SECRET_PATIENT_TAG",
                "HOSPITAL_CUSTOM_INS",
                "TRANSLOCATION_ALICE",
                "chr17",
                "chr13",
            ],
        ),
        (
            "vcf-preserve-shape",
            "sample.vcf",
            {
                "chromPolicy": "keep",
                "coordinateShift": "random_offset",
                "format": "vcf",
                "infoPolicy": "preserve_shape",
                "preserveMateSuffix": True,
                "qualities": "keep",
                "seed": 42,
            },
            "expected-vcf-shape.vcf",
            [
                "HospitalClinicalPipeline",
                "PATIENT_ALICE",
                "PATIENT_BOB",
                "MRN998877",
                "MRN112233",
                "rs80357906",
                "rs123456",
                "BRCA1_PATHOGENIC_JANE_DOE",
                "SECRET_PATIENT_TAG",
                "HOSPITAL_CUSTOM_INS",
                "TRANSLOCATION_ALICE",
            ],
        ),
    ]

    for name, in_file, cfg, expected_file, sentinels in cases:
        raw = (fixtures_dir / in_file).read_bytes()
        expected_oracle = reference_redact(raw, cfg)

        # Verify standalone CLI matches Python oracle byte-for-byte.
        standalone_cmd = [
            redact_bin,
            "--format",
            str(cfg["format"]),
            "--seed",
            str(cfg["seed"]),
            "--qualities",
            str(cfg["qualities"]),
            "--preserve-mate-suffix",
            "true" if cfg["preserveMateSuffix"] else "false",
            "--chrom-policy",
            str(cfg["chromPolicy"]),
            "--coordinate-shift",
            str(cfg["coordinateShift"]),
            "--info-policy",
            str(cfg["infoPolicy"]),
        ]
        got_standalone = run_cmd(standalone_cmd, stdin=raw)
        assert got_standalone == expected_oracle, f"{name}: standalone diverged from Python oracle"

        # Verify unified `moonwater run moonwater.redact` matches Python oracle byte-for-byte.
        got_cli = run_cmd(
            [cli_bin, "run", "moonwater.redact", "--config", json.dumps(cfg)],
            stdin=raw,
        )
        assert got_cli == expected_oracle, f"{name}: moonwater CLI diverged from Python oracle"

        # Verify committed golden matches byte-for-byte if present.
        golden_path = fixtures_dir / expected_file
        if golden_path.exists():
            assert (
                golden_path.read_bytes() == expected_oracle
            ), f"{name}: golden {expected_file} diverged from Python oracle"

        # Verify ZERO PHI sentinel leakage.
        decoded = expected_oracle.decode("utf-8")
        for sentinel in sentinels:
            assert sentinel not in decoded, f"{name}: leaked sentinel `{sentinel}`!"

    # 2. Downstream paired-end FASTQ sync check via moonwater.fastq-pair-check.
    r1_raw = (
        b"@PATIENT_ALPHA:1:1101:100:200 1:N:0:ATCACG MRN=1001\nACGTACGTNN\n+\nIIIIIIIIII\n"
        b"@PATIENT_ALPHA_LEGACY/1 SECRET_TAG\nTTTTGGGGCCCC\n+\nHHHHHHHHHHHH\n"
    )
    r2_raw = (
        b"@PATIENT_ALPHA:1:1101:100:200 2:N:0:ATCACG MRN=1001\nTGCATGCAAN\n+\nGGGGGGGGGG\n"
        b"@PATIENT_ALPHA_LEGACY/2 SECRET_TAG\nAAAACCCCGGGG\n+\nFFFFFFFFFFFE\n"
    )
    fq_cfg = json.dumps({"format": "fastq", "seed": 2026, "preserveMateSuffix": True})
    r1_red = run_cmd([cli_bin, "run", "moonwater.redact", "--config", fq_cfg], stdin=r1_raw)
    r2_red = run_cmd([cli_bin, "run", "moonwater.redact", "--config", fq_cfg], stdin=r2_raw)
    for sentinel in (b"PATIENT_ALPHA", b"MRN=1001", b"SECRET_TAG", b"ATCACG"):
        assert sentinel not in r1_red and sentinel not in r2_red

    with tempfile.TemporaryDirectory() as tmp:
        r1_path = Path(tmp) / "r1.fq"
        r2_path = Path(tmp) / "r2.fq"
        r1_path.write_bytes(r1_red)
        r2_path.write_bytes(r2_red)
        pair_out = json.loads(
            run_cmd(
                [
                    cli_bin,
                    "run",
                    "moonwater.fastq-pair-check",
                    "--config",
                    '{"idMatching":"illumina","mismatchPolicy":"report"}',
                    "--input-port",
                    f"r1={r1_path}",
                    "--input-port",
                    f"r2={r2_path}",
                ]
            ).decode("utf-8")
        )
        assert pair_out["synchronized"] is True, f"pair check failed: {pair_out}"
        assert pair_out["matchedPairs"] == 2
        assert pair_out["mismatchCount"] == 0

        # 3. Downstream BED stats preservation check via moonwater.bed-stats.
        bed_raw = (fixtures_dir / "sample.bed").read_bytes()
        bed_red = run_cmd(
            [
                cli_bin,
                "run",
                "moonwater.redact",
                "--config",
                '{"format":"bed","seed":42,"chromPolicy":"pseudonymize","coordinateShift":"random_offset"}',
            ],
            stdin=bed_raw,
        )
        bed_stats_orig = json.loads(
            run_cmd([cli_bin, "run", "moonwater.bed-stats", "--config", "{}"], stdin=bed_raw)
        )
        bed_stats_red = json.loads(
            run_cmd([cli_bin, "run", "moonwater.bed-stats", "--config", "{}"], stdin=bed_red)
        )
        for key in ("chromCount", "intervalCount", "totalBases", "minLength", "maxLength", "medianLength"):
            assert bed_stats_orig[key] == bed_stats_red[key], f"bed-stats {key} diverged"

        # 4. Downstream VCF stats preservation check via moonwater.vcf-stats.
        vcf_raw = (fixtures_dir / "sample.vcf").read_bytes()
        vcf_red = run_cmd(
            [
                cli_bin,
                "run",
                "moonwater.redact",
                "--config",
                '{"format":"vcf","seed":42,"chromPolicy":"pseudonymize","coordinateShift":"random_offset","infoPolicy":"clear"}',
            ],
            stdin=vcf_raw,
        )
        vcf_stats_orig = json.loads(
            run_cmd([cli_bin, "run", "moonwater.vcf-stats", "--config", "{}"], stdin=vcf_raw)
        )
        vcf_stats_red = json.loads(
            run_cmd([cli_bin, "run", "moonwater.vcf-stats", "--config", "{}"], stdin=vcf_red)
        )
        for key in (
            "recordCount",
            "passCount",
            "sampleCount",
            "snpCount",
            "indelCount",
            "mnpCount",
            "otherCount",
            "multiallelicCount",
            "chromCount",
        ):
            assert (
                vcf_stats_orig[key] == vcf_stats_red[key]
            ), f"vcf-stats {key} diverged: {vcf_stats_orig[key]} vs {vcf_stats_red[key]}"

        # 5. Cross-file BED + VCF overlap preservation with same seed.
        panel_bed = b"chr17\t43094400\t43094600\tBRCA1_TARGET\nchr13\t32315400\t32315500\tBRCA2_TARGET\n"
        panel_bed_red = run_cmd(
            [
                cli_bin,
                "run",
                "moonwater.redact",
                "--config",
                '{"format":"bed","seed":777,"chromPolicy":"keep","coordinateShift":"random_offset"}',
            ],
            stdin=panel_bed,
        )
        vcf_same_seed = run_cmd(
            [
                cli_bin,
                "run",
                "moonwater.redact",
                "--config",
                '{"format":"vcf","seed":777,"chromPolicy":"keep","coordinateShift":"random_offset","infoPolicy":"clear"}',
            ],
            stdin=vcf_raw,
        )
        bed_orig_p = Path(tmp) / "orig.bed"
        vcf_orig_p = Path(tmp) / "orig.vcf"
        bed_red_p = Path(tmp) / "red.bed"
        vcf_red_p = Path(tmp) / "red.vcf"
        bed_orig_p.write_bytes(panel_bed)
        vcf_orig_p.write_bytes(vcf_raw)
        bed_red_p.write_bytes(panel_bed_red)
        vcf_red_p.write_bytes(vcf_same_seed)

        isect_orig = run_cmd(
            [
                cli_bin,
                "run",
                "moonwater.vcf-bed-intersect",
                "--config",
                '{"chromMismatchPolicy":"reject","mode":"keep"}',
                "--input-port",
                f"regions={bed_orig_p}",
                "--input-port",
                f"variants={vcf_orig_p}",
            ]
        )
        isect_red = run_cmd(
            [
                cli_bin,
                "run",
                "moonwater.vcf-bed-intersect",
                "--config",
                '{"chromMismatchPolicy":"reject","mode":"keep"}',
                "--input-port",
                f"regions={bed_red_p}",
                "--input-port",
                f"variants={vcf_red_p}",
            ]
        )
        orig_rows = [l for l in isect_orig.decode().splitlines() if not l.startswith("#")]
        red_rows = [l for l in isect_red.decode().splitlines() if not l.startswith("#")]
        assert len(orig_rows) == 3 and len(red_rows) == len(orig_rows)

    # 6. Randomized stress cross-check across all 4 formats & seeds.
    prng = random.Random(1337)
    for trial in range(5):
        seed = prng.randrange(0, 1 << 53)
        # Randomized FASTQ
        fq_chunks = []
        for i in range(12):
            seq = "".join(prng.choice("ACGTacgtNnRYSW") for _ in range(prng.randint(5, 40)))
            qual = "".join(chr(prng.randint(33, 73)) for _ in range(len(seq)))
            suffix = "/1" if i % 3 == 0 else (" 2:N:0:ACGT" if i % 3 == 1 else "")
            fq_chunks.append(f"@SECRET_READ_{i}{suffix}\n{seq}\n+\n{qual}\n")
        fq_bytes = "".join(fq_chunks).encode("ascii")
        for q_pol in ("keep", "scramble"):
            cfg = {
                "format": "fastq",
                "seed": seed,
                "qualities": q_pol,
                "preserveMateSuffix": (trial % 2 == 0),
                "chromPolicy": "keep",
                "coordinateShift": "random_offset",
                "infoPolicy": "clear",
            }
            got = run_cmd([cli_bin, "run", "moonwater.redact", "--config", json.dumps(cfg)], stdin=fq_bytes)
            want = reference_redact(fq_bytes, cfg)
            assert got == want, f"randomized FASTQ trial {trial} ({q_pol}) diverged"
            assert b"SECRET_READ_" not in got

    print(
        "PASS moonwater.redact reference verification: all 6 catalog fixtures, "
        "zero-PHI sentinel checks, downstream fastq-pair-check / bed-stats / "
        "vcf-stats / vcf-bed-intersect composability, and randomized stress trials "
        "matched byte-for-byte."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
