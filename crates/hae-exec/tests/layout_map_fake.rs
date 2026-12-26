#![cfg(unix)]

//! Renderer-free `document.layoutMap` command tests.
//!
//! These use the recorded public dump/render-tree evidence through the real
//! join and executor, but inject a [`LayoutSnapshotSource`]. No bwrap, rhwp
//! binary, raster worker, or real renderer is started. The ignored
//! `layout_map.rs` tests are the separate real-renderer replay proof.

#[path = "contract/validate.rs"]
mod validate;

use hae_diag::{Code, Limits, Result};
use hae_exec::SessionExecutor;
use hae_render_rhwp::layout_map::LayoutIdentity;
use hae_render_rhwp::{join_pages, LayoutSnapshot, LayoutSnapshotSource};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

const SYNTH_DUMP: &str = include_str!("../../../tests/fixtures/layout-map/synth.dump-pages.json");
const SYNTH_TREES: &str =
    include_str!("../../../tests/fixtures/layout-map/synth.render-trees.reduced.json");
const SYNTH_EXPECTED: &str = include_str!("../../../tests/fixtures/layout-map/synth.expected.json");
const RS_DUMP: &str = include_str!(
    "../../../tests/fixtures/layout-map/research-school-plan-reference.dump-pages.json"
);
const RS_TREES: &str = include_str!(
    "../../../tests/fixtures/layout-map/research-school-plan-reference.render-trees.reduced.json"
);
const GH_DUMP: &str =
    include_str!("../../../tests/fixtures/layout-map/gyehoek-reference.dump-pages.json");
const GH_TREES: &str =
    include_str!("../../../tests/fixtures/layout-map/gyehoek-reference.render-trees.reduced.json");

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

struct FakeSnapshot {
    dump: Value,
    trees: Vec<Value>,
    input: String,
}

