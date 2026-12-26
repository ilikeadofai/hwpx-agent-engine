//! Result shapes of the commands whose results the session assembles by hand.
//!
//! These types exist only to publish `outputSchema`: the public contract
//! (docs/compatibility.md) covers exactly the fields named here. A field a
//! command does not always send has `skip_serializing_if`, which makes it
//! optional in the schema. `tests/contract.rs` runs the commands and checks the
//! real results against these schemas, undeclared fields included.
//!
//! A nodeId in a step report is nullable: a batch dry run discards what its
//! earlier steps created, and the ids of those nodes with it.

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MutationOutcome {
    Applied,
    Noop,
}

/// Fields every content change, undo and redo reports.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MutationResultShape {
    /// `noop`: the request was valid but changed nothing; no revision is added.
    pub outcome: MutationOutcome,
    pub before_version: u64,
    /// Current revision after the call; equals `beforeVersion` for a dry run.
    pub after_version: u64,
    /// The oldest undo unit was dropped to stay in the history limit.
    pub history_evicted: bool,
    /// Always present unless `reportOmitted`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<String>")]
    pub changed_ids: Option<Vec<String>>,
    /// Always present unless `reportOmitted`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<ResourceChangeShape>")]
    pub resource_changes: Option<Vec<ResourceChangeShape>>,
    /// Not sent by undo/redo.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<IntentShape>")]
    pub intents: Option<Vec<IntentShape>>,
    /// Not sent by undo/redo.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "StalenessShape")]
    pub stale: Option<StalenessShape>,
    /// Package entry -> number of cached line layouts removed. Not sent by undo/redo.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "BTreeMap<String, usize>")]
    pub cache_removals: Option<BTreeMap<String, usize>>,
    /// `true` on a dry run, otherwise absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool")]
    pub dry_run: Option<bool>,
    /// Dry run only: the revision the real call would produce.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u64")]
    pub predicted_after_version: Option<u64>,
    /// `true` when the committed edit's report did not fit in one response; only
    /// the outcome, versions and `historyEvicted` are sent then.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool")]
    pub report_omitted: Option<bool>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResourceChangeShape {
    /// Header resource or media kind, e.g. `charPr`, `paraPr`, `borderFill`.
    pub kind: String,
    pub resource_id: String,
    /// `added`, `reused` or another verb of the command.
    pub action: String,
}

/// What a step did. Only `op` and the optional fields named here are part of
/// the contract; other members (`entry`, `path`, ...) are internal detail.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IntentShape {
    pub op: String,
    /// table.geometry: [width, height] of the table.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "(u32, u32)")]
    pub table_size: Option<(u32, u32)>,
    /// table.geometry: nodeIds of the resized cells.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<String>")]
    pub changed_cells: Option<Vec<String>>,
    /// text.format: the formatted grapheme range.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "RangeShape")]
    pub range: Option<RangeShape>,
    /// text.format: languages given the requested font.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<String>")]
    pub font_languages: Option<Vec<String>>,
    /// text.format: languages whose font list lacks the face.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<String>")]
    pub font_languages_unchanged: Option<Vec<String>>,
    /// text.format: the definition used where a language lists the face twice.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<FontPickShape>")]
    pub font_picks: Option<Vec<FontPickShape>>,
    #[serde(flatten)]
    pub detail: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FontPickShape {
    pub language: String,
    pub font_id: String,
    pub font_ids: Vec<String>,
}

/// Half-open grapheme range.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct RangeShape {
    pub start: usize,
    pub end: usize,
}

/// Derived data the edit left out of date.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StalenessShape {
    pub layout_sections: Vec<String>,
    pub prv_text: bool,
    pub thumbnail: bool,
}

