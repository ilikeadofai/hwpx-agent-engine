//! Mandatory public/synthetic editing-fixture sweep.
//!
//! Every tracked `tests/fixtures/editing/*.hwpx` file plus
//! `tests/fixtures/paragraph/paragraphs.hwpx` is opened, every advertised
//! `text.replace` span is exercised with an exact-range dry run (no widened
//! request and no parameter overrides), and the export bytes and revision must
//! stay exactly unchanged.
mod common;

use hae_diag::{Code, Limits};
use hae_exec::SessionExecutor;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

/// Every tracked fixture under `tests/fixtures/editing/` at this source
/// revision. The directory listing is compared against this list so a removed
/// or newly added fixture cannot silently shrink the sweep.
const EDITING_FIXTURES: &[&str] = &[
    "char_format.hwpx",
    "char_refs_cdata.hwpx",
    "combining_across_runs.hwpx",
    "cropped_picture.hwpx",
    "effects_picture.hwpx",
    "equation.hwpx",
    "equations.hwpx",
    "fields.hwpx",
    "merged_cells.hwpx",
    "multi_section.hwpx",
    "multiparagraph_cell.hwpx",
    "narrow_edits.hwpx",
    "nested_table.hwpx",
    "nfc_nfd.hwpx",
    "opaque_attrs.hwpx",
    "para_format.hwpx",
    "section.hwpx",
    "shared_media.hwpx",
    "simple_cell.hwpx",
    "split_runs.hwpx",
    "tabs_control.hwpx",
    "zwj_emoji_across_runs.hwpx",
];

#[test]
fn public_editing_fixtures_advertised_spans_match_dry_runs() {
    let fixtures = common::fixture("tests/fixtures");
    let editing = common::fixture("tests/fixtures/editing");
    let mut names: Vec<String> = fs::read_dir(&editing)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|ext| ext == "hwpx"))
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        EDITING_FIXTURES
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>(),
        "the sweep must cover every tracked editing fixture"
    );

    let mut paths: Vec<PathBuf> = names.iter().map(|name| editing.join(name)).collect();
    paths.push(common::fixture("tests/fixtures/paragraph/paragraphs.hwpx"));
    let out = common::temp_dir("hae-editable-public-");
    let (mut files, mut paragraphs, mut spans_checked) = (0, 0, 0);
    for path in paths {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let original = fs::read(&path).unwrap();
        let mut exec = SessionExecutor::new(&fixtures, &out, Limits::default()).unwrap();
        let opened = exec.call("document.open", json!({ "path": &path }), None, false);
        assert!(opened.ok, "{name}: document.open: {:?}", opened.diagnostics);
        assert_eq!(exec.current_revision().unwrap(), 0, "{name}");

        // The unmodified passthrough export is the baseline that every dry run
        // must leave byte-identical.
        let before_path = out.join(format!("{files}-before.hwpx"));
        let exported = exec.call(
            "document.export",
            json!({ "path": before_path }),
            None,
            false,
        );
        assert!(
            exported.ok,
            "{name}: export before: {:?}",
            exported.diagnostics
        );
        let before = fs::read(&before_path).unwrap();
        assert_eq!(
            before, original,
            "{name}: unmodified export must equal the fixture bytes"
        );

        let mut items = Vec::new();
        let mut cursor = Value::Null;
        loop {
            let params = if cursor.is_null() {
                json!({})
            } else {
                json!({ "cursor": cursor })
            };
            let page = exec.call("document.inspect", params, None, false);
            assert!(page.ok, "{name}: document.inspect: {:?}", page.diagnostics);
            let page = page.result.unwrap();
            assert_eq!(page["revision"], 0, "{name}");
            items.extend(page["items"].as_array().unwrap().iter().cloned());
            cursor = page["nextCursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        assert!(!items.is_empty(), "{name}: inspect returned no nodes");

        for item in &items {
            if item["kind"] != "paragraph" {
                continue;
            }
            paragraphs += 1;
            let node_id = item["nodeId"].as_str().unwrap();
            let got = exec.call("element.get", json!({ "target": node_id }), None, false);
            assert!(got.ok, "{name}/{node_id}: {:?}", got.diagnostics);
            let got = got.result.unwrap();
            assert_eq!(
                got["outline"], *item,
                "{name}/{node_id}: inspect and element.get disagree"
            );
            let len = got["graphemeCount"].as_u64().unwrap();
            let spans = item["textSpans"].as_array().unwrap();
            let mut end = 0;
            for span in spans {
                let start = span["start"].as_u64().unwrap();
                let stop = span["end"].as_u64().unwrap();
                assert!(
                    start >= end && start <= stop && stop <= len,
                    "{name}/{node_id}: invalid advertised span {span} (len {len})"
                );
                end = stop;
                // Exact advertised range, default parameters, dry run only.
                let r = exec.call(
                    "text.replace",
                    json!({ "target": node_id, "range": span, "text": "X" }),
                    Some(0),
                    true,
                );
                assert!(
                    r.ok,
                    "{name}/{node_id}: advertised span {span} dry run failed: {:?}",
                    r.diagnostics
                );
                assert_eq!(
                    r.result.unwrap()["afterVersion"],
                    0,
                    "{name}/{node_id}: dry run advanced the version"
                );
                spans_checked += 1;
            }
            assert_eq!(
                item["edits"]["text.replace"]["available"],
                !spans.is_empty()
                    || item["edits"]["text.replace"]["modes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|mode| mode == "replace"),
                "{name}/{node_id}: text.replace availability disagrees with its spans"
            );
        }

        let after_path = out.join(format!("{files}-after.hwpx"));
        let exported = exec.call(
            "document.export",
            json!({ "path": after_path }),
            None,
            false,
        );
        assert!(
            exported.ok,
            "{name}: export after: {:?}",
            exported.diagnostics
        );
        let after = fs::read(&after_path).unwrap();
        assert_eq!(after, before, "{name}: dry runs changed export bytes");
        assert_eq!(exec.current_revision().unwrap(), 0, "{name}");
        assert_eq!(
            exec.call("history.undo", json!({}), Some(0), false)
                .diagnostics[0]
                .code,
            Code::HistoryEmpty,
            "{name}: dry runs created history"
        );

        files += 1;
        fs::remove_file(before_path).unwrap();
        fs::remove_file(after_path).unwrap();
    }

    assert_eq!(files, EDITING_FIXTURES.len() + 1);
    assert!(paragraphs > 0, "no paragraph was inspected");
    assert!(spans_checked > 0, "no advertised span was exercised");
    eprintln!(
        "PUBLIC_EDITING_PROPERTY files={files} paragraphs={paragraphs} advertised_spans={spans_checked}"
    );
    let _ = fs::remove_dir_all(&out);
}
