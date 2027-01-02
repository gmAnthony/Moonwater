//! Embedded tool registry, execution dispatch, recipe validation/execution,
//! and copy-paste source bundling for `moonwater-cli`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::json::{parse_json, JsonValue};

/// Contract exit codes shared across `moonwater-cli`, standalone CLIs, and WASM ABI.
pub const EXIT_OK: u8 = 0;
pub const EXIT_IO: u8 = 1;
pub const EXIT_INPUT: u8 = 2;
pub const EXIT_CONFIG: u8 = 3;
pub const EXIT_LIMIT: u8 = 4;

/// Structured CLI error serialized to canonical JSON (or `--error-format text`)
/// on stderr for deterministic agent recovery and human diagnostics (ADR-0010).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    pub exit_code: u8,
    pub kind: &'static str,
    pub message: String,
    pub line: Option<u64>,
    pub record: Option<u64>,
    pub tool: Option<String>,
    pub step: Option<String>,
    pub port: Option<String>,
    pub hint: Option<String>,
}

fn default_hint_for(exit_code: u8, kind: &str) -> Option<String> {
    match kind {
        "compressed_input" => {
            Some("Re-run with --decompress gzip if this input is RFC 1952 gzip/BGZF.".to_string())
        }
        "chrom_naming_mismatch" => Some(
            "Harmonize contig names (for example, chr1 vs 1) or set chromMismatchPolicy to \"ignore\"."
                .to_string(),
        ),
        "unmapped_chrom" => Some(
            "Add missing contigs to the aliases map, or set unmappedPolicy to \"keep\" or \"drop\"."
                .to_string(),
        ),
        "duplicate_output_chrom" => Some(
            "Ensure each emitted contig in chrom_sizes maps to a unique output contig name."
                .to_string(),
        ),
        "non_snp_site" => Some(
            "Provide biallelic ACGT SNP records only, or set nonSnpPolicy to \"skip\" to ignore non-SNP VCF records."
                .to_string(),
        ),
        "ref_mismatch" => Some(
            "Verify that the VCF and FASTA use the same reference genome assembly, or set refMismatchPolicy to \"skip\" to drop mismatched records."
                .to_string(),
        ),
        "missing_sample" => Some(
            "Ensure both truth and query VCFs declare more than sampleIndex sample columns, or set compareGenotypes to false."
                .to_string(),
        ),
        "insufficient_records" => Some(
            "Reduce sampleSize or set whenFewer to \"keep_all\" to return all available intervals."
                .to_string(),
        ),
        "unknown_tool" => {
            Some("Run `moonwater list --json` to see available microtools.".to_string())
        }
        "unsupported_topology" => Some(
            "Recipes must form a valid acyclic DAG (no cycles or self-loops; declare `inputs` for multi-input recipes)."
                .to_string(),
        ),
        "non_finite_weight" => Some(
            "Re-export the safetensors model with finite F32 or F64 weights (no NaN or Inf values)."
                .to_string(),
        ),
        "missing_feature" => Some(
            "Ensure all required featureNames appear in the features input, or set missingFeaturePolicy to \"zero\" in bed_values mode."
                .to_string(),
        ),
        "limit_exceeded"
        | "header_too_large"
        | "model_too_large"
        | "input_too_large"
        | "output_too_large"
        | "decompressed_too_large"
        | "target_bases_too_large"
        | "too_many_references"
        | "ref_name_too_long"
        | "record_too_large"
        | "reference_too_large"
        | "line_too_long"
        | "line_too_large"
        | "too_many_records"
        | "too_many_breakpoints"
        | "too_many_distinct_kmers"
        | "too_many_leading_empty_lines"
            if exit_code == EXIT_LIMIT =>
        {
            Some(
                "Increase the relevant --max-* execution limit if this input size is expected."
                    .to_string(),
            )
        }
        _ => None,
    }
}

impl CliError {
    pub fn input(
        kind: &'static str,
        message: impl Into<String>,
        line: Option<u64>,
        record: Option<u64>,
    ) -> Self {
        Self {
            exit_code: EXIT_INPUT,
            kind,
            message: message.into(),
            line,
            record,
            tool: None,
            step: None,
            port: None,
            hint: default_hint_for(EXIT_INPUT, kind),
        }
    }

    pub fn config_kind(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_CONFIG,
            kind,
            message: message.into(),
            line: None,
            record: None,
            tool: None,
            step: None,
            port: None,
            hint: default_hint_for(EXIT_CONFIG, kind),
        }
    }

    pub fn config(message: impl Into<String>) -> Self {
        Self::config_kind("invalid_config", message)
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::config_kind("invalid_usage", message)
    }

    pub fn unknown_tool(message: impl Into<String>) -> Self {
        Self::config_kind("unknown_tool", message)
    }

    pub fn incompatible_recipe(message: impl Into<String>) -> Self {
        Self::config_kind("incompatible_recipe", message)
    }

    pub fn unsupported_topology(message: impl Into<String>) -> Self {
        Self::config_kind("unsupported_topology", message)
    }

    pub fn limit(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_LIMIT,
            kind,
            message: message.into(),
            line: None,
            record: None,
            tool: None,
            step: None,
            port: None,
            hint: default_hint_for(EXIT_LIMIT, kind),
        }
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_IO,
            kind: "io_error",
            message: message.into(),
            line: None,
            record: None,
            tool: None,
            step: None,
            port: None,
            hint: None,
        }
    }

    #[must_use]
    pub fn with_tool(mut self, tool: impl Into<String>) -> Self {
        self.tool = Some(tool.into());
        self
    }

    #[must_use]
    pub fn with_tool_if_none(mut self, tool: impl Into<String>) -> Self {
        if self.tool.is_none() {
            self.tool = Some(tool.into());
        }
        self
    }

    #[must_use]
    pub fn with_step(mut self, step: impl Into<String>) -> Self {
        self.step = Some(step.into());
        self
    }

    #[must_use]
    pub fn with_step_if_none(mut self, step: impl Into<String>) -> Self {
        if self.step.is_none() {
            self.step = Some(step.into());
        }
        self
    }

    #[must_use]
    pub fn with_port(mut self, port: impl Into<String>) -> Self {
        self.port = Some(port.into());
        self
    }

    #[must_use]
    pub fn with_port_if_none(mut self, port: impl Into<String>) -> Self {
        if self.port.is_none() {
            self.port = Some(port.into());
        }
        self
    }

    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Serialize as compact canonical JSON (keys sorted lexicographically;
    /// optional fields omitted when `None`).
    pub fn to_json(&self) -> String {
        let mut map = BTreeMap::new();
        map.insert(
            "exitCode".to_string(),
            JsonValue::Int(i64::from(self.exit_code)),
        );
        if let Some(ref hint) = self.hint {
            map.insert("hint".to_string(), JsonValue::String(hint.clone()));
        }
        map.insert("kind".to_string(), JsonValue::String(self.kind.to_string()));
        if let Some(line) = self.line {
            map.insert("line".to_string(), JsonValue::Int(line as i64));
        }
        map.insert(
            "message".to_string(),
            JsonValue::String(self.message.clone()),
        );
        if let Some(ref port) = self.port {
            map.insert("port".to_string(), JsonValue::String(port.clone()));
        }
        if let Some(record) = self.record {
            map.insert("record".to_string(), JsonValue::Int(record as i64));
        }
        if let Some(ref step) = self.step {
            map.insert("step".to_string(), JsonValue::String(step.clone()));
        }
        if let Some(ref tool) = self.tool {
            map.insert("tool".to_string(), JsonValue::String(tool.clone()));
        }
        JsonValue::Object(map).to_canonical_string()
    }

    /// Format as concise human-readable text for `--error-format text` (ADR-0010).
    pub fn to_text(&self) -> String {
        let mut out = format!(
            "error[{}] (exit {}): {}",
            self.kind, self.exit_code, self.message
        );
        let mut meta = Vec::new();
        if let Some(ref tool) = self.tool {
            meta.push(format!("tool: {tool}"));
        }
        if let Some(ref step) = self.step {
            meta.push(format!("step: {step}"));
        }
        if let Some(ref port) = self.port {
            meta.push(format!("port: {port}"));
        }
        if let Some(line) = self.line {
            meta.push(format!("line: {line}"));
        }
        if let Some(record) = self.record {
            meta.push(format!("record: {record}"));
        }
        if !meta.is_empty() {
            out.push_str("\n  ");
            out.push_str(&meta.join("  "));
        }
        if let Some(ref hint) = self.hint {
            out.push_str("\n  hint: ");
            out.push_str(hint);
        }
        out
    }
}

/// Execution limits (never change scientific outputs of valid inputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecLimits {
    pub max_record_bytes: usize,
    pub max_line_bytes: usize,
    pub max_records: usize,
    pub max_distinct_kmers: usize,
    pub max_leading_empty_lines: u64,
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    pub max_decompressed_bytes: u64,
    /// Explicit intra-tool worker thread count (`>= 1`, default `1`; ADR-0006).
    pub threads: usize,
}

impl Default for ExecLimits {
    fn default() -> Self {
        Self {
            max_record_bytes: moonwater_seqio::ReaderLimits::DEFAULT_MAX_RECORD_BYTES,
            max_line_bytes: moonwater_bedio::Limits::DEFAULT_MAX_LINE_BYTES,
            max_records: moonwater_seq_stats::Limits::DEFAULT_MAX_RECORDS,
            max_distinct_kmers: moonwater_seq_kmer::Limits::DEFAULT_MAX_DISTINCT_KMERS,
            max_leading_empty_lines: moonwater_seq_detect::Limits::DEFAULT_MAX_LEADING_EMPTY_LINES,
            max_input_bytes: moonwater_bed_nuc::Limits::DEFAULT_MAX_INPUT_BYTES,
            max_output_bytes: moonwater_gzip_decompress::DEFAULT_MAX_OUTPUT_BYTES,
            max_decompressed_bytes: moonwater_bam_stats::DEFAULT_MAX_DECOMPRESSED_BYTES,
            threads: moonwater_seq_kmer::Limits::DEFAULT_THREADS,
        }
    }
}

/// One embedded source or test file available to `moonwater copy`.
#[derive(Debug, Clone, Copy)]
pub struct EmbeddedFile {
    pub rel_path: &'static str,
    pub contents: &'static str,
}

/// Static metadata and source bundle for one built-in Moonwater microtool.
#[derive(Debug, Clone, Copy)]
pub struct ToolEntry {
    pub id: &'static str,
    pub version: &'static str,
    pub crate_name: &'static str,
    pub uses_seqio: bool,
    pub uses_bedio: bool,
    pub uses_vcfio: bool,
    pub uses_gffio: bool,
    pub external_dependencies: i64,
    pub manifest_json: &'static str,
    pub source_files: &'static [EmbeddedFile],
    pub test_files: &'static [EmbeddedFile],
}

const BEDIO_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        rel_path: "bedio/Cargo.toml",
        contents: include_str!("../../bedio/Cargo.toml"),
    },
    EmbeddedFile {
        rel_path: "bedio/README.md",
        contents: include_str!("../../bedio/README.md"),
    },
    EmbeddedFile {
        rel_path: "bedio/src/lib.rs",
        contents: include_str!("../../bedio/src/lib.rs"),
    },
    EmbeddedFile {
        rel_path: "bedio/src/error.rs",
        contents: include_str!("../../bedio/src/error.rs"),
    },
    EmbeddedFile {
        rel_path: "bedio/src/genome.rs",
        contents: include_str!("../../bedio/src/genome.rs"),
    },
    EmbeddedFile {
        rel_path: "bedio/src/push.rs",
        contents: include_str!("../../bedio/src/push.rs"),
    },
    EmbeddedFile {
        rel_path: "bedio/src/reader.rs",
        contents: include_str!("../../bedio/src/reader.rs"),
    },
    EmbeddedFile {
        rel_path: "bedio/src/record.rs",
        contents: include_str!("../../bedio/src/record.rs"),
    },
    EmbeddedFile {
        rel_path: "bedio/src/writer.rs",
        contents: include_str!("../../bedio/src/writer.rs"),
    },
];

const SEQIO_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        rel_path: "seqio/Cargo.toml",
        contents: include_str!("../../seqio/Cargo.toml"),
    },
    EmbeddedFile {
        rel_path: "seqio/README.md",
        contents: include_str!("../../seqio/README.md"),
    },
    EmbeddedFile {
        rel_path: "seqio/src/lib.rs",
        contents: include_str!("../../seqio/src/lib.rs"),
    },
    EmbeddedFile {
        rel_path: "seqio/src/error.rs",
        contents: include_str!("../../seqio/src/error.rs"),
    },
    EmbeddedFile {
        rel_path: "seqio/src/fai.rs",
        contents: include_str!("../../seqio/src/fai.rs"),
    },
    EmbeddedFile {
        rel_path: "seqio/src/fasta.rs",
        contents: include_str!("../../seqio/src/fasta.rs"),
    },
    EmbeddedFile {
        rel_path: "seqio/src/fastq.rs",
        contents: include_str!("../../seqio/src/fastq.rs"),
    },
    EmbeddedFile {
        rel_path: "seqio/src/line.rs",
        contents: include_str!("../../seqio/src/line.rs"),
    },
    EmbeddedFile {
        rel_path: "seqio/src/push.rs",
        contents: include_str!("../../seqio/src/push.rs"),
    },
    EmbeddedFile {
        rel_path: "seqio/src/record.rs",
        contents: include_str!("../../seqio/src/record.rs"),
    },
    EmbeddedFile {
        rel_path: "seqio/src/write.rs",
        contents: include_str!("../../seqio/src/write.rs"),
    },
];

const BED_COMPLEMENT_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bed_complement.rs",
    contents: include_str!("../../bed-complement/src/lib.rs"),
}];

const BED_COMPLEMENT_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bed_complement_conformance.rs",
    contents: include_str!("../../bed-complement/tests/complement.rs"),
}];

const BED_INTERSECT_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bed_intersect.rs",
    contents: include_str!("../../bed-intersect/src/lib.rs"),
}];

const BED_INTERSECT_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bed_intersect_conformance.rs",
    contents: include_str!("../../bed-intersect/tests/intersect.rs"),
}];

const BED_LIFTOVER_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bed_liftover.rs",
    contents: include_str!("../../bed-liftover/src/lib.rs"),
}];

const BED_LIFTOVER_TESTS: &[EmbeddedFile] = &[];

const BED_MAP_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bed_map.rs",
    contents: include_str!("../../bed-map/src/lib.rs"),
}];

const BED_MAP_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bed_map_conformance.rs",
    contents: include_str!("../../bed-map/tests/map.rs"),
}];

const BED_MERGE_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bed_merge.rs",
    contents: include_str!("../../bed-merge/src/lib.rs"),
}];

const BED_MERGE_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bed_merge_conformance.rs",
    contents: include_str!("../../bed-merge/tests/merge.rs"),
}];

const BED_NUC_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bed_nuc.rs",
    contents: include_str!("../../bed-nuc/src/lib.rs"),
}];

const BED_NUC_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bed_nuc_conformance.rs",
    contents: include_str!("../../bed-nuc/tests/nuc.rs"),
}];

const BED_SAMPLE_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bed_sample.rs",
    contents: include_str!("../../bed-sample/src/lib.rs"),
}];

const BED_SAMPLE_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bed_sample_conformance.rs",
    contents: include_str!("../../bed-sample/tests/sample.rs"),
}];

const BED_SLOP_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bed_slop.rs",
    contents: include_str!("../../bed-slop/src/lib.rs"),
}];

const BED_SLOP_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bed_slop_conformance.rs",
    contents: include_str!("../../bed-slop/tests/slop.rs"),
}];

const BED_STATS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bed_stats.rs",
    contents: include_str!("../../bed-stats/src/lib.rs"),
}];

const BED_STATS_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bed_stats_conformance.rs",
    contents: include_str!("../../bed-stats/tests/stats.rs"),
}];

const BED_SUBTRACT_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bed_subtract.rs",
    contents: include_str!("../../bed-subtract/src/lib.rs"),
}];

const BED_SUBTRACT_TESTS: &[EmbeddedFile] = &[];

const BED_WINDOWS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bed_windows.rs",
    contents: include_str!("../../bed-windows/src/lib.rs"),
}];

const BED_WINDOWS_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bed_windows_conformance.rs",
    contents: include_str!("../../bed-windows/tests/windows.rs"),
}];

const BGZF_COMPRESS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bgzf_compress.rs",
    contents: include_str!("../../bgzf-compress/src/lib.rs"),
}];

const BGZF_COMPRESS_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bgzf_compress_conformance.rs",
    contents: include_str!("../../bgzf-compress/tests/compress.rs"),
}];

const CHROM_RENAME_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "chrom_rename.rs",
    contents: include_str!("../../chrom-rename/src/lib.rs"),
}];

const CHROM_RENAME_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/chrom_rename_conformance.rs",
    contents: include_str!("../../chrom-rename/tests/rename.rs"),
}];

const FASTA_INDEX_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "fasta_index.rs",
    contents: include_str!("../../fasta-index/src/lib.rs"),
}];

const FASTA_INDEX_TESTS: &[EmbeddedFile] = &[];

const FASTQ_PAIR_CHECK_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "fastq_pair_check.rs",
    contents: include_str!("../../fastq-pair-check/src/lib.rs"),
}];

const FASTQ_PAIR_CHECK_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/fastq_pair_check_conformance.rs",
    contents: include_str!("../../fastq-pair-check/tests/pair_check.rs"),
}];

const GZIP_DECOMPRESS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "gzip_decompress.rs",
    contents: include_str!("../../gzip-decompress/src/lib.rs"),
}];

const GZIP_DECOMPRESS_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/gzip_decompress_conformance.rs",
    contents: include_str!("../../gzip-decompress/tests/gzip.rs"),
}];

const MLP_INFER_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "mlp_infer.rs",
    contents: include_str!("../../mlp-infer/src/lib.rs"),
}];

const MLP_INFER_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/mlp_infer_conformance.rs",
    contents: include_str!("../../mlp-infer/tests/infer.rs"),
}];

const MOD_PILEUP_MERGE_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "mod_pileup_merge.rs",
    contents: include_str!("../../mod-pileup-merge/src/lib.rs"),
}];

const MOD_PILEUP_MERGE_TESTS: &[EmbeddedFile] = &[];

const REDACT_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "redact.rs",
    contents: include_str!("../../redact/src/lib.rs"),
}];

const REDACT_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/redact_conformance.rs",
    contents: include_str!("../../redact/tests/redact.rs"),
}];

const SEQ_DETECT_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "seq_detect.rs",
    contents: include_str!("../../seq-detect/src/lib.rs"),
}];

const SEQ_DETECT_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/seq_detect_conformance.rs",
    contents: include_str!("../../seq-detect/tests/detect.rs"),
}];

const SEQ_FILTER_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "seq_filter.rs",
    contents: include_str!("../../seq-filter/src/lib.rs"),
}];

const SEQ_FILTER_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/seq_filter_conformance.rs",
    contents: include_str!("../../seq-filter/tests/filter.rs"),
}];

const SEQ_KMER_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "seq_kmer.rs",
    contents: include_str!("../../seq-kmer/src/lib.rs"),
}];

const SEQ_KMER_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/seq_kmer_conformance.rs",
    contents: include_str!("../../seq-kmer/tests/kmer.rs"),
}];

const SEQ_QUAL_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "seq_qual.rs",
    contents: include_str!("../../seq-qual/src/lib.rs"),
}];

const SEQ_QUAL_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/seq_qual_conformance.rs",
    contents: include_str!("../../seq-qual/tests/qual.rs"),
}];

const SEQ_REVCOMP_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "seq_revcomp.rs",
    contents: include_str!("../../seq-revcomp/src/lib.rs"),
}];

const SEQ_REVCOMP_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/seq_revcomp_conformance.rs",
    contents: include_str!("../../seq-revcomp/tests/revcomp.rs"),
}];

const SEQ_STATS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "seq_stats.rs",
    contents: include_str!("../../seq-stats/src/lib.rs"),
}];

const SEQ_STATS_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/seq_stats_conformance.rs",
    contents: include_str!("../../seq-stats/tests/stats.rs"),
}];

const SEQ_TRIM_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "seq_trim.rs",
    contents: include_str!("../../seq-trim/src/lib.rs"),
}];

const SEQ_TRIM_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/seq_trim_conformance.rs",
    contents: include_str!("../../seq-trim/tests/trim.rs"),
}];

const VCFIO_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        rel_path: "vcfio/Cargo.toml",
        contents: include_str!("../../vcfio/Cargo.toml"),
    },
    EmbeddedFile {
        rel_path: "vcfio/README.md",
        contents: include_str!("../../vcfio/README.md"),
    },
    EmbeddedFile {
        rel_path: "vcfio/src/lib.rs",
        contents: include_str!("../../vcfio/src/lib.rs"),
    },
    EmbeddedFile {
        rel_path: "vcfio/src/error.rs",
        contents: include_str!("../../vcfio/src/error.rs"),
    },
    EmbeddedFile {
        rel_path: "vcfio/src/header.rs",
        contents: include_str!("../../vcfio/src/header.rs"),
    },
    EmbeddedFile {
        rel_path: "vcfio/src/push.rs",
        contents: include_str!("../../vcfio/src/push.rs"),
    },
    EmbeddedFile {
        rel_path: "vcfio/src/reader.rs",
        contents: include_str!("../../vcfio/src/reader.rs"),
    },
    EmbeddedFile {
        rel_path: "vcfio/src/record.rs",
        contents: include_str!("../../vcfio/src/record.rs"),
    },
];

const VCF_BED_INTERSECT_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "vcf_bed_intersect.rs",
    contents: include_str!("../../vcf-bed-intersect/src/lib.rs"),
}];

const VCF_BED_INTERSECT_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/vcf_bed_intersect_conformance.rs",
    contents: include_str!("../../vcf-bed-intersect/tests/intersect.rs"),
}];

const VCF_CONCORDANCE_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "vcf_concordance.rs",
    contents: include_str!("../../vcf-concordance/src/lib.rs"),
}];

const VCF_CONCORDANCE_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/vcf_concordance_conformance.rs",
    contents: include_str!("../../vcf-concordance/tests/concordance.rs"),
}];

const VCF_FILTER_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "vcf_filter.rs",
    contents: include_str!("../../vcf-filter/src/lib.rs"),
}];

const VCF_FILTER_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/vcf_filter_conformance.rs",
    contents: include_str!("../../vcf-filter/tests/filter.rs"),
}];

const VCF_NORMALIZE_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "vcf_normalize.rs",
    contents: include_str!("../../vcf-normalize/src/lib.rs"),
}];

const VCF_NORMALIZE_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/vcf_normalize_conformance.rs",
    contents: include_str!("../../vcf-normalize/tests/normalize.rs"),
}];

const VCF_STATS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "vcf_stats.rs",
    contents: include_str!("../../vcf-stats/src/lib.rs"),
}];

const VCF_STATS_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/vcf_stats_conformance.rs",
    contents: include_str!("../../vcf-stats/tests/stats.rs"),
}];

const GFFIO_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        rel_path: "gffio/Cargo.toml",
        contents: include_str!("../../gffio/Cargo.toml"),
    },
    EmbeddedFile {
        rel_path: "gffio/README.md",
        contents: include_str!("../../gffio/README.md"),
    },
    EmbeddedFile {
        rel_path: "gffio/src/lib.rs",
        contents: include_str!("../../gffio/src/lib.rs"),
    },
    EmbeddedFile {
        rel_path: "gffio/src/attributes.rs",
        contents: include_str!("../../gffio/src/attributes.rs"),
    },
    EmbeddedFile {
        rel_path: "gffio/src/error.rs",
        contents: include_str!("../../gffio/src/error.rs"),
    },
    EmbeddedFile {
        rel_path: "gffio/src/reader.rs",
        contents: include_str!("../../gffio/src/reader.rs"),
    },
    EmbeddedFile {
        rel_path: "gffio/src/record.rs",
        contents: include_str!("../../gffio/src/record.rs"),
    },
];

const GFF_STATS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "gff_stats.rs",
    contents: include_str!("../../gff-stats/src/lib.rs"),
}];

const GFF_STATS_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/gff_stats_conformance.rs",
    contents: include_str!("../../gff-stats/tests/stats.rs"),
}];

const GFF_TO_BED_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "gff_to_bed.rs",
    contents: include_str!("../../gff-to-bed/src/lib.rs"),
}];

const GFF_TO_BED_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/gff_to_bed_conformance.rs",
    contents: include_str!("../../gff-to-bed/tests/convert.rs"),
}];

const BAM_ALLELE_COUNTS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_allele_counts.rs",
    contents: include_str!("../../bam-allele-counts/src/lib.rs"),
}];

const BAM_ALLELE_COUNTS_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bam_allele_counts_conformance.rs",
    contents: include_str!("../../bam-allele-counts/tests/allele_counts.rs"),
}];

const BAM_CHIMERIC_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_chimeric.rs",
    contents: include_str!("../../bam-chimeric/src/lib.rs"),
}];

const BAM_CAT_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_cat.rs",
    contents: include_str!("../../bam-cat/src/lib.rs"),
}];

const BAM_CAT_TESTS: &[EmbeddedFile] = &[];

const BAM_CHIMERIC_TESTS: &[EmbeddedFile] = &[];

const BAM_DEPTH_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_depth.rs",
    contents: include_str!("../../bam-depth/src/lib.rs"),
}];

const BAM_DEPTH_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bam_depth_conformance.rs",
    contents: include_str!("../../bam-depth/tests/depth.rs"),
}];

const BAM_FILTER_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_filter.rs",
    contents: include_str!("../../bam-filter/src/lib.rs"),
}];

const BAM_FILTER_TESTS: &[EmbeddedFile] = &[];

const BAM_INDEX_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_index.rs",
    contents: include_str!("../../bam-index/src/lib.rs"),
}];

const BAM_INDEX_TESTS: &[EmbeddedFile] = &[];

const BAM_MOD_PILEUP_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_mod_pileup.rs",
    contents: include_str!("../../bam-mod-pileup/src/lib.rs"),
}];

const BAM_MOD_PILEUP_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bam_mod_pileup_conformance.rs",
    contents: include_str!("../../bam-mod-pileup/tests/pileup.rs"),
}];

const BAM_REDACT_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_redact.rs",
    contents: include_str!("../../bam-redact/src/lib.rs"),
}];

const BAM_REDACT_TESTS: &[EmbeddedFile] = &[];

const BAM_STATS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_stats.rs",
    contents: include_str!("../../bam-stats/src/lib.rs"),
}];

const BAM_STATS_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/bam_stats_conformance.rs",
    contents: include_str!("../../bam-stats/tests/stats.rs"),
}];

const BAM_UMI_STATS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_umi_stats.rs",
    contents: include_str!("../../bam-umi-stats/src/lib.rs"),
}];

const BAM_UMI_STATS_TESTS: &[EmbeddedFile] = &[];

const ALLELE_CONCORDANCE_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "allele_concordance.rs",
    contents: include_str!("../../allele-concordance/src/lib.rs"),
}];

const ALLELE_CONCORDANCE_TESTS: &[EmbeddedFile] = &[];

const BCF_TO_VCF_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bcf_to_vcf.rs",
    contents: include_str!("../../bcf-to-vcf/src/lib.rs"),
}];

const BCF_TO_VCF_TESTS: &[EmbeddedFile] = &[];

const VCF_TO_BCF_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "vcf_to_bcf.rs",
    contents: include_str!("../../vcf-to-bcf/src/lib.rs"),
}];

const VCF_TO_BCF_TESTS: &[EmbeddedFile] = &[];

const TABIX_INDEX_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tabix_index.rs",
    contents: include_str!("../../tabix-index/src/lib.rs"),
}];

const TABIX_INDEX_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/tabix_index_conformance.rs",
    contents: include_str!("../../tabix-index/tests/deep_coverage.rs"),
}];

const VCF_CONCAT_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "vcf_concat.rs",
    contents: include_str!("../../vcf-concat/src/lib.rs"),
}];

const VCF_CONCAT_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/vcf_concat_conformance.rs",
    contents: include_str!("../../vcf-concat/tests/deep_coverage.rs"),
}];

const VCF_QUERY_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "vcf_query.rs",
    contents: include_str!("../../vcf-query/src/lib.rs"),
}];

const VCF_QUERY_TESTS: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tests/vcf_query_conformance.rs",
    contents: include_str!("../../vcf-query/tests/deep_coverage.rs"),
}];

const BAM_TIME_SLICE_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_time_slice.rs",
    contents: include_str!("../../bam-time-slice/src/lib.rs"),
}];

const BAM_TIME_SLICE_TESTS: &[EmbeddedFile] = &[];

const BAM_LONGREAD_QC_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_longread_qc.rs",
    contents: include_str!("../../bam-longread-qc/src/lib.rs"),
}];

const BAM_LONGREAD_QC_TESTS: &[EmbeddedFile] = &[];

const VCF_PHASE_STATS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "vcf_phase_stats.rs",
    contents: include_str!("../../vcf-phase-stats/src/lib.rs"),
}];

const VCF_PHASE_STATS_TESTS: &[EmbeddedFile] = &[];

const BAM_BIN_COUNTS_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_bin_counts.rs",
    contents: include_str!("../../bam-bin-counts/src/lib.rs"),
}];

const BAM_BIN_COUNTS_TESTS: &[EmbeddedFile] = &[];

const LINEAR_INFER_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "linear_infer.rs",
    contents: include_str!("../../linear-infer/src/lib.rs"),
}];

const LINEAR_INFER_TESTS: &[EmbeddedFile] = &[];

const MOD_PILEUP_TO_FEATURES_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "mod_pileup_to_features.rs",
    contents: include_str!("../../mod-pileup-to-features/src/lib.rs"),
}];

const MOD_PILEUP_TO_FEATURES_TESTS: &[EmbeddedFile] = &[];

const BAM_MERGE_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_merge.rs",
    contents: include_str!("../../bam-merge/src/lib.rs"),
}];

const BAM_MERGE_TESTS: &[EmbeddedFile] = &[];

const BAM_SORT_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "bam_sort.rs",
    contents: include_str!("../../bam-sort/src/lib.rs"),
}];

const BAM_SORT_TESTS: &[EmbeddedFile] = &[];

const TREE_INFER_SOURCES: &[EmbeddedFile] = &[EmbeddedFile {
    rel_path: "tree_infer.rs",
    contents: include_str!("../../tree-infer/src/lib.rs"),
}];

const TREE_INFER_TESTS: &[EmbeddedFile] = &[];

