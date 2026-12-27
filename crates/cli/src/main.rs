//! Unified, agent-friendly `moonwater` CLI.
//!
//! Subcommands:
//!   moonwater list [--json]
//!   moonwater describe <tool-id[@version]> [--json]
//!   moonwater doctor [--json]
//!   moonwater run <tool-id[@version]> (--config <JSON> | --config-file <PATH>) [--echo-config] [--decompress gzip] [--threads N] [--input FILE | FILE] [--output FILE] [--receipt FILE]
//!   moonwater seq-stats --format <fasta|fastq> [OPTIONS] [FILE]
//!   moonwater bam-stats [OPTIONS] [FILE]
//!   moonwater vcf-stats [OPTIONS] [FILE]
//!   moonwater bed-stats [OPTIONS] [FILE]
//!   moonwater gff-stats --format <gff3|gtf> [OPTIONS] [FILE]
//!   moonwater seq-detect [OPTIONS] [FILE]
//!   moonwater check-recipe <recipe.json> [--json]
//!   moonwater run-recipe <recipe.json> [--decompress gzip] [--threads N] [--input FILE] [--output FILE] [--receipt FILE]
//!   moonwater verify-receipt <receipt.json> [--input FILE | --input-port NAME=FILE] [--recipe FILE] [--output FILE] [--threads N] [--json]
//!   moonwater copy <tool-id[@version]> --to <DIR> [--with-seqio] [--with-bedio] [--with-vcfio] [--with-gffio] [--with-tests] [--force] [--json]
//!   moonwater vendor (<tool-id[@version]> --out <DIR> [--force] | --list) [--json]
//!   moonwater compile-recipe <recipe.json> --out <DIR> [--target <native|wasm32-unknown-unknown|wasm32-wasip1>] [--profile <release|dev>] [--emit-only] [--verify-input <FILE> | --verify-input-port <NAME>=<FILE>] [--force] [--json]
//!   moonwater mcp [--root <DIR>] [--read-only] [--max-inline-bytes <BYTES>]
//!
//! All errors are emitted as compact structured JSON on stderr with contract exit
//! codes: 2 = input/receipt error, 3 = config/usage/recipe error, 4 = resource limit, 1 = I/O.

#![forbid(unsafe_code)]
// `CliError` is a flat diagnostic struct with optional context fields (ADR-0010)
// returned only at cold CLI orchestration boundaries, never in per-record loops.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_cli::gzip_stream::{
    new_gzip_error_slot, take_gzip_error, LazyFileWriter, StreamingGzipReader,
};
use moonwater_cli::json::{parse_json, JsonValue};
use moonwater_cli::receipt::{
    canonical_recipe_sha256, digest_mismatch_error, parse_receipt, recipe_hash_mismatch_error,
    recipe_identity_mismatch_error, Receipt, ReceiptDecompress, ReceiptKind, StreamDigest,
    VerificationReport,
};
use moonwater_cli::sha256::{
    hash_reader, hex_digest, BufferedHashingWriter, HashingBufReader, Sha256,
    SharedHashingBufReader, DEFAULT_IO_BUFFER_BYTES,
};
use moonwater_cli::{
    check_recipe, copy_tool_source, find_tool, list_tools_human, list_tools_json,
    run_bed_nuc_indexed, run_recipe, run_recipe_multi, run_recipe_named_outputs, run_tool,
    run_tool_multi, run_tool_variadic, run_vcf_normalize_indexed, tool_input_port_specs,
    tool_input_ports, validate_tool_config, validated_recipe_json, CliError, ExecLimits,
    RecipeInputStreams, ToolEntry, EXIT_IO, EXIT_OK,
};

const USAGE: &str = "\
Usage: moonwater [--error-format <json|text>] <COMMAND> [OPTIONS]

Agent-friendly, zero-dependency CLI for Moonwater bioinformatics microtools.

Global options:
  --error-format <json|text>
      Format errors on stderr as canonical JSON (default: json) or human-readable
      text (text). Accepted before or after <COMMAND>; never alters exit codes,
      stdout, provenance receipts, or scientific results (ADR-0010).
  -V, --version
      Print `moonwater <version>` and exit 0.

Commands:
  version
      Print `moonwater <version>` and exit 0.

  doctor [--json]
      Run offline, deterministic, privacy-safe self-checks (catalog registry,
      NIST FIPS 180-4 SHA-256 vectors, and in-memory execution + receipt round-trip).

  list [--json]
      List built-in microtools with ports, defaults, and analytical Big-O complexity.

  describe <tool-id[@version]> [--json]
      Print a tool's exact contract manifest (ports, config schema, Big-O, examples).

  run <tool-id[@version]> (--config <JSON> | --config-file <PATH>) [OPTIONS] [FILE]
      Execute one microtool using its exact scientific JSON configuration.
      For single-input tools, an optional trailing positional [FILE] binds `--input <FILE>`.
      Options:
        --input <FILE>                 Single-input file path (default: stdin, or `-`)
        --input-port <NAME>=<FILE>     Named input port binding (repeatable; required for multi-input tools; at most one `-` for stdin)
        --output <FILE>                Output file path (default: stdout, or `-`)
        --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success (ADR-0008)
        --echo-config                  Print resolved canonical JSON config notice to stderr after validation (never alters stdout or receipts)
        --decompress <CODEC>           Explicit opt-in input decompression before execution (supported: gzip; single-input tools)
        --decompress-port <NAME>=gzip  Explicit opt-in per-port gzip/BGZF decompression (repeatable; supported on multi-input and single-input tools)
        --reference-fai <FILE>         SAMtools .fai index for O(window)-RAM GRCh38-safe reference loading (vcf-normalize, bed-nuc; never alters output)
        --threads <N|auto>             Intra-tool worker threads >= 1 or `auto` (default: auto on native, 128 KiB small-file bypass; 1 on wasm32)
        --max-record-bytes <BYTES>     Execution limit per sequence record
        --max-line-bytes <BYTES>       Execution limit per BED/VCF/GFF line (default: 1048576)
        --max-records <COUNT>          Execution limit on record/interval count
        --max-distinct-kmers <COUNT>   Execution limit on distinct k-mers (seq-kmer)
        --max-leading-empty-lines <N>  Execution limit on leading blank lines (seq-detect)
        --max-input-bytes <BYTES>      Execution limit on input bytes (bed-nuc, bed-windows)
        --max-output-bytes <BYTES>     Execution limit on output / decompressed bytes
        --max-decompressed-bytes <N>   Execution limit on decompressed BAM bytes (bam-allele-counts, bam-depth, bam-mod-pileup, bam-stats; default: 4294967296)

  seq-stats --format <fasta|fastq> [OPTIONS] [FILE]
      Shortcut for `moonwater.seq-stats@1.0.0` (`--format`/`-f` required; never guessed from filename).
      Options: -f/--format <fasta|fastq>, -i/--input <FILE>, -o/--output <FILE>, --decompress gzip, --threads <N|auto>, --receipt <FILE>, --echo-config, --max-record-bytes <BYTES>, --max-records <COUNT>, --max-output-bytes <BYTES>

  bam-stats [OPTIONS] [FILE]
      Shortcut for `moonwater.bam-stats@1.0.0` (natively BGZF/gzip SAMv1 BAM).
      Options: --require-bgzf-eof, -i/--input <FILE>, -o/--output <FILE>, --threads <N|auto>, --receipt <FILE>, --echo-config, --max-decompressed-bytes <N>

  vcf-stats [OPTIONS] [FILE]
      Shortcut for `moonwater.vcf-stats@1.0.0`.
      Options: --include-sv-breakdown, -i/--input <FILE>, -o/--output <FILE>, --decompress gzip, --threads <N|auto>, --receipt <FILE>, --echo-config, --max-line-bytes <BYTES>, --max-records <COUNT>, --max-output-bytes <BYTES>

  bed-stats [OPTIONS] [FILE]
      Shortcut for `moonwater.bed-stats@1.0.0`.
      Options: -i/--input <FILE>, -o/--output <FILE>, --decompress gzip, --receipt <FILE>, --echo-config, --max-line-bytes <BYTES>, --max-records <COUNT>, --max-output-bytes <BYTES>

  gff-stats --format <gff3|gtf> [OPTIONS] [FILE]
      Shortcut for `moonwater.gff-stats@1.0.0` (`--format`/`-f` required; never guessed from filename).
      Options: -f/--format <gff3|gtf>, -i/--input <FILE>, -o/--output <FILE>, --decompress gzip, --receipt <FILE>, --echo-config, --max-line-bytes <BYTES>, --max-records <COUNT>, --max-output-bytes <BYTES>

  seq-detect [OPTIONS] [FILE]
      Shortcut for `moonwater.seq-detect@1.0.0`.
      Options: -i/--input <FILE>, -o/--output <FILE>, --decompress gzip, --receipt <FILE>, --echo-config, --max-leading-empty-lines <N>, --max-output-bytes <BYTES>

  slice --input <FILE> --index <BAI|TBI|CSI> --region <CHR[:START-END]> [OPTIONS]
      Pure-Rust BGZF random-access region slicer for indexed BAM (.bai/.csi) and Tabix (.tbi/.csi) files (ADR-0017 Pillar 5).
      Options: --input/-i <FILE>, --index/-x <FILE>, --region/-r <REGION>, --no-header, --threads <N|auto>, --output/-o <FILE>, --max-decompressed-bytes <N>

  faidx --fasta <FASTA> (--fai <FAI> --region <CHR[:START-END]> | --build-fai) [OPTIONS]
      Pure-Rust SAMtools .fai FASTA index builder and O(window)-RAM subsequence extractor (ADR-0017 Pillar 5).
      Options: --fasta/-f <FILE>, --fai <FILE>, --region/-r <REGION>, --build-fai, --line-width <N>, --output/-o <FILE>

  bam-allele-counts --alignments <BAM> --sites <VCF> [OPTIONS]
      Compute exact per-site base and deletion allele counts (A/C/G/T/N/del, depth, altFraction, maf) at VCF 4.x biallelic SNP sites.
      Options:
        -a, --alignments <FILE>        Input BGZF/gzip SAMv1 BAM file (or `-` for stdin)
        -s, --sites <FILE>             Input plain-text VCF 4.x SNP sites file (or `-` for stdin)
        --min-mapq <0..=255>           Minimum mapping quality (default: 0; excludes 255 when > 0)
        --min-baseq <0..=93>           Minimum Phred base quality (default: 0; excludes 0xFF when > 0; D unaffected)
        --include-non-primary          Include secondary/QC-fail/duplicate/supplementary reads (primaryOnly=false)
        --non-snp-policy <POL>         reject | skip (default: reject)
        --chrom-mismatch-policy <POL>  reject | ignore (default: reject; alias: --chrom-mismatch)
        --require-bgzf-eof             Fail closed if trailing 28-byte BGZF EOF marker is absent
        -o, --output <FILE>            Output file path (default: stdout, or `-`)
        --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success (ADR-0008)
        --max-decompressed-bytes <N>   Execution limit on decompressed BAM bytes (default: 4294967296)
        --max-line-bytes <BYTES>       Execution limit per VCF line (default: 1048576)
        --max-records <COUNT>          Execution limit on VCF record count (default: 50000000)

  bed-nuc --intervals <BED> --reference <FASTA> [OPTIONS]
      Profile exact per-interval nucleotide composition (AT/GC fractions, A/C/G/T/N/other/masked counts, seqLen).
      Options:
        --intervals <FILE>             Input BED3+ intervals file (or `-` for stdin; alias: -b)
        --reference <FILE>             Reference FASTA file (or `-` for stdin; alias: -f)
        --reference-fai <FILE>         SAMtools .fai index for O(1)-RAM GRCh38-safe reference loading
        --gc-denominator <MODE>        total | acgt (default: total)
        --chrom-mismatch-policy <POL>  reject | ignore (default: reject)
        --decompress <CODEC>           Optional opt-in gzip/BGZF decompression of gzip-magic inputs (supported: gzip)
        --output <FILE>                Output file path (default: stdout, or `-`; alias: -o)
        --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success (ADR-0008)
        --max-input-bytes <BYTES>      Execution limit on input bytes per port / combined
        --max-output-bytes <BYTES>     Execution limit on output bytes (default: 1073741824)
        --max-line-bytes <BYTES>       Execution limit per BED line (default: 1048576)
        --max-record-bytes <BYTES>     Execution limit per FASTA contig (default: 1073741824)
        --max-records <COUNT>          Execution limit on record count per stream (default: 50000000)

  bed-windows --window-size <N> [OPTIONS] [FILE]
      Partition a .chrom.sizes or .fa.fai genome table into BED3/BED4 windows (moonwater.bed-windows).
      Options: --window-size/-w <N>, --step-size/-s <N>, --min-window-size <N>, --emit-name, --input/-i <FILE>, --output/-o <FILE>, --decompress gzip, --receipt <FILE>, --max-input-bytes <BYTES>, --max-output-bytes <BYTES>, --max-line-bytes <BYTES>, --max-records <COUNT>

  chrom-rename --format <bed|vcf|gff|chrom_sizes> --aliases <FILE> [OPTIONS]
      Deterministically rename chromosome/contig names across BED3+, VCF 4.x, GFF3/GTF, or .chrom.sizes/.fa.fai (moonwater.chrom-rename).
      Options: --format/-f <FORMAT>, --aliases/-a <FILE>, --unmapped-policy/-u <reject|keep|drop>, --input/-i <FILE>, --output/-o <FILE>, --decompress gzip, --receipt <FILE>, --max-line-bytes <BYTES>, --max-records <COUNT>, --max-input-bytes <BYTES>, --max-output-bytes <BYTES>

  mlp-infer --model <SAFETENSORS> --config <JSON|@FILE> [OPTIONS]
      Deterministic, zero-dependency frozen-model MLP/dense inference over TSV or BED4+ features (moonwater.mlp-infer; scientificValidation: not-provided).
      Options: --model/-m <FILE>, --features/-f <FILE>, --config/-c <JSON|@FILE>, --output/-o <FILE>, --receipt <FILE>, --max-line-bytes <BYTES>, --max-records <COUNT>, --max-input-bytes <BYTES>, --max-output-bytes <BYTES>

  check-recipe <recipe.json> [--json]
      Validate pinned tool versions, step configs, and port/semantic compatibility.

  run-recipe <recipe.json> [OPTIONS]
      Validate and execute a linear, single-root fan-out, or multi-port acyclic DAG recipe in-process (ADR-0005, ADR-0009, ADR-0011).
      Options: --input <FILE>, --input-port <NAME>=<FILE> (repeatable; required for multi-input recipes), --output <FILE>, --receipt <FILE>, --decompress <CODEC>, --decompress-port <NAME>=gzip (repeatable), --threads <N|auto>, --max-record-bytes <BYTES>, --max-line-bytes <BYTES>, --max-records <COUNT>, --max-distinct-kmers <COUNT>, --max-input-bytes <BYTES>, --max-output-bytes <BYTES>, --max-decompressed-bytes <BYTES>

  verify-receipt <receipt.json> [OPTIONS]
      Offline-verify a SHA-256 provenance receipt by hashing inputs and re-executing the pinned tool or recipe (ADR-0008).
      Options:
        --input <FILE>                 Single-input file path (default: stdin, or `-`)
        --input-port <NAME>=<FILE>     Named input port binding (repeatable; required for multi-input tools and recipes)
        --recipe <FILE>                Recipe JSON file (required when receipt kind is `recipe`)
        --output <FILE>                Optional existing output artifact to verify against receipt.output
        --threads <N|auto>             Worker threads >= 1 or `auto` (default: auto; receipts verify cleanly under any thread count)
        --json                         Emit canonical JSON verification report
        (also accepts --max-record-bytes, --max-line-bytes, --max-records, --max-distinct-kmers, --max-leading-empty-lines, --max-input-bytes, --max-output-bytes, --max-decompressed-bytes)

  copy <tool-id[@version]> --to <DIR> [--with-seqio] [--with-bedio] [--with-vcfio] [--with-gffio] [--with-tests] [--force] [--json]
      Copy a microtool's self-contained Rust source (MIT OR Apache-2.0) into your repo.

  vendor (<tool-id[@version]> --out <DIR> [--force] | --list) [--json]
      Emit a ready-to-compile, zero-dependency vendored layout (single file or Cargo path crates).

  compile-recipe <recipe.json> --out <DIR> [OPTIONS]
      Validate and compile a version-pinned recipe locally and offline into an inspectable
      standalone Cargo workspace, native executable, WASI CLI, or zero-import WASM module
      (Constitution Article 13 Phase D).
      Options: --out <DIR>, --target <native|wasm32-unknown-unknown|wasm32-wasip1>, --profile <release|dev>, --emit-only, --target-dir <DIR>, --no-offline, --verify-input <FILE>, --verify-input-port <NAME>=<FILE>, --force, --json

  mcp [OPTIONS]
      Run the official zero-network, zero-dependency Model Context Protocol (MCP) JSON-RPC 2.0
      stdio server exposing catalog discovery, recipe validation, bounded execution, PHI-safe
      redaction, receipt verification, vendoring, and recipe compilation.
      Options: --root <DIR>, --read-only, --max-inline-bytes <BYTES>

Exit codes: 0=ok, 1=io_error, 2=input_or_receipt_error, 3=config_or_recipe_error, 4=limit_exceeded.
Errors are emitted as structured JSON on stderr by default (use --error-format text for human-readable diagnostics).
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorFormat {
    Json,
    Text,
}

fn is_value_taking_option(arg: &str) -> bool {
    matches!(
        arg,
        "--config"
            | "--config-file"
            | "--input"
            | "-i"
            | "--input-port"
            | "--input-list"
            | "--aliases"
            | "--alignments"
            | "-a"
            | "--format"
            | "--unmapped-policy"
            | "-u"
            | "--sites"
            | "--min-mapq"
            | "--min-baseq"
            | "--non-snp-policy"
            | "--chrom-mismatch"
            | "--intervals"
            | "-b"
            | "--reference"
            | "--reference-fai"
            | "-f"
            | "--fasta"
            | "--fai"
            | "--index"
            | "-x"
            | "--region"
            | "-r"
            | "--line-width"
            | "--gc-denominator"
            | "--chrom-mismatch-policy"
            | "--output"
            | "-o"
            | "--receipt"
            | "--decompress"
            | "--decompress-port"
            | "--max-record-bytes"
            | "--max-line-bytes"
            | "--max-records"
            | "--max-distinct-kmers"
            | "--max-leading-empty-lines"
            | "--max-input-bytes"
            | "--max-output-bytes"
            | "--max-decompressed-bytes"
            | "--window-size"
            | "-w"
            | "--step-size"
            | "-s"
            | "--min-window-size"
            | "--threads"
            | "--recipe"
            | "--to"
            | "--out"
            | "--target"
            | "--profile"
            | "--target-dir"
            | "--verify-input"
            | "--verify-input-port"
            | "--root"
            | "--max-inline-bytes"
    )
}

fn parse_error_format_value(raw: &str) -> Result<ErrorFormat, CliError> {
    match raw {
        "json" => Ok(ErrorFormat::Json),
        "text" => Ok(ErrorFormat::Text),
        other => Err(CliError::usage(format!(
            "invalid --error-format `{other}`; expected `json` or `text`"
        ))),
    }
}

/// Extract global `--error-format <json|text>` (or `--error-format=<json|text>`)
/// from anywhere in `raw_args` without misinterpreting values belonging to other flags.
fn extract_error_format(raw_args: &[String]) -> (ErrorFormat, Result<Vec<String>, CliError>) {
    let mut format = ErrorFormat::Json;
    let mut filtered = Vec::with_capacity(raw_args.len());
    let mut i = 0;
    while i < raw_args.len() {
        let arg = raw_args[i].as_str();
        if arg == "--error-format" {
            i += 1;
            let Some(val) = raw_args.get(i) else {
                return (
                    format,
                    Err(CliError::usage(
                        "--error-format requires a value (`json` or `text`)",
                    )),
                );
            };
            match parse_error_format_value(val) {
                Ok(parsed) => format = parsed,
                Err(err) => return (format, Err(err)),
            }
            i += 1;
        } else if let Some(val) = arg.strip_prefix("--error-format=") {
            match parse_error_format_value(val) {
                Ok(parsed) => format = parsed,
                Err(err) => return (format, Err(err)),
            }
            i += 1;
        } else if is_value_taking_option(arg) {
            filtered.push(raw_args[i].clone());
            i += 1;
            if i < raw_args.len() {
                filtered.push(raw_args[i].clone());
                i += 1;
            }
        } else {
            filtered.push(raw_args[i].clone());
            i += 1;
        }
    }
    (format, Ok(filtered))
}

fn run_main(args: &[String], error_format: ErrorFormat) -> Result<ExitCode, CliError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        print!("{USAGE}");
        return Ok(ExitCode::from(EXIT_OK));
    };

    match cmd {
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            Ok(ExitCode::from(EXIT_OK))
        }
        "-V" | "--version" | "version" => {
            if args.len() > 1 {
                return Err(CliError::usage(format!(
                    "`{cmd}` does not accept extra arguments"
                )));
            }
            println!("moonwater {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::from(EXIT_OK))
        }
        "doctor" => cmd_doctor(&args[1..]),
        "list" => cmd_list(&args[1..]),
        "describe" => cmd_describe(&args[1..]),
        "run" => cmd_run(&args[1..], error_format),
        "seq-stats" => cmd_seq_stats(&args[1..], error_format),
        "bam-stats" => cmd_bam_stats(&args[1..], error_format),
        "vcf-stats" => cmd_vcf_stats(&args[1..], error_format),
        "bed-stats" => cmd_bed_stats(&args[1..], error_format),
        "gff-stats" => cmd_gff_stats(&args[1..], error_format),
        "seq-detect" => cmd_seq_detect(&args[1..], error_format),
        "slice" => cmd_slice(&args[1..]),
        "faidx" => cmd_faidx(&args[1..]),
        "bam-allele-counts" => cmd_bam_allele_counts(&args[1..]),
        "bed-nuc" => cmd_bed_nuc(&args[1..]),
        "bed-windows" => cmd_bed_windows(&args[1..]),
        "chrom-rename" => cmd_chrom_rename(&args[1..]),
        "mlp-infer" => cmd_mlp_infer(&args[1..]),
        "check-recipe" => cmd_check_recipe(&args[1..]),
        "run-recipe" => cmd_run_recipe(&args[1..]),
        "verify-receipt" => cmd_verify_receipt(&args[1..]),
        "copy" => cmd_copy(&args[1..]),
        "vendor" => moonwater_cli::vendor::cmd_vendor(&args[1..]),
        "compile-recipe" => moonwater_cli::compile_recipe::cmd_compile_recipe(&args[1..]),
        "mcp" => moonwater_cli::mcp::cmd_mcp(&args[1..]),
        other => Err(CliError::usage(format!(
            "unknown command `{other}`; run `moonwater --help` for usage"
        ))),
    }
}

const DOCTOR_USAGE: &str = "\
Usage: moonwater doctor [--json]

Run offline, deterministic, privacy-safe self-checks (no hostnames, usernames,
paths, environment variables, or timestamps):
  1. catalog_registry                Verify every built-in tool manifest and resolvedDefaults
  2. sha256_selftest                 Verify FIPS 180-4 SHA-256 vectors
  3. execution_and_receipt_roundtrip Execute moonwater.seq-stats@1.0.0 in-memory and round-trip an ADR-0008 receipt

Options:
  --json         Emit canonical JSON report on stdout
  -h, --help     Show this help message
";

fn cmd_doctor(args: &[String]) -> Result<ExitCode, CliError> {
    let mut as_json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{DOCTOR_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "--json" => as_json = true,
            other => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `doctor`"
                )));
            }
        }
    }
    let report = moonwater_cli::doctor::run_doctor();
    if as_json {
        println!("{}", report.to_canonical_json());
    } else {
        print!("{}", report.to_human_text());
    }
    if report.all_ok() {
        Ok(ExitCode::from(EXIT_OK))
    } else {
        Ok(ExitCode::from(EXIT_IO))
    }
}

fn cmd_list(args: &[String]) -> Result<ExitCode, CliError> {
    let mut as_json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => as_json = true,
            other => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `list`"
                )))
            }
        }
    }
    if as_json {
        println!("{}", list_tools_json()?);
    } else {
        print!("{}", list_tools_human());
    }
    Ok(ExitCode::from(EXIT_OK))
}

fn cmd_describe(args: &[String]) -> Result<ExitCode, CliError> {
    let mut tool_spec: Option<&str> = None;
    let mut as_json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => as_json = true,
            other if other.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `describe`"
                )));
            }
            spec => {
                if tool_spec.is_some() {
                    return Err(CliError::usage("`describe` takes exactly one tool id"));
                }
                tool_spec = Some(spec);
            }
        }
    }
    let spec =
        tool_spec.ok_or_else(|| CliError::usage("`describe` requires `<tool-id[@version]>`"))?;
    let tool = find_tool(spec)?;
    if as_json {
        let parsed = parse_json(tool.manifest_json).map_err(|e| {
            CliError::io(format!("invalid embedded manifest: {e}")).with_tool(tool.id)
        })?;
        println!("{}", parsed.to_canonical_string());
    } else {
        let parsed = parse_json(tool.manifest_json).map_err(|e| {
            CliError::io(format!("invalid embedded manifest: {e}")).with_tool(tool.id)
        })?;
        let root = parsed
            .as_object()
            .ok_or_else(|| CliError::io("manifest not object").with_tool(tool.id))?;
        let t = root.get("tool").and_then(JsonValue::as_object);
        let d = root.get("documentation").and_then(JsonValue::as_object);
        println!("{}@{}", tool.id, tool.version);
        if let Some(summary) = t.and_then(|o| o.get("summary")).and_then(JsonValue::as_str) {
            println!("  summary:  {summary}");
        }
        if let Some(comp) = d
            .and_then(|o| o.get("complexity"))
            .and_then(JsonValue::as_object)
        {
            let time = comp.get("time").and_then(JsonValue::as_str).unwrap_or("-");
            let space = comp.get("space").and_then(JsonValue::as_str).unwrap_or("-");
            println!("  time:     {time}");
            println!("  space:    {space}");
        }
        if let Some(defs) = t.and_then(|o| o.get("resolvedDefaults")) {
            println!("  defaults: {}", defs.to_canonical_string());
        }
        let input_ports = tool_input_ports(tool)?;
        if input_ports.len() > 1 {
            let bindings: Vec<String> = input_ports
                .iter()
                .map(|(name, _)| format!("--input-port {name}=<{name}.bed>"))
                .collect();
            println!(
                "  run:      moonwater run {} --config '<JSON>' {}",
                tool.id,
                bindings.join(" ")
            );
        } else {
            println!(
                "  run:      moonwater run {} --config '<JSON>' < input",
                tool.id
            );
        }
        if tool.uses_seqio {
            println!(
                "  copy:     moonwater copy {} --to ./src/moonwater --with-seqio",
                tool.id
            );
        } else if tool.uses_bedio {
            println!(
                "  copy:     moonwater copy {} --to ./src/moonwater --with-bedio",
                tool.id
            );
        } else if tool.uses_vcfio {
            println!(
                "  copy:     moonwater copy {} --to ./src/moonwater --with-vcfio",
                tool.id
            );
        } else if tool.uses_gffio {
            println!(
                "  copy:     moonwater copy {} --to ./src/moonwater --with-gffio",
                tool.id
            );
        } else {
            println!(
                "  copy:     moonwater copy {} --to ./src/moonwater",
                tool.id
            );
        }
    }
    Ok(ExitCode::from(EXIT_OK))
}

