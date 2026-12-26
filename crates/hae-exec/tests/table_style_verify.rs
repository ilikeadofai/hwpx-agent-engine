//! Authored, not executed: independent verifier acceptance plus forged
//! header/style/resource/reference mutation negatives for styled table insert.
//!
//! Every mutation targets an element by its independently derived path in the
//! *candidate* document, replaces only one attribute value span (or one known
//! definition block), and re-opens the result with `Document::open` before
//! `verify_candidate` is called. A malformed-XML panic can therefore never be
//! mistaken for a forged-style rejection.
mod common;

use hae_diag::{Code, Limits};
use hae_edit::{Alignment, EditOp, TableStyle as EditStyle};
use hae_model::{Document, Kind};
use hae_package::PackageState;
use hae_verify::{verify_candidate, TableStyle as VerifyStyle, VerifyOperation};
use hae_xml::{ParseOptions, XmlDoc};
use std::{collections::HashSet, ops::Range, sync::Arc};

const DIMENSIONS: &[u8] = include_bytes!("../../../tests/fixtures/tables/dimensions.hwpx");

fn styles() -> (EditStyle, VerifyStyle) {
    let edit = EditStyle {
        vertical_align: None,
        header_rows: Some(1),
        header_bold: Some(true),
        header_background: Some("#D9D9D9".into()),
        text_height_hwpunit: Some(1100),
        column_align: Some(vec![Alignment::Center, Alignment::Left, Alignment::Right]),
        border_fill_id: Some("3".into()),
        create_resources: true,
    };
    let verify = VerifyStyle {
        vertical_align: None,
        header_rows: Some(1),
        header_bold: Some(true),
        header_background: Some("#D9D9D9".into()),
        text_height_hwpunit: Some(1100),
        column_align: Some(vec![
            hae_verify::Alignment::Center,
            hae_verify::Alignment::Left,
            hae_verify::Alignment::Right,
        ]),
        border_fill_id: Some("3".into()),
        create_resources: true,
    };
    (edit, verify)
}

struct Fixture {
    doc: Document,
    target: String,
    entry: String,
    path: Vec<usize>,
}

fn fixture() -> Fixture {
    fixture_from(DIMENSIONS)
}

fn fixture_from(bytes: &[u8]) -> Fixture {
    let doc = Document::open(bytes.to_vec(), &Limits::default()).unwrap();
    let para = doc
        .nodes
        .iter()
        .find(|n| n.kind == Kind::Paragraph)
        .expect("top-level paragraph");
    let entry = doc.info.sections[0].clone();
    let path = doc.doc_of(para).path(para.el);
    Fixture {
        target: para.id.clone(),
        entry,
        path,
        doc,
    }
}

fn ops(f: &Fixture) -> (EditOp, VerifyOperation) {
    let (edit_style, verify_style) = styles();
    (
        EditOp::TableInsert {
            target: f.target.clone(),
            position: "after".into(),
            rows: 2,
            columns: 3,
            width: 30000,
            row_height: 2400,
            cells: vec![
                vec!["H1".into(), "H2".into(), "H3".into()],
                vec!["a".into(), "b".into(), "c".into()],
            ],
            style: edit_style,
        },
        VerifyOperation::TableInsert {
            entry: f.entry.clone(),
            path: f.path.clone(),
            position: "after".into(),
            rows: 2,
            columns: 3,
            width: 30000,
            row_height: 2400,
            cells: vec![
                vec!["H1".into(), "H2".into(), "H3".into()],
                vec!["a".into(), "b".into(), "c".into()],
            ],
            style: verify_style,
        },
    )
}

fn fitted_candidate(f: &Fixture) -> Vec<u8> {
    let (op, _) = ops(f);
    let applied = hae_edit::apply(&f.doc, &[op]).unwrap();
    applied.doc.to_hwpx().unwrap()
}

fn verify(f: &Fixture, candidate: &[u8]) -> hae_diag::Result<hae_verify::VerifyReport> {
    let (_, vop) = ops(f);
    verify_candidate(&f.doc.state, candidate, &[vop], &Limits::default())
}

