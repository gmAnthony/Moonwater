//! Deterministic streaming SAMv1 §4.1 BGZF and RFC 1952 gzip compression adapter
//! (`moonwater.bgzf-compress`).
//!
//! Tool ID: `moonwater.bgzf-compress`
//! Version: `1.0.0`
//! Contract: `specs/tools/bgzf-compress-v1.md`
//! License: `MIT OR Apache-2.0`
//! Classification: Optional I/O boundary adapter (Constitution Article 10, ADR-0012 Option 1A
//! reusing ADR-0004).
//! External dependency: `flate2` (`default-features = false, features = ["rust_backend"]`),
//! pure-Rust DEFLATE via `miniz_oxide` + `crc32fast`, zero C dependencies, portable
//! across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! Data-flow: `O(1)-streaming`; inputs `uncompressed` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `filtering`, compute: `heavy`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//! Provenance notice: upstream Moonwater conformance evidence applies only to the
//! unmodified `1.0.0` source. If you copy and edit this file, update this header
//! and re-validate against your own tests.
//!
//! ```
//! use moonwater_bgzf_compress::{compress_to_vec, Config, Format, BGZF_EOF_BLOCK};
//!
//! let (compressed, stats) = compress_to_vec(b"", &Config::default()).unwrap();
//! assert_eq!(compressed, BGZF_EOF_BLOCK);
//! assert_eq!(stats.input_bytes, 0);
//! assert_eq!(stats.output_bytes, 28);
//! assert_eq!(stats.blocks, 1);
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, Read, Write};

use flate2::write::DeflateEncoder;
use flate2::{Compress, Compression, Crc, FlushCompress, Status};

/// Maximum uncompressed payload bytes per BGZF block (`0xFF00` = 65,280 bytes),
/// matching `htslib`/`bgzip` block partitioning and leaving headroom below the
/// SAMv1 §4.1 65,536-byte compressed block ceiling.
pub const BGZF_MAX_ISIZE: usize = 65_280;

/// Strict SAMv1 §4.1 maximum total byte length of any single BGZF block (`BSIZE + 1 <= 65,536`).
pub const BGZF_MAX_BLOCK_SIZE: usize = 65_536;

/// Default DEFLATE compression level (balanced speed/ratio).
pub const DEFAULT_COMPRESSION_LEVEL: u32 = 6;

/// Maximum valid DEFLATE compression level (`0..=9`).
pub const MAX_COMPRESSION_LEVEL: u32 = 9;

/// Canonical 28-byte SAMv1 §4.1.2 empty BGZF EOF block appended unconditionally to every BGZF stream.
pub const BGZF_EOF_BLOCK: [u8; 28] = [
    0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
    0x1b, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Canonical 20-byte empty RFC 1952 gzip member emitted for 0-byte input in `"gzip"` mode
/// (`MTIME = 0`, `XFL = 0`, `OS = 255`, no `FNAME`/`FCOMMENT`).
pub const EMPTY_GZIP_MEMBER: [u8; 20] = [
    0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// Deterministic 10-byte RFC 1952 gzip header for `"gzip"` mode (`FLG = 0`, `MTIME = 0`, `XFL = 0`, `OS = 255`).
const GZIP_FIXED_HEADER: [u8; 10] = [0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff];

/// Fixed BGZF header (18 bytes) + trailer (8 bytes) framing overhead per block.
const BGZF_FRAMING_OVERHEAD: usize = 18 + 8;

/// Output container format for `moonwater.bgzf-compress`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    /// SAMv1 §4.1 Blocked GNU Zip Format (multi-member blocks `<= 65,536` B + 28-byte EOF block).
    #[default]
    Bgzf,
    /// Single-member deterministic RFC 1952 gzip stream.
    Gzip,
}

impl Format {
    /// Canonical schema string representation (`"bgzf"` or `"gzip"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Format::Bgzf => "bgzf",
            Format::Gzip => "gzip",
        }
    }

    /// Strict parser accepting only `"bgzf"` or `"gzip"`.
    pub fn from_str_strict(s: &str) -> Option<Self> {
        match s {
            "bgzf" => Some(Format::Bgzf),
            "gzip" => Some(Format::Gzip),
            _ => None,
        }
    }
}

