//! Independent, source-preserving save gate (design §4, §6, §10, §11).
//!
//! Capture [`VerifyOperation`] from the input requests before editing. Pass
//! the pre-edit package and the bytes of the temporary output to
//! [`verify_candidate`]. This crate never consumes model/editor outcomes,
//! expectedText, or editor-generated allowed-change lists. It derives text
//! splices, style clones, cache removals and preview changes independently and
//! requires exact payload equality everywhere else. Opaque data thus retains
//! both its original spelling and payload hash, including inside cloned styles.
//!
//! [`verify_archive`] additionally enforces entry methods and raw compressed
//! bytes/local headers for unchanged entries. Use that entry point whenever
//! the pre-edit archive is available. Neither function publishes a file.
//!
//! Bounded support: text ranges may span plain hp:t text, references and runs;
//! touched CDATA, comments/PIs, controls, unknown hp:t attributes and ambiguous
//! cell structures fail closed. Empty cells require one paragraph and a first
//! run. Styles must have unique numeric IDs and existing requested fields;
//! cloning preserves every other byte and reuses a byte-identical definition
//! when available. Image replacement requires a simple picture with one
//! hc:img; clipping/effects and repeated replacement of the same picture in a
//! batch are unsupported. New media may use arbitrary fresh manifest IDs and
//! safe BinData names; only a single validated item token may be appended.
//! Image decoding (including compressed pixel validity and PNG CRCs) is the
//! caller's input-validation responsibility; the gate checks bounded static
//! PNG/JPEG structure, dimensions, and the exact frozen request bytes.
//!
//! Known UTF-8 Preview/PrvText.txt: uniquely occurring old paragraph text is
//! replaced in request order (tabs/newlines become spaces). Ambiguous, empty
//! or non-UTF-8 previews stay unchanged and are reported stale. No other
//! preview entry may change. Thumbnails remain byte-identical and are stale
//! after a material edit. PrvText is not regenerated from a full-document
//! extraction, since its producer's serialization is not known.
mod cell_resize;
mod cell_span;
mod char_format;
mod contract;
mod create;
mod created;
mod equation;
mod equation_insert;
mod fields;
mod fit;
mod form_fill;
mod format;
mod image;
mod image_insert;
mod narrow;
mod object_structure;
mod paragraph_structure;
mod section;
mod style_resources;
mod table;
mod table_insert;
mod table_structure;
mod text;

pub use contract::{
    Alignment, CellFormat, CellMargin, CharProps, CharScript, ControlsPlacement, CreateSpec,
    EquationProps, FitMode, LineSpacing, LineSpacingKind, Margins, MergeContent, PageNumbering,
    PageSettings, ParagraphMargins, TableStyle, TextInsertAt, TextPlacement, VerifyOperation,
    VerifyReport, VerifyScope, VerticalAlign, Visibility,
};
pub use created::{CreatedSelector, CreatedTarget};
pub use format::Pagination;
use hae_diag::{Budget, Code, EngineError, Limits, Result, Stage};
use hae_package::{PackageInfo, PackageState, XmlMap, NS_HC, NS_HH, NS_HP, NS_HP10, NS_HS};
use hae_xml::{Element, ParseOptions, XmlDoc};
use hae_zip::Archive;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

type Splice = (Range<usize>, Vec<u8>);
fn carrier(doc: &XmlDoc, i: usize) -> bool {
    hp(doc.el(i), "run") || hp(doc.el(i), "t")
}
fn logical_children(doc: &XmlDoc, i: usize) -> Vec<usize> {
    doc.el(i)
        .children
        .iter()
        .flat_map(|&c| {
            if carrier(doc, c) {
                logical_children(doc, c)
            } else if hp(doc.el(i), "t") && hp(doc.el(c), "tab") {
                // A tab is text; typing one must not move later objects.
                Vec::new()
            } else {
                vec![c]
            }
        })
        .collect()
}
/// Logical children of `i` that come before element `stop`.
fn logical_children_before(doc: &XmlDoc, i: usize, stop: usize) -> usize {
    let text = hp(doc.el(i), "t");
    let before = doc.el(i).children.iter().copied().take_while(|&c| c < stop);
    before
        .map(|c| match carrier(doc, c) {
            true => logical_children_before(doc, c, stop),
            false => usize::from(!(text && hp(doc.el(c), "tab"))),
        })
        .sum()
}
fn stable_path(doc: &XmlDoc, mut i: usize) -> Vec<usize> {
    let mut result = Vec::new();
    while let Some(mut parent) = doc.el(i).parent {
        while carrier(doc, parent) {
            parent = doc.el(parent).parent.unwrap();
        }
        result.push(logical_children_before(doc, parent, i));
        i = parent;
    }
    result.reverse();
    result
}
fn stable_at(doc: &XmlDoc, path: &[usize]) -> Result<usize> {
    path.iter().try_fold(doc.root(), |i, &n| {
        logical_children(doc, i)
            .get(n)
            .copied()
            .ok_or_else(|| fail("stable target path missing"))
    })
}
type Anchors = BTreeMap<String, (usize, BTreeSet<Vec<usize>>)>;

