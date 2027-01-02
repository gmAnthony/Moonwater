//! Local compiled recipe artifacts (`moonwater compile-recipe`, Constitution Article 13 Phase D).
//!
//! Validates a pinned Moonwater recipe, plans wave-decomposed streaming execution,
//! emits a self-contained offline Cargo workspace with zero external dependencies
//! for pure-`std` recipes (or only existing pinned adapter crates), and optionally
//! compiles a standalone native binary, WASI CLI, or zero-host-import WASM module.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::fusion::{
    emit_fused_kernels_rust, emit_fused_stream_kernels_rust, plan_recipe_fusion, FusedKernel,
    FusionPlan, VcfStageKind,
};
use crate::json::{parse_json, JsonValue};
use crate::receipt::canonical_recipe_sha256;
use crate::registry::{
    check_recipe, plan_recipe_waves, tool_input_ports, CliError, RecipeEdgeFlowKind,
    RecipeWavePlan, ToolEntry, ValidatedRecipe, EXIT_OK,
};
use crate::sha256::sha256_hex;
use crate::vendor::{self, VendorFile, VendorTool};

const EMBEDDED_JSON_RS: &str = include_str!("json.rs");
const EMBEDDED_PIPE_RS: &str = include_str!("pipe.rs");
const EMBEDDED_SHA256_RS: &str = include_str!("sha256.rs");
const EMBEDDED_WASM_ABI_TOML: &str = include_str!("../../wasm-abi/Cargo.toml");
const EMBEDDED_WASM_ABI_LIB_RS: &str = include_str!("../../wasm-abi/src/lib.rs");

const COMPILE_RECIPE_USAGE: &str = "\
Usage:
  moonwater compile-recipe <recipe.json> --out <DIR> [OPTIONS]

Validate a version-pinned Moonwater recipe, emit a standalone inspectable Cargo
workspace into <DIR>, and optionally compile it locally and offline (Constitution
Article 13 Phase D/E).

Options:
  --out <DIR>                        Destination directory for the compiled workspace (required)
  --target <TARGET>                  native | wasm32-unknown-unknown | wasm32-wasip1 (default: native)
  --profile <PROFILE>                release | dev (default: release)
  --emit-only                        Emit the standalone workspace and manifest without running cargo
  --target-dir <DIR>                 Custom Cargo target directory (default: <DIR>/target)
  --no-offline                       Allow Cargo to omit `--offline` (default: offline enabled)
  --fuse                             Enable Phase E bioinformatics single-pass fusion codegen (default)
  --no-fuse                          Disable Phase E fusion codegen and emit unfused wave runner
  --verify-input <FILE>              Verify single-input native artifact parity against `run-recipe`
  --verify-input-port <NAME>=<FILE>  Verify multi-input native artifact parity (repeatable)
  --force                            Overwrite existing destination files (default: refuse, exit 2)
  --json                             Emit COMPILED_RECIPE_MANIFEST.json verbatim on stdout
  -h, --help                         Show this help message
";

/// Compilation target triple / mode for `moonwater compile-recipe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompileTarget {
    Native,
    Wasm32UnknownUnknown,
    Wasm32Wasip1,
}

impl CompileTarget {
    /// Canonical CLI / manifest target name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            CompileTarget::Native => "native",
            CompileTarget::Wasm32UnknownUnknown => "wasm32-unknown-unknown",
            CompileTarget::Wasm32Wasip1 => "wasm32-wasip1",
        }
    }

    /// Parse a target string from CLI flags or MCP arguments.
    pub fn parse(raw: &str) -> Result<Self, CliError> {
        match raw {
            "native" => Ok(CompileTarget::Native),
            "wasm32-unknown-unknown" => Ok(CompileTarget::Wasm32UnknownUnknown),
            "wasm32-wasip1" => Ok(CompileTarget::Wasm32Wasip1),
            other => Err(CliError::usage(format!(
                "invalid --target `{other}`; expected `native`, `wasm32-unknown-unknown`, or `wasm32-wasip1`"
            ))),
        }
    }
}

/// Cargo compilation profile for `moonwater compile-recipe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompileProfile {
    Release,
    Dev,
}

impl CompileProfile {
    /// Canonical CLI / manifest profile name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            CompileProfile::Release => "release",
            CompileProfile::Dev => "dev",
        }
    }

    /// Parse a profile string from CLI flags or MCP arguments.
    pub fn parse(raw: &str) -> Result<Self, CliError> {
        match raw {
            "release" => Ok(CompileProfile::Release),
            "dev" => Ok(CompileProfile::Dev),
            other => Err(CliError::usage(format!(
                "invalid --profile `{other}`; expected `release` or `dev`"
            ))),
        }
    }
}

/// Options controlling local compiled recipe workspace emission and compilation.
#[derive(Debug, Clone)]
pub struct CompileOptions {
    pub out_dir: PathBuf,
    pub target: CompileTarget,
    pub profile: CompileProfile,
    pub emit_only: bool,
    pub offline: bool,
    pub force: bool,
    pub fuse: bool,
    pub target_dir: Option<PathBuf>,
    pub verify_input: Option<PathBuf>,
    pub verify_input_ports: BTreeMap<String, PathBuf>,
}

/// Structured result returned by [`compile_recipe_str`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileRecipeReport {
    pub recipe_id: String,
    pub recipe_version: String,
    pub recipe_sha256: String,
    pub cache_key_sha256: String,
    pub target: CompileTarget,
    pub abi: String,
    pub profile: CompileProfile,
    pub emit_only: bool,
    pub artifact_path: Option<PathBuf>,
    pub artifact_sha256: Option<String>,
    pub manifest_path: PathBuf,
    pub manifest_json: String,
    pub files_written: Vec<PathBuf>,
    pub scientific_validation: &'static str,
}

#[derive(Debug, Clone)]
struct CompilerInfo {
    rustc: String,
    cargo: String,
}

#[derive(Debug, Clone)]
struct ArtifactInfo {
    rel_path: String,
    bytes: u64,
    sha256: String,
}

#[derive(Debug, Clone)]
struct EquivalenceInfo {
    output_bytes: u64,
    output_sha256: String,
}

fn abi_for(target: CompileTarget, has_explicit_inputs: bool) -> &'static str {
    match target {
        CompileTarget::Native => "native-cli",
        CompileTarget::Wasm32Wasip1 => "wasi-p1-cli",
        CompileTarget::Wasm32UnknownUnknown => {
            if has_explicit_inputs {
                "moonwater-abi-v2"
            } else {
                "moonwater-abi-v1"
            }
        }
    }
}

fn artifact_rel_path(target: CompileTarget) -> &'static str {
    match target {
        CompileTarget::Native => {
            if cfg!(windows) {
                "artifact/compiled-recipe.exe"
            } else {
                "artifact/compiled-recipe"
            }
        }
        CompileTarget::Wasm32UnknownUnknown | CompileTarget::Wasm32Wasip1 => {
            "artifact/compiled-recipe.wasm"
        }
    }
}

fn is_safe_step_id(step_id: &str) -> bool {
    !step_id.is_empty()
        && !step_id.contains('/')
        && !step_id.contains('\\')
        && !step_id.contains('\0')
        && step_id != "."
        && step_id != ".."
}

fn rust_str(s: &str) -> String {
    format!("{s:?}")
}

fn provenance_header(
    role: &str,
    recipe_id: &str,
    recipe_version: &str,
    recipe_sha256: &str,
) -> String {
    format!(
        "//! {role} for compiled Moonwater recipe `{recipe_id}` (`{recipe_version}`).\n\
         //!\n\
         //! Tool / Recipe ID: {recipe_id}\n\
         //! Version: {recipe_version}\n\
         //! Contract: Constitution Article 13 Phase D (compiled recipe artifact, ADR-0008/0009/0010/0011/0016)\n\
         //! Recipe SHA-256: {recipe_sha256}\n\
         //! License: MIT OR Apache-2.0\n\
         //! Scientific validation: not-provided\n\
         //!\n\
         //! Provenance notice: Generated unmodified from version-pinned Moonwater microtools.\n\
         //! If you modify this file, update this header—upstream Moonwater conformance\n\
         //! evidence applies only to the unmodified generated artifact.\n"
    )
}

