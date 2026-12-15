//! Moonwater Microtool: `moonwater.seq-detect`
//! Version: `1.0.0`
//! Contract: `specs/tools/seq-detect-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: none (`std` only; 0 external dependencies)
//! Data-flow: `O(1)-streaming`; inputs `bytes` (stream-probe); emission `early-prefix` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_seq_detect::{detect_format, Compression, Config, Format, Limits};
//!
//! let fasta: &[u8] = b"\n>contig1\nACGT\n";
//! let det = detect_format(fasta, &Config::default(), &Limits::default())?;
//! assert_eq!(det.format, Format::Fasta);
//! assert_eq!(det.compression, None);
//! assert_eq!(det.leading_empty_lines, 1);
//! assert_eq!(det.bytes_inspected, 2);
//!
//! let gzip: &[u8] = b"\x1f\x8b\x08\x00rest";
//! let det_gz = detect_format(gzip, &Config::default(), &Limits::default())?;
//! assert_eq!(det_gz.format, Format::Compressed);
//! assert_eq!(det_gz.compression, Some(Compression::Gzip));
//! assert_eq!(det_gz.bytes_inspected, 2);
//! # Ok::<(), moonwater_seq_detect::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, BufRead};

/// Leading-byte format classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Fasta,
    Fastq,
    Compressed,
    Empty,
    Unknown,
}

impl Format {
    pub const fn as_str(self) -> &'static str {
        match self {
            Format::Fasta => "fasta",
            Format::Fastq => "fastq",
            Format::Compressed => "compressed",
            Format::Empty => "empty",
            Format::Unknown => "unknown",
        }
    }
}

/// Compressed container codec recognized at byte offset 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    Gzip,
    Bzip2,
    Xz,
    Zstd,
}

impl Compression {
    pub const fn as_str(self) -> &'static str {
        match self {
            Compression::Gzip => "gzip",
            Compression::Bzip2 => "bzip2",
            Compression::Xz => "xz",
            Compression::Zstd => "zstd",
        }
    }
}

/// Scientific configuration for `moonwater.seq-detect` v0.1.0.
///
/// Format detection has no scientific knobs; its canonical JSON form is `{}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Config {}

/// Execution limits (Article 4 & 6). Bound work without changing scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum number of leading empty lines (`\n` or `\r\n`) to skip before failing.
    pub max_leading_empty_lines: u64,
}

impl Limits {
    /// Default limit on skipped leading empty lines.
    pub const DEFAULT_MAX_LEADING_EMPTY_LINES: u64 = 1_000_000;

    pub const fn new(max_leading_empty_lines: u64) -> Self {
        Self {
            max_leading_empty_lines,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_LEADING_EMPTY_LINES)
    }
}

/// Exact classification result emitted by `moonwater.seq-detect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detection {
    pub format: Format,
    pub compression: Option<Compression>,
    pub leading_empty_lines: u64,
    pub bytes_inspected: u64,
}

impl Detection {
    /// Serialize as canonical UTF-8 JSON (lexicographically sorted keys,
    /// exact integers, explicit `null` for `compression` when not compressed,
    /// no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let compression = match self.compression {
            Some(c) => format!("\"{}\"", c.as_str()),
            None => "null".to_string(),
        };
        format!(
            "{{\"bytesInspected\":{},\"compression\":{},\"format\":\"{}\",\"leadingEmptyLines\":{}}}",
            self.bytes_inspected,
            compression,
            self.format.as_str(),
            self.leading_empty_lines,
        )
        .into_bytes()
    }
}

