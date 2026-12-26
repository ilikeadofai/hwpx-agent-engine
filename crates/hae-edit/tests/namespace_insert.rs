//! Namespace coverage for `paragraph.insert` (C1) and `table.insert` (C2).
//!
//! Every fixture here is built from `hae_package::create` and then rewritten to
//! one of the paragraph-namespace shapes the engine advertises as supported:
//! an alternate prefix, a default namespace, a default 2016 namespace, and a
//! section whose `hp` prefix is rebound to a foreign URI. The independent gate
//! lives in `hae-verify/tests/namespace_insert.rs`.
use hae_diag::Limits;
use hae_edit::{apply, EditOp};
use hae_model::{Document, Kind};
use hae_package::create::{create_hwpx, DocumentSpec};
use hae_package::{zip_plan, PackageState, NS_HP, NS_HP10};
use hae_zip::Archive;
use std::sync::Arc;

const SECTION: &str = "Contents/section0.xml";
const FOREIGN: &str = "http://example.com/not-hwpml";

fn limits() -> Limits {
    Limits::default()
}

/// A two-paragraph document: `root` owns the section properties, `target` is
/// the insertion anchor. It has no layout caches.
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
fn rewrite_section(bytes: &[u8], f: impl FnOnce(String) -> String) -> Vec<u8> {
    let archive = Archive::open(bytes.to_vec(), &limits()).unwrap();
    let mut state = PackageState::from_archive(&archive);
    let text = String::from_utf8(state.get(SECTION).unwrap().to_vec()).unwrap();
    state.set(SECTION, Arc::from(f(text).into_bytes()));
    let plan = zip_plan(&archive, &state).unwrap();
    hae_zip::write(&archive, &plan).unwrap()
}

/// `hp:` -> `hpx:` on every paragraph element, including the root declaration.
fn alternate(bytes: &[u8]) -> Vec<u8> {
    rewrite_section(bytes, |s| {
        s.replace("xmlns:hp=", "xmlns:hpx=").replace("hp:", "hpx:")
    })
}

/// Drop the prefix entirely: elements become default-namespace children of the
/// section, and the root declaration becomes the default `xmlns=`.
fn default_ns(bytes: &[u8]) -> Vec<u8> {
    rewrite_section(bytes, |s| {
        s.replace("xmlns:hp=", "xmlns=").replace("hp:", "")
    })
}

/// A default 2016/paragraph section.
fn default_2016(bytes: &[u8]) -> Vec<u8> {
    rewrite_section(bytes, |s| {
        s.replace("xmlns:hp=", "xmlns=")
            .replace("hp:", "")
            .replace(NS_HP, NS_HP10)
    })
}

/// `hpx` carries the 2011 paragraph namespace while `hp` is bound to a foreign
/// URI, so any emitted `hp:` name is unbound unless it is declared locally.
fn rebound(bytes: &[u8]) -> Vec<u8> {
    rewrite_section(bytes, |s| {
        s.replace("xmlns:hp=", "xmlns:hpx=")
            .replace("hp:", "hpx:")
            .replacen(
                "xmlns:hpx=",
                &format!("xmlns:hp=\"{FOREIGN}\" xmlns:hpx="),
                1,
            )
    })
}

fn open(bytes: &[u8]) -> Document {
    Document::open(bytes.to_vec(), &limits()).unwrap()
}

fn xml(d: &Document) -> String {
    String::from_utf8(d.payload(SECTION).unwrap().to_vec()).unwrap()
}

fn target(d: &Document) -> String {
    d.nodes
        .iter()
        .filter(|n| n.kind == Kind::Paragraph)
        .find(|n| d.para_text(n).unwrap().text == "target")
        .expect("target paragraph")
        .id
        .clone()
}

fn insert_after(target: &str, text: &str) -> EditOp {
    EditOp::ParagraphInsert {
        target: target.into(),
        position: "after".into(),
        text: Some(text.into()),
        count: None,
        format_from: None,
    }
}

fn table_after(target: &str) -> EditOp {
    EditOp::TableInsert {
        target: target.into(),
        position: "after".into(),
        rows: 1,
        columns: 1,
        width: 3000,
        row_height: 900,
        cells: Vec::new(),
        style: hae_edit::TableStyle::default(),
    }
}

// ---------------------------------------------------------------- paragraph

