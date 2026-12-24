//! Deterministic streaming SAMv1 §4.2 BAM PHI redaction microtool (`moonwater.bam-redact`).
//!
//! Tool ID: `moonwater.bam-redact`
//! Version: `1.0.0`
//! Contract: `specs/tools/bam-redact-v1.md`
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter (Constitution Article 10, ADR-0017 Pillar 2
//! reusing ADR-0004/ADR-0012 `moonwater-bamio` pure-Rust `flate2` / `miniz_oxide` + `crc32fast`).
//! Data-flow: `O(1)-streaming`; inputs `alignments` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `preserving`, compute: `heavy`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//! Provenance notice: upstream Moonwater conformance evidence applies only to the
//! unmodified `1.0.0` source. If you copy and edit this file, update this header
//! and re-validate against your own tests.
//!
//! Scientific validation: `not-provided` (deterministic structural redaction only;
//! NOT cryptographic anonymization or HIPAA Safe Harbor certification).
//!
//! ```
//! use moonwater_bam_redact::{redact_to_vec, Config, Limits, BGZF_EOF_BLOCK};
//! use moonwater_bamio::{BamWriter, ReferenceSeq};
//!
//! let refs = vec![ReferenceSeq { name: "chr1".to_string(), length: 100 }];
//! let header = b"@HD\tVN:1.6\n@SQ\tSN:chr1\tLN:100\n@RG\tID:r1\tSM:PATIENT_SECRET\n@CO\tMRN=12345\n";
//! let bam = BamWriter::new(Vec::new(), header, &refs, 6).unwrap().finish().unwrap();
//! let cfg = Config::with_seed(42);
//! let redacted = redact_to_vec(bam.as_slice(), &cfg, Limits::default()).unwrap();
//! assert!(redacted.ends_with(&BGZF_EOF_BLOCK));
//! ```

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};

use moonwater_bamio::{
    BamError, BamHeader, BamReader, BamRecordBuf, BamRecordWriteRef, BamWriter, PushBamDecoder,
    PushBamError, DEFAULT_COMPRESSION_LEVEL, MAX_COMPRESSION_LEVEL,
};

pub use moonwater_bamio::{
    Limits, BGZF_EOF_BLOCK, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES,
    DEFAULT_MAX_REFERENCES, DEFAULT_MAX_REF_NAME_BYTES,
};

/// Explicit structural auxiliary tags permitted under [`AuxTagPolicy::StripIdentifying`].
///
/// Any auxiliary tag not listed here (including free-text `CO`, original quality `OQ`,
/// barcode/cell tags `BC`/`CB`/`UB`/`RX`, custom hospital tags, and sequence-leaking
/// `MD`/`cs` tags) is dropped fail-closed.
pub const STRUCTURAL_SAFE_TAGS: &[[u8; 2]] = &[
    *b"AS", *b"CG", *b"HI", *b"MC", *b"ML", *b"MM", *b"MQ", *b"Ml", *b"Mm", *b"NH", *b"NM", *b"RG",
    *b"SA", *b"XS", *b"cm", *b"de", *b"ms", *b"rl", *b"s1", *b"s2", *b"tp",
];

/// Policy governing SAMv1 §4.2.4 auxiliary tags during BAM redaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuxTagPolicy {
    /// Fail-closed structural allowlist (`STRUCTURAL_SAFE_TAGS`), remapping `RG:Z:` when `scrub_headers == true`.
    #[default]
    StripIdentifying,
    /// Strip every auxiliary tag except SAMv1 §4.2.2 `CG:B,I` on `CG`-sentinel records.
    StripAll,
    /// Retain all auxiliary tags verbatim (still remapping `RG:Z:` when `scrub_headers == true`).
    KeepAll,
}

impl AuxTagPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            AuxTagPolicy::StripIdentifying => "strip_identifying",
            AuxTagPolicy::StripAll => "strip_all",
            AuxTagPolicy::KeepAll => "keep_all",
        }
    }

    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "strip_identifying" => Some(AuxTagPolicy::StripIdentifying),
            "strip_all" => Some(AuxTagPolicy::StripAll),
            "keep_all" => Some(AuxTagPolicy::KeepAll),
            _ => None,
        }
    }
}

/// Explicit scientific configuration for `moonwater.bam-redact` v1.0.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Required explicit deterministic `SplitMix64` seed (Constitution Article 4).
    pub seed: u64,
    /// Scrub `@RG`, `@PG`, and drop `@CO` lines while preserving `@HD` and `@SQ` (default `true`).
    pub scrub_headers: bool,
    /// Deterministically hash `QNAME` to `mw_<16-hex>` preserving mate/supplementary identity (default `true`).
    pub scrub_read_names: bool,
    /// Deterministically scramble `A/C/G/T` sequence nibbles while preserving `=`, `N`, length, CIGAR, and QUAL (default `true`).
    pub scrub_sequences: bool,
    /// Auxiliary tag policy (default `StripIdentifying`).
    pub aux_tag_policy: AuxTagPolicy,
    /// Output BGZF DEFLATE compression level in `0..=9` (default `6`).
    pub compression_level: u32,
    /// Require trailing 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` on input (default `false`).
    pub require_bgzf_eof: bool,
}

impl Config {
    /// Construct a configuration with an explicit deterministic seed and contract defaults.
    pub const fn with_seed(seed: u64) -> Self {
        Self {
            seed,
            scrub_headers: true,
            scrub_read_names: true,
            scrub_sequences: true,
            aux_tag_policy: AuxTagPolicy::StripIdentifying,
            compression_level: DEFAULT_COMPRESSION_LEVEL,
            require_bgzf_eof: false,
        }
    }

    /// Validate configuration invariants.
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

/// Structured PHI-safe error for `moonwater.bam-redact`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    Bam(BamError),
}

impl From<BamError> for Error {
    fn from(err: BamError) -> Self {
        Error::Bam(err)
    }
}

