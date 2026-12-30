//! Strict, zero-dependency RFC 8259 JSON parser and deterministic canonical serializer.
//!
//! Object keys are stored in a `BTreeMap` so compact serialization matches `jq -cS`
//! byte-for-byte for SHA-256 DAG hashing and deterministic Git ref payloads.

#![deny(clippy::arithmetic_side_effects)]

use std::collections::BTreeMap;
use std::fmt;

use crate::error::UsageError;

/// Maximum nesting depth allowed when parsing untrusted JSON inputs.
pub const MAX_JSON_DEPTH: usize = 128;

/// An ordered JSON object map.
pub type JsonObject = BTreeMap<String, JsonValue>;

/// A dynamically typed RFC 8259 JSON value.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    /// JSON `null`.
    Null,
    /// JSON boolean (`true` or `false`).
    Bool(bool),
    /// Signed 64-bit integer JSON number.
    Integer(i64),
    /// Unsigned 64-bit integer JSON number exceeding `i64::MAX`.
    Unsigned(u64),
    /// Finite IEEE-754 floating-point JSON number.
    Float(f64),
    /// Canonical decimal JSON number formatted compatibly with `jq -cS` (`decNumberToString`).
    Decimal(String),
    /// JSON UTF-8 string.
    String(String),
    /// JSON array.
    Array(Vec<JsonValue>),
    /// JSON object with deterministically sorted keys.
    Object(JsonObject),
}

impl Eq for JsonValue {}

impl JsonValue {
    /// Returns `true` if this value is `JsonValue::Null`.
    pub const fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// Returns the boolean value if this is `JsonValue::Bool`.
    pub const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Returns an `i64` if this is a lossless integer JSON number.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(n) => Some(*n),
            Self::Unsigned(n) => i64::try_from(*n).ok(),
            Self::Float(f) => float_to_i64(*f),
            Self::Decimal(raw) => decimal_to_i64(raw),
            _ => None,
        }
    }

    /// Returns a `u64` if this is a non-negative integer JSON number.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Integer(n) => u64::try_from(*n).ok(),
            Self::Unsigned(n) => Some(*n),
            Self::Float(f) => float_to_u64(*f),
            Self::Decimal(raw) => decimal_to_u64(raw),
            _ => None,
        }
    }

    /// Returns the string slice if this is `JsonValue::String`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns the array slice if this is `JsonValue::Array`.
    pub fn as_array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(arr) => Some(arr.as_slice()),
            _ => None,
        }
    }

    /// Returns the object map if this is `JsonValue::Object`.
    pub const fn as_object(&self) -> Option<&JsonObject> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    /// Looks up a field on a JSON object.
    pub fn get(&self, key: &str) -> Option<&Self> {
        self.as_object().and_then(|obj| obj.get(key))
    }

    /// Formats this JSON value as compact canonical JSON (sorted keys, no extra whitespace),
    /// matching `jq -cS`.
    pub fn to_compact_string(&self) -> String {
        let mut out = String::new();
        self.write_compact(&mut out);
        out
    }

    /// Formats this JSON value as 2-space indented pretty JSON with sorted object keys.
    pub fn to_pretty_string(&self) -> String {
        let mut out = String::new();
        self.write_pretty(&mut out, 0);
        out
    }

    fn write_compact(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Integer(n) => out.push_str(&n.to_string()),
            Self::Unsigned(n) => out.push_str(&n.to_string()),
            Self::Float(n) => write_float(*n, out),
            Self::Decimal(raw) => out.push_str(raw),
            Self::String(s) => write_escaped_string(s, out),
            Self::Array(items) => {
                out.push('[');
                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    item.write_compact(out);
                }
                out.push(']');
            }
            Self::Object(map) => {
                out.push('{');
                for (idx, (key, val)) in map.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    write_escaped_string(key, out);
                    out.push(':');
                    val.write_compact(out);
                }
                out.push('}');
            }
        }
    }

    fn write_pretty(&self, out: &mut String, indent: usize) {
        match self {
            Self::Array(items) if items.is_empty() => out.push_str("[]"),
            Self::Array(items) => {
                let child_indent = indent.saturating_add(2);
                out.push_str("[\n");
                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        out.push_str(",\n");
                    }
                    push_spaces(out, child_indent);
                    item.write_pretty(out, child_indent);
                }
                out.push('\n');
                push_spaces(out, indent);
                out.push(']');
            }
            Self::Object(map) if map.is_empty() => out.push_str("{}"),
            Self::Object(map) => {
                let child_indent = indent.saturating_add(2);
                out.push_str("{\n");
                for (idx, (key, val)) in map.iter().enumerate() {
                    if idx > 0 {
                        out.push_str(",\n");
                    }
                    push_spaces(out, child_indent);
                    write_escaped_string(key, out);
                    out.push_str(": ");
                    val.write_pretty(out, child_indent);
                }
                out.push('\n');
                push_spaces(out, indent);
                out.push('}');
            }
            _ => self.write_compact(out),
        }
    }
}

