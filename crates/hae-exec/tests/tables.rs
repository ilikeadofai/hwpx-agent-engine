mod common;

use hae_diag::{Code, Limits};
use hae_exec::SessionExecutor;
use hae_model::{Document, Kind};
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

const SOURCE: &[u8] = include_bytes!("../../../tests/fixtures/tables/dimensions.hwpx");
struct Case {
    exec: SessionExecutor,
    root: PathBuf,
    table: String,
    cell: String,
}
impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl Case {
    fn new() -> Self {
        Self::with(SOURCE)
    }
    fn with(source: &[u8]) -> Self {
        let root = common::temp_dir("hae-tables-");
        fs::write(root.join("in.hwpx"), source).unwrap();
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        assert!(
            exec.call(
                "document.open",
                json!({"path":root.join("in.hwpx")}),
                None,
                false
            )
            .ok
        );
        let tables = exec
            .call("element.query", json!({"kind":"table"}), None, false)
            .result
            .unwrap();
        let table = tables["matches"][1]["nodeId"].as_str().unwrap().to_string();
        let cells = exec
            .call(
                "element.query",
                json!({"table":table,"row":0,"col":0}),
                None,
                false,
            )
            .result
            .unwrap();
        let cell = cells["matches"][0]["nodeId"].as_str().unwrap().to_string();
        Self {
            exec,
            root,
            table,
            cell,
        }
    }
    fn params(&self, cmd: &str) -> Value {
        match cmd {
            "table.setColumnWidths" => json!({"target":self.table,"widths":[22000,23000]}),
            "table.setRowHeights" => json!({"target":self.table,"heights":[2800,3000]}),
            "cell.setFormat" => {
                json!({"target":self.cell,"borderFillId":"3","background":"#aabbcc","cellMargin":{"left":200,"top":210}})
            }
            "cell.setSize" => json!({"target":self.cell,"width":23000,"height":2800}),
            _ => unreachable!(),
        }
    }
    fn export(&mut self, name: &str) -> Vec<u8> {
        let path = self.root.join(name);
        let r = self
            .exec
            .call("document.export", json!({"path":path}), None, false);
        assert!(r.ok, "{r:?}");
        fs::read(path).unwrap()
    }
    fn exercise(cmd: &str, mode: &str) {
        let mut s = Self::new();
        let p = s.params(cmd);
        match mode {
            "normal" => {
                let r = s.exec.call(cmd, p, Some(0), false);
                assert!(r.ok, "{r:?}");
                let bytes = s.export("out.hwpx");
                assert_ne!(bytes, SOURCE);
                let d = Document::open(bytes, &Limits::default()).unwrap();
                assert_eq!(d.nodes.iter().filter(|n| n.kind == Kind::Table).count(), 3);
                assert_eq!(d.nodes.iter().filter(|n| n.kind == Kind::Cell).count(), 10);
                let table = d
                    .nodes
                    .iter()
                    .filter(|n| n.kind == Kind::Table)
                    .nth(1)
                    .unwrap();
                let xml = d.doc_of(table);
                let sz = xml
                    .el(table.el)
                    .children
                    .iter()
                    .find(|&&i| xml.el(i).local == "sz")
                    .unwrap();
                match cmd {
                    "table.setColumnWidths" => {
                        assert_eq!(xml.el(*sz).attr_value("width"), Some("45000"))
                    }
                    "table.setRowHeights" => {
                        assert_eq!(xml.el(*sz).attr_value("height"), Some("5800"))
                    }
                    "cell.setSize" => {
                        assert_eq!(xml.el(*sz).attr_value("width"), Some("44000"));
                        assert_eq!(xml.el(*sz).attr_value("height"), Some("5200"));
                    }
                    "cell.setFormat" => assert!(
                        String::from_utf8_lossy(xml.bytes()).contains("borderFillIDRef=\"4\"")
                    ),
                    _ => unreachable!(),
                }
            }
            "reject" => {
                let bad = match cmd {
                    "table.setColumnWidths" => json!({"target":s.table,"widths":[1]}),
                    "table.setRowHeights" => json!({"target":s.table,"height":0}),
                    "cell.setFormat" => json!({"target":s.cell,"borderFillId":"9999"}),
                    "cell.setSize" => json!({"target":s.cell,"width":1}),
                    _ => unreachable!(),
                };
                let r = s.exec.call(cmd, bad, Some(0), false);
                assert!(!r.ok);
                assert_eq!(
                    r.diagnostics[0].code,
                    if cmd == "cell.setFormat" {
                        Code::TargetNotFound
                    } else {
                        Code::InvalidArgument
                    }
                );
                assert_eq!(s.export("out.hwpx"), SOURCE);
            }
            "dry" => {
                let r = s.exec.call(cmd, p, Some(0), true);
                assert!(r.ok, "{r:?}");
                assert_eq!(r.result.unwrap()["afterVersion"], 0);
                assert_eq!(s.export("dry.hwpx"), SOURCE);
                assert!(!s.exec.call("history.undo", json!({}), Some(0), false).ok);
            }
            "undo" => {
                let r = s.exec.call(cmd, p, Some(0), false);
                assert!(r.ok, "{r:?}");
                let edited = s.export("edit.hwpx");
                assert!(s.exec.call("history.undo", json!({}), Some(1), false).ok);
                assert_eq!(s.export("undo.hwpx"), SOURCE);
                assert!(s.exec.call("history.redo", json!({}), Some(2), false).ok);
                assert_eq!(s.export("redo.hwpx"), edited);
            }
            "batch" => {
                let r=s.exec.call("command.batch",json!({"steps":[{"command":cmd,"params":p},{"command":cmd,"params":s.params(cmd)}]}),Some(0),false);
                assert!(r.ok, "{r:?}");
                assert_eq!(r.result.unwrap()["afterVersion"], 1);
                s.export("edit.hwpx");
                assert!(s.exec.call("history.undo", json!({}), Some(1), false).ok);
                assert_eq!(s.export("undo.hwpx"), SOURCE);
            }
            _ => unreachable!(),
        }
    }
}
macro_rules! cases {($($name:ident,$cmd:literal,$mode:literal;)*)=>{$(#[test] fn $name(){Case::exercise($cmd,$mode);})*};}
cases! {
    columns_normal,"table.setColumnWidths","normal"; columns_reject,"table.setColumnWidths","reject"; columns_dry_run,"table.setColumnWidths","dry"; columns_undo_redo_exact,"table.setColumnWidths","undo"; columns_batch,"table.setColumnWidths","batch";
    rows_normal,"table.setRowHeights","normal"; rows_reject,"table.setRowHeights","reject"; rows_dry_run,"table.setRowHeights","dry"; rows_undo_redo_exact,"table.setRowHeights","undo"; rows_batch,"table.setRowHeights","batch";
    format_normal,"cell.setFormat","normal"; format_reject,"cell.setFormat","reject"; format_dry_run,"cell.setFormat","dry"; format_undo_redo_exact,"cell.setFormat","undo"; format_batch,"cell.setFormat","batch";
    size_normal,"cell.setSize","normal"; size_reject,"cell.setSize","reject"; size_dry_run,"cell.setSize","dry"; size_undo_redo_exact,"cell.setSize","undo"; size_batch,"cell.setSize","batch";
}
#[test]
fn structure_changes_are_explicitly_unsupported() {
    let mut s = Case::new();
    // `table.insertRow`/`deleteRow`/`insertColumn`/`deleteColumn` exist since
    // 0.3 (tests/table_structure.rs); only other spellings are refused.
    for cmd in [
        "table.addRow",
        "table.addColumn",
        "table.insertRows",
        "table.deleteRows",
        "table.insertColumns",
        "table.deleteColumns",
    ] {
        let r = s.exec.call(cmd, json!({"target":s.table}), Some(0), false);
        assert!(!r.ok);
        assert_eq!(r.diagnostics[0].code, Code::Unsupported, "{cmd}: {r:?}");
        assert_eq!(
            r.diagnostics[0].reason.as_deref(),
            Some("structure_change_unsupported")
        );
    }
    assert_eq!(s.export("unchanged.hwpx"), SOURCE);
}

#[test]
fn merged_tracks_sum_without_creating_nodes() {
    let mut s = Case::new();
    let q = s
        .exec
        .call("element.query", json!({"kind":"table"}), None, false)
        .result
        .unwrap();
    let merged = q["matches"][0]["nodeId"].clone();
    let vertical = q["matches"][2]["nodeId"].clone();
    let before = s
        .exec
        .call("document.inspect", json!({"limit":1000}), None, false)
        .result
        .unwrap();
    let r = s.exec.call(
        "command.batch",
        json!({"steps":[
            {"command":"table.setColumnWidths","params":{"target":merged,"widths":[19000,24000]}},
            {"command":"table.setRowHeights","params":{"target":vertical,"heights":[2600,2900]}}
        ]}),
        Some(0),
        false,
    );
    assert!(r.ok, "{r:?}");
    let after = s
        .exec
        .call("document.inspect", json!({"limit":1000}), None, false)
        .result
        .unwrap();
    let ids = |v: &Value| {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["nodeId"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&before), ids(&after));
    let out = s.export("merged.hwpx");
    let doc = Document::open(out, &Limits::default()).unwrap();
    let xml = &doc.xml["Contents/section0.xml"];
    assert!(String::from_utf8_lossy(xml.bytes()).contains("width=\"43000\" height=\"2400\""));
    assert!(String::from_utf8_lossy(xml.bytes()).contains("width=\"21000\" height=\"5500\""));
}
#[test]
fn merged_direct_cell_size_rejected_with_reason() {
    let mut s = Case::new();
    let tables = s
        .exec
        .call("element.query", json!({"kind":"table"}), None, false)
        .result
        .unwrap();
    let q = s
        .exec
        .call(
            "element.query",
            json!({"table":tables["matches"][0]["nodeId"],"row":0,"col":0}),
            None,
            false,
        )
        .result
        .unwrap();
    let r = s.exec.call(
        "cell.setSize",
        json!({"target":q["matches"][0]["nodeId"],"width":43000}),
        Some(0),
        false,
    );
    assert!(!r.ok);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("merged_cell_size_unsupported")
    );
    assert_eq!(s.export("no.hwpx"), SOURCE);
}
#[test]
fn backgrounds_reuse_existing_resources_and_none_preserves_borders() {
    let mut s = Case::new();
    for (revision, background, id) in [(0, "#aabbcc", "4"), (1, "none", "3")] {
        let r = s.exec.call(
            "cell.setFormat",
            json!({"target":s.cell,"background":background}),
            Some(revision),
            false,
        );
        assert!(r.ok, "{r:?}");
        let out = s.export(&format!("color-{revision}.hwpx"));
        let archive = hae_zip::Archive::open(out, &Limits::default()).unwrap();
        let source = hae_zip::Archive::open(SOURCE.to_vec(), &Limits::default()).unwrap();
        assert_eq!(
            archive.raw_data("Contents/header.xml"),
            source.raw_data("Contents/header.xml")
        );
        let d = Document::open(
            hae_zip::write(&archive, &hae_zip::keep_all(&archive)).unwrap(),
            &Limits::default(),
        )
        .unwrap();
        let cell = d
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::Cell)
            .nth(3)
            .unwrap();
        assert_eq!(
            d.doc_of(cell).el(cell.el).attr_value("borderFillIDRef"),
            Some(id)
        );
    }
}
#[test]
fn missing_background_resource_is_an_explicit_rejection() {
    let mut s = Case::new();
    let r = s.exec.call(
        "cell.setFormat",
        json!({"target":s.cell,"background":"#123456"}),
        Some(0),
        false,
    );
    assert!(!r.ok);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("background_resource_unavailable")
    );
    assert_eq!(s.export("no.hwpx"), SOURCE);
}
#[test]
fn malformed_dimensions_and_margin_minimum_are_atomic() {
    let mut s = Case::new();
    for (command, p) in [
        (
            "table.setColumnWidths",
            json!({"target":s.table,"width":20000,"widths":[21000,21000]}),
        ),
        (
            "table.setColumnWidths",
            json!({"target":s.table,"widths":[2147483647,2147483647]}),
        ),
        (
            "table.setRowHeights",
            json!({"target":s.table,"heights":[282,2400]}),
        ),
        ("cell.setSize", json!({"target":s.cell})),
        (
            "cell.setFormat",
            json!({"target":s.cell,"cellMargin":{"left":21000}}),
        ),
        (
            "cell.setFormat",
            json!({"target":s.cell,"background":"#oops"}),
        ),
    ] {
        let r = s.exec.call(command, p, Some(0), false);
        assert!(!r.ok, "{command}: {r:?}");
    }
    assert_eq!(s.export("no.hwpx"), SOURCE);
}
#[test]
fn failed_structure_batch_rolls_back_earlier_dimensions() {
    let mut s = Case::new();
    let r = s.exec.call(
        "command.batch",
        json!({"steps":[
            {"command":"table.setColumnWidths","params":s.params("table.setColumnWidths")},
            {"command":"table.insertRows","params":{"target":s.table,"count":1}}
        ]}),
        Some(0),
        false,
    );
    assert!(!r.ok);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("structure_change_unsupported")
    );
    assert_eq!(r.diagnostics[0].detail.as_ref().unwrap()["failedStep"], 1);
    assert_eq!(s.export("no.hwpx"), SOURCE);
}
#[test]
fn table_noop_keeps_history_empty_and_uniform_tracks_work() {
    let mut s = Case::new();
    let r = s.exec.call(
        "table.setColumnWidths",
        json!({"target":s.table,"width":21000}),
        Some(0),
        false,
    );
    assert!(r.ok, "{r:?}");
    assert_eq!(r.result.unwrap()["outcome"], "noop");
    assert!(!s.exec.call("history.undo", json!({}), Some(0), false).ok);
    for (rev, cmd, p) in [
        (
            0,
            "table.setColumnWidths",
            json!({"target":s.table,"width":23000}),
        ),
        (
            1,
            "table.setRowHeights",
            json!({"target":s.table,"height":2800}),
        ),
    ] {
        let r = s.exec.call(cmd, p, Some(rev), false);
        assert!(r.ok, "{r:?}");
    }
    s.export("uniform.hwpx");
}
#[test]
fn untouched_entries_raw_compression_headers_and_preview_survive() {
    let mut s = Case::new();
    let r = s
        .exec
        .call("cell.setSize", s.params("cell.setSize"), Some(0), false);
    assert!(r.ok, "{r:?}");
    let out = s.export("out.hwpx");
    let original = hae_zip::Archive::open(SOURCE.to_vec(), &Limits::default()).unwrap();
    let after = hae_zip::Archive::open(out, &Limits::default()).unwrap();
    for e in original
        .entries()
        .iter()
        .filter(|e| e.name != "Contents/section0.xml")
    {
        assert_eq!(original.raw_data(&e.name), after.raw_data(&e.name));
        assert_eq!(
            original.raw_local_header(&e.name),
            after.raw_local_header(&e.name)
        );
    }
}

