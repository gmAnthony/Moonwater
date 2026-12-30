"""Wave 3 Python SDK tests covering all 8 experimental 0.1.0 tools, all 17 curated
recipes, adversarial error decoding, input-type guards, and receipt tamper checks.
"""

from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path

from moonwater import Moonwater
from moonwater.errors import (
    MoonwaterConfigError,
    MoonwaterError,
    MoonwaterInputError,
    MoonwaterIoError,
    MoonwaterLimitError,
    error_from_process,
)
from moonwater.types import ExecLimits

REPO_ROOT = Path(__file__).resolve().parents[2]


class Wave3SdkAndExperimentalTests(unittest.TestCase):
    def setUp(self) -> None:
        self.mw = Moonwater()

    def _assert_receipt_verifies_single(
        self,
        receipt_path: Path,
        *,
        input_path: Path | None = None,
        input_bytes: bytes | None = None,
        output_path: Path | None = None,
    ) -> None:
        res = self.mw.verify_receipt(
            receipt_path,
            input_path=input_path,
            input_bytes=input_bytes,
            output_path=output_path,
        )
        self.assertTrue(res.verified, f"receipt failed verification: {res}")

    def _assert_receipt_verifies_multi(
        self,
        receipt_path: Path,
        *,
        input_ports: dict[str, Path | bytes | list[Path]],
        output_path: Path | None = None,
    ) -> None:
        res = self.mw.verify_receipt(
            receipt_path,
            input_ports=input_ports,
            output_path=output_path,
        )
        self.assertTrue(res.verified, f"multi-port receipt failed verification: {res}")

    def test_fasta_index_experimental(self) -> None:
        fx = REPO_ROOT / "crates/fasta-index/fixtures"
        ref_path = fx / "reference.fa"
        ref_bytes = ref_path.read_bytes()
        expected = (fx / "reference.fa.fai").read_bytes()

        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)
            rec = tdp / "faidx.receipt.json"
            out_path = tdp / "out.fai"
            got_bytes = self.mw.run("moonwater.fasta-index@0.1.0", {}, input_bytes=ref_bytes, receipt_path=rec)
            self.assertEqual(got_bytes, expected)
            self._assert_receipt_verifies_single(rec, input_bytes=ref_bytes)

            got_path = self.mw.run(
                "moonwater.fasta-index@0.1.0",
                {},
                input_path=ref_path,
                output_path=out_path,
                receipt_path=rec,
            )
            self.assertEqual(got_path, b"")
            self.assertEqual(out_path.read_bytes(), expected)
            self._assert_receipt_verifies_single(rec, input_path=ref_path, output_path=out_path)

        with self.assertRaises(MoonwaterInputError) as ctx:
            self.mw.run("moonwater.fasta-index@0.1.0", {}, input_bytes=b">c1\nAC GT\n")
        self.assertEqual(ctx.exception.exit_code, 2)
        self.assertEqual(ctx.exception.kind, "invalid_sequence_byte")

        with self.assertRaises(MoonwaterLimitError) as lctx:
            self.mw.run(
                "moonwater.fasta-index@0.1.0",
                {},
                input_bytes=ref_bytes,
                limits=ExecLimits(max_line_bytes=4),
            )
        self.assertEqual(lctx.exception.exit_code, 4)

    def test_bed_subtract_experimental(self) -> None:
        fx = REPO_ROOT / "crates/bed-subtract/fixtures"
        a_path = fx / "targets-a.bed"
        b_path = fx / "mask-b.bed"
        exp_trim = (fx / "expected-trim.bed").read_bytes()
        exp_rem = (fx / "expected-remove-entire-f50.bed").read_bytes()

        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)
            rec = tdp / "sub.receipt.json"
            out = self.mw.run_multi(
                "moonwater.bed-subtract@0.1.0",
                {},
                input_ports={"a": a_path, "b": b_path},
                receipt_path=rec,
            )
            self.assertEqual(out, exp_trim)
            self._assert_receipt_verifies_multi(rec, input_ports={"a": a_path, "b": b_path})

            out_rem = self.mw.run_multi(
                "moonwater.bed-subtract@0.1.0",
                {"mode": "remove_entire", "minOverlapFraction": "0.5"},
                input_ports={"a": a_path, "b": b_path},
            )
            self.assertEqual(out_rem, exp_rem)

        with self.assertRaises(MoonwaterInputError) as ctx:
            self.mw.run_multi(
                "moonwater.bed-subtract@0.1.0",
                {},
                input_ports={"a": b"chr1\t10\t20\n", "b": b"1\t10\t15\n"},
            )
        self.assertEqual(ctx.exception.exit_code, 2)

    def test_vcf_query_experimental(self) -> None:
        fx = REPO_ROOT / "crates/vcf-query/fixtures"
        vcf_path = fx / "sample.vcf"
        cfg_long = {
            "allowUndeclaredTags": True,
            "columns": ["CHROM", "POS", "SAMPLE", "INFO/DP", "INFO/SOMATIC", "FORMAT/GT", "FORMAT/AF"],
            "includeHeader": True,
            "missingValue": ".",
            "sampleMode": "long",
            "samples": None,
        }
        cfg_wide = {
            "allowUndeclaredTags": True,
            "columns": ["CHROM", "POS", "REF", "ALT", "INFO/DP", "FORMAT/GT", "FORMAT/AF"],
            "includeHeader": True,
            "missingValue": ".",
            "sampleMode": "wide",
            "samples": None,
        }
        with tempfile.TemporaryDirectory() as td:
            rec = Path(td) / "vq.receipt.json"
            got_long = self.mw.run(
                "moonwater.vcf-query@0.1.0",
                cfg_long,
                input_path=vcf_path,
                receipt_path=rec,
            )
            self.assertEqual(got_long, (fx / "expected-long.tsv").read_bytes())
            self._assert_receipt_verifies_single(rec, input_path=vcf_path)

            got_wide = self.mw.run("moonwater.vcf-query@0.1.0", cfg_wide, input_path=vcf_path)
            self.assertEqual(got_wide, (fx / "expected-wide.tsv").read_bytes())

        dup_vcf = (
            b"##fileformat=VCFv4.2\n"
            b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS1\n"
            b"chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\t1/1\n"
        )
        with self.assertRaises(MoonwaterInputError) as ctx:
            self.mw.run("moonwater.vcf-query@0.1.0", {"columns": ["CHROM", "POS"]}, input_bytes=dup_vcf)
        self.assertEqual(ctx.exception.exit_code, 2)
        self.assertEqual(ctx.exception.kind, "invalid_header")

    def test_vcf_concat_experimental_variadic(self) -> None:
        fx = REPO_ROOT / "crates/vcf-concat/fixtures"
        s1 = fx / "shard1.vcf"
        s2 = fx / "shard2.vcf"
        expected = (fx / "expected-concat.vcf").read_bytes()

        with tempfile.TemporaryDirectory() as td:
            rec = Path(td) / "cat.receipt.json"
            out = self.mw.run_multi(
                "moonwater.vcf-concat@0.1.0",
                {},
                input_ports={"variants": [s1, s2]},
                receipt_path=rec,
            )
            self.assertEqual(out, expected)
            self._assert_receipt_verifies_multi(rec, input_ports={"variants": [s1, s2]})

            sentinel = "SECRET_CHROM_PY_999"
            ov1 = Path(td) / "ov1.vcf"
            ov2 = Path(td) / "ov2.vcf"
            ov1.write_text(
                f"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n{sentinel}\t50\t.\tA\tG\t50\tPASS\t.\n",
                encoding="utf-8",
            )
            ov2.write_text(
                f"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n{sentinel}\t40\t.\tC\tT\t50\tPASS\t.\n",
                encoding="utf-8",
            )
            with self.assertRaises(MoonwaterInputError) as ctx:
                self.mw.run_multi(
                    "moonwater.vcf-concat@0.1.0",
                    {},
                    input_ports={"variants": [ov1, ov2]},
                )
            self.assertEqual(ctx.exception.exit_code, 2)
            self.assertEqual(ctx.exception.kind, "overlapping_shards")
            self.assertNotIn(sentinel, str(ctx.exception))
            self.assertNotIn(sentinel, ctx.exception.stderr or "")

    def test_tabix_index_experimental(self) -> None:
        fx = REPO_ROOT / "crates/tabix-index/fixtures"
        vcf_gz = fx / "sample.vcf.gz"
        expected = (fx / "sample.vcf.gz.tbi").read_bytes()

        with tempfile.TemporaryDirectory() as td:
            rec = Path(td) / "tbx.receipt.json"
            out = self.mw.run(
                "moonwater.tabix-index@0.1.0",
                {"preset": "vcf", "indexFormat": "tbi"},
                input_path=vcf_gz,
                receipt_path=rec,
            )
            self.assertEqual(out, expected)
            self._assert_receipt_verifies_single(rec, input_path=vcf_gz)

        with self.assertRaises(MoonwaterInputError) as ctx:
            self.mw.run(
                "moonwater.tabix-index@0.1.0",
                {"preset": "vcf", "indexFormat": "tbi"},
                input_bytes=b"plain text not bgzf\n",
            )
        self.assertEqual(ctx.exception.exit_code, 2)

    def test_bam_time_slice_experimental(self) -> None:
        fx = REPO_ROOT / "crates/bam-time-slice/fixtures"
        sample_bam = fx / "sample.bam"
        expected = (fx / "expected-15min.bam").read_bytes()

        with tempfile.TemporaryDirectory() as td:
            rec = Path(td) / "bts.receipt.json"
            out = self.mw.run(
                "moonwater.bam-time-slice@0.1.0",
                {"maxElapsedSeconds": 900},
                input_path=sample_bam,
                receipt_path=rec,
            )
            self.assertEqual(out, expected)
            self._assert_receipt_verifies_single(rec, input_path=sample_bam)

        with self.assertRaises(MoonwaterConfigError) as ctx:
            self.mw.run(
                "moonwater.bam-time-slice@0.1.0",
                {"maxElapsedSeconds": -1},
                input_path=sample_bam,
            )
        self.assertEqual(ctx.exception.exit_code, 3)

    def test_bam_longread_qc_experimental(self) -> None:
        fx = REPO_ROOT / "crates/bam-longread-qc/fixtures"
        sample_bam = fx / "sample.bam"
        targets_bed = fx / "targets.bed"
        expected = json.loads((fx / "expected-panel.json").read_text(encoding="utf-8"))

        with tempfile.TemporaryDirectory() as td:
            rec = Path(td) / "blq.receipt.json"
            out = self.mw.run_multi(
                "moonwater.bam-longread-qc@0.1.0",
                {"minMapq": 20, "lengthThresholds": [1000, 5000, 10000]},
                input_ports={"alignments": sample_bam, "targets": targets_bed},
                receipt_path=rec,
            )
            self.assertEqual(json.loads(out.decode("utf-8")), expected)
            self._assert_receipt_verifies_multi(
                rec,
                input_ports={"alignments": sample_bam, "targets": targets_bed},
            )

            bed2 = Path(td) / "two.bed"
            bed2.write_text("chr1\t0\t10\nchr1\t20\t30\n", encoding="utf-8")
            with self.assertRaises(MoonwaterLimitError) as lctx:
                self.mw.run_multi(
                    "moonwater.bam-longread-qc@0.1.0",
                    {},
                    input_ports={"alignments": sample_bam, "targets": bed2},
                    limits=ExecLimits(max_records=1),
                )
            self.assertEqual(lctx.exception.exit_code, 4)

    def test_vcf_phase_stats_experimental(self) -> None:
        fx = REPO_ROOT / "crates/vcf-phase-stats/fixtures"
        sample_vcf = fx / "sample.vcf"
        expected = json.loads((fx / "expected-default.json").read_text(encoding="utf-8"))

        with tempfile.TemporaryDirectory() as td:
            rec = Path(td) / "vps.receipt.json"
            out = self.mw.run(
                "moonwater.vcf-phase-stats@0.1.0",
                {},
                input_path=sample_vcf,
                receipt_path=rec,
            )
            self.assertEqual(json.loads(out.decode("utf-8")), expected)
            self._assert_receipt_verifies_single(rec, input_path=sample_vcf)

        multi_vcf = (
            b"##fileformat=VCFv4.2\n"
            b'##FORMAT=<ID=GT,Number=1,Type=String,Description="GT">\n'
            b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n"
            b"chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0|1\t1|0\n"
        )
        with self.assertRaises(MoonwaterConfigError) as cctx:
            self.mw.run("moonwater.vcf-phase-stats@0.1.0", {}, input_bytes=multi_vcf)
        self.assertEqual(cctx.exception.exit_code, 3)
        self.assertEqual(cctx.exception.kind, "ambiguous_sample")

        plus_ps = (
            b"##fileformat=VCFv4.2\n"
            b'##FORMAT=<ID=GT,Number=1,Type=String,Description="GT">\n'
            b'##FORMAT=<ID=PS,Number=1,Type=Integer,Description="PS">\n'
            b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n"
            b"chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT:PS\t0|1:+1\n"
        )
        with self.assertRaises(MoonwaterInputError) as ictx:
            self.mw.run("moonwater.vcf-phase-stats@0.1.0", {}, input_bytes=plus_ps)
        self.assertEqual(ictx.exception.exit_code, 2)
        self.assertEqual(ictx.exception.kind, "invalid_ps_value")

    def test_all_17_curated_recipes_check_recipe(self) -> None:
        recipes = sorted((REPO_ROOT / "recipes").glob("*.json"))
        self.assertEqual(len(recipes), 17)
        for path in recipes:
            res = self.mw.check_recipe(path)
            self.assertTrue(res.get("ok"), f"check_recipe failed for {path.name}: {res}")

    def test_adversarial_error_decoding_input_guards_and_receipt_tamper(self) -> None:
        # 1. error_from_process plain-text stderr mapping for exit codes 1, 2, 3, 4
        for code, cls in [
            (1, MoonwaterIoError),
            (2, MoonwaterInputError),
            (3, MoonwaterConfigError),
            (4, MoonwaterLimitError),
        ]:
            err = error_from_process(code, b"plain failure message")
            self.assertIs(type(err), cls)
            self.assertEqual(err.exit_code, code)
            self.assertIn("plain failure message", err.message)

        # 2. Multi-line stderr with JSON on last line
        multi_stderr = b'warning line\n{"exitCode":2,"kind":"bad_rec","line":7,"record":3,"message":"boom"}\n'
        parsed = error_from_process(2, multi_stderr)
        self.assertIsInstance(parsed, MoonwaterInputError)
        self.assertEqual(parsed.kind, "bad_rec")
        self.assertEqual(parsed.line, 7)
        self.assertEqual(parsed.record, 3)

        # 3. Unknown exit code 137 -> base MoonwaterError (not 1..4 subclass)
        sigkill = error_from_process(137, b"killed")
        self.assertIs(type(sigkill), MoonwaterError)
        self.assertEqual(sigkill.exit_code, 137)

        # 4. Invalid UTF-8 bytes in stderr decode safely
        bad_utf8 = error_from_process(2, b"\xff\xfe bad stderr")
        self.assertIsInstance(bad_utf8, MoonwaterInputError)
        self.assertIn("bad stderr", bad_utf8.message)

        # 5. NaN config rejected (allow_nan=False)
        with self.assertRaises(MoonwaterConfigError):
            self.mw.run("moonwater.seq-stats", {"bad": float("nan")}, input_bytes=b">a\nACGT\n")

        # 6. bytearray and memoryview accepted by seq_stats (via _split_data_input)
        fa = b">a\nACGT\n"
        base = self.mw.seq_stats(fa, format="fasta")
        self.assertEqual(self.mw.seq_stats(bytearray(fa), format="fasta"), base)  # type: ignore[arg-type]
        self.assertEqual(self.mw.seq_stats(memoryview(fa), format="fasta"), base)  # type: ignore[arg-type]

        # 7. Empty input_ports rejected; non-string decompress raises TypeError
        with self.assertRaises((MoonwaterConfigError, TypeError, ValueError)):
            self.mw.run_multi("moonwater.bed-subtract@0.1.0", {}, input_ports={})
        with self.assertRaises(TypeError):
            self.mw.run("moonwater.seq-stats", {"format": "fasta"}, input_bytes=fa, decompress=123)  # type: ignore[arg-type]

        # 8. verify_receipt tamper detection (output file, input bytes, corrupted receipt JSON)
        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)
            rec = tdp / "ss.receipt.json"
            out_path = tdp / "ss.out.json"
            self.mw.run(
                "moonwater.seq-stats@1.0.0",
                {"format": "fasta"},
                input_bytes=fa,
                output_path=out_path,
                receipt_path=rec,
            )
            self._assert_receipt_verifies_single(rec, input_bytes=fa, output_path=out_path)

            # (a) Tampered output file
            tampered_out = tdp / "tampered.out.json"
            tampered_out.write_bytes(out_path.read_bytes() + b" ")
            with self.assertRaises(MoonwaterInputError) as octx:
                self.mw.verify_receipt(rec, input_bytes=fa, output_path=tampered_out)
            self.assertEqual(octx.exception.exit_code, 2)

            # (b) Tampered input bytes
            with self.assertRaises(MoonwaterInputError) as ictx:
                self.mw.verify_receipt(rec, input_bytes=b">a\nACGA\n", output_path=out_path)
            self.assertEqual(ictx.exception.exit_code, 2)

            # (c) Corrupted receipt JSON
            bad_rec = tdp / "bad.receipt.json"
            bad_rec.write_text("{corrupt", encoding="utf-8")
            with self.assertRaises(MoonwaterInputError) as rctx:
                self.mw.verify_receipt(bad_rec, input_bytes=fa, output_path=out_path)
            self.assertEqual(rctx.exception.exit_code, 2)


if __name__ == "__main__":
    unittest.main()
