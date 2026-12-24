//! Self-certifying execution provenance receipts for Project Moonwater (ADR-0008).
//!
//! Receipts are canonical, content-addressed, privacy-safe JSON artifacts
//! (`schemaVersion: "1"`) binding inputs, pinned tool or recipe identity,
//! scientific configuration, and output SHA-256 digests—while intentionally
//! excluding execution settings (`--threads`, resource limits), wall-clock
//! timestamps, hostnames, and filesystem paths (Constitution Articles 3, 4, 5).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crate::json::{parse_json, JsonValue};
use crate::registry::CliError;
use crate::sha256::sha256_hex;

/// Current canonical receipt schema version.
pub const RECEIPT_SCHEMA_VERSION: &str = "1";

/// Content-addressed digest and exact byte length of one input or output stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamDigest {
    pub bytes: u64,
    pub sha256: String,
}

impl StreamDigest {
    #[must_use]
    pub fn new(sha256: String, bytes: u64) -> Self {
        Self { bytes, sha256 }
    }

    /// Serialize as canonical JSON object `{"bytes":N,"sha256":"<64-hex>"}`.
    pub fn to_json_value(&self) -> Result<JsonValue, CliError> {
        let bytes_i64 = i64::try_from(self.bytes).map_err(|_| {
            CliError::limit(
                "overflow",
                format!("stream byte count {} exceeds i64::MAX", self.bytes),
            )
        })?;
        let mut obj = BTreeMap::new();
        obj.insert("bytes".to_string(), JsonValue::Int(bytes_i64));
        obj.insert("sha256".to_string(), JsonValue::String(self.sha256.clone()));
        Ok(JsonValue::Object(obj))
    }

    /// Combine an ordered list of per-item digests on a variadic input port into
    /// a single canonical [`StreamDigest`] committing to both exact item contents
    /// and exact item ordering: `bytes = sum(item.bytes)`,
    /// `sha256 = sha256(canonicalJson([{"bytes":N,"sha256":"..."}, ...]))`.
    pub fn from_variadic_items(items: &[StreamDigest]) -> Result<Self, CliError> {
        let mut total_bytes: u64 = 0;
        let mut arr = Vec::with_capacity(items.len());
        for item in items {
            total_bytes = total_bytes.checked_add(item.bytes).ok_or_else(|| {
                CliError::limit("overflow", "variadic input byte count overflowed")
            })?;
            arr.push(item.to_json_value()?);
        }
        let canonical = JsonValue::Array(arr).to_canonical_string();
        Ok(Self::new(sha256_hex(canonical.as_bytes()), total_bytes))
    }
}

/// Discriminated receipt payload for either a single microtool or a recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptKind {
    Tool {
        tool_id: String,
        tool_version: String,
        config: JsonValue,
    },
    Recipe {
        recipe_id: String,
        recipe_version: String,
        recipe_sha256: String,
    },
}

/// Explicit opt-in decompression policy recorded in ADR-0008 receipts (`schemaVersion: "1"`).
///
/// Backwards compatible with `"gzip"` and `null`, and extended with per-port
/// maps (`{"r1":"gzip","r2":"gzip"}`) for multi-input tools and recipes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptDecompress {
    None,
    Global(String),
    Ports(BTreeMap<String, String>),
}

impl ReceiptDecompress {
    #[must_use]
    pub fn from_option(codec: Option<&str>) -> Self {
        match codec {
            Some(c) => Self::Global(c.to_string()),
            None => Self::None,
        }
    }

    #[must_use]
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    #[must_use]
    pub fn to_json_value(&self) -> JsonValue {
        match self {
            Self::None => JsonValue::Null,
            Self::Global(codec) => JsonValue::String(codec.clone()),
            Self::Ports(ports) => {
                let mut obj = BTreeMap::new();
                for (port, codec) in ports {
                    obj.insert(port.clone(), JsonValue::String(codec.clone()));
                }
                JsonValue::Object(obj)
            }
        }
    }
}

/// Self-certifying execution provenance receipt (`schemaVersion: "1"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub schema_version: String,
    pub moonwater_version: String,
    pub kind: ReceiptKind,
    pub decompress: ReceiptDecompress,
    pub inputs: BTreeMap<String, StreamDigest>,
    pub output: StreamDigest,
    /// Named multi-output digests for ADR-0026 recipes declaring `"outputs"`.
    /// When `Some`, serializes `"outputs": {...}` instead of `"output": {...}`.
    pub outputs: Option<BTreeMap<String, StreamDigest>>,
}

impl Receipt {
    /// Construct a `schemaVersion: "1"` receipt for a microtool execution.
    #[must_use]
    pub fn for_tool(
        tool_id: impl Into<String>,
        tool_version: impl Into<String>,
        config: JsonValue,
        decompress: Option<&str>,
        inputs: BTreeMap<String, StreamDigest>,
        output: StreamDigest,
    ) -> Self {
        Self::for_tool_with_decompress(
            tool_id,
            tool_version,
            config,
            ReceiptDecompress::from_option(decompress),
            inputs,
            output,
        )
    }

