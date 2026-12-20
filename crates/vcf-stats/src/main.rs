//! Native CLI for `moonwater.vcf-stats`.
//!
//! Prints exact canonical JSON by default (matching `specs/tools/vcf-stats-v1.md`)
//! or a human-readable summary table with `--human`.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_vcf_stats::{compute_vcf_stats, Config, Error, Limits, VcfStats};

const USAGE: &str = "\
Usage: moonwater-vcf-stats [OPTIONS] [FILE]

Computes exact streaming genome-wide and per-chromosome variant summary
statistics over plain-text VCF 4.x input. Reads from stdin when FILE is
omitted or `-`.

Scientific configuration:
  --include-sv-breakdown       Emit additive bndCount and svTypeCounts fields (default: off)

Execution settings (never change scientific results):
  --max-records <COUNT>        Maximum input VCF records (default: 50000000)
  --max-line-bytes <BYTES>     Maximum bytes per input line (default: 1048576)
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)

Display:
  --human                      Print a human-readable table instead of canonical JSON
  -h, --help                   Show this help text
";

struct CliArgs {
    config: Config,
    limits: Limits,
    human: bool,
    path: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
const SMALL_FILE_THREAD_BYPASS_BYTES: u64 = 128 * 1024;

#[derive(Clone, Copy)]
enum ThreadsSpec {
    Auto,
    Fixed(usize),
}

fn parse_threads_spec(raw: &str) -> Result<ThreadsSpec, String> {
    if raw == "auto" {
        return Ok(ThreadsSpec::Auto);
    }
    let n = raw.parse::<usize>().map_err(|_| {
        format!("invalid --threads `{raw}` (expected positive integer >= 1 or `auto`)")
    })?;
    if n == 0 {
        return Err("--threads must be >= 1 or `auto`".to_string());
    }
    Ok(ThreadsSpec::Fixed(n))
}

fn resolve_threads(spec: ThreadsSpec, input_paths: &[&std::path::Path]) -> usize {
    match spec {
        ThreadsSpec::Fixed(n) => n,
        ThreadsSpec::Auto => {
            #[cfg(target_arch = "wasm32")]
            {
                let _ = input_paths;
                1
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                if !input_paths.is_empty()
                    && input_paths.iter().all(|p| {
                        *p != std::path::Path::new("-")
                            && std::fs::metadata(p)
                                .map(|m| m.is_file() && m.len() < SMALL_FILE_THREAD_BYPASS_BYTES)
                                .unwrap_or(false)
                    })
                {
                    return 1;
                }
                std::thread::available_parallelism()
                    .map(std::num::NonZeroUsize::get)
                    .unwrap_or(1)
            }
        }
    }
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut threads_spec = ThreadsSpec::Auto;
    let mut human = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--human" => human = true,
            "--include-sv-breakdown" => config.include_sv_breakdown = true,
            "--max-records" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-records requires an integer".to_string())?;
                limits.max_records = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-records `{value}`"))?;
            }
            "--max-line-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-line-bytes requires an integer".to_string())?;
                limits.max_line_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-line-bytes `{value}`"))?;
            }
            "--threads" => {
                let value = iter.next().ok_or_else(|| {
                    "--threads requires a positive integer >= 1 or `auto`".to_string()
                })?;
                threads_spec = parse_threads_spec(&value)?;
            }
            "-" => {
                if path.is_some() {
                    return Err("at most one input file may be provided".to_string());
                }
                path = Some("-".to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            file => {
                if path.is_some() {
                    return Err("at most one input file may be provided".to_string());
                }
                path = Some(file.to_string());
            }
        }
    }

    let input_paths: Vec<&std::path::Path> = path
        .as_deref()
        .map(std::path::Path::new)
        .into_iter()
        .collect();
    limits.threads = resolve_threads(threads_spec, &input_paths);
    Ok(Some(CliArgs {
        config,
        limits,
        human,
        path,
    }))
}

fn format_human(s: &VcfStats) -> String {
    let titv = s
        .ti_tv_ratio()
        .map_or_else(|| "null".to_string(), |v| format!("{v:.4}"));
    let pass_pct = s
        .pass_rate()
        .map_or_else(|| "null".to_string(), |v| format!("{:.2}%", v * 100.0));

    let mut out = format!(
        "samples:       {}\n\
         chromosomes:   {}\n\
         records:       {} (PASS: {}, rate: {pass_pct}, derived)\n\
         snps:          {} (Ts: {}, Tv: {}, Ti/Tv: {titv}, derived)\n\
         indels:        {}\n\
         mnps:          {}\n\
         multiallelic:  {}\n\
         other:         {}\n",
        s.sample_count,
        s.chrom_count,
        s.record_count,
        s.pass_count,
        s.snp_count,
        s.ts_count,
        s.tv_count,
        s.indel_count,
        s.mnp_count,
        s.multiallelic_count,
        s.other_count,
    );
    if s.include_sv_breakdown {
        let _ = writeln!(out, "bnds:          {}", s.bnd_count);
        for (sv_type, count) in &s.sv_type_counts {
            let _ = writeln!(out, "sv[{sv_type}]:     {count}");
        }
    }
    if !s.chromosomes.is_empty() {
        out.push_str("\nCHROM\tRECORDS\tPASS\tSNPS\tTS\tTV\tINDELS\tMNPS\tMULTIALLELIC\tOTHER\n");
        for c in &s.chromosomes {
            let _ = writeln!(
                out,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                c.chrom,
                c.record_count,
                c.pass_count,
                c.snp_count,
                c.ts_count,
                c.tv_count,
                c.indel_count,
                c.mnp_count,
                c.multiallelic_count,
                c.other_count,
            );
        }
    }
    out
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let stats = match args.path.as_deref() {
        None | Some("-") => {
            let stdin = io::stdin();
            compute_vcf_stats(stdin.lock(), &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            compute_vcf_stats(
                BufReader::with_capacity(256 * 1024, file),
                &args.config,
                &args.limits,
            )
        }
    }
    .map_err(|err| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            e if e.is_limit() => 4,
            Error::VcfIo(v) if v.kind() == moonwater_vcfio::ErrorKind::Io => 1,
            _ => 2,
        };
        (code, err.to_string())
    })?;

    let mut stdout = io::stdout().lock();
    if args.human {
        stdout
            .write_all(format_human(&stats).as_bytes())
            .map_err(|e| (1, format!("write failed: {e}")))?;
    } else {
        stdout
            .write_all(&stats.to_canonical_json())
            .and_then(|()| stdout.write_all(b"\n"))
            .map_err(|e| (1, format!("write failed: {e}")))?;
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
