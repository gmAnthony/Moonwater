//! Official zero-network, zero-dependency Model Context Protocol (MCP) stdio server
//! (`moonwater mcp`).
//!
//! Exposes catalog discovery, recipe validation and wave planning, sandboxed
//! microtool and recipe execution with ADR-0008 SHA-256 provenance receipts,
//! offline receipt verification, PHI-safe reproducer redaction, offline tool
//! vendoring, and local recipe compilation over pure JSON-RPC 2.0 stdio
//! (newline-delimited or LSP `Content-Length` framing).
//!
//! Zero external dependencies, `#![forbid(unsafe_code)]`, strictly offline, and
//! portable across native targets and `wasm32-wasip1`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Cursor, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use crate::compile_recipe::{compile_recipe_str, CompileOptions, CompileProfile, CompileTarget};
use crate::doctor;
use crate::json::{parse_json, write_json_string, JsonValue};
use crate::receipt::{
    canonical_recipe_sha256, digest_mismatch_error, parse_receipt, recipe_hash_mismatch_error,
    recipe_identity_mismatch_error, Receipt, ReceiptDecompress, ReceiptKind, StreamDigest,
    VerificationReport,
};
use crate::registry::{
    check_recipe, find_tool, list_tools_json, plan_recipe_waves, run_bed_nuc_indexed, run_recipe,
    run_recipe_multi, run_recipe_named_outputs, run_tool, run_tool_multi, run_tool_variadic,
    run_vcf_normalize_indexed, tool_input_port_specs, tool_input_ports, validate_tool_config,
    validated_recipe_json, CliError, ExecLimits, RecipeEdgeFlowKind, RecipeInputStreams,
    ValidatedRecipe, EXIT_OK,
};
use crate::sha256::{
    hash_reader, hex_digest, BufferedHashingWriter, HashingBufReader, Sha256,
    SharedHashingBufReader, DEFAULT_IO_BUFFER_BYTES,
};
use crate::vendor;

/// Default maximum inline UTF-8/binary preview returned in MCP tool outputs (1 MiB).
pub const DEFAULT_MAX_INLINE_BYTES: usize = 1_048_576;
/// Minimum allowed `--max-inline-bytes`.
pub const MIN_MAX_INLINE_BYTES: usize = 1;
/// Maximum allowed `--max-inline-bytes` (16 MiB).
pub const MAX_MAX_INLINE_BYTES: usize = 16_777_216;
/// Maximum inbound JSON-RPC message payload size (16 MiB).
pub const MAX_REQUEST_BYTES: usize = 16_777_216;

const MAX_HEADERS: usize = 64;
const MAX_HEADER_LINE_BYTES: usize = 8_192;
const MAX_JSON_DEPTH: usize = 64;

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";

const RPC_PARSE_ERROR: i64 = -32700;
const RPC_INVALID_REQUEST: i64 = -32600;
const RPC_METHOD_NOT_FOUND: i64 = -32601;
const RPC_INVALID_PARAMS: i64 = -32602;
const RPC_RESOURCE_NOT_FOUND: i64 = -32002;

const SERVER_INSTRUCTIONS: &str = "Moonwater is an offline, zero-network, deterministic bioinformatics toolkit. \
Always discover exact schemas and resolvedDefaults via `moonwater_describe_tool` before running a tool—never guess formats, encodings, or compression codecs (compressed inputs require explicit `decompress: \"gzip\"` or `decompress_ports`). \
Verify ADR-0008 SHA-256 provenance receipts with `moonwater_verify_receipt`. \
Use `moonwater_redact_reproducer` to scrub identifying strings into structural bug reproducers (non-cryptographic; not legal de-identification). \
All tool outputs carry `scientificValidation: \"not-provided\"`.";

const MCP_USAGE: &str = "\
Usage: moonwater mcp [OPTIONS]

Run the official zero-network, zero-dependency Model Context Protocol (MCP)
JSON-RPC 2.0 stdio server.

Framing:
  Auto-detects newline-delimited JSON-RPC 2.0 and LSP `Content-Length:` header
  framing per message, replying in the matching framing mode. stdout carries
  only JSON-RPC 2.0 messages.

Options:
  --root <DIR>               Sandbox all filesystem paths strictly inside <DIR>
  --read-only                Disable file writes, vendoring, and recipe compilation
  --max-inline-bytes <BYTES> Maximum inline output preview bytes (1..=16777216; default: 1048576)
  -h, --help                 Show this help message
";

/// Embedded curated recipe metadata and exact JSON text.
struct EmbeddedRecipe {
    slug: &'static str,
    json: &'static str,
}

const EMBEDDED_RECIPES: &[EmbeddedRecipe] = &[
    EmbeddedRecipe {
        slug: "bam-cat-and-index",
        json: include_str!("../../../recipes/bam-cat-and-index.json"),
    },
    EmbeddedRecipe {
        slug: "bed-merge-and-stats",
        json: include_str!("../../../recipes/bed-merge-and-stats.json"),
    },
    EmbeddedRecipe {
        slug: "clinical-panel-bam-vcf-qc",
        json: include_str!("../../../recipes/clinical-panel-bam-vcf-qc.json"),
    },
    EmbeddedRecipe {
        slug: "clinical-panel-vcf-qc",
        json: include_str!("../../../recipes/clinical-panel-vcf-qc.json"),
    },
    EmbeddedRecipe {
        slug: "fastq-qc-bundle",
        json: include_str!("../../../recipes/fastq-qc-bundle.json"),
    },
    EmbeddedRecipe {
        slug: "filter-and-kmer",
        json: include_str!("../../../recipes/filter-and-kmer.json"),
    },
    EmbeddedRecipe {
        slug: "filter-and-stats",
        json: include_str!("../../../recipes/filter-and-stats.json"),
    },
    EmbeddedRecipe {
        slug: "filter-revcomp-stats",
        json: include_str!("../../../recipes/filter-revcomp-stats.json"),
    },
    EmbeddedRecipe {
        slug: "gff-exon-panel-vcf-stats",
        json: include_str!("../../../recipes/gff-exon-panel-vcf-stats.json"),
    },
    EmbeddedRecipe {
        slug: "harmonized-window-gc-profile",
        json: include_str!("../../../recipes/harmonized-window-gc-profile.json"),
    },
    EmbeddedRecipe {
        slug: "nanopore-intraoperative-methylation-step",
        json: include_str!("../../../recipes/nanopore-intraoperative-methylation-step.json"),
    },
    EmbeddedRecipe {
        slug: "nanopore-methylation-probe-prep",
        json: include_str!("../../../recipes/nanopore-methylation-probe-prep.json"),
    },
    EmbeddedRecipe {
        slug: "nanopore-methylation-to-mlp-infer",
        json: include_str!("../../../recipes/nanopore-methylation-to-mlp-infer.json"),
    },
    EmbeddedRecipe {
        slug: "nanopore-multimodal-bam-prep",
        json: include_str!("../../../recipes/nanopore-multimodal-bam-prep.json"),
    },
    EmbeddedRecipe {
        slug: "rna-chimeric-fusion-candidates",
        json: include_str!("../../../recipes/rna-chimeric-fusion-candidates.json"),
    },
    EmbeddedRecipe {
        slug: "somatic-panel-tumor-normal-qc",
        json: include_str!("../../../recipes/somatic-panel-tumor-normal-qc.json"),
    },
    EmbeddedRecipe {
        slug: "vcf-filter-and-stats",
        json: include_str!("../../../recipes/vcf-filter-and-stats.json"),
    },
];

/// Configuration controlling sandboxing and inline limits for `moonwater mcp`.
#[derive(Debug, Clone)]
pub struct McpOptions {
    /// Optional sandbox root directory; all path arguments must resolve strictly inside it.
    pub root_dir: Option<PathBuf>,
    /// Disable filesystem writes (`output_path`, `receipt_path`, vendoring, compile-recipe).
    pub read_only: bool,
    /// Maximum output bytes echoed inline in tool responses (`1..=16_777_216`).
    pub max_inline_bytes: usize,
}

impl Default for McpOptions {
    fn default() -> Self {
        Self {
            root_dir: None,
            read_only: false,
            max_inline_bytes: DEFAULT_MAX_INLINE_BYTES,
        }
    }
}

/// Entrypoint for `moonwater mcp ...`.
pub fn cmd_mcp(args: &[String]) -> Result<ExitCode, CliError> {
    let mut opts = McpOptions::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{MCP_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "--root" => {
                i += 1;
                let dir = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--root requires a directory path"))?;
                if dir.is_empty() {
                    return Err(CliError::usage("--root path must be non-empty"));
                }
                if opts.root_dir.is_some() {
                    return Err(CliError::usage("duplicate `--root` option"));
                }
                opts.root_dir = Some(canonicalize_root(Path::new(dir))?);
            }
            "--read-only" => {
                opts.read_only = true;
            }
            "--max-inline-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::config("--max-inline-bytes requires an integer"))?;
                let parsed = raw
                    .parse::<usize>()
                    .map_err(|_| CliError::config(format!("invalid --max-inline-bytes `{raw}`")))?;
                validate_max_inline_bytes(parsed)?;
                opts.max_inline_bytes = parsed;
            }
            other => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `mcp`"
                )));
            }
        }
        i += 1;
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, stdin.lock());
    let writer = BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, stdout.lock());
    run_mcp_session(reader, writer, &opts)?;
    Ok(ExitCode::from(EXIT_OK))
}

fn validate_max_inline_bytes(value: usize) -> Result<(), CliError> {
    if !(MIN_MAX_INLINE_BYTES..=MAX_MAX_INLINE_BYTES).contains(&value) {
        return Err(CliError::config(format!(
            "--max-inline-bytes must be in {MIN_MAX_INLINE_BYTES}..={MAX_MAX_INLINE_BYTES}"
        )));
    }
    Ok(())
}

fn canonicalize_root(path: &Path) -> Result<PathBuf, CliError> {
    let canonical = fs::canonicalize(path)
        .map_err(|e| CliError::config_kind("sandbox_violation", format!("invalid --root: {e}")))?;
    let meta = fs::metadata(&canonical)
        .map_err(|e| CliError::config_kind("sandbox_violation", format!("invalid --root: {e}")))?;
    if !meta.is_dir() {
        return Err(CliError::config_kind(
            "sandbox_violation",
            "--root must be an existing directory",
        ));
    }
    Ok(canonical)
}

#[derive(Debug, Clone)]
struct SessionContext {
    canonical_root: Option<PathBuf>,
    read_only: bool,
    max_inline_bytes: usize,
}

impl SessionContext {
    fn from_options(opts: &McpOptions) -> Result<Self, CliError> {
        validate_max_inline_bytes(opts.max_inline_bytes)?;
        let canonical_root = match opts.root_dir.as_deref() {
            Some(dir) => Some(canonicalize_root(dir)?),
            None => None,
        };
        Ok(Self {
            canonical_root,
            read_only: opts.read_only,
            max_inline_bytes: opts.max_inline_bytes,
        })
    }

    fn require_writable(&self, op: &str) -> Result<(), CliError> {
        if self.read_only {
            return Err(CliError::config_kind(
                "read_only_mode",
                format!("{op} is disabled in --read-only mode"),
            ));
        }
        Ok(())
    }

    /// Resolve `raw_path` relative to `--root` (when configured) and guarantee that
    /// the resolved path (including existing symlinks and non-existent children)
    /// stays strictly inside `--root`.
    fn resolve_path(&self, raw_path: &str) -> Result<PathBuf, CliError> {
        if raw_path.is_empty() {
            return Err(CliError::usage("path must be non-empty"));
        }
        if raw_path.contains('\0') {
            return Err(CliError::config_kind(
                "sandbox_violation",
                "path contains NUL byte",
            ));
        }
        let Some(ref root) = self.canonical_root else {
            return Ok(PathBuf::from(raw_path));
        };

        let raw = Path::new(raw_path);
        let candidate = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            root.join(raw)
        };

        // Fast path: existing path (symlink target resolved by the OS).
        if let Ok(canon) = fs::canonicalize(&candidate) {
            if !canon.starts_with(root) {
                return Err(CliError::config_kind(
                    "sandbox_violation",
                    "path escapes configured --root sandbox",
                ));
            }
            return Ok(canon);
        }

        // Fail closed on dangling symlinks directly at `candidate`.
        if fs::symlink_metadata(&candidate).is_ok() {
            return Err(CliError::config_kind(
                "sandbox_violation",
                "path resolves to a dangling or unresolvable symlink inside --root sandbox",
            ));
        }

        // Walk upward until we reach an existing ancestor directory, preserving
        // non-existent trailing components for lexical validation.
        let mut cursor = candidate;
        let mut tail_owned: Vec<std::ffi::OsString> = Vec::new();
        let mut saw_parent_dir = false;

        let canon_ancestor = loop {
            if let Ok(canon) = fs::canonicalize(&cursor) {
                break canon;
            }
            if fs::symlink_metadata(&cursor).is_ok() {
                return Err(CliError::config_kind(
                    "sandbox_violation",
                    "ancestor path resolves to a dangling or unresolvable symlink",
                ));
            }
            let mut comps = cursor.components();
            let Some(last) = comps.next_back() else {
                return Err(CliError::config_kind(
                    "sandbox_violation",
                    "path escapes configured --root sandbox",
                ));
            };
            match last {
                Component::Normal(seg) => {
                    tail_owned.push(seg.to_os_string());
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    saw_parent_dir = true;
                }
                Component::RootDir | Component::Prefix(_) => {
                    return Err(CliError::config_kind(
                        "sandbox_violation",
                        "path escapes configured --root sandbox",
                    ));
                }
            }
            cursor = comps.as_path().to_path_buf();
        };

        if saw_parent_dir {
            return Err(CliError::config_kind(
                "sandbox_violation",
                "non-existent path with `..` traversal escapes or is ambiguous under --root sandbox",
            ));
        }
        if !canon_ancestor.starts_with(root) {
            return Err(CliError::config_kind(
                "sandbox_violation",
                "path escapes configured --root sandbox",
            ));
        }

        let mut resolved = canon_ancestor;
        for seg in tail_owned.into_iter().rev() {
            resolved.push(seg);
        }
        if !resolved.starts_with(root) {
            return Err(CliError::config_kind(
                "sandbox_violation",
                "path escapes configured --root sandbox",
            ));
        }
        Ok(resolved)
    }

    fn resolve_vendor_destination(
        &self,
        out_dir: &Path,
        tool: &vendor::VendorTool,
    ) -> Result<(), CliError> {
        if self.canonical_root.is_none() {
            return Ok(());
        }
        for rel in vendor::vendor_file_paths(tool) {
            let joined = out_dir.join(rel);
            let joined_str = joined.to_str().ok_or_else(|| {
                CliError::config_kind("sandbox_violation", "non-UTF-8 destination path")
            })?;
            let _ = self.resolve_path(joined_str)?;
        }
        Ok(())
    }
}

/// Framing mode detected for an inbound MCP stdio message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    Newline,
    ContentLength,
}

enum ReadFrame {
    Eof,
    Message {
        framing: Framing,
        payload: String,
    },
    Error {
        framing: Framing,
        code: i64,
        message: &'static str,
        fatal: bool,
    },
}

fn read_line_bounded<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<(Vec<u8>, bool)>> {
    let mut out = Vec::new();
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return if out.is_empty() {
                Ok(None)
            } else {
                Ok(Some((out, false)))
            };
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if out.len().saturating_add(take) > max_bytes {
                reader.consume(take);
                return Ok(Some((Vec::new(), true)));
            }
            out.extend_from_slice(&buf[..take]);
            reader.consume(take);
            return Ok(Some((out, false)));
        }
        let len = buf.len();
        if out.len().saturating_add(len) > max_bytes {
            reader.consume(len);
            // Drain remainder of oversized line so framing can recover when possible.
            loop {
                let more = reader.fill_buf()?;
                if more.is_empty() {
                    return Ok(Some((Vec::new(), true)));
                }
                if let Some(nl) = more.iter().position(|&b| b == b'\n') {
                    reader.consume(nl + 1);
                    return Ok(Some((Vec::new(), true)));
                }
                let n = more.len();
                reader.consume(n);
            }
        }
        out.extend_from_slice(buf);
        reader.consume(len);
    }
}

