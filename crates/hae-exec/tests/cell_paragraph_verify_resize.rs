//! Independent `hae-verify` gate for `cell.setText` paragraph-count resize.
//! The correct candidate is produced by the editor, then the verifier derives
//! expected XML from the request/source alone. Forged candidates mutate the
//! result and must be rejected.
use hae_diag::{Code, EngineError, Limits};
use hae_edit::{apply, EditOp};
use hae_model::{query::Query, Document, Kind};
use hae_package::PackageState;
use hae_verify::{verify_archive, VerifyOperation};
use hae_zip::Archive;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, OnceLock};

fn python() -> Command {
    use std::ffi::{OsStr, OsString};
    use std::process::{Command, Stdio};

    struct Interpreter {
        program: OsString,
        args: &'static [&'static str],
    }
    const NO_ARGS: &[&str] = &[];
    const PY_LAUNCHER_ARGS: &[&str] = &["-3"];
    const MARKER: &str = "hae-python3-ok";
    const PROBE: &str =
        "import sys; sys.exit(1) if sys.version_info[0] != 3 else print('hae-python3-ok')";

    fn probe(program: &OsStr, args: &[&str]) -> Result<(), String> {
        let out = Command::new(program)
            .args(args)
            .args(["-I", "-X", "utf8", "-c", PROBE])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("could not be started: {e}"))?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        if out.status.success() && stdout.trim() == MARKER {
            return Ok(());
        }
        Err(format!("not Python 3 (exit {})", out.status))
    }

    fn detect() -> Result<Interpreter, String> {
        if let Some(explicit) = std::env::var_os("HAE_PYTHON") {
            return probe(&explicit, NO_ARGS).map(|()| Interpreter {
                program: explicit,
                args: NO_ARGS,
            });
        }
        let mut candidates: Vec<(&str, &'static [&'static str])> =
            vec![("python3", NO_ARGS), ("python", NO_ARGS)];
        if cfg!(windows) {
            candidates.push(("py", PY_LAUNCHER_ARGS));
        }
        for (program, args) in candidates {
            if probe(OsStr::new(program), args).is_ok() {
                return Ok(Interpreter {
                    program: program.into(),
                    args,
                });
            }
        }
        Err("Python 3 not found; set HAE_PYTHON".into())
    }

    static PYTHON: OnceLock<Result<Interpreter, String>> = OnceLock::new();
    match PYTHON.get_or_init(detect) {
        Ok(i) => {
            let mut c = Command::new(&i.program);
            c.args(i.args);
            c
        }
        Err(e) => panic!("{e}"),
    }
}

fn fixture() -> &'static [u8] {
    static FIXTURE: OnceLock<Vec<u8>> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let dir = std::env::temp_dir().join(hae_model::new_id("hae-cell-resize-verify-").unwrap());
        fs::create_dir(&dir).unwrap();
        let status = python()
            .arg("-I")
            .arg(root.join("tests/fixtures/editing/gen_cell_paragraph_resize.py"))
            .arg(&dir)
            .status()
            .unwrap();
        assert!(status.success());
        let bytes = fs::read(dir.join("cell_paragraph_resize.hwpx")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        bytes
    })
}

fn cell(d: &Document, row: u32, col: u32) -> String {
    let table = d
        .nodes
        .iter()
        .find(|n| n.kind == Kind::Table)
        .unwrap()
        .id
        .clone();
    let q = d
        .query(&Query {
            table: Some(table),
            row: Some(row),
            col: Some(col),
            ..Default::default()
        })
        .unwrap();
    q.matches[0].node_id.clone()
}

fn section(bytes: &[u8]) -> String {
    let limits = Limits::default();
    let archive = Archive::open(bytes.to_vec(), &limits).unwrap();
    String::from_utf8(
        archive
            .get("Contents/section0.xml")
            .unwrap()
            .payload()
            .to_vec(),
    )
    .unwrap()
}

fn with_section(bytes: &[u8], xml: &str) -> Vec<u8> {
    let limits = Limits::default();
    let archive = Archive::open(bytes.to_vec(), &limits).unwrap();
    let mut state = PackageState::from_archive(&archive);
    state.set("Contents/section0.xml", Arc::from(xml.as_bytes()));
    hae_zip::write(&archive, &hae_package::zip_plan(&archive, &state).unwrap()).unwrap()
}

