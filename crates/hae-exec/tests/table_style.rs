//! End-to-end tests for optional table styling and opt-in header resources.
mod common;

use hae_diag::{Code, Limits};
use hae_edit::{Alignment, CellFormat, EditOp, TableStyle as EditStyle};
use hae_exec::SessionExecutor;
use hae_model::{Document, Kind};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, sync::Arc};

const DIMENSIONS: &[u8] = include_bytes!("../../../tests/fixtures/tables/dimensions.hwpx");

struct Case {
    exec: SessionExecutor,
    root: PathBuf,
    version: u64,
    serial: usize,
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Case {
    fn created() -> Self {
        let root = common::temp_dir("hae-table-style-");
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let source = root.join("source.hwpx");
        let r = exec.call(
            "document.create",
            json!({"path":source,"paragraphs":["anchor","sibling"]}),
            None,
            false,
        );
        assert!(r.ok, "create: {:?}", r.diagnostics);
        let r = exec.call("document.open", json!({"path":source}), None, false);
        assert!(r.ok, "open: {:?}", r.diagnostics);
        Self {
            exec,
            root,
            version: 0,
            serial: 0,
        }
    }

    fn dimensions() -> Self {
        let root = common::temp_dir("hae-table-style-dim-");
        let source = root.join("source.hwpx");
        fs::write(&source, DIMENSIONS).unwrap();
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let r = exec.call("document.open", json!({"path":source}), None, false);
        assert!(r.ok, "open: {:?}", r.diagnostics);
        Self {
            exec,
            root,
            version: 0,
            serial: 0,
        }
    }

    /// Open a rebuilt document from a test-authored header/section mutation.
    fn from_document(doc: Document) -> Self {
        let root = common::temp_dir("hae-table-style-authored-");
        let source = root.join("source.hwpx");
        fs::write(&source, doc.to_hwpx().unwrap()).unwrap();
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let r = exec.call("document.open", json!({"path":source}), None, false);
        assert!(r.ok, "open: {:?}", r.diagnostics);
        Self {
            exec,
            root,
            version: 0,
            serial: 0,
        }
    }

    fn call(&mut self, command: &str, params: Value) -> Value {
        let r = self.exec.call(command, params, None, false);
        assert!(r.ok, "{command}: {:?}", r.diagnostics);
        r.result.unwrap()
    }

    fn edit(&mut self, command: &str, params: Value) -> hae_exec::ResponseEnvelope {
        let r = self.exec.call(command, params, Some(self.version), false);
        if r.ok && r.result.as_ref().is_some_and(|v| v["outcome"] == "applied") {
            self.version += 1;
        }
        r
    }

    fn ok(&mut self, command: &str, params: Value) -> Value {
        let r = self.edit(command, params);
        assert!(r.ok, "{command}: {:?}", r.diagnostics);
        r.result.unwrap()
    }

    fn matches(&mut self, kind: &str) -> Vec<Value> {
        self.call("element.query", json!({"kind":kind}))["matches"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn paragraph(&mut self, text: &str) -> String {
        let hits: Vec<Value> = self
            .matches("paragraph")
            .into_iter()
            // The first paragraph's preview also holds section-control placeholders.
            .filter(|m| {
                m["textPreview"]
                    .as_str()
                    .is_some_and(|p| p.trim_start_matches('\u{fffc}') == text)
            })
            .collect();
        assert_eq!(hits.len(), 1, "paragraph {text:?}: {hits:?}");
        hits[0]["nodeId"].as_str().unwrap().to_string()
    }

    fn export(&mut self) -> Vec<u8> {
        self.serial += 1;
        let path = self.root.join(format!("export-{}.hwpx", self.serial));
        self.call("document.export", json!({"path":path}));
        fs::read(path).unwrap()
    }

    fn doc(&mut self) -> Document {
        Document::open(self.export(), &Limits::default()).unwrap()
    }

    fn header(&mut self) -> String {
        let doc = self.doc();
        let name = doc.info.header.clone().unwrap();
        String::from_utf8(doc.state.get(&name).unwrap().to_vec()).unwrap()
    }

    fn section(&mut self) -> String {
        let doc = self.doc();
        String::from_utf8(doc.state.get(&doc.info.sections[0]).unwrap().to_vec()).unwrap()
    }

    fn insert_anchor(&mut self) -> String {
        self.paragraph("anchor")
    }
}

fn style(header_rows: u32) -> Value {
    json!({
        "headerRows":header_rows,
        "headerBold":true,
        "headerBackground":"#d9d9d9",
        "textHeightHwpunit":1100,
        "columnAlign":["CENTER","LEFT","RIGHT"],
        "createResources":true
    })
}

fn table_params(target: &str) -> Value {
    json!({"target":target,"position":"after","rows":3,"columns":3,
        "width":30000,"rowHeight":2400,
        "cells":[["H1","H2","H3"],["a","b","c"],["d","e","f"]]})
}

fn styled_table(target: &str) -> Value {
    let mut p = table_params(target);
    let style = style(1);
    for (k, v) in style.as_object().unwrap() {
        p[k.as_str()] = v.clone();
    }
    p
}

fn count_occurrences(haystack: &str, needle: &str) -> usize {
    haystack.match_indices(needle).count()
}

fn replace_definition(text: &str, kind: &str, id: &str, replacement: &str) -> String {
    let start_tag = format!("<hh:{kind} id=\"{id}\"");
    let start = text.find(&start_tag).expect("definition start");
    let end_tag = format!("</hh:{kind}>");
    let end = text[start..].find(&end_tag).unwrap() + start + end_tag.len();
    format!("{}{}{}", &text[..start], replacement, &text[end..])
}

fn append_definition(text: &str, container: &str, count: usize, definition: &str) -> String {
    let close = format!("</hh:{container}>");
    let end = text.find(&close).expect("container close");
    let open = format!("<hh:{container} itemCnt=\"");
    let count_at = text.find(&open).expect("container open") + open.len();
    let count_end = count_at + text[count_at..].find('"').unwrap();
    format!(
        "{}{}{}{}{}",
        &text[..count_at],
        count,
        &text[count_end..end],
        definition,
        &text[end..]
    )
}

fn minimal_reuse_header() -> String {
    let doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let entry = doc.info.header.clone().unwrap();
    let mut text = String::from_utf8(doc.state.get(&entry).unwrap().to_vec()).unwrap();
    // The style's base charPr/paraPr become the smallest valid native shapes.
    text = replace_definition(&text, "charPr", "0", "<hh:charPr id=\"0\"/>");
    text = replace_definition(&text, "paraPr", "0", "<hh:paraPr id=\"0\"/>");
    // Existing exact matches: one body charPr, one bold header charPr, one
    // CENTER paraPr. They are reachable without cloning the minimal bases.
    text = append_definition(
        &text,
        "charProperties",
        9,
        "<hh:charPr id=\"7\" height=\"1100\"><hh:bold/></hh:charPr>\
         <hh:charPr id=\"8\" height=\"1100\"/>",
    );
    text = append_definition(
        &text,
        "paraProperties",
        21,
        "<hh:paraPr id=\"20\"><hh:align horizontal=\"CENTER\" vertical=\"BASELINE\"/></hh:paraPr>",
    );
    text
}

fn minimal_expand_header() -> String {
    let doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let entry = doc.info.header.clone().unwrap();
    let mut text = String::from_utf8(doc.state.get(&entry).unwrap().to_vec()).unwrap();
    text = replace_definition(&text, "charPr", "0", "<hh:charPr id=\"0\"/>");
    text = replace_definition(&text, "paraPr", "0", "<hh:paraPr id=\"0\"/>");
    text
}

fn authored_dimensions(header: &str) -> Case {
    let doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let entry = doc.info.header.clone().unwrap();
    let mut state = doc.state.clone();
    state.set(&entry, Arc::from(header.as_bytes().to_vec()));
    let doc = doc.rebuild(state, Vec::new()).unwrap();
    Case::from_document(doc)
}

/// Edit the sealed dimensions header with a raw-text mutation, rebuild the
/// package and re-open it through the session. Used only for malformed-header
/// and forged-donor negatives; the sealed fixture itself is never changed.
fn mutated_dimensions(mutate: impl FnOnce(&str) -> String) -> Case {
    let doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let entry = doc.info.header.clone().unwrap();
    let text = String::from_utf8(doc.state.get(&entry).unwrap().to_vec()).unwrap();
    let text = mutate(&text);
    assert_ne!(
        text,
        String::from_utf8(doc.state.get(&entry).unwrap().to_vec()).unwrap(),
        "forged header mutation must change bytes"
    );
    authored_dimensions(&text)
}

#[test]
fn three_by_three_header_bold_shade_common_font_and_column_align() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let before = c.header();
    let r = c.ok("table.insert", styled_table(&anchor));
    assert_eq!(r["outcome"], "applied");
    let resources = r["resourceChanges"].as_array().unwrap();
    assert!(resources
        .iter()
        .any(|v| v["kind"] == "borderFill" && v["action"] == "added"));
    assert!(resources
        .iter()
        .any(|v| v["kind"] == "charPr" && v["action"] == "added"));
    assert!(resources
        .iter()
        .any(|v| v["kind"] == "paraPr" && v["action"] == "added"));

    let doc = c.doc();
    let _table = doc.nodes.iter().find(|n| n.kind == Kind::Table).unwrap();

    let cells: Vec<_> = doc.nodes.iter().filter(|n| n.kind == Kind::Cell).collect();
    assert_eq!(cells.len(), 9);
    let header_cell = cells
        .iter()
        .find(|n| doc.cell_addr(n).is_some_and(|a| a.row == 0))
        .unwrap();
    let body_cell = cells
        .iter()
        .find(|n| doc.cell_addr(n).is_some_and(|a| a.row == 1))
        .unwrap();
    let hx = doc.doc_of(header_cell);
    let bx = doc.doc_of(body_cell);
    let htc = hx.el(header_cell.el);
    let btc = bx.el(body_cell.el);
    assert_ne!(
        htc.attr_value("borderFillIDRef"),
        btc.attr_value("borderFillIDRef"),
        "header shading must use a different borderFill"
    );
    // `charPrIDRef` belongs to `hp:run`, not `hp:p`; the run-level comparison
    // below is the only meaningful one (the paragraph owns paraPrIDRef).
    let hr = hx
        .descendants(header_cell.el)
        .find(|&i| hx.el(i).local == "run")
        .unwrap();
    let br = bx
        .descendants(body_cell.el)
        .find(|&i| bx.el(i).local == "run")
        .unwrap();
    let header_cp = hx.el(hr).attr_value("charPrIDRef").unwrap();
    let body_cp = bx.el(br).attr_value("charPrIDRef").unwrap();
    assert_ne!(
        header_cp, body_cp,
        "header bold must use a different run charPr than the body"
    );
    let header = c.header();
    assert!(
        header.contains(&format!("<hh:charPr id=\"{header_cp}\"")),
        "{header}"
    );
    assert!(
        header.contains(&format!("<hh:charPr id=\"{body_cp}\"")),
        "{header}"
    );
    assert!(header.contains("height=\"1100\""), "{header}");
    assert!(header.contains("<hh:bold/>"), "{header}");
    assert!(header.contains("faceColor=\"#D9D9D9\""), "{header}");
    assert_ne!(before, header);

    // One paraPr per distinct alignment, not one per cell.
    let para_refs: std::collections::BTreeSet<_> = cells
        .iter()
        .filter(|n| doc.cell_addr(n).is_some_and(|a| a.row == 0))
        .map(|n| {
            let cx = doc.doc_of(n);
            let p = cx
                .descendants(n.el)
                .find(|&i| cx.el(i).local == "p")
                .unwrap();
            cx.el(p).attr_value("paraPrIDRef").unwrap()
        })
        .collect();
    assert_eq!(para_refs.len(), 3);
}

#[test]
fn omitted_style_keeps_legacy_bytes_and_header() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let before = c.header();
    c.ok("table.insert", table_params(&anchor));
    let after = c.header();
    assert_eq!(
        before, after,
        "legacy table.insert must not change header bytes"
    );
    let section = c.section();
    assert!(section.contains("repeatHeader=\"0\""), "{section}");
    assert!(section.contains("header=\"0\""), "{section}");
    assert!(!section.contains("faceColor="), "{section}");
}

#[test]
fn reuse_vs_create_flag_is_explicit() {
    // dimensions has borderFill 3 (solid borders, no fill) and 4 (same borders,
    // #AABBCC fill). Reuse must pick 4 and leave the header unchanged.
    let mut c = Case::dimensions();
    let cell = c.matches("cell")[0]["nodeId"].as_str().unwrap().to_string();
    let before = c.header();
    let r = c.ok(
        "cell.setFormat",
        json!({"target":cell,"borderFillId":"3","background":"#aabbcc"}),
    );
    assert_eq!(r["outcome"], "applied");
    assert_eq!(before, c.header());

    // No existing #DDDDDD resource: default must refuse and change nothing.
    let original = c.export();
    let err = c
        .edit(
            "cell.setFormat",
            json!({"target":cell,"borderFillId":"3","background":"#dddddd"}),
        )
        .clone();
    assert!(!err.ok);
    assert_eq!(err.diagnostics[0].code, Code::Unsupported);
    assert_eq!(
        err.diagnostics[0].reason.as_deref(),
        Some("background_resource_unavailable")
    );
    assert_eq!(original, c.export());

    // Explicit opt-in creates exactly one matching resource.
    let r = c.ok(
        "cell.setFormat",
        json!({"target":cell,"borderFillId":"3","background":"#dddddd","createResources":true}),
    );
    assert_eq!(r["outcome"], "applied");
    assert!(r["resourceChanges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["kind"] == "borderFill" && v["action"] == "added"));
    let header = c.header();
    assert!(header.contains("faceColor=\"#DDDDDD\""), "{header}");
}

#[test]
fn resource_reference_validation_and_wrong_shape() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let original = c.export();
    for (params, code) in [
        (
            json!({"target":anchor,"position":"after","rows":1,"columns":1,
                   "width":3000,"rowHeight":900,"borderFillId":"9999"}),
            Code::TargetNotFound,
        ),
        (
            json!({"target":anchor,"position":"after","rows":1,"columns":1,
                   "width":3000,"rowHeight":900,"borderFillId":"not-a-number"}),
            Code::InvalidArgument,
        ),
        (
            // A numeric id must still resolve in the borderFill kind.
            json!({"target":anchor,"position":"after","rows":1,"columns":1,
                   "width":3000,"rowHeight":900,"borderFillId":"5"}),
            Code::TargetNotFound,
        ),
    ] {
        let r = c.edit("table.insert", params);
        assert!(!r.ok);
        assert_eq!(r.diagnostics[0].code, code);
    }
    assert_eq!(original, c.export());
}

#[test]
fn body_and_header_styles_differ_per_cell() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let mut params = styled_table(&anchor);
    params["headerRows"] = json!(2);
    params["headerBackground"] = json!("#b7d7f0");
    c.ok("table.insert", params);
    let doc = c.doc();
    let cells: Vec<_> = doc.nodes.iter().filter(|n| n.kind == Kind::Cell).collect();
    let (h0, h1, b2) = (
        cells
            .iter()
            .find(|n| doc.cell_addr(n).is_some_and(|a| a.row == 0))
            .unwrap(),
        cells
            .iter()
            .find(|n| doc.cell_addr(n).is_some_and(|a| a.row == 1))
            .unwrap(),
        cells
            .iter()
            .find(|n| doc.cell_addr(n).is_some_and(|a| a.row == 2))
            .unwrap(),
    );
    let x = doc.doc_of(h0);
    let y = doc.doc_of(b2);
    assert_eq!(
        x.el(h0.el).attr_value("borderFillIDRef"),
        x.el(h1.el).attr_value("borderFillIDRef")
    );
    assert_ne!(
        x.el(h0.el).attr_value("borderFillIDRef"),
        y.el(b2.el).attr_value("borderFillIDRef")
    );
    let section = c.section();
    assert!(section.contains("repeatHeader=\"0\""), "{section}");
    assert!(section.contains("header=\"0\""), "{section}");
}

#[test]
fn legacy_cell_format_intent_omits_false_create_resources() {
    let mut c = Case::dimensions();
    let cell = c.matches("cell")[0]["nodeId"].as_str().unwrap().to_string();
    let r = c.ok(
        "cell.setFormat",
        json!({"target":cell,"borderFillId":"3","background":"#aabbcc"}),
    );
    let serialized = r.to_string();
    assert!(
        !serialized.contains("createResources"),
        "legacy response must not gain createResources:false: {serialized}"
    );
}

#[test]
fn all_donor_borders_and_diagonal_survive_the_clone() {
    let mut c = Case::dimensions();
    let cell = c.matches("cell")[0]["nodeId"].as_str().unwrap().to_string();
    let before = c.header();
    c.ok(
        "cell.setFormat",
        json!({"target":cell,"borderFillId":"3","background":"#DFEAF5","createResources":true}),
    );
    let after = c.header();
    let new_id = after
        .split("<hh:borderFill id=\"")
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .map(str::to_string)
        .find(|id| !before.contains(&format!("<hh:borderFill id=\"{id}\"")))
        .expect("new borderFill id");
    let start = after
        .find(&format!("<hh:borderFill id=\"{new_id}\""))
        .unwrap();
    let end = after[start..].find("</hh:borderFill>").unwrap() + start;
    let clone = &after[start..end];
    for edge in [
        "leftBorder",
        "rightBorder",
        "topBorder",
        "bottomBorder",
        "diagonal",
    ] {
        assert!(
            clone.contains(&format!("hh:{edge}")),
            "missing {edge}: {clone}"
        );
        assert!(
            clone.contains("type=\"SOLID\""),
            "donor border type lost: {clone}"
        );
    }
    assert!(clone.contains("threeD=\"0\""), "{clone}");
    assert!(clone.contains("shadow=\"0\""), "{clone}");
    assert!(clone.contains("centerLine=\"NONE\""), "{clone}");
    assert!(clone.contains("breakCellSeparateLine=\"0\""), "{clone}");
    assert!(clone.contains("faceColor=\"#DFEAF5\""), "{clone}");
}

#[test]
fn shared_resources_and_existing_users_are_not_modified() {
    let mut c = Case::dimensions();
    let cells = c.matches("cell");
    let target = cells[0]["nodeId"].as_str().unwrap().to_string();
    let doc = c.doc();
    let xml = &doc.xml[&doc.info.sections[0]];
    let other_ref = doc
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Cell)
        .nth(1)
        .map(|n| {
            xml.el(n.el)
                .attr_value("borderFillIDRef")
                .unwrap()
                .to_string()
        })
        .unwrap();
    let before = c.header();
    c.ok(
        "cell.setFormat",
        json!({"target":target,"borderFillId":"3","background":"#F2E2C4","createResources":true}),
    );
    let after = c.header();
    // Existing definitions are byte-identical; only one appended definition
    // and the itemCnt differ.
    for old in before
        .split("<hh:borderFill ")
        .skip(1)
        .filter_map(|s| s.split("</hh:borderFill>").next())
    {
        assert!(after.contains(old), "donor/other definition changed: {old}");
    }
    let doc2 = c.doc();
    let xml2 = &doc2.xml[&doc2.info.sections[0]];
    let other2 = doc2
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Cell)
        .nth(1)
        .unwrap();
    assert_eq!(
        xml2.el(other2.el).attr_value("borderFillIDRef"),
        Some(other_ref.as_str())
    );
}

