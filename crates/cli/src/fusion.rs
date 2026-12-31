//! Bioinformatics Fusion Compiler IR, static planner, and safe Rust codegen
//! (Constitution Article 13 Phase E prototype).
//!
//! Analyzes a validated Moonwater recipe DAG and lowers eligible streaming waves
//! into single-pass, `#![forbid(unsafe_code)]` fused Rust kernels while preserving
//! exact scientific outputs, error contracts, and provenance receipts:
//!
//! 1. **Shared BAM Fan-Out Fusion (`BamFanoutKernel`)**:
//!    - Fuses multiple consumers reading the same `semantic.alignments.bam-v1`
//!      input port (`moonwater.bam-stats`, `moonwater.bam-depth`,
//!      `moonwater.bam-allele-counts`) into **one** BGZF decompression and **one**
//!      `BamRecordBuf` decode loop.
//!    - Statically computes the provably safe **hoisted BAM predicate**
//!      (`mapped_only`, `primary_only`, `min_mapq`) as the intersection of all
//!      consumers' filter preconditions.
//!    - Works even when a consumer feeds downstream `StageCut` steps (e.g.
//!      `tumor_alleles -> identity_check` in `somatic-panel-tumor-normal-qc`).
//! 2. **Single-Pass Sequence Filter + Fan-Out Fusion (`SeqFilterFanoutKernel`)**:
//!    - Fuses `moonwater.seq-filter` feeding 1..N terminal sinks
//!      (`moonwater.seq-stats`, `moonwater.seq-qual`, `moonwater.seq-kmer`) into
//!      **one** `seqio` parse loop with **zero** intermediate FASTA/FASTQ
//!      re-serialization, **zero** header formatting, and **zero** inter-stage pipes.
//!
//! Any step or wave outside the verified fusible subset falls back cleanly to
//! Moonwater's existing `StreamEdge` / `StageCut` execution plan, and
//! `--inspect-intermediates` always retains the unfused reference path.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::json::{parse_json, JsonValue};
use crate::registry::{RecipeEdgeFlowKind, RecipeWavePlan, ValidatedRecipe};

/// Supported BAM record-level consumer operators for `BamFanoutKernel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BamConsumerKind {
    BamStats,
    BamDepth,
    BamAlleleCounts,
    BamModPileup,
    BamLongreadQc,
    BamBinCounts,
}

impl BamConsumerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BamStats => "bam_stats",
            Self::BamDepth => "bam_depth",
            Self::BamAlleleCounts => "bam_allele_counts",
            Self::BamModPileup => "bam_mod_pileup",
            Self::BamLongreadQc => "bam_longread_qc",
            Self::BamBinCounts => "bam_bin_counts",
        }
    }
}

/// Supported sequence record-level consumer operators for `SeqFilterFanoutKernel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeqConsumerKind {
    SeqStats,
    SeqQual,
    SeqKmer,
}

impl SeqConsumerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SeqStats => "seq_stats",
            Self::SeqQual => "seq_qual",
            Self::SeqKmer => "seq_kmer",
        }
    }
}

/// Sequence stream format statically verified across a fused sequence kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeqFormat {
    Fasta,
    Fastq,
}

impl SeqFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fasta => "fasta",
            Self::Fastq => "fastq",
        }
    }
}

/// Statically proven shared BAM predicate hoisted ahead of per-consumer dispatch.
///
/// Every consumer in a `BamFanoutKernel` is proven to ignore records rejected by
/// this predicate without inspecting CIGAR/sequence/quality bytes or raising errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoistedBamPredicate {
    /// True iff every consumer ignores unmapped (`0x4`), unplaced (`ref_id < 0`), or unpositioned (`pos < 0`) reads.
    pub mapped_only: bool,
    /// True iff every consumer excludes secondary (`0x100`) and supplementary (`0x800`) alignments.
    pub primary_only: bool,
    /// Minimum MAPQ threshold required by *every* consumer (`0` means no hoisted MAPQ filter).
    pub min_mapq: u8,
}

impl HoistedBamPredicate {
    pub fn is_active(self) -> bool {
        self.mapped_only || self.primary_only || self.min_mapq > 0
    }

    pub fn to_json_value(self) -> JsonValue {
        let mut obj = BTreeMap::new();
        obj.insert("mappedOnly".to_string(), JsonValue::Bool(self.mapped_only));
        obj.insert(
            "minMapq".to_string(),
            JsonValue::Int(i64::from(self.min_mapq)),
        );
        obj.insert(
            "primaryOnly".to_string(),
            JsonValue::Bool(self.primary_only),
        );
        JsonValue::Object(obj)
    }
}

/// Static BAM record field-usage mask derived from the consumers in a `BamFanoutKernel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BamFieldMask {
    pub reads_header_fixed: bool,
    pub reads_cigar: bool,
    pub reads_seq: bool,
    pub reads_qual: bool,
    pub reads_general_aux: bool,
}

impl BamFieldMask {
    pub fn to_json_value(self) -> JsonValue {
        let mut obj = BTreeMap::new();
        obj.insert("readsCigar".to_string(), JsonValue::Bool(self.reads_cigar));
        obj.insert(
            "readsGeneralAux".to_string(),
            JsonValue::Bool(self.reads_general_aux),
        );
        obj.insert(
            "readsHeaderFixed".to_string(),
            JsonValue::Bool(self.reads_header_fixed),
        );
        obj.insert("readsQual".to_string(), JsonValue::Bool(self.reads_qual));
        obj.insert("readsSeq".to_string(), JsonValue::Bool(self.reads_seq));
        JsonValue::Object(obj)
    }
}

/// Static sequence record field-usage mask derived from a `SeqFilterFanoutKernel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeqFieldMask {
    pub reads_header: bool,
    pub reads_seq: bool,
    pub reads_qual: bool,
}

impl SeqFieldMask {
    pub fn to_json_value(self) -> JsonValue {
        let mut obj = BTreeMap::new();
        obj.insert(
            "readsHeader".to_string(),
            JsonValue::Bool(self.reads_header),
        );
        obj.insert("readsQual".to_string(), JsonValue::Bool(self.reads_qual));
        obj.insert("readsSeq".to_string(), JsonValue::Bool(self.reads_seq));
        JsonValue::Object(obj)
    }
}

/// One consumer step participating in a [`BamFanoutKernel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BamFanoutConsumer {
    pub step_idx: usize,
    pub step_id: String,
    pub tool_id: String,
    pub kind: BamConsumerKind,
    /// Auxiliary non-BAM port name (`"targets"` for `bam-depth`, `"sites"` for `bam-allele-counts`).
    pub aux_port: Option<String>,
    /// True when this step is a terminal recipe sink; false when it populates a `StageCut` buffer.
    pub is_terminal_sink: bool,
}

/// Fused single-pass BAM fan-out kernel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BamFanoutKernel {
    pub kernel_id: usize,
    pub source_input: String,
    pub aligned_wave: usize,
    pub consumers: Vec<BamFanoutConsumer>,
    pub hoisted_predicate: HoistedBamPredicate,
    pub field_mask: BamFieldMask,
    pub eliminated_bgzf_decodes: usize,
}

/// One terminal consumer step participating in a [`SeqFilterFanoutKernel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeqFanoutConsumer {
    pub step_idx: usize,
    pub step_id: String,
    pub tool_id: String,
    pub kind: SeqConsumerKind,
}

/// Fused single-pass sequence filter + multi-sink fan-out kernel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeqFilterFanoutKernel {
    pub kernel_id: usize,
    pub wave: usize,
    pub filter_step_idx: usize,
    pub filter_step_id: String,
    /// Named external input port (or `None` for legacy single-input recipes).
    pub source_input: Option<String>,
    pub format: SeqFormat,
    pub consumers: Vec<SeqFanoutConsumer>,
    pub field_mask: SeqFieldMask,
    pub eliminated_parses: usize,
    pub eliminated_serializations: usize,
}

/// One fused kernel in a recipe's [`FusionPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FusedKernel {
    BamFanout(BamFanoutKernel),
    SeqFilterFanout(SeqFilterFanoutKernel),
    VcfPipeline(VcfPipelineKernel),
}

/// Supported intermediate record-level VCF operators in a [`VcfPipelineKernel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VcfStageKind {
    VcfNormalize,
    VcfFilter,
    VcfBedIntersect,
}

impl VcfStageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::VcfNormalize => "vcf_normalize",
            Self::VcfFilter => "vcf_filter",
            Self::VcfBedIntersect => "vcf_bed_intersect",
        }
    }
}

/// Static VCF record field-usage mask derived from a [`VcfPipelineKernel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VcfFieldMask {
    pub reads_info: bool,
    pub reads_format_samples: bool,
    pub mutates_alleles_in_place: bool,
}

impl VcfFieldMask {
    pub fn to_json_value(self) -> JsonValue {
        let mut obj = BTreeMap::new();
        obj.insert(
            "mutatesAllelesInPlace".to_string(),
            JsonValue::Bool(self.mutates_alleles_in_place),
        );
        obj.insert(
            "readsFormatSamples".to_string(),
            JsonValue::Bool(self.reads_format_samples),
        );
        obj.insert("readsInfo".to_string(), JsonValue::Bool(self.reads_info));
        JsonValue::Object(obj)
    }
}

/// One intermediate record-level stage in a [`VcfPipelineKernel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcfPipelineStage {
    pub step_idx: usize,
    pub step_id: String,
    pub tool_id: String,
    pub kind: VcfStageKind,
}

/// Fused single-pass linear VCF pipeline (`[normalize | filter | bed-intersect]+ -> vcf-stats`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcfPipelineKernel {
    pub kernel_id: usize,
    pub aligned_wave: usize,
    /// Named external input port for the head stage's VCF stream (`None` for single-input recipes).
    pub source_input: Option<String>,
    pub stages: Vec<VcfPipelineStage>,
    pub sink_step_idx: usize,
    pub sink_step_id: String,
    pub field_mask: VcfFieldMask,
    pub eliminated_parses: usize,
    pub eliminated_serializations: usize,
}

impl FusedKernel {
    pub fn kernel_id(&self) -> usize {
        match self {
            Self::BamFanout(k) => k.kernel_id,
            Self::SeqFilterFanout(k) => k.kernel_id,
            Self::VcfPipeline(k) => k.kernel_id,
        }
    }

    pub fn wave(&self) -> usize {
        match self {
            Self::BamFanout(k) => k.aligned_wave,
            Self::SeqFilterFanout(k) => k.wave,
            Self::VcfPipeline(k) => k.aligned_wave,
        }
    }

    pub fn claimed_steps(&self) -> Vec<usize> {
        match self {
            Self::BamFanout(k) => k.consumers.iter().map(|c| c.step_idx).collect(),
            Self::SeqFilterFanout(k) => {
                let mut v = Vec::with_capacity(1 + k.consumers.len());
                v.push(k.filter_step_idx);
                v.extend(k.consumers.iter().map(|c| c.step_idx));
                v
            }
            Self::VcfPipeline(k) => {
                let mut v = Vec::with_capacity(k.stages.len() + 1);
                v.extend(k.stages.iter().map(|s| s.step_idx));
                v.push(k.sink_step_idx);
                v
            }
        }
    }

    pub fn to_json_value(&self) -> JsonValue {
        let mut obj = BTreeMap::new();
        match self {
            Self::BamFanout(k) => {
                obj.insert(
                    "kind".to_string(),
                    JsonValue::String("bamFanout".to_string()),
                );
                obj.insert("kernelId".to_string(), JsonValue::Int(k.kernel_id as i64));
                obj.insert(
                    "sourceInput".to_string(),
                    JsonValue::String(k.source_input.clone()),
                );
                obj.insert(
                    "alignedWave".to_string(),
                    JsonValue::Int(k.aligned_wave as i64),
                );
                obj.insert(
                    "eliminatedBgzfDecodes".to_string(),
                    JsonValue::Int(k.eliminated_bgzf_decodes as i64),
                );
                obj.insert(
                    "hoistedPredicate".to_string(),
                    k.hoisted_predicate.to_json_value(),
                );
                obj.insert("fieldMask".to_string(), k.field_mask.to_json_value());
                let consumers = k
                    .consumers
                    .iter()
                    .map(|c| {
                        let mut co = BTreeMap::new();
                        co.insert("stepId".to_string(), JsonValue::String(c.step_id.clone()));
                        co.insert("toolId".to_string(), JsonValue::String(c.tool_id.clone()));
                        co.insert(
                            "operator".to_string(),
                            JsonValue::String(c.kind.as_str().to_string()),
                        );
                        co.insert(
                            "isTerminalSink".to_string(),
                            JsonValue::Bool(c.is_terminal_sink),
                        );
                        JsonValue::Object(co)
                    })
                    .collect();
                obj.insert("consumers".to_string(), JsonValue::Array(consumers));
            }
            Self::SeqFilterFanout(k) => {
                obj.insert(
                    "kind".to_string(),
                    JsonValue::String("seqFilterFanout".to_string()),
                );
                obj.insert("kernelId".to_string(), JsonValue::Int(k.kernel_id as i64));
                obj.insert("wave".to_string(), JsonValue::Int(k.wave as i64));
                obj.insert(
                    "filterStepId".to_string(),
                    JsonValue::String(k.filter_step_id.clone()),
                );
                obj.insert(
                    "sourceInput".to_string(),
                    match &k.source_input {
                        Some(s) => JsonValue::String(s.clone()),
                        None => JsonValue::String("input".to_string()),
                    },
                );
                obj.insert(
                    "format".to_string(),
                    JsonValue::String(k.format.as_str().to_string()),
                );
                obj.insert(
                    "eliminatedParses".to_string(),
                    JsonValue::Int(k.eliminated_parses as i64),
                );
                obj.insert(
                    "eliminatedSerializations".to_string(),
                    JsonValue::Int(k.eliminated_serializations as i64),
                );
                obj.insert("fieldMask".to_string(), k.field_mask.to_json_value());
                let consumers = k
                    .consumers
                    .iter()
                    .map(|c| {
                        let mut co = BTreeMap::new();
                        co.insert("stepId".to_string(), JsonValue::String(c.step_id.clone()));
                        co.insert("toolId".to_string(), JsonValue::String(c.tool_id.clone()));
                        co.insert(
                            "operator".to_string(),
                            JsonValue::String(c.kind.as_str().to_string()),
                        );
                        JsonValue::Object(co)
                    })
                    .collect();
                obj.insert("consumers".to_string(), JsonValue::Array(consumers));
            }
            Self::VcfPipeline(k) => {
                obj.insert(
                    "kind".to_string(),
                    JsonValue::String("vcfPipeline".to_string()),
                );
                obj.insert("kernelId".to_string(), JsonValue::Int(k.kernel_id as i64));
                obj.insert(
                    "alignedWave".to_string(),
                    JsonValue::Int(k.aligned_wave as i64),
                );
                obj.insert(
                    "sourceInput".to_string(),
                    match &k.source_input {
                        Some(s) => JsonValue::String(s.clone()),
                        None => JsonValue::String("input".to_string()),
                    },
                );
                obj.insert(
                    "sinkStepId".to_string(),
                    JsonValue::String(k.sink_step_id.clone()),
                );
                obj.insert(
                    "eliminatedParses".to_string(),
                    JsonValue::Int(k.eliminated_parses as i64),
                );
                obj.insert(
                    "eliminatedSerializations".to_string(),
                    JsonValue::Int(k.eliminated_serializations as i64),
                );
                obj.insert("fieldMask".to_string(), k.field_mask.to_json_value());
                let stages = k
                    .stages
                    .iter()
                    .map(|s| {
                        let mut so = BTreeMap::new();
                        so.insert("stepId".to_string(), JsonValue::String(s.step_id.clone()));
                        so.insert("toolId".to_string(), JsonValue::String(s.tool_id.clone()));
                        so.insert(
                            "operator".to_string(),
                            JsonValue::String(s.kind.as_str().to_string()),
                        );
                        JsonValue::Object(so)
                    })
                    .collect();
                obj.insert("stages".to_string(), JsonValue::Array(stages));
            }
        }
        JsonValue::Object(obj)
    }
}

/// Complete static fusion analysis plan for a validated Moonwater recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FusionPlan {
    pub schema_version: &'static str,
    pub kernels: Vec<FusedKernel>,
    /// Ordered list of step IDs that remain on standard `StreamEdge`/`StageCut` execution.
    pub unfused_steps: Vec<String>,
}

impl FusionPlan {
    pub fn has_fused_kernels(&self) -> bool {
        !self.kernels.is_empty()
    }

    pub fn needs_bamio(&self) -> bool {
        self.kernels
            .iter()
            .any(|k| matches!(k, FusedKernel::BamFanout(_)))
    }

    pub fn needs_seqio(&self) -> bool {
        self.kernels
            .iter()
            .any(|k| matches!(k, FusedKernel::SeqFilterFanout(_)))
    }

    pub fn needs_vcfio(&self) -> bool {
        self.kernels
            .iter()
            .any(|k| matches!(k, FusedKernel::VcfPipeline(_)))
    }

    pub fn claimed_step_set(&self) -> BTreeSet<usize> {
        let mut set = BTreeSet::new();
        for k in &self.kernels {
            for idx in k.claimed_steps() {
                set.insert(idx);
            }
        }
        set
    }

    pub fn to_json_value(&self) -> JsonValue {
        let mut obj = BTreeMap::new();
        obj.insert(
            "schemaVersion".to_string(),
            JsonValue::String(self.schema_version.to_string()),
        );
        obj.insert(
            "fusedKernelCount".to_string(),
            JsonValue::Int(self.kernels.len() as i64),
        );
        obj.insert(
            "kernels".to_string(),
            JsonValue::Array(
                self.kernels
                    .iter()
                    .map(FusedKernel::to_json_value)
                    .collect(),
            ),
        );
        obj.insert(
            "unfusedSteps".to_string(),
            JsonValue::Array(
                self.unfused_steps
                    .iter()
                    .cloned()
                    .map(JsonValue::String)
                    .collect(),
            ),
        );
        JsonValue::Object(obj)
    }
}

fn parse_bam_consumer_predicate(
    kind: BamConsumerKind,
    config_canonical: &str,
) -> HoistedBamPredicate {
    match kind {
        BamConsumerKind::BamStats | BamConsumerKind::BamLongreadQc => HoistedBamPredicate {
            mapped_only: false,
            primary_only: false,
            min_mapq: 0,
        },
        BamConsumerKind::BamBinCounts => {
            let parsed = parse_json(config_canonical).ok();
            let map = parsed.as_ref().and_then(JsonValue::as_object);
            let min_mapq = map
                .and_then(|m| match m.get("minMapq") {
                    Some(JsonValue::Int(v)) => u8::try_from(*v).ok(),
                    _ => None,
                })
                .unwrap_or(20);
            let exclude_flags = map
                .and_then(|m| match m.get("excludeFlags") {
                    Some(JsonValue::Int(v)) => u16::try_from(*v).ok(),
                    _ => None,
                })
                .unwrap_or(0x0704);
            HoistedBamPredicate {
                mapped_only: true,
                primary_only: (exclude_flags & 0x0900) == 0x0900,
                min_mapq,
            }
        }
        BamConsumerKind::BamDepth
        | BamConsumerKind::BamAlleleCounts
        | BamConsumerKind::BamModPileup => {
            let parsed = parse_json(config_canonical).ok();
            let map = parsed.as_ref().and_then(JsonValue::as_object);
            let primary_only = map
                .and_then(|m| match m.get("primaryOnly") {
                    Some(JsonValue::Bool(b)) => Some(*b),
                    _ => None,
                })
                .unwrap_or(true);
            let min_mapq = map
                .and_then(|m| match m.get("minMapq") {
                    Some(JsonValue::Int(v)) => u8::try_from(*v).ok(),
                    _ => None,
                })
                .unwrap_or(0);
            HoistedBamPredicate {
                mapped_only: true,
                primary_only,
                min_mapq,
            }
        }
    }
}

fn parse_seq_format(config_canonical: &str) -> Option<SeqFormat> {
    let parsed = parse_json(config_canonical).ok()?;
    let fmt = parsed.as_object()?.get("format")?.as_str()?;
    match fmt {
        "fasta" => Some(SeqFormat::Fasta),
        "fastq" => Some(SeqFormat::Fastq),
        _ => None,
    }
}

fn classify_bam_consumer(
    tool_id: &str,
    tool_version: &str,
    to_port: &str,
) -> Option<(BamConsumerKind, Option<&'static str>)> {
    match (tool_id, tool_version, to_port) {
        ("moonwater.bam-stats", "1.0.0", "alignments" | "input") => {
            Some((BamConsumerKind::BamStats, None))
        }
        ("moonwater.bam-depth", "1.0.0", "alignments") => {
            Some((BamConsumerKind::BamDepth, Some("targets")))
        }
        ("moonwater.bam-allele-counts", "1.0.0", "alignments") => {
            Some((BamConsumerKind::BamAlleleCounts, Some("sites")))
        }
        ("moonwater.bam-mod-pileup", "1.0.0", "alignments") => {
            Some((BamConsumerKind::BamModPileup, None))
        }
        ("moonwater.bam-longread-qc", "0.1.0", "alignments") => {
            Some((BamConsumerKind::BamLongreadQc, Some("targets")))
        }
        ("moonwater.bam-bin-counts", "0.1.0", "alignments") => {
            Some((BamConsumerKind::BamBinCounts, Some("windows")))
        }
        _ => None,
    }
}

fn classify_seq_consumer(
    tool_id: &str,
    tool_version: &str,
    config_canonical: &str,
    expected_format: SeqFormat,
) -> Option<SeqConsumerKind> {
    if tool_version != "1.0.0" {
        return None;
    }
    match tool_id {
        "moonwater.seq-stats" => (parse_seq_format(config_canonical) == Some(expected_format))
            .then_some(SeqConsumerKind::SeqStats),
        "moonwater.seq-kmer" => (parse_seq_format(config_canonical) == Some(expected_format))
            .then_some(SeqConsumerKind::SeqKmer),
        "moonwater.seq-qual" => {
            (expected_format == SeqFormat::Fastq).then_some(SeqConsumerKind::SeqQual)
        }
        _ => None,
    }
}

