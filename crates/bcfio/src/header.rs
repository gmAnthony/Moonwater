//! GA4GH BCFv2.2 / VCFv4.x header parser and dictionary manager.
//!
//! Per BCFv2.2 §6.2.1:
//! - Contigs (`##contig`) occupy an independent integer dictionary starting at `0`.
//! - `##FILTER`, `##INFO`, and `##FORMAT` share a single unified string dictionary
//!   where `IDX=0` is implicitly `"PASS"` (`##FILTER=<ID=PASS,...>`).
//! - Explicit `IDX=<n>` attributes in a BCF header are honored verbatim; when
//!   omitted, sequential unused integer IDs are assigned in declaration order.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::error::BcfError;

/// VCF 4.x `INFO`/`FORMAT` value type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagType {
    Integer,
    Float,
    Flag,
    Character,
    String,
}

impl TagType {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "Integer" => Some(TagType::Integer),
            "Float" => Some(TagType::Float),
            "Flag" => Some(TagType::Flag),
            "Character" => Some(TagType::Character),
            "String" => Some(TagType::String),
            _ => None,
        }
    }
}

/// Parsed metadata for a `##INFO` or `##FORMAT` header entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderTagDef {
    pub id: String,
    pub idx: i32,
    pub tag_type: TagType,
    pub number: String,
}

/// Dense lookup cap for BCF dictionary IDX tables; sparse `IDX >= DENSE_IDX_CAP`
/// entries live in `HashMap` fallbacks so a single `IDX=10000000` header line
/// cannot trigger a ~570 MiB allocation bomb.
const DENSE_IDX_CAP: usize = 4096;

/// Parsed GA4GH BCFv2.2 / VCFv4.x header and IDX dictionaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BcfHeader {
    /// Original header lines (without trailing `\n` or `\r`), ending with `#CHROM\t...`.
    pub raw_lines: Vec<String>,
    /// Sample names from the `#CHROM` header line (empty for 8-column sites-only VCF/BCF).
    pub samples: Vec<String>,
    /// Contig dictionary indexed by BCF `chrom` ID (`0..DENSE_IDX_CAP`).
    contigs_by_idx: Vec<Option<String>>,
    /// Sparse contig fallback for `IDX >= DENSE_IDX_CAP`.
    contigs_sparse: HashMap<u32, String>,
    /// Reverse contig map: contig name -> BCF `chrom` ID.
    contig_to_idx: HashMap<String, i32>,
    /// Unified string dictionary (`##FILTER`, `##INFO`, `##FORMAT`), with `0 => "PASS"`.
    strings_by_idx: Vec<Option<String>>,
    /// Sparse string dictionary fallback for `IDX >= DENSE_IDX_CAP`.
    strings_sparse: HashMap<u32, String>,
    /// Reverse string map: tag ID -> BCF string dictionary ID.
    string_to_idx: HashMap<String, i32>,
    /// Declared `##INFO` definitions keyed by tag ID.
    info_defs: HashMap<String, HeaderTagDef>,
    /// Declared `##FORMAT` definitions keyed by tag ID.
    format_defs: HashMap<String, HeaderTagDef>,
    /// Declared `##FILTER` IDs (always includes `"PASS"`).
    filter_ids: HashSet<String>,
    /// Precomputed `O(1)` lookup: string dictionary IDX -> `true` if `##INFO` has `Type=Flag`.
    info_is_flag_by_idx: Vec<bool>,
    /// Sparse `Type=Flag` fallback for `IDX >= DENSE_IDX_CAP`.
    info_is_flag_sparse: HashSet<u32>,
    /// Dense table of declared `##INFO` definitions for `O(1)` MRU verification by string IDX.
    info_defs_list: Vec<HeaderTagDef>,
    /// Maps string dictionary IDX -> index in `info_defs_list` (`u32::MAX` if absent).
    info_slot_by_idx: Vec<u32>,
    /// Sparse `info_defs_list` slot fallback for `IDX >= DENSE_IDX_CAP`.
    info_slot_sparse: HashMap<u32, u32>,
    /// Dense table of declared `##FORMAT` definitions for `O(1)` MRU verification by string IDX.
    format_defs_list: Vec<HeaderTagDef>,
    /// Maps string dictionary IDX -> index in `format_defs_list` (`u32::MAX` if absent).
    format_slot_by_idx: Vec<u32>,
    /// Sparse `format_defs_list` slot fallback for `IDX >= DENSE_IDX_CAP`.
    format_slot_sparse: HashMap<u32, u32>,
    /// Precomputed string dictionary IDX for `##FORMAT=<ID=GT,...>` when declared.
    gt_format_idx: Option<i32>,
    /// Whether the source header already included an explicit `##FILTER=<ID=PASS,...>` line.
    has_explicit_pass_filter: bool,
}

