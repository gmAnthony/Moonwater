//! Command-line plumbing shared by Moonwater microtools.
//!
//! This crate holds no scientific behavior. It owns the conventions in
//! `docs/contracts/README.md`: error codes and exit statuses, opening the
//! input stream, explicit or byte-based format selection, and argument
//! scanning. Tools keep their scientific logic in their own crates.

#![forbid(unsafe_code)]

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Cursor, Read, Write};
use std::process::ExitCode;

use moonwater_seqio::{ErrorKind, FastaReader, FastaRecord};

/// Stable error codes. The string form is part of each tool's contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    Usage,
    FormatDetect,
    CompressedInput,
    Parse,
    Overflow,
    Alloc,
    Io,
    /// A tool-specific code, such as `E_QUAL_RANGE`.
    Tool(&'static str),
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Code::Usage => "E_USAGE",
            Code::FormatDetect => "E_FORMAT_DETECT",
            Code::CompressedInput => "E_COMPRESSED_INPUT",
            Code::Parse => "E_PARSE",
            Code::Overflow => "E_OVERFLOW",
            Code::Alloc => "E_ALLOC",
            Code::Io => "E_IO",
            Code::Tool(s) => s,
        }
    }

    /// Process exit status: 2 usage, 4 I/O, 3 everything about the input.
    pub fn exit_status(self) -> u8 {
        match self {
            Code::Usage => 2,
            Code::Io => 4,
            _ => 3,
        }
    }
}

/// A structured tool error. `record` is 1-based; `line` is 1-based.
#[derive(Debug)]
pub struct ToolError {
    pub code: Code,
    pub message: String,
    pub record: Option<u64>,
    pub line: Option<u64>,
    broken_pipe: bool,
}

impl ToolError {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        ToolError {
            code,
            message: message.into(),
            record: None,
            line: None,
            broken_pipe: false,
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(Code::Usage, message)
    }

    /// Attach a 1-based record number.
    pub fn at_record(mut self, record: u64) -> Self {
        self.record = Some(record);
        self
    }

    /// Whether this error is the downstream reader closing the pipe.
    pub fn is_broken_pipe(&self) -> bool {
        self.broken_pipe
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "error[{}]: {}", self.code.as_str(), self.message)?;
        match (self.record, self.line) {
            (Some(r), Some(l)) => write!(f, " (record {r}, line {l})"),
            (Some(r), None) => write!(f, " (record {r})"),
            (None, Some(l)) => write!(f, " (line {l})"),
            (None, None) => Ok(()),
        }
    }
}

impl From<io::Error> for ToolError {
    fn from(e: io::Error) -> Self {
        let mut err = ToolError::new(Code::Io, format!("I/O error: {e}"));
        err.broken_pipe = e.kind() == io::ErrorKind::BrokenPipe;
        err
    }
}

impl From<moonwater_seqio::Error> for ToolError {
    fn from(e: moonwater_seqio::Error) -> Self {
        if let Some(io) = e.io_error() {
            let mut err = ToolError::new(Code::Io, format!("I/O error: {io}"));
            err.broken_pipe = io.kind() == io::ErrorKind::BrokenPipe;
            err.line = e.line();
            err.record = e.record_index().map(|r| r + 1);
            return err;
        }
        let (code, message) = match e.kind() {
            ErrorKind::CompressedInput => (
                Code::CompressedInput,
                "input is compressed (gzip, bzip2, xz, or zstd signature); \
                 decompress it first, for example `zcat in.fastq.gz | <tool>`"
                    .to_string(),
            ),
            ErrorKind::MissingHeader => (Code::Parse, "expected a record header".to_string()),
            ErrorKind::CommentLine => (
                Code::Parse,
                "FASTA comment lines starting with ';' are not supported".to_string(),
            ),
            ErrorKind::InvalidSequenceByte { byte, column } => (
                Code::Parse,
                format!("sequence byte 0x{byte:02x} at column {column} is not printable ASCII"),
            ),
            ErrorKind::InvalidQualityByte { byte, column } => (
                Code::Parse,
                format!("quality byte 0x{byte:02x} at column {column} is not printable ASCII"),
            ),
            ErrorKind::InvalidHeader => (Code::Parse, "header contains a line break".to_string()),
            ErrorKind::TruncatedRecord => (Code::Parse, "FASTQ record is truncated".to_string()),
            ErrorKind::MissingSeparator => (Code::Parse, "expected a FASTQ '+' line".to_string()),
            ErrorKind::SeparatorMismatch => (
                Code::Parse,
                "FASTQ '+' line names a different record than the '@' header".to_string(),
            ),
            ErrorKind::LengthMismatch { sequence, quality } => (
                Code::Parse,
                format!("FASTQ sequence has {sequence} bytes but quality has {quality}"),
            ),
            ErrorKind::RecordTooLarge { limit } => (
                Code::Parse,
                format!("record exceeds the {limit}-byte limit"),
            ),
            // AfterError and any kind added later: fall back to the crate's wording,
            // which carries its own location, so do not add ours.
            _ => return ToolError::new(Code::Parse, e.to_string()),
        };
        ToolError {
            code,
            message,
            record: e.record_index().map(|r| r + 1),
            line: e.line(),
            broken_pipe: false,
        }
    }
}

