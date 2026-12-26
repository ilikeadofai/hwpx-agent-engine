//! Whole tasks on real public forms, the way an agent does them: read, edit in
//! batches, export, reopen, then undo to the exact source. What was learned
//! from running them by hand is in docs/decisions/form-scenarios-2026-12-26.md.
mod common;

use hae_diag::Limits;
use hae_exec::{ResponseEnvelope, SessionExecutor};
use hae_model::Document;
use hae_zip::Archive;
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs, path::PathBuf};

const PNG: &[u8] = include_bytes!("../../../tests/fixtures/editing/inputs/ok.png");

struct Form {
    exec: SessionExecutor,
    root: PathBuf,
    source: Vec<u8>,
    version: u64,
    undo_units: usize,
}
impl Drop for Form {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn step(command: &str, params: Value) -> Value {
    json!({"command":command,"params":params})
}
fn id(node: &Value) -> String {
    node["nodeId"].as_str().unwrap().into()
}
fn text(node: &Value) -> &str {
    node["text"].as_str().unwrap()
}

impl Form {
    fn open(name: &str) -> Self {
        let file = format!(
            "{}/../../tests/fixtures/corpus/{name}.hwpx",
            env!("CARGO_MANIFEST_DIR")
        );
        let source = fs::read(file).unwrap();
        let root = common::temp_dir("hae-form-");
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        fs::write(root.join("photo.png"), PNG).unwrap();
        let path = root.join("form.hwpx");
        fs::write(&path, &source).unwrap();
        let r = exec.call("document.open", json!({"path":path}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        Self {
            exec,
            root,
            source,
            version: 0,
            undo_units: 0,
        }
    }
    fn photo(&self) -> PathBuf {
        self.root.join("photo.png")
    }
    fn read(&mut self, command: &str, params: Value) -> Value {
        let r = self.exec.call(command, params, None, false);
        assert!(r.ok, "{command}: {:?}", r.diagnostics);
        r.result.unwrap()
    }
    fn send(&mut self, command: &str, params: Value) -> ResponseEnvelope {
        let r = self.exec.call(command, params, Some(self.version), false);
        let now = self.exec.current_revision().unwrap();
        self.undo_units += usize::from(now > self.version);
        self.version = now;
        r
    }
    fn ok(&mut self, command: &str, params: Value) -> Value {
        let r = self.send(command, params);
        assert!(r.ok, "{command}: {:?}", r.diagnostics);
        r.result.unwrap()
    }
    fn batch(&mut self, steps: Vec<Value>) -> Value {
        self.ok("command.batch", json!({"steps":steps}))
    }
    /// The command is refused with this reason and changes nothing.
    fn refuses(&mut self, command: &str, params: Value, reason: &str) -> Value {
        let version = self.version;
        let r = self.send(command, params);
        assert!(!r.ok, "{command} was accepted");
        let d = &r.diagnostics[0];
        assert_eq!(d.reason.as_deref(), Some(reason), "{}", d.message);
        assert_eq!(self.version, version);
        d.detail.clone().unwrap_or(Value::Null)
    }
    /// Every match with its full text, following the pages.
    fn all(&mut self, mut query: Value) -> Vec<Value> {
        query["includeText"] = json!(true);
        query["limit"] = json!(500);
        let mut out = Vec::new();
        loop {
            let page = self.read("element.query", query.clone());
            out.extend(page["matches"].as_array().unwrap().iter().cloned());
            if page["nextCursor"].is_null() {
                return out;
            }
            query["cursor"] = page["nextCursor"].clone();
        }
    }
    fn paragraphs(&mut self) -> Vec<Value> {
        self.all(json!({"kind":"paragraph"}))
    }
    fn tables(&mut self) -> Vec<String> {
        let found = self.all(json!({"kind":"table"}));
        found.iter().map(id).collect()
    }
    fn cell(&mut self, table: &str, row: usize, col: usize) -> Value {
        let found = self.all(json!({"table":table,"row":row,"col":col}));
        assert_eq!(found.len(), 1, "cell {row},{col}");
        found[0].clone()
    }
    /// `field.setText` steps for the named fields.
    fn fill(&mut self, values: &[(&str, &str)]) -> Vec<Value> {
        let fields = self.read("field.list", json!({}))["fields"].clone();
        let fields = fields.as_array().unwrap();
        let target = |name: &str| {
            let f = fields.iter().find(|f| f["name"] == name);
            f.unwrap_or_else(|| panic!("no field {name}"))["nodeId"].clone()
        };
        values
            .iter()
            .map(|(name, text)| {
                step(
                    "field.setText",
                    json!({"target":target(name),"name":name,"text":text}),
                )
            })
            .collect()
    }
    /// Export, reopen in a fresh session, compare the entries outside
    /// `changed` byte for byte, then undo everything back to the source.
    fn finish(mut self, changed: &[&str]) -> Document {
        let path = self.root.join("done.hwpx");
        self.read("document.export", json!({"path":path}));
        let bytes = fs::read(&path).unwrap();
        let mut again = SessionExecutor::new(&self.root, &self.root, Limits::default()).unwrap();
        let r = again.call("document.open", json!({"path":path}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        let r = again.call("document.validate", json!({}), None, false);
        assert_eq!(r.result.unwrap()["summary"]["errors"], 0);

        let before = Archive::open(self.source.clone(), &Limits::default()).unwrap();
        let after = Archive::open(bytes.clone(), &Limits::default()).unwrap();
        let mut touched = BTreeSet::new();
        for e in before.entries() {
            let same = before.raw_data(&e.name) == after.raw_data(&e.name)
                && before.raw_local_header(&e.name) == after.raw_local_header(&e.name);
            if !same {
                touched.insert(e.name.as_str());
            }
        }
        // The preview text follows the document's opening paragraphs.
        touched.remove("Preview/PrvText.txt");
        assert_eq!(touched, changed.iter().copied().collect());

        for _ in 0..self.undo_units {
            let r = self.send("history.undo", json!({}));
            assert!(r.ok, "{:?}", r.diagnostics);
        }
        let path = self.root.join("undone.hwpx");
        self.read("document.export", json!({"path":path}));
        assert!(fs::read(&path).unwrap() == self.source, "undo is not exact");
        Document::open(bytes, &Limits::default()).unwrap()
    }
}

fn lines(doc: &Document) -> Vec<String> {
    doc.nodes
        .iter()
        .filter(|n| n.kind == hae_model::Kind::Paragraph)
        .map(|n| doc.para_text(n).unwrap().text)
        .collect()
}
fn part(doc: &Document, name: &str) -> String {
    String::from_utf8(doc.state.get(name).unwrap().to_vec()).unwrap()
}

const SECTION: &str = "Contents/section0.xml";
const HEADER: &str = "Contents/header.xml";

/// 일반기안문: every field, a numbered body and a two-item attachment list.
#[test]
fn draft_letter_with_body_and_attachments() {
    let mut f = Form::open("ilban-gian");
    let steps = f.fill(&[
        ("행정기관명", "한빛고등학교"),
        ("수신자", "수신자 참조"),
        ("제목", "과학 탐구 발표회 운영 계획 알림"),
        ("본문", "1. 관련: 한빛고등학교-1234(2026. 11. 2.)"),
        ("붙임", "1. 운영 계획서"),
        ("발신명의", "한빛고등학교장"),
        ("수신자명단", "각 교과 협의회장"),
        ("기안자", "교사 김하늘"),
        ("검토자", "부장 이바다"),
        ("결재권자", "교장 박가람"),
        ("시행번호", "한빛고-2027"),
        ("시행일", "2026. 12. 26."),
        ("전자우편", "teacher@example.kr"),
    ]);
    let body = steps[3]["params"]["target"].clone();
    let attached = steps[4]["params"]["target"].clone();
    f.batch(steps);
    let line = f
        .paragraphs()
        .into_iter()
        .find(|p| p["nodeId"] == attached)
        .unwrap();
    let end = line["graphemeCount"].as_u64().unwrap();
    assert!(text(&line).ends_with("1부.  끝."));
    f.batch(vec![
        step(
            "paragraph.insert",
            json!({"target":body,"position":"after",
            "text":"2. 발표회를 다음과 같이 운영하고자 합니다."}),
        ),
        step(
            "paragraph.insert",
            json!({"target":"$steps[0].paragraph[0]",
            "position":"after","text":"가. 일시: 2027. 3. 12.(금) 14:00"}),
        ),
        step(
            "paragraph.format",
            json!({"target":"$steps[1].paragraph[0]","marginLeft":2000}),
        ),
        step(
            "paragraph.insert",
            json!({"target":attached,"position":"after",
            "text":"      2. 참가 신청서  1부.  끝."}),
        ),
        step(
            "text.replace",
            json!({"target":attached,
            "range":{"start":end - 4,"end":end},"text":""}),
        ),
    ]);
    let doc = f.finish(&[SECTION, HEADER]);
    let all = lines(&doc);
    let at = |s: &str| all.iter().position(|l| l.contains(s)).expect(s);
    assert_eq!(at("가. 일시"), at("1. 관련") + 2);
    assert_eq!(at("2. 참가 신청서"), at("1. 운영 계획서") + 1);
    assert_eq!(all.iter().filter(|l| l.contains("끝.")).count(), 1);
    // The field markers survive around the filled text.
    assert_eq!(part(&doc, SECTION).matches("<hp:fieldBegin").count(), 23);
}

/// 간이기안문: a form.fill by label is pointed to the click-here fields.
#[test]
fn short_draft_points_labels_to_their_fields_and_takes_a_seal() {
    let mut f = Form::open("gani-gian");
    let detail = f.refuses(
        "form.fill",
        json!({"values":{"생산등록번호":"과학부-321"}}),
        "form_fill_rejected",
    );
    let failure = &detail["failures"][0];
    assert_eq!(failure["reason"], "target_holds_field");
    let paragraph = failure["detail"]["fieldParagraphs"][0].clone();
    f.ok(
        "field.setText",
        json!({"target":paragraph,"text":"과학부-321"}),
    );
    let steps = f.fill(&[
        ("등록일", "2026. 12. 26."),
        ("결재일", "2026. 12. 27."),
        ("결재직위1", "교사"),
        ("결재직위2", "교장"),
        ("제목", "과학실 안전 점검 결과 보고"),
        ("요약설명", "분기별 점검 결과와 조치 계획"),
        ("작성기관", "한빛고등학교 과학부"),
    ]);
    f.batch(steps);
    let table = f.tables()[1].clone();
    let blank = f.cell(&table, 1, 0);
    assert_eq!(
        blank["edits"]["image.insert"]["requires"]["position"],
        "into"
    );
    let photo = f.photo();
    f.ok(
        "image.insert",
        json!({"target":id(&blank),"position":"into","path":photo,
            "width":3000,"height":3000}),
    );
    let doc = f.finish(&[SECTION, "Contents/content.hpf"]);
    let all = lines(&doc).join("\n");
    for s in ["과학부-321", "2026. 12. 27.", "과학실 안전 점검 결과 보고"] {
        assert!(all.contains(s), "{s}");
    }
    assert_eq!(part(&doc, SECTION).matches("<hp:pic ").count(), 1);
}

/// 보도자료: new title, body and contacts, a photo table and a new logo.
#[test]
fn press_release_with_photos_and_contacts() {
    let mut f = Form::open("bodojaryo-reference");
    let tables = f.tables();
    let title = id(&f.cell(&tables[2], 0, 0));
    let lead = id(&f.cell(&tables[2], 1, 0));
    f.batch(vec![
        step(
            "cell.setText",
            json!({"target":title,
            "paragraphs":["한빛고등학교, 과학 탐구 발표회 개최","“질문에서 시작하는 과학”"]}),
        ),
        step(
            "cell.setText",
            json!({"target":lead,
            "paragraphs":[" - 학생 연구팀 24팀 발표"," - 체험 부스 운영"]}),
        ),
    ]);

    // The form's lead begins with a blank in another colour, so replacing the
    // whole line would show that colour. The warning says where to start.
    let all = f.paragraphs();
    let find = |s: &str| all.iter().find(|p| text(p).starts_with(s)).unwrap().clone();
    let first = find("￼□ 국토교통부");
    let span = first["textSpans"][0].clone();
    let second = find(" ㅇ 이번 기념식");
    f.batch(vec![
        step(
            "text.replace",
            json!({"target":id(&first),"range":span,
            "text":"□ 한빛고등학교는 12월 28일 과학 탐구 발표회를 개최한다."}),
        ),
        step(
            "text.replace",
            json!({"target":id(&second),
            "range":{"start":0,"end":second["graphemeCount"]},
            "text":" ㅇ 학생이 1년 동안 탐구한 결과를 나누는 자리이다."}),
        ),
    ]);
    // The rest of the old body goes in one call.
    let from = all.iter().position(|p| text(p).starts_with("   * (주최)"));
    let to = all.iter().position(|p| text(p).starts_with(" ㅇ 특별히"));
    let (from, to) = (from.unwrap(), to.unwrap());
    f.ok(
        "paragraph.delete",
        json!({"target":id(&all[from]),"count":to - from + 1}),
    );

    let photo = f.photo();
    let picture = |cell: &str| {
        step(
            "image.insert",
            json!({"target":cell,"position":"into","path":photo,
                "width":20000,"height":15000}),
        )
    };
    f.batch(vec![
        step(
            "table.insert",
            json!({"target":id(&second),"position":"after","rows":2,"columns":2,
                "width":47000,"rowHeight":1500,"columnAlign":["center","center"],
                "verticalAlign":"center","createResources":true,
                "cells":[["",""],["[사진 1] 발표 준비","[사진 2] 체험 부스"]]}),
        ),
        picture("$steps[0].cell[0][0]"),
        picture("$steps[0].cell[0][1]"),
        step(
            "text.format",
            json!({"target":"$steps[0].cell[1][0].paragraph[0]",
            "props":{"bold":true}}),
        ),
    ]);

    // One contact person fewer, then one more again: the merged label cells of
    // the contact table follow.
    let contacts = tables[3].clone();
    f.ok("table.deleteRow", json!({"target":contacts,"index":2}));
    assert_eq!(f.cell(&contacts, 1, 2)["cell"]["rowSpan"], 1);
    f.ok("table.insertRow", json!({"target":contacts,"index":2}));
    assert_eq!(f.cell(&contacts, 2, 2)["cell"]["rowSpan"], 1);
    let (name, phone) = (id(&f.cell(&contacts, 2, 4)), id(&f.cell(&contacts, 2, 5)));
    f.batch(vec![
        step("cell.setText", json!({"target":name,"text":"김하늘"})),
        step(
            "cell.setText",
            json!({"target":phone,"text":"(02-000-0002)"}),
        ),
    ]);

    // The right-hand logo is cropped; the refusal names the way round it.
    let pictures = f.read("picture.list", json!({}))["items"].clone();
    let logo = pictures[1]["nodeId"].clone();
    f.refuses(
        "image.replace",
        json!({"target":logo,"imagePath":f.photo()}),
        "cropped",
    );
    let photo = f.photo();
    f.batch(vec![
        step("image.fit", json!({"target":logo,"mode":"stretch"})),
        step("image.replace", json!({"target":logo,"imagePath":photo})),
        step("image.fit", json!({"target":logo,"mode":"contain"})),
    ]);
    let r = f.ok(
        "text.replaceAll",
        json!({"find":"철도정책과","text":"과학교과협의회"}),
    );
    assert_eq!(r["replacementCount"], 1);

    let doc = f.finish(&[SECTION, HEADER, "Contents/content.hpf"]);
    let all = lines(&doc);
    let at = |s: &str| all.iter().position(|l| l.contains(s)).expect(s);
    assert!(at("발표회 개최") < at("학생 연구팀 24팀"));
    assert!(at("1년 동안") < at("[사진 1]"));
    assert!(!all.iter().any(|l| l.contains("메트로차량")));
    at("(02-000-0002)");
}

/// 보도자료: the collapse warning says where the visible text begins.
#[test]
fn a_blank_with_its_own_shape_is_pointed_out() {
    let mut f = Form::open("bodojaryo-reference");
    let all = f.paragraphs();
    let line = all
        .iter()
        .find(|p| text(p).starts_with(" - 우즈베키스탄"))
        .unwrap();
    let whole = json!({"start":0,"end":line["graphemeCount"]});
    let r = f.send(
        "text.replace",
        json!({"target":id(line),"range":whole,"text":" - 새 부제"}),
    );
    assert!(r.ok);
    let detail = r.diagnostics[0].detail.as_ref().unwrap();
    assert_eq!(detail["leadingBlankShape"], true);
    let start = detail["visibleStart"].as_u64().unwrap();
    assert!(text(line)[..start as usize].trim().is_empty());
    f.ok("history.undo", json!({}));
    f.undo_units = 0;
    let r = f.send(
        "text.replace",
        json!({"target":id(line),
            "range":{"start":start,"end":line["graphemeCount"]},"text":"- 새 부제"}),
    );
    assert!(r.ok);
    let hint = r.diagnostics.iter().filter_map(|d| d.detail.as_ref());
    assert!(hint.into_iter().all(|d| d.get("visibleStart").is_none()));
    let doc = f.finish(&[SECTION]);
    assert!(lines(&doc).contains(&" - 새 부제".to_string()));
}

/// 업무계획: a new section with a styled table in one batch, the body font by
/// name, a renamed ministry, guidance notes removed and rows added.
#[test]
fn work_plan_gets_a_new_section() {
    let mut f = Form::open("gyehoek-reference");
    let all = f.paragraphs();
    let find = |s: &str| id(all.iter().find(|p| text(p).starts_with(s)).expect(s));
    let last = all
        .iter()
        .position(|p| text(p).starts_with(" ㅇ (정책여건) 급격히"));
    let anchor = id(&all[last.unwrap() + 1]);
    let r = f.batch(vec![
        step(
            "paragraph.insert",
            json!({"target":anchor,"position":"after",
            "formatFrom":find("□ 효율과 국민"),"text":"□ 데이터 기반 행정 확산"}),
        ),
        step(
            "paragraph.insert",
            json!({"target":"$steps[0].paragraph[0]",
            "position":"after","formatFrom":find(" ㅇ (성과) 정부 운영"),
            "text":" ㅇ (현황) 부처별 분석 과제1)를 점검"}),
        ),
        step(
            "table.insert",
            json!({"target":"$steps[1].paragraph[0]","position":"after",
                "rows":4,"columns":4,"width":48000,"rowHeight":2200,"headerRows":2,
                "headerBold":true,"headerBackground":"#DDE6F3","textHeightHwpunit":1200,
                "columnAlign":["center","center","center","left"],"verticalAlign":"center",
                "createResources":true,
                "cells":[["구분","분석 과제","","비고"],["","2024","2025",""],
                    ["중앙","120","150","m2 단위 환산"],["지방","210","260","시·도 합계"]]}),
        ),
        step(
            "cell.merge",
            json!({"target":"$steps[2].table","row":0,"col":1,
            "rowSpan":1,"colSpan":2}),
        ),
        step(
            "cell.merge",
            json!({"target":"$steps[2].table","row":0,"col":0,
            "rowSpan":2,"colSpan":1}),
        ),
        step(
            "text.format",
            json!({"target":"$steps[2].cell[2][3].paragraph[0]",
            "range":{"start":1,"end":2},"props":{"script":"superscript"}}),
        ),
        step(
            "paragraph.insert",
            json!({"target":"$steps[2].carrier","position":"after",
            "formatFrom":find("     * ’23년 결산"),
            "text":"1) 행정안전부(2025), 데이터 기반 행정 실태 점검 결과 보고서"}),
        ),
        step(
            "paragraph.format",
            json!({"target":"$steps[6].paragraph[0]",
            "marginLeft":2000,"indent":-2000}),
        ),
    ]);
    let table = r["references"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["reference"] == "$steps[2].table")
        .map(id)
        .unwrap();

    // The body font is defined twice; the definition the form uses is meant.
    let head = id(&f.all(json!({"ancestor":table,"kind":"paragraph"}))[0]);
    let r = f.ok(
        "text.format",
        json!({"target":head,"props":{"font":"휴먼명조"}}),
    );
    assert_eq!(
        r["intents"][0]["fontPicks"],
        json!([{"language":"hangul","fontId":"9","fontIds":["9","10"]}])
    );
    f.ok(
        "table.insertRow",
        json!({"target":table,"index":4,"count":2}),
    );
    // A third header line inside the merged label cell.
    let r = f.ok("table.insertRow", json!({"target":table,"index":1}));
    assert_eq!(r["structure"][0]["respanned"][0]["rowSpan"], 3);

    let r = f.ok(
        "text.replaceAll",
        json!({"find":"행정안전부","text":"미래교육부"}),
    );
    assert_eq!(r["skippedCount"], 0);
    let notes: Vec<Value> = all
        .iter()
        .filter(|p| text(p).starts_with("    ※"))
        .map(|p| step("paragraph.delete", json!({"target":id(p)})))
        .collect();
    assert_eq!(notes.len(), 7);
    f.batch(notes);

    let doc = f.finish(&[SECTION, HEADER]);
    let all = lines(&doc);
    let at = |s: &str| all.iter().position(|l| l.contains(s)).expect(s);
    assert!(at("데이터 기반 행정 확산") < at("m2 단위"));
    assert!(at("m2 단위") < at("1) 미래교육부(2025)"));
    assert!(!all.iter().any(|l| l.contains("행정안전부")));
    assert!(!all.iter().any(|l| l.starts_with("    ※")));
}

/// `(row, col, rowSpan, stored height)` of a cell.
type CellHeight = (usize, usize, u32, u32);

/// Stored height of the `table`-th table of a section, and of its cells.
fn heights(doc: &Document, section: &str, table: usize) -> (u32, Vec<CellHeight>) {
    let xml = &doc.xml[section];
    let num =
        |el: usize, name: &str| -> u32 { xml.el(el).attr_value(name).unwrap().parse().unwrap() };
    let child = |el: usize, name: &str| {
        let mut found = xml.el(el).children.iter().copied();
        found.find(|&c| xml.el(c).local == name).unwrap()
    };
    let tables: Vec<usize> = (xml.iter())
        .filter(|(_, e)| e.local == "tbl")
        .map(|(i, _)| i)
        .collect();
    let t = tables[table];
    let cells = xml.descendants(t).filter(|&i| xml.el(i).local == "tc");
    let cells = cells.map(|c| {
        let (a, s) = (child(c, "cellAddr"), child(c, "cellSpan"));
        (
            num(a, "rowAddr") as usize,
            num(a, "colAddr") as usize,
            num(s, "rowSpan"),
            num(child(c, "cellSz"), "height"),
        )
    });
    (num(child(t, "sz"), "height"), cells.collect())
}

/// 업무계획: the half-year schedule spans pages, so its stored height (14134)
/// is far below the sum of its rows (75443). Whole groups, rows inside a group
/// and most of the table can go; a new first item looks like the items.
#[test]
fn work_plan_schedule_groups_are_deleted_and_extended() {
    let mut f = Form::open("gyehoek-reference");
    let tables = f.all(json!({"kind":"table"}));
    let at = tables.iter().position(|t| t["rows"] == 26).unwrap();
    let schedule = id(&tables[at]);
    let source = Document::open(f.source.clone(), &Limits::default()).unwrap();
    let (stored, cells) = heights(&source, SECTION, at);
    assert_eq!(stored, 14134);
    let label =
        |cells: &[CellHeight], row: usize| *cells.iter().find(|c| (c.0, c.1) == (row, 0)).unwrap();
    let edit = |f: &mut Form, steps: &[(usize, usize)]| {
        for (index, count) in steps {
            f.ok(
                "table.deleteRow",
                json!({"target":schedule,"index":index,"count":count}),
            );
        }
        let path = f.root.join(format!("step{}.hwpx", f.version));
        f.read("document.export", json!({"path":path}));
        let doc = Document::open(fs::read(&path).unwrap(), &Limits::default()).unwrap();
        for _ in steps {
            f.ok("history.undo", json!({}));
        }
        f.undo_units = 0;
        heights(&doc, SECTION, at)
    };
    // Whole groups, one after another: the stored height never covered them.
    let (height, now) = edit(&mut f, &[(1, 10)]);
    assert_eq!((height, label(&now, 1)), (stored, (1, 0, 4, 11660)));
    let (height, now) = edit(&mut f, &[(15, 9), (1, 10)]);
    assert_eq!((height, label(&now, 5)), (stored, (5, 0, 2, 6394)));
    // Rows inside a group: its label loses exactly those rows.
    let (height, now) = edit(&mut f, &[(2, 5)]);
    let gone: u32 = (cells.iter())
        .filter(|c| (2..7).contains(&c.0) && c.1 == 1)
        .map(|c| c.3)
        .sum();
    assert_eq!((height, label(&now, 1)), (stored, (1, 0, 5, 29309 - gone)));
    // Once the remaining rows are lower than the stored height, they set it.
    let (height, now) = edit(&mut f, &[(1, 23)]);
    assert_eq!(height, 2270 + 2898 + 3496);
    assert_eq!(label(&now, 1), (1, 0, 2, 6394));

    // Under the title row the item row is copied, not the title.
    f.ok("table.insertRow", json!({"target":schedule,"index":1}));
    let item = f.cell(&schedule, 1, 1);
    f.ok(
        "cell.setText",
        json!({"target":id(&item),"text":" 신규 과제"}),
    );
    f.ok(
        "table.deleteRow",
        json!({"target":schedule,"index":2,"count":10}),
    );
    let doc = f.finish(&[SECTION]);
    let xml = part(&doc, SECTION);
    let look = |marker: &str| {
        let text = xml.find(marker).unwrap();
        let cell = &xml[xml[..text].rfind("<hp:tc ").unwrap()..text];
        let value = |name: &str| {
            let rest = &cell[cell.rfind(name).unwrap() + name.len()..];
            rest[..rest.find('"').unwrap()].to_string()
        };
        (value("borderFillIDRef=\""), value("charPrIDRef=\""))
    };
    let title = |s: &(String, String)| ["27", "28", "29"].contains(&s.0.as_str());
    assert!(!title(&look("신규 과제")), "{:?}", look("신규 과제"));
    assert_ne!(look("신규 과제").1, "140");
    let (height, now) = heights(&doc, SECTION, at);
    assert_eq!(height, stored + 2898);
    assert_eq!(label(&now, 1), (1, 0, 1, 2898));
}

/// 업무계획: deleting the first row of a group takes the label with it, and
/// the refusal says so; the label is written again after the merge.
#[test]
fn first_row_of_a_group_goes_after_a_split() {
    let mut f = Form::open("gyehoek-reference");
    let tables = f.all(json!({"kind":"table"}));
    let schedule = id(tables.iter().find(|t| t["rows"] == 26).unwrap());
    let label = f.cell(&schedule, 1, 0);
    let words: Vec<String> = f
        .all(json!({"ancestor":id(&label),"kind":"paragraph"}))
        .iter()
        .map(|p| text(p).to_string())
        .collect();
    assert_eq!(words.len(), 2);
    let r = f.send("table.deleteRow", json!({"target":schedule,"index":1}));
    let d = &r.diagnostics[0];
    assert_eq!(d.reason.as_deref(), Some("merged_cell_blocks_delete"));
    assert!(d.message.contains("top row"), "{}", d.message);
    f.ok("cell.split", json!({"target":id(&label)}));
    f.ok("table.deleteRow", json!({"target":schedule,"index":1}));
    f.ok(
        "cell.merge",
        json!({"target":schedule,"row":1,"col":0,"rowSpan":9,"colSpan":1}),
    );
    let label = f.cell(&schedule, 1, 0);
    let left = f.all(json!({"ancestor":id(&label),"kind":"paragraph"}));
    assert!(left.iter().all(|p| text(p).trim().is_empty()));
    f.ok(
        "cell.setText",
        json!({"target":id(&label),"paragraphs":words,"allowParagraphCountChange":true}),
    );
    let doc = f.finish(&[SECTION]);
    let all = lines(&doc);
    assert!(words.iter().all(|w| all.contains(w)));
}

/// 연구학교 계획서, 26 sections: rename the school, add a subsection and change
/// the schedule table, whose every row lies in a vertical merge.
#[test]
fn research_plan_schedule_gains_and_loses_rows() {
    let mut f = Form::open("research-school-plan-reference");
    let r = f.ok(
        "text.replaceAll",
        json!({"find":"한국교원대학교부설월곡초등학교","text":"한빛고등학교"}),
    );
    assert_eq!(r["skippedCount"], 0);
    let all = f.paragraphs();
    let find = |s: &str| all.iter().find(|p| text(p).starts_with(s)).expect(s);
    // The contents line: the page number after the tab, and a new line.
    let toc = find("용어의 정의\t");
    let end = toc["graphemeCount"].as_u64().unwrap();
    f.batch(vec![
        step(
            "text.replace",
            json!({"target":id(toc),
            "range":{"start":end - 1,"end":end},"text":"6"}),
        ),
        step(
            "paragraph.insert",
            json!({"target":id(toc),"position":"after",
            "text":"연구 윤리\t6"}),
        ),
        step(
            "paragraph.insert",
            json!({"target":id(find("디지털 감수성이란")),
            "position":"after"}),
        ),
        step(
            "paragraph.insert",
            json!({"target":"$steps[2].paragraph[0]",
            "position":"after","formatFrom":id(find("학생 AI 창작 프로젝트")),
            "text":"연구 윤리와 개인정보 보호"}),
        ),
    ]);

    let tables = f.all(json!({"kind":"table"}));
    let schedule = id(tables.iter().find(|t| t["rows"] == 20).unwrap());
    let label = f.cell(&schedule, 2, 0);
    assert_eq!(label["cell"]["rowSpan"], 2);
    // Inside the first stage: its label cell grows.
    f.ok("table.insertRow", json!({"target":schedule,"index":3}));
    assert_eq!(f.cell(&schedule, 2, 0)["cell"]["rowSpan"], 3);
    let work = f.cell(&schedule, 3, 1);
    f.ok(
        "cell.setText",
        json!({"target":id(&work),"text":"예산 편성"}),
    );
    // Between two stages: the new row has a label cell of its own.
    f.ok("table.insertRow", json!({"target":schedule,"index":5}));
    assert_eq!(f.cell(&schedule, 5, 0)["cell"]["rowSpan"], 1);
    assert_eq!(f.cell(&schedule, 6, 0)["cell"]["rowSpan"], 2);
    // The last row of a stage goes, and a whole stage goes.
    f.ok("table.deleteRow", json!({"target":schedule,"index":7}));
    assert_eq!(f.cell(&schedule, 6, 0)["cell"]["rowSpan"], 1);
    f.ok(
        "table.deleteRow",
        json!({"target":schedule,"index":7,"count":2}),
    );
    f.refuses(
        "table.deleteRow",
        json!({"target":schedule,"index":2}),
        "merged_cell_blocks_delete",
    );
    let first = f.cell(&schedule, 2, 3);
    f.ok(
        "cell.setFormat",
        json!({"target":id(&first),
        "background":"#D9E8F6","verticalAlign":"CENTER","createResources":true}),
    );

    let edited = [
        SECTION,
        "Contents/section1.xml",
        "Contents/section2.xml",
        HEADER,
    ];
    let mut touched = edited.to_vec();
    let named: Vec<String> = {
        let doc = Document::open(f.source.clone(), &Limits::default()).unwrap();
        let sections = doc.info.sections.iter();
        sections
            .filter(|s| {
                let xml = part(&doc, s);
                xml.contains("한국교원대학교부설월곡초등학교")
                    || xml.contains("디지털 감수성이란")
                    || xml.contains("용어의 정의")
                    || xml.contains("rowCnt=\"20\"")
            })
            .cloned()
            .collect()
    };
    touched.retain(|e| *e == HEADER || named.iter().any(|n| n == e));
    touched.extend(named.iter().map(String::as_str));
    touched.sort_unstable();
    touched.dedup();
    // A label that covered two rows and stored the second one's height takes
    // the first one's when the second goes.
    let goals = tables.iter().find(|t| t["rows"] == 4).unwrap();
    f.ok("table.deleteRow", json!({"target":id(goals),"index":1}));
    let part_of = |doc: &Document, rows: &str| {
        let mut parts = doc.info.sections.iter();
        let found = parts.find(|s| part(doc, s).contains(&format!("rowCnt=\"{rows}\"")));
        found.unwrap().clone()
    };
    let source = Document::open(f.source.clone(), &Limits::default()).unwrap();
    let (schedule_part, goals_part) = (part_of(&source, "20"), part_of(&source, "4"));
    touched.push(&goals_part);
    let doc = f.finish(&touched);
    let (height, cells) = heights(&doc, &goals_part, 0);
    assert_eq!(height, 15389 - 1240);
    let first: Vec<CellHeight> = cells.into_iter().filter(|c| c.0 == 0).collect();
    assert!(first.iter().all(|c| (c.2, c.3) == (1, 1120)), "{first:?}");
    // 49936, two rows of 2505 more and three less. The first stage's label
    // stored one row's height and keeps it while it covers several.
    let (height, cells) = heights(&doc, &schedule_part, 0);
    assert_eq!(height, 49936 - 2505);
    assert!(cells.contains(&(2, 0, 3, 2505)), "{cells:?}");
    let all = lines(&doc);
    assert!(all.contains(&"연구 윤리\t6".to_string()));
    assert!(all.contains(&"예산 편성".to_string()));
    assert!(!all.iter().any(|l| l.contains("연구 과제별 세부 목표 설정")));
}

/// 활동지: fill the name box, extend one question table, drop the next one.
#[test]
fn worksheet_questions_are_added_and_removed() {
    let mut f = Form::open("problem-answer-reference");
    let all = f.paragraphs();
    let tables = f.tables();
    let find = |s: &str| all.iter().find(|p| text(p).starts_with(s)).expect(s);
    let whole = |p: &Value, new: &str| {
        step(
            "text.replace",
            json!({"target":id(p),
            "range":{"start":0,"end":p["graphemeCount"]},"text":new}),
        )
    };
    f.batch(vec![
        whole(find("6학년   반"), "6학년 3반 (  12 )번"),
        whole(find("이름 :"), "이름 : ( 김하늘 )"),
        step(
            "text.replaceAll",
            json!({"find":"지구촌","text":"마을",
            "scope":tables[0]}),
        ),
        step(
            "table.insertRow",
            json!({"target":tables[1],"index":9,"count":2}),
        ),
    ]);
    let (a, b) = (
        id(&f.cell(&tables[1], 9, 0)),
        id(&f.cell(&tables[1], 10, 0)),
    );
    let second = find("▶ 두 번째");
    f.refuses(
        "paragraph.delete",
        json!({"target":id(second),"count":2}),
        "paragraph_holds_table",
    );
    f.batch(vec![
        step(
            "cell.setText",
            json!({"target":a,"text":"자매가 준 교훈은 ㅇ ㄱ 이다."}),
        ),
        step(
            "cell.setText",
            json!({"target":b,"paragraphs":["첫째 줄","둘째 줄"],
            "allowParagraphCountChange":true}),
        ),
        step("table.delete", json!({"target":tables[2]})),
        step("paragraph.delete", json!({"target":id(second),"count":2})),
    ]);
    let doc = f.finish(&[SECTION]);
    let all = lines(&doc);
    for s in [
        "이름 : ( 김하늘 )",
        "자매가 준 교훈은 ㅇ ㄱ 이다.",
        "둘째 줄",
    ] {
        assert!(all.contains(&s.to_string()), "{s}");
    }
    let second = |l: &&String| l.starts_with("▶ 두 번째 영화를");
    let source = Form::open("problem-answer-reference").paragraphs();
    let before = source.iter().filter(|p| text(p).starts_with("▶ 두 번째"));
    assert_eq!(all.iter().filter(second).count(), before.count() - 1);
}

/// IRB 서식: not a Hancom file. It has no header and its tables stand outside
/// any paragraph, so only the plain lines can be edited; everything else is
/// refused as advertised and nothing is half done.
#[test]
fn headerless_form_takes_plain_text_only() {
    let mut f = Form::open("irb-sample");
    let detail = f.refuses(
        "form.fill",
        json!({"values":{"연구책임자":"김하늘"}}),
        "form_fill_rejected",
    );
    assert_eq!(detail["failures"][0]["reason"], "no_cell_geometry");
    for cell in f.all(json!({"kind":"cell"})) {
        let edit = &cell["edits"]["cell.setText"];
        assert_eq!(edit["available"], false);
        f.refuses(
            "cell.setText",
            json!({"target":id(&cell),"text":"내용"}),
            edit["reason"].as_str().unwrap(),
        );
    }
    let title = f.paragraphs()[0].clone();
    for command in ["paragraph.insert", "paragraph.format"] {
        assert_eq!(title["edits"][command]["available"], false, "{command}");
    }
    let r = f.send(
        "text.format",
        json!({"target":id(&title),"props":{"bold":true}}),
    );
    assert!(!r.ok);
    f.ok(
        "text.replaceAll",
        json!({"find":"연구계획서","text":"연구계획서(수정)"}),
    );
    let path = f.root.join("done.hwpx");
    f.read("document.export", json!({"path":path}));
    let doc = Document::open(fs::read(path).unwrap(), &Limits::default()).unwrap();
    assert!(lines(&doc)[0].starts_with("연구계획서(수정)"));
    f.ok("history.undo", json!({}));
    let path = f.root.join("undone.hwpx");
    f.read("document.export", json!({"path":path}));
    assert!(fs::read(path).unwrap() == f.source);
}