pub static TOOLS: &[ToolEntry] = &[
    ToolEntry {
        id: "moonwater.allele-concordance",
        version: "1.0.0",
        crate_name: "moonwater-allele-concordance",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../allele-concordance/moonwater-tool.json"),
        source_files: ALLELE_CONCORDANCE_SOURCES,
        test_files: ALLELE_CONCORDANCE_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-allele-counts",
        version: "1.0.0",
        crate_name: "moonwater-bam-allele-counts",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: true,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-allele-counts/moonwater-tool.json"),
        source_files: BAM_ALLELE_COUNTS_SOURCES,
        test_files: BAM_ALLELE_COUNTS_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-bin-counts",
        version: "0.1.0",
        crate_name: "moonwater-bam-bin-counts",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-bin-counts/moonwater-tool.json"),
        source_files: BAM_BIN_COUNTS_SOURCES,
        test_files: BAM_BIN_COUNTS_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-cat",
        version: "1.0.0",
        crate_name: "moonwater-bam-cat",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-cat/moonwater-tool.json"),
        source_files: BAM_CAT_SOURCES,
        test_files: BAM_CAT_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-chimeric",
        version: "1.0.0",
        crate_name: "moonwater-bam-chimeric",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-chimeric/moonwater-tool.json"),
        source_files: BAM_CHIMERIC_SOURCES,
        test_files: BAM_CHIMERIC_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-depth",
        version: "1.0.0",
        crate_name: "moonwater-bam-depth",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-depth/moonwater-tool.json"),
        source_files: BAM_DEPTH_SOURCES,
        test_files: BAM_DEPTH_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-filter",
        version: "1.0.0",
        crate_name: "moonwater-bam-filter",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-filter/moonwater-tool.json"),
        source_files: BAM_FILTER_SOURCES,
        test_files: BAM_FILTER_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-index",
        version: "1.0.0",
        crate_name: "moonwater-bam-index",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-index/moonwater-tool.json"),
        source_files: BAM_INDEX_SOURCES,
        test_files: BAM_INDEX_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-longread-qc",
        version: "0.1.0",
        crate_name: "moonwater-bam-longread-qc",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-longread-qc/moonwater-tool.json"),
        source_files: BAM_LONGREAD_QC_SOURCES,
        test_files: BAM_LONGREAD_QC_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-merge",
        version: "0.1.0",
        crate_name: "moonwater-bam-merge",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-merge/moonwater-tool.json"),
        source_files: BAM_MERGE_SOURCES,
        test_files: BAM_MERGE_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-mod-pileup",
        version: "1.0.0",
        crate_name: "moonwater-bam-mod-pileup",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-mod-pileup/moonwater-tool.json"),
        source_files: BAM_MOD_PILEUP_SOURCES,
        test_files: BAM_MOD_PILEUP_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-redact",
        version: "1.0.0",
        crate_name: "moonwater-bam-redact",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-redact/moonwater-tool.json"),
        source_files: BAM_REDACT_SOURCES,
        test_files: BAM_REDACT_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-sort",
        version: "0.1.0",
        crate_name: "moonwater-bam-sort",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-sort/moonwater-tool.json"),
        source_files: BAM_SORT_SOURCES,
        test_files: BAM_SORT_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-stats",
        version: "1.0.0",
        crate_name: "moonwater-bam-stats",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-stats/moonwater-tool.json"),
        source_files: BAM_STATS_SOURCES,
        test_files: BAM_STATS_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-time-slice",
        version: "0.1.0",
        crate_name: "moonwater-bam-time-slice",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-time-slice/moonwater-tool.json"),
        source_files: BAM_TIME_SLICE_SOURCES,
        test_files: BAM_TIME_SLICE_TESTS,
    },
    ToolEntry {
        id: "moonwater.bam-umi-stats",
        version: "1.0.0",
        crate_name: "moonwater-bam-umi-stats",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bam-umi-stats/moonwater-tool.json"),
        source_files: BAM_UMI_STATS_SOURCES,
        test_files: BAM_UMI_STATS_TESTS,
    },
    ToolEntry {
        id: "moonwater.bcf-to-vcf",
        version: "1.0.0",
        crate_name: "moonwater-bcf-to-vcf",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bcf-to-vcf/moonwater-tool.json"),
        source_files: BCF_TO_VCF_SOURCES,
        test_files: BCF_TO_VCF_TESTS,
    },
    ToolEntry {
        id: "moonwater.bed-complement",
        version: "1.0.0",
        crate_name: "moonwater-bed-complement",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../bed-complement/moonwater-tool.json"),
        source_files: BED_COMPLEMENT_SOURCES,
        test_files: BED_COMPLEMENT_TESTS,
    },
    ToolEntry {
        id: "moonwater.bed-intersect",
        version: "1.0.0",
        crate_name: "moonwater-bed-intersect",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../bed-intersect/moonwater-tool.json"),
        source_files: BED_INTERSECT_SOURCES,
        test_files: BED_INTERSECT_TESTS,
    },
    ToolEntry {
        id: "moonwater.bed-liftover",
        version: "1.0.0",
        crate_name: "moonwater-bed-liftover",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../bed-liftover/moonwater-tool.json"),
        source_files: BED_LIFTOVER_SOURCES,
        test_files: BED_LIFTOVER_TESTS,
    },
    ToolEntry {
        id: "moonwater.bed-map",
        version: "1.0.0",
        crate_name: "moonwater-bed-map",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../bed-map/moonwater-tool.json"),
        source_files: BED_MAP_SOURCES,
        test_files: BED_MAP_TESTS,
    },
    ToolEntry {
        id: "moonwater.bed-merge",
        version: "1.0.0",
        crate_name: "moonwater-bed-merge",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../bed-merge/moonwater-tool.json"),
        source_files: BED_MERGE_SOURCES,
        test_files: BED_MERGE_TESTS,
    },
    ToolEntry {
        id: "moonwater.bed-nuc",
        version: "1.0.0",
        crate_name: "moonwater-bed-nuc",
        uses_seqio: true,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../bed-nuc/moonwater-tool.json"),
        source_files: BED_NUC_SOURCES,
        test_files: BED_NUC_TESTS,
    },
    ToolEntry {
        id: "moonwater.bed-sample",
        version: "1.0.0",
        crate_name: "moonwater-bed-sample",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../bed-sample/moonwater-tool.json"),
        source_files: BED_SAMPLE_SOURCES,
        test_files: BED_SAMPLE_TESTS,
    },
    ToolEntry {
        id: "moonwater.bed-slop",
        version: "1.0.0",
        crate_name: "moonwater-bed-slop",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../bed-slop/moonwater-tool.json"),
        source_files: BED_SLOP_SOURCES,
        test_files: BED_SLOP_TESTS,
    },
    ToolEntry {
        id: "moonwater.bed-stats",
        version: "1.0.0",
        crate_name: "moonwater-bed-stats",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../bed-stats/moonwater-tool.json"),
        source_files: BED_STATS_SOURCES,
        test_files: BED_STATS_TESTS,
    },
    ToolEntry {
        id: "moonwater.bed-subtract",
        version: "0.1.0",
        crate_name: "moonwater-bed-subtract",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../bed-subtract/moonwater-tool.json"),
        source_files: BED_SUBTRACT_SOURCES,
        test_files: BED_SUBTRACT_TESTS,
    },
    ToolEntry {
        id: "moonwater.bed-windows",
        version: "1.0.0",
        crate_name: "moonwater-bed-windows",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../bed-windows/moonwater-tool.json"),
        source_files: BED_WINDOWS_SOURCES,
        test_files: BED_WINDOWS_TESTS,
    },
    ToolEntry {
        id: "moonwater.bgzf-compress",
        version: "1.0.0",
        crate_name: "moonwater-bgzf-compress",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../bgzf-compress/moonwater-tool.json"),
        source_files: BGZF_COMPRESS_SOURCES,
        test_files: BGZF_COMPRESS_TESTS,
    },
    ToolEntry {
        id: "moonwater.chrom-rename",
        version: "1.0.0",
        crate_name: "moonwater-chrom-rename",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../chrom-rename/moonwater-tool.json"),
        source_files: CHROM_RENAME_SOURCES,
        test_files: CHROM_RENAME_TESTS,
    },
    ToolEntry {
        id: "moonwater.fasta-index",
        version: "0.1.0",
        crate_name: "moonwater-fasta-index",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../fasta-index/moonwater-tool.json"),
        source_files: FASTA_INDEX_SOURCES,
        test_files: FASTA_INDEX_TESTS,
    },
    ToolEntry {
        id: "moonwater.fastq-pair-check",
        version: "1.0.0",
        crate_name: "moonwater-fastq-pair-check",
        uses_seqio: true,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../fastq-pair-check/moonwater-tool.json"),
        source_files: FASTQ_PAIR_CHECK_SOURCES,
        test_files: FASTQ_PAIR_CHECK_TESTS,
    },
    ToolEntry {
        id: "moonwater.gff-stats",
        version: "1.0.0",
        crate_name: "moonwater-gff-stats",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: true,
        external_dependencies: 0,
        manifest_json: include_str!("../../gff-stats/moonwater-tool.json"),
        source_files: GFF_STATS_SOURCES,
        test_files: GFF_STATS_TESTS,
    },
    ToolEntry {
        id: "moonwater.gff-to-bed",
        version: "1.0.0",
        crate_name: "moonwater-gff-to-bed",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: true,
        external_dependencies: 0,
        manifest_json: include_str!("../../gff-to-bed/moonwater-tool.json"),
        source_files: GFF_TO_BED_SOURCES,
        test_files: GFF_TO_BED_TESTS,
    },
    ToolEntry {
        id: "moonwater.gzip-decompress",
        version: "1.0.0",
        crate_name: "moonwater-gzip-decompress",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../gzip-decompress/moonwater-tool.json"),
        source_files: GZIP_DECOMPRESS_SOURCES,
        test_files: GZIP_DECOMPRESS_TESTS,
    },
    ToolEntry {
        id: "moonwater.linear-infer",
        version: "0.1.0",
        crate_name: "moonwater-linear-infer",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../linear-infer/moonwater-tool.json"),
        source_files: LINEAR_INFER_SOURCES,
        test_files: LINEAR_INFER_TESTS,
    },
    ToolEntry {
        id: "moonwater.mlp-infer",
        version: "1.0.0",
        crate_name: "moonwater-mlp-infer",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../mlp-infer/moonwater-tool.json"),
        source_files: MLP_INFER_SOURCES,
        test_files: MLP_INFER_TESTS,
    },
    ToolEntry {
        id: "moonwater.mod-pileup-merge",
        version: "1.0.0",
        crate_name: "moonwater-mod-pileup-merge",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../mod-pileup-merge/moonwater-tool.json"),
        source_files: MOD_PILEUP_MERGE_SOURCES,
        test_files: MOD_PILEUP_MERGE_TESTS,
    },
    ToolEntry {
        id: "moonwater.mod-pileup-to-features",
        version: "0.1.0",
        crate_name: "moonwater-mod-pileup-to-features",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../mod-pileup-to-features/moonwater-tool.json"),
        source_files: MOD_PILEUP_TO_FEATURES_SOURCES,
        test_files: MOD_PILEUP_TO_FEATURES_TESTS,
    },
    ToolEntry {
        id: "moonwater.redact",
        version: "1.0.0",
        crate_name: "moonwater-redact",
        uses_seqio: true,
        uses_bedio: true,
        uses_vcfio: true,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../redact/moonwater-tool.json"),
        source_files: REDACT_SOURCES,
        test_files: REDACT_TESTS,
    },
    ToolEntry {
        id: "moonwater.seq-detect",
        version: "1.0.0",
        crate_name: "moonwater-seq-detect",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../seq-detect/moonwater-tool.json"),
        source_files: SEQ_DETECT_SOURCES,
        test_files: SEQ_DETECT_TESTS,
    },
    ToolEntry {
        id: "moonwater.seq-filter",
        version: "1.0.0",
        crate_name: "moonwater-seq-filter",
        uses_seqio: true,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../seq-filter/moonwater-tool.json"),
        source_files: SEQ_FILTER_SOURCES,
        test_files: SEQ_FILTER_TESTS,
    },
    ToolEntry {
        id: "moonwater.seq-kmer",
        version: "1.0.0",
        crate_name: "moonwater-seq-kmer",
        uses_seqio: true,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../seq-kmer/moonwater-tool.json"),
        source_files: SEQ_KMER_SOURCES,
        test_files: SEQ_KMER_TESTS,
    },
    ToolEntry {
        id: "moonwater.seq-qual",
        version: "1.0.0",
        crate_name: "moonwater-seq-qual",
        uses_seqio: true,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../seq-qual/moonwater-tool.json"),
        source_files: SEQ_QUAL_SOURCES,
        test_files: SEQ_QUAL_TESTS,
    },
    ToolEntry {
        id: "moonwater.seq-revcomp",
        version: "1.0.0",
        crate_name: "moonwater-seq-revcomp",
        uses_seqio: true,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../seq-revcomp/moonwater-tool.json"),
        source_files: SEQ_REVCOMP_SOURCES,
        test_files: SEQ_REVCOMP_TESTS,
    },
    ToolEntry {
        id: "moonwater.seq-stats",
        version: "1.0.0",
        crate_name: "moonwater-seq-stats",
        uses_seqio: true,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../seq-stats/moonwater-tool.json"),
        source_files: SEQ_STATS_SOURCES,
        test_files: SEQ_STATS_TESTS,
    },
    ToolEntry {
        id: "moonwater.seq-trim",
        version: "1.0.0",
        crate_name: "moonwater-seq-trim",
        uses_seqio: true,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../seq-trim/moonwater-tool.json"),
        source_files: SEQ_TRIM_SOURCES,
        test_files: SEQ_TRIM_TESTS,
    },
    ToolEntry {
        id: "moonwater.tabix-index",
        version: "0.1.0",
        crate_name: "moonwater-tabix-index",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../tabix-index/moonwater-tool.json"),
        source_files: TABIX_INDEX_SOURCES,
        test_files: TABIX_INDEX_TESTS,
    },
    ToolEntry {
        id: "moonwater.tree-infer",
        version: "0.1.0",
        crate_name: "moonwater-tree-infer",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../tree-infer/moonwater-tool.json"),
        source_files: TREE_INFER_SOURCES,
        test_files: TREE_INFER_TESTS,
    },
    ToolEntry {
        id: "moonwater.vcf-bed-intersect",
        version: "1.0.0",
        crate_name: "moonwater-vcf-bed-intersect",
        uses_seqio: false,
        uses_bedio: true,
        uses_vcfio: true,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../vcf-bed-intersect/moonwater-tool.json"),
        source_files: VCF_BED_INTERSECT_SOURCES,
        test_files: VCF_BED_INTERSECT_TESTS,
    },
    ToolEntry {
        id: "moonwater.vcf-concat",
        version: "0.1.0",
        crate_name: "moonwater-vcf-concat",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: true,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../vcf-concat/moonwater-tool.json"),
        source_files: VCF_CONCAT_SOURCES,
        test_files: VCF_CONCAT_TESTS,
    },
    ToolEntry {
        id: "moonwater.vcf-concordance",
        version: "1.0.0",
        crate_name: "moonwater-vcf-concordance",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: true,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../vcf-concordance/moonwater-tool.json"),
        source_files: VCF_CONCORDANCE_SOURCES,
        test_files: VCF_CONCORDANCE_TESTS,
    },
    ToolEntry {
        id: "moonwater.vcf-filter",
        version: "1.0.0",
        crate_name: "moonwater-vcf-filter",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: true,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../vcf-filter/moonwater-tool.json"),
        source_files: VCF_FILTER_SOURCES,
        test_files: VCF_FILTER_TESTS,
    },
    ToolEntry {
        id: "moonwater.vcf-normalize",
        version: "1.0.0",
        crate_name: "moonwater-vcf-normalize",
        uses_seqio: true,
        uses_bedio: false,
        uses_vcfio: true,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../vcf-normalize/moonwater-tool.json"),
        source_files: VCF_NORMALIZE_SOURCES,
        test_files: VCF_NORMALIZE_TESTS,
    },
    ToolEntry {
        id: "moonwater.vcf-phase-stats",
        version: "0.1.0",
        crate_name: "moonwater-vcf-phase-stats",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: true,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../vcf-phase-stats/moonwater-tool.json"),
        source_files: VCF_PHASE_STATS_SOURCES,
        test_files: VCF_PHASE_STATS_TESTS,
    },
    ToolEntry {
        id: "moonwater.vcf-query",
        version: "0.1.0",
        crate_name: "moonwater-vcf-query",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: true,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../vcf-query/moonwater-tool.json"),
        source_files: VCF_QUERY_SOURCES,
        test_files: VCF_QUERY_TESTS,
    },
    ToolEntry {
        id: "moonwater.vcf-stats",
        version: "1.0.0",
        crate_name: "moonwater-vcf-stats",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: true,
        uses_gffio: false,
        external_dependencies: 0,
        manifest_json: include_str!("../../vcf-stats/moonwater-tool.json"),
        source_files: VCF_STATS_SOURCES,
        test_files: VCF_STATS_TESTS,
    },
    ToolEntry {
        id: "moonwater.vcf-to-bcf",
        version: "1.0.0",
        crate_name: "moonwater-vcf-to-bcf",
        uses_seqio: false,
        uses_bedio: false,
        uses_vcfio: false,
        uses_gffio: false,
        external_dependencies: 1,
        manifest_json: include_str!("../../vcf-to-bcf/moonwater-tool.json"),
        source_files: VCF_TO_BCF_SOURCES,
        test_files: VCF_TO_BCF_TESTS,
    },
];

/// Look up a tool by `"id"` or `"id@version"`.
pub fn find_tool(spec: &str) -> Result<&'static ToolEntry, CliError> {
    if let Some((id, version)) = spec.split_once('@') {
        TOOLS
            .iter()
            .find(|t| t.id == id && t.version == version)
            .ok_or_else(|| {
                CliError::unknown_tool(format!(
                    "unknown tool `{id}@{version}`; run `moonwater list --json` for available tools"
                ))
                .with_tool(spec)
            })
    } else {
        TOOLS.iter().find(|t| t.id == spec).ok_or_else(|| {
            CliError::unknown_tool(format!(
                "unknown tool `{spec}`; run `moonwater list --json` for available tools"
            ))
            .with_tool(spec)
        })
    }
}

/// Compact discovery list JSON for `moonwater list --json`.
pub fn list_tools_json() -> Result<String, CliError> {
    let mut items = Vec::with_capacity(TOOLS.len());
    for entry in TOOLS {
        let parsed = parse_json(entry.manifest_json)
            .map_err(|e| CliError::io(format!("embedded manifest error for {}: {e}", entry.id)))?;
        let root = parsed
            .as_object()
            .ok_or_else(|| CliError::io("manifest root is not object"))?;
        let tool = root
            .get("tool")
            .and_then(JsonValue::as_object)
            .ok_or_else(|| CliError::io("manifest missing tool"))?;
        let doc = root
            .get("documentation")
            .and_then(JsonValue::as_object)
            .ok_or_else(|| CliError::io("manifest missing documentation"))?;

        let mut summary = BTreeMap::new();
        for key in [
            "ref",
            "name",
            "summary",
            "domain",
            "kind",
            "maturity",
            "inputs",
            "outputs",
            "resolvedDefaults",
        ] {
            if let Some(v) = tool.get(key) {
                summary.insert(key.to_string(), v.clone());
            }
        }
        if let Some(complexity) = doc.get("complexity") {
            summary.insert("complexity".to_string(), complexity.clone());
        }
        if let Some(data_flow) = doc.get("dataFlow") {
            summary.insert("dataFlow".to_string(), data_flow.clone());
        }
        summary.insert(
            "license".to_string(),
            JsonValue::String("MIT OR Apache-2.0".to_string()),
        );
        summary.insert(
            "externalDependencies".to_string(),
            JsonValue::Int(entry.external_dependencies),
        );
        items.push(JsonValue::Object(summary));
    }
    Ok(JsonValue::Array(items).to_canonical_string())
}

/// Human-readable summary table for `moonwater list`.
pub fn list_tools_human() -> String {
    let mut out = String::new();
    out.push_str(
        "ID                         VERSION  KIND       TIME            SPACE         SUMMARY\n",
    );
    for entry in TOOLS {
        let parsed = parse_json(entry.manifest_json).ok();
        let summary = parsed
            .as_ref()
            .and_then(|v| {
                v.as_object()?
                    .get("tool")?
                    .as_object()?
                    .get("summary")?
                    .as_str()
            })
            .unwrap_or("");
        let kind = parsed
            .as_ref()
            .and_then(|v| {
                v.as_object()?
                    .get("tool")?
                    .as_object()?
                    .get("kind")?
                    .as_str()
            })
            .unwrap_or("");
        let time = parsed
            .as_ref()
            .and_then(|v| {
                v.as_object()?
                    .get("documentation")?
                    .as_object()?
                    .get("complexity")?
                    .as_object()?
                    .get("time")?
                    .as_str()
            })
            .unwrap_or("-");
        let space = parsed
            .as_ref()
            .and_then(|v| {
                v.as_object()?
                    .get("documentation")?
                    .as_object()?
                    .get("complexity")?
                    .as_object()?
                    .get("space")?
                    .as_str()
            })
            .unwrap_or("-");
        out.push_str(&format!(
            "{:<26} {:<8} {:<10} {:<15} {:<13} {}\n",
            entry.id, entry.version, kind, time, space, summary
        ));
    }
    out
}

/// Full manifest descriptor for one declared tool input port (including ADR-0026 variadic metadata).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInputPortSpec {
    pub name: String,
    pub required: bool,
    pub variadic: bool,
    pub min_items: u64,
}

/// Return full declared input port descriptors in manifest order for `tool`.
pub fn tool_input_port_specs(tool: &ToolEntry) -> Result<Vec<ToolInputPortSpec>, CliError> {
    let parsed = parse_json(tool.manifest_json)
        .map_err(|e| CliError::io(format!("manifest parse failed: {e}")))?;
    let ports = parsed
        .as_object()
        .and_then(|r| r.get("tool"))
        .and_then(JsonValue::as_object)
        .and_then(|t| t.get("inputs"))
        .and_then(JsonValue::as_array)
        .ok_or_else(|| CliError::io("manifest missing tool.inputs"))?;
    let mut out = Vec::with_capacity(ports.len());
    for port in ports {
        let obj = port
            .as_object()
            .ok_or_else(|| CliError::io("input port entry is not object"))?;
        let name = obj
            .get("name")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| CliError::io("input port missing name"))?;
        let required = obj
            .get("required")
            .and_then(|v| match v {
                JsonValue::Bool(b) => Some(*b),
                _ => None,
            })
            .unwrap_or(true);
        let variadic = obj
            .get("variadic")
            .and_then(|v| match v {
                JsonValue::Bool(b) => Some(*b),
                _ => None,
            })
            .unwrap_or(false);
        let min_items = obj
            .get("minItems")
            .and_then(|v| match v {
                JsonValue::Int(n) if *n >= 0 => Some(*n as u64),
                _ => None,
            })
            .unwrap_or(1);
        out.push(ToolInputPortSpec {
            name: name.to_string(),
            required,
            variadic,
            min_items,
        });
    }
    Ok(out)
}

/// Return declared input ports `(name, required)` in manifest order for `tool`.
pub fn tool_input_ports(tool: &ToolEntry) -> Result<Vec<(String, bool)>, CliError> {
    Ok(tool_input_port_specs(tool)?
        .into_iter()
        .map(|p| (p.name, p.required))
        .collect())
}

/// Validate scientific configuration JSON for a specific built-in tool.
pub fn validate_tool_config(tool: &ToolEntry, config_json: &[u8]) -> Result<(), CliError> {
    let res = match (tool.id, tool.version) {
        ("moonwater.allele-concordance", "1.0.0") => {
            moonwater_allele_concordance::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.bam-allele-counts", "1.0.0") => {
            moonwater_bam_allele_counts::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.bam-cat", "1.0.0") => moonwater_bam_cat::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bam-chimeric", "1.0.0") => moonwater_bam_chimeric::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bam-depth", "1.0.0") => moonwater_bam_depth::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bam-filter", "1.0.0") => moonwater_bam_filter::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bam-index", "1.0.0") => moonwater_bam_index::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bam-mod-pileup", "1.0.0") => {
            moonwater_bam_mod_pileup::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.bam-redact", "1.0.0") => moonwater_bam_redact::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bam-stats", "1.0.0") => moonwater_bam_stats::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bam-umi-stats", "1.0.0") => moonwater_bam_umi_stats::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bcf-to-vcf", "1.0.0") => moonwater_bcf_to_vcf::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bed-complement", "1.0.0") => {
            moonwater_bed_complement::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.bed-intersect", "1.0.0") => moonwater_bed_intersect::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bed-liftover", "1.0.0") => moonwater_bed_liftover::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bed-map", "1.0.0") => moonwater_bed_map::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bed-merge", "1.0.0") => moonwater_bed_merge::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bed-nuc", "1.0.0") => moonwater_bed_nuc::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bed-sample", "1.0.0") => moonwater_bed_sample::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bed-slop", "1.0.0") => moonwater_bed_slop::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bed-stats", "1.0.0") => moonwater_bed_stats::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bed-subtract", "0.1.0") => moonwater_bed_subtract::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bed-windows", "1.0.0") => moonwater_bed_windows::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bgzf-compress", "1.0.0") => moonwater_bgzf_compress::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.chrom-rename", "1.0.0") => moonwater_chrom_rename::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.fasta-index", "0.1.0") => moonwater_fasta_index::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.fastq-pair-check", "1.0.0") => {
            moonwater_fastq_pair_check::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.gff-stats", "1.0.0") => moonwater_gff_stats::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.gff-to-bed", "1.0.0") => moonwater_gff_to_bed::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.gzip-decompress", "1.0.0") => {
            moonwater_gzip_decompress::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.mlp-infer", "1.0.0") => moonwater_mlp_infer::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.mod-pileup-merge", "1.0.0") => {
            moonwater_mod_pileup_merge::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.redact", "1.0.0") => moonwater_redact::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.seq-detect", "1.0.0") => moonwater_seq_detect::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.seq-filter", "1.0.0") => moonwater_seq_filter::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.seq-kmer", "1.0.0") => moonwater_seq_kmer::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.seq-qual", "1.0.0") => moonwater_seq_qual::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.seq-revcomp", "1.0.0") => moonwater_seq_revcomp::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.seq-stats", "1.0.0") => moonwater_seq_stats::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.seq-trim", "1.0.0") => moonwater_seq_trim::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.tabix-index", "0.1.0") => moonwater_tabix_index::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.vcf-bed-intersect", "1.0.0") => {
            moonwater_vcf_bed_intersect::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.vcf-concat", "0.1.0") => moonwater_vcf_concat::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.vcf-concordance", "1.0.0") => {
            moonwater_vcf_concordance::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.vcf-filter", "1.0.0") => moonwater_vcf_filter::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.vcf-normalize", "1.0.0") => moonwater_vcf_normalize::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bam-bin-counts", "0.1.0") => {
            moonwater_bam_bin_counts::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.bam-longread-qc", "0.1.0") => {
            moonwater_bam_longread_qc::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.bam-time-slice", "0.1.0") => {
            moonwater_bam_time_slice::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.bam-merge", "0.1.0") => moonwater_bam_merge::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.bam-sort", "0.1.0") => moonwater_bam_sort::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.linear-infer", "0.1.0") => moonwater_linear_infer::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.tree-infer", "0.1.0") => moonwater_tree_infer::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.mod-pileup-to-features", "0.1.0") => {
            moonwater_mod_pileup_to_features::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.vcf-phase-stats", "0.1.0") => {
            moonwater_vcf_phase_stats::parse_config(config_json)
                .map(|_| ())
                .map_err(|e| CliError::config(e.to_string()))
        }
        ("moonwater.vcf-query", "0.1.0") => moonwater_vcf_query::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.vcf-stats", "1.0.0") => moonwater_vcf_stats::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        ("moonwater.vcf-to-bcf", "1.0.0") => moonwater_vcf_to_bcf::parse_config(config_json)
            .map(|_| ())
            .map_err(|e| CliError::config(e.to_string())),
        _ => Err(CliError::config(format!(
            "no validator wired for {}@{}",
            tool.id, tool.version
        ))),
    };
    res.map_err(|e| e.with_tool_if_none(tool.id))
}

/// Execute one tool against a buffered reader and writer using exact JSON configuration.
pub fn run_tool<R: BufRead, W: Write>(
    tool: &ToolEntry,
    config_json: &[u8],
    reader: R,
    writer: W,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    run_tool_inner(tool, config_json, reader, writer, limits)
        .map_err(|e| e.with_tool_if_none(tool.id))
}

fn run_tool_inner<R: BufRead, W: Write>(
    tool: &ToolEntry,
    config_json: &[u8],
    reader: R,
    mut writer: W,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    if limits.threads == 0 {
        return Err(CliError::config("threads must be >= 1"));
    }
    match (tool.id, tool.version) {
        ("moonwater.allele-concordance", "1.0.0") => Err(CliError::usage(
            "moonwater.allele-concordance requires multiple named input ports (`sampleA`, `sampleB`); pass `--input-port sampleA=<JSON> --input-port sampleB=<JSON>`",
        )),
        ("moonwater.bam-allele-counts", "1.0.0") => Err(CliError::usage(
            "moonwater.bam-allele-counts requires multiple named input ports (`alignments`, `sites`); pass `--input-port alignments=<BAM> --input-port sites=<VCF>`",
        )),
        ("moonwater.bam-cat", "1.0.0") => {
            let config = moonwater_bam_cat::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let bam_limits = moonwater_bam_cat::Limits::new(limits.max_decompressed_bytes);
            moonwater_bam_cat::concat_readers(std::iter::once(reader), &mut writer, &config, bam_limits)
                .map_err(map_bam_cat_err)
        }
        ("moonwater.bam-chimeric", "1.0.0") => Err(CliError::usage(
            "moonwater.bam-chimeric requires multiple named input ports (`alignments`, `genes`); pass `--input-port alignments=<BAM> --input-port genes=<BED>`",
        )),
        ("moonwater.bam-depth", "1.0.0") => Err(CliError::usage(
            "moonwater.bam-depth requires multiple named input ports (`alignments`, `targets`); pass `--input-port alignments=<BAM> --input-port targets=<BED>`",
        )),
        ("moonwater.bam-filter", "1.0.0") => {
            let config = moonwater_bam_filter::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let bam_limits = moonwater_bam_filter::Limits::new(limits.max_decompressed_bytes)
                .with_threads(limits.threads);
            moonwater_bam_filter::filter(reader, writer, &config, bam_limits)
                .map_err(map_bam_filter_err)
        }
        ("moonwater.bam-index", "1.0.0") => {
            let config = moonwater_bam_index::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let bam_limits = moonwater_bam_index::Limits::new(limits.max_decompressed_bytes);
            moonwater_bam_index::index_reader(reader, writer, &config, bam_limits)
                .map(|_| ())
                .map_err(map_bam_index_err)
        }
        ("moonwater.bam-mod-pileup", "1.0.0") => {
            let config = moonwater_bam_mod_pileup::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let bam_limits =
                moonwater_bam_mod_pileup::Limits::new(limits.max_decompressed_bytes)
                    .with_threads(limits.threads);
            moonwater_bam_mod_pileup::pileup_to_writer(reader, writer, &config, bam_limits)
                .map(|_| ())
                .map_err(map_bam_mod_pileup_err)
        }
        ("moonwater.bam-redact", "1.0.0") => {
            let config = moonwater_bam_redact::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let bam_limits = moonwater_bam_redact::Limits::new(limits.max_decompressed_bytes)
                .with_threads(limits.threads);
            moonwater_bam_redact::redact(reader, writer, &config, bam_limits)
                .map_err(map_bam_redact_err)
        }
        ("moonwater.bam-stats", "1.0.0") => {
            let config = moonwater_bam_stats::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let bam_limits = moonwater_bam_stats::Limits::new(limits.max_decompressed_bytes)
                .with_threads(limits.threads);
            let stats = moonwater_bam_stats::analyze(reader, &config, bam_limits)
                .map_err(map_bam_stats_err)?;
            writer
                .write_all(&stats.to_canonical_json())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.bam-umi-stats", "1.0.0") => {
            let config = moonwater_bam_umi_stats::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let umi_limits = moonwater_bam_umi_stats::Limits::new(
                limits.max_decompressed_bytes,
                moonwater_bam_umi_stats::DEFAULT_MAX_FAMILIES,
            )
            .with_threads(limits.threads);
            let stats = moonwater_bam_umi_stats::analyze(reader, &config, umi_limits)
                .map_err(map_bam_umi_stats_err)?;
            writer
                .write_all(&stats.to_canonical_json())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.bcf-to-vcf", "1.0.0") => {
            let config = moonwater_bcf_to_vcf::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let bcf_limits = moonwater_bcf_to_vcf::Limits::new(limits.max_decompressed_bytes)
                .with_threads(limits.threads);
            moonwater_bcf_to_vcf::convert_reader(reader, writer, &config, bcf_limits)
                .map(|_| ())
                .map_err(map_bcf_to_vcf_err)
        }
        ("moonwater.bed-complement", "1.0.0") => Err(CliError::usage(
            "moonwater.bed-complement requires multiple named input ports (`intervals`, `genome`); pass `--input-port intervals=<BED> --input-port genome=<CHROM_SIZES>`",
        )),
        ("moonwater.bed-intersect", "1.0.0") => Err(CliError::usage(
            "moonwater.bed-intersect requires multiple named input ports (`a`, `b`); pass `--input-port a=<PATH> --input-port b=<PATH>`",
        )),
        ("moonwater.bed-liftover", "1.0.0") => Err(CliError::usage(
            "moonwater.bed-liftover requires multiple named input ports (`chains`, `intervals`); pass `--input-port chains=<CHAIN> --input-port intervals=<BED>`",
        )),
        ("moonwater.bed-map", "1.0.0") => Err(CliError::usage(
            "moonwater.bed-map requires multiple named input ports (`targets`, `values`); pass `--input-port targets=<BED> --input-port values=<BED>`",
        )),
        ("moonwater.bed-merge", "1.0.0") => {
            let config = moonwater_bed_merge::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let merge_limits =
                moonwater_bed_merge::Limits::new(limits.max_line_bytes, limits.max_records);
            moonwater_bed_merge::merge_intervals(reader, writer, &config, &merge_limits)
                .map(|_| ())
                .map_err(map_bed_merge_err)
        }
        ("moonwater.bed-nuc", "1.0.0") => Err(CliError::usage(
            "moonwater.bed-nuc requires multiple named input ports (`intervals`, `reference`); pass `--input-port intervals=<BED> --input-port reference=<FASTA>`",
        )),
        ("moonwater.bed-sample", "1.0.0") => {
            let config = moonwater_bed_sample::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let sample_limits =
                moonwater_bed_sample::Limits::new(limits.max_line_bytes, limits.max_records);
            moonwater_bed_sample::sample_intervals(reader, writer, &config, &sample_limits)
                .map(|_| ())
                .map_err(map_bed_sample_err)
        }
        ("moonwater.bed-slop", "1.0.0") => Err(CliError::usage(
            "moonwater.bed-slop requires multiple named input ports (`intervals`, `genome`); pass `--input-port intervals=<BED> --input-port genome=<CHROM_SIZES>`",
        )),
        ("moonwater.bed-stats", "1.0.0") => {
            let config = moonwater_bed_stats::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let stats_limits =
                moonwater_bed_stats::Limits::new(limits.max_line_bytes, limits.max_records);
            let stats = moonwater_bed_stats::compute_bed_stats(reader, &config, &stats_limits)
                .map_err(map_bed_stats_err)?;
            writer
                .write_all(&stats.to_canonical_json())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.bed-subtract", "0.1.0") => Err(CliError::usage(
            "moonwater.bed-subtract requires multiple named input ports (`b`, `a`); pass `--input-port b=<MASK.bed> --input-port a=<TARGETS.bed>`",
        )),
        ("moonwater.bed-windows", "1.0.0") => {
            let config = moonwater_bed_windows::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let win_limits = moonwater_bed_windows::Limits::new(
                limits.max_line_bytes,
                limits.max_records,
                limits.max_input_bytes,
                limits.max_output_bytes,
            );
            moonwater_bed_windows::generate_windows(reader, writer, &config, &win_limits)
                .map(|_| ())
                .map_err(map_bed_windows_err)
        }
        ("moonwater.bgzf-compress", "1.0.0") => {
            let config = moonwater_bgzf_compress::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let bgzf_limits = moonwater_bgzf_compress::Limits::new(limits.threads);
            moonwater_bgzf_compress::compress_with_limits(reader, &mut writer, &config, &bgzf_limits)
                .map_err(map_bgzf_compress_err)?;
            writer
                .flush()
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.chrom-rename", "1.0.0") => Err(CliError::usage(
            "moonwater.chrom-rename requires multiple named input ports (`input`, `aliases`); pass `--input-port input=<FILE> --input-port aliases=<TSV>`",
        )),
        ("moonwater.fasta-index", "0.1.0") => {
            let config = moonwater_fasta_index::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let fai_limits =
                moonwater_fasta_index::Limits::new(limits.max_line_bytes, limits.max_records);
            moonwater_fasta_index::index_fasta(reader, &mut writer, &config, &fai_limits)
                .map(|_| ())
                .map_err(map_fasta_index_err)?;
            writer
                .flush()
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.fastq-pair-check", "1.0.0") => Err(CliError::usage(
            "moonwater.fastq-pair-check requires multiple named input ports (`r1`, `r2`); pass `--input-port r1=<R1.fq> --input-port r2=<R2.fq>`",
        )),
        ("moonwater.gff-stats", "1.0.0") => {
            let config = moonwater_gff_stats::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let stats_limits =
                moonwater_gff_stats::Limits::new(limits.max_line_bytes, limits.max_records);
            let stats = moonwater_gff_stats::compute_gff_stats(reader, &config, &stats_limits)
                .map_err(map_gff_stats_err)?;
            writer
                .write_all(&stats.to_canonical_json())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.gff-to-bed", "1.0.0") => {
            let config = moonwater_gff_to_bed::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let conv_limits =
                moonwater_gff_to_bed::Limits::new(limits.max_line_bytes, limits.max_records);
            moonwater_gff_to_bed::gff_to_bed(reader, writer, &config, &conv_limits)
                .map(|_| ())
                .map_err(map_gff_to_bed_err)
        }
        ("moonwater.gzip-decompress", "1.0.0") => {
            let config = moonwater_gzip_decompress::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let gz_limits = moonwater_gzip_decompress::Limits::new(limits.max_output_bytes);
            moonwater_gzip_decompress::decompress(reader, &mut writer, &config, &gz_limits)
                .map_err(map_gzip_decompress_err)?;
            writer
                .flush()
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.mlp-infer", "1.0.0") => Err(CliError::usage(
            "moonwater.mlp-infer requires multiple named input ports (`model`, `features`); pass `--input-port model=<SAFETENSORS> --input-port features=<FILE>`",
        )),
        ("moonwater.mod-pileup-merge", "1.0.0") => Err(CliError::usage(
            "moonwater.mod-pileup-merge requires multiple named input ports (`left`, `right`); pass `--input-port left=<PILEUP_A> --input-port right=<PILEUP_B>`",
        )),
        ("moonwater.redact", "1.0.0") => {
            let config = moonwater_redact::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let redact_limits = moonwater_redact::Limits::new(
                limits.max_record_bytes,
                limits.max_line_bytes,
                limits.max_records,
            );
            moonwater_redact::redact(reader, writer, &config, &redact_limits)
                .map(|_| ())
                .map_err(map_redact_err)
        }
        ("moonwater.seq-detect", "1.0.0") => {
            let config = moonwater_seq_detect::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let detect_limits = moonwater_seq_detect::Limits::new(limits.max_leading_empty_lines);
            let det = moonwater_seq_detect::detect_format(reader, &config, &detect_limits)
                .map_err(map_seq_detect_err)?;
            writer
                .write_all(&det.to_canonical_json())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.seq-filter", "1.0.0") => {
            let config = moonwater_seq_filter::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let filter_limits = moonwater_seq_filter::Limits::new(limits.max_record_bytes)
                .with_threads(limits.threads);
            moonwater_seq_filter::filter_sequences(reader, writer, &config, &filter_limits)
                .map(|_| ())
                .map_err(map_seq_filter_err)
        }
        ("moonwater.seq-kmer", "1.0.0") => {
            let config = moonwater_seq_kmer::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let kmer_limits =
                moonwater_seq_kmer::Limits::new(limits.max_record_bytes, limits.max_distinct_kmers)
                    .with_threads(limits.threads);
            let counts = moonwater_seq_kmer::count_kmers(reader, &config, &kmer_limits)
                .map_err(map_seq_kmer_err)?;
            writer
                .write_all(&counts.to_canonical_json())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.seq-qual", "1.0.0") => {
            let config = moonwater_seq_qual::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let qual_limits = moonwater_seq_qual::Limits::new(limits.max_record_bytes)
                .with_threads(limits.threads);
            let summary = moonwater_seq_qual::compute_qual_summary(reader, &config, &qual_limits)
                .map_err(map_seq_qual_err)?;
            writer
                .write_all(&summary.to_canonical_json())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.seq-revcomp", "1.0.0") => {
            let config = moonwater_seq_revcomp::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let revcomp_limits = moonwater_seq_revcomp::Limits::new(limits.max_record_bytes)
                .with_threads(limits.threads);
            moonwater_seq_revcomp::revcomp_sequences(reader, writer, &config, &revcomp_limits)
                .map(|_| ())
                .map_err(map_seq_revcomp_err)
        }
        ("moonwater.seq-stats", "1.0.0") => {
            let config = moonwater_seq_stats::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let stats_limits =
                moonwater_seq_stats::Limits::new(limits.max_record_bytes, limits.max_records)
                    .with_threads(limits.threads);
            let stats = moonwater_seq_stats::compute_stats(reader, &config, &stats_limits)
                .map_err(map_seq_stats_err)?;
            writer
                .write_all(&stats.to_canonical_json())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.seq-trim", "1.0.0") => {
            let config = moonwater_seq_trim::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let trim_limits =
                moonwater_seq_trim::Limits::new(limits.max_record_bytes, limits.max_records)
                    .with_threads(limits.threads);
            moonwater_seq_trim::trim_reads(reader, writer, &config, &trim_limits)
                .map(|_| ())
                .map_err(map_seq_trim_err)
        }
        ("moonwater.vcf-bed-intersect", "1.0.0") => Err(CliError::usage(
            "moonwater.vcf-bed-intersect requires multiple named input ports (`regions`, `variants`); pass `--input-port regions=<BED> --input-port variants=<VCF>`",
        )),
        ("moonwater.tabix-index", "0.1.0") => {
            let config = moonwater_tabix_index::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let tabix_limits = moonwater_tabix_index::Limits::new(limits.max_decompressed_bytes);
            moonwater_tabix_index::index_reader(reader, writer, &config, tabix_limits)
                .map_err(map_tabix_index_err)
        }
        ("moonwater.vcf-concat", "0.1.0") => {
            let config = moonwater_vcf_concat::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let concat_limits =
                moonwater_vcf_concat::Limits::new(limits.max_line_bytes, limits.max_records);
            moonwater_vcf_concat::concat_readers(
                std::iter::once(reader),
                writer,
                &config,
                concat_limits,
            )
            .map_err(map_vcf_concat_err)
        }
        ("moonwater.vcf-concordance", "1.0.0") => Err(CliError::usage(
            "moonwater.vcf-concordance requires multiple named input ports (`truth`, `query`); pass `--input-port truth=<VCF> --input-port query=<VCF>`",
        )),
        ("moonwater.vcf-filter", "1.0.0") => {
            let config = moonwater_vcf_filter::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let filter_limits =
                moonwater_vcf_filter::Limits::new(limits.max_line_bytes, limits.max_records)
                    .with_threads(limits.threads);
            moonwater_vcf_filter::filter_vcf(reader, writer, &config, &filter_limits)
                .map(|_| ())
                .map_err(map_vcf_filter_err)
        }
        ("moonwater.vcf-normalize", "1.0.0") => Err(CliError::usage(
            "moonwater.vcf-normalize requires multiple named input ports (`reference`, `variants`); pass `--input-port reference=<FASTA> --input-port variants=<VCF>`",
        )),
        ("moonwater.bam-bin-counts", "0.1.0") => Err(CliError::usage(
            "moonwater.bam-bin-counts requires multiple named input ports (`windows`, `alignments`); pass `--input-port windows=<BED> --input-port alignments=<BAM>`",
        )),
        ("moonwater.bam-longread-qc", "0.1.0") => Err(CliError::usage(
            "moonwater.bam-longread-qc requires multiple named input ports (`alignments`, `targets`); pass `--input-port alignments=<BAM> --input-port targets=<BED>`",
        )),
        ("moonwater.linear-infer", "0.1.0") => Err(CliError::usage(
            "moonwater.linear-infer requires multiple named input ports (`model`, `features`); pass `--input-port model=<SAFETENSORS> --input-port features=<TSV>`",
        )),
        ("moonwater.tree-infer", "0.1.0") => Err(CliError::usage(
            "moonwater.tree-infer requires multiple named input ports (`model`, `features`); pass `--input-port model=<SAFETENSORS|JSON> --input-port features=<TSV>`",
        )),
        ("moonwater.bam-merge", "0.1.0") => {
            let config = moonwater_bam_merge::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let merge_limits = moonwater_bam_merge::Limits::new(limits.max_decompressed_bytes)
                .with_threads(limits.threads);
            moonwater_bam_merge::merge_readers(vec![reader], &mut writer, &config, merge_limits)
                .map(|_| ())
                .map_err(map_bam_merge_err)
        }
        ("moonwater.bam-sort", "0.1.0") => {
            let config = moonwater_bam_sort::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let sort_limits = moonwater_bam_sort::Limits::new(limits.max_decompressed_bytes)
                .with_threads(limits.threads);
            moonwater_bam_sort::sort(reader, &mut writer, &config, &sort_limits)
                .map(|_| ())
                .map_err(map_bam_sort_err)
        }
        ("moonwater.mod-pileup-to-features", "0.1.0") => Err(CliError::usage(
            "moonwater.mod-pileup-to-features requires multiple named input ports (`manifest`, `pileup`); pass `--input-port manifest=<BED4> --input-port pileup=<BEDMETHYL>`",
        )),
        ("moonwater.bam-time-slice", "0.1.0") => {
            let config = moonwater_bam_time_slice::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let slice_limits =
                moonwater_bam_time_slice::Limits::new(limits.max_decompressed_bytes)
                    .with_threads(limits.threads);
            moonwater_bam_time_slice::slice(reader, writer, &config, slice_limits)
                .map_err(map_bam_time_slice_err)
        }
        ("moonwater.vcf-phase-stats", "0.1.0") => {
            let config = moonwater_vcf_phase_stats::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let phase_limits =
                moonwater_vcf_phase_stats::Limits::new(limits.max_line_bytes, limits.max_records);
            let summary =
                moonwater_vcf_phase_stats::compute_phase_stats(reader, &config, &phase_limits)
                    .map_err(map_vcf_phase_stats_err)?;
            writer
                .write_all(&summary.to_canonical_json_line())
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.vcf-query", "0.1.0") => {
            let config = moonwater_vcf_query::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let query_limits =
                moonwater_vcf_query::Limits::new(limits.max_line_bytes, limits.max_records);
            moonwater_vcf_query::query_vcf(reader, writer, &config, &query_limits)
                .map(|_| ())
                .map_err(map_vcf_query_err)
        }
        ("moonwater.vcf-stats", "1.0.0") => {
            let config = moonwater_vcf_stats::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let stats_limits =
                moonwater_vcf_stats::Limits::new(limits.max_line_bytes, limits.max_records)
                    .with_threads(limits.threads);
            let stats = moonwater_vcf_stats::compute_vcf_stats(reader, &config, &stats_limits)
                .map_err(map_vcf_stats_err)?;
            writer
                .write_all(&stats.to_canonical_json())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.vcf-to-bcf", "1.0.0") => {
            let config = moonwater_vcf_to_bcf::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let bcf_limits =
                moonwater_vcf_to_bcf::Limits::new(limits.max_line_bytes, limits.max_records as u64)
                    .with_threads(limits.threads);
            moonwater_vcf_to_bcf::convert_reader(reader, writer, &config, bcf_limits)
                .map(|_| ())
                .map_err(map_vcf_to_bcf_err)
        }
        _ => Err(CliError::config(format!(
            "no runner wired for {}@{}",
            tool.id, tool.version
        ))),
    }
}

