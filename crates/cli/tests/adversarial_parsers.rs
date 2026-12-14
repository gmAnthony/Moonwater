//! Deterministic adversarial parser robustness, streaming chunk-boundary invariance,
//! and PHI-safety audit suite across Moonwater format crates and CLI parsers.
//!
//! Covers:
//! - `moonwater-seqio`: pull `FastaReader` / `FastqReader` + `PushSeqDecoder`
//!   (including 1-byte and 7-byte chunk boundaries)
//! - `moonwater-bedio`: `BedReader` (BED3+) and `Genome` (`.chrom.sizes` / `.fa.fai`)
//! - `moonwater-vcfio`: `VcfReader` (VCF 4.x headers & records)
//! - `moonwater-gffio`: `GffReader` (GFF3 & GTF, attributes, `##FASTA`)
//! - `moonwater-mlp-infer`: safetensors headers, huge u64 lengths, misaligned offsets,
//!   NaN/Inf weights & features, malformed TSV & BED4+ inputs, `MlpInferStream`
//! - `moonwater-gzip-decompress`: corrupt DEFLATE, truncated trailers, gzip bombs
//! - `moonwater-cli`: `json::parse_json`, `check_recipe`, `receipt::parse_receipt`
//! - PHI-safety audit asserting error messages never echo injected PHI sentinels.

#![forbid(unsafe_code)]

use moonwater_bedio::{BedReader, BedRecord, Genome, Limits as BedLimits};
use moonwater_bgzf_compress::{compress_to_vec as bgzf_compress_to_vec, Config as BgzfConfig};
use moonwater_cli::check_recipe;
use moonwater_cli::json::parse_json;
use moonwater_cli::receipt::{canonical_recipe_sha256, parse_receipt};
use moonwater_gffio::{
    get_gff3_attribute, get_gtf_attribute, percent_decode_gff3, Format as GffFormat, GffReader,
    GffRecord, Limits as GffLimits,
};
use moonwater_gzip_decompress::{
    decompress as gzip_decompress, Config as GzipConfig, Error as GzipError, Limits as GzipLimits,
};
use moonwater_mlp_infer::{
    infer as mlp_infer, parse_config as parse_mlp_config, Limits as MlpLimits, MlpInferStream,
};
use moonwater_seqio::{
    FastaReader, FastaRecord, FastqReader, FastqRecord, Format as SeqFormat, PushSeqDecoder,
    PushSeqError, ReaderLimits as SeqLimits, Record as SeqRecord,
};
use moonwater_vcfio::{Limits as VcfLimits, VcfReader, VcfRecord};

/// Deterministic SplitMix64 PRNG (zero external dependencies).
#[derive(Clone, Copy)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next_u64() as usize) % upper
        }
    }

    fn fill_bytes(&mut self, buf: &mut [u8]) {
        let mut i = 0;
        while i < buf.len() {
            let word = self.next_u64().to_le_bytes();
            let take = (buf.len() - i).min(8);
            buf[i..i + take].copy_from_slice(&word[..take]);
            i += take;
        }
    }

    fn mutate(&mut self, seed: &[u8], count: usize) -> Vec<u8> {
        let mut out = seed.to_vec();
        if out.is_empty() {
            return out;
        }
        for _ in 0..count {
            let idx = self.next_usize(out.len());
            match self.next_usize(5) {
                0 => out[idx] ^= 1u8 << (self.next_u64() & 7),
                1 => out[idx] = self.next_u64() as u8,
                2 => out[idx] = b'\n',
                3 => out[idx] = b'\t',
                _ => out[idx] = 0x00,
            }
        }
        out
    }
}

// ============================================================================
// 1. moonwater-seqio (FASTA & FASTQ pull + PushSeqDecoder chunk invariance)
// ============================================================================

#[derive(Debug, PartialEq, Eq)]
struct OwnedSeqRecord {
    header: Vec<u8>,
    seq: Vec<u8>,
    qual: Option<Vec<u8>>,
}

fn read_seq_pull(
    format: SeqFormat,
    input: &[u8],
    limits: SeqLimits,
) -> Result<Vec<OwnedSeqRecord>, String> {
    let mut out = Vec::new();
    match format {
        SeqFormat::Fasta => {
            let mut reader = FastaReader::with_limits(input, limits);
            let mut rec = FastaRecord::default();
            while reader
                .read_record(&mut rec)
                .map_err(|e| format!("{:?}", e.kind()))?
            {
                out.push(OwnedSeqRecord {
                    header: rec.header.clone(),
                    seq: rec.seq.clone(),
                    qual: None,
                });
            }
        }
        SeqFormat::Fastq => {
            let mut reader = FastqReader::with_limits(input, limits);
            let mut rec = FastqRecord::default();
            while reader
                .read_record(&mut rec)
                .map_err(|e| format!("{:?}", e.kind()))?
            {
                out.push(OwnedSeqRecord {
                    header: rec.header.clone(),
                    seq: rec.seq.clone(),
                    qual: Some(rec.qual.clone()),
                });
            }
        }
    }
    Ok(out)
}

