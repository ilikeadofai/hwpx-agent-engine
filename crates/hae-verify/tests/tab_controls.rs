//! Independent verifier coverage for native tabs and control placement.
//!
//! Candidates are hand-written from the request and the pre-edit XML. This test
//! crate does not call `hae-edit`, so a shared splice bug cannot satisfy both
//! sides of the gate.
use hae_diag::{Code, Limits};
use hae_package::PackageState;
use hae_verify::{
    verify_candidate, ControlsPlacement, TextInsertAt, TextPlacement, VerifyOperation,
};
use hae_zip::{Archive, OutEntry};
use std::sync::Arc;

const SECTION: &str = "Contents/section0.xml";
const TOC: &str = "<hp:t>  1. 중간 제목<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/></hp:t>";

fn state_of(bytes: &[u8]) -> PackageState {
    let archive = Archive::open(bytes.to_vec(), &Limits::default()).unwrap();
    PackageState::from_archive(&archive)
}

fn state() -> PackageState {
    state_of(include_bytes!(
        "../../../tests/fixtures/control-editing/tab-controls.hwpx"
    ))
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

fn verify(original: &PackageState, candidate: &PackageState, op: VerifyOperation) -> bool {
    result(original, candidate, op).is_ok()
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

fn text_replace(
    range: Option<std::ops::Range<usize>>,
    text: &str,
    preserve: bool,
    insert_at: Option<TextInsertAt>,
    controls_placement: ControlsPlacement,
) -> VerifyOperation {
    VerifyOperation::TextReplace {
        entry: SECTION.into(),
        path: vec![0],
        range,
        replacement: text.into(),
        preserve,
        insert_at,
        controls_placement,
    }
}

fn paragraph_op(
    index: usize,
    range: Option<std::ops::Range<usize>>,
    text: &str,
    preserve: bool,
    insert_at: Option<TextInsertAt>,
) -> VerifyOperation {
    VerifyOperation::TextReplace {
        entry: SECTION.into(),
        path: vec![index],
        range,
        replacement: text.into(),
        preserve,
        insert_at,
        controls_placement: ControlsPlacement::AfterText,
    }
}

#[test]
fn verifier_accepts_native_tab_after_the_audited_trailing_control() {
    let old = state();
    let src = section(&old);
    assert!(src.contains(TOC));
    let next = src.replacen(
        TOC,
        "<hp:t>  1. 중간 제목<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/></hp:t><hp:t>3</hp:t>",
        1,
    );
    assert!(verify(
        &old,
        &candidate(&old, next),
        text_replace(Some(11..11), "3", false, None, Default::default()),
    ));

    // The same plain text before the tab is a different source edit.
    let wrong = src.replacen(
        TOC,
        "<hp:t>  1. 중간 제목3<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/></hp:t>",
        1,
    );
    assert!(!verify(
        &old,
        &candidate(&old, wrong),
        text_replace(Some(11..11), "3", false, None, Default::default()),
    ));
}

#[test]
fn verifier_distinguishes_control_placement_and_keeps_raw_tab_bytes() {
    let old = state();
    let src = section(&old);
    let before_text = src.replacen(
        TOC,
        "<hp:t>  1. 중간 제<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>목3</hp:t>",
        1,
    );
    assert!(verify(
        &old,
        &candidate(&old, before_text.clone()),
        text_replace(
            Some(9..11),
            "목3",
            true,
            None,
            ControlsPlacement::BeforeText,
        ),
    ));

    // Backwards-compatible default puts the same text before the tab.
    let default_text = src.replacen(
        TOC,
        "<hp:t>  1. 중간 제목3<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/></hp:t>",
        1,
    );
    assert!(verify(
        &old,
        &candidate(&old, default_text.clone()),
        text_replace(Some(9..11), "목3", true, None, ControlsPlacement::AfterText,),
    ));
    // The two placements are not interchangeable.
    assert!(!verify(
        &old,
        &candidate(&old, before_text),
        text_replace(Some(9..11), "목3", true, None, ControlsPlacement::AfterText,),
    ));
    assert!(!verify(
        &old,
        &candidate(&old, default_text),
        text_replace(
            Some(9..11),
            "목3",
            true,
            None,
            ControlsPlacement::BeforeText,
        ),
    ));
}

#[test]
fn verifier_accepts_explicit_insert_at_but_not_an_implicit_ambiguous_boundary() {
    let old = state();
    let src = section(&old);
    let after_tab = src.replacen(
        TOC,
        "<hp:t>  1. 중간 제목<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>12</hp:t>",
        1,
    );
    assert!(verify(
        &old,
        &candidate(&old, after_tab),
        text_replace(
            None,
            "12",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::After,
            }),
            Default::default(),
        ),
    ));
    // Feed the candidate a buggy generator would produce for an implicit
    // zero-length range between adjacent controls, then assert the reason.
    let ambiguous_candidate = src.replacen(
        "<hp:t>a<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/><hp:lineBreak/>b</hp:t>",
        "<hp:t>a<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>X<hp:lineBreak/>b</hp:t>",
        1,
    );
    assert_ne!(ambiguous_candidate, src);
    let op = VerifyOperation::TextReplace {
        entry: SECTION.into(),
        path: vec![2],
        range: Some(2..2),
        replacement: "X".into(),
        preserve: false,
        insert_at: None,
        controls_placement: Default::default(),
    };
    assert_eq!(
        reason(&old, &candidate(&old, ambiguous_candidate), op).as_deref(),
        Some("ambiguous_control_boundary")
    );
}