/// Execute a multi-input (or named-port) tool against named buffered readers and a writer.
pub fn run_tool_multi<W: Write>(
    tool: &ToolEntry,
    config_json: &[u8],
    inputs: &mut BTreeMap<String, Box<dyn BufRead + Send>>,
    writer: W,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    run_tool_multi_inner(tool, config_json, inputs, writer, limits)
        .map_err(|e| e.with_tool_if_none(tool.id))
}

fn run_tool_multi_inner<W: Write>(
    tool: &ToolEntry,
    config_json: &[u8],
    inputs: &mut BTreeMap<String, Box<dyn BufRead + Send>>,
    mut writer: W,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    if limits.threads == 0 {
        return Err(CliError::config("threads must be >= 1"));
    }

    let declared = tool_input_ports(tool)?;
    for provided in inputs.keys() {
        if !declared.iter().any(|(name, _)| name == provided) {
            return Err(CliError::usage(format!(
                "unknown input port `{provided}` for {}@{}",
                tool.id, tool.version
            ))
            .with_port(provided));
        }
    }
    for (name, required) in &declared {
        if *required && !inputs.contains_key(name) {
            return Err(CliError::usage(format!(
                "missing required input port `{name}` for {}@{}",
                tool.id, tool.version
            ))
            .with_port(name));
        }
    }

    match (tool.id, tool.version) {
        ("moonwater.allele-concordance", "1.0.0") => {
            let config = moonwater_allele_concordance::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let conc_limits = moonwater_allele_concordance::Limits::new(
                usize::try_from(limits.max_decompressed_bytes).unwrap_or(usize::MAX),
                limits.max_records,
            );
            let sample_a = inputs.remove("sampleA").ok_or_else(|| {
                CliError::usage("missing required input port `sampleA`").with_port("sampleA")
            })?;
            let sample_b = inputs.remove("sampleB").ok_or_else(|| {
                CliError::usage("missing required input port `sampleB`").with_port("sampleB")
            })?;
            let summary = moonwater_allele_concordance::compare_allele_counts(
                sample_a,
                sample_b,
                &config,
                &conc_limits,
            )
            .map_err(map_allele_concordance_err)?;
            writer
                .write_all(summary.to_canonical_json().as_bytes())
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.bam-allele-counts", "1.0.0") => {
            let config = moonwater_bam_allele_counts::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let counts_limits = moonwater_bam_allele_counts::Limits::new(
                limits.max_decompressed_bytes,
                limits.max_line_bytes,
                limits.max_records,
            )
            .with_threads(limits.threads);
            let alignments_reader = inputs.remove("alignments").ok_or_else(|| {
                CliError::usage("missing required input port `alignments`").with_port("alignments")
            })?;
            let sites_reader = inputs.remove("sites").ok_or_else(|| {
                CliError::usage("missing required input port `sites`").with_port("sites")
            })?;
            let summary = moonwater_bam_allele_counts::compute_allele_counts(
                alignments_reader,
                sites_reader,
                &config,
                &counts_limits,
            )
            .map_err(map_bam_allele_counts_err)?;
            writer
                .write_all(&summary.to_canonical_json_line())
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.bam-chimeric", "1.0.0") => {
            let config = moonwater_bam_chimeric::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let chimeric_limits = moonwater_bam_chimeric::Limits::new(
                limits.max_decompressed_bytes,
                limits.max_line_bytes,
                limits.max_records,
                moonwater_bam_chimeric::DEFAULT_MAX_UNIQUE_BREAKPOINTS,
            )
            .with_threads(limits.threads);
            let alignments_reader = inputs.remove("alignments").ok_or_else(|| {
                CliError::usage("missing required input port `alignments`").with_port("alignments")
            })?;
            let genes_reader = inputs.remove("genes").ok_or_else(|| {
                CliError::usage("missing required input port `genes`").with_port("genes")
            })?;
            let report = moonwater_bam_chimeric::extract_chimeric(
                alignments_reader,
                genes_reader,
                &config,
                &chimeric_limits,
            )
            .map_err(map_bam_chimeric_err)?;
            writer
                .write_all(&report.to_canonical_json_line())
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.bam-depth", "1.0.0") => {
            let config = moonwater_bam_depth::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let depth_limits = moonwater_bam_depth::Limits::new(
                limits.max_decompressed_bytes,
                moonwater_bam_depth::DEFAULT_MAX_TOTAL_TARGET_BASES,
                limits.max_line_bytes,
                limits.max_records,
            )
            .with_threads(limits.threads);
            let alignments_reader = inputs.remove("alignments").ok_or_else(|| {
                CliError::usage("missing required input port `alignments`").with_port("alignments")
            })?;
            let targets_reader = inputs.remove("targets").ok_or_else(|| {
                CliError::usage("missing required input port `targets`").with_port("targets")
            })?;
            let summary = moonwater_bam_depth::compute_depth(
                alignments_reader,
                targets_reader,
                &config,
                &depth_limits,
            )
            .map_err(map_bam_depth_err)?;
            writer
                .write_all(&summary.to_canonical_json_line())
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.bam-bin-counts", "0.1.0") => {
            let config = moonwater_bam_bin_counts::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let bin_limits = moonwater_bam_bin_counts::Limits::new(
                limits.max_decompressed_bytes,
                limits.max_line_bytes,
                limits.max_records,
            );
            let alignments_reader = inputs.remove("alignments").ok_or_else(|| {
                CliError::usage("missing required input port `alignments`").with_port("alignments")
            })?;
            let windows_reader = inputs.remove("windows").ok_or_else(|| {
                CliError::usage("missing required input port `windows`").with_port("windows")
            })?;
            let res = moonwater_bam_bin_counts::count_bins(
                alignments_reader,
                windows_reader,
                &config,
                &bin_limits,
            )
            .map_err(map_bam_bin_counts_err)?;
            writer
                .write_all(&res.to_tsv_bytes())
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.bam-longread-qc", "0.1.0") => {
            let config = moonwater_bam_longread_qc::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let qc_limits = moonwater_bam_longread_qc::Limits::new(
                limits.max_decompressed_bytes,
                limits.max_line_bytes,
                limits.max_records,
            )
            .with_threads(limits.threads);
            let alignments_reader = inputs.remove("alignments").ok_or_else(|| {
                CliError::usage("missing required input port `alignments`").with_port("alignments")
            })?;
            let targets_reader = inputs.remove("targets").ok_or_else(|| {
                CliError::usage("missing required input port `targets`").with_port("targets")
            })?;
            let summary = moonwater_bam_longread_qc::compute_qc(
                alignments_reader,
                targets_reader,
                &config,
                &qc_limits,
            )
            .map_err(map_bam_longread_qc_err)?;
            writer
                .write_all(&summary.to_canonical_json_line())
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.linear-infer", "0.1.0") => {
            let config = moonwater_linear_infer::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let max_bytes = usize::try_from(limits.max_decompressed_bytes).unwrap_or(usize::MAX);
            let inf_limits = moonwater_linear_infer::Limits::new(
                4 * 1024 * 1024,
                max_bytes,
                max_bytes,
                limits.max_line_bytes,
                limits.max_records,
            );
            let model_reader = inputs.remove("model").ok_or_else(|| {
                CliError::usage("missing required input port `model`").with_port("model")
            })?;
            let features_reader = inputs.remove("features").ok_or_else(|| {
                CliError::usage("missing required input port `features`").with_port("features")
            })?;
            let report =
                moonwater_linear_infer::infer(model_reader, features_reader, &config, &inf_limits)
                    .map_err(map_linear_infer_err)?;
            writer
                .write_all(&report.to_canonical_json())
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.tree-infer", "0.1.0") => {
            let config = moonwater_tree_infer::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let max_bytes = usize::try_from(limits.max_decompressed_bytes).unwrap_or(usize::MAX);
            let inf_limits = moonwater_tree_infer::Limits {
                max_model_bytes: max_bytes,
                max_input_bytes: max_bytes,
                max_line_bytes: limits.max_line_bytes,
                max_records: limits.max_records,
                ..Default::default()
            };
            let model_reader = inputs.remove("model").ok_or_else(|| {
                CliError::usage("missing required input port `model`").with_port("model")
            })?;
            let features_reader = inputs.remove("features").ok_or_else(|| {
                CliError::usage("missing required input port `features`").with_port("features")
            })?;
            let report =
                moonwater_tree_infer::infer(model_reader, features_reader, &config, &inf_limits)
                    .map_err(map_tree_infer_err)?;
            writer
                .write_all(&report.to_canonical_json())
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.mod-pileup-to-features", "0.1.0") => {
            let config = moonwater_mod_pileup_to_features::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let proj_limits = moonwater_mod_pileup_to_features::Limits::new(
                limits.max_line_bytes,
                limits.max_records,
                limits.max_records.max(100_000_000),
            );
            let manifest_reader = inputs.remove("manifest").ok_or_else(|| {
                CliError::usage("missing required input port `manifest`").with_port("manifest")
            })?;
            let pileup_reader = inputs.remove("pileup").ok_or_else(|| {
                CliError::usage("missing required input port `pileup`").with_port("pileup")
            })?;
            let result = moonwater_mod_pileup_to_features::project(
                manifest_reader,
                pileup_reader,
                &config,
                &proj_limits,
            )
            .map_err(map_mod_pileup_to_features_err)?;
            writer
                .write_all(&result.to_output_bytes(&config))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.bed-complement", "1.0.0") => {
            let config = moonwater_bed_complement::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let comp_limits =
                moonwater_bed_complement::Limits::new(limits.max_line_bytes, limits.max_records);
            let intervals_reader = inputs.remove("intervals").ok_or_else(|| {
                CliError::usage("missing required input port `intervals`").with_port("intervals")
            })?;
            let genome_reader = inputs.remove("genome").ok_or_else(|| {
                CliError::usage("missing required input port `genome`").with_port("genome")
            })?;
            moonwater_bed_complement::complement_intervals(
                intervals_reader,
                genome_reader,
                writer,
                &config,
                &comp_limits,
            )
            .map(|_| ())
            .map_err(map_bed_complement_err)
        }
        ("moonwater.bed-intersect", "1.0.0") => {
            let config = moonwater_bed_intersect::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let intersect_limits =
                moonwater_bed_intersect::Limits::new(limits.max_line_bytes, limits.max_records);
            let reader_a = inputs
                .remove("a")
                .ok_or_else(|| CliError::usage("missing required input port `a`").with_port("a"))?;
            let reader_b = inputs
                .remove("b")
                .ok_or_else(|| CliError::usage("missing required input port `b`").with_port("b"))?;
            moonwater_bed_intersect::intersect_intervals(
                reader_a,
                reader_b,
                writer,
                &config,
                &intersect_limits,
            )
            .map(|_| ())
            .map_err(map_bed_intersect_err)
        }
        ("moonwater.bed-liftover", "1.0.0") => {
            let config = moonwater_bed_liftover::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let lo_limits = moonwater_bed_liftover::Limits::new(
                limits.max_line_bytes,
                limits.max_records,
                moonwater_bed_liftover::Limits::DEFAULT_MAX_CHAINS,
                moonwater_bed_liftover::Limits::DEFAULT_MAX_CHAIN_BLOCKS,
            );
            let chains_reader = inputs.remove("chains").ok_or_else(|| {
                CliError::usage("missing required input port `chains`").with_port("chains")
            })?;
            let intervals_reader = inputs.remove("intervals").ok_or_else(|| {
                CliError::usage("missing required input port `intervals`").with_port("intervals")
            })?;
            moonwater_bed_liftover::liftover_intervals(
                chains_reader,
                intervals_reader,
                &mut writer,
                &config,
                &lo_limits,
            )
            .map_err(map_bed_liftover_err)?;
            writer
                .flush()
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.bed-map", "1.0.0") => {
            let config = moonwater_bed_map::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let map_limits =
                moonwater_bed_map::Limits::new(limits.max_line_bytes, limits.max_records);
            let mut targets_reader = inputs.remove("targets").ok_or_else(|| {
                CliError::usage("missing required input port `targets`").with_port("targets")
            })?;
            let mut values_reader = inputs.remove("values").ok_or_else(|| {
                CliError::usage("missing required input port `values`").with_port("values")
            })?;
            let mut stream = moonwater_bed_map::BedMapStream::new(config, map_limits)
                .map_err(map_bed_map_err)?;
            loop {
                let buf = targets_reader.fill_buf().map_err(|e| {
                    CliError::io(format!("failed to read port `targets`: {e}")).with_port("targets")
                })?;
                let len = buf.len();
                if len == 0 {
                    break;
                }
                stream.push_targets(buf).map_err(map_bed_map_err)?;
                targets_reader.consume(len);
            }
            stream.end_targets().map_err(map_bed_map_err)?;
            drop(targets_reader);

            loop {
                let buf = values_reader.fill_buf().map_err(|e| {
                    CliError::io(format!("failed to read port `values`: {e}")).with_port("values")
                })?;
                let len = buf.len();
                if len == 0 {
                    break;
                }
                stream.push_values(buf).map_err(map_bed_map_err)?;
                values_reader.consume(len);
            }
            stream.end_values().map_err(map_bed_map_err)?;
            drop(values_reader);

            stream.finish(writer).map(|_| ()).map_err(map_bed_map_err)
        }
        ("moonwater.bed-nuc", "1.0.0") => {
            let config = moonwater_bed_nuc::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let nuc_limits = moonwater_bed_nuc::Limits::new(
                limits.max_line_bytes,
                limits.max_record_bytes,
                limits.max_records,
                limits.max_input_bytes,
                limits.max_output_bytes,
            );
            let intervals_reader = inputs.remove("intervals").ok_or_else(|| {
                CliError::usage("missing required input port `intervals`").with_port("intervals")
            })?;
            let reference_reader = inputs.remove("reference").ok_or_else(|| {
                CliError::usage("missing required input port `reference`").with_port("reference")
            })?;
            moonwater_bed_nuc::profile_intervals(
                intervals_reader,
                reference_reader,
                writer,
                &config,
                &nuc_limits,
            )
            .map(|_| ())
            .map_err(map_bed_nuc_err)
        }
        ("moonwater.bed-slop", "1.0.0") => {
            let config = moonwater_bed_slop::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let slop_limits =
                moonwater_bed_slop::Limits::new(limits.max_line_bytes, limits.max_records);
            let intervals_reader = inputs.remove("intervals").ok_or_else(|| {
                CliError::usage("missing required input port `intervals`").with_port("intervals")
            })?;
            let genome_reader = inputs.remove("genome").ok_or_else(|| {
                CliError::usage("missing required input port `genome`").with_port("genome")
            })?;
            moonwater_bed_slop::slop_intervals(
                intervals_reader,
                genome_reader,
                writer,
                &config,
                &slop_limits,
            )
            .map(|_| ())
            .map_err(map_bed_slop_err)
        }
        ("moonwater.bed-subtract", "0.1.0") => {
            let config = moonwater_bed_subtract::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let sub_limits =
                moonwater_bed_subtract::Limits::new(limits.max_line_bytes, limits.max_records);
            let b_reader = inputs
                .remove("b")
                .ok_or_else(|| CliError::usage("missing required input port `b`").with_port("b"))?;
            let a_reader = inputs
                .remove("a")
                .ok_or_else(|| CliError::usage("missing required input port `a`").with_port("a"))?;
            moonwater_bed_subtract::subtract_intervals(
                b_reader,
                a_reader,
                &mut writer,
                &config,
                &sub_limits,
            )
            .map(|_| ())
            .map_err(map_bed_subtract_err)?;
            writer
                .flush()
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.chrom-rename", "1.0.0") => {
            let config = moonwater_chrom_rename::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let rename_limits = moonwater_chrom_rename::Limits::new(
                limits.max_line_bytes,
                limits.max_records,
                limits.max_input_bytes,
                limits.max_output_bytes,
            );
            let input_reader = inputs.remove("input").ok_or_else(|| {
                CliError::usage("missing required input port `input`").with_port("input")
            })?;
            let aliases_reader = inputs.remove("aliases").ok_or_else(|| {
                CliError::usage("missing required input port `aliases`").with_port("aliases")
            })?;
            moonwater_chrom_rename::rename_chroms(
                input_reader,
                aliases_reader,
                writer,
                &config,
                &rename_limits,
            )
            .map(|_| ())
            .map_err(map_chrom_rename_err)
        }
        ("moonwater.fastq-pair-check", "1.0.0") => {
            let config = moonwater_fastq_pair_check::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let pair_limits = moonwater_fastq_pair_check::Limits::new(
                limits.max_record_bytes,
                limits.max_records,
            );
            let r1_reader = inputs.remove("r1").ok_or_else(|| {
                CliError::usage("missing required input port `r1`").with_port("r1")
            })?;
            let r2_reader = inputs.remove("r2").ok_or_else(|| {
                CliError::usage("missing required input port `r2`").with_port("r2")
            })?;
            let report = moonwater_fastq_pair_check::check_fastq_pairs(
                r1_reader,
                r2_reader,
                &config,
                &pair_limits,
            )
            .map_err(map_fastq_pair_check_err)?;
            writer
                .write_all(&report.to_canonical_json())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.mlp-infer", "1.0.0") => {
            let config = moonwater_mlp_infer::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let mlp_limits = moonwater_mlp_infer::Limits::new(
                moonwater_mlp_infer::Limits::DEFAULT_MAX_HEADER_BYTES,
                limits.max_input_bytes,
                limits.max_input_bytes,
                limits.max_line_bytes,
                limits.max_records,
                limits.max_output_bytes,
            );
            let model_reader = inputs.remove("model").ok_or_else(|| {
                CliError::usage("missing required input port `model`").with_port("model")
            })?;
            let features_reader = inputs.remove("features").ok_or_else(|| {
                CliError::usage("missing required input port `features`").with_port("features")
            })?;
            moonwater_mlp_infer::infer_with_threads(
                model_reader,
                features_reader,
                &mut writer,
                &config,
                &mlp_limits,
                limits.threads.max(1),
            )
            .map_err(map_mlp_infer_err)?;
            writer
                .flush()
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.mod-pileup-merge", "1.0.0") => {
            let config = moonwater_mod_pileup_merge::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let merge_limits = moonwater_mod_pileup_merge::Limits::new(
                limits.max_line_bytes,
                limits.max_records as u64,
                limits.max_records,
            );
            let left_reader = inputs.remove("left").ok_or_else(|| {
                CliError::usage("missing required input port `left`").with_port("left")
            })?;
            let right_reader = inputs.remove("right").ok_or_else(|| {
                CliError::usage("missing required input port `right`").with_port("right")
            })?;
            moonwater_mod_pileup_merge::merge_pileups(
                left_reader,
                right_reader,
                &mut writer,
                &config,
                &merge_limits,
            )
            .map_err(map_mod_pileup_merge_err)?;
            writer
                .flush()
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.vcf-bed-intersect", "1.0.0") => {
            let config = moonwater_vcf_bed_intersect::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let intersect_limits =
                moonwater_vcf_bed_intersect::Limits::new(limits.max_line_bytes, limits.max_records);
            let regions_reader = inputs.remove("regions").ok_or_else(|| {
                CliError::usage("missing required input port `regions`").with_port("regions")
            })?;
            let variants_reader = inputs.remove("variants").ok_or_else(|| {
                CliError::usage("missing required input port `variants`").with_port("variants")
            })?;
            moonwater_vcf_bed_intersect::intersect_vcf_bed(
                variants_reader,
                regions_reader,
                writer,
                &config,
                &intersect_limits,
            )
            .map(|_| ())
            .map_err(map_vcf_bed_intersect_err)
        }
        ("moonwater.vcf-concordance", "1.0.0") => {
            let config = moonwater_vcf_concordance::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let concordance_limits =
                moonwater_vcf_concordance::Limits::new(limits.max_line_bytes, limits.max_records);
            let truth_reader = inputs.remove("truth").ok_or_else(|| {
                CliError::usage("missing required input port `truth`").with_port("truth")
            })?;
            let query_reader = inputs.remove("query").ok_or_else(|| {
                CliError::usage("missing required input port `query`").with_port("query")
            })?;
            let report = moonwater_vcf_concordance::compare_vcf(
                truth_reader,
                query_reader,
                &config,
                &concordance_limits,
            )
            .map_err(map_vcf_concordance_err)?;
            writer
                .write_all(&report.to_canonical_json_line())
                .and_then(|()| writer.flush())
                .map_err(|e| CliError::io(format!("failed to write output: {e}")))
        }
        ("moonwater.vcf-normalize", "1.0.0") => {
            let config = moonwater_vcf_normalize::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let norm_limits = moonwater_vcf_normalize::Limits::new(
                limits.max_line_bytes,
                limits.max_record_bytes,
                moonwater_vcf_normalize::Limits::DEFAULT_MAX_REFERENCE_BYTES,
                limits.max_records,
            );
            let reference_reader = inputs.remove("reference").ok_or_else(|| {
                CliError::usage("missing required input port `reference`").with_port("reference")
            })?;
            let variants_reader = inputs.remove("variants").ok_or_else(|| {
                CliError::usage("missing required input port `variants`").with_port("variants")
            })?;
            moonwater_vcf_normalize::normalize_vcf(
                variants_reader,
                reference_reader,
                writer,
                &config,
                &norm_limits,
            )
            .map(|_| ())
            .map_err(map_vcf_normalize_err)
        }
        _ => {
            if declared.len() == 1 {
                let port_name = &declared[0].0;
                if let Some(reader) = inputs.remove(port_name) {
                    return run_tool(tool, config_json, reader, writer, limits);
                }
            }
            Err(CliError::config(format!(
                "no multi-input runner wired for {}@{}",
                tool.id, tool.version
            )))
        }
    }
}

fn map_fastq_pair_check_err(err: moonwater_fastq_pair_check::Error) -> CliError {
    match err {
        moonwater_fastq_pair_check::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_fastq_pair_check::Error::Overflow => CliError::limit("overflow", err.to_string()),
        moonwater_fastq_pair_check::Error::TooManyRecords { port, .. } => {
            CliError::limit("too_many_records", err.to_string()).with_port(port.to_string())
        }
        // PHI-safe diagnostic (ADR-0010): omit raw read ID strings from stderr.
        moonwater_fastq_pair_check::Error::PairMismatch(mismatch) => CliError::input(
            "pair_mismatch",
            format!(
                "pair mismatch ({}) at record {}",
                mismatch.kind, mismatch.record
            ),
            None,
            Some(mismatch.record),
        ),
        moonwater_fastq_pair_check::Error::InvalidReadId { port, record, .. } => {
            CliError::input("invalid_read_id", err.to_string(), None, Some(record))
                .with_port(port.to_string())
        }
        moonwater_fastq_pair_check::Error::SeqIo { port, source } => {
            let mut mapped = map_seqio_err(source);
            mapped.message = format!("port `{port}`: {}", mapped.message);
            mapped.with_port(port.to_string())
        }
    }
}