fn cmd_run(args: &[String], error_format: ErrorFormat) -> Result<ExitCode, CliError> {
    let mut tool_spec: Option<String> = None;
    let mut positional_input: Option<String> = None;
    let mut config_inline: Option<String> = None;
    let mut config_file: Option<String> = None;
    let mut input_path: Option<String> = None;
    let mut input_ports_multi: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut used_input_list = false;
    let mut output_path: Option<String> = None;
    let mut receipt_path: Option<String> = None;
    let mut echo_config = false;
    let mut decompress: Option<DecompressCodec> = None;
    let mut decompress_ports: BTreeMap<String, DecompressCodec> = BTreeMap::new();
    let mut reference_fai: Option<String> = None;
    let mut limits = ExecLimits::default();
    let mut threads_spec = ThreadsSpec::Auto;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config" => {
                i += 1;
                config_inline = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--config requires a JSON string"))?
                        .clone(),
                );
            }
            "--config-file" => {
                i += 1;
                config_file = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--config-file requires a path"))?
                        .clone(),
                );
            }
            "--input" | "-i" => {
                i += 1;
                input_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--input requires a path"))?
                        .clone(),
                );
            }
            "--input-port" => {
                i += 1;
                let spec = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--input-port requires `<port>=<PATH>`"))?;
                let (port_name, port_path) = spec.split_once('=').ok_or_else(|| {
                    CliError::usage(format!(
                        "invalid --input-port `{spec}` (expected `<port>=<PATH>`)"
                    ))
                })?;
                if port_name.is_empty() || port_path.is_empty() {
                    return Err(CliError::usage(format!(
                        "invalid --input-port `{spec}` (port name and path must be non-empty)"
                    )));
                }
                input_ports_multi
                    .entry(port_name.to_string())
                    .or_default()
                    .push(port_path.to_string());
            }
            "--input-list" => {
                i += 1;
                let spec = args.get(i).ok_or_else(|| {
                    CliError::usage("--input-list requires `<port>=<MANIFEST_PATH>`")
                })?;
                let (port_name, list_path) = spec.split_once('=').ok_or_else(|| {
                    CliError::usage(format!(
                        "invalid --input-list `{spec}` (expected `<port>=<MANIFEST_PATH>`)"
                    ))
                })?;
                if port_name.is_empty() || list_path.is_empty() {
                    return Err(CliError::usage(format!(
                        "invalid --input-list `{spec}` (port name and manifest path must be non-empty)"
                    )));
                }
                used_input_list = true;
                let paths = read_input_list_file(list_path)?;
                input_ports_multi
                    .entry(port_name.to_string())
                    .or_default()
                    .extend(paths);
            }
            "--reference-fai" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--reference-fai requires a .fai file path"))?;
                if reference_fai.replace(path.clone()).is_some() {
                    return Err(CliError::usage("duplicate `--reference-fai` option"));
                }
            }
            "--output" | "-o" => {
                i += 1;
                output_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--output requires a path"))?
                        .clone(),
                );
            }
            "--receipt" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--receipt requires a path"))?;
                if path.is_empty() {
                    return Err(CliError::usage("--receipt path must be non-empty"));
                }
                receipt_path = Some(path.clone());
            }
            "--echo-config" => {
                echo_config = true;
            }
            "--decompress" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--decompress requires a codec (gzip)"))?;
                decompress = Some(parse_decompress_codec(raw)?);
            }
            "--decompress-port" => {
                i += 1;
                let spec = args.get(i).ok_or_else(|| {
                    CliError::usage("--decompress-port requires `<port>=<CODEC>` (e.g. `r1=gzip`)")
                })?;
                parse_decompress_port_arg(spec, &mut decompress_ports)?;
            }
            "--max-record-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-record-bytes requires an integer"))?;
                limits.max_record_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-record-bytes `{raw}`")))?;
            }
            "--max-line-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-line-bytes requires an integer"))?;
                limits.max_line_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-line-bytes `{raw}`")))?;
            }
            "--max-records" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-records requires an integer"))?;
                limits.max_records = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-records `{raw}`")))?;
            }
            "--max-distinct-kmers" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-distinct-kmers requires an integer"))?;
                limits.max_distinct_kmers = raw.parse::<usize>().map_err(|_| {
                    CliError::config(format!("invalid --max-distinct-kmers `{raw}`"))
                })?;
            }
            "--max-leading-empty-lines" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--max-leading-empty-lines requires an integer")
                })?;
                limits.max_leading_empty_lines = raw.parse::<u64>().map_err(|_| {
                    CliError::config(format!("invalid --max-leading-empty-lines `{raw}`"))
                })?;
            }
            "--max-input-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-input-bytes requires an integer"))?;
                limits.max_input_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-input-bytes `{raw}`")))?;
            }
            "--max-output-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-output-bytes requires an integer"))?;
                limits.max_output_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-output-bytes `{raw}`")))?;
            }
            "--max-decompressed-bytes" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--max-decompressed-bytes requires an integer")
                })?;
                limits.max_decompressed_bytes = raw.parse::<u64>().map_err(|_| {
                    CliError::config(format!("invalid --max-decompressed-bytes `{raw}`"))
                })?;
            }
            "--threads" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--threads requires a positive integer >= 1 or `auto`")
                })?;
                threads_spec = parse_threads_spec(raw).map_err(CliError::config)?;
            }
            "-" => {
                if tool_spec.is_none() {
                    return Err(CliError::usage(
                        "`run` requires `<tool-id[@version]>` before positional `[FILE]`",
                    ));
                }
                if positional_input.is_some() {
                    return Err(CliError::usage(
                        "`run` accepts at most one positional `[FILE]` argument",
                    ));
                }
                positional_input = Some("-".to_string());
            }
            other if other.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `run`"
                )));
            }
            spec => {
                if tool_spec.is_none() {
                    tool_spec = Some(spec.to_string());
                } else if positional_input.is_none() {
                    positional_input = Some(spec.to_string());
                } else {
                    return Err(CliError::usage(
                        "`run` accepts at most one positional `[FILE]` argument after `<tool-id[@version]>`",
                    ));
                }
            }
        }
        i += 1;
    }

    let spec = tool_spec.ok_or_else(|| CliError::usage("`run` requires `<tool-id[@version]>`"))?;
    let tool = find_tool(&spec)?;

    if decompress.is_some() && !decompress_ports.is_empty() {
        return Err(
            CliError::usage("cannot combine `--decompress` and `--decompress-port`")
                .with_tool(tool.id),
        );
    }

    let config_bytes: Vec<u8> = match (config_inline, config_file) {
        (Some(raw), None) => raw.into_bytes(),
        (None, Some(path)) => std::fs::read(&path).map_err(|e| {
            CliError::io(format!("failed to read config `{path}`: {e}")).with_tool(tool.id)
        })?,
        (Some(_), Some(_)) => {
            return Err(
                CliError::usage("specify only one of `--config` or `--config-file`")
                    .with_tool(tool.id),
            );
        }
        (None, None) => {
            return Err(CliError::usage(
                "missing required `--config <JSON>` or `--config-file <PATH>`",
            )
            .with_tool(tool.id));
        }
    };

    let declared_port_specs = tool_input_port_specs(tool)?;
    if declared_port_specs.iter().any(|p| p.variadic) {
        if reference_fai.is_some() {
            return Err(CliError::usage(format!(
                "--reference-fai is only supported by `moonwater.vcf-normalize` and `moonwater.bed-nuc`, not `{}`",
                tool.id
            ))
            .with_tool(tool.id));
        }
        if decompress.is_some() || !decompress_ports.is_empty() {
            return Err(CliError::config(format!(
                "cannot combine --decompress / --decompress-port with variadic binary tool {}",
                tool.id
            ))
            .with_tool(tool.id));
        }
        if declared_port_specs.len() != 1 {
            return Err(CliError::usage(format!(
                "tool {}@{} has unsupported multi-port variadic layout",
                tool.id, tool.version
            ))
            .with_tool(tool.id));
        }
        let variadic_spec = &declared_port_specs[0];
        if let Some(pos) = positional_input {
            if input_path.is_some() || !input_ports_multi.is_empty() {
                return Err(CliError::usage(
                    "cannot combine positional `[FILE]` with `--input`, `--input-port`, or `--input-list`",
                )
                .with_tool(tool.id));
            }
            input_path = Some(pos);
        }
        if let Some(single) = input_path {
            if !input_ports_multi.is_empty() {
                return Err(CliError::usage(
                    "cannot combine `--input` with `--input-port` or `--input-list`",
                )
                .with_tool(tool.id));
            }
            input_ports_multi
                .entry(variadic_spec.name.clone())
                .or_default()
                .push(single);
        }
        for provided in input_ports_multi.keys() {
            if provided != &variadic_spec.name {
                return Err(CliError::usage(format!(
                    "unknown input port `{provided}` for {}@{}",
                    tool.id, tool.version
                ))
                .with_tool(tool.id)
                .with_port(provided));
            }
        }
        let item_paths = input_ports_multi
            .remove(&variadic_spec.name)
            .unwrap_or_default();
        if (item_paths.len() as u64) < variadic_spec.min_items {
            return Err(CliError::config_kind(
                "too_few_input_items",
                format!(
                    "variadic port `{}` requires at least {} item(s) for {}@{} (pass repeatable `--input-port {}=<PATH>` or `--input-list {}=<MANIFEST>`)",
                    variadic_spec.name,
                    variadic_spec.min_items,
                    tool.id,
                    tool.version,
                    variadic_spec.name,
                    variadic_spec.name
                ),
            )
            .with_tool(tool.id)
            .with_port(&variadic_spec.name));
        }
        if item_paths.iter().filter(|p| p.as_str() == "-").count() > 1 {
            return Err(CliError::usage(
                "at most one variadic input item may read from stdin (`-`)",
            )
            .with_tool(tool.id)
            .with_port(&variadic_spec.name));
        }

        let refs: Vec<&str> = item_paths.iter().map(String::as_str).collect();
        limits.threads = resolve_threads(threads_spec, &refs);
        return execute_variadic_tool(
            tool,
            &config_bytes,
            &variadic_spec.name,
            &item_paths,
            output_path.as_deref(),
            receipt_path.as_deref(),
            &limits,
            echo_config,
            error_format,
        );
    }

    if used_input_list {
        return Err(CliError::usage(format!(
            "--input-list is only supported for variadic input ports, not {}@{}",
            tool.id, tool.version
        ))
        .with_tool(tool.id));
    }

    let mut input_ports: BTreeMap<String, String> = BTreeMap::new();
    for (port_name, mut paths) in input_ports_multi {
        if paths.len() > 1 {
            return Err(
                CliError::usage(format!("duplicate --input-port `{port_name}`"))
                    .with_port(&port_name),
            );
        }
        if let Some(p) = paths.pop() {
            input_ports.insert(port_name, p);
        }
    }

    let declared_ports: Vec<(String, bool)> = declared_port_specs
        .into_iter()
        .map(|p| (p.name, p.required))
        .collect();
    if declared_ports.len() > 1 {
        if positional_input.is_some() {
            let bindings: Vec<String> = declared_ports
                .iter()
                .map(|(name, _)| format!("--input-port {name}=<FILE>"))
                .collect();
            return Err(CliError::usage(format!(
                "{} takes multiple named inputs; positional `[FILE]` is not supported (pass {})",
                tool.id,
                bindings.join(" ")
            ))
            .with_tool(tool.id));
        }
        if input_path.is_some() {
            return Err(CliError::usage(format!(
                "{} takes multiple named inputs; use `--input-port <name>=<PATH>` instead of `--input`",
                tool.id
            ))
            .with_tool(tool.id));
        }
        if decompress.is_some() {
            return Err(CliError::config(format!(
                "--decompress is not supported for multi-input tool {} (use repeatable `--decompress-port <port>=gzip`)",
                tool.id
            ))
            .with_tool(tool.id));
        }
        for provided in input_ports.keys() {
            if !declared_ports.iter().any(|(name, _)| name == provided) {
                return Err(CliError::usage(format!(
                    "unknown input port `{provided}` for {}@{}",
                    tool.id, tool.version
                ))
                .with_tool(tool.id)
                .with_port(provided));
            }
        }
        for port_name in decompress_ports.keys() {
            if !declared_ports.iter().any(|(name, _)| name == port_name) {
                return Err(CliError::usage(format!(
                    "unknown `--decompress-port` port `{port_name}` for {}@{}",
                    tool.id, tool.version
                ))
                .with_tool(tool.id)
                .with_port(port_name));
            }
            if port_forbids_gzip_decompress(tool.id, port_name) {
                return Err(CliError::config(format!(
                    "cannot combine --decompress-port {port_name}=gzip with {} (port `{port_name}` is natively binary/BGZF)",
                    tool.id
                ))
                .with_tool(tool.id)
                .with_port(port_name));
            }
        }
        for (name, required) in &declared_ports {
            if *required && !input_ports.contains_key(name) {
                return Err(CliError::usage(format!(
                    "missing required `--input-port {name}=<PATH>` for {}@{}",
                    tool.id, tool.version
                ))
                .with_tool(tool.id)
                .with_port(name));
            }
        }
        let stdin_count = input_ports.values().filter(|p| p.as_str() == "-").count();
        if stdin_count > 1 {
            return Err(
                CliError::usage("at most one `--input-port` may read from stdin (`-`)")
                    .with_tool(tool.id),
            );
        }

        let port_paths: Vec<&str> = input_ports.values().map(String::as_str).collect();
        limits.threads = resolve_threads(threads_spec, &port_paths);

        validate_tool_config(tool, &config_bytes)?;
        if echo_config {
            emit_echo_config(tool, &config_bytes, error_format)?;
        }

        if let Some(fai_path) = reference_fai.as_deref() {
            if !matches!(tool.id, "moonwater.vcf-normalize" | "moonwater.bed-nuc") {
                return Err(CliError::usage(format!(
                    "--reference-fai is only supported by `moonwater.vcf-normalize` and `moonwater.bed-nuc`, not `{}`",
                    tool.id
                ))
                .with_tool(tool.id));
            }
            let ref_path = input_ports
                .get("reference")
                .map(String::as_str)
                .unwrap_or("-");
            if ref_path == "-" {
                return Err(CliError::usage(
                    "--reference-fai requires a seekable file for port `reference`, not stdin (`-`)",
                )
                .with_tool(tool.id)
                .with_port("reference"));
            }
            if decompress_ports.contains_key("reference") {
                return Err(CliError::usage(
                    "--reference-fai requires an uncompressed FASTA file on port `reference` (cannot combine with `--decompress-port reference=gzip`)",
                )
                .with_tool(tool.id)
                .with_port("reference"));
            }
            let secondary_port = if tool.id == "moonwater.vcf-normalize" {
                "variants"
            } else {
                "intervals"
            };
            let secondary_path = input_ports.get(secondary_port).ok_or_else(|| {
                CliError::usage(format!("missing required --input-port `{secondary_port}`"))
                    .with_tool(tool.id)
            })?;
            let secondary_codec = decompress_ports.get(secondary_port).copied();
            let want_receipt = receipt_path.is_some();
            let opened_sec = open_port_reader_strict_gzip(
                tool.id,
                secondary_port,
                secondary_path,
                secondary_codec,
                &limits,
                want_receipt,
            )?;
            let fasta_file = File::open(ref_path).map_err(|e| {
                CliError::io(format!("failed to open `{ref_path}`: {e}"))
                    .with_tool(tool.id)
                    .with_port("reference")
            })?;
            let fai_file = File::open(fai_path).map_err(|e| {
                CliError::io(format!("failed to open `{fai_path}`: {e}"))
                    .with_tool(tool.id)
                    .with_port("reference")
            })?;
            let fai_reader = BufReader::with_capacity(64 * 1024, fai_file);

            if let Some(rpath) = receipt_path.as_deref() {
                let raw_writer: Box<dyn Write + Send> = match output_path.as_deref() {
                    None | Some("-") => Box::new(io::stdout()),
                    Some(path) => {
                        let file = File::create(path).map_err(|e| {
                            CliError::io(format!("failed to create output `{path}`: {e}"))
                                .with_tool(tool.id)
                        })?;
                        Box::new(file)
                    }
                };
                let mut hashing_writer = BufferedHashingWriter::new(raw_writer);
                if tool.id == "moonwater.vcf-normalize" {
                    run_vcf_normalize_indexed(
                        &config_bytes,
                        opened_sec.reader,
                        fasta_file,
                        fai_reader,
                        &mut hashing_writer,
                        &limits,
                    )?;
                } else {
                    run_bed_nuc_indexed(
                        &config_bytes,
                        opened_sec.reader,
                        fasta_file,
                        fai_reader,
                        &mut hashing_writer,
                        &limits,
                    )?;
                }
                hashing_writer.flush().map_err(|e| {
                    CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id)
                })?;
                let mut input_digests = BTreeMap::new();
                if let Some(d) = opened_sec.pre_digest {
                    input_digests.insert(secondary_port.to_string(), d);
                } else if let Some(h) = opened_sec.handle {
                    let (sha, bytes) = h.snapshot();
                    input_digests.insert(secondary_port.to_string(), StreamDigest::new(sha, bytes));
                }
                let ref_hash_file = File::open(ref_path).map_err(|e| {
                    CliError::io(format!("failed to hash reference `{ref_path}`: {e}"))
                        .with_tool(tool.id)
                        .with_port("reference")
                })?;
                let (ref_sha, ref_bytes) = hash_reader(ref_hash_file).map_err(|e| {
                    CliError::io(format!("failed to hash reference `{ref_path}`: {e}"))
                        .with_tool(tool.id)
                        .with_port("reference")
                })?;
                input_digests.insert(
                    "reference".to_string(),
                    StreamDigest::new(ref_sha, ref_bytes),
                );
                let (out_sha256, out_bytes) = hashing_writer.finish().map_err(|e| {
                    CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id)
                })?;
                let config_val = parse_canonical_config(&config_bytes)
                    .map_err(|e| e.with_tool_if_none(tool.id))?;
                let receipt_decompress = if decompress_ports.is_empty() {
                    ReceiptDecompress::None
                } else {
                    ReceiptDecompress::Ports(
                        decompress_ports
                            .iter()
                            .map(|(k, v)| (k.clone(), v.as_str().to_string()))
                            .collect(),
                    )
                };
                let receipt = Receipt::for_tool_with_decompress(
                    tool.id,
                    tool.version,
                    config_val,
                    receipt_decompress,
                    input_digests,
                    StreamDigest::new(out_sha256, out_bytes),
                );
                write_receipt_file(rpath, &receipt).map_err(|e| e.with_tool_if_none(tool.id))?;
                return Ok(ExitCode::from(EXIT_OK));
            }

            let mut writer: Box<dyn Write + Send> = match output_path.as_deref() {
                None | Some("-") => Box::new(BufWriter::with_capacity(
                    DEFAULT_IO_BUFFER_BYTES,
                    io::stdout(),
                )),
                Some(path) => {
                    let file = File::create(path).map_err(|e| {
                        CliError::io(format!("failed to create output `{path}`: {e}"))
                            .with_tool(tool.id)
                    })?;
                    Box::new(BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
                }
            };
            if tool.id == "moonwater.vcf-normalize" {
                run_vcf_normalize_indexed(
                    &config_bytes,
                    opened_sec.reader,
                    fasta_file,
                    fai_reader,
                    writer.as_mut(),
                    &limits,
                )?;
            } else {
                run_bed_nuc_indexed(
                    &config_bytes,
                    opened_sec.reader,
                    fasta_file,
                    fai_reader,
                    writer.as_mut(),
                    &limits,
                )?;
            }
            writer.flush().map_err(|e| {
                CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id)
            })?;
            return Ok(ExitCode::from(EXIT_OK));
        }

        if let Some(rpath) = receipt_path.as_deref() {
            let mut readers: BTreeMap<String, Box<dyn io::BufRead + Send>> = BTreeMap::new();
            let mut handles = BTreeMap::new();
            let mut pre_digests = BTreeMap::new();
            for (port_name, path) in &input_ports {
                let port_codec = decompress_ports.get(port_name).copied();
                let opened = open_port_reader_strict_gzip(
                    tool.id, port_name, path, port_codec, &limits, true,
                )?;
                readers.insert(port_name.clone(), opened.reader);
                if let Some(h) = opened.handle {
                    handles.insert(port_name.clone(), h);
                }
                if let Some(d) = opened.pre_digest {
                    pre_digests.insert(port_name.clone(), d);
                }
            }

            let raw_writer: Box<dyn Write + Send> = match output_path.as_deref() {
                None | Some("-") => Box::new(io::stdout()),
                Some(path) => {
                    let file = File::create(path).map_err(|e| {
                        CliError::io(format!("failed to create output `{path}`: {e}"))
                            .with_tool(tool.id)
                    })?;
                    Box::new(file)
                }
            };
            let mut hashing_writer = BufferedHashingWriter::new(raw_writer);

            run_tool_multi(
                tool,
                &config_bytes,
                &mut readers,
                &mut hashing_writer,
                &limits,
            )?;
            hashing_writer.flush().map_err(|e| {
                CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id)
            })?;
            drop(readers);

            let mut input_digests = pre_digests;
            for (port_name, handle) in handles {
                let (sha256, bytes) = handle.snapshot();
                input_digests.insert(port_name, StreamDigest::new(sha256, bytes));
            }
            let (out_sha256, out_bytes) = hashing_writer.finish().map_err(|e| {
                CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id)
            })?;
            let config_val =
                parse_canonical_config(&config_bytes).map_err(|e| e.with_tool_if_none(tool.id))?;
            let receipt_decompress = if decompress_ports.is_empty() {
                ReceiptDecompress::None
            } else {
                ReceiptDecompress::Ports(
                    decompress_ports
                        .iter()
                        .map(|(k, v)| (k.clone(), v.as_str().to_string()))
                        .collect(),
                )
            };
            let receipt = Receipt::for_tool_with_decompress(
                tool.id,
                tool.version,
                config_val,
                receipt_decompress,
                input_digests,
                StreamDigest::new(out_sha256, out_bytes),
            );
            write_receipt_file(rpath, &receipt).map_err(|e| e.with_tool_if_none(tool.id))?;
            return Ok(ExitCode::from(EXIT_OK));
        }

        let mut readers: BTreeMap<String, Box<dyn io::BufRead + Send>> = BTreeMap::new();
        for (port_name, path) in &input_ports {
            let port_codec = decompress_ports.get(port_name).copied();
            let opened =
                open_port_reader_strict_gzip(tool.id, port_name, path, port_codec, &limits, false)?;
            readers.insert(port_name.clone(), opened.reader);
        }

        let mut writer: Box<dyn Write + Send> = match output_path.as_deref() {
            None | Some("-") => Box::new(BufWriter::with_capacity(
                DEFAULT_IO_BUFFER_BYTES,
                io::stdout(),
            )),
            Some(path) => {
                let file = File::create(path).map_err(|e| {
                    CliError::io(format!("failed to create output `{path}`: {e}"))
                        .with_tool(tool.id)
                })?;
                Box::new(BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
            }
        };

        run_tool_multi(tool, &config_bytes, &mut readers, writer.as_mut(), &limits)?;
        writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
        return Ok(ExitCode::from(EXIT_OK));
    }

    // Single-input tool path (100% backward compatible).
    if reference_fai.is_some() {
        return Err(CliError::usage(format!(
            "--reference-fai is only supported by `moonwater.vcf-normalize` and `moonwater.bed-nuc`, not `{}`",
            tool.id
        ))
        .with_tool(tool.id));
    }
    if let Some(pos) = positional_input {
        if input_path.is_some() || !input_ports.is_empty() {
            return Err(CliError::usage(
                "cannot combine positional `[FILE]` with `--input` or `--input-port`",
            )
            .with_tool(tool.id));
        }
        input_path = Some(pos);
    }
    if !input_ports.is_empty() {
        if input_path.is_some() {
            return Err(
                CliError::usage("cannot combine `--input` and `--input-port`").with_tool(tool.id),
            );
        }
        let expected_port = declared_ports.first().map(|(name, _)| name.as_str());
        for (port_name, port_path) in input_ports {
            if Some(port_name.as_str()) != expected_port {
                return Err(CliError::usage(format!(
                    "unknown input port `{port_name}` for {}@{}",
                    tool.id, tool.version
                ))
                .with_tool(tool.id)
                .with_port(&port_name));
            }
            input_path = Some(port_path);
        }
    }

    if !decompress_ports.is_empty() {
        let expected_port = declared_ports.first().map(|(name, _)| name.as_str());
        for (port_name, codec) in decompress_ports {
            if Some(port_name.as_str()) != expected_port {
                return Err(CliError::usage(format!(
                    "unknown `--decompress-port` port `{port_name}` for {}@{}",
                    tool.id, tool.version
                ))
                .with_tool(tool.id)
                .with_port(&port_name));
            }
            decompress = Some(codec);
        }
    }

    let single_paths: Vec<&str> = input_path.as_deref().into_iter().collect();
    limits.threads = resolve_threads(threads_spec, &single_paths);
    let port_name = declared_ports
        .first()
        .map(|(name, _)| name.as_str())
        .unwrap_or("input");
    execute_single_input_tool(
        tool,
        &config_bytes,
        input_path.as_deref(),
        output_path.as_deref(),
        receipt_path.as_deref(),
        decompress,
        &limits,
        echo_config,
        error_format,
        port_name,
    )
}

fn emit_echo_config(
    tool: &ToolEntry,
    config_bytes: &[u8],
    error_format: ErrorFormat,
) -> Result<(), CliError> {
    let canonical =
        parse_canonical_config(config_bytes).map_err(|e| e.with_tool_if_none(tool.id))?;
    match error_format {
        ErrorFormat::Json => {
            let mut obj = BTreeMap::new();
            obj.insert(
                "notice".to_string(),
                JsonValue::String("resolved_config".to_string()),
            );
            obj.insert("resolvedConfig".to_string(), canonical);
            obj.insert(
                "tool".to_string(),
                JsonValue::String(format!("{}@{}", tool.id, tool.version)),
            );
            eprintln!("{}", JsonValue::Object(obj).to_canonical_string());
        }
        ErrorFormat::Text => {
            eprintln!(
                "moonwater: resolved config for {}@{}: {}",
                tool.id,
                tool.version,
                canonical.to_canonical_string()
            );
        }
    }
    Ok(())
}

fn read_input_list_file(path: &str) -> Result<Vec<String>, CliError> {
    let file = File::open(path)
        .map_err(|e| CliError::io(format!("failed to open input list `{path}`: {e}")))?;
    let reader = BufReader::new(file);
    let mut paths = Vec::new();
    for line_res in io::BufRead::lines(reader) {
        let line = line_res
            .map_err(|e| CliError::io(format!("failed to read input list `{path}`: {e}")))?;
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.as_bytes().contains(&0) {
            return Err(CliError::config(format!(
                "input list `{path}` contains NUL byte"
            )));
        }
        paths.push(trimmed.to_string());
    }
    Ok(paths)
}

#[allow(clippy::too_many_arguments)]
fn execute_variadic_tool(
    tool: &ToolEntry,
    config_bytes: &[u8],
    port_name: &str,
    item_paths: &[String],
    output_path: Option<&str>,
    receipt_path: Option<&str>,
    limits: &ExecLimits,
    echo_config: bool,
    error_format: ErrorFormat,
) -> Result<ExitCode, CliError> {
    validate_tool_config(tool, config_bytes)?;
    if echo_config {
        emit_echo_config(tool, config_bytes, error_format)?;
    }

    struct LazyItemReader {
        path: String,
        inner: Option<Box<dyn io::Read>>,
        hasher: Option<(Sha256, u64)>,
        digests: Option<std::rc::Rc<std::cell::RefCell<Vec<StreamDigest>>>>,
        finalized: bool,
    }

    impl io::Read for LazyItemReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.inner.is_none() && !self.finalized {
                let r: Box<dyn io::Read> = if self.path == "-" {
                    Box::new(BufReader::with_capacity(
                        DEFAULT_IO_BUFFER_BYTES,
                        io::stdin(),
                    ))
                } else {
                    let f = File::open(&self.path)?;
                    Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, f))
                };
                self.inner = Some(r);
            }
            let Some(reader) = self.inner.as_mut() else {
                return Ok(0);
            };
            let n = reader.read(buf)?;
            if n > 0 {
                if let Some((ref mut sha, ref mut count)) = self.hasher {
                    sha.update(&buf[..n]);
                    *count = count.saturating_add(n as u64);
                }
            } else if !self.finalized {
                self.finalized = true;
                self.inner = None; // Close FD eagerly at item EOF.
                if let (Some((sha, count)), Some(digests)) =
                    (self.hasher.take(), self.digests.as_ref())
                {
                    digests
                        .borrow_mut()
                        .push(StreamDigest::new(hex_digest(sha.finalize()), count));
                }
            }
            Ok(n)
        }
    }

    let track_hashes = receipt_path.is_some();
    let item_digests = std::rc::Rc::new(std::cell::RefCell::new(Vec::with_capacity(
        if track_hashes { item_paths.len() } else { 0 },
    )));

    let readers = item_paths.iter().map(|path| LazyItemReader {
        path: path.clone(),
        inner: None,
        hasher: if track_hashes {
            Some((Sha256::new(), 0))
        } else {
            None
        },
        digests: if track_hashes {
            Some(std::rc::Rc::clone(&item_digests))
        } else {
            None
        },
        finalized: false,
    });

    let output_digest = if let Some(out_path) = output_path {
        let file = File::create(out_path).map_err(|e| {
            CliError::io(format!("failed to create output `{out_path}`: {e}")).with_tool(tool.id)
        })?;
        if track_hashes {
            let mut hw = BufferedHashingWriter::new(file);
            run_tool_variadic(tool, config_bytes, port_name, readers, &mut hw, limits)?;
            let (sha, bytes) = hw
                .finish()
                .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
            Some(StreamDigest::new(sha, bytes))
        } else {
            let mut bw = BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file);
            run_tool_variadic(tool, config_bytes, port_name, readers, &mut bw, limits)?;
            bw.flush()
                .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
            None
        }
    } else {
        let stdout = io::stdout();
        let lock = stdout.lock();
        if track_hashes {
            let mut hw = BufferedHashingWriter::new(lock);
            run_tool_variadic(tool, config_bytes, port_name, readers, &mut hw, limits)?;
            let (sha, bytes) = hw
                .finish()
                .map_err(|e| CliError::io(format!("failed to flush stdout: {e}")))?;
            Some(StreamDigest::new(sha, bytes))
        } else {
            let mut bw = BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, lock);
            run_tool_variadic(tool, config_bytes, port_name, readers, &mut bw, limits)?;
            bw.flush()
                .map_err(|e| CliError::io(format!("failed to flush stdout: {e}")))?;
            None
        }
    };

    if let (Some(rpath), Some(out_digest)) = (receipt_path, output_digest) {
        let port_digest = StreamDigest::from_variadic_items(&item_digests.borrow())?;
        let mut inputs = BTreeMap::new();
        inputs.insert(port_name.to_string(), port_digest);
        let config_val =
            parse_canonical_config(config_bytes).map_err(|e| e.with_tool_if_none(tool.id))?;
        let receipt =
            Receipt::for_tool(tool.id, tool.version, config_val, None, inputs, out_digest);
        write_receipt_file(rpath, &receipt).map_err(|e| e.with_tool_if_none(tool.id))?;
    }

    Ok(ExitCode::from(EXIT_OK))
}

