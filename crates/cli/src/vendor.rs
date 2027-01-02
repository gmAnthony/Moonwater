//! Self-contained, offline `shadcn/ui`-style vendoring (`moonwater vendor`) for
//! Project Moonwater microtools.
//!
//! All shipped scientific-core sources and crate manifests are embedded at
//! compile time via `include_str!` so a standalone `moonwater` binary can emit
//! ready-to-compile, zero-external-dependency source layouts with no network or
//! repository checkout required.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::json::JsonValue;
use crate::registry::{CliError, EXIT_OK};
use crate::sha256::sha256_hex;

const VENDOR_USAGE: &str = "\
Usage:
  moonwater vendor --list [--json]
  moonwater vendor <tool-id[@version]> --out <DIR> [--force] [--json]

Emit a zero-external-dependency, immediately compilable vendored copy of a
Moonwater microtool (MIT OR Apache-2.0) into <DIR> without network access.

Layouts:
  single-file  Pure-std tools (moonwater.chrom-rename, moonwater.mlp-infer,
               moonwater.seq-detect) emit <DIR>/<module>.rs verbatim plus a
               short README.md showing `mod <module>;` usage.
  path-crates  seqio-, bedio-, vcfio-, gffio-, bgzf-, bamio-, and bcfio-backed
               tools emit standalone Cargo path crates under
               <DIR>/moonwater-{seqio,bedio,vcfio,gffio,bgzf,bamio,bcfio}/ and
               <DIR>/<crate>/ that build with `cargo check` / `cargo test`
               outside the Moonwater workspace.

Options:
  --list         List vendoreable tools and the exact files emitted for each
  --out <DIR>    Destination directory for vendored files
  --force        Overwrite existing destination files (default: refuse, exit 2)
  --json         Emit machine-readable canonical JSON on stdout
  -h, --help     Show this help message
";

/// Vendoring layout strategy for a microtool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VendorLayout {
    /// Zero-crate-dependency tool emitted as a single `.rs` module + `README.md`.
    SingleFile,
    /// Shared-parser-backed tool emitted as standalone Cargo path crates.
    PathCrates,
}

impl VendorLayout {
    pub const fn as_str(self) -> &'static str {
        match self {
            VendorLayout::SingleFile => "single-file",
            VendorLayout::PathCrates => "path-crates",
        }
    }
}

/// Internal shared parser/codec crate required by a `PathCrates` tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[allow(clippy::enum_variant_names)]
enum SharedDep {
    SeqIo,
    BedIo,
    VcfIo,
    GffIo,
    Bgzf,
    BamIo,
    BcfIo,
    BamMerge,
}

/// One embedded file relative to a vendored crate root.
#[derive(Debug, Clone, Copy)]
struct EmbeddedSource {
    rel_path: &'static str,
    contents: &'static str,
}

/// Static vendoring metadata for one built-in Moonwater microtool.
#[derive(Debug, Clone, Copy)]
pub struct VendorTool {
    pub id: &'static str,
    pub version: &'static str,
    pub crate_name: &'static str,
    pub lib_name: &'static str,
    pub layout: VendorLayout,
    pub external_dependencies: i64,
    shared_deps: &'static [SharedDep],
    cargo_toml: &'static str,
    lib_rs: &'static str,
}

/// One materialized file ready to be written into `<out_dir>/<rel_path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorFile {
    pub rel_path: String,
    pub contents: String,
}

const SEQIO_CARGO_TOML: &str = include_str!("../../seqio/Cargo.toml");

const SEQIO_SOURCES: &[EmbeddedSource] = &[
    EmbeddedSource {
        rel_path: "src/lib.rs",
        contents: include_str!("../../seqio/src/lib.rs"),
    },
    EmbeddedSource {
        rel_path: "src/error.rs",
        contents: include_str!("../../seqio/src/error.rs"),
    },
    EmbeddedSource {
        rel_path: "src/fai.rs",
        contents: include_str!("../../seqio/src/fai.rs"),
    },
    EmbeddedSource {
        rel_path: "src/fasta.rs",
        contents: include_str!("../../seqio/src/fasta.rs"),
    },
    EmbeddedSource {
        rel_path: "src/fastq.rs",
        contents: include_str!("../../seqio/src/fastq.rs"),
    },
    EmbeddedSource {
        rel_path: "src/line.rs",
        contents: include_str!("../../seqio/src/line.rs"),
    },
    EmbeddedSource {
        rel_path: "src/push.rs",
        contents: include_str!("../../seqio/src/push.rs"),
    },
    EmbeddedSource {
        rel_path: "src/record.rs",
        contents: include_str!("../../seqio/src/record.rs"),
    },
    EmbeddedSource {
        rel_path: "src/write.rs",
        contents: include_str!("../../seqio/src/write.rs"),
    },
];

const BEDIO_CARGO_TOML: &str = include_str!("../../bedio/Cargo.toml");

const BEDIO_SOURCES: &[EmbeddedSource] = &[
    EmbeddedSource {
        rel_path: "src/lib.rs",
        contents: include_str!("../../bedio/src/lib.rs"),
    },
    EmbeddedSource {
        rel_path: "src/error.rs",
        contents: include_str!("../../bedio/src/error.rs"),
    },
    EmbeddedSource {
        rel_path: "src/genome.rs",
        contents: include_str!("../../bedio/src/genome.rs"),
    },
    EmbeddedSource {
        rel_path: "src/push.rs",
        contents: include_str!("../../bedio/src/push.rs"),
    },
    EmbeddedSource {
        rel_path: "src/reader.rs",
        contents: include_str!("../../bedio/src/reader.rs"),
    },
    EmbeddedSource {
        rel_path: "src/record.rs",
        contents: include_str!("../../bedio/src/record.rs"),
    },
    EmbeddedSource {
        rel_path: "src/writer.rs",
        contents: include_str!("../../bedio/src/writer.rs"),
    },
];

const VCFIO_CARGO_TOML: &str = include_str!("../../vcfio/Cargo.toml");

const VCFIO_SOURCES: &[EmbeddedSource] = &[
    EmbeddedSource {
        rel_path: "src/lib.rs",
        contents: include_str!("../../vcfio/src/lib.rs"),
    },
    EmbeddedSource {
        rel_path: "src/error.rs",
        contents: include_str!("../../vcfio/src/error.rs"),
    },
    EmbeddedSource {
        rel_path: "src/header.rs",
        contents: include_str!("../../vcfio/src/header.rs"),
    },
    EmbeddedSource {
        rel_path: "src/push.rs",
        contents: include_str!("../../vcfio/src/push.rs"),
    },
    EmbeddedSource {
        rel_path: "src/reader.rs",
        contents: include_str!("../../vcfio/src/reader.rs"),
    },
    EmbeddedSource {
        rel_path: "src/record.rs",
        contents: include_str!("../../vcfio/src/record.rs"),
    },
];

const GFFIO_CARGO_TOML: &str = include_str!("../../gffio/Cargo.toml");