fn map_vcf_bed_intersect_err(err: moonwater_vcf_bed_intersect::Error) -> CliError {
    match err {
        moonwater_vcf_bed_intersect::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_vcf_bed_intersect::Error::Overflow => {
            CliError::limit("overflow", err.to_string())
        }
        moonwater_vcf_bed_intersect::Error::ChromNamingMismatch { .. } => {
            CliError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        moonwater_vcf_bed_intersect::Error::Io(io_err) => CliError::io(io_err.to_string()),
        moonwater_vcf_bed_intersect::Error::BedIo(bed_err) => {
            let mut mapped = map_bedio_err(bed_err);
            mapped.message = format!("port `regions`: {}", mapped.message);
            mapped.with_port("regions")
        }
        moonwater_vcf_bed_intersect::Error::VcfIo(vcf_err) => {
            let mut mapped = map_vcfio_err(vcf_err);
            mapped.message = format!("port `variants`: {}", mapped.message);
            mapped.with_port("variants")
        }
    }
}

fn map_vcf_concordance_err(err: moonwater_vcf_concordance::Error) -> CliError {
    match err {
        moonwater_vcf_concordance::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_vcf_concordance::Error::Overflow => CliError::limit("overflow", err.to_string()),
        moonwater_vcf_concordance::Error::ChromNamingMismatch { .. } => {
            CliError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        moonwater_vcf_concordance::Error::MissingSample { port, .. } => {
            CliError::input("missing_sample", err.to_string(), None, None)
                .with_port(port.to_string())
        }
        moonwater_vcf_concordance::Error::UnsortedInput {
            port, line, record, ..
        } => CliError::input("unsorted_input", err.to_string(), Some(line), Some(record))
            .with_port(port.to_string()),
        moonwater_vcf_concordance::Error::VcfIo { port, source } => {
            let mut mapped = map_vcfio_err(source);
            mapped.message = format!("port `{port}`: {}", mapped.message);
            mapped.with_port(port.to_string())
        }
    }
}

fn map_vcf_normalize_err(err: moonwater_vcf_normalize::Error) -> CliError {
    match err {
        moonwater_vcf_normalize::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_vcf_normalize::Error::Overflow => {
            CliError::limit("overflow", err.to_string()).with_port("variants")
        }
        moonwater_vcf_normalize::Error::TooManyReferenceContigs { .. } => {
            CliError::limit("too_many_records", err.to_string()).with_port("reference")
        }
        moonwater_vcf_normalize::Error::ReferenceTooLarge { .. } => {
            CliError::limit("reference_too_large", err.to_string()).with_port("reference")
        }
        moonwater_vcf_normalize::Error::EmptyReference => {
            CliError::input("empty_reference", err.to_string(), None, None).with_port("reference")
        }
        moonwater_vcf_normalize::Error::InvalidRefChrom { record } => {
            CliError::input("invalid_chrom", err.to_string(), None, Some(record))
                .with_port("reference")
        }
        moonwater_vcf_normalize::Error::DuplicateChrom { record, .. } => {
            CliError::input("duplicate_chrom", err.to_string(), None, Some(record))
                .with_port("reference")
        }
        moonwater_vcf_normalize::Error::ChromNamingMismatch { .. } => {
            CliError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        moonwater_vcf_normalize::Error::UnknownChrom { line, record, .. } => {
            CliError::input("unknown_chrom", err.to_string(), Some(line), Some(record))
                .with_port("variants")
        }
        moonwater_vcf_normalize::Error::CoordinateOutOfBounds { line, record, .. } => {
            CliError::input(
                "coordinate_out_of_bounds",
                err.to_string(),
                Some(line),
                Some(record),
            )
            .with_port("variants")
        }
        moonwater_vcf_normalize::Error::RefMismatch { line, record, .. } => {
            CliError::input("ref_mismatch", err.to_string(), Some(line), Some(record))
                .with_port("variants")
        }
        moonwater_vcf_normalize::Error::Io(io_err) => CliError::io(io_err.to_string()),
        moonwater_vcf_normalize::Error::Fai(fai_err) => {
            if fai_err.is_io() {
                CliError::io(fai_err.to_string()).with_port("reference")
            } else if fai_err.is_limit() {
                CliError::limit("limit_exceeded", fai_err.to_string()).with_port("reference")
            } else {
                CliError::input("invalid_fai", fai_err.to_string(), None, None)
                    .with_port("reference")
            }
        }
        moonwater_vcf_normalize::Error::SeqIo(seq_err) => {
            let mut mapped = map_seqio_err(seq_err);
            mapped.message = format!("port `reference`: {}", mapped.message);
            mapped.with_port("reference")
        }
        moonwater_vcf_normalize::Error::VcfIo(vcf_err) => {
            let mut mapped = map_vcfio_err(vcf_err);
            mapped.message = format!("port `variants`: {}", mapped.message);
            mapped.with_port("variants")
        }
    }
}

/// Execute `moonwater.vcf-normalize@1.0.0` using a SAMtools `.fai` index for
/// `O(window)`-RAM GRCh38-safe reference access (ADR-0017 Pillar 5).
pub fn run_vcf_normalize_indexed<
    RV: std::io::BufRead,
    RF: std::io::Read + std::io::Seek,
    FI: std::io::BufRead,
    W: Write,
>(
    config_json: &[u8],
    variants_reader: RV,
    reference_fasta: RF,
    fai_reader: FI,
    writer: W,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    let cfg = moonwater_vcf_normalize::parse_config(config_json)
        .map_err(|e| map_vcf_normalize_err(e).with_tool_if_none("moonwater.vcf-normalize"))?;
    let tool_limits = moonwater_vcf_normalize::Limits::new(
        limits.max_line_bytes,
        limits.max_record_bytes,
        moonwater_vcf_normalize::Limits::DEFAULT_MAX_REFERENCE_BYTES,
        limits.max_records,
    );
    moonwater_vcf_normalize::normalize_vcf_indexed(
        variants_reader,
        reference_fasta,
        fai_reader,
        writer,
        &cfg,
        &tool_limits,
    )
    .map(|_| ())
    .map_err(|e| map_vcf_normalize_err(e).with_tool_if_none("moonwater.vcf-normalize"))
}

/// Execute `moonwater.bed-nuc@1.0.0` using a SAMtools `.fai` index for
/// `O(1)`-RAM GRCh38-safe reference access (ADR-0017 Pillar 5).
pub fn run_bed_nuc_indexed<
    RI: std::io::BufRead,
    RF: std::io::Read + std::io::Seek,
    FI: std::io::BufRead,
    W: Write,
>(
    config_json: &[u8],
    intervals_reader: RI,
    reference_fasta: RF,
    fai_reader: FI,
    writer: W,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    let cfg = moonwater_bed_nuc::parse_config(config_json)
        .map_err(|e| map_bed_nuc_err(e).with_tool_if_none("moonwater.bed-nuc"))?;
    let tool_limits = moonwater_bed_nuc::Limits::new(
        limits.max_line_bytes,
        limits.max_record_bytes,
        limits.max_records,
        limits.max_input_bytes,
        limits.max_output_bytes,
    );
    moonwater_bed_nuc::profile_intervals_indexed(
        intervals_reader,
        reference_fasta,
        fai_reader,
        writer,
        &cfg,
        &tool_limits,
    )
    .map(|_| ())
    .map_err(|e| map_bed_nuc_err(e).with_tool_if_none("moonwater.bed-nuc"))
}

fn map_vcf_filter_err(err: moonwater_vcf_filter::Error) -> CliError {
    match err {
        moonwater_vcf_filter::Error::InvalidConfig(msg) => CliError::config(msg),
        // PHI-safe diagnostic (ADR-0010): never echo unvalidated raw QUAL tokens.
        moonwater_vcf_filter::Error::InvalidQual { line, record, .. } => CliError::input(
            "invalid_qual",
            format!(
                "invalid VCF QUAL value; expected `.` or a non-negative finite decimal number (line {line}) (record {record})"
            ),
            Some(line),
            Some(record),
        ),
        moonwater_vcf_filter::Error::MissingSample { .. } => {
            CliError::input("missing_sample", err.to_string(), None, None)
        }
        moonwater_vcf_filter::Error::InvalidFormatValue { line, record, .. } => CliError::input(
            "invalid_format_value",
            err.to_string(),
            Some(line),
            Some(record),
        ),
        moonwater_vcf_filter::Error::Io(io_err) => CliError::io(io_err.to_string()),
        moonwater_vcf_filter::Error::VcfIo(vcf_err) => map_vcfio_err(vcf_err),
    }
}

fn map_vcf_stats_err(err: moonwater_vcf_stats::Error) -> CliError {
    match err {
        moonwater_vcf_stats::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_vcf_stats::Error::Overflow => CliError::limit("overflow", err.to_string()),
        moonwater_vcf_stats::Error::VcfIo(vcf_err) => map_vcfio_err(vcf_err),
    }
}

fn map_vcfio_err(err: moonwater_vcfio::Error) -> CliError {
    use moonwater_vcfio::ErrorKind;
    match err.kind() {
        ErrorKind::LineTooLong { .. } => CliError::limit("line_too_long", err.to_string()),
        ErrorKind::TooManyRecords { .. } => CliError::limit("too_many_records", err.to_string()),
        ErrorKind::HeaderTooLarge { .. } => CliError::limit("header_too_large", err.to_string()),
        ErrorKind::Io => CliError::io(err.to_string()),
        kind => CliError::input(
            vcfio_kind_name(kind),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    }
}

fn vcfio_kind_name(kind: moonwater_vcfio::ErrorKind) -> &'static str {
    use moonwater_vcfio::ErrorKind;
    match kind {
        ErrorKind::CompressedInput => "compressed_input",
        ErrorKind::EmptyInput => "empty_input",
        ErrorKind::MissingFileFormat => "missing_fileformat",
        ErrorKind::MissingHeader => "missing_header",
        ErrorKind::InvalidHeader => "invalid_header",
        ErrorKind::EmptyLine => "empty_line",
        ErrorKind::TooFewFields { .. } => "too_few_fields",
        ErrorKind::ColumnCountMismatch { .. } => "column_count_mismatch",
        ErrorKind::InvalidChrom => "invalid_chrom",
        ErrorKind::InvalidPos => "invalid_pos",
        ErrorKind::InvalidId => "invalid_id",
        ErrorKind::InvalidRef => "invalid_ref",
        ErrorKind::InvalidAlt => "invalid_alt",
        ErrorKind::InvalidQual => "invalid_qual",
        ErrorKind::InvalidFilter => "invalid_filter",
        ErrorKind::InvalidField => "invalid_field",
        ErrorKind::LineTooLong { .. } => "line_too_long",
        ErrorKind::TooManyRecords { .. } => "too_many_records",
        ErrorKind::HeaderTooLarge { .. } => "header_too_large",
        ErrorKind::AfterError => "after_error",
        ErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

fn map_gff_stats_err(err: moonwater_gff_stats::Error) -> CliError {
    match err {
        moonwater_gff_stats::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_gff_stats::Error::Overflow => CliError::limit("overflow", err.to_string()),
        moonwater_gff_stats::Error::GffIo(gff_err) => map_gffio_err(gff_err),
    }
}

fn map_gff_to_bed_err(err: moonwater_gff_to_bed::Error) -> CliError {
    match err {
        moonwater_gff_to_bed::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_gff_to_bed::Error::Io(io_err) => CliError::io(io_err.to_string()),
        moonwater_gff_to_bed::Error::GffIo(gff_err) => map_gffio_err(gff_err),
    }
}

fn map_gffio_err(err: moonwater_gffio::Error) -> CliError {
    use moonwater_gffio::ErrorKind;
    match err.kind() {
        ErrorKind::LineTooLong { .. } => CliError::limit("line_too_long", err.to_string()),
        ErrorKind::TooManyRecords { .. } => CliError::limit("too_many_records", err.to_string()),
        ErrorKind::Io => CliError::io(err.to_string()),
        kind => CliError::input(
            gffio_kind_name(kind),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    }
}

fn gffio_kind_name(kind: moonwater_gffio::ErrorKind) -> &'static str {
    use moonwater_gffio::ErrorKind;
    match kind {
        ErrorKind::CompressedInput => "compressed_input",
        ErrorKind::TooFewFields { .. } => "too_few_fields",
        ErrorKind::TooManyFields { .. } => "too_many_fields",
        ErrorKind::InvalidSeqid => "invalid_seqid",
        ErrorKind::InvalidSource => "invalid_source",
        ErrorKind::InvalidFeatureType => "invalid_feature_type",
        ErrorKind::InvalidStart => "invalid_start",
        ErrorKind::InvalidEnd => "invalid_end",
        ErrorKind::InvalidInterval { .. } => "invalid_interval",
        ErrorKind::InvalidScore => "invalid_score",
        ErrorKind::InvalidStrand => "invalid_strand",
        ErrorKind::InvalidPhase => "invalid_phase",
        ErrorKind::InvalidAttributes => "invalid_attributes",
        ErrorKind::LineTooLong { .. } => "line_too_long",
        ErrorKind::TooManyRecords { .. } => "too_many_records",
        ErrorKind::AfterError => "after_error",
        ErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

fn map_bgzf_compress_err(err: moonwater_bgzf_compress::Error) -> CliError {
    match err {
        moonwater_bgzf_compress::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_bgzf_compress::Error::Io(e) => CliError::io(e.to_string()),
    }
}

fn map_bam_allele_counts_err(err: moonwater_bam_allele_counts::Error) -> CliError {
    let mut cli_err = match &err {
        moonwater_bam_allele_counts::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        moonwater_bam_allele_counts::Error::Io(e) => CliError::io(e.to_string()),
        moonwater_bam_allele_counts::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => {
            CliError::io(err.to_string())
        }
        moonwater_bam_allele_counts::Error::VcfIo(vcf_err)
            if vcf_err.kind() == moonwater_vcfio::ErrorKind::Io =>
        {
            CliError::io(err.to_string())
        }
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ => CliError::input(
            err.kind_name(),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    };
    if let Some(port) = err.port() {
        cli_err = cli_err.with_port_if_none(port);
    }
    cli_err
}

fn map_bam_chimeric_err(err: moonwater_bam_chimeric::Error) -> CliError {
    match &err {
        moonwater_bam_chimeric::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        moonwater_bam_chimeric::Error::Io(e) => CliError::io(e.to_string()),
        moonwater_bam_chimeric::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => {
            CliError::io(err.to_string())
        }
        moonwater_bam_chimeric::Error::BedIo(bed_err)
            if bed_err.kind() == moonwater_bedio::ErrorKind::Io =>
        {
            CliError::io(err.to_string())
        }
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ => CliError::input(
            err.kind_name(),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    }
}

fn map_bam_depth_err(err: moonwater_bam_depth::Error) -> CliError {
    let mut cli_err = match &err {
        moonwater_bam_depth::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        moonwater_bam_depth::Error::Io(e) => CliError::io(e.to_string()),
        moonwater_bam_depth::Error::BamIo(moonwater_bam_depth_io_err)
            if moonwater_bam_depth_io_err.exit_code() == 1 =>
        {
            CliError::io(err.to_string())
        }
        moonwater_bam_depth::Error::BedIo(bed_err)
            if bed_err.kind() == moonwater_bedio::ErrorKind::Io =>
        {
            CliError::io(err.to_string())
        }
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ => CliError::input(
            err.kind_name(),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    };
    if let Some(port) = err.port() {
        cli_err = cli_err.with_port_if_none(port);
    }
    cli_err
}

/// Execute a variadic-input built-in tool (ADR-0026) over an ordered sequence of
/// readers on its declared variadic port.
pub fn run_tool_variadic<R, I, W>(
    tool: &ToolEntry,
    config_json: &[u8],
    port: &str,
    readers: I,
    writer: &mut W,
    limits: &ExecLimits,
) -> Result<(), CliError>
where
    R: std::io::Read,
    I: IntoIterator<Item = R>,
    W: Write,
{
    if limits.threads == 0 {
        return Err(CliError::config("threads must be >= 1").with_tool(tool.id));
    }
    let res = match (tool.id, tool.version) {
        ("moonwater.bam-cat", "1.0.0") => {
            if port != "alignments" {
                return Err(CliError::usage(format!(
                    "unknown variadic input port `{port}` for {}@{}",
                    tool.id, tool.version
                ))
                .with_tool(tool.id)
                .with_port(port));
            }
            let config = moonwater_bam_cat::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let bam_limits = moonwater_bam_cat::Limits::new(limits.max_decompressed_bytes);
            moonwater_bam_cat::concat_readers(readers, writer, &config, bam_limits)
                .map_err(map_bam_cat_err)
        }
        ("moonwater.bam-merge", "0.1.0") => {
            if port != "alignments" {
                return Err(CliError::usage(format!(
                    "unknown variadic input port `{port}` for {}@{}",
                    tool.id, tool.version
                ))
                .with_tool(tool.id)
                .with_port(port));
            }
            let config = moonwater_bam_merge::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let merge_limits = moonwater_bam_merge::Limits::new(limits.max_decompressed_bytes)
                .with_threads(limits.threads);
            let collected: Vec<R> = readers.into_iter().collect();
            moonwater_bam_merge::merge_readers(collected, writer, &config, merge_limits)
                .map(|_| ())
                .map_err(map_bam_merge_err)
        }
        ("moonwater.vcf-concat", "0.1.0") => {
            if port != "variants" {
                return Err(CliError::usage(format!(
                    "unknown variadic input port `{port}` for {}@{}",
                    tool.id, tool.version
                ))
                .with_tool(tool.id)
                .with_port(port));
            }
            let config = moonwater_vcf_concat::parse_config(config_json)
                .map_err(|e| CliError::config(e.to_string()))?;
            let concat_limits =
                moonwater_vcf_concat::Limits::new(limits.max_line_bytes, limits.max_records);
            moonwater_vcf_concat::concat_readers(readers, writer, &config, concat_limits)
                .map_err(map_vcf_concat_err)
        }
        _ => Err(CliError::usage(format!(
            "{}@{} does not support variadic streaming execution",
            tool.id, tool.version
        ))),
    };
    res.map_err(|e| e.with_tool_if_none(tool.id))
}

fn map_tabix_index_err(err: moonwater_tabix_index::Error) -> CliError {
    match &err {
        moonwater_tabix_index::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(
            err.kind_name(),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    }
}

fn map_vcf_concat_err(err: moonwater_vcf_concat::Error) -> CliError {
    match &err {
        moonwater_vcf_concat::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        moonwater_vcf_concat::Error::TooFewInputItems
        | moonwater_vcf_concat::Error::UnterminatedStreamItem => {
            CliError::config_kind(err.kind_name(), err.to_string())
        }
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(err.kind_name(), err.to_string(), err.line(), err.record()),
    }
}

fn map_vcf_query_err(err: moonwater_vcf_query::Error) -> CliError {
    if err.is_config() {
        CliError::config(err.to_string())
    } else if err.is_limit() {
        CliError::limit(err.kind_name(), err.to_string())
    } else if err.exit_code() == 1 {
        CliError::io(err.to_string())
    } else {
        CliError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    }
}

fn map_bam_time_slice_err(err: moonwater_bam_time_slice::Error) -> CliError {
    match &err {
        moonwater_bam_time_slice::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    }
}

fn map_bam_bin_counts_err(err: moonwater_bam_bin_counts::Error) -> CliError {
    match &err {
        moonwater_bam_bin_counts::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        moonwater_bam_bin_counts::Error::Io(io_e) => CliError::io(io_e.to_string()),
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ => CliError::input(
            err.kind_name(),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    }
}

fn map_linear_infer_err(err: moonwater_linear_infer::Error) -> CliError {
    if err.is_config() {
        CliError::config(err.to_string())
    } else if err.is_limit() {
        CliError::limit(err.kind_name(), err.to_string())
    } else {
        CliError::input(err.kind_name(), err.to_string(), err.line(), None)
    }
}

fn map_tree_infer_err(err: moonwater_tree_infer::Error) -> CliError {
    if err.is_config() {
        CliError::config(err.to_string())
    } else if err.is_limit() {
        CliError::limit(err.kind_name(), err.to_string())
    } else {
        CliError::input(err.kind_name(), err.to_string(), err.line(), None)
    }
}

fn map_bam_merge_err(err: moonwater_bam_merge::Error) -> CliError {
    match &err {
        moonwater_bam_merge::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        moonwater_bam_merge::Error::TooFewInputItems
        | moonwater_bam_merge::Error::UnterminatedStreamItem => {
            CliError::config_kind(err.kind_name(), err.to_string())
        }
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    }
}

fn map_bam_sort_err(err: moonwater_bam_sort::Error) -> CliError {
    match &err {
        moonwater_bam_sort::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    }
}

fn map_mod_pileup_to_features_err(err: moonwater_mod_pileup_to_features::Error) -> CliError {
    if err.is_config() {
        CliError::config(err.to_string())
    } else if err.is_limit() {
        CliError::limit(err.kind_name(), err.to_string())
    } else {
        CliError::input(err.kind_name(), err.to_string(), err.line(), None)
    }
}

fn map_bam_longread_qc_err(err: moonwater_bam_longread_qc::Error) -> CliError {
    match &err {
        moonwater_bam_longread_qc::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        moonwater_bam_longread_qc::Error::Io(io_e) => CliError::io(io_e.to_string()),
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(
            err.kind_name(),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    }
}

fn map_vcf_phase_stats_err(err: moonwater_vcf_phase_stats::Error) -> CliError {
    if err.is_config() {
        CliError::config_kind(err.kind_name(), err.to_string())
    } else if err.is_limit() {
        CliError::limit(err.kind_name(), err.to_string())
    } else if err.exit_code() == 1 {
        CliError::io(err.to_string())
    } else {
        CliError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    }
}

fn map_bam_cat_err(err: moonwater_bam_cat::Error) -> CliError {
    match &err {
        moonwater_bam_cat::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        moonwater_bam_cat::Error::TooFewInputItems
        | moonwater_bam_cat::Error::UnterminatedStreamItem => {
            CliError::config_kind(err.kind_name(), err.to_string())
        }
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(err.kind_name(), err.to_string(), None, None),
    }
}

fn map_bam_filter_err(err: moonwater_bam_filter::Error) -> CliError {
    match &err {
        moonwater_bam_filter::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    }
}

fn map_bam_index_err(err: moonwater_bam_index::Error) -> CliError {
    match &err {
        moonwater_bam_index::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    }
}

fn map_bam_redact_err(err: moonwater_bam_redact::Error) -> CliError {
    match &err {
        moonwater_bam_redact::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    }
}

fn map_bcf_to_vcf_err(err: moonwater_bcf_to_vcf::Error) -> CliError {
    match &err {
        moonwater_bcf_to_vcf::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    }
}

fn map_vcf_to_bcf_err(err: moonwater_vcf_to_bcf::Error) -> CliError {
    match &err {
        moonwater_vcf_to_bcf::Error::InvalidConfig(msg) => CliError::config(msg.clone()),
        _ if err.is_limit() => CliError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => CliError::io(err.to_string()),
        _ => CliError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    }
}

fn map_bam_mod_pileup_err(err: moonwater_bam_mod_pileup::Error) -> CliError {
    match err {
        moonwater_bam_mod_pileup::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_bam_mod_pileup::Error::DecompressedTooLarge { .. }
        | moonwater_bam_mod_pileup::Error::TooManyReferences { .. }
        | moonwater_bam_mod_pileup::Error::RefNameTooLong { .. }
        | moonwater_bam_mod_pileup::Error::Overflow => {
            CliError::limit(err.kind_name(), err.to_string())
        }
        moonwater_bam_mod_pileup::Error::Io(e) => CliError::io(e.to_string()),
        other => CliError::input(
            other.kind_name(),
            other.to_string(),
            None,
            other.record_index(),
        ),
    }
}

fn map_bam_stats_err(err: moonwater_bam_stats::Error) -> CliError {
    match err {
        moonwater_bam_stats::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_bam_stats::Error::DecompressedTooLarge { .. }
        | moonwater_bam_stats::Error::TooManyReferences { .. }
        | moonwater_bam_stats::Error::RefNameTooLong { .. }
        | moonwater_bam_stats::Error::Overflow => CliError::limit(err.kind_name(), err.to_string()),
        moonwater_bam_stats::Error::Io(e) => CliError::io(e.to_string()),
        other => CliError::input(
            other.kind_name(),
            other.to_string(),
            None,
            other.record_index(),
        ),
    }
}

fn map_bam_umi_stats_err(err: moonwater_bam_umi_stats::Error) -> CliError {
    match err {
        moonwater_bam_umi_stats::Error::InvalidConfig(msg) => CliError::config(msg),
        e if e.is_limit() => CliError::limit(e.kind_name(), e.to_string()),
        other => CliError::input(
            other.kind_name(),
            other.to_string(),
            None,
            other.record_index(),
        ),
    }
}

fn map_gzip_decompress_err(err: moonwater_gzip_decompress::Error) -> CliError {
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

fn map_chrom_rename_err(err: moonwater_chrom_rename::Error) -> CliError {
    let mut cli_err = if err.is_io() {
        CliError::io(err.to_string())
    } else if err.is_config() {
        CliError::config(err.to_string())
    } else if err.is_limit() {
        let mut e = CliError::limit(err.kind_name(), err.to_string());
        e.line = err.line();
        e.record = err.record();
        e
    } else {
        CliError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    };
    if let Some(port) = err.port() {
        cli_err = cli_err.with_port(port);
    }
    cli_err
}

fn map_mlp_infer_err(err: moonwater_mlp_infer::Error) -> CliError {
    if matches!(err, moonwater_mlp_infer::Error::Io(_)) {
        CliError::io(err.to_string())
    } else if err.is_config() {
        CliError::config(err.to_string())
    } else if err.is_limit() {
        let mut e = CliError::limit(err.kind_name(), err.to_string());
        e.line = err.line();
        e.record = err.record();
        e
    } else {
        CliError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    }
}

fn map_allele_concordance_err(err: moonwater_allele_concordance::Error) -> CliError {
    let mut cli_err = if matches!(err, moonwater_allele_concordance::Error::Io(_)) {
        CliError::io(err.to_string())
    } else if err.is_config() {
        CliError::config(err.to_string())
    } else if err.is_limit() {
        CliError::limit(err.kind_name(), err.to_string())
    } else {
        CliError::input(err.kind_name(), err.to_string(), None, None)
    };
    if let Some(port) = err.port() {
        cli_err = cli_err.with_port(port);
    }
    cli_err
}

fn map_mod_pileup_merge_err(err: moonwater_mod_pileup_merge::Error) -> CliError {
    let mut cli_err = if matches!(err, moonwater_mod_pileup_merge::Error::Io(_)) {
        CliError::io(err.to_string())
    } else if err.is_config() {
        CliError::config(err.to_string())
    } else if err.is_limit() {
        let mut e = CliError::limit(err.kind_name(), err.to_string());
        e.line = err.line();
        e.record = err.record();
        e
    } else {
        CliError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    };
    if let Some(port) = err.port() {
        cli_err = cli_err.with_port(port);
    }
    cli_err
}

fn map_redact_err(err: moonwater_redact::Error) -> CliError {
    match err {
        moonwater_redact::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_redact::Error::TooManyRecords { .. } => {
            CliError::limit("too_many_records", err.to_string())
        }
        moonwater_redact::Error::CoordinateOverflow { line, record } => {
            let mut cli_err = CliError::limit("coordinate_overflow", err.to_string());
            cli_err.line = line;
            cli_err.record = record;
            cli_err
        }
        moonwater_redact::Error::Io(e) => CliError::io(e.to_string()),
        moonwater_redact::Error::SeqIo(seq_err) => map_seqio_err(seq_err),
        moonwater_redact::Error::BedIo(bed_err) => map_bedio_err(bed_err),
        moonwater_redact::Error::VcfIo(vcf_err) => map_vcfio_err(vcf_err),
    }
}

fn map_bed_complement_err(err: moonwater_bed_complement::Error) -> CliError {
    match err {
        moonwater_bed_complement::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_bed_complement::Error::Overflow => CliError::limit("overflow", err.to_string()),
        moonwater_bed_complement::Error::ChromNamingMismatch { .. } => {
            CliError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        moonwater_bed_complement::Error::UnknownChrom { line, record, .. } => {
            CliError::input("unknown_chrom", err.to_string(), Some(line), Some(record))
                .with_port("intervals")
        }
        moonwater_bed_complement::Error::CoordinateOutOfBounds { line, record, .. } => {
            CliError::input(
                "coordinate_out_of_bounds",
                err.to_string(),
                Some(line),
                Some(record),
            )
            .with_port("intervals")
        }
        moonwater_bed_complement::Error::Io(io_err) => CliError::io(io_err.to_string()),
        moonwater_bed_complement::Error::BedIo { port, source } => {
            let mut mapped = map_bedio_err(source);
            mapped.message = format!("port `{port}`: {}", mapped.message);
            mapped.with_port(port.to_string())
        }
        moonwater_bed_complement::Error::Genome(source) => {
            let mut mapped = map_genome_err(source);
            mapped.message = format!("port `genome`: {}", mapped.message);
            mapped.with_port("genome")
        }
    }
}

fn map_bed_slop_err(err: moonwater_bed_slop::Error) -> CliError {
    match err {
        moonwater_bed_slop::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_bed_slop::Error::ChromNamingMismatch { .. } => {
            CliError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        moonwater_bed_slop::Error::UnknownChrom { line, record, .. } => {
            CliError::input("unknown_chrom", err.to_string(), Some(line), Some(record))
                .with_port("intervals")
        }
        moonwater_bed_slop::Error::CoordinateOutOfBounds { line, record, .. } => CliError::input(
            "coordinate_out_of_bounds",
            err.to_string(),
            Some(line),
            Some(record),
        )
        .with_port("intervals"),
        moonwater_bed_slop::Error::InvalidStrand { line, record } => {
            CliError::input("invalid_strand", err.to_string(), Some(line), Some(record))
                .with_port("intervals")
        }
        moonwater_bed_slop::Error::Io(io_err) => CliError::io(io_err.to_string()),
        moonwater_bed_slop::Error::BedIo { port, source } => {
            let mut mapped = map_bedio_err(source);
            mapped.message = format!("port `{port}`: {}", mapped.message);
            mapped.with_port(port.to_string())
        }
        moonwater_bed_slop::Error::Genome(source) => {
            let mut mapped = map_genome_err(source);
            mapped.message = format!("port `genome`: {}", mapped.message);
            mapped.with_port("genome")
        }
    }
}

fn map_genome_err(err: moonwater_bedio::GenomeError) -> CliError {
    use moonwater_bedio::GenomeErrorKind;
    match err.kind() {
        GenomeErrorKind::LineTooLong { .. } => CliError::limit("line_too_long", err.to_string()),
        GenomeErrorKind::TooManyRecords { .. } => {
            CliError::limit("too_many_records", err.to_string())
        }
        GenomeErrorKind::Io => CliError::io(err.to_string()),
        kind => {
            let kind_str = match kind {
                GenomeErrorKind::CompressedInput => "compressed_input",
                GenomeErrorKind::EmptyGenome => "empty_genome",
                GenomeErrorKind::TooFewFields { .. } => "too_few_fields",
                GenomeErrorKind::InvalidChrom => "invalid_chrom",
                GenomeErrorKind::InvalidSize => "invalid_chrom_size",
                GenomeErrorKind::DuplicateChrom => "duplicate_chrom",
                _ => "input_error",
            };
            CliError::input(kind_str, err.to_string(), err.line(), err.record_index())
        }
    }
}

fn map_bed_liftover_err(err: moonwater_bed_liftover::Error) -> CliError {
    let mut cli_err = if err.is_io() {
        CliError::io(err.to_string())
    } else if err.is_config() {
        CliError::config(err.to_string())
    } else if err.is_limit() {
        let mut e = CliError::limit(err.kind_name(), err.to_string());
        e.line = err.line();
        e.record = err.record();
        e
    } else {
        CliError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    };
    if let Some(port) = err.port() {
        cli_err = cli_err.with_port(port);
    }
    cli_err
}

fn map_bed_subtract_err(err: moonwater_bed_subtract::Error) -> CliError {
    if err.is_config() {
        CliError::config(err.to_string())
    } else if err.is_limit() {
        let mut e = CliError::limit(err.kind_name(), err.to_string());
        e.line = err.line();
        e.record = err.record();
        e
    } else if err.exit_code() == 1 {
        CliError::io(err.to_string())
    } else {
        CliError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    }
}

fn map_fasta_index_err(err: moonwater_fasta_index::Error) -> CliError {
    if err.is_config() {
        CliError::config(err.to_string())
    } else if err.is_limit() {
        let mut e = CliError::limit(err.kind_name(), err.to_string());
        e.line = err.line();
        e.record = err.record();
        e
    } else if err.exit_code() == 1 {
        CliError::io(err.to_string())
    } else {
        CliError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    }
}

fn map_bed_intersect_err(err: moonwater_bed_intersect::Error) -> CliError {
    match err {
        moonwater_bed_intersect::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_bed_intersect::Error::Overflow => CliError::limit("overflow", err.to_string()),
        moonwater_bed_intersect::Error::Io(io_err) => CliError::io(io_err.to_string()),
        moonwater_bed_intersect::Error::BedIo { port, source } => {
            let mut mapped = map_bedio_err(source);
            mapped.message = format!("port `{port}`: {}", mapped.message);
            mapped.with_port(port.to_string())
        }
    }
}

fn map_bed_map_err(err: moonwater_bed_map::Error) -> CliError {
    match err {
        moonwater_bed_map::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_bed_map::Error::InvalidValueColumn { line, record, .. } => CliError::input(
            "invalid_value_column",
            err.to_string(),
            Some(line),
            Some(record),
        )
        .with_port("values"),
        moonwater_bed_map::Error::InvalidNumericValue { line, record, .. } => CliError::input(
            "invalid_numeric_value",
            err.to_string(),
            Some(line),
            Some(record),
        )
        .with_port("values"),
        moonwater_bed_map::Error::ChromNamingMismatch { .. } => {
            CliError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        moonwater_bed_map::Error::Overflow => CliError::limit("overflow", err.to_string()),
        moonwater_bed_map::Error::Io(io_err) => CliError::io(io_err.to_string()),
        moonwater_bed_map::Error::BedIo { port, source } => {
            let mut mapped = map_bedio_err(source);
            mapped.message = format!("port `{port}`: {}", mapped.message);
            mapped.with_port(port.to_string())
        }
    }
}

fn map_bed_merge_err(err: moonwater_bed_merge::Error) -> CliError {
    match err {
        moonwater_bed_merge::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_bed_merge::Error::Overflow => CliError::limit("overflow", err.to_string()),
        moonwater_bed_merge::Error::BedIo(bed_err) => map_bedio_err(bed_err),
    }
}

fn map_bed_nuc_err(err: moonwater_bed_nuc::Error) -> CliError {
    let port = err.port();
    let mapped = match err {
        moonwater_bed_nuc::Error::InvalidConfig(msg) => CliError::config(msg),
        other if other.is_limit() => CliError::limit(other.kind_name(), other.to_string()),
        other if other.is_io() => CliError::io(other.to_string()),
        other => CliError::input(
            other.kind_name(),
            other.to_string(),
            other.line(),
            other.record(),
        ),
    };
    match port {
        Some(p) => mapped.with_port(p),
        None => mapped,
    }
}

fn map_bed_sample_err(err: moonwater_bed_sample::Error) -> CliError {
    match err {
        moonwater_bed_sample::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_bed_sample::Error::InsufficientRecords { .. } => {
            CliError::input("insufficient_records", err.to_string(), None, None)
        }
        moonwater_bed_sample::Error::Io(e) => CliError::io(e.to_string()),
        moonwater_bed_sample::Error::BedIo(bed_err) => map_bedio_err(bed_err),
    }
}

fn map_bed_stats_err(err: moonwater_bed_stats::Error) -> CliError {
    match err {
        moonwater_bed_stats::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_bed_stats::Error::Overflow => CliError::limit("overflow", err.to_string()),
        moonwater_bed_stats::Error::BedIo(bed_err) => map_bedio_err(bed_err),
    }
}

fn map_bed_windows_err(err: moonwater_bed_windows::Error) -> CliError {
    match err {
        moonwater_bed_windows::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_bed_windows::Error::InputTooLarge { .. } => {
            CliError::limit("input_too_large", err.to_string())
        }
        moonwater_bed_windows::Error::OutputTooLarge { .. } => {
            CliError::limit("output_too_large", err.to_string())
        }
        moonwater_bed_windows::Error::Io(e) => CliError::io(e.to_string()),
        moonwater_bed_windows::Error::Genome(source) => map_genome_err(source),
    }
}

fn map_bedio_err(err: moonwater_bedio::Error) -> CliError {
    use moonwater_bedio::ErrorKind;
    match err.kind() {
        ErrorKind::LineTooLong { .. } => CliError::limit("line_too_long", err.to_string()),
        ErrorKind::TooManyRecords { .. } => CliError::limit("too_many_records", err.to_string()),
        ErrorKind::Io => CliError::io(err.to_string()),
        kind => CliError::input(
            bedio_kind_name(kind),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    }
}

fn bedio_kind_name(kind: moonwater_bedio::ErrorKind) -> &'static str {
    use moonwater_bedio::ErrorKind;
    match kind {
        ErrorKind::CompressedInput => "compressed_input",
        ErrorKind::TooFewFields { .. } => "too_few_fields",
        ErrorKind::InvalidChrom => "invalid_chrom",
        ErrorKind::InvalidStart => "invalid_start",
        ErrorKind::InvalidEnd => "invalid_end",
        ErrorKind::EmptyOrInvertedInterval { .. } => "empty_or_inverted_interval",
        ErrorKind::LineTooLong { .. } => "line_too_long",
        ErrorKind::TooManyRecords { .. } => "too_many_records",
        ErrorKind::AfterError => "after_error",
        ErrorKind::InvalidWrite => "invalid_write",
        ErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

fn map_seq_detect_err(err: moonwater_seq_detect::Error) -> CliError {
    match err {
        moonwater_seq_detect::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_seq_detect::Error::TooManyLeadingEmptyLines { .. } => {
            CliError::limit("too_many_leading_empty_lines", err.to_string())
        }
        moonwater_seq_detect::Error::Io(io_err) => CliError::io(io_err.to_string()),
    }
}

fn map_seq_kmer_err(err: moonwater_seq_kmer::Error) -> CliError {
    match err {
        moonwater_seq_kmer::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_seq_kmer::Error::InvalidBase { record, .. } => {
            CliError::input("invalid_base", err.to_string(), None, Some(record))
        }
        moonwater_seq_kmer::Error::TooManyDistinctKmers { .. } => {
            CliError::limit("too_many_distinct_kmers", err.to_string())
        }
        moonwater_seq_kmer::Error::CountOverflow => {
            CliError::limit("count_overflow", err.to_string())
        }
        moonwater_seq_kmer::Error::SeqIo(seq_err) => map_seqio_err(seq_err),
    }
}

fn map_seq_qual_err(err: moonwater_seq_qual::Error) -> CliError {
    match err {
        moonwater_seq_qual::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_seq_qual::Error::InvalidQualityScore { record, .. } => {
            CliError::input("invalid_quality_score", err.to_string(), None, Some(record))
        }
        moonwater_seq_qual::Error::Overflow => CliError::limit("overflow", err.to_string()),
        moonwater_seq_qual::Error::SeqIo(seq_err) => map_seqio_err(seq_err),
    }
}

fn map_seq_stats_err(err: moonwater_seq_stats::Error) -> CliError {
    match err {
        moonwater_seq_stats::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_seq_stats::Error::TooManyRecords { .. } => {
            CliError::limit("too_many_records", err.to_string())
        }
        moonwater_seq_stats::Error::LengthOverflow => {
            CliError::limit("length_overflow", err.to_string())
        }
        moonwater_seq_stats::Error::SeqIo(seq_err) => map_seqio_err(seq_err),
    }
}

fn map_seq_filter_err(err: moonwater_seq_filter::Error) -> CliError {
    match err {
        moonwater_seq_filter::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_seq_filter::Error::SeqIo(seq_err) => map_seqio_err(seq_err),
    }
}

fn map_seq_revcomp_err(err: moonwater_seq_revcomp::Error) -> CliError {
    match err {
        moonwater_seq_revcomp::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_seq_revcomp::Error::InvalidAlphabetByte { record, .. } => {
            CliError::input("invalid_alphabet_byte", err.to_string(), None, Some(record))
        }
        moonwater_seq_revcomp::Error::SeqIo(seq_err) => map_seqio_err(seq_err),
    }
}

fn map_seq_trim_err(err: moonwater_seq_trim::Error) -> CliError {
    match err {
        moonwater_seq_trim::Error::InvalidConfig(msg) => CliError::config(msg),
        moonwater_seq_trim::Error::InvalidQualityScore { record, .. } => {
            CliError::input("invalid_quality_score", err.to_string(), None, Some(record))
        }
        moonwater_seq_trim::Error::TooManyRecords { .. } => {
            CliError::limit("too_many_records", err.to_string())
        }
        moonwater_seq_trim::Error::SeqIo(seq_err) => map_seqio_err(seq_err),
    }
}

fn map_seqio_err(err: moonwater_seqio::Error) -> CliError {
    use moonwater_seqio::ErrorKind;
    match err.kind() {
        ErrorKind::RecordTooLarge { .. } => CliError::limit("record_too_large", err.to_string()),
        ErrorKind::Io => CliError::io(err.to_string()),
        kind => CliError::input(
            seqio_kind_name(kind),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    }
}

fn seqio_kind_name(kind: moonwater_seqio::ErrorKind) -> &'static str {
    use moonwater_seqio::ErrorKind;
    match kind {
        ErrorKind::CompressedInput => "compressed_input",
        ErrorKind::MissingHeader => "missing_header",
        ErrorKind::CommentLine => "comment_line",
        ErrorKind::InvalidSequenceByte { .. } => "invalid_sequence_byte",
        ErrorKind::InvalidQualityByte { .. } => "invalid_quality_byte",
        ErrorKind::MissingSeparator => "missing_separator",
        ErrorKind::SeparatorMismatch => "separator_mismatch",
        ErrorKind::LengthMismatch { .. } => "length_mismatch",
        ErrorKind::TruncatedRecord => "truncated_record",
        ErrorKind::RecordTooLarge { .. } => "record_too_large",
        ErrorKind::InvalidHeader => "invalid_header",
        ErrorKind::AfterError => "after_error",
        ErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

#[derive(Debug, Clone)]
pub struct ValidatedStep {
    pub id: String,
    pub tool: &'static ToolEntry,
    pub config_canonical: String,
}

/// External recipe-level named input port binding (ADR-0011).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeInputBinding {
    pub name: String,
    pub to_step: String,
    pub to_port: String,
}

/// External recipe-level named output port binding (ADR-0026).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeOutputBinding {
    pub name: String,
    pub from_step: String,
    pub from_port: String,
}

/// Directed dataflow edge indexed by `ValidatedRecipe::ordered_steps` indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedEdge {
    pub from_step: usize,
    pub from_port: String,
    pub to_step: usize,
    pub to_port: String,
}

#[derive(Debug, Clone)]
pub struct ValidatedRecipe {
    pub id: String,
    pub version: String,
    /// Declared external recipe-level inputs from `"inputs"` (ADR-0011).
    /// Empty for legacy single-input recipes omitting `"inputs"`.
    pub inputs: Vec<RecipeInputBinding>,
    /// Resolved variadic/arity metadata per unique external input port name (ADR-0026).
    pub input_specs: BTreeMap<String, ToolInputPortSpec>,
    /// Declared external recipe-level named outputs from `"outputs"` (ADR-0026).
    /// Empty for legacy single-sink or ADR-0009 JSON-bundle recipes omitting `"outputs"`.
    pub outputs: Vec<RecipeOutputBinding>,
    pub ordered_steps: Vec<ValidatedStep>,
    /// Directed parent -> unique sorted child adjacency list indexed by `ordered_steps`.
    /// Every child index is strictly greater than its parent (valid topological order).
    pub children: Vec<Vec<usize>>,
    /// All validated directed edges indexed by `ordered_steps` indices.
    pub edges: Vec<ValidatedEdge>,
    pub scientific_validation: String,
}

impl ValidatedRecipe {
    /// Returns `true` when the recipe explicitly declares named `"inputs"` (ADR-0011).
    pub fn has_explicit_inputs(&self) -> bool {
        !self.inputs.is_empty()
    }

    /// Returns `true` when the recipe explicitly declares named `"outputs"` (ADR-0026).
    pub fn has_explicit_outputs(&self) -> bool {
        !self.outputs.is_empty()
    }

    /// Returns `true` when any declared external recipe input or step tool input port is variadic.
    pub fn has_variadic_inputs(&self) -> bool {
        self.input_specs.values().any(|spec| spec.variadic)
            || self.ordered_steps.iter().any(|s| {
                tool_input_port_specs(s.tool)
                    .map(|specs| specs.iter().any(|p| p.variadic))
                    .unwrap_or(false)
            })
    }

    /// Returns `true` when external recipe input `name` targets a variadic tool port.
    pub fn is_input_variadic(&self, name: &str) -> bool {
        self.input_specs.get(name).is_some_and(|spec| spec.variadic)
    }

    /// Minimum item count for external recipe input `name` (defaults to `1`).
    pub fn input_min_items(&self, name: &str) -> u64 {
        self.input_specs
            .get(name)
            .map_or(1, |spec| spec.min_items.max(1))
    }

    /// Unique declared external input port names in first-seen declaration order.
    pub fn unique_input_names(&self) -> Vec<&str> {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut names = Vec::new();
        for binding in &self.inputs {
            if seen.insert(binding.name.as_str()) {
                names.push(binding.name.as_str());
            }
        }
        names
    }

    /// Declared external output port names in declaration order.
    pub fn unique_output_names(&self) -> Vec<&str> {
        self.outputs.iter().map(|b| b.name.as_str()).collect()
    }

    /// Returns `true` when any step receives 2 or more incoming edges (fan-in / diamond DAG).
    pub fn has_fan_in(&self) -> bool {
        let mut in_deg = vec![0usize; self.ordered_steps.len()];
        for edge in &self.edges {
            in_deg[edge.to_step] += 1;
            if in_deg[edge.to_step] >= 2 {
                return true;
            }
        }
        false
    }

    /// Returns `true` when this recipe is a legacy single-input directed tree
    /// (eligible for ADR-0005 `bounded_pipe` / ADR-0009 `bounded_fanout` streaming).
    pub fn is_tree(&self) -> bool {
        !self.has_explicit_inputs() && !self.has_explicit_outputs() && !self.has_fan_in()
    }

    /// Returns `true` when this recipe is a legacy single-input linear chain.
    pub fn is_linear(&self) -> bool {
        self.is_tree() && self.children.iter().all(|kids| kids.len() <= 1)
    }

    /// Returns `true` when this recipe requires staged topological DAG execution (ADR-0011).
    pub fn is_dag(&self) -> bool {
        self.has_explicit_inputs() || self.has_explicit_outputs() || self.has_fan_in()
    }

    /// Machine-readable topology classification for `check-recipe --json`.
    pub fn topology(&self) -> &'static str {
        if self.is_dag() {
            "dag"
        } else if self.is_linear() {
            "linear"
        } else {
            "fanout"
        }
    }

    /// Indices (into `ordered_steps`) of all terminal sink steps (out-degree == 0).
    pub fn sink_indices(&self) -> Vec<usize> {
        self.children
            .iter()
            .enumerate()
            .filter_map(|(idx, kids)| kids.is_empty().then_some(idx))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PortContract {
    type_id: String,
    type_version: String,
    semantic: String,
}

/// Decision 4A: resolve format-dependent port contracts (`moonwater.chrom-rename`
/// and `moonwater.mlp-infer`) to the concrete semantic contract pinned by
/// their validated `config.format`.
fn effective_port_semantic<'a>(
    tool_id: &str,
    port: &'a PortContract,
    config: &JsonValue,
) -> &'a str {
    if tool_id == "moonwater.chrom-rename"
        && port.semantic == "semantic.genomics.plain-text-record-v1"
    {
        match config
            .as_object()
            .and_then(|o| o.get("format"))
            .and_then(JsonValue::as_str)
        {
            Some("bed") => return "semantic.intervals.plain-text-bed3",
            Some("vcf") => return "semantic.variants.plain-text-vcf4",
            Some("gff") => return "semantic.annotations.gff3-or-gtf",
            Some("chrom_sizes") => return "semantic.genomics.chrom-sizes",
            _ => {}
        }
    }
    if tool_id == "moonwater.mlp-infer"
        && port.semantic == "semantic.inference.feature-table-v1"
        && config
            .as_object()
            .and_then(|o| o.get("format"))
            .and_then(JsonValue::as_str)
            == Some("bed_values")
    {
        return "semantic.intervals.plain-text-bed3";
    }
    port.semantic.as_str()
}

fn port_contracts_compatible(
    src_tool_id: &str,
    src: &PortContract,
    src_config: &JsonValue,
    dst_tool_id: &str,
    dst: &PortContract,
    dst_config: &JsonValue,
) -> bool {
    if src.type_id != dst.type_id || src.type_version != dst.type_version {
        return false;
    }
    let src_sem = effective_port_semantic(src_tool_id, src, src_config);
    let dst_sem = effective_port_semantic(dst_tool_id, dst, dst_config);
    if src_sem == dst_sem {
        return true;
    }
    // Any bytes@1 stream (FASTA/FASTQ, BED, VCF, GFF3/GTF, etc.) upcasts cleanly
    // into an opaque `semantic.io.raw-bytes` sink (such as `moonwater.bgzf-compress`).
    if src.type_id == "bytes" && src.type_version == "1" && dst_sem == "semantic.io.raw-bytes" {
        return true;
    }
    // Config-refined specialization (ADR-0009): a tool emitting
    // `plain-text-fasta-or-fastq` whose validated config pins `format == "fastq"`
    // satisfies a downstream port requiring `plain-text-fastq` (e.g. seq-filter -> seq-qual).
    if src_sem == "semantic.sequence.plain-text-fasta-or-fastq"
        && dst_sem == "semantic.sequence.plain-text-fastq"
    {
        return src_config
            .as_object()
            .and_then(|o| o.get("format"))
            .and_then(JsonValue::as_str)
            == Some("fastq");
    }
    false
}

fn tool_ports(
    tool: &ToolEntry,
    direction: &str,
) -> Result<HashMap<String, PortContract>, CliError> {
    let parsed = parse_json(tool.manifest_json)
        .map_err(|e| CliError::io(format!("manifest parse failed: {e}")))?;
    let ports = parsed
        .as_object()
        .and_then(|r| r.get("tool"))
        .and_then(JsonValue::as_object)
        .and_then(|t| t.get(direction))
        .and_then(JsonValue::as_array)
        .ok_or_else(|| CliError::io(format!("manifest missing tool.{direction}")))?;

    let mut out = HashMap::new();
    for port in ports {
        let obj = port
            .as_object()
            .ok_or_else(|| CliError::io("port entry is not object"))?;
        let name = obj
            .get("name")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| CliError::io("port missing name"))?;
        let ty = obj
            .get("type")
            .and_then(JsonValue::as_object)
            .ok_or_else(|| CliError::io("port missing type"))?;
        let type_id = ty
            .get("id")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| CliError::io("port.type missing id"))?;
        let type_version = ty
            .get("version")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| CliError::io("port.type missing version"))?;
        let semantic = obj
            .get("semanticContractRef")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| CliError::io("port missing semanticContractRef"))?;
        out.insert(
            name.to_string(),
            PortContract {
                type_id: type_id.to_string(),
                type_version: type_version.to_string(),
                semantic: semantic.to_string(),
            },
        );
    }
    Ok(out)
}

/// Validate a recipe JSON document (pinned tool versions, step configs, port type +
/// semantic-contract compatibility, exact single-binding per step input port, and
/// acyclic DAG topology; ADR-0005, ADR-0009, ADR-0010, ADR-0011).
pub fn check_recipe(recipe_text: &str) -> Result<ValidatedRecipe, CliError> {
    let parsed = parse_json(recipe_text)
        .map_err(|e| CliError::incompatible_recipe(format!("invalid recipe JSON: {e}")))?;
    let root = parsed
        .as_object()
        .ok_or_else(|| CliError::incompatible_recipe("recipe root must be a JSON object"))?;

    let ref_obj = root
        .get("ref")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| CliError::incompatible_recipe("recipe missing `ref` object"))?;
    let recipe_id = ref_obj
        .get("id")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| CliError::incompatible_recipe("recipe.ref missing `id`"))?
        .to_string();
    let recipe_version = ref_obj
        .get("version")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| CliError::incompatible_recipe("recipe.ref missing `version`"))?
        .to_string();
    let scientific_validation = root
        .get("scientificValidation")
        .and_then(JsonValue::as_str)
        .unwrap_or("not-provided")
        .to_string();

    let steps_arr = root
        .get("steps")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| CliError::incompatible_recipe("recipe missing `steps` array"))?;
    if steps_arr.is_empty() {
        return Err(CliError::incompatible_recipe(
            "recipe must declare at least one step",
        ));
    }

    let mut steps_by_id: HashMap<String, ValidatedStep> = HashMap::new();
    let mut step_configs_by_id: HashMap<String, JsonValue> = HashMap::new();
    let mut step_decl_order: HashMap<String, usize> = HashMap::new();
    let mut step_order_ids: Vec<String> = Vec::with_capacity(steps_arr.len());

    for (idx, step_val) in steps_arr.iter().enumerate() {
        let obj = step_val.as_object().ok_or_else(|| {
            CliError::incompatible_recipe(format!("steps[{idx}] must be an object"))
        })?;
        let step_id = obj
            .get("id")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| CliError::incompatible_recipe(format!("steps[{idx}] missing `id`")))?
            .to_string();
        if step_id.is_empty() {
            return Err(CliError::incompatible_recipe(format!(
                "steps[{idx}].id must be non-empty"
            )));
        }
        if steps_by_id.contains_key(&step_id) {
            return Err(
                CliError::incompatible_recipe(format!("duplicate step id `{step_id}`"))
                    .with_step(&step_id),
            );
        }
        let tool_ref = obj
            .get("tool")
            .and_then(JsonValue::as_object)
            .ok_or_else(|| {
                CliError::incompatible_recipe(format!("step `{step_id}` missing `tool` ref"))
                    .with_step(&step_id)
            })?;
        let tool_id = tool_ref
            .get("id")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| {
                CliError::incompatible_recipe(format!("step `{step_id}` tool missing `id`"))
                    .with_step(&step_id)
            })?;
        let tool_ver = tool_ref
            .get("version")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| {
                CliError::incompatible_recipe(format!("step `{step_id}` tool missing `version`"))
                    .with_step(&step_id)
            })?;
        let tool = find_tool(&format!("{tool_id}@{tool_ver}"))
            .map_err(|e| e.with_step_if_none(&step_id))?;

        let config_val = obj.get("config").ok_or_else(|| {
            CliError::incompatible_recipe(format!("step `{step_id}` missing `config`"))
                .with_step(&step_id)
                .with_tool(tool.id)
        })?;
        let config_canonical = config_val.to_canonical_string();
        validate_tool_config(tool, config_canonical.as_bytes()).map_err(|e| {
            CliError::config(format!(
                "step `{step_id}` ({tool_id}@{tool_ver}): {}",
                e.message
            ))
            .with_step(&step_id)
            .with_tool(tool.id)
        })?;

        steps_by_id.insert(
            step_id.clone(),
            ValidatedStep {
                id: step_id.clone(),
                tool,
                config_canonical,
            },
        );
        step_configs_by_id.insert(step_id.clone(), config_val.clone());
        step_decl_order.insert(step_id.clone(), idx);
        step_order_ids.push(step_id);
    }

    // Parse optional ADR-0011 external `"inputs"` bindings (including single-pass
    // external input fan-out when multiple bindings share the same `name` across
    // contract-compatible target ports) and resolve ADR-0026 variadic port specs.
    let mut recipe_inputs: Vec<RecipeInputBinding> = Vec::new();
    let mut recipe_input_specs: BTreeMap<String, ToolInputPortSpec> = BTreeMap::new();
    let mut input_contracts: HashMap<String, (String, String, String)> = HashMap::new();
    // Tracks every bound `(step_id, port_name)` across external inputs + edges.
    let mut bound_input_ports: HashMap<(String, String), String> = HashMap::new();

    if let Some(inputs_val) = root.get("inputs") {
        let inputs_arr = inputs_val.as_array().ok_or_else(|| {
            CliError::incompatible_recipe("recipe `inputs` must be a JSON array when present")
        })?;
        if inputs_arr.is_empty() {
            return Err(CliError::incompatible_recipe(
                "recipe `inputs` array must declare at least one external input binding when present",
            ));
        }
        for (idx, item) in inputs_arr.iter().enumerate() {
            let obj = item.as_object().ok_or_else(|| {
                CliError::incompatible_recipe(format!("inputs[{idx}] must be an object"))
            })?;
            let name = obj.get("name").and_then(JsonValue::as_str).ok_or_else(|| {
                CliError::incompatible_recipe(format!("inputs[{idx}] missing `name`"))
            })?;
            if name.is_empty() {
                return Err(CliError::incompatible_recipe(format!(
                    "inputs[{idx}].name must be non-empty"
                )));
            }
            let to_step = obj
                .get("toStep")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| {
                    CliError::incompatible_recipe(format!("inputs[{idx}] missing `toStep`"))
                        .with_port(name)
                })?;
            let to_port = obj
                .get("toPort")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| {
                    CliError::incompatible_recipe(format!("inputs[{idx}] missing `toPort`"))
                        .with_step(to_step)
                        .with_port(name)
                })?;
            let dst = steps_by_id.get(to_step).ok_or_else(|| {
                CliError::incompatible_recipe(format!(
                    "recipe input `{name}` references unknown toStep `{to_step}`"
                ))
                .with_step(to_step)
                .with_port(name)
            })?;
            let dst_ports = tool_ports(dst.tool, "inputs")?;
            let Some(dst_port_contract) = dst_ports.get(to_port) else {
                return Err(CliError::incompatible_recipe(format!(
                    "recipe input `{name}` targets unknown input port `{to_port}` on step `{to_step}` ({})",
                    dst.tool.id
                ))
                .with_step(to_step)
                .with_tool(dst.tool.id)
                .with_port(to_port));
            };
            let dst_port_specs = tool_input_port_specs(dst.tool)?;
            let dst_spec = dst_port_specs
                .into_iter()
                .find(|s| s.name == to_port)
                .expect("validated input port spec");
            let dst_cfg = &step_configs_by_id[to_step];
            let dst_sem = effective_port_semantic(dst.tool.id, dst_port_contract, dst_cfg);
            if let Some((prev_ty, prev_ver, prev_sem)) = input_contracts.get(name) {
                if prev_ty != &dst_port_contract.type_id
                    || prev_ver != &dst_port_contract.type_version
                    || prev_sem != dst_sem
                {
                    return Err(CliError::incompatible_recipe(format!(
                        "recipe input `{name}` fans out to incompatible target ports (`{prev_ty}@{prev_ver}` / `{prev_sem}` vs `{}@{}` / `{dst_sem}` on `{to_step}.{to_port}`)",
                        dst_port_contract.type_id, dst_port_contract.type_version
                    ))
                    .with_step(to_step)
                    .with_tool(dst.tool.id)
                    .with_port(name));
                }
                let prev_spec = &recipe_input_specs[name];
                if prev_spec.variadic != dst_spec.variadic {
                    return Err(CliError::incompatible_recipe(format!(
                        "recipe input `{name}` mixes variadic and non-variadic target ports (`{to_step}.{to_port}`)"
                    ))
                    .with_step(to_step)
                    .with_tool(dst.tool.id)
                    .with_port(name));
                }
                if prev_spec.variadic {
                    return Err(CliError::unsupported_topology(format!(
                        "fan-out of variadic recipe input `{name}` to multiple steps is not supported"
                    ))
                    .with_step(to_step)
                    .with_tool(dst.tool.id)
                    .with_port(name));
                }
            } else {
                input_contracts.insert(
                    name.to_string(),
                    (
                        dst_port_contract.type_id.clone(),
                        dst_port_contract.type_version.clone(),
                        dst_sem.to_string(),
                    ),
                );
                recipe_input_specs.insert(
                    name.to_string(),
                    ToolInputPortSpec {
                        name: name.to_string(),
                        required: dst_spec.required,
                        variadic: dst_spec.variadic,
                        min_items: dst_spec.min_items,
                    },
                );
            }
            let key = (to_step.to_string(), to_port.to_string());
            if let Some(prev) = bound_input_ports.insert(key, format!("input `{name}`")) {
                return Err(CliError::incompatible_recipe(format!(
                    "step `{to_step}` input port `{to_port}` is bound multiple times (by {prev} and input `{name}`)"
                ))
                .with_step(to_step)
                .with_tool(dst.tool.id)
                .with_port(to_port));
            }
            recipe_inputs.push(RecipeInputBinding {
                name: name.to_string(),
                to_step: to_step.to_string(),
                to_port: to_port.to_string(),
            });
        }
    }

    let edges_arr = root
        .get("edges")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| CliError::incompatible_recipe("recipe missing `edges` array"))?;

    struct RawEdge {
        from_step: String,
        from_port: String,
        to_step: String,
        to_port: String,
    }

    let mut raw_edges: Vec<RawEdge> = Vec::with_capacity(edges_arr.len());
    let mut outgoing: HashMap<String, Vec<String>> = HashMap::new();
    let mut outgoing_port: HashMap<String, String> = HashMap::new();
    let mut in_degree: HashMap<String, usize> = step_order_ids
        .iter()
        .map(|id| (id.clone(), 0usize))
        .collect();

    for (idx, edge_val) in edges_arr.iter().enumerate() {
        let obj = edge_val.as_object().ok_or_else(|| {
            CliError::incompatible_recipe(format!("edges[{idx}] must be an object"))
        })?;
        let from_step = obj
            .get("fromStep")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| {
                CliError::incompatible_recipe(format!("edges[{idx}] missing `fromStep`"))
            })?;
        let from_port = obj
            .get("fromPort")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| {
                CliError::incompatible_recipe(format!("edges[{idx}] missing `fromPort`"))
            })?;
        let to_step = obj
            .get("toStep")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| {
                CliError::incompatible_recipe(format!("edges[{idx}] missing `toStep`"))
            })?;
        let to_port = obj
            .get("toPort")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| {
                CliError::incompatible_recipe(format!("edges[{idx}] missing `toPort`"))
            })?;

        if from_step == to_step {
            return Err(CliError::unsupported_topology(format!(
                "self-loop edge on step `{from_step}` is not supported"
            ))
            .with_step(from_step));
        }
        let src = steps_by_id.get(from_step).ok_or_else(|| {
            CliError::incompatible_recipe(format!("edge references unknown fromStep `{from_step}`"))
                .with_step(from_step)
        })?;
        let dst = steps_by_id.get(to_step).ok_or_else(|| {
            CliError::incompatible_recipe(format!("edge references unknown toStep `{to_step}`"))
                .with_step(to_step)
        })?;

        let src_ports = tool_ports(src.tool, "outputs")?;
        let dst_ports = tool_ports(dst.tool, "inputs")?;
        let src_contract = src_ports.get(from_port).ok_or_else(|| {
            CliError::incompatible_recipe(format!(
                "step `{from_step}` ({}) has no output port `{from_port}`",
                src.tool.id
            ))
            .with_step(from_step)
            .with_tool(src.tool.id)
            .with_port(from_port)
        })?;
        let dst_contract = dst_ports.get(to_port).ok_or_else(|| {
            CliError::incompatible_recipe(format!(
                "step `{to_step}` ({}) has no input port `{to_port}`",
                dst.tool.id
            ))
            .with_step(to_step)
            .with_tool(dst.tool.id)
            .with_port(to_port)
        })?;

        let src_config = &step_configs_by_id[from_step];
        let dst_config = &step_configs_by_id[to_step];
        if !port_contracts_compatible(
            src.tool.id,
            src_contract,
            src_config,
            dst.tool.id,
            dst_contract,
            dst_config,
        ) {
            let src_sem = effective_port_semantic(src.tool.id, src_contract, src_config);
            let dst_sem = effective_port_semantic(dst.tool.id, dst_contract, dst_config);
            return Err(CliError::incompatible_recipe(format!(
                "incompatible edge {from_step}.{from_port} ({} v{}, {src_sem}) -> {to_step}.{to_port} ({} v{}, {dst_sem})",
                src_contract.type_id,
                src_contract.type_version,
                dst_contract.type_id,
                dst_contract.type_version,
            ))
            .with_step(to_step)
            .with_tool(dst.tool.id)
            .with_port(to_port));
        }

        if let Some(prev_port) = outgoing_port.get(from_step) {
            if prev_port != from_port {
                return Err(CliError::unsupported_topology(format!(
                    "fan-out from multiple distinct output ports (`{prev_port}` and `{from_port}`) on step `{from_step}` is not supported"
                ))
                .with_step(from_step)
                .with_tool(src.tool.id)
                .with_port(from_port));
            }
        } else {
            outgoing_port.insert(from_step.to_string(), from_port.to_string());
        }

        let key = (to_step.to_string(), to_port.to_string());
        let source_label = format!("edge `{from_step}.{from_port}`");
        if let Some(prev) = bound_input_ports.insert(key, source_label.clone()) {
            return Err(CliError::incompatible_recipe(format!(
                "step `{to_step}` input port `{to_port}` is bound multiple times (by {prev} and {source_label})"
            ))
            .with_step(to_step)
            .with_tool(dst.tool.id)
            .with_port(to_port));
        }

        *in_degree.get_mut(to_step).expect("validated step") += 1;
        outgoing
            .entry(from_step.to_string())
            .or_default()
            .push(to_step.to_string());
        raw_edges.push(RawEdge {
            from_step: from_step.to_string(),
            from_port: from_port.to_string(),
            to_step: to_step.to_string(),
            to_port: to_port.to_string(),
        });
    }

    // Legacy single-input recipes omitting `"inputs"` must have a unique root step
    // (`in_degree == 0`) with exactly 1 input port.
    if recipe_inputs.is_empty() {
        let roots: Vec<&String> = step_order_ids
            .iter()
            .filter(|id| in_degree[*id] == 0)
            .collect();
        if roots.is_empty() {
            return Err(CliError::unsupported_topology("recipe contains a cycle"));
        }
        if roots.len() > 1 {
            return Err(CliError::unsupported_topology(format!(
                "recipe without `inputs` must have exactly 1 root step, found {}",
                roots.len()
            )));
        }
        let root_id = roots[0];
        let root_step = &steps_by_id[root_id];
        let root_ports = tool_input_ports(root_step.tool)?;
        if root_ports.len() != 1 {
            return Err(CliError::incompatible_recipe(format!(
                "root step `{root_id}` ({}) declares {} input ports; multi-input recipes must declare explicit `inputs` bindings (ADR-0011)",
                root_step.tool.id,
                root_ports.len()
            ))
            .with_step(root_id)
            .with_tool(root_step.tool.id));
        }
        let (root_port_name, _) = &root_ports[0];
        bound_input_ports.insert(
            (root_id.clone(), root_port_name.clone()),
            "implicit recipe input".to_string(),
        );
    }

    // Exact single-binding invariant: every declared input port of every step
    // must be bound across `inputs` (or implicit root) ∪ `edges`.
    for step_id in &step_order_ids {
        let step = &steps_by_id[step_id];
        let declared = tool_input_ports(step.tool)?;
        for (port_name, _) in declared {
            if !bound_input_ports.contains_key(&(step_id.clone(), port_name.clone())) {
                return Err(CliError::incompatible_recipe(format!(
                    "step `{step_id}` ({}) has unbound input port `{port_name}`",
                    step.tool.id
                ))
                .with_step(step_id)
                .with_tool(step.tool.id)
                .with_port(&port_name));
            }
        }
    }

    let has_fan_in = in_degree.values().any(|&deg| deg >= 2);
    let is_legacy_tree = recipe_inputs.is_empty() && !has_fan_in;

    // Topological sort and cycle detection.
    let total_steps = step_order_ids.len();
    let mut ordered_steps = Vec::with_capacity(total_steps);
    let mut index_by_id: HashMap<String, usize> = HashMap::with_capacity(total_steps);

    if is_legacy_tree {
        let root_id = step_order_ids
            .iter()
            .find(|id| in_degree[*id] == 0)
            .expect("unique root verified");
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(root_id.clone());
        while let Some(step_id) = queue.pop_front() {
            let step = steps_by_id.remove(&step_id).ok_or_else(|| {
                CliError::unsupported_topology("recipe contains a cycle").with_step(&step_id)
            })?;
            let idx = ordered_steps.len();
            index_by_id.insert(step_id.clone(), idx);
            ordered_steps.push(step);
            if let Some(kids) = outgoing.get(&step_id) {
                let mut sorted_kids = kids.clone();
                sorted_kids.sort_by_key(|kid| step_decl_order[kid]);
                for kid in sorted_kids {
                    queue.push_back(kid);
                }
            }
        }
        if !steps_by_id.is_empty() {
            return Err(CliError::unsupported_topology(
                "recipe contains disconnected steps or a cycle",
            ));
        }
    } else {
        // Kahn's topological sort with deterministic lexicographic tie-breaking by step ID (ADR-0011).
        let mut remaining_in_deg = in_degree.clone();
        let mut ready: BTreeSet<String> = remaining_in_deg
            .iter()
            .filter_map(|(id, &deg)| (deg == 0).then_some(id.clone()))
            .collect();
        while let Some(step_id) = ready.pop_first() {
            let step = steps_by_id.remove(&step_id).ok_or_else(|| {
                CliError::unsupported_topology("recipe contains a cycle").with_step(&step_id)
            })?;
            let idx = ordered_steps.len();
            index_by_id.insert(step_id.clone(), idx);
            ordered_steps.push(step);
            if let Some(kids) = outgoing.get(&step_id) {
                for kid in kids {
                    let deg = remaining_in_deg.get_mut(kid).expect("validated kid");
                    *deg -= 1;
                    if *deg == 0 {
                        ready.insert(kid.clone());
                    }
                }
            }
        }
        if ordered_steps.len() != total_steps {
            return Err(CliError::unsupported_topology("recipe contains a cycle"));
        }
    }

    let mut children = vec![Vec::new(); ordered_steps.len()];
    for (idx, step) in ordered_steps.iter().enumerate() {
        if let Some(kids) = outgoing.get(&step.id) {
            let mut kid_indices: Vec<usize> = kids.iter().map(|kid| index_by_id[kid]).collect();
            kid_indices.sort_unstable();
            kid_indices.dedup();
            children[idx] = kid_indices;
        }
    }

    let validated_edges: Vec<ValidatedEdge> = raw_edges
        .into_iter()
        .map(|edge| ValidatedEdge {
            from_step: index_by_id[&edge.from_step],
            from_port: edge.from_port,
            to_step: index_by_id[&edge.to_step],
            to_port: edge.to_port,
        })
        .collect();

    // Parse optional ADR-0026 named `"outputs"` bindings (`[{name, fromStep, fromPort}]`).
    let mut recipe_outputs: Vec<RecipeOutputBinding> = Vec::new();
    let mut seen_output_names: BTreeSet<String> = BTreeSet::new();
    let mut bound_output_steps: BTreeSet<usize> = BTreeSet::new();
    if let Some(outputs_val) = root.get("outputs") {
        let outputs_arr = outputs_val.as_array().ok_or_else(|| {
            CliError::incompatible_recipe("recipe `outputs` must be a JSON array when present")
        })?;
        if outputs_arr.is_empty() {
            return Err(CliError::incompatible_recipe(
                "recipe `outputs` array must declare at least one named output binding when present",
            ));
        }
        for (idx, item) in outputs_arr.iter().enumerate() {
            let obj = item.as_object().ok_or_else(|| {
                CliError::incompatible_recipe(format!("outputs[{idx}] must be an object"))
            })?;
            let name = obj.get("name").and_then(JsonValue::as_str).ok_or_else(|| {
                CliError::incompatible_recipe(format!("outputs[{idx}] missing `name`"))
            })?;
            if name.is_empty() {
                return Err(CliError::incompatible_recipe(format!(
                    "outputs[{idx}].name must be non-empty"
                )));
            }
            if !seen_output_names.insert(name.to_string()) {
                return Err(CliError::incompatible_recipe(format!(
                    "duplicate recipe output name `{name}`"
                ))
                .with_port(name));
            }
            let from_step = obj
                .get("fromStep")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| {
                    CliError::incompatible_recipe(format!("outputs[{idx}] missing `fromStep`"))
                        .with_port(name)
                })?;
            let from_port = obj
                .get("fromPort")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| {
                    CliError::incompatible_recipe(format!("outputs[{idx}] missing `fromPort`"))
                        .with_step(from_step)
                        .with_port(name)
                })?;
            let &step_idx = index_by_id.get(from_step).ok_or_else(|| {
                CliError::incompatible_recipe(format!(
                    "recipe output `{name}` references unknown fromStep `{from_step}`"
                ))
                .with_step(from_step)
                .with_port(name)
            })?;
            let src_step = &ordered_steps[step_idx];
            let src_ports = tool_ports(src_step.tool, "outputs")?;
            if !src_ports.contains_key(from_port) {
                return Err(CliError::incompatible_recipe(format!(
                    "recipe output `{name}` references unknown output port `{from_port}` on step `{from_step}` ({})",
                    src_step.tool.id
                ))
                .with_step(from_step)
                .with_tool(src_step.tool.id)
                .with_port(from_port));
            }
            bound_output_steps.insert(step_idx);
            recipe_outputs.push(RecipeOutputBinding {
                name: name.to_string(),
                from_step: from_step.to_string(),
                from_port: from_port.to_string(),
            });
        }
    }

    let sinks: Vec<usize> = children
        .iter()
        .enumerate()
        .filter_map(|(idx, kids)| kids.is_empty().then_some(idx))
        .collect();
    if !recipe_outputs.is_empty() {
        // Every terminal sink step must be bound to at least one named recipe output.
        for &sink_idx in &sinks {
            if !bound_output_steps.contains(&sink_idx) {
                let step = &ordered_steps[sink_idx];
                return Err(CliError::incompatible_recipe(format!(
                    "terminal sink step `{}` ({}) is not bound by any entry in recipe `outputs`",
                    step.id, step.tool.id
                ))
                .with_step(&step.id)
                .with_tool(step.tool.id));
            }
        }
    } else if sinks.len() >= 2 {
        // Legacy multi-sink recipes without `"outputs"` must emit structured JSON on every
        // terminal sink so the deterministic ADR-0009 JSON bundle is guaranteed well-typed.
        for &sink_idx in &sinks {
            let step = &ordered_steps[sink_idx];
            let out_ports = tool_ports(step.tool, "outputs")?;
            let is_json_sink =
                out_ports.len() == 1 && out_ports.values().all(|port| port.type_id != "bytes");
            if !is_json_sink {
                return Err(CliError::incompatible_recipe(format!(
                    "fan-out terminal sink `{}` ({}) emits raw `bytes`; multi-sink recipes require JSON-output terminal sinks (ADR-0009) or explicit named `outputs` (ADR-0026)",
                    step.id, step.tool.id
                ))
                .with_step(&step.id)
                .with_tool(step.tool.id));
            }
        }
    }

    Ok(ValidatedRecipe {
        id: recipe_id,
        version: recipe_version,
        inputs: recipe_inputs,
        input_specs: recipe_input_specs,
        outputs: recipe_outputs,
        ordered_steps,
        children,
        edges: validated_edges,
        scientific_validation,
    })
}

