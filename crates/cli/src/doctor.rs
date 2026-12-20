//! Deterministic, offline, privacy-safe CLI self-check (`moonwater doctor`).
//!
//! Verifies the embedded tool catalog, FIPS 180-4 SHA-256 implementation, and
//! in-memory execution + ADR-0008 provenance receipt round-trip without reading
//! hostnames, usernames, filesystem paths, environment variables, or clocks.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::json::{parse_json, JsonValue};
use crate::receipt::{parse_receipt, Receipt, StreamDigest};
use crate::registry::{find_tool, run_tool, validate_tool_config, ExecLimits, TOOLS};
use crate::sha256::sha256_hex;

const NIST_SHA256_EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const NIST_SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

const DOCTOR_SEQ_STATS_INPUT: &[u8] = b">doctor\nACGT\n";
const DOCTOR_SEQ_STATS_CONFIG: &str = r#"{"format":"fasta"}"#;
const DOCTOR_SEQ_STATS_EXPECTED: &[u8] = br#"{"baseCounts":{"a":1,"c":1,"g":1,"n":0,"other":0,"t":1,"u":0},"calledBases":4,"emptyRecordCount":0,"gcBases":2,"l50":1,"maxLength":4,"minLength":4,"n50":4,"recordCount":1,"totalBases":4}
"#;

/// Outcome of one offline `moonwater doctor` self-check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorCheck {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

/// Complete privacy-safe self-check report emitted by `moonwater doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    pub version: &'static str,
    pub tool_count: usize,
    pub scientific_validation: &'static str,
    pub checks: Vec<DoctorCheck>,
}

impl DoctorReport {
    /// Returns `true` when every self-check succeeded.
    #[must_use]
    pub fn all_ok(&self) -> bool {
        self.checks.iter().all(|c| c.ok)
    }

    /// Overall status string (`"ok"` or `"error"`).
    #[must_use]
    pub fn status(&self) -> &'static str {
        if self.all_ok() {
            "ok"
        } else {
            "error"
        }
    }

    /// Serialize as compact canonical JSON (lexicographically sorted keys).
    #[must_use]
    pub fn to_canonical_json(&self) -> String {
        let checks = self
            .checks
            .iter()
            .map(|c| {
                let mut obj = BTreeMap::new();
                obj.insert("detail".to_string(), JsonValue::String(c.detail.clone()));
                obj.insert("name".to_string(), JsonValue::String(c.name.to_string()));
                obj.insert("ok".to_string(), JsonValue::Bool(c.ok));
                JsonValue::Object(obj)
            })
            .collect();

        let mut root = BTreeMap::new();
        root.insert("checks".to_string(), JsonValue::Array(checks));
        root.insert(
            "scientificValidation".to_string(),
            JsonValue::String(self.scientific_validation.to_string()),
        );
        root.insert(
            "status".to_string(),
            JsonValue::String(self.status().to_string()),
        );
        root.insert(
            "toolCount".to_string(),
            JsonValue::Int(i64::try_from(self.tool_count).unwrap_or(i64::MAX)),
        );
        root.insert(
            "version".to_string(),
            JsonValue::String(self.version.to_string()),
        );
        JsonValue::Object(root).to_canonical_string()
    }

    /// Format a concise human-readable summary with no host or path leakage.
    #[must_use]
    pub fn to_human_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "moonwater {} doctor (status: {}, tools: {})",
            self.version,
            self.status(),
            self.tool_count
        );
        for check in &self.checks {
            let tag = if check.ok { "ok" } else { "FAIL" };
            let _ = writeln!(out, "  [{tag}] {}: {}", check.name, check.detail);
        }
        let _ = writeln!(out, "scientificValidation: {}", self.scientific_validation);
        out
    }
}

/// Run all offline, deterministic `moonwater doctor` self-checks.
#[must_use]
pub fn run_doctor() -> DoctorReport {
    let checks = vec![
        check_catalog_registry(),
        check_sha256_selftest(),
        check_execution_and_receipt_roundtrip(),
    ];
    DoctorReport {
        version: env!("CARGO_PKG_VERSION"),
        tool_count: TOOLS.len(),
        scientific_validation: "not-provided",
        checks,
    }
}

