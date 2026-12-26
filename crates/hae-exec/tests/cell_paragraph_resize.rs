//! Session-level contract for `cell.setText` paragraph-count resize: dryRun,
//! revision/version, undo/redo, late-batch rollback, result references, schema
//! and the unchanged command count.
use hae_diag::{Code, Limits};
use hae_exec::{command_describe, command_list, CellSetTextParams, SessionExecutor};
use hae_package::PackageState;
use hae_zip::Archive;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, OnceLock};

fn python() -> Command {
    use std::ffi::{OsStr, OsString};
    use std::process::{Command, Stdio};

    struct Interpreter {
        program: OsString,
        args: &'static [&'static str],
    }
    const NO_ARGS: &[&str] = &[];
    const PY_LAUNCHER_ARGS: &[&str] = &["-3"];
    const MARKER: &str = "hae-python3-ok";
    const PROBE: &str =
        "import sys; sys.exit(1) if sys.version_info[0] != 3 else print('hae-python3-ok')";

    fn probe(program: &OsStr, args: &[&str]) -> Result<(), String> {
        let out = Command::new(program)
            .args(args)
            .args(["-I", "-X", "utf8", "-c", PROBE])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("could not be started: {e}"))?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        if out.status.success() && stdout.trim() == MARKER {
            return Ok(());
        }
        Err(format!("not Python 3 (exit {})", out.status))
    }

    fn detect() -> Result<Interpreter, String> {
        if let Some(explicit) = std::env::var_os("HAE_PYTHON") {
            return probe(&explicit, NO_ARGS).map(|()| Interpreter {
                program: explicit,
                args: NO_ARGS,
            });
        }
        let mut candidates: Vec<(&str, &'static [&'static str])> =
            vec![("python3", NO_ARGS), ("python", NO_ARGS)];
        if cfg!(windows) {
            candidates.push(("py", PY_LAUNCHER_ARGS));
        }
        for (program, args) in candidates {
            if probe(OsStr::new(program), args).is_ok() {
                return Ok(Interpreter {
                    program: program.into(),
                    args,
                });
            }
        }
        Err("Python 3 not found; set HAE_PYTHON".into())
    }

    static PYTHON: OnceLock<Result<Interpreter, String>> = OnceLock::new();
    match PYTHON.get_or_init(detect) {
        Ok(i) => {
            let mut c = Command::new(&i.program);
            c.args(i.args);
            c
        }
        Err(e) => panic!("{e}"),
    }
}

fn fixture() -> &'static [u8] {
    static FIXTURE: OnceLock<Vec<u8>> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let dir = std::env::temp_dir().join(hae_model::new_id("hae-cell-resize-exec-").unwrap());
        fs::create_dir(&dir).unwrap();
        let status = python()
            .arg("-I")
            .arg(root.join("tests/fixtures/editing/gen_cell_paragraph_resize.py"))
            .arg(&dir)
            .status()
            .unwrap();
        assert!(status.success());
        let bytes = fs::read(dir.join("cell_paragraph_resize.hwpx")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        bytes
    })
}

struct Harness(PathBuf);
impl Harness {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(hae_model::new_id("hae-cell-resize-run-").unwrap());
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn open(&self) -> SessionExecutor {
        let path = self.0.join("input.hwpx");
        fs::write(&path, fixture()).unwrap();
        let mut exec = SessionExecutor::new(&self.0, &self.0, Limits::default()).unwrap();
        query(&mut exec, "document.open", json!({"path": path}));
        exec
    }
    fn export(&self, exec: &mut SessionExecutor, name: &str) -> Vec<u8> {
        let path = self.0.join(name);
        query(exec, "document.export", json!({"path": path}));
        fs::read(path).unwrap()
    }
}
impl Drop for Harness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn query(exec: &mut SessionExecutor, command: &str, params: Value) -> Value {
    let r = exec.call(command, params, None, false);
    assert!(r.ok, "{command}: {:?}", r.diagnostics);
    r.result.unwrap()
}