#[test]
fn repeated_same_background_deduplicates_to_one_resource() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let mut p = table_params(&anchor);
    p["cells"] = json!([["a", "b", "c"], ["d", "e", "f"], ["g", "h", "i"]]);
    c.ok("table.insert", p);
    let cells = c.matches("cell");
    assert_eq!(cells.len(), 9);
    let before = c.header();
    let steps: Vec<Value> = cells
        .iter()
        .map(|m| {
            json!({"command":"cell.setFormat","params":{
                "target":m["nodeId"],
                "background":"#E8E8E8",
                "createResources":true
            }})
        })
        .collect();
    let r = c.ok("command.batch", json!({"steps":steps}));
    assert_eq!(r["outcome"], "applied");
    let after = c.header();
    assert_eq!(
        count_occurrences(&after, "faceColor=\"#E8E8E8\"")
            - count_occurrences(&before, "faceColor=\"#E8E8E8\""),
        1,
        "9 cell steps must add exactly one borderFill"
    );
}

#[test]
fn complex_fill_is_refused_not_flattened() {
    let root = common::temp_dir("hae-table-style-complex-");
    let mut doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let mut state = doc.state.clone();
    let name = "Contents/header.xml";
    let text = String::from_utf8(state.get(name).unwrap().to_vec()).unwrap();
    let text = text.replace(
        "<hc:winBrush faceColor=\"#AABBCC\" hatchColor=\"#999999\" alpha=\"0\"/>",
        "<hc:winBrush faceColor=\"#AABBCC\" hatchColor=\"#999999\" alpha=\"0\" hatchStyle=\"CROSS\"/>",
    );
    assert!(text.contains("hatchStyle=\"CROSS\""));
    state.set(name, Arc::from(text.into_bytes()));
    doc = doc.rebuild(state, Vec::new()).unwrap();
    fs::write(root.join("complex.hwpx"), doc.to_hwpx().unwrap()).unwrap();
    let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
    assert!(
        exec.call(
            "document.open",
            json!({"path":root.join("complex.hwpx")}),
            None,
            false
        )
        .ok
    );
    let cell = exec
        .call("element.query", json!({"kind":"cell"}), None, false)
        .result
        .unwrap()["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_string();
    let r = exec.call(
        "cell.setFormat",
        json!({"target":cell,"borderFillId":"4","background":"#EEEEEE","createResources":true}),
        Some(0),
        false,
    );
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::Unsupported);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("complex_fill_unsafe")
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn id_overflow_limits_dryrun_undo_redo_and_batch_rollback() {
    // ID overflow: set the maximum borderFill id to u32::MAX.
    let root = common::temp_dir("hae-table-style-overflow-");
    let mut doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let mut state = doc.state.clone();
    let name = "Contents/header.xml";
    let text = String::from_utf8(state.get(name).unwrap().to_vec()).unwrap();
    let text = text.replace(
        "<hh:borderFill id=\"4\"",
        "<hh:borderFill id=\"4294967295\"",
    );
    state.set(name, Arc::from(text.into_bytes()));
    doc = doc.rebuild(state, Vec::new()).unwrap();
    fs::write(root.join("overflow.hwpx"), doc.to_hwpx().unwrap()).unwrap();
    let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
    assert!(
        exec.call(
            "document.open",
            json!({"path":root.join("overflow.hwpx")}),
            None,
            false
        )
        .ok
    );
    let cell = exec
        .call("element.query", json!({"kind":"cell"}), None, false)
        .result
        .unwrap()["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_string();
    let r = exec.call(
        "cell.setFormat",
        json!({"target":cell,"borderFillId":"3","background":"#123456","createResources":true}),
        Some(0),
        false,
    );
    assert!(!r.ok);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("style_resource_id_exhausted")
    );
    let _ = fs::remove_dir_all(root);

    // Bounds and dryRun on a clean document.
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let original = c.export();
    for params in [
        json!({"target":anchor,"position":"after","rows":3,"columns":3,
               "width":3000,"rowHeight":900,"headerRows":4}),
        json!({"target":anchor,"position":"after","rows":3,"columns":3,
               "width":3000,"rowHeight":900,"headerRows":1,"headerBold":false,
               "columnAlign":["LEFT","LEFT"]}),
        json!({"target":anchor,"position":"after","rows":3,"columns":3,
               "width":3000,"rowHeight":900,"headerRows":1,"textHeightHwpunit":99}),
    ] {
        let r = c.edit("table.insert", params);
        assert!(!r.ok);
        assert_eq!(r.diagnostics[0].code, Code::InvalidArgument);
    }
    assert_eq!(original, c.export());

    let r = c
        .exec
        .call("table.insert", styled_table(&anchor), Some(c.version), true);
    assert!(r.ok, "{:?}", r.diagnostics);
    assert_eq!(r.result.unwrap()["afterVersion"], c.version);
    assert_eq!(original, c.export());
    assert!(
        !c.exec
            .call("history.undo", json!({}), Some(c.version), false)
            .ok
    );

    // Undo/redo exact bytes, including the appended resources.
    let r = c.ok("table.insert", styled_table(&anchor));
    assert_eq!(r["outcome"], "applied");
    let edited = c.export();
    c.ok("history.undo", json!({}));
    assert_eq!(original, c.export());
    c.ok("history.redo", json!({}));
    assert_eq!(edited, c.export());

    // Late batch failure restores everything.
    let after_redo = c.export();
    let r = c.edit(
        "command.batch",
        json!({"steps":[
            {"command":"table.insert","params":styled_table(&anchor)},
            {"command":"cell.setFormat","params":{"target":"missing","background":"#111111","createResources":true}}
        ]}),
    );
    assert!(!r.ok);
    assert_eq!(after_redo, c.export());
}

#[test]
fn colors_are_normalized_and_native_units_are_not_converted() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let mut params = styled_table(&anchor);
    params["headerBackground"] = json!("#a1b2c3");
    params["textHeightHwpunit"] = json!(1250);
    c.ok("table.insert", params);
    let header = c.header();
    assert!(header.contains("faceColor=\"#A1B2C3\""), "{header}");
    assert!(!header.contains("faceColor=\"#a1b2c3\""), "{header}");
    assert!(header.contains("height=\"1250\""), "{header}");
    assert!(!header.contains("height=\"12.5\""), "{header}");
}