/// Format a validated recipe report as canonical JSON.
pub fn validated_recipe_json(recipe: &ValidatedRecipe) -> String {
    let mut map = BTreeMap::new();
    map.insert(
        "composition".to_string(),
        JsonValue::String("compatible".to_string()),
    );
    if !recipe.inputs.is_empty() {
        let inputs = recipe
            .inputs
            .iter()
            .map(|binding| {
                let mut bm = BTreeMap::new();
                bm.insert("name".to_string(), JsonValue::String(binding.name.clone()));
                bm.insert(
                    "toPort".to_string(),
                    JsonValue::String(binding.to_port.clone()),
                );
                bm.insert(
                    "toStep".to_string(),
                    JsonValue::String(binding.to_step.clone()),
                );
                JsonValue::Object(bm)
            })
            .collect();
        map.insert("inputs".to_string(), JsonValue::Array(inputs));
    }
    if !recipe.outputs.is_empty() {
        let outputs = recipe
            .outputs
            .iter()
            .map(|binding| {
                let mut bm = BTreeMap::new();
                bm.insert(
                    "fromPort".to_string(),
                    JsonValue::String(binding.from_port.clone()),
                );
                bm.insert(
                    "fromStep".to_string(),
                    JsonValue::String(binding.from_step.clone()),
                );
                bm.insert("name".to_string(), JsonValue::String(binding.name.clone()));
                JsonValue::Object(bm)
            })
            .collect();
        map.insert("outputs".to_string(), JsonValue::Array(outputs));
    }
    map.insert("ok".to_string(), JsonValue::Bool(true));
    let mut ref_map = BTreeMap::new();
    ref_map.insert("id".to_string(), JsonValue::String(recipe.id.clone()));
    ref_map.insert(
        "version".to_string(),
        JsonValue::String(recipe.version.clone()),
    );
    map.insert("recipe".to_string(), JsonValue::Object(ref_map));
    map.insert(
        "scientificValidation".to_string(),
        JsonValue::String(recipe.scientific_validation.clone()),
    );
    let steps = recipe
        .ordered_steps
        .iter()
        .map(|s| {
            let mut sm = BTreeMap::new();
            sm.insert("id".to_string(), JsonValue::String(s.id.clone()));
            sm.insert(
                "tool".to_string(),
                JsonValue::String(format!("{}@{}", s.tool.id, s.tool.version)),
            );
            JsonValue::Object(sm)
        })
        .collect();
    map.insert("steps".to_string(), JsonValue::Array(steps));
    map.insert(
        "topology".to_string(),
        JsonValue::String(recipe.topology().to_string()),
    );
    JsonValue::Object(map).to_canonical_string()
}

/// Assemble and write the deterministic ADR-0009 multi-sink canonical JSON bundle
/// (`{"outputs":{...},"recipe":{"id":...,"version":...},"schemaVersion":"1"}\n`).
fn write_fanout_bundle<W: Write>(
    recipe: &ValidatedRecipe,
    sink_outputs: Vec<(usize, Vec<u8>)>,
    mut writer: W,
) -> Result<(), CliError> {
    let mut outputs_map = BTreeMap::new();
    for (idx, bytes) in sink_outputs {
        let step = &recipe.ordered_steps[idx];
        let text = std::str::from_utf8(&bytes).map_err(|e| {
            CliError::io(format!(
                "fan-out sink `{}` emitted non-UTF-8 output: {e}",
                step.id
            ))
            .with_step(&step.id)
            .with_tool(step.tool.id)
        })?;
        let parsed = parse_json(text).map_err(|e| {
            CliError::io(format!(
                "fan-out sink `{}` emitted non-JSON output: {e}",
                step.id
            ))
            .with_step(&step.id)
            .with_tool(step.tool.id)
        })?;
        outputs_map.insert(step.id.clone(), parsed);
    }

    let mut recipe_map = BTreeMap::new();
    recipe_map.insert("id".to_string(), JsonValue::String(recipe.id.clone()));
    recipe_map.insert(
        "version".to_string(),
        JsonValue::String(recipe.version.clone()),
    );

    let mut root = BTreeMap::new();
    root.insert("outputs".to_string(), JsonValue::Object(outputs_map));
    root.insert("recipe".to_string(), JsonValue::Object(recipe_map));
    root.insert(
        "schemaVersion".to_string(),
        JsonValue::String("1".to_string()),
    );

    let mut encoded = JsonValue::Object(root).to_canonical_string();
    encoded.push('\n');
    writer
        .write_all(encoded.as_bytes())
        .map_err(|e| CliError::io(format!("failed to write fan-out bundle: {e}")))
}

#[cfg(not(target_arch = "wasm32"))]
enum StageReader {
    Pipe(crate::pipe::PipeReader),
    Fanout(crate::pipe::FanoutReader),
}