fn read_seq_push(
    format: SeqFormat,
    input: &[u8],
    limits: SeqLimits,
    chunk_size: usize,
) -> Result<Vec<OwnedSeqRecord>, String> {
    let mut decoder = PushSeqDecoder::with_limits(format, limits);
    let mut out = Vec::new();
    let mut cb = |rec: &SeqRecord| -> Result<(), ()> {
        out.push(OwnedSeqRecord {
            header: rec.header().to_vec(),
            seq: rec.seq().to_vec(),
            qual: rec.qual().map(|q| q.to_vec()),
        });
        Ok(())
    };
    for chunk in input.chunks(chunk_size.max(1)) {
        if let Err(PushSeqError::Seq(e)) = decoder.push(chunk, &mut cb) {
            return Err(format!("{:?}", e.kind()));
        }
    }
    match decoder.finish(&mut cb) {
        Ok(()) => Ok(out),
        Err(PushSeqError::Seq(e)) => Err(format!("{:?}", e.kind())),
        Err(PushSeqError::Callback(())) => unreachable!(),
    }
}

#[test]
fn adversarial_seqio_pull_and_push_chunk_invariance() {
    let mut rng = SplitMix64::new(0x5E01_0A11_BEEF_1001);
    let limits = SeqLimits::new(8192);

    let fasta_seed = b">chr1 first contig\r\nACGTACGT\r\nTTGGCC\n>chr2\nNNNN\n>empty_seq\n\n";
    let fastq_seed = b"@r1 desc\r\nACGTACGT\r\n+r1 desc\r\n!#$%&'()\r\n@r2\nTTAA\n+\nIIII\n";

    // Exact chunk-boundary parity across 1, 3, 7, 64, 4096 byte chunks on valid fixtures.
    for &(fmt, seed) in &[
        (SeqFormat::Fasta, &fasta_seed[..]),
        (SeqFormat::Fastq, &fastq_seed[..]),
    ] {
        let pull = read_seq_pull(fmt, seed, limits).expect("valid seed");
        for chunk in [1usize, 3, 7, 64, 4096] {
            let push = read_seq_push(fmt, seed, limits, chunk).expect("push valid seed");
            assert_eq!(
                push, pull,
                "seqio push/pull mismatch for {fmt:?} chunk={chunk}"
            );
        }
    }

    // Mutated and random adversarial inputs: pull and push (1 B & 7 B) must agree and never panic.
    let seeds: &[(&[u8], SeqFormat)] = &[
        (fasta_seed, SeqFormat::Fasta),
        (fastq_seed, SeqFormat::Fastq),
        (b"", SeqFormat::Fasta),
        (b"", SeqFormat::Fastq),
        (b"\x1f\x8b\x08\x00gzip_magic", SeqFormat::Fasta),
        (b"BZh91AY&SYbzip2", SeqFormat::Fastq),
        (b"\xfd7zXZ\x00xz", SeqFormat::Fasta),
        (b"\x28\xb5\x2f\xfdzstd", SeqFormat::Fastq),
    ];
    for &(seed, fmt) in seeds {
        let pull = read_seq_pull(fmt, seed, limits);
        assert_eq!(read_seq_push(fmt, seed, limits, 1), pull);
        assert_eq!(read_seq_push(fmt, seed, limits, 7), pull);
    }

    for i in 0..200 {
        let fmt = if i % 2 == 0 {
            SeqFormat::Fasta
        } else {
            SeqFormat::Fastq
        };
        let input = if i < 100 {
            let base: &[u8] = if fmt == SeqFormat::Fasta {
                fasta_seed
            } else {
                fastq_seed
            };
            let mut m = rng.mutate(base, 1 + (i % 5));
            if i % 4 == 0 && !m.is_empty() {
                let cut = rng.next_usize(m.len());
                m.truncate(cut);
            }
            m
        } else {
            let len = rng.next_usize(256);
            let mut buf = vec![0u8; len];
            rng.fill_bytes(&mut buf);
            buf
        };
        let pull = read_seq_pull(fmt, &input, limits);
        let push_1 = read_seq_push(fmt, &input, limits, 1);
        let push_7 = read_seq_push(fmt, &input, limits, 7);
        assert_eq!(
            push_1, pull,
            "seqio 1-byte push/pull parity mismatch at case {i}"
        );
        assert_eq!(
            push_7, pull,
            "seqio 7-byte push/pull parity mismatch at case {i}"
        );
    }
}

// ============================================================================
// 2. moonwater-bedio (BED3+ and .chrom.sizes / .fa.fai)
// ============================================================================