fn validate_verify_options(
    validated: &ValidatedRecipe,
    opts: &CompileOptions,
) -> Result<(), CliError> {
    let has_single = opts.verify_input.is_some();
    let has_multi = !opts.verify_input_ports.is_empty();
    if has_single && has_multi {
        return Err(CliError::usage(
            "cannot combine `--verify-input` and `--verify-input-port`",
        ));
    }
    if !has_single && !has_multi {
        return Ok(());
    }
    if opts.target != CompileTarget::Native {
        return Err(CliError::usage(
            "equivalence verification (`--verify-input` / `--verify-input-port`) is only supported for `--target native`",
        ));
    }
    if opts.emit_only {
        return Err(CliError::usage(
            "equivalence verification requires building the artifact (cannot combine with `--emit-only`)",
        ));
    }
    if validated.has_explicit_inputs() {
        if has_single {
            return Err(CliError::usage(format!(
                "recipe {}@{} declares named `inputs`; use `--verify-input-port <NAME>=<FILE>` instead of `--verify-input`",
                validated.id, validated.version
            )));
        }
        for provided in opts.verify_input_ports.keys() {
            if !validated.inputs.iter().any(|b| b.name == *provided) {
                return Err(CliError::usage(format!(
                    "unknown `--verify-input-port` port `{provided}` for recipe {}@{}",
                    validated.id, validated.version
                ))
                .with_port(provided));
            }
        }
        for binding in &validated.inputs {
            if !opts.verify_input_ports.contains_key(&binding.name) {
                return Err(CliError::usage(format!(
                    "missing required `--verify-input-port {}=<FILE>` for recipe {}@{}",
                    binding.name, validated.id, validated.version
                ))
                .with_port(&binding.name));
            }
        }
    } else if has_multi {
        return Err(CliError::usage(format!(
            "recipe {}@{} does not declare named `inputs`; use `--verify-input <FILE>` instead of `--verify-input-port`",
            validated.id, validated.version
        )));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn compute_cache_key_sha256(
    validated: &ValidatedRecipe,
    vendor_by_tool: &BTreeMap<(&str, &str), &'static VendorTool>,
    recipe_sha256: &str,
    builder_version: &str,
    target: CompileTarget,
    abi: &str,
    profile: CompileProfile,
    fuse: bool,
) -> String {
    let steps = validated
        .ordered_steps
        .iter()
        .map(|step| {
            let vtool = vendor_by_tool[&(step.tool.id, step.tool.version)];
            let mut m = BTreeMap::new();
            m.insert(
                "configCanonical".to_string(),
                JsonValue::String(step.config_canonical.clone()),
            );
            m.insert("id".to_string(), JsonValue::String(step.id.clone()));
            m.insert(
                "sourceSha256".to_string(),
                JsonValue::String(vendor::vendor_tool_source_sha256(vtool)),
            );
            m.insert(
                "toolId".to_string(),
                JsonValue::String(step.tool.id.to_string()),
            );
            m.insert(
                "toolVersion".to_string(),
                JsonValue::String(step.tool.version.to_string()),
            );
            JsonValue::Object(m)
        })
        .collect();

    let mut root = BTreeMap::new();
    root.insert("abi".to_string(), JsonValue::String(abi.to_string()));
    root.insert(
        "builderVersion".to_string(),
        JsonValue::String(builder_version.to_string()),
    );
    if fuse {
        root.insert("fuse".to_string(), JsonValue::Bool(true));
    }
    root.insert(
        "profile".to_string(),
        JsonValue::String(profile.as_str().to_string()),
    );
    root.insert(
        "recipeSha256".to_string(),
        JsonValue::String(recipe_sha256.to_string()),
    );
    root.insert("steps".to_string(), JsonValue::Array(steps));
    root.insert(
        "target".to_string(),
        JsonValue::String(target.as_str().to_string()),
    );
    sha256_hex(JsonValue::Object(root).to_canonical_string().as_bytes())
}

fn build_components_json(unique_tools: &[&'static VendorTool]) -> JsonValue {
    let items = unique_tools
        .iter()
        .map(|tool| {
            let mut m = BTreeMap::new();
            m.insert(
                "crateName".to_string(),
                JsonValue::String(tool.crate_name.to_string()),
            );
            m.insert(
                "externalDependencies".to_string(),
                JsonValue::Int(tool.external_dependencies),
            );
            m.insert("id".to_string(), JsonValue::String(tool.id.to_string()));
            m.insert(
                "sourceSha256".to_string(),
                JsonValue::String(vendor::vendor_tool_source_sha256(tool)),
            );
            m.insert(
                "version".to_string(),
                JsonValue::String(tool.version.to_string()),
            );
            JsonValue::Object(m)
        })
        .collect();
    JsonValue::Array(items)
}

fn build_wave_plan_json(validated: &ValidatedRecipe, wave_plan: &RecipeWavePlan) -> JsonValue {
    let steps = validated
        .ordered_steps
        .iter()
        .enumerate()
        .map(|(idx, step)| {
            let mut m = BTreeMap::new();
            m.insert("id".to_string(), JsonValue::String(step.id.clone()));
            m.insert(
                "tool".to_string(),
                JsonValue::String(format!("{}@{}", step.tool.id, step.tool.version)),
            );
            m.insert(
                "wave".to_string(),
                JsonValue::Int(i64::try_from(wave_plan.wave_of_step[idx]).unwrap_or(i64::MAX)),
            );
            JsonValue::Object(m)
        })
        .collect();

    let edges = validated
        .edges
        .iter()
        .zip(&wave_plan.edge_kinds)
        .map(|(edge, kind)| {
            let flow = match kind {
                RecipeEdgeFlowKind::StageCut => "stageCut",
                RecipeEdgeFlowKind::StreamEdge => "streamEdge",
            };
            let mut m = BTreeMap::new();
            m.insert("flow".to_string(), JsonValue::String(flow.to_string()));
            m.insert(
                "fromPort".to_string(),
                JsonValue::String(edge.from_port.clone()),
            );
            m.insert(
                "fromStep".to_string(),
                JsonValue::String(validated.ordered_steps[edge.from_step].id.clone()),
            );
            m.insert(
                "toPort".to_string(),
                JsonValue::String(edge.to_port.clone()),
            );
            m.insert(
                "toStep".to_string(),
                JsonValue::String(validated.ordered_steps[edge.to_step].id.clone()),
            );
            JsonValue::Object(m)
        })
        .collect();

    let mut plan = BTreeMap::new();
    plan.insert("edges".to_string(), JsonValue::Array(edges));
    plan.insert(
        "numWaves".to_string(),
        JsonValue::Int(i64::try_from(wave_plan.num_waves).unwrap_or(i64::MAX)),
    );
    plan.insert("steps".to_string(), JsonValue::Array(steps));
    JsonValue::Object(plan)
}

fn is_probe_port(tool: &ToolEntry, port_name: &str) -> bool {
    let Ok(parsed) = parse_json(tool.manifest_json) else {
        return true;
    };
    let Some(ports) = parsed
        .as_object()
        .and_then(|root| root.get("documentation"))
        .and_then(JsonValue::as_object)
        .and_then(|doc| doc.get("dataFlow"))
        .and_then(JsonValue::as_object)
        .and_then(|df| df.get("inputPorts"))
        .and_then(JsonValue::as_array)
    else {
        return true;
    };
    for entry in ports {
        if let Some(obj) = entry.as_object() {
            if obj.get("port").and_then(JsonValue::as_str) == Some(port_name) {
                return obj.get("role").and_then(JsonValue::as_str) == Some("stream-probe");
            }
        }
    }
    true
}

/// Deterministic `moonwater-stream-v1` external port ingestion order.
///
/// - Single-input recipes use the root step's declared input port name.
/// - Multi-port recipes order unique external ports by
///   `(min_wave_of_consumer, is_probe_only_in_min_wave, port_name)` so Wave-0
///   and `materialize-index` static ports finish before `stream-probe` ports.
fn compute_stream_port_order(
    validated: &ValidatedRecipe,
    wave_plan: &RecipeWavePlan,
) -> Result<Vec<String>, CliError> {
    if !validated.has_explicit_inputs() {
        let root_step = validated.ordered_steps.first().ok_or_else(|| {
            CliError::incompatible_recipe("recipe must contain at least one step")
        })?;
        let ports = tool_input_ports(root_step.tool)?;
        let (first_port, _) = ports.first().ok_or_else(|| {
            CliError::io(format!(
                "tool {} declares no input ports",
                root_step.tool.id
            ))
        })?;
        return Ok(vec![first_port.clone()]);
    }

    let step_idx_by_id: BTreeMap<&str, usize> = validated
        .ordered_steps
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();

    let mut bindings_by_ext: BTreeMap<&str, Vec<(usize, &str)>> = BTreeMap::new();
    for binding in &validated.inputs {
        let idx = step_idx_by_id[binding.to_step.as_str()];
        bindings_by_ext
            .entry(binding.name.as_str())
            .or_default()
            .push((idx, binding.to_port.as_str()));
    }

    let mut ranked: Vec<(usize, bool, String)> = bindings_by_ext
        .into_iter()
        .map(|(ext_name, consumers)| {
            let min_wave = consumers
                .iter()
                .map(|&(idx, _)| wave_plan.wave_of_step[idx])
                .min()
                .unwrap_or(0);
            let is_probe_only_in_min_wave = consumers
                .iter()
                .filter(|&&(idx, _)| wave_plan.wave_of_step[idx] == min_wave)
                .all(|&(idx, to_port)| is_probe_port(validated.ordered_steps[idx].tool, to_port));
            (min_wave, is_probe_only_in_min_wave, ext_name.to_string())
        })
        .collect();
    ranked.sort();
    Ok(ranked.into_iter().map(|(_, _, name)| name).collect())
}

#[allow(clippy::too_many_arguments)]
fn build_manifest_json(
    validated: &ValidatedRecipe,
    recipe_sha256: &str,
    builder_version: &str,
    opts: &CompileOptions,
    abi: &str,
    stream_port_order: &[String],
    external_dependencies: i64,
    cache_key_sha256: &str,
    unique_tools: &[&'static VendorTool],
    wave_plan: &RecipeWavePlan,
    fusion_plan: Option<&FusionPlan>,
    include_build_fields: bool,
    compiler: Option<&CompilerInfo>,
    artifact: Option<&ArtifactInfo>,
    equivalence: Option<&EquivalenceInfo>,
) -> String {
    let mut recipe_obj = BTreeMap::new();
    recipe_obj.insert("id".to_string(), JsonValue::String(validated.id.clone()));
    recipe_obj.insert(
        "sha256".to_string(),
        JsonValue::String(recipe_sha256.to_string()),
    );
    recipe_obj.insert(
        "version".to_string(),
        JsonValue::String(validated.version.clone()),
    );

    let mut root = BTreeMap::new();
    root.insert("abi".to_string(), JsonValue::String(abi.to_string()));
    root.insert(
        "builderVersion".to_string(),
        JsonValue::String(builder_version.to_string()),
    );
    root.insert(
        "cacheKeySha256".to_string(),
        JsonValue::String(cache_key_sha256.to_string()),
    );
    root.insert(
        "components".to_string(),
        build_components_json(unique_tools),
    );
    root.insert(
        "externalDependencies".to_string(),
        JsonValue::Int(external_dependencies),
    );
    if let Some(fp) = fusion_plan {
        root.insert("fusionPlan".to_string(), fp.to_json_value());
    }
    root.insert("offline".to_string(), JsonValue::Bool(opts.offline));
    root.insert(
        "profile".to_string(),
        JsonValue::String(opts.profile.as_str().to_string()),
    );
    root.insert("recipe".to_string(), JsonValue::Object(recipe_obj));
    root.insert(
        "schemaVersion".to_string(),
        JsonValue::String("1".to_string()),
    );
    root.insert(
        "scientificValidation".to_string(),
        JsonValue::String("not-provided".to_string()),
    );
    if opts.target == CompileTarget::Wasm32UnknownUnknown {
        root.insert(
            "streamPortOrder".to_string(),
            JsonValue::Array(
                stream_port_order
                    .iter()
                    .map(|p| JsonValue::String(p.clone()))
                    .collect(),
            ),
        );
        root.insert(
            "streamingAbi".to_string(),
            JsonValue::String("moonwater-stream-v1".to_string()),
        );
    }
    root.insert(
        "target".to_string(),
        JsonValue::String(opts.target.as_str().to_string()),
    );
    root.insert(
        "wavePlan".to_string(),
        build_wave_plan_json(validated, wave_plan),
    );

    if include_build_fields {
        root.insert("emitOnly".to_string(), JsonValue::Bool(opts.emit_only));
        root.insert(
            "compiler".to_string(),
            match compiler {
                Some(info) => {
                    let mut m = BTreeMap::new();
                    m.insert("cargo".to_string(), JsonValue::String(info.cargo.clone()));
                    m.insert("rustc".to_string(), JsonValue::String(info.rustc.clone()));
                    JsonValue::Object(m)
                }
                None => JsonValue::Null,
            },
        );
        root.insert(
            "artifact".to_string(),
            match artifact {
                Some(info) => {
                    let mut m = BTreeMap::new();
                    m.insert(
                        "bytes".to_string(),
                        JsonValue::Int(i64::try_from(info.bytes).unwrap_or(i64::MAX)),
                    );
                    m.insert("path".to_string(), JsonValue::String(info.rel_path.clone()));
                    m.insert("sha256".to_string(), JsonValue::String(info.sha256.clone()));
                    JsonValue::Object(m)
                }
                None => JsonValue::Null,
            },
        );
        root.insert(
            "equivalenceCheck".to_string(),
            match equivalence {
                Some(info) => {
                    let mut m = BTreeMap::new();
                    m.insert(
                        "outputBytes".to_string(),
                        JsonValue::Int(i64::try_from(info.output_bytes).unwrap_or(i64::MAX)),
                    );
                    m.insert(
                        "outputSha256".to_string(),
                        JsonValue::String(info.output_sha256.clone()),
                    );
                    m.insert(
                        "status".to_string(),
                        JsonValue::String("verified".to_string()),
                    );
                    JsonValue::Object(m)
                }
                None => JsonValue::Null,
            },
        );
    }

    JsonValue::Object(root).to_canonical_string()
}

fn generate_workspace_cargo_toml(
    crate_dirs: &[String],
    include_wasm: bool,
    target: CompileTarget,
) -> String {
    let mut out = String::from("[workspace]\nresolver = \"2\"\nmembers = [\n");
    for dir in crate_dirs {
        let _ = writeln!(out, "    \"{dir}\",");
    }
    out.push_str("    \"runner\",\n");
    if include_wasm {
        out.push_str("    \"wasm\",\n");
    }
    let _ = target;
    let _ = write!(
        out,
        "]\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 1\n"
    );
    out
}

fn generate_runner_cargo_toml(
    recipe_version: &str,
    unique_tools: &[&'static VendorTool],
    fusion_plan: Option<&FusionPlan>,
) -> String {
    let mut out = format!(
        "[package]\n\
         name = \"compiled-recipe-runner\"\n\
         version = {ver}\n\
         edition = \"2021\"\n\
         license = \"MIT OR Apache-2.0\"\n\
         publish = false\n\
         \n\
         [lib]\n\
         name = \"compiled_recipe_runner\"\n\
         path = \"src/lib.rs\"\n\
         \n\
         [[bin]]\n\
         name = \"compiled-recipe\"\n\
         path = \"src/main.rs\"\n\
         \n\
         [dependencies]\n",
        ver = rust_str(recipe_version)
    );
    let mut listed = BTreeSet::new();
    for tool in unique_tools {
        listed.insert(tool.crate_name);
        let _ = writeln!(
            out,
            "{} = {{ path = \"../crates/{}\" }}",
            tool.crate_name, tool.crate_name
        );
    }
    if let Some(fp) = fusion_plan {
        if fp.needs_bamio() && listed.insert("moonwater-bamio") {
            out.push_str("moonwater-bamio = { path = \"../crates/moonwater-bamio\" }\n");
        }
        if fp.needs_seqio() && listed.insert("moonwater-seqio") {
            out.push_str("moonwater-seqio = { path = \"../crates/moonwater-seqio\" }\n");
        }
        if fp.needs_vcfio() && listed.insert("moonwater-vcfio") {
            out.push_str("moonwater-vcfio = { path = \"../crates/moonwater-vcfio\" }\n");
        }
    }
    out
}

fn generate_wasm_cargo_toml(recipe_version: &str) -> String {
    format!(
        "[package]\n\
         name = \"compiled-recipe-wasm\"\n\
         version = {ver}\n\
         edition = \"2021\"\n\
         license = \"MIT OR Apache-2.0\"\n\
         publish = false\n\
         \n\
         [lib]\n\
         name = \"compiled_recipe_wasm\"\n\
         crate-type = [\"cdylib\"]\n\
         path = \"src/lib.rs\"\n\
         \n\
         [dependencies]\n\
         compiled-recipe-runner = {{ path = \"../runner\" }}\n\
         moonwater-wasm-abi = {{ path = \"../crates/moonwater-wasm-abi\" }}\n",
        ver = rust_str(recipe_version)
    )
}

fn generate_wasm_lib_rs(validated: &ValidatedRecipe, recipe_sha256: &str) -> String {
    let header = provenance_header(
        "WebAssembly ABI wrapper",
        &validated.id,
        &validated.version,
        recipe_sha256,
    );
    let mut out = String::new();
    out.push_str(&header);
    out.push('\n');
    if validated.has_explicit_inputs() {
        out.push_str(
            "use std::collections::BTreeMap;\n\
             use std::io::{BufRead, Cursor};\n\n\
             use compiled_recipe_runner::json::{parse_json, JsonValue};\n\
             use compiled_recipe_runner::{\n\
                 execute_recipe_multi, CompiledRecipeStream, ExecLimits, RunnerError,\n\
                 STREAM_PORT_ORDER,\n\
             };\n\
             use moonwater_wasm_abi::{\n\
                 export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta,\n\
                 StreamSession,\n\
             };\n\n\
             fn map_runner_error(err: RunnerError) -> AbiError {\n\
                 match err.exit_code {\n\
                     3 => AbiError::config(err.message),\n\
                     4 => AbiError::limit(err.kind, err.message),\n\
                     _ => AbiError::input(err.kind, err.message, err.line, err.record),\n\
                 }\n\
             }\n\n\
             fn check_pinned_config(config_json: &[u8]) -> Result<(), AbiError> {\n\
                 if config_json.iter().all(|b| b.is_ascii_whitespace()) {\n\
                     return Ok(());\n\
                 }\n\
                 let text = std::str::from_utf8(config_json)\n\
                     .map_err(|_| AbiError::config(\"compiled recipe config must be valid UTF-8\"))?;\n\
                 let parsed = parse_json(text)\n\
                     .map_err(|e| AbiError::config(format!(\"invalid config JSON: {e}\")))?;\n\
                 match parsed {\n\
                     JsonValue::Object(map) if map.is_empty() => Ok(()),\n\
                     _ => Err(AbiError::config(\n\
                         \"compiled recipe parameters are pinned at build time; pass empty config `{}`\",\n\
                     )),\n\
                 }\n\
             }\n\n\
             fn saturate_usize(v: u64) -> usize {\n\
                 usize::try_from(v).unwrap_or(usize::MAX)\n\
             }\n\n\
             fn meta_to_exec_limits(meta: StreamMeta) -> ExecLimits {\n\
                 let defaults = ExecLimits::default();\n\
                 ExecLimits {\n\
                     max_record_bytes: saturate_usize(meta.effective_max_record_bytes()),\n\
                     max_line_bytes: saturate_usize(meta.effective_max_line_bytes()),\n\
                     max_records: saturate_usize(meta.effective_max_records()),\n\
                     max_distinct_kmers: defaults.max_distinct_kmers,\n\
                     max_leading_empty_lines: defaults.max_leading_empty_lines,\n\
                     max_input_bytes: saturate_usize(meta.effective_max_input_bytes()),\n\
                     max_output_bytes: saturate_usize(meta.effective_max_output_bytes()),\n\
                     max_decompressed_bytes: meta.effective_max_decompressed_bytes(),\n\
                     threads: 1,\n\
                 }\n\
             }\n\n\
             fn handle(inputs: &[(&str, &[u8])], config_json: &[u8]) -> Result<Vec<u8>, AbiError> {\n\
                 check_pinned_config(config_json)?;\n\
                 let mut readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();\n\
                 for &(port_name, data) in inputs {\n\
                     readers.insert(port_name.to_string(), Box::new(Cursor::new(data.to_vec())));\n\
                 }\n\
                 let mut out = Vec::new();\n\
                 execute_recipe_multi(&mut readers, &mut out, &ExecLimits::default(), None)\n\
                     .map_err(map_runner_error)?;\n\
                 Ok(out)\n\
             }\n\n\
             struct CompiledRecipeStreamSession(CompiledRecipeStream);\n\n\
             impl StreamSession for CompiledRecipeStreamSession {\n\
                 fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {\n\
                     self.0.push(port, chunk, out).map_err(map_runner_error)\n\
                 }\n\n\
                 fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {\n\
                     self.0.end_port(port, out).map_err(map_runner_error)\n\
                 }\n\n\
                 fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {\n\
                     self.0.finish(out).map_err(map_runner_error)\n\
                 }\n\
             }\n\n\
             fn begin_compiled_stream(\n\
                 config_json: &[u8],\n\
                 meta: StreamMeta,\n\
             ) -> Result<Box<dyn StreamSession>, AbiError> {\n\
                 check_pinned_config(config_json)?;\n\
                 let stream = CompiledRecipeStream::new(meta_to_exec_limits(meta))\n\
                     .map_err(map_runner_error)?;\n\
                 Ok(Box::new(CompiledRecipeStreamSession(stream)))\n\
             }\n\n\
             export_moonwater_abi_v2!(handle);\n\
             export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_compiled_stream);\n",
        );
    } else {
        out.push_str(
            "use std::io::Cursor;\n\n\
             use compiled_recipe_runner::json::{parse_json, JsonValue};\n\
             use compiled_recipe_runner::{\n\
                 execute_recipe_single, CompiledRecipeStream, ExecLimits, RunnerError,\n\
                 STREAM_PORT_ORDER,\n\
             };\n\
             use moonwater_wasm_abi::{\n\
                 export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta,\n\
                 StreamSession,\n\
             };\n\n\
             fn map_runner_error(err: RunnerError) -> AbiError {\n\
                 match err.exit_code {\n\
                     3 => AbiError::config(err.message),\n\
                     4 => AbiError::limit(err.kind, err.message),\n\
                     _ => AbiError::input(err.kind, err.message, err.line, err.record),\n\
                 }\n\
             }\n\n\
             fn check_pinned_config(config_json: &[u8]) -> Result<(), AbiError> {\n\
                 if config_json.iter().all(|b| b.is_ascii_whitespace()) {\n\
                     return Ok(());\n\
                 }\n\
                 let text = std::str::from_utf8(config_json)\n\
                     .map_err(|_| AbiError::config(\"compiled recipe config must be valid UTF-8\"))?;\n\
                 let parsed = parse_json(text)\n\
                     .map_err(|e| AbiError::config(format!(\"invalid config JSON: {e}\")))?;\n\
                 match parsed {\n\
                     JsonValue::Object(map) if map.is_empty() => Ok(()),\n\
                     _ => Err(AbiError::config(\n\
                         \"compiled recipe parameters are pinned at build time; pass empty config `{}`\",\n\
                     )),\n\
                 }\n\
             }\n\n\
             fn saturate_usize(v: u64) -> usize {\n\
                 usize::try_from(v).unwrap_or(usize::MAX)\n\
             }\n\n\
             fn meta_to_exec_limits(meta: StreamMeta) -> ExecLimits {\n\
                 let defaults = ExecLimits::default();\n\
                 ExecLimits {\n\
                     max_record_bytes: saturate_usize(meta.effective_max_record_bytes()),\n\
                     max_line_bytes: saturate_usize(meta.effective_max_line_bytes()),\n\
                     max_records: saturate_usize(meta.effective_max_records()),\n\
                     max_distinct_kmers: defaults.max_distinct_kmers,\n\
                     max_leading_empty_lines: defaults.max_leading_empty_lines,\n\
                     max_input_bytes: saturate_usize(meta.effective_max_input_bytes()),\n\
                     max_output_bytes: saturate_usize(meta.effective_max_output_bytes()),\n\
                     max_decompressed_bytes: meta.effective_max_decompressed_bytes(),\n\
                     threads: 1,\n\
                 }\n\
             }\n\n\
             fn handle(input: &[u8], config_json: &[u8]) -> Result<Vec<u8>, AbiError> {\n\
                 check_pinned_config(config_json)?;\n\
                 let mut out = Vec::new();\n\
                 execute_recipe_single(Cursor::new(input), &mut out, &ExecLimits::default(), None)\n\
                     .map_err(map_runner_error)?;\n\
                 Ok(out)\n\
             }\n\n\
             struct CompiledRecipeStreamSession(CompiledRecipeStream);\n\n\
             impl StreamSession for CompiledRecipeStreamSession {\n\
                 fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {\n\
                     self.0.push(port, chunk, out).map_err(map_runner_error)\n\
                 }\n\n\
                 fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {\n\
                     self.0.end_port(port, out).map_err(map_runner_error)\n\
                 }\n\n\
                 fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {\n\
                     self.0.finish(out).map_err(map_runner_error)\n\
                 }\n\
             }\n\n\
             fn begin_compiled_stream(\n\
                 config_json: &[u8],\n\
                 meta: StreamMeta,\n\
             ) -> Result<Box<dyn StreamSession>, AbiError> {\n\
                 check_pinned_config(config_json)?;\n\
                 let stream = CompiledRecipeStream::new(meta_to_exec_limits(meta))\n\
                     .map_err(map_runner_error)?;\n\
                 Ok(Box::new(CompiledRecipeStreamSession(stream)))\n\
             }\n\n\
             export_moonwater_abi_v1!(handle);\n\
             export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_compiled_stream);\n",
        );
    }
    out
}

fn generate_readme(
    validated: &ValidatedRecipe,
    recipe_sha256: &str,
    opts: &CompileOptions,
    abi: &str,
    external_dependencies: i64,
) -> String {
    let input_example = if validated.has_explicit_inputs() {
        let mut names = BTreeSet::new();
        for b in &validated.inputs {
            names.insert(b.name.as_str());
        }
        names
            .into_iter()
            .map(|n| format!("--input-port {n}=<{n}>"))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        "--input <INPUT>".to_string()
    };

    let build_cmd = match opts.target {
        CompileTarget::Native => {
            "cargo build --release --offline -p compiled-recipe-runner --bin compiled-recipe"
        }
        CompileTarget::Wasm32Wasip1 => {
            "cargo build --release --offline --target wasm32-wasip1 -p compiled-recipe-runner --bin compiled-recipe"
        }
        CompileTarget::Wasm32UnknownUnknown => {
            "cargo build --release --offline --target wasm32-unknown-unknown -p compiled-recipe-wasm"
        }
    };

    format!(
        "# Compiled Recipe: `{id}` (`{ver}`)\n\
         \n\
         - **Recipe SHA-256:** `{recipe_sha256}`\n\
         - **Target:** `{target}` (`{abi}`)\n\
         - **Profile:** `{profile}`\n\
         - **External dependencies:** `{external_dependencies}`\n\
         - **License:** `MIT OR Apache-2.0`\n\
         - **Scientific validation:** `not-provided`\n\
         \n\
         ## Build\n\
         \n\
         ```bash\n\
         {build_cmd}\n\
         ```\n\
         \n\
         ## Run (native / WASI CLI)\n\
         \n\
         ```bash\n\
         ./artifact/compiled-recipe {input_example} --output <OUTPUT> --receipt <RECEIPT.json>\n\
         ```\n\
         \n\
         ## Inspect & Verify\n\
         \n\
         - Pass `--manifest` to print embedded build metadata.\n\
         - Pass `--inspect-intermediates <DIR>` to capture exact per-step intermediate bytes (`<step_id>.out`).\n\
         - Verify receipts with `moonwater verify-receipt <RECEIPT.json> --recipe recipe.json`.\n\
         \n\
         ## Provenance\n\
         \n\
         Generated offline by `moonwater compile-recipe` (Constitution Article 13 Phase D).\n\
         Whole-recipe scientific validation is `not-provided`; upstream conformance evidence\n\
         applies only to unmodified version-pinned component tools.\n",
        id = validated.id,
        ver = validated.version,
        target = opts.target.as_str(),
        profile = opts.profile.as_str(),
    )
}

/// Returns `(is_multi_port, call_expr_rust)` for a registered tool `(id, version)`.
///
/// Matches `crates/cli/src/registry.rs` direct typed Rust dispatch and PHI-safe
/// error mappings verbatim.
fn codegen_tool_call(tool_id: &str, tool_version: &str) -> Result<(bool, String), CliError> {
    let (is_multi, body) = match (tool_id, tool_version) {
        ("moonwater.allele-concordance", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_allele_concordance::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_allele_concordance::Limits::new(usize::try_from(limits.max_decompressed_bytes).unwrap_or(usize::MAX), limits.max_records);
    let sample_a = inputs.remove("sampleA").ok_or_else(|| RunnerError::usage("missing required input port `sampleA`").with_port("sampleA"))?;
    let sample_b = inputs.remove("sampleB").ok_or_else(|| RunnerError::usage("missing required input port `sampleB`").with_port("sampleB"))?;
    let summary = moonwater_allele_concordance::compare_allele_counts(sample_a, sample_b, &config, &lim).map_err(|err| {
        let port = err.port();
        let mut e = if matches!(err, moonwater_allele_concordance::Error::Io(_)) {
            RunnerError::io(err.to_string())
        } else if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            RunnerError::limit(err.kind_name(), err.to_string())
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), None, None)
        };
        if let Some(p) = port { e = e.with_port(p); }
        e
    })?;
    writer.write_all(summary.to_canonical_json().as_bytes()).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.bam-allele-counts", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_bam_allele_counts::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_allele_counts::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records).with_threads(limits.threads);
    let alignments_reader = inputs.remove("alignments").ok_or_else(|| RunnerError::usage("missing required input port `alignments`").with_port("alignments"))?;
    let sites_reader = inputs.remove("sites").ok_or_else(|| RunnerError::usage("missing required input port `sites`").with_port("sites"))?;
    let summary = moonwater_bam_allele_counts::compute_allele_counts(alignments_reader, sites_reader, &config, &lim).map_err(|err| {
        let mut e = match &err {
            moonwater_bam_allele_counts::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
            moonwater_bam_allele_counts::Error::Io(io_e) => RunnerError::io(io_e.to_string()),
            moonwater_bam_allele_counts::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => RunnerError::io(err.to_string()),
            moonwater_bam_allele_counts::Error::VcfIo(vcf_err) if kind_tag(&format!("{:?}", vcf_err.kind())) == "Io" => RunnerError::io(err.to_string()),
            _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
            _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),
        };
        if let Some(p) = err.port() { e = e.with_port_if_none(p); }
        e
    })?;
    writer.write_all(&summary.to_canonical_json_line()).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.bam-chimeric", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_bam_chimeric::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_chimeric::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records, moonwater_bam_chimeric::DEFAULT_MAX_UNIQUE_BREAKPOINTS).with_threads(limits.threads);
    let alignments_reader = inputs.remove("alignments").ok_or_else(|| RunnerError::usage("missing required input port `alignments`").with_port("alignments"))?;
    let genes_reader = inputs.remove("genes").ok_or_else(|| RunnerError::usage("missing required input port `genes`").with_port("genes"))?;
    let report = moonwater_bam_chimeric::extract_chimeric(alignments_reader, genes_reader, &config, &lim).map_err(|err| {
        match &err {
            moonwater_bam_chimeric::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
            moonwater_bam_chimeric::Error::Io(io_e) => RunnerError::io(io_e.to_string()),
            moonwater_bam_chimeric::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => RunnerError::io(err.to_string()),
            moonwater_bam_chimeric::Error::BedIo(bed_err) if kind_tag(&format!("{:?}", bed_err.kind())) == "Io" => RunnerError::io(err.to_string()),
            _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
            _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),
        }
    })?;
    writer.write_all(&report.to_canonical_json_line()).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.bam-depth", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_bam_depth::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_depth::Limits::new(limits.max_decompressed_bytes, moonwater_bam_depth::DEFAULT_MAX_TOTAL_TARGET_BASES, limits.max_line_bytes, limits.max_records).with_threads(limits.threads);
    let alignments_reader = inputs.remove("alignments").ok_or_else(|| RunnerError::usage("missing required input port `alignments`").with_port("alignments"))?;
    let targets_reader = inputs.remove("targets").ok_or_else(|| RunnerError::usage("missing required input port `targets`").with_port("targets"))?;
    let summary = moonwater_bam_depth::compute_depth(alignments_reader, targets_reader, &config, &lim).map_err(|err| {
        let mut e = match &err {
            moonwater_bam_depth::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
            moonwater_bam_depth::Error::Io(io_e) => RunnerError::io(io_e.to_string()),
            moonwater_bam_depth::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => RunnerError::io(err.to_string()),
            moonwater_bam_depth::Error::BedIo(bed_err) if kind_tag(&format!("{:?}", bed_err.kind())) == "Io" => RunnerError::io(err.to_string()),
            _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
            _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),
        };
        if let Some(p) = err.port() { e = e.with_port_if_none(p); }
        e
    })?;
    writer.write_all(&summary.to_canonical_json_line()).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.bam-cat", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bam_cat::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_cat::Limits::new(limits.max_decompressed_bytes);
    moonwater_bam_cat::concat_readers(std::iter::once(Ok(reader)), writer, &config, lim).map(|_| ()).map_err(|err| match &err {
        moonwater_bam_cat::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.file_index().map(|i| i as u64 + 1)),
    })
}"#,
        ),
        ("moonwater.bam-filter", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bam_filter::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_filter::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);
    moonwater_bam_filter::filter(reader, writer, &config, lim).map_err(|err| match &err {
        moonwater_bam_filter::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    })
}"#,
        ),
        ("moonwater.bam-index", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bam_index::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_index::Limits::new(limits.max_decompressed_bytes);
    moonwater_bam_index::index_reader(reader, writer, &config, lim).map(|_| ()).map_err(|err| match &err {
        moonwater_bam_index::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    })
}"#,
        ),
        ("moonwater.bam-mod-pileup", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bam_mod_pileup::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_mod_pileup::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);
    moonwater_bam_mod_pileup::pileup_to_writer(reader, writer, &config, lim).map(|_| ()).map_err(|err| match err {
        moonwater_bam_mod_pileup::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_bam_mod_pileup::Error::DecompressedTooLarge { .. }
        | moonwater_bam_mod_pileup::Error::TooManyReferences { .. }
        | moonwater_bam_mod_pileup::Error::RefNameTooLong { .. }
        | moonwater_bam_mod_pileup::Error::Overflow => RunnerError::limit(err.kind_name(), err.to_string()),
        moonwater_bam_mod_pileup::Error::Io(e) => RunnerError::io(e.to_string()),
        other => RunnerError::input(other.kind_name(), other.to_string(), None, other.record_index()),
    })
}"#,
        ),
        ("moonwater.bam-redact", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bam_redact::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_redact::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);
    moonwater_bam_redact::redact(reader, writer, &config, lim).map_err(|err| match &err {
        moonwater_bam_redact::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    })
}"#,
        ),
        ("moonwater.bam-stats", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bam_stats::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_stats::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);
    let stats = moonwater_bam_stats::analyze(reader, &config, lim).map_err(|err| match err {
        moonwater_bam_stats::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_bam_stats::Error::DecompressedTooLarge { .. }
        | moonwater_bam_stats::Error::TooManyReferences { .. }
        | moonwater_bam_stats::Error::RefNameTooLong { .. }
        | moonwater_bam_stats::Error::Overflow => RunnerError::limit(err.kind_name(), err.to_string()),
        moonwater_bam_stats::Error::Io(e) => RunnerError::io(e.to_string()),
        other => RunnerError::input(other.kind_name(), other.to_string(), None, other.record_index()),
    })?;
    writer.write_all(&stats.to_canonical_json()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.bam-umi-stats", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bam_umi_stats::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_umi_stats::Limits::new(limits.max_decompressed_bytes, moonwater_bam_umi_stats::DEFAULT_MAX_FAMILIES).with_threads(limits.threads);
    let stats = moonwater_bam_umi_stats::analyze(reader, &config, lim).map_err(|err| match err {
        moonwater_bam_umi_stats::Error::InvalidConfig(msg) => RunnerError::config(msg),
        e if e.is_limit() => RunnerError::limit(e.kind_name(), e.to_string()),
        other => RunnerError::input(other.kind_name(), other.to_string(), None, other.record_index()),
    })?;
    writer.write_all(&stats.to_canonical_json()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.bcf-to-vcf", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bcf_to_vcf::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bcf_to_vcf::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);
    moonwater_bcf_to_vcf::convert_reader(reader, writer, &config, lim).map(|_| ()).map_err(|err| match &err {
        moonwater_bcf_to_vcf::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    })
}"#,
        ),
        ("moonwater.bed-complement", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_bed_complement::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bed_complement::Limits::new(limits.max_line_bytes, limits.max_records);
    let intervals_reader = inputs.remove("intervals").ok_or_else(|| RunnerError::usage("missing required input port `intervals`").with_port("intervals"))?;
    let genome_reader = inputs.remove("genome").ok_or_else(|| RunnerError::usage("missing required input port `genome`").with_port("genome"))?;
    moonwater_bed_complement::complement_intervals(intervals_reader, genome_reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_bed_complement::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_bed_complement::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_bed_complement::Error::ChromNamingMismatch { .. } => RunnerError::input("chrom_naming_mismatch", err.to_string(), None, None),
        moonwater_bed_complement::Error::UnknownChrom { line, record, .. } => RunnerError::input("unknown_chrom", err.to_string(), Some(line), Some(record)).with_port("intervals"),
        moonwater_bed_complement::Error::CoordinateOutOfBounds { line, record, .. } => RunnerError::input("coordinate_out_of_bounds", err.to_string(), Some(line), Some(record)).with_port("intervals"),
        moonwater_bed_complement::Error::Io(io_err) => RunnerError::io(io_err.to_string()),
        moonwater_bed_complement::Error::BedIo { port, source } => {
            let mut m = map_bedio_err(&format!("{:?}", source.kind()), source.to_string(), source.line(), source.record_index());
            m.message = format!("port `{port}`: {}", m.message);
            m.with_port(port.to_string())
        }
        moonwater_bed_complement::Error::Genome(source) => {
            let mut m = map_genome_err(&format!("{:?}", source.kind()), source.to_string(), source.line(), source.record_index());
            m.message = format!("port `genome`: {}", m.message);
            m.with_port("genome")
        }
    })
}"#,
        ),
        ("moonwater.bed-intersect", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_bed_intersect::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bed_intersect::Limits::new(limits.max_line_bytes, limits.max_records);
    let reader_a = inputs.remove("a").ok_or_else(|| RunnerError::usage("missing required input port `a`").with_port("a"))?;
    let reader_b = inputs.remove("b").ok_or_else(|| RunnerError::usage("missing required input port `b`").with_port("b"))?;
    moonwater_bed_intersect::intersect_intervals(reader_a, reader_b, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_bed_intersect::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_bed_intersect::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_bed_intersect::Error::Io(io_err) => RunnerError::io(io_err.to_string()),
        moonwater_bed_intersect::Error::BedIo { port, source } => {
            let mut m = map_bedio_err(&format!("{:?}", source.kind()), source.to_string(), source.line(), source.record_index());
            m.message = format!("port `{port}`: {}", m.message);
            m.with_port(port.to_string())
        }
    })
}"#,
        ),
        ("moonwater.bed-liftover", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_bed_liftover::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bed_liftover::Limits::new(limits.max_line_bytes, limits.max_records, moonwater_bed_liftover::Limits::DEFAULT_MAX_CHAINS, moonwater_bed_liftover::Limits::DEFAULT_MAX_CHAIN_BLOCKS);
    let chains_reader = inputs.remove("chains").ok_or_else(|| RunnerError::usage("missing required input port `chains`").with_port("chains"))?;
    let intervals_reader = inputs.remove("intervals").ok_or_else(|| RunnerError::usage("missing required input port `intervals`").with_port("intervals"))?;
    moonwater_bed_liftover::liftover_intervals(chains_reader, intervals_reader, &mut writer, &config, &lim).map_err(|err| {
        let mut e = if err.is_io() {
            RunnerError::io(err.to_string())
        } else if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            let mut le = RunnerError::limit(err.kind_name(), err.to_string());
            le.line = err.line();
            le.record = err.record();
            le
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())
        };
        if let Some(p) = err.port() { e = e.with_port(p); }
        e
    })?;
    writer.flush().map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.bed-map", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_bed_map::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bed_map::Limits::new(limits.max_line_bytes, limits.max_records);
    let mut targets_reader = inputs.remove("targets").ok_or_else(|| RunnerError::usage("missing required input port `targets`").with_port("targets"))?;
    let mut values_reader = inputs.remove("values").ok_or_else(|| RunnerError::usage("missing required input port `values`").with_port("values"))?;
    let map_err = |err: moonwater_bed_map::Error| match err {
        moonwater_bed_map::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_bed_map::Error::InvalidValueColumn { line, record, .. } => RunnerError::input("invalid_value_column", err.to_string(), Some(line), Some(record)).with_port("values"),
        moonwater_bed_map::Error::InvalidNumericValue { line, record, .. } => RunnerError::input("invalid_numeric_value", err.to_string(), Some(line), Some(record)).with_port("values"),
        moonwater_bed_map::Error::ChromNamingMismatch { .. } => RunnerError::input("chrom_naming_mismatch", err.to_string(), None, None),
        moonwater_bed_map::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_bed_map::Error::Io(io_err) => RunnerError::io(io_err.to_string()),
        moonwater_bed_map::Error::BedIo { port, source } => {
            let mut m = map_bedio_err(&format!("{:?}", source.kind()), source.to_string(), source.line(), source.record_index());
            m.message = format!("port `{port}`: {}", m.message);
            m.with_port(port.to_string())
        }
    };
    let mut stream = moonwater_bed_map::BedMapStream::new(config, lim).map_err(map_err)?;
    loop {
        let buf = targets_reader.fill_buf().map_err(|e| RunnerError::io(format!("failed to read port `targets`: {e}")).with_port("targets"))?;
        let len = buf.len();
        if len == 0 { break; }
        stream.push_targets(buf).map_err(map_err)?;
        targets_reader.consume(len);
    }
    stream.end_targets().map_err(map_err)?;
    drop(targets_reader);
    loop {
        let buf = values_reader.fill_buf().map_err(|e| RunnerError::io(format!("failed to read port `values`: {e}")).with_port("values"))?;
        let len = buf.len();
        if len == 0 { break; }
        stream.push_values(buf).map_err(map_err)?;
        values_reader.consume(len);
    }
    stream.end_values().map_err(map_err)?;
    drop(values_reader);
    stream.finish(writer).map(|_| ()).map_err(map_err)
}"#,
        ),
        ("moonwater.bed-merge", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bed_merge::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bed_merge::Limits::new(limits.max_line_bytes, limits.max_records);
    moonwater_bed_merge::merge_intervals(reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_bed_merge::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_bed_merge::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_bed_merge::Error::BedIo(bed_err) => map_bedio_err(&format!("{:?}", bed_err.kind()), bed_err.to_string(), bed_err.line(), bed_err.record_index()),
    })
}"#,
        ),
        ("moonwater.bed-nuc", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_bed_nuc::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bed_nuc::Limits::new(limits.max_line_bytes, limits.max_record_bytes, limits.max_records, limits.max_input_bytes, limits.max_output_bytes);
    let intervals_reader = inputs.remove("intervals").ok_or_else(|| RunnerError::usage("missing required input port `intervals`").with_port("intervals"))?;
    let reference_reader = inputs.remove("reference").ok_or_else(|| RunnerError::usage("missing required input port `reference`").with_port("reference"))?;
    moonwater_bed_nuc::profile_intervals(intervals_reader, reference_reader, writer, &config, &lim).map(|_| ()).map_err(|err| {
        let port = err.port();
        let mapped = match err {
            moonwater_bed_nuc::Error::InvalidConfig(msg) => RunnerError::config(msg),
            other if other.is_limit() => RunnerError::limit(other.kind_name(), other.to_string()),
            other if other.is_io() => RunnerError::io(other.to_string()),
            other => RunnerError::input(other.kind_name(), other.to_string(), other.line(), other.record()),
        };
        match port { Some(p) => mapped.with_port(p), None => mapped }
    })
}"#,
        ),
        ("moonwater.bed-sample", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bed_sample::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bed_sample::Limits::new(limits.max_line_bytes, limits.max_records);
    moonwater_bed_sample::sample_intervals(reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_bed_sample::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_bed_sample::Error::InsufficientRecords { .. } => RunnerError::input("insufficient_records", err.to_string(), None, None),
        moonwater_bed_sample::Error::Io(e) => RunnerError::io(e.to_string()),
        moonwater_bed_sample::Error::BedIo(bed_err) => map_bedio_err(&format!("{:?}", bed_err.kind()), bed_err.to_string(), bed_err.line(), bed_err.record_index()),
    })
}"#,
        ),
        ("moonwater.bed-subtract", "0.1.0") => (
            true,
            r#"{
    let config = moonwater_bed_subtract::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bed_subtract::Limits::new(limits.max_line_bytes, limits.max_records);
    let b_reader = inputs.remove("b").ok_or_else(|| RunnerError::usage("missing required input port `b`").with_port("b"))?;
    let a_reader = inputs.remove("a").ok_or_else(|| RunnerError::usage("missing required input port `a`").with_port("a"))?;
    moonwater_bed_subtract::subtract_intervals(b_reader, a_reader, &mut writer, &config, &lim).map(|_| ()).map_err(|err| {
        if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            RunnerError::limit(err.kind_name(), err.to_string())
        } else if err.exit_code() == 1 {
            RunnerError::io(err.to_string())
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())
        }
    })
}"#,
        ),
        ("moonwater.fasta-index", "0.1.0") => (
            false,
            r#"{
    let config = moonwater_fasta_index::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_fasta_index::Limits::new(limits.max_line_bytes, limits.max_records);
    moonwater_fasta_index::index_fasta(reader, &mut writer, &config, &lim).map(|_| ()).map_err(|err| {
        if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            RunnerError::limit(err.kind_name(), err.to_string())
        } else if err.exit_code() == 1 {
            RunnerError::io(err.to_string())
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())
        }
    })
}"#,
        ),
        ("moonwater.bed-slop", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_bed_slop::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bed_slop::Limits::new(limits.max_line_bytes, limits.max_records);
    let intervals_reader = inputs.remove("intervals").ok_or_else(|| RunnerError::usage("missing required input port `intervals`").with_port("intervals"))?;
    let genome_reader = inputs.remove("genome").ok_or_else(|| RunnerError::usage("missing required input port `genome`").with_port("genome"))?;
    moonwater_bed_slop::slop_intervals(intervals_reader, genome_reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_bed_slop::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_bed_slop::Error::ChromNamingMismatch { .. } => RunnerError::input("chrom_naming_mismatch", err.to_string(), None, None),
        moonwater_bed_slop::Error::UnknownChrom { line, record, .. } => RunnerError::input("unknown_chrom", err.to_string(), Some(line), Some(record)).with_port("intervals"),
        moonwater_bed_slop::Error::CoordinateOutOfBounds { line, record, .. } => RunnerError::input("coordinate_out_of_bounds", err.to_string(), Some(line), Some(record)).with_port("intervals"),
        moonwater_bed_slop::Error::InvalidStrand { line, record } => RunnerError::input("invalid_strand", err.to_string(), Some(line), Some(record)).with_port("intervals"),
        moonwater_bed_slop::Error::Io(io_err) => RunnerError::io(io_err.to_string()),
        moonwater_bed_slop::Error::BedIo { port, source } => {
            let mut m = map_bedio_err(&format!("{:?}", source.kind()), source.to_string(), source.line(), source.record_index());
            m.message = format!("port `{port}`: {}", m.message);
            m.with_port(port.to_string())
        }
        moonwater_bed_slop::Error::Genome(source) => {
            let mut m = map_genome_err(&format!("{:?}", source.kind()), source.to_string(), source.line(), source.record_index());
            m.message = format!("port `genome`: {}", m.message);
            m.with_port("genome")
        }
    })
}"#,
        ),
        ("moonwater.bed-stats", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bed_stats::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bed_stats::Limits::new(limits.max_line_bytes, limits.max_records);
    let stats = moonwater_bed_stats::compute_bed_stats(reader, &config, &lim).map_err(|err| match err {
        moonwater_bed_stats::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_bed_stats::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_bed_stats::Error::BedIo(bed_err) => map_bedio_err(&format!("{:?}", bed_err.kind()), bed_err.to_string(), bed_err.line(), bed_err.record_index()),
    })?;
    writer.write_all(&stats.to_canonical_json()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.bed-windows", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bed_windows::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bed_windows::Limits::new(limits.max_line_bytes, limits.max_records, limits.max_input_bytes, limits.max_output_bytes);
    moonwater_bed_windows::generate_windows(reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_bed_windows::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_bed_windows::Error::InputTooLarge { .. } => RunnerError::limit("input_too_large", err.to_string()),
        moonwater_bed_windows::Error::OutputTooLarge { .. } => RunnerError::limit("output_too_large", err.to_string()),
        moonwater_bed_windows::Error::Io(e) => RunnerError::io(e.to_string()),
        moonwater_bed_windows::Error::Genome(source) => map_genome_err(&format!("{:?}", source.kind()), source.to_string(), source.line(), source.record_index()),
    })
}"#,
        ),
        ("moonwater.bgzf-compress", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_bgzf_compress::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bgzf_compress::Limits::new(limits.threads);
    moonwater_bgzf_compress::compress_with_limits(reader, &mut writer, &config, &lim).map_err(|err| match err {
        moonwater_bgzf_compress::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_bgzf_compress::Error::Io(e) => RunnerError::io(e.to_string()),
    })?;
    writer.flush().map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.chrom-rename", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_chrom_rename::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_chrom_rename::Limits::new(limits.max_line_bytes, limits.max_records, limits.max_input_bytes, limits.max_output_bytes);
    let input_reader = inputs.remove("input").ok_or_else(|| RunnerError::usage("missing required input port `input`").with_port("input"))?;
    let aliases_reader = inputs.remove("aliases").ok_or_else(|| RunnerError::usage("missing required input port `aliases`").with_port("aliases"))?;
    moonwater_chrom_rename::rename_chroms(input_reader, aliases_reader, writer, &config, &lim).map(|_| ()).map_err(|err| {
        let mut e = if err.is_io() {
            RunnerError::io(err.to_string())
        } else if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            let mut le = RunnerError::limit(err.kind_name(), err.to_string());
            le.line = err.line();
            le.record = err.record();
            le
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())
        };
        if let Some(p) = err.port() { e = e.with_port(p); }
        e
    })
}"#,
        ),
        ("moonwater.fastq-pair-check", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_fastq_pair_check::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_fastq_pair_check::Limits::new(limits.max_record_bytes, limits.max_records);
    let r1_reader = inputs.remove("r1").ok_or_else(|| RunnerError::usage("missing required input port `r1`").with_port("r1"))?;
    let r2_reader = inputs.remove("r2").ok_or_else(|| RunnerError::usage("missing required input port `r2`").with_port("r2"))?;
    let report = moonwater_fastq_pair_check::check_fastq_pairs(r1_reader, r2_reader, &config, &lim).map_err(|err| match err {
        moonwater_fastq_pair_check::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_fastq_pair_check::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_fastq_pair_check::Error::TooManyRecords { port, .. } => RunnerError::limit("too_many_records", err.to_string()).with_port(port.to_string()),
        moonwater_fastq_pair_check::Error::PairMismatch(mismatch) => RunnerError::input("pair_mismatch", format!("pair mismatch ({}) at record {}", mismatch.kind, mismatch.record), None, Some(mismatch.record)),
        moonwater_fastq_pair_check::Error::InvalidReadId { port, record, .. } => RunnerError::input("invalid_read_id", err.to_string(), None, Some(record)).with_port(port.to_string()),
        moonwater_fastq_pair_check::Error::SeqIo { port, source } => {
            let mut m = map_seqio_err(&format!("{:?}", source.kind()), source.to_string(), source.line(), source.record_index());
            m.message = format!("port `{port}`: {}", m.message);
            m.with_port(port.to_string())
        }
    })?;
    writer.write_all(&report.to_canonical_json()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.gff-stats", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_gff_stats::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_gff_stats::Limits::new(limits.max_line_bytes, limits.max_records);
    let stats = moonwater_gff_stats::compute_gff_stats(reader, &config, &lim).map_err(|err| match err {
        moonwater_gff_stats::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_gff_stats::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_gff_stats::Error::GffIo(gff_err) => map_gffio_err(&format!("{:?}", gff_err.kind()), gff_err.to_string(), gff_err.line(), gff_err.record_index()),
    })?;
    writer.write_all(&stats.to_canonical_json()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.gff-to-bed", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_gff_to_bed::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_gff_to_bed::Limits::new(limits.max_line_bytes, limits.max_records);
    moonwater_gff_to_bed::gff_to_bed(reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_gff_to_bed::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_gff_to_bed::Error::Io(io_err) => RunnerError::io(io_err.to_string()),
        moonwater_gff_to_bed::Error::GffIo(gff_err) => map_gffio_err(&format!("{:?}", gff_err.kind()), gff_err.to_string(), gff_err.line(), gff_err.record_index()),
    })
}"#,
        ),
        ("moonwater.gzip-decompress", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_gzip_decompress::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_gzip_decompress::Limits::new(limits.max_output_bytes);
    moonwater_gzip_decompress::decompress(reader, &mut writer, &config, &lim).map_err(|err| match err {
        moonwater_gzip_decompress::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_gzip_decompress::Error::EmptyInput => RunnerError::input("empty_input", err.to_string(), None, None),
        moonwater_gzip_decompress::Error::InvalidGzip(_) => RunnerError::input("invalid_gzip", err.to_string(), None, None),
        moonwater_gzip_decompress::Error::OutputTooLarge { .. } => RunnerError::limit("output_too_large", err.to_string()),
        moonwater_gzip_decompress::Error::Io(e) => RunnerError::io(e.to_string()),
    })?;
    writer.flush().map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.mlp-infer", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_mlp_infer::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_mlp_infer::Limits::new(moonwater_mlp_infer::Limits::DEFAULT_MAX_HEADER_BYTES, limits.max_input_bytes, limits.max_input_bytes, limits.max_line_bytes, limits.max_records, limits.max_output_bytes);
    let model_reader = inputs.remove("model").ok_or_else(|| RunnerError::usage("missing required input port `model`").with_port("model"))?;
    let features_reader = inputs.remove("features").ok_or_else(|| RunnerError::usage("missing required input port `features`").with_port("features"))?;
    moonwater_mlp_infer::infer(model_reader, features_reader, &mut writer, &config, &lim).map_err(|err| {
        if matches!(err, moonwater_mlp_infer::Error::Io(_)) {
            RunnerError::io(err.to_string())
        } else if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            let mut le = RunnerError::limit(err.kind_name(), err.to_string());
            le.line = err.line();
            le.record = err.record();
            le
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())
        }
    })?;
    writer.flush().map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.mod-pileup-merge", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_mod_pileup_merge::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_mod_pileup_merge::Limits::new(limits.max_line_bytes, limits.max_records as u64, limits.max_records);
    let left_reader = inputs.remove("left").ok_or_else(|| RunnerError::usage("missing required input port `left`").with_port("left"))?;
    let right_reader = inputs.remove("right").ok_or_else(|| RunnerError::usage("missing required input port `right`").with_port("right"))?;
    moonwater_mod_pileup_merge::merge_pileups(left_reader, right_reader, &mut writer, &config, &lim).map_err(|err| {
        let mut e = if matches!(err, moonwater_mod_pileup_merge::Error::Io(_)) {
            RunnerError::io(err.to_string())
        } else if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            let mut le = RunnerError::limit(err.kind_name(), err.to_string());
            le.line = err.line();
            le.record = err.record();
            le
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())
        };
        if let Some(p) = err.port() { e = e.with_port(p); }
        e
    })?;
    writer.flush().map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.redact", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_redact::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_redact::Limits::new(limits.max_record_bytes, limits.max_line_bytes, limits.max_records);
    moonwater_redact::redact(reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_redact::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_redact::Error::TooManyRecords { .. } => RunnerError::limit("too_many_records", err.to_string()),
        moonwater_redact::Error::CoordinateOverflow { line, record } => {
            let mut e = RunnerError::limit("coordinate_overflow", err.to_string());
            e.line = line;
            e.record = record;
            e
        }
        moonwater_redact::Error::Io(e) => RunnerError::io(e.to_string()),
        moonwater_redact::Error::SeqIo(seq_err) => map_seqio_err(&format!("{:?}", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),
        moonwater_redact::Error::BedIo(bed_err) => map_bedio_err(&format!("{:?}", bed_err.kind()), bed_err.to_string(), bed_err.line(), bed_err.record_index()),
        moonwater_redact::Error::VcfIo(vcf_err) => map_vcfio_err(&format!("{:?}", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()),
    })
}"#,
        ),
        ("moonwater.seq-detect", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_seq_detect::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_seq_detect::Limits::new(limits.max_leading_empty_lines);
    let det = moonwater_seq_detect::detect_format(reader, &config, &lim).map_err(|err| match err {
        moonwater_seq_detect::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_seq_detect::Error::TooManyLeadingEmptyLines { .. } => RunnerError::limit("too_many_leading_empty_lines", err.to_string()),
        moonwater_seq_detect::Error::Io(io_err) => RunnerError::io(io_err.to_string()),
    })?;
    writer.write_all(&det.to_canonical_json()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.seq-filter", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_seq_filter::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_seq_filter::Limits::new(limits.max_record_bytes).with_threads(limits.threads);
    moonwater_seq_filter::filter_sequences(reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_seq_filter::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_seq_filter::Error::SeqIo(seq_err) => map_seqio_err(&format!("{:?}", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),
    })
}"#,
        ),
        ("moonwater.seq-kmer", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_seq_kmer::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_seq_kmer::Limits::new(limits.max_record_bytes, limits.max_distinct_kmers).with_threads(limits.threads);
    let counts = moonwater_seq_kmer::count_kmers(reader, &config, &lim).map_err(|err| match err {
        moonwater_seq_kmer::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_seq_kmer::Error::InvalidBase { record, .. } => RunnerError::input("invalid_base", err.to_string(), None, Some(record)),
        moonwater_seq_kmer::Error::TooManyDistinctKmers { .. } => RunnerError::limit("too_many_distinct_kmers", err.to_string()),
        moonwater_seq_kmer::Error::CountOverflow => RunnerError::limit("count_overflow", err.to_string()),
        moonwater_seq_kmer::Error::SeqIo(seq_err) => map_seqio_err(&format!("{:?}", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),
    })?;
    writer.write_all(&counts.to_canonical_json()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.seq-qual", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_seq_qual::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_seq_qual::Limits::new(limits.max_record_bytes).with_threads(limits.threads);
    let summary = moonwater_seq_qual::compute_qual_summary(reader, &config, &lim).map_err(|err| match err {
        moonwater_seq_qual::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_seq_qual::Error::InvalidQualityScore { record, .. } => RunnerError::input("invalid_quality_score", err.to_string(), None, Some(record)),
        moonwater_seq_qual::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_seq_qual::Error::SeqIo(seq_err) => map_seqio_err(&format!("{:?}", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),
    })?;
    writer.write_all(&summary.to_canonical_json()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.seq-revcomp", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_seq_revcomp::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_seq_revcomp::Limits::new(limits.max_record_bytes).with_threads(limits.threads);
    moonwater_seq_revcomp::revcomp_sequences(reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_seq_revcomp::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_seq_revcomp::Error::InvalidAlphabetByte { record, .. } => RunnerError::input("invalid_alphabet_byte", err.to_string(), None, Some(record)),
        moonwater_seq_revcomp::Error::SeqIo(seq_err) => map_seqio_err(&format!("{:?}", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),
    })
}"#,
        ),
        ("moonwater.seq-stats", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_seq_stats::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_seq_stats::Limits::new(limits.max_record_bytes, limits.max_records).with_threads(limits.threads);
    let stats = moonwater_seq_stats::compute_stats(reader, &config, &lim).map_err(|err| match err {
        moonwater_seq_stats::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_seq_stats::Error::TooManyRecords { .. } => RunnerError::limit("too_many_records", err.to_string()),
        moonwater_seq_stats::Error::LengthOverflow => RunnerError::limit("length_overflow", err.to_string()),
        moonwater_seq_stats::Error::SeqIo(seq_err) => map_seqio_err(&format!("{:?}", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),
    })?;
    writer.write_all(&stats.to_canonical_json()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.seq-trim", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_seq_trim::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_seq_trim::Limits::new(limits.max_record_bytes, limits.max_records).with_threads(limits.threads);
    moonwater_seq_trim::trim_reads(reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_seq_trim::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_seq_trim::Error::InvalidQualityScore { record, .. } => RunnerError::input("invalid_quality_score", err.to_string(), None, Some(record)),
        moonwater_seq_trim::Error::TooManyRecords { .. } => RunnerError::limit("too_many_records", err.to_string()),
        moonwater_seq_trim::Error::SeqIo(seq_err) => map_seqio_err(&format!("{:?}", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),
    })
}"#,
        ),
        ("moonwater.vcf-bed-intersect", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_vcf_bed_intersect::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_vcf_bed_intersect::Limits::new(limits.max_line_bytes, limits.max_records);
    let regions_reader = inputs.remove("regions").ok_or_else(|| RunnerError::usage("missing required input port `regions`").with_port("regions"))?;
    let variants_reader = inputs.remove("variants").ok_or_else(|| RunnerError::usage("missing required input port `variants`").with_port("variants"))?;
    moonwater_vcf_bed_intersect::intersect_vcf_bed(variants_reader, regions_reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_vcf_bed_intersect::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_vcf_bed_intersect::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_vcf_bed_intersect::Error::ChromNamingMismatch { .. } => RunnerError::input("chrom_naming_mismatch", err.to_string(), None, None),
        moonwater_vcf_bed_intersect::Error::Io(io_err) => RunnerError::io(io_err.to_string()),
        moonwater_vcf_bed_intersect::Error::BedIo(bed_err) => {
            let mut m = map_bedio_err(&format!("{:?}", bed_err.kind()), bed_err.to_string(), bed_err.line(), bed_err.record_index());
            m.message = format!("port `regions`: {}", m.message);
            m.with_port("regions")
        }
        moonwater_vcf_bed_intersect::Error::VcfIo(vcf_err) => {
            let mut m = map_vcfio_err(&format!("{:?}", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index());
            m.message = format!("port `variants`: {}", m.message);
            m.with_port("variants")
        }
    })
}"#,
        ),
        ("moonwater.vcf-concordance", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_vcf_concordance::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_vcf_concordance::Limits::new(limits.max_line_bytes, limits.max_records);
    let truth_reader = inputs.remove("truth").ok_or_else(|| RunnerError::usage("missing required input port `truth`").with_port("truth"))?;
    let query_reader = inputs.remove("query").ok_or_else(|| RunnerError::usage("missing required input port `query`").with_port("query"))?;
    let report = moonwater_vcf_concordance::compare_vcf(truth_reader, query_reader, &config, &lim).map_err(|err| match err {
        moonwater_vcf_concordance::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_vcf_concordance::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_vcf_concordance::Error::ChromNamingMismatch { .. } => RunnerError::input("chrom_naming_mismatch", err.to_string(), None, None),
        moonwater_vcf_concordance::Error::MissingSample { port, .. } => RunnerError::input("missing_sample", err.to_string(), None, None).with_port(port.to_string()),
        moonwater_vcf_concordance::Error::UnsortedInput { port, line, record, .. } => RunnerError::input("unsorted_input", err.to_string(), Some(line), Some(record)).with_port(port.to_string()),
        moonwater_vcf_concordance::Error::VcfIo { port, source } => {
            let mut m = map_vcfio_err(&format!("{:?}", source.kind()), source.to_string(), source.line(), source.record_index());
            m.message = format!("port `{port}`: {}", m.message);
            m.with_port(port.to_string())
        }
    })?;
    writer.write_all(&report.to_canonical_json_line()).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.vcf-filter", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_vcf_filter::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_vcf_filter::Limits::new(limits.max_line_bytes, limits.max_records).with_threads(limits.threads);
    moonwater_vcf_filter::filter_vcf(reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_vcf_filter::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_vcf_filter::Error::InvalidQual { line, record, .. } => RunnerError::input("invalid_qual", format!("invalid VCF QUAL value; expected `.` or a non-negative finite decimal number (line {line}) (record {record})"), Some(line), Some(record)),
        moonwater_vcf_filter::Error::MissingSample { .. } => RunnerError::input("missing_sample", err.to_string(), None, None),
        moonwater_vcf_filter::Error::InvalidFormatValue { line, record, .. } => RunnerError::input("invalid_format_value", err.to_string(), Some(line), Some(record)),
        moonwater_vcf_filter::Error::Io(io_err) => RunnerError::io(io_err.to_string()),
        moonwater_vcf_filter::Error::VcfIo(vcf_err) => map_vcfio_err(&format!("{:?}", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()),
    })
}"#,
        ),
        ("moonwater.vcf-normalize", "1.0.0") => (
            true,
            r#"{
    let config = moonwater_vcf_normalize::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_vcf_normalize::Limits::new(limits.max_line_bytes, limits.max_record_bytes, moonwater_vcf_normalize::Limits::DEFAULT_MAX_REFERENCE_BYTES, limits.max_records);
    let reference_reader = inputs.remove("reference").ok_or_else(|| RunnerError::usage("missing required input port `reference`").with_port("reference"))?;
    let variants_reader = inputs.remove("variants").ok_or_else(|| RunnerError::usage("missing required input port `variants`").with_port("variants"))?;
    moonwater_vcf_normalize::normalize_vcf(variants_reader, reference_reader, writer, &config, &lim).map(|_| ()).map_err(|err| match err {
        moonwater_vcf_normalize::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_vcf_normalize::Error::Overflow => RunnerError::limit("overflow", err.to_string()).with_port("variants"),
        moonwater_vcf_normalize::Error::TooManyReferenceContigs { .. } => RunnerError::limit("too_many_records", err.to_string()).with_port("reference"),
        moonwater_vcf_normalize::Error::ReferenceTooLarge { .. } => RunnerError::limit("reference_too_large", err.to_string()).with_port("reference"),
        moonwater_vcf_normalize::Error::EmptyReference => RunnerError::input("empty_reference", err.to_string(), None, None).with_port("reference"),
        moonwater_vcf_normalize::Error::InvalidRefChrom { record } => RunnerError::input("invalid_chrom", err.to_string(), None, Some(record)).with_port("reference"),
        moonwater_vcf_normalize::Error::DuplicateChrom { record, .. } => RunnerError::input("duplicate_chrom", err.to_string(), None, Some(record)).with_port("reference"),
        moonwater_vcf_normalize::Error::ChromNamingMismatch { .. } => RunnerError::input("chrom_naming_mismatch", err.to_string(), None, None),
        moonwater_vcf_normalize::Error::UnknownChrom { line, record, .. } => RunnerError::input("unknown_chrom", err.to_string(), Some(line), Some(record)).with_port("variants"),
        moonwater_vcf_normalize::Error::CoordinateOutOfBounds { line, record, .. } => RunnerError::input("coordinate_out_of_bounds", err.to_string(), Some(line), Some(record)).with_port("variants"),
        moonwater_vcf_normalize::Error::RefMismatch { line, record, .. } => RunnerError::input("ref_mismatch", err.to_string(), Some(line), Some(record)).with_port("variants"),
        moonwater_vcf_normalize::Error::Io(io_err) => RunnerError::io(io_err.to_string()),
        moonwater_vcf_normalize::Error::Fai(fai_err) => {
            if fai_err.is_io() {
                RunnerError::io(fai_err.to_string()).with_port("reference")
            } else if fai_err.is_limit() {
                RunnerError::limit("limit_exceeded", fai_err.to_string()).with_port("reference")
            } else {
                RunnerError::input("invalid_fai", fai_err.to_string(), None, None).with_port("reference")
            }
        }
        moonwater_vcf_normalize::Error::SeqIo(seq_err) => {
            let mut m = map_seqio_err(&format!("{:?}", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index());
            m.message = format!("port `reference`: {}", m.message);
            m.with_port("reference")
        }
        moonwater_vcf_normalize::Error::VcfIo(vcf_err) => {
            let mut m = map_vcfio_err(&format!("{:?}", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index());
            m.message = format!("port `variants`: {}", m.message);
            m.with_port("variants")
        }
    })
}"#,
        ),
        ("moonwater.vcf-stats", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_vcf_stats::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_vcf_stats::Limits::new(limits.max_line_bytes, limits.max_records).with_threads(limits.threads);
    let stats = moonwater_vcf_stats::compute_vcf_stats(reader, &config, &lim).map_err(|err| match err {
        moonwater_vcf_stats::Error::InvalidConfig(msg) => RunnerError::config(msg),
        moonwater_vcf_stats::Error::Overflow => RunnerError::limit("overflow", err.to_string()),
        moonwater_vcf_stats::Error::VcfIo(vcf_err) => map_vcfio_err(&format!("{:?}", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()),
    })?;
    writer.write_all(&stats.to_canonical_json()).and_then(|()| writer.write_all(b"\n")).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.vcf-to-bcf", "1.0.0") => (
            false,
            r#"{
    let config = moonwater_vcf_to_bcf::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_vcf_to_bcf::Limits::new(limits.max_line_bytes, limits.max_records as u64).with_threads(limits.threads);
    moonwater_vcf_to_bcf::convert_reader(reader, writer, &config, lim).map(|_| ()).map_err(|err| match &err {
        moonwater_vcf_to_bcf::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    })
}"#,
        ),
        ("moonwater.vcf-query", "0.1.0") => (
            false,
            r#"{
    let config = moonwater_vcf_query::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_vcf_query::Limits::new(limits.max_line_bytes, limits.max_records);
    moonwater_vcf_query::query_vcf(reader, writer, &config, &lim).map(|_| ()).map_err(|err| {
        if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            RunnerError::limit(err.kind_name(), err.to_string())
        } else if err.exit_code() == 1 {
            RunnerError::io(err.to_string())
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())
        }
    })
}"#,
        ),
        ("moonwater.vcf-concat", "0.1.0") => (
            false,
            r#"{
    let config = moonwater_vcf_concat::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_vcf_concat::Limits::new(limits.max_line_bytes, limits.max_records);
    moonwater_vcf_concat::concat_readers(std::iter::once(reader), writer, &config, lim).map_err(|err| match &err {
        moonwater_vcf_concat::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record()),
    })
}"#,
        ),
        ("moonwater.tabix-index", "0.1.0") => (
            false,
            r#"{
    let config = moonwater_tabix_index::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_tabix_index::Limits::new(limits.max_decompressed_bytes);
    moonwater_tabix_index::index_reader(reader, writer, &config, lim).map_err(|err| match &err {
        moonwater_tabix_index::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),
    })
}"#,
        ),
        ("moonwater.bam-time-slice", "0.1.0") => (
            false,
            r#"{
    let config = moonwater_bam_time_slice::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_time_slice::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);
    moonwater_bam_time_slice::slice(reader, writer, &config, lim).map_err(|err| match &err {
        moonwater_bam_time_slice::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    })
}"#,
        ),
        ("moonwater.bam-longread-qc", "0.1.0") => (
            true,
            r#"{
    let config = moonwater_bam_longread_qc::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_longread_qc::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records).with_threads(limits.threads);
    let alignments_reader = inputs.remove("alignments").ok_or_else(|| RunnerError::usage("missing required input port `alignments`").with_port("alignments"))?;
    let targets_reader = inputs.remove("targets").ok_or_else(|| RunnerError::usage("missing required input port `targets`").with_port("targets"))?;
    let summary = moonwater_bam_longread_qc::compute_qc(alignments_reader, targets_reader, &config, &lim).map_err(|err| match &err {
        moonwater_bam_longread_qc::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        moonwater_bam_longread_qc::Error::Io(io_e) => RunnerError::io(io_e.to_string()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),
    })?;
    writer.write_all(&summary.to_canonical_json_line()).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.bam-bin-counts", "0.1.0") => (
            true,
            r#"{
    let config = moonwater_bam_bin_counts::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_bin_counts::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records);
    let alignments_reader = inputs.remove("alignments").ok_or_else(|| RunnerError::usage("missing required input port `alignments`").with_port("alignments"))?;
    let windows_reader = inputs.remove("windows").ok_or_else(|| RunnerError::usage("missing required input port `windows`").with_port("windows"))?;
    let res = moonwater_bam_bin_counts::count_bins(alignments_reader, windows_reader, &config, &lim).map_err(|err| match &err {
        moonwater_bam_bin_counts::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        moonwater_bam_bin_counts::Error::Io(io_e) => RunnerError::io(io_e.to_string()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),
    })?;
    writer.write_all(&res.to_tsv_bytes()).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.linear-infer", "0.1.0") => (
            true,
            r#"{
    let config = moonwater_linear_infer::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let max_b = usize::try_from(limits.max_decompressed_bytes).unwrap_or(usize::MAX);
    let lim = moonwater_linear_infer::Limits::new(4 * 1024 * 1024, max_b, max_b, limits.max_line_bytes, limits.max_records);
    let model_reader = inputs.remove("model").ok_or_else(|| RunnerError::usage("missing required input port `model`").with_port("model"))?;
    let features_reader = inputs.remove("features").ok_or_else(|| RunnerError::usage("missing required input port `features`").with_port("features"))?;
    let report = moonwater_linear_infer::infer(model_reader, features_reader, &config, &lim).map_err(|err| {
        if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            RunnerError::limit(err.kind_name(), err.to_string())
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), err.line(), None)
        }
    })?;
    writer.write_all(&report.to_canonical_json()).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.mod-pileup-to-features", "0.1.0") => (
            true,
            r#"{
    let config = moonwater_mod_pileup_to_features::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_mod_pileup_to_features::Limits::new(limits.max_line_bytes, limits.max_records, limits.max_records.max(100_000_000));
    let manifest_reader = inputs.remove("manifest").ok_or_else(|| RunnerError::usage("missing required input port `manifest`").with_port("manifest"))?;
    let pileup_reader = inputs.remove("pileup").ok_or_else(|| RunnerError::usage("missing required input port `pileup`").with_port("pileup"))?;
    let res = moonwater_mod_pileup_to_features::project(manifest_reader, pileup_reader, &config, &lim).map_err(|err| {
        if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            RunnerError::limit(err.kind_name(), err.to_string())
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), err.line(), None)
        }
    })?;
    writer.write_all(&res.to_output_bytes(&config)).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.vcf-phase-stats", "0.1.0") => (
            false,
            r#"{
    let config = moonwater_vcf_phase_stats::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_vcf_phase_stats::Limits::new(limits.max_line_bytes, limits.max_records);
    let summary = moonwater_vcf_phase_stats::compute_phase_stats(reader, &config, &lim).map_err(|err| {
        if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            RunnerError::limit(err.kind_name(), err.to_string())
        } else if err.exit_code() == 1 {
            RunnerError::io(err.to_string())
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())
        }
    })?;
    writer.write_all(&summary.to_canonical_json_line()).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        ("moonwater.bam-merge", "0.1.0") => (
            false,
            r#"{
    let config = moonwater_bam_merge::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_merge::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);
    moonwater_bam_merge::merge_readers(vec![reader], writer, &config, lim).map(|_| ()).map_err(|err| match &err {
        moonwater_bam_merge::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        moonwater_bam_merge::Error::TooFewInputItems | moonwater_bam_merge::Error::UnterminatedStreamItem => RunnerError::config_kind(err.kind_name(), err.to_string()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    })
}"#,
        ),
        ("moonwater.bam-sort", "0.1.0") => (
            false,
            r#"{
    let config = moonwater_bam_sort::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let lim = moonwater_bam_sort::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);
    moonwater_bam_sort::sort(reader, writer, &config, &lim).map(|_| ()).map_err(|err| match &err {
        moonwater_bam_sort::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),
        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),
        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),
        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    })
}"#,
        ),
        ("moonwater.tree-infer", "0.1.0") => (
            true,
            r#"{
    let config = moonwater_tree_infer::parse_config(config_json).map_err(|e| RunnerError::config(e.to_string()))?;
    let max_b = usize::try_from(limits.max_decompressed_bytes).unwrap_or(usize::MAX);
    let mut lim = moonwater_tree_infer::Limits::default();
    lim.max_model_bytes = max_b;
    lim.max_input_bytes = max_b;
    lim.max_line_bytes = limits.max_line_bytes;
    lim.max_records = limits.max_records;
    let model_reader = inputs.remove("model").ok_or_else(|| RunnerError::usage("missing required input port `model`").with_port("model"))?;
    let features_reader = inputs.remove("features").ok_or_else(|| RunnerError::usage("missing required input port `features`").with_port("features"))?;
    let report = moonwater_tree_infer::infer(model_reader, features_reader, &config, &lim).map_err(|err| {
        if err.is_config() {
            RunnerError::config(err.to_string())
        } else if err.is_limit() {
            RunnerError::limit(err.kind_name(), err.to_string())
        } else {
            RunnerError::input(err.kind_name(), err.to_string(), err.line(), None)
        }
    })?;
    writer.write_all(&report.to_canonical_json()).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {e}")))
}"#,
        ),
        _ => {
            return Err(CliError::config(format!(
                "no compile-recipe codegen wired for {tool_id}@{tool_version}"
            ))
            .with_tool(tool_id));
        }
    };
    Ok((is_multi, body.to_string()))
}