impl From<bool> for JsonValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for JsonValue {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<u64> for JsonValue {
    fn from(value: u64) -> Self {
        match i64::try_from(value) {
            Ok(signed) => Self::Integer(signed),
            Err(_) => Self::Unsigned(value),
        }
    }
}

impl From<u32> for JsonValue {
    fn from(value: u32) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<String> for JsonValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&str> for JsonValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl<T: Into<Self>> From<Option<T>> for JsonValue {
    fn from(value: Option<T>) -> Self {
        match value {
            Some(inner) => inner.into(),
            None => Self::Null,
        }
    }
}

/// Parses a single RFC 8259 JSON document.
///
/// # Errors
///
/// Returns [`UsageError::InvalidJson`] when the input is malformed, exceeds
/// [`MAX_JSON_DEPTH`], or contains trailing non-whitespace tokens.
pub fn parse_json(input: &str) -> Result<JsonValue, UsageError> {
    parse_document(input, false)
}

/// Parse an evidence document without silently overwriting a prior field.
///
/// # Errors
///
/// Returns a JSON error for duplicate decoded keys or invalid JSON.
pub fn parse_unique_json(input: &str) -> Result<JsonValue, UsageError> {
    parse_document(input, true)
}

fn parse_document(input: &str, reject_duplicates: bool) -> Result<JsonValue, UsageError> {
    let mut parser = Parser::new(input, reject_duplicates);
    let value = parser.parse_value(0)?;
    parser.skip_whitespace();
    if let Some(byte) = parser.peek() {
        return Err(parser.err(&format!("unexpected trailing byte 0x{byte:02x}")));
    }
    Ok(value)
}

/// Parses a newline-delimited JSON (NDJSON / JSONL) stream, skipping blank lines.
///
/// # Errors
///
/// Returns [`UsageError::InvalidJson`] if any non-empty line is not valid JSON.
pub fn parse_ndjson(input: &str) -> Result<Vec<JsonValue>, UsageError> {
    let mut values = Vec::new();
    for (idx, line) in input.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val = parse_json(trimmed).map_err(|err| {
            let line_no = idx.saturating_add(1);
            UsageError::InvalidJson {
                detail: format!("line {line_no}: {err}"),
            }
        })?;
        values.push(val);
    }
    Ok(values)
}

fn push_spaces(out: &mut String, count: usize) {
    for _ in 0..count {
        out.push(' ');
    }
}

fn write_float(value: f64, out: &mut String) {
    if value.is_finite() {
        let rendered = value.to_string();
        if let Some(canonical) = canonicalize_jq_decimal(&rendered) {
            out.push_str(&canonical);
        } else {
            out.push_str(&rendered);
        }
    } else {
        out.push_str("null");
    }
}

fn float_to_i64(value: f64) -> Option<i64> {
    if !value.is_finite() || value.fract() != 0.0 || value.abs() > 1e20 {
        return None;
    }
    if value == 0.0 {
        return Some(0);
    }
    format!("{value:.0}").parse::<i64>().ok()
}

fn float_to_u64(value: f64) -> Option<u64> {
    if !value.is_finite() || value.fract() != 0.0 || value < 0.0 || value > 1e20 {
        return None;
    }
    if value == 0.0 {
        return Some(0);
    }
    format!("{value:.0}").parse::<u64>().ok()
}

fn decimal_to_integer_string(raw: &str) -> Option<(bool, String)> {
    let (negative, unsigned_part) = match raw.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    let (mantissa, exp) = match unsigned_part
        .split_once('E')
        .or_else(|| unsigned_part.split_once('e'))
    {
        Some((m, e_str)) => (m, e_str.parse::<i64>().ok()?),
        None => (unsigned_part, 0i64),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let frac_len = i64::try_from(frac_part.len()).ok()?;
    let mut digits = String::with_capacity(int_part.len().saturating_add(frac_part.len()));
    digits.push_str(int_part);
    digits.push_str(frac_part);

    let trimmed_leading = digits.trim_start_matches('0');
    if trimmed_leading.is_empty() {
        return Some((false, String::from("0")));
    }

    let trimmed = trimmed_leading.trim_end_matches('0');
    let trailing_zeros = i64::try_from(trimmed_leading.len().checked_sub(trimmed.len())?).ok()?;
    let scale = exp.checked_sub(frac_len)?.checked_add(trailing_zeros)?;
    if scale < 0 {
        return None;
    }
    let scale_usize = usize::try_from(scale).ok()?;
    let total_len = trimmed.len().checked_add(scale_usize)?;
    if total_len > 20 {
        return None;
    }

    let mut out = String::with_capacity(total_len.saturating_add(usize::from(negative)));
    if negative {
        out.push('-');
    }
    out.push_str(trimmed);
    for _ in 0..scale_usize {
        out.push('0');
    }
    Some((negative, out))
}

fn decimal_to_i64(raw: &str) -> Option<i64> {
    let (_, int_str) = decimal_to_integer_string(raw)?;
    int_str.parse::<i64>().ok()
}

fn decimal_to_u64(raw: &str) -> Option<u64> {
    let (negative, int_str) = decimal_to_integer_string(raw)?;
    if negative {
        return None;
    }
    int_str.parse::<u64>().ok()
}

/// Canonicalizes a valid RFC 8259 JSON number token using IEEE 754-2008 / `decNumberToString`
/// (`jq -cS`) scientific-string rules.
fn canonicalize_jq_decimal(token: &str) -> Option<String> {
    let (negative, unsigned_part) = match token.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, token),
    };
    let (mantissa, exp) = match unsigned_part
        .split_once('E')
        .or_else(|| unsigned_part.split_once('e'))
    {
        Some((m, e_str)) => (m, e_str.parse::<i64>().ok()?),
        None => (unsigned_part, 0i64),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let frac_len = i64::try_from(frac_part.len()).ok()?;
    let scale = exp.checked_sub(frac_len)?;

    let mut combined = String::with_capacity(int_part.len().saturating_add(frac_part.len()));
    combined.push_str(int_part);
    combined.push_str(frac_part);
    let sig_digits = match combined.trim_start_matches('0') {
        "" => "0",
        non_empty => non_empty,
    };

    let sig_len_minus_one = i64::try_from(sig_digits.len().checked_sub(1)?).ok()?;
    let adjusted_exp = scale.checked_add(sig_len_minus_one)?;

    let mut out = String::new();
    if negative {
        out.push('-');
    }

    if scale <= 0 && adjusted_exp >= -6 {
        if scale == 0 {
            out.push_str(sig_digits);
        } else {
            let neg_scale = usize::try_from(scale.checked_neg()?).ok()?;
            if neg_scale < sig_digits.len() {
                let split_at = sig_digits.len().checked_sub(neg_scale)?;
                let (head, tail) = sig_digits.split_at(split_at);
                out.push_str(head);
                out.push('.');
                out.push_str(tail);
            } else {
                out.push_str("0.");
                let leading_zeros = neg_scale.checked_sub(sig_digits.len())?;
                for _ in 0..leading_zeros {
                    out.push('0');
                }
                out.push_str(sig_digits);
            }
        }
    } else {
        let mut chars = sig_digits.chars();
        let first = chars.next()?;
        out.push(first);
        let rest = chars.as_str();
        if !rest.is_empty() {
            out.push('.');
            out.push_str(rest);
        }
        out.push('E');
        if adjusted_exp >= 0 {
            out.push('+');
            out.push_str(&adjusted_exp.to_string());
        } else {
            out.push_str(&adjusted_exp.to_string());
        }
    }

    Some(out)
}

fn write_escaped_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => {
                let code = u32::from(c);
                let _ = fmt::Write::write_fmt(out, format_args!("\\u{code:04x}"));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct Parser<'a> {
    reject_duplicates: bool,
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    const fn new(src: &'a str, reject_duplicates: bool) -> Self {
        Self {
            reject_duplicates,
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let byte = self.bytes.get(self.pos).copied()?;
        self.pos = self.pos.saturating_add(1);
        Some(byte)
    }

    fn err(&self, detail: &str) -> UsageError {
        UsageError::InvalidJson {
            detail: format!("at byte {}: {detail}", self.pos),
        }
    }

    fn skip_whitespace(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos = self.pos.saturating_add(1);
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, UsageError> {
        if depth > MAX_JSON_DEPTH {
            return Err(self.err(&format!(
                "maximum nesting depth ({MAX_JSON_DEPTH}) exceeded"
            )));
        }
        self.skip_whitespace();
        let Some(byte) = self.peek() else {
            return Err(self.err("unexpected end of input"));
        };
        match byte {
            b'n' => self.parse_literal(b"null", JsonValue::Null),
            b't' => self.parse_literal(b"true", JsonValue::Bool(true)),
            b'f' => self.parse_literal(b"false", JsonValue::Bool(false)),
            b'"' => self.parse_string().map(JsonValue::String),
            b'[' => self.parse_array(depth),
            b'{' => self.parse_object(depth),
            b'-' | b'0'..=b'9' => self.parse_number(),
            other => Err(self.err(&format!("unexpected byte 0x{other:02x}"))),
        }
    }

    fn parse_literal(
        &mut self,
        expected: &[u8],
        value: JsonValue,
    ) -> Result<JsonValue, UsageError> {
        for &exp in expected {
            match self.next_byte() {
                Some(got) if got == exp => {}
                _ => return Err(self.err("invalid JSON literal")),
            }
        }
        Ok(value)
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, UsageError> {
        let _ = self.next_byte(); // '['
        let next_depth = depth
            .checked_add(1)
            .ok_or_else(|| self.err("nesting depth overflow"))?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            let _ = self.next_byte();
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(next_depth)?);
            self.skip_whitespace();
            match self.next_byte() {
                Some(b',') => {}
                Some(b']') => return Ok(JsonValue::Array(items)),
                _ => return Err(self.err("expected ',' or ']' in array")),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, UsageError> {
        let _ = self.next_byte(); // '{'
        let next_depth = depth
            .checked_add(1)
            .ok_or_else(|| self.err("nesting depth overflow"))?;
        let mut map = BTreeMap::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            let _ = self.next_byte();
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_whitespace();
            if self.peek() != Some(b'"') {
                return Err(self.err("expected string key in object"));
            }
            let key = self.parse_string()?;
            self.skip_whitespace();
            if self.next_byte() != Some(b':') {
                return Err(self.err("expected ':' after object key"));
            }
            let value = self.parse_value(next_depth)?;
            if map.insert(key, value).is_some() && self.reject_duplicates {
                return Err(self.err("duplicate object key"));
            }
            self.skip_whitespace();
            match self.next_byte() {
                Some(b',') => {}
                Some(b'}') => return Ok(JsonValue::Object(map)),
                _ => return Err(self.err("expected ',' or '}' in object")),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, UsageError> {
        let _ = self.next_byte(); // '"'
        let mut out = String::new();
        let mut chunk_start = self.pos;
        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    let segment = self
                        .src
                        .get(chunk_start..self.pos)
                        .ok_or_else(|| self.err("invalid UTF-8 boundary"))?;
                    out.push_str(segment);
                    let _ = self.next_byte();
                    return Ok(out);
                }
                b'\\' => {
                    let segment = self
                        .src
                        .get(chunk_start..self.pos)
                        .ok_or_else(|| self.err("invalid UTF-8 boundary"))?;
                    out.push_str(segment);
                    let _ = self.next_byte();
                    let escaped = self.parse_escape()?;
                    out.push(escaped);
                    chunk_start = self.pos;
                }
                0x00..=0x1F => {
                    return Err(self.err("unescaped control character in string"));
                }
                _ => {
                    self.pos = self.pos.saturating_add(1);
                }
            }
        }
        Err(self.err("unterminated JSON string"))
    }

    fn parse_escape(&mut self) -> Result<char, UsageError> {
        let Some(esc) = self.next_byte() else {
            return Err(self.err("unterminated escape sequence"));
        };
        match esc {
            b'"' => Ok('"'),
            b'\\' => Ok('\\'),
            b'/' => Ok('/'),
            b'b' => Ok('\u{08}'),
            b'f' => Ok('\u{0C}'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            b'u' => self.parse_unicode_escape(),
            other => Err(self.err(&format!("invalid escape character 0x{other:02x}"))),
        }
    }

    fn parse_unicode_escape(&mut self) -> Result<char, UsageError> {
        let code_unit = self.parse_hex4()?;
        if (0xD800..=0xDBFF).contains(&code_unit) {
            if self.next_byte() != Some(b'\\') || self.next_byte() != Some(b'u') {
                return Err(self.err("high surrogate missing low surrogate"));
            }
            let low = self.parse_hex4()?;
            if !(0xDC00..=0xDFFF).contains(&low) {
                return Err(self.err("invalid low surrogate code unit"));
            }
            let high_part = u32::from(code_unit.saturating_sub(0xD800));
            let low_part = u32::from(low.saturating_sub(0xDC00));
            let combined = high_part
                .checked_shl(10)
                .and_then(|shifted| shifted.checked_add(low_part))
                .and_then(|sum| sum.checked_add(0x1_0000))
                .ok_or_else(|| self.err("surrogate arithmetic overflow"))?;
            char::from_u32(combined).ok_or_else(|| self.err("invalid unicode scalar"))
        } else if (0xDC00..=0xDFFF).contains(&code_unit) {
            Err(self.err("unpaired low surrogate"))
        } else {
            char::from_u32(u32::from(code_unit)).ok_or_else(|| self.err("invalid unicode scalar"))
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, UsageError> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            let Some(b) = self.next_byte() else {
                return Err(self.err("truncated \\uXXXX escape"));
            };
            let digit: u16 = match b {
                b'0'..=b'9' => u16::from(b.saturating_sub(b'0')),
                b'a'..=b'f' => u16::from(b.saturating_sub(b'a')).saturating_add(10),
                b'A'..=b'F' => u16::from(b.saturating_sub(b'A')).saturating_add(10),
                _ => return Err(self.err("invalid hex digit in \\uXXXX escape")),
            };
            value = value
                .checked_shl(4)
                .and_then(|shifted| shifted.checked_add(digit))
                .ok_or_else(|| self.err("hex escape overflow"))?;
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<JsonValue, UsageError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            let _ = self.next_byte();
        }
        match self.next_byte() {
            Some(b'0') => {}
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    let _ = self.next_byte();
                }
            }
            _ => return Err(self.err("invalid number integer part")),
        }

        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            let _ = self.next_byte();
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.err("expected digit after decimal point"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                let _ = self.next_byte();
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            let _ = self.next_byte();
            if matches!(self.peek(), Some(b'+' | b'-')) {
                let _ = self.next_byte();
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.err("expected digit in number exponent"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                let _ = self.next_byte();
            }
        }

        let token = self
            .src
            .get(start..self.pos)
            .ok_or_else(|| self.err("invalid number slice"))?;

        if !is_float && token != "-0" {
            if let Ok(signed) = token.parse::<i64>() {
                return Ok(JsonValue::Integer(signed));
            }
            if let Ok(unsigned) = token.parse::<u64>() {
                return Ok(JsonValue::Unsigned(unsigned));
            }
        }

        let float_val = token
            .parse::<f64>()
            .map_err(|_| self.err(&format!("invalid floating point number '{token}'")))?;
        if !float_val.is_finite() {
            return Err(self.err(&format!("non-finite number '{token}'")));
        }
        if let Some(canonical) = canonicalize_jq_decimal(token) {
            if !canonical.contains('.') && !canonical.contains('E') && canonical != "-0" {
                if let Ok(signed) = canonical.parse::<i64>() {
                    return Ok(JsonValue::Integer(signed));
                }
                if let Ok(unsigned) = canonical.parse::<u64>() {
                    return Ok(JsonValue::Unsigned(unsigned));
                }
            }
            return Ok(JsonValue::Decimal(canonical));
        }
        Ok(JsonValue::Float(float_val))
    }
}

#[cfg(test)]
mod tests {
    use super::{JsonValue, MAX_JSON_DEPTH, parse_json, parse_ndjson};

    #[test]
    fn compact_serialization_sorts_object_keys_deterministically() {
        let parsed = parse_json(r#"{"z": 1, "a": [true, null, "hi\n\"ok\""], "m": -42}"#)
            .expect("valid json");
        assert_eq!(
            parsed.to_compact_string(),
            r#"{"a":[true,null,"hi\n\"ok\""],"m":-42,"z":1}"#
        );
    }

    #[test]
    fn parses_unicode_surrogate_pairs_and_escapes() {
        let parsed = parse_json(r#""\uD83D\uDE80 \u0041""#).expect("valid surrogate pair");
        assert_eq!(parsed, JsonValue::String("🚀 A".to_owned()));
    }

    #[test]
    fn rejects_excessive_nesting_depth_without_stack_overflow() {
        let mut deep = String::new();
        for _ in 0..=MAX_JSON_DEPTH + 4 {
            deep.push('[');
        }
        for _ in 0..=MAX_JSON_DEPTH + 4 {
            deep.push(']');
        }
        let err = parse_json(&deep).expect_err("must reject excessive depth");
        assert!(err.to_string().contains("depth"));
    }

    #[test]
    fn parses_ndjson_skipping_blank_lines() {
        let vals = parse_ndjson("\n{\"a\":1}\n\n{\"b\":2}\n").expect("valid ndjson");
        assert_eq!(vals.len(), 2);
        assert_eq!(vals[0].get("a").and_then(JsonValue::as_i64), Some(1));
        assert_eq!(vals[1].get("b").and_then(JsonValue::as_i64), Some(2));
    }
}