#[cfg(not(target_arch = "wasm32"))]
impl StageReader {
    fn saw_aborted_eof(&self) -> bool {
        match self {
            StageReader::Pipe(pr) => pr.saw_aborted_eof(),
            StageReader::Fanout(fr) => fr.saw_aborted_eof(),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::io::Read for StageReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            StageReader::Pipe(pr) => pr.read(buf),
            StageReader::Fanout(fr) => fr.read(buf),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl BufRead for StageReader {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        match self {
            StageReader::Pipe(pr) => pr.fill_buf(),
            StageReader::Fanout(fr) => fr.fill_buf(),
        }
    }

    fn consume(&mut self, amt: usize) {
        match self {
            StageReader::Pipe(pr) => pr.consume(amt),
            StageReader::Fanout(fr) => fr.consume(amt),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
enum StageWriter {
    Pipe(crate::pipe::PipeWriter),
    Fanout(crate::pipe::FanoutWriter),
    Sink(Vec<u8>),
}

#[cfg(not(target_arch = "wasm32"))]
impl StageWriter {
    fn finish(&mut self, ok: bool) -> Result<(), CliError> {
        match self {
            StageWriter::Pipe(pw) => {
                if ok {
                    pw.flush()
                        .map_err(|e| CliError::io(format!("failed to flush edge pipe: {e}")))
                } else {
                    pw.abort();
                    Ok(())
                }
            }
            StageWriter::Fanout(fw) => {
                if ok {
                    fw.flush()
                        .map_err(|e| CliError::io(format!("failed to flush fan-out pipe: {e}")))
                } else {
                    fw.abort();
                    Ok(())
                }
            }
            StageWriter::Sink(_) => Ok(()),
        }
    }

    fn into_sink_bytes(self) -> Option<Vec<u8>> {
        match self {
            StageWriter::Sink(bytes) => Some(bytes),
            StageWriter::Pipe(_) | StageWriter::Fanout(_) => None,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Write for StageWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            StageWriter::Pipe(pw) => pw.write(buf),
            StageWriter::Fanout(fw) => fw.write(buf),
            StageWriter::Sink(out) => out.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            StageWriter::Pipe(pw) => pw.flush(),
            StageWriter::Fanout(fw) => fw.flush(),
            StageWriter::Sink(out) => out.flush(),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct StageOutcome {
    result: Result<(), CliError>,
    saw_aborted_eof: bool,
    sink_bytes: Option<Vec<u8>>,
}

/// Declarative per-port ingestion contract from a tool's `dataFlow` profile (ADR-0016).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataFlowPortRole {
    StreamProbe,
    MaterializeIndex,
    MaterializeAll,
    LockstepStream,
}

/// Declarative output-to-input byte volume classification (ADR-0016).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataFlowVolumeProfile {
    Expanding,
    Preserving,
    Filtering,
    FixedSummary,
}

/// Declarative execution-only compute cost weight for wave `--threads` budgeting (ADR-0016).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataFlowComputeWeight {
    Light,
    Moderate,
    Heavy,
}

/// Edge transfer mode selected by [`plan_recipe_waves`] (ADR-0016).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecipeEdgeFlowKind {
    StageCut,
    StreamEdge,
}

/// Deterministic wave-decomposed streaming plan for a validated acyclic DAG (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeWavePlan {
    pub num_waves: usize,
    pub wave_of_step: Vec<usize>,
    pub edge_kinds: Vec<RecipeEdgeFlowKind>,
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[derive(Debug, Clone)]
struct ToolDataFlowProfile {
    input_ports: Vec<(String, DataFlowPortRole)>,
    volume_profile: DataFlowVolumeProfile,
    compute_weight: DataFlowComputeWeight,
}

fn tool_data_flow(tool: &ToolEntry) -> ToolDataFlowProfile {
    let parsed = parse_json(tool.manifest_json).expect("embedded tool manifest must parse");
    let df = parsed
        .as_object()
        .and_then(|root| root.get("documentation"))
        .and_then(JsonValue::as_object)
        .and_then(|doc| doc.get("dataFlow"))
        .and_then(JsonValue::as_object);

    let Some(df_obj) = df else {
        let fallback_ports = tool_input_ports(tool)
            .unwrap_or_default()
            .into_iter()
            .map(|(name, _)| (name, DataFlowPortRole::StreamProbe))
            .collect();
        return ToolDataFlowProfile {
            input_ports: fallback_ports,
            volume_profile: DataFlowVolumeProfile::Preserving,
            compute_weight: DataFlowComputeWeight::Moderate,
        };
    };

    let mut input_ports = Vec::new();
    if let Some(arr) = df_obj.get("inputPorts").and_then(JsonValue::as_array) {
        for item in arr {
            if let Some(obj) = item.as_object() {
                if let (Some(port), Some(role_str)) = (
                    obj.get("port").and_then(JsonValue::as_str),
                    obj.get("role").and_then(JsonValue::as_str),
                ) {
                    let role = match role_str {
                        "stream-probe" => DataFlowPortRole::StreamProbe,
                        "materialize-index" => DataFlowPortRole::MaterializeIndex,
                        "materialize-all" => DataFlowPortRole::MaterializeAll,
                        "lockstep-stream" => DataFlowPortRole::LockstepStream,
                        other => panic!("unknown dataFlow role `{other}` on {}", tool.id),
                    };
                    input_ports.push((port.to_string(), role));
                }
            }
        }
    }

    let volume_profile = match df_obj.get("volumeProfile").and_then(JsonValue::as_str) {
        Some("expanding") => DataFlowVolumeProfile::Expanding,
        Some("preserving") => DataFlowVolumeProfile::Preserving,
        Some("filtering") => DataFlowVolumeProfile::Filtering,
        Some("fixed-summary") => DataFlowVolumeProfile::FixedSummary,
        other => panic!("unknown dataFlow volumeProfile `{other:?}` on {}", tool.id),
    };

    let compute_weight = match df_obj.get("computeWeight").and_then(JsonValue::as_str) {
        Some("light") => DataFlowComputeWeight::Light,
        Some("moderate") => DataFlowComputeWeight::Moderate,
        Some("heavy") => DataFlowComputeWeight::Heavy,
        other => panic!("unknown dataFlow computeWeight `{other:?}` on {}", tool.id),
    };

    ToolDataFlowProfile {
        input_ports,
        volume_profile,
        compute_weight,
    }
}

fn port_role_for(profile: &ToolDataFlowProfile, port_name: &str) -> DataFlowPortRole {
    profile
        .input_ports
        .iter()
        .find(|(name, _)| name == port_name)
        .map_or(DataFlowPortRole::StreamProbe, |(_, role)| *role)
}

#[cfg(not(target_arch = "wasm32"))]
fn is_parallel_capable_tool(tool_id: &str) -> bool {
    matches!(
        tool_id,
        "moonwater.bam-allele-counts"
            | "moonwater.bam-chimeric"
            | "moonwater.bam-depth"
            | "moonwater.bam-filter"
            | "moonwater.bam-longread-qc"
            | "moonwater.bam-mod-pileup"
            | "moonwater.bam-redact"
            | "moonwater.bam-stats"
            | "moonwater.bam-time-slice"
            | "moonwater.bam-umi-stats"
            | "moonwater.bcf-to-vcf"
            | "moonwater.bgzf-compress"
            | "moonwater.seq-filter"
            | "moonwater.seq-kmer"
            | "moonwater.seq-qual"
            | "moonwater.seq-revcomp"
            | "moonwater.seq-stats"
            | "moonwater.seq-trim"
            | "moonwater.vcf-filter"
            | "moonwater.vcf-stats"
            | "moonwater.vcf-to-bcf"
    )
}

/// Decompose a validated acyclic recipe DAG into sequential `StageCut` waves and
/// concurrent intra-wave streaming trees (`StreamEdge`), satisfying all five
/// `ValidWavePlan` invariants proven in `formal/lean/Moonwater/RecipeDag.lean`.
pub fn plan_recipe_waves(recipe: &ValidatedRecipe) -> RecipeWavePlan {
    let n = recipe.ordered_steps.len();
    let profiles: Vec<ToolDataFlowProfile> = recipe
        .ordered_steps
        .iter()
        .map(|s| tool_data_flow(s.tool))
        .collect();

    let mut incoming_by_step: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut outgoing_by_step: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (e_idx, edge) in recipe.edges.iter().enumerate() {
        incoming_by_step[edge.to_step].push(e_idx);
        outgoing_by_step[edge.from_step].push(e_idx);
    }

    // Step 1: Tentatively mark at most one incoming edge per step as StreamEdge
    // when its target port declares role `stream-probe`.
    let mut edge_kinds = vec![RecipeEdgeFlowKind::StageCut; recipe.edges.len()];
    for to_idx in 0..n {
        let mut chosen_stream = false;
        for &e_idx in &incoming_by_step[to_idx] {
            let edge = &recipe.edges[e_idx];
            if !chosen_stream
                && port_role_for(&profiles[to_idx], &edge.to_port) == DataFlowPortRole::StreamProbe
            {
                edge_kinds[e_idx] = RecipeEdgeFlowKind::StreamEdge;
                chosen_stream = true;
            }
        }
    }

    // Step 2: Fixed-point wave assignment + mixed-output normalization + demand pull.
    let mut wave_of_step = vec![0usize; n];
    for _pass in 0..=recipe.edges.len() {
        // Every producer feeding any StageCut edge cuts all its outgoing edges so each
        // step writes either into a bounded intra-wave pipe/fanout OR into a materialized Arc.
        let mut mixed_demoted = false;
        for out_edges in &outgoing_by_step {
            let has_cut = out_edges
                .iter()
                .any(|&ei| edge_kinds[ei] == RecipeEdgeFlowKind::StageCut);
            let has_stream = out_edges
                .iter()
                .any(|&ei| edge_kinds[ei] == RecipeEdgeFlowKind::StreamEdge);
            if has_cut && has_stream {
                for &ei in out_edges {
                    edge_kinds[ei] = RecipeEdgeFlowKind::StageCut;
                }
                mixed_demoted = true;
            }
        }

        // Forward topological longest-StageCut-path depth.
        wave_of_step.fill(0);
        for step_idx in 0..n {
            let mut w = 0usize;
            for &e_idx in &incoming_by_step[step_idx] {
                let parent_w = wave_of_step[recipe.edges[e_idx].from_step];
                match edge_kinds[e_idx] {
                    RecipeEdgeFlowKind::StageCut => w = w.max(parent_w + 1),
                    RecipeEdgeFlowKind::StreamEdge => w = w.max(parent_w),
                }
            }
            wave_of_step[step_idx] = w;
        }

        // Demand-driven pull alignment: pure-streaming producers pull up to match their
        // earliest downstream StreamEdge consumer so heavy readers start inside target waves.
        for u in (0..n).rev() {
            let out_edges = &outgoing_by_step[u];
            if !out_edges.is_empty()
                && out_edges
                    .iter()
                    .all(|&ei| edge_kinds[ei] == RecipeEdgeFlowKind::StreamEdge)
            {
                let min_child_wave = out_edges
                    .iter()
                    .map(|&ei| wave_of_step[recipe.edges[ei].to_step])
                    .min()
                    .unwrap_or(wave_of_step[u]);
                if min_child_wave > wave_of_step[u] {
                    wave_of_step[u] = min_child_wave;
                }
            }
        }

        // Verify wave convexity: any StreamEdge straddling waves (e.g., diamond branch)
        // must become a StageCut before the next pass.
        let mut cross_wave_demoted = false;
        for (e_idx, edge) in recipe.edges.iter().enumerate() {
            if edge_kinds[e_idx] == RecipeEdgeFlowKind::StreamEdge
                && wave_of_step[edge.from_step] != wave_of_step[edge.to_step]
            {
                edge_kinds[e_idx] = RecipeEdgeFlowKind::StageCut;
                cross_wave_demoted = true;
            }
        }

        if !mixed_demoted && !cross_wave_demoted {
            break;
        }
    }

    let num_waves = wave_of_step.iter().copied().max().map_or(0, |m| m + 1);

    // Assert ValidWavePlan Lean 4 invariants (ADR-0016).
    for &w in &wave_of_step {
        assert!(w < num_waves, "wave index out of bounds");
    }
    for (e_idx, edge) in recipe.edges.iter().enumerate() {
        match edge_kinds[e_idx] {
            RecipeEdgeFlowKind::StageCut => {
                assert!(
                    wave_of_step[edge.from_step] < wave_of_step[edge.to_step],
                    "stageCut edge must advance to a strictly later wave"
                );
            }
            RecipeEdgeFlowKind::StreamEdge => {
                assert_eq!(
                    wave_of_step[edge.from_step], wave_of_step[edge.to_step],
                    "streamEdge must stay inside one wave"
                );
            }
        }
    }
    for in_edges in &incoming_by_step {
        let stream_in = in_edges
            .iter()
            .filter(|&&ei| edge_kinds[ei] == RecipeEdgeFlowKind::StreamEdge)
            .count();
        assert!(stream_in <= 1, "no step may receive >1 incoming streamEdge");
    }

    RecipeWavePlan {
        num_waves,
        wave_of_step,
        edge_kinds,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_step_pipe_params(
    producer: &ToolEntry,
    stream_children: &[&ToolEntry],
    base_chunk_bytes: usize,
    base_max_chunks: usize,
) -> (usize, usize) {
    if base_chunk_bytes != crate::pipe::DEFAULT_PIPE_CHUNK_BYTES
        || base_max_chunks != crate::pipe::DEFAULT_PIPE_CAPACITY_CHUNKS
    {
        return (base_chunk_bytes, base_max_chunks);
    }

    let prod_profile = tool_data_flow(producer);
    let child_has_heavy = stream_children
        .iter()
        .any(|c| tool_data_flow(c).compute_weight == DataFlowComputeWeight::Heavy);

    if stream_children.len() >= 2 && child_has_heavy {
        (64 * 1024, 64)
    } else if prod_profile.volume_profile == DataFlowVolumeProfile::Expanding
        || producer.id == "moonwater.bam-mod-pileup"
    {
        (128 * 1024, 16)
    } else if stream_children.len() == 1
        && prod_profile.volume_profile == DataFlowVolumeProfile::Filtering
    {
        (32 * 1024, 32)
    } else {
        (base_chunk_bytes, base_max_chunks)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn partition_wave_threads(total_threads: usize, steps: &[&ToolEntry]) -> Vec<usize> {
    if steps.len() <= 1 || total_threads <= 1 {
        return vec![total_threads.max(1); steps.len()];
    }
    let mut parallel_indices = Vec::new();
    let mut weights = Vec::new();
    for (idx, step) in steps.iter().enumerate() {
        if is_parallel_capable_tool(step.id) {
            let w = match tool_data_flow(step).compute_weight {
                DataFlowComputeWeight::Light => 1usize,
                DataFlowComputeWeight::Moderate => 2usize,
                DataFlowComputeWeight::Heavy => 4usize,
            };
            parallel_indices.push(idx);
            weights.push(w);
        }
    }
    if parallel_indices.len() <= 1 {
        return vec![total_threads.max(1); steps.len()];
    }

    let mut alloc = vec![1usize; steps.len()];
    let p_count = parallel_indices.len();
    if total_threads <= p_count {
        return alloc;
    }
    let extra = total_threads - p_count;
    let total_weight: usize = weights.iter().sum();

    let mut rem_entries: Vec<(usize, usize, usize)> = Vec::with_capacity(p_count);
    let mut assigned = 0usize;
    for (&step_pos, &w) in parallel_indices.iter().zip(&weights) {
        let base_add = (extra * w) / total_weight;
        let rem = (extra * w) % total_weight;
        alloc[step_pos] += base_add;
        assigned += base_add;
        rem_entries.push((rem, w, step_pos));
    }
    // Deterministic largest-remainder tie break: higher remainder, then higher weight, then earlier index.
    rem_entries.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    for &(_, _, step_pos) in rem_entries.iter().take(extra - assigned) {
        alloc[step_pos] += 1;
    }
    alloc
}

#[cfg(not(target_arch = "wasm32"))]
struct TrackedStageReader {
    inner: StageReader,
    saw_aborted: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TrackedStageReader {
    fn drop(&mut self) {
        if self.inner.saw_aborted_eof() {
            self.saw_aborted
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::io::Read for TrackedStageReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl BufRead for TrackedStageReader {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.inner.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        self.inner.consume(amt);
    }
}

fn acquire_ext_reader(
    ext_name: &str,
    input_readers: &mut BTreeMap<String, Box<dyn BufRead + Send>>,
    remaining_ext: &mut HashMap<&str, usize>,
    ext_bufs: &mut HashMap<String, Arc<[u8]>>,
    limits: &ExecLimits,
) -> Result<Box<dyn BufRead + Send>, CliError> {
    let rem = remaining_ext
        .get_mut(ext_name)
        .expect("validated external consumer count");
    if *rem == 1 && !ext_bufs.contains_key(ext_name) {
        *rem = 0;
        return Ok(input_readers
            .remove(ext_name)
            .expect("validated external recipe input"));
    }
    if !ext_bufs.contains_key(ext_name) {
        let mut raw = input_readers
            .remove(ext_name)
            .expect("validated external recipe input");
        let cap = (limits.max_input_bytes as u64).saturating_add(1);
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(&mut raw, cap), &mut buf).map_err(
            |e| {
                CliError::io(format!("failed to read recipe input `{ext_name}`: {e}"))
                    .with_port(ext_name)
            },
        )?;
        if buf.len() > limits.max_input_bytes {
            return Err(CliError::limit(
                "input_too_large",
                format!(
                    "fanned-out recipe input `{ext_name}` exceeds max_input_bytes ({})",
                    limits.max_input_bytes
                ),
            )
            .with_port(ext_name));
        }
        ext_bufs.insert(ext_name.to_string(), Arc::from(buf));
    }
    let shared = Arc::clone(&ext_bufs[ext_name]);
    *rem -= 1;
    if *rem == 0 {
        ext_bufs.remove(ext_name);
    }
    Ok(Box::new(Cursor::new(shared)))
}

#[cfg(not(target_arch = "wasm32"))]
enum ComponentStepInput<R: BufRead + Send> {
    SingleRoot(R),
    StepPorts {
        static_readers: BTreeMap<String, Box<dyn BufRead + Send>>,
        stream_port: Option<String>,
        stream_reader: Option<StageReader>,
        single_ext_port_name: Option<String>,
    },
}

#[cfg(not(target_arch = "wasm32"))]
fn run_component_step<R: BufRead + Send, W2: Write>(
    step: &ValidatedStep,
    input: ComponentStepInput<R>,
    declared_port_count: usize,
    writer: &mut W2,
    step_limits: &ExecLimits,
) -> (Result<(), CliError>, bool) {
    match input {
        ComponentStepInput::SingleRoot(mut reader) => {
            let res = run_tool(
                step.tool,
                step.config_canonical.as_bytes(),
                &mut reader,
                writer,
                step_limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            });
            (res, false)
        }
        ComponentStepInput::StepPorts {
            mut static_readers,
            stream_port,
            stream_reader,
            single_ext_port_name,
        } => {
            if declared_port_count == 1 {
                if let Some(mut sr) = stream_reader {
                    let res = run_tool(
                        step.tool,
                        step.config_canonical.as_bytes(),
                        &mut sr,
                        writer,
                        step_limits,
                    )
                    .map_err(|e| {
                        e.with_step_if_none(&step.id)
                            .with_tool_if_none(step.tool.id)
                    });
                    let saw_aborted = sr.saw_aborted_eof();
                    if res.is_ok() {
                        let _ = std::io::copy(&mut sr, &mut std::io::sink());
                    }
                    drop(sr);
                    return (res, saw_aborted);
                }
                let (port_key, mut reader) = static_readers
                    .into_iter()
                    .next()
                    .expect("single-port step must have static reader");
                let res = run_tool(
                    step.tool,
                    step.config_canonical.as_bytes(),
                    &mut reader,
                    writer,
                    step_limits,
                )
                .map_err(|e| {
                    let e = e
                        .with_step_if_none(&step.id)
                        .with_tool_if_none(step.tool.id);
                    if single_ext_port_name.is_some() {
                        e.with_port_if_none(&port_key)
                    } else {
                        e
                    }
                });
                if res.is_ok() && single_ext_port_name.is_some() {
                    let _ = std::io::copy(&mut reader, &mut std::io::sink());
                }
                return (res, false);
            }

            let aborted_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
            if let (Some(port_name), Some(sr)) = (stream_port, stream_reader) {
                static_readers.insert(
                    port_name,
                    Box::new(TrackedStageReader {
                        inner: sr,
                        saw_aborted: Arc::clone(&aborted_flag),
                    }),
                );
            }
            let res = run_tool_multi(
                step.tool,
                step.config_canonical.as_bytes(),
                &mut static_readers,
                writer,
                step_limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            });
            if res.is_ok() {
                for r in static_readers.values_mut() {
                    let _ = std::io::copy(r, &mut std::io::sink());
                }
            }
            drop(static_readers);
            (res, aborted_flag.load(std::sync::atomic::Ordering::Acquire))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn execute_recipe_waves_native<R: BufRead + Send, W: Write>(
    recipe: &ValidatedRecipe,
    mut single_root_reader: Option<R>,
    mut ext_readers: Option<&mut BTreeMap<String, Box<dyn BufRead + Send>>>,
    mut writer: W,
    limits: &ExecLimits,
    base_chunk_bytes: usize,
    base_max_chunks: usize,
) -> Result<(), CliError> {
    let n = recipe.ordered_steps.len();
    let wave_plan = plan_recipe_waves(recipe);
    let sinks = recipe.sink_indices();
    let single_sink = (sinks.len() == 1).then(|| sinks[0]);

    let step_idx_by_id: HashMap<&str, usize> = recipe
        .ordered_steps
        .iter()
        .enumerate()
        .map(|(idx, step)| (step.id.as_str(), idx))
        .collect();

    // Index incoming StageCut edges, StreamEdges, and StreamEdge children per step.
    let mut stage_cut_in: Vec<Vec<(usize, &str)>> = vec![Vec::new(); n];
    let mut stream_in: Vec<Option<(usize, &str)>> = vec![None; n];
    let mut stream_children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut remaining_stage_cut_consumers: Vec<usize> = vec![0; n];

    for (edge, &kind) in recipe.edges.iter().zip(&wave_plan.edge_kinds) {
        match kind {
            RecipeEdgeFlowKind::StageCut => {
                stage_cut_in[edge.to_step].push((edge.from_step, edge.to_port.as_str()));
                remaining_stage_cut_consumers[edge.from_step] += 1;
            }
            RecipeEdgeFlowKind::StreamEdge => {
                stream_in[edge.to_step] = Some((edge.from_step, edge.to_port.as_str()));
                stream_children[edge.from_step].push(edge.to_step);
            }
        }
    }
    for kids in &mut stream_children {
        kids.sort_unstable();
    }

    let mut external_bindings: Vec<Vec<(&str, &str)>> = vec![Vec::new(); n];
    let mut remaining_ext_consumers: HashMap<&str, usize> = HashMap::new();
    for binding in &recipe.inputs {
        let step_idx = step_idx_by_id[binding.to_step.as_str()];
        external_bindings[step_idx].push((binding.name.as_str(), binding.to_port.as_str()));
        *remaining_ext_consumers
            .entry(binding.name.as_str())
            .or_insert(0) += 1;
    }
    let mut ext_buffers: HashMap<String, Arc<[u8]>> = HashMap::new();

    let mut stage_cut_buffers: Vec<Option<Arc<[u8]>>> = vec![None; n];
    let mut sink_outputs: Vec<(usize, Vec<u8>)> = Vec::new();
    let declared_ports_by_step: Vec<usize> = recipe
        .ordered_steps
        .iter()
        .map(|s| Ok(tool_input_ports(s.tool)?.len()))
        .collect::<Result<Vec<_>, CliError>>()?;

    // Identify external input ports consumed by >=2 terminal singleton sinks.
    // Rather than buffering the entire input (e.g. a multi-GB BAM) into
    // `ext_buffers` and running each sink sequentially, align those sinks to
    // the latest wave among them and stream the external port once through
    // `bounded_fanout` to all consumers concurrently.
    struct ExtFanoutGroup<'a> {
        ext_name: String,
        aligned_wave: usize,
        consumers: Vec<(usize, &'a str)>,
    }
    let mut ext_fanout_groups: Vec<ExtFanoutGroup<'_>> = Vec::new();
    let mut ext_fanout_member = vec![false; n];
    if ext_readers.is_some() {
        let mut consumers_by_ext: BTreeMap<&str, Vec<(usize, &str)>> = BTreeMap::new();
        for (idx, bindings) in external_bindings.iter().enumerate() {
            for &(ext_name, to_port) in bindings {
                consumers_by_ext
                    .entry(ext_name)
                    .or_default()
                    .push((idx, to_port));
            }
        }
        for (ext_name, consumers) in consumers_by_ext {
            if consumers.len() < 2 {
                continue;
            }
            let mut seen_steps = std::collections::HashSet::with_capacity(consumers.len());
            let eligible = consumers.iter().all(|&(idx, _)| {
                seen_steps.insert(idx)
                    && !ext_fanout_member[idx]
                    && stream_in[idx].is_none()
                    && stream_children[idx].is_empty()
                    && recipe.children[idx].is_empty()
            });
            if !eligible {
                continue;
            }
            let aligned_wave = consumers
                .iter()
                .map(|&(idx, _)| wave_plan.wave_of_step[idx])
                .max()
                .unwrap_or(0);
            for &(idx, _) in &consumers {
                ext_fanout_member[idx] = true;
            }
            ext_fanout_groups.push(ExtFanoutGroup {
                ext_name: ext_name.to_string(),
                aligned_wave,
                consumers,
            });
        }
    }

    for wave_idx in 0..wave_plan.num_waves {
        let wave_steps: Vec<usize> = (0..n)
            .filter(|&idx| wave_plan.wave_of_step[idx] == wave_idx && !ext_fanout_member[idx])
            .collect();
        let mut visited = vec![false; n];

        for &root_idx in &wave_steps {
            if visited[root_idx] {
                continue;
            }
            // Collect connected streaming tree component starting at `root_idx`.
            let mut comp_steps = Vec::new();
            let mut stack = vec![root_idx];
            while let Some(curr) = stack.pop() {
                if visited[curr] {
                    continue;
                }
                visited[curr] = true;
                comp_steps.push(curr);
                for &kid in &stream_children[curr] {
                    stack.push(kid);
                }
            }
            comp_steps.sort_unstable();
            let k_comp = comp_steps.len();

            if k_comp == 1 {
                let idx = comp_steps[0];
                let step = &recipe.ordered_steps[idx];
                let is_direct_sink = single_sink == Some(idx);

                let step_input = if !recipe.has_explicit_inputs() && idx == 0 {
                    ComponentStepInput::SingleRoot(
                        single_root_reader
                            .take()
                            .expect("single-input root reader must be available once"),
                    )
                } else {
                    let mut static_readers: BTreeMap<String, Box<dyn BufRead + Send>> =
                        BTreeMap::new();
                    let mut single_ext_port_name = None;
                    if let Some(ref mut raw_ext) = ext_readers {
                        for &(ext_name, to_port) in &external_bindings[idx] {
                            let r = acquire_ext_reader(
                                ext_name,
                                raw_ext,
                                &mut remaining_ext_consumers,
                                &mut ext_buffers,
                                limits,
                            )?;
                            if declared_ports_by_step[idx] == 1 {
                                single_ext_port_name = Some(ext_name.to_string());
                                static_readers.insert(ext_name.to_string(), r);
                            } else {
                                static_readers.insert(to_port.to_string(), r);
                            }
                        }
                    }
                    for &(from_idx, to_port) in &stage_cut_in[idx] {
                        let buf = stage_cut_buffers[from_idx]
                            .as_ref()
                            .expect("StageCut upstream buffer populated in prior wave");
                        static_readers
                            .insert(to_port.to_string(), Box::new(Cursor::new(Arc::clone(buf))));
                        remaining_stage_cut_consumers[from_idx] -= 1;
                        if remaining_stage_cut_consumers[from_idx] == 0 {
                            stage_cut_buffers[from_idx] = None;
                        }
                    }
                    ComponentStepInput::StepPorts {
                        static_readers,
                        stream_port: None,
                        stream_reader: None,
                        single_ext_port_name,
                    }
                };

                if is_direct_sink {
                    let (res, _) = run_component_step(
                        step,
                        step_input,
                        declared_ports_by_step[idx],
                        &mut writer,
                        limits,
                    );
                    res?;
                    writer
                        .flush()
                        .map_err(|e| CliError::io(format!("failed to flush output: {e}")))?;
                    return Ok(());
                }

                let mut out_buf = Vec::new();
                let (res, _) = run_component_step(
                    step,
                    step_input,
                    declared_ports_by_step[idx],
                    &mut out_buf,
                    limits,
                );
                res?;
                if recipe.children[idx].is_empty() {
                    sink_outputs.push((idx, out_buf));
                } else {
                    stage_cut_buffers[idx] = Some(Arc::from(out_buf));
                }
                continue;
            }

            // Multi-step intra-wave streaming tree component (k_comp >= 2).
            let mut local_of: HashMap<usize, usize> = HashMap::with_capacity(k_comp);
            for (pos, &idx) in comp_steps.iter().enumerate() {
                local_of.insert(idx, pos);
            }
            let comp_tool_entries: Vec<&ToolEntry> = comp_steps
                .iter()
                .map(|&idx| recipe.ordered_steps[idx].tool)
                .collect();
            let thread_budgets = partition_wave_threads(limits.threads, &comp_tool_entries);
            let direct_sink_pos = single_sink.and_then(|s_idx| local_of.get(&s_idx).copied());
            let calling_pos = direct_sink_pos.unwrap_or(0);

            let mut local_readers: Vec<Option<StageReader>> = (0..k_comp).map(|_| None).collect();
            let mut local_writers: Vec<Option<StageWriter>> = (0..k_comp).map(|_| None).collect();
            let mut outgoing_flags: Vec<Vec<crate::pipe::PipeCloseFlag>> = vec![Vec::new(); k_comp];

            for (pos, &idx) in comp_steps.iter().enumerate() {
                let kids = &stream_children[idx];
                match kids.len() {
                    0 => {
                        if direct_sink_pos != Some(pos) {
                            local_writers[pos] = Some(StageWriter::Sink(Vec::new()));
                        }
                    }
                    1 => {
                        let kid_idx = kids[0];
                        let (c_bytes, c_max) = resolve_step_pipe_params(
                            recipe.ordered_steps[idx].tool,
                            &[recipe.ordered_steps[kid_idx].tool],
                            base_chunk_bytes,
                            base_max_chunks,
                        );
                        let (pw, pr, flag) = crate::pipe::bounded_pipe(c_bytes, c_max);
                        local_writers[pos] = Some(StageWriter::Pipe(pw));
                        local_readers[local_of[&kid_idx]] = Some(StageReader::Pipe(pr));
                        outgoing_flags[pos] = vec![flag];
                    }
                    k => {
                        let kid_tools: Vec<&ToolEntry> = kids
                            .iter()
                            .map(|&k_idx| recipe.ordered_steps[k_idx].tool)
                            .collect();
                        let (c_bytes, c_max) = resolve_step_pipe_params(
                            recipe.ordered_steps[idx].tool,
                            &kid_tools,
                            base_chunk_bytes,
                            base_max_chunks,
                        );
                        let (fw, readers, flags) = crate::pipe::bounded_fanout(k, c_bytes, c_max);
                        local_writers[pos] = Some(StageWriter::Fanout(fw));
                        for (&kid_idx, fr) in kids.iter().zip(readers) {
                            local_readers[local_of[&kid_idx]] = Some(StageReader::Fanout(fr));
                        }
                        outgoing_flags[pos] = flags;
                    }
                }
            }

            // Prepare per-step non-stream inputs on the calling thread before scoping.
            let mut prepared_inputs: Vec<Option<ComponentStepInput<R>>> =
                Vec::with_capacity(k_comp);
            for (pos, &idx) in comp_steps.iter().enumerate() {
                if !recipe.has_explicit_inputs() && idx == 0 {
                    prepared_inputs.push(Some(ComponentStepInput::SingleRoot(
                        single_root_reader
                            .take()
                            .expect("single-input root reader must be available once"),
                    )));
                    continue;
                }
                let mut static_readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
                let mut single_ext_port_name = None;
                if let Some(ref mut raw_ext) = ext_readers {
                    for &(ext_name, to_port) in &external_bindings[idx] {
                        let r = acquire_ext_reader(
                            ext_name,
                            raw_ext,
                            &mut remaining_ext_consumers,
                            &mut ext_buffers,
                            limits,
                        )?;
                        if declared_ports_by_step[idx] == 1 {
                            single_ext_port_name = Some(ext_name.to_string());
                            static_readers.insert(ext_name.to_string(), r);
                        } else {
                            static_readers.insert(to_port.to_string(), r);
                        }
                    }
                }
                for &(from_idx, to_port) in &stage_cut_in[idx] {
                    let buf = stage_cut_buffers[from_idx]
                        .as_ref()
                        .expect("StageCut upstream buffer populated in prior wave");
                    static_readers
                        .insert(to_port.to_string(), Box::new(Cursor::new(Arc::clone(buf))));
                    remaining_stage_cut_consumers[from_idx] -= 1;
                    if remaining_stage_cut_consumers[from_idx] == 0 {
                        stage_cut_buffers[from_idx] = None;
                    }
                }
                let stream_port = stream_in[idx].map(|(_, p)| p.to_string());
                let stream_reader = local_readers[pos].take();
                prepared_inputs.push(Some(ComponentStepInput::StepPorts {
                    static_readers,
                    stream_port,
                    stream_reader,
                    single_ext_port_name,
                }));
            }

            let outcomes: Vec<StageOutcome> = std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(k_comp.saturating_sub(1));

                for pos in 0..k_comp {
                    if pos == calling_pos {
                        continue;
                    }
                    let idx = comp_steps[pos];
                    let step = &recipe.ordered_steps[idx];
                    let decl_ports = declared_ports_by_step[idx];
                    let step_input = prepared_inputs[pos].take().expect("prepared step input");
                    let mut sw = local_writers[pos].take().expect("stage writer");
                    let step_limits = ExecLimits {
                        threads: thread_budgets[pos],
                        ..*limits
                    };

                    handles.push((
                        pos,
                        scope.spawn(move || {
                            let (res, saw_aborted_eof) = run_component_step(
                                step,
                                step_input,
                                decl_ports,
                                &mut sw,
                                &step_limits,
                            );
                            let flush_res = sw.finish(res.is_ok()).map_err(|e| {
                                e.with_step_if_none(&step.id)
                                    .with_tool_if_none(step.tool.id)
                            });
                            let sink_bytes = sw.into_sink_bytes();
                            StageOutcome {
                                result: res.and(flush_res),
                                saw_aborted_eof,
                                sink_bytes,
                            }
                        }),
                    ));
                }

                // Calling thread executes `calling_pos`.
                let c_idx = comp_steps[calling_pos];
                let c_step = &recipe.ordered_steps[c_idx];
                let c_decl_ports = declared_ports_by_step[c_idx];
                let c_input = prepared_inputs[calling_pos]
                    .take()
                    .expect("calling step input");
                let c_limits = ExecLimits {
                    threads: thread_budgets[calling_pos],
                    ..*limits
                };
                let calling_outcome = if direct_sink_pos == Some(calling_pos) {
                    let (res, saw_aborted_eof) =
                        run_component_step(c_step, c_input, c_decl_ports, &mut writer, &c_limits);
                    let flush_res = if res.is_ok() {
                        writer.flush().map_err(|e| {
                            CliError::io(format!("failed to flush output: {e}"))
                                .with_step(&c_step.id)
                                .with_tool(c_step.tool.id)
                        })
                    } else {
                        Ok(())
                    };
                    StageOutcome {
                        result: res.and(flush_res),
                        saw_aborted_eof,
                        sink_bytes: None,
                    }
                } else {
                    let mut sw = local_writers[calling_pos].take().expect("calling writer");
                    let (res, saw_aborted_eof) =
                        run_component_step(c_step, c_input, c_decl_ports, &mut sw, &c_limits);
                    let flush_res = sw.finish(res.is_ok()).map_err(|e| {
                        e.with_step_if_none(&c_step.id)
                            .with_tool_if_none(c_step.tool.id)
                    });
                    let sink_bytes = sw.into_sink_bytes();
                    StageOutcome {
                        result: res.and(flush_res),
                        saw_aborted_eof,
                        sink_bytes,
                    }
                };

                let mut ordered: Vec<Option<StageOutcome>> = (0..k_comp).map(|_| None).collect();
                ordered[calling_pos] = Some(calling_outcome);
                for (pos, handle) in handles {
                    let outcome = match handle.join() {
                        Ok(o) => o,
                        Err(_) => StageOutcome {
                            result: Err(CliError::io(
                                "internal recipe stage thread panicked unexpectedly",
                            )),
                            saw_aborted_eof: false,
                            sink_bytes: None,
                        },
                    };
                    ordered[pos] = Some(outcome);
                }
                ordered
                    .into_iter()
                    .map(|opt| opt.expect("every component stage produced an outcome"))
                    .collect()
            });

            let comp_sinks = select_tree_outputs(outcomes, &outgoing_flags)?;
            if direct_sink_pos.is_some() {
                return Ok(());
            }
            for (pos, bytes) in comp_sinks {
                let idx = comp_steps[pos];
                if recipe.children[idx].is_empty() {
                    sink_outputs.push((idx, bytes));
                } else {
                    stage_cut_buffers[idx] = Some(Arc::from(bytes));
                }
            }
        }

        // Execute any external-port fan-out groups aligned to this wave,
        // streaming the external input once through `bounded_fanout` to all
        // terminal sinks concurrently without materializing the input in RAM.
        for ExtFanoutGroup {
            ext_name,
            aligned_wave,
            consumers,
        } in &ext_fanout_groups
        {
            if *aligned_wave != wave_idx {
                continue;
            }
            let mut raw_ext_reader = ext_readers
                .as_mut()
                .expect("external readers present for ext fan-out group")
                .remove(ext_name.as_str())
                .expect("validated external recipe input");
            if let Some(rem) = remaining_ext_consumers.get_mut(ext_name.as_str()) {
                *rem = 0;
            }

            let k = consumers.len();
            let (mut fw, fanout_readers, _flags) =
                crate::pipe::bounded_fanout(k, base_chunk_bytes, base_max_chunks);
            let consumer_tools: Vec<&ToolEntry> = consumers
                .iter()
                .map(|&(idx, _)| recipe.ordered_steps[idx].tool)
                .collect();
            let thread_budgets = partition_wave_threads(limits.threads, &consumer_tools);

            let mut prepared_inputs: Vec<ComponentStepInput<R>> = Vec::with_capacity(k);
            for (&(idx, fanout_port), fr) in consumers.iter().zip(fanout_readers) {
                let mut static_readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
                if let Some(ref mut raw_ext) = ext_readers {
                    for &(other_ext, to_port) in &external_bindings[idx] {
                        if other_ext == ext_name.as_str() {
                            continue;
                        }
                        let r = acquire_ext_reader(
                            other_ext,
                            raw_ext,
                            &mut remaining_ext_consumers,
                            &mut ext_buffers,
                            limits,
                        )?;
                        static_readers.insert(to_port.to_string(), r);
                    }
                }
                for &(from_idx, to_port) in &stage_cut_in[idx] {
                    let buf = stage_cut_buffers[from_idx]
                        .as_ref()
                        .expect("StageCut upstream buffer populated in prior wave");
                    static_readers
                        .insert(to_port.to_string(), Box::new(Cursor::new(Arc::clone(buf))));
                    remaining_stage_cut_consumers[from_idx] -= 1;
                    if remaining_stage_cut_consumers[from_idx] == 0 {
                        stage_cut_buffers[from_idx] = None;
                    }
                }
                prepared_inputs.push(ComponentStepInput::StepPorts {
                    static_readers,
                    stream_port: Some(fanout_port.to_string()),
                    stream_reader: Some(StageReader::Fanout(fr)),
                    single_ext_port_name: (declared_ports_by_step[idx] == 1)
                        .then(|| ext_name.clone()),
                });
            }

            let (pump_err, outcomes) = std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(k);
                for (pos, (&(idx, _), step_input)) in
                    consumers.iter().zip(prepared_inputs).enumerate()
                {
                    let step = &recipe.ordered_steps[idx];
                    let decl_ports = declared_ports_by_step[idx];
                    let step_limits = ExecLimits {
                        threads: thread_budgets[pos],
                        ..*limits
                    };
                    handles.push((
                        idx,
                        scope.spawn(move || {
                            let mut out_buf = Vec::new();
                            let (res, saw_aborted_eof) = run_component_step(
                                step,
                                step_input,
                                decl_ports,
                                &mut out_buf,
                                &step_limits,
                            );
                            (res, saw_aborted_eof, out_buf)
                        }),
                    ));
                }

                // Pump external input once into `FanoutWriter` on the calling thread.
                let mut pump_err: Option<CliError> = None;
                let mut copy_buf = vec![0u8; base_chunk_bytes.max(1)];
                loop {
                    match std::io::Read::read(&mut raw_ext_reader, &mut copy_buf) {
                        Ok(0) => {
                            let _ = fw.flush();
                            break;
                        }
                        Ok(n_read) => {
                            if fw.write_all(&copy_buf[..n_read]).is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            fw.abort();
                            pump_err = Some(
                                CliError::io(format!(
                                    "failed to read recipe input `{ext_name}`: {e}"
                                ))
                                .with_port(ext_name),
                            );
                            break;
                        }
                    }
                }
                drop(fw);

                let mut joined = Vec::with_capacity(k);
                for (idx, handle) in handles {
                    let outcome = match handle.join() {
                        Ok(o) => o,
                        Err(_) => (
                            Err(CliError::io(
                                "internal recipe stage thread panicked unexpectedly",
                            )),
                            false,
                            Vec::new(),
                        ),
                    };
                    joined.push((idx, outcome));
                }
                (pump_err, joined)
            });

            // Deterministic error selection: prefer the first consumer error
            // that was not caused by upstream abort, then any pump read error,
            // then any remaining consumer error.
            let mut primary_err: Option<CliError> = None;
            let mut fallback_err: Option<CliError> = None;
            let mut ready_outputs: Vec<(usize, Vec<u8>)> = Vec::with_capacity(k);
            for (idx, (res, saw_aborted_eof, out_buf)) in outcomes {
                match res {
                    Ok(()) => ready_outputs.push((idx, out_buf)),
                    Err(e) => {
                        let e = if declared_ports_by_step[idx] == 1 {
                            e.with_port_if_none(ext_name)
                        } else {
                            e
                        };
                        if !saw_aborted_eof && primary_err.is_none() {
                            primary_err = Some(e);
                        } else if fallback_err.is_none() {
                            fallback_err = Some(e);
                        }
                    }
                }
            }
            if let Some(e) = primary_err {
                return Err(e);
            }
            if let Some(e) = pump_err {
                return Err(e);
            }
            if let Some(e) = fallback_err {
                return Err(e);
            }
            sink_outputs.extend(ready_outputs);
        }
    }

    write_fanout_bundle(recipe, sink_outputs, writer)
}

/// Execute a validated linear or single-root fan-out recipe in-process from
/// `reader` to `writer`.
///
/// On native targets, multi-step recipes run stages concurrently across bounded
/// edge pipes (`bounded_pipe`) and zero-copy 1-to-N fan-out edges
/// (`bounded_fanout`) sized by placement-aware `dataFlow` profiles (ADR-0005,
/// ADR-0009, ADR-0016). On single-threaded `wasm32` targets, falls back to
/// [`run_recipe_buffered`] with bit-for-bit identical scientific output.
pub fn run_recipe<R: BufRead + Send, W: Write>(
    recipe: &ValidatedRecipe,
    reader: R,
    writer: W,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    run_recipe_with_pipe(
        recipe,
        reader,
        writer,
        limits,
        crate::pipe::DEFAULT_PIPE_CHUNK_BYTES,
        crate::pipe::DEFAULT_PIPE_CAPACITY_CHUNKS,
    )
}

/// Execute a validated linear, fan-out, or single-root diamond DAG recipe using
/// placement-aware wave decomposition and bounded edge-pipe sizing
/// (`chunk_bytes` × `max_chunks` baseline or explicit test overrides on native;
/// staged topological evaluation on `wasm32`).
pub fn run_recipe_with_pipe<R: BufRead + Send, W: Write>(
    recipe: &ValidatedRecipe,
    reader: R,
    writer: W,
    limits: &ExecLimits,
    chunk_bytes: usize,
    max_chunks: usize,
) -> Result<(), CliError> {
    if limits.threads == 0 {
        return Err(CliError::config("threads must be >= 1"));
    }
    if recipe.has_explicit_inputs() {
        return Err(CliError::usage(
            "recipe declares named `inputs`; use `--input-port <name>=<PATH>` (`run_recipe_multi`)",
        ));
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        if recipe.has_fan_in() {
            return execute_recipe_waves_native(
                recipe,
                Some(reader),
                None,
                writer,
                limits,
                chunk_bytes,
                max_chunks,
            );
        }

        if recipe.ordered_steps.len() == 1 {
            let step = &recipe.ordered_steps[0];
            return run_tool(
                step.tool,
                step.config_canonical.as_bytes(),
                reader,
                writer,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            });
        }

        let all_tools: Vec<&ToolEntry> = recipe.ordered_steps.iter().map(|s| s.tool).collect();
        let thread_budgets = partition_wave_threads(limits.threads, &all_tools);

        if recipe.is_linear() {
            let n = recipe.ordered_steps.len();
            let mut pipe_writers = Vec::with_capacity(n - 1);
            let mut pipe_readers = Vec::with_capacity(n - 1);
            let mut close_flags = Vec::with_capacity(n - 1);
            for i in 0..(n - 1) {
                let (c_bytes, c_max) = resolve_step_pipe_params(
                    recipe.ordered_steps[i].tool,
                    &[recipe.ordered_steps[i + 1].tool],
                    chunk_bytes,
                    max_chunks,
                );
                let (pw, pr, flag) = crate::pipe::bounded_pipe(c_bytes, c_max);
                pipe_writers.push(pw);
                pipe_readers.push(pr);
                close_flags.push(flag);
            }

            let mut pw_iter = pipe_writers.into_iter();
            let mut pr_iter = pipe_readers.into_iter();

            let results: Vec<Result<(), CliError>> = std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(n - 1);

                // Stage 0: reads from caller's `reader`, writes into edge 0.
                let first = &recipe.ordered_steps[0];
                let first_writer = pw_iter.next().expect("edge 0 writer");
                let first_limits = ExecLimits {
                    threads: thread_budgets[0],
                    ..*limits
                };
                handles.push(scope.spawn(move || {
                    let mut pw = first_writer;
                    let res = run_tool(
                        first.tool,
                        first.config_canonical.as_bytes(),
                        reader,
                        &mut pw,
                        &first_limits,
                    )
                    .map_err(|e| {
                        e.with_step_if_none(&first.id)
                            .with_tool_if_none(first.tool.id)
                    });
                    // Flush on success so trailing partial chunk is delivered; abort on
                    // error so unsent bytes are discarded without flipping closed_by_downstream.
                    let flush_res = if res.is_ok() {
                        pw.flush().map_err(|e| {
                            CliError::io(format!("failed to flush edge pipe: {e}"))
                                .with_step(&first.id)
                                .with_tool(first.tool.id)
                        })
                    } else {
                        pw.abort();
                        Ok(())
                    };
                    drop(pw);
                    res.and(flush_res)
                }));

                // Middle stages 1..n-1: each reads from edge i-1, writes into edge i.
                for (mid_offset, step) in recipe.ordered_steps[1..(n - 1)].iter().enumerate() {
                    let stage_reader = pr_iter.next().expect("middle stage reader");
                    let stage_writer = pw_iter.next().expect("middle stage writer");
                    let mid_limits = ExecLimits {
                        threads: thread_budgets[mid_offset + 1],
                        ..*limits
                    };
                    handles.push(scope.spawn(move || {
                        let mut pr = stage_reader;
                        let mut pw = stage_writer;
                        let res = run_tool(
                            step.tool,
                            step.config_canonical.as_bytes(),
                            &mut pr,
                            &mut pw,
                            &mid_limits,
                        )
                        .map_err(|e| {
                            e.with_step_if_none(&step.id)
                                .with_tool_if_none(step.tool.id)
                        });
                        let flush_res = if res.is_ok() {
                            pw.flush().map_err(|e| {
                                CliError::io(format!("failed to flush edge pipe: {e}"))
                                    .with_step(&step.id)
                                    .with_tool(step.tool.id)
                            })
                        } else {
                            pw.abort();
                            Ok(())
                        };
                        drop(pw);
                        drop(pr);
                        res.and(flush_res)
                    }));
                }

                // Final stage n-1 runs on the calling thread, writing directly to `writer`.
                let last = &recipe.ordered_steps[n - 1];
                let mut last_reader = pr_iter.next().expect("final stage reader");
                let last_limits = ExecLimits {
                    threads: thread_budgets[n - 1],
                    ..*limits
                };
                let last_res = run_tool(
                    last.tool,
                    last.config_canonical.as_bytes(),
                    &mut last_reader,
                    writer,
                    &last_limits,
                )
                .map_err(|e| {
                    e.with_step_if_none(&last.id)
                        .with_tool_if_none(last.tool.id)
                });
                // Drop last_reader immediately so any blocked upstream stage unblocks on BrokenPipe.
                drop(last_reader);

                let mut all = Vec::with_capacity(n);
                for handle in handles {
                    match handle.join() {
                        Ok(res) => all.push(res),
                        Err(_) => all.push(Err(CliError::io(
                            "internal recipe stage thread panicked unexpectedly",
                        ))),
                    }
                }
                all.push(last_res);
                all
            });

            return select_pipeline_result(results, &close_flags);
        }

        // Single-root fan-out tree (ADR-0009): concurrent bounded streaming with
        // zero-copy Arc<Vec<u8>> fan-out edges and deterministic JSON bundle output.
        let n = recipe.ordered_steps.len();
        let mut stage_readers: Vec<Option<StageReader>> = (0..n).map(|_| None).collect();
        let mut stage_writers: Vec<Option<StageWriter>> = (0..n).map(|_| None).collect();
        let mut outgoing_flags: Vec<Vec<crate::pipe::PipeCloseFlag>> = vec![Vec::new(); n];

        for (idx, kids) in recipe.children.iter().enumerate() {
            match kids.len() {
                0 => {
                    stage_writers[idx] = Some(StageWriter::Sink(Vec::new()));
                }
                1 => {
                    let (c_bytes, c_max) = resolve_step_pipe_params(
                        recipe.ordered_steps[idx].tool,
                        &[recipe.ordered_steps[kids[0]].tool],
                        chunk_bytes,
                        max_chunks,
                    );
                    let (pw, pr, flag) = crate::pipe::bounded_pipe(c_bytes, c_max);
                    stage_writers[idx] = Some(StageWriter::Pipe(pw));
                    stage_readers[kids[0]] = Some(StageReader::Pipe(pr));
                    outgoing_flags[idx] = vec![flag];
                }
                k => {
                    let kid_tools: Vec<&ToolEntry> = kids
                        .iter()
                        .map(|&kid| recipe.ordered_steps[kid].tool)
                        .collect();
                    let (c_bytes, c_max) = resolve_step_pipe_params(
                        recipe.ordered_steps[idx].tool,
                        &kid_tools,
                        chunk_bytes,
                        max_chunks,
                    );
                    let (fw, readers, flags) = crate::pipe::bounded_fanout(k, c_bytes, c_max);
                    stage_writers[idx] = Some(StageWriter::Fanout(fw));
                    for (&kid_idx, fr) in kids.iter().zip(readers) {
                        stage_readers[kid_idx] = Some(StageReader::Fanout(fr));
                    }
                    outgoing_flags[idx] = flags;
                }
            }
        }

        let outcomes: Vec<StageOutcome> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(n - 1);

            for idx in 1..n {
                let step = &recipe.ordered_steps[idx];
                let stage_reader = stage_readers[idx].take().expect("non-root stage reader");
                let stage_writer = stage_writers[idx].take().expect("stage writer");
                let step_limits = ExecLimits {
                    threads: thread_budgets[idx],
                    ..*limits
                };
                handles.push(scope.spawn(move || {
                    let mut sr = stage_reader;
                    let mut sw = stage_writer;
                    let res = run_tool(
                        step.tool,
                        step.config_canonical.as_bytes(),
                        &mut sr,
                        &mut sw,
                        &step_limits,
                    )
                    .map_err(|e| {
                        e.with_step_if_none(&step.id)
                            .with_tool_if_none(step.tool.id)
                    });
                    let flush_res = sw.finish(res.is_ok()).map_err(|e| {
                        e.with_step_if_none(&step.id)
                            .with_tool_if_none(step.tool.id)
                    });
                    let sink_bytes = sw.into_sink_bytes();
                    let saw_aborted_eof = sr.saw_aborted_eof();
                    // Drop reader immediately so upstream wakes on BrokenPipe if we failed early.
                    drop(sr);
                    StageOutcome {
                        result: res.and(flush_res),
                        saw_aborted_eof,
                        sink_bytes,
                    }
                }));
            }

            // Stage 0 (unique root) runs on the calling thread, reading from `reader`.
            let root_step = &recipe.ordered_steps[0];
            let mut root_writer = stage_writers[0].take().expect("root writer");
            let root_limits = ExecLimits {
                threads: thread_budgets[0],
                ..*limits
            };
            let root_res = run_tool(
                root_step.tool,
                root_step.config_canonical.as_bytes(),
                reader,
                &mut root_writer,
                &root_limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&root_step.id)
                    .with_tool_if_none(root_step.tool.id)
            });
            let root_flush = root_writer.finish(root_res.is_ok()).map_err(|e| {
                e.with_step_if_none(&root_step.id)
                    .with_tool_if_none(root_step.tool.id)
            });
            let root_sink = root_writer.into_sink_bytes();
            let root_outcome = StageOutcome {
                result: root_res.and(root_flush),
                saw_aborted_eof: false,
                sink_bytes: root_sink,
            };

            let mut all = Vec::with_capacity(n);
            all.push(root_outcome);
            for handle in handles {
                match handle.join() {
                    Ok(outcome) => all.push(outcome),
                    Err(_) => all.push(StageOutcome {
                        result: Err(CliError::io(
                            "internal recipe stage thread panicked unexpectedly",
                        )),
                        saw_aborted_eof: false,
                        sink_bytes: None,
                    }),
                }
            }
            all
        });

        let sink_outputs = select_tree_outputs(outcomes, &outgoing_flags)?;
        write_fanout_bundle(recipe, sink_outputs, writer)
    }

