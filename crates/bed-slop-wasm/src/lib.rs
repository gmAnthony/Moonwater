//! WebAssembly `moonwater-abi-v2` entry point for `moonwater.bed-slop`.
//!
//! All scientific logic lives in `moonwater-bed-slop` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

use moonwater_bed_slop::{parse_config, slop_intervals, Error, Limits};
use moonwater_bedio::{ErrorKind as BedIoErrorKind, GenomeErrorKind};
use moonwater_wasm_abi::{export_moonwater_abi_v2, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_bed_slop(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut intervals: Option<&[u8]> = None;
    let mut genome: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "intervals" => {
                if intervals.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `intervals`"));
                }
            }
            "genome" => {
                if genome.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `genome`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bed-slop (expected `intervals` and `genome`)"
                )));
            }
        }
    }

    let intervals_bytes = intervals.ok_or_else(|| {
        AbiError::config("missing required input port `intervals` for moonwater.bed-slop")
    })?;
    let genome_bytes = genome.ok_or_else(|| {
        AbiError::config("missing required input port `genome` for moonwater.bed-slop")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    slop_intervals(intervals_bytes, genome_bytes, &mut output, &config, &limits)
        .map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::ChromNamingMismatch { .. } => {
            AbiError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        Error::UnknownChrom { line, record, .. } => {
            AbiError::input("unknown_chrom", err.to_string(), Some(line), Some(record))
        }
        Error::CoordinateOutOfBounds { line, record, .. } => AbiError::input(
            "coordinate_out_of_bounds",
            err.to_string(),
            Some(line),
            Some(record),
        ),
        Error::InvalidStrand { line, record } => {
            AbiError::input("invalid_strand", err.to_string(), Some(line), Some(record))
        }
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
        Error::BedIo { port, source } => match source.kind() {
            BedIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", format!("port `{port}`: {source}"))
            }
            BedIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", format!("port `{port}`: {source}"))
            }
            kind => AbiError::input(
                bedio_kind_name(kind),
                format!("port `{port}`: {source}"),
                source.line(),
                source.record_index(),
            ),
        },
        Error::Genome(source) => match source.kind() {
            GenomeErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", format!("port `genome`: {source}"))
            }
            GenomeErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", format!("port `genome`: {source}"))
            }
            kind => AbiError::input(
                genome_kind_name(kind),
                format!("port `genome`: {source}"),
                source.line(),
                source.record_index(),
            ),
        },
    }
}

fn bedio_kind_name(kind: BedIoErrorKind) -> &'static str {
    match kind {
        BedIoErrorKind::CompressedInput => "compressed_input",
        BedIoErrorKind::TooFewFields { .. } => "too_few_fields",
        BedIoErrorKind::InvalidChrom => "invalid_chrom",
        BedIoErrorKind::InvalidStart => "invalid_start",
        BedIoErrorKind::InvalidEnd => "invalid_end",
        BedIoErrorKind::EmptyOrInvertedInterval { .. } => "empty_or_inverted_interval",
        BedIoErrorKind::LineTooLong { .. } => "line_too_long",
        BedIoErrorKind::TooManyRecords { .. } => "too_many_records",
        BedIoErrorKind::AfterError => "after_error",
        BedIoErrorKind::InvalidWrite => "invalid_write",
        BedIoErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

fn genome_kind_name(kind: GenomeErrorKind) -> &'static str {
    match kind {
        GenomeErrorKind::CompressedInput => "compressed_input",
        GenomeErrorKind::EmptyGenome => "empty_genome",
        GenomeErrorKind::TooFewFields { .. } => "too_few_fields",
        GenomeErrorKind::InvalidChrom => "invalid_chrom",
        GenomeErrorKind::InvalidSize => "invalid_chrom_size",
        GenomeErrorKind::DuplicateChrom => "duplicate_chrom",
        GenomeErrorKind::LineTooLong { .. } => "line_too_long",
        GenomeErrorKind::TooManyRecords { .. } => "too_many_records",
        GenomeErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

export_moonwater_abi_v2!(execute_bed_slop);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, STATUS_CONFIG, STATUS_INPUT,
    };

    #[test]
    fn executes_unstranded_and_strand_aware_through_abi_v2() {
        let genome = b"chr1\t50\n";
        let intervals = b"chr1\t10\t20\tg1\t100\t+\nchr1\t5\t15\tg2\t200\t-\n";

        let env = encode_multi_inputs(&[
            ("genome", genome.as_slice()),
            ("intervals", intervals.as_slice()),
        ])
        .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out_unstranded = execute_bed_slop(
            &decoded,
            br#"{"chromMismatchPolicy":"reject","left":5,"right":10,"strandAware":false}"#,
        )
        .unwrap();
        assert_eq!(
            out_unstranded,
            b"chr1\t5\t30\tg1\t100\t+\nchr1\t0\t25\tg2\t200\t-\n"
        );

        let out_stranded = execute_bed_slop(
            &decoded,
            br#"{"chromMismatchPolicy":"reject","left":5,"right":10,"strandAware":true}"#,
        )
        .unwrap();
        assert_eq!(
            out_stranded,
            b"chr1\t5\t30\tg1\t100\t+\nchr1\t0\t20\tg2\t200\t-\n"
        );
    }

    #[test]
    fn rejects_invalid_strand_mismatch_oob_and_bad_config() {
        let genome = b"chr1\t50\n";
        assert_eq!(
            execute_bed_slop(
                &[("genome", genome.as_slice()), ("intervals", b"")],
                br#"{"left":-1}"#
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );

        let strand_err = execute_bed_slop(
            &[
                ("genome", genome.as_slice()),
                ("intervals", b"chr1\t10\t20\tg1\t100\t.\n".as_slice()),
            ],
            br#"{"left":5,"right":5,"strandAware":true}"#,
        )
        .unwrap_err();
        assert_eq!(strand_err.status, STATUS_INPUT);
        assert_eq!(strand_err.kind, "invalid_strand");
        assert_eq!(strand_err.line, Some(1));
        assert_eq!(strand_err.record, Some(0));

        let mm_err = execute_bed_slop(
            &[
                ("genome", genome.as_slice()),
                ("intervals", b"1\t10\t20\n".as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(mm_err.status, STATUS_INPUT);
        assert_eq!(mm_err.kind, "chrom_naming_mismatch");
    }
}