const LAYOUT_HEIGHT: &[u8] = include_bytes!("../../../tests/fixtures/tables/layout_height.hwpx");

#[test]
fn native_layout_height_columns_preserve_vertical_bytes_and_undo() {
    let mut s = Case::with(LAYOUT_HEIGHT);
    let r = s.exec.call(
        "table.setColumnWidths",
        s.params("table.setColumnWidths"),
        Some(0),
        false,
    );
    assert!(r.ok, "{r:?}");
    let edited = s.export("columns.hwpx");
    let original = Document::open(LAYOUT_HEIGHT.to_vec(), &Limits::default()).unwrap();
    let output = Document::open(edited, &Limits::default()).unwrap();
    let before = &original.xml["Contents/section0.xml"];
    let after = &output.xml["Contents/section0.xml"];
    // Every size's vertical attribute and all margin/border declarations survive.
    for name in ["sz", "cellSz", "cellMargin", "inMargin", "outMargin"] {
        let attrs = |d: &hae_xml::XmlDoc| {
            d.iter()
                .filter(|(_, e)| e.local == name)
                .map(|(_, e)| {
                    if name == "sz" || name == "cellSz" {
                        e.attr_value("height").unwrap().to_string()
                    } else {
                        String::from_utf8_lossy(d.raw(e.outer())).into_owned()
                    }
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(attrs(before), attrs(after), "{name}");
    }
    assert!(s.exec.call("history.undo", json!({}), Some(1), false).ok);
    assert_eq!(s.export("undo.hwpx"), LAYOUT_HEIGHT);
}

#[test]
fn native_layout_height_rows_and_single_axis_cell_size_undo() {
    for (cmd, args) in [
        ("table.setRowHeights", json!({"heights":[2800,3000]})),
        ("cell.setSize", json!({"width":23000})),
        ("cell.setSize", json!({"height":2800})),
        ("cell.setSize", json!({"width":23000,"height":2800})),
    ] {
        let mut s = Case::with(LAYOUT_HEIGHT);
        let mut p = args;
        p["target"] = json!(if cmd == "cell.setSize" {
            &s.cell
        } else {
            &s.table
        });
        let r = s.exec.call(cmd, p, Some(0), false);
        assert!(r.ok, "{cmd}: {r:?}");
        s.export("edited.hwpx");
        assert!(s.exec.call("history.undo", json!({}), Some(1), false).ok);
        assert_eq!(s.export("undo.hwpx"), LAYOUT_HEIGHT);
    }
}

fn alter_layout_source(name: &str, value: &str) -> Vec<u8> {
    let archive = hae_zip::Archive::open(LAYOUT_HEIGHT.to_vec(), &Limits::default()).unwrap();
    let mut state = hae_package::PackageState::from_archive(&archive);
    let d = hae_xml::XmlDoc::parse(state.get("Contents/section0.xml").unwrap().clone()).unwrap();
    let table = d.iter().filter(|(_, e)| e.local == "tbl").nth(1).unwrap().0;
    let size = d
        .descendants(table)
        .find(|&i| d.el(i).local == name.split('.').next().unwrap())
        .unwrap();
    let attr = d.el(size).attr(name.split('.').nth(1).unwrap()).unwrap();
    let next = d
        .splice(
            vec![(attr.value_span.clone(), value.as_bytes().to_vec())],
            Default::default(),
        )
        .unwrap();
    state.set("Contents/section0.xml", next.bytes().clone());
    hae_zip::write(&archive, &hae_package::zip_plan(&archive, &state).unwrap()).unwrap()
}

#[test]
fn geometry_checks_only_the_requested_axis_but_refuses_its_contradictions() {
    for (attribute, value, accepted, refused) in [
        (
            "cellSz.height",
            "283",
            "table.setColumnWidths",
            "table.setRowHeights",
        ),
        (
            "cellSz.width",
            "21001",
            "table.setRowHeights",
            "table.setColumnWidths",
        ),
        (
            "sz.heightRelTo",
            "PARA",
            "table.setColumnWidths",
            "table.setRowHeights",
        ),
        (
            "sz.widthRelTo",
            "PARA",
            "table.setRowHeights",
            "table.setColumnWidths",
        ),
    ] {
        let source = alter_layout_source(attribute, value);
        let mut s = Case::with(&source);
        if attribute.ends_with("RelTo") {
            let q = s
                .exec
                .call("element.query", json!({"kind":"table"}), None, false)
                .result
                .unwrap();
            assert_eq!(q["matches"][1]["edits"][accepted]["available"], true);
            assert_eq!(q["matches"][1]["edits"][refused]["available"], false);
        }
        let r = s.exec.call(accepted, s.params(accepted), Some(0), false);
        assert!(r.ok, "{accepted} {attribute}: {r:?}");
        assert!(s.exec.call("history.undo", json!({}), Some(1), false).ok);
        assert_eq!(s.export("undo.hwpx"), source);
        let r = s.exec.call(refused, s.params(refused), Some(2), false);
        assert!(!r.ok, "{refused} {attribute}");
        assert_eq!(
            r.diagnostics[0].reason.as_deref(),
            Some("table_geometry_unsupported")
        );
        assert_eq!(s.export("rejected.hwpx"), source);
    }
}

#[test]
fn native_layout_height_structure_commands_preserve_other_axis_and_undo() {
    for (cmd, rows) in [
        ("table.insertRow", true),
        ("table.deleteRow", true),
        ("table.insertColumn", false),
        ("table.deleteColumn", false),
    ] {
        let source = alter_layout_source(
            if rows {
                "sz.widthRelTo"
            } else {
                "sz.heightRelTo"
            },
            "PARA",
        );
        let mut s = Case::with(&source);
        let r = s
            .exec
            .call(cmd, json!({"target":s.table,"index":1}), Some(0), false);
        assert!(r.ok, "{cmd}: {r:?}");
        let edited = s.export("structure.hwpx");
        let d = Document::open(edited, &Limits::default()).unwrap();
        let t = d
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::Table)
            .nth(1)
            .unwrap();
        let xml = d.doc_of(t);
        let size = xml
            .el(t.el)
            .children
            .iter()
            .find(|&&i| xml.el(i).local == "sz")
            .unwrap();
        assert_eq!(
            xml.el(*size)
                .attr_value(if rows { "width" } else { "height" }),
            Some(if rows { "42000" } else { "120164" })
        );
        assert!(s.exec.call("history.undo", json!({}), Some(1), false).ok);
        assert_eq!(s.export("undo.hwpx"), source);
    }
}

/// The explicit local path is passed to the product unchanged (an absolute
/// plain path is required); it is not canonicalized or stripped here.
fn local_table_document() -> PathBuf {
    let path = std::env::var_os("HAE_LOCAL_TABLE_DOCUMENT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            panic!(
                "local table tests are ignored by default; set HAE_LOCAL_TABLE_DOCUMENT \
                 to the local .hwpx and run with --ignored"
            )
        });
    assert!(
        path.is_absolute(),
        "HAE_LOCAL_TABLE_DOCUMENT must be an absolute plain path: {}",
        path.display()
    );
    assert!(
        path.is_file(),
        "HAE_LOCAL_TABLE_DOCUMENT must be an existing file: {}",
        path.display()
    );
    path
}