impl Error {
    pub const fn exit_code(&self) -> u8 {
        match self {
            Error::InvalidConfig(_) => 3,
            Error::Bam(err) => err.exit_code(),
        }
    }

    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::Bam(err) => err.kind_name(),
        }
    }

    pub const fn record_index(&self) -> Option<u64> {
        match self {
            Error::InvalidConfig(_) => None,
            Error::Bam(err) => err.record_index(),
        }
    }

    pub const fn is_limit(&self) -> bool {
        match self {
            Error::InvalidConfig(_) => false,
            Error::Bam(err) => err.is_limit(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Bam(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::InvalidConfig(_) => None,
            Error::Bam(err) => Some(err),
        }
    }
}

// ---------------------------------------------------------------------------
// Deterministic SplitMix64 helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    #[inline]
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix64(self.state)
    }
}

#[inline]
const fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

/// Deterministically hash a raw QNAME to `mw_<16-lowercase-hex>` (19 ASCII bytes).
///
/// Keyed by `seed`; identical read names (paired mates, secondary, supplementary
/// alignments) always produce the exact same redacted read name in `O(1)` RAM.
fn redact_qname_into(seed: u64, raw: &[u8], out: &mut [u8; 19]) {
    let mut h = mix64(seed ^ 0x517c_c1b7_2722_0a95);
    for &b in raw {
        h = mix64(h ^ u64::from(b).wrapping_mul(0x1000_0000_01b3));
    }
    h = mix64(h ^ (raw.len() as u64));

    out[0] = b'm';
    out[1] = b'w';
    out[2] = b'_';
    for i in 0..16 {
        let shift = (15 - i) * 4;
        out[3 + i] = HEX_LOWER[((h >> shift) & 0xf) as usize];
    }
}

/// Deterministically scramble A/C/G/T 4-bit SAMv1 sequence nibbles while preserving
/// `=` (`0`), `N` (`15`), ambiguity nibbles, and odd-length trailing zero nibble.
fn redact_seq_packed(raw: &[u8], l_seq: u32, seed: u64, record_index: u64, out: &mut Vec<u8>) {
    const ACGT_NIBBLES: [u8; 4] = [1, 2, 4, 8]; // A=1, C=2, G=4, T=8 per SAMv1 §4.2
    out.clear();
    out.reserve(raw.len());
    let mut rng =
        SplitMix64::new(mix64(seed ^ 0x243f_6a88_85a3_08d3) ^ mix64(record_index.wrapping_add(1)));
    let total = l_seq as usize;
    let full_bytes = total >> 1;
    for &byte in &raw[..full_bytes] {
        let hi = byte >> 4;
        let new_hi = match hi {
            1 | 2 | 4 | 8 => ACGT_NIBBLES[(rng.next_u64() & 3) as usize],
            other => other,
        };
        let lo = byte & 0x0f;
        let new_lo = match lo {
            1 | 2 | 4 | 8 => ACGT_NIBBLES[(rng.next_u64() & 3) as usize],
            other => other,
        };
        out.push((new_hi << 4) | new_lo);
    }
    if (total & 1) == 1 {
        let hi = raw[full_bytes] >> 4;
        let new_hi = match hi {
            1 | 2 | 4 | 8 => ACGT_NIBBLES[(rng.next_u64() & 3) as usize],
            other => other,
        };
        out.push(new_hi << 4);
    }
}

/// Scrub SAM header text deterministically, returning `(redacted_header_text, old_rg_id -> new_rg_id)`.
fn scrub_sam_header(raw: &[u8]) -> (Vec<u8>, BTreeMap<Vec<u8>, String>) {
    let mut out = Vec::with_capacity(raw.len());
    let mut rg_map: BTreeMap<Vec<u8>, String> = BTreeMap::new();
    let mut pg_map: BTreeMap<Vec<u8>, String> = BTreeMap::new();
    let mut rg_counter: u64 = 0;
    let mut pg_counter: u64 = 0;

    for raw_line in raw.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if line.starts_with(b"@HD\t")
            || line == b"@HD"
            || line.starts_with(b"@SQ\t")
            || line == b"@SQ"
        {
            out.extend_from_slice(line);
            out.push(b'\n');
        } else if line.starts_with(b"@RG\t") || line == b"@RG" {
            rg_counter += 1;
            let rg_id = format!("RG_{rg_counter:04}");
            let sample_id = format!("SAMPLE_{rg_counter:04}");
            let lib_id = format!("LIB_{rg_counter:04}");
            let pu_id = format!("PU_{rg_counter:04}");
            out.extend_from_slice(b"@RG");
            let mut saw_id = false;
            for field in line[3..].split(|&b| b == b'\t').filter(|f| !f.is_empty()) {
                out.push(b'\t');
                if let Some(val) = field.strip_prefix(b"ID:") {
                    saw_id = true;
                    rg_map.entry(val.to_vec()).or_insert_with(|| rg_id.clone());
                    let mapped = rg_map.get(val).map(String::as_str).unwrap_or(&rg_id);
                    out.extend_from_slice(b"ID:");
                    out.extend_from_slice(mapped.as_bytes());
                } else if field.starts_with(b"PL:") {
                    // Platform (e.g., ILLUMINA, ONT) is non-identifying technical metadata.
                    out.extend_from_slice(field);
                } else if field.starts_with(b"SM:") {
                    out.extend_from_slice(b"SM:");
                    out.extend_from_slice(sample_id.as_bytes());
                } else if field.starts_with(b"LB:") {
                    out.extend_from_slice(b"LB:");
                    out.extend_from_slice(lib_id.as_bytes());
                } else if field.starts_with(b"PU:") {
                    out.extend_from_slice(b"PU:");
                    out.extend_from_slice(pu_id.as_bytes());
                } else if field.len() >= 3 && field[2] == b':' {
                    out.extend_from_slice(&field[..3]);
                    out.extend_from_slice(b"redacted");
                } else {
                    out.extend_from_slice(b"XX:redacted");
                }
            }
            if !saw_id {
                out.extend_from_slice(b"\tID:");
                out.extend_from_slice(rg_id.as_bytes());
            }
            out.push(b'\n');
        } else if line.starts_with(b"@PG\t") || line == b"@PG" {
            pg_counter += 1;
            let pg_id = format!("PG_{pg_counter:04}");
            out.extend_from_slice(b"@PG");
            let mut saw_id = false;
            for field in line[3..].split(|&b| b == b'\t').filter(|f| !f.is_empty()) {
                out.push(b'\t');
                if let Some(val) = field.strip_prefix(b"ID:") {
                    saw_id = true;
                    pg_map.entry(val.to_vec()).or_insert_with(|| pg_id.clone());
                    let mapped = pg_map.get(val).map(String::as_str).unwrap_or(&pg_id);
                    out.extend_from_slice(b"ID:");
                    out.extend_from_slice(mapped.as_bytes());
                } else if let Some(val) = field.strip_prefix(b"PP:") {
                    let mapped = pg_map.get(val).map(String::as_str).unwrap_or("PG_REDACTED");
                    out.extend_from_slice(b"PP:");
                    out.extend_from_slice(mapped.as_bytes());
                } else if field.starts_with(b"VN:") {
                    out.extend_from_slice(field);
                } else if field.starts_with(b"PN:") {
                    out.extend_from_slice(b"PN:tool");
                } else if field.starts_with(b"CL:") {
                    out.extend_from_slice(b"CL:redacted");
                } else if field.starts_with(b"DS:") {
                    out.extend_from_slice(b"DS:redacted");
                } else if field.len() >= 3 && field[2] == b':' {
                    out.extend_from_slice(&field[..3]);
                    out.extend_from_slice(b"redacted");
                } else {
                    out.extend_from_slice(b"XX:redacted");
                }
            }
            if !saw_id {
                out.extend_from_slice(b"\tID:");
                out.extend_from_slice(pg_id.as_bytes());
            }
            out.push(b'\n');
        }
        // `@CO` comment lines and any unknown header record types are dropped fail-closed.
    }

    (out, rg_map)
}

