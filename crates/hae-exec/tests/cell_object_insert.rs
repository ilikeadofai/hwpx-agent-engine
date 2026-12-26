//! `image.insert`/`equation.insert` inside table cells: next to a cell
//! paragraph and `into` an empty cell, through the real executor, the save
//! verifier and an exact Undo.
mod common;

use hae_diag::Limits;
use hae_exec::{ResponseEnvelope, SessionExecutor};
use hae_model::{Document, Kind, Node};
use hae_verify::{verify_archive, VerifyOperation};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, sync::Arc};

const PNG: &[u8] = include_bytes!("../../../tests/fixtures/editing/inputs/ok.png");
const COMMANDS: [&str; 2] = ["image.insert", "equation.insert"];

struct Case {
    exec: SessionExecutor,
    root: PathBuf,
    source: Vec<u8>,
    version: u64,
    serial: usize,
}
impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const CACHE: &str = r#"<hp:linesegarray><hp:lineseg textpos="0" vertpos="0" vertsize="1000" textheight="1000" baseline="850" spacing="600" horzpos="0" horzsize="9000" flags="393216"/></hp:linesegarray>"#;

fn p(inner: &str) -> String {
    format!(
        r#"<hp:p id="0" paraPrIDRef="0" styleIDRef="0" pageBreak="0" columnBreak="0" merged="0">{inner}{CACHE}</hp:p>"#
    )
}
fn t(text: &str) -> String {
    p(&format!(
        r#"<hp:run charPrIDRef="0"><hp:t>{text}</hp:t></hp:run>"#
    ))
}
const BLANK: &str = r#"<hp:run charPrIDRef="0"/>"#;
const BLANK_T: &str = r#"<hp:run charPrIDRef="0"><hp:t/></hp:run>"#;

/// Rows of cells `(body, colSpan, hasMargin)`. Columns are 9000 wide, the
/// table margin is 500 a side and every cell's own margin 1000 a side.
fn table(columns: usize, rows: &[Vec<(String, usize, bool)>]) -> String {
    let mut out = format!(
        r#"<hp:tbl id="7" zOrder="0" numberingType="TABLE" textWrap="TOP_AND_BOTTOM" textFlow="BOTH_SIDES" lock="0" dropcapstyle="None" pageBreak="CELL" repeatHeader="0" rowCnt="{}" colCnt="{columns}" cellSpacing="0" borderFillIDRef="1" noAdjust="0"><hp:sz width="{}" widthRelTo="ABSOLUTE" height="{}" heightRelTo="ABSOLUTE" protect="0"/><hp:pos treatAsChar="1" affectLSpacing="0" flowWithText="1" allowOverlap="0" holdAnchorAndSO="0" vertRelTo="PARA" horzRelTo="PARA" vertAlign="TOP" horzAlign="LEFT" vertOffset="0" horzOffset="0"/><hp:outMargin left="0" right="0" top="0" bottom="0"/><hp:inMargin left="500" right="500" top="0" bottom="0"/>"#,
        rows.len(),
        columns * 9000,
        rows.len() * 1000
    );
    for (row, cells) in rows.iter().enumerate() {
        out += "<hp:tr>";
        let mut col = 0;
        for (body, span, margin) in cells {
            out += &format!(
                r#"<hp:tc name="" header="0" hasMargin="{}" protect="0" editable="0" dirty="0" borderFillIDRef="1"><hp:subList id="" textDirection="HORIZONTAL" lineWrap="BREAK" vertAlign="TOP" linkListIDRef="0" linkListNextIDRef="0" textWidth="0" textHeight="0" hasTextRef="0" hasNumRef="0">{body}</hp:subList><hp:cellAddr colAddr="{col}" rowAddr="{row}"/><hp:cellSpan colSpan="{span}" rowSpan="1"/><hp:cellSz width="{}" height="1000"/><hp:cellMargin left="1000" right="1000" top="0" bottom="0"/></hp:tc>"#,
                u8::from(*margin),
                span * 9000
            );
            col += span;
        }
        out += "</hp:tr>";
    }
    out + "</hp:tbl>"
}
fn holder(inner: &str) -> String {
    p(&format!(
        r#"<hp:run charPrIDRef="0">{inner}<hp:t/></hp:run>"#
    ))
}
fn one(body: String) -> Vec<(String, usize, bool)> {
    vec![(body, 1, false), (t("이웃"), 1, false)]
}

/// Row 0: blank cell | "글"; 1: blank with `<hp:t/>` and its own margins |
/// two blank paragraphs; 2: a blank cell merged over both columns.
fn form() -> String {
    let rows = [
        vec![(p(BLANK), 1, false), (t("글"), 1, false)],
        vec![
            (p(BLANK_T), 1, true),
            (format!("{}{}", p(BLANK), p(BLANK)), 1, false),
        ],
        vec![(p(BLANK), 2, false)],
    ];
    format!("{}{}{}", t("앞"), holder(&table(2, &rows)), t("뒤"))
}

