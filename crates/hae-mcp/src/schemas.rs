//! MCP schemas describe the response envelope, including execution errors.
use hae_exec::CommandDescriptor;
use serde_json::{json, Value};

/// Normalize schema-valued positions only. Never rewrite examples/default data.
/// Bare true becomes {}, and nullable type arrays become explicit anyOf branches.
pub fn portable_schema(schema: &mut Value) {
    if schema == &Value::Bool(true) || schema.as_object().is_some_and(|o| o.is_empty()) {
        // Explicit union preserves the any-JSON contract without portability
        // warnings for boolean schemas or object literals with no keywords.
        *schema = json!({"anyOf":[{"type":"object"},{"type":"array"},{"type":"string"},{"type":"number"},{"type":"boolean"},{"type":"null"}]});
        return;
    }
    let Some(object) = schema.as_object_mut() else {
        return;
    };
    for key in [
        "properties",
        "$defs",
        "patternProperties",
        "dependentSchemas",
    ] {
        if let Some(values) = object.get_mut(key).and_then(Value::as_object_mut) {
            for child in values.values_mut() {
                portable_schema(child);
            }
        }
    }
    for key in [
        "items",
        "additionalProperties",
        "unevaluatedProperties",
        "contains",
        "not",
        "if",
        "then",
        "else",
        "propertyNames",
    ] {
        if let Some(child) = object.get_mut(key) {
            portable_schema(child);
        }
    }
    for key in ["anyOf", "oneOf", "allOf", "prefixItems"] {
        if let Some(children) = object.get_mut(key).and_then(Value::as_array_mut) {
            for child in children {
                portable_schema(child);
            }
        }
    }
    if let Some(types) = object.get("type").and_then(Value::as_array).cloned() {
        object.remove("type");
        let branches =
            json!({"anyOf":types.into_iter().map(|t| json!({"type":t})).collect::<Vec<_>>()});
        // Preserve pre-existing composition constraints as an intersection.
        if object.contains_key("anyOf") {
            object
                .entry("allOf")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap()
                .push(branches);
        } else {
            object.insert("anyOf".into(), branches["anyOf"].clone());
        }
    }
}

/// Parts every edit reports the same way. Spelling them out in each edit tool
/// was a third of `tools/list`; `command_describe` has the full shape.
const SHARED_REPORTS: [&str; 3] = ["intents", "resourceChanges", "stale"];

/// Drop what only documents the value: texts and the bounds of Rust integers.
fn without_notes(schema: &mut Value) {
    match schema {
        Value::Object(object) => {
            for text in ["description", "title"] {
                if object.get(text).is_some_and(Value::is_string) {
                    object.remove(text);
                }
            }
            for bound in ["minimum", "maximum"] {
                if object.get(bound).is_some_and(Value::is_number) {
                    object.remove(bound);
                }
            }
            object.values_mut().for_each(without_notes);
        }
        Value::Array(items) => items.iter_mut().for_each(without_notes),
        _ => {}
    }
}

/// Remove definitions nothing refers to any more.
fn drop_unused_definitions(schema: &mut Value) {
    loop {
        let Some(names) = schema["$defs"].as_object() else {
            return;
        };
        let text = schema.to_string();
        let used = |name: &String| text.contains(&format!("\"#/$defs/{name}\""));
        let unused: Vec<String> = names.keys().filter(|n| !used(n)).cloned().collect();
        if unused.is_empty() {
            return;
        }
        for name in unused {
            schema["$defs"].as_object_mut().unwrap().remove(&name);
        }
    }
}

/// The registry's result schema with the same fields, types and `required`,
/// minus texts and the inside of [`SHARED_REPORTS`]: every client downloads all
/// of these at the start of a session. The promised schema is the full one in
/// `command_describe`.
fn compact_result(d: &CommandDescriptor) -> Value {
    let mut result = d.output_schema.clone();
    if d.mutates_content {
        for name in SHARED_REPORTS {
            if let Some(property) = result["properties"].get_mut(name) {
                *property = match property["type"].as_str() {
                    Some("array") => json!({"type":"array","items":{"type":"object"}}),
                    _ => json!({"anyOf":[{"type":"object"},{"type":"null"}]}),
                };
            }
        }
    }
    without_notes(&mut result);
    drop_unused_definitions(&mut result);
    result
}

pub fn output_schema(d: &CommandDescriptor) -> Value {
    let mut result = compact_result(d);
    let definitions = result.as_object_mut().and_then(|o| {
        o.remove("$schema");
        o.remove("$defs")
    });
    let mut schema = json!({
        "$schema":"https://json-schema.org/draft/2020-12/schema",
        "type":"object",
        "properties":{
            "schemaVersion":{"type":"integer","const":1},
            "sessionId":{"type":"string"},
            "requestId":{"type":"string"},
            "command":{"type":"string","const":d.name},
            "ok":{"type":"boolean"},
            "replayed":{"type":"boolean"},
            "result":result,
            "diagnostics":{"type":"array","items":{
                "type":"object",
                "properties":{
                    "code":{"type":"string"},"severity":{"type":"string"},
                    "stage":{"type":"string"},"message":{"type":"string"},
                    "target":{"type":"string"},"reason":{"type":"string"},"detail":{}
                },
                "required":["code","severity","stage","message"],
                "additionalProperties":false
            }}
        },
        "required":["schemaVersion","sessionId","command","ok","replayed"],
        "additionalProperties":false,
        "allOf":[{"if":{"properties":{"ok":{"const":true}}},"then":{"required":["result"]}}]
    });
    if let Some(definitions) = definitions {
        schema["$defs"] = definitions;
    }
    portable_schema(&mut schema);
    schema
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalization_keeps_default_data_and_nullability() {
        let mut schema = json!({"type":["string","null"],"default":true,"examples":[true],"properties":{"params":true}});
        portable_schema(&mut schema);
        assert_eq!(schema["anyOf"], json!([{"type":"string"},{"type":"null"}]));
        assert!(schema["properties"]["params"]["anyOf"].is_array());
        assert_eq!(schema["default"], true);
        assert_eq!(schema["examples"], json!([true]));
    }
}