const GFFIO_SOURCES: &[EmbeddedSource] = &[
    EmbeddedSource {
        rel_path: "src/lib.rs",
        contents: include_str!("../../gffio/src/lib.rs"),
    },
    EmbeddedSource {
        rel_path: "src/attributes.rs",
        contents: include_str!("../../gffio/src/attributes.rs"),
    },
    EmbeddedSource {
        rel_path: "src/error.rs",
        contents: include_str!("../../gffio/src/error.rs"),
    },
    EmbeddedSource {
        rel_path: "src/reader.rs",
        contents: include_str!("../../gffio/src/reader.rs"),
    },
    EmbeddedSource {
        rel_path: "src/record.rs",
        contents: include_str!("../../gffio/src/record.rs"),
    },
];

const BGZF_CARGO_TOML: &str = include_str!("../../bgzf/Cargo.toml");

const BGZF_SOURCES: &[EmbeddedSource] = &[
    EmbeddedSource {
        rel_path: "src/lib.rs",
        contents: include_str!("../../bgzf/src/lib.rs"),
    },
    EmbeddedSource {
        rel_path: "src/block.rs",
        contents: include_str!("../../bgzf/src/block.rs"),
    },
    EmbeddedSource {
        rel_path: "src/reader.rs",
        contents: include_str!("../../bgzf/src/reader.rs"),
    },
    EmbeddedSource {
        rel_path: "src/writer.rs",
        contents: include_str!("../../bgzf/src/writer.rs"),
    },
];

const BAMIO_CARGO_TOML: &str = include_str!("../../bamio/Cargo.toml");

const BAMIO_SOURCES: &[EmbeddedSource] = &[
    EmbeddedSource {
        rel_path: "src/lib.rs",
        contents: include_str!("../../bamio/src/lib.rs"),
    },
    EmbeddedSource {
        rel_path: "src/bgzf.rs",
        contents: include_str!("../../bamio/src/bgzf.rs"),
    },
    EmbeddedSource {
        rel_path: "src/error.rs",
        contents: include_str!("../../bamio/src/error.rs"),
    },
    EmbeddedSource {
        rel_path: "src/index.rs",
        contents: include_str!("../../bamio/src/index.rs"),
    },
    EmbeddedSource {
        rel_path: "src/push.rs",
        contents: include_str!("../../bamio/src/push.rs"),
    },
    EmbeddedSource {
        rel_path: "src/reader.rs",
        contents: include_str!("../../bamio/src/reader.rs"),
    },
    EmbeddedSource {
        rel_path: "src/record.rs",
        contents: include_str!("../../bamio/src/record.rs"),
    },
    EmbeddedSource {
        rel_path: "src/writer.rs",
        contents: include_str!("../../bamio/src/writer.rs"),
    },
];

const BCFIO_CARGO_TOML: &str = include_str!("../../bcfio/Cargo.toml");

const BCFIO_SOURCES: &[EmbeddedSource] = &[
    EmbeddedSource {
        rel_path: "src/lib.rs",
        contents: include_str!("../../bcfio/src/lib.rs"),
    },
    EmbeddedSource {
        rel_path: "src/codec.rs",
        contents: include_str!("../../bcfio/src/codec.rs"),
    },
    EmbeddedSource {
        rel_path: "src/error.rs",
        contents: include_str!("../../bcfio/src/error.rs"),
    },
    EmbeddedSource {
        rel_path: "src/header.rs",
        contents: include_str!("../../bcfio/src/header.rs"),
    },
    EmbeddedSource {
        rel_path: "src/push.rs",
        contents: include_str!("../../bcfio/src/push.rs"),
    },
    EmbeddedSource {
        rel_path: "src/reader.rs",
        contents: include_str!("../../bcfio/src/reader.rs"),
    },
    EmbeddedSource {
        rel_path: "src/writer.rs",
        contents: include_str!("../../bcfio/src/writer.rs"),
    },
];

const BAM_MERGE_CARGO_TOML: &str = include_str!("../../bam-merge/Cargo.toml");

const BAM_MERGE_SOURCES: &[EmbeddedSource] = &[EmbeddedSource {
    rel_path: "src/lib.rs",
    contents: include_str!("../../bam-merge/src/lib.rs"),
}];