    /// Construct a `schemaVersion: "1"` receipt for a microtool execution with
    /// explicit global or per-port decompression policy.
    #[must_use]
    pub fn for_tool_with_decompress(
        tool_id: impl Into<String>,
        tool_version: impl Into<String>,
        config: JsonValue,
        decompress: ReceiptDecompress,
        inputs: BTreeMap<String, StreamDigest>,
        output: StreamDigest,
    ) -> Self {
        Self {
            schema_version: RECEIPT_SCHEMA_VERSION.to_string(),
            moonwater_version: env!("CARGO_PKG_VERSION").to_string(),
            kind: ReceiptKind::Tool {
                tool_id: tool_id.into(),
                tool_version: tool_version.into(),
                config,
            },
            decompress,
            inputs,
            output,
            outputs: None,
        }
    }

    /// Construct a `schemaVersion: "1"` receipt for a single-input recipe execution.
    #[must_use]
    pub fn for_recipe(
        recipe_id: impl Into<String>,
        recipe_version: impl Into<String>,
        recipe_sha256: impl Into<String>,
        decompress: Option<&str>,
        input: StreamDigest,
        output: StreamDigest,
    ) -> Self {
        let mut inputs = BTreeMap::new();
        inputs.insert("input".to_string(), input);
        Self::for_recipe_multi(
            recipe_id,
            recipe_version,
            recipe_sha256,
            decompress,
            inputs,
            output,
        )
    }

    /// Construct a `schemaVersion: "1"` receipt for a multi-input recipe execution (ADR-0011).
    #[must_use]
    pub fn for_recipe_multi(
        recipe_id: impl Into<String>,
        recipe_version: impl Into<String>,
        recipe_sha256: impl Into<String>,
        decompress: Option<&str>,
        inputs: BTreeMap<String, StreamDigest>,
        output: StreamDigest,
    ) -> Self {
        Self::for_recipe_multi_with_decompress(
            recipe_id,
            recipe_version,
            recipe_sha256,
            ReceiptDecompress::from_option(decompress),
            inputs,
            output,
        )
    }

    /// Construct a `schemaVersion: "1"` receipt for a multi-input recipe execution
    /// with explicit global or per-port decompression policy.
    #[must_use]
    pub fn for_recipe_multi_with_decompress(
        recipe_id: impl Into<String>,
        recipe_version: impl Into<String>,
        recipe_sha256: impl Into<String>,
        decompress: ReceiptDecompress,
        inputs: BTreeMap<String, StreamDigest>,
        output: StreamDigest,
    ) -> Self {
        Self {
            schema_version: RECEIPT_SCHEMA_VERSION.to_string(),
            moonwater_version: env!("CARGO_PKG_VERSION").to_string(),
            kind: ReceiptKind::Recipe {
                recipe_id: recipe_id.into(),
                recipe_version: recipe_version.into(),
                recipe_sha256: recipe_sha256.into(),
            },
            decompress,
            inputs,
            output,
            outputs: None,
        }
    }

    /// Construct a `schemaVersion: "1"` receipt for a named-output recipe execution (ADR-0026).
    #[must_use]
    pub fn for_recipe_named_outputs(
        recipe_id: impl Into<String>,
        recipe_version: impl Into<String>,
        recipe_sha256: impl Into<String>,
        decompress: ReceiptDecompress,
        inputs: BTreeMap<String, StreamDigest>,
        outputs: BTreeMap<String, StreamDigest>,
    ) -> Self {
        Self {
            schema_version: RECEIPT_SCHEMA_VERSION.to_string(),
            moonwater_version: env!("CARGO_PKG_VERSION").to_string(),
            kind: ReceiptKind::Recipe {
                recipe_id: recipe_id.into(),
                recipe_version: recipe_version.into(),
                recipe_sha256: recipe_sha256.into(),
            },
            decompress,
            inputs,
            output: StreamDigest::new("0".repeat(64), 0),
            outputs: Some(outputs),
        }
    }