/// Structured error returned by `moonwater.seq-detect`.
#[derive(Debug)]
pub enum Error {
    /// Underlying I/O error while reading leading bytes.
    Io(io::Error),
    /// Invalid scientific configuration JSON.
    InvalidConfig(String),
    /// Leading empty line count exceeded `Limits::max_leading_empty_lines`.
    TooManyLeadingEmptyLines { limit: u64 },
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource limit.
    pub const fn is_limit(&self) -> bool {
        matches!(self, Error::TooManyLeadingEmptyLines { .. })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(err) => write!(f, "I/O error: {err}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::TooManyLeadingEmptyLines { limit } => {
                write!(f, "leading empty line count exceeded limit ({limit})")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(err) => Some(err),
            Error::InvalidConfig(_) | Error::TooManyLeadingEmptyLines { .. } => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

/// Read one byte from `r`, retrying `Interrupted`, and increment `inspected` when a byte is read.
fn read_byte<R: BufRead>(r: &mut R, inspected: &mut u64) -> io::Result<Option<u8>> {
    loop {
        match r.fill_buf() {
            Ok([]) => return Ok(None),
            Ok(buf) => {
                let b = buf[0];
                r.consume(1);
                *inspected += 1;
                return Ok(Some(b));
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Classify a stream by inspecting only its leading bytes (`O(K)` time, `O(1)` space).
///
/// Checks the four `moonwater-seqio` compressed container signatures at byte
/// offset 0 (`gzip`, `bzip2`, `zstd`, `xz`), then skips leading empty lines
/// (`\n` or `\r\n`) up to `limits.max_leading_empty_lines`, and classifies the
/// first non-empty byte (`>` → FASTA, `@` → FASTQ, anything else → Unknown).
///
/// This function inspects only leading bytes and does **not** validate full
/// record bodies.
pub fn detect_format<R: BufRead>(
    mut reader: R,
    _config: &Config,
    limits: &Limits,
) -> Result<Detection, Error> {
    let mut inspected: u64 = 0;

    let Some(first) = read_byte(&mut reader, &mut inspected)? else {
        return Ok(Detection {
            format: Format::Empty,
            compression: None,
            leading_empty_lines: 0,
            bytes_inspected: 0,
        });
    };

    // Compressed signatures are recognized strictly at byte offset 0, matching `moonwater-seqio`.
    // None of their opening bytes (`0x1f`, `b'B'`, `0x28`, `0xfd`) collide with `>`, `@`, `\n`, `\r`.
    let candidate: Option<(&[u8], Compression)> = match first {
        0x1f => Some((&[0x1f, 0x8b], Compression::Gzip)),
        b'B' => Some((b"BZh", Compression::Bzip2)),
        0x28 => Some((&[0x28, 0xb5, 0x2f, 0xfd], Compression::Zstd)),
        0xfd => Some((&[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], Compression::Xz)),
        _ => None,
    };

    if let Some((sig, codec)) = candidate {
        for &expected in &sig[1..] {
            match read_byte(&mut reader, &mut inspected)? {
                Some(b) if b == expected => {}
                _ => {
                    return Ok(Detection {
                        format: Format::Unknown,
                        compression: None,
                        leading_empty_lines: 0,
                        bytes_inspected: inspected,
                    });
                }
            }
        }
        return Ok(Detection {
            format: Format::Compressed,
            compression: Some(codec),
            leading_empty_lines: 0,
            bytes_inspected: inspected,
        });
    }

    let mut leading_empty_lines: u64 = 0;
    let mut current = first;

    loop {
        match current {
            b'\n' => {
                if leading_empty_lines >= limits.max_leading_empty_lines {
                    return Err(Error::TooManyLeadingEmptyLines {
                        limit: limits.max_leading_empty_lines,
                    });
                }
                leading_empty_lines += 1;
                match read_byte(&mut reader, &mut inspected)? {
                    Some(next) => current = next,
                    None => {
                        return Ok(Detection {
                            format: Format::Empty,
                            compression: None,
                            leading_empty_lines,
                            bytes_inspected: inspected,
                        });
                    }
                }
            }
            b'\r' => match read_byte(&mut reader, &mut inspected)? {
                Some(b'\n') => {
                    if leading_empty_lines >= limits.max_leading_empty_lines {
                        return Err(Error::TooManyLeadingEmptyLines {
                            limit: limits.max_leading_empty_lines,
                        });
                    }
                    leading_empty_lines += 1;
                    match read_byte(&mut reader, &mut inspected)? {
                        Some(next) => current = next,
                        None => {
                            return Ok(Detection {
                                format: Format::Empty,
                                compression: None,
                                leading_empty_lines,
                                bytes_inspected: inspected,
                            });
                        }
                    }
                }
                _ => {
                    return Ok(Detection {
                        format: Format::Unknown,
                        compression: None,
                        leading_empty_lines,
                        bytes_inspected: inspected,
                    });
                }
            },
            b'>' => {
                return Ok(Detection {
                    format: Format::Fasta,
                    compression: None,
                    leading_empty_lines,
                    bytes_inspected: inspected,
                });
            }
            b'@' => {
                return Ok(Detection {
                    format: Format::Fastq,
                    compression: None,
                    leading_empty_lines,
                    bytes_inspected: inspected,
                });
            }
            _ => {
                return Ok(Detection {
                    format: Format::Unknown,
                    compression: None,
                    leading_empty_lines,
                    bytes_inspected: inspected,
                });
            }
        }
    }
}

/// Parse scientific configuration JSON for `moonwater.seq-detect` v0.1.0.
///
/// Accepts strictly the empty JSON object `{}` (with optional JSON whitespace)
/// and rejects any unknown keys, non-object JSON, invalid UTF-8, or trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let trimmed = text.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'));
    let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return Err(Error::InvalidConfig(
            "config must be an empty JSON object `{}`".to_string(),
        ));
    };
    if inner
        .trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
        .is_empty()
    {
        Ok(Config {})
    } else {
        Err(Error::InvalidConfig(
            "moonwater.seq-detect accepts no configuration fields; expected `{}`".to_string(),
        ))
    }
}
