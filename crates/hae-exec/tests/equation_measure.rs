//! `equation.measure`: a document-free, read-only HWP-equation sizing query.
//!
//! These tests do not need a renderer and never open a document: the bounded
//! notation gate, the `baseUnit` bounds, the renderer-configuration refusal and
//! the "no document touched" contract are all exercised without one. The single
//! real-renderer test is `#[ignore]`d because it needs a configured sandboxed
//! `rhwp` plus the adapter measurement backend; the parent wires that gate.

use hae_diag::{Code, Limits};
use hae_exec::registry::EquationMeasureParams;
use hae_exec::{command_describe, CommandCategory, ResponseEnvelope, SessionExecutor};
use hae_render_rhwp::{AdapterConfig, RhwpAdapter};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, sync::Arc};

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(hae_model::new_id(tag).unwrap());
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn session() -> (SessionExecutor, Tmp) {
    let dir = Tmp::new("hae-eq-measure-");
    let exec = SessionExecutor::new(&dir.0, &dir.0, Limits::default()).unwrap();
    (exec, dir)
}

/// A session with an open document, for the byte/revision-unchanged contract.
fn doc_session() -> (SessionExecutor, Tmp) {
    let (mut exec, dir) = session();
    let src = dir.0.join("source.hwpx");
    let created = exec.call(
        "document.create",
        json!({"path":src,"paragraphs":["anchor"]}),
        None,
        false,
    );
    assert!(created.ok, "{:?}", created.diagnostics);
    let opened = exec.call("document.open", json!({"path":src}), None, false);
    assert!(opened.ok, "{:?}", opened.diagnostics);
    (exec, dir)
}

fn code_of(r: &ResponseEnvelope) -> Code {
    assert!(!r.ok, "expected an error response: {r:?}");
    r.diagnostics[0].code
}

fn reason_of(r: &ResponseEnvelope) -> Option<&str> {
    r.diagnostics[0].reason.as_deref()
}

fn measure(exec: &mut SessionExecutor, params: Value) -> ResponseEnvelope {
    exec.call("equation.measure", params, None, false)
}

// ---------------------------------------------------------------------------
// Registry, schema and readonly classification
// ---------------------------------------------------------------------------

#[test]
fn equation_measure_is_a_document_free_readonly_query() {
    let d = command_describe("equation.measure").unwrap();
    assert_eq!(d.category, CommandCategory::Query);
    assert_eq!(d.cli_name, "equation-measure");
    assert_eq!(d.mcp_tool_name, "equation_measure");
    assert!(!d.mutates_content);
    assert!(!d.requires_document);
    assert!(!d.requires_expected_version);
    assert!(!d.uses_request_sequence);
    assert!(!d.records_history);
    assert!(!d.supports_dry_run);
    assert!(d.annotations.read_only_hint);
    assert!(d.annotations.idempotent_hint);
    assert!(!d.annotations.destructive_hint);
    assert!(!d.annotations.open_world_hint);
}

#[test]
fn equation_measure_schema_matches_the_contract() {
    let d = command_describe("equation.measure").unwrap();

    // Input: `script` required, `baseUnit` optional positive HWPUNIT <= 1e6.
    let required: Vec<&str> = d.input_schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(required, ["script"]);
    assert_eq!(d.input_schema["properties"]["script"]["type"], "string");
    assert_eq!(d.input_schema["properties"]["script"]["minLength"], 1);
    let base = &d.input_schema["properties"]["baseUnit"];
    assert_eq!(base["type"], "integer");
    assert_eq!(base["minimum"], 1);
    assert_eq!(base["maximum"], 1000000);
    assert_eq!(base["default"], 1000);
    assert!(!d.input_schema["properties"]
        .as_object()
        .unwrap()
        .contains_key("documentId"));

    // Output: measured box plus renderer provenance and the no-claim marker.
    let out_props = d.output_schema["properties"].as_object().unwrap();
    for field in [
        "width",
        "height",
        "baseUnit",
        "source",
        "renderer",
        "nativeComparison",
    ] {
        assert!(
            out_props.contains_key(field),
            "output schema is missing {field}"
        );
    }
}