/// A node the step created. `nodeId` is null in a dry run.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatedNodeShape {
    pub node_id: Option<String>,
    pub kind: String,
    /// Cells only.
    pub row: Option<usize>,
    /// Cells only.
    pub col: Option<usize>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StructureStepShape {
    pub command: String,
    pub table: String,
    pub index: usize,
    pub count: usize,
    pub rows_before: usize,
    pub rows_after: usize,
    pub columns_before: usize,
    pub columns_after: usize,
    pub created: Vec<CreatedNodeShape>,
    pub removed: Vec<String>,
    /// Surviving cells whose address moved.
    pub shifted: Vec<String>,
    /// Dry run only: length of `shifted`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "usize")]
    pub shifted_count: Option<usize>,
    /// Merged cells that grew or shrank; absent when there are none.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<RespannedShape>")]
    pub respanned: Option<Vec<RespannedShape>>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RespannedShape {
    pub node_id: Option<String>,
    pub row_span: usize,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CellSpanStepShape {
    pub command: String,
    pub table: Option<String>,
    /// The surviving top-left cell.
    pub cell: Option<String>,
    pub row: usize,
    pub col: usize,
    pub row_span: usize,
    pub col_span: usize,
    pub created: Vec<CreatedNodeShape>,
    pub removed: Vec<String>,
    /// Paragraphs carried into `cell`; they keep their nodeIds.
    pub moved: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ParagraphStepShape {
    pub command: String,
    /// Package entry of the section.
    pub entry: String,
    /// Inserts only.
    pub position: Option<String>,
    pub count: usize,
    pub created: Vec<CreatedNodeShape>,
    pub removed: Vec<String>,
    /// cell.setText with a changed paragraph count: old and new index of the
    /// paragraphs that stayed. Absent when there are none.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<RetainedParagraphShape>")]
    pub retained: Option<Vec<RetainedParagraphShape>>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RetainedParagraphShape {
    pub node_id: Option<String>,
    pub from_index: usize,
    pub to_index: usize,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStepShape {
    pub command: String,
    /// Package entry of the section.
    pub entry: String,
    /// Inserts only: `before`, `after` or `into`.
    pub position: Option<String>,
    /// `into` only: nodeId of the reused cell paragraph.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub carrier: Option<String>,
    pub created: Vec<CreatedNodeShape>,
    pub removed: Vec<String>,
}

/// Result of the four table structure commands.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TableStructureResultShape {
    #[serde(flatten)]
    pub mutation: MutationResultShape,
    /// One entry per step. Always present unless `reportOmitted`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<StructureStepShape>")]
    pub structure: Option<Vec<StructureStepShape>>,
}

/// Result of `cell.merge`/`cell.split`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CellSpanResultShape {
    #[serde(flatten)]
    pub mutation: MutationResultShape,
    /// One entry per step. Always present unless `reportOmitted`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<CellSpanStepShape>")]
    pub cell_spans: Option<Vec<CellSpanStepShape>>,
}

/// Result of `paragraph.insert`/`paragraph.delete`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ParagraphStructureResultShape {
    #[serde(flatten)]
    pub mutation: MutationResultShape,
    /// One entry per step. Always present unless `reportOmitted`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<ParagraphStepShape>")]
    pub paragraph: Option<Vec<ParagraphStepShape>>,
}

/// Result of `cell.setText`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CellSetTextResultShape {
    #[serde(flatten)]
    pub mutation: MutationResultShape,
    /// Only with `allowParagraphCountChange`: what was created, removed and kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<ParagraphStepShape>")]
    pub paragraph: Option<Vec<ParagraphStepShape>>,
}

/// Result of `table.insert`/`table.delete`/`image.insert`/`equation.insert`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStructureResultShape {
    #[serde(flatten)]
    pub mutation: MutationResultShape,
    /// One entry per step. Always present unless `reportOmitted`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<ObjectStepShape>")]
    pub objects: Option<Vec<ObjectStepShape>>,
}