#[allow(clippy::too_many_arguments)]
fn execute_single_input_tool(
    tool: &ToolEntry,
    config_bytes: &[u8],
    input_path: Option<&str>,
    output_path: Option<&str>,
    receipt_path: Option<&str>,
    decompress: Option<DecompressCodec>,
    limits: &ExecLimits,
    echo_config: bool,
    error_format: ErrorFormat,
    declared_port_name: &str,
) -> Result<ExitCode, CliError> {
    if decompress == Some(DecompressCodec::Gzip)
        && matches!(
            tool.id,
            "moonwater.gzip-decompress"
                | "moonwater.bam-cat"
                | "moonwater.bam-stats"
                | "moonwater.bam-umi-stats"
                | "moonwater.bam-mod-pileup"
                | "moonwater.bam-redact"
                | "moonwater.bam-filter"
                | "moonwater.bam-index"
                | "moonwater.bcf-to-vcf"
        )
    {
        return Err(
            CliError::config(format!("cannot combine --decompress gzip with {}", tool.id))
                .with_tool(tool.id),
        );
    }

    if decompress.is_some() || receipt_path.is_some() || echo_config {
        validate_tool_config(tool, config_bytes)?;
    }
    if echo_config {
        emit_echo_config(tool, config_bytes, error_format)?;
    }

    if let Some(rpath) = receipt_path {
        let (input_digest, output_digest) = with_io_hashing(
            input_path,
            output_path,
            decompress,
            limits,
            |reader, writer| run_tool(tool, config_bytes, reader, writer, limits),
        )
        .map_err(|e| e.with_tool_if_none(tool.id))?;
        let mut inputs = BTreeMap::new();
        inputs.insert(declared_port_name.to_string(), input_digest);
        let config_val =
            parse_canonical_config(config_bytes).map_err(|e| e.with_tool_if_none(tool.id))?;
        let receipt = Receipt::for_tool(
            tool.id,
            tool.version,
            config_val,
            decompress.map(DecompressCodec::as_str),
            inputs,
            output_digest,
        );
        write_receipt_file(rpath, &receipt).map_err(|e| e.with_tool_if_none(tool.id))?;
    } else {
        with_io(
            input_path,
            output_path,
            decompress,
            limits,
            |reader, writer| run_tool(tool, config_bytes, reader, writer, limits),
        )
        .map_err(|e| e.with_tool_if_none(tool.id))?;
    }
    Ok(ExitCode::from(EXIT_OK))
}

#[cfg(not(target_arch = "wasm32"))]
const SMALL_FILE_THREAD_BYPASS_BYTES: u64 = 128 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ThreadsSpec {
    #[default]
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

fn resolve_threads(spec: ThreadsSpec, input_paths: &[&str]) -> usize {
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
                        *p != "-"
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

#[derive(Default)]
struct SingleShortcutOpts {
    input_path: Option<String>,
    output_path: Option<String>,
    receipt_path: Option<String>,
    decompress: Option<DecompressCodec>,
    echo_config: bool,
    limits: ExecLimits,
    threads_spec: ThreadsSpec,
}

#[derive(Clone, Copy)]
struct ShortcutCaps {
    decompress: bool,
    threads: bool,
    record_bytes: bool,
    line_bytes: bool,
    max_records: bool,
    max_output: bool,
    max_decompressed: bool,
    max_leading_empty_lines: bool,
}

fn parse_common_single_arg(
    tool_id: &str,
    args: &[String],
    idx: &mut usize,
    opts: &mut SingleShortcutOpts,
    caps: ShortcutCaps,
) -> Result<bool, CliError> {
    match args[*idx].as_str() {
        "-i" | "--input" => {
            if opts.input_path.is_some() {
                return Err(
                    CliError::usage("at most one input file may be provided").with_tool(tool_id)
                );
            }
            *idx += 1;
            opts.input_path = Some(
                args.get(*idx)
                    .ok_or_else(|| CliError::usage("--input requires a path").with_tool(tool_id))?
                    .clone(),
            );
            Ok(true)
        }
        "-o" | "--output" => {
            *idx += 1;
            opts.output_path = Some(
                args.get(*idx)
                    .ok_or_else(|| CliError::usage("--output requires a path").with_tool(tool_id))?
                    .clone(),
            );
            Ok(true)
        }
        "--receipt" => {
            *idx += 1;
            let path = args
                .get(*idx)
                .ok_or_else(|| CliError::usage("--receipt requires a path").with_tool(tool_id))?;
            if path.is_empty() {
                return Err(CliError::usage("--receipt path must be non-empty").with_tool(tool_id));
            }
            opts.receipt_path = Some(path.clone());
            Ok(true)
        }
        "--echo-config" => {
            opts.echo_config = true;
            Ok(true)
        }
        "--decompress" if caps.decompress => {
            *idx += 1;
            let raw = args.get(*idx).ok_or_else(|| {
                CliError::config("--decompress requires a codec (gzip)").with_tool(tool_id)
            })?;
            opts.decompress = Some(parse_decompress_codec(raw).map_err(|e| e.with_tool(tool_id))?);
            Ok(true)
        }
        "--decompress" => {
            *idx += 1;
            Err(CliError::config(format!(
                "cannot combine --decompress with {tool_id} (input is natively BGZF/gzip)"
            ))
            .with_tool(tool_id))
        }
        "--threads" if caps.threads => {
            *idx += 1;
            let raw = args.get(*idx).ok_or_else(|| {
                CliError::config("--threads requires a positive integer >= 1 or `auto`")
                    .with_tool(tool_id)
            })?;
            opts.threads_spec =
                parse_threads_spec(raw).map_err(|msg| CliError::config(msg).with_tool(tool_id))?;
            Ok(true)
        }
        "--max-record-bytes" if caps.record_bytes => {
            *idx += 1;
            let raw = args.get(*idx).ok_or_else(|| {
                CliError::config("--max-record-bytes requires an integer").with_tool(tool_id)
            })?;
            opts.limits.max_record_bytes = raw.parse::<usize>().map_err(|_| {
                CliError::config(format!("invalid --max-record-bytes `{raw}`")).with_tool(tool_id)
            })?;
            Ok(true)
        }
        "--max-line-bytes" if caps.line_bytes => {
            *idx += 1;
            let raw = args.get(*idx).ok_or_else(|| {
                CliError::config("--max-line-bytes requires an integer").with_tool(tool_id)
            })?;
            opts.limits.max_line_bytes = raw.parse::<usize>().map_err(|_| {
                CliError::config(format!("invalid --max-line-bytes `{raw}`")).with_tool(tool_id)
            })?;
            Ok(true)
        }
        "--max-records" if caps.max_records => {
            *idx += 1;
            let raw = args.get(*idx).ok_or_else(|| {
                CliError::config("--max-records requires an integer").with_tool(tool_id)
            })?;
            opts.limits.max_records = raw.parse::<usize>().map_err(|_| {
                CliError::config(format!("invalid --max-records `{raw}`")).with_tool(tool_id)
            })?;
            Ok(true)
        }
        "--max-output-bytes" if caps.max_output => {
            *idx += 1;
            let raw = args.get(*idx).ok_or_else(|| {
                CliError::config("--max-output-bytes requires an integer").with_tool(tool_id)
            })?;
            opts.limits.max_output_bytes = raw.parse::<usize>().map_err(|_| {
                CliError::config(format!("invalid --max-output-bytes `{raw}`")).with_tool(tool_id)
            })?;
            Ok(true)
        }
        "--max-decompressed-bytes" if caps.max_decompressed => {
            *idx += 1;
            let raw = args.get(*idx).ok_or_else(|| {
                CliError::config("--max-decompressed-bytes requires an integer").with_tool(tool_id)
            })?;
            opts.limits.max_decompressed_bytes = raw.parse::<u64>().map_err(|_| {
                CliError::config(format!("invalid --max-decompressed-bytes `{raw}`"))
                    .with_tool(tool_id)
            })?;
            Ok(true)
        }
        "--max-leading-empty-lines" if caps.max_leading_empty_lines => {
            *idx += 1;
            let raw = args.get(*idx).ok_or_else(|| {
                CliError::config("--max-leading-empty-lines requires an integer").with_tool(tool_id)
            })?;
            opts.limits.max_leading_empty_lines = raw.parse::<u64>().map_err(|_| {
                CliError::config(format!("invalid --max-leading-empty-lines `{raw}`"))
                    .with_tool(tool_id)
            })?;
            Ok(true)
        }
        "-" => {
            if opts.input_path.is_some() {
                return Err(
                    CliError::usage("at most one input file may be provided").with_tool(tool_id)
                );
            }
            opts.input_path = Some("-".to_string());
            Ok(true)
        }
        other if other.starts_with('-') => Ok(false),
        file => {
            if opts.input_path.is_some() {
                return Err(
                    CliError::usage("at most one input file may be provided").with_tool(tool_id)
                );
            }
            opts.input_path = Some(file.to_string());
            Ok(true)
        }
    }
}

const SEQ_STATS_USAGE: &str = "\
Usage: moonwater seq-stats --format <fasta|fastq> [OPTIONS] [FILE]

Exact streaming summary statistics (record count, lengths, N50/L50, and
case-insensitive base counts) for plain-text FASTA and FASTQ
(`moonwater.seq-stats@1.0.0`).

Required scientific configuration:
  -f, --format <fasta|fastq>     Explicit input format (never guessed from filename)

Execution and I/O options:
  -i, --input <FILE>             Input FASTA/FASTQ file (default: stdin, or `-`; may also pass positional FILE)
  -o, --output <FILE>            Output JSON file (default: stdout, or `-`)
  --decompress <CODEC>           Explicit opt-in input decompression (supported: gzip)
  --threads <N|auto>             Intra-tool worker threads >= 1 or `auto` (default: auto on native, 128 KiB small-file bypass; 1 on wasm32)
  --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success (ADR-0008)
  --echo-config                  Print resolved canonical JSON config notice to stderr after validation
  --max-record-bytes <BYTES>     Execution limit per sequence record
  --max-records <COUNT>          Execution limit on record count
  --max-output-bytes <BYTES>     Execution limit on decompressed input bytes
  -h, --help                     Show this help message
";

fn cmd_seq_stats(args: &[String], error_format: ErrorFormat) -> Result<ExitCode, CliError> {
    let tool = find_tool("moonwater.seq-stats@1.0.0")?;
    let mut format: Option<&'static str> = None;
    let mut opts = SingleShortcutOpts::default();
    const CAPS: ShortcutCaps = ShortcutCaps {
        decompress: true,
        threads: true,
        record_bytes: true,
        line_bytes: false,
        max_records: true,
        max_output: true,
        max_decompressed: false,
        max_leading_empty_lines: false,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{SEQ_STATS_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "-f" | "--format" => {
                if format.is_some() {
                    return Err(
                        CliError::usage("duplicate `-f`/`--format` option").with_tool(tool.id)
                    );
                }
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--format requires `fasta` or `fastq`").with_tool(tool.id)
                })?;
                format = Some(match raw.as_str() {
                    "fasta" => "fasta",
                    "fastq" => "fastq",
                    other => {
                        return Err(CliError::config(format!(
                            "invalid --format `{other}` (expected `fasta` or `fastq`)"
                        ))
                        .with_tool(tool.id));
                    }
                });
            }
            _ => {
                if !parse_common_single_arg(tool.id, args, &mut i, &mut opts, CAPS)? {
                    return Err(CliError::usage(format!(
                        "unknown option `{}` for `seq-stats`",
                        args[i]
                    ))
                    .with_tool(tool.id));
                }
            }
        }
        i += 1;
    }

    let format = format.ok_or_else(|| {
        CliError::config(
            "missing required `--format <fasta|fastq>` for `seq-stats` (never guessed from filename)",
        )
        .with_tool(tool.id)
    })?;
    let config_bytes = format!(r#"{{"format":"{format}"}}"#).into_bytes();
    let single_paths: Vec<&str> = opts.input_path.as_deref().into_iter().collect();
    opts.limits.threads = resolve_threads(opts.threads_spec, &single_paths);
    execute_single_input_tool(
        tool,
        &config_bytes,
        opts.input_path.as_deref(),
        opts.output_path.as_deref(),
        opts.receipt_path.as_deref(),
        opts.decompress,
        &opts.limits,
        opts.echo_config,
        error_format,
        "sequences",
    )
}

const BAM_STATS_USAGE: &str = "\
Usage: moonwater bam-stats [OPTIONS] [FILE]

Exact streaming read-only SAMv1 §4.2 BAM alignment summary (flagstat, idxstats,
header metadata, read lengths, MAPQ, and CIGAR op totals; `moonwater.bam-stats@1.0.0`).
Input is natively BGZF/gzip-compressed BAM (do not pass `--decompress`).

Optional scientific configuration:
  --require-bgzf-eof             Fail closed (exit 2) if trailing 28-byte BGZF EOF marker is absent

Execution and I/O options:
  -i, --input <FILE>             Input BGZF/gzip BAM file (default: stdin, or `-`; may also pass positional FILE)
  -o, --output <FILE>            Output JSON file (default: stdout, or `-`)
  --threads <N|auto>             Intra-tool worker threads >= 1 or `auto` (default: auto on native, 128 KiB small-file bypass; 1 on wasm32)
  --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success (ADR-0008)
  --echo-config                  Print resolved canonical JSON config notice to stderr after validation
  --max-decompressed-bytes <N>   Execution limit on decompressed BAM bytes (default: 4294967296)
  -h, --help                     Show this help message
";

fn cmd_bam_stats(args: &[String], error_format: ErrorFormat) -> Result<ExitCode, CliError> {
    let tool = find_tool("moonwater.bam-stats@1.0.0")?;
    let mut require_bgzf_eof = false;
    let mut opts = SingleShortcutOpts::default();
    const CAPS: ShortcutCaps = ShortcutCaps {
        decompress: false,
        threads: true,
        record_bytes: false,
        line_bytes: false,
        max_records: false,
        max_output: false,
        max_decompressed: true,
        max_leading_empty_lines: false,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{BAM_STATS_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "--require-bgzf-eof" => {
                require_bgzf_eof = true;
            }
            _ => {
                if !parse_common_single_arg(tool.id, args, &mut i, &mut opts, CAPS)? {
                    return Err(CliError::usage(format!(
                        "unknown option `{}` for `bam-stats`",
                        args[i]
                    ))
                    .with_tool(tool.id));
                }
            }
        }
        i += 1;
    }

    let config_bytes = format!(r#"{{"requireBgzfEof":{require_bgzf_eof}}}"#).into_bytes();
    let single_paths: Vec<&str> = opts.input_path.as_deref().into_iter().collect();
    opts.limits.threads = resolve_threads(opts.threads_spec, &single_paths);
    execute_single_input_tool(
        tool,
        &config_bytes,
        opts.input_path.as_deref(),
        opts.output_path.as_deref(),
        opts.receipt_path.as_deref(),
        None,
        &opts.limits,
        opts.echo_config,
        error_format,
        "alignments",
    )
}

const VCF_STATS_USAGE: &str = "\
Usage: moonwater vcf-stats [OPTIONS] [FILE]

Exact streaming genome-wide and per-chromosome VCF 4.x variant statistics as
canonical JSON (`moonwater.vcf-stats@1.0.0`).

Optional scientific configuration:
  --include-sv-breakdown         Include additive `bndCount` and `svTypeCounts` SV/BND summaries

Execution and I/O options:
  -i, --input <FILE>             Input VCF file (default: stdin, or `-`; may also pass positional FILE)
  -o, --output <FILE>            Output JSON file (default: stdout, or `-`)
  --decompress <CODEC>           Explicit opt-in input decompression (supported: gzip)
  --threads <N|auto>             Intra-tool worker threads >= 1 or `auto` (default: auto on native, 128 KiB small-file bypass; 1 on wasm32)
  --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success (ADR-0008)
  --echo-config                  Print resolved canonical JSON config notice to stderr after validation
  --max-line-bytes <BYTES>       Execution limit per VCF line (default: 1048576)
  --max-records <COUNT>          Execution limit on record count
  --max-output-bytes <BYTES>     Execution limit on decompressed input bytes
  -h, --help                     Show this help message
";

fn cmd_vcf_stats(args: &[String], error_format: ErrorFormat) -> Result<ExitCode, CliError> {
    let tool = find_tool("moonwater.vcf-stats@1.0.0")?;
    let mut include_sv_breakdown = false;
    let mut opts = SingleShortcutOpts::default();
    const CAPS: ShortcutCaps = ShortcutCaps {
        decompress: true,
        threads: true,
        record_bytes: false,
        line_bytes: true,
        max_records: true,
        max_output: true,
        max_decompressed: false,
        max_leading_empty_lines: false,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{VCF_STATS_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "--include-sv-breakdown" => {
                include_sv_breakdown = true;
            }
            _ => {
                if !parse_common_single_arg(tool.id, args, &mut i, &mut opts, CAPS)? {
                    return Err(CliError::usage(format!(
                        "unknown option `{}` for `vcf-stats`",
                        args[i]
                    ))
                    .with_tool(tool.id));
                }
            }
        }
        i += 1;
    }

    let config_bytes = format!(r#"{{"includeSvBreakdown":{include_sv_breakdown}}}"#).into_bytes();
    let single_paths: Vec<&str> = opts.input_path.as_deref().into_iter().collect();
    opts.limits.threads = resolve_threads(opts.threads_spec, &single_paths);
    execute_single_input_tool(
        tool,
        &config_bytes,
        opts.input_path.as_deref(),
        opts.output_path.as_deref(),
        opts.receipt_path.as_deref(),
        opts.decompress,
        &opts.limits,
        opts.echo_config,
        error_format,
        "variants",
    )
}

const BED_STATS_USAGE: &str = "\
Usage: moonwater bed-stats [OPTIONS] [FILE]

Exact genome-wide and per-chromosome BED3+ interval summary statistics as
canonical JSON (`moonwater.bed-stats@1.0.0`).

Execution and I/O options:
  -i, --input <FILE>             Input BED file (default: stdin, or `-`; may also pass positional FILE)
  -o, --output <FILE>            Output JSON file (default: stdout, or `-`)
  --decompress <CODEC>           Explicit opt-in input decompression (supported: gzip)
  --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success (ADR-0008)
  --echo-config                  Print resolved canonical JSON config notice to stderr after validation
  --max-line-bytes <BYTES>       Execution limit per BED line (default: 1048576)
  --max-records <COUNT>          Execution limit on interval count
  --max-output-bytes <BYTES>     Execution limit on decompressed input bytes
  -h, --help                     Show this help message
";

fn cmd_bed_stats(args: &[String], error_format: ErrorFormat) -> Result<ExitCode, CliError> {
    let tool = find_tool("moonwater.bed-stats@1.0.0")?;
    let mut opts = SingleShortcutOpts::default();
    const CAPS: ShortcutCaps = ShortcutCaps {
        decompress: true,
        threads: false,
        record_bytes: false,
        line_bytes: true,
        max_records: true,
        max_output: true,
        max_decompressed: false,
        max_leading_empty_lines: false,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{BED_STATS_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            _ => {
                if !parse_common_single_arg(tool.id, args, &mut i, &mut opts, CAPS)? {
                    return Err(CliError::usage(format!(
                        "unknown option `{}` for `bed-stats`",
                        args[i]
                    ))
                    .with_tool(tool.id));
                }
            }
        }
        i += 1;
    }

    execute_single_input_tool(
        tool,
        b"{}",
        opts.input_path.as_deref(),
        opts.output_path.as_deref(),
        opts.receipt_path.as_deref(),
        opts.decompress,
        &opts.limits,
        opts.echo_config,
        error_format,
        "intervals",
    )
}

const GFF_STATS_USAGE: &str = "\
Usage: moonwater gff-stats --format <gff3|gtf> [OPTIONS] [FILE]

Exact genome-wide, per-seqid, and per-featureType summary statistics over
plain-text GFF3 or GTF annotations as canonical JSON (`moonwater.gff-stats@1.0.0`).

Required scientific configuration:
  -f, --format <gff3|gtf>        Explicit annotation format (never guessed from filename)

Execution and I/O options:
  -i, --input <FILE>             Input GFF3/GTF file (default: stdin, or `-`; may also pass positional FILE)
  -o, --output <FILE>            Output JSON file (default: stdout, or `-`)
  --decompress <CODEC>           Explicit opt-in input decompression (supported: gzip)
  --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success (ADR-0008)
  --echo-config                  Print resolved canonical JSON config notice to stderr after validation
  --max-line-bytes <BYTES>       Execution limit per GFF/GTF line (default: 1048576)
  --max-records <COUNT>          Execution limit on record count
  --max-output-bytes <BYTES>     Execution limit on decompressed input bytes
  -h, --help                     Show this help message
";

fn cmd_gff_stats(args: &[String], error_format: ErrorFormat) -> Result<ExitCode, CliError> {
    let tool = find_tool("moonwater.gff-stats@1.0.0")?;
    let mut format: Option<&'static str> = None;
    let mut opts = SingleShortcutOpts::default();
    const CAPS: ShortcutCaps = ShortcutCaps {
        decompress: true,
        threads: false,
        record_bytes: false,
        line_bytes: true,
        max_records: true,
        max_output: true,
        max_decompressed: false,
        max_leading_empty_lines: false,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{GFF_STATS_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "-f" | "--format" => {
                if format.is_some() {
                    return Err(
                        CliError::usage("duplicate `-f`/`--format` option").with_tool(tool.id)
                    );
                }
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--format requires `gff3` or `gtf`").with_tool(tool.id)
                })?;
                format = Some(match raw.as_str() {
                    "gff3" => "gff3",
                    "gtf" => "gtf",
                    other => {
                        return Err(CliError::config(format!(
                            "invalid --format `{other}` (expected `gff3` or `gtf`)"
                        ))
                        .with_tool(tool.id));
                    }
                });
            }
            _ => {
                if !parse_common_single_arg(tool.id, args, &mut i, &mut opts, CAPS)? {
                    return Err(CliError::usage(format!(
                        "unknown option `{}` for `gff-stats`",
                        args[i]
                    ))
                    .with_tool(tool.id));
                }
            }
        }
        i += 1;
    }

    let format = format.ok_or_else(|| {
        CliError::config(
            "missing required `--format <gff3|gtf>` for `gff-stats` (never guessed from filename)",
        )
        .with_tool(tool.id)
    })?;
    let config_bytes = format!(r#"{{"format":"{format}"}}"#).into_bytes();
    execute_single_input_tool(
        tool,
        &config_bytes,
        opts.input_path.as_deref(),
        opts.output_path.as_deref(),
        opts.receipt_path.as_deref(),
        opts.decompress,
        &opts.limits,
        opts.echo_config,
        error_format,
        "annotations",
    )
}

const SEQ_DETECT_USAGE: &str = "\
Usage: moonwater seq-detect [OPTIONS] [FILE]

Exact leading-byte format detector classifying streams as FASTA, FASTQ,
compressed (gzip/bzip2/xz/zstd), empty, or unknown (`moonwater.seq-detect@1.0.0`).

Execution and I/O options:
  -i, --input <FILE>             Input file (default: stdin, or `-`; may also pass positional FILE)
  -o, --output <FILE>            Output JSON file (default: stdout, or `-`)
  --decompress <CODEC>           Explicit opt-in input decompression (supported: gzip)
  --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success (ADR-0008)
  --echo-config                  Print resolved canonical JSON config notice to stderr after validation
  --max-leading-empty-lines <N>  Execution limit on leading blank lines
  --max-output-bytes <BYTES>     Execution limit on decompressed input bytes
  -h, --help                     Show this help message
";

fn cmd_seq_detect(args: &[String], error_format: ErrorFormat) -> Result<ExitCode, CliError> {
    let tool = find_tool("moonwater.seq-detect@1.0.0")?;
    let mut opts = SingleShortcutOpts::default();
    const CAPS: ShortcutCaps = ShortcutCaps {
        decompress: true,
        threads: false,
        record_bytes: false,
        line_bytes: false,
        max_records: false,
        max_output: true,
        max_decompressed: false,
        max_leading_empty_lines: true,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{SEQ_DETECT_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            _ => {
                if !parse_common_single_arg(tool.id, args, &mut i, &mut opts, CAPS)? {
                    return Err(CliError::usage(format!(
                        "unknown option `{}` for `seq-detect`",
                        args[i]
                    ))
                    .with_tool(tool.id));
                }
            }
        }
        i += 1;
    }

    execute_single_input_tool(
        tool,
        b"{}",
        opts.input_path.as_deref(),
        opts.output_path.as_deref(),
        opts.receipt_path.as_deref(),
        opts.decompress,
        &opts.limits,
        opts.echo_config,
        error_format,
        "bytes",
    )
}

const BAM_ALLELE_COUNTS_USAGE: &str = "\
Usage: moonwater bam-allele-counts --alignments <BAM> --sites <VCF> [OPTIONS]

Compute exact per-site base and deletion allele counts (A/C/G/T/N/del, depth,
refCount, altCount, otherCount, and exact 6-decimal round-half-to-even altFraction
and maf) from a BGZF/gzip SAMv1 §4.2 BAM stream at plain-text VCF 4.x biallelic
SNP sites (`moonwater.bam-allele-counts` v1.0.0).

Required inputs:
  -a, --alignments <FILE>            Input BGZF/gzip SAMv1 BAM file (or `-` for stdin)
  -s, --sites <FILE>                 Input plain-text VCF 4.x SNP sites file (or `-` for stdin)

Scientific configuration:
  --min-mapq <0..=255>               Minimum mapping quality (default: 0; excludes 255 when > 0)
  --min-baseq <0..=93>               Minimum Phred base quality (default: 0; excludes 0xFF when > 0; D unaffected)
  --include-non-primary              Include secondary/QC-fail/duplicate/supplementary reads (primaryOnly=false)
  --non-snp-policy <reject|skip>     Non-biallelic-SNP VCF record policy (default: reject)
  --chrom-mismatch-policy <pol>      reject | ignore (default: reject; alias: --chrom-mismatch)
  --require-bgzf-eof                 Fail closed (exit 2) if trailing 28-byte BGZF EOF marker is absent

Execution & I/O options:
  -o, --output <FILE>                Output file path (default: stdout, or `-`)
  --threads <N|auto>                 Intra-tool worker threads >= 1 or `auto` (default: auto on native, 128 KiB small-file bypass; 1 on wasm32)
  --receipt <FILE>                   Write SHA-256 provenance receipt JSON on success
  --max-decompressed-bytes <BYTES>   Maximum decompressed BAM bytes (default: 4294967296)
  --max-line-bytes <BYTES>           Maximum bytes per VCF line (default: 1048576)
  --max-records <COUNT>              Maximum VCF records (default: 50000000)
  -h, --help                         Show this help message
";

fn cmd_bam_allele_counts(args: &[String]) -> Result<ExitCode, CliError> {
    let tool = find_tool("moonwater.bam-allele-counts")?;
    let mut alignments_path: Option<String> = None;
    let mut sites_path: Option<String> = None;
    let mut config = moonwater_bam_allele_counts::Config::default();
    let mut output_path: Option<String> = None;
    let mut receipt_path: Option<String> = None;
    let mut limits = ExecLimits::default();
    let mut threads_spec = ThreadsSpec::Auto;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{BAM_ALLELE_COUNTS_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "--alignments" | "-a" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--alignments requires a file path or `-`"))?;
                if alignments_path.replace(path.clone()).is_some() {
                    return Err(
                        CliError::usage("duplicate `--alignments` option").with_tool(tool.id)
                    );
                }
            }
            "--sites" | "-s" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--sites requires a file path or `-`"))?;
                if sites_path.replace(path.clone()).is_some() {
                    return Err(CliError::usage("duplicate `--sites` option").with_tool(tool.id));
                }
            }
            "--min-mapq" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--min-mapq requires an integer in 0..=255").with_tool(tool.id)
                })?;
                config.min_mapq = raw.parse::<u8>().map_err(|_| {
                    CliError::config(format!("invalid --min-mapq `{raw}` (expected 0..=255)"))
                        .with_tool(tool.id)
                })?;
            }
            "--min-baseq" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--min-baseq requires an integer in 0..=93").with_tool(tool.id)
                })?;
                let parsed = raw.parse::<u8>().map_err(|_| {
                    CliError::config(format!("invalid --min-baseq `{raw}` (expected 0..=93)"))
                        .with_tool(tool.id)
                })?;
                if parsed > moonwater_bam_allele_counts::MAX_BASEQ {
                    return Err(CliError::config(format!(
                        "invalid --min-baseq `{raw}` (expected 0..=93)"
                    ))
                    .with_tool(tool.id));
                }
                config.min_baseq = parsed;
            }
            "--include-non-primary" => {
                config.primary_only = false;
            }
            "--non-snp-policy" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--non-snp-policy requires `reject` or `skip`")
                        .with_tool(tool.id)
                })?;
                config.non_snp_policy = moonwater_bam_allele_counts::NonSnpPolicy::parse(raw)
                    .map_err(|e| CliError::config(e.to_string()).with_tool(tool.id))?;
            }
            "--chrom-mismatch-policy" | "--chrom-mismatch" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--chrom-mismatch-policy requires `reject` or `ignore`")
                        .with_tool(tool.id)
                })?;
                config.chrom_mismatch_policy =
                    moonwater_bam_allele_counts::ChromMismatchPolicy::parse(raw)
                        .map_err(|e| CliError::config(e.to_string()).with_tool(tool.id))?;
            }
            "--require-bgzf-eof" => {
                config.require_bgzf_eof = true;
            }
            "--output" | "-o" => {
                i += 1;
                output_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--output requires a path"))?
                        .clone(),
                );
            }
            "--threads" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--threads requires a positive integer >= 1 or `auto`")
                        .with_tool(tool.id)
                })?;
                threads_spec = parse_threads_spec(raw)
                    .map_err(|msg| CliError::config(msg).with_tool(tool.id))?;
            }
            "--receipt" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--receipt requires a path"))?;
                if path.is_empty() {
                    return Err(CliError::usage("--receipt path must be non-empty"));
                }
                receipt_path = Some(path.clone());
            }
            "--max-decompressed-bytes" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--max-decompressed-bytes requires an integer")
                })?;
                limits.max_decompressed_bytes = raw.parse::<u64>().map_err(|_| {
                    CliError::config(format!("invalid --max-decompressed-bytes `{raw}`"))
                })?;
            }
            "--max-line-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-line-bytes requires an integer"))?;
                limits.max_line_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-line-bytes `{raw}`")))?;
            }
            "--max-records" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-records requires an integer"))?;
                limits.max_records = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-records `{raw}`")))?;
            }
            other => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `bam-allele-counts`"
                ))
                .with_tool(tool.id));
            }
        }
        i += 1;
    }

    let alignments_path = alignments_path.ok_or_else(|| {
        CliError::usage("missing required `--alignments <PATH>` for `bam-allele-counts`")
            .with_tool(tool.id)
            .with_port("alignments")
    })?;
    let sites_path = sites_path.ok_or_else(|| {
        CliError::usage("missing required `--sites <PATH>` for `bam-allele-counts`")
            .with_tool(tool.id)
            .with_port("sites")
    })?;
    if alignments_path == "-" && sites_path == "-" {
        return Err(CliError::usage(
            "at most one of `--alignments` or `--sites` may read from stdin (`-`)",
        )
        .with_tool(tool.id));
    }

    let config_json = format!(
        r#"{{"chromMismatchPolicy":"{}","minBaseq":{},"minMapq":{},"nonSnpPolicy":"{}","primaryOnly":{},"requireBgzfEof":{}}}"#,
        config.chrom_mismatch_policy.as_str(),
        config.min_baseq,
        config.min_mapq,
        config.non_snp_policy.as_str(),
        config.primary_only,
        config.require_bgzf_eof
    );
    let config_bytes = config_json.as_bytes();
    validate_tool_config(tool, config_bytes)?;

    let mut input_ports = BTreeMap::new();
    input_ports.insert("alignments".to_string(), alignments_path);
    input_ports.insert("sites".to_string(), sites_path);

    let port_paths: Vec<&str> = input_ports.values().map(String::as_str).collect();
    limits.threads = resolve_threads(threads_spec, &port_paths);

    let want_receipt = receipt_path.is_some();
    let mut readers: BTreeMap<String, Box<dyn io::BufRead + Send>> = BTreeMap::new();
    let mut handles = BTreeMap::new();

    for (port_name, path) in &input_ports {
        let opened = open_port_reader_with_optional_gzip(
            tool.id,
            port_name,
            path,
            None,
            &limits,
            want_receipt,
        )?;
        readers.insert(port_name.clone(), opened.reader);
        if let Some(h) = opened.handle {
            handles.insert(port_name.clone(), h);
        }
    }

    if let Some(rpath) = receipt_path.as_deref() {
        let raw_writer: Box<dyn Write + Send> = match output_path.as_deref() {
            None | Some("-") => Box::new(io::stdout()),
            Some(path) => {
                let file = File::create(path).map_err(|e| {
                    CliError::io(format!("failed to create output `{path}`: {e}"))
                        .with_tool(tool.id)
                })?;
                Box::new(file)
            }
        };
        let mut hashing_writer = BufferedHashingWriter::new(raw_writer);
        run_tool_multi(
            tool,
            config_bytes,
            &mut readers,
            &mut hashing_writer,
            &limits,
        )?;
        hashing_writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
        drop(readers);

        let mut input_digests = BTreeMap::new();
        for (port_name, handle) in handles {
            let (sha256, bytes) = handle.snapshot();
            input_digests.insert(port_name, StreamDigest::new(sha256, bytes));
        }
        let (out_sha256, out_bytes) = hashing_writer
            .finish()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
        let config_val =
            parse_canonical_config(config_bytes).map_err(|e| e.with_tool_if_none(tool.id))?;
        let receipt = Receipt::for_tool(
            tool.id,
            tool.version,
            config_val,
            None,
            input_digests,
            StreamDigest::new(out_sha256, out_bytes),
        );
        write_receipt_file(rpath, &receipt).map_err(|e| e.with_tool_if_none(tool.id))?;
    } else {
        let mut writer: Box<dyn Write + Send> = match output_path.as_deref() {
            None | Some("-") => Box::new(BufWriter::with_capacity(
                DEFAULT_IO_BUFFER_BYTES,
                io::stdout(),
            )),
            Some(path) => {
                let file = File::create(path).map_err(|e| {
                    CliError::io(format!("failed to create output `{path}`: {e}"))
                        .with_tool(tool.id)
                })?;
                Box::new(BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
            }
        };
        run_tool_multi(tool, config_bytes, &mut readers, writer.as_mut(), &limits)?;
        writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
    }

    Ok(ExitCode::from(EXIT_OK))
}

