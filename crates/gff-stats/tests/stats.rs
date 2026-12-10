//! Conformance, invariant, permutation, and edge-case tests for `moonwater.gff-stats` v0.1.0.

use std::io::BufReader;

use moonwater_gff_stats::{
    compute_gff_stats, parse_config, Config, Error, Format, GffStats, Limits,
};
use moonwater_gffio::ErrorKind as GffIoErrorKind;

fn summarize(input: &[u8], format: Format) -> GffStats {
    let cfg = Config::new(format);
    let s1 = compute_gff_stats(input, &cfg, &Limits::default()).unwrap();
    let s2 =
        compute_gff_stats(BufReader::with_capacity(1, input), &cfg, &Limits::default()).unwrap();
    assert_eq!(s1, s2, "1-byte BufReader diverged from slice");
    s1
}

#[test]
fn hand_derived_gff3_and_gtf_fixtures() {
    let gff3 = concat!(
        "##gff-version 3\n",
        "##sequence-region chr1 1 1000\n",
        "# comment\n",
        "\n",
        "chr2\tRefSeq\tgene\t101\t600\t.\t+\t.\tID=gene2;Name=Beta%20Gene\n",
        "chr1\tRefSeq\tgene\t11\t210\t.\t+\t.\tID=gene1;Name=Alpha\n",
        "chr1\tRefSeq\texon\t11\t100\t100.5\t+\t.\tID=ex1;Parent=gene1\n",
        "chr1\tRefSeq\tCDS\t21\t80\t1e-5\t-\t0\tID=cds1;Parent=gene1\n",
        "###\n",
        "chr10\tpred\texon\t5\t5\t.\t?\t.\tID=ex_single\n",
        "chr10\tpred\tregion\t10\t49\t0\t.\t.\t.\n",
        "##FASTA\n",
        ">chr1\n",
        "ACGTACGTACGT\n",
    );
    let s = summarize(gff3.as_bytes(), Format::Gff3);
    assert_eq!(
        std::str::from_utf8(&s.to_canonical_json()).unwrap(),
        r#"{"featureTypeCounts":[{"count":1,"featureType":"CDS"},{"count":2,"featureType":"exon"},{"count":2,"featureType":"gene"},{"count":1,"featureType":"region"}],"maxLength":500,"medianLength":60,"minLength":1,"recordCount":6,"seqidCount":3,"seqids":[{"recordCount":3,"seqid":"chr1","totalSpanBases":350},{"recordCount":2,"seqid":"chr10","totalSpanBases":41},{"recordCount":1,"seqid":"chr2","totalSpanBases":500}],"strandCounts":{"minus":1,"plus":3,"unknown":1,"unstranded":1},"totalSpanBases":891}"#
    );

    let gtf = concat!(
        "#!genome-build GRCh38\n",
        "chr1\tHAVANA\tgene\t1001\t1500\t.\t+\t.\tgene_id \"ENSG0001\"; gene_name \"GENE1\";\n",
        "chr1\tHAVANA\texon\t1001\t1100\t.\t+\t.\tgene_id \"ENSG0001\"; transcript_id \"ENST0001\"; exon_number 1;\n",
        "chr1\tHAVANA\tCDS\t1021\t1080\t95.0\t+\t0\tgene_id \"ENSG0001\"; transcript_id \"ENST0001\";\n",
        "chr2\tHAVANA\texon\t51\t130\t.\t-\t.\tgene_id \"ENSG0002\"; transcript_id \"ENST0002\";\n",
        "chr2\tHAVANA\texon\t201\t250\t.\t-\t.\tgene_id \"ENSG0002\"; transcript_id \"ENST0002\";\n",
    );
    let sg = summarize(gtf.as_bytes(), Format::Gtf);
    assert_eq!(
        std::str::from_utf8(&sg.to_canonical_json()).unwrap(),
        r#"{"featureTypeCounts":[{"count":1,"featureType":"CDS"},{"count":3,"featureType":"exon"},{"count":1,"featureType":"gene"}],"maxLength":500,"medianLength":80,"minLength":50,"recordCount":5,"seqidCount":2,"seqids":[{"recordCount":3,"seqid":"chr1","totalSpanBases":660},{"recordCount":2,"seqid":"chr2","totalSpanBases":130}],"strandCounts":{"minus":2,"plus":3,"unknown":0,"unstranded":0},"totalSpanBases":790}"#
    );
}