impl Case {
    fn open(source: Vec<u8>) -> Self {
        let root = common::temp_dir("hae-cellobj-");
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        fs::write(root.join("a.png"), PNG).unwrap();
        let path = root.join("case.hwpx");
        fs::write(&path, &source).unwrap();
        let r = exec.call("document.open", json!({"path":path}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        Self {
            exec,
            root,
            source,
            version: 0,
            serial: 0,
        }
    }
    /// A new document whose section continues with `body`.
    fn new(body: &str) -> Self {
        let root = common::temp_dir("hae-cellobj-base-");
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let base = root.join("base.hwpx");
        let params = json!({"path":base,"paragraphs":["owner"]});
        assert!(exec.call("document.create", params, None, false).ok);
        let doc = Document::open(fs::read(&base).unwrap(), &Limits::default()).unwrap();
        let _ = fs::remove_dir_all(&root);
        let entry = &doc.info.sections[0];
        let xml = String::from_utf8(doc.state.get(entry).unwrap().to_vec()).unwrap();
        let next = xml.replace("</hs:sec>", &format!("{body}</hs:sec>"));
        Self::open(repack(&doc, entry, next))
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
    fn ok(&mut self, command: &str, params: Value) -> ResponseEnvelope {
        let r = self.send(command, params, false);
        assert!(r.ok, "{command}: {:?}", r.diagnostics);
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
        text_of(&self.doc())
    }
    fn matches(&mut self, kind: &str) -> Vec<Value> {
        let v = self.read("element.query", json!({"kind":kind}));
        v["matches"].as_array().unwrap().clone()
    }
    fn cell(&mut self, row: usize, col: usize) -> String {
        let table = id(&self.matches("table")[0]);
        let v = self.read(
            "element.query",
            json!({"kind":"cell","table":table,"row":row,"col":col}),
        );
        id(&v["matches"][0])
    }
    fn inside(&mut self, cell: &str) -> Vec<String> {
        let v = self.read("element.query", json!({"kind":"paragraph","ancestor":cell}));
        v["matches"].as_array().unwrap().iter().map(id).collect()
    }
    fn params(&self, command: &str, target: &str, position: &str, width: u32) -> Value {
        let mut v = json!({"target":target,"position":position,"width":width,"height":2000});
        if command == "image.insert" {
            v["path"] = json!(self.root.join("a.png"));
        } else {
            v["script"] = json!("a over b");
        }
        v
    }
    fn refuses(&mut self, command: &str, params: Value, reason: &str) -> hae_diag::Diagnostic {
        let before = self.export();
        for dry in [true, false] {
            let r = self.send(command, params.clone(), dry);
            assert!(!r.ok, "accepted: {command} {params}");
            assert_eq!(
                r.diagnostics[0].reason.as_deref(),
                Some(reason),
                "{:?}",
                r.diagnostics
            );
            assert_eq!(self.export(), before);
            if !dry {
                return r.diagnostics[0].clone();
            }
        }
        unreachable!()
    }
    /// One Undo restores the source bytes, one Redo the edit.
    fn undo_is_exact(&mut self, source: &[u8]) {
        let after = self.export();
        self.ok("history.undo", json!({}));
        assert_eq!(self.export(), source);
        self.ok("history.redo", json!({}));
        assert_eq!(self.export(), after);
    }
}
fn id(v: &Value) -> String {
    v["nodeId"].as_str().unwrap().into()
}
fn text_of(doc: &Document) -> String {
    String::from_utf8(doc.state.get(&doc.info.sections[0]).unwrap().to_vec()).unwrap()
}
fn repack(doc: &Document, entry: &str, xml: String) -> Vec<u8> {
    let mut state = doc.state.clone();
    assert!(state.set(entry, Arc::from(xml.into_bytes())));
    let plan = hae_package::zip_plan(&doc.original, &state).unwrap();
    hae_zip::write(&doc.original, &plan).unwrap()
}
fn object_name(command: &str) -> &'static str {
    if command == "image.insert" {
        "pic"
    } else {
        "equation"
    }
}
fn step(command: &str, params: Value) -> Value {
    json!({"command":command,"params":params})
}

#[test]
fn an_object_goes_into_the_empty_paragraph_of_a_cell() {
    for command in COMMANDS {
        let name = object_name(command);
        // Self-closing run, a run with an empty `hp:t`, and a merged cell.
        for (row, tail) in [(0, "</hp:run>"), (1, "<hp:t/></hp:run>"), (2, "</hp:run>")] {
            let mut c = Case::new(&form());
            let cell = c.cell(row, 0);
            let inside = c.inside(&cell);
            let (paragraphs, cells) = (c.matches("paragraph").len(), c.matches("cell"));
            let r = c.ok(command, c.params(command, &cell, "into", 7000));
            assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
            let report = &r.result.unwrap()["objects"][0];
            assert_eq!(report["position"], "into");
            assert_eq!(report["carrier"], json!(inside[0]));
            let created = report["created"].as_array().unwrap();
            assert_eq!(created.len(), 1, "{created:?}");
            // No paragraph was added and the reused one kept its nodeId.
            assert_eq!(c.inside(&cell), inside);
            assert_eq!(c.matches("paragraph").len(), paragraphs);
            assert_eq!(c.matches("cell").len(), cells.len());
            let xml = c.section();
            assert_eq!(xml.matches(&format!("<hp:{name} ")).count(), 1);
            assert!(xml.contains(&format!("</hp:{name}>{tail}</hp:p></hp:subList>")));
            assert!(xml.contains(&format!(r#"<hp:run charPrIDRef="0"><hp:{name} "#)));
            // The recorded cell and table geometry is untouched, and the whole
            // table and everything after it lost its layout cache.
            assert_eq!(
                xml.matches(r#"height="1000"/><hp:cellMargin"#).count(),
                cells.len()
            );
            assert_eq!(xml.matches("<hp:linesegarray>").count(), 1);
            let source = c.source.clone();
            c.undo_is_exact(&source);
        }
    }
}

#[test]
fn an_object_goes_next_to_a_cell_paragraph() {
    for command in COMMANDS {
        for position in ["before", "after"] {
            let mut c = Case::new(&form());
            let cell = c.cell(0, 1);
            let old = c.inside(&cell);
            let r = c.ok(command, c.params(command, &old[0], position, 8000));
            assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
            let report = &r.result.unwrap()["objects"][0];
            assert!(report.get("carrier").is_none());
            let carrier = id(&report["created"][0]);
            let want = if position == "before" {
                [carrier, old[0].clone()]
            } else {
                [old[0].clone(), carrier]
            };
            assert_eq!(c.inside(&cell), want);
            let doc = c.doc();
            let xml = text_of(&doc);
            assert_eq!(xml.matches("<hp:linesegarray>").count(), 1);
            // The new paragraph is the anchor's tag and run around the object,
            // like a top-level insert.
            let name = object_name(command);
            assert!(xml.contains(&format!(
                r#"<hp:p paraPrIDRef="0" styleIDRef="0" pageBreak="0" columnBreak="0" merged="0"><hp:run charPrIDRef="0"><hp:{name} "#
            )));
            assert!(xml.contains(&format!("</hp:{name}></hp:run></hp:p>")));
            let source = c.source.clone();
            c.undo_is_exact(&source);
        }
    }
}

#[test]
fn a_page_break_shape_of_a_cell_paragraph_is_not_copied() {
    let mut c = Case::new(&form());
    let cell = c.cell(0, 1);
    let para = c.inside(&cell)[0].clone();
    c.ok(
        "paragraph.format",
        json!({"target":para,"pageBreakBefore":true}),
    );
    let before = c.export();
    c.ok(
        "image.insert",
        c.params("image.insert", &para, "after", 7000),
    );
    let xml = c.section();
    assert!(xml.contains(r#"<hp:p paraPrIDRef="0" "#));
    c.undo_is_exact(&before);
}

#[test]
fn a_wide_object_is_kept_and_reported_with_the_width_that_fits() {
    // (row, column, available width, margin source): 9000 or 18000 wide cells,
    // table margins 500 and own margins 1000 a side.
    for (row, col, available, source) in [
        (0, 0, 8000, "table"),
        (1, 0, 7000, "cell"),
        (2, 0, 17000, "table"),
    ] {
        for command in COMMANDS {
            let mut c = Case::new(&form());
            let cell = c.cell(row, col);
            let fits = c.params(command, &cell, "into", available);
            assert!(c.send(command, fits, true).diagnostics.is_empty());
            let r = c.ok(command, c.params(command, &cell, "into", available + 1));
            let [d] = &r.diagnostics[..] else {
                panic!("{:?}", r.diagnostics)
            };
            assert_eq!(d.code.as_str(), "OBJECT_WIDER_THAN_CELL");
            assert_eq!(serde_json::to_value(d).unwrap()["severity"], "warning");
            assert_eq!(d.target.as_deref(), Some(cell.as_str()));
            let detail = d.detail.as_ref().unwrap();
            assert_eq!(detail["availableWidth"], available);
            assert_eq!(detail["width"], available + 1);
            assert_eq!(detail["marginSource"], source);
            let xml = c.section();
            assert!(xml.contains(&format!(r#"<hp:sz width="{}""#, available + 1)));
        }
    }
    // A section paragraph has no cell to compare with.
    let mut c = Case::new(&form());
    let para = id(&c.matches("paragraph")[1]);
    let r = c.ok(
        "image.insert",
        c.params("image.insert", &para, "after", 900_000),
    );
    assert!(r.diagnostics.is_empty());
}

#[test]
fn unsupported_places_are_refused_with_a_precise_reason() {
    let inner = holder(&table(1, &[vec![(p(BLANK), 1, false)]]));
    let framed = |tag: &str| {
        holder(&format!(
            r#"<hp:ctrl><hp:{tag} id="1" applyPageType="BOTH"><hp:subList id="" textDirection="HORIZONTAL" lineWrap="BREAK" vertAlign="TOP" linkListIDRef="0" linkListNextIDRef="0" textWidth="0" textHeight="0" hasTextRef="0" hasNumRef="0">{}{}</hp:subList></hp:{tag}></hp:ctrl>"#,
            t(tag),
            holder(&table(1, &[vec![(p(BLANK), 1, false)]])),
        ))
    };
    let rows = [
        one(t("글")),
        one(format!("{}{}", p(BLANK), p(BLANK))),
        one(format!("{}{inner}", t("바깥"))),
        one(p(r#"<hp:run charPrIDRef="0"><hp:t> </hp:t></hp:run>"#)),
    ];
    let body = format!(
        "{}{}{}",
        holder(&table(2, &rows)),
        framed("header"),
        framed("footNote")
    );
    let mut c = Case::new(&body);
    let doc = Document::open(c.source.clone(), &Limits::default()).unwrap();
    let elsewhere = c.matches("cell");
    let nested: Vec<String> = doc
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Cell)
        .zip(&elsewhere)
        .filter(|(n, _)| {
            let xml = doc.doc_of(n);
            xml.ancestors(n.el).any(|i| xml.el(i).local == "tc")
        })
        .map(|(_, v)| id(v))
        .collect();
    assert_eq!(nested.len(), 1);
    let framed: Vec<String> = elsewhere[elsewhere.len() - 2..].iter().map(id).collect();
    let (full, two, outer, space) = (c.cell(0, 0), c.cell(1, 0), c.cell(2, 0), c.cell(3, 0));
    for command in COMMANDS {
        let into = "cell_single_empty_paragraph_required";
        for (cell, reason) in [
            (&full, into),
            (&two, into),
            (&space, into),
            (&outer, "nested_table"),
            (&nested[0], "nested_cell"),
            (&framed[0], "object_scope_unsupported"),
            (&framed[1], "object_scope_unsupported"),
        ] {
            let d = c.refuses(command, c.params(command, cell, "into", 1000), reason);
            if reason == into {
                assert!(d.message.contains("before"), "{}", d.message);
                let n = if cell == &two { 2 } else { 1 };
                assert_eq!(d.detail.unwrap()["paragraphCount"], n);
            } else {
                let para = c.inside(cell)[0].clone();
                c.refuses(command, c.params(command, &para, "after", 1000), reason);
            }
            // The kinds of target and position belong together.
            c.refuses(
                command,
                c.params(command, cell, "after", 1000),
                "wrong_kind",
            );
        }
        let para = c.inside(&full)[0].clone();
        c.refuses(
            command,
            c.params(command, &para, "into", 1000),
            "wrong_kind",
        );
        for text in ["header", "footNote"] {
            let hit = c
                .matches("paragraph")
                .into_iter()
                .find(|m| m["textPreview"] == text)
                .unwrap();
            let params = c.params(command, &id(&hit), "after", 1000);
            c.refuses(command, params, "object_scope_unsupported");
        }
        let r = c.send(command, c.params(command, &para, "inside", 1000), false);
        assert_eq!(r.diagnostics[0].code.as_str(), "INVALID_REQUEST");
    }
    // A table still needs a section paragraph.
    let para = c.inside(&full)[0].clone();
    let table =
        json!({"target":para,"position":"after","rows":1,"columns":1,"width":5000,"rowHeight":500});
    c.refuses("table.insert", table.clone(), "object_scope_unsupported");
    let mut into = table;
    into["position"] = json!("into");
    let r = c.send("table.insert", into, false);
    assert_eq!(r.diagnostics[0].code.as_str(), "INVALID_REQUEST");
}

#[test]
fn a_batch_fills_the_cells_of_the_table_it_makes() {
    let mut c = Case::new(&t("기준"));
    let anchor = c
        .matches("paragraph")
        .iter()
        .find(|m| m["textPreview"] == "기준")
        .map(id)
        .unwrap();
    let steps = json!([
        step(
            "table.insert",
            json!({"target":anchor,"position":"after","rows":2,"columns":2,"width":20000,"rowHeight":2400}),
        ),
        step(
            "image.insert",
            c.params("image.insert", "$steps[0].cell[0][0]", "into", 9900),
        ),
        step(
            "equation.insert",
            c.params(
                "equation.insert",
                "$steps[0].cell[0][1].paragraph[0]",
                "after",
                5000
            ),
        ),
        // Moves every cell below the first row before they are used again.
        step(
            "table.insertRow",
            json!({"target":"$steps[0].table","index":0}),
        ),
        step(
            "paragraph.insert",
            json!({"target":"$steps[1].carrier","position":"after","text":"사진 설명"}),
        ),
        step(
            "paragraph.insert",
            json!({"target":"$steps[2].carrier","position":"after","text":"수식 설명"}),
        ),
        step(
            "image.fit",
            json!({"target":"$steps[1].picture","mode":"contain"}),
        ),
        step(
            "equation.setScript",
            json!({"target":"$steps[2].equation","script":"c over d"}),
        ),
        // Between two paragraphs, addressed through an in-cell carrier.
        step(
            "image.insert",
            c.params("image.insert", "$steps[1].carrier", "before", 3000),
        ),
        step(
            "equation.insert",
            c.params("equation.insert", "$steps[0].cell[1][1]", "into", 3000),
        ),
    ]);
    let r = c.send("command.batch", json!({"steps":steps}), true);
    assert!(r.ok, "{:?}", r.diagnostics);
    let dry = r.result.unwrap();
    // The dry run names no node that only existed in it.
    assert_eq!(dry["objects"][1]["carrier"], json!("$steps[1].carrier"));
    assert_eq!(dry["objects"][4]["carrier"], Value::Null);
    let shown = serde_json::to_string(&(&dry, &r.diagnostics)).unwrap();
    assert!(!shown.replace(&anchor, "").contains("\"n-"), "{shown}");
    assert_eq!(c.export(), c.source);

    let r = c.ok("command.batch", json!({"steps":steps}));
    let wide = &r.diagnostics[0];
    assert_eq!(wide.code.as_str(), "OBJECT_WIDER_THAN_CELL");
    assert_eq!(wide.detail.as_ref().unwrap()["availableWidth"], 8980);
    let result = r.result.unwrap();
    let carrier = result["objects"][1]["carrier"].as_str().unwrap();
    let used = result["references"].as_array().unwrap();
    let named = used
        .iter()
        .find(|r| r["reference"] == "$steps[1].carrier")
        .unwrap();
    assert_eq!(named["nodeId"], carrier);

    // The inserted row is row 0, so the created rows are now 1 and 2.
    let photo = c.cell(1, 0);
    assert_eq!(c.inside(&photo).len(), 3);
    assert_eq!(c.inside(&photo)[1], carrier);
    let formula = c.cell(1, 1);
    assert_eq!(c.inside(&formula).len(), 3);
    let last = c.cell(2, 1);
    assert_eq!(c.inside(&last).len(), 1);
    let xml = c.section();
    let order: Vec<usize> = ["width=\"3000\"", "사진 설명", "c over d", "수식 설명"]
        .iter()
        .map(|s| xml.find(s).unwrap())
        .collect();
    assert!(order.is_sorted(), "{order:?}");
    let source = c.source.clone();
    c.undo_is_exact(&source);
}

#[test]
fn earlier_and_later_steps_keep_addressing_the_right_nodes() {
    let mut c = Case::new(&form());
    let (blank, full, merged) = (c.cell(0, 0), c.cell(0, 1), c.cell(2, 0));
    let para = c.inside(&full)[0].clone();
    let steps = json!([
        step(
            "text.replace",
            json!({"target":para,"range":{"start":0,"end":1},"text":"본문"}),
        ),
        step(
            "image.insert",
            c.params("image.insert", &para, "before", 7000),
        ),
        step(
            "image.insert",
            c.params("image.insert", &blank, "into", 7000)
        ),
        step(
            "text.replace",
            json!({"target":para,"range":{"start":2,"end":2},"text":" 끝"}),
        ),
        step(
            "cell.setFormat",
            json!({"target":blank,"background":"#D9D9D9","createResources":true})
        ),
        step(
            "equation.insert",
            c.params("equation.insert", &merged, "into", 7000),
        ),
        // The cell is no longer empty for the same batch.
        step(
            "equation.insert",
            c.params("equation.insert", "$steps[2].carrier", "after", 7000),
        ),
    ]);
    c.ok("command.batch", json!({"steps":steps}));
    assert_eq!(c.inside(&full).len(), 2);
    assert_eq!(c.inside(&full)[1], para);
    assert_eq!(c.inside(&blank).len(), 2);
    assert_eq!(c.inside(&merged).len(), 1);
    assert!(c.section().contains("본문 끝"));
    let source = c.source.clone();
    c.undo_is_exact(&source);

    // The second object into the same cell fails, and so does the whole batch.
    let mut c = Case::new(&form());
    let blank = c.cell(0, 0);
    let into = step(
        "image.insert",
        c.params("image.insert", &blank, "into", 7000),
    );
    let d = c.refuses(
        "command.batch",
        json!({"steps":[into, into]}),
        "cell_single_empty_paragraph_required",
    );
    assert_eq!(d.detail.unwrap()["failedStep"], 1);
}

#[test]
fn a_saved_project_keeps_the_ids_of_in_cell_objects() {
    let mut c = Case::new(&form());
    let (blank, full) = (c.cell(0, 0), c.cell(0, 1));
    let para = c.inside(&full)[0].clone();
    c.ok(
        "image.insert",
        c.params("image.insert", &blank, "into", 7000),
    );
    c.ok(
        "equation.insert",
        c.params("equation.insert", &para, "after", 7000),
    );
    let ids = |c: &mut Case| -> Vec<String> {
        ["paragraph", "cell", "picture", "equation"]
            .iter()
            .flat_map(|k| c.matches(k))
            .map(|m| id(&m))
            .collect()
    };
    let (before, bytes) = (ids(&mut c), c.export());
    let path = c.root.join("saved.hwpwork");
    c.read("project.save", json!({"path":path}));
    c.read("document.close", json!({}));
    c.read("document.open", json!({"path":path}));
    assert_eq!(ids(&mut c), before);
    assert_eq!(c.export(), bytes);
}

#[test]
fn forged_candidates_are_refused() {
    let mut c = Case::new(&form());
    let source = Document::open(c.source.clone(), &Limits::default()).unwrap();
    let cells: Vec<&Node> = source
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Cell)
        .collect();
    let address = |n: &Node| (n.entry.clone(), source.doc_of(n).path(n.el));
    let request = |n: &Node, position: &str, width: u32| -> VerifyOperation {
        let (entry, path) = address(n);
        serde_json::from_value(json!({"op":"equation.insert","entry":entry,"path":path,
            "position":position,"script":"a over b","width":width,"height":2000}))
        .unwrap()
    };
    let check = |bytes: &[u8], op: VerifyOperation| {
        verify_archive(&source.original, bytes, &[op], &Limits::default())
    };
    let blank = c.cell(0, 0);
    let params = c.params("equation.insert", &blank, "into", 7000);
    c.ok("equation.insert", params);
    let valid = c.export();
    let report = check(&valid, request(cells[0], "into", 7000)).unwrap();
    assert!(report.cache_removals.values().sum::<usize>() > 0);
    let para = source.children(&cells[0].id).next().unwrap();
    // Another cell, size, position or kind of target.
    for op in [
        request(cells[4], "into", 7000),
        request(cells[0], "into", 7001),
        request(cells[0], "after", 7000),
        request(cells[1], "into", 7000),
        request(cells[3], "into", 7000),
        request(para, "after", 7000),
        request(para, "into", 7000),
    ] {
        assert!(check(&valid, op).is_err());
    }
    // Changes the request does not cover: an extra blank paragraph, a silently
    // resized row, a kept layout cache, a touched neighbour.
    let edited = Document::open(valid, &Limits::default()).unwrap();
    let xml = text_of(&edited);
    let object = xml.find("</hp:equation></hp:run></hp:p>").unwrap();
    let after = object + "</hp:equation></hp:run></hp:p>".len();
    let inside = after - "</hp:p>".len();
    let sz = r#"<hp:cellSz width="9000" height="1000"/>"#;
    for forged in [
        format!("{}{}{}", &xml[..after], p(BLANK), &xml[after..]),
        format!("{}{CACHE}{}", &xml[..inside], &xml[inside..]),
        xml.replacen(sz, &sz.replace("1000", "2000"), 1),
        xml.replace(">글<", ">굴<"),
        xml.replacen("<hp:equation ", "<hp:t/><hp:equation ", 1),
    ] {
        assert_ne!(forged, xml);
        let bytes = repack(&edited, &edited.info.sections[0], forged);
        assert!(check(&bytes, request(cells[0], "into", 7000)).is_err());
    }
    // A new table is never accepted inside a cell.
    let (entry, path) = address(cells[1]);
    let table = serde_json::from_value(json!({"op":"table.insert","entry":entry,"path":path,
        "position":"into","rows":1,"columns":1,"width":5000,"row_height":500}))
    .unwrap();
    assert!(check(&c.export(), table).is_err());
}

/// What `element.query` says of `command` on the node.
fn advertised(c: &mut Case, kind: &str, node: &str, command: &str) -> Value {
    let hit = c.matches(kind).into_iter().find(|m| id(m) == node).unwrap();
    hit["edits"][command].clone()
}

#[test]
fn a_locked_cell_paragraph_locks_the_cell_for_into() {
    let locked = p(BLANK).replacen(r#"id="0""#, r#"id="77""#, 1);
    let mark = r#"<hp:run charPrIDRef="0"><x:mark xmlns:x="urn:x" ref="77"/></hp:run>"#;
    let form = holder(&table(2, &[one(locked), one(p(BLANK))]));
    let mut c = Case::new(&format!("{form}{}", p(mark)));
    let (cell, free) = (c.cell(0, 0), c.cell(1, 0));
    let para = c.inside(&cell)[0].clone();
    let text = advertised(&mut c, "cell", &cell, "cell.setText");
    let reason = text["reason"].as_str().unwrap().to_string();
    assert!(reason.starts_with("opaque_reference:"), "{reason}");
    for command in COMMANDS {
        let edit = advertised(&mut c, "cell", &cell, command);
        assert_eq!(edit["available"], false, "{edit}");
        assert_eq!(edit["reason"], json!(reason));
        assert_eq!(edit["requires"], Value::Null);
        c.refuses(command, c.params(command, &cell, "into", 1000), &reason);
        c.refuses(command, c.params(command, &para, "after", 1000), &reason);
        // Only the referenced paragraph is locked.
        c.ok(command, c.params(command, &free, "into", 1000));
        let source = c.source.clone();
        c.undo_is_exact(&source);
        c.ok("history.undo", json!({}));
    }
}

#[test]
fn a_layout_cache_before_the_run_is_refused_for_into() {
    let start = r#"<hp:p id="0" paraPrIDRef="0" styleIDRef="0">"#;
    let reason = "cell_layout_cache_before_run";
    for cell_body in [
        format!("{start}{CACHE}{BLANK}</hp:p>"),
        format!("{start}{CACHE}{BLANK}{CACHE}</hp:p>"),
    ] {
        let mut c = Case::new(&holder(&table(2, &[one(cell_body)])));
        let cell = c.cell(0, 0);
        let para = c.inside(&cell)[0].clone();
        for command in COMMANDS {
            let edit = advertised(&mut c, "cell", &cell, command);
            assert_eq!(edit["available"], false, "{edit}");
            assert_eq!(edit["reason"], reason);
            let d = c.refuses(command, c.params(command, &cell, "into", 1000), reason);
            assert!(d.message.contains("before"), "{}", d.message);
            // The advice in the message works.
            let edit = advertised(&mut c, "paragraph", &para, command);
            assert_eq!(edit["available"], true, "{edit}");
            c.ok(command, c.params(command, &para, "after", 1000));
            let source = c.source.clone();
            c.undo_is_exact(&source);
            c.ok("history.undo", json!({}));
        }
    }
    // A cache behind the first run stays fine, wherever the other runs are.
    let body = format!("{start}{BLANK}{CACHE}{BLANK}</hp:p>");
    let mut c = Case::new(&holder(&table(2, &[one(body)])));
    let cell = c.cell(0, 0);
    c.ok(
        "image.insert",
        c.params("image.insert", &cell, "into", 1000),
    );
    let source = c.source.clone();
    c.undo_is_exact(&source);
}

#[test]
fn a_first_run_without_a_character_shape_is_no_template() {
    let bare = p(&format!("<hp:run/>{BLANK_T}"));
    let form = holder(&table(2, &[one(bare.clone())]));
    let mut c = Case::new(&format!("{form}{bare}"));
    let source = c.source.clone();
    let cell = c.cell(0, 0);
    let inside = c.inside(&cell)[0].clone();
    let top = id(c.matches("paragraph").last().unwrap());
    let reason = "paragraph_template_unsupported";
    let table_params =
        json!({"target":top,"position":"after","rows":1,"columns":1,"width":5000,"rowHeight":500});
    let edit = advertised(&mut c, "paragraph", &top, "table.insert");
    assert_eq!(edit["reason"], reason, "{edit}");
    c.refuses("table.insert", table_params, reason);
    for command in COMMANDS {
        for para in [&inside, &top] {
            let edit = advertised(&mut c, "paragraph", para, command);
            assert_eq!(edit["available"], false, "{edit}");
            assert_eq!(edit["reason"], reason);
            for position in ["before", "after"] {
                c.refuses(command, c.params(command, para, position, 1000), reason);
            }
        }
        // `into` clones no run, so the cell stays available.
        let edit = advertised(&mut c, "cell", &cell, command);
        assert_eq!(edit["available"], true, "{edit}");
        c.ok(command, c.params(command, &cell, "into", 1000));
        c.undo_is_exact(&source);
        c.ok("history.undo", json!({}));
    }
    // `paragraph.insert` with `formatFrom` does not use the target's run.
    let edit = advertised(&mut c, "paragraph", &inside, "paragraph.insert");
    assert_eq!(edit["available"], true, "{edit}");
    let params = json!({"target":inside,"position":"after","text":"설명","formatFrom":inside});
    c.ok("paragraph.insert", params);
    c.undo_is_exact(&source);
}

/// The documented way out of `OBJECT_WIDER_THAN_CELL`: a dry run warns first;
/// after a real insert only an Undo makes room for the smaller object.
#[test]
fn a_too_wide_object_is_replaced_after_an_undo() {
    for command in COMMANDS {
        let mut c = Case::new(&form());
        let cell = c.cell(0, 0);
        let wide = c.params(command, &cell, "into", 9000);
        let dry = c.send(command, wide.clone(), true);
        let real = c.ok(command, wide);
        for r in [&dry, &real] {
            assert_eq!(r.diagnostics[0].code.as_str(), "OBJECT_WIDER_THAN_CELL");
        }
        let fits = real.diagnostics[0].detail.as_ref().unwrap()["availableWidth"]
            .as_u64()
            .unwrap() as u32;
        let again = c.params(command, &cell, "into", fits);
        c.refuses(
            command,
            again.clone(),
            "cell_single_empty_paragraph_required",
        );
        c.ok("history.undo", json!({}));
        assert!(c.ok(command, again).diagnostics.is_empty());
        let source = c.source.clone();
        c.undo_is_exact(&source);
    }
}

/// In every corpus form, what `edits` says of a cell and its paragraphs is what
/// happens, and one real edit of each kind survives verification and Undo.
#[test]
fn advertising_matches_execution_in_real_forms() {
    let mut dir: Vec<PathBuf> = fs::read_dir("../../tests/fixtures/corpus")
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "hwpx"))
        .collect();
    dir.sort();
    let mut done = [0usize; 4];
    let mut unsaveable = Vec::new();
    for path in dir {
        let mut c = Case::open(fs::read(&path).unwrap());
        // A form with dangling style references cannot be saved at all.
        let target = c.root.join("probe.hwpx");
        let r = c
            .exec
            .call("document.export", json!({"path":target}), None, false);
        if !r.ok {
            unsaveable.push(path.file_name().unwrap().to_owned());
            let cells = c.matches("cell");
            assert!(cells
                .iter()
                .all(|v| v["edits"]["image.insert"]["available"] == false));
            continue;
        }
        let source = c.export();
        let mut seen = std::collections::BTreeMap::<String, usize>::new();
        let mut applied = [false; 2];
        for cell in c.matches("cell") {
            let target = id(&cell);
            let paragraphs = c.read(
                "element.query",
                json!({"kind":"paragraph","ancestor":target,"limit":1}),
            );
            let para = paragraphs["matches"][0].clone();
            for (slot, node, position) in [(0, &cell, "into"), (1, &para, "after")] {
                for command in COMMANDS {
                    let edit = &node["edits"][command];
                    let available = edit["available"].as_bool().unwrap();
                    assert_eq!(
                        edit["requires"],
                        if slot == 0 && available {
                            json!({"position":"into"})
                        } else {
                            Value::Null
                        }
                    );
                    // One cell of each outcome is enough per form.
                    let key = format!("{command}{slot}{}", edit["reason"]);
                    let n = seen.entry(key).or_default();
                    *n += 1;
                    if *n > 1 {
                        continue;
                    }
                    let params = c.params(command, &id(node), position, 1000);
                    let r = c.send(command, params.clone(), true);
                    assert_eq!(r.ok, available, "{path:?} {:?}", r.diagnostics);
                    done[2 + usize::from(available)] += 1;
                    if !available {
                        assert_eq!(
                            r.diagnostics[0].reason.as_deref(),
                            edit["reason"].as_str(),
                            "{path:?} {node}"
                        );
                    } else if !applied[slot] {
                        applied[slot] = true;
                        done[slot] += 1;
                        c.ok(command, params);
                        c.undo_is_exact(&source);
                        c.ok("history.undo", json!({}));
                    }
                }
            }
        }
        assert_eq!(c.export(), source);
    }
    assert_eq!(unsaveable, ["anchor_char_height.hwpx"]);
    // Forms with an empty cell, forms with a cell paragraph, refusals, dry runs.
    assert!(done[0] >= 3 && done[1] >= 5, "{done:?}");
    assert!(done[2] > 0 && done[3] > 10, "{done:?}");
}