impl BcfHeader {
    /// Parse a VCF or BCF header text block (stripping any trailing NUL padding).
    pub fn parse(raw_text: &str) -> Result<Self, BcfError> {
        let trimmed = raw_text.trim_end_matches('\0');
        let mut raw_lines = Vec::new();
        let mut samples = Vec::new();
        let mut saw_fileformat = false;
        let mut saw_chrom_header = false;

        let mut contigs_by_idx: Vec<Option<String>> = Vec::new();
        let mut contigs_sparse: HashMap<u32, String> = HashMap::new();
        let mut contig_to_idx: HashMap<String, i32> = HashMap::new();
        let mut next_contig_idx: usize = 0;

        // Per BCFv2.2 §6.2.1, string IDX=0 is ALWAYS implicitly "PASS".
        let mut strings_by_idx: Vec<Option<String>> = vec![Some("PASS".to_string())];
        let mut strings_sparse: HashMap<u32, String> = HashMap::new();
        let mut string_to_idx: HashMap<String, i32> = HashMap::new();
        string_to_idx.insert("PASS".to_string(), 0);
        let mut next_string_idx: usize = 1;

        let mut info_defs: HashMap<String, HeaderTagDef> = HashMap::new();
        let mut format_defs: HashMap<String, HeaderTagDef> = HashMap::new();
        let mut filter_ids: HashSet<String> = HashSet::new();
        filter_ids.insert("PASS".to_string());
        let mut has_explicit_pass_filter = false;

        for (line_idx, raw_line) in trimmed.split('\n').enumerate() {
            let line_no = line_idx + 1;
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.is_empty() {
                continue;
            }
            if saw_chrom_header {
                return Err(BcfError::InvalidHeader {
                    detail: "unexpected header content after #CHROM line".to_string(),
                });
            }
            if let Some(rest) = line.strip_prefix("##") {
                if let Some(ff) = rest.strip_prefix("fileformat=") {
                    if !ff.starts_with("VCFv4.") {
                        return Err(BcfError::InvalidHeader {
                            detail: format!(
                                "unsupported VCF fileformat on header line {line_no} (expected VCFv4.x)"
                            ),
                        });
                    }
                    saw_fileformat = true;
                } else if let Some(body) = rest
                    .strip_prefix("contig=<")
                    .and_then(|s| s.strip_suffix('>'))
                {
                    let kv = parse_structured_kv(body)?;
                    let id = kv.get("ID").ok_or_else(|| BcfError::InvalidHeader {
                        detail: format!(
                            "##contig header line {line_no} missing required ID attribute"
                        ),
                    })?;
                    let idx = if let Some(raw_idx) = kv.get("IDX") {
                        parse_idx(raw_idx, "contig")?
                    } else {
                        while slot_is_occupied(&contigs_by_idx, &contigs_sparse, next_contig_idx) {
                            next_contig_idx += 1;
                        }
                        let assigned = next_contig_idx;
                        next_contig_idx += 1;
                        assigned
                    };
                    if let Some(&existing) = contig_to_idx.get(id) {
                        if existing as usize != idx {
                            return Err(BcfError::InvalidHeader {
                                detail: format!(
                                    "conflicting IDX for ##contig on header line {line_no} ({existing} vs {idx})"
                                ),
                            });
                        }
                    } else {
                        ensure_slot(&mut contigs_by_idx, &mut contigs_sparse, idx, id, "contig")?;
                        contig_to_idx.insert(id.clone(), idx as i32);
                    }
                } else if let Some(body) = rest
                    .strip_prefix("FILTER=<")
                    .and_then(|s| s.strip_suffix('>'))
                {
                    let kv = parse_structured_kv(body)?;
                    let id = kv.get("ID").ok_or_else(|| BcfError::InvalidHeader {
                        detail: format!(
                            "##FILTER header line {line_no} missing required ID attribute"
                        ),
                    })?;
                    if id == "PASS" {
                        has_explicit_pass_filter = true;
                    }
                    let explicit_idx = kv.get("IDX").map(|s| parse_idx(s, "FILTER")).transpose()?;
                    let _idx = intern_string(
                        id,
                        explicit_idx,
                        &mut strings_by_idx,
                        &mut strings_sparse,
                        &mut string_to_idx,
                        &mut next_string_idx,
                    )?;
                    filter_ids.insert(id.clone());
                } else if let Some(body) = rest
                    .strip_prefix("INFO=<")
                    .and_then(|s| s.strip_suffix('>'))
                {
                    let kv = parse_structured_kv(body)?;
                    let id = kv.get("ID").ok_or_else(|| BcfError::InvalidHeader {
                        detail: format!(
                            "##INFO header line {line_no} missing required ID attribute"
                        ),
                    })?;
                    let type_str = kv.get("Type").ok_or_else(|| BcfError::InvalidHeader {
                        detail: format!(
                            "##INFO header line {line_no} missing required Type attribute"
                        ),
                    })?;
                    let tag_type =
                        TagType::parse(type_str).ok_or_else(|| BcfError::InvalidHeader {
                            detail: format!(
                                "##INFO header line {line_no} declares unsupported Type"
                            ),
                        })?;
                    let number = kv.get("Number").cloned().unwrap_or_else(|| ".".to_string());
                    let explicit_idx = kv.get("IDX").map(|s| parse_idx(s, "INFO")).transpose()?;
                    let idx = intern_string(
                        id,
                        explicit_idx,
                        &mut strings_by_idx,
                        &mut strings_sparse,
                        &mut string_to_idx,
                        &mut next_string_idx,
                    )?;
                    info_defs.insert(
                        id.clone(),
                        HeaderTagDef {
                            id: id.clone(),
                            idx,
                            tag_type,
                            number,
                        },
                    );
                } else if let Some(body) = rest
                    .strip_prefix("FORMAT=<")
                    .and_then(|s| s.strip_suffix('>'))
                {
                    let kv = parse_structured_kv(body)?;
                    let id = kv.get("ID").ok_or_else(|| BcfError::InvalidHeader {
                        detail: format!(
                            "##FORMAT header line {line_no} missing required ID attribute"
                        ),
                    })?;
                    let type_str = kv.get("Type").ok_or_else(|| BcfError::InvalidHeader {
                        detail: format!(
                            "##FORMAT header line {line_no} missing required Type attribute"
                        ),
                    })?;
                    let tag_type =
                        TagType::parse(type_str).ok_or_else(|| BcfError::InvalidHeader {
                            detail: format!(
                                "##FORMAT header line {line_no} declares unsupported Type"
                            ),
                        })?;
                    let number = kv.get("Number").cloned().unwrap_or_else(|| ".".to_string());
                    let explicit_idx = kv.get("IDX").map(|s| parse_idx(s, "FORMAT")).transpose()?;
                    let idx = intern_string(
                        id,
                        explicit_idx,
                        &mut strings_by_idx,
                        &mut strings_sparse,
                        &mut string_to_idx,
                        &mut next_string_idx,
                    )?;
                    format_defs.insert(
                        id.clone(),
                        HeaderTagDef {
                            id: id.clone(),
                            idx,
                            tag_type,
                            number,
                        },
                    );
                }
                raw_lines.push(line.to_string());
            } else if line.starts_with("#CHROM\t") {
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() < 8 {
                    return Err(BcfError::InvalidHeader {
                        detail: format!(
                            "#CHROM header line requires at least 8 tab-separated columns, found {}",
                            cols.len()
                        ),
                    });
                }
                if cols[..8] != ["#", "POS", "ID", "REF", "ALT", "QUAL", "FILTER", "INFO"]
                    && cols[..8]
                        != [
                            "#CHROM", "POS", "ID", "REF", "ALT", "QUAL", "FILTER", "INFO",
                        ]
                {
                    return Err(BcfError::InvalidHeader {
                        detail: "invalid mandatory #CHROM header columns".to_string(),
                    });
                }
                if cols.len() == 9 {
                    return Err(BcfError::InvalidHeader {
                        detail: "#CHROM line declares FORMAT column without any sample names"
                            .to_string(),
                    });
                }
                if cols.len() > 9 {
                    if cols[8] != "FORMAT" {
                        return Err(BcfError::InvalidHeader {
                            detail: format!(
                                "expected #CHROM column 9 to be `FORMAT` on header line {line_no}"
                            ),
                        });
                    }
                    samples = cols[9..].iter().map(|s| (*s).to_string()).collect();
                }
                saw_chrom_header = true;
                raw_lines.push(line.to_string());
            } else {
                return Err(BcfError::InvalidHeader {
                    detail: format!(
                        "unexpected non-header line in header section (line {line_no})"
                    ),
                });
            }
        }

        if !saw_fileformat {
            return Err(BcfError::InvalidHeader {
                detail: "missing ##fileformat=VCFv4.x header line".to_string(),
            });
        }
        if !saw_chrom_header {
            return Err(BcfError::InvalidHeader {
                detail: "missing #CHROM header line".to_string(),
            });
        }

        let mut info_is_flag_by_idx = vec![false; strings_by_idx.len()];
        let mut info_is_flag_sparse: HashSet<u32> = HashSet::new();
        let mut info_defs_list: Vec<HeaderTagDef> = info_defs.values().cloned().collect();
        info_defs_list.sort_by_key(|d| d.idx);
        let mut info_slot_by_idx = vec![u32::MAX; strings_by_idx.len()];
        let mut info_slot_sparse: HashMap<u32, u32> = HashMap::new();
        for (slot, def) in info_defs_list.iter().enumerate() {
            if let Ok(u) = usize::try_from(def.idx) {
                if u < info_is_flag_by_idx.len() {
                    if def.tag_type == TagType::Flag {
                        info_is_flag_by_idx[u] = true;
                    }
                    if let Ok(slot_u32) = u32::try_from(slot) {
                        info_slot_by_idx[u] = slot_u32;
                    }
                } else if u >= DENSE_IDX_CAP {
                    if let Ok(idx_u32) = u32::try_from(u) {
                        if def.tag_type == TagType::Flag {
                            info_is_flag_sparse.insert(idx_u32);
                        }
                        if let Ok(slot_u32) = u32::try_from(slot) {
                            info_slot_sparse.insert(idx_u32, slot_u32);
                        }
                    }
                }
            }
        }

        let mut format_defs_list: Vec<HeaderTagDef> = format_defs.values().cloned().collect();
        format_defs_list.sort_by_key(|d| d.idx);
        let mut format_slot_by_idx = vec![u32::MAX; strings_by_idx.len()];
        let mut format_slot_sparse: HashMap<u32, u32> = HashMap::new();
        for (slot, def) in format_defs_list.iter().enumerate() {
            if let Ok(u) = usize::try_from(def.idx) {
                if u < format_slot_by_idx.len() {
                    if let Ok(slot_u32) = u32::try_from(slot) {
                        format_slot_by_idx[u] = slot_u32;
                    }
                } else if u >= DENSE_IDX_CAP {
                    if let (Ok(idx_u32), Ok(slot_u32)) = (u32::try_from(u), u32::try_from(slot)) {
                        format_slot_sparse.insert(idx_u32, slot_u32);
                    }
                }
            }
        }
        let gt_format_idx = format_defs.get("GT").map(|d| d.idx);

        Ok(Self {
            raw_lines,
            samples,
            contigs_by_idx,
            contigs_sparse,
            contig_to_idx,
            strings_by_idx,
            strings_sparse,
            string_to_idx,
            info_defs,
            format_defs,
            filter_ids,
            info_is_flag_by_idx,
            info_is_flag_sparse,
            info_defs_list,
            info_slot_by_idx,
            info_slot_sparse,
            format_defs_list,
            format_slot_by_idx,
            format_slot_sparse,
            gt_format_idx,
            has_explicit_pass_filter,
        })
    }