const BED_NUC_USAGE: &str = "\
Usage: moonwater bed-nuc --intervals <BED> --reference <FASTA> [OPTIONS]

Profile exact per-interval nucleotide composition (AT/GC fractions via exact
u128 round-half-to-even arithmetic, A/C/G/T/N/other/masked counts, and seqLen)
for plain-text BED3+ intervals against a plain-text FASTA reference.

Required inputs:
  -b, --intervals <FILE>             Input BED3+ intervals file (or `-` for stdin)
  -f, --reference <FILE>             Reference FASTA file (or `-` for stdin)

Scientific configuration:
  --gc-denominator <total|acgt>      AT/GC fraction denominator (default: total)
  --chrom-mismatch-policy <pol>      reject | ignore (default: reject)

Execution & boundary options:
  --decompress <gzip>                Opt-in decompression for gzip/BGZF-prefixed inputs
  -o, --output <FILE>                Output file path (default: stdout, or `-`)
  --receipt <FILE>                   Write SHA-256 provenance receipt JSON on success
  --max-input-bytes <BYTES>          Maximum input bytes per port / combined
  --max-output-bytes <BYTES>         Maximum output bytes (default: 1073741824)
  --max-line-bytes <BYTES>           Maximum bytes per BED line (default: 1048576)
  --max-record-bytes <BYTES>         Maximum bytes per FASTA contig (default: 1073741824)
  --max-records <COUNT>              Maximum records per stream (default: 50000000)
  -h, --help                         Show this help message
";

struct OpenedPort {
    reader: Box<dyn io::BufRead + Send>,
    handle: Option<moonwater_cli::sha256::SharedHashHandle>,
    pre_digest: Option<StreamDigest>,
}

fn open_port_reader_with_optional_gzip(
    tool_id: &str,
    port_name: &str,
    path: &str,
    decompress: Option<DecompressCodec>,
    limits: &ExecLimits,
    hash_input: bool,
) -> Result<OpenedPort, CliError> {
    let raw_reader: Box<dyn io::BufRead + Send> = if path == "-" {
        Box::new(BufReader::with_capacity(
            DEFAULT_IO_BUFFER_BYTES,
            io::stdin(),
        ))
    } else {
        let file = File::open(path).map_err(|e| {
            CliError::io(format!(
                "failed to open input port `{port_name}` (`{path}`): {e}"
            ))
            .with_tool(tool_id)
            .with_port(port_name)
        })?;
        Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
    };

    match decompress {
        None => {
            if hash_input {
                let (hashing_reader, handle) = SharedHashingBufReader::new(raw_reader);
                Ok(OpenedPort {
                    reader: Box::new(hashing_reader),
                    handle: Some(handle),
                    pre_digest: None,
                })
            } else {
                Ok(OpenedPort {
                    reader: raw_reader,
                    handle: None,
                    pre_digest: None,
                })
            }
        }
        Some(DecompressCodec::Gzip) => {
            let mut raw_buf = raw_reader;
            let is_gzip = {
                let peek = raw_buf.fill_buf().map_err(|e| {
                    CliError::io(format!(
                        "failed to read input port `{port_name}` (`{path}`): {e}"
                    ))
                    .with_tool(tool_id)
                    .with_port(port_name)
                })?;
                peek.len() >= 2 && peek[0] == 0x1F && peek[1] == 0x8B
            };
            if !is_gzip {
                if hash_input {
                    let (hashing_reader, handle) = SharedHashingBufReader::new(raw_buf);
                    Ok(OpenedPort {
                        reader: Box::new(hashing_reader),
                        handle: Some(handle),
                        pre_digest: None,
                    })
                } else {
                    Ok(OpenedPort {
                        reader: raw_buf,
                        handle: None,
                        pre_digest: None,
                    })
                }
            } else {
                let err_slot = new_gzip_error_slot();
                let max_bytes = limits.max_input_bytes as u64;
                if hash_input {
                    let (hashing_raw, handle) = SharedHashingBufReader::new(raw_buf);
                    let gz_reader = StreamingGzipReader::new(hashing_raw, max_bytes, err_slot)
                        .map_err(|e| {
                            map_gzip_boundary_err(e)
                                .with_tool(tool_id)
                                .with_port(port_name)
                        })?;
                    Ok(OpenedPort {
                        reader: Box::new(BufReader::with_capacity(
                            DEFAULT_IO_BUFFER_BYTES,
                            gz_reader,
                        )),
                        handle: Some(handle),
                        pre_digest: None,
                    })
                } else {
                    let gz_reader = StreamingGzipReader::new(raw_buf, max_bytes, err_slot)
                        .map_err(|e| {
                            map_gzip_boundary_err(e)
                                .with_tool(tool_id)
                                .with_port(port_name)
                        })?;
                    Ok(OpenedPort {
                        reader: Box::new(BufReader::with_capacity(
                            DEFAULT_IO_BUFFER_BYTES,
                            gz_reader,
                        )),
                        handle: None,
                        pre_digest: None,
                    })
                }
            }
        }
    }
}

fn parse_decompress_port_arg(
    spec: &str,
    decompress_ports: &mut BTreeMap<String, DecompressCodec>,
) -> Result<(), CliError> {
    let (port_name, raw_codec) = spec.split_once('=').ok_or_else(|| {
        CliError::usage(format!(
            "invalid --decompress-port `{spec}` (expected `<port>=<CODEC>`, e.g. `r1=gzip`)"
        ))
    })?;
    if port_name.is_empty() || raw_codec.is_empty() {
        return Err(CliError::usage(format!(
            "invalid --decompress-port `{spec}` (port name and codec must be non-empty)"
        )));
    }
    let codec = parse_decompress_codec(raw_codec).map_err(|e| e.with_port(port_name))?;
    if decompress_ports
        .insert(port_name.to_string(), codec)
        .is_some()
    {
        return Err(
            CliError::usage(format!("duplicate --decompress-port `{port_name}`"))
                .with_port(port_name),
        );
    }
    Ok(())
}

fn port_forbids_gzip_decompress(tool_id: &str, port_name: &str) -> bool {
    matches!(
        (tool_id, port_name),
        ("moonwater.bam-depth", "alignments")
            | ("moonwater.bam-allele-counts", "alignments")
            | ("moonwater.mlp-infer", "model")
            | ("moonwater.gzip-decompress", _)
            | ("moonwater.bam-stats", _)
            | ("moonwater.bam-umi-stats", _)
            | ("moonwater.bam-mod-pileup", _)
            | ("moonwater.bam-redact", _)
            | ("moonwater.bam-cat", _)
            | ("moonwater.bam-filter", _)
            | ("moonwater.bam-index", _)
            | ("moonwater.bcf-to-vcf", _)
    )
}

fn open_port_reader_strict_gzip(
    tool_id: &str,
    port_name: &str,
    path: &str,
    decompress: Option<DecompressCodec>,
    limits: &ExecLimits,
    hash_input: bool,
) -> Result<OpenedPort, CliError> {
    let raw_reader: Box<dyn io::BufRead + Send> = if path == "-" {
        Box::new(BufReader::with_capacity(
            DEFAULT_IO_BUFFER_BYTES,
            io::stdin(),
        ))
    } else {
        let file = File::open(path).map_err(|e| {
            let err = CliError::io(format!(
                "failed to open input port `{port_name}` (`{path}`): {e}"
            ))
            .with_port(port_name);
            if tool_id.is_empty() {
                err
            } else {
                err.with_tool(tool_id)
            }
        })?;
        Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
    };

    match decompress {
        None => {
            if hash_input {
                let (hashing_reader, handle) = SharedHashingBufReader::new(raw_reader);
                Ok(OpenedPort {
                    reader: Box::new(hashing_reader),
                    handle: Some(handle),
                    pre_digest: None,
                })
            } else {
                Ok(OpenedPort {
                    reader: raw_reader,
                    handle: None,
                    pre_digest: None,
                })
            }
        }
        Some(DecompressCodec::Gzip) => {
            let err_slot = new_gzip_error_slot();
            let max_bytes = limits.max_output_bytes as u64;
            let map_err = |e: moonwater_gzip_decompress::Error| {
                let err = map_gzip_boundary_err(e).with_port(port_name);
                if tool_id.is_empty() {
                    err
                } else {
                    err.with_tool(tool_id)
                }
            };
            if hash_input {
                let (hashing_raw, handle) = SharedHashingBufReader::new(raw_reader);
                let gz_reader =
                    StreamingGzipReader::new(hashing_raw, max_bytes, err_slot).map_err(map_err)?;
                Ok(OpenedPort {
                    reader: Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, gz_reader)),
                    handle: Some(handle),
                    pre_digest: None,
                })
            } else {
                let gz_reader =
                    StreamingGzipReader::new(raw_reader, max_bytes, err_slot).map_err(map_err)?;
                Ok(OpenedPort {
                    reader: Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, gz_reader)),
                    handle: None,
                    pre_digest: None,
                })
            }
        }
    }
}

fn cmd_bed_nuc(args: &[String]) -> Result<ExitCode, CliError> {
    let tool = find_tool("moonwater.bed-nuc")?;
    let mut intervals_path: Option<String> = None;
    let mut reference_path: Option<String> = None;
    let mut reference_fai: Option<String> = None;
    let mut gc_denominator = moonwater_bed_nuc::GcDenominator::default();
    let mut chrom_mismatch_policy = moonwater_bed_nuc::ChromMismatchPolicy::default();
    let mut decompress: Option<DecompressCodec> = None;
    let mut output_path: Option<String> = None;
    let mut receipt_path: Option<String> = None;
    let mut limits = ExecLimits::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{BED_NUC_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "--intervals" | "-b" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--intervals requires a file path or `-`"))?;
                if intervals_path.replace(path.clone()).is_some() {
                    return Err(
                        CliError::usage("duplicate `--intervals` option").with_tool(tool.id)
                    );
                }
            }
            "--reference" | "-f" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--reference requires a file path or `-`"))?;
                if reference_path.replace(path.clone()).is_some() {
                    return Err(
                        CliError::usage("duplicate `--reference` option").with_tool(tool.id)
                    );
                }
            }
            "--reference-fai" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--reference-fai requires a .fai file path"))?;
                if reference_fai.replace(path.clone()).is_some() {
                    return Err(
                        CliError::usage("duplicate `--reference-fai` option").with_tool(tool.id)
                    );
                }
            }
            "--gc-denominator" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--gc-denominator requires `total` or `acgt`")
                        .with_tool(tool.id)
                })?;
                gc_denominator = moonwater_bed_nuc::GcDenominator::parse(raw)
                    .map_err(|e| CliError::config(e.to_string()).with_tool(tool.id))?;
            }
            "--chrom-mismatch-policy" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--chrom-mismatch-policy requires `reject` or `ignore`")
                        .with_tool(tool.id)
                })?;
                chrom_mismatch_policy = moonwater_bed_nuc::ChromMismatchPolicy::parse(raw)
                    .map_err(|e| CliError::config(e.to_string()).with_tool(tool.id))?;
            }
            "--decompress" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--decompress requires a codec (gzip)").with_tool(tool.id)
                })?;
                decompress = Some(parse_decompress_codec(raw).map_err(|e| e.with_tool(tool.id))?);
            }
            "--output" | "-o" => {
                i += 1;
                output_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--output requires a path"))?
                        .clone(),
                );
            }
            "--receipt" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--receipt requires a path"))?;
                if path.is_empty() {
                    return Err(CliError::usage("--receipt path must be non-empty"));
                }
                receipt_path = Some(path.clone());
            }
            "--max-input-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-input-bytes requires an integer"))?;
                limits.max_input_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-input-bytes `{raw}`")))?;
            }
            "--max-output-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-output-bytes requires an integer"))?;
                limits.max_output_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-output-bytes `{raw}`")))?;
            }
            "--max-line-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-line-bytes requires an integer"))?;
                limits.max_line_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-line-bytes `{raw}`")))?;
            }
            "--max-record-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-record-bytes requires an integer"))?;
                limits.max_record_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-record-bytes `{raw}`")))?;
            }
            "--max-records" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-records requires an integer"))?;
                limits.max_records = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-records `{raw}`")))?;
            }
            other => {
                return Err(
                    CliError::usage(format!("unknown option `{other}` for `bed-nuc`"))
                        .with_tool(tool.id),
                );
            }
        }
        i += 1;
    }

    let intervals_path = intervals_path.ok_or_else(|| {
        CliError::usage("missing required `--intervals <PATH>` for `bed-nuc`")
            .with_tool(tool.id)
            .with_port("intervals")
    })?;
    let reference_path = reference_path.ok_or_else(|| {
        CliError::usage("missing required `--reference <PATH>` for `bed-nuc`")
            .with_tool(tool.id)
            .with_port("reference")
    })?;
    if intervals_path == "-" && reference_path == "-" {
        return Err(CliError::usage(
            "at most one of `--intervals` or `--reference` may read from stdin (`-`)",
        )
        .with_tool(tool.id));
    }

    let config_json = format!(
        r#"{{"chromMismatchPolicy":"{}","gcDenominator":"{}"}}"#,
        chrom_mismatch_policy.as_str(),
        gc_denominator.as_str()
    );
    let config_bytes = config_json.as_bytes();
    validate_tool_config(tool, config_bytes)?;

    if let Some(fai_path) = reference_fai.as_deref() {
        if reference_path == "-" {
            return Err(CliError::usage(
                "--reference-fai requires a seekable `--reference` file path, not stdin (`-`)",
            )
            .with_tool(tool.id)
            .with_port("reference"));
        }
        let want_receipt = receipt_path.is_some();
        let opened_iv = open_port_reader_with_optional_gzip(
            tool.id,
            "intervals",
            &intervals_path,
            decompress,
            &limits,
            want_receipt,
        )?;
        let fasta_file = File::open(&reference_path).map_err(|e| {
            CliError::io(format!("failed to open `{reference_path}`: {e}"))
                .with_tool(tool.id)
                .with_port("reference")
        })?;
        let fai_file = File::open(fai_path).map_err(|e| {
            CliError::io(format!("failed to open `{fai_path}`: {e}"))
                .with_tool(tool.id)
                .with_port("reference")
        })?;
        let fai_reader = BufReader::with_capacity(64 * 1024, fai_file);

        if let Some(rpath) = receipt_path.as_deref() {
            let raw_writer: Box<dyn Write + Send> = match output_path.as_deref() {
                None | Some("-") => Box::new(io::stdout()),
                Some(path) => {
                    let file = File::create(path).map_err(|e| {
                        CliError::io(format!("failed to create output `{path}`: {e}"))
                            .with_tool(tool.id)
                    })?;
                    Box::new(file)
                }
            };
            let mut hashing_writer = BufferedHashingWriter::new(raw_writer);
            run_bed_nuc_indexed(
                config_bytes,
                opened_iv.reader,
                fasta_file,
                fai_reader,
                &mut hashing_writer,
                &limits,
            )?;
            hashing_writer.flush().map_err(|e| {
                CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id)
            })?;
            let mut input_digests = BTreeMap::new();
            if let Some(d) = opened_iv.pre_digest {
                input_digests.insert("intervals".to_string(), d);
            } else if let Some(h) = opened_iv.handle {
                let (sha, bytes) = h.snapshot();
                input_digests.insert("intervals".to_string(), StreamDigest::new(sha, bytes));
            }
            let ref_hash_file = File::open(&reference_path).map_err(|e| {
                CliError::io(format!("failed to hash reference `{reference_path}`: {e}"))
                    .with_tool(tool.id)
                    .with_port("reference")
            })?;
            let (ref_sha, ref_bytes) = hash_reader(ref_hash_file).map_err(|e| {
                CliError::io(format!("failed to hash reference `{reference_path}`: {e}"))
                    .with_tool(tool.id)
                    .with_port("reference")
            })?;
            input_digests.insert(
                "reference".to_string(),
                StreamDigest::new(ref_sha, ref_bytes),
            );
            let (out_sha256, out_bytes) = hashing_writer.finish().map_err(|e| {
                CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id)
            })?;
            let config_val =
                parse_canonical_config(config_bytes).map_err(|e| e.with_tool_if_none(tool.id))?;
            let receipt = Receipt::for_tool(
                tool.id,
                tool.version,
                config_val,
                decompress.map(DecompressCodec::as_str),
                input_digests,
                StreamDigest::new(out_sha256, out_bytes),
            );
            write_receipt_file(rpath, &receipt).map_err(|e| e.with_tool_if_none(tool.id))?;
            return Ok(ExitCode::from(EXIT_OK));
        }

        let mut writer: Box<dyn Write + Send> = match output_path.as_deref() {
            None | Some("-") => Box::new(BufWriter::with_capacity(
                DEFAULT_IO_BUFFER_BYTES,
                io::stdout(),
            )),
            Some(path) => {
                let file = File::create(path).map_err(|e| {
                    CliError::io(format!("failed to create output `{path}`: {e}"))
                        .with_tool(tool.id)
                })?;
                Box::new(BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
            }
        };
        run_bed_nuc_indexed(
            config_bytes,
            opened_iv.reader,
            fasta_file,
            fai_reader,
            writer.as_mut(),
            &limits,
        )?;
        writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
        return Ok(ExitCode::from(EXIT_OK));
    }

    let mut input_ports = BTreeMap::new();
    input_ports.insert("intervals".to_string(), intervals_path);
    input_ports.insert("reference".to_string(), reference_path);

    let want_receipt = receipt_path.is_some();
    let mut readers: BTreeMap<String, Box<dyn io::BufRead + Send>> = BTreeMap::new();
    let mut handles = BTreeMap::new();
    let mut precomputed_digests: BTreeMap<String, StreamDigest> = BTreeMap::new();

    for (port_name, path) in &input_ports {
        let opened = open_port_reader_with_optional_gzip(
            tool.id,
            port_name,
            path,
            decompress,
            &limits,
            want_receipt,
        )?;
        readers.insert(port_name.clone(), opened.reader);
        if let Some(h) = opened.handle {
            handles.insert(port_name.clone(), h);
        }
        if let Some(d) = opened.pre_digest {
            precomputed_digests.insert(port_name.clone(), d);
        }
    }

    if let Some(rpath) = receipt_path.as_deref() {
        let raw_writer: Box<dyn Write + Send> = match output_path.as_deref() {
            None | Some("-") => Box::new(io::stdout()),
            Some(path) => {
                let file = File::create(path).map_err(|e| {
                    CliError::io(format!("failed to create output `{path}`: {e}"))
                        .with_tool(tool.id)
                })?;
                Box::new(file)
            }
        };
        let mut hashing_writer = BufferedHashingWriter::new(raw_writer);
        run_tool_multi(
            tool,
            config_bytes,
            &mut readers,
            &mut hashing_writer,
            &limits,
        )?;
        hashing_writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
        drop(readers);

        let mut input_digests = precomputed_digests;
        for (port_name, handle) in handles {
            let (sha256, bytes) = handle.snapshot();
            input_digests.insert(port_name, StreamDigest::new(sha256, bytes));
        }
        let (out_sha256, out_bytes) = hashing_writer
            .finish()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
        let config_val =
            parse_canonical_config(config_bytes).map_err(|e| e.with_tool_if_none(tool.id))?;
        let receipt = Receipt::for_tool(
            tool.id,
            tool.version,
            config_val,
            decompress.map(DecompressCodec::as_str),
            input_digests,
            StreamDigest::new(out_sha256, out_bytes),
        );
        write_receipt_file(rpath, &receipt).map_err(|e| e.with_tool_if_none(tool.id))?;
    } else {
        let mut writer: Box<dyn Write + Send> = match output_path.as_deref() {
            None | Some("-") => Box::new(BufWriter::with_capacity(
                DEFAULT_IO_BUFFER_BYTES,
                io::stdout(),
            )),
            Some(path) => {
                let file = File::create(path).map_err(|e| {
                    CliError::io(format!("failed to create output `{path}`: {e}"))
                        .with_tool(tool.id)
                })?;
                Box::new(BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
            }
        };
        run_tool_multi(tool, config_bytes, &mut readers, writer.as_mut(), &limits)?;
        writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
    }

    Ok(ExitCode::from(EXIT_OK))
}

const CHROM_RENAME_USAGE: &str = "\
Usage: moonwater chrom-rename --format <bed|vcf|gff|chrom_sizes> --aliases <FILE> [OPTIONS]