fn correct_candidate() -> (Vec<u8>, Vec<u8>, Vec<usize>, Vec<String>) {
    let source = fixture().to_vec();
    let d = Document::open(source.clone(), &Limits::default()).unwrap();
    let c = cell(&d, 0, 0);
    let path = d.doc_of(d.node(&c).unwrap()).path(d.node(&c).unwrap().el);
    let applied = apply(
        &d,
        &[EditOp::CellSetParagraphs {
            target: c,
            paragraphs: vec!["초록".into(), "주제어".into()],
            preserve: false,
            allow_paragraph_count_change: true,
            paragraph_sources: Some(vec![7, 8]),
        }],
    )
    .unwrap();
    let candidate = applied.doc.to_hwpx().unwrap();
    (
        source,
        candidate,
        path,
        vec!["초록".into(), "주제어".into()],
    )
}

fn verify(
    source: &[u8],
    candidate: &[u8],
    path: &[usize],
    paragraphs: &[String],
    allow: bool,
    sources: Option<Vec<usize>>,
) -> Result<(), EngineError> {
    let limits = Limits::default();
    let original = Archive::open(source.to_vec(), &limits).unwrap();
    let ops = [VerifyOperation::CellSetParagraphs {
        entry: "Contents/section0.xml".into(),
        path: path.to_vec(),
        paragraphs: paragraphs.to_vec(),
        preserve: false,
        allow_paragraph_count_change: allow,
        paragraph_sources: sources,
    }];
    verify_archive(&original, candidate, &ops, &limits).map(|_| ())
}