/// Explicit scientific configuration for `moonwater.bgzf-compress` v0.1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Output container format (`"bgzf"` or `"gzip"`, default `"bgzf"`).
    pub format: Format,
    /// DEFLATE compression level in `0..=9` (default `6`).
    pub compression_level: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format: Format::Bgzf,
            compression_level: DEFAULT_COMPRESSION_LEVEL,
        }
    }
}

impl Config {
    /// Validate configuration invariants (`compression_level <= 9`).
    pub fn validate(&self) -> Result<(), Error> {
        if self.compression_level > MAX_COMPRESSION_LEVEL {
            return Err(Error::InvalidConfig(format!(
                "compressionLevel {} out of range; expected integer in 0..=9",
                self.compression_level
            )));
        }
        Ok(())
    }
}

/// Execution limits (Constitution Articles 4 & 6; never alter compressed output bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Explicit worker thread count (`>= 1`) for deterministic parallel BGZF block deflation
    /// (ADR-0006 / ADR-0017 Pillar 4; ignored on `wasm32` and in single-member `"gzip"` mode).
    pub threads: usize,
}

impl Limits {
    /// Default explicit worker thread count (`1`, single-threaded fast path).
    pub const DEFAULT_THREADS: usize = 1;

    /// Construct execution limits with an explicit worker thread count (`>= 1`).
    pub const fn new(threads: usize) -> Self {
        Self { threads }
    }

    /// Return a copy of these limits with an explicit worker thread count (`>= 1`).
    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            threads: Self::DEFAULT_THREADS,
        }
    }
}

/// Exact byte and block counts returned after successful compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompressStats {
    /// Total uncompressed input bytes consumed.
    pub input_bytes: u64,
    /// Total compressed output bytes written.
    pub output_bytes: u64,
    /// Total RFC 1952 members emitted (for BGZF: data blocks + 1 EOF block; for gzip: 1).
    pub blocks: u64,
}

impl CompressStats {
    /// Canonical JSON representation (alphabetical keys, exact integers).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        format!(
            "{{\"blocks\":{},\"inputBytes\":{},\"outputBytes\":{}}}",
            self.blocks, self.input_bytes, self.output_bytes
        )
        .into_bytes()
    }
}

/// Structured error returned by [`compress`], [`compress_to_vec`], and [`parse_config`].
#[derive(Debug)]
pub enum Error {
    /// Invalid or malformed JSON scientific configuration or out-of-range parameters (exit code 3).
    InvalidConfig(String),
    /// Underlying input or output I/O failure (exit code 1).
    Io(io::Error),
}

impl Error {
    /// Contract CLI exit code (`1` = I/O, `3` = invalid config).
    pub const fn exit_code(&self) -> u8 {
        match self {
            Error::Io(_) => 1,
            Error::InvalidConfig(_) => 3,
        }
    }

    /// Stable machine-readable error kind identifier.
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::Io(_) => "io_error",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(err) => Some(err),
            Error::InvalidConfig(_) => None,
        }
    }
}

/// Fill `buf` completely from `reader` unless EOF is reached, retrying `Interrupted`.
///
/// Guarantees deterministic block boundaries regardless of OS pipe or reader chunk sizes.
fn read_chunk_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

