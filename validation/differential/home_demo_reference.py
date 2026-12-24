#!/usr/bin/env python3
"""Builds the real-data sample and seqkit reference record for the home-page demo.

Project Moonwater — Tier 2 component differential characterization
(NOT scientific or clinical validation; Constitution Article 2).

Zero external dependencies: Python 3.12+ standard library only. Needs a built
`moonwater` CLI and `seqkit` on PATH (or passed with --moonwater / --seqkit).

Steps, all repeatable by hand:
  1. Stream the first READS reads of GIAB HG002 Illumina 2x250 R1 (public
     domain, NIST) from an existing .fastq.gz, or download it with --download.
  2. Write web/public/home/hg002-r1-20k.fastq.gz (gzip -9 -n, deterministic).
  3. Run `moonwater run-recipe recipes/fastq-qc-bundle.json` and
     `seqkit stats -T -a` on the plain FASTQ.
  4. Write validation/differential/home-demo-hg002.json with both results,
     tool versions, the exact commands and SHA-256 fingerprints.

The web unit tests re-read that record, so the page cannot drift from it.
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import subprocess
import tempfile
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCE_URL = (
    'https://giab.s3.amazonaws.com/data/AshkenazimTrio/HG002_NA24385_son/'
    'NIST_Illumina_2x250bps/reads/D1_S1_L001_R1_001.fastq.gz'
)
READS = 20_000
SAMPLE_PATH = ROOT / 'web/public/home/hg002-r1-20k.fastq.gz'
RECORD_PATH = ROOT / 'validation/differential/home-demo-hg002.json'
RECIPE = 'recipes/fastq-qc-bundle.json'


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def first_reads(stream, reads: int) -> bytes:
    lines = []
    for _ in range(reads * 4):
        line = stream.readline()
        if not line:
            break
        lines.append(line)
    if len(lines) != reads * 4:
        raise SystemExit(f'source ended after {len(lines) // 4} reads')
    return b''.join(lines)


def run(cmd: list[str]) -> str:
    return subprocess.run(cmd, check=True, capture_output=True, text=True).stdout


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument('--source', type=Path, help='local copy of D1_S1_L001_R1_001.fastq.gz (may be a partial download)')
    source.add_argument('--download', action='store_true', help=f'stream the first reads from {SOURCE_URL}')
    parser.add_argument('--moonwater', default='moonwater')
    parser.add_argument('--seqkit', default='seqkit')
    args = parser.parse_args()

    if args.download:
        with urllib.request.urlopen(SOURCE_URL) as response, gzip.GzipFile(fileobj=response) as stream:
            fastq = first_reads(stream, READS)
    else:
        with gzip.open(args.source, 'rb') as stream:
            fastq = first_reads(stream, READS)

    SAMPLE_PATH.parent.mkdir(parents=True, exist_ok=True)
    SAMPLE_PATH.write_bytes(gzip.compress(fastq, compresslevel=9, mtime=0))

    with tempfile.TemporaryDirectory() as tmp:
        fq = Path(tmp) / 'hg002_r1_20k.fq'
        out = Path(tmp) / 'qc.json'
        fq.write_bytes(fastq)
        run([args.moonwater, 'run-recipe', str(ROOT / RECIPE), '--input', str(fq), '--output', str(out)])
        bundle = out.read_bytes()
        tsv = run([args.seqkit, 'stats', '-T', '-a', str(fq)]).splitlines()
        seqkit_version = run([args.seqkit, 'version']).strip()
        moonwater_version = run([args.moonwater, '--version']).strip()

    header, values = tsv[0].split('\t'), tsv[1].split('\t')
    seqkit = {key: value for key, value in zip(header, values) if key not in ('file', 'format', 'type')}

    record = {
        'schemaVersion': 'moonwater.home-demo-reference/v1',
        'scientificValidation': 'not-provided',
        'notice': 'Agreement with seqkit on this one file shows the two tools agree here. It is not validation of either tool.',
        'dataset': {
            'name': 'GIAB HG002 (NA24385) Illumina 2x250, lane 1, read 1',
            'source': 'NIST Genome in a Bottle',
            'license': 'Public Domain (U.S. Government Work / NIST Open Benchmark)',
            'url': SOURCE_URL,
            'reads': READS,
            'selection': f'first {READS:,} reads (first {READS * 4:,} lines)',
            'fastqBytes': len(fastq),
            'fastqSha256': sha256(fastq),
            'samplePath': str(SAMPLE_PATH.relative_to(ROOT)),
            'sampleBytes': SAMPLE_PATH.stat().st_size,
            'sampleSha256': sha256(SAMPLE_PATH.read_bytes()),
        },
        'moonwater': {
            'version': moonwater_version,
            'command': f'moonwater run-recipe {RECIPE} --input hg002_r1_20k.fq --output qc.json',
            'outputSha256': sha256(bundle),
            'output': json.loads(bundle),
        },
        'seqkit': {
            'version': seqkit_version,
            'command': 'seqkit stats -T -a hg002_r1_20k.fq',
            'stats': seqkit,
        },
        'reproduce': [
            f'curl -sS {SOURCE_URL} | gzip -dc | head -n {READS * 4} > hg002_r1_20k.fq',
            'sha256sum hg002_r1_20k.fq',
            'seqkit stats -T -a hg002_r1_20k.fq',
            f'moonwater run-recipe {RECIPE} --input hg002_r1_20k.fq --output qc.json',
        ],
    }
    RECORD_PATH.write_text(json.dumps(record, indent=2, sort_keys=False) + '\n')
    print(f'wrote {SAMPLE_PATH.relative_to(ROOT)} and {RECORD_PATH.relative_to(ROOT)}')


if __name__ == '__main__':
    main()