#[test]
fn correct_resize_passes_the_independent_gate() {
    let (source, candidate, path, paragraphs) = correct_candidate();
    verify(
        &source,
        &candidate,
        &path,
        &paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap();
    assert_ne!(section(&source), section(&candidate));
}

#[test]
fn wrong_donor_style_is_rejected() {
    let (source, candidate, path, paragraphs) = correct_candidate();
    let forged = section(&candidate).replace(r#"paraPrIDRef="17""#, r#"paraPrIDRef="16""#);
    assert_ne!(forged, section(&candidate));
    let candidate = with_section(&candidate, &forged);
    let err = verify(
        &source,
        &candidate,
        &path,
        &paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap_err();
    assert_eq!(err.reason(), Some("resize_candidate_provenance"), "{err:?}");
}

#[test]
fn dropping_a_result_paragraph_is_rejected() {
    let (source, candidate, path, paragraphs) = correct_candidate();
    let xml = section(&candidate);
    let marker = r#"<hp:cellAddr rowAddr="0" colAddr="0"/>"#;
    let base = xml.find(marker).unwrap() + marker.len();
    let after_marker = &xml[base..];
    let sub_start = after_marker.find("<hp:subList>").unwrap();
    let sub_end = after_marker.find("</hp:subList>").unwrap();
    let sub = &after_marker[sub_start + "<hp:subList>".len()..sub_end];
    let last = sub.rfind("<hp:p ").unwrap();
    let drop_from = base + sub_start + "<hp:subList>".len() + last;
    let drop_to = base + sub_start + "<hp:subList>".len() + sub.len();
    let mut forged = xml.clone();
    forged.replace_range(drop_from..drop_to, "");
    let candidate = with_section(&candidate, &forged);
    let err = verify(
        &source,
        &candidate,
        &path,
        &paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap_err();
    assert_eq!(err.reason(), Some("resize_candidate_provenance"), "{err:?}");
}

#[test]
fn dropping_a_non_target_cell_paragraph_is_rejected() {
    let (source, candidate, path, paragraphs) = correct_candidate();
    let xml = section(&candidate);
    let marker = r#"<hp:cellAddr rowAddr="0" colAddr="1"/>"#;
    let base = xml.find(marker).unwrap() + marker.len();
    let after_marker = &xml[base..];
    let sub_start = after_marker.find("<hp:subList>").unwrap() + "<hp:subList>".len();
    let sub_end = after_marker.find("</hp:subList>").unwrap();
    let mut forged = xml.clone();
    forged.replace_range(base + sub_start..base + sub_end, "");
    let candidate = with_section(&candidate, &forged);
    let err = verify(
        &source,
        &candidate,
        &path,
        &paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap_err();
    assert_eq!(
        err.reason(),
        Some("resize_candidate_outside_bytes"),
        "{err:?}"
    );
}

#[test]
fn reordering_result_paragraphs_is_rejected() {
    let (source, candidate, path, paragraphs) = correct_candidate();
    let xml = section(&candidate);
    let marker = r#"<hp:cellAddr rowAddr="0" colAddr="0"/>"#;
    let base = xml.find(marker).unwrap() + marker.len();
    let after_marker = &xml[base..];
    let sub_start = after_marker.find("<hp:subList>").unwrap();
    let sub_end = after_marker.find("</hp:subList>").unwrap();
    let sub = &after_marker[sub_start + "<hp:subList>".len()..sub_end];
    let first = sub.find("<hp:p ").unwrap();
    let second = sub.rfind("<hp:p ").unwrap();
    let reordered = format!("{}{}", &sub[second..], &sub[first..second]);
    let mut forged = xml.clone();
    forged.replace_range(
        base + sub_start + "<hp:subList>".len()
            ..base + sub_start + "<hp:subList>".len() + sub.len(),
        &reordered,
    );
    let candidate = with_section(&candidate, &forged);
    let err = verify(
        &source,
        &candidate,
        &path,
        &paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap_err();
    assert_eq!(err.reason(), Some("resize_candidate_provenance"), "{err:?}");
}

#[test]
fn duplicate_native_ids_are_rejected() {
    let (source, candidate, path, paragraphs) = correct_candidate();
    let xml = section(&candidate)
        .replace(
            "<hp:p paraPrIDRef=\"17\"",
            "<hp:p id=\"dup\" paraPrIDRef=\"17\"",
        )
        .replace(
            "<hp:p paraPrIDRef=\"18\"",
            "<hp:p id=\"dup\" paraPrIDRef=\"18\"",
        );
    let candidate = with_section(&candidate, &xml);
    let err = verify(
        &source,
        &candidate,
        &path,
        &paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap_err();
    assert_eq!(err.code(), Code::VerifyFailed, "{err:?}");
    assert_eq!(
        err.reason(),
        Some("resize_candidate_duplicate_native_id"),
        "{err:?}"
    );
}

#[test]
fn table_grid_mutation_is_rejected() {
    let (source, candidate, path, paragraphs) = correct_candidate();
    let xml = section(&candidate).replace(r#"rowCnt="6""#, r#"rowCnt="5""#);
    assert_ne!(xml, section(&candidate));
    let candidate = with_section(&candidate, &xml);
    let err = verify(
        &source,
        &candidate,
        &path,
        &paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap_err();
    assert_eq!(
        err.reason(),
        Some("resize_candidate_outside_bytes"),
        "{err:?}"
    );
}

#[test]
fn empty_result_is_rejected_by_the_gate() {
    let (source, candidate, path, _paragraphs) = correct_candidate();
    let err = verify(&source, &candidate, &path, &[], true, None).unwrap_err();
    assert_eq!(err.code(), Code::VerifyFailed);
    assert!(format!("{err:?}").contains("at least one paragraph"));
}

#[test]
fn duplicate_donor_and_grow_are_accepted() {
    let source = fixture().to_vec();
    let d = Document::open(source.clone(), &Limits::default()).unwrap();
    let c = cell(&d, 0, 1);
    let path = d.doc_of(d.node(&c).unwrap()).path(d.node(&c).unwrap().el);
    let applied = apply(
        &d,
        &[EditOp::CellSetParagraphs {
            target: c,
            paragraphs: vec!["A".into(), "B".into(), "C".into()],
            preserve: false,
            allow_paragraph_count_change: true,
            paragraph_sources: None,
        }],
    )
    .unwrap();
    let candidate = applied.doc.to_hwpx().unwrap();
    verify(
        &source,
        &candidate,
        &path,
        &["A".into(), "B".into(), "C".into()],
        true,
        None,
    )
    .unwrap();
}

#[test]
fn reordered_and_duplicate_remaps_verify_directly() {
    let source = fixture().to_vec();
    for (sources, texts) in [
        (Some(vec![1usize, 0usize]), vec!["둘", "첫"]),
        (Some(vec![1usize, 1usize]), vec!["같음", "같음"]),
        (Some(vec![0usize, 1usize]), vec!["첫", "둘"]),
    ] {
        let (candidate, path, paragraphs) = candidate_from(&source, 2, 0, &texts, sources.clone());
        verify(
            &source,
            &candidate,
            &path,
            &paragraphs,
            true,
            sources.clone(),
        )
        .unwrap_or_else(|e| panic!("remap {sources:?} failed: {e:?}"));
    }
}

#[test]
fn hp10_default_prefix_xid_and_blank_donors_verify() {
    let base = section(&fixture().to_vec());
    let hp10 = base.replace(
        "http://www.hancom.co.kr/hwpml/2011/paragraph",
        "http://www.hancom.co.kr/hwpml/2016/paragraph",
    );
    let hp10_source = with_section(&fixture().to_vec(), &hp10);
    let (candidate, path, paragraphs) = candidate_from(&hp10_source, 0, 1, &["A"], None);
    verify(&hp10_source, &candidate, &path, &paragraphs, true, None).unwrap();

    let one =
        r#"<hp:p paraPrIDRef="30"><hp:run charPrIDRef="130"><hp:t>하나</hp:t></hp:run></hp:p>"#;
    let default_ns = base.replace(
        one,
        r#"<p xmlns="http://www.hancom.co.kr/hwpml/2011/paragraph" paraPrIDRef="30"><run charPrIDRef="130"><t>하나</t></run></p>"#,
    );
    let default_source = with_section(&fixture().to_vec(), &default_ns);
    let (candidate, path, paragraphs) = candidate_from(&default_source, 0, 1, &["A", "B"], None);
    verify(&default_source, &candidate, &path, &paragraphs, true, None).unwrap();

    let xid = base.replace(
        r#"<hp:p paraPrIDRef="17" id="native-p7" x:keep="p7">"#,
        r#"<hp:p paraPrIDRef="17" x:id="foreign-id" id="native-p7" x:keep="p7">"#,
    );
    let xid_source = with_section(&fixture().to_vec(), &xid);
    let (candidate, path, paragraphs) =
        candidate_from(&xid_source, 0, 0, &["초록", "주제어"], Some(vec![7, 8]));
    verify(
        &xid_source,
        &candidate,
        &path,
        &paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap();

    let blank_source = fixture().to_vec();
    for (row, col) in [(3u32, 0u32), (3, 1), (3, 2)] {
        let (candidate, path, paragraphs) =
            candidate_from(&blank_source, row, col, &["새 글"], None);
        verify(&blank_source, &candidate, &path, &paragraphs, true, None)
            .unwrap_or_else(|e| panic!("blank/zero-width donor {row},{col} failed: {e:?}"));
    }
}

#[test]
fn source_ownership_without_a_body_carrier_is_rejected_before_change() {
    let fixture_bytes = fixture().to_vec();
    let d = Document::open(fixture_bytes.clone(), &Limits::default()).unwrap();
    let table = d.nodes.iter().find(|n| n.kind == Kind::Table).unwrap();
    let table_doc = d.doc_of(table);
    let carrier = table_doc
        .ancestors(table.el)
        .find(|&i| table_doc.el(i).local == "p")
        .unwrap();
    let carrier_outer = table_doc.el(carrier).outer();
    let table_outer = table_doc.el(table.el).outer();
    let xml = section(&fixture_bytes);
    let forged = format!(
        "{}{}{}",
        &xml[..carrier_outer.start],
        &xml[table_outer.clone()],
        &xml[carrier_outer.end..]
    );
    assert_ne!(forged, xml);
    let source = with_section(&fixture_bytes, &forged);
    let d = Document::open(source.clone(), &Limits::default()).unwrap();
    let (_c, path) = cell_path(&d, 0, 0);
    let (_valid_source, changed_candidate, _p, valid_paragraphs) = correct_candidate();
    let err = verify(
        &source,
        &changed_candidate,
        &path,
        &valid_paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap_err();
    assert_eq!(err.reason(), Some("resize_source_ownership"), "{err:?}");
}

#[test]
fn nonselected_run_metadata_is_a_specific_source_reason() {
    let xml = section(&fixture().to_vec()).replace(
        r#"<hp:run charPrIDRef="200"><hp:t/></hp:run>"#,
        r#"<hp:run charPrIDRef="200" x:keep="drop"><hp:t/></hp:run>"#,
    );
    let source = with_section(&fixture().to_vec(), &xml);
    let d = Document::open(source.clone(), &Limits::default()).unwrap();
    let (_c, path) = cell_path(&d, 0, 0);
    let (_valid_source, changed_candidate, _p, valid_paragraphs) = correct_candidate();
    let err = verify(
        &source,
        &changed_candidate,
        &path,
        &valid_paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap_err();
    assert_eq!(
        err.reason(),
        Some("resize_source_nonselected_attribute"),
        "{err:?}"
    );
}

#[test]
fn candidate_cell_geometry_mutation_is_rejected_before_expected_change() {
    let source = fixture().to_vec();
    let (candidate, path, paragraphs) = candidate_from(&source, 3, 0, &["새 값"], None);
    let forged = section(&candidate).replace(r#"width="4000""#, r#"width="3999""#);
    assert_ne!(forged, section(&candidate));
    let candidate = with_section(&candidate, &forged);
    let err = verify(&source, &candidate, &path, &paragraphs, true, None).unwrap_err();
    assert_eq!(
        err.reason(),
        Some("resize_candidate_cell_geometry"),
        "{err:?}"
    );
}

#[test]
fn candidate_text_mutation_is_a_provenance_not_source_failure() {
    let (source, candidate, path, paragraphs) = correct_candidate();
    let forged = section(&candidate).replace("<hp:t>초록</hp:t>", "<hp:t>초록X</hp:t>");
    assert_ne!(forged, section(&candidate));
    let candidate = with_section(&candidate, &forged);
    let err = verify(
        &source,
        &candidate,
        &path,
        &paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap_err();
    assert_eq!(err.reason(), Some("resize_candidate_provenance"), "{err:?}");
}

fn cell_path(d: &Document, row: u32, col: u32) -> (String, Vec<usize>) {
    let c = cell(d, row, col);
    let n = d.node(&c).unwrap();
    (c, d.doc_of(n).path(n.el))
}

fn candidate_from(
    source: &[u8],
    row: u32,
    col: u32,
    paragraphs: &[&str],
    sources: Option<Vec<usize>>,
) -> (Vec<u8>, Vec<usize>, Vec<String>) {
    let d = Document::open(source.to_vec(), &Limits::default()).unwrap();
    let (c, path) = cell_path(&d, row, col);
    let values: Vec<String> = paragraphs.iter().map(|s| (*s).to_string()).collect();
    let applied = apply(
        &d,
        &[EditOp::CellSetParagraphs {
            target: c,
            paragraphs: values.clone(),
            preserve: false,
            allow_paragraph_count_change: true,
            paragraph_sources: sources,
        }],
    )
    .unwrap();
    (applied.doc.to_hwpx().unwrap(), path, values)
}

#[test]
fn forged_opaque_attribute_drop_is_rejected() {
    let (source, candidate, path, paragraphs) = correct_candidate();
    let xml = section(&candidate)
        .replace(r#" x:keep="p7""#, "")
        .replace(r#" x:r="visible""#, "");
    assert_ne!(xml, section(&candidate));
    let candidate = with_section(&candidate, &xml);
    let err = verify(
        &source,
        &candidate,
        &path,
        &paragraphs,
        true,
        Some(vec![7, 8]),
    )
    .unwrap_err();
    assert_eq!(err.code(), Code::VerifyFailed, "{err:?}");
    assert_eq!(err.reason(), Some("resize_candidate_provenance"), "{err:?}");
}

#[test]
fn unchanged_candidate_is_rejected_for_a_real_resize() {
    let (source, _candidate, path, paragraphs) = correct_candidate();
    let err = verify(&source, &source, &path, &paragraphs, true, Some(vec![7, 8])).unwrap_err();
    assert_eq!(err.reason(), Some("resize_candidate_provenance"), "{err:?}");
}

#[test]
fn source_comments_pis_cdata_direct_text_nested_p_and_encoded_tabs_are_rejected() {
    let base = section(&fixture().to_vec());
    let donor = "<hp:t>초록</hp:t>";
    let donor7 = r#"<hp:p paraPrIDRef="17" id="native-p7" x:keep="p7"><hp:run charPrIDRef="200"><hp:t/></hp:run><hp:run charPrIDRef="107" x:r="visible"><hp:t>초록</hp:t></hp:run></hp:p>"#;
    let cases = [
        base.replace(donor, "<hp:t>초록<!--edge--></hp:t>"),
        base.replace(donor, "<hp:t><!--lead-->초록</hp:t>"),
        base.replace(donor, "<hp:t><?edge?>초록</hp:t>"),
        base.replace(donor, "<hp:t><![CDATA[초록]]></hp:t>"),
        base.replace(donor, "<hp:t>초&#x9;록</hp:t>"),
        base.replace(donor, "<hp:t>초\n록</hp:t>"),
        base.replace(
            "<hp:p paraPrIDRef=\"18\" id=\"native-p8\">",
            "<hp:p paraPrIDRef=\"18\" id=\"native-p8\"><hp:t>direct</hp:t>",
        ),
        base.replace(
            "<hp:p paraPrIDRef=\"18\" id=\"native-p8\"><hp:run charPrIDRef=\"108\"><hp:t>주제어</hp:t></hp:run>",
            "<hp:p paraPrIDRef=\"18\" id=\"native-p8\"><hp:p paraPrIDRef=\"0\"><hp:run charPrIDRef=\"0\"><hp:t>n</hp:t></hp:run></hp:p>",
        ),
        base.replace(
            "<hp:run charPrIDRef=\"200\"><hp:t/></hp:run>",
            "<hp:run charPrIDRef=\"200\"><hp:t foo=\"1\"/></hp:run>",
        ),
        base.replace(
            donor7,
            r#"<hp:p paraPrIDRef="17" id="native-p7" x:keep="p7"><hp:run charPrIDRef="200"><hp:t/></hp:run><hp:run charPrIDRef="107" x:r="visible"><hp:t>초록</hp:t></hp:run><hp:t>after</hp:t></hp:p>"#,
        ),
        base.replace(donor, "<hp:t>초록</hp:t><hp:t>둘</hp:t>"),
        base.replace(
            donor7,
            r#"<hp:p paraPrIDRef="17" id="native-p7" x:keep="p7"></hp:p>"#,
        ),
        base.replace(donor, r#"<h:foreign xmlns:h="urn:foreign"/>"#),
    ];
    let (_valid_source, changed_candidate, valid_path, valid_paragraphs) = correct_candidate();
    for (i, xml) in cases.iter().enumerate() {
        assert_ne!(xml, &base, "case {i} mutation not applied");
        let source = with_section(&fixture().to_vec(), xml);
        let d = Document::open(source.clone(), &Limits::default()).unwrap();
        let (_c, path) = cell_path(&d, 0, 0);
        assert_eq!(path, valid_path, "case {i} path changed");
        // Use an actual changed candidate, not the unchanged source: the
        // failure must be the SOURCE reason, not a candidate byte mismatch.
        let err = verify(
            &source,
            &changed_candidate,
            &path,
            &valid_paragraphs,
            true,
            Some(vec![7, 8]),
        )
        .unwrap_err();
        assert_eq!(
            err.reason(),
            Some("resize_source_unsupported"),
            "case {i}: {err:?}"
        );
    }
}

#[test]
fn self_closing_run_and_empty_result_string_verify() {
    let base = section(&fixture().to_vec());
    let xml = base.replace(
        "<hp:p paraPrIDRef=\"30\"><hp:run charPrIDRef=\"130\"><hp:t>하나</hp:t></hp:run></hp:p>",
        "<hp:p paraPrIDRef=\"30\"><hp:run charPrIDRef=\"130\"/></hp:p>",
    );
    let source = with_section(&fixture().to_vec(), &xml);
    let (candidate, path, paragraphs) = candidate_from(&source, 0, 1, &["A"], None);
    verify(&source, &candidate, &path, &paragraphs, true, None).unwrap();

    let (source, _candidate, _path, _paragraphs) = correct_candidate();
    let (candidate, path, paragraphs) = candidate_from(&source, 0, 1, &[""], None);
    verify(&source, &candidate, &path, &paragraphs, true, None).unwrap();
}
