//! Deterministic JSON serialization used as the manifest signing payload.
//!
//! Canonical JSON is compact UTF-8 JSON with object keys sorted by Unicode
//! code point (Rust `BTreeMap` ordering for `String`), no insignificant
//! whitespace, and standard JSON string escaping (as produced by `serde_json`).
//! Arrays keep their order. The canonical form covers the `manifest` value
//! only; the `signature` envelope field is excluded.

use serde_json::Value;

/// Serialize a JSON value to its canonical byte representation.
pub fn canonical_json_bytes(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    write_value(value, &mut out);
    out
}

fn write_value(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(number) => out.extend_from_slice(number.to_string().as_bytes()),
        Value::String(string) => write_string(string, out),
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    out.push(b',');
                }
                write_value(item, out);
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by_key(|(key, _)| key.as_str());
            out.push(b'{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index != 0 {
                    out.push(b',');
                }
                write_string(key, out);
                out.push(b':');
                write_value(item, out);
            }
            out.push(b'}');
        }
    }
}

fn write_string(string: &str, out: &mut Vec<u8>) {
    let encoded = serde_json::to_string(string).expect("serializing a Rust string cannot fail");
    out.extend_from_slice(encoded.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sorts_nested_object_keys_and_removes_whitespace() {
        let value = json!({
            "z": [3, {"b": true, "a": null}],
            "a": {"two": 2, "one": "hello\nworld"},
        });
        assert_eq!(
            String::from_utf8(canonical_json_bytes(&value)).unwrap(),
            r#"{"a":{"one":"hello\nworld","two":2},"z":[3,{"a":null,"b":true}]}"#
        );
    }

    #[test]
    fn ignores_input_key_order_and_whitespace() {
        let pretty: Value =
            serde_json::from_str("{ \"b\": 1,\n \"a\": { \"y\": 2, \"x\": 3 } }").unwrap();
        let compact: Value = serde_json::from_str(r#"{"b":1,"a":{"y":2,"x":3}}"#).unwrap();
        assert_eq!(
            canonical_json_bytes(&pretty),
            canonical_json_bytes(&compact)
        );
    }
}