    #[cfg(target_arch = "wasm32")]
    {
        let _ = (chunk_bytes, max_chunks);
        if recipe.has_fan_in() {
            return run_recipe_dag_single_input(recipe, reader, writer, limits);
        }
        run_recipe_buffered(recipe, reader, writer, limits)
    }
}

/// Deterministic error precedence across concurrent linear stages (ADR-0005):
/// - Earliest non-`BrokenPipe` upstream error wins over downstream errors.
/// - Downstream root-cause errors win over upstream `BrokenPipe` cancellations.
#[cfg(not(target_arch = "wasm32"))]
fn select_pipeline_result(
    results: Vec<Result<(), CliError>>,
    close_flags: &[crate::pipe::PipeCloseFlag],
) -> Result<(), CliError> {
    let mut first_secondary: Option<CliError> = None;
    for (idx, res) in results.into_iter().enumerate() {
        if let Err(err) = res {
            let is_downstream_cancel = err.exit_code == EXIT_IO
                && close_flags
                    .get(idx)
                    .is_some_and(|flag| flag.closed_by_downstream());
            if !is_downstream_cancel {
                return Err(err);
            }
            if first_secondary.is_none() {
                first_secondary = Some(err);
            }
        }
    }
    match first_secondary {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Deterministic error precedence across concurrent fan-out tree stages (ADR-0009):
/// - Earliest stage in topological order whose error was neither an upstream
///   `BrokenPipe` cancellation (`closed_by_downstream`) nor a truncated EOF
///   caused by an upstream/sibling abort (`saw_aborted_eof`) wins.
#[cfg(not(target_arch = "wasm32"))]
fn select_tree_outputs(
    outcomes: Vec<StageOutcome>,
    outgoing_flags: &[Vec<crate::pipe::PipeCloseFlag>],
) -> Result<Vec<(usize, Vec<u8>)>, CliError> {
    let mut first_secondary: Option<CliError> = None;
    let mut sink_outputs = Vec::new();
    for (idx, outcome) in outcomes.into_iter().enumerate() {
        match outcome.result {
            Ok(()) => {
                if let Some(bytes) = outcome.sink_bytes {
                    sink_outputs.push((idx, bytes));
                }
            }
            Err(err) => {
                let closed_downstream = outgoing_flags
                    .get(idx)
                    .is_some_and(|flags| flags.iter().any(|flag| flag.closed_by_downstream()));
                let is_downstream_cancel = err.exit_code == EXIT_IO && closed_downstream;
                let is_truncated_by_abort = outcome.saw_aborted_eof;
                if !is_downstream_cancel && !is_truncated_by_abort {
                    return Err(err);
                }
                if first_secondary.is_none() {
                    first_secondary = Some(err);
                }
            }
        }
    }
    if let Some(err) = first_secondary {
        return Err(err);
    }
    Ok(sink_outputs)
}

/// Sequential buffered recipe execution (used on single-threaded `wasm32`
/// targets and as the reference oracle for streaming equivalence tests).
pub fn run_recipe_buffered<R: BufRead, W: Write>(
    recipe: &ValidatedRecipe,
    mut reader: R,
    mut writer: W,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    if limits.threads == 0 {
        return Err(CliError::config("threads must be >= 1"));
    }
    if recipe.has_explicit_inputs() {
        return Err(CliError::usage(
            "recipe declares named `inputs`; use `--input-port <name>=<PATH>` (`run_recipe_multi`)",
        ));
    }
    if recipe.has_fan_in() {
        return run_recipe_dag_single_input(recipe, reader, writer, limits);
    }
    if recipe.ordered_steps.len() == 1 {
        let step = &recipe.ordered_steps[0];
        return run_tool(
            step.tool,
            step.config_canonical.as_bytes(),
            reader,
            writer,
            limits,
        )
        .map_err(|e| {
            e.with_step_if_none(&step.id)
                .with_tool_if_none(step.tool.id)
        });
    }

    if recipe.is_linear() {
        let mut buffer = Vec::new();
        let first = &recipe.ordered_steps[0];
        run_tool(
            first.tool,
            first.config_canonical.as_bytes(),
            &mut reader,
            &mut buffer,
            limits,
        )
        .map_err(|e| {
            e.with_step_if_none(&first.id)
                .with_tool_if_none(first.tool.id)
        })?;

        for step in &recipe.ordered_steps[1..recipe.ordered_steps.len() - 1] {
            let mut next_buf = Vec::new();
            run_tool(
                step.tool,
                step.config_canonical.as_bytes(),
                Cursor::new(&buffer),
                &mut next_buf,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            })?;
            buffer = next_buf;
        }

        let last = recipe.ordered_steps.last().expect("non-empty steps");
        return run_tool(
            last.tool,
            last.config_canonical.as_bytes(),
            Cursor::new(&buffer),
            &mut writer,
            limits,
        )
        .map_err(|e| {
            e.with_step_if_none(&last.id)
                .with_tool_if_none(last.tool.id)
        });
    }

    // Sequential in-memory tree evaluation in deterministic topological order.
    let n = recipe.ordered_steps.len();
    let mut parent_of: Vec<Option<usize>> = vec![None; n];
    let mut remaining_children: Vec<usize> = vec![0; n];
    for (parent_idx, kids) in recipe.children.iter().enumerate() {
        remaining_children[parent_idx] = kids.len();
        for &kid_idx in kids {
            parent_of[kid_idx] = Some(parent_idx);
        }
    }

    let mut buffers: Vec<Option<Vec<u8>>> = (0..n).map(|_| None).collect();
    let mut sink_outputs = Vec::new();

    for (idx, step) in recipe.ordered_steps.iter().enumerate() {
        let mut out_buf = Vec::new();
        if let Some(parent_idx) = parent_of[idx] {
            let parent_bytes = buffers[parent_idx]
                .as_deref()
                .expect("parent buffer populated in topological order");
            run_tool(
                step.tool,
                step.config_canonical.as_bytes(),
                Cursor::new(parent_bytes),
                &mut out_buf,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            })?;
            remaining_children[parent_idx] -= 1;
            if remaining_children[parent_idx] == 0 {
                buffers[parent_idx] = None;
            }
        } else {
            run_tool(
                step.tool,
                step.config_canonical.as_bytes(),
                &mut reader,
                &mut out_buf,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            })?;
        }

        if recipe.children[idx].is_empty() {
            sink_outputs.push((idx, out_buf));
        } else {
            buffers[idx] = Some(out_buf);
        }
    }

    write_fanout_bundle(recipe, sink_outputs, writer)
}

/// Execute a validated single-root fan-in / diamond DAG recipe (`inputs` omitted,
/// `in-degree >= 2` on at least one step) in deterministic Kahn topological order
/// (ADR-0011; zero wait-cycles / mathematically deadlock-free).
fn run_recipe_dag_single_input<R: BufRead, W: Write>(
    recipe: &ValidatedRecipe,
    mut reader: R,
    mut writer: W,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    let n = recipe.ordered_steps.len();
    let sinks = recipe.sink_indices();
    let single_sink = (sinks.len() == 1).then(|| sinks[0]);

    let mut incoming_edges: Vec<Vec<(usize, &str)>> = vec![Vec::new(); n];
    let mut remaining_consumers: Vec<usize> = vec![0; n];
    for edge in &recipe.edges {
        incoming_edges[edge.to_step].push((edge.from_step, edge.to_port.as_str()));
        remaining_consumers[edge.from_step] += 1;
    }

    let mut buffers: Vec<Option<Arc<[u8]>>> = vec![None; n];
    let mut sink_outputs: Vec<(usize, Vec<u8>)> = Vec::new();

    for (idx, step) in recipe.ordered_steps.iter().enumerate() {
        let step_in_edges = &incoming_edges[idx];
        let is_direct_sink = single_sink == Some(idx);

        if step_in_edges.is_empty() {
            // Unique single-port root step consumes caller's `reader`.
            if is_direct_sink {
                return run_tool(
                    step.tool,
                    step.config_canonical.as_bytes(),
                    &mut reader,
                    &mut writer,
                    limits,
                )
                .map_err(|e| {
                    e.with_step_if_none(&step.id)
                        .with_tool_if_none(step.tool.id)
                });
            }
            let mut out_buf = Vec::new();
            run_tool(
                step.tool,
                step.config_canonical.as_bytes(),
                &mut reader,
                &mut out_buf,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            })?;
            if recipe.children[idx].is_empty() {
                sink_outputs.push((idx, out_buf));
            } else {
                buffers[idx] = Some(Arc::from(out_buf));
            }
            continue;
        }

        let declared_ports = tool_input_ports(step.tool)?;
        if declared_ports.len() == 1 {
            let (from_idx, _) = step_in_edges[0];
            let parent_bytes = buffers[from_idx]
                .as_ref()
                .expect("upstream buffer populated in topological order");
            if is_direct_sink {
                let res = run_tool(
                    step.tool,
                    step.config_canonical.as_bytes(),
                    Cursor::new(parent_bytes.as_ref()),
                    &mut writer,
                    limits,
                )
                .map_err(|e| {
                    e.with_step_if_none(&step.id)
                        .with_tool_if_none(step.tool.id)
                });
                remaining_consumers[from_idx] -= 1;
                if remaining_consumers[from_idx] == 0 {
                    buffers[from_idx] = None;
                }
                res?;
                return Ok(());
            }
            let mut out_buf = Vec::new();
            run_tool(
                step.tool,
                step.config_canonical.as_bytes(),
                Cursor::new(parent_bytes.as_ref()),
                &mut out_buf,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            })?;
            remaining_consumers[from_idx] -= 1;
            if remaining_consumers[from_idx] == 0 {
                buffers[from_idx] = None;
            }
            if recipe.children[idx].is_empty() {
                sink_outputs.push((idx, out_buf));
            } else {
                buffers[idx] = Some(Arc::from(out_buf));
            }
        } else {
            let mut step_readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
            for &(from_idx, to_port) in step_in_edges {
                let parent_arc = buffers[from_idx]
                    .as_ref()
                    .expect("upstream buffer populated in topological order");
                step_readers.insert(
                    to_port.to_string(),
                    Box::new(Cursor::new(Arc::clone(parent_arc))),
                );
            }
            if is_direct_sink {
                let res = run_tool_multi(
                    step.tool,
                    step.config_canonical.as_bytes(),
                    &mut step_readers,
                    &mut writer,
                    limits,
                )
                .map_err(|e| {
                    e.with_step_if_none(&step.id)
                        .with_tool_if_none(step.tool.id)
                });
                drop(step_readers);
                for &(from_idx, _) in step_in_edges {
                    remaining_consumers[from_idx] -= 1;
                    if remaining_consumers[from_idx] == 0 {
                        buffers[from_idx] = None;
                    }
                }
                res?;
                return Ok(());
            }
            let mut out_buf = Vec::new();
            let res = run_tool_multi(
                step.tool,
                step.config_canonical.as_bytes(),
                &mut step_readers,
                &mut out_buf,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            });
            drop(step_readers);
            for &(from_idx, _) in step_in_edges {
                remaining_consumers[from_idx] -= 1;
                if remaining_consumers[from_idx] == 0 {
                    buffers[from_idx] = None;
                }
            }
            res?;
            if recipe.children[idx].is_empty() {
                sink_outputs.push((idx, out_buf));
            } else {
                buffers[idx] = Some(Arc::from(out_buf));
            }
        }
    }

    write_fanout_bundle(recipe, sink_outputs, writer)
}

/// Execute a validated multi-port recipe declaring explicit `"inputs"` in
/// deterministic Kahn topological order (ADR-0011; zero wait-cycles /
/// mathematically deadlock-free, releasing each intermediate output buffer as
/// soon as its last downstream consumer completes).
pub fn run_recipe_multi<W: Write>(
    recipe: &ValidatedRecipe,
    input_readers: &mut BTreeMap<String, Box<dyn BufRead + Send>>,
    writer: W,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    run_recipe_multi_with_pipe(
        recipe,
        input_readers,
        writer,
        limits,
        crate::pipe::DEFAULT_PIPE_CHUNK_BYTES,
        crate::pipe::DEFAULT_PIPE_CAPACITY_CHUNKS,
    )
}

/// Execute a validated multi-port recipe using placement-aware wave
/// decomposition and bounded edge-pipe sizing (`chunk_bytes` × `max_chunks`
/// baseline or explicit test overrides on native; staged topological
/// evaluation on `wasm32`).
pub fn run_recipe_multi_with_pipe<W: Write>(
    recipe: &ValidatedRecipe,
    input_readers: &mut BTreeMap<String, Box<dyn BufRead + Send>>,
    writer: W,
    limits: &ExecLimits,
    chunk_bytes: usize,
    max_chunks: usize,
) -> Result<(), CliError> {
    if limits.threads == 0 {
        return Err(CliError::config("threads must be >= 1"));
    }
    if !recipe.has_explicit_inputs() {
        return Err(CliError::usage(
            "recipe does not declare named `inputs`; use `--input` (`run_recipe`)",
        ));
    }

    // Verify exact port set match against declared recipe `inputs`.
    for provided in input_readers.keys() {
        if !recipe.inputs.iter().any(|b| b.name == *provided) {
            return Err(CliError::usage(format!(
                "unknown input port `{provided}` for recipe {}@{}",
                recipe.id, recipe.version
            ))
            .with_port(provided));
        }
    }
    for binding in &recipe.inputs {
        if !input_readers.contains_key(&binding.name) {
            return Err(CliError::usage(format!(
                "missing required `--input-port {}=<PATH>` for recipe {}@{}",
                binding.name, recipe.id, recipe.version
            ))
            .with_port(&binding.name));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        execute_recipe_waves_native::<std::io::Empty, W>(
            recipe,
            None,
            Some(input_readers),
            writer,
            limits,
            chunk_bytes,
            max_chunks,
        )
    }

    #[cfg(target_arch = "wasm32")]
    {
        let _ = (chunk_bytes, max_chunks);
        run_recipe_multi_buffered(recipe, input_readers, writer, limits)
    }
}

#[cfg(target_arch = "wasm32")]
fn run_recipe_multi_buffered<W: Write>(
    recipe: &ValidatedRecipe,
    input_readers: &mut BTreeMap<String, Box<dyn BufRead + Send>>,
    mut writer: W,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    let n = recipe.ordered_steps.len();
    let sinks = recipe.sink_indices();
    let single_sink = (sinks.len() == 1).then(|| sinks[0]);

    let step_idx_by_id: HashMap<&str, usize> = recipe
        .ordered_steps
        .iter()
        .enumerate()
        .map(|(idx, step)| (step.id.as_str(), idx))
        .collect();

    let mut incoming_edges: Vec<Vec<(usize, &str)>> = vec![Vec::new(); n];
    let mut remaining_consumers: Vec<usize> = vec![0; n];
    for edge in &recipe.edges {
        incoming_edges[edge.to_step].push((edge.from_step, edge.to_port.as_str()));
        remaining_consumers[edge.from_step] += 1;
    }

    let mut external_bindings: Vec<Vec<(&str, &str)>> = vec![Vec::new(); n];
    let mut remaining_ext_consumers: HashMap<&str, usize> = HashMap::new();
    for binding in &recipe.inputs {
        let step_idx = step_idx_by_id[binding.to_step.as_str()];
        external_bindings[step_idx].push((binding.name.as_str(), binding.to_port.as_str()));
        *remaining_ext_consumers
            .entry(binding.name.as_str())
            .or_insert(0) += 1;
    }
    let mut ext_buffers: HashMap<String, Arc<[u8]>> = HashMap::new();

    let acquire_ext_reader = |ext_name: &str,
                              input_readers: &mut BTreeMap<String, Box<dyn BufRead + Send>>,
                              remaining_ext: &mut HashMap<&str, usize>,
                              ext_bufs: &mut HashMap<String, Arc<[u8]>>|
     -> Result<Box<dyn BufRead + Send>, CliError> {
        let rem = remaining_ext
            .get_mut(ext_name)
            .expect("validated external consumer count");
        if *rem == 1 && !ext_bufs.contains_key(ext_name) {
            *rem = 0;
            return Ok(input_readers
                .remove(ext_name)
                .expect("validated external recipe input"));
        }
        if !ext_bufs.contains_key(ext_name) {
            let mut raw = input_readers
                .remove(ext_name)
                .expect("validated external recipe input");
            let cap = (limits.max_input_bytes as u64).saturating_add(1);
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(&mut raw, cap), &mut buf).map_err(
                |e| {
                    CliError::io(format!("failed to read recipe input `{ext_name}`: {e}"))
                        .with_port(ext_name)
                },
            )?;
            if buf.len() > limits.max_input_bytes {
                return Err(CliError::limit(
                    "input_too_large",
                    format!(
                        "fanned-out recipe input `{ext_name}` exceeds max_input_bytes ({})",
                        limits.max_input_bytes
                    ),
                )
                .with_port(ext_name));
            }
            ext_bufs.insert(ext_name.to_string(), Arc::from(buf));
        }
        let shared = Arc::clone(&ext_bufs[ext_name]);
        *rem -= 1;
        if *rem == 0 {
            ext_bufs.remove(ext_name);
        }
        Ok(Box::new(Cursor::new(shared)))
    };

    let mut buffers: Vec<Option<Arc<[u8]>>> = vec![None; n];
    let mut sink_outputs: Vec<(usize, Vec<u8>)> = Vec::new();

    for (idx, step) in recipe.ordered_steps.iter().enumerate() {
        let step_in_edges = &incoming_edges[idx];
        let step_ext = &external_bindings[idx];
        let is_direct_sink = single_sink == Some(idx);
        let declared_ports = tool_input_ports(step.tool)?;

        if declared_ports.len() == 1 {
            if let Some(&(ext_name, _)) = step_ext.first() {
                let mut ext_reader = acquire_ext_reader(
                    ext_name,
                    input_readers,
                    &mut remaining_ext_consumers,
                    &mut ext_buffers,
                )?;
                if is_direct_sink {
                    run_tool(
                        step.tool,
                        step.config_canonical.as_bytes(),
                        &mut ext_reader,
                        &mut writer,
                        limits,
                    )
                    .map_err(|e| {
                        e.with_step_if_none(&step.id)
                            .with_tool_if_none(step.tool.id)
                            .with_port_if_none(ext_name)
                    })?;
                    let _ = std::io::copy(&mut ext_reader, &mut std::io::sink());
                    return Ok(());
                }
                let mut out_buf = Vec::new();
                run_tool(
                    step.tool,
                    step.config_canonical.as_bytes(),
                    &mut ext_reader,
                    &mut out_buf,
                    limits,
                )
                .map_err(|e| {
                    e.with_step_if_none(&step.id)
                        .with_tool_if_none(step.tool.id)
                        .with_port_if_none(ext_name)
                })?;
                let _ = std::io::copy(&mut ext_reader, &mut std::io::sink());
                if recipe.children[idx].is_empty() {
                    sink_outputs.push((idx, out_buf));
                } else {
                    buffers[idx] = Some(Arc::from(out_buf));
                }
            } else {
                let (from_idx, _) = step_in_edges[0];
                let parent_bytes = buffers[from_idx]
                    .as_ref()
                    .expect("upstream buffer populated in topological order");
                if is_direct_sink {
                    let res = run_tool(
                        step.tool,
                        step.config_canonical.as_bytes(),
                        Cursor::new(parent_bytes.as_ref()),
                        &mut writer,
                        limits,
                    )
                    .map_err(|e| {
                        e.with_step_if_none(&step.id)
                            .with_tool_if_none(step.tool.id)
                    });
                    remaining_consumers[from_idx] -= 1;
                    if remaining_consumers[from_idx] == 0 {
                        buffers[from_idx] = None;
                    }
                    res?;
                    return Ok(());
                }
                let mut out_buf = Vec::new();
                run_tool(
                    step.tool,
                    step.config_canonical.as_bytes(),
                    Cursor::new(parent_bytes.as_ref()),
                    &mut out_buf,
                    limits,
                )
                .map_err(|e| {
                    e.with_step_if_none(&step.id)
                        .with_tool_if_none(step.tool.id)
                })?;
                remaining_consumers[from_idx] -= 1;
                if remaining_consumers[from_idx] == 0 {
                    buffers[from_idx] = None;
                }
                if recipe.children[idx].is_empty() {
                    sink_outputs.push((idx, out_buf));
                } else {
                    buffers[idx] = Some(Arc::from(out_buf));
                }
            }
        } else {
            let mut step_readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
            for &(ext_name, to_port) in step_ext {
                let ext_reader = acquire_ext_reader(
                    ext_name,
                    input_readers,
                    &mut remaining_ext_consumers,
                    &mut ext_buffers,
                )?;
                step_readers.insert(to_port.to_string(), ext_reader);
            }
            for &(from_idx, to_port) in step_in_edges {
                let parent_arc = buffers[from_idx]
                    .as_ref()
                    .expect("upstream buffer populated in topological order");
                step_readers.insert(
                    to_port.to_string(),
                    Box::new(Cursor::new(Arc::clone(parent_arc))),
                );
            }

            if is_direct_sink {
                let res = run_tool_multi(
                    step.tool,
                    step.config_canonical.as_bytes(),
                    &mut step_readers,
                    &mut writer,
                    limits,
                )
                .map_err(|e| {
                    e.with_step_if_none(&step.id)
                        .with_tool_if_none(step.tool.id)
                });
                if res.is_ok() {
                    for reader in step_readers.values_mut() {
                        let _ = std::io::copy(reader, &mut std::io::sink());
                    }
                }
                drop(step_readers);
                for &(from_idx, _) in step_in_edges {
                    remaining_consumers[from_idx] -= 1;
                    if remaining_consumers[from_idx] == 0 {
                        buffers[from_idx] = None;
                    }
                }
                res?;
                return Ok(());
            }

            let mut out_buf = Vec::new();
            let res = run_tool_multi(
                step.tool,
                step.config_canonical.as_bytes(),
                &mut step_readers,
                &mut out_buf,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            });
            if res.is_ok() {
                for reader in step_readers.values_mut() {
                    let _ = std::io::copy(reader, &mut std::io::sink());
                }
            }
            drop(step_readers);
            for &(from_idx, _) in step_in_edges {
                remaining_consumers[from_idx] -= 1;
                if remaining_consumers[from_idx] == 0 {
                    buffers[from_idx] = None;
                }
            }
            res?;
            if recipe.children[idx].is_empty() {
                sink_outputs.push((idx, out_buf));
            } else {
                buffers[idx] = Some(Arc::from(out_buf));
            }
        }
    }

    write_fanout_bundle(recipe, sink_outputs, writer)
}