fn trim_crlf(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

fn is_content_length_header(line: &[u8]) -> Option<&[u8]> {
    let colon = line.iter().position(|&b| b == b':')?;
    let name = line[..colon].trim_ascii();
    if name.eq_ignore_ascii_case(b"content-length") {
        Some(line[colon + 1..].trim_ascii())
    } else {
        None
    }
}

fn is_header_prefix(line: &[u8]) -> bool {
    let trimmed = line.trim_ascii_start();
    if trimmed.is_empty() || trimmed.starts_with(b"{") || trimmed.starts_with(b"[") {
        return false;
    }
    let Some(colon) = trimmed.iter().position(|&b| b == b':') else {
        return false;
    };
    let name = &trimmed[..colon];
    !name.is_empty() && name.eq_ignore_ascii_case(b"content-length")
}

fn read_frame<R: BufRead>(reader: &mut R) -> Result<ReadFrame, CliError> {
    let first_line = loop {
        match read_line_bounded(reader, MAX_REQUEST_BYTES)
            .map_err(|e| CliError::io(format!("failed reading MCP input: {e}")))?
        {
            None => return Ok(ReadFrame::Eof),
            Some((_, true)) => {
                return Ok(ReadFrame::Error {
                    framing: Framing::Newline,
                    code: RPC_INVALID_REQUEST,
                    message: "request exceeds maximum message size of 16 MiB",
                    fatal: false,
                });
            }
            Some((line, false)) => {
                if trim_crlf(&line).iter().all(|b| b.is_ascii_whitespace()) {
                    continue;
                }
                break line;
            }
        }
    };

    let first_trimmed = trim_crlf(&first_line);
    if is_header_prefix(first_trimmed) {
        let mut content_length: Option<usize> = None;
        let mut header_count = 0usize;
        let mut current = first_trimmed.to_vec();
        let mut bad_header: Option<(i64, &'static str)> = None;

        loop {
            if current.is_empty() {
                break;
            }
            header_count += 1;
            if header_count > MAX_HEADERS || current.len() > MAX_HEADER_LINE_BYTES {
                bad_header = Some((RPC_INVALID_REQUEST, "invalid or excessive MCP headers"));
            } else if let Some(val_bytes) = is_content_length_header(&current) {
                match std::str::from_utf8(val_bytes)
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
                {
                    Some(n) => {
                        if let Some(prev) = content_length {
                            if prev != n {
                                bad_header = Some((
                                    RPC_INVALID_REQUEST,
                                    "conflicting Content-Length headers",
                                ));
                            }
                        } else {
                            content_length = Some(n);
                        }
                    }
                    None => {
                        bad_header = Some((RPC_PARSE_ERROR, "invalid Content-Length header value"));
                    }
                }
            }

            match read_line_bounded(reader, MAX_HEADER_LINE_BYTES)
                .map_err(|e| CliError::io(format!("failed reading MCP header: {e}")))?
            {
                None => {
                    return Ok(ReadFrame::Error {
                        framing: Framing::ContentLength,
                        code: RPC_PARSE_ERROR,
                        message: "unexpected EOF while reading MCP headers",
                        fatal: true,
                    });
                }
                Some((_, true)) => {
                    bad_header = Some((RPC_INVALID_REQUEST, "MCP header line too long"));
                    current.clear();
                    continue;
                }
                Some((next, false)) => {
                    current = trim_crlf(&next).to_vec();
                }
            }
        }

        if let Some((code, msg)) = bad_header {
            return Ok(ReadFrame::Error {
                framing: Framing::ContentLength,
                code,
                message: msg,
                fatal: true,
            });
        }
        let Some(len) = content_length else {
            return Ok(ReadFrame::Error {
                framing: Framing::ContentLength,
                code: RPC_INVALID_REQUEST,
                message: "missing Content-Length header",
                fatal: true,
            });
        };
        if len > MAX_REQUEST_BYTES {
            return Ok(ReadFrame::Error {
                framing: Framing::ContentLength,
                code: RPC_INVALID_REQUEST,
                message: "Content-Length exceeds maximum message size of 16 MiB",
                fatal: true,
            });
        }

        let mut payload = vec![0u8; len];
        if reader.read_exact(&mut payload).is_err() {
            return Ok(ReadFrame::Error {
                framing: Framing::ContentLength,
                code: RPC_PARSE_ERROR,
                message: "unexpected EOF while reading Content-Length body",
                fatal: true,
            });
        }
        return match String::from_utf8(payload) {
            Ok(text) => Ok(ReadFrame::Message {
                framing: Framing::ContentLength,
                payload: text,
            }),
            Err(_) => Ok(ReadFrame::Error {
                framing: Framing::ContentLength,
                code: RPC_PARSE_ERROR,
                message: "MCP message body is not valid UTF-8",
                fatal: false,
            }),
        };
    }

    match std::str::from_utf8(first_trimmed) {
        Ok(text) => Ok(ReadFrame::Message {
            framing: Framing::Newline,
            payload: text.to_string(),
        }),
        Err(_) => Ok(ReadFrame::Error {
            framing: Framing::Newline,
            code: RPC_PARSE_ERROR,
            message: "MCP message line is not valid UTF-8",
            fatal: false,
        }),
    }
}

fn write_frame<W: Write>(
    writer: &mut W,
    framing: Framing,
    json_body: &str,
) -> Result<(), CliError> {
    match framing {
        Framing::Newline => writer
            .write_all(json_body.as_bytes())
            .and_then(|()| writer.write_all(b"\n"))
            .and_then(|()| writer.flush())
            .map_err(|e| CliError::io(format!("failed writing MCP response: {e}"))),
        Framing::ContentLength => {
            let header = format!("Content-Length: {}\r\n\r\n", json_body.len());
            writer
                .write_all(header.as_bytes())
                .and_then(|()| writer.write_all(json_body.as_bytes()))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed writing MCP response: {e}")))
        }
    }
}

/// Run an interactive MCP JSON-RPC 2.0 session over arbitrary `BufRead`/`Write` streams.
///
/// Portable across native targets and `wasm32-wasip1` (no process spawning).
pub fn run_mcp_session<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    opts: &McpOptions,
) -> Result<(), CliError> {
    let ctx = SessionContext::from_options(opts)?;

    loop {
        match read_frame(&mut reader)? {
            ReadFrame::Eof => break,
            ReadFrame::Error {
                framing,
                code,
                message,
                fatal,
            } => {
                let err_json = rpc_error_json(&RpcValue::Null, code, message, None);
                write_frame(&mut writer, framing, &err_json)?;
                if fatal {
                    break;
                }
            }
            ReadFrame::Message { framing, payload } => {
                if let Some(reply) = handle_rpc_message(&payload, &ctx) {
                    write_frame(&mut writer, framing, &reply)?;
                }
            }
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal RFC 8259 JSON parser preserving raw numeric tokens (so floating-point
// config values pass straight into tool validators for ADR-0010 schema errors)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum RpcValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<RpcValue>),
    Object(BTreeMap<String, RpcValue>),
}

impl RpcValue {
    fn as_object(&self) -> Option<&BTreeMap<String, RpcValue>> {
        match self {
            RpcValue::Object(map) => Some(map),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            RpcValue::String(s) => Some(s),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            RpcValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            RpcValue::Number(raw) => raw.parse::<i64>().ok(),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            RpcValue::Number(raw) => raw.parse::<u64>().ok(),
            _ => None,
        }
    }

    fn as_usize(&self) -> Option<usize> {
        match self {
            RpcValue::Number(raw) => raw.parse::<usize>().ok(),
            _ => None,
        }
    }

    fn to_raw_json(&self) -> String {
        let mut out = String::new();
        self.write_raw(&mut out);
        out
    }

    fn write_raw(&self, out: &mut String) {
        match self {
            RpcValue::Null => out.push_str("null"),
            RpcValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            RpcValue::Number(raw) => out.push_str(raw),
            RpcValue::String(s) => write_json_string(s, out),
            RpcValue::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_raw(out);
                }
                out.push(']');
            }
            RpcValue::Object(map) => {
                out.push('{');
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json_string(k, out);
                    out.push(':');
                    v.write_raw(out);
                }
                out.push('}');
            }
        }
    }
}

fn parse_rpc_json(text: &str) -> Result<RpcValue, String> {
    let mut parser = RpcJsonParser { s: text, i: 0 };
    parser.skip_ws();
    let val = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.i != parser.s.len() {
        return Err("unexpected trailing data after JSON value".to_string());
    }
    Ok(val)
}

struct RpcJsonParser<'a> {
    s: &'a str,
    i: usize,
}

