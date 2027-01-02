//! Integration tests for `moonwater compile-recipe` (Constitution Article 13 Phase D).
//!
//! Pure validation checks stay un-gated so they execute on both native and
//! `wasm32-wasip1` targets (note: `scripts/wasi-runner.mjs` runs without
//! preopened directories, so filesystem-writing `--emit-only` and `cargo build`
//! tests are gated to native; in-memory codegen tests for all 16 curated recipes
//! and all 42 tools live un-gated inside `compile_recipe::tests`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use moonwater_cli::compile_recipe::{
    cmd_compile_recipe, compile_recipe_str, CompileOptions, CompileProfile, CompileTarget,
};

#[test]
fn cli_and_options_reject_conflicting_or_invalid_flags() {
    let err = cmd_compile_recipe(&[
        "recipe.json".to_string(),
        "--out".to_string(),
        "out".to_string(),
        "--verify-input".to_string(),
        "a.fa".to_string(),
        "--verify-input-port".to_string(),
        "x=b.fa".to_string(),
    ])
    .unwrap_err();
    assert_eq!(err.exit_code, 3);
    assert!(err.message.contains("cannot combine"));

    let dup = cmd_compile_recipe(&[
        "recipe.json".to_string(),
        "--out".to_string(),
        "out".to_string(),
        "--verify-input-port".to_string(),
        "variants=a.vcf".to_string(),
        "--verify-input-port".to_string(),
        "variants=b.vcf".to_string(),
    ])
    .unwrap_err();
    assert_eq!(dup.exit_code, 3);
    assert!(dup.message.contains("duplicate"));

    let missing_out = cmd_compile_recipe(&["recipe.json".to_string()]).unwrap_err();
    assert_eq!(missing_out.exit_code, 3);

    let recipe = include_str!("../../../recipes/filter-and-stats.json");
    let non_native_verify = compile_recipe_str(
        recipe,
        &CompileOptions {
            out_dir: PathBuf::from("unused-out"),
            target: CompileTarget::Wasm32UnknownUnknown,
            profile: CompileProfile::Release,
            emit_only: false,
            offline: true,
            force: false,
            fuse: false,
            target_dir: None,
            verify_input: Some(PathBuf::from("in.fa")),
            verify_input_ports: BTreeMap::new(),
        },
    )
    .unwrap_err();
    assert_eq!(non_native_verify.exit_code, 3);
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::path::Path;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    use moonwater_cli::json::{parse_json, JsonValue};
    use moonwater_cli::receipt::parse_receipt;
    use moonwater_cli::registry::{check_recipe, tool_input_ports, TOOLS};
    use moonwater_cli::sha256::sha256_hex;

    const ALL_CURATED_RECIPES: &[(&str, &str)] = &[
        (
            "bed-merge-and-stats.json",
            include_str!("../../../recipes/bed-merge-and-stats.json"),
        ),
        (
            "clinical-panel-bam-vcf-qc.json",
            include_str!("../../../recipes/clinical-panel-bam-vcf-qc.json"),
        ),
        (
            "clinical-panel-vcf-qc.json",
            include_str!("../../../recipes/clinical-panel-vcf-qc.json"),
        ),
        (
            "fastq-qc-bundle.json",
            include_str!("../../../recipes/fastq-qc-bundle.json"),
        ),
        (
            "filter-and-kmer.json",
            include_str!("../../../recipes/filter-and-kmer.json"),
        ),
        (
            "filter-and-stats.json",
            include_str!("../../../recipes/filter-and-stats.json"),
        ),
        (
            "filter-revcomp-stats.json",
            include_str!("../../../recipes/filter-revcomp-stats.json"),
        ),
        (
            "gff-exon-panel-vcf-stats.json",
            include_str!("../../../recipes/gff-exon-panel-vcf-stats.json"),
        ),
        (
            "harmonized-window-gc-profile.json",
            include_str!("../../../recipes/harmonized-window-gc-profile.json"),
        ),
        (
            "nanopore-intraoperative-methylation-step.json",
            include_str!("../../../recipes/nanopore-intraoperative-methylation-step.json"),
        ),
        (
            "nanopore-methylation-probe-prep.json",
            include_str!("../../../recipes/nanopore-methylation-probe-prep.json"),
        ),
        (
            "nanopore-methylation-to-mlp-infer.json",
            include_str!("../../../recipes/nanopore-methylation-to-mlp-infer.json"),
        ),
        (
            "nanopore-multimodal-bam-prep.json",
            include_str!("../../../recipes/nanopore-multimodal-bam-prep.json"),
        ),
        (
            "rna-chimeric-fusion-candidates.json",
            include_str!("../../../recipes/rna-chimeric-fusion-candidates.json"),
        ),
        (
            "somatic-panel-tumor-normal-qc.json",
            include_str!("../../../recipes/somatic-panel-tumor-normal-qc.json"),
        ),
        (
            "vcf-filter-and-stats.json",
            include_str!("../../../recipes/vcf-filter-and-stats.json"),
        ),
    ];

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "moonwater-compile-{label}-{}-{stamp}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn moonwater_bin() -> Command {
        Command::new(env!("CARGO_BIN_EXE_moonwater"))
    }

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf()
    }

    fn read_leb_u32(bytes: &[u8], pos: &mut usize) -> u32 {
        let mut result = 0u32;
        let mut shift = 0u32;
        loop {
            let b = bytes[*pos];
            *pos += 1;
            result |= u32::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                return result;
            }
            shift += 7;
            assert!(shift <= 35, "invalid LEB128 u32");
        }
    }

    fn parse_wasm_imports_and_exports(wasm: &[u8]) -> (u32, Vec<String>) {
        assert!(wasm.len() >= 8, "WASM binary too short");
        assert_eq!(&wasm[0..8], b"\0asm\x01\0\0\0", "invalid WASM header magic");

        let mut pos = 8usize;
        let mut import_count = 0u32;
        let mut exports = Vec::new();
        while pos < wasm.len() {
            let section_id = wasm[pos];
            pos += 1;
            let section_len = read_leb_u32(wasm, &mut pos) as usize;
            let end = pos + section_len;
            assert!(end <= wasm.len(), "truncated WASM section {section_id}");
            if section_id == 0x02 {
                let mut sp = pos;
                import_count = read_leb_u32(wasm, &mut sp);
            } else if section_id == 0x07 {
                let mut sp = pos;
                let count = read_leb_u32(wasm, &mut sp);
                for _ in 0..count {
                    let name_len = read_leb_u32(wasm, &mut sp) as usize;
                    let name = std::str::from_utf8(&wasm[sp..sp + name_len])
                        .unwrap()
                        .to_string();
                    sp += name_len;
                    let _kind = wasm[sp];
                    sp += 1;
                    let _idx = read_leb_u32(wasm, &mut sp);
                    exports.push(name);
                }
            }
            pos = end;
        }
        (import_count, exports)
    }

    #[test]
    fn emit_only_covers_all_16_curated_recipes_and_manifest_schema() {
        let tmp = TempDir::new("emit16");
        for &(name, recipe_text) in ALL_CURATED_RECIPES {
            for target in [CompileTarget::Native, CompileTarget::Wasm32UnknownUnknown] {
                for fuse in [false, true] {
                    let fuse_label = if fuse { "fused" } else { "unfused" };
                    let out_dir = tmp
                        .path()
                        .join(format!("{name}-{}-{fuse_label}", target.as_str()));
                    let report = compile_recipe_str(
                        recipe_text,
                        &CompileOptions {
                            out_dir: out_dir.clone(),
                            target,
                            profile: CompileProfile::Dev,
                            emit_only: true,
                            offline: true,
                            force: false,
                            fuse,
                            target_dir: None,
                            verify_input: None,
                            verify_input_ports: BTreeMap::new(),
                        },
                    )
                    .unwrap_or_else(|e| {
                        panic!(
                            "emit-only failed for {name} ({target:?}, fuse={fuse}): {}",
                            e.message
                        )
                    });

                    assert_eq!(report.scientific_validation, "not-provided");
                    assert!(report.emit_only);
                    assert!(report.artifact_path.is_none());
                    assert!(report.artifact_sha256.is_none());
                    assert_eq!(report.cache_key_sha256.len(), 64);
                    assert!(report.manifest_path.is_file());

                    let manifest_disk = std::fs::read_to_string(&report.manifest_path).unwrap();
                    assert_eq!(manifest_disk.trim_end(), report.manifest_json);
                    let parsed = parse_json(&report.manifest_json).unwrap();
                    let root = parsed.as_object().unwrap();
                    assert_eq!(
                        root.get("schemaVersion").and_then(JsonValue::as_str),
                        Some("1")
                    );
                    assert_eq!(
                        root.get("scientificValidation").and_then(JsonValue::as_str),
                        Some("not-provided")
                    );
                    assert!(root
                        .get("wavePlan")
                        .and_then(JsonValue::as_object)
                        .is_some());
                    assert_eq!(
                        root.get("cacheKeySha256").and_then(JsonValue::as_str),
                        Some(report.cache_key_sha256.as_str())
                    );
                    assert_eq!(root.get("artifact"), Some(&JsonValue::Null));
                    assert_eq!(root.get("equivalenceCheck"), Some(&JsonValue::Null));

                    let runner_lib =
                        std::fs::read_to_string(out_dir.join("runner/src/lib.rs")).unwrap();
                    assert!(runner_lib.contains("#![forbid(unsafe_code)]"));
                    assert!(runner_lib.contains("MIT OR Apache-2.0"));
                    assert!(runner_lib.contains("Provenance notice:"));
                    let runner_main =
                        std::fs::read_to_string(out_dir.join("runner/src/main.rs")).unwrap();
                    assert!(runner_main.contains("#![forbid(unsafe_code)]"));
                    assert!(runner_main.contains("MIT OR Apache-2.0"));

                    if target == CompileTarget::Wasm32UnknownUnknown {
                        assert_eq!(
                            root.get("streamingAbi").and_then(JsonValue::as_str),
                            Some("moonwater-stream-v1")
                        );
                        let port_order = root
                            .get("streamPortOrder")
                            .and_then(JsonValue::as_array)
                            .expect("streamPortOrder array");
                        assert!(!port_order.is_empty());
                        assert!(out_dir
                            .join("crates/moonwater-wasm-abi/Cargo.toml")
                            .is_file());
                        assert!(out_dir
                            .join("crates/moonwater-wasm-abi/src/lib.rs")
                            .is_file());
                        assert!(out_dir.join("wasm/Cargo.toml").is_file());
                        let wasm_lib =
                            std::fs::read_to_string(out_dir.join("wasm/src/lib.rs")).unwrap();
                        assert!(wasm_lib.contains("MIT OR Apache-2.0"));
                        assert!(wasm_lib.contains("export_moonwater_stream_v1!"));
                    } else {
                        assert!(!root.contains_key("streamingAbi"));
                        assert!(!root.contains_key("streamPortOrder"));
                    }
                }
            }
        }

        // Verify collision refusal (exit 2, zero overwrites) and `--force` overwrite.
        let sample_dir = tmp.path().join("collision-check");
        let recipe = include_str!("../../../recipes/filter-and-stats.json");
        let base_opts = CompileOptions {
            out_dir: sample_dir.clone(),
            target: CompileTarget::Native,
            profile: CompileProfile::Dev,
            emit_only: true,
            offline: true,
            force: false,
            fuse: false,
            target_dir: None,
            verify_input: None,
            verify_input_ports: BTreeMap::new(),
        };
        compile_recipe_str(recipe, &base_opts).unwrap();
        let readme_path = sample_dir.join("README.md");
        std::fs::write(&readme_path, "sentinel\n").unwrap();
        let err = compile_recipe_str(recipe, &base_opts).unwrap_err();
        assert_eq!(err.exit_code, 2);
        assert_eq!(err.kind, "file_exists");
        assert_eq!(std::fs::read_to_string(&readme_path).unwrap(), "sentinel\n");

        let mut forced = base_opts;
        forced.force = true;
        compile_recipe_str(recipe, &forced).unwrap();
        assert_ne!(std::fs::read_to_string(&readme_path).unwrap(), "sentinel\n");
    }

    #[test]
    fn codegen_supports_all_46_registered_tools() {
        assert_eq!(TOOLS.len(), 58);
        let tmp = TempDir::new("all42");
        let mut variadic_count = 0usize;
        for tool in TOOLS {
            let manifest = parse_json(tool.manifest_json).unwrap();
            let defaults = manifest
                .as_object()
                .and_then(|r| r.get("tool"))
                .and_then(JsonValue::as_object)
                .and_then(|t| t.get("resolvedDefaults"))
                .unwrap()
                .to_canonical_string();
            let ports = tool_input_ports(tool).unwrap();

            let mut root = BTreeMap::new();
            let mut ref_obj = BTreeMap::new();
            ref_obj.insert(
                "id".to_string(),
                JsonValue::String(format!("test.single.{}", tool.crate_name)),
            );
            ref_obj.insert(
                "version".to_string(),
                JsonValue::String("0.1.0".to_string()),
            );
            root.insert("ref".to_string(), JsonValue::Object(ref_obj));

            if ports.len() > 1 {
                let inputs = ports
                    .iter()
                    .map(|(name, _)| {
                        let mut b = BTreeMap::new();
                        b.insert("name".to_string(), JsonValue::String(name.clone()));
                        b.insert("toPort".to_string(), JsonValue::String(name.clone()));
                        b.insert("toStep".to_string(), JsonValue::String("s0".to_string()));
                        JsonValue::Object(b)
                    })
                    .collect();
                root.insert("inputs".to_string(), JsonValue::Array(inputs));
            }

            let mut step = BTreeMap::new();
            step.insert("id".to_string(), JsonValue::String("s0".to_string()));
            let mut tool_ref = BTreeMap::new();
            tool_ref.insert("id".to_string(), JsonValue::String(tool.id.to_string()));
            tool_ref.insert(
                "version".to_string(),
                JsonValue::String(tool.version.to_string()),
            );
            step.insert("tool".to_string(), JsonValue::Object(tool_ref));
            step.insert("config".to_string(), parse_json(&defaults).unwrap());
            root.insert(
                "steps".to_string(),
                JsonValue::Array(vec![JsonValue::Object(step)]),
            );
            root.insert("edges".to_string(), JsonValue::Array(Vec::new()));
            root.insert(
                "scientificValidation".to_string(),
                JsonValue::String("not-provided".to_string()),
            );

            let recipe_json = JsonValue::Object(root).to_canonical_string();
            check_recipe(&recipe_json).unwrap();
            let is_variadic = moonwater_cli::registry::tool_input_port_specs(tool)
                .unwrap()
                .iter()
                .any(|p| p.variadic);
            if is_variadic {
                variadic_count += 1;
            }
            for (suffix, target, fuse) in [
                ("native", CompileTarget::Native, false),
                ("wasm-fused", CompileTarget::Wasm32UnknownUnknown, true),
            ] {
                let res = compile_recipe_str(
                    &recipe_json,
                    &CompileOptions {
                        out_dir: tmp.path().join(format!("{}-{suffix}", tool.crate_name)),
                        target,
                        profile: CompileProfile::Dev,
                        emit_only: true,
                        offline: true,
                        force: false,
                        fuse,
                        target_dir: None,
                        verify_input: None,
                        verify_input_ports: BTreeMap::new(),
                    },
                );
                if is_variadic {
                    let err = res.expect_err(&format!(
                        "expected unsupported_topology for variadic tool {} ({suffix})",
                        tool.id
                    ));
                    assert_eq!(
                        err.kind, "unsupported_topology",
                        "unexpected error kind for variadic tool {} ({suffix}): {}",
                        tool.id, err.message
                    );
                } else {
                    let report = res.unwrap_or_else(|e| {
                        panic!("emit-only failed for {} ({suffix}): {}", tool.id, e.message)
                    });
                    assert!(report.manifest_path.is_file());
                }
            }
        }
        assert_eq!(
            variadic_count, 3,
            "expected bam-cat, bam-merge, and vcf-concat variadic tools"
        );
    }

    #[test]
    fn native_compile_equivalence_airgap_inspect_receipt_and_zero_import_wasm() {
        let tmp = TempDir::new("native-e2e");
        let shared_target_dir = tmp.path().join("shared-target");
        let root = repo_root();

        // 1. Air-gapped clean-room compile of `filter-and-stats.json` (empty CARGO_HOME + --offline).
        let fas_recipe_path = root.join("recipes/filter-and-stats.json");
        let fas_recipe_text = std::fs::read_to_string(&fas_recipe_path).unwrap();
        let fas_input = root.join("crates/seq-filter/fixtures/contigs.fa");
        let fas_out = tmp.path().join("fas-ws");
        let fas_emit = compile_recipe_str(
            &fas_recipe_text,
            &CompileOptions {
                out_dir: fas_out.clone(),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: true,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        assert!(fas_emit.manifest_path.is_file());

        let empty_cargo_home = tmp.path().join("empty-cargo-home");
        std::fs::create_dir_all(&empty_cargo_home).unwrap();
        let airgap_build = Command::new("cargo")
            .args([
                "build",
                "--offline",
                "--manifest-path",
                fas_out.join("Cargo.toml").to_str().unwrap(),
                "--target-dir",
                shared_target_dir.to_str().unwrap(),
                "-p",
                "compiled-recipe-runner",
                "--bin",
                "compiled-recipe",
            ])
            .env("CARGO_HOME", &empty_cargo_home)
            .output()
            .unwrap();
        assert!(
            airgap_build.status.success(),
            "air-gapped cargo build failed:\n{}",
            String::from_utf8_lossy(&airgap_build.stderr)
        );

        // Full `compile_recipe_str` with --verify-input on filter-and-stats.json.
        let fas_report = compile_recipe_str(
            &fas_recipe_text,
            &CompileOptions {
                out_dir: fas_out.clone(),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: true,
                fuse: false,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: Some(fas_input.clone()),
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        let fas_bin = fas_report.artifact_path.unwrap();
        let fas_manifest = parse_json(&fas_report.manifest_json).unwrap();
        assert_eq!(
            fas_manifest
                .as_object()
                .unwrap()
                .get("equivalenceCheck")
                .and_then(JsonValue::as_object)
                .and_then(|o| o.get("status"))
                .and_then(JsonValue::as_str),
            Some("verified")
        );
        assert_eq!(
            fas_report.artifact_sha256.as_deref(),
            Some(sha256_hex(&std::fs::read(&fas_bin).unwrap()).as_str())
        );

        // Verify --manifest, --inspect-intermediates, and --receipt parity with `moonwater verify-receipt`.
        let man_out = Command::new(&fas_bin).arg("--manifest").output().unwrap();
        assert!(man_out.status.success());
        let man_json = parse_json(std::str::from_utf8(&man_out.stdout).unwrap()).unwrap();
        assert_eq!(
            man_json
                .as_object()
                .unwrap()
                .get("scientificValidation")
                .and_then(JsonValue::as_str),
            Some("not-provided")
        );

        let fas_compiled_out = tmp.path().join("fas.compiled.out");
        let fas_receipt = tmp.path().join("fas.receipt.json");
        let fas_inspect = tmp.path().join("fas-inspect");
        let run_fas = Command::new(&fas_bin)
            .args([
                "--input",
                fas_input.to_str().unwrap(),
                "--output",
                fas_compiled_out.to_str().unwrap(),
                "--receipt",
                fas_receipt.to_str().unwrap(),
                "--inspect-intermediates",
                fas_inspect.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            run_fas.status.success(),
            "compiled filter-and-stats failed: {}",
            String::from_utf8_lossy(&run_fas.stderr)
        );
        assert!(fas_inspect.join("filter.out").is_file());
        assert!(fas_inspect.join("stats.out").is_file());
        assert_eq!(
            std::fs::read(fas_inspect.join("stats.out")).unwrap(),
            std::fs::read(&fas_compiled_out).unwrap()
        );
        let parsed_fas_receipt =
            parse_receipt(&std::fs::read_to_string(&fas_receipt).unwrap()).unwrap();
        assert_eq!(
            parsed_fas_receipt.output.sha256,
            sha256_hex(&std::fs::read(&fas_compiled_out).unwrap())
        );
        let verify_fas = moonwater_bin()
            .args([
                "verify-receipt",
                fas_receipt.to_str().unwrap(),
                "--recipe",
                fas_recipe_path.to_str().unwrap(),
                "--input",
                fas_input.to_str().unwrap(),
                "--output",
                fas_compiled_out.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            verify_fas.status.success(),
            "verify-receipt failed for filter-and-stats:\n{}",
            String::from_utf8_lossy(&verify_fas.stderr)
        );

        // 2. Fan-out recipe `fastq-qc-bundle.json`.
        let fq_recipe_path = root.join("recipes/fastq-qc-bundle.json");
        let fq_recipe_text = std::fs::read_to_string(&fq_recipe_path).unwrap();
        let fq_input = root.join("crates/seq-filter/fixtures/reads.fq");
        let fq_report = compile_recipe_str(
            &fq_recipe_text,
            &CompileOptions {
                out_dir: tmp.path().join("fq-ws"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: Some(fq_input.clone()),
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        let fq_bin = fq_report.artifact_path.unwrap();
        let fq_out = tmp.path().join("fq.compiled.out");
        let fq_receipt = tmp.path().join("fq.receipt.json");
        let fq_inspect = tmp.path().join("fq-inspect");
        let run_fq = Command::new(&fq_bin)
            .args([
                "--input",
                fq_input.to_str().unwrap(),
                "--output",
                fq_out.to_str().unwrap(),
                "--receipt",
                fq_receipt.to_str().unwrap(),
                "--inspect-intermediates",
                fq_inspect.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            run_fq.status.success(),
            "compiled fastq-qc-bundle failed: {}",
            String::from_utf8_lossy(&run_fq.stderr)
        );
        for step_id in ["filter", "stats", "qual", "kmer"] {
            assert!(fq_inspect.join(format!("{step_id}.out")).is_file());
        }
        let verify_fq = moonwater_bin()
            .args([
                "verify-receipt",
                fq_receipt.to_str().unwrap(),
                "--recipe",
                fq_recipe_path.to_str().unwrap(),
                "--input",
                fq_input.to_str().unwrap(),
                "--output",
                fq_out.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            verify_fq.status.success(),
            "verify-receipt failed for fastq-qc-bundle:\n{}",
            String::from_utf8_lossy(&verify_fq.stderr)
        );

        // 3. Multi-port DAG recipe `clinical-panel-vcf-qc.json`.
        let cp_recipe_path = root.join("recipes/clinical-panel-vcf-qc.json");
        let cp_recipe_text = std::fs::read_to_string(&cp_recipe_path).unwrap();
        let vcf_input = root.join("crates/vcf-filter/fixtures/sample.vcf");
        let panel_input = root.join("crates/bed-merge/fixtures/unsorted.bed");
        let mut verify_ports = BTreeMap::new();
        verify_ports.insert("variants".to_string(), vcf_input.clone());
        verify_ports.insert("panel".to_string(), panel_input.clone());
        let cp_report = compile_recipe_str(
            &cp_recipe_text,
            &CompileOptions {
                out_dir: tmp.path().join("cp-ws"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: verify_ports,
            },
        )
        .unwrap();
        let cp_bin = cp_report.artifact_path.unwrap();
        let cp_out = tmp.path().join("cp.compiled.out");
        let cp_receipt = tmp.path().join("cp.receipt.json");
        let cp_inspect = tmp.path().join("cp-inspect");
        let run_cp = Command::new(&cp_bin)
            .args([
                "--input-port",
                &format!("variants={}", vcf_input.display()),
                "--input-port",
                &format!("panel={}", panel_input.display()),
                "--output",
                cp_out.to_str().unwrap(),
                "--receipt",
                cp_receipt.to_str().unwrap(),
                "--inspect-intermediates",
                cp_inspect.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            run_cp.status.success(),
            "compiled clinical-panel-vcf-qc failed: {}",
            String::from_utf8_lossy(&run_cp.stderr)
        );
        for step_id in ["filter_vcf", "merge_panel", "intersect", "stats"] {
            assert!(cp_inspect.join(format!("{step_id}.out")).is_file());
        }
        let verify_cp = moonwater_bin()
            .args([
                "verify-receipt",
                cp_receipt.to_str().unwrap(),
                "--recipe",
                cp_recipe_path.to_str().unwrap(),
                "--input-port",
                &format!("variants={}", vcf_input.display()),
                "--input-port",
                &format!("panel={}", panel_input.display()),
                "--output",
                cp_out.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            verify_cp.status.success(),
            "verify-receipt failed for clinical-panel-vcf-qc:\n{}",
            String::from_utf8_lossy(&verify_cp.stderr)
        );

        // 4. Zero-host-import WASM compile test (`wasm32-unknown-unknown`).
        let wasm_report = compile_recipe_str(
            &fas_recipe_text,
            &CompileOptions {
                out_dir: tmp.path().join("fas-wasm-ws"),
                target: CompileTarget::Wasm32UnknownUnknown,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        let wasm_bytes = std::fs::read(wasm_report.artifact_path.unwrap()).unwrap();
        let (import_count, exports) = parse_wasm_imports_and_exports(&wasm_bytes);
        assert_eq!(
            import_count, 0,
            "compiled WASM module must have 0 host imports"
        );
        for sym in [
            "mw_abi_version",
            "mw_alloc",
            "mw_dealloc",
            "mw_execute",
            "mw_output_ptr",
            "mw_output_len",
            "mw_stream_abi_version",
            "mw_stream_port_order",
            "mw_stream_begin",
            "mw_stream_push",
            "mw_stream_end_port",
            "mw_stream_finish",
        ] {
            assert!(
                exports.iter().any(|e| e == sym),
                "missing expected ABI export `{sym}` in {exports:?}"
            );
        }
    }

    #[test]
    fn cli_compile_recipe_json_output_and_help() {
        let help = moonwater_bin()
            .args(["compile-recipe", "--help"])
            .output()
            .unwrap();
        assert!(help.status.success());
        assert!(String::from_utf8_lossy(&help.stdout).contains("--emit-only"));

        let tmp = TempDir::new("cli-json");
        let out_dir = tmp.path().join("ws");
        let recipe_path = repo_root().join("recipes/filter-and-stats.json");
        let res = moonwater_bin()
            .args([
                "compile-recipe",
                recipe_path.to_str().unwrap(),
                "--out",
                out_dir.to_str().unwrap(),
                "--emit-only",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            res.status.success(),
            "cli compile-recipe failed: {}",
            String::from_utf8_lossy(&res.stderr)
        );
        let stdout = String::from_utf8(res.stdout).unwrap();
        let manifest_disk =
            std::fs::read_to_string(out_dir.join("COMPILED_RECIPE_MANIFEST.json")).unwrap();
        assert_eq!(stdout.trim_end(), manifest_disk.trim_end());
    }

    #[test]
    fn compile_recipe_streams_multi_consumer_external_port_fanout_without_buffering() {
        let tmp = TempDir::new("ext-fanout-stream");
        let shared_target_dir = tmp.path().join("shared-target");
        let recipe_json = r#"{
  "ref": { "id": "test.ext-fanout-seq", "version": "1.0.0" },
  "inputs": [
    { "name": "reads", "toStep": "stats", "toPort": "sequences" },
    { "name": "reads", "toStep": "kmer", "toPort": "sequences" }
  ],
  "steps": [
    {
      "id": "stats",
      "tool": { "id": "moonwater.seq-stats", "version": "1.0.0" },
      "config": { "format": "fastq" }
    },
    {
      "id": "kmer",
      "tool": { "id": "moonwater.seq-kmer", "version": "1.0.0" },
      "config": {
        "alphabet": "dna",
        "ambiguousBasePolicy": "skip",
        "canonical": true,
        "format": "fastq",
        "k": 5,
        "minCount": 1
      }
    }
  ],
  "edges": [],
  "scientificValidation": "not-provided"
}"#;
        let recipe_path = tmp.path().join("ext-fanout.json");
        std::fs::write(&recipe_path, recipe_json).unwrap();

        // Build a FASTQ payload larger than both `--max-input-bytes 64` and the
        // 64 KiB pipe chunk size so bounded fan-out streams multiple chunks across
        // threads without buffering into `ext_buffers`.
        let unit = std::fs::read(repo_root().join("crates/seq-filter/fixtures/reads.fq")).unwrap();
        let mut payload = Vec::with_capacity(140 * 1024);
        while payload.len() < 132 * 1024 {
            payload.extend_from_slice(&unit);
        }
        assert!(payload.len() > 128 * 1024);
        let input_path = tmp.path().join("reads-large.fq");
        std::fs::write(&input_path, &payload).unwrap();

        let report = compile_recipe_str(
            recipe_json,
            &CompileOptions {
                out_dir: tmp.path().join("ext-fanout-ws"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        let bin = report.artifact_path.unwrap();

        let expected = moonwater_bin()
            .args([
                "run-recipe",
                recipe_path.to_str().unwrap(),
                "--input-port",
                &format!("reads={}", input_path.display()),
            ])
            .output()
            .unwrap();
        assert!(
            expected.status.success(),
            "moonwater run-recipe failed: {}",
            String::from_utf8_lossy(&expected.stderr)
        );

        for threads in ["1", "2"] {
            let run = Command::new(&bin)
                .args([
                    "--input-port",
                    &format!("reads={}", input_path.display()),
                    "--max-input-bytes",
                    "64",
                    "--threads",
                    threads,
                ])
                .output()
                .unwrap();
            assert!(
                run.status.success(),
                "compiled ext fan-out (threads={threads}) failed: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(run.stdout, expected.stdout);
        }

        // Consumer limit error cancels sibling reader cleanly without deadlock
        // and reports the failing step's exit code (4 = EXIT_LIMIT).
        let fail = Command::new(&bin)
            .args([
                "--input-port",
                &format!("reads={}", input_path.display()),
                "--max-input-bytes",
                "64",
                "--max-distinct-kmers",
                "1",
                "--threads",
                "2",
            ])
            .output()
            .unwrap();
        assert_eq!(
            fail.status.code(),
            Some(4),
            "expected EXIT_LIMIT (4), got {:?}, stderr={}",
            fail.status.code(),
            String::from_utf8_lossy(&fail.stderr)
        );
        let err_json = parse_json(std::str::from_utf8(&fail.stderr).unwrap().trim()).unwrap();
        let err_obj = err_json.as_object().unwrap();
        assert_eq!(
            err_obj.get("kind").and_then(JsonValue::as_str),
            Some("too_many_distinct_kmers")
        );
        assert_eq!(
            err_obj.get("step").and_then(JsonValue::as_str),
            Some("kmer")
        );
    }

    #[test]
    fn compile_recipe_wasi_target_executes_under_wasi_runner_with_bit_exact_parity() {
        use std::io::Write;
        use std::process::Stdio;

        let tmp = TempDir::new("wasi-e2e");
        let shared_target_dir = tmp.path().join("shared-target");
        let root = repo_root();
        let recipe_path = root.join("recipes/fastq-qc-bundle.json");
        let recipe_text = std::fs::read_to_string(&recipe_path).unwrap();
        let input_path = root.join("crates/seq-filter/fixtures/reads.fq");
        let input_bytes = std::fs::read(&input_path).unwrap();

        let cli_out = moonwater_bin()
            .args([
                "run-recipe",
                recipe_path.to_str().unwrap(),
                "--input",
                input_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            cli_out.status.success(),
            "moonwater run-recipe failed: {}",
            String::from_utf8_lossy(&cli_out.stderr)
        );

        let native_report = compile_recipe_str(
            &recipe_text,
            &CompileOptions {
                out_dir: tmp.path().join("native-ws"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        let native_bin = native_report.artifact_path.unwrap();
        let native_out = Command::new(&native_bin)
            .args(["--input", input_path.to_str().unwrap(), "--output", "-"])
            .output()
            .unwrap();
        assert!(
            native_out.status.success(),
            "compiled native binary failed: {}",
            String::from_utf8_lossy(&native_out.stderr)
        );
        assert_eq!(native_out.stdout, cli_out.stdout);

        let wasi_report = compile_recipe_str(
            &recipe_text,
            &CompileOptions {
                out_dir: tmp.path().join("wasi-ws"),
                target: CompileTarget::Wasm32Wasip1,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        let wasm_path = wasi_report.artifact_path.unwrap();
        assert!(wasm_path.is_file());

        // Inspect WASM imports via Node's WebAssembly API (only wasi_snapshot_preview1 allowed).
        let import_check = Command::new("node")
            .args([
                "-e",
                r#"
const fs = require('node:fs');
const raw = fs.readFileSync(process.argv[1]);
const mod = new WebAssembly.Module(raw);
const imports = WebAssembly.Module.imports(mod);
const bad = imports.filter(i => i.module !== 'wasi_snapshot_preview1');
if (bad.length > 0) {
  console.error(JSON.stringify(bad));
  process.exit(1);
}
console.log(JSON.stringify({ total: imports.length, modules: [...new Set(imports.map(i => i.module))] }));
"#,
                wasm_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            import_check.status.success(),
            "unexpected host imports in WASI artifact: stdout={} stderr={}",
            String::from_utf8_lossy(&import_check.stdout),
            String::from_utf8_lossy(&import_check.stderr)
        );

        let wasi_runner = root.join("scripts/wasi-runner.mjs");
        let manifest_out = Command::new("node")
            .args([
                wasi_runner.to_str().unwrap(),
                wasm_path.to_str().unwrap(),
                "--manifest",
            ])
            .output()
            .unwrap();
        assert!(
            manifest_out.status.success(),
            "WASI --manifest failed: {}",
            String::from_utf8_lossy(&manifest_out.stderr)
        );
        let manifest_json =
            parse_json(std::str::from_utf8(&manifest_out.stdout).unwrap().trim()).unwrap();
        assert_eq!(
            manifest_json
                .as_object()
                .unwrap()
                .get("scientificValidation")
                .and_then(JsonValue::as_str),
            Some("not-provided")
        );

        let mut child = Command::new("node")
            .args([
                wasi_runner.to_str().unwrap(),
                wasm_path.to_str().unwrap(),
                "--input",
                "-",
                "--output",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&input_bytes).unwrap();
        let wasi_out = child.wait_with_output().unwrap();
        assert!(
            wasi_out.status.success(),
            "WASI execution failed: {}",
            String::from_utf8_lossy(&wasi_out.stderr)
        );
        assert_eq!(wasi_out.stdout, cli_out.stdout);
        assert_eq!(wasi_out.stdout, native_out.stdout);
    }

    #[test]
    fn compile_recipe_wasm_stream_v1_large_transform_fanout_and_multi_port_dag() {
        let tmp = TempDir::new("wasm-stream-v1");
        let shared_target_dir = tmp.path().join("shared-target");
        let root = repo_root();

        let run_node = |script: &str, args: &[&str]| -> String {
            let out = Command::new("node")
                .arg("-e")
                .arg(script)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "node harness failed:\nstdout={}\nstderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };

        // Shared pure-JS harness for zero-import moonwater-abi-v1/v2 + moonwater-stream-v1.
        let harness = r#"
const fs = require('node:fs');
const crypto = require('node:crypto');
const assert = require('node:assert/strict');

const [mode, wasmPath, expectedPortOrderJson, expectedSha, expectedBytesStr, chunkSizeStr, ...portFiles] = process.argv.slice(1);
const raw = fs.readFileSync(wasmPath);
const mod = new WebAssembly.Module(raw);
assert.equal(WebAssembly.Module.imports(mod).length, 0, 'compiled browser WASM must have 0 host imports');
const inst = new WebAssembly.Instance(mod, {});
const ex = inst.exports;
const mem = ex.memory;

function allocWrite(bytes) {
  if (bytes.length === 0) return { ptr: 1, len: 0 };
  const ptr = ex.mw_alloc(bytes.length);
  assert.notEqual(ptr, 0, 'mw_alloc failed for ' + bytes.length);
  new Uint8Array(mem.buffer, ptr, bytes.length).set(bytes);
  return { ptr, len: bytes.length };
}
function freeBuf(b) {
  if (b.len > 0) ex.mw_dealloc(b.ptr, b.len);
}
function readOut() {
  const ptr = ex.mw_output_ptr();
  const len = ex.mw_output_len();
  if (len === 0) return new Uint8Array(0);
  return new Uint8Array(mem.buffer, ptr, len).slice();
}
function encodeV2(entries) {
  const sorted = [...entries].sort((a, b) => Buffer.compare(Buffer.from(a.name), Buffer.from(b.name)));
  let total = 4;
  for (const e of sorted) total += 4 + e.nameBytes.length + 4 + e.data.length;
  const out = Buffer.allocUnsafe(total);
  let pos = 0;
  out.writeUInt32LE(sorted.length, pos); pos += 4;
  for (const e of sorted) {
    out.writeUInt32LE(e.nameBytes.length, pos); pos += 4;
    e.nameBytes.copy(out, pos); pos += e.nameBytes.length;
    out.writeUInt32LE(e.data.length, pos); pos += 4;
    e.data.copy(out, pos); pos += e.data.length;
  }
  return out;
}

assert.equal(ex.mw_stream_abi_version(), 1);
assert.equal(ex.mw_stream_port_order(), 0);
const actualOrder = JSON.parse(Buffer.from(readOut()).toString('utf8'));
assert.deepEqual(actualOrder, JSON.parse(expectedPortOrderJson));

// Non-empty config must fail closed with STATUS_CONFIG = 3 in mw_stream_begin.
const badCfg = allocWrite(Buffer.from('{"extra":1}'));
const emptyMeta = allocWrite(Buffer.from('{}'));
assert.equal(ex.mw_stream_begin(badCfg.ptr, badCfg.len, emptyMeta.ptr, emptyMeta.len), 3);
freeBuf(badCfg);
freeBuf(emptyMeta);

const portMap = new Map();
for (const spec of portFiles) {
  const idx = spec.indexOf('=');
  portMap.set(spec.slice(0, idx), spec.slice(idx + 1));
}

if (mode === 'execute-v1' || mode === 'execute-v2') {
  const cfg = allocWrite(Buffer.from('{}'));
  let inputBytes;
  if (mode === 'execute-v1') {
    inputBytes = fs.readFileSync(portMap.get(actualOrder[0]));
  } else {
    const entries = actualOrder.map(name => ({
      name,
      nameBytes: Buffer.from(name, 'utf8'),
      data: fs.readFileSync(portMap.get(name)),
    }));
    inputBytes = encodeV2(entries);
  }
  const inp = allocWrite(inputBytes);
  const st = ex.mw_execute(inp.ptr, inp.len, cfg.ptr, cfg.len);
  assert.equal(st, 0, 'mw_execute failed: ' + Buffer.from(readOut()).toString('utf8'));
  const out = readOut();
  freeBuf(inp);
  freeBuf(cfg);
  const sha = crypto.createHash('sha256').update(out).digest('hex');
  assert.equal(out.length, Number(expectedBytesStr));
  assert.equal(sha, expectedSha);
  console.log(JSON.stringify({ mode, bytes: out.length, sha }));
} else if (mode === 'stream') {
  const chunkSize = Number(chunkSizeStr);
  const cfg = allocWrite(Buffer.from('{}'));
  const meta = allocWrite(Buffer.from('{}'));
  const stBegin = ex.mw_stream_begin(cfg.ptr, cfg.len, meta.ptr, meta.len);
  freeBuf(cfg);
  freeBuf(meta);
  assert.equal(stBegin, 0, 'mw_stream_begin failed: ' + Buffer.from(readOut()).toString('utf8'));

  const hash = crypto.createHash('sha256');
  let outBytes = 0;
  let emittedChunks = 0;
  const readBuf = Buffer.allocUnsafe(chunkSize);
  for (const port of actualOrder) {
    const portBuf = allocWrite(Buffer.from(port, 'utf8'));
    const fd = fs.openSync(portMap.get(port), 'r');
    try {
      while (true) {
        const n = fs.readSync(fd, readBuf, 0, chunkSize, null);
        if (n === 0) break;
        const slice = readBuf.subarray(0, n);
        const cBuf = allocWrite(slice);
        const st = ex.mw_stream_push(portBuf.ptr, portBuf.len, cBuf.ptr, cBuf.len);
        freeBuf(cBuf);
        assert.equal(st, 0, 'mw_stream_push failed on ' + port + ': ' + Buffer.from(readOut()).toString('utf8'));
        const emitted = readOut();
        if (emitted.length > 0) {
          emittedChunks += 1;
          outBytes += emitted.length;
          hash.update(emitted);
        }
      }
    } finally {
      fs.closeSync(fd);
    }
    const stEnd = ex.mw_stream_end_port(portBuf.ptr, portBuf.len);
    freeBuf(portBuf);
    assert.equal(stEnd, 0, 'mw_stream_end_port failed on ' + port + ': ' + Buffer.from(readOut()).toString('utf8'));
    const emittedEnd = readOut();
    if (emittedEnd.length > 0) {
      emittedChunks += 1;
      outBytes += emittedEnd.length;
      hash.update(emittedEnd);
    }
  }
  const stFin = ex.mw_stream_finish();
  assert.equal(stFin, 0, 'mw_stream_finish failed: ' + Buffer.from(readOut()).toString('utf8'));
  const emittedFin = readOut();
  if (emittedFin.length > 0) {
    emittedChunks += 1;
    outBytes += emittedFin.length;
    hash.update(emittedFin);
  }
  const sha = hash.digest('hex');
  assert.equal(outBytes, Number(expectedBytesStr), 'output byte count mismatch');
  assert.equal(sha, expectedSha, 'output SHA-256 mismatch');
  console.log(JSON.stringify({ mode, chunkSize, outBytes, emittedChunks, sha, memBytes: mem.buffer.byteLength }));
} else {
  throw new Error('unknown mode ' + mode);
}
"#;

        // 1. Streaming transform (seq-filter -> seq-revcomp) over > 17 MiB FASTA (exceeds 16 MiB MAX_ALLOC_BYTES).
        let transform_recipe = r#"{
  "ref": { "id": "test.filter-revcomp-stream", "version": "1.0.0" },
  "steps": [
    {
      "id": "filter",
      "tool": { "id": "moonwater.seq-filter", "version": "1.0.0" },
      "config": {
        "format": "fasta",
        "lineWidth": 0,
        "maxLength": 1000000000,
        "maxNBases": 10,
        "minLength": 20
      }
    },
    {
      "id": "revcomp",
      "tool": { "id": "moonwater.seq-revcomp", "version": "1.0.0" },
      "config": {
        "alphabet": "dna",
        "format": "fasta",
        "lineWidth": 0,
        "unknownBytePolicy": "reject"
      }
    }
  ],
  "edges": [
    { "fromStep": "filter", "fromPort": "filtered", "toStep": "revcomp", "toPort": "sequences" }
  ],
  "scientificValidation": "not-provided"
}"#;
        let transform_recipe_path = tmp.path().join("filter-revcomp.json");
        std::fs::write(&transform_recipe_path, transform_recipe).unwrap();

        let large_fa_path = tmp.path().join("large.fa");
        let kept_rec = format!(">read_keep\n{}\n", "ACGTTGCATG".repeat(100)); // 1012 bytes
        let drop_rec = ">read_drop\nACGT\n";
        let mut large_fa = Vec::with_capacity(18 * 1024 * 1024);
        let mut idx = 0usize;
        while large_fa.len() < 17 * 1024 * 1024 + 64 * 1024 {
            if idx.is_multiple_of(20) {
                large_fa.extend_from_slice(drop_rec.as_bytes());
            } else {
                large_fa.extend_from_slice(kept_rec.as_bytes());
            }
            idx += 1;
        }
        assert!(large_fa.len() > 17 * 1024 * 1024);
        std::fs::write(&large_fa_path, &large_fa).unwrap();

        let transform_expected_path = tmp.path().join("transform.expected.fa");
        let cli_tx = moonwater_bin()
            .args([
                "run-recipe",
                transform_recipe_path.to_str().unwrap(),
                "--input",
                large_fa_path.to_str().unwrap(),
                "--output",
                transform_expected_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            cli_tx.status.success(),
            "run-recipe transform failed: {}",
            String::from_utf8_lossy(&cli_tx.stderr)
        );
        let tx_expected_bytes = std::fs::read(&transform_expected_path).unwrap();
        assert!(
            tx_expected_bytes.len() > 16 * 1024 * 1024,
            "expected output should exceed 16 MiB ABI buffer cap"
        );
        let tx_expected_sha = sha256_hex(&tx_expected_bytes);
        drop(tx_expected_bytes);
        let tx_expected_len = std::fs::metadata(&transform_expected_path)
            .unwrap()
            .len()
            .to_string();

        let tx_report = compile_recipe_str(
            transform_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("tx-wasm-ws"),
                target: CompileTarget::Wasm32UnknownUnknown,
                profile: CompileProfile::Release,
                emit_only: false,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        let tx_wasm = tx_report.artifact_path.unwrap();
        let tx_res = run_node(
            harness,
            &[
                "stream",
                tx_wasm.to_str().unwrap(),
                r#"["sequences"]"#,
                &tx_expected_sha,
                &tx_expected_len,
                "65536",
                &format!("sequences={}", large_fa_path.display()),
            ],
        );
        let tx_parsed = parse_json(tx_res.trim()).unwrap();
        let tx_chunks = match tx_parsed.as_object().unwrap().get("emittedChunks") {
            Some(JsonValue::Int(n)) => *n,
            other => panic!("expected emittedChunks integer, got {other:?}"),
        };
        assert!(
            tx_chunks > 10,
            "expected incremental chunk emissions, got {tx_chunks}"
        );

        // 2. 1->3 fan-out recipe `recipes/fastq-qc-bundle.json`.
        let fq_recipe_path = root.join("recipes/fastq-qc-bundle.json");
        let fq_recipe_text = std::fs::read_to_string(&fq_recipe_path).unwrap();
        let fq_input = root.join("crates/seq-filter/fixtures/reads.fq");
        let fq_cli = moonwater_bin()
            .args([
                "run-recipe",
                fq_recipe_path.to_str().unwrap(),
                "--input",
                fq_input.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(fq_cli.status.success());
        let fq_sha = sha256_hex(&fq_cli.stdout);
        let fq_len = fq_cli.stdout.len().to_string();

        let fq_report = compile_recipe_str(
            &fq_recipe_text,
            &CompileOptions {
                out_dir: tmp.path().join("fq-wasm-ws"),
                target: CompileTarget::Wasm32UnknownUnknown,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        let fq_wasm = fq_report.artifact_path.unwrap();
        let fq_manifest = parse_json(&fq_report.manifest_json).unwrap();
        assert_eq!(
            fq_manifest
                .as_object()
                .unwrap()
                .get("abi")
                .and_then(JsonValue::as_str),
            Some("moonwater-abi-v1")
        );
        assert_eq!(
            fq_manifest
                .as_object()
                .unwrap()
                .get("streamingAbi")
                .and_then(JsonValue::as_str),
            Some("moonwater-stream-v1")
        );
        for (mode, chunk) in [("execute-v1", "0"), ("stream", "13"), ("stream", "65536")] {
            run_node(
                harness,
                &[
                    mode,
                    fq_wasm.to_str().unwrap(),
                    r#"["sequences"]"#,
                    &fq_sha,
                    &fq_len,
                    chunk,
                    &format!("sequences={}", fq_input.display()),
                ],
            );
        }

        // 3. Multi-port DAG recipe `recipes/clinical-panel-vcf-qc.json`.
        let cp_recipe_path = root.join("recipes/clinical-panel-vcf-qc.json");
        let cp_recipe_text = std::fs::read_to_string(&cp_recipe_path).unwrap();
        let vcf_input = root.join("crates/vcf-filter/fixtures/sample.vcf");
        let panel_input = root.join("crates/bed-merge/fixtures/unsorted.bed");
        let cp_cli = moonwater_bin()
            .args([
                "run-recipe",
                cp_recipe_path.to_str().unwrap(),
                "--input-port",
                &format!("variants={}", vcf_input.display()),
                "--input-port",
                &format!("panel={}", panel_input.display()),
            ])
            .output()
            .unwrap();
        assert!(cp_cli.status.success());
        let cp_sha = sha256_hex(&cp_cli.stdout);
        let cp_len = cp_cli.stdout.len().to_string();

        let cp_report = compile_recipe_str(
            &cp_recipe_text,
            &CompileOptions {
                out_dir: tmp.path().join("cp-wasm-ws"),
                target: CompileTarget::Wasm32UnknownUnknown,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        let cp_wasm = cp_report.artifact_path.unwrap();
        let cp_manifest = parse_json(&cp_report.manifest_json).unwrap();
        assert_eq!(
            cp_manifest
                .as_object()
                .unwrap()
                .get("abi")
                .and_then(JsonValue::as_str),
            Some("moonwater-abi-v2")
        );
        assert_eq!(
            cp_manifest
                .as_object()
                .unwrap()
                .get("streamingAbi")
                .and_then(JsonValue::as_str),
            Some("moonwater-stream-v1")
        );
        for (mode, chunk) in [("execute-v2", "0"), ("stream", "13"), ("stream", "65536")] {
            run_node(
                harness,
                &[
                    mode,
                    cp_wasm.to_str().unwrap(),
                    r#"["panel","variants"]"#,
                    &cp_sha,
                    &cp_len,
                    chunk,
                    &format!("panel={}", panel_input.display()),
                    &format!("variants={}", vcf_input.display()),
                ],
            );
        }
    }

    #[test]
    fn phase_e_fused_recipes_match_unfused_reference_and_error_contracts() {
        let tmp = TempDir::new("phase-e-fusion");
        let shared_target_dir = tmp.path().join("shared-target");
        let root = repo_root();

        // 1. Oncology 2-way BAM fan-out with hoisted predicate (`minMapq=20, primaryOnly=true`)
        //    and downstream StageCut (`tumor_alleles -> identity_check`):
        //    `recipes/somatic-panel-tumor-normal-qc.json`.
        let som_recipe =
            std::fs::read_to_string(root.join("recipes/somatic-panel-tumor-normal-qc.json"))
                .unwrap();
        let bam_path = root.join("crates/bam-allele-counts/fixtures/sample.bam");
        let panel_bed = root.join("crates/bam-depth/fixtures/targets.bed");
        let sites_vcf = root.join("crates/bam-allele-counts/fixtures/sites.vcf");
        let mut som_ports = BTreeMap::new();
        som_ports.insert("tumor_alignments".to_string(), bam_path.clone());
        som_ports.insert("normal_alignments".to_string(), bam_path.clone());
        som_ports.insert("panel_targets".to_string(), panel_bed.clone());
        som_ports.insert("fingerprint_sites".to_string(), sites_vcf.clone());

        let som_report = compile_recipe_str(
            &som_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("somatic-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: som_ports,
            },
        )
        .expect("somatic-panel-tumor-normal-qc --fuse must compile and verify bit-for-bit");
        let som_manifest = parse_json(&som_report.manifest_json).unwrap();
        let som_fp = som_manifest
            .as_object()
            .unwrap()
            .get("fusionPlan")
            .and_then(JsonValue::as_object)
            .expect("fusionPlan present in manifest");
        assert_eq!(som_fp.get("fusedKernelCount"), Some(&JsonValue::Int(1)));
        let som_bin = som_report.artifact_path.unwrap();

        // Malformed/truncated BAM error parity on fused somatic binary.
        let trunc_bam = root.join("crates/bam-stats/fixtures/truncated.bam");
        let som_bad = Command::new(&som_bin)
            .args([
                "--input-port",
                &format!("tumor_alignments={}", trunc_bam.display()),
                "--input-port",
                &format!("normal_alignments={}", bam_path.display()),
                "--input-port",
                &format!("panel_targets={}", panel_bed.display()),
                "--input-port",
                &format!("fingerprint_sites={}", sites_vcf.display()),
            ])
            .output()
            .unwrap();
        assert_eq!(
            som_bad.status.code(),
            Some(2),
            "truncated BAM must exit 2 in fused binary; stderr={}",
            String::from_utf8_lossy(&som_bad.stderr)
        );

        // 2. 3-way BAM fan-out (`bam-stats` + `bam-depth` + `bam-allele-counts`, 2 eliminated BGZF decodes):
        //    `recipes/nanopore-multimodal-bam-prep.json`.
        let nano_recipe =
            std::fs::read_to_string(root.join("recipes/nanopore-multimodal-bam-prep.json"))
                .unwrap();
        let genome_file = tmp.path().join("genome.chrom.sizes");
        std::fs::write(&genome_file, "chr1\t200000\nchr2\t200000\n").unwrap();
        let repeats_file = tmp.path().join("repeats.bed");
        std::fs::write(&repeats_file, "chr1\t50000\t60000\n").unwrap();
        let mut nano_ports = BTreeMap::new();
        nano_ports.insert("alignments".to_string(), bam_path.clone());
        nano_ports.insert("genome".to_string(), genome_file);
        nano_ports.insert("repeats".to_string(), repeats_file);
        nano_ports.insert("sites".to_string(), sites_vcf);

        let nano_report = compile_recipe_str(
            &nano_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("nanopore-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: nano_ports,
            },
        )
        .expect("nanopore-multimodal-bam-prep --fuse must compile and verify bit-for-bit");
        let nano_manifest = parse_json(&nano_report.manifest_json).unwrap();
        let nano_fp = nano_manifest
            .as_object()
            .unwrap()
            .get("fusionPlan")
            .and_then(JsonValue::as_object)
            .unwrap();
        assert_eq!(nano_fp.get("fusedKernelCount"), Some(&JsonValue::Int(1)));

        // 3. 4-step FASTQ filter + 3-way fan-out (4 parses -> 1 parse, 0 intermediate serializations):
        //    `recipes/fastq-qc-bundle.json`.
        let fq_recipe = std::fs::read_to_string(root.join("recipes/fastq-qc-bundle.json")).unwrap();
        let fq_input = root.join("crates/seq-filter/fixtures/reads.fq");
        let fq_report = compile_recipe_str(
            &fq_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("fastq-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: Some(fq_input.clone()),
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect("fastq-qc-bundle --fuse must compile and verify bit-for-bit");
        let fq_bin = fq_report.artifact_path.unwrap();

        // Verify `--inspect-intermediates` still retains the unfused reference path.
        let inspect_dir = tmp.path().join("fastq-inspect");
        let fq_inspect = Command::new(&fq_bin)
            .args([
                "--input",
                fq_input.to_str().unwrap(),
                "--inspect-intermediates",
                inspect_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            fq_inspect.status.success(),
            "fused binary --inspect-intermediates failed: {}",
            String::from_utf8_lossy(&fq_inspect.stderr)
        );
        assert!(
            inspect_dir.join("filter.out").exists(),
            "inspect-intermediates must still emit intermediate step `filter.out`"
        );

        // Verify 1T vs 4T chunk-parallel parity across multiple 256 KiB FASTQ chunks.
        let big_fq = tmp.path().join("big_reads.fq");
        let mut big_fq_bytes = Vec::with_capacity(600 * 1024);
        let base_fq = std::fs::read(&fq_input).unwrap();
        while big_fq_bytes.len() < 600 * 1024 {
            big_fq_bytes.extend_from_slice(&base_fq);
        }
        std::fs::write(&big_fq, &big_fq_bytes).unwrap();
        let fq_1t = Command::new(&fq_bin)
            .args(["--input", big_fq.to_str().unwrap(), "--threads", "1"])
            .output()
            .unwrap();
        let fq_4t = Command::new(&fq_bin)
            .args(["--input", big_fq.to_str().unwrap(), "--threads", "4"])
            .output()
            .unwrap();
        assert!(fq_1t.status.success());
        assert!(fq_4t.status.success());
        assert_eq!(
            fq_1t.stdout, fq_4t.stdout,
            "chunk-parallel 4T fused fastq-qc-bundle must match 1T byte-for-byte"
        );

        // Verify malformed FASTQ input produces exit code 2 identically.
        let bad_fq = tmp.path().join("bad.fq");
        std::fs::write(&bad_fq, "@r1\nACGT\n+\nII\n").unwrap();
        let fq_bad = Command::new(&fq_bin)
            .args(["--input", bad_fq.to_str().unwrap()])
            .output()
            .unwrap();
        assert_eq!(fq_bad.status.code(), Some(2));

        // 4. Single-sink fused FASTA pipeline (`recipes/filter-and-stats.json`):
        //    proves direct single-sink JSON output without a fanout bundle wrapper.
        let fas_recipe =
            std::fs::read_to_string(root.join("recipes/filter-and-stats.json")).unwrap();
        let fas_input = root.join("crates/seq-filter/fixtures/contigs.fa");
        compile_recipe_str(
            &fas_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("filter-stats-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: Some(fas_input),
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect("filter-and-stats --fuse must compile and verify bit-for-bit");

        // 5. Phase 2: Parallel BGZF (`--threads 4`) inside fused `BamFanoutKernel`
        //    matches `--threads 1` bit-for-bit on `somatic-panel-tumor-normal-qc`.
        let som_1t = Command::new(&som_bin)
            .args([
                "--input-port",
                &format!("tumor_alignments={}", bam_path.display()),
                "--input-port",
                &format!("normal_alignments={}", bam_path.display()),
                "--input-port",
                &format!("panel_targets={}", panel_bed.display()),
                "--input-port",
                &format!(
                    "fingerprint_sites={}",
                    root.join("crates/bam-allele-counts/fixtures/sites.vcf")
                        .display()
                ),
                "--threads",
                "1",
            ])
            .output()
            .unwrap();
        assert!(som_1t.status.success());
        let som_4t = Command::new(&som_bin)
            .args([
                "--input-port",
                &format!("tumor_alignments={}", bam_path.display()),
                "--input-port",
                &format!("normal_alignments={}", bam_path.display()),
                "--input-port",
                &format!("panel_targets={}", panel_bed.display()),
                "--input-port",
                &format!(
                    "fingerprint_sites={}",
                    root.join("crates/bam-allele-counts/fixtures/sites.vcf")
                        .display()
                ),
                "--threads",
                "4",
            ])
            .output()
            .unwrap();
        assert!(som_4t.status.success());
        assert_eq!(som_1t.stdout, som_4t.stdout);

        // 6. Phase 2: 4-stage fused VCF pipeline (`vcf-normalize -> vcf-filter -> vcf-bed-intersect -> vcf-stats`)
        //    inside dual-sink `recipes/clinical-panel-bam-vcf-qc.json`.
        let cp_bv_recipe =
            std::fs::read_to_string(root.join("recipes/clinical-panel-bam-vcf-qc.json")).unwrap();
        let ref_fa = tmp.path().join("ref.fa");
        std::fs::write(
            &ref_fa,
            ">chr1\nACACACACACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGTACGT\n",
        )
        .unwrap();
        let norm_vcf = tmp.path().join("norm.vcf");
        // Includes a right-padded indel requiring left-alignment + trimming, a low-QUAL record,
        // an off-target SNP, and an on-target PASS SNP.
        std::fs::write(
            &norm_vcf,
            "##fileformat=VCFv4.2\n\
             #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
             chr1\t7\t.\tACACG\tACG\t50\tPASS\t.\n\
             chr1\t12\t.\tT\tC\t10\tPASS\t.\n\
             chr1\t16\t.\tT\tA\t60\tPASS\t.\n\
             chr1\t41\t.\tA\tG\t60\tPASS\t.\n",
        )
        .unwrap();
        let norm_panel = tmp.path().join("norm_panel.bed");
        std::fs::write(&norm_panel, "chr1\t0\t25\nchr1\t5\t20\n").unwrap();
        let mut cp_bv_ports = BTreeMap::new();
        cp_bv_ports.insert("alignments".to_string(), bam_path.clone());
        cp_bv_ports.insert("panel".to_string(), norm_panel.clone());
        cp_bv_ports.insert("variants".to_string(), norm_vcf.clone());
        cp_bv_ports.insert("reference".to_string(), ref_fa.clone());

        let cp_bv_report = compile_recipe_str(
            &cp_bv_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("clinical-bam-vcf-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: cp_bv_ports,
            },
        )
        .expect("clinical-panel-bam-vcf-qc --fuse must compile and verify bit-for-bit");
        let cp_bv_manifest = parse_json(&cp_bv_report.manifest_json).unwrap();
        let cp_bv_fp = cp_bv_manifest
            .as_object()
            .unwrap()
            .get("fusionPlan")
            .and_then(JsonValue::as_object)
            .unwrap();
        assert_eq!(cp_bv_fp.get("fusedKernelCount"), Some(&JsonValue::Int(1)));

        // Verify REF mismatch error parity on fused 4-stage VCF pipeline.
        let bad_ref_vcf = tmp.path().join("bad_ref.vcf");
        std::fs::write(
            &bad_ref_vcf,
            "##fileformat=VCFv4.2\n\
             #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
             chr1\t1\t.\tG\tT\t60\tPASS\t.\n",
        )
        .unwrap();
        let cp_bv_bin = cp_bv_report.artifact_path.unwrap();
        let cp_bv_1t = Command::new(&cp_bv_bin)
            .args([
                "--input-port",
                &format!("alignments={}", bam_path.display()),
                "--input-port",
                &format!("panel={}", norm_panel.display()),
                "--input-port",
                &format!("variants={}", norm_vcf.display()),
                "--input-port",
                &format!("reference={}", ref_fa.display()),
                "--threads",
                "1",
            ])
            .output()
            .unwrap();
        let cp_bv_4t = Command::new(&cp_bv_bin)
            .args([
                "--input-port",
                &format!("alignments={}", bam_path.display()),
                "--input-port",
                &format!("panel={}", norm_panel.display()),
                "--input-port",
                &format!("variants={}", norm_vcf.display()),
                "--input-port",
                &format!("reference={}", ref_fa.display()),
                "--threads",
                "4",
            ])
            .output()
            .unwrap();
        assert!(cp_bv_1t.status.success());
        assert!(cp_bv_4t.status.success());
        assert_eq!(cp_bv_1t.stdout, cp_bv_4t.stdout);

        for threads in ["1", "4"] {
            let cp_bv_bad = Command::new(&cp_bv_bin)
                .args([
                    "--input-port",
                    &format!("alignments={}", bam_path.display()),
                    "--input-port",
                    &format!("panel={}", norm_panel.display()),
                    "--input-port",
                    &format!("variants={}", bad_ref_vcf.display()),
                    "--input-port",
                    &format!("reference={}", ref_fa.display()),
                    "--threads",
                    threads,
                ])
                .output()
                .unwrap();
            assert_eq!(
                cp_bv_bad.status.code(),
                Some(2),
                "REF mismatch must exit 2 in fused 4-stage VCF binary (threads={threads}); stderr={}",
                String::from_utf8_lossy(&cp_bv_bad.stderr)
            );
        }

        // 7. Phase 2: 3-stage fused VCF pipeline (`recipes/clinical-panel-vcf-qc.json`)
        //    + single-input 2-stage fused VCF pipeline (`recipes/vcf-filter-and-stats.json`).
        let cp_vcf_recipe =
            std::fs::read_to_string(root.join("recipes/clinical-panel-vcf-qc.json")).unwrap();
        let vcf_fixture = root.join("crates/vcf-filter/fixtures/sample.vcf");
        let bed_fixture = root.join("crates/bed-merge/fixtures/unsorted.bed");
        let mut cp_vcf_ports = BTreeMap::new();
        cp_vcf_ports.insert("variants".to_string(), vcf_fixture.clone());
        cp_vcf_ports.insert("panel".to_string(), bed_fixture);
        compile_recipe_str(
            &cp_vcf_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("clinical-vcf-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: cp_vcf_ports,
            },
        )
        .expect("clinical-panel-vcf-qc --fuse must compile and verify bit-for-bit");

        let vfs_recipe =
            std::fs::read_to_string(root.join("recipes/vcf-filter-and-stats.json")).unwrap();
        compile_recipe_str(
            &vfs_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("vcf-filter-stats-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir),
                verify_input: Some(vcf_fixture),
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect("vcf-filter-and-stats --fuse must compile and verify bit-for-bit");
    }

    #[test]
    fn phase_e_fusion_hardening_inspect_receipt_edge_errors_and_wasm() {
        let root = repo_root();
        let tmp = TempDir::new("phase-e-hardening");
        let shared_target_dir = tmp.path().join("shared-target");

        // 1. `--inspect-intermediates` fallback + `--receipt` + `verify-receipt` on fused `clinical-panel-vcf-qc`.
        let cp_recipe_path = root.join("recipes/clinical-panel-vcf-qc.json");
        let cp_recipe = std::fs::read_to_string(&cp_recipe_path).unwrap();
        let vcf_fixture = root.join("crates/vcf-filter/fixtures/sample.vcf");
        let bed_fixture = root.join("crates/bed-merge/fixtures/unsorted.bed");
        let cp_report = compile_recipe_str(
            &cp_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("cp-vcf-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect("clinical-panel-vcf-qc --fuse must compile");
        let cp_bin = cp_report.artifact_path.unwrap();
        let cp_out_fused = tmp.path().join("cp.fused.out");
        let cp_receipt = tmp.path().join("cp.fused.receipt.json");
        let run_fused = Command::new(&cp_bin)
            .args([
                "--input-port",
                &format!("variants={}", vcf_fixture.display()),
                "--input-port",
                &format!("panel={}", bed_fixture.display()),
                "--output",
                cp_out_fused.to_str().unwrap(),
                "--receipt",
                cp_receipt.to_str().unwrap(),
                "--threads",
                "4",
            ])
            .output()
            .unwrap();
        assert!(
            run_fused.status.success(),
            "fused clinical-panel-vcf-qc failed: {}",
            String::from_utf8_lossy(&run_fused.stderr)
        );
        let verify_fused = moonwater_bin()
            .args([
                "verify-receipt",
                cp_receipt.to_str().unwrap(),
                "--recipe",
                cp_recipe_path.to_str().unwrap(),
                "--input-port",
                &format!("variants={}", vcf_fixture.display()),
                "--input-port",
                &format!("panel={}", bed_fixture.display()),
                "--output",
                cp_out_fused.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            verify_fused.status.success(),
            "verify-receipt failed on fused binary:\n{}",
            String::from_utf8_lossy(&verify_fused.stderr)
        );

        let cp_out_inspect = tmp.path().join("cp.inspect.out");
        let cp_inspect_dir = tmp.path().join("cp-inspect");
        let run_inspect = Command::new(&cp_bin)
            .args([
                "--input-port",
                &format!("variants={}", vcf_fixture.display()),
                "--input-port",
                &format!("panel={}", bed_fixture.display()),
                "--output",
                cp_out_inspect.to_str().unwrap(),
                "--inspect-intermediates",
                cp_inspect_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            run_inspect.status.success(),
            "fused binary with --inspect-intermediates must fall back cleanly: {}",
            String::from_utf8_lossy(&run_inspect.stderr)
        );
        assert_eq!(
            std::fs::read(&cp_out_fused).unwrap(),
            std::fs::read(&cp_out_inspect).unwrap(),
            "fused and --inspect-intermediates fallback outputs must match byte-for-byte"
        );
        for step_id in ["filter_vcf", "merge_panel", "intersect", "stats"] {
            assert!(
                cp_inspect_dir.join(format!("{step_id}.out")).is_file(),
                "missing inspected intermediate `{step_id}.out`"
            );
        }

        // 2. `vcf-normalize(refMismatchPolicy="skip") -> vcf-filter -> vcf-stats`:
        //    verifies sequential fallback guard preserves exact skipped counts and post-skip error `record` index.
        let skip_recipe = r#"{
  "ref": { "id": "moonwater.test-norm-skip-filter-stats", "version": "1.0.0" },
  "name": "Test normalize(skip) -> filter -> stats",
  "summary": "Tests Phase E runtime sequential fallback when vcf-normalize can drop records.",
  "maturity": "experimental",
  "inputs": [
    { "name": "variants", "toStep": "norm", "toPort": "variants" },
    { "name": "reference", "toStep": "norm", "toPort": "reference" }
  ],
  "steps": [
    { "id": "norm", "tool": { "id": "moonwater.vcf-normalize", "version": "1.0.0" }, "config": { "chromMismatchPolicy": "reject", "refMismatchPolicy": "skip" } },
    { "id": "filt", "tool": { "id": "moonwater.vcf-filter", "version": "1.0.0" }, "config": { "biallelicOnly": true, "chrom": "", "minQual": 30, "missingQualPolicy": "drop", "passOnly": true, "variantType": "all" } },
    { "id": "stats", "tool": { "id": "moonwater.vcf-stats", "version": "1.0.0" }, "config": {} }
  ],
  "edges": [
    { "fromStep": "norm", "fromPort": "normalized", "toStep": "filt", "toPort": "variants" },
    { "fromStep": "filt", "fromPort": "filtered", "toStep": "stats", "toPort": "variants" }
  ],
  "composition": "compatible",
  "compositionReason": "All edges share bytes v1 with semantic.variants.plain-text-vcf4.",
  "scientificValidation": "not-provided"
}"#;
        let ref_fa = tmp.path().join("hardening_ref.fa");
        std::fs::write(&ref_fa, ">chr1\nACGTACGTACGTACGTACGT\n").unwrap();
        let skip_valid_vcf = tmp.path().join("skip_valid.vcf");
        // Row 0 has REF mismatch (G vs A at pos 1 -> skipped); Row 1 matches (C at pos 2 -> kept).
        std::fs::write(
            &skip_valid_vcf,
            "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
             chr1\t1\t.\tG\tT\t60\tPASS\t.\n\
             chr1\t2\t.\tC\tT\t60\tPASS\t.\n",
        )
        .unwrap();
        let mut skip_ports = BTreeMap::new();
        skip_ports.insert("variants".to_string(), skip_valid_vcf.clone());
        skip_ports.insert("reference".to_string(), ref_fa.clone());
        let skip_report = compile_recipe_str(
            skip_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("norm-skip-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: skip_ports,
            },
        )
        .expect("norm(skip)->filter->stats --fuse must compile and verify bit-for-bit");
        let skip_bin = skip_report.artifact_path.unwrap();

        // Row 0 skipped by norm; Row 1 has invalid QUAL -> vcf-filter must report record 0 (post-skip) under both 1T & 4T.
        let skip_bad_qual = tmp.path().join("skip_bad_qual.vcf");
        std::fs::write(
            &skip_bad_qual,
            "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
             chr1\t1\t.\tG\tT\t60\tPASS\t.\n\
             chr1\t2\t.\tC\tT\tnotanum\tPASS\t.\n",
        )
        .unwrap();
        for threads in ["1", "4"] {
            let out = Command::new(&skip_bin)
                .args([
                    "--input-port",
                    &format!("variants={}", skip_bad_qual.display()),
                    "--input-port",
                    &format!("reference={}", ref_fa.display()),
                    "--threads",
                    threads,
                ])
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(2));
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("(record 0)"),
                "expected post-skip record 0 in stderr (threads={threads}): {stderr}"
            );
        }

        // 3. `UnknownChrom` vs `ChromNamingMismatch` precedence in 4T chunk-parallel `VcfPipelineKernel`.
        let norm_reject_recipe = skip_recipe.replace(
            "\"refMismatchPolicy\": \"skip\"",
            "\"refMismatchPolicy\": \"reject\"",
        );
        let norm_reject_report = compile_recipe_str(
            &norm_reject_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("norm-reject-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect("norm(reject)->filter->stats --fuse must compile");
        let norm_reject_bin = norm_reject_report.artifact_path.unwrap();

        // Case A: no prior exact chrom match -> `1` vs `chr1` must trigger `chrom_naming_mismatch`.
        let vcf_mismatch_only = tmp.path().join("chrom_mismatch_only.vcf");
        std::fs::write(
            &vcf_mismatch_only,
            "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
             1\t1\t.\tA\tG\t60\tPASS\t.\n",
        )
        .unwrap();
        // Case B: exact match on record 0 (`chr1`), then `1` on record 1 -> must report `unknown_chrom`.
        let vcf_exact_then_unknown = tmp.path().join("exact_then_unknown.vcf");
        std::fs::write(
            &vcf_exact_then_unknown,
            "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
             chr1\t1\t.\tA\tG\t60\tPASS\t.\n\
             1\t1\t.\tA\tG\t60\tPASS\t.\n",
        )
        .unwrap();
        for threads in ["1", "4"] {
            let res_a = Command::new(&norm_reject_bin)
                .args([
                    "--input-port",
                    &format!("variants={}", vcf_mismatch_only.display()),
                    "--input-port",
                    &format!("reference={}", ref_fa.display()),
                    "--threads",
                    threads,
                ])
                .output()
                .unwrap();
            assert_eq!(res_a.status.code(), Some(2));
            let err_a = String::from_utf8_lossy(&res_a.stderr);
            assert!(
                err_a.contains("\"kind\":\"chrom_naming_mismatch\""),
                "expected chrom_naming_mismatch (threads={threads}): {err_a}"
            );

            let res_b = Command::new(&norm_reject_bin)
                .args([
                    "--input-port",
                    &format!("variants={}", vcf_exact_then_unknown.display()),
                    "--input-port",
                    &format!("reference={}", ref_fa.display()),
                    "--threads",
                    threads,
                ])
                .output()
                .unwrap();
            assert_eq!(res_b.status.code(), Some(2));
            let err_b = String::from_utf8_lossy(&res_b.stderr);
            assert!(
                err_b.contains("\"kind\":\"unknown_chrom\""),
                "expected unknown_chrom after prior exact match (threads={threads}): {err_b}"
            );
        }

        // 4. `vcf-bed-intersect(mode="exclude", chromMismatchPolicy="reject") -> vcf-stats` parity + zero-byte leak.
        let excl_recipe = r#"{
  "ref": { "id": "moonwater.test-intersect-exclude-stats", "version": "1.0.0" },
  "name": "Test intersect(exclude, reject) -> stats",
  "summary": "Tests Phase E deferred chromMismatchPolicy in exclude mode.",
  "maturity": "experimental",
  "inputs": [
    { "name": "variants", "toStep": "intersect", "toPort": "variants" },
    { "name": "regions", "toStep": "intersect", "toPort": "regions" }
  ],
  "steps": [
    { "id": "intersect", "tool": { "id": "moonwater.vcf-bed-intersect", "version": "1.0.0" }, "config": { "chromMismatchPolicy": "reject", "mode": "exclude" } },
    { "id": "stats", "tool": { "id": "moonwater.vcf-stats", "version": "1.0.0" }, "config": {} }
  ],
  "edges": [
    { "fromStep": "intersect", "fromPort": "filtered", "toStep": "stats", "toPort": "variants" }
  ],
  "composition": "compatible",
  "compositionReason": "intersect.filtered -> stats.variants share bytes v1 with semantic.variants.plain-text-vcf4.",
  "scientificValidation": "not-provided"
}"#;
        let excl_bed = tmp.path().join("excl.bed");
        std::fs::write(&excl_bed, "chr1\t0\t5\n").unwrap();
        let excl_ok_vcf = tmp.path().join("excl_ok.vcf");
        std::fs::write(
            &excl_ok_vcf,
            "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
             chr1\t2\t.\tA\tG\t60\tPASS\t.\n\
             chr1\t10\t.\tC\tT\t60\tPASS\t.\n",
        )
        .unwrap();
        let mut excl_ports = BTreeMap::new();
        excl_ports.insert("variants".to_string(), excl_ok_vcf);
        excl_ports.insert("regions".to_string(), excl_bed.clone());
        let excl_report = compile_recipe_str(
            excl_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("excl-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: excl_ports,
            },
        )
        .expect("intersect(exclude, reject)->stats --fuse must compile and verify bit-for-bit");
        let excl_bin = excl_report.artifact_path.unwrap();
        for threads in ["1", "4"] {
            let res_bad = Command::new(&excl_bin)
                .args([
                    "--input-port",
                    &format!("variants={}", vcf_mismatch_only.display()),
                    "--input-port",
                    &format!("regions={}", excl_bed.display()),
                    "--threads",
                    threads,
                ])
                .output()
                .unwrap();
            assert_eq!(res_bad.status.code(), Some(2));
            assert!(
                res_bad.stdout.is_empty(),
                "chrom_naming_mismatch in exclude mode must leak 0 stdout bytes"
            );
            let err_s = String::from_utf8_lossy(&res_bad.stderr);
            assert!(
                err_s.contains("\"kind\":\"chrom_naming_mismatch\""),
                "expected chrom_naming_mismatch in exclude mode (threads={threads}): {err_s}"
            );
        }

        // 5. `--target wasm32-unknown-unknown --fuse` compiles with 0 host imports & full ABI exports.
        let vfs_recipe =
            std::fs::read_to_string(root.join("recipes/vcf-filter-and-stats.json")).unwrap();
        let wasm_browser_report = compile_recipe_str(
            &vfs_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("vfs-wasm-browser-fused"),
                target: CompileTarget::Wasm32UnknownUnknown,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect("vcf-filter-and-stats --target wasm32-unknown-unknown --fuse must compile");
        let wasm_bytes = std::fs::read(wasm_browser_report.artifact_path.unwrap()).unwrap();
        let (import_count, exports) = parse_wasm_imports_and_exports(&wasm_bytes);
        assert_eq!(
            import_count, 0,
            "fused browser WASM module must have 0 host imports"
        );
        for sym in ["mw_abi_version", "mw_execute", "mw_stream_abi_version"] {
            assert!(
                exports.iter().any(|e| e == sym),
                "missing expected ABI export `{sym}` in fused browser WASM"
            );
        }

        // 6. `--target wasm32-wasip1 --fuse` compiles cleanly (and executes bit-for-bit identical to native when `node` is available).
        let wasi_report = compile_recipe_str(
            &vfs_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("vfs-wasi-fused"),
                target: CompileTarget::Wasm32Wasip1,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect("vcf-filter-and-stats --target wasm32-wasip1 --fuse must compile");
        let wasi_path = wasi_report.artifact_path.unwrap();
        assert!(wasi_path.is_file());

        let native_vfs = compile_recipe_str(
            &vfs_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("vfs-native-fused"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        let native_out = Command::new(native_vfs.artifact_path.unwrap())
            .args(["--input", vcf_fixture.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(native_out.status.success());

        if Command::new("node").arg("--version").output().is_ok() {
            let fixture_dir = vcf_fixture.parent().unwrap();
            let wasi_out_file = tmp.path().join("wasi_vfs.out");
            let runner_js = r#"
import { readFile } from 'node:fs/promises';
import { openSync, closeSync } from 'node:fs';
import { WASI } from 'node:wasi';
const [,, wasmPath, preopenDir, inFile, outFile] = process.argv;
const outFd = openSync(outFile, 'w');
const wasi = new WASI({
  version: 'preview1',
  args: ['recipe.wasm', '--input', inFile],
  env: {},
  preopens: { [preopenDir]: preopenDir },
  stdout: outFd,
  returnOnExit: true,
});
const raw = await readFile(wasmPath);
const mod = await WebAssembly.compile(raw);
const wrapped = Object.fromEntries(
  Object.entries(wasi.getImportObject()).map(([ns, entries]) => [
    ns,
    Object.fromEntries(Object.entries(entries).map(([k, v]) => [k, typeof v === 'function' ? (...a) => v(...a) : v])),
  ])
);
const inst = await WebAssembly.instantiate(mod, wrapped);
const code = wasi.start(inst) ?? 0;
closeSync(outFd);
process.exit(code);
"#;
            let runner_path = tmp.path().join("run_wasi.mjs");
            std::fs::write(&runner_path, runner_js).unwrap();
            let wasi_run = Command::new("node")
                .args([
                    runner_path.to_str().unwrap(),
                    wasi_path.to_str().unwrap(),
                    fixture_dir.to_str().unwrap(),
                    vcf_fixture.to_str().unwrap(),
                    wasi_out_file.to_str().unwrap(),
                ])
                .output()
                .unwrap();
            assert!(
                wasi_run.status.success(),
                "fused wasm32-wasip1 execution failed: {}",
                String::from_utf8_lossy(&wasi_run.stderr)
            );
            assert_eq!(
                std::fs::read(&wasi_out_file).unwrap(),
                native_out.stdout,
                "fused wasm32-wasip1 output must match native fused output byte-for-byte"
            );
        }
    }

    #[test]
    fn phase_e4_stream_fusion_default_fuse_and_opt_level_3() {
        let root = repo_root();
        let tmp = TempDir::new("phase-e4-stream-fusion");
        let shared_target_dir = root.join("target");

        // 1. CLI default (`--fuse` omitted) fuses by default AND emits `opt-level = 3` for WASM.
        let vfs_recipe_path = root.join("recipes/vcf-filter-and-stats.json");
        let default_out = tmp.path().join("cli-default-fused");
        assert_eq!(
            cmd_compile_recipe(&[
                vfs_recipe_path.to_str().unwrap().to_string(),
                "--out".to_string(),
                default_out.to_str().unwrap().to_string(),
                "--target".to_string(),
                "wasm32-unknown-unknown".to_string(),
                "--emit-only".to_string(),
            ])
            .expect("default cmd_compile_recipe must succeed"),
            std::process::ExitCode::SUCCESS
        );
        let default_manifest = parse_json(
            &std::fs::read_to_string(default_out.join("COMPILED_RECIPE_MANIFEST.json")).unwrap(),
        )
        .unwrap();
        let default_fp = default_manifest
            .as_object()
            .unwrap()
            .get("fusionPlan")
            .and_then(JsonValue::as_object)
            .expect("CLI default must include fusionPlan (fuse=true)");
        assert_eq!(default_fp.get("fusedKernelCount"), Some(&JsonValue::Int(1)));
        let default_cargo = std::fs::read_to_string(default_out.join("Cargo.toml")).unwrap();
        assert!(
            default_cargo.contains("opt-level = 3"),
            "wasm32 workspace Cargo.toml must use opt-level = 3 (Issue #140 Option A)"
        );
        assert!(
            !default_cargo.contains("opt-level = \"z\""),
            "wasm32 workspace Cargo.toml must not use opt-level = \"z\""
        );

        // 2. CLI `--no-fuse` disables fusion while preserving `opt-level = 3`.
        let no_fuse_out = tmp.path().join("cli-no-fuse");
        assert_eq!(
            cmd_compile_recipe(&[
                vfs_recipe_path.to_str().unwrap().to_string(),
                "--out".to_string(),
                no_fuse_out.to_str().unwrap().to_string(),
                "--target".to_string(),
                "wasm32-unknown-unknown".to_string(),
                "--no-fuse".to_string(),
                "--emit-only".to_string(),
            ])
            .expect("--no-fuse cmd_compile_recipe must succeed"),
            std::process::ExitCode::SUCCESS
        );
        let no_fuse_manifest = parse_json(
            &std::fs::read_to_string(no_fuse_out.join("COMPILED_RECIPE_MANIFEST.json")).unwrap(),
        )
        .unwrap();
        assert!(
            no_fuse_manifest
                .as_object()
                .unwrap()
                .get("fusionPlan")
                .is_none(),
            "--no-fuse must omit fusionPlan"
        );
        let no_fuse_cargo = std::fs::read_to_string(no_fuse_out.join("Cargo.toml")).unwrap();
        assert!(no_fuse_cargo.contains("opt-level = 3"));

        // 3. Compile fused browser WASMs (`wasm32-unknown-unknown`) covering all 3 fused
        //    stream kernel families: SeqFilterFanout, VcfPipeline (with PushVcfDecoder + StageCut),
        //    and BamFanout (with hoisted predicate + duplicate external BAM port bindings + StageCut).
        let stream_harness = r#"
const fs = require('node:fs');
const assert = require('node:assert/strict');

const [wasmPath, expectedPath, chunkSizeStr, ...portSpecs] = process.argv.slice(1);
const raw = fs.readFileSync(wasmPath);
const mod = new WebAssembly.Module(raw);
assert.equal(WebAssembly.Module.imports(mod).length, 0, 'fused stream WASM must have 0 host imports');
const inst = new WebAssembly.Instance(mod, {});
const ex = inst.exports;
const mem = ex.memory;

function allocWrite(bytes) {
  if (bytes.length === 0) return { ptr: 1, len: 0 };
  const ptr = ex.mw_alloc(bytes.length);
  assert.notEqual(ptr, 0, 'mw_alloc failed');
  new Uint8Array(mem.buffer, ptr, bytes.length).set(bytes);
  return { ptr, len: bytes.length };
}
function freeBuf(b) {
  if (b.len > 0) ex.mw_dealloc(b.ptr, b.len);
}
function readOut() {
  const ptr = ex.mw_output_ptr();
  const len = ex.mw_output_len();
  if (len === 0) return Buffer.alloc(0);
  return Buffer.from(new Uint8Array(mem.buffer, ptr, len));
}

assert.equal(ex.mw_stream_abi_version(), 1);
assert.equal(ex.mw_stream_port_order(), 0);
const pushOrder = JSON.parse(readOut().toString('utf8'));
const portMap = new Map();
for (const spec of portSpecs) {
  const idx = spec.indexOf('=');
  portMap.set(spec.slice(0, idx), spec.slice(idx + 1));
}
assert.equal(pushOrder.length, portMap.size, 'port count mismatch with mw_stream_port_order');
const chunkSize = Number(chunkSizeStr);

// Multi-port recipes enforce declared STREAM_PORT_ORDER (fail closed with STATUS_CONFIG=3).
if (pushOrder.length >= 2) {
  const cfg = allocWrite(Buffer.from('{}'));
  const meta = allocWrite(Buffer.from('{}'));
  assert.equal(ex.mw_stream_begin(cfg.ptr, cfg.len, meta.ptr, meta.len), 0);
  freeBuf(cfg);
  freeBuf(meta);
  const wrongPort = allocWrite(Buffer.from(pushOrder[pushOrder.length - 1], 'utf8'));
  const oneByte = allocWrite(Buffer.from('x'));
  assert.equal(ex.mw_stream_push(wrongPort.ptr, wrongPort.len, oneByte.ptr, oneByte.len), 3);
  freeBuf(wrongPort);
  freeBuf(oneByte);
}

const cfg = allocWrite(Buffer.from('{}'));
const meta = allocWrite(Buffer.from('{}'));
const stBegin = ex.mw_stream_begin(cfg.ptr, cfg.len, meta.ptr, meta.len);
freeBuf(cfg);
freeBuf(meta);
assert.equal(stBegin, 0, 'mw_stream_begin failed: ' + readOut().toString('utf8'));

const chunks = [];
for (const port of pushOrder) {
  const data = fs.readFileSync(portMap.get(port));
  const portBuf = allocWrite(Buffer.from(port, 'utf8'));
  for (let off = 0; off < data.length; off += chunkSize) {
    const slice = data.subarray(off, Math.min(off + chunkSize, data.length));
    const cBuf = allocWrite(slice);
    const st = ex.mw_stream_push(portBuf.ptr, portBuf.len, cBuf.ptr, cBuf.len);
    freeBuf(cBuf);
    assert.equal(st, 0, 'mw_stream_push failed on ' + port + ': ' + readOut().toString('utf8'));
    const out = readOut();
    if (out.length > 0) chunks.push(out);
  }
  const stEnd = ex.mw_stream_end_port(portBuf.ptr, portBuf.len);
  freeBuf(portBuf);
  assert.equal(stEnd, 0, 'mw_stream_end_port failed on ' + port + ': ' + readOut().toString('utf8'));
  const endOut = readOut();
  if (endOut.length > 0) chunks.push(endOut);
}
const stFin = ex.mw_stream_finish();
assert.equal(stFin, 0, 'mw_stream_finish failed: ' + readOut().toString('utf8'));
const finOut = readOut();
if (finOut.length > 0) chunks.push(finOut);

const actual = Buffer.concat(chunks);
const expected = fs.readFileSync(expectedPath);
assert.equal(
  Buffer.compare(actual, expected),
  0,
  `fused stream output mismatch (actual=${actual.length}B vs expected=${expected.length}B)\nactual=${actual.toString('utf8').slice(0, 400)}\nexpected=${expected.toString('utf8').slice(0, 400)}`
);
"#;

        let has_node = Command::new("node").arg("--version").output().is_ok();
        let run_stream_check = |wasm_path: &std::path::Path,
                                expected_path: &std::path::Path,
                                chunk_size: usize,
                                port_specs: &[String]| {
            if !has_node {
                return;
            }
            let mut cmd = Command::new("node");
            cmd.arg("-e")
                .arg(stream_harness)
                .arg(wasm_path)
                .arg(expected_path)
                .arg(chunk_size.to_string());
            for spec in port_specs {
                cmd.arg(spec);
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "fused stream node check failed ({}):\nstdout={}\nstderr={}",
                wasm_path.display(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // 3a. SeqFilterFanout: `recipes/fastq-qc-bundle.json`
        let fq_recipe_path = root.join("recipes/fastq-qc-bundle.json");
        let fq_recipe = std::fs::read_to_string(&fq_recipe_path).unwrap();
        let fq_fixture = root.join("crates/seq-filter/fixtures/reads.fq");
        let fq_report = compile_recipe_str(
            &fq_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("stream-fastq-qc-bundle"),
                target: CompileTarget::Wasm32UnknownUnknown,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect("fastq-qc-bundle fused browser WASM must compile");
        let fq_wasm = fq_report.artifact_path.unwrap();
        let (fq_imports, _) = parse_wasm_imports_and_exports(&std::fs::read(&fq_wasm).unwrap());
        assert_eq!(fq_imports, 0);
        let fq_expected = tmp.path().join("fq_expected.json");
        let fq_cli = moonwater_bin()
            .args([
                "run-recipe",
                fq_recipe_path.to_str().unwrap(),
                "--input",
                fq_fixture.to_str().unwrap(),
                "--output",
                fq_expected.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(fq_cli.status.success());
        run_stream_check(
            &fq_wasm,
            &fq_expected,
            13,
            &[format!("sequences={}", fq_fixture.display())],
        );

        // 3b. VcfPipeline + PushVcfDecoder + upstream bed-merge StageCut: `recipes/clinical-panel-vcf-qc.json`
        let cp_recipe_path = root.join("recipes/clinical-panel-vcf-qc.json");
        let cp_recipe = std::fs::read_to_string(&cp_recipe_path).unwrap();
        let vcf_fixture = root.join("crates/vcf-filter/fixtures/sample.vcf");
        let bed_fixture = root.join("crates/bed-merge/fixtures/unsorted.bed");
        let cp_report = compile_recipe_str(
            &cp_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("stream-clinical-vcf"),
                target: CompileTarget::Wasm32UnknownUnknown,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect("clinical-panel-vcf-qc fused browser WASM must compile");
        let cp_wasm = cp_report.artifact_path.unwrap();
        let (cp_imports, _) = parse_wasm_imports_and_exports(&std::fs::read(&cp_wasm).unwrap());
        assert_eq!(cp_imports, 0);
        let cp_expected = tmp.path().join("cp_expected.json");
        let cp_cli = moonwater_bin()
            .args([
                "run-recipe",
                cp_recipe_path.to_str().unwrap(),
                "--input-port",
                &format!("variants={}", vcf_fixture.display()),
                "--input-port",
                &format!("panel={}", bed_fixture.display()),
                "--output",
                cp_expected.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(cp_cli.status.success());
        run_stream_check(
            &cp_wasm,
            &cp_expected,
            13,
            &[
                format!("variants={}", vcf_fixture.display()),
                format!("panel={}", bed_fixture.display()),
            ],
        );

        // 3c. BamFanout + hoisted predicate + duplicate external BAM port bindings + StageCut:
        //     `recipes/somatic-panel-tumor-normal-qc.json`
        let som_recipe_path = root.join("recipes/somatic-panel-tumor-normal-qc.json");
        let som_recipe = std::fs::read_to_string(&som_recipe_path).unwrap();
        let bam_fixture = root.join("crates/bam-allele-counts/fixtures/sample.bam");
        let panel_bed = root.join("crates/bam-depth/fixtures/targets.bed");
        let sites_vcf = root.join("crates/bam-allele-counts/fixtures/sites.vcf");
        let som_report = compile_recipe_str(
            &som_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("stream-somatic-panel"),
                target: CompileTarget::Wasm32UnknownUnknown,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect("somatic-panel-tumor-normal-qc fused browser WASM must compile");
        let som_wasm = som_report.artifact_path.unwrap();
        let (som_imports, _) = parse_wasm_imports_and_exports(&std::fs::read(&som_wasm).unwrap());
        assert_eq!(som_imports, 0);
        let som_expected = tmp.path().join("som_expected.json");
        let som_cli = moonwater_bin()
            .args([
                "run-recipe",
                som_recipe_path.to_str().unwrap(),
                "--input-port",
                &format!("tumor_alignments={}", bam_fixture.display()),
                "--input-port",
                &format!("normal_alignments={}", bam_fixture.display()),
                "--input-port",
                &format!("panel_targets={}", panel_bed.display()),
                "--input-port",
                &format!("fingerprint_sites={}", sites_vcf.display()),
                "--output",
                som_expected.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(som_cli.status.success());
        run_stream_check(
            &som_wasm,
            &som_expected,
            13,
            &[
                format!("tumor_alignments={}", bam_fixture.display()),
                format!("normal_alignments={}", bam_fixture.display()),
                format!("panel_targets={}", panel_bed.display()),
                format!("fingerprint_sites={}", sites_vcf.display()),
            ],
        );
    }

    #[test]
    fn compile_recipe_rejects_variadic_legacy_and_explicit_recipes() {
        let tmp = TempDir::new("variadic-reject");
        let root = repo_root();

        let explicit_recipe =
            std::fs::read_to_string(root.join("recipes/bam-cat-and-index.json")).unwrap();
        let explicit_err = compile_recipe_str(
            &explicit_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("explicit-bam-cat"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: true,
                offline: true,
                force: false,
                fuse: false,
                target_dir: None,
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect_err("explicit variadic recipe must be rejected");
        assert_eq!(explicit_err.kind, "unsupported_topology");
        assert_eq!(explicit_err.exit_code, 3);

        let legacy_bam_cat = r#"{
            "ref": {"id": "test.legacy-bam-cat", "version": "0.1.0"},
            "steps": [
                {
                    "id": "s0",
                    "tool": {"id": "moonwater.bam-cat", "version": "1.0.0"},
                    "config": {
                        "compressionLevel": 6,
                        "headerPolicy": "strict",
                        "requireBgzfEof": false,
                        "verifyBlocks": false
                    }
                }
            ],
            "edges": [],
            "scientificValidation": "not-provided"
        }"#;
        check_recipe(legacy_bam_cat).unwrap();
        let legacy_err = compile_recipe_str(
            legacy_bam_cat,
            &CompileOptions {
                out_dir: tmp.path().join("legacy-bam-cat"),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: true,
                offline: true,
                force: false,
                fuse: false,
                target_dir: None,
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect_err("legacy single-step variadic recipe must be rejected");
        assert_eq!(legacy_err.kind, "unsupported_topology");
        assert_eq!(legacy_err.exit_code, 3);

        let vcf_concat_recipe = r#"{
            "ref": {"id": "test.legacy-vcf-concat", "version": "0.1.0"},
            "steps": [
                {
                    "id": "s0",
                    "tool": {"id": "moonwater.vcf-concat", "version": "0.1.0"},
                    "config": {
                        "allowDuplicatePositions": true,
                        "allowOverlaps": false,
                        "headerPolicy": "strict"
                    }
                }
            ],
            "edges": [],
            "scientificValidation": "not-provided"
        }"#;
        check_recipe(vcf_concat_recipe).unwrap();
        let vcf_concat_out = tmp.path().join("legacy-vcf-concat");
        let vcf_concat_err = compile_recipe_str(
            vcf_concat_recipe,
            &CompileOptions {
                out_dir: vcf_concat_out.clone(),
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: true,
                offline: true,
                force: false,
                fuse: false,
                target_dir: None,
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .expect_err("variadic vcf-concat recipe must be rejected");
        assert_eq!(vcf_concat_err.kind, "unsupported_topology");
        assert_eq!(vcf_concat_err.exit_code, 3);
        assert!(
            !vcf_concat_out.exists()
                || std::fs::read_dir(&vcf_concat_out).unwrap().next().is_none(),
            "no files should be created on rejected vcf-concat recipe"
        );

        let cyclic_recipe = r#"{
            "ref": {"id": "test.cyclic", "version": "0.1.0"},
            "steps": [
                {
                    "id": "a",
                    "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"},
                    "config": {"format": "fasta", "lineWidth": 0, "maxLength": 1000, "maxNBases": 1000, "minLength": 1}
                },
                {
                    "id": "b",
                    "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"},
                    "config": {"format": "fasta", "lineWidth": 0, "maxLength": 1000, "maxNBases": 1000, "minLength": 1}
                }
            ],
            "edges": [
                {"fromStep": "a", "fromPort": "filtered", "toStep": "b", "toPort": "sequences"},
                {"fromStep": "b", "fromPort": "filtered", "toStep": "a", "toPort": "sequences"}
            ],
            "scientificValidation": "not-provided"
        }"#;
        let unknown_tool_recipe = r#"{
            "ref": {"id": "test.unknown-tool", "version": "0.1.0"},
            "steps": [
                {
                    "id": "s0",
                    "tool": {"id": "moonwater.does-not-exist", "version": "9.9.9"},
                    "config": {}
                }
            ],
            "edges": [],
            "scientificValidation": "not-provided"
        }"#;
        for (label, bad_recipe) in [
            ("invalid-json", "{not valid json"),
            ("cyclic-recipe", cyclic_recipe),
            ("unknown-tool", unknown_tool_recipe),
        ] {
            let out_dir = tmp.path().join(label);
            let err = compile_recipe_str(
                bad_recipe,
                &CompileOptions {
                    out_dir: out_dir.clone(),
                    target: CompileTarget::Native,
                    profile: CompileProfile::Dev,
                    emit_only: true,
                    offline: true,
                    force: false,
                    fuse: false,
                    target_dir: None,
                    verify_input: None,
                    verify_input_ports: BTreeMap::new(),
                },
            )
            .expect_err(&format!("{label} must be rejected"));
            assert_eq!(
                err.exit_code, 3,
                "expected exit_code 3 for {label}, got {} ({}: {})",
                err.exit_code, err.kind, err.message
            );
            assert!(
                !out_dir.exists() || std::fs::read_dir(&out_dir).unwrap().next().is_none(),
                "no files should be created on rejected {label}"
            );
        }
    }

    #[test]
    fn fused_vcf_pipeline_matches_unfused_post_filter_error_line_and_record_1t_and_4t() {
        let tmp = TempDir::new("vcf-post-filter-parity");
        let shared_target_dir = tmp.path().join("shared-target");

        let recipe = r#"{
            "ref": {"id": "test.vcf-filter-norm-stats", "version": "0.1.0"},
            "inputs": [
                {"name": "variants", "toStep": "filt", "toPort": "variants"},
                {"name": "reference", "toStep": "norm", "toPort": "reference"}
            ],
            "steps": [
                {
                    "id": "filt",
                    "tool": {"id": "moonwater.vcf-filter", "version": "1.0.0"},
                    "config": {
                        "biallelicOnly": false,
                        "chrom": "",
                        "minQual": 20,
                        "missingQualPolicy": "drop",
                        "passOnly": true,
                        "variantType": "all"
                    }
                },
                {
                    "id": "norm",
                    "tool": {"id": "moonwater.vcf-normalize", "version": "1.0.0"},
                    "config": {
                        "chromMismatchPolicy": "reject",
                        "refMismatchPolicy": "reject"
                    }
                },
                {
                    "id": "stats",
                    "tool": {"id": "moonwater.vcf-stats", "version": "1.0.0"},
                    "config": {}
                }
            ],
            "edges": [
                {"fromStep": "filt", "fromPort": "filtered", "toStep": "norm", "toPort": "variants"},
                {"fromStep": "norm", "fromPort": "normalized", "toStep": "stats", "toPort": "variants"}
            ],
            "scientificValidation": "not-provided"
        }"#;
        check_recipe(recipe).unwrap();

        let ref_fa = tmp.path().join("ref.fa");
        let seq = "ACGT".repeat(4000);
        std::fs::write(&ref_fa, format!(">chr1\n{seq}\n")).unwrap();

        // Build >300 KiB VCF so 4T parallel chunking activates (256 KiB chunk boundary).
        let mut vcf = String::from(
            "##fileformat=VCFv4.2\n##contig=<ID=chr1,length=16000>\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        );
        let pad_info = "NOTE=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let mut i = 0usize;
        while vcf.len() < 300 * 1024 {
            let pos = (i % 15000) + 1;
            let ref_base = seq.as_bytes()[pos - 1] as char;
            let alt_base = if ref_base == 'A' { 'G' } else { 'A' };
            // Drop every third record so post-filter (line, record) diverges sharply from input.
            let (qual, flt) = if i.is_multiple_of(3) {
                ("5", "LowQual")
            } else {
                ("50", "PASS")
            };
            vcf.push_str(&format!(
                "chr1\t{pos}\t.\t{ref_base}\t{alt_base}\t{qual}\t{flt}\t{pad_info}\n"
            ));
            i += 1;
        }
        // Append a deliberate REF mismatch in a later parallel chunk.
        let bad_pos = 100usize;
        let actual_base = seq.as_bytes()[bad_pos - 1] as char;
        let wrong_ref = if actual_base == 'A' { 'C' } else { 'A' };
        vcf.push_str(&format!(
            "chr1\t{bad_pos}\t.\t{wrong_ref}\tG\t50\tPASS\t{pad_info}\n"
        ));
        let vcf_path = tmp.path().join("big.vcf");
        std::fs::write(&vcf_path, vcf.as_bytes()).unwrap();

        let fused_ws = tmp.path().join("fused-ws");
        let unfused_ws = tmp.path().join("unfused-ws");
        let fused_report = compile_recipe_str(
            recipe,
            &CompileOptions {
                out_dir: fused_ws,
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();
        let unfused_report = compile_recipe_str(
            recipe,
            &CompileOptions {
                out_dir: unfused_ws,
                target: CompileTarget::Native,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap();

        let fused_bin = fused_report.artifact_path.unwrap();
        let unfused_bin = unfused_report.artifact_path.unwrap();

        let run_err = |bin: &std::path::Path, threads: &str| -> JsonValue {
            let out = Command::new(bin)
                .args([
                    "--threads",
                    threads,
                    "--input-port",
                    &format!("variants={}", vcf_path.display()),
                    "--input-port",
                    &format!("reference={}", ref_fa.display()),
                ])
                .output()
                .unwrap();
            assert!(
                !out.status.success(),
                "expected ref_mismatch failure for {} ({threads}T)",
                bin.display()
            );
            parse_json(&String::from_utf8(out.stderr).unwrap()).unwrap()
        };

        let ref_err = run_err(&unfused_bin, "1");
        let fused_1t = run_err(&fused_bin, "1");
        let fused_4t = run_err(&fused_bin, "4");
        let ref_obj = ref_err.as_object().unwrap();
        for (label, cand) in [("fused-1T", &fused_1t), ("fused-4T", &fused_4t)] {
            let cand_obj = cand.as_object().unwrap();
            for field in [
                "exitCode", "kind", "step", "tool", "port", "line", "record", "message",
            ] {
                assert_eq!(
                    cand_obj.get(field),
                    ref_obj.get(field),
                    "field `{field}` mismatch for {label}: cand={cand:?} vs unfused={ref_err:?}"
                );
            }
        }
        assert_eq!(
            ref_obj.get("kind").and_then(JsonValue::as_str),
            Some("ref_mismatch")
        );
    }

    #[test]
    fn wasm_streaming_buffered_ports_enforce_max_input_bytes() {
        if Command::new("node").arg("--version").output().is_err() {
            return;
        }
        let tmp = TempDir::new("wasm-max-input");
        let shared_target_dir = tmp.path().join("shared-target");

        let unfused_recipe = r#"{
            "ref": {"id": "test.unfused-win-bed-limit", "version": "0.1.0"},
            "inputs": [
                {"name": "genome", "toStep": "win", "toPort": "genome"}
            ],
            "steps": [
                {
                    "id": "win",
                    "tool": {"id": "moonwater.bed-windows", "version": "1.0.0"},
                    "config": {
                        "emitName": false,
                        "minWindowSize": 1,
                        "stepSize": 10,
                        "windowSize": 10
                    }
                },
                {
                    "id": "merge",
                    "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"},
                    "config": {"distance": 0}
                }
            ],
            "edges": [
                {"fromStep": "win", "fromPort": "windows", "toStep": "merge", "toPort": "intervals"}
            ],
            "scientificValidation": "not-provided"
        }"#;
        let fused_recipe = r#"{
            "ref": {"id": "test.fused-win-vcf-bed-limit", "version": "0.1.0"},
            "inputs": [
                {"name": "genome", "toStep": "win", "toPort": "genome"},
                {"name": "variants", "toStep": "isect", "toPort": "variants"}
            ],
            "steps": [
                {
                    "id": "win",
                    "tool": {"id": "moonwater.bed-windows", "version": "1.0.0"},
                    "config": {
                        "emitName": false,
                        "minWindowSize": 1,
                        "stepSize": 10,
                        "windowSize": 10
                    }
                },
                {
                    "id": "isect",
                    "tool": {"id": "moonwater.vcf-bed-intersect", "version": "1.0.0"},
                    "config": {
                        "chromMismatchPolicy": "reject",
                        "mode": "keep"
                    }
                },
                {
                    "id": "stats",
                    "tool": {"id": "moonwater.vcf-stats", "version": "1.0.0"},
                    "config": {}
                }
            ],
            "edges": [
                {"fromStep": "win", "fromPort": "windows", "toStep": "isect", "toPort": "regions"},
                {"fromStep": "isect", "fromPort": "filtered", "toStep": "stats", "toPort": "variants"}
            ],
            "scientificValidation": "not-provided"
        }"#;

        let unfused_wasm = compile_recipe_str(
            unfused_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("unfused-win-bed"),
                target: CompileTarget::Wasm32UnknownUnknown,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: false,
                target_dir: Some(shared_target_dir.clone()),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap()
        .artifact_path
        .unwrap();

        let fused_wasm = compile_recipe_str(
            fused_recipe,
            &CompileOptions {
                out_dir: tmp.path().join("fused-win-vcf-bed"),
                target: CompileTarget::Wasm32UnknownUnknown,
                profile: CompileProfile::Dev,
                emit_only: false,
                offline: true,
                force: false,
                fuse: true,
                target_dir: Some(shared_target_dir),
                verify_input: None,
                verify_input_ports: BTreeMap::new(),
            },
        )
        .unwrap()
        .artifact_path
        .unwrap();

        let probe_js = r#"
const fs = require('node:fs');
const assert = require('node:assert/strict');
const wasmPath = process.argv[1];
const mod = new WebAssembly.Module(fs.readFileSync(wasmPath));
const inst = new WebAssembly.Instance(mod, {});
const ex = inst.exports;
const mem = ex.memory;
function allocWrite(bytes) {
  const ptr = ex.mw_alloc(bytes.length);
  assert.notEqual(ptr, 0);
  new Uint8Array(mem.buffer, ptr, bytes.length).set(bytes);
  return { ptr, len: bytes.length };
}
function readOut() {
  return Buffer.from(new Uint8Array(mem.buffer, ex.mw_output_ptr(), ex.mw_output_len())).toString('utf8');
}
assert.equal(ex.mw_stream_port_order(), 0);
const order = JSON.parse(readOut());
const cfg = allocWrite(Buffer.from('{}'));
const meta = allocWrite(Buffer.from('{"maxInputBytes":120}'));
assert.equal(ex.mw_stream_begin(cfg.ptr, cfg.len, meta.ptr, meta.len), 0);
const genome = Buffer.from('chr1\t500\n', 'utf8');
const port = allocWrite(Buffer.from(order[0], 'utf8'));
const body = allocWrite(genome);
let st = ex.mw_stream_push(port.ptr, port.len, body.ptr, body.len);
if (st === 0) {
  st = ex.mw_stream_end_port(port.ptr, port.len);
}
assert.equal(st, 4, `expected status 4 (limit), got ${st}: ${readOut()}`);
const err = JSON.parse(readOut());
assert.equal(err.kind, 'input_too_large');
"#;

        for (label, wasm) in [
            ("unfused-buffered", &unfused_wasm),
            ("fused-vcf-aux", &fused_wasm),
        ] {
            let out = Command::new("node")
                .arg("-e")
                .arg(probe_js)
                .arg(wasm)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{label} maxInputBytes probe failed:\nstdout={}\nstderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn compiled_experimental_tools_match_run_recipe_and_zero_import_wasm() {
        let tmp = TempDir::new("experimental-fused");
        let shared_target_dir = tmp.path().join("shared-target");
        let root = repo_root();

        let recipe_a = r#"{
            "ref": {"id": "test.exp-bed-subtract-stats", "version": "0.1.0"},
            "inputs": [
                {"name": "a", "toStep": "sub", "toPort": "a"},
                {"name": "b", "toStep": "sub", "toPort": "b"}
            ],
            "steps": [
                {
                    "id": "sub",
                    "tool": {"id": "moonwater.bed-subtract", "version": "0.1.0"},
                    "config": {
                        "chromMismatchPolicy": "reject",
                        "minOverlapFraction": null,
                        "mode": "trim",
                        "preserveExtraColumns": true
                    }
                },
                {
                    "id": "stats",
                    "tool": {"id": "moonwater.bed-stats", "version": "1.0.0"},
                    "config": {}
                }
            ],
            "edges": [
                {"fromStep": "sub", "fromPort": "subtracted", "toStep": "stats", "toPort": "intervals"}
            ],
            "scientificValidation": "not-provided"
        }"#;

        let recipe_b = r#"{
            "ref": {"id": "test.exp-bam-time-slice-qc", "version": "0.1.0"},
            "inputs": [
                {"name": "alignments", "toStep": "slice", "toPort": "alignments"},
                {"name": "targets", "toStep": "qc", "toPort": "targets"}
            ],
            "steps": [
                {
                    "id": "slice",
                    "tool": {"id": "moonwater.bam-time-slice", "version": "0.1.0"},
                    "config": {
                        "compressionLevel": 6,
                        "endUtc": null,
                        "maxElapsedSeconds": 900,
                        "minElapsedSeconds": 0,
                        "missingTagPolicy": "reject",
                        "mode": "elapsed_seconds",
                        "requireBgzfEof": false,
                        "runStartUtc": null,
                        "startUtc": null
                    }
                },
                {
                    "id": "qc",
                    "tool": {"id": "moonwater.bam-longread-qc", "version": "0.1.0"},
                    "config": {
                        "chromMismatchPolicy": "reject",
                        "includeSecondary": false,
                        "includeSupplementary": false,
                        "lengthThresholds": [1000, 5000, 10000],
                        "minMapq": 0,
                        "minTargetOverlapBp": 1,
                        "requireBgzfEof": false
                    }
                }
            ],
            "edges": [
                {"fromStep": "slice", "fromPort": "sliced", "toStep": "qc", "toPort": "alignments"}
            ],
            "scientificValidation": "not-provided"
        }"#;

        let stream_probe_js = r#"
const fs = require('node:fs');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');

const [wasmPath, expectedSha, expectedLenStr, chunkSizeStr, ...portSpecs] = process.argv.slice(1);
const raw = fs.readFileSync(wasmPath);
const mod = new WebAssembly.Module(raw);
assert.equal(WebAssembly.Module.imports(mod).length, 0, 'expected zero host imports');
const inst = new WebAssembly.Instance(mod, {});
const ex = inst.exports;
const mem = ex.memory;

function allocWrite(bytes) {
  if (bytes.length === 0) return { ptr: 1, len: 0 };
  const ptr = ex.mw_alloc(bytes.length);
  assert.notEqual(ptr, 0, 'mw_alloc failed');
  new Uint8Array(mem.buffer, ptr, bytes.length).set(bytes);
  return { ptr, len: bytes.length };
}
function freeBuf(b) {
  if (b.len > 0) ex.mw_dealloc(b.ptr, b.len);
}
function readOut() {
  const len = ex.mw_output_len();
  if (len === 0) return new Uint8Array(0);
  return new Uint8Array(mem.buffer, ex.mw_output_ptr(), len).slice();
}

const portMap = new Map();
for (const spec of portSpecs) {
  const eq = spec.indexOf('=');
  portMap.set(spec.slice(0, eq), spec.slice(eq + 1));
}

assert.equal(ex.mw_stream_abi_version(), 1);
assert.equal(ex.mw_stream_port_order(), 0);
const order = JSON.parse(Buffer.from(readOut()).toString('utf8'));
const cfg = allocWrite(Buffer.from('{}'));
const meta = allocWrite(Buffer.from('{}'));
assert.equal(ex.mw_stream_begin(cfg.ptr, cfg.len, meta.ptr, meta.len), 0, Buffer.from(readOut()).toString('utf8'));
freeBuf(cfg);
freeBuf(meta);

const chunkSize = Number(chunkSizeStr);
const hash = crypto.createHash('sha256');
let outLen = 0;
for (const port of order) {
  const filePath = portMap.get(port);
  assert.ok(filePath, 'missing input port ' + port);
  const data = fs.readFileSync(filePath);
  const pBuf = allocWrite(Buffer.from(port, 'utf8'));
  for (let off = 0; off < data.length; off += chunkSize) {
    const slice = data.subarray(off, Math.min(off + chunkSize, data.length));
    const cBuf = allocWrite(slice);
    const st = ex.mw_stream_push(pBuf.ptr, pBuf.len, cBuf.ptr, cBuf.len);
    freeBuf(cBuf);
    assert.equal(st, 0, 'mw_stream_push failed on ' + port + ': ' + Buffer.from(readOut()).toString('utf8'));
    const out = readOut();
    if (out.length > 0) {
      outLen += out.length;
      hash.update(out);
    }
  }
  const stEnd = ex.mw_stream_end_port(pBuf.ptr, pBuf.len);
  freeBuf(pBuf);
  assert.equal(stEnd, 0, 'mw_stream_end_port failed on ' + port + ': ' + Buffer.from(readOut()).toString('utf8'));
  const endOut = readOut();
  if (endOut.length > 0) {
    outLen += endOut.length;
    hash.update(endOut);
  }
}
assert.equal(ex.mw_stream_finish(), 0, 'mw_stream_finish failed: ' + Buffer.from(readOut()).toString('utf8'));
const finOut = readOut();
if (finOut.length > 0) {
  outLen += finOut.length;
  hash.update(finOut);
}
assert.equal(outLen, Number(expectedLenStr), 'streamed output byte count mismatch');
assert.equal(hash.digest('hex'), expectedSha, 'streamed output SHA-256 mismatch');
"#;

        let cases = [
            (
                "bed-subtract-stats",
                recipe_a,
                vec![
                    ("a", root.join("crates/bed-subtract/fixtures/targets-a.bed")),
                    ("b", root.join("crates/bed-subtract/fixtures/mask-b.bed")),
                ],
            ),
            (
                "bam-time-slice-qc",
                recipe_b,
                vec![
                    (
                        "alignments",
                        root.join("crates/bam-time-slice/fixtures/sample.bam"),
                    ),
                    (
                        "targets",
                        root.join("crates/bam-longread-qc/fixtures/targets.bed"),
                    ),
                ],
            ),
        ];

        let has_node = Command::new("node").arg("--version").output().is_ok();
        for (label, recipe_text, ports) in cases {
            check_recipe(recipe_text)
                .unwrap_or_else(|e| panic!("check_recipe failed for {label}: {e:?}"));
            let recipe_path = tmp.path().join(format!("{label}.json"));
            std::fs::write(&recipe_path, recipe_text).unwrap();

            let mut ref_cmd = moonwater_bin();
            ref_cmd.args(["run-recipe", recipe_path.to_str().unwrap()]);
            for (name, path) in &ports {
                ref_cmd.args(["--input-port", &format!("{name}={}", path.display())]);
            }
            let ref_out = ref_cmd.output().unwrap();
            assert!(
                ref_out.status.success(),
                "moonwater run-recipe failed for {label}: {}",
                String::from_utf8_lossy(&ref_out.stderr)
            );
            let expected_bytes = ref_out.stdout;
            let expected_sha = sha256_hex(&expected_bytes);

            let native_report = compile_recipe_str(
                recipe_text,
                &CompileOptions {
                    out_dir: tmp.path().join(format!("{label}-native")),
                    target: CompileTarget::Native,
                    profile: CompileProfile::Dev,
                    emit_only: false,
                    offline: true,
                    force: false,
                    fuse: true,
                    target_dir: Some(shared_target_dir.clone()),
                    verify_input: None,
                    verify_input_ports: BTreeMap::new(),
                },
            )
            .unwrap_or_else(|e| panic!("native compile failed for {label}: {}", e.message));
            let native_bin = native_report.artifact_path.unwrap();

            let out_path = tmp.path().join(format!("{label}.out"));
            let receipt_path = tmp.path().join(format!("{label}.receipt.json"));
            let mut run_cmd = Command::new(&native_bin);
            for (name, path) in &ports {
                run_cmd.args(["--input-port", &format!("{name}={}", path.display())]);
            }
            run_cmd.args([
                "--output",
                out_path.to_str().unwrap(),
                "--receipt",
                receipt_path.to_str().unwrap(),
            ]);
            let run_res = run_cmd.output().unwrap();
            assert!(
                run_res.status.success(),
                "compiled native run failed for {label}: {}",
                String::from_utf8_lossy(&run_res.stderr)
            );
            let actual_bytes = std::fs::read(&out_path).unwrap();
            assert_eq!(
                actual_bytes, expected_bytes,
                "native output mismatch for {label}"
            );

            let mut verify_cmd = moonwater_bin();
            verify_cmd.args([
                "verify-receipt",
                receipt_path.to_str().unwrap(),
                "--recipe",
                recipe_path.to_str().unwrap(),
                "--output",
                out_path.to_str().unwrap(),
            ]);
            for (name, path) in &ports {
                verify_cmd.args(["--input-port", &format!("{name}={}", path.display())]);
            }
            let verify_res = verify_cmd.output().unwrap();
            assert!(
                verify_res.status.success(),
                "verify-receipt failed for {label}: {}",
                String::from_utf8_lossy(&verify_res.stderr)
            );

            let wasm_report = compile_recipe_str(
                recipe_text,
                &CompileOptions {
                    out_dir: tmp.path().join(format!("{label}-wasm")),
                    target: CompileTarget::Wasm32UnknownUnknown,
                    profile: CompileProfile::Dev,
                    emit_only: false,
                    offline: true,
                    force: false,
                    fuse: true,
                    target_dir: Some(shared_target_dir.clone()),
                    verify_input: None,
                    verify_input_ports: BTreeMap::new(),
                },
            )
            .unwrap_or_else(|e| panic!("wasm compile failed for {label}: {}", e.message));
            let wasm_path = wasm_report.artifact_path.unwrap();
            let wasm_bytes = std::fs::read(&wasm_path).unwrap();
            let (import_count, exports) = parse_wasm_imports_and_exports(&wasm_bytes);
            assert_eq!(
                import_count, 0,
                "compiled WASM for {label} must have 0 host imports"
            );
            assert!(exports.iter().any(|e| e == "mw_stream_begin"));

            if has_node {
                let mut node_cmd = Command::new("node");
                node_cmd
                    .arg("-e")
                    .arg(stream_probe_js)
                    .arg(&wasm_path)
                    .arg(&expected_sha)
                    .arg(expected_bytes.len().to_string())
                    .arg("13");
                for (name, path) in &ports {
                    node_cmd.arg(format!("{name}={}", path.display()));
                }
                let node_res = node_cmd.output().unwrap();
                assert!(
                    node_res.status.success(),
                    "wasm 13-byte stream check failed for {label}:\nstdout={}\nstderr={}",
                    String::from_utf8_lossy(&node_res.stdout),
                    String::from_utf8_lossy(&node_res.stderr)
                );
            }
        }
    }
}