    /// Convert the receipt to a canonical [`JsonValue`] tree.
    pub fn to_json_value(&self) -> Result<JsonValue, CliError> {
        let mut root = BTreeMap::new();
        root.insert("decompress".to_string(), self.decompress.to_json_value());

        let mut inputs_obj = BTreeMap::new();
        for (port, digest) in &self.inputs {
            inputs_obj.insert(port.clone(), digest.to_json_value()?);
        }
        root.insert("inputs".to_string(), JsonValue::Object(inputs_obj));
        root.insert(
            "moonwaterVersion".to_string(),
            JsonValue::String(self.moonwater_version.clone()),
        );
        if let Some(outputs) = &self.outputs {
            let mut outputs_obj = BTreeMap::new();
            for (port, digest) in outputs {
                outputs_obj.insert(port.clone(), digest.to_json_value()?);
            }
            root.insert("outputs".to_string(), JsonValue::Object(outputs_obj));
        } else {
            root.insert("output".to_string(), self.output.to_json_value()?);
        }
        root.insert(
            "schemaVersion".to_string(),
            JsonValue::String(self.schema_version.clone()),
        );

        match &self.kind {
            ReceiptKind::Tool {
                tool_id,
                tool_version,
                config,
            } => {
                root.insert("config".to_string(), config.clone());
                root.insert("kind".to_string(), JsonValue::String("tool".to_string()));
                let mut tool_obj = BTreeMap::new();
                tool_obj.insert("id".to_string(), JsonValue::String(tool_id.clone()));
                tool_obj.insert(
                    "version".to_string(),
                    JsonValue::String(tool_version.clone()),
                );
                root.insert("tool".to_string(), JsonValue::Object(tool_obj));
            }
            ReceiptKind::Recipe {
                recipe_id,
                recipe_version,
                recipe_sha256,
            } => {
                root.insert("kind".to_string(), JsonValue::String("recipe".to_string()));
                let mut recipe_obj = BTreeMap::new();
                recipe_obj.insert("id".to_string(), JsonValue::String(recipe_id.clone()));
                recipe_obj.insert(
                    "sha256".to_string(),
                    JsonValue::String(recipe_sha256.clone()),
                );
                recipe_obj.insert(
                    "version".to_string(),
                    JsonValue::String(recipe_version.clone()),
                );
                root.insert("recipe".to_string(), JsonValue::Object(recipe_obj));
            }
        }

        Ok(JsonValue::Object(root))
    }

    /// Serialize the receipt as compact canonical JSON (lexicographically sorted keys).
    pub fn to_canonical_json(&self) -> Result<String, CliError> {
        Ok(self.to_json_value()?.to_canonical_string())
    }
}

/// Compute the SHA-256 digest of a recipe document's canonical JSON serialization.
///
/// Canonicalization ensures whitespace and key-order changes do not alter recipe
/// identity while any change to pinned tool versions, configs, edges, or fields does.
pub fn canonical_recipe_sha256(recipe_text: &str) -> Result<String, CliError> {
    let parsed = parse_json(recipe_text)
        .map_err(|e| CliError::incompatible_recipe(format!("invalid recipe JSON: {e}")))?;
    Ok(sha256_hex(parsed.to_canonical_string().as_bytes()))
}

