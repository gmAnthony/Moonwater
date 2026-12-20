//! Deterministic adversarial parser fuzzing and PHI-safety audit suite for all
//! 9 Tier A `0.1.0` experimental microtools in Project Moonwater.
//!
//! Covers:
//! - GA4GH BCFv2.2: `moonwater.bcf-to-vcf@0.1.0`, `moonwater.vcf-to-bcf@0.1.0`
//! - BGZF SAMv1 BAM: `moonwater.bam-filter@0.1.0`, `moonwater.bam-redact@0.1.0`,
//!   `moonwater.bam-umi-stats@0.1.0`, `moonwater.bam-chimeric@0.1.0`
//! - Tabular / JSON multi-input tools: `moonwater.bed-liftover@0.1.0`,
//!   `moonwater.mod-pileup-merge@0.1.0`, `moonwater.allele-concordance@0.1.0`
//! - PHI-safety audit asserting malformed inputs across all 9 tools fail closed
//!   with `EXIT_INPUT` (`2`) and never echo injected PHI sentinels in
//!   `CliError::message` or `CliError::to_json()`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io::{BufRead, Cursor};

use moonwater_cli::{find_tool, run_tool, run_tool_multi, CliError, ExecLimits, EXIT_INPUT};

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
            match self.next_usize(7) {
                0 => out[idx] ^= 1u8 << (self.next_u64() & 7),
                1 => out[idx] = self.next_u64() as u8,
                2 => out[idx] = 0xff,
                3 => out[idx] = 0x00,
                4 => out[idx] = b'\n',
                5 => out[idx] = b'\t',
                _ => out[idx] = 0x80,
            }
        }
        out
    }

    fn mutate_and_maybe_truncate(&mut self, seed: &[u8], count: usize, iter: usize) -> Vec<u8> {
        let mut m = self.mutate(seed, count);
        if iter.is_multiple_of(4) && !m.is_empty() {
            let cut = self.next_usize(m.len());
            m.truncate(cut);
        } else if iter.is_multiple_of(7) && !m.is_empty() {
            let extra_len = 1 + self.next_usize(16);
            let start = m.len();
            m.resize(start + extra_len, 0);
            self.fill_bytes(&mut m[start..]);
        }
        m
    }
}

fn fuzz_limits() -> ExecLimits {
    ExecLimits {
        max_record_bytes: 64 * 1024,
        max_line_bytes: 64 * 1024,
        max_records: 10_000,
        max_input_bytes: 2 * 1024 * 1024,
        max_output_bytes: 2 * 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        ..ExecLimits::default()
    }
}

fn run_single(tool_spec: &str, config: &[u8], input: &[u8]) -> Result<Vec<u8>, Box<CliError>> {
    let tool =
        find_tool(tool_spec).unwrap_or_else(|e| panic!("missing tool {tool_spec}: {}", e.message));
    let mut out = Vec::new();
    run_tool(tool, config, Cursor::new(input), &mut out, &fuzz_limits()).map_err(Box::new)?;
    Ok(out)
}

fn run_multi(
    tool_spec: &str,
    config: &[u8],
    ports: &[(&str, &[u8])],
) -> Result<Vec<u8>, Box<CliError>> {
    let tool =
        find_tool(tool_spec).unwrap_or_else(|e| panic!("missing tool {tool_spec}: {}", e.message));
    let mut map: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
    for &(name, bytes) in ports {
        map.insert(name.to_string(), Box::new(Cursor::new(bytes.to_vec())));
    }
    let mut out = Vec::new();
    run_tool_multi(tool, config, &mut map, &mut out, &fuzz_limits()).map_err(Box::new)?;
    Ok(out)
}

fn bgzf_compress(raw: &[u8]) -> Vec<u8> {
    // Use level 1 via the registered CLI tool for fast, deterministic BGZF framing.
    run_single(
        "moonwater.bgzf-compress@1.0.0",
        br#"{"format":"bgzf","compressionLevel":1}"#,
        raw,
    )
    .expect("moonwater.bgzf-compress@1.0.0 must compress in-memory payloads")
}

// ============================================================================
// Binary builders for minimal SAMv1 BAM and GA4GH BCFv2.2 payloads
// ============================================================================

fn encode_bam_seq(bases: &[u8]) -> Vec<u8> {
    let mut packed = Vec::with_capacity(bases.len().div_ceil(2));
    let nibble = |b: u8| -> u8 {
        match b.to_ascii_uppercase() {
            b'=' => 0,
            b'A' => 1,
            b'C' => 2,
            b'M' => 3,
            b'G' => 4,
            b'R' => 5,
            b'S' => 6,
            b'V' => 7,
            b'T' => 8,
            b'W' => 9,
            b'Y' => 10,
            b'H' => 11,
            b'K' => 12,
            b'D' => 13,
            b'B' => 14,
            _ => 15,
        }
    };
    for pair in bases.chunks(2) {
        let hi = nibble(pair[0]);
        let lo = if pair.len() == 2 { nibble(pair[1]) } else { 0 };
        packed.push((hi << 4) | lo);
    }
    packed
}

fn append_bam_header(buf: &mut Vec<u8>, header_text: &[u8], refs: &[(&[u8], u32)]) {
    buf.extend_from_slice(b"BAM\x01");
    buf.extend_from_slice(&(header_text.len() as u32).to_le_bytes());
    buf.extend_from_slice(header_text);
    buf.extend_from_slice(&(refs.len() as u32).to_le_bytes());
    for &(name, len) in refs {
        buf.extend_from_slice(&((name.len() + 1) as u32).to_le_bytes());
        buf.extend_from_slice(name);
        buf.push(0);
        buf.extend_from_slice(&len.to_le_bytes());
    }
}

struct BamRecSpec<'a> {
    ref_id: i32,
    pos: i32,
    mapq: u8,
    flag: u16,
    next_ref_id: i32,
    next_pos: i32,
    tlen: i32,
    qname: &'a [u8],
    cigar: &'a [u32],
    seq: &'a [u8],
    qual: &'a [u8],
    aux: &'a [u8],
}

fn append_bam_record(buf: &mut Vec<u8>, spec: &BamRecSpec<'_>) {
    let packed_seq = encode_bam_seq(spec.seq);
    let qname_len = spec.qname.len() + 1;
    let body_len = 32usize
        + qname_len
        + (spec.cigar.len() * 4)
        + packed_seq.len()
        + spec.qual.len()
        + spec.aux.len();
    buf.extend_from_slice(&(body_len as u32).to_le_bytes());
    buf.extend_from_slice(&spec.ref_id.to_le_bytes());
    buf.extend_from_slice(&spec.pos.to_le_bytes());
    buf.push(qname_len as u8);
    buf.push(spec.mapq);
    buf.extend_from_slice(&4681u16.to_le_bytes()); // reg2bin(100, 110)
    buf.extend_from_slice(&(spec.cigar.len() as u16).to_le_bytes());
    buf.extend_from_slice(&spec.flag.to_le_bytes());
    buf.extend_from_slice(&(spec.seq.len() as u32).to_le_bytes());
    buf.extend_from_slice(&spec.next_ref_id.to_le_bytes());
    buf.extend_from_slice(&spec.next_pos.to_le_bytes());
    buf.extend_from_slice(&spec.tlen.to_le_bytes());
    buf.extend_from_slice(spec.qname);
    buf.push(0);
    for &op in spec.cigar {
        buf.extend_from_slice(&op.to_le_bytes());
    }
    buf.extend_from_slice(&packed_seq);
    buf.extend_from_slice(spec.qual);
    buf.extend_from_slice(spec.aux);
}

