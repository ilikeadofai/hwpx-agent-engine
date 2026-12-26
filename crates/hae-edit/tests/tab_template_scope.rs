//! Contextual native-tab template selection (N1).
//!
//! A new tab must copy a complete native tab from the target paragraph or from
//! a paragraph with the same `tabPrIDRef`, never the first tab in the section.
//! The two tabPr definitions below deliberately use different stop styles
//! (RIGHT/DASH vs LEFT/NONE) so a document-order borrow is observable.
use hae_diag::{Code, Limits};
use hae_edit::{apply, ControlsPlacement, EditOp};
use hae_model::{Document, Kind, Node};
use hae_package::PackageState;
use hae_zip::Archive;
use std::sync::Arc;

const SECTION: &str = "Contents/section0.xml";
const BASE: &[u8] = include_bytes!("../../../tests/fixtures/control-editing/tab-controls.hwpx");

fn paragraph(inner: &str, para_pr: &str) -> String {
    format!(
        r#"<hp:p paraPrIDRef="{para_pr}"><hp:run charPrIDRef="0"><hp:t>{inner}</hp:t></hp:run></hp:p>"#
    )
}

fn extract<'a>(s: &'a str, start: &str, end: &str) -> &'a str {
    let a = s.find(start).unwrap_or_else(|| panic!("missing {start}"));
    let b = a + s[a..].find(end).unwrap() + end.len();
    &s[a..b]
}

