//! `element.query` with `includeText`, and `text.format` without `range`.
mod common;

use hae_diag::{Code, Limits};
use hae_exec::{ResponseEnvelope, SessionExecutor};
use hae_model::Document;
use hae_verify::{verify_archive, VerifyOperation};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, sync::Arc};

const TAB: &str = r#"<hp:tab width="100" leader="3" type="2"/>"#;

fn open(bytes: &[u8]) -> Document {
    Document::open(bytes.to_vec(), &Limits::default()).unwrap()
}
fn part(doc: &Document, name: &str) -> String {
    String::from_utf8(doc.state.get(name).unwrap().to_vec()).unwrap()
}
fn repack(doc: &Document, entry: &str, xml: String) -> Vec<u8> {
    let mut state = doc.state.clone();
    assert!(state.set(entry, Arc::from(xml.into_bytes())));
    let plan = hae_package::zip_plan(&doc.original, &state).unwrap();
    hae_zip::write(&doc.original, &plan).unwrap()
}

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
impl Case {
    fn open(source: &[u8], limits: Limits) -> Self {
        let root = common::temp_dir("hae-whole-");
        let path = root.join("case.hwpx");
        fs::write(&path, source).unwrap();
        let mut exec = SessionExecutor::new(&root, &root, limits).unwrap();
        let r = exec.call("document.open", json!({"path":path}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        Self {
            exec,
            root,
            source: source.to_vec(),
            version: 0,
            serial: 0,
        }
    }
    fn new(paragraphs: &[&str], section: impl Fn(String) -> String, limits: Limits) -> Self {
        let root = common::temp_dir("hae-whole-src-");
        let path = root.join("base.hwpx");
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let r = exec.call(
            "document.create",
            json!({"path":path,"paragraphs":paragraphs}),
            None,
            false,
        );
        assert!(r.ok, "{:?}", r.diagnostics);
        let doc = open(&fs::read(&path).unwrap());
        let entry = doc.info.sections[0].clone();
        let source = repack(&doc, &entry, section(part(&doc, &entry)));
        fs::remove_dir_all(root).unwrap();
        Self::open(&source, limits)
    }
    fn plain(paragraphs: &[&str]) -> Self {
        Self::new(paragraphs, |s| s, Limits::default())
    }
    fn send(&mut self, command: &str, params: Value, dry: bool) -> ResponseEnvelope {
        let r = self.exec.call(command, params, Some(self.version), dry);
        if r.ok && !dry {
            self.version = r.result.as_ref().unwrap()["afterVersion"].as_u64().unwrap();
        }
        r
    }
    fn ok(&mut self, command: &str, params: Value) -> Value {
        let r = self.send(command, params, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        r.result.unwrap()
    }
    fn ask(&mut self, command: &str, params: Value) -> ResponseEnvelope {
        self.exec.call(command, params, None, false)
    }
    fn read(&mut self, command: &str, params: Value) -> Value {
        let r = self.ask(command, params);
        assert!(r.ok, "{:?}", r.diagnostics);
        r.result.unwrap()
    }
    fn query(&mut self, params: Value) -> Value {
        self.read("element.query", params)
    }
    /// The `i`th paragraph of the document.
    fn para(&mut self, i: usize) -> String {
        self.query(json!({"kind":"paragraph"}))["matches"][i]["nodeId"]
            .as_str()
            .unwrap()
            .into()
    }
    fn export(&mut self) -> Vec<u8> {
        self.serial += 1;
        let path = self.root.join(format!("out-{}.hwpx", self.serial));
        self.read("document.export", json!({"path":path}));
        fs::read(path).unwrap()
    }
    fn section(&mut self) -> String {
        let doc = open(&self.export());
        part(&doc, &doc.info.sections[0])
    }
    fn undo(&mut self) {
        self.ok("history.undo", json!({}));
    }
    /// Refused alone and inside a batch, with nothing changed.
    fn refuses(&mut self, params: Value, code: Code, reason: Option<&str>) {
        let before = self.export();
        let other = self.para(1);
        for (command, params) in [
            ("text.format", params.clone()),
            (
                "command.batch",
                json!({"steps":[
                    {"command":"text.format","params":{"target":other,"props":{"bold":true}}},
                    {"command":"text.format","params":params}]}),
            ),
        ] {
            let r = self.send(command, params, false);
            assert!(!r.ok);
            assert_eq!(r.diagnostics[0].code, code, "{:?}", r.diagnostics);
            assert_eq!(r.diagnostics[0].reason.as_deref(), reason);
        }
        assert_eq!(self.export(), before);
    }
}
fn texts(v: &Value) -> Vec<&str> {
    v["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["text"].as_str().unwrap())
        .collect()
}

#[test]
fn paragraph_matches_carry_the_text_element_get_returns() {
    let long = "가나다라 e\u{301} 👩‍👩‍👧 ".repeat(40);
    let mut c = Case::new(
        &["owner", "A&B \"q\"", &long, ""],
        |s| s.replace("A&amp;B", &format!("A&amp;{TAB}B")),
        Limits::default(),
    );
    let v = c.query(json!({"kind":"paragraph","includeText":true}));
    assert_eq!(v["total"], 4);
    assert!(v["nextCursor"].is_null());
    assert_eq!(texts(&v)[1..], ["A&\tB \"q\"", &long, ""]);
    for m in v["matches"].as_array().unwrap() {
        let got = c.read("element.get", json!({"target":m["nodeId"]}));
        assert_eq!(m["text"], got["text"]);
        assert_eq!(m["graphemeCount"], got["graphemeCount"]);
        assert_eq!(m["textTruncated"], false);
        assert!(m.get("textContinuation").is_none());
        // The rest of the match is the outline of an ordinary query.
        for (k, x) in got["outline"].as_object().unwrap() {
            assert_eq!(&m[k], x, "{k}");
        }
    }
    // textContains still selects, and the offsets address text.format.
    let v = c.query(json!({"textContains":"q","includeText":true}));
    let m = &v["matches"][0];
    let at = m["text"].as_str().unwrap().find('q').unwrap();
    c.ok(
        "text.format",
        json!({"target":m["nodeId"],"range":{"start":at,"end":at+1},"props":{"bold":true}}),
    );
    assert!(c.section().contains("<hp:t>q</hp:t>"));
}

#[test]
fn requests_without_the_new_fields_are_unchanged_and_others_page() {
    let mut c = Case::plain(&["a", "b", "c"]);
    for q in [json!({}), json!({"kind":"paragraph","includeText":false})] {
        let v = c.query(q);
        let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        let mut keys = keys;
        keys.sort();
        assert_eq!(
            keys,
            ["documentId", "matches", "revision", "unalignedMatches"]
        );
        let m = v["matches"].as_array().unwrap().last().unwrap();
        assert!(m.get("text").is_none() && m.get("textTruncated").is_none());
    }
    // Paging without text returns the same outlines.
    let all = c.query(json!({"kind":"paragraph"}))["matches"].clone();
    let one = c.query(json!({"kind":"paragraph","limit":2}));
    assert_eq!(
        one["matches"].as_array().unwrap()[..],
        all.as_array().unwrap()[..2]
    );
    assert_eq!(one["nextCursor"], "0:2");
    let two = c.query(json!({"kind":"paragraph","cursor":one["nextCursor"]}));
    assert_eq!(two["matches"][0], all[2]);
    assert!(two["nextCursor"].is_null());
    assert_eq!(
        c.query(json!({"kind":"paragraph","cursor":"0:99"}))["matches"],
        json!([])
    );

    for (params, code) in [
        (json!({"limit":0}), Code::InvalidRequest),
        (json!({"limit":501}), Code::InvalidRequest),
        (json!({"includeText":"yes"}), Code::InvalidRequest),
        (json!({"cursor":"x"}), Code::InvalidRequest),
        (json!({"cursor":"0:x"}), Code::InvalidRequest),
        (json!({"cursor":"1:0"}), Code::VersionConflict),
        // A grapheme offset only continues a paragraph read with its text.
        (
            json!({"kind":"paragraph","cursor":"0:0:0"}),
            Code::InvalidRequest,
        ),
        (
            json!({"kind":"section","includeText":true,"cursor":"0:0:0"}),
            Code::InvalidRequest,
        ),
        (
            json!({"kind":"paragraph","includeText":true,"cursor":"0:0:1"}),
            Code::InvalidRequest,
        ),
        (
            json!({"kind":"paragraph","includeText":true,"cursor":"0:0:0:0"}),
            Code::InvalidRequest,
        ),
    ] {
        let r = c.ask("element.query", params.clone());
        assert!(!r.ok, "{params}");
        assert_eq!(r.diagnostics[0].code, code, "{params}");
    }
    // A cursor of an older revision is refused after an edit.
    let target = c.para(1);
    c.ok(
        "text.format",
        json!({"target":target,"props":{"bold":true}}),
    );
    let r = c.ask("element.query", json!({"cursor":"0:1"}));
    assert_eq!(r.diagnostics[0].code, Code::VersionConflict);
}

#[test]
fn cell_matches_carry_their_paragraphs() {
    let mut c = Case::plain(&["owner", "x"]);
    let target = c.para(1);
    c.ok(
        "table.insert",
        json!({"target":target,"position":"after","rows":1,"columns":2,"width":20000,"rowHeight":1500,
            "cells":[["왼쪽","오른쪽"]]}),
    );
    let v = c.query(json!({"kind":"cell","includeText":true}));
    assert_eq!(v["total"], 2);
    let m = &v["matches"][0];
    assert!(m.get("text").is_none());
    assert_eq!(m["textTruncated"], false);
    assert_eq!(m["paragraphs"].as_array().unwrap().len(), 1);
    assert_eq!(m["paragraphs"][0]["text"], "왼쪽");
    assert_eq!(m["paragraphs"][0]["graphemeCount"], 2);
    // The paragraph id is directly usable.
    let id = m["paragraphs"][0]["nodeId"].clone();
    c.ok("text.format", json!({"target":id,"props":{"bold":true}}));
    // Other kinds have no text of their own.
    let v = c.query(json!({"kind":"table","includeText":true}));
    assert!(v["matches"][0].get("textTruncated").is_none());
}

fn small() -> Limits {
    Limits {
        max_response_bytes: 48 * 1024,
        max_request_bytes: 1024,
        ..Limits::default()
    }
}
const BUDGET: usize = (48 * 1024 - 1024 - 4096) / 3;

#[test]
fn pages_shrink_to_the_byte_budget_and_lose_nothing() {
    let long: Vec<String> = (0..30).map(|i| format!("{i}:").repeat(1000)).collect();
    let refs: Vec<&str> = long.iter().map(String::as_str).collect();
    let mut c = Case::new(&refs, |s| s, small());
    let mut seen = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let v = c.query(json!({"kind":"paragraph","includeText":true,"limit":500,"cursor":cursor}));
        assert!(serde_json::to_vec(&v).unwrap().len() <= BUDGET);
        assert_eq!(v["total"], 30);
        let page = texts(&v);
        assert!(!page.is_empty() && page.len() < 30);
        assert!(v["matches"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["textTruncated"] == false));
        seen.extend(page.into_iter().map(str::to_string));
        cursor = v["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    assert_eq!(seen, long);
}

#[test]
fn an_oversized_paragraph_is_flagged_and_its_continuation_reads_the_rest() {
    // Quotes double in JSON; the family emoji must never be split.
    let huge = "\"가👩‍👩‍👧".repeat(2500);
    let mut c = Case::new(&["owner", "앞", &huge, "뒤"], |s| s, small());
    let base = json!({"kind":"paragraph","includeText":true});
    let first = c.query(base.clone());
    // It is left for its own page, and the neighbours stay reachable.
    assert_eq!(texts(&first), ["owner", "앞"]);
    let mut q = base.clone();
    q["cursor"] = first["nextCursor"].clone();
    let v = c.query(q.clone());
    assert_eq!(v["matches"].as_array().unwrap().len(), 1);
    q["cursor"] = v["nextCursor"].clone();
    assert_eq!(texts(&c.query(q)), ["뒤"]);

    let mut m = v["matches"][0].clone();
    assert_eq!(m["graphemeCount"], 7500);
    assert!(m.get("textStart").is_none());
    let mut text = String::new();
    let mut parts = 0;
    loop {
        parts += 1;
        text.push_str(m["text"].as_str().unwrap());
        if m["textTruncated"] == false {
            break;
        }
        assert!(huge.starts_with(&text));
        let next = m["textContinuation"].clone();
        let v = c.read(next["command"].as_str().unwrap(), next["params"].clone());
        assert!(serde_json::to_vec(&v).unwrap().len() <= BUDGET);
        assert_eq!(v["matches"][0]["nodeId"], m["nodeId"]);
        m = v["matches"][0].clone();
        assert_eq!(
            m["textStart"].as_u64().unwrap() as usize,
            text.matches(['"', '가', '👧']).count()
        );
    }
    assert!(parts > 2);
    assert_eq!(text, huge);
}

#[test]
fn one_grapheme_larger_than_a_page_does_not_loop() {
    let huge = format!("a{}", "\u{301}".repeat(20_000));
    let mut c = Case::new(&["owner", &huge], |s| s, small());
    let v = c.query(json!({"kind":"paragraph","includeText":true,"cursor":"0:1"}));
    let m = &v["matches"][0];
    assert_eq!(
        (&m["text"], &m["textTruncated"]),
        (&json!(""), &json!(true))
    );
    let next = &m["textContinuation"];
    assert_eq!(next["command"], "element.get");
    let got = c.read("element.get", next["params"].clone());
    assert_eq!(got["text"], huge);
}

#[test]
fn an_oversized_cell_keeps_whole_paragraphs_and_continues_by_paragraph() {
    let mut c = Case::plain(&["owner", "x"]);
    let target = c.para(1);
    c.ok(
        "table.insert",
        json!({"target":target,"position":"after","rows":1,"columns":1,"width":20000,"rowHeight":1500}),
    );
    let cell = c.query(json!({"kind":"cell"}))["matches"][0]["nodeId"].clone();
    let wanted: Vec<String> = (0..12).map(|i| format!("{i}-").repeat(1000)).collect();
    c.ok(
        "cell.setText",
        json!({"target":cell,"paragraphs":wanted,"allowParagraphCountChange":true,
            "paragraphSources":vec![0; 12]}),
    );
    let mut c = Case::open(&c.export(), small());
    let v = c.query(json!({"kind":"cell","includeText":true}));
    let m = &v["matches"][0];
    assert_eq!(m["textTruncated"], true);
    let mut got: Vec<String> = m["paragraphs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["text"].as_str().unwrap().into())
        .collect();
    assert!(!got.is_empty() && got.len() < 12);
    let next = m["textContinuation"].clone();
    let mut params = next["params"].clone();
    loop {
        let v = c.read(next["command"].as_str().unwrap(), params.clone());
        got.extend(texts(&v).into_iter().map(str::to_string));
        if v["nextCursor"].is_null() {
            break;
        }
        params["cursor"] = v["nextCursor"].clone();
    }
    assert_eq!(got, wanted);
}

#[test]
fn omitted_range_formats_every_run_and_equals_the_explicit_range() {
    let split = |s: String| {
        s.replace(
            "<hp:t>본문 A&amp;B</hp:t>",
            "<hp:t>본문 </hp:t></hp:run><hp:run charPrIDRef=\"0\"><hp:t>A&amp;B</hp:t>",
        )
    };
    let mut c = Case::new(
        &["owner", "본문 A&B", "본문 A&B 아님"],
        split,
        Limits::default(),
    );
    let target = c.para(1);
    let whole = json!({"target":target,"props":{"bold":true}});
    let dry = c.send("text.format", whole.clone(), true);
    assert!(dry.ok, "{:?}", dry.diagnostics);
    assert_eq!(c.export(), c.source);

    let r = c.ok("text.format", whole.clone());
    assert_eq!(r["intents"][0]["range"], json!({"start":0,"end":6}));
    assert_eq!(r["resourceChanges"][0]["action"], "added");
    let implicit = c.export();
    // A second paragraph reuses the shape; repeating it changes nothing.
    let other = c.para(2);
    let r = c.ok("text.format", json!({"target":other,"props":{"bold":true}}));
    assert_eq!(r["resourceChanges"][0]["action"], "reused");
    assert_eq!(c.ok("text.format", whole.clone())["outcome"], "noop");
    c.undo();
    assert_eq!(c.export(), implicit);
    c.undo();
    assert_eq!(c.export(), c.source);

    let mut explicit = whole;
    explicit["range"] = json!({"start":0,"end":6});
    c.ok("text.format", explicit);
    assert_eq!(c.export(), implicit);
}

#[test]
fn a_batch_formats_the_paragraph_as_the_previous_step_left_it() {
    let mut c = Case::plain(&["owner", "짧다", ""]);
    let (short, empty) = (c.para(1), c.para(2));
    let steps = json!({"steps":[
        {"command":"text.replace","params":{"target":short,"range":{"start":2,"end":2},"text":" 그리고 길다"}},
        {"command":"text.format","params":{"target":short,"props":{"bold":true}}},
        {"command":"text.replace","params":{"target":empty,"range":{"start":0,"end":0},"text":"채움"}},
        {"command":"text.format","params":{"target":empty,"props":{"bold":true}}}]});
    c.ok("command.batch", steps);
    assert_eq!(c.version, 1);
    let s = c.section();
    let run = |text: &str| {
        let at = s.find(&format!("<hp:t>{text}</hp:t>")).unwrap();
        s[..at].rsplit("<hp:run ").next().unwrap().to_string()
    };
    assert_eq!(run("짧다 그리고 길다"), run("채움"));
    assert_ne!(run("채움"), run("owner"));
    c.undo();
    assert_eq!(c.export(), c.source);
}

#[test]
fn omitted_range_refuses_what_it_cannot_format() {
    let field = r#"<hp:ctrl><hp:fieldBegin id="7" type="HYPERLINK" name="" editable="0" dirty="0" zorder="-1" fieldid="7"/></hp:ctrl>"#;
    let mut c = Case::new(
        &["owner", "본문", "", "탭AB", "필드AB"],
        |s| {
            s.replace("탭AB", &format!("탭A{TAB}B")).replace(
                "<hp:t>필드AB</hp:t>",
                &format!("<hp:t>필드A</hp:t>{field}<hp:t>B</hp:t>"),
            )
        },
        Limits::default(),
    );
    let bold = |target: &str| json!({"target":target,"props":{"bold":true}});
    let (empty, tab, linked) = (c.para(2), c.para(3), c.para(4));
    c.refuses(bold(&empty), Code::InvalidRange, Some("empty_paragraph"));
    c.refuses(
        bold(&tab),
        Code::RangeCrossesControl,
        Some("range_crosses_control"),
    );
    let mut keep = bold(&linked);
    keep["controls"] = json!("preserve");
    c.refuses(
        keep,
        Code::RangeCrossesControl,
        Some("field_boundary_in_range"),
    );
    // An incomplete or empty range is still a mistake, never "everything".
    let mut bad = bold(&tab);
    bad["range"] = json!({"start":0});
    c.refuses(bad.clone(), Code::InvalidRequest, None);
    bad["range"] = json!({"start":0,"end":0});
    c.refuses(bad, Code::InvalidRange, None);

    let mut keep = bold(&tab);
    keep["controls"] = json!("preserve");
    c.ok("text.format", keep);
    assert_eq!(c.section().matches(TAB).count(), 1);
    c.undo();
    assert_eq!(c.export(), c.source);
}

/// Paragraph 1 is "- 본문 끝": plain, red, italic, plain; paragraph 2 repeats it.
fn mixed_shapes() -> Case {
    let mut c = Case::plain(&["owner", "- 본문 끝", "- 본문 끝"]);
    for i in [1, 2] {
        let target = c.para(i);
        for (a, b, props) in [
            (1, 2, json!({"textColor":"#FF0000"})),
            (2, 4, json!({"italic":true})),
        ] {
            c.ok(
                "text.format",
                json!({"target":target,"range":{"start":a,"end":b},"props":props}),
            );
        }
    }
    Case::open(&c.export(), Limits::default())
}

#[test]
fn omitted_range_clones_each_distinct_source_shape_once() {
    let mut c = mixed_shapes();
    let (first, second) = (c.para(1), c.para(2));
    let whole = |t: &str| json!({"target":t,"props":{"heightHwpunit":1230}});
    let dry = c.send("text.format", whole(&first), true);
    assert!(dry.ok, "{:?}", dry.diagnostics);
    assert_eq!(c.export(), c.source);

    let r = c.ok("text.format", whole(&first));
    let actions = |r: &Value| -> Vec<(String, String)> {
        r["resourceChanges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| {
                (
                    x["resourceId"].as_str().unwrap().into(),
                    x["action"].as_str().unwrap().into(),
                )
            })
            .collect()
    };
    let added = actions(&r);
    // Four runs, three shapes: the plain one is cloned once.
    assert_eq!(added.len(), 3);
    assert!(added.iter().all(|(_, a)| a == "added"));
    let result = c.export();
    let r = c.ok("text.format", whole(&second));
    let reused = actions(&r);
    assert_eq!(reused.len(), 3);
    assert!(reused
        .iter()
        .zip(&added)
        .all(|(r, a)| r.0 == a.0 && r.1 == "reused"));
    assert_eq!(c.ok("text.format", whole(&first))["outcome"], "noop");
    c.undo();
    assert_eq!(c.export(), result);
    c.undo();
    assert_eq!(c.export(), c.source);

    // Exactly what formatting shape by shape gives.
    let steps: Vec<_> = [(0, 1), (1, 2), (2, 4), (4, 6)]
        .iter()
        .map(|(a, b)| {
            let mut p = whole(&first);
            p["range"] = json!({"start":a,"end":b});
            json!({"command":"text.format","params":p})
        })
        .collect();
    c.ok("command.batch", json!({"steps":steps}));
    assert_eq!(c.export(), result);
    c.undo();
    // In a batch it is one undo unit too, and the second step reuses.
    let steps = json!({"steps":[
        {"command":"text.format","params":whole(&first)},
        {"command":"text.format","params":whole(&second)}]});
    c.ok("command.batch", steps);
    c.undo();
    assert_eq!(c.export(), c.source);

    // An explicit range still adds at most one definition.
    let mut explicit = whole(&first);
    explicit["range"] = json!({"start":0,"end":6});
    c.refuses(
        explicit,
        Code::Unsupported,
        Some("multiple_charPr_required"),
    );
}

#[test]
fn the_verifier_derives_the_same_set_of_new_shapes() {
    let mut c = mixed_shapes();
    let target = c.para(1);
    let r = c.ok(
        "text.format",
        json!({"target":target,"props":{"heightHwpunit":1230}}),
    );
    let ids: Vec<String> = r["resourceChanges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["resourceId"].as_str().unwrap().into())
        .collect();
    let bytes = c.export();
    let original = open(&c.source);
    let entry = original.info.sections[0].clone();
    let check = |bytes: &[u8], range: Value| {
        let op: VerifyOperation = serde_json::from_value(json!({"op":"text.format",
            "entry":entry,"path":[1],"range":range,"props":{"heightHwpunit":1230},"preserve":false}))
        .unwrap();
        verify_archive(&original.original, bytes, &[op], &Limits::default()).map(|_| ())
    };
    check(&bytes, Value::Null).unwrap();
    assert!(check(&bytes, json!({"start":0,"end":6})).is_err());

    let doc = open(&bytes);
    let header_name = doc.info.header.clone().unwrap();
    let (section, header) = (part(&doc, &entry), part(&doc, &header_name));
    let reference = |id: &str| format!("charPrIDRef=\"{id}\"");
    let refused = |name: &str, from: &str, to: &str| {
        let xml = if name == entry { &section } else { &header };
        assert!(xml.contains(from), "{from}");
        let forged = repack(&doc, name, xml.replacen(from, to, 1));
        assert!(check(&forged, Value::Null).is_err(), "{from} -> {to}");
    };
    // The wrong one of the new shapes, a run left alone, an altered clone.
    refused(&entry, &reference(&ids[1]), &reference(&ids[2]));
    refused(&entry, &reference(&ids[0]), &reference("0"));
    let clone = |id: &str| {
        let at = header.find(&format!("<hh:charPr id=\"{id}\"")).unwrap();
        let end = at + header[at..].find("</hh:charPr>").unwrap() + "</hh:charPr>".len();
        &header[at..end]
    };
    let red = clone(&ids[1]);
    assert!(red.contains("#FF0000"));
    refused(&header_name, red, &red.replace("#FF0000", "#FF0001"));
    refused(&header_name, red, "");
    refused(&header_name, red, &format!("{red}{red}"));
}

#[test]
fn whole_paragraphs_of_real_documents_are_formatted_and_undone() {
    for name in ["bodojaryo-reference", "gyehoek-reference"] {
        let path = format!(
            "{}/../../tests/fixtures/corpus/{name}.hwpx",
            env!("CARGO_MANIFEST_DIR")
        );
        let mut c = Case::open(&fs::read(path).unwrap(), Limits::default());
        let untouched = c.export();
        let v = c.query(json!({"kind":"paragraph","includeText":true,"limit":30}));
        let mut several = Vec::new();
        for m in v["matches"].as_array().unwrap() {
            if m["graphemeCount"] == 0 {
                continue;
            }
            let params =
                json!({"target":m["nodeId"],"props":{"heightHwpunit":1230},"controls":"preserve"});
            let r = c.send("text.format", params.clone(), true);
            if !r.ok {
                // Only content that no split could format may remain refused.
                let d = &r.diagnostics[0];
                assert_ne!(d.code, Code::VerifyFailed, "{d:?}");
                assert_ne!(d.reason.as_deref(), Some("multiple_charPr_required"));
                continue;
            }
            let changes = r.result.unwrap()["resourceChanges"].clone();
            if changes.as_array().unwrap().len() > 1 {
                several.push(json!({"command":"text.format","params":params}));
            }
        }
        assert!(several.len() >= 3, "{name}: {}", several.len());
        several.truncate(10);
        c.ok("command.batch", json!({"steps":several}));
        c.undo();
        assert_eq!(c.export(), untouched);
    }
}

#[test]
fn raw_control_characters_are_refused_as_content_not_as_a_failed_verification() {
    let mut c = Case::new(
        &["owner", "본문", "날A탭B", "참A조B", "줄A끝B", "섞A임B"],
        |s| {
            s.replace("날A탭B", "날A\tB")
                .replace("참A조B", "참A&#x9;B")
                .replace("줄A끝B", "줄A\nB")
                .replace("섞A임B", &format!("섞A{TAB}B\tC"))
        },
        Limits::default(),
    );
    for i in 2..6 {
        let target = c.para(i);
        for controls in ["reject", "preserve"] {
            for range in [Value::Null, json!({"start":0,"end":4})] {
                if i == 5 && !range.is_null() {
                    continue;
                }
                let mut p = json!({"target":target,"props":{"bold":true},"controls":controls});
                if !range.is_null() {
                    p["range"] = range;
                }
                c.refuses(
                    p,
                    Code::UnsupportedContentInRange,
                    Some("raw_control_character"),
                );
            }
        }
        // The text around the character is still formattable.
        c.ok(
            "text.format",
            json!({"target":target,"range":{"start":0,"end":2},"props":{"bold":true}}),
        );
        c.undo();
    }
    assert_eq!(c.export(), c.source);
}

#[test]
fn the_verifier_counts_the_whole_paragraph_itself() {
    let mut c = Case::plain(&["owner", "본문 e\u{301}👩‍👩‍👧", "다음"]);
    let target = c.para(1);
    c.ok(
        "text.format",
        json!({"target":target,"props":{"bold":true}}),
    );
    let whole = c.export();
    c.undo();
    c.ok(
        "text.format",
        json!({"target":target,"range":{"start":0,"end":4},"props":{"bold":true}}),
    );
    let partial = c.export();

    let original = open(&c.source);
    let entry = original.info.sections[0].clone();
    let check = |bytes: &[u8], p: usize, bold: bool| {
        let op: VerifyOperation = serde_json::from_value(json!({"op":"text.format",
            "entry":entry,"path":[p],"range":null,"props":{"bold":bold},"preserve":false}))
        .unwrap();
        verify_archive(&original.original, bytes, &[op], &Limits::default()).map(|_| ())
    };
    check(&whole, 1, true).unwrap();
    assert!(check(&partial, 1, true).is_err());
    assert!(check(&whole, 2, true).is_err());
    assert!(check(&whole, 1, false).is_err());
    assert!(check(&c.source, 1, true).is_err());
    let doc = open(&whole);
    let xml = part(&doc, &entry);
    assert!(xml.contains("<hp:t>다음</hp:t>"));
    let forged = repack(&doc, &entry, xml.replace("다음", "다른"));
    assert!(check(&forged, 1, true).is_err());
}

#[test]
fn described_schemas_match_the_behaviour() {
    let mut c = Case::plain(&["a"]);
    let d = c.read("command.describe", json!({"command":"text.format"}));
    let text = d.to_string();
    assert!(text.contains("omit it to format the whole paragraph"));
    let schema = |v: &Value| {
        v.get("inputSchema")
            .or_else(|| v.get("paramsSchema"))
            .cloned()
            .unwrap_or_else(|| panic!("{v}"))
    };
    assert_eq!(schema(&d)["required"], json!(["target", "props"]));
    let d = c.read("command.describe", json!({"command":"element.query"}));
    let limit = &schema(&d)["properties"]["limit"];
    assert_eq!(
        (&limit["minimum"], &limit["maximum"]),
        (&json!(1), &json!(500))
    );
}
