//! Native standalone CLI for `moonwater.fastq-pair-check`.
//!
//! Streams two plain-text four-line FASTQ inputs (`--r1`/`-1` and `--r2`/`-2`)
//! in lockstep and emits an exact canonical JSON audit report (or human summary)
//! to stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::process::ExitCode;

use moonwater_fastq_pair_check::{
    check_fastq_pairs, Config, Error, IdMatching, Limits, MismatchPolicy,
};

const USAGE: &str = "\
Usage: moonwater-fastq-pair-check -1 <R1.fq> -2 <R2.fq> [OPTIONS]

Streaming O(L_max)-RAM paired-end FASTQ (R1/R2) lockstep synchronization
pre-flight auditor. Either -1 or -2 (but not both) may be `-` to read stdin.

Required inputs:
  -1, --r1 <PATH>                 Plain-text four-line FASTQ Read 1 (or `-` for stdin)
  -2, --r2 <PATH>                 Plain-text four-line FASTQ Read 2 (or `-` for stdin)

Scientific configuration:
  --id-matching <MODE>            illumina | exact (default: illumina)
  --mismatch-policy <POLICY>      report | reject (default: report)

Execution settings (never change scientific results):
  --max-record-bytes <BYTES>      Maximum bytes per FASTQ record (default: 1073741824)
  --max-records <COUNT>           Maximum records per input stream (default: 50000000)
  --human                         Print a human-readable summary instead of canonical JSON
  -h, --help                      Show this help text
";

struct CliArgs {
    r1_path: String,
    r2_path: String,
    config: Config,
    limits: Limits,
    human: bool,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut r1_path: Option<String> = None;
    let mut r2_path: Option<String> = None;
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut human = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--human" => human = true,
            "-1" | "--r1" => {
                if r1_path.is_some() {
                    return Err("duplicate -1/--r1 option".to_string());
                }
                r1_path = Some(
                    iter.next()
                        .ok_or_else(|| "-1/--r1 requires a file path or `-`".to_string())?,
                );
            }
            "-2" | "--r2" => {
                if r2_path.is_some() {
                    return Err("duplicate -2/--r2 option".to_string());
                }
                r2_path = Some(
                    iter.next()
                        .ok_or_else(|| "-2/--r2 requires a file path or `-`".to_string())?,
                );
            }
            "--id-matching" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--id-matching requires illumina or exact".to_string())?;
                config.id_matching = IdMatching::parse(&value).map_err(|e| e.to_string())?;
            }
            "--mismatch-policy" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--mismatch-policy requires report or reject".to_string())?;
                config.mismatch_policy =
                    MismatchPolicy::parse(&value).map_err(|e| e.to_string())?;
            }
            "--max-record-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-record-bytes requires an integer".to_string())?;
                limits.max_record_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-record-bytes `{value}`"))?;
            }
            "--max-records" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-records requires an integer".to_string())?;
                limits.max_records = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-records `{value}`"))?;
            }
            other => {
                return Err(format!("unknown argument `{other}`"));
            }
        }
    }

    let r1_path = r1_path.ok_or_else(|| "missing required -1/--r1 <PATH>".to_string())?;
    let r2_path = r2_path.ok_or_else(|| "missing required -2/--r2 <PATH>".to_string())?;
    if r1_path == "-" && r2_path == "-" {
        return Err("at most one of -1 or -2 may read from stdin (`-`)".to_string());
    }

    Ok(Some(CliArgs {
        r1_path,
        r2_path,
        config,
        limits,
        human,
    }))
}

fn open_input(path: &str) -> Result<Box<dyn BufRead>, (u8, String)> {
    if path == "-" {
        Ok(Box::new(BufReader::with_capacity(256 * 1024, io::stdin())))
    } else {
        let file = File::open(path).map_err(|e| (1, format!("failed to open `{path}`: {e}")))?;
        Ok(Box::new(BufReader::with_capacity(256 * 1024, file)))
    }
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let r1_reader = open_input(&args.r1_path)?;
    let r2_reader = open_input(&args.r2_path)?;

    let report =
        check_fastq_pairs(r1_reader, r2_reader, &args.config, &args.limits).map_err(|err| {
            let code = match &err {
                Error::InvalidConfig(_) => 3,
                e if e.is_limit() => 4,
                Error::SeqIo { source, .. } if source.kind() == moonwater_seqio::ErrorKind::Io => 1,
                Error::SeqIo { .. } | Error::InvalidReadId { .. } | Error::PairMismatch(_) => 2,
                Error::TooManyRecords { .. } | Error::Overflow => 4,
            };
            (code, err.to_string())
        })?;

    let stdout = io::stdout();
    let mut handle = stdout.lock();
    if args.human {
        writeln!(handle, "synchronized:   {}", report.synchronized)
            .and_then(|()| writeln!(handle, "id_matching:    {}", report.id_matching.as_str()))
            .and_then(|()| {
                writeln!(
                    handle,
                    "mismatch_policy:{}",
                    report.mismatch_policy.as_str()
                )
            })
            .and_then(|()| {
                writeln!(
                    handle,
                    "r1_records:     {} ({} bases)",
                    report.r1_records, report.r1_bases
                )
            })
            .and_then(|()| {
                writeln!(
                    handle,
                    "r2_records:     {} ({} bases)",
                    report.r2_records, report.r2_bases
                )
            })
            .and_then(|()| writeln!(handle, "matched_pairs:  {}", report.matched_pairs))
            .and_then(|()| writeln!(handle, "mismatch_count: {}", report.mismatch_count))
            .and_then(|()| match &report.first_mismatch {
                Some(m) => writeln!(handle, "first_mismatch: {m}"),
                None => writeln!(handle, "first_mismatch: none"),
            })
            .map_err(|e| (1, format!("failed to write stdout: {e}")))?;
    } else {
        handle
            .write_all(&report.to_canonical_json())
            .and_then(|()| handle.write_all(b"\n"))
            .and_then(|()| handle.flush())
            .map_err(|e| (1, format!("failed to write stdout: {e}")))?;
    }

    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err((code, msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(code)
        }
    }
}
