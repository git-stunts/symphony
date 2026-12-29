//! Minimal std-only RFC 8259 JSON parser for adapter boundary outputs.
//!
//! Used internally by `locks` and `taskalisk` to parse JSONL records without
//! adding external dependencies.

use std::collections::BTreeMap;

const MAX_DEPTH: usize = 64;

/// Parsed JSON value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    pub(crate) fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&JsonValue> {
        self.as_object()?.get(key)
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

/// Parses a single RFC 8259 JSON document.
pub(crate) fn parse(input: &str) -> Result<JsonValue, String> {
    let mut parser = Parser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    parser.skip_ws();
    let value = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(format!("trailing characters at byte {}", parser.pos));
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let byte = self.bytes.get(self.pos).copied()?;
        self.pos = self.pos.saturating_add(1);
        Some(byte)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos = self.pos.saturating_add(1);
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > MAX_DEPTH {
            return Err(String::from("json nesting depth exceeded"));
        }
        self.skip_ws();
        let Some(byte) = self.peek() else {
            return Err(String::from("unexpected end of json input"));
        };
        match byte {
            b'n' => self.parse_literal(b"null").map(|()| JsonValue::Null),
            b't' => self.parse_literal(b"true").map(|()| JsonValue::Bool(true)),
            b'f' => self
                .parse_literal(b"false")
                .map(|()| JsonValue::Bool(false)),
            b'"' => self.parse_string().map(JsonValue::String),
            b'[' => self.parse_array(depth),
            b'{' => self.parse_object(depth),
            b'-' | b'0'..=b'9' => self.parse_number().map(JsonValue::Number),
            other => Err(format!(
                "unexpected byte 0x{other:02x} at offset {}",
                self.pos
            )),
        }
    }

    fn parse_literal(&mut self, expected: &[u8]) -> Result<(), String> {
        let end = self
            .pos
            .checked_add(expected.len())
            .ok_or_else(|| String::from("offset overflow"))?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| String::from("unexpected end of literal"))?;
        if slice != expected {
            return Err(format!("invalid literal at byte {}", self.pos));
        }
        self.pos = end;
        Ok(())
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.next_byte() != Some(b'"') {
            return Err(format!("expected '\"' at byte {}", self.pos));
        }
        let mut out = String::new();
        while let Some(b) = self.next_byte() {
            match b {
                b'"' => return Ok(out),
                b'\\' => self.parse_escape(&mut out)?,
                0x00..=0x1f => {
                    return Err(format!("unescaped control byte at offset {}", self.pos));
                }
                _ => {
                    let start = self.pos.saturating_sub(1);
                    let mut end = self.pos;
                    while let Some(next) = self.peek() {
                        if next == b'"' || next == b'\\' || next < 0x20 {
                            break;
                        }
                        self.pos = self.pos.saturating_add(1);
                        end = self.pos;
                    }
                    let slice = self
                        .bytes
                        .get(start..end)
                        .ok_or_else(|| String::from("slice bounds error"))?;
                    let text = std::str::from_utf8(slice)
                        .map_err(|_| String::from("invalid utf-8 in json string"))?;
                    out.push_str(text);
                }
            }
        }
        Err(String::from("unterminated json string"))
    }

    fn parse_escape(&mut self, out: &mut String) -> Result<(), String> {
        let esc = self
            .next_byte()
            .ok_or_else(|| String::from("unterminated escape sequence"))?;
        match esc {
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'/' => out.push('/'),
            b'b' => out.push('\u{0008}'),
            b'f' => out.push('\u{000c}'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'u' => {
                let code = self.parse_hex4()?;
                let ch = if (0xd800..=0xdbff).contains(&code) {
                    if self.next_byte() != Some(b'\\') || self.next_byte() != Some(b'u') {
                        return Err(String::from("missing low surrogate in \\u escape"));
                    }
                    let low = self.parse_hex4()?;
                    if !(0xdc00..=0xdfff).contains(&low) {
                        return Err(String::from("invalid low surrogate in \\u escape"));
                    }
                    let high_part = u32::from(code.saturating_sub(0xd800));
                    let low_part = u32::from(low.saturating_sub(0xdc00));
                    let scalar = 0x10000_u32
                        .saturating_add(high_part << 10)
                        .saturating_add(low_part);
                    char::from_u32(scalar)
                        .ok_or_else(|| String::from("invalid unicode surrogate pair"))?
                } else {
                    char::from_u32(u32::from(code))
                        .ok_or_else(|| String::from("invalid unicode scalar"))?
                };
                out.push(ch);
            }
            other => return Err(format!("invalid escape '\\x{other:02x}'")),
        }
        Ok(())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let mut value = 0_u16;
        for _ in 0..4 {
            let b = self
                .next_byte()
                .ok_or_else(|| String::from("truncated \\u escape"))?;
            let digit = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a').saturating_add(10),
                b'A'..=b'F' => u16::from(b - b'A').saturating_add(10),
                _ => return Err(String::from("invalid hex digit in \\u escape")),
            };
            value = value.saturating_mul(16).saturating_add(digit);
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<String, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos = self.pos.saturating_add(1);
        }
        match self.peek() {
            Some(b'0') => self.pos = self.pos.saturating_add(1),
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos = self.pos.saturating_add(1);
                }
            }
            _ => return Err(format!("invalid number at byte {}", self.pos)),
        }
        if self.peek() == Some(b'.') {
            self.pos = self.pos.saturating_add(1);
            let frac_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos = self.pos.saturating_add(1);
            }
            if self.pos == frac_start {
                return Err(format!("missing fraction digits at byte {}", self.pos));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos = self.pos.saturating_add(1);
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos = self.pos.saturating_add(1);
            }
            let exp_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos = self.pos.saturating_add(1);
            }
            if self.pos == exp_start {
                return Err(format!("missing exponent digits at byte {}", self.pos));
            }
        }
        let slice = self
            .bytes
            .get(start..self.pos)
            .ok_or_else(|| String::from("number slice error"))?;
        let text =
            std::str::from_utf8(slice).map_err(|_| String::from("invalid utf-8 in number"))?;
        Ok(text.to_owned())
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos = self.pos.saturating_add(1);
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos = self.pos.saturating_add(1);
            return Ok(JsonValue::Array(items));
        }
        let next_depth = depth.saturating_add(1);
        loop {
            items.push(self.parse_value(next_depth)?);
            self.skip_ws();
            match self.next_byte() {
                Some(b',') => {}
                Some(b']') => return Ok(JsonValue::Array(items)),
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos = self.pos.saturating_add(1);
        self.skip_ws();
        let mut map = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.pos = self.pos.saturating_add(1);
            return Ok(JsonValue::Object(map));
        }
        let next_depth = depth.saturating_add(1);
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.next_byte() != Some(b':') {
                return Err(format!("expected ':' at byte {}", self.pos));
            }
            let val = self.parse_value(next_depth)?;
            map.insert(key, val);
            self.skip_ws();
            match self.next_byte() {
                Some(b',') => {}
                Some(b'}') => return Ok(JsonValue::Object(map)),
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_object_with_escapes_and_booleans() {
        let raw = r#"{"_schema":{"id":"taskalisk.plan"},"ok":true,"path":"a\/b \"c\" \u0041"}"#;
        let val = parse(raw).unwrap_or(JsonValue::Null);
        assert_eq!(
            val.get("_schema")
                .and_then(|s| s.get("id"))
                .and_then(JsonValue::as_str),
            Some("taskalisk.plan")
        );
        assert_eq!(val.get("ok").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(
            val.get("path").and_then(JsonValue::as_str),
            Some("a/b \"c\" A")
        );
    }

    #[test]
    fn rejects_excessive_nesting_depth() {
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 4), "]".repeat(MAX_DEPTH + 4));
        assert!(parse(&deep).is_err());
    }
}
