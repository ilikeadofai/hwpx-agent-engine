//! `cell.merge` and `cell.split` through the executor: content rules, node ids,
//! Undo/Redo, dryRun, batches with step references, refusals, forged
//! candidates and real forms.
mod common;

use hae_diag::{Code, Limits};
use hae_exec::{ResponseEnvelope, SessionExecutor};
use hae_model::{Document, Kind};
use hae_verify::{verify_archive, VerifyOperation};
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs, path::PathBuf, sync::Arc};

const SECTION: &str = "Contents/section0.xml";
const STRUCTURE: &[u8] = include_bytes!("../../../tests/fixtures/tables/structure.hwpx");
const OBJECT: &[u8] = include_bytes!("../../../tests/fixtures/tables/structure_object.hwpx");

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
fn step(command: &str, params: Value) -> Value {
    json!({"command":command,"params":params})
}
fn reason(r: &ResponseEnvelope) -> Option<&str> {
    r.diagnostics[0].reason.as_deref()
}
fn strings(v: &Value) -> Vec<String> {
    let all = v.as_array().unwrap().iter();
    all.map(|s| s.as_str().unwrap().to_string()).collect()
}

#[derive(Debug, Clone, PartialEq)]
struct Cell {
    id: String,
    row: usize,
    col: usize,
    rows: usize,
    cols: usize,
    split: Value,
}

impl Case {
    fn open(bytes: &[u8]) -> Self {
        let root = common::temp_dir("hae-cell-span-");
        fs::write(root.join("in.hwpx"), bytes).unwrap();
        let exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let mut c = Self {
            exec,
            root,
            version: 0,
            serial: 0,
        };
        let path = c.root.join("in.hwpx");
        c.read("document.open", json!({"path":path}));
        c
    }
    fn read(&mut self, command: &str, params: Value) -> Value {
        let r = self.exec.call(command, params, None, false);
        assert!(r.ok, "{command}: {:?}", r.diagnostics);
        r.result.unwrap()
    }
    fn send(&mut self, command: &str, params: Value, dry: bool) -> ResponseEnvelope {
        let r = self.exec.call(command, params, Some(self.version), dry);
        self.version = self.exec.current_revision().unwrap();
        r
    }
    fn ok(&mut self, command: &str, params: Value) -> Value {
        let r = self.send(command, params, false);
        assert!(r.ok, "{command}: {:?}", r.diagnostics);
        r.result.unwrap()
    }
    /// Refused both ways with `why`, and not one byte changed.
    fn refuses(&mut self, command: &str, params: Value, why: &str) -> ResponseEnvelope {
        let before = self.export();
        let version = self.version;
        let dry = self.send(command, params.clone(), true);
        assert!(!dry.ok, "dryRun accepted {command} {params}");
        assert_eq!(reason(&dry), Some(why), "{:?}", dry.diagnostics);
        let r = self.send(command, params, false);
        assert!(!r.ok);
        assert_eq!(reason(&r), Some(why));
        assert_eq!(self.version, version);
        assert_eq!(self.export(), before);
        r
    }
    fn export(&mut self) -> Vec<u8> {
        self.serial += 1;
        let path = self.root.join(format!("export-{}.hwpx", self.serial));
        self.read("document.export", json!({"path":path}));
        fs::read(path).unwrap()
    }
    fn doc(&mut self) -> Document {
        Document::open(self.export(), &Limits::default()).unwrap()
    }
    fn section(&mut self) -> String {
        String::from_utf8(self.doc().state.get(SECTION).unwrap().to_vec()).unwrap()
    }
    fn tables(&mut self) -> Vec<Value> {
        let q = self.read("element.query", json!({"kind":"table"}));
        q["matches"].as_array().unwrap().clone()
    }
    fn table(&mut self, i: usize) -> String {
        self.tables()[i]["nodeId"].as_str().unwrap().into()
    }
    fn cells(&mut self, table: &str) -> Vec<Cell> {
        let q = self.read("element.query", json!({"kind":"cell","ancestor":table}));
        let n = |v: &Value| v.as_u64().unwrap() as usize;
        let all = q["matches"].as_array().unwrap().iter();
        all.filter(|m| m["parent"] == table)
            .map(|m| Cell {
                id: m["nodeId"].as_str().unwrap().into(),
                row: n(&m["cell"]["row"]),
                col: n(&m["cell"]["col"]),
                rows: n(&m["cell"]["rowSpan"]),
                cols: n(&m["cell"]["colSpan"]),
                split: m["edits"]["cell.split"].clone(),
            })
            .collect()
    }
    fn at(&mut self, table: &str, row: usize, col: usize) -> String {
        let cells = self.cells(table);
        let c = cells.iter().find(|c| (c.row, c.col) == (row, col));
        c.unwrap_or_else(|| panic!("no cell {row},{col}: {cells:?}"))
            .id
            .clone()
    }
    fn paragraphs(&mut self, cell: &str) -> Vec<(String, String)> {
        let q = self.read(
            "element.query",
            json!({"kind":"paragraph","ancestor":cell,"includeText":true}),
        );
        let all = q["matches"].as_array().unwrap().iter();
        all.map(|m| {
            (
                m["nodeId"].as_str().unwrap().into(),
                m["text"].as_str().unwrap().into(),
            )
        })
        .collect()
    }
    fn undo_all(&mut self, times: usize, source: &[u8]) {
        for _ in 0..times {
            self.ok("history.undo", json!({}));
        }
        assert_eq!(self.export(), source, "Undo is byte-exact");
    }
}