fn check_catalog_registry() -> DoctorCheck {
    let mut validated = 0usize;
    for entry in TOOLS {
        let spec = format!("{}@{}", entry.id, entry.version);
        let resolved = match find_tool(&spec) {
            Ok(tool) => tool,
            Err(err) => {
                return DoctorCheck {
                    name: "catalog_registry",
                    ok: false,
                    detail: format!("{spec}: lookup failed ({})", err.message),
                };
            }
        };
        if resolved.id != entry.id || resolved.version != entry.version {
            return DoctorCheck {
                name: "catalog_registry",
                ok: false,
                detail: format!(
                    "{spec}: lookup resolved to {}@{}",
                    resolved.id, resolved.version
                ),
            };
        }
        if entry.manifest_json.trim().is_empty() {
            return DoctorCheck {
                name: "catalog_registry",
                ok: false,
                detail: format!("{spec}: embedded manifest is empty"),
            };
        }
        let manifest = match parse_json(entry.manifest_json) {
            Ok(val) => val,
            Err(err) => {
                return DoctorCheck {
                    name: "catalog_registry",
                    ok: false,
                    detail: format!("{spec}: embedded manifest JSON invalid ({err})"),
                };
            }
        };
        let Some(defaults) = manifest
            .as_object()
            .and_then(|root| root.get("tool"))
            .and_then(JsonValue::as_object)
            .and_then(|tool| tool.get("resolvedDefaults"))
        else {
            return DoctorCheck {
                name: "catalog_registry",
                ok: false,
                detail: format!("{spec}: manifest missing tool.resolvedDefaults"),
            };
        };
        if defaults.as_object().is_none() {
            return DoctorCheck {
                name: "catalog_registry",
                ok: false,
                detail: format!("{spec}: tool.resolvedDefaults is not a JSON object"),
            };
        }
        let defaults_json = defaults.to_canonical_string();
        if let Err(err) = validate_tool_config(entry, defaults_json.as_bytes()) {
            return DoctorCheck {
                name: "catalog_registry",
                ok: false,
                detail: format!("{spec}: resolvedDefaults rejected ({})", err.message),
            };
        }
        validated += 1;
    }

    DoctorCheck {
        name: "catalog_registry",
        ok: true,
        detail: format!("{validated} built-in tools verified (manifests and resolvedDefaults)"),
    }
}

fn check_sha256_selftest() -> DoctorCheck {
    let empty_digest = sha256_hex(b"");
    if empty_digest != NIST_SHA256_EMPTY {
        return DoctorCheck {
            name: "sha256_selftest",
            ok: false,
            detail: format!("FIPS 180-4 empty vector mismatch: got {empty_digest}"),
        };
    }
    let abc_digest = sha256_hex(b"abc");
    if abc_digest != NIST_SHA256_ABC {
        return DoctorCheck {
            name: "sha256_selftest",
            ok: false,
            detail: format!("FIPS 180-4 \"abc\" vector mismatch: got {abc_digest}"),
        };
    }
    DoctorCheck {
        name: "sha256_selftest",
        ok: true,
        detail: "NIST FIPS 180-4 SHA-256 vectors matched (2/2)".to_string(),
    }
}