/// Run a tool body and turn its result into an exit status.
///
/// A closed downstream pipe is not an error: the tool stops quietly with
/// status 0, as `head` users expect.
pub fn run(tool: &str, body: impl FnOnce() -> Result<(), ToolError>) -> ExitCode {
    match body() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.is_broken_pipe() => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(io::stderr().lock(), "{tool}: {e}");
            ExitCode::from(e.code.exit_status())
        }
    }
}

/// Write a diagnostic note (not an error) to standard error.
pub fn note(tool: &str, message: impl fmt::Display) {
    let _ = writeln!(io::stderr().lock(), "{tool}: {message}");
}

/// Print the `--version` text: tool, tool version, algorithm version.
pub fn print_version(tool: &str, version: &str, algorithm: &str) -> Result<(), ToolError> {
    let mut out = io::stdout().lock();
    writeln!(out, "{tool} {version}")?;
    writeln!(out, "algorithm {algorithm}")?;
    out.flush()?;
    Ok(())
}

/// Input buffer size. An execution setting; it never changes results.
const INPUT_BUFFER: usize = 64 * 1024;

/// Open the named path, or standard input for `None` or `-`.
pub fn open_input(path: Option<&OsStr>) -> Result<Box<dyn BufRead>, ToolError> {
    match path {
        None => Ok(Box::new(BufReader::with_capacity(
            INPUT_BUFFER,
            io::stdin(),
        ))),
        Some(p) if p == "-" => Ok(Box::new(BufReader::with_capacity(
            INPUT_BUFFER,
            io::stdin(),
        ))),
        Some(p) => {
            let file = File::open(p).map_err(|e| {
                ToolError::new(
                    Code::Io,
                    format!("cannot open {}: {e}", p.to_string_lossy()),
                )
            })?;
            Ok(Box::new(BufReader::with_capacity(INPUT_BUFFER, file)))
        }
    }
}

/// A sequence format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Fasta,
    Fastq,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Fasta => "FASTA",
            Format::Fastq => "FASTQ",
        }
    }
}

/// The `--format` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatChoice {
    Auto,
    Fixed(Format),
}

impl FormatChoice {
    pub fn parse(value: &str) -> Result<Self, ToolError> {
        match value {
            "auto" => Ok(FormatChoice::Auto),
            "fasta" => Ok(FormatChoice::Fixed(Format::Fasta)),
            "fastq" => Ok(FormatChoice::Fixed(Format::Fastq)),
            other => Err(ToolError::usage(format!(
                "--format must be auto, fasta, or fastq, not '{other}'"
            ))),
        }
    }
}

/// The input after format selection. Bytes consumed while looking are
/// replayed, so reader line numbers stay correct.
pub type Replayed<R> = io::Chain<Cursor<Vec<u8>>, R>;