#[test]
fn absent_base_unit_defaults_to_1000() {
    let p: EquationMeasureParams = serde_json::from_value(json!({"script":"a over b"})).unwrap();
    assert_eq!(p.base_unit, 1000);
    let p: EquationMeasureParams =
        serde_json::from_value(json!({"script":"a over b","baseUnit":2500})).unwrap();
    assert_eq!(p.base_unit, 2500);
    // Unknown fields are rejected, like the other registry params.
    assert!(
        serde_json::from_value::<EquationMeasureParams>(json!({"script":"x","width":100})).is_err()
    );
}

// ---------------------------------------------------------------------------
// Bounded script validation (same gate as equation.insert)
// ---------------------------------------------------------------------------

#[test]
fn invalid_scripts_are_rejected_without_a_document_or_renderer() {
    let (mut exec, _dir) = session();
    // Empty / whitespace / XML-forbidden characters: INVALID_REQUEST.
    for bad in ["", "   ", "\t", "x\u{1}", "x\u{0}"] {
        let r = measure(&mut exec, json!({ "script": bad }));
        assert_eq!(code_of(&r), Code::InvalidRequest, "{bad:?}");
    }
    // Unverified escape/markup notation and unbalanced groups: UNSUPPORTED.
    for bad in [
        "a\\b",
        "a\"b",
        "<![CDATA[x]]>",
        "<?pi?>",
        "a{b",
        "a}b",
        "}{",
        "\\frac{a}{b}",
    ] {
        let r = measure(&mut exec, json!({ "script": bad }));
        assert_eq!(code_of(&r), Code::Unsupported, "{bad:?}");
        assert_eq!(reason_of(&r), Some("equation_script_notation"), "{bad:?}");
    }
    // A valid bounded script passes validation and reaches the renderer gate.
    let r = measure(&mut exec, json!({ "script": "a over b + sqrt {x}" }));
    assert_eq!(code_of(&r), Code::RendererUnavailable);
}

#[test]
fn overlong_script_is_typed_and_never_panics() {
    // The shared notation gate has no length cap (it matches equation.insert
    // exactly), so a very long but structurally valid script is not rejected by
    // validation; it reaches the renderer gate, whose request/output caps bound
    // it. The contract here is a typed response and no panic.
    let (mut exec, _dir) = session();
    let long = "x".repeat(200_000);
    let r = measure(&mut exec, json!({ "script": long }));
    assert_eq!(code_of(&r), Code::RendererUnavailable);
}

// ---------------------------------------------------------------------------
// baseUnit bounds
// ---------------------------------------------------------------------------

#[test]
fn base_unit_must_be_positive_and_within_hwpunit_bounds() {
    let (mut exec, _dir) = session();
    for bad in [0u32, 1_000_001, u32::MAX] {
        let r = measure(&mut exec, json!({ "script": "x", "baseUnit": bad }));
        assert_eq!(code_of(&r), Code::InvalidRequest, "baseUnit {bad}");
        assert_eq!(reason_of(&r), Some("equation_measure_base_unit"), "{bad}");
    }
    // The bounds themselves are accepted and proceed to the renderer gate.
    for good in [1u32, 1000, 1_000_000] {
        let r = measure(&mut exec, json!({ "script": "x", "baseUnit": good }));
        assert_eq!(code_of(&r), Code::RendererUnavailable, "baseUnit {good}");
    }
}

// ---------------------------------------------------------------------------
// Document-free and renderer availability
// ---------------------------------------------------------------------------