/// What one `text.replaceAll` did. Ranges are grapheme ranges of the paragraph
/// before the command.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceAllReportShape {
    pub find: String,
    pub replacement: String,
    pub scope: Option<String>,
    pub max_matches: usize,
    pub replacement_count: usize,
    pub paragraph_count: usize,
    pub skipped_count: usize,
    pub skipped: Vec<SkippedMatchesShape>,
    /// The first 200 replacements in document order.
    pub matches: Vec<MatchShape>,
    pub matches_truncated: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkippedMatchesShape {
    /// `crosses_control`, `grapheme_boundary`, `unsupported_markup` or
    /// `paragraph_not_editable`.
    pub reason: String,
    pub count: usize,
    /// The first 50.
    pub locations: Vec<LocationShape>,
    pub locations_truncated: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocationShape {
    pub node_id: Option<String>,
    pub range: RangeShape,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MatchShape {
    pub node_id: Option<String>,
    pub range: RangeShape,
    pub before: String,
    pub after: String,
}

/// Result of `text.replaceAll`: the edit fields plus the report, which is
/// always present unless `reportOmitted`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ReplaceAllResultShape {
    #[serde(flatten)]
    pub mutation: MutationResultShape,
    #[serde(flatten)]
    pub report: Option<ReplaceAllReportShape>,
}

/// What one `form.fill` did.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FormFillReportShape {
    pub strict: bool,
    pub scope: Option<String>,
    pub filled: Vec<FilledShape>,
    pub skipped: Vec<SkippedLabelShape>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FilledShape {
    pub label: String,
    pub value: String,
    pub node_id: Option<String>,
    /// Package entry of the section.
    pub entry: String,
    /// Element path inside `entry`; internal detail, not a stable address.
    pub path: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkippedLabelShape {
    pub label: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Value")]
    pub detail: Option<Value>,
}

/// Result of `form.fill`: the edit fields plus the report, which is always
/// present unless `reportOmitted`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct FormFillResultShape {
    #[serde(flatten)]
    pub mutation: MutationResultShape,
    #[serde(flatten)]
    pub report: Option<FormFillReportShape>,
}

/// Result of `command.batch`. Each report is present when a step has one.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandBatchResultShape {
    #[serde(flatten)]
    pub mutation: MutationResultShape,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<StructureStepShape>")]
    pub structure: Option<Vec<StructureStepShape>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<CellSpanStepShape>")]
    pub cell_spans: Option<Vec<CellSpanStepShape>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<ParagraphStepShape>")]
    pub paragraph: Option<Vec<ParagraphStepShape>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<ObjectStepShape>")]
    pub objects: Option<Vec<ObjectStepShape>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<ReplaceAllReportShape>")]
    pub replace_all: Option<Vec<ReplaceAllReportShape>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<FormFillReportShape>")]
    pub form_fill: Option<Vec<FormFillReportShape>>,
    /// Only when a step used `$steps[N]...`, in step order.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<StepReferenceShape>")]
    pub references: Option<Vec<StepReferenceShape>>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepReferenceShape {
    pub step: usize,
    pub reference: String,
    /// Null when nothing was committed (dry run, no-op).
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CommandListResultShape {
    pub commands: Vec<crate::registry::CommandDescriptor>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentOpenResultShape {
    pub document_id: String,
    pub revision: u64,
    pub editable: bool,
    pub readonly_reasons: Vec<String>,
    pub node_count: usize,
    /// Path of the `.hwpwork` project, null for a plain document.
    pub bound_project_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentCloseResultShape {
    pub closed_document_id: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HistoryClearResultShape {
    /// False when there was no history to clear.
    pub control_changed: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotResultShape {
    pub snapshot_id: String,
    pub revision: u64,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotReleaseResultShape {
    pub control_changed: bool,
    pub snapshot_id: String,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentDiffResultShape {
    pub identical: bool,
    pub changed_nodes: Vec<ChangedNodeShape>,
    pub created_nodes: Vec<NodeRefShape>,
    pub removed_nodes: Vec<NodeRefShape>,
    /// Package entries other than media.
    pub changed_entries: Vec<String>,
    pub media_changes: Vec<String>,
    pub stale_layout_sections: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NodeRefShape {
    pub node_id: String,
    pub kind: hae_model::Kind,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangedNodeShape {
    pub node_id: String,
    pub kind: hae_model::Kind,
    pub before_text: String,
    pub after_text: String,
    /// Pictures only.
    pub before_media: Option<String>,
    /// Pictures only.
    pub after_media: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSaveResultShape {
    pub path: String,
    pub sha256: String,
    pub saved_version: u64,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentExportResultShape {
    pub path: String,
    pub sha256: String,
    /// The revision that was written.
    pub exported_version: u64,
    /// The file is byte-identical to the opened original.
    pub unmodified_passthrough: bool,
}

/// One XML attribute as stored: absent is null with source `unspecified`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ExplicitValueShape {
    /// Integer for numeric attributes, otherwise the raw text.
    pub value: Option<NumberOrText>,
    /// `explicit` or `unspecified`.
    pub source: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum NumberOrText {
    Number(u64),
    Text(String),
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SectionPageResultShape {
    pub document_id: String,
    pub revision: u64,
    pub scope: String,
    pub section_index: usize,
    pub landscape: ExplicitValueShape,
    pub width: ExplicitValueShape,
    pub height: ExplicitValueShape,
    pub gutter_type: ExplicitValueShape,
    pub text_direction: ExplicitValueShape,
    pub space_columns: ExplicitValueShape,
    /// `header`, `footer`, `gutter`, `left`, `right`, `top`, `bottom`.
    pub margins: BTreeMap<String, ExplicitValueShape>,
    /// `pageStartsOn`, `page`, `pic`, `tbl`, `equation`.
    pub start_num: BTreeMap<String, ExplicitValueShape>,
    /// The `hp:visibility` attributes, e.g. `hideFirstHeader`.
    pub visibility: BTreeMap<String, ExplicitValueShape>,
    /// `lineGrid`, `charGrid`, `wonggojiFormat`.
    pub grid: BTreeMap<String, ExplicitValueShape>,
    pub notes: Vec<String>,
}

/// Previews are renderer estimates. `metadata` describes the renderer and is
/// not part of the contract beyond being an object.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentPreviewResultShape {
    pub document_id: String,
    pub revision: u64,
    /// `rendered`, `partial` or `failed`.
    pub status: String,
    pub coverage: String,
    pub page_count: usize,
    pub pages: Vec<PreviewPageShape>,
    pub metadata: Map<String, Value>,
    pub stale_layout_sections: Vec<String>,
    pub render_millis: u64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PreviewPageShape {
    /// 1-based.
    pub page: u32,
    /// `rendered` or `incomplete`.
    pub status: String,
    pub delivery: PreviewDeliveryShape,
    pub svg_sha256: String,
    pub svg_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PreviewPngShape")]
    pub png: Option<PreviewPngShape>,
    /// SVG text delivered inline.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub svg: Option<String>,
    /// SVG written as a file under the output root.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PreviewFileShape")]
    pub svg_artifact: Option<PreviewFileShape>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub omitted: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub png_error: Option<String>,
}

/// `inline`, `artifact`, `failed`, `omitted` or `not_requested` per format.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PreviewDeliveryShape {
    pub png: String,
    pub svg: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub reason: Option<String>,
}

/// Holds `base64` when inline or `path` when written under the output root.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PreviewPngShape {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub base64: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub path: Option<String>,
    pub sha256: Option<String>,
    pub bytes: usize,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PreviewFileShape {
    pub path: String,
    pub sha256: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentLayoutMapResultShape {
    pub document_id: String,
    pub revision: u64,
    pub layout_id: String,
    /// Hashes and versions `layoutId` was computed from.
    pub identity: Map<String, Value>,
    /// Always 1.
    pub page_base: u32,
    pub page_count: usize,
    pub source: String,
    /// Always `not_checked`.
    pub native_comparison: String,
    pub sections: Vec<Map<String, Value>>,
    pub pages: Vec<LayoutPageShape>,
    /// Paragraph flag -> how many paragraphs set it and what the renderer does.
    pub render_flags: BTreeMap<String, RenderFlagShape>,
    pub total_segments: usize,
    pub segments: Vec<LayoutSegmentShape>,
    pub next_cursor: Option<String>,
    pub segments_complete: bool,
    pub unmapped: Vec<LayoutUnmappedShape>,
    pub unmapped_total: usize,
    pub unmapped_truncated: bool,
    pub unmapped_next_cursor: Option<String>,
    pub unmapped_groups: Vec<LayoutUnmappedGroupShape>,
    pub unmapped_groups_truncated: bool,
    pub unmapped_complete: bool,
    pub complete: bool,
    pub all_nodes_mapped: bool,
    pub notes: Vec<Map<String, Value>>,
    /// Only with `nodeIds`: nodeId -> its pages, or why it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "BTreeMap<String, LayoutNodeShape>")]
    pub by_node: Option<BTreeMap<String, LayoutNodeShape>>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LayoutPageShape {
    /// 1-based physical page.
    pub page: u32,
    pub section: usize,
    /// The renderer's own number; not a printed page number.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "i64")]
    pub rhwp_page_number: Option<i64>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct RenderFlagShape {
    pub paragraphs: usize,
    /// `ignored`, `honored` or `unverified`.
    pub renderer: String,
}

/// Line fields are for paragraphs and are absent with `lines: false`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LayoutSegmentShape {
    pub node_id: String,
    pub kind: String,
    pub page: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32")]
    pub column: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32")]
    pub start_line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32")]
    pub end_line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32")]
    pub total_lines: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool")]
    pub line_count_verified: Option<bool>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LayoutUnmappedShape {
    pub node_id: String,
    pub kind: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LayoutUnmappedGroupShape {
    pub kind: String,
    pub reason: String,
    pub count: usize,
    pub sample_node_ids: Vec<String>,
    pub sample_truncated: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LayoutNodeShape {
    /// `mapped` or `unmapped`.
    pub status: String,
    /// Mapped nodes only.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<u32>")]
    pub pages: Option<Vec<u32>>,
    /// Mapped nodes only.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<LayoutSegmentShape>")]
    pub segments: Option<Vec<LayoutSegmentShape>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub kind: Option<String>,
    /// Unmapped nodes only.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub reason: Option<String>,
}
