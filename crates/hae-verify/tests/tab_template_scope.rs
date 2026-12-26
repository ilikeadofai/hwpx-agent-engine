//! Independent gate coverage for contextual native-tab selection (N1/N5/N7).
//!
//! This test crate does not call `hae-edit`; candidates are hand-written from
//! the request and the pre-edit XML. A wrong tabPr, leader, type, width or a
//! bare tab must be rejected by exact expected-byte comparison.
use hae_diag::{Code, Limits};
use hae_package::PackageState;
use hae_verify::{
    verify_candidate, ControlsPlacement, TextInsertAt, TextPlacement, VerifyOperation,
};
use hae_zip::{Archive, OutEntry};
use std::sync::Arc;

const SECTION: &str = "Contents/section0.xml";
const BASE: &[u8] = include_bytes!("../../../tests/fixtures/control-editing/tab-controls.hwpx");

fn state_of(bytes: &[u8]) -> PackageState {
    let archive = Archive::open(bytes.to_vec(), &Limits::default()).unwrap();
    PackageState::from_archive(&archive)
}

fn section(state: &PackageState) -> String {
    String::from_utf8(state.get(SECTION).unwrap().to_vec()).unwrap()
}

fn candidate(state: &PackageState, next: String) -> PackageState {
    let mut out = state.clone();
    out.set(SECTION, Arc::from(next.into_bytes()));
    out
}

fn zip(state: &PackageState) -> Vec<u8> {
    let empty = Archive::open(
        vec![
            0x50, 0x4b, 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        &Limits::default(),
    )
    .unwrap();
    let plan: Vec<_> = state
        .entries
        .iter()
        .map(|e| OutEntry::Add {
            name: e.name.clone(),
            payload: e.payload.clone(),
            method: 0,
        })
        .collect();
    hae_zip::write(&empty, &plan).unwrap()
}

fn result(
    original: &PackageState,
    candidate: &PackageState,
    op: VerifyOperation,
) -> hae_diag::Result<hae_verify::VerifyReport> {
    verify_candidate(original, &zip(candidate), &[op], &Limits::default())
}

fn reason(
    original: &PackageState,
    candidate: &PackageState,
    op: VerifyOperation,
) -> Option<String> {
    let err = result(original, candidate, op).unwrap_err();
    assert_eq!(err.code(), Code::VerifyFailed, "{err:?}");
    err.reason().map(str::to_string)
}

fn replace(path: usize, range: Option<std::ops::Range<usize>>, text: &str) -> VerifyOperation {
    VerifyOperation::TextReplace {
        entry: SECTION.into(),
        path: vec![path],
        range,
        replacement: text.into(),
        preserve: false,
        insert_at: None,
        controls_placement: ControlsPlacement::AfterText,
    }
}

fn paragraph(inner: &str, para_pr: &str) -> String {
    format!(r#"<hp:p paraPrIDRef="{para_pr}"><hp:run charPrIDRef="0">{inner}</hp:run></hp:p>"#)
}

fn extract<'a>(s: &'a str, start: &str, end: &str) -> &'a str {
    let a = s.find(start).unwrap_or_else(|| panic!("missing {start}"));
    let b = a + s[a..].find(end).unwrap() + end.len();
    &s[a..b]
}