/// Local-only: never embeds or copies a user's input into the public fixtures.
#[test]
#[ignore = "local table document: set HAE_LOCAL_TABLE_DOCUMENT and run with --ignored"]
fn local_native_document_columns_and_undo_when_present() {
    let path = local_table_document();
    let source = fs::read(path).unwrap();
    let mut s = Case::with(&source);
    let tables = s
        .exec
        .call("element.query", json!({"kind":"table"}), None, false)
        .result
        .unwrap();
    // Both horizontal- and vertical-merged tables in the local complex document.
    for (i, t) in tables["matches"].as_array().unwrap().iter().enumerate() {
        let r = s.exec.call(
            "table.setColumnWidths",
            json!({"target":t["nodeId"],"widths":[15000,26954]}),
            Some(i as u64),
            false,
        );
        assert!(r.ok, "local table {i}: {r:?}");
    }
    let edited = s.export("local-columns.hwpx");
    if let Some(out) = std::env::var_os("HAE_LOCAL_TABLE_OUTPUT_DIR") {
        let out = PathBuf::from(out);
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("04_complex-columns.hwpx"), edited).unwrap();
    }
    let count = tables["matches"].as_array().unwrap().len();
    for i in 0..count {
        assert!(
            s.exec
                .call("history.undo", json!({}), Some((count + i) as u64), false)
                .ok
        );
    }
    assert_eq!(s.export("local-undo.hwpx"), source);
}

