# Real-World Ugly-Data Differential Gauntlet Scorecard

> **Summary:** `28` passed · `0` failed · `0` skipped (total `28` cases).
> **Scope (Constitution Article 2):** Demonstrates Tier 2 component robustness against messy clinical/field file hazards; does **not** establish Tier 3 clinical/diagnostic validation (`scientificValidation: "not-provided"`).

## Reference Tool Versions

- `samtools`: `samtools 1.19.2`
- `bcftools`: `bcftools 1.19`
- `bedtools`: `bedtools v2.31.1`
- `bgzip`: `bgzip (htslib) 1.19`

## Results

| Case | Category | Hazard Tested | Reference | Status | Observed Result |
| --- | --- | --- | --- | --- | --- |
| `UG-01` | CRLF & EOF | FASTA CRLF + missing EOF newline parity | `contract` | **PASS** | LF == CRLF == no-EOF-newline byte-for-byte |
| `UG-02` | CRLF & EOF | FASTQ mixed CRLF R1 + LF/no-EOF-newline R2 pair-check | `contract` | **PASS** | Mixed CRLF R1 + LF/no-EOF-newline R2 synchronized (2 pairs) |
| `UG-03` | CRLF & EOF | CRLF BED3 merge parity against bedtools | `bedtools` | **PASS** | CRLF BED3 matches `bedtools merge` byte-for-byte |
| `UG-04` | CRLF & EOF | CRLF + missing-EOF-newline VCF 4.2 stats | `contract` | **PASS** | CRLF + missing-EOF-newline VCF parsed cleanly (2 SNPs) |
| `UG-05` | CRLF & EOF | CRLF GFF3 + ##FASTA termination projection | `contract` | **PASS** | CRLF GFF3 with ##FASTA termination projected to exact BED6 |
| `UG-06` | CRLF & EOF | CRLF .chrom.sizes tiling | `contract` | **PASS** | CRLF .chrom.sizes tiled into 3 exact windows |
| `UG-07` | BGZF & Gzip | Power-cut mid-block truncated BAM rejected | `samtools` | **PASS** | Truncated BAM rejected fail-closed (exit 2, kind=invalid_gzip; samtools quickcheck rc=56) |
| `UG-08` | BGZF & Gzip | Missing 28-byte BGZF EOF block (lenient vs strict) | `samtools` | **PASS** | Stripped 28-byte BGZF EOF flagged in lenient mode & rejected (missing_bgzf_eof) in strict mode |
| `UG-09` | BGZF & Gzip | Single-byte CRC32 bit-flip inside BGZF BAM rejected | `samtools` | **PASS** | Corrupt BGZF CRC32 rejected fail-closed (exit 2, kind=invalid_gzip) |
| `UG-10` | BGZF & Gzip | Concatenated multi-member .fastq.gz decompression | `gzip` | **PASS** | Concatenated 2-member .fastq.gz read completely (2 records, 12 bases; no silent stop at member 1) |
| `UG-11` | BGZF & Gzip | Power-cut truncated .fastq.gz rejected fail-closed | `gzip` | **PASS** | Truncated .fastq.gz rejected fail-closed (exit 2, kind=invalid_gzip) |
| `UG-12` | VCF Quirks | DRAGEN/Clair3/GATK headers, `*`, `<DEL>`, `<NON_REF>` vs bcftools | `bcftools` | **PASS** | Complex DRAGEN/Clair3/GATK VCF (*, <DEL>, <NON_REF>, ./., missing QUAL) matches bcftools (6 records, 2 samples) |
| `UG-13` | VCF Quirks | Homopolymer/STR left-alignment parity vs bcftools norm | `bcftools` | **PASS** | Tan et al. left-alignment in dinucleotide repeat matches `bcftools norm` exactly (1: GCA->G) |
| `UG-14` | VCF Quirks | UCSC chr1 vs Ensembl 1 contig mismatch rejected fail-closed | `contract` | **PASS** | Silent chr1 vs 1 mismatch caught fail-closed (exit 2, kind=chrom_naming_mismatch) |
| `UG-15` | VCF Quirks | Mixed multiallelic SNP+indel strict site classification | `contract` | **PASS** | Mixed multiallelic SNP+indel site (`A -> G,AT`) strictly excluded from pure SNP filter |
| `UG-16` | BAM & Nanopore | Complex flags, MAPQ 4/5 boundary, 0x100|0x800 precedence vs samtools | `samtools` | **PASS** | All 16 qcPass/qcFail flagstat fields + idxstats match `samtools 1.19.2` identically |
| `UG-17` | BAM & Nanopore | BAM depth with CIGAR deletions & zero-cov targets vs samtools depth | `samtools` | **PASS** | BAM depth with CIGAR deletions + zero-coverage panel matches `samtools depth -a` & `-a -J` |
| `UG-18` | BAM & Nanopore | Nanopore Dorado MM/ML + legacy reverse-strand Mm/Ml pileup | `samtools` | **PASS** | Dorado MM/ML (fwd) + legacy Mm/Ml (rev) projected cleanly (4 BED3+ calls) |
| `UG-19` | BAM & Nanopore | Accidental plain-text SAM rejected fail-closed by bam-stats | `contract` | **PASS** | Plain-text SAM rejected fail-closed by bam-stats (exit 2, kind=invalid_bam_magic) |
| `UG-20` | Clinic Traps | Swapped Illumina R1/R2 mates + truncated R2 caught | `contract` | **PASS** | Swapped mates + truncated R2 caught deterministically (mismatchCount=3, r1Records=3, r2Records=2) |
| `UG-21` | Clinic Traps | Excel-corrupted BED (UTF-8 BOM, spaces, start>end) rejected | `contract` | **PASS** | UTF-8 BOM, space-delimited, and start>end Excel-corrupted BEDs all rejected fail-closed (exit 2) |
| `UG-22` | Clinic Traps | VCF PHI sentinel redaction stays valid in bcftools | `bcftools` | **PASS** | 0 PHI sentinels leaked; redacted VCF parses cleanly in `bcftools stats` |
| `UG-23` | BGZF & Gzip | bgzf-compress output validated by htslib bgzip -t / -dc | `bgzip` | **PASS** | Moonwater BGZF (190 B) verified by `bgzip -t` and round-trips identically |
| `UG-24` | Clinic Traps | PHI-safe error diagnostics never echo read IDs or sequences | `contract` | **PASS** | Malformed FASTQ error JSON contains 0 patient IDs or bases (exit 2, kind=length_mismatch) |
| `UG-25` | BAM & Nanopore | Spliced RNA-seq/cDNA CIGAR `N` intron skip vs samtools depth -J | `samtools` | **PASS** | Spliced CIGAR `3M10N3M` intron skip stays 0-depth even with countDeletions=true (matches `samtools depth -a -J`) |
| `UG-26` | VCF Quirks | Wrapped lowercase soft-masked FASTA normalization vs bcftools norm | `bcftools` | **PASS** | Wrapped lowercase soft-masked FASTA normalized cleanly (mw=1:GCA->G vs bcftools=1:gca->g) |
| `UG-27` | Clinic Traps | Legacy Phred+64 explicit decoding & Phred+33 cross-contamination rejection | `contract` | **PASS** | Explicit Phred+64 yields exact Q40; Phred+33 ASCII '!' rejected fail-closed under Phred+64 (exit 2) |
| `UG-28` | CRLF & EOF | Multi-threaded (--threads 1 == 4) determinism on CRLF FASTQ | `contract` | **PASS** | 400-record CRLF FASTQ produces bit-for-bit identical output across --threads 1 and --threads 4 |