Deterministically rename chromosomes/contigs across plain-text BED3+, VCF 4.x,
GFF3/GTF, or .chrom.sizes/.fa.fai streams (`moonwater.chrom-rename` v1.0.0).

Required options:
  -f, --format <FORMAT>          Explicit format: bed | vcf | gff | chrom_sizes
  -a, --aliases <FILE>           2-column tab-separated old_name\\tnew_name alias map (or `-` for stdin)

Optional scientific configuration:
  -u, --unmapped-policy <POL>    reject | keep | drop (default: reject)

Execution and I/O options:
  -i, --input <FILE>             Input genomics file (default: stdin, or `-`)
  -o, --output <FILE>            Output file path (default: stdout, or `-`)
  --decompress <CODEC>           Optional opt-in gzip/BGZF decompression of gzip-magic inputs (supported: gzip)
  --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success (ADR-0008)
  --max-line-bytes <BYTES>       Execution limit per line (default: 1048576)
  --max-records <COUNT>          Execution limit on alias rows / data records (default: 50000000)
  --max-input-bytes <BYTES>      Execution limit on input bytes per port (default: 268435456)
  --max-output-bytes <BYTES>     Execution limit on output / decompressed bytes (default: 1073741824)
  -h, --help                     Show this help message
";

fn cmd_chrom_rename(args: &[String]) -> Result<ExitCode, CliError> {
    let tool = find_tool("moonwater.chrom-rename")?;
    let mut format: Option<moonwater_chrom_rename::Format> = None;
    let mut unmapped_policy = moonwater_chrom_rename::UnmappedPolicy::default();
    let mut input_path: Option<String> = None;
    let mut aliases_path: Option<String> = None;
    let mut decompress: Option<DecompressCodec> = None;
    let mut output_path: Option<String> = None;
    let mut receipt_path: Option<String> = None;
    let mut limits = ExecLimits::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{CHROM_RENAME_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "-f" | "--format" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--format requires `bed`, `vcf`, `gff`, or `chrom_sizes`")
                        .with_tool(tool.id)
                })?;
                format = Some(
                    moonwater_chrom_rename::Format::parse(raw)
                        .map_err(|e| CliError::config(e.to_string()).with_tool(tool.id))?,
                );
            }
            "-a" | "--aliases" => {
                i += 1;
                let path = args.get(i).ok_or_else(|| {
                    CliError::usage("--aliases requires a file path or `-`").with_tool(tool.id)
                })?;
                if aliases_path.replace(path.clone()).is_some() {
                    return Err(CliError::usage("duplicate `--aliases` option").with_tool(tool.id));
                }
            }
            "-u" | "--unmapped-policy" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--unmapped-policy requires `reject`, `keep`, or `drop`")
                        .with_tool(tool.id)
                })?;
                unmapped_policy = moonwater_chrom_rename::UnmappedPolicy::parse(raw)
                    .map_err(|e| CliError::config(e.to_string()).with_tool(tool.id))?;
            }
            "-i" | "--input" => {
                i += 1;
                let path = args.get(i).ok_or_else(|| {
                    CliError::usage("--input requires a file path or `-`").with_tool(tool.id)
                })?;
                if input_path.replace(path.clone()).is_some() {
                    return Err(CliError::usage("duplicate `--input` option").with_tool(tool.id));
                }
            }
            "--decompress" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--decompress requires a codec (gzip)").with_tool(tool.id)
                })?;
                decompress = Some(parse_decompress_codec(raw).map_err(|e| e.with_tool(tool.id))?);
            }
            "-o" | "--output" => {
                i += 1;
                output_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--output requires a path"))?
                        .clone(),
                );
            }
            "--receipt" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--receipt requires a path"))?;
                if path.is_empty() {
                    return Err(CliError::usage("--receipt path must be non-empty"));
                }
                receipt_path = Some(path.clone());
            }
            "--max-line-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-line-bytes requires an integer"))?;
                limits.max_line_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-line-bytes `{raw}`")))?;
            }
            "--max-records" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-records requires an integer"))?;
                limits.max_records = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-records `{raw}`")))?;
            }
            "--max-input-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-input-bytes requires an integer"))?;
                limits.max_input_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-input-bytes `{raw}`")))?;
            }
            "--max-output-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-output-bytes requires an integer"))?;
                limits.max_output_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-output-bytes `{raw}`")))?;
            }
            other => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `chrom-rename`"
                ))
                .with_tool(tool.id));
            }
        }
        i += 1;
    }

    let format = format.ok_or_else(|| {
        CliError::config("missing required `--format <bed|vcf|gff|chrom_sizes>` for `chrom-rename`")
            .with_tool(tool.id)
    })?;
    let aliases_path = aliases_path.ok_or_else(|| {
        CliError::usage("missing required `--aliases <PATH>` for `chrom-rename`")
            .with_tool(tool.id)
            .with_port("aliases")
    })?;
    let input_path = input_path.unwrap_or_else(|| "-".to_string());
    if input_path == "-" && aliases_path == "-" {
        return Err(CliError::usage(
            "at most one of `--input` or `--aliases` may read from stdin (`-`)",
        )
        .with_tool(tool.id));
    }

    let config_json = format!(
        r#"{{"format":"{}","unmappedPolicy":"{}"}}"#,
        format.as_str(),
        unmapped_policy.as_str()
    );
    let config_bytes = config_json.as_bytes();
    validate_tool_config(tool, config_bytes)?;

    let mut input_ports = BTreeMap::new();
    input_ports.insert("input".to_string(), input_path);
    input_ports.insert("aliases".to_string(), aliases_path);

    let want_receipt = receipt_path.is_some();
    let mut readers: BTreeMap<String, Box<dyn io::BufRead + Send>> = BTreeMap::new();
    let mut handles = BTreeMap::new();
    let mut precomputed_digests: BTreeMap<String, StreamDigest> = BTreeMap::new();

    for (port_name, path) in &input_ports {
        let opened = open_port_reader_with_optional_gzip(
            tool.id,
            port_name,
            path,
            decompress,
            &limits,
            want_receipt,
        )?;
        readers.insert(port_name.clone(), opened.reader);
        if let Some(h) = opened.handle {
            handles.insert(port_name.clone(), h);
        }
        if let Some(d) = opened.pre_digest {
            precomputed_digests.insert(port_name.clone(), d);
        }
    }

    if let Some(rpath) = receipt_path.as_deref() {
        let raw_writer: Box<dyn Write + Send> = match output_path.as_deref() {
            None | Some("-") => Box::new(io::stdout()),
            Some(path) => {
                let file = File::create(path).map_err(|e| {
                    CliError::io(format!("failed to create output `{path}`: {e}"))
                        .with_tool(tool.id)
                })?;
                Box::new(file)
            }
        };
        let mut hashing_writer = BufferedHashingWriter::new(raw_writer);
        run_tool_multi(
            tool,
            config_bytes,
            &mut readers,
            &mut hashing_writer,
            &limits,
        )?;
        hashing_writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
        drop(readers);

        let mut input_digests = precomputed_digests;
        for (port_name, handle) in handles {
            let (sha256, bytes) = handle.snapshot();
            input_digests.insert(port_name, StreamDigest::new(sha256, bytes));
        }
        let (out_sha256, out_bytes) = hashing_writer
            .finish()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
        let config_val =
            parse_canonical_config(config_bytes).map_err(|e| e.with_tool_if_none(tool.id))?;
        let receipt = Receipt::for_tool(
            tool.id,
            tool.version,
            config_val,
            decompress.map(DecompressCodec::as_str),
            input_digests,
            StreamDigest::new(out_sha256, out_bytes),
        );
        write_receipt_file(rpath, &receipt).map_err(|e| e.with_tool_if_none(tool.id))?;
    } else {
        let mut writer: Box<dyn Write + Send> = match output_path.as_deref() {
            None | Some("-") => Box::new(BufWriter::with_capacity(
                DEFAULT_IO_BUFFER_BYTES,
                io::stdout(),
            )),
            Some(path) => {
                let file = File::create(path).map_err(|e| {
                    CliError::io(format!("failed to create output `{path}`: {e}"))
                        .with_tool(tool.id)
                })?;
                Box::new(BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
            }
        };
        run_tool_multi(tool, config_bytes, &mut readers, writer.as_mut(), &limits)?;
        writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
    }

    Ok(ExitCode::from(EXIT_OK))
}

const MLP_INFER_USAGE: &str = "\
Usage: moonwater mlp-infer --model <SAFETENSORS> --config <JSON|@FILE> [OPTIONS]

Deterministic, zero-dependency frozen-model MLP/dense neural network inference
runner (`moonwater.mlp-infer` v1.0.0; scientificValidation: not-provided).

Required options:
  -m, --model <FILE>             Frozen HuggingFace safetensors model (F32/F64, or `-` for stdin)
  -c, --config <JSON|@FILE>      Scientific configuration JSON string or @path/to/config.json

I/O, provenance, and execution limits:
  -f, --features <FILE>          Input features file (TSV or BED4+, default: stdin or `-`)
  -o, --output <FILE>            Output canonical JSON file (default: stdout or `-`)
  --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success (ADR-0008)
  --threads <N|auto>             Worker threads >= 1 or `auto` (default: auto on native; 1 on wasm32)
  --max-line-bytes <BYTES>       Maximum bytes per feature line (default: 1048576)
  --max-records <COUNT>          Maximum sample/BED records (default: 50000000)
  --max-input-bytes <BYTES>      Maximum input bytes per port (default: 268435456)
  --max-output-bytes <BYTES>     Maximum output JSON size (default: 1073741824)
  -h, --help                     Show this help message

Exit codes: 0=ok, 1=io_error, 2=input_error, 3=config_or_usage_error, 4=limit_exceeded.
";

fn cmd_mlp_infer(args: &[String]) -> Result<ExitCode, CliError> {
    let tool = find_tool("moonwater.mlp-infer")?;
    let mut model_path: Option<String> = None;
    let mut features_path: Option<String> = None;
    let mut config_arg: Option<String> = None;
    let mut output_path: Option<String> = None;
    let mut receipt_path: Option<String> = None;
    let mut limits = ExecLimits::default();
    let mut threads_spec = ThreadsSpec::Auto;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{MLP_INFER_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "-m" | "--model" => {
                i += 1;
                let path = args.get(i).ok_or_else(|| {
                    CliError::usage("--model requires a file path or `-`").with_tool(tool.id)
                })?;
                if model_path.replace(path.clone()).is_some() {
                    return Err(CliError::usage("duplicate `--model` option").with_tool(tool.id));
                }
            }
            "-f" | "--features" => {
                i += 1;
                let path = args.get(i).ok_or_else(|| {
                    CliError::usage("--features requires a file path or `-`").with_tool(tool.id)
                })?;
                if features_path.replace(path.clone()).is_some() {
                    return Err(CliError::usage("duplicate `--features` option").with_tool(tool.id));
                }
            }
            "-c" | "--config" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--config requires JSON or @FILE").with_tool(tool.id)
                })?;
                if config_arg.replace(raw.clone()).is_some() {
                    return Err(CliError::usage("duplicate `--config` option").with_tool(tool.id));
                }
            }
            "-o" | "--output" => {
                i += 1;
                output_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--output requires a path"))?
                        .clone(),
                );
            }
            "--receipt" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--receipt requires a path"))?;
                if path.is_empty() {
                    return Err(CliError::usage("--receipt path must be non-empty"));
                }
                receipt_path = Some(path.clone());
            }
            "--threads" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--threads requires a positive integer or `auto`")
                })?;
                threads_spec = parse_threads_spec(raw).map_err(CliError::config)?;
            }
            "--max-line-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-line-bytes requires an integer"))?;
                limits.max_line_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-line-bytes `{raw}`")))?;
            }
            "--max-records" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-records requires an integer"))?;
                limits.max_records = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-records `{raw}`")))?;
            }
            "--max-input-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-input-bytes requires an integer"))?;
                limits.max_input_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-input-bytes `{raw}`")))?;
            }
            "--max-output-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-output-bytes requires an integer"))?;
                limits.max_output_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-output-bytes `{raw}`")))?;
            }
            other => {
                return Err(
                    CliError::usage(format!("unknown option `{other}` for `mlp-infer`"))
                        .with_tool(tool.id),
                );
            }
        }
        i += 1;
    }

    let model_path = model_path.ok_or_else(|| {
        CliError::usage("missing required `--model <SAFETENSORS>` for `mlp-infer`")
            .with_tool(tool.id)
            .with_port("model")
    })?;
    let config_raw = config_arg.ok_or_else(|| {
        CliError::config("missing required `--config <JSON|@FILE>` for `mlp-infer`")
            .with_tool(tool.id)
    })?;
    let config_bytes = if let Some(path) = config_raw.strip_prefix('@') {
        std::fs::read(path).map_err(|e| {
            CliError::io(format!("failed to read config `{path}`: {e}")).with_tool(tool.id)
        })?
    } else {
        config_raw.into_bytes()
    };
    validate_tool_config(tool, &config_bytes)?;

    let features_path = features_path.unwrap_or_else(|| "-".to_string());
    if model_path == "-" && features_path == "-" {
        return Err(CliError::usage(
            "at most one of `--model` or `--features` may read from stdin (`-`)",
        )
        .with_tool(tool.id));
    }

    limits.threads = resolve_threads(threads_spec, &[model_path.as_str(), features_path.as_str()]);

    let mut input_ports = BTreeMap::new();
    input_ports.insert("model".to_string(), model_path);
    input_ports.insert("features".to_string(), features_path);

    let want_receipt = receipt_path.is_some();
    let mut readers: BTreeMap<String, Box<dyn io::BufRead + Send>> = BTreeMap::new();
    let mut handles = BTreeMap::new();
    let mut precomputed_digests: BTreeMap<String, StreamDigest> = BTreeMap::new();

    for (port_name, path) in &input_ports {
        let opened = open_port_reader_with_optional_gzip(
            tool.id,
            port_name,
            path,
            None,
            &limits,
            want_receipt,
        )?;
        readers.insert(port_name.clone(), opened.reader);
        if let Some(h) = opened.handle {
            handles.insert(port_name.clone(), h);
        }
        if let Some(d) = opened.pre_digest {
            precomputed_digests.insert(port_name.clone(), d);
        }
    }

    if let Some(rpath) = receipt_path.as_deref() {
        let raw_writer: Box<dyn Write + Send> = match output_path.as_deref() {
            None | Some("-") => Box::new(io::stdout()),
            Some(path) => {
                let file = File::create(path).map_err(|e| {
                    CliError::io(format!("failed to create output `{path}`: {e}"))
                        .with_tool(tool.id)
                })?;
                Box::new(file)
            }
        };
        let mut hashing_writer = BufferedHashingWriter::new(raw_writer);
        run_tool_multi(
            tool,
            &config_bytes,
            &mut readers,
            &mut hashing_writer,
            &limits,
        )?;
        hashing_writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
        drop(readers);

        let mut input_digests = precomputed_digests;
        for (port_name, handle) in handles {
            let (sha256, bytes) = handle.snapshot();
            input_digests.insert(port_name, StreamDigest::new(sha256, bytes));
        }
        let (out_sha256, out_bytes) = hashing_writer
            .finish()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
        let config_val =
            parse_canonical_config(&config_bytes).map_err(|e| e.with_tool_if_none(tool.id))?;
        let receipt = Receipt::for_tool(
            tool.id,
            tool.version,
            config_val,
            None,
            input_digests,
            StreamDigest::new(out_sha256, out_bytes),
        );
        write_receipt_file(rpath, &receipt).map_err(|e| e.with_tool_if_none(tool.id))?;
    } else {
        let mut writer: Box<dyn Write + Send> = match output_path.as_deref() {
            None | Some("-") => Box::new(BufWriter::with_capacity(
                DEFAULT_IO_BUFFER_BYTES,
                io::stdout(),
            )),
            Some(path) => {
                let file = File::create(path).map_err(|e| {
                    CliError::io(format!("failed to create output `{path}`: {e}"))
                        .with_tool(tool.id)
                })?;
                Box::new(BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
            }
        };
        run_tool_multi(tool, &config_bytes, &mut readers, writer.as_mut(), &limits)?;
        writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")).with_tool(tool.id))?;
    }

    Ok(ExitCode::from(EXIT_OK))
}

const BED_WINDOWS_USAGE: &str = "\
Usage: moonwater bed-windows --window-size <N> [OPTIONS] [FILE]

Partition a plain-text .chrom.sizes or .fa.fai genome table into exact 0-based
half-open BED3 (or BED4 with --emit-name) windows (`moonwater.bed-windows` v1.0.0).

Required scientific configuration:
  -w, --window-size <N>          Window size in base pairs (>= 1)

Optional scientific configuration:
  -s, --step-size <N>            Step size in base pairs (>= 1; default: windowSize)
  --min-window-size <N>          Minimum emitted window size (1..=windowSize; default: 1)
  --emit-name                    Emit BED4 with 1-based per-contig {chrom}_{idx} names

Execution and I/O options:
  -i, --input <FILE>             Input genome file (default: stdin, or `-`; may also pass positional FILE)
  -o, --output <FILE>            Output BED file (default: stdout, or `-`)
  --decompress <CODEC>           Explicit opt-in input decompression (supported: gzip)
  --receipt <FILE>               Write a self-certifying SHA-256 provenance receipt JSON on success
  --max-input-bytes <BYTES>      Maximum genome input bytes (default: 268435456)
  --max-output-bytes <BYTES>     Maximum BED/decompressed output bytes (default: 1073741824)
  --max-line-bytes <BYTES>       Maximum bytes per genome line (default: 1048576)
  --max-records <COUNT>          Maximum genome contigs (default: 50000000)
  -h, --help                     Show this help message
";

fn cmd_bed_windows(args: &[String]) -> Result<ExitCode, CliError> {
    let tool = find_tool("moonwater.bed-windows@1.0.0")?;
    let mut window_size: Option<u64> = None;
    let mut step_size: Option<u64> = None;
    let mut min_window_size: Option<u64> = None;
    let mut emit_name = false;
    let mut input_path: Option<String> = None;
    let mut output_path: Option<String> = None;
    let mut receipt_path: Option<String> = None;
    let mut decompress: Option<DecompressCodec> = None;
    let mut limits = ExecLimits::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{BED_WINDOWS_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "-w" | "--window-size" => {
                if window_size.is_some() {
                    return Err(
                        CliError::usage("duplicate `-w`/`--window-size` option").with_tool(tool.id)
                    );
                }
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--window-size requires a positive integer >= 1")
                        .with_tool(tool.id)
                })?;
                window_size = Some(raw.parse::<u64>().map_err(|_| {
                    CliError::config(format!("invalid --window-size `{raw}`")).with_tool(tool.id)
                })?);
            }
            "-s" | "--step-size" => {
                if step_size.is_some() {
                    return Err(
                        CliError::usage("duplicate `-s`/`--step-size` option").with_tool(tool.id)
                    );
                }
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--step-size requires a positive integer >= 1")
                        .with_tool(tool.id)
                })?;
                step_size = Some(raw.parse::<u64>().map_err(|_| {
                    CliError::config(format!("invalid --step-size `{raw}`")).with_tool(tool.id)
                })?);
            }
            "--min-window-size" => {
                if min_window_size.is_some() {
                    return Err(
                        CliError::usage("duplicate `--min-window-size` option").with_tool(tool.id)
                    );
                }
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--min-window-size requires a positive integer >= 1")
                        .with_tool(tool.id)
                })?;
                min_window_size = Some(raw.parse::<u64>().map_err(|_| {
                    CliError::config(format!("invalid --min-window-size `{raw}`"))
                        .with_tool(tool.id)
                })?);
            }
            "--emit-name" => {
                emit_name = true;
            }
            "--input" | "-i" => {
                if input_path.is_some() {
                    return Err(CliError::usage("at most one input file may be provided")
                        .with_tool(tool.id));
                }
                i += 1;
                input_path = Some(
                    args.get(i)
                        .ok_or_else(|| {
                            CliError::usage("--input requires a path").with_tool(tool.id)
                        })?
                        .clone(),
                );
            }
            "--output" | "-o" => {
                i += 1;
                output_path = Some(
                    args.get(i)
                        .ok_or_else(|| {
                            CliError::usage("--output requires a path").with_tool(tool.id)
                        })?
                        .clone(),
                );
            }
            "--receipt" => {
                i += 1;
                let path = args.get(i).ok_or_else(|| {
                    CliError::usage("--receipt requires a path").with_tool(tool.id)
                })?;
                if path.is_empty() {
                    return Err(
                        CliError::usage("--receipt path must be non-empty").with_tool(tool.id)
                    );
                }
                receipt_path = Some(path.clone());
            }
            "--decompress" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--decompress requires a codec (gzip)").with_tool(tool.id)
                })?;
                decompress =
                    Some(parse_decompress_codec(raw).map_err(|e| e.with_tool_if_none(tool.id))?);
            }
            "--max-input-bytes" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--max-input-bytes requires an integer").with_tool(tool.id)
                })?;
                limits.max_input_bytes = raw.parse::<usize>().map_err(|_| {
                    CliError::config(format!("invalid --max-input-bytes `{raw}`"))
                        .with_tool(tool.id)
                })?;
            }
            "--max-output-bytes" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--max-output-bytes requires an integer").with_tool(tool.id)
                })?;
                limits.max_output_bytes = raw.parse::<usize>().map_err(|_| {
                    CliError::config(format!("invalid --max-output-bytes `{raw}`"))
                        .with_tool(tool.id)
                })?;
            }
            "--max-line-bytes" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--max-line-bytes requires an integer").with_tool(tool.id)
                })?;
                limits.max_line_bytes = raw.parse::<usize>().map_err(|_| {
                    CliError::config(format!("invalid --max-line-bytes `{raw}`")).with_tool(tool.id)
                })?;
            }
            "--max-records" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--max-records requires an integer").with_tool(tool.id)
                })?;
                limits.max_records = raw.parse::<usize>().map_err(|_| {
                    CliError::config(format!("invalid --max-records `{raw}`")).with_tool(tool.id)
                })?;
            }
            "-" => {
                if input_path.is_some() {
                    return Err(CliError::usage("at most one input file may be provided")
                        .with_tool(tool.id));
                }
                input_path = Some("-".to_string());
            }
            other if other.starts_with('-') => {
                return Err(
                    CliError::usage(format!("unknown option `{other}` for `bed-windows`"))
                        .with_tool(tool.id),
                );
            }
            file => {
                if input_path.is_some() {
                    return Err(CliError::usage("at most one input file may be provided")
                        .with_tool(tool.id));
                }
                input_path = Some(file.to_string());
            }
        }
        i += 1;
    }

    let window_size = window_size.ok_or_else(|| {
        CliError::config("missing required option `--window-size <N>`").with_tool(tool.id)
    })?;
    let step_size = step_size.unwrap_or(window_size);
    let min_window_size = min_window_size.unwrap_or(1);

    let config_bytes = format!(
        "{{\"emitName\":{emit_name},\"minWindowSize\":{min_window_size},\"stepSize\":{step_size},\"windowSize\":{window_size}}}"
    )
    .into_bytes();

    validate_tool_config(tool, &config_bytes)?;

    if let Some(rpath) = receipt_path.as_deref() {
        let (input_digest, output_digest) = with_io_hashing(
            input_path.as_deref(),
            output_path.as_deref(),
            decompress,
            &limits,
            |reader, writer| run_tool(tool, &config_bytes, reader, writer, &limits),
        )
        .map_err(|e| e.with_tool_if_none(tool.id))?;
        let mut inputs = BTreeMap::new();
        inputs.insert("genome".to_string(), input_digest);
        let config_val =
            parse_canonical_config(&config_bytes).map_err(|e| e.with_tool_if_none(tool.id))?;
        let receipt = Receipt::for_tool(
            tool.id,
            tool.version,
            config_val,
            decompress.map(DecompressCodec::as_str),
            inputs,
            output_digest,
        );
        write_receipt_file(rpath, &receipt).map_err(|e| e.with_tool_if_none(tool.id))?;
    } else {
        with_io(
            input_path.as_deref(),
            output_path.as_deref(),
            decompress,
            &limits,
            |reader, writer| run_tool(tool, &config_bytes, reader, writer, &limits),
        )
        .map_err(|e| e.with_tool_if_none(tool.id))?;
    }
    Ok(ExitCode::from(EXIT_OK))
}

fn cmd_check_recipe(args: &[String]) -> Result<ExitCode, CliError> {
    let mut path: Option<&str> = None;
    let mut as_json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => as_json = true,
            other if other.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `check-recipe`"
                )));
            }
            p => {
                if path.is_some() {
                    return Err(CliError::usage(
                        "`check-recipe` takes exactly one recipe path",
                    ));
                }
                path = Some(p);
            }
        }
    }
    let path = path.ok_or_else(|| CliError::usage("`check-recipe` requires `<recipe.json>`"))?;
    let text = std::fs::read_to_string(path)
        .map_err(|e| CliError::io(format!("failed to read recipe `{path}`: {e}")))?;
    let validated = check_recipe(&text)?;
    if as_json {
        println!("{}", validated_recipe_json(&validated));
    } else {
        println!(
            "OK {}@{} ({} steps, composition=compatible, scientificValidation={})",
            validated.id,
            validated.version,
            validated.ordered_steps.len(),
            validated.scientific_validation
        );
    }
    Ok(ExitCode::from(EXIT_OK))
}

struct SharedHashingWriterHandle {
    state: std::sync::Arc<std::sync::Mutex<(Sha256, u64)>>,
}

impl SharedHashingWriterHandle {
    fn snapshot(&self) -> StreamDigest {
        let guard = self.state.lock().expect("hasher mutex poisoned");
        let sha256 = hex_digest(guard.0.clone().finalize());
        StreamDigest::new(sha256, guard.1)
    }
}

struct SharedHashingWriter<W: Write> {
    inner: BufWriter<W>,
    state: std::sync::Arc<std::sync::Mutex<(Sha256, u64)>>,
}

impl<W: Write> SharedHashingWriter<W> {
    fn new(inner: W) -> (Self, SharedHashingWriterHandle) {
        let state = std::sync::Arc::new(std::sync::Mutex::new((Sha256::new(), 0u64)));
        let handle = SharedHashingWriterHandle {
            state: std::sync::Arc::clone(&state),
        };
        (
            Self {
                inner: BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, inner),
                state,
            },
            handle,
        )
    }
}