fn cell(exec: &mut SessionExecutor, row: u32, col: u32) -> String {
    let table = query(exec, "element.query", json!({"kind":"table"}))["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_string();
    query(
        exec,
        "element.query",
        json!({"table": table, "row": row, "col": col}),
    )["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_string()
}

fn with_section(bytes: &[u8], section: &str) -> Vec<u8> {
    let limits = Limits::default();
    let archive = Archive::open(bytes.to_vec(), &limits).unwrap();
    let mut state = PackageState::from_archive(&archive);
    state.set("Contents/section0.xml", Arc::from(section.as_bytes()));
    hae_zip::write(&archive, &hae_package::zip_plan(&archive, &state).unwrap()).unwrap()
}

fn section(bytes: &[u8]) -> String {
    let archive = Archive::open(bytes.to_vec(), &Limits::default()).unwrap();
    String::from_utf8(
        archive
            .get("Contents/section0.xml")
            .unwrap()
            .payload()
            .to_vec(),
    )
    .unwrap()
}

fn paragraph_ids_of(exec: &mut SessionExecutor, cell: &str) -> Vec<String> {
    query(
        exec,
        "element.query",
        json!({"kind":"paragraph", "ancestor": cell}),
    )["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["nodeId"].as_str().unwrap().to_string())
        .collect()
}

fn resize_params(target: &str, paragraphs: &[&str], sources: Option<Vec<usize>>) -> Value {
    let mut v = json!({
        "target": target,
        "paragraphs": paragraphs,
        "allowParagraphCountChange": true
    });
    if let Some(s) = sources {
        v["paragraphSources"] = json!(s);
    }
    v
}

/// Full, strong independent expectation for the 0,0 [7,8] result. The
/// native p/run ids are stripped, while every remaining p/run attribute,
/// including the opaque x:keep/x:r pair, is required explicitly.
fn full_oracle_expectation() -> Value {
    json!({
        "cells": [{
            "row": 0, "col": 0,
            "paragraphs": [
                {
                    "text":"초록","paraPrIDRef":"17","charPrIDRef":"107",
                    "pId":null,"runId":null,
                    "pAttrs":{"paraPrIDRef":"17","{urn:opaque}keep":"p7"},
                    "runAttrs":{"charPrIDRef":"107","{urn:opaque}r":"visible"}
                },
                {
                    "text":"주제어","paraPrIDRef":"18","charPrIDRef":"108",
                    "pId":null,"runId":null,
                    "pAttrs":{"paraPrIDRef":"18"},
                    "runAttrs":{"charPrIDRef":"108"}
                }
            ]
        }]
    })
}

#[test]
fn dry_run_predicts_one_revision_and_leaves_bytes_unchanged() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 0);
    let before = h.export(&mut exec, "before.hwpx");
    let r = exec.call(
        "cell.setText",
        resize_params(&c, &["초록", "주제어"], Some(vec![7, 8])),
        Some(0),
        true,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let v = r.result.unwrap();
    assert_eq!(v["dryRun"], true);
    assert_eq!(v["beforeVersion"], 0);
    assert_eq!(v["afterVersion"], 0);
    assert_eq!(v["predictedAfterVersion"], 1);
    assert!(!v["changedIds"].as_array().unwrap().is_empty());
    let after = h.export(&mut exec, "after-dry.hwpx");
    assert_eq!(after, before, "dryRun must not change exported bytes");
}

#[test]
fn undo_and_redo_restore_exact_bytes() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 0);
    let before_ids = paragraph_ids_of(&mut exec, &c);
    let before = h.export(&mut exec, "before.hwpx");
    let r = exec.call(
        "cell.setText",
        resize_params(&c, &["초록", "주제어"], Some(vec![7, 8])),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let after_ids = paragraph_ids_of(&mut exec, &c);
    assert_eq!(
        after_ids,
        vec![before_ids[7].clone(), before_ids[8].clone()]
    );
    let after = h.export(&mut exec, "after.hwpx");
    assert_ne!(after, before);
    let undo = exec.call("history.undo", json!({}), Some(1), false);
    assert!(undo.ok, "{:?}", undo.diagnostics);
    let undone = h.export(&mut exec, "undone.hwpx");
    assert_eq!(undone, before, "undo must restore the exact original bytes");
    assert_eq!(
        paragraph_ids_of(&mut exec, &c),
        before_ids,
        "undo must restore every original paragraph node id, not just bytes"
    );
    let redo = exec.call("history.redo", json!({}), Some(2), false);
    assert!(redo.ok, "{:?}", redo.diagnostics);
    let redone = h.export(&mut exec, "redone.hwpx");
    assert_eq!(redone, after, "redo must restore the exact applied bytes");
    assert_eq!(
        paragraph_ids_of(&mut exec, &c),
        after_ids,
        "redo must restore the same retained paragraph node ids"
    );
}

#[test]
fn late_batch_failure_rolls_back_the_resize() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 0);
    let before_ids = paragraph_ids_of(&mut exec, &c);
    let before_rev = query(&mut exec, "document.stats", json!({}))["revision"]
        .as_u64()
        .unwrap();
    let before = h.export(&mut exec, "before.hwpx");
    let r = exec.call(
        "command.batch",
        json!({
            "steps": [
                {"command":"cell.setText","params": resize_params(&c, &["초록","주제어"], Some(vec![7,8]))},
                {"command":"text.replace","params": {"target": c, "range":{"start":0,"end":1},"text":"X"}}
            ]
        }),
        Some(before_rev),
        false,
    );
    assert!(!r.ok, "the second step must fail");
    assert_eq!(r.diagnostics[0].code, Code::Unsupported);
    let after = h.export(&mut exec, "after-failed-batch.hwpx");
    assert_eq!(after, before, "a failed batch must leave no partial resize");
    assert_eq!(
        paragraph_ids_of(&mut exec, &c),
        before_ids,
        "failed batch must not retain a partial paragraph-id remap"
    );
    assert_eq!(
        query(&mut exec, "document.stats", json!({}))["revision"]
            .as_u64()
            .unwrap(),
        before_rev,
        "failed batch must not advance the revision"
    );
    let undo = exec.call("history.undo", json!({}), Some(before_rev), false);
    assert!(!undo.ok, "failed batch must not create an undo unit");
    assert_eq!(undo.diagnostics[0].code, Code::HistoryEmpty);
}

