//! Calibration ABI `calibration-abi-v1`.
//!
//! This module counts bytes and returns canonical JSON. It is a workbench
//! fixture, not a Moonwater scientific tool and not a biological algorithm.
//!
//! # Memory
//!
//! The module owns a 64 KiB arena. The host writes the input and the config
//! JSON into that arena and calls `execute` with offsets inside it. Output is
//! written to a separate buffer. Status `0` is success, `2` is a scientific
//! input rejection from this contract, and `3` is a config or bounds error.
//! `op: "trap"` aborts the module instead of returning a status.

use std::fmt::Write as _;

pub const ARENA_LEN: usize = 64 * 1024;
pub const OUT_CAP: usize = 2048;
pub const STATUS_OK: u32 = 0;
pub const STATUS_INPUT: u32 = 2;
pub const STATUS_CONFIG: u32 = 3;

#[cfg(target_arch = "wasm32")]
static mut ARENA: [u8; ARENA_LEN] = [0; ARENA_LEN];
#[cfg(target_arch = "wasm32")]
static mut OUT: [u8; OUT_CAP] = [0; OUT_CAP];
#[cfg(target_arch = "wasm32")]
static mut OUT_LEN: u32 = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub op: Op,
    pub label: String,
    pub head_bytes: u32,
    pub iterations: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    ByteLength,
    HeadHex,
    RejectEmpty,
    Spin,
    Trap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecError {
    Input(String),
    Config(String),
    Trap,
}

pub fn execute_bytes(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, ExecError> {
    let config = parse_config(config_bytes)?;
    execute_config(input, &config)
}

pub fn execute_config(input: &[u8], config: &Config) -> Result<Vec<u8>, ExecError> {
    match config.op {
        Op::Trap => Err(ExecError::Trap),
        Op::RejectEmpty if input.is_empty() => Err(ExecError::Input(
            "empty input is rejected by reject_empty".to_string(),
        )),
        Op::Spin => {
            let checksum = spin(input, config.iterations);
            Ok(render(input, config, Some(checksum)))
        }
        Op::ByteLength | Op::HeadHex | Op::RejectEmpty => Ok(render(input, config, None)),
    }
}

pub fn parse_config(bytes: &[u8]) -> Result<Config, ExecError> {
    let text = std::str::from_utf8(bytes).map_err(|_| config_err("config is not utf-8"))?;
    let mut parser = Parser { s: text, i: 0 };
    parser.skip_ws();
    parser.expect('{')?;
    let mut op = None;
    let mut label = None;
    let mut head_bytes = None;
    let mut iterations = None;
    parser.skip_ws();
    if parser.peek() == Some('}') {
        parser.bump();
        return Err(config_err(
            "config is missing op, label, headBytes, and iterations",
        ));
    }
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.expect(':')?;
        parser.skip_ws();
        match key.as_str() {
            "op" => {
                if op.is_some() {
                    return Err(config_err("duplicate op"));
                }
                op = Some(parse_op(&parser.parse_string()?)?);
            }
            "label" => {
                if label.is_some() {
                    return Err(config_err("duplicate label"));
                }
                let value = parser.parse_string()?;
                if value.len() > 32 || !value.chars().all(|c| c.is_ascii() && !c.is_ascii_control())
                {
                    return Err(config_err(
                        "label must be 0 to 32 printable ASCII characters",
                    ));
                }
                label = Some(value);
            }
            "headBytes" => {
                if head_bytes.is_some() {
                    return Err(config_err("duplicate headBytes"));
                }
                let value = parser.parse_u32()?;
                if value > 8 {
                    return Err(config_err("headBytes must be from 0 through 8"));
                }
                head_bytes = Some(value);
            }
            "iterations" => {
                if iterations.is_some() {
                    return Err(config_err("duplicate iterations"));
                }
                iterations = Some(parser.parse_u32()?);
            }
            other => return Err(config_err(format!("unknown config field {other}"))),
        }
        parser.skip_ws();
        match parser.peek() {
            Some(',') => {
                parser.bump();
            }
            Some('}') => {
                parser.bump();
                break;
            }
            _ => {
                return Err(config_err(
                    "expected a comma or the end of the config object",
                ))
            }
        }
    }
    parser.skip_ws();
    if parser.i != parser.s.len() {
        return Err(config_err("config has trailing data"));
    }
    Ok(Config {
        op: op.ok_or_else(|| config_err("config is missing op"))?,
        label: label.ok_or_else(|| config_err("config is missing label"))?,
        head_bytes: head_bytes.ok_or_else(|| config_err("config is missing headBytes"))?,
        iterations: iterations.ok_or_else(|| config_err("config is missing iterations"))?,
    })
}

