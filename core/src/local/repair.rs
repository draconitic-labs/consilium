//! Prepare native tool calls. Only the server's structured channel carries actions.
//! Corrections are returned to the model. Never guess intent or complete a write.

use serde::de::{self, Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::{Map, Value};
use std::fmt;

use super::tools::schema_for;

/// All local tools take a flat object. Inspect keys before converting to Value,
/// since normal JSON map deserialization silently keeps the last duplicate.
#[derive(Debug)]
pub(super) struct Arguments(pub Value);

impl<'de> Deserialize<'de> for Arguments {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Arguments;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a JSON object of named tool parameters")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut input: A) -> Result<Arguments, A::Error> {
                let mut args = Map::new();
                while let Some(key) = input.next_key::<String>()? {
                    if !identifier(&key) || args.contains_key(&key) {
                        return Err(de::Error::custom("invalid or duplicate parameter name"));
                    }
                    let value: Value = input.next_value()?;
                    if value.is_object() || value.is_array() {
                        return Err(de::Error::custom("expected scalar tool parameters"));
                    }
                    args.insert(key, value);
                }
                Ok(Arguments(Value::Object(args)))
            }
        }
        deserializer.deserialize_map(Object)
    }
}

/// Draconitic accepts this spelling for function and parameter names.
pub(super) fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

pub(super) fn effectful(name: &str) -> bool {
    !matches!(name, "read_file" | "search" | "list_dir" | "calculate")
}

/// Validate against the same registry advertised to the engine. Error text
/// names the expected parameters and ranges, never the supplied values.
pub(super) fn validate(name: &str, args: &Value) -> Result<(), String> {
    let schema =
        schema_for(name).ok_or("Unknown tool. Use a function advertised for this session.")?;
    let object = args
        .as_object()
        .ok_or("Send one JSON object as arguments.")?;
    let properties = schema["properties"]
        .as_object()
        .ok_or("Missing tool schema.")?;
    if let Some(required) = schema["required"].as_array() {
        let missing: Vec<_> = required
            .iter()
            .filter_map(Value::as_str)
            .filter(|key| !object.contains_key(*key))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "Missing required {name} parameter(s) {}.",
                missing.join(", ")
            ));
        }
    }
    if name == "read_file" && object.contains_key("offset") && object.contains_key("byte_offset") {
        return Err("Specify either offset (line) or byte_offset (byte).".into());
    }
    for (key, value) in object {
        let field = properties.get(key).ok_or_else(|| {
            let keys: Vec<_> = properties.keys().map(String::as_str).collect();
            format!(
                "Unknown parameter for {name}. Use only {}.",
                keys.join(", ")
            )
        })?;
        let kind = field["type"].as_str().ok_or("Missing parameter type.")?;
        match (kind, value) {
            ("string", Value::String(text)) => {
                if let Some(choices) = field["enum"].as_array() {
                    if !choices.contains(value) {
                        return Err(format!("Choose {name}.{key} from {}.", field["enum"]));
                    }
                }
                // Whitespace can be the exact old text in an indentation edit.
                if field["minLength"] == 1
                    && (text.is_empty() || (key != "old_text" && text.trim().is_empty()))
                {
                    return Err(format!("{name}.{key} must be a nonempty string."));
                }
                if let Some(limit) = field["maxLength"].as_u64() {
                    if text.chars().count() as u64 > limit {
                        return Err(format!(
                            "{name}.{key} must have at most {limit} characters."
                        ));
                    }
                }
                if !matches!(key.as_str(), "old_text" | "new_text" | "content")
                    && text.contains('\0')
                {
                    return Err(format!("{name}.{key} cannot contain a NUL character."));
                }
            }
            ("integer", _) => {
                let min = field["minimum"].as_u64().unwrap_or(0);
                let max = field["maximum"].as_u64().unwrap_or(i64::MAX as u64);
                if !value.as_u64().is_some_and(|n| (min..=max).contains(&n)) {
                    return Err(format!(
                        "{name}.{key} must be an unquoted integer from {min} to {max}."
                    ));
                }
            }
            ("boolean", Value::Bool(_)) => (),
            _ => return Err(format!("{name}.{key} must be a JSON {kind}.")),
        }
    }
    Ok(())
}

/// Stable across feature combinations, including serde_json preserve_order.
pub fn canonical_json(value: &Value) -> String {
    let mut value = value.clone();
    value.sort_all_objects();
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_payloads_must_be_complete_unambiguous_flat_objects() {
        for text in [
            "",
            "null",
            "[]",
            "true",
            r#""{}""#,
            r#"{"path":"x","pa\u0074h":"y"}"#,
            r#"{"x<":"value"}"#,
            r#"{"path":"x",}"#,
            r#"{"path":"x""#,
            r#"{"path":[]}"#,
            r#"{"content":{"key":1,"key":2}}"#,
            r#"{} {}"#,
        ] {
            assert!(serde_json::from_str::<Arguments>(text).is_err(), "{text}");
        }
        let args: Arguments = serde_json::from_str(r#"{"path":"例","limit":2}"#).unwrap();
        assert_eq!(canonical_json(&args.0), r#"{"limit":2,"path":"例"}"#);
    }

    #[test]
    fn validates_the_advertised_schema_without_changing_values() {
        for (name, args) in [
            ("write_file", json!({"path":"x","content":""})),
            (
                "edit_file",
                json!({"path":"x","old_text":"  ","new_text":"","replace_all":false}),
            ),
            ("list_dir", json!({})),
            ("bash", json!({"command":"pwd","timeout":900})),
            ("search", json!({"pattern":"^x"})),
            (
                "read_file",
                json!({"path":"x","byte_offset":0,"limit":2000}),
            ),
        ] {
            validate(name, &args).unwrap();
        }
        for (name, args) in [
            ("WriteFile", json!({"path":"x","content":""})),
            ("functions.bash", json!({"command":"pwd"})),
            ("write_file", json!({"path":"/tmp/x"})),
            ("write_file", json!({"path":"   ","content":"x"})),
            ("write_file", json!({"path":"x","content":42})),
            ("write_file", json!({"path":"x","content":null})),
            (
                "edit_file",
                json!({"path":"x","old_text":"","new_text":"y"}),
            ),
            (
                "edit_file",
                json!({"path":"x","old_text":"x","new_text":"y","replace_all":"true"}),
            ),
            ("bash", json!({"command":"pwd","timeout":901})),
            ("bash", json!({"command":"pwd","cwd":""})),
            ("bash", json!({"command":"pwd","timeout":1.0})),
            ("bash", json!({"command":"pwd","timeout":"1"})),
            ("bash", json!({"command":" "})),
            ("list_dir", json!({"path":"x\0y"})),
            ("search", json!({"pattern":""})),
            ("search", json!({"pattern":"x","file":"private"})),
            ("read_file", json!({"path":"x","offset":1,"byte_offset":0})),
            ("read_file", json!({"path":"x","offset":0})),
            ("read_file", json!({"path":"x","limit":2001})),
            ("read_file", json!({"path":"x","offset":u64::MAX})),
            ("calculate", json!({"expressions":["1/3"]})),
            ("calculate", json!({"expressions":"2".repeat(321)})),
        ] {
            let error = validate(name, &args).unwrap_err();
            assert!(!error.contains("private"));
        }
        for name in crate::local::tools::TOOL_NAMES {
            assert_eq!(
                effectful(name),
                matches!(name, "bash" | "write_file" | "edit_file")
            );
        }
    }
}