/// A path remapping made by an earlier structure step of this request list.
pub(crate) enum PathRemap {
    Table(table_structure::Remap),
    Paragraphs(paragraph_structure::Remap),
    Objects(object_structure::Remap),
}
impl PathRemap {
    fn map(&self, path: &[usize]) -> Option<Vec<usize>> {
        match self {
            Self::Table(r) => r.map(path),
            Self::Paragraphs(r) => r.map(path),
            Self::Objects(r) => r.map(path),
        }
    }
}
/// Path remappings made by earlier structure steps of this request list.
pub(crate) type Remaps = Vec<(String, PathRemap)>;
/// Current stable path of an element whose path was `path` before `remaps`.
pub(crate) fn follow(
    remaps: &[(String, PathRemap)],
    entry: &str,
    mut path: Vec<usize>,
) -> Result<Vec<usize>> {
    for (e, remap) in remaps {
        if e == entry {
            path = remap
                .map(&path)
                .ok_or_else(|| fail("target was removed by an earlier structure change"))?;
        }
    }
    Ok(path)
}
/// Current stable path of the element field `field` of request `i` addresses.
/// A plain address names the pre-request element, a created one the element
/// this gate derived; earlier structure steps may have moved or removed both.
fn current_path(
    requests: &created::Requests,
    i: usize,
    field: usize,
    xml: &XmlMap,
    remaps: &Remaps,
    entry: &str,
    path: &[usize],
) -> Result<Vec<usize>> {
    if let Some(created) = requests.created(i, field) {
        return requests.path(created, remaps);
    }
    let source = xml.get(entry).ok_or_else(|| fail("missing source XML"))?;
    follow(remaps, entry, stable_path(source, at(source, path)?))
}

pub(crate) fn fail(message: impl Into<String>) -> EngineError {
    EngineError::new(Code::VerifyFailed, Stage::Save, message)
}
pub(crate) fn unsupported(message: impl Into<String>) -> EngineError {
    fail(message).with_reason("unsupported_verification")
}
pub(crate) fn hp(e: &Element, name: &str) -> bool {
    e.local == name && matches!(e.ns.as_deref(), Some(NS_HP) | Some(NS_HP10))
}
pub(crate) fn at(doc: &XmlDoc, path: &[usize]) -> Result<usize> {
    let mut i = doc.root();
    for &n in path {
        i = *doc
            .el(i)
            .children
            .get(n)
            .ok_or_else(|| fail("target structural path does not exist"))?;
    }
    Ok(i)
}
pub(crate) fn attr<'a>(doc: &'a XmlDoc, i: usize, name: &str) -> Result<&'a hae_xml::Attr> {
    doc.el(i)
        .attr(name)
        .ok_or_else(|| unsupported(format!("{} lacks {name}", doc.el(i).qname)))
}
pub(crate) fn parse(state: &PackageState, entry: &str, limits: &Limits) -> Result<XmlDoc> {
    XmlDoc::parse_with(
        state
            .get(entry)
            .ok_or_else(|| fail(format!("missing entry {entry}")))?
            .clone(),
        ParseOptions {
            max_depth: limits.max_xml_depth as usize,
        },
    )
}
// This assembler is deliberately local: no editor/model splice planner is used.
pub(crate) fn patched(bytes: &[u8], mut cuts: Vec<Splice>) -> Result<Vec<u8>> {
    cuts.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = Vec::new();
    let mut pos = 0;
    for (r, rep) in cuts {
        if r.start < pos || r.start > r.end || r.end > bytes.len() {
            return Err(fail(
                "overlapping or invalid independently calculated changes",
            ));
        }
        out.extend_from_slice(&bytes[pos..r.start]);
        out.extend(rep);
        pos = r.end;
    }
    out.extend_from_slice(&bytes[pos..]);
    Ok(out)
}
pub(crate) fn change(
    state: &mut PackageState,
    entry: &str,
    doc: &XmlDoc,
    cuts: Vec<Splice>,
) -> Result<()> {
    let bytes = patched(doc.bytes(), cuts)?;
    if !state.set(entry, Arc::from(bytes)) {
        return Err(fail("missing changed entry"));
    }
    Ok(())
}

/// Re-open the temporary candidate and independently derive allowed changes.
/// `original` must be the trusted PRE-EDIT state, not the edited state.
/// For a batch, ranges refer to the independently derived pre-step text.
/// The gate checks cumulative original-payload + candidate inflate bytes.
pub fn verify_candidate(
    original: &PackageState,
    candidate_bytes: &[u8],
    requests: &[VerifyOperation],
    limits: &Limits,
) -> Result<VerifyReport> {
    verify_inner(original, candidate_bytes, requests, limits).map_err(|e| {
        if e.code() == Code::VerifyFailed {
            e
        } else {
            fail(format!("candidate or request rejected: {e}"))
                .with_reason(e.reason().unwrap_or("invalid_candidate"))
        }
    })
}

/// Verify a brand-new document built for `spec` (`document.create`).
///
/// There is no pre-edit package: [`create::check`] derives every expected entry
/// from the request and requires exact payload equality, a STORED `mimetype`
/// first entry, the expected entry order and an analyzable package graph.
pub fn verify_created(bytes: &[u8], spec: &CreateSpec, limits: &Limits) -> Result<VerifyReport> {
    create::check(bytes, spec, limits)
}

