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
                let out_dir = tmp.path().join(format!("{name}-{}", target.as_str()));
                let report = compile_recipe_str(
                    recipe_text,
                    &CompileOptions {
                        out_dir: out_dir.clone(),
                        target,
                        profile: CompileProfile::Dev,
                        emit_only: true,
                        offline: true,
                        force: false,
                        target_dir: None,
                        verify_input: None,
                        verify_input_ports: BTreeMap::new(),
                    },
                )
                .unwrap_or_else(|e| {
                    panic!("emit-only failed for {name} ({target:?}): {}", e.message)
                });

                assert_eq!(report.scientific_validation, "not-provided");
                assert!(report.emit_only);
                assert!(report.artifact_path.is_none());
                assert!(report.artifact_sha256.is_none());
                assert_eq!(report.cache_key_sha256.len(), 64);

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
    fn codegen_supports_all_42_registered_tools() {
        assert_eq!(TOOLS.len(), 42);
        let tmp = TempDir::new("all42");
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
            let report = compile_recipe_str(
                &recipe_json,
                &CompileOptions {
                    out_dir: tmp.path().join(tool.crate_name),
                    target: CompileTarget::Native,
                    profile: CompileProfile::Dev,
                    emit_only: true,
                    offline: true,
                    force: false,
                    target_dir: None,
                    verify_input: None,
                    verify_input_ports: BTreeMap::new(),
                },
            )
            .unwrap_or_else(|e| panic!("emit-only failed for {}: {}", tool.id, e.message));
            assert!(report.manifest_path.is_file());
        }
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
}