/// A new document with one `rows` x `cols` table; `cells` row-major or empty.
fn made(rows: usize, cols: usize, cells: &[&str]) -> (Case, String) {
    let root = common::temp_dir("hae-cell-span-make-");
    let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
    let path = root.join("new.hwpx");
    let r = exec.call(
        "document.create",
        json!({"path":path,"paragraphs":["first","last"]}),
        None,
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let mut c = Case::open(&fs::read(&path).unwrap());
    fs::remove_dir_all(root).unwrap();
    let q = c.read(
        "element.query",
        json!({"kind":"paragraph","textContains":"first"}),
    );
    let mut texts = cells.to_vec();
    texts.resize(if cells.is_empty() { 0 } else { rows * cols }, "");
    let rows_of: Vec<&[&str]> = texts.chunks(cols).collect();
    c.ok(
        "table.insert",
        json!({"target":q["matches"][0]["nodeId"],"position":"after","rows":rows,
            "columns":cols,"width":cols*8000,"rowHeight":2000,"cells":rows_of}),
    );
    // Start from the exported file, so Undo has a byte-exact source to reach.
    let bytes = c.export();
    let mut c = Case::open(&bytes);
    let t = c.table(0);
    (c, t)
}
fn area(table: &str, a: [usize; 4]) -> Value {
    json!({"target":table,"row":a[0],"col":a[1],"rowSpan":a[2],"colSpan":a[3]})
}
fn area_with(table: &str, a: [usize; 4], content: &str) -> Value {
    let mut p = area(table, a);
    p["content"] = json!(content);
    p
}

#[derive(Debug, Clone, PartialEq)]
struct Tc {
    at: [usize; 4],
    size: (u32, u32),
    attrs: Vec<(String, String)>,
    text: Vec<String>,
}
/// The `index`-th table, after checking what every table must satisfy: `tr`
/// count, no empty `tr`, addresses in order, full cover, widths on one grid.
fn grid(doc: &Document, index: usize) -> Vec<Tc> {
    let t = doc
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Table)
        .nth(index)
        .unwrap();
    let x = doc.doc_of(t);
    let kids = |i: usize, name: &str| -> Vec<usize> {
        let all = x.el(i).children.iter().copied();
        all.filter(|&c| x.el(c).local == name).collect()
    };
    let num = |i: usize, part: &str, name: &str| -> u32 {
        let e = kids(i, part)[0];
        x.el(e).attr_value(name).unwrap().parse().unwrap()
    };
    let count = |name: &str| -> usize { x.el(t.el).attr_value(name).unwrap().parse().unwrap() };
    let (rows, cols) = (count("rowCnt"), count("colCnt"));
    let trs = kids(t.el, "tr");
    assert_eq!(trs.len(), rows);
    let mut cover = vec![0; rows * cols];
    let mut out = Vec::new();
    for (r, &tr) in trs.iter().enumerate() {
        let tcs = kids(tr, "tc");
        assert!(!tcs.is_empty(), "row {r} has no cell");
        let mut last = None;
        for tc in tcs {
            let at = [
                num(tc, "cellAddr", "rowAddr") as usize,
                num(tc, "cellAddr", "colAddr") as usize,
                num(tc, "cellSpan", "rowSpan") as usize,
                num(tc, "cellSpan", "colSpan") as usize,
            ];
            assert_eq!(at[0], r);
            assert!(last < Some(at[1]), "cells out of order");
            last = Some(at[1]);
            for y in at[0]..at[0] + at[2] {
                for c in at[1]..at[1] + at[3] {
                    cover[y * cols + c] += 1;
                }
            }
            let text = kids(kids(tc, "subList")[0], "p").into_iter().map(|p| {
                let ts = x.descendants(p).filter(|&i| x.el(i).local == "t");
                ts.map(|i| x.direct_text(i)).collect::<String>()
            });
            out.push(Tc {
                at,
                size: (num(tc, "cellSz", "width"), num(tc, "cellSz", "height")),
                attrs: (x.el(tc).attrs.iter())
                    .map(|a| (a.local.clone(), a.value.clone()))
                    .collect(),
                text: text.collect(),
            });
        }
    }
    assert!(cover.iter().all(|&n| n == 1), "cover {cover:?}");
    let table_width = num(t.el, "sz", "width");
    let mut edges = vec![None; cols + 1];
    edges[0] = Some(0);
    edges[cols] = Some(table_width);
    for _ in 0..=cols {
        for c in &out {
            if let Some(x) = edges[c.at[1]] {
                let end = &mut edges[c.at[1] + c.at[3]];
                assert_eq!(*end.get_or_insert(x + c.size.0), x + c.size.0);
            }
        }
    }
    assert!(edges.iter().all(Option::is_some), "lost column: {edges:?}");
    out
}
fn tc(cells: &[Tc], row: usize, col: usize) -> &Tc {
    let mut all = cells.iter();
    all.find(|c| (c.at[0], c.at[1]) == (row, col)).unwrap()
}

#[test]
fn merging_empty_cells_keeps_the_first_and_splitting_brings_the_grid_back() {
    let (mut c, t) = made(3, 4, &[]);
    let source = c.export();
    let before = grid(&c.doc(), 0);
    let ids = c.cells(&t);
    let keep = c.at(&t, 0, 1);

    let dry = c.send("cell.merge", area(&t, [0, 1, 2, 2]), true);
    assert!(dry.ok, "{:?}", dry.diagnostics);
    assert_eq!(c.export(), source);

    let r = c.ok("cell.merge", area(&t, [0, 1, 2, 2]));
    let report = &r["cellSpans"][0];
    assert_eq!(report["command"], "cell.merge");
    assert_eq!(
        (&report["cell"], &report["table"]),
        (&json!(keep), &json!(t))
    );
    assert_eq!(report["created"], json!([]));
    assert_eq!(report["moved"], json!([]));
    // Three cells and their paragraphs are gone.
    assert_eq!(report["removed"].as_array().unwrap().len(), 6);
    assert_eq!(dry.result.unwrap()["cellSpans"], r["cellSpans"]);
    assert_eq!(r["stale"]["prvText"], false);
    let merged = grid(&c.doc(), 0);
    let m = tc(&merged, 0, 1);
    assert_eq!((m.at, m.size), ([0, 1, 2, 2], (16000, 4000)));
    assert_eq!(m.attrs, tc(&before, 0, 1).attrs);
    assert_eq!(merged.len(), 9);
    for c in merged.iter().filter(|c| c.at[..2] != [0, 1]) {
        assert_eq!(c, tc(&before, c.at[0], c.at[1]));
    }
    let after = c.export();

    let dry = c.send("cell.split", json!({"target":keep}), true);
    let dry = dry.result.unwrap()["cellSpans"][0].clone();
    assert!(dry["created"].as_array().unwrap().len() == 6);
    assert!(dry["created"]
        .as_array()
        .unwrap()
        .iter()
        .all(|n| n["nodeId"].is_null()));
    let r = c.ok("cell.split", json!({"target":keep}));
    let report = &r["cellSpans"][0];
    assert_eq!(
        (&report["rowSpan"], &report["colSpan"]),
        (&json!(2), &json!(2))
    );
    let addresses: Vec<_> = (report["created"].as_array().unwrap().iter())
        .filter(|n| n["kind"] == "cell")
        .map(|n| (n["row"].as_u64().unwrap(), n["col"].as_u64().unwrap()))
        .collect();
    assert_eq!(addresses, [(0, 2), (1, 1), (1, 2)]);
    assert_eq!(grid(&c.doc(), 0), before);
    let now = c.cells(&t);
    let gone = strings(&{
        c.ok("history.undo", json!({}));
        assert_eq!(c.export(), after);
        c.ok("history.redo", json!({}));
        json!(now
            .iter()
            .filter(|n| !ids.contains(n))
            .map(|n| &n.id)
            .collect::<Vec<_>>())
    });
    assert_eq!(gone.len(), 3, "new cells have new ids");
    assert_eq!(c.cells(&t), now, "Redo keeps the same new ids");
    c.undo_all(2, &source);
    assert_eq!(c.cells(&t), ids, "Undo restores the old ids");
}

#[test]
fn content_of_absorbed_cells_is_refused_kept_or_deleted_as_asked() {
    let cells = ["A", "", "C", "D", "E", "F", "g", "h", "i"];
    let (mut c, t) = made(3, 3, &cells);
    let source = c.export();
    let (ce, ci) = (c.at(&t, 1, 1), c.at(&t, 0, 2));

    let e = c.refuses(
        "cell.merge",
        area(&t, [0, 1, 2, 2]),
        "merge_would_drop_content",
    );
    let d = e.diagnostics[0].detail.as_ref().unwrap();
    assert_eq!(e.diagnostics[0].code, Code::Unsupported);
    assert_eq!(d["cellCount"], 3);
    assert_eq!(d["cells"][0]["textPreview"], "C");
    assert_eq!(d["cells"][0]["nodeId"], json!(ci));
    assert_eq!(
        (&d["cells"][1]["row"], &d["cells"][1]["col"]),
        (&json!(1), &json!(1))
    );
    // Only the absorbed cells count, not the surviving one.
    assert!(c.send("cell.merge", area(&t, [0, 0, 1, 2]), true).ok);

    let keep = c.at(&t, 0, 1);
    let mut want = c.paragraphs(&keep);
    for id in [&ci, &ce, &c.at(&t, 1, 2)] {
        want.extend(c.paragraphs(id));
    }
    let r = c.ok("cell.merge", area_with(&t, [0, 1, 2, 2], "append"));
    let texts: Vec<_> = want.iter().map(|p| p.1.as_str()).collect();
    assert_eq!(texts, ["", "C", "E", "F"]);
    assert_eq!(c.paragraphs(&keep), want, "same ids, row-major order");
    let moved = strings(&r["cellSpans"][0]["moved"]);
    assert_eq!(
        moved,
        want[1..].iter().map(|p| p.0.clone()).collect::<Vec<_>>()
    );
    assert_eq!(strings(&r["cellSpans"][0]["removed"]).len(), 3);
    grid(&c.doc(), 0);
    // The moved paragraphs are still editable under their ids.
    c.ok(
        "text.replace",
        json!({"target":moved[1],"range":{"start":0,"end":1},"text":"바뀜"}),
    );
    let r = c.ok("cell.split", json!({"target":keep}));
    assert_eq!(r["cellSpans"][0]["removed"], json!([]));
    let texts: Vec<_> = c.paragraphs(&keep).into_iter().map(|p| p.1).collect();
    assert_eq!(texts, ["", "C", "바뀜", "F"], "split keeps the content");
    c.undo_all(3, &source);

    c.ok("cell.merge", area_with(&t, [0, 1, 2, 2], "discard"));
    assert_eq!(c.paragraphs(&keep).len(), 1);
    assert!(!c.section().contains(">E<"));
    c.undo_all(1, &source);
}