#[test]
fn empty_and_directive_only_input_produces_explicit_nulls() {
    let empty = b"##gff-version 3\n# comment only\n\n##FASTA\n>chr1\nACGT\n";
    let s = summarize(empty, Format::Gff3);
    assert_eq!(s.record_count, 0);
    assert_eq!(s.min_length, None);
    assert_eq!(s.median_length, None);
    assert_eq!(s.max_length, None);
    assert_eq!(s.mean_length(), None);
    assert_eq!(
        std::str::from_utf8(&s.to_canonical_json()).unwrap(),
        r#"{"featureTypeCounts":[],"maxLength":null,"medianLength":null,"minLength":null,"recordCount":0,"seqidCount":0,"seqids":[],"strandCounts":{"minus":0,"plus":0,"unknown":0,"unstranded":0},"totalSpanBases":0}"#
    );
}

#[test]
fn row_permutation_invariance_and_invariants() {
    let rows = [
        "chr2\tsrc\texon\t10\t29\t.\t+\t.\tID=a\n",
        "chr1\tsrc\tgene\t1\t100\t.\t-\t.\tID=b\n",
        "chr1\tsrc\tCDS\t5\t14\t50\t?\t0\tID=c\n",
        "chr10\tsrc\texon\t20\t20\t.\t.\t.\tID=d\n",
    ];
    let forward: String = rows.iter().copied().collect();
    let reverse: String = rows.iter().rev().copied().collect();
    let s_fwd = summarize(forward.as_bytes(), Format::Gff3);
    let s_rev = summarize(reverse.as_bytes(), Format::Gff3);
    assert_eq!(s_fwd.to_canonical_json(), s_rev.to_canonical_json());

    let ft_sum: u64 = s_fwd.feature_type_counts.iter().map(|x| x.count).sum();
    let seq_rec_sum: u64 = s_fwd.seqids.iter().map(|x| x.record_count).sum();
    let seq_span_sum: u64 = s_fwd.seqids.iter().map(|x| x.total_span_bases).sum();
    let strand_sum = s_fwd.strand_counts.plus
        + s_fwd.strand_counts.minus
        + s_fwd.strand_counts.unknown
        + s_fwd.strand_counts.unstranded;
    assert_eq!(ft_sum, s_fwd.record_count);
    assert_eq!(seq_rec_sum, s_fwd.record_count);
    assert_eq!(seq_span_sum, s_fwd.total_span_bases);
    assert_eq!(strand_sum, s_fwd.record_count);
    assert!(s_fwd.min_length <= s_fwd.median_length);
    assert!(s_fwd.median_length <= s_fwd.max_length);
}

#[test]
fn config_parsing_and_error_contracts() {
    assert_eq!(
        parse_config(br#"{"format":"gff3"}"#).unwrap(),
        Config::new(Format::Gff3)
    );
    assert_eq!(
        parse_config(br#" { "format" : "gtf" } "#).unwrap(),
        Config::new(Format::Gtf)
    );
    for bad in [
        &b"{}"[..],
        br#"{"format":"bed"}"#,
        br#"{"format":"gff3","extra":1}"#,
        br#"{"format":"gff3","format":"gtf"}"#,
        b"[]",
        br#"{"format":"gff3"} trailing"#,
        &[0xff],
    ] {
        assert!(matches!(parse_config(bad), Err(Error::InvalidConfig(_))));
    }

    let err = compute_gff_stats(
        &b"chr1\tsrc\tgene\t0\t10\t.\t+\t.\tID=x\n"[..],
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap_err();
    match err {
        Error::GffIo(g) => assert_eq!(
            g.kind(),
            GffIoErrorKind::InvalidInterval { start: 0, end: 10 }
        ),
        other => panic!("unexpected error: {other}"),
    }

    let overflow_input = format!(
        "chr1\tsrc\tgene\t1\t{}\t.\t+\t.\tID=1\nchr1\tsrc\tgene\t1\t10\t.\t+\t.\tID=2\n",
        u64::MAX
    );
    let err = compute_gff_stats(
        overflow_input.as_bytes(),
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap_err();
    assert!(matches!(err, Error::Overflow));
    assert!(err.is_limit());
}