#[test]
fn adversarial_bedio_and_genome_tables() {
    let mut rng = SplitMix64::new(0xBED1_0000_CAFE_2002);
    let limits = BedLimits::new(4096, 1000);

    let bed_seed = b"# comment\ntrack name=demo\nbrowser position chr1:1-10\nchr1\t0\t100\tf1\t50\t+\nchr2\t10\t20\n";
    let genome_seed = b"chr1\t248956422\nchr2\t242193529\t250000000\t60\t61\nchrM\t16569\n";

    let edge_beds: &[&[u8]] = &[
        b"",
        b"\n\r\n# only comments\n",
        b"chr1\t20\t10\n",                                     // inverted
        b"chr1\t10\t10\n",                                     // zero-length
        b"chr1\t-5\t10\n",                                     // negative start
        b"chr1\t18446744073709551615\t18446744073709551616\n", // u64 overflow
        b"chr1\t10\n",                                         // too few fields
        b"\t10\t20\n",                                         // empty chrom
        b"chr 1\t10\t20\n",                                    // whitespace in chrom
        b"\x1f\x8b\x08\x00compressed",
    ];

    for &case in edge_beds {
        let mut r = BedReader::with_limits(case, limits);
        let mut rec = BedRecord::default();
        while let Ok(true) = r.read_record(&mut rec) {}
    }

    let edge_genomes: &[&[u8]] = &[
        b"",
        b"# comments only\n",
        b"chr1\t0\n",                    // zero size
        b"chr1\t-10\n",                  // negative
        b"chr1\t18446744073709551616\n", // overflow
        b"chr1\t100\nchr1\t200\n",       // duplicate chrom
        b"chr1\n",                       // single column
        b"\t100\n",                      // empty chrom
        b"\x1f\x8b\x08\x00compressed",
    ];
    for &case in edge_genomes {
        let _ = Genome::from_reader(case, limits);
    }

    for i in 0..250 {
        let input = if i < 125 {
            let base: &[u8] = if i % 2 == 0 { bed_seed } else { genome_seed };
            rng.mutate(base, 1 + (i % 6))
        } else {
            let len = rng.next_usize(300);
            let mut buf = vec![0u8; len];
            rng.fill_bytes(&mut buf);
            buf
        };
        let mut r = BedReader::with_limits(input.as_slice(), limits);
        let mut rec = BedRecord::default();
        while let Ok(true) = r.read_record(&mut rec) {
            let _ = r.current_line();
            let _ = r.current_extra_fields();
        }
        let _ = Genome::from_reader(input.as_slice(), limits);
    }
}

// ============================================================================
// 3. moonwater-vcfio (VCF 4.x headers & records)
// ============================================================================

#[test]
fn adversarial_vcfio_headers_and_records() {
    let mut rng = SplitMix64::new(0x0CF1_0000_DEAD_3003);
    let limits = VcfLimits::new(4096, 1000);

    let vcf_seed = concat!(
        "##fileformat=VCFv4.2\n",
        "##FILTER=<ID=PASS,Description=\"All filters passed\">\n",
        "##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
        "chr1\t100\trs1\tA\tG,T\t50.5\tPASS\tDP=42\tGT:DP\t0/1:42\n",
    )
    .as_bytes();

    let edge_vcfs: &[&[u8]] = &[
        b"",
        b"##fileformat=VCFv4.2\n",
        b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t0\t.\tA\tG\t.\tPASS\t.\n",
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t18446744073709551616\t.\tA\tG\t.\tPASS\t.\n",
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\tNaN\tPASS\t.\n",
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\tinf\tPASS\t.\n",
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\nchr1\t10\t.\tA\tG\t30\tPASS\t.\n",
        b"\x1f\x8b\x08\x00compressed",
    ];
    for &case in edge_vcfs {
        if let Ok(mut r) = VcfReader::with_limits(case, limits) {
            let mut rec = VcfRecord::default();
            while let Ok(true) = r.read_record(&mut rec) {}
        }
    }

    for i in 0..250 {
        let input = if i < 150 {
            let mut m = rng.mutate(vcf_seed, 1 + (i % 6));
            if i % 5 == 0 && !m.is_empty() {
                let cut = rng.next_usize(m.len());
                m.truncate(cut);
            }
            m
        } else {
            let len = rng.next_usize(300);
            let mut buf = vec![0u8; len];
            rng.fill_bytes(&mut buf);
            buf
        };
        if let Ok(mut r) = VcfReader::with_limits(input.as_slice(), limits) {
            let _ = r.header();
            let mut rec = VcfRecord::default();
            while let Ok(true) = r.read_record(&mut rec) {
                let _ = rec.is_pass();
                let _ = r.last_line();
            }
        }
    }
}

// ============================================================================
// 4. moonwater-gffio (GFF3 & GTF records, attributes, ##FASTA)
// ============================================================================

