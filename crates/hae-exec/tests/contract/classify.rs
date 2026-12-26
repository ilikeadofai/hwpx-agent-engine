//! Compares two contract files and says, per difference, whether a client of
//! the old contract keeps working. The rules are docs/compatibility.md §3; a
//! difference that cannot be proven compatible is reported as breaking.

use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Additive,
    Breaking,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub level: Level,
    pub what: String,
}

/// Which side fills the value: params come from the client, results from HAE.
/// Accepting more is compatible for params, promising less is not for results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Params,
    Result,
}

#[derive(Default)]
pub struct Changes(pub Vec<Change>);

impl Changes {
    fn add(&mut self, level: Level, what: impl Into<String>) {
        self.0.push(Change {
            level,
            what: what.into(),
        });
    }
    fn additive(&mut self, what: impl Into<String>) {
        self.add(Level::Additive, what);
    }
    fn breaking(&mut self, what: impl Into<String>) {
        self.add(Level::Breaking, what);
    }
    /// `wider`: the new schema allows more values than the old one.
    fn set_change(&mut self, side: Side, wider: bool, what: String) {
        let ok = (side == Side::Params) == wider;
        self.add(if ok { Level::Additive } else { Level::Breaking }, what);
    }
}

pub fn compare_contracts(old: &Value, new: &Value) -> Vec<Change> {
    let mut c = Changes::default();
    let empty = Map::new();
    let map = |v: &Value, key: &str| v[key].as_object().unwrap_or(&empty).clone();

    let (before, after) = (map(old, "commands"), map(new, "commands"));
    for name in after.keys().filter(|n| !before.contains_key(*n)) {
        c.additive(format!("command {name} was added"));
    }
    for (name, a) in &before {
        let Some(b) = after.get(name) else {
            c.breaking(format!("command {name} was removed or renamed"));
            continue;
        };
        compare_descriptor(&mut c, name, a, b);
        compare_schemas(
            &mut c,
            Side::Params,
            &format!("{name} params"),
            &a["params"],
            &b["params"],
        );
        compare_schemas(
            &mut c,
            Side::Result,
            &format!("{name} result"),
            &a["result"],
            &b["result"],
        );
    }

    let (before, after) = (map(old, "diagnosticCodes"), map(new, "diagnosticCodes"));
    for code in after.keys().filter(|n| !before.contains_key(*n)) {
        c.additive(format!("diagnostic code {code} was added"));
    }
    for (code, a) in &before {
        match after.get(code) {
            None => c.breaking(format!("diagnostic code {code} was removed or renamed")),
            Some(b) if a != b => c.breaking(format!("diagnostic code {code} changed: {a} -> {b}")),
            _ => {}
        }
    }

    for (key, label) in [
        ("packageRejectReasons", "PACKAGE_REJECTED reason"),
        ("reasons", "reason"),
        ("severities", "severity"),
        ("stages", "stage"),
    ] {
        let (a, b) = (strings(&old[key]), strings(&new[key]));
        for gone in a.difference(&b) {
            c.breaking(format!("{label} {gone} was removed or renamed"));
        }
        for added in b.difference(&a) {
            c.additive(format!("{label} {added} was added"));
        }
    }
    if old["registrySchemaVersion"] != new["registrySchemaVersion"] {
        c.additive(format!(
            "registrySchemaVersion {} -> {}",
            old["registrySchemaVersion"], new["registrySchemaVersion"]
        ));
    }
    c.0
}

fn compare_descriptor(c: &mut Changes, name: &str, a: &Value, b: &Value) {
    let empty = Map::new();
    let (a, b) = (
        a.as_object().unwrap_or(&empty),
        b.as_object().unwrap_or(&empty),
    );
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    for key in keys {
        if key == "params" || key == "result" {
            continue;
        }
        let (x, y) = (a.get(key), b.get(key));
        if x == y {
            continue;
        }
        let what = format!("{name} {key}: {} -> {}", show(x), show(y));
        // Offering a dry run, or no longer demanding a precondition, only
        // widens what a client may send.
        let wider = match key.as_str() {
            "supportsDryRun" => y == Some(&json!(true)),
            "requiresDocument" | "requiresExpectedVersion" => y == Some(&json!(false)),
            _ => x.is_none(),
        };
        if wider {
            c.additive(what);
        } else {
            c.breaking(what);
        }
    }
}