#[test]
fn moved_paragraphs_keep_every_byte_and_blanks_count_as_content() {
    let (mut c, _) = made(2, 3, &["a", "b", "c", "d", "e", "f"]);
    let xml = c.section();
    // A second, empty paragraph, a blank one and one with two runs and a tab.
    let p = |body: &str| {
        format!("<hp:p paraPrIDRef=\"0\" styleIDRef=\"0\" pageBreak=\"1\" columnBreak=\"0\" merged=\"0\">{body}</hp:p>")
    };
    let rich = p("<hp:run charPrIDRef=\"0\"><hp:t>x &amp; <hp:tab width=\"4000\" leader=\"0\" type=\"1\"/>y</hp:t></hp:run><hp:run charPrIDRef=\"0\"><hp:t/></hp:run>");
    let extra = format!(
        "{}{}{rich}",
        p("<hp:run charPrIDRef=\"0\"/>"),
        p("<hp:run charPrIDRef=\"0\"><hp:t> </hp:t></hp:run>")
    );
    let b = xml.find(">b<").unwrap();
    let end = b + xml[b..].find("</hp:subList>").unwrap();
    let c_at = xml.find(">c<").unwrap();
    let changed = format!(
        "{}{extra}{} {}",
        &xml[..end],
        &xml[end..=c_at],
        &xml[c_at + 2..]
    );
    let mut c = Case::open(&repack(&c.export(), &changed));
    let t = c.table(0);
    let source = c.export();
    // The third cell now holds a single space: still content.
    let e = c.refuses(
        "cell.merge",
        area(&t, [0, 1, 1, 2]),
        "merge_would_drop_content",
    );
    assert_eq!(e.diagnostics[0].detail.as_ref().unwrap()["cellCount"], 1);
    c.ok("cell.merge", area_with(&t, [0, 0, 1, 3], "append"));
    let out = c.section();
    assert!(out.contains(&rich), "moved byte for byte");
    let keep = c.at(&t, 0, 0);
    let texts: Vec<_> = c.paragraphs(&keep).into_iter().map(|p| p.1).collect();
    assert_eq!(texts, ["a", "b", " ", "x & \ty", " "], "empty one dropped");
    c.undo_all(1, &source);
}

/// `bytes` with another section XML.
fn repack(bytes: &[u8], xml: &str) -> Vec<u8> {
    let archive = hae_zip::Archive::open(bytes.to_vec(), &Limits::default()).unwrap();
    let mut state = hae_package::PackageState::from_archive(&archive);
    assert!(state.set(SECTION, Arc::from(xml.as_bytes())));
    hae_zip::write(&archive, &hae_package::zip_plan(&archive, &state).unwrap()).unwrap()
}

#[test]
fn an_unreachable_or_ambiguous_area_is_refused_with_its_reason() {
    let (mut c, t) = made(4, 4, &[]);
    for a in [
        [4, 0, 1, 1],
        [0, 3, 1, 2],
        [2, 0, 3, 1],
        [0, 0, 0, 2],
        [0, 0, 2, 0],
    ] {
        let r = c.refuses("cell.merge", area(&t, a), "merge_range_out_of_table");
        assert_eq!(r.diagnostics[0].code, Code::InvalidArgument);
    }
    c.refuses(
        "cell.merge",
        area(&t, [usize::MAX, 0, 2, 1]),
        "merge_range_out_of_table",
    );
    c.refuses("cell.merge", area(&t, [1, 1, 1, 1]), "merge_single_cell");
    c.ok("cell.merge", area(&t, [1, 1, 2, 2]));
    c.refuses("cell.merge", area(&t, [1, 1, 2, 2]), "merge_single_cell");
    for a in [[0, 1, 2, 1], [1, 0, 1, 2], [2, 2, 2, 2], [1, 1, 1, 2]] {
        let r = c.refuses("cell.merge", area(&t, a), "merge_cuts_merged_cell");
        let d = r.diagnostics[0].detail.as_ref().unwrap();
        assert_eq!(d["cells"][0]["rowSpan"], 2);
    }
    // Whole rows or columns would leave a line in which no cell starts.
    let r = c.refuses(
        "cell.merge",
        area(&t, [0, 0, 4, 4]),
        "merge_leaves_empty_row",
    );
    assert_eq!(r.diagnostics[0].detail.as_ref().unwrap()["row"], 1);
    let (mut c, t) = made(3, 3, &[]);
    c.refuses(
        "cell.merge",
        area(&t, [0, 0, 2, 3]),
        "merge_leaves_empty_row",
    );
    c.refuses(
        "cell.merge",
        area(&t, [0, 0, 3, 2]),
        "merge_leaves_empty_column",
    );
    c.ok("cell.merge", area(&t, [0, 0, 1, 2]));
    c.ok("cell.merge", area(&t, [1, 0, 1, 2]));
    c.refuses(
        "cell.merge",
        area(&t, [2, 0, 1, 2]),
        "merge_leaves_empty_column",
    );
    let single = c.at(&t, 2, 0);
    c.refuses("cell.split", json!({"target":single}), "cell_not_merged");
    c.refuses("cell.merge", area(&single, [0, 0, 1, 2]), "wrong_kind");
    c.refuses("cell.split", json!({"target":t}), "wrong_kind");
    for bad in [
        json!({"target":t,"row":0,"col":0,"rowSpan":1}),
        json!({"target":t,"row":-1,"col":0,"rowSpan":1,"colSpan":2}),
        json!({"target":t,"row":0,"col":0,"rowSpan":1,"colSpan":2,"content":"keepFirst"}),
    ] {
        let r = c.send("cell.merge", bad, false);
        assert_eq!(r.diagnostics[0].code, Code::InvalidRequest);
    }
}

#[test]
fn an_already_merged_cell_is_absorbed_whole() {
    let (mut c, t) = made(4, 4, &[]);
    let source = c.export();
    c.ok("cell.merge", area(&t, [1, 1, 2, 1]));
    c.ok("cell.merge", area(&t, [0, 2, 1, 2]));
    let before = c.export();
    c.ok("cell.merge", area(&t, [0, 1, 3, 3]));
    let g = grid(&c.doc(), 0);
    assert_eq!(tc(&g, 0, 1).size, (24000, 6000));
    c.ok("history.undo", json!({}));
    assert_eq!(c.export(), before);
    c.undo_all(2, &source);
}