impl<W: Write> Write for SharedHashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        if n > 0 {
            let mut guard = self.state.lock().expect("hasher mutex poisoned");
            guard.0.update(&buf[..n]);
            guard.1 = guard.1.saturating_add(n as u64);
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn cmd_run_recipe(args: &[String]) -> Result<ExitCode, CliError> {
    let mut path: Option<String> = None;
    let mut input_path: Option<String> = None;
    let mut input_ports_multi: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut used_input_list = false;
    let mut output_path: Option<String> = None;
    let mut output_ports: BTreeMap<String, String> = BTreeMap::new();
    let mut receipt_path: Option<String> = None;
    let mut decompress: Option<DecompressCodec> = None;
    let mut decompress_ports: BTreeMap<String, DecompressCodec> = BTreeMap::new();
    let mut limits = ExecLimits::default();
    let mut threads_spec = ThreadsSpec::Auto;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--input" | "-i" => {
                i += 1;
                input_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--input requires a path"))?
                        .clone(),
                );
            }
            "--input-port" => {
                i += 1;
                let spec = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--input-port requires `<port>=<PATH>`"))?;
                let (port_name, port_path) = spec.split_once('=').ok_or_else(|| {
                    CliError::usage(format!(
                        "invalid --input-port `{spec}` (expected `<port>=<PATH>`)"
                    ))
                })?;
                if port_name.is_empty() || port_path.is_empty() {
                    return Err(CliError::usage(format!(
                        "invalid --input-port `{spec}` (port name and path must be non-empty)"
                    )));
                }
                input_ports_multi
                    .entry(port_name.to_string())
                    .or_default()
                    .push(port_path.to_string());
            }
            "--input-list" => {
                i += 1;
                let spec = args.get(i).ok_or_else(|| {
                    CliError::usage("--input-list requires `<port>=<MANIFEST_PATH>`")
                })?;
                let (port_name, list_path) = spec.split_once('=').ok_or_else(|| {
                    CliError::usage(format!(
                        "invalid --input-list `{spec}` (expected `<port>=<MANIFEST_PATH>`)"
                    ))
                })?;
                if port_name.is_empty() || list_path.is_empty() {
                    return Err(CliError::usage(format!(
                        "invalid --input-list `{spec}` (port name and manifest path must be non-empty)"
                    )));
                }
                used_input_list = true;
                let paths = read_input_list_file(list_path)?;
                input_ports_multi
                    .entry(port_name.to_string())
                    .or_default()
                    .extend(paths);
            }
            "--output" | "-o" => {
                i += 1;
                output_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--output requires a path"))?
                        .clone(),
                );
            }
            "--output-port" => {
                i += 1;
                let spec = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--output-port requires `<port>=<PATH>`"))?;
                let (port_name, port_path) = spec.split_once('=').ok_or_else(|| {
                    CliError::usage(format!(
                        "invalid --output-port `{spec}` (expected `<port>=<PATH>`)"
                    ))
                })?;
                if port_name.is_empty() || port_path.is_empty() {
                    return Err(CliError::usage(format!(
                        "invalid --output-port `{spec}` (port name and path must be non-empty)"
                    )));
                }
                if output_ports
                    .insert(port_name.to_string(), port_path.to_string())
                    .is_some()
                {
                    return Err(
                        CliError::usage(format!("duplicate --output-port `{port_name}`"))
                            .with_port(port_name),
                    );
                }
            }
            "--receipt" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--receipt requires a path"))?;
                if p.is_empty() {
                    return Err(CliError::usage("--receipt path must be non-empty"));
                }
                receipt_path = Some(p.clone());
            }
            "--decompress" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--decompress requires a codec (gzip)"))?;
                decompress = Some(parse_decompress_codec(raw)?);
            }
            "--decompress-port" => {
                i += 1;
                let spec = args.get(i).ok_or_else(|| {
                    CliError::usage("--decompress-port requires `<port>=<CODEC>` (e.g. `r1=gzip`)")
                })?;
                parse_decompress_port_arg(spec, &mut decompress_ports)?;
            }
            "--max-record-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-record-bytes requires an integer"))?;
                limits.max_record_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-record-bytes `{raw}`")))?;
            }
            "--max-line-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-line-bytes requires an integer"))?;
                limits.max_line_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-line-bytes `{raw}`")))?;
            }
            "--max-records" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-records requires an integer"))?;
                limits.max_records = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-records `{raw}`")))?;
            }
            "--max-distinct-kmers" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-distinct-kmers requires an integer"))?;
                limits.max_distinct_kmers = raw.parse::<usize>().map_err(|_| {
                    CliError::config(format!("invalid --max-distinct-kmers `{raw}`"))
                })?;
            }
            "--max-input-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-input-bytes requires an integer"))?;
                limits.max_input_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-input-bytes `{raw}`")))?;
            }
            "--max-output-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-output-bytes requires an integer"))?;
                limits.max_output_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-output-bytes `{raw}`")))?;
            }
            "--max-decompressed-bytes" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--max-decompressed-bytes requires an integer")
                })?;
                limits.max_decompressed_bytes = raw.parse::<u64>().map_err(|_| {
                    CliError::config(format!("invalid --max-decompressed-bytes `{raw}`"))
                })?;
            }
            "--threads" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--threads requires a positive integer >= 1 or `auto`")
                })?;
                threads_spec = parse_threads_spec(raw).map_err(CliError::config)?;
            }
            other if other.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `run-recipe`"
                )));
            }
            p => {
                if path.is_some() {
                    return Err(CliError::usage(
                        "`run-recipe` takes exactly one recipe path",
                    ));
                }
                path = Some(p.to_string());
            }
        }
        i += 1;
    }

    if decompress.is_some() && !decompress_ports.is_empty() {
        return Err(CliError::usage(
            "cannot combine `--decompress` and `--decompress-port`",
        ));
    }

    let path = path.ok_or_else(|| CliError::usage("`run-recipe` requires `<recipe.json>`"))?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| CliError::io(format!("failed to read recipe `{path}`: {e}")))?;
    let validated = check_recipe(&text)?;

    if validated.has_explicit_outputs() {
        if output_path.is_some() {
            return Err(CliError::usage(format!(
                "recipe {}@{} declares named `outputs`; use repeatable `--output-port <name>=<PATH>` instead of `--output`",
                validated.id, validated.version
            )));
        }
        if input_path.is_some() {
            return Err(CliError::usage(format!(
                "recipe {}@{} declares named `inputs`; use `--input-port <name>=<PATH>` instead of `--input`",
                validated.id, validated.version
            )));
        }
        if decompress.is_some() {
            return Err(CliError::config(format!(
                "--decompress is not supported for multi-input recipe {}@{} (use repeatable `--decompress-port <port>=gzip`)",
                validated.id, validated.version
            )));
        }
        for provided in input_ports_multi.keys() {
            if !validated.input_specs.contains_key(provided) {
                return Err(CliError::usage(format!(
                    "unknown input port `{provided}` for recipe {}@{}",
                    validated.id, validated.version
                ))
                .with_port(provided));
            }
        }
        for port_name in decompress_ports.keys() {
            match validated.input_specs.get(port_name) {
                None => {
                    return Err(CliError::usage(format!(
                        "unknown `--decompress-port` port `{port_name}` for recipe {}@{}",
                        validated.id, validated.version
                    ))
                    .with_port(port_name));
                }
                Some(spec) if spec.variadic => {
                    return Err(CliError::config(format!(
                        "cannot combine `--decompress-port` with variadic port `{port_name}` on recipe {}@{}",
                        validated.id, validated.version
                    ))
                    .with_port(port_name));
                }
                Some(_) => {}
            }
        }
        for (port_name, spec) in &validated.input_specs {
            let Some(paths) = input_ports_multi.get(port_name) else {
                return Err(CliError::usage(format!(
                    "missing required `--input-port {port_name}=<PATH>` for recipe {}@{}",
                    validated.id, validated.version
                ))
                .with_port(port_name));
            };
            if spec.variadic {
                if (paths.len() as u64) < spec.min_items {
                    return Err(CliError::usage(format!(
                        "variadic port `{port_name}` requires at least {} item(s) for recipe {}@{}",
                        spec.min_items, validated.id, validated.version
                    ))
                    .with_port(port_name));
                }
            } else if paths.len() > 1 {
                return Err(CliError::usage(format!(
                    "duplicate `--input-port {port_name}` (port is not variadic)"
                ))
                .with_port(port_name));
            }
        }
        for provided in output_ports.keys() {
            if !validated.outputs.iter().any(|b| b.name == *provided) {
                return Err(CliError::usage(format!(
                    "unknown output port `{provided}` for recipe {}@{}",
                    validated.id, validated.version
                ))
                .with_port(provided));
            }
        }
        for binding in &validated.outputs {
            if !output_ports.contains_key(&binding.name) {
                return Err(CliError::usage(format!(
                    "missing required `--output-port {}=<PATH>` for recipe {}@{}",
                    binding.name, validated.id, validated.version
                ))
                .with_port(&binding.name));
            }
        }
        let stdin_count = input_ports_multi
            .values()
            .flat_map(|v| v.iter())
            .filter(|p| p.as_str() == "-")
            .count();
        if stdin_count > 1 {
            return Err(CliError::usage(
                "at most one `--input-port` item may read from stdin (`-`)",
            ));
        }
        let stdout_count = output_ports.values().filter(|p| p.as_str() == "-").count();
        if stdout_count > 1 {
            return Err(CliError::usage(
                "at most one `--output-port` may write to stdout (`-`)",
            ));
        }

        let all_in_paths: Vec<&str> = input_ports_multi
            .values()
            .flat_map(|v| v.iter().map(String::as_str))
            .collect();
        limits.threads = resolve_threads(threads_spec, &all_in_paths);

        let track_receipt = receipt_path.is_some();
        let mut streams = RecipeInputStreams::default();
        let mut single_handles = BTreeMap::new();
        let mut single_pre_digests = BTreeMap::new();
        let mut variadic_handles: BTreeMap<String, Vec<moonwater_cli::sha256::SharedHashHandle>> =
            BTreeMap::new();

        for (port_name, spec) in &validated.input_specs {
            let paths = &input_ports_multi[port_name];
            if spec.variadic {
                let mut readers: Vec<Box<dyn io::BufRead + Send>> = Vec::with_capacity(paths.len());
                let mut item_handles = Vec::with_capacity(paths.len());
                for p in paths {
                    let raw: Box<dyn io::Read + Send> = if p == "-" {
                        Box::new(io::stdin())
                    } else {
                        Box::new(File::open(p).map_err(|e| {
                            CliError::io(format!(
                                "failed to open `{p}` for port `{port_name}`: {e}"
                            ))
                            .with_port(port_name)
                        })?)
                    };
                    if track_receipt {
                        let (hr, h) = SharedHashingBufReader::new(BufReader::with_capacity(
                            DEFAULT_IO_BUFFER_BYTES,
                            raw,
                        ));
                        readers.push(Box::new(hr));
                        item_handles.push(h);
                    } else {
                        readers.push(Box::new(BufReader::with_capacity(
                            DEFAULT_IO_BUFFER_BYTES,
                            raw,
                        )));
                    }
                }
                streams.variadic.insert(port_name.clone(), readers);
                if track_receipt {
                    variadic_handles.insert(port_name.clone(), item_handles);
                }
            } else {
                let p = &paths[0];
                let port_codec = decompress_ports.get(port_name).copied();
                let opened = open_port_reader_strict_gzip(
                    "",
                    port_name,
                    p,
                    port_codec,
                    &limits,
                    track_receipt,
                )?;
                streams.single.insert(port_name.clone(), opened.reader);
                if let Some(h) = opened.handle {
                    single_handles.insert(port_name.clone(), h);
                }
                if let Some(d) = opened.pre_digest {
                    single_pre_digests.insert(port_name.clone(), d);
                }
            }
        }

        let mut writers: BTreeMap<String, Box<dyn Write + Send>> = BTreeMap::new();
        let mut out_handles: BTreeMap<String, SharedHashingWriterHandle> = BTreeMap::new();
        for (port_name, opath) in &output_ports {
            let raw_writer: Box<dyn Write + Send> = if opath == "-" {
                Box::new(io::stdout())
            } else {
                let file = File::create(opath).map_err(|e| {
                    CliError::io(format!(
                        "failed to create output `{opath}` for port `{port_name}`: {e}"
                    ))
                    .with_port(port_name)
                })?;
                Box::new(file)
            };
            if track_receipt {
                let (hw, h) = SharedHashingWriter::new(raw_writer);
                writers.insert(port_name.clone(), Box::new(hw));
                out_handles.insert(port_name.clone(), h);
            } else {
                writers.insert(
                    port_name.clone(),
                    Box::new(BufWriter::with_capacity(
                        DEFAULT_IO_BUFFER_BYTES,
                        raw_writer,
                    )),
                );
            }
        }

        run_recipe_named_outputs(&validated, &mut streams, &mut writers, &limits)?;
        drop(streams);
        drop(writers);

        if let Some(rpath) = receipt_path.as_deref() {
            let recipe_sha256 = canonical_recipe_sha256(&text)?;
            let mut input_digests = single_pre_digests;
            for (port_name, handle) in single_handles {
                let (sha256, bytes) = handle.snapshot();
                input_digests.insert(port_name, StreamDigest::new(sha256, bytes));
            }
            for (port_name, item_handles) in variadic_handles {
                let items: Vec<StreamDigest> = item_handles
                    .into_iter()
                    .map(|h| {
                        let (sha256, bytes) = h.snapshot();
                        StreamDigest::new(sha256, bytes)
                    })
                    .collect();
                input_digests.insert(port_name, StreamDigest::from_variadic_items(&items)?);
            }
            let mut output_digests = BTreeMap::new();
            for (port_name, handle) in out_handles {
                output_digests.insert(port_name, handle.snapshot());
            }
            let receipt_decompress = if decompress_ports.is_empty() {
                ReceiptDecompress::None
            } else {
                ReceiptDecompress::Ports(
                    decompress_ports
                        .iter()
                        .map(|(k, v)| (k.clone(), v.as_str().to_string()))
                        .collect(),
                )
            };
            let receipt = Receipt::for_recipe_named_outputs(
                validated.id,
                validated.version,
                recipe_sha256,
                receipt_decompress,
                input_digests,
                output_digests,
            );
            write_receipt_file(rpath, &receipt)?;
        }
        return Ok(ExitCode::from(EXIT_OK));
    }

    if !output_ports.is_empty() {
        return Err(CliError::usage(format!(
            "recipe {}@{} does not declare named `outputs`; use `--output` instead of `--output-port`",
            validated.id, validated.version
        )));
    }
    if used_input_list {
        return Err(CliError::usage(format!(
            "`--input-list` is only supported for variadic recipe inputs, not {}@{}",
            validated.id, validated.version
        )));
    }
    let mut input_ports: BTreeMap<String, String> = BTreeMap::new();
    for (port_name, mut paths) in input_ports_multi {
        if paths.len() > 1 {
            return Err(
                CliError::usage(format!("duplicate --input-port `{port_name}`"))
                    .with_port(&port_name),
            );
        }
        input_ports.insert(port_name, paths.remove(0));
    }

    if validated.has_explicit_inputs() {
        if input_path.is_some() {
            return Err(CliError::usage(format!(
                "recipe {}@{} declares named `inputs`; use `--input-port <name>=<PATH>` instead of `--input`",
                validated.id, validated.version
            )));
        }
        if decompress.is_some() {
            return Err(CliError::config(format!(
                "--decompress is not supported for multi-input recipe {}@{} (use repeatable `--decompress-port <port>=gzip`)",
                validated.id, validated.version
            )));
        }
        for provided in input_ports.keys() {
            if !validated.inputs.iter().any(|b| b.name == *provided) {
                return Err(CliError::usage(format!(
                    "unknown input port `{provided}` for recipe {}@{}",
                    validated.id, validated.version
                ))
                .with_port(provided));
            }
        }
        for port_name in decompress_ports.keys() {
            if !validated.inputs.iter().any(|b| b.name == *port_name) {
                return Err(CliError::usage(format!(
                    "unknown `--decompress-port` port `{port_name}` for recipe {}@{}",
                    validated.id, validated.version
                ))
                .with_port(port_name));
            }
        }
        for binding in &validated.inputs {
            if !input_ports.contains_key(&binding.name) {
                return Err(CliError::usage(format!(
                    "missing required `--input-port {}=<PATH>` for recipe {}@{}",
                    binding.name, validated.id, validated.version
                ))
                .with_port(&binding.name));
            }
        }
        let stdin_count = input_ports.values().filter(|p| p.as_str() == "-").count();
        if stdin_count > 1 {
            return Err(CliError::usage(
                "at most one `--input-port` may read from stdin (`-`)",
            ));
        }

        let port_paths: Vec<&str> = input_ports.values().map(String::as_str).collect();
        limits.threads = resolve_threads(threads_spec, &port_paths);

        if let Some(rpath) = receipt_path.as_deref() {
            let recipe_sha256 = canonical_recipe_sha256(&text)?;
            let mut readers: BTreeMap<String, Box<dyn io::BufRead + Send>> = BTreeMap::new();
            let mut handles = BTreeMap::new();
            let mut pre_digests = BTreeMap::new();
            for (port_name, port_path) in &input_ports {
                let port_codec = decompress_ports.get(port_name).copied();
                let opened = open_port_reader_strict_gzip(
                    "", port_name, port_path, port_codec, &limits, true,
                )?;
                readers.insert(port_name.clone(), opened.reader);
                if let Some(h) = opened.handle {
                    handles.insert(port_name.clone(), h);
                }
                if let Some(d) = opened.pre_digest {
                    pre_digests.insert(port_name.clone(), d);
                }
            }

            let raw_writer: Box<dyn Write + Send> = match output_path.as_deref() {
                None | Some("-") => Box::new(io::stdout()),
                Some(opath) => {
                    let file = File::create(opath).map_err(|e| {
                        CliError::io(format!("failed to create output `{opath}`: {e}"))
                    })?;
                    Box::new(file)
                }
            };
            let mut hashing_writer = BufferedHashingWriter::new(raw_writer);

            run_recipe_multi(&validated, &mut readers, &mut hashing_writer, &limits)?;
            hashing_writer
                .flush()
                .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
            drop(readers);

            let mut input_digests = pre_digests;
            for (port_name, handle) in handles {
                let (sha256, bytes) = handle.snapshot();
                input_digests.insert(port_name, StreamDigest::new(sha256, bytes));
            }
            let (out_sha256, out_bytes) = hashing_writer
                .finish()
                .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
            let receipt_decompress = if decompress_ports.is_empty() {
                ReceiptDecompress::None
            } else {
                ReceiptDecompress::Ports(
                    decompress_ports
                        .iter()
                        .map(|(k, v)| (k.clone(), v.as_str().to_string()))
                        .collect(),
                )
            };
            let receipt = Receipt::for_recipe_multi_with_decompress(
                validated.id,
                validated.version,
                recipe_sha256,
                receipt_decompress,
                input_digests,
                StreamDigest::new(out_sha256, out_bytes),
            );
            write_receipt_file(rpath, &receipt)?;
            return Ok(ExitCode::from(EXIT_OK));
        }

        let mut readers: BTreeMap<String, Box<dyn io::BufRead + Send>> = BTreeMap::new();
        for (port_name, port_path) in &input_ports {
            let port_codec = decompress_ports.get(port_name).copied();
            let opened =
                open_port_reader_strict_gzip("", port_name, port_path, port_codec, &limits, false)?;
            readers.insert(port_name.clone(), opened.reader);
        }

        let mut writer: Box<dyn Write + Send> = match output_path.as_deref() {
            None | Some("-") => Box::new(BufWriter::with_capacity(
                DEFAULT_IO_BUFFER_BYTES,
                io::stdout(),
            )),
            Some(opath) => {
                let file = File::create(opath)
                    .map_err(|e| CliError::io(format!("failed to create output `{opath}`: {e}")))?;
                Box::new(BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
            }
        };

        run_recipe_multi(&validated, &mut readers, writer.as_mut(), &limits)?;
        writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
        return Ok(ExitCode::from(EXIT_OK));
    }

    if !decompress_ports.is_empty() {
        for (port_name, codec) in decompress_ports {
            if port_name != "input" {
                return Err(CliError::usage(format!(
                    "unknown `--decompress-port` port `{port_name}` for single-input recipe {}@{} (expected `input`)",
                    validated.id, validated.version
                ))
                .with_port(&port_name));
            }
            decompress = Some(codec);
        }
    }

    if !input_ports.is_empty() {
        return Err(CliError::usage(format!(
            "recipe {}@{} does not declare named `inputs`; use `--input` instead of `--input-port`",
            validated.id, validated.version
        )));
    }

    if decompress == Some(DecompressCodec::Gzip)
        && validated
            .ordered_steps
            .first()
            .is_some_and(|step| step.tool.id == "moonwater.gzip-decompress")
    {
        return Err(CliError::config(
            "cannot combine --decompress gzip with a recipe starting with moonwater.gzip-decompress",
        ));
    }

    let single_paths: Vec<&str> = input_path.as_deref().into_iter().collect();
    limits.threads = resolve_threads(threads_spec, &single_paths);

    if let Some(rpath) = receipt_path.as_deref() {
        let recipe_sha256 = canonical_recipe_sha256(&text)?;
        let (input_digest, output_digest) = with_io_hashing(
            input_path.as_deref(),
            output_path.as_deref(),
            decompress,
            &limits,
            |reader, writer| run_recipe(&validated, reader, writer, &limits),
        )?;
        let receipt = Receipt::for_recipe(
            validated.id,
            validated.version,
            recipe_sha256,
            decompress.map(DecompressCodec::as_str),
            input_digest,
            output_digest,
        );
        write_receipt_file(rpath, &receipt)?;
    } else {
        with_io(
            input_path.as_deref(),
            output_path.as_deref(),
            decompress,
            &limits,
            |reader, writer| run_recipe(&validated, reader, writer, &limits),
        )?;
    }
    Ok(ExitCode::from(EXIT_OK))
}