fn aux_z(tag: [u8; 2], val: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + val.len());
    v.extend_from_slice(&tag);
    v.push(b'Z');
    v.extend_from_slice(val);
    v.push(0);
    v
}

fn build_minimal_bam() -> Vec<u8> {
    let header_text = concat!(
        "@HD\tVN:1.6\tSO:coordinate\n",
        "@SQ\tSN:chr1\tLN:10000\n",
        "@SQ\tSN:chr2\tLN:10000\n",
        "@RG\tID:RG1\tSM:SAMPLE1\tLB:LIB1\n",
    )
    .as_bytes();
    let mut raw = Vec::new();
    append_bam_header(
        &mut raw,
        header_text,
        &[(b"chr1", 10_000), (b"chr2", 10_000)],
    );

    let mut aux1 = Vec::new();
    aux1.extend_from_slice(&aux_z(*b"RX", b"ACGT-TTAA"));
    aux1.extend_from_slice(&aux_z(*b"MI", b"1001/A"));
    aux1.extend_from_slice(&aux_z(*b"SA", b"chr2,501,+,10M,60,0;"));
    aux1.extend_from_slice(&aux_z(*b"RG", b"RG1"));
    // NM:C:0
    aux1.extend_from_slice(b"NMC\x00");
    // XN:B:i,1,2
    aux1.extend_from_slice(b"XNBi");
    aux1.extend_from_slice(&2u32.to_le_bytes());
    aux1.extend_from_slice(&1i32.to_le_bytes());
    aux1.extend_from_slice(&2i32.to_le_bytes());

    append_bam_record(
        &mut raw,
        &BamRecSpec {
            ref_id: 0,
            pos: 100,
            mapq: 60,
            flag: 0x41, // paired, read1
            next_ref_id: 1,
            next_pos: 500,
            tlen: 0,
            qname: b"read1",
            cigar: &[10u32 << 4], // 10M
            seq: b"ACGTACGTAC",
            qual: &[40u8; 10],
            aux: &aux1,
        },
    );

    let mut aux2 = Vec::new();
    aux2.extend_from_slice(&aux_z(*b"RX", b"GGGG-CCCC"));
    aux2.extend_from_slice(&aux_z(*b"MI", b"1002/B"));
    aux2.extend_from_slice(&aux_z(*b"OQ", b"JJJJJJJJJJ"));

    append_bam_record(
        &mut raw,
        &BamRecSpec {
            ref_id: 1,
            pos: 500,
            mapq: 35,
            flag: 0x81, // paired, read2
            next_ref_id: 0,
            next_pos: 100,
            tlen: 0,
            qname: b"read2",
            cigar: &[10u32 << 4],
            seq: b"TGCATGCATG",
            qual: &[37u8; 10],
            aux: &aux2,
        },
    );
    raw
}