#[test]
fn title_cells_field_names_and_unsupported_tables_are_explicit() {
    // Tables of structure.hwpx: plain (title row, named cells), merged, auto, vertical.
    let mut c = Case::open(STRUCTURE);
    let t = c.table(0);
    c.refuses(
        "cell.merge",
        area_with(&t, [0, 0, 2, 1], "append"),
        "merge_mixes_header_cells",
    );
    let e = c.refuses(
        "cell.merge",
        area_with(&t, [0, 0, 1, 2], "append"),
        "merge_would_drop_cell_name",
    );
    let d = e.diagnostics[0].detail.as_ref().unwrap();
    assert_eq!(d["cells"][0]["col"], 1);
    let r = c.ok("cell.merge", area_with(&t, [0, 0, 1, 2], "discard"));
    assert_eq!(
        r["stale"]["prvText"], true,
        "the preview still has the text"
    );
    let g = grid(&c.doc(), 0);
    let attr = |c: &Tc, name: &str| {
        let mut all = c.attrs.iter();
        all.find(|a| a.0 == name).map(|a| a.1.clone())
    };
    assert_eq!(attr(tc(&g, 0, 0), "header").as_deref(), Some("1"));
    assert_eq!(attr(tc(&g, 0, 0), "name").as_deref(), Some("head0"));
    let cell = c.at(&t, 0, 0);
    c.ok("cell.split", json!({"target":cell}));
    let g = grid(&c.doc(), 0);
    // The new title cell stays a title cell and does not repeat the name.
    assert_eq!(attr(tc(&g, 0, 1), "header").as_deref(), Some("1"));
    assert_eq!(attr(tc(&g, 0, 1), "name").as_deref(), Some(""));
    c.undo_all(2, STRUCTURE);

    // Pictures, fields and notes are moved whole but never deleted.
    let mut c = Case::open(OBJECT);
    let mut objects = 0;
    for table in c.tables() {
        let t = table["nodeId"].as_str().unwrap().to_string();
        for cell in c.cells(&t) {
            if cell.col == 0 || cell.rows * cell.cols > 1 {
                continue;
            }
            let a = [cell.row, cell.col - 1, 1, 2];
            let r = c.send("cell.merge", area_with(&t, a, "discard"), true);
            if reason(&r_or(&r)) != Some("delete_content_unsupported") {
                continue;
            }
            objects += 1;
            let r = c.ok("cell.merge", area_with(&t, a, "append"));
            assert!(!strings(&r["cellSpans"][0]["moved"]).is_empty());
            c.undo_all(1, OBJECT);
        }
    }
    assert!(objects > 0, "the fixture has an object in a cell");

    let nested = include_bytes!("../../../tests/fixtures/corpus/gyehoek-reference.hwpx");
    let mut c = Case::open(nested);
    let outer = c.table(13);
    let edits = c.tables()[13]["edits"]["cell.merge"].clone();
    assert_eq!(edits, json!({"available":false,"reason":"nested_table"}));
    c.refuses("cell.merge", area(&outer, [0, 0, 1, 2]), "nested_table");

    let (mut c, _) = made(2, 3, &[]);
    let xml = c.section();
    let zones = xml.replacen(
        "<hp:tr>",
        "<hp:cellzoneList><hp:cellzone startRowAddr=\"0\" startColAddr=\"0\" endRowAddr=\"0\" endColAddr=\"1\" borderFillIDRef=\"1\"/></hp:cellzoneList><hp:tr>",
        1,
    );
    assert_ne!(zones, xml);
    let mut c = Case::open(&repack(&c.export(), &zones));
    let t = c.table(0);
    c.refuses(
        "cell.merge",
        area(&t, [0, 0, 1, 2]),
        "table_cellzone_unsupported",
    );
}
/// A successful response has no diagnostic to read a reason from.
fn r_or(r: &ResponseEnvelope) -> ResponseEnvelope {
    let mut r = r.clone();
    if r.diagnostics.is_empty() {
        let e = hae_diag::EngineError::new(Code::Unsupported, hae_diag::Stage::Validate, "none");
        r.diagnostics.push(e.diagnostic().clone());
    }
    r
}

#[test]
fn split_does_not_copy_page_breaks_and_refuses_what_it_cannot_measure() {
    let (mut c, t) = made(3, 3, &["제목", "", "", "", "", "", "", "", ""]);
    c.ok("cell.merge", area(&t, [0, 0, 2, 2]));
    let keep = c.at(&t, 0, 0);
    let p = c.paragraphs(&keep)[0].0.clone();
    c.ok(
        "paragraph.format",
        json!({"target":p,"pageBreakBefore":true}),
    );
    let xml = c.section();
    let cell = xml.find("제목").unwrap();
    let start = xml[..cell].rfind("<hp:p ").unwrap();
    let broken = xml[start..].replacen("pageBreak=\"0\"", "pageBreak=\"1\"", 1);
    let mut c = Case::open(&repack(&c.export(), &format!("{}{broken}", &xml[..start])));
    let source = c.export();
    let t = c.table(0);
    let keep = c.at(&t, 0, 0);
    c.ok("cell.split", json!({"target":keep}));
    let doc = c.doc();
    let x = &doc.xml[SECTION];
    let table = doc.nodes.iter().find(|n| n.kind == Kind::Table).unwrap();
    let paras: Vec<_> = x
        .descendants(table.el)
        .filter(|&i| x.el(i).local == "p")
        .collect();
    let with_break = |i: &&usize| x.el(**i).attr_value("pageBreak") == Some("1");
    assert_eq!(paras.iter().filter(with_break).count(), 1);
    let shape = x.el(paras[0]).attr_value("paraPrIDRef");
    let same = paras
        .iter()
        .filter(|&&i| x.el(i).attr_value("paraPrIDRef") == shape);
    assert_eq!(
        same.count(),
        1,
        "the page-breaking shape stays with its paragraph"
    );
    c.undo_all(1, &source);

    // Row 1 has only cells reaching into other rows, and the heights disagree:
    // its height cannot be known, so split refuses instead of guessing.
    let (mut c, t) = made(4, 3, &[]);
    c.ok("cell.merge", area(&t, [0, 0, 2, 1]));
    c.ok("cell.merge", area(&t, [0, 1, 3, 1]));
    c.ok("cell.merge", area(&t, [1, 2, 2, 1]));
    let staggered = c.export();
    let first = c.at(&t, 0, 0);
    // Consistent heights: the difference gives row 1.
    c.ok("cell.split", json!({"target":first}));
    assert_eq!(tc(&grid(&c.doc(), 0), 1, 0).size.1, 2000);
    let xml = Case::open(&staggered).section();
    let odd = xml.replacen("height=\"6000\"", "height=\"6100\"", 1);
    let odd = if odd.contains("6100") {
        odd
    } else {
        panic!("no merged height")
    };
    let mut c = Case::open(&repack(&staggered, &odd));
    let t = c.table(0);
    let cells = c.cells(&t);
    let merged: Vec<_> = cells.iter().filter(|c| c.rows > 1).collect();
    assert_eq!(merged.len(), 3);
    for cell in merged {
        let want = json!({"available":false,"reason":"row_height_undetermined"});
        assert_eq!(cell.split, want);
        c.refuses(
            "cell.split",
            json!({"target":cell.id}),
            "row_height_undetermined",
        );
    }
}