struct StreamToolSpec {
    variant: &'static str,
    state_type: &'static str,
    err_mapper_def: &'static str,
    init_expr: &'static str,
    /// Body with `s`, `port`, `chunk`, `target_out` in scope. Returns `Result<(), RunnerError>`.
    push_body: &'static str,
    /// Body with `s_opt` (`&mut Option<_>` or `&mut TwoPortState<_>`), `port`, `target_out` in scope.
    /// Evaluates to `Result<bool, RunnerError>` where `bool` is `just_finished`.
    end_body: &'static str,
}

fn stream_tool_spec(tool_id: &str, tool_version: &str) -> Option<StreamToolSpec> {
    let spec = match (tool_id, tool_version) {
        ("moonwater.bam-filter", "1.0.0") => StreamToolSpec {
            variant: "BamFilter",
            state_type: "Option<moonwater_bam_filter::BamFilterStream>",
            err_mapper_def: "fn map_stream_bam_filter(err: moonwater_bam_filter::Error) -> RunnerError {\n    match &err {\n        moonwater_bam_filter::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bam_filter::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_filter::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);\n    StepState::BamFilter(Some(moonwater_bam_filter::BamFilterStream::new(config, lim).map_err(map_stream_bam_filter)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_bam_filter)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_bam_filter)?; Ok(true) }",
        },
        ("moonwater.bam-index", "1.0.0") => StreamToolSpec {
            variant: "BamIndex",
            state_type: "Option<moonwater_bam_index::BamIndexStream>",
            err_mapper_def: "fn map_stream_bam_index(err: moonwater_bam_index::Error) -> RunnerError {\n    match &err {\n        moonwater_bam_index::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bam_index::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_index::Limits::new(limits.max_decompressed_bytes);\n    StepState::BamIndex(Some(moonwater_bam_index::BamIndexStream::new(config, lim).map_err(map_stream_bam_index)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_bam_index)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_bam_index)?; Ok(true) }",
        },
        ("moonwater.bam-redact", "1.0.0") => StreamToolSpec {
            variant: "BamRedact",
            state_type: "Option<moonwater_bam_redact::BamRedactStream>",
            err_mapper_def: "fn map_stream_bam_redact(err: moonwater_bam_redact::Error) -> RunnerError {\n    match &err {\n        moonwater_bam_redact::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bam_redact::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_redact::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);\n    StepState::BamRedact(Some(moonwater_bam_redact::BamRedactStream::new(config, lim).map_err(map_stream_bam_redact)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_bam_redact)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_bam_redact)?; Ok(true) }",
        },
        ("moonwater.bcf-to-vcf", "1.0.0") => StreamToolSpec {
            variant: "BcfToVcf",
            state_type: "Option<moonwater_bcf_to_vcf::BcfToVcfStream>",
            err_mapper_def: "fn map_stream_bcf_to_vcf(err: moonwater_bcf_to_vcf::Error) -> RunnerError {\n    match &err {\n        moonwater_bcf_to_vcf::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bcf_to_vcf::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bcf_to_vcf::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);\n    StepState::BcfToVcf(Some(moonwater_bcf_to_vcf::BcfToVcfStream::new(config, lim)))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_bcf_to_vcf)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_bcf_to_vcf)?; Ok(true) }",
        },
        ("moonwater.gzip-decompress", "1.0.0") => StreamToolSpec {
            variant: "GzipDecompress",
            state_type: "Option<moonwater_gzip_decompress::PushDecompressor>",
            err_mapper_def: "fn map_stream_gzip_decompress(err: moonwater_gzip_decompress::Error) -> RunnerError {\n    match err {\n        moonwater_gzip_decompress::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_gzip_decompress::Error::EmptyInput => RunnerError::input(\"empty_input\", err.to_string(), None, None),\n        moonwater_gzip_decompress::Error::InvalidGzip(_) => RunnerError::input(\"invalid_gzip\", err.to_string(), None, None),\n        moonwater_gzip_decompress::Error::OutputTooLarge { .. } => RunnerError::limit(\"output_too_large\", err.to_string()),\n        moonwater_gzip_decompress::Error::Io(e) => RunnerError::io(e.to_string()),\n    }\n}",
            init_expr: "{\n    let _config = moonwater_gzip_decompress::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    StepState::GzipDecompress(Some(moonwater_gzip_decompress::PushDecompressor::new(limits.max_decompressed_bytes)))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push_into(chunk, target_out).map_err(map_stream_gzip_decompress)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; let (rem, _report) = s.finish().map_err(map_stream_gzip_decompress)?; target_out.extend_from_slice(&rem); Ok(true) }",
        },
        ("moonwater.redact", "1.0.0") => StreamToolSpec {
            variant: "Redact",
            state_type: "Option<moonwater_redact::RedactStream>",
            err_mapper_def: "fn map_stream_redact(err: moonwater_redact::Error) -> RunnerError {\n    match err {\n        moonwater_redact::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_redact::Error::TooManyRecords { .. } => RunnerError::limit(\"too_many_records\", err.to_string()),\n        moonwater_redact::Error::CoordinateOverflow { line, record } => { let mut e = RunnerError::limit(\"coordinate_overflow\", err.to_string()); e.line = line; e.record = record; e }\n        moonwater_redact::Error::Io(e) => RunnerError::io(e.to_string()),\n        moonwater_redact::Error::SeqIo(seq_err) => map_seqio_err(&format!(\"{:?}\", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),\n        moonwater_redact::Error::BedIo(bed_err) => map_bedio_err(&format!(\"{:?}\", bed_err.kind()), bed_err.to_string(), bed_err.line(), bed_err.record_index()),\n        moonwater_redact::Error::VcfIo(vcf_err) => map_vcfio_err(&format!(\"{:?}\", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_redact::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_redact::Limits::new(limits.max_record_bytes, limits.max_line_bytes, limits.max_records);\n    StepState::Redact(Some(moonwater_redact::RedactStream::new(config, &lim)))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_redact)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_redact)?; Ok(true) }",
        },
        ("moonwater.seq-filter", "1.0.0") => StreamToolSpec {
            variant: "SeqFilter",
            state_type: "Option<moonwater_seq_filter::FilterStream>",
            err_mapper_def: "fn map_stream_seq_filter(err: moonwater_seq_filter::Error) -> RunnerError {\n    match err {\n        moonwater_seq_filter::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_seq_filter::Error::SeqIo(seq_err) => map_seqio_err(&format!(\"{:?}\", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_seq_filter::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_seq_filter::Limits::new(limits.max_record_bytes).with_threads(limits.threads);\n    StepState::SeqFilter(Some(moonwater_seq_filter::FilterStream::new(config, &lim).map_err(map_stream_seq_filter)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_seq_filter)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_seq_filter)?; Ok(true) }",
        },
        ("moonwater.seq-revcomp", "1.0.0") => StreamToolSpec {
            variant: "SeqRevcomp",
            state_type: "Option<moonwater_seq_revcomp::RevCompStream>",
            err_mapper_def: "fn map_stream_seq_revcomp(err: moonwater_seq_revcomp::Error) -> RunnerError {\n    match err {\n        moonwater_seq_revcomp::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_seq_revcomp::Error::InvalidAlphabetByte { record, .. } => RunnerError::input(\"invalid_alphabet_byte\", err.to_string(), None, Some(record)),\n        moonwater_seq_revcomp::Error::SeqIo(seq_err) => map_seqio_err(&format!(\"{:?}\", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_seq_revcomp::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_seq_revcomp::Limits::new(limits.max_record_bytes).with_threads(limits.threads);\n    StepState::SeqRevcomp(Some(moonwater_seq_revcomp::RevCompStream::new(config, &lim).map_err(map_stream_seq_revcomp)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_seq_revcomp)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_seq_revcomp)?; Ok(true) }",
        },
        ("moonwater.seq-trim", "1.0.0") => StreamToolSpec {
            variant: "SeqTrim",
            state_type: "Option<moonwater_seq_trim::TrimStream>",
            err_mapper_def: "fn map_stream_seq_trim(err: moonwater_seq_trim::Error) -> RunnerError {\n    match err {\n        moonwater_seq_trim::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_seq_trim::Error::InvalidQualityScore { record, .. } => RunnerError::input(\"invalid_quality_score\", err.to_string(), None, Some(record)),\n        moonwater_seq_trim::Error::TooManyRecords { .. } => RunnerError::limit(\"too_many_records\", err.to_string()),\n        moonwater_seq_trim::Error::SeqIo(seq_err) => map_seqio_err(&format!(\"{:?}\", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_seq_trim::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_seq_trim::Limits::new(limits.max_record_bytes, limits.max_records).with_threads(limits.threads);\n    StepState::SeqTrim(Some(moonwater_seq_trim::TrimStream::new(config, &lim).map_err(map_stream_seq_trim)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_seq_trim)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_seq_trim)?; Ok(true) }",
        },
        ("moonwater.vcf-filter", "1.0.0") => StreamToolSpec {
            variant: "VcfFilter",
            state_type: "Option<moonwater_vcf_filter::VcfFilterStream>",
            err_mapper_def: "fn map_stream_vcf_filter(err: moonwater_vcf_filter::Error) -> RunnerError {\n    match err {\n        moonwater_vcf_filter::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_vcf_filter::Error::InvalidQual { line, record, .. } => RunnerError::input(\"invalid_qual\", format!(\"invalid VCF QUAL value; expected `.` or a non-negative finite decimal number (line {line}) (record {record})\"), Some(line), Some(record)),\n        moonwater_vcf_filter::Error::MissingSample { .. } => RunnerError::input(\"missing_sample\", err.to_string(), None, None),\n        moonwater_vcf_filter::Error::InvalidFormatValue { line, record, .. } => RunnerError::input(\"invalid_format_value\", err.to_string(), Some(line), Some(record)),\n        moonwater_vcf_filter::Error::Io(io_err) => RunnerError::io(io_err.to_string()),\n        moonwater_vcf_filter::Error::VcfIo(vcf_err) => map_vcfio_err(&format!(\"{:?}\", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_vcf_filter::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_vcf_filter::Limits::new(limits.max_line_bytes, limits.max_records).with_threads(limits.threads);\n    StepState::VcfFilter(Some(moonwater_vcf_filter::VcfFilterStream::new(config, &lim).map_err(map_stream_vcf_filter)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_vcf_filter)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_vcf_filter)?; Ok(true) }",
        },
        ("moonwater.vcf-to-bcf", "1.0.0") => StreamToolSpec {
            variant: "VcfToBcf",
            state_type: "Option<moonwater_vcf_to_bcf::VcfToBcfStream>",
            err_mapper_def: "fn map_stream_vcf_to_bcf(err: moonwater_vcf_to_bcf::Error) -> RunnerError {\n    match &err {\n        moonwater_vcf_to_bcf::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_vcf_to_bcf::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_vcf_to_bcf::Limits::new(limits.max_line_bytes, limits.max_records as u64).with_threads(limits.threads);\n    StepState::VcfToBcf(Some(moonwater_vcf_to_bcf::VcfToBcfStream::new(config, lim).map_err(map_stream_vcf_to_bcf)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_vcf_to_bcf)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_vcf_to_bcf)?; Ok(true) }",
        },
        ("moonwater.bam-mod-pileup", "1.0.0") => StreamToolSpec {
            variant: "BamModPileup",
            state_type: "Option<moonwater_bam_mod_pileup::BamModPileupStream>",
            err_mapper_def: "fn map_stream_bam_mod_pileup(err: moonwater_bam_mod_pileup::Error) -> RunnerError {\n    match err {\n        moonwater_bam_mod_pileup::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_bam_mod_pileup::Error::DecompressedTooLarge { .. } | moonwater_bam_mod_pileup::Error::TooManyReferences { .. } | moonwater_bam_mod_pileup::Error::RefNameTooLong { .. } | moonwater_bam_mod_pileup::Error::Overflow => RunnerError::limit(err.kind_name(), err.to_string()),\n        moonwater_bam_mod_pileup::Error::Io(e) => RunnerError::io(e.to_string()),\n        other => RunnerError::input(other.kind_name(), other.to_string(), None, other.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bam_mod_pileup::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_mod_pileup::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);\n    StepState::BamModPileup(Some(moonwater_bam_mod_pileup::BamModPileupStream::new(config, lim).map_err(map_stream_bam_mod_pileup)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_bam_mod_pileup)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; let result = s.finish().map_err(map_stream_bam_mod_pileup)?; target_out.extend_from_slice(&result.to_bed_bytes()); Ok(true) }",
        },
        ("moonwater.bam-stats", "1.0.0") => StreamToolSpec {
            variant: "BamStats",
            state_type: "Option<moonwater_bam_stats::BamStatsStream>",
            err_mapper_def: "fn map_stream_bam_stats(err: moonwater_bam_stats::Error) -> RunnerError {\n    match err {\n        moonwater_bam_stats::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_bam_stats::Error::DecompressedTooLarge { .. } | moonwater_bam_stats::Error::TooManyReferences { .. } | moonwater_bam_stats::Error::RefNameTooLong { .. } | moonwater_bam_stats::Error::Overflow => RunnerError::limit(err.kind_name(), err.to_string()),\n        moonwater_bam_stats::Error::Io(e) => RunnerError::io(e.to_string()),\n        other => RunnerError::input(other.kind_name(), other.to_string(), None, other.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bam_stats::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_stats::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);\n    StepState::BamStats(Some(moonwater_bam_stats::BamStatsStream::new(config, lim)))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_bam_stats)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; let stats = s.finish().map_err(map_stream_bam_stats)?; target_out.extend_from_slice(&stats.to_canonical_json()); target_out.push(b'\\n'); Ok(true) }",
        },
        ("moonwater.bam-umi-stats", "1.0.0") => StreamToolSpec {
            variant: "BamUmiStats",
            state_type: "Option<moonwater_bam_umi_stats::BamUmiStatsStream>",
            err_mapper_def: "fn map_stream_bam_umi_stats(err: moonwater_bam_umi_stats::Error) -> RunnerError {\n    match err {\n        moonwater_bam_umi_stats::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        e if e.is_limit() => RunnerError::limit(e.kind_name(), e.to_string()),\n        other => RunnerError::input(other.kind_name(), other.to_string(), None, other.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bam_umi_stats::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_umi_stats::Limits::new(limits.max_decompressed_bytes, moonwater_bam_umi_stats::DEFAULT_MAX_FAMILIES).with_threads(limits.threads);\n    StepState::BamUmiStats(Some(moonwater_bam_umi_stats::BamUmiStatsStream::new(config, lim)))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_bam_umi_stats)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; let stats = s.finish().map_err(map_stream_bam_umi_stats)?; target_out.extend_from_slice(&stats.to_canonical_json()); target_out.push(b'\\n'); Ok(true) }",
        },
        ("moonwater.bed-sample", "1.0.0") => StreamToolSpec {
            variant: "BedSample",
            state_type: "Option<moonwater_bed_sample::BedSampleStream>",
            err_mapper_def: "fn map_stream_bed_sample(err: moonwater_bed_sample::Error) -> RunnerError {\n    match err {\n        moonwater_bed_sample::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_bed_sample::Error::InsufficientRecords { .. } => RunnerError::input(\"insufficient_records\", err.to_string(), None, None),\n        moonwater_bed_sample::Error::Io(e) => RunnerError::io(e.to_string()),\n        moonwater_bed_sample::Error::BedIo(bed_err) => map_bedio_err(&format!(\"{:?}\", bed_err.kind()), bed_err.to_string(), bed_err.line(), bed_err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bed_sample::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bed_sample::Limits::new(limits.max_line_bytes, limits.max_records);\n    StepState::BedSample(Some(moonwater_bed_sample::BedSampleStream::new(config, &lim)))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_bed_sample)",
            end_body: "{ let mut s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.end_intervals().map_err(map_stream_bed_sample)?; s.finish(target_out).map_err(map_stream_bed_sample)?; Ok(true) }",
        },
        ("moonwater.seq-kmer", "1.0.0") => StreamToolSpec {
            variant: "SeqKmer",
            state_type: "Option<moonwater_seq_kmer::KmerStream>",
            err_mapper_def: "fn map_stream_seq_kmer(err: moonwater_seq_kmer::Error) -> RunnerError {\n    match err {\n        moonwater_seq_kmer::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_seq_kmer::Error::InvalidBase { record, .. } => RunnerError::input(\"invalid_base\", err.to_string(), None, Some(record)),\n        moonwater_seq_kmer::Error::TooManyDistinctKmers { .. } => RunnerError::limit(\"too_many_distinct_kmers\", err.to_string()),\n        moonwater_seq_kmer::Error::CountOverflow => RunnerError::limit(\"count_overflow\", err.to_string()),\n        moonwater_seq_kmer::Error::SeqIo(seq_err) => map_seqio_err(&format!(\"{:?}\", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_seq_kmer::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_seq_kmer::Limits::new(limits.max_record_bytes, limits.max_distinct_kmers).with_threads(limits.threads);\n    StepState::SeqKmer(Some(moonwater_seq_kmer::KmerStream::new(&config, &lim).map_err(map_stream_seq_kmer)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_seq_kmer)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; let counts = s.finish().map_err(map_stream_seq_kmer)?; target_out.extend_from_slice(&counts.to_canonical_json()); target_out.push(b'\\n'); Ok(true) }",
        },
        ("moonwater.seq-qual", "1.0.0") => StreamToolSpec {
            variant: "SeqQual",
            state_type: "Option<moonwater_seq_qual::QualStream>",
            err_mapper_def: "fn map_stream_seq_qual(err: moonwater_seq_qual::Error) -> RunnerError {\n    match err {\n        moonwater_seq_qual::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_seq_qual::Error::InvalidQualityScore { record, .. } => RunnerError::input(\"invalid_quality_score\", err.to_string(), None, Some(record)),\n        moonwater_seq_qual::Error::Overflow => RunnerError::limit(\"overflow\", err.to_string()),\n        moonwater_seq_qual::Error::SeqIo(seq_err) => map_seqio_err(&format!(\"{:?}\", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_seq_qual::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_seq_qual::Limits::new(limits.max_record_bytes).with_threads(limits.threads);\n    StepState::SeqQual(Some(moonwater_seq_qual::QualStream::new(&config, &lim)))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_seq_qual)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; let summary = s.finish().map_err(map_stream_seq_qual)?; target_out.extend_from_slice(&summary.to_canonical_json()); target_out.push(b'\\n'); Ok(true) }",
        },
        ("moonwater.seq-stats", "1.0.0") => StreamToolSpec {
            variant: "SeqStats",
            state_type: "Option<moonwater_seq_stats::StatsStream>",
            err_mapper_def: "fn map_stream_seq_stats(err: moonwater_seq_stats::Error) -> RunnerError {\n    match err {\n        moonwater_seq_stats::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_seq_stats::Error::TooManyRecords { .. } => RunnerError::limit(\"too_many_records\", err.to_string()),\n        moonwater_seq_stats::Error::LengthOverflow => RunnerError::limit(\"length_overflow\", err.to_string()),\n        moonwater_seq_stats::Error::SeqIo(seq_err) => map_seqio_err(&format!(\"{:?}\", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_seq_stats::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_seq_stats::Limits::new(limits.max_record_bytes, limits.max_records).with_threads(limits.threads);\n    StepState::SeqStats(Some(moonwater_seq_stats::StatsStream::new(&config, &lim)))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_seq_stats)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; let stats = s.finish().map_err(map_stream_seq_stats)?; target_out.extend_from_slice(&stats.to_canonical_json()); target_out.push(b'\\n'); Ok(true) }",
        },
        ("moonwater.vcf-stats", "1.0.0") => StreamToolSpec {
            variant: "VcfStats",
            state_type: "Option<moonwater_vcf_stats::VcfStatsStream>",
            err_mapper_def: "fn map_stream_vcf_stats(err: moonwater_vcf_stats::Error) -> RunnerError {\n    match err {\n        moonwater_vcf_stats::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_vcf_stats::Error::Overflow => RunnerError::limit(\"overflow\", err.to_string()),\n        moonwater_vcf_stats::Error::VcfIo(vcf_err) => map_vcfio_err(&format!(\"{:?}\", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_vcf_stats::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_vcf_stats::Limits::new(limits.max_line_bytes, limits.max_records).with_threads(limits.threads);\n    StepState::VcfStats(Some(moonwater_vcf_stats::VcfStatsStream::new(&config, &lim)))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_vcf_stats)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; let stats = s.finish().map_err(map_stream_vcf_stats)?; target_out.extend_from_slice(&stats.to_canonical_json()); target_out.push(b'\\n'); Ok(true) }",
        },
        ("moonwater.vcf-bed-intersect", "1.0.0") => StreamToolSpec {
            variant: "VcfBedIntersect",
            state_type: "TwoPortState<moonwater_vcf_bed_intersect::VcfBedIntersectStream>",
            err_mapper_def: "fn map_stream_vcf_bed_intersect(err: moonwater_vcf_bed_intersect::Error) -> RunnerError {\n    match err {\n        moonwater_vcf_bed_intersect::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_vcf_bed_intersect::Error::Overflow => RunnerError::limit(\"overflow\", err.to_string()),\n        moonwater_vcf_bed_intersect::Error::ChromNamingMismatch { .. } => RunnerError::input(\"chrom_naming_mismatch\", err.to_string(), None, None),\n        moonwater_vcf_bed_intersect::Error::Io(io_err) => RunnerError::io(io_err.to_string()),\n        moonwater_vcf_bed_intersect::Error::BedIo(bed_err) => { let mut m = map_bedio_err(&format!(\"{:?}\", bed_err.kind()), bed_err.to_string(), bed_err.line(), bed_err.record_index()); m.message = format!(\"port `regions`: {}\", m.message); m.with_port(\"regions\") }\n        moonwater_vcf_bed_intersect::Error::VcfIo(vcf_err) => { let mut m = map_vcfio_err(&format!(\"{:?}\", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()); m.message = format!(\"port `variants`: {}\", m.message); m.with_port(\"variants\") }\n    }\n}",
            init_expr: "{\n    let config = moonwater_vcf_bed_intersect::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_vcf_bed_intersect::Limits::new(limits.max_line_bytes, limits.max_records);\n    StepState::VcfBedIntersect(TwoPortState::new(moonwater_vcf_bed_intersect::VcfBedIntersectStream::new(config, lim), limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"regions\", \"variants\", chunk, target_out, |s, c| s.push_regions(c).map_err(map_stream_vcf_bed_intersect), |s, c, o| s.push_variants(c, o).map_err(map_stream_vcf_bed_intersect))",
            end_body: "s_opt.end(port, \"regions\", \"variants\", target_out, |s| s.end_regions().map_err(map_stream_vcf_bed_intersect), |s, c, o| s.push_variants(c, o).map_err(map_stream_vcf_bed_intersect), |s, o| s.end_variants(o).map_err(map_stream_vcf_bed_intersect), |s, _o| { let _r = s.finish().map_err(map_stream_vcf_bed_intersect)?; Ok(()) })",
        },
        ("moonwater.vcf-normalize", "1.0.0") => StreamToolSpec {
            variant: "VcfNormalize",
            state_type: "TwoPortState<moonwater_vcf_normalize::VcfNormalizeStream>",
            err_mapper_def: "fn map_stream_vcf_normalize(err: moonwater_vcf_normalize::Error) -> RunnerError {\n    match err {\n        moonwater_vcf_normalize::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_vcf_normalize::Error::Overflow => RunnerError::limit(\"overflow\", err.to_string()).with_port(\"variants\"),\n        moonwater_vcf_normalize::Error::TooManyReferenceContigs { .. } => RunnerError::limit(\"too_many_records\", err.to_string()).with_port(\"reference\"),\n        moonwater_vcf_normalize::Error::ReferenceTooLarge { .. } => RunnerError::limit(\"reference_too_large\", err.to_string()).with_port(\"reference\"),\n        moonwater_vcf_normalize::Error::EmptyReference => RunnerError::input(\"empty_reference\", err.to_string(), None, None).with_port(\"reference\"),\n        moonwater_vcf_normalize::Error::InvalidRefChrom { record } => RunnerError::input(\"invalid_chrom\", err.to_string(), None, Some(record)).with_port(\"reference\"),\n        moonwater_vcf_normalize::Error::DuplicateChrom { record, .. } => RunnerError::input(\"duplicate_chrom\", err.to_string(), None, Some(record)).with_port(\"reference\"),\n        moonwater_vcf_normalize::Error::ChromNamingMismatch { .. } => RunnerError::input(\"chrom_naming_mismatch\", err.to_string(), None, None),\n        moonwater_vcf_normalize::Error::UnknownChrom { line, record, .. } => RunnerError::input(\"unknown_chrom\", err.to_string(), Some(line), Some(record)).with_port(\"variants\"),\n        moonwater_vcf_normalize::Error::CoordinateOutOfBounds { line, record, .. } => RunnerError::input(\"coordinate_out_of_bounds\", err.to_string(), Some(line), Some(record)).with_port(\"variants\"),\n        moonwater_vcf_normalize::Error::RefMismatch { line, record, .. } => RunnerError::input(\"ref_mismatch\", err.to_string(), Some(line), Some(record)).with_port(\"variants\"),\n        moonwater_vcf_normalize::Error::Io(io_err) => RunnerError::io(io_err.to_string()),\n        moonwater_vcf_normalize::Error::Fai(fai_err) => {\n            if fai_err.is_io() { RunnerError::io(fai_err.to_string()).with_port(\"reference\") }\n            else if fai_err.is_limit() { RunnerError::limit(\"limit_exceeded\", fai_err.to_string()).with_port(\"reference\") }\n            else { RunnerError::input(\"invalid_fai\", fai_err.to_string(), None, None).with_port(\"reference\") }\n        }\n        moonwater_vcf_normalize::Error::SeqIo(seq_err) => { let mut m = map_seqio_err(&format!(\"{:?}\", seq_err.kind()), seq_err.to_string(), seq_err.line(), seq_err.record_index()); m.message = format!(\"port `reference`: {}\", m.message); m.with_port(\"reference\") }\n        moonwater_vcf_normalize::Error::VcfIo(vcf_err) => { let mut m = map_vcfio_err(&format!(\"{:?}\", vcf_err.kind()), vcf_err.to_string(), vcf_err.line(), vcf_err.record_index()); m.message = format!(\"port `variants`: {}\", m.message); m.with_port(\"variants\") }\n    }\n}",
            init_expr: "{\n    let config = moonwater_vcf_normalize::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_vcf_normalize::Limits::new(limits.max_line_bytes, limits.max_record_bytes, moonwater_vcf_normalize::Limits::DEFAULT_MAX_REFERENCE_BYTES, limits.max_records);\n    StepState::VcfNormalize(TwoPortState::new(moonwater_vcf_normalize::VcfNormalizeStream::new(config, lim), limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"reference\", \"variants\", chunk, target_out, |s, c| s.push_reference(c).map_err(map_stream_vcf_normalize), |s, c, o| s.push_variants(c, o).map_err(map_stream_vcf_normalize))",
            end_body: "s_opt.end(port, \"reference\", \"variants\", target_out, |s| s.end_reference().map_err(map_stream_vcf_normalize), |s, c, o| s.push_variants(c, o).map_err(map_stream_vcf_normalize), |s, o| s.end_variants(o).map_err(map_stream_vcf_normalize), |s, _o| { let _r = s.finish().map_err(map_stream_vcf_normalize)?; Ok(()) })",
        },
        ("moonwater.bed-nuc", "1.0.0") => StreamToolSpec {
            variant: "BedNuc",
            state_type: "TwoPortState<moonwater_bed_nuc::BedNucStream>",
            err_mapper_def: "fn map_stream_bed_nuc(err: moonwater_bed_nuc::Error) -> RunnerError {\n    let port = err.port();\n    let mapped = match err {\n        moonwater_bed_nuc::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        other if other.is_limit() => RunnerError::limit(other.kind_name(), other.to_string()),\n        other if other.is_io() => RunnerError::io(other.to_string()),\n        other => RunnerError::input(other.kind_name(), other.to_string(), other.line(), other.record()),\n    };\n    match port { Some(p) => mapped.with_port(p), None => mapped }\n}",
            init_expr: "{\n    let config = moonwater_bed_nuc::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bed_nuc::Limits::new(limits.max_line_bytes, limits.max_record_bytes, limits.max_records, limits.max_input_bytes, limits.max_output_bytes);\n    StepState::BedNuc(TwoPortState::new(moonwater_bed_nuc::BedNucStream::new(config, lim), limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"reference\", \"intervals\", chunk, target_out, |s, c| s.push_reference(c).map_err(map_stream_bed_nuc), |s, c, o| s.push_intervals(c, o).map_err(map_stream_bed_nuc))",
            end_body: "s_opt.end(port, \"reference\", \"intervals\", target_out, |s| s.end_reference().map_err(map_stream_bed_nuc), |s, c, o| s.push_intervals(c, o).map_err(map_stream_bed_nuc), |s, o| s.end_intervals(o).map_err(map_stream_bed_nuc), |s, _o| { let _r = s.finish().map_err(map_stream_bed_nuc)?; Ok(()) })",
        },
        ("moonwater.chrom-rename", "1.0.0") => StreamToolSpec {
            variant: "ChromRename",
            state_type: "TwoPortState<moonwater_chrom_rename::ChromRenameStream>",
            err_mapper_def: "fn map_stream_chrom_rename(err: moonwater_chrom_rename::Error) -> RunnerError {\n    let mut e = if err.is_io() {\n        RunnerError::io(err.to_string())\n    } else if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        let mut le = RunnerError::limit(err.kind_name(), err.to_string());\n        le.line = err.line();\n        le.record = err.record();\n        le\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())\n    };\n    if let Some(p) = err.port() { e = e.with_port(p); }\n    e\n}",
            init_expr: "{\n    let config = moonwater_chrom_rename::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_chrom_rename::Limits::new(limits.max_line_bytes, limits.max_records, limits.max_input_bytes, limits.max_output_bytes);\n    StepState::ChromRename(TwoPortState::new(moonwater_chrom_rename::ChromRenameStream::new(config, lim), limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"aliases\", \"input\", chunk, target_out, |s, c| s.push_aliases(c).map_err(map_stream_chrom_rename), |s, c, o| s.push_input(c, o).map_err(map_stream_chrom_rename))",
            end_body: "s_opt.end(port, \"aliases\", \"input\", target_out, |s| s.end_aliases().map_err(map_stream_chrom_rename), |s, c, o| s.push_input(c, o).map_err(map_stream_chrom_rename), |s, o| s.end_input(o).map_err(map_stream_chrom_rename), |s, _o| { let _r = s.finish().map_err(map_stream_chrom_rename)?; Ok(()) })",
        },
        ("moonwater.bed-liftover", "1.0.0") => StreamToolSpec {
            variant: "BedLiftover",
            state_type: "TwoPortState<moonwater_bed_liftover::BedLiftoverStream>",
            err_mapper_def: "fn map_stream_bed_liftover(err: moonwater_bed_liftover::Error) -> RunnerError {\n    let mut e = if err.is_io() {\n        RunnerError::io(err.to_string())\n    } else if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        let mut le = RunnerError::limit(err.kind_name(), err.to_string());\n        le.line = err.line();\n        le.record = err.record();\n        le\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())\n    };\n    if let Some(p) = err.port() { e = e.with_port(p); }\n    e\n}",
            init_expr: "{\n    let config = moonwater_bed_liftover::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bed_liftover::Limits::new(limits.max_line_bytes, limits.max_records, moonwater_bed_liftover::Limits::DEFAULT_MAX_CHAINS, moonwater_bed_liftover::Limits::DEFAULT_MAX_CHAIN_BLOCKS);\n    StepState::BedLiftover(TwoPortState::new(moonwater_bed_liftover::BedLiftoverStream::new(config, lim), limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"chains\", \"intervals\", chunk, target_out, |s, c| s.push_chains(c).map_err(map_stream_bed_liftover), |s, c, o| s.push_intervals(c, o).map_err(map_stream_bed_liftover))",
            end_body: "s_opt.end(port, \"chains\", \"intervals\", target_out, |s| s.end_chains().map_err(map_stream_bed_liftover), |s, c, o| s.push_intervals(c, o).map_err(map_stream_bed_liftover), |s, o| s.end_intervals(o).map_err(map_stream_bed_liftover), |s, o| s.finish(o).map_err(map_stream_bed_liftover))",
        },
        ("moonwater.bed-subtract", "0.1.0") => StreamToolSpec {
            variant: "BedSubtract",
            state_type: "TwoPortState<moonwater_bed_subtract::BedSubtractStream>",
            err_mapper_def: "fn map_stream_bed_subtract(err: moonwater_bed_subtract::Error) -> RunnerError {\n    if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        let mut le = RunnerError::limit(err.kind_name(), err.to_string());\n        le.line = err.line();\n        le.record = err.record();\n        le\n    } else if err.exit_code() == 1 {\n        RunnerError::io(err.to_string())\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())\n    }\n}",
            init_expr: "{\n    let config = moonwater_bed_subtract::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bed_subtract::Limits::new(limits.max_line_bytes, limits.max_records);\n    StepState::BedSubtract(TwoPortState::new(moonwater_bed_subtract::BedSubtractStream::new(config, lim), limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"b\", \"a\", chunk, target_out, |s, c| s.push_b(c).map_err(map_stream_bed_subtract), |s, c, o| s.push_a(c, o).map_err(map_stream_bed_subtract))",
            end_body: "s_opt.end(port, \"b\", \"a\", target_out, |s| s.end_b().map_err(map_stream_bed_subtract), |s, c, o| s.push_a(c, o).map_err(map_stream_bed_subtract), |s, o| s.end_a(o).map_err(map_stream_bed_subtract), |s, _o| s.finish().map(|_| ()).map_err(map_stream_bed_subtract))",
        },
        ("moonwater.fasta-index", "0.1.0") => StreamToolSpec {
            variant: "FastaIndex",
            state_type: "Option<moonwater_fasta_index::FastaIndexStream>",
            err_mapper_def: "fn map_stream_fasta_index(err: moonwater_fasta_index::Error) -> RunnerError {\n    if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        let mut le = RunnerError::limit(err.kind_name(), err.to_string());\n        le.line = err.line();\n        le.record = err.record();\n        le\n    } else if err.exit_code() == 1 {\n        RunnerError::io(err.to_string())\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())\n    }\n}",
            init_expr: "{\n    let config = moonwater_fasta_index::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_fasta_index::Limits::new(limits.max_line_bytes, limits.max_records);\n    StepState::FastaIndex(Some(moonwater_fasta_index::FastaIndexStream::new(config, lim)))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_fasta_index)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map(|_| ()).map_err(map_stream_fasta_index)?; Ok(true) }",
        },
        ("moonwater.vcf-query", "0.1.0") => StreamToolSpec {
            variant: "VcfQuery",
            state_type: "Option<moonwater_vcf_query::VcfQueryStream>",
            err_mapper_def: "fn map_stream_vcf_query(err: moonwater_vcf_query::Error) -> RunnerError {\n    if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        let mut le = RunnerError::limit(err.kind_name(), err.to_string());\n        le.line = err.line();\n        le.record = err.record();\n        le\n    } else if err.exit_code() == 1 {\n        RunnerError::io(err.to_string())\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())\n    }\n}",
            init_expr: "{\n    let config = moonwater_vcf_query::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_vcf_query::Limits::new(limits.max_line_bytes, limits.max_records);\n    StepState::VcfQuery(Some(moonwater_vcf_query::VcfQueryStream::new(config, lim)))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_vcf_query)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map(|_| ()).map_err(map_stream_vcf_query)?; Ok(true) }",
        },
        ("moonwater.tabix-index", "0.1.0") => StreamToolSpec {
            variant: "TabixIndex",
            state_type: "Option<moonwater_tabix_index::TabixIndexStream>",
            err_mapper_def: "fn map_stream_tabix_index(err: moonwater_tabix_index::Error) -> RunnerError {\n    match &err {\n        moonwater_tabix_index::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_tabix_index::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_tabix_index::Limits::new(limits.max_decompressed_bytes);\n    StepState::TabixIndex(Some(moonwater_tabix_index::TabixIndexStream::new(config, lim).map_err(map_stream_tabix_index)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_tabix_index)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_tabix_index)?; Ok(true) }",
        },
        ("moonwater.bam-time-slice", "0.1.0") => StreamToolSpec {
            variant: "BamTimeSlice",
            state_type: "Option<moonwater_bam_time_slice::BamTimeSliceStream>",
            err_mapper_def: "fn map_stream_bam_time_slice(err: moonwater_bam_time_slice::Error) -> RunnerError {\n    match &err {\n        moonwater_bam_time_slice::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bam_time_slice::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_time_slice::Limits::new(limits.max_decompressed_bytes);\n    StepState::BamTimeSlice(Some(moonwater_bam_time_slice::BamTimeSliceStream::new(config, lim).map_err(map_stream_bam_time_slice)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk, target_out).map_err(map_stream_bam_time_slice)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_bam_time_slice)?; Ok(true) }",
        },
        ("moonwater.bam-longread-qc", "0.1.0") => StreamToolSpec {
            variant: "BamLongreadQc",
            state_type: "TwoPortState<moonwater_bam_longread_qc::BamLongreadQcStream>",
            err_mapper_def: "fn map_stream_bam_longread_qc(err: moonwater_bam_longread_qc::Error) -> RunnerError {\n    match &err {\n        moonwater_bam_longread_qc::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        moonwater_bam_longread_qc::Error::Io(io_e) => RunnerError::io(io_e.to_string()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bam_longread_qc::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_longread_qc::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records);\n    StepState::BamLongreadQc(TwoPortState::new(moonwater_bam_longread_qc::BamLongreadQcStream::new(config, lim).map_err(map_stream_bam_longread_qc)?, limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"targets\", \"alignments\", chunk, target_out, |s, c| s.push_targets(c).map_err(map_stream_bam_longread_qc), |s, c, _o| s.push_alignments(c).map_err(map_stream_bam_longread_qc))",
            end_body: "s_opt.end(port, \"targets\", \"alignments\", target_out, |s| s.end_targets().map_err(map_stream_bam_longread_qc), |s, c, _o| s.push_alignments(c).map_err(map_stream_bam_longread_qc), |s, _o| s.end_alignments().map_err(map_stream_bam_longread_qc), |s, o| { let summary = s.finish().map_err(map_stream_bam_longread_qc)?; o.extend_from_slice(&summary.to_canonical_json_line()); Ok(()) })",
        },
        ("moonwater.bam-bin-counts", "0.1.0") => StreamToolSpec {
            variant: "BamBinCounts",
            state_type: "TwoPortState<moonwater_bam_bin_counts::BamBinCountsStream>",
            err_mapper_def: "fn map_stream_bam_bin_counts(err: moonwater_bam_bin_counts::Error) -> RunnerError {\n    match &err {\n        moonwater_bam_bin_counts::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        moonwater_bam_bin_counts::Error::Io(io_e) => RunnerError::io(io_e.to_string()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bam_bin_counts::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_bin_counts::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records);\n    StepState::BamBinCounts(TwoPortState::new(moonwater_bam_bin_counts::BamBinCountsStream::new(config, lim).map_err(map_stream_bam_bin_counts)?, limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"windows\", \"alignments\", chunk, target_out, |s, c| s.push_windows(c).map_err(map_stream_bam_bin_counts), |s, c, _o| s.push_alignments(c).map_err(map_stream_bam_bin_counts))",
            end_body: "s_opt.end(port, \"windows\", \"alignments\", target_out, |s| s.end_windows().map_err(map_stream_bam_bin_counts), |s, c, _o| s.push_alignments(c).map_err(map_stream_bam_bin_counts), |s, _o| s.end_alignments().map_err(map_stream_bam_bin_counts), |s, o| { let res = s.finish().map_err(map_stream_bam_bin_counts)?; o.extend_from_slice(&res.to_tsv_bytes()); Ok(()) })",
        },
        ("moonwater.linear-infer", "0.1.0") => StreamToolSpec {
            variant: "LinearInfer",
            state_type: "TwoPortState<moonwater_linear_infer::LinearInferStream>",
            err_mapper_def: "fn map_stream_linear_infer(err: moonwater_linear_infer::Error) -> RunnerError {\n    if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        RunnerError::limit(err.kind_name(), err.to_string())\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), err.line(), None)\n    }\n}",
            init_expr: "{\n    let config = moonwater_linear_infer::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let max_b = usize::try_from(limits.max_decompressed_bytes).unwrap_or(usize::MAX);\n    let lim = moonwater_linear_infer::Limits::new(4 * 1024 * 1024, max_b, max_b, limits.max_line_bytes, limits.max_records);\n    StepState::LinearInfer(TwoPortState::new(moonwater_linear_infer::LinearInferStream::new(config, lim).map_err(map_stream_linear_infer)?, limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"model\", \"features\", chunk, target_out, |s, c| s.push_model(c).map_err(map_stream_linear_infer), |s, c, _o| s.push_features(c).map_err(map_stream_linear_infer))",
            end_body: "s_opt.end(port, \"model\", \"features\", target_out, |s| s.end_model().map_err(map_stream_linear_infer), |s, c, _o| s.push_features(c).map_err(map_stream_linear_infer), |s, _o| s.end_features().map_err(map_stream_linear_infer), |s, o| { let rep = s.finish().map_err(map_stream_linear_infer)?; o.extend_from_slice(&rep.to_canonical_json()); Ok(()) })",
        },
        ("moonwater.bam-sort", "0.1.0") => StreamToolSpec {
            variant: "BamSort",
            state_type: "Option<moonwater_bam_sort::BamSortStream>",
            err_mapper_def: "fn map_stream_bam_sort(err: moonwater_bam_sort::Error) -> RunnerError {\n    match &err {\n        moonwater_bam_sort::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ if err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), None, err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bam_sort::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_sort::Limits::new(limits.max_decompressed_bytes).with_threads(limits.threads);\n    StepState::BamSort(Some(moonwater_bam_sort::BamSortStream::new(config, lim).map_err(map_stream_bam_sort)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_bam_sort)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; s.finish(target_out).map_err(map_stream_bam_sort)?; Ok(true) }",
        },
        ("moonwater.tree-infer", "0.1.0") => StreamToolSpec {
            variant: "TreeInfer",
            state_type: "TwoPortState<moonwater_tree_infer::TreeInferStream>",
            err_mapper_def: "fn map_stream_tree_infer(err: moonwater_tree_infer::Error) -> RunnerError {\n    if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        RunnerError::limit(err.kind_name(), err.to_string())\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), err.line(), None)\n    }\n}",
            init_expr: "{\n    let config = moonwater_tree_infer::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let max_b = usize::try_from(limits.max_decompressed_bytes).unwrap_or(usize::MAX);\n    let mut lim = moonwater_tree_infer::Limits::default();\n    lim.max_model_bytes = max_b;\n    lim.max_input_bytes = max_b;\n    lim.max_line_bytes = limits.max_line_bytes;\n    lim.max_records = limits.max_records;\n    StepState::TreeInfer(TwoPortState::new(moonwater_tree_infer::TreeInferStream::new(config, lim).map_err(map_stream_tree_infer)?, limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"model\", \"features\", chunk, target_out, |s, c| s.push_model(c).map_err(map_stream_tree_infer), |s, c, _o| s.push_features(c).map_err(map_stream_tree_infer))",
            end_body: "s_opt.end(port, \"model\", \"features\", target_out, |s| s.end_model().map_err(map_stream_tree_infer), |s, c, _o| s.push_features(c).map_err(map_stream_tree_infer), |s, _o| s.end_features().map_err(map_stream_tree_infer), |s, o| { let rep = s.finish().map_err(map_stream_tree_infer)?; o.extend_from_slice(&rep.to_canonical_json()); Ok(()) })",
        },
        ("moonwater.mod-pileup-to-features", "0.1.0") => StreamToolSpec {
            variant: "ModPileupToFeatures",
            state_type: "TwoPortState<(moonwater_mod_pileup_to_features::Config, moonwater_mod_pileup_to_features::ModPileupToFeaturesStream)>",
            err_mapper_def: "fn map_stream_mod_pileup_to_features(err: moonwater_mod_pileup_to_features::Error) -> RunnerError {\n    if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        RunnerError::limit(err.kind_name(), err.to_string())\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), err.line(), None)\n    }\n}",
            init_expr: "{\n    let config = moonwater_mod_pileup_to_features::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_mod_pileup_to_features::Limits::new(limits.max_line_bytes, limits.max_records, limits.max_records.max(100_000_000));\n    let stream = moonwater_mod_pileup_to_features::ModPileupToFeaturesStream::new(config.clone(), lim).map_err(map_stream_mod_pileup_to_features)?;\n    StepState::ModPileupToFeatures(TwoPortState::new((config, stream), limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"manifest\", \"pileup\", chunk, target_out, |s, c| s.1.push_manifest(c).map_err(map_stream_mod_pileup_to_features), |s, c, _o| s.1.push_pileup(c).map_err(map_stream_mod_pileup_to_features))",
            end_body: "s_opt.end(port, \"manifest\", \"pileup\", target_out, |s| s.1.end_manifest().map_err(map_stream_mod_pileup_to_features), |s, c, _o| s.1.push_pileup(c).map_err(map_stream_mod_pileup_to_features), |s, _o| s.1.end_pileup().map_err(map_stream_mod_pileup_to_features), |s, o| { let res = s.1.finish().map_err(map_stream_mod_pileup_to_features)?; o.extend_from_slice(&res.to_output_bytes(&s.0)); Ok(()) })",
        },
        ("moonwater.vcf-phase-stats", "0.1.0") => StreamToolSpec {
            variant: "VcfPhaseStats",
            state_type: "Option<moonwater_vcf_phase_stats::VcfPhaseStatsStream>",
            err_mapper_def: "fn map_stream_vcf_phase_stats(err: moonwater_vcf_phase_stats::Error) -> RunnerError {\n    if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        RunnerError::limit(err.kind_name(), err.to_string())\n    } else if err.exit_code() == 1 {\n        RunnerError::io(err.to_string())\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())\n    }\n}",
            init_expr: "{\n    let config = moonwater_vcf_phase_stats::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_vcf_phase_stats::Limits::new(limits.max_line_bytes, limits.max_records);\n    StepState::VcfPhaseStats(Some(moonwater_vcf_phase_stats::VcfPhaseStatsStream::new(config, lim).map_err(map_stream_vcf_phase_stats)?))\n}",
            push_body: "s_opt.as_mut().ok_or_else(|| RunnerError::config(\"port already ended\"))?.push(chunk).map_err(map_stream_vcf_phase_stats)",
            end_body: "{ let s = s_opt.take().ok_or_else(|| RunnerError::config(\"port already ended\"))?; let summary = s.finish().map_err(map_stream_vcf_phase_stats)?; target_out.extend_from_slice(&summary.to_canonical_json_line()); Ok(true) }",
        },
        ("moonwater.bed-map", "1.0.0") => StreamToolSpec {
            variant: "BedMap",
            state_type: "TwoPortState<moonwater_bed_map::BedMapStream>",
            err_mapper_def: "fn map_stream_bed_map(err: moonwater_bed_map::Error) -> RunnerError {\n    match err {\n        moonwater_bed_map::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_bed_map::Error::InvalidValueColumn { line, record, .. } => RunnerError::input(\"invalid_value_column\", err.to_string(), Some(line), Some(record)).with_port(\"values\"),\n        moonwater_bed_map::Error::InvalidNumericValue { line, record, .. } => RunnerError::input(\"invalid_numeric_value\", err.to_string(), Some(line), Some(record)).with_port(\"values\"),\n        moonwater_bed_map::Error::ChromNamingMismatch { .. } => RunnerError::input(\"chrom_naming_mismatch\", err.to_string(), None, None),\n        moonwater_bed_map::Error::Overflow => RunnerError::limit(\"overflow\", err.to_string()),\n        moonwater_bed_map::Error::Io(io_err) => RunnerError::io(io_err.to_string()),\n        moonwater_bed_map::Error::BedIo { port, source } => { let mut m = map_bedio_err(&format!(\"{:?}\", source.kind()), source.to_string(), source.line(), source.record_index()); m.message = format!(\"port `{port}`: {}\", m.message); m.with_port(port.to_string()) }\n    }\n}",
            init_expr: "{\n    let config = moonwater_bed_map::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bed_map::Limits::new(limits.max_line_bytes, limits.max_records);\n    StepState::BedMap(TwoPortState::new(moonwater_bed_map::BedMapStream::new(config, lim).map_err(map_stream_bed_map)?, limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"targets\", \"values\", chunk, target_out, |s, c| s.push_targets(c).map_err(map_stream_bed_map), |s, c, _o| s.push_values(c).map_err(map_stream_bed_map))",
            end_body: "s_opt.end(port, \"targets\", \"values\", target_out, |s| s.end_targets().map_err(map_stream_bed_map), |s, c, _o| s.push_values(c).map_err(map_stream_bed_map), |s, _o| s.end_values().map_err(map_stream_bed_map), |s, o| s.finish(o).map(|_| ()).map_err(map_stream_bed_map))",
        },
        ("moonwater.bam-depth", "1.0.0") => StreamToolSpec {
            variant: "BamDepth",
            state_type: "TwoPortState<moonwater_bam_depth::BamDepthStream>",
            err_mapper_def: "fn map_stream_bam_depth(err: moonwater_bam_depth::Error) -> RunnerError {\n    let mut e = match &err {\n        moonwater_bam_depth::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        moonwater_bam_depth::Error::Io(io_e) => RunnerError::io(io_e.to_string()),\n        moonwater_bam_depth::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        moonwater_bam_depth::Error::BedIo(bed_err) if kind_tag(&format!(\"{:?}\", bed_err.kind())) == \"Io\" => RunnerError::io(err.to_string()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),\n    };\n    if let Some(p) = err.port() { e = e.with_port_if_none(p); }\n    e\n}",
            init_expr: "{\n    let config = moonwater_bam_depth::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_depth::Limits::new(limits.max_decompressed_bytes, moonwater_bam_depth::DEFAULT_MAX_TOTAL_TARGET_BASES, limits.max_line_bytes, limits.max_records).with_threads(limits.threads);\n    StepState::BamDepth(TwoPortState::new(moonwater_bam_depth::BamDepthStream::new(config, lim).map_err(map_stream_bam_depth)?, limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"targets\", \"alignments\", chunk, target_out, |s, c| s.push_targets(c).map_err(map_stream_bam_depth), |s, c, _o| s.push_alignments(c).map_err(map_stream_bam_depth))",
            end_body: "s_opt.end(port, \"targets\", \"alignments\", target_out, |s| s.end_targets().map_err(map_stream_bam_depth), |s, c, _o| s.push_alignments(c).map_err(map_stream_bam_depth), |s, _o| s.end_alignments().map_err(map_stream_bam_depth), |s, o| { let summary = s.finish().map_err(map_stream_bam_depth)?; o.extend_from_slice(&summary.to_canonical_json_line()); Ok(()) })",
        },
        ("moonwater.bam-allele-counts", "1.0.0") => StreamToolSpec {
            variant: "BamAlleleCounts",
            state_type: "TwoPortState<moonwater_bam_allele_counts::BamAlleleCountsStream>",
            err_mapper_def: "fn map_stream_bam_allele_counts(err: moonwater_bam_allele_counts::Error) -> RunnerError {\n    let mut e = match &err {\n        moonwater_bam_allele_counts::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        moonwater_bam_allele_counts::Error::Io(io_e) => RunnerError::io(io_e.to_string()),\n        moonwater_bam_allele_counts::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        moonwater_bam_allele_counts::Error::VcfIo(vcf_err) if kind_tag(&format!(\"{:?}\", vcf_err.kind())) == \"Io\" => RunnerError::io(err.to_string()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),\n    };\n    if let Some(p) = err.port() { e = e.with_port_if_none(p); }\n    e\n}",
            init_expr: "{\n    let config = moonwater_bam_allele_counts::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_allele_counts::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records).with_threads(limits.threads);\n    StepState::BamAlleleCounts(TwoPortState::new(moonwater_bam_allele_counts::BamAlleleCountsStream::new(config, lim).map_err(map_stream_bam_allele_counts)?, limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"sites\", \"alignments\", chunk, target_out, |s, c| s.push_sites(c).map_err(map_stream_bam_allele_counts), |s, c, _o| s.push_alignments(c).map_err(map_stream_bam_allele_counts))",
            end_body: "s_opt.end(port, \"sites\", \"alignments\", target_out, |s| s.end_sites().map_err(map_stream_bam_allele_counts), |s, c, _o| s.push_alignments(c).map_err(map_stream_bam_allele_counts), |s, _o| s.end_alignments().map_err(map_stream_bam_allele_counts), |s, o| { let summary = s.finish().map_err(map_stream_bam_allele_counts)?; o.extend_from_slice(&summary.to_canonical_json_line()); Ok(()) })",
        },
        ("moonwater.bam-chimeric", "1.0.0") => StreamToolSpec {
            variant: "BamChimeric",
            state_type: "TwoPortState<moonwater_bam_chimeric::BamChimericStream>",
            err_mapper_def: "fn map_stream_bam_chimeric(err: moonwater_bam_chimeric::Error) -> RunnerError {\n    match &err {\n        moonwater_bam_chimeric::Error::InvalidConfig(msg) => RunnerError::config(msg.clone()),\n        moonwater_bam_chimeric::Error::Io(io_e) => RunnerError::io(io_e.to_string()),\n        moonwater_bam_chimeric::Error::BamIo(bam_err) if bam_err.exit_code() == 1 => RunnerError::io(err.to_string()),\n        moonwater_bam_chimeric::Error::BedIo(bed_err) if kind_tag(&format!(\"{:?}\", bed_err.kind())) == \"Io\" => RunnerError::io(err.to_string()),\n        _ if err.is_limit() => RunnerError::limit(err.kind_name(), err.to_string()),\n        _ => RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record_index()),\n    }\n}",
            init_expr: "{\n    let config = moonwater_bam_chimeric::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_bam_chimeric::Limits::new(limits.max_decompressed_bytes, limits.max_line_bytes, limits.max_records, moonwater_bam_chimeric::DEFAULT_MAX_UNIQUE_BREAKPOINTS).with_threads(limits.threads);\n    StepState::BamChimeric(TwoPortState::new(moonwater_bam_chimeric::BamChimericStream::new(config, lim).map_err(map_stream_bam_chimeric)?, limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"genes\", \"alignments\", chunk, target_out, |s, c| s.push_genes(c).map_err(map_stream_bam_chimeric), |s, c, _o| s.push_alignments(c).map_err(map_stream_bam_chimeric))",
            end_body: "s_opt.end(port, \"genes\", \"alignments\", target_out, |s| s.end_genes().map_err(map_stream_bam_chimeric), |s, c, _o| s.push_alignments(c).map_err(map_stream_bam_chimeric), |s, _o| s.end_alignments().map_err(map_stream_bam_chimeric), |s, o| { let report = s.finish().map_err(map_stream_bam_chimeric)?; o.extend_from_slice(&report.to_canonical_json_line()); Ok(()) })",
        },
        ("moonwater.mod-pileup-merge", "1.0.0") => StreamToolSpec {
            variant: "ModPileupMerge",
            state_type: "TwoPortState<moonwater_mod_pileup_merge::ModPileupMergeStream>",
            err_mapper_def: "fn map_stream_mod_pileup_merge(err: moonwater_mod_pileup_merge::Error) -> RunnerError {\n    let mut e = if matches!(err, moonwater_mod_pileup_merge::Error::Io(_)) {\n        RunnerError::io(err.to_string())\n    } else if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        let mut le = RunnerError::limit(err.kind_name(), err.to_string());\n        le.line = err.line();\n        le.record = err.record();\n        le\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())\n    };\n    if let Some(p) = err.port() { e = e.with_port(p); }\n    e\n}",
            init_expr: "{\n    let config = moonwater_mod_pileup_merge::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_mod_pileup_merge::Limits::new(limits.max_line_bytes, limits.max_records as u64, limits.max_records);\n    StepState::ModPileupMerge(TwoPortState::new(moonwater_mod_pileup_merge::ModPileupMergeStream::new(config, lim), limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"left\", \"right\", chunk, target_out, |s, c| s.push_left(c).map_err(map_stream_mod_pileup_merge), |s, c, _o| s.push_right(c).map_err(map_stream_mod_pileup_merge))",
            end_body: "s_opt.end(port, \"left\", \"right\", target_out, |s| s.end_left().map_err(map_stream_mod_pileup_merge), |s, c, _o| s.push_right(c).map_err(map_stream_mod_pileup_merge), |s, _o| s.end_right().map_err(map_stream_mod_pileup_merge), |s, o| { let merged = s.finish().map_err(map_stream_mod_pileup_merge)?; o.extend_from_slice(&merged); Ok(()) })",
        },
        ("moonwater.allele-concordance", "1.0.0") => StreamToolSpec {
            variant: "AlleleConcordance",
            state_type: "TwoPortState<moonwater_allele_concordance::AlleleConcordanceStream>",
            err_mapper_def: "fn map_stream_allele_concordance(err: moonwater_allele_concordance::Error) -> RunnerError {\n    let port = err.port();\n    let mut e = if matches!(err, moonwater_allele_concordance::Error::Io(_)) {\n        RunnerError::io(err.to_string())\n    } else if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        RunnerError::limit(err.kind_name(), err.to_string())\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), None, None)\n    };\n    if let Some(p) = port { e = e.with_port(p); }\n    e\n}",
            init_expr: "{\n    let config = moonwater_allele_concordance::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_allele_concordance::Limits::new(usize::try_from(limits.max_decompressed_bytes).unwrap_or(usize::MAX), limits.max_records);\n    StepState::AlleleConcordance(TwoPortState::new(moonwater_allele_concordance::AlleleConcordanceStream::new(config, lim).map_err(map_stream_allele_concordance)?, limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"sampleA\", \"sampleB\", chunk, target_out, |s, c| s.push_sample_a(c).map_err(map_stream_allele_concordance), |s, c, _o| s.push_sample_b(c).map_err(map_stream_allele_concordance))",
            end_body: "s_opt.end(port, \"sampleA\", \"sampleB\", target_out, |s| s.end_sample_a().map_err(map_stream_allele_concordance), |s, c, _o| s.push_sample_b(c).map_err(map_stream_allele_concordance), |s, _o| s.end_sample_b().map_err(map_stream_allele_concordance), |s, o| { let summary = s.finish().map_err(map_stream_allele_concordance)?; o.extend_from_slice(summary.to_canonical_json().as_bytes()); Ok(()) })",
        },
        ("moonwater.mlp-infer", "1.0.0") => StreamToolSpec {
            variant: "MlpInfer",
            state_type: "TwoPortState<moonwater_mlp_infer::MlpInferStream>",
            err_mapper_def: "fn map_stream_mlp_infer(err: moonwater_mlp_infer::Error) -> RunnerError {\n    if matches!(err, moonwater_mlp_infer::Error::Io(_)) {\n        RunnerError::io(err.to_string())\n    } else if err.is_config() {\n        RunnerError::config(err.to_string())\n    } else if err.is_limit() {\n        let mut le = RunnerError::limit(err.kind_name(), err.to_string());\n        le.line = err.line();\n        le.record = err.record();\n        le\n    } else {\n        RunnerError::input(err.kind_name(), err.to_string(), err.line(), err.record())\n    }\n}",
            init_expr: "{\n    let config = moonwater_mlp_infer::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_mlp_infer::Limits::new(moonwater_mlp_infer::Limits::DEFAULT_MAX_HEADER_BYTES, limits.max_input_bytes, limits.max_input_bytes, limits.max_line_bytes, limits.max_records, limits.max_output_bytes);\n    StepState::MlpInfer(TwoPortState::new(moonwater_mlp_infer::MlpInferStream::new(config, lim), limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"model\", \"features\", chunk, target_out, |s, c| s.push_model(c).map_err(map_stream_mlp_infer), |s, c, _o| s.push_features(c).map_err(map_stream_mlp_infer))",
            end_body: "s_opt.end(port, \"model\", \"features\", target_out, |s| s.end_model().map_err(map_stream_mlp_infer), |s, c, _o| s.push_features(c).map_err(map_stream_mlp_infer), |s, _o| s.end_features().map_err(map_stream_mlp_infer), |s, o| { let (_report, json) = s.finish().map_err(map_stream_mlp_infer)?; o.extend_from_slice(&json); Ok(()) })",
        },
        ("moonwater.vcf-concordance", "1.0.0") => StreamToolSpec {
            variant: "VcfConcordance",
            state_type: "TwoPortState<moonwater_vcf_concordance::VcfConcordanceStream>",
            err_mapper_def: "fn map_stream_vcf_concordance(err: moonwater_vcf_concordance::Error) -> RunnerError {\n    match err {\n        moonwater_vcf_concordance::Error::InvalidConfig(msg) => RunnerError::config(msg),\n        moonwater_vcf_concordance::Error::Overflow => RunnerError::limit(\"overflow\", err.to_string()),\n        moonwater_vcf_concordance::Error::ChromNamingMismatch { .. } => RunnerError::input(\"chrom_naming_mismatch\", err.to_string(), None, None),\n        moonwater_vcf_concordance::Error::MissingSample { port, .. } => RunnerError::input(\"missing_sample\", err.to_string(), None, None).with_port(port.to_string()),\n        moonwater_vcf_concordance::Error::UnsortedInput { port, line, record, .. } => RunnerError::input(\"unsorted_input\", err.to_string(), Some(line), Some(record)).with_port(port.to_string()),\n        moonwater_vcf_concordance::Error::VcfIo { port, source } => { let mut m = map_vcfio_err(&format!(\"{:?}\", source.kind()), source.to_string(), source.line(), source.record_index()); m.message = format!(\"port `{port}`: {}\", m.message); m.with_port(port.to_string()) }\n    }\n}",
            init_expr: "{\n    let config = moonwater_vcf_concordance::parse_config(cfg).map_err(|e| RunnerError::config(e.to_string()))?;\n    let lim = moonwater_vcf_concordance::Limits::new(limits.max_line_bytes, limits.max_records);\n    StepState::VcfConcordance(TwoPortState::new(moonwater_vcf_concordance::VcfConcordanceStream::new(config, lim), limits.max_input_bytes))\n}",
            push_body: "s_opt.push(port, \"truth\", \"query\", chunk, target_out, |s, c| s.push_truth(c).map_err(map_stream_vcf_concordance), |s, c, _o| s.push_query(c).map_err(map_stream_vcf_concordance))",
            end_body: "s_opt.end(port, \"truth\", \"query\", target_out, |s| s.end_truth().map_err(map_stream_vcf_concordance), |s, c, _o| s.push_query(c).map_err(map_stream_vcf_concordance), |s, _o| s.end_query().map_err(map_stream_vcf_concordance), |s, o| { let report = s.finish().map_err(map_stream_vcf_concordance)?; o.extend_from_slice(&report.to_canonical_json_line()); Ok(()) })",
        },
        _ => return None,
    };
    Some(spec)
}