#[test]
fn zero_or_overlong_header_rows_and_wrong_column_array_are_refused() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let original = c.export();
    for style in [
        json!({"headerRows":0,"headerBold":true}),
        json!({"headerRows":4}),
        json!({"headerRows":1,"columnAlign":["LEFT"]}),
        json!({"headerBold":true}),
        json!({"headerBackground":"#12345"}),
        json!({"headerRows":1,"textHeightHwpunit":100001}),
    ] {
        let mut p = table_params(&anchor);
        for (k, v) in style.as_object().unwrap() {
            p[k.as_str()] = v.clone();
        }
        let r = c.edit("table.insert", p);
        assert!(!r.ok, "style {style} should be refused");
        assert_eq!(r.diagnostics[0].code, Code::InvalidArgument, "{style}");
    }
    assert_eq!(original, c.export());
}

#[test]
fn old_cell_background_refusal_vs_optin_new_resource() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    c.ok("table.insert", table_params(&anchor));
    let cell = c.matches("cell")[0]["nodeId"].as_str().unwrap().to_string();
    let before = c.header();
    let err = c.edit(
        "cell.setFormat",
        json!({"target":cell,"background":"#C0FFEE"}),
    );
    assert!(!err.ok);
    assert_eq!(
        err.diagnostics[0].reason.as_deref(),
        Some("background_resource_unavailable")
    );
    assert_eq!(before, c.header());

    let r = c.ok(
        "cell.setFormat",
        json!({"target":cell,"background":"#C0FFEE","createResources":true}),
    );
    assert_eq!(r["outcome"], "applied");
    let after = c.header();
    assert!(after.contains("faceColor=\"#C0FFEE\""), "{after}");
    assert_eq!(
        count_occurrences(&after, "<hh:borderFill "),
        count_occurrences(&before, "<hh:borderFill ") + 1
    );
}