fn build_bcf_raw(
    magic: &[u8],
    header_text: &[u8],
    l_text_override: Option<u32>,
    records: &[Vec<u8>],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(magic);
    let l_text = l_text_override.unwrap_or(header_text.len() as u32);
    out.extend_from_slice(&l_text.to_le_bytes());
    out.extend_from_slice(header_text);
    for rec in records {
        out.extend_from_slice(rec);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn build_bcf_record(
    l_shared_override: Option<u32>,
    l_indiv_override: Option<u32>,
    rid: i32,
    pos: i32,
    rlen: i32,
    qual_bits: u32,
    n_info: u16,
    n_allele: u16,
    n_fmt: u8,
    n_sample: u32,
    shared_tail: &[u8],
    indiv: &[u8],
) -> Vec<u8> {
    let mut shared = Vec::new();
    shared.extend_from_slice(&rid.to_le_bytes());
    shared.extend_from_slice(&pos.to_le_bytes());
    shared.extend_from_slice(&rlen.to_le_bytes());
    shared.extend_from_slice(&qual_bits.to_le_bytes());
    shared.extend_from_slice(&n_info.to_le_bytes());
    shared.extend_from_slice(&n_allele.to_le_bytes());
    let n_fmt_sample = (u32::from(n_fmt) << 24) | (n_sample & 0x00ff_ffff);
    shared.extend_from_slice(&n_fmt_sample.to_le_bytes());
    shared.extend_from_slice(shared_tail);

    let mut rec = Vec::new();
    let l_shared = l_shared_override.unwrap_or(shared.len() as u32);
    let l_indiv = l_indiv_override.unwrap_or(indiv.len() as u32);
    rec.extend_from_slice(&l_shared.to_le_bytes());
    rec.extend_from_slice(&l_indiv.to_le_bytes());
    rec.extend_from_slice(&shared);
    rec.extend_from_slice(indiv);
    rec
}

const MINIMAL_BCF_HEADER: &[u8] = concat!(
    "##fileformat=VCFv4.2\n",
    "##FILTER=<ID=PASS,Description=\"All filters passed\",IDX=0>\n",
    "##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\",IDX=1>\n",
    "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\",IDX=2>\n",
    "##contig=<ID=chr1,length=10000,IDX=0>\n",
    "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\0",
)
.as_bytes();

fn valid_minimal_bcf_raw() -> Vec<u8> {
    // ID = missing (0x07), REF = "A" (0x17, b'A'), ALT = "G" (0x17, b'G'),
    // FILTER = [0] (PASS: 0x11, 0x00), INFO = DP=12 (key idx 1: 0x11, 0x01; val: 0x11, 12).
    let shared_tail: Vec<u8> = vec![
        0x07, 0x17, b'A', 0x17, b'G', 0x11, 0x00, 0x11, 0x01, 0x11, 12,
    ];
    // FORMAT GT (key idx 2: 0x11, 0x02), 2 phased/unphased alleles int8 [2, 4] (0/1 => (0+1)<<1=2, (1+1)<<1=4).
    let indiv: Vec<u8> = vec![0x11, 0x02, 0x21, 2, 4];
    let rec = build_bcf_record(
        None,
        None,
        0,
        99,
        1,
        30.0f32.to_bits(),
        1,
        2,
        1,
        1,
        &shared_tail,
        &indiv,
    );
    build_bcf_raw(b"BCF\x02\x02", MINIMAL_BCF_HEADER, None, &[rec])
}

// ============================================================================
// 1. GA4GH BCFv2.2 adversarial fuzzing (bcf-to-vcf & vcf-to-bcf)
// ============================================================================

#[test]
fn adversarial_bcfv22_roundtrip_and_fuzzing() {
    let valid_vcf = concat!(
        "##fileformat=VCFv4.2\n",
        "##FILTER=<ID=LowQual,Description=\"Low quality\">\n",
        "##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\n",
        "##INFO=<ID=AF,Number=A,Type=Float,Description=\"Allele freq\">\n",
        "##INFO=<ID=SOMATIC,Number=0,Type=Flag,Description=\"Flag\">\n",
        "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\n",
        "##FORMAT=<ID=DP,Number=1,Type=Integer,Description=\"Sample depth\">\n",
        "##contig=<ID=chr1,length=10000>\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
        "chr1\t100\trs1\tA\tG\t45.5\tPASS\tDP=25;AF=0.4;SOMATIC\tGT:DP\t0/1:25\n",
        "chr1\t200\t.\tC\tT,A\t.\tLowQual\tDP=10;AF=0.2,0.1\tGT:DP\t1|2:10\n",
    )
    .as_bytes();

    let valid_bcf_gz = run_single("moonwater.vcf-to-bcf@0.1.0", b"{}", valid_vcf)
        .expect("vcf-to-bcf must encode minimal valid VCF");
    let roundtrip_vcf = run_single("moonwater.bcf-to-vcf@0.1.0", b"{}", &valid_bcf_gz)
        .expect("bcf-to-vcf must decode round-tripped BCFv2.2");
    let roundtrip_text = std::str::from_utf8(&roundtrip_vcf).expect("valid UTF-8 VCF");
    assert!(roundtrip_text.contains("chr1\t100\trs1\tA\tG"));
    assert!(roundtrip_text.contains("chr1\t200\t.\tC\tT,A"));

    // Verify our in-memory BCFv2.2 builder also round-trips cleanly.
    let crafted_raw = valid_minimal_bcf_raw();
    let crafted_gz = bgzf_compress(&crafted_raw);
    let crafted_vcf = run_single("moonwater.bcf-to-vcf@0.1.0", b"{}", &crafted_gz)
        .expect("bcf-to-vcf must decode crafted valid minimal BCFv2.2");
    assert!(
        std::str::from_utf8(&crafted_vcf)
            .expect("UTF-8")
            .contains("chr1\t100\t.\tA\tG"),
        "unexpected crafted BCF decode: {}",
        String::from_utf8_lossy(&crafted_vcf)
    );

    // Raw uncompressed BCF passed directly to bcf-to-vcf must fail cleanly.
    let _ = run_single("moonwater.bcf-to-vcf@0.1.0", b"{}", &crafted_raw);

    // Targeted crafted invalid BCFv2.2 payloads compressed via moonwater.bgzf-compress@1.0.0.
    let mut bad_payloads: Vec<Vec<u8>> = vec![
        // Empty, truncated magic, wrong magic / version.
        vec![],
        b"BCF".to_vec(),
        b"BCF\x02".to_vec(),
        b"BCF\x02\x01\x00\x00\x00\x00".to_vec(),
        b"BCF\x03\x02\x00\x00\x00\x00".to_vec(),
        b"BAM\x01\x00\x00\x00\x00".to_vec(),
        // Missing NUL header terminator, l_text == 0, l_text == u32::MAX, l_text > remaining.
        build_bcf_raw(b"BCF\x02\x02", b"##fileformat=VCFv4.2\n", None, &[]),
        build_bcf_raw(b"BCF\x02\x02", b"", Some(0), &[]),
        build_bcf_raw(b"BCF\x02\x02", b"\0", Some(u32::MAX), &[]),
        build_bcf_raw(b"BCF\x02\x02", b"short\0", Some(500), &[]),
        // Non-UTF-8 header bytes.
        build_bcf_raw(
            b"BCF\x02\x02",
            b"##fileformat=VCFv4.2\n\xff\xfe\n#CHROM\0",
            None,
            &[],
        ),
        // Huge l_shared and l_indiv u32 fields.
        build_bcf_raw(
            b"BCF\x02\x02",
            MINIMAL_BCF_HEADER,
            None,
            &[build_bcf_record(
                Some(u32::MAX),
                None,
                0,
                10,
                1,
                0x7f80_0001,
                0,
                2,
                0,
                1,
                &[],
                &[],
            )],
        ),
        build_bcf_raw(
            b"BCF\x02\x02",
            MINIMAL_BCF_HEADER,
            None,
            &[build_bcf_record(
                None,
                Some(u32::MAX),
                0,
                10,
                1,
                0x7f80_0001,
                0,
                2,
                1,
                1,
                &[0x07, 0x17, b'A', 0x17, b'G', 0x01],
                &[0x11, 0x02, 0x21, 2, 4],
            )],
        ),
        build_bcf_raw(
            b"BCF\x02\x02",
            MINIMAL_BCF_HEADER,
            None,
            &[build_bcf_record(
                Some(1 << 28),
                Some(1 << 28),
                0,
                10,
                1,
                0,
                0,
                0,
                0,
                0,
                &[],
                &[],
            )],
        ),
        // l_shared < 24 (truncated fixed core).
        build_bcf_raw(
            b"BCF\x02\x02",
            MINIMAL_BCF_HEADER,
            None,
            &[vec![4, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4]],
        ),
        // Undeclared CHROM (rid = 99, rid = -1).
        build_bcf_raw(
            b"BCF\x02\x02",
            MINIMAL_BCF_HEADER,
            None,
            &[build_bcf_record(
                None,
                None,
                99,
                10,
                1,
                0x7f80_0001,
                0,
                2,
                0,
                1,
                &[0x07, 0x17, b'A', 0x17, b'G', 0x01],
                &[],
            )],
        ),
        build_bcf_raw(
            b"BCF\x02\x02",
            MINIMAL_BCF_HEADER,
            None,
            &[build_bcf_record(
                None,
                None,
                -1,
                10,
                1,
                0x7f80_0001,
                0,
                2,
                0,
                1,
                &[0x07, 0x17, b'A', 0x17, b'G', 0x01],
                &[],
            )],
        ),
        // Undeclared PASS / FILTER index (idx 99).
        build_bcf_raw(
            b"BCF\x02\x02",
            MINIMAL_BCF_HEADER,
            None,
            &[build_bcf_record(
                None,
                None,
                0,
                10,
                1,
                0x7f80_0001,
                0,
                2,
                0,
                1,
                &[0x07, 0x17, b'A', 0x17, b'G', 0x11, 99],
                &[],
            )],
        ),
        // Undeclared INFO key index (idx 120) and FORMAT key index (idx 120).
        build_bcf_raw(
            b"BCF\x02\x02",
            MINIMAL_BCF_HEADER,
            None,
            &[build_bcf_record(
                None,
                None,
                0,
                10,
                1,
                0x7f80_0001,
                1,
                2,
                1,
                1,
                &[0x07, 0x17, b'A', 0x17, b'G', 0x11, 0, 0x11, 120, 0x11, 5],
                &[0x11, 120, 0x21, 2, 4],
            )],
        ),
        // Truncated typed vectors and overflow length descriptor (0xf1 with huge count).
        build_bcf_raw(
            b"BCF\x02\x02",
            MINIMAL_BCF_HEADER,
            None,
            &[build_bcf_record(
                None,
                None,
                0,
                10,
                1,
                0x7f80_0001,
                1,
                2,
                0,
                1,
                &[
                    0x07, 0x17, b'A', 0x17, b'G', 0x11, 0, 0x11, 1, 0xf3, 0x13, 0xff, 0xff, 0xff,
                    0x7f,
                ],
                &[],
            )],
        ),
        // Mismatched n_sample vs header samples, n_allele == 0.
        build_bcf_raw(
            b"BCF\x02\x02",
            MINIMAL_BCF_HEADER,
            None,
            &[build_bcf_record(
                None,
                None,
                0,
                10,
                1,
                0x7f80_0001,
                0,
                0,
                1,
                5,
                &[0x07, 0x01],
                &[0x11, 2, 0x21, 2, 4],
            )],
        ),
    ];

    // Invalid typed-descriptor nibbles across low nibble 0x00..=0x0f.
    for low_nibble in [0x04u8, 0x06, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f] {
        let desc = 0x10u8 | low_nibble;
        bad_payloads.push(build_bcf_raw(
            b"BCF\x02\x02",
            MINIMAL_BCF_HEADER,
            None,
            &[build_bcf_record(
                None,
                None,
                0,
                10,
                1,
                0x7f80_0001,
                1,
                2,
                0,
                1,
                &[0x07, 0x17, b'A', 0x17, b'G', 0x11, 0, 0x11, 1, desc, 0x01],
                &[],
            )],
        ));
    }

    // Truncated vector-of-length descriptor (0xf7 missing length byte).
    bad_payloads.push(build_bcf_raw(
        b"BCF\x02\x02",
        MINIMAL_BCF_HEADER,
        None,
        &[build_bcf_record(
            None,
            None,
            0,
            10,
            1,
            0x7f80_0001,
            0,
            2,
            0,
            1,
            &[0xf7],
            &[],
        )],
    ));

    for payload in &bad_payloads {
        let gz = bgzf_compress(payload);
        let _ = run_single("moonwater.bcf-to-vcf@0.1.0", b"{}", &gz);
        let _ = run_single(
            "moonwater.bcf-to-vcf@0.1.0",
            br#"{"requireBgzfEof":true,"stripIdxAttributes":false}"#,
            &gz,
        );
    }

    // Truncations of valid BGZF-compressed BCFv2.2 before EOF.
    for cut in [
        0usize,
        1,
        10,
        20,
        valid_bcf_gz.len() / 2,
        valid_bcf_gz.len() - 1,
    ] {
        let _ = run_single("moonwater.bcf-to-vcf@0.1.0", b"{}", &valid_bcf_gz[..cut]);
        let _ = run_single(
            "moonwater.bcf-to-vcf@0.1.0",
            br#"{"requireBgzfEof":true}"#,
            &valid_bcf_gz[..cut],
        );
    }

    // 260 deterministic SplitMix64 mutations across:
    // - raw BGZF bytes of valid BCFv2.2
    // - uncompressed BCFv2.2 bytes re-compressed via moonwater.bgzf-compress@1.0.0
    // - VCF text inputs passed to moonwater.vcf-to-bcf@0.1.0
    let mut rng = SplitMix64::new(0xBCF2_2000_BEEF_1501);
    for i in 0..260 {
        // (a) Compressed BGZF mutation -> bcf-to-vcf
        let mut_gz = if i < 180 {
            rng.mutate_and_maybe_truncate(&valid_bcf_gz, 1 + (i % 6), i)
        } else {
            let mut buf = vec![0u8; rng.next_usize(192)];
            rng.fill_bytes(&mut buf);
            if i % 2 == 0 && buf.len() >= 4 {
                buf[0] = 0x1f;
                buf[1] = 0x8b;
                buf[2] = 0x08;
                buf[3] = 0x04;
            }
            buf
        };
        let _ = run_single("moonwater.bcf-to-vcf@0.1.0", b"{}", &mut_gz);

        // (b) Uncompressed BCFv2.2 payload mutation re-compressed with bgzf-compress -> bcf-to-vcf
        let mut_raw = rng.mutate_and_maybe_truncate(&crafted_raw, 1 + (i % 8), i + 1);
        let recompressed = bgzf_compress(&mut_raw);
        let _ = run_single("moonwater.bcf-to-vcf@0.1.0", b"{}", &recompressed);

        // (c) VCF input mutation -> vcf-to-bcf
        let mut_vcf = if i < 180 {
            rng.mutate_and_maybe_truncate(valid_vcf, 1 + (i % 6), i + 2)
        } else {
            let mut buf = vec![0u8; rng.next_usize(256)];
            rng.fill_bytes(&mut buf);
            buf
        };
        let _ = run_single("moonwater.vcf-to-bcf@0.1.0", b"{}", &mut_vcf);
    }

    // Targeted malformed VCF inputs for vcf-to-bcf.
    let bad_vcfs: &[&[u8]] = &[
        b"",
        b"##fileformat=VCFv4.2\n",
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t0\t.\tA\tG\t.\tPASS\t.\n",
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t18446744073709551616\t.\tA\tG\t.\tPASS\t.\n",
        b"##fileformat=VCFv4.2\n##INFO=<ID=DP,Number=1,Type=Integer,Description=\"d\">\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\tNaN\tPASS\tDP=abc\n",
        b"##fileformat=VCFv4.2\n##INFO=<ID=AF,Number=1,Type=Float,Description=\"f\">\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\tinf\tPASS\tAF=NaN\n",
        b"##fileformat=VCFv4.2\n##FORMAT=<ID=GT,Number=1,Type=String,Description=\"g\">\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\nchr1\t10\t.\tA\tG\t10\tPASS\t.\tGT\t0/99999999999\n",
    ];
    for &vcf in bad_vcfs {
        let _ = run_single("moonwater.vcf-to-bcf@0.1.0", b"{}", vcf);
    }
}

// ============================================================================
// 2. BGZF SAMv1 BAM adversarial fuzzing (4 BAM 0.1.0 tools)
// ============================================================================

#[test]
fn adversarial_samv1_bam_all_four_tools() {
    let valid_bam_raw = build_minimal_bam();
    let valid_bam_gz = bgzf_compress(&valid_bam_raw);
    let genes_bed = b"chr1\t50\t300\tGENE1\t0\t+\nchr2\t400\t700\tGENE2\t0\t-\n";

    let filter_cfg = br#"{"minMapq":20,"stripTags":["OQ"]}"#;
    let redact_cfg = br#"{"seed":42,"scrubHeaders":true,"scrubReadNames":true,"scrubSequences":true,"auxTagPolicy":"strip_identifying"}"#;
    let umi_cfg = br#"{"umiTag":"auto","groupBy":"coord_and_tag"}"#;
    let chimeric_cfg = b"{}";

    // Verify clean execution on all 4 BAM 0.1.0 tools.
    let filtered = run_single("moonwater.bam-filter@0.1.0", filter_cfg, &valid_bam_gz)
        .expect("bam-filter baseline must succeed");
    assert!(!filtered.is_empty());

    let redacted = run_single("moonwater.bam-redact@0.1.0", redact_cfg, &valid_bam_gz)
        .expect("bam-redact baseline must succeed");
    assert!(!redacted.is_empty());

    let umi_out = run_single("moonwater.bam-umi-stats@0.1.0", umi_cfg, &valid_bam_gz)
        .expect("bam-umi-stats baseline must succeed");
    assert!(!umi_out.is_empty());

    let chimeric_out = run_multi(
        "moonwater.bam-chimeric@0.1.0",
        chimeric_cfg,
        &[("alignments", &valid_bam_gz), ("genes", genes_bed)],
    )
    .expect("bam-chimeric baseline must succeed");
    assert!(!chimeric_out.is_empty());

    let run_all_four = |bam_bytes: &[u8]| {
        let _ = run_single("moonwater.bam-filter@0.1.0", filter_cfg, bam_bytes);
        let _ = run_single("moonwater.bam-redact@0.1.0", redact_cfg, bam_bytes);
        let _ = run_single("moonwater.bam-umi-stats@0.1.0", umi_cfg, bam_bytes);
        let _ = run_multi(
            "moonwater.bam-chimeric@0.1.0",
            chimeric_cfg,
            &[("alignments", bam_bytes), ("genes", genes_bed)],
        );
    };

    // Uncompressed raw BAM directly passed to all 4 tools.
    run_all_four(&valid_bam_raw);

    // Crafted invalid uncompressed BAM payloads re-compressed via bgzf-compress.
    let mut bad_bams: Vec<Vec<u8>> = vec![
        vec![],
        b"BAM".to_vec(),
        b"BAM\x02\x00\x00\x00\x00\x00\x00\x00\x00".to_vec(),
        b"SAM\x01\x00\x00\x00\x00\x00\x00\x00\x00".to_vec(),
        // l_text == u32::MAX.
        {
            let mut v = b"BAM\x01".to_vec();
            v.extend_from_slice(&u32::MAX.to_le_bytes());
            v.extend_from_slice(b"@HD\tVN:1.6\n");
            v
        },
        // l_text exceeds remaining bytes.
        {
            let mut v = b"BAM\x01".to_vec();
            v.extend_from_slice(&500u32.to_le_bytes());
            v.extend_from_slice(b"@HD\tVN:1.6\n");
            v
        },
        // Non-UTF-8 header text.
        {
            let mut v = Vec::new();
            append_bam_header(&mut v, b"@HD\tVN:1.6\n\xff\xfe\n", &[]);
            v
        },
        // n_ref == u32::MAX.
        {
            let mut v = b"BAM\x01".to_vec();
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&u32::MAX.to_le_bytes());
            v
        },
        // l_name == 0 and l_name == u32::MAX.
        {
            let mut v = b"BAM\x01".to_vec();
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&1u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&100u32.to_le_bytes());
            v
        },
        {
            let mut v = b"BAM\x01".to_vec();
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&1u32.to_le_bytes());
            v.extend_from_slice(&u32::MAX.to_le_bytes());
            v.extend_from_slice(b"chr1\0");
            v
        },
        // Missing NUL terminator in ref name.
        {
            let mut v = b"BAM\x01".to_vec();
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&1u32.to_le_bytes());
            v.extend_from_slice(&4u32.to_le_bytes());
            v.extend_from_slice(b"chr1");
            v.extend_from_slice(&1000u32.to_le_bytes());
            v
        },
        // block_size < 32 and block_size == u32::MAX.
        {
            let mut v = Vec::new();
            append_bam_header(&mut v, b"@HD\tVN:1.6\n", &[(b"chr1", 1000)]);
            v.extend_from_slice(&12u32.to_le_bytes());
            v.extend_from_slice(&[0u8; 12]);
            v
        },
        {
            let mut v = Vec::new();
            append_bam_header(&mut v, b"@HD\tVN:1.6\n", &[(b"chr1", 1000)]);
            v.extend_from_slice(&u32::MAX.to_le_bytes());
            v.extend_from_slice(&[0u8; 40]);
            v
        },
        // Invalid refID (-2, 999), l_read_name == 0, non-NUL read name.
        {
            let mut v = Vec::new();
            append_bam_header(&mut v, b"@HD\tVN:1.6\n", &[(b"chr1", 1000)]);
            append_bam_record(
                &mut v,
                &BamRecSpec {
                    ref_id: 999,
                    pos: -2,
                    mapq: 60,
                    flag: 0,
                    next_ref_id: -2,
                    next_pos: 0,
                    tlen: 0,
                    qname: b"r1",
                    cigar: &[4u32 << 4],
                    seq: b"ACGT",
                    qual: &[30u8; 4],
                    aux: b"",
                },
            );
            v
        },
        {
            let mut v = Vec::new();
            append_bam_header(&mut v, b"@HD\tVN:1.6\n", &[(b"chr1", 1000)]);
            let mut body = vec![0u8; 32];
            body[8] = 0; // l_read_name = 0
            v.extend_from_slice(&(body.len() as u32).to_le_bytes());
            v.extend_from_slice(&body);
            v
        },
        // Huge n_cigar_op and huge l_seq overflowing block_size.
        {
            let mut v = Vec::new();
            append_bam_header(&mut v, b"@HD\tVN:1.6\n", &[(b"chr1", 1000)]);
            let mut body = vec![0u8; 34];
            body[8] = 2; // l_read_name
            body[12..14].copy_from_slice(&0xffffu16.to_le_bytes()); // n_cigar_op
            body[16..20].copy_from_slice(&u32::MAX.to_le_bytes()); // l_seq
            body[32] = b'r';
            body[33] = 0;
            v.extend_from_slice(&(body.len() as u32).to_le_bytes());
            v.extend_from_slice(&body);
            v
        },
    ];

    // Crafted malformed aux tags (truncated, non-NUL Z/H, odd H, invalid B subtype/count, unknown type).
    let bad_aux_cases: &[&[u8]] = &[
        b"R",                                    // 1-byte truncated tag
        b"RX",                                   // 2-byte truncated tag
        b"RXZno_nul_terminator",                 // non-NUL Z tag
        b"RXHDEAD",                              // non-NUL odd-length H tag
        b"RXHABC\x00",                           // odd-length NUL-terminated H tag
        b"RXBZ\x01\x00\x00\x00\x00",             // invalid B subtype 'Z'
        b"RXBi\xff\xff\xff\xff\x00\x00\x00\x00", // huge B array count u32::MAX
        b"RXBi\x00\x00\x00\x10\x00\x00\x00\x00", // huge B array count 1<<28
        b"RXBi\x04\x00\x00\x00\x01\x00",         // truncated B array payload
        b"RXB?\x01\x00\x00\x00\x00",             // invalid B subtype '?'
        b"RXQ\x01\x02\x03\x04",                  // unknown aux type 'Q'
        b"RX\xff\x00",                           // unknown aux type 0xff
        b"RXA",                                  // truncated char tag
        b"RXi\x01\x02",                          // truncated i32 tag
        b"RXf\x01\x02\x03",                      // truncated f32 tag
    ];
    for &aux in bad_aux_cases {
        let mut v = Vec::new();
        append_bam_header(&mut v, b"@HD\tVN:1.6\n", &[(b"chr1", 1000)]);
        append_bam_record(
            &mut v,
            &BamRecSpec {
                ref_id: 0,
                pos: 10,
                mapq: 60,
                flag: 0,
                next_ref_id: -1,
                next_pos: -1,
                tlen: 0,
                qname: b"r1",
                cigar: &[4u32 << 4],
                seq: b"ACGT",
                qual: &[30u8; 4],
                aux,
            },
        );
        bad_bams.push(v);
    }

    for raw in &bad_bams {
        let gz = bgzf_compress(raw);
        run_all_four(&gz);
    }

    // 260 deterministic SplitMix64 mutations on uncompressed BAM framing (re-compressed)
    // AND raw BGZF bytes across all 4 BAM 0.1.0 tools.
    let mut rng = SplitMix64::new(0xBA11_0001_CAFE_1502);
    for i in 0..260 {
        let mut_raw = rng.mutate_and_maybe_truncate(&valid_bam_raw, 1 + (i % 8), i);
        let recompressed = bgzf_compress(&mut_raw);
        run_all_four(&recompressed);

        let mut_gz = if i < 180 {
            rng.mutate_and_maybe_truncate(&valid_bam_gz, 1 + (i % 6), i + 3)
        } else {
            let mut buf = vec![0u8; rng.next_usize(192)];
            rng.fill_bytes(&mut buf);
            if i % 2 == 0 && buf.len() >= 4 {
                buf[0] = 0x1f;
                buf[1] = 0x8b;
                buf[2] = 0x08;
                buf[3] = 0x04;
            }
            buf
        };
        run_all_four(&mut_gz);
    }
}