    /// Number of samples declared in `#CHROM`.
    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    /// Look up contig name by BCF integer ID.
    #[inline]
    pub fn contig_name(&self, idx: i32) -> Option<&str> {
        let u32_idx = u32::try_from(idx).ok()?;
        let u = u32_idx as usize;
        if u < self.contigs_by_idx.len() {
            self.contigs_by_idx[u].as_deref()
        } else {
            self.contigs_sparse.get(&u32_idx).map(String::as_str)
        }
    }

    /// Look up BCF integer ID for a contig name.
    #[inline]
    pub fn contig_idx(&self, name: &str) -> Option<i32> {
        self.contig_to_idx.get(name).copied()
    }

    /// Look up FILTER/INFO/FORMAT tag name by BCF string dictionary ID.
    #[inline]
    pub fn string_name(&self, idx: i32) -> Option<&str> {
        let u32_idx = u32::try_from(idx).ok()?;
        let u = u32_idx as usize;
        if u < self.strings_by_idx.len() {
            self.strings_by_idx[u].as_deref()
        } else {
            self.strings_sparse.get(&u32_idx).map(String::as_str)
        }
    }

    /// Look up BCF string dictionary ID for a FILTER/INFO/FORMAT tag name.
    #[inline]
    pub fn string_idx(&self, name: &str) -> Option<i32> {
        if name == "PASS" {
            return Some(0);
        }
        self.string_to_idx.get(name).copied()
    }