/// Strictly parse and validate a `schemaVersion: "1"` Moonwater provenance receipt.
///
/// Malformed JSON or invalid receipt fields return `EXIT_INPUT = 2` with
/// `kind: "invalid_receipt"`.
pub fn parse_receipt(text: &str) -> Result<Receipt, CliError> {
    let parsed = parse_json(text)
        .map_err(|e| invalid_receipt(format!("receipt is not valid canonical JSON: {e}")))?;
    let root = parsed
        .as_object()
        .ok_or_else(|| invalid_receipt("receipt root must be a JSON object"))?;

    let schema_version = require_non_empty_str(root, "schemaVersion")?;
    if schema_version != RECEIPT_SCHEMA_VERSION {
        return Err(invalid_receipt(format!(
            "unsupported receipt schemaVersion `{schema_version}` (expected `{RECEIPT_SCHEMA_VERSION}`)"
        )));
    }

    let moonwater_version = require_non_empty_str(root, "moonwaterVersion")?;

    let has_output = root.contains_key("output");
    let has_outputs = root.contains_key("outputs");
    if has_output && has_outputs {
        return Err(invalid_receipt(
            "receipt cannot specify both `output` and `outputs`",
        ));
    }
    let (output, outputs) = if let Some(output_val) = root.get("output") {
        (parse_stream_digest(output_val, "output")?, None)
    } else if let Some(outputs_val) = root.get("outputs") {
        let outputs_obj = outputs_val
            .as_object()
            .ok_or_else(|| invalid_receipt("receipt `outputs` must be a JSON object"))?;
        if outputs_obj.is_empty() {
            return Err(invalid_receipt(
                "receipt `outputs` must contain at least one named output digest",
            ));
        }
        let mut parsed_outputs = BTreeMap::new();
        for (port, val) in outputs_obj {
            if port.is_empty() {
                return Err(invalid_receipt(
                    "receipt `outputs` port name must be non-empty",
                ));
            }
            let digest = parse_stream_digest(val, &format!("outputs.{port}"))?;
            parsed_outputs.insert(port.clone(), digest);
        }
        (StreamDigest::new("0".repeat(64), 0), Some(parsed_outputs))
    } else {
        return Err(invalid_receipt("receipt missing `output`"));
    };

    let inputs_obj = root
        .get("inputs")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| invalid_receipt("receipt `inputs` must be a JSON object"))?;
    if inputs_obj.is_empty() {
        return Err(invalid_receipt(
            "receipt `inputs` must contain at least one port digest",
        ));
    }
    let mut inputs = BTreeMap::new();
    for (port, val) in inputs_obj {
        if port.is_empty() {
            return Err(invalid_receipt(
                "receipt `inputs` port name must be non-empty",
            ));
        }
        let digest = parse_stream_digest(val, &format!("inputs.{port}"))?;
        inputs.insert(port.clone(), digest);
    }

    let decompress = match root.get("decompress") {
        Some(JsonValue::Null) => ReceiptDecompress::None,
        Some(JsonValue::String(codec)) if codec == "gzip" => {
            ReceiptDecompress::Global(codec.clone())
        }
        Some(JsonValue::String(other)) => {
            return Err(invalid_receipt(format!(
                "unsupported receipt decompress codec `{other}` (expected `gzip`, port map, or `null`)"
            )));
        }
        Some(JsonValue::Object(map)) => {
            if map.is_empty() {
                return Err(invalid_receipt(
                    "receipt `decompress` port map must be non-empty (use `null` when no ports are decompressed)",
                ));
            }
            let mut ports = BTreeMap::new();
            for (port, val) in map {
                if port.is_empty() {
                    return Err(invalid_receipt(
                        "receipt `decompress` port name must be non-empty",
                    ));
                }
                if !inputs.contains_key(port) {
                    return Err(invalid_receipt(format!(
                        "receipt `decompress` references unknown input port `{port}`"
                    )));
                }
                match val {
                    JsonValue::String(codec) if codec == "gzip" => {
                        ports.insert(port.clone(), codec.clone());
                    }
                    JsonValue::String(other) => {
                        return Err(invalid_receipt(format!(
                            "unsupported receipt decompress codec `{other}` for port `{port}` (expected `gzip`)"
                        )));
                    }
                    _ => {
                        return Err(invalid_receipt(format!(
                            "receipt `decompress.{port}` must be `\"gzip\"`"
                        )));
                    }
                }
            }
            ReceiptDecompress::Ports(ports)
        }
        Some(_) => {
            return Err(invalid_receipt(
                "receipt `decompress` must be `\"gzip\"`, a port-to-`\"gzip\"` object, or `null`",
            ));
        }
        None => return Err(invalid_receipt("receipt missing `decompress`")),
    };

    let kind_str = require_non_empty_str(root, "kind")?;
    let kind = match kind_str {
        "tool" => {
            if outputs.is_some() {
                return Err(invalid_receipt(
                    "tool receipt must use `output`, not `outputs`",
                ));
            }
            reject_unknown_keys(
                root,
                &[
                    "config",
                    "decompress",
                    "inputs",
                    "kind",
                    "moonwaterVersion",
                    "output",
                    "schemaVersion",
                    "tool",
                ],
                "tool receipt",
            )?;
            let tool_obj = root
                .get("tool")
                .and_then(JsonValue::as_object)
                .ok_or_else(|| invalid_receipt("tool receipt missing `tool` object"))?;
            reject_unknown_keys(tool_obj, &["id", "version"], "receipt.tool")?;
            let tool_id = require_non_empty_str(tool_obj, "id")?.to_string();
            let tool_version = require_non_empty_str(tool_obj, "version")?.to_string();

            let config = root
                .get("config")
                .ok_or_else(|| invalid_receipt("tool receipt missing `config`"))?;
            if config.as_object().is_none() {
                return Err(invalid_receipt(
                    "tool receipt `config` must be a JSON object",
                ));
            }
            ReceiptKind::Tool {
                tool_id,
                tool_version,
                config: config.clone(),
            }
        }
        "recipe" => {
            reject_unknown_keys(
                root,
                &[
                    "decompress",
                    "inputs",
                    "kind",
                    "moonwaterVersion",
                    "output",
                    "outputs",
                    "recipe",
                    "schemaVersion",
                ],
                "recipe receipt",
            )?;
            let recipe_obj = root
                .get("recipe")
                .and_then(JsonValue::as_object)
                .ok_or_else(|| invalid_receipt("recipe receipt missing `recipe` object"))?;
            reject_unknown_keys(recipe_obj, &["id", "sha256", "version"], "receipt.recipe")?;
            let recipe_id = require_non_empty_str(recipe_obj, "id")?.to_string();
            let recipe_version = require_non_empty_str(recipe_obj, "version")?.to_string();
            let recipe_sha256 = require_sha256(recipe_obj, "sha256", "receipt.recipe.sha256")?;
            ReceiptKind::Recipe {
                recipe_id,
                recipe_version,
                recipe_sha256,
            }
        }
        other => {
            return Err(invalid_receipt(format!(
                "unsupported receipt kind `{other}` (expected `tool` or `recipe`)"
            )));
        }
    };

    Ok(Receipt {
        schema_version: schema_version.to_string(),
        moonwater_version: moonwater_version.to_string(),
        kind,
        decompress,
        inputs,
        output,
        outputs,
    })
}

