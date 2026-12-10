//! Conformance, invariant, chunk-invariance, and edge-case tests for `moonwater.gff-to-bed` v0.1.0.

use std::io::BufReader;

use moonwater_gff_to_bed::{gff_to_bed, parse_config, Config, Error, Format, Limits};
use moonwater_gffio::ErrorKind as GffIoErrorKind;

fn convert(input: &[u8], cfg: &Config) -> String {
    let mut out1 = Vec::new();
    let s1 = gff_to_bed(input, &mut out1, cfg, &Limits::default()).unwrap();
    let mut out2 = Vec::new();
    let s2 = gff_to_bed(
        BufReader::with_capacity(1, input),
        &mut out2,
        cfg,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(s1, s2);
    assert_eq!(out1, out2, "1-byte BufReader diverged from slice");
    String::from_utf8(out1).unwrap()
}

#[test]
fn hand_derived_gff3_bed6_and_bed3_fixtures() {
    let gff3 = concat!(
        "##gff-version 3\n",
        "##sequence-region chr1 1 1000\n",
        "\n",
        "chr1\tRefSeq\tgene\t101\t200\t.\t+\t.\tID=gene%3A1;Name=Alpha\n",
        "chr1\tRefSeq\texon\t101\t150\t42.5\t+\t.\tID=ex1;Parent=gene%3A1\n",
        "chr1\tRefSeq\tCDS\t121\t180\t1e-3\t-\t0\tID=has%20space;Parent=gene%3A1\n",
        "chr2\tpred\texon\t5\t5\t.\t?\t.\t.\n",
        "##FASTA\n",
        ">chr1\n",
        "ACGTACGT\n",
    );

    let bed6 = convert(gff3.as_bytes(), &Config::new(Format::Gff3));
    assert_eq!(
        bed6,
        "chr1\t100\t200\tgene:1\t0\t+\n\
         chr1\t100\t150\tex1\t42.5\t+\n\
         chr1\t120\t180\t.\t1e-3\t-\n\
         chr2\t4\t5\t.\t0\t.\n"
    );

    let cfg_bed3 = Config {
        format: Format::Gff3,
        feature_type: "exon".to_string(),
        bed_columns: 3,
        name_attribute: "ID".to_string(),
    };
    let bed3 = convert(gff3.as_bytes(), &cfg_bed3);
    assert_eq!(bed3, "chr1\t100\t150\nchr2\t4\t5\n");
}

#[test]
fn hand_derived_gtf_exon_projection_with_transcript_id() {
    let gtf = concat!(
        "#!genome-build GRCh38\n",
        "chr1\tHAVANA\tgene\t1001\t1500\t.\t+\t.\tgene_id \"ENSG0001\"; gene_name \"GENE1\";\n",
        "chr1\tHAVANA\texon\t1001\t1100\t.\t+\t.\tgene_id \"ENSG0001\"; transcript_id \"ENST0001\"; exon_number 1;\n",
        "chr1\tHAVANA\tCDS\t1021\t1080\t95.0\t+\t0\tgene_id \"ENSG0001\"; transcript_id \"ENST0001\";\n",
        "chr2\tHAVANA\texon\t51\t130\t12.5\t-\t.\tgene_id \"ENSG0002\"; transcript_id \"ENST0002\";\n",
        "chr2\tHAVANA\texon\t201\t250\t.\t-\t.\tgene_id \"ENSG0002\"; transcript_id \"ENST0002\";\n",
    );

    let cfg = Config {
        format: Format::Gtf,
        feature_type: "exon".to_string(),
        bed_columns: 6,
        name_attribute: "transcript_id".to_string(),
    };
    let out = convert(gtf.as_bytes(), &cfg);
    assert_eq!(
        out,
        "chr1\t1000\t1100\tENST0001\t0\t+\n\
         chr2\t50\t130\tENST0002\t12.5\t-\n\
         chr2\t200\t250\tENST0002\t0\t-\n"
    );
}

#[test]
fn empty_name_attribute_and_no_matching_feature_type() {
    let gff3 = b"chr1\tsrc\tgene\t1\t10\t.\t.\t.\tID=g1\n";
    let cfg_empty_name = Config {
        format: Format::Gff3,
        feature_type: String::new(),
        bed_columns: 6,
        name_attribute: String::new(),
    };
    assert_eq!(convert(gff3, &cfg_empty_name), "chr1\t0\t10\t.\t0\t.\n");

    let cfg_no_match = Config {
        format: Format::Gff3,
        feature_type: "CDS".to_string(),
        bed_columns: 6,
        name_attribute: "ID".to_string(),
    };
    assert_eq!(convert(gff3, &cfg_no_match), "");
}

#[test]
fn config_parsing_and_error_contracts() {
    let c = parse_config(br#"{"format":"gff3"}"#).unwrap();
    assert_eq!(c, Config::new(Format::Gff3));

    let c2 = parse_config(
        br#"{"bedColumns":3,"featureType":"exon","format":"gtf","nameAttribute":"gene_id"}"#,
    )
    .unwrap();
    assert_eq!(c2.format, Format::Gtf);
    assert_eq!(c2.feature_type, "exon");
    assert_eq!(c2.bed_columns, 3);
    assert_eq!(c2.name_attribute, "gene_id");

    for bad in [
        &b"{}"[..],
        br#"{"format":"bed"}"#,
        br#"{"format":"gff3","bedColumns":4}"#,
        br#"{"format":"gff3","bedColumns":5}"#,
        br#"{"format":"gff3","bedColumns":"6"}"#,
        br#"{"format":"gff3","extra":true}"#,
        br#"{"format":"gff3","format":"gtf"}"#,
        b"[]",
    ] {
        assert!(
            matches!(parse_config(bad), Err(Error::InvalidConfig(_))),
            "expected InvalidConfig for {:?}",
            std::str::from_utf8(bad)
        );
    }

    let mut out = Vec::new();
    let err = gff_to_bed(
        &b"chr1\tsrc\texon\t200\t100\t.\t+\t.\tID=inv\n"[..],
        &mut out,
        &Config::new(Format::Gff3),
        &Limits::default(),
    )
    .unwrap_err();
    match err {
        Error::GffIo(g) => {
            assert_eq!(
                g.kind(),
                GffIoErrorKind::InvalidInterval {
                    start: 200,
                    end: 100
                }
            );
        }
        other => panic!("unexpected error: {other}"),
    }
}
