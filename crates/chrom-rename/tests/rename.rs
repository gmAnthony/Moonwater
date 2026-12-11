//! Conformance and edge-case tests for `moonwater.chrom-rename` v0.1.0.

use std::io::{BufRead, BufReader, Read};

use moonwater_chrom_rename::{
    parse_config, rename_chroms, Config, Error, Format, Limits, UnmappedPolicy,
};

const ALIASES: &[u8] = include_bytes!("../fixtures/aliases.tsv");

struct TinyChunkReader<'a> {
    data: &'a [u8],
    pos: usize,
    chunk: usize,
}

impl<'a> Read for TinyChunkReader<'a> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.data.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.chunk).min(self.data.len() - self.pos);
        buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

fn chunked(data: &[u8]) -> impl BufRead + '_ {
    BufReader::with_capacity(
        1,
        TinyChunkReader {
            data,
            pos: 0,
            chunk: 1,
        },
    )
}

#[test]
fn parses_valid_config_and_rejects_invalid_or_missing_format() {
    let cfg = parse_config(br#"{"format":"bed"}"#).unwrap();
    assert_eq!(cfg, Config::new(Format::Bed));
    assert_eq!(cfg.unmapped_policy, UnmappedPolicy::Reject);

    let cfg2 = parse_config(br#"{"format":"vcf","unmappedPolicy":"drop"}"#).unwrap();
    assert_eq!(
        cfg2,
        Config::with_unmapped_policy(Format::Vcf, UnmappedPolicy::Drop)
    );

    let cfg3 = parse_config(br#"{"format":"gff","unmappedPolicy":"keep"}"#).unwrap();
    assert_eq!(
        cfg3,
        Config::with_unmapped_policy(Format::Gff, UnmappedPolicy::Keep)
    );

    let cfg4 = parse_config(br#"{"format":"chrom_sizes"}"#).unwrap();
    assert_eq!(cfg4, Config::new(Format::ChromSizes));

    // Missing required format fails closed with exit code 3.
    let err = parse_config(b"{}").unwrap_err();
    assert_eq!(err.exit_code(), 3);
    assert_eq!(err.kind_name(), "invalid_config");

    // Unknown key fails closed with exit code 3.
    let err = parse_config(br#"{"format":"bed","extra":true}"#).unwrap_err();
    assert_eq!(err.exit_code(), 3);

    // Duplicate key fails closed.
    let err = parse_config(br#"{"format":"bed","format":"vcf"}"#).unwrap_err();
    assert_eq!(err.exit_code(), 3);

    // Unknown format or unmappedPolicy fails closed.
    assert_eq!(
        parse_config(br#"{"format":"fasta"}"#)
            .unwrap_err()
            .exit_code(),
        3
    );
    assert_eq!(
        parse_config(br#"{"format":"bed","unmappedPolicy":"warn"}"#)
            .unwrap_err()
            .exit_code(),
        3
    );

    // Trailing tokens fail closed.
    assert_eq!(
        parse_config(br#"{"format":"bed"} trailing"#)
            .unwrap_err()
            .exit_code(),
        3
    );
}

#[test]
fn bed_renaming_all_policies_and_chunking_invariance() {
    let mapped_in = include_bytes!("../fixtures/sample-mapped.bed");
    let mapped_exp = include_bytes!("../fixtures/expected-bed-reject.bed");
    let mut out = Vec::new();
    let report = rename_chroms(
        chunked(mapped_in),
        chunked(ALIASES),
        &mut out,
        &Config::new(Format::Bed),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out, mapped_exp);
    assert_eq!(report.alias_count, 4);
    assert_eq!(report.records_read, 3);
    assert_eq!(report.records_renamed, 3);
    assert_eq!(report.records_kept_unmapped, 0);
    assert_eq!(report.records_dropped, 0);

    // CRLF normalization produces identical LF output.
    let crlf_in = std::str::from_utf8(mapped_in)
        .unwrap()
        .replace('\n', "\r\n");
    let crlf_aliases = std::str::from_utf8(ALIASES).unwrap().replace('\n', "\r\n");
    let mut out_crlf = Vec::new();
    rename_chroms(
        crlf_in.as_bytes(),
        crlf_aliases.as_bytes(),
        &mut out_crlf,
        &Config::new(Format::Bed),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_crlf, mapped_exp);

    // Unmapped BED under keep, drop, and reject.
    let unmapped_in = include_bytes!("../fixtures/sample-unmapped.bed");
    let keep_exp = include_bytes!("../fixtures/expected-bed-keep.bed");
    let drop_exp = include_bytes!("../fixtures/expected-bed-drop.bed");

    let mut out_keep = Vec::new();
    let r_keep = rename_chroms(
        unmapped_in.as_slice(),
        ALIASES,
        &mut out_keep,
        &Config::with_unmapped_policy(Format::Bed, UnmappedPolicy::Keep),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_keep, keep_exp);
    assert_eq!(r_keep.records_renamed, 2);
    assert_eq!(r_keep.records_kept_unmapped, 1);

    let mut out_drop = Vec::new();
    let r_drop = rename_chroms(
        unmapped_in.as_slice(),
        ALIASES,
        &mut out_drop,
        &Config::with_unmapped_policy(Format::Bed, UnmappedPolicy::Drop),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_drop, drop_exp);
    assert_eq!(r_drop.records_renamed, 2);
    assert_eq!(r_drop.records_dropped, 1);

    // Under reject, strictly 0 bytes written and unmapped_chrom error.
    let mut out_reject = Vec::new();
    let err = rename_chroms(
        unmapped_in.as_slice(),
        ALIASES,
        &mut out_reject,
        &Config::with_unmapped_policy(Format::Bed, UnmappedPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_reject.is_empty(), "must write 0 bytes on reject error");
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "unmapped_chrom");
    assert_eq!(err.line(), Some(4));
    assert_eq!(err.record(), Some(1));
}

#[test]
fn vcf_renaming_headers_unused_decoy_and_policies() {
    let vcf_in = include_bytes!("../fixtures/sample.vcf");
    let exp_reject = include_bytes!("../fixtures/expected-vcf-reject.vcf");
    let exp_drop = include_bytes!("../fixtures/expected-vcf-drop.vcf");

    // Reject preserves unused decoy ##contig line when all variant rows are mapped.
    let mut out_reject = Vec::new();
    let r_reject = rename_chroms(
        chunked(vcf_in),
        chunked(ALIASES),
        &mut out_reject,
        &Config::with_unmapped_policy(Format::Vcf, UnmappedPolicy::Reject),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_reject, exp_reject);
    assert_eq!(r_reject.header_contigs_rewritten, 2);
    assert_eq!(r_reject.header_contigs_dropped, 0);

    // Keep produces the same result here.
    let mut out_keep = Vec::new();
    rename_chroms(
        vcf_in.as_slice(),
        ALIASES,
        &mut out_keep,
        &Config::with_unmapped_policy(Format::Vcf, UnmappedPolicy::Keep),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_keep, exp_reject);

    // Drop omits the unmapped ##contig=<ID=chrUn_decoy,...> header line.
    let mut out_drop = Vec::new();
    let r_drop = rename_chroms(
        vcf_in.as_slice(),
        ALIASES,
        &mut out_drop,
        &Config::with_unmapped_policy(Format::Vcf, UnmappedPolicy::Drop),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_drop, exp_drop);
    assert_eq!(r_drop.header_contigs_rewritten, 2);
    assert_eq!(r_drop.header_contigs_dropped, 1);

    // VCF with unmapped data variant fails closed under reject with 0 bytes.
    let mut vcf_with_unmapped = vcf_in.to_vec();
    vcf_with_unmapped.extend_from_slice(b"chrUn_decoy\t10\t.\tG\tA\t30\tPASS\tDP=5\tGT\t0/1\n");
    let mut out_err = Vec::new();
    let err = rename_chroms(
        vcf_with_unmapped.as_slice(),
        ALIASES,
        &mut out_err,
        &Config::with_unmapped_policy(Format::Vcf, UnmappedPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_err.is_empty());
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "unmapped_chrom");

    // Missing VCF header fails closed.
    let mut out_no_hdr = Vec::new();
    let err = rename_chroms(
        b"1\t100\t.\tA\tG\t50\tPASS\t.\n".as_slice(),
        ALIASES,
        &mut out_no_hdr,
        &Config::new(Format::Vcf),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_no_hdr.is_empty());
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "missing_fileformat");
}

#[test]
fn gff_renaming_sequence_region_fasta_cutoff_and_policies() {
    let gff_in = include_bytes!("../fixtures/sample.gff3");
    let exp_keep = include_bytes!("../fixtures/expected-gff-keep.gff3");
    let exp_drop = include_bytes!("../fixtures/expected-gff-drop.gff3");

    let mut out_keep = Vec::new();
    let r_keep = rename_chroms(
        chunked(gff_in),
        chunked(ALIASES),
        &mut out_keep,
        &Config::with_unmapped_policy(Format::Gff, UnmappedPolicy::Keep),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_keep, exp_keep);
    assert_eq!(r_keep.records_read, 3);
    assert_eq!(r_keep.records_renamed, 2);
    assert_eq!(r_keep.records_kept_unmapped, 1);
    assert_eq!(r_keep.header_contigs_rewritten, 2);

    let mut out_drop = Vec::new();
    let r_drop = rename_chroms(
        gff_in.as_slice(),
        ALIASES,
        &mut out_drop,
        &Config::with_unmapped_policy(Format::Gff, UnmappedPolicy::Drop),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out_drop, exp_drop);
    assert_eq!(r_drop.records_dropped, 1);
    assert_eq!(r_drop.header_contigs_dropped, 1);

    // Reject fails closed on unmapped GL000192.1 feature with 0 output bytes.
    let mut out_reject = Vec::new();
    let err = rename_chroms(
        gff_in.as_slice(),
        ALIASES,
        &mut out_reject,
        &Config::with_unmapped_policy(Format::Gff, UnmappedPolicy::Reject),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_reject.is_empty());
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "unmapped_chrom");

    // 0-based start=0 fails closed.
    let mut out_bad = Vec::new();
    let bad_gff = b"1\tsrc\texon\t0\t10\t.\t+\t.\tID=a\n";
    let err = rename_chroms(
        bad_gff.as_slice(),
        ALIASES,
        &mut out_bad,
        &Config::new(Format::Gff),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_bad.is_empty());
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "invalid_interval");
}

#[test]
fn chrom_sizes_renaming_fai_and_duplicate_output_collision() {
    let fai_in = include_bytes!("../fixtures/sample.fa.fai");
    let fai_exp = include_bytes!("../fixtures/expected-chrom-sizes.fa.fai");

    let mut out = Vec::new();
    let r = rename_chroms(
        chunked(fai_in),
        chunked(ALIASES),
        &mut out,
        &Config::new(Format::ChromSizes),
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(out, fai_exp);
    assert_eq!(r.records_renamed, 3);

    // Two distinct source contigs (NC_060925.1 and 1) both mapping to chr1 -> duplicate_output_chrom!
    let collision_in = include_bytes!("../fixtures/chrom-sizes-collision.tsv");
    let mut out_col = Vec::new();
    let err = rename_chroms(
        collision_in.as_slice(),
        ALIASES,
        &mut out_col,
        &Config::new(Format::ChromSizes),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_col.is_empty());
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "duplicate_output_chrom");

    // Unmapped "keep" contig colliding with renamed contig also fails closed!
    let keep_collision = b"1\t1000\nchr1\t1000\n";
    let mut out_kc = Vec::new();
    let err = rename_chroms(
        keep_collision.as_slice(),
        ALIASES,
        &mut out_kc,
        &Config::with_unmapped_policy(Format::ChromSizes, UnmappedPolicy::Keep),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out_kc.is_empty());
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "duplicate_output_chrom");
}

#[test]
fn rejects_malformed_aliases_compressed_inputs_and_limits() {
    // Duplicate alias key.
    let dup_aliases = include_bytes!("../fixtures/aliases-duplicate.tsv");
    let mut out = Vec::new();
    let err = rename_chroms(
        b"1\t0\t10\n".as_slice(),
        dup_aliases.as_slice(),
        &mut out,
        &Config::new(Format::Bed),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(out.is_empty());
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "duplicate_alias_key");
    assert_eq!(err.port(), Some("aliases"));

    // Wrong column count in aliases (1 col or 3 cols).
    for bad in [b"1 chr1\n".as_slice(), b"1\tchr1\textra\n".as_slice()] {
        let err = rename_chroms(
            b"1\t0\t10\n".as_slice(),
            bad,
            &mut out,
            &Config::new(Format::Bed),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.kind_name(), "invalid_alias_columns");
    }

    // Empty or whitespace inside alias names.
    for bad in [
        b"\tchr1\n".as_slice(),
        b"1\t\n".as_slice(),
        b"1 \tchr1\n".as_slice(),
        b"1\tchr 1\n".as_slice(),
    ] {
        let err = rename_chroms(
            b"1\t0\t10\n".as_slice(),
            bad,
            &mut out,
            &Config::new(Format::Bed),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.kind_name(), "invalid_alias_name");
    }

    // Gzip magic rejected on both input and aliases.
    let gzip_magic = b"\x1f\x8b\x08\x00\x00\x00";
    let err = rename_chroms(
        gzip_magic.as_slice(),
        ALIASES,
        &mut out,
        &Config::new(Format::Bed),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "compressed_input");
    assert_eq!(err.port(), Some("input"));

    let err = rename_chroms(
        b"1\t0\t10\n".as_slice(),
        gzip_magic.as_slice(),
        &mut out,
        &Config::new(Format::Bed),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "compressed_input");
    assert_eq!(err.port(), Some("aliases"));

    // Binary NUL byte in aliases rejected.
    let err = rename_chroms(
        b"1\t0\t10\n".as_slice(),
        b"#\0binary\n".as_slice(),
        &mut out,
        &Config::new(Format::Bed),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "binary_input");

    // Malformed BED (inverted interval).
    let malformed_bed = include_bytes!("../fixtures/malformed.bed");
    let err = rename_chroms(
        malformed_bed.as_slice(),
        ALIASES,
        &mut out,
        &Config::new(Format::Bed),
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "empty_or_inverted_interval");

    // Execution limits (exit code 4, 0 bytes written).
    let tight_line = Limits::new(8, 100, 1024, 1024);
    let err = rename_chroms(
        b"NC_060925.1\t10\t20\n".as_slice(),
        ALIASES,
        &mut out,
        &Config::new(Format::Bed),
        &tight_line,
    )
    .unwrap_err();
    assert!(matches!(err, Error::LineTooLong { .. }));
    assert_eq!(err.exit_code(), 4);

    let tight_out = Limits::new(1024, 100, 1024, 5);
    let err = rename_chroms(
        b"1\t0\t10\n".as_slice(),
        ALIASES,
        &mut out,
        &Config::new(Format::Bed),
        &tight_out,
    )
    .unwrap_err();
    assert!(matches!(err, Error::OutputTooLarge { .. }));
    assert_eq!(err.exit_code(), 4);
    assert!(out.is_empty());
}