/// Statically analyze a validated Moonwater recipe and produce a verified [`FusionPlan`].
pub fn plan_recipe_fusion(validated: &ValidatedRecipe, wave_plan: &RecipeWavePlan) -> FusionPlan {
    let n = validated.ordered_steps.len();
    let step_idx_by_id: BTreeMap<&str, usize> = validated
        .ordered_steps
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();

    let mut incoming_edges: Vec<Vec<(usize, &str, RecipeEdgeFlowKind)>> = vec![Vec::new(); n];
    let mut outgoing_edges: Vec<Vec<(usize, &str, RecipeEdgeFlowKind)>> = vec![Vec::new(); n];
    for (edge, &kind) in validated.edges.iter().zip(&wave_plan.edge_kinds) {
        incoming_edges[edge.to_step].push((edge.from_step, edge.to_port.as_str(), kind));
        outgoing_edges[edge.from_step].push((edge.to_step, edge.to_port.as_str(), kind));
    }

    let mut claimed = vec![false; n];
    let mut kernels: Vec<FusedKernel> = Vec::new();
    let mut next_kernel_id: usize = 0;

    // -------------------------------------------------------------------------
    // Pass 1: Shared external BAM fan-out fusion (`BamFanoutKernel`)
    // -------------------------------------------------------------------------
    if validated.has_explicit_inputs() {
        let mut by_ext: BTreeMap<&str, Vec<(usize, &str)>> = BTreeMap::new();
        for b in &validated.inputs {
            let idx = step_idx_by_id[b.to_step.as_str()];
            by_ext
                .entry(b.name.as_str())
                .or_default()
                .push((idx, b.to_port.as_str()));
        }

        for (ext_name, mut bindings) in by_ext {
            if bindings.len() < 2 {
                continue;
            }
            bindings.sort_by_key(|&(idx, _)| idx);

            let mut seen_steps = BTreeSet::new();
            let mut consumers = Vec::with_capacity(bindings.len());
            let mut eligible = true;

            for &(idx, to_port) in &bindings {
                if !seen_steps.insert(idx) || claimed[idx] {
                    eligible = false;
                    break;
                }
                let step = &validated.ordered_steps[idx];
                let Some((kind, aux_port)) =
                    classify_bam_consumer(step.tool.id, step.tool.version, to_port)
                else {
                    eligible = false;
                    break;
                };
                // Must not have any incoming or outgoing `StreamEdge` (StageCut is allowed!).
                let has_stream_in = incoming_edges[idx]
                    .iter()
                    .any(|&(_, _, fk)| matches!(fk, RecipeEdgeFlowKind::StreamEdge));
                let has_stream_out = outgoing_edges[idx]
                    .iter()
                    .any(|&(_, _, fk)| matches!(fk, RecipeEdgeFlowKind::StreamEdge));
                if has_stream_in || has_stream_out {
                    eligible = false;
                    break;
                }
                consumers.push(BamFanoutConsumer {
                    step_idx: idx,
                    step_id: step.id.clone(),
                    tool_id: step.tool.id.to_string(),
                    kind,
                    aux_port: aux_port.map(str::to_string),
                    is_terminal_sink: validated.children[idx].is_empty(),
                });
            }

            if !eligible || consumers.len() < 2 {
                continue;
            }

            // Compute provably safe intersection of all consumers' BAM predicates.
            let mut mapped_only = true;
            let mut primary_only = true;
            let mut min_mapq = u8::MAX;
            let mut reads_seq = false;
            let mut reads_qual = false;
            let mut reads_general_aux = false;

            for c in &consumers {
                let pred = parse_bam_consumer_predicate(
                    c.kind,
                    &validated.ordered_steps[c.step_idx].config_canonical,
                );
                mapped_only &= pred.mapped_only;
                primary_only &= pred.primary_only;
                min_mapq = min_mapq.min(pred.min_mapq);
                match c.kind {
                    BamConsumerKind::BamAlleleCounts => {
                        reads_seq = true;
                        reads_qual = true;
                    }
                    BamConsumerKind::BamModPileup => {
                        reads_seq = true;
                        reads_general_aux = true;
                    }
                    BamConsumerKind::BamLongreadQc => {
                        reads_general_aux = true;
                    }
                    _ => {}
                }
            }
            if !mapped_only {
                primary_only = false;
                min_mapq = 0;
            }

            // Align the fused kernel to the latest wave among its consumers so
            // every upstream `StageCut` auxiliary input (e.g. merged/masked BED)
            // is guaranteed ready before streaming the BAM once.
            let aligned_wave = consumers
                .iter()
                .map(|c| wave_plan.wave_of_step[c.step_idx])
                .max()
                .unwrap_or(0);

            for c in &consumers {
                claimed[c.step_idx] = true;
            }

            let eliminated_bgzf_decodes = consumers.len() - 1;
            kernels.push(FusedKernel::BamFanout(BamFanoutKernel {
                kernel_id: next_kernel_id,
                source_input: ext_name.to_string(),
                aligned_wave,
                consumers,
                hoisted_predicate: HoistedBamPredicate {
                    mapped_only,
                    primary_only,
                    min_mapq,
                },
                field_mask: BamFieldMask {
                    reads_header_fixed: true,
                    reads_cigar: true,
                    reads_seq,
                    reads_qual,
                    reads_general_aux,
                },
                eliminated_bgzf_decodes,
            }));
            next_kernel_id += 1;
        }
    }

    // -------------------------------------------------------------------------
    // Pass 2: Single-pass sequence filter + fan-out fusion (`SeqFilterFanoutKernel`)
    // -------------------------------------------------------------------------
    for idx in 0..n {
        if claimed[idx] {
            continue;
        }
        let step = &validated.ordered_steps[idx];
        if step.tool.id != "moonwater.seq-filter" || step.tool.version != "1.0.0" {
            continue;
        }
        if !incoming_edges[idx].is_empty() {
            continue;
        }
        let Some(format) = parse_seq_format(&step.config_canonical) else {
            continue;
        };
        let outs = &outgoing_edges[idx];
        if outs.is_empty() {
            continue;
        }

        // Source external input (must be single root or single named input port).
        let source_input = if validated.has_explicit_inputs() {
            let matching: Vec<&str> = validated
                .inputs
                .iter()
                .filter(|b| step_idx_by_id[b.to_step.as_str()] == idx)
                .map(|b| b.name.as_str())
                .collect();
            if matching.len() != 1 {
                continue;
            }
            Some(matching[0].to_string())
        } else if idx == 0 {
            None
        } else {
            continue;
        };

        let mut consumers = Vec::with_capacity(outs.len());
        let mut eligible = true;
        for &(kid_idx, _, fk) in outs {
            if claimed[kid_idx]
                || !matches!(fk, RecipeEdgeFlowKind::StreamEdge)
                || !validated.children[kid_idx].is_empty()
                || incoming_edges[kid_idx].len() != 1
            {
                eligible = false;
                break;
            }
            let kid = &validated.ordered_steps[kid_idx];
            let Some(kind) =
                classify_seq_consumer(kid.tool.id, kid.tool.version, &kid.config_canonical, format)
            else {
                eligible = false;
                break;
            };
            consumers.push(SeqFanoutConsumer {
                step_idx: kid_idx,
                step_id: kid.id.clone(),
                tool_id: kid.tool.id.to_string(),
                kind,
            });
        }
        if !eligible || consumers.is_empty() {
            continue;
        }
        consumers.sort_by_key(|c| c.step_idx);

        let reads_qual = consumers
            .iter()
            .any(|c| matches!(c.kind, SeqConsumerKind::SeqQual));

        claimed[idx] = true;
        for c in &consumers {
            claimed[c.step_idx] = true;
        }
        let eliminated_parses = consumers.len();
        kernels.push(FusedKernel::SeqFilterFanout(SeqFilterFanoutKernel {
            kernel_id: next_kernel_id,
            wave: wave_plan.wave_of_step[idx],
            filter_step_idx: idx,
            filter_step_id: step.id.clone(),
            source_input,
            format,
            consumers,
            field_mask: SeqFieldMask {
                reads_header: false,
                reads_seq: true,
                reads_qual,
            },
            eliminated_parses,
            eliminated_serializations: 1,
        }));
        next_kernel_id += 1;
    }

    // -------------------------------------------------------------------------
    // Pass 3: Single-pass linear VCF pipeline fusion (`VcfPipelineKernel`)
    //   `[vcf-normalize | vcf-filter | vcf-bed-intersect]+ -> vcf-stats`
    // -------------------------------------------------------------------------
    for sink_idx in 0..n {
        if claimed[sink_idx] {
            continue;
        }
        let sink_step = &validated.ordered_steps[sink_idx];
        if sink_step.tool.id != "moonwater.vcf-stats" || sink_step.tool.version != "1.0.0" {
            continue;
        }
        if !validated.children[sink_idx].is_empty() || incoming_edges[sink_idx].len() != 1 {
            continue;
        }

        let mut rev_stages: Vec<VcfPipelineStage> = Vec::new();
        let mut cur_from = incoming_edges[sink_idx][0].0;
        let mut valid_chain = true;

        loop {
            if claimed[cur_from] || validated.children[cur_from].len() != 1 {
                valid_chain = false;
                break;
            }
            let st = &validated.ordered_steps[cur_from];
            if st.tool.version != "1.0.0" {
                valid_chain = false;
                break;
            }
            let Some((kind, vcf_port, aux_port)) = (match st.tool.id {
                "moonwater.vcf-normalize" => {
                    Some((VcfStageKind::VcfNormalize, "variants", Some("reference")))
                }
                "moonwater.vcf-filter" => Some((VcfStageKind::VcfFilter, "variants", None)),
                "moonwater.vcf-bed-intersect" => {
                    Some((VcfStageKind::VcfBedIntersect, "variants", Some("regions")))
                }
                _ => None,
            }) else {
                valid_chain = false;
                break;
            };

            let mut prev_vcf_step: Option<usize> = None;
            for &(from_idx, to_port, fk) in &incoming_edges[cur_from] {
                if Some(to_port) == aux_port {
                    if !matches!(fk, RecipeEdgeFlowKind::StageCut) {
                        valid_chain = false;
                        break;
                    }
                } else if to_port == vcf_port || to_port == "input" {
                    if prev_vcf_step.replace(from_idx).is_some() {
                        valid_chain = false;
                        break;
                    }
                } else {
                    valid_chain = false;
                    break;
                }
            }
            if !valid_chain {
                break;
            }

            rev_stages.push(VcfPipelineStage {
                step_idx: cur_from,
                step_id: st.id.clone(),
                tool_id: st.tool.id.to_string(),
                kind,
            });

            if let Some(prev) = prev_vcf_step {
                cur_from = prev;
            } else {
                break;
            }
        }

        if !valid_chain || rev_stages.is_empty() {
            continue;
        }
        rev_stages.reverse();
        let head_idx = rev_stages[0].step_idx;

        let head_aux_port = match rev_stages[0].kind {
            VcfStageKind::VcfNormalize => Some("reference"),
            VcfStageKind::VcfBedIntersect => Some("regions"),
            VcfStageKind::VcfFilter => None,
        };
        let source_input = if validated.has_explicit_inputs() {
            let vcf_bindings: Vec<&str> = validated
                .inputs
                .iter()
                .filter(|b| {
                    step_idx_by_id[b.to_step.as_str()] == head_idx
                        && Some(b.to_port.as_str()) != head_aux_port
                })
                .map(|b| b.name.as_str())
                .collect();
            if vcf_bindings.len() != 1 {
                continue;
            }
            Some(vcf_bindings[0].to_string())
        } else if head_idx == 0 {
            None
        } else {
            continue;
        };

        let aligned_wave = rev_stages
            .iter()
            .map(|s| wave_plan.wave_of_step[s.step_idx])
            .chain(std::iter::once(wave_plan.wave_of_step[sink_idx]))
            .max()
            .unwrap_or(0);

        let mut reads_info = parse_json(&sink_step.config_canonical)
            .ok()
            .and_then(|v| match v.as_object()?.get("includeSvBreakdown") {
                Some(JsonValue::Bool(b)) => Some(*b),
                _ => None,
            })
            .unwrap_or(false);
        let mut reads_format_samples = false;
        let mut mutates_alleles_in_place = false;
        for s in &rev_stages {
            match s.kind {
                VcfStageKind::VcfNormalize => mutates_alleles_in_place = true,
                VcfStageKind::VcfBedIntersect => {
                    if let Ok(v) = parse_json(&validated.ordered_steps[s.step_idx].config_canonical)
                    {
                        if matches!(
                            v.as_object().and_then(|m| m.get("useSvEnd")),
                            Some(JsonValue::Bool(true))
                        ) {
                            reads_info = true;
                        }
                    }
                }
                VcfStageKind::VcfFilter => {
                    if let Ok(cfg) = moonwater_vcf_filter::parse_config(
                        validated.ordered_steps[s.step_idx]
                            .config_canonical
                            .as_bytes(),
                    ) {
                        if cfg.has_somatic_format_filters() {
                            reads_format_samples = true;
                        }
                    }
                }
            }
        }

        for s in &rev_stages {
            claimed[s.step_idx] = true;
        }
        claimed[sink_idx] = true;

        let eliminated_parses = rev_stages.len();
        let eliminated_serializations = rev_stages.len();
        kernels.push(FusedKernel::VcfPipeline(VcfPipelineKernel {
            kernel_id: next_kernel_id,
            aligned_wave,
            source_input,
            stages: rev_stages,
            sink_step_idx: sink_idx,
            sink_step_id: sink_step.id.clone(),
            field_mask: VcfFieldMask {
                reads_info,
                reads_format_samples,
                mutates_alleles_in_place,
            },
            eliminated_parses,
            eliminated_serializations,
        }));
        next_kernel_id += 1;
    }

    let unfused_steps = validated
        .ordered_steps
        .iter()
        .enumerate()
        .filter(|&(idx, _)| !claimed[idx])
        .map(|(_, s)| s.id.clone())
        .collect();

    FusionPlan {
        schema_version: "1",
        kernels,
        unfused_steps,
    }
}

fn rust_str(s: &str) -> String {
    format!("{s:?}")
}