fn generate_stream_runner_code(
    validated: &ValidatedRecipe,
    stream_port_order: &[String],
    fusion_plan: Option<&FusionPlan>,
) -> String {
    let mut port_order_lit = String::new();
    for p in stream_port_order {
        let _ = write!(port_order_lit, "{}, ", rust_str(p));
    }

    let active_plan = fusion_plan.filter(|fp| fp.has_fused_kernels());
    let fused_stream_defs = active_plan
        .map(emit_fused_stream_kernels_rust)
        .unwrap_or_default();

    // Build leader, absorbed-step set, and `(step_idx, port)` routing table for fused kernels.
    let mut leader_kernel_by_step: BTreeMap<usize, usize> = BTreeMap::new();
    let mut absorbed_steps: BTreeSet<usize> = BTreeSet::new();
    let mut route_arms = String::new();
    let mut fused_enum_variants = String::new();
    let mut fused_push_dispatch = String::new();
    let mut fused_end_dispatch = String::new();

    if let Some(fp) = active_plan {
        for kernel in &fp.kernels {
            let kid = kernel.kernel_id();
            let _ = writeln!(
                fused_enum_variants,
                "    FusedKernel{kid}(Box<FusedStreamKernel{kid}>),"
            );
            let _ = writeln!(
                fused_push_dispatch,
                "                StepState::FusedKernel{kid}(k) => k.push(vport, chunk),"
            );
            let _ = writeln!(
                fused_end_dispatch,
                "                StepState::FusedKernel{kid}(k) => k.end(vport),"
            );
            match kernel {
                FusedKernel::SeqFilterFanout(k) => {
                    let leader = k.filter_step_idx;
                    leader_kernel_by_step.insert(leader, kid);
                    absorbed_steps.insert(leader);
                    for c in &k.consumers {
                        absorbed_steps.insert(c.step_idx);
                    }
                    let _ = writeln!(
                        route_arms,
                        "        ({leader}, p) => Some(Some(({leader}, p))),"
                    );
                }
                FusedKernel::BamFanout(k) => {
                    let leader = k.consumers[0].step_idx;
                    leader_kernel_by_step.insert(leader, kid);
                    for (ci, c) in k.consumers.iter().enumerate() {
                        absorbed_steps.insert(c.step_idx);
                        if ci == 0 {
                            let _ = writeln!(
                                route_arms,
                                "        ({}, \"alignments\") => Some(Some(({leader}, \"__bam\"))),",
                                c.step_idx
                            );
                        } else {
                            let _ = writeln!(
                                route_arms,
                                "        ({}, \"alignments\") => Some(None),",
                                c.step_idx
                            );
                        }
                        if let Some(ref aux) = c.aux_port {
                            let _ = writeln!(
                                route_arms,
                                "        ({}, {}) => Some(Some(({leader}, \"__aux_{ci}\"))),",
                                c.step_idx,
                                rust_str(aux)
                            );
                        }
                    }
                }
                FusedKernel::VcfPipeline(k) => {
                    let leader = k.stages[0].step_idx;
                    leader_kernel_by_step.insert(leader, kid);
                    absorbed_steps.insert(k.sink_step_idx);
                    for (si, st) in k.stages.iter().enumerate() {
                        absorbed_steps.insert(st.step_idx);
                        match st.kind {
                            VcfStageKind::VcfNormalize => {
                                let _ = writeln!(
                                    route_arms,
                                    "        ({}, \"reference\") => Some(Some(({leader}, \"__aux_{si}\"))),",
                                    st.step_idx
                                );
                            }
                            VcfStageKind::VcfBedIntersect => {
                                let _ = writeln!(
                                    route_arms,
                                    "        ({}, \"regions\") => Some(Some(({leader}, \"__aux_{si}\"))),",
                                    st.step_idx
                                );
                            }
                            VcfStageKind::VcfFilter => {}
                        }
                    }
                    let _ = writeln!(
                        route_arms,
                        "        ({leader}, \"variants\") => Some(Some(({leader}, \"__vcf\"))),"
                    );
                }
            }
        }
        fused_enum_variants.push_str("    Absorbed,\n");
    }

    // Emit each distinct unfused streaming tool's helper and enum variant at most once.
    let mut seen_variants = BTreeSet::new();
    let mut err_mappers = String::new();
    let mut enum_variants = String::new();
    let mut init_arms = String::new();
    let mut push_arms = String::new();
    let mut end_arms = String::new();

    for (idx, step) in validated.ordered_steps.iter().enumerate() {
        if let Some(&kid) = leader_kernel_by_step.get(&idx) {
            let _ = writeln!(
                init_arms,
                "            {idx} => StepState::FusedKernel{kid}(Box::new(FusedStreamKernel{kid}::new(&limits)?)),"
            );
            continue;
        }
        if absorbed_steps.contains(&idx) {
            let _ = writeln!(init_arms, "            {idx} => StepState::Absorbed,");
            continue;
        }
        if let Some(spec) = stream_tool_spec(step.tool.id, step.tool.version) {
            if seen_variants.insert(spec.variant) {
                let _ = writeln!(err_mappers, "{}\n", spec.err_mapper_def);
                let _ = writeln!(enum_variants, "    {}({}),", spec.variant, spec.state_type);
                let _ = writeln!(
                    push_arms,
                    "            StepState::{}(s_opt) => {},",
                    spec.variant, spec.push_body
                );
                let _ = writeln!(
                    end_arms,
                    "            StepState::{}(s_opt) => {},",
                    spec.variant, spec.end_body
                );
            }
            let _ = writeln!(init_arms, "            {idx} => {},", spec.init_expr);
        } else {
            let _ = writeln!(
                init_arms,
                "            {idx} => StepState::BufferedFallback {{ bufs: BTreeMap::new(), ended: BTreeSet::new() }},"
            );
        }
    }

    let _ = seen_variants;
    let fused_fallback_arm = if active_plan.is_some() {
        "            _ => unreachable!(\"fused stream step routed via route_fused_stream_port\"),\n"
    } else {
        ""
    };

    format!(
        r##"
pub const STREAM_PORT_ORDER: &[&str] = &[{port_order_lit}];

fn route_fused_stream_port(step_idx: usize, port: &str) -> Option<Option<(usize, &str)>> {{
    match (step_idx, port) {{
{route_arms}        _ => None,
    }}
}}

struct TwoPortState<S> {{
    stream: Option<S>,
    max_input_bytes: usize,
    first_ended: bool,
    second_ended: bool,
    pending_second: Vec<u8>,
    pending_second_ended: bool,
}}

impl<S> TwoPortState<S> {{
    fn new(stream: S, max_input_bytes: usize) -> Self {{
        Self {{
            stream: Some(stream),
            max_input_bytes,
            first_ended: false,
            second_ended: false,
            pending_second: Vec::new(),
            pending_second_ended: false,
        }}
    }}

    fn push<F1, F2>(
        &mut self,
        port: &str,
        first_name: &str,
        second_name: &str,
        chunk: &[u8],
        out: &mut Vec<u8>,
        mut push_first: F1,
        mut push_second: F2,
    ) -> Result<(), RunnerError>
    where
        F1: FnMut(&mut S, &[u8]) -> Result<(), RunnerError>,
        F2: FnMut(&mut S, &[u8], &mut Vec<u8>) -> Result<(), RunnerError>,
    {{
        if port == first_name {{
            if self.first_ended {{
                return Err(RunnerError::config(format!("port `{{port}}` has already reached EOF")).with_port(port));
            }}
            let s = self.stream.as_mut().ok_or_else(|| RunnerError::config("stream already finished"))?;
            push_first(s, chunk)
        }} else if port == second_name {{
            if self.second_ended || self.pending_second_ended {{
                return Err(RunnerError::config(format!("port `{{port}}` has already reached EOF")).with_port(port));
            }}
            if !self.first_ended {{
                if chunk.len() > self.max_input_bytes.saturating_sub(self.pending_second.len()) {{
                    return Err(RunnerError::limit(
                        "input_too_large",
                        format!(
                            "buffered streaming port `{{port}}` exceeds max_input_bytes ({{}})",
                            self.max_input_bytes
                        ),
                    )
                    .with_port(port));
                }}
                self.pending_second.extend_from_slice(chunk);
                return Ok(());
            }}
            let s = self.stream.as_mut().ok_or_else(|| RunnerError::config("stream already finished"))?;
            push_second(s, chunk, out)
        }} else {{
            Err(RunnerError::config(format!("unknown streaming port `{{port}}`")).with_port(port))
        }}
    }}

    #[allow(clippy::too_many_arguments)]
    fn end<E1, P2, E2, F>(
        &mut self,
        port: &str,
        first_name: &str,
        second_name: &str,
        out: &mut Vec<u8>,
        mut end_first: E1,
        mut push_second: P2,
        mut end_second: E2,
        mut finish: F,
    ) -> Result<bool, RunnerError>
    where
        E1: FnMut(&mut S) -> Result<(), RunnerError>,
        P2: FnMut(&mut S, &[u8], &mut Vec<u8>) -> Result<(), RunnerError>,
        E2: FnMut(&mut S, &mut Vec<u8>) -> Result<(), RunnerError>,
        F: FnMut(S, &mut Vec<u8>) -> Result<(), RunnerError>,
    {{
        if port == first_name {{
            if self.first_ended {{
                return Err(RunnerError::config(format!("port `{{port}}` has already reached EOF")).with_port(port));
            }}
            let s = self.stream.as_mut().ok_or_else(|| RunnerError::config("stream already finished"))?;
            end_first(s)?;
            self.first_ended = true;
            let pending = std::mem::take(&mut self.pending_second);
            if !pending.is_empty() {{
                push_second(s, &pending, out)?;
            }}
            if self.pending_second_ended {{
                self.pending_second_ended = false;
                self.second_ended = true;
                end_second(s, out)?;
                let owned = self.stream.take().ok_or_else(|| RunnerError::config("stream already finished"))?;
                finish(owned, out)?;
                return Ok(true);
            }}
            Ok(false)
        }} else if port == second_name {{
            if self.second_ended || self.pending_second_ended {{
                return Err(RunnerError::config(format!("port `{{port}}` has already reached EOF")).with_port(port));
            }}
            if !self.first_ended {{
                self.pending_second_ended = true;
                return Ok(false);
            }}
            self.second_ended = true;
            let s = self.stream.as_mut().ok_or_else(|| RunnerError::config("stream already finished"))?;
            end_second(s, out)?;
            let owned = self.stream.take().ok_or_else(|| RunnerError::config("stream already finished"))?;
            finish(owned, out)?;
            Ok(true)
        }} else {{
            Err(RunnerError::config(format!("unknown streaming port `{{port}}`")).with_port(port))
        }}
    }}
}}

{fused_stream_defs}
{err_mappers}enum StepState {{
{fused_enum_variants}{enum_variants}    BufferedFallback {{
        bufs: BTreeMap<String, Vec<u8>>,
        ended: BTreeSet<String>,
    }},
}}

/// Incremental push-streaming DAG session (`moonwater-stream-v1`).
pub struct CompiledRecipeStream {{
    limits: ExecLimits,
    steps: Vec<Option<StepState>>,
    stage_cut_bufs: Vec<Vec<u8>>,
    sink_bufs: Vec<Vec<u8>>,
}}

impl CompiledRecipeStream {{
    pub fn new(limits: ExecLimits) -> Result<Self, RunnerError> {{
        let n = STEP_IDS.len();
        let mut steps = Vec::with_capacity(n);
        for idx in 0..n {{
            let cfg = STEP_CONFIGS[idx].as_bytes();
            let state = match idx {{
{init_arms}                _ => StepState::BufferedFallback {{ bufs: BTreeMap::new(), ended: BTreeSet::new() }},
            }};
            steps.push(Some(state));
        }}
        Ok(Self {{
            limits,
            steps,
            stage_cut_bufs: vec![Vec::new(); n],
            sink_bufs: vec![Vec::new(); n],
        }})
    }}

    pub fn push(&mut self, ext_port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), RunnerError> {{
        if !HAS_EXPLICIT_INPUTS {{
            if ext_port != STREAM_PORT_ORDER[0] {{
                return Err(RunnerError::config(format!("unknown streaming port `{{ext_port}}`")).with_port(ext_port));
            }}
            return self
                .push_step_port(0, ext_port, chunk, out)
                .map_err(|e| e.with_port_if_none(ext_port));
        }}
        let mut matched = false;
        for &(name, to_idx, to_port) in DECLARED_INPUTS {{
            if name == ext_port {{
                matched = true;
                self.push_step_port(to_idx, to_port, chunk, out)
                    .map_err(|e| e.with_port_if_none(ext_port))?;
            }}
        }}
        if !matched {{
            return Err(RunnerError::config(format!("unknown streaming port `{{ext_port}}`")).with_port(ext_port));
        }}
        Ok(())
    }}

    pub fn end_port(&mut self, ext_port: &str, out: &mut Vec<u8>) -> Result<(), RunnerError> {{
        if !HAS_EXPLICIT_INPUTS {{
            if ext_port != STREAM_PORT_ORDER[0] {{
                return Err(RunnerError::config(format!("unknown streaming port `{{ext_port}}`")).with_port(ext_port));
            }}
            return self
                .end_step_port(0, ext_port, out)
                .map_err(|e| e.with_port_if_none(ext_port));
        }}
        let mut matched = false;
        for &(name, to_idx, to_port) in DECLARED_INPUTS {{
            if name == ext_port {{
                matched = true;
                self.end_step_port(to_idx, to_port, out)
                    .map_err(|e| e.with_port_if_none(ext_port))?;
            }}
        }}
        if !matched {{
            return Err(RunnerError::config(format!("unknown streaming port `{{ext_port}}`")).with_port(ext_port));
        }}
        Ok(())
    }}

    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<(), RunnerError> {{
        if SINK_STEPS.len() >= 2 {{
            let mut sink_outputs = Vec::with_capacity(SINK_STEPS.len());
            for &idx in SINK_STEPS {{
                sink_outputs.push((idx, std::mem::take(&mut self.sink_bufs[idx])));
            }}
            write_fanout_bundle(sink_outputs, out)?;
        }}
        Ok(())
    }}

    fn push_step_port(
        &mut self,
        step_idx: usize,
        port: &str,
        chunk: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), RunnerError> {{
        if let Some(routed) = route_fused_stream_port(step_idx, port) {{
            let Some((leader_idx, vport)) = routed else {{
                return Ok(());
            }};
            let mut state = self.steps[leader_idx]
                .take()
                .ok_or_else(|| RunnerError::config(format!("step `{{}}` state missing", STEP_IDS[leader_idx])))?;
            let res = match &mut state {{
{fused_push_dispatch}                _ => Err(RunnerError::config("expected fused stream kernel state")),
            }};
            self.steps[leader_idx] = Some(state);
            return res;
        }}
        let is_direct_sink = SINK_STEPS.len() == 1 && SINK_STEPS[0] == step_idx;
        let mut state = self.steps[step_idx]
            .take()
            .ok_or_else(|| RunnerError::config(format!("step `{{}}` state missing", STEP_IDS[step_idx])))?;
        let mut local_out = Vec::new();
        let target_out: &mut Vec<u8> = if is_direct_sink {{ out }} else {{ &mut local_out }};
        let res = match &mut state {{
{push_arms}            StepState::BufferedFallback {{ bufs, ended }} => {{
                if ended.contains(port) {{
                    Err(RunnerError::config(format!("port `{{port}}` has already reached EOF")).with_port(port))
                }} else {{
                    let buf = bufs.entry(port.to_string()).or_default();
                    if chunk.len() > self.limits.max_input_bytes.saturating_sub(buf.len()) {{
                        Err(RunnerError::limit(
                            "input_too_large",
                            format!(
                                "buffered streaming port `{{port}}` exceeds max_input_bytes ({{}})",
                                self.limits.max_input_bytes
                            ),
                        )
                        .with_port(port))
                    }} else {{
                        buf.extend_from_slice(chunk);
                        Ok(())
                    }}
                }}
            }}
{fused_fallback_arm}        }};
        self.steps[step_idx] = Some(state);
        res.map_err(|e| e.with_step_if_none(STEP_IDS[step_idx]).with_tool_if_none(STEP_TOOL_IDS[step_idx]))?;
        if !is_direct_sink {{
            self.emit_and_propagate(step_idx, &local_out, false, out)?;
        }}
        Ok(())
    }}

    fn end_step_port(
        &mut self,
        step_idx: usize,
        port: &str,
        out: &mut Vec<u8>,
    ) -> Result<(), RunnerError> {{
        if let Some(routed) = route_fused_stream_port(step_idx, port) {{
            let Some((leader_idx, vport)) = routed else {{
                return Ok(());
            }};
            let mut state = self.steps[leader_idx]
                .take()
                .ok_or_else(|| RunnerError::config(format!("step `{{}}` state missing", STEP_IDS[leader_idx])))?;
            let res: Result<Option<Vec<(usize, Vec<u8>)>>, RunnerError> = match &mut state {{
{fused_end_dispatch}                _ => Err(RunnerError::config("expected fused stream kernel state")),
            }};
            self.steps[leader_idx] = Some(state);
            if let Some(outputs) = res? {{
                for (out_step_idx, bytes) in outputs {{
                    if SINK_STEPS.len() == 1 && SINK_STEPS[0] == out_step_idx {{
                        out.extend_from_slice(&bytes);
                    }} else {{
                        self.emit_and_propagate(out_step_idx, &bytes, true, out)?;
                    }}
                }}
            }}
            return Ok(());
        }}
        let is_direct_sink = SINK_STEPS.len() == 1 && SINK_STEPS[0] == step_idx;
        let mut state = self.steps[step_idx]
            .take()
            .ok_or_else(|| RunnerError::config(format!("step `{{}}` state missing", STEP_IDS[step_idx])))?;
        let mut local_out = Vec::new();
        let target_out: &mut Vec<u8> = if is_direct_sink {{ out }} else {{ &mut local_out }};
        let limits = &self.limits;
        let res: Result<bool, RunnerError> = match &mut state {{
{end_arms}            StepState::BufferedFallback {{ bufs, ended }} => {{
                if !ended.insert(port.to_string()) {{
                    Err(RunnerError::config(format!("port `{{port}}` has already reached EOF")).with_port(port))
                }} else if ended.len() == STEP_PORT_COUNTS[step_idx] {{
                    if STEP_PORT_COUNTS[step_idx] == 1 {{
                        let data = bufs.remove(port).unwrap_or_default();
                        run_step_single(step_idx, Cursor::new(data), target_out, limits)?;
                    }} else {{
                        let mut readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
                        for (k, v) in std::mem::take(bufs) {{
                            readers.insert(k, Box::new(Cursor::new(v)));
                        }}
                        run_step_multi(step_idx, &mut readers, target_out, limits)?;
                    }}
                    Ok(true)
                }} else {{
                    Ok(false)
                }}
            }}
{fused_fallback_arm}        }};
        self.steps[step_idx] = Some(state);
        let just_finished = res.map_err(|e| e.with_step_if_none(STEP_IDS[step_idx]).with_tool_if_none(STEP_TOOL_IDS[step_idx]))?;
        if !is_direct_sink {{
            self.emit_and_propagate(step_idx, &local_out, just_finished, out)?;
        }}
        Ok(())
    }}

    fn emit_and_propagate(
        &mut self,
        step_idx: usize,
        emitted: &[u8],
        just_finished: bool,
        out: &mut Vec<u8>,
    ) -> Result<(), RunnerError> {{
        let is_multi_sink = SINK_STEPS.len() >= 2 && SINK_STEPS.contains(&step_idx);
        let mut has_stage_cut = false;
        for &(from_idx, _, _, is_stream) in EDGES {{
            if from_idx == step_idx && !is_stream {{
                has_stage_cut = true;
                break;
            }}
        }}
        if !emitted.is_empty() {{
            if is_multi_sink {{
                self.sink_bufs[step_idx].extend_from_slice(emitted);
            }} else {{
                if has_stage_cut {{
                    self.stage_cut_bufs[step_idx].extend_from_slice(emitted);
                }}
                for &(from_idx, to_idx, to_port, is_stream) in EDGES {{
                    if from_idx == step_idx && is_stream {{
                        self.push_step_port(to_idx, to_port, emitted, out)?;
                    }}
                }}
            }}
        }}
        if just_finished {{
            if has_stage_cut {{
                let buf = std::mem::take(&mut self.stage_cut_bufs[step_idx]);
                for &(from_idx, to_idx, to_port, is_stream) in EDGES {{
                    if from_idx == step_idx && !is_stream {{
                        self.push_step_port(to_idx, to_port, &buf, out)?;
                        self.end_step_port(to_idx, to_port, out)?;
                    }}
                }}
            }}
            for &(from_idx, to_idx, to_port, is_stream) in EDGES {{
                if from_idx == step_idx && is_stream {{
                    self.end_step_port(to_idx, to_port, out)?;
                }}
            }}
        }}
        Ok(())
    }}
}}
"##
    )
}