/// As [`verify_candidate`], with the ZIP preservation contract as well.
pub fn verify_archive(
    original: &Archive,
    candidate_bytes: &[u8],
    requests: &[VerifyOperation],
    limits: &Limits,
) -> Result<VerifyReport> {
    let state = PackageState::from_archive(original);
    let report = verify_candidate(&state, candidate_bytes, requests, limits)?;
    let candidate =
        Archive::open(candidate_bytes.to_vec(), limits).map_err(|e| fail(e.to_string()))?;
    for old in original.entries() {
        let new = candidate
            .get(&old.name)
            .ok_or_else(|| fail("original ZIP entry deleted"))?;
        if old.method != new.method {
            return Err(fail(format!("ZIP method changed: {}", old.name)));
        }
        if old.payload() == new.payload()
            && (original.raw_data(&old.name) != candidate.raw_data(&old.name)
                || original.raw_local_header(&old.name) != candidate.raw_local_header(&old.name))
        {
            return Err(fail(format!(
                "unchanged ZIP entry was re-encoded: {}",
                old.name
            )));
        }
    }
    Ok(report)
}

fn verify_inner(
    original: &PackageState,
    bytes: &[u8],
    requests: &[VerifyOperation],
    limits: &Limits,
) -> Result<VerifyReport> {
    if original.entries.len() as u64 > limits.max_entries
        || original.total_bytes() > limits.max_session_memory
    {
        return Err(fail("original state exceeds resource limits"));
    }
    let mut names = BTreeSet::new();
    for e in &original.entries {
        if !names.insert(e.name.to_lowercase()) {
            return Err(fail("duplicate original entry"));
        }
    }
    let mut budget = Budget::new(limits.max_inflate_total);
    budget.try_reserve(original.total_bytes(), "original package payloads")?;
    let archive = Archive::open_with_budget(bytes.to_vec(), limits, &mut budget)?;
    let candidate = PackageState::from_archive(&archive);
    let (info, xml) = hae_package::analyze(original, true, limits)?;
    let (candidate_info, candidate_xml) = hae_package::analyze(
        &candidate,
        archive.entries().first().is_some_and(|e| e.is_stored()),
        limits,
    )?;
    if !requests.is_empty() {
        permissions(&info, &xml)?;
    }
    let mut expected = original.clone();
    // Re-derived whenever an earlier step of the batch added a definition.
    let mut header_doc: Option<XmlDoc> = None;
    let mut header_bytes: Option<Arc<[u8]>> = None;
    let mut anchors = Anchors::new();
    let mut preview = Vec::new();
    let mut material = false;
    let mut remaps = Remaps::new();
    // Body text appeared or vanished without a PrvText line that could be
    // edited in place: PrvText is reported stale.
    let mut untracked_text = false;
    let mut requests = created::Requests::new(requests)?;
    // First preview pair of a step that edits a created element. Its old text
    // never had a PrvText line; an equal line belongs to another paragraph.
    let mut created_preview: Option<usize> = None;
    for op_index in 0..requests.len() {
        let op = requests.op(op_index);
        if let Some(from) = created_preview.take() {
            untracked_text |= preview
                .drain(from..)
                .any(|(old, new): (String, String)| old != new);
        }
        if requests.on_created(op_index) {
            created_preview = Some(preview.len());
        }
        if let Some(h) = info.header.as_ref() {
            let current = expected.get(h);
            if header_doc.is_none() || current != header_bytes.as_ref() {
                header_doc = Some(parse(&expected, h, limits)?);
                header_bytes = expected.get(h).cloned();
            }
        }
        if let VerifyOperation::ParagraphSetStyle { targets, style_id } = op {
            if targets.is_empty() {
                return Err(fail("empty style targets"));
            }
            for (field, t) in targets.iter().enumerate() {
                let entry = requests.entry(op_index, field, &t.entry);
                if !info.sections.iter().any(|s| s == entry) {
                    return Err(fail("style target not in a section"));
                }
                let doc = parse(&expected, entry, limits)?;
                let path = current_path(&requests, op_index, field, &xml, &remaps, entry, &t.path)?;
                let p = stable_at(&doc, &path)?;
                check_opaque_refs(&xml, entry, &doc, p)?;
                if narrow::style(&mut expected, &info, entry, &doc, p, *style_id, limits)? {
                    anchor(&mut anchors, entry, &doc, p)?;
                    material = true;
                }
            }
            if expected.total_bytes() > limits.max_session_memory {
                return Err(fail("derived package exceeds memory limit"));
            }
            continue;
        }
        if let VerifyOperation::TextReplaceAll {
            find,
            replacement,
            scope,
            max_matches,
        } = op
        {
            let sections: Vec<String> = match scope {
                Some(s) => vec![requests.entry(op_index, 0, &s.entry).to_string()],
                None => info.sections.clone(),
            };
            let mut total = 0usize;
            for entry in sections {
                if !info.sections.contains(&entry) {
                    return Err(unsupported("targets must belong to a spine section"));
                }
                let doc = parse(&expected, &entry, limits)?;
                let scope_el = match scope {
                    Some(s) => {
                        let path =
                            current_path(&requests, op_index, 0, &xml, &remaps, &entry, &s.path)?;
                        Some(stable_at(&doc, &path)?)
                    }
                    None => None,
                };
                for (para, old, new) in text::replace_all(
                    &mut expected,
                    &entry,
                    &doc,
                    scope_el,
                    find,
                    replacement,
                    *max_matches,
                    &mut total,
                )? {
                    anchor(&mut anchors, &entry, &doc, para)?;
                    preview.push((old, new));
                    material = true;
                }
            }
            if expected.total_bytes() > limits.max_session_memory {
                return Err(fail("derived package exceeds memory limit"));
            }
            continue;
        }
        if let VerifyOperation::FormFill {
            values,
            scope,
            strict,
        } = op
        {
            let scope = match scope {
                Some(s) => {
                    let entry = requests.entry(op_index, 0, &s.entry);
                    let path = current_path(&requests, op_index, 0, &xml, &remaps, entry, &s.path)?;
                    Some((entry.to_string(), path))
                }
                None => None,
            };
            if form_fill::check(
                &mut expected,
                &info,
                values,
                &scope,
                *strict,
                limits,
                &mut anchors,
                &mut preview,
            )? {
                material = true;
            }
            continue;
        }
        let (entry, path) = op.target();
        let entry = requests.entry(op_index, 0, entry);
        if !info.sections.iter().any(|s| s == entry) {
            return Err(unsupported("targets must belong to a spine section"));
        }
        let doc = parse(&expected, entry, limits)?;
        let current = current_path(&requests, op_index, 0, &xml, &remaps, entry, path)?;
        let target = stable_at(&doc, &current)?;
        // Header requests name a section for lookup, not as the edited subtree.
        // Check only the independently selected paragraph below.
        if !matches!(op, VerifyOperation::HeaderSetText { .. }) {
            check_opaque_refs(&xml, entry, &doc, target)?;
        }
        match op {
            VerifyOperation::TableSetColumnWidths { .. }
            | VerifyOperation::TableSetRowHeights { .. }
            | VerifyOperation::CellSetFormat { .. }
            | VerifyOperation::CellSetSize { .. } => {
                if let Some(table) =
                    table::check(&mut expected, &info, entry, &doc, target, op, limits)?
                {
                    check_opaque_refs(&xml, entry, &doc, table)?;
                    for p in doc.descendants(table).filter(|&i| hp(doc.el(i), "p")) {
                        anchor(&mut anchors, entry, &doc, p)?;
                    }
                    let carrier = doc
                        .ancestors(table)
                        .find(|&i| hp(doc.el(i), "p"))
                        .ok_or_else(|| unsupported("table has no paragraph carrier"))?;
                    anchor(&mut anchors, entry, &doc, carrier)?;
                }
            }
            VerifyOperation::TableInsertRow { .. }
            | VerifyOperation::TableDeleteRow { .. }
            | VerifyOperation::TableInsertColumn { .. }
            | VerifyOperation::TableDeleteColumn { .. }
            | VerifyOperation::CellMerge { .. }
            | VerifyOperation::CellSplit { .. } => {
                let outcome = if matches!(
                    op,
                    VerifyOperation::CellMerge { .. } | VerifyOperation::CellSplit { .. }
                ) {
                    let changed = (doc.ancestors(target).find(|&i| hp(doc.el(i), "tbl")))
                        .filter(|_| hp(doc.el(target), "tc"))
                        .unwrap_or(target);
                    check_opaque_refs(&xml, entry, &doc, changed)?;
                    cell_span::check(&mut expected, &info, entry, &doc, target, op, limits)?
                } else {
                    table_structure::check(&mut expected, entry, &doc, target, op)?
                };
                // Paragraph paths below the table are void after the change;
                // every paragraph of the table is re-anchored in the new tree.
                if let Some(slot) = anchors.get_mut(entry) {
                    let t = outcome.table.len();
                    slot.1
                        .retain(|p| !(p.len() > t && p[..t] == outcome.table[..]));
                }
                let new_doc = parse(&expected, entry, limits)?;
                let new_table = stable_at(&new_doc, &outcome.table)?;
                let carrier = new_doc
                    .ancestors(new_table)
                    .find(|&i| hp(new_doc.el(i), "p"))
                    .ok_or_else(|| unsupported("table has no paragraph carrier"))?;
                anchor(&mut anchors, entry, &new_doc, carrier)?;
                for p in new_doc
                    .descendants(new_table)
                    .filter(|&i| hp(new_doc.el(i), "p"))
                {
                    anchor(&mut anchors, entry, &new_doc, p)?;
                }
                untracked_text |= outcome.text_deleted;
                remaps.push((entry.to_string(), PathRemap::Table(outcome.remap)));
                material = true;
            }
            VerifyOperation::ParagraphInsert { .. } | VerifyOperation::ParagraphDelete { .. } => {
                // The lending paragraph is followed through earlier steps of
                // the batch exactly like a target.
                let lender = match op {
                    VerifyOperation::ParagraphInsert {
                        format_from: Some(s),
                        ..
                    } => {
                        let from = requests.entry(op_index, 1, &s.entry);
                        if !info.sections.iter().any(|e| e == from) {
                            return Err(fail("format source not in a section"));
                        }
                        let source = parse(&expected, from, limits)?;
                        let path =
                            current_path(&requests, op_index, 1, &xml, &remaps, from, &s.path)?;
                        let p = stable_at(&source, &path)?;
                        Some((source, p))
                    }
                    _ => None,
                };
                let outcome = paragraph_structure::check(
                    &mut expected,
                    entry,
                    &doc,
                    header_doc.as_ref(),
                    target,
                    lender.as_ref().map(|(doc, p)| (doc, *p)),
                    op,
                    &info,
                    limits,
                )?;
                match &outcome.inside_table {
                    None => {
                        // The paragraph flow of this section changed: the cache
                        // of every top-level paragraph from the target's
                        // ordinal to the section end is removed (design §5.4).
                        anchor(&mut anchors, entry, &doc, target)?;
                        remap_anchors(&mut anchors, entry, |p| outcome.remap.map(p));
                    }
                    Some(table) => {
                        let after = parse(&expected, entry, limits)?;
                        reanchor_table(&mut anchors, entry, &after, table)?;
                    }
                }
                untracked_text |= outcome.text_changed;
                remaps.push((entry.to_string(), PathRemap::Paragraphs(outcome.remap)));
                if let (true, Some(first)) = (requests.wanted(op_index), &outcome.first_new) {
                    let after = parse(&expected, entry, limits)?;
                    requests.record(op_index, &after, first, &remaps)?;
                }
                material = true;
            }
            VerifyOperation::TableInsert { .. }
            | VerifyOperation::TableDelete { .. }
            | VerifyOperation::ImageInsert { .. }
            | VerifyOperation::EquationInsert { .. } => {
                let outcome =
                    object_structure::check(&mut expected, entry, &doc, target, op, &info, limits)?;
                match &outcome.inside_table {
                    None => {
                        anchor(&mut anchors, entry, &doc, outcome.anchor_el)?;
                        remap_anchors(&mut anchors, entry, |p| outcome.remap.map(p));
                    }
                    Some(table) => {
                        let after = parse(&expected, entry, limits)?;
                        reanchor_table(&mut anchors, entry, &after, table)?;
                    }
                }
                untracked_text |= outcome.text_changed;
                remaps.push((entry.to_string(), PathRemap::Objects(outcome.remap)));
                if let (true, Some(first)) = (requests.wanted(op_index), &outcome.holder) {
                    let after = parse(&expected, entry, limits)?;
                    requests.record(op_index, &after, first, &remaps)?;
                }
                material = true;
            }
            VerifyOperation::EquationSetScript { script, .. } => {
                if equation::check(&mut expected, entry, &doc, target, Some(script), None)? {
                    let para = doc
                        .ancestors(target)
                        .find(|&i| hp(doc.el(i), "p"))
                        .ok_or_else(|| unsupported("equation lacks paragraph"))?;
                    let source = doc
                        .el(target)
                        .children
                        .iter()
                        .copied()
                        .find(|&i| hp(doc.el(i), "script"))
                        .ok_or_else(|| unsupported("equation lacks script"))?;
                    let old: String = doc
                        .el(source)
                        .items
                        .iter()
                        .filter_map(hae_xml::Item::text)
                        .collect();
                    preview.push((old, script.clone()));
                    anchor(&mut anchors, entry, &doc, para)?;
                    material = true;
                }
            }
            VerifyOperation::EquationSetProperties { props, .. } => {
                if equation::check(&mut expected, entry, &doc, target, None, Some(props))? {
                    let para = doc
                        .ancestors(target)
                        .find(|&i| hp(doc.el(i), "p"))
                        .ok_or_else(|| unsupported("equation lacks paragraph"))?;
                    anchor(&mut anchors, entry, &doc, para)?;
                    material = true;
                }
            }
            VerifyOperation::ParagraphSetStyle { .. } => unreachable!("handled above"),
            VerifyOperation::OnCreated { .. } => {
                return Err(unsupported("nested created-element request"));
            }
            VerifyOperation::HeaderSetText {
                kind,
                paragraph_index,
                text,
                ..
            } => {
                let p = narrow::header(&doc, target, kind, *paragraph_index)?;
                check_opaque_refs(&xml, entry, &doc, p)?;
                let len = text::paragraph_len(&doc, p);
                if len != 0 || !text.is_empty() {
                    if let Some(pair) = text::replace(
                        &mut expected,
                        &doc,
                        text::ReplaceRequest {
                            entry,
                            p,
                            range: Some(0..len),
                            replacement: text,
                            preserve: false,
                            insert_at: None,
                            controls_placement: ControlsPlacement::AfterText,
                            tabs: text::TabPolicy::Refused,
                            header: None,
                        },
                    )? {
                        anchor(&mut anchors, entry, &doc, p)?;
                        preview.push(pair);
                        material = true;
                    }
                }
            }
            VerifyOperation::ImageFit { mode, .. } => {
                let (step_info, _) = hae_package::analyze(&expected, true, limits)?;
                if fit::check(
                    &mut expected,
                    &step_info,
                    entry,
                    &doc,
                    target,
                    *mode,
                    limits,
                )? {
                    let para = doc
                        .ancestors(target)
                        .find(|&p| hp(doc.el(p), "p"))
                        .ok_or_else(|| fail("picture lacks containing paragraph"))?;
                    anchor(&mut anchors, entry, &doc, para)?;
                    material = true;
                }
            }
            VerifyOperation::SectionSetPage { .. }
            | VerifyOperation::SectionSetPageNumbering { .. }
            | VerifyOperation::SectionSetVisibility { .. } => {
                if section::check(&mut expected, entry, &doc, target, op)? {
                    let nested: BTreeSet<_> = doc
                        .iter()
                        .filter(|(_, e)| hp(e, "p") && e.parent != Some(doc.root()))
                        .map(|(i, _)| stable_path(&doc, i))
                        .collect();
                    let slot = anchors.entry(entry.into()).or_insert((0, BTreeSet::new()));
                    slot.0 = 0;
                    slot.1.extend(nested);
                    material = true;
                }
            }
            VerifyOperation::FieldSetText {
                text,
                name,
                fieldid,
                occurrence,
                ..
            } => {
                if let Some((old, new)) = fields::set_text(
                    &mut expected,
                    entry,
                    &doc,
                    target,
                    text,
                    name.as_deref(),
                    fieldid.as_deref(),
                    *occurrence,
                )? {
                    anchor(&mut anchors, entry, &doc, target)?;
                    preview.push((old, new));
                    material = true;
                }
            }
            VerifyOperation::TextFormat {
                range,
                props,
                preserve,
                ..
            } => {
                if !hp(doc.el(target), "p") {
                    return Err(fail("text.format target is not paragraph"));
                }
                if char_format::check(
                    &mut expected,
                    &info,
                    entry,
                    &doc,
                    target,
                    range.clone(),
                    props,
                    *preserve,
                    limits,
                )? {
                    anchor(&mut anchors, entry, &doc, target)?;
                    material = true;
                }
            }
            VerifyOperation::TextReplace {
                range,
                replacement,
                preserve,
                insert_at,
                controls_placement,
                ..
            } => {
                if !hp(doc.el(target), "p") {
                    return Err(fail("text target is not a paragraph"));
                }
                if let Some((old, new)) = text::replace(
                    &mut expected,
                    &doc,
                    text::ReplaceRequest {
                        entry,
                        p: target,
                        range: range.clone(),
                        replacement,
                        preserve: *preserve,
                        insert_at: *insert_at,
                        controls_placement: *controls_placement,
                        tabs: text::TabPolicy::Allowed,
                        header: header_doc.as_ref(),
                    },
                )? {
                    anchor(&mut anchors, entry, &doc, target)?;
                    preview.push((old, new));
                    material = true;
                }
            }
            VerifyOperation::TextReplaceAll { .. } => unreachable!("handled before target lookup"),
            VerifyOperation::FormFill { .. } => unreachable!("handled before target lookup"),
            VerifyOperation::CellSetText { .. } | VerifyOperation::CellSetParagraphs { .. } => {
                let (text, paragraphs, preserve, allow_count_change, sources) = match op {
                    VerifyOperation::CellSetText { text, preserve, .. } => {
                        (Some(text.as_str()), None, *preserve, false, None)
                    }
                    VerifyOperation::CellSetParagraphs {
                        paragraphs,
                        preserve,
                        allow_paragraph_count_change,
                        paragraph_sources,
                        ..
                    } => (
                        None,
                        Some(paragraphs.as_slice()),
                        *preserve,
                        *allow_paragraph_count_change,
                        paragraph_sources.as_deref(),
                    ),
                    _ => unreachable!(),
                };
                let later = || op_index + 1..requests.len();
                let later_touches_entry = later().any(|i| requests.touches(i, entry));
                // Text-only later steps preserve the resized paragraphs'
                // p/run provenance, so the structural candidate check remains
                // valid. A later step that may change a paragraph/run start
                // tag or cell geometry makes the pre-step candidate check
                // ambiguous; the final exact package comparison and that
                // step's own derivation remain the witness.
                let later_text_only = later().all(|i| {
                    !requests.touches(i, entry)
                        || matches!(
                            requests.op(i),
                            // text.replace is excluded: it can add an hp:t
                            // before the table and shift the cell's raw path.
                            VerifyOperation::TextReplaceAll { .. }
                                | VerifyOperation::CellSetText { .. }
                                | VerifyOperation::FormFill { .. }
                        )
                });
                let candidate_mode = if !allow_count_change {
                    crate::cell_resize::CandidateMode::Skip
                } else if !later_touches_entry {
                    crate::cell_resize::CandidateMode::Strict
                } else if later_text_only {
                    crate::cell_resize::CandidateMode::Structural
                } else {
                    crate::cell_resize::CandidateMode::Skip
                };
                let candidate_doc = candidate_xml.get(entry).map(|d| d.as_ref());
                let crate::text::CellOutcome {
                    changes,
                    resized,
                    text_changed,
                    table,
                    remap,
                } = text::cell(
                    &mut expected,
                    entry,
                    &doc,
                    target,
                    text,
                    paragraphs,
                    preserve,
                    allow_count_change,
                    sources,
                    candidate_doc,
                    candidate_mode,
                )?;
                if resized {
                    let table = table.ok_or_else(|| fail("cell resize has no enclosing table"))?;
                    if let Some(slot) = anchors.get_mut(entry) {
                        let n = table.len();
                        slot.1.retain(|p| !(p.len() > n && p[..n] == table[..]));
                    }
                    let new_doc = parse(&expected, entry, limits)?;
                    let new_table = stable_at(&new_doc, &table)?;
                    let carrier = new_doc
                        .ancestors(new_table)
                        .find(|&i| hp(new_doc.el(i), "p"))
                        .ok_or_else(|| unsupported("table has no paragraph carrier"))?;
                    anchor(&mut anchors, entry, &new_doc, carrier)?;
                    for p in new_doc
                        .descendants(new_table)
                        .filter(|&i| hp(new_doc.el(i), "p"))
                    {
                        anchor(&mut anchors, entry, &new_doc, p)?;
                    }
                    untracked_text |= text_changed;
                    if let Some(remap) = remap {
                        remaps.push((entry.to_string(), PathRemap::Paragraphs(remap)));
                    }
                    material = true;
                }
                for (para, changed) in changes {
                    if let Some(pair) = changed {
                        anchor(&mut anchors, entry, &doc, para)?;
                        preview.push(pair);
                        material = true;
                    }
                }
            }
            VerifyOperation::ParagraphFormat {
                alignment,
                line_spacing,
                keep_with_next,
                keep_lines,
                widow_orphan,
                page_break_before,
                margins,
                ..
            } => {
                if !hp(doc.el(target), "p") {
                    return Err(fail("format target is not a paragraph"));
                }
                if format::check(
                    &mut expected,
                    &info,
                    entry,
                    &doc,
                    target,
                    format::Wanted {
                        alignment: *alignment,
                        line_spacing: *line_spacing,
                        pagination: Pagination {
                            keep_with_next: *keep_with_next,
                            keep_lines: *keep_lines,
                            widow_orphan: *widow_orphan,
                            page_break_before: *page_break_before,
                        },
                        margins: *margins,
                    },
                    limits,
                )? {
                    anchor(&mut anchors, entry, &doc, target)?;
                    material = true;
                }
            }
            VerifyOperation::ImageReplace { bytes, .. } => {
                let (step_info, _) = hae_package::analyze(&expected, true, limits)?;
                material |= image::check(
                    &mut expected,
                    &step_info,
                    &candidate,
                    &candidate_info,
                    &candidate_xml,
                    entry,
                    &doc,
                    target,
                    bytes,
                    limits,
                )?;
            }
        }
        if expected.total_bytes() > limits.max_session_memory {
            return Err(fail("derived package exceeds memory limit"));
        }
    }
    if let Some(from) = created_preview {
        untracked_text |= preview.drain(from..).any(|(old, new)| old != new);
    }
    let mut report = VerifyReport::default();
    for (entry, (from, nested)) in anchors {
        let doc = parse(&expected, &entry, limits)?;
        let mut cuts = Vec::new();
        for (ord, &p) in doc.el(doc.root()).children.iter().enumerate() {
            if ord >= from && hp(doc.el(p), "p") {
                cache_cuts(&doc, p, &mut cuts);
            }
        }
        for path in nested {
            cache_cuts(&doc, stable_at(&doc, &path)?, &mut cuts);
        }
        cuts.sort_by_key(|(r, _)| r.start);
        cuts.dedup_by(|a, b| a.0 == b.0);
        report.cache_removals.insert(entry.clone(), cuts.len());
        change(&mut expected, &entry, &doc, cuts)?;
    }
    if let Some(name) = &info.prv_text {
        let payload = original.get(name).ok_or_else(|| fail("missing PrvText"))?;
        match std::str::from_utf8(payload) {
            Ok(s) => {
                let mut updated = s.to_string();
                for (old, new) in preview {
                    let old = old.replace(['\t', '\n'], " ");
                    let new = new.replace(['\t', '\n'], " ");
                    if old == new {
                        continue;
                    }
                    if !old.trim().is_empty() && updated.matches(&old).count() == 1 {
                        updated = updated.replacen(&old, &new, 1);
                    } else {
                        report.prv_text_stale = true;
                    }
                }
                expected.set(name, Arc::from(updated.into_bytes()));
                report.prv_text_stale |= untracked_text;
            }
            Err(_) => report.prv_text_stale = material,
        }
    }
    report.thumbnail_stale = material && info.prv_image.is_some();
    if candidate.entries.len() != expected.entries.len() {
        return Err(fail("candidate has missing or unrequested entries"));
    }
    for (want, got) in expected.entries.iter().zip(&candidate.entries) {
        if want.name != got.name {
            return Err(fail("entry order/name changed outside request"));
        }
        if want.payload != got.payload {
            return Err(fail(format!("unrequested or missing change in {}",want.name)).with_reason("candidate_bytes_mismatch").with_detail(serde_json::json!({"entry":want.name,"expectedSha256":hae_package::sha256_hex(&want.payload),"candidateSha256":hae_package::sha256_hex(&got.payload)})));
        }
        if original.get(&want.name) != Some(&got.payload) {
            report.changed_entries.push(want.name.clone());
        }
    }
    // Relations were parsed independently before comparison; exact expected
    // bytes also constrain all original opaque nodes and media references.
    validate_refs(&info, &xml)?;
    validate_refs(&candidate_info, &candidate_xml)?;
    Ok(report)
}
fn cache_cuts(doc: &XmlDoc, p: usize, cuts: &mut Vec<Splice>) {
    for &c in &doc.el(p).children {
        if hp(doc.el(c), "linesegarray") {
            cuts.push((doc.el(c).outer(), Vec::new()));
        }
    }
}
/// Move the nested anchors of earlier steps to their position after a structure
/// change; anchors inside removed content are dropped.
fn remap_anchors(anchors: &mut Anchors, entry: &str, map: impl Fn(&[usize]) -> Option<Vec<usize>>) {
    if let Some(slot) = anchors.get_mut(entry) {
        slot.1 = slot.1.iter().filter_map(|p| map(p)).collect();
    }
}
/// A changed cell paragraph can change the cell's height: the table at stable
/// path `table` is re-anchored in `doc`, the tree after the change, exactly
/// like a table structure edit, and earlier anchors below it are void.
fn reanchor_table(anchors: &mut Anchors, entry: &str, doc: &XmlDoc, table: &[usize]) -> Result<()> {
    if let Some(slot) = anchors.get_mut(entry) {
        slot.1
            .retain(|p| !(p.len() > table.len() && p.starts_with(table)));
    }
    let table = stable_at(doc, table)?;
    let carrier = doc
        .ancestors(table)
        .find(|&i| hp(doc.el(i), "p"))
        .ok_or_else(|| unsupported("table has no paragraph carrier"))?;
    anchor(anchors, entry, doc, carrier)?;
    for p in doc.descendants(table).filter(|&i| hp(doc.el(i), "p")) {
        anchor(anchors, entry, doc, p)?;
    }
    Ok(())
}
fn anchor(anchors: &mut Anchors, entry: &str, doc: &XmlDoc, p: usize) -> Result<()> {
    let path = doc.path(p);
    let &top = path
        .first()
        .ok_or_else(|| unsupported("paragraph cannot be section root"))?;
    let top_el = at(doc, &[top])?;
    if !hp(doc.el(top_el), "p") {
        return Err(unsupported("nested target has no top-level paragraph"));
    }
    let slot = anchors
        .entry(entry.into())
        .or_insert((top, BTreeSet::new()));
    slot.0 = slot.0.min(top);
    if path.len() > 1 {
        slot.1.insert(stable_path(doc, p));
    }
    Ok(())
}
fn permissions(info: &PackageInfo, xml: &XmlMap) -> Result<()> {
    if !info.signature_entries.is_empty() {
        return Err(unsupported("signed document is read-only"));
    }
    for doc in xml.values() {
        for (_, e) in doc.iter() {
            if (matches!(e.ns.as_deref(), Some(NS_HP) | Some(NS_HP10))
                && ["insertBegin", "insertEnd", "deleteBegin", "deleteEnd"]
                    .contains(&e.local.as_str()))
                || (e.ns.as_deref() == Some(NS_HH)
                    && ["trackChange", "trackChangeAuthor"].contains(&e.local.as_str()))
            {
                return Err(unsupported("tracked document is read-only"));
            }
        }
    }
    Ok(())
}
fn check_opaque_refs(xml: &XmlMap, entry: &str, doc: &XmlDoc, target: usize) -> Result<()> {
    // Include descendants and ancestors: a reference to a containing table or
    // a descendant run also constrains edits to their content.
    let mut ids = BTreeSet::new();
    for i in std::iter::once(target)
        .chain(doc.ancestors(target))
        .chain(doc.descendants(target))
    {
        if let Some(id) = doc.el(i).attr_value("id") {
            ids.insert(id);
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let source = xml.get(entry).ok_or_else(|| fail("missing source XML"))?;
    for (_, e) in source.iter() {
        let known = matches!(
            e.ns.as_deref(),
            Some(NS_HP) | Some(NS_HP10) | Some(NS_HC) | Some(NS_HH) | Some(NS_HS)
        );
        for a in &e.attrs {
            let opaque = !known
                || a.ns.as_deref().is_some_and(|ns| {
                    ![
                        NS_HP,
                        NS_HP10,
                        NS_HC,
                        NS_HH,
                        NS_HS,
                        "http://www.w3.org/2000/xmlns/",
                    ]
                    .contains(&ns)
                });
            if opaque
                && !a.qname.starts_with("xmlns")
                && a.value.split_whitespace().any(|s| ids.contains(s))
            {
                return Err(unsupported(
                    "opaque element/attribute references edited identity",
                ));
            }
        }
    }
    Ok(())
}
fn validate_refs(info: &PackageInfo, xml: &XmlMap) -> Result<()> {
    let Some(header) = info.header.as_ref().and_then(|n| xml.get(n)) else {
        return Ok(());
    };
    for (definition, reference) in [
        ("paraPr", "paraPrIDRef"),
        ("charPr", "charPrIDRef"),
        ("style", "styleIDRef"),
        ("borderFill", "borderFillIDRef"),
    ] {
        let mut ids = BTreeSet::new();
        for (_, e) in header.iter().filter(|(_, e)| e.is(NS_HH, definition)) {
            if let Some(id) = e.attr_value("id") {
                if !ids.insert(id) {
                    return Err(fail(format!("duplicate {definition} resource ID")));
                }
            }
        }
        for name in &info.sections {
            for (_, e) in xml[name].iter() {
                if let Some(r) = e.attr_value(reference) {
                    if !ids.contains(r) {
                        return Err(fail(format!("unresolved {reference}: {r}")));
                    }
                }
            }
        }
    }
    Ok(())
}
