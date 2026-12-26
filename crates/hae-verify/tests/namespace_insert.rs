//! Independent gate coverage for `paragraph.insert` (C1) and `table.insert`
//! (C2) across paragraph-namespace shapes.
//!
//! The candidates here are written literally from the contract (the verifier's
//! own serializer is not called), and every source package is built from
//! `hae_package::create` and rewritten. This crate has no `hae-edit`/`hae-model`
//! dependency, so a rule bug shared with the editor is still caught.
use hae_diag::Limits;
use hae_package::create::{create_hwpx, DocumentSpec};
use hae_package::{zip_plan, PackageState, NS_HP, NS_HP10};
use hae_verify::{verify_archive, VerifyOperation};
use hae_xml::XmlDoc;
use hae_zip::Archive;
use std::sync::Arc;

const SECTION: &str = "Contents/section0.xml";
const FOREIGN: &str = "http://example.com/not-hwpml";

fn limits() -> Limits {
    Limits::default()
}

fn base() -> Vec<u8> {
    create_hwpx(
        &DocumentSpec {
            title: None,
            paragraphs: vec!["root".to_string(), "target".to_string()],
        },
        &limits(),
    )
    .unwrap()
}

/// Rewrite only `Contents/section0.xml` and rezip, preserving every other entry.
fn rewrite(bytes: &[u8], f: impl FnOnce(String) -> String) -> Vec<u8> {
    let archive = Archive::open(bytes.to_vec(), &limits()).unwrap();
    let mut state = PackageState::from_archive(&archive);
    let text = String::from_utf8(state.get(SECTION).unwrap().to_vec()).unwrap();
    state.set(SECTION, Arc::from(f(text).into_bytes()));
    let plan = zip_plan(&archive, &state).unwrap();
    hae_zip::write(&archive, &plan).unwrap()
}

fn alternate(bytes: &[u8]) -> Vec<u8> {
    rewrite(bytes, |s| {
        s.replace("xmlns:hp=", "xmlns:hpx=").replace("hp:", "hpx:")
    })
}

fn default_ns(bytes: &[u8]) -> Vec<u8> {
    rewrite(bytes, |s| {
        s.replace("xmlns:hp=", "xmlns=").replace("hp:", "")
    })
}

fn default_2016(bytes: &[u8]) -> Vec<u8> {
    rewrite(bytes, |s| {
        s.replace("xmlns:hp=", "xmlns=")
            .replace("hp:", "")
            .replace(NS_HP, NS_HP10)
    })
}

fn rebound(bytes: &[u8]) -> Vec<u8> {
    rewrite(bytes, |s| {
        s.replace("xmlns:hp=", "xmlns:hpx=")
            .replace("hp:", "hpx:")
            .replacen(
                "xmlns:hpx=",
                &format!("xmlns:hp=\"{FOREIGN}\" xmlns:hpx="),
                1,
            )
    })
}

fn section_of(bytes: &[u8]) -> String {
    let archive = Archive::open(bytes.to_vec(), &limits()).unwrap();
    let state = PackageState::from_archive(&archive);
    String::from_utf8(state.get(SECTION).unwrap().to_vec()).unwrap()
}

fn candidate(original: &[u8], new_section: &str) -> Vec<u8> {
    let archive = Archive::open(original.to_vec(), &limits()).unwrap();
    let mut state = PackageState::from_archive(&archive);
    state.set(SECTION, Arc::from(new_section.as_bytes()));
    let plan = zip_plan(&archive, &state).unwrap();
    hae_zip::write(&archive, &plan).unwrap()
}

struct Anchor {
    path: Vec<usize>,
    outer_end: usize,
    outer_start: usize,
    /// The target's outer bytes without its `id` token.
    without_id: String,
    /// The target's literal text element, e.g. `<hp:t>target</hp:t>`.
    text_el: String,
}

fn anchor(section: &str) -> Anchor {
    let d = XmlDoc::parse(Arc::<[u8]>::from(section.as_bytes())).unwrap();
    let p = d
        .iter()
        .filter(|(_, e)| e.local == "p")
        .find(|(i, _)| {
            let raw = d.raw(d.el(*i).outer());
            raw.windows(6).any(|w| w == b"target")
        })
        .map(|(i, _)| i)
        .unwrap();
    let outer = String::from_utf8(d.raw(d.el(p).outer()).to_vec()).unwrap();
    let id = d.el(p).attr_value("id").unwrap().to_string();
    let without_id = outer.replacen(&format!(" id=\"{id}\""), "", 1);
    assert_ne!(without_id, outer, "id token was not removed");
    let t = d.descendants(p).find(|&i| d.el(i).local == "t").unwrap();
    let text_el = String::from_utf8(d.raw(d.el(t).outer()).to_vec()).unwrap();
    Anchor {
        path: d.path(p),
        outer_end: d.el(p).outer().end,
        outer_start: d.el(p).outer().start,
        without_id,
        text_el,
    }
}

