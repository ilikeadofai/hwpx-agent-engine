#![cfg(unix)]

//! `document.layoutMap` through the executor (PROPOSED, UNCOMPILED prototype).
//!
//! The renderer is a shell script that replays REAL rhwp v0.8.7 output recorded
//! for a synthetic document (tests/fixtures/layout-map/): `dump-pages --json`
//! and `export-render-tree`. It runs through the real sandbox, the real
//! tree-inventory checks and the real join, so only the renderer's answers are
//! canned. The synthetic document is created by `hae_package::create_hwpx`
//! and its hash is asserted against the fixture.

use hae_diag::{Code, Limits};
use hae_exec::SessionExecutor;
use hae_render_rhwp::{AdapterConfig, RhwpAdapter};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const DUMP: &str = include_str!("../../../tests/fixtures/layout-map/synth.dump-pages.json");
const TREES: &str =
    include_str!("../../../tests/fixtures/layout-map/synth.render-trees.reduced.json");
const EXPECTED: &str = include_str!("../../../tests/fixtures/layout-map/synth.expected.json");

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Tmp {
        let p = std::env::temp_dir().join(hae_model::new_id(tag).unwrap());
        fs::create_dir(&p).unwrap();
        Tmp(fs::canonicalize(p).unwrap())
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn synth_bytes() -> Vec<u8> {
    let filler = "이 문단은 레이아웃 지도 시험을 위한 합성 본문입니다. \
쪽을 넘기기 위해 충분히 긴 문장을 반복합니다. "
        .repeat(6);
    let mut paragraphs = vec!["개요".to_string()];
    paragraphs.extend((0..26).map(|i| format!("가{i} {filler}")));
    paragraphs.push("개요".to_string());
    paragraphs.extend((0..26).map(|i| format!("나{i} {filler}")));
    paragraphs.push("결론".to_string());
    hae_package::create::create_hwpx(
        &hae_package::create::DocumentSpec {
            title: Some("layout-map-synth".to_string()),
            paragraphs,
        },
        &Limits::default(),
    )
    .unwrap()
}

/// A "rhwp" that replays the recorded renderer output.
fn fake_rhwp(dir: &Path) -> PathBuf {
    let trees: Vec<Value> = serde_json::from_str(TREES).unwrap();
    let mut script = String::from("#!/usr/bin/sh\n");
    script.push_str("if [ \"$1\" = \"--version\" ]; then echo 'rhwp v0.8.7'; exit 0; fi\n");
    script.push_str(&format!(
        "if [ \"$1\" = dump-pages ]; then cat <<'EOF_DUMP'\n{DUMP}\nEOF_DUMP\nexit 0; fi\n"
    ));
    script.push_str("if [ \"$1\" = export-render-tree ]; then\n");
    for (i, t) in trees.iter().enumerate() {
        script.push_str(&format!(
            "cat > /out/render_tree_{:03}.json <<'EOF_T'\n{}\nEOF_T\n",
            i + 1,
            t
        ));
    }
    script.push_str("exit 0; fi\nexit 2\n");
    let bin = dir.join("fake_rhwp");
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

struct Env {
    exec: SessionExecutor,
    doc: String,
    _tmp: [Tmp; 3],
}

fn env() -> Env {
    let expected: Value = serde_json::from_str(EXPECTED).unwrap();
    let bytes = synth_bytes();
    assert_eq!(
        hae_package::sha256_hex(&bytes),
        expected["synthHwpxSha256"].as_str().unwrap(),
        "fixture was recorded from different bytes"
    );
    let (input, output, tools) = (Tmp::new("lm-in-"), Tmp::new("lm-out-"), Tmp::new("lm-bin-"));
    fs::write(input.0.join("synth.hwpx"), bytes).unwrap();
    let mut exec = SessionExecutor::new(input.0.clone(), &output.0, Limits::default()).unwrap();
    let mut cfg = AdapterConfig::new(fake_rhwp(&tools.0), &tools.0);
    cfg.limits = Limits::default();
    exec.set_renderer(Arc::new(RhwpAdapter::new(cfg)));
    let open = exec.call(
        "document.open",
        json!({ "path": input.0.join("synth.hwpx") }),
        None,
        false,
    );
    assert!(open.ok, "{:?}", open.diagnostics);
    let doc = open.result.unwrap()["documentId"]
        .as_str()
        .unwrap()
        .to_owned();
    Env {
        exec,
        doc,
        _tmp: [input, output, tools],
    }
}

fn paragraphs(e: &mut Env) -> Vec<(String, String)> {
    let r = e
        .exec
        .call("document.inspect", json!({ "limit": 500 }), None, false);
    r.result.unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "paragraph")
        .map(|i| {
            (
                i["nodeId"].as_str().unwrap().to_string(),
                i["textPreview"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

#[test]
#[ignore = "requires optional rhwp renderer; scripts/check.sh runs this when available"]
fn identical_headings_resolve_by_node_id_to_their_own_pages() {
    let mut e = env();
    let heads: Vec<String> = paragraphs(&mut e)
        .into_iter()
        .filter(|(_, t)| t == "개요")
        .map(|(id, _)| id)
        .collect();
    assert_eq!(heads.len(), 2);
    let r = e.exec.call(
        "document.layoutMap",
        json!({ "nodeIds": heads, "lines": false }),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let v = r.result.unwrap();
    assert_eq!(v["pageBase"], 1);
    assert_eq!(v["revision"], 0);
    assert_eq!(
        v["byNode"].get(heads[0].as_str()).unwrap()["pages"],
        json!([1])
    );
    assert_eq!(
        v["byNode"].get(heads[1].as_str()).unwrap()["pages"],
        json!([6])
    );
    assert_eq!(v["nativeComparison"], "not_checked");
    assert!(v["layoutId"].as_str().unwrap().starts_with("lmap-"));
    // No PNG/SVG machinery is involved.
    assert!(v["pages"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p.get("png").is_none()));
}

#[test]
#[ignore = "requires optional rhwp renderer; scripts/check.sh runs this when available"]
fn full_map_is_paged_by_cursor_and_matches_the_golden_segments() {
    let mut e = env();
    let expected: Value = serde_json::from_str(EXPECTED).unwrap();
    let want: usize = expected["paragraphs"]
        .as_object()
        .unwrap()
        .values()
        .map(|p| p["segments"].as_array().unwrap().len())
        .sum();
    let mut cursor = Value::Null;
    let mut got = 0usize;
    let mut layout = None::<String>;
    for _ in 0..100 {
        let r = e.exec.call(
            "document.layoutMap",
            json!({ "limit": 10, "cursor": cursor }),
            None,
            false,
        );
        assert!(r.ok, "{:?}", r.diagnostics);
        let v = r.result.unwrap();
        got += v["segments"].as_array().unwrap().len();
        let id = v["layoutId"].as_str().unwrap().to_string();
        assert_eq!(
            *layout.get_or_insert(id.clone()),
            id,
            "layout must not change between pages"
        );
        cursor = v["nextCursor"].clone();
        if cursor.is_null() {
            assert_eq!(v["complete"], true);
            break;
        }
        assert_eq!(v["complete"], false);
    }
    assert!(cursor.is_null());
    assert_eq!(got, want);
}

#[test]
#[ignore = "requires optional rhwp renderer; scripts/check.sh runs this when available"]
fn edit_invalidates_revision_cursor_and_expected_version() {
    let mut e = env();
    let first = e
        .exec
        .call("document.layoutMap", json!({ "limit": 5 }), None, false);
    let cursor = first.result.unwrap()["nextCursor"].clone();
    assert!(cursor.is_string());
    let ps = paragraphs(&mut e);
    let target = ps[1].0.clone();
    let edit = e.exec.call(
        "text.replace",
        json!({ "target": target, "range": {"start": 0, "end": 2}, "text": "다라" }),
        Some(0),
        false,
    );
    assert!(edit.ok, "{:?}", edit.diagnostics);
    let stale = e.exec.call(
        "document.layoutMap",
        json!({ "cursor": cursor }),
        None,
        false,
    );
    assert!(!stale.ok);
    assert_eq!(stale.diagnostics[0].code, Code::VersionConflict);
    let old_rev = e.exec.call("document.layoutMap", json!({}), Some(0), false);
    assert_eq!(old_rev.diagnostics[0].code, Code::VersionConflict);
    let fresh = e
        .exec
        .call("document.layoutMap", json!({ "limit": 5 }), Some(1), false);
    assert!(fresh.ok, "{:?}", fresh.diagnostics);
    assert_eq!(fresh.result.unwrap()["revision"], 1);
}

#[test]
#[ignore = "requires optional rhwp renderer; scripts/check.sh runs this when available"]
fn unknown_node_id_is_target_not_found() {
    let mut e = env();
    let r = e.exec.call(
        "document.layoutMap",
        json!({ "nodeIds": ["n-0000000000000000ff"] }),
        None,
        false,
    );
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::TargetNotFound);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("layout_map_unknown_node")
    );
    let _ = &e.doc;
}

#[test]
#[ignore = "requires optional rhwp renderer; scripts/check.sh runs this when available"]
fn unconfigured_renderer_is_renderer_unavailable() {
    let input = Tmp::new("lm-in-");
    let output = Tmp::new("lm-out-");
    fs::write(input.0.join("synth.hwpx"), synth_bytes()).unwrap();
    let mut exec = SessionExecutor::new(input.0.clone(), &output.0, Limits::default()).unwrap();
    let open = exec.call(
        "document.open",
        json!({ "path": input.0.join("synth.hwpx") }),
        None,
        false,
    );
    assert!(open.ok);
    let r = exec.call("document.layoutMap", json!({}), None, false);
    assert_eq!(r.diagnostics[0].code, Code::RendererUnavailable);
}