#[test]
fn adversarial_gffio_gff3_and_gtf() {
    let mut rng = SplitMix64::new(0x6FF1_0000_FACE_4004);
    let limits = GffLimits::new(4096, 1000);

    let gff3_seed = concat!(
        "##gff-version 3\n",
        "chr1\tref\tgene\t101\t200\t12.5\t+\t0\tID=g1;Name=Alpha%201;Note=a%3Bb\n",
        "##FASTA\n>chr1\nACGTACGT\n",
    )
    .as_bytes();
    let gtf_seed = concat!(
        "#!genome-build GRCh38\n",
        "chr1\tHAVANA\texon\t101\t200\t.\t-\t2\tgene_id \"ENSG0001\"; transcript_id \"ENST0001\";\n",
    )
    .as_bytes();

    for i in 0..240 {
        let fmt = if i % 2 == 0 {
            GffFormat::Gff3
        } else {
            GffFormat::Gtf
        };
        let input = if i < 140 {
            let base = if fmt == GffFormat::Gff3 {
                gff3_seed
            } else {
                gtf_seed
            };
            rng.mutate(base, 1 + (i % 6))
        } else {
            let len = rng.next_usize(300);
            let mut buf = vec![0u8; len];
            rng.fill_bytes(&mut buf);
            buf
        };
        let mut r = GffReader::with_limits(input.as_slice(), fmt, limits);
        let mut rec = GffRecord::default();
        while let Ok(true) = r.read_record(&mut rec) {
            let _ = rec.len();
            let _ = rec.attribute("ID");
            let _ = rec.attribute("gene_id");
        }
        if let Ok(text) = std::str::from_utf8(&input) {
            let _ = get_gff3_attribute(text, "ID");
            let _ = get_gtf_attribute(text, "gene_id");
            let _ = percent_decode_gff3(text);
        }
    }
}

// ============================================================================
// 5. moonwater-mlp-infer (safetensors, NaN/Inf, malformed TSV & BED4+)
// ============================================================================

fn build_valid_safetensors_f64(weights: &[f64]) -> Vec<u8> {
    let byte_len = weights.len() * 8;
    let header = format!(
        r#"{{"w":{{"dtype":"F64","shape":[1,{}],"data_offsets":[0,{}]}}}}"#,
        weights.len(),
        byte_len
    );
    let mut model = Vec::new();
    model.extend_from_slice(&(header.len() as u64).to_le_bytes());
    model.extend_from_slice(header.as_bytes());
    for &w in weights {
        model.extend_from_slice(&w.to_le_bytes());
    }
    model
}

