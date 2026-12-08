//! Zero-dependency strict JSON parser and canonical serializer for `moonwater-cli`.
//!
//! Used for recipe manifests, tool config serialization, and structured JSON output.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    pub fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            JsonValue::Object(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::String(s) => Some(s),
            _ => None,
        }
    }

    /// Canonical compact JSON with keys sorted lexicographically.
    pub fn to_canonical_string(&self) -> String {
        let mut out = String::new();
        self.write_canonical(&mut out);
        out
    }

    fn write_canonical(&self, out: &mut String) {
        match self {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JsonValue::Int(n) => {
                let _ = write!(out, "{n}");
            }
            JsonValue::String(s) => write_json_string(s, out),
            JsonValue::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_canonical(out);
                }
                out.push(']');
            }
            JsonValue::Object(map) => {
                out.push('{');
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json_string(k, out);
                    out.push(':');
                    v.write_canonical(out);
                }
                out.push('}');
            }
        }
    }
}

pub fn write_json_string(value: &str, out: &mut String) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn parse_json(text: &str) -> Result<JsonValue, String> {
    let mut parser = Parser { s: text, i: 0 };
    parser.skip_ws();
    let value = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.i != parser.s.len() {
        return Err("unexpected trailing data after JSON value".to_string());
    }
    Ok(value)
}

const MAX_DEPTH: usize = 64;

struct Parser<'a> {
    s: &'a str,
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.i += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.bump();
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > MAX_DEPTH {
            return Err("JSON nesting exceeds maximum depth".to_string());
        }
        self.skip_ws();
        match self.peek() {
            Some('{') => self.parse_object(depth + 1),
            Some('[') => self.parse_array(depth + 1),
            Some('"') => self.parse_string().map(JsonValue::String),
            Some('t') => self.expect_literal("true").map(|()| JsonValue::Bool(true)),
            Some('f') => self
                .expect_literal("false")
                .map(|()| JsonValue::Bool(false)),
            Some('n') => self.expect_literal("null").map(|()| JsonValue::Null),
            Some('-' | '0'..='9') => self.parse_int().map(JsonValue::Int),
            Some(ch) => Err(format!("unexpected JSON token `{ch}`")),
            None => Err("unexpected end of JSON input".to_string()),
        }
    }

    fn expect_literal(&mut self, lit: &str) -> Result<(), String> {
        if self.s[self.i..].starts_with(lit) {
            self.i += lit.len();
            Ok(())
        } else {
            Err(format!("expected `{lit}`"))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.bump(); // '{'
        self.skip_ws();
        let mut map = BTreeMap::new();
        if self.peek() == Some('}') {
            self.bump();
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            if map.contains_key(&key) {
                return Err(format!("duplicate JSON key `{key}`"));
            }
            self.skip_ws();
            if self.bump() != Some(':') {
                return Err("expected `:` in JSON object".to_string());
            }
            let value = self.parse_value(depth)?;
            map.insert(key, value);
            self.skip_ws();
            match self.bump() {
                Some(',') => continue,
                Some('}') => return Ok(JsonValue::Object(map)),
                _ => return Err("expected `,` or `}` in JSON object".to_string()),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.bump(); // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(']') {
            self.bump();
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.bump() {
                Some(',') => continue,
                Some(']') => return Ok(JsonValue::Array(items)),
                _ => return Err("expected `,` or `]` in JSON array".to_string()),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.bump() != Some('"') {
            return Err("expected JSON string".to_string());
        }
        let mut out = String::new();
        loop {
            match self.bump() {
                Some('"') => return Ok(out),
                Some('\\') => {
                    let esc = self.bump().ok_or("unterminated JSON escape")?;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let hex = self
                                .s
                                .get(self.i..self.i + 4)
                                .ok_or("truncated \\uXXXX escape")?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| format!("invalid \\u escape `\\u{hex}`"))?;
                            self.i += 4;
                            let ch = char::from_u32(code)
                                .ok_or_else(|| format!("unsupported scalar U+{code:04X}"))?;
                            out.push(ch);
                        }
                        other => return Err(format!("unsupported JSON escape `\\{other}`")),
                    }
                }
                Some(ch) if (ch as u32) < 0x20 => {
                    return Err("unescaped control character in JSON string".to_string());
                }
                Some(ch) => out.push(ch),
                None => return Err("unterminated JSON string".to_string()),
            }
        }
    }

    fn parse_int(&mut self) -> Result<i64, String> {
        let start = self.i;
        if self.peek() == Some('-') {
            self.bump();
        }
        if self.peek() == Some('0') {
            self.bump();
            if matches!(self.peek(), Some('0'..='9')) {
                return Err("leading zeros are not valid JSON numbers".to_string());
            }
        } else if matches!(self.peek(), Some('1'..='9')) {
            while matches!(self.peek(), Some('0'..='9')) {
                self.bump();
            }
        } else {
            return Err("expected integer".to_string());
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E')) {
            return Err("floating-point numbers are not supported in exact schemas".to_string());
        }
        self.s[start..self.i]
            .parse::<i64>()
            .map_err(|_| format!("integer out of i64 range: `{}`", &self.s[start..self.i]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_sorts_keys_canonically() {
        let val = parse_json(r#" { "b": [1, true, null, "hi\n\"x\""], "a": -5 } "#).unwrap();
        assert_eq!(
            val.to_canonical_string(),
            r#"{"a":-5,"b":[1,true,null,"hi\n\"x\""]}"#
        );
    }

    #[test]
    fn rejects_duplicate_keys_and_trailing_tokens() {
        assert!(parse_json(r#"{"a":1,"a":2}"#).is_err());
        assert!(parse_json(r#"{"a":1} extra"#).is_err());
        assert!(parse_json(r#"1.5"#).is_err());
    }
}
