//! Canonical JSON and payload hashing.
//!
//! Switchyard hashes command and effect payloads over RFC 8785 canonical JSON
//! (JCS), UTF-8, then SHA-256 (`docs/rust-first/runtime-protocol.md`). Its S1
//! implementation covers null, booleans, strings, arrays, objects and
//! integers and rejects non-integer numbers. This module does the same, so a
//! value that cannot be hashed the Switchyard way is refused here too.

use serde_json::Value;
use sha2::{Digest, Sha256};

/// Why a value has no canonical form here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanonError {
    /// A number that is not an integer. JCS needs ES6 number text for it,
    /// which this subset (like Switchyard S1) does not invent.
    NonInteger(String),
}

impl std::fmt::Display for CanonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonInteger(text) => {
                write!(f, "non-integer number `{text}` has no canonical form")
            }
        }
    }
}

impl std::error::Error for CanonError {}

/// The canonical text of `value`: object keys sorted by UTF-16 code units,
/// no insignificant whitespace, integers only.
pub fn canonical(value: &Value) -> Result<String, CanonError> {
    let mut out = String::new();
    write_value(value, &mut out)?;
    Ok(out)
}

fn write_value(value: &Value, out: &mut String) -> Result<(), CanonError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                out.push_str(&number.to_string());
            } else {
                return Err(CanonError::NonInteger(number.to_string()));
            }
        }
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            // Sorted explicitly: `serde_json`'s map order depends on the
            // `preserve_order` feature, which another crate in a build may
            // turn on.
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(key, _)| key.encode_utf16().collect::<Vec<u16>>());
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(key, out);
                out.push(':');
                write_value(item, out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

/// A JSON string as JCS writes it: the two-character escapes for `"`, `\`,
/// backspace, form feed, newline, carriage return and tab, `\u00xx` in lower
/// case for the other control characters, everything else verbatim.
fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// Lower-case hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// `sha256:<hex>` over the canonical text of `value`.
pub fn payload_hash(value: &Value) -> Result<String, CanonError> {
    Ok(format!(
        "sha256:{}",
        sha256_hex(canonical(value)?.as_bytes())
    ))
}

/// `sha256:<hex>` over raw bytes, for content that is hashed as stored.
pub fn bytes_hash(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_are_sorted_and_whitespace_is_dropped() {
        let value = json!({"b": 1, "a": [true, null, "x"], "aa": {"z": -3, "y": 0}});
        assert_eq!(
            canonical(&value).unwrap(),
            r#"{"a":[true,null,"x"],"aa":{"y":0,"z":-3},"b":1}"#
        );
    }

    #[test]
    fn key_order_is_utf16_code_units() {
        // U+10000 encodes as the surrogate pair D800 DC00, which sorts
        // before U+E000 in UTF-16 and after it in UTF-8.
        let value = json!({"\u{e000}": 1, "\u{10000}": 2});
        assert_eq!(
            canonical(&value).unwrap(),
            "{\"\u{10000}\":2,\"\u{e000}\":1}"
        );
    }

    #[test]
    fn strings_use_the_jcs_escapes() {
        let value = json!("a\"b\\c\n\u{01}\u{7f}é");
        assert_eq!(
            canonical(&value).unwrap(),
            "\"a\\\"b\\\\c\\n\\u0001\u{7f}é\""
        );
    }

    #[test]
    fn non_integers_are_refused() {
        assert_eq!(
            canonical(&json!({"t": 0.5})),
            Err(CanonError::NonInteger("0.5".to_owned()))
        );
    }

    #[test]
    fn equal_values_hash_equal_whatever_their_key_order() {
        let a: Value = serde_json::from_str(r#"{"x":1,"y":2}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"y":2,"x":1}"#).unwrap();
        assert_eq!(payload_hash(&a).unwrap(), payload_hash(&b).unwrap());
        assert_ne!(
            payload_hash(&a).unwrap(),
            payload_hash(&json!({"x": 1, "y": 3})).unwrap()
        );
    }
}