#[allow(clippy::too_many_arguments)]
fn generate_runner_lib_rs(
    validated: &ValidatedRecipe,
    recipe_sha256: &str,
    canonical_recipe_json: &str,
    builder_version: &str,
    wave_plan: &RecipeWavePlan,
    fusion_plan: Option<&FusionPlan>,
    build_metadata_json: &str,
    stream_port_order: &[String],
) -> Result<String, CliError> {
    let header = provenance_header(
        "Standalone compiled recipe runner library",
        &validated.id,
        &validated.version,
        recipe_sha256,
    );
    let sinks = validated.sink_indices();

    let mut step_port_counts = Vec::with_capacity(validated.ordered_steps.len());
    let mut single_arms = String::new();
    let mut multi_arms = String::new();
    for (idx, step) in validated.ordered_steps.iter().enumerate() {
        let port_count = tool_input_ports(step.tool)?.len();
        step_port_counts.push(port_count);
        let (is_multi, body) = codegen_tool_call(step.tool.id, step.tool.version)?;
        if is_multi {
            let _ = writeln!(multi_arms, "        {idx} => {body},");
        } else {
            let _ = writeln!(single_arms, "        {idx} => {body},");
        }
    }

    let mut step_ids_lit = String::new();
    let mut step_tool_ids_lit = String::new();
    let mut step_configs_lit = String::new();
    let mut step_port_counts_lit = String::new();
    let mut step_waves_lit = String::new();
    for (idx, step) in validated.ordered_steps.iter().enumerate() {
        let _ = write!(step_ids_lit, "{}, ", rust_str(&step.id));
        let _ = write!(step_tool_ids_lit, "{}, ", rust_str(step.tool.id));
        let _ = write!(step_configs_lit, "{}, ", rust_str(&step.config_canonical));
        let _ = write!(step_port_counts_lit, "{}, ", step_port_counts[idx]);
        let _ = write!(step_waves_lit, "{}, ", wave_plan.wave_of_step[idx]);
    }

    let step_idx_by_id: BTreeMap<&str, usize> = validated
        .ordered_steps
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();

    let mut declared_inputs_lit = String::new();
    for binding in &validated.inputs {
        let to_idx = step_idx_by_id[binding.to_step.as_str()];
        let _ = write!(
            declared_inputs_lit,
            "({}, {to_idx}, {}), ",
            rust_str(&binding.name),
            rust_str(&binding.to_port)
        );
    }

    let mut sink_steps_lit = String::new();
    for &s in &sinks {
        let _ = write!(sink_steps_lit, "{s}, ");
    }

    let mut edges_lit = String::new();
    for (edge, kind) in validated.edges.iter().zip(&wave_plan.edge_kinds) {
        let is_stream = matches!(kind, RecipeEdgeFlowKind::StreamEdge);
        let _ = write!(
            edges_lit,
            "({}, {}, {}, {is_stream}), ",
            edge.from_step,
            edge.to_step,
            rust_str(&edge.to_port)
        );
    }

    let mut out = String::new();
    out.push_str(&header);
    let _ = write!(
        out,
        r##"
#![forbid(unsafe_code)]
#![allow(dead_code, unused_imports, unused_variables, unused_mut, clippy::result_large_err)]

pub mod json;
pub mod pipe;
pub mod sha256;

use std::collections::{{BTreeMap, BTreeSet, HashMap, HashSet}};
use std::io::{{self, BufRead, Cursor, Read, Write}};
use std::sync::Arc;

use crate::json::{{parse_json, JsonValue}};

pub const EXIT_OK: u8 = 0;
pub const EXIT_IO: u8 = 1;
pub const EXIT_INPUT: u8 = 2;
pub const EXIT_CONFIG: u8 = 3;
pub const EXIT_LIMIT: u8 = 4;

pub const RECIPE_ID: &str = {recipe_id};
pub const RECIPE_VERSION: &str = {recipe_version};
pub const RECIPE_SHA256: &str = {recipe_sha256};
pub const RECIPE_CANONICAL_JSON: &str = {recipe_canonical_json};
pub const MOONWATER_BUILDER_VERSION: &str = {builder_version};
pub const SCIENTIFIC_VALIDATION: &str = "not-provided";
pub const HAS_EXPLICIT_INPUTS: bool = {has_explicit_inputs};
pub const DECLARED_INPUTS: &[(&str, usize, &str)] = &[{declared_inputs_lit}];
pub const STEP_IDS: &[&str] = &[{step_ids_lit}];
pub const STEP_TOOL_IDS: &[&str] = &[{step_tool_ids_lit}];
pub const STEP_CONFIGS: &[&str] = &[{step_configs_lit}];
pub const STEP_PORT_COUNTS: &[usize] = &[{step_port_counts_lit}];
pub const NUM_WAVES: usize = {num_waves};
pub const STEP_WAVES: &[usize] = &[{step_waves_lit}];
pub const SINK_STEPS: &[usize] = &[{sink_steps_lit}];
/// `(from_step, to_step, to_port, is_stream_edge)` in validated recipe order.
pub const EDGES: &[(usize, usize, &str, bool)] = &[{edges_lit}];
pub const RECIPE_BUILD_METADATA_JSON: &str = {build_metadata_json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerError {{
    pub exit_code: u8,
    pub kind: &'static str,
    pub message: String,
    pub line: Option<u64>,
    pub record: Option<u64>,
    pub tool: Option<String>,
    pub step: Option<String>,
    pub port: Option<String>,
    pub hint: Option<String>,
}}

fn default_hint_for(exit_code: u8, kind: &str) -> Option<String> {{
    match kind {{
        "compressed_input" => Some("Re-run after decompressing gzip/BGZF input.".to_string()),
        "chrom_naming_mismatch" => Some("Harmonize contig names (for example, chr1 vs 1).".to_string()),
        "unmapped_chrom" => Some("Add missing contigs to the aliases map.".to_string()),
        "duplicate_output_chrom" => Some("Ensure each emitted contig maps to a unique output name.".to_string()),
        "non_snp_site" => Some("Provide biallelic ACGT SNP records only.".to_string()),
        "ref_mismatch" => Some("Verify VCF and FASTA use the same reference genome assembly.".to_string()),
        "missing_sample" => Some("Ensure both VCFs contain the required sample columns.".to_string()),
        "insufficient_records" => Some("Provide enough intervals for the pinned sampleSize.".to_string()),
        "non_finite_weight" => Some("Re-export safetensors weights with finite F32 or F64 values.".to_string()),
        "missing_feature" => Some("Ensure all required featureNames appear in the features input.".to_string()),
        "limit_exceeded" | "header_too_large" | "model_too_large" | "input_too_large"
        | "output_too_large" | "decompressed_too_large" | "target_bases_too_large"
        | "too_many_references" | "ref_name_too_long" | "record_too_large"
        | "reference_too_large" | "line_too_long" | "line_too_large" | "too_many_records"
        | "too_many_breakpoints" | "too_many_distinct_kmers" | "too_many_leading_empty_lines"
            if exit_code == EXIT_LIMIT =>
        {{
            Some("Increase the relevant --max-* execution limit if this input size is expected.".to_string())
        }}
        _ => None,
    }}
}}

impl RunnerError {{
    pub fn input(kind: &'static str, message: impl Into<String>, line: Option<u64>, record: Option<u64>) -> Self {{
        Self {{
            exit_code: EXIT_INPUT,
            kind,
            message: message.into(),
            line,
            record,
            tool: None,
            step: None,
            port: None,
            hint: default_hint_for(EXIT_INPUT, kind),
        }}
    }}

    pub fn config_kind(kind: &'static str, message: impl Into<String>) -> Self {{
        Self {{
            exit_code: EXIT_CONFIG,
            kind,
            message: message.into(),
            line: None,
            record: None,
            tool: None,
            step: None,
            port: None,
            hint: default_hint_for(EXIT_CONFIG, kind),
        }}
    }}

    pub fn config(message: impl Into<String>) -> Self {{
        Self::config_kind("invalid_config", message)
    }}

    pub fn usage(message: impl Into<String>) -> Self {{
        Self::config_kind("invalid_usage", message)
    }}

    pub fn limit(kind: &'static str, message: impl Into<String>) -> Self {{
        Self {{
            exit_code: EXIT_LIMIT,
            kind,
            message: message.into(),
            line: None,
            record: None,
            tool: None,
            step: None,
            port: None,
            hint: default_hint_for(EXIT_LIMIT, kind),
        }}
    }}

    pub fn io(message: impl Into<String>) -> Self {{
        Self {{
            exit_code: EXIT_IO,
            kind: "io_error",
            message: message.into(),
            line: None,
            record: None,
            tool: None,
            step: None,
            port: None,
            hint: None,
        }}
    }}

    #[must_use]
    pub fn with_tool(mut self, tool: impl Into<String>) -> Self {{
        self.tool = Some(tool.into());
        self
    }}

    #[must_use]
    pub fn with_tool_if_none(mut self, tool: impl Into<String>) -> Self {{
        if self.tool.is_none() {{
            self.tool = Some(tool.into());
        }}
        self
    }}

    #[must_use]
    pub fn with_step(mut self, step: impl Into<String>) -> Self {{
        self.step = Some(step.into());
        self
    }}

    #[must_use]
    pub fn with_step_if_none(mut self, step: impl Into<String>) -> Self {{
        if self.step.is_none() {{
            self.step = Some(step.into());
        }}
        self
    }}

    #[must_use]
    pub fn with_port(mut self, port: impl Into<String>) -> Self {{
        self.port = Some(port.into());
        self
    }}

    #[must_use]
    pub fn with_port_if_none(mut self, port: impl Into<String>) -> Self {{
        if self.port.is_none() {{
            self.port = Some(port.into());
        }}
        self
    }}

    pub fn to_json(&self) -> String {{
        let mut map = BTreeMap::new();
        map.insert("exitCode".to_string(), JsonValue::Int(i64::from(self.exit_code)));
        if let Some(ref hint) = self.hint {{
            map.insert("hint".to_string(), JsonValue::String(hint.clone()));
        }}
        map.insert("kind".to_string(), JsonValue::String(self.kind.to_string()));
        if let Some(line) = self.line {{
            map.insert("line".to_string(), JsonValue::Int(line as i64));
        }}
        map.insert("message".to_string(), JsonValue::String(self.message.clone()));
        if let Some(ref port) = self.port {{
            map.insert("port".to_string(), JsonValue::String(port.clone()));
        }}
        if let Some(record) = self.record {{
            map.insert("record".to_string(), JsonValue::Int(record as i64));
        }}
        if let Some(ref step) = self.step {{
            map.insert("step".to_string(), JsonValue::String(step.clone()));
        }}
        if let Some(ref tool) = self.tool {{
            map.insert("tool".to_string(), JsonValue::String(tool.clone()));
        }}
        JsonValue::Object(map).to_canonical_string()
    }}

    pub fn to_text(&self) -> String {{
        let mut out = format!("error[{{}}] (exit {{}}): {{}}", self.kind, self.exit_code, self.message);
        let mut meta = Vec::new();
        if let Some(ref tool) = self.tool {{ meta.push(format!("tool: {{tool}}")); }}
        if let Some(ref step) = self.step {{ meta.push(format!("step: {{step}}")); }}
        if let Some(ref port) = self.port {{ meta.push(format!("port: {{port}}")); }}
        if let Some(line) = self.line {{ meta.push(format!("line: {{line}}")); }}
        if let Some(record) = self.record {{ meta.push(format!("record: {{record}}")); }}
        if !meta.is_empty() {{
            out.push_str("\n  ");
            out.push_str(&meta.join("  "));
        }}
        if let Some(ref hint) = self.hint {{
            out.push_str("\n  hint: ");
            out.push_str(hint);
        }}
        out
    }}
}}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecLimits {{
    pub max_record_bytes: usize,
    pub max_line_bytes: usize,
    pub max_records: usize,
    pub max_distinct_kmers: usize,
    pub max_leading_empty_lines: u64,
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    pub max_decompressed_bytes: u64,
    pub threads: usize,
}}

