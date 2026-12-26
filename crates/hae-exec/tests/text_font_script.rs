//! `text.format` props `font` and `script` through the executor, the
//! independent save verifier and exact Undo.
mod common;

use hae_diag::{Code, Limits};
use hae_exec::{ResponseEnvelope, SessionExecutor};
use hae_model::Document;
use hae_verify::{verify_archive, VerifyOperation};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, sync::Arc};

/// Defined for HANGUL (id 3) and LATIN (id 1) only.
const FACE: &str = "R&D 돋움";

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

fn add_font(header: &str, lang: &str, id: &str, face: &str) -> String {
    let at = header.find(&format!("lang=\"{lang}\"")).unwrap();
    let end = at + header[at..].find("</hh:fontface>").unwrap();
    format!(
        "{}<hh:font id=\"{id}\" face=\"{face}\" type=\"TTF\" isEmbedded=\"0\"/>{}",
        &header[..end],
        &header[end..]
    )
    .replacen(
        &format!("lang=\"{lang}\" fontCnt=\"1\""),
        &format!("lang=\"{lang}\" fontCnt=\"2\""),
        1,
    )
}
fn two_language_face(header: String) -> String {
    let h = add_font(&header, "HANGUL", "3", "R&amp;D 돋움");
    add_font(&h, "LATIN", "1", "R&amp;D 돋움")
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
fn open(bytes: &[u8]) -> Document {
    Document::open(bytes.to_vec(), &Limits::default()).unwrap()
}

impl Case {
    fn new(header: impl Fn(String) -> String) -> Self {
        Self::with_section(header, |s| s)
    }
    fn with_section(header: impl Fn(String) -> String, section: impl Fn(String) -> String) -> Self {
        let root = common::temp_dir("hae-font-");
        let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let base = root.join("base.hwpx");
        let r = exec.call(
            "document.create",
            json!({"path":base,"paragraphs":["owner","H2O 물","sibling"]}),
            None,
            false,
        );
        assert!(r.ok, "{:?}", r.diagnostics);
        let doc = open(&fs::read(&base).unwrap());
        let name = doc.info.header.clone().unwrap();
        let doc = open(&repack(&doc, &name, header(part(&doc, &name))));
        let entry = doc.info.sections[0].clone();
        let source = repack(&doc, &entry, section(part(&doc, &entry)));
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
    fn para(&mut self, prefix: &str) -> String {
        let r = self
            .exec
            .call("element.query", json!({"kind":"paragraph"}), None, false);
        r.result.unwrap()["matches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["textPreview"].as_str().unwrap().starts_with(prefix))
            .unwrap()["nodeId"]
            .as_str()
            .unwrap()
            .into()
    }
    fn send(&mut self, command: &str, params: Value, dry: bool) -> ResponseEnvelope {
        let r = self.exec.call(command, params, Some(self.version), dry);
        if r.ok && !dry {
            self.version = r.result.as_ref().unwrap()["afterVersion"].as_u64().unwrap();
        }
        r
    }
    fn params(&mut self, start: usize, end: usize, props: Value) -> Value {
        json!({"target":self.para("H2O"),"range":{"start":start,"end":end},"props":props})
    }
    fn format(&mut self, start: usize, end: usize, props: Value) -> Value {
        let params = self.params(start, end, props);
        let r = self.send("text.format", params, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        r.result.unwrap()
    }
    /// Refused with this reason, and neither bytes nor revision move.
    fn refuses(&mut self, props: Value, reason: &str) -> Value {
        let before = self.export();
        let params = self.params(0, 1, props);
        let r = self.send("text.format", params.clone(), false);
        assert!(!r.ok);
        let d = &r.diagnostics[0];
        assert_eq!(d.code, Code::Unsupported, "{d:?}");
        assert_eq!(d.reason.as_deref(), Some(reason), "{d:?}");
        let batch = json!({"steps":[
            {"command":"text.format","params":self.params(0, 1, json!({"bold":true}))},
            {"command":"text.format","params":params}]});
        assert!(!self.send("command.batch", batch, false).ok);
        assert_eq!(self.export(), before);
        serde_json::to_value(d).unwrap()["detail"].clone()
    }
    fn export(&mut self) -> Vec<u8> {
        self.serial += 1;
        let path = self.root.join(format!("out-{}.hwpx", self.serial));
        let r = self
            .exec
            .call("document.export", json!({"path":path}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        fs::read(path).unwrap()
    }
    fn header(&mut self) -> String {
        let doc = open(&self.export());
        part(&doc, doc.info.header.as_ref().unwrap())
    }
    fn section(&mut self) -> String {
        let doc = open(&self.export());
        part(&doc, &doc.info.sections[0])
    }
    fn undo_all(&mut self) {
        while self.version > 0 {
            let r = self
                .exec
                .call("history.undo", json!({}), Some(self.version), false);
            if !r.ok {
                break;
            }
            self.version = r.result.unwrap()["afterVersion"].as_u64().unwrap();
        }
        let out = self.export();
        assert_eq!(out, self.source);
    }
}
fn last_char_pr(header: &str) -> &str {
    let at = header.rfind("<hh:charPr ").unwrap();
    &header[at..at + header[at..].find("</hh:charPr>").unwrap()]
}
fn char_prs(header: &str) -> usize {
    header.matches("<hh:charPr ").count()
}

#[test]
fn font_sets_only_languages_that_define_the_face_then_reuses_the_shape() {
    let mut c = Case::new(two_language_face);
    let before = c.header();
    let r = c.format(0, 1, json!({"font":FACE}));
    let intent = &r["intents"][0];
    assert_eq!(intent["fontLanguages"], json!(["hangul", "latin"]));
    assert_eq!(
        intent["fontLanguagesUnchanged"],
        json!(["hanja", "japanese", "other", "symbol", "user"])
    );
    assert_eq!(r["resourceChanges"][0]["action"], "added");
    let after = c.header();
    assert_eq!(char_prs(&after), char_prs(&before) + 1);
    assert!(after.contains(&format!(
        "<hh:charProperties itemCnt=\"{}\">",
        char_prs(&after)
    )));
    assert!(last_char_pr(&after).contains(
        r#"<hh:fontRef hangul="3" latin="1" hanja="0" japanese="0" other="0" symbol="0" user="0"/>"#
    ));
    // Font lists and every earlier definition are untouched.
    let fonts = |h: &str| h[..h.find("<hh:charProperties").unwrap()].to_string();
    assert_eq!(fonts(&after), fonts(&before));
    let s = c.section();
    assert!(s.contains("<hp:t>H</hp:t>") && s.contains("<hp:t>2O 물</hp:t>"));

    let r = c.format(2, 3, json!({"font":FACE}));
    assert_eq!(r["resourceChanges"][0]["action"], "reused");
    assert_eq!(c.header(), after);
    // Asking again for what is already there changes nothing.
    assert_eq!(c.format(2, 3, json!({"font":FACE}))["outcome"], "noop");
    c.undo_all();
}

#[test]
fn script_marks_are_exclusive_ordered_and_removable() {
    let mut c = Case::new(|h| h);
    let r = c.format(1, 2, json!({"script":"subscript"}));
    assert!(r["intents"][0].get("fontLanguages").is_none());
    let h = c.header();
    assert!(last_char_pr(&h).ends_with("<hh:subscript/>"), "{h}");

    c.format(1, 2, json!({"script":"superscript","bold":true}));
    let h = c.header();
    let shape = last_char_pr(&h);
    assert!(shape.ends_with("<hh:supscript/>") && !shape.contains("subscript"));
    assert!(shape.find("<hh:bold/>").unwrap() < shape.find("<hh:underline").unwrap_or(usize::MAX));

    let count = char_prs(&h);
    let r = c.format(1, 2, json!({"script":"normal","bold":false}));
    assert_eq!(r["resourceChanges"][0]["action"], "reused");
    assert_eq!(char_prs(&c.header()), count);
    c.undo_all();
}

#[test]
fn both_marks_in_the_source_shape_collapse_to_the_requested_one() {
    let both = |h: String| {
        h.replacen(
            "</hh:charPr>",
            "<hh:supscript/><hh:subscript/></hh:charPr>",
            1,
        )
    };
    for (script, kept) in [
        ("superscript", Some("<hh:supscript/>")),
        ("subscript", Some("<hh:subscript/>")),
        ("normal", None),
    ] {
        let mut c = Case::new(both);
        c.format(0, 2, json!({"script":script}));
        let h = c.header();
        let shape = last_char_pr(&h);
        assert_eq!(
            shape.matches("script/>").count(),
            usize::from(kept.is_some())
        );
        assert!(kept.is_none_or(|k| shape.contains(k)));
        c.undo_all();
    }
}

#[test]
fn dry_run_and_batch_share_one_undo() {
    let mut c = Case::new(two_language_face);
    let params = c.params(1, 2, json!({"font":FACE,"script":"subscript"}));
    let r = c.send("text.format", params.clone(), true);
    assert!(r.ok, "{:?}", r.diagnostics);
    assert_eq!(
        r.result.unwrap()["intents"][0]["fontLanguages"],
        json!(["hangul", "latin"])
    );
    assert_eq!(c.export(), c.source);

    let second = c.params(4, 5, json!({"font":FACE}));
    let r = c.send(
        "command.batch",
        json!({"steps":[
            {"command":"text.format","params":params},
            {"command":"text.format","params":second}]}),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    assert_eq!(c.version, 1);
    c.export();
    let r = c.exec.call("history.undo", json!({}), Some(1), false);
    assert!(r.ok);
    assert_eq!(c.export(), c.source);
}

#[test]
fn preserve_keeps_a_tab_inside_the_range() {
    const TAB: &str = r#"<hp:tab width="100" leader="3" type="2"/>"#;
    let mut c = Case::with_section(two_language_face, |s| {
        s.replace("H2O 물", &format!("H2O{TAB} 물"))
    });
    let mut params = c.params(0, 5, json!({"font":FACE,"script":"superscript"}));
    params["controls"] = json!("preserve");
    let r = c.send("text.format", params, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    assert_eq!(c.section().matches(TAB).count(), 1);
    c.undo_all();
}

#[test]
fn unknown_faces_list_what_is_available() {
    let mut c = Case::new(two_language_face);
    let d = c.refuses(json!({"font":"없는 글꼴"}), "font_not_in_document");
    assert_eq!(d["availableFonts"], json!(["함초롬바탕", FACE]));
    assert_eq!(d["availableFontCount"], 2);
    assert_eq!(d["availableFontsTruncated"], false);

    let mut c = Case::new(|mut h| {
        for i in 1..=80 {
            h = add_font(&h, "HANGUL", &i.to_string(), &format!("face-{i}"));
        }
        h.replacen(
            "lang=\"HANGUL\" fontCnt=\"2\"",
            "lang=\"HANGUL\" fontCnt=\"81\"",
            1,
        )
    });
    let d = c.refuses(json!({"font":"none"}), "font_not_in_document");
    assert_eq!(d["availableFonts"].as_array().unwrap().len(), 50);
    assert_eq!(d["availableFontCount"], 81);
    assert_eq!(d["availableFontsTruncated"], true);
}

#[test]
fn ambiguous_or_missing_structures_are_refused() {
    let mut c = Case::new(|h| add_font(&two_language_face(h), "LATIN", "9", "R&amp;D 돋움"));
    let d = c.refuses(json!({"font":FACE}), "font_ambiguous");
    assert_eq!(d["language"], "latin");
    assert_eq!(d["fontIds"], json!(["1", "9"]));
    assert_eq!(d["useCounts"], json!([0, 0]), "a tie is never guessed");
    // Another face is still usable in the same document.
    c.format(0, 1, json!({"font":"함초롬바탕","bold":true}));

    let mut c = Case::new(|h| add_font(&h, "LATIN", "0", "x"));
    c.refuses(json!({"font":"x"}), "font_shape");
    let mut c = Case::new(|h| {
        two_language_face(h).replace(
            "<hh:fontRef hangul=\"0\" latin=\"0\"",
            "<hh:fontRef hangul=\"0\"",
        )
    });
    c.refuses(json!({"font":FACE}), "charPr_shape");
    let mut c = Case::new(|h| h.replacen("</hh:charPr>", "<hh:supscript x=\"1\"/></hh:charPr>", 1));
    c.refuses(json!({"script":"normal"}), "charPr_shape");

    let mut c = Case::new(two_language_face);
    for props in [
        json!({"font":""}),
        json!({"font":1}),
        json!({"script":"super"}),
        json!({"fontRef":{"hangul":1}}),
    ] {
        let params = c.params(0, 1, props);
        let r = c.send("text.format", params, false);
        assert_eq!(r.diagnostics[0].code, Code::InvalidRequest);
    }
    assert_eq!(c.export(), c.source);
}

#[test]
fn style_list_font_names_are_exactly_what_text_format_accepts() {
    let mut c = Case::new(two_language_face);
    let list = |c: &mut Case, params: Value| {
        let r = c.exec.call("style.list", params, None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        r.result.unwrap()
    };
    let v = list(&mut c, json!({"kind":"fontFace"}));
    assert_eq!(v["total"], 2);
    let item = &v["items"][1];
    assert_eq!(item["kind"], "fontFace");
    assert_eq!(item["attributes"]["face"], FACE);
    assert_eq!(item["useCount"], 0);
    assert_eq!(
        item["fonts"],
        json!([{"language":"hangul","id":"3","face":FACE},{"language":"latin","id":"1","face":FACE}])
    );
    for item in v["items"].as_array().unwrap() {
        c.format(
            0,
            1,
            json!({"font":item["attributes"]["face"],"italic":true}),
        );
        c.undo_all();
    }
    c.format(0, 1, json!({"font":FACE}));
    assert_eq!(
        list(&mut c, json!({"kind":"fontFace"}))["items"][1]["useCount"],
        2
    );
    // The unfiltered listing keeps its previous contents.
    let all = list(&mut c, json!({"limit":500}));
    assert!(all["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["kind"] != "fontFace"));
}

#[test]
fn the_verifier_accepts_the_edit_and_refuses_forgeries() {
    let mut c = Case::new(two_language_face);
    c.format(0, 1, json!({"font":FACE,"script":"superscript"}));
    let good = c.export();
    let original = open(&c.source);
    let entry = original.info.sections[0].clone();
    let node = original
        .nodes
        .iter()
        .find(|n| original.para_text(n).is_ok_and(|p| p.text == "H2O 물"))
        .unwrap();
    let check = |bytes: &[u8], props: Value| {
        let op: VerifyOperation = serde_json::from_value(json!({"op":"text.format",
            "entry":entry,"path":original.doc_of(node).path(node.el),
            "range":{"start":0,"end":1},"props":props,"preserve":false}))
        .unwrap();
        verify_archive(&original.original, bytes, &[op], &Limits::default()).map(|_| ())
    };
    let asked = json!({"font":FACE,"script":"superscript"});
    check(&good, asked.clone()).unwrap();
    // A correct file for a different request is not accepted either.
    for other in [
        json!({"font":FACE}),
        json!({"script":"superscript"}),
        json!({"font":FACE,"script":"subscript"}),
        json!({"font":"함초롬바탕","script":"superscript"}),
        json!({"font":"absent","script":"superscript"}),
    ] {
        assert!(check(&good, other.clone()).is_err(), "{other}");
    }
    let doc = open(&good);
    let name = doc.info.header.clone().unwrap();
    let header = part(&doc, &name);
    for (from, to) in [
        ("hangul=\"3\" latin=\"1\"", "hangul=\"3\" latin=\"0\""),
        ("hangul=\"3\" latin=\"1\"", "hangul=\"0\" latin=\"1\""),
        (
            "hangul=\"3\" latin=\"1\" hanja=\"0\"",
            "hangul=\"3\" latin=\"1\" hanja=\"1\"",
        ),
        ("<hh:supscript/>", "<hh:subscript/>"),
        ("<hh:supscript/>", "<hh:supscript/><hh:subscript/>"),
        ("<hh:supscript/>", ""),
        ("id=\"3\" face=\"R&amp;D 돋움\"", "id=\"3\" face=\"forged\""),
    ] {
        assert_eq!(header.matches(from).count(), 1, "{from}");
        let forged = repack(&doc, &name, header.replace(from, to));
        assert!(check(&forged, asked.clone()).is_err(), "{from} -> {to}");
    }
    c.undo_all();
}

#[test]
fn a_table_cell_in_a_real_form_gets_a_face_the_form_defines() {
    let source =
        include_bytes!("../../../tests/fixtures/corpus/research-school-plan-reference.hwpx");
    let root = common::temp_dir("hae-font-");
    let path = root.join("form.hwpx");
    fs::write(&path, source).unwrap();
    let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
    let r = exec.call("document.open", json!({"path":path}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let doc = open(source);
    let in_cell =
        doc.nodes
            .iter()
            .filter(|n| {
                n.kind == hae_model::Kind::Paragraph
                    && doc.nodes.iter().any(|c| {
                        c.kind == hae_model::Kind::Cell && Some(&c.id) == n.parent.as_ref()
                    })
            })
            .map(|n| doc.node_text(n))
            .find(|text| text.chars().filter(|c| c.is_alphanumeric()).count() >= 4)
            .unwrap();
    // The text is unique, so the session lookup below finds this cell paragraph.
    let same = doc
        .nodes
        .iter()
        .filter(|n| n.kind == hae_model::Kind::Paragraph && doc.node_text(n) == in_cell);
    assert_eq!(same.count(), 1);
    // Node ids are per session, so locate the same paragraph by its text.
    let r = exec.call("element.query", json!({"kind":"paragraph"}), None, false);
    let target = r.result.unwrap()["matches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| {
            m["textPreview"]
                .as_str()
                .is_some_and(|t| !t.is_empty() && in_cell == t)
        })
        .unwrap()["nodeId"]
        .clone();
    let r = exec.call(
        "text.format",
        json!({"target":target,"range":{"start":0,"end":2},"props":{"font":"HY헤드라인M"}}),
        Some(0),
        false,
    );
    assert!(r.ok, "{:?}", r.diagnostics);
    let r = r.result.unwrap();
    assert_eq!(r["outcome"], "applied");
    assert_eq!(r["intents"][0]["fontLanguages"][0], "hangul");
    for (name, undo) in [("edited.hwpx", true), ("undone.hwpx", false)] {
        let out = root.join(name);
        let r = exec.call("document.export", json!({"path":out}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        if undo {
            assert_ne!(fs::read(&out).unwrap(), source);
            assert!(exec.call("history.undo", json!({}), Some(1), false).ok);
        } else {
            assert_eq!(fs::read(&out).unwrap(), source);
        }
    }
    let _ = fs::remove_dir_all(&root);
}

/// The form defines 휴먼명조 twice for HANGUL (an HFT and a TTF font). Most of
/// its character shapes use the HFT one, so the name is usable and offered.
#[test]
fn faces_offered_for_a_real_form_are_the_ones_text_format_accepts() {
    const TWICE: &str = "휴먼명조";
    let source = include_bytes!("../../../tests/fixtures/corpus/gyehoek-reference.hwpx");
    let root = common::temp_dir("hae-font-");
    let path = root.join("form.hwpx");
    fs::write(&path, source).unwrap();
    let mut exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
    let r = exec.call("document.open", json!({"path":path}), None, false);
    assert!(r.ok, "{:?}", r.diagnostics);
    let r = exec.call("element.query", json!({"kind":"paragraph"}), None, false);
    let matches = r.result.unwrap()["matches"].clone();
    let mut try_font = |target: &Value, face: &str| {
        exec.call(
            "text.format",
            json!({"target":target,"range":{"start":0,"end":1},"props":{"font":face}}),
            Some(0),
            true,
        )
    };
    let target = matches
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["nodeId"])
        .find(|t| {
            let r = try_font(t, "없는글꼴");
            r.diagnostics[0].reason.as_deref() == Some("font_not_in_document")
        })
        .unwrap()
        .clone();

    let r = try_font(&target, "없는글꼴");
    let detail = r.diagnostics[0].detail.clone().unwrap();
    let offered = detail["availableFonts"].as_array().unwrap();
    assert!(!offered.is_empty());
    assert_eq!(detail["availableFontCount"], offered.len());
    for face in offered {
        let r = try_font(&target, face.as_str().unwrap());
        assert!(r.ok, "{face}: {:?}", r.diagnostics);
    }
    assert!(offered.contains(&json!(TWICE)));
    let ambiguous = detail["ambiguousFonts"].as_array().unwrap();
    assert!(ambiguous.is_empty());
    assert_eq!(detail["ambiguousFontCount"], ambiguous.len());

    let r = exec.call(
        "style.list",
        json!({"kind":"fontFace","limit":500}),
        None,
        false,
    );
    let items = r.result.unwrap()["items"].clone();
    let mut seen = 0;
    for item in items.as_array().unwrap() {
        let face = item["attributes"]["face"].as_str().unwrap();
        let r = exec.call(
            "text.format",
            json!({"target":target,"range":{"start":0,"end":1},"props":{"font":face}}),
            Some(0),
            true,
        );
        let refused = !r.ok;
        assert_eq!(item["ambiguous"], refused, "{face}");
        if refused {
            assert_eq!(r.diagnostics[0].reason.as_deref(), Some("font_ambiguous"));
            seen += 1;
        }
    }
    assert_eq!(seen, ambiguous.len());
    // Other resource kinds do not gain the field.
    let r = exec.call("style.list", json!({"kind":"charPr"}), None, false);
    assert!(r.result.unwrap()["items"][0].get("ambiguous").is_none());
    let _ = fs::remove_dir_all(&root);
}

/// FACE twice for LATIN (ids 1 and 9), with `uses` references to id 9 added
/// next to the unused id 1.
fn face_defined_twice(header: String, uses: usize) -> String {
    let h = add_font(&two_language_face(header), "LATIN", "9", "R&amp;D 돋움");
    let at = h.find("</hh:charProperties>").unwrap();
    let from = h.find("<hh:charPr ").unwrap();
    let to = h[from..].find("</hh:charPr>").unwrap() + from + "</hh:charPr>".len();
    let count = h.matches("<hh:charPr ").count();
    let more: String = (0..uses)
        .map(|i| {
            h[from..to]
                .replacen("id=\"0\"", &format!("id=\"{}\"", 100 + i), 1)
                .replacen("latin=\"0\"", "latin=\"9\"", 1)
                .replacen("height=\"1000\"", &format!("height=\"{}\"", 3000 + i), 1)
        })
        .collect();
    format!("{}{more}{}", &h[..at], &h[at..]).replacen(
        &format!("charProperties itemCnt=\"{count}\""),
        &format!("charProperties itemCnt=\"{}\"", count + uses),
        1,
    )
}

#[test]
fn a_face_defined_twice_means_the_definition_most_shapes_use() {
    let mut c = Case::new(|h| face_defined_twice(h, 2));
    let r = c.format(0, 1, json!({"font":FACE}));
    let picks = json!([{"language":"latin","fontId":"9","fontIds":["1","9"]}]);
    assert_eq!(r["intents"][0]["fontPicks"], picks);
    assert_eq!(r["intents"][0]["fontLanguages"], json!(["hangul", "latin"]));
    // Asking again finds nothing to change and still says which one is meant.
    let params = c.params(0, 1, json!({"font":FACE}));
    let again = c.send("text.format", params, false);
    let note = again.diagnostics[0].detail.as_ref().unwrap();
    assert_eq!(note["fontPicks"], picks);

    let good = c.export();
    let original = open(&c.source);
    let node = original
        .nodes
        .iter()
        .find(|n| original.para_text(n).is_ok_and(|p| p.text == "H2O 물"))
        .unwrap();
    let op: VerifyOperation = serde_json::from_value(json!({"op":"text.format",
        "entry":original.info.sections[0],"path":original.doc_of(node).path(node.el),
        "range":{"start":0,"end":1},"props":{"font":FACE},"preserve":false}))
    .unwrap();
    let check = |bytes: &[u8]| {
        verify_archive(
            &original.original,
            bytes,
            std::slice::from_ref(&op),
            &Limits::default(),
        )
        .map(|_| ())
    };
    check(&good).unwrap();
    let doc = open(&good);
    let name = doc.info.header.clone().unwrap();
    let header = part(&doc, &name);
    let (from, to) = ("hangul=\"3\" latin=\"9\"", "hangul=\"3\" latin=\"1\"");
    assert_eq!(header.matches(from).count(), 1);
    assert!(
        check(&repack(&doc, &name, header.replace(from, to))).is_err(),
        "the less used definition is not what was asked for"
    );
    c.undo_all();

    // Requests that name no doubled face keep their previous shape.
    let r = c.format(0, 1, json!({"font":"함초롬바탕","bold":true}));
    assert!(r["intents"][0].get("fontPicks").is_none());
}

#[test]
fn a_no_op_font_request_still_reports_its_language_coverage() {
    let mut c = Case::new(two_language_face);
    c.format(0, 1, json!({"font":FACE}));
    let covered = |r: &ResponseEnvelope| {
        let found: Vec<_> = r
            .diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "FONT_ALREADY_SET")
            .collect();
        assert_eq!(found.len(), 1, "{:?}", r.diagnostics);
        let d = serde_json::to_value(found[0]).unwrap();
        assert_eq!(d["severity"], "info");
        assert_eq!(d["detail"]["range"], json!({"start":0,"end":1}));
        assert_eq!(d["detail"]["fontLanguages"], json!(["hangul", "latin"]));
        assert_eq!(
            d["detail"]["fontLanguagesUnchanged"],
            json!(["hanja", "japanese", "other", "symbol", "user"])
        );
        d["target"].clone()
    };
    let params = c.params(0, 1, json!({"font":FACE}));
    for dry in [true, false] {
        let r = c.send("text.format", params.clone(), dry);
        assert!(r.ok);
        assert_eq!(r.result.as_ref().unwrap()["outcome"], "noop");
        assert_eq!(covered(&r), params["target"]);
    }
    // The unchanged step of a batch that does change something is reported too.
    let bold = c.params(1, 2, json!({"bold":true}));
    let r = c.send(
        "command.batch",
        json!({"steps":[
            {"command":"text.format","params":params},
            {"command":"text.format","params":bold}]}),
        false,
    );
    assert!(r.ok);
    assert_eq!(r.result.as_ref().unwrap()["outcome"], "applied");
    covered(&r);
    // Requests without a font keep their previous, silent no-op.
    let params = c.params(1, 2, json!({"bold":true}));
    let r = c.send("text.format", params, false);
    assert_eq!(r.result.unwrap()["outcome"], "noop");
    assert!(r.diagnostics.is_empty());
    c.undo_all();
}

#[test]
fn a_long_face_name_kept_in_history_counts_toward_session_memory() {
    let face = "f".repeat(200_000);
    let used = |props: Value| {
        let mut c = Case::new(|h| add_font(&h, "HANGUL", "3", &face));
        c.format(0, 1, props);
        c.exec.memory_used_bytes()
    };
    let plain = used(json!({"bold":true}));
    let with_font = used(json!({"bold":true,"font":face}));
    assert!(with_font >= plain + 200_000, "{plain} {with_font}");
}