#[inline]
const fn is_structural_safe_tag(tag: [u8; 2]) -> bool {
    const AS: u16 = u16::from_be_bytes(*b"AS");
    const CG: u16 = u16::from_be_bytes(*b"CG");
    const HI: u16 = u16::from_be_bytes(*b"HI");
    const MC: u16 = u16::from_be_bytes(*b"MC");
    const ML: u16 = u16::from_be_bytes(*b"ML");
    const MM: u16 = u16::from_be_bytes(*b"MM");
    const MQ: u16 = u16::from_be_bytes(*b"MQ");
    const ML_LO: u16 = u16::from_be_bytes(*b"Ml");
    const MM_LO: u16 = u16::from_be_bytes(*b"Mm");
    const NH: u16 = u16::from_be_bytes(*b"NH");
    const NM: u16 = u16::from_be_bytes(*b"NM");
    const RG: u16 = u16::from_be_bytes(*b"RG");
    const SA: u16 = u16::from_be_bytes(*b"SA");
    const XS: u16 = u16::from_be_bytes(*b"XS");
    const CM: u16 = u16::from_be_bytes(*b"cm");
    const DE: u16 = u16::from_be_bytes(*b"de");
    const MS: u16 = u16::from_be_bytes(*b"ms");
    const RL: u16 = u16::from_be_bytes(*b"rl");
    const S1: u16 = u16::from_be_bytes(*b"s1");
    const S2: u16 = u16::from_be_bytes(*b"s2");
    const TP: u16 = u16::from_be_bytes(*b"tp");
    matches!(
        u16::from_be_bytes(tag),
        AS | CG
            | HI
            | MC
            | ML
            | MM
            | MQ
            | ML_LO
            | MM_LO
            | NH
            | NM
            | RG
            | SA
            | XS
            | CM
            | DE
            | MS
            | RL
            | S1
            | S2
            | TP
    )
}

fn rewrite_aux_into(
    rec: &BamRecordBuf,
    config: &Config,
    rg_map: &BTreeMap<Vec<u8>, String>,
    out: &mut Vec<u8>,
) -> Result<(), BamError> {
    out.clear();
    if rec.aux_bytes().is_empty() {
        return Ok(());
    }
    let is_cg_sentinel = rec.is_cg_sentinel();
    for field in rec.aux_raw_iter() {
        let field = field?;
        let keep = match config.aux_tag_policy {
            AuxTagPolicy::StripAll => {
                is_cg_sentinel && field.tag == *b"CG" && field.val_type == b'B'
            }
            AuxTagPolicy::StripIdentifying => {
                (is_cg_sentinel && field.tag == *b"CG" && field.val_type == b'B')
                    || is_structural_safe_tag(field.tag)
            }
            AuxTagPolicy::KeepAll => true,
        };
        if !keep {
            continue;
        }
        if config.scrub_headers && field.tag == *b"RG" && field.val_type == b'Z' {
            // `field.raw` is `[b'R', b'G', b'Z', old_rg..., 0u8]`.
            let mapped = if rg_map.is_empty() {
                "RG_REDACTED"
            } else {
                let old_rg = &field.raw[3..field.raw.len() - 1];
                rg_map
                    .get(old_rg)
                    .map(String::as_str)
                    .unwrap_or("RG_REDACTED")
            };
            out.extend_from_slice(b"RGZ");
            out.extend_from_slice(mapped.as_bytes());
            out.push(0);
        } else {
            out.extend_from_slice(field.raw);
        }
    }
    Ok(())
}

fn write_redacted_record<W: Write>(
    writer: &mut BamWriter<W>,
    rec: &BamRecordBuf,
    config: &Config,
    rg_map: &BTreeMap<Vec<u8>, String>,
    qname_buf: &mut [u8; 19],
    seq_buf: &mut Vec<u8>,
    aux_buf: &mut Vec<u8>,
) -> Result<(), BamError> {
    let read_name: &[u8] = if config.scrub_read_names {
        redact_qname_into(config.seed, rec.read_name_bytes(), qname_buf);
        qname_buf.as_slice()
    } else {
        rec.read_name_bytes()
    };

    let seq_packed: &[u8] = if config.scrub_sequences && rec.l_seq() > 0 {
        redact_seq_packed(
            rec.seq_packed(),
            rec.l_seq(),
            config.seed,
            rec.record_index(),
            seq_buf,
        );
        seq_buf.as_slice()
    } else {
        rec.seq_packed()
    };

    rewrite_aux_into(rec, config, rg_map, aux_buf)?;

    writer.write_record_parts(&BamRecordWriteRef {
        ref_id: rec.ref_id(),
        pos: rec.pos(),
        mapq: rec.mapq(),
        bin: rec.bin(),
        flag: rec.flag(),
        next_ref_id: rec.next_ref_id(),
        next_pos: rec.next_pos(),
        tlen: rec.tlen(),
        read_name,
        cigar: rec.cigar_words(),
        l_seq: rec.l_seq(),
        seq_packed,
        qual: rec.qual_bytes(),
        aux: aux_buf.as_slice(),
    })
}

