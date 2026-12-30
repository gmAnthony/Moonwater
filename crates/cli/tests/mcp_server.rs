//! Integration tests for the zero-network, zero-dependency MCP stdio server
//! (`moonwater mcp`).
//!
//! Session-level tests use `run_mcp_session` over in-memory buffers so they
//! compile and pass on both native targets and `wasm32-wasip1`. Tests requiring
//! OS filesystem preopens (`--root` temp dirs), symlinks, or subprocess stdio
//! are gated with `#[cfg(not(target_arch = "wasm32"))]`.

use std::collections::BTreeMap;
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
use std::io::Cursor;
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicU64, Ordering};

use moonwater_cli::json::{parse_json, JsonValue};
use moonwater_cli::mcp::{run_mcp_session, McpOptions};
use moonwater_cli::sha256::sha256_hex;
use moonwater_cli::TOOLS;

#[cfg(not(target_arch = "wasm32"))]
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(not(target_arch = "wasm32"))]
struct TempDir {
    path: PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "moonwater-mcp-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut chunks = input.chunks_exact(3);
    for chunk in &mut chunks {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
    }
    match chunks.remainder() {
        [a] => {
            let n = u32::from(*a) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        [a, b] => {
            let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

fn json_escape_str(s: &str) -> String {
    JsonValue::String(s.to_string()).to_canonical_string()
}

fn compact_json(s: &str) -> String {
    parse_json(s)
        .expect("valid recipe JSON")
        .to_canonical_string()
}

fn run_lines(lines: &[&str], opts: &McpOptions) -> Vec<BTreeMap<String, JsonValue>> {
    let mut input = String::new();
    for line in lines {
        input.push_str(line);
        input.push('\n');
    }
    let mut output = Vec::new();
    run_mcp_session(Cursor::new(input.into_bytes()), &mut output, opts).expect("mcp session ok");
    let text = String::from_utf8(output).expect("mcp output utf-8");
    text.lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            parse_json(l)
                .unwrap_or_else(|e| panic!("invalid JSON response line `{l}`: {e}"))
                .as_object()
                .expect("JSON-RPC response object")
                .clone()
        })
        .collect()
}

fn run_one_tool(
    name: &str,
    args_json: &str,
    opts: &McpOptions,
) -> (bool, BTreeMap<String, JsonValue>) {
    let req = format!(
        r#"{{"id":1,"jsonrpc":"2.0","method":"tools/call","params":{{"arguments":{args_json},"name":"{name}"}}}}"#
    );
    let replies = run_lines(&[&req], opts);
    assert_eq!(replies.len(), 1, "expected exactly 1 reply for {name}");
    let result = replies[0]
        .get("result")
        .unwrap_or_else(|| panic!("expected result in reply: {:?}", replies[0]))
        .as_object()
        .expect("result object");
    let is_error = matches!(result.get("isError"), Some(JsonValue::Bool(true)));
    let structured = result
        .get("structuredContent")
        .expect("structuredContent present")
        .as_object()
        .expect("structuredContent object")
        .clone();
    let content = result
        .get("content")
        .and_then(JsonValue::as_array)
        .expect("content array");
    assert_eq!(content.len(), 1);
    let text = content[0]
        .as_object()
        .and_then(|c| c.get("text"))
        .and_then(JsonValue::as_str)
        .expect("content[0].text");
    assert_eq!(
        parse_json(text).expect("content text is valid JSON"),
        JsonValue::Object(structured.clone())
    );
    (is_error, structured)
}

#[test]
fn mcp_lifecycle_resources_and_framing_round_trip() {
    let opts = McpOptions::default();
    let replies = run_lines(
        &[
            r#"{"id":1,"jsonrpc":"2.0","method":"initialize","params":{"clientInfo":{"name":"test","version":"0.1.0"},"protocolVersion":"2024-11-05"}}"#,
            r#""#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"id":"init-fallback","jsonrpc":"2.0","method":"initialize","params":{"protocolVersion":"2099-01-01"}}"#,
            r#"{"id":2,"jsonrpc":"2.0","method":"ping"}"#,
            r#"{"id":3,"jsonrpc":"2.0","method":"tools/list"}"#,
            r#"{"id":4,"jsonrpc":"2.0","method":"resources/list"}"#,
            r#"{"id":5,"jsonrpc":"2.0","method":"resources/read","params":{"uri":"moonwater://catalog/tools"}}"#,
            r#"{"id":6,"jsonrpc":"2.0","method":"resources/read","params":{"uri":"moonwater://catalog/recipes"}}"#,
            r#"{"id":7,"jsonrpc":"2.0","method":"resources/read","params":{"uri":"moonwater://catalog/tool/moonwater.seq-stats"}}"#,
            r#"{"id":8,"jsonrpc":"2.0","method":"resources/read","params":{"uri":"moonwater://recipes/fastq-qc-bundle"}}"#,
            r#"{"id":9,"jsonrpc":"2.0","method":"resources/read","params":{"uri":"moonwater://recipes/moonwater.clinical-panel-vcf-qc"}}"#,
            r#"{"id":10,"jsonrpc":"2.0","method":"resources/read","params":{"uri":"moonwater://recipes/does-not-exist"}}"#,
        ],
        &opts,
    );

    // Notification emitted 0 bytes -> 11 replies for 11 requests (12 messages minus 1 notification).
    assert_eq!(replies.len(), 11);

    let init1 = replies[0].get("result").unwrap().as_object().unwrap();
    assert_eq!(
        init1.get("protocolVersion").and_then(JsonValue::as_str),
        Some("2024-11-05")
    );
    assert_eq!(
        init1
            .get("serverInfo")
            .and_then(JsonValue::as_object)
            .and_then(|s| s.get("name"))
            .and_then(JsonValue::as_str),
        Some("moonwater-mcp")
    );
    assert!(init1
        .get("instructions")
        .and_then(JsonValue::as_str)
        .unwrap()
        .contains("not-provided"));

    let init_fb = replies[1].get("result").unwrap().as_object().unwrap();
    assert_eq!(
        replies[1].get("id").and_then(JsonValue::as_str),
        Some("init-fallback")
    );
    assert_eq!(
        init_fb.get("protocolVersion").and_then(JsonValue::as_str),
        Some("2025-03-26")
    );

    assert_eq!(replies[2].get("id"), Some(&JsonValue::Int(2)));
    assert_eq!(
        replies[2].get("result"),
        Some(&JsonValue::Object(BTreeMap::new()))
    );

    let tools = replies[3]
        .get("result")
        .unwrap()
        .as_object()
        .unwrap()
        .get("tools")
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(tools.len(), 10);

    let resources = replies[4]
        .get("result")
        .unwrap()
        .as_object()
        .unwrap()
        .get("resources")
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(resources.len(), 19); // 2 catalog resources + 17 curated recipes

    let tools_cat_text = replies[5]
        .get("result")
        .unwrap()
        .as_object()
        .unwrap()
        .get("contents")
        .and_then(JsonValue::as_array)
        .unwrap()[0]
        .as_object()
        .unwrap()
        .get("text")
        .and_then(JsonValue::as_str)
        .unwrap();
    assert_eq!(
        parse_json(tools_cat_text)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        TOOLS.len()
    );

    let recipes_cat_text = replies[6]
        .get("result")
        .unwrap()
        .as_object()
        .unwrap()
        .get("contents")
        .and_then(JsonValue::as_array)
        .unwrap()[0]
        .as_object()
        .unwrap()
        .get("text")
        .and_then(JsonValue::as_str)
        .unwrap();
    assert_eq!(
        parse_json(recipes_cat_text)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        17
    );

    let single_tool_text = replies[7]
        .get("result")
        .unwrap()
        .as_object()
        .unwrap()
        .get("contents")
        .and_then(JsonValue::as_array)
        .unwrap()[0]
        .as_object()
        .unwrap()
        .get("text")
        .and_then(JsonValue::as_str)
        .unwrap();
    assert!(single_tool_text.contains("moonwater.seq-stats"));

    let recipe_by_slug = replies[8]
        .get("result")
        .unwrap()
        .as_object()
        .unwrap()
        .get("contents")
        .and_then(JsonValue::as_array)
        .unwrap()[0]
        .as_object()
        .unwrap()
        .get("text")
        .and_then(JsonValue::as_str)
        .unwrap();
    assert!(recipe_by_slug.contains("moonwater.fastq-qc-bundle"));

    let recipe_by_id = replies[9]
        .get("result")
        .unwrap()
        .as_object()
        .unwrap()
        .get("contents")
        .and_then(JsonValue::as_array)
        .unwrap()[0]
        .as_object()
        .unwrap()
        .get("text")
        .and_then(JsonValue::as_str)
        .unwrap();
    assert!(recipe_by_id.contains("moonwater.clinical-panel-vcf-qc"));

    let missing_err = replies[10].get("error").unwrap().as_object().unwrap();
    assert_eq!(missing_err.get("code"), Some(&JsonValue::Int(-32002)));

    // Verify Content-Length framing and mixed newline framing in a single stream.
    let ping_body = r#"{"id":"cl-1","jsonrpc":"2.0","method":"ping"}"#;
    let mixed = format!(
        "Content-Length: {}\r\n\r\n{}{}\n",
        ping_body.len(),
        ping_body,
        r#"{"id":"nl-2","jsonrpc":"2.0","method":"ping"}"#
    );
    let mut mixed_out = Vec::new();
    run_mcp_session(Cursor::new(mixed.into_bytes()), &mut mixed_out, &opts).unwrap();
    let mixed_str = String::from_utf8(mixed_out).unwrap();
    let expected_cl_body = r#"{"id":"cl-1","jsonrpc":"2.0","result":{}}"#;
    let expected_cl = format!(
        "Content-Length: {}\r\n\r\n{}",
        expected_cl_body.len(),
        expected_cl_body
    );
    assert!(
        mixed_str.starts_with(&expected_cl),
        "unexpected mixed output: {mixed_str:?}"
    );
    assert!(
        mixed_str.ends_with("{\"id\":\"nl-2\",\"jsonrpc\":\"2.0\",\"result\":{}}\n"),
        "unexpected trailing newline frame: {mixed_str:?}"
    );
}

#[test]
fn mcp_jsonrpc_error_codes_are_exact() {
    let opts = McpOptions::default();
    let replies = run_lines(
        &[
            r#"{not valid json"#,
            r#"[1,2,3]"#,
            r#"{"id":2,"jsonrpc":"2.0"}"#,
            r#"{"id":3,"jsonrpc":"2.0","method":"no/such/method"}"#,
            r#"{"id":4,"jsonrpc":"2.0","method":"tools/call","params":{"name":"moonwater_nonexistent"}}"#,
            r#"{"id":5,"jsonrpc":"2.0","method":"tools/call","params":123}"#,
        ],
        &opts,
    );
    assert_eq!(replies.len(), 6);
    assert_eq!(
        replies[0]
            .get("error")
            .unwrap()
            .as_object()
            .unwrap()
            .get("code"),
        Some(&JsonValue::Int(-32700))
    );
    assert_eq!(replies[0].get("id"), Some(&JsonValue::Null));
    assert_eq!(
        replies[1]
            .get("error")
            .unwrap()
            .as_object()
            .unwrap()
            .get("code"),
        Some(&JsonValue::Int(-32600))
    );
    assert_eq!(
        replies[2]
            .get("error")
            .unwrap()
            .as_object()
            .unwrap()
            .get("code"),
        Some(&JsonValue::Int(-32600))
    );
    assert_eq!(
        replies[3]
            .get("error")
            .unwrap()
            .as_object()
            .unwrap()
            .get("code"),
        Some(&JsonValue::Int(-32601))
    );
    assert_eq!(
        replies[4]
            .get("error")
            .unwrap()
            .as_object()
            .unwrap()
            .get("code"),
        Some(&JsonValue::Int(-32602))
    );
    assert_eq!(
        replies[5]
            .get("error")
            .unwrap()
            .as_object()
            .unwrap()
            .get("code"),
        Some(&JsonValue::Int(-32602))
    );
}

#[test]
fn mcp_discovery_and_check_recipe_tools() {
    let opts = McpOptions::default();

    let (err, doc) = run_one_tool("moonwater_doctor", "{}", &opts);
    assert!(!err);
    assert_eq!(doc.get("status").and_then(JsonValue::as_str), Some("ok"));
    assert_eq!(
        doc.get("scientificValidation").and_then(JsonValue::as_str),
        Some("not-provided")
    );

    let (err, all) = run_one_tool("moonwater_list_tools", "{}", &opts);
    assert!(!err);
    assert_eq!(all.get("count"), Some(&JsonValue::Int(TOOLS.len() as i64)));

    let (err, priv_tools) = run_one_tool(
        "moonwater_list_tools",
        r#"{"domain":"privacy","maturity":"released"}"#,
        &opts,
    );
    assert!(!err);
    assert_eq!(priv_tools.get("count"), Some(&JsonValue::Int(2)));
    let arr = priv_tools
        .get("tools")
        .and_then(JsonValue::as_array)
        .unwrap();
    let ids: Vec<Option<&str>> = arr
        .iter()
        .map(|entry| {
            entry
                .as_object()
                .and_then(|t| t.get("ref"))
                .and_then(JsonValue::as_object)
                .and_then(|r| r.get("id"))
                .and_then(JsonValue::as_str)
        })
        .collect();
    assert_eq!(
        ids,
        vec![Some("moonwater.bam-redact"), Some("moonwater.redact")]
    );

    let (err, desc) = run_one_tool(
        "moonwater_describe_tool",
        r#"{"tool":"moonwater.seq-stats@1.0.0"}"#,
        &opts,
    );
    assert!(!err);
    assert_eq!(
        desc.get("schemaVersion").and_then(JsonValue::as_str),
        Some("1")
    );

    let (err, unk) = run_one_tool(
        "moonwater_describe_tool",
        r#"{"tool":"moonwater.does-not-exist"}"#,
        &opts,
    );
    assert!(err);
    assert_eq!(
        unk.get("kind").and_then(JsonValue::as_str),
        Some("unknown_tool")
    );

    let recipe_str = compact_json(include_str!("../../../recipes/fastq-qc-bundle.json"));
    let (err, checked) = run_one_tool(
        "moonwater_check_recipe",
        &format!(r#"{{"recipe":{recipe_str}}}"#),
        &opts,
    );
    assert!(!err);
    assert_eq!(checked.get("ok"), Some(&JsonValue::Bool(true)));
    assert!(checked
        .get("recipeSha256")
        .and_then(JsonValue::as_str)
        .is_some_and(|s| s.len() == 64));
    let wp = checked
        .get("wavePlan")
        .and_then(JsonValue::as_object)
        .unwrap();
    assert!(wp.get("numWaves").is_some());
    assert_eq!(
        wp.get("steps").and_then(JsonValue::as_array).unwrap().len(),
        4
    );
    assert_eq!(
        wp.get("edges").and_then(JsonValue::as_array).unwrap().len(),
        3
    );

    // Incompatible port wiring rejected cleanly with isError: true.
    let bad_recipe = compact_json(
        r#"{
        "ref": {"id": "bad.recipe", "version": "1.0.0"},
        "steps": [
            {"id": "stats", "tool": {"id": "moonwater.seq-stats", "version": "1.0.0"}, "config": {"format": "fasta"}},
            {"id": "filter", "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"}, "config": {"format": "fasta", "lineWidth": 0, "maxLength": 100, "maxNBases": 0, "minLength": 0}}
        ],
        "edges": [{"fromStep": "stats", "fromPort": "stats", "toStep": "filter", "toPort": "sequences"}]
    }"#,
    );
    let (err, bad_res) = run_one_tool(
        "moonwater_check_recipe",
        &format!(r#"{{"recipe":{bad_recipe}}}"#),
        &opts,
    );
    assert!(err);
    assert_eq!(
        bad_res.get("kind").and_then(JsonValue::as_str),
        Some("incompatible_recipe")
    );
}

#[test]
fn mcp_run_tool_covers_stats_pair_swap_gzip_float_and_truncation() {
    let opts = McpOptions::default();

    // 1. seq-stats inline run + receipt round-trip
    let fasta = ">s1\nACGT\n";
    let (err, res) = run_one_tool(
        "moonwater_run_tool",
        &format!(
            r#"{{"config":{{"format":"fasta"}},"input_utf8":{},"tool":"moonwater.seq-stats@1.0.0"}}"#,
            json_escape_str(fasta)
        ),
        &opts,
    );
    assert!(!err);
    assert_eq!(
        res.get("scientificValidation").and_then(JsonValue::as_str),
        Some("not-provided")
    );
    assert_eq!(
        res.get("outputTruncatedInline"),
        Some(&JsonValue::Bool(false))
    );
    let out_utf8 = res.get("outputUtf8").and_then(JsonValue::as_str).unwrap();
    assert_eq!(
        out_utf8.trim(),
        r#"{"baseCounts":{"a":1,"c":1,"g":1,"n":0,"other":0,"t":1,"u":0},"calledBases":4,"emptyRecordCount":0,"gcBases":2,"l50":1,"maxLength":4,"minLength":4,"n50":4,"recordCount":1,"totalBases":4}"#
    );
    assert_eq!(
        res.get("outputSha256").and_then(JsonValue::as_str),
        Some(sha256_hex(out_utf8.as_bytes()).as_str())
    );
    let receipt_json = res.get("receipt").unwrap().to_canonical_string();
    let (err, ver) = run_one_tool(
        "moonwater_verify_receipt",
        &format!(
            r#"{{"input_utf8":{},"receipt":{receipt_json}}}"#,
            json_escape_str(fasta)
        ),
        &opts,
    );
    assert!(!err);
    assert_eq!(ver.get("verified"), Some(&JsonValue::Bool(true)));

    // 2. fastq-pair-check mate swap caught with zero raw PHI read-ID leakage
    let r1 = "@PATIENT_SECRET_R1/1\nACGT\n+\nIIII\n@PATIENT_SECRET_R2/1\nTGCA\n+\nIIII\n";
    let r2 = "@PATIENT_SECRET_R1/2\nTGCA\n+\nIIII\n@PATIENT_SECRET_SWAP/2\nACGT\n+\nIIII\n";
    let (err, pair_err) = run_one_tool(
        "moonwater_run_tool",
        &format!(
            r#"{{"config":{{"idMatching":"illumina","mismatchPolicy":"reject"}},"input_ports":{{"r1":{{"utf8":{}}},"r2":{{"utf8":{}}}}},"tool":"moonwater.fastq-pair-check@1.0.0"}}"#,
            json_escape_str(r1),
            json_escape_str(r2)
        ),
        &opts,
    );
    assert!(err);
    let serialized = JsonValue::Object(pair_err).to_canonical_string();
    assert!(!serialized.contains("PATIENT_SECRET_"));

    // 3. gzip-compressed input rejected without decompress, succeeds with decompress: "gzip"
    let gz_bytes = include_bytes!("../../gzip-decompress/fixtures/sample.fa.gz");
    let gz_b64 = encode_base64(gz_bytes);
    let (err, gz_rej) = run_one_tool(
        "moonwater_run_tool",
        &format!(
            r#"{{"config":{{"format":"fasta"}},"input_base64":"{gz_b64}","tool":"moonwater.seq-stats@1.0.0"}}"#
        ),
        &opts,
    );
    assert!(err);
    assert_eq!(
        gz_rej.get("kind").and_then(JsonValue::as_str),
        Some("compressed_input")
    );

    let (err, gz_ok) = run_one_tool(
        "moonwater_run_tool",
        &format!(
            r#"{{"config":{{"format":"fasta"}},"decompress":"gzip","input_base64":"{gz_b64}","tool":"moonwater.seq-stats@1.0.0"}}"#
        ),
        &opts,
    );
    assert!(!err);
    assert_eq!(
        gz_ok
            .get("outputUtf8")
            .and_then(JsonValue::as_str)
            .unwrap()
            .trim(),
        r#"{"baseCounts":{"a":4,"c":4,"g":4,"n":0,"other":0,"t":4,"u":0},"calledBases":16,"emptyRecordCount":0,"gcBases":8,"l50":1,"maxLength":8,"minLength":8,"n50":8,"recordCount":2,"totalBases":16}"#
    );
    let gz_receipt = gz_ok.get("receipt").unwrap().to_canonical_string();
    let (err, gz_ver) = run_one_tool(
        "moonwater_verify_receipt",
        &format!(r#"{{"input_base64":"{gz_b64}","receipt":{gz_receipt}}}"#),
        &opts,
    );
    assert!(!err);
    assert_eq!(gz_ver.get("verified"), Some(&JsonValue::Bool(true)));

    // 4. Float config value (`minMatch: 0.95`) preserved verbatim so tool validator emits invalid_config
    let (err, float_err) = run_one_tool(
        "moonwater_run_tool",
        r#"{"config":{"minMatch":0.95},"input_ports":{"chains":{"utf8":""},"intervals":{"utf8":""}},"tool":"moonwater.bed-liftover@1.0.0"}"#,
        &opts,
    );
    assert!(err);
    assert_eq!(
        float_err.get("kind").and_then(JsonValue::as_str),
        Some("invalid_config")
    );

    // 5. Inline truncation respects max_inline_bytes while preserving outputBytes and outputSha256
    let small_opts = McpOptions {
        max_inline_bytes: 16,
        ..McpOptions::default()
    };
    let (err, trunc) = run_one_tool(
        "moonwater_run_tool",
        &format!(
            r#"{{"config":{{"format":"fasta"}},"input_utf8":{},"tool":"moonwater.seq-stats@1.0.0"}}"#,
            json_escape_str(fasta)
        ),
        &small_opts,
    );
    assert!(!err);
    assert_eq!(
        trunc.get("outputTruncatedInline"),
        Some(&JsonValue::Bool(true))
    );
    assert!(!trunc.contains_key("outputUtf8"));
    assert_eq!(
        trunc.get("outputBytes"),
        Some(&JsonValue::Int(out_utf8.len() as i64))
    );
    assert_eq!(
        trunc.get("outputSha256").and_then(JsonValue::as_str),
        Some(sha256_hex(out_utf8.as_bytes()).as_str())
    );
}

#[test]
fn mcp_run_recipe_and_verify_receipt_single_and_multi_port() {
    let opts = McpOptions::default();

    // Single-input fan-out: fastq-qc-bundle
    let fastq_recipe = compact_json(include_str!("../../../recipes/fastq-qc-bundle.json"));
    let fastq_in = include_str!("../../seq-qual/fixtures/sample-phred33.fq");
    let (err, run_fq) = run_one_tool(
        "moonwater_run_recipe",
        &format!(
            r#"{{"input_utf8":{},"recipe":{fastq_recipe}}}"#,
            json_escape_str(fastq_in)
        ),
        &opts,
    );
    assert!(!err);
    assert_eq!(
        run_fq
            .get("scientificValidation")
            .and_then(JsonValue::as_str),
        Some("not-provided")
    );
    let fq_receipt = run_fq.get("receipt").unwrap().to_canonical_string();
    let (err, ver_fq) = run_one_tool(
        "moonwater_verify_receipt",
        &format!(
            r#"{{"input_utf8":{},"receipt":{fq_receipt},"recipe":{fastq_recipe}}}"#,
            json_escape_str(fastq_in)
        ),
        &opts,
    );
    assert!(!err);
    assert_eq!(ver_fq.get("verified"), Some(&JsonValue::Bool(true)));

    // Tampered input detected as receipt_mismatch
    let (err, bad_fq) = run_one_tool(
        "moonwater_verify_receipt",
        &format!(
            r#"{{"input_utf8":{},"receipt":{fq_receipt},"recipe":{fastq_recipe}}}"#,
            json_escape_str("@r1\nACGT\n+\nIIII\n")
        ),
        &opts,
    );
    assert!(err);
    assert_eq!(
        bad_fq.get("kind").and_then(JsonValue::as_str),
        Some("receipt_mismatch")
    );

    // Multi-port DAG: clinical-panel-vcf-qc
    let panel_recipe = compact_json(include_str!("../../../recipes/clinical-panel-vcf-qc.json"));
    let variants = include_str!("../../vcf-bed-intersect/fixtures/variants.vcf");
    let panel = include_str!("../../vcf-bed-intersect/fixtures/panel.bed");
    let (err, run_dag) = run_one_tool(
        "moonwater_run_recipe",
        &format!(
            r#"{{"input_ports":{{"panel":{{"utf8":{}}},"variants":{{"utf8":{}}}}},"recipe":{panel_recipe}}}"#,
            json_escape_str(panel),
            json_escape_str(variants)
        ),
        &opts,
    );
    assert!(!err);
    let dag_receipt = run_dag.get("receipt").unwrap().to_canonical_string();
    let (err, ver_dag) = run_one_tool(
        "moonwater_verify_receipt",
        &format!(
            r#"{{"input_ports":{{"panel":{{"utf8":{}}},"variants":{{"utf8":{}}}}},"receipt":{dag_receipt},"recipe":{panel_recipe}}}"#,
            json_escape_str(panel),
            json_escape_str(variants)
        ),
        &opts,
    );
    assert!(!err);
    assert_eq!(ver_dag.get("verified"), Some(&JsonValue::Bool(true)));

    let (err, bad_dag) = run_one_tool(
        "moonwater_verify_receipt",
        &format!(
            r#"{{"input_ports":{{"panel":{{"utf8":"chr1\t0\t1\n"}},"variants":{{"utf8":{}}}}},"receipt":{dag_receipt},"recipe":{panel_recipe}}}"#,
            json_escape_str(variants)
        ),
        &opts,
    );
    assert!(err);
    assert_eq!(
        bad_dag.get("kind").and_then(JsonValue::as_str),
        Some("receipt_mismatch")
    );
}

#[test]
fn mcp_redact_inline_and_read_only_guards() {
    let phi_fq = "@SECRET_PATIENT_NAME_12345/1\nACGTACGT\n+\nIIIIIIII\n";
    let ro_opts = McpOptions {
        root_dir: None,
        read_only: true,
        max_inline_bytes: 1_048_576,
    };

    let (err, red) = run_one_tool(
        "moonwater_redact_reproducer",
        &format!(
            r#"{{"format":"fastq","input_utf8":{},"seed":42}}"#,
            json_escape_str(phi_fq)
        ),
        &ro_opts,
    );
    assert!(!err);
    let red_out = red.get("outputUtf8").and_then(JsonValue::as_str).unwrap();
    assert!(!red_out.contains("SECRET_PATIENT_NAME_12345"));
    assert!(red_out.starts_with("@read_000001/1\n"));
    assert_eq!(
        red.get("scientificValidation").and_then(JsonValue::as_str),
        Some("not-provided")
    );

    let (err, ro_red) = run_one_tool(
        "moonwater_redact_reproducer",
        &format!(
            r#"{{"format":"fastq","input_utf8":{},"output_path":"out.fq"}}"#,
            json_escape_str(phi_fq)
        ),
        &ro_opts,
    );
    assert!(err);
    assert_eq!(
        ro_red.get("kind").and_then(JsonValue::as_str),
        Some("read_only_mode")
    );

    let (err, ro_vendor) = run_one_tool(
        "moonwater_vendor_tool",
        r#"{"out_dir":"vendored","tool":"moonwater.seq-detect@1.0.0"}"#,
        &ro_opts,
    );
    assert!(err);
    assert_eq!(
        ro_vendor.get("kind").and_then(JsonValue::as_str),
        Some("read_only_mode")
    );

    let (err, ro_compile) = run_one_tool(
        "moonwater_compile_recipe",
        &format!(
            r#"{{"out_dir":"compiled","recipe":{}}}"#,
            compact_json(include_str!("../../../recipes/filter-and-stats.json"))
        ),
        &ro_opts,
    );
    assert!(err);
    assert_eq!(
        ro_compile.get("kind").and_then(JsonValue::as_str),
        Some("read_only_mode")
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mcp_redact_sandbox_read_only_and_vendor() {
    let root = TempDir::new("root");
    let outside = TempDir::new("outside");
    let outside_file = outside.path().join("outside.vcf");
    fs::write(&outside_file, "##fileformat=VCFv4.2\n").unwrap();

    let inside_fq = root.path().join("phi.fq");
    let phi_fq = "@SECRET_PATIENT_NAME_12345/1\nACGTACGT\n+\nIIIIIIII\n";
    fs::write(&inside_fq, phi_fq).unwrap();

    let ro_opts = McpOptions {
        root_dir: Some(root.path().to_path_buf()),
        read_only: true,
        max_inline_bytes: 1_048_576,
    };

    // Inline redaction works even in --read-only mode
    let (err, red) = run_one_tool(
        "moonwater_redact_reproducer",
        &format!(
            r#"{{"format":"fastq","input_utf8":{},"seed":42}}"#,
            json_escape_str(phi_fq)
        ),
        &ro_opts,
    );
    assert!(!err);
    let red_out = red.get("outputUtf8").and_then(JsonValue::as_str).unwrap();
    assert!(!red_out.contains("SECRET_PATIENT_NAME_12345"));
    assert!(red_out.starts_with("@read_000001/1\n"));
    assert_eq!(
        red.get("scientificValidation").and_then(JsonValue::as_str),
        Some("not-provided")
    );

    // File writes blocked in --read-only mode
    let (err, ro_red) = run_one_tool(
        "moonwater_redact_reproducer",
        &format!(
            r#"{{"format":"fastq","input_utf8":{},"output_path":"out.fq"}}"#,
            json_escape_str(phi_fq)
        ),
        &ro_opts,
    );
    assert!(err);
    assert_eq!(
        ro_red.get("kind").and_then(JsonValue::as_str),
        Some("read_only_mode")
    );

    let (err, ro_vendor) = run_one_tool(
        "moonwater_vendor_tool",
        r#"{"out_dir":"vendored","tool":"moonwater.seq-detect@1.0.0"}"#,
        &ro_opts,
    );
    assert!(err);
    assert_eq!(
        ro_vendor.get("kind").and_then(JsonValue::as_str),
        Some("read_only_mode")
    );

    let (err, ro_compile) = run_one_tool(
        "moonwater_compile_recipe",
        &format!(
            r#"{{"out_dir":"compiled","recipe":{}}}"#,
            compact_json(include_str!("../../../recipes/filter-and-stats.json"))
        ),
        &ro_opts,
    );
    assert!(err);
    assert_eq!(
        ro_compile.get("kind").and_then(JsonValue::as_str),
        Some("read_only_mode")
    );

    let (err, ro_run) = run_one_tool(
        "moonwater_run_tool",
        r#"{"config":{"format":"fastq"},"input_path":"phi.fq","output_path":"out.json","tool":"moonwater.seq-stats@1.0.0"}"#,
        &ro_opts,
    );
    assert!(err);
    assert_eq!(
        ro_run.get("kind").and_then(JsonValue::as_str),
        Some("read_only_mode")
    );

    // Sandbox traversal rejected (`../outside.vcf`, absolute outside, non-existent `..`)
    let rw_opts = McpOptions {
        root_dir: Some(root.path().to_path_buf()),
        read_only: false,
        max_inline_bytes: 1_048_576,
    };
    for bad_path in [
        "../outside.vcf".to_string(),
        outside_file.to_str().unwrap().to_string(),
        "sub/../../outside.vcf".to_string(),
    ] {
        let (err, sb_err) = run_one_tool(
            "moonwater_run_tool",
            &format!(
                r#"{{"config":{{"format":"fasta"}},"input_path":{},"tool":"moonwater.seq-stats@1.0.0"}}"#,
                json_escape_str(&bad_path)
            ),
            &rw_opts,
        );
        assert!(err, "expected sandbox rejection for `{bad_path}`");
        assert_eq!(
            sb_err.get("kind").and_then(JsonValue::as_str),
            Some("sandbox_violation")
        );
    }

    #[cfg(unix)]
    {
        let link_path = root.path().join("escape_link.vcf");
        std::os::unix::fs::symlink(&outside_file, &link_path).expect("create symlink");
        let (err, sym_err) = run_one_tool(
            "moonwater_run_tool",
            r#"{"config":{"format":"fasta"},"input_path":"escape_link.vcf","tool":"moonwater.seq-stats@1.0.0"}"#,
            &rw_opts,
        );
        assert!(err, "expected sandbox rejection for symlink escape");
        assert_eq!(
            sym_err.get("kind").and_then(JsonValue::as_str),
            Some("sandbox_violation")
        );
    }

    // Vendor inside sandbox succeeds once, refuses overwrite without force
    let (err, vres) = run_one_tool(
        "moonwater_vendor_tool",
        r#"{"out_dir":"vendored","tool":"moonwater.seq-detect@1.0.0"}"#,
        &rw_opts,
    );
    assert!(!err);
    assert!(root.path().join("vendored/seq_detect.rs").is_file());
    assert_eq!(
        vres.get("scientificValidation").and_then(JsonValue::as_str),
        Some("not-provided")
    );
    let (err, vdup) = run_one_tool(
        "moonwater_vendor_tool",
        r#"{"out_dir":"vendored","tool":"moonwater.seq-detect@1.0.0"}"#,
        &rw_opts,
    );
    assert!(err);
    assert_eq!(
        vdup.get("kind").and_then(JsonValue::as_str),
        Some("file_exists")
    );

    // Output + receipt written inside sandbox and verified
    let (err, saved) = run_one_tool(
        "moonwater_run_tool",
        r#"{"config":{"format":"fastq"},"input_path":"phi.fq","output_path":"stats.json","receipt_path":"stats.receipt.json","tool":"moonwater.seq-stats@1.0.0"}"#,
        &rw_opts,
    );
    assert!(!err);
    assert!(root.path().join("stats.json").is_file());
    assert!(root.path().join("stats.receipt.json").is_file());
    assert!(saved.contains_key("receipt"));
    let (err, ver_file) = run_one_tool(
        "moonwater_verify_receipt",
        r#"{"input_path":"phi.fq","output_path":"stats.json","receipt_path":"stats.receipt.json"}"#,
        &rw_opts,
    );
    assert!(!err);
    assert_eq!(ver_file.get("outputMatch"), Some(&JsonValue::Bool(true)));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mcp_compile_recipe_emit_only() {
    let root = TempDir::new("compile");
    let opts = McpOptions {
        root_dir: Some(root.path().to_path_buf()),
        read_only: false,
        max_inline_bytes: 1_048_576,
    };
    let recipe_str = compact_json(include_str!("../../../recipes/filter-and-stats.json"));
    let (err, res) = run_one_tool(
        "moonwater_compile_recipe",
        &format!(r#"{{"emit_only":true,"out_dir":"compiled","recipe":{recipe_str}}}"#),
        &opts,
    );
    assert!(!err, "compile_recipe failed: {:?}", res);
    assert_eq!(res.get("emitOnly"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        res.get("scientificValidation").and_then(JsonValue::as_str),
        Some("not-provided")
    );
    assert!(res
        .get("recipeSha256")
        .and_then(JsonValue::as_str)
        .is_some_and(|s| s.len() == 64));
    assert!(root.path().join("compiled/Cargo.toml").is_file());

    // Default emits fused workspace with fusionPlan metadata.
    let fp = res
        .get("manifest")
        .and_then(JsonValue::as_object)
        .and_then(|m| m.get("fusionPlan"))
        .and_then(JsonValue::as_object)
        .expect("manifest.fusionPlan must be present by default (fuse=true)");
    assert_eq!(fp.get("fusedKernelCount"), Some(&JsonValue::Int(1)));

    // Opt-out `fuse: false` omits fusionPlan metadata.
    let (err_u, res_u) = run_one_tool(
        "moonwater_compile_recipe",
        &format!(
            r#"{{"emit_only":true,"fuse":false,"out_dir":"compiled-unfused","recipe":{recipe_str}}}"#
        ),
        &opts,
    );
    assert!(!err_u, "compile_recipe fuse=false failed: {:?}", res_u);
    assert!(
        res_u
            .get("manifest")
            .and_then(JsonValue::as_object)
            .and_then(|m| m.get("fusionPlan"))
            .is_none(),
        "manifest.fusionPlan must be absent when fuse=false"
    );
    assert!(root.path().join("compiled-unfused/Cargo.toml").is_file());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mcp_stdio_subprocess_read_only_smoke() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = Command::new(env!("CARGO_BIN_EXE_moonwater"))
        .args(["mcp", "--read-only"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn moonwater mcp");

    {
        let mut stdin = child.stdin.take().expect("stdin pipe");
        writeln!(
            stdin,
            r#"{{"id":1,"jsonrpc":"2.0","method":"initialize","params":{{"protocolVersion":"2025-03-26"}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        writeln!(stdin, r#"{{"id":2,"jsonrpc":"2.0","method":"ping"}}"#).unwrap();
        writeln!(
            stdin,
            r#"{{"id":3,"jsonrpc":"2.0","method":"tools/call","params":{{"arguments":{{}},"name":"moonwater_doctor"}}}}"#
        )
        .unwrap();
        stdin.flush().unwrap();
    }

    let output = child.wait_with_output().expect("wait moonwater mcp");
    assert!(
        output.status.success(),
        "expected exit 0, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "unexpected stderr noise: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).expect("stdout utf-8");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 3, "expected 3 JSON-RPC replies: {stdout:?}");
    let r1 = parse_json(lines[0]).unwrap();
    assert_eq!(r1.as_object().unwrap().get("id"), Some(&JsonValue::Int(1)));
    let r2 = parse_json(lines[1]).unwrap();
    assert_eq!(r2.as_object().unwrap().get("id"), Some(&JsonValue::Int(2)));
    let r3 = parse_json(lines[2]).unwrap();
    let r3_res = r3
        .as_object()
        .unwrap()
        .get("result")
        .unwrap()
        .as_object()
        .unwrap();
    assert_eq!(r3_res.get("isError"), Some(&JsonValue::Bool(false)));
    assert_eq!(
        r3_res
            .get("structuredContent")
            .unwrap()
            .as_object()
            .unwrap()
            .get("status")
            .and_then(JsonValue::as_str),
        Some("ok")
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn variadic_tool_and_named_output_recipe_roundtrip_and_cli_verify() {
    let tmp = TempDir::new("variadic-named");
    let root_dir = tmp.path();
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let b1_src = repo_root.join("crates/bam-cat/fixtures/dorado_batch1.bam");
    let b2_src = repo_root.join("crates/bam-cat/fixtures/dorado_batch2.bam");
    let expected_bam = fs::read(repo_root.join("crates/bam-cat/fixtures/dorado_expected.bam"))
        .expect("read dorado_expected.bam");
    let recipe_text = fs::read_to_string(repo_root.join("recipes/bam-cat-and-index.json"))
        .expect("read bam-cat-and-index.json");

    fs::copy(&b1_src, root_dir.join("b1.bam")).unwrap();
    fs::copy(&b2_src, root_dir.join("b2.bam")).unwrap();
    fs::write(root_dir.join("bam-cat-and-index.json"), &recipe_text).unwrap();

    let rw_opts = McpOptions {
        root_dir: Some(root_dir.to_path_buf()),
        read_only: false,
        max_inline_bytes: 64 * 1024,
    };
    let ro_opts = McpOptions {
        root_dir: Some(root_dir.to_path_buf()),
        read_only: true,
        max_inline_bytes: 64 * 1024,
    };

    // 1. Variadic tool execution: moonwater.bam-cat with array input_ports.
    let (is_err, cat_res) = run_one_tool(
        "moonwater_run_tool",
        r#"{"config":{"compressionLevel":6,"headerPolicy":"strict","requireBgzfEof":false,"verifyBlocks":false},"input_ports":{"alignments":["b1.bam","b2.bam"]},"output_path":"cat.bam","receipt_path":"cat.receipt.json","tool":"moonwater.bam-cat@1.0.0"}"#,
        &rw_opts,
    );
    assert!(!is_err, "bam-cat failed: {cat_res:?}");
    let cat_bytes = fs::read(root_dir.join("cat.bam")).unwrap();
    assert_eq!(cat_bytes, expected_bam);
    assert_eq!(
        cat_res.get("outputSha256").and_then(JsonValue::as_str),
        Some(sha256_hex(&expected_bam).as_str())
    );

    // Verify variadic tool receipt via MCP and via CLI.
    let (is_err, vcat) = run_one_tool(
        "moonwater_verify_receipt",
        r#"{"input_ports":{"alignments":["b1.bam","b2.bam"]},"output_path":"cat.bam","receipt_path":"cat.receipt.json"}"#,
        &ro_opts,
    );
    assert!(!is_err, "MCP verify-receipt bam-cat failed: {vcat:?}");
    assert_eq!(vcat.get("verified"), Some(&JsonValue::Bool(true)));
    assert_eq!(vcat.get("outputMatch"), Some(&JsonValue::Bool(true)));

    let cli_bin = PathBuf::from(env!("CARGO_BIN_EXE_moonwater"));
    let cli_vcat = std::process::Command::new(&cli_bin)
        .args([
            "verify-receipt",
            root_dir.join("cat.receipt.json").to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", root_dir.join("b1.bam").display()),
            "--input-port",
            &format!("alignments={}", root_dir.join("b2.bam").display()),
            "--output",
            root_dir.join("cat.bam").to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run moonwater verify-receipt");
    assert!(
        cli_vcat.status.success(),
        "CLI verify-receipt bam-cat failed: {}",
        String::from_utf8_lossy(&cli_vcat.stderr)
    );

    // 2. Named-output variadic recipe: recipes/bam-cat-and-index.json
    let (is_err, bad_out) = run_one_tool(
        "moonwater_run_recipe",
        r#"{"input_ports":{"alignments":["b1.bam","b2.bam"]},"output_path":"bad.bam","recipe_path":"bam-cat-and-index.json"}"#,
        &rw_opts,
    );
    assert!(is_err, "expected output_path rejection: {bad_out:?}");
    assert_eq!(bad_out.get("exitCode"), Some(&JsonValue::Int(3)));

    let (is_err, rec_res) = run_one_tool(
        "moonwater_run_recipe",
        r#"{"input_ports":{"alignments":["b1.bam","b2.bam"]},"output_ports":{"alignments":"merged.bam","index":"merged.bam.bai"},"receipt_path":"recipe.receipt.json","recipe_path":"bam-cat-and-index.json"}"#,
        &rw_opts,
    );
    assert!(!is_err, "bam-cat-and-index failed: {rec_res:?}");
    let merged_bytes = fs::read(root_dir.join("merged.bam")).unwrap();
    let bai_bytes = fs::read(root_dir.join("merged.bam.bai")).unwrap();
    assert_eq!(merged_bytes, expected_bam);
    assert!(bai_bytes.starts_with(b"BAI\x01"));
    let outputs_obj = rec_res
        .get("outputs")
        .and_then(JsonValue::as_object)
        .expect("outputs object");
    assert_eq!(
        outputs_obj
            .get("alignments")
            .and_then(JsonValue::as_object)
            .and_then(|o| o.get("outputSha256"))
            .and_then(JsonValue::as_str),
        Some(sha256_hex(&merged_bytes).as_str())
    );
    assert_eq!(
        outputs_obj
            .get("index")
            .and_then(JsonValue::as_object)
            .and_then(|o| o.get("outputSha256"))
            .and_then(JsonValue::as_str),
        Some(sha256_hex(&bai_bytes).as_str())
    );

    // Read-only in-memory execution omitting output_ports.
    let (is_err, ro_res) = run_one_tool(
        "moonwater_run_recipe",
        r#"{"input_ports":{"alignments":["b1.bam","b2.bam"]},"recipe_path":"bam-cat-and-index.json"}"#,
        &ro_opts,
    );
    assert!(!is_err, "read-only bam-cat-and-index failed: {ro_res:?}");
    assert_eq!(
        ro_res
            .get("outputs")
            .and_then(JsonValue::as_object)
            .and_then(|o| o.get("index"))
            .and_then(JsonValue::as_object)
            .and_then(|o| o.get("outputSha256"))
            .and_then(JsonValue::as_str),
        Some(sha256_hex(&bai_bytes).as_str())
    );

    // Verify named-output recipe receipt via MCP and via CLI.
    let (is_err, vrec) = run_one_tool(
        "moonwater_verify_receipt",
        r#"{"input_ports":{"alignments":["b1.bam","b2.bam"]},"output_ports":{"alignments":"merged.bam","index":"merged.bam.bai"},"receipt_path":"recipe.receipt.json","recipe_path":"bam-cat-and-index.json"}"#,
        &ro_opts,
    );
    assert!(!is_err, "MCP verify-receipt recipe failed: {vrec:?}");
    assert_eq!(vrec.get("verified"), Some(&JsonValue::Bool(true)));
    assert_eq!(vrec.get("outputMatch"), Some(&JsonValue::Bool(true)));

    let cli_vrec = std::process::Command::new(&cli_bin)
        .args([
            "verify-receipt",
            root_dir.join("recipe.receipt.json").to_str().unwrap(),
            "--recipe",
            root_dir.join("bam-cat-and-index.json").to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", root_dir.join("b1.bam").display()),
            "--input-port",
            &format!("alignments={}", root_dir.join("b2.bam").display()),
            "--output-port",
            &format!("alignments={}", root_dir.join("merged.bam").display()),
            "--output-port",
            &format!("index={}", root_dir.join("merged.bam.bai").display()),
            "--json",
        ])
        .output()
        .expect("run moonwater verify-receipt recipe");
    assert!(
        cli_vrec.status.success(),
        "CLI verify-receipt recipe failed: {}",
        String::from_utf8_lossy(&cli_vrec.stderr)
    );
}
