//! Binary-level checks: stdin/stdout, exit statuses, and error lines.

use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run(args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_seq-stats"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    child.wait_with_output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8(b.to_vec()).unwrap()
}

const HEADER: &str = "format\tnum_seqs\tsum_len\tmin_len\tmax_len\tn50\tgc\tn\n";

#[test]
fn reads_stdin_and_dash() {
    for args in [&[][..], &["-"][..]] {
        let o = run(args, b"@a\nACGT\n+\nIIII\n");
        assert!(o.status.success());
        assert_eq!(
            text(&o.stdout),
            format!("{HEADER}FASTQ\t1\t4\t4\t4\t4\t2\t0\n")
        );
        assert!(o.stderr.is_empty());
    }
}

#[test]
fn empty_input() {
    let o = run(&[], b"");
    assert!(o.status.success());
    assert_eq!(text(&o.stdout), format!("{HEADER}-\t0\t0\t0\t0\t0\t0\t0\n"));
    let o = run(&["--format", "fasta"], b"");
    assert_eq!(
        text(&o.stdout),
        format!("{HEADER}FASTA\t0\t0\t0\t0\t0\t0\t0\n")
    );
}

#[test]
fn error_statuses_and_lines() {
    let o = run(&["--bogus"], b"");
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(
        text(&o.stderr),
        "seq-stats: error[E_USAGE]: unknown option '--bogus'\n"
    );

    let o = run(&[], b"ACGT\n");
    assert_eq!(o.status.code(), Some(3));
    assert!(text(&o.stderr).starts_with("seq-stats: error[E_FORMAT_DETECT]:"));

    let o = run(&[], &[0x1f, 0x8b, 8, 0, 0, 0]);
    assert_eq!(o.status.code(), Some(3));
    assert!(text(&o.stderr).starts_with("seq-stats: error[E_COMPRESSED_INPUT]:"));

    let o = run(&[], b"@a\nAC\n+\nII\n@b\nAC\n+\nI\n");
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(
        text(&o.stderr),
        "seq-stats: error[E_PARSE]: FASTQ sequence has 2 bytes but quality has 1 (record 2, line 8)\n"
    );
    assert!(o.stdout.is_empty(), "no partial result on error");

    let o = run(&["/nonexistent/x.fa"], b"");
    assert_eq!(o.status.code(), Some(4));
}

#[test]
fn version() {
    let o = run(&["--version"], b"");
    assert!(o.status.success());
    assert_eq!(text(&o.stdout), "seq-stats 0.1.0\nalgorithm seq-stats/1\n");
}