fn element_at(doc: &XmlDoc, path: &[usize]) -> usize {
    let mut el = doc.root();
    for &index in path {
        el = *doc.el(el).children.get(index).expect("structural path");
    }
    el
}

fn attr_cut(doc: &XmlDoc, path: &[usize], attr: &str, value: &str) -> (Range<usize>, Vec<u8>) {
    let el = element_at(doc, path);
    let attr = doc.el(el).attr(attr).expect("attribute exists");
    (attr.value_span.clone(), value.as_bytes().to_vec())
}

fn descendant_attr_cut(
    doc: &XmlDoc,
    path: &[usize],
    local: &str,
    attr: &str,
    value: &str,
) -> (Range<usize>, Vec<u8>) {
    let root = element_at(doc, path);
    let el = doc
        .descendants(root)
        .find(|&i| doc.el(i).local == local)
        .expect("descendant exists");
    let attr = doc.el(el).attr(attr).expect("attribute exists");
    (attr.value_span.clone(), value.as_bytes().to_vec())
}

fn rebuild_with(state: &mut PackageState, entry: &str, cuts: Vec<(Range<usize>, Vec<u8>)>) {
    let doc = XmlDoc::parse(state.get(entry).expect("entry").to_vec()).unwrap();
    let new = doc.splice(cuts, ParseOptions::default()).unwrap();
    state.set(entry, Arc::from(new.bytes().to_vec()));
}

fn mutate_candidate(f: &Fixture, edit: impl FnOnce(&Document, &mut PackageState)) -> Vec<u8> {
    let accepted = fitted_candidate(f);
    // Positive first: the unmutated editor candidate must verify before any
    // negative is derived from it. A rebuild-only failure cannot be mistaken
    // for the intended mutation.
    verify(f, &accepted).expect("baseline candidate must be accepted before mutation");
    let doc = Document::open(accepted.clone(), &Limits::default()).unwrap();
    let mut state = doc.state.clone();
    edit(&doc, &mut state);
    let doc = doc.rebuild(state, Vec::new()).unwrap();
    let candidate = doc.to_hwpx().unwrap();
    // Each forged candidate must differ from the accepted bytes and must still
    // be a valid HWPX package (so a malformed-XML panic is never the reason).
    assert_ne!(
        candidate, accepted,
        "forged candidate must differ from the accepted candidate"
    );
    Document::open(candidate.clone(), &Limits::default()).expect("candidate XML must stay valid");
    candidate
}

fn original_ids(doc: &Document) -> HashSet<String> {
    doc.nodes.iter().map(|node| node.id.clone()).collect()
}

fn new_table(doc: &Document, old: &Document) -> (String, Vec<usize>) {
    let old = original_ids(old);
    let table = doc
        .nodes
        .iter()
        .find(|node| node.kind == Kind::Table && !old.contains(&node.id))
        .expect("new table node");
    let xml = doc.doc_of(table);
    (table.entry.clone(), xml.path(table.el))
}

fn new_cell(doc: &Document, old: &Document, row: u32, column: u32) -> (String, Vec<usize>) {
    let old = original_ids(old);
    let cell = doc
        .nodes
        .iter()
        .find(|node| {
            node.kind == Kind::Cell
                && !old.contains(&node.id)
                && doc
                    .cell_addr(node)
                    .is_some_and(|addr| addr.row == row && addr.col == column)
        })
        .expect("new cell node");
    let xml = doc.doc_of(cell);
    (cell.entry.clone(), xml.path(cell.el))
}

fn header_ids(doc: &Document, kind: &str) -> Vec<String> {
    let header = doc
        .info
        .header
        .as_deref()
        .expect("header entry")
        .to_string();
    let xml = XmlDoc::parse(doc.state.get(&header).unwrap().to_vec()).unwrap();
    xml.iter()
        .filter(|(_, e)| e.is(hae_package::NS_HH, kind))
        .filter_map(|(_, e)| e.attr_value("id").map(str::to_string))
        .collect()
}