#[test]
fn batch_of_three_styled_tables_reuses_one_shared_style_set() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let before = c.header();
    let steps: Vec<Value> = (0..3)
        .map(|_| json!({"command":"table.insert","params":styled_table(&anchor)}))
        .collect();
    let r = c.ok("command.batch", json!({"steps":steps}));
    assert_eq!(r["outcome"], "applied");
    let after = c.header();
    // One borderFill, one body charPr and one header charPr, and at most one
    // paraPr per distinct alignment are enough for all three tables.
    assert_eq!(
        count_occurrences(&after, "faceColor=\"#D9D9D9\""),
        count_occurrences(&before, "faceColor=\"#D9D9D9\"") + 1
    );
    assert!(count_occurrences(&after, "<hh:bold/>") >= 1);
}

#[test]
fn minimal_bases_reuse_exact_existing_definitions_before_any_clone() {
    let mut c = authored_dimensions(&minimal_reuse_header());
    let anchor = c.paragraph("평가 문단 하나");
    let before = c.header();
    let r = c.ok(
        "table.insert",
        json!({
            "target":anchor,"position":"after","rows":2,"columns":2,
            "width":6000,"rowHeight":1000,
            "cells":[["H1","H2"],["B1","B2"]],
            "headerRows":1,"headerBold":true,"textHeightHwpunit":1100,
            "columnAlign":["CENTER","CENTER"],
            "createResources":false
        }),
    );
    assert_eq!(r["outcome"], "applied");
    assert_eq!(
        before,
        c.header(),
        "createResources=false must reuse the existing 7/8/20 definitions"
    );
    assert!(r["resourceChanges"].as_array().unwrap().is_empty());
    let section = c.section();
    // headers/rows: row 0 uses the reused bold charPr 7, row 1 uses the reused
    // body charPr 8. The fixture is 2x2, so each ref appears twice and both
    // resources are genuinely referenced instead of merely allocated.
    assert_eq!(
        count_occurrences(&section, "charPrIDRef=\"7\""),
        2,
        "{section}"
    );
    assert_eq!(
        count_occurrences(&section, "charPrIDRef=\"8\""),
        2,
        "{section}"
    );
    assert_eq!(
        count_occurrences(&section, "paraPrIDRef=\"20\""),
        4,
        "{section}"
    );
    assert!(section.contains("rowCnt=\"2\""), "{section}");
    assert!(section.contains("colCnt=\"2\""), "{section}");
}

