//! A small JSON Schema check for the keywords the registry generates. With
//! `strict`, a property the schema does not declare is a violation too: a
//! result field missing from the schema would be a field nobody promised.

use serde_json::Value;

pub fn violations(root: &Value, value: &Value, strict: bool) -> Vec<String> {
    let mut out = Vec::new();
    check(root, root, value, strict, "$", &mut out);
    out
}

fn is_type(value: &Value, name: &str) -> bool {
    match name {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "number" => value.is_number(),
        "integer" => value.is_u64() || value.is_i64(),
        other => panic!("unknown schema type {other}"),
    }
}

fn check(root: &Value, schema: &Value, v: &Value, strict: bool, at: &str, out: &mut Vec<String>) {
    let Some(s) = schema.as_object() else {
        if schema == &Value::Bool(false) {
            out.push(format!("{at}: not allowed"));
        }
        return;
    };
    let passes = |sub: &Value, strict: bool| {
        let mut inner = Vec::new();
        check(root, sub, v, strict, at, &mut inner);
        inner.is_empty()
    };
    if let Some(name) = s.get("$ref").and_then(Value::as_str) {
        let target = root
            .pointer(name.trim_start_matches('#'))
            .unwrap_or_else(|| panic!("dangling {name}"));
        check(root, target, v, strict, at, out);
    }
    let types: Vec<&str> = match s.get("type") {
        Some(Value::String(t)) => vec![t],
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !types.is_empty() && !types.iter().any(|t| is_type(v, t)) {
        out.push(format!("{at}: {v} is not {types:?}"));
        return;
    }
    if s.get("const").is_some_and(|c| c != v) {
        out.push(format!("{at}: {v} is not {}", s["const"]));
    }
    if let Some(allowed) = s.get("enum").and_then(Value::as_array) {
        if !allowed.contains(v) {
            out.push(format!("{at}: {v} is not in {allowed:?}"));
        }
    }
    if let Some(n) = v.as_f64() {
        if s.get("minimum")
            .and_then(Value::as_f64)
            .is_some_and(|m| n < m)
            || s.get("maximum")
                .and_then(Value::as_f64)
                .is_some_and(|m| n > m)
        {
            out.push(format!("{at}: {n} is out of range"));
        }
    }
    let size = match v {
        Value::String(t) => Some((t.chars().count(), "minLength", "maxLength")),
        Value::Array(a) => Some((a.len(), "minItems", "maxItems")),
        Value::Object(o) => Some((o.len(), "minProperties", "maxProperties")),
        _ => None,
    };
    if let Some((n, low, high)) = size {
        let bound = |key: &str| s.get(key).and_then(Value::as_u64).map(|b| b as usize);
        if bound(low).is_some_and(|b| n < b) || bound(high).is_some_and(|b| n > b) {
            out.push(format!("{at}: size {n} is out of bounds"));
        }
    }
    if let Some(object) = v.as_object() {
        for name in s
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if !object.contains_key(name.as_str().unwrap()) {
                out.push(format!("{at}: missing {name}"));
            }
        }
        let declared = s.get("properties").and_then(Value::as_object);
        for (key, item) in object {
            let here = format!("{at}.{key}");
            if let Some(sub) = declared.and_then(|p| p.get(key)) {
                check(root, sub, item, strict, &here, out);
            } else if let Some(sub) = s.get("additionalProperties") {
                check(root, sub, item, strict, &here, out);
            } else if strict && declared.is_some() {
                out.push(format!("{here}: undeclared"));
            }
        }
    }
    if let Some(items) = v.as_array() {
        let prefix = s.get("prefixItems").and_then(Value::as_array);
        for (i, item) in items.iter().enumerate() {
            let sub = prefix.and_then(|p| p.get(i)).or_else(|| s.get("items"));
            if let Some(sub) = sub {
                check(root, sub, item, strict, &format!("{at}[{i}]"), out);
            }
        }
    }
    if let Some(any) = s.get("anyOf").and_then(Value::as_array) {
        if !any.iter().any(|sub| passes(sub, strict)) {
            out.push(format!("{at}: matches no anyOf branch"));
        }
    }
    if let Some(one) = s.get("oneOf").and_then(Value::as_array) {
        let n = one.iter().filter(|sub| passes(sub, false)).count();
        if n != 1 {
            out.push(format!("{at}: matches {n} oneOf branches"));
        }
    }
    for sub in s
        .get("allOf")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        check(root, sub, v, false, at, out);
    }
    if s.get("not").is_some_and(|sub| passes(sub, false)) {
        out.push(format!("{at}: matches a forbidden form"));
    }
    if let (Some(cond), Some(then)) = (s.get("if"), s.get("then")) {
        if passes(cond, false) {
            check(root, then, v, false, at, out);
        }
    }
}