fn new_header_definition(
    original: &Document,
    candidate: &Document,
    kind: &str,
) -> (String, Vec<usize>) {
    let old = header_ids(original, kind)
        .into_iter()
        .collect::<HashSet<_>>();
    let new = header_ids(candidate, kind)
        .into_iter()
        .find(|id| !old.contains(id))
        .expect("new header definition");
    let entry = candidate.info.header.clone().unwrap();
    let xml = XmlDoc::parse(candidate.state.get(&entry).unwrap().to_vec()).unwrap();
    let el = xml
        .iter()
        .find(|(_, e)| e.is(hae_package::NS_HH, kind) && e.attr_value("id") == Some(new.as_str()))
        .map(|(i, _)| i)
        .expect("new definition element");
    (entry, xml.path(el))
}

fn definition_path(doc: &Document, kind: &str, id: &str) -> (String, Vec<usize>) {
    let entry = doc.info.header.clone().unwrap();
    let xml = XmlDoc::parse(doc.state.get(&entry).unwrap().to_vec()).unwrap();
    let el = xml
        .iter()
        .find(|(_, e)| e.is(hae_package::NS_HH, kind) && e.attr_value("id") == Some(id))
        .map(|(i, _)| i)
        .expect("definition element");
    (entry, xml.path(el))
}

fn assert_rejected(f: &Fixture, candidate: &[u8], entry: &str) {
    let err = verify(f, candidate).unwrap_err();
    assert_eq!(err.code(), Code::VerifyFailed);
    assert!(
        err.0.message.contains("unrequested or missing change"),
        "verifier must reject at the independent byte comparison: {}",
        err.0.message
    );
    assert_eq!(
        err.0.detail.as_ref().and_then(|d| d["entry"].as_str()),
        Some(entry),
        "error must name the forged entry: {err:?}"
    );
}

#[test]
fn positive_candidate_is_accepted() {
    let f = fixture();
    let candidate = fitted_candidate(&f);
    let report = verify(&f, &candidate).unwrap();
    assert!(report.changed_entries.iter().any(|e| e == &f.entry));
}

#[test]
fn forged_target_cell_character_reference_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (entry, path) = new_cell(doc, &f.doc, 1, 0);
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let cell = element_at(&xml, &path);
        let run = xml
            .descendants(cell)
            .find(|&i| xml.el(i).local == "run")
            .unwrap();
        assert_ne!(
            xml.el(run).attr_value("charPrIDRef"),
            Some("0"),
            "body-cell negative must target a real body ref, not the donor id"
        );
        let cut = {
            let attr = xml.el(run).attr("charPrIDRef").unwrap();
            (attr.value_span.clone(), b"0".to_vec())
        };
        rebuild_with(state, &entry, vec![cut]);
    });
    assert_rejected(&f, &candidate, &f.entry);
}

#[test]
fn forged_header_cell_character_reference_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (header_entry, header_path) = new_cell(doc, &f.doc, 0, 0);
        let (body_entry, body_path) = new_cell(doc, &f.doc, 1, 0);
        let body_doc = XmlDoc::parse(state.get(&body_entry).unwrap().to_vec()).unwrap();
        let body_run = element_at(&body_doc, &body_path);
        let body_run = body_doc
            .descendants(body_run)
            .find(|&i| body_doc.el(i).local == "run")
            .unwrap();
        let body_ref = body_doc.el(body_run).attr_value("charPrIDRef").unwrap();
        let header_doc = XmlDoc::parse(state.get(&header_entry).unwrap().to_vec()).unwrap();
        let header_run = element_at(&header_doc, &header_path);
        let header_run = header_doc
            .descendants(header_run)
            .find(|&i| header_doc.el(i).local == "run")
            .unwrap();
        let header_ref = header_doc.el(header_run).attr_value("charPrIDRef").unwrap();
        assert_ne!(
            header_ref, body_ref,
            "the fixture must have distinct header and body char refs"
        );
        let cut = descendant_attr_cut(&header_doc, &header_path, "run", "charPrIDRef", body_ref);
        rebuild_with(state, &header_entry, vec![cut]);
    });
    assert_rejected(&f, &candidate, &f.entry);
}