/// Compress a non-empty chunk into one (or recursively halved) SAMv1 §4.1 BGZF block(s),
/// appending exact deterministic bytes into `out` and strictly enforcing
/// `block_len <= 65,536` (`BSIZE <= 65,535`). Returns `(bytes_written, blocks_emitted)`.
fn deflate_into_scratch(
    chunk: &[u8],
    compressor: &mut Compress,
    scratch: &mut Vec<u8>,
) -> io::Result<()> {
    compressor.reset();
    scratch.clear();
    let initial_cap = chunk.len().saturating_add(128).max(256);
    if scratch.capacity() < initial_cap {
        scratch.reserve(initial_cap - scratch.capacity());
    }
    let mut consumed = 0usize;
    loop {
        if scratch.len() == scratch.capacity() {
            scratch.reserve(4096);
        }
        let before_in = compressor.total_in();
        let before_out = compressor.total_out();
        let status = compressor
            .compress_vec(&chunk[consumed..], scratch, FlushCompress::Finish)
            .map_err(|e| io::Error::other(format!("DEFLATE compression error: {e}")))?;
        let d_in = (compressor.total_in() - before_in) as usize;
        let d_out = (compressor.total_out() - before_out) as usize;
        consumed += d_in;
        match status {
            Status::StreamEnd => return Ok(()),
            Status::Ok | Status::BufError => {
                if d_in == 0 && d_out == 0 {
                    scratch.reserve(4096);
                }
            }
        }
    }
}

fn encode_bgzf_chunk_into(
    chunk: &[u8],
    compressor: &mut Compress,
    scratch: &mut Vec<u8>,
    out: &mut Vec<u8>,
) -> io::Result<(u64, u64)> {
    debug_assert!(!chunk.is_empty());

    deflate_into_scratch(chunk, compressor, scratch)?;

    let block_len = BGZF_FRAMING_OVERHEAD.saturating_add(scratch.len());
    if block_len > BGZF_MAX_BLOCK_SIZE {
        // Pathological incompressible expansion: deterministically split in half until
        // every emitted block strictly satisfies SAMv1 §4.1 (BSIZE + 1 <= 65,536).
        debug_assert!(chunk.len() > 1);
        let mid = chunk.len() / 2;
        let (bytes_left, blocks_left) =
            encode_bgzf_chunk_into(&chunk[..mid], compressor, scratch, out)?;
        let (bytes_right, blocks_right) =
            encode_bgzf_chunk_into(&chunk[mid..], compressor, scratch, out)?;
        return Ok((bytes_left + bytes_right, blocks_left + blocks_right));
    }

    let bsize = (block_len - 1) as u16;
    let bsize_le = bsize.to_le_bytes();
    let header: [u8; 18] = [
        0x1f,
        0x8b,
        0x08,
        0x04, // FEXTRA
        0x00,
        0x00,
        0x00,
        0x00, // MTIME = 0
        0x00, // XFL = 0
        0xff, // OS = 255 (unknown)
        0x06,
        0x00, // XLEN = 6
        b'B',
        b'C', // SI1 = 'B', SI2 = 'C'
        0x02,
        0x00, // SLEN = 2
        bsize_le[0],
        bsize_le[1], // BSIZE = block_len - 1
    ];

    let mut crc = Crc::new();
    crc.update(chunk);
    let crc32_le = crc.sum().to_le_bytes();
    let isize_le = (chunk.len() as u32).to_le_bytes();

    out.reserve(block_len);
    out.extend_from_slice(&header);
    out.extend_from_slice(scratch);
    out.extend_from_slice(&crc32_le);
    out.extend_from_slice(&isize_le);

    Ok((block_len as u64, 1))
}

fn compress_bgzf<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    level: Compression,
) -> Result<CompressStats, Error> {
    let mut buf = vec![0u8; BGZF_MAX_ISIZE];
    let mut compressor = Compress::new(level, false);
    let mut scratch = Vec::with_capacity(BGZF_MAX_BLOCK_SIZE);
    let mut out_buf = Vec::with_capacity(BGZF_MAX_BLOCK_SIZE);
    let mut input_bytes: u64 = 0;
    let mut output_bytes: u64 = 0;
    let mut blocks: u64 = 0;

    loop {
        let n = read_chunk_exact_or_eof(&mut reader, &mut buf).map_err(Error::Io)?;
        if n == 0 {
            break;
        }
        input_bytes = input_bytes.saturating_add(n as u64);
        out_buf.clear();
        let (written, emitted) =
            encode_bgzf_chunk_into(&buf[..n], &mut compressor, &mut scratch, &mut out_buf)
                .map_err(Error::Io)?;
        writer.write_all(&out_buf).map_err(Error::Io)?;
        output_bytes = output_bytes.saturating_add(written);
        blocks = blocks.saturating_add(emitted);
    }

    writer.write_all(&BGZF_EOF_BLOCK).map_err(Error::Io)?;
    output_bytes = output_bytes.saturating_add(BGZF_EOF_BLOCK.len() as u64);
    blocks = blocks.saturating_add(1);

    Ok(CompressStats {
        input_bytes,
        output_bytes,
        blocks,
    })
}