fn cmd_verify_receipt(args: &[String]) -> Result<ExitCode, CliError> {
    let mut receipt_path: Option<String> = None;
    let mut input_path: Option<String> = None;
    let mut input_ports_multi: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut output_path: Option<String> = None;
    let mut output_ports: BTreeMap<String, String> = BTreeMap::new();
    let mut recipe_path: Option<String> = None;
    let mut as_json = false;
    let mut limits = ExecLimits::default();
    let mut threads_spec = ThreadsSpec::Auto;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--input" | "-i" => {
                i += 1;
                input_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--input requires a path"))?
                        .clone(),
                );
            }
            "--input-port" => {
                i += 1;
                let spec = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--input-port requires `<port>=<PATH>`"))?;
                let (port_name, port_path) = spec.split_once('=').ok_or_else(|| {
                    CliError::usage(format!(
                        "invalid --input-port `{spec}` (expected `<port>=<PATH>`)"
                    ))
                })?;
                if port_name.is_empty() || port_path.is_empty() {
                    return Err(CliError::usage(format!(
                        "invalid --input-port `{spec}` (port name and path must be non-empty)"
                    )));
                }
                input_ports_multi
                    .entry(port_name.to_string())
                    .or_default()
                    .push(port_path.to_string());
            }
            "--input-list" => {
                i += 1;
                let spec = args.get(i).ok_or_else(|| {
                    CliError::usage("--input-list requires `<port>=<MANIFEST_PATH>`")
                })?;
                let (port_name, list_path) = spec.split_once('=').ok_or_else(|| {
                    CliError::usage(format!(
                        "invalid --input-list `{spec}` (expected `<port>=<MANIFEST_PATH>`)"
                    ))
                })?;
                if port_name.is_empty() || list_path.is_empty() {
                    return Err(CliError::usage(format!(
                        "invalid --input-list `{spec}` (port name and manifest path must be non-empty)"
                    )));
                }
                let paths = read_input_list_file(list_path)?;
                input_ports_multi
                    .entry(port_name.to_string())
                    .or_default()
                    .extend(paths);
            }
            "--output" | "-o" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--output requires a file path"))?;
                if p == "-" || p.is_empty() {
                    return Err(CliError::usage(
                        "--output in `verify-receipt` requires a file path (cannot be `-`)",
                    ));
                }
                output_path = Some(p.clone());
            }
            "--output-port" => {
                i += 1;
                let spec = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--output-port requires `<port>=<PATH>`"))?;
                let (port_name, port_path) = spec.split_once('=').ok_or_else(|| {
                    CliError::usage(format!(
                        "invalid --output-port `{spec}` (expected `<port>=<PATH>`)"
                    ))
                })?;
                if port_name.is_empty() || port_path.is_empty() || port_path == "-" {
                    return Err(CliError::usage(format!(
                        "invalid --output-port `{spec}` (port name and file path must be non-empty and cannot be `-`)"
                    )));
                }
                if output_ports
                    .insert(port_name.to_string(), port_path.to_string())
                    .is_some()
                {
                    return Err(
                        CliError::usage(format!("duplicate --output-port `{port_name}`"))
                            .with_port(port_name),
                    );
                }
            }
            "--recipe" => {
                i += 1;
                recipe_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--recipe requires a path"))?
                        .clone(),
                );
            }
            "--json" => as_json = true,
            "--max-record-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-record-bytes requires an integer"))?;
                limits.max_record_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-record-bytes `{raw}`")))?;
            }
            "--max-line-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-line-bytes requires an integer"))?;
                limits.max_line_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-line-bytes `{raw}`")))?;
            }
            "--max-records" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-records requires an integer"))?;
                limits.max_records = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-records `{raw}`")))?;
            }
            "--max-distinct-kmers" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-distinct-kmers requires an integer"))?;
                limits.max_distinct_kmers = raw.parse::<usize>().map_err(|_| {
                    CliError::config(format!("invalid --max-distinct-kmers `{raw}`"))
                })?;
            }
            "--max-leading-empty-lines" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--max-leading-empty-lines requires an integer")
                })?;
                limits.max_leading_empty_lines = raw.parse::<u64>().map_err(|_| {
                    CliError::config(format!("invalid --max-leading-empty-lines `{raw}`"))
                })?;
            }
            "--max-input-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-input-bytes requires an integer"))?;
                limits.max_input_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-input-bytes `{raw}`")))?;
            }
            "--max-output-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-output-bytes requires an integer"))?;
                limits.max_output_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-output-bytes `{raw}`")))?;
            }
            "--max-decompressed-bytes" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--max-decompressed-bytes requires an integer")
                })?;
                limits.max_decompressed_bytes = raw.parse::<u64>().map_err(|_| {
                    CliError::config(format!("invalid --max-decompressed-bytes `{raw}`"))
                })?;
            }
            "--threads" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--threads requires a positive integer >= 1 or `auto`")
                })?;
                threads_spec = parse_threads_spec(raw).map_err(CliError::config)?;
            }
            other if other.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `verify-receipt`"
                )));
            }
            p => {
                if receipt_path.is_some() {
                    return Err(CliError::usage(
                        "`verify-receipt` takes exactly one receipt path",
                    ));
                }
                receipt_path = Some(p.to_string());
            }
        }
        i += 1;
    }

    let rpath = receipt_path
        .ok_or_else(|| CliError::usage("`verify-receipt` requires `<receipt.json>`"))?;
    let receipt_text = std::fs::read_to_string(&rpath)
        .map_err(|e| CliError::io(format!("failed to read receipt `{rpath}`: {e}")))?;
    let receipt = parse_receipt(&receipt_text)?;

    let (global_decompress, port_decompress): (
        Option<DecompressCodec>,
        BTreeMap<String, DecompressCodec>,
    ) = match &receipt.decompress {
        ReceiptDecompress::None => (None, BTreeMap::new()),
        ReceiptDecompress::Global(codec) => (Some(parse_decompress_codec(codec)?), BTreeMap::new()),
        ReceiptDecompress::Ports(map) => {
            let mut parsed = BTreeMap::new();
            for (port, codec) in map {
                parsed.insert(port.clone(), parse_decompress_codec(codec)?);
            }
            (None, parsed)
        }
    };

    let mut verify_paths: Vec<&str> = input_ports_multi
        .values()
        .flat_map(|v| v.iter().map(String::as_str))
        .collect();
    if let Some(p) = input_path.as_deref() {
        verify_paths.push(p);
    }
    limits.threads = resolve_threads(threads_spec, &verify_paths);

    let recomputed_output = match &receipt.kind {
        ReceiptKind::Tool {
            tool_id,
            tool_version,
            config,
        } => {
            if recipe_path.is_some() {
                return Err(CliError::usage(
                    "`--recipe` cannot be used when verifying a `tool` receipt",
                )
                .with_tool(tool_id));
            }
            let tool = find_tool(&format!("{tool_id}@{tool_version}"))?;
            let config_canonical = config.to_canonical_string();
            validate_tool_config(tool, config_canonical.as_bytes())?;
            let declared_port_specs = tool_input_port_specs(tool)?;

            if declared_port_specs.iter().any(|p| p.variadic) {
                let variadic_spec = &declared_port_specs[0];
                let mut paths = input_ports_multi
                    .remove(&variadic_spec.name)
                    .unwrap_or_default();
                if let Some(single) = input_path.as_deref() {
                    if !paths.is_empty() {
                        return Err(
                            CliError::usage("cannot combine `--input` and `--input-port`")
                                .with_tool(tool.id),
                        );
                    }
                    paths.push(single.to_string());
                }
                if !input_ports_multi.is_empty() {
                    let extra = input_ports_multi.keys().next().unwrap().clone();
                    return Err(CliError::usage(format!(
                        "unknown input port `{extra}` for {}@{}",
                        tool.id, tool.version
                    ))
                    .with_tool(tool.id)
                    .with_port(&extra));
                }
                if (paths.len() as u64) < variadic_spec.min_items {
                    return Err(CliError::config_kind(
                        "too_few_input_items",
                        format!(
                            "variadic port `{}` requires at least {} item(s)",
                            variadic_spec.name, variadic_spec.min_items
                        ),
                    )
                    .with_tool(tool.id)
                    .with_port(&variadic_spec.name));
                }
                let expected_input = receipt.inputs.get(&variadic_spec.name).ok_or_else(|| {
                    CliError::input(
                        "invalid_receipt",
                        format!("receipt missing input port `{}`", variadic_spec.name),
                        None,
                        None,
                    )
                    .with_tool(tool.id)
                    .with_port(&variadic_spec.name)
                })?;
                let mut item_digests = Vec::with_capacity(paths.len());
                for p in &paths {
                    let f = File::open(p).map_err(|e| {
                        CliError::io(format!("failed to open input `{p}`: {e}")).with_tool(tool.id)
                    })?;
                    let (sha, bytes) = hash_reader(BufReader::with_capacity(
                        DEFAULT_IO_BUFFER_BYTES,
                        f,
                    ))
                    .map_err(|e| {
                        CliError::io(format!("failed to hash input `{p}`: {e}")).with_tool(tool.id)
                    })?;
                    item_digests.push(StreamDigest::new(sha, bytes));
                }
                let actual_input = StreamDigest::from_variadic_items(&item_digests)?;
                if &actual_input != expected_input {
                    return Err(digest_mismatch_error(
                        &format!("input port `{}`", variadic_spec.name),
                        expected_input,
                        &actual_input,
                    )
                    .with_tool(tool.id)
                    .with_port(&variadic_spec.name));
                }
                let readers = paths.iter().map(|p| {
                    struct VerifyLazyFile(String, Option<BufReader<File>>);
                    impl io::Read for VerifyLazyFile {
                        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                            if self.1.is_none() {
                                let f = File::open(&self.0)?;
                                self.1 = Some(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, f));
                            }
                            let n = self.1.as_mut().unwrap().read(buf)?;
                            if n == 0 {
                                self.1 = None;
                            }
                            Ok(n)
                        }
                    }
                    VerifyLazyFile(p.clone(), None)
                });
                let mut sink = BufferedHashingWriter::new(io::sink());
                run_tool_variadic(
                    tool,
                    config_canonical.as_bytes(),
                    &variadic_spec.name,
                    readers,
                    &mut sink,
                    &limits,
                )?;
                let (sha, bytes) = sink
                    .finish()
                    .map_err(|e| CliError::io(format!("failed to hash recomputed output: {e}")))?;
                StreamDigest::new(sha, bytes)
            } else {
                let mut input_ports: BTreeMap<String, String> = BTreeMap::new();
                for (port_name, mut paths) in input_ports_multi {
                    if paths.len() > 1 {
                        return Err(CliError::usage(format!(
                            "duplicate --input-port `{port_name}`"
                        ))
                        .with_port(&port_name));
                    }
                    if let Some(p) = paths.pop() {
                        input_ports.insert(port_name, p);
                    }
                }
                let declared_ports: Vec<(String, bool)> = declared_port_specs
                    .into_iter()
                    .map(|p| (p.name, p.required))
                    .collect();

                if declared_ports.len() > 1 {
                    if input_path.is_some() {
                        return Err(CliError::usage(format!(
                        "{} takes multiple named inputs; use `--input-port <name>=<PATH>` instead of `--input`",
                        tool.id
                    ))
                    .with_tool(tool.id));
                    }
                    if global_decompress.is_some()
                        && !matches!(tool.id, "moonwater.bed-nuc" | "moonwater.chrom-rename")
                    {
                        return Err(CliError::input(
                            "invalid_receipt",
                            format!(
                                "multi-input tool {} does not support global decompress in receipt",
                                tool.id
                            ),
                            None,
                            None,
                        )
                        .with_tool(tool.id));
                    }
                    for port_name in port_decompress.keys() {
                        if !declared_ports.iter().any(|(name, _)| name == port_name) {
                            return Err(CliError::input(
                            "invalid_receipt",
                            format!(
                                "receipt `decompress` references unknown input port `{port_name}` for {}@{}",
                                tool.id, tool.version
                            ),
                            None,
                            None,
                        )
                        .with_tool(tool.id)
                        .with_port(port_name));
                        }
                        if port_forbids_gzip_decompress(tool.id, port_name) {
                            return Err(CliError::input(
                            "invalid_receipt",
                            format!(
                                "receipt cannot combine decompress=gzip on binary/BGZF port `{port_name}` for {}",
                                tool.id
                            ),
                            None,
                            None,
                        )
                        .with_tool(tool.id)
                        .with_port(port_name));
                        }
                    }
                    for provided in input_ports.keys() {
                        if !declared_ports.iter().any(|(name, _)| name == provided) {
                            return Err(CliError::usage(format!(
                                "unknown input port `{provided}` for {}@{}",
                                tool.id, tool.version
                            ))
                            .with_tool(tool.id)
                            .with_port(provided));
                        }
                    }
                    for (name, required) in &declared_ports {
                        if *required && !input_ports.contains_key(name) {
                            return Err(CliError::usage(format!(
                                "missing required `--input-port {name}=<PATH>` for {}@{}",
                                tool.id, tool.version
                            ))
                            .with_tool(tool.id)
                            .with_port(name));
                        }
                    }
                    let stdin_count = input_ports.values().filter(|p| p.as_str() == "-").count();
                    if stdin_count > 1 {
                        return Err(CliError::usage(
                            "at most one `--input-port` may read from stdin (`-`)",
                        )
                        .with_tool(tool.id));
                    }
                    if receipt.inputs.len() != input_ports.len()
                        || !input_ports
                            .keys()
                            .all(|port| receipt.inputs.contains_key(port))
                    {
                        return Err(CliError::input(
                            "invalid_receipt",
                            format!(
                                "receipt `inputs` ports do not match declared ports for {}@{}",
                                tool.id, tool.version
                            ),
                            None,
                            None,
                        )
                        .with_tool(tool.id));
                    }

                    let mut readers: BTreeMap<String, Box<dyn io::BufRead + Send>> =
                        BTreeMap::new();
                    let mut handles = BTreeMap::new();
                    let mut precomputed_digests: BTreeMap<String, StreamDigest> = BTreeMap::new();
                    for (port_name, path) in &input_ports {
                        let opened = if !port_decompress.is_empty() {
                            let port_codec = port_decompress.get(port_name).copied();
                            open_port_reader_strict_gzip(
                                tool.id, port_name, path, port_codec, &limits, true,
                            )?
                        } else {
                            open_port_reader_with_optional_gzip(
                                tool.id,
                                port_name,
                                path,
                                global_decompress,
                                &limits,
                                true,
                            )?
                        };
                        readers.insert(port_name.clone(), opened.reader);
                        if let Some(h) = opened.handle {
                            handles.insert(port_name.clone(), h);
                        }
                        if let Some(d) = opened.pre_digest {
                            precomputed_digests.insert(port_name.clone(), d);
                        }
                    }

                    let mut hashing_sink = BufferedHashingWriter::new(io::sink());
                    let run_res = run_tool_multi(
                        tool,
                        config_canonical.as_bytes(),
                        &mut readers,
                        &mut hashing_sink,
                        &limits,
                    );
                    // Drop remaining boxed readers before inspecting digests.
                    drop(readers);

                    if let Err(err) = run_res {
                        // Check whether any input port was tampered with before surfacing tool error.
                        for (port_name, path) in &input_ports {
                            let expected = &receipt.inputs[port_name];
                            let observed = if let Some(d) = precomputed_digests.get(port_name) {
                                d.clone()
                            } else if path == "-" {
                                let (sha256, bytes) = handles[port_name].snapshot();
                                StreamDigest::new(sha256, bytes)
                            } else {
                                hash_file(path)?
                            };
                            if observed != *expected {
                                return Err(digest_mismatch_error(
                                    &format!("input port `{port_name}`"),
                                    expected,
                                    &observed,
                                )
                                .with_tool(tool.id)
                                .with_port(port_name));
                            }
                        }
                        return Err(err);
                    }

                    for (port_name, observed) in precomputed_digests {
                        let expected = &receipt.inputs[&port_name];
                        if observed != *expected {
                            return Err(digest_mismatch_error(
                                &format!("input port `{port_name}`"),
                                expected,
                                &observed,
                            )
                            .with_tool(tool.id)
                            .with_port(&port_name));
                        }
                    }
                    for (port_name, handle) in handles {
                        let expected = &receipt.inputs[&port_name];
                        let (sha256, bytes) = handle.snapshot();
                        let observed = StreamDigest::new(sha256, bytes);
                        if observed != *expected {
                            return Err(digest_mismatch_error(
                                &format!("input port `{port_name}`"),
                                expected,
                                &observed,
                            )
                            .with_tool(tool.id)
                            .with_port(&port_name));
                        }
                    }

                    let (out_sha256, out_bytes) = hashing_sink.finish().map_err(|e| {
                        CliError::io(format!("failed to flush verification sink: {e}"))
                    })?;
                    StreamDigest::new(out_sha256, out_bytes)
                } else {
                    let port_name = declared_ports
                        .first()
                        .map(|(name, _)| name.as_str())
                        .unwrap_or("input");
                    let single_decompress = if let Some(codec) = global_decompress {
                        Some(codec)
                    } else if !port_decompress.is_empty() {
                        let mut chosen = None;
                        for (p, codec) in &port_decompress {
                            if p != port_name {
                                return Err(CliError::input(
                                "invalid_receipt",
                                format!(
                                    "receipt `decompress` references unknown input port `{p}` for {}@{}",
                                    tool.id, tool.version
                                ),
                                None,
                                None,
                            )
                            .with_tool(tool.id)
                            .with_port(p));
                            }
                            chosen = Some(*codec);
                        }
                        chosen
                    } else {
                        None
                    };
                    if !input_ports.is_empty() {
                        if input_path.is_some() {
                            return Err(CliError::usage(
                                "cannot combine `--input` and `--input-port`",
                            )
                            .with_tool(tool.id));
                        }
                        for (provided_port, port_path) in input_ports {
                            if provided_port != port_name {
                                return Err(CliError::usage(format!(
                                    "unknown input port `{provided_port}` for {}@{}",
                                    tool.id, tool.version
                                ))
                                .with_tool(tool.id)
                                .with_port(&provided_port));
                            }
                            input_path = Some(port_path);
                        }
                    }
                    if single_decompress == Some(DecompressCodec::Gzip)
                        && tool.id == "moonwater.gzip-decompress"
                    {
                        return Err(CliError::input(
                            "invalid_receipt",
                            "receipt cannot combine decompress=gzip with moonwater.gzip-decompress",
                            None,
                            None,
                        )
                        .with_tool(tool.id));
                    }
                    let expected_input = if receipt.inputs.len() == 1 {
                        receipt.inputs.get(port_name).ok_or_else(|| {
                            CliError::input(
                                "invalid_receipt",
                                format!(
                                "receipt `inputs` missing expected port `{port_name}` for {}@{}",
                                tool.id, tool.version
                            ),
                                None,
                                None,
                            )
                            .with_tool(tool.id)
                            .with_port(port_name)
                        })?
                    } else {
                        return Err(CliError::input(
                            "invalid_receipt",
                            format!(
                            "receipt `inputs` must contain exactly port `{port_name}` for {}@{}",
                            tool.id, tool.version
                        ),
                            None,
                            None,
                        )
                        .with_tool(tool.id)
                        .with_port(port_name));
                    };

                    verify_single_io(
                        input_path.as_deref(),
                        single_decompress,
                        expected_input,
                        &format!("input port `{port_name}`"),
                        &limits,
                        |reader, writer| {
                            run_tool(tool, config_canonical.as_bytes(), reader, writer, &limits)
                        },
                    )
                    .map_err(|e| e.with_tool_if_none(tool.id))?
                }
            }
        }
        ReceiptKind::Recipe {
            recipe_id,
            recipe_version,
            recipe_sha256,
        } => {
            let rfile = recipe_path.as_deref().ok_or_else(|| {
                CliError::config("`--recipe <PATH>` is required when verifying a `recipe` receipt")
            })?;
            let recipe_text = std::fs::read_to_string(rfile)
                .map_err(|e| CliError::io(format!("failed to read recipe `{rfile}`: {e}")))?;
            let observed_recipe_sha256 = canonical_recipe_sha256(&recipe_text)?;
            if observed_recipe_sha256 != *recipe_sha256 {
                return Err(recipe_hash_mismatch_error(
                    recipe_sha256,
                    &observed_recipe_sha256,
                ));
            }
            let validated = check_recipe(&recipe_text)?;
            if validated.id != *recipe_id || validated.version != *recipe_version {
                return Err(recipe_identity_mismatch_error(
                    recipe_id,
                    recipe_version,
                    &validated.id,
                    &validated.version,
                ));
            }

            if validated.has_explicit_outputs() || receipt.outputs.is_some() {
                let Some(expected_outputs) = receipt.outputs.as_ref() else {
                    return Err(CliError::input(
                        "invalid_receipt",
                        format!(
                            "recipe {}@{} declares named `outputs` but receipt uses single `output`",
                            validated.id, validated.version
                        ),
                        None,
                        None,
                    ));
                };
                if !validated.has_explicit_outputs() {
                    return Err(CliError::input(
                        "invalid_receipt",
                        format!(
                            "receipt declares named `outputs` but recipe {}@{} does not",
                            validated.id, validated.version
                        ),
                        None,
                        None,
                    ));
                }
                if output_path.is_some() {
                    return Err(CliError::usage(format!(
                        "recipe {}@{} declares named `outputs`; use repeatable `--output-port <name>=<PATH>` instead of `--output`",
                        validated.id, validated.version
                    )));
                }
                if input_path.is_some() {
                    return Err(CliError::usage(format!(
                        "recipe {}@{} declares named `inputs`; use `--input-port <name>=<PATH>` instead of `--input`",
                        validated.id, validated.version
                    )));
                }
                if global_decompress.is_some() {
                    return Err(CliError::input(
                        "invalid_receipt",
                        format!(
                            "multi-input recipe {}@{} does not support global decompress in receipt",
                            validated.id, validated.version
                        ),
                        None,
                        None,
                    ));
                }
                for provided in input_ports_multi.keys() {
                    if !validated.input_specs.contains_key(provided) {
                        return Err(CliError::usage(format!(
                            "unknown input port `{provided}` for recipe {}@{}",
                            validated.id, validated.version
                        ))
                        .with_port(provided));
                    }
                }
                for (port_name, spec) in &validated.input_specs {
                    let Some(paths) = input_ports_multi.get(port_name) else {
                        return Err(CliError::usage(format!(
                            "missing required `--input-port {port_name}=<PATH>` for recipe {}@{}",
                            validated.id, validated.version
                        ))
                        .with_port(port_name));
                    };
                    if spec.variadic {
                        if (paths.len() as u64) < spec.min_items {
                            return Err(CliError::usage(format!(
                                "variadic port `{port_name}` requires at least {} item(s)",
                                spec.min_items
                            ))
                            .with_port(port_name));
                        }
                    } else if paths.len() > 1 {
                        return Err(CliError::usage(format!(
                            "duplicate `--input-port {port_name}` (port is not variadic)"
                        ))
                        .with_port(port_name));
                    }
                }
                let unique_inputs = validated.unique_input_names();
                if receipt.inputs.len() != unique_inputs.len()
                    || !unique_inputs
                        .iter()
                        .all(|name| receipt.inputs.contains_key(*name))
                {
                    return Err(CliError::input(
                        "invalid_receipt",
                        format!(
                            "receipt `inputs` ports do not match declared recipe inputs for {}@{}",
                            validated.id, validated.version
                        ),
                        None,
                        None,
                    ));
                }
                let unique_outputs = validated.unique_output_names();
                if expected_outputs.len() != unique_outputs.len()
                    || !unique_outputs
                        .iter()
                        .all(|name| expected_outputs.contains_key(*name))
                {
                    return Err(CliError::input(
                        "invalid_receipt",
                        format!(
                            "receipt `outputs` ports do not match declared recipe outputs for {}@{}",
                            validated.id, validated.version
                        ),
                        None,
                        None,
                    ));
                }
                for provided in output_ports.keys() {
                    if !expected_outputs.contains_key(provided) {
                        return Err(CliError::usage(format!(
                            "unknown `--output-port` `{provided}` for recipe {}@{}",
                            validated.id, validated.version
                        ))
                        .with_port(provided));
                    }
                }

                // Verify input digests & open streams.
                let mut streams = RecipeInputStreams::default();
                let mut single_handles = BTreeMap::new();
                let mut single_pre_digests = BTreeMap::new();
                let mut variadic_handles: BTreeMap<
                    String,
                    Vec<moonwater_cli::sha256::SharedHashHandle>,
                > = BTreeMap::new();

                for (port_name, spec) in &validated.input_specs {
                    let paths = &input_ports_multi[port_name];
                    if spec.variadic {
                        let mut readers: Vec<Box<dyn io::BufRead + Send>> =
                            Vec::with_capacity(paths.len());
                        let mut item_handles = Vec::with_capacity(paths.len());
                        for p in paths {
                            let raw: Box<dyn io::Read + Send> = if p == "-" {
                                Box::new(io::stdin())
                            } else {
                                Box::new(File::open(p).map_err(|e| {
                                    CliError::io(format!(
                                        "failed to open `{p}` for port `{port_name}`: {e}"
                                    ))
                                    .with_port(port_name)
                                })?)
                            };
                            let (hr, h) = SharedHashingBufReader::new(BufReader::with_capacity(
                                DEFAULT_IO_BUFFER_BYTES,
                                raw,
                            ));
                            readers.push(Box::new(hr));
                            item_handles.push(h);
                        }
                        streams.variadic.insert(port_name.clone(), readers);
                        variadic_handles.insert(port_name.clone(), item_handles);
                    } else {
                        let p = &paths[0];
                        let port_codec = port_decompress.get(port_name).copied();
                        let opened = open_port_reader_strict_gzip(
                            "", port_name, p, port_codec, &limits, true,
                        )?;
                        streams.single.insert(port_name.clone(), opened.reader);
                        if let Some(h) = opened.handle {
                            single_handles.insert(port_name.clone(), h);
                        }
                        if let Some(d) = opened.pre_digest {
                            single_pre_digests.insert(port_name.clone(), d);
                        }
                    }
                }

                let mut writers: BTreeMap<String, Box<dyn Write + Send>> = BTreeMap::new();
                let mut out_handles: BTreeMap<String, SharedHashingWriterHandle> = BTreeMap::new();
                for binding in &validated.outputs {
                    let (hw, h) = SharedHashingWriter::new(io::sink());
                    writers.insert(binding.name.clone(), Box::new(hw));
                    out_handles.insert(binding.name.clone(), h);
                }

                let run_res =
                    run_recipe_named_outputs(&validated, &mut streams, &mut writers, &limits);
                drop(streams);
                drop(writers);

                if let Err(err) = run_res {
                    for (port_name, spec) in &validated.input_specs {
                        let expected = &receipt.inputs[port_name];
                        let paths = &input_ports_multi[port_name];
                        if spec.variadic {
                            let mut items = Vec::with_capacity(paths.len());
                            for p in paths {
                                if p != "-" {
                                    items.push(hash_file(p)?);
                                }
                            }
                            if items.len() == paths.len() {
                                let observed = StreamDigest::from_variadic_items(&items)?;
                                if observed != *expected {
                                    return Err(digest_mismatch_error(
                                        &format!("input port `{port_name}`"),
                                        expected,
                                        &observed,
                                    )
                                    .with_port(port_name));
                                }
                            }
                        } else if paths[0] != "-" {
                            let observed = hash_file(&paths[0])?;
                            if observed != *expected {
                                return Err(digest_mismatch_error(
                                    &format!("input port `{port_name}`"),
                                    expected,
                                    &observed,
                                )
                                .with_port(port_name));
                            }
                        }
                    }
                    return Err(err);
                }

                for (port_name, observed) in single_pre_digests {
                    let expected = &receipt.inputs[&port_name];
                    if observed != *expected {
                        return Err(digest_mismatch_error(
                            &format!("input port `{port_name}`"),
                            expected,
                            &observed,
                        )
                        .with_port(&port_name));
                    }
                }
                for (port_name, handle) in single_handles {
                    let expected = &receipt.inputs[&port_name];
                    let (sha256, bytes) = handle.snapshot();
                    let observed = StreamDigest::new(sha256, bytes);
                    if observed != *expected {
                        return Err(digest_mismatch_error(
                            &format!("input port `{port_name}`"),
                            expected,
                            &observed,
                        )
                        .with_port(&port_name));
                    }
                }
                for (port_name, item_handles) in variadic_handles {
                    let expected = &receipt.inputs[&port_name];
                    let items: Vec<StreamDigest> = item_handles
                        .into_iter()
                        .map(|h| {
                            let (sha256, bytes) = h.snapshot();
                            StreamDigest::new(sha256, bytes)
                        })
                        .collect();
                    let observed = StreamDigest::from_variadic_items(&items)?;
                    if observed != *expected {
                        return Err(digest_mismatch_error(
                            &format!("input port `{port_name}`"),
                            expected,
                            &observed,
                        )
                        .with_port(&port_name));
                    }
                }

                for (port_name, handle) in out_handles {
                    let expected = &expected_outputs[&port_name];
                    let recomputed = handle.snapshot();
                    if recomputed != *expected {
                        return Err(digest_mismatch_error(
                            &format!("recomputed output `{port_name}`"),
                            expected,
                            &recomputed,
                        )
                        .with_port(&port_name));
                    }
                }

                let output_file_match = if !output_ports.is_empty() {
                    for (port_name, opath) in &output_ports {
                        let expected = &expected_outputs[port_name];
                        let observed = hash_file(opath)?;
                        if observed != *expected {
                            return Err(digest_mismatch_error(
                                &format!("output file `{port_name}`"),
                                expected,
                                &observed,
                            )
                            .with_port(port_name));
                        }
                    }
                    Some(true)
                } else {
                    None
                };

                let report = VerificationReport {
                    receipt,
                    output_file_match,
                };
                if as_json {
                    println!("{}", report.to_canonical_json()?);
                } else {
                    println!("{}", report.to_human_line());
                }
                return Ok(ExitCode::from(EXIT_OK));
            }

            let mut input_ports: BTreeMap<String, String> = BTreeMap::new();
            for (port_name, mut paths) in input_ports_multi {
                if paths.len() > 1 {
                    return Err(
                        CliError::usage(format!("duplicate --input-port `{port_name}`"))
                            .with_port(&port_name),
                    );
                }
                if let Some(p) = paths.pop() {
                    input_ports.insert(port_name, p);
                }
            }

            if validated.has_explicit_inputs() {
                if input_path.is_some() {
                    return Err(CliError::usage(format!(
                        "recipe {}@{} declares named `inputs`; use `--input-port <name>=<PATH>` instead of `--input`",
                        validated.id, validated.version
                    )));
                }
                if global_decompress.is_some() {
                    return Err(CliError::input(
                        "invalid_receipt",
                        format!(
                            "multi-input recipe {}@{} does not support global decompress in receipt",
                            validated.id, validated.version
                        ),
                        None,
                        None,
                    ));
                }
                for provided in input_ports.keys() {
                    if !validated.inputs.iter().any(|b| b.name == *provided) {
                        return Err(CliError::usage(format!(
                            "unknown input port `{provided}` for recipe {}@{}",
                            validated.id, validated.version
                        ))
                        .with_port(provided));
                    }
                }
                for binding in &validated.inputs {
                    if !input_ports.contains_key(&binding.name) {
                        return Err(CliError::usage(format!(
                            "missing required `--input-port {}=<PATH>` for recipe {}@{}",
                            binding.name, validated.id, validated.version
                        ))
                        .with_port(&binding.name));
                    }
                }
                let stdin_count = input_ports.values().filter(|p| p.as_str() == "-").count();
                if stdin_count > 1 {
                    return Err(CliError::usage(
                        "at most one `--input-port` may read from stdin (`-`)",
                    ));
                }
                let unique_inputs = validated.unique_input_names();
                if receipt.inputs.len() != unique_inputs.len()
                    || !unique_inputs
                        .iter()
                        .all(|name| receipt.inputs.contains_key(*name))
                {
                    return Err(CliError::input(
                        "invalid_receipt",
                        format!(
                            "receipt `inputs` ports do not match declared recipe inputs for {}@{}",
                            validated.id, validated.version
                        ),
                        None,
                        None,
                    ));
                }

                let mut readers: BTreeMap<String, Box<dyn io::BufRead + Send>> = BTreeMap::new();
                let mut handles = BTreeMap::new();
                let mut precomputed_digests: BTreeMap<String, StreamDigest> = BTreeMap::new();
                for (port_name, port_path) in &input_ports {
                    let port_codec = port_decompress.get(port_name).copied();
                    let opened = open_port_reader_strict_gzip(
                        "", port_name, port_path, port_codec, &limits, true,
                    )?;
                    readers.insert(port_name.clone(), opened.reader);
                    if let Some(h) = opened.handle {
                        handles.insert(port_name.clone(), h);
                    }
                    if let Some(d) = opened.pre_digest {
                        precomputed_digests.insert(port_name.clone(), d);
                    }
                }

                let mut hashing_sink = BufferedHashingWriter::new(io::sink());
                let run_res =
                    run_recipe_multi(&validated, &mut readers, &mut hashing_sink, &limits);
                drop(readers);

                if let Err(err) = run_res {
                    for (port_name, port_path) in &input_ports {
                        let expected = &receipt.inputs[port_name];
                        let observed = if let Some(d) = precomputed_digests.get(port_name) {
                            d.clone()
                        } else if port_path == "-" {
                            let (sha256, bytes) = handles[port_name].snapshot();
                            StreamDigest::new(sha256, bytes)
                        } else {
                            hash_file(port_path)?
                        };
                        if observed != *expected {
                            return Err(digest_mismatch_error(
                                &format!("input port `{port_name}`"),
                                expected,
                                &observed,
                            )
                            .with_port(port_name));
                        }
                    }
                    return Err(err);
                }

                for (port_name, observed) in precomputed_digests {
                    let expected = &receipt.inputs[&port_name];
                    if observed != *expected {
                        return Err(digest_mismatch_error(
                            &format!("input port `{port_name}`"),
                            expected,
                            &observed,
                        )
                        .with_port(&port_name));
                    }
                }
                for (port_name, handle) in handles {
                    let expected = &receipt.inputs[&port_name];
                    let (sha256, bytes) = handle.snapshot();
                    let observed = StreamDigest::new(sha256, bytes);
                    if observed != *expected {
                        return Err(digest_mismatch_error(
                            &format!("input port `{port_name}`"),
                            expected,
                            &observed,
                        )
                        .with_port(&port_name));
                    }
                }

                let (out_sha256, out_bytes) = hashing_sink
                    .finish()
                    .map_err(|e| CliError::io(format!("failed to flush verification sink: {e}")))?;
                StreamDigest::new(out_sha256, out_bytes)
            } else {
                let single_decompress = if let Some(codec) = global_decompress {
                    Some(codec)
                } else {
                    port_decompress.get("input").copied()
                };
                if !input_ports.is_empty() {
                    return Err(CliError::usage(
                        "`--input-port` is not supported when verifying a single-input `recipe` receipt; use `--input`",
                    ));
                }
                if single_decompress == Some(DecompressCodec::Gzip)
                    && validated
                        .ordered_steps
                        .first()
                        .is_some_and(|step| step.tool.id == "moonwater.gzip-decompress")
                {
                    return Err(CliError::input(
                        "invalid_receipt",
                        "receipt cannot combine decompress=gzip with a recipe starting with moonwater.gzip-decompress",
                        None,
                        None,
                    ));
                }
                if receipt.inputs.len() != 1 || !receipt.inputs.contains_key("input") {
                    return Err(CliError::input(
                        "invalid_receipt",
                        "single-input recipe receipt `inputs` must contain exactly the single key `input`",
                        None,
                        None,
                    ));
                }
                let expected_input = &receipt.inputs["input"];

                verify_single_io(
                    input_path.as_deref(),
                    single_decompress,
                    expected_input,
                    "input port `input`",
                    &limits,
                    |reader, writer| run_recipe(&validated, reader, writer, &limits),
                )?
            }
        }
    };

    if !output_ports.is_empty() {
        return Err(CliError::usage(
            "`--output-port` is only supported when verifying a named-output recipe receipt; use `--output`",
        ));
    }

    let output_file_match = if let Some(opath) = output_path.as_deref() {
        let observed_file = hash_file(opath)?;
        if observed_file != receipt.output {
            return Err(digest_mismatch_error(
                "output file",
                &receipt.output,
                &observed_file,
            ));
        }
        Some(true)
    } else {
        None
    };

    if recomputed_output != receipt.output {
        return Err(digest_mismatch_error(
            "recomputed output",
            &receipt.output,
            &recomputed_output,
        ));
    }

    let report = VerificationReport {
        receipt,
        output_file_match,
    };
    if as_json {
        println!("{}", report.to_canonical_json()?);
    } else {
        println!("{}", report.to_human_line());
    }
    Ok(ExitCode::from(EXIT_OK))
}