#[test]
fn forged_new_header_definition_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (entry, path) = new_header_definition(&f.doc, doc, "charPr");
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let cut = attr_cut(&xml, &path, "height", "9999");
        rebuild_with(state, &entry, vec![cut]);
    });
    assert_rejected(&f, &candidate, "Contents/header.xml");
}

#[test]
fn forged_alignment_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (entry, path) = new_header_definition(&f.doc, doc, "paraPr");
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let cut = descendant_attr_cut(&xml, &path, "align", "horizontal", "RIGHT");
        rebuild_with(state, &entry, vec![cut]);
    });
    assert_rejected(&f, &candidate, "Contents/header.xml");
}

#[test]
fn forged_background_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (entry, path) = new_header_definition(&f.doc, doc, "borderFill");
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let cut = descendant_attr_cut(&xml, &path, "winBrush", "faceColor", "#123456");
        rebuild_with(state, &entry, vec![cut]);
    });
    assert_rejected(&f, &candidate, "Contents/header.xml");
}

#[test]
fn forged_cell_border_reference_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (entry, path) = new_cell(doc, &f.doc, 1, 1);
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let cut = attr_cut(&xml, &path, "borderFillIDRef", "9999");
        rebuild_with(state, &entry, vec![cut]);
    });
    assert_rejected(&f, &candidate, &f.entry);
}

#[test]
fn forged_table_root_border_reference_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (entry, path) = new_table(doc, &f.doc);
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let cut = attr_cut(&xml, &path, "borderFillIDRef", "9999");
        rebuild_with(state, &entry, vec![cut]);
    });
    assert_rejected(&f, &candidate, &f.entry);
}

#[test]
fn out_of_target_shared_style_mutation_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (entry, path) = definition_path(doc, "borderFill", "1");
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let cut = attr_cut(&xml, &path, "threeD", "1");
        rebuild_with(state, &entry, vec![cut]);
    });
    assert_rejected(&f, &candidate, "Contents/header.xml");
}

#[test]
fn extra_resource_definition_with_bumped_count_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let entry = doc.info.header.clone().unwrap();
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let container = xml
            .iter()
            .find(|(_, e)| e.is(hae_package::NS_HH, "charProperties"))
            .map(|(i, _)| i)
            .unwrap();
        let container_el = xml.el(container);
        let count = container_el
            .attr_value("itemCnt")
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let count_span = container_el.attr("itemCnt").unwrap().value_span.clone();
        let end = container_el.end.as_ref().unwrap().start;
        rebuild_with(
            state,
            &entry,
            vec![
                (count_span, (count + 1).to_string().into_bytes()),
                (
                    end..end,
                    b"<hh:charPr id=\"999\" height=\"1000\"/>".to_vec(),
                ),
            ],
        );
    });
    assert_rejected(&f, &candidate, "Contents/header.xml");
}

#[test]
fn header_and_body_border_references_cannot_be_swapped() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (header_entry, header_path) = new_cell(doc, &f.doc, 0, 0);
        let (body_entry, body_path) = new_cell(doc, &f.doc, 1, 0);
        let header_doc = XmlDoc::parse(state.get(&header_entry).unwrap().to_vec()).unwrap();
        let body_doc = XmlDoc::parse(state.get(&body_entry).unwrap().to_vec()).unwrap();
        let header_ref = header_doc
            .el(element_at(&header_doc, &header_path))
            .attr_value("borderFillIDRef")
            .unwrap();
        let body_ref = body_doc
            .el(element_at(&body_doc, &body_path))
            .attr_value("borderFillIDRef")
            .unwrap();
        assert_ne!(
            header_ref, body_ref,
            "headerRows=1 and two rows must produce distinct border refs"
        );
        let header_cut = attr_cut(&header_doc, &header_path, "borderFillIDRef", body_ref);
        let body_cut = attr_cut(&body_doc, &body_path, "borderFillIDRef", header_ref);
        rebuild_with(state, &header_entry, vec![header_cut]);
        rebuild_with(state, &body_entry, vec![body_cut]);
    });
    assert_rejected(&f, &candidate, &f.entry);
}