fn render(input: &[u8], config: &Config, checksum: Option<u32>) -> Vec<u8> {
    let head_len = (config.head_bytes as usize).min(input.len());
    let head = hex(&input[..head_len]);
    let mut out = String::new();
    out.push('{');
    let _ = write!(out, "\"byteLength\":{}", input.len());
    if let Some(sum) = checksum {
        let _ = write!(out, ",\"checksum\":{sum}");
    }
    let _ = write!(
        out,
        ",\"headHex\":{},\"iterations\":{},\"label\":{},\"op\":{}",
        json_string(&head),
        config.iterations,
        json_string(&config.label),
        json_string(op_name(config.op)),
    );
    out.push('}');
    out.into_bytes()
}

fn spin(input: &[u8], iterations: u32) -> u32 {
    let mut acc = input.len() as u32;
    let mut buf = [0u32; 32];
    let mut i = 0u32;
    while i < iterations {
        let idx = (acc as usize) & 31;
        buf[idx] = buf[idx]
            .wrapping_mul(1_664_525)
            .wrapping_add(i)
            .wrapping_add(acc);
        acc = std::hint::black_box(buf[idx]);
        i = i.wrapping_add(1);
    }
    acc
}

fn op_name(op: Op) -> &'static str {
    match op {
        Op::ByteLength => "byte_length",
        Op::HeadHex => "head_hex",
        Op::RejectEmpty => "reject_empty",
        Op::Spin => "spin",
        Op::Trap => "trap",
    }
}

fn parse_op(value: &str) -> Result<Op, ExecError> {
    match value {
        "byte_length" => Ok(Op::ByteLength),
        "head_hex" => Ok(Op::HeadHex),
        "reject_empty" => Ok(Op::RejectEmpty),
        "spin" => Ok(Op::Spin),
        "trap" => Ok(Op::Trap),
        _ => Err(config_err(format!("unsupported op {value}"))),
    }
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn config_err(message: impl Into<String>) -> ExecError {
    ExecError::Config(message.into())
}

struct Parser<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += c.len_utf8();
        Some(c)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(c) if c.is_ascii_whitespace()) {
            self.bump();
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), ExecError> {
        self.skip_ws();
        match self.bump() {
            Some(c) if c == expected => Ok(()),
            _ => Err(config_err(format!("expected {expected}"))),
        }
    }

    fn parse_string(&mut self) -> Result<String, ExecError> {
        self.skip_ws();
        if matches!(self.peek(), Some('{' | '[')) {
            return Err(config_err("nested config values are not supported"));
        }
        if self.bump() != Some('"') {
            return Err(config_err("expected a string"));
        }
        let start = self.i;
        loop {
            match self.peek() {
                Some('"') => {
                    let value = self.s[start..self.i].to_string();
                    self.bump();
                    return Ok(value);
                }
                Some('\\') => return Err(config_err("string escapes are not supported")),
                Some(c) if c.is_ascii() && !c.is_ascii_control() => {
                    self.bump();
                }
                Some(_) => return Err(config_err("config strings must be printable ASCII")),
                None => return Err(config_err("unterminated string")),
            }
        }
    }

    fn parse_u32(&mut self) -> Result<u32, ExecError> {
        self.skip_ws();
        match self.peek() {
            Some('{') | Some('[') => {
                return Err(config_err("nested config values are not supported"));
            }
            Some('"') => return Err(config_err("expected an integer")),
            Some('t') | Some('f') | Some('n') => {
                return Err(config_err(
                    "booleans and null are not accepted by this contract",
                ));
            }
            _ => {}
        }
        let start = self.i;
        if self.peek() == Some('0') {
            self.bump();
            if matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return Err(config_err("leading zeros are not accepted"));
            }
        } else if matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.bump();
            }
        } else {
            return Err(config_err("expected an integer"));
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E' | '+' | '-')) {
            return Err(config_err("only unsigned integers are accepted"));
        }
        let text = &self.s[start..self.i];
        text.parse::<u32>()
            .map_err(|_| config_err(format!("{text} is outside u32")))
    }
}