/// Named external input streams for recipes supporting both single-stream and
/// ADR-0026 variadic input ports.
#[derive(Default)]
pub struct RecipeInputStreams {
    pub single: BTreeMap<String, Box<dyn BufRead + Send>>,
    pub variadic: BTreeMap<String, Vec<Box<dyn BufRead + Send>>>,
}

/// Tee writer that forwards every written slice verbatim to zero or more named
/// recipe output sinks AND an optional downstream stage writer (pipe, fan-out,
/// or buffer) in a single pass.
struct NamedTeeWriter<D> {
    named: Vec<(String, Box<dyn Write + Send>)>,
    downstream: Option<D>,
}

impl<D: Write> Write for NamedTeeWriter<D> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        for (_, sink) in &mut self.named {
            sink.write_all(buf)?;
        }
        if let Some(ds) = &mut self.downstream {
            ds.write_all(buf)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        for (_, sink) in &mut self.named {
            sink.flush()?;
        }
        if let Some(ds) = &mut self.downstream {
            ds.flush()?;
        }
        Ok(())
    }
}

/// Execute a validated recipe declaring named `"outputs"` (ADR-0026), with
/// support for both single-stream and variadic external inputs.
///
/// On native targets, steps within the same streaming wave (such as
/// `moonwater.bam-cat -> moonwater.bam-index`) execute concurrently over bounded
/// pipes while teeing intermediate named outputs (`merged.bam`) directly to
/// their output writers in a single pass with `O(header + pipe)` RAM.
pub fn run_recipe_named_outputs(
    recipe: &ValidatedRecipe,
    inputs: &mut RecipeInputStreams,
    output_writers: &mut BTreeMap<String, Box<dyn Write + Send>>,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    if limits.threads == 0 {
        return Err(CliError::config("threads must be >= 1"));
    }
    if !recipe.has_explicit_outputs() {
        return Err(CliError::usage(format!(
            "recipe {}@{} does not declare named `outputs`",
            recipe.id, recipe.version
        )));
    }
    if !recipe.has_explicit_inputs() {
        return Err(CliError::usage(format!(
            "named-output recipe {}@{} must declare explicit `inputs`",
            recipe.id, recipe.version
        )));
    }

    // Verify exact external input port match (single vs variadic).
    for provided in inputs.single.keys() {
        match recipe.input_specs.get(provided) {
            None => {
                return Err(CliError::usage(format!(
                    "unknown input port `{provided}` for recipe {}@{}",
                    recipe.id, recipe.version
                ))
                .with_port(provided));
            }
            Some(spec) if spec.variadic => {
                return Err(CliError::usage(format!(
                    "input port `{provided}` is variadic for recipe {}@{}",
                    recipe.id, recipe.version
                ))
                .with_port(provided));
            }
            Some(_) => {}
        }
    }
    for (provided, items) in &inputs.variadic {
        match recipe.input_specs.get(provided) {
            None => {
                return Err(CliError::usage(format!(
                    "unknown input port `{provided}` for recipe {}@{}",
                    recipe.id, recipe.version
                ))
                .with_port(provided));
            }
            Some(spec) if !spec.variadic => {
                return Err(CliError::usage(format!(
                    "input port `{provided}` is not variadic for recipe {}@{}",
                    recipe.id, recipe.version
                ))
                .with_port(provided));
            }
            Some(spec) => {
                if (items.len() as u64) < spec.min_items {
                    return Err(CliError::usage(format!(
                        "variadic input port `{provided}` requires at least {} item(s) for recipe {}@{}",
                        spec.min_items, recipe.id, recipe.version
                    ))
                    .with_port(provided));
                }
            }
        }
    }
    for (name, spec) in &recipe.input_specs {
        let present = if spec.variadic {
            inputs.variadic.contains_key(name)
        } else {
            inputs.single.contains_key(name)
        };
        if !present {
            return Err(CliError::usage(format!(
                "missing required `--input-port {name}=<PATH>` for recipe {}@{}",
                recipe.id, recipe.version
            ))
            .with_port(name));
        }
    }

    // Verify exact named output port match.
    for provided in output_writers.keys() {
        if !recipe.outputs.iter().any(|b| b.name == *provided) {
            return Err(CliError::usage(format!(
                "unknown output port `{provided}` for recipe {}@{}",
                recipe.id, recipe.version
            ))
            .with_port(provided));
        }
    }
    for binding in &recipe.outputs {
        if !output_writers.contains_key(&binding.name) {
            return Err(CliError::usage(format!(
                "missing required `--output-port {}=<PATH>` for recipe {}@{}",
                binding.name, recipe.id, recipe.version
            ))
            .with_port(&binding.name));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        execute_named_outputs_native(
            recipe,
            inputs,
            output_writers,
            limits,
            crate::pipe::DEFAULT_PIPE_CHUNK_BYTES,
            crate::pipe::DEFAULT_PIPE_CAPACITY_CHUNKS,
        )
    }

    #[cfg(target_arch = "wasm32")]
    {
        execute_named_outputs_buffered(recipe, inputs, output_writers, limits)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn execute_named_outputs_native(
    recipe: &ValidatedRecipe,
    inputs: &mut RecipeInputStreams,
    output_writers: &mut BTreeMap<String, Box<dyn Write + Send>>,
    limits: &ExecLimits,
    base_chunk_bytes: usize,
    base_max_chunks: usize,
) -> Result<(), CliError> {
    let n = recipe.ordered_steps.len();
    let wave_plan = plan_recipe_waves(recipe);

    let step_idx_by_id: HashMap<&str, usize> = recipe
        .ordered_steps
        .iter()
        .enumerate()
        .map(|(idx, step)| (step.id.as_str(), idx))
        .collect();

    let mut stage_cut_in: Vec<Vec<(usize, &str)>> = vec![Vec::new(); n];
    let mut stream_in: Vec<Option<(usize, &str)>> = vec![None; n];
    let mut stream_children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut remaining_stage_cut_consumers: Vec<usize> = vec![0; n];

    for (edge, &kind) in recipe.edges.iter().zip(&wave_plan.edge_kinds) {
        match kind {
            RecipeEdgeFlowKind::StageCut => {
                stage_cut_in[edge.to_step].push((edge.from_step, edge.to_port.as_str()));
                remaining_stage_cut_consumers[edge.from_step] += 1;
            }
            RecipeEdgeFlowKind::StreamEdge => {
                stream_in[edge.to_step] = Some((edge.from_step, edge.to_port.as_str()));
                stream_children[edge.from_step].push(edge.to_step);
            }
        }
    }
    for kids in &mut stream_children {
        kids.sort_unstable();
    }

    let mut external_bindings: Vec<Vec<(&str, &str)>> = vec![Vec::new(); n];
    let mut remaining_ext_consumers: HashMap<&str, usize> = HashMap::new();
    for binding in &recipe.inputs {
        let step_idx = step_idx_by_id[binding.to_step.as_str()];
        external_bindings[step_idx].push((binding.name.as_str(), binding.to_port.as_str()));
        *remaining_ext_consumers
            .entry(binding.name.as_str())
            .or_insert(0) += 1;
    }
    let mut ext_buffers: HashMap<String, Arc<[u8]>> = HashMap::new();

    // Map each step to the named output writers bound to it.
    let mut step_named_writers: Vec<Vec<(String, Box<dyn Write + Send>)>> =
        (0..n).map(|_| Vec::new()).collect();
    for binding in &recipe.outputs {
        let step_idx = step_idx_by_id[binding.from_step.as_str()];
        let w = output_writers
            .remove(&binding.name)
            .expect("validated output writer");
        step_named_writers[step_idx].push((binding.name.clone(), w));
    }

    let mut stage_cut_buffers: Vec<Option<Arc<[u8]>>> = vec![None; n];
    let declared_ports_by_step: Vec<usize> = recipe
        .ordered_steps
        .iter()
        .map(|s| Ok(tool_input_ports(s.tool)?.len()))
        .collect::<Result<Vec<_>, CliError>>()?;

    enum NamedStepInput {
        Variadic {
            port_name: String,
            readers: Vec<Box<dyn BufRead + Send>>,
        },
        Single {
            reader: Box<dyn BufRead + Send>,
            port_label: Option<String>,
        },
        Multi {
            readers: BTreeMap<String, Box<dyn BufRead + Send>>,
        },
        Stream {
            static_readers: BTreeMap<String, Box<dyn BufRead + Send>>,
            stream_port: String,
            stream_reader: StageReader,
            declared_ports: usize,
        },
    }

    fn run_named_step<W: Write>(
        step: &ValidatedStep,
        input: NamedStepInput,
        mut writer: W,
        limits: &ExecLimits,
    ) -> Result<(), CliError> {
        match input {
            NamedStepInput::Variadic { port_name, readers } => run_tool_variadic(
                step.tool,
                step.config_canonical.as_bytes(),
                &port_name,
                readers,
                &mut writer,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
                    .with_port_if_none(&port_name)
            }),
            NamedStepInput::Single {
                mut reader,
                port_label,
            } => {
                let res = run_tool(
                    step.tool,
                    step.config_canonical.as_bytes(),
                    &mut reader,
                    &mut writer,
                    limits,
                )
                .map_err(|e| {
                    let e = e
                        .with_step_if_none(&step.id)
                        .with_tool_if_none(step.tool.id);
                    if let Some(p) = port_label.as_deref() {
                        e.with_port_if_none(p)
                    } else {
                        e
                    }
                });
                let _ = std::io::copy(&mut reader, &mut std::io::sink());
                res
            }
            NamedStepInput::Multi { mut readers } => run_tool_multi(
                step.tool,
                step.config_canonical.as_bytes(),
                &mut readers,
                &mut writer,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            }),
            NamedStepInput::Stream {
                mut static_readers,
                stream_port,
                mut stream_reader,
                declared_ports,
            } => {
                if declared_ports == 1 {
                    run_tool(
                        step.tool,
                        step.config_canonical.as_bytes(),
                        &mut stream_reader,
                        &mut writer,
                        limits,
                    )
                    .map_err(|e| {
                        e.with_step_if_none(&step.id)
                            .with_tool_if_none(step.tool.id)
                            .with_port_if_none(&stream_port)
                    })
                } else {
                    static_readers.insert(stream_port, Box::new(stream_reader));
                    run_tool_multi(
                        step.tool,
                        step.config_canonical.as_bytes(),
                        &mut static_readers,
                        &mut writer,
                        limits,
                    )
                    .map_err(|e| {
                        e.with_step_if_none(&step.id)
                            .with_tool_if_none(step.tool.id)
                    })
                }
            }
        }
    }

    for wave_idx in 0..wave_plan.num_waves {
        let wave_steps: Vec<usize> = (0..n)
            .filter(|&idx| wave_plan.wave_of_step[idx] == wave_idx)
            .collect();
        let mut visited = vec![false; n];

        for &root_idx in &wave_steps {
            if visited[root_idx] {
                continue;
            }
            let mut comp_steps = Vec::new();
            let mut stack = vec![root_idx];
            while let Some(curr) = stack.pop() {
                if visited[curr] {
                    continue;
                }
                visited[curr] = true;
                comp_steps.push(curr);
                for &kid in &stream_children[curr] {
                    stack.push(kid);
                }
            }
            comp_steps.sort_unstable();
            let k_comp = comp_steps.len();

            if k_comp == 1 {
                let idx = comp_steps[0];
                let step = &recipe.ordered_steps[idx];
                let needs_stage_buf = remaining_stage_cut_consumers[idx] > 0;
                let named = std::mem::take(&mut step_named_writers[idx]);

                let step_input = if external_bindings[idx].len() == 1
                    && stage_cut_in[idx].is_empty()
                    && recipe.is_input_variadic(external_bindings[idx][0].0)
                {
                    let (ext_name, to_port) = external_bindings[idx][0];
                    let readers = inputs
                        .variadic
                        .remove(ext_name)
                        .expect("validated variadic input");
                    NamedStepInput::Variadic {
                        port_name: to_port.to_string(),
                        readers,
                    }
                } else {
                    let mut static_readers: BTreeMap<String, Box<dyn BufRead + Send>> =
                        BTreeMap::new();
                    let mut single_label = None;
                    for &(ext_name, to_port) in &external_bindings[idx] {
                        let r = acquire_ext_reader(
                            ext_name,
                            &mut inputs.single,
                            &mut remaining_ext_consumers,
                            &mut ext_buffers,
                            limits,
                        )?;
                        if declared_ports_by_step[idx] == 1 {
                            single_label = Some(ext_name.to_string());
                        }
                        static_readers.insert(to_port.to_string(), r);
                    }
                    for &(from_idx, to_port) in &stage_cut_in[idx] {
                        let buf = stage_cut_buffers[from_idx]
                            .as_ref()
                            .expect("StageCut upstream buffer populated");
                        static_readers
                            .insert(to_port.to_string(), Box::new(Cursor::new(Arc::clone(buf))));
                        remaining_stage_cut_consumers[from_idx] -= 1;
                        if remaining_stage_cut_consumers[from_idx] == 0 {
                            stage_cut_buffers[from_idx] = None;
                        }
                    }
                    if declared_ports_by_step[idx] == 1 {
                        let (_, r) = static_readers
                            .into_iter()
                            .next()
                            .expect("single-port step input");
                        NamedStepInput::Single {
                            reader: r,
                            port_label: single_label,
                        }
                    } else {
                        NamedStepInput::Multi {
                            readers: static_readers,
                        }
                    }
                };

                let mut tee = NamedTeeWriter {
                    named,
                    downstream: needs_stage_buf.then(Vec::new),
                };
                run_named_step(step, step_input, &mut tee, limits)?;
                tee.flush()
                    .map_err(|e| CliError::io(format!("failed to flush recipe output: {e}")))?;
                if let Some(buf) = tee.downstream {
                    stage_cut_buffers[idx] = Some(Arc::from(buf));
                }
                continue;
            }

            // Multi-step intra-wave streaming tree component (e.g. `concat -> index`).
            let mut local_of: HashMap<usize, usize> = HashMap::with_capacity(k_comp);
            for (pos, &idx) in comp_steps.iter().enumerate() {
                local_of.insert(idx, pos);
            }
            let comp_tool_entries: Vec<&ToolEntry> = comp_steps
                .iter()
                .map(|&idx| recipe.ordered_steps[idx].tool)
                .collect();
            let thread_budgets = partition_wave_threads(limits.threads, &comp_tool_entries);

            let mut local_readers: Vec<Option<StageReader>> = (0..k_comp).map(|_| None).collect();
            let mut local_writers: Vec<Option<NamedTeeWriter<StageWriter>>> =
                (0..k_comp).map(|_| None).collect();
            let mut outgoing_flags: Vec<Vec<crate::pipe::PipeCloseFlag>> = vec![Vec::new(); k_comp];

            for (pos, &idx) in comp_steps.iter().enumerate() {
                let named = std::mem::take(&mut step_named_writers[idx]);
                let kids = &stream_children[idx];
                let downstream = match kids.len() {
                    0 => (remaining_stage_cut_consumers[idx] > 0)
                        .then(|| StageWriter::Sink(Vec::new())),
                    1 => {
                        let kid_idx = kids[0];
                        let (c_bytes, c_max) = resolve_step_pipe_params(
                            recipe.ordered_steps[idx].tool,
                            &[recipe.ordered_steps[kid_idx].tool],
                            base_chunk_bytes,
                            base_max_chunks,
                        );
                        let (pw, pr, flag) = crate::pipe::bounded_pipe(c_bytes, c_max);
                        local_readers[local_of[&kid_idx]] = Some(StageReader::Pipe(pr));
                        outgoing_flags[pos] = vec![flag];
                        Some(StageWriter::Pipe(pw))
                    }
                    k => {
                        let kid_tools: Vec<&ToolEntry> = kids
                            .iter()
                            .map(|&k_idx| recipe.ordered_steps[k_idx].tool)
                            .collect();
                        let (c_bytes, c_max) = resolve_step_pipe_params(
                            recipe.ordered_steps[idx].tool,
                            &kid_tools,
                            base_chunk_bytes,
                            base_max_chunks,
                        );
                        let (fw, readers, flags) = crate::pipe::bounded_fanout(k, c_bytes, c_max);
                        for (&kid_idx, fr) in kids.iter().zip(readers) {
                            local_readers[local_of[&kid_idx]] = Some(StageReader::Fanout(fr));
                        }
                        outgoing_flags[pos] = flags;
                        Some(StageWriter::Fanout(fw))
                    }
                };
                local_writers[pos] = Some(NamedTeeWriter { named, downstream });
            }

            let mut prepared_inputs: Vec<Option<NamedStepInput>> = Vec::with_capacity(k_comp);
            for (pos, &idx) in comp_steps.iter().enumerate() {
                if let Some((_, to_port)) = stream_in[idx] {
                    let sr = local_readers[pos]
                        .take()
                        .expect("stream edge reader populated");
                    let mut static_readers: BTreeMap<String, Box<dyn BufRead + Send>> =
                        BTreeMap::new();
                    for &(ext_name, ext_to_port) in &external_bindings[idx] {
                        let r = acquire_ext_reader(
                            ext_name,
                            &mut inputs.single,
                            &mut remaining_ext_consumers,
                            &mut ext_buffers,
                            limits,
                        )?;
                        static_readers.insert(ext_to_port.to_string(), r);
                    }
                    for &(from_idx, sc_to_port) in &stage_cut_in[idx] {
                        let buf = stage_cut_buffers[from_idx]
                            .as_ref()
                            .expect("StageCut upstream buffer populated");
                        static_readers.insert(
                            sc_to_port.to_string(),
                            Box::new(Cursor::new(Arc::clone(buf))),
                        );
                        remaining_stage_cut_consumers[from_idx] -= 1;
                        if remaining_stage_cut_consumers[from_idx] == 0 {
                            stage_cut_buffers[from_idx] = None;
                        }
                    }
                    prepared_inputs.push(Some(NamedStepInput::Stream {
                        static_readers,
                        stream_port: to_port.to_string(),
                        stream_reader: sr,
                        declared_ports: declared_ports_by_step[idx],
                    }));
                } else if external_bindings[idx].len() == 1
                    && stage_cut_in[idx].is_empty()
                    && recipe.is_input_variadic(external_bindings[idx][0].0)
                {
                    let (ext_name, to_port) = external_bindings[idx][0];
                    let readers = inputs
                        .variadic
                        .remove(ext_name)
                        .expect("validated variadic input");
                    prepared_inputs.push(Some(NamedStepInput::Variadic {
                        port_name: to_port.to_string(),
                        readers,
                    }));
                } else {
                    let mut static_readers: BTreeMap<String, Box<dyn BufRead + Send>> =
                        BTreeMap::new();
                    let mut single_label = None;
                    for &(ext_name, ext_to_port) in &external_bindings[idx] {
                        let r = acquire_ext_reader(
                            ext_name,
                            &mut inputs.single,
                            &mut remaining_ext_consumers,
                            &mut ext_buffers,
                            limits,
                        )?;
                        if declared_ports_by_step[idx] == 1 {
                            single_label = Some(ext_name.to_string());
                        }
                        static_readers.insert(ext_to_port.to_string(), r);
                    }
                    for &(from_idx, sc_to_port) in &stage_cut_in[idx] {
                        let buf = stage_cut_buffers[from_idx]
                            .as_ref()
                            .expect("StageCut upstream buffer populated");
                        static_readers.insert(
                            sc_to_port.to_string(),
                            Box::new(Cursor::new(Arc::clone(buf))),
                        );
                        remaining_stage_cut_consumers[from_idx] -= 1;
                        if remaining_stage_cut_consumers[from_idx] == 0 {
                            stage_cut_buffers[from_idx] = None;
                        }
                    }
                    if declared_ports_by_step[idx] == 1 {
                        let (_, r) = static_readers
                            .into_iter()
                            .next()
                            .expect("single-port step input");
                        prepared_inputs.push(Some(NamedStepInput::Single {
                            reader: r,
                            port_label: single_label,
                        }));
                    } else {
                        prepared_inputs.push(Some(NamedStepInput::Multi {
                            readers: static_readers,
                        }));
                    }
                }
            }

            type NamedStepResult = (Result<(), CliError>, Option<Vec<u8>>);
            let mut results: Vec<Option<NamedStepResult>> = (0..k_comp).map(|_| None).collect();

            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(k_comp);
                for pos in 0..k_comp {
                    let idx = comp_steps[pos];
                    let step = &recipe.ordered_steps[idx];
                    let step_input = prepared_inputs[pos].take().expect("step input prepared");
                    let mut tee = local_writers[pos].take().expect("step writer prepared");
                    let mut step_limits = *limits;
                    step_limits.threads = thread_budgets[pos];

                    let handle = scope.spawn(move || {
                        let mut res = run_named_step(step, step_input, &mut tee, &step_limits);
                        if res.is_ok() {
                            if let Err(e) = tee.flush() {
                                res = Err(CliError::io(format!(
                                    "failed to flush output for step `{}`: {e}",
                                    step.id
                                ))
                                .with_step(&step.id)
                                .with_tool(step.tool.id));
                            }
                        }
                        if let Some(ds) = &mut tee.downstream {
                            let fin = ds.finish(res.is_ok());
                            if res.is_ok() {
                                res = fin;
                            }
                        }
                        let sink_bytes = tee.downstream.and_then(StageWriter::into_sink_bytes);
                        (pos, res, sink_bytes)
                    });
                    handles.push(handle);
                }

                for handle in handles {
                    match handle.join() {
                        Ok((pos, res, sink_bytes)) => {
                            results[pos] = Some((res, sink_bytes));
                        }
                        Err(_) => {
                            // Thread panic surfaced as I/O error below.
                        }
                    }
                }
            });

            // Collect errors with broken-pipe deprioritization so real downstream
            // failures (e.g. `unsorted_bam`) are never masked by upstream `BrokenPipe`.
            let mut primary_err: Option<CliError> = None;
            let mut fallback_err: Option<CliError> = None;
            for pos in 0..k_comp {
                let idx = comp_steps[pos];
                let Some((res, sink_bytes)) = results[pos].take() else {
                    if primary_err.is_none() {
                        primary_err = Some(CliError::io(format!(
                            "worker thread panicked while executing step `{}`",
                            recipe.ordered_steps[idx].id
                        )));
                    }
                    continue;
                };
                match res {
                    Ok(()) => {
                        if let Some(bytes) = sink_bytes {
                            stage_cut_buffers[idx] = Some(Arc::from(bytes));
                        }
                    }
                    Err(err) => {
                        let downstream_closed =
                            outgoing_flags[pos].iter().any(|f| f.closed_by_downstream());
                        let is_pipe_abort = err.exit_code == EXIT_IO && downstream_closed;
                        if is_pipe_abort {
                            if fallback_err.is_none() {
                                fallback_err = Some(err);
                            }
                        } else if primary_err.is_none() {
                            primary_err = Some(err);
                        }
                    }
                }
            }
            if let Some(err) = primary_err.or(fallback_err) {
                return Err(err);
            }
        }
    }

    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn execute_named_outputs_buffered(
    recipe: &ValidatedRecipe,
    inputs: &mut RecipeInputStreams,
    output_writers: &mut BTreeMap<String, Box<dyn Write + Send>>,
    limits: &ExecLimits,
) -> Result<(), CliError> {
    let n = recipe.ordered_steps.len();
    let step_idx_by_id: HashMap<&str, usize> = recipe
        .ordered_steps
        .iter()
        .enumerate()
        .map(|(idx, step)| (step.id.as_str(), idx))
        .collect();

    let mut incoming_edges: Vec<Vec<(usize, &str)>> = vec![Vec::new(); n];
    let mut remaining_consumers: Vec<usize> = vec![0; n];
    for edge in &recipe.edges {
        incoming_edges[edge.to_step].push((edge.from_step, edge.to_port.as_str()));
        remaining_consumers[edge.from_step] += 1;
    }

    let mut external_bindings: Vec<Vec<(&str, &str)>> = vec![Vec::new(); n];
    let mut remaining_ext_consumers: HashMap<&str, usize> = HashMap::new();
    for binding in &recipe.inputs {
        let step_idx = step_idx_by_id[binding.to_step.as_str()];
        external_bindings[step_idx].push((binding.name.as_str(), binding.to_port.as_str()));
        *remaining_ext_consumers
            .entry(binding.name.as_str())
            .or_insert(0) += 1;
    }
    let mut ext_buffers: HashMap<String, Arc<[u8]>> = HashMap::new();

    let mut step_named_writers: Vec<Vec<(String, Box<dyn Write + Send>)>> =
        (0..n).map(|_| Vec::new()).collect();
    for binding in &recipe.outputs {
        let step_idx = step_idx_by_id[binding.from_step.as_str()];
        let w = output_writers
            .remove(&binding.name)
            .expect("validated output writer");
        step_named_writers[step_idx].push((binding.name.clone(), w));
    }

    let mut buffers: Vec<Option<Arc<[u8]>>> = vec![None; n];

    for (idx, step) in recipe.ordered_steps.iter().enumerate() {
        let step_in_edges = &incoming_edges[idx];
        let step_ext = &external_bindings[idx];
        let declared_ports = tool_input_ports(step.tool)?;
        let named = std::mem::take(&mut step_named_writers[idx]);
        let needs_buffer = remaining_consumers[idx] > 0;
        let mut tee = NamedTeeWriter {
            named,
            downstream: needs_buffer.then(Vec::new),
        };

        if step_ext.len() == 1
            && step_in_edges.is_empty()
            && recipe.is_input_variadic(step_ext[0].0)
        {
            let (ext_name, to_port) = step_ext[0];
            let readers = inputs
                .variadic
                .remove(ext_name)
                .expect("validated variadic input");
            run_tool_variadic(
                step.tool,
                step.config_canonical.as_bytes(),
                to_port,
                readers,
                &mut tee,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
                    .with_port_if_none(to_port)
            })?;
        } else if declared_ports.len() == 1 {
            if let Some(&(ext_name, _)) = step_ext.first() {
                let mut r = acquire_ext_reader(
                    ext_name,
                    &mut inputs.single,
                    &mut remaining_ext_consumers,
                    &mut ext_buffers,
                    limits,
                )?;
                run_tool(
                    step.tool,
                    step.config_canonical.as_bytes(),
                    &mut r,
                    &mut tee,
                    limits,
                )
                .map_err(|e| {
                    e.with_step_if_none(&step.id)
                        .with_tool_if_none(step.tool.id)
                        .with_port_if_none(ext_name)
                })?;
                let _ = std::io::copy(&mut r, &mut std::io::sink());
            } else {
                let (from_idx, _) = step_in_edges[0];
                let parent_bytes = buffers[from_idx]
                    .as_ref()
                    .expect("upstream buffer populated in topological order");
                let res = run_tool(
                    step.tool,
                    step.config_canonical.as_bytes(),
                    Cursor::new(parent_bytes.as_ref()),
                    &mut tee,
                    limits,
                )
                .map_err(|e| {
                    e.with_step_if_none(&step.id)
                        .with_tool_if_none(step.tool.id)
                });
                remaining_consumers[from_idx] -= 1;
                if remaining_consumers[from_idx] == 0 {
                    buffers[from_idx] = None;
                }
                res?;
            }
        } else {
            let mut step_readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
            for &(ext_name, to_port) in step_ext {
                let r = acquire_ext_reader(
                    ext_name,
                    &mut inputs.single,
                    &mut remaining_ext_consumers,
                    &mut ext_buffers,
                    limits,
                )?;
                step_readers.insert(to_port.to_string(), r);
            }
            for &(from_idx, to_port) in step_in_edges {
                let parent_arc = buffers[from_idx]
                    .as_ref()
                    .expect("upstream buffer populated in topological order");
                step_readers.insert(
                    to_port.to_string(),
                    Box::new(Cursor::new(Arc::clone(parent_arc))),
                );
            }
            let res = run_tool_multi(
                step.tool,
                step.config_canonical.as_bytes(),
                &mut step_readers,
                &mut tee,
                limits,
            )
            .map_err(|e| {
                e.with_step_if_none(&step.id)
                    .with_tool_if_none(step.tool.id)
            });
            drop(step_readers);
            for &(from_idx, _) in step_in_edges {
                remaining_consumers[from_idx] -= 1;
                if remaining_consumers[from_idx] == 0 {
                    buffers[from_idx] = None;
                }
            }
            res?;
        }

        tee.flush()
            .map_err(|e| CliError::io(format!("failed to flush recipe output: {e}")))?;
        if let Some(out_buf) = tee.downstream {
            buffers[idx] = Some(Arc::from(out_buf));
        }
    }

    Ok(())
}

/// Copy a microtool's self-contained Rust source (and optional `moonwater-seqio` /
/// `moonwater-bedio` / `moonwater-vcfio` / `moonwater-gffio` / conformance tests)
/// into `dest_dir`, refusing to overwrite existing files unless `force`.
#[allow(clippy::too_many_arguments)]
pub fn copy_tool_source(
    tool: &ToolEntry,
    dest_dir: &Path,
    with_seqio: bool,
    with_bedio: bool,
    with_vcfio: bool,
    with_gffio: bool,
    with_tests: bool,
    force: bool,
) -> Result<Vec<PathBuf>, CliError> {
    let mut plan: Vec<(&EmbeddedFile, PathBuf)> = Vec::new();
    for file in tool.source_files {
        plan.push((file, dest_dir.join(file.rel_path)));
    }
    if with_seqio && tool.uses_seqio {
        for file in SEQIO_FILES {
            plan.push((file, dest_dir.join(file.rel_path)));
        }
    }
    if with_bedio && tool.uses_bedio {
        for file in BEDIO_FILES {
            plan.push((file, dest_dir.join(file.rel_path)));
        }
    }
    if with_vcfio && tool.uses_vcfio {
        for file in VCFIO_FILES {
            plan.push((file, dest_dir.join(file.rel_path)));
        }
    }
    if with_gffio && tool.uses_gffio {
        for file in GFFIO_FILES {
            plan.push((file, dest_dir.join(file.rel_path)));
        }
    }
    if with_tests {
        for file in tool.test_files {
            plan.push((file, dest_dir.join(file.rel_path)));
        }
    }

    // Check overwrite safety before writing any file so failures leave no partial copy.
    if !force {
        for (_, path) in &plan {
            if path.exists() {
                return Err(CliError::config(format!(
                    "destination `{}` already exists; pass --force to overwrite",
                    path.display()
                ))
                .with_tool(tool.id));
            }
        }
    }

    let mut written = Vec::with_capacity(plan.len());
    for (file, path) in plan {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                CliError::io(format!("failed to create `{}`: {e}", parent.display()))
                    .with_tool(tool.id)
            })?;
        }
        std::fs::write(&path, file.contents).map_err(|e| {
            CliError::io(format!("failed to write `{}`: {e}", path.display())).with_tool(tool.id)
        })?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod fanout_portable_tests {
    use super::*;

    #[test]
    fn fastq_qc_bundle_runs_identically_on_native_and_wasm32() {
        let recipe = check_recipe(include_str!("../../../recipes/fastq-qc-bundle.json")).unwrap();
        assert!(!recipe.is_linear());
        assert_eq!(recipe.sink_indices(), vec![1, 2, 3]);

        let input = include_bytes!("../../seq-filter/fixtures/reads.fq");
        let limits = ExecLimits::default();

        let mut out_run = Vec::new();
        run_recipe(&recipe, &input[..], &mut out_run, &limits).unwrap();

        let mut out_buf = Vec::new();
        run_recipe_buffered(&recipe, &input[..], &mut out_buf, &limits).unwrap();

        assert_eq!(out_run, out_buf);
        assert!(out_run.ends_with(b"\n"));

        let parsed = parse_json(std::str::from_utf8(&out_run).unwrap()).unwrap();
        let root = parsed.as_object().unwrap();
        assert_eq!(
            root.get("schemaVersion").and_then(JsonValue::as_str),
            Some("1")
        );
        let outputs = root.get("outputs").and_then(JsonValue::as_object).unwrap();
        let keys: Vec<&str> = outputs.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["kmer", "qual", "stats"]);
    }

    #[test]
    fn all_52_tools_data_flow_profiles_parse_cleanly() {
        assert_eq!(TOOLS.len(), 58);
        for tool in TOOLS {
            let profile = tool_data_flow(tool);
            let declared_ports = tool_input_ports(tool).unwrap();
            let mut df_names: Vec<String> = profile
                .input_ports
                .iter()
                .map(|(name, _)| name.clone())
                .collect();
            df_names.sort();
            let mut decl_names: Vec<String> =
                declared_ports.into_iter().map(|(name, _)| name).collect();
            decl_names.sort();
            assert_eq!(
                df_names, decl_names,
                "dataFlow.inputPorts set mismatch on {}",
                tool.id
            );
        }
    }
}
