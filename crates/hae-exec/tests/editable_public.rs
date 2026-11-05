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
    let (mut rejected_ranges, mut empty_paragraphs, mut format_dry_runs) = (0, 0, 0);
    let mut verification_refusals = 0;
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

        let queried = exec.call("element.query", json!({}), None, false);
        assert!(queried.ok, "{name}: {:?}", queried.diagnostics);
        assert_eq!(queried.result.unwrap()["matches"], json!(items), "{name}");
        let fixture_paragraphs = paragraphs;
        for item in &items {
            let edits = item["edits"].as_object().unwrap();
            assert_eq!(
                item["editable"],
                edits.values().any(|edit| edit["available"] == true),
                "{name}"
            );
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
            if item["textSpansTruncated"] == false {
                for i in 0..len {
                    if spans.iter().any(|span| {
                        span["start"].as_u64().unwrap() <= i && i < span["end"].as_u64().unwrap()
                    }) {
                        continue;
                    }
                    let crossing = spans
                        .iter()
                        .filter_map(|span| span["start"].as_u64())
                        .filter(|&start| start < i)
                        .max()
                        .unwrap_or(i);
                    for start in std::collections::BTreeSet::from([i, crossing]) {
                        let response = exec.call(
                            "text.replace",
                            json!({"target":node_id,"range":{"start":start,"end":i+1},"text":"X"}),
                            Some(0),
                            true,
                        );
                        assert!(
                            !response.ok,
                            "{name}/{node_id}: unadvertised range {start}..{} accepted",
                            i + 1
                        );
                        let diagnostic = &response.diagnostics[0];
                        if diagnostic.code == Code::VerifyFailed {
                            // Discovery advertises the independently verified
                            // subset. CDATA and field markup can be handled by
                            // the edit layer yet deliberately refused by the
                            // independent save gate. Pin its documented
                            // unsupported reason and stage, not any verifier
                            // failure (a mismatch/corruption must fail here).
                            assert_eq!(diagnostic.stage, hae_diag::Stage::Save);
                            assert_eq!(
                                diagnostic.reason.as_deref(),
                                Some("unsupported_verification")
                            );
                            rejected_ranges += 1;
                            verification_refusals += 1;
                            continue;
                        }
                        assert!(
                            matches!(
                                diagnostic.code,
                                Code::RangeCrossesControl
                                    | Code::UnsupportedContentInRange
                                    | Code::Unsupported
                            ),
                            "{name}/{node_id}: {:?}",
                            response.diagnostics
                        );
                        if diagnostic.code == Code::RangeCrossesControl {
                            assert_eq!(
                                diagnostic.detail.as_ref().unwrap()["textSpans"],
                                item["textSpans"],
                                "{name}/{node_id}"
                            );
                        }
                        rejected_ranges += 1;
                    }
                }
            }
            if len == 0 {
                let response = exec.call(
                    "text.replace",
                    json!({"target":node_id,"range":{"start":0,"end":0},"text":"X"}),
                    Some(0),
                    true,
                );
                assert_eq!(
                    response.ok,
                    !spans.is_empty(),
                    "{name}/{node_id}: empty paragraph: {:?}",
                    response.diagnostics
                );
                empty_paragraphs += 1;
            }
            if edits["paragraph.format"]["available"] == true {
                let alignment = exec.call(
                    "paragraph.format",
                    json!({"target":node_id,"alignment":"center"}),
                    Some(0),
                    true,
                );
                if !alignment.ok {
                    let spacing = exec.call(
                        "paragraph.format",
                        json!({"target":node_id,"lineSpacing":{"kind":"percent","value":160}}),
                        Some(0),
                        true,
                    );
                    assert!(spacing.ok, "{name}/{node_id}: advertised paragraph.format unavailable: alignment={:?}, spacing={:?}", alignment.diagnostics, spacing.diagnostics);
                }
                format_dry_runs += 1;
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

        assert!(
            paragraphs > fixture_paragraphs,
            "{name}: no paragraph inspected"
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            original,
            "{name}: source file changed"
        );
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
    assert!(rejected_ranges > 0, "no excluded range was checked");
    assert!(empty_paragraphs > 0, "no empty paragraph was checked");
    assert!(format_dry_runs > 0, "no format dry run was checked");
    eprintln!(
        "PUBLIC_EDITING_PROPERTY files={files} paragraphs={paragraphs} advertised_spans={spans_checked} rejected_ranges={rejected_ranges} verification_refusals={verification_refusals} empty_paragraphs={empty_paragraphs} format_dry_runs={format_dry_runs}"
    );
    let _ = fs::remove_dir_all(&out);
}