    /// Look up a declared `##INFO` definition by tag ID.
    #[inline]
    pub fn info_def(&self, id: &str) -> Option<&HeaderTagDef> {
        self.info_defs.get(id)
    }

    /// `O(1)` lookup of a declared `##INFO` definition by string dictionary IDX.
    #[inline]
    pub(crate) fn info_def_by_idx(&self, idx: i32) -> Option<&HeaderTagDef> {
        let u32_idx = u32::try_from(idx).ok()?;
        let u = u32_idx as usize;
        let slot = if u < self.info_slot_by_idx.len() {
            self.info_slot_by_idx[u]
        } else {
            *self.info_slot_sparse.get(&u32_idx)?
        };
        if slot == u32::MAX {
            None
        } else {
            self.info_defs_list.get(slot as usize)
        }
    }

    /// `O(1)` lookup: true if string dictionary `idx` is a declared `##INFO` with `Type=Flag`.
    #[inline]
    pub fn info_is_flag_by_idx(&self, idx: i32) -> bool {
        let Ok(u32_idx) = u32::try_from(idx) else {
            return false;
        };
        let u = u32_idx as usize;
        if u < self.info_is_flag_by_idx.len() {
            self.info_is_flag_by_idx[u]
        } else {
            self.info_is_flag_sparse.contains(&u32_idx)
        }
    }