/// Deterministic order-preserving parallel SAMv1 §4.1 BGZF compressor (`Limits::threads > 1`,
/// ADR-0006 Pattern 2 / ADR-0017 Pillar 4).
///
/// The calling thread owns both `reader` and `writer` (no `Send` bounds required),
/// reads fixed `65,280`-byte chunks, enforces `in_flight + reorder_buf.len() <= 4 * threads`
/// for deadlock-free bounded memory, and emits blocks strictly in chunk order so output
/// bytes and `CompressStats` are bit-for-bit identical to `threads == 1`.
#[cfg(not(target_arch = "wasm32"))]
fn compress_bgzf_parallel<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    level: Compression,
    threads: usize,
) -> Result<CompressStats, Error> {
    use std::collections::BTreeMap;
    use std::sync::{mpsc, Arc, Mutex};

    struct ChunkJob {
        chunk_id: u64,
        plain: Vec<u8>,
        out: Vec<u8>,
    }

    struct CompressedChunk {
        chunk_id: u64,
        plain: Vec<u8>,
        result: io::Result<(Vec<u8>, u64)>,
    }

    let max_in_flight = threads.saturating_mul(4).max(4);

    let (input_bytes, output_bytes, blocks) = std::thread::scope(|scope| {
        let (work_tx, work_rx) = mpsc::sync_channel::<ChunkJob>(max_in_flight);
        let work_rx = Arc::new(Mutex::new(work_rx));
        let (out_tx, out_rx) = mpsc::sync_channel::<CompressedChunk>(max_in_flight);

        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let tx = out_tx.clone();
            handles.push(scope.spawn(move || {
                let mut compressor = Compress::new(level, false);
                let mut scratch = Vec::with_capacity(BGZF_MAX_BLOCK_SIZE);
                loop {
                    let job = {
                        let guard = rx.lock().expect("bgzf-compress work queue poisoned");
                        guard.recv()
                    };
                    let Ok(mut job) = job else {
                        break;
                    };
                    job.out.clear();
                    let res = encode_bgzf_chunk_into(
                        &job.plain,
                        &mut compressor,
                        &mut scratch,
                        &mut job.out,
                    );
                    let msg = CompressedChunk {
                        chunk_id: job.chunk_id,
                        plain: job.plain,
                        result: res.map(|(_, emitted)| (job.out, emitted)),
                    };
                    if tx.send(msg).is_err() {
                        break;
                    }
                }
            }));
        }

        drop(work_rx);
        drop(out_tx);

        let mut work_tx = Some(work_tx);
        let mut next_read_id: u64 = 0;
        let mut next_write_id: u64 = 0;
        let mut in_flight: usize = 0;
        let mut reader_done = false;
        let mut reader_err: Option<Error> = None;
        let mut reorder_buf: BTreeMap<u64, io::Result<(Vec<u8>, u64)>> = BTreeMap::new();
        let mut free_plain_bufs: Vec<Vec<u8>> = Vec::with_capacity(max_in_flight);
        let mut free_out_bufs: Vec<Vec<u8>> = Vec::with_capacity(max_in_flight);

        let mut input_bytes: u64 = 0;
        let mut output_bytes: u64 = 0;
        let mut blocks: u64 = 0;

        let loop_res: Result<(u64, u64, u64), Error> = loop {
            while let Ok(msg) = out_rx.try_recv() {
                in_flight -= 1;
                if free_plain_bufs.len() < max_in_flight {
                    free_plain_bufs.push(msg.plain);
                }
                reorder_buf.insert(msg.chunk_id, msg.result);
            }

            let mut emit_err: Option<Error> = None;
            while let Some(outcome) = reorder_buf.remove(&next_write_id) {
                next_write_id += 1;
                match outcome {
                    Ok((bytes, emitted)) => {
                        let write_res = writer.write_all(&bytes);
                        let written = bytes.len() as u64;
                        if free_out_bufs.len() < max_in_flight {
                            free_out_bufs.push(bytes);
                        }
                        if let Err(io_err) = write_res {
                            emit_err = Some(Error::Io(io_err));
                            break;
                        }
                        output_bytes = output_bytes.saturating_add(written);
                        blocks = blocks.saturating_add(emitted);
                    }
                    Err(io_err) => {
                        emit_err = Some(Error::Io(io_err));
                        break;
                    }
                }
            }
            if let Some(err) = emit_err {
                break Err(err);
            }

            if reader_done && next_write_id == next_read_id {
                if let Some(err) = reader_err.take() {
                    break Err(err);
                }
                break Ok((input_bytes, output_bytes, blocks));
            }

            if !reader_done && (in_flight + reorder_buf.len()) < max_in_flight {
                let mut plain = free_plain_bufs
                    .pop()
                    .unwrap_or_else(|| vec![0u8; BGZF_MAX_ISIZE]);
                plain.resize(BGZF_MAX_ISIZE, 0);
                match read_chunk_exact_or_eof(&mut reader, &mut plain) {
                    Ok(0) => {
                        reader_done = true;
                        work_tx = None;
                    }
                    Ok(n) => {
                        plain.truncate(n);
                        input_bytes = input_bytes.saturating_add(n as u64);
                        let out = free_out_bufs
                            .pop()
                            .unwrap_or_else(|| Vec::with_capacity(BGZF_MAX_BLOCK_SIZE));
                        let job = ChunkJob {
                            chunk_id: next_read_id,
                            plain,
                            out,
                        };
                        if let Some(tx) = work_tx.as_ref() {
                            if tx.send(job).is_ok() {
                                next_read_id += 1;
                                in_flight += 1;
                            } else {
                                reader_done = true;
                                work_tx = None;
                            }
                        }
                    }
                    Err(io_err) => {
                        reader_err = Some(Error::Io(io_err));
                        reader_done = true;
                        work_tx = None;
                    }
                }
            } else {
                match out_rx.recv() {
                    Ok(msg) => {
                        in_flight -= 1;
                        if free_plain_bufs.len() < max_in_flight {
                            free_plain_bufs.push(msg.plain);
                        }
                        reorder_buf.insert(msg.chunk_id, msg.result);
                    }
                    Err(_) => {
                        if let Some(err) = reader_err.take() {
                            break Err(err);
                        }
                        break Ok((input_bytes, output_bytes, blocks));
                    }
                }
            }
        };

        drop(work_tx);
        drop(out_rx);
        for handle in handles {
            handle.join().expect("bgzf-compress worker thread panicked");
        }
        loop_res
    })?;

    writer.write_all(&BGZF_EOF_BLOCK).map_err(Error::Io)?;
    Ok(CompressStats {
        input_bytes,
        output_bytes: output_bytes.saturating_add(BGZF_EOF_BLOCK.len() as u64),
        blocks: blocks.saturating_add(1),
    })
}