#[test]
fn header_and_body_references_cannot_be_swapped() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (header_entry, header_path) = new_cell(doc, &f.doc, 0, 0);
        let (body_entry, body_path) = new_cell(doc, &f.doc, 1, 0);
        let header_doc = XmlDoc::parse(state.get(&header_entry).unwrap().to_vec()).unwrap();
        let body_doc = XmlDoc::parse(state.get(&body_entry).unwrap().to_vec()).unwrap();
        let header_run = element_at(&header_doc, &header_path);
        let header_run = header_doc
            .descendants(header_run)
            .find(|&i| header_doc.el(i).local == "run")
            .unwrap();
        let body_run = element_at(&body_doc, &body_path);
        let body_run = body_doc
            .descendants(body_run)
            .find(|&i| body_doc.el(i).local == "run")
            .unwrap();
        let header_ref = header_doc.el(header_run).attr_value("charPrIDRef").unwrap();
        let body_ref = body_doc.el(body_run).attr_value("charPrIDRef").unwrap();
        assert_ne!(
            header_ref, body_ref,
            "headerRows=1 and two rows must produce distinct char refs"
        );
        let header_cut =
            descendant_attr_cut(&header_doc, &header_path, "run", "charPrIDRef", body_ref);
        let body_cut = descendant_attr_cut(&body_doc, &body_path, "run", "charPrIDRef", header_ref);
        rebuild_with(state, &header_entry, vec![header_cut]);
        rebuild_with(state, &body_entry, vec![body_cut]);
    });
    assert_rejected(&f, &candidate, &f.entry);
}

#[test]
fn valid_positive_with_unknown_donor_attrs_and_children_is_accepted() {
    let mut f = fixture();
    let entry = f.doc.info.header.clone().unwrap();
    let mut state = f.doc.state.clone();
    let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
    let (_, path) = definition_path(&f.doc, "borderFill", "3");
    let donor = element_at(&xml, &path);
    let end = xml.el(donor).end.as_ref().unwrap().start;
    let id_attr = xml.el(donor).attr("id").unwrap();
    let new = xml
        .splice(
            vec![
                (
                    id_attr.value_span.clone(),
                    id_attr.value.as_bytes().to_vec(),
                ),
                (end..end, b"<hh:donorExtra value=\"keep\"/>".to_vec()),
            ],
            ParseOptions::default(),
        )
        .unwrap();
    let mut donor_tag = String::from_utf8(new.bytes().to_vec()).unwrap();
    donor_tag = donor_tag.replacen(
        "<hh:borderFill id=\"3\"",
        "<hh:borderFill id=\"3\" donorAttr=\"keep\"",
        1,
    );
    state.set(&entry, Arc::from(donor_tag.into_bytes()));
    f.doc = f.doc.rebuild(state, Vec::new()).unwrap();

    let candidate = fitted_candidate(&f);
    let report = verify(&f, &candidate).unwrap();
    assert!(report.changed_entries.iter().any(|e| e == &f.entry));
    let exported = Document::open(candidate, &Limits::default()).unwrap();
    let header = String::from_utf8(
        exported
            .state
            .get(exported.info.header.as_deref().unwrap())
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(header.contains("donorAttr=\"keep\""), "{header}");
    assert!(
        header.contains("<hh:donorExtra value=\"keep\"/>"),
        "{header}"
    );
}

#[test]
fn legacy_verify_operation_with_default_style_still_accepts_legacy_candidate() {
    let f = fixture();
    let (edit, _) = ops(&f);
    let EditOp::TableInsert {
        target,
        position,
        rows,
        columns,
        width,
        row_height,
        cells,
        ..
    } = edit
    else {
        panic!("not a table insert");
    };
    let op = EditOp::TableInsert {
        target: target.clone(),
        position: position.clone(),
        rows,
        columns,
        width,
        row_height,
        cells: cells.clone(),
        style: EditStyle::default(),
    };
    let applied = hae_edit::apply(&f.doc, &[op]).unwrap();
    let candidate = applied.doc.to_hwpx().unwrap();
    let vop = VerifyOperation::TableInsert {
        entry: f.entry.clone(),
        path: f.path.clone(),
        position,
        rows,
        columns,
        width,
        row_height,
        cells,
        style: VerifyStyle::default(),
    };
    verify_candidate(&f.doc.state, &candidate, &[vop], &Limits::default()).unwrap();
}

fn rebuild_package(doc: &Document, state: &PackageState) -> Vec<u8> {
    doc.rebuild(state.clone(), Vec::new())
        .unwrap()
        .to_hwpx()
        .unwrap()
}

fn descendant_by_local(xml: &XmlDoc, root: usize, local: &str) -> usize {
    xml.descendants(root)
        .find(|&i| xml.el(i).local == local)
        .expect("descendant exists")
}

fn text_element(xml: &XmlDoc, text: &str) -> usize {
    xml.iter()
        .find(|(_, e)| {
            e.local == "t"
                && e.end.is_some()
                && std::str::from_utf8(&xml.bytes()[e.inner()]).ok() == Some(text)
        })
        .map(|(i, _)| i)
        .expect("text element")
}

#[test]
fn noop_rebuild_candidate_is_accepted() {
    let f = fixture();
    let accepted = fitted_candidate(&f);
    verify(&f, &accepted).expect("raw editor candidate must be accepted");
    let doc = Document::open(accepted, &Limits::default()).unwrap();
    let rebuilt = rebuild_package(&doc, &doc.state);
    Document::open(rebuilt.clone(), &Limits::default()).expect("no-op rebuild must stay valid");
    verify(&f, &rebuilt).expect("a no-op rebuild must not turn the positive into a rejection");
}

#[test]
fn forged_table_row_count_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (entry, path) = new_table(doc, &f.doc);
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let old = xml
            .el(element_at(&xml, &path))
            .attr_value("rowCnt")
            .unwrap()
            .to_string();
        assert_eq!(old, "2", "fixture table must start with two rows");
        let cut = attr_cut(&xml, &path, "rowCnt", "3");
        rebuild_with(state, &entry, vec![cut]);
    });
    assert_rejected(&f, &candidate, &f.entry);
}