/// Stream-redact a BGZF/gzip-compressed BAM from `reader` and emit a deterministic
/// BGZF-compressed BAM to `writer`.
pub fn redact<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: Limits,
) -> Result<(), Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }
    let mut bam_reader = BamReader::new_with_header_text(reader, limits)?;
    let raw_header = bam_reader.header().header_text.as_deref().unwrap_or(b"");
    let (header_text, rg_map) = if config.scrub_headers {
        scrub_sam_header(raw_header)
    } else {
        (raw_header.to_vec(), BTreeMap::new())
    };

    let n_ref =
        u32::try_from(bam_reader.header().references.len()).map_err(|_| BamError::Overflow)?;
    let mut bam_writer = BamWriter::with_threads(
        writer,
        &header_text,
        &bam_reader.header().references,
        config.compression_level,
        limits.threads,
    )?;

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        redact_records_parallel(
            &mut bam_reader,
            &mut bam_writer,
            config,
            &rg_map,
            n_ref,
            limits.threads,
        )?;
        bam_reader.finish(config.require_bgzf_eof)?;
        bam_writer.finish()?;
        return Ok(());
    }
    let _ = n_ref;

    let mut rec = BamRecordBuf::new();
    let mut qname_buf = [0u8; 19];
    let mut seq_buf = Vec::new();
    let mut aux_buf = Vec::new();

    while bam_reader.next_record(&mut rec)? {
        write_redacted_record(
            &mut bam_writer,
            &rec,
            config,
            &rg_map,
            &mut qname_buf,
            &mut seq_buf,
            &mut aux_buf,
        )?;
    }

    bam_reader.finish(config.require_bgzf_eof)?;
    bam_writer.finish()?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn redact_records_parallel<R: Read, W: Write>(
    bam_reader: &mut BamReader<R>,
    bam_writer: &mut BamWriter<W>,
    config: &Config,
    rg_map: &BTreeMap<Vec<u8>, String>,
    n_ref: u32,
    threads: usize,
) -> Result<(), Error> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    const BATCH_MAX_RECORDS: usize = 512;
    const BATCH_TARGET_BYTES: usize = 256 * 1024;

    struct RedactJob {
        batch_id: u64,
        records: Vec<BamRecordBuf>,
        out: Vec<u8>,
    }

    struct RedactDone {
        batch_id: u64,
        records: Vec<BamRecordBuf>,
        count: u64,
        result: Result<Vec<u8>, BamError>,
    }

    let max_in_flight = threads.saturating_mul(2).max(2);
    let earliest_err = AtomicU64::new(u64::MAX);

    std::thread::scope(|scope| {
        let (work_tx, work_rx) = mpsc::sync_channel::<RedactJob>(max_in_flight);
        let work_rx = Arc::new(Mutex::new(work_rx));
        let (out_tx, out_rx) = mpsc::sync_channel::<RedactDone>(max_in_flight);

        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let tx = out_tx.clone();
            let err_fence = &earliest_err;
            handles.push(scope.spawn(move || {
                let mut qname_buf = [0u8; 19];
                let mut seq_buf = Vec::new();
                let mut aux_buf = Vec::new();
                let mut rec_bytes = Vec::with_capacity(512);
                loop {
                    let job = {
                        let guard = rx.lock().expect("bam-redact work queue poisoned");
                        guard.recv()
                    };
                    let Ok(mut job) = job else {
                        break;
                    };
                    job.out.clear();
                    let mut count = 0u64;
                    let mut res: Result<(), BamError> = Ok(());
                    for rec in &job.records {
                        let rec_idx = rec.record_index();
                        if rec_idx >= err_fence.load(Ordering::Relaxed) {
                            break;
                        }
                        let read_name: &[u8] = if config.scrub_read_names {
                            redact_qname_into(config.seed, rec.read_name_bytes(), &mut qname_buf);
                            qname_buf.as_slice()
                        } else {
                            rec.read_name_bytes()
                        };
                        let seq_packed: &[u8] = if config.scrub_sequences && rec.l_seq() > 0 {
                            redact_seq_packed(
                                rec.seq_packed(),
                                rec.l_seq(),
                                config.seed,
                                rec_idx,
                                &mut seq_buf,
                            );
                            seq_buf.as_slice()
                        } else {
                            rec.seq_packed()
                        };
                        if let Err(e) = rewrite_aux_into(rec, config, rg_map, &mut aux_buf) {
                            err_fence.fetch_min(rec_idx, Ordering::Relaxed);
                            res = Err(e);
                            break;
                        }
                        let parts = BamRecordWriteRef {
                            ref_id: rec.ref_id(),
                            pos: rec.pos(),
                            mapq: rec.mapq(),
                            bin: rec.bin(),
                            flag: rec.flag(),
                            next_ref_id: rec.next_ref_id(),
                            next_pos: rec.next_pos(),
                            tlen: rec.tlen(),
                            read_name,
                            cigar: rec.cigar_words(),
                            l_seq: rec.l_seq(),
                            seq_packed,
                            qual: rec.qual_bytes(),
                            aux: aux_buf.as_slice(),
                        };
                        if let Err(e) = moonwater_bamio::encode_record_into(
                            &parts,
                            rec_idx,
                            n_ref,
                            &mut rec_bytes,
                        ) {
                            err_fence.fetch_min(rec_idx, Ordering::Relaxed);
                            res = Err(e);
                            break;
                        }
                        job.out.extend_from_slice(&rec_bytes);
                        count += 1;
                    }
                    let msg = RedactDone {
                        batch_id: job.batch_id,
                        records: job.records,
                        count,
                        result: res.map(|()| job.out),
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
        let mut next_submit_id: u64 = 0;
        let mut next_write_id: u64 = 0;
        let mut in_flight: usize = 0;
        let mut records_seen: u64 = 0;
        let mut reader_done = false;
        let mut reader_err: Option<Error> = None;
        let mut reorder: BTreeMap<u64, (u64, Result<Vec<u8>, BamError>)> = BTreeMap::new();
        let mut free_batches: Vec<Vec<BamRecordBuf>> = Vec::with_capacity(max_in_flight);
        let mut free_out: Vec<Vec<u8>> = Vec::with_capacity(max_in_flight);

        let loop_res: Result<(), Error> = loop {
            while let Ok(msg) = out_rx.try_recv() {
                in_flight -= 1;
                if free_batches.len() < max_in_flight {
                    free_batches.push(msg.records);
                }
                reorder.insert(msg.batch_id, (msg.count, msg.result));
            }

            let mut flush_err: Option<Error> = None;
            while let Some((count, outcome)) = reorder.remove(&next_write_id) {
                next_write_id += 1;
                match outcome {
                    Ok(bytes) => {
                        let wres = bam_writer.write_raw_records(&bytes, count);
                        if free_out.len() < max_in_flight {
                            free_out.push(bytes);
                        }
                        if let Err(e) = wres {
                            flush_err = Some(Error::Bam(e));
                            break;
                        }
                    }
                    Err(e) => {
                        flush_err = Some(Error::Bam(e));
                        break;
                    }
                }
            }
            if let Some(err) = flush_err {
                break Err(err);
            }

            if reader_done && next_write_id == next_submit_id {
                if let Some(err) = reader_err.take() {
                    break Err(err);
                }
                break Ok(());
            }

            if !reader_done && records_seen >= earliest_err.load(Ordering::Relaxed) {
                reader_done = true;
                work_tx = None;
                continue;
            }

            if !reader_done && (in_flight + reorder.len()) < max_in_flight {
                let mut batch = free_batches
                    .pop()
                    .unwrap_or_else(|| Vec::with_capacity(BATCH_MAX_RECORDS));
                let mut batch_bytes = 0usize;
                let mut used = 0usize;
                let mut hit_eof = false;
                let mut read_fail: Option<Error> = None;

                while used < BATCH_MAX_RECORDS && batch_bytes < BATCH_TARGET_BYTES {
                    if used == batch.len() {
                        batch.push(BamRecordBuf::new());
                    }
                    match bam_reader.next_record(&mut batch[used]) {
                        Ok(true) => {
                            records_seen += 1;
                            batch_bytes += batch[used].seq_packed().len()
                                + batch[used].qual_bytes().len()
                                + batch[used].aux_bytes().len()
                                + batch[used].cigar_words().len() * 4
                                + 64;
                            used += 1;
                        }
                        Ok(false) => {
                            hit_eof = true;
                            break;
                        }
                        Err(e) => {
                            read_fail = Some(Error::Bam(e));
                            break;
                        }
                    }
                }

                batch.truncate(used);
                if used > 0 {
                    let out = free_out
                        .pop()
                        .unwrap_or_else(|| Vec::with_capacity(batch_bytes));
                    let job = RedactJob {
                        batch_id: next_submit_id,
                        records: batch,
                        out,
                    };
                    if let Some(tx) = work_tx.as_ref() {
                        if tx.send(job).is_ok() {
                            next_submit_id += 1;
                            in_flight += 1;
                        }
                    }
                }
                if let Some(err) = read_fail {
                    reader_err = Some(err);
                    reader_done = true;
                    work_tx = None;
                } else if hit_eof {
                    reader_done = true;
                    work_tx = None;
                }
                continue;
            }

            if in_flight > 0 {
                match out_rx.recv() {
                    Ok(msg) => {
                        in_flight -= 1;
                        if free_batches.len() < max_in_flight {
                            free_batches.push(msg.records);
                        }
                        reorder.insert(msg.batch_id, (msg.count, msg.result));
                    }
                    Err(_) => {
                        break Err(Error::Bam(BamError::Io(std::io::Error::other(
                            "worker pool exited",
                        ))))
                    }
                }
            }
        };

        drop(work_tx);
        drop(out_rx);
        for h in handles {
            let _ = h.join();
        }
        loop_res
    })
}

/// Convenience helper redacting a BAM reader into an in-memory BGZF BAM byte vector.
pub fn redact_to_vec<R: Read>(
    reader: R,
    config: &Config,
    limits: Limits,
) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    redact(reader, &mut out, config, limits)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// Push-streaming engine (`ADR-0013` / `moonwater-stream-v1`)
// ---------------------------------------------------------------------------

struct StreamWriterState {
    writer: BamWriter<Vec<u8>>,
    rg_map: BTreeMap<Vec<u8>, String>,
}

/// Incremental push-based streaming BAM redactor (`O(1)` steady-state RAM,
/// emitting completed BGZF blocks into `out` during [`Self::push`]).
pub struct BamRedactStream {
    config: Config,
    decoder: PushBamDecoder,
    writer_state: Option<StreamWriterState>,
    qname_buf: [u8; 19],
    seq_buf: Vec<u8>,
    aux_buf: Vec<u8>,
}

impl BamRedactStream {
    /// Construct a new streaming BAM redactor with explicit configuration and limits.
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        let decoder = PushBamDecoder::with_options(limits, config.require_bgzf_eof, true);
        Ok(Self {
            config,
            decoder,
            writer_state: None,
            qname_buf: [0u8; 19],
            seq_buf: Vec::new(),
            aux_buf: Vec::new(),
        })
    }

    fn ensure_writer<'a>(
        writer_state: &'a mut Option<StreamWriterState>,
        header: &BamHeader,
        config: &Config,
    ) -> Result<&'a mut StreamWriterState, BamError> {
        if writer_state.is_none() {
            let raw_header = header.header_text.as_deref().unwrap_or(b"");
            let (header_text, rg_map) = if config.scrub_headers {
                scrub_sam_header(raw_header)
            } else {
                (raw_header.to_vec(), BTreeMap::new())
            };
            let writer = BamWriter::new(
                Vec::new(),
                &header_text,
                &header.references,
                config.compression_level,
            )?;
            *writer_state = Some(StreamWriterState { writer, rg_map });
        }
        Ok(writer_state.as_mut().expect("writer initialized"))
    }

    /// Push a chunk of compressed BAM bytes and drain any completed output BGZF blocks into `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let config = &self.config;
        let writer_state = &mut self.writer_state;
        let qname_buf = &mut self.qname_buf;
        let seq_buf = &mut self.seq_buf;
        let aux_buf = &mut self.aux_buf;

        let mut on_rec = |header: &BamHeader, rec: &BamRecordBuf| -> Result<(), BamError> {
            let state = Self::ensure_writer(writer_state, header, config)?;
            write_redacted_record(
                &mut state.writer,
                rec,
                config,
                &state.rg_map,
                qname_buf,
                seq_buf,
                aux_buf,
            )?;
            let inner = state.writer.inner_mut();
            if !inner.is_empty() {
                out.extend_from_slice(inner);
                inner.clear();
            }
            Ok(())
        };

        self.decoder.push(chunk, &mut on_rec).map_err(map_push_err)
    }

    /// Finalize the BAM stream, flushing the final BGZF block and 28-byte EOF marker into `out`.
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        let config = &self.config;
        let writer_state = &mut self.writer_state;
        let qname_buf = &mut self.qname_buf;
        let seq_buf = &mut self.seq_buf;
        let aux_buf = &mut self.aux_buf;

        let mut on_rec = |header: &BamHeader, rec: &BamRecordBuf| -> Result<(), BamError> {
            let state = Self::ensure_writer(writer_state, header, config)?;
            write_redacted_record(
                &mut state.writer,
                rec,
                config,
                &state.rg_map,
                qname_buf,
                seq_buf,
                aux_buf,
            )?;
            let inner = state.writer.inner_mut();
            if !inner.is_empty() {
                out.extend_from_slice(inner);
                inner.clear();
            }
            Ok(())
        };

        let (header, _has_eof) = self.decoder.finish(&mut on_rec).map_err(map_push_err)?;
        let _ = Self::ensure_writer(writer_state, &header, config)?;
        let state = writer_state.take().expect("writer initialized");
        let tail = state.writer.finish()?;
        out.extend_from_slice(&tail);
        Ok(())
    }
}

