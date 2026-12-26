//! Executor-level end-to-end proof for USERPRIORITY1: literal-tab text becomes
//! a native hp:tab, insertion after a trailing tab, controlled placement,
//! dryRun, history and export/reopen all share the same registry contract.
use hae_diag::{Code, Limits};
use hae_exec::{ResponseEnvelope, SessionExecutor};
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

const SOURCE: &[u8] = include_bytes!("../../../tests/fixtures/control-editing/tab-controls.hwpx");

struct Case {
    exec: SessionExecutor,
    root: PathBuf,
    version: u64,
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Case {
    fn new() -> Self {
        let root = std::env::temp_dir().join(hae_model::new_id("hae-tab-e2e-").unwrap());
        fs::create_dir(&root).unwrap();
        fs::write(root.join("in.hwpx"), SOURCE).unwrap();
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let open = exec.call(
            "document.open",
            json!({"path": root.join("in.hwpx")}),
            None,
            false,
        );
        assert!(open.ok, "{:?}", open.diagnostics);
        Self {
            exec,
            root,
            version: 0,
        }
    }

    fn call(&mut self, command: &str, params: Value, dry: bool) -> ResponseEnvelope {
        let r = self.exec.call(command, params, Some(self.version), dry);
        if r.ok && !dry {
            self.version += 1;
        }
        r
    }

    fn find(&mut self, prefix: &str) -> String {
        let r = self.exec.call(
            "element.query",
            json!({"kind":"paragraph","textContains":prefix}),
            None,
            false,
        );
        assert!(r.ok, "{:?}", r.diagnostics);
        r.result.unwrap()["matches"][0]["nodeId"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn text(&mut self, target: &str) -> String {
        let r = self
            .exec
            .call("element.get", json!({"target": target}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        r.result.unwrap()["text"].as_str().unwrap().to_string()
    }

    fn outline(&mut self, prefix: &str) -> Value {
        let r = self.exec.call(
            "element.query",
            json!({"kind":"paragraph","textContains":prefix}),
            None,
            false,
        );
        assert!(r.ok, "{:?}", r.diagnostics);
        r.result.unwrap()["matches"][0].clone()
    }
}

#[test]
fn trailing_tab_insert_control_placement_history_and_reopen() {
    let mut c = Case::new();
    let toc = c.find("  1. 중간");
    assert_eq!(c.text(&toc), "  1. 중간 제목\t");

    // dryRun validates the exact new request without changing the source.
    let dry = c.call(
        "text.replace",
        json!({
            "target": toc,
            "insertAt": {"control": 0, "placement": "after"},
            "text": "12"
        }),
        true,
    );
    assert!(dry.ok, "{:?}", dry.diagnostics);
    let dry_out = c.root.join("dry.hwpx");
    assert!(
        c.exec
            .call("document.export", json!({"path": dry_out}), None, false)
            .ok
    );
    assert_eq!(fs::read(dry_out).unwrap(), SOURCE);

    let applied = c.call(
        "text.replace",
        json!({
            "target": toc,
            "insertAt": {"control": 0, "placement": "after"},
            "text": "12"
        }),
        false,
    );
    assert!(applied.ok, "{:?}", applied.diagnostics);
    assert_eq!(c.text(&toc), "  1. 중간 제목\t12");

    let edited = c.root.join("edited.hwpx");
    assert!(
        c.exec
            .call("document.export", json!({"path": edited}), None, false)
            .ok
    );
    let bytes = fs::read(&edited).unwrap();
    let mut reopened = SessionExecutor::new(&c.root, &c.root, Limits::default()).unwrap();
    let open = reopened.call("document.open", json!({"path": edited}), None, false);
    assert!(open.ok, "{:?}", open.diagnostics);
    let q = reopened.call(
        "element.query",
        json!({"kind":"paragraph","textContains":"  1. 중간"}),
        None,
        false,
    );
    let id = q.result.unwrap()["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_string();
    let got = reopened.call("element.get", json!({"target":id}), None, false);
    assert_eq!(
        got.result.unwrap()["text"].as_str().unwrap(),
        "  1. 중간 제목\t12"
    );

    // Undo restores the original bytes; redo returns the same edited bytes.
    let undo = c
        .exec
        .call("history.undo", json!({}), Some(c.version), false);
    assert!(undo.ok, "{:?}", undo.diagnostics);
    c.version += 1;
    let undo_out = c.root.join("undo.hwpx");
    assert!(
        c.exec
            .call("document.export", json!({"path": undo_out}), None, false)
            .ok
    );
    assert_eq!(fs::read(undo_out).unwrap(), SOURCE);
    let redo = c
        .exec
        .call("history.redo", json!({}), Some(c.version), false);
    assert!(redo.ok, "{:?}", redo.diagnostics);
    c.version += 1;
    let redo_out = c.root.join("redo.hwpx");
    assert!(
        c.exec
            .call("document.export", json!({"path": redo_out}), None, false)
            .ok
    );
    assert_eq!(fs::read(redo_out).unwrap(), bytes);
}

#[test]
fn preserve_placement_and_paragraph_insert_tabs_are_end_to_end() {
    let mut c = Case::new();
    let toc = c.find("  1. 중간");
    let before = c.call(
        "text.replace",
        json!({
            "target": toc,
            "range": {"start": 9, "end": 11},
            "text": "목3",
            "controls": "preserve",
            "controlsPlacement": "beforeText"
        }),
        false,
    );
    assert!(before.ok, "{:?}", before.diagnostics);
    assert_eq!(c.text(&toc), "  1. 중간 제\t목3");
    let warned = before
        .diagnostics
        .iter()
        .find(|d| d.code == hae_diag::Code::ControlsPreserved);
    assert!(warned.is_some(), "{:?}", before.diagnostics);

    let plain = c.find("plain");
    let inserted = c.call(
        "paragraph.insert",
        json!({"target": plain, "position": "after", "text": "LABEL\t12"}),
        false,
    );
    assert!(inserted.ok, "{:?}", inserted.diagnostics);
    let label = c.find("LABEL");
    assert_eq!(c.text(&label), "LABEL\t12");

    let out = c.root.join("combined.hwpx");
    assert!(
        c.exec
            .call("document.export", json!({"path": out}), None, false)
            .ok
    );
    let mut reopened = SessionExecutor::new(&c.root, &c.root, Limits::default()).unwrap();
    assert!(
        reopened
            .call("document.open", json!({"path": out}), None, false)
            .ok
    );
    let q = reopened.call(
        "element.query",
        json!({"kind":"paragraph","textContains":"LABEL"}),
        None,
        false,
    );
    let id = q.result.unwrap()["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_string();
    let got = reopened.call("element.get", json!({"target":id}), None, false);
    assert_eq!(got.result.unwrap()["text"].as_str().unwrap(), "LABEL\t12");
}

#[test]
fn invalid_boundaries_fail_atomically_and_line_breaks_stay_refused() {
    let mut c = Case::new();
    let toc = c.find("  1. 중간");
    let original = fs::read(c.root.join("in.hwpx")).unwrap();
    for (params, code, reason) in [
        (
            json!({"target": toc, "insertAt": {"control": 9, "placement": "after"}, "text": "X"}),
            Code::InvalidArgument,
            "control_index_out_of_range",
        ),
        (
            json!({"target": toc, "range": {"start": 11, "end": 11}, "text": "A\nB"}),
            Code::InvalidRequest,
            "line_break_in_text",
        ),
        (
            json!({"target": toc, "range": {"start": 0, "end": 0}, "text": "A\nB"}),
            Code::InvalidRequest,
            "line_break_in_text",
        ),
    ] {
        let r = c.exec.call("text.replace", params, Some(c.version), false);
        assert!(!r.ok, "unexpected success: {r:?}");
        assert_eq!(r.diagnostics[0].code, code, "{r:?}");
        assert_eq!(r.diagnostics[0].reason.as_deref(), Some(reason), "{r:?}");
        // The harness's cached version is not the session's actual revision.
        assert_eq!(c.exec.current_revision(), Some(0), "{r:?}");
        let inspect = c
            .exec
            .call("document.inspect", json!({"limit": 1}), None, false);
        assert!(inspect.ok, "{:?}", inspect.diagnostics);
        assert_eq!(
            inspect.result.unwrap()["revision"].as_u64(),
            Some(0),
            "document.inspect after a refused request"
        );
    }
    assert_eq!(c.exec.current_revision(), Some(0));
    let out = c.root.join("still.hwpx");
    assert!(
        c.exec
            .call("document.export", json!({"path": out}), None, false)
            .ok
    );
    assert_eq!(fs::read(out).unwrap(), original);
}

#[test]
fn batch_uses_one_revision_and_rolls_back_a_failed_control_request() {
    let mut c = Case::new();
    let toc = c.find("  1. 중간");
    let plain = c.find("plain");
    let batch = c.call(
        "command.batch",
        json!({"steps":[
            {"command":"text.replace","params":{
                "target":toc,
                "insertAt":{"control":0,"placement":"after"},
                "text":"12"
            }},
            {"command":"paragraph.insert","params":{
                "target":plain,
                "position":"after",
                "text":"B\t1"
            }}
        ]}),
        false,
    );
    assert!(batch.ok, "{:?}", batch.diagnostics);
    assert_eq!(c.version, 1);
    let edited = c.root.join("batch-edited.hwpx");
    assert!(
        c.exec
            .call("document.export", json!({"path": edited}), None, false)
            .ok
    );
    let bytes = fs::read(&edited).unwrap();

    let failed = c.call(
        "command.batch",
        json!({"steps":[
            {"command":"text.replace","params":{
                "target":plain,
                "range":{"start":0,"end":1},
                "text":"Z"
            }},
            {"command":"text.replace","params":{
                "target":toc,
                "range":{"start":99,"end":99},
                "text":"X"
            }}
        ]}),
        false,
    );
    assert!(!failed.ok, "{failed:?}");
    assert_eq!(c.exec.current_revision(), Some(1));
    let still = c.root.join("batch-still.hwpx");
    assert!(
        c.exec
            .call("document.export", json!({"path": still}), None, false)
            .ok
    );
    assert_eq!(fs::read(still).unwrap(), bytes);

    // A failure after an earlier step has already been planned/applied still
    // rolls the whole batch back. No test-only production bypass is used: the
    // second step addresses the paragraph the first step removed.
    let second = c.find("SECOND");
    let post_plan_failure = c.call(
        "command.batch",
        json!({"steps":[
            {"command":"paragraph.delete","params":{"target":second,"count":1}},
            {"command":"text.replace","params":{
                "target":second,
                "range":{"start":0,"end":1},
                "text":"X"
            }}
        ]}),
        false,
    );
    assert!(!post_plan_failure.ok, "{post_plan_failure:?}");
    assert_eq!(c.exec.current_revision(), Some(1));
    let still2 = c.root.join("batch-still2.hwpx");
    assert!(
        c.exec
            .call("document.export", json!({"path": still2}), None, false)
            .ok
    );
    assert_eq!(fs::read(still2).unwrap(), bytes);
}

#[test]
fn discovery_advertises_control_anchors_without_mistaking_text_placeholders() {
    let mut c = Case::new();

    let toc = c.outline("  1. 중간");
    let modes = toc["edits"]["text.replace"]["modes"].as_array().unwrap();
    assert!(modes.iter().any(|m| m == "insertAt"), "{toc}");
    let anchors = toc["edits"]["text.replace"]["controlAnchors"]
        .as_array()
        .unwrap();
    assert_eq!(anchors.len(), 1, "{toc}");
    assert_eq!(anchors[0]["ordinal"], 0);
    assert_eq!(anchors[0]["kind"], "tab");
    assert_eq!(anchors[0]["grapheme"], 10);
    assert_eq!(anchors[0]["codepoint"], 10);
    assert_eq!(anchors[0]["before"]["available"], true);
    assert_eq!(anchors[0]["after"]["available"], true);
    assert_eq!(
        toc["edits"]["text.replace"]["controlAnchorsTruncated"],
        false
    );

    let split = c.outline("a\t\nb");
    let anchors = split["edits"]["text.replace"]["controlAnchors"]
        .as_array()
        .unwrap();
    let kinds: Vec<_> = anchors
        .iter()
        .map(|a| a["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["tab", "lineBreak"]);
    assert_eq!(anchors[0]["ordinal"], 0);
    assert_eq!(anchors[1]["ordinal"], 1);
    assert_eq!(anchors[0]["grapheme"], 1);
    assert_eq!(anchors[1]["grapheme"], 2);
    assert_eq!(anchors[0]["codepoint"], 1);
    assert_eq!(anchors[1]["codepoint"], 2);

    // An encoded tab and a literal U+FFFC are text, not control ordinals.
    for prefix in ["A\tB", "A\u{fffc}B"] {
        let item = c.outline(prefix);
        assert_eq!(
            item["edits"]["text.replace"]["controlAnchors"],
            json!([]),
            "{item}"
        );
    }

    let field = c.outline("FIELD");
    let anchors = field["edits"]["text.replace"]["controlAnchors"]
        .as_array()
        .unwrap();
    assert!(anchors.len() >= 2);
    assert!(anchors.iter().all(|a| {
        a["before"]["available"] == false
            && a["after"]["available"] == false
            && a["before"]["reason"] == "field_boundary_at_control"
    }));

    let foreign = c.outline("Q\u{fffc}");
    let anchors = foreign["edits"]["text.replace"]["controlAnchors"]
        .as_array()
        .unwrap();
    assert_eq!(anchors.len(), 1);
    assert_eq!(anchors[0]["kind"], "obj");
    assert_eq!(anchors[0]["before"]["reason"], "opaque_control_boundary");

    let split_run = c.outline("R\tZ");
    let anchors = split_run["edits"]["text.replace"]["controlAnchors"]
        .as_array()
        .unwrap();
    assert_eq!(anchors.len(), 1);
    assert_eq!(anchors[0]["kind"], "tab");

    // N2: a leading hp:ctrl wrapper refuses `before` in discovery, while
    // `after` remains available and a leading native tab stays allowed.
    let leading = c.outline("\u{fffc}L");
    let anchors = leading["edits"]["text.replace"]["controlAnchors"]
        .as_array()
        .unwrap();
    assert_eq!(anchors.len(), 1);
    assert_eq!(anchors[0]["kind"], "ctrl");
    assert_eq!(anchors[0]["before"]["available"], false);
    assert_eq!(anchors[0]["before"]["reason"], "leading_ctrl_edge");
    assert_eq!(anchors[0]["after"]["available"], true);

    // N3: a control followed by a combining mark refuses `after` in discovery.
    let combining = c.outline("a\t\u{301}");
    let anchors = combining["edits"]["text.replace"]["controlAnchors"]
        .as_array()
        .unwrap();
    assert_eq!(anchors.len(), 1);
    assert_eq!(anchors[0]["kind"], "tab");
    assert_eq!(anchors[0]["before"]["available"], true);
    assert_eq!(anchors[0]["after"]["available"], false);
    assert_eq!(anchors[0]["after"]["reason"], "grapheme_boundary_unsafe");

    // A CDATA neighbour is a barrier, not an available anchor side.
    let cdata = c.outline("CD");
    let anchors = cdata["edits"]["text.replace"]["controlAnchors"]
        .as_array()
        .unwrap();
    assert_eq!(anchors.len(), 1);
    assert_eq!(anchors[0]["before"]["available"], false);
    assert_eq!(anchors[0]["before"]["reason"], "barrier_at_boundary");

    // An astral scalar after the control does not extend the grapheme.
    let astral = c.outline("🙂");
    let anchors = astral["edits"]["text.replace"]["controlAnchors"]
        .as_array()
        .unwrap();
    assert_eq!(anchors.len(), 1);
    assert_eq!(anchors[0]["after"]["available"], true);

    // The bounded 64-anchor page keeps correct ordinals and marks truncation.
    // The fixture carries actual 63/64/65/70-control paragraphs; the boundary
    // is derived from real input, never from a nonexistent synthetic anchor.
    for (prefix, expected, truncated) in [("B63", 63usize, false), ("B64", 64, false)] {
        let p = c.outline(prefix);
        let anchors = p["edits"]["text.replace"]["controlAnchors"]
            .as_array()
            .unwrap();
        assert_eq!(anchors.len(), expected, "{prefix}: {p}");
        assert_eq!(
            p["edits"]["text.replace"]["controlAnchorsTruncated"],
            json!(truncated),
            "{prefix}: {p}"
        );
        for (i, a) in anchors.iter().enumerate() {
            assert_eq!(a["ordinal"].as_u64(), Some(i as u64), "{prefix}: {a}");
        }
    }
    for prefix in ["B65", "B70"] {
        let p = c.outline(prefix);
        let anchors = p["edits"]["text.replace"]["controlAnchors"]
            .as_array()
            .unwrap();
        assert_eq!(anchors.len(), 64, "{prefix}: {p}");
        assert_eq!(
            p["edits"]["text.replace"]["controlAnchorsTruncated"],
            json!(true),
            "{prefix}: {p}"
        );
        for (i, a) in anchors.iter().enumerate() {
            assert_eq!(a["ordinal"].as_u64(), Some(i as u64), "{prefix}: {a}");
        }
    }

    // F9: a leading native tab is not hp:ctrl, so `before` stays available
    // and the request actually succeeds.
    let lead = c.outline("LEAD");
    let anchors = lead["edits"]["text.replace"]["controlAnchors"]
        .as_array()
        .unwrap();
    assert_eq!(anchors.len(), 1);
    assert_eq!(anchors[0]["kind"], "tab");
    assert_eq!(anchors[0]["before"]["available"], true);
    assert_eq!(anchors[0]["after"]["available"], true);
    let lead_id = lead["nodeId"].as_str().unwrap().to_string();
    let lead_before = c.call(
        "text.replace",
        json!({
            "target": lead_id,
            "insertAt": {"control": 0, "placement": "before"},
            "text": "X"
        }),
        false,
    );
    assert!(lead_before.ok, "{:?}", lead_before.diagnostics);
    assert_eq!(c.text(&lead_id), "X\tLEAD");
}

#[test]
fn before_text_policy_and_explicit_null_selector_are_enforced_at_the_request_layer() {
    let mut c = Case::new();
    let toc = c.find("  1. 중간");

    let no_preserve = c.exec.call(
        "text.replace",
        json!({
            "target": toc,
            "range": {"start": 0, "end": 1},
            "text": "Z",
            "controlsPlacement": "beforeText"
        }),
        Some(c.version),
        false,
    );
    assert!(!no_preserve.ok);
    assert_eq!(
        no_preserve.diagnostics[0].reason.as_deref(),
        Some("controls_placement_requires_preserve")
    );

    let with_insert = c.exec.call(
        "text.replace",
        json!({
            "target": toc,
            "insertAt": {"control": 0, "placement": "after"},
            "text": "Z",
            "controls": "preserve",
            "controlsPlacement": "beforeText"
        }),
        Some(c.version),
        false,
    );
    assert!(!with_insert.ok);
    assert_eq!(
        with_insert.diagnostics[0].reason.as_deref(),
        Some("controls_placement_not_applicable")
    );
    assert_eq!(c.version, 0);

    // Explicit null is accepted as absent by serde, matching the schema's
    // null-tolerant oneOf.
    let ok = c.call(
        "text.replace",
        json!({
            "target": toc,
            "range": null,
            "insertAt": {"control": 0, "placement": "after"},
            "text": "Z"
        }),
        false,
    );
    assert!(ok.ok, "{:?}", ok.diagnostics);
    assert_eq!(c.text(&toc), "  1. 중간 제목\tZ");
}