fn insert_at(section: &str, at: usize, blob: &str) -> String {
    format!("{}{}{}", &section[..at], blob, &section[at..])
}

fn paragraph_op(path: Vec<usize>, text: &str) -> VerifyOperation {
    VerifyOperation::ParagraphInsert {
        entry: SECTION.into(),
        path,
        position: "after".into(),
        text: Some(text.into()),
        count: 1,
        format_from: None,
    }
}

fn table_op(path: Vec<usize>) -> VerifyOperation {
    VerifyOperation::TableInsert {
        entry: SECTION.into(),
        path,
        position: "after".into(),
        rows: 1,
        columns: 1,
        width: 3000,
        row_height: 900,
        cells: Vec::new(),
        style: hae_verify::TableStyle::default(),
    }
}

fn accept(original: &[u8], new_section: &str, op: VerifyOperation) {
    let archive = Archive::open(original.to_vec(), &limits()).unwrap();
    let candidate = candidate(original, new_section);
    verify_archive(&archive, &candidate, std::slice::from_ref(&op), &limits()).unwrap();
}

fn reject(original: &[u8], new_section: &str, op: VerifyOperation) {
    let archive = Archive::open(original.to_vec(), &limits()).unwrap();
    let candidate = candidate(original, new_section);
    assert!(
        verify_archive(&archive, &candidate, std::slice::from_ref(&op), &limits()).is_err(),
        "candidate should have been refused"
    );
}

/// One empty 1x1 native table, written literally from the contract.
fn one_cell_table(prefix: &str, xmlns: &str, shape_id: u32, pid: u32) -> String {
    format!(
        "<{p}:tbl{xmlns} id=\"{sid}\" zOrder=\"0\" numberingType=\"TABLE\" \
         textWrap=\"TOP_AND_BOTTOM\" textFlow=\"BOTH_SIDES\" lock=\"0\" \
         dropcapstyle=\"None\" pageBreak=\"CELL\" repeatHeader=\"0\" \
         rowCnt=\"1\" colCnt=\"1\" cellSpacing=\"0\" borderFillIDRef=\"2\" noAdjust=\"0\">\
         <{p}:sz width=\"3000\" widthRelTo=\"ABSOLUTE\" height=\"900\" heightRelTo=\"ABSOLUTE\" \
         protect=\"0\"/>\
         <{p}:pos treatAsChar=\"1\" affectLSpacing=\"0\" flowWithText=\"1\" allowOverlap=\"0\" \
         holdAnchorAndSO=\"0\" vertRelTo=\"PARA\" horzRelTo=\"PARA\" vertAlign=\"TOP\" \
         horzAlign=\"LEFT\" vertOffset=\"0\" horzOffset=\"0\"/>\
         <{p}:outMargin left=\"0\" right=\"0\" top=\"0\" bottom=\"0\"/>\
         <{p}:inMargin left=\"510\" right=\"510\" top=\"141\" bottom=\"141\"/>\
         <{p}:tr><{p}:tc name=\"\" header=\"0\" hasMargin=\"0\" protect=\"0\" editable=\"0\" \
         dirty=\"0\" borderFillIDRef=\"2\">\
         <{p}:subList id=\"\" textDirection=\"HORIZONTAL\" lineWrap=\"BREAK\" vertAlign=\"TOP\" \
         linkListIDRef=\"0\" linkListNextIDRef=\"0\" textWidth=\"0\" textHeight=\"0\" \
         hasTextRef=\"0\" hasNumRef=\"0\">\
         <{p}:p id=\"{pid}\" paraPrIDRef=\"0\" styleIDRef=\"0\" pageBreak=\"0\" columnBreak=\"0\" \
         merged=\"0\"><{p}:run charPrIDRef=\"0\"><{p}:t/></{p}:run></{p}:p></{p}:subList>\
         <{p}:cellAddr colAddr=\"0\" rowAddr=\"0\"/>\
         <{p}:cellSpan colSpan=\"1\" rowSpan=\"1\"/>\
         <{p}:cellSz width=\"3000\" height=\"900\"/>\
         <{p}:cellMargin left=\"510\" right=\"510\" top=\"141\" bottom=\"141\"/></{p}:tc></{p}:tr></{p}:tbl>",
        p = prefix,
        xmlns = xmlns,
        sid = shape_id,
        pid = pid
    )
}

// ------------------------------------------------------------- paragraph

