//! `$steps[N].<selector>`: a batch edits the nodes its own earlier steps made,
//! through the real executor, the save verifier and an exact Undo.
mod common;

use hae_diag::Limits;
use hae_exec::{ResponseEnvelope, SessionExecutor};
use hae_model::{Document, Kind};
use hae_verify::{verify_archive, VerifyOperation};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, sync::Arc};

const PNG: &[u8] = include_bytes!("../../../tests/fixtures/editing/inputs/ok.png");
const JPG: &[u8] = include_bytes!("../../../tests/fixtures/editing/inputs/ok.jpg");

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
impl Case {
    fn new() -> Self {
        let root = common::temp_dir("hae-refs-");
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let source = root.join("source.hwpx");
        for (command, params) in [
            (
                "document.create",
                json!({"path":source,"paragraphs":["owner","anchor","second","last"]}),
            ),
            ("document.open", json!({"path":source})),
        ] {
            let r = exec.call(command, params, None, false);
            assert!(r.ok, "{:?}", r.diagnostics);
        }
        fs::write(root.join("a.png"), PNG).unwrap();
        fs::write(root.join("b.jpg"), JPG).unwrap();
        Self {
            exec,
            root,
            version: 0,
            serial: 0,
        }
    }
    /// Reopen the same document with a `Preview/PrvText.txt`.
    fn with_preview(text: &str) -> Self {
        let mut c = Self::new();
        let doc = c.doc();
        let mut state = doc.state.clone();
        state.add("Preview/PrvText.txt".into(), Arc::from(text.as_bytes()), 8);
        let plan = hae_package::zip_plan(&doc.original, &state).unwrap();
        let path = c.root.join("preview.hwpx");
        fs::write(&path, hae_zip::write(&doc.original, &plan).unwrap()).unwrap();
        c.read("document.close", json!({}));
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
        if r.ok && !dry && r.result.as_ref().unwrap()["outcome"] == "applied" {
            self.version += 1;
        }
        r
    }
    fn batch(&mut self, steps: &[Value]) -> Value {
        let r = self.send("command.batch", json!({"steps":steps}), false);
        assert!(r.ok, "{:?}", r.diagnostics);
        r.result.unwrap()
    }
    /// The batch is refused with `reason`, and nothing at all changed.
    fn refuses(&mut self, steps: &[Value], reason: &str) -> String {
        let before = self.export();
        for dry in [true, false] {
            let r = self.send("command.batch", json!({"steps":steps}), dry);
            assert!(!r.ok, "accepted: {steps:?}");
            let d = &r.diagnostics[0];
            assert_eq!(d.reason.as_deref(), Some(reason), "{d:?}");
            assert!(d.detail.as_ref().unwrap()["failedStep"].is_u64(), "{d:?}");
            assert!(!serde_json::to_string(d).unwrap().contains("n-"), "{d:?}");
            if !dry {
                assert_eq!(self.export(), before);
                assert_eq!(self.exec.current_revision(), Some(self.version));
                return d.message.clone();
            }
        }
        unreachable!()
    }
    fn matches(&mut self, kind: &str) -> Vec<(String, String)> {
        self.read("element.query", json!({"kind":kind}))["matches"]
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
    fn para(&mut self, text: &str) -> String {
        let all = self.matches("paragraph");
        all.iter()
            .find(|(_, t)| t == text)
            .unwrap_or_else(|| panic!("{text:?} in {all:?}"))
            .0
            .clone()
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
        let doc = self.doc();
        String::from_utf8(doc.state.get(&doc.info.sections[0]).unwrap().to_vec()).unwrap()
    }
    /// Run the batch, then prove one Undo and one Redo are byte-exact.
    fn round_trip(&mut self, steps: &[Value]) -> Value {
        let before = self.export();
        let result = self.batch(steps);
        let after = self.export();
        assert_ne!(before, after);
        for (command, want) in [("history.undo", &before), ("history.redo", &after)] {
            let r = self.send(command, json!({}), false);
            assert!(r.ok, "{:?}", r.diagnostics);
            self.version = self.exec.current_revision().unwrap();
            assert_eq!(&self.export(), want, "{command}");
        }
        result
    }
}
fn table(target: &str) -> Value {
    step(
        "table.insert",
        json!({"target":target,"position":"after","rows":2,"columns":3,
        "width":30000,"rowHeight":2400,"cells":[["A","B","C"],["d","e","f"]]}),
    )
}
fn picture(c: &Case, target: &str) -> Value {
    step(
        "image.insert",
        json!({"target":target,"position":"after","path":c.root.join("a.png"),
        "width":18000,"height":9000}),
    )
}
fn equation(target: &str) -> Value {
    step(
        "equation.insert",
        json!({"target":target,"position":"after","script":"a over b","width":12000,"height":2400}),
    )
}
fn paragraphs(target: &str, count: usize) -> Value {
    step(
        "paragraph.insert",
        json!({"target":target,"position":"after","text":"새 문단","count":count}),
    )
}

#[test]
fn a_table_is_inserted_formatted_and_followed_in_one_batch() {
    let mut c = Case::new();
    let anchor = c.para("anchor");
    let result = c.round_trip(&[
        table(&anchor),
        step(
            "cell.setFormat",
            json!({"target":"$steps[0].cell[0][1]","background":"#D9D9D9","createResources":true}),
        ),
        step(
            "cell.setFormat",
            json!({"target":"$steps[0].cell[0][2]","background":"#D9D9D9","createResources":true}),
        ),
        step(
            "cell.setText",
            json!({"target":"$steps[0].cell[1][2]","text":"채움"}),
        ),
        step(
            "text.format",
            json!({"target":"$steps[0].cell[0][0].paragraph[0]","range":{"start":0,"end":1},
            "props":{"bold":true}}),
        ),
        step(
            "paragraph.insert",
            json!({"target":"$steps[0].carrier","position":"after","text":"표 설명"}),
        ),
    ]);
    // The report maps every reference to the node it stood for.
    let created = result["objects"][0]["created"].as_array().unwrap().clone();
    let id = |row: u64, col: u64| {
        created
            .iter()
            .find(|n| n["row"] == row && n["col"] == col)
            .unwrap()["nodeId"]
            .clone()
    };
    let refs = result["references"].as_array().unwrap();
    assert_eq!(refs.len(), 5);
    assert_eq!(
        refs[0],
        json!({"step":1,"reference":"$steps[0].cell[0][1]","nodeId":id(0, 1)})
    );
    assert_eq!(refs[2]["nodeId"], id(1, 2));
    assert_eq!(refs[4]["nodeId"], created[0]["nodeId"]);
    // One new border definition serves both cells.
    let added = result["resourceChanges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["kind"] == "borderFill" && r["action"] == "added")
        .count();
    assert_eq!(added, 1, "{result}");
    let cells: Vec<String> = c.matches("cell").into_iter().map(|m| m.1).collect();
    assert_eq!(cells, ["A", "B", "C", "d", "e", "채움"]);
    let doc = c.doc();
    let of = |row, col| {
        let n = doc
            .nodes
            .iter()
            .find(|n| {
                n.kind == Kind::Cell
                    && doc
                        .cell_addr(n)
                        .is_some_and(|a| (a.row, a.col) == (row, col))
            })
            .unwrap();
        doc.doc_of(n).el(n.el).attr_value("borderFillIDRef")
    };
    assert_eq!(of(0, 1), of(0, 2));
    assert_ne!(of(0, 0), of(0, 1));
    let xml = c.section();
    let (t, note, second) = (
        xml.find("<hp:tbl").unwrap(),
        xml.find("표 설명").unwrap(),
        xml.find("second").unwrap(),
    );
    assert!(t < note && note < second);
}

#[test]
fn the_same_batch_equals_separate_commands() {
    let anchor_steps = |anchor: &str| {
        vec![
            table(anchor),
            step(
                "cell.setText",
                json!({"target":"$steps[0].cell[1][1]","text":"x"}),
            ),
            step(
                "table.insertRow",
                json!({"target":"$steps[0].table","index":1}),
            ),
            step(
                "table.setColumnWidths",
                json!({"target":"$steps[0].table","widths":[8000,12000,10000]}),
            ),
            step(
                "cell.setSize",
                json!({"target":"$steps[0].cell[0][0]","height":3000}),
            ),
        ]
    };
    let mut one = Case::new();
    let anchor = one.para("anchor");
    one.batch(&anchor_steps(&anchor));

    let mut many = Case::new();
    let anchor = many.para("anchor");
    let mut ids = Value::Null;
    for s in anchor_steps(&anchor) {
        let mut params = s["params"].clone();
        let created = |f: &dyn Fn(&Value) -> bool| {
            ids.as_array().unwrap().iter().find(|n| f(n)).unwrap()["nodeId"].clone()
        };
        match params["target"].as_str().unwrap() {
            "$steps[0].table" => params["target"] = created(&|n| n["kind"] == "table"),
            "$steps[0].cell[1][1]" => {
                params["target"] = created(&|n| n["row"] == 1 && n["col"] == 1)
            }
            "$steps[0].cell[0][0]" => {
                params["target"] = created(&|n| n["row"] == 0 && n["col"] == 0)
            }
            _ => {}
        }
        let r = many.send(s["command"].as_str().unwrap(), params, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        let result = r.result.unwrap();
        if ids.is_null() {
            ids = result["objects"][0]["created"].clone();
        }
    }
    assert_eq!(one.section(), many.section());
}

#[test]
fn one_of_several_new_paragraphs_is_formatted() {
    let mut c = Case::new();
    let anchor = c.para("anchor");
    let result = c.round_trip(&[
        paragraphs(&anchor, 3),
        step(
            "paragraph.format",
            json!({"target":"$steps[0].paragraph[1]","alignment":"RIGHT"}),
        ),
        step(
            "text.replace",
            json!({"target":"$steps[0].paragraph[2]","range":{"start":0,"end":4},"text":"셋째"}),
        ),
    ]);
    let created = &result["paragraph"][0]["created"];
    assert_eq!(result["references"][0]["nodeId"], created[1]["nodeId"]);
    let doc = c.doc();
    let shape = |text: &str| -> Vec<String> {
        doc.nodes
            .iter()
            .filter(|n| n.kind == Kind::Paragraph)
            .filter(|n| doc.para_text(n).is_ok_and(|p| p.text == text))
            .map(|n| {
                doc.doc_of(n)
                    .el(n.el)
                    .attr_value("paraPrIDRef")
                    .unwrap()
                    .to_string()
            })
            .collect()
    };
    let new = shape("새 문단");
    assert_eq!(new.len(), 2);
    assert_ne!(new[0], new[1], "only paragraph[1] changed");
    assert_eq!(shape("셋째"), [new[0].clone()]);
}

#[test]
fn objects_can_be_edited_right_after_their_insertion() {
    let mut c = Case::new();
    let anchor = c.para("anchor");
    c.round_trip(&[
        equation(&anchor),
        step(
            "equation.setProperties",
            json!({"target":"$steps[0].equation","props":{"textColor":"#FF0000"}}),
        ),
        step(
            "equation.setScript",
            json!({"target":"$steps[0].equation","script":"c over d"}),
        ),
        picture(&c, "$steps[0].carrier"),
        step(
            "image.fit",
            json!({"target":"$steps[3].picture","mode":"contain"}),
        ),
        step(
            "text.replace",
            json!({"target":"$steps[3].carrier","range":{"start":0,"end":0},"text":"그림 옆 글"}),
        ),
    ]);
    let xml = c.section();
    assert!(xml.contains("#FF0000") && xml.contains("c over d"));
    assert!(xml.contains("그림 옆 글"));
    assert!(xml.find("<hp:equation").unwrap() < xml.find("<hp:pic").unwrap());
}

#[test]
fn a_new_picture_can_be_replaced_and_then_moved() {
    let mut c = Case::new();
    let (owner, anchor) = (c.para("owner"), c.para("anchor"));
    c.round_trip(&[
        picture(&c, &anchor),
        step(
            "image.replace",
            json!({"target":"$steps[0].picture","imagePath":c.root.join("b.jpg")}),
        ),
        paragraphs(&owner, 2),
        step(
            "image.fit",
            json!({"target":"$steps[0].picture","mode":"stretch"}),
        ),
    ]);
    let doc = c.doc();
    assert!(doc.state.entries.iter().any(|e| e.payload.as_ref() == JPG));
}

#[test]
fn an_existing_picture_can_be_replaced_before_an_insertion_above_it() {
    let mut c = Case::new();
    let (owner, anchor) = (c.para("owner"), c.para("anchor"));
    c.batch(&[picture(&c, &anchor)]);
    let old = c.matches("picture")[0].0.clone();
    c.round_trip(&[
        step(
            "image.replace",
            json!({"target":old,"imagePath":c.root.join("b.jpg")}),
        ),
        paragraphs(&owner, 1),
        picture(&c, "$steps[1].paragraph[0]"),
    ]);
}

#[test]
fn references_follow_nodes_that_later_steps_move() {
    let mut c = Case::new();
    let (owner, anchor) = (c.para("owner"), c.para("anchor"));
    c.round_trip(&[
        table(&anchor),
        paragraphs(&owner, 2),
        // Inserted above: both the table and paragraph[..] of step 1 move.
        table(&owner),
        step(
            "table.insertRow",
            json!({"target":"$steps[0].table","index":0}),
        ),
        step(
            "table.insertColumn",
            json!({"target":"$steps[0].table","index":0}),
        ),
        // Still the cell created as [1][2], now at [2][3].
        step(
            "cell.setText",
            json!({"target":"$steps[0].cell[1][2]","text":"옮겨진 칸"}),
        ),
        step(
            "cell.setText",
            json!({"target":"$steps[2].cell[0][0]","text":"둘째 표"}),
        ),
        step(
            "paragraph.format",
            json!({"target":"$steps[1].paragraph[1]","alignment":"CENTER"}),
        ),
        step(
            "text.replace",
            json!({"target":"$steps[1].paragraph[0]","range":{"start":0,"end":1},"text":"헌"}),
        ),
    ]);
    let doc = c.doc();
    let at = |text: &str| {
        let n = doc
            .nodes
            .iter()
            .find(|n| {
                n.kind == Kind::Cell && {
                    let xml = doc.doc_of(n);
                    String::from_utf8_lossy(xml.raw(xml.el(n.el).outer())).contains(text)
                }
            })
            .unwrap();
        doc.cell_addr(n).map(|a| (a.row, a.col))
    };
    assert_eq!(at("옮겨진 칸"), Some((2, 3)));
    assert_eq!(at("둘째 표"), Some((0, 0)));
}

#[test]
fn every_node_field_accepts_a_reference() {
    let mut c = Case::new();
    let anchor = c.para("anchor");
    let result = c.round_trip(&[
        table(&anchor),
        // A chain: a paragraph made next to a cell paragraph of the new table.
        step(
            "paragraph.insert",
            json!({"target":"$steps[0].cell[0][0].paragraph[0]","position":"after","text":"A"}),
        ),
        step(
            "text.replaceAll",
            json!({"find":"A","text":"가","scope":"$steps[0].cell[0][0]"}),
        ),
        step(
            "cell.setText",
            json!({"target":"$steps[0].cell[1][1]","text":""}),
        ),
        step(
            "form.fill",
            json!({"values":{"d":"값"},"scope":"$steps[0].table"}),
        ),
        step(
            "paragraph.setStyle",
            json!({"targets":["$steps[1].paragraph[0]",anchor,"$steps[0].carrier"],"styleId":0}),
        ),
        step(
            "cell.setText",
            json!({"target":"$steps[0].cell[0][2]","paragraphs":["하나","둘"],
            "allowParagraphCountChange":true}),
        ),
        step(
            "paragraph.delete",
            json!({"target":"$steps[1].paragraph[0]"}),
        ),
    ]);
    assert_eq!(result["references"].as_array().unwrap().len(), 8);
    let cells: Vec<String> = c.matches("cell").into_iter().map(|m| m.1).collect();
    assert_eq!(cells[0], "가");
    assert_eq!(cells[4], "값");
    assert!(cells[2].contains("하나") && cells[2].contains("둘"));
}

#[test]
fn a_resized_new_cell_is_verified_alone_and_before_later_steps() {
    let resize = step(
        "cell.setText",
        json!({"target":"$steps[0].cell[0][2]","paragraphs":["하나","둘","셋"],
        "allowParagraphCountChange":true}),
    );
    let later = [
        None,
        Some(step(
            "cell.setText",
            json!({"target":"$steps[0].cell[1][0]","text":"뒤"}),
        )),
        Some(step(
            "text.replace",
            json!({"target":"$steps[0].carrier","range":{"start":0,"end":0},"text":"앞"}),
        )),
        Some(paragraphs("$steps[0].carrier", 1)),
    ];
    for after in later {
        let mut c = Case::new();
        let anchor = c.para("anchor");
        let mut steps = vec![table(&anchor), resize.clone()];
        steps.extend(after);
        c.round_trip(&steps);
    }
}

#[test]
fn many_equal_cell_formats_need_only_one_definition() {
    let mut c = Case::new();
    let anchor = c.para("anchor");
    let mut steps = vec![step(
        "table.insert",
        json!({"target":anchor,"position":"after","rows":8,"columns":5,
        "width":30000,"rowHeight":2400}),
    )];
    for (row, column) in (0..8).flat_map(|r| (0..5).map(move |c| (r, c))) {
        steps.push(step(
            "cell.setFormat",
            json!({"target":format!("$steps[0].cell[{row}][{column}]"),
            "background":"#EEEEEE","createResources":true}),
        ));
    }
    c.round_trip(&steps);
    // Distinct colours still meet the batch cap before anything is applied.
    for (i, s) in steps.iter_mut().enumerate().skip(1) {
        s["params"]["background"] = json!(format!("#0000{i:02X}"));
    }
    let r = c.send("command.batch", json!({"steps":steps}), false);
    assert_eq!(
        r.diagnostics[0].reason.as_deref(),
        Some("table_style_resource_limit")
    );
}

/// Equal tables start from equal fills, so the cap counts colours, not
/// tables times colours.
#[test]
fn equal_formats_on_many_new_tables_share_definitions() {
    let plain = json!({});
    let shaded = json!({"headerRows":1,"headerBackground":"#D9D9D9","createResources":true});
    for style in [plain, shaded] {
        let mut c = Case::new();
        let anchor = c.para("anchor");
        let mut steps = Vec::new();
        for _ in 0..12 {
            let n = steps.len();
            let mut insert = json!({"target":anchor,"position":"after","rows":4,"columns":3,
                "width":30000,"rowHeight":2400});
            for (key, value) in style.as_object().unwrap() {
                insert[key] = value.clone();
            }
            steps.push(step("table.insert", insert));
            for (row, color) in ["#D9D9D9", "#EEEEEE", "#FFFF00"].iter().enumerate() {
                steps.push(step(
                    "cell.setFormat",
                    json!({"target":format!("$steps[{n}].cell[{row}][0]"),
                    "background":color,"createResources":true}),
                ));
            }
        }
        let fills = |c: &mut Case| {
            let doc = c.doc();
            let header = doc.state.get(doc.info.header.as_ref().unwrap()).unwrap();
            String::from_utf8(header.to_vec())
                .unwrap()
                .matches("<hh:borderFill ")
                .count()
        };
        let before = fills(&mut c);
        c.round_trip(&steps);
        assert_eq!(fills(&mut c), before + 3);
    }
}

#[test]
fn dry_run_and_no_op_reports_hold_no_new_ids() {
    let mut c = Case::new();
    let anchor = c.para("anchor");
    let before = c.export();
    let steps = [
        table(&anchor),
        step(
            "text.replaceAll",
            json!({"find":"A","text":"가","scope":"$steps[0].cell[0][0]"}),
        ),
        step(
            "table.insertRow",
            json!({"target":"$steps[0].table","index":0}),
        ),
        step(
            "table.deleteRow",
            json!({"target":"$steps[0].table","index":2}),
        ),
    ];
    let known: Vec<String> = ["section", "paragraph"]
        .iter()
        .flat_map(|k| c.matches(k))
        .map(|m| m.0)
        .collect();
    let r = c.send("command.batch", json!({"steps":steps}), true);
    assert!(r.ok, "{:?}", r.diagnostics);
    let result = r.result.unwrap();
    assert_eq!(result["predictedAfterVersion"], 1);
    assert_eq!(
        result["references"][0],
        json!({"step":1,"reference":"$steps[0].cell[0][0]","nodeId":null})
    );
    assert_eq!(result["structure"][0]["table"], "$steps[0].table");
    let mut text = serde_json::to_string(&(result, r.diagnostics)).unwrap();
    for id in &known {
        text = text.replace(id, "");
    }
    assert!(!text.contains("\"n-"), "{text}");
    assert_eq!(c.export(), before);
    assert_eq!(c.exec.current_revision(), Some(0));

    // Inserting and deleting the same paragraph changes nothing.
    let result = c.batch(&[
        paragraphs(&anchor, 1),
        step(
            "paragraph.delete",
            json!({"target":"$steps[0].paragraph[0]"}),
        ),
    ]);
    assert_eq!(result["outcome"], "noop");
    assert_eq!(result["references"][0]["nodeId"], Value::Null);
    assert_eq!(c.export(), before);
}

#[test]
fn invalid_references_are_refused_without_a_trace() {
    let mut c = Case::new();
    let anchor = c.para("anchor");
    let set = |target: &str| step("cell.setText", json!({"target":target,"text":"x"}));
    let del = |target: &str| step("paragraph.delete", json!({"target":target}));
    let cases: Vec<(Vec<Value>, &str, &str)> = vec![
        (
            vec![table(&anchor), set("$steps[0].cell[0]")],
            "step_reference_syntax",
            "step 1",
        ),
        (
            vec![table(&anchor), set("$steps[1].cell[0][0]")],
            "step_reference_order",
            "its own step",
        ),
        (
            vec![set("$steps[1].cell[0][0]"), table(&anchor)],
            "step_reference_order",
            "later step 1",
        ),
        (
            vec![table(&anchor), set("$steps[7].cell[0][0]")],
            "step_reference_order",
            "has 2 steps",
        ),
        (
            vec![table(&anchor), set("$steps[0].cell[2][0]")],
            "step_reference_out_of_range",
            "2 rows x 3 columns",
        ),
        (
            vec![table(&anchor), del("$steps[0].cell[0][0].paragraph[1]")],
            "step_reference_out_of_range",
            "one paragraph per cell",
        ),
        (
            vec![paragraphs(&anchor, 2), del("$steps[0].paragraph[2]")],
            "step_reference_out_of_range",
            "2 paragraphs",
        ),
        (
            vec![paragraphs(&anchor, 1), set("$steps[0].cell[0][0]")],
            "step_reference_kind",
            "paragraph.insert",
        ),
        (
            vec![equation(&anchor), del("$steps[0].paragraph[0]")],
            "step_reference_kind",
            "equation.insert",
        ),
        (
            vec![
                step(
                    "paragraph.format",
                    json!({"target":anchor,"alignment":"RIGHT"}),
                ),
                del("$steps[0].paragraph[0]"),
            ],
            "step_reference_kind",
            "created nothing",
        ),
        // The element exists but the command needs another kind.
        (
            vec![table(&anchor), set("$steps[0].table")],
            "wrong_kind",
            "$steps[0].table",
        ),
        (
            vec![
                table(&anchor),
                step(
                    "form.fill",
                    json!({"values":{"A":"x"},"scope":"$steps[0].carrier"}),
                ),
            ],
            "form_scope",
            "form.fill scope",
        ),
        (
            vec![
                table(&anchor),
                step(
                    "header.setText",
                    json!({"scope":"$steps[0].table","kind":"header","text":"x"}),
                ),
            ],
            "step_reference_kind",
            "needs a section",
        ),
        (
            vec![
                table(&anchor),
                step(
                    "section.setPage",
                    json!({"scope":"$steps[0].table","width":50000}),
                ),
            ],
            "step_reference_kind",
            "needs a section",
        ),
        // Deleted by a later step: the table, a row, a paragraph.
        (
            vec![
                table(&anchor),
                step("table.delete", json!({"target":"$steps[0].table"})),
                set("$steps[0].cell[0][0]"),
            ],
            "step_reference_deleted",
            "deleted by step 1",
        ),
        (
            vec![
                table(&anchor),
                step(
                    "table.deleteRow",
                    json!({"target":"$steps[0].table","index":0}),
                ),
                set("$steps[0].cell[0][0]"),
            ],
            "step_reference_deleted",
            "deleted by step 1",
        ),
        (
            vec![
                paragraphs(&anchor, 2),
                del("$steps[0].paragraph[0]"),
                del("$steps[0].paragraph[0]"),
            ],
            "step_reference_deleted",
            "deleted by step 1",
        ),
        // A valid reference, but the last step itself fails.
        (
            vec![
                table(&anchor),
                set("$steps[0].cell[0][0]"),
                step(
                    "table.deleteRow",
                    json!({"target":"$steps[0].table","index":0,"count":2}),
                ),
            ],
            "would_empty_table",
            "",
        ),
    ];
    for (steps, reason, says) in cases {
        let message = c.refuses(&steps, reason);
        assert!(message.contains(says), "{message:?} lacks {says:?}");
    }
    // The carrier survives its table and can still be used.
    c.round_trip(&[
        table(&anchor),
        step("table.delete", json!({"target":"$steps[0].table"})),
        paragraphs("$steps[0].carrier", 1),
    ]);
}

#[test]
fn a_reference_outside_a_batch_is_an_unknown_node() {
    let mut c = Case::new();
    for (command, params) in [
        (
            "cell.setText",
            json!({"target":"$steps[0].cell[0][0]","text":"x"}),
        ),
        (
            "equation.setScript",
            json!({"target":"$steps[0].equation","script":"x"}),
        ),
        ("paragraph.delete", json!({"target":"$steps[0]"})),
    ] {
        let r = c.send(command, params, false);
        assert!(!r.ok);
        assert_eq!(r.diagnostics[0].code.as_str(), "TARGET_NOT_FOUND");
        assert_eq!(r.diagnostics[0].reason, None);
    }
    // Text that looks like a reference stays text.
    let anchor = c.para("anchor");
    c.batch(&[step(
        "text.replace",
        json!({"target":anchor,"range":{"start":0,"end":6},"text":"$steps[0].table"}),
    )]);
    c.para("$steps[0].table");
}

#[test]
fn editing_new_text_does_not_touch_an_equal_preview_line() {
    let mut c = Case::with_preview("anchor\r\n새 문단\r\n");
    let anchor = c.para("anchor");
    let result = c.round_trip(&[
        paragraphs(&anchor, 1),
        step(
            "text.replace",
            json!({"target":"$steps[0].paragraph[0]","range":{"start":0,"end":1},"text":"헌"}),
        ),
    ]);
    assert_eq!(result["stale"]["prvText"], true);
    let doc = c.doc();
    assert_eq!(
        doc.state.get("Preview/PrvText.txt").unwrap().as_ref(),
        "anchor\r\n새 문단\r\n".as_bytes()
    );
}

#[test]
fn a_forged_candidate_is_refused() {
    let mut c = Case::new();
    let source = c.export();
    let original = Document::open(source, &Limits::default()).unwrap();
    let node = original
        .nodes
        .iter()
        .find(|n| {
            n.kind == Kind::Paragraph && original.para_text(n).is_ok_and(|p| p.text == "anchor")
        })
        .unwrap();
    let anchor = c.para("anchor");
    let set = |target: &str| step("cell.setText", json!({"target":target,"text":"정답"}));
    let row = step(
        "table.insertRow",
        json!({"target":"$steps[0].table","index":0}),
    );
    c.batch(&[table(&anchor), row, set("$steps[0].cell[0][0]")]);
    let valid = c.export();

    let request = |selector: Value, step: usize| -> Vec<VerifyOperation> {
        [
            json!({"op":"table.insert","entry":node.entry,
                "path":original.doc_of(node).path(node.el),"position":"after","rows":2,
                "columns":3,"width":30000,"row_height":2400,
                "cells":[["A","B","C"],["d","e","f"]]}),
            json!({"op":"createdTarget","targets":[{"field":0,"step":0,"selector":"table"}],
                "operation":{"op":"table.insertRow","entry":"","path":[],"index":0,"count":1}}),
            json!({"op":"createdTarget","targets":[{"field":0,"step":step,"selector":selector}],
                "operation":{"op":"cell.setText","entry":"","path":[],"text":"정답"}}),
        ]
        .into_iter()
        .map(|v| serde_json::from_value(v).unwrap())
        .collect()
    };
    let check = |bytes: &[u8], ops: &[VerifyOperation]| {
        verify_archive(&original.original, bytes, ops, &Limits::default())
    };
    let ops = request(json!({"cell":{"row":0,"column":0}}), 0);
    check(&valid, &ops).unwrap();
    // The same bytes do not satisfy a request for another cell, a missing
    // cell, an element the step never makes, or a step that made nothing.
    for (selector, step) in [
        (json!({"cell":{"row":0,"column":1}}), 0),
        (json!({"cell":{"row":1,"column":0}}), 0),
        (json!({"cell":{"row":2,"column":0}}), 0),
        (json!("equation"), 0),
        (json!({"paragraph":0}), 0),
        (json!({"cell":{"row":0,"column":0}}), 1),
        (json!({"cell":{"row":0,"column":0}}), 2),
    ] {
        assert!(
            check(&valid, &request(selector.clone(), step)).is_err(),
            "{selector} of {step}"
        );
    }
    // Candidates that write into the inserted row (now at the created cell's
    // old address), or change anything outside the request.
    let edited = Document::open(valid, &Limits::default()).unwrap();
    let entry = &edited.info.sections[0];
    let xml = String::from_utf8(edited.state.get(entry).unwrap().to_vec()).unwrap();
    assert_eq!(xml.matches("정답").count(), 1);
    let swapped = xml
        .replace("정답", "\u{1}")
        .replace(">B<", ">정답<")
        .replace('\u{1}', "B");
    for forged in [swapped, xml.replace("last", "LAST")] {
        assert_ne!(forged, xml);
        let mut state = edited.state.clone();
        assert!(state.set(entry, Arc::from(forged.into_bytes())));
        let bytes = edited.rebuild(state, vec![]).unwrap().to_hwpx().unwrap();
        let e = check(&bytes, &ops).unwrap_err();
        assert_eq!(e.reason(), Some("candidate_bytes_mismatch"));
    }
}

#[test]
fn the_format_source_of_a_new_paragraph_accepts_a_reference() {
    let mut c = Case::new();
    let anchor = c.para("anchor");
    let result = c.round_trip(&[
        paragraphs(&anchor, 1),
        step(
            "paragraph.format",
            json!({"target":"$steps[0].paragraph[0]","alignment":"RIGHT","indent":-2000}),
        ),
        // The source is a reference, the target is not: both keep their place.
        step(
            "paragraph.insert",
            json!({"target":anchor,"position":"before","text":"copied",
            "formatFrom":"$steps[0].paragraph[0]"}),
        ),
        step(
            "text.format",
            json!({"target":"$steps[2].paragraph[0]","props":{"bold":true}}),
        ),
    ]);
    assert_eq!(result["references"].as_array().unwrap().len(), 3);
    let doc = c.doc();
    let shape = |text: &str| {
        let n = doc
            .nodes
            .iter()
            .find(|n| n.kind == Kind::Paragraph && doc.para_text(n).unwrap().text == text)
            .unwrap();
        doc.doc_of(n).el(n.el).attr_value("paraPrIDRef").unwrap()
    };
    let source = result["paragraph"][0]["created"][0]["nodeId"].as_str();
    assert!(source.is_some());
    assert_ne!(shape("copied"), shape("anchor"));
}
