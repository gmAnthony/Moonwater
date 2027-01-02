import { formalProofForTool } from './formalProofs.ts';

export type DifferentialCoverage = {
  readonly reference: string;
  readonly summary: string;
  readonly fuzzed: boolean;
  readonly reportAnchor?: string;
};

export type ToolVerificationProfile = {
  readonly standards: readonly string[];
  readonly differential?: DifferentialCoverage;
  readonly oracle: string;
  readonly streamingInvariant: boolean;
  readonly zeroHostImports: boolean;
};

export type StandardTraceabilityRow = {
  readonly standard: string;
  readonly body: string;
  readonly scope: string;
  readonly verificationMethod: string;
  readonly statusLabel: string;
  readonly statusKind: 'pass' | 'quiet' | 'warn';
  readonly href?: string;
};

export const VERIFICATION_COUNTS = {
  totalTools: 58,
  releasedTools: 44,
  experimentalTools: 14,
  streamingTools: 48,
  differentialStressChecks: 97,
  differentialFuzzChecks: 14500,
  differentialFuzzedTools: 54,
  leanTheorems: 123,
  mlpEquivalenceSuites: 4,
} as const;

export const STANDARDS_TRACEABILITY: readonly StandardTraceabilityRow[] = [
  {
    standard: 'hts-specs (SAMv1, VCF 4.x, BGZF, SAMtags MM/ML)',
    body: 'GA4GH',
    scope: 'BAM stats/depth/allele-counts/mod-pileup, VCF stats/filter/intersect/normalize/concordance, BGZF framing',
    verificationMethod: 'Component goldens, 97/97 live differential checks vs samtools 1.19.2 / bcftools 1.19 / bgzip 1.19 / tabix 1.19, and randomized differential fuzzing',
    statusLabel: 'Tier 2 verified',
    statusKind: 'pass',
    href: '/about/validation/differential',
  },
  {
    standard: 'FIPS 180-4 & SHAVS §6.4 (SHA-256)',
    body: 'NIST',
    scope: 'Zero-dependency SHA-256 digests in moonwater-cli, @moonwater/wasm receipts (ADR-0008), and mlp-infer modelSha256',
    verificationMethod: 'All 5 official NIST FIPS 180-4 example vectors, 1–128 B padding boundaries, and 100×1,000 SHAVS §6.4 Monte Carlo checkpoints on native, WASI, and Node/JS',
    statusLabel: 'Tier 2a verified',
    statusKind: 'pass',
  },
  {
    standard: 'RFC 1951 & RFC 1952 (DEFLATE / GZIP)',
    body: 'IETF',
    scope: 'Pure-Rust gzip-decompress and deterministic bgzf-compress (MTIME=0, OS=255, zero filename metadata)',
    verificationMethod: 'Byte-identical round-trip interop & fuzzing vs bgzip 1.19 and gzip 1.12 plus corrupt-CRC / truncated-stream rejection',
    statusLabel: 'Tier 2 verified',
    statusKind: 'pass',
    href: '/about/validation/differential',
  },
  {
    standard: 'UCSC BED3+/BED6 & Sequence Ontology GFF3 / GTF2',
    body: 'UCSC / SO',
    scope: 'Half-open [start, end) interval algebra (merge, intersect, complement, slop, map, windows, nuc, sample) and 1-based GFF/GTF conversion',
    verificationMethod: 'Lean 4 proofs (IntervalAlgebra.lean, 0 sorry) + live differential & fuzzing vs bedtools v2.31.1',
    statusLabel: 'Tier 2a/2b verified',
    statusKind: 'pass',
    href: '/about/validation/formal',
  },
  {
    standard: 'Tan, Abecasis & Kang (2015) Algorithm 1',
    body: 'Bioinformatics',
    scope: 'Parsimonious, left-aligned VCF variant normalization (moonwater.vcf-normalize)',
    verificationMethod: 'Lean 4 haplotype-preservation & parsimony proofs (VcfNormalize.lean) + live differential & fuzzing vs bcftools norm 1.19',
    statusLabel: 'Tier 2a/2b verified',
    statusKind: 'pass',
    href: '/about/validation/formal',
  },
  {
    standard: 'AMP / CAP NGS Pipeline Guidelines (Roy et al., 2018) & ISO 20397-2',
    body: 'AMP / CAP / ISO',
    scope: 'Installation & Operational Qualification (IQ/OQ), pinned versions, deterministic SHA-256 receipts, PHI-safe diagnostics',
    verificationMethod: 'Executable Lab IQ/OQ conformance harness (validation/tier2b/run_conformance.py --report-md) + offline ADR-0008 receipt checks',
    statusLabel: 'Lab IQ/OQ kit',
    statusKind: 'quiet',
  },
  {
    standard: 'Genome in a Bottle (GIAB HG001–HG007) & SEQC2',
    body: 'NIST / FDA',
    scope: 'Biological truth-set accuracy, assay sensitivity/PPV, and clinical Performance Qualification (PQ)',
    verificationMethod: 'Run locally by the laboratory using moonwater.vcf-concordance and examples/proof-point-end-to-end/ (--giab-dir)',
    statusLabel: 'Lab-owned (Tier 3)',
    statusKind: 'warn',
  },
];

