//! Binary-level checks: stdin/stdout, exit statuses, summaries, and pipes.

use std::io::{Read, Write};
use std::process::{Command, Output, Stdio};

fn run(args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_seq-filter"))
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

#[test]
fn filters_fastq_and_reports() {
    let input = b"@r1\nACGT\n+\nIIII\n@r2\nAC\n+\nII\n@r3\nACGT\n+\n####\n";
    let o = run(&["--min-len", "3", "--min-mean-qual=20"], input);
    assert!(o.status.success());
    assert_eq!(text(&o.stdout), "@r1\nACGT\n+\nIIII\n");
    assert_eq!(text(&o.stderr), "seq-filter: read 3, kept 1, dropped 2\n");
}

#[test]
fn identity_is_announced() {
    let o = run(&[], b">a\nAC\nGT\n");
    assert!(o.status.success());
    assert_eq!(text(&o.stdout), ">a\nACGT\n");
    assert_eq!(
        text(&o.stderr),
        "seq-filter: no thresholds set; every record is kept\nseq-filter: read 1, kept 1, dropped 0\n"
    );
}

#[test]
fn usage_errors() {
    for (args, input) in [
        (&["--min-len", "5", "--max-len", "4"][..], &b""[..]),
        (&["--min-mean-qual", "20"][..], &b">a\nA\n"[..]),
        (&["--min-mean-qual", "94"][..], &b""[..]),
        (&["--min-len", "-1"][..], &b""[..]),
        (&["--wrap", "60"][..], &b"@a\nA\n+\nI\n"[..]),
    ] {
        let o = run(args, input);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(text(&o.stderr).contains("error[E_USAGE]"), "{args:?}");
    }
}

#[test]
fn closed_stdout_is_not_an_error() {
    // Enough output to fill the pipe, then the reader goes away.
    let mut input = Vec::new();
    for i in 0..50_000 {
        input.extend_from_slice(format!(">r{i}\nACGTACGTACGT\n").as_bytes());
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_seq-filter"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let mut first = [0u8; 16];
    child.stdout.take().unwrap().read_exact(&mut first).unwrap();
    // stdout handle dropped here: the pipe is closed.
    let status = child.wait().unwrap();
    writer.join().unwrap();
    assert_eq!(status.code(), Some(0));
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert!(!err.contains("error["), "{err}");
}