/// Structured verification success report for `moonwater verify-receipt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationReport {
    pub receipt: Receipt,
    /// `Some(true)` when `--output <PATH>` or `--output-port` was supplied and verified; `None` when omitted.
    pub output_file_match: Option<bool>,
}

impl VerificationReport {
    /// Emit canonical JSON verification report for `--json`.
    pub fn to_canonical_json(&self) -> Result<String, CliError> {
        let mut root = BTreeMap::new();
        root.insert("inputMatch".to_string(), JsonValue::Bool(true));

        let mut inputs_obj = BTreeMap::new();
        for (port, digest) in &self.receipt.inputs {
            inputs_obj.insert(port.clone(), digest.to_json_value()?);
        }
        root.insert("inputs".to_string(), JsonValue::Object(inputs_obj));
        if let Some(outputs) = &self.receipt.outputs {
            let mut outputs_obj = BTreeMap::new();
            for (port, digest) in outputs {
                outputs_obj.insert(port.clone(), digest.to_json_value()?);
            }
            root.insert("outputs".to_string(), JsonValue::Object(outputs_obj));
        } else {
            root.insert("output".to_string(), self.receipt.output.to_json_value()?);
        }
        root.insert(
            "outputMatch".to_string(),
            match self.output_file_match {
                Some(b) => JsonValue::Bool(b),
                None => JsonValue::Null,
            },
        );
        root.insert("recomputedMatch".to_string(), JsonValue::Bool(true));
        root.insert(
            "schemaVersion".to_string(),
            JsonValue::String(self.receipt.schema_version.clone()),
        );
        root.insert("verified".to_string(), JsonValue::Bool(true));

        match &self.receipt.kind {
            ReceiptKind::Tool {
                tool_id,
                tool_version,
                ..
            } => {
                root.insert("kind".to_string(), JsonValue::String("tool".to_string()));
                let mut tool_obj = BTreeMap::new();
                tool_obj.insert("id".to_string(), JsonValue::String(tool_id.clone()));
                tool_obj.insert(
                    "version".to_string(),
                    JsonValue::String(tool_version.clone()),
                );
                root.insert("tool".to_string(), JsonValue::Object(tool_obj));
            }
            ReceiptKind::Recipe {
                recipe_id,
                recipe_version,
                recipe_sha256,
            } => {
                root.insert("kind".to_string(), JsonValue::String("recipe".to_string()));
                root.insert("recipeMatch".to_string(), JsonValue::Bool(true));
                let mut recipe_obj = BTreeMap::new();
                recipe_obj.insert("id".to_string(), JsonValue::String(recipe_id.clone()));
                recipe_obj.insert(
                    "sha256".to_string(),
                    JsonValue::String(recipe_sha256.clone()),
                );
                recipe_obj.insert(
                    "version".to_string(),
                    JsonValue::String(recipe_version.clone()),
                );
                root.insert("recipe".to_string(), JsonValue::Object(recipe_obj));
            }
        }

        Ok(JsonValue::Object(root).to_canonical_string())
    }

    /// Emit concise human-readable verification summary line.
    #[must_use]
    pub fn to_human_line(&self) -> String {
        let output_status = match self.output_file_match {
            Some(true) => "ok",
            Some(false) => "mismatch",
            None => "skipped",
        };
        match &self.receipt.kind {
            ReceiptKind::Tool {
                tool_id,
                tool_version,
                ..
            } => format!(
                "VERIFIED tool {tool_id}@{tool_version} (inputs=ok, recomputed=ok, output={output_status}, sha256={})",
                self.receipt.output.sha256
            ),
            ReceiptKind::Recipe {
                recipe_id,
                recipe_version,
                ..
            } => {
                if let Some(outputs) = &self.receipt.outputs {
                    let summary = outputs
                        .iter()
                        .map(|(k, v)| format!("{k}={}", &v.sha256[..12]))
                        .collect::<Vec<_>>()
                        .join(",");
                    format!(
                        "VERIFIED recipe {recipe_id}@{recipe_version} (recipe=ok, inputs=ok, recomputed=ok, output={output_status}, outputs=[{summary}])"
                    )
                } else {
                    format!(
                        "VERIFIED recipe {recipe_id}@{recipe_version} (recipe=ok, inputs=ok, recomputed=ok, output={output_status}, sha256={})",
                        self.receipt.output.sha256
                    )
                }
            }
        }
    }
}