#[test]
fn minimal_bases_create_wellformed_children_only_when_opted_in() {
    let mut c = authored_dimensions(&minimal_expand_header());
    let anchor = c.paragraph("평가 문단 하나");
    let r = c.ok(
        "table.insert",
        json!({
            "target":anchor,"position":"after","rows":2,"columns":1,
            "width":3000,"rowHeight":900,
            "cells":[["H"],["B"]],
            "headerRows":1,"headerBold":true,"textHeightHwpunit":1100,
            "columnAlign":["CENTER"],
            "createResources":true
        }),
    );
    assert_eq!(r["outcome"], "applied");
    assert!(r["resourceChanges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["kind"] == "charPr"));
    assert!(r["resourceChanges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["kind"] == "paraPr"));
    let header = c.header();
    assert!(
        header.contains("<hh:charPr id=\"7\" height=\"1100\"/>"),
        "{header}"
    );
    assert!(
        header.contains("<hh:charPr id=\"8\" height=\"1100\"><hh:bold/></hh:charPr>"),
        "{header}"
    );
    assert!(
        header.contains(
            "<hh:paraPr id=\"20\"><hh:align horizontal=\"CENTER\" vertical=\"BASELINE\"/></hh:paraPr>"
        ),
        "{header}"
    );
    let section = c.section();
    // 2 rows x 1 column: row 0 (header) references the bold clone 8 and row 1
    // (body) references the body clone 7, so neither created definition is an
    // unused resource.
    assert_eq!(
        count_occurrences(&section, "charPrIDRef=\"8\""),
        1,
        "{section}"
    );
    assert_eq!(
        count_occurrences(&section, "charPrIDRef=\"7\""),
        1,
        "{section}"
    );
    assert_eq!(
        count_occurrences(&section, "paraPrIDRef=\"20\""),
        2,
        "{section}"
    );
}

#[test]
fn table_insert_creation_truth_table_false_match_false_missing_true_dedup() {
    let mut c = Case::dimensions();
    let anchor = c.paragraph("평가 문단 하나");
    let before = c.header();
    // false + an existing exact match (#AABBCC on the donor's borders) reuses.
    let mut reuse = table_params(&anchor);
    reuse["headerRows"] = json!(1);
    reuse["headerBackground"] = json!("#aabbcc");
    reuse["borderFillId"] = json!("3");
    reuse["createResources"] = json!(false);
    let r = c.ok("table.insert", reuse);
    assert_eq!(before, c.header());
    assert!(r["resourceChanges"].as_array().unwrap().is_empty());

    // false + a missing exact resource refuses without mutation.
    let original = c.export();
    let mut missing = table_params(&anchor);
    missing["headerRows"] = json!(1);
    missing["headerBackground"] = json!("#123456");
    missing["borderFillId"] = json!("3");
    missing["createResources"] = json!(false);
    let r = c.edit("table.insert", missing.clone());
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::Unsupported);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("table_style_resource_unavailable")
    );
    assert_eq!(original, c.export());

    // true + missing creates one resource.
    missing["createResources"] = json!(true);
    let r = c.ok("table.insert", missing.clone());
    assert!(r["resourceChanges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["kind"] == "borderFill" && v["action"] == "added"));
    let after_first = c.header();
    assert_eq!(
        count_occurrences(&after_first, "faceColor=\"#123456\""),
        count_occurrences(&before, "faceColor=\"#123456\"") + 1
    );

    // A second identical table reuses the first created resource.
    let r = c.ok("table.insert", missing);
    assert!(r["resourceChanges"].as_array().unwrap().is_empty());
    assert_eq!(after_first, c.header());

    // Legacy default never touches the header.
    let legacy_before = c.header();
    c.ok("table.insert", table_params(&anchor));
    assert_eq!(legacy_before, c.header());
}

#[test]
fn header_background_none_reuses_the_no_fill_donor_or_clears_the_clone() {
    let mut c = Case::dimensions();
    let anchor = c.paragraph("평가 문단 하나");
    let before = c.header();
    let r = c.ok(
        "table.insert",
        json!({
            "target":anchor,"position":"after","rows":1,"columns":1,
            "width":3000,"rowHeight":900,"headerRows":1,
            "headerBackground":"none","borderFillId":"4","createResources":true
        }),
    );
    assert_eq!(r["outcome"], "applied");
    // dimensions already has borderFill 3: same borders as donor 4 but no fill.
    assert_eq!(before, c.header());
    let section = c.section();
    assert!(section.contains("borderFillIDRef=\"3\""), "{section}");
    assert!(!section.contains("faceColor=\"#AABBCC\""), "{section}");
}

#[test]
fn header_bold_false_clears_an_existing_bold_child_on_the_clone() {
    let doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let entry = doc.info.header.clone().unwrap();
    let mut text = String::from_utf8(doc.state.get(&entry).unwrap().to_vec()).unwrap();
    let start = text.find("<hh:charPr id=\"0\"").unwrap();
    let end = text[start..].find("</hh:charPr>").unwrap() + start;
    text.insert_str(end, "<hh:bold/>");
    let mut c = authored_dimensions(&text);
    let anchor = c.paragraph("평가 문단 하나");
    let r = c.ok(
        "table.insert",
        json!({
            "target":anchor,"position":"after","rows":1,"columns":1,
            "width":3000,"rowHeight":900,"headerRows":1,
            "headerBold":false,"createResources":true
        }),
    );
    assert_eq!(r["outcome"], "applied");
    let header = c.header();
    let new_id = r["resourceChanges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["kind"] == "charPr")
        .and_then(|v| v["resourceId"].as_str())
        .expect("new header charPr");
    let start = header.find(&format!("<hh:charPr id=\"{new_id}\"")).unwrap();
    let end = header[start..].find("</hh:charPr>").unwrap() + start;
    assert!(
        !header[start..end].contains("<hh:bold/>"),
        "headerBold=false must clear the bold child: {}",
        &header[start..end]
    );
}

#[test]
fn preflight_budget_rejects_optin_creation_before_apply_and_ignores_legacy() {
    let doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let para = doc
        .nodes
        .iter()
        .find(|n| n.kind == Kind::Paragraph)
        .unwrap();
    let style = EditStyle {
        vertical_align: None,
        header_rows: Some(1),
        header_bold: Some(true),
        header_background: Some("#D9D9D9".into()),
        text_height_hwpunit: Some(1100),
        column_align: Some(vec![Alignment::Center, Alignment::Left]),
        border_fill_id: Some("3".into()),
        create_resources: true,
    };
    let op = EditOp::TableInsert {
        target: para.id.clone(),
        position: "after".into(),
        rows: 1,
        columns: 2,
        width: 6000,
        row_height: 1000,
        cells: vec![vec!["a".into(), "b".into()]],
        style,
    };
    let err = hae_edit::preflight_edit_budget(&doc, std::slice::from_ref(&op), 1).unwrap_err();
    assert_eq!(err.code(), Code::ResourceLimit);
    assert_eq!(err.reason(), Some("table_style_resource_limit"));
    // A huge remaining budget accepts the same plan.
    hae_edit::preflight_edit_budget(&doc, &[op], u64::MAX).unwrap();

    let legacy = EditOp::TableInsert {
        target: para.id.clone(),
        position: "after".into(),
        rows: 1,
        columns: 2,
        width: 6000,
        row_height: 1000,
        cells: vec![vec!["a".into(), "b".into()]],
        style: EditStyle::default(),
    };
    hae_edit::preflight_edit_budget(&doc, &[legacy], 1).unwrap();
}

#[test]
fn header_rows_zero_or_missing_with_header_style_is_rejected_not_ignored() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let original = c.export();
    for style in [
        json!({"headerRows":0,"headerBackground":"none"}),
        json!({"headerRows":0,"headerBold":false}),
        json!({"headerBackground":"none"}),
        json!({"headerBold":false}),
    ] {
        let mut p = table_params(&anchor);
        for (k, v) in style.as_object().unwrap() {
            p[k.as_str()] = v.clone();
        }
        let r = c.edit("table.insert", p);
        assert!(!r.ok, "style {style} must not be silently ignored");
        assert_eq!(r.diagnostics[0].code, Code::InvalidArgument, "{style}");
    }
    assert_eq!(original, c.export());
}

#[test]
fn null_optional_fields_are_omitted_but_create_resources_stays_a_strict_bool() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let before = c.header();
    let mut omitted = table_params(&anchor);
    for key in [
        "headerRows",
        "headerBold",
        "headerBackground",
        "textHeightHwpunit",
        "columnAlign",
        "borderFillId",
    ] {
        omitted[key] = Value::Null;
    }
    c.ok("table.insert", omitted);
    assert_eq!(before, c.header());

    let mut strict = table_params(&anchor);
    strict["createResources"] = Value::Null;
    let r = c.edit("table.insert", strict);
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::InvalidRequest);

    // Explicit "none" and false are meaningful values when headerRows > 0.
    let mut none = table_params(&anchor);
    none["headerRows"] = json!(1);
    none["headerBackground"] = json!("NONE");
    none["headerBold"] = json!(false);
    none["createResources"] = json!(false);
    c.ok("table.insert", none);
    assert_eq!(before, c.header());
}

#[test]
fn unknown_win_brush_attributes_and_children_fail_closed() {
    for injected in [
        "<hc:winBrush faceColor=\"#AABBCC\" hatchColor=\"#999999\" alpha=\"0\" unknown=\"x\"/>",
        "<hc:winBrush faceColor=\"#AABBCC\" hatchColor=\"#999999\" alpha=\"0\"><hc:unknown/></hc:winBrush>",
    ] {
        let doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
        let entry = doc.info.header.clone().unwrap();
        let mut text = String::from_utf8(doc.state.get(&entry).unwrap().to_vec()).unwrap();
        let old = "<hc:winBrush faceColor=\"#AABBCC\" hatchColor=\"#999999\" alpha=\"0\"/>";
        assert!(text.contains(old));
        text = text.replacen(old, injected, 1);
        let mut state = doc.state.clone();
        state.set(&entry, Arc::from(text.into_bytes()));
        let doc = doc.rebuild(state, Vec::new()).unwrap();
        let mut c = Case::from_document(doc);
        let cell = c.matches("cell")[0]["nodeId"].as_str().unwrap().to_string();
        let before = c.export();
        let r = c.edit(
            "cell.setFormat",
            json!({"target":cell,"borderFillId":"4","background":"#EEEEEE","createResources":true}),
        );
        assert!(!r.ok, "{injected}");
        assert_eq!(r.diagnostics[0].code, Code::Unsupported);
        assert_eq!(
            r.diagnostics[0].reason.as_deref(),
            Some("complex_fill_unsafe")
        );
        assert_eq!(before, c.export(), "no mutation on a refused fill");
    }
}

#[test]
fn preflight_charges_styled_noncreating_and_style_only_paths() {
    let doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let para = doc
        .nodes
        .iter()
        .find(|n| n.kind == Kind::Paragraph)
        .unwrap();
    let cell = doc.nodes.iter().find(|n| n.kind == Kind::Cell).unwrap();

    // createResources=false still enters build_styled and clones/parses the
    // header; it must be charged and refused before allocation.
    let style = EditStyle {
        vertical_align: None,
        header_rows: Some(1),
        header_background: Some("#D9D9D9".into()),
        create_resources: false,
        ..EditStyle::default()
    };
    let op = EditOp::TableInsert {
        target: para.id.clone(),
        position: "after".into(),
        rows: 3,
        columns: 3,
        width: 30000,
        row_height: 2400,
        cells: vec![
            vec!["H1".into(), "H2".into(), "H3".into()],
            vec!["a".into(), "b".into(), "c".into()],
            vec!["d".into(), "e".into(), "f".into()],
        ],
        style,
    };
    let plan = hae_edit::preflight_edit_budget_plan(&doc, std::slice::from_ref(&op)).unwrap();
    assert_eq!(plan.charged_operations, 1);
    assert_eq!(
        plan.resources, 0,
        "createResources=false cannot add a resource"
    );
    assert!(plan.working_bytes > 0);
    let err = hae_edit::preflight_edit_budget(&doc, std::slice::from_ref(&op), 1).unwrap_err();
    assert_eq!(err.code(), Code::ResourceLimit);
    assert_eq!(err.reason(), Some("table_style_resource_limit"));

    // A style-only request (headerRows) also clones/parses the header even
    // though it requests no definition at all.
    let style_only = EditOp::TableInsert {
        target: para.id.clone(),
        position: "after".into(),
        rows: 1,
        columns: 1,
        width: 3000,
        row_height: 900,
        cells: vec![vec!["x".into()]],
        style: EditStyle {
            vertical_align: None,
            header_rows: Some(1),
            create_resources: false,
            ..EditStyle::default()
        },
    };
    let plan =
        hae_edit::preflight_edit_budget_plan(&doc, std::slice::from_ref(&style_only)).unwrap();
    assert_eq!(plan.resources, 0);
    assert_eq!(
        hae_edit::preflight_edit_budget(&doc, std::slice::from_ref(&style_only), 1)
            .unwrap_err()
            .reason(),
        Some("table_style_resource_limit")
    );

    // The non-creating cell path scans and serializes every borderFill even
    // though it can never create one.
    let format = CellFormat {
        vertical_align: None,
        border_fill_id: Some("3".into()),
        background: Some("#AABBCC".into()),
        cell_margin: None,
        create_resources: false,
    };
    let cell_op = EditOp::CellSetFormat {
        target: cell.id.clone(),
        format,
    };
    let plan = hae_edit::preflight_edit_budget_plan(&doc, std::slice::from_ref(&cell_op)).unwrap();
    assert_eq!(plan.resources, 0);
    assert!(plan.scanned_definitions >= 1);
    assert!(plan.working_bytes > 0);
    let err = hae_edit::preflight_edit_budget(&doc, &[cell_op], 1).unwrap_err();
    assert_eq!(err.code(), Code::ResourceLimit);

    // A huge remaining budget accepts the styled plans.
    hae_edit::preflight_edit_budget(&doc, &[op, style_only], u64::MAX).unwrap();
}

#[test]
fn preflight_deduplicates_identical_batch_shapes_by_canonical_input() {
    let doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let para = doc
        .nodes
        .iter()
        .find(|n| n.kind == Kind::Paragraph)
        .unwrap();
    let cell = doc.nodes.iter().find(|n| n.kind == Kind::Cell).unwrap();

    // Six identical styled tables request six shapes each (36 requests) but
    // only six planned unique definitions: body char, header char, header
    // border and three distinct alignments.
    let table = EditOp::TableInsert {
        target: para.id.clone(),
        position: "after".into(),
        rows: 2,
        columns: 3,
        width: 30000,
        row_height: 2400,
        cells: vec![
            vec!["H1".into(), "H2".into(), "H3".into()],
            vec!["a".into(), "b".into(), "c".into()],
        ],
        style: EditStyle {
            vertical_align: None,
            header_rows: Some(1),
            header_bold: Some(true),
            header_background: Some("#D9D9D9".into()),
            text_height_hwpunit: Some(1100),
            column_align: Some(vec![Alignment::Center, Alignment::Left, Alignment::Right]),
            border_fill_id: Some("3".into()),
            create_resources: true,
        },
    };
    let tables = vec![table; 6];
    let plan = hae_edit::preflight_edit_budget_plan(&doc, &tables).unwrap();
    assert_eq!(plan.charged_operations, 6);
    assert_eq!(plan.resources, 6, "six distinct shapes, not 36 requests");
    assert_eq!(plan.reused_definitions, 30, "five repeats x six shapes");
    assert!(plan.resources < 36);
    // The request-count cap would have rejected 36; the unique cap accepts 6.
    hae_edit::preflight_edit_budget(&doc, &tables, u64::MAX).unwrap();

    // 33 identical cell.setFormat steps with an explicit donor and the same
    // background are one planned definition.
    let same = EditOp::CellSetFormat {
        target: cell.id.clone(),
        format: CellFormat {
            vertical_align: None,
            border_fill_id: Some("3".into()),
            background: Some("#AABBCC".into()),
            cell_margin: None,
            create_resources: true,
        },
    };
    let identical = vec![same; 33];
    let plan = hae_edit::preflight_edit_budget_plan(&doc, &identical).unwrap();
    assert_eq!(plan.charged_operations, 33);
    assert_eq!(plan.resources, 1);
    assert_eq!(plan.reused_definitions, 32);
    hae_edit::preflight_edit_budget(&doc, &identical, u64::MAX).unwrap();

    // 33 distinct backgrounds are 33 distinct planned definitions and must be
    // rejected by the unique-resource cap even though each request is small.
    let distinct: Vec<_> = (0..33)
        .map(|i| EditOp::CellSetFormat {
            target: cell.id.clone(),
            format: CellFormat {
                vertical_align: None,
                border_fill_id: Some("3".into()),
                background: Some(format!("#{:06X}", i)),
                cell_margin: None,
                create_resources: true,
            },
        })
        .collect();
    let plan = hae_edit::preflight_edit_budget_plan(&doc, &distinct).unwrap();
    assert_eq!(plan.resources, 33);
    let err = hae_edit::preflight_edit_budget(&doc, &distinct, u64::MAX).unwrap_err();
    assert_eq!(err.code(), Code::ResourceLimit);
}

#[test]
fn preflight_keeps_invalid_argument_precedence_over_resource_limit() {
    let doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let para = doc
        .nodes
        .iter()
        .find(|n| n.kind == Kind::Paragraph)
        .unwrap();
    let cell = doc.nodes.iter().find(|n| n.kind == Kind::Cell).unwrap();
    let base = EditStyle {
        vertical_align: None,
        header_rows: Some(1),
        header_background: Some("#D9D9D9".into()),
        create_resources: true,
        ..EditStyle::default()
    };
    // 40 x 40 = 1600 cells: the shape error must win even when remaining=1.
    let too_many_cells = EditOp::TableInsert {
        target: para.id.clone(),
        position: "after".into(),
        rows: 40,
        columns: 40,
        width: 30000,
        row_height: 900,
        cells: Vec::new(),
        style: base,
    };
    let err = hae_edit::preflight_edit_budget(&doc, &[too_many_cells], 1).unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);

    // headerRows > rows is also InvalidArgument, not RESOURCE_LIMIT.
    let bad_header_rows = EditOp::TableInsert {
        target: para.id.clone(),
        position: "after".into(),
        rows: 1,
        columns: 1,
        width: 3000,
        row_height: 900,
        cells: vec![vec!["x".into()]],
        style: EditStyle {
            vertical_align: None,
            header_rows: Some(2),
            create_resources: true,
            ..EditStyle::default()
        },
    };
    let err = hae_edit::preflight_edit_budget(&doc, &[bad_header_rows], 1).unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);

    // An invalid color is InvalidArgument too.
    let bad_color = EditOp::TableInsert {
        target: para.id.clone(),
        position: "after".into(),
        rows: 1,
        columns: 1,
        width: 3000,
        row_height: 900,
        cells: vec![vec!["x".into()]],
        style: EditStyle {
            vertical_align: None,
            header_rows: Some(1),
            header_background: Some("#XYZ".into()),
            create_resources: true,
            ..EditStyle::default()
        },
    };
    let err = hae_edit::preflight_edit_budget(&doc, &[bad_color], 1).unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);

    let bad_cell_color = EditOp::CellSetFormat {
        target: cell.id.clone(),
        format: CellFormat {
            vertical_align: None,
            border_fill_id: Some("3".into()),
            background: Some("not-a-color".into()),
            cell_margin: None,
            create_resources: true,
        },
    };
    let err = hae_edit::preflight_edit_budget(&doc, &[bad_cell_color], 1).unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
}

