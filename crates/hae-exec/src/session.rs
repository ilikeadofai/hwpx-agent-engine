//! Session executor: envelope validation, writer/sequence table, transactions,
//! batch, dryRun, 100-unit Undo/Redo history, snapshots, and resource budgets.

use crate::registry::FieldSetTextParams;
use crate::registry::{
    command_describe, command_list, BatchStepParam, BookmarkListParams, CellMergeParams,
    CellSetFormatParams, CellSetSizeParams, CellSetTextParams, CellSplitParams, CommandBatchParams,
    CommandDescriptor, DocumentCreateParams, DocumentDiffParams, DocumentExportParams,
    DocumentExportTextParams, DocumentOpenParams, DocumentPreviewParams, EquationInsertParams,
    EquationMeasureParams, EquationSetPropertiesParams, EquationSetScriptParams, ExportTextFormat,
    FormFillParams, HeaderSetTextParams, Hwp5FileHeaderShape, Hwp5InspectParams,
    Hwp5InspectResultShape, Hwp5ParagraphShape, Hwp5SectionShape, ImageFitParams,
    ImageInsertParams, ImageReplaceParams, LineSpacingParam, LinkListParams, MemoListParams,
    MergeContentParam, ParagraphDeleteParams, ParagraphFormatParams, ParagraphInsertParams,
    ParagraphSetStyleParams, ParsedCommand, ProjectSaveParams, SectionSetPageNumberingParams,
    SectionSetPageParams, SectionSetVisibilityParams, SnapshotCreateParams, SnapshotReleaseParams,
    TableColumnAlign, TableDeleteColumnParams, TableDeleteParams, TableDeleteRowParams,
    TableInsertColumnParams, TableInsertParams, TableInsertRowParams, TableSetColumnWidthsParams,
    TableSetRowHeightsParams, TextFormatParams, TextReplaceAllParams, TextReplaceParams,
    TrackChangeListParams,
};
use crate::registry::{
    ControlsPlacement as ParamControlsPlacement, TextPlacement as ParamTextPlacement,
};
use hae_diag::{Code, Diagnostic, EngineError, Limits, Result, Stage};
use hae_edit::{
    Alignment, Applied, ControlsPlacement as EditControlsPlacement, EditOp, ImageBytes,
    LineSpacing, ParagraphMargins, TextInsertAt as EditTextInsertAt,
    TextPlacement as EditTextPlacement,
};
use hae_model::query::DEFAULT_PAGE_LIMIT;
use hae_model::{
    export_text::{ExportOptions, TextFormat},
    query::Query,
    Document, Kind,
};
use hae_package::{sha256_hex, PackageState, NS_HH};
use hae_project::{IoRoots, ProjectBinding};
use hae_render_rhwp::{
    AdapterConfig, EquationMeasureOptions, LayoutSnapshotSource, RhwpAdapter, EQUATION_FONT,
};
use hae_verify::{
    verify_archive, verify_candidate, Alignment as VerifyAlignment,
    ControlsPlacement as VerifyControlsPlacement, LineSpacing as VerifyLineSpacing,
    LineSpacingKind as VerifyLineSpacingKind, ParagraphMargins as VerifyParagraphMargins,
    TextInsertAt as VerifyTextInsertAt, TextPlacement as VerifyTextPlacement, VerifyOperation,
    VerifyScope,
};
use hae_zip::Archive;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestEnvelope {
    pub schema_version: u32,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub writer_id: Option<String>,
    #[serde(default)]
    pub request_sequence: Option<u64>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub document_id: Option<String>,
    #[serde(default)]
    pub expected_version: Option<u64>,
    pub command: String,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseEnvelope {
    pub schema_version: u32,
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub command: String,
    pub ok: bool,
    #[serde(default)]
    pub replayed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone)]
struct VerifyStepRecord {
    pre_state: PackageState,
    ops: Vec<VerifyOperation>,
}

#[derive(Clone)]
struct CommittedState {
    doc: Document,
    verify_steps: Arc<Vec<VerifyStepRecord>>,
}

#[derive(Clone)]
struct HistoryUnit {
    before: CommittedState,
    after: CommittedState,
    changed_ids: Vec<String>,
    resource_changes: Vec<hae_edit::ResourceChange>,
}

#[derive(Clone)]
struct ExplicitSnapshot {
    doc: Document,
}

#[derive(Default)]
struct WriterRecord {
    last_seq: u64,
    last_hash: Option<String>,
    last_response: Option<ResponseEnvelope>,
}

struct OpenDocSession {
    initial_doc: Document,
    session_baseline: Arc<Archive>,
    current: CommittedState,
    revision: u64,
    binding: Option<ProjectBinding>,
    undo_stack: Vec<HistoryUnit>,
    redo_stack: Vec<HistoryUnit>,
    snapshots: BTreeMap<String, ExplicitSnapshot>,
}

pub struct SessionExecutor {
    session_id: String,
    default_writer_id: String,
    default_next_seq: u64,
    roots: IoRoots,
    limits: Limits,
    writers: HashMap<String, WriterRecord>,
    open_doc: Option<OpenDocSession>,
    /// rhwp preview adapter; `None` keeps `document.preview` at RENDERER_UNAVAILABLE.
    renderer: Option<Arc<RhwpAdapter>>,
    /// Narrow snapshot source used by `document.layoutMap`. Production sets
    /// this to the same adapter; tests can inject a renderer-free source.
    layout_source: Option<Arc<dyn LayoutSnapshotSource>>,
    /// Why the last `configure_renderer_from_env` left the adapter unset: the
    /// `RENDERER_UNAVAILABLE(renderer_not_configured)` that `document.preview`
    /// returns, carrying the searched paths and the fix.
    renderer_unavailable: Option<EngineError>,
}

/// Attach per-step `text.replaceAll` reports to a mutation result.
fn with_replace_all(mut result: Value, reports: &[hae_edit::ReplaceAllReport]) -> Value {
    if !reports.is_empty() {
        result["replaceAll"] = serde_json::to_value(reports).expect("reports serialize");
    }
    result
}

/// Attach per-step `form.fill` reports to a mutation result.
fn with_form_fill(mut result: Value, reports: &[hae_edit::FormFillReport]) -> Value {
    if !reports.is_empty() {
        result["formFill"] = serde_json::to_value(reports).expect("reports serialize");
    }
    result
}

/// Attach table structure reports. A dryRun candidate is discarded, so the
/// ids it generated are not reported (they would never exist).
fn with_structure(
    mut result: Value,
    reports: &[hae_edit::StructureReport],
    dry_run: bool,
) -> Value {
    if !reports.is_empty() {
        let mut v = serde_json::to_value(reports).expect("reports serialize");
        if dry_run {
            let created_ids: std::collections::HashSet<&str> = reports
                .iter()
                .flat_map(|r| r.created.iter().map(|c| c.node_id.as_str()))
                .collect();
            if let Some(ids) = result["changedIds"].as_array_mut() {
                ids.retain(|id| id.as_str().is_none_or(|id| !created_ids.contains(id)));
            }
            for (step, report) in v.as_array_mut().into_iter().flatten().zip(reports) {
                for created in step["created"].as_array_mut().into_iter().flatten() {
                    created["nodeId"] = Value::Null;
                }
                step["shiftedCount"] = json!(report.shifted.len());
            }
        }
        result["structure"] = v;
    }
    result
}

/// Attach per-step `paragraph` reports; `dryRun` drops the new nodeIds because
/// the candidate is discarded (same rule as `structure`).
fn with_paragraph(result: Value, reports: &[hae_edit::ParagraphReport], dry_run: bool) -> Value {
    with_node_reports(result, "paragraph", reports, dry_run, |r| &r.created)
}

/// Attach per-step `objects` reports (`table.insert`/`table.delete`/
/// `image.insert`/`equation.insert`); `dryRun` drops the new nodeIds because
/// the candidate is discarded (same rule as `paragraph`/`structure`).
fn with_objects(result: Value, reports: &[hae_edit::ObjectReport], dry_run: bool) -> Value {
    with_node_reports(result, "objects", reports, dry_run, |r| &r.created)
}

/// Attach per-step `cellSpans` reports (`cell.merge`/`cell.split`).
fn with_cell_spans(result: Value, reports: &[hae_edit::CellSpanReport], dry_run: bool) -> Value {
    with_node_reports(result, "cellSpans", reports, dry_run, |r| &r.created)
}

/// Shared dryRun handling for node-creating reports (`structure`, `paragraph`).
fn with_node_reports<T: serde::Serialize>(
    mut result: Value,
    key: &str,
    reports: &[T],
    dry_run: bool,
    created: impl Fn(&T) -> &[hae_edit::CreatedNode],
) -> Value {
    if reports.is_empty() {
        return result;
    }
    let mut v = serde_json::to_value(reports).expect("reports serialize");
    if dry_run {
        let created_ids: HashSet<&str> = reports
            .iter()
            .flat_map(|r| created(r).iter().map(|c| c.node_id.as_str()))
            .collect();
        if let Some(ids) = result["changedIds"].as_array_mut() {
            ids.retain(|id| id.as_str().is_none_or(|id| !created_ids.contains(id)));
        }
        for step in v.as_array_mut().into_iter().flatten() {
            for created in step["created"].as_array_mut().into_iter().flatten() {
                created["nodeId"] = Value::Null;
            }
        }
    }
    result[key] = v;
    result
}

/// Add members to an error's `detail` without dropping the ones it has.
fn with_details(err: EngineError, more: Value) -> EngineError {
    let mut detail = match err.diagnostic().detail.clone() {
        Some(Value::Object(o)) => o,
        _ => serde_json::Map::new(),
    };
    if let Value::Object(more) = more {
        detail.extend(more);
    }
    err.with_detail(Value::Object(detail))
}

fn canonical_json(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut sorted = serde_json::Map::new();
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for k in keys {
                sorted.insert(k.clone(), canonical_json(&map[k]));
            }
            Value::Object(sorted)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}

fn request_fingerprint(req: &RequestEnvelope) -> String {
    let payload = json!({
        "command": req.command,
        "documentId": req.document_id,
        "expectedVersion": req.expected_version,
        "dryRun": req.dry_run,
        "params": canonical_json(&req.params),
    });
    sha256_hex(&serde_json::to_vec(&payload).unwrap_or_default())
}

/// The refusal for a target that `edits` reports as impossible to save, with the
/// same reason. The save verifier refuses such an edit without naming the target.
fn unsaveable_target(doc: &Document, steps: &[BatchStepParam]) -> Option<EngineError> {
    let refuse = |reason: String| {
        EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            "no edit of this element can be saved; its `edits` gives the same reason",
        )
        .with_reason(reason)
    };
    let target = steps.iter().enumerate().find_map(|(i, step)| {
        let many = step.params.get("targets").and_then(Value::as_array);
        let one = step.params.get("target").into_iter();
        let (id, reason) = one.chain(many.into_iter().flatten()).find_map(|id| {
            let id = id.as_str()?;
            let node = doc.node(id)?;
            let reason = doc.command_verification_block_reason(&step.command, node)?;
            Some((id, reason))
        })?;
        let e = refuse(reason).with_target(id);
        Some(match steps.len() {
            1 => e,
            _ => e.with_detail(json!({ "failedStep": i })),
        })
    });
    // Broken references hold for the whole document, so for a section command too.
    let section = || doc.nodes.iter().find(|n| n.kind == Kind::Section);
    target.or_else(|| doc.verification_block_reason(section()?).map(refuse))
}

fn parse_kind(s: &str) -> Result<Kind> {
    serde_json::from_value(Value::String(s.to_ascii_lowercase())).map_err(|_| {
        EngineError::new(
            Code::InvalidRequest,
            Stage::Request,
            format!("unknown element kind: {s}"),
        )
    })
}

fn parse_alignment(s: &str) -> Result<(Alignment, VerifyAlignment)> {
    let up = match s.to_ascii_uppercase() {
        // The camelCase spelling the descriptions and `columnAlign` use.
        up if up == "DISTRIBUTESPACE" => "DISTRIBUTE_SPACE".to_owned(),
        up => up,
    };
    let a: Alignment = serde_json::from_value(Value::String(up.clone())).map_err(|_| {
        EngineError::new(
            Code::InvalidRequest,
            Stage::Validate,
            format!("unsupported alignment: {s}"),
        )
    })?;
    let va: VerifyAlignment = serde_json::from_value(Value::String(up)).map_err(|_| {
        EngineError::new(
            Code::InvalidRequest,
            Stage::Validate,
            format!("unsupported alignment: {s}"),
        )
    })?;
    Ok((a, va))
}

#[allow(clippy::type_complexity)]
fn table_alignments(
    values: Option<&[TableColumnAlign]>,
) -> Result<(Option<Vec<Alignment>>, Option<Vec<VerifyAlignment>>)> {
    let Some(values) = values else {
        return Ok((None, None));
    };
    let mut edit = Vec::with_capacity(values.len());
    let mut verify = Vec::with_capacity(values.len());
    for value in values {
        let (a, b) = parse_alignment((*value).as_str())?;
        edit.push(a);
        verify.push(b);
    }
    Ok((Some(edit), Some(verify)))
}

fn parse_line_spacing(ls: LineSpacingParam) -> Result<(LineSpacing, VerifyLineSpacing)> {
    if !ls.kind.eq_ignore_ascii_case("percent") {
        return Err(EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            format!("unsupported lineSpacing kind: {}", ls.kind),
        )
        .with_reason("line_spacing_kind"));
    }
    let edit_ls: LineSpacing = serde_json::from_value(json!({
        "kind": "percent",
        "value": ls.value,
    }))
    .map_err(|e| EngineError::new(Code::InvalidRequest, Stage::Validate, e.to_string()))?;
    Ok((
        edit_ls,
        VerifyLineSpacing {
            kind: VerifyLineSpacingKind::Percent,
            value: ls.value,
        },
    ))
}

fn add_arc_bytes(seen: &mut HashSet<(usize, usize)>, total: &mut u64, buf: &Arc<[u8]>) {
    let key = (buf.as_ptr() as usize, buf.len());
    if seen.insert(key) {
        *total = total.saturating_add(buf.len() as u64);
    }
}

/// Account a byte slice by identity. Small text fields are cheap but the
/// `image.replace` payload is not, so counting them keeps the session budget
/// honest without needing a second bookkeeping structure.
fn add_slice_bytes(seen: &mut HashSet<(usize, usize)>, total: &mut u64, buf: &[u8]) {
    if buf.is_empty() {
        return;
    }
    let key = (buf.as_ptr() as usize, buf.len());
    if seen.insert(key) {
        *total = total.saturating_add(buf.len() as u64);
    }
}

fn add_state_bytes(seen: &mut HashSet<(usize, usize)>, total: &mut u64, state: &PackageState) {
    for e in &state.entries {
        add_arc_bytes(seen, total, &e.payload);
    }
}

/// Parse a `sha256:offset` HWP5 cursor. The hash must match the file being read
/// so a client following a cursor never mixes pages from two file states.
fn hwp5_cursor_offset(cursor: &str, sha256: &str) -> Result<u64> {
    let Some((hash, offset_s)) = cursor.split_once(':') else {
        return Err(EngineError::new(
            Code::InvalidRequest,
            Stage::Query,
            "invalid hwp5.inspect cursor format",
        ));
    };
    if hash != sha256 {
        return Err(EngineError::new(
            Code::VersionConflict,
            Stage::Query,
            "hwp5.inspect cursor was issued for different file bytes; re-run without cursor",
        ));
    }
    offset_s.parse::<u64>().map_err(|_| {
        EngineError::new(
            Code::InvalidRequest,
            Stage::Query,
            "invalid hwp5.inspect cursor offset",
        )
    })
}