/// All registered Moonwater microtools supported by `moonwater vendor`.
pub static VENDOR_TOOLS: &[VendorTool] = &[
    VendorTool {
        id: "moonwater.allele-concordance",
        version: "1.0.0",
        crate_name: "moonwater-allele-concordance",
        lib_name: "moonwater_allele_concordance",
        layout: VendorLayout::SingleFile,
        external_dependencies: 0,
        shared_deps: &[],
        cargo_toml: include_str!("../../allele-concordance/Cargo.toml"),
        lib_rs: include_str!("../../allele-concordance/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-allele-counts",
        version: "1.0.0",
        crate_name: "moonwater-bam-allele-counts",
        lib_name: "moonwater_bam_allele_counts",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo, SharedDep::VcfIo],
        cargo_toml: include_str!("../../bam-allele-counts/Cargo.toml"),
        lib_rs: include_str!("../../bam-allele-counts/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-bin-counts",
        version: "0.1.0",
        crate_name: "moonwater-bam-bin-counts",
        lib_name: "moonwater_bam_bin_counts",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo, SharedDep::BedIo],
        cargo_toml: include_str!("../../bam-bin-counts/Cargo.toml"),
        lib_rs: include_str!("../../bam-bin-counts/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-cat",
        version: "1.0.0",
        crate_name: "moonwater-bam-cat",
        lib_name: "moonwater_bam_cat",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo],
        cargo_toml: include_str!("../../bam-cat/Cargo.toml"),
        lib_rs: include_str!("../../bam-cat/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-chimeric",
        version: "1.0.0",
        crate_name: "moonwater-bam-chimeric",
        lib_name: "moonwater_bam_chimeric",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo, SharedDep::BedIo],
        cargo_toml: include_str!("../../bam-chimeric/Cargo.toml"),
        lib_rs: include_str!("../../bam-chimeric/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-depth",
        version: "1.0.0",
        crate_name: "moonwater-bam-depth",
        lib_name: "moonwater_bam_depth",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo, SharedDep::BedIo],
        cargo_toml: include_str!("../../bam-depth/Cargo.toml"),
        lib_rs: include_str!("../../bam-depth/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-filter",
        version: "1.0.0",
        crate_name: "moonwater-bam-filter",
        lib_name: "moonwater_bam_filter",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo],
        cargo_toml: include_str!("../../bam-filter/Cargo.toml"),
        lib_rs: include_str!("../../bam-filter/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-index",
        version: "1.0.0",
        crate_name: "moonwater-bam-index",
        lib_name: "moonwater_bam_index",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo],
        cargo_toml: include_str!("../../bam-index/Cargo.toml"),
        lib_rs: include_str!("../../bam-index/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-longread-qc",
        version: "0.1.0",
        crate_name: "moonwater-bam-longread-qc",
        lib_name: "moonwater_bam_longread_qc",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo, SharedDep::BedIo],
        cargo_toml: include_str!("../../bam-longread-qc/Cargo.toml"),
        lib_rs: include_str!("../../bam-longread-qc/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-merge",
        version: "0.1.0",
        crate_name: "moonwater-bam-merge",
        lib_name: "moonwater_bam_merge",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo],
        cargo_toml: include_str!("../../bam-merge/Cargo.toml"),
        lib_rs: include_str!("../../bam-merge/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-mod-pileup",
        version: "1.0.0",
        crate_name: "moonwater-bam-mod-pileup",
        lib_name: "moonwater_bam_mod_pileup",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo],
        cargo_toml: include_str!("../../bam-mod-pileup/Cargo.toml"),
        lib_rs: include_str!("../../bam-mod-pileup/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-redact",
        version: "1.0.0",
        crate_name: "moonwater-bam-redact",
        lib_name: "moonwater_bam_redact",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo],
        cargo_toml: include_str!("../../bam-redact/Cargo.toml"),
        lib_rs: include_str!("../../bam-redact/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-sort",
        version: "0.1.0",
        crate_name: "moonwater-bam-sort",
        lib_name: "moonwater_bam_sort",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo, SharedDep::BamMerge],
        cargo_toml: include_str!("../../bam-sort/Cargo.toml"),
        lib_rs: include_str!("../../bam-sort/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-stats",
        version: "1.0.0",
        crate_name: "moonwater-bam-stats",
        lib_name: "moonwater_bam_stats",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo],
        cargo_toml: include_str!("../../bam-stats/Cargo.toml"),
        lib_rs: include_str!("../../bam-stats/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-time-slice",
        version: "0.1.0",
        crate_name: "moonwater-bam-time-slice",
        lib_name: "moonwater_bam_time_slice",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo],
        cargo_toml: include_str!("../../bam-time-slice/Cargo.toml"),
        lib_rs: include_str!("../../bam-time-slice/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bam-umi-stats",
        version: "1.0.0",
        crate_name: "moonwater-bam-umi-stats",
        lib_name: "moonwater_bam_umi_stats",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo],
        cargo_toml: include_str!("../../bam-umi-stats/Cargo.toml"),
        lib_rs: include_str!("../../bam-umi-stats/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bcf-to-vcf",
        version: "1.0.0",
        crate_name: "moonwater-bcf-to-vcf",
        lib_name: "moonwater_bcf_to_vcf",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BcfIo],
        cargo_toml: include_str!("../../bcf-to-vcf/Cargo.toml"),
        lib_rs: include_str!("../../bcf-to-vcf/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bed-complement",
        version: "1.0.0",
        crate_name: "moonwater-bed-complement",
        lib_name: "moonwater_bed_complement",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo],
        cargo_toml: include_str!("../../bed-complement/Cargo.toml"),
        lib_rs: include_str!("../../bed-complement/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bed-intersect",
        version: "1.0.0",
        crate_name: "moonwater-bed-intersect",
        lib_name: "moonwater_bed_intersect",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo],
        cargo_toml: include_str!("../../bed-intersect/Cargo.toml"),
        lib_rs: include_str!("../../bed-intersect/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bed-liftover",
        version: "1.0.0",
        crate_name: "moonwater-bed-liftover",
        lib_name: "moonwater_bed_liftover",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo],
        cargo_toml: include_str!("../../bed-liftover/Cargo.toml"),
        lib_rs: include_str!("../../bed-liftover/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bed-map",
        version: "1.0.0",
        crate_name: "moonwater-bed-map",
        lib_name: "moonwater_bed_map",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo],
        cargo_toml: include_str!("../../bed-map/Cargo.toml"),
        lib_rs: include_str!("../../bed-map/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bed-merge",
        version: "1.0.0",
        crate_name: "moonwater-bed-merge",
        lib_name: "moonwater_bed_merge",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo],
        cargo_toml: include_str!("../../bed-merge/Cargo.toml"),
        lib_rs: include_str!("../../bed-merge/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bed-nuc",
        version: "1.0.0",
        crate_name: "moonwater-bed-nuc",
        lib_name: "moonwater_bed_nuc",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo, SharedDep::SeqIo],
        cargo_toml: include_str!("../../bed-nuc/Cargo.toml"),
        lib_rs: include_str!("../../bed-nuc/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bed-sample",
        version: "1.0.0",
        crate_name: "moonwater-bed-sample",
        lib_name: "moonwater_bed_sample",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo],
        cargo_toml: include_str!("../../bed-sample/Cargo.toml"),
        lib_rs: include_str!("../../bed-sample/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bed-slop",
        version: "1.0.0",
        crate_name: "moonwater-bed-slop",
        lib_name: "moonwater_bed_slop",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo],
        cargo_toml: include_str!("../../bed-slop/Cargo.toml"),
        lib_rs: include_str!("../../bed-slop/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bed-stats",
        version: "1.0.0",
        crate_name: "moonwater-bed-stats",
        lib_name: "moonwater_bed_stats",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo],
        cargo_toml: include_str!("../../bed-stats/Cargo.toml"),
        lib_rs: include_str!("../../bed-stats/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bed-subtract",
        version: "0.1.0",
        crate_name: "moonwater-bed-subtract",
        lib_name: "moonwater_bed_subtract",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo],
        cargo_toml: include_str!("../../bed-subtract/Cargo.toml"),
        lib_rs: include_str!("../../bed-subtract/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bed-windows",
        version: "1.0.0",
        crate_name: "moonwater-bed-windows",
        lib_name: "moonwater_bed_windows",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo],
        cargo_toml: include_str!("../../bed-windows/Cargo.toml"),
        lib_rs: include_str!("../../bed-windows/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.bgzf-compress",
        version: "1.0.0",
        crate_name: "moonwater-bgzf-compress",
        lib_name: "moonwater_bgzf_compress",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::Bgzf],
        cargo_toml: include_str!("../../bgzf-compress/Cargo.toml"),
        lib_rs: include_str!("../../bgzf-compress/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.chrom-rename",
        version: "1.0.0",
        crate_name: "moonwater-chrom-rename",
        lib_name: "moonwater_chrom_rename",
        layout: VendorLayout::SingleFile,
        external_dependencies: 0,
        shared_deps: &[],
        cargo_toml: include_str!("../../chrom-rename/Cargo.toml"),
        lib_rs: include_str!("../../chrom-rename/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.fasta-index",
        version: "0.1.0",
        crate_name: "moonwater-fasta-index",
        lib_name: "moonwater_fasta_index",
        layout: VendorLayout::SingleFile,
        external_dependencies: 0,
        shared_deps: &[],
        cargo_toml: include_str!("../../fasta-index/Cargo.toml"),
        lib_rs: include_str!("../../fasta-index/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.fastq-pair-check",
        version: "1.0.0",
        crate_name: "moonwater-fastq-pair-check",
        lib_name: "moonwater_fastq_pair_check",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::SeqIo],
        cargo_toml: include_str!("../../fastq-pair-check/Cargo.toml"),
        lib_rs: include_str!("../../fastq-pair-check/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.gff-stats",
        version: "1.0.0",
        crate_name: "moonwater-gff-stats",
        lib_name: "moonwater_gff_stats",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::GffIo],
        cargo_toml: include_str!("../../gff-stats/Cargo.toml"),
        lib_rs: include_str!("../../gff-stats/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.gff-to-bed",
        version: "1.0.0",
        crate_name: "moonwater-gff-to-bed",
        lib_name: "moonwater_gff_to_bed",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::GffIo],
        cargo_toml: include_str!("../../gff-to-bed/Cargo.toml"),
        lib_rs: include_str!("../../gff-to-bed/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.gzip-decompress",
        version: "1.0.0",
        crate_name: "moonwater-gzip-decompress",
        lib_name: "moonwater_gzip_decompress",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[],
        cargo_toml: include_str!("../../gzip-decompress/Cargo.toml"),
        lib_rs: include_str!("../../gzip-decompress/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.linear-infer",
        version: "0.1.0",
        crate_name: "moonwater-linear-infer",
        lib_name: "moonwater_linear_infer",
        layout: VendorLayout::SingleFile,
        external_dependencies: 0,
        shared_deps: &[],
        cargo_toml: include_str!("../../linear-infer/Cargo.toml"),
        lib_rs: include_str!("../../linear-infer/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.mlp-infer",
        version: "1.0.0",
        crate_name: "moonwater-mlp-infer",
        lib_name: "moonwater_mlp_infer",
        layout: VendorLayout::SingleFile,
        external_dependencies: 0,
        shared_deps: &[],
        cargo_toml: include_str!("../../mlp-infer/Cargo.toml"),
        lib_rs: include_str!("../../mlp-infer/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.mod-pileup-merge",
        version: "1.0.0",
        crate_name: "moonwater-mod-pileup-merge",
        lib_name: "moonwater_mod_pileup_merge",
        layout: VendorLayout::SingleFile,
        external_dependencies: 0,
        shared_deps: &[],
        cargo_toml: include_str!("../../mod-pileup-merge/Cargo.toml"),
        lib_rs: include_str!("../../mod-pileup-merge/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.mod-pileup-to-features",
        version: "0.1.0",
        crate_name: "moonwater-mod-pileup-to-features",
        lib_name: "moonwater_mod_pileup_to_features",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo],
        cargo_toml: include_str!("../../mod-pileup-to-features/Cargo.toml"),
        lib_rs: include_str!("../../mod-pileup-to-features/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.redact",
        version: "1.0.0",
        crate_name: "moonwater-redact",
        lib_name: "moonwater_redact",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::SeqIo, SharedDep::BedIo, SharedDep::VcfIo],
        cargo_toml: include_str!("../../redact/Cargo.toml"),
        lib_rs: include_str!("../../redact/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.seq-detect",
        version: "1.0.0",
        crate_name: "moonwater-seq-detect",
        lib_name: "moonwater_seq_detect",
        layout: VendorLayout::SingleFile,
        external_dependencies: 0,
        shared_deps: &[],
        cargo_toml: include_str!("../../seq-detect/Cargo.toml"),
        lib_rs: include_str!("../../seq-detect/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.seq-filter",
        version: "1.0.0",
        crate_name: "moonwater-seq-filter",
        lib_name: "moonwater_seq_filter",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::SeqIo],
        cargo_toml: include_str!("../../seq-filter/Cargo.toml"),
        lib_rs: include_str!("../../seq-filter/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.seq-kmer",
        version: "1.0.0",
        crate_name: "moonwater-seq-kmer",
        lib_name: "moonwater_seq_kmer",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::SeqIo],
        cargo_toml: include_str!("../../seq-kmer/Cargo.toml"),
        lib_rs: include_str!("../../seq-kmer/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.seq-qual",
        version: "1.0.0",
        crate_name: "moonwater-seq-qual",
        lib_name: "moonwater_seq_qual",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::SeqIo],
        cargo_toml: include_str!("../../seq-qual/Cargo.toml"),
        lib_rs: include_str!("../../seq-qual/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.seq-revcomp",
        version: "1.0.0",
        crate_name: "moonwater-seq-revcomp",
        lib_name: "moonwater_seq_revcomp",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::SeqIo],
        cargo_toml: include_str!("../../seq-revcomp/Cargo.toml"),
        lib_rs: include_str!("../../seq-revcomp/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.seq-stats",
        version: "1.0.0",
        crate_name: "moonwater-seq-stats",
        lib_name: "moonwater_seq_stats",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::SeqIo],
        cargo_toml: include_str!("../../seq-stats/Cargo.toml"),
        lib_rs: include_str!("../../seq-stats/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.seq-trim",
        version: "1.0.0",
        crate_name: "moonwater-seq-trim",
        lib_name: "moonwater_seq_trim",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::SeqIo],
        cargo_toml: include_str!("../../seq-trim/Cargo.toml"),
        lib_rs: include_str!("../../seq-trim/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.tabix-index",
        version: "0.1.0",
        crate_name: "moonwater-tabix-index",
        lib_name: "moonwater_tabix_index",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BamIo],
        cargo_toml: include_str!("../../tabix-index/Cargo.toml"),
        lib_rs: include_str!("../../tabix-index/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.tree-infer",
        version: "0.1.0",
        crate_name: "moonwater-tree-infer",
        lib_name: "moonwater_tree_infer",
        layout: VendorLayout::SingleFile,
        external_dependencies: 0,
        shared_deps: &[],
        cargo_toml: include_str!("../../tree-infer/Cargo.toml"),
        lib_rs: include_str!("../../tree-infer/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.vcf-bed-intersect",
        version: "1.0.0",
        crate_name: "moonwater-vcf-bed-intersect",
        lib_name: "moonwater_vcf_bed_intersect",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::BedIo, SharedDep::VcfIo],
        cargo_toml: include_str!("../../vcf-bed-intersect/Cargo.toml"),
        lib_rs: include_str!("../../vcf-bed-intersect/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.vcf-concat",
        version: "0.1.0",
        crate_name: "moonwater-vcf-concat",
        lib_name: "moonwater_vcf_concat",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::VcfIo],
        cargo_toml: include_str!("../../vcf-concat/Cargo.toml"),
        lib_rs: include_str!("../../vcf-concat/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.vcf-concordance",
        version: "1.0.0",
        crate_name: "moonwater-vcf-concordance",
        lib_name: "moonwater_vcf_concordance",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::VcfIo],
        cargo_toml: include_str!("../../vcf-concordance/Cargo.toml"),
        lib_rs: include_str!("../../vcf-concordance/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.vcf-filter",
        version: "1.0.0",
        crate_name: "moonwater-vcf-filter",
        lib_name: "moonwater_vcf_filter",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::VcfIo],
        cargo_toml: include_str!("../../vcf-filter/Cargo.toml"),
        lib_rs: include_str!("../../vcf-filter/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.vcf-normalize",
        version: "1.0.0",
        crate_name: "moonwater-vcf-normalize",
        lib_name: "moonwater_vcf_normalize",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::SeqIo, SharedDep::VcfIo],
        cargo_toml: include_str!("../../vcf-normalize/Cargo.toml"),
        lib_rs: include_str!("../../vcf-normalize/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.vcf-phase-stats",
        version: "0.1.0",
        crate_name: "moonwater-vcf-phase-stats",
        lib_name: "moonwater_vcf_phase_stats",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::VcfIo],
        cargo_toml: include_str!("../../vcf-phase-stats/Cargo.toml"),
        lib_rs: include_str!("../../vcf-phase-stats/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.vcf-query",
        version: "0.1.0",
        crate_name: "moonwater-vcf-query",
        lib_name: "moonwater_vcf_query",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::VcfIo],
        cargo_toml: include_str!("../../vcf-query/Cargo.toml"),
        lib_rs: include_str!("../../vcf-query/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.vcf-stats",
        version: "1.0.0",
        crate_name: "moonwater-vcf-stats",
        lib_name: "moonwater_vcf_stats",
        layout: VendorLayout::PathCrates,
        external_dependencies: 0,
        shared_deps: &[SharedDep::VcfIo],
        cargo_toml: include_str!("../../vcf-stats/Cargo.toml"),
        lib_rs: include_str!("../../vcf-stats/src/lib.rs"),
    },
    VendorTool {
        id: "moonwater.vcf-to-bcf",
        version: "1.0.0",
        crate_name: "moonwater-vcf-to-bcf",
        lib_name: "moonwater_vcf_to_bcf",
        layout: VendorLayout::PathCrates,
        external_dependencies: 1,
        shared_deps: &[SharedDep::BcfIo],
        cargo_toml: include_str!("../../vcf-to-bcf/Cargo.toml"),
        lib_rs: include_str!("../../vcf-to-bcf/src/lib.rs"),
    },
];

/// Look up a vendoreable tool by `"id"` or `"id@version"`.
pub fn find_vendor_tool(spec: &str) -> Result<&'static VendorTool, CliError> {
    if let Some((id, version)) = spec.split_once('@') {
        VENDOR_TOOLS
            .iter()
            .find(|t| t.id == id && t.version == version)
            .ok_or_else(|| {
                CliError::unknown_tool(format!(
                    "unknown tool `{id}@{version}`; run `moonwater vendor --list` for vendoreable tools"
                ))
                .with_tool(spec)
            })
    } else {
        VENDOR_TOOLS.iter().find(|t| t.id == spec).ok_or_else(|| {
            CliError::unknown_tool(format!(
                "unknown tool `{spec}`; run `moonwater vendor --list` for vendoreable tools"
            ))
            .with_tool(spec)
        })
    }
}

/// Convert a workspace crate's `Cargo.toml` into a standalone library manifest
/// that compiles outside the Moonwater workspace with zero external crates.
///
/// - Replaces workspace-inherited `edition`, `license`, and `publish` fields.
/// - Rewrites internal `moonwater-seqio = { path = "../seqio" }` and
///   `moonwater-bedio = { path = "../bedio" }` to point at `../moonwater-*`.
/// - Strips `[[bin]]` targets because only `src/lib.rs` is vendored.
pub fn standalone_cargo_toml(workspace_toml: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut skipping_bin = false;

    for line in workspace_toml.lines() {
        let trimmed = line.trim();
        if trimmed == "[[bin]]" {
            skipping_bin = true;
            // Drop any immediately preceding blank separator left for [[bin]].
            while out_lines.last().is_some_and(|l| l.is_empty()) {
                out_lines.pop();
            }
            continue;
        }
        if skipping_bin {
            if trimmed.starts_with('[') || trimmed.starts_with('#') {
                skipping_bin = false;
                if !out_lines.is_empty() {
                    out_lines.push(String::new());
                }
            } else {
                continue;
            }
        }

        let rewritten = match trimmed {
            "edition.workspace = true" => "edition = \"2021\"".to_string(),
            "license.workspace = true" => "license = \"MIT OR Apache-2.0\"".to_string(),
            "publish.workspace = true" => "publish = false".to_string(),
            "moonwater-seqio = { path = \"../seqio\" }" => {
                "moonwater-seqio = { path = \"../moonwater-seqio\" }".to_string()
            }
            "moonwater-bedio = { path = \"../bedio\" }" => {
                "moonwater-bedio = { path = \"../moonwater-bedio\" }".to_string()
            }
            "moonwater-vcfio = { path = \"../vcfio\" }" => {
                "moonwater-vcfio = { path = \"../moonwater-vcfio\" }".to_string()
            }
            "moonwater-gffio = { path = \"../gffio\" }" => {
                "moonwater-gffio = { path = \"../moonwater-gffio\" }".to_string()
            }
            "moonwater-bgzf = { path = \"../bgzf\" }" => {
                "moonwater-bgzf = { path = \"../moonwater-bgzf\" }".to_string()
            }
            "moonwater-bamio = { path = \"../bamio\" }" => {
                "moonwater-bamio = { path = \"../moonwater-bamio\" }".to_string()
            }
            "moonwater-bcfio = { path = \"../bcfio\" }" => {
                "moonwater-bcfio = { path = \"../moonwater-bcfio\" }".to_string()
            }
            "moonwater-bam-merge = { path = \"../bam-merge\" }" => {
                "moonwater-bam-merge = { path = \"../moonwater-bam-merge\" }".to_string()
            }
            _ => line.to_string(),
        };
        out_lines.push(rewritten);
    }

    while out_lines.last().is_some_and(|l| l.is_empty()) {
        out_lines.pop();
    }
    let mut result = out_lines.join("\n");
    result.push('\n');
    result
}

fn single_file_module_name(tool: &VendorTool) -> &'static str {
    tool.lib_name
        .strip_prefix("moonwater_")
        .unwrap_or(tool.lib_name)
}

fn single_file_readme(tool: &VendorTool) -> String {
    let module = single_file_module_name(tool);
    let example = if tool.id == "moonwater.chrom-rename" {
        format!(
            "mod {module};\n\
             \n\
             use {module}::{{rename_chroms, Config, Format, Limits}};\n\
             \n\
             fn main() -> Result<(), {module}::Error> {{\n\
                 let bed: &[u8] = b\"1\\t10\\t50\\tgeneA\\n\";\n\
                 let aliases: &[u8] = b\"1\\tchr1\\n\";\n\
                 let mut out = Vec::new();\n\
                 rename_chroms(bed, aliases, &mut out, &Config::new(Format::Bed), &Limits::default())?;\n\
                 print!(\"{{}}\", String::from_utf8_lossy(&out));\n\
                 Ok(())\n\
             }}"
        )
    } else if tool.id == "moonwater.mlp-infer" {
        format!(
            "mod {module};\n\
             \n\
             use {module}::{{infer, parse_config, Limits}};\n\
             \n\
             fn main() -> Result<(), {module}::Error> {{\n\
                 let model = std::fs::read(\"model.safetensors\")?;\n\
                 let features = std::fs::read(\"samples.tsv\")?;\n\
                 let cfg = parse_config(br#\"{{\"format\":\"tsv\",\"layers\":[{{\"type\":\"linear\",\"weight\":\"fc1.weight\"}}]}}\"#)?;\n\
                 let mut out = Vec::new();\n\
                 infer(model.as_slice(), features.as_slice(), &mut out, &cfg, &Limits::default())?;\n\
                 print!(\"{{}}\", String::from_utf8_lossy(&out));\n\
                 Ok(())\n\
             }}"
        )
    } else if tool.id == "moonwater.mod-pileup-merge" {
        format!(
            "mod {module};\n\
             \n\
             use {module}::{{merge_pileups_bytes, Config, Limits}};\n\
             \n\
             fn main() -> Result<(), {module}::Error> {{\n\
                 let left: &[u8] = b\"chr1\\t100\\t101\\t1.000000\\t2\\t2\\t0\\t+\\n\";\n\
                 let right: &[u8] = b\"chr1\\t100\\t101\\t0.000000\\t1\\t0\\t1\\t+\\n\";\n\
                 let merged = merge_pileups_bytes(left, right, &Config::default(), &Limits::default())?;\n\
                 print!(\"{{}}\", String::from_utf8_lossy(&merged));\n\
                 Ok(())\n\
             }}"
        )
    } else {
        format!(
            "mod {module};\n\
             \n\
             use {module}::{{detect_format, Config, Limits}};\n\
             \n\
             fn main() -> Result<(), {module}::Error> {{\n\
                 let sample: &[u8] = b\">contig1\\nACGT\\n\";\n\
                 let det = detect_format(sample, &Config::default(), &Limits::default())?;\n\
                 println!(\"{{}}\", String::from_utf8_lossy(&det.to_canonical_json()));\n\
                 Ok(())\n\
             }}"
        )
    };
    format!(
        "# Vendored `{id}` (`{version}`)\n\
         \n\
         - **License:** `MIT OR Apache-2.0`\n\
         - **Dependencies:** none (`std` only; 0 external dependencies)\n\
         - **Safety:** `#![forbid(unsafe_code)]`\n\
         \n\
         ## Usage\n\
         \n\
         Copy `{module}.rs` into your Rust crate (for example `src/{module}.rs`)\n\
         and declare it as a module:\n\
         \n\
         ```rust\n\
         {example}\n\
         ```\n\
         \n\
         Or check it standalone with `rustc --edition 2021 --crate-type lib {module}.rs`.\n\
         \n\
         ## Provenance\n\
         \n\
         `{module}.rs` is emitted verbatim from Moonwater `{id}@{version}`.\n\
         If you modify it, update its provenance header—upstream Moonwater\n\
         conformance evidence applies only to the unmodified `{version}` source.\n",
        id = tool.id,
        version = tool.version,
    )
}

/// Build the exact list of relative paths and file contents emitted for `tool`.
pub fn vendor_files(tool: &VendorTool) -> Vec<VendorFile> {
    match tool.layout {
        VendorLayout::SingleFile => vec![
            VendorFile {
                rel_path: format!("{}.rs", single_file_module_name(tool)),
                contents: tool.lib_rs.to_string(),
            },
            VendorFile {
                rel_path: "README.md".to_string(),
                contents: single_file_readme(tool),
            },
        ],
        VendorLayout::PathCrates => {
            let mut files = Vec::new();
            let mut emitted_bgzf = false;
            for &dep in tool.shared_deps {
                if dep == SharedDep::Bgzf {
                    emitted_bgzf = true;
                }
                if matches!(dep, SharedDep::BamIo | SharedDep::BcfIo) && !emitted_bgzf {
                    emitted_bgzf = true;
                    files.push(VendorFile {
                        rel_path: "moonwater-bgzf/Cargo.toml".to_string(),
                        contents: standalone_cargo_toml(BGZF_CARGO_TOML),
                    });
                    for src in BGZF_SOURCES {
                        files.push(VendorFile {
                            rel_path: format!("moonwater-bgzf/{}", src.rel_path),
                            contents: src.contents.to_string(),
                        });
                    }
                }
                let (dep_dir, dep_toml, dep_sources) = match dep {
                    SharedDep::SeqIo => ("moonwater-seqio", SEQIO_CARGO_TOML, SEQIO_SOURCES),
                    SharedDep::BedIo => ("moonwater-bedio", BEDIO_CARGO_TOML, BEDIO_SOURCES),
                    SharedDep::VcfIo => ("moonwater-vcfio", VCFIO_CARGO_TOML, VCFIO_SOURCES),
                    SharedDep::GffIo => ("moonwater-gffio", GFFIO_CARGO_TOML, GFFIO_SOURCES),
                    SharedDep::Bgzf => ("moonwater-bgzf", BGZF_CARGO_TOML, BGZF_SOURCES),
                    SharedDep::BamIo => ("moonwater-bamio", BAMIO_CARGO_TOML, BAMIO_SOURCES),
                    SharedDep::BcfIo => ("moonwater-bcfio", BCFIO_CARGO_TOML, BCFIO_SOURCES),
                    SharedDep::BamMerge => (
                        "moonwater-bam-merge",
                        BAM_MERGE_CARGO_TOML,
                        BAM_MERGE_SOURCES,
                    ),
                };
                files.push(VendorFile {
                    rel_path: format!("{dep_dir}/Cargo.toml"),
                    contents: standalone_cargo_toml(dep_toml),
                });
                for src in dep_sources {
                    files.push(VendorFile {
                        rel_path: format!("{dep_dir}/{}", src.rel_path),
                        contents: src.contents.to_string(),
                    });
                }
            }
            files.push(VendorFile {
                rel_path: format!("{}/Cargo.toml", tool.crate_name),
                contents: standalone_cargo_toml(tool.cargo_toml),
            });
            files.push(VendorFile {
                rel_path: format!("{}/src/lib.rs", tool.crate_name),
                contents: tool.lib_rs.to_string(),
            });
            files
        }
    }
}

/// Return the exact relative file paths emitted for `tool`.
pub fn vendor_file_paths(tool: &VendorTool) -> Vec<String> {
    vendor_files(tool).into_iter().map(|f| f.rel_path).collect()
}

/// Emit standalone Cargo path crates for a collection of microtools under `prefix`,
/// deduplicating shared parser crates in deterministic order.
///
/// Both `PathCrates` and `SingleFile` microtools are emitted uniformly as
/// `<prefix>/<crate_name>/Cargo.toml` + `<prefix>/<crate_name>/src/lib.rs` so
/// `moonwater compile-recipe` can depend on every component as a path crate.
pub fn emit_path_crates_for_tools(tools: &[&VendorTool], prefix: &str) -> Vec<VendorFile> {
    let base = prefix.trim_matches('/');
    let join_rel = |rel: &str| {
        if base.is_empty() {
            rel.to_string()
        } else {
            format!("{base}/{rel}")
        }
    };

    let mut shared_deps = BTreeSet::new();
    let mut unique_tools: BTreeMap<(&str, &str), &VendorTool> = BTreeMap::new();
    for &tool in tools {
        unique_tools.insert((tool.id, tool.version), tool);
        for &dep in tool.shared_deps {
            if matches!(dep, SharedDep::BamIo | SharedDep::BcfIo) {
                shared_deps.insert(SharedDep::Bgzf);
            }
            shared_deps.insert(dep);
        }
    }

    let mut files = Vec::new();
    for dep in shared_deps {
        if dep == SharedDep::BamMerge
            && unique_tools
                .values()
                .any(|t| t.crate_name == "moonwater-bam-merge")
        {
            continue;
        }
        let (dep_dir, dep_toml, dep_sources) = match dep {
            SharedDep::SeqIo => ("moonwater-seqio", SEQIO_CARGO_TOML, SEQIO_SOURCES),
            SharedDep::BedIo => ("moonwater-bedio", BEDIO_CARGO_TOML, BEDIO_SOURCES),
            SharedDep::VcfIo => ("moonwater-vcfio", VCFIO_CARGO_TOML, VCFIO_SOURCES),
            SharedDep::GffIo => ("moonwater-gffio", GFFIO_CARGO_TOML, GFFIO_SOURCES),
            SharedDep::Bgzf => ("moonwater-bgzf", BGZF_CARGO_TOML, BGZF_SOURCES),
            SharedDep::BamIo => ("moonwater-bamio", BAMIO_CARGO_TOML, BAMIO_SOURCES),
            SharedDep::BcfIo => ("moonwater-bcfio", BCFIO_CARGO_TOML, BCFIO_SOURCES),
            SharedDep::BamMerge => (
                "moonwater-bam-merge",
                BAM_MERGE_CARGO_TOML,
                BAM_MERGE_SOURCES,
            ),
        };
        files.push(VendorFile {
            rel_path: join_rel(&format!("{dep_dir}/Cargo.toml")),
            contents: standalone_cargo_toml(dep_toml),
        });
        for src in dep_sources {
            files.push(VendorFile {
                rel_path: join_rel(&format!("{dep_dir}/{}", src.rel_path)),
                contents: src.contents.to_string(),
            });
        }
    }

    for tool in unique_tools.values() {
        files.push(VendorFile {
            rel_path: join_rel(&format!("{}/Cargo.toml", tool.crate_name)),
            contents: standalone_cargo_toml(tool.cargo_toml),
        });
        files.push(VendorFile {
            rel_path: join_rel(&format!("{}/src/lib.rs", tool.crate_name)),
            contents: tool.lib_rs.to_string(),
        });
    }

    files
}

/// Deterministic SHA-256 digest over a vendored tool's standalone `Cargo.toml` and `src/lib.rs`.
#[must_use]
pub fn vendor_tool_source_sha256(tool: &VendorTool) -> String {
    let manifest = standalone_cargo_toml(tool.cargo_toml);
    let mut payload = Vec::with_capacity(manifest.len() + 1 + tool.lib_rs.len());
    payload.extend_from_slice(manifest.as_bytes());
    payload.push(0);
    payload.extend_from_slice(tool.lib_rs.as_bytes());
    sha256_hex(&payload)
}

/// Human-readable listing for `moonwater vendor --list`.
pub fn list_vendor_human() -> String {
    let mut out = String::new();
    for tool in VENDOR_TOOLS {
        out.push_str(&format!(
            "{}@{} [{}]\n",
            tool.id,
            tool.version,
            tool.layout.as_str()
        ));
        for path in vendor_file_paths(tool) {
            out.push_str(&format!("  {path}\n"));
        }
    }
    out
}

/// Canonical JSON listing for `moonwater vendor --list --json`.
pub fn list_vendor_json() -> String {
    let items = VENDOR_TOOLS
        .iter()
        .map(|tool| {
            let mut map = BTreeMap::new();
            map.insert(
                "crateName".to_string(),
                JsonValue::String(tool.crate_name.to_string()),
            );
            map.insert(
                "externalDependencies".to_string(),
                JsonValue::Int(tool.external_dependencies),
            );
            map.insert(
                "files".to_string(),
                JsonValue::Array(
                    vendor_file_paths(tool)
                        .into_iter()
                        .map(JsonValue::String)
                        .collect(),
                ),
            );
            map.insert("id".to_string(), JsonValue::String(tool.id.to_string()));
            map.insert(
                "layout".to_string(),
                JsonValue::String(tool.layout.as_str().to_string()),
            );
            map.insert(
                "license".to_string(),
                JsonValue::String("MIT OR Apache-2.0".to_string()),
            );
            map.insert(
                "version".to_string(),
                JsonValue::String(tool.version.to_string()),
            );
            JsonValue::Object(map)
        })
        .collect();
    JsonValue::Array(items).to_canonical_string()
}

/// Materialize a vendored copy of `tool` into `out_dir`.
///
/// Refuses to overwrite any existing file with exit code 2 (`file_exists`)
/// unless `force` is `true`. All destination paths are checked before writing
/// so refusal leaves no partial writes.
pub fn vendor_tool(
    tool: &VendorTool,
    out_dir: &Path,
    force: bool,
) -> Result<Vec<PathBuf>, CliError> {
    let files = vendor_files(tool);
    let plan: Vec<(PathBuf, String)> = files
        .into_iter()
        .map(|f| (out_dir.join(&f.rel_path), f.contents))
        .collect();

    if !force {
        for (path, _) in &plan {
            if path.exists() {
                return Err(CliError::input(
                    "file_exists",
                    format!(
                        "destination `{}` already exists; pass --force to overwrite",
                        path.display()
                    ),
                    None,
                    None,
                )
                .with_tool(tool.id));
            }
        }
    }

    let mut written = Vec::with_capacity(plan.len());
    for (path, contents) in plan {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                CliError::io(format!("failed to create `{}`: {e}", parent.display()))
                    .with_tool(tool.id)
            })?;
        }
        std::fs::write(&path, contents).map_err(|e| {
            CliError::io(format!("failed to write `{}`: {e}", path.display())).with_tool(tool.id)
        })?;
        written.push(path);
    }
    Ok(written)
}

/// Entrypoint for `moonwater vendor ...`.
pub fn cmd_vendor(args: &[String]) -> Result<ExitCode, CliError> {
    let mut tool_spec: Option<String> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut list_only = false;
    let mut force = false;
    let mut as_json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{VENDOR_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "--list" => list_only = true,
            "--out" => {
                i += 1;
                let dir = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--out requires a destination directory"))?;
                out_dir = Some(PathBuf::from(dir));
            }
            "--force" => force = true,
            "--json" => as_json = true,
            other if other.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `vendor`"
                )));
            }
            spec => {
                if tool_spec.is_some() {
                    return Err(CliError::usage("`vendor` takes at most one tool id"));
                }
                tool_spec = Some(spec.to_string());
            }
        }
        i += 1;
    }

    if list_only {
        if tool_spec.is_some() || out_dir.is_some() || force {
            return Err(CliError::usage(
                "`--list` cannot be combined with `<tool-id>`, `--out`, or `--force`",
            ));
        }
        if as_json {
            println!("{}", list_vendor_json());
        } else {
            print!("{}", list_vendor_human());
        }
        return Ok(ExitCode::from(EXIT_OK));
    }

    let spec = tool_spec
        .ok_or_else(|| CliError::usage("`vendor` requires `<tool-id[@version]>` or `--list`"))?;
    let dest = out_dir.ok_or_else(|| CliError::usage("`vendor` requires `--out <DIR>`"))?;
    let tool = find_vendor_tool(&spec)?;
    let written = vendor_tool(tool, &dest, force)?;

    if as_json {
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
            "tool".to_string(),
            JsonValue::String(format!("{}@{}", tool.id, tool.version)),
        );
        println!("{}", JsonValue::Object(out).to_canonical_string());
    } else {
        println!(
            "Vendored {}@{} ({}, MIT OR Apache-2.0, {} external {}):",
            tool.id,
            tool.version,
            tool.layout.as_str(),
            tool.external_dependencies,
            if tool.external_dependencies == 1 {
                "crate"
            } else {
                "crates"
            }
        );
        for path in &written {
            println!("  {}", path.display());
        }
        match tool.layout {
            VendorLayout::SingleFile => {
                let module = single_file_module_name(tool);
                println!(
                    "Next: add `mod {module};` (see {})",
                    dest.join("README.md").display()
                );
            }
            VendorLayout::PathCrates => {
                let crate_dir = dest.join(tool.crate_name);
                println!(
                    "Next: add `{} = {{ path = \"{}\" }}` to your Cargo.toml",
                    tool.crate_name,
                    crate_dir.display()
                );
                println!(
                    "Verify: cargo test --manifest-path {}",
                    crate_dir.join("Cargo.toml").display()
                );
            }
        }
    }

    Ok(ExitCode::from(EXIT_OK))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse_json;
    use crate::registry::TOOLS;

    #[test]
    fn vendor_registry_covers_every_registered_tool() {
        assert_eq!(VENDOR_TOOLS.len(), TOOLS.len());
        for entry in TOOLS {
            let vtool = find_vendor_tool(entry.id).expect("tool should be vendoreable");
            assert_eq!(vtool.version, entry.version);
            assert_eq!(vtool.crate_name, entry.crate_name);
            let pinned = find_vendor_tool(&format!("{}@{}", entry.id, entry.version)).unwrap();
            assert_eq!(pinned.id, entry.id);
        }
        assert!(find_vendor_tool("moonwater.unknown").is_err());
        assert!(find_vendor_tool("moonwater.seq-qual@9.9.9").is_err());
    }

    #[test]
    fn standalone_manifests_have_no_workspace_inheritance_or_bin_targets() {
        for dep_toml in [
            SEQIO_CARGO_TOML,
            BEDIO_CARGO_TOML,
            VCFIO_CARGO_TOML,
            GFFIO_CARGO_TOML,
            BAMIO_CARGO_TOML,
        ] {
            let manifest = standalone_cargo_toml(dep_toml);
            assert!(!manifest.contains(".workspace"));
            assert!(!manifest.contains("[[bin]]"));
            assert!(manifest.contains("edition = \"2021\""));
            assert!(manifest.contains("license = \"MIT OR Apache-2.0\""));
        }

        for tool in VENDOR_TOOLS {
            let files = vendor_files(tool);
            match tool.layout {
                VendorLayout::SingleFile => {
                    let module = single_file_module_name(tool);
                    assert_eq!(files.len(), 2);
                    assert_eq!(files[0].rel_path, format!("{module}.rs"));
                    assert!(files[0].contents.contains("#![forbid(unsafe_code)]"));
                    assert!(files[0].contents.contains("Provenance notice:"));
                    assert_eq!(files[1].rel_path, "README.md");
                    assert!(files[1].contents.contains(&format!("mod {module};")));
                }
                VendorLayout::PathCrates => {
                    let tool_toml = files
                        .iter()
                        .find(|f| f.rel_path == format!("{}/Cargo.toml", tool.crate_name))
                        .expect("tool Cargo.toml");
                    assert!(!tool_toml.contents.contains(".workspace"));
                    assert!(!tool_toml.contents.contains("[[bin]]"));
                    assert!(tool_toml.contents.contains("edition = \"2021\""));
                    assert!(tool_toml
                        .contents
                        .contains("license = \"MIT OR Apache-2.0\""));
                    for &dep in tool.shared_deps {
                        match dep {
                            SharedDep::SeqIo => assert!(tool_toml
                                .contents
                                .contains("moonwater-seqio = { path = \"../moonwater-seqio\" }")),
                            SharedDep::BedIo => assert!(tool_toml
                                .contents
                                .contains("moonwater-bedio = { path = \"../moonwater-bedio\" }")),
                            SharedDep::VcfIo => assert!(tool_toml
                                .contents
                                .contains("moonwater-vcfio = { path = \"../moonwater-vcfio\" }")),
                            SharedDep::GffIo => assert!(tool_toml
                                .contents
                                .contains("moonwater-gffio = { path = \"../moonwater-gffio\" }")),
                            SharedDep::Bgzf => assert!(tool_toml
                                .contents
                                .contains("moonwater-bgzf = { path = \"../moonwater-bgzf\" }")),
                            SharedDep::BamIo => assert!(tool_toml
                                .contents
                                .contains("moonwater-bamio = { path = \"../moonwater-bamio\" }")),
                            SharedDep::BcfIo => {
                                assert!(tool_toml.contents.contains(
                                    "moonwater-bcfio = { path = \"../moonwater-bcfio\" }"
                                ));
                                assert!(
                                    files
                                        .iter()
                                        .any(|f| f.rel_path == "moonwater-bgzf/Cargo.toml"),
                                    "{} should emit moonwater-bgzf",
                                    tool.id
                                );
                                assert!(
                                    !files
                                        .iter()
                                        .any(|f| f.rel_path == "moonwater-bamio/Cargo.toml"),
                                    "{} should no longer depend sideways on moonwater-bamio",
                                    tool.id
                                );
                            }
                            SharedDep::BamMerge => assert!(tool_toml.contents.contains(
                                "moonwater-bam-merge = { path = \"../moonwater-bam-merge\" }"
                            )),
                        }
                    }

                    let tool_lib = files
                        .iter()
                        .find(|f| f.rel_path == format!("{}/src/lib.rs", tool.crate_name))
                        .expect("tool src/lib.rs");
                    assert!(tool_lib.contents.contains("#![forbid(unsafe_code)]"));
                    assert!(tool_lib.contents.contains("Provenance notice:"));
                }
            }
        }
    }

    #[test]
    fn list_vendor_formats_all_tools_and_paths() {
        let human = list_vendor_human();
        assert!(human.contains("moonwater.bam-allele-counts@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-bam-allele-counts/Cargo.toml"));
        assert!(human.contains("moonwater.bam-depth@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-bam-depth/Cargo.toml"));
        assert!(human.contains("moonwater.bam-mod-pileup@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-bam-mod-pileup/Cargo.toml"));
        assert!(human.contains("moonwater.bam-stats@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-bam-stats/Cargo.toml"));
        assert!(human.contains("moonwater-bamio/Cargo.toml"));
        assert!(human.contains("moonwater.bed-merge@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-bed-merge/Cargo.toml"));
        assert!(human.contains("moonwater-bedio/Cargo.toml"));
        assert!(human.contains("moonwater.chrom-rename@1.0.0 [single-file]"));
        assert!(human.contains("chrom_rename.rs"));
        assert!(human.contains("moonwater.fastq-pair-check@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-fastq-pair-check/Cargo.toml"));
        assert!(human.contains("moonwater.gff-stats@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-gff-stats/Cargo.toml"));
        assert!(human.contains("moonwater.gff-to-bed@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-gff-to-bed/Cargo.toml"));
        assert!(human.contains("moonwater-gffio/Cargo.toml"));
        assert!(human.contains("moonwater.mlp-infer@1.0.0 [single-file]"));
        assert!(human.contains("mlp_infer.rs"));
        assert!(human.contains("moonwater.seq-detect@1.0.0 [single-file]"));
        assert!(human.contains("seq_detect.rs"));
        assert!(human.contains("moonwater.seq-qual@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-seq-qual/Cargo.toml"));
        assert!(human.contains("moonwater-seqio/Cargo.toml"));
        assert!(human.contains("moonwater.vcf-bed-intersect@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-vcf-bed-intersect/Cargo.toml"));
        assert!(human.contains("moonwater.vcf-filter@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-vcf-filter/Cargo.toml"));
        assert!(human.contains("moonwater.vcf-stats@1.0.0 [path-crates]"));
        assert!(human.contains("moonwater-vcf-stats/Cargo.toml"));
        assert!(human.contains("moonwater-vcfio/Cargo.toml"));

        let parsed = parse_json(&list_vendor_json()).unwrap();
        let arr = parsed.as_array().unwrap();
        assert_eq!(arr.len(), VENDOR_TOOLS.len());
    }
}