#[test]
fn paragraph_insert_literal_candidates_are_accepted() {
    for (name, bytes) in [
        ("alternate", alternate(&base())),
        ("default", default_ns(&base())),
        ("default2016", default_2016(&base())),
        ("rebound", rebound(&base())),
    ] {
        let section = section_of(&bytes);
        let a = anchor(&section);
        let blob = a.without_id.replace("target", "new");
        let new_section = insert_at(&section, a.outer_end, &blob);
        accept(&bytes, &new_section, paragraph_op(a.path, "new"));
        assert!(blob.contains(">new<"), "{name}: {blob}");
    }
}

#[test]
fn paragraph_insert_wrong_text_or_position_is_rejected() {
    let bytes = default_ns(&base());
    let section = section_of(&bytes);
    let a = anchor(&section);
    // Wrong text: a plausible but non-requested clone.
    let wrong = a.without_id.replace("target", "other");
    reject(
        &bytes,
        &insert_at(&section, a.outer_end, &wrong),
        paragraph_op(a.path.clone(), "new"),
    );
    // Right text, wrong side of the anchor (before instead of after).
    let good = a.without_id.replace("target", "new");
    reject(
        &bytes,
        &insert_at(&section, a.outer_start, &good),
        paragraph_op(a.path, "new"),
    );
}

#[test]
fn paragraph_insert_with_a_foreign_element_is_rejected() {
    let bytes = alternate(&base());
    let section = section_of(&bytes);
    let a = anchor(&section);
    let blob = a.without_id.replace("target", "new");
    let mut new_section = insert_at(&section, a.outer_end, &blob);
    new_section = new_section.replace(
        "</hs:sec>",
        "<zz:x xmlns:zz=\"http://example.com/zz\"/></hs:sec>",
    );
    reject(&bytes, &new_section, paragraph_op(a.path, "new"));
}

// ------------------------------------------------------------------ table

#[test]
fn table_insert_literal_candidates_are_accepted() {
    let cases = [
        (
            "alternate",
            alternate(&base()),
            one_cell_table("hpx", "", 1, 3),
        ),
        (
            "default",
            default_ns(&base()),
            one_cell_table("hp", &format!(" xmlns:hp=\"{NS_HP}\""), 1, 3),
        ),
        (
            "default2016",
            default_2016(&base()),
            one_cell_table("hp", &format!(" xmlns:hp=\"{NS_HP10}\""), 1, 3),
        ),
        ("rebound", rebound(&base()), one_cell_table("hpx", "", 1, 3)),
    ];
    for (name, bytes, table) in cases {
        let section = section_of(&bytes);
        let a = anchor(&section);
        let carrier = a.without_id.replace(&a.text_el, &table);
        let new_section = insert_at(&section, a.outer_end, &carrier);
        accept(&bytes, &new_section, table_op(a.path));
        assert!(carrier.contains(":tbl"), "{name}: {carrier}");
    }
}

#[test]
fn table_insert_out_of_target_or_foreign_element_is_rejected() {
    let bytes = default_ns(&base());
    let section = section_of(&bytes);
    let a = anchor(&section);
    let table = one_cell_table("hp", &format!(" xmlns:hp=\"{NS_HP}\""), 1, 3);
    let carrier = a.without_id.replace(&a.text_el, &table);
    // Out of target: the table lands before the anchor while the request says after.
    reject(
        &bytes,
        &insert_at(&section, a.outer_start, &carrier),
        table_op(a.path.clone()),
    );
    // Foreign element: an unrelated namespace subtree appears in the section.
    let mut extra = insert_at(&section, a.outer_end, &carrier);
    extra = extra.replace(
        "</hs:sec>",
        "<zz:x xmlns:zz=\"http://example.com/zz\"/></hs:sec>",
    );
    reject(&bytes, &extra, table_op(a.path));
}

#[test]
fn table_insert_writes_the_requested_vertical_position_only() {
    let bytes = alternate(&base());
    let section = section_of(&bytes);
    let a = anchor(&section);
    let table = one_cell_table("hpx", "", 1, 3);
    let place = |table: &str| {
        let carrier = a.without_id.replace(&a.text_el, table);
        insert_at(&section, a.outer_end, &carrier)
    };
    // The cell's list, not the table's own position.
    let cell = |align: &str| {
        let list = "lineWrap=\"BREAK\" vertAlign=";
        table.replace(&format!("{list}\"TOP\""), &format!("{list}\"{align}\""))
    };
    let op = |align: Option<hae_verify::VerticalAlign>| {
        let mut op = table_op(a.path.clone());
        if let VerifyOperation::TableInsert { style, .. } = &mut op {
            style.vertical_align = align;
        }
        op
    };
    let center = Some(hae_verify::VerticalAlign::Center);
    accept(&bytes, &place(&cell("CENTER")), op(center));
    accept(&bytes, &place(&table), op(None));
    for wrong in ["TOP", "BOTTOM"] {
        reject(&bytes, &place(&cell(wrong)), op(center));
    }
    reject(&bytes, &place(&cell("CENTER")), op(None));
}