const TOOL_VERIFICATION_PROFILES: Record<string, ToolVerificationProfile> = {
  'moonwater.allele-concordance': {
    standards: ['Moonwater exact-allele-counts-v1', 'Exact u128 rational LOH-aware concordance'],
    differential: {
      reference: 'bcftools gtcheck 1.19',
      summary: 'Exact informative/match site counts & randomized differential fuzzing vs bcftools gtcheck 1.19',
      fuzzed: true,
    },
    oracle: 'Independent pure-Python Fraction oracle + LOH/swap/insufficient/chrom-mismatch goldens + native/WASM byte parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-allele-counts': {
    standards: ['GA4GH SAMv1 §4.2 (BAM)', 'GA4GH VCF 4.x'],
    differential: {
      reference: 'samtools mpileup 1.19.2',
      summary: 'Exact allele/strand/indel depth parity & randomized differential fuzzing vs samtools 1.19.2',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-cat': {
    standards: ['GA4GH SAMv1 §4.1 (BGZF)', 'GA4GH SAMv1 §4.2 (BAM)', 'moonwater-stream-v2'],
    differential: {
      reference: 'samtools cat 1.19.2',
      summary: 'Exact header/record concatenation parity, quickcheck compliance & randomized fuzzing vs samtools cat 1.19.2',
      fuzzed: true,
    },
    oracle: 'Independent Python BGZF/BAM oracle (validation/bam-cat/verify_reference.py) + live samtools cat & moonwater-stream-v2 WASM parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-chimeric': {
    standards: ['GA4GH SAMv1 §4.2 (BAM)', 'GA4GH SAMv1 SA:Z', 'UCSC BED3+'],
    differential: {
      reference: 'samtools view 1.19.2',
      summary: 'SA:Z: chimeric read extraction & gene-pair clustering verified with randomized fuzzing vs samtools view 1.19.2',
      fuzzed: true,
    },
    oracle: 'Independent Python SA:Z oracle + shuffled-order invariance + live samtools view compliance + native/WASM parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-depth': {
    standards: ['GA4GH SAMv1 §4.2 (BAM)', 'UCSC BED3+'],
    differential: {
      reference: 'samtools depth 1.19.2',
      summary: 'Exact target depth/CIGAR D-span parity & randomized differential fuzzing vs samtools depth 1.19.2',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-filter': {
    standards: ['GA4GH SAMv1 §4.1 (BGZF)', 'GA4GH SAMv1 §4.2 (BAM)'],
    differential: {
      reference: 'samtools view 1.19.2',
      summary: 'Live differential samtools view (-f/-F/-x/regions), quickcheck parity & randomized fuzzing verified',
      fuzzed: true,
    },
    oracle: 'Live samtools 1.19.2 quickcheck/view differential verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-index': {
    standards: ['GA4GH SAMv1 §4.1 (BGZF)', 'GA4GH SAMv1 §5.2 (.bai)', 'GA4GH CSIv1 (.csi)'],
    differential: {
      reference: 'samtools index 1.19.2',
      summary: 'Byte-for-byte .bai parity, .csi region-query & idxstats equivalence + randomized fuzzing vs samtools index 1.19.2',
      fuzzed: true,
    },
    oracle: 'Independent Python SAMv1/CSIv1 oracle (validation/bam-index/verify_reference.py) + live samtools index & moonwater-stream-v1 WASM parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-mod-pileup': {
    standards: ['GA4GH SAMv1 §4.2 (BAM)', 'GA4GH SAMtags MM/ML'],
    oracle: 'Independent Python SAMtags MM/ML oracle + 1,024-probe end-to-end proof point',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-redact': {
    standards: ['GA4GH SAMv1 §4.1 (BGZF)', 'GA4GH SAMv1 §4.2 (BAM)', 'Non-cryptographic scrambler'],
    differential: {
      reference: 'samtools 1.19.2',
      summary: 'Valid BGZF BAM round-trip, flagstat preservation & randomized fuzzing verified via samtools quickcheck/view with zero surviving PHI sentinels',
      fuzzed: true,
    },
    oracle: 'Live samtools quickcheck/view + PHI-sentinel scrubbing verifier + native/WASM parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-stats': {
    standards: ['GA4GH SAMv1 §1.4 & §4.2 (BAM)'],
    differential: {
      reference: 'samtools flagstat / idxstats 1.19.2',
      summary: 'Exact 32/32 flagstat & idxstats counter parity + randomized fuzzing vs samtools 1.19.2',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-umi-stats': {
    standards: ['GA4GH SAMv1 §4.2 (BAM)', 'SAMtags RX/MI UMI tags'],
    differential: {
      reference: 'samtools view 1.19.2 + Python oracle',
      summary: 'Randomized differential fuzzing + 90-case oracle across RX/MI/auto, coord_and_tag, duplex recovery & exact u128 ratios',
      fuzzed: true,
    },
    oracle: 'Independent Python + samtools view oracle (validation/bam-umi-stats/verify_reference.py) + WASM parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bcf-to-vcf': {
    standards: ['GA4GH BCFv2.2', 'GA4GH VCF 4.x', 'GA4GH SAMv1 §4.1 (BGZF)'],
    differential: {
      reference: 'bcftools 1.19 view -Ob / -Ov',
      summary: 'Bidirectional live bcftools 1.19 differential parity, randomized fuzzing & deterministic --threads 1 == 4 verified',
      fuzzed: true,
    },
    oracle: 'Live bcftools 1.19 bidirectional differential verifier + native/WASM chunk-invariant parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.vcf-to-bcf': {
    standards: ['GA4GH VCF 4.x', 'GA4GH BCFv2.2', 'GA4GH SAMv1 §4.1 (BGZF)'],
    differential: {
      reference: 'bcftools 1.19 view -Ov',
      summary: 'Bidirectional live bcftools 1.19 differential parity, randomized fuzzing & deterministic --threads 1 == 4 verified',
      fuzzed: true,
    },
    oracle: 'Live bcftools 1.19 bidirectional differential verifier + native/WASM chunk-invariant parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bed-complement': {
    standards: ['UCSC BED3+', 'Half-open [start, end)'],
    differential: {
      reference: 'bedtools complement v2.31.1',
      summary: 'Exact genome-order complement parity & randomized fuzzing vs bedtools v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + Lean 4 IntervalAlgebra.lean specification proofs',
    streamingInvariant: false,
    zeroHostImports: true,
  },
  'moonwater.bed-intersect': {
    standards: ['UCSC BED3+', 'Half-open [start, end)'],
    differential: {
      reference: 'bedtools intersect v2.31.1',
      summary: 'Exact keep-a/exclude-a/symmetric intersect parity & randomized fuzzing vs bedtools v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: false,
    zeroHostImports: true,
  },
  'moonwater.bed-liftover': {
    standards: ['UCSC .chain', 'UCSC BED3+', 'Exact u128 base-10 minMatch (ADR-0019)'],
    oracle: 'Independent Python exact-rational (Fraction) UCSC .chain oracle + 300 randomized checks',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bed-map': {
    standards: ['UCSC BED3+', 'Exact base-10 / rational arithmetic'],
    differential: {
      reference: 'bedtools map v2.31.1',
      summary: 'Exact cell aggregate parity (count, sum, mean, median, min, max) & randomized fuzzing vs bedtools map v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bed-merge': {
    standards: ['UCSC BED3+', 'Half-open [start, end)'],
    differential: {
      reference: 'bedtools merge v2.31.1',
      summary: 'Exact byte-for-byte merge parity & randomized fuzzing vs bedtools v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + Lean 4 IntervalAlgebra.lean specification proofs',
    streamingInvariant: false,
    zeroHostImports: true,
  },
  'moonwater.bed-nuc': {
    standards: ['UCSC BED3+', 'NCBI FASTA'],
    differential: {
      reference: 'bedtools nuc v2.31.1',
      summary: 'Exact shared nucleotide-composition cell parity & randomized fuzzing vs bedtools nuc v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bed-sample': {
    standards: ['UCSC BED3+', 'Deterministic SplitMix64'],
    differential: {
      reference: 'bedtools sample v2.31.1',
      summary: 'Subset cardinality, distinct membership & deterministic repeatability verified with randomized fuzzing vs bedtools sample v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bed-slop': {
    standards: ['UCSC BED3+ / BED6', 'Half-open [start, end)'],
    differential: {
      reference: 'bedtools slop v2.31.1',
      summary: 'Exact clamped/strand-aware slop parity & randomized fuzzing vs bedtools v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + Lean 4 IntervalAlgebra.lean specification proofs',
    streamingInvariant: false,
    zeroHostImports: true,
  },
  'moonwater.bed-stats': {
    standards: ['UCSC BED3+', 'Half-open [start, end)'],
    differential: {
      reference: 'bedtools merge v2.31.1',
      summary: 'Exact genome-wide & per-contig union-coverage parity + randomized fuzzing vs bedtools merge v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: false,
    zeroHostImports: true,
  },
  'moonwater.bed-subtract': {
    standards: ['UCSC BED3+', 'Half-open [start, end)', 'Exact u128 union minOverlapFraction (ADR-0033)'],
    differential: {
      reference: 'bedtools subtract v2.31.1',
      summary: 'Exact byte-for-byte trim and remove_entire parity & randomized fuzzing vs bedtools subtract v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python exact-rational oracle (validation/bed-subtract/verify_reference.py) + live bedtools subtract & moonwater-stream-v1 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bed-windows': {
    standards: ['UCSC BED3+', '.chrom.sizes / FASTA .fai'],
    differential: {
      reference: 'bedtools makewindows v2.31.1',
      summary: 'Exact byte-for-byte tiling/named/gapped window parity & randomized fuzzing vs bedtools makewindows v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: false,
    zeroHostImports: true,
  },
  'moonwater.bgzf-compress': {
    standards: ['GA4GH SAMv1 §4.1 (BGZF)', 'IETF RFC 1951 / 1952'],
    differential: {
      reference: 'bgzip 1.19 & gzip 1.12',
      summary: 'Exact round-trip validation (`bgzip -t/-dc`, `gzip -dc`) & randomized fuzzing vs bgzip 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + deterministic header/EOF checks',
    streamingInvariant: false,
    zeroHostImports: true,
  },
  'moonwater.chrom-rename': {
    standards: ['UCSC BED / VCF / GFF3', 'Contig alias map'],
    differential: {
      reference: 'bcftools annotate --rename-chrs 1.19',
      summary: 'VCF contig header & record renaming verified with randomized fuzzing vs bcftools annotate 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.fasta-index': {
    standards: ['GA4GH SAMtools .fai TSV', 'NCBI FASTA'],
    differential: {
      reference: 'samtools faidx 1.19.2',
      summary: 'Exact byte-for-byte 5-column .fai parity & randomized LF/CRLF fuzzing vs samtools faidx 1.19.2',
      fuzzed: true,
    },
    oracle: 'Independent Python .fai oracle (validation/fasta-index/verify_reference.py) + live samtools faidx & moonwater-stream-v1 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.fastq-pair-check': {
    standards: ['Cock et al. (2010) FASTQ'],
    differential: {
      reference: 'seqkit pair v2.3.0',
      summary: 'Casava 1.8 mate-pair synchronization & mismatch detection verified with randomized fuzzing vs seqkit pair v2.3.0',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.gff-stats': {
    standards: ['Sequence Ontology GFF3', 'Ensembl GTF2'],
    differential: {
      reference: 'gffread -E 0.12.7',
      summary: 'GTF exon/CDS feature counts and contig inventory verified with randomized fuzzing vs gffread -E 0.12.7',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: false,
    zeroHostImports: true,
  },
  'moonwater.gff-to-bed': {
    standards: ['Sequence Ontology GFF3', 'UCSC BED3 / BED6'],
    differential: {
      reference: 'bedtools merge v2.31.1',
      summary: 'Exact 1-based-to-0-based BED6 interoperability & randomized fuzzing verified against bedtools merge v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: false,
    zeroHostImports: true,
  },
  'moonwater.gzip-decompress': {
    standards: ['IETF RFC 1951 / 1952', 'GA4GH SAMv1 §4.1 (BGZF)'],
    differential: {
      reference: 'bgzip 1.19 & gzip 1.12',
      summary: 'Exact multi-member GZIP/BGZF decompression & randomized fuzzing vs bgzip 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + corrupt-CRC / truncation rejection tests',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.mlp-infer': {
    standards: ['Safetensors F32 / F64', 'NIST FIPS 180-4 (modelSha256)'],
    differential: {
      reference: 'High-dim IEEE-754 f64 oracle (4/4 suites, 71 samples)',
      summary: '4/4 high-dim MLP equivalence suites (max |Δlogit| ≤ 4.99e-7, 0 argmax flips, 100% CLI==WASM parity)',
      fuzzed: false,
    },
    oracle: 'Independent Python f64 numerical oracle + NIST FIPS 180-4 / SHAVS SHA-256 tests',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.mod-pileup-merge': {
    standards: ['UCSC BED3+ (bam-mod-pileup 8-col)', 'Exact Commutative Monoid (ADR-0018)'],
    oracle: 'Independent Python Decimal ROUND_HALF_EVEN monoid oracle + 9-batch intraoperative streaming benchmark',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.redact': {
    standards: ['FASTA / FASTQ / BED / VCF 4.x', 'Non-cryptographic scrambler'],
    differential: {
      reference: 'seqkit v2.3.0, bedtools v2.31.1, bcftools 1.19',
      summary: 'Exact downstream grammar, geometry parity & randomized fuzzing verified under seqkit, bedtools, and bcftools',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + sentinel-scrubbing tests',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.seq-detect': {
    standards: ['NCBI FASTA', 'Cock et al. (2010) FASTQ'],
    differential: {
      reference: 'seqkit stats -T v2.3.0',
      summary: 'FASTA/FASTQ format sniffing verified with randomized fuzzing vs seqkit stats -T v2.3.0',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: false,
    zeroHostImports: true,
  },
  'moonwater.seq-filter': {
    standards: ['NCBI FASTA', 'Cock et al. (2010) FASTQ'],
    differential: {
      reference: 'seqkit seq v2.3.0',
      summary: 'Exact byte-for-byte FASTA/FASTQ filter parity & randomized fuzzing vs seqkit v2.3.0',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.seq-kmer': {
    standards: ['NCBI FASTA', 'Cock et al. (2010) FASTQ'],
    differential: {
      reference: 'jellyfish 2.3.1',
      summary: 'Canonical k-mer counts (k=3,5,7, skipping ambiguous bases) verified with randomized fuzzing vs jellyfish 2.3.1',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.seq-qual': {
    standards: ['Cock et al. (2010) Phred+33 / Phred+64'],
    differential: {
      reference: 'seqkit stats v2.3.0',
      summary: 'Exact Q20/Q30/length parity & randomized fuzzing vs seqkit v2.3.0',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.seq-revcomp': {
    standards: ['IUPAC-IUBMB DNA/RNA', 'FASTA / FASTQ'],
    differential: {
      reference: 'seqkit seq -r -p v2.3.0',
      summary: 'Exact byte-for-byte IUPAC revcomp parity & randomized fuzzing vs seqkit v2.3.0',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.seq-stats': {
    standards: ['NCBI FASTA', 'Cock et al. (2010) FASTQ'],
    differential: {
      reference: 'seqkit stats v2.3.0',
      summary: 'Exact count/N50/GC% parity & randomized fuzzing vs seqkit v2.3.0',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + Lean 4 ParallelMonoid.lean specification proofs',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.seq-trim': {
    standards: ['Mott quality trimming', 'Cock et al. (2010) FASTQ'],
    differential: {
      reference: 'cutadapt 4.4 & fastp 0.23.4',
      summary: '3\'-adapter/Mott Q20 trimming and poly-G tail removal verified byte-for-byte with randomized fuzzing vs cutadapt 4.4 & fastp 0.23.4',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.tabix-index': {
    standards: ['GA4GH Tabix v1 (.tbi)', 'CSIv1 (.csi)', 'BGZF Virtual Offsets (ADR-0033)'],
    differential: {
      reference: 'htslib tabix 1.19',
      summary: 'Exact .tbi/.csi header parity & randomized live tabix region-query round-trips verified vs htslib tabix 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python TBI/CSI verifier (validation/tabix-index/verify_reference.py) + live tabix 1.19 query equivalence & moonwater-stream-v1 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.vcf-bed-intersect': {
    standards: ['GA4GH VCF 4.x REF-span', 'UCSC BED3+'],
    differential: {
      reference: 'bcftools view -R 1.19',
      summary: 'Exact REF-span keep/exclude parity & randomized fuzzing vs bcftools 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.vcf-concat': {
    standards: ['GA4GH VCF 4.x', 'moonwater-stream-v2 variadic ports (ADR-0026/ADR-0033)'],
    differential: {
      reference: 'bcftools concat 1.19',
      summary: 'Exact byte-for-byte multi-shard concatenation parity & randomized fuzzing vs bcftools concat 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python shard oracle (validation/vcf-concat/verify_reference.py) + live bcftools concat 1.19 & moonwater-stream-v2 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.vcf-concordance': {
    standards: ['GA4GH VCF 4.x', 'Exact site/genotype set metrics'],
    differential: {
      reference: 'bcftools isec -c none 1.19',
      summary: 'Exact-allele TP/FP/FN counts verified with randomized fuzzing vs bcftools isec -c none 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + GIAB/clinical proof-point integration',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.vcf-filter': {
    standards: ['GA4GH VCF 4.x', 'Exact base-10 QUAL'],
    differential: {
      reference: 'bcftools view 1.19',
      summary: 'Exact PASS/biallelic/contig parity & randomized fuzzing vs bcftools 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.vcf-normalize': {
    standards: ['Tan et al. (2015) Alg. 1', 'GA4GH VCF 4.x'],
    differential: {
      reference: 'bcftools norm 1.19',
      summary: 'Exact 13/13 tuple normalization parity & randomized fuzzing vs bcftools norm 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + Lean 4 VcfNormalize.lean specification proofs',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.vcf-query': {
    standards: ['GA4GH VCF 4.x', 'Explicit structured TSV column selectors (ADR-0033)'],
    differential: {
      reference: 'bcftools query 1.19',
      summary: 'Exact long/wide TSV extraction parity & randomized multi-sample fuzzing vs bcftools query 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python TSV oracle (validation/vcf-query/verify_reference.py) + live bcftools query 1.19 & moonwater-stream-v1 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.vcf-stats': {
    standards: ['GA4GH VCF 4.x'],
    differential: {
      reference: 'bcftools stats 1.19',
      summary: 'Exact record/sample/multiallelic/indel/TiTv parity & randomized fuzzing vs bcftools 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python reference verifier + native/WASM byte-identical parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-time-slice': {
    standards: ['GA4GH SAMv1 §4.2', 'RFC 3339 / ISO-8601 UTC (ADR-0036)'],
    differential: {
      reference: 'samtools 1.19.2 view + Python RFC 3339 oracle',
      summary: 'Exact half-open st:Z: timestamp slicing & @RG DT: run-start resolution verified with randomized fuzzing via samtools quickcheck/view',
      fuzzed: true,
    },
    oracle: 'Independent Python RFC 3339 oracle (validation/bam-time-slice/verify_reference.py) + moonwater-stream-v1 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-longread-qc': {
    standards: ['GA4GH SAMv1 §4.2', 'UCSC BED3+ (ADR-0036)'],
    differential: {
      reference: 'samtools 1.19.2 view -F 0x900 + BED overlap oracle',
      summary: 'Exact hybrid-histogram N50/N90, HP/PS phasing counts, and adaptive-sampling BED enrichment verified with randomized fuzzing vs samtools',
      fuzzed: true,
    },
    oracle: 'Independent Python long-read QC oracle (validation/bam-longread-qc/verify_reference.py) + moonwater-stream-v1 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.vcf-phase-stats': {
    standards: ['GA4GH VCF 4.2/4.3 FORMAT/GT & FORMAT/PS (ADR-0036)'],
    differential: {
      reference: 'bcftools query 1.19 + Python phase-block oracle',
      summary: 'Exact diploid het classification, FORMAT/PS phase-block spans, and N50/NG50 verified with randomized fuzzing vs bcftools query 1.19',
      fuzzed: true,
    },
    oracle: 'Independent Python phase-block oracle (validation/vcf-phase-stats/verify_reference.py) + moonwater-stream-v1 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.mod-pileup-to-features': {
    standards: ['UCSC BED4+/BED5', 'Exact u64/u128 coverage-weighted beta projection (ADR-0037)'],
    differential: {
      reference: 'bedtools intersect v2.31.1 + Python exact-Fraction oracle',
      summary: 'Exact probe overlap & weighted_beta / binary_call projection verified with randomized fuzzing vs bedtools intersect v2.31.1',
      fuzzed: true,
    },
    oracle: 'Independent Python exact-Fraction oracle (validation/mod-pileup-to-features/verify_reference.py) + Null-Control Gauntlet + moonwater-stream-v1 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-bin-counts': {
    standards: ['GA4GH SAMv1 §4.2 (BAM)', 'UCSC BED3+ (ADR-0037)'],
    differential: {
      reference: 'samtools 1.19.2 + bedtools intersect v2.31.1 + Python BAM fragment oracle',
      summary: 'Exact fixed-window read counts, proper-pair fragment midpoint binning, and cfDNA short/long fragment summaries verified with randomized fuzzing vs samtools & bedtools',
      fuzzed: true,
    },
    oracle: 'Independent Python BAM bin & cfDNA oracle (validation/bam-bin-counts/verify_reference.py) + Null-Control Gauntlet + moonwater-stream-v1 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.linear-infer': {
    standards: ['Safetensors v1 + FIPS 180-4 SHA-256', 'Masked linear/logistic/softmax & Lawson–Hanson NNLS (ADR-0037)'],
    differential: {
      reference: 'Python stdlib masked linear/softmax & Lawson–Hanson NNLS oracle',
      summary: 'Masked linear/logistic/softmax, abstention gates, and Lawson–Hanson NNLS KKT optimality verified with randomized fuzzing',
      fuzzed: true,
    },
    oracle: 'Independent Python reference oracle (validation/linear-infer/verify_reference.py) + BYOW exporter roundtrip + Null-Control Gauntlet + Constant-Sensitivity Ledger + moonwater-stream-v1 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-merge': {
    standards: ['GA4GH SAMv1 §1.3 & §4.2 (BAM)', 'SAMv1 §4.1 (BGZF)', 'Deterministic k-way merge (ADR-0038)'],
    differential: {
      reference: 'samtools merge 1.19.2',
      summary: 'Coordinate & queryname natural k-way merge parity, multi-pass fan-in invariance, and randomized differential fuzzing vs samtools merge 1.19.2',
      fuzzed: true,
    },
    oracle: 'Independent Python oracle + live samtools merge 1.19.2 (validation/bam-merge/verify_reference.py) + demand-paged OPFS merge WASM parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.bam-sort': {
    standards: ['GA4GH SAMv1 §1.3 & §4.2 (BAM)', 'SAMv1 §4.1 (BGZF)', 'Bounded-spill external merge sort (ADR-0038)'],
    differential: {
      reference: 'samtools sort 1.19.2',
      summary: 'Coordinate & queryname natural sort parity, spill-budget/fan-in/thread byte invariance, and randomized differential fuzzing vs samtools sort 1.19.2',
      fuzzed: true,
    },
    oracle: 'Independent Python oracle + live samtools sort 1.19.2 (validation/bam-sort/verify_reference.py) + browser OPFS spill-sort parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
  'moonwater.tree-infer': {
    standards: ['Safetensors v1 + FIPS 180-4 SHA-256', 'Frozen axis-aligned GBDT & random-forest inference (ADR-0039)'],
    differential: {
      reference: 'Python stdlib axis-aligned tree-ensemble oracle',
      summary: 'Exact le/lt/per_node split boundary semantics, default_left NA routing, scalar/vector leaves, and 5-gate abstention verified with randomized fuzzing',
      fuzzed: true,
    },
    oracle: 'Independent Python reference oracle (validation/tree-infer/verify_reference.py) + XGBoost/LightGBM/sklearn BYOW exporter roundtrip + Null-Control Gauntlet + Constant-Sensitivity Ledger + moonwater-stream-v1 parity',
    streamingInvariant: true,
    zeroHostImports: true,
  },
};

export function verificationProfileForTool(toolId: string): ToolVerificationProfile | undefined {
  return TOOL_VERIFICATION_PROFILES[toolId];
}

export type ToolVerificationTag = {
  readonly label: string;
  readonly detail: string;
};

export function verificationTagsForTool(toolId: string): ToolVerificationTag[] {
  const profile = verificationProfileForTool(toolId);
  if (!profile) return [];
  const tags: ToolVerificationTag[] = [];
  if (formalProofForTool(toolId)) {
    tags.push({
      label: 'Lean 4',
      detail: 'Machine-checked Lean 4 specification proofs (0 sorry, Tier 2a).',
    });
  }
  if (profile.differential) {
    tags.push({
      label: profile.differential.fuzzed ? 'Diff + Fuzz' : 'Diff',
      detail: profile.differential.summary,
    });
  } else {
    tags.push({
      label: 'Oracle',
      detail: profile.oracle,
    });
  }
  if (profile.streamingInvariant) {
    tags.push({
      label: 'Stream',
      detail: 'Streaming WASM ABI verified chunk-boundary invariant (1 B to 64 KiB) with 0 host imports.',
    });
  }
  return tags;
}

export function allProfiledToolIds(): string[] {
  return Object.keys(TOOL_VERIFICATION_PROFILES).sort();
}
