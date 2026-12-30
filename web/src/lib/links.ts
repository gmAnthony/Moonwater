export const GITHUB_REPO_URL = 'https://github.com/gmAnthony/Moonwater';
export const GITHUB_RELEASES_URL = `${GITHUB_REPO_URL}/releases`;
export const GITHUB_LATEST_RELEASE_URL = `${GITHUB_REPO_URL}/releases/latest`;
export const GITHUB_ACTIONS_URL = `${GITHUB_REPO_URL}/actions`;
export const GITHUB_CI_WORKFLOW_URL = `${GITHUB_REPO_URL}/actions/workflows/ci.yml`;
export const GITHUB_FORMAL_WORKFLOW_URL = `${GITHUB_REPO_URL}/actions/workflows/formal.yml`;
export const GHCR_CONTAINER_URL = `${GITHUB_REPO_URL}/pkgs/container/moonwater`;
export const WORKFLOW_MODULES_URL = `${GITHUB_REPO_URL}/tree/main/examples/workflows`;
export const NPM_WASM_URL = 'https://www.npmjs.com/package/@moonwater/wasm';
export const PYPI_MOONWATER_URL = 'https://pypi.org/project/moonwater/';

export function githubBlobUrl(repoPath: string): string {
  return `${GITHUB_REPO_URL}/blob/main/${repoPath.replace(/^\/+/, '')}`;
}

export function githubTreeUrl(repoPath: string): string {
  return `${GITHUB_REPO_URL}/tree/main/${repoPath.replace(/^\/+/, '').replace(/\/+$/, '')}`;
}

export type SharedFormatCrate = {
  crateName: string;
  repoPath: string;
  summary: string;
  depsNote: string;
  copyFlag?: string;
};

export const SHARED_FORMAT_CRATES: Record<string, SharedFormatCrate> = {
  'moonwater-seqio': {
    crateName: 'moonwater-seqio',
    repoPath: 'crates/seqio',
    summary: 'Zero-dependency streaming FASTA/FASTQ parser and writer (plus PushSeqDecoder).',
    depsNote: '0 external crates',
    copyFlag: '--with-seqio',
  },
  'moonwater-bedio': {
    crateName: 'moonwater-bedio',
    repoPath: 'crates/bedio',
    summary: 'Zero-dependency BED3+ interval and .chrom.sizes / .fa.fai genome-table parser.',
    depsNote: '0 external crates',
    copyFlag: '--with-bedio',
  },
  'moonwater-vcfio': {
    crateName: 'moonwater-vcfio',
    repoPath: 'crates/vcfio',
    summary: 'Zero-dependency streaming VCF 4.x header and record parser.',
    depsNote: '0 external crates',
    copyFlag: '--with-vcfio',
  },
  'moonwater-gffio': {
    crateName: 'moonwater-gffio',
    repoPath: 'crates/gffio',
    summary: 'Zero-dependency streaming GFF3/GTF2 annotation parser.',
    depsNote: '0 external crates',
    copyFlag: '--with-gffio',
  },
  'moonwater-bamio': {
    crateName: 'moonwater-bamio',
    repoPath: 'crates/bamio',
    summary: 'Streaming SAMv1 §4.1/§4.2 BGZF BAM reader + writer with CG:B,I + MM/ML support (reuses ADR-0004 pure-Rust flate2).',
    depsNote: 'flate2 (pure-Rust miniz_oxide + crc32fast)',
  },
  'moonwater-bcfio': {
    crateName: 'moonwater-bcfio',
    repoPath: 'crates/bcfio',
    summary: 'Pure-Rust streaming GA4GH BCFv2.2 binary reader & writer with full IDX dictionary, typed INFO/FORMAT/GT, and BGZF support (reuses moonwater-bamio & ADR-0004 flate2).',
    depsNote: 'flate2 (pure-Rust miniz_oxide + crc32fast)',
  },
};