#[test]
fn adversarial_mlp_infer_safetensors_and_features() {
    let mut rng = SplitMix64::new(0x1110_CAFE_BABE_5005);
    let limits = MlpLimits::default();

    let tsv_cfg = parse_mlp_config(
        br#"{"format":"tsv","layers":[{"type":"linear","weight":"w"}],"outputActivation":"none"}"#,
    )
    .expect("valid tsv cfg");
    let bed_cfg = parse_mlp_config(
        br#"{"format":"bed_values","featureNames":["f1","f2"],"layers":[{"type":"linear","weight":"w"}],"outputActivation":"softmax"}"#,
    )
    .expect("valid bed cfg");

    let valid_model = build_valid_safetensors_f64(&[2.0, 3.0]);
    let valid_tsv = b"sample_id\tf1\tf2\ns1\t1.0\t2.0\n";
    let valid_bed = b"chr1\t0\t10\tf1\t1.0\nchr1\t10\t20\tf2\t2.0\n";

    // Targeted adversarial safetensors headers:
    let mut bad_models: Vec<Vec<u8>> = Vec::new();
    // 1. Empty and truncated header length
    bad_models.push(vec![]);
    bad_models.push(vec![1, 2, 3]);
    // 2. Huge u64 header lengths (u64::MAX, 1 << 60, 1 << 32)
    for huge_len in [u64::MAX, 1u64 << 60, 1u64 << 32, 0u64] {
        let mut m = huge_len.to_le_bytes().to_vec();
        m.extend_from_slice(b"{}");
        bad_models.push(m);
    }
    // 3. Misaligned span / inverted / out-of-bounds / overflow data_offsets
    for bad_header in [
        r#"{"w":{"dtype":"F64","shape":[1,2],"data_offsets":[16,0]}}"#,
        r#"{"w":{"dtype":"F64","shape":[1,2],"data_offsets":[0,15]}}"#,
        r#"{"w":{"dtype":"F64","shape":[1,2],"data_offsets":[0,999999]}}"#,
        r#"{"w":{"dtype":"F64","shape":[1,2],"data_offsets":[0,8]}}"#,
        r#"{"w":{"dtype":"F64","shape":[1000000000,1000000000],"data_offsets":[0,16]}}"#,
        r#"{"w":{"dtype":"BADTYPE","shape":[1,2],"data_offsets":[0,16]}}"#,
        r#"{{{{not valid json"#,
    ] {
        let mut m = (bad_header.len() as u64).to_le_bytes().to_vec();
        m.extend_from_slice(bad_header.as_bytes());
        m.extend_from_slice(&[0u8; 24]);
        bad_models.push(m);
    }
    // Unaligned starting byte offset [1,17] with valid span: must never panic.
    {
        let h = r#"{"w":{"dtype":"F64","shape":[1,2],"data_offsets":[1,17]}}"#;
        let mut m = (h.len() as u64).to_le_bytes().to_vec();
        m.extend_from_slice(h.as_bytes());
        m.extend_from_slice(&[0u8; 24]);
        let _ = mlp_infer(
            m.as_slice(),
            &valid_tsv[..],
            &mut Vec::new(),
            &tsv_cfg,
            &limits,
        );
    }
    // 4. NaN / +Inf / -Inf weights inside valid safetensors layout
    bad_models.push(build_valid_safetensors_f64(&[f64::NAN, 1.0]));
    bad_models.push(build_valid_safetensors_f64(&[f64::INFINITY, 1.0]));
    bad_models.push(build_valid_safetensors_f64(&[f64::NEG_INFINITY, 1.0]));

    for model in &bad_models {
        let mut out = Vec::new();
        assert!(
            mlp_infer(
                model.as_slice(),
                &valid_tsv[..],
                &mut out,
                &tsv_cfg,
                &limits
            )
            .is_err(),
            "adversarial safetensors model unexpectedly succeeded"
        );
    }

    // Header-only 0-sample TSV is valid and produces sample_count == 0.
    {
        let mut out = Vec::new();
        let report = mlp_infer(
            valid_model.as_slice(),
            &b"sample_id\tf1\tf2\n"[..],
            &mut out,
            &tsv_cfg,
            &limits,
        )
        .expect("header-only TSV should succeed with 0 samples");
        assert_eq!(report.sample_count, 0);
    }

    // Targeted malformed TSV & BED4+ feature inputs (NaN, Inf, wrong columns, empty):
    let bad_tsvs: &[&[u8]] = &[
        b"",
        b"sample_id\tf1\tf2\ns1\tNaN\t1.0\n",
        b"sample_id\tf1\tf2\ns1\tinf\t1.0\n",
        b"sample_id\tf1\tf2\ns1\t-Infinity\t1.0\n",
        b"sample_id\tf1\tf2\ns1\t1.0\n",
        b"sample_id\tf1\tf2\ns1\tabc\t2.0\n",
    ];
    for &tsv in bad_tsvs {
        let mut out = Vec::new();
        assert!(
            mlp_infer(valid_model.as_slice(), tsv, &mut out, &tsv_cfg, &limits).is_err(),
            "malformed TSV unexpectedly succeeded"
        );
    }

    let bad_beds: &[&[u8]] = &[
        b"",
        b"chr1\t0\t10\tf1\tNaN\nchr1\t10\t20\tf2\t1.0\n",
        b"chr1\t0\t10\tf1\tinf\nchr1\t10\t20\tf2\t1.0\n",
        b"chr1\t20\t10\tf1\t1.0\nchr1\t10\t20\tf2\t1.0\n",
        b"chr1\t0\t10\tf1\t.\nchr1\t10\t20\tf2\t1.0\n",
    ];
    for &bed in bad_beds {
        let mut out = Vec::new();
        assert!(
            mlp_infer(valid_model.as_slice(), bed, &mut out, &bed_cfg, &limits).is_err(),
            "malformed BED4+ unexpectedly succeeded"
        );
    }

    // Streaming chunk invariance on valid model + features (1-byte & 7-byte chunks vs single-shot).
    let mut single_out = Vec::new();
    mlp_infer(
        valid_model.as_slice(),
        &valid_tsv[..],
        &mut single_out,
        &tsv_cfg,
        &limits,
    )
    .expect("single-shot mlp_infer");
    for chunk in [1usize, 7, 64] {
        let mut stream = MlpInferStream::new(tsv_cfg.clone(), limits);
        for c in valid_model.chunks(chunk) {
            stream.push_model(c).expect("push model");
        }
        stream.end_model().expect("end model");
        for c in valid_tsv.chunks(chunk) {
            stream.push_features(c).expect("push features");
        }
        stream.end_features().expect("end features");
        let (_, stream_out) = stream.finish().expect("finish stream");
        assert_eq!(
            stream_out, single_out,
            "MlpInferStream mismatch at chunk={chunk}"
        );
    }

    // Random SplitMix64 fuzzing on safetensors models, features, and configs.
    for i in 0..160 {
        let model_bytes = if i % 2 == 0 {
            rng.mutate(&valid_model, 1 + (i % 6))
        } else {
            let mut buf = vec![0u8; rng.next_usize(200)];
            rng.fill_bytes(&mut buf);
            buf
        };
        let feat_bytes = if i % 3 == 0 {
            rng.mutate(valid_tsv, 1 + (i % 5))
        } else if i % 3 == 1 {
            rng.mutate(valid_bed, 1 + (i % 5))
        } else {
            let mut buf = vec![0u8; rng.next_usize(200)];
            rng.fill_bytes(&mut buf);
            buf
        };
        let cfg = if i % 3 == 1 { &bed_cfg } else { &tsv_cfg };
        let mut out = Vec::new();
        let _ = mlp_infer(
            model_bytes.as_slice(),
            feat_bytes.as_slice(),
            &mut out,
            cfg,
            &limits,
        );
        let _ = parse_mlp_config(&feat_bytes);
    }
}