/// Parse a `revision:index` page cursor. The revision must be current so a
/// client following a cursor never mixes pages from two document states.
fn cursor_offset(cursor: &str, revision: u64, what: &str) -> Result<usize> {
    let Some((rev_s, idx_s)) = cursor.split_once(':') else {
        return Err(EngineError::new(
            Code::InvalidRequest,
            Stage::Query,
            format!("invalid {what} cursor format"),
        ));
    };
    let cursor_rev: u64 = rev_s.parse().map_err(|_| {
        EngineError::new(
            Code::InvalidRequest,
            Stage::Query,
            format!("invalid {what} cursor revision"),
        )
    })?;
    if cursor_rev != revision {
        return Err(EngineError::new(
            Code::VersionConflict,
            Stage::Query,
            format!("{what} cursor belongs to revision {cursor_rev}, current is {revision}"),
        ));
    }
    idx_s.parse::<usize>().map_err(|_| {
        EngineError::new(
            Code::InvalidRequest,
            Stage::Query,
            format!("invalid {what} cursor index"),
        )
    })
}

fn add_op_bytes(seen: &mut HashSet<(usize, usize)>, total: &mut u64, op: &VerifyOperation) {
    match op {
        VerifyOperation::EquationSetScript { entry, script, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            add_slice_bytes(seen, total, script.as_bytes());
        }
        VerifyOperation::EquationSetProperties { entry, props, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            for v in [
                &props.text_color,
                &props.font,
                &props.line_mode,
                &props.version,
            ]
            .into_iter()
            .flatten()
            {
                add_slice_bytes(seen, total, v.as_bytes());
            }
        }
        VerifyOperation::FieldSetText {
            entry,
            text,
            name,
            fieldid,
            ..
        } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            add_slice_bytes(seen, total, text.as_bytes());
            for v in [name, fieldid].into_iter().flatten() {
                add_slice_bytes(seen, total, v.as_bytes());
            }
        }
        VerifyOperation::TextReplace {
            entry, replacement, ..
        } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            add_slice_bytes(seen, total, replacement.as_bytes());
        }
        VerifyOperation::TextReplaceAll {
            find,
            replacement,
            scope,
            ..
        } => {
            add_slice_bytes(seen, total, find.as_bytes());
            add_slice_bytes(seen, total, replacement.as_bytes());
            if let Some(s) = scope {
                add_slice_bytes(seen, total, s.entry.as_bytes());
            }
        }
        VerifyOperation::CellSetText { entry, text, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            add_slice_bytes(seen, total, text.as_bytes());
        }
        VerifyOperation::CellSetParagraphs {
            entry,
            paragraphs,
            paragraph_sources,
            ..
        } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            for p in paragraphs {
                add_slice_bytes(seen, total, p.as_bytes());
            }
            *total =
                total.saturating_add(paragraph_sources.as_ref().map_or(0, |v| v.len() as u64 * 8));
        }
        VerifyOperation::TableSetColumnWidths { entry, widths, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            *total = total.saturating_add(widths.as_ref().map_or(0, |v| v.len() as u64 * 4));
        }
        VerifyOperation::TableSetRowHeights { entry, heights, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            *total = total.saturating_add(heights.as_ref().map_or(0, |v| v.len() as u64 * 4));
        }
        VerifyOperation::CellSetSize { entry, .. }
        | VerifyOperation::CellMerge { entry, .. }
        | VerifyOperation::CellSplit { entry, .. }
        | VerifyOperation::TableInsertRow { entry, .. }
        | VerifyOperation::TableDeleteRow { entry, .. }
        | VerifyOperation::TableInsertColumn { entry, .. }
        | VerifyOperation::TableDeleteColumn { entry, .. }
        | VerifyOperation::ParagraphDelete { entry, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes())
        }
        VerifyOperation::ParagraphInsert {
            entry,
            text,
            format_from,
            ..
        } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            if let Some(s) = format_from {
                add_slice_bytes(seen, total, s.entry.as_bytes());
                *total = total.saturating_add((s.path.len() * std::mem::size_of::<usize>()) as u64);
            }
            if let Some(text) = text {
                add_slice_bytes(seen, total, text.as_bytes());
            }
        }
        VerifyOperation::TableDelete { entry, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes())
        }
        VerifyOperation::TableInsert {
            entry,
            cells,
            style,
            ..
        } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            for row in cells {
                for cell in row {
                    add_slice_bytes(seen, total, cell.as_bytes());
                }
            }
            if let Some(value) = &style.header_background {
                add_slice_bytes(seen, total, value.as_bytes());
            }
            if let Some(value) = &style.border_fill_id {
                add_slice_bytes(seen, total, value.as_bytes());
            }
            if let Some(values) = &style.column_align {
                *total = total.saturating_add(values.len() as u64 * 4);
            }
            *total = total.saturating_add(16);
        }
        VerifyOperation::EquationInsert { entry, script, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            add_slice_bytes(seen, total, script.as_bytes());
        }
        VerifyOperation::ImageInsert { entry, bytes, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            add_slice_bytes(seen, total, bytes);
        }
        VerifyOperation::CellSetFormat { entry, format, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            for value in [&format.border_fill_id, &format.background]
                .into_iter()
                .flatten()
            {
                add_slice_bytes(seen, total, value.as_bytes());
            }
        }
        VerifyOperation::FormFill { values, scope, .. } => {
            for (label, value) in values {
                add_slice_bytes(seen, total, label.as_bytes());
                add_slice_bytes(seen, total, value.as_bytes());
            }
            if let Some(s) = scope {
                add_slice_bytes(seen, total, s.entry.as_bytes());
            }
        }
        VerifyOperation::TextFormat { entry, props, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            for value in [&props.text_color, &props.font].into_iter().flatten() {
                add_slice_bytes(seen, total, value.as_bytes());
            }
        }
        VerifyOperation::ParagraphSetStyle { targets, .. } => {
            for t in targets {
                add_slice_bytes(seen, total, t.entry.as_bytes());
                *total = total.saturating_add((t.path.len() * std::mem::size_of::<usize>()) as u64);
            }
        }
        VerifyOperation::HeaderSetText {
            entry, kind, text, ..
        } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            add_slice_bytes(seen, total, kind.as_bytes());
            add_slice_bytes(seen, total, text.as_bytes());
        }
        VerifyOperation::SectionSetPage {
            entry, settings, ..
        } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            for s in [&settings.landscape, &settings.gutter_type]
                .into_iter()
                .flatten()
            {
                add_slice_bytes(seen, total, s.as_bytes());
            }
        }
        VerifyOperation::SectionSetPageNumbering {
            entry, settings, ..
        } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            if let Some(s) = &settings.page_starts_on {
                add_slice_bytes(seen, total, s.as_bytes());
            }
        }
        VerifyOperation::SectionSetVisibility {
            entry, settings, ..
        } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            for s in [&settings.border, &settings.fill].into_iter().flatten() {
                add_slice_bytes(seen, total, s.as_bytes());
            }
        }
        VerifyOperation::OnCreated { targets, operation } => {
            *total = total.saturating_add(std::mem::size_of_val(targets.as_slice()) as u64);
            add_op_bytes(seen, total, operation);
        }
        VerifyOperation::ImageFit { entry, .. }
        | VerifyOperation::ParagraphFormat { entry, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes());
        }
        VerifyOperation::ImageReplace { entry, bytes, .. } => {
            add_slice_bytes(seen, total, entry.as_bytes());
            add_slice_bytes(seen, total, bytes);
        }
    }
}

/// Verification logs keep the pre-edit package state and the fixed request
/// bytes for every commit that is still reachable from the current state or
/// from an Undo/Redo unit. They were previously left out of the session
/// budget entirely, so a long edit run could retain many XML generations while
/// `memory_used_bytes` stayed flat.
fn add_steps_bytes(
    seen: &mut HashSet<(usize, usize)>,
    total: &mut u64,
    steps: &[VerifyStepRecord],
) {
    for step in steps {
        add_state_bytes(seen, total, &step.pre_state);
        for op in &step.ops {
            add_op_bytes(seen, total, op);
        }
    }
}

fn add_doc_bytes(seen: &mut HashSet<(usize, usize)>, total: &mut u64, doc: &Document) {
    let raw = doc.original.raw_bytes();
    let raw_key = (raw.as_ptr() as usize, raw.len());
    if seen.insert(raw_key) {
        *total = total.saturating_add(raw.len() as u64);
    }
    for e in doc.original.entries() {
        add_arc_bytes(seen, total, e.payload());
    }
    for e in &doc.state.entries {
        add_arc_bytes(seen, total, &e.payload);
    }
}

impl SessionExecutor {
    // MCP also carries serialized result JSON in a string. Leave room for
    // worst-case escaping, request echo and both protocol envelopes.
    fn query_budget(limits: &Limits) -> usize {
        (limits
            .max_response_bytes
            .min(4 * 1024 * 1024)
            .saturating_sub(limits.max_request_bytes.min(limits.max_response_bytes / 4) + 4096)
            / 3) as usize
    }

    pub fn new(
        input_root: impl AsRef<Path>,
        output_root: impl AsRef<Path>,
        limits: Limits,
    ) -> Result<Self> {
        let roots = IoRoots::new(input_root, output_root, limits)?;
        let session_id = hae_model::new_id("ses-")?;
        let default_writer_id = hae_model::new_id("wrt-")?;
        let mut writers = HashMap::new();
        writers.insert(default_writer_id.clone(), WriterRecord::default());
        Ok(Self {
            session_id,
            default_writer_id,
            default_next_seq: 1,
            roots,
            limits,
            writers,
            open_doc: None,
            renderer: None,
            layout_source: None,
            renderer_unavailable: None,
        })
    }

    /// Enable `document.preview` with the given adapter.
    pub fn set_renderer(&mut self, adapter: Arc<RhwpAdapter>) {
        self.layout_source = Some(adapter.clone());
        self.renderer = Some(adapter);
        self.renderer_unavailable = None;
    }

    /// Inject a snapshot source without a renderer. Production callers use
    /// [`Self::set_renderer`]; this exists so command/cursor/paging tests can
    /// exercise `document.layoutMap` without bwrap or rhwp.
    pub fn set_layout_source(&mut self, source: Arc<dyn LayoutSnapshotSource>) {
        self.layout_source = Some(source);
    }

    fn configured_descriptor(&self, mut descriptor: CommandDescriptor) -> CommandDescriptor {
        // Renderer-backed commands are available exactly when a sandboxed rhwp
        // adapter is configured; runtime discovery updates `available` without
        // changing the historical stage-1 metadata.
        if matches!(
            descriptor.name,
            "document.preview" | "document.layoutMap" | "equation.measure"
        ) {
            descriptor.available = self.renderer.is_some();
            descriptor.unsupported_reason = if descriptor.available {
                None
            } else {
                Some("renderer_not_configured")
            };
        }
        descriptor
    }

    /// Enable `document.preview` from `HAE_RHWP` (+ `HAE_BWRAP`, `HAE_FONT_DIR`,
    /// `HAE_RASTER`), falling back to the documented search order for whatever
    /// is unset. Returns whether an adapter was configured; `false` keeps the
    /// preview unavailable and remembers why ([`Self::renderer_configuration_note`]).
    pub fn configure_renderer_from_env(&mut self) -> bool {
        match AdapterConfig::from_env_detailed() {
            Ok(mut cfg) => {
                cfg.limits = self.limits;
                let adapter = Arc::new(RhwpAdapter::new(cfg));
                self.layout_source = Some(adapter.clone());
                self.renderer = Some(adapter);
                self.renderer_unavailable = None;
                true
            }
            Err(failure) => {
                self.renderer_unavailable = Some(failure.to_error());
                false
            }
        }
    }

    /// One line explaining why the preview renderer is not configured: which
    /// candidates were searched and what fixes it. `None` when it is.
    pub fn renderer_configuration_note(&self) -> Option<String> {
        match (&self.renderer, &self.renderer_unavailable) {
            (None, Some(e)) => Some(e.to_string()),
            _ => None,
        }
    }