#[test]
fn preflight_peak_reserves_the_candidate_export_and_verifier_phases() {
    let doc = Document::open(DIMENSIONS.to_vec(), &Limits::default()).unwrap();
    let para = doc
        .nodes
        .iter()
        .find(|n| n.kind == Kind::Paragraph)
        .unwrap();
    let op = EditOp::TableInsert {
        target: para.id.clone(),
        position: "after".into(),
        rows: 2,
        columns: 2,
        width: 6000,
        row_height: 1000,
        cells: vec![vec!["a".into(), "b".into()], vec!["c".into(), "d".into()]],
        style: EditStyle {
            vertical_align: None,
            header_rows: Some(1),
            header_bold: Some(true),
            header_background: Some("#D9D9D9".into()),
            text_height_hwpunit: Some(1100),
            column_align: Some(vec![Alignment::Center, Alignment::Left]),
            border_fill_id: Some("3".into()),
            create_resources: true,
        },
    };
    let plan = hae_edit::preflight_edit_budget_plan(&doc, std::slice::from_ref(&op)).unwrap();
    // The reservation is at least several times the package payload: it
    // includes export, candidate archive, payload reparses and the expected
    // package. This is a bounded estimate, not a measured peak.
    assert!(
        plan.working_bytes > doc.state.total_bytes().saturating_mul(3),
        "working={} payload={}",
        plan.working_bytes,
        doc.state.total_bytes()
    );
    // The exact boundary is enforced: working-1 is refused, working accepted.
    hae_edit::preflight_edit_budget(&doc, std::slice::from_ref(&op), plan.working_bytes).unwrap();
    let err = hae_edit::preflight_edit_budget(&doc, &[op], plan.working_bytes - 1).unwrap_err();
    assert_eq!(err.code(), Code::ResourceLimit);
}