fn map_push_err(err: PushBamError<BamError>) -> Error {
    match err {
        PushBamError::Bam(e) | PushBamError::Callback(e) => Error::Bam(e),
    }
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser
// ---------------------------------------------------------------------------

/// Parse strict `schema.moonwater.bam-redact.v1` JSON configuration.
///
/// Rejects unknown keys, duplicate keys, missing required `seed`, non-integer
/// values, and out-of-range `compressionLevel` with [`Error::InvalidConfig`].
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8 JSON".to_string()))?;
    let mut p = JsonParser::new(text);
    p.skip_ws();
    p.expect_byte(b'{')?;

    let mut seed: Option<u64> = None;
    let mut scrub_headers: Option<bool> = None;
    let mut scrub_read_names: Option<bool> = None;
    let mut scrub_sequences: Option<bool> = None;
    let mut aux_tag_policy: Option<AuxTagPolicy> = None;
    let mut compression_level: Option<u32> = None;
    let mut require_bgzf_eof: Option<bool> = None;

    p.skip_ws();
    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "seed" => {
                    if seed.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate config field `seed`".to_string(),
                        ));
                    }
                    seed = Some(p.parse_u64("seed")?);
                }
                "scrubHeaders" => {
                    if scrub_headers.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate config field `scrubHeaders`".to_string(),
                        ));
                    }
                    scrub_headers = Some(p.parse_bool("scrubHeaders")?);
                }
                "scrubReadNames" => {
                    if scrub_read_names.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate config field `scrubReadNames`".to_string(),
                        ));
                    }
                    scrub_read_names = Some(p.parse_bool("scrubReadNames")?);
                }
                "scrubSequences" => {
                    if scrub_sequences.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate config field `scrubSequences`".to_string(),
                        ));
                    }
                    scrub_sequences = Some(p.parse_bool("scrubSequences")?);
                }
                "auxTagPolicy" => {
                    if aux_tag_policy.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate config field `auxTagPolicy`".to_string(),
                        ));
                    }
                    let val = p.parse_string()?;
                    aux_tag_policy = Some(AuxTagPolicy::from_config_str(&val).ok_or_else(|| {
                        Error::InvalidConfig(format!(
                            "invalid `auxTagPolicy` `{val}`; expected `strip_identifying`, `strip_all`, or `keep_all`"
                        ))
                    })?);
                }
                "compressionLevel" => {
                    if compression_level.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate config field `compressionLevel`".to_string(),
                        ));
                    }
                    let v = p.parse_u64("compressionLevel")?;
                    if v > u64::from(MAX_COMPRESSION_LEVEL) {
                        return Err(Error::InvalidConfig(format!(
                            "compressionLevel {v} out of range; expected integer in 0..=9"
                        )));
                    }
                    compression_level = Some(v as u32);
                }
                "requireBgzfEof" => {
                    if require_bgzf_eof.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate config field `requireBgzfEof`".to_string(),
                        ));
                    }
                    require_bgzf_eof = Some(p.parse_bool("requireBgzfEof")?);
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config field `{other}`"
                    )));
                }
            }
            p.skip_ws();
            match p.peek() {
                Some(b',') => {
                    p.pos += 1;
                }
                Some(b'}') => break,
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in JSON config object".to_string(),
                    ));
                }
            }
        }
    }
    p.expect_byte(b'}')?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing tokens after JSON config object".to_string(),
        ));
    }

    let seed = seed.ok_or_else(|| {
        Error::InvalidConfig("missing required config field `seed` (u64 integer)".to_string())
    })?;
    let mut cfg = Config::with_seed(seed);
    if let Some(v) = scrub_headers {
        cfg.scrub_headers = v;
    }
    if let Some(v) = scrub_read_names {
        cfg.scrub_read_names = v;
    }
    if let Some(v) = scrub_sequences {
        cfg.scrub_sequences = v;
    }
    if let Some(v) = aux_tag_policy {
        cfg.aux_tag_policy = v;
    }
    if let Some(v) = compression_level {
        cfg.compression_level = v;
    }
    if let Some(v) = require_bgzf_eof {
        cfg.require_bgzf_eof = v;
    }
    cfg.validate()?;
    Ok(cfg)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), Error> {
        if self.peek() == Some(expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(Error::InvalidConfig(format!(
                "expected `{}` in JSON config",
                expected as char
            )))
        }
    }

    fn parse_bool(&mut self, field: &str) -> Result<bool, Error> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!(
                "field `{field}` must be a boolean"
            )))
        }
    }

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be a non-negative integer"
            )));
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be an unsigned integer"
            )));
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be an integer, not a float"
            )));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig(format!("invalid UTF-8 in `{field}`")))?;
        if s.len() > 1 && s.starts_with('0') {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` has invalid leading zero"
            )));
        }
        s.parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("field `{field}` integer out of u64 range")))
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err(Error::InvalidConfig(
                            "unterminated escape in JSON string".to_string(),
                        ));
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported escape sequence in JSON config string".to_string(),
                            ));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                _ => {
                    // Valid UTF-8 was verified at entry; copy UTF-8 char boundary safely.
                    let start = self.pos - 1;
                    let ch = std::str::from_utf8(&self.bytes[start..])
                        .ok()
                        .and_then(|s| s.chars().next())
                        .ok_or_else(|| {
                            Error::InvalidConfig("invalid UTF-8 in JSON string".to_string())
                        })?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }
}

/// Format an [`Error`] as canonical ADR-0010 JSON (PHI-safe).
pub fn format_error_json(err: &Error) -> String {
    let mut s = String::from("{\"exitCode\":");
    s.push_str(&err.exit_code().to_string());
    s.push_str(",\"kind\":\"");
    s.push_str(err.kind_name());
    s.push_str("\",\"message\":\"");
    for ch in err.to_string().chars() {
        match ch {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            c => s.push(c),
        }
    }
    s.push('"');
    if let Some(rec) = err.record_index() {
        s.push_str(",\"record\":");
        s.push_str(&rec.to_string());
    }
    s.push('}');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bamio::{reg2bin, AuxValue, ReferenceSeq};

    fn sample_phi_bam() -> Vec<u8> {
        let header = concat!(
            "@HD\tVN:1.6\tSO:coordinate\n",
            "@SQ\tSN:chr1\tLN:10000\n",
            "@RG\tID:CLINIC_RG_99\tSM:JANE_DOE_MRN42\tLB:LIB_SECRET\tPL:ILLUMINA\tPU:FLOWCELL_A1\tCN:HOSPITAL_X\n",
            "@PG\tID:bwa\tPN:bwa\tVN:0.7.17\tCL:/private/patients/jane_doe/bwa mem ref.fa r1.fq\n",
            "@CO\tPATIENT_DOB=1980-01-01 SECRET_NOTE\n",
        );
        let refs = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 10_000,
        }];
        let mut w = BamWriter::new(Vec::new(), header.as_bytes(), &refs, 6).unwrap();
        let cigar = [4u32 << 4]; // 4M
        let seq = [0x12u8, 0x48u8]; // ACGT
        let qual = [30u8, 35, 40, 28];

        // Paired mate 1 with RG, NM, safe tag AS, and PHI tags CO + ZP.
        let mut aux1 = Vec::new();
        aux1.extend_from_slice(b"RGZCLINIC_RG_99\0");
        aux1.extend_from_slice(b"NMc\x01");
        aux1.extend_from_slice(b"ASc\x28");
        aux1.extend_from_slice(b"COZPATIENT_MRN_99999\0");
        aux1.extend_from_slice(b"ZPZDR_SECRET\0");

        w.write_record_parts(&BamRecordWriteRef {
            ref_id: 0,
            pos: 100,
            mapq: 60,
            bin: reg2bin(100, 104),
            flag: 99,
            next_ref_id: 0,
            next_pos: 250,
            tlen: 154,
            read_name: b"INST_SECRET:1:1101:2345:6789",
            cigar: &cigar,
            l_seq: 4,
            seq_packed: &seq,
            qual: &qual,
            aux: &aux1,
        })
        .unwrap();

        // Paired mate 2 sharing the exact same QNAME!
        w.write_record_parts(&BamRecordWriteRef {
            ref_id: 0,
            pos: 250,
            mapq: 60,
            bin: reg2bin(250, 254),
            flag: 147,
            next_ref_id: 0,
            next_pos: 100,
            tlen: -154,
            read_name: b"INST_SECRET:1:1101:2345:6789",
            cigar: &cigar,
            l_seq: 4,
            seq_packed: &seq,
            qual: &qual,
            aux: b"RGZCLINIC_RG_99\0",
        })
        .unwrap();

        w.finish().unwrap()
    }

    #[test]
    fn scrubs_phi_preserves_mate_identity_and_matches_streaming_chunk_invariance() {
        let bam = sample_phi_bam();
        let cfg = parse_config(br#"{"seed":20261215}"#).unwrap();
        let out_sync = redact_to_vec(bam.as_slice(), &cfg, Limits::default()).unwrap();

        // Verify zero PHI sentinels survive anywhere in decompressed output!
        let mut decomp = Vec::new();
        let mut reader =
            BamReader::new_with_header_text(out_sync.as_slice(), Limits::default()).unwrap();
        let hdr_text =
            std::str::from_utf8(reader.header().header_text.as_deref().unwrap()).unwrap();
        for sentinel in [
            "JANE_DOE",
            "MRN42",
            "LIB_SECRET",
            "FLOWCELL_A1",
            "HOSPITAL_X",
            "jane_doe",
            "PATIENT_DOB",
            "SECRET_NOTE",
            "CLINIC_RG_99",
        ] {
            assert!(
                !hdr_text.contains(sentinel),
                "header leaked {sentinel}: {hdr_text}"
            );
        }
        assert!(hdr_text.contains("@HD\tVN:1.6\tSO:coordinate\n"));
        assert!(hdr_text.contains("@SQ\tSN:chr1\tLN:10000\n"));
        assert!(hdr_text.contains(
            "@RG\tID:RG_0001\tSM:SAMPLE_0001\tLB:LIB_0001\tPL:ILLUMINA\tPU:PU_0001\tCN:redacted\n"
        ));
        assert!(hdr_text.contains("@PG\tID:PG_0001\tPN:tool\tVN:0.7.17\tCL:redacted\n"));
        assert!(!hdr_text.contains("@CO"));

        let mut rec1 = BamRecordBuf::new();
        let mut rec2 = BamRecordBuf::new();
        assert!(reader.next_record(&mut rec1).unwrap());
        assert!(reader.next_record(&mut rec2).unwrap());
        assert!(!reader.next_record(&mut rec1).unwrap());
        assert!(reader.finish(true).unwrap());

        // Mate-pair QNAME identity preserved in O(1) RAM!
        assert_eq!(rec1.read_name_bytes(), rec2.read_name_bytes());
        assert!(rec1.read_name_bytes().starts_with(b"mw_"));
        assert_eq!(rec1.read_name_bytes().len(), 19);

        // RG tag remapped to RG_0001; CO and ZP stripped fail-closed; NM and AS preserved.
        let aux_tags: Vec<([u8; 2], AuxValue<'_>)> = rec1
            .aux_iter()
            .map(|r| {
                let f = r.unwrap();
                (f.tag, f.value)
            })
            .collect();
        assert_eq!(aux_tags.len(), 3);
        assert_eq!(aux_tags[0], (*b"RG", AuxValue::String(b"RG_0001")));
        assert_eq!(aux_tags[1], (*b"NM", AuxValue::Int(1)));
        assert_eq!(aux_tags[2], (*b"AS", AuxValue::Int(40)));
        decomp.extend_from_slice(rec1.aux_bytes());
        assert!(!decomp.windows(6).any(|w| w == b"SECRET"));

        // Exact chunk-size invariance across 1 B, 7 B, 67 B, 4096 B streaming pushes.
        for chunk_size in [1usize, 7, 67, 4096] {
            let mut stream = BamRedactStream::new(cfg.clone(), Limits::default()).unwrap();
            let mut out_stream = Vec::new();
            for chunk in bam.chunks(chunk_size) {
                stream.push(chunk, &mut out_stream).unwrap();
            }
            stream.finish(&mut out_stream).unwrap();
            assert_eq!(
                out_stream, out_sync,
                "streaming output diverged at chunk_size={chunk_size}"
            );
        }
    }

    #[test]
    fn rejects_invalid_configs() {
        assert_eq!(parse_config(b"{}").unwrap_err().exit_code(), 3);
        assert_eq!(parse_config(br#"{"seed":-1}"#).unwrap_err().exit_code(), 3);
        assert_eq!(
            parse_config(br#"{"seed":1,"compressionLevel":10}"#)
                .unwrap_err()
                .exit_code(),
            3
        );
        assert_eq!(
            parse_config(br#"{"seed":1,"auxTagPolicy":"bad"}"#)
                .unwrap_err()
                .exit_code(),
            3
        );
        assert_eq!(
            parse_config(br#"{"seed":1,"unknown":true}"#)
                .unwrap_err()
                .exit_code(),
            3
        );
    }

    fn build_multi_batch_bam(n: usize, bad_indices: &[usize]) -> Vec<u8> {
        let header = "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:100000\n";
        let refs = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 100_000,
        }];
        let mut w = BamWriter::new(Vec::new(), header.as_bytes(), &refs, 6).unwrap();
        let cigar = [4u32 << 4];
        let seq = [0x12u8, 0x48u8];
        let qual = [30u8, 35, 40, 28];
        for i in 0..n {
            let name = format!("READ_{i:06}");
            let aux: &[u8] = if bad_indices.contains(&i) {
                // Truncated Z-string aux tag (missing NUL terminator)
                b"COZunterminated"
            } else {
                b"NMc\x01"
            };
            w.write_record_parts(&BamRecordWriteRef {
                ref_id: 0,
                pos: (i as i32) % 90_000,
                mapq: 60,
                bin: reg2bin((i as i32) % 90_000, (i as i32) % 90_000 + 4),
                flag: 0,
                next_ref_id: -1,
                next_pos: -1,
                tlen: 0,
                read_name: name.as_bytes(),
                cigar: &cigar,
                l_seq: 4,
                seq_packed: &seq,
                qual: &qual,
                aux,
            })
            .unwrap();
        }
        w.finish().unwrap()
    }

    #[test]
    fn parallel_threads_match_single_thread_bit_for_bit() {
        let bam = build_multi_batch_bam(1600, &[]);
        let cfg = parse_config(br#"{"seed":20261215}"#).unwrap();
        let ref_1t = redact_to_vec(
            bam.as_slice(),
            &cfg,
            Limits {
                threads: 1,
                ..Limits::default()
            },
        )
        .unwrap();
        for t in [2usize, 4] {
            let out = redact_to_vec(
                bam.as_slice(),
                &cfg,
                Limits {
                    threads: t,
                    ..Limits::default()
                },
            )
            .unwrap();
            assert_eq!(out, ref_1t, "threads={t} diverged from 1T redacted BAM");
        }
    }

    #[test]
    fn parallel_threads_report_earliest_record_error() {
        let bam = build_multi_batch_bam(1600, &[10, 600, 1200]);
        let cfg = parse_config(br#"{"seed":20261215}"#).unwrap();
        let err_1t = redact_to_vec(
            bam.as_slice(),
            &cfg,
            Limits {
                threads: 1,
                ..Limits::default()
            },
        )
        .unwrap_err()
        .to_string();
        for t in [2usize, 4] {
            let err = redact_to_vec(
                bam.as_slice(),
                &cfg,
                Limits {
                    threads: t,
                    ..Limits::default()
                },
            )
            .unwrap_err()
            .to_string();
            assert_eq!(err, err_1t, "threads={t} did not report earliest error");
        }
    }

    #[test]
    fn structural_safe_tag_fast_match_equals_sorted_table_exhaustively() {
        for b0 in 0u8..=255 {
            for b1 in 0u8..=255 {
                let tag = [b0, b1];
                assert_eq!(
                    is_structural_safe_tag(tag),
                    STRUCTURAL_SAFE_TAGS.binary_search(&tag).is_ok(),
                    "mismatch for tag {tag:?}"
                );
            }
        }
    }
}