    /// Why previews will be refused on this platform even though the adapter
    /// is configured (non-Unix without the Windows opt-in).
    pub fn renderer_platform_note(&self) -> Option<String> {
        self.renderer
            .as_ref()
            .and_then(|a| a.config().platform_isolation_note())
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn default_writer_id(&self) -> &str {
        &self.default_writer_id
    }

    pub fn issue_writer(&mut self) -> Result<String> {
        let id = hae_model::new_id("wrt-")?;
        self.writers.insert(id.clone(), WriterRecord::default());
        Ok(id)
    }

    pub fn current_document_id(&self) -> Option<&str> {
        self.open_doc
            .as_ref()
            .map(|d| d.current.doc.document_id.as_str())
    }

    pub fn current_revision(&self) -> Option<u64> {
        self.open_doc.as_ref().map(|d| d.revision)
    }

    pub fn roots(&self) -> &IoRoots {
        &self.roots
    }

    /// Unique session memory currently held across original, current state,
    /// Undo/Redo history units, explicit snapshots, and the retained
    /// verification logs of every reachable committed state (shared buffers
    /// counted once).
    pub fn memory_used_bytes(&self) -> u64 {
        let Some(s) = &self.open_doc else {
            return 0;
        };
        Self::compute_memory(s, None)
    }

    fn compute_memory(s: &OpenDocSession, candidate: Option<&Document>) -> u64 {
        let mut seen = HashSet::new();
        let mut total = 0u64;
        add_doc_bytes(&mut seen, &mut total, &s.initial_doc);
        add_doc_bytes(&mut seen, &mut total, &s.current.doc);
        add_steps_bytes(&mut seen, &mut total, &s.current.verify_steps);
        for u in &s.undo_stack {
            add_doc_bytes(&mut seen, &mut total, &u.before.doc);
            add_doc_bytes(&mut seen, &mut total, &u.after.doc);
            add_steps_bytes(&mut seen, &mut total, &u.before.verify_steps);
            add_steps_bytes(&mut seen, &mut total, &u.after.verify_steps);
        }
        for u in &s.redo_stack {
            add_doc_bytes(&mut seen, &mut total, &u.before.doc);
            add_doc_bytes(&mut seen, &mut total, &u.after.doc);
            add_steps_bytes(&mut seen, &mut total, &u.before.verify_steps);
            add_steps_bytes(&mut seen, &mut total, &u.after.verify_steps);
        }
        for snap in s.snapshots.values() {
            add_doc_bytes(&mut seen, &mut total, &snap.doc);
        }
        if let Some(c) = candidate {
            add_doc_bytes(&mut seen, &mut total, c);
        }
        total
    }

    /// Convenience in-process call for CLI script mode / adapter callers:
    /// fills sessionId, default writerId, documentId, and requestSequence automatically.
    pub fn call(
        &mut self,
        command: &str,
        params: Value,
        expected_version: Option<u64>,
        dry_run: bool,
    ) -> ResponseEnvelope {
        let uses_seq = command_describe(command)
            .map(|d| d.uses_request_sequence && !dry_run)
            .unwrap_or(false);
        let seq = if uses_seq {
            let s = self.default_next_seq;
            self.default_next_seq += 1;
            Some(s)
        } else {
            None
        };
        let req = RequestEnvelope {
            schema_version: 1,
            session_id: Some(self.session_id.clone()),
            writer_id: Some(self.default_writer_id.clone()),
            request_sequence: seq,
            request_id: None,
            document_id: self.current_document_id().map(str::to_owned),
            expected_version,
            command: command.to_owned(),
            dry_run,
            params,
        };
        self.execute(req)
    }

    /// A refused path says which folders are allowed, so the caller can form a
    /// valid one. Both are paths the user configured; nothing else is revealed.
    fn name_allowed_folders(&self, err: EngineError) -> EngineError {
        if err.code() != Code::PathNotAllowed {
            return err;
        }
        let (input, output) = (self.roots.input_root(), self.roots.output_root());
        let mut err = with_details(
            err,
            json!({
                "inputRoot": input.to_string_lossy(),
                "outputRoot": output.to_string_lossy(),
            }),
        );
        err.0.message.push_str(&format!(
            "; use an absolute path without symbolic links: files are read under the input root {} and written under the output root {}",
            input.display(),
            output.display()
        ));
        err
    }

    fn err_response(&self, req: &RequestEnvelope, err: EngineError) -> ResponseEnvelope {
        let err = self.name_allowed_folders(err);
        ResponseEnvelope {
            schema_version: 1,
            session_id: self.session_id.clone(),
            request_id: req.request_id.clone(),
            command: req.command.clone(),
            ok: false,
            replayed: false,
            result: None,
            diagnostics: vec![err.diagnostic().clone()],
        }
    }

    fn ok_response(
        &self,
        req: &RequestEnvelope,
        result: Value,
        diagnostics: Vec<Diagnostic>,
    ) -> ResponseEnvelope {
        ResponseEnvelope {
            schema_version: 1,
            session_id: self.session_id.clone(),
            request_id: req.request_id.clone(),
            command: req.command.clone(),
            ok: true,
            replayed: false,
            result: Some(result),
            diagnostics,
        }
    }

    pub fn execute(&mut self, req: RequestEnvelope) -> ResponseEnvelope {
        if req.schema_version != 1 {
            return self.err_response(
                &req,
                EngineError::new(
                    Code::InvalidRequest,
                    Stage::Request,
                    format!("unsupported schemaVersion {}", req.schema_version),
                ),
            );
        }
        if let Some(sid) = &req.session_id {
            if sid != &self.session_id {
                return self.err_response(
                    &req,
                    EngineError::new(
                        Code::SessionMismatch,
                        Stage::Request,
                        "request sessionId does not match current session",
                    ),
                );
            }
        } else {
            return self.err_response(
                &req,
                EngineError::new(
                    Code::InvalidRequest,
                    Stage::Request,
                    "sessionId is required in RequestEnvelope",
                ),
            );
        }

        if let Some(wid) = &req.writer_id {
            if !self.writers.contains_key(wid) {
                return self.err_response(
                    &req,
                    EngineError::new(
                        Code::UnknownWriter,
                        Stage::Request,
                        format!("writerId '{wid}' was not issued by this session"),
                    ),
                );
            }
        }

        let desc = match command_describe(&req.command) {
            Ok(d) => d,
            Err(e) => return self.err_response(&req, e),
        };

        if req.dry_run && !desc.supports_dry_run {
            return self.err_response(
                &req,
                EngineError::new(
                    Code::InvalidRequest,
                    Stage::Request,
                    format!("command '{}' does not support dryRun", req.command),
                ),
            );
        }

        let track_seq = desc.uses_request_sequence && !req.dry_run;
        let mut seq_ticket: Option<(String, u64, String)> = None;
        if track_seq {
            let Some(wid) = req.writer_id.clone() else {
                return self.err_response(
                    &req,
                    EngineError::new(
                        Code::InvalidRequest,
                        Stage::Request,
                        "writerId is required for sequence-tracked commands",
                    ),
                );
            };
            let Some(seq) = req.request_sequence else {
                return self.err_response(
                    &req,
                    EngineError::new(
                        Code::InvalidRequest,
                        Stage::Request,
                        "requestSequence is required for sequence-tracked commands",
                    ),
                );
            };
            let fp = request_fingerprint(&req);
            let w = self.writers.get(&wid).unwrap();
            if seq == 0 || seq < w.last_seq {
                return self.err_response(
                    &req,
                    EngineError::new(
                        Code::ReplayTooOld,
                        Stage::Request,
                        format!("requestSequence {seq} is older than {}", w.last_seq),
                    ),
                );
            }
            if seq == w.last_seq {
                if w.last_hash.as_deref() == Some(fp.as_str()) {
                    let mut saved = w.last_response.clone().unwrap();
                    saved.replayed = true;
                    saved.request_id = req.request_id.clone();
                    return saved;
                } else {
                    return self.err_response(
                        &req,
                        EngineError::new(
                            Code::RequestIdConflict,
                            Stage::Request,
                            format!(
                                "requestSequence {seq} reused with different payload on writer '{wid}'"
                            ),
                        ),
                    );
                }
            }
            if seq > w.last_seq + 1 {
                return self.err_response(
                    &req,
                    EngineError::new(
                        Code::RequestOutOfOrder,
                        Stage::Request,
                        format!("expected requestSequence {}, got {seq}", w.last_seq + 1),
                    ),
                );
            }
            seq_ticket = Some((wid, seq, fp));
        }

        let resp = match self.dispatch(&req, &desc) {
            Ok((val, diags)) => self.ok_response(&req, val, diags),
            Err(e) => self.err_response(&req, e),
        };

        if let Some((wid, seq, fp)) = seq_ticket {
            if let Some(w) = self.writers.get_mut(&wid) {
                w.last_seq = seq;
                w.last_hash = Some(fp);
                w.last_response = Some(resp.clone());
            }
        }
        resp
    }

    fn require_doc_mut<'a>(
        open_doc: &'a mut Option<OpenDocSession>,
        req_doc_id: Option<&str>,
    ) -> Result<&'a mut OpenDocSession> {
        let Some(s) = open_doc.as_mut() else {
            return Err(EngineError::new(
                Code::SessionRequired,
                Stage::Request,
                "no document is currently open in this session",
            ));
        };
        if let Some(id) = req_doc_id {
            if id != s.current.doc.document_id {
                return Err(EngineError::new(
                    Code::TargetNotFound,
                    Stage::Request,
                    format!("documentId '{id}' does not match open document"),
                ));
            }
        }
        Ok(s)
    }

    fn check_version(s: &OpenDocSession, expected: Option<u64>) -> Result<u64> {
        let Some(v) = expected else {
            return Err(EngineError::new(
                Code::InvalidRequest,
                Stage::Validate,
                "expectedVersion is required for content mutations and Undo/Redo",
            ));
        };
        if v != s.revision {
            return Err(EngineError::new(
                Code::VersionConflict,
                Stage::Validate,
                format!(
                    "expectedVersion {v} does not match current revision {}",
                    s.revision
                ),
            )
            .with_detail(json!({
                "expectedVersion": v,
                "currentVersion": s.revision,
            })));
        }
        Ok(s.revision)
    }

    fn dispatch(
        &mut self,
        req: &RequestEnvelope,
        desc: &CommandDescriptor,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        // A caller that names a version means it for reads as well as edits.
        if desc.requires_document && req.expected_version.is_some() {
            let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
            Self::check_version(s, req.expected_version)?;
        }
        let (parsed, _) = ParsedCommand::parse(&req.command, req.params.clone())?;
        match parsed {
            ParsedCommand::CommandList(_) => Ok((
                json!({
                    "commands": command_list().into_iter().map(|d| self.configured_descriptor(d)).collect::<Vec<_>>(),
                }),
                Vec::new(),
            )),
            ParsedCommand::CommandDescribe(p) => {
                let d = self.configured_descriptor(command_describe(&p.command)?);
                Ok((serde_json::to_value(d).unwrap(), Vec::new()))
            }
            ParsedCommand::DocumentOpen(p) => self.handle_open(&p),
            ParsedCommand::DocumentClose(_) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                let doc_id = s.current.doc.document_id.clone();
                self.open_doc = None;
                Ok((json!({ "closedDocumentId": doc_id }), Vec::new()))
            }
            ParsedCommand::DocumentInspect(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                if let Some(ev) = req.expected_version {
                    if ev != s.revision {
                        return Err(EngineError::new(
                            Code::VersionConflict,
                            Stage::Query,
                            "expectedVersion mismatch on document.inspect",
                        ));
                    }
                }
                let offset = p
                    .cursor
                    .as_deref()
                    .map(|c| cursor_offset(c, s.revision, "document.inspect"))
                    .transpose()?
                    .unwrap_or(0);
                let limit = p.limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, 500);
                let (items, next) = s.current.doc.inspect(offset, limit);
                let next_cursor = next.map(|n| format!("{}:{n}", s.revision));
                Ok((
                    json!({
                        "documentId": s.current.doc.document_id,
                        "revision": s.revision,
                        "editable": s.current.doc.permissions.editable(),
                        "readonlyReasons": s.current.doc.permissions.readonly_reasons,
                        "items": items,
                        "nextCursor": next_cursor,
                    }),
                    Vec::new(),
                ))
            }
            ParsedCommand::DocumentStats(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                if let Some(ev) = req.expected_version {
                    if ev != s.revision {
                        return Err(EngineError::new(
                            Code::VersionConflict,
                            Stage::Query,
                            "expectedVersion mismatch on document.stats",
                        ));
                    }
                }
                let res = s.current.doc.stats(s.revision, p.scope.as_deref())?;
                let val = serde_json::to_value(res).map_err(|e| {
                    EngineError::new(Code::StateInvariantError, Stage::Query, e.to_string())
                })?;
                Ok((val, Vec::new()))
            }
            ParsedCommand::DocumentValidate(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                if let Some(ev) = req.expected_version {
                    if ev != s.revision {
                        return Err(EngineError::new(
                            Code::VersionConflict,
                            Stage::Query,
                            "expectedVersion mismatch on document.validate",
                        ));
                    }
                }
                let doc = &s.current.doc;
                let max_examples = p
                    .max_examples
                    .unwrap_or(hae_model::validate::DEFAULT_EXAMPLES);
                let report = doc.validate(p.scope.as_deref(), max_examples)?;
                let total = report.items.len();
                let extra = json!({
                    "scope": p.scope,
                    "summary": report.summary,
                    "checked": report.checked,
                    "truncated": report.truncated,
                });
                let result = crate::queries::page(
                    doc,
                    crate::queries::PageRequest {
                        revision: s.revision,
                        // The default given explicitly continues the same listing.
                        selector: json!([
                            "document.validate",
                            p.scope,
                            p.max_examples
                                .filter(|n| *n != hae_model::validate::DEFAULT_EXAMPLES)
                        ]),
                        cursor: p.cursor.as_deref(),
                        limit: p.limit,
                        budget: Self::query_budget(&self.limits),
                    },
                    total,
                    report.items.into_iter().map(Ok),
                    extra,
                )?;
                Ok((result, Vec::new()))
            }
            ParsedCommand::SectionList(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                if let Some(ev) = req.expected_version {
                    if ev != s.revision {
                        return Err(EngineError::new(
                            Code::VersionConflict,
                            Stage::Query,
                            "expectedVersion mismatch on section.list",
                        ));
                    }
                }
                let res = s
                    .current
                    .doc
                    .section_list(s.revision, p.limit, p.cursor.as_deref())?;
                let val = serde_json::to_value(res).map_err(|e| {
                    EngineError::new(Code::StateInvariantError, Stage::Query, e.to_string())
                })?;
                Ok((val, Vec::new()))
            }
            ParsedCommand::NoteList(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                if let Some(ev) = req.expected_version {
                    if ev != s.revision {
                        return Err(EngineError::new(
                            Code::VersionConflict,
                            Stage::Query,
                            "expectedVersion mismatch on note.list",
                        ));
                    }
                }
                let res = s.current.doc.note_list(
                    s.revision,
                    p.kind.as_deref(),
                    p.limit,
                    p.cursor.as_deref(),
                )?;
                let val = serde_json::to_value(res).map_err(|e| {
                    EngineError::new(Code::StateInvariantError, Stage::Query, e.to_string())
                })?;
                Ok((val, Vec::new()))
            }
            ParsedCommand::ElementQuery(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                let q = Query {
                    kind: p.kind.as_deref().map(parse_kind).transpose()?,
                    text_contains: p.text_contains,
                    ancestor: p.ancestor,
                    table: p.table,
                    row: p.row,
                    col: p.col,
                };
                if p.include_text || p.limit.is_some() || p.cursor.is_some() {
                    Self::check_query_version(s, req, "element.query")?;
                    let (cursor, text_start) = crate::text_query::split_cursor(p.cursor)?;
                    let page = crate::text_query::Page {
                        revision: s.revision,
                        offset: Self::query_cursor(&cursor, s.revision, "element.query")?,
                        text_start,
                        limit: p.limit,
                        budget: Self::query_budget(&self.limits),
                        include_text: p.include_text,
                    };
                    let result = crate::text_query::page(&s.current.doc, &q, &page)?;
                    return Ok((result, Vec::new()));
                }
                let qr = s.current.doc.query(&q)?;
                Ok((
                    json!({
                        "documentId": s.current.doc.document_id,
                        "revision": s.revision,
                        "matches": qr.matches,
                        "unalignedMatches": qr.unaligned_matches,
                    }),
                    Vec::new(),
                ))
            }
            ParsedCommand::ElementGet(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                let doc = &s.current.doc;
                let n = doc.require(&p.target, None)?;
                let outline = doc.outline(n);
                let text = doc.node_text(n);
                let grapheme_count = if n.kind == Kind::Paragraph {
                    Some(doc.para_text(n)?.grapheme_len())
                } else {
                    None
                };
                let (alignment, line_spacing_percent) = if n.kind == Kind::Paragraph {
                    Self::read_para_format_props(doc, n)
                } else {
                    (None, None)
                };
                let paragraph_format = (n.kind == Kind::Paragraph)
                    .then(|| doc.paragraph_format(n))
                    .flatten();
                let children: Vec<String> = doc.children(&n.id).map(|c| c.id.clone()).collect();
                Ok((
                    json!({
                        "documentId": doc.document_id,
                        "revision": s.revision,
                        "outline": outline,
                        "text": text,
                        "graphemeCount": grapheme_count,
                        "alignment": alignment,
                        "lineSpacingPercent": line_spacing_percent,
                        "paragraphFormat": paragraph_format,
                        "children": children,
                    }),
                    Vec::new(),
                ))
            }
            ParsedCommand::TableSetColumnWidths(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "table.setColumnWidths".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::TableSetRowHeights(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "table.setRowHeights".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::TableInsertRow(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "table.insertRow".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::TableDeleteRow(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "table.deleteRow".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::TableInsertColumn(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "table.insertColumn".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::TableDeleteColumn(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "table.deleteColumn".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::CellSetFormat(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "cell.setFormat".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::CellMerge(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "cell.merge".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::CellSplit(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "cell.split".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::CellSetSize(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "cell.setSize".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::EquationList(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                if req.expected_version.is_some_and(|v| v != s.revision) {
                    return Err(EngineError::new(
                        Code::VersionConflict,
                        Stage::Query,
                        "expectedVersion mismatch",
                    ));
                }
                let doc = &s.current.doc;
                let nodes = doc.equation_nodes(p.scope.as_deref())?;
                let limit = p.limit.unwrap_or(DEFAULT_PAGE_LIMIT);
                if !(1..=500).contains(&limit) {
                    return Err(EngineError::new(
                        Code::InvalidRequest,
                        Stage::Query,
                        "equation limit must be 1..500",
                    ));
                }
                let binding = sha256_hex(
                    format!("{}:{}", doc.document_id, p.scope.as_deref().unwrap_or("")).as_bytes(),
                );
                let offset = if let Some(c) = p.cursor {
                    let parts: Vec<_> = c.split(':').collect();
                    if parts.len() != 3 || parts[1] != binding {
                        return Err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Query,
                            "invalid equation cursor or changed scope/document",
                        ));
                    }
                    let rev = parts[0].parse::<u64>().map_err(|_| {
                        EngineError::new(
                            Code::InvalidRequest,
                            Stage::Query,
                            "invalid cursor revision",
                        )
                    })?;
                    if rev != s.revision {
                        return Err(EngineError::new(
                            Code::VersionConflict,
                            Stage::Query,
                            "equation cursor revision is stale",
                        ));
                    }
                    parts[2].parse::<usize>().map_err(|_| {
                        EngineError::new(
                            Code::InvalidRequest,
                            Stage::Query,
                            "invalid cursor offset",
                        )
                    })?
                } else {
                    0
                };
                if offset > nodes.len() {
                    return Err(EngineError::new(
                        Code::InvalidRequest,
                        Stage::Query,
                        "cursor outside equation list",
                    ));
                }
                let items = nodes
                    .iter()
                    .skip(offset)
                    .take(limit)
                    .map(|n| doc.equation_info(&n.id, false))
                    .collect::<Result<Vec<_>>>()?;
                let next = offset + items.len();
                let cursor =
                    (next < nodes.len()).then(|| format!("{}:{binding}:{next}", s.revision));
                Ok((
                    json!({"documentId":doc.document_id,"revision":s.revision,"items":items,"nextCursor":cursor}),
                    Vec::new(),
                ))
            }
            ParsedCommand::EquationGet(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                if req.expected_version.is_some_and(|v| v != s.revision) {
                    return Err(EngineError::new(
                        Code::VersionConflict,
                        Stage::Query,
                        "expectedVersion mismatch",
                    ));
                }
                Ok((
                    json!({"documentId":s.current.doc.document_id,"revision":s.revision,"equation":s.current.doc.equation_info(&p.target,true)?}),
                    Vec::new(),
                ))
            }
            ParsedCommand::EquationSetScript(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "equation.setScript".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::EquationSetProperties(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "equation.setProperties".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::LinkList(p) => self.handle_link_list(req, &p),
            ParsedCommand::TrackChangeList(p) => self.handle_track_change_list(req, &p),
            ParsedCommand::BookmarkList(p) => self.handle_bookmark_list(req, &p),
            ParsedCommand::MemoList(p) => self.handle_memo_list(req, &p),
            ParsedCommand::SectionGetPage(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                Ok((
                    crate::section::get_page(
                        &s.current.doc,
                        p.scope.as_deref(),
                        p.section_index,
                        s.revision,
                    )?,
                    Vec::new(),
                ))
            }
            ParsedCommand::SectionSetPage(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "section.setPage".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::SectionSetPageNumbering(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "section.setPageNumbering".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::SectionSetVisibility(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "section.setVisibility".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::StyleList(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                let doc = &s.current.doc;
                let inventory = doc.style_inventory(p.kind);
                let extra = json!({
                    "unresolvedReferenceCount": inventory.unresolved_reference_count,
                    "unresolvedBodyReferenceCount": inventory.unresolved_body_reference_count,
                    "unresolvedExamples": inventory.unresolved_examples,
                    "unresolvedExamplesTruncated": inventory.unresolved_examples_truncated,
                });
                let result = crate::queries::page(
                    doc,
                    crate::queries::PageRequest {
                        revision: s.revision,
                        selector: json!(["style.list", p.kind]),
                        cursor: p.cursor.as_deref(),
                        limit: p.limit,
                        budget: Self::query_budget(&self.limits),
                    },
                    inventory.items.len(),
                    inventory.items.into_iter().map(Ok),
                    extra,
                )?;
                Ok((result, Vec::new()))
            }
            ParsedCommand::TableGet(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                let doc = &s.current.doc;
                doc.structure_scope(p.scope.as_deref())?;
                let nodes = if let Some(table) = &p.table {
                    let n = doc.require(table, Some(Kind::Table))?;
                    if p.scope
                        .as_deref()
                        .is_some_and(|scope| !doc.is_descendant(n, scope))
                    {
                        return Err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Query,
                            "table is outside scope",
                        ));
                    }
                    vec![n]
                } else {
                    doc.structure_nodes(Kind::Table, p.scope.as_deref())
                };
                let budget = Self::query_budget(&self.limits);
                let result = crate::queries::page(
                    doc,
                    crate::queries::PageRequest {
                        revision: s.revision,
                        selector: json!(["table.get", p.scope, p.table]),
                        cursor: p.cursor.as_deref(),
                        limit: p.limit,
                        budget,
                    },
                    nodes.len(),
                    nodes.into_iter().map(|n| doc.table_view(n, budget)),
                    json!({}),
                )?;
                Ok((result, Vec::new()))
            }
            ParsedCommand::PictureList(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                let doc = &s.current.doc;
                doc.structure_scope(p.scope.as_deref())?;
                let nodes = doc.structure_nodes(Kind::Picture, p.scope.as_deref());
                let result = crate::queries::page(
                    doc,
                    crate::queries::PageRequest {
                        revision: s.revision,
                        selector: json!(["picture.list", p.scope]),
                        cursor: p.cursor.as_deref(),
                        limit: p.limit,
                        budget: Self::query_budget(&self.limits),
                    },
                    nodes.len(),
                    nodes.into_iter().map(|n| Ok(doc.picture_view(n))),
                    json!({}),
                )?;
                Ok((result, Vec::new()))
            }
            ParsedCommand::FieldList(p) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                let offset = p
                    .cursor
                    .as_deref()
                    .map(|c| cursor_offset(c, s.revision, "field.list"))
                    .transpose()?
                    .unwrap_or(0);
                let limit = p.limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, 500);
                let all = s.current.doc.fields(p.scope.as_deref())?;
                let start = offset.min(all.len());
                let end = start.saturating_add(limit).min(all.len());
                let next = (end < all.len()).then(|| format!("{}:{end}", s.revision));
                let fields = all[start..end].to_vec();
                Ok((
                    json!({"documentId":s.current.doc.document_id,"revision":s.revision,"fields":fields,"nextCursor":next}),
                    Vec::new(),
                ))
            }
            ParsedCommand::FieldSetText(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "field.setText".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::Hwp5Inspect(p) => self.handle_hwp5_inspect(p),
            ParsedCommand::TextFormat(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "text.format".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::TextReplace(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "text.replace".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::TextReplaceAll(p) => {
                let (mut result, diags) = self.handle_edit_steps(
                    req,
                    &[BatchStepParam {
                        command: "text.replaceAll".into(),
                        params: serde_json::to_value(p).unwrap(),
                    }],
                )?;
                // A single command reports its one step's summary at top level.
                if let Some(Value::Array(mut reports)) =
                    result.as_object_mut().and_then(|o| o.remove("replaceAll"))
                {
                    if let (Some(Value::Object(report)), Some(out)) =
                        (reports.pop(), result.as_object_mut())
                    {
                        out.extend(report);
                    }
                }
                Ok((result, diags))
            }
            ParsedCommand::ParagraphFormat(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "paragraph.format".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::CellSetText(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "cell.setText".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::FormFill(p) => {
                let (mut result, diags) = self.handle_edit_steps(
                    req,
                    &[BatchStepParam {
                        command: "form.fill".into(),
                        params: serde_json::to_value(p).unwrap(),
                    }],
                )?;
                // A single command reports its one step's summary at top level.
                if let Some(Value::Array(mut reports)) =
                    result.as_object_mut().and_then(|o| o.remove("formFill"))
                {
                    if let (Some(Value::Object(report)), Some(out)) =
                        (reports.pop(), result.as_object_mut())
                    {
                        out.extend(report);
                    }
                }
                Ok((result, diags))
            }
            ParsedCommand::ImageReplace(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "image.replace".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::ParagraphSetStyle(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "paragraph.setStyle".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::ImageFit(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "image.fit".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::HeaderSetText(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "header.setText".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::CommandBatch(CommandBatchParams { steps }) => {
                if steps.is_empty() {
                    return Err(EngineError::new(
                        Code::InvalidRequest,
                        Stage::Request,
                        "command.batch requires at least one step",
                    ));
                }
                self.handle_edit_steps(req, &steps)
            }
            ParsedCommand::HistoryUndo(_) => self.handle_undo(req),
            ParsedCommand::HistoryRedo(_) => self.handle_redo(req),
            ParsedCommand::HistoryClear(_) => {
                if req.expected_version.is_some() {
                    return Err(EngineError::new(
                        Code::InvalidRequest,
                        Stage::Request,
                        "history.clear does not accept expectedVersion",
                    ));
                }
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                let had_history = !s.undo_stack.is_empty() || !s.redo_stack.is_empty();
                s.undo_stack.clear();
                s.redo_stack.clear();
                Ok((
                    json!({
                        "controlChanged": had_history,
                        "revision": s.revision,
                    }),
                    Vec::new(),
                ))
            }
            ParsedCommand::DocumentSnapshot(SnapshotCreateParams { label }) => {
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                let id = hae_model::new_id("snap-")?;
                s.snapshots.insert(
                    id.clone(),
                    ExplicitSnapshot {
                        doc: s.current.doc.clone(),
                    },
                );
                if Self::compute_memory(s, None) > self.limits.max_session_memory {
                    s.snapshots.remove(&id);
                    return Err(EngineError::new(
                        Code::ResourceLimit,
                        Stage::Validate,
                        "session memory limit exceeded while creating snapshot",
                    ));
                }
                Ok((
                    json!({
                        "snapshotId": id,
                        "revision": s.revision,
                        "label": label,
                    }),
                    Vec::new(),
                ))
            }
            ParsedCommand::SnapshotRelease(SnapshotReleaseParams { snapshot_id }) => {
                if req.expected_version.is_some() {
                    return Err(EngineError::new(
                        Code::InvalidRequest,
                        Stage::Request,
                        "snapshot.release does not accept expectedVersion",
                    ));
                }
                let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
                if s.snapshots.remove(&snapshot_id).is_none() {
                    return Err(EngineError::new(
                        Code::SnapshotUnavailable,
                        Stage::Validate,
                        format!("snapshot '{snapshot_id}' is unavailable or already released"),
                    ));
                }
                Ok((
                    json!({
                        "controlChanged": true,
                        "snapshotId": snapshot_id,
                        "revision": s.revision,
                    }),
                    Vec::new(),
                ))
            }
            ParsedCommand::ParagraphInsert(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "paragraph.insert".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::ParagraphDelete(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "paragraph.delete".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::TableInsert(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "table.insert".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::TableDelete(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "table.delete".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::EquationInsert(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "equation.insert".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::EquationMeasure(p) => self.handle_equation_measure(&p),
            ParsedCommand::ImageInsert(p) => self.handle_edit_steps(
                req,
                &[BatchStepParam {
                    command: "image.insert".into(),
                    params: serde_json::to_value(p).unwrap(),
                }],
            ),
            ParsedCommand::DocumentDiff(p) => self.handle_diff(req, &p),
            ParsedCommand::DocumentPreview(p) => self.handle_preview(req, &p),
            ParsedCommand::DocumentLayoutMap(p) => self.handle_layout_map(req, &p),
            ParsedCommand::ProjectSave(p) => self.handle_project_save(req, &p),
            ParsedCommand::DocumentCreate(p) => self.handle_document_create(&p),
            ParsedCommand::DocumentExport(p) => self.handle_document_export(req, &p),
            ParsedCommand::DocumentExportText(p) => self.handle_export_text(req, &p),
        }
    }

    /// document.preview: read-only. The snapshot is the current committed
    /// state; a rendering failure returns an error and changes nothing.
    fn handle_preview(
        &mut self,
        req: &RequestEnvelope,
        p: &DocumentPreviewParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        if let Some(ev) = req.expected_version {
            if ev != s.revision {
                return Err(EngineError::new(
                    Code::VersionConflict,
                    Stage::Render,
                    "expectedVersion mismatch on document.preview",
                ));
            }
        }
        let Some(adapter) = self.renderer.clone() else {
            return Err(self.renderer_unavailable.clone().unwrap_or_else(|| {
                EngineError::new(
                    Code::RendererUnavailable,
                    Stage::Render,
                    "no rhwp preview adapter is configured: set HAE_RHWP to the rhwp renderer \
                     executable, or enable discovery and place it beside this application or on PATH",
                )
                .with_reason("renderer_not_configured")
            }));
        };
        let mut preview_limits = self.limits;
        preview_limits.max_session_memory = self
            .limits
            .max_session_memory
            .saturating_sub(Self::compute_memory(s, None));
        if preview_limits.max_session_memory == 0 {
            return Err(EngineError::new(
                Code::ResourceLimit,
                Stage::Render,
                "no session memory remains for preview",
            ));
        }
        crate::preview::render(
            &adapter,
            &s.current.doc,
            s.revision,
            p,
            &preview_limits,
            Some(&self.roots),
        )
    }

    /// `document.layoutMap`: read-only. The map is computed from the current
    /// committed snapshot and bound to this revision; the document, revision and
    /// history are unchanged on success or failure.
    fn handle_layout_map(
        &mut self,
        req: &RequestEnvelope,
        p: &crate::layout_map::DocumentLayoutMapParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        Self::check_query_version(s, req, "document.layoutMap")?;
        let Some(source) = self.layout_source.clone() else {
            return Err(self.renderer_unavailable.clone().unwrap_or_else(|| {
                EngineError::new(
                    Code::RendererUnavailable,
                    Stage::Render,
                    "no rhwp renderer adapter is configured: set HAE_RHWP to the rhwp renderer \
                     executable, or enable discovery and place it beside this application or on PATH",
                )
                .with_reason("renderer_not_configured")
            }));
        };
        let remaining = self
            .limits
            .max_session_memory
            .saturating_sub(Self::compute_memory(s, None));
        if remaining == 0 {
            return Err(EngineError::new(
                Code::ResourceLimit,
                Stage::Render,
                "no session memory remains for the layout map",
            )
            .with_reason("layout_map_memory_limit"));
        }
        crate::layout_map::render(
            source.as_ref(),
            &s.current.doc,
            s.revision,
            p,
            &self.limits,
            remaining,
        )
    }

    /// `equation.measure`: document-free and read-only. It applies the exact
    /// bounded HWP-script gate `equation.insert` uses and then asks the
    /// configured rhwp adapter for a renderer-consistent suggested box. No
    /// document is opened: the open document's bytes, revision, Undo/Redo
    /// history and snapshots are unchanged on success or failure.
    fn handle_equation_measure(
        &mut self,
        p: &EquationMeasureParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        // Identical notation gate as `equation.insert`, before any renderer
        // work, so a script the insert would later reject can never be measured.
        hae_edit::validate_script(&p.script)?;
        // The font-prefix warning is about the native script lexer, not the
        // measured box. It is computed before the renderer and does not change
        // the request; the same predicate is emitted by `equation.insert`.
        let diagnostics = hae_edit::equation_script_diagnostics(&p.script);
        if !(1..=crate::registry::MAX_EQUATION_BASE_UNIT).contains(&p.base_unit) {
            return Err(EngineError::new(
                Code::InvalidRequest,
                Stage::Validate,
                "baseUnit must be positive HWPUNIT in 1..=1000000",
            )
            .with_reason("equation_measure_base_unit"));
        }
        let Some(adapter) = self.renderer.clone() else {
            return Err(self.renderer_unavailable.clone().unwrap_or_else(|| {
                EngineError::new(
                    Code::RendererUnavailable,
                    Stage::Render,
                    "no rhwp renderer adapter is configured: set HAE_RHWP to the rhwp renderer \
                     executable, or enable discovery and place it beside this application or on PATH",
                )
                .with_reason("renderer_not_configured")
            }));
        };
        // Remaining session allowance after the open document, Undo/Redo history
        // and explicit snapshots are charged (zero means none is open), the same
        // discipline as `document.preview`. The adapter budgets internally from
        // `AdapterConfig::limits.max_session_memory`, so a scoped clone of the
        // configured adapter carries exactly the remaining allowance instead of
        // the uncharged maximum.
        let budget = self
            .limits
            .max_session_memory
            .saturating_sub(self.memory_used_bytes());
        if budget == 0 {
            return Err(EngineError::new(
                Code::ResourceLimit,
                Stage::Render,
                "no session memory remains for equation measurement",
            )
            .with_reason("equation_measure_memory_limit"));
        }
        let mut cfg = adapter.config().clone();
        cfg.limits.max_session_memory = budget.min(cfg.limits.max_session_memory);
        let scoped = RhwpAdapter::new(cfg);
        // Deterministic synthetic probe: identical on every call, zero equations,
        // built by the renderer crate so the adapter's invariants are met.
        let probe = hae_render_rhwp::equation_measure::equation_probe(&self.limits)?;
        let measurement = scoped.measure_equation(
            &probe,
            &p.script,
            &EquationMeasureOptions {
                base_unit: p.base_unit,
                font: EQUATION_FONT.to_string(),
            },
            None,
        )?;
        Ok((
            json!({
                "width": measurement.width,
                "height": measurement.height,
                "baseUnit": measurement.base_unit,
                "source": measurement.source,
                "renderer": measurement.renderer,
                "nativeComparison": measurement.native_comparison,
            }),
            diagnostics,
        ))
    }

    fn read_para_format_props(
        doc: &Document,
        n: &hae_model::Node,
    ) -> (Option<String>, Option<u32>) {
        let Some(pref) = doc.doc_of(n).el(n.el).attr_value("paraPrIDRef") else {
            return (None, None);
        };
        let Some(header) = doc.header() else {
            return (None, None);
        };
        let Some((p_el, _)) = header
            .iter()
            .find(|(_, e)| e.is(NS_HH, "paraPr") && e.attr_value("id") == Some(pref))
        else {
            return (None, None);
        };
        let mut align = None;
        let mut spacing = None;
        for d in header.descendants(p_el) {
            let e = header.el(d);
            if e.is(NS_HH, "align") {
                align = e.attr_value("horizontal").map(str::to_owned);
            }
            if e.is(NS_HH, "lineSpacing") && e.attr_value("type") == Some("PERCENT") {
                spacing = e.attr_value("value").and_then(|v| v.parse::<u32>().ok());
            }
        }
        (align, spacing)
    }

    /// Optional `expectedVersion` on a read-only query: it must match the
    /// current revision when supplied, and never advances anything.
    fn check_query_version(s: &OpenDocSession, req: &RequestEnvelope, command: &str) -> Result<()> {
        if let Some(ev) = req.expected_version {
            if ev != s.revision {
                return Err(EngineError::new(
                    Code::VersionConflict,
                    Stage::Query,
                    format!("expectedVersion mismatch on {command}"),
                ));
            }
        }
        Ok(())
    }

    /// Parse the `revision:offset` cursor shared with `document.inspect`.
    fn query_cursor(cursor: &Option<String>, revision: u64, command: &str) -> Result<usize> {
        let Some(c) = cursor else {
            return Ok(0);
        };
        let Some((rev, offset)) = c.split_once(':') else {
            return Err(EngineError::new(
                Code::InvalidRequest,
                Stage::Query,
                format!("invalid {command} cursor format"),
            ));
        };
        let cursor_rev: u64 = rev.parse().map_err(|_| {
            EngineError::new(
                Code::InvalidRequest,
                Stage::Query,
                format!("invalid {command} cursor revision"),
            )
        })?;
        if cursor_rev != revision {
            return Err(EngineError::new(
                Code::VersionConflict,
                Stage::Query,
                format!("{command} cursor belongs to revision {cursor_rev}, current is {revision}"),
            ));
        }
        offset.parse::<usize>().map_err(|_| {
            EngineError::new(
                Code::InvalidRequest,
                Stage::Query,
                format!("invalid {command} cursor offset"),
            )
        })
    }

    /// `link.list`: read-only. The document, revision, and history are unchanged.
    fn handle_link_list(
        &mut self,
        req: &RequestEnvelope,
        p: &LinkListParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        Self::check_query_version(s, req, "link.list")?;
        let offset = Self::query_cursor(&p.cursor, s.revision, "link.list")?;
        let limit = p.limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, 500);
        let links = s.current.doc.link_fields(p.scope.as_deref())?;
        let total = links.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        let next = (end < total).then(|| format!("{}:{end}", s.revision));
        let page: Vec<_> = links.into_iter().skip(start).take(limit).collect();
        Ok((
            json!({
                "documentId": s.current.doc.document_id,
                "revision": s.revision,
                "links": page,
                "total": total,
                "nextCursor": next,
            }),
            Vec::new(),
        ))
    }

    /// `trackchange.list`: read-only. A track-change document stays locked
    /// read-only; this view only reports the marks and the lock reasons.
    fn handle_track_change_list(
        &mut self,
        req: &RequestEnvelope,
        p: &TrackChangeListParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        Self::check_query_version(s, req, "trackchange.list")?;
        let offset = Self::query_cursor(&p.cursor, s.revision, "trackchange.list")?;
        let limit = p.limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, 500);
        let report = s.current.doc.track_change_report(p.scope.as_deref())?;
        let total = report.marks.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        let next = (end < total).then(|| format!("{}:{end}", s.revision));
        let marks: Vec<_> = report.marks.into_iter().skip(start).take(limit).collect();
        Ok((
            json!({
                "documentId": s.current.doc.document_id,
                "revision": s.revision,
                "hasTrackChanges": report.has_track_changes,
                "readonlyReasons": report.readonly_reasons,
                "marks": marks,
                "markCount": total,
                "nextCursor": next,
                "changes": report.changes,
                "authors": report.authors,
            }),
            Vec::new(),
        ))
    }

    /// `bookmark.list`: read-only. The document, revision, and history are
    /// unchanged; unnamed markers stay unnamed.
    fn handle_bookmark_list(
        &mut self,
        req: &RequestEnvelope,
        p: &BookmarkListParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        Self::check_query_version(s, req, "bookmark.list")?;
        let offset = Self::query_cursor(&p.cursor, s.revision, "bookmark.list")?;
        let limit = p.limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, 500);
        let bookmarks = s.current.doc.bookmark_list(p.scope.as_deref())?;
        let total = bookmarks.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        let next = (end < total).then(|| format!("{}:{end}", s.revision));
        let page: Vec<_> = bookmarks.into_iter().skip(start).take(limit).collect();
        Ok((
            json!({
                "documentId": s.current.doc.document_id,
                "revision": s.revision,
                "bookmarks": page,
                "total": total,
                "nextCursor": next,
            }),
            Vec::new(),
        ))
    }

    /// `memo.list`: read-only. Memo controls carry review annotations; this
    /// view reports them and never changes the document.
    fn handle_memo_list(
        &mut self,
        req: &RequestEnvelope,
        p: &MemoListParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        Self::check_query_version(s, req, "memo.list")?;
        let offset = Self::query_cursor(&p.cursor, s.revision, "memo.list")?;
        let limit = p.limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, 500);
        let memos = s.current.doc.memo_list(p.scope.as_deref())?;
        let total = memos.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        let next = (end < total).then(|| format!("{}:{end}", s.revision));
        let page: Vec<_> = memos.into_iter().skip(start).take(limit).collect();
        Ok((
            json!({
                "documentId": s.current.doc.document_id,
                "revision": s.revision,
                "memos": page,
                "total": total,
                "nextCursor": next,
            }),
            Vec::new(),
        ))
    }

    fn handle_open(&mut self, p: &DocumentOpenParams) -> Result<(Value, Vec<Diagnostic>)> {
        let path = PathBuf::from(&p.path);
        let is_project = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("hwpwork"));

        let session = if is_project {
            let opened = self.roots.open_project(&path)?;
            let baseline = Arc::new(Archive::open(opened.current_hwpx.to_vec(), &self.limits)?);
            let doc = opened.document;
            OpenDocSession {
                initial_doc: doc.clone(),
                session_baseline: baseline,
                current: CommittedState {
                    doc,
                    verify_steps: Arc::new(Vec::new()),
                },
                revision: opened.revision,
                binding: Some(opened.binding),
                undo_stack: Vec::new(),
                redo_stack: Vec::new(),
                snapshots: BTreeMap::new(),
            }
        } else {
            // A `.hwpx` is read from the input root, or from the output root when
            // `document.create` (or an earlier export) published it there.
            let input = self.roots.read_input_or_output(&path)?;
            let doc = Document::open(input.bytes, &self.limits)?;
            let baseline = doc.original.clone();
            OpenDocSession {
                initial_doc: doc.clone(),
                session_baseline: baseline,
                current: CommittedState {
                    doc,
                    verify_steps: Arc::new(Vec::new()),
                },
                revision: 0,
                binding: None,
                undo_stack: Vec::new(),
                redo_stack: Vec::new(),
                snapshots: BTreeMap::new(),
            }
        };

        if Self::compute_memory(&session, None) > self.limits.max_session_memory {
            return Err(EngineError::new(
                Code::ResourceLimit,
                Stage::Open,
                "opened document exceeds max_session_memory",
            ));
        }

        let res = json!({
            "documentId": session.current.doc.document_id,
            "revision": session.revision,
            "editable": session.current.doc.permissions.editable(),
            "readonlyReasons": session.current.doc.permissions.readonly_reasons,
            "nodeCount": session.current.doc.nodes.len(),
            "boundProjectPath": session.binding.as_ref().map(|b| b.path()),
        });
        self.open_doc = Some(session);
        Ok((res, Vec::new()))
    }

    /// `hwp5.inspect`: reads a legacy `.hwp` file directly. It never touches the
    /// session document and never writes; cursors bind to the file's SHA-256 so a
    /// changed file cannot hand out a paged mixture of two states.
    fn handle_hwp5_inspect(&mut self, p: Hwp5InspectParams) -> Result<(Value, Vec<Diagnostic>)> {
        let path = PathBuf::from(&p.path);
        let is_hwp = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("hwp"));
        if !is_hwp {
            return Err(EngineError::new(
                Code::InvalidArgument,
                Stage::Request,
                "hwp5.inspect expects a path ending in .hwp",
            )
            .with_reason("extension_mismatch"));
        }
        let input = self.roots.read_input(&path)?;
        let offset = match p.cursor.as_deref() {
            None => 0,
            Some(cursor) => hwp5_cursor_offset(cursor, &input.sha256)?,
        };
        let limit = p.limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, 500);
        let preview_chars = p
            .preview_chars
            .unwrap_or(crate::registry::DEFAULT_PREVIEW_CHARS)
            .clamp(1, 1000);
        let report = hae_hwp5::inspect(
            &input.bytes,
            &self.limits,
            &hae_hwp5::InspectOptions {
                offset,
                limit,
                preview_chars,
            },
        )?;
        let next_cursor = report
            .next_offset
            .map(|next| format!("{}:{}", input.sha256, next));
        let result = Hwp5InspectResultShape {
            path: input.path.display().to_string(),
            sha256: input.sha256,
            file_header: Hwp5FileHeaderShape {
                version: report.file_header.version.to_string(),
                compressed: report.file_header.is_compressed(),
                encrypted: report.file_header.is_encrypted(),
                distribution: report.file_header.is_distribution(),
                drm: report.file_header.is_drm(),
                properties: report.file_header.properties,
            },
            section_count: report.sections.len(),
            paragraph_count: report.paragraph_total,
            char_count: report.char_total,
            sections: report
                .sections
                .into_iter()
                .map(|s| Hwp5SectionShape {
                    index: s.index,
                    paragraph_count: s.paragraph_count,
                    char_count: s.char_count,
                })
                .collect(),
            paragraphs: report
                .paragraphs
                .into_iter()
                .map(|p| Hwp5ParagraphShape {
                    section_index: p.section_index,
                    paragraph_index: p.paragraph_index,
                    level: p.level,
                    char_count: p.char_count,
                    preview: p.preview,
                    preview_truncated: p.preview_truncated,
                })
                .collect(),
            next_cursor,
        };
        let value = serde_json::to_value(result).map_err(|e| {
            EngineError::new(Code::StateInvariantError, Stage::Query, e.to_string())
        })?;
        Ok((value, Vec::new()))
    }

    fn build_step_ops(
        roots: &IoRoots,
        doc: &Document,
        step_index: usize,
        total_steps: usize,
        step: &BatchStepParam,
        in_batch: bool,
    ) -> Result<(EditOp, VerifyOperation)> {
        let wrap_err = |e: EngineError| {
            if in_batch {
                with_details(e, json!({ "failedStep": step_index }))
            } else {
                e
            }
        };
        if step.params.get("expectedVersion").is_some()
            || step.params.get("requestSequence").is_some()
        {
            return Err(wrap_err(EngineError::new(
                Code::InvalidRequest,
                Stage::Request,
                "per-step expectedVersion or requestSequence is not allowed inside command.batch",
            )));
        }
        crate::registry::reject_structure_change(&step.command).map_err(&wrap_err)?;
        if in_batch {
            crate::step_refs::refuse_section_scope(
                &step.command,
                &step.params,
                step_index,
                total_steps,
            )?;
        }
        // A step reference has no address yet: the editor checks its kind when
        // the step runs, and the verifier derives the address itself.
        let locate = |id: &str, kind: Kind| -> Result<(String, Vec<usize>)> {
            if in_batch && hae_edit::is_step_reference(id) {
                return Ok(Default::default());
            }
            let n = doc.require(id, Some(kind))?;
            Ok((n.entry.clone(), doc.doc_of(n).path(n.el)))
        };
        match step.command.as_str() {
            "table.setColumnWidths" => {
                let p: TableSetColumnWidthsParams = serde_json::from_value(step.params.clone())
                    .map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                Ok((
                    EditOp::TableSetColumnWidths {
                        target: p.target,
                        widths: p.widths.clone(),
                        width: p.width,
                    },
                    VerifyOperation::TableSetColumnWidths {
                        entry,
                        path,
                        widths: p.widths,
                        width: p.width,
                    },
                ))
            }
            "table.setRowHeights" => {
                let p: TableSetRowHeightsParams = serde_json::from_value(step.params.clone())
                    .map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                Ok((
                    EditOp::TableSetRowHeights {
                        target: p.target,
                        heights: p.heights.clone(),
                        height: p.height,
                    },
                    VerifyOperation::TableSetRowHeights {
                        entry,
                        path,
                        heights: p.heights,
                        height: p.height,
                    },
                ))
            }
            "table.insertRow" | "table.deleteRow" | "table.insertColumn" | "table.deleteColumn" => {
                let bad_params = |e: serde_json::Error| {
                    wrap_err(EngineError::new(
                        Code::InvalidRequest,
                        Stage::Request,
                        e.to_string(),
                    ))
                };
                let (target, index, count) = match step.command.as_str() {
                    "table.insertRow" => {
                        let p: TableInsertRowParams =
                            serde_json::from_value(step.params.clone()).map_err(bad_params)?;
                        (p.target, p.index, p.count)
                    }
                    "table.deleteRow" => {
                        let p: TableDeleteRowParams =
                            serde_json::from_value(step.params.clone()).map_err(bad_params)?;
                        (p.target, p.index, p.count)
                    }
                    "table.insertColumn" => {
                        let p: TableInsertColumnParams =
                            serde_json::from_value(step.params.clone()).map_err(bad_params)?;
                        (p.target, p.index, p.count)
                    }
                    _ => {
                        let p: TableDeleteColumnParams =
                            serde_json::from_value(step.params.clone()).map_err(bad_params)?;
                        (p.target, p.index, p.count)
                    }
                };
                let (entry, path) = doc
                    .node(&target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                let n = count.unwrap_or(1);
                let (eop, vop) = match step.command.as_str() {
                    "table.insertRow" => (
                        EditOp::TableInsertRow {
                            target,
                            index,
                            count,
                        },
                        VerifyOperation::TableInsertRow {
                            entry,
                            path,
                            index,
                            count: n,
                        },
                    ),
                    "table.deleteRow" => (
                        EditOp::TableDeleteRow {
                            target,
                            index,
                            count,
                        },
                        VerifyOperation::TableDeleteRow {
                            entry,
                            path,
                            index,
                            count: n,
                        },
                    ),
                    "table.insertColumn" => (
                        EditOp::TableInsertColumn {
                            target,
                            index,
                            count,
                        },
                        VerifyOperation::TableInsertColumn {
                            entry,
                            path,
                            index,
                            count: n,
                        },
                    ),
                    _ => (
                        EditOp::TableDeleteColumn {
                            target,
                            index,
                            count,
                        },
                        VerifyOperation::TableDeleteColumn {
                            entry,
                            path,
                            index,
                            count: n,
                        },
                    ),
                };
                Ok((eop, vop))
            }
            "paragraph.insert" => {
                let p: ParagraphInsertParams = serde_json::from_value(step.params.clone())
                    .map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                let count = p.count.unwrap_or(1);
                let format_from = p.format_from.as_ref().map(|id| {
                    let (entry, path) = doc
                        .node(id)
                        .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                        .unwrap_or_default();
                    VerifyScope { entry, path }
                });
                Ok((
                    EditOp::ParagraphInsert {
                        target: p.target,
                        position: p.position.clone(),
                        text: p.text.clone(),
                        count: p.count,
                        format_from: p.format_from,
                    },
                    VerifyOperation::ParagraphInsert {
                        entry,
                        path,
                        position: p.position,
                        text: p.text,
                        count,
                        format_from,
                    },
                ))
            }
            "paragraph.delete" => {
                let p: ParagraphDeleteParams = serde_json::from_value(step.params.clone())
                    .map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                let count = p.count.unwrap_or(1);
                Ok((
                    EditOp::ParagraphDelete {
                        target: p.target,
                        count: p.count,
                    },
                    VerifyOperation::ParagraphDelete { entry, path, count },
                ))
            }
            "table.insert" => {
                let p: TableInsertParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                let cells = p.cells.unwrap_or_default();
                let (edit_align, verify_align) = table_alignments(p.column_align.as_deref())?;
                let border_fill_id = p.border_fill_id.as_ref().map(|v| v.value());
                let edit_style = hae_edit::TableStyle {
                    header_rows: p.header_rows,
                    header_bold: p.header_bold,
                    header_background: p.header_background.clone(),
                    text_height_hwpunit: p.text_height_hwpunit,
                    column_align: edit_align,
                    vertical_align: p.vertical_align.map(|v| v.split().0),
                    border_fill_id: border_fill_id.clone(),
                    create_resources: p.create_resources,
                };
                let verify_style = hae_verify::TableStyle {
                    header_rows: p.header_rows,
                    header_bold: p.header_bold,
                    header_background: p.header_background,
                    text_height_hwpunit: p.text_height_hwpunit,
                    column_align: verify_align,
                    vertical_align: p.vertical_align.map(|v| v.split().1),
                    border_fill_id,
                    create_resources: p.create_resources,
                };
                Ok((
                    EditOp::TableInsert {
                        target: p.target,
                        position: p.position.clone(),
                        rows: p.rows,
                        columns: p.columns,
                        width: p.width,
                        row_height: p.row_height,
                        cells: cells.clone(),
                        style: edit_style,
                    },
                    VerifyOperation::TableInsert {
                        entry,
                        path,
                        position: p.position,
                        rows: p.rows,
                        columns: p.columns,
                        width: p.width,
                        row_height: p.row_height,
                        cells,
                        style: verify_style,
                    },
                ))
            }
            "table.delete" => {
                let p: TableDeleteParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                Ok((
                    EditOp::TableDelete { target: p.target },
                    VerifyOperation::TableDelete { entry, path },
                ))
            }
            "equation.insert" => {
                let p: EquationInsertParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                Ok((
                    EditOp::EquationInsert {
                        target: p.target,
                        position: p.position.clone(),
                        script: p.script.clone(),
                        width: p.width,
                        height: p.height,
                    },
                    VerifyOperation::EquationInsert {
                        entry,
                        path,
                        position: p.position,
                        script: p.script,
                        width: p.width,
                        height: p.height,
                    },
                ))
            }
            "image.insert" => {
                let p: ImageInsertParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let input = roots.read_input(&p.path).map_err(&wrap_err)?;
                let image = ImageBytes::from_bytes(input.bytes.clone(), &doc.limits)
                    .map_err(|e| wrap_err(e.with_target(&p.target)))?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                Ok((
                    EditOp::ImageInsert {
                        target: p.target,
                        position: p.position.clone(),
                        image,
                        width: p.width,
                        height: p.height,
                    },
                    VerifyOperation::ImageInsert {
                        entry,
                        path,
                        position: p.position,
                        bytes: input.bytes,
                        width: p.width,
                        height: p.height,
                    },
                ))
            }
            "cell.merge" => {
                let p: CellMergeParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                let (edit, verify) = match p.content {
                    MergeContentParam::Refuse => (
                        hae_edit::MergeContent::Refuse,
                        hae_verify::MergeContent::Refuse,
                    ),
                    MergeContentParam::Append => (
                        hae_edit::MergeContent::Append,
                        hae_verify::MergeContent::Append,
                    ),
                    MergeContentParam::Discard => (
                        hae_edit::MergeContent::Discard,
                        hae_verify::MergeContent::Discard,
                    ),
                };
                Ok((
                    EditOp::CellMerge {
                        target: p.target,
                        row: p.row,
                        col: p.col,
                        row_span: p.row_span,
                        col_span: p.col_span,
                        content: edit,
                    },
                    VerifyOperation::CellMerge {
                        entry,
                        path,
                        row: p.row,
                        col: p.col,
                        row_span: p.row_span,
                        col_span: p.col_span,
                        content: verify,
                    },
                ))
            }
            "cell.split" => {
                let p: CellSplitParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                Ok((
                    EditOp::CellSplit { target: p.target },
                    VerifyOperation::CellSplit { entry, path },
                ))
            }
            "cell.setSize" => {
                let p: CellSetSizeParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                Ok((
                    EditOp::CellSetSize {
                        target: p.target,
                        width: p.width,
                        height: p.height,
                    },
                    VerifyOperation::CellSetSize {
                        entry,
                        path,
                        width: p.width,
                        height: p.height,
                    },
                ))
            }
            "cell.setFormat" => {
                let p: CellSetFormatParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                let border_fill_id = p.border_fill_id.as_ref().map(|v| v.value());
                let format = hae_edit::CellFormat {
                    vertical_align: p.vertical_align.map(|v| v.split().0),
                    border_fill_id: border_fill_id.clone(),
                    background: p.background.clone(),
                    cell_margin: p.cell_margin.as_ref().map(|m| hae_edit::CellMargin {
                        left: m.left,
                        right: m.right,
                        top: m.top,
                        bottom: m.bottom,
                    }),
                    create_resources: p.create_resources,
                };
                let independent = hae_verify::CellFormat {
                    vertical_align: p.vertical_align.map(|v| v.split().1),
                    border_fill_id,
                    background: p.background,
                    cell_margin: p.cell_margin.map(|m| hae_verify::CellMargin {
                        left: m.left,
                        right: m.right,
                        top: m.top,
                        bottom: m.bottom,
                    }),
                    create_resources: p.create_resources,
                };
                Ok((
                    EditOp::CellSetFormat {
                        target: p.target,
                        format,
                    },
                    VerifyOperation::CellSetFormat {
                        entry,
                        path,
                        format: independent,
                    },
                ))
            }
            "equation.setScript" => {
                let p: EquationSetScriptParams = serde_json::from_value(step.params.clone())
                    .map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = locate(&p.target, Kind::Equation).map_err(&wrap_err)?;
                Ok((
                    EditOp::EquationSetScript {
                        target: p.target,
                        script: p.script.clone(),
                    },
                    VerifyOperation::EquationSetScript {
                        entry,
                        path,
                        script: p.script,
                    },
                ))
            }
            "equation.setProperties" => {
                let p: EquationSetPropertiesParams = serde_json::from_value(step.params.clone())
                    .map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = locate(&p.target, Kind::Equation).map_err(&wrap_err)?;
                let props = serde_json::to_value(p.props).unwrap();
                Ok((
                    EditOp::EquationSetProperties {
                        target: p.target,
                        props: serde_json::from_value(props.clone()).map_err(|e| {
                            wrap_err(EngineError::new(
                                Code::InvalidRequest,
                                Stage::Request,
                                e.to_string(),
                            ))
                        })?,
                    },
                    VerifyOperation::EquationSetProperties {
                        entry,
                        path,
                        props: serde_json::from_value(props).map_err(|e| {
                            wrap_err(EngineError::new(
                                Code::InvalidRequest,
                                Stage::Request,
                                e.to_string(),
                            ))
                        })?,
                    },
                ))
            }
            "paragraph.setStyle" => {
                let p: ParagraphSetStyleParams = serde_json::from_value(step.params.clone())
                    .map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let targets = match (p.target, p.targets) {
                    (Some(t), None) => vec![t],
                    (None, Some(ts)) if !ts.is_empty() => ts,
                    _ => {
                        return Err(wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            "supply exactly one of target or non-empty targets",
                        )))
                    }
                };
                let vtargets = targets
                    .iter()
                    .map(|t| {
                        let (entry, path) = locate(t, Kind::Paragraph)?;
                        Ok(VerifyScope { entry, path })
                    })
                    .collect::<Result<Vec<_>>>()
                    .map_err(&wrap_err)?;
                Ok((
                    EditOp::ParagraphSetStyle {
                        targets,
                        style_id: p.style_id,
                    },
                    VerifyOperation::ParagraphSetStyle {
                        targets: vtargets,
                        style_id: p.style_id,
                    },
                ))
            }
            "image.fit" => {
                let p: ImageFitParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = locate(&p.target, Kind::Picture).map_err(&wrap_err)?;
                let mode = serde_json::to_value(p.mode).unwrap();
                Ok((
                    EditOp::ImageFit {
                        target: p.target,
                        mode: serde_json::from_value(mode.clone()).unwrap(),
                    },
                    VerifyOperation::ImageFit {
                        entry,
                        path,
                        mode: serde_json::from_value(mode).unwrap(),
                    },
                ))
            }
            "header.setText" => {
                let p: HeaderSetTextParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let n = match &p.scope {
                    Some(t) => doc.require(t, Some(Kind::Section)).map_err(&wrap_err)?,
                    None => doc
                        .nodes
                        .iter()
                        .find(|n| n.kind == Kind::Section)
                        .ok_or_else(|| {
                            wrap_err(EngineError::new(
                                Code::TargetNotFound,
                                Stage::Validate,
                                "no first section",
                            ))
                        })?,
                };
                let kind = serde_json::to_value(p.kind)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_string();
                Ok((
                    EditOp::HeaderSetText {
                        scope: p.scope,
                        kind: kind.clone(),
                        paragraph_index: p.paragraph_index,
                        text: p.text.clone(),
                    },
                    VerifyOperation::HeaderSetText {
                        entry: n.entry.clone(),
                        path: doc.doc_of(n).path(n.el),
                        kind,
                        paragraph_index: p.paragraph_index,
                        text: p.text,
                    },
                ))
            }
            "section.setPage" => {
                let p: SectionSetPageParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let node = hae_edit::resolve_section(doc, p.scope.as_deref(), p.section_index)
                    .map_err(&wrap_err)?;
                let entry = node.entry.clone();
                let path = doc.doc_of(&node).path(node.el);
                let mut settings = serde_json::to_value(p).unwrap();
                let obj = settings.as_object_mut().unwrap();
                obj.remove("scope");
                obj.remove("sectionIndex");
                Ok((
                    EditOp::SectionSetPage {
                        target: node.id,
                        settings: serde_json::from_value(settings.clone()).unwrap(),
                    },
                    VerifyOperation::SectionSetPage {
                        entry,
                        path,
                        settings: serde_json::from_value(settings).unwrap(),
                    },
                ))
            }
            "section.setPageNumbering" => {
                let p: SectionSetPageNumberingParams = serde_json::from_value(step.params.clone())
                    .map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let node = hae_edit::resolve_section(doc, p.scope.as_deref(), p.section_index)
                    .map_err(&wrap_err)?;
                let entry = node.entry.clone();
                let path = doc.doc_of(&node).path(node.el);
                let mut settings = serde_json::to_value(p).unwrap();
                let obj = settings.as_object_mut().unwrap();
                obj.remove("scope");
                obj.remove("sectionIndex");
                Ok((
                    EditOp::SectionSetPageNumbering {
                        target: node.id,
                        settings: serde_json::from_value(settings.clone()).unwrap(),
                    },
                    VerifyOperation::SectionSetPageNumbering {
                        entry,
                        path,
                        settings: serde_json::from_value(settings).unwrap(),
                    },
                ))
            }
            "section.setVisibility" => {
                let p: SectionSetVisibilityParams = serde_json::from_value(step.params.clone())
                    .map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let node = hae_edit::resolve_section(doc, p.scope.as_deref(), p.section_index)
                    .map_err(&wrap_err)?;
                let entry = node.entry.clone();
                let path = doc.doc_of(&node).path(node.el);
                let mut settings = serde_json::to_value(p).unwrap();
                let obj = settings.as_object_mut().unwrap();
                obj.remove("scope");
                obj.remove("sectionIndex");
                Ok((
                    EditOp::SectionSetVisibility {
                        target: node.id,
                        settings: serde_json::from_value(settings.clone()).unwrap(),
                    },
                    VerifyOperation::SectionSetVisibility {
                        entry,
                        path,
                        settings: serde_json::from_value(settings).unwrap(),
                    },
                ))
            }

            "field.setText" => {
                let p: FieldSetTextParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            e.to_string(),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                Ok((
                    EditOp::FieldSetText {
                        target: p.target,
                        text: p.text.clone(),
                        name: p.name.clone(),
                        fieldid: p.fieldid.clone(),
                        occurrence: p.occurrence,
                    },
                    VerifyOperation::FieldSetText {
                        entry,
                        path,
                        text: p.text,
                        name: p.name,
                        fieldid: p.fieldid,
                        occurrence: p.occurrence,
                    },
                ))
            }

            "text.format" => {
                let p: TextFormatParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            format!("invalid text.format params: {e}"),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                let range = p.range.map(|r| r.start..r.end);
                let props = serde_json::to_value(&p.props).unwrap();
                Ok((
                    EditOp::TextFormat {
                        target: p.target,
                        range: range.clone(),
                        props: serde_json::from_value(props.clone()).map_err(|e| {
                            wrap_err(EngineError::new(
                                Code::InvalidRequest,
                                Stage::Request,
                                e.to_string(),
                            ))
                        })?,
                        preserve: p.controls.preserving(),
                    },
                    VerifyOperation::TextFormat {
                        entry,
                        path,
                        range,
                        props: serde_json::from_value(props).map_err(|e| {
                            wrap_err(EngineError::new(
                                Code::InvalidRequest,
                                Stage::Request,
                                e.to_string(),
                            ))
                        })?,
                        preserve: p.controls.preserving(),
                    },
                ))
            }
            "text.replace" => {
                let p: TextReplaceParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            format!("invalid text.replace params: {e}"),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                if p.range.is_some() == p.insert_at.is_some() {
                    return Err(wrap_err(EngineError::new(
                        Code::InvalidRequest,
                        Stage::Request,
                        "text.replace needs exactly one of range or insertAt",
                    )));
                }
                if matches!(p.controls_placement, ParamControlsPlacement::BeforeText)
                    && !p.controls.preserving()
                {
                    return Err(wrap_err(
                        EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            "controlsPlacement=beforeText requires controls=preserve",
                        )
                        .with_reason("controls_placement_requires_preserve"),
                    ));
                }
                if p.insert_at.is_some()
                    && matches!(p.controls_placement, ParamControlsPlacement::BeforeText)
                {
                    return Err(wrap_err(
                        EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            "controlsPlacement applies only to a preserved range, not insertAt",
                        )
                        .with_reason("controls_placement_not_applicable"),
                    ));
                }
                let range = p.range.as_ref().map(|r| r.start..r.end);
                let edit_insert = p.insert_at.map(|a| EditTextInsertAt {
                    control: a.control,
                    placement: match a.placement {
                        ParamTextPlacement::Before => EditTextPlacement::Before,
                        ParamTextPlacement::After => EditTextPlacement::After,
                    },
                });
                let verify_insert = p.insert_at.map(|a| VerifyTextInsertAt {
                    control: a.control,
                    placement: match a.placement {
                        ParamTextPlacement::Before => VerifyTextPlacement::Before,
                        ParamTextPlacement::After => VerifyTextPlacement::After,
                    },
                });
                let edit_placement = match p.controls_placement {
                    ParamControlsPlacement::AfterText => EditControlsPlacement::AfterText,
                    ParamControlsPlacement::BeforeText => EditControlsPlacement::BeforeText,
                };
                let verify_placement = match p.controls_placement {
                    ParamControlsPlacement::AfterText => VerifyControlsPlacement::AfterText,
                    ParamControlsPlacement::BeforeText => VerifyControlsPlacement::BeforeText,
                };
                Ok((
                    EditOp::TextReplace {
                        target: p.target,
                        range: range.clone(),
                        text: p.text.clone(),
                        preserve: p.controls.preserving(),
                        insert_at: edit_insert,
                        controls_placement: edit_placement,
                    },
                    VerifyOperation::TextReplace {
                        entry,
                        path,
                        range,
                        replacement: p.text,
                        preserve: p.controls.preserving(),
                        insert_at: verify_insert,
                        controls_placement: verify_placement,
                    },
                ))
            }
            "text.replaceAll" => {
                let p: TextReplaceAllParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            format!("invalid text.replaceAll params: {e}"),
                        ))
                    })?;
                let max_matches = p.max_matches.unwrap_or(hae_edit::DEFAULT_MAX_MATCHES);
                let scope = p.scope.as_ref().map(|id| {
                    let (entry, path) = doc
                        .node(id)
                        .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                        .unwrap_or_default();
                    VerifyScope { entry, path }
                });
                Ok((
                    EditOp::TextReplaceAll {
                        find: p.find.clone(),
                        text: p.text.clone(),
                        scope: p.scope,
                        max_matches,
                    },
                    VerifyOperation::TextReplaceAll {
                        find: p.find,
                        replacement: p.text,
                        scope,
                        max_matches,
                    },
                ))
            }
            "paragraph.format" => {
                let p: ParagraphFormatParams = serde_json::from_value(step.params.clone())
                    .map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            format!("invalid paragraph.format params: {e}"),
                        ))
                    })?;
                let (align, v_align) = match p.alignment.as_deref() {
                    Some(a) => {
                        let (x, y) = parse_alignment(a).map_err(&wrap_err)?;
                        (Some(x), Some(y))
                    }
                    None => (None, None),
                };
                let (ls, v_ls) = match p.line_spacing {
                    Some(l) => {
                        let (x, y) = parse_line_spacing(l).map_err(&wrap_err)?;
                        (Some(x), Some(y))
                    }
                    None => (None, None),
                };
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                Ok((
                    EditOp::ParagraphFormat {
                        target: p.target,
                        alignment: align,
                        line_spacing: ls,
                        keep_with_next: p.keep_with_next,
                        keep_lines: p.keep_lines,
                        widow_orphan: p.widow_orphan,
                        page_break_before: p.page_break_before,
                        margins: ParagraphMargins {
                            margin_left: p.margin_left,
                            margin_right: p.margin_right,
                            indent: p.indent,
                            spacing_before: p.spacing_before,
                            spacing_after: p.spacing_after,
                        },
                    },
                    VerifyOperation::ParagraphFormat {
                        entry,
                        path,
                        alignment: v_align,
                        line_spacing: v_ls,
                        keep_with_next: p.keep_with_next,
                        keep_lines: p.keep_lines,
                        widow_orphan: p.widow_orphan,
                        page_break_before: p.page_break_before,
                        margins: VerifyParagraphMargins {
                            margin_left: p.margin_left,
                            margin_right: p.margin_right,
                            indent: p.indent,
                            spacing_before: p.spacing_before,
                            spacing_after: p.spacing_after,
                        },
                    },
                ))
            }
            "cell.setText" => {
                let p: CellSetTextParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            format!("invalid cell.setText params: {e}"),
                        ))
                    })?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                Ok((
                    match (&p.text, &p.paragraphs) {
                        (Some(_), None)
                            if p.allow_paragraph_count_change || p.paragraph_sources.is_some() =>
                        {
                            return Err(wrap_err(
                                EngineError::new(
                                    Code::InvalidArgument,
                                    Stage::Validate,
                                    "allowParagraphCountChange applies only to the paragraphs form",
                                )
                                .with_reason("text_resize_unsupported"),
                            ))
                        }
                        (Some(text), None) => EditOp::CellSetText {
                            target: p.target.clone(),
                            text: text.clone(),
                            preserve: p.controls.preserving(),
                        },
                        (None, Some(paragraphs)) => EditOp::CellSetParagraphs {
                            target: p.target.clone(),
                            paragraphs: paragraphs.clone(),
                            preserve: p.controls.preserving(),
                            allow_paragraph_count_change: p.allow_paragraph_count_change,
                            paragraph_sources: p.paragraph_sources.clone(),
                        },
                        _ => {
                            return Err(wrap_err(EngineError::new(
                                Code::InvalidArgument,
                                Stage::Validate,
                                "supply exactly one of text or paragraphs",
                            )))
                        }
                    },
                    match (p.text, p.paragraphs) {
                        (Some(_), None)
                            if p.allow_paragraph_count_change || p.paragraph_sources.is_some() =>
                        {
                            unreachable!("rejected above")
                        }
                        (Some(text), None) => VerifyOperation::CellSetText {
                            entry,
                            path,
                            text,
                            preserve: p.controls.preserving(),
                        },
                        (None, Some(paragraphs)) => VerifyOperation::CellSetParagraphs {
                            entry,
                            path,
                            paragraphs,
                            preserve: p.controls.preserving(),
                            allow_paragraph_count_change: p.allow_paragraph_count_change,
                            paragraph_sources: p.paragraph_sources,
                        },
                        _ => unreachable!(),
                    },
                ))
            }
            "form.fill" => {
                let p: FormFillParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            format!("invalid form.fill params: {e}"),
                        ))
                    })?;
                let scope = match &p.scope {
                    Some(id) if in_batch && hae_edit::is_step_reference(id) => Some(VerifyScope {
                        entry: String::new(),
                        path: Vec::new(),
                    }),
                    Some(id) => {
                        let n = doc.node(id).ok_or_else(|| {
                            wrap_err(
                                EngineError::new(
                                    Code::TargetNotFound,
                                    Stage::Validate,
                                    format!("no node {id}"),
                                )
                                .with_target(id),
                            )
                        })?;
                        if !matches!(n.kind, Kind::Table | Kind::Section) {
                            return Err(wrap_err(
                                EngineError::new(
                                    Code::Unsupported,
                                    Stage::Validate,
                                    "form.fill scope must be a table or section nodeId",
                                )
                                .with_reason("form_scope")
                                .with_target(id),
                            ));
                        }
                        Some(VerifyScope {
                            entry: n.entry.clone(),
                            path: doc.doc_of(n).path(n.el),
                        })
                    }
                    None => None,
                };
                Ok((
                    EditOp::FormFill {
                        values: p.values.clone(),
                        scope: p.scope,
                        strict: p.strict,
                    },
                    VerifyOperation::FormFill {
                        values: p.values,
                        scope,
                        strict: p.strict,
                    },
                ))
            }
            "image.replace" => {
                let p: ImageReplaceParams =
                    serde_json::from_value(step.params.clone()).map_err(|e| {
                        wrap_err(EngineError::new(
                            Code::InvalidRequest,
                            Stage::Request,
                            format!("invalid image.replace params: {e}"),
                        ))
                    })?;
                let input = roots.read_input(&p.image_path).map_err(&wrap_err)?;
                let image = ImageBytes::from_bytes(input.bytes.clone(), &doc.limits)
                    .map_err(|e| wrap_err(e.with_target(&p.target)))?;
                let (entry, path) = doc
                    .node(&p.target)
                    .map(|n| (n.entry.clone(), doc.doc_of(n).path(n.el)))
                    .unwrap_or_default();
                Ok((
                    EditOp::ImageReplace {
                        target: p.target,
                        image,
                    },
                    VerifyOperation::ImageReplace {
                        entry,
                        path,
                        bytes: input.bytes,
                    },
                ))
            }
            other => Err(wrap_err(EngineError::new(
                Code::InvalidRequest,
                Stage::Request,
                format!("command '{other}' is not permitted inside an edit or command.batch"),
            ))),
        }
    }

    fn handle_edit_steps(
        &mut self,
        req: &RequestEnvelope,
        steps: &[BatchStepParam],
    ) -> Result<(Value, Vec<Diagnostic>)> {
        // Charge charged resize allocations against what is actually free
        // after the current document, history and snapshots, not the
        // configured maximum.
        let edit_budget = hae_edit::EditBudget {
            remaining_memory: self
                .limits
                .max_session_memory
                .saturating_sub(self.memory_used_bytes()),
            max_response_bytes: self.limits.max_response_bytes,
        };
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        let before_version = Self::check_version(s, req.expected_version)?;

        // Only a batch has earlier steps to refer to; elsewhere `$...` is an
        // unknown nodeId like any other.
        let in_batch = req.command == "command.batch";
        let mut edit_ops = Vec::with_capacity(steps.len());
        let mut verify_ops = Vec::with_capacity(steps.len());
        for (i, step) in steps.iter().enumerate() {
            let (eop, vop) =
                Self::build_step_ops(&self.roots, &s.current.doc, i, steps.len(), step, in_batch)?;
            edit_ops.push(eop);
            verify_ops.push(vop);
        }

        let references = if in_batch {
            hae_edit::collect_step_references(&edit_ops)?
        } else {
            Vec::new()
        };
        crate::step_refs::address_created(&mut verify_ops, &references);

        // Two independent reservations: styled table/resource requests are charged
        // by the preflight, paragraph-count resizes inside the apply call.
        // Requests that use neither keep their earlier behavior.
        hae_edit::preflight_batch_budget(
            &s.current.doc,
            &edit_ops,
            &references,
            edit_budget.remaining_memory,
        )?;
        let applied: Applied =
            hae_edit::apply_batch(&s.current.doc, edit_ops, &references, edit_budget).map_err(
                |e| {
                    // The editor names the failed step only among several.
                    if in_batch && steps.len() == 1 {
                        with_details(e, json!({ "failedStep": 0 }))
                    } else {
                        e
                    }
                },
            )?;

        let is_noop =
            applied.doc.state.payload_set_sha256() == s.current.doc.state.payload_set_sha256();

        if !is_noop {
            // Independently verify candidate via hae-verify before committing
            let candidate_bytes = applied.doc.to_hwpx()?;
            let _ = verify_candidate(
                &s.current.doc.state,
                &candidate_bytes,
                &verify_ops,
                &self.limits,
            )
            .map_err(|e| unsaveable_target(&s.current.doc, steps).unwrap_or(e))?;
        }

        let used = Self::compute_memory(s, Some(&applied.doc));
        if used > self.limits.max_session_memory {
            return Err(EngineError::new(
                Code::ResourceLimit,
                Stage::Validate,
                format!(
                    "edit exceeds session memory limit ({used} bytes used, limit {} bytes)",
                    self.limits.max_session_memory
                ),
            ));
        }

        let mut diags = applied.diagnostics.clone();
        if req.dry_run {
            let outcome = if is_noop { "noop" } else { "applied" };
            let mut result = with_objects(
                with_paragraph(
                    with_structure(
                        with_form_fill(
                            with_replace_all(
                                json!({
                                        "outcome": outcome,
                                        "dryRun": true,
                                    "beforeVersion": before_version,
                                    "afterVersion": before_version,
                                    "predictedAfterVersion": if is_noop { before_version } else { before_version + 1 },
                                    "changedIds": applied.changed_ids,
                                    "resourceChanges": applied.resource_changes,
                                    "intents": applied.intents,
                                    "stale": applied.stale,
                                    "cacheRemovals": applied.cache_removals,
                                    "historyEvicted": false,
                                }),
                                &applied.replace_all,
                            ),
                            &applied.form_fill,
                        ),
                        &applied.structure,
                        true,
                    ),
                    &applied.paragraph,
                    true,
                ),
                &applied.objects,
                true,
            );
            result = with_cell_spans(result, &applied.cell_spans, true);
            crate::step_refs::report(
                &mut result,
                &mut diags,
                &applied.references,
                &applied.created_ids,
                true,
            );
            return Ok((result, diags));
        }

        if is_noop {
            let mut result = with_form_fill(
                with_replace_all(
                    json!({
                        "outcome": "noop",
                        "beforeVersion": before_version,
                        "afterVersion": before_version,
                        "changedIds": Vec::<String>::new(),
                        "resourceChanges": Vec::<hae_edit::ResourceChange>::new(),
                        "intents": Vec::<hae_edit::Intent>::new(),
                        "stale": applied.stale,
                        "cacheRemovals": applied.cache_removals,
                        "historyEvicted": false,
                    }),
                    &applied.replace_all,
                ),
                &applied.form_fill,
            );
            crate::step_refs::report(
                &mut result,
                &mut diags,
                &applied.references,
                &applied.created_ids,
                true,
            );
            return Ok((result, diags));
        }

        // Only the newest record is ever consumed: `verify_temporary_hwpx`
        // reads `last()` once the state has more than one commit, and its
        // single-entry case compares against the session baseline. Retaining
        // the earlier records cloned every pre-edit package state per commit
        // and never read them back.
        let next_steps = vec![VerifyStepRecord {
            pre_state: s.current.doc.state.clone(),
            ops: verify_ops,
        }];
        let next_state = CommittedState {
            doc: applied.doc,
            verify_steps: Arc::new(next_steps),
        };

        let mut history_evicted = false;
        let max_units = self.limits.max_history_units as usize;
        if max_units > 0 && s.undo_stack.len() >= max_units {
            s.undo_stack.remove(0);
            history_evicted = true;
        }
        s.redo_stack.clear();
        s.undo_stack.push(HistoryUnit {
            before: s.current.clone(),
            after: next_state.clone(),
            changed_ids: applied.changed_ids.clone(),
            resource_changes: applied.resource_changes.clone(),
        });
        s.current = next_state;
        s.revision += 1;

        let mut result = with_objects(
            with_paragraph(
                with_structure(
                    with_form_fill(
                        with_replace_all(
                            json!({
                                "outcome": "applied",
                                "beforeVersion": before_version,
                                "afterVersion": s.revision,
                                "changedIds": applied.changed_ids,
                                "resourceChanges": applied.resource_changes,
                                "intents": applied.intents,
                                "stale": applied.stale,
                                "cacheRemovals": applied.cache_removals,
                                "historyEvicted": history_evicted,
                            }),
                            &applied.replace_all,
                        ),
                        &applied.form_fill,
                    ),
                    &applied.structure,
                    false,
                ),
                &applied.paragraph,
                false,
            ),
            &applied.objects,
            false,
        );
        result = with_cell_spans(result, &applied.cell_spans, false);
        crate::step_refs::report(
            &mut result,
            &mut diags,
            &applied.references,
            &applied.created_ids,
            false,
        );
        Ok((result, diags))
    }

    fn handle_undo(&mut self, req: &RequestEnvelope) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        let before_version = Self::check_version(s, req.expected_version)?;
        let Some(unit) = s.undo_stack.pop() else {
            return Err(EngineError::new(
                Code::HistoryEmpty,
                Stage::Validate,
                "undo history is empty",
            ));
        };
        let changed_ids = unit.changed_ids.clone();
        let resource_changes = unit.resource_changes.clone();
        s.current = unit.before.clone();
        s.redo_stack.push(unit);
        s.revision += 1;
        Ok((
            json!({
                "outcome": "applied",
                "beforeVersion": before_version,
                "afterVersion": s.revision,
                "changedIds": changed_ids,
                "resourceChanges": resource_changes,
                "historyEvicted": false,
            }),
            Vec::new(),
        ))
    }

    fn handle_redo(&mut self, req: &RequestEnvelope) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        let before_version = Self::check_version(s, req.expected_version)?;
        let Some(unit) = s.redo_stack.pop() else {
            return Err(EngineError::new(
                Code::HistoryEmpty,
                Stage::Validate,
                "redo history is empty",
            ));
        };
        let changed_ids = unit.changed_ids.clone();
        let resource_changes = unit.resource_changes.clone();
        s.current = unit.after.clone();
        s.undo_stack.push(unit);
        s.revision += 1;
        Ok((
            json!({
                "outcome": "applied",
                "beforeVersion": before_version,
                "afterVersion": s.revision,
                "changedIds": changed_ids,
                "resourceChanges": resource_changes,
                "historyEvicted": false,
            }),
            Vec::new(),
        ))
    }

    fn handle_diff(
        &mut self,
        req: &RequestEnvelope,
        p: &DocumentDiffParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        let base_doc = match &p.base_snapshot_id {
            None => &s.initial_doc,
            Some(id) => {
                &s.snapshots
                    .get(id)
                    .ok_or_else(|| {
                        EngineError::new(
                            Code::SnapshotUnavailable,
                            Stage::Query,
                            format!("base snapshot '{id}' is unavailable"),
                        )
                    })?
                    .doc
            }
        };
        let target_doc = match &p.target_snapshot_id {
            None => &s.current.doc,
            Some(id) => {
                &s.snapshots
                    .get(id)
                    .ok_or_else(|| {
                        EngineError::new(
                            Code::SnapshotUnavailable,
                            Stage::Query,
                            format!("target snapshot '{id}' is unavailable"),
                        )
                    })?
                    .doc
            }
        };

        let mut changed_nodes = Vec::new();
        let mut created_nodes = Vec::new();
        let (base_outlines, target_outlines) = (base_doc.outlines(), target_doc.outlines());
        for b in &target_doc.nodes {
            let Some(a) = base_doc.node(&b.id) else {
                created_nodes.push(json!({"nodeId": b.id, "kind": b.kind}));
                continue;
            };
            let oa = base_outlines.outline(a);
            let ob = target_outlines.outline(b);
            let ta = base_doc.node_text(a);
            let tb = target_doc.node_text(b);
            if ta != tb || oa.media != ob.media {
                changed_nodes.push(json!({
                    "nodeId": b.id,
                    "kind": b.kind,
                    "beforeText": ta,
                    "afterText": tb,
                    "beforeMedia": oa.media,
                    "afterMedia": ob.media,
                }));
            }
        }
        let removed_nodes: Vec<Value> = base_doc
            .nodes
            .iter()
            .filter(|a| target_doc.node(&a.id).is_none())
            .map(|a| json!({"nodeId": a.id, "kind": a.kind}))
            .collect();
        let mut changed_entries = Vec::new();
        let mut media_changes = Vec::new();
        for e in &target_doc.state.entries {
            let old = base_doc.state.get(&e.name);
            if old != Some(&e.payload) {
                if e.name.starts_with("BinData/") {
                    media_changes.push(e.name.clone());
                } else {
                    changed_entries.push(e.name.clone());
                }
            }
        }
        let identical =
            base_doc.state.payload_set_sha256() == target_doc.state.payload_set_sha256();
        Ok((
            json!({
                "identical": identical,
                "changedNodes": changed_nodes,
                "createdNodes": created_nodes,
                "removedNodes": removed_nodes,
                "changedEntries": changed_entries,
                "mediaChanges": media_changes,
                "staleLayoutSections": target_doc.stale_layout,
            }),
            Vec::new(),
        ))
    }

    fn verify_temporary_hwpx(
        s: &OpenDocSession,
        limits: &Limits,
        candidate_bytes: &[u8],
    ) -> Result<()> {
        if s.current.verify_steps.is_empty() {
            let _ = verify_archive(&s.session_baseline, candidate_bytes, &[], limits)?;
            return Ok(());
        }
        if s.current.verify_steps.len() == 1 {
            let step = &s.current.verify_steps[0];
            if step.pre_state.payload_set_sha256()
                == PackageState::from_archive(&s.session_baseline).payload_set_sha256()
            {
                let _ = verify_archive(&s.session_baseline, candidate_bytes, &step.ops, limits)?;
                return Ok(());
            }
        }
        let last = s.current.verify_steps.last().unwrap();
        let _ = verify_candidate(&last.pre_state, candidate_bytes, &last.ops, limits)?;
        // Also enforce unchanged raw ZIP entry preservation against doc.original
        let cand_arch = Archive::open(candidate_bytes.to_vec(), limits)
            .map_err(|e| EngineError::new(Code::VerifyFailed, Stage::Save, e.to_string()))?;
        for old in s.current.doc.original.entries() {
            let Some(new_e) = cand_arch.get(&old.name) else {
                return Err(EngineError::new(
                    Code::VerifyFailed,
                    Stage::Save,
                    "original ZIP entry deleted",
                ));
            };
            if old.method != new_e.method {
                return Err(EngineError::new(
                    Code::VerifyFailed,
                    Stage::Save,
                    format!("ZIP method changed: {}", old.name),
                ));
            }
            if old.payload() == new_e.payload()
                && (s.current.doc.original.raw_data(&old.name) != cand_arch.raw_data(&old.name)
                    || s.current.doc.original.raw_local_header(&old.name)
                        != cand_arch.raw_local_header(&old.name))
            {
                return Err(EngineError::new(
                    Code::VerifyFailed,
                    Stage::Save,
                    format!("unchanged ZIP entry was re-encoded: {}", old.name),
                ));
            }
        }
        Ok(())
    }

    fn handle_project_save(
        &mut self,
        req: &RequestEnvelope,
        p: &ProjectSaveParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        let target_path = match (&p.path, &s.binding) {
            (Some(path), _) => PathBuf::from(path),
            (None, Some(b)) => b.path().to_path_buf(),
            (None, None) => {
                return Err(EngineError::new(
                    Code::InvalidRequest,
                    Stage::Save,
                    "first project.save requires a target path",
                ));
            }
        };
        let limits = self.limits;
        let baseline = s.session_baseline.clone();
        let steps = s.current.verify_steps.clone();
        let doc_clone = s.current.doc.clone();
        let rev = s.revision;
        let receipt = self.roots.save_project(
            &mut s.binding,
            &target_path,
            &doc_clone,
            rev,
            |cand_bytes| {
                let dummy = OpenDocSession {
                    initial_doc: doc_clone.clone(),
                    session_baseline: baseline,
                    current: CommittedState {
                        doc: doc_clone.clone(),
                        verify_steps: steps,
                    },
                    revision: rev,
                    binding: None,
                    undo_stack: Vec::new(),
                    redo_stack: Vec::new(),
                    snapshots: BTreeMap::new(),
                };
                Self::verify_temporary_hwpx(&dummy, &limits, cand_bytes)
            },
        )?;
        Ok((
            json!({
                "path": receipt.path,
                "sha256": receipt.sha256,
                "savedVersion": receipt.revision,
                "revision": s.revision,
            }),
            Vec::new(),
        ))
    }

    /// document.create: build a brand-new HWPX from the request, verify it
    /// independently, and publish it as a new file under the output root. No
    /// document is open and no revision or history changes.
    fn handle_document_create(
        &mut self,
        p: &DocumentCreateParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        let limits = self.limits;
        let paragraphs = p.paragraphs.clone().unwrap_or_default();
        let spec = hae_package::create::DocumentSpec {
            title: p.title.clone(),
            paragraphs: paragraphs.clone(),
        };
        let expected = hae_verify::CreateSpec {
            title: p.title.clone(),
            paragraphs,
        };
        let bytes = hae_package::create::create_hwpx(&spec, &limits)?;
        let receipt = self.roots.publish_new_hwpx(&p.path, &bytes, |cand| {
            let _ = hae_verify::verify_created(cand, &expected, &limits)?;
            Ok(())
        })?;
        Ok((
            json!({
                "path": receipt.path,
                "sha256": receipt.sha256,
                "bytes": bytes.len(),
                "entries": hae_package::create::CREATED_ENTRIES,
                "paragraphCount": expected.paragraphs.len().max(1),
                "title": p.title,
            }),
            Vec::new(),
        ))
    }

    fn handle_document_export(
        &mut self,
        req: &RequestEnvelope,
        p: &DocumentExportParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        let target_path = PathBuf::from(&p.path);
        let limits = self.limits;
        let baseline = s.session_baseline.clone();
        let steps = s.current.verify_steps.clone();
        let doc_clone = s.current.doc.clone();
        let rev = s.revision;
        let receipt = self
            .roots
            .export_hwpx(&target_path, &doc_clone, |cand_bytes| {
                let dummy = OpenDocSession {
                    initial_doc: doc_clone.clone(),
                    session_baseline: baseline,
                    current: CommittedState {
                        doc: doc_clone.clone(),
                        verify_steps: steps,
                    },
                    revision: rev,
                    binding: None,
                    undo_stack: Vec::new(),
                    redo_stack: Vec::new(),
                    snapshots: BTreeMap::new(),
                };
                Self::verify_temporary_hwpx(&dummy, &limits, cand_bytes)
            })?;
        Ok((
            json!({
                "path": receipt.path,
                "sha256": receipt.sha256,
                "exportedVersion": s.revision,
                "unmodifiedPassthrough": s.current.doc.is_unmodified(),
            }),
            Vec::new(),
        ))
    }

    /// document.exportText: reads the committed document and publishes one new
    /// Markdown/HTML file. The session, revision and history are not touched.
    fn handle_export_text(
        &mut self,
        req: &RequestEnvelope,
        p: &DocumentExportTextParams,
    ) -> Result<(Value, Vec<Diagnostic>)> {
        let s = Self::require_doc_mut(&mut self.open_doc, req.document_id.as_deref())?;
        if let Some(ev) = req.expected_version {
            if ev != s.revision {
                return Err(EngineError::new(
                    Code::VersionConflict,
                    Stage::Export,
                    "expectedVersion mismatch on document.exportText",
                ));
            }
        }
        let allowed: &[&str] = match p.format {
            ExportTextFormat::Markdown => &["md", "markdown"],
            ExportTextFormat::Html => &["html", "htm"],
        };
        let ext = Path::new(&p.path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        if !ext.as_deref().is_some_and(|e| allowed.contains(&e)) {
            return Err(EngineError::new(
                Code::InvalidArgument,
                Stage::Request,
                format!(
                    "path must end in .{} for this format so a text file never takes a document extension",
                    allowed.join(" or .")
                ),
            )
            .with_reason("extension_mismatch"));
        }
        let include_notes = p
            .include_notes
            .unwrap_or(crate::registry::DEFAULT_INCLUDE_NOTES);
        let exported = s.current.doc.export_text(&ExportOptions {
            format: match p.format {
                ExportTextFormat::Markdown => TextFormat::Markdown,
                ExportTextFormat::Html => TextFormat::Html,
            },
            scope: p.scope.as_deref(),
            include_notes,
            max_bytes: self.limits.max_text_export_bytes,
        })?;
        let receipt = self
            .roots
            .export_text(&p.path, exported.text.as_bytes(), s.revision)?;
        Ok((
            json!({
                "path": receipt.path,
                "format": p.format,
                "bytes": exported.text.len(),
                "sha256": receipt.sha256,
                "revision": s.revision,
                "scope": p.scope,
                "includeNotes": include_notes,
                "counts": exported.counts,
            }),
            Vec::new(),
        ))
    }
}