/// Same two-style header as the editor test, built independently from the
/// public P1 fixture. tabPr 0 = RIGHT/DASH; tabPr 1 = LEFT/NONE + RIGHT/DASH.
fn custom_state(body: &str) -> PackageState {
    let limits = Limits::default();
    let archive = Archive::open(BASE.to_vec(), &limits).unwrap();
    let mut state = PackageState::from_archive(&archive);
    let base = String::from_utf8(state.get("Contents/header.xml").unwrap().to_vec()).unwrap();
    let para0 = extract(&base, r#"<hh:paraPr id="0""#, "</hh:paraPr>").to_string();
    let para1 = para0.replace(r#"id="0" tabPrIDRef="0""#, r#"id="1" tabPrIDRef="1""#);
    let old_paras = extract(&base, "<hh:paraProperties", "</hh:paraProperties>");
    let new_paras = format!(r#"<hh:paraProperties itemCnt="2">{para0}{para1}</hh:paraProperties>"#);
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
    state
}

fn body_with_donor() -> String {
    format!(
        "{}{}{}",
        paragraph(r#"TOC<hp:tab width="46205" leader="3" type="2"/>"#, "0"),
        paragraph("BODY", "1"),
        paragraph(r#"LEFT<hp:tab width="8607" leader="0" type="1"/>"#, "1"),
    )
}

const BODY: &str =
    r#"<hp:p paraPrIDRef="1"><hp:run charPrIDRef="0"><hp:t>BODY</hp:t></hp:run></hp:p>"#;

fn body_candidate(tab: &str) -> String {
    BODY.replace("<hp:t>BODY</hp:t>", &format!("<hp:t>BODYX{tab}Y</hp:t>"))
}

#[test]
fn verifier_accepts_the_same_tab_pr_donor_and_rejects_wrong_shapes() {
    let old = custom_state(&body_with_donor());
    let src = section(&old);
    assert!(src.contains(BODY));
    let op = replace(1, Some(4..4), "X\tY");

    let correct = body_candidate(r#"<hp:tab width="8607" leader="0" type="1"/>"#);
    let next = src.replacen(BODY, &correct, 1);
    assert!(result(&old, &candidate(&old, next), op.clone()).is_ok());

    for (name, tab) in [
        (
            "wrong tabPr",
            r#"<hp:tab width="46205" leader="3" type="2"/>"#,
        ),
        (
            "wrong leader",
            r#"<hp:tab width="8607" leader="3" type="1"/>"#,
        ),
        (
            "wrong type",
            r#"<hp:tab width="8607" leader="0" type="2"/>"#,
        ),
        (
            "wrong width",
            r#"<hp:tab width="9999" leader="0" type="1"/>"#,
        ),
        ("bare", r#"<hp:tab/>"#),
    ] {
        let next = src.replacen(BODY, &body_candidate(tab), 1);
        let err = result(&old, &candidate(&old, next), op.clone()).unwrap_err();
        assert_eq!(err.code(), Code::VerifyFailed, "{name}: {err:?}");
        assert_eq!(
            err.reason(),
            Some("candidate_bytes_mismatch"),
            "{name}: {err:?}"
        );
        let detail = err.diagnostic().detail.as_ref().unwrap();
        assert_eq!(detail["entry"], serde_json::json!(SECTION), "{name}");
        assert_ne!(
            detail["expectedSha256"], detail["candidateSha256"],
            "{name}"
        );
    }
}

#[test]
fn verifier_refuses_when_the_only_tab_belongs_to_another_tab_pr() {
    let old = custom_state(&format!(
        "{}{}",
        paragraph(r#"TOC<hp:tab width="46205" leader="3" type="2"/>"#, "0"),
        paragraph("BODY", "1"),
    ));
    let op = replace(1, Some(4..4), "X\tY");
    assert_eq!(
        reason(&old, &candidate(&old, section(&old)), op).as_deref(),
        Some("no_native_tab_template")
    );
}

#[test]
fn verifier_deletion_invariance_keeps_the_same_tab_pr_donor() {
    let old = custom_state(&format!(
        "{}{}",
        paragraph("BODY", "1"),
        paragraph(r#"LEFT<hp:tab width="8607" leader="0" type="1"/>"#, "1"),
    ));
    let src = section(&old);
    let op = replace(0, Some(4..4), "X\tY");
    let correct = src.replacen(
        BODY,
        &body_candidate(r#"<hp:tab width="8607" leader="0" type="1"/>"#),
        1,
    );
    assert!(result(&old, &candidate(&old, correct), op.clone()).is_ok());
    let wrong = src.replacen(
        BODY,
        &body_candidate(r#"<hp:tab width="46205" leader="3" type="2"/>"#),
        1,
    );
    assert_eq!(
        reason(&old, &candidate(&old, wrong), op).as_deref(),
        Some("candidate_bytes_mismatch")
    );
}

#[test]
fn verifier_refuses_insert_at_before_a_leading_ctrl() {
    let old = state_of(BASE);
    let src = section(&old);
    let op = VerifyOperation::TextReplace {
        entry: SECTION.into(),
        path: vec![16],
        range: None,
        replacement: "X".into(),
        preserve: false,
        insert_at: Some(TextInsertAt {
            control: 0,
            placement: TextPlacement::Before,
        }),
        controls_placement: Default::default(),
    };
    // A candidate that actually writes text before the leading control is the
    // bug this guard must reject.
    let next = src.replacen("<hp:t>L</hp:t>", "<hp:t>X</hp:t><hp:t>L</hp:t>", 1);
    assert_ne!(next, src);
    assert_eq!(
        reason(&old, &candidate(&old, next), op.clone()).as_deref(),
        Some("leading_ctrl_edge")
    );
}

#[test]
fn verifier_accepts_encoded_tab_removal_in_a_non_preserve_range() {
    let old = state_of(BASE);
    let src = section(&old);
    assert!(src.contains("<hp:t>A&#9;B</hp:t>"));
    let op = replace(4, Some(1..2), "X");
    let next = src.replacen("<hp:t>A&#9;B</hp:t>", "<hp:t>AXB</hp:t>", 1);
    assert_ne!(next, src);
    assert!(result(&old, &candidate(&old, next), op.clone()).is_ok());
    // Keeping the encoded tab while inserting X is a different byte result.
    let wrong = src.replacen("<hp:t>A&#9;B</hp:t>", "<hp:t>A&#9;XB</hp:t>", 1);
    assert_eq!(
        reason(&old, &candidate(&old, wrong), op).as_deref(),
        Some("candidate_bytes_mismatch")
    );
}

fn insert_at(path: usize, control: usize, placement: TextPlacement, text: &str) -> VerifyOperation {
    VerifyOperation::TextReplace {
        entry: SECTION.into(),
        path: vec![path],
        range: None,
        replacement: text.into(),
        preserve: false,
        insert_at: Some(TextInsertAt { control, placement }),
        controls_placement: ControlsPlacement::AfterText,
    }
}

#[test]
fn verifier_refuses_a_forged_insert_before_a_control_only_leading_ctrl() {
    let old = state_of(BASE);
    let src = section(&old);
    let control_only = r#"<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:ctrl><hp:colPr/></hp:ctrl></hp:run></hp:p>"#;
    assert!(src.contains(control_only));
    let forged = control_only.replace(
        "<hp:ctrl><hp:colPr/></hp:ctrl>",
        "<hp:t>X</hp:t><hp:ctrl><hp:colPr/></hp:ctrl>",
    );
    let next = src.replacen(control_only, &forged, 1);
    assert_ne!(next, src);
    assert_eq!(
        reason(&old, &candidate(&old, next), replace(20, Some(0..0), "X")).as_deref(),
        Some("leading_ctrl_edge")
    );

    // The allowed side of the same control still verifies with real bytes.
    let after = control_only.replace("</hp:ctrl></hp:run>", "</hp:ctrl><hp:t>X</hp:t></hp:run>");
    let next = src.replacen(control_only, &after, 1);
    assert_ne!(next, src);
    assert!(result(
        &old,
        &candidate(&old, next),
        insert_at(20, 0, TextPlacement::After, "X")
    )
    .is_ok());

    // A leading native tab is not a leading hp:ctrl; before remains allowed.
    let lead = r#"<hp:t><hp:tab width="17283" leader="3" type="2"/>LEAD</hp:t>"#;
    assert!(src.contains(lead));
    let before_tab = r#"<hp:t>X<hp:tab width="17283" leader="3" type="2"/>LEAD</hp:t>"#;
    let next = src.replacen(lead, before_tab, 1);
    assert_ne!(next, src);
    assert!(result(
        &old,
        &candidate(&old, next),
        insert_at(28, 0, TextPlacement::Before, "X")
    )
    .is_ok());
}

#[test]
fn verifier_refuses_nested_ctrl_before_or_inside_hp_t() {
    let old = state_of(BASE);
    let src = section(&old);
    let nested = r#"<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t><hp:ctrl><hp:colPr/></hp:ctrl>N</hp:t></hp:run></hp:p>"#;
    assert!(src.contains(nested));
    let before = nested.replace("<hp:t><hp:ctrl>", "<hp:t>X</hp:t><hp:t><hp:ctrl>");
    let next = src.replacen(nested, &before, 1);
    assert_ne!(next, src);
    assert_eq!(
        reason(&old, &candidate(&old, next), replace(21, Some(0..0), "X")).as_deref(),
        Some("nested_ctrl_in_text")
    );

    let covering = nested.replace("<hp:ctrl><hp:colPr/></hp:ctrl>", "Y");
    let next = src.replacen(nested, &covering, 1);
    assert_ne!(next, src);
    assert_eq!(
        reason(&old, &candidate(&old, next), replace(21, Some(0..1), "Y")).as_deref(),
        Some("nested_ctrl_in_text")
    );
}

#[test]
fn verifier_accepts_a_cdata_span_proof_and_rejects_a_wrong_candidate() {
    let old = state_of(BASE);
    let src = section(&old);
    assert!(src.contains("<![CDATA[CD]]>"));
    let op = replace(8, Some(0..2), "XY");
    let correct = src.replacen("<![CDATA[CD]]>", "XY", 1);
    assert_ne!(correct, src);
    assert!(result(&old, &candidate(&old, correct), op.clone()).is_ok());

    let wrong = src.replacen("<![CDATA[CD]]>", "<![CDATA[XY]]>", 1);
    assert_eq!(
        reason(&old, &candidate(&old, wrong), op).as_deref(),
        Some("candidate_bytes_mismatch")
    );

    // A prefix/suffix split keeps the untouched CDATA text as CDATA and the
    // replacement as escaped character data, so `]]>` cannot close the section.
    let split = src.replacen("<![CDATA[CD]]>", "]]&gt; &amp;<![CDATA[D]]>", 1);
    assert!(result(
        &old,
        &candidate(&old, split),
        replace(8, Some(0..1), "]]> &")
    )
    .is_ok());
}

#[test]
fn verifier_accepts_a_literal_tab_text_span_and_rejects_wrong_bytes() {
    let old = state_of(BASE);
    let src = section(&old);
    assert!(src.contains("<hp:t>RAW\tTAB</hp:t>"));
    let op = replace(22, Some(3..4), "X");
    let correct = src.replacen("RAW\tTAB", "RAWXTAB", 1);
    assert!(result(&old, &candidate(&old, correct), op.clone()).is_ok());
    let wrong = src.replacen("RAW\tTAB", "RAWYZTAB", 1);
    assert_eq!(
        reason(&old, &candidate(&old, wrong), op).as_deref(),
        Some("candidate_bytes_mismatch")
    );
}

#[test]
fn verifier_preserves_mixed_refs_cdata_and_native_tabs_outside_the_range() {
    let old = state_of(BASE);
    let src = section(&old);
    let para = r#"<hp:t>&#xAC00;&amp;&lt;<![CDATA[ <raw> & ]]>&#9;<hp:tab width="17283" leader="3" type="2"/>T</hp:t>"#;
    assert!(src.contains(para));

    // Encoded tab removal must not touch CDATA, other refs or the native tab.
    let encoded = src.replacen("]]>&#9;", "]]>X", 1);
    assert!(result(
        &old,
        &candidate(&old, encoded),
        replace(23, Some(12..13), "X")
    )
    .is_ok());

    // Partial CDATA replacement keeps the prefix/suffix in CDATA and all
    // surrounding refs/native tab bytes untouched.
    let cdata = src.replacen(
        "<![CDATA[ <raw> & ]]>",
        "<![CDATA[ <]]>Y<![CDATA[> & ]]>",
        1,
    );
    let verified = result(
        &old,
        &candidate(&old, cdata.clone()),
        replace(23, Some(5..8), "Y"),
    );
    assert!(verified.is_ok(), "{verified:?}");
    assert!(cdata.contains("&#xAC00;&amp;&lt;"));
    assert!(cdata.contains("&#9;<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>T"));
}

#[test]
fn verifier_reports_the_scope_reason_before_a_tab_template_lookup() {
    let old = state_of(BASE);
    let src = section(&old);

    // Leading control-only ctrl + a tab-bearing replacement: the anchored
    // control reason must win over no_native_tab_template.
    let control_only = r#"<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:ctrl><hp:colPr/></hp:ctrl></hp:run></hp:p>"#;
    let forged = control_only.replace(
        "<hp:ctrl><hp:colPr/></hp:ctrl>",
        "<hp:t>X<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>Y</hp:t><hp:ctrl><hp:colPr/></hp:ctrl>",
    );
    let next = src.replacen(control_only, &forged, 1);
    assert_eq!(
        reason(
            &old,
            &candidate(&old, next),
            replace(20, Some(0..0), "X\tY")
        )
        .as_deref(),
        Some("leading_ctrl_edge")
    );

    // A tab-bearing CDATA range reports tab_in_cdata, not a missing donor.
    let cdata = src.replacen(
        "<hp:t><![CDATA[CD]]>",
        "<hp:t>A<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>B<![CDATA[CD]]>",
        1,
    );
    assert_eq!(
        reason(
            &old,
            &candidate(&old, cdata),
            replace(8, Some(0..2), "A\tB")
        )
        .as_deref(),
        Some("tab_in_cdata")
    );

    // A range crossing a native control reports the control reason.
    let crossing = src.replacen(
        "<hp:t>L</hp:t>",
        "<hp:t>A<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>B</hp:t>",
        1,
    );
    assert_eq!(
        reason(
            &old,
            &candidate(&old, crossing),
            replace(16, Some(0..1), "A\tB")
        )
        .as_deref(),
        Some("range_crosses_control")
    );

    // A preserved field boundary is checked before the template lookup.
    let field = src.replacen(
        "<hp:fieldBegin id=\"1\"/>",
        "<hp:t>Z</hp:t><hp:fieldBegin id=\"1\"/>",
        1,
    );
    let op = VerifyOperation::TextReplace {
        entry: SECTION.into(),
        path: vec![6],
        range: Some(5..6),
        replacement: "A\tB".into(),
        preserve: true,
        insert_at: None,
        controls_placement: ControlsPlacement::AfterText,
    };
    assert_eq!(
        reason(&old, &candidate(&old, field), op).as_deref(),
        Some("field_boundary_in_range")
    );
}

#[test]
fn verifier_selects_each_inserted_tab_donor_independently() {
    let body = |tab1: &str, tab2: &str| {
        format!(
            "{}{}",
            paragraph("BODY", "1"),
            paragraph(&format!(r#"L{tab1}MMMM{tab2}R"#), "1"),
        )
    };
    let old = custom_state(&body(
        r#"<hp:tab width="8607" leader="0" type="1"/>"#,
        r#"<hp:tab width="12000" leader="3" type="2"/>"#,
    ));
    let src = section(&old);
    let op = replace(0, Some(2..2), "A\tB\tC");
    let correct = src.replacen(
        "<hp:t>BODY</hp:t>",
        r#"<hp:t>BOA<hp:tab width="8607" leader="0" type="1"/>B<hp:tab width="12000" leader="3" type="2"/>CDY</hp:t>"#,
        1,
    );
    assert!(result(&old, &candidate(&old, correct), op.clone()).is_ok());

    for name in ["one_donor_for_both", "swapped"] {
        let wrong = src.replacen(
            "<hp:t>BODY</hp:t>",
            if name == "one_donor_for_both" {
                r#"<hp:t>BOA<hp:tab width="8607" leader="0" type="1"/>B<hp:tab width="8607" leader="0" type="1"/>CDY</hp:t>"#
            } else {
                r#"<hp:t>BOA<hp:tab width="12000" leader="3" type="2"/>B<hp:tab width="8607" leader="0" type="1"/>CDY</hp:t>"#
            },
            1,
        );
        assert_eq!(
            reason(&old, &candidate(&old, wrong), op.clone()).as_deref(),
            Some("candidate_bytes_mismatch"),
            "{name}"
        );
    }
}