impl Default for ExecLimits {{
    fn default() -> Self {{
        #[cfg(target_pointer_width = "64")]
        let default_max_input_bytes: usize = 4 * 1024 * 1024 * 1024;
        #[cfg(not(target_pointer_width = "64"))]
        let default_max_input_bytes: usize = 1024 * 1024 * 1024;
        Self {{
            max_record_bytes: 1 << 30,
            max_line_bytes: 1024 * 1024,
            max_records: 50_000_000,
            max_distinct_kmers: 10_000_000,
            max_leading_empty_lines: 1_000_000,
            max_input_bytes: default_max_input_bytes,
            max_output_bytes: 1024 * 1024 * 1024,
            max_decompressed_bytes: 4 * 1024 * 1024 * 1024,
            threads: 1,
        }}
    }}
}}

fn kind_tag(debug_str: &str) -> &str {{
    debug_str.split(&[' ', '{{'][..]).next().unwrap_or(debug_str)
}}

fn map_seqio_err(kind_dbg: &str, msg: String, line: Option<u64>, record: Option<u64>) -> RunnerError {{
    match kind_tag(kind_dbg) {{
        "RecordTooLarge" => RunnerError::limit("record_too_large", msg),
        "Io" => RunnerError::io(msg),
        tag => {{
            let kind = match tag {{
                "CompressedInput" => "compressed_input",
                "MissingHeader" => "missing_header",
                "CommentLine" => "comment_line",
                "InvalidSequenceByte" => "invalid_sequence_byte",
                "InvalidQualityByte" => "invalid_quality_byte",
                "MissingSeparator" => "missing_separator",
                "SeparatorMismatch" => "separator_mismatch",
                "LengthMismatch" => "length_mismatch",
                "TruncatedRecord" => "truncated_record",
                "InvalidHeader" => "invalid_header",
                "AfterError" => "after_error",
                _ => "input_error",
            }};
            RunnerError::input(kind, msg, line, record)
        }}
    }}
}}

fn map_bedio_err(kind_dbg: &str, msg: String, line: Option<u64>, record: Option<u64>) -> RunnerError {{
    match kind_tag(kind_dbg) {{
        "LineTooLong" => RunnerError::limit("line_too_long", msg),
        "TooManyRecords" => RunnerError::limit("too_many_records", msg),
        "Io" => RunnerError::io(msg),
        tag => {{
            let kind = match tag {{
                "CompressedInput" => "compressed_input",
                "TooFewFields" => "too_few_fields",
                "InvalidChrom" => "invalid_chrom",
                "InvalidStart" => "invalid_start",
                "InvalidEnd" => "invalid_end",
                "EmptyOrInvertedInterval" => "empty_or_inverted_interval",
                "AfterError" => "after_error",
                "InvalidWrite" => "invalid_write",
                _ => "input_error",
            }};
            RunnerError::input(kind, msg, line, record)
        }}
    }}
}}

fn map_vcfio_err(kind_dbg: &str, msg: String, line: Option<u64>, record: Option<u64>) -> RunnerError {{
    match kind_tag(kind_dbg) {{
        "LineTooLong" => RunnerError::limit("line_too_long", msg),
        "TooManyRecords" => RunnerError::limit("too_many_records", msg),
        "HeaderTooLarge" => RunnerError::limit("header_too_large", msg),
        "Io" => RunnerError::io(msg),
        tag => {{
            let kind = match tag {{
                "CompressedInput" => "compressed_input",
                "EmptyInput" => "empty_input",
                "MissingFileFormat" => "missing_fileformat",
                "MissingHeader" => "missing_header",
                "InvalidHeader" => "invalid_header",
                "EmptyLine" => "empty_line",
                "TooFewFields" => "too_few_fields",
                "ColumnCountMismatch" => "column_count_mismatch",
                "InvalidChrom" => "invalid_chrom",
                "InvalidPos" => "invalid_pos",
                "InvalidId" => "invalid_id",
                "InvalidRef" => "invalid_ref",
                "InvalidAlt" => "invalid_alt",
                "InvalidQual" => "invalid_qual",
                "InvalidFilter" => "invalid_filter",
                "InvalidField" => "invalid_field",
                "AfterError" => "after_error",
                _ => "input_error",
            }};
            RunnerError::input(kind, msg, line, record)
        }}
    }}
}}

fn map_gffio_err(kind_dbg: &str, msg: String, line: Option<u64>, record: Option<u64>) -> RunnerError {{
    match kind_tag(kind_dbg) {{
        "LineTooLong" => RunnerError::limit("line_too_long", msg),
        "TooManyRecords" => RunnerError::limit("too_many_records", msg),
        "Io" => RunnerError::io(msg),
        tag => {{
            let kind = match tag {{
                "CompressedInput" => "compressed_input",
                "TooFewFields" => "too_few_fields",
                "TooManyFields" => "too_many_fields",
                "InvalidSeqid" => "invalid_seqid",
                "InvalidSource" => "invalid_source",
                "InvalidFeatureType" => "invalid_feature_type",
                "InvalidStart" => "invalid_start",
                "InvalidEnd" => "invalid_end",
                "InvalidInterval" => "invalid_interval",
                "InvalidScore" => "invalid_score",
                "InvalidStrand" => "invalid_strand",
                "InvalidPhase" => "invalid_phase",
                "InvalidAttributes" => "invalid_attributes",
                "AfterError" => "after_error",
                _ => "input_error",
            }};
            RunnerError::input(kind, msg, line, record)
        }}
    }}
}}

fn map_genome_err(kind_dbg: &str, msg: String, line: Option<u64>, record: Option<u64>) -> RunnerError {{
    match kind_tag(kind_dbg) {{
        "LineTooLong" => RunnerError::limit("line_too_long", msg),
        "TooManyRecords" => RunnerError::limit("too_many_records", msg),
        "Io" => RunnerError::io(msg),
        tag => {{
            let kind = match tag {{
                "CompressedInput" => "compressed_input",
                "EmptyGenome" => "empty_genome",
                "TooFewFields" => "too_few_fields",
                "InvalidChrom" => "invalid_chrom",
                "InvalidSize" => "invalid_chrom_size",
                "DuplicateChrom" => "duplicate_chrom",
                _ => "input_error",
            }};
            RunnerError::input(kind, msg, line, record)
        }}
    }}
}}

fn run_step_single<R: BufRead, W: Write>(
    step_idx: usize,
    reader: R,
    mut writer: W,
    limits: &ExecLimits,
) -> Result<(), RunnerError> {{
    let config_json = STEP_CONFIGS[step_idx].as_bytes();
    let res = (|| -> Result<(), RunnerError> {{
        match step_idx {{
{single_arms}            _ => Err(RunnerError::config(format!("step {{}} requires named input ports", STEP_IDS[step_idx]))),
        }}
    }})();
    res.map_err(|e| e.with_step_if_none(STEP_IDS[step_idx]).with_tool_if_none(STEP_TOOL_IDS[step_idx]))
}}

fn run_step_multi<W: Write>(
    step_idx: usize,
    inputs: &mut BTreeMap<String, Box<dyn BufRead + Send>>,
    mut writer: W,
    limits: &ExecLimits,
) -> Result<(), RunnerError> {{
    let config_json = STEP_CONFIGS[step_idx].as_bytes();
    let res = (|| -> Result<(), RunnerError> {{
        match step_idx {{
{multi_arms}            _ => {{
                if STEP_PORT_COUNTS[step_idx] == 1 {{
                    if let Some((_, reader)) = inputs.pop_first() {{
                        return run_step_single(step_idx, reader, writer, limits);
                    }}
                }}
                Err(RunnerError::config(format!("no multi-input runner wired for step {{}}", STEP_IDS[step_idx])))
            }}
        }}
    }})();
    res.map_err(|e| e.with_step_if_none(STEP_IDS[step_idx]).with_tool_if_none(STEP_TOOL_IDS[step_idx]))
}}

fn write_fanout_bundle<W: Write>(sink_outputs: Vec<(usize, Vec<u8>)>, mut writer: W) -> Result<(), RunnerError> {{
    let mut outputs_map = BTreeMap::new();
    for (idx, bytes) in sink_outputs {{
        let step_id = STEP_IDS[idx];
        let tool_id = STEP_TOOL_IDS[idx];
        let text = std::str::from_utf8(&bytes)
            .map_err(|e| RunnerError::io(format!("fan-out sink `{{step_id}}` emitted non-UTF-8 output: {{e}}")).with_step(step_id).with_tool(tool_id))?;
        let parsed = parse_json(text)
            .map_err(|e| RunnerError::io(format!("fan-out sink `{{step_id}}` emitted non-JSON output: {{e}}")).with_step(step_id).with_tool(tool_id))?;
        outputs_map.insert(step_id.to_string(), parsed);
    }}
    let mut recipe_map = BTreeMap::new();
    recipe_map.insert("id".to_string(), JsonValue::String(RECIPE_ID.to_string()));
    recipe_map.insert("version".to_string(), JsonValue::String(RECIPE_VERSION.to_string()));
    let mut root = BTreeMap::new();
    root.insert("outputs".to_string(), JsonValue::Object(outputs_map));
    root.insert("recipe".to_string(), JsonValue::Object(recipe_map));
    root.insert("schemaVersion".to_string(), JsonValue::String("1".to_string()));
    let mut encoded = JsonValue::Object(root).to_canonical_string();
    encoded.push('\n');
    writer.write_all(encoded.as_bytes()).map_err(|e| RunnerError::io(format!("failed to write fan-out bundle: {{e}}")))
}}

fn build_children() -> Vec<Vec<usize>> {{
    let n = STEP_IDS.len();
    let mut children = vec![Vec::new(); n];
    for &(from_idx, to_idx, _, _) in EDGES {{
        children[from_idx].push(to_idx);
    }}
    for kids in &mut children {{
        kids.sort_unstable();
        kids.dedup();
    }}
    children
}}

fn acquire_ext_reader(
    ext_name: &str,
    input_readers: &mut BTreeMap<String, Box<dyn BufRead + Send>>,
    remaining_ext: &mut HashMap<&str, usize>,
    ext_bufs: &mut HashMap<String, Arc<[u8]>>,
    limits: &ExecLimits,
) -> Result<Box<dyn BufRead + Send>, RunnerError> {{
    let rem = remaining_ext.get_mut(ext_name).expect("validated external consumer count");
    if *rem == 1 && !ext_bufs.contains_key(ext_name) {{
        *rem = 0;
        return Ok(input_readers.remove(ext_name).expect("validated external recipe input"));
    }}
    if !ext_bufs.contains_key(ext_name) {{
        let mut raw = input_readers.remove(ext_name).expect("validated external recipe input");
        let cap = (limits.max_input_bytes as u64).saturating_add(1);
        let mut buf = Vec::new();
        Read::read_to_end(&mut Read::take(&mut raw, cap), &mut buf)
            .map_err(|e| RunnerError::io(format!("failed to read recipe input `{{ext_name}}`: {{e}}")).with_port(ext_name))?;
        if buf.len() > limits.max_input_bytes {{
            return Err(RunnerError::limit("input_too_large", format!("fanned-out recipe input `{{ext_name}}` exceeds max_input_bytes ({{}})", limits.max_input_bytes)).with_port(ext_name));
        }}
        ext_bufs.insert(ext_name.to_string(), Arc::from(buf));
    }}
    let shared = Arc::clone(&ext_bufs[ext_name]);
    *rem -= 1;
    if *rem == 0 {{
        ext_bufs.remove(ext_name);
    }}
    Ok(Box::new(Cursor::new(shared)))
}}

fn execute_topological<R: BufRead + Send, W: Write>(
    mut single_root_reader: Option<R>,
    mut ext_readers: Option<&mut BTreeMap<String, Box<dyn BufRead + Send>>>,
    mut writer: W,
    limits: &ExecLimits,
    mut inspect: Option<&mut BTreeMap<String, Vec<u8>>>,
) -> Result<(), RunnerError> {{
    let n = STEP_IDS.len();
    let children = build_children();
    let single_sink = (SINK_STEPS.len() == 1).then(|| SINK_STEPS[0]);

    let mut incoming_edges: Vec<Vec<(usize, &str)>> = vec![Vec::new(); n];
    let mut remaining_consumers: Vec<usize> = vec![0; n];
    for &(from_idx, to_idx, to_port, _) in EDGES {{
        incoming_edges[to_idx].push((from_idx, to_port));
        remaining_consumers[from_idx] += 1;
    }}

    let mut external_bindings: Vec<Vec<(&str, &str)>> = vec![Vec::new(); n];
    let mut remaining_ext_consumers: HashMap<&str, usize> = HashMap::new();
    for &(ext_name, to_idx, to_port) in DECLARED_INPUTS {{
        external_bindings[to_idx].push((ext_name, to_port));
        *remaining_ext_consumers.entry(ext_name).or_insert(0) += 1;
    }}
    let mut ext_buffers: HashMap<String, Arc<[u8]>> = HashMap::new();
    let mut buffers: Vec<Option<Arc<[u8]>>> = vec![None; n];
    let mut sink_outputs: Vec<(usize, Vec<u8>)> = Vec::new();

    let use_fused = inspect.is_none() && FUSED_KERNEL_COUNT > 0;
    let wave_count = if use_fused {{ NUM_WAVES }} else {{ 1 }};

    for wave_idx in 0..wave_count {{
        for idx in 0..n {{
            if use_fused && (STEP_WAVES[idx] != wave_idx || FUSED_STEP_MASK[idx]) {{
                continue;
            }}
            let is_direct_sink = single_sink == Some(idx);
            let mut out_buf = Vec::new();

            if !HAS_EXPLICIT_INPUTS && idx == 0 {{
                let mut r = single_root_reader.take().expect("root reader available once");
                run_step_single(idx, &mut r, &mut out_buf, limits)?;
            }} else if STEP_PORT_COUNTS[idx] == 1 {{
                if let Some(&(ext_name, _)) = external_bindings[idx].first() {{
                    let raw_ext = ext_readers.as_mut().expect("external readers required");
                    let mut r = acquire_ext_reader(ext_name, raw_ext, &mut remaining_ext_consumers, &mut ext_buffers, limits)?;
                    run_step_single(idx, &mut r, &mut out_buf, limits)
                        .map_err(|e| e.with_port_if_none(ext_name))?;
                    let _ = io::copy(&mut r, &mut io::sink());
                }} else {{
                    let (from_idx, _) = incoming_edges[idx][0];
                    let parent_bytes = buffers[from_idx].as_ref().expect("upstream buffer ready");
                    let res = run_step_single(idx, Cursor::new(parent_bytes.as_ref()), &mut out_buf, limits);
                    remaining_consumers[from_idx] -= 1;
                    if remaining_consumers[from_idx] == 0 {{
                        buffers[from_idx] = None;
                    }}
                    res?;
                }}
            }} else {{
                let mut step_readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
                if let Some(ref mut raw_ext) = ext_readers {{
                    for &(ext_name, to_port) in &external_bindings[idx] {{
                        let r = acquire_ext_reader(ext_name, raw_ext, &mut remaining_ext_consumers, &mut ext_buffers, limits)?;
                        step_readers.insert(to_port.to_string(), r);
                    }}
                }}
                for &(from_idx, to_port) in &incoming_edges[idx] {{
                    let parent_arc = buffers[from_idx].as_ref().expect("upstream buffer ready");
                    step_readers.insert(to_port.to_string(), Box::new(Cursor::new(Arc::clone(parent_arc))));
                }}
                let res = run_step_multi(idx, &mut step_readers, &mut out_buf, limits);
                if res.is_ok() {{
                    for r in step_readers.values_mut() {{
                        let _ = io::copy(r, &mut io::sink());
                    }}
                }}
                drop(step_readers);
                for &(from_idx, _) in &incoming_edges[idx] {{
                    remaining_consumers[from_idx] -= 1;
                    if remaining_consumers[from_idx] == 0 {{
                        buffers[from_idx] = None;
                    }}
                }}
                res?;
            }}

            if let Some(map) = inspect.as_deref_mut() {{
                map.insert(STEP_IDS[idx].to_string(), out_buf.clone());
            }}

            if is_direct_sink {{
                writer.write_all(&out_buf).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {{e}}")))?;
                return Ok(());
            }} else if children[idx].is_empty() {{
                sink_outputs.push((idx, out_buf));
            }} else {{
                buffers[idx] = Some(Arc::from(out_buf));
            }}
        }}

        if use_fused {{
            run_fused_kernels_for_wave(
                wave_idx,
                &mut single_root_reader,
                &mut ext_readers,
                &mut remaining_ext_consumers,
                &mut ext_buffers,
                &incoming_edges,
                &mut buffers,
                &mut remaining_consumers,
                &external_bindings,
                &mut sink_outputs,
                limits,
            )?;
        }}
    }}

    if let Some(s_idx) = single_sink {{
        if let Some((_, out_buf)) = sink_outputs.into_iter().find(|(i, _)| *i == s_idx) {{
            writer.write_all(&out_buf).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {{e}}")))?;
            return Ok(());
        }}
        return Err(RunnerError::io("single fused sink produced no output"));
    }}

    write_fanout_bundle(sink_outputs, writer)
}}

#[cfg(not(target_arch = "wasm32"))]
enum StageReader {{
    Pipe(pipe::PipeReader),
    Fanout(pipe::FanoutReader),
}}

#[cfg(not(target_arch = "wasm32"))]
impl StageReader {{
    fn saw_aborted_eof(&self) -> bool {{
        match self {{
            StageReader::Pipe(pr) => pr.saw_aborted_eof(),
            StageReader::Fanout(fr) => fr.saw_aborted_eof(),
        }}
    }}
}}

#[cfg(not(target_arch = "wasm32"))]
impl Read for StageReader {{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {{
        match self {{
            StageReader::Pipe(pr) => pr.read(buf),
            StageReader::Fanout(fr) => fr.read(buf),
        }}
    }}
}}

#[cfg(not(target_arch = "wasm32"))]
impl BufRead for StageReader {{
    fn fill_buf(&mut self) -> io::Result<&[u8]> {{
        match self {{
            StageReader::Pipe(pr) => pr.fill_buf(),
            StageReader::Fanout(fr) => fr.fill_buf(),
        }}
    }}
    fn consume(&mut self, amt: usize) {{
        match self {{
            StageReader::Pipe(pr) => pr.consume(amt),
            StageReader::Fanout(fr) => fr.consume(amt),
        }}
    }}
}}

#[cfg(not(target_arch = "wasm32"))]
struct TrackedStageReader {{
    inner: StageReader,
    saw_aborted: Arc<std::sync::atomic::AtomicBool>,
}}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TrackedStageReader {{
    fn drop(&mut self) {{
        if self.inner.saw_aborted_eof() {{
            self.saw_aborted.store(true, std::sync::atomic::Ordering::Release);
        }}
    }}
}}

#[cfg(not(target_arch = "wasm32"))]
impl Read for TrackedStageReader {{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {{
        self.inner.read(buf)
    }}
}}

#[cfg(not(target_arch = "wasm32"))]
impl BufRead for TrackedStageReader {{
    fn fill_buf(&mut self) -> io::Result<&[u8]> {{ self.inner.fill_buf() }}
    fn consume(&mut self, amt: usize) {{ self.inner.consume(amt); }}
}}

#[cfg(not(target_arch = "wasm32"))]
enum StageWriter {{
    Pipe(pipe::PipeWriter),
    Fanout(pipe::FanoutWriter),
    Sink(Vec<u8>),
}}

#[cfg(not(target_arch = "wasm32"))]
impl StageWriter {{
    fn finish(&mut self, ok: bool) -> Result<(), RunnerError> {{
        match self {{
            StageWriter::Pipe(pw) => {{
                if ok {{
                    pw.flush().map_err(|e| RunnerError::io(format!("failed to flush edge pipe: {{e}}")))
                }} else {{
                    pw.abort();
                    Ok(())
                }}
            }}
            StageWriter::Fanout(fw) => {{
                if ok {{
                    fw.flush().map_err(|e| RunnerError::io(format!("failed to flush fan-out pipe: {{e}}")))
                }} else {{
                    fw.abort();
                    Ok(())
                }}
            }}
            StageWriter::Sink(_) => Ok(()),
        }}
    }}
    fn into_sink_bytes(self) -> Option<Vec<u8>> {{
        match self {{
            StageWriter::Sink(b) => Some(b),
            _ => None,
        }}
    }}
}}

#[cfg(not(target_arch = "wasm32"))]
impl Write for StageWriter {{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {{
        match self {{
            StageWriter::Pipe(pw) => pw.write(buf),
            StageWriter::Fanout(fw) => fw.write(buf),
            StageWriter::Sink(b) => b.write(buf),
        }}
    }}
    fn flush(&mut self) -> io::Result<()> {{
        match self {{
            StageWriter::Pipe(pw) => pw.flush(),
            StageWriter::Fanout(fw) => fw.flush(),
            StageWriter::Sink(b) => b.flush(),
        }}
    }}
}}

#[cfg(not(target_arch = "wasm32"))]
struct StageOutcome {{
    result: Result<(), RunnerError>,
    saw_aborted_eof: bool,
    sink_bytes: Option<Vec<u8>>,
}}

#[cfg(not(target_arch = "wasm32"))]
enum StepInput<R: BufRead + Send> {{
    SingleRoot(R),
    StepPorts {{
        static_readers: BTreeMap<String, Box<dyn BufRead + Send>>,
        stream_port: Option<String>,
        stream_reader: Option<StageReader>,
        single_ext_port_name: Option<String>,
    }},
}}

#[cfg(not(target_arch = "wasm32"))]
fn run_component_step<R: BufRead + Send, W: Write>(
    step_idx: usize,
    input: StepInput<R>,
    writer: &mut W,
    limits: &ExecLimits,
) -> (Result<(), RunnerError>, bool) {{
    match input {{
        StepInput::SingleRoot(mut reader) => (run_step_single(step_idx, &mut reader, writer, limits), false),
        StepInput::StepPorts {{ static_readers: mut sr_map, stream_port, stream_reader, single_ext_port_name }} => {{
            if STEP_PORT_COUNTS[step_idx] == 1 {{
                if let Some(mut sr) = stream_reader {{
                    let res = run_step_single(step_idx, &mut sr, writer, limits);
                    let saw_aborted = sr.saw_aborted_eof();
                    if res.is_ok() {{
                        let _ = io::copy(&mut sr, &mut io::sink());
                    }}
                    drop(sr);
                    return (res, saw_aborted);
                }}
                let (port_key, mut reader) = sr_map.into_iter().next().expect("single-port static reader");
                let res = run_step_single(step_idx, &mut reader, writer, limits).map_err(|e| {{
                    if single_ext_port_name.is_some() {{ e.with_port_if_none(&port_key) }} else {{ e }}
                }});
                if res.is_ok() && single_ext_port_name.is_some() {{
                    let _ = io::copy(&mut reader, &mut io::sink());
                }}
                return (res, false);
            }}
            let aborted_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
            if let (Some(port_name), Some(sr)) = (stream_port, stream_reader) {{
                sr_map.insert(port_name, Box::new(TrackedStageReader {{ inner: sr, saw_aborted: Arc::clone(&aborted_flag) }}));
            }}
            let res = run_step_multi(step_idx, &mut sr_map, writer, limits);
            if res.is_ok() {{
                for r in sr_map.values_mut() {{
                    let _ = io::copy(r, &mut io::sink());
                }}
            }}
            drop(sr_map);
            (res, aborted_flag.load(std::sync::atomic::Ordering::Acquire))
        }}
    }}
}}

#[cfg(not(target_arch = "wasm32"))]
fn select_tree_outputs(
    outcomes: Vec<StageOutcome>,
    outgoing_flags: &[Vec<pipe::PipeCloseFlag>],
) -> Result<Vec<(usize, Vec<u8>)>, RunnerError> {{
    let mut first_secondary: Option<RunnerError> = None;
    let mut sink_outputs = Vec::new();
    for (idx, outcome) in outcomes.into_iter().enumerate() {{
        match outcome.result {{
            Ok(()) => {{
                if let Some(bytes) = outcome.sink_bytes {{
                    sink_outputs.push((idx, bytes));
                }}
            }}
            Err(err) => {{
                let closed_downstream = outgoing_flags.get(idx).is_some_and(|flags| flags.iter().any(|f| f.closed_by_downstream()));
                let is_downstream_cancel = err.exit_code == EXIT_IO && closed_downstream;
                if !is_downstream_cancel && !outcome.saw_aborted_eof {{
                    return Err(err);
                }}
                if first_secondary.is_none() {{
                    first_secondary = Some(err);
                }}
            }}
        }}
    }}
    if let Some(err) = first_secondary {{
        return Err(err);
    }}
    Ok(sink_outputs)
}}