#[test]
fn cell_setformat_none_is_normalized_identically_for_both_create_flags() {
    let mut c = Case::dimensions();
    let cell = c.matches("cell")[0]["nodeId"].as_str().unwrap().to_string();
    let before = c.header();
    for color in ["none", "NONE", "None"] {
        let r = c.ok(
            "cell.setFormat",
            json!({"target":cell,"borderFillId":"3","background":color}),
        );
        // The cell already uses fill-less border 3, so nothing changes.
        assert_eq!(r["outcome"], "noop");
        let r = c.ok(
            "cell.setFormat",
            json!({"target":cell,"borderFillId":"3","background":color,"createResources":true}),
        );
        // The cell already uses fill-less border 3, so nothing changes.
        assert_eq!(r["outcome"], "noop");
    }
    assert_eq!(
        before,
        c.header(),
        "NONE must reuse the existing no-fill donor"
    );
    let section = c.section();
    assert!(section.contains("borderFillIDRef=\"3\""), "{section}");
}

#[test]
fn noncreating_cell_fill_rejects_opaque_win_and_fill_brush_content() {
    for (label, injected) in [
        (
            "unknown winBrush attribute",
            "<hc:winBrush faceColor=\"#AABBCC\" hatchColor=\"#999999\" alpha=\"0\" unknown=\"x\"/>",
        ),
        (
            "foreign namespace winBrush attribute",
            "<hc:winBrush faceColor=\"#AABBCC\" hatchColor=\"#999999\" alpha=\"0\" x:alpha=\"0\"/>",
        ),
    ] {
        let mut c = mutated_dimensions(|text| {
            let text = text.replacen("<hh:head ", "<hh:head xmlns:x=\"urn:hae:test\" ", 1);
            let old = "<hc:winBrush faceColor=\"#AABBCC\" hatchColor=\"#999999\" alpha=\"0\"/>";
            assert!(text.contains(old), "{label}: donor fill missing");
            text.replacen(old, injected, 1)
        });
        let cell = c.matches("cell")[0]["nodeId"].as_str().unwrap().to_string();
        let before = c.export();
        let r = c.edit(
            "cell.setFormat",
            json!({"target":cell,"borderFillId":"4","background":"#AABBCC"}),
        );
        assert!(!r.ok, "{label}: opaque fill must not be reused");
        assert_eq!(r.diagnostics[0].code, Code::Unsupported);
        assert_eq!(
            r.diagnostics[0].reason.as_deref(),
            Some("background_resource_unavailable")
        );
        assert_eq!(before, c.export(), "{label}: refusal must not mutate");
        // No failed edit advanced the revision.
        let ok = c.ok(
            "cell.setFormat",
            json!({"target":cell,"borderFillId":"3","background":"none"}),
        );
        assert_eq!(ok["outcome"], "noop");
    }
}

#[test]
fn malformed_itemcnt_fails_before_allocation_without_mutation() {
    let mut c = mutated_dimensions(|text| {
        let needle = "<hh:borderFills itemCnt=\"";
        let at = text.find(needle).expect("borderFills container") + needle.len();
        let end = at + text[at..].find('"').expect("itemCnt close");
        format!("{}999{}", &text[..at], &text[end..])
    });
    let cell = c.matches("cell")[0]["nodeId"].as_str().unwrap().to_string();
    let anchor = c.paragraph("평가 문단 하나");
    let before = c.export();
    let before_header = c.header();

    let r = c.edit(
        "cell.setFormat",
        json!({"target":cell,"borderFillId":"3","background":"#EEEEEE","createResources":true}),
    );
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::Unsupported);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("background_resource_unavailable")
    );
    assert_eq!(before, c.export());
    assert_eq!(before_header, c.header());

    let r = c.edit(
        "table.insert",
        json!({
            "target":anchor,"position":"after","rows":1,"columns":1,
            "width":3000,"rowHeight":900,"cells":[["x"]],
            "headerRows":1,"headerBackground":"#EEEEEE","createResources":true
        }),
    );
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::Unsupported);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("table_style_resource_unavailable")
    );
    assert_eq!(before, c.export());
    assert_eq!(before_header, c.header());

    // Revision/rollback control: no failed edit advanced the revision, so a
    // normal edit with the same expectedVersion is still accepted.
    let r = c.ok("table.insert", table_params(&anchor));
    assert_eq!(r["outcome"], "applied");
}