/// Base P1 fixture with two paragraph styles and two tabPr definitions:
/// tabPr 0 = RIGHT/DASH, tabPr 1 = LEFT/NONE plus RIGHT/DASH.
fn document(body: &str) -> Document {
    let limits = Limits::default();
    let archive = Archive::open(BASE.to_vec(), &limits).unwrap();
    let mut state = PackageState::from_archive(&archive);
    let base = String::from_utf8(state.get("Contents/header.xml").unwrap().to_vec()).unwrap();
    let para0 = extract(&base, r#"<hh:paraPr id="0""#, "</hh:paraPr>").to_string();
    let para1 = para0.replace(r#"id="0" tabPrIDRef="0""#, r#"id="1" tabPrIDRef="1""#);
    // OWPML defaults an absent paraPr@tabPrIDRef to tabPr 0. paraPr 2 omits it
    // so the default-inheritance path is witnessable.
    let para2 = para1.replace(r#"id="1" tabPrIDRef="1""#, r#"id="2""#);
    let old_paras = extract(&base, "<hh:paraProperties", "</hh:paraProperties>");
    let new_paras =
        format!(r#"<hh:paraProperties itemCnt="3">{para0}{para1}{para2}</hh:paraProperties>"#);
    let old_tabs = extract(&base, "<hh:tabProperties", "</hh:tabProperties>");
    let new_tabs = concat!(
        r#"<hh:tabProperties itemCnt="2">"#,
        r#"<hh:tabPr id="0" autoTabLeft="0" autoTabRight="0"><hp:switch>"#,
        r#"<hp:case hp:required-namespace="http://www.hancom.co.kr/hwpml/2016/HwpUnitChar">"#,
        r#"<hh:tabItem pos="23102" type="RIGHT" leader="DASH" unit="HWPUNIT"/>"#,
        r#"</hp:case><hp:default><hh:tabItem pos="46205" type="RIGHT" leader="DASH"/>"#,
        r#"</hp:default></hp:switch></hh:tabPr>"#,
        r#"<hh:tabPr id="1" autoTabLeft="0" autoTabRight="0"><hp:switch>"#,
        r#"<hp:case hp:required-namespace="http://www.hancom.co.kr/hwpml/2016/HwpUnitChar">"#,
        r#"<hh:tabItem pos="4303" type="LEFT" leader="NONE" unit="HWPUNIT"/>"#,
        r#"</hp:case><hp:default><hh:tabItem pos="8607" type="LEFT" leader="NONE"/>"#,
        r#"</hp:default></hp:switch><hp:switch>"#,
        r#"<hp:case hp:required-namespace="http://www.hancom.co.kr/hwpml/2016/HwpUnitChar">"#,
        r#"<hh:tabItem pos="12000" type="RIGHT" leader="DASH" unit="HWPUNIT"/>"#,
        r#"</hp:case><hp:default><hh:tabItem pos="24000" type="RIGHT" leader="DASH"/>"#,
        r#"</hp:default></hp:switch></hh:tabPr></hh:tabProperties>"#,
    );
    let header = base
        .replace(old_paras, &new_paras)
        .replace(old_tabs, new_tabs);
    let section = format!(
        r#"<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph">{body}</hs:sec>"#
    );
    state.set("Contents/header.xml", Arc::from(header.into_bytes()));
    state.set(SECTION, Arc::from(section.into_bytes()));
    let plan = hae_package::zip_plan(&archive, &state).unwrap();
    Document::open(hae_zip::write(&archive, &plan).unwrap(), &limits).unwrap()
}

fn by_text(d: &Document, prefix: &str) -> Node {
    d.nodes
        .iter()
        .filter(|n| n.kind == Kind::Paragraph)
        .find(|n| d.para_text(n).unwrap().text.starts_with(prefix))
        .unwrap_or_else(|| panic!("no paragraph starting with {prefix:?}"))
        .clone()
}

fn text(d: &Document, id: &str) -> String {
    d.para_text(d.node(id).unwrap()).unwrap().text
}

fn xml(d: &Document) -> String {
    String::from_utf8(d.payload(SECTION).unwrap().to_vec()).unwrap()
}

fn replace(target: &str, range: std::ops::Range<usize>, text: &str) -> EditOp {
    EditOp::TextReplace {
        target: target.into(),
        range: Some(range),
        text: text.into(),
        preserve: false,
        insert_at: None,
        controls_placement: ControlsPlacement::AfterText,
    }
}

fn body_with_donor() -> String {
    format!(
        "{}{}{}",
        paragraph(r#"TOC<hp:tab width="46205" leader="3" type="2"/>"#, "0"),
        paragraph("BODY", "1"),
        paragraph(r#"LEFT<hp:tab width="8607" leader="0" type="1"/>"#, "1"),
    )
}

#[test]
fn same_tab_pr_donor_wins_over_an_unrelated_first_paragraph() {
    let d = document(&body_with_donor());
    let body = by_text(&d, "BODY");
    let a = apply(&d, &[replace(&body.id, 4..4, "X\tY")]).unwrap();
    assert_eq!(text(&a.doc, &body.id), "BODYX\tY");
    let x = xml(&a.doc);
    assert!(
        x.contains(r#"<hp:t>BODYX<hp:tab width="8607" leader="0" type="1"/>Y</hp:t>"#),
        "{x}"
    );
    assert!(!x.contains(r#"BODYX<hp:tab width="46205""#), "{x}");
    assert!(
        a.diagnostics
            .iter()
            .any(|d| d.code == Code::TabGeometryCopied),
        "{:?}",
        a.diagnostics
    );

    // Deleting the unrelated first paragraph must not change the donor.
    let without_first = format!(
        "{}{}",
        paragraph("BODY", "1"),
        paragraph(r#"LEFT<hp:tab width="8607" leader="0" type="1"/>"#, "1"),
    );
    let d2 = document(&without_first);
    let body2 = by_text(&d2, "BODY");
    let b = apply(&d2, &[replace(&body2.id, 4..4, "X\tY")]).unwrap();
    assert!(
        xml(&b.doc).contains(r#"<hp:t>BODYX<hp:tab width="8607" leader="0" type="1"/>Y</hp:t>"#),
        "{}",
        xml(&b.doc)
    );
}

#[test]
fn no_same_tab_pr_donor_is_an_explicit_refusal() {
    // BODY uses tabPr 1; the only tab in the document belongs to tabPr 0.
    let d = document(&format!(
        "{}{}",
        paragraph(r#"TOC<hp:tab width="46205" leader="3" type="2"/>"#, "0"),
        paragraph("BODY", "1"),
    ));
    let body = by_text(&d, "BODY");
    let original = d.to_hwpx().unwrap();
    let err = apply(&d, &[replace(&body.id, 4..4, "X\tY")]).unwrap_err();
    assert_eq!(err.code(), Code::Unsupported);
    assert_eq!(err.reason(), Some("no_native_tab_template"));
    assert_eq!(d.to_hwpx().unwrap(), original);
    assert_eq!(
        err.diagnostic().detail.as_ref().unwrap()["targetTabPrIDRef"],
        serde_json::json!("1")
    );
}

#[test]
fn same_paragraph_donor_is_used_and_two_tabs_share_the_selection() {
    let d = document(&body_with_donor());
    let toc = by_text(&d, "TOC");
    let a = apply(&d, &[replace(&toc.id, 3..3, "A\tB\tC")]).unwrap();
    let x = xml(&a.doc);
    assert_eq!(text(&a.doc, &toc.id), "TOCA\tB\tC\t");
    assert_eq!(
        x.matches(r#"<hp:tab width="46205" leader="3" type="2"/>"#)
            .count(),
        3,
        "{x}"
    );
    // Only the untouched LEFT paragraph has the other shape.
    assert_eq!(x.matches(r#"<hp:tab width="8607""#).count(), 1, "{x}");
    // Same-paragraph selection is not the cross-paragraph warning.
    assert!(
        !a.diagnostics
            .iter()
            .any(|d| d.code == Code::TabGeometryCopied),
        "{:?}",
        a.diagnostics
    );
}

#[test]
fn multiple_stops_select_the_tab_nearest_the_insertion_position() {
    let d = document(&format!(
        "{}{}",
        paragraph("BODY", "1"),
        paragraph(
            r#"L<hp:tab width="8607" leader="0" type="1"/>M<hp:tab width="12000" leader="3" type="2"/>R"#,
            "1"
        ),
    ));
    let target = by_text(&d, "L\tM\tR");
    let left = apply(&d, &[replace(&target.id, 1..1, "X\tY")]).unwrap();
    assert!(
        xml(&left.doc).contains(r#"X<hp:tab width="8607" leader="0" type="1"/>Y"#),
        "{}",
        xml(&left.doc)
    );
    let right = apply(&d, &[replace(&target.id, 3..3, "X\tY")]).unwrap();
    assert!(
        xml(&right.doc).contains(r#"X<hp:tab width="12000" leader="3" type="2"/>Y"#),
        "{}",
        xml(&right.doc)
    );
}

#[test]
fn a_real_delete_then_replace_batch_keeps_the_donor_after_rescan() {
    let d = document(&body_with_donor());
    let toc = by_text(&d, "TOC");
    let body = by_text(&d, "BODY");
    let a = apply(
        &d,
        &[
            EditOp::ParagraphDelete {
                target: toc.id.clone(),
                count: Some(1),
            },
            replace(&body.id, 4..4, "X\tY"),
        ],
    )
    .unwrap();
    assert_eq!(text(&a.doc, &body.id), "BODYX\tY");
    assert!(
        xml(&a.doc).contains(r#"<hp:t>BODYX<hp:tab width="8607" leader="0" type="1"/>Y</hp:t>"#),
        "{}",
        xml(&a.doc)
    );
}

#[test]
fn paragraph_insert_uses_the_same_tab_pr_donor_and_warns() {
    let d = document(&body_with_donor());
    let body = by_text(&d, "BODY");
    let a = apply(
        &d,
        &[EditOp::ParagraphInsert {
            target: body.id.clone(),
            position: "after".into(),
            text: Some("N\tP".into()),
            count: None,
            format_from: None,
        }],
    )
    .unwrap();
    let created = a.paragraph[0].created[0].node_id.clone();
    assert_eq!(text(&a.doc, &created), "N\tP");
    assert!(
        xml(&a.doc).contains(r#"<hp:t>N<hp:tab width="8607" leader="0" type="1"/>P</hp:t>"#),
        "{}",
        xml(&a.doc)
    );
    assert!(
        a.diagnostics
            .iter()
            .any(|d| d.code == Code::TabGeometryCopied),
        "{:?}",
        a.diagnostics
    );

    // No tabPr-1 donor: paragraph.insert must fail atomically, not invent one.
    let d = document(&format!(
        "{}{}",
        paragraph(r#"TOC<hp:tab width="46205" leader="3" type="2"/>"#, "0"),
        paragraph("BODY", "1"),
    ));
    let body = by_text(&d, "BODY");
    let original = d.to_hwpx().unwrap();
    let err = apply(
        &d,
        &[EditOp::ParagraphInsert {
            target: body.id.clone(),
            position: "after".into(),
            text: Some("N\tP".into()),
            count: None,
            format_from: None,
        }],
    )
    .unwrap_err();
    assert_eq!(err.code(), Code::Unsupported);
    assert_eq!(err.reason(), Some("no_native_tab_template"));
    assert_eq!(d.to_hwpx().unwrap(), original);
}

#[test]
fn before_text_selects_the_donor_at_the_actual_post_control_anchor() {
    let d = document(&format!(
        "{}{}",
        paragraph("BODY", "1"),
        paragraph(
            r#"L<hp:tab width="8607" leader="0" type="1"/>M<hp:tab width="12000" leader="3" type="2"/>R"#,
            "1"
        ),
    ));
    let target = by_text(&d, "L\tM\tR");
    let a = apply(
        &d,
        &[EditOp::TextReplace {
            target: target.id.clone(),
            range: Some(0..4),
            text: "Z\tQ".into(),
            preserve: true,
            insert_at: None,
            controls_placement: ControlsPlacement::BeforeText,
        }],
    )
    .unwrap();
    assert_eq!(text(&a.doc, &target.id), "\t\tZ\tQR");
    let x = xml(&a.doc);
    assert!(
        x.contains(r#"Z<hp:tab width="12000" leader="3" type="2"/>Q"#),
        "{x}"
    );
    assert!(!x.contains(r#"Z<hp:tab width="8607""#), "{x}");
}

#[test]
fn two_tabs_in_one_request_can_use_different_contextual_donors() {
    let d = document(&format!(
        "{}{}",
        paragraph("BODY", "1"),
        paragraph(
            r#"L<hp:tab width="8607" leader="0" type="1"/>MMMM<hp:tab width="12000" leader="3" type="2"/>R"#,
            "1"
        ),
    ));
    let body = by_text(&d, "BODY");
    let a = apply(&d, &[replace(&body.id, 2..2, "A\tB\tC")]).unwrap();
    assert_eq!(text(&a.doc, &body.id), "BOA\tB\tCDY");
    let x = xml(&a.doc);
    assert!(
        x.contains(
            r#"BOA<hp:tab width="8607" leader="0" type="1"/>B<hp:tab width="12000" leader="3" type="2"/>CDY"#
        ),
        "{x}"
    );
}

#[test]
fn an_absent_para_pr_tab_pr_reference_inherits_tab_pr_zero() {
    let d = document(&format!(
        "{}{}",
        paragraph(r#"TOC<hp:tab width="46205" leader="3" type="2"/>"#, "0"),
        paragraph("BODY", "2"),
    ));
    let body = by_text(&d, "BODY");
    let a = apply(&d, &[replace(&body.id, 4..4, "X\tY")]).unwrap();
    assert!(
        xml(&a.doc).contains(r#"<hp:t>BODYX<hp:tab width="46205" leader="3" type="2"/>Y</hp:t>"#),
        "{}",
        xml(&a.doc)
    );
}