#[test]
fn public_native_table_with_placement_height_columns_and_exact_undo() {
    let source = include_bytes!("../../../tests/fixtures/corpus/bodojaryo-reference.hwpx");
    let mut s = Case::with(source);
    let tables = s
        .exec
        .call("element.query", json!({"kind":"table"}), None, false)
        .result
        .unwrap();
    let r = s.exec.call(
        "table.setColumnWidths",
        json!({"target":tables["matches"][0]["nodeId"],"widths":[12000,23000,12697]}),
        Some(0),
        false,
    );
    assert!(r.ok, "{r:?}");
    s.export("public-columns.hwpx");
    assert!(s.exec.call("history.undo", json!({}), Some(1), false).ok);
    assert_eq!(s.export("undo.hwpx"), source);
}

#[test]
fn advertised_table_commands_execute_with_basic_arguments() {
    // Each operation starts from the same source: successful earlier edits must
    // not repair the geometry of the next advertised operation.
    for source in [SOURCE, LAYOUT_HEIGHT] {
        for command in [
            "table.setColumnWidths",
            "table.setRowHeights",
            "table.insertRow",
            "table.deleteRow",
            "table.insertColumn",
            "table.deleteColumn",
            "cell.setSize",
            "cell.setFormat",
            "cell.setText",
        ] {
            let mut s = Case::with(source);
            let target = if command.starts_with("cell.") {
                s.cell.clone()
            } else {
                s.table.clone()
            };
            let outline = s
                .exec
                .call("element.get", json!({"target":target}), None, false)
                .result
                .unwrap();
            assert_eq!(
                outline["outline"]["edits"][command]["available"], true,
                "{command}"
            );
            let args = match command {
                "table.insertRow" | "table.deleteRow" | "table.insertColumn"
                | "table.deleteColumn" => json!({"target":target,"index":1}),
                "cell.setText" => json!({"target":target,"text":"capability"}),
                "cell.setFormat" => json!({"target":target,"borderFillId":"4"}),
                _ => s.params(command),
            };
            let dry = s.exec.call(command, args.clone(), Some(0), true);
            assert!(dry.ok, "{command}: {dry:?}");
            let applied = s.exec.call(command, args, Some(0), false);
            assert!(applied.ok, "{command}: {applied:?}");
        }
    }
}