// ============================================================================
// 6. moonwater-gzip-decompress (corrupt DEFLATE, trailers, gzip bomb)
// ============================================================================

#[test]
fn adversarial_gzip_decompress_and_bomb_limit() {
    let mut rng = SplitMix64::new(0x621F_B01B_CAFE_6006);
    let cfg = GzipConfig::default();

    // 1. Gzip bomb exceeding max_output_bytes.
    let zeros = vec![0u8; 256 * 1024];
    let (bomb_gz, _) = bgzf_compress_to_vec(&zeros, &BgzfConfig::default()).expect("compress bomb");
    assert!(bomb_gz.len() < 4096, "bomb should compress tightly");
    let mut out = Vec::new();
    let err = gzip_decompress(
        bomb_gz.as_slice(),
        &mut out,
        &cfg,
        &GzipLimits::new(16 * 1024),
    )
    .expect_err("bomb must fail limit check");
    assert!(
        matches!(err, GzipError::OutputTooLarge { .. }),
        "expected OutputTooLarge, got {err:?}"
    );

    // 2. Empty input, truncated trailers, corrupted CRC/ISIZE, trailing garbage.
    let (valid_gz, _) = bgzf_compress_to_vec(b"hello moonwater\n", &BgzfConfig::default())
        .expect("compress sample");
    assert!(gzip_decompress(&[][..], &mut Vec::new(), &cfg, &GzipLimits::new(4096)).is_err());

    for cut in 1..valid_gz.len() {
        let mut dst = Vec::new();
        let _ = gzip_decompress(&valid_gz[..cut], &mut dst, &cfg, &GzipLimits::new(4096));
    }

    let mut bad_crc = valid_gz.clone();
    let n = bad_crc.len();
    bad_crc[n - 8] ^= 0xff;
    assert!(gzip_decompress(
        bad_crc.as_slice(),
        &mut Vec::new(),
        &cfg,
        &GzipLimits::new(4096)
    )
    .is_err());

    let mut trailing_garbage = valid_gz.clone();
    trailing_garbage.extend_from_slice(b"NOT_GZIP");
    assert!(gzip_decompress(
        trailing_garbage.as_slice(),
        &mut Vec::new(),
        &cfg,
        &GzipLimits::new(4096)
    )
    .is_err());

    // 3. Deterministic SplitMix64 random & mutated streams.
    for i in 0..200 {
        let input = if i < 100 {
            rng.mutate(&valid_gz, 1 + (i % 5))
        } else {
            let mut buf = vec![0u8; rng.next_usize(256)];
            rng.fill_bytes(&mut buf);
            if i % 2 == 0 && buf.len() >= 3 {
                buf[0] = 0x1f;
                buf[1] = 0x8b;
                buf[2] = 0x08;
            }
            buf
        };
        let mut dst = Vec::new();
        let _ = gzip_decompress(
            input.as_slice(),
            &mut dst,
            &cfg,
            &GzipLimits::new(64 * 1024),
        );
    }
}

// ============================================================================
// 7. moonwater-cli JSON, recipe, and receipt parsers
// ============================================================================

#[test]
fn adversarial_cli_json_recipe_and_receipt_parsers() {
    let mut rng = SplitMix64::new(0xC110_7E57_BEEF_7007);
    let recipe_seed = include_str!("../../../recipes/filter-and-stats.json");
    let receipt_seed = concat!(
        r#"{"config":{"format":"fasta"},"decompress":null,"inputs":{"input":{"bytes":10,"#,
        r#""sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"}},"#,
        r#""kind":"tool","moonwaterVersion":"0.9.0","output":{"bytes":20,"#,
        r#""sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"},"#,
        r#""schemaVersion":"1","tool":{"id":"moonwater.seq-stats","version":"0.1.0"}}"#,
    );

    assert!(check_recipe(recipe_seed).is_ok());
    assert!(parse_receipt(receipt_seed).is_ok());

    // Deeply nested JSON (must reject cleanly without stack overflow).
    let deep_arrays = format!("{}{}", "[".repeat(512), "]".repeat(512));
    assert!(parse_json(&deep_arrays).is_err());
    let deep_objects = format!(
        "{}{}",
        r#"{"a":"#.repeat(512),
        "1".to_string() + &"}".repeat(512)
    );
    assert!(parse_json(&deep_objects).is_err());

    // Malformed escapes, truncated strings, huge integers, surrogate pairs.
    for bad in [
        "",
        "{",
        r#"{"a": 999999999999999999999999999999}"#,
        r#"{"a": "\uDEAD"}"#,
        r#"{"a": "\u12"}"#,
        r#"{"a": "\x20"}"#,
        r#"{"a": NaN}"#,
        r#"{"a": Infinity}"#,
        r#"{"a": 1,}"#,
        r#"[1, 2, 3"#,
    ] {
        let _ = parse_json(bad);
        let _ = check_recipe(bad);
        let _ = parse_receipt(bad);
        let _ = canonical_recipe_sha256(bad);
    }

    for i in 0..240 {
        let raw = if i < 80 {
            rng.mutate(recipe_seed.as_bytes(), 1 + (i % 6))
        } else if i < 160 {
            rng.mutate(receipt_seed.as_bytes(), 1 + (i % 6))
        } else {
            let mut buf = vec![0u8; rng.next_usize(256)];
            rng.fill_bytes(&mut buf);
            buf
        };
        let text = String::from_utf8_lossy(&raw);
        let _ = parse_json(&text);
        let _ = check_recipe(&text);
        let _ = parse_receipt(&text);
        let _ = canonical_recipe_sha256(&text);
    }
}