#[cfg(not(target_arch = "wasm32"))]
fn execute_waves_native<R: BufRead + Send, W: Write>(
    mut single_root_reader: Option<R>,
    mut ext_readers: Option<&mut BTreeMap<String, Box<dyn BufRead + Send>>>,
    mut writer: W,
    limits: &ExecLimits,
) -> Result<(), RunnerError> {{
    let n = STEP_IDS.len();
    let children = build_children();
    let single_sink = (SINK_STEPS.len() == 1).then(|| SINK_STEPS[0]);

    let mut stage_cut_in: Vec<Vec<(usize, &str)>> = vec![Vec::new(); n];
    let mut stream_in: Vec<Option<(usize, &str)>> = vec![None; n];
    let mut stream_children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut remaining_stage_cut_consumers: Vec<usize> = vec![0; n];
    for &(from_idx, to_idx, to_port, is_stream) in EDGES {{
        if is_stream {{
            stream_in[to_idx] = Some((from_idx, to_port));
            stream_children[from_idx].push(to_idx);
        }} else {{
            stage_cut_in[to_idx].push((from_idx, to_port));
            remaining_stage_cut_consumers[from_idx] += 1;
        }}
    }}
    for kids in &mut stream_children {{
        kids.sort_unstable();
    }}

    let mut external_bindings: Vec<Vec<(&str, &str)>> = vec![Vec::new(); n];
    let mut remaining_ext_consumers: HashMap<&str, usize> = HashMap::new();
    for &(ext_name, to_idx, to_port) in DECLARED_INPUTS {{
        external_bindings[to_idx].push((ext_name, to_port));
        *remaining_ext_consumers.entry(ext_name).or_insert(0) += 1;
    }}
    let mut ext_buffers: HashMap<String, Arc<[u8]>> = HashMap::new();
    let mut stage_cut_buffers: Vec<Option<Arc<[u8]>>> = vec![None; n];
    let mut sink_outputs: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut direct_sink_written = false;

    // Identify external input ports consumed by >=2 terminal singleton sinks.
    // Rather than buffering the entire input into `ext_buffers` and running
    // each sink sequentially, align those sinks to the latest wave among them
    // and stream the external port once through `pipe::bounded_fanout` to all
    // consumers concurrently.
    struct ExtFanoutGroup<'a> {{
        ext_name: String,
        aligned_wave: usize,
        consumers: Vec<(usize, &'a str)>,
    }}
    let mut ext_fanout_groups: Vec<ExtFanoutGroup<'_>> = Vec::new();
    let mut ext_fanout_member = vec![false; n];
    if ext_readers.is_some() {{
        let mut consumers_by_ext: BTreeMap<&str, Vec<(usize, &str)>> = BTreeMap::new();
        for (idx, bindings) in external_bindings.iter().enumerate() {{
            for &(ext_name, to_port) in bindings {{
                consumers_by_ext
                    .entry(ext_name)
                    .or_default()
                    .push((idx, to_port));
            }}
        }}
        for (ext_name, consumers) in consumers_by_ext {{
            if consumers.len() < 2 {{
                continue;
            }}
            let mut seen_steps = HashSet::with_capacity(consumers.len());
            let eligible = consumers.iter().all(|&(idx, _)| {{
                seen_steps.insert(idx)
                    && !ext_fanout_member[idx]
                    && !FUSED_STEP_MASK[idx]
                    && stream_in[idx].is_none()
                    && stream_children[idx].is_empty()
                    && children[idx].is_empty()
            }});
            if !eligible {{
                continue;
            }}
            let aligned_wave = consumers
                .iter()
                .map(|&(idx, _)| STEP_WAVES[idx])
                .max()
                .unwrap_or(0);
            for &(idx, _) in &consumers {{
                ext_fanout_member[idx] = true;
            }}
            ext_fanout_groups.push(ExtFanoutGroup {{
                ext_name: ext_name.to_string(),
                aligned_wave,
                consumers,
            }});
        }}
    }}

    for wave_idx in 0..NUM_WAVES {{
        let wave_steps: Vec<usize> = (0..n)
            .filter(|&idx| STEP_WAVES[idx] == wave_idx && !ext_fanout_member[idx] && !FUSED_STEP_MASK[idx])
            .collect();
        let mut visited = vec![false; n];
        for &root_idx in &wave_steps {{
            if visited[root_idx] {{ continue; }}
            let mut comp_steps = Vec::new();
            let mut stack = vec![root_idx];
            while let Some(curr) = stack.pop() {{
                if visited[curr] {{ continue; }}
                visited[curr] = true;
                comp_steps.push(curr);
                for &kid in &stream_children[curr] {{
                    stack.push(kid);
                }}
            }}
            comp_steps.sort_unstable();
            let k_comp = comp_steps.len();

            if k_comp == 1 {{
                let idx = comp_steps[0];
                let is_direct_sink = single_sink == Some(idx);
                let step_input = if !HAS_EXPLICIT_INPUTS && idx == 0 {{
                    StepInput::SingleRoot(single_root_reader.take().expect("root reader available once"))
                }} else {{
                    let mut static_readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
                    let mut single_ext_port_name = None;
                    if let Some(ref mut raw_ext) = ext_readers {{
                        for &(ext_name, to_port) in &external_bindings[idx] {{
                            let r = acquire_ext_reader(ext_name, raw_ext, &mut remaining_ext_consumers, &mut ext_buffers, limits)?;
                            if STEP_PORT_COUNTS[idx] == 1 {{
                                single_ext_port_name = Some(ext_name.to_string());
                                static_readers.insert(ext_name.to_string(), r);
                            }} else {{
                                static_readers.insert(to_port.to_string(), r);
                            }}
                        }}
                    }}
                    for &(from_idx, to_port) in &stage_cut_in[idx] {{
                        let buf = stage_cut_buffers[from_idx].as_ref().expect("StageCut buffer populated");
                        static_readers.insert(to_port.to_string(), Box::new(Cursor::new(Arc::clone(buf))));
                        remaining_stage_cut_consumers[from_idx] -= 1;
                        if remaining_stage_cut_consumers[from_idx] == 0 {{
                            stage_cut_buffers[from_idx] = None;
                        }}
                    }}
                    StepInput::StepPorts {{ static_readers, stream_port: None, stream_reader: None, single_ext_port_name }}
                }};
                if is_direct_sink {{
                    let (res, _) = run_component_step(idx, step_input, &mut writer, limits);
                    res?;
                    writer.flush().map_err(|e| RunnerError::io(format!("failed to flush output: {{e}}")))?;
                    direct_sink_written = true;
                    continue;
                }}
                let mut out_buf = Vec::new();
                let (res, _) = run_component_step(idx, step_input, &mut out_buf, limits);
                res?;
                if children[idx].is_empty() {{
                    sink_outputs.push((idx, out_buf));
                }} else {{
                    stage_cut_buffers[idx] = Some(Arc::from(out_buf));
                }}
                continue;
            }}

            let mut local_of: HashMap<usize, usize> = HashMap::with_capacity(k_comp);
            for (pos, &idx) in comp_steps.iter().enumerate() {{
                local_of.insert(idx, pos);
            }}
            let direct_sink_pos = single_sink.and_then(|s_idx| local_of.get(&s_idx).copied());
            let calling_pos = direct_sink_pos.unwrap_or(0);
            let mut local_readers: Vec<Option<StageReader>> = (0..k_comp).map(|_| None).collect();
            let mut local_writers: Vec<Option<StageWriter>> = (0..k_comp).map(|_| None).collect();
            let mut outgoing_flags: Vec<Vec<pipe::PipeCloseFlag>> = vec![Vec::new(); k_comp];

            for (pos, &idx) in comp_steps.iter().enumerate() {{
                let kids = &stream_children[idx];
                match kids.len() {{
                    0 => {{
                        if direct_sink_pos != Some(pos) {{
                            local_writers[pos] = Some(StageWriter::Sink(Vec::new()));
                        }}
                    }}
                    1 => {{
                        let (pw, pr, flag) = pipe::bounded_pipe(pipe::DEFAULT_PIPE_CHUNK_BYTES, pipe::DEFAULT_PIPE_CAPACITY_CHUNKS);
                        local_writers[pos] = Some(StageWriter::Pipe(pw));
                        local_readers[local_of[&kids[0]]] = Some(StageReader::Pipe(pr));
                        outgoing_flags[pos] = vec![flag];
                    }}
                    k => {{
                        let (fw, readers, flags) = pipe::bounded_fanout(k, pipe::DEFAULT_PIPE_CHUNK_BYTES, pipe::DEFAULT_PIPE_CAPACITY_CHUNKS);
                        local_writers[pos] = Some(StageWriter::Fanout(fw));
                        for (&kid_idx, fr) in kids.iter().zip(readers) {{
                            local_readers[local_of[&kid_idx]] = Some(StageReader::Fanout(fr));
                        }}
                        outgoing_flags[pos] = flags;
                    }}
                }}
            }}

            let mut prepared_inputs: Vec<Option<StepInput<R>>> = Vec::with_capacity(k_comp);
            for (pos, &idx) in comp_steps.iter().enumerate() {{
                if !HAS_EXPLICIT_INPUTS && idx == 0 {{
                    prepared_inputs.push(Some(StepInput::SingleRoot(single_root_reader.take().expect("root reader available once"))));
                    continue;
                }}
                let mut static_readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
                let mut single_ext_port_name = None;
                if let Some(ref mut raw_ext) = ext_readers {{
                    for &(ext_name, to_port) in &external_bindings[idx] {{
                        let r = acquire_ext_reader(ext_name, raw_ext, &mut remaining_ext_consumers, &mut ext_buffers, limits)?;
                        if STEP_PORT_COUNTS[idx] == 1 {{
                            single_ext_port_name = Some(ext_name.to_string());
                            static_readers.insert(ext_name.to_string(), r);
                        }} else {{
                            static_readers.insert(to_port.to_string(), r);
                        }}
                    }}
                }}
                for &(from_idx, to_port) in &stage_cut_in[idx] {{
                    let buf = stage_cut_buffers[from_idx].as_ref().expect("StageCut buffer populated");
                    static_readers.insert(to_port.to_string(), Box::new(Cursor::new(Arc::clone(buf))));
                    remaining_stage_cut_consumers[from_idx] -= 1;
                    if remaining_stage_cut_consumers[from_idx] == 0 {{
                        stage_cut_buffers[from_idx] = None;
                    }}
                }}
                let stream_port = stream_in[idx].map(|(_, p)| p.to_string());
                let stream_reader = local_readers[pos].take();
                prepared_inputs.push(Some(StepInput::StepPorts {{ static_readers, stream_port, stream_reader, single_ext_port_name }}));
            }}

            let outcomes: Vec<StageOutcome> = std::thread::scope(|scope| {{
                let mut handles = Vec::with_capacity(k_comp.saturating_sub(1));
                for pos in 0..k_comp {{
                    if pos == calling_pos {{ continue; }}
                    let idx = comp_steps[pos];
                    let step_input = prepared_inputs[pos].take().expect("prepared input");
                    let mut sw = local_writers[pos].take().expect("stage writer");
                    handles.push((pos, scope.spawn(move || {{
                        let (res, saw_aborted_eof) = run_component_step(idx, step_input, &mut sw, limits);
                        let flush_res = sw.finish(res.is_ok()).map_err(|e| e.with_step_if_none(STEP_IDS[idx]).with_tool_if_none(STEP_TOOL_IDS[idx]));
                        let sink_bytes = sw.into_sink_bytes();
                        StageOutcome {{ result: res.and(flush_res), saw_aborted_eof, sink_bytes }}
                    }})));
                }}
                let c_idx = comp_steps[calling_pos];
                let c_input = prepared_inputs[calling_pos].take().expect("calling input");
                let calling_outcome = if direct_sink_pos == Some(calling_pos) {{
                    let (res, saw_aborted_eof) = run_component_step(c_idx, c_input, &mut writer, limits);
                    let flush_res = if res.is_ok() {{
                        writer.flush().map_err(|e| RunnerError::io(format!("failed to flush output: {{e}}")).with_step(STEP_IDS[c_idx]).with_tool(STEP_TOOL_IDS[c_idx]))
                    }} else {{
                        Ok(())
                    }};
                    StageOutcome {{ result: res.and(flush_res), saw_aborted_eof, sink_bytes: None }}
                }} else {{
                    let mut sw = local_writers[calling_pos].take().expect("calling writer");
                    let (res, saw_aborted_eof) = run_component_step(c_idx, c_input, &mut sw, limits);
                    let flush_res = sw.finish(res.is_ok()).map_err(|e| e.with_step_if_none(STEP_IDS[c_idx]).with_tool_if_none(STEP_TOOL_IDS[c_idx]));
                    let sink_bytes = sw.into_sink_bytes();
                    StageOutcome {{ result: res.and(flush_res), saw_aborted_eof, sink_bytes }}
                }};
                let mut ordered: Vec<Option<StageOutcome>> = (0..k_comp).map(|_| None).collect();
                ordered[calling_pos] = Some(calling_outcome);
                for (pos, handle) in handles {{
                    let outcome = handle.join().unwrap_or_else(|_| StageOutcome {{
                        result: Err(RunnerError::io("internal recipe stage thread panicked unexpectedly")),
                        saw_aborted_eof: false,
                        sink_bytes: None,
                    }});
                    ordered[pos] = Some(outcome);
                }}
                ordered.into_iter().map(|o| o.expect("stage outcome present")).collect()
            }});

            let comp_sinks = select_tree_outputs(outcomes, &outgoing_flags)?;
            if direct_sink_pos.is_some() {{
                direct_sink_written = true;
                continue;
            }}
            for (pos, bytes) in comp_sinks {{
                let idx = comp_steps[pos];
                if children[idx].is_empty() {{
                    sink_outputs.push((idx, bytes));
                }} else {{
                    stage_cut_buffers[idx] = Some(Arc::from(bytes));
                }}
            }}
        }}

        // Execute any external-port fan-out groups aligned to this wave,
        // streaming the external input once through `pipe::bounded_fanout` to
        // all terminal sinks concurrently without materializing the input in RAM.
        for ExtFanoutGroup {{
            ext_name,
            aligned_wave,
            consumers,
        }} in &ext_fanout_groups
        {{
            if *aligned_wave != wave_idx {{
                continue;
            }}
            let mut raw_ext_reader = ext_readers
                .as_mut()
                .expect("external readers present for ext fan-out group")
                .remove(ext_name.as_str())
                .expect("validated external recipe input");
            if let Some(rem) = remaining_ext_consumers.get_mut(ext_name.as_str()) {{
                *rem = 0;
            }}

            let k = consumers.len();
            let (mut fw, fanout_readers, _flags) = pipe::bounded_fanout(
                k,
                pipe::DEFAULT_PIPE_CHUNK_BYTES,
                pipe::DEFAULT_PIPE_CAPACITY_CHUNKS,
            );
            let per_consumer_threads = (limits.threads / k).max(1);

            let mut prepared_inputs: Vec<StepInput<R>> = Vec::with_capacity(k);
            for (&(idx, fanout_port), fr) in consumers.iter().zip(fanout_readers) {{
                let mut static_readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
                if let Some(ref mut raw_ext) = ext_readers {{
                    for &(other_ext, to_port) in &external_bindings[idx] {{
                        if other_ext == ext_name.as_str() {{
                            continue;
                        }}
                        let r = acquire_ext_reader(
                            other_ext,
                            raw_ext,
                            &mut remaining_ext_consumers,
                            &mut ext_buffers,
                            limits,
                        )?;
                        static_readers.insert(to_port.to_string(), r);
                    }}
                }}
                for &(from_idx, to_port) in &stage_cut_in[idx] {{
                    let buf = stage_cut_buffers[from_idx]
                        .as_ref()
                        .expect("StageCut buffer populated in prior wave");
                    static_readers
                        .insert(to_port.to_string(), Box::new(Cursor::new(Arc::clone(buf))));
                    remaining_stage_cut_consumers[from_idx] -= 1;
                    if remaining_stage_cut_consumers[from_idx] == 0 {{
                        stage_cut_buffers[from_idx] = None;
                    }}
                }}
                prepared_inputs.push(StepInput::StepPorts {{
                    static_readers,
                    stream_port: Some(fanout_port.to_string()),
                    stream_reader: Some(StageReader::Fanout(fr)),
                    single_ext_port_name: (STEP_PORT_COUNTS[idx] == 1)
                        .then(|| ext_name.clone()),
                }});
            }}

            let (pump_err, outcomes) = std::thread::scope(|scope| {{
                let mut handles = Vec::with_capacity(k);
                let step_limits = ExecLimits {{
                    threads: per_consumer_threads,
                    ..*limits
                }};
                for (&(idx, _), step_input) in consumers.iter().zip(prepared_inputs) {{
                    handles.push((
                        idx,
                        scope.spawn(move || {{
                            let mut out_buf = Vec::new();
                            let (res, saw_aborted_eof) =
                                run_component_step(idx, step_input, &mut out_buf, &step_limits);
                            (res, saw_aborted_eof, out_buf)
                        }}),
                    ));
                }}

                // Pump external input once into `FanoutWriter` on the calling thread.
                let mut pump_err: Option<RunnerError> = None;
                let mut copy_buf = vec![0u8; pipe::DEFAULT_PIPE_CHUNK_BYTES.max(1)];
                loop {{
                    match Read::read(&mut raw_ext_reader, &mut copy_buf) {{
                        Ok(0) => {{
                            let _ = fw.flush();
                            break;
                        }}
                        Ok(n_read) => {{
                            if fw.write_all(&copy_buf[..n_read]).is_err() {{
                                break;
                            }}
                        }}
                        Err(e) => {{
                            fw.abort();
                            pump_err = Some(
                                RunnerError::io(format!(
                                    "failed to read recipe input `{{ext_name}}`: {{e}}"
                                ))
                                .with_port(ext_name),
                            );
                            break;
                        }}
                    }}
                }}
                drop(fw);

                let mut joined = Vec::with_capacity(k);
                for (idx, handle) in handles {{
                    let outcome = match handle.join() {{
                        Ok(o) => o,
                        Err(_) => (
                            Err(RunnerError::io(
                                "internal recipe stage thread panicked unexpectedly",
                            )),
                            false,
                            Vec::new(),
                        ),
                    }};
                    joined.push((idx, outcome));
                }}
                (pump_err, joined)
            }});

            // Deterministic error selection: prefer the first consumer error
            // that was not caused by upstream abort, then any pump read error,
            // then any remaining consumer error.
            let mut primary_err: Option<RunnerError> = None;
            let mut fallback_err: Option<RunnerError> = None;
            let mut ready_outputs: Vec<(usize, Vec<u8>)> = Vec::with_capacity(k);
            for (idx, (res, saw_aborted_eof, out_buf)) in outcomes {{
                match res {{
                    Ok(()) => ready_outputs.push((idx, out_buf)),
                    Err(e) => {{
                        let e = if STEP_PORT_COUNTS[idx] == 1 {{
                            e.with_port_if_none(ext_name)
                        }} else {{
                            e
                        }};
                        if !saw_aborted_eof && primary_err.is_none() {{
                            primary_err = Some(e);
                        }} else if fallback_err.is_none() {{
                            fallback_err = Some(e);
                        }}
                    }}
                }}
            }}
            if let Some(e) = primary_err {{
                return Err(e);
            }}
            if let Some(e) = pump_err {{
                return Err(e);
            }}
            if let Some(e) = fallback_err {{
                return Err(e);
            }}
            sink_outputs.extend(ready_outputs);
        }}

        if FUSED_KERNEL_COUNT > 0 {{
            run_fused_kernels_for_wave(
                wave_idx,
                &mut single_root_reader,
                &mut ext_readers,
                &mut remaining_ext_consumers,
                &mut ext_buffers,
                &stage_cut_in,
                &mut stage_cut_buffers,
                &mut remaining_stage_cut_consumers,
                &external_bindings,
                &mut sink_outputs,
                limits,
            )?;
        }}
    }}

    if direct_sink_written {{
        return Ok(());
    }}
    if let Some(s_idx) = single_sink {{
        if let Some((_, out_buf)) = sink_outputs.into_iter().find(|(i, _)| *i == s_idx) {{
            writer.write_all(&out_buf).and_then(|()| writer.flush()).map_err(|e| RunnerError::io(format!("failed to write output: {{e}}")))?;
            return Ok(());
        }}
        return Err(RunnerError::io("single fused sink produced no output"));
    }}
    write_fanout_bundle(sink_outputs, writer)
}}

pub fn execute_recipe_single<R: BufRead + Send, W: Write>(
    reader: R,
    writer: W,
    limits: &ExecLimits,
    inspect_intermediates: Option<&mut BTreeMap<String, Vec<u8>>>,
) -> Result<(), RunnerError> {{
    if limits.threads == 0 {{
        return Err(RunnerError::config("threads must be >= 1"));
    }}
    if HAS_EXPLICIT_INPUTS {{
        return Err(RunnerError::usage("recipe declares named `inputs`; use `--input-port <name>=<FILE>`"));
    }}
    if inspect_intermediates.is_some() {{
        return execute_topological(Some(reader), None, writer, limits, inspect_intermediates);
    }}
    #[cfg(not(target_arch = "wasm32"))]
    {{
        execute_waves_native(Some(reader), None, writer, limits)
    }}
    #[cfg(target_arch = "wasm32")]
    {{
        execute_topological(Some(reader), None, writer, limits, None)
    }}
}}

pub fn execute_recipe_multi<W: Write>(
    input_readers: &mut BTreeMap<String, Box<dyn BufRead + Send>>,
    writer: W,
    limits: &ExecLimits,
    inspect_intermediates: Option<&mut BTreeMap<String, Vec<u8>>>,
) -> Result<(), RunnerError> {{
    if limits.threads == 0 {{
        return Err(RunnerError::config("threads must be >= 1"));
    }}
    if !HAS_EXPLICIT_INPUTS {{
        return Err(RunnerError::usage("recipe does not declare named `inputs`; use `--input <FILE>`"));
    }}
    let mut required = BTreeSet::new();
    for &(name, _, _) in DECLARED_INPUTS {{
        required.insert(name);
    }}
    for provided in input_readers.keys() {{
        if !required.contains(provided.as_str()) {{
            return Err(RunnerError::usage(format!("unknown input port `{{provided}}` for recipe {{RECIPE_ID}}@{{RECIPE_VERSION}}")).with_port(provided));
        }}
    }}
    for name in &required {{
        if !input_readers.contains_key(*name) {{
            return Err(RunnerError::usage(format!("missing required `--input-port {{name}}=<FILE>` for recipe {{RECIPE_ID}}@{{RECIPE_VERSION}}")).with_port(*name));
        }}
    }}
    if inspect_intermediates.is_some() {{
        return execute_topological::<io::Empty, W>(None, Some(input_readers), writer, limits, inspect_intermediates);
    }}
    #[cfg(not(target_arch = "wasm32"))]
    {{
        execute_waves_native::<io::Empty, W>(None, Some(input_readers), writer, limits)
    }}
    #[cfg(target_arch = "wasm32")]
    {{
        execute_topological::<io::Empty, W>(None, Some(input_readers), writer, limits, None)
    }}
}}

pub fn build_recipe_receipt(
    inputs: &BTreeMap<String, (String, u64)>,
    output_sha256: String,
    output_bytes: u64,
) -> Result<String, RunnerError> {{
    let mut inputs_obj = BTreeMap::new();
    for (port, (digest, bytes)) in inputs {{
        let bytes_i64 = i64::try_from(*bytes)
            .map_err(|_| RunnerError::limit("overflow", format!("input byte count {{bytes}} exceeds i64::MAX")))?;
        let mut d = BTreeMap::new();
        d.insert("bytes".to_string(), JsonValue::Int(bytes_i64));
        d.insert("sha256".to_string(), JsonValue::String(digest.clone()));
        inputs_obj.insert(port.clone(), JsonValue::Object(d));
    }}
    let out_i64 = i64::try_from(output_bytes)
        .map_err(|_| RunnerError::limit("overflow", format!("output byte count {{output_bytes}} exceeds i64::MAX")))?;
    let mut out_obj = BTreeMap::new();
    out_obj.insert("bytes".to_string(), JsonValue::Int(out_i64));
    out_obj.insert("sha256".to_string(), JsonValue::String(output_sha256));

    let mut recipe_obj = BTreeMap::new();
    recipe_obj.insert("id".to_string(), JsonValue::String(RECIPE_ID.to_string()));
    recipe_obj.insert("sha256".to_string(), JsonValue::String(RECIPE_SHA256.to_string()));
    recipe_obj.insert("version".to_string(), JsonValue::String(RECIPE_VERSION.to_string()));

    let mut root = BTreeMap::new();
    root.insert("decompress".to_string(), JsonValue::Null);
    root.insert("inputs".to_string(), JsonValue::Object(inputs_obj));
    root.insert("kind".to_string(), JsonValue::String("recipe".to_string()));
    root.insert("moonwaterVersion".to_string(), JsonValue::String(MOONWATER_BUILDER_VERSION.to_string()));
    root.insert("output".to_string(), JsonValue::Object(out_obj));
    root.insert("recipe".to_string(), JsonValue::Object(recipe_obj));
    root.insert("schemaVersion".to_string(), JsonValue::String("1".to_string()));
    Ok(JsonValue::Object(root).to_canonical_string())
}}
"##,
        recipe_id = rust_str(&validated.id),
        recipe_version = rust_str(&validated.version),
        recipe_sha256 = rust_str(recipe_sha256),
        recipe_canonical_json = rust_str(canonical_recipe_json),
        builder_version = rust_str(builder_version),
        has_explicit_inputs = validated.has_explicit_inputs(),
        declared_inputs_lit = declared_inputs_lit,
        step_ids_lit = step_ids_lit,
        step_tool_ids_lit = step_tool_ids_lit,
        step_configs_lit = step_configs_lit,
        step_port_counts_lit = step_port_counts_lit,
        num_waves = wave_plan.num_waves,
        step_waves_lit = step_waves_lit,
        sink_steps_lit = sink_steps_lit,
        edges_lit = edges_lit,
        build_metadata_json = rust_str(build_metadata_json),
        single_arms = single_arms,
        multi_arms = multi_arms,
    );
    let empty_fusion = FusionPlan {
        schema_version: "1",
        kernels: Vec::new(),
        unfused_steps: Vec::new(),
    };
    out.push_str(&emit_fused_kernels_rust(
        fusion_plan.unwrap_or(&empty_fusion),
        validated,
    ));
    out.push_str(&generate_stream_runner_code(
        validated,
        stream_port_order,
        fusion_plan,
    ));
    Ok(out)
}

fn generate_runner_main_rs(validated: &ValidatedRecipe, recipe_sha256: &str) -> String {
    let header = provenance_header(
        "Standalone compiled recipe CLI binary",
        &validated.id,
        &validated.version,
        recipe_sha256,
    );
    format!(
        r##"{header}
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{{self, BufRead, BufReader, BufWriter, Write}};
use std::path::PathBuf;
use std::process::ExitCode;

use compiled_recipe_runner::sha256::{{
    BufferedHashingWriter, HashingBufReader, SharedHashingBufReader, DEFAULT_IO_BUFFER_BYTES,
}};
use compiled_recipe_runner::{{
    build_recipe_receipt, execute_recipe_multi, execute_recipe_single, ExecLimits, RunnerError,
    EXIT_OK, HAS_EXPLICIT_INPUTS, RECIPE_BUILD_METADATA_JSON, RECIPE_ID, RECIPE_VERSION,
}};

const USAGE: &str = "\
Usage: compiled-recipe [OPTIONS]

Execute the compiled, version-pinned Moonwater recipe offline.

Options:
  -i, --input <FILE>                 Single-input file path (default: stdin, or `-`)
  --input-port <NAME>=<FILE>         Named input port binding (repeatable; multi-input recipes)
  -o, --output <FILE>                Output file path (default: stdout, or `-`)
  --receipt <FILE>                   Write ADR-0008 SHA-256 provenance receipt JSON on success
  --inspect-intermediates <DIR>      Capture exact per-step intermediate bytes (<step_id>.out)
  --manifest                         Print embedded build metadata JSON and exit 0
  --threads <N|auto>                 Intra-tool worker threads >= 1 or `auto` (default: auto on native, 128 KiB small-file bypass; 1 on wasm32)
  --max-record-bytes <BYTES>         Execution limit per sequence record
  --max-line-bytes <BYTES>           Execution limit per BED/VCF/GFF line
  --max-records <COUNT>              Execution limit on record/interval count
  --max-distinct-kmers <COUNT>       Execution limit on distinct k-mers
  --max-leading-empty-lines <N>      Execution limit on leading blank lines
  --max-input-bytes <BYTES>          Execution limit on fanned-out input bytes
  --max-output-bytes <BYTES>         Execution limit on output / decompressed bytes
  --max-decompressed-bytes <BYTES>   Execution limit on decompressed BAM bytes
  -h, --help                         Show this help message
";

#[cfg(not(target_arch = "wasm32"))]
const SMALL_FILE_THREAD_BYPASS_BYTES: u64 = 128 * 1024;

#[derive(Clone, Copy)]
enum ThreadsSpec {{
    Auto,
    Fixed(usize),
}}

fn parse_threads_spec(raw: &str) -> Result<ThreadsSpec, RunnerError> {{
    if raw == "auto" {{
        return Ok(ThreadsSpec::Auto);
    }}
    let n = raw.parse::<usize>().map_err(|_| {{
        RunnerError::config(format!("invalid --threads `{{raw}}` (expected positive integer >= 1 or `auto`)"))
    }})?;
    if n == 0 {{
        return Err(RunnerError::config("--threads must be >= 1 or `auto`"));
    }}
    Ok(ThreadsSpec::Fixed(n))
}}

fn resolve_threads(spec: ThreadsSpec, input_paths: &[&str]) -> usize {{
    match spec {{
        ThreadsSpec::Fixed(n) => n,
        ThreadsSpec::Auto => {{
            #[cfg(target_arch = "wasm32")]
            {{
                let _ = input_paths;
                1
            }}
            #[cfg(not(target_arch = "wasm32"))]
            {{
                if !input_paths.is_empty()
                    && input_paths.iter().all(|p| {{
                        *p != "-"
                            && std::fs::metadata(p)
                                .map(|m| m.is_file() && m.len() < SMALL_FILE_THREAD_BYPASS_BYTES)
                                .unwrap_or(false)
                    }})
                {{
                    return 1;
                }}
                std::thread::available_parallelism()
                    .map(std::num::NonZeroUsize::get)
                    .unwrap_or(1)
            }}
        }}
    }}
}}

fn run() -> Result<ExitCode, RunnerError> {{
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut input_path: Option<String> = None;
    let mut input_ports: BTreeMap<String, String> = BTreeMap::new();
    let mut output_path: Option<String> = None;
    let mut receipt_path: Option<String> = None;
    let mut inspect_dir: Option<PathBuf> = None;
    let mut show_manifest = false;
    let mut limits = ExecLimits::default();
    let mut threads_spec = ThreadsSpec::Auto;

    let mut i = 0;
    while i < args.len() {{
        match args[i].as_str() {{
            "-h" | "--help" => {{
                print!("{{USAGE}}");
                return Ok(ExitCode::from(EXIT_OK));
            }}
            "--manifest" => show_manifest = true,
            "-i" | "--input" => {{
                i += 1;
                let p = args.get(i).ok_or_else(|| RunnerError::usage("--input requires a file path"))?;
                if p.is_empty() {{ return Err(RunnerError::usage("--input path must be non-empty")); }}
                input_path = Some(p.clone());
            }}
            "--input-port" => {{
                i += 1;
                let spec = args.get(i).ok_or_else(|| RunnerError::usage("--input-port requires `<NAME>=<FILE>`"))?;
                let (name, path) = spec.split_once('=').ok_or_else(|| RunnerError::usage(format!("invalid --input-port `{{spec}}` (expected `<NAME>=<FILE>`)")))?;
                if name.is_empty() || path.is_empty() {{
                    return Err(RunnerError::usage(format!("invalid --input-port `{{spec}}` (name and path must be non-empty)")));
                }}
                if input_ports.insert(name.to_string(), path.to_string()).is_some() {{
                    return Err(RunnerError::usage(format!("duplicate --input-port `{{name}}`")).with_port(name));
                }}
            }}
            "-o" | "--output" => {{
                i += 1;
                let p = args.get(i).ok_or_else(|| RunnerError::usage("--output requires a file path"))?;
                if p.is_empty() {{ return Err(RunnerError::usage("--output path must be non-empty")); }}
                output_path = Some(p.clone());
            }}
            "--receipt" => {{
                i += 1;
                let p = args.get(i).ok_or_else(|| RunnerError::usage("--receipt requires a file path"))?;
                if p.is_empty() {{ return Err(RunnerError::usage("--receipt path must be non-empty")); }}
                receipt_path = Some(p.clone());
            }}
            "--inspect-intermediates" => {{
                i += 1;
                let p = args.get(i).ok_or_else(|| RunnerError::usage("--inspect-intermediates requires a directory path"))?;
                if p.is_empty() {{ return Err(RunnerError::usage("--inspect-intermediates path must be non-empty")); }}
                inspect_dir = Some(PathBuf::from(p));
            }}
            "--threads" => {{
                i += 1;
                let raw = args.get(i).ok_or_else(|| RunnerError::config("--threads requires a positive integer >= 1 or `auto`"))?;
                threads_spec = parse_threads_spec(raw)?;
            }}
            "--max-record-bytes" => {{
                i += 1;
                let raw = args.get(i).ok_or_else(|| RunnerError::config("--max-record-bytes requires an integer"))?;
                limits.max_record_bytes = raw.parse::<usize>().map_err(|_| RunnerError::config(format!("invalid --max-record-bytes `{{raw}}`")))?;
            }}
            "--max-line-bytes" => {{
                i += 1;
                let raw = args.get(i).ok_or_else(|| RunnerError::config("--max-line-bytes requires an integer"))?;
                limits.max_line_bytes = raw.parse::<usize>().map_err(|_| RunnerError::config(format!("invalid --max-line-bytes `{{raw}}`")))?;
            }}
            "--max-records" => {{
                i += 1;
                let raw = args.get(i).ok_or_else(|| RunnerError::config("--max-records requires an integer"))?;
                limits.max_records = raw.parse::<usize>().map_err(|_| RunnerError::config(format!("invalid --max-records `{{raw}}`")))?;
            }}
            "--max-distinct-kmers" => {{
                i += 1;
                let raw = args.get(i).ok_or_else(|| RunnerError::config("--max-distinct-kmers requires an integer"))?;
                limits.max_distinct_kmers = raw.parse::<usize>().map_err(|_| RunnerError::config(format!("invalid --max-distinct-kmers `{{raw}}`")))?;
            }}
            "--max-leading-empty-lines" => {{
                i += 1;
                let raw = args.get(i).ok_or_else(|| RunnerError::config("--max-leading-empty-lines requires an integer"))?;
                limits.max_leading_empty_lines = raw.parse::<u64>().map_err(|_| RunnerError::config(format!("invalid --max-leading-empty-lines `{{raw}}`")))?;
            }}
            "--max-input-bytes" => {{
                i += 1;
                let raw = args.get(i).ok_or_else(|| RunnerError::config("--max-input-bytes requires an integer"))?;
                limits.max_input_bytes = raw.parse::<usize>().map_err(|_| RunnerError::config(format!("invalid --max-input-bytes `{{raw}}`")))?;
            }}
            "--max-output-bytes" => {{
                i += 1;
                let raw = args.get(i).ok_or_else(|| RunnerError::config("--max-output-bytes requires an integer"))?;
                limits.max_output_bytes = raw.parse::<usize>().map_err(|_| RunnerError::config(format!("invalid --max-output-bytes `{{raw}}`")))?;
            }}
            "--max-decompressed-bytes" => {{
                i += 1;
                let raw = args.get(i).ok_or_else(|| RunnerError::config("--max-decompressed-bytes requires an integer"))?;
                limits.max_decompressed_bytes = raw.parse::<u64>().map_err(|_| RunnerError::config(format!("invalid --max-decompressed-bytes `{{raw}}`")))?;
            }}
            other => return Err(RunnerError::usage(format!("unknown argument `{{other}}` for compiled-recipe"))),
        }}
        i += 1;
    }}

    if show_manifest {{
        if input_path.is_some() || !input_ports.is_empty() || output_path.is_some() || receipt_path.is_some() || inspect_dir.is_some() {{
            return Err(RunnerError::usage("`--manifest` cannot be combined with execution options"));
        }}
        println!("{{RECIPE_BUILD_METADATA_JSON}}");
        return Ok(ExitCode::from(EXIT_OK));
    }}

    let mut intermediates = inspect_dir.as_ref().map(|_| BTreeMap::<String, Vec<u8>>::new());
    let raw_writer: Box<dyn Write + Send> = match output_path.as_deref() {{
        None | Some("-") => Box::new(io::stdout()),
        Some(path) => Box::new(File::create(path).map_err(|e| RunnerError::io(format!("failed to create output `{{path}}`: {{e}}")))?),
    }};

    let receipt_json = if HAS_EXPLICIT_INPUTS {{
        if input_path.is_some() {{
            return Err(RunnerError::usage(format!("recipe {{RECIPE_ID}}@{{RECIPE_VERSION}} declares named `inputs`; use `--input-port <NAME>=<FILE>`")));
        }}
        if input_ports.values().filter(|p| p.as_str() == "-").count() > 1 {{
            return Err(RunnerError::usage("at most one `--input-port` may read from stdin (`-`)"));
        }}
        let port_paths: Vec<&str> = input_ports.values().map(String::as_str).collect();
        limits.threads = resolve_threads(threads_spec, &port_paths);
        let mut readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
        let mut handles = BTreeMap::new();
        for (port_name, port_path) in &input_ports {{
            let base: Box<dyn BufRead + Send> = if port_path == "-" {{
                Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, io::stdin()))
            }} else {{
                let file = File::open(port_path).map_err(|e| RunnerError::io(format!("failed to open input port `{{port_name}}` (`{{port_path}}`): {{e}}")).with_port(port_name))?;
                Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
            }};
            if receipt_path.is_some() {{
                let (hr, handle) = SharedHashingBufReader::new(base);
                readers.insert(port_name.clone(), Box::new(hr));
                handles.insert(port_name.clone(), handle);
            }} else {{
                readers.insert(port_name.clone(), base);
            }}
        }}
        if receipt_path.is_some() {{
            let mut hw = BufferedHashingWriter::new(raw_writer);
            execute_recipe_multi(&mut readers, &mut hw, &limits, intermediates.as_mut())?;
            hw.flush().map_err(|e| RunnerError::io(format!("failed to flush output: {{e}}")))?;
            drop(readers);
            let mut input_digests = BTreeMap::new();
            for (port_name, handle) in handles {{
                input_digests.insert(port_name, handle.snapshot());
            }}
            let (out_sha, out_bytes) = hw.finish().map_err(|e| RunnerError::io(format!("failed to flush output: {{e}}")))?;
            Some(build_recipe_receipt(&input_digests, out_sha, out_bytes)?)
        }} else {{
            let mut bw = BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, raw_writer);
            execute_recipe_multi(&mut readers, &mut bw, &limits, intermediates.as_mut())?;
            bw.flush().map_err(|e| RunnerError::io(format!("failed to flush output: {{e}}")))?;
            None
        }}
    }} else {{
        if !input_ports.is_empty() {{
            return Err(RunnerError::usage(format!("recipe {{RECIPE_ID}}@{{RECIPE_VERSION}} does not declare named `inputs`; use `--input <FILE>`")));
        }}
        let single_paths: Vec<&str> = input_path.as_deref().into_iter().collect();
        limits.threads = resolve_threads(threads_spec, &single_paths);
        let base: Box<dyn BufRead + Send> = match input_path.as_deref() {{
            None | Some("-") => Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, io::stdin())),
            Some(path) => {{
                let file = File::open(path).map_err(|e| RunnerError::io(format!("failed to open input `{{path}}`: {{e}}")))?;
                Box::new(BufReader::with_capacity(DEFAULT_IO_BUFFER_BYTES, file))
            }}
        }};
        if receipt_path.is_some() {{
            let mut hr = HashingBufReader::new(base);
            let mut hw = BufferedHashingWriter::new(raw_writer);
            execute_recipe_single(&mut hr, &mut hw, &limits, intermediates.as_mut())?;
            hr.drain_to_eof().map_err(|e| RunnerError::io(format!("failed to drain input for receipt hashing: {{e}}")))?;
            hw.flush().map_err(|e| RunnerError::io(format!("failed to flush output: {{e}}")))?;
            let (in_sha, in_bytes) = hr.finish();
            let (out_sha, out_bytes) = hw.finish().map_err(|e| RunnerError::io(format!("failed to flush output: {{e}}")))?;
            let mut input_digests = BTreeMap::new();
            input_digests.insert("input".to_string(), (in_sha, in_bytes));
            Some(build_recipe_receipt(&input_digests, out_sha, out_bytes)?)
        }} else {{
            let mut bw = BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, raw_writer);
            execute_recipe_single(base, &mut bw, &limits, intermediates.as_mut())?;
            bw.flush().map_err(|e| RunnerError::io(format!("failed to flush output: {{e}}")))?;
            None
        }}
    }};

    if let (Some(dir), Some(map)) = (inspect_dir.as_deref(), intermediates.as_ref()) {{
        std::fs::create_dir_all(dir).map_err(|e| RunnerError::io(format!("failed to create inspect dir `{{}}`: {{e}}", dir.display())))?;
        for (step_id, bytes) in map {{
            let path = dir.join(format!("{{step_id}}.out"));
            std::fs::write(&path, bytes).map_err(|e| RunnerError::io(format!("failed to write intermediate `{{}}`: {{e}}", path.display())))?;
        }}
    }}

    if let (Some(rpath), Some(rjson)) = (receipt_path.as_deref(), receipt_json.as_deref()) {{
        let mut line = rjson.to_string();
        line.push('\n');
        std::fs::write(rpath, line).map_err(|e| RunnerError::io(format!("failed to write receipt `{{rpath}}`: {{e}}")))?;
    }}

    Ok(ExitCode::from(EXIT_OK))
}}