/// Counting writer wrapper tracking exact compressed bytes written in `"gzip"` mode.
struct CountingWriter<W> {
    inner: W,
    written: u64,
}

impl<W: Write> CountingWriter<W> {
    fn new(inner: W) -> Self {
        Self { inner, written: 0 }
    }
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written = self.written.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn compress_gzip<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    level: Compression,
) -> Result<CompressStats, Error> {
    let mut buf = vec![0u8; BGZF_MAX_ISIZE];
    let first = read_chunk_exact_or_eof(&mut reader, &mut buf).map_err(Error::Io)?;
    if first == 0 {
        writer.write_all(&EMPTY_GZIP_MEMBER).map_err(Error::Io)?;
        return Ok(CompressStats {
            input_bytes: 0,
            output_bytes: EMPTY_GZIP_MEMBER.len() as u64,
            blocks: 1,
        });
    }

    let mut counting = CountingWriter::new(writer);
    counting.write_all(&GZIP_FIXED_HEADER).map_err(Error::Io)?;

    let mut encoder = DeflateEncoder::new(counting, level);
    let mut crc = Crc::new();
    let mut input_bytes: u64 = 0;

    crc.update(&buf[..first]);
    encoder.write_all(&buf[..first]).map_err(Error::Io)?;
    input_bytes = input_bytes.saturating_add(first as u64);

    loop {
        let n = read_chunk_exact_or_eof(&mut reader, &mut buf).map_err(Error::Io)?;
        if n == 0 {
            break;
        }
        crc.update(&buf[..n]);
        encoder.write_all(&buf[..n]).map_err(Error::Io)?;
        input_bytes = input_bytes.saturating_add(n as u64);
    }

    let mut counting = encoder.finish().map_err(Error::Io)?;
    counting
        .write_all(&crc.sum().to_le_bytes())
        .map_err(Error::Io)?;
    counting
        .write_all(&(input_bytes as u32).to_le_bytes())
        .map_err(Error::Io)?;

    Ok(CompressStats {
        input_bytes,
        output_bytes: counting.written,
        blocks: 1,
    })
}