#[test]
fn verifier_accepts_a_new_paragraph_with_native_tabs_and_rejects_a_literal_tab() {
    let old = state();
    let src = section(&old);
    let native = src.replacen(
        "<hp:t>plain</hp:t></hp:run></hp:p>",
        "<hp:t>plain</hp:t></hp:run></hp:p><hp:p paraPrIDRef=\"0\"><hp:run charPrIDRef=\"0\"><hp:t>A<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>B</hp:t></hp:run></hp:p>",
        1,
    );
    let op = VerifyOperation::ParagraphInsert {
        entry: SECTION.into(),
        path: vec![5],
        position: "after".into(),
        text: Some("A\tB".into()),
        count: 1,
        format_from: None,
    };
    assert!(verify(&old, &candidate(&old, native.clone()), op));

    let literal = src.replacen(
        "<hp:t>plain</hp:t></hp:run></hp:p>",
        "<hp:t>plain</hp:t></hp:run></hp:p><hp:p paraPrIDRef=\"0\"><hp:run charPrIDRef=\"0\"><hp:t>A\tB</hp:t></hp:run></hp:p>",
        1,
    );
    let op = VerifyOperation::ParagraphInsert {
        entry: SECTION.into(),
        path: vec![5],
        position: "after".into(),
        text: Some("A\tB".into()),
        count: 1,
        format_from: None,
    };
    assert!(!verify(&old, &candidate(&old, literal), op));
}

#[test]
fn verifier_rejects_invalid_control_index_and_field_anchor_with_reasons() {
    let old = state();
    let src = section(&old);
    // A buggy generator appends at the last control for an invalid index.
    let appended = src.replacen(
        TOC,
        "<hp:t>  1. 중간 제목<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>X</hp:t>",
        1,
    );
    let op = text_replace(
        None,
        "X",
        false,
        Some(TextInsertAt {
            control: 99,
            placement: TextPlacement::After,
        }),
        Default::default(),
    );
    assert_eq!(
        reason(&old, &candidate(&old, appended), op).as_deref(),
        Some("control_index_out_of_range")
    );

    // The fixture's FIELD paragraph contains a field marker. The candidate
    // shows the forbidden naive insertion before that marker.
    let field = src.replacen(
        "<hp:t>FIELD</hp:t><hp:fieldBegin id=\"1\"/>",
        "<hp:t>FIELD</hp:t><hp:t>X</hp:t><hp:fieldBegin id=\"1\"/>",
        1,
    );
    assert_ne!(field, src);
    let op = VerifyOperation::TextReplace {
        entry: SECTION.into(),
        path: vec![6],
        range: None,
        replacement: "X".into(),
        preserve: false,
        insert_at: Some(TextInsertAt {
            control: 0,
            placement: TextPlacement::Before,
        }),
        controls_placement: Default::default(),
    };
    assert_eq!(
        reason(&old, &candidate(&old, field), op).as_deref(),
        Some("field_boundary_at_control")
    );
}