const TOOL_SHARED_CRATE_IDS: Record<string, readonly string[]> = {
  'moonwater.allele-concordance': [],
  'moonwater.bam-allele-counts': ['moonwater-bamio', 'moonwater-vcfio'],
  'moonwater.bam-cat': ['moonwater-bamio'],
  'moonwater.bam-chimeric': ['moonwater-bamio', 'moonwater-bedio'],
  'moonwater.bam-depth': ['moonwater-bamio', 'moonwater-bedio'],
  'moonwater.bam-filter': ['moonwater-bamio'],
  'moonwater.bam-index': ['moonwater-bamio'],
  'moonwater.bam-mod-pileup': ['moonwater-bamio'],
  'moonwater.bam-redact': ['moonwater-bamio'],
  'moonwater.bam-stats': ['moonwater-bamio'],
  'moonwater.bam-umi-stats': ['moonwater-bamio'],
  'moonwater.bcf-to-vcf': ['moonwater-bcfio', 'moonwater-bamio'],
  'moonwater.bed-complement': ['moonwater-bedio'],
  'moonwater.bed-intersect': ['moonwater-bedio'],
  'moonwater.bed-liftover': ['moonwater-bedio'],
  'moonwater.bed-map': ['moonwater-bedio'],
  'moonwater.bed-merge': ['moonwater-bedio'],
  'moonwater.bed-nuc': ['moonwater-bedio', 'moonwater-seqio'],
  'moonwater.bed-sample': ['moonwater-bedio'],
  'moonwater.bed-slop': ['moonwater-bedio'],
  'moonwater.bed-stats': ['moonwater-bedio'],
  'moonwater.bed-subtract': ['moonwater-bedio'],
  'moonwater.bed-windows': ['moonwater-bedio'],
  'moonwater.bgzf-compress': [],
  'moonwater.chrom-rename': [],
  'moonwater.fasta-index': [],
  'moonwater.fastq-pair-check': ['moonwater-seqio'],
  'moonwater.gff-stats': ['moonwater-gffio'],
  'moonwater.gff-to-bed': ['moonwater-gffio'],
  'moonwater.gzip-decompress': [],
  'moonwater.mlp-infer': [],
  'moonwater.mod-pileup-merge': [],
  'moonwater.redact': ['moonwater-seqio', 'moonwater-bedio', 'moonwater-vcfio'],
  'moonwater.seq-detect': [],
  'moonwater.seq-filter': ['moonwater-seqio'],
  'moonwater.seq-kmer': ['moonwater-seqio'],
  'moonwater.seq-qual': ['moonwater-seqio'],
  'moonwater.seq-revcomp': ['moonwater-seqio'],
  'moonwater.seq-stats': ['moonwater-seqio'],
  'moonwater.seq-trim': ['moonwater-seqio'],
  'moonwater.tabix-index': ['moonwater-bamio'],
  'moonwater.vcf-bed-intersect': ['moonwater-vcfio', 'moonwater-bedio'],
  'moonwater.vcf-concat': ['moonwater-vcfio'],
  'moonwater.vcf-concordance': ['moonwater-vcfio'],
  'moonwater.vcf-filter': ['moonwater-vcfio'],
  'moonwater.vcf-normalize': ['moonwater-vcfio', 'moonwater-seqio'],
  'moonwater.vcf-query': ['moonwater-vcfio'],
  'moonwater.vcf-stats': ['moonwater-vcfio'],
  'moonwater.vcf-to-bcf': ['moonwater-bcfio', 'moonwater-bamio'],
};

export function isRealMoonwaterTool(toolId: string): boolean {
  return toolId.startsWith('moonwater.');
}

export function toolCrateSlug(toolId: string): string | null {
  if (!isRealMoonwaterTool(toolId)) return null;
  return toolId.slice('moonwater.'.length);
}

export function toolSharedCrates(toolId: string): SharedFormatCrate[] {
  const ids = TOOL_SHARED_CRATE_IDS[toolId] ?? [];
  return ids
    .map((id) => SHARED_FORMAT_CRATES[id])
    .filter((item): item is SharedFormatCrate => item !== undefined);
}