/// Construct a structured `EXIT_INPUT = 2` (`kind: "receipt_mismatch"`) error
/// naming the exact mismatched field, expected digest/bytes, and observed digest/bytes.
#[must_use]
pub fn digest_mismatch_error(
    field: &str,
    expected: &StreamDigest,
    observed: &StreamDigest,
) -> CliError {
    CliError::input(
        "receipt_mismatch",
        format!(
            "{field} mismatch: expected sha256={} ({} bytes), observed sha256={} ({} bytes)",
            expected.sha256, expected.bytes, observed.sha256, observed.bytes
        ),
        None,
        None,
    )
}

/// Construct a structured `EXIT_INPUT = 2` (`kind: "receipt_mismatch"`) error
/// when the recipe file's canonical SHA-256 differs from `receipt.recipe.sha256`.
#[must_use]
pub fn recipe_hash_mismatch_error(expected: &str, observed: &str) -> CliError {
    CliError::input(
        "receipt_mismatch",
        format!("recipe sha256 mismatch: expected sha256={expected}, observed sha256={observed}"),
        None,
        None,
    )
}

/// Construct a structured `EXIT_INPUT = 2` (`kind: "receipt_mismatch"`) error
/// when a recipe's `ref.id` or `ref.version` differs from the receipt.
#[must_use]
pub fn recipe_identity_mismatch_error(
    expected_id: &str,
    expected_version: &str,
    observed_id: &str,
    observed_version: &str,
) -> CliError {
    CliError::input(
        "receipt_mismatch",
        format!(
            "recipe identity mismatch: expected {expected_id}@{expected_version}, observed {observed_id}@{observed_version}"
        ),
        None,
        None,
    )
}

/// Check whether `s` is a valid 64-character lowercase hexadecimal SHA-256 digest.
#[must_use]
pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn invalid_receipt(msg: impl Into<String>) -> CliError {
    CliError::input("invalid_receipt", msg, None, None)
}

fn require_non_empty_str<'a>(
    obj: &'a BTreeMap<String, JsonValue>,
    key: &str,
) -> Result<&'a str, CliError> {
    let val = obj
        .get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| invalid_receipt(format!("receipt missing string field `{key}`")))?;
    if val.is_empty() {
        return Err(invalid_receipt(format!(
            "receipt field `{key}` must be non-empty"
        )));
    }
    Ok(val)
}

fn require_sha256(
    obj: &BTreeMap<String, JsonValue>,
    key: &str,
    context: &str,
) -> Result<String, CliError> {
    let hex = obj
        .get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| invalid_receipt(format!("{context} must be a 64-char hex string")))?;
    if !is_valid_sha256_hex(hex) {
        return Err(invalid_receipt(format!(
            "{context} must be 64 lowercase hexadecimal characters, got `{hex}`"
        )));
    }
    Ok(hex.to_string())
}

fn parse_stream_digest(val: &JsonValue, context: &str) -> Result<StreamDigest, CliError> {
    let obj = val
        .as_object()
        .ok_or_else(|| invalid_receipt(format!("receipt `{context}` must be a JSON object")))?;
    reject_unknown_keys(obj, &["bytes", "sha256"], context)?;
    let bytes_raw = match obj.get("bytes") {
        Some(JsonValue::Int(n)) => *n,
        _ => {
            return Err(invalid_receipt(format!(
                "receipt `{context}.bytes` must be a non-negative integer"
            )));
        }
    };
    let bytes = u64::try_from(bytes_raw).map_err(|_| {
        invalid_receipt(format!(
            "receipt `{context}.bytes` must be non-negative, got {bytes_raw}"
        ))
    })?;
    let sha256 = require_sha256(obj, "sha256", &format!("{context}.sha256"))?;
    Ok(StreamDigest { bytes, sha256 })
}

