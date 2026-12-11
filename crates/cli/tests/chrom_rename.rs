//! Native CLI integration tests for `moonwater.chrom-rename` v0.1.0 and
//! Decision 4A format-resolved semantic port typing in `check-recipe` / `run-recipe`.

#![cfg(not(target_arch = "wasm32"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "moonwater-cli-chrom-rename-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn run_and_subcommand_match_all_format_goldens_with_gzip_and_receipt() {
    let root = repo_root();
    let fx = root.join("crates/chrom-rename/fixtures");
    let aliases = fx.join("aliases.tsv");

    // 1. `moonwater run moonwater.chrom-rename` across all 4 formats.
    let cases = [
        (
            "sample-mapped.bed",
            "expected-bed-reject.bed",
            r#"{"format":"bed","unmappedPolicy":"reject"}"#,
        ),
        (
            "sample-unmapped.bed",
            "expected-bed-keep.bed",
            r#"{"format":"bed","unmappedPolicy":"keep"}"#,
        ),
        (
            "sample-unmapped.bed",
            "expected-bed-drop.bed",
            r#"{"format":"bed","unmappedPolicy":"drop"}"#,
        ),
        (
            "sample.vcf",
            "expected-vcf-reject.vcf",
            r#"{"format":"vcf","unmappedPolicy":"reject"}"#,
        ),
        (
            "sample.vcf",
            "expected-vcf-drop.vcf",
            r#"{"format":"vcf","unmappedPolicy":"drop"}"#,
        ),
        (
            "sample.gff3",
            "expected-gff-keep.gff3",
            r#"{"format":"gff","unmappedPolicy":"keep"}"#,
        ),
        (
            "sample.gff3",
            "expected-gff-drop.gff3",
            r#"{"format":"gff","unmappedPolicy":"drop"}"#,
        ),
        (
            "sample.fa.fai",
            "expected-chrom-sizes.fa.fai",
            r#"{"format":"chrom_sizes","unmappedPolicy":"reject"}"#,
        ),
    ];

    for (in_file, exp_file, cfg) in cases {
        let in_path = fx.join(in_file);
        let expected = std::fs::read(fx.join(exp_file)).unwrap();
        let out = moonwater_bin()
            .args([
                "run",
                "moonwater.chrom-rename",
                "--config",
                cfg,
                "--input-port",
                &format!("input={}", in_path.display()),
                "--input-port",
                &format!("aliases={}", aliases.display()),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "run failed for {in_file} ({cfg}): {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, expected, "mismatch for {in_file} ({cfg})");
    }

    // 2. `moonwater chrom-rename` subcommand with `--decompress gzip`, `--output`, and `--receipt`.
    let tmp = TempDir::new("subcommand");
    let gz_vcf = tmp.path().join("sample.vcf.gz");
    let compress = moonwater_bin()
        .args([
            "run",
            "moonwater.bgzf-compress",
            "--config",
            "{}",
            "--input",
            fx.join("sample.vcf").to_str().unwrap(),
            "--output",
            gz_vcf.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        compress.status.success(),
        "{}",
        String::from_utf8_lossy(&compress.stderr)
    );

    let out_vcf = tmp.path().join("renamed.vcf");
    let receipt_path = tmp.path().join("chrom-rename.receipt.json");
    let sub = moonwater_bin()
        .args([
            "chrom-rename",
            "--format",
            "vcf",
            "--unmapped-policy",
            "drop",
            "--input",
            gz_vcf.to_str().unwrap(),
            "--aliases",
            aliases.to_str().unwrap(),
            "--decompress",
            "gzip",
            "--output",
            out_vcf.to_str().unwrap(),
            "--receipt",
            receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        sub.status.success(),
        "subcommand failed: {}",
        String::from_utf8_lossy(&sub.stderr)
    );
    assert_eq!(
        std::fs::read(&out_vcf).unwrap(),
        std::fs::read(fx.join("expected-vcf-drop.vcf")).unwrap()
    );

    // Offline verify-receipt confirms gzip input digest + renamed output digest.
    let verify = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--input-port",
            &format!("input={}", gz_vcf.display()),
            "--input-port",
            &format!("aliases={}", aliases.display()),
            "--output",
            out_vcf.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "verify-receipt failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let report = parse_json(std::str::from_utf8(&verify.stdout).unwrap()).unwrap();
    assert_eq!(
        report.as_object().and_then(|o| o.get("verified")),
        Some(&JsonValue::Bool(true))
    );
}

#[test]
fn chrom_rename_errors_fail_closed_with_zero_stdout_and_adr0010_fields() {
    let fx = repo_root().join("crates/chrom-rename/fixtures");
    let aliases = fx.join("aliases.tsv");

    // 1. Missing required format -> exit 3, invalid_config.
    let missing_fmt = moonwater_bin()
        .args([
            "run",
            "moonwater.chrom-rename",
            "--config",
            "{}",
            "--input-port",
            &format!("input={}", fx.join("sample-mapped.bed").display()),
            "--input-port",
            &format!("aliases={}", aliases.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(missing_fmt.status.code(), Some(3));
    assert!(missing_fmt.stdout.is_empty());
    let err = parse_json(std::str::from_utf8(&missing_fmt.stderr).unwrap()).unwrap();
    assert_eq!(
        err.as_object()
            .and_then(|o| o.get("kind"))
            .and_then(JsonValue::as_str),
        Some("invalid_config")
    );

    // 2. Unmapped contig under reject -> exit 2, unmapped_chrom, 0 stdout bytes, hint present.
    let unmapped = moonwater_bin()
        .args([
            "chrom-rename",
            "--format",
            "bed",
            "--unmapped-policy",
            "reject",
            "--input",
            fx.join("sample-unmapped.bed").to_str().unwrap(),
            "--aliases",
            aliases.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(unmapped.status.code(), Some(2));
    assert!(unmapped.stdout.is_empty());
    let err = parse_json(std::str::from_utf8(&unmapped.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(
        obj.get("kind").and_then(JsonValue::as_str),
        Some("unmapped_chrom")
    );
    assert_eq!(
        obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.chrom-rename")
    );
    assert_eq!(obj.get("port").and_then(JsonValue::as_str), Some("input"));
    assert!(obj.get("hint").and_then(JsonValue::as_str).is_some());

    // 3. Duplicate output contig in chrom_sizes -> exit 2, duplicate_output_chrom, 0 stdout bytes.
    let dup_out = moonwater_bin()
        .args([
            "chrom-rename",
            "--format",
            "chrom_sizes",
            "--input",
            fx.join("chrom-sizes-collision.tsv").to_str().unwrap(),
            "--aliases",
            aliases.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(dup_out.status.code(), Some(2));
    assert!(dup_out.stdout.is_empty());
    let err = parse_json(std::str::from_utf8(&dup_out.stderr).unwrap()).unwrap();
    assert_eq!(
        err.as_object()
            .and_then(|o| o.get("kind"))
            .and_then(JsonValue::as_str),
        Some("duplicate_output_chrom")
    );

    // 4. Duplicate alias key -> exit 2, duplicate_alias_key, port=aliases, 0 stdout bytes.
    let dup_alias = moonwater_bin()
        .args([
            "chrom-rename",
            "--format",
            "bed",
            "--input",
            fx.join("sample-mapped.bed").to_str().unwrap(),
            "--aliases",
            fx.join("aliases-duplicate.tsv").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(dup_alias.status.code(), Some(2));
    assert!(dup_alias.stdout.is_empty());
    let err = parse_json(std::str::from_utf8(&dup_alias.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(
        obj.get("kind").and_then(JsonValue::as_str),
        Some("duplicate_alias_key")
    );
    assert_eq!(obj.get("port").and_then(JsonValue::as_str), Some("aliases"));
}

#[test]
fn decision_4a_check_recipe_and_run_recipe_resolve_format_typed_dags() {
    let tmp = TempDir::new("decision4a");
    let fx = repo_root().join("crates/chrom-rename/fixtures");
    let aliases = fx.join("aliases.tsv");

    // 1. Compatible multi-port DAG: chrom-rename (format="bed") -> bed-map.targets
    let bed_map_recipe = tmp.path().join("rename-bed-map.json");
    std::fs::write(
        &bed_map_recipe,
        r#"{
  "ref": { "id": "moonwater.test-rename-bed-map", "version": "0.1.0" },
  "inputs": [
    { "name": "raw_targets", "toStep": "rename", "toPort": "input" },
    { "name": "aliases", "toStep": "rename", "toPort": "aliases" },
    { "name": "values", "toStep": "map", "toPort": "values" }
  ],
  "steps": [
    {
      "id": "rename",
      "tool": { "id": "moonwater.chrom-rename", "version": "0.1.0" },
      "config": { "format": "bed", "unmappedPolicy": "reject" }
    },
    {
      "id": "map",
      "tool": { "id": "moonwater.bed-map", "version": "0.1.0" },
      "config": { "operation": "mean", "valueColumn": 4, "chromMismatchPolicy": "reject" }
    }
  ],
  "edges": [
    { "fromStep": "rename", "fromPort": "renamed", "toStep": "map", "toPort": "targets" }
  ],
  "scientificValidation": "not-provided"
}"#,
    )
    .unwrap();

    let check_ok = moonwater_bin()
        .args(["check-recipe", bed_map_recipe.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        check_ok.status.success(),
        "check-recipe failed: {}",
        String::from_utf8_lossy(&check_ok.stderr)
    );
    let check_json = parse_json(std::str::from_utf8(&check_ok.stdout).unwrap()).unwrap();
    assert_eq!(
        check_json
            .as_object()
            .and_then(|o| o.get("composition"))
            .and_then(JsonValue::as_str),
        Some("compatible")
    );

    // Execute end-to-end: RefSeq targets -> UCSC chr1/chrM -> mapped against UCSC values!
    let values_bed = tmp.path().join("values.bed");
    std::fs::write(
        &values_bed,
        "chr1\t15\t20\t0.25\nchr1\t30\t35\t0.75\nchrM\t5\t10\t1.0\n",
    )
    .unwrap();
    let run_ok = moonwater_bin()
        .args([
            "run-recipe",
            bed_map_recipe.to_str().unwrap(),
            "--input-port",
            &format!("raw_targets={}", fx.join("sample-mapped.bed").display()),
            "--input-port",
            &format!("aliases={}", aliases.display()),
            "--input-port",
            &format!("values={}", values_bed.display()),
        ])
        .output()
        .unwrap();
    assert!(
        run_ok.status.success(),
        "run-recipe failed: {}",
        String::from_utf8_lossy(&run_ok.stderr)
    );
    assert_eq!(
        String::from_utf8(run_ok.stdout).unwrap(),
        "chr1\t10\t50\tgeneA\t100\t+\t0.500000\nchr2\t100\t250\tgeneB\t200\t-\t.\nchrM\t0\t20\tgeneM\t50\t+\t1.000000\n"
    );

    // 2. Compatible VCF, GFF, and chrom_sizes recipes pass check-recipe AND run-recipe.
    let vcf_recipe = tmp.path().join("rename-vcf-filter.json");
    std::fs::write(
        &vcf_recipe,
        r#"{
  "ref": { "id": "moonwater.test-rename-vcf", "version": "0.1.0" },
  "inputs": [
    { "name": "vcf", "toStep": "rename", "toPort": "input" },
    { "name": "aliases", "toStep": "rename", "toPort": "aliases" }
  ],
  "steps": [
    {
      "id": "rename",
      "tool": { "id": "moonwater.chrom-rename", "version": "0.1.0" },
      "config": { "format": "vcf", "unmappedPolicy": "drop" }
    },
    {
      "id": "flt",
      "tool": { "id": "moonwater.vcf-filter", "version": "0.1.0" },
      "config": { "biallelicOnly": false, "chrom": "chr1", "minQual": 0, "missingQualPolicy": "keep", "passOnly": true, "variantType": "all" }
    }
  ],
  "edges": [
    { "fromStep": "rename", "fromPort": "renamed", "toStep": "flt", "toPort": "variants" }
  ],
  "scientificValidation": "not-provided"
}"#,
    )
    .unwrap();
    assert!(moonwater_bin()
        .args(["check-recipe", vcf_recipe.to_str().unwrap(), "--json"])
        .output()
        .unwrap()
        .status
        .success());
    let run_vcf = moonwater_bin()
        .args([
            "run-recipe",
            vcf_recipe.to_str().unwrap(),
            "--input-port",
            &format!("vcf={}", fx.join("sample.vcf").display()),
            "--input-port",
            &format!("aliases={}", aliases.display()),
        ])
        .output()
        .unwrap();
    assert!(run_vcf.status.success());
    let vcf_out = String::from_utf8(run_vcf.stdout).unwrap();
    assert!(vcf_out.contains("##contig=<ID=chr1,length=248956422,assembly=GRCh38>"));
    assert!(vcf_out.contains("chr1\t105\trs1\tA\tG\t50\tPASS"));
    assert!(!vcf_out.contains("chrM\t42"));

    let gff_recipe = tmp.path().join("rename-gff-to-bed.json");
    std::fs::write(
        &gff_recipe,
        r#"{
  "ref": { "id": "moonwater.test-rename-gff", "version": "0.1.0" },
  "inputs": [
    { "name": "gff", "toStep": "rename", "toPort": "input" },
    { "name": "aliases", "toStep": "rename", "toPort": "aliases" }
  ],
  "steps": [
    {
      "id": "rename",
      "tool": { "id": "moonwater.chrom-rename", "version": "0.1.0" },
      "config": { "format": "gff", "unmappedPolicy": "drop" }
    },
    {
      "id": "to_bed",
      "tool": { "id": "moonwater.gff-to-bed", "version": "0.1.0" },
      "config": { "bedColumns": 3, "featureType": "", "format": "gff3", "nameAttribute": "ID" }
    }
  ],
  "edges": [
    { "fromStep": "rename", "fromPort": "renamed", "toStep": "to_bed", "toPort": "annotations" }
  ],
  "scientificValidation": "not-provided"
}"#,
    )
    .unwrap();
    let run_gff = moonwater_bin()
        .args([
            "run-recipe",
            gff_recipe.to_str().unwrap(),
            "--input-port",
            &format!("gff={}", fx.join("sample.gff3").display()),
            "--input-port",
            &format!("aliases={}", aliases.display()),
        ])
        .output()
        .unwrap();
    assert!(
        run_gff.status.success(),
        "{}",
        String::from_utf8_lossy(&run_gff.stderr)
    );
    assert_eq!(
        String::from_utf8(run_gff.stdout).unwrap(),
        "chr1\t9\t50\nchrM\t99\t200\n"
    );

    let sizes_recipe = tmp.path().join("rename-sizes-windows.json");
    std::fs::write(
        &sizes_recipe,
        r#"{
  "ref": { "id": "moonwater.test-rename-sizes", "version": "0.1.0" },
  "inputs": [
    { "name": "fai", "toStep": "rename", "toPort": "input" },
    { "name": "aliases", "toStep": "rename", "toPort": "aliases" }
  ],
  "steps": [
    {
      "id": "rename",
      "tool": { "id": "moonwater.chrom-rename", "version": "0.1.0" },
      "config": { "format": "chrom_sizes", "unmappedPolicy": "reject" }
    },
    {
      "id": "win",
      "tool": { "id": "moonwater.bed-windows", "version": "0.1.0" },
      "config": { "windowSize": 10000 }
    }
  ],
  "edges": [
    { "fromStep": "rename", "fromPort": "renamed", "toStep": "win", "toPort": "genome" }
  ],
  "scientificValidation": "not-provided"
}"#,
    )
    .unwrap();
    assert!(moonwater_bin()
        .args(["check-recipe", sizes_recipe.to_str().unwrap(), "--json"])
        .output()
        .unwrap()
        .status
        .success());

    // 3. Incompatible recipe: chrom-rename (format="vcf") -> bed-map.targets MUST fail closed!
    let bad_recipe = tmp.path().join("bad-vcf-to-bed-map.json");
    std::fs::write(
        &bad_recipe,
        r#"{
  "ref": { "id": "moonwater.test-bad-vcf-bed", "version": "0.1.0" },
  "inputs": [
    { "name": "raw", "toStep": "rename", "toPort": "input" },
    { "name": "aliases", "toStep": "rename", "toPort": "aliases" },
    { "name": "values", "toStep": "map", "toPort": "values" }
  ],
  "steps": [
    {
      "id": "rename",
      "tool": { "id": "moonwater.chrom-rename", "version": "0.1.0" },
      "config": { "format": "vcf", "unmappedPolicy": "reject" }
    },
    {
      "id": "map",
      "tool": { "id": "moonwater.bed-map", "version": "0.1.0" },
      "config": { "operation": "mean", "valueColumn": 4 }
    }
  ],
  "edges": [
    { "fromStep": "rename", "fromPort": "renamed", "toStep": "map", "toPort": "targets" }
  ],
  "scientificValidation": "not-provided"
}"#,
    )
    .unwrap();
    let check_bad = moonwater_bin()
        .args(["check-recipe", bad_recipe.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(check_bad.status.code(), Some(3));
    let bad_err = parse_json(std::str::from_utf8(&check_bad.stderr).unwrap()).unwrap();
    assert_eq!(
        bad_err
            .as_object()
            .and_then(|o| o.get("kind"))
            .and_then(JsonValue::as_str),
        Some("incompatible_recipe")
    );
    let msg = bad_err
        .as_object()
        .and_then(|o| o.get("message"))
        .and_then(JsonValue::as_str)
        .unwrap();
    assert!(msg.contains("semantic.variants.plain-text-vcf4"));
    assert!(msg.contains("semantic.intervals.plain-text-bed3"));

    // 4. Incompatible incoming edge: vcf-filter -> chrom-rename (format="bed").input fails closed!
    let bad_in = tmp.path().join("bad-vcf-into-bed-rename.json");
    std::fs::write(
        &bad_in,
        r#"{
  "ref": { "id": "moonwater.test-bad-in", "version": "0.1.0" },
  "inputs": [
    { "name": "vcf", "toStep": "flt", "toPort": "variants" },
    { "name": "aliases", "toStep": "rename", "toPort": "aliases" }
  ],
  "steps": [
    {
      "id": "flt",
      "tool": { "id": "moonwater.vcf-filter", "version": "0.1.0" },
      "config": { "biallelicOnly": false, "chrom": "", "minQual": 0, "missingQualPolicy": "keep", "passOnly": true, "variantType": "all" }
    },
    {
      "id": "rename",
      "tool": { "id": "moonwater.chrom-rename", "version": "0.1.0" },
      "config": { "format": "bed" }
    }
  ],
  "edges": [
    { "fromStep": "flt", "fromPort": "filtered", "toStep": "rename", "toPort": "input" }
  ],
  "scientificValidation": "not-provided"
}"#,
    )
    .unwrap();
    let check_bad_in = moonwater_bin()
        .args(["check-recipe", bad_in.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(check_bad_in.status.code(), Some(3));
    let bad_in_err = parse_json(std::str::from_utf8(&check_bad_in.stderr).unwrap()).unwrap();
    assert_eq!(
        bad_in_err
            .as_object()
            .and_then(|o| o.get("kind"))
            .and_then(JsonValue::as_str),
        Some("incompatible_recipe")
    );
}

#[test]
fn vendor_and_copy_chrom_rename_emit_standalone_zero_dep_source() {
    let tmp = TempDir::new("vendor");
    let vendor_dir = tmp.path().join("vendored");
    let v = moonwater_bin()
        .args([
            "vendor",
            "moonwater.chrom-rename",
            "--out",
            vendor_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        v.status.success(),
        "vendor failed: {}",
        String::from_utf8_lossy(&v.stderr)
    );
    let parsed = parse_json(std::str::from_utf8(&v.stdout).unwrap()).unwrap();
    assert_eq!(
        parsed
            .as_object()
            .and_then(|o| o.get("layout"))
            .and_then(JsonValue::as_str),
        Some("single-file")
    );
    let vendored_rs = vendor_dir.join("chrom_rename.rs");
    assert!(vendored_rs.is_file());
    assert!(vendor_dir.join("README.md").is_file());

    // Standalone rustc compile check confirms zero dependencies.
    let rlib_out = tmp.path().join("libchrom_rename.rlib");
    let rustc = Command::new("rustc")
        .args([
            "--edition",
            "2021",
            "--crate-type",
            "lib",
            vendored_rs.to_str().unwrap(),
            "-o",
            rlib_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        rustc.status.success(),
        "standalone rustc failed: {}",
        String::from_utf8_lossy(&rustc.stderr)
    );

    let copy_dir = tmp.path().join("copied");
    let c = moonwater_bin()
        .args([
            "copy",
            "moonwater.chrom-rename",
            "--to",
            copy_dir.to_str().unwrap(),
            "--with-tests",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        c.status.success(),
        "copy failed: {}",
        String::from_utf8_lossy(&c.stderr)
    );
    assert!(copy_dir.join("chrom_rename.rs").is_file());
    assert!(copy_dir.join("tests/chrom_rename_conformance.rs").is_file());
}