#[test]
fn expected_version_conflict_is_unchanged() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 0);
    let before = h.export(&mut exec, "before.hwpx");
    let r = exec.call(
        "cell.setText",
        resize_params(&c, &["초록", "주제어"], Some(vec![7, 8])),
        Some(9),
        false,
    );
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::VersionConflict);
    let after = h.export(&mut exec, "after-conflict.hwpx");
    assert_eq!(after, before);
}

#[test]
fn result_exposes_actual_retained_and_created_paragraph_ids() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 0);
    let r = exec.call(
        "cell.setText",
        resize_params(&c, &["초록", "주제어"], Some(vec![7, 8])),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let report = r.result.as_ref().unwrap()["paragraph"][0].clone();
    assert_eq!(report["command"], "cell.setText");
    assert_eq!(report["removed"].as_array().unwrap().len(), 9);
    assert!(report["created"].as_array().unwrap().is_empty());
    let retained = report["retained"].as_array().unwrap();
    assert_eq!(retained.len(), 2);
    let paragraphs = query(
        &mut exec,
        "element.query",
        json!({"kind":"paragraph", "ancestor": c}),
    )["matches"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(paragraphs.len(), 2);
    for item in retained {
        let idx = item["toIndex"].as_u64().unwrap() as usize;
        assert_eq!(paragraphs[idx]["nodeId"], item["nodeId"]);
    }
    let removed = report["removed"].as_array().unwrap();
    assert!(removed
        .iter()
        .all(|id| !paragraphs.iter().any(|p| &p["nodeId"] == id)));
}

#[test]
fn grow_reports_two_created_nodes_that_are_really_queryable() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 1);
    let r = exec.call(
        "cell.setText",
        resize_params(&c, &["A", "B", "C"], None),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let created = r.result.as_ref().unwrap()["paragraph"][0]["created"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(created.len(), 2);
    let paragraphs = query(
        &mut exec,
        "element.query",
        json!({"kind":"paragraph", "ancestor": c}),
    )["matches"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(paragraphs.len(), 3);
    for item in created {
        assert!(paragraphs.iter().any(|p| p["nodeId"] == item["nodeId"]));
    }
}

#[test]
fn raw_zip_xml_independent_oracle_accepts_the_export() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 0);
    let r = exec.call(
        "cell.setText",
        resize_params(&c, &["초록", "주제어"], Some(vec![7, 8])),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let result = h.0.join("oracle-result.hwpx");
    query(&mut exec, "document.export", json!({"path": result}));
    let expect = h.0.join("oracle-expect.json");
    fs::write(
        &expect,
        serde_json::to_vec(&full_oracle_expectation()).unwrap(),
    )
    .unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = python()
        .arg("-I")
        .arg(root.join("tests/fixtures/editing/cell_resize_oracle.py"))
        .arg(h.0.join("input.hwpx"))
        .arg(&result)
        .arg(&expect)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "oracle rejected export: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn schema_adds_fields_without_changing_the_global_command_count() {
    assert_eq!(command_list().len(), 67);
    let d = command_describe("cell.setText").unwrap();
    let p = &d.input_schema["properties"];
    assert_eq!(p["allowParagraphCountChange"]["type"], "boolean");
    assert_eq!(p["allowParagraphCountChange"]["default"], false);
    assert_eq!(p["paragraphSources"]["type"], "array");
    assert_eq!(p["paragraphSources"]["items"]["minimum"], 0);
    let legacy: CellSetTextParams =
        serde_json::from_value(json!({"target":"n","paragraphs":["a"]})).unwrap();
    assert!(!legacy.allow_paragraph_count_change);
    assert!(legacy.paragraph_sources.is_none());
    let opted: CellSetTextParams = serde_json::from_value(json!({
        "target":"n","paragraphs":["a","b"],
        "allowParagraphCountChange":true,"paragraphSources":[3,4]
    }))
    .unwrap();
    assert!(opted.allow_paragraph_count_change);
    assert_eq!(opted.paragraph_sources, Some(vec![3, 4]));
}

#[test]
fn text_form_rejects_resize_options_at_the_session_boundary() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 1);
    let r = exec.call(
        "cell.setText",
        json!({"target": c, "text": "x", "allowParagraphCountChange": true}),
        Some(0),
        false,
    );
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::InvalidArgument);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("text_resize_unsupported")
    );
}