fn reject_unknown_keys(
    obj: &BTreeMap<String, JsonValue>,
    allowed: &[&str],
    context: &str,
) -> Result<(), CliError> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(invalid_receipt(format!(
                "unexpected key `{key}` in {context}"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::EXIT_INPUT;

    const HEX_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HEX_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const HEX_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    #[test]
    fn tool_receipt_round_trips_canonically() {
        let mut inputs = BTreeMap::new();
        inputs.insert(
            "sequences".to_string(),
            StreamDigest::new(HEX_A.to_string(), 102),
        );
        let receipt = Receipt::for_tool(
            "moonwater.seq-stats",
            "0.1.0",
            parse_json(r#"{"format":"fasta"}"#).unwrap(),
            Some("gzip"),
            inputs,
            StreamDigest::new(HEX_B.to_string(), 176),
        );

        let canonical = receipt.to_canonical_json().unwrap();
        let expected = format!(
            r#"{{"config":{{"format":"fasta"}},"decompress":"gzip","inputs":{{"sequences":{{"bytes":102,"sha256":"{HEX_A}"}}}},"kind":"tool","moonwaterVersion":"{}","output":{{"bytes":176,"sha256":"{HEX_B}"}},"schemaVersion":"1","tool":{{"id":"moonwater.seq-stats","version":"0.1.0"}}}}"#,
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(canonical, expected);

        let parsed = parse_receipt(&canonical).unwrap();
        assert_eq!(parsed, receipt);
    }

    #[test]
    fn recipe_receipt_round_trips_canonically() {
        let receipt = Receipt::for_recipe(
            "moonwater.filter-and-stats",
            "0.1.0",
            HEX_C,
            None,
            StreamDigest::new(HEX_A.to_string(), 102),
            StreamDigest::new(HEX_B.to_string(), 176),
        );
        let canonical = receipt.to_canonical_json().unwrap();
        let parsed = parse_receipt(&canonical).unwrap();
        assert_eq!(parsed, receipt);

        let report = VerificationReport {
            receipt: parsed,
            output_file_match: Some(true),
        };
        let report_json = parse_json(&report.to_canonical_json().unwrap()).unwrap();
        let obj = report_json.as_object().unwrap();
        assert_eq!(obj.get("verified"), Some(&JsonValue::Bool(true)));
        assert_eq!(obj.get("inputMatch"), Some(&JsonValue::Bool(true)));
        assert_eq!(obj.get("recipeMatch"), Some(&JsonValue::Bool(true)));
        assert_eq!(obj.get("recomputedMatch"), Some(&JsonValue::Bool(true)));
        assert_eq!(obj.get("outputMatch"), Some(&JsonValue::Bool(true)));
    }

    #[test]
    fn canonical_recipe_sha256_ignores_formatting_and_detects_edits() {
        let a = r#"{ "ref": { "version": "0.1.0", "id": "r" }, "steps": [] }"#;
        let b = "{\n  \"steps\": [],\n  \"ref\": {\n    \"id\": \"r\",\n    \"version\": \"0.1.0\"\n  }\n}\n";
        let c = r#"{ "ref": { "version": "0.1.1", "id": "r" }, "steps": [] }"#;

        assert_eq!(
            canonical_recipe_sha256(a).unwrap(),
            canonical_recipe_sha256(b).unwrap()
        );
        assert_ne!(
            canonical_recipe_sha256(a).unwrap(),
            canonical_recipe_sha256(c).unwrap()
        );
    }

    #[test]
    fn parse_receipt_rejects_malformed_and_tampered_schemas() {
        let bad_cases = [
            // Invalid JSON
            "{not json",
            // Wrong schemaVersion
            &format!(
                r#"{{"config":{{}},"decompress":null,"inputs":{{"sequences":{{"bytes":1,"sha256":"{HEX_A}"}}}},"kind":"tool","moonwaterVersion":"0.1.0","output":{{"bytes":1,"sha256":"{HEX_B}"}},"schemaVersion":"2","tool":{{"id":"t","version":"0.1.0"}}}}"#
            ),
            // Uppercase SHA-256
            &format!(
                r#"{{"config":{{}},"decompress":null,"inputs":{{"sequences":{{"bytes":1,"sha256":"{}"}}}},"kind":"tool","moonwaterVersion":"0.1.0","output":{{"bytes":1,"sha256":"{HEX_B}"}},"schemaVersion":"1","tool":{{"id":"t","version":"0.1.0"}}}}"#,
                HEX_A.to_uppercase()
            ),
            // Short SHA-256
            &format!(
                r#"{{"config":{{}},"decompress":null,"inputs":{{"sequences":{{"bytes":1,"sha256":"abcd"}}}}, "kind":"tool","moonwaterVersion":"0.1.0","output":{{"bytes":1,"sha256":"{HEX_B}"}},"schemaVersion":"1","tool":{{"id":"t","version":"0.1.0"}}}}"#
            ),
            // Negative bytes
            &format!(
                r#"{{"config":{{}},"decompress":null,"inputs":{{"sequences":{{"bytes":-1,"sha256":"{HEX_A}"}}}},"kind":"tool","moonwaterVersion":"0.1.0","output":{{"bytes":1,"sha256":"{HEX_B}"}},"schemaVersion":"1","tool":{{"id":"t","version":"0.1.0"}}}}"#
            ),
            // Unknown extra key (e.g. timestamp or path)
            &format!(
                r#"{{"config":{{}},"decompress":null,"inputs":{{"sequences":{{"bytes":1,"sha256":"{HEX_A}"}}}},"kind":"tool","moonwaterVersion":"0.1.0","output":{{"bytes":1,"sha256":"{HEX_B}"}},"schemaVersion":"1","timestamp":"2026-01-01","tool":{{"id":"t","version":"0.1.0"}}}}"#
            ),
            // Unsupported decompress codec
            &format!(
                r#"{{"config":{{}},"decompress":"zstd","inputs":{{"sequences":{{"bytes":1,"sha256":"{HEX_A}"}}}},"kind":"tool","moonwaterVersion":"0.1.0","output":{{"bytes":1,"sha256":"{HEX_B}"}},"schemaVersion":"1","tool":{{"id":"t","version":"0.1.0"}}}}"#
            ),
            // Recipe with empty inputs object
            &format!(
                r#"{{"decompress":null,"inputs":{{}},"kind":"recipe","moonwaterVersion":"0.1.0","output":{{"bytes":1,"sha256":"{HEX_B}"}},"recipe":{{"id":"r","sha256":"{HEX_C}","version":"0.1.0"}},"schemaVersion":"1"}}"#
            ),
        ];

        for case in bad_cases {
            let err = parse_receipt(case).unwrap_err();
            assert_eq!(err.exit_code, EXIT_INPUT, "case: {case}");
            assert_eq!(err.kind, "invalid_receipt", "case: {case}");
        }
    }

    #[test]
    fn multi_input_recipe_receipt_round_trips_canonically() {
        let mut inputs = BTreeMap::new();
        inputs.insert(
            "variants".to_string(),
            StreamDigest::new(HEX_A.to_string(), 256),
        );
        inputs.insert(
            "panel".to_string(),
            StreamDigest::new(HEX_B.to_string(), 64),
        );
        let receipt = Receipt::for_recipe_multi(
            "moonwater.clinical-panel-vcf-qc",
            "0.1.0",
            HEX_C,
            None,
            inputs,
            StreamDigest::new(HEX_A.to_string(), 128),
        );
        let canonical = receipt.to_canonical_json().unwrap();
        // Keys inside `inputs` are sorted lexicographically: `panel` before `variants`.
        let panel_idx = canonical.find("\"panel\"").unwrap();
        let variants_idx = canonical.find("\"variants\"").unwrap();
        assert!(panel_idx < variants_idx);
        let parsed = parse_receipt(&canonical).unwrap();
        assert_eq!(parsed, receipt);
    }

    #[test]
    fn named_outputs_recipe_receipt_round_trips_and_rejects_invalid() {
        let mut inputs = BTreeMap::new();
        inputs.insert(
            "alignments".to_string(),
            StreamDigest::new(HEX_A.to_string(), 512),
        );
        let mut outputs = BTreeMap::new();
        outputs.insert(
            "index".to_string(),
            StreamDigest::new(HEX_C.to_string(), 16),
        );
        outputs.insert(
            "alignments".to_string(),
            StreamDigest::new(HEX_B.to_string(), 361),
        );
        let receipt = Receipt::for_recipe_named_outputs(
            "moonwater.bam-cat-and-index",
            "0.1.0",
            HEX_C,
            ReceiptDecompress::None,
            inputs,
            outputs,
        );
        let canonical = receipt.to_canonical_json().unwrap();
        assert!(canonical.contains(r#""outputs":{"alignments":{"bytes":361"#));
        assert!(!canonical.contains(r#""output":"#));
        let parsed = parse_receipt(&canonical).unwrap();
        assert_eq!(parsed, receipt);

        // Reject tool receipt with `outputs`, recipe with both `output` and `outputs`, or empty `outputs`.
        let bad_cases = [
            format!(
                r#"{{"config":{{}},"decompress":null,"inputs":{{"a":{{"bytes":1,"sha256":"{HEX_A}"}}}},"kind":"tool","moonwaterVersion":"1.7.0","outputs":{{"x":{{"bytes":1,"sha256":"{HEX_B}"}}}},"schemaVersion":"1","tool":{{"id":"t","version":"1.0.0"}}}}"#
            ),
            format!(
                r#"{{"decompress":null,"inputs":{{"a":{{"bytes":1,"sha256":"{HEX_A}"}}}},"kind":"recipe","moonwaterVersion":"1.7.0","output":{{"bytes":1,"sha256":"{HEX_B}"}},"outputs":{{"x":{{"bytes":1,"sha256":"{HEX_B}"}}}},"recipe":{{"id":"r","sha256":"{HEX_C}","version":"0.1.0"}},"schemaVersion":"1"}}"#
            ),
            format!(
                r#"{{"decompress":null,"inputs":{{"a":{{"bytes":1,"sha256":"{HEX_A}"}}}},"kind":"recipe","moonwaterVersion":"1.7.0","outputs":{{}},"recipe":{{"id":"r","sha256":"{HEX_C}","version":"0.1.0"}},"schemaVersion":"1"}}"#
            ),
        ];
        for case in bad_cases {
            let err = parse_receipt(&case).unwrap_err();
            assert_eq!(err.exit_code, EXIT_INPUT, "case: {case}");
            assert_eq!(err.kind, "invalid_receipt", "case: {case}");
        }
    }
}
