//! Independent pagination verification for `paragraph.format`.
//!
//! Every expected candidate below is hand assembled from the pre-edit fixture
//! plus the request alone. No editor, model, serializer or hae-edit code
//! constructs these bytes, and the verifier derives its own spans and IDs.
//!
//! Compile dependency (owned by the parent integration, not by this file):
//! `hae_verify::Pagination` must be re-exported from the crate root, and the
//! flat `paragraph.format` request fields `keepWithNext` / `keepLines` /
//! `widowOrphan` / `pageBreakBefore` must deserialize onto
//! `VerifyOperation::ParagraphFormat`. Until those land this file does not
//! build; that is an honest dependency, not a faked pass.
use hae_diag::{Code, Limits};
use hae_package::{Entry, Origin, PackageState, NS_HC, NS_HH, NS_HP, NS_HS};
use hae_verify::{verify_candidate, Pagination, VerifyOperation};
use hae_zip::{Archive, OutEntry};
use std::sync::Arc;

const SECTION: &str = "Contents/section0.xml";
const HEADER: &str = "Contents/header.xml";
const HPF: &str = "Contents/content.hpf";
const CACHE: &str = "<hp:linesegarray><hp:lineseg textpos='0'/></hp:linesegarray>";

/// Every pagination attribute a public paraPr carries today, so any unrequested
/// attribute or spelling change is visible in the byte comparison.
const BREAK_ALL: &str = "<hh:breakSetting breakLatinWord='KEEP_WORD' breakNonLatinWord='BREAK_WORD' widowOrphan='0' keepWithNext='0' keepLines='0' pageBreakBefore='0' lineWrap='BREAK'/>";
const FLAGS: [&str; 4] = [
    "keepWithNext",
    "keepLines",
    "widowOrphan",
    "pageBreakBefore",
];