#[test]
fn three_tables_of_160_existing_cell_steps_reuse_one_resource() {
    let mut c = Case::dimensions();
    let anchor = c.paragraph("평가 문단 하나");
    // The dimensions fixture already contains 10 cells; only the 480 cells of
    // the three new 10x16 tables are targets.
    let existing: std::collections::BTreeSet<String> = c
        .matches("cell")
        .into_iter()
        .map(|m| m["nodeId"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(existing.len(), 10);
    for _ in 0..3 {
        c.ok(
            "table.insert",
            json!({
                "target":anchor,"position":"after","rows":10,"columns":16,
                "width":30000,"rowHeight":900
            }),
        );
    }
    let cells: Vec<String> = c
        .matches("cell")
        .into_iter()
        .map(|m| m["nodeId"].as_str().unwrap().to_string())
        .filter(|id| !existing.contains(id))
        .collect();
    assert_eq!(cells.len(), 480);
    let before = c.header();
    let steps: Vec<Value> = cells
        .iter()
        .map(|cell| {
            json!({"command":"cell.setFormat","params":{
                "target":cell,"borderFillId":"3","background":"#AABBCC"
            }})
        })
        .collect();
    let r = c.ok("command.batch", json!({"steps":steps}));
    // 480 requests, zero new definitions: the cap counts unique new shapes.
    assert_eq!(r["outcome"], "applied");
    assert_eq!(
        before,
        c.header(),
        "all 480 steps reuse existing borderFill 4"
    );
    // Only the new cells move to 4; the 10 pre-existing cells stay on 3.
    let section = c.section();
    assert_eq!(count_occurrences(&section, "borderFillIDRef=\"4\""), 480);
}

#[test]
fn six_identical_styled_tables_create_one_minimal_resource_set() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let before = c.header();
    let steps: Vec<Value> = (0..6)
        .map(|_| json!({"command":"table.insert","params":styled_table(&anchor)}))
        .collect();
    let r = c.ok("command.batch", json!({"steps":steps}));
    assert_eq!(r["outcome"], "applied");
    let after = c.header();
    assert_eq!(
        count_occurrences(&after, "<hh:borderFill "),
        count_occurrences(&before, "<hh:borderFill ") + 1
    );
    assert_eq!(
        count_occurrences(&after, "<hh:charPr "),
        count_occurrences(&before, "<hh:charPr ") + 2
    );
    assert_eq!(
        count_occurrences(&after, "<hh:paraPr "),
        count_occurrences(&before, "<hh:paraPr ") + 3
    );
    assert_eq!(
        count_occurrences(&after, "faceColor=\"#D9D9D9\""),
        count_occurrences(&before, "faceColor=\"#D9D9D9\"") + 1,
        "one header fill for all six tables"
    );
}

#[test]
fn thousand_column_table_serializes_each_alignment_donor_once() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let aligns: Vec<Value> = (0..1024).map(|_| Value::String("CENTER".into())).collect();
    let before = c.header();
    let r = c.ok(
        "table.insert",
        json!({
            "target":anchor,"position":"after","rows":1,"columns":1024,
            "width":30000,"rowHeight":900,"columnAlign":aligns,
            "createResources":true
        }),
    );
    assert_eq!(r["outcome"], "applied");
    let para_created: Vec<_> = r["resourceChanges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"] == "paraPr")
        .collect();
    assert_eq!(
        para_created.len(),
        1,
        "one canonical donor for 1024 columns"
    );
    let after = c.header();
    assert_eq!(
        count_occurrences(&after, "<hh:paraPr "),
        count_occurrences(&before, "<hh:paraPr ") + 1
    );
    let section = c.section();
    assert_eq!(count_occurrences(&section, "rowCnt=\"1\""), 1);
    assert_eq!(count_occurrences(&section, "colCnt=\"1024\""), 1);
    let doc = c.doc();
    let para_refs: std::collections::BTreeSet<_> = doc
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Cell)
        .map(|n| {
            let xml = doc.doc_of(n);
            xml.descendants(n.el)
                .find(|&i| xml.el(i).local == "p")
                .and_then(|i| xml.el(i).attr_value("paraPrIDRef"))
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(para_refs.len(), 1, "all 1024 columns share one paraPr");
}

#[test]
fn header_rows_zero_still_styles_every_body_row() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let before = c.header();
    let r = c.ok(
        "table.insert",
        json!({
            "target":anchor,"position":"after","rows":2,"columns":2,
            "width":6000,"rowHeight":1000,
            "cells":[["a","b"],["c","d"]],
            "headerRows":0,"textHeightHwpunit":1100,
            "columnAlign":["CENTER","LEFT"],
            "createResources":true
        }),
    );
    assert_eq!(r["outcome"], "applied");
    // One body charPr and two alignment paraPrs; no header border/char.
    let kinds: Vec<_> = r["resourceChanges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.iter().filter(|k| **k == "charPr").count(), 1);
    assert_eq!(kinds.iter().filter(|k| **k == "paraPr").count(), 2);
    assert_eq!(kinds.iter().filter(|k| **k == "borderFill").count(), 0);
    let after = c.header();
    assert!(!after.contains("faceColor=\"#D9D9D9\""));
    let section = c.section();
    assert!(section.contains("rowCnt=\"2\""));
    // Every row is a body row: one shared body charPr, two per-column paraPrs.
    let body_char = r["resourceChanges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["kind"] == "charPr")
        .and_then(|v| v["resourceId"].as_str())
        .expect("body char");
    assert_eq!(
        count_occurrences(&section, &format!("charPrIDRef=\"{body_char}\"")),
        4,
        "{section}"
    );
    assert!(before != after);
}

#[test]
fn vertical_align_is_written_only_when_asked_for() {
    let mut c = Case::created();
    let anchor = c.insert_anchor();
    let mut params = json!({"target":anchor,"position":"after","rows":2,"columns":2,
        "width":20000,"rowHeight":2000});
    c.ok("table.insert", params.clone());
    // The table's own hp:pos keeps its vertAlign="TOP".
    let tops = |s: &str| count_occurrences(s, "lineWrap=\"BREAK\" vertAlign=\"TOP\"");
    let centers = |s: &str| count_occurrences(s, "lineWrap=\"BREAK\" vertAlign=\"CENTER\"");
    let before = c.section();
    assert_eq!(centers(&before), 0);
    params["verticalAlign"] = json!("center");
    let r = c.ok("table.insert", params.clone());
    assert_eq!(r["resourceChanges"], json!([]));
    let section = c.section();
    assert_eq!((tops(&section), centers(&section)), (tops(&before), 4));

    let cell = c.matches("cell")[0]["nodeId"].clone();
    c.ok(
        "cell.setFormat",
        json!({"target":cell,"verticalAlign":"BOTTOM"}),
    );
    assert_eq!(centers(&c.section()), 3);
    assert_eq!(
        count_occurrences(&c.section(), "lineWrap=\"BREAK\" vertAlign=\"BOTTOM\""),
        1
    );
    let r = c.edit(
        "cell.setFormat",
        json!({"target":cell,"verticalAlign":"MIDDLE"}),
    );
    assert!(!r.ok);
    let r = c.edit("cell.setFormat", json!({"target":cell}));
    assert_eq!(r.diagnostics[0].code, Code::InvalidArgument);
}

#[test]
fn column_align_accepts_the_names_paragraph_format_uses() {
    let table = |names: Value| {
        let mut c = Case::created();
        let anchor = c.insert_anchor();
        c.ok(
            "table.insert",
            json!({"target":anchor,"position":"after","rows":1,"columns":3,"width":21000,
                "rowHeight":2000,"columnAlign":names,"createResources":true}),
        );
        (c.section(), c.header())
    };
    assert_eq!(
        table(json!(["center", "right", "distributeSpace"])),
        table(json!(["CENTER", "RIGHT", "DISTRIBUTE_SPACE"]))
    );
}
