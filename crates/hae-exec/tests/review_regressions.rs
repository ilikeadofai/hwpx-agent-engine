//! Correct edits that reviews and real documents showed being refused. Every case is checked
//! through the real executor, the save verifier and an exact Undo.
mod common;

use hae_diag::Limits;
use hae_exec::{ResponseEnvelope, SessionExecutor};
use hae_model::Document;
use serde_json::{json, Value};
use std::{fs, path::PathBuf, sync::Arc};

struct Case {
    exec: SessionExecutor,
    root: PathBuf,
    source: Vec<u8>,
}
impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn p(shape: u32, inner: &str) -> String {
    format!(
        r#"<hp:p id="0" paraPrIDRef="{shape}" styleIDRef="0" pageBreak="0" columnBreak="0" merged="0">{inner}</hp:p>"#
    )
}
fn run(inner: &str) -> String {
    format!(r#"<hp:run charPrIDRef="0">{inner}</hp:run>"#)
}
fn t(shape: u32, text: &str) -> String {
    p(shape, &run(&format!("<hp:t>{text}</hp:t>")))
}
fn table(cells: &[String]) -> String {
    let mut out = format!(
        r#"<hp:tbl id="7" zOrder="0" numberingType="TABLE" textWrap="TOP_AND_BOTTOM" textFlow="BOTH_SIDES" lock="0" dropcapstyle="None" pageBreak="CELL" repeatHeader="0" rowCnt="{}" colCnt="1" cellSpacing="0" borderFillIDRef="1" noAdjust="0"><hp:sz width="9000" widthRelTo="ABSOLUTE" height="{}" heightRelTo="ABSOLUTE" protect="0"/><hp:pos treatAsChar="1" affectLSpacing="0" flowWithText="1" allowOverlap="0" holdAnchorAndSO="0" vertRelTo="PARA" horzRelTo="PARA" vertAlign="TOP" horzAlign="LEFT" vertOffset="0" horzOffset="0"/><hp:outMargin left="0" right="0" top="0" bottom="0"/><hp:inMargin left="0" right="0" top="0" bottom="0"/>"#,
        cells.len(),
        cells.len() * 1000
    );
    for (row, body) in cells.iter().enumerate() {
        out += &format!(
            r#"<hp:tr><hp:tc name="" header="0" hasMargin="0" protect="0" editable="0" dirty="0" borderFillIDRef="1"><hp:subList id="" textDirection="HORIZONTAL" lineWrap="BREAK" vertAlign="TOP" linkListIDRef="0" linkListNextIDRef="0" textWidth="0" textHeight="0" hasTextRef="0" hasNumRef="0">{body}</hp:subList><hp:cellAddr colAddr="0" rowAddr="{row}"/><hp:cellSpan colSpan="1" rowSpan="1"/><hp:cellSz width="9000" height="1000"/><hp:cellMargin left="0" right="0" top="0" bottom="0"/></hp:tc></hp:tr>"#
        );
    }
    out + "</hp:tbl>"
}

impl Case {
    /// `body` follows the section-owning paragraph. `header` edits header.xml.
    fn new(body: &str, header: impl Fn(String) -> String) -> Self {
        let root = common::temp_dir("hae-review-");
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let base = root.join("base.hwpx");
        let r = exec.call(
            "document.create",
            json!({"path":base,"paragraphs":["owner"]}),
            None,
            false,
        );
        assert!(r.ok, "{:?}", r.diagnostics);
        let doc = Document::open(fs::read(&base).unwrap(), &Limits::default()).unwrap();
        let mut state = doc.state.clone();
        let entry = doc.info.sections[0].clone();
        let xml = String::from_utf8(state.get(&entry).unwrap().to_vec()).unwrap();
        let at = xml.rfind("</hs:sec>").unwrap();
        let next = format!("{}{body}{}", &xml[..at], &xml[at..]);
        assert!(state.set(&entry, Arc::from(next.into_bytes())));
        let name = doc.info.header.clone().unwrap();
        let old = String::from_utf8(state.get(&name).unwrap().to_vec()).unwrap();
        assert!(state.set(&name, Arc::from(header(old).into_bytes())));
        let plan = hae_package::zip_plan(&doc.original, &state).unwrap();
        let source = hae_zip::write(&doc.original, &plan).unwrap();
        let path = root.join("case.hwpx");
        fs::write(&path, &source).unwrap();
        let r = exec.call("document.open", json!({"path":path}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        Self { exec, root, source }
    }
    fn plain(body: &str) -> Self {
        Self::new(body, |h| h)
    }
    fn ids(&mut self, kind: &str) -> Vec<(String, String)> {
        let r = self
            .exec
            .call("element.query", json!({"kind":kind}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        r.result.unwrap()["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m["nodeId"].as_str().unwrap().into(),
                    m["textPreview"].as_str().unwrap_or("").into(),
                )
            })
            .collect()
    }
    fn para(&mut self, prefix: &str) -> String {
        let all = self.ids("paragraph");
        all.iter()
            .find(|(_, text)| text.starts_with(prefix))
            .unwrap_or_else(|| panic!("{prefix:?} in {all:?}"))
            .0
            .clone()
    }
    fn call(&mut self, command: &str, params: Value) -> ResponseEnvelope {
        self.exec.call(command, params, Some(0), false)
    }
    /// The edit succeeds, saves, and one Undo restores the exact source bytes.
    fn accepts(mut self, command: &str, params: Value) -> String {
        let r = self.call(command, params);
        assert!(r.ok, "{command}: {:?}", r.diagnostics);
        let out = self.root.join("edited.hwpx");
        let r = self
            .exec
            .call("document.export", json!({"path":out}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        let doc = Document::open(fs::read(&out).unwrap(), &Limits::default()).unwrap();
        let entry = doc.info.sections[0].clone();
        let xml = String::from_utf8(doc.state.get(&entry).unwrap().to_vec()).unwrap();
        let r = self.exec.call("history.undo", json!({}), Some(1), false);
        assert!(r.ok, "{:?}", r.diagnostics);
        let out = self.root.join("undone.hwpx");
        let r = self
            .exec
            .call("document.export", json!({"path":out}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        assert_eq!(fs::read(out).unwrap(), self.source);
        xml
    }
}

fn step(command: &str, params: Value) -> Value {
    json!({"command":command,"params":params})
}
const TAB: &str = r#"<hp:tab width="100" leader="3" type="2"/>"#;

#[test]
fn a_tab_can_be_typed_before_a_table_or_note_in_the_same_paragraph() {
    let note = format!(
        r#"<hp:ctrl><hp:footNote number="1" instId="5"><hp:subList id="" textDirection="HORIZONTAL" lineWrap="BREAK" vertAlign="TOP">{}</hp:subList></hp:footNote></hp:ctrl>"#,
        t(0, "note")
    );
    for object in [note, table(&[t(0, "cell")])] {
        let mut c = Case::plain(&p(0, &run(&format!("<hp:t>A{TAB}body</hp:t>{object}"))));
        let id = c.para("A");
        let xml = c.accepts(
            "text.replace",
            json!({"target":id,"range":{"start":2,"end":4},"text":"x\ty"}),
        );
        assert!(xml.contains(&format!("A{TAB}x{TAB}ydy")), "{xml}");
    }
}

#[test]
fn a_range_inside_a_text_piece_uses_the_nearest_tab_on_both_sides() {
    let far = r#"<hp:tab width="999" leader="0" type="1"/>"#;
    let mut c = Case::plain(&p(0, &run(&format!("<hp:t>{TAB}AAAAAAAAAA{far}</hp:t>"))));
    let id = c.ids("paragraph").last().unwrap().0.clone();
    let xml = c.accepts(
        "text.replace",
        json!({"target":id,"range":{"start":9,"end":11},"text":"x\ty"}),
    );
    assert!(xml.contains(&format!("AAAAAAAAx{far}y{far}")), "{xml}");
}

#[test]
fn a_batch_uses_the_header_it_already_extended_for_tab_donors() {
    let body = format!(
        "{}{}",
        p(0, &run(&format!("<hp:t>A{TAB}</hp:t>"))),
        t(0, "plain")
    );
    for second in ["text.replace", "paragraph.insert"] {
        let mut c = Case::plain(&body);
        let id = c.para("plain");
        let edit = if second == "text.replace" {
            json!({"target":id,"range":{"start":0,"end":1},"text":"a\tb"})
        } else {
            json!({"target":id,"position":"after","text":"a\tb"})
        };
        c.accepts(
            "command.batch",
            json!({"steps":[
                step("paragraph.format", json!({"target":id,"alignment":"RIGHT"})),
                step(second, edit)
            ]}),
        );
    }
}

#[test]
fn a_batch_can_edit_a_cell_and_then_insert_above_its_table() {
    let body = format!("{}{}", t(0, "ANCH"), p(0, &run(&table(&[t(0, "INCELL")]))));
    for first in ["text.replace", "paragraph.insert"] {
        let mut c = Case::plain(&body);
        let (cell, anchor) = (c.para("INCELL"), c.para("ANCH"));
        let edit = if first == "text.replace" {
            json!({"target":cell,"range":{"start":0,"end":1},"text":"w"})
        } else {
            json!({"target":cell,"position":"after","text":"w"})
        };
        c.accepts(
            "command.batch",
            json!({"steps":[
                step(first, edit),
                step("paragraph.insert", json!({"target":anchor,"position":"after","text":"q"}))
            ]}),
        );
    }
}

#[test]
fn resized_cells_accept_escaped_text() {
    let mut c = Case::plain(&p(0, &run(&table(&[t(0, "x")]))));
    let cell = c.ids("cell")[0].0.clone();
    let xml = c.accepts(
        "cell.setText",
        json!({"target":cell,"paragraphs":["p < 0.05","<A> & ]]>"],"allowParagraphCountChange":true}),
    );
    assert!(xml.contains("p &lt; 0.05"), "{xml}");
}

#[test]
fn a_batch_can_shrink_several_cells_of_one_table() {
    let two = format!("{}{}", t(0, "one"), t(0, "two"));
    let mut c = Case::plain(&p(0, &run(&table(&[two.clone(), two]))));
    let cells = c.ids("cell");
    let shrink = |id: &str| {
        step(
            "cell.setText",
            json!({"target":id,"paragraphs":["v"],"allowParagraphCountChange":true}),
        )
    };
    c.accepts(
        "command.batch",
        json!({"steps":[shrink(&cells[0].0), shrink(&cells[1].0)]}),
    );
}

#[test]
fn a_later_insert_may_shift_the_resized_cell() {
    let mut c = Case::plain(&p(
        0,
        &run(&format!(
            "{}{}<hp:t/>",
            table(&[t(0, "a")]),
            table(&[t(0, "b")]).replace("id=\"7\"", "id=\"8\"")
        )),
    ));
    let cell = c.ids("cell")[1].0.clone();
    let carrier = c
        .ids("paragraph")
        .into_iter()
        .find(|(_, s)| s.starts_with("\u{fffc}\u{fffc}") && !s.contains("owner"))
        .unwrap()
        .0;
    c.accepts(
        "command.batch",
        json!({"steps":[
            step("cell.setText", json!({"target":cell,"paragraphs":["x","y"],"allowParagraphCountChange":true})),
            step("text.replace", json!({"target":carrier,"insertAt":{"control":0,"placement":"before"},"text":"앞"}))
        ]}),
    );
}

#[test]
fn advertised_edge_and_foreign_neighbour_insertions_execute() {
    let mut c = Case::plain(&p(
        0,
        &run(&format!(
            "<hp:ctrl><hp:colPr id=\"\" type=\"NEWSPAPER\" layout=\"LEFT\" colCount=\"1\" sameSz=\"1\" sameGap=\"0\"/></hp:ctrl><hp:t>{TAB}</hp:t>"
        )),
    ));
    let id = c.ids("paragraph").last().unwrap().0.clone();
    c.accepts(
        "text.replace",
        json!({"target":id,"range":{"start":0,"end":0},"text":"X"}),
    );
    let foreign = p(0, &run("<hp:t>c</hp:t><x:obj xmlns:x=\"urn:x\"/>"));
    for placement in ["before", "after"] {
        let mut c = Case::plain(&p(
            0,
            &run(&format!(
                "<hp:t>A</hp:t>{}<hp:t>B</hp:t>",
                table(std::slice::from_ref(&foreign))
            )),
        ));
        let id = c.para("A");
        c.accepts(
            "text.replace",
            json!({"target":id,"insertAt":{"control":0,"placement":placement},"text":"X"}),
        );
    }
}

#[test]
fn inserts_stay_available_when_the_break_free_shape_cannot_be_added() {
    // Every shape breaks the page and the header count is inconsistent, so no
    // shape can be added; the insert keeps the copied shape as before.
    let mut c = Case::new(&t(0, "anchor"), |h| {
        let h = h.replace("pageBreakBefore=\"0\"", "pageBreakBefore=\"1\"");
        let i = h.find("<hh:paraProperties itemCnt=\"").unwrap() + 28;
        let j = i + h[i..].find('"').unwrap();
        format!("{}77{}", &h[..i], &h[j..])
    });
    let id = c.para("anchor");
    c.accepts(
        "paragraph.insert",
        json!({"target":id,"position":"after","text":"x"}),
    );
}

/// Hancom writes 4294967295 as "no id" and leaves picture references empty.
#[test]
fn objects_can_be_added_to_a_document_with_no_id_markers_and_empty_images() {
    let body = t(0, "anchor").replace(r#"<hp:p id="0""#, r#"<hp:p id="4294967295""#)
        + &p(
            0,
            &run(
                r#"<hp:rect id="4294967295"><hc:fillBrush><hc:imgBrush mode="TILE"><hc:img binaryItemIDRef="" bright="0" contrast="0" effect="REAL_PIC" alpha="0"/></hc:imgBrush></hc:fillBrush></hp:rect>"#,
            ),
        );
    let picture = include_bytes!("../../../tests/fixtures/editing/inputs/ok.png");
    for command in ["table.insert", "image.insert", "equation.insert"] {
        let mut c = Case::plain(&body);
        let path = c.root.join("p.png");
        fs::write(&path, picture).unwrap();
        let id = c.para("anchor");
        let mut params = match command {
            "table.insert" => json!({"rows":1,"columns":2,"width":9000,"rowHeight":1000}),
            "image.insert" => json!({"path":path,"width":900,"height":900}),
            _ => json!({"script":"a","width":900,"height":900}),
        };
        params["target"] = json!(id);
        params["position"] = json!("after");
        c.accepts(command, params);
    }
}

// Found by the random and hostile runs before 1.0 (random_sequences.rs,
// hostile_inputs.rs), cut down to one request each.

/// Open a tracked fixture without changing it.
fn fixture(rel: &str) -> Case {
    let source = fs::read(common::fixture(rel)).unwrap();
    let root = common::temp_dir("hae-review-");
    let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
    let path = root.join("case.hwpx");
    fs::write(&path, &source).unwrap();
    let r = exec.call("document.open", json!({"path":path}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    Case { exec, root, source }
}
impl Case {
    fn nodes(&mut self, kind: &str) -> Vec<Value> {
        let r = self
            .exec
            .call("element.query", json!({"kind":kind}), None, false);
        r.result.unwrap()["matches"].as_array().unwrap().clone()
    }
    fn refuses(&mut self, command: &str, params: Value, code: &str, reason: &str) {
        let r = self.call(command, params);
        assert!(!r.ok, "{command} was accepted");
        let d = serde_json::to_value(&r.diagnostics[0]).unwrap();
        assert_eq!((&d["code"], &d["reason"]), (&json!(code), &json!(reason)));
        assert_eq!(self.exec.current_revision(), Some(0));
    }
}

#[test]
fn one_batch_may_replace_the_same_picture_twice() {
    let mut c = fixture("tests/fixtures/editing/shared_media.hwpx");
    for name in ["ok.png", "ok.jpg"] {
        let from = common::fixture("tests/fixtures/editing/inputs").join(name);
        fs::copy(from, c.root.join(name)).unwrap();
    }
    let id = c.nodes("picture")[0]["nodeId"].clone();
    let steps: Vec<Value> = ["ok.jpg", "ok.png", "ok.jpg"]
        .map(|name| {
            step(
                "image.replace",
                json!({"target":id,"imagePath":c.root.join(name)}),
            )
        })
        .to_vec();
    let xml = c.accepts("command.batch", json!({"steps":steps}));
    assert!(xml.contains("hae-image-3"), "the last replacement wins");
}

#[test]
fn a_table_is_offered_only_when_the_header_can_style_it() {
    let mut c = fixture("tests/fixtures/editing/para_format.hwpx");
    let p = c.nodes("paragraph")[1].clone();
    let edit = &p["edits"]["table.insert"];
    assert_eq!(edit["available"], false);
    assert_eq!(edit["reason"], "table_style_resource_unavailable");
    c.refuses(
        "table.insert",
        json!({"target":p["nodeId"],"position":"after","rows":1,"columns":1,"width":900,"rowHeight":900}),
        "UNSUPPORTED",
        "table_style_resource_unavailable",
    );
}

#[test]
fn a_cell_without_the_margin_flag_uses_the_margins_of_the_table() {
    let cells = [t(0, "a"), t(0, "b")];
    let plain = p(0, &run(&table(&cells)));
    let mut c = Case::plain(&plain.replace(r#" hasMargin="0""#, ""));
    let id = c.ids("cell")[0].0.clone();
    let xml = c.accepts("cell.setSize", json!({"target":id,"height":1500}));
    assert!(xml.contains(r#"<hp:cellSz width="9000" height="1500"/>"#));

    // Without the table's margins there is nothing to check a size against.
    let at = plain.find("<hp:inMargin").unwrap();
    let end = at + plain[at..].find("/>").unwrap() + 2;
    let mut c = Case::plain(&format!("{}{}", &plain[..at], &plain[end..]));
    let edits = c.nodes("table")[0]["edits"].clone();
    for command in ["table.setColumnWidths", "table.setRowHeights"] {
        assert_eq!(edits[command]["reason"], "table_geometry_unsupported");
    }
    let edits = c.nodes("cell")[0]["edits"].clone();
    assert_eq!(edits["cell.setSize"]["available"], false);
}

#[test]
fn an_uneven_table_names_the_axis_a_cell_can_change() {
    let cells = [t(0, "a"), t(0, "b")];
    let plain = p(0, &run(&table(&cells)));
    let mut c = Case::plain(&plain);
    let edits = c.nodes("cell")[0]["edits"].clone();
    assert!(edits["cell.setSize"]["modes"].is_null());

    // The second cell is wider than the table.
    let at = plain.rfind(r#"<hp:cellSz width="9000""#).unwrap();
    let uneven = format!(
        "{}{}",
        &plain[..at],
        plain[at..].replacen("9000", "9500", 1)
    );
    let mut c = Case::plain(&uneven);
    let cell = c.nodes("cell")[0].clone();
    let id = &cell["nodeId"];
    assert_eq!(cell["edits"]["cell.setSize"]["modes"], json!(["height"]));
    c.refuses(
        "cell.setSize",
        json!({"target":id,"width":5000}),
        "UNSUPPORTED",
        "table_geometry_unsupported",
    );
    c.accepts("cell.setSize", json!({"target":id,"height":1500}));
}

#[test]
fn rows_the_planner_cannot_address_are_not_offered() {
    let cells = [t(0, "a"), t(0, "b")];
    let plain = p(0, &run(&table(&cells)));
    // One row whose cells are stored right to left.
    let swapped = plain
        .replace(r#"rowCnt="2" colCnt="1""#, r#"rowCnt="1" colCnt="2""#)
        .replace("</hp:tr><hp:tr>", "")
        .replace(r#"colAddr="0" rowAddr="0""#, r#"colAddr="1" rowAddr="0""#)
        .replace(r#"colAddr="0" rowAddr="1""#, r#"colAddr="0" rowAddr="0""#)
        .replace(r#"<hp:sz width="9000""#, r#"<hp:sz width="18000""#);
    let mut c = Case::plain(&swapped);
    let table = c.nodes("table")[0].clone();
    assert_eq!(table["edits"]["table.setColumnWidths"]["available"], true);
    for command in ["table.insertRow", "table.insertColumn"] {
        assert_eq!(
            table["edits"][command]["reason"], "table_geometry_unsupported",
            "{command}"
        );
        c.refuses(
            command,
            json!({"target":table["nodeId"],"index":0}),
            "UNSUPPORTED",
            "table_geometry_unsupported",
        );
    }
}

#[test]
fn a_line_far_outside_the_table_is_refused() {
    let mut c = Case::plain(&p(0, &run(&table(&[t(0, "a"), t(0, "b")]))));
    let id = c.ids("table")[0].0.clone();
    for command in [
        "table.insertRow",
        "table.insertColumn",
        "table.deleteRow",
        "table.deleteColumn",
    ] {
        c.refuses(
            command,
            json!({"target":id,"index":u64::MAX}),
            "INVALID_ARGUMENT",
            "index_out_of_range",
        );
    }
}

#[test]
fn an_edit_that_cannot_be_saved_gives_the_advertised_reason() {
    let mut c = fixture("tests/fixtures/editing/nested_table.hwpx");
    let blocked = |n: &Value| n["edits"]["cell.setText"]["reason"] == "nested_cell";
    let cell = c.nodes("cell").into_iter().find(blocked).unwrap();
    c.refuses(
        "cell.setText",
        json!({"target":cell["nodeId"],"text":"새 글"}),
        "UNSUPPORTED",
        "nested_cell",
    );

    let mut c = fixture("tests/fixtures/corpus/irb-sample.hwpx");
    let reason = "verify_no_top_level_paragraph";
    let blocked = |n: &Value| n["edits"]["text.replace"]["reason"] == reason;
    let para = c.nodes("paragraph").into_iter().find(blocked).unwrap();
    c.refuses(
        "text.replace",
        json!({"target":para["nodeId"],"range":{"start":0,"end":0},"text":"글"}),
        "UNSUPPORTED",
        reason,
    );

    // A section command has no target; the whole document is unsaveable.
    let mut c = fixture("tests/fixtures/corpus/anchor_char_height.hwpx");
    c.refuses(
        "section.setPage",
        json!({"margins":{"left":4321}}),
        "UNSUPPORTED",
        "verify_invalid_references",
    );
}

#[test]
fn a_cell_without_the_margin_flag_accepts_its_own_margins() {
    let plain = p(0, &run(&table(&[t(0, "a"), t(0, "b")])));
    let mut c = Case::plain(&plain.replace(r#" hasMargin="0""#, ""));
    let cell = c.nodes("cell")[0].clone();
    assert_eq!(cell["edits"]["cell.setFormat"]["available"], true);
    let xml = c.accepts(
        "cell.setFormat",
        json!({"target":cell["nodeId"],"cellMargin":{"left":100,"right":100,"top":10,"bottom":10}}),
    );
    // Only the edited cell gets the flag, once.
    assert_eq!(xml.matches("hasMargin").count(), 1, "{xml}");
    assert!(xml.contains(
        r#"<hp:tc name="" header="0" protect="0" editable="0" dirty="0" borderFillIDRef="1" hasMargin="1">"#
    ));
    assert!(xml.contains(r#"<hp:cellMargin left="100" right="100" top="10" bottom="10"/>"#));
}

#[test]
fn a_batch_may_delete_nothing_around_a_kept_control() {
    let mut c = Case::plain(&p(0, &run(&format!("<hp:t>{TAB}</hp:t>"))));
    let id = c.ids("paragraph").last().unwrap().0.clone();
    let xml = c.accepts(
        "command.batch",
        json!({"steps":[
            step("text.replace", json!({"target":id,"range":{"start":0,"end":1},"text":"","controls":"preserve"})),
            step("paragraph.format", json!({"target":id,"alignment":"RIGHT"}))
        ]}),
    );
    assert!(xml.contains(&format!("<hp:t>{TAB}</hp:t>")), "{xml}");
}

#[test]
fn an_object_named_by_unknown_markup_closes_the_paragraph_that_holds_it() {
    let named = format!(
        "{}{}",
        t(0, "free"),
        p(
            0,
            &run(&format!(
                "<hp:t>held</hp:t>{}",
                table(&[t(0, "a"), t(0, "b")])
            ))
        )
    )
    .replacen("<hp:p ", r#"<hp:p xmlns:x="urn:x" x:about="7 8" "#, 1)
    .replace(r#"id="0""#, "");
    let reason = "verify_opaque_reference";
    let mut c = Case::plain(&named);
    let held = c.para("held");
    let cell = c.nodes("cell")[0].clone();
    let all = c.nodes("paragraph");
    let node = all.iter().find(|n| n["nodeId"] == held).unwrap();
    for edits in [&node["edits"], &cell["edits"]] {
        for (command, edit) in edits.as_object().unwrap() {
            assert_eq!(edit["available"], false, "{command}");
        }
    }
    // A reason of the command itself, like `paragraph_holds_table`, goes first.
    for command in ["text.replace", "paragraph.format", "table.insert"] {
        assert_eq!(node["edits"][command]["reason"], reason, "{command}");
    }
    for command in ["cell.setText", "cell.setFormat", "cell.setSize"] {
        assert_eq!(cell["edits"][command]["reason"], reason, "{command}");
    }
    assert_eq!(node["textSpans"], json!([]));
    c.refuses(
        "text.replace",
        json!({"target":held,"range":{"start":0,"end":1},"text":"글"}),
        "UNSUPPORTED",
        reason,
    );
    c.refuses(
        "cell.setFormat",
        json!({"target":cell["nodeId"],"verticalAlign":"BOTTOM"}),
        "UNSUPPORTED",
        reason,
    );
    // The reference says nothing about the other paragraphs.
    let free = c.para("free");
    c.accepts(
        "text.replace",
        json!({"target":free,"range":{"start":0,"end":1},"text":"글"}),
    );
}

#[test]
fn a_cell_named_by_unknown_markup_closes_the_size_of_its_neighbours() {
    // Only the paragraph of the second cell is named.
    let second = t(0, "b").replace(r#"id="0""#, r#"id="55""#);
    let body = p(0, &run(&table(&[t(0, "a"), second]))).replacen(
        "<hp:p ",
        r#"<hp:p xmlns:x="urn:x" x:about="55" "#,
        1,
    );
    let mut c = Case::plain(&body);
    let cell = c.nodes("cell")[0].clone();
    for command in ["cell.setFormat", "cell.setSize"] {
        assert_eq!(cell["edits"][command]["reason"], "verify_opaque_reference");
    }
    assert_eq!(cell["edits"]["cell.setText"]["available"], true);
    c.refuses(
        "cell.setSize",
        json!({"target":cell["nodeId"],"width":8000}),
        "UNSUPPORTED",
        "verify_opaque_reference",
    );
    c.accepts("cell.setText", json!({"target":cell["nodeId"],"text":"새"}));
}
