//! Unified, schema-driven, agent-friendly CLI library for Project Moonwater.
//!
//! Zero external dependencies, `#![forbid(unsafe_code)]`, offline, and portable
//! across native targets and WebAssembly.

#![forbid(unsafe_code)]
// `CliError` is a flat diagnostic struct with optional context fields (ADR-0010)
// returned only at cold CLI orchestration boundaries, never in per-record loops.
#![allow(clippy::result_large_err)]

pub mod compile_recipe;
pub mod doctor;
pub mod fusion;
pub mod gzip_stream;
pub mod json;
pub mod mcp;
pub mod pipe;
pub mod receipt;
pub mod registry;
pub mod sha256;
pub mod vendor;

pub use registry::{
    check_recipe, copy_tool_source, find_tool, list_tools_human, list_tools_json,
    plan_recipe_waves, run_bed_nuc_indexed, run_recipe, run_recipe_buffered, run_recipe_multi,
    run_recipe_multi_with_pipe, run_recipe_named_outputs, run_recipe_with_pipe, run_tool,
    run_tool_multi, run_tool_variadic, run_vcf_normalize_indexed, tool_input_port_specs,
    tool_input_ports, validate_tool_config, validated_recipe_json, CliError, DataFlowComputeWeight,
    DataFlowPortRole, DataFlowVolumeProfile, ExecLimits, RecipeEdgeFlowKind, RecipeInputBinding,
    RecipeInputStreams, RecipeOutputBinding, RecipeWavePlan, ToolEntry, ToolInputPortSpec,
    ValidatedEdge, ValidatedRecipe, EXIT_CONFIG, EXIT_INPUT, EXIT_IO, EXIT_LIMIT, EXIT_OK, TOOLS,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_and_describe_embed_valid_json_manifests() {
        let listed = list_tools_json().unwrap();
        let parsed = json::parse_json(&listed).unwrap();
        let arr = parsed.as_array().unwrap();
        assert_eq!(arr.len(), TOOLS.len());

        let stats = find_tool("moonwater.seq-stats@1.0.0").unwrap();
        let manifest = json::parse_json(stats.manifest_json).unwrap();
        assert_eq!(
            manifest
                .as_object()
                .unwrap()
                .get("schemaVersion")
                .and_then(json::JsonValue::as_str),
            Some("1")
        );
        assert!(find_tool("moonwater.seq-stats@9.9.9").is_err());
    }

    #[test]
    fn run_tool_and_in_process_recipe_match_exact_contract() {
        let recipe_json = include_str!("../../../recipes/filter-and-stats.json");
        let validated = check_recipe(recipe_json).unwrap();
        assert_eq!(validated.ordered_steps.len(), 2);

        let input = include_bytes!("../../seq-filter/fixtures/contigs.fa");
        let mut out = Vec::new();
        run_recipe(&validated, &input[..], &mut out, &ExecLimits::default()).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap().trim(),
            r#"{"baseCounts":{"a":4,"c":5,"g":5,"n":0,"other":0,"t":4,"u":0},"calledBases":18,"emptyRecordCount":0,"gcBases":10,"l50":1,"maxLength":10,"minLength":8,"n50":10,"recordCount":2,"totalBases":18}"#
        );

        let three_step =
            check_recipe(include_str!("../../../recipes/filter-revcomp-stats.json")).unwrap();
        assert_eq!(three_step.ordered_steps.len(), 3);
        let mut out3 = Vec::new();
        run_recipe(&three_step, &input[..], &mut out3, &ExecLimits::default()).unwrap();
        assert_eq!(
            String::from_utf8(out3).unwrap().trim(),
            r#"{"baseCounts":{"a":4,"c":5,"g":5,"n":0,"other":0,"t":4,"u":0},"calledBases":18,"emptyRecordCount":0,"gcBases":10,"l50":1,"maxLength":10,"minLength":8,"n50":10,"recordCount":2,"totalBases":18}"#
        );

        let detect = find_tool("moonwater.seq-detect@1.0.0").unwrap();
        let mut det_out = Vec::new();
        run_tool(
            detect,
            b"{}",
            &input[..],
            &mut det_out,
            &ExecLimits::default(),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(det_out).unwrap().trim(),
            r#"{"bytesInspected":1,"compression":null,"format":"fasta","leadingEmptyLines":0}"#
        );

        let qual = find_tool("moonwater.seq-qual@1.0.0").unwrap();
        let mut qual_out = Vec::new();
        run_tool(
            qual,
            br#"{"encoding":"phred33"}"#,
            &b"@r1\nACGT\n+\n!5?I\n"[..],
            &mut qual_out,
            &ExecLimits::default(),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(qual_out).unwrap().trim(),
            r#"{"emptyRecordCount":0,"encoding":"phred33","maxQ":40,"medianQ":20,"minQ":0,"q20Bases":3,"q30Bases":2,"qHistogram":[{"count":1,"q":0},{"count":1,"q":20},{"count":1,"q":30},{"count":1,"q":40}],"recordCount":1,"sumQ":90,"totalBases":4}"#
        );

        let kmer_recipe =
            check_recipe(include_str!("../../../recipes/filter-and-kmer.json")).unwrap();
        assert_eq!(kmer_recipe.ordered_steps.len(), 2);
        let mut kmer_out = Vec::new();
        run_recipe(
            &kmer_recipe,
            &input[..],
            &mut kmer_out,
            &ExecLimits::default(),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(kmer_out).unwrap().trim(),
            r#"{"alphabet":"dna","canonical":true,"distinctKmers":6,"emittedKmers":4,"k":4,"kmers":[{"count":2,"kmer":"ACGT"},{"count":2,"kmer":"CGTA"},{"count":2,"kmer":"CTAG"},{"count":4,"kmer":"GCTA"}],"minCount":2,"recordCount":2,"skippedBases":0,"totalKmers":12}"#
        );

        let bed_input = include_bytes!("../../bed-merge/fixtures/unsorted.bed");
        let bed_recipe =
            check_recipe(include_str!("../../../recipes/bed-merge-and-stats.json")).unwrap();
        assert_eq!(bed_recipe.ordered_steps.len(), 2);
        let mut bed_out = Vec::new();
        run_recipe(
            &bed_recipe,
            &bed_input[..],
            &mut bed_out,
            &ExecLimits::default(),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(bed_out).unwrap().trim(),
            r#"{"chromCount":3,"chromosomes":[{"chrom":"chr1","intervalCount":2,"mergedBases":25,"mergedIntervalCount":2,"totalBases":25},{"chrom":"chr10","intervalCount":1,"mergedBases":10,"mergedIntervalCount":1,"totalBases":10},{"chrom":"chr2","intervalCount":2,"mergedBases":45,"mergedIntervalCount":2,"totalBases":45}],"intervalCount":5,"maxLength":30,"medianLength":15,"mergedBases":80,"mergedIntervalCount":5,"minLength":10,"totalBases":80}"#
        );
    }

    #[test]
    fn check_recipe_rejects_incompatible_ports_and_cycles() {
        // Reversing the edge tries to wire seq-stats's JSON summary into seq-filter's FASTA/FASTQ port.
        let bad_ports = r#"{
            "ref": {"id": "bad.recipe", "version": "1.0.0"},
            "steps": [
                {"id": "stats", "tool": {"id": "moonwater.seq-stats", "version": "1.0.0"}, "config": {"format": "fasta"}},
                {"id": "filter", "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"}, "config": {"format": "fasta", "lineWidth": 0, "maxLength": 100, "maxNBases": 0, "minLength": 0}}
            ],
            "edges": [{"fromStep": "stats", "fromPort": "stats", "toStep": "filter", "toPort": "sequences"}]
        }"#;
        let err = check_recipe(bad_ports).unwrap_err();
        assert_eq!(err.exit_code, EXIT_CONFIG);
        assert!(err.message.contains("incompatible edge"));

        let cycle = r#"{
            "ref": {"id": "bad.cycle", "version": "1.0.0"},
            "steps": [
                {"id": "a", "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"}, "config": {"format": "fasta", "lineWidth": 0, "maxLength": 100, "maxNBases": 0, "minLength": 0}},
                {"id": "b", "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"}, "config": {"format": "fasta", "lineWidth": 0, "maxLength": 100, "maxNBases": 0, "minLength": 0}}
            ],
            "edges": [
                {"fromStep": "a", "fromPort": "filtered", "toStep": "b", "toPort": "sequences"},
                {"fromStep": "b", "fromPort": "filtered", "toStep": "a", "toPort": "sequences"}
            ]
        }"#;
        let err = check_recipe(cycle).unwrap_err();
        assert_eq!(err.exit_code, EXIT_CONFIG);
    }
}