#[test]
fn a_batch_merges_and_splits_a_table_it_just_made() {
    let (mut c, _) = made(1, 2, &[]);
    let source = c.export();
    let q = c.read(
        "element.query",
        json!({"kind":"paragraph","textContains":"last"}),
    );
    let insert = step(
        "table.insert",
        json!({"target":q["matches"][0]["nodeId"],"position":"before","rows":3,"columns":3,
            "width":30000,"rowHeight":2400,"cells":[["A","B","C"],["d","e","f"],["g","h","i"]]}),
    );
    let refs = |r: usize, col: usize| format!("$steps[0].cell[{r}][{col}]");
    let t = "$steps[0].table";
    let r = c.ok(
        "command.batch",
        json!({"steps":[
            insert,
            step("cell.merge", area_with(t, [0, 0, 1, 2], "append")),
            // The paragraph moved, but it is still the one step 0 made.
            step("text.format", json!({"target":format!("{}.paragraph[0]", refs(0, 1)),"props":{"bold":true}})),
            step("cell.setText", json!({"target":refs(0, 2),"text":"끝"})),
            step("table.insertRow", json!({"target":t,"index":0})),
            step("cell.merge", area_with(t, [2, 1, 2, 2], "discard")),
            step("cell.setText", json!({"target":refs(1, 1),"text":"가운데"})),
            step("cell.split", json!({"target":refs(0, 0)})),
            step("cell.setFormat", json!({"target":refs(2, 0),"cellMargin":{"left":300}})),
        ]}),
    );
    let after = c.export();
    let doc = c.doc();
    let g = grid(&doc, 1);
    assert_eq!(tc(&g, 1, 0).text, ["A", "B"]);
    assert_eq!(tc(&g, 1, 1).text, [""]);
    assert_eq!(tc(&g, 1, 2).text, ["끝"]);
    assert_eq!(
        (tc(&g, 2, 1).at, &tc(&g, 2, 1).text[..]),
        ([2, 1, 2, 2], &["가운데".to_string()][..])
    );
    assert_eq!(r["cellSpans"].as_array().unwrap().len(), 3);
    assert_eq!(r["structure"].as_array().unwrap().len(), 1);
    c.undo_all(1, &source);
    c.ok("history.redo", json!({}));
    assert_eq!(c.export(), after);
    c.ok("history.undo", json!({}));

    // An absorbed cell is a deleted element; ids of the draft never leak.
    let gone = json!({"steps":[
        insert,
        step("cell.merge", area_with(t, [0, 0, 1, 2], "append")),
        step("cell.setText", json!({"target":refs(0, 1),"text":"x"})),
    ]});
    let e = c.refuses("command.batch", gone, "step_reference_deleted");
    assert!(e.diagnostics[0].message.contains("by step 1"));
    let lossy = json!({"steps":[insert, step("cell.merge", area(t, [0, 0, 1, 2]))]});
    let e = c.refuses("command.batch", lossy, "merge_would_drop_content");
    let d = serde_json::to_string(&e.diagnostics[0]).unwrap();
    assert!(!d.contains("n-"), "{d}");
    assert_eq!(e.diagnostics[0].detail.as_ref().unwrap()["failedStep"], 1);

    // dryRun names the elements by reference, never by a dead id.
    let dry = c.send(
        "command.batch",
        json!({"steps":[insert, step("cell.merge", area_with(t, [0, 0, 1, 2], "append")),
            step("cell.split", json!({"target":refs(0, 0)}))]}),
        true,
    );
    assert!(dry.ok, "{:?}", dry.diagnostics);
    let v = dry.result.unwrap();
    assert_eq!(v["cellSpans"][0]["cell"], json!(refs(0, 0)));
    assert!(!v["cellSpans"].to_string().contains("\"n-"), "{v}");
}

#[test]
fn literal_targets_follow_a_merge_inside_the_same_batch() {
    let (mut c, t) = made(3, 3, &["a", "b", "c", "d", "e", "f", "g", "h", "i"]);
    let source = c.export();
    let (b, f) = (c.at(&t, 0, 1), c.at(&t, 1, 2));
    let bp = c.paragraphs(&b)[0].0.clone();
    let ap = c.at(&t, 0, 0);
    let steps = |last: Value| {
        json!({"steps":[
            step("cell.setText", json!({"target":ap,"paragraphs":["a","a2"],"allowParagraphCountChange":true})),
            step("text.replace", json!({"target":bp,"range":{"start":0,"end":1},"text":"B"})),
            step("cell.merge", area_with(&t, [0, 0, 1, 2], "append")),
            step("text.replace", json!({"target":bp,"range":{"start":1,"end":1},"text":"+"})),
            step("table.insertRow", json!({"target":t,"index":0})),
            step("text.replace", json!({"target":bp,"range":{"start":2,"end":2},"text":"!"})),
            last,
        ]})
    };
    c.ok(
        "command.batch",
        steps(step("cell.setText", json!({"target":f,"text":"F"}))),
    );
    let g = grid(&c.doc(), 0);
    assert_eq!(tc(&g, 1, 0).text, ["a", "a2", "B+!"]);
    assert_eq!(tc(&g, 2, 2).text, ["F"]);
    c.undo_all(1, &source);
    let bad = steps(step("cell.setText", json!({"target":b,"text":"x"})));
    let r = c.send("command.batch", bad, false);
    assert_eq!(r.diagnostics[0].code, Code::TargetNotFound);
    assert_eq!(c.export(), source);
}

#[test]
fn other_table_commands_work_on_the_merged_table() {
    let (mut c, t) = made(4, 4, &["이름", "", "", ""]);
    c.ok("cell.merge", area(&t, [1, 1, 2, 2]));
    let source = c.export();
    let keep = c.at(&t, 1, 1);
    for (command, params) in [
        ("table.insertRow", json!({"target":t,"index":1})),
        ("table.insertRow", json!({"target":t,"index":4})),
        ("table.deleteRow", json!({"target":t,"index":0})),
        ("table.insertColumn", json!({"target":t,"index":4})),
        ("table.deleteColumn", json!({"target":t,"index":3})),
        (
            "table.setColumnWidths",
            json!({"target":t,"widths":[5000,6000,7000,8000]}),
        ),
        (
            "table.setRowHeights",
            json!({"target":t,"heights":[2000,2100,2200,2300]}),
        ),
        ("cell.setText", json!({"target":keep,"text":"병합"})),
        (
            "cell.setFormat",
            json!({"target":keep,"cellMargin":{"left":200}}),
        ),
        ("form.fill", json!({"values":{"이름":"홍길동"}})),
    ] {
        c.ok(command, params.clone());
        grid(&c.doc(), 0);
        // Whatever moved, the merged cell still splits.
        c.ok("cell.split", json!({"target":keep}));
        grid(&c.doc(), 0);
        c.undo_all(2, &source);
    }
    c.ok(
        "table.setColumnWidths",
        json!({"target":t,"widths":[5000,6000,7000,8000]}),
    );
    assert_eq!(tc(&grid(&c.doc(), 0), 1, 1).size.0, 13000);
    let v = c.read("table.get", json!({"table":t}));
    assert!(v.to_string().contains(&keep));
    c.refuses(
        "table.insertColumn",
        json!({"target":t,"index":2}),
        "insert_inside_merged_cell",
    );
    // A row added inside the merge makes the merged cell taller.
    c.ok("table.insertRow", json!({"target":t,"index":2}));
    assert_eq!(tc(&grid(&c.doc(), 0), 1, 1).at, [1, 1, 3, 2]);
}

#[test]
fn project_save_and_reopen_keep_the_ids() {
    let (mut c, t) = made(3, 3, &["a", "b", "c"]);
    c.ok("cell.merge", area_with(&t, [0, 0, 1, 2], "append"));
    c.ok("cell.merge", area(&t, [1, 1, 2, 2]));
    let lower = c.at(&t, 1, 1);
    c.ok("cell.split", json!({"target":lower}));
    let (cells, first) = (c.cells(&t), c.at(&t, 0, 0));
    let paragraphs = c.paragraphs(&first);
    let path = c.root.join("work.hwpwork");
    c.read("project.save", json!({"path":path}));
    c.read("document.close", json!({}));
    c.read("document.open", json!({"path":path}));
    assert_eq!(c.cells(&t), cells);
    assert_eq!(c.paragraphs(&first), paragraphs);
}