#[cfg(target_arch = "wasm32")]
fn write_message(status: u32, message: &str) -> u32 {
    let bytes = message.as_bytes();
    let len = bytes.len().min(OUT_CAP);
    unsafe {
        let out = std::ptr::addr_of_mut!(OUT) as *mut u8;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, len);
        OUT_LEN = len as u32;
    }
    status
}

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn arena_ptr() -> u32 {
    std::ptr::addr_of_mut!(ARENA) as u32
}

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn arena_len() -> u32 {
    ARENA_LEN as u32
}

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn output_ptr() -> u32 {
    std::ptr::addr_of!(OUT) as u32
}

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn output_len() -> u32 {
    unsafe { OUT_LEN }
}

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn execute(input_ptr: u32, input_len: u32, config_ptr: u32, config_len: u32) -> u32 {
    let arena = arena_ptr();
    if !in_arena(input_ptr, input_len, arena) || !in_arena(config_ptr, config_len, arena) {
        return write_message(STATUS_CONFIG, "pointer is outside the module arena");
    }
    let input = unsafe { std::slice::from_raw_parts(input_ptr as *const u8, input_len as usize) };
    let config =
        unsafe { std::slice::from_raw_parts(config_ptr as *const u8, config_len as usize) };
    match execute_bytes(input, config) {
        Ok(bytes) => {
            if bytes.len() > OUT_CAP {
                return write_message(STATUS_CONFIG, "output exceeds the module buffer");
            }
            unsafe {
                let out = std::ptr::addr_of_mut!(OUT) as *mut u8;
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
                OUT_LEN = bytes.len() as u32;
            }
            STATUS_OK
        }
        Err(ExecError::Input(message)) => write_message(STATUS_INPUT, &message),
        Err(ExecError::Config(message)) => write_message(STATUS_CONFIG, &message),
        Err(ExecError::Trap) => std::arch::wasm32::unreachable(),
    }
}

#[cfg(target_arch = "wasm32")]
fn in_arena(ptr: u32, len: u32, arena: u32) -> bool {
    match ptr.checked_add(len) {
        Some(end) => ptr >= arena && end <= arena + ARENA_LEN as u32,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(op: Op, label: &str, head_bytes: u32, iterations: u32) -> Config {
        Config {
            op,
            label: label.to_string(),
            head_bytes,
            iterations,
        }
    }

    #[test]
    fn byte_length_is_canonical_json() {
        let out = execute_config(b"abc", &cfg(Op::ByteLength, "census", 2, 0)).unwrap();
        assert_eq!(
            out,
            br#"{"byteLength":3,"headHex":"6162","iterations":0,"label":"census","op":"byte_length"}"#
        );
    }

    #[test]
    fn head_hex_does_not_read_past_the_input() {
        let out = execute_config(b"abc", &cfg(Op::HeadHex, "census", 8, 0)).unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            r#"{"byteLength":3,"headHex":"616263","iterations":0,"label":"census","op":"head_hex"}"#
        );
    }

    #[test]
    fn reject_empty_is_an_input_error() {
        let err = execute_config(b"", &cfg(Op::RejectEmpty, "census", 0, 0)).unwrap_err();
        assert_eq!(
            err,
            ExecError::Input("empty input is rejected by reject_empty".to_string())
        );
    }

    #[test]
    fn reject_empty_accepts_bytes() {
        let out = execute_config(b"a", &cfg(Op::RejectEmpty, "census", 1, 0)).unwrap();
        assert!(std::str::from_utf8(&out)
            .unwrap()
            .contains("\"op\":\"reject_empty\""));
    }

    #[test]
    fn trap_is_not_an_input_error() {
        let err = execute_config(b"abc", &cfg(Op::Trap, "census", 0, 0)).unwrap_err();
        assert_eq!(err, ExecError::Trap);
    }

    #[test]
    fn nested_config_is_rejected() {
        let err = parse_config(br#"{"op":{"name":"byte_length"}}"#).unwrap_err();
        assert!(matches!(err, ExecError::Config(message) if message.contains("nested")));
    }

    #[test]
    fn spin_is_deterministic() {
        let once = execute_config(b"abc", &cfg(Op::Spin, "spin", 0, 5)).unwrap();
        let twice = execute_config(b"abc", &cfg(Op::Spin, "spin", 0, 5)).unwrap();
        let longer = execute_config(b"abc", &cfg(Op::Spin, "spin", 0, 6)).unwrap();
        assert_eq!(once, twice);
        assert_ne!(once, longer);
        assert!(std::str::from_utf8(&once)
            .unwrap()
            .contains("\"op\":\"spin\""));
    }
}