// ============================================================================
// 8. PHI-safety audit: error messages must NEVER echo patient/sequence payloads
// ============================================================================

#[test]
fn phi_safety_audit_error_messages_never_echo_sentinels() {
    const PHI_ID: &str = "PATIENT_ID_PHI_SENTINEL_98765";
    const PHI_SEQ: &str = "ACGTACGTACGTACGTACGTACGTACGTACGT";

    let assert_no_phi = |label: &str, err_msg: &str| {
        assert!(
            !err_msg.contains(PHI_ID),
            "PHI LEAK ({label}): error message echoed patient sentinel `{PHI_ID}`: {err_msg}"
        );
        assert!(
            !err_msg.contains(PHI_SEQ),
            "PHI LEAK ({label}): error message echoed sequence sentinel `{PHI_SEQ}`: {err_msg}"
        );
    };

    // 1. FASTA malformed input containing PHI in leading garbage & sequence
    let bad_fasta = format!("{PHI_ID} {PHI_SEQ}\n>ok\nACGT\n");
    let fasta_err = FastaReader::new(bad_fasta.as_bytes())
        .read_record(&mut FastaRecord::default())
        .expect_err("malformed FASTA");
    assert_no_phi("seqio::FastaReader", &fasta_err.to_string());

    let mut push_fa = PushSeqDecoder::new(SeqFormat::Fasta);
    let mut noop = |_r: &SeqRecord| -> Result<(), ()> { Ok(()) };
    if let Err(PushSeqError::Seq(e)) = push_fa.push(bad_fasta.as_bytes(), &mut noop) {
        assert_no_phi("seqio::PushSeqDecoder(FASTA)", &e.to_string());
    }

    // 2. FASTQ malformed input (mismatched quality length + bad plus line with PHI)
    let bad_fastq = format!("@{PHI_ID}\n{PHI_SEQ}\n!{PHI_ID}\nIII\n");
    let fastq_err = FastqReader::new(bad_fastq.as_bytes())
        .read_record(&mut FastqRecord::default())
        .expect_err("malformed FASTQ");
    assert_no_phi("seqio::FastqReader", &fastq_err.to_string());

    // 3. BED malformed input (inverted coordinates & invalid chrom/start containing PHI)
    let bad_bed_1 = format!("{PHI_ID}\t200\t100\t{PHI_SEQ}\n");
    let bed_err_1 = BedReader::new(bad_bed_1.as_bytes())
        .read_record(&mut BedRecord::default())
        .expect_err("inverted BED");
    assert_no_phi("bedio::BedReader(inverted)", &bed_err_1.to_string());

    let bad_bed_2 = format!("{PHI_ID}\t{PHI_SEQ}\t100\n");
    let bed_err_2 = BedReader::new(bad_bed_2.as_bytes())
        .read_record(&mut BedRecord::default())
        .expect_err("invalid BED start");
    assert_no_phi("bedio::BedReader(start)", &bed_err_2.to_string());

    // 4. Genome .chrom.sizes malformed input containing PHI
    let bad_genome = format!("{PHI_ID}\t{PHI_SEQ}\n");
    let genome_err = Genome::from_reader(bad_genome.as_bytes(), BedLimits::default())
        .expect_err("invalid genome size");
    assert_no_phi("bedio::Genome", &genome_err.to_string());

    // 5. VCF malformed input (missing header, invalid POS, invalid QUAL containing PHI)
    let bad_vcf_1 = format!("{PHI_ID}\t{PHI_SEQ}\n");
    let vcf_err_1 = VcfReader::new(bad_vcf_1.as_bytes())
        .err()
        .expect("missing VCF header");
    assert_no_phi("vcfio::VcfReader(header)", &vcf_err_1.to_string());

    let bad_vcf_2 = format!(
        "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n{PHI_ID}\t{PHI_SEQ}\t{PHI_ID}\tA\tG\t.\tPASS\t.\n"
    );
    let mut vcf_r = match VcfReader::new(bad_vcf_2.as_bytes()) {
        Ok(r) => r,
        Err(e) => panic!("expected valid VCF header, got: {e}"),
    };
    let vcf_err_2 = vcf_r
        .read_record(&mut VcfRecord::default())
        .expect_err("invalid VCF POS");
    assert_no_phi("vcfio::VcfReader(pos)", &vcf_err_2.to_string());

    // 6. GFF3 & GTF malformed inputs containing PHI
    let bad_gff3 =
        format!("##gff-version 3\n{PHI_ID}\tsrc\tgene\t{PHI_SEQ}\t200\t.\t+\t.\tID={PHI_ID}\n");
    let gff3_err = GffReader::new(bad_gff3.as_bytes(), GffFormat::Gff3)
        .read_record(&mut GffRecord::default())
        .expect_err("invalid GFF3 start");
    assert_no_phi("gffio::GffReader(GFF3)", &gff3_err.to_string());

    let bad_gtf = format!(
        "{PHI_ID}\tsrc\texon\t200\t100\t.\t+\t.\tgene_id \"{PHI_ID}\"; seq \"{PHI_SEQ}\";\n"
    );
    let gtf_err = GffReader::new(bad_gtf.as_bytes(), GffFormat::Gtf)
        .read_record(&mut GffRecord::default())
        .expect_err("inverted GTF");
    assert_no_phi("gffio::GffReader(GTF)", &gtf_err.to_string());

    // 7. MLP-infer malformed TSV & BED4+ inputs containing PHI in sample_id / chrom / coords / feature cells.
    let valid_model = build_valid_safetensors_f64(&[1.0, 2.0]);
    let tsv_cfg = parse_mlp_config(
        br#"{"format":"tsv","layers":[{"type":"linear","weight":"w"}],"outputActivation":"none"}"#,
    )
    .expect("valid tsv cfg");
    let bad_tsv_cols = format!("sample_id\tf1\tf2\n{PHI_ID}\t{PHI_SEQ}\n");
    let tsv_err = mlp_infer(
        valid_model.as_slice(),
        bad_tsv_cols.as_bytes(),
        &mut Vec::new(),
        &tsv_cfg,
        &MlpLimits::default(),
    )
    .expect_err("wrong TSV column count");
    assert_no_phi("mlp-infer(TSV column mismatch)", &tsv_err.to_string());

    let bad_tsv_val = format!("sample_id\tf1\tf2\n{PHI_ID}\t{PHI_SEQ}\t1.0\n");
    let tsv_val_err = mlp_infer(
        valid_model.as_slice(),
        bad_tsv_val.as_bytes(),
        &mut Vec::new(),
        &tsv_cfg,
        &MlpLimits::default(),
    )
    .expect_err("invalid numeric TSV feature");
    assert_no_phi("mlp-infer(TSV invalid numeric)", &tsv_val_err.to_string());

    let bad_tsv_nan = format!("sample_id\tf1\tf2\n{PHI_ID}\tNaN\t1.0\n");
    let tsv_nan_err = mlp_infer(
        valid_model.as_slice(),
        bad_tsv_nan.as_bytes(),
        &mut Vec::new(),
        &tsv_cfg,
        &MlpLimits::default(),
    )
    .expect_err("NaN TSV feature");
    assert_no_phi("mlp-infer(TSV NaN)", &tsv_nan_err.to_string());

    let bed_cfg = parse_mlp_config(
        br#"{"format":"bed_values","featureNames":["f1","f2"],"layers":[{"type":"linear","weight":"w"}],"outputActivation":"none"}"#,
    )
    .expect("valid bed cfg");
    let bad_bed_mlp = format!("{PHI_ID}\t20\t10\t{PHI_SEQ}\t1.0\n");
    let bed_mlp_err = mlp_infer(
        valid_model.as_slice(),
        bad_bed_mlp.as_bytes(),
        &mut Vec::new(),
        &bed_cfg,
        &MlpLimits::default(),
    )
    .expect_err("inverted BED4+ interval");
    assert_no_phi("mlp-infer(BED4+ inverted)", &bed_mlp_err.to_string());

    let bad_bed_coords = format!("chr1\t{PHI_ID}\t{PHI_SEQ}\tf1\t1.0\n");
    let bed_coords_err = mlp_infer(
        valid_model.as_slice(),
        bad_bed_coords.as_bytes(),
        &mut Vec::new(),
        &bed_cfg,
        &MlpLimits::default(),
    )
    .expect_err("invalid BED4+ start");
    assert_no_phi(
        "mlp-infer(BED4+ invalid start)",
        &bed_coords_err.to_string(),
    );

    let bad_bed_chrom = format!("{PHI_ID} bad\t0\t10\tf1\t1.0\n");
    let bed_chrom_err = mlp_infer(
        valid_model.as_slice(),
        bad_bed_chrom.as_bytes(),
        &mut Vec::new(),
        &bed_cfg,
        &MlpLimits::default(),
    )
    .expect_err("invalid BED4+ chrom");
    assert_no_phi("mlp-infer(BED4+ invalid chrom)", &bed_chrom_err.to_string());
}
