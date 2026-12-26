//! `EQUATION_FONT_PREFIX_AMBIGUOUS`: a bounded warning for the native HWP
//! equation lexer's glued font-command prefixes.
//!
//! These tests need no renderer. They exercise the real executor, the shared
//! `hae-edit` predicate used by `equation.insert`, `equation.setScript` and
//! `equation.measure`, batch/dry-run delivery and the no-rewrite contract.

use hae_diag::{Code, Limits};
use hae_exec::{ResponseEnvelope, SessionExecutor};
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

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
    let dir = Tmp::new("hae-eq-prefix-");
    let mut exec = SessionExecutor::new(&dir.0, &dir.0, Limits::default()).unwrap();
    let src = dir.0.join("source.hwpx");
    let r = exec.call(
        "document.create",
        json!({"path":src,"paragraphs":["anchor","following"]}),
        None,
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let r = exec.call("document.open", json!({"path":src}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    (exec, dir)
}

fn anchor(exec: &mut SessionExecutor) -> (String, u64) {
    let r = exec.call(
        "element.query",
        json!({"kind":"paragraph","textContains":"anchor"}),
        None,
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let node = r.result.unwrap()["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_string();
    let r = exec.call("document.inspect", json!({}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    (node, r.result.unwrap()["revision"].as_u64().unwrap())
}

fn insert(
    exec: &mut SessionExecutor,
    anchor: &str,
    script: &str,
    version: u64,
    dry_run: bool,
) -> ResponseEnvelope {
    exec.call(
        "equation.insert",
        json!({
            "target": anchor,
            "position": "after",
            "script": script,
            "width": 2000,
            "height": 2000,
        }),
        Some(version),
        dry_run,
    )
}

fn warning(r: &ResponseEnvelope) -> &hae_diag::Diagnostic {
    let hits: Vec<_> = r
        .diagnostics
        .iter()
        .filter(|d| d.code == Code::EquationFontPrefixAmbiguous)
        .collect();
    assert_eq!(hits.len(), 1, "one bounded warning: {:?}", r.diagnostics);
    let d = hits[0];
    assert_eq!(d.severity, hae_diag::Severity::Warning);
    assert_eq!(d.reason.as_deref(), Some("equation_font_prefix_ambiguous"));
    d
}

#[test]
fn insert_warns_without_rewriting_or_rejecting_rms() {
    let (mut exec, _dir) = session();
    let (anchor, version) = anchor(&mut exec);
    let script = "RMS(x) _{i}=...";
    let r = insert(&mut exec, &anchor, script, version, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let d = warning(&r);
    assert_eq!(d.detail.as_ref().unwrap()["offset"], 0);
    assert_eq!(d.detail.as_ref().unwrap()["command"], "RM");
    assert_eq!(d.detail.as_ref().unwrap()["next"], "S");
    let result = r.result.unwrap();
    assert_eq!(result["outcome"], "applied");
    assert_eq!(result["afterVersion"], version + 1);

    // The stored script is byte-for-byte the request; no auto-rewrite.
    let equation = result["objects"][0]["created"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["kind"] == "equation")
        .unwrap()["nodeId"]
        .as_str()
        .unwrap()
        .to_string();
    let g = exec.call("equation.get", json!({"target":equation}), None, false);
    assert!(g.ok, "{:?}", g.diagnostics);
    assert_eq!(g.result.unwrap()["equation"]["script"], script);
}

#[test]
fn delimited_lookalike_and_quoted_forms_do_not_warn() {
    let (mut exec, _dir) = session();
    let (anchor, mut version) = anchor(&mut exec);
    for script in [
        "{R}{M}{S}(x)",
        "rm {S}",
        "rm{S}",
        "R M S",
        "RmS(x)",
        "rMS(x)",
        "ＲＭＳ(x)",
        "rm한글",
        "format(x)",
        "formula",
    ] {
        let r = insert(&mut exec, &anchor, script, version, false);
        assert!(r.ok, "{script:?}: {:?}", r.diagnostics);
        assert!(
            r.diagnostics
                .iter()
                .all(|d| d.code != Code::EquationFontPrefixAmbiguous),
            "{script:?} must not warn: {:?}",
            r.diagnostics
        );
        version += 1;
    }
}

#[test]
fn number_token_prefixed_font_commands_warn_and_controls_do_not() {
    let (mut exec, _dir) = session();
    let (anchor, mut version) = anchor(&mut exec);
    // Native `read_number` ends before the letter, so `read_command` sees the
    // font command. These are the coefficient/subscript forms F4 missed.
    for (script, command, offset, next) in [
        ("1RMS(x)", "RM", 1usize, "S"),
        ("1rmS(x)", "rm", 1, "S"),
        ("2.5RMS(x)", "RM", 3, "S"),
        ("x_1RMS(x)", "RM", 3, "S"),
        ("sqrt{1RMS}", "RM", 6, "S"),
        ("1ITEM(x)", "IT", 1, "E"),
        ("1BOLDFACE(x)", "BOLD", 1, "F"),
        ("1boldX(x)", "bold", 1, "X"),
    ] {
        let r = insert(&mut exec, &anchor, script, version, false);
        assert!(r.ok, "{script:?}: {:?}", r.diagnostics);
        let d = warning(&r);
        let detail = d.detail.as_ref().unwrap();
        assert_eq!(detail["command"], command, "{script:?}");
        assert_eq!(detail["offset"], offset, "{script:?}");
        assert_eq!(detail["next"], next, "{script:?}");
        version += 1;
        let equation = r.result.unwrap()["objects"][0]["created"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["kind"] == "equation")
            .unwrap()["nodeId"]
            .as_str()
            .unwrap()
            .to_string();
        let g = exec.call("equation.get", json!({"target":equation}), None, false);
        assert_eq!(g.result.unwrap()["equation"]["script"], script);
    }

    // A digit *inside* a command run is not a token start: these must stay
    // silent, otherwise `x1RMS`/`1e3RMS` would be false positives.
    for script in [
        "x1RMS(x)",
        "1xRMS(x)",
        "1e3RMS(x)",
        "x1boldX(x)",
        "1xboldX(x)",
        "12x1RMS(x)",
        "1.5xRMS(x)",
    ] {
        let r = insert(&mut exec, &anchor, script, version, false);
        assert!(r.ok, "{script:?}: {:?}", r.diagnostics);
        assert!(
            r.diagnostics
                .iter()
                .all(|d| d.code != Code::EquationFontPrefixAmbiguous),
            "{script:?} must not warn: {:?}",
            r.diagnostics
        );
        version += 1;
    }
}

#[test]
fn warning_reports_codepoint_and_utf8_offsets() {
    let (mut exec, _dir) = session();
    let (anchor, version) = anchor(&mut exec);
    let r = insert(&mut exec, &anchor, "αRMS", version, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let d = warning(&r);
    let detail = d.detail.as_ref().unwrap();
    assert_eq!(detail["offset"], 1); // one codepoint for α
    assert_eq!(detail["utf8Offset"], 2); // two UTF-8 bytes for α
                                         // End offsets are part of each occurrence, not of the summary fields.
    let first = &detail["occurrences"][0];
    assert_eq!(first["end"], 3);
    assert_eq!(first["utf8End"], 4);
}

#[test]
fn dry_run_reports_the_warning_without_mutating_revision_or_history() {
    let (mut exec, _dir) = session();
    let (anchor, version) = anchor(&mut exec);
    let r = insert(&mut exec, &anchor, "RMS(x)", version, true);
    assert!(r.ok, "{:?}", r.diagnostics);
    warning(&r);
    let result = r.result.unwrap();
    assert_eq!(result["dryRun"], true);
    assert_eq!(result["afterVersion"], version);
    assert_eq!(result["predictedAfterVersion"], version + 1);
    let inspect = exec.call("document.inspect", json!({}), None, false);
    assert_eq!(inspect.result.unwrap()["revision"], version);
    let list = exec.call("equation.list", json!({}), None, false);
    assert_eq!(list.result.unwrap()["items"].as_array().unwrap().len(), 0);
}

#[test]
fn set_script_uses_the_same_predicate_and_keeps_the_script() {
    let (mut exec, _dir) = session();
    let (anchor, version) = anchor(&mut exec);
    let r = insert(&mut exec, &anchor, "x", version, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    assert!(r.diagnostics.is_empty());
    let equation = r.result.unwrap()["objects"][0]["created"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["kind"] == "equation")
        .unwrap()["nodeId"]
        .as_str()
        .unwrap()
        .to_string();
    let s = exec.call(
        "equation.setScript",
        json!({"target":equation,"script":"RMS"}),
        Some(version + 1),
        false,
    );
    assert!(s.ok, "{:?}", s.diagnostics);
    warning(&s);
    let g = exec.call("equation.get", json!({"target":equation}), None, false);
    assert_eq!(g.result.unwrap()["equation"]["script"], "RMS");
}

#[test]
fn batch_delivers_one_warning_per_insert_and_rolls_back_cleanly() {
    let (mut exec, _dir) = session();
    let (anchor, version) = anchor(&mut exec);
    let ok = exec.call(
        "command.batch",
        json!({"steps":[
            {"command":"equation.insert","params":{"target":anchor,"position":"after","script":"RMS","width":2000,"height":2000}},
            {"command":"equation.insert","params":{"target":anchor,"position":"after","script":"ITem","width":2000,"height":2000}}
        ]}),
        Some(version),
        false,
    );
    assert!(ok.ok, "{:?}", ok.diagnostics);
    let warnings: Vec<_> = ok
        .diagnostics
        .iter()
        .filter(|d| d.code == Code::EquationFontPrefixAmbiguous)
        .collect();
    assert_eq!(warnings.len(), 2, "{:?}", ok.diagnostics);
    assert_eq!(ok.result.unwrap()["afterVersion"], version + 1);

    // A later failing step makes the whole batch error-only; the first
    // insert's warning is not leaked as a successful result and nothing
    // commits.
    let before = exec.call("document.inspect", json!({}), None, false);
    let before_revision = before.result.unwrap()["revision"].as_u64().unwrap();
    let bad = exec.call(
        "command.batch",
        json!({"steps":[
            {"command":"equation.insert","params":{"target":anchor,"position":"after","script":"RMS","width":2000,"height":2000}},
            {"command":"table.delete","params":{"target":"n-does-not-exist"}}
        ]}),
        Some(version + 1),
        false,
    );
    assert!(!bad.ok);
    assert!(
        bad.diagnostics
            .iter()
            .all(|d| d.code != Code::EquationFontPrefixAmbiguous),
        "a failed batch must not deliver a success warning: {:?}",
        bad.diagnostics
    );
    let after = exec.call("document.inspect", json!({}), None, false);
    assert_eq!(
        after.result.unwrap()["revision"].as_u64().unwrap(),
        before_revision
    );
}

#[test]
fn occurrence_cap_and_json_budget_are_bounded() {
    let (mut exec, _dir) = session();
    let (anchor, version) = anchor(&mut exec);
    let script = "RMS ".repeat(20);
    let r = insert(&mut exec, &anchor, &script, version, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let d = warning(&r);
    let detail = d.detail.as_ref().unwrap();
    assert_eq!(detail["occurrenceCount"], 20);
    assert_eq!(detail["occurrences"].as_array().unwrap().len(), 8);
    assert_eq!(detail["occurrencesTruncated"], true);
    let encoded = serde_json::to_string(d).unwrap();
    assert!(!encoded.contains(script.as_str()));
    assert!(encoded.len() < 8192, "{} bytes", encoded.len());
}

#[test]
fn warning_code_is_registered_as_a_warning_without_a_new_command() {
    assert!(Code::EquationFontPrefixAmbiguous.is_warning());
    assert_eq!(
        Code::EquationFontPrefixAmbiguous.as_str(),
        "EQUATION_FONT_PREFIX_AMBIGUOUS"
    );
    let list = hae_exec::command_list();
    assert_eq!(list.len(), 69, "equation warnings add no command");
    assert!(!list.iter().any(|d| d.name == "equation.warn"));
}

#[test]
fn warning_detail_never_contains_the_whole_script() {
    let (mut exec, _dir) = session();
    let (anchor, version) = anchor(&mut exec);
    let long = format!("RMS{}tail", "a".repeat(500));
    let r = insert(&mut exec, &anchor, &long, version, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let d = warning(&r);
    let encoded = serde_json::to_string(d).unwrap();
    assert!(!encoded.contains(long.as_str()));
    assert!(encoded.len() < 4096, "{} bytes", encoded.len());
    let value = d.detail.as_ref().unwrap();
    assert!(
        value["occurrences"][0]["remainder"]
            .as_str()
            .unwrap()
            .chars()
            .count()
            <= 24
    );
}

#[test]
fn no_op_set_script_and_unrelated_words_stay_silent() {
    let (mut exec, _dir) = session();
    let (anchor, version) = anchor(&mut exec);
    let r = insert(&mut exec, &anchor, "x", version, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let equation = r.result.unwrap()["objects"][0]["created"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["kind"] == "equation")
        .unwrap()["nodeId"]
        .as_str()
        .unwrap()
        .to_string();
    let same = exec.call(
        "equation.setScript",
        json!({"target":equation,"script":"x"}),
        Some(version + 1),
        false,
    );
    assert!(same.ok);
    assert!(same.diagnostics.is_empty());
    let warn = |s: &str| !hae_edit::equation_script_diagnostics(s).is_empty();
    assert!(warn("RMS"));
    assert!(warn("rms"));
    assert!(warn("italic"));
    assert!(warn("BOLDFACE"));
    for s in [
        "format",
        "term",
        "alphabet",
        "RmS",
        "rm {S}",
        "{R}{M}{S}",
        "R M S",
        "rm한글",
        "ＲＭＳ",
    ] {
        assert!(!warn(s), "{s:?}");
    }
}

#[test]
fn json_detail_is_stable_and_small() {
    let d = &hae_edit::equation_script_diagnostics("RMS(x)")[0];
    let v: Value = serde_json::to_value(d).unwrap();
    assert_eq!(v["code"], "EQUATION_FONT_PREFIX_AMBIGUOUS");
    assert_eq!(v["severity"], "warning");
    assert_eq!(v["stage"], "validate");
    assert_eq!(v["reason"], "equation_font_prefix_ambiguous");
    assert_eq!(v["detail"]["command"], "RM");
    assert_eq!(v["detail"]["offset"], 0);
    assert_eq!(v["detail"]["utf8Offset"], 0);
    assert_eq!(v["detail"]["maxOccurrences"], 8);
    assert_eq!(v["detail"]["maxSnippetChars"], 24);
}