#[test]
fn forged_cell_width_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (entry, path) = new_cell(doc, &f.doc, 0, 0);
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let cell_shz = descendant_by_local(&xml, element_at(&xml, &path), "cellSz");
        let width = xml.el(cell_shz).attr_value("width").unwrap().to_string();
        assert_ne!(width, "1");
        let attr = xml.el(cell_shz).attr("width").unwrap();
        rebuild_with(
            state,
            &entry,
            vec![(attr.value_span.clone(), b"1".to_vec())],
        );
    });
    assert_rejected(&f, &candidate, &f.entry);
}

#[test]
fn forged_table_height_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (entry, path) = new_table(doc, &f.doc);
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let size = descendant_by_local(&xml, element_at(&xml, &path), "sz");
        assert_ne!(xml.el(size).attr_value("height"), Some("1"));
        let attr = xml.el(size).attr("height").unwrap();
        rebuild_with(
            state,
            &entry,
            vec![(attr.value_span.clone(), b"1".to_vec())],
        );
    });
    assert_rejected(&f, &candidate, &f.entry);
}

#[test]
fn forged_cell_text_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |doc, state| {
        let (entry, path) = new_cell(doc, &f.doc, 0, 0);
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let text = descendant_by_local(&xml, element_at(&xml, &path), "t");
        let range = xml.el(text).inner();
        assert_eq!(&xml.bytes()[range.clone()], "H1".as_bytes());
        rebuild_with(state, &entry, vec![(range, b"CHANGED".to_vec())]);
    });
    assert_rejected(&f, &candidate, &f.entry);
}

#[test]
fn forged_anchor_text_is_refused() {
    let f = fixture();
    let candidate = mutate_candidate(&f, |_, state| {
        let entry = f.entry.clone();
        let xml = XmlDoc::parse(state.get(&entry).unwrap().to_vec()).unwrap();
        let text = text_element(&xml, "평가 문단 하나");
        rebuild_with(
            state,
            &entry,
            vec![(xml.el(text).inner(), b"CHANGED".to_vec())],
        );
    });
    assert_rejected(&f, &candidate, &f.entry);
}