/// Emit `#![forbid(unsafe_code)]` Rust functions implementing every fused kernel
/// in `plan`, plus metadata constants and a unified wave dispatcher invoked by
/// both `execute_waves_native` (native) and `execute_topological` (WASM/WASI).
pub fn emit_fused_kernels_rust(plan: &FusionPlan, validated: &ValidatedRecipe) -> String {
    let claimed = plan.claimed_step_set();
    let mut claimed_lit = String::new();
    for idx in 0..validated.ordered_steps.len() {
        let _ = write!(claimed_lit, "{}, ", claimed.contains(&idx));
    }

    let mut out = String::new();
    let _ = writeln!(
        out,
        "\n/// Steps executed inside a fused bioinformatics kernel (Constitution Article 13 Phase E)."
    );
    let _ = writeln!(
        out,
        "pub const FUSED_STEP_MASK: &[bool] = &[{claimed_lit}];"
    );
    let _ = writeln!(
        out,
        "pub const FUSED_KERNEL_COUNT: usize = {};",
        plan.kernels.len()
    );

    if !plan.has_fused_kernels() {
        out.push_str(
            r#"
#[allow(clippy::too_many_arguments)]
fn run_fused_kernels_for_wave<R: BufRead + Send>(
    _wave_idx: usize,
    _single_root_reader: &mut Option<R>,
    _ext_readers: &mut Option<&mut BTreeMap<String, Box<dyn BufRead + Send>>>,
    _remaining_ext_consumers: &mut HashMap<&str, usize>,
    _ext_buffers: &mut HashMap<String, Arc<[u8]>>,
    _stage_cut_in: &[Vec<(usize, &str)>],
    _stage_cut_buffers: &mut [Option<Arc<[u8]>>],
    _remaining_stage_cut_consumers: &mut [usize],
    _external_bindings: &[Vec<(&str, &str)>],
    _sink_outputs: &mut Vec<(usize, Vec<u8>)>,
    _limits: &ExecLimits,
) -> Result<(), RunnerError> {
    Ok(())
}
"#,
        );
        return out;
    }

    // Emit BAM error mapper helper if any `BamFanoutKernel` is present.
    if plan.needs_bamio() {
        out.push_str(
            r#"
fn map_bamio_err(err: moonwater_bamio::BamError) -> RunnerError {
    let code = err.exit_code();
    let kind = err.kind_name();
    let msg = err.to_string();
    let rec = err.record_index();
    match code {
        1 => RunnerError::io(msg),
        4 => RunnerError::limit(kind, msg),
        _ => RunnerError::input(kind, msg, None, rec),
    }
}
"#,
        );
    }

    // Emit each concrete kernel function.
    for kernel in &plan.kernels {
        match kernel {
            FusedKernel::BamFanout(k) => emit_bam_fanout_kernel(&mut out, k),
            FusedKernel::SeqFilterFanout(k) => emit_seq_filter_fanout_kernel(&mut out, k),
            FusedKernel::VcfPipeline(k) => emit_vcf_pipeline_kernel(&mut out, k),
        }
    }

    // Emit unified wave dispatcher called by both native and WASM runners.
    out.push_str(
        r#"
#[allow(clippy::too_many_arguments)]
fn run_fused_kernels_for_wave<R: BufRead + Send>(
    wave_idx: usize,
    single_root_reader: &mut Option<R>,
    ext_readers: &mut Option<&mut BTreeMap<String, Box<dyn BufRead + Send>>>,
    remaining_ext_consumers: &mut HashMap<&str, usize>,
    ext_buffers: &mut HashMap<String, Arc<[u8]>>,
    stage_cut_in: &[Vec<(usize, &str)>],
    stage_cut_buffers: &mut [Option<Arc<[u8]>>],
    remaining_stage_cut_consumers: &mut [usize],
    external_bindings: &[Vec<(&str, &str)>],
    sink_outputs: &mut Vec<(usize, Vec<u8>)>,
    limits: &ExecLimits,
) -> Result<(), RunnerError> {
"#,
    );

    for kernel in &plan.kernels {
        match kernel {
            FusedKernel::BamFanout(k) => {
                let _ = writeln!(
                    out,
                    "    if wave_idx == {} {{ run_fused_bam_fanout_{}(&mut *ext_readers, &mut *remaining_ext_consumers, &mut *ext_buffers, stage_cut_in, &mut *stage_cut_buffers, &mut *remaining_stage_cut_consumers, external_bindings, &mut *sink_outputs, limits)?; }}",
                    k.aligned_wave, k.kernel_id
                );
            }
            FusedKernel::SeqFilterFanout(k) => {
                let _ = writeln!(
                    out,
                    "    if wave_idx == {} {{ run_fused_seq_fanout_{}(&mut *single_root_reader, &mut *ext_readers, &mut *remaining_ext_consumers, &mut *ext_buffers, &mut *sink_outputs, limits)?; }}",
                    k.wave, k.kernel_id
                );
            }
            FusedKernel::VcfPipeline(k) => {
                let _ = writeln!(
                    out,
                    "    if wave_idx == {} {{ run_fused_vcf_pipeline_{}(&mut *single_root_reader, &mut *ext_readers, &mut *remaining_ext_consumers, &mut *ext_buffers, stage_cut_in, &mut *stage_cut_buffers, &mut *remaining_stage_cut_consumers, external_bindings, &mut *sink_outputs, limits)?; }}",
                    k.aligned_wave, k.kernel_id
                );
            }
        }
    }

    out.push_str("    Ok(())\n}\n");
    out
}

fn emit_bam_fanout_kernel(out: &mut String, k: &BamFanoutKernel) {
    let kid = k.kernel_id;
    let src_lit = rust_str(&k.source_input);
    let _ = writeln!(
        out,
        "\n/// Fused single-pass BAM fan-out kernel #{kid} on input `{}`.",
        k.source_input
    );
    let _ = writeln!(
        out,
        "/// Eliminates {} redundant BGZF decompression(s) + BAM decode(s).",
        k.eliminated_bgzf_decodes
    );
    let _ = writeln!(
        out,
        "/// Hoisted predicate: mapped_only={}, primary_only={}, min_mapq={}.",
        k.hoisted_predicate.mapped_only,
        k.hoisted_predicate.primary_only,
        k.hoisted_predicate.min_mapq
    );
    let _ = writeln!(
        out,
        r#"#[allow(clippy::too_many_arguments)]
fn run_fused_bam_fanout_{kid}(
    ext_readers: &mut Option<&mut BTreeMap<String, Box<dyn BufRead + Send>>>,
    remaining_ext_consumers: &mut HashMap<&str, usize>,
    ext_buffers: &mut HashMap<String, Arc<[u8]>>,
    stage_cut_in: &[Vec<(usize, &str)>],
    stage_cut_buffers: &mut [Option<Arc<[u8]>>],
    remaining_stage_cut_consumers: &mut [usize],
    external_bindings: &[Vec<(&str, &str)>],
    sink_outputs: &mut Vec<(usize, Vec<u8>)>,
    limits: &ExecLimits,
) -> Result<(), RunnerError> {{
    let mut bam_input = ext_readers
        .as_mut()
        .expect("external readers present for fused BAM fan-out")
        .remove({src_lit})
        .ok_or_else(|| RunnerError::usage("missing required input port").with_port({src_lit}))?;
    if let Some(rem) = remaining_ext_consumers.get_mut({src_lit}) {{
        *rem = 0;
    }}
"#
    );

    // Helper to acquire each consumer's non-BAM auxiliary input (`targets` / `sites`).
    for (ci, c) in k.consumers.iter().enumerate() {
        let sidx = c.step_idx;
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            BamConsumerKind::BamStats => {
                let _ = writeln!(
                    out,
                    r#"    let cfg_{ci} = moonwater_bam_stats::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let mut sink_{ci} = moonwater_bam_stats::BamStatsRecordSink::new(cfg_{ci});"#
                );
            }
            BamConsumerKind::BamDepth => {
                let _ = writeln!(
                    out,
                    r#"    let cfg_{ci} = moonwater_bam_depth::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let lim_{ci} = moonwater_bam_depth::Limits::new(limits.max_decompressed_bytes, moonwater_bam_depth::DEFAULT_MAX_TOTAL_TARGET_BASES, limits.max_line_bytes, limits.max_records).with_threads(1);
    let mut aux_reader_{ci}: Option<Box<dyn BufRead + Send>> = None;
    if let Some(ref mut raw_ext) = ext_readers {{
        for &(other_ext, to_port) in &external_bindings[{sidx}] {{
            if to_port == "targets" {{
                aux_reader_{ci} = Some(acquire_ext_reader(other_ext, raw_ext, remaining_ext_consumers, ext_buffers, limits)?);
            }}
        }}
    }}
    for &(from_idx, to_port) in &stage_cut_in[{sidx}] {{
        if to_port == "targets" {{
            let buf = stage_cut_buffers[from_idx].as_ref().expect("StageCut buffer populated in prior wave");
            aux_reader_{ci} = Some(Box::new(Cursor::new(Arc::clone(buf))));
            remaining_stage_cut_consumers[from_idx] -= 1;
            if remaining_stage_cut_consumers[from_idx] == 0 {{
                stage_cut_buffers[from_idx] = None;
            }}
        }}
    }}
    let aux_reader_{ci} = aux_reader_{ci}.ok_or_else(|| RunnerError::usage("missing required input port `targets`").with_step({step_id_lit}).with_tool({tool_id_lit}).with_port("targets"))?;
    let mut sink_{ci} = moonwater_bam_depth::BamDepthRecordSink::new(aux_reader_{ci}, cfg_{ci}, &lim_{ci}).map_err(|err| {{
        let mut e = match &err {{
            moonwater_bam_depth::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
            moonwater_bam_depth::Error::Io(io_e) => RunnerError::io(io_e.to_string()),
            moonwater_bam_depth::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => RunnerError::io(err.to_string()),
            moonwater_bam_depth::Error::BedIo(bed_err) if kind_tag(&format!("{{:?}}", bed_err.kind())) == "Io" => RunnerError::io(err.to_string()),
            _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
            _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),
        }};
        if let Some(p) = err.port() {{ e = e.with_port_if_none(p); }}
        e.with_step({step_id_lit}).with_tool({tool_id_lit})
    }})?;"#
                );
            }
            BamConsumerKind::BamAlleleCounts => {
                let _ = writeln!(
                    out,
                    r#"    let cfg_{ci} = moonwater_bam_allele_counts::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let lim_{ci} = moonwater_bam_allele_counts::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records).with_threads(1);
    let mut aux_reader_{ci}: Option<Box<dyn BufRead + Send>> = None;
    if let Some(ref mut raw_ext) = ext_readers {{
        for &(other_ext, to_port) in &external_bindings[{sidx}] {{
            if to_port == "sites" {{
                aux_reader_{ci} = Some(acquire_ext_reader(other_ext, raw_ext, remaining_ext_consumers, ext_buffers, limits)?);
            }}
        }}
    }}
    for &(from_idx, to_port) in &stage_cut_in[{sidx}] {{
        if to_port == "sites" {{
            let buf = stage_cut_buffers[from_idx].as_ref().expect("StageCut buffer populated in prior wave");
            aux_reader_{ci} = Some(Box::new(Cursor::new(Arc::clone(buf))));
            remaining_stage_cut_consumers[from_idx] -= 1;
            if remaining_stage_cut_consumers[from_idx] == 0 {{
                stage_cut_buffers[from_idx] = None;
            }}
        }}
    }}
    let aux_reader_{ci} = aux_reader_{ci}.ok_or_else(|| RunnerError::usage("missing required input port `sites`").with_step({step_id_lit}).with_tool({tool_id_lit}).with_port("sites"))?;
    let mut sink_{ci} = moonwater_bam_allele_counts::BamAlleleCountsRecordSink::new(aux_reader_{ci}, cfg_{ci}, &lim_{ci}).map_err(|err| {{
        let mut e = match &err {{
            moonwater_bam_allele_counts::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
            moonwater_bam_allele_counts::Error::Io(io_e) => RunnerError::io(io_e.to_string()),
            moonwater_bam_allele_counts::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => RunnerError::io(err.to_string()),
            moonwater_bam_allele_counts::Error::VcfIo(vcf_err) if kind_tag(&format!("{{:?}}", vcf_err.kind())) == "Io" => RunnerError::io(err.to_string()),
            _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
            _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),
        }};
        if let Some(p) = err.port() {{ e = e.with_port_if_none(p); }}
        e.with_step({step_id_lit}).with_tool({tool_id_lit})
    }})?;"#
                );
            }
            BamConsumerKind::BamModPileup => {
                let _ = writeln!(
                    out,
                    r#"    let cfg_{ci} = moonwater_bam_mod_pileup::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let lim_{ci} = moonwater_bam_mod_pileup::Limits::new(limits.max_decompressed_bytes).with_threads(1);
    let mut sink_{ci} = moonwater_bam_mod_pileup::BamModPileupRecordSink::new(cfg_{ci}, &lim_{ci})
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            BamConsumerKind::BamLongreadQc => {
                let _ = writeln!(
                    out,
                    r#"    let cfg_{ci} = moonwater_bam_longread_qc::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let lim_{ci} = moonwater_bam_longread_qc::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records).with_threads(1);
    let mut aux_reader_{ci}: Option<Box<dyn BufRead + Send>> = None;
    if let Some(ref mut raw_ext) = ext_readers {{
        for &(other_ext, to_port) in &external_bindings[{sidx}] {{
            if to_port == "targets" {{
                aux_reader_{ci} = Some(acquire_ext_reader(other_ext, raw_ext, remaining_ext_consumers, ext_buffers, limits)?);
            }}
        }}
    }}
    for &(from_idx, to_port) in &stage_cut_in[{sidx}] {{
        if to_port == "targets" {{
            let buf = stage_cut_buffers[from_idx].as_ref().expect("StageCut buffer populated in prior wave");
            aux_reader_{ci} = Some(Box::new(Cursor::new(Arc::clone(buf))));
            remaining_stage_cut_consumers[from_idx] -= 1;
            if remaining_stage_cut_consumers[from_idx] == 0 {{
                stage_cut_buffers[from_idx] = None;
            }}
        }}
    }}
    let aux_reader_{ci} = aux_reader_{ci}.ok_or_else(|| RunnerError::usage("missing required input port `targets`").with_step({step_id_lit}).with_tool({tool_id_lit}).with_port("targets"))?;
    let mut sink_{ci} = moonwater_bam_longread_qc::BamLongreadQcRecordSink::new(aux_reader_{ci}, cfg_{ci}, &lim_{ci}).map_err(|err| {{
        let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
        e.with_step({step_id_lit}).with_tool({tool_id_lit})
    }})?;"#
                );
            }
            BamConsumerKind::BamBinCounts => {
                let _ = writeln!(
                    out,
                    r#"    let cfg_{ci} = moonwater_bam_bin_counts::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let lim_{ci} = moonwater_bam_bin_counts::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records);
    let mut aux_reader_{ci}: Option<Box<dyn BufRead + Send>> = None;
    if let Some(ref mut raw_ext) = ext_readers {{
        for &(other_ext, to_port) in &external_bindings[{sidx}] {{
            if to_port == "windows" {{
                aux_reader_{ci} = Some(acquire_ext_reader(other_ext, raw_ext, remaining_ext_consumers, ext_buffers, limits)?);
            }}
        }}
    }}
    for &(from_idx, to_port) in &stage_cut_in[{sidx}] {{
        if to_port == "windows" {{
            let buf = stage_cut_buffers[from_idx].as_ref().expect("StageCut buffer populated in prior wave");
            aux_reader_{ci} = Some(Box::new(Cursor::new(Arc::clone(buf))));
            remaining_stage_cut_consumers[from_idx] -= 1;
            if remaining_stage_cut_consumers[from_idx] == 0 {{
                stage_cut_buffers[from_idx] = None;
            }}
        }}
    }}
    let aux_reader_{ci} = aux_reader_{ci}.ok_or_else(|| RunnerError::usage("missing required input port `windows`").with_step({step_id_lit}).with_tool({tool_id_lit}).with_port("windows"))?;
    let mut sink_{ci} = moonwater_bam_bin_counts::BamBinCountsRecordSink::new(aux_reader_{ci}, cfg_{ci}, &lim_{ci}).map_err(|err| {{
        let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
        e.with_step({step_id_lit}).with_tool({tool_id_lit})
    }})?;"#
                );
            }
        }
    }

    // Open ONE shared `BamReader` + ONE reusable `BamRecordBuf`.
    let first_step_lit = rust_str(&k.consumers[0].step_id);
    let first_tool_lit = rust_str(&k.consumers[0].tool_id);
    let map_head_bam_err_expr = if matches!(
        k.consumers[0].kind,
        BamConsumerKind::BamDepth | BamConsumerKind::BamAlleleCounts
    ) {
        format!(
            "{{ let mut m = map_bamio_err(e); m.message = format!(\"port `alignments`: {{}}\", m.message); m.with_step({first_step_lit}).with_tool({first_tool_lit}).with_port(\"alignments\") }}"
        )
    } else {
        format!(
            "map_bamio_err(e).with_step({first_step_lit}).with_tool({first_tool_lit}).with_port({src_lit})"
        )
    };
    let _ = writeln!(
        out,
        r#"
    let bam_limits = moonwater_bamio::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);
    let mut bam_reader = moonwater_bamio::BamReader::new(&mut bam_input, bam_limits)
        .map_err(|e| {map_head_bam_err_expr})?;
    let header = bam_reader.header().clone();"#
    );

    // Initialize headers in ascending step order (preserves exact chromMismatchPolicy errors).
    for (ci, c) in k.consumers.iter().enumerate() {
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            BamConsumerKind::BamStats => {
                let _ = writeln!(out, "    sink_{ci}.init_header(&header);");
            }
            BamConsumerKind::BamDepth | BamConsumerKind::BamAlleleCounts => {
                let _ = writeln!(
                    out,
                    r#"    sink_{ci}.init_header(&header).map_err(|err| {{
        let mut e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
        if let Some(p) = err.port() {{ e = e.with_port_if_none(p); }}
        e.with_step({step_id_lit}).with_tool({tool_id_lit})
    }})?;"#
                );
            }
            BamConsumerKind::BamModPileup => {
                let _ = writeln!(
                    out,
                    r#"    sink_{ci}.init_header(&header).map_err(|err| {{
        let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()) }};
        e.with_step({step_id_lit}).with_tool({tool_id_lit})
    }})?;"#
                );
            }
            BamConsumerKind::BamLongreadQc | BamConsumerKind::BamBinCounts => {
                let _ = writeln!(
                    out,
                    r#"    sink_{ci}.init_header(&header).map_err(|err| {{
        let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
        e.with_step({step_id_lit}).with_tool({tool_id_lit})
    }})?;"#
                );
            }
        }
    }

    // Single-pass shared BAM decode loop with hoisted predicate check.
    let _ = writeln!(
        out,
        r#"
    let mut rec = moonwater_bamio::BamRecordBuf::new();
    while bam_reader
        .next_record(&mut rec)
        .map_err(|e| {map_head_bam_err_expr})?
    {{"#
    );

    if k.hoisted_predicate.mapped_only {
        out.push_str(
            "        // Hoisted shared predicate: every consumer excludes unmapped/unplaced/unpositioned reads.\n",
        );
        out.push_str("        if rec.is_unmapped() || rec.ref_id() < 0 || rec.pos() < 0 {\n            continue;\n        }\n");
    }
    if k.hoisted_predicate.primary_only {
        out.push_str(
            "        // Hoisted shared predicate: every consumer excludes secondary (0x100) and supplementary (0x800) reads.\n",
        );
        out.push_str("        if (rec.flag() & 0x0900) != 0 {\n            continue;\n        }\n");
    }
    if k.hoisted_predicate.min_mapq > 0 {
        let mq = k.hoisted_predicate.min_mapq;
        let _ = writeln!(
            out,
            "        // Hoisted shared predicate: every consumer requires MAPQ >= {mq} (excluding unavailable 255)."
        );
        let _ = writeln!(
            out,
            "        if rec.mapq() == 255 || rec.mapq() < {mq} {{\n            continue;\n        }}"
        );
    }

    for (ci, c) in k.consumers.iter().enumerate() {
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            BamConsumerKind::BamStats => {
                let _ = writeln!(
                    out,
                    r#"        sink_{ci}.observe_record(&header, &rec).map_err(|err| match err {{
            moonwater_bam_stats::Error::Overflow
            | moonwater_bam_stats::Error::DecompressedTooLarge {{ .. }}
            | moonwater_bam_stats::Error::TooManyReferences {{ .. }}
            | moonwater_bam_stats::Error::RefNameTooLong {{ .. }} => RunnerError::limit(err.kind_name(), err.to_string()),
            moonwater_bam_stats::Error::Io(e) => RunnerError::io(e.to_string()),
            other => RunnerError::input(other.kind_name(), other.to_string(), None, other.record_index()),
        }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            BamConsumerKind::BamDepth | BamConsumerKind::BamAlleleCounts => {
                let _ = writeln!(
                    out,
                    r#"        sink_{ci}.observe_record(&header, &rec).map_err(|err| {{
            let mut e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
            if let Some(p) = err.port() {{ e = e.with_port_if_none(p); }}
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;"#
                );
            }
            BamConsumerKind::BamModPileup => {
                let _ = writeln!(
                    out,
                    r#"        sink_{ci}.observe_record(&header, &rec).map_err(|err| {{
            let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()) }};
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;"#
                );
            }
            BamConsumerKind::BamLongreadQc | BamConsumerKind::BamBinCounts => {
                let _ = writeln!(
                    out,
                    r#"        sink_{ci}.observe_record(&header, &rec).map_err(|err| {{
            let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;"#
                );
            }
        }
    }

    let _ = writeln!(
        out,
        r#"    }}

    let bgzf_eof_present = bam_reader
        .finish(false)
        .map_err(|e| {map_head_bam_err_expr})?;
    let _ = io::copy(&mut bam_input, &mut io::sink());"#
    );

    // Finalize every consumer and route canonical output to `sink_outputs` or `stage_cut_buffers`.
    for (ci, c) in k.consumers.iter().enumerate() {
        let sidx = c.step_idx;
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            BamConsumerKind::BamStats => {
                let _ = writeln!(
                    out,
                    r#"    let summary_{ci} = sink_{ci}.finish(&header, bgzf_eof_present).map_err(|err| RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let mut bytes_{ci} = summary_{ci}.to_canonical_json();
    bytes_{ci}.push(b'\n');"#
                );
            }
            BamConsumerKind::BamDepth | BamConsumerKind::BamAlleleCounts => {
                let _ = writeln!(
                    out,
                    r#"    let summary_{ci} = sink_{ci}.finish(&header, bgzf_eof_present).map_err(|err| {{
        let mut e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
        if let Some(p) = err.port() {{ e = e.with_port_if_none(p); }}
        e.with_step({step_id_lit}).with_tool({tool_id_lit})
    }})?;
    let bytes_{ci} = summary_{ci}.to_canonical_json_line();"#
                );
            }
            BamConsumerKind::BamModPileup => {
                let _ = writeln!(
                    out,
                    r#"    let pileup_{ci} = sink_{ci}.finish(&header, bgzf_eof_present).map_err(|err| {{
        let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()) }};
        e.with_step({step_id_lit}).with_tool({tool_id_lit})
    }})?;
    let mut bytes_{ci} = Vec::new();
    pileup_{ci}.write_bed(&mut bytes_{ci}).map_err(|e| RunnerError::io(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            BamConsumerKind::BamLongreadQc => {
                let _ = writeln!(
                    out,
                    r#"    let summary_{ci} = sink_{ci}.finish(&header, bgzf_eof_present).map_err(|err| {{
        let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
        e.with_step({step_id_lit}).with_tool({tool_id_lit})
    }})?;
    let bytes_{ci} = summary_{ci}.to_canonical_json_line();"#
                );
            }
            BamConsumerKind::BamBinCounts => {
                let _ = writeln!(
                    out,
                    r#"    let res_{ci} = sink_{ci}.finish(&header, bgzf_eof_present).map_err(|err| {{
        let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
        e.with_step({step_id_lit}).with_tool({tool_id_lit})
    }})?;
    let bytes_{ci} = res_{ci}.to_tsv_bytes();"#
                );
            }
        }
        if c.is_terminal_sink {
            let _ = writeln!(out, "    sink_outputs.push(({sidx}, bytes_{ci}));");
        } else {
            let _ = writeln!(
                out,
                "    stage_cut_buffers[{sidx}] = Some(Arc::from(bytes_{ci}));"
            );
        }
    }

    out.push_str("    Ok(())\n}\n");
}