#[test]
fn review_p1_opposite_axis_and_remaining_source_contradictions() {
    // Exact review repro mutates the first (merged) table's total extent.
    for (old, new, accepted) in [
        (
            "height=\"4800\"",
            "height=\"4801\"",
            "table.setColumnWidths",
        ),
        ("width=\"42000\"", "width=\"42001\"", "table.setRowHeights"),
    ] {
        let a = hae_zip::Archive::open(SOURCE.to_vec(), &Limits::default()).unwrap();
        let mut state = hae_package::PackageState::from_archive(&a);
        let xml = std::str::from_utf8(state.get("Contents/section0.xml").unwrap()).unwrap();
        assert!(xml.contains(old));
        state.set(
            "Contents/section0.xml",
            xml.replacen(old, new, 1).into_bytes().into(),
        );
        let source = hae_zip::write(&a, &hae_package::zip_plan(&a, &state).unwrap()).unwrap();
        let mut s = Case::with(&source);
        let tables = s
            .exec
            .call("element.query", json!({"kind":"table"}), None, false)
            .result
            .unwrap();
        let table = &tables["matches"][0];
        assert_eq!(table["edits"][accepted]["available"], true);
        let args = if accepted == "table.setColumnWidths" {
            json!({"target":table["nodeId"],"widths":[20000,22000]})
        } else {
            json!({"target":table["nodeId"],"heights":[2500,2600]})
        };
        let r = s.exec.call(accepted, args, Some(0), false);
        assert!(r.ok, "{accepted}: {r:?}");
    }
    for (attribute, value, blocked) in [
        ("cellSz.height", "283", "table.setRowHeights"),
        ("cellSz.width", "21001", "table.setColumnWidths"),
        ("sz.width", "42001", "table.setColumnWidths"),
    ] {
        let source = alter_layout_source(attribute, value);
        let mut s = Case::with(&source);
        let tables = s
            .exec
            .call("element.query", json!({"kind":"table"}), None, false)
            .result
            .unwrap();
        assert_eq!(
            tables["matches"][1]["edits"][blocked]["available"], false,
            "{attribute}"
        );
        assert_eq!(
            tables["matches"][1]["edits"][blocked]["reason"],
            "table_geometry_unsupported"
        );
        let r = s.exec.call(blocked, s.params(blocked), Some(0), false);
        assert!(!r.ok);
        assert_eq!(
            r.diagnostics[0].reason.as_deref(),
            Some("table_geometry_unsupported")
        );
    }
}