fn fixture(para_prs: &str, count: usize, body: &str) -> PackageState {
    let section = format!("<?xml version='1.0' encoding='UTF-8'?>\r\n<hs:sec xmlns:hs='{NS_HS}' xmlns:hp='{NS_HP}' xmlns:hc='{NS_HC}' xmlns:x='urn:opaque'>{body}</hs:sec>");
    let header = format!("<hh:head xmlns:hh='{NS_HH}' xmlns:x='urn:opaque'><hh:paraProperties itemCnt='{count}'>{para_prs}</hh:paraProperties><hh:charProperties><hh:charPr id='0'/></hh:charProperties></hh:head>");
    let hpf = "<opf:package xmlns:opf='http://www.idpf.org/2007/opf/'><opf:manifest><opf:item id='header' href='header.xml' media-type='application/xml'/><opf:item id='sec' href='section0.xml' media-type='application/xml'/></opf:manifest><opf:spine><opf:itemref idref='header'/><opf:itemref idref='sec'/></opf:spine></opf:package>";
    let mut state = PackageState {
        entries: Vec::new(),
    };
    for (name, bytes) in [
        ("mimetype", hae_package::MIMETYPE.as_bytes().to_vec()),
        ("META-INF/container.xml", b"<container xmlns='urn:oasis:names:tc:opendocument:xmlns:container'><rootfiles><rootfile full-path='Contents/content.hpf'/></rootfiles></container>".to_vec()),
        (HPF, hpf.as_bytes().to_vec()),
        (HEADER, header.into_bytes()),
        (SECTION, section.into_bytes()),
        ("unused.bin", b"must survive".to_vec()),
        ("Preview/PrvText.txt", b"preview".to_vec()),
    ] {
        state.entries.push(Entry {
            name: name.into(),
            payload: Arc::from(bytes),
            origin: Origin::Original,
        });
    }
    state
}
fn paragraph(id: &str, text: &str) -> String {
    format!("<hp:p id='{id}' paraPrIDRef='0'><hp:run charPrIDRef='0'><hp:t>{text}</hp:t></hp:run>{CACHE}</hp:p>")
}
/// Source `hh:paraPr` id 0 with the usual align/lineSpacing plus `break_body`
/// (which may be empty to model a definition without `hh:breakSetting`).
fn source_para(break_body: &str) -> String {
    format!("<hh:paraPr id='0' x:secret='&#65;'><hh:align horizontal='LEFT' vertical='BASELINE'/><hh:lineSpacing type='PERCENT' value='160'/>{break_body}<x:secret a='2'/></hh:paraPr>")
}
/// A clone of the source with a new id and the listed attribute edits applied.
fn clone_para(id: &str, break_body: &str, edits: &[(&str, &str, &str)]) -> String {
    let mut p = format!("<hh:paraPr id='{id}' x:secret='&#65;'><hh:align horizontal='LEFT' vertical='BASELINE'/><hh:lineSpacing type='PERCENT' value='160'/>{break_body}<x:secret a='2'/></hh:paraPr>");
    for (name, from, to) in edits {
        p = set_attr(&p, name, from, to);
    }
    p
}
fn set_attr(s: &str, name: &str, from: &str, to: &str) -> String {
    let needle = format!("{name}='{from}'");
    assert!(s.contains(&needle), "attribute not found: {needle}");
    s.replacen(&needle, &format!("{name}='{to}'"), 1)
}
fn replace(state: &mut PackageState, name: &str, old: &str, new: &str) {
    let s = std::str::from_utf8(state.get(name).unwrap()).unwrap();
    assert!(s.contains(old), "fixture substitution missing: {old}");
    let out = s.replacen(old, new, 1);
    state.set(name, Arc::from(out.into_bytes()));
}
fn strip_caches(state: &mut PackageState) {
    let s = std::str::from_utf8(state.get(SECTION).unwrap())
        .unwrap()
        .replace(CACHE, "");
    state.set(SECTION, Arc::from(s.into_bytes()));
}
/// Append `clone` as a new paraPr, bump `itemCnt`, repoint only the target
/// paragraph (path [0]) and clear layout caches from the anchor to section end.
fn appended(old: &PackageState, clone: &str) -> PackageState {
    let mut new = old.clone();
    replace(
        &mut new,
        HEADER,
        "</hh:paraProperties>",
        &format!("{clone}</hh:paraProperties>"),
    );
    replace(&mut new, HEADER, "itemCnt='1'", "itemCnt='2'");
    replace(&mut new, SECTION, "paraPrIDRef='0'", "paraPrIDRef='1'");
    strip_caches(&mut new);
    new
}
fn repointed(old: &PackageState, from: &str, to: &str) -> PackageState {
    let mut new = old.clone();
    replace(
        &mut new,
        SECTION,
        &format!("paraPrIDRef='{from}'"),
        &format!("paraPrIDRef='{to}'"),
    );
    strip_caches(&mut new);
    new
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
fn gate(
    original: &PackageState,
    candidate: &PackageState,
    ops: &[VerifyOperation],
) -> hae_diag::Result<hae_verify::VerifyReport> {
    verify_candidate(original, &zip(candidate), ops, &Limits::default())
}
/// Build a `paragraph.format` request from the public flat camelCase JSON
/// fields, so the test pins the actual request contract rather than a private
/// Rust variant shape.
fn flags(pairs: &[(&str, bool)]) -> VerifyOperation {
    let mut obj = serde_json::Map::new();
    obj.insert("op".into(), "paragraph.format".into());
    obj.insert("entry".into(), SECTION.into());
    obj.insert("path".into(), serde_json::json!([0]));
    for (k, v) in pairs {
        obj.insert((*k).to_string(), serde_json::Value::Bool(*v));
    }
    serde_json::from_value(serde_json::Value::Object(obj))
        .expect("paragraph.format request must deserialize")
}

#[test]
fn requested_true_flag_clones_only_that_value_span() {
    for flag in FLAGS {
        let old = fixture(&source_para(BREAK_ALL), 1, &paragraph("p", "ABC"));
        let clone = clone_para("1", BREAK_ALL, &[(flag, "0", "1")]);
        let new = appended(&old, &clone);
        let request = flags(&[(flag, true)]);
        let report = gate(&old, &new, &[request]).unwrap();
        // The header gains the clone; the section gains the repointed reference.
        assert_eq!(report.changed_entries, [HEADER, SECTION], "{flag}");
        assert_eq!(report.cache_removals.get(SECTION), Some(&1), "{flag}");
        for (entry, from, to) in [
            // The shared source definition must stay byte-identical.
            (HEADER, format!("{flag}='0'"), format!("{flag}='1'")),
            // An unrequested pagination attribute must not move.
            (
                HEADER,
                "lineWrap='BREAK'".to_string(),
                "lineWrap='SQUEEZE'".to_string(),
            ),
            // Unknown attribute spelling/entity must be preserved.
            (HEADER, "a='2'".to_string(), "a='3'".to_string()),
            (
                HEADER,
                "x:secret='&#65;'".to_string(),
                "x:secret='A'".to_string(),
            ),
            // The requested attribute must be exactly 1, not a rewrite of the
            // source character data or a different value.
            (HEADER, format!("{flag}='1'"), format!("{flag}='0'")),
            // The target paragraph must actually be repointed.
            (
                SECTION,
                "paraPrIDRef='1'".to_string(),
                "paraPrIDRef='0'".to_string(),
            ),
        ] {
            let mut bad = new.clone();
            replace(&mut bad, entry, &from, &to);
            assert_eq!(
                gate(&old, &bad, &[flags(&[(flag, true)])])
                    .unwrap_err()
                    .code(),
                Code::VerifyFailed,
                "{flag}: {from}"
            );
        }
    }
}

#[test]
fn requested_false_splices_zero() {
    let source = set_attr(BREAK_ALL, "keepWithNext", "0", "1");
    let old = fixture(&source_para(&source), 1, &paragraph("p", "ABC"));
    let clone = clone_para("1", &source, &[("keepWithNext", "1", "0")]);
    let new = appended(&old, &clone);
    let request = flags(&[("keepWithNext", false)]);
    gate(&old, &new, &[request]).unwrap();
    // Reverting the splice back to 1 must be rejected.
    let mut bad = new;
    replace(&mut bad, HEADER, "keepWithNext='0'", "keepWithNext='1'");
    assert!(gate(&old, &bad, &[flags(&[("keepWithNext", false)])]).is_err());
}

#[test]
fn malformed_requested_value_is_explicitly_repaired() {
    for (want, out) in [(true, "1"), (false, "0")] {
        let source = set_attr(BREAK_ALL, "keepWithNext", "0", "yes");
        let old = fixture(&source_para(&source), 1, &paragraph("p", "ABC"));
        let clone = clone_para("1", &source, &[("keepWithNext", "yes", out)]);
        let new = appended(&old, &clone);
        gate(&old, &new, &[flags(&[("keepWithNext", want)])]).unwrap();
        // Leaving the malformed spelling in the clone is a mismatch.
        let mut bad = new;
        replace(
            &mut bad,
            HEADER,
            &format!("keepWithNext='{out}'"),
            "keepWithNext='yes'",
        );
        assert!(gate(&old, &bad, &[flags(&[("keepWithNext", want)])]).is_err());
    }
}

#[test]
fn multiple_requested_flags_are_all_spliced() {
    let old = fixture(&source_para(BREAK_ALL), 1, &paragraph("p", "ABC"));
    let clone = clone_para(
        "1",
        BREAK_ALL,
        &[("keepWithNext", "0", "1"), ("keepLines", "0", "1")],
    );
    let new = appended(&old, &clone);
    let request = flags(&[("keepWithNext", true), ("keepLines", true)]);
    gate(&old, &new, &[request]).unwrap();
    // Omitting one requested splice is a mismatch.
    let mut bad = new;
    replace(&mut bad, HEADER, "keepLines='1'", "keepLines='0'");
    assert!(gate(
        &old,
        &bad,
        &[flags(&[("keepWithNext", true), ("keepLines", true)])]
    )
    .is_err());
}

#[test]
fn missing_break_setting_refuses_instead_of_synthesizing() {
    let old = fixture(&source_para(""), 1, &paragraph("p", "ABC"));
    let request = flags(&[("keepWithNext", true)]);
    let err = gate(&old, &old, &[request]).unwrap_err();
    assert_eq!(err.code(), Code::VerifyFailed);
    assert_eq!(err.reason(), Some("unsupported_verification"));
}

#[test]
fn missing_attribute_refuses_per_attribute_not_per_element() {
    let break_body = "<hh:breakSetting widowOrphan='0' keepLines='0'/>";
    // keepWithNext is absent inside an existing breakSetting: refuse.
    let old = fixture(&source_para(break_body), 1, &paragraph("p", "ABC"));
    assert!(gate(&old, &old, &[flags(&[("keepWithNext", true)])]).is_err());
    // widowOrphan is present: a request for it is accepted and spliced.
    let clone = clone_para("1", break_body, &[("widowOrphan", "0", "1")]);
    let new = appended(&old, &clone);
    gate(&old, &new, &[flags(&[("widowOrphan", true)])]).unwrap();
}

#[test]
fn noop_when_the_current_definition_already_matches() {
    let old = fixture(&source_para(BREAK_ALL), 1, &paragraph("p", "ABC"));
    // keepWithNext is already '0'; requesting false changes nothing.
    let request = flags(&[("keepWithNext", false)]);
    let report = gate(&old, &old, &[request]).unwrap();
    assert!(report.changed_entries.is_empty());
    assert!(report.cache_removals.is_empty());
    // A gratuitous clone that the request does not need must be rejected.
    let new = appended(&old, &clone_para("1", BREAK_ALL, &[]));
    assert!(gate(&old, &new, &[flags(&[("keepWithNext", false)])]).is_err());
}

#[test]
fn byte_identical_existing_definition_is_reused() {
    let reuse = clone_para("7", BREAK_ALL, &[("keepWithNext", "0", "1")]);
    let old = fixture(
        &format!("{}{}", source_para(BREAK_ALL), reuse),
        2,
        &paragraph("p", "ABC"),
    );
    let new = repointed(&old, "0", "7");
    let request = flags(&[("keepWithNext", true)]);
    let report = gate(&old, &new, &[request]).unwrap();
    // Reuse touches only the section reference; the header is unchanged.
    assert_eq!(report.changed_entries, [SECTION]);
    for (from, to) in [("itemCnt='2'", "itemCnt='3'"), ("id='7'", "id='8'")] {
        let mut bad = new.clone();
        replace(&mut bad, HEADER, from, to);
        assert!(
            gate(&old, &bad, &[flags(&[("keepWithNext", true)])]).is_err(),
            "{from}"
        );
    }
    // Allocating a fresh clone on top of the reusable definition is rejected.
    let mut bad = new;
    replace(
        &mut bad,
        HEADER,
        "</hh:paraProperties>",
        &format!("{}</hh:paraProperties>", clone_para("9", BREAK_ALL, &[])),
    );
    replace(&mut bad, HEADER, "itemCnt='2'", "itemCnt='3'");
    assert!(gate(&old, &bad, &[flags(&[("keepWithNext", true)])]).is_err());
}

#[test]
fn out_of_target_paragraph_and_source_style_tamper_is_rejected() {
    let body = format!("{}{}", paragraph("p", "ABC"), paragraph("tail", "TAIL"));
    let old = fixture(&source_para(BREAK_ALL), 1, &body);
    let clone = clone_para("1", BREAK_ALL, &[("keepWithNext", "0", "1")]);
    let new = appended(&old, &clone);
    let request = flags(&[("keepWithNext", true)]);
    gate(&old, &new, &[request]).unwrap();
    for (from, to) in [
        // The non-target paragraph is byte-identical and must stay so.
        ("<hp:t>TAIL</hp:t>", "<hp:t>TAILX</hp:t>"),
        ("id='tail'", "id='tail2'"),
        // Its shared source style reference must not be swept up either.
        (
            "<hp:p id='tail' paraPrIDRef='0'",
            "<hp:p id='tail' paraPrIDRef='1'",
        ),
    ] {
        let mut bad = new.clone();
        replace(&mut bad, SECTION, from, to);
        assert!(
            gate(&old, &bad, &[flags(&[("keepWithNext", true)])]).is_err(),
            "{from}"
        );
    }
}

#[test]
fn empty_request_and_non_boolean_fields_are_refused() {
    let old = fixture(&source_para(BREAK_ALL), 1, &paragraph("p", "ABC"));
    // No flag and no alignment/lineSpacing: still "nothing to change".
    assert!(gate(&old, &old, &[flags(&[])]).is_err());
    for bad in [
        serde_json::json!({"op":"paragraph.format","entry":SECTION,"path":[0],"keepWithNext":1}),
        serde_json::json!({"op":"paragraph.format","entry":SECTION,"path":[0],"keepWithNext":"true"}),
        serde_json::json!({"op":"paragraph.format","entry":SECTION,"path":[0],"keepWithNext":true,"x":1}),
    ] {
        assert!(
            serde_json::from_value::<VerifyOperation>(bad).is_err(),
            "non-boolean or unknown field accepted"
        );
    }
}

#[test]
fn pagination_struct_is_flat_camel_case_and_defaults_to_none() {
    assert_eq!(
        Pagination::default(),
        Pagination {
            keep_with_next: None,
            keep_lines: None,
            widow_orphan: None,
            page_break_before: None,
        }
    );
    let parsed: Pagination = serde_json::from_str(
        r#"{"keepWithNext":true,"keepLines":false,"widowOrphan":true,"pageBreakBefore":false}"#,
    )
    .unwrap();
    assert_eq!(
        parsed,
        Pagination {
            keep_with_next: Some(true),
            keep_lines: Some(false),
            widow_orphan: Some(true),
            page_break_before: Some(false),
        }
    );
    assert!(serde_json::from_str::<Pagination>(r#"{"keepWithNext":1}"#).is_err());
    assert!(serde_json::from_str::<Pagination>(r#"{"unknown":true}"#).is_err());
}