#[test]
fn forged_candidates_are_refused() {
    let (mut c, t) = made(3, 3, &["a", "b", "c", "d", "e", "f", "g", "h", "i"]);
    let source = Document::open(c.export(), &Limits::default()).unwrap();
    let path = |kind: Kind, n: usize| {
        let node = source
            .nodes
            .iter()
            .filter(|x| x.kind == kind)
            .nth(n)
            .unwrap();
        source.doc_of(node).path(node.el)
    };
    let op = |v: Value| -> Vec<VerifyOperation> { vec![serde_json::from_value(v).unwrap()] };
    let merge = |a: [usize; 4], content: &str| {
        op(
            json!({"op":"cell.merge","entry":SECTION,"path":path(Kind::Table, 0),
            "row":a[0],"col":a[1],"rowSpan":a[2],"colSpan":a[3],"content":content}),
        )
    };
    let check = |base: &Document, bytes: &[u8], ops: &[VerifyOperation]| {
        verify_archive(&base.original, bytes, ops, &Limits::default())
    };
    c.ok("cell.merge", area_with(&t, [0, 0, 2, 2], "append"));
    let valid = c.export();
    check(&source, &valid, &merge([0, 0, 2, 2], "append")).unwrap();
    // Another request does not explain the same bytes.
    for ops in [
        merge([0, 0, 2, 2], "discard"),
        merge([0, 0, 2, 2], "refuse"),
        merge([0, 0, 1, 2], "append"),
        merge([1, 1, 2, 2], "append"),
        merge([0, 0, 3, 3], "append"),
        merge([0, 0, usize::MAX, 2], "append"),
        merge([0, 0, 1, 1], "append"),
        op(json!({"op":"cell.split","entry":SECTION,"path":path(Kind::Cell, 0)})),
        op(json!({"op":"cell.split","entry":SECTION,"path":path(Kind::Table, 0)})),
        vec![],
    ] {
        assert!(check(&source, &valid, &ops).is_err(), "{ops:?}");
    }
    let xml = c.section();
    let forge = |xml: &str, from: &str, to: &str| {
        let out = xml.replacen(from, to, 1);
        assert_ne!(out, xml, "{from}");
        out
    };
    let b = xml.find(">b<").unwrap();
    let start = xml[..b].rfind("<hp:p ").unwrap();
    let end = b + xml[b..].find("</hp:p>").unwrap() + 7;
    for forged in [
        forge(&xml, "colSpan=\"2\"", "colSpan=\"1\""),
        forge(&xml, "width=\"16000\"", "width=\"16001\""),
        forge(&xml, "height=\"4000\"", "height=\"4001\""),
        forge(&xml, ">b<", ">B<"),
        // A moved paragraph silently lost.
        format!("{}{}", &xml[..start], &xml[end..]),
        forge(&xml, ">i<", ">I<"),
        forge(&xml, "rowCnt=\"3\"", "rowCnt=\"2\""),
    ] {
        let e = check(
            &source,
            &repack(&valid, &forged),
            &merge([0, 0, 2, 2], "append"),
        );
        assert!(e.is_err());
    }

    // The same for split.
    let base = Document::open(valid.clone(), &Limits::default()).unwrap();
    let cell = base.nodes.iter().find(|n| n.kind == Kind::Cell).unwrap();
    let ops = op(json!({"op":"cell.split","entry":SECTION,"path":base.doc_of(cell).path(cell.el)}));
    let keep = c.at(&t, 0, 0);
    c.ok("cell.split", json!({"target":keep}));
    let split = c.export();
    check(&base, &split, &ops).unwrap();
    assert!(check(&base, &valid, &ops).is_err(), "nothing was split");
    let xml = c.section();
    let new = xml
        .find(">d<")
        .map_or(xml.find("rowAddr=\"1\"").unwrap(), |_| {
            xml.find("rowAddr=\"1\"").unwrap()
        });
    for (from, to) in [
        ("width=\"8000\"", "width=\"7999\""),
        ("height=\"2000\"", "height=\"2001\""),
        ("colAddr=\"1\"", "colAddr=\"2\""),
        ("borderFillIDRef=\"", "borderFillIDRef=\"1"),
    ] {
        let forged = format!("{}{}", &xml[..new], forge(&xml[new..], from, to));
        // Some forgeries break the package itself; none may pass.
        assert!(
            check(&base, &repack(&split, &forged), &ops).is_err(),
            "{from}"
        );
    }
}

/// `[row, col, rowSpan, colSpan, height, header]` of one synthetic cell.
type Shape = [usize; 6];
/// A file whose only table has exactly these empty cells, 1000 wide per column.
/// Heights are stored as given, also when they disagree.
fn shaped(rows: usize, cols: usize, cells: &[Shape]) -> Vec<u8> {
    let (mut c, _) = made(1, 2, &[]);
    let xml = c.section();
    let (first, last) = (xml.find("<hp:tr>").unwrap(), xml.rfind("</hp:tr>").unwrap());
    let tc = &xml[xml.find("<hp:tc ").unwrap()..xml.find("</hp:tc>").unwrap() + 8];
    let set = |s: &str, name: &str, v: usize| {
        let at = s.find(&format!(" {name}=\"")).unwrap() + name.len() + 3;
        let end = at + s[at..].find('"').unwrap();
        format!("{}{v}{}", &s[..at], &s[end..])
    };
    let mut body = String::new();
    for r in 0..rows {
        body.push_str("<hp:tr>");
        for &[row, col, rs, cs, h, header] in cells.iter().filter(|c| c[0] == r) {
            let size = tc.find("<hp:cellSz").unwrap();
            let mut one = set(&tc[..size], "header", header);
            for (name, v) in [
                ("rowAddr", row),
                ("colAddr", col),
                ("rowSpan", rs),
                ("colSpan", cs),
            ] {
                one = set(&one, name, v);
            }
            let sz = set(&set(&tc[size..], "width", cs * 1000), "height", h);
            body.push_str(&one);
            body.push_str(&sz);
        }
        body.push_str("</hp:tr>");
    }
    let table = xml.find("<hp:tbl ").unwrap();
    let head = set(&xml[table..first], "rowCnt", rows);
    let head = set(&head, "colCnt", cols);
    let sz = head.find("<hp:sz ").unwrap();
    let head = format!("{}{}", &head[..sz], set(&head[sz..], "width", cols * 1000));
    let xml = format!("{}{head}{body}{}", &xml[..table], &xml[last + 8..]);
    repack(&c.export(), &xml)
}
/// One `rows` x `cols` merged cell with a border row below and a border column
/// to the right, so that every width and height is known.
fn one_big_cell(rows: usize, cols: usize) -> Vec<u8> {
    let mut cells = vec![[0, 0, rows, cols, rows * 500, 0]];
    cells.extend((0..rows).map(|r| [r, cols, 1, 1, 500, 0]));
    cells.extend((0..=cols).map(|c| [rows, c, 1, 1, 500, 0]));
    shaped(rows + 1, cols + 1, &cells)
}