fn main() -> ExitCode {{
    match run() {{
        Ok(code) => code,
        Err(err) => {{
            eprintln!("{{}}", err.to_json());
            ExitCode::from(err.exit_code)
        }}
    }}
}}
"##
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn query_tool_version(bin: &str) -> String {
    std::process::Command::new(bin)
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{bin} (unknown)"))
}

#[cfg(not(target_arch = "wasm32"))]
fn build_workspace_native(
    opts: &CompileOptions,
    artifact_dest: &Path,
) -> Result<(CompilerInfo, ArtifactInfo), CliError> {
    let manifest_path = opts.out_dir.join("Cargo.toml");
    let mut cmd = std::process::Command::new("cargo");
    cmd.arg("build").arg("--manifest-path").arg(&manifest_path);
    if opts.profile == CompileProfile::Release {
        cmd.arg("--release");
    }
    if opts.offline {
        cmd.arg("--offline");
    }
    match opts.target {
        CompileTarget::Native => {
            cmd.arg("-p")
                .arg("compiled-recipe-runner")
                .arg("--bin")
                .arg("compiled-recipe");
        }
        CompileTarget::Wasm32Wasip1 => {
            cmd.arg("--target")
                .arg("wasm32-wasip1")
                .arg("-p")
                .arg("compiled-recipe-runner")
                .arg("--bin")
                .arg("compiled-recipe");
        }
        CompileTarget::Wasm32UnknownUnknown => {
            cmd.arg("--target")
                .arg("wasm32-unknown-unknown")
                .arg("-p")
                .arg("compiled-recipe-wasm");
        }
    }
    if let Some(ref td) = opts.target_dir {
        cmd.arg("--target-dir").arg(td);
    }

    let output = cmd
        .output()
        .map_err(|e| CliError::io(format!("failed to invoke local `cargo build`: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: String = stderr
            .lines()
            .rev()
            .take(40)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        return Err(CliError::io(format!(
            "local `cargo build` failed (exit {:?}):\n{tail}",
            output.status.code()
        )));
    }

    let target_root = opts
        .target_dir
        .clone()
        .unwrap_or_else(|| opts.out_dir.join("target"));
    let profile_dir = match opts.profile {
        CompileProfile::Release => "release",
        CompileProfile::Dev => "debug",
    };
    let built_path = match opts.target {
        CompileTarget::Native => target_root.join(profile_dir).join(if cfg!(windows) {
            "compiled-recipe.exe"
        } else {
            "compiled-recipe"
        }),
        CompileTarget::Wasm32Wasip1 => target_root
            .join("wasm32-wasip1")
            .join(profile_dir)
            .join("compiled-recipe.wasm"),
        CompileTarget::Wasm32UnknownUnknown => target_root
            .join("wasm32-unknown-unknown")
            .join(profile_dir)
            .join("compiled_recipe_wasm.wasm"),
    };

    if let Some(parent) = artifact_dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            CliError::io(format!(
                "failed to create artifact directory `{}`: {e}",
                parent.display()
            ))
        })?;
    }
    let bytes = std::fs::read(&built_path).map_err(|e| {
        CliError::io(format!(
            "failed to read built artifact `{}`: {e}",
            built_path.display()
        ))
    })?;
    std::fs::copy(&built_path, artifact_dest).map_err(|e| {
        CliError::io(format!(
            "failed to copy artifact `{}` to `{}`: {e}",
            built_path.display(),
            artifact_dest.display()
        ))
    })?;

    let sha256 = sha256_hex(&bytes);
    let compiler = CompilerInfo {
        rustc: query_tool_version("rustc"),
        cargo: query_tool_version("cargo"),
    };
    let artifact = ArtifactInfo {
        rel_path: artifact_rel_path(opts.target).to_string(),
        bytes: bytes.len() as u64,
        sha256,
    };
    Ok((compiler, artifact))
}

#[cfg(not(target_arch = "wasm32"))]
struct TempDirGuard(PathBuf);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn verify_equivalence_native(
    validated: &ValidatedRecipe,
    recipe_sha256: &str,
    artifact_path: &Path,
    opts: &CompileOptions,
    cache_key_sha256: &str,
) -> Result<EquivalenceInfo, CliError> {
    use std::fs::File;
    use std::io::{BufRead, BufReader};

    let limits = crate::registry::ExecLimits::default();
    let mut expected_out = Vec::new();
    let temp_dir = std::env::temp_dir().join(format!(
        "moonwater-verify-{}-{}",
        std::process::id(),
        &cache_key_sha256[..12]
    ));
    std::fs::create_dir_all(&temp_dir).map_err(|e| {
        CliError::io(format!(
            "failed to create verification temp directory `{}`: {e}",
            temp_dir.display()
        ))
    })?;
    let _guard = TempDirGuard(temp_dir.clone());
    let compiled_out_path = temp_dir.join("compiled.out");
    let receipt_path = temp_dir.join("compiled.receipt.json");

    let mut expected_inputs: BTreeMap<String, (String, u64)> = BTreeMap::new();
    let mut cmd = std::process::Command::new(artifact_path);
    if let Some(ref input_path) = opts.verify_input {
        let hash_file = File::open(input_path).map_err(|e| {
            CliError::io(format!(
                "failed to open --verify-input `{}`: {e}",
                input_path.display()
            ))
        })?;
        let digest = crate::sha256::hash_reader(BufReader::new(hash_file)).map_err(|e| {
            CliError::io(format!(
                "failed to hash --verify-input `{}`: {e}",
                input_path.display()
            ))
        })?;
        expected_inputs.insert("input".to_string(), digest);

        let file = File::open(input_path).map_err(|e| {
            CliError::io(format!(
                "failed to open --verify-input `{}`: {e}",
                input_path.display()
            ))
        })?;
        crate::registry::run_recipe(validated, BufReader::new(file), &mut expected_out, &limits)?;
        cmd.arg("--input").arg(input_path);
    } else {
        let mut readers: BTreeMap<String, Box<dyn BufRead + Send>> = BTreeMap::new();
        for (port, path) in &opts.verify_input_ports {
            let hash_file = File::open(path).map_err(|e| {
                CliError::io(format!(
                    "failed to open --verify-input-port `{port}` (`{}`): {e}",
                    path.display()
                ))
                .with_port(port)
            })?;
            let digest = crate::sha256::hash_reader(BufReader::new(hash_file)).map_err(|e| {
                CliError::io(format!(
                    "failed to hash --verify-input-port `{port}` (`{}`): {e}",
                    path.display()
                ))
                .with_port(port)
            })?;
            expected_inputs.insert(port.clone(), digest);

            let file = File::open(path).map_err(|e| {
                CliError::io(format!(
                    "failed to open --verify-input-port `{port}` (`{}`): {e}",
                    path.display()
                ))
                .with_port(port)
            })?;
            readers.insert(port.clone(), Box::new(BufReader::new(file)));
            cmd.arg("--input-port")
                .arg(format!("{port}={}", path.display()));
        }
        crate::registry::run_recipe_multi(validated, &mut readers, &mut expected_out, &limits)?;
    }

    cmd.arg("--output")
        .arg(&compiled_out_path)
        .arg("--receipt")
        .arg(&receipt_path);
    let output = cmd.output().map_err(|e| {
        CliError::io(format!(
            "failed to execute compiled artifact `{}` for equivalence verification: {e}",
            artifact_path.display()
        ))
    })?;
    if !output.status.success() {
        return Err(CliError::io(format!(
            "compiled artifact failed during equivalence verification (exit {:?}): {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    let compiled_out = std::fs::read(&compiled_out_path).map_err(|e| {
        CliError::io(format!(
            "failed to read compiled verification output `{}`: {e}",
            compiled_out_path.display()
        ))
    })?;
    if expected_out != compiled_out {
        return Err(CliError::io(format!(
            "equivalence verification failed: expected sha256={} ({} bytes), compiled artifact produced sha256={} ({} bytes)",
            sha256_hex(&expected_out),
            expected_out.len(),
            sha256_hex(&compiled_out),
            compiled_out.len()
        )));
    }

    let receipt_text = std::fs::read_to_string(&receipt_path).map_err(|e| {
        CliError::io(format!(
            "failed to read compiled verification receipt `{}`: {e}",
            receipt_path.display()
        ))
    })?;
    let parsed = crate::receipt::parse_receipt(&receipt_text)?;
    let out_sha256 = sha256_hex(&compiled_out);
    match parsed.kind {
        crate::receipt::ReceiptKind::Recipe {
            recipe_id,
            recipe_version,
            recipe_sha256: rec_sha,
        } if recipe_id == validated.id
            && recipe_version == validated.version
            && rec_sha == recipe_sha256
            && parsed.output.sha256 == out_sha256
            && parsed.output.bytes == compiled_out.len() as u64
            && parsed.inputs.len() == expected_inputs.len()
            && expected_inputs.iter().all(|(port, (sha, bytes))| {
                parsed
                    .inputs
                    .get(port)
                    .is_some_and(|d| d.sha256 == *sha && d.bytes == *bytes)
            }) => {}
        _ => {
            return Err(CliError::io(
                "compiled artifact receipt failed identity, input, or output digest parity check",
            ));
        }
    }

    Ok(EquivalenceInfo {
        output_bytes: compiled_out.len() as u64,
        output_sha256: out_sha256,
    })
}

fn check_no_collisions(paths: &[PathBuf], force: bool) -> Result<(), CliError> {
    if force {
        return Ok(());
    }
    for path in paths {
        if path.exists() {
            return Err(CliError::input(
                "file_exists",
                format!(
                    "destination `{}` already exists; pass --force to overwrite",
                    path.display()
                ),
                None,
                None,
            ));
        }
    }
    Ok(())
}

fn write_planned_files(files: &[(PathBuf, String)]) -> Result<Vec<PathBuf>, CliError> {
    let mut written = Vec::with_capacity(files.len());
    for (path, contents) in files {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                CliError::io(format!("failed to create `{}`: {e}", parent.display()))
            })?;
        }
        std::fs::write(path, contents)
            .map_err(|e| CliError::io(format!("failed to write `{}`: {e}", path.display())))?;
        written.push(path.clone());
    }
    Ok(written)
}

/// Validate a recipe JSON document, emit a standalone workspace, and optionally compile it locally.
pub fn compile_recipe_str(
    recipe_text: &str,
    opts: &CompileOptions,
) -> Result<CompileRecipeReport, CliError> {
    if opts.out_dir.as_os_str().is_empty() {
        return Err(CliError::usage("--out directory path must be non-empty"));
    }

    let validated = check_recipe(recipe_text)?;
    if validated.has_explicit_outputs() || validated.has_variadic_inputs() {
        return Err(CliError::unsupported_topology(format!(
            "standalone `compile-recipe` does not yet support ADR-0026 variadic inputs or named binary `outputs` on {}@{}; execute directly with `moonwater run-recipe` or `@moonwater/wasm`",
            validated.id, validated.version
        )));
    }
    for step in &validated.ordered_steps {
        if !is_safe_step_id(&step.id) {
            return Err(CliError::incompatible_recipe(format!(
                "step id `{}` is not safe for compiled artifact filenames",
                step.id
            ))
            .with_step(&step.id));
        }
    }

    let recipe_sha256 = canonical_recipe_sha256(recipe_text)?;
    let canonical_recipe_json = crate::json::parse_json(recipe_text)
        .map_err(|e| CliError::incompatible_recipe(format!("invalid recipe JSON: {e}")))?
        .to_canonical_string();
    let wave_plan = plan_recipe_waves(&validated);
    let fusion_plan = opts
        .fuse
        .then(|| plan_recipe_fusion(&validated, &wave_plan));

    validate_verify_options(&validated, opts)?;

    #[cfg(target_arch = "wasm32")]
    if !opts.emit_only {
        return Err(CliError::usage(
            "local cargo invocation is not supported inside wasm32-wasip1; pass --emit-only",
        ));
    }

    let mut vendor_by_tool: BTreeMap<(&str, &str), &'static VendorTool> = BTreeMap::new();
    for step in &validated.ordered_steps {
        let _ = codegen_tool_call(step.tool.id, step.tool.version)?;
        let spec = format!("{}@{}", step.tool.id, step.tool.version);
        let vtool = vendor::find_vendor_tool(&spec)?;
        vendor_by_tool.insert((step.tool.id, step.tool.version), vtool);
    }
    let unique_tools: Vec<&'static VendorTool> = vendor_by_tool.values().copied().collect();
    let external_dependencies = if unique_tools.iter().all(|t| t.external_dependencies == 0) {
        0
    } else {
        1
    };

    let builder_version = env!("CARGO_PKG_VERSION");
    let abi = abi_for(opts.target, validated.has_explicit_inputs()).to_string();
    let stream_port_order = compute_stream_port_order(&validated, &wave_plan)?;
    let cache_key_sha256 = compute_cache_key_sha256(
        &validated,
        &vendor_by_tool,
        &recipe_sha256,
        builder_version,
        opts.target,
        &abi,
        opts.profile,
        opts.fuse,
    );

    let build_metadata_json = build_manifest_json(
        &validated,
        &recipe_sha256,
        builder_version,
        opts,
        &abi,
        &stream_port_order,
        external_dependencies,
        &cache_key_sha256,
        &unique_tools,
        &wave_plan,
        fusion_plan.as_ref(),
        false,
        None,
        None,
        None,
    );

    let mut crate_files: Vec<VendorFile> =
        vendor::emit_path_crates_for_tools(&unique_tools, "crates");
    let include_wasm = opts.target == CompileTarget::Wasm32UnknownUnknown;
    if include_wasm {
        crate_files.push(VendorFile {
            rel_path: "crates/moonwater-wasm-abi/Cargo.toml".to_string(),
            contents: vendor::standalone_cargo_toml(EMBEDDED_WASM_ABI_TOML),
        });
        crate_files.push(VendorFile {
            rel_path: "crates/moonwater-wasm-abi/src/lib.rs".to_string(),
            contents: EMBEDDED_WASM_ABI_LIB_RS.to_string(),
        });
    }

    let mut crate_dirs_set = BTreeSet::new();
    for f in &crate_files {
        if let Some(dir) = f.rel_path.strip_suffix("/Cargo.toml") {
            crate_dirs_set.insert(dir.to_string());
        }
    }
    let crate_dirs: Vec<String> = crate_dirs_set.into_iter().collect();

    let runner_lib_rs = generate_runner_lib_rs(
        &validated,
        &recipe_sha256,
        &canonical_recipe_json,
        builder_version,
        &wave_plan,
        fusion_plan.as_ref(),
        &build_metadata_json,
        &stream_port_order,
    )?;
    let runner_main_rs = generate_runner_main_rs(&validated, &recipe_sha256);

    let mut planned: Vec<(PathBuf, String)> = Vec::new();
    planned.push((
        opts.out_dir.join("Cargo.toml"),
        generate_workspace_cargo_toml(&crate_dirs, include_wasm, opts.target),
    ));
    planned.push((opts.out_dir.join("recipe.json"), recipe_text.to_string()));
    planned.push((
        opts.out_dir.join("README.md"),
        generate_readme(
            &validated,
            &recipe_sha256,
            opts,
            &abi,
            external_dependencies,
        ),
    ));
    for f in crate_files {
        planned.push((opts.out_dir.join(&f.rel_path), f.contents));
    }
    planned.push((
        opts.out_dir.join("runner/Cargo.toml"),
        generate_runner_cargo_toml(&validated.version, &unique_tools, fusion_plan.as_ref()),
    ));
    planned.push((
        opts.out_dir.join("runner/src/json.rs"),
        EMBEDDED_JSON_RS.to_string(),
    ));
    planned.push((
        opts.out_dir.join("runner/src/pipe.rs"),
        EMBEDDED_PIPE_RS.to_string(),
    ));
    planned.push((
        opts.out_dir.join("runner/src/sha256.rs"),
        EMBEDDED_SHA256_RS.to_string(),
    ));
    planned.push((opts.out_dir.join("runner/src/lib.rs"), runner_lib_rs));
    planned.push((opts.out_dir.join("runner/src/main.rs"), runner_main_rs));
    if include_wasm {
        planned.push((
            opts.out_dir.join("wasm/Cargo.toml"),
            generate_wasm_cargo_toml(&validated.version),
        ));
        planned.push((
            opts.out_dir.join("wasm/src/lib.rs"),
            generate_wasm_lib_rs(&validated, &recipe_sha256),
        ));
    }

    let manifest_path = opts.out_dir.join("COMPILED_RECIPE_MANIFEST.json");
    let artifact_dest = opts.out_dir.join(artifact_rel_path(opts.target));

    let mut collision_paths: Vec<PathBuf> = planned.iter().map(|(p, _)| p.clone()).collect();
    collision_paths.push(manifest_path.clone());
    if !opts.emit_only {
        collision_paths.push(artifact_dest.clone());
    }
    check_no_collisions(&collision_paths, opts.force)?;

    let mut files_written = write_planned_files(&planned)?;

    #[cfg(not(target_arch = "wasm32"))]
    let (compiler_info, artifact_info, equivalence_info): (
        Option<CompilerInfo>,
        Option<ArtifactInfo>,
        Option<EquivalenceInfo>,
    ) = if !opts.emit_only {
        let (comp, art) = build_workspace_native(opts, &artifact_dest)?;
        files_written.push(artifact_dest.clone());
        let eq = if opts.verify_input.is_some() || !opts.verify_input_ports.is_empty() {
            Some(verify_equivalence_native(
                &validated,
                &recipe_sha256,
                &artifact_dest,
                opts,
                &cache_key_sha256,
            )?)
        } else {
            None
        };
        (Some(comp), Some(art), eq)
    } else {
        (None, None, None)
    };
    #[cfg(target_arch = "wasm32")]
    let (compiler_info, artifact_info, equivalence_info): (
        Option<CompilerInfo>,
        Option<ArtifactInfo>,
        Option<EquivalenceInfo>,
    ) = (None, None, None);

    let manifest_json = build_manifest_json(
        &validated,
        &recipe_sha256,
        builder_version,
        opts,
        &abi,
        &stream_port_order,
        external_dependencies,
        &cache_key_sha256,
        &unique_tools,
        &wave_plan,
        fusion_plan.as_ref(),
        true,
        compiler_info.as_ref(),
        artifact_info.as_ref(),
        equivalence_info.as_ref(),
    );
    let mut manifest_with_nl = manifest_json.clone();
    manifest_with_nl.push('\n');
    std::fs::write(&manifest_path, manifest_with_nl).map_err(|e| {
        CliError::io(format!(
            "failed to write manifest `{}`: {e}",
            manifest_path.display()
        ))
    })?;
    files_written.push(manifest_path.clone());

    Ok(CompileRecipeReport {
        recipe_id: validated.id,
        recipe_version: validated.version,
        recipe_sha256,
        cache_key_sha256,
        target: opts.target,
        abi,
        profile: opts.profile,
        emit_only: opts.emit_only,
        artifact_path: artifact_info.as_ref().map(|_| artifact_dest),
        artifact_sha256: artifact_info.map(|a| a.sha256),
        manifest_path,
        manifest_json,
        files_written,
        scientific_validation: "not-provided",
    })
}

/// Entrypoint for `moonwater compile-recipe ...`.
pub fn cmd_compile_recipe(args: &[String]) -> Result<ExitCode, CliError> {
    let mut recipe_path: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut target = CompileTarget::Native;
    let mut profile = CompileProfile::Release;
    let mut emit_only = false;
    let mut offline = true;
    let mut force = false;
    let mut fuse = true;
    let mut as_json = false;
    let mut target_dir: Option<PathBuf> = None;
    let mut verify_input: Option<PathBuf> = None;
    let mut verify_input_ports: BTreeMap<String, PathBuf> = BTreeMap::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{COMPILE_RECIPE_USAGE}");
                return Ok(ExitCode::from(EXIT_OK));
            }
            "--out" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--out requires a directory path"))?;
                if val.is_empty() {
                    return Err(CliError::usage("--out directory path must be non-empty"));
                }
                out_dir = Some(PathBuf::from(val));
            }
            "--target" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--target requires a target name"))?;
                target = CompileTarget::parse(val)?;
            }
            "--profile" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--profile requires `release` or `dev`"))?;
                profile = CompileProfile::parse(val)?;
            }
            "--emit-only" => emit_only = true,
            "--target-dir" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--target-dir requires a directory path"))?;
                if val.is_empty() {
                    return Err(CliError::usage(
                        "--target-dir directory path must be non-empty",
                    ));
                }
                target_dir = Some(PathBuf::from(val));
            }
            "--no-offline" => offline = false,
            "--fuse" => fuse = true,
            "--no-fuse" => fuse = false,
            "--verify-input" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| CliError::usage("--verify-input requires a file path"))?;
                if val.is_empty() {
                    return Err(CliError::usage(
                        "--verify-input file path must be non-empty",
                    ));
                }
                if verify_input.replace(PathBuf::from(val)).is_some() {
                    return Err(CliError::usage("duplicate `--verify-input` option"));
                }
            }
            "--verify-input-port" => {
                i += 1;
                let spec = args.get(i).ok_or_else(|| {
                    CliError::usage("--verify-input-port requires `<NAME>=<FILE>`")
                })?;
                let (name, path) = spec.split_once('=').ok_or_else(|| {
                    CliError::usage(format!(
                        "invalid --verify-input-port `{spec}` (expected `<NAME>=<FILE>`)"
                    ))
                })?;
                if name.is_empty() || path.is_empty() {
                    return Err(CliError::usage(format!(
                        "invalid --verify-input-port `{spec}` (name and file path must be non-empty)"
                    )));
                }
                if verify_input_ports
                    .insert(name.to_string(), PathBuf::from(path))
                    .is_some()
                {
                    return Err(
                        CliError::usage(format!("duplicate --verify-input-port `{name}`"))
                            .with_port(name),
                    );
                }
            }
            "--force" => force = true,
            "--json" => as_json = true,
            other if other.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "unknown option `{other}` for `compile-recipe`"
                )));
            }
            p => {
                if recipe_path.is_some() {
                    return Err(CliError::usage(
                        "`compile-recipe` accepts exactly one `<recipe.json>` path",
                    ));
                }
                recipe_path = Some(PathBuf::from(p));
            }
        }
        i += 1;
    }

    if verify_input.is_some() && !verify_input_ports.is_empty() {
        return Err(CliError::usage(
            "cannot combine `--verify-input` and `--verify-input-port`",
        ));
    }

    let recipe_path =
        recipe_path.ok_or_else(|| CliError::usage("`compile-recipe` requires `<recipe.json>`"))?;
    let out_dir =
        out_dir.ok_or_else(|| CliError::usage("`compile-recipe` requires `--out <DIR>`"))?;

    let recipe_text = std::fs::read_to_string(&recipe_path).map_err(|e| {
        CliError::io(format!(
            "failed to read recipe `{}`: {e}",
            recipe_path.display()
        ))
    })?;

    let opts = CompileOptions {
        out_dir,
        target,
        profile,
        emit_only,
        offline,
        force,
        fuse,
        target_dir,
        verify_input,
        verify_input_ports,
    };

    let report = compile_recipe_str(&recipe_text, &opts)?;

    if as_json {
        println!("{}", report.manifest_json);
    } else {
        println!(
            "Compiled {}@{} ({}, {}, profile={}, emit_only={})",
            report.recipe_id,
            report.recipe_version,
            report.target.as_str(),
            report.abi,
            report.profile.as_str(),
            report.emit_only
        );
        println!("  cacheKey: {}", report.cache_key_sha256);
        println!("  manifest: {}", report.manifest_path.display());
        if let (Some(art), Some(sha)) = (&report.artifact_path, &report.artifact_sha256) {
            println!("  artifact: {} (sha256={sha})", art.display());
        }
        println!("  scientificValidation: {}", report.scientific_validation);
    }

    Ok(ExitCode::from(EXIT_OK))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse_json;
    use crate::registry::TOOLS;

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

    fn make_opts(target: CompileTarget, emit_only: bool) -> CompileOptions {
        CompileOptions {
            out_dir: PathBuf::from("in-memory-out"),
            target,
            profile: CompileProfile::Release,
            emit_only,
            offline: true,
            force: false,
            fuse: false,
            target_dir: None,
            verify_input: None,
            verify_input_ports: BTreeMap::new(),
        }
    }

    #[test]
    fn target_and_profile_parsers_validate_strictly() {
        assert_eq!(
            CompileTarget::parse("native").unwrap(),
            CompileTarget::Native
        );
        assert_eq!(
            CompileTarget::parse("wasm32-unknown-unknown").unwrap(),
            CompileTarget::Wasm32UnknownUnknown
        );
        assert_eq!(
            CompileTarget::parse("wasm32-wasip1").unwrap(),
            CompileTarget::Wasm32Wasip1
        );
        assert_eq!(CompileTarget::parse("bogus").unwrap_err().exit_code, 3);

        assert_eq!(
            CompileProfile::parse("release").unwrap(),
            CompileProfile::Release
        );
        assert_eq!(CompileProfile::parse("dev").unwrap(), CompileProfile::Dev);
        assert_eq!(CompileProfile::parse("fast").unwrap_err().exit_code, 3);
    }

    #[test]
    fn in_memory_codegen_covers_all_16_curated_recipes_and_both_targets() {
        assert_eq!(ALL_CURATED_RECIPES.len(), 16);
        for &(name, recipe_text) in ALL_CURATED_RECIPES {
            let validated = check_recipe(recipe_text).expect(name);
            let recipe_sha256 = canonical_recipe_sha256(recipe_text).expect(name);
            let canonical_recipe_json = parse_json(recipe_text).expect(name).to_canonical_string();
            let wave_plan = plan_recipe_waves(&validated);
            let stream_port_order = compute_stream_port_order(&validated, &wave_plan).expect(name);

            let mut vendor_by_tool = BTreeMap::new();
            for step in &validated.ordered_steps {
                let spec = format!("{}@{}", step.tool.id, step.tool.version);
                let vtool = vendor::find_vendor_tool(&spec).expect(name);
                vendor_by_tool.insert((step.tool.id, step.tool.version), vtool);
            }
            let unique_tools: Vec<&'static VendorTool> = vendor_by_tool.values().copied().collect();
            let ext_deps = if unique_tools.iter().all(|t| t.external_dependencies == 0) {
                0
            } else {
                1
            };

            for target in [CompileTarget::Native, CompileTarget::Wasm32UnknownUnknown] {
                let opts = make_opts(target, true);
                let abi = abi_for(target, validated.has_explicit_inputs());
                let cache_key = compute_cache_key_sha256(
                    &validated,
                    &vendor_by_tool,
                    &recipe_sha256,
                    env!("CARGO_PKG_VERSION"),
                    target,
                    abi,
                    opts.profile,
                    opts.fuse,
                );
                let manifest = build_manifest_json(
                    &validated,
                    &recipe_sha256,
                    env!("CARGO_PKG_VERSION"),
                    &opts,
                    abi,
                    &stream_port_order,
                    ext_deps,
                    &cache_key,
                    &unique_tools,
                    &wave_plan,
                    None,
                    true,
                    None,
                    None,
                    None,
                );
                let parsed = parse_json(&manifest).expect(name);
                let root = parsed.as_object().unwrap();
                assert_eq!(
                    root.get("schemaVersion").and_then(JsonValue::as_str),
                    Some("1"),
                    "{name}"
                );
                assert_eq!(
                    root.get("scientificValidation").and_then(JsonValue::as_str),
                    Some("not-provided"),
                    "{name}"
                );
                assert!(root.contains_key("wavePlan"), "{name}");
                assert!(root.contains_key("cacheKeySha256"), "{name}");
                if target == CompileTarget::Wasm32UnknownUnknown {
                    assert_eq!(
                        root.get("streamingAbi").and_then(JsonValue::as_str),
                        Some("moonwater-stream-v1"),
                        "{name}"
                    );
                    assert_eq!(
                        root.get("streamPortOrder").and_then(JsonValue::as_array),
                        Some(
                            stream_port_order
                                .iter()
                                .map(|p| JsonValue::String(p.clone()))
                                .collect::<Vec<_>>()
                                .as_slice()
                        ),
                        "{name}"
                    );
                } else {
                    assert!(!root.contains_key("streamingAbi"), "{name}");
                    assert!(!root.contains_key("streamPortOrder"), "{name}");
                }

                let runner_lib = generate_runner_lib_rs(
                    &validated,
                    &recipe_sha256,
                    &canonical_recipe_json,
                    env!("CARGO_PKG_VERSION"),
                    &wave_plan,
                    None,
                    &manifest,
                    &stream_port_order,
                )
                .expect(name);
                assert!(runner_lib.contains("#![forbid(unsafe_code)]"), "{name}");
                assert!(runner_lib.contains("MIT OR Apache-2.0"), "{name}");
                assert!(runner_lib.contains("Provenance notice:"), "{name}");
                assert!(
                    runner_lib.contains("pub struct CompiledRecipeStream"),
                    "{name}"
                );

                let runner_main = generate_runner_main_rs(&validated, &recipe_sha256);
                assert!(runner_main.contains("#![forbid(unsafe_code)]"), "{name}");
                assert!(runner_main.contains("MIT OR Apache-2.0"), "{name}");

                if target == CompileTarget::Wasm32UnknownUnknown {
                    let wasm_lib = generate_wasm_lib_rs(&validated, &recipe_sha256);
                    assert!(wasm_lib.contains("MIT OR Apache-2.0"), "{name}");
                    let expected_macro = if validated.has_explicit_inputs() {
                        "export_moonwater_abi_v2!"
                    } else {
                        "export_moonwater_abi_v1!"
                    };
                    assert!(wasm_lib.contains(expected_macro), "{name}");
                    assert!(wasm_lib.contains("export_moonwater_stream_v1!"), "{name}");
                }
            }
        }
    }

    #[test]
    fn in_memory_codegen_supports_all_52_registered_tools() {
        assert_eq!(TOOLS.len(), 58);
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
            let validated = check_recipe(&recipe_json).unwrap_or_else(|e| {
                panic!(
                    "check_recipe failed for {}@{}: {}",
                    tool.id, tool.version, e.message
                )
            });
            let (is_multi, _code) = codegen_tool_call(tool.id, tool.version).unwrap();
            assert_eq!(
                is_multi,
                ports.len() > 1,
                "port arity mismatch for {}",
                tool.id
            );
            let wave_plan = plan_recipe_waves(&validated);
            let stream_port_order = compute_stream_port_order(&validated, &wave_plan).unwrap();
            let sha = canonical_recipe_sha256(&recipe_json).unwrap();
            let runner_lib = generate_runner_lib_rs(
                &validated,
                &sha,
                &recipe_json,
                env!("CARGO_PKG_VERSION"),
                &wave_plan,
                None,
                "{}",
                &stream_port_order,
            )
            .unwrap();
            assert!(runner_lib.contains(tool.id));
        }
    }

    #[cfg(target_arch = "wasm32")]
    #[test]
    fn wasm32_rejects_local_cargo_build_without_emit_only() {
        let recipe = include_str!("../../../recipes/filter-and-stats.json");
        let err = compile_recipe_str(recipe, &make_opts(CompileTarget::Native, false)).unwrap_err();
        assert_eq!(err.exit_code, 3);
        assert!(err.message.contains("wasm32-wasip1"));
        assert!(err.message.contains("--emit-only"));
    }
}
