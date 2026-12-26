//! `paragraph.format` pagination flags (spike perfection-20261019/pagination).
//!
//! Four flat optional booleans — `keepWithNext`, `keepLines`, `widowOrphan`,
//! `pageBreakBefore` — splice only the value span of the same-named
//! `hh:breakSetting` attribute of the target paragraph's `hh:paraPr`, as `1`/`0`.
//! The clone/reuse/noop/anchor/cache machinery is the existing `align`/
//! line-spacing path; every unrequested byte (unknown attrs/elements, malformed
//! unrequested flags, `switch` copies) is preserved. A missing `hh:breakSetting`
//! or a missing requested attribute is refused (`UNSUPPORTED`/`paraPr_shape`),
//! never synthesized.
//!
//! Fixtures are synthetic, built from the shared adversarial seed; no user
//! document is copied.

use hae_diag::{Code, Limits};
use hae_edit::{apply, Alignment, EditOp, LineSpacing, ResourceChange};
use hae_model::{Document, Kind};
use hae_package::PackageState;
use hae_zip::Archive;
use std::sync::Arc;

const MAX_ID: &str = "18446744073709551615";
const MAX_ID_MINUS_1: &str = "18446744073709551614";

/// Build a synthetic document from an explicit `hh:paraProperties` container
/// and section body (same shape as `format_boundaries.rs`).
fn doc_with(para_props: &str, section_body: &str) -> Document {
    let limits = Limits::default();
    let seed = include_bytes!("../../../tests/fixtures/adversarial/valid_base.hwpx").to_vec();
    let archive = Archive::open(seed, &limits).unwrap();
    let mut state = PackageState::from_archive(&archive);
    let section = format!(
        r#"<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hh="http://www.hancom.co.kr/hwpml/2011/head" xmlns:x="urn:test:opaque">{section_body}</hs:sec>"#
    );
    state.set("Contents/section0.xml", Arc::from(section.into_bytes()));
    let header = format!(
        r#"<hh:head xmlns:hh="http://www.hancom.co.kr/hwpml/2011/head" xmlns:x="urn:opaque"><hh:refList><hh:charProperties itemCnt="1"><hh:charPr id="0"/></hh:charProperties>{para_props}</hh:refList></hh:head>"#
    );
    state.set("Contents/header.xml", Arc::from(header.into_bytes()));
    let plan = hae_package::zip_plan(&archive, &state).unwrap();
    Document::open(hae_zip::write(&archive, &plan).unwrap(), &limits).unwrap()
}

/// The six real `hh:breakSetting` attributes in their public-corpus order.
fn attrs(keep_with_next: &str, keep_lines: &str, widow_orphan: &str, page_break: &str) -> String {
    format!(
        r#"breakLatinWord="BREAK" breakNonLatinWord="BREAK" widowOrphan="{widow_orphan}" keepWithNext="{keep_with_next}" keepLines="{keep_lines}" pageBreakBefore="{page_break}" lineWrap="BREAK""#
    )
}

/// One paraPr carrying alignment, percent line spacing, a `breakSetting` with
/// caller-controlled attribute spellings, and stable unknown content.
fn pp(id: &str, horizontal: &str, break_attrs: &str) -> String {
    format!(
        r#"<hh:paraPr id="{id}" x:keep="preserve"><hh:align horizontal="{horizontal}" vertical="BASELINE"/><hh:lineSpacing type="PERCENT" value="160"/><hh:breakSetting {break_attrs}/><x:untouched>opaque</x:untouched></hh:paraPr>"#
    )
}

/// A paraPr that lacks `hh:breakSetting` entirely (fail-closed source).
fn pp_without_break(id: &str, horizontal: &str) -> String {
    format!(
        r#"<hh:paraPr id="{id}" x:keep="preserve"><hh:align horizontal="{horizontal}" vertical="BASELINE"/><hh:lineSpacing type="PERCENT" value="160"/><x:untouched>opaque</x:untouched></hh:paraPr>"#
    )
}

fn p(text: &str, pref: &str) -> String {
    format!(
        r#"<hp:p paraPrIDRef="{pref}"><hp:run charPrIDRef="0"><hp:t>{text}</hp:t></hp:run><hp:linesegarray/></hp:p>"#
    )
}

fn para(d: &Document, i: usize) -> String {
    d.nodes
        .iter()
        .filter(|n| n.kind == Kind::Paragraph)
        .nth(i)
        .unwrap()
        .id
        .clone()
}

fn header(d: &Document) -> String {
    String::from_utf8(d.payload("Contents/header.xml").unwrap().to_vec()).unwrap()
}