impl RpcJsonParser<'_> {
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.i += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.bump();
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<RpcValue, String> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON nesting exceeds maximum depth".to_string());
        }
        self.skip_ws();
        match self.peek() {
            Some('{') => self.parse_object(depth + 1),
            Some('[') => self.parse_array(depth + 1),
            Some('"') => self.parse_string().map(RpcValue::String),
            Some('t') => self.expect_literal("true").map(|()| RpcValue::Bool(true)),
            Some('f') => self.expect_literal("false").map(|()| RpcValue::Bool(false)),
            Some('n') => self.expect_literal("null").map(|()| RpcValue::Null),
            Some('-' | '0'..='9') => self.parse_number().map(RpcValue::Number),
            Some(_) => Err("unexpected JSON token".to_string()),
            None => Err("unexpected end of JSON input".to_string()),
        }
    }

    fn expect_literal(&mut self, lit: &str) -> Result<(), String> {
        if self.s[self.i..].starts_with(lit) {
            self.i += lit.len();
            Ok(())
        } else {
            Err(format!("expected `{lit}`"))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<RpcValue, String> {
        self.bump(); // '{'
        self.skip_ws();
        let mut map = BTreeMap::new();
        if self.peek() == Some('}') {
            self.bump();
            return Ok(RpcValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            if map.contains_key(&key) {
                return Err("duplicate JSON object key".to_string());
            }
            self.skip_ws();
            if self.bump() != Some(':') {
                return Err("expected `:` in JSON object".to_string());
            }
            let val = self.parse_value(depth)?;
            map.insert(key, val);
            self.skip_ws();
            match self.bump() {
                Some(',') => continue,
                Some('}') => return Ok(RpcValue::Object(map)),
                _ => return Err("expected `,` or `}` in JSON object".to_string()),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<RpcValue, String> {
        self.bump(); // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(']') {
            self.bump();
            return Ok(RpcValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.bump() {
                Some(',') => continue,
                Some(']') => return Ok(RpcValue::Array(items)),
                _ => return Err("expected `,` or `]` in JSON array".to_string()),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let hex = self
            .s
            .get(self.i..self.i + 4)
            .ok_or("truncated \\uXXXX escape")?;
        if !hex.is_ascii() {
            return Err("invalid \\uXXXX escape".to_string());
        }
        let code = u16::from_str_radix(hex, 16).map_err(|_| "invalid \\uXXXX escape")?;
        self.i += 4;
        Ok(code)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.bump() != Some('"') {
            return Err("expected JSON string".to_string());
        }
        let mut out = String::new();
        loop {
            match self.bump() {
                Some('"') => return Ok(out),
                Some('\\') => {
                    let esc = self.bump().ok_or("unterminated JSON escape")?;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let first = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&first) {
                                if !self.s[self.i..].starts_with("\\u") {
                                    return Err("unpaired UTF-16 high surrogate".to_string());
                                }
                                self.i += 2;
                                let second = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&second) {
                                    return Err("invalid UTF-16 low surrogate".to_string());
                                }
                                let codepoint = 0x10000
                                    + (((u32::from(first) - 0xD800) << 10)
                                        | (u32::from(second) - 0xDC00));
                                let ch = char::from_u32(codepoint)
                                    .ok_or("invalid surrogate scalar value")?;
                                out.push(ch);
                            } else if (0xDC00..=0xDFFF).contains(&first) {
                                return Err("unpaired UTF-16 low surrogate".to_string());
                            } else {
                                let ch = char::from_u32(u32::from(first))
                                    .ok_or("unsupported Unicode scalar")?;
                                out.push(ch);
                            }
                        }
                        _ => return Err("unsupported JSON escape".to_string()),
                    }
                }
                Some(ch) if (ch as u32) < 0x20 => {
                    return Err("unescaped control character in JSON string".to_string());
                }
                Some(ch) => out.push(ch),
                None => return Err("unterminated JSON string".to_string()),
            }
        }
    }

    fn parse_number(&mut self) -> Result<String, String> {
        let start = self.i;
        if self.peek() == Some('-') {
            self.bump();
        }
        match self.peek() {
            Some('0') => {
                self.bump();
                if matches!(self.peek(), Some('0'..='9')) {
                    return Err("leading zeros are not valid JSON numbers".to_string());
                }
            }
            Some('1'..='9') => {
                while matches!(self.peek(), Some('0'..='9')) {
                    self.bump();
                }
            }
            _ => return Err("expected digit in JSON number".to_string()),
        }
        if self.peek() == Some('.') {
            self.bump();
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err("expected digit after decimal point".to_string());
            }
            while matches!(self.peek(), Some('0'..='9')) {
                self.bump();
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err("expected digit in JSON exponent".to_string());
            }
            while matches!(self.peek(), Some('0'..='9')) {
                self.bump();
            }
        }
        Ok(self.s[start..self.i].to_string())
    }
}

// ---------------------------------------------------------------------------
// JSON-RPC 2.0 response builders
// ---------------------------------------------------------------------------

fn rpc_result_json(id: &RpcValue, result_raw_json: &str) -> String {
    let mut out = String::with_capacity(result_raw_json.len() + 64);
    out.push_str(r#"{"id":"#);
    id.write_raw(&mut out);
    out.push_str(r#","jsonrpc":"2.0","result":"#);
    out.push_str(result_raw_json);
    out.push('}');
    out
}

fn rpc_error_json(id: &RpcValue, code: i64, message: &str, data_raw_json: Option<&str>) -> String {
    let mut out = String::with_capacity(message.len() + 96);
    out.push_str(r#"{"error":{"code":"#);
    let _ = write!(out, "{code}");
    if let Some(data) = data_raw_json {
        out.push_str(r#","data":"#);
        out.push_str(data);
    }
    out.push_str(r#","message":"#);
    write_json_string(message, &mut out);
    out.push_str(r#"},"id":"#);
    id.write_raw(&mut out);
    out.push_str(r#","jsonrpc":"2.0"}"#);
    out
}

fn tool_success_json(structured_json: &str) -> String {
    let mut out = String::with_capacity(structured_json.len() * 2 + 80);
    out.push_str(r#"{"content":[{"text":"#);
    write_json_string(structured_json, &mut out);
    out.push_str(r#","type":"text"}],"isError":false,"structuredContent":"#);
    out.push_str(structured_json);
    out.push('}');
    out
}

fn tool_error_json(err: &CliError) -> String {
    let err_json = err.to_json();
    let mut out = String::with_capacity(err_json.len() * 2 + 80);
    out.push_str(r#"{"content":[{"text":"#);
    write_json_string(&err_json, &mut out);
    out.push_str(r#","type":"text"}],"isError":true,"structuredContent":"#);
    out.push_str(&err_json);
    out.push('}');
    out
}

// ---------------------------------------------------------------------------
// JSON-RPC 2.0 dispatcher
// ---------------------------------------------------------------------------

fn handle_rpc_message(raw: &str, ctx: &SessionContext) -> Option<String> {
    let parsed = match parse_rpc_json(raw) {
        Ok(val) => val,
        Err(msg) => {
            return Some(rpc_error_json(
                &RpcValue::Null,
                RPC_PARSE_ERROR,
                &format!("parse error: {msg}"),
                None,
            ));
        }
    };

    let Some(obj) = parsed.as_object() else {
        return Some(rpc_error_json(
            &RpcValue::Null,
            RPC_INVALID_REQUEST,
            "invalid request: expected JSON-RPC object",
            None,
        ));
    };

    // Notifications omit `"id"` entirely and must produce zero bytes on stdout.
    let id_opt = obj.get("id");
    let id = id_opt?;
    if !matches!(
        id,
        RpcValue::String(_) | RpcValue::Number(_) | RpcValue::Null
    ) {
        return Some(rpc_error_json(
            &RpcValue::Null,
            RPC_INVALID_REQUEST,
            "invalid request: `id` must be string, number, or null",
            None,
        ));
    }

    if obj.get("jsonrpc").and_then(RpcValue::as_str) != Some("2.0") {
        return Some(rpc_error_json(
            id,
            RPC_INVALID_REQUEST,
            "invalid request: `jsonrpc` must be \"2.0\"",
            None,
        ));
    }

    let Some(method) = obj.get("method").and_then(RpcValue::as_str) else {
        return Some(rpc_error_json(
            id,
            RPC_INVALID_REQUEST,
            "invalid request: missing string `method`",
            None,
        ));
    };
    if method.is_empty() {
        return Some(rpc_error_json(
            id,
            RPC_INVALID_REQUEST,
            "invalid request: `method` must be non-empty",
            None,
        ));
    }

    let empty_params = BTreeMap::new();
    let params = match obj.get("params") {
        None | Some(RpcValue::Null) => &empty_params,
        Some(RpcValue::Object(map)) => map,
        Some(_) => {
            return Some(rpc_error_json(
                id,
                RPC_INVALID_PARAMS,
                "invalid params: expected JSON object",
                None,
            ));
        }
    };

    let response = match method {
        "initialize" => handle_initialize(params),
        "ping" => Ok("{}".to_string()),
        "resources/list" => handle_resources_list(),
        "resources/read" => handle_resources_read(params),
        "tools/list" => Ok(handle_tools_list()),
        "tools/call" => handle_tools_call(params, ctx),
        _ => Err((RPC_METHOD_NOT_FOUND, "method not found".to_string())),
    };

    Some(match response {
        Ok(result_json) => rpc_result_json(id, &result_json),
        Err((code, msg)) => rpc_error_json(id, code, &msg, None),
    })
}

fn handle_initialize(params: &BTreeMap<String, RpcValue>) -> Result<String, (i64, String)> {
    let requested = params
        .get("protocolVersion")
        .and_then(RpcValue::as_str)
        .unwrap_or(DEFAULT_PROTOCOL_VERSION);
    let negotiated = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
        requested
    } else {
        DEFAULT_PROTOCOL_VERSION
    };

    let mut caps = BTreeMap::new();
    let mut resources_cap = BTreeMap::new();
    resources_cap.insert("listChanged".to_string(), JsonValue::Bool(false));
    resources_cap.insert("subscribe".to_string(), JsonValue::Bool(false));
    caps.insert("resources".to_string(), JsonValue::Object(resources_cap));
    let mut tools_cap = BTreeMap::new();
    tools_cap.insert("listChanged".to_string(), JsonValue::Bool(false));
    caps.insert("tools".to_string(), JsonValue::Object(tools_cap));

    let mut server_info = BTreeMap::new();
    server_info.insert(
        "name".to_string(),
        JsonValue::String("moonwater-mcp".to_string()),
    );
    server_info.insert(
        "version".to_string(),
        JsonValue::String(env!("CARGO_PKG_VERSION").to_string()),
    );

    let mut result = BTreeMap::new();
    result.insert("capabilities".to_string(), JsonValue::Object(caps));
    result.insert(
        "instructions".to_string(),
        JsonValue::String(SERVER_INSTRUCTIONS.to_string()),
    );
    result.insert(
        "protocolVersion".to_string(),
        JsonValue::String(negotiated.to_string()),
    );
    result.insert("serverInfo".to_string(), JsonValue::Object(server_info));
    Ok(JsonValue::Object(result).to_canonical_string())
}

// ---------------------------------------------------------------------------
// MCP Resources
// ---------------------------------------------------------------------------

fn handle_resources_list() -> Result<String, (i64, String)> {
    let mut resources = Vec::with_capacity(2 + EMBEDDED_RECIPES.len());

    resources.push(make_resource_entry(
        "moonwater://catalog/tools",
        "Moonwater Tool Catalog",
        "Compact canonical JSON list of all built-in Moonwater microtools, ports, defaults, and Big-O complexity.",
        "application/json",
    ));
    resources.push(make_resource_entry(
        "moonwater://catalog/recipes",
        "Moonwater Curated Recipe Catalog",
        "Canonical JSON summary of all 17 embedded curated Moonwater recipes.",
        "application/json",
    ));

    for entry in EMBEDDED_RECIPES {
        let parsed = parse_json(entry.json).map_err(|e| {
            (
                RPC_RESOURCE_NOT_FOUND,
                format!("embedded recipe error: {e}"),
            )
        })?;
        let obj = parsed.as_object();
        let name = obj
            .and_then(|m| m.get("name"))
            .and_then(JsonValue::as_str)
            .unwrap_or(entry.slug);
        let summary = obj
            .and_then(|m| m.get("summary"))
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        resources.push(make_resource_entry(
            &format!("moonwater://recipes/{}", entry.slug),
            name,
            summary,
            "application/json",
        ));
    }

    let mut out = BTreeMap::new();
    out.insert("resources".to_string(), JsonValue::Array(resources));
    Ok(JsonValue::Object(out).to_canonical_string())
}

fn make_resource_entry(uri: &str, name: &str, description: &str, mime_type: &str) -> JsonValue {
    let mut map = BTreeMap::new();
    map.insert(
        "description".to_string(),
        JsonValue::String(description.to_string()),
    );
    map.insert(
        "mimeType".to_string(),
        JsonValue::String(mime_type.to_string()),
    );
    map.insert("name".to_string(), JsonValue::String(name.to_string()));
    map.insert("uri".to_string(), JsonValue::String(uri.to_string()));
    JsonValue::Object(map)
}

fn handle_resources_read(params: &BTreeMap<String, RpcValue>) -> Result<String, (i64, String)> {
    let Some(uri) = params.get("uri").and_then(RpcValue::as_str) else {
        return Err((
            RPC_INVALID_PARAMS,
            "resources/read requires string `uri`".to_string(),
        ));
    };

    let text = if uri == "moonwater://catalog/tools" {
        list_tools_json().map_err(|e| (RPC_RESOURCE_NOT_FOUND, e.message))?
    } else if uri == "moonwater://catalog/recipes" {
        build_recipes_catalog_json()?
    } else if let Some(tool_spec) = uri.strip_prefix("moonwater://catalog/tool/") {
        if tool_spec.is_empty() {
            return Err((RPC_RESOURCE_NOT_FOUND, "resource not found".to_string()));
        }
        let tool = find_tool(tool_spec)
            .map_err(|_| (RPC_RESOURCE_NOT_FOUND, "resource not found".to_string()))?;
        let parsed = parse_json(tool.manifest_json)
            .map_err(|e| (RPC_RESOURCE_NOT_FOUND, format!("manifest error: {e}")))?;
        parsed.to_canonical_string()
    } else if let Some(recipe_key) = uri.strip_prefix("moonwater://recipes/") {
        if recipe_key.is_empty() {
            return Err((RPC_RESOURCE_NOT_FOUND, "resource not found".to_string()));
        }
        find_embedded_recipe(recipe_key)
            .ok_or_else(|| (RPC_RESOURCE_NOT_FOUND, "resource not found".to_string()))?
            .json
            .trim()
            .to_string()
    } else {
        return Err((RPC_RESOURCE_NOT_FOUND, "resource not found".to_string()));
    };

    let mut item = BTreeMap::new();
    item.insert(
        "mimeType".to_string(),
        JsonValue::String("application/json".to_string()),
    );
    item.insert("text".to_string(), JsonValue::String(text));
    item.insert("uri".to_string(), JsonValue::String(uri.to_string()));

    let mut out = BTreeMap::new();
    out.insert(
        "contents".to_string(),
        JsonValue::Array(vec![JsonValue::Object(item)]),
    );
    Ok(JsonValue::Object(out).to_canonical_string())
}

fn build_recipes_catalog_json() -> Result<String, (i64, String)> {
    let mut items = Vec::with_capacity(EMBEDDED_RECIPES.len());
    for entry in EMBEDDED_RECIPES {
        let parsed = parse_json(entry.json)
            .map_err(|e| (RPC_RESOURCE_NOT_FOUND, format!("recipe parse error: {e}")))?;
        let root = parsed
            .as_object()
            .ok_or_else(|| (RPC_RESOURCE_NOT_FOUND, "recipe root not object".to_string()))?;
        let rref = root
            .get("ref")
            .and_then(JsonValue::as_object)
            .ok_or_else(|| (RPC_RESOURCE_NOT_FOUND, "recipe missing ref".to_string()))?;
        let id = rref
            .get("id")
            .and_then(JsonValue::as_str)
            .unwrap_or(entry.slug);
        let version = rref
            .get("version")
            .and_then(JsonValue::as_str)
            .unwrap_or("0.0.0");
        let name = root
            .get("name")
            .and_then(JsonValue::as_str)
            .unwrap_or(entry.slug);
        let summary = root
            .get("summary")
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        let maturity = root
            .get("maturity")
            .and_then(JsonValue::as_str)
            .unwrap_or("experimental");

        let mut obj = BTreeMap::new();
        obj.insert("id".to_string(), JsonValue::String(id.to_string()));
        obj.insert(
            "maturity".to_string(),
            JsonValue::String(maturity.to_string()),
        );
        obj.insert("name".to_string(), JsonValue::String(name.to_string()));
        obj.insert(
            "summary".to_string(),
            JsonValue::String(summary.to_string()),
        );
        obj.insert(
            "uri".to_string(),
            JsonValue::String(format!("moonwater://recipes/{}", entry.slug)),
        );
        obj.insert(
            "version".to_string(),
            JsonValue::String(version.to_string()),
        );
        items.push(JsonValue::Object(obj));
    }
    Ok(JsonValue::Array(items).to_canonical_string())
}

fn find_embedded_recipe(key: &str) -> Option<&'static EmbeddedRecipe> {
    EMBEDDED_RECIPES.iter().find(|entry| {
        if entry.slug == key {
            return true;
        }
        if let Ok(parsed) = parse_json(entry.json) {
            if let Some(id) = parsed
                .as_object()
                .and_then(|root| root.get("ref"))
                .and_then(JsonValue::as_object)
                .and_then(|rref| rref.get("id"))
                .and_then(JsonValue::as_str)
            {
                return id == key;
            }
        }
        false
    })
}

// ---------------------------------------------------------------------------
// MCP Tools Registry (`tools/list`)
// ---------------------------------------------------------------------------

fn handle_tools_list() -> String {
    let tools = [
        (
            "moonwater_doctor",
            "Run offline, deterministic, privacy-safe self-checks (catalog registry, NIST FIPS 180-4 SHA-256 vectors, and in-memory execution + ADR-0008 receipt round-trip).",
            r#"{"additionalProperties":false,"properties":{},"type":"object"}"#,
        ),
        (
            "moonwater_list_tools",
            "List built-in Moonwater microtools with ports, defaults, Big-O complexity, and dataFlow profiles. Optionally filter by domain and/or maturity.",
            r#"{"additionalProperties":false,"properties":{"domain":{"description":"Optional exact domain filter (e.g. sequence, variants, intervals, alignments, privacy).","type":"string"},"maturity":{"description":"Optional exact maturity filter (released or experimental).","type":"string"}},"type":"object"}"#,
        ),
        (
            "moonwater_describe_tool",
            "Return the complete embedded contract manifest JSON (ports, configSchema, resolvedDefaults, semanticContracts, Big-O, examples) for a microtool.",
            r#"{"additionalProperties":false,"properties":{"tool":{"description":"Tool identifier with optional pinned version (<id> or <id>@<version>).","type":"string"}},"required":["tool"],"type":"object"}"#,
        ),
        (
            "moonwater_check_recipe",
            "Validate a Moonwater recipe's pinned tool versions, configs, DAG topology, and semantic port contracts, returning canonical recipeSha256 and wavePlan.",
            r#"{"additionalProperties":false,"properties":{"recipe":{"description":"Recipe JSON object or raw JSON string."},"recipe_path":{"description":"Path to recipe JSON file (sandboxed inside --root when set).","type":"string"}},"type":"object"}"#,
        ),
        (
            "moonwater_run_tool",
            "Execute a pinned Moonwater microtool with explicit scientific config and optional gzip decompression, returning output digest, bounded inline UTF-8 preview, and optional ADR-0008 SHA-256 receipt.",
            r#"{"additionalProperties":false,"properties":{"config":{"description":"Exact scientific config JSON object or raw JSON string (default {})."},"decompress":{"description":"Explicit opt-in decompression for single-input tools (gzip).","enum":["gzip"],"type":"string"},"decompress_ports":{"additionalProperties":{"enum":["gzip"],"type":"string"},"description":"Per-port explicit opt-in gzip decompression map.","type":"object"},"emit_receipt":{"description":"Include ADR-0008 SHA-256 receipt in response (default true).","type":"boolean"},"input_base64":{"description":"Inline base64 input bytes for single-input tools (e.g. small .gz or .bam).","type":"string"},"input_path":{"description":"Input file path for single-input tools (sandboxed inside --root when set).","type":"string"},"input_ports":{"additionalProperties":{"description":"Port binding: file path string, object with exactly one of {path}, {utf8}, or {base64}, or an ordered array of such sources for variadic ports (ADR-0026)."},"description":"Named input port bindings for multi-input, variadic, or single-input tools.","type":"object"},"input_utf8":{"description":"Inline UTF-8 input content for single-input tools.","type":"string"},"limits":{"additionalProperties":false,"description":"Optional execution resource limits (never alter scientific output).","properties":{"maxDecompressedBytes":{"type":"integer"},"maxDistinctKmers":{"type":"integer"},"maxInputBytes":{"type":"integer"},"maxLeadingEmptyLines":{"type":"integer"},"maxLineBytes":{"type":"integer"},"maxOutputBytes":{"type":"integer"},"maxRecordBytes":{"type":"integer"},"maxRecords":{"type":"integer"},"threads":{"minimum":1,"type":"integer"}},"type":"object"},"output_path":{"description":"Optional destination file path (disabled in --read-only mode).","type":"string"},"receipt_path":{"description":"Optional ADR-0008 receipt JSON output path (disabled in --read-only mode).","type":"string"},"reference_fai_path":{"description":"Optional SAMtools .fai index for indexed vcf-normalize or bed-nuc execution (requires reference port bound to a path).","type":"string"},"tool":{"description":"Tool identifier (<id> or <id>@<version>).","type":"string"}},"required":["tool"],"type":"object"}"#,
        ),
        (
            "moonwater_run_recipe",
            "Validate and execute a single-input, fan-out, multi-port, variadic, or named-output DAG recipe in-process, returning output digest(s), bounded inline UTF-8 preview, and optional ADR-0008 SHA-256 receipt.",
            r#"{"additionalProperties":false,"properties":{"decompress":{"description":"Explicit opt-in decompression for single-input recipes (gzip).","enum":["gzip"],"type":"string"},"decompress_ports":{"additionalProperties":{"enum":["gzip"],"type":"string"},"description":"Per-port explicit opt-in gzip decompression map.","type":"object"},"emit_receipt":{"description":"Include ADR-0008 SHA-256 receipt in response (default true).","type":"boolean"},"input_base64":{"description":"Inline base64 input bytes for single-input recipes.","type":"string"},"input_path":{"description":"Input file path for single-input recipes.","type":"string"},"input_ports":{"additionalProperties":{"description":"Port binding: file path string, object with exactly one of {path}, {utf8}, or {base64}, or an ordered array of such sources for variadic ports (ADR-0026)."},"description":"Named input port bindings for multi-input or variadic recipes.","type":"object"},"input_utf8":{"description":"Inline UTF-8 input content for single-input recipes.","type":"string"},"limits":{"additionalProperties":false,"description":"Optional execution resource limits (never alter scientific output).","properties":{"maxDecompressedBytes":{"type":"integer"},"maxDistinctKmers":{"type":"integer"},"maxInputBytes":{"type":"integer"},"maxLeadingEmptyLines":{"type":"integer"},"maxLineBytes":{"type":"integer"},"maxOutputBytes":{"type":"integer"},"maxRecordBytes":{"type":"integer"},"maxRecords":{"type":"integer"},"threads":{"minimum":1,"type":"integer"}},"type":"object"},"output_path":{"description":"Optional destination file path (disabled in --read-only mode).","type":"string"},"output_ports":{"additionalProperties":{"type":"string"},"description":"Optional per-port destination file paths for ADR-0026 recipes declaring named outputs (disabled in --read-only mode).","type":"object"},"receipt_path":{"description":"Optional ADR-0008 receipt JSON output path (disabled in --read-only mode).","type":"string"},"recipe":{"description":"Recipe JSON object or raw JSON string."},"recipe_path":{"description":"Path to recipe JSON file.","type":"string"}},"type":"object"}"#,
        ),
        (
            "moonwater_verify_receipt",
            "Offline-verify an ADR-0008 SHA-256 provenance receipt by hashing inputs and re-executing the pinned tool or recipe, optionally verifying output artifact file(s).",
            r#"{"additionalProperties":false,"properties":{"input_base64":{"description":"Inline base64 input bytes for single-input receipts.","type":"string"},"input_path":{"description":"Input file path for single-input receipts.","type":"string"},"input_ports":{"additionalProperties":{"description":"Port binding: file path string, object with exactly one of {path}, {utf8}, or {base64}, or an ordered array of such sources for variadic ports (ADR-0026)."},"description":"Named input port bindings for multi-input or variadic receipts.","type":"object"},"input_utf8":{"description":"Inline UTF-8 input content for single-input receipts.","type":"string"},"limits":{"additionalProperties":false,"description":"Optional execution resource limits.","properties":{"maxDecompressedBytes":{"type":"integer"},"maxDistinctKmers":{"type":"integer"},"maxInputBytes":{"type":"integer"},"maxLeadingEmptyLines":{"type":"integer"},"maxLineBytes":{"type":"integer"},"maxOutputBytes":{"type":"integer"},"maxRecordBytes":{"type":"integer"},"maxRecords":{"type":"integer"},"threads":{"minimum":1,"type":"integer"}},"type":"object"},"output_path":{"description":"Optional existing output artifact file to compare against receipt.output.","type":"string"},"output_ports":{"additionalProperties":{"type":"string"},"description":"Optional existing per-port output artifact files to compare against receipt.outputs.","type":"object"},"receipt":{"description":"ADR-0008 receipt JSON object or raw JSON string."},"receipt_path":{"description":"Path to receipt JSON file.","type":"string"},"recipe":{"description":"Recipe JSON object or raw JSON string (required for recipe receipts).","type":"string"},"recipe_path":{"description":"Path to recipe JSON file (required for recipe receipts)."}},"type":"object"}"#,
        ),
        (
            "moonwater_redact_reproducer",
            "Deterministically scrub identifying headers, IDs, sample names, and biological bases from plain-text FASTA/FASTQ/BED/VCF (moonwater.redact@1.0.0) or BGZF BAM (moonwater.bam-redact@1.0.0). Non-cryptographic structural scrambler only; inline redaction works in --read-only mode.",
            r#"{"additionalProperties":false,"properties":{"aux_tag_policy":{"enum":["strip_identifying","strip_all","keep_all"],"type":"string"},"chrom_policy":{"enum":["keep","pseudonymize"],"type":"string"},"compression_level":{"maximum":9,"minimum":0,"type":"integer"},"coordinate_shift":{"enum":["random_offset","none"],"type":"string"},"format":{"enum":["fasta","fastq","bed","vcf","bam"],"type":"string"},"info_policy":{"enum":["clear","preserve_shape"],"type":"string"},"input_base64":{"description":"Inline base64 input bytes (required for binary BAM unless input_path is used).","type":"string"},"input_path":{"description":"Input file path (sandboxed inside --root when set).","type":"string"},"input_utf8":{"description":"Inline UTF-8 input content for plain-text formats.","type":"string"},"limits":{"additionalProperties":false,"description":"Optional execution resource limits.","properties":{"maxDecompressedBytes":{"type":"integer"},"maxDistinctKmers":{"type":"integer"},"maxInputBytes":{"type":"integer"},"maxLeadingEmptyLines":{"type":"integer"},"maxLineBytes":{"type":"integer"},"maxOutputBytes":{"type":"integer"},"maxRecordBytes":{"type":"integer"},"maxRecords":{"type":"integer"},"threads":{"minimum":1,"type":"integer"}},"type":"object"},"output_path":{"description":"Optional output file path (disabled in --read-only mode).","type":"string"},"preserve_mate_suffix":{"type":"boolean"},"qualities":{"enum":["keep","scramble"],"type":"string"},"require_bgzf_eof":{"type":"boolean"},"scrub_headers":{"type":"boolean"},"scrub_read_names":{"type":"boolean"},"scrub_sequences":{"type":"boolean"},"seed":{"description":"Deterministic SplitMix64 seed (default 42).","maximum":9007199254740991,"minimum":0,"type":"integer"}},"required":["format"],"type":"object"}"#,
        ),
        (
            "moonwater_vendor_tool",
            "Emit a ready-to-compile, zero-external-dependency vendored layout (single file or Cargo path crates) for a Moonwater microtool (MIT OR Apache-2.0). Disabled in --read-only mode.",
            r#"{"additionalProperties":false,"properties":{"force":{"description":"Overwrite existing files (default false).","type":"boolean"},"out_dir":{"description":"Destination directory (sandboxed inside --root when set).","type":"string"},"tool":{"description":"Tool identifier (<id> or <id>@<version>).","type":"string"}},"required":["tool","out_dir"],"type":"object"}"#,
        ),
        (
            "moonwater_compile_recipe",
            "Validate a version-pinned recipe and emit (or locally compile) an inspectable standalone Cargo workspace targeting native, wasm32-unknown-unknown, or wasm32-wasip1. Disabled in --read-only mode.",
            r#"{"additionalProperties":false,"properties":{"compile":{"description":"Alias inverting emit_only (true compiles locally, false emits workspace only).","type":"boolean"},"emit_only":{"description":"Emit workspace without invoking cargo build (default true).","type":"boolean"},"force":{"description":"Overwrite existing destination files (default false).","type":"boolean"},"fuse":{"description":"Enable Phase E single-pass kernel fusion for eligible waves (default true; pass false for --no-fuse).","type":"boolean"},"no_offline":{"description":"Allow cargo build without --offline (default false).","type":"boolean"},"out_dir":{"description":"Destination directory (sandboxed inside --root when set).","type":"string"},"profile":{"enum":["release","dev"],"type":"string"},"recipe":{"description":"Recipe JSON object or raw JSON string."},"recipe_path":{"description":"Path to recipe JSON file (sandboxed inside --root when set).","type":"string"},"target":{"enum":["native","wasm32-unknown-unknown","wasm32-wasip1"],"type":"string"},"target_dir":{"description":"Optional Cargo target directory override (sandboxed inside --root when set).","type":"string"},"verify_input":{"description":"Optional single-input file path for post-compile verification.","type":"string"},"verify_input_ports":{"additionalProperties":{"type":"string"},"description":"Optional named port file paths for post-compile verification.","type":"object"}},"required":["out_dir"],"type":"object"}"#,
        ),
    ];

    let mut out = String::from(r#"{"tools":["#);
    for (i, (name, description, schema)) in tools.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(r#"{"description":"#);
        write_json_string(description, &mut out);
        out.push_str(r#","inputSchema":"#);
        out.push_str(schema);
        out.push_str(r#","name":"#);
        write_json_string(name, &mut out);
        out.push('}');
    }
    out.push_str("]}");
    out
}

// ---------------------------------------------------------------------------
// MCP Tool Dispatch (`tools/call`)
// ---------------------------------------------------------------------------

fn handle_tools_call(
    params: &BTreeMap<String, RpcValue>,
    ctx: &SessionContext,
) -> Result<String, (i64, String)> {
    let Some(name) = params.get("name").and_then(RpcValue::as_str) else {
        return Err((
            RPC_INVALID_PARAMS,
            "tools/call requires string `name`".to_string(),
        ));
    };

    let empty_args = BTreeMap::new();
    let args = match params.get("arguments") {
        None | Some(RpcValue::Null) => &empty_args,
        Some(RpcValue::Object(map)) => map,
        Some(_) => {
            return Err((
                RPC_INVALID_PARAMS,
                "tools/call `arguments` must be a JSON object".to_string(),
            ));
        }
    };

    let outcome = match name {
        "moonwater_doctor" => tool_doctor(),
        "moonwater_list_tools" => tool_list_tools(args),
        "moonwater_describe_tool" => tool_describe_tool(args),
        "moonwater_check_recipe" => tool_check_recipe(args, ctx),
        "moonwater_run_tool" => tool_run_tool(args, ctx),
        "moonwater_run_recipe" => tool_run_recipe(args, ctx),
        "moonwater_verify_receipt" => tool_verify_receipt(args, ctx),
        "moonwater_redact_reproducer" => tool_redact_reproducer(args, ctx),
        "moonwater_vendor_tool" => tool_vendor_tool(args, ctx),
        "moonwater_compile_recipe" => tool_compile_recipe(args, ctx),
        _ => {
            return Err((RPC_INVALID_PARAMS, format!("unknown MCP tool `{name}`")));
        }
    };

    Ok(match outcome {
        Ok(structured_json) => tool_success_json(&structured_json),
        Err(err) => tool_error_json(&err),
    })
}

fn tool_doctor() -> Result<String, CliError> {
    Ok(doctor::run_doctor().to_canonical_json())
}

fn tool_list_tools(args: &BTreeMap<String, RpcValue>) -> Result<String, CliError> {
    let domain_filter = optional_str(args, "domain")?;
    let maturity_filter = optional_str(args, "maturity")?;

    let listed = list_tools_json()?;
    let parsed = parse_json(&listed)
        .map_err(|e| CliError::io(format!("failed to parse internal tool list: {e}")))?;
    let arr = parsed
        .as_array()
        .ok_or_else(|| CliError::io("internal tool list is not a JSON array"))?;

    let filtered: Vec<JsonValue> = arr
        .iter()
        .filter(|item| {
            let Some(obj) = item.as_object() else {
                return false;
            };
            if let Some(d) = domain_filter {
                if obj.get("domain").and_then(JsonValue::as_str) != Some(d) {
                    return false;
                }
            }
            if let Some(m) = maturity_filter {
                if obj.get("maturity").and_then(JsonValue::as_str) != Some(m) {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();

    let count = filtered.len() as i64;
    let mut root = BTreeMap::new();
    root.insert("count".to_string(), JsonValue::Int(count));
    root.insert(
        "scientificValidation".to_string(),
        JsonValue::String("not-provided".to_string()),
    );
    root.insert("tools".to_string(), JsonValue::Array(filtered));
    Ok(JsonValue::Object(root).to_canonical_string())
}

fn tool_describe_tool(args: &BTreeMap<String, RpcValue>) -> Result<String, CliError> {
    let spec = required_str(args, "tool")?;
    let tool = find_tool(spec)?;
    let parsed = parse_json(tool.manifest_json)
        .map_err(|e| CliError::io(format!("invalid embedded manifest: {e}")).with_tool(tool.id))?;
    Ok(parsed.to_canonical_string())
}

fn tool_check_recipe(
    args: &BTreeMap<String, RpcValue>,
    ctx: &SessionContext,
) -> Result<String, CliError> {
    let recipe_text = load_json_doc_arg(args, "recipe", "recipe_path", ctx, true)?;
    let validated = check_recipe(&recipe_text)?;
    let recipe_sha256 = canonical_recipe_sha256(&recipe_text)?;
    let plan = plan_recipe_waves(&validated);

    let mut base = match parse_json(&validated_recipe_json(&validated))
        .map_err(|e| CliError::io(format!("failed to encode validated recipe: {e}")))?
    {
        JsonValue::Object(map) => map,
        _ => return Err(CliError::io("validated recipe JSON must be an object")),
    };

    base.insert("recipeSha256".to_string(), JsonValue::String(recipe_sha256));
    base.insert(
        "wavePlan".to_string(),
        wave_plan_json_value(&validated, &plan),
    );
    Ok(JsonValue::Object(base).to_canonical_string())
}

fn wave_plan_json_value(
    validated: &ValidatedRecipe,
    plan: &crate::registry::RecipeWavePlan,
) -> JsonValue {
    let steps: Vec<JsonValue> = validated
        .ordered_steps
        .iter()
        .enumerate()
        .map(|(idx, step)| {
            let mut sm = BTreeMap::new();
            sm.insert("id".to_string(), JsonValue::String(step.id.clone()));
            sm.insert(
                "tool".to_string(),
                JsonValue::String(format!("{}@{}", step.tool.id, step.tool.version)),
            );
            sm.insert(
                "wave".to_string(),
                JsonValue::Int(i64::try_from(plan.wave_of_step[idx]).unwrap_or(i64::MAX)),
            );
            JsonValue::Object(sm)
        })
        .collect();

    let edges: Vec<JsonValue> = validated
        .edges
        .iter()
        .enumerate()
        .map(|(idx, edge)| {
            let flow_kind = match plan.edge_kinds[idx] {
                RecipeEdgeFlowKind::StageCut => "stage_cut",
                RecipeEdgeFlowKind::StreamEdge => "stream_edge",
            };
            let mut em = BTreeMap::new();
            em.insert(
                "flowKind".to_string(),
                JsonValue::String(flow_kind.to_string()),
            );
            em.insert(
                "fromPort".to_string(),
                JsonValue::String(edge.from_port.clone()),
            );
            em.insert(
                "fromStep".to_string(),
                JsonValue::String(validated.ordered_steps[edge.from_step].id.clone()),
            );
            em.insert(
                "toPort".to_string(),
                JsonValue::String(edge.to_port.clone()),
            );
            em.insert(
                "toStep".to_string(),
                JsonValue::String(validated.ordered_steps[edge.to_step].id.clone()),
            );
            JsonValue::Object(em)
        })
        .collect();

    let mut wp = BTreeMap::new();
    wp.insert("edges".to_string(), JsonValue::Array(edges));
    wp.insert(
        "numWaves".to_string(),
        JsonValue::Int(i64::try_from(plan.num_waves).unwrap_or(i64::MAX)),
    );
    wp.insert("steps".to_string(), JsonValue::Array(steps));
    JsonValue::Object(wp)
}

fn tool_run_tool(
    args: &BTreeMap<String, RpcValue>,
    ctx: &SessionContext,
) -> Result<String, CliError> {
    let spec = required_str(args, "tool")?;
    let tool = find_tool(spec)?;
    let limits = parse_limits(args)?;
    let emit_receipt = optional_bool(args, "emit_receipt")?.unwrap_or(true);
    let output_path_raw = optional_str(args, "output_path")?;
    let receipt_path_raw = optional_str(args, "receipt_path")?;
    let reference_fai_raw = optional_str(args, "reference_fai_path")?;

    if output_path_raw.is_some() {
        ctx.require_writable("output_path")?;
    }
    if receipt_path_raw.is_some() {
        ctx.require_writable("receipt_path")?;
        if !emit_receipt {
            return Err(CliError::usage(
                "cannot combine `emit_receipt: false` with `receipt_path`",
            )
            .with_tool(tool.id));
        }
    }

    let output_path = output_path_raw.map(|p| ctx.resolve_path(p)).transpose()?;
    let receipt_path = receipt_path_raw.map(|p| ctx.resolve_path(p)).transpose()?;
    let reference_fai = reference_fai_raw.map(|p| ctx.resolve_path(p)).transpose()?;

    let mut decompress = parse_decompress_arg(args)?;
    let decompress_ports = parse_decompress_ports_arg(args)?;
    if decompress.is_some() && !decompress_ports.is_empty() {
        return Err(
            CliError::usage("cannot combine `decompress` and `decompress_ports`")
                .with_tool(tool.id),
        );
    }

    let config_raw = match args.get("config") {
        None | Some(RpcValue::Null) => "{}".to_string(),
        Some(RpcValue::String(s)) => s.clone(),
        Some(val @ RpcValue::Object(_)) => val.to_raw_json(),
        Some(_) => {
            return Err(
                CliError::config("`config` must be a JSON object or JSON string")
                    .with_tool(tool.id),
            );
        }
    };
    let config_bytes = config_raw.as_bytes();
    validate_tool_config(tool, config_bytes)?;
    let config_canonical_val = parse_json(&config_raw)
        .map_err(|e| CliError::config(format!("invalid config JSON: {e}")).with_tool(tool.id))?;

    let declared_port_specs = tool_input_port_specs(tool)?;
    let declared_ports = tool_input_ports(tool)?;
    let mut input_ports = parse_input_ports_arg(args, ctx)?;
    let single_input = parse_optional_single_input(args, ctx)?;

    let (input_digests, receipt_decompress, output_result) = if declared_port_specs
        .iter()
        .any(|p| p.variadic)
    {
        if reference_fai.is_some() {
            return Err(CliError::usage(format!(
                "`reference_fai_path` is only supported by `moonwater.vcf-normalize` and `moonwater.bed-nuc`, not `{}`",
                tool.id
            ))
            .with_tool(tool.id));
        }
        if decompress.is_some() || !decompress_ports.is_empty() {
            return Err(CliError::config(format!(
                "cannot combine `decompress` / `decompress_ports` with variadic tool {}",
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
        let vspec = &declared_port_specs[0];
        let items = if let Some(src) = single_input {
            if !input_ports.is_empty() {
                return Err(CliError::usage(
                    "cannot combine `input_ports` with `input_utf8`/`input_path`/`input_base64`",
                )
                .with_tool(tool.id));
            }
            vec![src]
        } else {
            for provided in input_ports.keys() {
                if provided != &vspec.name {
                    return Err(CliError::usage(format!(
                        "unknown input port `{provided}` for {}@{}",
                        tool.id, tool.version
                    ))
                    .with_tool(tool.id)
                    .with_port(provided));
                }
            }
            match input_ports.remove(&vspec.name) {
                Some(PortInputValue::Single(src)) => vec![src],
                Some(PortInputValue::Variadic(v)) => v,
                None => Vec::new(),
            }
        };
        if (items.len() as u64) < vspec.min_items {
            return Err(CliError::config_kind(
                "too_few_input_items",
                format!(
                    "variadic port `{}` requires at least {} item(s) for {}@{}",
                    vspec.name, vspec.min_items, tool.id, tool.version
                ),
            )
            .with_tool(tool.id)
            .with_port(&vspec.name));
        }

        let item_digests_rc = std::rc::Rc::new(std::cell::RefCell::new(Vec::with_capacity(
            if emit_receipt { items.len() } else { 0 },
        )));
        let readers = items.iter().map(|src| LazyMcpItemReader {
            src: src.clone(),
            inner: None,
            hasher: if emit_receipt {
                Some((Sha256::new(), 0))
            } else {
                None
            },
            digests: if emit_receipt {
                Some(std::rc::Rc::clone(&item_digests_rc))
            } else {
                None
            },
            finalized: false,
        });
        let out_res = run_with_output(output_path.as_deref(), ctx.max_inline_bytes, |mut w| {
            run_tool_variadic(tool, config_bytes, &vspec.name, readers, &mut w, &limits)
        })?;
        let mut digests = BTreeMap::new();
        if emit_receipt {
            let collected = item_digests_rc.borrow();
            let final_items = if collected.len() == items.len() {
                collected.clone()
            } else {
                drop(collected);
                let mut full = Vec::with_capacity(items.len());
                for item in &items {
                    full.push(
                        hash_input_source(item)
                            .map_err(|e| e.with_tool(tool.id).with_port(&vspec.name))?,
                    );
                }
                full
            };
            digests.insert(
                vspec.name.clone(),
                StreamDigest::from_variadic_items(&final_items)?,
            );
        }
        (digests, ReceiptDecompress::None, out_res)
    } else if declared_ports.len() > 1 {
        if single_input.is_some() {
            return Err(CliError::usage(format!(
                "{} takes multiple named inputs; use `input_ports` instead of `input_utf8`/`input_path`/`input_base64`",
                tool.id
            ))
            .with_tool(tool.id));
        }
        if decompress.is_some() {
            return Err(CliError::config(format!(
                "`decompress` is not supported for multi-input tool {} (use `decompress_ports`)",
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
                    "unknown `decompress_ports` port `{port_name}` for {}@{}",
                    tool.id, tool.version
                ))
                .with_tool(tool.id)
                .with_port(port_name));
            }
            if port_forbids_gzip_decompress(tool.id, port_name) {
                return Err(CliError::config(format!(
                    "cannot combine gzip decompression with binary/BGZF port `{port_name}` on {}",
                    tool.id
                ))
                .with_tool(tool.id)
                .with_port(port_name));
            }
        }
        for (name, required) in &declared_ports {
            if *required && !input_ports.contains_key(name) {
                return Err(CliError::usage(format!(
                    "missing required input port `{name}` for {}@{}",
                    tool.id, tool.version
                ))
                .with_tool(tool.id)
                .with_port(name));
            }
        }

        let mut single_ports = BTreeMap::new();
        for (port_name, val) in &input_ports {
            single_ports.insert(
                port_name.clone(),
                expect_single_source(port_name, val, Some(tool.id))?,
            );
        }

        let rdec = make_receipt_decompress(None, &decompress_ports);
        if let Some(fai_path) = reference_fai.as_deref() {
            if !matches!(tool.id, "moonwater.vcf-normalize" | "moonwater.bed-nuc") {
                return Err(CliError::usage(format!(
                    "`reference_fai_path` is only supported by `moonwater.vcf-normalize` and `moonwater.bed-nuc`, not `{}`",
                    tool.id
                ))
                .with_tool(tool.id));
            }
            let ref_src = single_ports.get("reference").ok_or_else(|| {
                CliError::usage("missing required input port `reference`")
                    .with_tool(tool.id)
                    .with_port("reference")
            })?;
            let InputSource::Path(ref_path) = ref_src else {
                return Err(CliError::usage(
                    "`reference_fai_path` requires port `reference` to be a seekable file path",
                )
                .with_tool(tool.id)
                .with_port("reference"));
            };
            if decompress_ports.contains_key("reference") {
                return Err(CliError::usage(
                    "`reference_fai_path` requires an uncompressed FASTA file on port `reference`",
                )
                .with_tool(tool.id)
                .with_port("reference"));
            }
            let secondary_port = if tool.id == "moonwater.vcf-normalize" {
                "variants"
            } else {
                "intervals"
            };
            let sec_src = single_ports.get(secondary_port).ok_or_else(|| {
                CliError::usage(format!("missing required input port `{secondary_port}`"))
                    .with_tool(tool.id)
                    .with_port(secondary_port)
            })?;
            let sec_codec = decompress_ports.get(secondary_port).copied();
            let opened_sec = open_input_source(
                tool.id,
                secondary_port,
                sec_src,
                sec_codec,
                &limits,
                emit_receipt,
            )?;
            let fasta_file = File::open(ref_path).map_err(|e| {
                CliError::io(format!("failed to open reference FASTA: {e}"))
                    .with_tool(tool.id)
                    .with_port("reference")
            })?;
            let fai_file = File::open(fai_path).map_err(|e| {
                CliError::io(format!("failed to open reference .fai index: {e}"))
                    .with_tool(tool.id)
                    .with_port("reference")
            })?;
            let fai_reader = BufReader::with_capacity(64 * 1024, fai_file);

            let out_res = run_with_output(output_path.as_deref(), ctx.max_inline_bytes, |w| {
                if tool.id == "moonwater.vcf-normalize" {
                    run_vcf_normalize_indexed(
                        config_bytes,
                        opened_sec.reader,
                        fasta_file,
                        fai_reader,
                        w,
                        &limits,
                    )
                } else {
                    run_bed_nuc_indexed(
                        config_bytes,
                        opened_sec.reader,
                        fasta_file,
                        fai_reader,
                        w,
                        &limits,
                    )
                }
            })?;

            let mut digests = BTreeMap::new();
            if emit_receipt {
                if let Some(d) = opened_sec.pre_digest {
                    digests.insert(secondary_port.to_string(), d);
                } else if let Some(h) = opened_sec.handle {
                    let (sha, bytes) = h.snapshot();
                    digests.insert(secondary_port.to_string(), StreamDigest::new(sha, bytes));
                }
                digests.insert("reference".to_string(), hash_path(ref_path)?);
            }
            (digests, rdec, out_res)
        } else {
            let mut readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
            let mut handles = BTreeMap::new();
            let mut pre_digests = BTreeMap::new();
            for (port_name, src) in &single_ports {
                let codec = decompress_ports.get(port_name).copied();
                let opened =
                    open_input_source(tool.id, port_name, src, codec, &limits, emit_receipt)?;
                readers.insert(port_name.clone(), opened.reader);
                if let Some(h) = opened.handle {
                    handles.insert(port_name.clone(), h);
                }
                if let Some(d) = opened.pre_digest {
                    pre_digests.insert(port_name.clone(), d);
                }
            }

            let out_res = run_with_output(output_path.as_deref(), ctx.max_inline_bytes, |w| {
                run_tool_multi(tool, config_bytes, &mut readers, w, &limits)
            })?;
            drop(readers);

            let mut digests = pre_digests;
            for (port_name, handle) in handles {
                let (sha, bytes) = handle.snapshot();
                digests.insert(port_name, StreamDigest::new(sha, bytes));
            }
            (digests, rdec, out_res)
        }
    } else {
        if reference_fai.is_some() {
            return Err(CliError::usage(format!(
                "`reference_fai_path` is only supported by `moonwater.vcf-normalize` and `moonwater.bed-nuc`, not `{}`",
                tool.id
            ))
            .with_tool(tool.id));
        }
        let port_name = declared_ports
            .first()
            .map(|(n, _)| n.as_str())
            .unwrap_or("input");
        let src = resolve_single_source(single_input, &mut input_ports, port_name, Some(tool.id))?;
        if !decompress_ports.is_empty() {
            for (p, codec) in decompress_ports {
                if p != port_name {
                    return Err(CliError::usage(format!(
                        "unknown `decompress_ports` port `{p}` for {}@{}",
                        tool.id, tool.version
                    ))
                    .with_tool(tool.id)
                    .with_port(&p));
                }
                decompress = Some(codec);
            }
        }
        if decompress == Some(DecompressCodec::Gzip)
            && port_forbids_gzip_decompress(tool.id, port_name)
        {
            return Err(CliError::config(format!(
                "cannot combine gzip decompression with {}",
                tool.id
            ))
            .with_tool(tool.id));
        }

        let (in_digest, out_res) = run_single_with_output(
            &src,
            decompress,
            output_path.as_deref(),
            ctx.max_inline_bytes,
            &limits,
            emit_receipt,
            |reader, writer| run_tool(tool, config_bytes, reader, writer, &limits),
        )
        .map_err(|e| e.with_tool_if_none(tool.id))?;

        let mut digests = BTreeMap::new();
        if let Some(d) = in_digest {
            digests.insert(port_name.to_string(), d);
        }
        let rdec = ReceiptDecompress::from_option(decompress.map(DecompressCodec::as_str));
        (digests, rdec, out_res)
    };

    let receipt = if emit_receipt {
        let r = Receipt::for_tool_with_decompress(
            tool.id,
            tool.version,
            config_canonical_val,
            receipt_decompress,
            input_digests,
            output_result.digest.clone(),
        );
        if let Some(ref rpath) = receipt_path {
            write_receipt_path(rpath, &r)?;
        }
        Some(r)
    } else {
        None
    };

    let mut root = BTreeMap::new();
    root.insert(
        "outputBytes".to_string(),
        JsonValue::Int(i64::try_from(output_result.digest.bytes).unwrap_or(i64::MAX)),
    );
    if let Some(ref opath) = output_path_raw {
        root.insert(
            "outputPath".to_string(),
            JsonValue::String(opath.to_string()),
        );
    }
    root.insert(
        "outputSha256".to_string(),
        JsonValue::String(output_result.digest.sha256.clone()),
    );
    root.insert(
        "outputTruncatedInline".to_string(),
        JsonValue::Bool(output_result.inline_utf8.is_none()),
    );
    if let Some(text) = output_result.inline_utf8 {
        root.insert("outputUtf8".to_string(), JsonValue::String(text));
    }
    if let Some(ref r) = receipt {
        root.insert("receipt".to_string(), r.to_json_value()?);
    }
    if let Some(ref rpath) = receipt_path_raw {
        root.insert(
            "receiptPath".to_string(),
            JsonValue::String(rpath.to_string()),
        );
    }
    root.insert(
        "scientificValidation".to_string(),
        JsonValue::String("not-provided".to_string()),
    );
    root.insert(
        "tool".to_string(),
        JsonValue::String(format!("{}@{}", tool.id, tool.version)),
    );
    Ok(JsonValue::Object(root).to_canonical_string())
}

fn tool_run_recipe(
    args: &BTreeMap<String, RpcValue>,
    ctx: &SessionContext,
) -> Result<String, CliError> {
    let recipe_text = load_json_doc_arg(args, "recipe", "recipe_path", ctx, true)?;
    let validated = check_recipe(&recipe_text)?;
    let recipe_sha256 = canonical_recipe_sha256(&recipe_text)?;
    let limits = parse_limits(args)?;
    let emit_receipt = optional_bool(args, "emit_receipt")?.unwrap_or(true);
    let output_path_raw = optional_str(args, "output_path")?;
    let receipt_path_raw = optional_str(args, "receipt_path")?;
    let output_ports_map = parse_output_ports_arg(args, ctx, true)?;

    if output_path_raw.is_some() {
        ctx.require_writable("output_path")?;
    }
    if receipt_path_raw.is_some() {
        ctx.require_writable("receipt_path")?;
        if !emit_receipt {
            return Err(CliError::usage(
                "cannot combine `emit_receipt: false` with `receipt_path`",
            ));
        }
    }

    let output_path = output_path_raw.map(|p| ctx.resolve_path(p)).transpose()?;
    let receipt_path = receipt_path_raw.map(|p| ctx.resolve_path(p)).transpose()?;

    let mut decompress = parse_decompress_arg(args)?;
    let decompress_ports = parse_decompress_ports_arg(args)?;
    if decompress.is_some() && !decompress_ports.is_empty() {
        return Err(CliError::usage(
            "cannot combine `decompress` and `decompress_ports`",
        ));
    }

    let mut input_ports = parse_input_ports_arg(args, ctx)?;
    let single_input = parse_optional_single_input(args, ctx)?;

    if validated.has_explicit_outputs() {
        if output_path_raw.is_some() {
            return Err(CliError::usage(format!(
                "recipe {}@{} declares named `outputs`; use `output_ports` instead of `output_path`",
                validated.id, validated.version
            )));
        }
        if single_input.is_some() {
            return Err(CliError::usage(format!(
                "recipe {}@{} declares named `inputs`; use `input_ports` instead of `input_utf8`/`input_path`/`input_base64`",
                validated.id, validated.version
            )));
        }
        if decompress.is_some() {
            return Err(CliError::config(format!(
                "`decompress` is not supported for multi-input recipe {}@{} (use `decompress_ports`)",
                validated.id, validated.version
            )));
        }
        for provided in output_ports_map.keys() {
            if !validated.outputs.iter().any(|b| b.name == *provided) {
                return Err(CliError::usage(format!(
                    "unknown output port `{provided}` for recipe {}@{}",
                    validated.id, validated.version
                ))
                .with_port(provided));
            }
        }
        for provided in input_ports.keys() {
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
                        "unknown `decompress_ports` port `{port_name}` for recipe {}@{}",
                        validated.id, validated.version
                    ))
                    .with_port(port_name));
                }
                Some(spec) if spec.variadic => {
                    return Err(CliError::config(format!(
                        "cannot combine `decompress_ports` with variadic input port `{port_name}` on recipe {}@{}",
                        validated.id, validated.version
                    ))
                    .with_port(port_name));
                }
                Some(_) => {}
            }
        }

        let mut streams = RecipeInputStreams::default();
        let mut single_handles = BTreeMap::new();
        let mut single_pre_digests = BTreeMap::new();
        let mut variadic_pre_digests: BTreeMap<String, Vec<StreamDigest>> = BTreeMap::new();

        for (port_name, spec) in &validated.input_specs {
            let val = input_ports.get(port_name).ok_or_else(|| {
                CliError::usage(format!(
                    "missing required input port `{port_name}` for recipe {}@{}",
                    validated.id, validated.version
                ))
                .with_port(port_name)
            })?;
            if spec.variadic {
                let items: Vec<InputSource> = match val {
                    PortInputValue::Single(src) => vec![src.clone()],
                    PortInputValue::Variadic(v) => v.clone(),
                };
                if (items.len() as u64) < spec.min_items {
                    return Err(CliError::usage(format!(
                        "variadic input port `{port_name}` requires at least {} item(s) for recipe {}@{}",
                        spec.min_items, validated.id, validated.version
                    ))
                    .with_port(port_name));
                }
                let mut readers = Vec::with_capacity(items.len());
                let mut item_handles = Vec::new();
                let mut item_pre = Vec::new();
                for item in &items {
                    let opened =
                        open_input_source("", port_name, item, None, &limits, emit_receipt)?;
                    readers.push(opened.reader);
                    if emit_receipt {
                        if let Some(d) = opened.pre_digest {
                            item_pre.push(d);
                        } else if let Some(h) = opened.handle {
                            item_handles.push(h);
                        }
                    }
                }
                streams.variadic.insert(port_name.clone(), readers);
                if emit_receipt {
                    if !item_pre.is_empty() && item_handles.is_empty() {
                        variadic_pre_digests.insert(port_name.clone(), item_pre);
                    } else {
                        // Preserve exact item order when mixing path and inline items.
                        let mut full = Vec::with_capacity(items.len());
                        for item in &items {
                            full.push(hash_input_source(item).map_err(|e| e.with_port(port_name))?);
                        }
                        variadic_pre_digests.insert(port_name.clone(), full);
                        drop(item_handles);
                    }
                }
            } else {
                let src = expect_single_source(port_name, val, None)?;
                let codec = decompress_ports.get(port_name).copied();
                let opened = open_input_source("", port_name, &src, codec, &limits, emit_receipt)?;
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
        let mut out_handles: BTreeMap<String, SharedCaptureHandle> = BTreeMap::new();
        let mut created_files: Vec<PathBuf> = Vec::new();
        for binding in &validated.outputs {
            let inner: Box<dyn Write + Send> =
                if let Some((_, path)) = output_ports_map.get(&binding.name) {
                    let file = File::create(path).map_err(|e| {
                        for prev in &created_files {
                            let _ = fs::remove_file(prev);
                        }
                        CliError::io(format!(
                            "failed to create output file for port `{}`: {e}",
                            binding.name
                        ))
                        .with_port(&binding.name)
                    })?;
                    created_files.push(path.clone());
                    Box::new(file)
                } else {
                    Box::new(io::sink())
                };
            let (w, h) = SharedCaptureWriter::new(inner, ctx.max_inline_bytes);
            writers.insert(binding.name.clone(), Box::new(w));
            out_handles.insert(binding.name.clone(), h);
        }

        let run_res = run_recipe_named_outputs(&validated, &mut streams, &mut writers, &limits);
        drop(streams);
        drop(writers);
        if let Err(err) = run_res {
            for created in &created_files {
                let _ = fs::remove_file(created);
            }
            return Err(err);
        }

        let mut input_digests = single_pre_digests;
        for (port_name, handle) in single_handles {
            let (sha, bytes) = handle.snapshot();
            input_digests.insert(port_name, StreamDigest::new(sha, bytes));
        }
        for (port_name, items) in variadic_pre_digests {
            input_digests.insert(port_name, StreamDigest::from_variadic_items(&items)?);
        }

        let mut output_captures: BTreeMap<String, OutputCapture> = BTreeMap::new();
        let mut output_digests: BTreeMap<String, StreamDigest> = BTreeMap::new();
        for (port_name, handle) in out_handles {
            let cap = handle.finish().map_err(|e| {
                CliError::io(format!("failed to finalize output `{port_name}`: {e}"))
                    .with_port(&port_name)
            })?;
            output_digests.insert(port_name.clone(), cap.digest.clone());
            output_captures.insert(port_name, cap);
        }

        let receipt = if emit_receipt {
            let rdec = make_receipt_decompress(None, &decompress_ports);
            let r = Receipt::for_recipe_named_outputs(
                &validated.id,
                &validated.version,
                &recipe_sha256,
                rdec,
                input_digests,
                output_digests,
            );
            if let Some(ref rpath) = receipt_path {
                write_receipt_path(rpath, &r)?;
            }
            Some(r)
        } else {
            None
        };

        let mut outputs_json = BTreeMap::new();
        for binding in &validated.outputs {
            let cap = &output_captures[&binding.name];
            let mut entry = BTreeMap::new();
            entry.insert(
                "outputBytes".to_string(),
                JsonValue::Int(i64::try_from(cap.digest.bytes).unwrap_or(i64::MAX)),
            );
            if let Some((raw_path, _)) = output_ports_map.get(&binding.name) {
                entry.insert(
                    "outputPath".to_string(),
                    JsonValue::String(raw_path.clone()),
                );
            }
            entry.insert(
                "outputSha256".to_string(),
                JsonValue::String(cap.digest.sha256.clone()),
            );
            entry.insert(
                "outputTruncatedInline".to_string(),
                JsonValue::Bool(cap.inline_utf8.is_none()),
            );
            if let Some(ref text) = cap.inline_utf8 {
                entry.insert("outputUtf8".to_string(), JsonValue::String(text.clone()));
            }
            outputs_json.insert(binding.name.clone(), JsonValue::Object(entry));
        }

        let primary_name = &validated.outputs[0].name;
        let primary_cap = &output_captures[primary_name];

        let mut recipe_obj = BTreeMap::new();
        recipe_obj.insert("id".to_string(), JsonValue::String(validated.id));
        recipe_obj.insert("sha256".to_string(), JsonValue::String(recipe_sha256));
        recipe_obj.insert("version".to_string(), JsonValue::String(validated.version));

        let mut root = BTreeMap::new();
        root.insert(
            "outputBytes".to_string(),
            JsonValue::Int(i64::try_from(primary_cap.digest.bytes).unwrap_or(i64::MAX)),
        );
        if let Some((raw_path, _)) = output_ports_map.get(primary_name) {
            root.insert(
                "outputPath".to_string(),
                JsonValue::String(raw_path.clone()),
            );
        }
        root.insert(
            "outputSha256".to_string(),
            JsonValue::String(primary_cap.digest.sha256.clone()),
        );
        root.insert(
            "outputTruncatedInline".to_string(),
            JsonValue::Bool(primary_cap.inline_utf8.is_none()),
        );
        if let Some(ref text) = primary_cap.inline_utf8 {
            root.insert("outputUtf8".to_string(), JsonValue::String(text.clone()));
        }
        root.insert("outputs".to_string(), JsonValue::Object(outputs_json));
        if let Some(ref r) = receipt {
            root.insert("receipt".to_string(), r.to_json_value()?);
        }
        if let Some(ref rpath) = receipt_path_raw {
            root.insert(
                "receiptPath".to_string(),
                JsonValue::String(rpath.to_string()),
            );
        }
        root.insert("recipe".to_string(), JsonValue::Object(recipe_obj));
        root.insert(
            "scientificValidation".to_string(),
            JsonValue::String("not-provided".to_string()),
        );
        return Ok(JsonValue::Object(root).to_canonical_string());
    }

    if !output_ports_map.is_empty() {
        return Err(CliError::usage(format!(
            "recipe {}@{} does not declare named `outputs`; use `output_path` instead of `output_ports`",
            validated.id, validated.version
        )));
    }

    let (input_digests, receipt_decompress, output_result) = if validated.has_explicit_inputs() {
        if single_input.is_some() {
            return Err(CliError::usage(format!(
                "recipe {}@{} declares named `inputs`; use `input_ports` instead of `input_utf8`/`input_path`/`input_base64`",
                validated.id, validated.version
            )));
        }
        if decompress.is_some() {
            return Err(CliError::config(format!(
                "`decompress` is not supported for multi-input recipe {}@{} (use `decompress_ports`)",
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
                    "unknown `decompress_ports` port `{port_name}` for recipe {}@{}",
                    validated.id, validated.version
                ))
                .with_port(port_name));
            }
        }
        for binding in &validated.inputs {
            if !input_ports.contains_key(&binding.name) {
                return Err(CliError::usage(format!(
                    "missing required input port `{}` for recipe {}@{}",
                    binding.name, validated.id, validated.version
                ))
                .with_port(&binding.name));
            }
        }

        let mut readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
        let mut handles = BTreeMap::new();
        let mut pre_digests = BTreeMap::new();
        for (port_name, val) in &input_ports {
            let src = expect_single_source(port_name, val, None)?;
            let codec = decompress_ports.get(port_name).copied();
            let opened = open_input_source("", port_name, &src, codec, &limits, emit_receipt)?;
            readers.insert(port_name.clone(), opened.reader);
            if let Some(h) = opened.handle {
                handles.insert(port_name.clone(), h);
            }
            if let Some(d) = opened.pre_digest {
                pre_digests.insert(port_name.clone(), d);
            }
        }

        let out_res = run_with_output(output_path.as_deref(), ctx.max_inline_bytes, |w| {
            run_recipe_multi(&validated, &mut readers, w, &limits)
        })?;
        drop(readers);

        let mut digests = pre_digests;
        for (port_name, handle) in handles {
            let (sha, bytes) = handle.snapshot();
            digests.insert(port_name, StreamDigest::new(sha, bytes));
        }
        let rdec = make_receipt_decompress(None, &decompress_ports);
        (digests, rdec, out_res)
    } else {
        let src = resolve_single_source(single_input, &mut input_ports, "input", None)?;
        if !decompress_ports.is_empty() {
            for (p, codec) in decompress_ports {
                if p != "input" {
                    return Err(CliError::usage(format!(
                        "unknown `decompress_ports` port `{p}` for single-input recipe {}@{} (expected `input`)",
                        validated.id, validated.version
                    ))
                    .with_port(&p));
                }
                decompress = Some(codec);
            }
        }
        if decompress == Some(DecompressCodec::Gzip)
            && validated
                .ordered_steps
                .first()
                .is_some_and(|s| s.tool.id == "moonwater.gzip-decompress")
        {
            return Err(CliError::config(
                "cannot combine gzip decompression with a recipe starting with moonwater.gzip-decompress",
            ));
        }

        let (in_digest, out_res) = run_single_with_output(
            &src,
            decompress,
            output_path.as_deref(),
            ctx.max_inline_bytes,
            &limits,
            emit_receipt,
            |reader, writer| run_recipe(&validated, reader, writer, &limits),
        )?;
        let mut digests = BTreeMap::new();
        if let Some(d) = in_digest {
            digests.insert("input".to_string(), d);
        }
        let rdec = ReceiptDecompress::from_option(decompress.map(DecompressCodec::as_str));
        (digests, rdec, out_res)
    };

    let receipt = if emit_receipt {
        let r = Receipt::for_recipe_multi_with_decompress(
            &validated.id,
            &validated.version,
            &recipe_sha256,
            receipt_decompress,
            input_digests,
            output_result.digest.clone(),
        );
        if let Some(ref rpath) = receipt_path {
            write_receipt_path(rpath, &r)?;
        }
        Some(r)
    } else {
        None
    };

    let mut recipe_obj = BTreeMap::new();
    recipe_obj.insert("id".to_string(), JsonValue::String(validated.id));
    recipe_obj.insert("sha256".to_string(), JsonValue::String(recipe_sha256));
    recipe_obj.insert("version".to_string(), JsonValue::String(validated.version));

    let mut root = BTreeMap::new();
    root.insert(
        "outputBytes".to_string(),
        JsonValue::Int(i64::try_from(output_result.digest.bytes).unwrap_or(i64::MAX)),
    );
    if let Some(ref opath) = output_path_raw {
        root.insert(
            "outputPath".to_string(),
            JsonValue::String(opath.to_string()),
        );
    }
    root.insert(
        "outputSha256".to_string(),
        JsonValue::String(output_result.digest.sha256.clone()),
    );
    root.insert(
        "outputTruncatedInline".to_string(),
        JsonValue::Bool(output_result.inline_utf8.is_none()),
    );
    if let Some(text) = output_result.inline_utf8 {
        root.insert("outputUtf8".to_string(), JsonValue::String(text));
    }
    if let Some(ref r) = receipt {
        root.insert("receipt".to_string(), r.to_json_value()?);
    }
    if let Some(ref rpath) = receipt_path_raw {
        root.insert(
            "receiptPath".to_string(),
            JsonValue::String(rpath.to_string()),
        );
    }
    root.insert("recipe".to_string(), JsonValue::Object(recipe_obj));
    root.insert(
        "scientificValidation".to_string(),
        JsonValue::String("not-provided".to_string()),
    );
    Ok(JsonValue::Object(root).to_canonical_string())
}

fn tool_verify_receipt(
    args: &BTreeMap<String, RpcValue>,
    ctx: &SessionContext,
) -> Result<String, CliError> {
    let receipt_text = load_json_doc_arg(args, "receipt", "receipt_path", ctx, false)?;
    let receipt = parse_receipt(&receipt_text)?;
    let limits = parse_limits(args)?;
    let recipe_text_opt = load_optional_json_doc_arg(args, "recipe", "recipe_path", ctx, true)?;
    let output_path = optional_str(args, "output_path")?
        .map(|p| ctx.resolve_path(p))
        .transpose()?;
    let output_ports_map = parse_output_ports_arg(args, ctx, false)?;

    if receipt.outputs.is_some() && output_path.is_some() {
        return Err(CliError::usage(
            "named-output recipe receipt uses `outputs`; pass `output_ports` instead of `output_path`",
        ));
    }
    if receipt.outputs.is_none() && !output_ports_map.is_empty() {
        return Err(CliError::usage(
            "single-output receipt uses `output`; pass `output_path` instead of `output_ports`",
        ));
    }

    let mut input_ports = parse_input_ports_arg(args, ctx)?;
    let single_input = parse_optional_single_input(args, ctx)?;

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

    let mut named_output_file_match: Option<bool> = None;
    let recomputed_output = match &receipt.kind {
        ReceiptKind::Tool {
            tool_id,
            tool_version,
            config,
        } => {
            if recipe_text_opt.is_some() {
                return Err(CliError::usage(
                    "`recipe` / `recipe_path` cannot be used when verifying a `tool` receipt",
                )
                .with_tool(tool_id));
            }
            let tool = find_tool(&format!("{tool_id}@{tool_version}"))?;
            let config_canonical = config.to_canonical_string();
            validate_tool_config(tool, config_canonical.as_bytes())?;
            let declared_port_specs = tool_input_port_specs(tool)?;

            if declared_port_specs.iter().any(|p| p.variadic) {
                if global_decompress.is_some() || !port_decompress.is_empty() {
                    return Err(CliError::input(
                        "invalid_receipt",
                        format!(
                            "receipt cannot combine decompress with variadic binary tool {}",
                            tool.id
                        ),
                        None,
                        None,
                    )
                    .with_tool(tool.id));
                }
                if declared_port_specs.len() != 1 {
                    return Err(CliError::usage(format!(
                        "tool {}@{} has unsupported multi-port variadic layout",
                        tool.id, tool.version
                    ))
                    .with_tool(tool.id));
                }
                let vspec = &declared_port_specs[0];
                let items = if let Some(src) = single_input {
                    if !input_ports.is_empty() {
                        return Err(CliError::usage(
                            "cannot combine `input_ports` with `input_utf8`/`input_path`/`input_base64`",
                        )
                        .with_tool(tool.id));
                    }
                    vec![src]
                } else {
                    for provided in input_ports.keys() {
                        if provided != &vspec.name {
                            return Err(CliError::usage(format!(
                                "unknown input port `{provided}` for {}@{}",
                                tool.id, tool.version
                            ))
                            .with_tool(tool.id)
                            .with_port(provided));
                        }
                    }
                    match input_ports.remove(&vspec.name) {
                        Some(PortInputValue::Single(src)) => vec![src],
                        Some(PortInputValue::Variadic(v)) => v,
                        None => Vec::new(),
                    }
                };
                if (items.len() as u64) < vspec.min_items {
                    return Err(CliError::config_kind(
                        "too_few_input_items",
                        format!(
                            "variadic port `{}` requires at least {} item(s) for {}@{}",
                            vspec.name, vspec.min_items, tool.id, tool.version
                        ),
                    )
                    .with_tool(tool.id)
                    .with_port(&vspec.name));
                }
                if receipt.inputs.len() != 1 || !receipt.inputs.contains_key(&vspec.name) {
                    return Err(CliError::input(
                        "invalid_receipt",
                        format!(
                            "receipt `inputs` must contain exactly port `{}` for {}@{}",
                            vspec.name, tool.id, tool.version
                        ),
                        None,
                        None,
                    )
                    .with_tool(tool.id)
                    .with_port(&vspec.name));
                }
                let expected_input = &receipt.inputs[&vspec.name];
                let mut item_digests = Vec::with_capacity(items.len());
                for item in &items {
                    item_digests.push(
                        hash_input_source(item)
                            .map_err(|e| e.with_tool(tool.id).with_port(&vspec.name))?,
                    );
                }
                let actual_input = StreamDigest::from_variadic_items(&item_digests)?;
                if &actual_input != expected_input {
                    return Err(digest_mismatch_error(
                        &format!("input port `{}`", vspec.name),
                        expected_input,
                        &actual_input,
                    )
                    .with_tool(tool.id)
                    .with_port(&vspec.name));
                }
                let readers = items.into_iter().map(|src| LazyMcpItemReader {
                    src,
                    inner: None,
                    hasher: None,
                    digests: None,
                    finalized: false,
                });
                let mut sink = BufferedHashingWriter::new(io::sink());
                run_tool_variadic(
                    tool,
                    config_canonical.as_bytes(),
                    &vspec.name,
                    readers,
                    &mut sink,
                    &limits,
                )?;
                let (sha, bytes) = sink
                    .finish()
                    .map_err(|e| CliError::io(format!("failed to hash recomputed output: {e}")))?;
                StreamDigest::new(sha, bytes)
            } else {
                let declared_ports = tool_input_ports(tool)?;
                if declared_ports.len() > 1 {
                    if single_input.is_some() {
                        return Err(CliError::usage(format!(
                            "{} takes multiple named inputs; use `input_ports`",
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
                                "missing required input port `{name}` for {}@{}",
                                tool.id, tool.version
                            ))
                            .with_tool(tool.id)
                            .with_port(name));
                        }
                    }
                    if receipt.inputs.len() != input_ports.len()
                        || !input_ports.keys().all(|p| receipt.inputs.contains_key(p))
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

                    let mut single_ports = BTreeMap::new();
                    for (port_name, val) in &input_ports {
                        single_ports.insert(
                            port_name.clone(),
                            expect_single_source(port_name, val, Some(tool.id))?,
                        );
                    }

                    verify_multi_ports(
                        tool.id,
                        &single_ports,
                        &receipt.inputs,
                        global_decompress,
                        &port_decompress,
                        &limits,
                        |readers, sink| {
                            run_tool_multi(
                                tool,
                                config_canonical.as_bytes(),
                                readers,
                                sink,
                                &limits,
                            )
                        },
                    )?
                } else {
                    let port_name = declared_ports
                        .first()
                        .map(|(n, _)| n.as_str())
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
                    if single_decompress == Some(DecompressCodec::Gzip)
                        && port_forbids_gzip_decompress(tool.id, port_name)
                    {
                        return Err(CliError::input(
                            "invalid_receipt",
                            format!("receipt cannot combine decompress=gzip with {}", tool.id),
                            None,
                            None,
                        )
                        .with_tool(tool.id));
                    }
                    if receipt.inputs.len() != 1 || !receipt.inputs.contains_key(port_name) {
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
                    }
                    let src = resolve_single_source(
                        single_input,
                        &mut input_ports,
                        port_name,
                        Some(tool.id),
                    )?;
                    let expected = &receipt.inputs[port_name];
                    verify_single_source(
                        &src,
                        single_decompress,
                        expected,
                        &format!("input port `{port_name}`"),
                        &limits,
                        |reader, sink| {
                            run_tool(tool, config_canonical.as_bytes(), reader, sink, &limits)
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
            let recipe_text = recipe_text_opt.ok_or_else(|| {
                CliError::config(
                    "`recipe` or `recipe_path` is required when verifying a `recipe` receipt",
                )
            })?;
            let observed_sha = canonical_recipe_sha256(&recipe_text)?;
            if observed_sha != *recipe_sha256 {
                return Err(recipe_hash_mismatch_error(recipe_sha256, &observed_sha));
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

            if validated.has_explicit_outputs() != receipt.outputs.is_some() {
                return Err(CliError::input(
                    "invalid_receipt",
                    if validated.has_explicit_outputs() {
                        format!(
                            "recipe {}@{} declares named `outputs`, but receipt is missing `outputs`",
                            validated.id, validated.version
                        )
                    } else {
                        format!(
                            "recipe {}@{} does not declare named `outputs`, but receipt contains `outputs`",
                            validated.id, validated.version
                        )
                    },
                    None,
                    None,
                ));
            }

            if let Some(expected_outputs) = &receipt.outputs {
                if single_input.is_some() {
                    return Err(CliError::usage(format!(
                        "recipe {}@{} declares named `inputs`; use `input_ports`",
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
                for port_name in port_decompress.keys() {
                    match validated.input_specs.get(port_name) {
                        None => {
                            return Err(CliError::input(
                                "invalid_receipt",
                                format!(
                                    "receipt `decompress` references unknown input port `{port_name}` for recipe {}@{}",
                                    validated.id, validated.version
                                ),
                                None,
                                None,
                            )
                            .with_port(port_name));
                        }
                        Some(spec) if spec.variadic => {
                            return Err(CliError::input(
                                "invalid_receipt",
                                format!(
                                    "receipt cannot combine decompress with variadic input port `{port_name}` for recipe {}@{}",
                                    validated.id, validated.version
                                ),
                                None,
                                None,
                            )
                            .with_port(port_name));
                        }
                        Some(_) => {}
                    }
                }
                for provided in input_ports.keys() {
                    if !validated.input_specs.contains_key(provided) {
                        return Err(CliError::usage(format!(
                            "unknown input port `{provided}` for recipe {}@{}",
                            validated.id, validated.version
                        ))
                        .with_port(provided));
                    }
                }
                for provided in output_ports_map.keys() {
                    if !validated.outputs.iter().any(|b| b.name == *provided) {
                        return Err(CliError::usage(format!(
                            "unknown output port `{provided}` for recipe {}@{}",
                            validated.id, validated.version
                        ))
                        .with_port(provided));
                    }
                }
                if expected_outputs.len() != validated.outputs.len()
                    || !validated
                        .outputs
                        .iter()
                        .all(|b| expected_outputs.contains_key(&b.name))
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
                if receipt.inputs.len() != validated.input_specs.len()
                    || !validated
                        .input_specs
                        .keys()
                        .all(|n| receipt.inputs.contains_key(n))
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

                let mut streams = RecipeInputStreams::default();
                for (port_name, spec) in &validated.input_specs {
                    let val = input_ports.get(port_name).ok_or_else(|| {
                        CliError::usage(format!(
                            "missing required input port `{port_name}` for recipe {}@{}",
                            validated.id, validated.version
                        ))
                        .with_port(port_name)
                    })?;
                    let expected_in = &receipt.inputs[port_name];
                    if spec.variadic {
                        let items: Vec<InputSource> = match val {
                            PortInputValue::Single(s) => vec![s.clone()],
                            PortInputValue::Variadic(v) => v.clone(),
                        };
                        if (items.len() as u64) < spec.min_items {
                            return Err(CliError::usage(format!(
                                "variadic input port `{port_name}` requires at least {} item(s) for recipe {}@{}",
                                spec.min_items, validated.id, validated.version
                            ))
                            .with_port(port_name));
                        }
                        let mut item_digests = Vec::with_capacity(items.len());
                        let mut readers: Vec<Box<dyn BufRead + Send>> =
                            Vec::with_capacity(items.len());
                        for item in &items {
                            item_digests
                                .push(hash_input_source(item).map_err(|e| e.with_port(port_name))?);
                            let opened =
                                open_input_source("", port_name, item, None, &limits, false)?;
                            readers.push(opened.reader);
                        }
                        let observed = StreamDigest::from_variadic_items(&item_digests)?;
                        if observed != *expected_in {
                            return Err(digest_mismatch_error(
                                &format!("input port `{port_name}`"),
                                expected_in,
                                &observed,
                            )
                            .with_port(port_name));
                        }
                        streams.variadic.insert(port_name.clone(), readers);
                    } else {
                        let src = expect_single_source(port_name, val, None)?;
                        let observed =
                            hash_input_source(&src).map_err(|e| e.with_port(port_name))?;
                        if observed != *expected_in {
                            return Err(digest_mismatch_error(
                                &format!("input port `{port_name}`"),
                                expected_in,
                                &observed,
                            )
                            .with_port(port_name));
                        }
                        let codec = port_decompress.get(port_name).copied();
                        let opened = open_input_source("", port_name, &src, codec, &limits, false)?;
                        streams.single.insert(port_name.clone(), opened.reader);
                    }
                }

                let mut writers: BTreeMap<String, Box<dyn Write + Send>> = BTreeMap::new();
                let mut handles: BTreeMap<String, SharedCaptureHandle> = BTreeMap::new();
                for binding in &validated.outputs {
                    let (w, h) = SharedCaptureWriter::new(Box::new(io::sink()), 0);
                    writers.insert(binding.name.clone(), Box::new(w));
                    handles.insert(binding.name.clone(), h);
                }

                run_recipe_named_outputs(&validated, &mut streams, &mut writers, &limits)?;
                drop(streams);
                drop(writers);

                for (port_name, handle) in handles {
                    let cap = handle.finish().map_err(|e| {
                        CliError::io(format!("failed to finalize output `{port_name}`: {e}"))
                            .with_port(&port_name)
                    })?;
                    let expected_out = &expected_outputs[&port_name];
                    if cap.digest != *expected_out {
                        return Err(digest_mismatch_error(
                            &format!("recomputed output `{port_name}`"),
                            expected_out,
                            &cap.digest,
                        )
                        .with_port(&port_name));
                    }
                }

                if !output_ports_map.is_empty() {
                    for (port_name, (_, opath)) in &output_ports_map {
                        let expected_out = &expected_outputs[port_name];
                        let observed = hash_path(opath)?;
                        if observed != *expected_out {
                            return Err(digest_mismatch_error(
                                &format!("output file `{port_name}`"),
                                expected_out,
                                &observed,
                            )
                            .with_port(port_name));
                        }
                    }
                    named_output_file_match = Some(true);
                }

                receipt.output.clone()
            } else if validated.has_explicit_inputs() {
                if single_input.is_some() {
                    return Err(CliError::usage(format!(
                        "recipe {}@{} declares named `inputs`; use `input_ports`",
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
                            "missing required input port `{}` for recipe {}@{}",
                            binding.name, validated.id, validated.version
                        ))
                        .with_port(&binding.name));
                    }
                }
                let unique_inputs = validated.unique_input_names();
                if receipt.inputs.len() != unique_inputs.len()
                    || !unique_inputs
                        .iter()
                        .all(|n| receipt.inputs.contains_key(*n))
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

                let mut single_ports = BTreeMap::new();
                for (port_name, val) in &input_ports {
                    single_ports.insert(
                        port_name.clone(),
                        expect_single_source(port_name, val, None)?,
                    );
                }

                verify_multi_ports(
                    "",
                    &single_ports,
                    &receipt.inputs,
                    None,
                    &port_decompress,
                    &limits,
                    |readers, sink| run_recipe_multi(&validated, readers, sink, &limits),
                )?
            } else {
                let single_decompress = if let Some(codec) = global_decompress {
                    Some(codec)
                } else {
                    port_decompress.get("input").copied()
                };
                if !input_ports.is_empty() {
                    return Err(CliError::usage(
                        "`input_ports` is not supported when verifying a single-input `recipe` receipt; use `input_utf8`/`input_path`/`input_base64`",
                    ));
                }
                if single_decompress == Some(DecompressCodec::Gzip)
                    && validated
                        .ordered_steps
                        .first()
                        .is_some_and(|s| s.tool.id == "moonwater.gzip-decompress")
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
                        "single-input recipe receipt `inputs` must contain exactly key `input`",
                        None,
                        None,
                    ));
                }
                let src = single_input.ok_or_else(|| {
                    CliError::usage(
                        "missing input (`input_utf8`, `input_path`, or `input_base64`) for receipt verification",
                    )
                })?;
                verify_single_source(
                    &src,
                    single_decompress,
                    &receipt.inputs["input"],
                    "input port `input`",
                    &limits,
                    |reader, sink| run_recipe(&validated, reader, sink, &limits),
                )?
            }
        }
    };

    let output_file_match = if receipt.outputs.is_some() {
        named_output_file_match
    } else if let Some(ref opath) = output_path {
        let observed = hash_path(opath)?;
        if observed != receipt.output {
            return Err(digest_mismatch_error(
                "output file",
                &receipt.output,
                &observed,
            ));
        }
        Some(true)
    } else {
        None
    };

    if receipt.outputs.is_none() && recomputed_output != receipt.output {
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
    let mut map = match parse_json(&report.to_canonical_json()?)
        .map_err(|e| CliError::io(format!("failed to serialize verification report: {e}")))?
    {
        JsonValue::Object(m) => m,
        _ => return Err(CliError::io("verification report must be a JSON object")),
    };
    map.insert(
        "scientificValidation".to_string(),
        JsonValue::String("not-provided".to_string()),
    );
    Ok(JsonValue::Object(map).to_canonical_string())
}

fn tool_redact_reproducer(
    args: &BTreeMap<String, RpcValue>,
    ctx: &SessionContext,
) -> Result<String, CliError> {
    let format = required_str(args, "format")?;
    if !matches!(format, "fasta" | "fastq" | "bed" | "vcf" | "bam") {
        return Err(CliError::config(format!(
            "invalid `format` `{format}`; expected fasta, fastq, bed, vcf, or bam"
        )));
    }
    let output_path_raw = optional_str(args, "output_path")?;
    if output_path_raw.is_some() {
        ctx.require_writable("output_path")?;
    }
    let output_path = output_path_raw.map(|p| ctx.resolve_path(p)).transpose()?;
    let limits = parse_limits(args)?;
    let seed = match args.get("seed") {
        None | Some(RpcValue::Null) => 42i64,
        Some(v) => v
            .as_i64()
            .ok_or_else(|| CliError::config("`seed` must be an integer in 0..=9007199254740991"))?,
    };
    if !(0..=9_007_199_254_740_991).contains(&seed) {
        return Err(CliError::config(
            "`seed` must be an integer in 0..=9007199254740991",
        ));
    }

    let src = parse_optional_single_input(args, ctx)?.ok_or_else(|| {
        CliError::usage("`moonwater_redact_reproducer` requires one of `input_utf8`, `input_path`, or `input_base64`")
    })?;

    let (tool_spec, config_val) = if format == "bam" {
        let mut cfg = BTreeMap::new();
        cfg.insert(
            "auxTagPolicy".to_string(),
            JsonValue::String(
                optional_str(args, "aux_tag_policy")?
                    .unwrap_or("strip_identifying")
                    .to_string(),
            ),
        );
        let compression_level = match args.get("compression_level") {
            None | Some(RpcValue::Null) => 6i64,
            Some(v) => v
                .as_i64()
                .ok_or_else(|| CliError::config("`compression_level` must be an integer 0..=9"))?,
        };
        cfg.insert(
            "compressionLevel".to_string(),
            JsonValue::Int(compression_level),
        );
        cfg.insert(
            "requireBgzfEof".to_string(),
            JsonValue::Bool(optional_bool(args, "require_bgzf_eof")?.unwrap_or(false)),
        );
        cfg.insert(
            "scrubHeaders".to_string(),
            JsonValue::Bool(optional_bool(args, "scrub_headers")?.unwrap_or(true)),
        );
        cfg.insert(
            "scrubReadNames".to_string(),
            JsonValue::Bool(optional_bool(args, "scrub_read_names")?.unwrap_or(true)),
        );
        cfg.insert(
            "scrubSequences".to_string(),
            JsonValue::Bool(optional_bool(args, "scrub_sequences")?.unwrap_or(true)),
        );
        cfg.insert("seed".to_string(), JsonValue::Int(seed));
        ("moonwater.bam-redact@1.0.0", JsonValue::Object(cfg))
    } else {
        let mut cfg = BTreeMap::new();
        cfg.insert(
            "chromPolicy".to_string(),
            JsonValue::String(
                optional_str(args, "chrom_policy")?
                    .unwrap_or("keep")
                    .to_string(),
            ),
        );
        cfg.insert(
            "coordinateShift".to_string(),
            JsonValue::String(
                optional_str(args, "coordinate_shift")?
                    .unwrap_or("random_offset")
                    .to_string(),
            ),
        );
        cfg.insert("format".to_string(), JsonValue::String(format.to_string()));
        cfg.insert(
            "infoPolicy".to_string(),
            JsonValue::String(
                optional_str(args, "info_policy")?
                    .unwrap_or("clear")
                    .to_string(),
            ),
        );
        cfg.insert(
            "preserveMateSuffix".to_string(),
            JsonValue::Bool(optional_bool(args, "preserve_mate_suffix")?.unwrap_or(true)),
        );
        cfg.insert(
            "qualities".to_string(),
            JsonValue::String(
                optional_str(args, "qualities")?
                    .unwrap_or("keep")
                    .to_string(),
            ),
        );
        cfg.insert("seed".to_string(), JsonValue::Int(seed));
        ("moonwater.redact@1.0.0", JsonValue::Object(cfg))
    };

    let tool = find_tool(tool_spec)?;
    let config_canonical = config_val.to_canonical_string();
    validate_tool_config(tool, config_canonical.as_bytes())?;

    let (in_digest, out_res) = run_single_with_output(
        &src,
        None,
        output_path.as_deref(),
        ctx.max_inline_bytes,
        &limits,
        true,
        |reader, writer| run_tool(tool, config_canonical.as_bytes(), reader, writer, &limits),
    )
    .map_err(|e| e.with_tool_if_none(tool.id))?;
    let in_digest = in_digest.ok_or_else(|| CliError::io("missing input digest"))?;

    let mut root = BTreeMap::new();
    root.insert("config".to_string(), config_val);
    root.insert("format".to_string(), JsonValue::String(format.to_string()));
    root.insert(
        "inputBytes".to_string(),
        JsonValue::Int(i64::try_from(in_digest.bytes).unwrap_or(i64::MAX)),
    );
    root.insert(
        "inputSha256".to_string(),
        JsonValue::String(in_digest.sha256),
    );
    root.insert(
        "outputBytes".to_string(),
        JsonValue::Int(i64::try_from(out_res.digest.bytes).unwrap_or(i64::MAX)),
    );
    if let Some(ref opath) = output_path_raw {
        root.insert(
            "outputPath".to_string(),
            JsonValue::String(opath.to_string()),
        );
    }
    root.insert(
        "outputSha256".to_string(),
        JsonValue::String(out_res.digest.sha256),
    );
    if let Some(text) = out_res.inline_utf8 {
        root.insert("outputTruncatedInline".to_string(), JsonValue::Bool(false));
        root.insert("outputUtf8".to_string(), JsonValue::String(text));
    } else if format == "bam" {
        if let Some(raw_bytes) = out_res.inline_raw {
            root.insert(
                "outputBase64".to_string(),
                JsonValue::String(encode_base64(&raw_bytes)),
            );
            root.insert("outputTruncatedInline".to_string(), JsonValue::Bool(false));
        } else {
            root.insert("outputTruncatedInline".to_string(), JsonValue::Bool(true));
        }
    } else {
        root.insert("outputTruncatedInline".to_string(), JsonValue::Bool(true));
    }
    root.insert(
        "privacyNotice".to_string(),
        JsonValue::String(
            "Non-cryptographic structural scrambler for bug reproducers only; not encryption or legal HIPAA Safe Harbor / GDPR certification."
                .to_string(),
        ),
    );
    root.insert(
        "scientificValidation".to_string(),
        JsonValue::String("not-provided".to_string()),
    );
    root.insert("seed".to_string(), JsonValue::Int(seed));
    root.insert(
        "tool".to_string(),
        JsonValue::String(format!("{}@{}", tool.id, tool.version)),
    );
    Ok(JsonValue::Object(root).to_canonical_string())
}

fn tool_vendor_tool(
    args: &BTreeMap<String, RpcValue>,
    ctx: &SessionContext,
) -> Result<String, CliError> {
    ctx.require_writable("moonwater_vendor_tool")?;
    let spec = required_str(args, "tool")?;
    let out_dir_raw = required_str(args, "out_dir")?;
    let force = optional_bool(args, "force")?.unwrap_or(false);

    let out_dir = ctx.resolve_path(out_dir_raw)?;
    let tool = vendor::find_vendor_tool(spec)?;
    ctx.resolve_vendor_destination(&out_dir, tool)?;
    let written = vendor::vendor_tool(tool, &out_dir, force)?;

    let mut out = BTreeMap::new();
    out.insert(
        "crateName".to_string(),
        JsonValue::String(tool.crate_name.to_string()),
    );
    out.insert(
        "externalDependencies".to_string(),
        JsonValue::Int(tool.external_dependencies),
    );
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
        "layout".to_string(),
        JsonValue::String(tool.layout.as_str().to_string()),
    );
    out.insert(
        "license".to_string(),
        JsonValue::String("MIT OR Apache-2.0".to_string()),
    );
    out.insert(
        "provenanceNotice".to_string(),
        JsonValue::String(
            "Upstream Moonwater conformance evidence applies only to the unmodified vendored version."
                .to_string(),
        ),
    );
    out.insert(
        "scientificValidation".to_string(),
        JsonValue::String("not-provided".to_string()),
    );
    out.insert(
        "tool".to_string(),
        JsonValue::String(format!("{}@{}", tool.id, tool.version)),
    );
    Ok(JsonValue::Object(out).to_canonical_string())
}

fn tool_compile_recipe(
    args: &BTreeMap<String, RpcValue>,
    ctx: &SessionContext,
) -> Result<String, CliError> {
    ctx.require_writable("moonwater_compile_recipe")?;
    let recipe_text = load_json_doc_arg(args, "recipe", "recipe_path", ctx, true)?;
    let out_dir = ctx.resolve_path(required_str(args, "out_dir")?)?;
    let target = match optional_str(args, "target")? {
        Some(raw) => CompileTarget::parse(raw)?,
        None => CompileTarget::Native,
    };
    let profile = match optional_str(args, "profile")? {
        Some(raw) => CompileProfile::parse(raw)?,
        None => CompileProfile::Release,
    };

    let emit_only_opt = optional_bool(args, "emit_only")?;
    let compile_opt = optional_bool(args, "compile")?;
    let emit_only = match (emit_only_opt, compile_opt) {
        (Some(eo), Some(c)) if eo == c => {
            return Err(CliError::usage(
                "conflicting `emit_only` and `compile` arguments",
            ));
        }
        (Some(eo), _) => eo,
        (None, Some(c)) => !c,
        (None, None) => true,
    };

    let force = optional_bool(args, "force")?.unwrap_or(false);
    let fuse = optional_bool(args, "fuse")?.unwrap_or(true);
    let offline = !optional_bool(args, "no_offline")?.unwrap_or(false);
    let target_dir = optional_str(args, "target_dir")?
        .map(|p| ctx.resolve_path(p))
        .transpose()?;
    let verify_input = optional_str(args, "verify_input")?
        .map(|p| ctx.resolve_path(p))
        .transpose()?;

    let mut verify_input_ports = BTreeMap::new();
    if let Some(val) = args.get("verify_input_ports") {
        let Some(map) = val.as_object() else {
            return Err(CliError::usage(
                "`verify_input_ports` must be an object mapping port name to file path",
            ));
        };
        for (port, pval) in map {
            if port.is_empty() {
                return Err(CliError::usage(
                    "`verify_input_ports` port name must be non-empty",
                ));
            }
            let raw_path = pval.as_str().ok_or_else(|| {
                CliError::usage("`verify_input_ports` values must be file path strings")
                    .with_port(port)
            })?;
            verify_input_ports.insert(port.clone(), ctx.resolve_path(raw_path)?);
        }
    }

    let opts = CompileOptions {
        out_dir,
        target,
        profile,
        emit_only,
        offline,
        force,
        fuse,
        target_dir,
        verify_input,
        verify_input_ports,
    };

    let report = compile_recipe_str(&recipe_text, &opts)?;
    let manifest_val = parse_json(&report.manifest_json)
        .map_err(|e| CliError::io(format!("invalid compile-recipe manifest JSON: {e}")))?;

    let mut root = BTreeMap::new();
    root.insert("abi".to_string(), JsonValue::String(report.abi));
    root.insert(
        "artifactPath".to_string(),
        match report.artifact_path {
            Some(p) => JsonValue::String(p.display().to_string()),
            None => JsonValue::Null,
        },
    );
    root.insert(
        "artifactSha256".to_string(),
        match report.artifact_sha256 {
            Some(s) => JsonValue::String(s),
            None => JsonValue::Null,
        },
    );
    root.insert(
        "cacheKeySha256".to_string(),
        JsonValue::String(report.cache_key_sha256),
    );
    root.insert("emitOnly".to_string(), JsonValue::Bool(report.emit_only));
    root.insert(
        "filesWritten".to_string(),
        JsonValue::Array(
            report
                .files_written
                .iter()
                .map(|p| JsonValue::String(p.display().to_string()))
                .collect(),
        ),
    );
    root.insert("manifest".to_string(), manifest_val);
    root.insert(
        "manifestPath".to_string(),
        JsonValue::String(report.manifest_path.display().to_string()),
    );
    root.insert(
        "profile".to_string(),
        JsonValue::String(report.profile.as_str().to_string()),
    );
    root.insert("recipeId".to_string(), JsonValue::String(report.recipe_id));
    root.insert(
        "recipeSha256".to_string(),
        JsonValue::String(report.recipe_sha256),
    );
    root.insert(
        "recipeVersion".to_string(),
        JsonValue::String(report.recipe_version),
    );
    root.insert(
        "scientificValidation".to_string(),
        JsonValue::String(report.scientific_validation.to_string()),
    );
    root.insert(
        "target".to_string(),
        JsonValue::String(report.target.as_str().to_string()),
    );
    Ok(JsonValue::Object(root).to_canonical_string())
}

// ---------------------------------------------------------------------------
// Argument parsing & I/O helpers
// ---------------------------------------------------------------------------

fn required_str<'a>(args: &'a BTreeMap<String, RpcValue>, key: &str) -> Result<&'a str, CliError> {
    let val = args
        .get(key)
        .and_then(RpcValue::as_str)
        .ok_or_else(|| CliError::usage(format!("missing required string argument `{key}`")))?;
    if val.is_empty() {
        return Err(CliError::usage(format!(
            "argument `{key}` must be non-empty"
        )));
    }
    Ok(val)
}

fn optional_str<'a>(
    args: &'a BTreeMap<String, RpcValue>,
    key: &str,
) -> Result<Option<&'a str>, CliError> {
    match args.get(key) {
        None | Some(RpcValue::Null) => Ok(None),
        Some(RpcValue::String(s)) => {
            if s.is_empty() {
                return Err(CliError::usage(format!(
                    "argument `{key}` must be non-empty"
                )));
            }
            Ok(Some(s.as_str()))
        }
        Some(_) => Err(CliError::usage(format!(
            "argument `{key}` must be a string"
        ))),
    }
}

fn optional_bool(args: &BTreeMap<String, RpcValue>, key: &str) -> Result<Option<bool>, CliError> {
    match args.get(key) {
        None | Some(RpcValue::Null) => Ok(None),
        Some(v) => v
            .as_bool()
            .map(Some)
            .ok_or_else(|| CliError::usage(format!("argument `{key}` must be a boolean"))),
    }
}

fn load_json_doc_arg(
    args: &BTreeMap<String, RpcValue>,
    inline_key: &str,
    path_key: &str,
    ctx: &SessionContext,
    is_recipe: bool,
) -> Result<String, CliError> {
    load_optional_json_doc_arg(args, inline_key, path_key, ctx, is_recipe)?.ok_or_else(|| {
        CliError::usage(format!(
            "specify exactly one of `{inline_key}` or `{path_key}`"
        ))
    })
}

fn load_optional_json_doc_arg(
    args: &BTreeMap<String, RpcValue>,
    inline_key: &str,
    path_key: &str,
    ctx: &SessionContext,
    is_recipe: bool,
) -> Result<Option<String>, CliError> {
    let inline_val = args
        .get(inline_key)
        .filter(|v| !matches!(v, RpcValue::Null));
    let path_val = optional_str(args, path_key)?;

    match (inline_val, path_val) {
        (Some(_), Some(_)) => Err(CliError::usage(format!(
            "specify only one of `{inline_key}` or `{path_key}`"
        ))),
        (Some(val), None) => match val {
            RpcValue::String(s) => Ok(Some(s.clone())),
            RpcValue::Object(_) => Ok(Some(val.to_raw_json())),
            _ => Err(if is_recipe {
                CliError::incompatible_recipe(format!(
                    "`{inline_key}` must be a JSON object or JSON string"
                ))
            } else {
                CliError::usage(format!(
                    "`{inline_key}` must be a JSON object or JSON string"
                ))
            }),
        },
        (None, Some(raw_path)) => {
            let resolved = ctx.resolve_path(raw_path)?;
            let text = fs::read_to_string(&resolved)
                .map_err(|e| CliError::io(format!("failed to read `{path_key}`: {e}")))?;
            Ok(Some(text))
        }
        (None, None) => Ok(None),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DecompressCodec {
    Gzip,
}

impl DecompressCodec {
    const fn as_str(self) -> &'static str {
        match self {
            DecompressCodec::Gzip => "gzip",
        }
    }
}

fn parse_decompress_codec(raw: &str) -> Result<DecompressCodec, CliError> {
    match raw {
        "gzip" => Ok(DecompressCodec::Gzip),
        other => Err(CliError::config(format!(
            "unsupported decompress codec `{other}`; supported codecs: gzip"
        ))),
    }
}

fn parse_decompress_arg(
    args: &BTreeMap<String, RpcValue>,
) -> Result<Option<DecompressCodec>, CliError> {
    optional_str(args, "decompress")?
        .map(parse_decompress_codec)
        .transpose()
}

fn parse_decompress_ports_arg(
    args: &BTreeMap<String, RpcValue>,
) -> Result<BTreeMap<String, DecompressCodec>, CliError> {
    let mut out = BTreeMap::new();
    let Some(val) = args
        .get("decompress_ports")
        .filter(|v| !matches!(v, RpcValue::Null))
    else {
        return Ok(out);
    };
    let Some(map) = val.as_object() else {
        return Err(CliError::usage(
            "`decompress_ports` must be an object mapping port name to \"gzip\"",
        ));
    };
    for (port, cval) in map {
        if port.is_empty() {
            return Err(CliError::usage(
                "`decompress_ports` port name must be non-empty",
            ));
        }
        let raw = cval.as_str().ok_or_else(|| {
            CliError::config("`decompress_ports` codec must be a string (\"gzip\")").with_port(port)
        })?;
        let codec = parse_decompress_codec(raw).map_err(|e| e.with_port(port))?;
        out.insert(port.clone(), codec);
    }
    Ok(out)
}

fn make_receipt_decompress(
    global: Option<DecompressCodec>,
    ports: &BTreeMap<String, DecompressCodec>,
) -> ReceiptDecompress {
    if let Some(codec) = global {
        ReceiptDecompress::Global(codec.as_str().to_string())
    } else if !ports.is_empty() {
        ReceiptDecompress::Ports(
            ports
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().to_string()))
                .collect(),
        )
    } else {
        ReceiptDecompress::None
    }
}

fn port_forbids_gzip_decompress(tool_id: &str, port_name: &str) -> bool {
    matches!(
        (tool_id, port_name),
        ("moonwater.bam-depth", "alignments")
            | ("moonwater.bam-allele-counts", "alignments")
            | ("moonwater.bam-bin-counts", "alignments")
            | ("moonwater.bam-longread-qc", "alignments")
            | ("moonwater.mlp-infer", "model")
            | ("moonwater.linear-infer", "model")
            | ("moonwater.tree-infer", "model")
            | ("moonwater.gzip-decompress", _)
            | ("moonwater.bam-stats", _)
            | ("moonwater.bam-umi-stats", _)
            | ("moonwater.bam-mod-pileup", _)
            | ("moonwater.bam-redact", _)
            | ("moonwater.bam-cat", _)
            | ("moonwater.bam-filter", _)
            | ("moonwater.bam-index", _)
            | ("moonwater.bam-merge", _)
            | ("moonwater.bam-sort", _)
            | ("moonwater.bam-time-slice", _)
            | ("moonwater.bcf-to-vcf", _)
    )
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

fn parse_limits(args: &BTreeMap<String, RpcValue>) -> Result<ExecLimits, CliError> {
    let mut limits = ExecLimits::default();
    let Some(val) = args.get("limits").filter(|v| !matches!(v, RpcValue::Null)) else {
        return Ok(limits);
    };
    let Some(map) = val.as_object() else {
        return Err(CliError::config("`limits` must be a JSON object"));
    };
    for (key, v) in map {
        match key.as_str() {
            "maxRecordBytes" => {
                limits.max_record_bytes = v.as_usize().ok_or_else(|| {
                    CliError::config("`limits.maxRecordBytes` must be a non-negative integer")
                })?;
            }
            "maxLineBytes" => {
                limits.max_line_bytes = v.as_usize().ok_or_else(|| {
                    CliError::config("`limits.maxLineBytes` must be a non-negative integer")
                })?;
            }
            "maxRecords" => {
                limits.max_records = v.as_usize().ok_or_else(|| {
                    CliError::config("`limits.maxRecords` must be a non-negative integer")
                })?;
            }
            "maxDistinctKmers" => {
                limits.max_distinct_kmers = v.as_usize().ok_or_else(|| {
                    CliError::config("`limits.maxDistinctKmers` must be a non-negative integer")
                })?;
            }
            "maxLeadingEmptyLines" => {
                limits.max_leading_empty_lines = v.as_u64().ok_or_else(|| {
                    CliError::config("`limits.maxLeadingEmptyLines` must be a non-negative integer")
                })?;
            }
            "maxInputBytes" => {
                limits.max_input_bytes = v.as_usize().ok_or_else(|| {
                    CliError::config("`limits.maxInputBytes` must be a non-negative integer")
                })?;
            }
            "maxOutputBytes" => {
                limits.max_output_bytes = v.as_usize().ok_or_else(|| {
                    CliError::config("`limits.maxOutputBytes` must be a non-negative integer")
                })?;
            }
            "maxDecompressedBytes" => {
                limits.max_decompressed_bytes = v.as_u64().ok_or_else(|| {
                    CliError::config("`limits.maxDecompressedBytes` must be a non-negative integer")
                })?;
            }
            "threads" => {
                let n = v.as_usize().ok_or_else(|| {
                    CliError::config("`limits.threads` must be a positive integer >= 1")
                })?;
                if n == 0 {
                    return Err(CliError::config("`limits.threads` must be >= 1"));
                }
                limits.threads = n;
            }
            other => {
                return Err(CliError::config(format!(
                    "unknown key `{other}` in `limits`"
                )));
            }
        }
    }
    Ok(limits)
}

#[derive(Debug, Clone)]
enum InputSource {
    Path(PathBuf),
    Bytes(Vec<u8>),
}

fn parse_optional_single_input(
    args: &BTreeMap<String, RpcValue>,
    ctx: &SessionContext,
) -> Result<Option<InputSource>, CliError> {
    let utf8_opt = args
        .get("input_utf8")
        .filter(|v| !matches!(v, RpcValue::Null));
    let path_opt = args
        .get("input_path")
        .filter(|v| !matches!(v, RpcValue::Null));
    let b64_opt = args
        .get("input_base64")
        .filter(|v| !matches!(v, RpcValue::Null));

    let count = usize::from(utf8_opt.is_some())
        + usize::from(path_opt.is_some())
        + usize::from(b64_opt.is_some());
    if count > 1 {
        return Err(CliError::usage(
            "specify at most one of `input_utf8`, `input_path`, or `input_base64`",
        ));
    }

    if let Some(v) = utf8_opt {
        let s = v
            .as_str()
            .ok_or_else(|| CliError::usage("`input_utf8` must be a string"))?;
        Ok(Some(InputSource::Bytes(s.as_bytes().to_vec())))
    } else if let Some(v) = path_opt {
        let raw = v
            .as_str()
            .ok_or_else(|| CliError::usage("`input_path` must be a string"))?;
        Ok(Some(InputSource::Path(ctx.resolve_path(raw)?)))
    } else if let Some(v) = b64_opt {
        let raw = v
            .as_str()
            .ok_or_else(|| CliError::usage("`input_base64` must be a string"))?;
        let decoded = decode_base64(raw)?;
        Ok(Some(InputSource::Bytes(decoded)))
    } else {
        Ok(None)
    }
}

#[derive(Debug, Clone)]
enum PortInputValue {
    Single(InputSource),
    Variadic(Vec<InputSource>),
}

fn parse_single_port_source(
    port_label: &str,
    spec: &RpcValue,
    port_for_err: &str,
    ctx: &SessionContext,
) -> Result<InputSource, CliError> {
    match spec {
        RpcValue::String(raw_path) => Ok(InputSource::Path(
            ctx.resolve_path(raw_path)
                .map_err(|e| e.with_port(port_for_err))?,
        )),
        RpcValue::Object(obj) => {
            let p_opt = obj.get("path").filter(|v| !matches!(v, RpcValue::Null));
            let u_opt = obj.get("utf8").filter(|v| !matches!(v, RpcValue::Null));
            let b_opt = obj.get("base64").filter(|v| !matches!(v, RpcValue::Null));
            for k in obj.keys() {
                if !matches!(k.as_str(), "path" | "utf8" | "base64") {
                    return Err(
                        CliError::usage(format!("unexpected key `{k}` in `{port_label}`"))
                            .with_port(port_for_err),
                    );
                }
            }
            let count = usize::from(p_opt.is_some())
                + usize::from(u_opt.is_some())
                + usize::from(b_opt.is_some());
            if count != 1 {
                return Err(CliError::usage(format!(
                    "`{port_label}` must specify exactly one of `path`, `utf8`, or `base64`"
                ))
                .with_port(port_for_err));
            }
            if let Some(v) = p_opt {
                let raw_path = v.as_str().ok_or_else(|| {
                    CliError::usage(format!("`{port_label}.path` must be a string"))
                        .with_port(port_for_err)
                })?;
                Ok(InputSource::Path(
                    ctx.resolve_path(raw_path)
                        .map_err(|e| e.with_port(port_for_err))?,
                ))
            } else if let Some(v) = u_opt {
                let s = v.as_str().ok_or_else(|| {
                    CliError::usage(format!("`{port_label}.utf8` must be a string"))
                        .with_port(port_for_err)
                })?;
                Ok(InputSource::Bytes(s.as_bytes().to_vec()))
            } else {
                let raw = b_opt.and_then(RpcValue::as_str).ok_or_else(|| {
                    CliError::usage(format!("`{port_label}.base64` must be a string"))
                        .with_port(port_for_err)
                })?;
                Ok(InputSource::Bytes(
                    decode_base64(raw).map_err(|e| e.with_port(port_for_err))?,
                ))
            }
        }
        _ => Err(CliError::usage(format!(
            "`{port_label}` must be a file path string or an object with `path`/`utf8`/`base64`"
        ))
        .with_port(port_for_err)),
    }
}

fn parse_input_ports_arg(
    args: &BTreeMap<String, RpcValue>,
    ctx: &SessionContext,
) -> Result<BTreeMap<String, PortInputValue>, CliError> {
    let mut out = BTreeMap::new();
    let Some(val) = args
        .get("input_ports")
        .filter(|v| !matches!(v, RpcValue::Null))
    else {
        return Ok(out);
    };
    let Some(map) = val.as_object() else {
        return Err(CliError::usage("`input_ports` must be a JSON object"));
    };
    for (port, spec) in map {
        if port.is_empty() {
            return Err(CliError::usage("`input_ports` port name must be non-empty"));
        }
        let parsed = match spec {
            RpcValue::Array(items) => {
                let mut srcs = Vec::with_capacity(items.len());
                for (idx, item) in items.iter().enumerate() {
                    let label = format!("input_ports.{port}[{idx}]");
                    srcs.push(parse_single_port_source(&label, item, port, ctx)?);
                }
                PortInputValue::Variadic(srcs)
            }
            other => PortInputValue::Single(parse_single_port_source(
                &format!("input_ports.{port}"),
                other,
                port,
                ctx,
            )?),
        };
        out.insert(port.clone(), parsed);
    }
    Ok(out)
}

fn expect_single_source(
    port: &str,
    val: &PortInputValue,
    tool_id: Option<&str>,
) -> Result<InputSource, CliError> {
    match val {
        PortInputValue::Single(src) => Ok(src.clone()),
        PortInputValue::Variadic(_) => {
            let err = CliError::usage(format!(
                "input port `{port}` is not variadic; expected a single input source, not an array"
            ))
            .with_port(port);
            Err(match tool_id {
                Some(t) => err.with_tool(t),
                None => err,
            })
        }
    }
}

fn parse_output_ports_arg(
    args: &BTreeMap<String, RpcValue>,
    ctx: &SessionContext,
    require_writable: bool,
) -> Result<BTreeMap<String, (String, PathBuf)>, CliError> {
    let mut out = BTreeMap::new();
    let Some(val) = args
        .get("output_ports")
        .filter(|v| !matches!(v, RpcValue::Null))
    else {
        return Ok(out);
    };
    let Some(map) = val.as_object() else {
        return Err(CliError::usage(
            "`output_ports` must be a JSON object mapping output port names to file paths",
        ));
    };
    if !map.is_empty() && require_writable {
        ctx.require_writable("output_ports")?;
    }
    for (port, pval) in map {
        if port.is_empty() {
            return Err(CliError::usage(
                "`output_ports` port name must be non-empty",
            ));
        }
        let raw_path = pval.as_str().ok_or_else(|| {
            CliError::usage(format!("`output_ports.{port}` must be a file path string"))
                .with_port(port)
        })?;
        let resolved = ctx.resolve_path(raw_path).map_err(|e| e.with_port(port))?;
        out.insert(port.clone(), (raw_path.to_string(), resolved));
    }
    Ok(out)
}

fn resolve_single_source(
    single_input: Option<InputSource>,
    input_ports: &mut BTreeMap<String, PortInputValue>,
    expected_port: &str,
    tool_id: Option<&str>,
) -> Result<InputSource, CliError> {
    if let Some(src) = single_input {
        if !input_ports.is_empty() {
            let err = CliError::usage(
                "cannot combine `input_ports` with `input_utf8`/`input_path`/`input_base64`",
            );
            return Err(match tool_id {
                Some(t) => err.with_tool(t),
                None => err,
            });
        }
        return Ok(src);
    }
    if input_ports.is_empty() {
        let err = CliError::usage(
            "missing input: provide `input_utf8`, `input_path`, `input_base64`, or `input_ports`",
        );
        return Err(match tool_id {
            Some(t) => err.with_tool(t),
            None => err,
        });
    }
    let keys: Vec<String> = input_ports.keys().cloned().collect();
    for k in keys {
        if k != expected_port {
            let err = CliError::usage(format!(
                "unknown input port `{k}` (expected `{expected_port}`)"
            ))
            .with_port(&k);
            return Err(match tool_id {
                Some(t) => err.with_tool(t),
                None => err,
            });
        }
    }
    let val = input_ports.remove(expected_port).ok_or_else(|| {
        let err = CliError::usage(format!("missing input port `{expected_port}`"))
            .with_port(expected_port);
        match tool_id {
            Some(t) => err.with_tool(t),
            None => err,
        }
    })?;
    expect_single_source(expected_port, &val, tool_id)
}

struct SharedCaptureState {
    inner: BufWriter<Box<dyn Write + Send>>,
    hasher: Sha256,
    bytes: u64,
    max_inline_bytes: usize,
    preview: Vec<u8>,
    truncated: bool,
}

#[derive(Clone)]
struct SharedCaptureHandle {
    state: Arc<Mutex<SharedCaptureState>>,
}

impl SharedCaptureHandle {
    fn finish(&self) -> io::Result<OutputCapture> {
        let mut guard = self.state.lock().expect("capture writer mutex poisoned");
        guard.inner.flush()?;
        let digest = StreamDigest::new(hex_digest(guard.hasher.clone().finalize()), guard.bytes);
        if guard.truncated {
            return Ok(OutputCapture {
                digest,
                inline_utf8: None,
                inline_raw: None,
            });
        }
        let raw = std::mem::take(&mut guard.preview);
        match String::from_utf8(raw) {
            Ok(s) => Ok(OutputCapture {
                digest,
                inline_utf8: Some(s),
                inline_raw: None,
            }),
            Err(err) => Ok(OutputCapture {
                digest,
                inline_utf8: None,
                inline_raw: Some(err.into_bytes()),
            }),
        }
    }
}

struct SharedCaptureWriter {
    state: Arc<Mutex<SharedCaptureState>>,
}

impl SharedCaptureWriter {
    fn new(inner: Box<dyn Write + Send>, max_inline_bytes: usize) -> (Self, SharedCaptureHandle) {
        let state = Arc::new(Mutex::new(SharedCaptureState {
            inner: BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, inner),
            hasher: Sha256::new(),
            bytes: 0,
            max_inline_bytes,
            preview: Vec::new(),
            truncated: false,
        }));
        (
            Self {
                state: Arc::clone(&state),
            },
            SharedCaptureHandle { state },
        )
    }
}

impl Write for SharedCaptureWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self.state.lock().expect("capture writer mutex poisoned");
        let n = guard.inner.write(buf)?;
        if n > 0 {
            let chunk = &buf[..n];
            guard.hasher.update(chunk);
            guard.bytes = guard.bytes.saturating_add(n as u64);
            if !guard.truncated {
                if guard.preview.len().saturating_add(n) <= guard.max_inline_bytes {
                    guard.preview.extend_from_slice(chunk);
                } else {
                    guard.truncated = true;
                    guard.preview.clear();
                }
            }
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut guard = self.state.lock().expect("capture writer mutex poisoned");
        guard.inner.flush()
    }
}

struct LazyMcpItemReader {
    src: InputSource,
    inner: Option<Box<dyn io::Read>>,
    hasher: Option<(Sha256, u64)>,
    digests: Option<std::rc::Rc<std::cell::RefCell<Vec<StreamDigest>>>>,
    finalized: bool,
}

impl io::Read for LazyMcpItemReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.inner.is_none() && !self.finalized {
            let r: Box<dyn io::Read> = match &self.src {
                InputSource::Path(path) => {
                    let f = File::open(path)?;
                    Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, f))
                }
                InputSource::Bytes(bytes) => Box::new(Cursor::new(bytes.clone())),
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
            self.inner = None;
            if let (Some((sha, count)), Some(digests)) = (self.hasher.take(), self.digests.as_ref())
            {
                digests
                    .borrow_mut()
                    .push(StreamDigest::new(hex_digest(sha.finalize()), count));
            }
        }
        Ok(n)
    }
}

struct OpenedPort {
    reader: Box<dyn BufRead + Send>,
    handle: Option<crate::sha256::SharedHashHandle>,
    pre_digest: Option<StreamDigest>,
}

fn open_input_source(
    tool_id: &str,
    port_name: &str,
    src: &InputSource,
    decompress: Option<DecompressCodec>,
    limits: &ExecLimits,
    hash_input: bool,
) -> Result<OpenedPort, CliError> {
    let raw_reader: Box<dyn BufRead + Send> = match src {
        InputSource::Path(path) => {
            let file = File::open(path).map_err(|e| {
                let err = CliError::io(format!("failed to open input port `{port_name}`: {e}"))
                    .with_port(port_name);
                if tool_id.is_empty() {
                    err
                } else {
                    err.with_tool(tool_id)
                }
            })?;
            Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
        }
        InputSource::Bytes(bytes) => {
            if decompress.is_none() {
                let pre = if hash_input {
                    Some(StreamDigest::new(
                        crate::sha256::sha256_hex(bytes),
                        bytes.len() as u64,
                    ))
                } else {
                    None
                };
                return Ok(OpenedPort {
                    reader: Box::new(Cursor::new(bytes.clone())),
                    handle: None,
                    pre_digest: pre,
                });
            }
            Box::new(Cursor::new(bytes.clone()))
        }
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
            let gz_config = moonwater_gzip_decompress::Config {};
            let gz_limits = moonwater_gzip_decompress::Limits::new(limits.max_output_bytes);
            let mut decompressed = Vec::new();
            if hash_input {
                let mut hashing_raw = HashingBufReader::new(raw_reader);
                moonwater_gzip_decompress::decompress(
                    &mut hashing_raw,
                    &mut decompressed,
                    &gz_config,
                    &gz_limits,
                )
                .map_err(|e| {
                    let err = map_gzip_boundary_err(e).with_port(port_name);
                    if tool_id.is_empty() {
                        err
                    } else {
                        err.with_tool(tool_id)
                    }
                })?;
                hashing_raw.drain_to_eof().map_err(|e| {
                    let err = CliError::io(format!(
                        "failed to finish hashing compressed port `{port_name}`: {e}"
                    ))
                    .with_port(port_name);
                    if tool_id.is_empty() {
                        err
                    } else {
                        err.with_tool(tool_id)
                    }
                })?;
                let (sha, bytes) = hashing_raw.finish();
                Ok(OpenedPort {
                    reader: Box::new(Cursor::new(decompressed)),
                    handle: None,
                    pre_digest: Some(StreamDigest::new(sha, bytes)),
                })
            } else {
                moonwater_gzip_decompress::decompress(
                    raw_reader,
                    &mut decompressed,
                    &gz_config,
                    &gz_limits,
                )
                .map_err(|e| {
                    let err = map_gzip_boundary_err(e).with_port(port_name);
                    if tool_id.is_empty() {
                        err
                    } else {
                        err.with_tool(tool_id)
                    }
                })?;
                Ok(OpenedPort {
                    reader: Box::new(Cursor::new(decompressed)),
                    handle: None,
                    pre_digest: None,
                })
            }
        }
    }
}

struct OutputCapture {
    digest: StreamDigest,
    inline_utf8: Option<String>,
    inline_raw: Option<Vec<u8>>,
}

struct BoundedInlineHashingWriter<W: Write> {
    inner: BufWriter<W>,
    hasher: Sha256,
    bytes: u64,
    max_inline_bytes: usize,
    preview: Vec<u8>,
    truncated: bool,
}

impl<W: Write> BoundedInlineHashingWriter<W> {
    fn new(inner: W, max_inline_bytes: usize) -> Self {
        Self {
            inner: BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, inner),
            hasher: Sha256::new(),
            bytes: 0,
            max_inline_bytes,
            preview: Vec::new(),
            truncated: false,
        }
    }

    fn finish(mut self) -> io::Result<OutputCapture> {
        self.inner.flush()?;
        let digest = StreamDigest::new(hex_digest(self.hasher.finalize()), self.bytes);
        if self.truncated {
            return Ok(OutputCapture {
                digest,
                inline_utf8: None,
                inline_raw: None,
            });
        }
        match String::from_utf8(self.preview) {
            Ok(s) => Ok(OutputCapture {
                digest,
                inline_utf8: Some(s),
                inline_raw: None,
            }),
            Err(err) => Ok(OutputCapture {
                digest,
                inline_utf8: None,
                inline_raw: Some(err.into_bytes()),
            }),
        }
    }
}

impl<W: Write> Write for BoundedInlineHashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        if n > 0 {
            let chunk = &buf[..n];
            self.hasher.update(chunk);
            self.bytes = self.bytes.saturating_add(n as u64);
            if !self.truncated {
                if self.preview.len().saturating_add(n) <= self.max_inline_bytes {
                    self.preview.extend_from_slice(chunk);
                } else {
                    self.truncated = true;
                    self.preview.clear();
                }
            }
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn run_with_output<F>(
    output_path: Option<&Path>,
    max_inline_bytes: usize,
    f: F,
) -> Result<OutputCapture, CliError>
where
    F: FnOnce(&mut (dyn Write + Send)) -> Result<(), CliError>,
{
    match output_path {
        Some(path) => {
            let file = File::create(path)
                .map_err(|e| CliError::io(format!("failed to create output file: {e}")))?;
            let mut writer = BoundedInlineHashingWriter::new(file, max_inline_bytes);
            if let Err(err) = f(&mut writer) {
                drop(writer);
                let _ = fs::remove_file(path);
                return Err(err);
            }
            writer
                .finish()
                .map_err(|e| CliError::io(format!("failed to flush output file: {e}")))
        }
        None => {
            let mut writer = BoundedInlineHashingWriter::new(io::sink(), max_inline_bytes);
            f(&mut writer)?;
            writer
                .finish()
                .map_err(|e| CliError::io(format!("failed to finalize output digest: {e}")))
        }
    }
}

fn run_single_with_output<F>(
    src: &InputSource,
    decompress: Option<DecompressCodec>,
    output_path: Option<&Path>,
    max_inline_bytes: usize,
    limits: &ExecLimits,
    hash_input: bool,
    f: F,
) -> Result<(Option<StreamDigest>, OutputCapture), CliError>
where
    F: FnOnce(Box<dyn BufRead + Send>, &mut (dyn Write + Send)) -> Result<(), CliError>,
{
    let raw_reader: Box<dyn BufRead + Send> = match src {
        InputSource::Path(path) => {
            let file = File::open(path)
                .map_err(|e| CliError::io(format!("failed to open input file: {e}")))?;
            Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
        }
        InputSource::Bytes(bytes) => Box::new(Cursor::new(bytes.clone())),
    };

    match decompress {
        None => {
            if hash_input {
                let (hashing_reader, handle) = SharedHashingBufReader::new(raw_reader);
                let out_res = run_with_output(output_path, max_inline_bytes, |w| {
                    f(Box::new(hashing_reader), w)
                })?;
                let (mut sha, mut bytes) = handle.snapshot();
                // Early-stopping tools (e.g. seq-detect) may stop before EOF; ensure
                // file receipts bind the complete input stream.
                if let InputSource::Path(path) = src {
                    let expected_len = fs::metadata(path).map(|m| m.len()).ok();
                    if expected_len.is_some_and(|len| bytes < len) {
                        let d = hash_path(path)?;
                        sha = d.sha256;
                        bytes = d.bytes;
                    }
                } else if let InputSource::Bytes(raw) = src {
                    if bytes < raw.len() as u64 {
                        sha = crate::sha256::sha256_hex(raw);
                        bytes = raw.len() as u64;
                    }
                }
                Ok((Some(StreamDigest::new(sha, bytes)), out_res))
            } else {
                let out_res = run_with_output(output_path, max_inline_bytes, |w| f(raw_reader, w))?;
                Ok((None, out_res))
            }
        }
        Some(DecompressCodec::Gzip) => {
            let gz_config = moonwater_gzip_decompress::Config {};
            let gz_limits = moonwater_gzip_decompress::Limits::new(limits.max_output_bytes);
            let mut decompressed = Vec::new();
            let in_digest = if hash_input {
                let mut hashing_raw = HashingBufReader::new(raw_reader);
                moonwater_gzip_decompress::decompress(
                    &mut hashing_raw,
                    &mut decompressed,
                    &gz_config,
                    &gz_limits,
                )
                .map_err(map_gzip_boundary_err)?;
                hashing_raw
                    .drain_to_eof()
                    .map_err(|e| CliError::io(format!("failed to hash compressed input: {e}")))?;
                let (sha, bytes) = hashing_raw.finish();
                Some(StreamDigest::new(sha, bytes))
            } else {
                moonwater_gzip_decompress::decompress(
                    raw_reader,
                    &mut decompressed,
                    &gz_config,
                    &gz_limits,
                )
                .map_err(map_gzip_boundary_err)?;
                None
            };
            let out_res = run_with_output(output_path, max_inline_bytes, |w| {
                f(Box::new(Cursor::new(decompressed)), w)
            })?;
            Ok((in_digest, out_res))
        }
    }
}

fn verify_single_source<F>(
    src: &InputSource,
    decompress: Option<DecompressCodec>,
    expected_input: &StreamDigest,
    field_label: &str,
    limits: &ExecLimits,
    f: F,
) -> Result<StreamDigest, CliError>
where
    F: FnOnce(Box<dyn BufRead + Send>, &mut (dyn Write + Send)) -> Result<(), CliError>,
{
    let raw_digest = hash_input_source(src)?;
    if raw_digest != *expected_input {
        return Err(digest_mismatch_error(
            field_label,
            expected_input,
            &raw_digest,
        ));
    }

    let raw_reader: Box<dyn BufRead + Send> = match src {
        InputSource::Path(path) => {
            let file = File::open(path)
                .map_err(|e| CliError::io(format!("failed to open input file: {e}")))?;
            Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
        }
        InputSource::Bytes(bytes) => Box::new(Cursor::new(bytes.clone())),
    };

    let reader: Box<dyn BufRead + Send> = match decompress {
        None => raw_reader,
        Some(DecompressCodec::Gzip) => {
            let gz_config = moonwater_gzip_decompress::Config {};
            let gz_limits = moonwater_gzip_decompress::Limits::new(limits.max_output_bytes);
            let mut decompressed = Vec::new();
            moonwater_gzip_decompress::decompress(
                raw_reader,
                &mut decompressed,
                &gz_config,
                &gz_limits,
            )
            .map_err(map_gzip_boundary_err)?;
            Box::new(Cursor::new(decompressed))
        }
    };

    let mut sink = crate::sha256::BufferedHashingWriter::new(io::sink());
    f(reader, &mut sink)?;
    let (sha, bytes) = sink
        .finish()
        .map_err(|e| CliError::io(format!("failed to flush verification sink: {e}")))?;
    Ok(StreamDigest::new(sha, bytes))
}

fn verify_multi_ports<F>(
    tool_id: &str,
    input_ports: &BTreeMap<String, InputSource>,
    expected_inputs: &BTreeMap<String, StreamDigest>,
    global_decompress: Option<DecompressCodec>,
    port_decompress: &BTreeMap<String, DecompressCodec>,
    limits: &ExecLimits,
    f: F,
) -> Result<StreamDigest, CliError>
where
    F: FnOnce(
        &mut BTreeMap<String, Box<dyn BufRead + Send>>,
        &mut crate::sha256::BufferedHashingWriter<io::Sink>,
    ) -> Result<(), CliError>,
{
    for (port_name, src) in input_ports {
        let observed = hash_input_source(src).map_err(|e| {
            let e = e.with_port(port_name);
            if tool_id.is_empty() {
                e
            } else {
                e.with_tool(tool_id)
            }
        })?;
        let expected = &expected_inputs[port_name];
        if observed != *expected {
            let err =
                digest_mismatch_error(&format!("input port `{port_name}`"), expected, &observed)
                    .with_port(port_name);
            return Err(if tool_id.is_empty() {
                err
            } else {
                err.with_tool(tool_id)
            });
        }
    }

    let mut readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
    for (port_name, src) in input_ports {
        let codec = if !port_decompress.is_empty() {
            port_decompress.get(port_name).copied()
        } else {
            global_decompress
        };
        let opened = open_input_source(tool_id, port_name, src, codec, limits, false)?;
        readers.insert(port_name.clone(), opened.reader);
    }

    let mut sink = crate::sha256::BufferedHashingWriter::new(io::sink());
    f(&mut readers, &mut sink)?;
    let (sha, bytes) = sink
        .finish()
        .map_err(|e| CliError::io(format!("failed to flush verification sink: {e}")))?;
    Ok(StreamDigest::new(sha, bytes))
}

fn hash_input_source(src: &InputSource) -> Result<StreamDigest, CliError> {
    match src {
        InputSource::Path(path) => hash_path(path),
        InputSource::Bytes(bytes) => Ok(StreamDigest::new(
            crate::sha256::sha256_hex(bytes),
            bytes.len() as u64,
        )),
    }
}

fn hash_path(path: &Path) -> Result<StreamDigest, CliError> {
    let file = File::open(path).map_err(|e| CliError::io(format!("failed to open file: {e}")))?;
    let (sha, bytes) =
        hash_reader(file).map_err(|e| CliError::io(format!("failed to hash file: {e}")))?;
    Ok(StreamDigest::new(sha, bytes))
}

fn write_receipt_path(path: &Path, receipt: &Receipt) -> Result<(), CliError> {
    let body = format!("{}\n", receipt.to_canonical_json()?);
    fs::write(path, body.as_bytes())
        .map_err(|e| CliError::io(format!("failed to write receipt file: {e}")))
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency RFC 4648 Base64 codec
// ---------------------------------------------------------------------------

fn decode_base64(input: &str) -> Result<Vec<u8>, CliError> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if !cleaned.len().is_multiple_of(4) {
        return Err(CliError::usage("invalid base64 length"));
    }

    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for (idx, chunk) in cleaned.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == cleaned.len() / 4;
        let a = val(chunk[0]).ok_or_else(|| CliError::usage("invalid base64 character"))?;
        let b = val(chunk[1]).ok_or_else(|| CliError::usage("invalid base64 character"))?;
        out.push((a << 2) | (b >> 4));

        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err(CliError::usage("invalid base64 padding"));
            }
            break;
        }
        let c = val(chunk[2]).ok_or_else(|| CliError::usage("invalid base64 character"))?;
        out.push((b << 4) | (c >> 2));

        if chunk[3] == b'=' {
            if !is_last {
                return Err(CliError::usage("invalid base64 padding"));
            }
            break;
        }
        let d = val(chunk[3]).ok_or_else(|| CliError::usage("invalid base64 character"))?;
        out.push((c << 6) | d);
    }
    Ok(out)
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut chunks = input.chunks_exact(3);
    for chunk in &mut chunks {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
    }
    match chunks.remainder() {
        [a] => {
            let n = u32::from(*a) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        [a, b] => {
            let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}