#[test]
fn split_makes_at_most_1024_cells() {
    let bytes = one_big_cell(25, 41);
    let mut c = Case::open(&bytes);
    let t = c.table(0);
    let cell = c.cells(&t)[0].clone();
    assert_eq!(cell.split, json!({"available":true}));
    let r = c.ok("cell.split", json!({"target":cell.id}));
    let created = r["cellSpans"][0]["created"].as_array().unwrap().len();
    assert_eq!(created, 2 * 1024);
    c.undo_all(1, &bytes);

    let bytes = one_big_cell(27, 38);
    let mut c = Case::open(&bytes);
    let t = c.table(0);
    let cell = c.cells(&t)[0].clone();
    let want = json!({"available":false,"reason":"split_too_many_cells"});
    assert_eq!(cell.split, want);
    let r = c.refuses(
        "cell.split",
        json!({"target":cell.id}),
        "split_too_many_cells",
    );
    let detail = r.diagnostics[0].detail.as_ref().unwrap();
    assert_eq!(detail["newCells"], 1025);
    assert_eq!(detail["limit"], 1024);
    // The verifier has the limit too, whatever the candidate holds.
    let doc = Document::open(bytes, &Limits::default()).unwrap();
    let node = doc.node(&c.cells(&t)[0].id).cloned();
    let node = node.unwrap_or_else(|| {
        let mut all = doc.nodes.iter();
        all.find(|n| n.kind == Kind::Cell).unwrap().clone()
    });
    let op = json!({"op":"cell.split","entry":SECTION,"path":doc.doc_of(&node).path(node.el)});
    let ops = [serde_json::from_value(op).unwrap()];
    let e = verify_archive(&doc.original, &c.export(), &ops, &Limits::default()).unwrap_err();
    assert!(e.to_string().contains("1024"), "{e}");
}

#[test]
fn a_merge_never_loses_the_height_of_a_row() {
    // Row 1 has one single-row cell; the merged cell beside it disagrees.
    let cells = |h: usize| {
        [
            [0, 0, 1, 1, 1000, 0],
            [0, 1, 1, 1, 1000, 0],
            [1, 0, 1, 1, 1000, 0],
            [1, 1, 2, 1, h, 0],
            [2, 0, 1, 1, 1000, 0],
        ]
    };
    let bytes = shaped(3, 2, &cells(700));
    let mut c = Case::open(&bytes);
    let t = c.table(0);
    let r = c.refuses(
        "cell.merge",
        area(&t, [0, 0, 2, 1]),
        "merge_loses_row_height",
    );
    assert_eq!(r.diagnostics[0].detail.as_ref().unwrap()["row"], 1);
    // Merging within a row loses nothing.
    c.ok("cell.merge", area(&t, [0, 0, 1, 2]));
    c.undo_all(1, &bytes);
    // The verifier refuses the same request with its own rule.
    let doc = Document::open(bytes, &Limits::default()).unwrap();
    let node = doc.nodes.iter().find(|n| n.kind == Kind::Table).unwrap();
    let op = json!({"op":"cell.merge","entry":SECTION,"path":doc.doc_of(node).path(node.el),
        "row":0,"col":0,"rowSpan":2,"colSpan":1,"content":"refuse"});
    let ops = [serde_json::from_value(op).unwrap()];
    let e = verify_archive(&doc.original, &c.export(), &ops, &Limits::default()).unwrap_err();
    assert!(e.to_string().contains("row height"), "{e}");

    // With heights that agree the difference still gives row 1.
    let bytes = shaped(3, 2, &cells(2000));
    let mut c = Case::open(&bytes);
    let t = c.table(0);
    let before = grid(&c.doc(), 0);
    c.ok("cell.merge", area(&t, [0, 0, 2, 1]));
    let keep = c.at(&t, 0, 0);
    c.ok("cell.split", json!({"target":keep}));
    assert_eq!(grid(&c.doc(), 0), before);
    c.undo_all(2, &bytes);
}

#[test]
fn a_table_without_any_legal_area_is_not_offered_for_merging() {
    let bytes = shaped(
        3,
        3,
        &[
            [0, 0, 2, 1, 1000, 0],
            [0, 1, 1, 1, 1000, 1],
            [0, 2, 1, 1, 900, 0],
            [1, 1, 2, 1, 999, 0],
            [1, 2, 2, 1, 999, 0],
            [2, 0, 1, 1, 1000, 0],
        ],
    );
    let mut c = Case::open(&bytes);
    let t = c.table(0);
    let offer = c.tables()[0]["edits"]["cell.merge"].clone();
    assert_eq!(try_every_area(&mut c, &t, 3, 3), None);
    let want = json!({"available":false,"reason":"no_mergeable_area"});
    assert_eq!(offer, want);
}

/// Small tables of every kind of disagreement: what the query offers is what
/// works, and whatever was merged can be split again.
#[test]
fn offered_merges_and_splits_agree_with_the_commands_on_irregular_tables() {
    let mut seed = 0x2545_f491u32;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % n
    };
    let (mut offered, mut refused) = (0, 0);
    for _ in 0..60 {
        let mut free = [[true; 3]; 3];
        let mut cells: Vec<Shape> = Vec::new();
        for row in 0..3 {
            for col in 0..3 {
                if !free[row][col] {
                    continue;
                }
                let (mut rs, mut cs) = (1 + next(3 - row), 1 + next(3 - col));
                if (row..row + rs).any(|r| (col..col + cs).any(|c| !free[r][c])) {
                    (rs, cs) = (1, 1);
                }
                for line in &mut free[row..row + rs] {
                    line[col..col + cs].fill(false);
                }
                let height = rs * 1000 + [0, 0, 0, 50][next(4)];
                cells.push([row, col, rs, cs, height, usize::from(next(8) == 0)]);
            }
        }
        // Rows and columns in which no cell starts are another refusal.
        if (0..3).any(|i| cells.iter().all(|c| c[0] != i) || cells.iter().all(|c| c[1] != i)) {
            continue;
        }
        let bytes = shaped(3, 3, &cells);
        let mut c = Case::open(&bytes);
        let t = c.table(0);
        let offer = c.tables()[0]["edits"]["cell.merge"]["available"] == true;
        if c.tables()[0]["edits"]["cell.merge"]["reason"] == "table_geometry_unsupported" {
            continue;
        }
        let found = try_every_area(&mut c, &t, 3, 3);
        assert_eq!(found.is_some(), offer, "{cells:?}");
        let Some(a) = found else {
            refused += 1;
            continue;
        };
        offered += 1;
        c.ok("cell.merge", area(&t, a));
        let keep = c.at(&t, a[0], a[1]);
        c.ok("cell.split", json!({"target":keep}));
        c.undo_all(2, &bytes);
    }
    assert!(offered > 5 && refused > 5, "{offered} {refused}");
}

/// Every rectangle of a small table, tried with `content`; what is advertised
/// for the table must agree with whether any of them works.
fn try_every_area(c: &mut Case, t: &str, rows: usize, cols: usize) -> Option<[usize; 4]> {
    let mut found = None;
    for a in 0..rows * cols {
        let (row, col) = (a / cols, a % cols);
        for rs in 1..=rows - row {
            for cs in 1..=cols - col {
                let r = c.send(
                    "cell.merge",
                    area_with(t, [row, col, rs, cs], "append"),
                    true,
                );
                if r.ok {
                    found.get_or_insert([row, col, rs, cs]);
                    continue;
                }
                let why = reason(&r).unwrap_or_default().to_string();
                assert!(
                    why.starts_with("merge_")
                        || why == "no_mergeable_area"
                        || why == "nested_table"
                        || why == "table_geometry_unsupported"
                        || why == "row_height_undetermined",
                    "{:?}",
                    r.diagnostics
                );
            }
        }
    }
    found
}