fn section(d: &Document) -> String {
    String::from_utf8(d.payload("Contents/section0.xml").unwrap().to_vec()).unwrap()
}

fn spacing(value: u32) -> LineSpacing {
    serde_json::from_value(serde_json::json!({"kind": "percent", "value": value})).unwrap()
}

#[allow(clippy::too_many_arguments)]
fn op(
    target: String,
    alignment: Option<Alignment>,
    line_spacing: Option<LineSpacing>,
    keep_with_next: Option<bool>,
    keep_lines: Option<bool>,
    widow_orphan: Option<bool>,
    page_break_before: Option<bool>,
) -> EditOp {
    EditOp::ParagraphFormat {
        target,
        alignment,
        line_spacing,
        keep_with_next,
        keep_lines,
        widow_orphan,
        page_break_before,
        margins: Default::default(),
    }
}

/// True/false splice only the requested value spans; the source definition and
/// every unrequested byte stay identical.
#[test]
fn true_and_false_flags_splice_only_their_value_spans() {
    let source = attrs("0", "0", "0", "1");
    let d = doc_with(
        &format!(
            r#"<hh:paraProperties itemCnt="1">{}</hh:paraProperties>"#,
            pp("0", "JUSTIFY", &source)
        ),
        &p("target", "0"),
    );
    // keepWithNext 0->1 and pageBreakBefore 1->0; the other two are absent.
    let a = apply(
        &d,
        &[op(
            para(&d, 0),
            None,
            None,
            Some(true),
            None,
            None,
            Some(false),
        )],
    )
    .unwrap();
    let h = header(&a.doc);
    assert_eq!(h.matches("<hh:paraPr ").count(), 2);
    // The original definition is byte-identical (unrequested flags untouched).
    assert_eq!(h.matches(&source).count(), 1);
    // The clone carries exactly the requested 1/0 and nothing else differs.
    assert!(h.contains(&attrs("1", "0", "0", "0")));
    assert_eq!(h.matches("x:keep=\"preserve\"").count(), 2);
    assert_eq!(h.matches("<x:untouched>opaque</x:untouched>").count(), 2);
    assert!(section(&a.doc).contains(r#"<hp:p paraPrIDRef="1""#));
    assert_eq!(
        a.resource_changes,
        [ResourceChange {
            kind: "paraPr",
            resource_id: "1".into(),
            action: "added",
        }]
    );
}

/// A request whose value already matches the current definition is a
/// byte-identical noop with no resource or history entry.
#[test]
fn same_flag_value_is_a_byte_identical_noop() {
    let d = doc_with(
        &format!(
            r#"<hh:paraProperties itemCnt="1">{}</hh:paraProperties>"#,
            pp("0", "JUSTIFY", &attrs("1", "0", "0", "0"))
        ),
        &p("target", "0"),
    );
    let before = d.to_hwpx().unwrap();
    let a = apply(
        &d,
        &[op(para(&d, 0), None, None, Some(true), None, None, None)],
    )
    .unwrap();
    assert!(a.changed_ids.is_empty());
    assert!(a.resource_changes.is_empty());
    assert!(a.intents.is_empty());
    assert_eq!(a.doc.to_hwpx().unwrap(), before);
}

/// Multiple flags combine with alignment and line spacing into one definition,
/// and the intent records every requested field flat/camelCase.
#[test]
fn multiflag_mixes_with_alignment_and_spacing() {
    let source = attrs("0", "0", "0", "0");
    let d = doc_with(
        &format!(
            r#"<hh:paraProperties itemCnt="1">{}</hh:paraProperties>"#,
            pp("0", "LEFT", &source)
        ),
        &p("target", "0"),
    );
    let a = apply(
        &d,
        &[op(
            para(&d, 0),
            Some(Alignment::Center),
            Some(spacing(200)),
            Some(true),
            Some(true),
            Some(true),
            Some(true),
        )],
    )
    .unwrap();
    let h = header(&a.doc);
    assert!(h.contains(&attrs("1", "1", "1", "1")));
    assert!(h.contains(r#"<hh:align horizontal="CENTER" vertical="BASELINE"/>"#));
    assert!(h.contains(r#"<hh:lineSpacing type="PERCENT" value="200""#));
    assert_eq!(h.matches(&source).count(), 1);
    let intents = serde_json::to_value(&a.intents).unwrap();
    let intent = &intents[0];
    assert_eq!(intent["op"], "paragraph.format");
    assert_eq!(intent["alignment"], "CENTER");
    assert_eq!(intent["lineSpacingPercent"], 200);
    assert_eq!(intent["keepWithNext"], true);
    assert_eq!(intent["keepLines"], true);
    assert_eq!(intent["widowOrphan"], true);
    assert_eq!(intent["pageBreakBefore"], true);
}

/// A paraPr without `hh:breakSetting` cannot honor a flag: refuse rather than
/// synthesize, and leave the document usable for a supported request.
#[test]
fn missing_break_setting_is_refused() {
    let d = doc_with(
        &format!(
            r#"<hh:paraProperties itemCnt="1">{}</hh:paraProperties>"#,
            pp_without_break("0", "JUSTIFY")
        ),
        &p("target", "0"),
    );
    let e = apply(
        &d,
        &[op(para(&d, 0), None, None, Some(true), None, None, None)],
    )
    .unwrap_err();
    assert_eq!(e.code(), Code::Unsupported);
    assert_eq!(e.reason(), Some("paraPr_shape"));

    // Follow-up on the same document: an alignment-only request still works and
    // produces the expected clone (the failure left no partial state behind).
    let a = apply(
        &d,
        &[op(
            para(&d, 0),
            Some(Alignment::Center),
            None,
            None,
            None,
            None,
            None,
        )],
    )
    .unwrap();
    assert!(header(&a.doc).contains(r#"<hh:align horizontal="CENTER" vertical="BASELINE"/>"#));
    assert_eq!(header(&a.doc).matches("<hh:paraPr ").count(), 2);
}

/// A `breakSetting` that exists but lacks the requested attribute is refused;
/// a flag whose attribute does exist is still applied.
#[test]
fn missing_requested_attribute_is_refused_but_present_flags_apply() {
    // keepWithNext is absent from the source element.
    let partial = r#"widowOrphan="0" keepLines="0" pageBreakBefore="0" lineWrap="BREAK""#;
    let d = doc_with(
        &format!(
            r#"<hh:paraProperties itemCnt="1">{}</hh:paraProperties>"#,
            pp("0", "JUSTIFY", partial)
        ),
        &p("target", "0"),
    );
    let e = apply(
        &d,
        &[op(para(&d, 0), None, None, Some(true), None, None, None)],
    )
    .unwrap_err();
    assert_eq!(e.code(), Code::Unsupported);
    assert_eq!(e.reason(), Some("paraPr_shape"));

    let a = apply(
        &d,
        &[op(para(&d, 0), None, None, None, Some(true), None, None)],
    )
    .unwrap();
    let h = header(&a.doc);
    assert!(h.contains(r#"keepLines="1""#));
    // Every other attribute keeps its original spelling in both definitions.
    assert_eq!(h.matches(partial).count(), 1);
}

/// Unrequested malformed/exotic flag spellings and unknown markup are preserved
/// verbatim in the clone; only the requested value span changes.
#[test]
fn unrequested_malformed_flags_and_unknown_bytes_are_preserved() {
    let weird = r#"widowOrphan="0" keepWithNext="0" keepLines="MALFORMED" pageBreakBefore="TRUE" lineWrap="SQUEEZE""#;
    let d = doc_with(
        &format!(
            r#"<hh:paraProperties itemCnt="1">{}</hh:paraProperties>"#,
            pp("0", "JUSTIFY", weird)
        ),
        &p("target", "0"),
    );
    let a = apply(
        &d,
        &[op(para(&d, 0), None, None, Some(true), None, None, None)],
    )
    .unwrap();
    let h = header(&a.doc);
    assert_eq!(h.matches(weird).count(), 1);
    assert!(h.contains(r#"keepWithNext="1""#));
    assert!(h.contains(r#"keepLines="MALFORMED""#));
    assert!(h.contains(r#"pageBreakBefore="TRUE""#));
    assert!(h.contains(r#"lineWrap="SQUEEZE""#));
    assert_eq!(h.matches("x:keep=\"preserve\"").count(), 2);
}

/// Formatting one of two paragraphs that share a source style repoints only the
/// target: the shared source stays byte-identical for its other users.
#[test]
fn shared_source_style_is_preserved_for_other_paragraphs() {
    let source = attrs("0", "0", "0", "0");
    let d = doc_with(
        &format!(
            r#"<hh:paraProperties itemCnt="1">{}</hh:paraProperties>"#,
            pp("0", "JUSTIFY", &source)
        ),
        &(p("figure", "0") + &p("caption", "0")),
    );
    let a = apply(
        &d,
        &[op(
            para(&d, 0),
            None,
            None,
            Some(true),
            Some(true),
            None,
            None,
        )],
    )
    .unwrap();
    let sec = section(&a.doc);
    assert!(sec.contains(r#"<hp:p paraPrIDRef="1"><hp:run charPrIDRef="0"><hp:t>figure"#));
    assert!(sec.contains(r#"<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>caption"#));
    // The shared source definition is untouched in the header.
    assert_eq!(header(&a.doc).matches(&source).count(), 1);
    assert_eq!(header(&a.doc).matches("<hh:paraPr ").count(), 2);
}

/// The max-ID boundary stays a noop or a pure reuse even with pagination flags,
/// so exhaustion is never triggered for a satisfiable request.
#[test]
fn max_id_noop_and_reuse_are_preserved_with_flags() {
    // Same value at the max id: byte-identical noop, no allocation attempted.
    let d = doc_with(
        &format!(
            r#"<hh:paraProperties itemCnt="1">{}</hh:paraProperties>"#,
            pp(MAX_ID, "JUSTIFY", &attrs("1", "0", "0", "0"))
        ),
        &p("target", MAX_ID),
    );
    let before = d.to_hwpx().unwrap();
    let a = apply(
        &d,
        &[op(para(&d, 0), None, None, Some(true), None, None, None)],
    )
    .unwrap();
    assert!(a.resource_changes.is_empty());
    assert_eq!(a.doc.to_hwpx().unwrap(), before);

    // A different value but a byte-equivalent definition exists: reuse it.
    let d = doc_with(
        &format!(
            r#"<hh:paraProperties itemCnt="2">{}{}</hh:paraProperties>"#,
            pp(MAX_ID_MINUS_1, "JUSTIFY", &attrs("1", "0", "0", "0")),
            pp(MAX_ID, "JUSTIFY", &attrs("0", "0", "0", "0")),
        ),
        &p("target", MAX_ID),
    );
    let a = apply(
        &d,
        &[op(para(&d, 0), None, None, Some(true), None, None, None)],
    )
    .unwrap();
    assert_eq!(header(&a.doc), header(&d));
    assert_eq!(
        a.resource_changes,
        [ResourceChange {
            kind: "paraPr",
            resource_id: MAX_ID_MINUS_1.into(),
            action: "reused",
        }]
    );
    assert!(section(&a.doc).contains(&format!(r#"<hp:p paraPrIDRef="{MAX_ID_MINUS_1}""#)));
}

/// Six figures sharing one caption paraPr allocate exactly one new definition:
/// the first step adds it, the next five reuse it, and the source is untouched.
#[test]
fn six_same_source_paragraphs_reuse_one_definition() {
    let source = attrs("0", "0", "0", "0");
    let body: String = ["a", "b", "c", "d", "e", "f"]
        .iter()
        .map(|t| p(t, "0"))
        .collect();
    let d = doc_with(
        &format!(
            r#"<hh:paraProperties itemCnt="1">{}</hh:paraProperties>"#,
            pp("0", "JUSTIFY", &source)
        ),
        &body,
    );
    let ops: Vec<EditOp> = (0..6)
        .map(|i| op(para(&d, i), None, None, Some(true), None, None, None))
        .collect();
    let a = apply(&d, &ops).unwrap();

    let h = header(&a.doc);
    assert_eq!(h.matches("<hh:paraPr ").count(), 2);
    assert!(h.contains(r#"itemCnt="2""#));
    // The shared source definition is byte-identical.
    assert_eq!(h.matches(&source).count(), 1);

    let mut expected = vec![ResourceChange {
        kind: "paraPr",
        resource_id: "1".into(),
        action: "added",
    }];
    expected.extend((0..5).map(|_| ResourceChange {
        kind: "paraPr",
        resource_id: "1".into(),
        action: "reused",
    }));
    assert_eq!(a.resource_changes, expected);

    for text in ["a", "b", "c", "d", "e", "f"] {
        assert!(
            section(&a.doc).contains(&format!(
                r#"<hp:p paraPrIDRef="1"><hp:run charPrIDRef="0"><hp:t>{text}"#
            )),
            "{text} should share the clone"
        );
    }
}

/// All six requested parameters absent (no alignment, no spacing, four null
/// flags) is an empty request, not a noop.
#[test]
fn all_absent_is_an_invalid_request() {
    let d = doc_with(
        &format!(
            r#"<hh:paraProperties itemCnt="1">{}</hh:paraProperties>"#,
            pp("0", "JUSTIFY", &attrs("0", "0", "0", "0"))
        ),
        &p("target", "0"),
    );
    let e = apply(&d, &[op(para(&d, 0), None, None, None, None, None, None)]).unwrap_err();
    assert_eq!(e.code(), Code::InvalidRequest);
}
