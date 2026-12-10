//! Deterministic GFF3 and GTF column-9 attribute lookup helpers.

/// Look up an attribute by exact key in a GFF3 column-9 string.
///
/// Parses `;`-separated `key=value` pairs (ignoring empty segments such as a
/// trailing `;`), returns the first exact match on `key`, and applies standard
/// GFF3 RFC 3986 `%XX` percent-decoding to the matched value.
pub fn get_gff3_attribute(attrs: &str, key: &str) -> Option<String> {
    if key.is_empty() || attrs.is_empty() || attrs == "." {
        return None;
    }
    for segment in attrs.split(';') {
        if segment.is_empty() {
            continue;
        }
        let Some((k, v)) = segment.split_once('=') else {
            continue;
        };
        if k == key {
            return Some(percent_decode_gff3(v));
        }
    }
    None
}

/// Decode standard GFF3 RFC 3986 `%XX` hex percent-escapes into UTF-8 text.
///
/// Whenever `%` is followed by two valid ASCII hex digits (`0-9`, `a-f`, `A-F`),
/// the two hex digits are decoded into one byte. Otherwise `%` is copied verbatim.
/// If the decoded byte sequence is not valid UTF-8, invalid byte sequences are
/// replaced with the Unicode replacement character (`U+FFFD`) deterministically.
pub fn percent_decode_gff3(value: &str) -> String {
    let bytes = value.as_bytes();
    if !bytes.contains(&b'%') {
        return value.to_string();
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    match String::from_utf8(out) {
        Ok(s) => s,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Look up an attribute by exact key in a GTF column-9 string.
///
/// Parses `;`-separated `key "value"` or unquoted `key value` pairs (respecting
/// semicolons inside enclosing double quotes, trimming leading/trailing spaces
/// and ignoring trailing `;`), returns the first exact match on `key`, and
/// strips one enclosing pair of double quotes `"` verbatim when present.
pub fn get_gtf_attribute(attrs: &str, key: &str) -> Option<String> {
    if key.is_empty() || attrs.is_empty() || attrs == "." {
        return None;
    }
    let bytes = attrs.as_bytes();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut i = 0usize;

    while i <= bytes.len() {
        let at_sep = if i == bytes.len() {
            true
        } else if bytes[i] == b'"' {
            in_quotes = !in_quotes;
            false
        } else {
            bytes[i] == b';' && !in_quotes
        };

        if at_sep {
            let segment = attrs[start..i].trim_matches([' ', '\t']);
            if !segment.is_empty() {
                if let Some(split_pos) = segment.find([' ', '\t']) {
                    let k = &segment[..split_pos];
                    if k == key {
                        let raw_val = segment[split_pos..].trim_matches([' ', '\t']);
                        let val = raw_val
                            .strip_prefix('"')
                            .and_then(|s| s.strip_suffix('"'))
                            .unwrap_or(raw_val);
                        return Some(val.to_string());
                    }
                }
            }
            start = i + 1;
        }
        i += 1;
    }
    None
}