#[test]
fn no_document_is_required_but_the_renderer_is() {
    let (mut exec, _dir) = session();
    let r = measure(&mut exec, json!({ "script": "a over b" }));
    // Not SESSION_REQUIRED: validation ran with no open document, and the call
    // failed only because no renderer is configured.
    assert_eq!(code_of(&r), Code::RendererUnavailable);
    assert_eq!(reason_of(&r), Some("renderer_not_configured"));

    // Runtime `command.list` reflects the same availability.
    let listed = exec.call("command.list", json!({}), None, false);
    assert!(listed.ok, "{:?}", listed.diagnostics);
    let descriptor = listed.result.unwrap()["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "equation.measure")
        .cloned()
        .expect("equation.measure is registered");
    assert_eq!(descriptor["available"], false);
    assert_eq!(descriptor["unsupportedReason"], "renderer_not_configured");
}

#[test]
fn a_configured_renderer_is_used_and_not_reported_unconfigured() {
    // A configured but unusable adapter proves the handler proceeds past the
    // configuration gate into the renderer: the failure is a sandbox/renderer
    // failure, never `renderer_not_configured`.
    let (mut exec, _dir) = session();
    exec.set_renderer(Arc::new(RhwpAdapter::new(AdapterConfig::new(
        "/nonexistent/rhwp",
        "/nonexistent/fonts",
    ))));

    let r = measure(&mut exec, json!({ "script": "a over b" }));
    assert_eq!(code_of(&r), Code::RendererUnavailable);
    assert_ne!(reason_of(&r), Some("renderer_not_configured"));

    let listed = exec.call("command.list", json!({}), None, false);
    let descriptor = listed.result.unwrap()["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "equation.measure")
        .cloned()
        .unwrap();
    assert_eq!(descriptor["available"], true);
    assert_eq!(descriptor["unsupportedReason"], Value::Null);
}

// ---------------------------------------------------------------------------
// The open document is never touched
// ---------------------------------------------------------------------------

#[test]
fn a_bounded_failure_leaves_the_open_document_unchanged() {
    let (mut exec, dir) = doc_session();
    let before = dir.0.join("before.hwpx");
    assert!(
        exec.call("document.export", json!({ "path": before }), None, false)
            .ok
    );
    let before_bytes = fs::read(&before).unwrap();
    let revision = exec.current_revision().unwrap();

    // Valid script, invalid baseUnit, invalid script: all refused, no renderer.
    for params in [
        json!({"script":"a over b"}),
        json!({"script":"a over b","baseUnit":0}),
        json!({"script":"a \\ b"}),
    ] {
        let r = measure(&mut exec, params);
        assert!(!r.ok, "measure unexpectedly succeeded");
    }

    assert_eq!(exec.current_revision().unwrap(), revision);
    // No history unit was recorded for any query.
    let undo = exec.call("history.undo", json!({}), Some(revision), false);
    assert_eq!(code_of(&undo), Code::HistoryEmpty);

    let after = dir.0.join("after.hwpx");
    assert!(
        exec.call("document.export", json!({ "path": after }), None, false)
            .ok
    );
    assert_eq!(fs::read(&after).unwrap(), before_bytes);
}

// ---------------------------------------------------------------------------
// Real renderer (parent-wired gate)
// ---------------------------------------------------------------------------

/// The direct, checkable fix for the reported `scale(10.2302,1)` artifact: with
/// a real pinned renderer, measuring `"a over b"` and inserting that box must
/// render the equation group at `scale(1, y)`. `#[ignore]`d because it needs a
/// configured sandboxed `rhwp` plus the adapter measurement backend; the parent
/// wires the full gate. A renderer pin bump must re-verify this.
#[test]
#[ignore = "requires a configured sandboxed rhwp renderer plus the equation measurement backend; parent wires the full gate"]
fn real_renderer_measures_a_over_b_then_inserts_with_scale_one() {
    let (mut exec, _dir) = doc_session();
    let cfg = AdapterConfig::from_env_detailed().unwrap_or_else(|failure| {
        panic!(
            "explicit renderer test requires a configured renderer: {}",
            failure.to_error()
        )
    });
    exec.set_renderer(Arc::new(RhwpAdapter::new(cfg)));

    let measured = measure(&mut exec, json!({ "script": "a over b", "baseUnit": 1000 }));
    assert!(measured.ok, "measure: {:?}", measured.diagnostics);
    let m = measured.result.unwrap();
    let width = u32::try_from(m["width"].as_u64().expect("width")).unwrap();
    let height = u32::try_from(m["height"].as_u64().expect("height")).unwrap();
    assert!((1..=1_000_000).contains(&width));
    assert!((1..=1_000_000).contains(&height));
    assert_eq!(m["source"], "rhwp");
    assert_eq!(m["nativeComparison"], "not_checked");

    let anchor = {
        let r = exec.call(
            "element.query",
            json!({"kind":"paragraph","textContains":"anchor"}),
            None,
            false,
        );
        assert!(r.ok, "{:?}", r.diagnostics);
        r.result.unwrap()["matches"][0]["nodeId"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let revision = exec.current_revision().unwrap();
    let inserted = exec.call(
        "equation.insert",
        json!({"target":anchor,"position":"after","script":"a over b","width":width,"height":height}),
        Some(revision),
        false,
    );
    assert!(inserted.ok, "insert: {:?}", inserted.diagnostics);

    let revision = exec.current_revision().unwrap();
    let preview = exec.call(
        "document.preview",
        json!({"pages":[1],"includeSvg":true,"includePng":false}),
        Some(revision),
        false,
    );
    assert!(preview.ok, "preview: {:?}", preview.diagnostics);
    let svg = preview.result.unwrap()["pages"][0]["svg"]
        .as_str()
        .expect("SVG page content")
        .to_owned();
    // The equation is the only scaled drawing object in this minimal page. The
    // pinned renderer emits `scale(...)` only when |scale_x - 1| > 0.01, so an
    // absent scale is exactly the correct-box case.
    let sx = first_scale_x(&svg).unwrap_or(1.0);
    assert!(
        (sx - 1.0).abs() < 0.02,
        "expected scale(1, y) after measuring, got scale({sx}, y)"
    );
}

/// `equation.measure` uses the same bounded font-prefix predicate as
/// `equation.insert`: `RMS` warns (the native lexer consumes `RM`) but the
/// measured box is still returned and no document state changes. Ignored for
/// the same renderer reason as the test above.
#[test]
#[ignore = "requires a configured sandboxed rhwp renderer plus the equation measurement backend; parent wires the full gate"]
fn real_renderer_measure_reports_the_font_prefix_warning() {
    let (mut exec, _dir) = doc_session();
    let cfg = AdapterConfig::from_env_detailed().unwrap_or_else(|failure| {
        panic!(
            "explicit renderer test requires a configured renderer: {}",
            failure.to_error()
        )
    });
    exec.set_renderer(Arc::new(RhwpAdapter::new(cfg)));
    let before = exec.current_revision().unwrap();
    let measured = measure(&mut exec, json!({ "script": "RMS", "baseUnit": 1000 }));
    assert!(measured.ok, "measure: {:?}", measured.diagnostics);
    let hits: Vec<_> = measured
        .diagnostics
        .iter()
        .filter(|d| d.code == Code::EquationFontPrefixAmbiguous)
        .collect();
    assert_eq!(hits.len(), 1, "{:?}", measured.diagnostics);
    assert_eq!(hits[0].severity, hae_diag::Severity::Warning);
    let m = measured.result.unwrap();
    assert_eq!(m["width"], 682);
    assert_eq!(m["height"], 1000);
    assert_eq!(m["nativeComparison"], "not_checked");
    assert_eq!(exec.current_revision().unwrap(), before);
}

/// First `scale(<x>, …)` horizontal factor in an SVG page (approximate: the
/// minimal probe page has exactly one equation group).
fn first_scale_x(svg: &str) -> Option<f64> {
    let at = svg.find("scale(")?;
    let rest = &svg[at + "scale(".len()..];
    let end = rest.find([',', ')'])?;
    rest[..end].trim().parse::<f64>().ok()
}