fn walk_real_form(bytes: &[u8], name: &str, limit: usize) -> [usize; 3] {
    let mut c = Case::open(bytes);
    let source = c.export();
    let mut done = [0; 3];
    for (i, table) in c.tables().into_iter().enumerate() {
        let t = table["nodeId"].as_str().unwrap().to_string();
        let offered = table["edits"]["cell.merge"]["available"] == true;
        let cells = c.cells(&t);
        let (rows, cols) = (
            table["rows"].as_u64().unwrap_or(0) as usize,
            table["cols"].as_u64().unwrap_or(0) as usize,
        );
        let first = if rows * cols <= limit {
            let found = try_every_area(&mut c, &t, rows, cols);
            assert_eq!(found.is_some(), offered, "{name} table {i}: {table}");
            found
        } else {
            // One vertical pair in the second column of a large table.
            let free = |r: usize| {
                let at = |r| {
                    cells
                        .iter()
                        .any(|c| [c.row, c.col, c.rows, c.cols] == [r, 1, 1, 1])
                };
                at(r) && at(r + 1)
            };
            let r = (1..rows - 1).find(|&r| free(r));
            r.map(|r| [r, 1, 2, 1]).filter(|_| offered)
        };
        let merged: Vec<_> = cells.iter().filter(|c| c.rows * c.cols > 1).collect();
        let (yes, no): (Vec<&Cell>, Vec<&Cell>) =
            (merged.into_iter()).partition(|c| c.split["available"] == true);
        for cell in &no {
            let why = cell.split["reason"].as_str().unwrap();
            c.refuses("cell.split", json!({"target":cell.id}), why);
        }
        done[0] += yes.len();
        done[2] += no.len();
        if !yes.is_empty() {
            // Every merged cell splits, and merging the same areas again gives
            // the same grid back.
            let before = grid(&c.doc(), i);
            let split = yes
                .iter()
                .map(|c| step("cell.split", json!({"target":c.id})));
            let r = c.ok("command.batch", json!({"steps":split.collect::<Vec<_>>()}));
            for (cell, report) in yes.iter().zip(r["cellSpans"].as_array().unwrap()) {
                let created = report["created"].as_array().unwrap().len();
                assert_eq!(created, 2 * (cell.rows * cell.cols - 1));
            }
            let single = grid(&c.doc(), i);
            assert_eq!(single.len(), rows * cols);
            assert!(single.iter().all(|c| c.at[2..] == [1, 1]));
            let merge = yes
                .iter()
                .map(|c| step("cell.merge", area(&t, [c.row, c.col, c.rows, c.cols])));
            c.ok("command.batch", json!({"steps":merge.collect::<Vec<_>>()}));
            let mut again = grid(&c.doc(), i);
            // Real files do not always store the sum of the row heights in a
            // merged cell; a new merge does.
            for (new, old) in again.iter_mut().zip(&before) {
                if old.at[2] > 1 {
                    new.size.1 = old.size.1;
                }
            }
            assert_eq!(again, before, "{name} table {i}");
            c.undo_all(2, &source);
        }
        let Some(a) = first else { continue };
        let before = grid(&c.doc(), i);
        c.ok("cell.merge", area_with(&t, a, "append"));
        let merged = grid(&c.doc(), i);
        assert!(merged.len() < before.len());
        let texts = |g: &[Tc]| -> BTreeSet<String> {
            let all = g.iter().flat_map(|c| c.text.iter());
            all.filter(|t| !t.is_empty()).cloned().collect()
        };
        assert_eq!(texts(&merged), texts(&before), "no text is lost");
        let keep = c.at(&t, a[0], a[1]);
        c.ok("cell.split", json!({"target":keep}));
        let single: usize = before.iter().map(|c| c.at[2] * c.at[3]).sum();
        assert_eq!(single, rows * cols);
        grid(&c.doc(), i);
        c.undo_all(2, &source);
        done[1] += 1;
    }
    done
}

macro_rules! real_form {
    ($test:ident, $name:literal, $limit:literal, $split:literal, $refused:literal) => {
        #[test]
        fn $test() {
            let bytes = include_bytes!(concat!("../../../tests/fixtures/corpus/", $name));
            let [split, merged, refused] = walk_real_form(bytes, $name, $limit);
            assert_eq!(
                [split, refused],
                [$split, $refused],
                "merged cells of the form"
            );
            assert!(merged > 0);
        }
    };
}
/// Table facts are computed once per query and descendants are read as one
/// stretch of the node list; neither may change an answer.
#[test]
fn a_query_answers_like_a_look_at_each_node() {
    for bytes in [
        STRUCTURE,
        include_bytes!("../../../tests/fixtures/corpus/gyehoek-reference.hwpx"),
        include_bytes!("../../../tests/fixtures/corpus/research-school-plan-reference.hwpx"),
    ] {
        let doc = Document::open(bytes.to_vec(), &Limits::default()).unwrap();
        for kind in [Kind::Table, Kind::Cell] {
            let q = hae_model::query::Query {
                kind: Some(kind),
                ..Default::default()
            };
            let all = doc.query(&q).unwrap().matches;
            let nodes: Vec<_> = doc.nodes.iter().filter(|n| n.kind == kind).collect();
            assert_eq!(all.len(), nodes.len());
            for (one, n) in all.iter().zip(nodes) {
                assert_eq!(json!(one), json!(doc.outline(n)));
                let name = if kind == Kind::Cell {
                    "cell.split"
                } else {
                    "cell.merge"
                };
                let direct = match kind {
                    Kind::Cell => doc.cell_split_block_reason(n),
                    _ => doc.cell_merge_block_reason(n),
                };
                assert_eq!(one.edits[name].reason, direct);
                let below: Vec<_> = doc.descendants(&n.id).map(|m| &m.id).collect();
                let walked = doc.nodes.iter().filter(|m| doc.is_descendant(m, &n.id));
                assert_eq!(below, walked.map(|m| &m.id).collect::<Vec<_>>());
            }
        }
    }
}

// Areas are tried one by one in tables of at most $limit slots.
// 47 merged cells in all; two sit in a table that holds another table.
real_form!(
    real_form_research_plan,
    "research-school-plan-reference.hwpx",
    6,
    22,
    0
);
real_form!(real_form_gyehoek, "gyehoek-reference.hwpx", 6, 19, 2);
real_form!(
    real_form_press_release,
    "bodojaryo-reference.hwpx",
    18,
    3,
    0
);
real_form!(real_form_gani_gian, "gani-gian.hwpx", 12, 1, 0);

const PNG: &[u8] = include_bytes!("../../../tests/fixtures/editing/inputs/ok.png");

#[test]
fn a_photo_cell_is_merged_filled_and_merged_again_in_one_batch() {
    let (mut c, _) = made(2, 2, &[]);
    let photo = c.root.join("photo.png");
    fs::write(&photo, PNG).unwrap();
    let source = c.export();
    let anchor =
        c.read("element.query", json!({"kind":"paragraph"}))["matches"][0]["nodeId"].clone();
    c.ok(
        "command.batch",
        json!({"steps":[
            step("table.insert", json!({"target":anchor,"position":"after","rows":3,"columns":3,
                "width":30000,"rowHeight":3000})),
            // The photo area: two cells become one, and the picture goes into it.
            step("cell.merge", json!({"target":"$steps[0].table","row":0,"col":0,"rowSpan":1,"colSpan":2})),
            step("image.insert", json!({"target":"$steps[0].cell[0][0]","position":"into",
                "path":photo,"width":9000,"height":2000})),
            step("equation.insert", json!({"target":"$steps[0].cell[1][0]","position":"into",
                "script":"a over b","width":2000,"height":1000})),
            // Another merge moves the paragraph that holds the equation.
            step("cell.merge", json!({"target":"$steps[0].table","row":0,"col":0,"rowSpan":2,"colSpan":2,
                "content":"append"})),
            step("paragraph.insert", json!({"target":"$steps[0].carrier","position":"before","text":"위"})),
        ]}),
    );
    let doc = Document::open(c.export(), &Limits::default()).unwrap();
    let owner = |kind: Kind| {
        let n = doc.nodes.iter().find(|n| n.kind == kind).unwrap();
        let xml = doc.doc_of(n);
        xml.ancestors(n.el)
            .find(|&i| xml.el(i).local == "tc")
            .unwrap()
    };
    assert_eq!(owner(Kind::Picture), owner(Kind::Equation));
    c.ok("history.undo", json!({}));
    assert_eq!(c.export(), source);
}