pub fn compare_schemas(c: &mut Changes, side: Side, at: &str, old: &Value, new: &Value) {
    let (a, b) = (normalize(old, old, 0), normalize(new, new, 0));
    compare_normal(c, side, at, &a, &b);
}

const ANNOTATIONS: [&str; 6] = [
    "$schema",
    "$defs",
    "$comment",
    "title",
    "description",
    "examples",
];

/// Inline `$ref`, drop texts, and give equivalent spellings one form:
/// `nullable: true` instead of a null type/enum/branch, `enum` instead of
/// `const` or a `oneOf` of constants, `types` as a sorted list.
pub fn normalize(root: &Value, schema: &Value, depth: usize) -> Value {
    assert!(
        depth < 40,
        "recursive schema; teach the classifier about it"
    );
    let Some(object) = schema.as_object() else {
        return if schema == &json!(true) {
            json!({})
        } else {
            schema.clone()
        };
    };
    let mut out = Map::new();
    for (key, value) in object {
        if ANNOTATIONS.contains(&key.as_str()) || key == "$ref" {
            continue;
        }
        let sub = |v: &Value| normalize(root, v, depth + 1);
        let list =
            |v: &Value| -> Vec<Value> { v.as_array().into_iter().flatten().map(sub).collect() };
        match key.as_str() {
            "properties" => {
                let props = value.as_object().into_iter().flatten();
                let props = props.map(|(k, v)| (k.clone(), sub(v))).collect();
                out.insert(key.clone(), Value::Object(props));
            }
            "items" | "additionalProperties" | "not" | "if" | "then" | "else" => {
                out.insert(key.clone(), sub(value));
            }
            "anyOf" | "oneOf" | "allOf" | "prefixItems" => {
                out.insert(key.clone(), Value::Array(list(value)));
            }
            "required" => {
                out.insert(key.clone(), json!(strings(value)));
            }
            "type" => {
                let mut types = match value {
                    Value::String(t) => BTreeSet::from([t.clone()]),
                    other => strings(other),
                };
                if types.len() > 1 && types.remove("null") {
                    out.insert("nullable".into(), json!(true));
                }
                out.insert("types".into(), json!(types));
            }
            "const" => {
                out.insert("enum".into(), json!([value]));
            }
            "enum" => {
                let values = value.as_array().into_iter().flatten();
                let values: Vec<&Value> = values.filter(|v| !v.is_null()).collect();
                out.insert(key.clone(), json!(values));
            }
            _ => {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    if let Some(name) = object.get("$ref").and_then(Value::as_str) {
        let target = root
            .pointer(name.trim_start_matches('#'))
            .unwrap_or_else(|| panic!("dangling {name}"));
        merge(&mut out, normalize(root, target, depth + 1));
    }
    for key in ["anyOf", "oneOf"] {
        let Some(Value::Array(mut branches)) = out.remove(key) else {
            continue;
        };
        let before = branches.len();
        branches.retain(|b| b != &json!({"types":["null"]}));
        if branches.len() < before {
            out.insert("nullable".into(), json!(true));
        }
        let constants: Option<Vec<Value>> = branches
            .iter()
            .map(|b| b.get("enum").and_then(Value::as_array).cloned())
            .collect::<Option<Vec<_>>>()
            .map(|lists| lists.concat());
        match (branches.len(), constants) {
            (1, _) => merge(&mut out, branches.remove(0)),
            (_, Some(values)) => {
                if let Some(types) = branches[0].get("types") {
                    out.insert("types".into(), types.clone());
                }
                out.insert("enum".into(), json!(values));
            }
            _ => {
                out.insert(key.into(), Value::Array(branches));
            }
        }
    }
    Value::Object(out)
}

fn merge(out: &mut Map<String, Value>, other: Value) {
    if let Value::Object(other) = other {
        for (key, value) in other {
            out.entry(key).or_insert(value);
        }
    }
}

fn compare_normal(c: &mut Changes, side: Side, at: &str, a: &Value, b: &Value) {
    if a == b {
        return;
    }
    let (Some(x), Some(y)) = (a.as_object(), b.as_object()) else {
        c.breaking(format!("{at}: schema {a} -> {b}"));
        return;
    };
    let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
    for key in keys {
        let (old, new) = (x.get(key), y.get(key));
        if old == new {
            continue;
        }
        let shown = format!("{at}: {key} {} -> {}", show(old), show(new));
        match key.as_str() {
            "nullable" => c.set_change(
                side,
                new.is_some(),
                format!("{at}: null allowed {} -> {}", old.is_some(), new.is_some()),
            ),
            "types" => compare_types(c, side, at, old, new),
            "enum" => compare_enum(c, side, at, old, new),
            "properties" => compare_properties(c, side, at, x, y),
            "required" => compare_required(c, side, at, x, y),
            "items" => match (old, new) {
                (Some(old), Some(new)) => compare_normal(c, side, &format!("{at}[]"), old, new),
                _ => c.set_change(side, new.is_none(), shown),
            },
            "additionalProperties" => match (old, new) {
                (Some(old), Some(new)) if old.is_object() && new.is_object() => {
                    compare_normal(c, side, &format!("{at}.*"), old, new)
                }
                _ if side == Side::Result => c.additive(shown),
                // Absent and `{}` both mean "anything".
                _ => c.set_change(side, new.is_none_or(|n| n == &json!({})), shown),
            },
            // A default says what an omitted parameter means.
            "default" if side == Side::Params && old.is_some() => c.breaking(shown),
            "default" => c.additive(shown),
            "minimum" | "minLength" | "minItems" | "minProperties" => {
                compare_bound(c, side, shown, old, new, |old, new| new < old)
            }
            "maximum" | "maxLength" | "maxItems" | "maxProperties" => {
                compare_bound(c, side, shown, old, new, |old, new| new > old)
            }
            // Patterns and combined forms: only adding or dropping one is decidable.
            _ if new.is_none() => c.set_change(side, true, shown),
            _ if old.is_none() => c.set_change(side, false, shown),
            _ => c.breaking(format!("{shown} (cannot be proven compatible)")),
        }
    }
}

fn compare_types(c: &mut Changes, side: Side, at: &str, old: Option<&Value>, new: Option<&Value>) {
    let what = format!("{at}: type {} -> {}", show(old), show(new));
    match (old, new) {
        (Some(old), Some(new)) => {
            let (old, new) = (strings(old), strings(new));
            if new.is_superset(&old) {
                c.set_change(side, true, what);
            } else if new.is_subset(&old) {
                c.set_change(side, false, what);
            } else {
                c.breaking(what);
            }
        }
        _ => c.set_change(side, new.is_none(), what),
    }
}

fn compare_enum(c: &mut Changes, side: Side, at: &str, old: Option<&Value>, new: Option<&Value>) {
    let (Some(old), Some(new)) = (old, new) else {
        c.set_change(
            side,
            new.is_none(),
            format!("{at}: allowed values {} -> {}", show(old), show(new)),
        );
        return;
    };
    let values = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let (old, new) = (values(old), values(new));
    for gone in old.iter().filter(|v| !new.contains(v)) {
        c.breaking(format!("{at}: value {gone} was removed"));
    }
    // Clients must tolerate result values they do not know (compatibility.md).
    for added in new.iter().filter(|v| !old.contains(v)) {
        c.additive(format!("{at}: value {added} was added"));
    }
}

fn compare_properties(
    c: &mut Changes,
    side: Side,
    at: &str,
    x: &Map<String, Value>,
    y: &Map<String, Value>,
) {
    let empty = Map::new();
    let props = |s: &Map<String, Value>| {
        s.get("properties")
            .and_then(Value::as_object)
            .unwrap_or(&empty)
            .clone()
    };
    let (old, new) = (props(x), props(y));
    for (name, a) in &old {
        match new.get(name) {
            Some(b) => compare_normal(c, side, &format!("{at}.{name}"), a, b),
            None => c.breaking(format!("{at}: field {name} was removed or renamed")),
        }
    }
    let required = strings(y.get("required").unwrap_or(&Value::Null));
    for name in new.keys().filter(|n| !old.contains_key(*n)) {
        if side == Side::Params && required.contains(name) {
            c.breaking(format!("{at}: new field {name} is required"));
        } else {
            c.additive(format!("{at}: field {name} was added"));
        }
    }
}

fn compare_required(
    c: &mut Changes,
    side: Side,
    at: &str,
    x: &Map<String, Value>,
    y: &Map<String, Value>,
) {
    let required = |s: &Map<String, Value>| strings(s.get("required").unwrap_or(&Value::Null));
    let has = |s: &Map<String, Value>, name: &str| {
        s.get("properties").is_some_and(|p| p.get(name).is_some())
    };
    let (old, new) = (required(x), required(y));
    // Added and removed fields are reported with the properties.
    for name in new.difference(&old).filter(|n| has(x, n)) {
        c.set_change(side, false, format!("{at}: field {name} became required"));
    }
    for name in old.difference(&new).filter(|n| has(y, n)) {
        c.set_change(side, true, format!("{at}: field {name} became optional"));
    }
}

fn compare_bound(
    c: &mut Changes,
    side: Side,
    what: String,
    old: Option<&Value>,
    new: Option<&Value>,
    wider: impl Fn(f64, f64) -> bool,
) {
    let wider = match (old.and_then(Value::as_f64), new.and_then(Value::as_f64)) {
        (Some(old), Some(new)) => wider(old, new),
        (_, new) => new.is_none(),
    };
    c.set_change(side, wider, what);
}

fn strings(v: &Value) -> BTreeSet<String> {
    let items = v.as_array().into_iter().flatten();
    items.filter_map(Value::as_str).map(str::to_owned).collect()
}

fn show(v: Option<&Value>) -> String {
    let text = v.map_or("(none)".to_owned(), Value::to_string);
    if text.chars().count() <= 160 {
        return text;
    }
    text.chars().take(160).chain("...".chars()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema(side: Side, old: Value, new: Value) -> Vec<Level> {
        let mut c = Changes::default();
        compare_schemas(&mut c, side, "x", &old, &new);
        c.0.into_iter().map(|c| c.level).collect()
    }

    /// The same edit in both directions, for params and for results.
    fn four(old: Value, new: Value) -> [Vec<Level>; 4] {
        [
            schema(Side::Params, old.clone(), new.clone()),
            schema(Side::Params, new.clone(), old.clone()),
            schema(Side::Result, old.clone(), new.clone()),
            schema(Side::Result, new, old),
        ]
    }

    const ADD: Level = Level::Additive;
    const BREAK: Level = Level::Breaking;

    #[test]
    fn widening_params_is_additive_and_widening_results_is_breaking() {
        for (narrow, wide) in [
            (json!({"type":"string"}), json!({"type":["string","null"]})),
            (
                json!({"type":"string"}),
                json!({"type":["string","integer"]}),
            ),
            (json!({"type":"string"}), json!({})),
            (
                json!({"type":"integer","minimum":1}),
                json!({"type":"integer","minimum":0}),
            ),
            (
                json!({"type":"integer","maximum":5}),
                json!({"type":"integer","maximum":9}),
            ),
            (
                json!({"type":"array","maxItems":5}),
                json!({"type":"array"}),
            ),
            (
                json!({"type":"string","pattern":"^a"}),
                json!({"type":"string"}),
            ),
            (
                json!({"type":"array","items":{"type":"string"}}),
                json!({"type":"array"}),
            ),
        ] {
            assert_eq!(
                four(narrow.clone(), wide.clone()),
                [vec![ADD], vec![BREAK], vec![BREAK], vec![ADD]],
                "{narrow} -> {wide}"
            );
        }
    }

    #[test]
    fn fields() {
        let one = json!({"type":"object","properties":{"a":{"type":"string"}},"required":["a"]});
        let optional = json!({"type":"object","properties":{"a":{"type":"string"},"b":{"type":"string"}},"required":["a"]});
        let required = json!({"type":"object","properties":{"a":{"type":"string"},"b":{"type":"string"}},"required":["a","b"]});
        assert_eq!(
            four(one.clone(), optional.clone()),
            [vec![ADD], vec![BREAK], vec![ADD], vec![BREAK]]
        );
        assert_eq!(
            four(one, required.clone()),
            [vec![BREAK], vec![BREAK], vec![ADD], vec![BREAK]]
        );
        assert_eq!(
            four(optional, required),
            [vec![BREAK], vec![ADD], vec![ADD], vec![BREAK]]
        );
    }

    #[test]
    fn a_rename_is_breaking_and_nested_changes_are_found() {
        let a = json!({"type":"object","properties":{"p":{"type":"object","properties":{"old":{"type":"string"}}}}});
        let b = json!({"type":"object","properties":{"p":{"type":"object","properties":{"new":{"type":"string"}}}}});
        let mut c = Changes::default();
        compare_schemas(&mut c, Side::Result, "cmd result", &a, &b);
        assert!(c.0.iter().any(
            |c| c.level == BREAK && c.what == "cmd result.p: field old was removed or renamed"
        ));
        let list = |t: &str| json!({"type":"array","items":{"type":t}});
        assert_eq!(
            schema(Side::Params, list("string"), list("integer")),
            [BREAK]
        );
    }

    #[test]
    fn enum_values() {
        let e = |v: &[&str]| json!({"type":"string","enum":v});
        // Adding a value is additive on both sides, removing one never is.
        assert_eq!(
            four(e(&["a"]), e(&["a", "b"])),
            [vec![ADD], vec![BREAK], vec![ADD], vec![BREAK]]
        );
        // A free string that becomes a closed list refuses old requests.
        assert_eq!(
            schema(Side::Params, json!({"type":"string"}), e(&["a"])),
            [BREAK]
        );
        assert_eq!(
            schema(Side::Params, e(&["a"]), json!({"type":"string"})),
            [ADD]
        );
    }

    #[test]
    fn defaults() {
        let d = |v: Value| json!({"type":"integer","default":v});
        assert_eq!(schema(Side::Params, d(json!(1)), d(json!(2))), [BREAK]);
        assert_eq!(
            schema(Side::Params, d(json!(1)), json!({"type":"integer"})),
            [BREAK]
        );
        assert_eq!(
            schema(Side::Params, json!({"type":"integer"}), d(json!(1))),
            [ADD]
        );
    }

    #[test]
    fn combined_forms_are_breaking_unless_dropped() {
        let one = json!({"oneOf":[{"required":["a"]},{"required":["b"]}]});
        let two = json!({"oneOf":[{"required":["a"]},{"required":["c"]}]});
        assert_eq!(schema(Side::Params, one.clone(), two), [BREAK]);
        assert_eq!(schema(Side::Params, json!({}), one.clone()), [BREAK]);
        assert_eq!(schema(Side::Params, one, json!({})), [ADD]);
    }

    #[test]
    fn unknown_params_may_not_start_to_be_refused() {
        let open = json!({"type":"object"});
        let closed = json!({"type":"object","additionalProperties":false});
        assert_eq!(
            four(open, closed),
            [vec![BREAK], vec![ADD], vec![ADD], vec![ADD]]
        );
    }

    #[test]
    fn texts_and_equivalent_spellings_are_not_changes() {
        for (a, b) in [
            (
                json!({"type":"string","description":"x"}),
                json!({"type":"string","title":"T"}),
            ),
            (
                json!({"type":["string","null"]}),
                json!({"anyOf":[{"type":"string"},{"type":"null"}]}),
            ),
            (
                json!({"$ref":"#/$defs/K","$defs":{"K":{"type":"string","enum":["a","b"]}}}),
                json!({"oneOf":[{"type":"string","const":"a","description":"first"},{"type":"string","const":"b"}]}),
            ),
            (
                json!({"type":["string","null"],"enum":["a",null]}),
                json!({"anyOf":[{"$ref":"#/$defs/K"},{"type":"null"}],"$defs":{"K":{"type":"string","enum":["a"]}}}),
            ),
        ] {
            assert_eq!(schema(Side::Params, a.clone(), b.clone()), [], "{a} vs {b}");
            assert_eq!(schema(Side::Result, a, b), []);
        }
    }

    fn contract() -> Value {
        json!({
            "registrySchemaVersion": "1.0.0",
            "commands": {
                "a.b": {"cliName":"a-b","mcpToolName":"a_b","supportsDryRun":false,"requiresDocument":true,
                    "annotations":{"readOnlyHint":true},
                    "params":{"type":"object","properties":{}},"result":{"type":"object","properties":{}}}
            },
            "diagnosticCodes": {"IO_ERROR":{"warning":false}},
            "packageRejectReasons": ["encrypted"],
            "reasons": ["wrong_kind"],
            "severities": ["error"],
            "stages": ["open"],
        })
    }

    #[test]
    fn whole_contract_changes_name_the_thing_that_changed() {
        let base = contract();
        assert_eq!(compare_contracts(&base, &base), []);
        let case = |pointer: &str, value: Option<Value>, level: Level, needle: &str| {
            let mut new = base.clone();
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            let parent = new.pointer_mut(parent).unwrap();
            match value {
                Some(value) => parent[key] = value,
                None => {
                    parent.as_object_mut().unwrap().remove(key);
                }
            }
            let changes = compare_contracts(&base, &new);
            assert_eq!(changes.len(), 1, "{pointer}: {changes:?}");
            assert_eq!(changes[0].level, level, "{changes:?}");
            assert!(changes[0].what.contains(needle), "{changes:?}");
        };
        let command = base["commands"]["a.b"].clone();
        case("/commands/a.c", Some(command), ADD, "command a.c was added");
        case("/commands/a.b", None, BREAK, "command a.b was removed");
        case(
            "/commands/a.b/mcpToolName",
            Some(json!("x")),
            BREAK,
            "a.b mcpToolName",
        );
        case(
            "/commands/a.b/supportsDryRun",
            Some(json!(true)),
            ADD,
            "a.b supportsDryRun",
        );
        case(
            "/commands/a.b/requiresDocument",
            Some(json!(false)),
            ADD,
            "a.b requiresDocument",
        );
        case(
            "/commands/a.b/annotations",
            Some(json!({})),
            BREAK,
            "a.b annotations",
        );
        case(
            "/diagnosticCodes/NEW",
            Some(json!({"warning":false})),
            ADD,
            "NEW was added",
        );
        case(
            "/diagnosticCodes/IO_ERROR",
            None,
            BREAK,
            "IO_ERROR was removed",
        );
        case(
            "/diagnosticCodes/IO_ERROR",
            Some(json!({"warning":true})),
            BREAK,
            "IO_ERROR changed",
        );
        case(
            "/reasons",
            Some(json!(["wrong_kind", "x"])),
            ADD,
            "reason x was added",
        );
        case(
            "/reasons",
            Some(json!([])),
            BREAK,
            "reason wrong_kind was removed",
        );
        case("/packageRejectReasons", Some(json!([])), BREAK, "encrypted");
        case(
            "/registrySchemaVersion",
            Some(json!("1.1.0")),
            ADD,
            "registrySchemaVersion",
        );
    }
}