#[test]
fn verifier_header_set_text_stays_strict_after_a_tab_modified_candidate() {
    let original = state_of(include_bytes!(
        "../../../tests/fixtures/editing/narrow_edits.hwpx"
    ));
    let src = section(&original);
    let tabbed = src
        .replacen(
            "<hp:t>Header A</hp:t>",
            "<hp:t>A<hp:tab width=\"4000\" leader=\"0\" type=\"1\"/>B</hp:t>",
            1,
        )
        .replacen(
            "<hp:t>A<hp:tab width=\"4000\" leader=\"0\" type=\"1\"/>B</hp:t></hp:run><hp:linesegarray/></hp:p>",
            "<hp:t>A<hp:tab width=\"4000\" leader=\"0\" type=\"1\"/>B</hp:t></hp:run></hp:p>",
            1,
        );
    assert_ne!(tabbed, src);
    let op = VerifyOperation::HeaderSetText {
        entry: SECTION.into(),
        path: vec![],
        kind: "header".into(),
        paragraph_index: 0,
        text: "A\tB".into(),
    };
    let mut tabbed_state = candidate(&original, tabbed);
    tabbed_state.set(
        "Preview/PrvText.txt",
        Arc::from(b"A\tB\nFooter A\nBody A".to_vec()),
    );
    assert_eq!(
        reason(&original, &tabbed_state, op).as_deref(),
        Some("unsupported_verification")
    );

    // A tab-free header edit remains accepted (no blanket refusal).
    let strict = src
        .replacen("<hp:t>Header A</hp:t>", "<hp:t>AB</hp:t>", 1)
        .replacen(
            "<hp:t>AB</hp:t></hp:run><hp:linesegarray/></hp:p>",
            "<hp:t>AB</hp:t></hp:run></hp:p>",
            1,
        );
    let op = VerifyOperation::HeaderSetText {
        entry: SECTION.into(),
        path: vec![],
        kind: "header".into(),
        paragraph_index: 0,
        text: "AB".into(),
    };
    let mut strict_state = candidate(&original, strict);
    strict_state.set(
        "Preview/PrvText.txt",
        Arc::from(b"AB\nFooter A\nBody A".to_vec()),
    );
    assert!(
        verify(&original, &strict_state, op.clone()),
        "{:?}",
        result(&original, &strict_state, op).unwrap_err()
    );
}

#[test]
fn verifier_edge_barrier_and_insert_at_barrier_use_the_same_codepoints() {
    let old = state();
    let src = section(&old);

    // Combining sequence + tab + comment: the barrier is at codepoint 3 while
    // grapheme_len is 2. A buggy editor would emit a sibling hp:t and reach
    // this gate; the gate must refuse instead of accepting it.
    let buggy = src.replacen(
        "<hp:t>e&#x301;<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/><!--c--></hp:t>",
        "<hp:t>e&#x301;<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/><!--c--></hp:t><hp:t>X</hp:t>",
        1,
    );
    assert_ne!(buggy, src);
    let op = paragraph_op(10, Some(2..2), "X", false, None);
    assert_eq!(
        reason(&old, &candidate(&old, buggy), op).as_deref(),
        Some("barrier_at_boundary")
    );

    // Without the comment the same edge is valid.
    let ok = src.replacen(
        "<hp:t>e&#x301;<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/></hp:t>",
        "<hp:t>e&#x301;<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/></hp:t><hp:t>X</hp:t>",
        1,
    );
    let op = paragraph_op(9, Some(2..2), "X", false, None);
    assert!(verify(&old, &candidate(&old, ok), op));

    // insertAt after a tab followed by a comment is a lexical barrier.
    let barrier_candidate = src.replacen(
        "<hp:t>a<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/><!--c-->b</hp:t>",
        "<hp:t>a<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>X<!--c-->b</hp:t>",
        1,
    );
    assert_ne!(barrier_candidate, src);
    let op = paragraph_op(
        12,
        None,
        "X",
        false,
        Some(TextInsertAt {
            control: 0,
            placement: TextPlacement::After,
        }),
    );
    assert_eq!(
        reason(&old, &candidate(&old, barrier_candidate), op).as_deref(),
        Some("barrier_at_boundary")
    );
}