#[test]
fn paragraph_insert_uses_the_alternate_run_prefix() {
    let d = open(&alternate(&base()));
    let a = apply(&d, &[insert_after(&target(&d), "new")]).unwrap();
    let x = xml(&a.doc);
    assert!(x.contains("<hpx:t>new</hpx:t>"), "{x}");
    assert!(!x.contains("<hp:t>new</hp:t>"), "{x}");
    assert_eq!(a.paragraph[0].created.len(), 1);
    assert_eq!(a.paragraph[0].created[0].kind, "paragraph");
}

#[test]
fn paragraph_insert_uses_the_default_namespace_run() {
    let d = open(&default_ns(&base()));
    let a = apply(&d, &[insert_after(&target(&d), "new")]).unwrap();
    let x = xml(&a.doc);
    assert!(x.contains("<t>new</t>"), "{x}");
    assert!(!x.contains("hp:t"), "{x}");
    assert_eq!(a.paragraph[0].created.len(), 1);
}

#[test]
fn paragraph_insert_uses_the_rebound_run_prefix() {
    let d = open(&rebound(&base()));
    let a = apply(&d, &[insert_after(&target(&d), "new")]).unwrap();
    let x = xml(&a.doc);
    assert!(x.contains("<hpx:t>new</hpx:t>"), "{x}");
    assert!(!x.contains("<hp:t>new</hp:t>"), "{x}");
    // The source's foreign binding is preserved, not used.
    assert!(x.contains(&format!("xmlns:hp=\"{FOREIGN}\"")), "{x}");
}

#[test]
fn paragraph_insert_in_a_default_2016_section() {
    let d = open(&default_2016(&base()));
    let a = apply(&d, &[insert_after(&target(&d), "new")]).unwrap();
    let x = xml(&a.doc);
    assert!(x.contains("<t>new</t>"), "{x}");
    assert_eq!(a.paragraph[0].created.len(), 1);
}

// ---------------------------------------------------------------- table

/// Native element counts of one rectangular table: `tr`/`tc`/`t` per cell plus
/// the carrier and cell paragraphs.
fn counts(x: &str) -> (usize, usize, usize) {
    (
        x.matches("<hp:tr>").count(),
        x.matches("<hp:tc ").count(),
        x.matches("<hp:t/>").count(),
    )
}

#[test]
fn table_insert_in_an_alternate_prefix_section() {
    let d = open(&alternate(&base()));
    let a = apply(&d, &[table_after(&target(&d))]).unwrap();
    let x = xml(&a.doc);
    assert!(x.contains("<hpx:tbl id="), "{x}");
    assert!(!x.contains("xmlns:hp="), "{x}");
    let kinds: Vec<&str> = a.objects[0].created.iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        vec!["paragraph", "table", "cell", "paragraph"],
        "{x}"
    );
}

#[test]
fn table_insert_in_a_default_namespace_section_declares_hp_locally() {
    let d = open(&default_ns(&base()));
    let a = apply(&d, &[table_after(&target(&d))]).unwrap();
    let x = xml(&a.doc);
    assert!(
        x.contains(&format!("<hp:tbl xmlns:hp=\"{NS_HP}\" id=")),
        "{x}"
    );
    // The declaration is inside the new table only.
    assert_eq!(x.matches("xmlns:hp=").count(), 1, "{x}");
    assert!(x.contains("<hp:tr>"), "{x}");
    assert!(x.contains("<hp:tc "), "{x}");
    assert!(x.contains("<hp:t/>"), "{x}");
    let kinds: Vec<&str> = a.objects[0].created.iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        vec!["paragraph", "table", "cell", "paragraph"],
        "{x}"
    );
}

#[test]
fn table_insert_in_a_rebound_section_shadows_the_foreign_hp() {
    let d = open(&rebound(&base()));
    let a = apply(&d, &[table_after(&target(&d))]).unwrap();
    let x = xml(&a.doc);
    assert!(x.contains("<hpx:tbl id="), "{x}");
    // The foreign binding is untouched and never used by the new table.
    assert!(x.contains(&format!("xmlns:hp=\"{FOREIGN}\"")), "{x}");
    assert!(!x.contains("<hp:tbl"), "{x}");
}

#[test]
fn table_insert_in_a_default_2016_section_declares_2016_locally() {
    let d = open(&default_2016(&base()));
    let a = apply(&d, &[table_after(&target(&d))]).unwrap();
    let x = xml(&a.doc);
    assert!(
        x.contains(&format!("<hp:tbl xmlns:hp=\"{NS_HP10}\" id=")),
        "{x}"
    );
    let (tr, tc, t) = counts(&x);
    assert_eq!((tr, tc, t), (1, 1, 1), "{x}");
}