fn cmd_copy(args: &[String]) -> Result<ExitCode, CliError> {
    let mut tool_spec: Option<String> = None;
    let mut dest_dir: Option<PathBuf> = None;
    let mut with_seqio = false;
    let mut with_bedio = false;
    let mut with_vcfio = false;
    let mut with_gffio = false;
    let mut with_tests = false;
    let mut force = false;
    let mut as_json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--to" => {
                i += 1;
                let dir = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--to requires a destination directory"))?;
                dest_dir = Some(PathBuf::from(dir));
            }
            "--with-seqio" => with_seqio = true,
            "--with-bedio" => with_bedio = true,
            "--with-vcfio" => with_vcfio = true,
            "--with-gffio" => with_gffio = true,
            "--with-tests" => with_tests = true,
            "--force" => force = true,
            "--json" => as_json = true,
            other if other.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `copy`"
                )));
            }
            spec => {
                if tool_spec.is_some() {
                    return Err(CliError::usage("`copy` takes exactly one tool id"));
                }
                tool_spec = Some(spec.to_string());
            }
        }
        i += 1;
    }

    let spec = tool_spec.ok_or_else(|| CliError::usage("`copy` requires `<tool-id[@version]>`"))?;
    let dest = dest_dir.ok_or_else(|| CliError::usage("`copy` requires `--to <DIR>`"))?;
    let tool = find_tool(&spec)?;
    let written = copy_tool_source(
        tool, &dest, with_seqio, with_bedio, with_vcfio, with_gffio, with_tests, force,
    )?;

    if as_json {
        let mut out = BTreeMap::new();
        out.insert(
            "files".to_string(),
            JsonValue::Array(
                written
                    .iter()
                    .map(|p| JsonValue::String(p.display().to_string()))
                    .collect(),
            ),
        );
        out.insert(
            "license".to_string(),
            JsonValue::String("MIT OR Apache-2.0".to_string()),
        );
        out.insert(
            "provenanceNotice".to_string(),
            JsonValue::String(
                "Upstream Moonwater conformance evidence applies only to the unmodified copied version."
                    .to_string(),
            ),
        );
        out.insert(
            "tool".to_string(),
            JsonValue::String(format!("{}@{}", tool.id, tool.version)),
        );
        println!("{}", JsonValue::Object(out).to_canonical_string());
    } else {
        println!("Copied {}@{} (MIT OR Apache-2.0):", tool.id, tool.version);
        for path in written {
            println!("  {}", path.display());
        }
    }
    Ok(ExitCode::from(EXIT_OK))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DecompressCodec {
    Gzip,
}

impl DecompressCodec {
    fn as_str(self) -> &'static str {
        match self {
            DecompressCodec::Gzip => "gzip",
        }
    }
}

fn parse_decompress_codec(raw: &str) -> Result<DecompressCodec, CliError> {
    match raw {
        "gzip" => Ok(DecompressCodec::Gzip),
        other => Err(CliError::config(format!(
            "unsupported --decompress codec `{other}`; supported codecs: gzip"
        ))),
    }
}

fn parse_canonical_config(config_bytes: &[u8]) -> Result<JsonValue, CliError> {
    let text = std::str::from_utf8(config_bytes)
        .map_err(|e| CliError::config(format!("config JSON is not valid UTF-8: {e}")))?;
    parse_json(text).map_err(|e| CliError::config(format!("invalid config JSON: {e}")))
}

fn write_receipt_file(path: &str, receipt: &Receipt) -> Result<(), CliError> {
    let body = format!("{}\n", receipt.to_canonical_json()?);
    std::fs::write(path, body.as_bytes())
        .map_err(|e| CliError::io(format!("failed to write receipt `{path}`: {e}")))
}

fn hash_file(path: &str) -> Result<StreamDigest, CliError> {
    let file =
        File::open(path).map_err(|e| CliError::io(format!("failed to open `{path}`: {e}")))?;
    let (sha256, bytes) =
        hash_reader(file).map_err(|e| CliError::io(format!("failed to read `{path}`: {e}")))?;
    Ok(StreamDigest::new(sha256, bytes))
}

fn map_gzip_boundary_err(err: moonwater_gzip_decompress::Error) -> CliError {
    match err {
        moonwater_gzip_decompress::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_gzip_decompress::Error::EmptyInput => {
            CliError::input("empty_input", err.to_string(), None, None)
        }
        moonwater_gzip_decompress::Error::InvalidGzip(_) => {
            CliError::input("invalid_gzip", err.to_string(), None, None)
        }
        moonwater_gzip_decompress::Error::OutputTooLarge { .. } => {
            CliError::limit("output_too_large", err.to_string())
        }
        moonwater_gzip_decompress::Error::Io(e) => CliError::io(e.to_string()),
    }
}

fn with_io<F>(
    input_path: Option<&str>,
    output_path: Option<&str>,
    decompress: Option<DecompressCodec>,
    limits: &ExecLimits,
    f: F,
) -> Result<(), CliError>
where
    F: FnOnce(Box<dyn io::BufRead + Send>, &mut (dyn Write + Send)) -> Result<(), CliError>,
{
    let mut gzip_err_slot = None;
    let reader: Box<dyn io::BufRead + Send> = match decompress {
        None => match input_path {
            None | Some("-") => Box::new(BufReader::with_capacity(
                DEFAULT_IO_BUFFER_BYTES,
                io::stdin(),
            )),
            Some(path) => {
                let file = File::open(path)
                    .map_err(|e| CliError::io(format!("failed to open input `{path}`: {e}")))?;
                Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
            }
        },
        Some(DecompressCodec::Gzip) => {
            // Stream-decompress in O(1) RAM via PushDecompressor while priming the
            // first compressed chunk (<= 64 KiB) up front so empty inputs, non-gzip
            // streams, and small corrupt/bomb fixtures fail before output creation.
            let slot = new_gzip_error_slot();
            let max_bytes = limits.max_output_bytes as u64;
            let raw: Box<dyn io::Read + Send> = match input_path {
                None | Some("-") => Box::new(BufReader::with_capacity(
                    DEFAULT_IO_BUFFER_BYTES,
                    io::stdin(),
                )),
                Some(path) => {
                    let file = File::open(path)
                        .map_err(|e| CliError::io(format!("failed to open input `{path}`: {e}")))?;
                    Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
                }
            };
            let gz_reader = StreamingGzipReader::new(raw, max_bytes, std::sync::Arc::clone(&slot))
                .map_err(map_gzip_boundary_err)?;
            gzip_err_slot = Some(slot);
            Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, gz_reader))
        }
    };

    let mut lazy_out_path: Option<&str> = None;
    let mut writer: Box<dyn Write + Send> = match output_path {
        None | Some("-") => Box::new(BufWriter::with_capacity(
            DEFAULT_IO_BUFFER_BYTES,
            io::stdout(),
        )),
        Some(path) => {
            if decompress.is_some() {
                lazy_out_path = Some(path);
                Box::new(BufWriter::with_capacity(
                    DEFAULT_IO_BUFFER_BYTES,
                    LazyFileWriter::new(path),
                ))
            } else {
                let file = File::create(path)
                    .map_err(|e| CliError::io(format!("failed to create output `{path}`: {e}")))?;
                Box::new(BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
            }
        }
    };

    let run_res = f(reader, writer.as_mut());
    if let Some(slot) = gzip_err_slot.as_ref() {
        if let Some(gz_err) = take_gzip_error(slot) {
            return Err(map_gzip_boundary_err(gz_err));
        }
    }
    run_res?;
    writer
        .flush()
        .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
    if let Some(path) = lazy_out_path {
        if !std::path::Path::new(path).exists() {
            File::create(path)
                .map_err(|e| CliError::io(format!("failed to create output `{path}`: {e}")))?;
        }
    }
    Ok(())
}

fn with_io_hashing<F>(
    input_path: Option<&str>,
    output_path: Option<&str>,
    decompress: Option<DecompressCodec>,
    limits: &ExecLimits,
    f: F,
) -> Result<(StreamDigest, StreamDigest), CliError>
where
    F: FnOnce(&mut (dyn io::BufRead + Send), &mut (dyn Write + Send)) -> Result<(), CliError>,
{
    match decompress {
        None => {
            let raw_reader: Box<dyn io::BufRead + Send> = match input_path {
                None | Some("-") => Box::new(BufReader::with_capacity(
                    DEFAULT_IO_BUFFER_BYTES,
                    io::stdin(),
                )),
                Some(path) => {
                    let file = File::open(path)
                        .map_err(|e| CliError::io(format!("failed to open input `{path}`: {e}")))?;
                    Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
                }
            };
            let mut hashing_reader = HashingBufReader::new(raw_reader);

            let raw_writer: Box<dyn Write + Send> = match output_path {
                None | Some("-") => Box::new(io::stdout()),
                Some(path) => {
                    let file = File::create(path).map_err(|e| {
                        CliError::io(format!("failed to create output `{path}`: {e}"))
                    })?;
                    Box::new(file)
                }
            };
            let mut hashing_writer = BufferedHashingWriter::new(raw_writer);

            f(&mut hashing_reader, &mut hashing_writer)?;
            hashing_writer
                .flush()
                .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
            hashing_reader
                .drain_to_eof()
                .map_err(|e| CliError::io(format!("failed to finish hashing input stream: {e}")))?;

            let (in_sha256, in_bytes) = hashing_reader.finish();
            let (out_sha256, out_bytes) = hashing_writer
                .finish()
                .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
            Ok((
                StreamDigest::new(in_sha256, in_bytes),
                StreamDigest::new(out_sha256, out_bytes),
            ))
        }
        Some(DecompressCodec::Gzip) => {
            // Stream-decompress in O(1) RAM while hashing the raw compressed stream
            // so the receipt binds the exact `.gz` bytes supplied on disk or stdin.
            let raw_reader: Box<dyn io::BufRead + Send> = match input_path {
                None | Some("-") => Box::new(BufReader::with_capacity(
                    DEFAULT_IO_BUFFER_BYTES,
                    io::stdin(),
                )),
                Some(path) => {
                    let file = File::open(path)
                        .map_err(|e| CliError::io(format!("failed to open input `{path}`: {e}")))?;
                    Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
                }
            };
            let (hashing_raw, raw_handle) = SharedHashingBufReader::new(raw_reader);
            let slot = new_gzip_error_slot();
            let max_bytes = limits.max_output_bytes as u64;
            let gz_reader =
                StreamingGzipReader::new(hashing_raw, max_bytes, std::sync::Arc::clone(&slot))
                    .map_err(map_gzip_boundary_err)?;
            let mut buf_gz = BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, gz_reader);

            let mut lazy_out_path: Option<&str> = None;
            let raw_writer: Box<dyn Write + Send> = match output_path {
                None | Some("-") => Box::new(io::stdout()),
                Some(path) => {
                    lazy_out_path = Some(path);
                    Box::new(LazyFileWriter::new(path))
                }
            };
            let mut hashing_writer = BufferedHashingWriter::new(raw_writer);

            let run_res = f(&mut buf_gz, &mut hashing_writer);
            if let Some(gz_err) = take_gzip_error(&slot) {
                return Err(map_gzip_boundary_err(gz_err));
            }
            run_res?;
            // Drain any remaining compressed bytes (e.g. for early-stopping tools
            // such as `seq-detect`) so the trailer/CRC32 is validated and the raw
            // compressed digest covers the full input stream.
            buf_gz
                .get_mut()
                .drain_to_eof()
                .map_err(map_gzip_boundary_err)?;
            drop(buf_gz);
            hashing_writer
                .flush()
                .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
            if let Some(path) = lazy_out_path {
                if !std::path::Path::new(path).exists() {
                    File::create(path).map_err(|e| {
                        CliError::io(format!("failed to create output `{path}`: {e}"))
                    })?;
                }
            }

            let (in_sha256, in_bytes) = raw_handle.snapshot();
            let (out_sha256, out_bytes) = hashing_writer
                .finish()
                .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
            Ok((
                StreamDigest::new(in_sha256, in_bytes),
                StreamDigest::new(out_sha256, out_bytes),
            ))
        }
    }
}

fn verify_single_io<F>(
    input_path: Option<&str>,
    decompress: Option<DecompressCodec>,
    expected_input: &StreamDigest,
    input_field_label: &str,
    limits: &ExecLimits,
    f: F,
) -> Result<StreamDigest, CliError>
where
    F: FnOnce(&mut (dyn io::BufRead + Send), &mut (dyn Write + Send)) -> Result<(), CliError>,
{
    match decompress {
        None => {
            let raw_reader: Box<dyn io::BufRead + Send> = match input_path {
                None | Some("-") => Box::new(BufReader::with_capacity(
                    DEFAULT_IO_BUFFER_BYTES,
                    io::stdin(),
                )),
                Some(path) => {
                    let file = File::open(path)
                        .map_err(|e| CliError::io(format!("failed to open input `{path}`: {e}")))?;
                    Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
                }
            };
            let mut hashing_reader = HashingBufReader::new(raw_reader);
            let mut hashing_sink = BufferedHashingWriter::new(io::sink());

            let run_res = f(&mut hashing_reader, &mut hashing_sink);
            let drain_res = hashing_reader.drain_to_eof();
            let (in_sha256, in_bytes) = hashing_reader.finish();
            let observed_input = StreamDigest::new(in_sha256, in_bytes);

            if drain_res.is_ok() && observed_input != *expected_input {
                return Err(digest_mismatch_error(
                    input_field_label,
                    expected_input,
                    &observed_input,
                ));
            }
            run_res?;
            drain_res
                .map_err(|e| CliError::io(format!("failed to finish hashing input stream: {e}")))?;
            if observed_input != *expected_input {
                return Err(digest_mismatch_error(
                    input_field_label,
                    expected_input,
                    &observed_input,
                ));
            }
            let (out_sha256, out_bytes) = hashing_sink
                .finish()
                .map_err(|e| CliError::io(format!("failed to flush verification sink: {e}")))?;
            Ok(StreamDigest::new(out_sha256, out_bytes))
        }
        Some(DecompressCodec::Gzip) => {
            let raw_reader: Box<dyn io::BufRead + Send> = match input_path {
                None | Some("-") => Box::new(BufReader::with_capacity(
                    DEFAULT_IO_BUFFER_BYTES,
                    io::stdin(),
                )),
                Some(path) => {
                    let file = File::open(path)
                        .map_err(|e| CliError::io(format!("failed to open input `{path}`: {e}")))?;
                    Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
                }
            };
            let (hashing_raw, raw_handle) = SharedHashingBufReader::new(raw_reader);
            let slot = new_gzip_error_slot();
            let max_bytes = limits.max_output_bytes as u64;
            let mut gz_reader = StreamingGzipReader::new_unprimed(
                hashing_raw,
                max_bytes,
                std::sync::Arc::clone(&slot),
            );
            let prime_res = gz_reader.prime().map_err(map_gzip_boundary_err);
            let mut hashing_sink = BufferedHashingWriter::new(io::sink());

            let (run_res, gz_err_res, drain_raw_res) = if let Err(prime_err) = prime_res {
                let drain_raw_res = gz_reader.drain_raw_to_eof();
                drop(gz_reader);
                (Ok(()), Err(prime_err), drain_raw_res)
            } else {
                let mut buf_gz = BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, gz_reader);
                let run_res = f(&mut buf_gz, &mut hashing_sink);
                let gz_err_res = if let Some(gz_err) = take_gzip_error(&slot) {
                    Err(map_gzip_boundary_err(gz_err))
                } else if run_res.is_ok() {
                    buf_gz
                        .get_mut()
                        .drain_to_eof()
                        .map_err(map_gzip_boundary_err)
                } else {
                    Ok(())
                };
                let drain_raw_res = buf_gz.get_mut().drain_raw_to_eof();
                drop(buf_gz);
                (run_res, gz_err_res, drain_raw_res)
            };

            let (sha256, bytes) = raw_handle.snapshot();
            let observed_raw = StreamDigest::new(sha256, bytes);

            if drain_raw_res.is_ok() && observed_raw != *expected_input {
                return Err(digest_mismatch_error(
                    input_field_label,
                    expected_input,
                    &observed_raw,
                ));
            }
            gz_err_res?;
            run_res?;
            drain_raw_res.map_err(|e| {
                CliError::io(format!("failed to finish hashing compressed input: {e}"))
            })?;
            if observed_raw != *expected_input {
                return Err(digest_mismatch_error(
                    input_field_label,
                    expected_input,
                    &observed_raw,
                ));
            }

            let (out_sha256, out_bytes) = hashing_sink
                .finish()
                .map_err(|e| CliError::io(format!("failed to flush verification sink: {e}")))?;
            Ok(StreamDigest::new(out_sha256, out_bytes))
        }
    }
}

const SLICE_USAGE: &str = "\
Usage: moonwater slice --input <FILE> --index <BAI|TBI|CSI> --region <CHR[:START-END]> [OPTIONS]

Pure-Rust BGZF random-access region slicer for indexed BAM (.bai/.csi) and
Tabix-indexed (.tbi/.csi) VCF/BED/GFF files (ADR-0017 Pillar 5).

Required options:
  -i, --input <FILE>             Indexed BGZF BAM or Tabix-compressed text file
  -x, --index <FILE>             Binary index (.bai, .tbi, or .csi; auto-detected by magic)
  -r, --region <REGION>          Region (`CHR`, `CHR:POS`, or 1-based inclusive `CHR:START-END`)

Optional flags:
  --no-header                    Omit leading header lines on Tabix slices (matches `tabix <file> <region>`)
  --threads <N|auto>             Parallel BGZF output threads for BAM slices >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)
  -o, --output <FILE>            Output file path (default: stdout, or `-`)
  --max-decompressed-bytes <N>   Execution limit on decompressed bytes (default: 4294967296)
  -h, --help                     Show this help text
";

const FAIDX_USAGE: &str = "\
Usage: moonwater faidx --fasta <FASTA> (--fai <FAI> --region <CHR[:START-END]> | --build-fai) [OPTIONS]

Pure-Rust SAMtools .fai FASTA index builder and O(window)-RAM subsequence
extractor (ADR-0017 Pillar 5).

Required options:
  -f, --fasta <FILE>             Plain-text FASTA file

Mode (choose one):
  --build-fai                    Build and emit canonical 5-column SAMtools .fai index
  --fai <FILE> -r <REGION>       Extract subsequence via explicit .fai (`CHR`, `CHR:POS`, or `CHR:START-END`)

Optional flags:
  --line-width <N>               FASTA sequence wrap width for --region output (default: 60; 0 = unwrapped)
  -o, --output <FILE>            Output file path (default: stdout, or `-`)
  -h, --help                     Show this help text
";

fn map_index_err(err: moonwater_bamio::IndexError) -> CliError {
    if err.is_io() {
        CliError::io(err.to_string())
    } else if err.is_limit() {
        CliError::limit("limit_exceeded", err.to_string())
    } else {
        match err {
            moonwater_bamio::IndexError::InvalidRegion(msg) => CliError::config(msg),
            moonwater_bamio::IndexError::UnknownChrom { .. } => {
                CliError::input("unknown_chrom", err.to_string(), None, None)
            }
            moonwater_bamio::IndexError::InvalidMagic(_) => {
                CliError::input("invalid_index_magic", err.to_string(), None, None)
            }
            moonwater_bamio::IndexError::InvalidBgzf(_) => {
                CliError::input("invalid_bgzf", err.to_string(), None, None)
            }
            other => CliError::input("invalid_index", other.to_string(), None, None),
        }
    }
}

fn cmd_slice(args: &[String]) -> Result<ExitCode, CliError> {
    let mut input_path: Option<String> = None;
    let mut index_path: Option<String> = None;
    let mut region_spec: Option<String> = None;
    let mut include_header = true;
    let mut output_path: Option<String> = None;
    let mut limits = ExecLimits::default();
    let mut threads_spec = ThreadsSpec::Auto;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{SLICE_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "--input" | "-i" => {
                i += 1;
                input_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--input requires a file path"))?
                        .clone(),
                );
            }
            "--index" | "-x" => {
                i += 1;
                index_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--index requires a file path"))?
                        .clone(),
                );
            }
            "--region" | "-r" => {
                i += 1;
                region_spec = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--region requires a region string"))?
                        .clone(),
                );
            }
            "--no-header" => {
                include_header = false;
            }
            "--output" | "-o" => {
                i += 1;
                output_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--output requires a path"))?
                        .clone(),
                );
            }
            "--threads" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--threads requires a positive integer >= 1 or `auto`")
                })?;
                threads_spec = parse_threads_spec(raw).map_err(CliError::config)?;
            }
            "--max-decompressed-bytes" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    CliError::config("--max-decompressed-bytes requires an integer")
                })?;
                limits.max_decompressed_bytes = raw.parse::<u64>().map_err(|_| {
                    CliError::config(format!("invalid --max-decompressed-bytes `{raw}`"))
                })?;
            }
            other => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `slice`"
                )));
            }
        }
        i += 1;
    }

    let input_path = input_path
        .ok_or_else(|| CliError::usage("missing required `--input <FILE>` for `slice`"))?;
    let index_path = index_path
        .ok_or_else(|| CliError::usage("missing required `--index <FILE>` for `slice`"))?;
    let region_spec = region_spec
        .ok_or_else(|| CliError::usage("missing required `--region <REGION>` for `slice`"))?;
    let region = moonwater_seqio::parse_region(&region_spec).map_err(CliError::config)?;

    let idx_bytes = std::fs::read(&index_path)
        .map_err(|e| CliError::io(format!("failed to read index `{index_path}`: {e}")))?;
    let index = moonwater_bamio::GenomicIndex::parse(&idx_bytes).map_err(map_index_err)?;

    let input_file = File::open(&input_path)
        .map_err(|e| CliError::io(format!("failed to open input `{input_path}`: {e}")))?;
    let mut writer: Box<dyn Write> = match output_path.as_deref() {
        None | Some("-") => Box::new(BufWriter::with_capacity(
            DEFAULT_IO_BUFFER_BYTES,
            io::stdout(),
        )),
        Some(path) => {
            let file = File::create(path)
                .map_err(|e| CliError::io(format!("failed to create output `{path}`: {e}")))?;
            Box::new(BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
        }
    };

    let is_tabix = match &index {
        moonwater_bamio::GenomicIndex::Tbi(_) => true,
        moonwater_bamio::GenomicIndex::Csi(csi) => csi.tabix_header.is_some(),
        moonwater_bamio::GenomicIndex::Bai(_) => false,
    };

    if is_tabix {
        moonwater_bamio::slice_tabix_region(
            input_file,
            &index,
            &region.chrom,
            region.span,
            include_header,
            writer.as_mut(),
            limits.max_decompressed_bytes,
        )
        .map_err(map_index_err)?;
    } else {
        limits.threads = resolve_threads(threads_spec, &[input_path.as_str()]);
        let bam_limits = moonwater_bamio::Limits::new(limits.max_decompressed_bytes)
            .with_threads(limits.threads);
        moonwater_bamio::slice_bam_region(
            input_file,
            &index,
            &region.chrom,
            region.span,
            writer.as_mut(),
            &bam_limits,
        )
        .map_err(map_index_err)?;
    }
    writer
        .flush()
        .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
    Ok(ExitCode::from(EXIT_OK))
}

fn cmd_faidx(args: &[String]) -> Result<ExitCode, CliError> {
    let mut fasta_path: Option<String> = None;
    let mut fai_path: Option<String> = None;
    let mut region_spec: Option<String> = None;
    let mut build_fai = false;
    let mut line_width: usize = 60;
    let mut output_path: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{FAIDX_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "--fasta" | "-f" => {
                i += 1;
                fasta_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--fasta requires a file path"))?
                        .clone(),
                );
            }
            "--fai" => {
                i += 1;
                fai_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--fai requires a file path"))?
                        .clone(),
                );
            }
            "--region" | "-r" => {
                i += 1;
                region_spec = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--region requires a region string"))?
                        .clone(),
                );
            }
            "--build-fai" => {
                build_fai = true;
            }
            "--line-width" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--line-width requires an integer"))?;
                line_width = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --line-width `{raw}`")))?;
            }
            "--output" | "-o" => {
                i += 1;
                output_path = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::usage("--output requires a path"))?
                        .clone(),
                );
            }
            other => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `faidx`"
                )));
            }
        }
        i += 1;
    }

    let fasta_path = fasta_path
        .ok_or_else(|| CliError::usage("missing required `--fasta <FILE>` for `faidx`"))?;

    let mut writer: Box<dyn Write> = match output_path.as_deref() {
        None | Some("-") => Box::new(BufWriter::with_capacity(
            DEFAULT_IO_BUFFER_BYTES,
            io::stdout(),
        )),
        Some(path) => {
            let file = File::create(path)
                .map_err(|e| CliError::io(format!("failed to create output `{path}`: {e}")))?;
            Box::new(BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
        }
    };

    let map_fai = |err: moonwater_seqio::FaiError| {
        if err.is_io() {
            CliError::io(err.to_string())
        } else if err.is_limit() {
            CliError::limit("limit_exceeded", err.to_string())
        } else {
            CliError::input("invalid_fai", err.to_string(), None, None)
        }
    };

    if build_fai {
        if region_spec.is_some() {
            return Err(CliError::usage(
                "cannot combine `--build-fai` with `--region`",
            ));
        }
        let fasta_file = File::open(&fasta_path)
            .map_err(|e| CliError::io(format!("failed to open FASTA `{fasta_path}`: {e}")))?;
        let fai = moonwater_seqio::FaiIndex::build(BufReader::with_capacity(
            DEFAULT_IO_BUFFER_BYTES,
            fasta_file,
        ))
        .map_err(map_fai)?;
        fai.write(writer.as_mut()).map_err(map_fai)?;
        writer
            .flush()
            .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
        return Ok(ExitCode::from(EXIT_OK));
    }

    let region_spec = region_spec.ok_or_else(|| {
        CliError::usage("`faidx` requires either `--build-fai` or `--fai <FAI> --region <REGION>`")
    })?;
    let fai_path = fai_path.ok_or_else(|| {
        CliError::usage("`faidx --region` requires explicit `--fai <FILE>` (Constitution Art. 4)")
    })?;
    let region = moonwater_seqio::parse_region(&region_spec).map_err(CliError::config)?;
    let fai_file = File::open(&fai_path)
        .map_err(|e| CliError::io(format!("failed to open FAI `{fai_path}`: {e}")))?;
    let fai = moonwater_seqio::FaiIndex::parse(BufReader::with_capacity(64 * 1024, fai_file))
        .map_err(map_fai)?;
    let entry = fai.get(&region.chrom).ok_or_else(|| {
        CliError::input(
            "unknown_chrom",
            format!("contig `{}` not found in `.fai` index", region.chrom),
            None,
            None,
        )
    })?;
    let (start0, end0, header_label) = match region.span {
        Some((s, e)) => {
            if s >= entry.length {
                return Err(CliError::input(
                    "out_of_bounds",
                    format!(
                        "region `{region_spec}` start exceeds contig length {}",
                        entry.length
                    ),
                    None,
                    None,
                ));
            }
            let clamped_end = e.min(entry.length);
            (
                s,
                clamped_end,
                format!("{}:{}-{}", entry.name, s + 1, clamped_end),
            )
        }
        None => (0, entry.length, entry.name.clone()),
    };

    let mut fasta_file = File::open(&fasta_path)
        .map_err(|e| CliError::io(format!("failed to open FASTA `{fasta_path}`: {e}")))?;
    let mut seq = Vec::new();
    fai.extract_slice(&mut fasta_file, &entry.name, start0, end0, &mut seq)
        .map_err(map_fai)?;

    writeln!(writer, ">{header_label}")
        .map_err(|e| CliError::io(format!("failed to write header: {e}")))?;
    if line_width == 0 {
        writer
            .write_all(&seq)
            .map_err(|e| CliError::io(format!("failed to write sequence: {e}")))?;
        writer
            .write_all(b"\n")
            .map_err(|e| CliError::io(format!("failed to write newline: {e}")))?;
    } else {
        for chunk in seq.chunks(line_width) {
            writer
                .write_all(chunk)
                .map_err(|e| CliError::io(format!("failed to write sequence: {e}")))?;
            writer
                .write_all(b"\n")
                .map_err(|e| CliError::io(format!("failed to write newline: {e}")))?;
        }
    }
    writer
        .flush()
        .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
    Ok(ExitCode::from(EXIT_OK))
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let (error_format, filtered) = extract_error_format(&raw_args);
    let result = filtered.and_then(|args| run_main(&args, error_format));
    match result {
        Ok(code) => code,
        Err(err) => {
            match error_format {
                ErrorFormat::Json => eprintln!("{}", err.to_json()),
                ErrorFormat::Text => eprintln!("{}", err.to_text()),
            }
            ExitCode::from(err.exit_code)
        }
    }
}