/// Choose the format.
///
/// With a fixed choice the input is untouched. With `auto`, leading line
/// breaks are skipped and the first other byte decides: `>` is FASTA, `@` is
/// FASTQ. Input that is empty or only line breaks yields `None`. Any other
/// first byte is `E_COMPRESSED_INPUT` when the shared reader recognizes a
/// compression signature, and `E_FORMAT_DETECT` otherwise.
pub fn select_format<R: BufRead>(
    choice: FormatChoice,
    mut input: R,
) -> Result<(Option<Format>, Replayed<R>), ToolError> {
    let mut prefix = Vec::new();
    if let FormatChoice::Fixed(f) = choice {
        return Ok((Some(f), Cursor::new(prefix).chain(input)));
    }
    let first = loop {
        let buf = input.fill_buf()?;
        if buf.is_empty() {
            break None;
        }
        match buf.iter().position(|&b| b != b'\n' && b != b'\r') {
            Some(i) => {
                let byte = buf[i];
                prefix.extend_from_slice(&buf[..i]);
                input.consume(i);
                break Some(byte);
            }
            None => {
                let n = buf.len();
                prefix.extend_from_slice(buf);
                input.consume(n);
            }
        }
    };
    let replay = Cursor::new(prefix).chain(input);
    match first {
        None => Ok((None, replay)),
        Some(b'>') => Ok((Some(Format::Fasta), replay)),
        Some(b'@') => Ok((Some(Format::Fastq), replay)),
        Some(byte) => {
            // Let the shared reader apply its compression signatures.
            let mut probe = FastaReader::new(replay);
            match probe.read_record(&mut FastaRecord::default()) {
                Err(e) if e.kind() == ErrorKind::CompressedInput => Err(e.into()),
                Err(e) if e.kind() == ErrorKind::Io => Err(e.into()),
                _ => Err(ToolError::new(
                    Code::FormatDetect,
                    format!(
                        "cannot detect the format: first byte is 0x{byte:02x}, \
                         expected '>' (FASTA) or '@' (FASTQ); use --format to set it"
                    ),
                )),
            }
        }
    }
}

/// A scanned command-line item.
#[derive(Debug, PartialEq, Eq)]
pub enum Arg {
    /// `--name` or `-n`, with an inline `=value` if one was given.
    Flag(String, Option<OsString>),
    Positional(OsString),
}

/// Minimal argument scanner. `--` ends flag parsing; `-` alone is positional.
pub struct Args {
    items: std::vec::IntoIter<OsString>,
    only_positional: bool,
}

impl Args {
    pub fn from_env() -> Self {
        Self::new(std::env::args_os().skip(1).collect())
    }

    pub fn new(items: Vec<OsString>) -> Self {
        Args {
            items: items.into_iter(),
            only_positional: false,
        }
    }

    pub fn next_arg(&mut self) -> Result<Option<Arg>, ToolError> {
        let Some(item) = self.items.next() else {
            return Ok(None);
        };
        if self.only_positional || item == "-" {
            return Ok(Some(Arg::Positional(item)));
        }
        let Some(text) = item.to_str() else {
            return Ok(Some(Arg::Positional(item)));
        };
        if text == "--" {
            self.only_positional = true;
            return self.next_arg();
        }
        if let Some(rest) = text.strip_prefix("--") {
            return Ok(Some(match rest.split_once('=') {
                Some((name, value)) => Arg::Flag(name.to_string(), Some(value.into())),
                None => Arg::Flag(rest.to_string(), None),
            }));
        }
        if text.starts_with('-') && text.len() == 2 {
            return Ok(Some(Arg::Flag(text[1..].to_string(), None)));
        }
        if text.starts_with('-') {
            return Err(ToolError::usage(format!("unknown option '{text}'")));
        }
        Ok(Some(Arg::Positional(item)))
    }

    /// The value of a flag: the inline `=value`, or the next item.
    pub fn value(&mut self, flag: &str, inline: Option<OsString>) -> Result<String, ToolError> {
        let raw = match inline {
            Some(v) => v,
            None => self
                .items
                .next()
                .ok_or_else(|| ToolError::usage(format!("--{flag} needs a value")))?,
        };
        raw.into_string()
            .map_err(|_| ToolError::usage(format!("--{flag} value is not valid UTF-8")))
    }
}

/// Reject a flag that takes no value but was given one.
pub fn no_value(flag: &str, inline: &Option<OsString>) -> Result<(), ToolError> {
    match inline {
        Some(_) => Err(ToolError::usage(format!("--{flag} takes no value"))),
        None => Ok(()),
    }
}