fn emit_seq_filter_fanout_kernel(out: &mut String, k: &SeqFilterFanoutKernel) {
    let kid = k.kernel_id;
    let fidx = k.filter_step_idx;
    let fstep_lit = rust_str(&k.filter_step_id);
    let _ = writeln!(
        out,
        "\n/// Fused single-pass sequence filter + fan-out kernel #{kid} (`{}`).",
        k.format.as_str()
    );
    let _ = writeln!(
        out,
        "/// Eliminates {} redundant {} parse(s) and {} intermediate serialization(s); skips header formatting.",
        k.eliminated_parses,
        k.format.as_str(),
        k.eliminated_serializations
    );
    let _ = writeln!(
        out,
        r#"fn run_fused_seq_fanout_{kid}<R: BufRead + Send>(
    single_root_reader: &mut Option<R>,
    ext_readers: &mut Option<&mut BTreeMap<String, Box<dyn BufRead + Send>>>,
    remaining_ext_consumers: &mut HashMap<&str, usize>,
    ext_buffers: &mut HashMap<String, Arc<[u8]>>,
    sink_outputs: &mut Vec<(usize, Vec<u8>)>,
    limits: &ExecLimits,
) -> Result<(), RunnerError> {{
    let filter_cfg = moonwater_seq_filter::parse_config(STEP_CONFIGS[{fidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({fstep_lit}).with_tool("moonwater.seq-filter"))?;
    filter_cfg
        .validate()
        .map_err(|e| RunnerError::config(e.to_string()).with_step({fstep_lit}).with_tool("moonwater.seq-filter"))?;
"#
    );

    // Initialize every terminal consumer sink.
    for (ci, c) in k.consumers.iter().enumerate() {
        let sidx = c.step_idx;
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            SeqConsumerKind::SeqStats => {
                let _ = writeln!(
                    out,
                    r#"    let _cfg_{ci} = moonwater_seq_stats::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let lim_{ci} = moonwater_seq_stats::Limits::new(limits.max_record_bytes, limits.max_records);
    let mut sink_{ci} = moonwater_seq_stats::SeqStatsRecordSink::new(&lim_{ci});"#
                );
            }
            SeqConsumerKind::SeqQual => {
                let _ = writeln!(
                    out,
                    r#"    let cfg_{ci} = moonwater_seq_qual::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let mut sink_{ci} = moonwater_seq_qual::SeqQualRecordSink::new(&cfg_{ci});"#
                );
            }
            SeqConsumerKind::SeqKmer => {
                let _ = writeln!(
                    out,
                    r#"    let cfg_{ci} = moonwater_seq_kmer::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let lim_{ci} = moonwater_seq_kmer::Limits::new(limits.max_record_bytes, limits.max_distinct_kmers);
    let mut sink_{ci} = moonwater_seq_kmer::SeqKmerRecordSink::new(&cfg_{ci}, &lim_{ci})
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
        }
    }

    // Acquire the single sequence input reader.
    let seq_port_attach = match &k.source_input {
        Some(ext_name) => format!(".with_port({})", rust_str(ext_name)),
        None => String::new(),
    };
    match &k.source_input {
        Some(ext_name) => {
            let ext_lit = rust_str(ext_name);
            let _ = writeln!(
                out,
                r#"    let raw_ext = ext_readers.as_mut().expect("external readers present");
    let seq_reader = acquire_ext_reader({ext_lit}, raw_ext, remaining_ext_consumers, ext_buffers, limits)?;"#
            );
        }
        None => {
            out.push_str(
                "    let seq_reader = single_root_reader.take().expect(\"root reader available once\");\n",
            );
        }
    }

    let (reader_ty, record_ty) = match k.format {
        SeqFormat::Fasta => ("FastaReader", "FastaRecord"),
        SeqFormat::Fastq => ("FastqReader", "FastqRecord"),
    };

    let _ = writeln!(
        out,
        r#"    let reader_limits = moonwater_seqio::ReaderLimits::new(limits.max_record_bytes);
    let mut reader = moonwater_seqio::{reader_ty}::with_limits(seq_reader, reader_limits);"#
    );

    if matches!(k.format, SeqFormat::Fastq) {
        let mut par_cond = "limits.threads > 1".to_string();
        for (ci, c) in k.consumers.iter().enumerate() {
            match c.kind {
                SeqConsumerKind::SeqQual => {
                    let _ = write!(par_cond, " && !sink_{ci}.rejects_low_quality()");
                }
                SeqConsumerKind::SeqKmer => {
                    let _ = write!(par_cond, " && !sink_{ci}.rejects_ambiguous()");
                }
                SeqConsumerKind::SeqStats => {}
            }
        }
        let _ = writeln!(out, "    let mut ran_parallel = false;");
        let _ = writeln!(out, "    #[cfg(not(target_arch = \"wasm32\"))]");
        let _ = writeln!(out, "    if {par_cond} {{");
        let _ = writeln!(
            out,
            r#"        ran_parallel = true;
        let n_threads = limits.threads;
        let chan_cap = n_threads.saturating_mul(2).max(2);
        let (work_tx, work_rx) = std::sync::mpsc::sync_channel::<(Vec<u8>, u64, u64)>(chan_cap);
        let work_rx = Arc::new(std::sync::Mutex::new(work_rx));
        let (recycle_tx, recycle_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(chan_cap + n_threads);
        let earliest_err_rec = Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
        let (reader_err, worker_outputs) = std::thread::scope(|scope| {{
            let filter_cfg_ref = &filter_cfg;"#
        );
        for (ci, c) in k.consumers.iter().enumerate() {
            match c.kind {
                SeqConsumerKind::SeqStats => {
                    let _ = writeln!(
                        out,
                        "            let worker_lim_{ci} = moonwater_seq_stats::Limits::new(limits.max_record_bytes, usize::MAX);"
                    );
                }
                SeqConsumerKind::SeqQual => {
                    let _ = writeln!(out, "            let cfg_{ci}_ref = &cfg_{ci};");
                }
                SeqConsumerKind::SeqKmer => {
                    let _ = writeln!(out, "            let cfg_{ci}_ref = &cfg_{ci};");
                    let _ = writeln!(out, "            let lim_{ci}_ref = &lim_{ci};");
                }
            }
        }
        let _ = writeln!(
            out,
            r#"            let mut handles = Vec::with_capacity(n_threads);
            for _ in 0..n_threads {{
                let rx = Arc::clone(&work_rx);
                let rec_tx = recycle_tx.clone();
                let err_fence = Arc::clone(&earliest_err_rec);
                handles.push(scope.spawn(move || {{"#
        );
        for (ci, c) in k.consumers.iter().enumerate() {
            match c.kind {
                SeqConsumerKind::SeqStats => {
                    let _ = writeln!(
                        out,
                        "                    let mut local_{ci} = moonwater_seq_stats::SeqStatsRecordSink::new(&worker_lim_{ci});"
                    );
                }
                SeqConsumerKind::SeqQual => {
                    let _ = writeln!(
                        out,
                        "                    let mut local_{ci} = moonwater_seq_qual::SeqQualRecordSink::new(cfg_{ci}_ref);"
                    );
                }
                SeqConsumerKind::SeqKmer => {
                    let _ = writeln!(
                        out,
                        "                    let mut local_{ci} = moonwater_seq_kmer::SeqKmerRecordSink::new(cfg_{ci}_ref, lim_{ci}_ref).expect(\"validated seq-kmer config\");"
                    );
                }
            }
        }
        let _ = writeln!(
            out,
            r#"                    let mut rec = moonwater_seqio::FastqRecord::default();
                    let mut first_err: Option<(u64, RunnerError)> = None;
                    loop {{
                        let msg = {{
                            let guard = rx.lock().expect("fused fastq worker queue poisoned");
                            guard.recv()
                        }};
                        let Ok((chunk, init_line, first_rec_idx)) = msg else {{
                            break;
                        }};
                        if first_rec_idx >= err_fence.load(std::sync::atomic::Ordering::Acquire) {{
                            let _ = rec_tx.try_send(chunk);
                            break;
                        }}
                        let mut cr = moonwater_seqio::FastqReader::with_offsets(&chunk[..], reader_limits, init_line, first_rec_idx);
                        let mut hit_err = false;
                        loop {{
                            let rec_idx = cr.records_read();
                            if rec_idx >= err_fence.load(std::sync::atomic::Ordering::Acquire) {{
                                hit_err = true;
                                break;
                            }}
                            match cr.read_record(&mut rec) {{
                                Ok(false) => break,
                                Ok(true) => {{}}
                                Err(seq_err) => {{
                                    let mapped = map_seqio_err(
                                        &format!("{{:?}}", seq_err.kind()),
                                        seq_err.to_string(),
                                        seq_err.line(),
                                        seq_err.record_index(),
                                    )
                                    .with_step({fstep_lit})
                                    .with_tool("moonwater.seq-filter"){seq_port_attach};
                                    err_fence.fetch_min(rec_idx, std::sync::atomic::Ordering::AcqRel);
                                    first_err = Some((rec_idx, mapped));
                                    hit_err = true;
                                    break;
                                }}
                            }}
                            if !moonwater_seq_filter::keep_sequence(&rec.seq, filter_cfg_ref) {{
                                continue;
                            }}"#
        );
        for (ci, c) in k.consumers.iter().enumerate() {
            let step_id_lit = rust_str(&c.step_id);
            let tool_id_lit = rust_str(&c.tool_id);
            match c.kind {
                SeqConsumerKind::SeqStats => {
                    let _ = writeln!(
                        out,
                        r#"                            if let Err(err) = local_{ci}.observe_seq(&rec.seq) {{
                                let mapped = match err {{
                                    moonwater_seq_stats::Error::TooManyRecords {{ .. }} => RunnerError::limit("too_many_records", err.to_string()),
                                    moonwater_seq_stats::Error::LengthOverflow => RunnerError::limit("length_overflow", err.to_string()),
                                    other => RunnerError::input("seq_stats_error", other.to_string(), None, None),
                                }}.with_step({step_id_lit}).with_tool({tool_id_lit});
                                err_fence.fetch_min(rec_idx, std::sync::atomic::Ordering::AcqRel);
                                first_err = Some((rec_idx, mapped));
                                hit_err = true;
                                break;
                            }}"#
                    );
                }
                SeqConsumerKind::SeqQual => {
                    let _ = writeln!(
                        out,
                        r#"                            if let Err(err) = local_{ci}.observe_qual(&rec.qual) {{
                                let mapped = match err {{
                                    moonwater_seq_qual::Error::InvalidQualityScore {{ record, .. }} => RunnerError::input("invalid_quality_score", err.to_string(), None, Some(record)),
                                    moonwater_seq_qual::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
                                    other => RunnerError::input("seq_qual_error", other.to_string(), None, None),
                                }}.with_step({step_id_lit}).with_tool({tool_id_lit});
                                err_fence.fetch_min(rec_idx, std::sync::atomic::Ordering::AcqRel);
                                first_err = Some((rec_idx, mapped));
                                hit_err = true;
                                break;
                            }}"#
                    );
                }
                SeqConsumerKind::SeqKmer => {
                    let _ = writeln!(
                        out,
                        r#"                            if let Err(err) = local_{ci}.observe_seq(&rec.seq) {{
                                let mapped = match err {{
                                    moonwater_seq_kmer::Error::InvalidBase {{ record, .. }} => RunnerError::input("invalid_base", err.to_string(), None, Some(record)),
                                    moonwater_seq_kmer::Error::TooManyDistinctKmers {{ .. }} => RunnerError::limit("too_many_distinct_kmers", err.to_string()),
                                    moonwater_seq_kmer::Error::CountOverflow => RunnerError::limit("count_overflow", err.to_string()),
                                    other => RunnerError::input("seq_kmer_error", other.to_string(), None, None),
                                }}.with_step({step_id_lit}).with_tool({tool_id_lit});
                                err_fence.fetch_min(rec_idx, std::sync::atomic::Ordering::AcqRel);
                                first_err = Some((rec_idx, mapped));
                                hit_err = true;
                                break;
                            }}"#
                    );
                }
            }
        }
        let local_tuple: Vec<String> = (0..k.consumers.len())
            .map(|ci| format!("local_{ci}"))
            .collect();
        let _ = writeln!(
            out,
            r#"                        }}
                        let _ = rec_tx.try_send(chunk);
                        if hit_err {{
                            break;
                        }}
                    }}
                    (({},), first_err)
                }}));
            }}
            drop(work_rx);
            drop(recycle_tx);
            let mut reader_err: Option<(u64, RunnerError)> = None;
            loop {{
                if earliest_err_rec.load(std::sync::atomic::Ordering::Acquire) != u64::MAX {{
                    break;
                }}
                let mut buf = recycle_rx.try_recv().unwrap_or_else(|_| Vec::with_capacity(256 * 1024));
                match reader.read_raw_chunk(256 * 1024, &mut buf) {{
                    Ok(Some((il, fr, _))) => {{
                        if work_tx.send((buf, il, fr)).is_err() {{
                            break;
                        }}
                    }}
                    Ok(None) => break,
                    Err(seq_err) => {{
                        let err_rec = reader.records_read();
                        let mapped = map_seqio_err(
                            &format!("{{:?}}", seq_err.kind()),
                            seq_err.to_string(),
                            seq_err.line(),
                            seq_err.record_index(),
                        )
                        .with_step({fstep_lit})
                        .with_tool("moonwater.seq-filter"){seq_port_attach};
                        earliest_err_rec.fetch_min(err_rec, std::sync::atomic::Ordering::AcqRel);
                        reader_err = Some((err_rec, mapped));
                        break;
                    }}
                }}
            }}
            drop(work_tx);
            let mut outputs = Vec::with_capacity(handles.len());
            for h in handles {{
                outputs.push(h.join().expect("fused fastq worker panicked"));
            }}
            (reader_err, outputs)
        }});
        let mut best_err = reader_err;"#,
            local_tuple.join(", ")
        );
        let pat_tuple: Vec<String> = k
            .consumers
            .iter()
            .enumerate()
            .map(|(ci, c)| {
                if matches!(c.kind, SeqConsumerKind::SeqKmer) {
                    format!("mut w_{ci}")
                } else {
                    format!("w_{ci}")
                }
            })
            .collect();
        let _ = writeln!(
            out,
            "        for (({},), w_err) in worker_outputs {{",
            pat_tuple.join(", ")
        );
        let _ = writeln!(
            out,
            r#"            if let Some((r, e)) = w_err {{
                if best_err.as_ref().is_none_or(|(br, _)| r < *br) {{
                    best_err = Some((r, e));
                }}
            }}
            if best_err.is_none() {{"#
        );
        for (ci, c) in k.consumers.iter().enumerate() {
            let step_id_lit = rust_str(&c.step_id);
            let tool_id_lit = rust_str(&c.tool_id);
            match c.kind {
                SeqConsumerKind::SeqStats => {
                    let _ = writeln!(
                        out,
                        r#"                sink_{ci}.merge(w_{ci}).map_err(|err| match err {{
                    moonwater_seq_stats::Error::TooManyRecords {{ .. }} => RunnerError::limit("too_many_records", err.to_string()),
                    moonwater_seq_stats::Error::LengthOverflow => RunnerError::limit("length_overflow", err.to_string()),
                    other => RunnerError::input("seq_stats_error", other.to_string(), None, None),
                }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                    );
                }
                SeqConsumerKind::SeqQual => {
                    let _ = writeln!(
                        out,
                        r#"                sink_{ci}.merge(w_{ci}).map_err(|err| match err {{
                    moonwater_seq_qual::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
                    other => RunnerError::input("seq_qual_error", other.to_string(), None, None),
                }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                    );
                }
                SeqConsumerKind::SeqKmer => {
                    let _ = writeln!(
                        out,
                        r#"                if w_{ci}.distinct_len() > sink_{ci}.distinct_len() {{
                    std::mem::swap(&mut sink_{ci}, &mut w_{ci});
                }}
                sink_{ci}.merge(w_{ci}).map_err(|err| match err {{
                    moonwater_seq_kmer::Error::TooManyDistinctKmers {{ .. }} => RunnerError::limit("too_many_distinct_kmers", err.to_string()),
                    moonwater_seq_kmer::Error::CountOverflow => RunnerError::limit("count_overflow", err.to_string()),
                    other => RunnerError::input("seq_kmer_error", other.to_string(), None, None),
                }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                    );
                }
            }
        }
        let _ = writeln!(
            out,
            r#"            }}
        }}
        if let Some((_, mapped)) = best_err {{
            return Err(mapped);
        }}
    }}
    if !ran_parallel {{"#
        );
    }

    let ind = if matches!(k.format, SeqFormat::Fastq) {
        "        "
    } else {
        "    "
    };
    let _ = writeln!(
        out,
        r#"{ind}let mut rec = moonwater_seqio::{record_ty}::default();
{ind}while reader.read_record(&mut rec).map_err(|seq_err| {{
{ind}    map_seqio_err(
{ind}        &format!("{{:?}}", seq_err.kind()),
{ind}        seq_err.to_string(),
{ind}        seq_err.line(),
{ind}        seq_err.record_index(),
{ind}    )
{ind}    .with_step({fstep_lit})
{ind}    .with_tool("moonwater.seq-filter"){seq_port_attach}
{ind}}})? {{
{ind}    if !moonwater_seq_filter::keep_sequence(&rec.seq, &filter_cfg) {{
{ind}        continue;
{ind}    }}"#
    );

    for (ci, c) in k.consumers.iter().enumerate() {
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            SeqConsumerKind::SeqStats => {
                let _ = writeln!(
                    out,
                    r#"{ind}    sink_{ci}.observe_seq(&rec.seq).map_err(|err| match err {{
{ind}        moonwater_seq_stats::Error::TooManyRecords {{ .. }} => RunnerError::limit("too_many_records", err.to_string()),
{ind}        moonwater_seq_stats::Error::LengthOverflow => RunnerError::limit("length_overflow", err.to_string()),
{ind}        other => RunnerError::input("seq_stats_error", other.to_string(), None, None),
{ind}    }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            SeqConsumerKind::SeqQual => {
                let _ = writeln!(
                    out,
                    r#"{ind}    sink_{ci}.observe_qual(&rec.qual).map_err(|err| match err {{
{ind}        moonwater_seq_qual::Error::InvalidQualityScore {{ record, .. }} => RunnerError::input("invalid_quality_score", err.to_string(), None, Some(record)),
{ind}        moonwater_seq_qual::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
{ind}        other => RunnerError::input("seq_qual_error", other.to_string(), None, None),
{ind}    }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            SeqConsumerKind::SeqKmer => {
                let _ = writeln!(
                    out,
                    r#"{ind}    sink_{ci}.observe_seq(&rec.seq).map_err(|err| match err {{
{ind}        moonwater_seq_kmer::Error::InvalidBase {{ record, .. }} => RunnerError::input("invalid_base", err.to_string(), None, Some(record)),
{ind}        moonwater_seq_kmer::Error::TooManyDistinctKmers {{ .. }} => RunnerError::limit("too_many_distinct_kmers", err.to_string()),
{ind}        moonwater_seq_kmer::Error::CountOverflow => RunnerError::limit("count_overflow", err.to_string()),
{ind}        other => RunnerError::input("seq_kmer_error", other.to_string(), None, None),
{ind}    }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
        }
    }

    let _ = writeln!(out, "{ind}}}");
    if matches!(k.format, SeqFormat::Fastq) {
        out.push_str("    }\n");
    }

    for (ci, c) in k.consumers.iter().enumerate() {
        let sidx = c.step_idx;
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            SeqConsumerKind::SeqStats => {
                let _ = writeln!(
                    out,
                    r#"    let mut bytes_{ci} = sink_{ci}.finish().to_canonical_json();
    bytes_{ci}.push(b'\n');
    sink_outputs.push(({sidx}, bytes_{ci}));"#
                );
            }
            SeqConsumerKind::SeqQual => {
                let _ = writeln!(
                    out,
                    r#"    let summary_{ci} = sink_{ci}.finish().map_err(|err| match err {{
        moonwater_seq_qual::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        other => RunnerError::input("seq_qual_error", other.to_string(), None, None),
    }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let mut bytes_{ci} = summary_{ci}.to_canonical_json();
    bytes_{ci}.push(b'\n');
    sink_outputs.push(({sidx}, bytes_{ci}));"#
                );
            }
            SeqConsumerKind::SeqKmer => {
                let _ = writeln!(
                    out,
                    r#"    let mut bytes_{ci} = sink_{ci}.finish().to_canonical_json();
    bytes_{ci}.push(b'\n');
    sink_outputs.push(({sidx}, bytes_{ci}));"#
                );
            }
        }
    }

    out.push_str("    Ok(())\n}\n");
}

fn emit_vcf_pipeline_kernel(out: &mut String, k: &VcfPipelineKernel) {
    let kid = k.kernel_id;
    let head = &k.stages[0];
    let head_step_lit = rust_str(&head.step_id);
    let head_tool_lit = rust_str(&head.tool_id);
    let sink_idx = k.sink_step_idx;
    let sink_step_lit = rust_str(&k.sink_step_id);

    let _ = writeln!(
        out,
        "\n/// Fused single-pass linear VCF pipeline kernel #{kid} (`{} stages -> {}`).",
        k.stages.len(),
        k.sink_step_id
    );
    let _ = writeln!(
        out,
        "/// Eliminates {} redundant VCF parse(s) and {} intermediate VCF serialization(s).",
        k.eliminated_parses, k.eliminated_serializations
    );
    let _ = writeln!(
        out,
        "/// Field mask: reads_info={}, reads_format_samples={}, mutates_alleles_in_place={}.",
        k.field_mask.reads_info,
        k.field_mask.reads_format_samples,
        k.field_mask.mutates_alleles_in_place
    );
    let _ = writeln!(
        out,
        r#"#[allow(clippy::too_many_arguments)]
fn run_fused_vcf_pipeline_{kid}<R: BufRead + Send>(
    single_root_reader: &mut Option<R>,
    ext_readers: &mut Option<&mut BTreeMap<String, Box<dyn BufRead + Send>>>,
    remaining_ext_consumers: &mut HashMap<&str, usize>,
    ext_buffers: &mut HashMap<String, Arc<[u8]>>,
    stage_cut_in: &[Vec<(usize, &str)>],
    stage_cut_buffers: &mut [Option<Arc<[u8]>>],
    remaining_stage_cut_consumers: &mut [usize],
    external_bindings: &[Vec<(&str, &str)>],
    sink_outputs: &mut Vec<(usize, Vec<u8>)>,
    limits: &ExecLimits,
) -> Result<(), RunnerError> {{"#
    );

    // Emit single-source-of-truth local error mappers shared by parallel workers,
    // coordinator error resolution, and the 1T/wasm32 sequential path.
    if k.stages
        .iter()
        .any(|st| matches!(st.kind, VcfStageKind::VcfNormalize))
    {
        out.push_str(
            r#"    fn map_norm_err(err: &moonwater_vcf_normalize::Error, line_no: Option<u64>, rec_idx: Option<u64>, step: &str, tool: &str) -> RunnerError {
        match err {
            moonwater_vcf_normalize::Error::Overflow => RunnerError::limit("overflow", err.to_string()).with_port("variants"),
            moonwater_vcf_normalize::Error::ChromNamingMismatch { .. } => RunnerError::input("chrom_naming_mismatch", err.to_string(), None, None),
            moonwater_vcf_normalize::Error::UnknownChrom { line, record, .. } => RunnerError::input("unknown_chrom", err.to_string(), Some(*line), Some(*record)).with_port("variants"),
            moonwater_vcf_normalize::Error::CoordinateOutOfBounds { line, record, .. } => RunnerError::input("coordinate_out_of_bounds", err.to_string(), Some(*line), Some(*record)).with_port("variants"),
            moonwater_vcf_normalize::Error::RefMismatch { line, record, .. } => RunnerError::input("ref_mismatch", err.to_string(), Some(*line), Some(*record)).with_port("variants"),
            _ => RunnerError::input("vcf_normalize_error", err.to_string(), line_no, rec_idx),
        }.with_step(step).with_tool(tool)
    }
"#,
        );
    }
    if k.stages
        .iter()
        .any(|st| matches!(st.kind, VcfStageKind::VcfFilter))
    {
        out.push_str(
            r#"    fn map_filter_err(err: moonwater_vcf_filter::Error, line_no: u64, rec_idx: u64, step: &str, tool: &str) -> RunnerError {
        match err {
            moonwater_vcf_filter::Error::InvalidQual { line, record, .. } => RunnerError::input(
                "invalid_qual",
                format!("invalid VCF QUAL value; expected `.` or a non-negative finite decimal number (line {line}) (record {record})"),
                Some(line),
                Some(record),
            ),
            moonwater_vcf_filter::Error::InvalidFormatValue { line, record, .. } => RunnerError::input("invalid_format_value", err.to_string(), Some(line), Some(record)),
            other => RunnerError::input("vcf_filter_error", other.to_string(), Some(line_no), Some(rec_idx)),
        }.with_step(step).with_tool(tool)
    }
"#,
        );
    }
    if k.stages
        .iter()
        .any(|st| matches!(st.kind, VcfStageKind::VcfBedIntersect))
    {
        out.push_str(
            r#"    fn map_bed_err(err: moonwater_vcf_bed_intersect::Error, line_no: Option<u64>, rec_idx: Option<u64>, step: &str, tool: &str) -> RunnerError {
        match err {
            moonwater_vcf_bed_intersect::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
            moonwater_vcf_bed_intersect::Error::ChromNamingMismatch { .. } => RunnerError::input("chrom_naming_mismatch", err.to_string(), None, None),
            other => RunnerError::input("vcf_bed_intersect_error", other.to_string(), line_no, rec_idx),
        }.with_step(step).with_tool(tool)
    }
"#,
        );
    }
    out.push_str(
        r#"    fn map_stats_err(err: moonwater_vcf_stats::Error, line_no: Option<u64>, rec_idx: Option<u64>, step: &str) -> RunnerError {
        match err {
            moonwater_vcf_stats::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
            other => RunnerError::input("vcf_stats_error", other.to_string(), line_no, rec_idx),
        }.with_step(step).with_tool("moonwater.vcf-stats")
    }
"#,
    );

    // 1. Construct each intermediate VCF stage (parsing reference FASTA / BED regions once).
    for (si, st) in k.stages.iter().enumerate() {
        let sidx = st.step_idx;
        let step_id_lit = rust_str(&st.step_id);
        let tool_id_lit = rust_str(&st.tool_id);
        match st.kind {
            VcfStageKind::VcfNormalize => {
                let _ = writeln!(
                    out,
                    r#"    let cfg_{si} = moonwater_vcf_normalize::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let lim_{si} = moonwater_vcf_normalize::Limits::new(limits.max_line_bytes, limits.max_record_bytes, moonwater_vcf_normalize::Limits::DEFAULT_MAX_REFERENCE_BYTES, limits.max_records);
    let mut ref_reader_{si}: Option<Box<dyn BufRead + Send>> = None;
    if let Some(ref mut raw_ext) = ext_readers {{
        for &(other_ext, to_port) in &external_bindings[{sidx}] {{
            if to_port == "reference" {{
                ref_reader_{si} = Some(acquire_ext_reader(other_ext, raw_ext, remaining_ext_consumers, ext_buffers, limits)?);
            }}
        }}
    }}
    for &(from_idx, to_port) in &stage_cut_in[{sidx}] {{
        if to_port == "reference" {{
            let buf = stage_cut_buffers[from_idx].as_ref().expect("StageCut buffer populated in prior wave");
            ref_reader_{si} = Some(Box::new(Cursor::new(Arc::clone(buf))));
            remaining_stage_cut_consumers[from_idx] -= 1;
            if remaining_stage_cut_consumers[from_idx] == 0 {{
                stage_cut_buffers[from_idx] = None;
            }}
        }}
    }}
    let ref_reader_{si} = ref_reader_{si}.ok_or_else(|| RunnerError::usage("missing required input port `reference`").with_step({step_id_lit}).with_tool({tool_id_lit}).with_port("reference"))?;
    let mut stage_{si} = moonwater_vcf_normalize::VcfNormalizeRecordStage::new(ref_reader_{si}, cfg_{si}, &lim_{si}).map_err(|err| match err {{
        moonwater_vcf_normalize::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_vcf_normalize::Error::Overflow => RunnerError::limit("overflow", err.to_string()).with_port("variants"),
        moonwater_vcf_normalize::Error::TooManyReferenceContigs {{ .. }} => RunnerError::limit("too_many_records", err.to_string()).with_port("reference"),
        moonwater_vcf_normalize::Error::ReferenceTooLarge {{ .. }} => RunnerError::limit("reference_too_large", err.to_string()).with_port("reference"),
        moonwater_vcf_normalize::Error::EmptyReference => RunnerError::input("empty_reference", err.to_string(), None, None).with_port("reference"),
        moonwater_vcf_normalize::Error::InvalidRefChrom {{ record }} => RunnerError::input("invalid_chrom", err.to_string(), None, Some(record)).with_port("reference"),
        moonwater_vcf_normalize::Error::DuplicateChrom {{ record, .. }} => RunnerError::input("duplicate_chrom", err.to_string(), None, Some(record)).with_port("reference"),
        moonwater_vcf_normalize::Error::SeqIo(seq_err) => {{
            let mut m = map_seqio_err(&format!("{{:?}}", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index());
            m.message = format!("port `reference`: {{}}", m.message);
            m.with_port("reference")
        }}
        other => RunnerError::input("vcf_normalize_error", other.to_string(), None, None),
    }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            VcfStageKind::VcfFilter => {
                let _ = writeln!(
                    out,
                    r#"    let cfg_{si} = moonwater_vcf_filter::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let stage_{si} = moonwater_vcf_filter::VcfFilterRecordStage::new(cfg_{si})
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            VcfStageKind::VcfBedIntersect => {
                let _ = writeln!(
                    out,
                    r#"    let cfg_{si} = moonwater_vcf_bed_intersect::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
    let lim_{si} = moonwater_vcf_bed_intersect::Limits::new(limits.max_line_bytes, limits.max_records);
    let mut reg_reader_{si}: Option<Box<dyn BufRead + Send>> = None;
    if let Some(ref mut raw_ext) = ext_readers {{
        for &(other_ext, to_port) in &external_bindings[{sidx}] {{
            if to_port == "regions" {{
                reg_reader_{si} = Some(acquire_ext_reader(other_ext, raw_ext, remaining_ext_consumers, ext_buffers, limits)?);
            }}
        }}
    }}
    for &(from_idx, to_port) in &stage_cut_in[{sidx}] {{
        if to_port == "regions" {{
            let buf = stage_cut_buffers[from_idx].as_ref().expect("StageCut buffer populated in prior wave");
            reg_reader_{si} = Some(Box::new(Cursor::new(Arc::clone(buf))));
            remaining_stage_cut_consumers[from_idx] -= 1;
            if remaining_stage_cut_consumers[from_idx] == 0 {{
                stage_cut_buffers[from_idx] = None;
            }}
        }}
    }}
    let reg_reader_{si} = reg_reader_{si}.ok_or_else(|| RunnerError::usage("missing required input port `regions`").with_step({step_id_lit}).with_tool({tool_id_lit}).with_port("regions"))?;
    let mut stage_{si} = moonwater_vcf_bed_intersect::VcfBedIntersectRecordStage::new(reg_reader_{si}, cfg_{si}, &lim_{si}).map_err(|err| match err {{
        moonwater_vcf_bed_intersect::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_vcf_bed_intersect::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_vcf_bed_intersect::Error::Io(io_err) => RunnerError::io(io_err.to_string()),
        moonwater_vcf_bed_intersect::Error::BedIo(bed_err) => {{
            let mut m = map_bedio_err(&format!("{{:?}}", bed_err.kind()), bed_err.to_string(), bed_err.line(), bed_err.record_index());
            m.message = format!("port `regions`: {{}}", m.message);
            m.with_port("regions")
        }}
        other => RunnerError::input("vcf_bed_intersect_error", other.to_string(), None, None),
    }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
        }
    }

    // 2. Construct terminal `vcf-stats` record sink.
    let _ = writeln!(
        out,
        r#"    let sink_cfg = moonwater_vcf_stats::parse_config(STEP_CONFIGS[{sink_idx}].as_bytes())
        .map_err(|e| RunnerError::config(e.to_string()).with_step({sink_step_lit}).with_tool("moonwater.vcf-stats"))?;
    let mut stats_sink = moonwater_vcf_stats::VcfStatsRecordSink::new(&sink_cfg);"#
    );

    // 3. Open ONE shared `VcfReader` for the entire fused VCF pipeline.
    match &k.source_input {
        Some(ext_name) => {
            let ext_lit = rust_str(ext_name);
            let _ = writeln!(
                out,
                r#"    let raw_ext = ext_readers.as_mut().expect("external readers present");
    let mut vcf_input = acquire_ext_reader({ext_lit}, raw_ext, remaining_ext_consumers, ext_buffers, limits)?;"#
            );
        }
        None => {
            out.push_str(
                "    let mut vcf_input = single_root_reader.take().expect(\"root reader available once\");\n",
            );
        }
    }

    let port_attach = match &k.source_input {
        Some(ext_name) => format!(".with_port({})", rust_str(ext_name)),
        None => String::new(),
    };
    let map_head_vcfio_expr = if matches!(
        head.kind,
        VcfStageKind::VcfNormalize | VcfStageKind::VcfBedIntersect
    ) {
        format!(
            "{{ let mut m = map_vcfio_err(&format!(\"{{:?}}\", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()); m.message = format!(\"port `variants`: {{}}\", m.message); m.with_step({head_step_lit}).with_tool({head_tool_lit}).with_port(\"variants\") }}"
        )
    } else {
        format!(
            "map_vcfio_err(&format!(\"{{:?}}\", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()).with_step({head_step_lit}).with_tool({head_tool_lit}){port_attach}"
        )
    };
    let _ = writeln!(
        out,
        r#"    let vcf_limits = moonwater_vcfio::Limits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader = moonwater_vcfio::VcfReader::with_limits(&mut vcf_input, vcf_limits).map_err(|vcf_err| {{
        {map_head_vcfio_expr}
    }})?;
    let sample_count = vcf_reader.header().sample_count as u64;
    let header_line_count = vcf_reader.header().header_lines.len() as u64;"#
    );

    // Validate headers for any `VcfFilter` stage up front (matches unfused `filter_vcf`).
    for (si, st) in k.stages.iter().enumerate() {
        if matches!(st.kind, VcfStageKind::VcfFilter) {
            let step_id_lit = rust_str(&st.step_id);
            let tool_id_lit = rust_str(&st.tool_id);
            let filter_port = if si == 0 { port_attach.as_str() } else { "" };
            let _ = writeln!(
                out,
                r#"    stage_{si}.validate_header(vcf_reader.header()).map_err(|err| match err {{
        moonwater_vcf_filter::Error::MissingSample {{ .. }} => RunnerError::input("missing_sample", err.to_string(), None, None),
        other => RunnerError::config(other.to_string()),
    }}.with_step({step_id_lit}).with_tool({tool_id_lit}){filter_port})?;"#
            );
        }
    }

    // 4. Single-pass VCF record loop: parse ONCE, mutate/filter in place, accumulate stats.
    // On native with `threads > 1`, when no stage before `VcfFilter` can silently drop records,
    // split raw VCF lines into 256 KiB chunks and run parse -> stages -> stats in parallel across
    // `limits.threads` workers with deterministic earliest-error fencing, exact post-filter
    // `(line, record)` remapping, and associative merge.
    let n_stages = k.stages.len();
    let n_total = n_stages + 1;
    let mut seen_filter_or_intersect = false;
    let mut can_parallel_static = true;
    let mut norm_guards: Vec<usize> = Vec::new();
    for (si, st) in k.stages.iter().enumerate() {
        match st.kind {
            VcfStageKind::VcfNormalize => {
                norm_guards.push(si);
            }
            VcfStageKind::VcfFilter => {
                if seen_filter_or_intersect {
                    can_parallel_static = false;
                }
                seen_filter_or_intersect = true;
            }
            VcfStageKind::VcfBedIntersect => {
                seen_filter_or_intersect = true;
            }
        }
    }
    let has_filter_stage = k
        .stages
        .iter()
        .any(|st| matches!(st.kind, VcfStageKind::VcfFilter));
    let mut runtime_par_cond = if can_parallel_static {
        "limits.threads > 1".to_string()
    } else {
        "false".to_string()
    };
    if can_parallel_static && has_filter_stage {
        for &si in &norm_guards {
            let _ = write!(runtime_par_cond, " && stage_{si}.rejects_ref_mismatch()");
        }
    }

    let _ = writeln!(out, "\n    let mut ran_parallel = false;");
    let _ = writeln!(out, "    #[cfg(not(target_arch = \"wasm32\"))]");
    let _ = writeln!(out, "    if {runtime_par_cond} {{");
    let _ = writeln!(
        out,
        r#"        ran_parallel = true;
        let expected_cols = vcf_reader.header().column_count;
        let n_threads = limits.threads;
        let chan_cap = n_threads.saturating_mul(2).max(2);
        let (work_tx, work_rx) = std::sync::mpsc::sync_channel::<(Vec<u8>, u64, u64)>(chan_cap);
        let work_rx = Arc::new(std::sync::Mutex::new(work_rx));
        let (recycle_tx, recycle_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(chan_cap + n_threads);
        let earliest_err_rec = Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));"#
    );
    for (si, st) in k.stages.iter().enumerate() {
        if matches!(st.kind, VcfStageKind::VcfNormalize) {
            let _ = writeln!(
                out,
                "        let first_exact_{si} = Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));"
            );
        }
    }

    // Collect BedIntersect indices for worker return tuple.
    let bed_stage_indices: Vec<usize> = k
        .stages
        .iter()
        .enumerate()
        .filter_map(|(si, st)| matches!(st.kind, VcfStageKind::VcfBedIntersect).then_some(si))
        .collect();
    let norm_stage_indices: Vec<usize> = k
        .stages
        .iter()
        .enumerate()
        .filter_map(|(si, st)| matches!(st.kind, VcfStageKind::VcfNormalize).then_some(si))
        .collect();
    let has_norm = !norm_stage_indices.is_empty();

    let _ = writeln!(
        out,
        "        let (reader_err, worker_outputs) = std::thread::scope(|scope| {{"
    );
    for (si, _) in k.stages.iter().enumerate() {
        let _ = writeln!(out, "            let stage_{si}_ref = &stage_{si};");
    }
    let _ = writeln!(out, "            let sink_cfg_ref = &sink_cfg;");
    let _ = writeln!(
        out,
        "            let mut handles = Vec::with_capacity(n_threads);"
    );
    let _ = writeln!(out, "            for _ in 0..n_threads {{");
    let _ = writeln!(out, "                let rx = Arc::clone(&work_rx);");
    let _ = writeln!(out, "                let rec_tx = recycle_tx.clone();");
    let _ = writeln!(
        out,
        "                let err_fence = Arc::clone(&earliest_err_rec);"
    );
    for &si in &norm_stage_indices {
        let _ = writeln!(
            out,
            "                let fe_{si} = Arc::clone(&first_exact_{si});"
        );
    }
    let _ = writeln!(out, "                handles.push(scope.spawn(move || {{");
    let _ = writeln!(
        out,
        "                    let mut rec = moonwater_vcfio::VcfRecord::default();"
    );
    let _ = writeln!(
        out,
        "                    let mut local_sink = moonwater_vcf_stats::VcfStatsRecordSink::new(sink_cfg_ref);"
    );
    for &si in &norm_stage_indices {
        let _ = writeln!(
            out,
            "                    let mut alleles_{si} = moonwater_vcf_normalize::VcfNormalizeWorkerScratch::default();"
        );
    }
    for &si in &bed_stage_indices {
        let _ = writeln!(
            out,
            "                    let mut bed_state_{si} = moonwater_vcf_bed_intersect::VcfBedIntersectWorkerState::default();"
        );
    }
    let _ = writeln!(
        out,
        "                    let mut chunk_counts: Vec<(u64, [u64; {n_total}])> = Vec::new();"
    );
    if has_norm {
        let _ = writeln!(
            out,
            "                    let mut first_err: Option<(u64, u64, usize, u64, RunnerError, Option<(usize, moonwater_vcf_normalize::Error)>)> = None;"
        );
    } else {
        let _ = writeln!(
            out,
            "                    let mut first_err: Option<(u64, u64, usize, u64, RunnerError)> = None;"
        );
    }
    let _ = writeln!(
        out,
        r#"                    loop {{
                        let msg = {{
                            let guard = rx.lock().expect("fused vcf worker queue poisoned");
                            guard.recv()
                        }};
                        let Ok((chunk, first_line_no, first_rec_idx)) = msg else {{
                            break;
                        }};
                        if first_rec_idx >= err_fence.load(std::sync::atomic::Ordering::Acquire) {{
                            let _ = rec_tx.try_send(chunk);
                            break;
                        }}
                        let mut local_counts = [0u64; {n_total}];
                        let mut cursor = 0usize;
                        let mut offset: u64 = 0;
                        let mut hit_err = false;
                        while cursor < chunk.len() {{
                            let end = moonwater_vcfio::find_newline(&chunk[cursor..]).map_or(chunk.len(), |i| cursor + i);
                            let mut raw_line = &chunk[cursor..end];
                            if raw_line.last() == Some(&b'\r') {{
                                raw_line = &raw_line[..raw_line.len() - 1];
                            }}
                            cursor = if end < chunk.len() {{ end + 1 }} else {{ chunk.len() }};
                            let line_no = first_line_no + offset;
                            let rec_idx = first_rec_idx + offset;
                            offset += 1;
                            if rec_idx >= err_fence.load(std::sync::atomic::Ordering::Acquire) {{
                                hit_err = true;
                                break;
                            }}
                            if let Err(vcf_err) = moonwater_vcfio::parse_record_line(raw_line, expected_cols, line_no, rec_idx, &mut rec) {{
                                let mapped = {map_head_vcfio_expr};
                                err_fence.fetch_min(rec_idx, std::sync::atomic::Ordering::AcqRel);"#
    );
    if has_norm {
        let _ = writeln!(
            out,
            "                                first_err = Some((rec_idx, first_rec_idx, usize::MAX, 0, mapped, None));"
        );
    } else {
        let _ = writeln!(
            out,
            "                                first_err = Some((rec_idx, first_rec_idx, usize::MAX, 0, mapped));"
        );
    }
    let _ = writeln!(
        out,
        r#"                                hit_err = true;
                                break;
                            }}"#
    );

    for (si, st) in k.stages.iter().enumerate() {
        let step_id_lit = rust_str(&st.step_id);
        let tool_id_lit = rust_str(&st.tool_id);
        let _ = writeln!(
            out,
            "                            let local_s_rec_{si} = local_counts[{si}];\n                            local_counts[{si}] += 1;"
        );
        match st.kind {
            VcfStageKind::VcfNormalize => {
                let _ = writeln!(
                    out,
                    r#"                            match stage_{si}_ref.normalize_in_place_shared(&mut alleles_{si}, &mut rec, line_no, rec_idx) {{
                                Ok(keep) => {{
                                    fe_{si}.fetch_min(rec_idx, std::sync::atomic::Ordering::Relaxed);
                                    if !keep {{ continue; }}
                                }}
                                Err(err) => {{
                                    let is_unknown = matches!(err, moonwater_vcf_normalize::Error::UnknownChrom {{ .. }});
                                    let mapped = map_norm_err(&err, Some(line_no), Some(rec_idx), {step_id_lit}, {tool_id_lit});
                                    err_fence.fetch_min(rec_idx, std::sync::atomic::Ordering::AcqRel);
                                    first_err = Some((rec_idx, first_rec_idx, {si}, local_s_rec_{si}, mapped, if is_unknown {{ Some(({si}, err)) }} else {{ None }}));
                                    hit_err = true;
                                    break;
                                }}
                            }}"#
                );
            }
            VcfStageKind::VcfFilter => {
                let filter_port = if si == 0 { port_attach.as_str() } else { "" };
                let err_store = if has_norm {
                    format!("first_err = Some((rec_idx, first_rec_idx, {si}, local_s_rec_{si}, mapped, None));")
                } else {
                    format!("first_err = Some((rec_idx, first_rec_idx, {si}, local_s_rec_{si}, mapped));")
                };
                let _ = writeln!(
                    out,
                    r#"                            match stage_{si}_ref.keep(&rec, raw_line, line_no, rec_idx) {{
                                Ok(true) => {{}}
                                Ok(false) => continue,
                                Err(err) => {{
                                    let mapped = map_filter_err(err, line_no, rec_idx, {step_id_lit}, {tool_id_lit}){filter_port};
                                    err_fence.fetch_min(rec_idx, std::sync::atomic::Ordering::AcqRel);
                                    {err_store}
                                    hit_err = true;
                                    break;
                                }}
                            }}"#
                );
            }
            VcfStageKind::VcfBedIntersect => {
                let err_store = if has_norm {
                    format!("first_err = Some((rec_idx, first_rec_idx, {si}, local_s_rec_{si}, mapped, None));")
                } else {
                    format!("first_err = Some((rec_idx, first_rec_idx, {si}, local_s_rec_{si}, mapped));")
                };
                let _ = writeln!(
                    out,
                    r#"                            match stage_{si}_ref.keep_shared(&mut bed_state_{si}, &rec, raw_line) {{
                                Ok(true) => {{}}
                                Ok(false) => continue,
                                Err(err) => {{
                                    let mapped = map_bed_err(err, Some(line_no), Some(rec_idx), {step_id_lit}, {tool_id_lit});
                                    err_fence.fetch_min(rec_idx, std::sync::atomic::Ordering::AcqRel);
                                    {err_store}
                                    hit_err = true;
                                    break;
                                }}
                            }}"#
                );
            }
        }
    }

    let sink_err_store = if has_norm {
        format!(
            "first_err = Some((rec_idx, first_rec_idx, {n_stages}, local_sink_rec, mapped, None));"
        )
    } else {
        format!("first_err = Some((rec_idx, first_rec_idx, {n_stages}, local_sink_rec, mapped));")
    };
    let _ = writeln!(
        out,
        r#"                            let local_sink_rec = local_counts[{n_stages}];
                            local_counts[{n_stages}] += 1;
                            if let Err(err) = local_sink.observe_record(&rec, raw_line) {{
                                let mapped = map_stats_err(err, Some(line_no), Some(rec_idx), {sink_step_lit});
                                err_fence.fetch_min(rec_idx, std::sync::atomic::Ordering::AcqRel);
                                {sink_err_store}
                                hit_err = true;
                                break;
                            }}
                        }}
                        chunk_counts.push((first_rec_idx, local_counts));
                        let _ = rec_tx.try_send(chunk);
                        if hit_err {{
                            break;
                        }}
                    }}"#
    );

    // Worker return tuple: (chunk_counts, local_sink, [bed_states...], first_err)
    let bed_tuple_elems: Vec<String> = bed_stage_indices
        .iter()
        .map(|si| format!("bed_state_{si}"))
        .collect();
    let bed_tuple_expr = format!("({},)", bed_tuple_elems.join(", "));
    if bed_stage_indices.is_empty() {
        let _ = writeln!(
            out,
            "                    (chunk_counts, local_sink, first_err)"
        );
    } else {
        let _ = writeln!(
            out,
            "                    (chunk_counts, local_sink, {bed_tuple_expr}, first_err)"
        );
    }
    let _ = writeln!(out, "                }}));");
    let _ = writeln!(out, "            }}");
    let _ = writeln!(
        out,
        r#"            drop(work_rx);
            drop(recycle_tx);
            let mut reader_err: Option<(u64, RunnerError)> = None;
            loop {{
                if earliest_err_rec.load(std::sync::atomic::Ordering::Acquire) != u64::MAX {{
                    break;
                }}
                let mut buf = recycle_rx.try_recv().unwrap_or_else(|_| Vec::with_capacity(256 * 1024));
                match vcf_reader.read_raw_chunk(256 * 1024, &mut buf) {{
                    Ok(Some((fl, fr, _))) => {{
                        if work_tx.send((buf, fl, fr)).is_err() {{
                            break;
                        }}
                    }}
                    Ok(None) => break,
                    Err(vcf_err) => {{
                        let err_rec = vcf_reader.records_read();
                        let mapped = {map_head_vcfio_expr};
                        earliest_err_rec.fetch_min(err_rec, std::sync::atomic::Ordering::AcqRel);
                        reader_err = Some((err_rec, mapped));
                        break;
                    }}
                }}
            }}
            drop(work_tx);
            let mut outputs = Vec::with_capacity(handles.len());
            for h in handles {{
                outputs.push(h.join().expect("fused vcf worker panicked"));
            }}
            (reader_err, outputs)
        }});"#
    );

    // Resolve earliest error across reader_err and all workers, preserving chunk counts for remapping.
    if has_norm {
        let _ = writeln!(
            out,
            "        let mut best_err: Option<(u64, u64, usize, u64, RunnerError, Option<(usize, moonwater_vcf_normalize::Error)>)> = reader_err.map(|(r, e)| (r, r, usize::MAX, 0, e, None));"
        );
    } else {
        let _ = writeln!(
            out,
            "        let mut best_err: Option<(u64, u64, usize, u64, RunnerError)> = reader_err.map(|(r, e)| (r, r, usize::MAX, 0, e));"
        );
    }
    let _ = writeln!(
        out,
        "        let mut all_chunk_counts: Vec<(u64, [u64; {n_total}])> = Vec::new();"
    );
    if bed_stage_indices.is_empty() {
        let _ = writeln!(
            out,
            "        for (c_counts, local_sink, w_err) in worker_outputs {{"
        );
    } else {
        let pat_elems: Vec<String> = bed_stage_indices
            .iter()
            .map(|si| format!("bs_{si}"))
            .collect();
        let pat = format!("({},)", pat_elems.join(", "));
        let _ = writeln!(
            out,
            "        for (c_counts, local_sink, {pat}, w_err) in worker_outputs {{"
        );
    }
    let _ = writeln!(out, "            all_chunk_counts.extend(c_counts);");
    if has_norm {
        let _ = writeln!(
            out,
            r#"            if let Some((r, cfr, est, lsr, e, norm_e)) = w_err {{
                if best_err.as_ref().is_none_or(|(br, _, _, _, _, _)| r < *br) {{
                    best_err = Some((r, cfr, est, lsr, e, norm_e));
                }}
            }}"#
        );
    } else {
        let _ = writeln!(
            out,
            r#"            if let Some((r, cfr, est, lsr, e)) = w_err {{
                if best_err.as_ref().is_none_or(|(br, _, _, _, _)| r < *br) {{
                    best_err = Some((r, cfr, est, lsr, e));
                }}
            }}"#
        );
    }
    let _ = writeln!(
        out,
        r#"            if best_err.is_none() {{
                stats_sink.merge(local_sink).map_err(|err| map_stats_err(err, None, None, {sink_step_lit}))?;"#
    );
    for &si in &bed_stage_indices {
        let _ = writeln!(
            out,
            "                stage_{si}.merge_worker_state(bs_{si});"
        );
    }
    let _ = writeln!(out, "            }}");
    let _ = writeln!(out, "        }}");
    let remap_block = r#"            let (global_stage_line, global_stage_rec) = if err_stage != usize::MAX && err_stage > 0 {
                let mut g_rec = err_local_rec;
                for &(c_first_rec, c_counts) in &all_chunk_counts {
                    if c_first_rec < err_chunk_first_rec {
                        g_rec += c_counts[err_stage];
                    }
                }
                let g_line = header_line_count + 1 + g_rec;
                if let Some(old_l) = mapped.line {
                    mapped.message = mapped.message.replace(&format!("line {old_l}"), &format!("line {g_line}"));
                    mapped.line = Some(g_line);
                }
                if let Some(old_r) = mapped.record {
                    mapped.message = mapped.message.replace(&format!("record {old_r}"), &format!("record {g_rec}"));
                    mapped.record = Some(g_rec);
                }
                (g_line, g_rec)
            } else {
                (mapped.line.unwrap_or(0), err_rec)
            };"#;
    if has_norm {
        let _ = writeln!(
            out,
            "        if let Some((err_rec, err_chunk_first_rec, err_stage, err_local_rec, mut mapped, norm_opt)) = best_err {{"
        );
        let _ = writeln!(out, "{remap_block}");
        let _ = writeln!(
            out,
            "            if let Some((norm_si, norm_err)) = norm_opt {{"
        );
        let _ = writeln!(out, "                match norm_si {{");
        for &si in &norm_stage_indices {
            let step_id_lit = rust_str(&k.stages[si].step_id);
            let tool_id_lit = rust_str(&k.stages[si].tool_id);
            let _ = writeln!(
                out,
                r#"                    {si} => {{
                        let had_prior = first_exact_{si}.load(std::sync::atomic::Ordering::Acquire) < err_rec;
                        let resolved = stage_{si}.resolve_unknown_chrom(norm_err, had_prior);
                        let mut r_err = map_norm_err(&resolved, None, Some(global_stage_rec), {step_id_lit}, {tool_id_lit});
                        if {si} > 0 {{
                            if r_err.line.is_some() {{ r_err.line = Some(global_stage_line); }}
                            if r_err.record.is_some() {{ r_err.record = Some(global_stage_rec); }}
                        }}
                        return Err(r_err);
                    }}"#
            );
        }
        let _ = writeln!(out, "                    _ => return Err(mapped),");
        let _ = writeln!(out, "                }}");
        let _ = writeln!(out, "            }}");
        let _ = writeln!(out, "            return Err(mapped);");
        let _ = writeln!(out, "        }}");
    } else {
        let _ = writeln!(
            out,
            "        if let Some((err_rec, err_chunk_first_rec, err_stage, err_local_rec, mut mapped)) = best_err {{"
        );
        let _ = writeln!(out, "{remap_block}");
        let _ = writeln!(out, "            return Err(mapped);");
        let _ = writeln!(out, "        }}");
    }
    let _ = writeln!(out, "    }}");

    // Sequential 1T / wasm32 path (exact fallback).
    let _ = writeln!(out, "\n    if !ran_parallel {{");
    for si in 1..n_stages {
        let _ = writeln!(out, "        let mut seq_stage_rec_{si}: u64 = 0;");
    }
    let _ = writeln!(out, "        let mut seq_sink_rec: u64 = 0;");
    let _ = writeln!(
        out,
        r#"        let mut rec = moonwater_vcfio::VcfRecord::default();
        while vcf_reader.read_record(&mut rec).map_err(|vcf_err| {{
            {map_head_vcfio_expr}
        }})? {{
            let line_no = vcf_reader.lines_read();
            let rec_idx = vcf_reader.records_read() - 1;
            let raw_line = vcf_reader.last_line();"#
    );

    for (si, st) in k.stages.iter().enumerate() {
        let step_id_lit = rust_str(&st.step_id);
        let tool_id_lit = rust_str(&st.tool_id);
        let (l_var, r_var) = if si == 0 {
            ("line_no".to_string(), "rec_idx".to_string())
        } else {
            let _ = writeln!(
                out,
                "            let s_rec_{si} = seq_stage_rec_{si};\n            seq_stage_rec_{si} += 1;\n            let s_line_{si} = header_line_count + 1 + s_rec_{si};"
            );
            (format!("s_line_{si}"), format!("s_rec_{si}"))
        };
        match st.kind {
            VcfStageKind::VcfNormalize => {
                let _ = writeln!(
                    out,
                    r#"            if !stage_{si}.normalize_in_place(&mut rec, {l_var}, {r_var})
                .map_err(|err| map_norm_err(&err, Some({l_var}), Some({r_var}), {step_id_lit}, {tool_id_lit}))? {{
                continue;
            }}"#
                );
            }
            VcfStageKind::VcfFilter => {
                let filter_port = if si == 0 { port_attach.as_str() } else { "" };
                let _ = writeln!(
                    out,
                    r#"            if !stage_{si}.keep(&rec, raw_line, {l_var}, {r_var})
                .map_err(|err| map_filter_err(err, {l_var}, {r_var}, {step_id_lit}, {tool_id_lit}){filter_port})? {{
                continue;
            }}"#
                );
            }
            VcfStageKind::VcfBedIntersect => {
                let _ = writeln!(
                    out,
                    r#"            if !stage_{si}.keep(&rec, raw_line)
                .map_err(|err| map_bed_err(err, Some({l_var}), Some({r_var}), {step_id_lit}, {tool_id_lit}))? {{
                continue;
            }}"#
                );
            }
        }
    }

    let _ = writeln!(
        out,
        r#"            let s_rec_sink = seq_sink_rec;
            seq_sink_rec += 1;
            let s_line_sink = header_line_count + 1 + s_rec_sink;
            stats_sink.observe_record(&rec, raw_line)
                .map_err(|err| map_stats_err(err, Some(s_line_sink), Some(s_rec_sink), {sink_step_lit}))?;
        }}
    }}
    let _ = io::copy(&mut vcf_input, &mut io::sink());"#
    );

    // 5. Finalize any deferred `VcfBedIntersect` chrom-mismatch checks BEFORE emitting stats.
    for (si, st) in k.stages.iter().enumerate() {
        if matches!(st.kind, VcfStageKind::VcfBedIntersect) {
            let step_id_lit = rust_str(&st.step_id);
            let tool_id_lit = rust_str(&st.tool_id);
            let _ = writeln!(
                out,
                "    stage_{si}.finish().map_err(|err| map_bed_err(err, None, None, {step_id_lit}, {tool_id_lit}))?;"
            );
        }
    }

    let _ = writeln!(
        out,
        r#"    let mut out_bytes = stats_sink.finish(sample_count).to_canonical_json();
    out_bytes.push(b'\n');
    sink_outputs.push(({sink_idx}, out_bytes));
    Ok(())
}}
"#
    );
}