// ============================================================================
// 3. UCSC .chain, mod-pileup-merge, and allele-concordance adversarial fuzzing
// ============================================================================

#[test]
fn adversarial_chain_mod_pileup_and_allele_concordance() {
    let valid_chain = concat!(
        "chain 50000 chr1 1000 + 100 350 chr1 2000 + 1100 1360 1\n",
        "100 10 20\n",
        "140\n\n",
        "chain 30000 chr2 1000 + 200 400 chr2 1000 - 100 300 2\n",
        "200\n",
    )
    .as_bytes();
    let valid_bed = b"chr1\t100\t150\tiv1\t0\t+\nchr2\t200\t250\tiv2\t0\t+\n";

    let valid_pileup_l =
        b"chr1\t100\t101\t1.000000\t2\t2\t0\t+\nchr2\t50\t51\t0.500000\t2\t1\t1\t-\n";
    let valid_pileup_r =
        b"chr1\t100\t101\t0.000000\t2\t0\t2\t+\nchr1\t200\t201\t1.000000\t1\t1\t0\t+\n";

    let valid_conc_a = concat!(
        r#"{"alignedReads":1200,"eligibleReads":1200,"sites":["#,
        r#"{"alt":"G","altCount":0,"altFraction":"0.000000","chrom":"chr1","depth":100,"pos":100,"ref":"A","refCount":100},"#,
        r#"{"alt":"G","altCount":0,"altFraction":"0.000000","chrom":"chr1","depth":100,"pos":200,"ref":"A","refCount":100},"#,
        r#"{"alt":"G","altCount":0,"altFraction":"0.000000","chrom":"chr1","depth":100,"pos":300,"ref":"A","refCount":100},"#,
        r#"{"alt":"G","altCount":0,"altFraction":"0.000000","chrom":"chr1","depth":100,"pos":400,"ref":"A","refCount":100},"#,
        r#"{"alt":"T","altCount":50,"altFraction":"0.500000","chrom":"chr2","depth":100,"pos":500,"ref":"C","refCount":50},"#,
        r#"{"alt":"T","altCount":50,"altFraction":"0.500000","chrom":"chr2","depth":100,"pos":600,"ref":"C","refCount":50},"#,
        r#"{"alt":"T","altCount":50,"altFraction":"0.500000","chrom":"chr2","depth":100,"pos":700,"ref":"C","refCount":50},"#,
        r#"{"alt":"T","altCount":50,"altFraction":"0.500000","chrom":"chr2","depth":100,"pos":800,"ref":"C","refCount":50},"#,
        r#"{"alt":"A","altCount":100,"altFraction":"1.000000","chrom":"chr3","depth":100,"pos":900,"ref":"G","refCount":0},"#,
        r#"{"alt":"A","altCount":100,"altFraction":"1.000000","chrom":"chr3","depth":100,"pos":1000,"ref":"G","refCount":0},"#,
        r#"{"alt":"A","altCount":100,"altFraction":"1.000000","chrom":"chr3","depth":100,"pos":1100,"ref":"G","refCount":0},"#,
        r#"{"alt":"A","altCount":100,"altFraction":"1.000000","chrom":"chr3","depth":100,"pos":1200,"ref":"G","refCount":0}"#,
        r#"]}"#,
    )
    .as_bytes();

    // Verify clean baselines first.
    let _ = run_multi(
        "moonwater.bed-liftover@0.1.0",
        b"{}",
        &[("chains", valid_chain), ("intervals", valid_bed)],
    )
    .expect("bed-liftover baseline must succeed");
    let _ = run_multi(
        "moonwater.mod-pileup-merge@0.1.0",
        b"{}",
        &[("left", valid_pileup_l), ("right", valid_pileup_r)],
    )
    .expect("mod-pileup-merge baseline must succeed");
    let _ = run_multi(
        "moonwater.allele-concordance@0.1.0",
        b"{}",
        &[("sampleA", valid_conc_a), ("sampleB", valid_conc_a)],
    )
    .expect("allele-concordance baseline must succeed");

    // Targeted malformed .chain headers and blocks.
    let bad_chains: &[&[u8]] = &[
        b"",
        b"chain 100 chr1 1000 + 0 100 chr1 1000 + 0 100\n100\n", // 12 cols
        b"chain 100 chr1 1000 + 0 100 chr1 1000 + 0 100 1 extra\n100\n", // 14 cols
        b"chain 100 chr1 1000 - 0 100 chr1 1000 + 0 100 1\n100\n", // tStrand != '+'
        b"chain 100 chr1 1000 + 0 100 chr1 1000 ? 0 100 1\n100\n", // invalid qStrand
        b"chain 100 chr1 18446744073709551616 + 0 100 chr1 1000 + 0 100 1\n100\n", // u64 overflow
        b"chain 100 chr1 1000 + 200 100 chr1 1000 + 0 100 1\n100\n", // tStart > tEnd
        b"chain 100 chr1 1000 + 0 100 chr1 1000 + 0 100 1\n99\n", // mismatched final tEnd/qEnd
        b"chain 100 chr1 1000 + 0 100 chr1 1000 + 0 100 1\n50 10 10\n", // trailing 3-col block
        b"chain 100 chr1 1000 + 0 100 chr1 1000 + 0 100 1\n0 10 10\n100\n", // zero block size
        b"chain 100 chr1 1000 + 0 100 chr1 1000 + 0 100 1\n\xff\xfe\n", // non-UTF-8
        b"chain 100 chr1 1000 + 0 100 chr1 1000 + 0 100 1\n",    // missing blocks
        b"chain -1 chr1 1000 + 0 100 chr1 1000 + 0 100 1\n100\n", // negative score
    ];
    for &ch in bad_chains {
        let _ = run_multi(
            "moonwater.bed-liftover@0.1.0",
            b"{}",
            &[("chains", ch), ("intervals", valid_bed)],
        );
    }

    // Targeted malformed 8-column mod-pileup-merge tables.
    let bad_pileups: &[&[u8]] = &[
        b"chr1\t100\t101\t1.000000\t5\t2\t0\t+\n", // valid_cov != mod + unmod
        b"chr1\t100\t101\t0.500000\t5\t2\t2\t1\t+\n", // 9 cols (with other)
        b"chr1\t200\t100\t1.000000\t2\t2\t0\t+\n", // inverted coords
        b"chr1\t100\t105\t1.000000\t2\t2\t0\t+\n", // width != 1
        b"chr1\t100\t101\t1.500000\t2\t2\t0\t+\n", // fraction > 1
        b"chr1\t100\t101\tNaN\t2\t2\t0\t+\n",      // NaN fraction
        b"chr1\t100\t101\t0.500000\t2\t1\t1\t?\n", // bad strand
        b"chr1\t100\t101\t0.500000\t18446744073709551616\t1\t1\t+\n", // u64 overflow
        b"chr1\t100\t101\t0.500000\t2\t1\t1\t+\nchr1\t100\t101\t0.500000\t2\t1\t1\t+\n", // duplicate
        b"chr1\t100\t101\t0.500000\t2\t1\t1\t+\xff\n", // non-UTF-8
        b"chr1\t100\t101\t0.500000\t2\t1\n",           // too few cols
    ];
    for &p in bad_pileups {
        let _ = run_multi(
            "moonwater.mod-pileup-merge@0.1.0",
            b"{}",
            &[("left", p), ("right", valid_pileup_r)],
        );
        let _ = run_multi(
            "moonwater.mod-pileup-merge@0.1.0",
            b"{}",
            &[("left", valid_pileup_l), ("right", p)],
        );
    }

    // Targeted malformed allele-concordance JSON payloads.
    let deep_json = format!("{}{}", "[".repeat(512), "]".repeat(512));
    let bad_conc: &[&[u8]] = &[
        b"",
        b"{}",
        b"{\"sites\":[]}",
        b"{\"sites\":[{\"chrom\":\"chr1\",\"pos\":0,\"ref\":\"A\",\"alt\":\"G\",\"depth\":10,\"refCount\":6,\"altCount\":5}]}",
        b"{\"sites\":[{\"chrom\":\"chr1\",\"pos\":1,\"ref\":\"A\",\"alt\":\"G\",\"depth\":10,\"refCount\":10,\"altCount\":0,\"altFraction\":\"NaN\"}]}",
        b"{\"sites\":[{\"chrom\":\"chr1\",\"pos\":18446744073709551616,\"ref\":\"A\",\"alt\":\"G\",\"depth\":10,\"refCount\":10,\"altCount\":0}]}",
        b"{\"sites\":[{\"chrom\":\"chr1\",\"pos\":1,\"ref\":\"Z\",\"alt\":\"G\",\"depth\":10,\"refCount\":10,\"altCount\":0}]}",
        b"{\"sites\":[{\"chrom\":\"chr1\",\"pos\":1,\"ref\":\"A\",\"alt\":\"G\",\"depth\":-5,\"refCount\":0,\"altCount\":0}]}",
        b"\xff\xfe\xfd",
        deep_json.as_bytes(),
    ];
    for &c in bad_conc {
        let _ = run_multi(
            "moonwater.allele-concordance@0.1.0",
            b"{}",
            &[("sampleA", c), ("sampleB", valid_conc_a)],
        );
        let _ = run_multi(
            "moonwater.allele-concordance@0.1.0",
            b"{}",
            &[("sampleA", valid_conc_a), ("sampleB", c)],
        );
    }

    // 240 deterministic SplitMix64 mutated cases across all three tools.
    let mut rng = SplitMix64::new(0xC4A1_4E00_D1CE_1503);
    for i in 0..240 {
        let mut_chain = if i < 160 {
            rng.mutate_and_maybe_truncate(valid_chain, 1 + (i % 6), i)
        } else {
            let mut buf = vec![0u8; rng.next_usize(180)];
            rng.fill_bytes(&mut buf);
            buf
        };
        let mut_bed = rng.mutate_and_maybe_truncate(valid_bed, 1 + (i % 4), i + 1);
        let _ = run_multi(
            "moonwater.bed-liftover@0.1.0",
            b"{}",
            &[("chains", &mut_chain), ("intervals", &mut_bed)],
        );

        let mut_pileup = if i < 160 {
            rng.mutate_and_maybe_truncate(valid_pileup_l, 1 + (i % 5), i + 2)
        } else {
            let mut buf = vec![0u8; rng.next_usize(160)];
            rng.fill_bytes(&mut buf);
            buf
        };
        let _ = run_multi(
            "moonwater.mod-pileup-merge@0.1.0",
            b"{}",
            &[("left", &mut_pileup), ("right", valid_pileup_r)],
        );

        let mut_conc = if i < 160 {
            rng.mutate_and_maybe_truncate(valid_conc_a, 1 + (i % 6), i + 3)
        } else {
            let mut buf = vec![0u8; rng.next_usize(240)];
            rng.fill_bytes(&mut buf);
            buf
        };
        let _ = run_multi(
            "moonwater.allele-concordance@0.1.0",
            b"{}",
            &[("sampleA", &mut_conc), ("sampleB", valid_conc_a)],
        );
    }
}