/// Stream-compress arbitrary bytes from `reader` into `writer` as deterministic
/// SAMv1 §4.1 BGZF or single-member RFC 1952 gzip using default single-threaded limits.
///
/// Uses fixed `O(1)` streaming auxiliary buffers (`65,280`-byte input chunk buffer)
/// and guarantees bit-for-bit identical output across native, `wasm32-wasip1`, and
/// `wasm32-unknown-unknown` targets with zero timestamps, filenames, or OS leakage.
pub fn compress<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
) -> Result<CompressStats, Error> {
    compress_with_limits(reader, writer, config, &Limits::default())
}

/// Stream-compress arbitrary bytes from `reader` into `writer` with explicit
/// execution [`Limits`] (including deterministic `--threads <N>` parallel BGZF
/// block deflation on native targets with bit-for-bit `1T == NT` output).
pub fn compress_with_limits<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<CompressStats, Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }
    let level = Compression::new(config.compression_level);
    match config.format {
        Format::Bgzf => {
            #[cfg(not(target_arch = "wasm32"))]
            if limits.threads > 1 {
                return compress_bgzf_parallel(reader, writer, level, limits.threads);
            }
            compress_bgzf(reader, writer, level)
        }
        Format::Gzip => compress_gzip(reader, writer, level),
    }
}

/// Convenience helper compressing an in-memory byte slice into a `Vec<u8>`.
pub fn compress_to_vec(input: &[u8], config: &Config) -> Result<(Vec<u8>, CompressStats), Error> {
    let mut out = Vec::new();
    let stats = compress(input, &mut out, config)?;
    Ok((out, stats))
}

