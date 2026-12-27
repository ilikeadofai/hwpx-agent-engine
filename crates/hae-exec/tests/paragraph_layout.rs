//! `paragraph.format` margins/indent/spacing and `paragraph.insert` with
//! `formatFrom`, through the real executor and the independent save verifier.
mod common;

use hae_diag::Limits;
use hae_exec::{ResponseEnvelope, SessionExecutor};
use hae_model::Document;
use hae_verify::{verify_archive, ParagraphMargins, VerifyOperation, VerifyScope};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, sync::Arc};

const HEADER: &str = "Contents/header.xml";
const SECTION: &str = "Contents/section0.xml";
const CASE: &str = "http://www.hancom.co.kr/hwpml/2016/HwpUnitChar";

/// `[intent, left, right, prev, next]`
fn margin(v: [i64; 5]) -> String {
    let [i, l, r, p, n] = v;
    format!(
        r#"<hh:margin><hc:intent value="{i}" unit="HWPUNIT"/><hc:left value="{l}" unit="HWPUNIT"/><hc:right value="{r}" unit="HWPUNIT"/><hc:prev value="{p}" unit="HWPUNIT"/><hc:next value="{n}" unit="HWPUNIT"/></hh:margin>"#
    )
}
fn percent(v: u32) -> String {
    format!(r#"<hh:lineSpacing type="PERCENT" value="{v}" unit="HWPUNIT"/>"#)
}
fn switch(namespace: &str, case: &str, default: &str) -> String {
    format!(
        r#"<hp:switch><hp:case hp:required-namespace="{namespace}">{case}</hp:case><hp:default>{default}</hp:default></hp:switch>"#
    )
}
/// The shape Hancom writes: the case holds half of the default.
fn halved(v: [i64; 5], spacing: u32) -> String {
    let ls = percent(spacing);
    switch(CASE, &(margin(v.map(|x| x / 2)) + &ls), &(margin(v) + &ls))
}
fn shape(id: u32, page_break: u8, body: &str) -> String {
    format!(
        r#"<hh:paraPr id="{id}" tabPrIDRef="0" condense="0" fontLineHeight="0" snapToGrid="1" suppressLineNumbers="0" checked="0"><hh:align horizontal="JUSTIFY" vertical="BASELINE"/><hh:heading type="NONE" idRef="0" level="0"/><hh:breakSetting breakLatinWord="KEEP_WORD" breakNonLatinWord="BREAK_WORD" widowOrphan="0" keepWithNext="0" keepLines="0" pageBreakBefore="{page_break}" lineWrap="BREAK"/><hh:autoSpacing eAsianEng="0" eAsianNum="0"/>{body}<hh:border borderFillIDRef="1" offsetLeft="0" offsetRight="0" offsetTop="0" offsetBottom="0" connect="0" ignoreMargin="0"/></hh:paraPr>"#
    )
}
fn p(shape: u32, style: u32, extra: &str, inner: &str) -> String {
    format!(r#"<hp:p id="0" paraPrIDRef="{shape}" styleIDRef="{style}"{extra}>{inner}</hp:p>"#)
}
const PLAIN: &str = r#" pageBreak="0" columnBreak="0" merged="0""#;
fn run(char_pr: u32, text: &str) -> String {
    format!(r#"<hp:run charPrIDRef="{char_pr}"><hp:t>{text}</hp:t></hp:run>"#)
}

/// Replace the element `<open ...>...</close>` of header.xml.
fn swap(xml: &str, tag: &str, with: &str) -> String {
    let a = xml.find(&format!("<{tag} ")).unwrap();
    let close = format!("</{tag}>");
    let b = xml.find(&close).unwrap() + close.len();
    format!("{}{with}{}", &xml[..a], &xml[b..])
}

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

impl Case {
    /// Shapes are numbered 0.. in the order given; char shapes 0..=2 and styles
    /// 0..=1 exist. The section-owning paragraph "owner" comes first.
    fn new(shapes: &[(u8, String)], body: &str) -> Self {
        let root = common::temp_dir("hae-para-layout-");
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
        let get = |name: &str| String::from_utf8(state.get(name).unwrap().to_vec()).unwrap();
        let section = get(SECTION);
        let mut header = get(HEADER);
        let list: String = shapes
            .iter()
            .enumerate()
            .map(|(i, (brk, body))| shape(i as u32, *brk, body))
            .collect();
        header = swap(
            &header,
            "hh:paraProperties",
            &format!(
                r#"<hh:paraProperties itemCnt="{}">{list}</hh:paraProperties>"#,
                shapes.len()
            ),
        );
        for (tag, item) in [
            ("hh:charProperties", "hh:charPr"),
            ("hh:styles", "hh:style"),
        ] {
            let a = header.find(&format!("<{item} ")).unwrap();
            let b = header.find(&format!("</{tag}>")).unwrap();
            let one = header[a..b].to_string();
            let all: String = (0..3)
                .map(|i| one.replacen("id=\"0\"", &format!("id=\"{i}\""), 1))
                .collect();
            header = swap(
                &header,
                tag,
                &format!(r#"<{tag} itemCnt="3">{all}</{tag}>"#),
            );
        }
        let at = section.rfind("</hs:sec>").unwrap();
        let section = format!("{}{body}{}", &section[..at], &section[at..]);
        assert!(state.set(SECTION, Arc::from(section.into_bytes())));
        assert!(state.set(HEADER, Arc::from(header.into_bytes())));
        let plan = hae_package::zip_plan(&doc.original, &state).unwrap();
        let source = hae_zip::write(&doc.original, &plan).unwrap();
        Self::open(root, exec, source)
    }
    fn open(root: PathBuf, mut exec: SessionExecutor, source: Vec<u8>) -> Self {
        let path = root.join("case.hwpx");
        fs::write(&path, &source).unwrap();
        let r = exec.call("document.open", json!({"path":path}), None, false);
        assert!(r.ok, "{:?}", r.diagnostics);
        Self { exec, root, source }
    }
    fn query(&mut self, command: &str, params: Value) -> Value {
        let r = self.exec.call(command, params, None, false);
        assert!(r.ok, "{command}: {:?}", r.diagnostics);
        r.result.unwrap()
    }
    fn para(&mut self, part: &str) -> String {
        let all = self.query("element.query", json!({"kind":"paragraph"}));
        all["matches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["textPreview"].as_str().unwrap_or("").contains(part))
            .unwrap_or_else(|| panic!("{part:?} in {all}"))["nodeId"]
            .as_str()
            .unwrap()
            .into()
    }
    fn format(&mut self, id: &str) -> Value {
        self.query("element.get", json!({"target":id}))["paragraphFormat"].clone()
    }
    fn call(&mut self, command: &str, params: Value, version: u64) -> ResponseEnvelope {
        self.exec.call(command, params, Some(version), false)
    }
    fn ok(&mut self, command: &str, params: Value, version: u64) -> Value {
        let r = self.call(command, params, version);
        assert!(r.ok, "{command}: {:?}", r.diagnostics);
        r.result.unwrap()
    }
    fn export(&mut self) -> Vec<u8> {
        let out = self.root.join(format!("{}.hwpx", rand_name()));
        self.query("document.export", json!({"path":out}));
        fs::read(out).unwrap()
    }
    fn xml(bytes: &[u8], entry: &str) -> String {
        let a = hae_zip::Archive::open(bytes.to_vec(), &Limits::default()).unwrap();
        String::from_utf8(a.get(entry).unwrap().payload().to_vec()).unwrap()
    }
    /// One Undo from `version` restores the exact source.
    fn undoes(&mut self, version: u64) {
        self.ok("history.undo", json!({}), version);
        let bytes = self.export();
        assert_eq!(bytes, self.source);
    }
    fn refuses(&mut self, command: &str, params: Value, code: &str, reason: &str) {
        let r = self.call(command, params.clone(), 0);
        assert!(!r.ok, "{command} {params} must be refused");
        let d = serde_json::to_value(&r.diagnostics).unwrap();
        assert_eq!(d[0]["code"], code, "{params}: {d}");
        if !reason.is_empty() {
            assert!(d.to_string().contains(reason), "{params}: {d}");
        }
        let bytes = self.export();
        assert_eq!(bytes, self.source, "{params} mutated the document");
    }
}

fn rand_name() -> String {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    format!("out-{}", N.fetch_add(1, Ordering::Relaxed))
}

/// The source with single textual changes applied to a verified result.
fn forge(original: &[u8], good: &[u8], entry: &str, from: &str, to: &str) -> Vec<u8> {
    let limits = Limits::default();
    let good = Document::open(good.to_vec(), &limits).unwrap();
    let mut state = good.state.clone();
    let xml = String::from_utf8(state.get(entry).unwrap().to_vec()).unwrap();
    let at = xml
        .rfind(from)
        .unwrap_or_else(|| panic!("{from:?} in {xml}"));
    let bad = format!("{}{to}{}", &xml[..at], &xml[at + from.len()..]);
    assert!(state.set(entry, Arc::from(bad.into_bytes())));
    let original = hae_zip::Archive::open(original.to_vec(), &limits).unwrap();
    hae_zip::write(
        &original,
        &hae_package::zip_plan(&original, &state).unwrap(),
    )
    .unwrap()
}
fn verify(original: &[u8], candidate: &[u8], op: &VerifyOperation) -> bool {
    let limits = Limits::default();
    let original = hae_zip::Archive::open(original.to_vec(), &limits).unwrap();
    verify_archive(&original, candidate, std::slice::from_ref(op), &limits).is_ok()
}
fn step(command: &str, params: Value) -> Value {
    json!({"command":command,"params":params})
}

const OLD: [i64; 5] = [0, 1000, 0, 0, 200];

fn switched() -> Case {
    Case::new(
        &[(0, halved([0; 5], 160)), (0, halved(OLD, 160))],
        &(p(1, 0, PLAIN, &run(0, "body")) + &p(1, 0, PLAIN, &run(0, "other"))),
    )
}

#[test]
fn margins_are_written_in_the_scale_of_each_branch_and_combine_into_one_clone() {
    let mut c = switched();
    let id = c.para("body");
    assert_eq!(
        c.format(&id),
        json!({
            "lineSpacing":{"kind":"percent","value":160},
            "marginLeft":1000,"marginRight":0,"indent":0,"spacingBefore":0,"spacingAfter":200,
            "keepWithNext":false,"keepLines":false,"widowOrphan":false,"pageBreakBefore":false
        })
    );
    c.ok(
        "paragraph.format",
        json!({"target":id,"marginLeft":3000,"marginRight":400,"indent":-2620,
               "spacingBefore":600,"alignment":"left",
               "lineSpacing":{"kind":"percent","value":180},"keepWithNext":true}),
        0,
    );
    let got = c.format(&id);
    assert_eq!(got["indent"], -2620);
    assert_eq!(got["marginLeft"], 3000);
    assert_eq!(got["marginRight"], 400);
    assert_eq!(got["spacingBefore"], 600);
    assert_eq!(got["spacingAfter"], 200, "unrequested values stay");
    assert_eq!(got["lineSpacing"]["value"], 180);
    assert_eq!(got["keepWithNext"], true);

    let out = c.export();
    let header = Case::xml(&out, HEADER);
    assert!(header.contains(r#"<hh:paraProperties itemCnt="3">"#));
    assert!(header.contains(&halved([-2620, 3000, 400, 600, 200], 180)));
    // The definition other paragraphs use is untouched.
    assert!(header.contains(&shape(1, 0, &halved(OLD, 160))));
    let other = c.para("other");
    assert_eq!(c.format(&other)["marginLeft"], 1000);
    c.undoes(1);
}

#[test]
fn plain_margins_use_the_value_as_given_and_accept_odd_numbers() {
    let mut c = Case::new(
        &[(0, margin([0; 5]) + &percent(160))],
        &p(0, 0, PLAIN, &run(0, "body")),
    );
    let id = c.para("body");
    c.ok("paragraph.format", json!({"target":id,"indent":1001}), 0);
    assert_eq!(c.format(&id)["indent"], 1001);
    let header = Case::xml(&c.export(), HEADER);
    assert!(header.contains(&margin([1001, 0, 0, 0, 0])));
    c.undoes(1);
}

#[test]
fn an_identical_shape_is_reused_and_a_no_op_adds_nothing() {
    let mut c = switched();
    let id = c.para("body");
    let r = c.ok(
        "paragraph.format",
        json!({"target":id,"marginLeft":0,"spacingAfter":0}),
        0,
    );
    assert!(r.to_string().contains("reused"), "{r}");
    let out = c.export();
    assert_eq!(Case::xml(&out, HEADER), Case::xml(&c.source, HEADER));
    assert!(Case::xml(&out, SECTION).contains(&p(0, 0, PLAIN, &run(0, "body"))));
    c.undoes(1);

    let mut c = switched();
    let id = c.para("body");
    c.ok(
        "paragraph.format",
        json!({"target":id,"marginLeft":1000}),
        0,
    );
    assert_eq!(c.export(), c.source);
}

#[test]
fn dry_run_changes_nothing() {
    let mut c = switched();
    let id = c.para("body");
    for (command, params) in [
        ("paragraph.format", json!({"target":id,"indent":2000})),
        (
            "paragraph.insert",
            json!({"target":id,"position":"after","text":"x","formatFrom":id}),
        ),
    ] {
        let r = c.exec.call(command, params, Some(0), true);
        assert!(r.ok, "{:?}", r.diagnostics);
        assert_eq!(c.export(), c.source);
    }
}

#[test]
fn unsupported_values_are_refused_without_mutation() {
    let mut c = switched();
    let id = c.para("body");
    for (field, value, reason) in [
        ("marginLeft", 1001, "margin_not_representable"),
        ("indent", -1, "margin_not_representable"),
        ("marginLeft", -2, "margin_out_of_range"),
        ("spacingBefore", -2, "margin_out_of_range"),
        ("marginRight", 200_002, "margin_out_of_range"),
        ("indent", -200_002, "margin_out_of_range"),
    ] {
        c.refuses(
            "paragraph.format",
            json!({"target":id,field:value}),
            "INVALID_ARGUMENT",
            reason,
        );
    }
    c.refuses(
        "paragraph.format",
        json!({"target":id,"indent":1.5}),
        "INVALID_REQUEST",
        "",
    );
    c.refuses(
        "paragraph.format",
        json!({"target":id,"indent":null}),
        "INVALID_REQUEST",
        "",
    );
}

#[test]
fn margins_of_unknown_scale_read_null_and_are_refused() {
    let m = margin([0, 1000, 0, 0, 0]);
    let half = margin([0, 500, 0, 0, 0]);
    let ls = percent(160);
    let other_unit = m.replace(
        r#"<hc:left value="1000" unit="HWPUNIT"/>"#,
        r#"<hc:left value="1000" unit="PERCENT"/>"#,
    );
    for (name, body) in [
        ("unknown namespace", switch("urn:other", &half, &m) + &ls),
        (
            "plain and switched",
            m.clone() + &switch(CASE, &half, &m) + &ls,
        ),
        ("case only", switch(CASE, &half, "") + &ls),
        ("default only", switch(CASE, "", &m) + &ls),
        (
            "field missing in one branch",
            switch(
                CASE,
                &half.replace(r#"<hc:next value="0" unit="HWPUNIT"/>"#, ""),
                &m,
            ) + &ls,
        ),
        ("no margin", ls.clone()),
        ("unknown unit", other_unit + &ls),
    ] {
        let mut c = Case::new(&[(0, body)], &p(0, 0, PLAIN, &run(0, "body")));
        let id = c.para("body");
        assert_eq!(c.format(&id)["marginLeft"], Value::Null, "{name}");
        c.refuses(
            "paragraph.format",
            json!({"target":id,"marginLeft":2000}),
            "UNSUPPORTED",
            "paraPr_shape",
        );
        // The rest of the shape stays editable, exactly as before.
        c.ok(
            "paragraph.format",
            json!({"target":id,"alignment":"center"}),
            0,
        );
        c.undoes(1);
    }
}

#[test]
fn fixed_line_spacing_reads_in_the_default_unit() {
    let ls = |v: u32| format!(r#"<hh:lineSpacing type="FIXED" value="{v}" unit="HWPUNIT"/>"#);
    let z = margin([0; 5]);
    for (body, want) in [
        (
            switch(CASE, &(z.clone() + &ls(1435)), &(z.clone() + &ls(2870))),
            json!({"kind":"fixed","value":2870}),
        ),
        (
            switch(CASE, &(z.clone() + &ls(2870)), &(z.clone() + &ls(2870))),
            Value::Null,
        ),
    ] {
        let mut c = Case::new(&[(0, body)], &p(0, 0, PLAIN, &run(0, "body")));
        let id = c.para("body");
        assert_eq!(c.format(&id)["lineSpacing"], want);
    }
}

#[test]
fn forged_margins_are_refused_by_the_verifier() {
    let mut c = switched();
    let id = c.para("body");
    c.ok(
        "paragraph.format",
        json!({"target":id,"marginLeft":3000,"indent":-2000}),
        0,
    );
    let good = c.export();
    let op = |left, indent| VerifyOperation::ParagraphFormat {
        entry: SECTION.into(),
        path: vec![1],
        alignment: None,
        line_spacing: None,
        keep_with_next: None,
        keep_lines: None,
        widow_orphan: None,
        page_break_before: None,
        margins: ParagraphMargins {
            margin_left: Some(left),
            indent: Some(indent),
            ..Default::default()
        },
    };
    let asked = op(3000, -2000);
    assert!(verify(&c.source, &good, &asked));
    assert!(!verify(&c.source, &good, &op(3000, 2000)));
    assert!(!verify(&c.source, &good, &op(3002, -2000)));
    assert!(!verify(&c.source, &c.source, &asked));
    for (from, to) in [
        // Case branch written in the default scale, and the reverse.
        (r#"<hc:left value="1500""#, r#"<hc:left value="3000""#),
        (r#"<hc:left value="3000""#, r#"<hc:left value="1500""#),
        (r#"<hc:intent value="-1000""#, r#"<hc:intent value="1000""#),
        // An unrequested field moved along.
        (r#"<hc:next value="200""#, r#"<hc:next value="0""#),
    ] {
        let bad = forge(&c.source, &good, HEADER, from, to);
        assert!(!verify(&c.source, &bad, &asked), "{from} -> {to}");
    }
}

/// Anchor and donor differ in every reference; the donor starts with an empty
/// run, and carries breaks of its own.
fn donor_case(donor_page_break: u8) -> Case {
    Case::new(
        &[
            (0, halved([0; 5], 160)),
            (donor_page_break, halved([-2000, 2000, 0, 0, 0], 180)),
        ],
        &(p(0, 0, PLAIN, &run(0, "anchor"))
            + &p(
                1,
                1,
                r#" pageBreak="1" columnBreak="1" merged="0""#,
                &(r#"<hp:run charPrIDRef="1"/>"#.to_string() + &run(1, " ") + &run(2, "donor")),
            )),
    )
}
/// A new paragraph next to the anchor in the donor's formatting.
fn created(shape: u32, text: &str) -> String {
    p(
        shape,
        1,
        PLAIN,
        &if text.is_empty() {
            r#"<hp:run charPrIDRef="2"/>"#.to_string()
        } else {
            run(2, text)
        },
    )
    .replace(r#" id="0""#, "")
}

#[test]
fn insert_uses_the_shape_style_and_visible_run_of_the_format_source() {
    for (text, position) in [("새 글 <&>", "after"), ("", "before")] {
        let mut c = donor_case(0);
        let (anchor, donor) = (c.para("anchor"), c.para("donor"));
        let r = c.ok(
            "paragraph.insert",
            json!({"target":anchor,"position":position,"text":text,"count":2,"formatFrom":donor}),
            0,
        );
        assert_eq!(r["paragraph"][0]["created"].as_array().unwrap().len(), 2);
        let out = c.export();
        let new = created(
            1,
            &text
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;"),
        );
        let old = p(0, 0, PLAIN, &run(0, "anchor"));
        let want = if position == "after" {
            format!("{old}{new}{new}")
        } else {
            format!("{new}{new}{old}")
        };
        let section = Case::xml(&out, SECTION);
        assert!(section.contains(&want), "{want}\nin {section}");
        assert_eq!(Case::xml(&out, HEADER), Case::xml(&c.source, HEADER));
        c.undoes(1);
    }
}

#[test]
fn a_page_breaking_format_source_lends_the_same_shape_without_the_break() {
    let mut c = donor_case(1);
    let (anchor, donor) = (c.para("anchor"), c.para("donor"));
    c.ok(
        "paragraph.insert",
        json!({"target":anchor,"position":"after","text":"n","formatFrom":donor}),
        0,
    );
    let out = c.export();
    assert!(Case::xml(&out, SECTION).contains(&created(2, "n")));
    assert!(Case::xml(&out, HEADER).contains(&shape(2, 0, &halved([-2000, 2000, 0, 0, 0], 180))));
    c.undoes(1);
}

#[test]
fn a_tab_counts_as_visible_and_lends_its_geometry() {
    let tab = r#"<hp:tab width="4000" leader="0" type="1"/>"#;
    let mut c = Case::new(
        &[(0, halved([0; 5], 160))],
        &(p(0, 0, PLAIN, &run(0, "anchor"))
            + &p(0, 1, PLAIN, &(run(1, "") + &run(2, tab) + &run(1, "donor")))),
    );
    let anchor = c.para("anchor");
    let donor = c.para("\tdonor");
    c.ok(
        "paragraph.insert",
        json!({"target":anchor,"position":"after","text":"a\tb","formatFrom":donor}),
        0,
    );
    let section = Case::xml(&c.export(), SECTION);
    assert!(
        section.contains(&created(0, &format!("a{tab}b"))),
        "{section}"
    );
    c.undoes(1);
}

#[test]
fn without_visible_text_the_first_referencing_run_decides() {
    let mut c = Case::new(
        &[(0, halved([0; 5], 160))],
        &(p(0, 0, PLAIN, &run(0, "anchor"))
            + &p(
                0,
                1,
                PLAIN,
                r#"<hp:run charPrIDRef="2"/><hp:run charPrIDRef="1"><hp:t> </hp:t></hp:run>"#,
            )),
    );
    let anchor = c.para("anchor");
    let donor = c.para(" ");
    c.ok(
        "paragraph.insert",
        json!({"target":anchor,"position":"after","text":"n","formatFrom":donor}),
        0,
    );
    assert!(Case::xml(&c.export(), SECTION).contains(&created(0, "n")));
    c.undoes(1);
}

#[test]
fn omitting_format_from_or_sending_null_copies_the_target_as_before() {
    let mut outputs = Vec::new();
    for params in [
        json!({"position":"after","text":"n"}),
        json!({"position":"after","text":"n","formatFrom":null}),
    ] {
        let mut c = donor_case(0);
        let mut params = params;
        params["target"] = json!(c.para("donor"));
        c.ok("paragraph.insert", params, 0);
        let out = c.export();
        // The target's first run, however empty, is still the template.
        let want = p(
            1,
            1,
            PLAIN,
            r#"<hp:run charPrIDRef="1"><hp:t>n</hp:t></hp:run>"#,
        )
        .replace(r#" id="0""#, "");
        assert!(Case::xml(&out, SECTION).contains(&want));
        outputs.push(out);
    }
    assert_eq!(outputs[0], outputs[1]);
}

#[test]
fn a_batch_is_atomic_one_undo_and_follows_moved_and_reformatted_sources() {
    let mut c = donor_case(0);
    let (anchor, donor) = (c.para("anchor"), c.para("donor"));
    c.ok(
        "command.batch",
        json!({"steps":[
            step("paragraph.insert", json!({"target":anchor,"position":"before","count":3})),
            step("paragraph.format", json!({"target":donor,"marginLeft":4000})),
            step("paragraph.insert", json!({"target":anchor,"position":"after","text":"n","formatFrom":donor})),
        ]}),
        0,
    );
    let out = c.export();
    assert!(Case::xml(&out, SECTION).contains(&created(2, "n")));
    assert!(Case::xml(&out, HEADER).contains(&halved([-2000, 4000, 0, 0, 0], 180)));
    c.undoes(1);

    let mut c = donor_case(0);
    let (anchor, donor) = (c.para("anchor"), c.para("donor"));
    c.refuses(
        "command.batch",
        json!({"steps":[
            step("paragraph.format", json!({"target":anchor,"marginLeft":4000})),
            step("paragraph.delete", json!({"target":donor})),
            step("paragraph.insert", json!({"target":anchor,"position":"after","formatFrom":donor})),
        ]}),
        "TARGET_NOT_FOUND",
        "",
    );
}

#[test]
fn unusable_format_sources_are_refused_without_mutation() {
    let mut c = Case::new(
        &[(0, halved([0; 5], 160))],
        &(p(0, 0, PLAIN, &run(0, "anchor"))
            + r#"<hp:p id="0" paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>nostyle</hp:t></hp:run></hp:p>"#
            + r#"<hp:p id="0" paraPrIDRef="0" styleIDRef="0"><hp:run><hp:t>norun</hp:t></hp:run></hp:p>"#),
    );
    let anchor = c.para("anchor");
    let section = c.query("section.list", json!({}))["sections"][0]["nodeId"].clone();
    let ask =
        |from: Value| json!({"target":anchor,"position":"after","text":"n","formatFrom":from});
    c.refuses(
        "paragraph.insert",
        ask(json!("node-missing")),
        "TARGET_NOT_FOUND",
        "",
    );
    c.refuses(
        "paragraph.insert",
        ask(section),
        "UNSUPPORTED",
        "wrong_kind",
    );
    for name in ["nostyle", "norun"] {
        let from = json!(c.para(name));
        c.refuses(
            "paragraph.insert",
            ask(from),
            "UNSUPPORTED",
            "format_source_unsupported",
        );
    }
    // The other way round, a target without a style gets the source's.
    let bare = c.para("nostyle");
    c.ok(
        "paragraph.insert",
        json!({"target":bare,"position":"after","text":"n","formatFrom":anchor}),
        0,
    );
    let xml = Case::xml(&c.export(), SECTION);
    assert!(
        xml.contains(r#"<hp:p paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>n</hp:t></hp:run></hp:p>"#),
        "{xml}"
    );
    c.undoes(1);
}

#[test]
fn forged_formats_of_a_new_paragraph_are_refused_by_the_verifier() {
    let mut c = donor_case(0);
    let (anchor, donor) = (c.para("anchor"), c.para("donor"));
    c.ok(
        "paragraph.insert",
        json!({"target":anchor,"position":"after","text":"n","formatFrom":donor}),
        0,
    );
    let good = c.export();
    let op = |from: Option<usize>| VerifyOperation::ParagraphInsert {
        entry: SECTION.into(),
        path: vec![1],
        position: "after".into(),
        text: Some("n".into()),
        count: 1,
        format_from: from.map(|i| VerifyScope {
            entry: SECTION.into(),
            path: vec![i],
        }),
    };
    assert!(verify(&c.source, &good, &op(Some(2))));
    assert!(!verify(&c.source, &good, &op(None)));
    assert!(!verify(&c.source, &good, &op(Some(1))));
    let new = created(1, "n");
    for (from, to) in [
        (r#"paraPrIDRef="1""#, r#"paraPrIDRef="0""#),
        (r#"styleIDRef="1""#, r#"styleIDRef="0""#),
        (r#"charPrIDRef="2""#, r#"charPrIDRef="1""#),
        (r#"pageBreak="0""#, r#"pageBreak="1""#),
        ("<hp:t>n</hp:t>", "<hp:t>m</hp:t>"),
    ] {
        let bad = forge(&c.source, &good, SECTION, &new, &new.replacen(from, to, 1));
        assert!(!verify(&c.source, &bad, &op(Some(2))), "{from} -> {to}");
    }
}

/// The source may stand in another section or inside a table cell, and the
/// target may be a cell paragraph; one Undo still restores every byte.
#[test]
fn sources_and_targets_may_be_in_other_sections_and_cells() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/corpus");
    for (name, other) in [
        ("research-school-plan-reference.hwpx", "section"),
        ("bodojaryo-reference.hwpx", "parent"),
    ] {
        let root = common::temp_dir("hae-para-scope-");
        let exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let mut c = Case::open(root, exec, fs::read(dir.join(name)).unwrap());
        let all = c.query("element.query", json!({"kind":"paragraph"}));
        let open: Vec<Value> = all["matches"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["edits"]["paragraph.insert"]["available"] == true)
            .cloned()
            .collect();
        let near = &open[0];
        let far = open.iter().find(|m| m[other] != near[other]).unwrap();
        let mut version = 0;
        for (target, from) in [(near, far), (far, near)] {
            c.ok(
                "paragraph.insert",
                json!({"target":target["nodeId"],"position":"after","text":"n","formatFrom":from["nodeId"]}),
                version,
            );
            c.undoes(version + 1);
            version += 2;
        }
    }
}

/// Real documents: margins are reported, changed in both branches, verified and
/// undone exactly.
#[test]
fn real_documents_report_editable_margins_and_undo_exactly() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/corpus");
    let mut switched = 0;
    for name in [
        "bodojaryo-reference.hwpx",
        "gyehoek-reference.hwpx",
        "ref_empty.hwpx",
    ] {
        let root = common::temp_dir("hae-para-corpus-");
        let exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        let mut c = Case::open(root, exec, fs::read(dir.join(name)).unwrap());
        let all = c.query("element.query", json!({"kind":"paragraph"}));
        let id = all["matches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["edits"]["paragraph.format"]["available"] == true)
            .unwrap()["nodeId"]
            .as_str()
            .unwrap()
            .to_string();
        let before = c.format(&id);
        assert!(before["marginLeft"].is_i64(), "{name}: {before}");
        let r = c.ok(
            "paragraph.format",
            json!({"target":id,"marginLeft":2222,"indent":-4446,"spacingBefore":88,"spacingAfter":66}),
            0,
        );
        assert!(r.to_string().contains("added"), "{r}");
        let after = c.format(&id);
        assert_eq!(after["marginLeft"], 2222);
        assert_eq!(after["indent"], -4446);
        assert_eq!(after["marginRight"], before["marginRight"]);
        let header = Case::xml(&c.export(), HEADER);
        if header.contains(CASE) {
            switched += 1;
            assert!(header.contains(r#"<hc:left value="1111" unit="HWPUNIT"/>"#));
        }
        assert!(header.contains(r#"<hc:left value="2222" unit="HWPUNIT"/>"#));
        c.undoes(1);
    }
    assert!(switched >= 2);
}

/// `c` reopened with one textual change in its header.
fn reheadered(c: &Case, from: &str, to: &str) -> Case {
    let source = forge(&c.source, &c.source, HEADER, from, to);
    let root = common::temp_dir("hae-para-header-");
    let exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
    Case::open(root, exec, source)
}

/// A header that cannot take a cleared clone must not let the source's page
/// break through: the request is refused, by the verifier as well.
#[test]
fn a_page_breaking_format_source_is_refused_when_the_break_cannot_be_cleared() {
    let mut c = reheadered(
        &donor_case(1),
        r#"paraProperties itemCnt="2""#,
        r#"paraProperties itemCnt="99""#,
    );
    let (anchor, donor) = (c.para("anchor"), c.para("donor"));
    let old = p(0, 0, PLAIN, &run(0, "anchor"));
    let broken = forge(
        &c.source,
        &c.source,
        SECTION,
        &old,
        &format!("{old}{}", created(1, "n")),
    );
    let op = VerifyOperation::ParagraphInsert {
        entry: SECTION.into(),
        path: vec![1],
        position: "after".into(),
        text: Some("n".into()),
        count: 1,
        format_from: Some(VerifyScope {
            entry: SECTION.into(),
            path: vec![2],
        }),
    };
    assert!(!verify(&c.source, &broken, &op));
    c.refuses(
        "paragraph.insert",
        json!({"target":anchor,"position":"after","text":"n","formatFrom":donor}),
        "UNSUPPORTED",
        "format_source_unsupported",
    );
    // Without formatFrom the target's shape is still copied, as before.
    c.ok(
        "paragraph.insert",
        json!({"target":donor,"position":"after","text":"n"}),
        0,
    );
    assert!(Case::xml(&c.export(), SECTION)
        .contains(r#"<hp:p paraPrIDRef="1" styleIDRef="1" pageBreak="0" columnBreak="0""#));
    c.undoes(1);
}

/// Reader, editor and verifier agree on a margin child that is repeated in both
/// branches of a switch: the pairing is unknown, so no margin is editable.
#[test]
fn a_repeated_margin_child_in_both_branches_reads_null_and_is_refused() {
    let twice = |v: [i64; 5]| {
        let prev = format!(r#"<hc:prev value="{}" unit="HWPUNIT"/>"#, v[3]);
        margin(v).replace(&prev, &prev.repeat(2))
    };
    let mut c = Case::new(
        &[(
            0,
            switch(CASE, &twice([0; 5]), &twice([0; 5])) + &percent(160),
        )],
        &p(0, 0, PLAIN, &run(0, "body")),
    );
    let id = c.para("body");
    assert_eq!(c.format(&id)["marginLeft"], Value::Null);
    assert_eq!(c.format(&id)["spacingBefore"], Value::Null);
    let params = json!({"target":id,"marginLeft":200});
    let r = c
        .exec
        .call("paragraph.format", params.clone(), Some(0), true);
    assert!(!r.ok);
    c.refuses("paragraph.format", params, "UNSUPPORTED", "paraPr_shape");

    // Without a switch there is nothing to pair; the other fields stay editable.
    let mut c = Case::new(
        &[(0, twice([0; 5]) + &percent(160))],
        &p(0, 0, PLAIN, &run(0, "body")),
    );
    let id = c.para("body");
    c.ok("paragraph.format", json!({"target":id,"marginLeft":200}), 0);
    c.undoes(1);
}

#[test]
fn integers_of_any_size_outside_the_range_name_the_field() {
    let mut c = switched();
    let id = c.para("body");
    for field in [
        "marginLeft",
        "marginRight",
        "indent",
        "spacingBefore",
        "spacingAfter",
    ] {
        for value in [
            "2147483648",
            "-2147483649",
            "9223372036854775808",
            "-9223372036854775809",
            "100000000000000000000000000000",
        ] {
            let value: Value = serde_json::from_str(value).unwrap();
            let params = json!({"target":id,field:value});
            c.refuses(
                "paragraph.format",
                params.clone(),
                "INVALID_ARGUMENT",
                "margin_out_of_range",
            );
            let r = c.call("paragraph.format", params, 0);
            assert!(
                r.diagnostics[0].message.contains(field),
                "{:?}",
                r.diagnostics
            );
        }
    }
    for bad in [json!(2.5), json!("200"), json!(true)] {
        c.refuses(
            "paragraph.format",
            json!({"target":id,"marginLeft":bad}),
            "INVALID_REQUEST",
            "",
        );
    }
}

/// How Hancom 13 stores a margin typed in characters: an odd length with its
/// half rounded down, and `CHAR` as the unit of the half.
#[test]
fn margins_shown_in_characters_are_read_and_rewritten() {
    let half = margin([0, 254, 0, 0, 0]).replace(
        r#"<hc:left value="254" unit="HWPUNIT"/>"#,
        r#"<hc:left value="254" unit="CHAR"/>"#,
    );
    let ls = percent(160);
    let body = switch(CASE, &(half + &ls), &(margin([0, 509, 0, 0, 0]) + &ls));
    let mut c = Case::new(&[(0, body)], &p(0, 0, PLAIN, &run(0, "body")));
    let id = c.para("body");
    assert_eq!(c.format(&id)["marginLeft"], 509);
    // An unrequested value keeps its unit and rounding.
    c.ok("paragraph.format", json!({"target":id,"indent":-200}), 0);
    let header = Case::xml(&c.export(), HEADER);
    assert_eq!(header.matches(r#"value="254" unit="CHAR""#).count(), 2);
    c.ok(
        "paragraph.format",
        json!({"target":id,"marginLeft":1000}),
        1,
    );
    let header = Case::xml(&c.export(), HEADER);
    assert!(header.contains(&halved([-200, 1000, 0, 0, 0], 160)));
    c.ok("history.undo", json!({}), 2);
    c.undoes(3);
}

/// Files written by other tools may hold one number in both branches. There is
/// no single current value, but a new one can be stored correctly.
#[test]
fn branches_that_disagree_read_null_and_can_be_rewritten() {
    let ls = percent(160);
    let same = margin([0, 1000, 0, 300, 0]) + &ls;
    let mut c = Case::new(
        &[(0, switch(CASE, &same, &same))],
        &p(0, 0, PLAIN, &run(0, "body")),
    );
    let id = c.para("body");
    assert_eq!(c.format(&id)["marginLeft"], Value::Null);
    assert_eq!(c.format(&id)["spacingAfter"], 0);
    c.ok(
        "paragraph.format",
        json!({"target":id,"marginLeft":2000}),
        0,
    );
    assert_eq!(c.format(&id)["marginLeft"], 2000);
    assert_eq!(c.format(&id)["spacingBefore"], Value::Null, "left alone");
    c.undoes(1);
}