// ============================================================================
// 4. PHI-safety audit across all 9 Tier A 0.1.0 experimental microtools
// ============================================================================

#[test]
fn phi_safety_audit_all_nine_v150_experimental_tools() {
    const PHI_ID: &str = "PATIENT_MRN_9948210_JANE_DOE";
    const PHI_SEQ: &str = "ACGTACGT_SECRET_BIOPSY_SEQ_TTAA";

    let mut failures: Vec<String> = Vec::new();
    let mut assert_input_err_no_phi = |label: &str, res: Result<Vec<u8>, Box<CliError>>| {
        let err = match res {
            Err(e) => e,
            Ok(_) => {
                failures.push(format!("{label}: expected Err(CliError), got Ok"));
                return;
            }
        };
        if err.exit_code != EXIT_INPUT {
            failures.push(format!(
                "{label}: expected exit_code={EXIT_INPUT} (EXIT_INPUT), got {} ({})",
                err.exit_code, err.message
            ));
        }
        let json = err.to_json();
        if err.message.contains(PHI_ID) || json.contains(PHI_ID) {
            failures.push(format!(
                "PHI LEAK ({label}): error echoed PHI_ID `{PHI_ID}`: msg=`{}` json=`{json}`",
                err.message
            ));
        }
        if err.message.contains(PHI_SEQ) || json.contains(PHI_SEQ) {
            failures.push(format!(
                "PHI LEAK ({label}): error echoed PHI_SEQ `{PHI_SEQ}`: msg=`{}` json=`{json}`",
                err.message
            ));
        }
    };

    let valid_chain = b"chain 1000 chr1 1000 + 0 100 chr1 1000 + 0 100 1\n100\n";
    let valid_bed = b"chr1\t10\t20\tiv1\t0\t+\n";
    let valid_genes = b"chr1\t0\t500\tGENE1\t0\t+\n";
    let valid_pileup = b"chr1\t100\t101\t1.000000\t2\t2\t0\t+\n";
    let valid_conc = concat!(
        r#"{"alignedReads":100,"eligibleReads":100,"sites":["#,
        r#"{"alt":"G","altCount":0,"altFraction":"0.000000","chrom":"chr1","depth":100,"pos":100,"ref":"A","refCount":100}"#,
        r#"]}"#,
    )
    .as_bytes();

    // 1. moonwater.bed-liftover@0.1.0 (malformed chain AND malformed BED intervals)
    let bad_chain = format!("chain {PHI_ID} {PHI_SEQ} 1000 - 0 100 {PHI_ID} 1000 + 0 100 1\n99\n");
    assert_input_err_no_phi(
        "bed-liftover(chain)",
        run_multi(
            "moonwater.bed-liftover@0.1.0",
            b"{}",
            &[("chains", bad_chain.as_bytes()), ("intervals", valid_bed)],
        ),
    );
    let bad_liftover_bed = format!("{PHI_ID}\t{PHI_SEQ}\t100\t{PHI_ID}\n");
    assert_input_err_no_phi(
        "bed-liftover(intervals)",
        run_multi(
            "moonwater.bed-liftover@0.1.0",
            b"{}",
            &[
                ("chains", valid_chain),
                ("intervals", bad_liftover_bed.as_bytes()),
            ],
        ),
    );

    // 2. moonwater.bcf-to-vcf@0.1.0 (malformed BCFv2.2 header & record containing PHI)
    // Note: bcfio::header trims trailing NUL padding rather than rejecting missing NUL,
    // so trigger a genuine header parse error with malformed meta line and missing #CHROM.
    let bad_bcf_hdr = format!(
        "##fileformat=VCFv4.2\n##INFO=<ID={PHI_ID},BadField={PHI_SEQ}>\n{PHI_ID}\t{PHI_SEQ}\n\0"
    );
    let bad_bcf_hdr_gz = bgzf_compress(&build_bcf_raw(
        b"BCF\x02\x02",
        bad_bcf_hdr.as_bytes(),
        None,
        &[],
    ));
    assert_input_err_no_phi(
        "bcf-to-vcf(header)",
        run_single("moonwater.bcf-to-vcf@0.1.0", b"{}", &bad_bcf_hdr_gz),
    );
    let mut bad_bcf_rec_raw = Vec::new();
    let bad_hdr_nul = format!(
        "##fileformat=VCFv4.2\n##contig=<ID={PHI_ID},length=1000,IDX=0>\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\0"
    );
    let bad_rec = build_bcf_record(
        None,
        None,
        0,
        10,
        1,
        0x7f80_0001,
        1,
        2,
        0,
        0,
        &[
            0x07, 0x17, b'A', 0x17, b'G', 0x11, 99, 0x11, 99, 0xf7, 0x11, 31,
        ],
        PHI_SEQ.as_bytes(),
    );
    bad_bcf_rec_raw.extend_from_slice(&build_bcf_raw(
        b"BCF\x02\x02",
        bad_hdr_nul.as_bytes(),
        None,
        &[bad_rec],
    ));
    let bad_bcf_rec_gz = bgzf_compress(&bad_bcf_rec_raw);
    assert_input_err_no_phi(
        "bcf-to-vcf(record)",
        run_single("moonwater.bcf-to-vcf@0.1.0", b"{}", &bad_bcf_rec_gz),
    );

    // 3. moonwater.vcf-to-bcf@0.1.0 (malformed VCF with PHI in CHROM/POS/ID/REF/ALT/INFO)
    let bad_vcf = format!(
        "##fileformat=VCFv4.2\n##INFO=<ID=NOTE,Number=1,Type=String,Description=\"n\">\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n{PHI_ID}\t{PHI_SEQ}\t{PHI_ID}\t{PHI_SEQ}\tG\t.\tPASS\tNOTE={PHI_ID}\n"
    );
    assert_input_err_no_phi(
        "vcf-to-bcf",
        run_single("moonwater.vcf-to-bcf@0.1.0", b"{}", bad_vcf.as_bytes()),
    );

    // Build a malformed BGZF SAMv1 BAM containing PHI in header, read name, seq, and aux tag.
    let mut phi_bam_raw = Vec::new();
    let phi_sam_hdr = format!(
        "@HD\tVN:1.6\n@SQ\tSN:{PHI_ID}\tLN:1000\n@RG\tID:{PHI_ID}\tSM:{PHI_ID}\tDS:{PHI_SEQ}\n"
    );
    append_bam_header(
        &mut phi_bam_raw,
        phi_sam_hdr.as_bytes(),
        &[(PHI_ID.as_bytes(), 1000)],
    );
    // Truncated/non-NUL aux tag carrying PHI_ID and PHI_SEQ directly in the failing record.
    let mut phi_aux = Vec::new();
    phi_aux.extend_from_slice(b"RXZ");
    phi_aux.extend_from_slice(PHI_ID.as_bytes());
    phi_aux.push(b'_');
    phi_aux.extend_from_slice(PHI_SEQ.as_bytes()); // intentionally missing NUL terminator
    append_bam_record(
        &mut phi_bam_raw,
        &BamRecSpec {
            ref_id: 0,
            pos: 10,
            mapq: 60,
            flag: 0,
            next_ref_id: -1,
            next_pos: -1,
            tlen: 0,
            qname: PHI_ID.as_bytes(),
            cigar: &[(PHI_SEQ.len() as u32) << 4],
            seq: PHI_SEQ.as_bytes(),
            qual: &[35u8; 31],
            aux: &phi_aux,
        },
    );
    let phi_bam_gz = bgzf_compress(&phi_bam_raw);

    // 4. moonwater.bam-umi-stats@0.1.0
    assert_input_err_no_phi(
        "bam-umi-stats",
        run_single(
            "moonwater.bam-umi-stats@0.1.0",
            br#"{"umiTag":"auto"}"#,
            &phi_bam_gz,
        ),
    );

    // 5. moonwater.bam-filter@0.1.0
    // Note: with default `{}` config, bam-filter copies raw aux bytes without parsing;
    // passing `stripTags` forces aux tag parsing on the malformed non-NUL `RX:Z:` tag.
    assert_input_err_no_phi(
        "bam-filter",
        run_single(
            "moonwater.bam-filter@0.1.0",
            br#"{"stripTags":["OQ"]}"#,
            &phi_bam_gz,
        ),
    );

    // 6. moonwater.bam-redact@0.1.0
    assert_input_err_no_phi(
        "bam-redact",
        run_single("moonwater.bam-redact@0.1.0", br#"{"seed":42}"#, &phi_bam_gz),
    );

    // 7. moonwater.bam-chimeric@0.1.0 (malformed BAM AND malformed genes BED)
    assert_input_err_no_phi(
        "bam-chimeric(bam)",
        run_multi(
            "moonwater.bam-chimeric@0.1.0",
            b"{}",
            &[("alignments", &phi_bam_gz), ("genes", valid_genes)],
        ),
    );
    let valid_bam_gz = bgzf_compress(&build_minimal_bam());
    let bad_genes_bed = format!("{PHI_ID}\t{PHI_SEQ}\t200\t{PHI_ID}\n");
    assert_input_err_no_phi(
        "bam-chimeric(genes)",
        run_multi(
            "moonwater.bam-chimeric@0.1.0",
            b"{}",
            &[
                ("alignments", &valid_bam_gz),
                ("genes", bad_genes_bed.as_bytes()),
            ],
        ),
    );

    // 8. moonwater.allele-concordance@0.1.0 (malformed site JSON + missing required sites)
    let bad_conc_site = format!(
        r#"{{"alignedReads":10,"eligibleReads":10,"sites":[{{"chrom":"{PHI_ID}","pos":100,"ref":"{PHI_SEQ}","alt":"G","depth":10,"refCount":8,"altCount":5,"altFraction":"{PHI_SEQ}"}}]}}"#
    );
    assert_input_err_no_phi(
        "allele-concordance(site)",
        run_multi(
            "moonwater.allele-concordance@0.1.0",
            b"{}",
            &[
                ("sampleA", bad_conc_site.as_bytes()),
                ("sampleB", valid_conc),
            ],
        ),
    );
    let bad_conc_key = format!(r#"{{"{PHI_ID}":"{PHI_SEQ}"}}"#);
    assert_input_err_no_phi(
        "allele-concordance(key)",
        run_multi(
            "moonwater.allele-concordance@0.1.0",
            b"{}",
            &[
                ("sampleA", bad_conc_key.as_bytes()),
                ("sampleB", valid_conc),
            ],
        ),
    );

    // 9. moonwater.mod-pileup-merge@0.1.0 (malformed left & right tables with PHI)
    let bad_pileup = format!("{PHI_ID}\t{PHI_SEQ}\t101\t{PHI_SEQ}\t5\t2\t0\t+\n");
    assert_input_err_no_phi(
        "mod-pileup-merge(left)",
        run_multi(
            "moonwater.mod-pileup-merge@0.1.0",
            b"{}",
            &[("left", bad_pileup.as_bytes()), ("right", valid_pileup)],
        ),
    );
    assert_input_err_no_phi(
        "mod-pileup-merge(right)",
        run_multi(
            "moonwater.mod-pileup-merge@0.1.0",
            b"{}",
            &[("left", valid_pileup), ("right", bad_pileup.as_bytes())],
        ),
    );

    assert!(
        failures.is_empty(),
        "PHI-safety / exit-code audit failures ({}):\n- {}",
        failures.len(),
        failures.join("\n- ")
    );
}