/// Emit incremental push-streaming fused kernel structs (`FusedStreamKernel{kid}`)
/// used by `CompiledRecipeStream` (`moonwater-stream-v1`) on both native and
/// `wasm32-unknown-unknown` targets.
pub fn emit_fused_stream_kernels_rust(plan: &FusionPlan) -> String {
    if !plan.has_fused_kernels() {
        return String::new();
    }
    let mut out = String::new();
    for kernel in &plan.kernels {
        match kernel {
            FusedKernel::SeqFilterFanout(k) => emit_stream_seq_fanout(&mut out, k),
            FusedKernel::BamFanout(k) => emit_stream_bam_fanout(&mut out, k),
            FusedKernel::VcfPipeline(k) => emit_stream_vcf_pipeline(&mut out, k),
        }
    }
    out
}

fn emit_stream_seq_fanout(out: &mut String, k: &SeqFilterFanoutKernel) {
    let kid = k.kernel_id;
    let fidx = k.filter_step_idx;
    let fstep_lit = rust_str(&k.filter_step_id);
    let fmt_variant = match k.format {
        SeqFormat::Fasta => "Fasta",
        SeqFormat::Fastq => "Fastq",
    };
    let seq_port_attach = match &k.source_input {
        Some(ext_name) => format!(".with_port({})", rust_str(ext_name)),
        None => String::new(),
    };

    let _ = writeln!(out, "\nstruct FusedStreamKernel{kid} {{");
    let _ = writeln!(out, "    decoder: moonwater_seqio::PushSeqDecoder,");
    let _ = writeln!(out, "    filter_cfg: moonwater_seq_filter::Config,");
    for (ci, c) in k.consumers.iter().enumerate() {
        let ty = match c.kind {
            SeqConsumerKind::SeqStats => "moonwater_seq_stats::SeqStatsRecordSink",
            SeqConsumerKind::SeqQual => "moonwater_seq_qual::SeqQualRecordSink",
            SeqConsumerKind::SeqKmer => "moonwater_seq_kmer::SeqKmerRecordSink",
        };
        let _ = writeln!(out, "    sink_{ci}: Option<{ty}>,");
    }
    let _ = writeln!(out, "    ended: bool,");
    let _ = writeln!(out, "}}\n");

    let _ = writeln!(out, "impl FusedStreamKernel{kid} {{");
    let _ = writeln!(
        out,
        r#"    fn new(limits: &ExecLimits) -> Result<Self, RunnerError> {{
        let filter_cfg = moonwater_seq_filter::parse_config(STEP_CONFIGS[{fidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({fstep_lit}).with_tool("moonwater.seq-filter"))?;
        filter_cfg
            .validate()
            .map_err(|e| RunnerError::config(e.to_string()).with_step({fstep_lit}).with_tool("moonwater.seq-filter"))?;
        let reader_limits = moonwater_seqio::ReaderLimits::new(limits.max_record_bytes);
        let decoder = moonwater_seqio::PushSeqDecoder::with_limits(moonwater_seqio::Format::{fmt_variant}, reader_limits);"#
    );

    for (ci, c) in k.consumers.iter().enumerate() {
        let sidx = c.step_idx;
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            SeqConsumerKind::SeqStats => {
                let _ = writeln!(
                    out,
                    r#"        let _cfg_{ci} = moonwater_seq_stats::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let lim_{ci} = moonwater_seq_stats::Limits::new(limits.max_record_bytes, limits.max_records);
        let sink_{ci} = moonwater_seq_stats::SeqStatsRecordSink::new(&lim_{ci});"#
                );
            }
            SeqConsumerKind::SeqQual => {
                let _ = writeln!(
                    out,
                    r#"        let cfg_{ci} = moonwater_seq_qual::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let sink_{ci} = moonwater_seq_qual::SeqQualRecordSink::new(&cfg_{ci});"#
                );
            }
            SeqConsumerKind::SeqKmer => {
                let _ = writeln!(
                    out,
                    r#"        let cfg_{ci} = moonwater_seq_kmer::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let lim_{ci} = moonwater_seq_kmer::Limits::new(limits.max_record_bytes, limits.max_distinct_kmers);
        let sink_{ci} = moonwater_seq_kmer::SeqKmerRecordSink::new(&cfg_{ci}, &lim_{ci})
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
        }
    }

    let _ = writeln!(out, "        Ok(Self {{");
    let _ = writeln!(out, "            decoder,");
    let _ = writeln!(out, "            filter_cfg,");
    for ci in 0..k.consumers.len() {
        let _ = writeln!(out, "            sink_{ci}: Some(sink_{ci}),");
    }
    let _ = writeln!(out, "            ended: false,");
    let _ = writeln!(out, "        }})");
    let _ = writeln!(out, "    }}");

    let mut dispatch_body = String::new();
    let _ = writeln!(
        dispatch_body,
        r#"            let (seq, qual_opt): (&[u8], Option<&[u8]>) = match rec {{
                moonwater_seqio::Record::Fasta(r) => (&r.seq, None),
                moonwater_seqio::Record::Fastq(r) => (&r.seq, Some(&r.qual)),
            }};
            if !moonwater_seq_filter::keep_sequence(seq, filter_cfg) {{
                return Ok(());
            }}"#
    );
    for (ci, c) in k.consumers.iter().enumerate() {
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            SeqConsumerKind::SeqStats => {
                let _ = writeln!(
                    dispatch_body,
                    r#"            sink_{ci}.observe_seq(seq).map_err(|err| match err {{
                moonwater_seq_stats::Error::TooManyRecords {{ .. }} => RunnerError::limit("too_many_records", err.to_string()),
                moonwater_seq_stats::Error::LengthOverflow => RunnerError::limit("length_overflow", err.to_string()),
                other => RunnerError::input("seq_stats_error", other.to_string(), None, None),
            }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            SeqConsumerKind::SeqQual => {
                let _ = writeln!(
                    dispatch_body,
                    r#"            sink_{ci}.observe_qual(qual_opt.expect("FASTQ quality bytes present")).map_err(|err| match err {{
                moonwater_seq_qual::Error::InvalidQualityScore {{ record, .. }} => RunnerError::input("invalid_quality_score", err.to_string(), None, Some(record)),
                moonwater_seq_qual::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
                other => RunnerError::input("seq_qual_error", other.to_string(), None, None),
            }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            SeqConsumerKind::SeqKmer => {
                let _ = writeln!(
                    dispatch_body,
                    r#"            sink_{ci}.observe_seq(seq).map_err(|err| match err {{
                moonwater_seq_kmer::Error::InvalidBase {{ record, .. }} => RunnerError::input("invalid_base", err.to_string(), None, Some(record)),
                moonwater_seq_kmer::Error::TooManyDistinctKmers {{ .. }} => RunnerError::limit("too_many_distinct_kmers", err.to_string()),
                moonwater_seq_kmer::Error::CountOverflow => RunnerError::limit("count_overflow", err.to_string()),
                other => RunnerError::input("seq_kmer_error", other.to_string(), None, None),
            }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
        }
    }
    dispatch_body.push_str("            Ok(())\n");

    let mut bind_sinks = String::new();
    for ci in 0..k.consumers.len() {
        let _ = writeln!(
            bind_sinks,
            "        let sink_{ci} = self.sink_{ci}.as_mut().expect(\"fused seq sink active\");"
        );
    }

    let _ = writeln!(
        out,
        r#"
    fn push(&mut self, port: &str, chunk: &[u8]) -> Result<(), RunnerError> {{
        if self.ended {{
            return Err(RunnerError::config(format!("port `{{port}}` has already reached EOF")).with_port(port));
        }}
        let filter_cfg = &self.filter_cfg;
{bind_sinks}        let mut on_rec = |rec: &moonwater_seqio::Record| -> Result<(), RunnerError> {{
{dispatch_body}        }};
        self.decoder.push(chunk, &mut on_rec).map_err(|err| match err {{
            moonwater_seqio::PushSeqError::Seq(seq_err) => map_seqio_err(
                &format!("{{:?}}", seq_err.kind()),
                seq_err.to_string(),
                seq_err.line(),
                seq_err.record_index(),
            ).with_step({fstep_lit}).with_tool("moonwater.seq-filter"){seq_port_attach},
            moonwater_seqio::PushSeqError::Callback(e) => e,
        }})
    }}

    fn end(&mut self, port: &str) -> Result<Option<Vec<(usize, Vec<u8>)>>, RunnerError> {{
        if self.ended {{
            return Err(RunnerError::config(format!("port `{{port}}` has already reached EOF")).with_port(port));
        }}
        self.ended = true;
        {{
            let filter_cfg = &self.filter_cfg;
{bind_sinks}            let mut on_rec = |rec: &moonwater_seqio::Record| -> Result<(), RunnerError> {{
{dispatch_body}            }};
            self.decoder.finish(&mut on_rec).map_err(|err| match err {{
                moonwater_seqio::PushSeqError::Seq(seq_err) => map_seqio_err(
                    &format!("{{:?}}", seq_err.kind()),
                    seq_err.to_string(),
                    seq_err.line(),
                    seq_err.record_index(),
                ).with_step({fstep_lit}).with_tool("moonwater.seq-filter"){seq_port_attach},
                moonwater_seqio::PushSeqError::Callback(e) => e,
            }})?;
        }}
        let mut emitted = Vec::with_capacity({nc});"#,
        nc = k.consumers.len()
    );

    for (ci, c) in k.consumers.iter().enumerate() {
        let sidx = c.step_idx;
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            SeqConsumerKind::SeqStats => {
                let _ = writeln!(
                    out,
                    r#"        let mut bytes_{ci} = self.sink_{ci}.take().expect("fused seq sink present").finish().to_canonical_json();
        bytes_{ci}.push(b'\n');
        emitted.push(({sidx}, bytes_{ci}));"#
                );
            }
            SeqConsumerKind::SeqQual => {
                let _ = writeln!(
                    out,
                    r#"        let summary_{ci} = self.sink_{ci}.take().expect("fused seq sink present").finish().map_err(|err| match err {{
            moonwater_seq_qual::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
            other => RunnerError::input("seq_qual_error", other.to_string(), None, None),
        }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let mut bytes_{ci} = summary_{ci}.to_canonical_json();
        bytes_{ci}.push(b'\n');
        emitted.push(({sidx}, bytes_{ci}));"#
                );
            }
            SeqConsumerKind::SeqKmer => {
                let _ = writeln!(
                    out,
                    r#"        let mut bytes_{ci} = self.sink_{ci}.take().expect("fused seq sink present").finish().to_canonical_json();
        bytes_{ci}.push(b'\n');
        emitted.push(({sidx}, bytes_{ci}));"#
                );
            }
        }
    }

    let _ = writeln!(out, "        Ok(Some(emitted))\n    }}\n}}");
}

fn emit_stream_bam_fanout(out: &mut String, k: &BamFanoutKernel) {
    let kid = k.kernel_id;
    let src_lit = rust_str(&k.source_input);
    let first_step_lit = rust_str(&k.consumers[0].step_id);
    let first_tool_lit = rust_str(&k.consumers[0].tool_id);

    let aux_consumers: Vec<(usize, &BamFanoutConsumer)> = k
        .consumers
        .iter()
        .enumerate()
        .filter(|(_, c)| c.aux_port.is_some())
        .collect();

    let _ = writeln!(out, "\nstruct FusedBamActive{kid} {{");
    let _ = writeln!(out, "    decoder: moonwater_bamio::PushBamDecoder,");
    let _ = writeln!(out, "    header_inited: bool,");
    for (ci, c) in k.consumers.iter().enumerate() {
        let ty = match c.kind {
            BamConsumerKind::BamStats => "moonwater_bam_stats::BamStatsRecordSink",
            BamConsumerKind::BamDepth => "moonwater_bam_depth::BamDepthRecordSink",
            BamConsumerKind::BamAlleleCounts => {
                "moonwater_bam_allele_counts::BamAlleleCountsRecordSink"
            }
            BamConsumerKind::BamModPileup => "moonwater_bam_mod_pileup::BamModPileupRecordSink",
            BamConsumerKind::BamLongreadQc => "moonwater_bam_longread_qc::BamLongreadQcRecordSink",
            BamConsumerKind::BamBinCounts => "moonwater_bam_bin_counts::BamBinCountsRecordSink",
        };
        let _ = writeln!(out, "    sink_{ci}: {ty},");
    }
    let _ = writeln!(out, "}}\n");

    let _ = writeln!(out, "struct FusedStreamKernel{kid} {{");
    let _ = writeln!(out, "    limits: ExecLimits,");
    for &(ci, _) in &aux_consumers {
        let _ = writeln!(out, "    aux_buf_{ci}: Vec<u8>,");
        let _ = writeln!(out, "    aux_ended_{ci}: bool,");
    }
    let _ = writeln!(out, "    bam_ended: bool,");
    let _ = writeln!(out, "    pending_bam: Vec<u8>,");
    let _ = writeln!(out, "    active: Option<FusedBamActive{kid}>,");
    let _ = writeln!(out, "}}\n");

    // Shared record dispatch body for PushBamDecoder callback.
    let mut dispatch_body = String::new();
    dispatch_body.push_str("        if !*header_inited {\n");
    for (ci, c) in k.consumers.iter().enumerate() {
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            BamConsumerKind::BamStats => {
                let _ = writeln!(dispatch_body, "            sink_{ci}.init_header(header);");
            }
            BamConsumerKind::BamDepth | BamConsumerKind::BamAlleleCounts => {
                let _ = writeln!(
                    dispatch_body,
                    r#"            sink_{ci}.init_header(header).map_err(|err| {{
                let mut e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
                if let Some(p) = err.port() {{ e = e.with_port_if_none(p); }}
                e.with_step({step_id_lit}).with_tool({tool_id_lit})
            }})?;"#
                );
            }
            BamConsumerKind::BamModPileup => {
                let _ = writeln!(
                    dispatch_body,
                    r#"            sink_{ci}.init_header(header).map_err(|err| {{
                let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()) }};
                e.with_step({step_id_lit}).with_tool({tool_id_lit})
            }})?;"#
                );
            }
            BamConsumerKind::BamLongreadQc | BamConsumerKind::BamBinCounts => {
                let _ = writeln!(
                    dispatch_body,
                    r#"            sink_{ci}.init_header(header).map_err(|err| {{
                let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
                e.with_step({step_id_lit}).with_tool({tool_id_lit})
            }})?;"#
                );
            }
        }
    }
    dispatch_body.push_str("            *header_inited = true;\n        }\n");

    if k.hoisted_predicate.mapped_only {
        dispatch_body.push_str(
            "        if (rec.flag() & 0x0004) != 0 || rec.ref_id() < 0 || rec.pos() < 0 { return Ok(()); }\n",
        );
    }
    if k.hoisted_predicate.primary_only {
        dispatch_body.push_str("        if (rec.flag() & 0x0900) != 0 { return Ok(()); }\n");
    }
    if k.hoisted_predicate.min_mapq > 0 {
        let mq = k.hoisted_predicate.min_mapq;
        let _ = writeln!(
            dispatch_body,
            "        if rec.mapq() == 255 || rec.mapq() < {mq} {{ return Ok(()); }}"
        );
    }
    for (ci, c) in k.consumers.iter().enumerate() {
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            BamConsumerKind::BamStats => {
                let _ = writeln!(
                    dispatch_body,
                    r#"        sink_{ci}.observe_record(header, rec).map_err(|err| match err {{
            moonwater_bam_stats::Error::Overflow
            | moonwater_bam_stats::Error::DecompressedTooLarge {{ .. }}
            | moonwater_bam_stats::Error::TooManyReferences {{ .. }}
            | moonwater_bam_stats::Error::RefNameTooLong {{ .. }} => RunnerError::limit(err.kind_name(), err.to_string()),
            moonwater_bam_stats::Error::Io(e) => RunnerError::io(e.to_string()),
            other => RunnerError::input(other.kind_name(), other.to_string(), None, other.record_index()),
        }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            BamConsumerKind::BamDepth | BamConsumerKind::BamAlleleCounts => {
                let _ = writeln!(
                    dispatch_body,
                    r#"        sink_{ci}.observe_record(header, rec).map_err(|err| {{
            let mut e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
            if let Some(p) = err.port() {{ e = e.with_port_if_none(p); }}
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;"#
                );
            }
            BamConsumerKind::BamModPileup => {
                let _ = writeln!(
                    dispatch_body,
                    r#"        sink_{ci}.observe_record(header, rec).map_err(|err| {{
            let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()) }};
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;"#
                );
            }
            BamConsumerKind::BamLongreadQc | BamConsumerKind::BamBinCounts => {
                let _ = writeln!(
                    dispatch_body,
                    r#"        sink_{ci}.observe_record(header, rec).map_err(|err| {{
            let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;"#
                );
            }
        }
    }
    dispatch_body.push_str("        Ok(())\n");

    let mut bind_active_sinks = String::new();
    for ci in 0..k.consumers.len() {
        let _ = writeln!(
            bind_active_sinks,
            "        let sink_{ci} = &mut active.sink_{ci};"
        );
    }

    let _ = writeln!(out, "impl FusedStreamKernel{kid} {{");
    let _ = writeln!(
        out,
        "    fn new(limits: &ExecLimits) -> Result<Self, RunnerError> {{"
    );
    let _ = writeln!(out, "        Ok(Self {{");
    let _ = writeln!(out, "            limits: limits.clone(),");
    for &(ci, _) in &aux_consumers {
        let _ = writeln!(out, "            aux_buf_{ci}: Vec::new(),");
        let _ = writeln!(out, "            aux_ended_{ci}: false,");
    }
    let _ = writeln!(out, "            bam_ended: false,");
    let _ = writeln!(out, "            pending_bam: Vec::new(),");
    let _ = writeln!(out, "            active: None,");
    let _ = writeln!(out, "        }})");
    let _ = writeln!(out, "    }}");

    let all_aux_expr = if aux_consumers.is_empty() {
        "true".to_string()
    } else {
        aux_consumers
            .iter()
            .map(|(ci, _)| format!("self.aux_ended_{ci}"))
            .collect::<Vec<_>>()
            .join(" && ")
    };

    let _ = writeln!(
        out,
        r#"
    fn all_aux_ended(&self) -> bool {{
        {all_aux_expr}
    }}

    fn ensure_active(&mut self) -> Result<(), RunnerError> {{
        if self.active.is_some() {{
            return Ok(());
        }}
        let limits = &self.limits;"#
    );

    for (ci, c) in k.consumers.iter().enumerate() {
        let sidx = c.step_idx;
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            BamConsumerKind::BamStats => {
                let _ = writeln!(
                    out,
                    r#"        let cfg_{ci} = moonwater_bam_stats::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let sink_{ci} = moonwater_bam_stats::BamStatsRecordSink::new(cfg_{ci});"#
                );
            }
            BamConsumerKind::BamDepth => {
                let _ = writeln!(
                    out,
                    r#"        let cfg_{ci} = moonwater_bam_depth::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let lim_{ci} = moonwater_bam_depth::Limits::new(limits.max_decompressed_bytes, moonwater_bam_depth::DEFAULT_MAX_TOTAL_TARGET_BASES, limits.max_line_bytes, limits.max_records).with_threads(1);
        let aux_bytes_{ci} = std::mem::take(&mut self.aux_buf_{ci});
        let sink_{ci} = moonwater_bam_depth::BamDepthRecordSink::new(Cursor::new(aux_bytes_{ci}), cfg_{ci}, &lim_{ci}).map_err(|err| {{
            let mut e = match &err {{
                moonwater_bam_depth::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
                moonwater_bam_depth::Error::Io(io_e) => RunnerError::io(io_e.to_string()),
                moonwater_bam_depth::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => RunnerError::io(err.to_string()),
                moonwater_bam_depth::Error::BedIo(bed_err) if kind_tag(&format!("{{:?}}", bed_err.kind())) == "Io" => RunnerError::io(err.to_string()),
                _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
                _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),
            }};
            if let Some(p) = err.port() {{ e = e.with_port_if_none(p); }}
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;"#
                );
            }
            BamConsumerKind::BamAlleleCounts => {
                let _ = writeln!(
                    out,
                    r#"        let cfg_{ci} = moonwater_bam_allele_counts::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let lim_{ci} = moonwater_bam_allele_counts::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records).with_threads(1);
        let aux_bytes_{ci} = std::mem::take(&mut self.aux_buf_{ci});
        let sink_{ci} = moonwater_bam_allele_counts::BamAlleleCountsRecordSink::new(Cursor::new(aux_bytes_{ci}), cfg_{ci}, &lim_{ci}).map_err(|err| {{
            let mut e = match &err {{
                moonwater_bam_allele_counts::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
                moonwater_bam_allele_counts::Error::Io(io_e) => RunnerError::io(io_e.to_string()),
                moonwater_bam_allele_counts::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => RunnerError::io(err.to_string()),
                moonwater_bam_allele_counts::Error::VcfIo(vcf_err) if kind_tag(&format!("{{:?}}", vcf_err.kind())) == "Io" => RunnerError::io(err.to_string()),
                _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
                _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),
            }};
            if let Some(p) = err.port() {{ e = e.with_port_if_none(p); }}
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;"#
                );
            }
            BamConsumerKind::BamModPileup => {
                let _ = writeln!(
                    out,
                    r#"        let cfg_{ci} = moonwater_bam_mod_pileup::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let lim_{ci} = moonwater_bam_mod_pileup::Limits::new(limits.max_decompressed_bytes).with_threads(1);
        let sink_{ci} = moonwater_bam_mod_pileup::BamModPileupRecordSink::new(cfg_{ci}, &lim_{ci})
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            BamConsumerKind::BamLongreadQc => {
                let _ = writeln!(
                    out,
                    r#"        let cfg_{ci} = moonwater_bam_longread_qc::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let lim_{ci} = moonwater_bam_longread_qc::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records).with_threads(1);
        let aux_bytes_{ci} = std::mem::take(&mut self.aux_buf_{ci});
        let sink_{ci} = moonwater_bam_longread_qc::BamLongreadQcRecordSink::new(Cursor::new(aux_bytes_{ci}), cfg_{ci}, &lim_{ci}).map_err(|err| {{
            let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;"#
                );
            }
            BamConsumerKind::BamBinCounts => {
                let _ = writeln!(
                    out,
                    r#"        let cfg_{ci} = moonwater_bam_bin_counts::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let lim_{ci} = moonwater_bam_bin_counts::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records);
        let aux_bytes_{ci} = std::mem::take(&mut self.aux_buf_{ci});
        let sink_{ci} = moonwater_bam_bin_counts::BamBinCountsRecordSink::new(Cursor::new(aux_bytes_{ci}), cfg_{ci}, &lim_{ci}).map_err(|err| {{
            let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;"#
                );
            }
        }
    }

    let _ = writeln!(
        out,
        r#"        let bam_limits = moonwater_bamio::Limits::new(limits.max_decompressed_bytes).with_threads(1);
        let decoder = moonwater_bamio::PushBamDecoder::with_options(bam_limits, false, false);
        self.active = Some(FusedBamActive{kid} {{
            decoder,
            header_inited: false,"#
    );
    for ci in 0..k.consumers.len() {
        let _ = writeln!(out, "            sink_{ci},");
    }
    let map_head_bam_err_expr = if matches!(
        k.consumers[0].kind,
        BamConsumerKind::BamDepth | BamConsumerKind::BamAlleleCounts
    ) {
        format!(
            "{{ let mut m = map_bamio_err(e); m.message = format!(\"port `alignments`: {{}}\", m.message); m.with_step({first_step_lit}).with_tool({first_tool_lit}).with_port(\"alignments\") }}"
        )
    } else {
        format!(
            "map_bamio_err(e).with_step({first_step_lit}).with_tool({first_tool_lit}).with_port({src_lit})"
        )
    };
    let _ = writeln!(
        out,
        r#"        }});
        Ok(())
    }}

    fn feed_bam(&mut self, bytes: &[u8]) -> Result<(), RunnerError> {{
        let active = self.active.as_mut().expect("active fused BAM kernel initialized");
        let header_inited = &mut active.header_inited;
{bind_active_sinks}        let mut on_rec = |header: &moonwater_bamio::BamHeader, rec: &moonwater_bamio::BamRecordBuf| -> Result<(), RunnerError> {{
{dispatch_body}        }};
        active.decoder.push(bytes, &mut on_rec).map_err(|err| match err {{
            moonwater_bamio::PushBamError::Bam(e) => {map_head_bam_err_expr},
            moonwater_bamio::PushBamError::Callback(e) => e,
        }})
    }}

    fn maybe_drain_and_finish(&mut self) -> Result<Option<Vec<(usize, Vec<u8>)>>, RunnerError> {{
        if !self.all_aux_ended() {{
            return Ok(None);
        }}
        self.ensure_active()?;
        let pending = std::mem::take(&mut self.pending_bam);
        if !pending.is_empty() {{
            self.feed_bam(&pending)?;
        }}
        if !self.bam_ended {{
            return Ok(None);
        }}
        let mut active = self.active.take().expect("active fused BAM kernel present at finish");
        let (header, bgzf_eof_present) = {{
            let header_inited = &mut active.header_inited;
{bind_active_sinks}            let mut on_rec = |header: &moonwater_bamio::BamHeader, rec: &moonwater_bamio::BamRecordBuf| -> Result<(), RunnerError> {{
{dispatch_body}            }};
            active.decoder.finish(&mut on_rec).map_err(|err| match err {{
                moonwater_bamio::PushBamError::Bam(e) => {map_head_bam_err_expr},
                moonwater_bamio::PushBamError::Callback(e) => e,
            }})?
        }};
        if !active.header_inited {{"#
    );
    for (ci, c) in k.consumers.iter().enumerate() {
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            BamConsumerKind::BamStats => {
                let _ = writeln!(out, "            active.sink_{ci}.init_header(&header);");
            }
            BamConsumerKind::BamDepth | BamConsumerKind::BamAlleleCounts => {
                let _ = writeln!(
                    out,
                    r#"            active.sink_{ci}.init_header(&header).map_err(|err| {{
                let mut e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
                if let Some(p) = err.port() {{ e = e.with_port_if_none(p); }}
                e.with_step({step_id_lit}).with_tool({tool_id_lit})
            }})?;"#
                );
            }
            BamConsumerKind::BamModPileup => {
                let _ = writeln!(
                    out,
                    r#"            active.sink_{ci}.init_header(&header).map_err(|err| {{
                let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()) }};
                e.with_step({step_id_lit}).with_tool({tool_id_lit})
            }})?;"#
                );
            }
            BamConsumerKind::BamLongreadQc | BamConsumerKind::BamBinCounts => {
                let _ = writeln!(
                    out,
                    r#"            active.sink_{ci}.init_header(&header).map_err(|err| {{
                let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
                e.with_step({step_id_lit}).with_tool({tool_id_lit})
            }})?;"#
                );
            }
        }
    }
    let _ = writeln!(
        out,
        "        }}\n        let mut emitted = Vec::with_capacity({});",
        k.consumers.len()
    );
    for (ci, c) in k.consumers.iter().enumerate() {
        let sidx = c.step_idx;
        let step_id_lit = rust_str(&c.step_id);
        let tool_id_lit = rust_str(&c.tool_id);
        match c.kind {
            BamConsumerKind::BamStats => {
                let _ = writeln!(
                    out,
                    r#"        let summary_{ci} = active.sink_{ci}.finish(&header, bgzf_eof_present).map_err(|err| RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let mut bytes_{ci} = summary_{ci}.to_canonical_json();
        bytes_{ci}.push(b'\n');
        emitted.push(({sidx}, bytes_{ci}));"#
                );
            }
            BamConsumerKind::BamDepth | BamConsumerKind::BamAlleleCounts => {
                let _ = writeln!(
                    out,
                    r#"        let summary_{ci} = active.sink_{ci}.finish(&header, bgzf_eof_present).map_err(|err| {{
            let mut e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
            if let Some(p) = err.port() {{ e = e.with_port_if_none(p); }}
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;
        let bytes_{ci} = summary_{ci}.to_canonical_json_line();
        emitted.push(({sidx}, bytes_{ci}));"#
                );
            }
            BamConsumerKind::BamModPileup => {
                let _ = writeln!(
                    out,
                    r#"        let pileup_{ci} = active.sink_{ci}.finish(&header, bgzf_eof_present).map_err(|err| {{
            let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()) }};
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;
        let mut bytes_{ci} = Vec::new();
        pileup_{ci}.write_bed(&mut bytes_{ci}).map_err(|e| RunnerError::io(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        emitted.push(({sidx}, bytes_{ci}));"#
                );
            }
            BamConsumerKind::BamLongreadQc => {
                let _ = writeln!(
                    out,
                    r#"        let summary_{ci} = active.sink_{ci}.finish(&header, bgzf_eof_present).map_err(|err| {{
            let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;
        let bytes_{ci} = summary_{ci}.to_canonical_json_line();
        emitted.push(({sidx}, bytes_{ci}));"#
                );
            }
            BamConsumerKind::BamBinCounts => {
                let _ = writeln!(
                    out,
                    r#"        let res_{ci} = active.sink_{ci}.finish(&header, bgzf_eof_present).map_err(|err| {{
            let e = if err.is_limit() {{ RunnerError::limit(err.kind_name(), err.to_string()) }} else {{ RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()) }};
            e.with_step({step_id_lit}).with_tool({tool_id_lit})
        }})?;
        let bytes_{ci} = res_{ci}.to_tsv_bytes();
        emitted.push(({sidx}, bytes_{ci}));"#
                );
            }
        }
    }
    let _ = writeln!(out, "        Ok(Some(emitted))\n    }}");

    let _ = writeln!(
        out,
        r#"
    fn push(&mut self, vport: &str, chunk: &[u8]) -> Result<(), RunnerError> {{
        match vport {{"#
    );
    for &(ci, _) in &aux_consumers {
        let _ = writeln!(
            out,
            r#"            "__aux_{ci}" => {{
                if self.aux_ended_{ci} {{
                    return Err(RunnerError::config("port has already reached EOF"));
                }}
                if chunk.len() > self.limits.max_input_bytes.saturating_sub(self.aux_buf_{ci}.len()) {{
                    return Err(RunnerError::limit("input_too_large", format!("buffered streaming input exceeded max_input_bytes ({{}})", self.limits.max_input_bytes)));
                }}
                self.aux_buf_{ci}.extend_from_slice(chunk);
                Ok(())
            }}"#
        );
    }
    let _ = writeln!(
        out,
        r#"            "__bam" => {{
                if self.bam_ended {{
                    return Err(RunnerError::config("port has already reached EOF").with_port({src_lit}));
                }}
                if self.all_aux_ended() {{
                    self.ensure_active()?;
                    let pending = std::mem::take(&mut self.pending_bam);
                    if !pending.is_empty() {{
                        self.feed_bam(&pending)?;
                    }}
                    self.feed_bam(chunk)
                }} else {{
                    if chunk.len() > self.limits.max_input_bytes.saturating_sub(self.pending_bam.len()) {{
                        return Err(RunnerError::limit("input_too_large", format!("buffered streaming input exceeded max_input_bytes ({{}})", self.limits.max_input_bytes)).with_port({src_lit}));
                    }}
                    self.pending_bam.extend_from_slice(chunk);
                    Ok(())
                }}
            }}
            other => Err(RunnerError::config(format!("unknown fused BAM stream port `{{other}}`"))),
        }}
    }}

    fn end(&mut self, vport: &str) -> Result<Option<Vec<(usize, Vec<u8>)>>, RunnerError> {{
        match vport {{"#
    );
    for &(ci, _) in &aux_consumers {
        let _ = writeln!(
            out,
            r#"            "__aux_{ci}" => {{
                if self.aux_ended_{ci} {{
                    return Err(RunnerError::config("port has already reached EOF"));
                }}
                self.aux_ended_{ci} = true;
                self.maybe_drain_and_finish()
            }}"#
        );
    }
    let _ = writeln!(
        out,
        r#"            "__bam" => {{
                if self.bam_ended {{
                    return Err(RunnerError::config("port has already reached EOF").with_port({src_lit}));
                }}
                self.bam_ended = true;
                self.maybe_drain_and_finish()
            }}
            other => Err(RunnerError::config(format!("unknown fused BAM stream port `{{other}}`"))),
        }}
    }}
}}"#
    );
}