/// Parse a non-negative decimal integer with no sign, spaces, or separators.
pub fn parse_u64(flag: &str, value: &str) -> Result<u64, ToolError> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ToolError::usage(format!(
            "--{flag} must be a non-negative integer, not '{value}'"
        )));
    }
    value
        .parse()
        .map_err(|_| ToolError::usage(format!("--{flag} value '{value}' is too large")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect(bytes: &[u8]) -> Result<(Option<Format>, Vec<u8>), ToolError> {
        let (f, mut r) = select_format(FormatChoice::Auto, bytes)?;
        let mut rest = Vec::new();
        r.read_to_end(&mut rest).unwrap();
        Ok((f, rest))
    }

    #[test]
    fn detection_replays_consumed_bytes() {
        assert_eq!(
            detect(b">a\nAC\n").unwrap(),
            (Some(Format::Fasta), b">a\nAC\n".to_vec())
        );
        assert_eq!(
            detect(b"\r\n\n@r\n").unwrap(),
            (Some(Format::Fastq), b"\r\n\n@r\n".to_vec())
        );
        assert_eq!(detect(b"").unwrap(), (None, Vec::new()));
        assert_eq!(detect(b"\n\n").unwrap(), (None, b"\n\n".to_vec()));
    }

    #[test]
    fn detection_rejects_other_bytes() {
        assert_eq!(detect(b"ACGT\n").unwrap_err().code, Code::FormatDetect);
        assert_eq!(detect(b" >a\n").unwrap_err().code, Code::FormatDetect);
        assert_eq!(
            detect(&[0x1f, 0x8b, 0x08, 0x00]).unwrap_err().code,
            Code::CompressedInput
        );
    }

    #[test]
    fn detection_works_with_one_byte_buffers() {
        let input: &[u8] = b"\n\n\n>x\nA\n";
        let reader = BufReader::with_capacity(1, input);
        let (f, mut r) = select_format(FormatChoice::Auto, reader).unwrap();
        let mut rest = Vec::new();
        r.read_to_end(&mut rest).unwrap();
        assert_eq!(f, Some(Format::Fasta));
        assert_eq!(rest, input);
    }

    #[test]
    fn fixed_format_leaves_input_alone() {
        let (f, mut r) = select_format(FormatChoice::Fixed(Format::Fastq), &b"ACGT"[..]).unwrap();
        let mut rest = Vec::new();
        r.read_to_end(&mut rest).unwrap();
        assert_eq!((f, rest), (Some(Format::Fastq), b"ACGT".to_vec()));
    }

    #[test]
    fn integers_are_strict() {
        assert_eq!(parse_u64("n", "0").unwrap(), 0);
        assert_eq!(parse_u64("n", "18446744073709551615").unwrap(), u64::MAX);
        for bad in ["", "-1", "+1", "1,000", " 1", "1e3", "18446744073709551616"] {
            assert_eq!(parse_u64("n", bad).unwrap_err().code, Code::Usage, "{bad}");
        }
    }

    #[test]
    fn args_scan() {
        let mut a = Args::new(
            ["--min-len=5", "-h", "x", "--", "--y", "-"]
                .map(OsString::from)
                .to_vec(),
        );
        assert_eq!(
            a.next_arg().unwrap(),
            Some(Arg::Flag("min-len".into(), Some("5".into())))
        );
        assert_eq!(a.next_arg().unwrap(), Some(Arg::Flag("h".into(), None)));
        assert_eq!(a.next_arg().unwrap(), Some(Arg::Positional("x".into())));
        assert_eq!(a.next_arg().unwrap(), Some(Arg::Positional("--y".into())));
        assert_eq!(a.next_arg().unwrap(), Some(Arg::Positional("-".into())));
        assert_eq!(a.next_arg().unwrap(), None);
    }

    #[test]
    fn seqio_locations_become_one_based_records() {
        let mut r = moonwater_seqio::FastqReader::new(&b"@a\nAC\n+\nII\n@b\nAC\n+\nI\n"[..]);
        let mut rec = moonwater_seqio::FastqRecord::default();
        assert!(r.read_record(&mut rec).unwrap());
        let e: ToolError = r.read_record(&mut rec).unwrap_err().into();
        assert_eq!(e.code, Code::Parse);
        assert_eq!(e.record, Some(2));
        assert!(e
            .to_string()
            .starts_with("error[E_PARSE]: FASTQ sequence has 2 bytes but quality has 1"));
    }
}
