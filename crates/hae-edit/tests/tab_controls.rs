//! Native tab creation and explicit control-boundary insertion (USERPRIORITY1).
//!
//! The synthetic fixture mirrors the audited real TOC paragraph
//! `'  1. 중간 제목\t'`: textSpans cover the label only and the trailing tab is
//! a control at grapheme 10. Every expectation below is executable product
//! behavior, not the installed 0.3 binary behavior recorded by the audit.
use hae_diag::{Code, Limits};
use hae_edit::{apply, ControlsPlacement, EditOp, TextInsertAt, TextPlacement};
use hae_model::{Document, Kind, Node, PieceKind};
use hae_package::create::{create_hwpx, DocumentSpec};
use hae_package::{zip_plan, PackageState};
use hae_zip::Archive;
use std::sync::Arc;

const SECTION: &str = "Contents/section0.xml";

fn fixture() -> Document {
    Document::open(
        include_bytes!("../../../tests/fixtures/control-editing/tab-controls.hwpx").to_vec(),
        &Limits::default(),
    )
    .unwrap()
}

fn paragraph(d: &Document, prefix: &str) -> Node {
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

fn replace(
    target: &str,
    range: Option<std::ops::Range<usize>>,
    text: &str,
    preserve: bool,
    insert_at: Option<TextInsertAt>,
    controls_placement: ControlsPlacement,
) -> EditOp {
    EditOp::TextReplace {
        target: target.into(),
        range,
        text: text.into(),
        preserve,
        insert_at,
        controls_placement,
    }
}

#[test]
fn zero_length_insert_after_a_trailing_tab_appends_text_and_survives_reopen() {
    let d = fixture();
    let toc = paragraph(&d, "  1. 중간");
    assert_eq!(text(&d, &toc.id), "  1. 중간 제목\t");
    assert_eq!(
        d.para_text(&toc).unwrap().replaceable_spans(d.doc_of(&toc)),
        hae_model::para::TextSpans {
            text_spans: vec![hae_model::para::TextSpan { start: 0, end: 10 }],
            text_spans_truncated: false,
        }
    );

    let a = apply(
        &d,
        &[replace(
            &toc.id,
            Some(11..11),
            "3",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&a.doc, &toc.id), "  1. 중간 제목\t3");
    assert_eq!(
        d.payload("Contents/header.xml"),
        a.doc.payload("Contents/header.xml")
    );
    let x = xml(&a.doc);
    assert!(
        x.contains("<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/></hp:t><hp:t>3</hp:t>"),
        "{x}"
    );

    // Source-preserving export/reopen: the original tab XML survives and the
    // reopened model exposes the same text plus one native tab control.
    let reopened = Document::open(a.doc.to_hwpx().unwrap(), &Limits::default()).unwrap();
    let n = paragraph(&reopened, "  1. 중간");
    assert_eq!(reopened.para_text(&n).unwrap().text, "  1. 중간 제목\t3");
    let controls: Vec<_> = reopened
        .para_text(&n)
        .unwrap()
        .pieces
        .iter()
        .filter(|p| matches!(p.kind, PieceKind::Control { .. }))
        .map(|p| match &p.kind {
            PieceKind::Control { name, .. } => name.clone(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(controls, ["tab"]);

    // The same edge request may itself contain tabs.
    let b = apply(
        &d,
        &[replace(
            &toc.id,
            Some(11..11),
            "A\tB",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&b.doc, &toc.id), "  1. 중간 제목\tA\tB");
    let b_controls = b
        .doc
        .para_text(b.doc.node(&toc.id).unwrap())
        .unwrap()
        .pieces
        .iter()
        .filter(|p| matches!(p.kind, PieceKind::Control { .. }))
        .count();
    assert_eq!(b_controls, 2);
}

#[test]
fn insert_at_controls_discriminates_before_and_after_and_keeps_tabs_in_text() {
    let d = fixture();
    let toc = paragraph(&d, "  1. 중간");

    let before = apply(
        &d,
        &[replace(
            &toc.id,
            None,
            "L",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::Before,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&before.doc, &toc.id), "  1. 중간 제목L\t");

    let after = apply(
        &d,
        &[replace(
            &toc.id,
            None,
            "A\tB",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::After,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&after.doc, &toc.id), "  1. 중간 제목\tA\tB");
    let after_controls = after
        .doc
        .para_text(after.doc.node(&toc.id).unwrap())
        .unwrap()
        .pieces
        .iter()
        .filter(|p| matches!(p.kind, PieceKind::Control { .. }))
        .count();
    assert_eq!(after_controls, 2);

    let bad = apply(
        &d,
        &[replace(
            &toc.id,
            None,
            "X",
            false,
            Some(TextInsertAt {
                control: 9,
                placement: TextPlacement::After,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap_err();
    assert_eq!(bad.code(), Code::InvalidArgument);
    assert_eq!(bad.reason(), Some("control_index_out_of_range"));
    assert_eq!(d.to_hwpx().unwrap(), fixture().to_hwpx().unwrap());

    let field = paragraph(&d, "FIELD");
    let field_err = apply(
        &d,
        &[replace(
            &field.id,
            None,
            "X",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::Before,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap_err();
    assert_eq!(field_err.code(), Code::InvalidArgument);
    assert_eq!(field_err.reason(), Some("field_boundary_at_control"));
}

#[test]
fn preserve_control_placement_keeps_the_old_result_by_default_and_moves_text_after_controls() {
    let d = fixture();
    let toc = paragraph(&d, "  1. 중간");

    let old = apply(
        &d,
        &[replace(
            &toc.id,
            Some(9..11),
            "목3",
            true,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&old.doc, &toc.id), "  1. 중간 제목3\t");
    assert_eq!(
        old.diagnostics
            .iter()
            .find(|d| d.code == Code::ControlsPreserved)
            .and_then(|d| d.detail.as_ref())
            .and_then(|d| d.get("offsets"))
            .cloned(),
        Some(serde_json::json!([11]))
    );

    let moved = apply(
        &d,
        &[replace(
            &toc.id,
            Some(9..11),
            "목3",
            true,
            None,
            ControlsPlacement::BeforeText,
        )],
    )
    .unwrap();
    assert_eq!(text(&moved.doc, &toc.id), "  1. 중간 제\t목3");
    let x = xml(&moved.doc);
    assert!(
        x.contains("<hp:t>  1. 중간 제<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>목3</hp:t>"),
        "{x}"
    );
    let moved_controls = moved
        .doc
        .para_text(moved.doc.node(&toc.id).unwrap())
        .unwrap()
        .pieces
        .iter()
        .filter(|p| matches!(p.kind, PieceKind::Control { .. }))
        .count();
    assert_eq!(moved_controls, 1);
}

#[test]
fn paragraph_insert_creates_native_tabs_in_the_cloned_run_namespace() {
    let d = fixture();
    let target = paragraph(&d, "plain");
    let a = apply(
        &d,
        &[EditOp::ParagraphInsert {
            target: target.id.clone(),
            position: "after".into(),
            text: Some("LABEL\t12".into()),
            count: None,
        }],
    )
    .unwrap();
    let created = a.paragraph[0].created[0].node_id.clone();
    let n = a.doc.node(&created).unwrap();
    assert_eq!(a.doc.para_text(n).unwrap().text, "LABEL\t12");
    let x = xml(&a.doc);
    assert!(
        x.contains("<hp:t>LABEL<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>12</hp:t>"),
        "{x}"
    );
    assert_eq!(
        d.payload("Contents/header.xml"),
        a.doc.payload("Contents/header.xml")
    );

    let reopened = Document::open(a.doc.to_hwpx().unwrap(), &Limits::default()).unwrap();
    let n = paragraph(&reopened, "LABEL");
    assert_eq!(reopened.para_text(&n).unwrap().text, "LABEL\t12");
    assert!(reopened
        .para_text(&n)
        .unwrap()
        .pieces
        .iter()
        .any(|p| matches!(&p.kind, PieceKind::Control { name, .. } if name == "tab")));

    // The audited minimal request is accepted as well.
    let b = apply(
        &d,
        &[EditOp::ParagraphInsert {
            target: target.id.clone(),
            position: "after".into(),
            text: Some("A\tB".into()),
            count: None,
        }],
    )
    .unwrap();
    let created = b.paragraph[0].created[0].node_id.clone();
    assert_eq!(
        b.doc.para_text(b.doc.node(&created).unwrap()).unwrap().text,
        "A\tB"
    );
}

#[test]
fn control_only_split_run_charref_and_ambiguous_boundary_cases() {
    let d = fixture();

    // A single control is the whole paragraph; insertAt still describes its
    // source element rather than a grapheme span.
    let only = paragraph(&d, "\t");
    let a = apply(
        &d,
        &[replace(
            &only.id,
            None,
            "X",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::After,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&a.doc, &only.id), "\tX");
    assert!(xml(&a.doc).contains("<hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>X"));

    // Adjacent controls have no safe text side, so an implicit zero-length
    // range is refused; an explicit control index resolves it.
    let split = paragraph(&d, "a\t\nb");
    let ambiguous = apply(
        &d,
        &[replace(
            &split.id,
            Some(2..2),
            "X",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap_err();
    assert_eq!(ambiguous.code(), Code::InvalidRange);
    assert_eq!(ambiguous.reason(), Some("ambiguous_control_boundary"));

    let explicit = apply(
        &d,
        &[replace(
            &split.id,
            None,
            "X",
            false,
            Some(TextInsertAt {
                control: 1,
                placement: TextPlacement::Before,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&explicit.doc, &split.id), "a\tX\nb");

    // An encoded tab is a text/ref piece, not a native control element; a
    // grapheme boundary insert leaves its raw entity spelling untouched.
    let encoded = paragraph(&d, "A");
    let e = apply(
        &d,
        &[replace(
            &encoded.id,
            Some(2..2),
            "X",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&e.doc, &encoded.id), "A\tXB");
    assert!(xml(&e.doc).contains("A&#9;X"));
}

#[test]
fn line_breaks_remain_refused_and_sources_stay_unchanged() {
    let d = fixture();
    let toc = paragraph(&d, "  1. 중간");
    let target = paragraph(&d, "plain");
    let original = d.to_hwpx().unwrap();
    let noop = apply(
        &d,
        &[replace(
            &toc.id,
            Some(0..1),
            " ",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert!(noop.changed_ids.is_empty());
    assert_eq!(noop.doc.to_hwpx().unwrap(), original);
    for op in [
        replace(
            &toc.id,
            Some(11..11),
            "A\nB",
            false,
            None,
            ControlsPlacement::AfterText,
        ),
        EditOp::ParagraphInsert {
            target: target.id.clone(),
            position: "after".into(),
            text: Some("A\nB".into()),
            count: None,
        },
    ] {
        let err = apply(&d, &[op]).unwrap_err();
        assert_eq!(err.code(), Code::InvalidRequest);
    }
    assert_eq!(original, d.to_hwpx().unwrap());
}

#[test]
fn tabs_follow_the_run_prefix_in_a_namespace_rewritten_document() {
    let bytes = fixture().to_hwpx().unwrap();
    let archive = Archive::open(bytes, &Limits::default()).unwrap();
    let mut state = PackageState::from_archive(&archive);
    let section = String::from_utf8(state.get(SECTION).unwrap().to_vec()).unwrap();
    let section = section
        .replace("xmlns:hp=", "xmlns:hpx=")
        .replace("hp:", "hpx:");
    state.set(SECTION, Arc::from(section.into_bytes()));
    let plan = zip_plan(&archive, &state).unwrap();
    let rewritten = hae_zip::write(&archive, &plan).unwrap();
    let d = Document::open(rewritten, &Limits::default()).unwrap();
    let target = paragraph(&d, "plain");
    let a = apply(
        &d,
        &[
            replace(
                &target.id,
                Some(0..0),
                "A\tB",
                false,
                None,
                ControlsPlacement::AfterText,
            ),
            EditOp::ParagraphInsert {
                target: target.id.clone(),
                position: "after".into(),
                text: Some("C\tD".into()),
                count: None,
            },
        ],
    )
    .unwrap();
    let x = xml(&a.doc);
    assert!(
        x.contains("<hpx:t>A<hpx:tab width=\"17283\" leader=\"3\" type=\"2\"/>Bplain</hpx:t>"),
        "{x}"
    );
    assert!(
        x.contains("<hpx:t>C<hpx:tab width=\"17283\" leader=\"3\" type=\"2\"/>D</hpx:t>"),
        "{x}"
    );
    assert!(!x.contains("<hp:tab"), "{x}");
}

#[test]
fn split_runs_and_cdata_keep_their_source_bytes() {
    let d = fixture();
    let split_runs = paragraph(&d, "R\tZ");
    let a = apply(
        &d,
        &[replace(
            &split_runs.id,
            None,
            "X",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::After,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&a.doc, &split_runs.id), "R\tXZ");
    let x = xml(&a.doc);
    assert!(
        x.contains("<hp:run charPrIDRef=\"1\"><hp:t><hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>X</hp:t></hp:run>"),
        "{x}"
    );

    let cdata = paragraph(&d, "CD");
    assert!(xml(&d).contains("<![CDATA[CD]]>"));
    let c = apply(
        &d,
        &[replace(
            &cdata.id,
            None,
            "Y",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::After,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&c.doc, &cdata.id), "CD\tY");
    assert!(
        xml(&c.doc).contains("<![CDATA[CD]]><hp:tab width=\"17283\" leader=\"3\" type=\"2\"/>Y")
    );

    // A native tab cannot be spliced into CDATA text.
    let err = apply(
        &d,
        &[replace(
            &cdata.id,
            Some(0..2),
            "A\tB",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap_err();
    assert_eq!(err.code(), Code::UnsupportedContentInRange);
    assert_eq!(err.reason(), Some("tab_in_cdata"));
}

fn top_paragraph(d: &Document, index: usize) -> Node {
    d.nodes
        .iter()
        .filter(|n| n.kind == Kind::Paragraph)
        .nth(index)
        .unwrap_or_else(|| panic!("no top paragraph {index}"))
        .clone()
}

#[test]
fn edge_barrier_uses_codepoint_coordinates_and_keeps_combining_and_astral_edges() {
    let d = fixture();
    let barrier = top_paragraph(&d, 10);
    assert_eq!(text(&d, &barrier.id), "e\u{301}\t");
    let original = d.to_hwpx().unwrap();
    let err = apply(
        &d,
        &[replace(
            &barrier.id,
            Some(2..2),
            "X",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap_err();
    assert_eq!(err.code(), Code::UnsupportedContentInRange);
    assert_eq!(err.reason(), Some("barrier_at_boundary"));
    assert_eq!(d.to_hwpx().unwrap(), original);

    let combining = top_paragraph(&d, 9);
    assert_eq!(text(&d, &combining.id), "e\u{301}\t");
    let a = apply(
        &d,
        &[replace(
            &combining.id,
            Some(2..2),
            "X",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&a.doc, &combining.id), "e\u{301}\tX");

    let astral = top_paragraph(&d, 15);
    assert_eq!(text(&d, &astral.id), "🙂\t");
    let b = apply(
        &d,
        &[replace(
            &astral.id,
            Some(2..2),
            "X",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&b.doc, &astral.id), "🙂\tX");
}

#[test]
fn insert_at_applies_the_same_opaque_attribute_and_barrier_policy_as_range() {
    let d = fixture();
    let opaque = top_paragraph(&d, 11);
    assert_eq!(text(&d, &opaque.id), "a\tb");
    for op in [
        replace(
            &opaque.id,
            Some(0..1),
            "Z",
            false,
            None,
            ControlsPlacement::AfterText,
        ),
        replace(
            &opaque.id,
            None,
            "Z",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::After,
            }),
            ControlsPlacement::AfterText,
        ),
    ] {
        let err = apply(&d, &[op]).unwrap_err();
        assert_eq!(err.code(), Code::UnsupportedContentInRange);
        assert_eq!(err.reason(), Some("opaque_text_attributes"));
    }

    let barrier = top_paragraph(&d, 12);
    let err = apply(
        &d,
        &[replace(
            &barrier.id,
            None,
            "Z",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::After,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap_err();
    assert_eq!(err.reason(), Some("barrier_at_boundary"));

    let foreign = top_paragraph(&d, 13);
    let err = apply(
        &d,
        &[replace(
            &foreign.id,
            None,
            "Z",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::Before,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap_err();
    assert_eq!(err.reason(), Some("contains_opaque"));

    let cdata = top_paragraph(&d, 19);
    let err = apply(
        &d,
        &[replace(
            &cdata.id,
            None,
            "Z",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::Before,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap_err();
    assert_eq!(err.reason(), Some("barrier_at_boundary"));

    let allowed = top_paragraph(&d, 18);
    let a = apply(
        &d,
        &[replace(
            &allowed.id,
            None,
            "Z",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::After,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&a.doc, &allowed.id), "ok\tZ");
}

#[test]
fn controls_placement_requires_preserve_and_leading_ctrl_and_grapheme_edges_are_refused() {
    let d = fixture();
    let toc = paragraph(&d, "  1. 중간");
    let original = d.to_hwpx().unwrap();
    let err = apply(
        &d,
        &[replace(
            &toc.id,
            Some(0..1),
            "Z",
            false,
            None,
            ControlsPlacement::BeforeText,
        )],
    )
    .unwrap_err();
    assert_eq!(err.code(), Code::InvalidRequest);
    assert_eq!(err.reason(), Some("controls_placement_requires_preserve"));
    let err = apply(
        &d,
        &[replace(
            &toc.id,
            None,
            "Z",
            true,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::After,
            }),
            ControlsPlacement::BeforeText,
        )],
    )
    .unwrap_err();
    assert_eq!(err.reason(), Some("controls_placement_not_applicable"));
    assert_eq!(d.to_hwpx().unwrap(), original);

    // A preserved range with no covered control is still an ordinary edit.
    let plain = apply(
        &d,
        &[replace(
            &toc.id,
            Some(0..1),
            "Z",
            true,
            None,
            ControlsPlacement::BeforeText,
        )],
    )
    .unwrap();
    assert_eq!(text(&plain.doc, &toc.id), "Z 1. 중간 제목\t");

    let leading = top_paragraph(&d, 16);
    let err = apply(
        &d,
        &[replace(
            &leading.id,
            Some(0..0),
            "X",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap_err();
    assert_eq!(err.code(), Code::Unsupported);
    assert_eq!(err.reason(), Some("leading_ctrl_edge"));

    let joined = top_paragraph(&d, 17);
    let err = apply(
        &d,
        &[replace(
            &joined.id,
            None,
            "X",
            false,
            Some(TextInsertAt {
                control: 0,
                placement: TextPlacement::After,
            }),
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap_err();
    assert_eq!(err.code(), Code::UnsupportedContentInRange);
    assert_eq!(err.reason(), Some("grapheme_boundary_unsafe"));
}

#[test]
fn before_text_reports_the_control_run_shape_collapse() {
    let d = fixture();
    let split = top_paragraph(&d, 7);
    assert_eq!(text(&d, &split.id), "R\tZ");
    let a = apply(
        &d,
        &[replace(
            &split.id,
            Some(0..2),
            "X",
            true,
            None,
            ControlsPlacement::BeforeText,
        )],
    )
    .unwrap();
    assert_eq!(text(&a.doc, &split.id), "\tXZ");
    assert!(a
        .diagnostics
        .iter()
        .any(|d| d.code == Code::FormatCollapsed));
}

#[test]
fn literal_tabs_refuse_without_a_complete_native_tab_template() {
    let bytes = create_hwpx(
        &DocumentSpec {
            title: None,
            paragraphs: vec!["abc".into()],
        },
        &Limits::default(),
    )
    .unwrap();
    let d = Document::open(bytes, &Limits::default()).unwrap();
    let first = paragraph(&d, "abc");
    let original = d.to_hwpx().unwrap();
    let err = apply(
        &d,
        &[replace(
            &first.id,
            Some(0..1),
            "X\tY",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap_err();
    assert_eq!(err.code(), Code::Unsupported);
    assert_eq!(err.reason(), Some("no_native_tab_template"));
    assert_eq!(d.to_hwpx().unwrap(), original);

    // The same request without a literal tab still works.
    let a = apply(
        &d,
        &[replace(
            &first.id,
            Some(0..1),
            "X",
            false,
            None,
            ControlsPlacement::AfterText,
        )],
    )
    .unwrap();
    assert_eq!(text(&a.doc, &first.id), "Xbc");
}