#[test]
fn verifier_insert_at_applies_opaque_attribute_and_foreign_control_policy() {
    let old = state();
    let src = section(&old);

    let opaque = src.replacen(
        "<hp:t x:k=\"opaque\">a<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>b</hp:t>",
        "<hp:t x:k=\"opaque\">a<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>Xb</hp:t>",
        1,
    );
    assert_ne!(opaque, src);
    let op = paragraph_op(
        11,
        None,
        "X",
        false,
        Some(TextInsertAt {
            control: 0,
            placement: TextPlacement::After,
        }),
    );
    assert_eq!(
        reason(&old, &candidate(&old, opaque), op).as_deref(),
        Some("opaque_text_attributes")
    );

    let cdata = src.replacen(
        "<hp:t>a<![CDATA[x]]><hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>b</hp:t>",
        "<hp:t>a<![CDATA[x]]>X<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>b</hp:t>",
        1,
    );
    assert_ne!(cdata, src);
    let op = paragraph_op(
        19,
        None,
        "X",
        false,
        Some(TextInsertAt {
            control: 0,
            placement: TextPlacement::Before,
        }),
    );
    assert_eq!(
        reason(&old, &candidate(&old, cdata), op).as_deref(),
        Some("barrier_at_boundary")
    );

    let foreign = src.replacen(
        "<hp:t>Q</hp:t><x:obj/>",
        "<hp:t>Q</hp:t><hp:t>X</hp:t><x:obj/>",
        1,
    );
    assert_ne!(foreign, src);
    let op = paragraph_op(
        13,
        None,
        "X",
        false,
        Some(TextInsertAt {
            control: 0,
            placement: TextPlacement::Before,
        }),
    );
    assert_eq!(
        reason(&old, &candidate(&old, foreign), op).as_deref(),
        Some("contains_opaque")
    );
}

#[test]
fn verifier_refuses_before_text_without_preserve_and_unsafe_edges() {
    let old = state();
    let src = section(&old);
    let op = text_replace(Some(0..1), "Z", false, None, ControlsPlacement::BeforeText);
    assert_eq!(
        reason(&old, &candidate(&old, src.clone()), op).as_deref(),
        Some("controls_placement_requires_preserve")
    );

    let leading = src.replacen("<hp:t>L</hp:t>", "<hp:t>X</hp:t><hp:t>L</hp:t>", 1);
    assert_ne!(leading, src);
    let op = paragraph_op(16, Some(0..0), "X", false, None);
    assert_eq!(
        reason(&old, &candidate(&old, leading), op).as_deref(),
        Some("leading_ctrl_edge")
    );

    let joined = src.replacen(
        "<hp:t>a<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>\u{301}b</hp:t>",
        "<hp:t>a<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>X\u{301}b</hp:t>",
        1,
    );
    assert_ne!(joined, src);
    let op = paragraph_op(
        17,
        None,
        "X",
        false,
        Some(TextInsertAt {
            control: 0,
            placement: TextPlacement::After,
        }),
    );
    assert_eq!(
        reason(&old, &candidate(&old, joined), op).as_deref(),
        Some("grapheme_boundary_unsafe")
    );
}

#[test]
fn verifier_refuses_literal_tabs_without_a_complete_native_template() {
    let old = state_of(include_bytes!(
        "../../../tests/fixtures/adversarial/valid_base.hwpx"
    ));
    let src = section(&old);
    let op = VerifyOperation::TextReplace {
        entry: SECTION.into(),
        path: vec![0],
        range: Some(0..1),
        replacement: "X\ty".into(),
        preserve: false,
        insert_at: None,
        controls_placement: Default::default(),
    };
    assert_eq!(
        reason(&old, &candidate(&old, src), op).as_deref(),
        Some("no_native_tab_template")
    );
}

#[test]
fn verifier_keeps_astral_and_combining_edges_aligned() {
    let old = state();
    let src = section(&old);
    let astral = src.replacen(
        "<hp:t>🙂<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/></hp:t>",
        "<hp:t>🙂<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/></hp:t><hp:t>X</hp:t>",
        1,
    );
    assert_ne!(astral, src);
    let op = paragraph_op(15, Some(2..2), "X", false, None);
    assert!(verify(&old, &candidate(&old, astral), op));
}