    /// Look up a declared `##FORMAT` definition by tag ID.
    #[inline]
    pub fn format_def(&self, id: &str) -> Option<&HeaderTagDef> {
        self.format_defs.get(id)
    }

    /// `O(1)` lookup of a declared `##FORMAT` definition by string dictionary IDX.
    #[inline]
    pub(crate) fn format_def_by_idx(&self, idx: i32) -> Option<&HeaderTagDef> {
        let u32_idx = u32::try_from(idx).ok()?;
        let u = u32_idx as usize;
        let slot = if u < self.format_slot_by_idx.len() {
            self.format_slot_by_idx[u]
        } else {
            *self.format_slot_sparse.get(&u32_idx)?
        };
        if slot == u32::MAX {
            None
        } else {
            self.format_defs_list.get(slot as usize)
        }
    }

    /// Precomputed string dictionary IDX for declared `##FORMAT=<ID=GT,...>`.
    #[inline]
    pub(crate) fn gt_format_idx(&self) -> Option<i32> {
        self.gt_format_idx
    }

    /// True if `id` is a declared `##FILTER` ID (always true for `"PASS"`).
    #[inline]
    pub fn is_declared_filter(&self, id: &str) -> bool {
        id == "PASS" || self.filter_ids.contains(id)
    }

    /// Render the VCF header text for `bcf-to-vcf`, optionally stripping `,IDX=<n>` attributes.
    pub fn to_vcf_header_text(&self, strip_idx: bool) -> String {
        let mut out = String::new();
        for line in &self.raw_lines {
            if strip_idx
                && (line.starts_with("##contig=<")
                    || line.starts_with("##FILTER=<")
                    || line.starts_with("##INFO=<")
                    || line.starts_with("##FORMAT=<"))
            {
                out.push_str(&strip_idx_attribute(line));
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        out
    }

    /// Render the canonical BCFv2.2 header text (with explicit `IDX=<n>` attributes and
    /// `##FILTER=<ID=PASS,...,IDX=0>` guaranteed), without trailing NUL (caller appends `\0`).
    pub fn to_bcf_header_text(&self) -> String {
        let mut out = String::new();
        let mut inserted_pass = self.has_explicit_pass_filter;
        for (i, line) in self.raw_lines.iter().enumerate() {
            if let Some(body) = line
                .strip_prefix("##contig=<")
                .and_then(|s| s.strip_suffix('>'))
            {
                if let Ok(kv) = parse_structured_kv(body) {
                    if let Some(id) = kv.get("ID") {
                        if let Some(idx) = self.contig_idx(id) {
                            out.push_str(&ensure_idx_attribute(line, idx));
                            out.push('\n');
                            continue;
                        }
                    }
                }
            } else if let Some(body) = line
                .strip_prefix("##FILTER=<")
                .and_then(|s| s.strip_suffix('>'))
            {
                if let Ok(kv) = parse_structured_kv(body) {
                    if let Some(id) = kv.get("ID") {
                        if let Some(idx) = self.string_idx(id) {
                            out.push_str(&ensure_idx_attribute(line, idx));
                            out.push('\n');
                            continue;
                        }
                    }
                }
            } else if let Some(body) = line
                .strip_prefix("##INFO=<")
                .and_then(|s| s.strip_suffix('>'))
            {
                if let Ok(kv) = parse_structured_kv(body) {
                    if let Some(id) = kv.get("ID") {
                        if let Some(idx) = self.string_idx(id) {
                            out.push_str(&ensure_idx_attribute(line, idx));
                            out.push('\n');
                            continue;
                        }
                    }
                }
            } else if let Some(body) = line
                .strip_prefix("##FORMAT=<")
                .and_then(|s| s.strip_suffix('>'))
            {
                if let Ok(kv) = parse_structured_kv(body) {
                    if let Some(id) = kv.get("ID") {
                        if let Some(idx) = self.string_idx(id) {
                            out.push_str(&ensure_idx_attribute(line, idx));
                            out.push('\n');
                            continue;
                        }
                    }
                }
            }
            out.push_str(line);
            out.push('\n');
            if i == 0 && !inserted_pass {
                out.push_str("##FILTER=<ID=PASS,Description=\"All filters passed\",IDX=0>\n");
                inserted_pass = true;
            }
        }
        out
    }
}

fn parse_idx(raw: &str, kind: &str) -> Result<usize, BcfError> {
    let v: u32 = raw.parse().map_err(|_| BcfError::InvalidHeader {
        detail: format!("invalid {kind} IDX integer value"),
    })?;
    if v > 10_000_000 {
        return Err(BcfError::LimitExceeded {
            detail: format!("{kind} IDX {v} exceeds defensive ceiling of 10,000,000"),
        });
    }
    Ok(v as usize)
}

fn slot_is_occupied(dense: &[Option<String>], sparse: &HashMap<u32, String>, idx: usize) -> bool {
    if idx < DENSE_IDX_CAP {
        dense.get(idx).and_then(|o| o.as_ref()).is_some()
    } else if let Ok(idx_u32) = u32::try_from(idx) {
        sparse.contains_key(&idx_u32)
    } else {
        false
    }
}

fn ensure_slot(
    dense: &mut Vec<Option<String>>,
    sparse: &mut HashMap<u32, String>,
    idx: usize,
    name: &str,
    kind: &str,
) -> Result<(), BcfError> {
    if idx < DENSE_IDX_CAP {
        if idx >= dense.len() {
            dense.resize(idx + 1, None);
        }
        if let Some(existing) = &dense[idx] {
            if existing != name {
                return Err(BcfError::InvalidHeader {
                    detail: format!("duplicate {kind} IDX {idx}"),
                });
            }
        } else {
            dense[idx] = Some(name.to_string());
        }
    } else {
        let idx_u32 = u32::try_from(idx).map_err(|_| BcfError::LimitExceeded {
            detail: format!("{kind} index overflowed u32"),
        })?;
        if let Some(existing) = sparse.get(&idx_u32) {
            if existing != name {
                return Err(BcfError::InvalidHeader {
                    detail: format!("duplicate {kind} IDX {idx}"),
                });
            }
        } else {
            sparse.insert(idx_u32, name.to_string());
        }
    }
    Ok(())
}

fn intern_string(
    id: &str,
    explicit_idx: Option<usize>,
    strings_by_idx: &mut Vec<Option<String>>,
    strings_sparse: &mut HashMap<u32, String>,
    string_to_idx: &mut HashMap<String, i32>,
    next_string_idx: &mut usize,
) -> Result<i32, BcfError> {
    if let Some(&existing) = string_to_idx.get(id) {
        if let Some(explicit) = explicit_idx {
            if existing as usize != explicit {
                return Err(BcfError::InvalidHeader {
                    detail: format!("conflicting string dictionary IDX ({existing} vs {explicit})"),
                });
            }
        }
        return Ok(existing);
    }
    let idx = if let Some(explicit) = explicit_idx {
        explicit
    } else {
        while slot_is_occupied(strings_by_idx, strings_sparse, *next_string_idx) {
            *next_string_idx += 1;
        }
        let assigned = *next_string_idx;
        *next_string_idx += 1;
        assigned
    };
    ensure_slot(strings_by_idx, strings_sparse, idx, id, "string dictionary")?;
    let idx_i32 = i32::try_from(idx).map_err(|_| BcfError::LimitExceeded {
        detail: "string dictionary index overflowed i32".to_string(),
    })?;
    string_to_idx.insert(id.to_string(), idx_i32);
    Ok(idx_i32)
}

/// Parse VCF structured meta-line body (`ID=DP,Number=1,Type=Integer,Description="..."`)
/// respecting double-quoted strings with `\"` and `\\` escapes.
fn parse_structured_kv(body: &str) -> Result<BTreeMap<String, String>, BcfError> {
    let mut map = BTreeMap::new();
    let bytes = body.as_bytes();
    let mut pos = 0usize;
    let n = bytes.len();

    while pos < n {
        // Parse key up to '='
        let key_start = pos;
        while pos < n && bytes[pos] != b'=' {
            pos += 1;
        }
        if pos >= n {
            return Err(BcfError::InvalidHeader {
                detail: "malformed structured header entry (missing `=`)".to_string(),
            });
        }
        let key = &body[key_start..pos];
        pos += 1; // skip '='

        let value = if pos < n && bytes[pos] == b'"' {
            pos += 1; // skip opening '"'
            let mut val = String::new();
            let mut closed = false;
            while pos < n {
                let b = bytes[pos];
                if b == b'\\' && pos + 1 < n {
                    let next = bytes[pos + 1];
                    if next == b'"' || next == b'\\' {
                        val.push(next as char);
                        pos += 2;
                        continue;
                    }
                }
                if b == b'"' {
                    pos += 1;
                    closed = true;
                    break;
                }
                let ch = body[pos..].chars().next().unwrap();
                val.push(ch);
                pos += ch.len_utf8();
            }
            if !closed {
                return Err(BcfError::InvalidHeader {
                    detail: "unterminated quoted string in structured header entry".to_string(),
                });
            }
            if pos < n && bytes[pos] == b',' {
                pos += 1;
            }
            val
        } else {
            let val_start = pos;
            while pos < n && bytes[pos] != b',' {
                pos += 1;
            }
            let val = body[val_start..pos].to_string();
            if pos < n && bytes[pos] == b',' {
                pos += 1;
            }
            val
        };

        map.insert(key.to_string(), value);
    }

    Ok(map)
}

/// Remove `,IDX=<digits>` from a structured `##...=<...>` line outside quoted strings.
fn strip_idx_attribute(line: &str) -> String {
    let Some(open) = line.find("=<") else {
        return line.to_string();
    };
    let Some(body) = line[open + 2..].strip_suffix('>') else {
        return line.to_string();
    };
    let mut parts: Vec<&str> = Vec::new();
    let bytes = body.as_bytes();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b',' {
            parts.push(&body[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    if start <= body.len() {
        parts.push(&body[start..]);
    }
    let filtered: Vec<&str> = parts
        .into_iter()
        .filter(|p| {
            if let Some(rest) = p.strip_prefix("IDX=") {
                rest.is_empty() || !rest.bytes().all(|c| c.is_ascii_digit())
            } else {
                true
            }
        })
        .collect();
    format!("{}=<{}>", &line[..open], filtered.join(","))
}

/// Ensure a structured `##...=<...>` line carries `,IDX=<idx>`.
fn ensure_idx_attribute(line: &str, idx: i32) -> String {
    let stripped = strip_idx_attribute(line);
    if let Some(prefix) = stripped.strip_suffix('>') {
        format!("{prefix},IDX={idx}>")
    } else {
        stripped
    }
}
