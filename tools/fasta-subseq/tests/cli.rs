//! Binary-level checks: stdin/stdout, exit statuses, warnings, region files.

use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run(args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fasta-subseq"))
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

const FA: &[u8] = b">chr1 desc\nACGTACGTAC\n>chr2\nTTTTGGGG\n";

#[test]
fn extracts_in_request_order() {
    let o = run(&["chr2:3-6", "chr1:2-4", "--wrap", "2"], FA);
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert_eq!(text(&o.stdout), ">chr2:3-6\nTT\nGG\n>chr1:2-4\nCG\nT\n");
    assert!(o.stderr.is_empty());
}

#[test]
fn clipping_warns() {
    let o = run(&["chr2:7-20"], FA);
    assert!(o.status.success());
    assert_eq!(text(&o.stdout), ">chr2:7-20\nGG\n");
    assert_eq!(
        text(&o.stderr),
        "fasta-subseq: warning: region 'chr2:7-20': end 20 is past the record length 8; clipped to 8\n"
    );
}

#[test]
fn region_file_follows_arguments() {
    let dir = std::env::temp_dir().join(format!("fasta-subseq-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("regions.txt");
    std::fs::write(&path, "  chr1:1-2 \r\n\nchr2\n").unwrap();
    let o = run(&["chr2:1-1", "--regions", path.to_str().unwrap()], FA);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert_eq!(
        text(&o.stdout),
        ">chr2:1-1\nT\n>chr1:1-2\nAC\n>chr2\nTTTTGGGG\n"
    );
}

#[test]
fn errors_leave_no_output() {
    for (args, code, status) in [
        (&["chr3"][..], "E_REGION_NOT_FOUND", 3),
        (&["chr2:9-10"][..], "E_REGION_RANGE", 3),
        (&["chr1:0-1"][..], "E_REGION_SYNTAX", 3),
        (&["chr1", "--max-buffer", "5"][..], "E_BUFFER_LIMIT", 3),
        (&[][..], "E_USAGE", 2),
    ] {
        let o = run(args, FA);
        assert_eq!(o.status.code(), Some(status), "{args:?}");
        assert!(
            text(&o.stderr).contains(&format!("error[{code}]")),
            "{args:?}: {}",
            text(&o.stderr)
        );
        assert!(o.stdout.is_empty(), "{args:?}");
    }
}