fn emit_stream_vcf_pipeline(out: &mut String, k: &VcfPipelineKernel) {
    let kid = k.kernel_id;
    let head = &k.stages[0];
    let head_step_lit = rust_str(&head.step_id);
    let head_tool_lit = rust_str(&head.tool_id);
    let sink_idx = k.sink_step_idx;
    let sink_step_lit = rust_str(&k.sink_step_id);
    let port_attach = match &k.source_input {
        Some(ext_name) => format!(".with_port({})", rust_str(ext_name)),
        None => String::new(),
    };
    let map_head_vcfio_expr = if matches!(
        head.kind,
        VcfStageKind::VcfNormalize | VcfStageKind::VcfBedIntersect
    ) {
        format!(
            "{{ let mut m = map_vcfio_err(&format!(\"{{:?}}\", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()); m.message = format!(\"port `variants`: {{}}\", m.message); m.with_step({head_step_lit}).with_tool({head_tool_lit}).with_port(\"variants\") }}"
        )
    } else {
        format!(
            "map_vcfio_err(&format!(\"{{:?}}\", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()).with_step({head_step_lit}).with_tool({head_tool_lit}){port_attach}"
        )
    };

    let aux_stages: Vec<(usize, &VcfPipelineStage)> = k
        .stages
        .iter()
        .enumerate()
        .filter(|(_, st)| {
            matches!(
                st.kind,
                VcfStageKind::VcfNormalize | VcfStageKind::VcfBedIntersect
            )
        })
        .collect();

    let _ = writeln!(out, "\nstruct FusedVcfActive{kid} {{");
    let _ = writeln!(out, "    decoder: moonwater_vcfio::PushVcfDecoder,");
    for (si, st) in k.stages.iter().enumerate() {
        match st.kind {
            VcfStageKind::VcfNormalize => {
                let _ = writeln!(
                    out,
                    "    stage_{si}: moonwater_vcf_normalize::VcfNormalizeRecordStage,"
                );
            }
            VcfStageKind::VcfFilter => {
                let _ = writeln!(
                    out,
                    "    stage_{si}: moonwater_vcf_filter::VcfFilterRecordStage,"
                );
            }
            VcfStageKind::VcfBedIntersect => {
                let _ = writeln!(
                    out,
                    "    stage_{si}: moonwater_vcf_bed_intersect::VcfBedIntersectRecordStage,"
                );
            }
        }
        if si > 0 || matches!(st.kind, VcfStageKind::VcfFilter) {
            let _ = writeln!(out, "    stage_rec_{si}: u64,");
        }
    }
    let _ = writeln!(
        out,
        "    stats_sink: moonwater_vcf_stats::VcfStatsRecordSink,"
    );
    let _ = writeln!(out, "    sink_rec: u64,");
    let _ = writeln!(out, "}}\n");

    let _ = writeln!(out, "struct FusedStreamKernel{kid} {{");
    let _ = writeln!(out, "    limits: ExecLimits,");
    for &(si, _) in &aux_stages {
        let _ = writeln!(out, "    aux_buf_{si}: Vec<u8>,");
        let _ = writeln!(out, "    aux_ended_{si}: bool,");
    }
    let _ = writeln!(out, "    vcf_ended: bool,");
    let _ = writeln!(out, "    pending_vcf: Vec<u8>,");
    let _ = writeln!(out, "    active: Option<FusedVcfActive{kid}>,");
    let _ = writeln!(out, "}}\n");

    let mut dispatch_body =
        String::from("        let header_line_count = hdr.header_lines.len() as u64;\n");
    for (si, st) in k.stages.iter().enumerate() {
        let step_id_lit = rust_str(&st.step_id);
        let tool_id_lit = rust_str(&st.tool_id);
        if si == 0 {
            if matches!(st.kind, VcfStageKind::VcfFilter) {
                let _ = writeln!(
                    dispatch_body,
                    "        let s_rec_{si} = *stage_rec_{si};\n        *stage_rec_{si} += 1;\n        let s_line_{si} = line_no;"
                );
            } else {
                let _ = writeln!(
                    dispatch_body,
                    "        let s_rec_{si} = rec_idx;\n        let s_line_{si} = line_no;"
                );
            }
        } else {
            let _ = writeln!(
                dispatch_body,
                "        let s_rec_{si} = *stage_rec_{si};\n        *stage_rec_{si} += 1;\n        let s_line_{si} = header_line_count + 1 + s_rec_{si};"
            );
        }
        match st.kind {
            VcfStageKind::VcfNormalize => {
                let _ = writeln!(
                    dispatch_body,
                    r#"        if !stage_{si}.normalize_in_place(rec, s_line_{si}, s_rec_{si}).map_err(|err| match &err {{
            moonwater_vcf_normalize::Error::Overflow => RunnerError::limit("overflow", err.to_string()).with_port("variants"),
            moonwater_vcf_normalize::Error::ChromNamingMismatch {{ .. }} => RunnerError::input("chrom_naming_mismatch", err.to_string(), None, None),
            moonwater_vcf_normalize::Error::UnknownChrom {{ line, record, .. }} => RunnerError::input("unknown_chrom", err.to_string(), Some(*line), Some(*record)).with_port("variants"),
            moonwater_vcf_normalize::Error::CoordinateOutOfBounds {{ line, record, .. }} => RunnerError::input("coordinate_out_of_bounds", err.to_string(), Some(*line), Some(*record)).with_port("variants"),
            moonwater_vcf_normalize::Error::RefMismatch {{ line, record, .. }} => RunnerError::input("ref_mismatch", err.to_string(), Some(*line), Some(*record)).with_port("variants"),
            _ => RunnerError::input("vcf_normalize_error", err.to_string(), Some(s_line_{si}), Some(s_rec_{si})),
        }}.with_step({step_id_lit}).with_tool({tool_id_lit}))? {{
            return Ok(());
        }}"#
                );
            }
            VcfStageKind::VcfFilter => {
                let filter_port = if si == 0 { port_attach.as_str() } else { "" };
                let _ = writeln!(
                    dispatch_body,
                    r#"        if s_rec_{si} == 0 {{
            stage_{si}.validate_header(hdr).map_err(|err| match err {{
                moonwater_vcf_filter::Error::MissingSample {{ .. }} => RunnerError::input("missing_sample", err.to_string(), None, None),
                other => RunnerError::config(other.to_string()),
            }}.with_step({step_id_lit}).with_tool({tool_id_lit}){filter_port})?;
        }}
        if !stage_{si}.keep(rec, raw_line, s_line_{si}, s_rec_{si}).map_err(|err| match err {{
            moonwater_vcf_filter::Error::InvalidQual {{ line, record, .. }} => RunnerError::input(
                "invalid_qual",
                format!("invalid VCF QUAL value; expected `.` or a non-negative finite decimal number (line {{line}}) (record {{record}})"),
                Some(line),
                Some(record),
            ),
            moonwater_vcf_filter::Error::InvalidFormatValue {{ line, record, .. }} => RunnerError::input("invalid_format_value", err.to_string(), Some(line), Some(record)),
            other => RunnerError::input("vcf_filter_error", other.to_string(), Some(s_line_{si}), Some(s_rec_{si})),
        }}.with_step({step_id_lit}).with_tool({tool_id_lit}){filter_port})? {{
            return Ok(());
        }}"#
                );
            }
            VcfStageKind::VcfBedIntersect => {
                let _ = writeln!(
                    dispatch_body,
                    r#"        if !stage_{si}.keep(rec, raw_line).map_err(|err| match err {{
            moonwater_vcf_bed_intersect::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
            moonwater_vcf_bed_intersect::Error::ChromNamingMismatch {{ .. }} => RunnerError::input("chrom_naming_mismatch", err.to_string(), None, None),
            other => RunnerError::input("vcf_bed_intersect_error", other.to_string(), Some(s_line_{si}), Some(s_rec_{si})),
        }}.with_step({step_id_lit}).with_tool({tool_id_lit}))? {{
            return Ok(());
        }}"#
                );
            }
        }
    }
    let _ = writeln!(
        dispatch_body,
        r#"        let sink_r = *sink_rec;
        *sink_rec += 1;
        let sink_l = header_line_count + 1 + sink_r;
        stats_sink.observe_record(rec, raw_line).map_err(|err| match err {{
            moonwater_vcf_stats::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
            other => RunnerError::input("vcf_stats_error", other.to_string(), Some(sink_l), Some(sink_r)),
        }}.with_step({sink_step_lit}).with_tool("moonwater.vcf-stats"))"#
    );

    let mut bind_active = String::new();
    for (si, st) in k.stages.iter().enumerate() {
        match st.kind {
            VcfStageKind::VcfFilter => {
                let _ = writeln!(bind_active, "        let stage_{si} = &active.stage_{si};");
            }
            VcfStageKind::VcfNormalize | VcfStageKind::VcfBedIntersect => {
                let _ = writeln!(
                    bind_active,
                    "        let stage_{si} = &mut active.stage_{si};"
                );
            }
        }
        if si > 0 || matches!(st.kind, VcfStageKind::VcfFilter) {
            let _ = writeln!(
                bind_active,
                "        let stage_rec_{si} = &mut active.stage_rec_{si};"
            );
        }
    }
    bind_active.push_str("        let stats_sink = &mut active.stats_sink;\n");
    bind_active.push_str("        let sink_rec = &mut active.sink_rec;\n");

    let all_aux_expr = if aux_stages.is_empty() {
        "true".to_string()
    } else {
        aux_stages
            .iter()
            .map(|(si, _)| format!("self.aux_ended_{si}"))
            .collect::<Vec<_>>()
            .join(" && ")
    };

    let _ = writeln!(out, "impl FusedStreamKernel{kid} {{");
    let _ = writeln!(
        out,
        "    fn new(limits: &ExecLimits) -> Result<Self, RunnerError> {{"
    );
    let _ = writeln!(out, "        Ok(Self {{");
    let _ = writeln!(out, "            limits: limits.clone(),");
    for &(si, _) in &aux_stages {
        let _ = writeln!(out, "            aux_buf_{si}: Vec::new(),");
        let _ = writeln!(out, "            aux_ended_{si}: false,");
    }
    let _ = writeln!(out, "            vcf_ended: false,");
    let _ = writeln!(out, "            pending_vcf: Vec::new(),");
    let _ = writeln!(out, "            active: None,");
    let _ = writeln!(out, "        }})");
    let _ = writeln!(out, "    }}");

    let _ = writeln!(
        out,
        r#"
    fn all_aux_ended(&self) -> bool {{
        {all_aux_expr}
    }}

    fn ensure_active(&mut self) -> Result<(), RunnerError> {{
        if self.active.is_some() {{
            return Ok(());
        }}
        let limits = &self.limits;"#
    );

    for (si, st) in k.stages.iter().enumerate() {
        let sidx = st.step_idx;
        let step_id_lit = rust_str(&st.step_id);
        let tool_id_lit = rust_str(&st.tool_id);
        match st.kind {
            VcfStageKind::VcfNormalize => {
                let _ = writeln!(
                    out,
                    r#"        let cfg_{si} = moonwater_vcf_normalize::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let lim_{si} = moonwater_vcf_normalize::Limits::new(limits.max_line_bytes, limits.max_record_bytes, moonwater_vcf_normalize::Limits::DEFAULT_MAX_REFERENCE_BYTES, limits.max_records);
        let aux_bytes_{si} = std::mem::take(&mut self.aux_buf_{si});
        let stage_{si} = moonwater_vcf_normalize::VcfNormalizeRecordStage::new(Cursor::new(aux_bytes_{si}), cfg_{si}, &lim_{si}).map_err(|err| match err {{
            moonwater_vcf_normalize::Error::InvalidConfig(msg) => RunnerError::config(msg),
            moonwater_vcf_normalize::Error::Overflow => RunnerError::limit("overflow", err.to_string()).with_port("variants"),
            moonwater_vcf_normalize::Error::TooManyReferenceContigs {{ .. }} => RunnerError::limit("too_many_records", err.to_string()).with_port("reference"),
            moonwater_vcf_normalize::Error::ReferenceTooLarge {{ .. }} => RunnerError::limit("reference_too_large", err.to_string()).with_port("reference"),
            moonwater_vcf_normalize::Error::EmptyReference => RunnerError::input("empty_reference", err.to_string(), None, None).with_port("reference"),
            moonwater_vcf_normalize::Error::InvalidRefChrom {{ record }} => RunnerError::input("invalid_chrom", err.to_string(), None, Some(record)).with_port("reference"),
            moonwater_vcf_normalize::Error::DuplicateChrom {{ record, .. }} => RunnerError::input("duplicate_chrom", err.to_string(), None, Some(record)).with_port("reference"),
            moonwater_vcf_normalize::Error::SeqIo(seq_err) => {{
                let mut m = map_seqio_err(&format!("{{:?}}", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index());
                m.message = format!("port `reference`: {{}}", m.message);
                m.with_port("reference")
            }}
            other => RunnerError::input("vcf_normalize_error", other.to_string(), None, None),
        }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            VcfStageKind::VcfFilter => {
                let _ = writeln!(
                    out,
                    r#"        let cfg_{si} = moonwater_vcf_filter::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let stage_{si} = moonwater_vcf_filter::VcfFilterRecordStage::new(cfg_{si})
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
            VcfStageKind::VcfBedIntersect => {
                let _ = writeln!(
                    out,
                    r#"        let cfg_{si} = moonwater_vcf_bed_intersect::parse_config(STEP_CONFIGS[{sidx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({step_id_lit}).with_tool({tool_id_lit}))?;
        let lim_{si} = moonwater_vcf_bed_intersect::Limits::new(limits.max_line_bytes, limits.max_records);
        let aux_bytes_{si} = std::mem::take(&mut self.aux_buf_{si});
        let stage_{si} = moonwater_vcf_bed_intersect::VcfBedIntersectRecordStage::new(Cursor::new(aux_bytes_{si}), cfg_{si}, &lim_{si}).map_err(|err| match err {{
            moonwater_vcf_bed_intersect::Error::InvalidConfig(msg) => RunnerError::config(msg),
            moonwater_vcf_bed_intersect::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
            moonwater_vcf_bed_intersect::Error::Io(io_err) => RunnerError::io(io_err.to_string()),
            moonwater_vcf_bed_intersect::Error::BedIo(bed_err) => {{
                let mut m = map_bedio_err(&format!("{{:?}}", bed_err.kind()), bed_err.to_string(), bed_err.line(), bed_err.record_index());
                m.message = format!("port `regions`: {{}}", m.message);
                m.with_port("regions")
            }}
            other => RunnerError::input("vcf_bed_intersect_error", other.to_string(), None, None),
        }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
                );
            }
        }
    }

    let _ = writeln!(
        out,
        r#"        let sink_cfg = moonwater_vcf_stats::parse_config(STEP_CONFIGS[{sink_idx}].as_bytes())
            .map_err(|e| RunnerError::config(e.to_string()).with_step({sink_step_lit}).with_tool("moonwater.vcf-stats"))?;
        let stats_sink = moonwater_vcf_stats::VcfStatsRecordSink::new(&sink_cfg);
        let vcf_limits = moonwater_vcfio::Limits::new(limits.max_line_bytes, limits.max_records);
        let decoder = moonwater_vcfio::PushVcfDecoder::with_limits(vcf_limits);
        self.active = Some(FusedVcfActive{kid} {{
            decoder,"#
    );
    for (si, st) in k.stages.iter().enumerate() {
        let _ = writeln!(out, "            stage_{si},");
        if si > 0 || matches!(st.kind, VcfStageKind::VcfFilter) {
            let _ = writeln!(out, "            stage_rec_{si}: 0,");
        }
    }
    let _ = writeln!(
        out,
        r#"            stats_sink,
            sink_rec: 0,
        }});
        Ok(())
    }}

    fn feed_vcf(&mut self, bytes: &[u8]) -> Result<(), RunnerError> {{
        let active = self.active.as_mut().expect("active fused VCF kernel initialized");
{bind_active}        let mut on_rec = |hdr: &moonwater_vcfio::VcfHeader, rec: &mut moonwater_vcfio::VcfRecord, raw_line: &[u8], line_no: u64, rec_idx: u64| -> Result<(), RunnerError> {{
{dispatch_body}        }};
        active.decoder.push(bytes, &mut on_rec).map_err(|err| match err {{
            moonwater_vcfio::PushVcfError::Decode(vcf_err) => {map_head_vcfio_expr},
            moonwater_vcfio::PushVcfError::Callback(e) => e,
        }})
    }}

    fn maybe_drain_and_finish(&mut self) -> Result<Option<Vec<(usize, Vec<u8>)>>, RunnerError> {{
        if !self.all_aux_ended() {{
            return Ok(None);
        }}
        self.ensure_active()?;
        let pending = std::mem::take(&mut self.pending_vcf);
        if !pending.is_empty() {{
            self.feed_vcf(&pending)?;
        }}
        if !self.vcf_ended {{
            return Ok(None);
        }}
        let mut active = self.active.take().expect("active fused VCF kernel present at finish");
        let header = {{
{bind_active}            let mut on_rec = |hdr: &moonwater_vcfio::VcfHeader, rec: &mut moonwater_vcfio::VcfRecord, raw_line: &[u8], line_no: u64, rec_idx: u64| -> Result<(), RunnerError> {{
{dispatch_body}            }};
            active.decoder.finish(&mut on_rec).map_err(|err| match err {{
                moonwater_vcfio::PushVcfError::Decode(vcf_err) => {map_head_vcfio_expr},
                moonwater_vcfio::PushVcfError::Callback(e) => e,
            }})?
        }};"#
    );

    for (si, st) in k.stages.iter().enumerate() {
        if matches!(st.kind, VcfStageKind::VcfFilter) {
            let step_id_lit = rust_str(&st.step_id);
            let tool_id_lit = rust_str(&st.tool_id);
            let filter_port = if si == 0 { port_attach.as_str() } else { "" };
            let _ = writeln!(
                out,
                r#"        if active.stage_rec_{si} == 0 {{
            active.stage_{si}.validate_header(&header).map_err(|err| match err {{
                moonwater_vcf_filter::Error::MissingSample {{ .. }} => RunnerError::input("missing_sample", err.to_string(), None, None),
                other => RunnerError::config(other.to_string()),
            }}.with_step({step_id_lit}).with_tool({tool_id_lit}){filter_port})?;
        }}"#
            );
        }
    }

    for (si, st) in k.stages.iter().enumerate() {
        if matches!(st.kind, VcfStageKind::VcfBedIntersect) {
            let step_id_lit = rust_str(&st.step_id);
            let tool_id_lit = rust_str(&st.tool_id);
            let _ = writeln!(
                out,
                r#"        active.stage_{si}.finish().map_err(|err| match err {{
            moonwater_vcf_bed_intersect::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
            moonwater_vcf_bed_intersect::Error::ChromNamingMismatch {{ .. }} => RunnerError::input("chrom_naming_mismatch", err.to_string(), None, None),
            other => RunnerError::input("vcf_bed_intersect_error", other.to_string(), None, None),
        }}.with_step({step_id_lit}).with_tool({tool_id_lit}))?;"#
            );
        }
    }

    let _ = writeln!(
        out,
        r#"        let mut out_bytes = active.stats_sink.finish(header.sample_count as u64).to_canonical_json();
        out_bytes.push(b'\n');
        Ok(Some(vec![({sink_idx}, out_bytes)]))
    }}

    fn push(&mut self, vport: &str, chunk: &[u8]) -> Result<(), RunnerError> {{
        match vport {{"#
    );
    for &(si, _) in &aux_stages {
        let _ = writeln!(
            out,
            r#"            "__aux_{si}" => {{
                if self.aux_ended_{si} {{
                    return Err(RunnerError::config("port has already reached EOF"));
                }}
                if chunk.len() > self.limits.max_input_bytes.saturating_sub(self.aux_buf_{si}.len()) {{
                    return Err(RunnerError::limit("input_too_large", format!("buffered streaming input exceeded max_input_bytes ({{}})", self.limits.max_input_bytes)));
                }}
                self.aux_buf_{si}.extend_from_slice(chunk);
                Ok(())
            }}"#
        );
    }
    let _ = writeln!(
        out,
        r#"            "__vcf" => {{
                if self.vcf_ended {{
                    return Err(RunnerError::config("port has already reached EOF"){port_attach});
                }}
                if self.all_aux_ended() {{
                    self.ensure_active()?;
                    let pending = std::mem::take(&mut self.pending_vcf);
                    if !pending.is_empty() {{
                        self.feed_vcf(&pending)?;
                    }}
                    self.feed_vcf(chunk)
                }} else {{
                    if chunk.len() > self.limits.max_input_bytes.saturating_sub(self.pending_vcf.len()) {{
                        return Err(RunnerError::limit("input_too_large", format!("buffered streaming input exceeded max_input_bytes ({{}})", self.limits.max_input_bytes)){port_attach});
                    }}
                    self.pending_vcf.extend_from_slice(chunk);
                    Ok(())
                }}
            }}
            other => Err(RunnerError::config(format!("unknown fused VCF stream port `{{other}}`"))),
        }}
    }}

    fn end(&mut self, vport: &str) -> Result<Option<Vec<(usize, Vec<u8>)>>, RunnerError> {{
        match vport {{"#
    );
    for &(si, _) in &aux_stages {
        let _ = writeln!(
            out,
            r#"            "__aux_{si}" => {{
                if self.aux_ended_{si} {{
                    return Err(RunnerError::config("port has already reached EOF"));
                }}
                self.aux_ended_{si} = true;
                self.maybe_drain_and_finish()
            }}"#
        );
    }
    let _ = writeln!(
        out,
        r#"            "__vcf" => {{
                if self.vcf_ended {{
                    return Err(RunnerError::config("port has already reached EOF"){port_attach});
                }}
                self.vcf_ended = true;
                self.maybe_drain_and_finish()
            }}
            other => Err(RunnerError::config(format!("unknown fused VCF stream port `{{other}}`"))),
        }}
    }}
}}"#
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{check_recipe, plan_recipe_waves};

    #[test]
    fn plans_somatic_panel_tumor_normal_bam_fanout_with_hoisted_predicate() {
        let validated = check_recipe(include_str!(
            "../../../recipes/somatic-panel-tumor-normal-qc.json"
        ))
        .unwrap();
        let waves = plan_recipe_waves(&validated);
        let plan = plan_recipe_fusion(&validated, &waves);

        assert_eq!(plan.kernels.len(), 1);
        match &plan.kernels[0] {
            FusedKernel::BamFanout(k) => {
                assert_eq!(k.source_input, "tumor_alignments");
                assert_eq!(k.consumers.len(), 2);
                assert_eq!(k.eliminated_bgzf_decodes, 1);
                assert_eq!(
                    k.hoisted_predicate,
                    HoistedBamPredicate {
                        mapped_only: true,
                        primary_only: true,
                        min_mapq: 20,
                    }
                );
                assert!(k.field_mask.reads_cigar);
                assert!(k.field_mask.reads_seq);
                assert!(k.field_mask.reads_qual);
                assert!(!k.field_mask.reads_general_aux);
                // `panel_depth` is terminal; `tumor_alleles` feeds `identity_check` via StageCut.
                assert!(k
                    .consumers
                    .iter()
                    .any(|c| c.step_id == "panel_depth" && c.is_terminal_sink));
                assert!(k
                    .consumers
                    .iter()
                    .any(|c| c.step_id == "tumor_alleles" && !c.is_terminal_sink));
            }
            other => panic!("expected BamFanout kernel, got {other:?}"),
        }
        assert!(plan.unfused_steps.contains(&"normal_alleles".to_string()));
        assert!(plan.unfused_steps.contains(&"identity_check".to_string()));
    }

    #[test]
    fn plans_nanopore_multimodal_three_way_bam_fanout_without_unsafe_predicate_hoist() {
        let validated = check_recipe(include_str!(
            "../../../recipes/nanopore-multimodal-bam-prep.json"
        ))
        .unwrap();
        let waves = plan_recipe_waves(&validated);
        let plan = plan_recipe_fusion(&validated, &waves);

        assert_eq!(plan.kernels.len(), 1);
        match &plan.kernels[0] {
            FusedKernel::BamFanout(k) => {
                assert_eq!(k.source_input, "alignments");
                assert_eq!(k.consumers.len(), 3);
                assert_eq!(k.eliminated_bgzf_decodes, 2);
                // Because `bam-stats` observes unmapped/low-MAPQ reads, hoisted predicate MUST stay disabled.
                assert_eq!(
                    k.hoisted_predicate,
                    HoistedBamPredicate {
                        mapped_only: false,
                        primary_only: false,
                        min_mapq: 0,
                    }
                );
                assert!(!k.hoisted_predicate.is_active());
            }
            other => panic!("expected BamFanout kernel, got {other:?}"),
        }
    }

    #[test]
    fn plans_fastq_qc_bundle_single_pass_seq_filter_fanout() {
        let validated =
            check_recipe(include_str!("../../../recipes/fastq-qc-bundle.json")).unwrap();
        let waves = plan_recipe_waves(&validated);
        let plan = plan_recipe_fusion(&validated, &waves);

        assert_eq!(plan.kernels.len(), 1);
        assert!(plan.unfused_steps.is_empty());
        match &plan.kernels[0] {
            FusedKernel::SeqFilterFanout(k) => {
                assert_eq!(k.format, SeqFormat::Fastq);
                assert_eq!(k.consumers.len(), 3);
                assert_eq!(k.eliminated_parses, 3);
                assert_eq!(k.eliminated_serializations, 1);
                assert!(!k.field_mask.reads_header);
                assert!(k.field_mask.reads_seq);
                assert!(k.field_mask.reads_qual);
            }
            other => panic!("expected SeqFilterFanout kernel, got {other:?}"),
        }
    }

    #[test]
    fn plans_filter_and_stats_fasta_fusion_without_qual_field() {
        let validated =
            check_recipe(include_str!("../../../recipes/filter-and-stats.json")).unwrap();
        let waves = plan_recipe_waves(&validated);
        let plan = plan_recipe_fusion(&validated, &waves);

        assert_eq!(plan.kernels.len(), 1);
        match &plan.kernels[0] {
            FusedKernel::SeqFilterFanout(k) => {
                assert_eq!(k.format, SeqFormat::Fasta);
                assert_eq!(k.consumers.len(), 1);
                assert!(!k.field_mask.reads_header);
                assert!(k.field_mask.reads_seq);
                assert!(!k.field_mask.reads_qual);
            }
            other => panic!("expected SeqFilterFanout kernel, got {other:?}"),
        }
    }

    #[test]
    fn falls_back_cleanly_on_non_fusible_recipe() {
        let validated =
            check_recipe(include_str!("../../../recipes/bed-merge-and-stats.json")).unwrap();
        let waves = plan_recipe_waves(&validated);
        let plan = plan_recipe_fusion(&validated, &waves);

        assert!(!plan.has_fused_kernels());
        assert_eq!(plan.unfused_steps.len(), 2);
    }

    #[test]
    fn plans_clinical_panel_bam_vcf_qc_four_stage_vcf_pipeline() {
        let validated = check_recipe(include_str!(
            "../../../recipes/clinical-panel-bam-vcf-qc.json"
        ))
        .unwrap();
        let waves = plan_recipe_waves(&validated);
        let plan = plan_recipe_fusion(&validated, &waves);

        assert_eq!(plan.kernels.len(), 1);
        match &plan.kernels[0] {
            FusedKernel::VcfPipeline(k) => {
                assert_eq!(k.source_input.as_deref(), Some("variants"));
                assert_eq!(k.stages.len(), 3);
                assert_eq!(k.stages[0].kind, VcfStageKind::VcfNormalize);
                assert_eq!(k.stages[1].kind, VcfStageKind::VcfFilter);
                assert_eq!(k.stages[2].kind, VcfStageKind::VcfBedIntersect);
                assert_eq!(k.sink_step_id, "variant_qc");
                assert_eq!(k.eliminated_parses, 3);
                assert_eq!(k.eliminated_serializations, 3);
                assert!(k.field_mask.mutates_alleles_in_place);
                assert!(!k.field_mask.reads_format_samples);
            }
            other => panic!("expected VcfPipeline kernel, got {other:?}"),
        }
        assert!(plan.unfused_steps.contains(&"merge_panel".to_string()));
        assert!(plan.unfused_steps.contains(&"panel_depth".to_string()));
    }

    #[test]
    fn plans_clinical_panel_vcf_qc_and_gff_exon_panel_vcf_pipelines() {
        let clinical =
            check_recipe(include_str!("../../../recipes/clinical-panel-vcf-qc.json")).unwrap();
        let clinical_waves = plan_recipe_waves(&clinical);
        let clinical_plan = plan_recipe_fusion(&clinical, &clinical_waves);
        assert_eq!(clinical_plan.kernels.len(), 1);
        match &clinical_plan.kernels[0] {
            FusedKernel::VcfPipeline(k) => {
                assert_eq!(k.stages.len(), 2);
                assert_eq!(k.stages[0].kind, VcfStageKind::VcfFilter);
                assert_eq!(k.stages[1].kind, VcfStageKind::VcfBedIntersect);
                assert_eq!(k.sink_step_id, "stats");
                assert_eq!(k.eliminated_parses, 2);
                assert_eq!(k.eliminated_serializations, 2);
                assert!(!k.field_mask.mutates_alleles_in_place);
            }
            other => panic!("expected VcfPipeline kernel, got {other:?}"),
        }

        let gff_exon = check_recipe(include_str!(
            "../../../recipes/gff-exon-panel-vcf-stats.json"
        ))
        .unwrap();
        let gff_waves = plan_recipe_waves(&gff_exon);
        let gff_plan = plan_recipe_fusion(&gff_exon, &gff_waves);
        assert_eq!(gff_plan.kernels.len(), 1);
        match &gff_plan.kernels[0] {
            FusedKernel::VcfPipeline(k) => {
                assert_eq!(k.stages.len(), 1);
                assert_eq!(k.stages[0].kind, VcfStageKind::VcfBedIntersect);
                assert_eq!(k.sink_step_id, "stats");
                assert_eq!(k.eliminated_parses, 1);
                assert_eq!(k.eliminated_serializations, 1);
                assert!(!k.field_mask.mutates_alleles_in_place);
            }
            other => panic!("expected VcfPipeline kernel, got {other:?}"),
        }
    }

    #[test]
    fn plans_vcf_filter_and_stats_two_stage_single_input_pipeline() {
        let validated =
            check_recipe(include_str!("../../../recipes/vcf-filter-and-stats.json")).unwrap();
        let waves = plan_recipe_waves(&validated);
        let plan = plan_recipe_fusion(&validated, &waves);

        assert_eq!(plan.kernels.len(), 1);
        assert!(plan.unfused_steps.is_empty());
        match &plan.kernels[0] {
            FusedKernel::VcfPipeline(k) => {
                assert_eq!(k.source_input, None);
                assert_eq!(k.stages.len(), 1);
                assert_eq!(k.stages[0].kind, VcfStageKind::VcfFilter);
                assert_eq!(k.eliminated_parses, 1);
                assert_eq!(k.eliminated_serializations, 1);
            }
            other => panic!("expected VcfPipeline kernel, got {other:?}"),
        }
    }
}