/// Parse the strict JSON configuration object for `moonwater.bgzf-compress` v0.1.0.
///
/// Accepted fields (both optional; defaults applied explicitly):
/// - `"format"`: `"bgzf"` (default) or `"gzip"`
/// - `"compressionLevel"`: integer `0..=9` (default `6`)
///
/// Unknown keys, duplicate keys, wrong JSON types, floats, or out-of-range values
/// fail with [`Error::InvalidConfig`].
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    if p.peek() != Some('{') {
        return Err(Error::InvalidConfig(
            "expected JSON object `{...}`".to_string(),
        ));
    }
    p.bump();
    p.skip_ws();

    let mut format: Option<Format> = None;
    let mut compression_level: Option<u32> = None;

    if p.peek() == Some('}') {
        p.bump();
    } else {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect(':')?;
            p.skip_ws();
            match key.as_str() {
                "format" => {
                    if format.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate config field `format`".to_string(),
                        ));
                    }
                    let val = p.parse_string()?;
                    format = Some(Format::from_str_strict(&val).ok_or_else(|| {
                        Error::InvalidConfig(format!(
                            "unsupported format `{val}`; expected `bgzf` or `gzip`"
                        ))
                    })?);
                }
                "compressionLevel" => {
                    if compression_level.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate config field `compressionLevel`".to_string(),
                        ));
                    }
                    let level = p.parse_non_negative_u32()?;
                    if level > MAX_COMPRESSION_LEVEL {
                        return Err(Error::InvalidConfig(format!(
                            "compressionLevel {level} out of range; expected integer in 0..=9"
                        )));
                    }
                    compression_level = Some(level);
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config field `{other}`"
                    )));
                }
            }
            p.skip_ws();
            match p.peek() {
                Some(',') => {
                    p.bump();
                }
                Some('}') => {
                    p.bump();
                    break;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in config JSON object".to_string(),
                    ));
                }
            }
        }
    }

    p.skip_ws();
    if p.i != p.s.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing tokens after config JSON object".to_string(),
        ));
    }

    let cfg = Config {
        format: format.unwrap_or(Format::Bgzf),
        compression_level: compression_level.unwrap_or(DEFAULT_COMPRESSION_LEVEL),
    };
    cfg.validate()?;
    Ok(cfg)
}

struct JsonParser<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> JsonParser<'a> {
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

    fn expect(&mut self, expected: char) -> Result<(), Error> {
        match self.bump() {
            Some(c) if c == expected => Ok(()),
            _ => Err(Error::InvalidConfig(format!("expected `{expected}`"))),
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect('"')?;
        let mut out = String::new();
        while let Some(c) = self.bump() {
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let esc = self.bump().ok_or_else(|| {
                        Error::InvalidConfig("unterminated escape sequence".to_string())
                    })?;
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
                            let code = self.parse_hex4()?;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                Error::InvalidConfig(
                                    "unsupported unicode escape in config string".to_string(),
                                )
                            })?;
                            out.push(ch);
                        }
                        _ => {
                            return Err(Error::InvalidConfig(format!(
                                "invalid escape `\\{esc}` in config string"
                            )));
                        }
                    }
                }
                ctrl if (ctrl as u32) < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in config string".to_string(),
                    ));
                }
                other => out.push(other),
            }
        }
        Err(Error::InvalidConfig(
            "unterminated JSON string in config".to_string(),
        ))
    }

    fn parse_hex4(&mut self) -> Result<u32, Error> {
        let mut val = 0u32;
        for _ in 0..4 {
            let c = self
                .bump()
                .ok_or_else(|| Error::InvalidConfig("incomplete \\uXXXX escape".to_string()))?;
            let digit = c
                .to_digit(16)
                .ok_or_else(|| Error::InvalidConfig("invalid hex digit in \\uXXXX".to_string()))?;
            val = (val << 4) | digit;
        }
        Ok(val)
    }

    fn parse_non_negative_u32(&mut self) -> Result<u32, Error> {
        let start = self.i;
        match self.peek() {
            Some('0') => {
                self.bump();
                if matches!(self.peek(), Some('0'..='9')) {
                    return Err(Error::InvalidConfig(
                        "leading zeros are not allowed in JSON integers".to_string(),
                    ));
                }
            }
            Some('1'..='9') => {
                while matches!(self.peek(), Some('0'..='9')) {
                    self.bump();
                }
            }
            Some('-') => {
                return Err(Error::InvalidConfig(
                    "compressionLevel must be a non-negative integer in 0..=9".to_string(),
                ));
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "expected integer in 0..=9 for `compressionLevel`".to_string(),
                ));
            }
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E')) {
            return Err(Error::InvalidConfig(
                "compressionLevel must be an exact integer, not a float or exponent".to_string(),
            ));
        }
        self.s[start..self.i].parse::<u32>().map_err(|_| {
            Error::InvalidConfig(
                "compressionLevel out of range; expected integer in 0..=9".to_string(),
            )
        })
    }
}