#[test]
fn sources_without_opt_in_are_rejected_without_change() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 1);
    let before = h.export(&mut exec, "before.hwpx");
    let r = exec.call(
        "cell.setText",
        json!({"target": c, "paragraphs": ["A"], "paragraphSources": [0]}),
        Some(0),
        false,
    );
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::InvalidArgument);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("paragraph_sources_require_opt_in")
    );
    let after = h.export(&mut exec, "after.hwpx");
    assert_eq!(after, before);
}

#[test]
fn a_batch_can_address_a_paragraph_moved_by_the_resize() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 0);
    let before = paragraph_ids_of(&mut exec, &c);
    let moved = before[7].clone();
    let r = exec.call(
        "command.batch",
        json!({
            "steps": [
                {"command":"cell.setText","params": resize_params(&c, &["초록","주제어"], Some(vec![7,8]))},
                {"command":"text.replace","params": {"target": moved, "range":{"start":0,"end":1},"text":"X"}}
            ]
        }),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let paragraphs = query(
        &mut exec,
        "element.query",
        json!({"kind":"paragraph", "ancestor": c}),
    )["matches"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(paragraphs.len(), 2);
    assert_eq!(paragraphs[0]["nodeId"].as_str().unwrap(), before[7]);
    assert_eq!(paragraphs[0]["textPreview"], "X록");
}

#[test]
fn batch_can_follow_a_reordered_one_zero_remap() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 2, 0);
    let before = paragraph_ids_of(&mut exec, &c);
    let moved = before[1].clone();
    let r = exec.call(
        "command.batch",
        json!({
            "steps": [
                {"command":"cell.setText","params": resize_params(&c, &["둘","첫"], Some(vec![1,0]))},
                {"command":"text.replace","params": {"target": moved, "range":{"start":0,"end":1},"text":"X"}}
            ]
        }),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let paragraphs = query(
        &mut exec,
        "element.query",
        json!({"kind":"paragraph", "ancestor": c}),
    )["matches"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(paragraphs.len(), 2);
    assert_eq!(paragraphs[0]["nodeId"].as_str().unwrap(), before[1]);
    assert_eq!(paragraphs[1]["nodeId"].as_str().unwrap(), before[0]);
    assert_eq!(paragraphs[0]["textPreview"], "X");
}

#[test]
fn one_thousand_twenty_four_results_are_allowed_at_the_session_boundary() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 1);
    let values: Vec<String> = (0..1024).map(|i| format!("p{i}")).collect();
    let refs: Vec<&str> = values.iter().map(String::as_str).collect();
    let r = exec.call(
        "cell.setText",
        resize_params(&c, &refs, None),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let report = &r.result.as_ref().unwrap()["paragraph"][0];
    assert_eq!(report["count"], 1024);
    assert_eq!(report["created"].as_array().unwrap().len(), 1023);
    let paragraphs = query(
        &mut exec,
        "element.query",
        json!({"kind":"paragraph", "ancestor": c}),
    )["matches"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(paragraphs.len(), 1024);
}

#[test]
fn one_thousand_twenty_five_results_are_rejected_at_the_session_boundary() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 1);
    let before = h.export(&mut exec, "before.hwpx");
    let values: Vec<String> = (0..1025).map(|i| format!("p{i}")).collect();
    let refs: Vec<&str> = values.iter().map(String::as_str).collect();
    let r = exec.call(
        "cell.setText",
        resize_params(&c, &refs, None),
        Some(0),
        false,
    );
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::InvalidArgument);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("paragraph_count_out_of_range")
    );
    let after = h.export(&mut exec, "after.hwpx");
    assert_eq!(after, before);
}

