//! Read-only query commands tests: document.stats, section.list, note.list.

mod common;

use hae_diag::{Code, Limits};
use hae_exec::{ResponseEnvelope, SessionExecutor};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

fn fixture_path(rel: &str) -> PathBuf {
    common::fixture(rel)
}

/// Local documents are never part of the checkout. The directory must be an
/// explicit plain absolute path accepted by the product; it is not
/// canonicalized or otherwise rewritten here.
fn local_dir() -> PathBuf {
    let dir = std::env::var_os("HAE_LOCAL_DOCUMENTS_DIR")
        .or_else(|| std::env::var_os("HAE_EDITABLE_INPUT_DIR"))
        .unwrap_or_else(|| {
            panic!(
                "local document tests are ignored by default; set HAE_LOCAL_DOCUMENTS_DIR \
                 (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"
            )
        });
    let path = PathBuf::from(dir);
    assert!(
        path.is_absolute(),
        "HAE_LOCAL_DOCUMENTS_DIR must be an absolute plain path: {}",
        path.display()
    );
    assert!(
        path.is_dir(),
        "HAE_LOCAL_DOCUMENTS_DIR must be an existing directory: {}",
        path.display()
    );
    path
}

fn local_document(name: &str) -> PathBuf {
    let path = local_dir().join(name);
    assert!(
        path.is_file(),
        "local document missing: {} (from HAE_LOCAL_DOCUMENTS_DIR)",
        path.display()
    );
    path
}

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Tmp {
        Tmp(common::temp_dir(tag))
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn open_session(doc_path: &Path) -> (Tmp, SessionExecutor) {
    let tmp = Tmp::new("hae-ro-queries-");
    let input_dir = doc_path.parent().unwrap();
    let mut exec = SessionExecutor::new(input_dir, &tmp.0, Limits::default()).unwrap();
    let r = exec.call("document.open", json!({"path": doc_path}), None, false);
    assert!(r.ok, "document.open failed: {:?}", r.diagnostics);
    (tmp, exec)
}

fn query(exec: &mut SessionExecutor, command: &str, params: Value) -> Value {
    let response = exec.call(command, params, None, false);
    assert!(response.ok, "{command}: {:?}", response.diagnostics);
    response.result.unwrap()
}

fn code_of(response: &ResponseEnvelope) -> Code {
    assert!(!response.ok, "expected an error response: {response:?}");
    response.diagnostics[0].code
}

fn first_node(exec: &mut SessionExecutor, kind: &str) -> String {
    let response = exec.call("element.query", json!({ "kind": kind }), None, false);
    assert!(response.ok, "{kind}: {:?}", response.diagnostics);
    response.result.unwrap()["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_owned()
}

const HEADER: &str = r##"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?><hh:head xmlns:hh="http://www.hancom.co.kr/hwpml/2011/head" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" version="1.2" secCnt="1"><hh:refList><hh:charProperties itemCnt="1"><hh:charPr id="0"/></hh:charProperties><hh:paraProperties itemCnt="1"><hh:paraPr id="0"><hh:align horizontal="LEFT" vertical="BASELINE"/><hh:lineSpacing type="PERCENT" value="160"/></hh:paraPr></hh:paraProperties><hh:styles itemCnt="1"><hh:style id="0"/></hh:styles><hh:borderFills itemCnt="1"><hh:borderFill id="1"><hh:leftBorder type="SOLID"/><hh:rightBorder type="SOLID"/><hh:topBorder type="SOLID"/><hh:bottomBorder type="SOLID"/></hh:borderFill></hh:borderFills></hh:refList></hh:head>"##;

/// Rebuild the minimal valid base package with a synthetic section body.
fn hwpx(section: &str) -> Vec<u8> {
    let base = include_bytes!("../../../tests/fixtures/adversarial/valid_base.hwpx").to_vec();
    let limits = Limits::default();
    let archive = hae_zip::Archive::open(base, &limits).unwrap();
    let mut plan = hae_zip::keep_all(&archive);
    for item in &mut plan {
        match item {
            hae_zip::OutEntry::Keep(n) if n == "Contents/section0.xml" => {
                *item =
                    hae_zip::OutEntry::Replace(n.clone(), std::sync::Arc::from(section.as_bytes()));
            }
            hae_zip::OutEntry::Keep(n) if n == "Contents/header.xml" => {
                *item =
                    hae_zip::OutEntry::Replace(n.clone(), std::sync::Arc::from(HEADER.as_bytes()));
            }
            _ => {}
        }
    }
    hae_zip::write(&archive, &plan).unwrap()
}

fn stats_cell(text: &str, col: u32) -> String {
    format!(
        r#"<hp:tc borderFillIDRef="1" hasMargin="0"><hp:cellAddr rowAddr="0" colAddr="{col}"/><hp:cellSpan rowSpan="1" colSpan="1"/><hp:cellSz width="1000" height="500"/><hp:subList><hp:p id="0" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>{text}</hp:t></hp:run></hp:p></hp:subList></hp:tc>"#
    )
}

fn stats_memo_field(id: &str, number: u32, author: &str) -> String {
    format!(
        r#"<hp:ctrl><hp:fieldBegin id="9{number:03}" type="MEMO" name="" editable="1" fieldid="777"><hp:parameters cnt="3" name=""><hp:stringParam name="ID">{id}</hp:stringParam><hp:integerParam name="Number">{number}</hp:integerParam><hp:stringParam name="Author">{author}</hp:stringParam></hp:parameters><hp:subList id="" textDirection="HORIZONTAL" lineWrap="BREAK" vertAlign="TOP" linkListIDRef="0" linkListNextIDRef="0" textWidth="0" textHeight="0" hasTextRef="0" hasNumRef="0"/></hp:fieldBegin></hp:ctrl>"#
    )
}

/// One section with exactly three top-level paragraphs:
///
/// * a plain paragraph;
/// * a 1x2 table (two cells, one paragraph each);
/// * a paragraph with one equation, one HYPERLINK field, two MEMO fields,
///   one footnote (one body paragraph), and one endnote (one body paragraph).
///
/// Independent counts: sections=1, top-level paragraphs=3, paragraphs=7
/// (3 top-level + 2 cell + 2 note bodies), tables=1, cells=2, equations=1,
/// fields=3 (1 HYPERLINK + 2 MEMO), footnotes=1, endnotes=1, notes=2, memos=2,
/// total nodes=12.
fn stats_section() -> String {
    format!(
        r#"<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hc="http://www.hancom.co.kr/hwpml/2011/core"><hp:p id="1" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>본문 첫 문단.</hp:t></hp:run><hp:linesegarray/></hp:p><hp:p id="2" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:tbl rowCnt="1" colCnt="2" cellSpacing="0" borderFillIDRef="1"><hp:outMargin left="0" right="0" top="0" bottom="0"/><hp:inMargin left="0" right="0" top="0" bottom="0"/><hp:tr>{c0}{c1}</hp:tr></hp:tbl></hp:run><hp:linesegarray/></hp:p><hp:p id="3" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>식 </hp:t><hp:equation version="1.0"><hp:script>a_1^2</hp:script></hp:equation><hp:ctrl><hp:fieldBegin id="4001" type="HYPERLINK" name="" editable="0" fieldid="5001"><hp:parameters cnt="1" name=""><hp:stringParam name="Path">https://example.invalid</hp:stringParam></hp:parameters></hp:fieldBegin></hp:ctrl><hp:t>링크</hp:t><hp:ctrl><hp:fieldEnd beginIDRef="4001" fieldid="5001"/></hp:ctrl>{memo1}{memo2}<hp:ctrl><hp:footNote number="1"><hp:subList><hp:p id="0" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>각주 본문.</hp:t></hp:run></hp:p></hp:subList></hp:footNote></hp:ctrl><hp:ctrl><hp:endNote number="1"><hp:subList><hp:p id="0" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>미주 본문.</hp:t></hp:run></hp:p></hp:subList></hp:endNote></hp:ctrl></hp:run><hp:linesegarray/></hp:p></hs:sec>"#,
        c0 = stats_cell("셀 하나", 0),
        c1 = stats_cell("셀 둘", 1),
        memo1 = stats_memo_field("memo1", 4, "홍길동"),
        memo2 = stats_memo_field("memo2", 5, "이순신"),
    )
}

/// One body paragraph holding a footnote and an endnote, each with one body
/// paragraph of its own.
const NOTE_SECTION: &str = r#"<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hc="http://www.hancom.co.kr/hwpml/2011/core"><hp:p id="1" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>본문 첫 문단.</hp:t><hp:ctrl><hp:footNote number="1"><hp:subList><hp:p id="0" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>각주 본문.</hp:t></hp:run></hp:p></hp:subList></hp:footNote></hp:ctrl><hp:ctrl><hp:endNote number="1"><hp:subList><hp:p id="0" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>미주 본문.</hp:t></hp:run></hp:p></hp:subList></hp:endNote></hp:ctrl></hp:run><hp:linesegarray/></hp:p><hp:p id="2" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>둘째 문단.</hp:t></hp:run><hp:linesegarray/></hp:p></hs:sec>"#;

#[test]
#[ignore = "local documents: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_document_stats_full_document() {
    let doc = local_document("04_complex.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let r = exec.call("document.stats", json!({}), None, false);
    assert!(r.ok, "document.stats failed: {:?}", r.diagnostics);
    let res = r.result.unwrap();

    assert_eq!(res["revision"], 0);
    assert!(res["scope"].is_null());
    assert_eq!(res["sections"], 1);
    assert_eq!(res["topLevelParagraphs"], 19);
    assert_eq!(res["paragraphs"], 113);
    assert_eq!(res["tables"], 2);
    assert_eq!(res["cells"], 6);
    assert_eq!(res["pictures"], 0);
    assert_eq!(res["equations"], 15);
    assert_eq!(res["fields"], 6);
    assert_eq!(res["footnotes"], 1);
    assert_eq!(res["endnotes"], 1);
    assert_eq!(res["notes"], 2);
    assert_eq!(res["memos"], 2);
    assert!(res["totalChars"].as_u64().unwrap() > 0);
    assert_eq!(res["totalNodes"], 137);
}

#[test]
#[ignore = "local documents: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_document_stats_scoped_to_section() {
    let doc = local_document("04_complex.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let qr = exec.call("element.query", json!({"kind": "section"}), None, false);
    let sec_id = qr.result.unwrap()["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_string();

    let r = exec.call("document.stats", json!({"scope": sec_id}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let res = r.result.unwrap();

    assert_eq!(res["scope"], sec_id);
    assert_eq!(res["sections"], 1);
    assert_eq!(res["paragraphs"], 113);
    assert_eq!(res["tables"], 2);
    assert_eq!(res["cells"], 6);
    assert_eq!(res["equations"], 15);
    assert_eq!(res["fields"], 6);
    assert_eq!(res["footnotes"], 1);
    assert_eq!(res["endnotes"], 1);
}

#[test]
#[ignore = "local documents: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_document_stats_scoped_to_table() {
    let doc = local_document("04_complex.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let qr = exec.call("element.query", json!({"kind": "table"}), None, false);
    let tbl_id = qr.result.unwrap()["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_string();

    let r = exec.call("document.stats", json!({"scope": tbl_id}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let res = r.result.unwrap();

    assert_eq!(res["scope"], tbl_id);
    assert_eq!(res["sections"], 0);
    assert_eq!(res["topLevelParagraphs"], 0);
    assert_eq!(res["tables"], 1);
    assert!(res["cells"].as_u64().unwrap() >= 2);
    assert!(res["paragraphs"].as_u64().unwrap() >= 2);
}

#[test]
#[ignore = "local documents: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_document_stats_scoped_to_paragraph() {
    let doc = local_document("04_complex.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let qr = exec.call(
        "element.query",
        json!({"kind": "paragraph", "textContains": "명령·규칙"}),
        None,
        false,
    );
    let para_id = qr.result.unwrap()["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_string();

    let r = exec.call("document.stats", json!({"scope": para_id}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let res = r.result.unwrap();

    assert_eq!(res["scope"], para_id);
    assert_eq!(res["sections"], 0);
    assert_eq!(res["tables"], 0);
    assert_eq!(res["cells"], 0);
    assert_eq!(res["paragraphs"], 1);
    assert_eq!(res["totalNodes"], 1);
}

#[test]
#[ignore = "local documents: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_document_stats_invalid_scope_not_found() {
    let doc = local_document("04_complex.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let r = exec.call(
        "document.stats",
        json!({"scope": "n-nonexistent"}),
        None,
        false,
    );
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::TargetNotFound);
}

#[test]
#[ignore = "local documents: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_document_stats_invalid_scope_kind() {
    let doc = local_document("04_complex.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let qr = exec.call("element.query", json!({"kind": "equation"}), None, false);
    let eq_id = qr.result.unwrap()["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_string();

    let r = exec.call("document.stats", json!({"scope": eq_id}), None, false);
    assert!(!r.ok);
    assert_eq!(r.diagnostics[0].code, Code::InvalidRequest);
}

/// Independent literal counts from the synthetic section XML above: all
/// principal node kinds and every accepted scope are covered without asking
/// `document.inspect` or `element.query` what the expected totals are.
#[test]
fn document_stats_counts_synthetic_all_kinds_and_scopes() {
    let dir = Tmp::new("hae-stats-synthetic-");
    let source = dir.0.join("stats.hwpx");
    fs::write(&source, hwpx(&stats_section())).unwrap();
    let mut exec = SessionExecutor::new(&dir.0, &dir.0, Limits::default()).unwrap();
    let opened = exec.call("document.open", json!({ "path": &source }), None, false);
    assert!(opened.ok, "{:?}", opened.diagnostics);

    let full = query(&mut exec, "document.stats", json!({}));
    assert_eq!(full["revision"], 0);
    assert!(full["scope"].is_null());
    assert_eq!(full["sections"], 1);
    assert_eq!(full["topLevelParagraphs"], 3);
    assert_eq!(full["paragraphs"], 7);
    assert_eq!(full["tables"], 1);
    assert_eq!(full["cells"], 2);
    assert_eq!(full["pictures"], 0);
    assert_eq!(full["equations"], 1);
    assert_eq!(full["fields"], 3);
    assert_eq!(full["footnotes"], 1);
    assert_eq!(full["endnotes"], 1);
    assert_eq!(full["notes"], 2);
    assert_eq!(full["memos"], 2);
    assert_eq!(full["totalNodes"], 12);
    assert!(full["totalChars"].as_u64().unwrap() > 0);

    let sec_id = first_node(&mut exec, "section");
    let section = query(&mut exec, "document.stats", json!({ "scope": &sec_id }));
    assert_eq!(section["scope"], sec_id);
    assert_eq!(section["sections"], 1);
    assert_eq!(section["topLevelParagraphs"], 3);
    assert_eq!(section["paragraphs"], 7);
    assert_eq!(section["tables"], 1);
    assert_eq!(section["cells"], 2);
    assert_eq!(section["equations"], 1);
    assert_eq!(section["fields"], 3);
    assert_eq!(section["notes"], 2);
    assert_eq!(section["memos"], 2);
    assert_eq!(section["totalNodes"], 12);

    let table_id = first_node(&mut exec, "table");
    let table = query(&mut exec, "document.stats", json!({ "scope": &table_id }));
    assert_eq!(table["scope"], table_id);
    assert_eq!(table["sections"], 0);
    assert_eq!(table["topLevelParagraphs"], 0);
    assert_eq!(table["tables"], 1);
    assert_eq!(table["cells"], 2);
    assert_eq!(table["paragraphs"], 2);
    assert_eq!(table["totalNodes"], 5);

    let cell_id = first_node(&mut exec, "cell");
    let cell = query(&mut exec, "document.stats", json!({ "scope": &cell_id }));
    assert_eq!(cell["scope"], cell_id);
    assert_eq!(cell["sections"], 0);
    assert_eq!(cell["tables"], 0);
    assert_eq!(cell["cells"], 1);
    assert_eq!(cell["paragraphs"], 1);
    assert_eq!(cell["totalNodes"], 2);

    let para_id = first_node(&mut exec, "paragraph");
    let paragraph = query(&mut exec, "document.stats", json!({ "scope": &para_id }));
    assert_eq!(paragraph["scope"], para_id);
    assert_eq!(paragraph["sections"], 0);
    assert_eq!(paragraph["tables"], 0);
    assert_eq!(paragraph["cells"], 0);
    assert_eq!(paragraph["paragraphs"], 1);
    assert_eq!(paragraph["totalNodes"], 1);

    let missing = exec.call(
        "document.stats",
        json!({ "scope": "n-nonexistent" }),
        None,
        false,
    );
    assert_eq!(code_of(&missing), Code::TargetNotFound);

    let eq_id = first_node(&mut exec, "equation");
    let equation = exec.call("document.stats", json!({ "scope": eq_id }), None, false);
    assert_eq!(code_of(&equation), Code::InvalidRequest);
}

/// Literal public-corpus counts inspected independently from the raw tracked
/// section XML (28 sections; 637 top-level / 1012 total paragraphs; 8 tables;
/// 308 cells; 18 pictures; 3 fields; no equations, notes, or memos).
#[test]
fn document_stats_reports_independent_public_corpus_counts() {
    let doc = fixture_path("tests/fixtures/corpus/research-school-plan-reference.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let full = query(&mut exec, "document.stats", json!({}));
    assert_eq!(full["revision"], 0);
    assert!(full["scope"].is_null());
    assert_eq!(full["sections"], 28);
    assert_eq!(full["topLevelParagraphs"], 637);
    assert_eq!(full["paragraphs"], 1012);
    assert_eq!(full["tables"], 8);
    assert_eq!(full["cells"], 308);
    assert_eq!(full["pictures"], 18);
    assert_eq!(full["equations"], 0);
    assert_eq!(full["fields"], 3);
    assert_eq!(full["footnotes"], 0);
    assert_eq!(full["endnotes"], 0);
    assert_eq!(full["notes"], 0);
    assert_eq!(full["memos"], 0);
    assert_eq!(full["totalNodes"], 1374);
    assert!(full["totalChars"].as_u64().unwrap() > 0);

    // Section 0 holds 35 top-level / 41 total paragraphs, one table with six
    // cells, and one picture.
    let sec_id = first_node(&mut exec, "section");
    let section = query(&mut exec, "document.stats", json!({ "scope": &sec_id }));
    assert_eq!(section["scope"], sec_id);
    assert_eq!(section["sections"], 1);
    assert_eq!(section["topLevelParagraphs"], 35);
    assert_eq!(section["paragraphs"], 41);
    assert_eq!(section["tables"], 1);
    assert_eq!(section["cells"], 6);
    assert_eq!(section["pictures"], 1);
    assert_eq!(section["equations"], 0);
    assert_eq!(section["fields"], 0);
    assert_eq!(section["totalNodes"], 50);

    let table_id = first_node(&mut exec, "table");
    let table = query(&mut exec, "document.stats", json!({ "scope": &table_id }));
    assert_eq!(table["scope"], table_id);
    assert_eq!(table["sections"], 0);
    assert_eq!(table["topLevelParagraphs"], 0);
    assert_eq!(table["tables"], 1);
    assert_eq!(table["cells"], 6);
    assert_eq!(table["paragraphs"], 6);
    assert_eq!(table["totalNodes"], 13);

    // A leaf paragraph (no nested header/footer/note paragraphs) is the only
    // kind of paragraph whose scope contains exactly one node.
    let lookup = exec.call(
        "element.query",
        json!({ "kind": "paragraph", "textContains": "행복한 오늘" }),
        None,
        false,
    );
    assert!(lookup.ok, "{:?}", lookup.diagnostics);
    let para_id = lookup.result.unwrap()["matches"][0]["nodeId"]
        .as_str()
        .unwrap()
        .to_owned();
    let paragraph = query(&mut exec, "document.stats", json!({ "scope": &para_id }));
    assert_eq!(paragraph["scope"], para_id);
    assert_eq!(paragraph["sections"], 0);
    assert_eq!(paragraph["tables"], 0);
    assert_eq!(paragraph["cells"], 0);
    assert_eq!(paragraph["paragraphs"], 1);
    assert_eq!(paragraph["totalNodes"], 1);

    let missing = exec.call(
        "document.stats",
        json!({ "scope": "n-nonexistent" }),
        None,
        false,
    );
    assert_eq!(code_of(&missing), Code::TargetNotFound);

    // Three equations; an equation is not an accepted stats scope.
    let eq_doc = fixture_path("tests/fixtures/editing/equations.hwpx");
    let (_eq_tmp, mut eq_exec) = open_session(&eq_doc);
    let equations = query(&mut eq_exec, "document.stats", json!({}));
    assert_eq!(equations["sections"], 1);
    assert_eq!(equations["paragraphs"], 4);
    assert_eq!(equations["equations"], 3);
    assert_eq!(equations["totalNodes"], 8);
    let eq_id = first_node(&mut eq_exec, "equation");
    let equation = eq_exec.call("document.stats", json!({ "scope": eq_id }), None, false);
    assert_eq!(code_of(&equation), Code::InvalidRequest);
}

#[test]
fn test_section_list_returns_all_sections_and_spine_order() {
    let doc = fixture_path("tests/fixtures/corpus/research-school-plan-reference.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let r = exec.call("section.list", json!({}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let res = r.result.unwrap();

    assert_eq!(res["revision"], 0);
    assert_eq!(res["total"], 28);
    let list = res["sections"].as_array().unwrap();
    assert_eq!(list.len(), 28);

    for (i, sec) in list.iter().enumerate() {
        assert_eq!(sec["section"], i);
        assert!(!sec["nodeId"].as_str().unwrap().is_empty());
        assert!(sec["paragraphs"].as_u64().unwrap() > 0);
    }
}

#[test]
#[ignore = "local documents: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_section_list_explicit_paper_and_column_settings() {
    let doc = local_document("04_complex.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let r = exec.call("section.list", json!({}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let res = r.result.unwrap();

    assert_eq!(res["total"], 1);
    let sec = &res["sections"][0];
    assert_eq!(sec["section"], 0);
    assert_eq!(sec["page"]["source"], "explicit");
    assert_eq!(sec["page"]["orientation"], "portrait");
    assert_eq!(sec["page"]["rawOrientation"], "WIDELY");
    assert_eq!(sec["page"]["width"], 59528);
    assert_eq!(sec["page"]["height"], 84186);

    let margin = &sec["page"]["margin"];
    assert_eq!(margin["left"], 8504);
    assert_eq!(margin["right"], 8504);
    assert_eq!(margin["top"], 5668);
    assert_eq!(margin["bottom"], 4252);
    assert_eq!(margin["header"], 4252);
    assert_eq!(margin["footer"], 4252);
    assert_eq!(margin["gutter"], 0);

    assert_eq!(sec["column"]["source"], "explicit");
    assert_eq!(sec["column"]["colCount"], 1);
    assert_eq!(sec["column"]["colType"], "NEWSPAPER");
    assert_eq!(sec["column"]["layout"], "LEFT");
}

/// Explicit values inspected from the tracked `editing/section.hwpx` section
/// XML: two sections, A4-like size 59528x84186, margins 8504/8504/5668/4252,
/// header/footer 4252, gutter 0, and a one-column NEWSPAPER/LEFT column
/// setting. The second section is the same skeleton with `landscape="NARROWLY"`.
#[test]
fn section_list_reports_explicit_settings_from_public_section_fixture() {
    let doc = fixture_path("tests/fixtures/editing/section.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let res = query(&mut exec, "section.list", json!({}));
    assert_eq!(res["revision"], 0);
    assert_eq!(res["total"], 2);
    let list = res["sections"].as_array().unwrap();
    assert_eq!(list.len(), 2);

    let sec = &list[0];
    assert_eq!(sec["section"], 0);
    assert_eq!(sec["paragraphs"], 2);
    assert_eq!(sec["topLevelParagraphs"], 2);
    assert_eq!(sec["page"]["source"], "explicit");
    assert_eq!(sec["page"]["orientation"], "portrait");
    assert_eq!(sec["page"]["rawOrientation"], "WIDELY");
    assert_eq!(sec["page"]["width"], 59528);
    assert_eq!(sec["page"]["height"], 84186);
    let margin = &sec["page"]["margin"];
    assert_eq!(margin["left"], 8504);
    assert_eq!(margin["right"], 8504);
    assert_eq!(margin["top"], 5668);
    assert_eq!(margin["bottom"], 4252);
    assert_eq!(margin["header"], 4252);
    assert_eq!(margin["footer"], 4252);
    assert_eq!(margin["gutter"], 0);
    assert_eq!(sec["column"]["source"], "explicit");
    assert_eq!(sec["column"]["colCount"], 1);
    assert_eq!(sec["column"]["colType"], "NEWSPAPER");
    assert_eq!(sec["column"]["layout"], "LEFT");

    let second = &list[1];
    assert_eq!(second["section"], 1);
    assert_eq!(second["paragraphs"], 2);
    assert_eq!(second["page"]["source"], "explicit");
    assert_eq!(second["page"]["orientation"], "landscape");
    assert_eq!(second["page"]["rawOrientation"], "NARROWLY");
    assert_eq!(second["page"]["width"], 59528);
    assert_eq!(second["page"]["margin"]["left"], 8504);
}

#[test]
fn test_section_list_unspecified_fallback_when_secpr_missing() {
    let doc = fixture_path("tests/fixtures/corpus/irb-sample.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let r = exec.call("section.list", json!({}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let res = r.result.unwrap();

    assert_eq!(res["total"], 1);
    let sec = &res["sections"][0];
    assert_eq!(sec["page"]["source"], "unspecified");
    assert!(sec["page"]["orientation"].is_null());
    assert!(sec["page"]["width"].is_null());
    assert!(sec["page"]["height"].is_null());
    assert!(sec["page"]["margin"].is_null());
    assert_eq!(sec["column"]["source"], "unspecified");
    assert!(sec["column"]["colCount"].is_null());
}

#[test]
fn test_section_list_cursor_pagination() {
    let doc = fixture_path("tests/fixtures/corpus/research-school-plan-reference.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let r1 = exec.call("section.list", json!({"limit": 10}), None, false);
    assert!(r1.ok, "{:?}", r1.diagnostics);
    let res1 = r1.result.unwrap();
    assert_eq!(res1["sections"].as_array().unwrap().len(), 10);
    assert_eq!(res1["nextCursor"], "0:10");

    let r2 = exec.call(
        "section.list",
        json!({"limit": 10, "cursor": "0:10"}),
        None,
        false,
    );
    assert!(r2.ok, "{:?}", r2.diagnostics);
    let res2 = r2.result.unwrap();
    assert_eq!(res2["sections"].as_array().unwrap().len(), 10);
    assert_eq!(res2["sections"][0]["section"], 10);
    assert_eq!(res2["nextCursor"], "0:20");

    let r3 = exec.call(
        "section.list",
        json!({"limit": 10, "cursor": "0:20"}),
        None,
        false,
    );
    assert!(r3.ok, "{:?}", r3.diagnostics);
    let res3 = r3.result.unwrap();
    assert_eq!(res3["sections"].as_array().unwrap().len(), 8);
    assert_eq!(res3["sections"][0]["section"], 20);
    assert!(res3["nextCursor"].is_null());
}

#[test]
#[ignore = "local documents: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_note_list_returns_footnotes_and_endnotes_with_references() {
    let doc = local_document("04_complex.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let r = exec.call("note.list", json!({}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let res = r.result.unwrap();

    assert_eq!(res["revision"], 0);
    assert_eq!(res["total"], 2);
    let notes = res["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 2);

    let fn_note = notes
        .iter()
        .find(|n| n["kind"] == "footnote")
        .expect("footnote present");
    assert_eq!(fn_note["number"], 1);
    assert!(fn_note["text"].as_str().unwrap().contains("이것은 각주."));
    assert!(!fn_note["paragraphNodeId"].as_str().unwrap().is_empty());
    assert!(!fn_note["referenceParagraphNodeId"]
        .as_str()
        .unwrap()
        .is_empty());

    let en_note = notes
        .iter()
        .find(|n| n["kind"] == "endnote")
        .expect("endnote present");
    assert_eq!(en_note["number"], 1);
    assert!(en_note["text"].as_str().unwrap().contains("이건 미주"));
    assert!(!en_note["paragraphNodeId"].as_str().unwrap().is_empty());
    assert!(!en_note["referenceParagraphNodeId"]
        .as_str()
        .unwrap()
        .is_empty());
}

#[test]
#[ignore = "local documents: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_note_list_filter_by_kind() {
    let doc = local_document("04_complex.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let r_fn = exec.call("note.list", json!({"kind": "footnote"}), None, false);
    assert!(r_fn.ok, "{:?}", r_fn.diagnostics);
    let res_fn = r_fn.result.unwrap();
    assert_eq!(res_fn["total"], 1);
    assert_eq!(res_fn["notes"][0]["kind"], "footnote");

    let r_en = exec.call("note.list", json!({"kind": "endnote"}), None, false);
    assert!(r_en.ok, "{:?}", r_en.diagnostics);
    let res_en = r_en.result.unwrap();
    assert_eq!(res_en["total"], 1);
    assert_eq!(res_en["notes"][0]["kind"], "endnote");
}

#[test]
#[ignore = "local documents: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_note_list_cursor_pagination() {
    let doc = local_document("04_complex.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let r1 = exec.call("note.list", json!({"limit": 1}), None, false);
    assert!(r1.ok, "{:?}", r1.diagnostics);
    let res1 = r1.result.unwrap();
    assert_eq!(res1["notes"].as_array().unwrap().len(), 1);
    assert_eq!(res1["nextCursor"], "0:1");
    assert_eq!(res1["total"], 2);

    let r2 = exec.call(
        "note.list",
        json!({"limit": 1, "cursor": "0:1"}),
        None,
        false,
    );
    assert!(r2.ok, "{:?}", r2.diagnostics);
    let res2 = r2.result.unwrap();
    assert_eq!(res2["notes"].as_array().unwrap().len(), 1);
    assert!(res2["nextCursor"].is_null());
}

#[test]
fn test_note_list_empty_for_document_without_notes() {
    let doc = fixture_path("tests/fixtures/corpus/ref_empty.hwpx");
    let (_tmp, mut exec) = open_session(&doc);

    let r = exec.call("note.list", json!({}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let res = r.result.unwrap();
    assert_eq!(res["total"], 0);
    assert!(res["notes"].as_array().unwrap().is_empty());
    assert!(res["nextCursor"].is_null());
}

/// Independent synthetic coverage for both note kinds, the kind filter, and
/// cursor paging; the text and numbers are the literal values in
/// `NOTE_SECTION`.
#[test]
fn note_list_reads_synthetic_footnote_and_endnote() {
    let dir = Tmp::new("hae-notes-synthetic-");
    let source = dir.0.join("notes.hwpx");
    fs::write(&source, hwpx(NOTE_SECTION)).unwrap();
    let mut exec = SessionExecutor::new(&dir.0, &dir.0, Limits::default()).unwrap();
    let opened = exec.call("document.open", json!({ "path": &source }), None, false);
    assert!(opened.ok, "{:?}", opened.diagnostics);

    let all = query(&mut exec, "note.list", json!({}));
    assert_eq!(all["revision"], 0);
    assert_eq!(all["total"], 2);
    assert_eq!(all["nextCursor"], Value::Null);
    let notes = all["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0]["kind"], "footnote");
    assert_eq!(notes[1]["kind"], "endnote");
    for (note, text) in notes.iter().zip(["각주 본문.", "미주 본문."]) {
        assert_eq!(note["number"], 1);
        assert_eq!(note["rawNumber"], "1");
        assert_eq!(note["text"], text);
        let paragraph = note["paragraphNodeId"].as_str().unwrap();
        let reference = note["referenceParagraphNodeId"].as_str().unwrap();
        assert!(!paragraph.is_empty());
        assert!(!reference.is_empty());
        // The note body paragraph is a distinct node from its reference.
        assert_ne!(paragraph, reference);
        let get = query(&mut exec, "element.get", json!({ "target": paragraph }));
        assert_eq!(get["text"], text);
    }

    let footnotes = query(&mut exec, "note.list", json!({ "kind": "footnote" }));
    assert_eq!(footnotes["total"], 1);
    assert_eq!(footnotes["notes"][0]["kind"], "footnote");
    assert_eq!(footnotes["notes"][0]["text"], "각주 본문.");
    let endnotes = query(&mut exec, "note.list", json!({ "kind": "endnote" }));
    assert_eq!(endnotes["total"], 1);
    assert_eq!(endnotes["notes"][0]["kind"], "endnote");
    assert_eq!(endnotes["notes"][0]["text"], "미주 본문.");

    let page1 = query(&mut exec, "note.list", json!({ "limit": 1 }));
    assert_eq!(page1["total"], 2);
    assert_eq!(page1["notes"].as_array().unwrap().len(), 1);
    assert_eq!(page1["notes"][0]["kind"], "footnote");
    assert_eq!(page1["nextCursor"], "0:1");
    let page2 = query(
        &mut exec,
        "note.list",
        json!({ "cursor": "0:1", "limit": 1 }),
    );
    assert_eq!(page2["notes"].as_array().unwrap().len(), 1);
    assert_eq!(page2["notes"][0]["kind"], "endnote");
    assert!(page2["nextCursor"].is_null());
}

#[test]
#[ignore = "local documents: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_readonly_commands_preserve_document_and_export_bytes_identically() {
    let doc = local_document("04_complex.hwpx");
    let (tmp, mut exec) = open_session(&doc);

    let out1 = tmp.0.join("export1.hwpx");
    let r_exp1 = exec.call("document.export", json!({"path": out1}), None, false);
    assert!(r_exp1.ok, "export1 failed: {:?}", r_exp1.diagnostics);
    let bytes_before = fs::read(&out1).unwrap();

    // Run multiple read-only queries in sequence
    let _ = exec.call("document.stats", json!({}), None, false);
    let _ = exec.call("document.stats", json!({"scope": "n-dummy"}), None, false);
    let _ = exec.call("section.list", json!({}), None, false);
    let _ = exec.call("section.list", json!({"limit": 1}), None, false);
    let _ = exec.call("note.list", json!({}), None, false);
    let _ = exec.call("note.list", json!({"kind": "footnote"}), None, false);

    let out2 = tmp.0.join("export2.hwpx");
    let r_exp2 = exec.call("document.export", json!({"path": out2}), None, false);
    assert!(r_exp2.ok, "export2 failed: {:?}", r_exp2.diagnostics);
    let bytes_after = fs::read(&out2).unwrap();

    // Export bytes must be byte-for-byte identical before and after
    assert_eq!(bytes_before, bytes_after);

    // Export bytes must be byte-for-byte identical to the original input file
    let original_bytes = fs::read(&doc).unwrap();
    assert_eq!(bytes_before, original_bytes);

    // Document revision must stay 0
    assert_eq!(exec.current_revision().unwrap(), 0);
}

/// The engine export of an unmodified tracked public document, before and
/// after every read-only query, must equal the original package bytes.
#[test]
fn readonly_queries_preserve_public_document_bytes() {
    let doc = fixture_path("tests/fixtures/corpus/research-school-plan-reference.hwpx");
    let (tmp, mut exec) = open_session(&doc);
    let original = fs::read(&doc).unwrap();

    let out1 = tmp.0.join("public-before.hwpx");
    let export1 = exec.call("document.export", json!({ "path": out1 }), None, false);
    assert!(export1.ok, "export1 failed: {:?}", export1.diagnostics);
    let before = fs::read(&out1).unwrap();
    assert_eq!(before, original);

    query(&mut exec, "document.stats", json!({}));
    let invalid_scope = exec.call("document.stats", json!({ "scope": "n-dummy" }), None, false);
    assert_eq!(code_of(&invalid_scope), Code::TargetNotFound);
    query(&mut exec, "section.list", json!({}));
    query(&mut exec, "section.list", json!({ "limit": 2 }));
    query(&mut exec, "note.list", json!({}));
    query(&mut exec, "note.list", json!({ "kind": "footnote" }));

    let out2 = tmp.0.join("public-after.hwpx");
    let export2 = exec.call("document.export", json!({ "path": out2 }), None, false);
    assert!(export2.ok, "export2 failed: {:?}", export2.diagnostics);
    let after = fs::read(&out2).unwrap();
    assert_eq!(after, before);
    assert_eq!(after, original);
    assert_eq!(exec.current_revision().unwrap(), 0);
    assert_eq!(
        exec.call("history.undo", json!({}), Some(0), false)
            .diagnostics[0]
            .code,
        Code::HistoryEmpty
    );
}

/// Human inspection output only; this function has no assertions and is not
/// coverage. The local document is read only when deliberately opted in.
#[test]
#[ignore = "human diagnostics: set HAE_LOCAL_DOCUMENTS_DIR (or HAE_EDITABLE_INPUT_DIR) and run with --ignored"]
fn test_print_real_document_summaries() {
    let docs = [
        ("04_complex.hwpx", local_document("04_complex.hwpx")),
        (
            "research-school-plan-reference.hwpx",
            fixture_path("tests/fixtures/corpus/research-school-plan-reference.hwpx"),
        ),
    ];

    for (name, path) in docs {
        println!("==================================================");
        println!("DOCUMENT: {}", name);
        println!("==================================================");
        let (_tmp, mut exec) = open_session(&path);

        let stats = exec
            .call("document.stats", json!({}), None, false)
            .result
            .unwrap();
        println!("--- document.stats ---");
        println!("{}", serde_json::to_string_pretty(&stats).unwrap());

        let sections = exec
            .call("section.list", json!({"limit": 2}), None, false)
            .result
            .unwrap();
        println!(
            "--- section.list (limit 2 of total {}) ---",
            sections["total"]
        );
        println!("{}", serde_json::to_string_pretty(&sections).unwrap());

        let notes = exec
            .call("note.list", json!({}), None, false)
            .result
            .unwrap();
        println!("--- note.list (total {}) ---", notes["total"]);
        println!("{}", serde_json::to_string_pretty(&notes).unwrap());
    }
}