impl LayoutSnapshotSource for FakeSnapshot {
    fn layout_snapshot_with_budget(
        &self,
        doc: &hae_model::Document,
        _cancel: Option<&hae_render_rhwp::CancelToken>,
        _remaining_memory: u64,
    ) -> Result<LayoutSnapshot> {
        let info = join_pages(doc, &self.trees, &self.dump);
        Ok(LayoutSnapshot {
            info,
            dump: self.dump.clone(),
            identity: LayoutIdentity {
                map_version: hae_render_rhwp::layout_map::MAP_VERSION,
                input_sha256: self.input.clone(),
                renderer_sha256: "f".repeat(64),
                renderer_version: "rhwp vfake".into(),
                renderer_commit: Some("fake".into()),
                fonts_hash: None,
            },
        })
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

struct Env {
    exec: SessionExecutor,
    _tmp: [Tmp; 3],
}

fn env(document: &str, bytes: Vec<u8>, dump: &str, trees: &str) -> Env {
    let (input, output, tools) = (
        Tmp::new("lm-in-"),
        Tmp::new("lm-out-"),
        Tmp::new("lm-fake-"),
    );
    let path = input.0.join(document);
    fs::write(&path, bytes).unwrap();
    let mut exec = SessionExecutor::new(input.0.clone(), &output.0, Limits::default()).unwrap();
    let dump: Value = serde_json::from_str(dump).unwrap();
    let trees: Vec<Value> = serde_json::from_str(trees).unwrap();
    let input_sha = hae_package::sha256_hex(&fs::read(&path).unwrap());
    exec.set_layout_source(Arc::new(FakeSnapshot {
        dump,
        trees,
        input: input_sha,
    }));
    let open = exec.call("document.open", json!({ "path": path }), None, false);
    assert!(open.ok, "{:?}", open.diagnostics);
    let _ = open.result.unwrap()["documentId"].as_str().unwrap();
    Env {
        exec,
        _tmp: [input, output, tools],
    }
}

fn synth_env() -> Env {
    let expected: Value = serde_json::from_str(SYNTH_EXPECTED).unwrap();
    let bytes = synth_bytes();
    assert_eq!(
        hae_package::sha256_hex(&bytes),
        expected["synthHwpxSha256"].as_str().unwrap()
    );
    env("synth.hwpx", bytes, SYNTH_DUMP, SYNTH_TREES)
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
fn injected_snapshot_runs_the_command_without_bwrap_or_renderer() {
    let mut e = synth_env();
    let r = e.exec.call("document.layoutMap", json!({}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let v = r.result.unwrap();
    assert_eq!(v["source"], "renderer-estimated");
    assert_eq!(v["nativeComparison"], "not_checked");
    assert_eq!(v["pageBase"], 1);
    let expected: Value = serde_json::from_str(SYNTH_EXPECTED).unwrap();
    let want: usize = expected["paragraphs"]
        .as_object()
        .unwrap()
        .values()
        .map(|p| p["segments"].as_array().unwrap().len())
        .sum();
    assert_eq!(v["totalSegments"], want);
    assert_eq!(v["segments"].as_array().unwrap().len(), want);
    assert_eq!(v["allNodesMapped"], true);
    assert_eq!(v["complete"], true);
    assert!(v["layoutId"].as_str().unwrap().starts_with("lmap-"));
    assert_eq!(v["identity"]["rendererVersion"], "rhwp vfake");
    assert!(v["pages"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p.get("png").is_none()));
}

#[test]
fn results_match_the_published_schema() {
    let schema = hae_exec::command_describe("document.layoutMap")
        .unwrap()
        .output_schema;
    let mut e = synth_env();
    let id = paragraphs(&mut e)[1].0.clone();
    for params in [
        json!({}),
        json!({"limit":2,"lines":false}),
        json!({ "nodeIds": [id] }),
    ] {
        let r = e.exec.call("document.layoutMap", params, None, false);
        let v = r.result.unwrap();
        assert_eq!(validate::violations(&schema, &v, true), [""; 0]);
    }
}

#[test]
fn published_defaults_mean_the_same_as_leaving_them_out() {
    let schema = hae_exec::command_describe("document.layoutMap")
        .unwrap()
        .input_schema;
    let mut e = synth_env();
    let mut call = |params: Value| {
        let r = e.exec.call("document.layoutMap", params, None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        r.result.unwrap()
    };
    let omitted = call(json!({}));
    for name in ["limit", "lines"] {
        let default = schema["properties"][name]["default"].clone();
        assert!(!default.is_null(), "{name}");
        assert_eq!(call(json!({ name: default })), omitted, "{name}");
    }
}

#[test]
fn cursor_invalidates_after_edit_without_a_renderer() {
    let mut e = synth_env();
    let first = e
        .exec
        .call("document.layoutMap", json!({ "limit": 5 }), None, false);
    assert!(first.ok, "{:?}", first.diagnostics);
    let cursor = first.result.unwrap()["nextCursor"].clone();
    assert!(cursor.is_string());
    let ps = paragraphs(&mut e);
    let edit = e.exec.call(
        "text.replace",
        json!({ "target": ps[1].0, "range": {"start": 0, "end": 2}, "text": "다라" }),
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
}

#[test]
fn unconfigured_renderer_is_renderer_unavailable_without_bwrap() {
    let (input, output) = (Tmp::new("lm-in-"), Tmp::new("lm-out-"));
    let path = input.0.join("synth.hwpx");
    fs::write(&path, synth_bytes()).unwrap();
    let mut exec = SessionExecutor::new(input.0.clone(), &output.0, Limits::default()).unwrap();
    let open = exec.call("document.open", json!({ "path": path }), None, false);
    assert!(open.ok);
    let r = exec.call("document.layoutMap", json!({}), None, false);
    assert_eq!(r.diagnostics[0].code, Code::RendererUnavailable);
}

#[test]
fn research_school_both_streams_enumerate_and_complete_separately() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/corpus/research-school-plan-reference.hwpx");
    let bytes = fs::read(path).unwrap();
    let mut e = env("research-school.hwpx", bytes, RS_DUMP, RS_TREES);
    let mut cursor = Value::Null;
    let mut unmapped_cursor = Value::Null;
    let mut mapped = Vec::new();
    let mut unmapped = Vec::new();
    for page in 0..10 {
        let r = e.exec.call(
            "document.layoutMap",
            json!({
                "limit": 500,
                "cursor": cursor,
                "unmappedCursor": unmapped_cursor
            }),
            None,
            false,
        );
        assert!(r.ok, "{:?}", r.diagnostics);
        let v = r.result.unwrap();
        assert_eq!(v["unmappedTotal"], 389);
        assert_eq!(v["allNodesMapped"], false);
        mapped.extend(
            v["segments"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["nodeId"].as_str().unwrap().to_string()),
        );
        unmapped.extend(
            v["unmapped"]
                .as_array()
                .unwrap()
                .iter()
                .map(|u| u["nodeId"].as_str().unwrap().to_string()),
        );
        cursor = v["nextCursor"].clone();
        unmapped_cursor = v["unmappedNextCursor"].clone();
        if cursor.is_null() && unmapped_cursor.is_null() {
            assert_eq!(v["complete"], true);
            assert_eq!(v["unmappedComplete"], true);
            assert_eq!(v["segmentsComplete"], true);
            assert!(page >= 1, "both streams need more than one page");
            break;
        }
        assert_eq!(v["complete"], false);
        assert_eq!(
            v["unmapped"].as_array().unwrap().len(),
            200,
            "the first unmapped page is capped at 200 entries"
        );
    }
    assert!(cursor.is_null() && unmapped_cursor.is_null());
    assert_eq!(mapped.len(), 623);
    assert_eq!(unmapped.len(), 389);
    assert_eq!(
        mapped
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        623
    );
    assert_eq!(
        unmapped
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        389,
        "no duplicate ids across unmapped cursor pages"
    );
}

#[test]
fn gyehoek_unmapped_stream_enumerates_all_296_nested_paragraphs() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/corpus/gyehoek-reference.hwpx");
    let bytes = fs::read(path).unwrap();
    let mut e = env("gyehoek-reference.hwpx", bytes, GH_DUMP, GH_TREES);
    let mut unmapped_cursor = Value::Null;
    let mut seen = Vec::new();
    for _ in 0..10 {
        let r = e.exec.call(
            "document.layoutMap",
            json!({ "limit": 500, "unmappedCursor": unmapped_cursor }),
            None,
            false,
        );
        assert!(r.ok, "{:?}", r.diagnostics);
        let v = r.result.unwrap();
        assert_eq!(v["totalSegments"], 197);
        assert_eq!(v["segments"].as_array().unwrap().len(), 197);
        assert_eq!(v["segmentsComplete"], true);
        assert_eq!(v["unmappedTotal"], 296);
        assert_eq!(v["allNodesMapped"], false);
        seen.extend(
            v["unmapped"]
                .as_array()
                .unwrap()
                .iter()
                .map(|u| u["nodeId"].as_str().unwrap().to_string()),
        );
        unmapped_cursor = v["unmappedNextCursor"].clone();
        if unmapped_cursor.is_null() {
            assert_eq!(v["unmappedComplete"], true);
            assert_eq!(v["complete"], true);
            break;
        }
        assert_eq!(v["unmapped"].as_array().unwrap().len(), 200);
        assert_eq!(v["complete"], false);
    }
    assert!(unmapped_cursor.is_null());
    assert_eq!(seen.len(), 296);
    assert_eq!(
        seen.iter().collect::<std::collections::BTreeSet<_>>().len(),
        296
    );
}