#[test]
fn other_cells_keep_their_paragraph_node_ids() {
    let h = Harness::new();
    let mut exec = h.open();
    let target = cell(&mut exec, 0, 0);
    let mut others = Vec::new();
    for (row, col) in [(0u32, 1u32), (0, 2), (2, 0), (2, 1), (2, 2), (3, 0), (3, 2)] {
        let c = cell(&mut exec, row, col);
        others.push((c.clone(), paragraph_ids_of(&mut exec, &c)));
    }
    let r = exec.call(
        "cell.setText",
        resize_params(&target, &["초록", "주제어"], Some(vec![7, 8])),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    for (c, ids) in others {
        assert_eq!(
            paragraph_ids_of(&mut exec, &c),
            ids,
            "non-target cell {c} paragraph ids changed"
        );
    }
    let mut all: Vec<String> = query(&mut exec, "element.query", json!({"kind":"paragraph"}))
        ["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["nodeId"].as_str().unwrap().to_string())
        .collect();
    let n = all.len();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), n, "duplicate paragraph node ids after resize");
}

#[test]
fn schema_encodes_cross_field_constraints_and_rejects_null_sources() {
    let d = command_describe("cell.setText").unwrap();
    let schema = &d.input_schema;
    assert!(schema["allOf"].as_array().is_some_and(|v| v.len() >= 2));
    assert_eq!(schema["properties"]["paragraphs"]["maxItems"], 1024);
    assert_eq!(schema["properties"]["paragraphSources"]["maxItems"], 1024);
    assert_eq!(schema["properties"]["paragraphSources"]["minItems"], 1);
    assert!(schema["properties"]["paragraphSources"]["items"]["minimum"] == 0);
    let null: std::result::Result<CellSetTextParams, _> = serde_json::from_value(json!({
        "target":"n", "paragraphs":["a"], "paragraphSources": null
    }));
    assert!(
        null.is_err(),
        "null must not silently mean omitted defaults"
    );
    let omitted: CellSetTextParams =
        serde_json::from_value(json!({"target":"n","paragraphs":["a"]})).unwrap();
    assert!(omitted.paragraph_sources.is_none());
}