fn check_execution_and_receipt_roundtrip() -> DoctorCheck {
    let tool = match find_tool("moonwater.seq-stats@1.0.0") {
        Ok(t) => t,
        Err(err) => {
            return DoctorCheck {
                name: "execution_and_receipt_roundtrip",
                ok: false,
                detail: format!("lookup failed: {}", err.message),
            };
        }
    };

    let mut output = Vec::new();
    if let Err(err) = run_tool(
        tool,
        DOCTOR_SEQ_STATS_CONFIG.as_bytes(),
        DOCTOR_SEQ_STATS_INPUT,
        &mut output,
        &ExecLimits::default(),
    ) {
        return DoctorCheck {
            name: "execution_and_receipt_roundtrip",
            ok: false,
            detail: format!("in-memory execution failed: {}", err.message),
        };
    }

    if output.as_slice() != DOCTOR_SEQ_STATS_EXPECTED {
        return DoctorCheck {
            name: "execution_and_receipt_roundtrip",
            ok: false,
            detail: "in-memory seq-stats output differed from canonical contract".to_string(),
        };
    }

    let config_val = match parse_json(DOCTOR_SEQ_STATS_CONFIG) {
        Ok(v) => v,
        Err(err) => {
            return DoctorCheck {
                name: "execution_and_receipt_roundtrip",
                ok: false,
                detail: format!("config parse failed: {err}"),
            };
        }
    };

    let in_digest = StreamDigest::new(
        sha256_hex(DOCTOR_SEQ_STATS_INPUT),
        DOCTOR_SEQ_STATS_INPUT.len() as u64,
    );
    let out_digest = StreamDigest::new(sha256_hex(&output), output.len() as u64);

    let mut inputs = BTreeMap::new();
    inputs.insert("sequences".to_string(), in_digest.clone());
    let receipt = Receipt::for_tool(
        tool.id,
        tool.version,
        config_val,
        None,
        inputs,
        out_digest.clone(),
    );

    let canonical = match receipt.to_canonical_json() {
        Ok(s) => s,
        Err(err) => {
            return DoctorCheck {
                name: "execution_and_receipt_roundtrip",
                ok: false,
                detail: format!("receipt serialization failed: {}", err.message),
            };
        }
    };
    let parsed = match parse_receipt(&canonical) {
        Ok(r) => r,
        Err(err) => {
            return DoctorCheck {
                name: "execution_and_receipt_roundtrip",
                ok: false,
                detail: format!("receipt parse failed: {}", err.message),
            };
        }
    };

    if parsed != receipt {
        return DoctorCheck {
            name: "execution_and_receipt_roundtrip",
            ok: false,
            detail: "parsed receipt did not match constructed receipt".to_string(),
        };
    }
    if parsed.inputs.get("sequences") != Some(&in_digest) {
        return DoctorCheck {
            name: "execution_and_receipt_roundtrip",
            ok: false,
            detail: "receipt input SHA-256 digest mismatch".to_string(),
        };
    }
    if parsed.output != out_digest {
        return DoctorCheck {
            name: "execution_and_receipt_roundtrip",
            ok: false,
            detail: "receipt output SHA-256 digest mismatch".to_string(),
        };
    }

    DoctorCheck {
        name: "execution_and_receipt_roundtrip",
        ok: true,
        detail: "moonwater.seq-stats@1.0.0 execution and ADR-0008 receipt round-trip verified"
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_report_passes_all_checks_and_serializes_canonically() {
        let report = run_doctor();
        assert!(
            report.all_ok(),
            "doctor checks failed: {}",
            report.to_human_text()
        );
        assert_eq!(report.status(), "ok");
        assert_eq!(report.tool_count, TOOLS.len());
        assert_eq!(report.scientific_validation, "not-provided");
        assert_eq!(report.checks.len(), 3);
        assert_eq!(report.checks[0].name, "catalog_registry");
        assert_eq!(report.checks[1].name, "sha256_selftest");
        assert_eq!(report.checks[2].name, "execution_and_receipt_roundtrip");

        let json_str = report.to_canonical_json();
        let parsed = parse_json(&json_str).unwrap();
        assert_eq!(parsed.to_canonical_string(), json_str);
        let obj = parsed.as_object().unwrap();
        assert_eq!(obj.get("status").and_then(JsonValue::as_str), Some("ok"));
        assert_eq!(
            obj.get("scientificValidation").and_then(JsonValue::as_str),
            Some("not-provided")
        );
        assert_eq!(
            obj.get("toolCount"),
            Some(&JsonValue::Int(TOOLS.len() as i64))
        );
        assert_eq!(
            obj.get("version").and_then(JsonValue::as_str),
            Some(env!("CARGO_PKG_VERSION"))
        );

        let human = report.to_human_text();
        assert!(human.contains("catalog_registry"));
        assert!(human.contains("sha256_selftest"));
        assert!(human.contains("execution_and_receipt_roundtrip"));
        assert!(human.contains("scientificValidation: not-provided"));
    }
}