#[test]
fn python_oracle_rejects_forged_opaque_attribute_drops() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 0);
    let r = exec.call(
        "cell.setText",
        resize_params(&c, &["초록", "주제어"], Some(vec![7, 8])),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let result = h.0.join("oracle-result.hwpx");
    query(&mut exec, "document.export", json!({"path": result}));
    let expect = h.0.join("oracle-expect.json");
    fs::write(
        &expect,
        serde_json::to_vec(&full_oracle_expectation()).unwrap(),
    )
    .unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ok = python()
        .arg("-I")
        .arg(root.join("tests/fixtures/editing/cell_resize_oracle.py"))
        .arg(h.0.join("input.hwpx"))
        .arg(&result)
        .arg(&expect)
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "oracle rejected the valid export: {} {}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );
    // Drop both opaque attributes from the target result; an independent
    // attribute-map check must reject this, not only an unchanged candidate.
    let forged_section = section(&fs::read(&result).unwrap())
        .replace(r#" x:keep="p7""#, "")
        .replace(r#" x:r="visible""#, "");
    let forged = with_section(&fs::read(&result).unwrap(), &forged_section);
    let forged_path = h.0.join("oracle-forged.hwpx");
    fs::write(&forged_path, forged).unwrap();
    let rejected = python()
        .arg("-I")
        .arg(root.join("tests/fixtures/editing/cell_resize_oracle.py"))
        .arg(h.0.join("input.hwpx"))
        .arg(&forged_path)
        .arg(&expect)
        .arg("--expect-reject")
        .output()
        .unwrap();
    assert!(
        rejected.status.success(),
        "oracle accepted a forged x:keep/x:r drop: {} {}",
        String::from_utf8_lossy(&rejected.stdout),
        String::from_utf8_lossy(&rejected.stderr)
    );
}

#[test]
fn cache_removals_are_the_actual_carrier_to_section_end_scope() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 0);
    let before = section(&fs::read(h.0.join("input.hwpx")).unwrap())
        .matches("<hp:linesegarray")
        .count();
    assert!(before >= 2);
    let r = exec.call(
        "cell.setText",
        resize_params(&c, &["초록", "주제어"], Some(vec![7, 8])),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    assert_eq!(
        r.result.as_ref().unwrap()["cacheRemovals"]["Contents/section0.xml"],
        before
    );
}

#[test]
fn negative_float_and_out_of_range_donor_indices_are_rejected() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 1);
    for sources in [json!([-1]), json!([1.5]), json!([u64::MAX])] {
        let r = exec.call(
            "cell.setText",
            json!({
                "target": c,
                "paragraphs": ["A"],
                "allowParagraphCountChange": true,
                "paragraphSources": sources
            }),
            Some(0),
            false,
        );
        assert!(!r.ok, "bad source index was accepted: {sources}");
    }
}

#[test]
fn text_plus_sources_is_rejected_at_the_session_boundary_too() {
    let h = Harness::new();
    let mut exec = h.open();
    let c = cell(&mut exec, 0, 1);
    let before = h.export(&mut exec, "before.hwpx");
    let r = exec.call(
        "cell.setText",
        json!({"target": c, "text": "x", "paragraphSources": [0]}),
        Some(0),
        false,
    );
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::InvalidArgument);
    let after = h.export(&mut exec, "after.hwpx");
    assert_eq!(after, before);
}
