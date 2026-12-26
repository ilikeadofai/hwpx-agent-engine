//! Single-source command registry and JSON Schema definitions (spec §6, plan 1-17).

use crate::layout_map::DocumentLayoutMapParams;
use hae_diag::{Code, EngineError, Result, Stage};
use schemars::{
    generate::SchemaSettings,
    transform::{RecursiveTransform, RestrictFormats},
    JsonSchema, Schema,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

fn is_false(value: &bool) -> bool {
    !*value
}

pub use hae_model::query::{
    ColumnSettings, DocumentStatsParams, DocumentStatsResult, NoteItem, NoteListParams,
    NoteListResult, PageMargin, PageSettings, SectionInfo, SectionListParams, SectionListResult,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CommandCategory {
    Introspection,
    Lifecycle,
    Query,
    Mutation,
    History,
    Snapshot,
    Persistence,
    Preview,
}

/// Version of the command-descriptor contract (`command.list`/`command.describe`).
/// It is deliberately independent of the engine package version: bump it only when
/// the descriptor shape or its compatibility rules change (see docs/decisions/versioning.md).
/// 0.3.0 adds the `annotations` hints to the 0.2.0 shape; the field set is otherwise additive.
pub const REGISTRY_SCHEMA_VERSION: &str = "0.3.0";

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandDescriptor {
    pub schema_version: &'static str,
    pub name: &'static str,
    pub cli_name: &'static str,
    pub mcp_tool_name: &'static str,
    pub summary: &'static str,
    pub category: CommandCategory,
    pub mutates_content: bool,
    pub annotations: ToolAnnotations,
    pub requires_document: bool,
    pub requires_expected_version: bool,
    pub uses_request_sequence: bool,
    pub supports_dry_run: bool,
    pub records_history: bool,
    pub supported_in_stage1: bool,
    /// Available with the current adapter configuration. Runtime discovery
    /// updates preview availability without changing historical stage metadata.
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsupported_reason: Option<&'static str>,
    pub input_schema: Value,
    pub output_schema: Value,
}

/// Conservative MCP hints, generated alongside command policies in the registry.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmptyParams {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommandDescribeParams {
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentOpenParams {
    pub path: String,
}

/// HWP5 inspection reads a file directly: no open document is required and the
/// file is never modified.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Hwp5InspectParams {
    /// Path to a legacy HWP 5.0 (`.hwp`) file inside the input root.
    pub path: String,
    /// Cursor from a previous reply's `nextCursor` (bound to the file SHA-256).
    #[serde(default)]
    pub cursor: Option<String>,
    /// Page size for `paragraphs` (default 100, clamped to 1..=500).
    #[schemars(range(min = 1, max = 500))]
    #[serde(default)]
    pub limit: Option<usize>,
    /// Maximum characters of each paragraph preview (default 120, 1..=1000).
    #[schemars(range(min = 1, max = 1000))]
    #[serde(default)]
    pub preview_chars: Option<usize>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Hwp5FileHeaderShape {
    pub version: String,
    pub compressed: bool,
    pub encrypted: bool,
    pub distribution: bool,
    pub drm: bool,
    pub properties: u32,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Hwp5SectionShape {
    pub index: usize,
    pub paragraph_count: u64,
    pub char_count: u64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Hwp5ParagraphShape {
    pub section_index: usize,
    pub paragraph_index: u64,
    pub level: u16,
    pub char_count: u64,
    pub preview: String,
    pub preview_truncated: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Hwp5InspectResultShape {
    pub path: String,
    pub sha256: String,
    pub file_header: Hwp5FileHeaderShape,
    pub section_count: usize,
    pub paragraph_count: u64,
    pub char_count: u64,
    pub sections: Vec<Hwp5SectionShape>,
    pub paragraphs: Vec<Hwp5ParagraphShape>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentInspectParams {
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ElementQueryParams {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub text_contains: Option<String>,
    #[serde(default)]
    pub ancestor: Option<String>,
    #[serde(default)]
    pub table: Option<String>,
    #[serde(default)]
    pub row: Option<u32>,
    #[serde(default)]
    pub col: Option<u32>,
    /// Add the full text to paragraph matches and, as `paragraphs`, to cell
    /// matches. The reply is paged; follow `nextCursor` until it is null.
    #[serde(default)]
    pub include_text: bool,
    /// Page size (default 100). Giving it pages the reply even without
    /// `includeText`; a page may hold fewer matches to stay in the size limit.
    #[schemars(range(min = 1, max = 500))]
    #[serde(default)]
    pub limit: Option<usize>,
    /// `revision:offset` cursor from the previous reply's `nextCursor` (or from a
    /// `textContinuation`); repeat the other arguments unchanged.
    #[serde(default)]
    pub cursor: Option<String>,
}

/// Shared paging + subtree scope for read-only list views.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkListParams {
    /// `revision:offset` cursor from the previous reply's `nextCursor`.
    #[serde(default)]
    pub cursor: Option<String>,
    /// Page size (default 100, clamped to 1..=500).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Optional nodeId; only that node and its descendants are listed.
    #[serde(default)]
    pub scope: Option<String>,
}

/// Same paging/scope contract as `LinkListParams`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrackChangeListParams {
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub scope: Option<String>,
}

/// Same paging/scope contract as `LinkListParams` (bookmark markers).
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BookmarkListParams {
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub scope: Option<String>,
}

/// Same paging/scope contract as `LinkListParams` (memo controls).
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoListParams {
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ElementGetParams {
    pub target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextRangeParam {
    pub start: usize,
    pub end: usize,
}

/// Header resources; count actual XML reference occurrences, not characters.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StyleListParams {
    pub kind: Option<hae_model::resource_query::ResourceKind>,
    #[schemars(range(min = 1, max = 500))]
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableGetParams {
    /// Section or paragraph nodeId.
    pub scope: Option<String>,
    /// One table nodeId; if scope is given it must contain this table.
    pub table: Option<String>,
    #[schemars(range(min = 1, max = 500))]
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PictureListParams {
    /// Section or paragraph nodeId; duplicate-media references remain document-wide.
    pub scope: Option<String>,
    #[schemars(range(min = 1, max = 500))]
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PagedQueryResult<T> {
    pub document_id: String,
    pub revision: u64,
    pub items: Vec<T>,
    pub total: usize,
    pub next_cursor: Option<String>,
}
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StyleListResult {
    #[serde(flatten)]
    pub page: PagedQueryResult<hae_model::resource_query::StyleResource>,
    pub unresolved_reference_count: usize,
    pub unresolved_body_reference_count: usize,
    pub unresolved_examples: Vec<hae_model::resource_query::UnresolvedReference>,
    pub unresolved_examples_truncated: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Controls {
    #[default]
    Reject,
    Preserve,
}
impl Controls {
    pub fn preserving(self) -> bool {
        matches!(self, Self::Preserve)
    }
}

/// Side of an explicitly named control where new text is inserted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TextPlacement {
    Before,
    After,
}

/// Explicit zero-length insertion anchored at one control piece. `control` is
/// the 0-based ordinal among the paragraph's control pieces in text order
/// (native tabs, line breaks, objects and other non-text controls).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextInsertAtParam {
    pub control: usize,
    pub placement: TextPlacement,
}

/// Placement of surviving covered controls relative to replacement text when
/// `controls=preserve` replaces a range that crosses controls.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ControlsPlacement {
    /// Backwards-compatible default: the first covered text fragment receives
    /// the new text, so covered controls that followed it stay after the text.
    #[default]
    AfterText,
    /// Put the new text after the last covered control, so every surviving
    /// covered control precedes it.
    BeforeText,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextReplaceParams {
    #[serde(default)]
    pub controls: Controls,
    pub target: String,
    /// Grapheme range. Supply exactly one of `range` or `insertAt`.
    #[serde(default)]
    pub range: Option<TextRangeParam>,
    pub text: String,
    /// Explicit insertion before/after an existing control; requires `text`.
    #[serde(default)]
    pub insert_at: Option<TextInsertAtParam>,
    /// Where surviving covered controls go relative to the inserted text.
    #[serde(default)]
    pub controls_placement: ControlsPlacement,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldListParams {
    #[serde(default)]
    pub scope: Option<String>,
    /// Paging cursor from a previous `nextCursor` (`revision:index`).
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldSetTextParams {
    pub target: String,
    pub text: String,
    pub name: Option<String>,
    pub fieldid: Option<String>,
    pub occurrence: Option<usize>,
}
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FieldListResultShape {
    pub document_id: String,
    pub revision: u64,
    pub fields: Vec<hae_model::fields::FieldInfo>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CharScriptParam {
    Superscript,
    Subscript,
    Normal,
}
/// Character properties are deliberately bounded; raw fontRef ids are not accepted.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CharPropsParam {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strikeout: Option<bool>,
    #[schemars(range(min = 100, max = 100000))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height_hwpunit: Option<u32>,
    #[schemars(regex(pattern = r"^#[0-9A-Fa-f]{6}$"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_color: Option<String>,
    /// Exact face name of a font the document already defines (style.list kind=fontFace).
    #[schemars(length(min = 1))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// superscript and subscript replace each other; normal removes both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<CharScriptParam>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextFormatParams {
    pub target: String,
    /// Half-open grapheme range; omit it to format the whole paragraph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRangeParam>,
    pub props: CharPropsParam,
    #[serde(default)]
    pub controls: Controls,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableSetColumnWidthsParams {
    pub target: String,
    pub widths: Option<Vec<u32>>,
    pub width: Option<u32>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableSetRowHeightsParams {
    pub target: String,
    pub heights: Option<Vec<u32>>,
    pub height: Option<u32>,
}
macro_rules! structure_params {
    ($($name:ident),*) => {$(
        /// `index` is the 0-based address the first new line gets (insert) or
        /// the first line removed (delete); `count` defaults to 1.
        #[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        pub struct $name {
            pub target: String,
            pub index: usize,
            pub count: Option<usize>,
        }
    )*};
}
structure_params!(
    TableInsertRowParams,
    TableDeleteRowParams,
    TableInsertColumnParams,
    TableDeleteColumnParams
);
/// `position` is `before` or `after`; `text` defaults to an empty paragraph.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParagraphInsertParams {
    pub target: String,
    pub position: String,
    pub text: Option<String>,
    pub count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_from: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParagraphDeleteParams {
    pub target: String,
    pub count: Option<usize>,
}
/// Native paragraph-alignment enum for per-column table alignment. Values map
/// directly to `hh:align/@horizontal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TableColumnAlign {
    #[serde(alias = "left")]
    Left,
    #[serde(alias = "right")]
    Right,
    #[serde(alias = "center")]
    Center,
    #[serde(alias = "justify")]
    Justify,
    #[serde(alias = "distribute")]
    Distribute,
    #[serde(alias = "distributeSpace")]
    DistributeSpace,
}

/// Vertical position of cell text, `hp:subList/@vertAlign`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CellVerticalAlign {
    #[serde(alias = "top")]
    Top,
    #[serde(alias = "center")]
    Center,
    #[serde(alias = "bottom")]
    Bottom,
}

impl CellVerticalAlign {
    pub(crate) fn split(self) -> (hae_edit::VerticalAlign, hae_verify::VerticalAlign) {
        match self {
            Self::Top => (hae_edit::VerticalAlign::Top, hae_verify::VerticalAlign::Top),
            Self::Center => (
                hae_edit::VerticalAlign::Center,
                hae_verify::VerticalAlign::Center,
            ),
            Self::Bottom => (
                hae_edit::VerticalAlign::Bottom,
                hae_verify::VerticalAlign::Bottom,
            ),
        }
    }
}

impl TableColumnAlign {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Center => "center",
            Self::Justify => "justify",
            Self::Distribute => "distribute",
            Self::DistributeSpace => "distribute_space",
        }
    }
}

/// `table.insert`: one new carrier paragraph and a rectangular HWPUNIT table.
/// `cells` is omitted/empty for a blank grid or an array of `rows` arrays with
/// `columns` strings each (at most 1024 cells). All style fields are
/// optional; `headerRows` is style-only and never enables page-repeat headers.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableInsertParams {
    pub target: String,
    pub position: String,
    pub rows: u32,
    pub columns: u32,
    pub width: u32,
    pub row_height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cells: Option<Vec<Vec<String>>>,
    /// Number of leading rows to style (bold/shading/alignment). `0` is a
    /// no-op; a value greater than `rows` is refused. This is NOT a native
    /// repeated-header row count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_rows: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_background: Option<String>,
    /// Common native `hh:charPr/@height` in 1/100 pt (100..=100000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_height_hwpunit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_align: Option<Vec<TableColumnAlign>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_align: Option<CellVerticalAlign>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_fill_id: Option<BorderFillId>,
    /// Explicit permission to append validated header resources. Default
    /// `false`; without it, only existing matching resources are referenced.
    /// A `false` value is omitted when the input struct is serialized, so the
    /// legacy command surface keeps its previous shape.
    #[serde(default, skip_serializing_if = "is_false")]
    pub create_resources: bool,
}
/// `table.delete`: remove only the target table's XML subtree.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableDeleteParams {
    pub target: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EquationInsertParams {
    pub target: String,
    pub position: String,
    pub script: String,
    pub width: u32,
    pub height: u32,
}
/// Default `baseUnit` for `equation.measure`, matching the value
/// `equation.insert` writes into every new equation.
fn default_base_unit() -> u32 {
    1000
}
/// Largest accepted `baseUnit` for `equation.measure`; the measured box and the
/// base unit share the HWPUNIT bound used by `equation.insert`.
pub(crate) const MAX_EQUATION_BASE_UNIT: u32 = 1_000_000;
/// `equation.measure`: read-only, document-free measurement of a bounded HWP
/// equation script. `baseUnit` defaults to 1000 and must be positive and
/// `<= 1000000`, matching the value `equation.insert` will write.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EquationMeasureParams {
    pub script: String,
    #[serde(default = "default_base_unit")]
    pub base_unit: u32,
}
/// Result of `equation.measure`: a renderer-consistent suggested HWPUNIT box
/// (`1..=1000000`), never a heuristic estimate. `nativeComparison` is always
/// `"not_checked"` — this is not a Hancom Office sizing claim.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EquationMeasureResultShape {
    pub width: u32,
    pub height: u32,
    pub base_unit: u32,
    /// Measurement origin; `"rhwp"` for the configured renderer oracle.
    pub source: String,
    /// Renderer provenance: name, version, binary/probe/output SHA-256, commit,
    /// sandbox metadata and the emitted font.
    pub renderer: Value,
    /// Always `"not_checked"`: renderer-consistent only, no native comparison.
    pub native_comparison: String,
}
/// `image.insert`: read `path` once under the input root and freeze the bytes.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageInsertParams {
    pub target: String,
    pub position: String,
    pub path: String,
    pub width: u32,
    pub height: u32,
}
/// `document.create` needs no open document: it builds a new package and
/// publishes it under the output root.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentCreateParams {
    pub path: String,
    pub paragraphs: Option<Vec<String>>,
    pub title: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CellSetSizeParams {
    pub target: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}
/// What `cell.merge` does with the content of the cells it absorbs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum MergeContentParam {
    #[default]
    Refuse,
    Append,
    Discard,
}
/// `row`/`col` is the 0-based address of the area's top-left cell in the table
/// `target`; `rowSpan`/`colSpan` is its extent in rows and columns.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CellMergeParams {
    pub target: String,
    pub row: usize,
    pub col: usize,
    pub row_span: usize,
    pub col_span: usize,
    #[serde(default)]
    pub content: MergeContentParam,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CellSplitParams {
    pub target: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum BorderFillId {
    String(String),
    Number(u32),
}
impl BorderFillId {
    pub fn value(&self) -> String {
        match self {
            Self::String(s) => s.clone(),
            Self::Number(n) => n.to_string(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CellMarginParam {
    pub left: Option<u32>,
    pub right: Option<u32>,
    pub top: Option<u32>,
    pub bottom: Option<u32>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CellSetFormatParams {
    pub target: String,
    pub border_fill_id: Option<BorderFillId>,
    pub background: Option<String>,
    pub cell_margin: Option<CellMarginParam>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_align: Option<CellVerticalAlign>,
    /// Explicit permission to append one validated borderFill when no existing
    /// resource matches the requested background. Default `false`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub create_resources: bool,
}

fn vertical_align_schema(description: &str) -> serde_json::Value {
    serde_json::json!({
        "type":["string","null"],
        "enum":["TOP","CENTER","BOTTOM","top","center","bottom",null],
        "description":description
    })
}

pub(crate) fn reject_structure_change(name: &str) -> Result<()> {
    // `table.insertRow`/`deleteRow`/`insertColumn`/`deleteColumn` exist (0.3);
    // these spellings and the plural/bulk forms do not.
    if matches!(
        name,
        "table.addRow"
            | "table.addColumn"
            | "table.insertRows"
            | "table.deleteRows"
            | "table.insertColumns"
            | "table.deleteColumns"
            | "table.addRows"
            | "table.addColumns"
            | "table.removeRow"
            | "table.removeColumn"
            | "table.removeRows"
            | "table.removeColumns"
    ) {
        return Err(EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            "no such table structure command; use table.insertRow, table.deleteRow, table.insertColumn or table.deleteColumn with index and count",
        )
        .with_reason("structure_change_unsupported"));
    }
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SectionSetPageParams {
    pub scope: Option<String>,
    pub section_index: Option<usize>,
    #[schemars(regex(pattern = r"^(NARROWLY|WIDELY)$"))]
    pub landscape: Option<String>,
    #[schemars(range(min = 1))]
    pub width: Option<u32>,
    #[schemars(range(min = 1))]
    pub height: Option<u32>,
    #[schemars(regex(pattern = r"^(LEFT_ONLY|LEFT_RIGHT|TOP_BOTTOM)$"))]
    pub gutter_type: Option<String>,
    pub margins: Option<Margins>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Margins {
    pub left: Option<u32>,
    pub right: Option<u32>,
    pub top: Option<u32>,
    pub bottom: Option<u32>,
    pub header: Option<u32>,
    pub footer: Option<u32>,
    pub gutter: Option<u32>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SectionSetPageNumberingParams {
    pub scope: Option<String>,
    pub section_index: Option<usize>,
    #[schemars(regex(pattern = r"^(BOTH|EVEN|ODD)$"))]
    pub page_starts_on: Option<String>,
    pub page: Option<u32>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SectionSetVisibilityParams {
    pub scope: Option<String>,
    pub section_index: Option<usize>,
    pub hide_first_header: Option<bool>,
    pub hide_first_footer: Option<bool>,
    pub hide_first_page_num: Option<bool>,
    pub hide_first_empty_line: Option<bool>,
    pub show_line_number: Option<bool>,
    #[schemars(regex(pattern = r"^(SHOW_ALL|HIDE_ALL|SHOW_FIRST|HIDE_FIRST)$"))]
    pub border: Option<String>,
    #[schemars(regex(pattern = r"^(SHOW_ALL|HIDE_ALL|SHOW_FIRST|HIDE_FIRST)$"))]
    pub fill: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SectionGetPageParams {
    pub scope: Option<String>,
    pub section_index: Option<usize>,
}

/// Exact-match search and replace over the document or one subtree.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextReplaceAllParams {
    /// Non-empty text to find, compared by exact Unicode codepoints.
    pub find: String,
    /// Replacement (no tabs or line breaks); may be empty to delete matches.
    pub text: String,
    /// Optional nodeId; only that node (if a paragraph) and its descendant
    /// paragraphs, including table cells, are searched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Reject before committing when more replaceable matches exist
    /// (default 1000, at most 10000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_matches: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LineSpacingParam {
    pub kind: String,
    pub value: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParagraphFormatParams {
    pub target: String,
    #[serde(default)]
    pub alignment: Option<String>,
    #[serde(default)]
    pub line_spacing: Option<LineSpacingParam>,
    #[serde(default)]
    pub keep_with_next: Option<bool>,
    #[serde(default)]
    pub keep_lines: Option<bool>,
    #[serde(default)]
    pub widow_orphan: Option<bool>,
    #[serde(default)]
    pub page_break_before: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_saturating"
    )]
    pub margin_left: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_saturating"
    )]
    pub margin_right: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_saturating"
    )]
    pub indent: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_saturating"
    )]
    pub spacing_before: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_saturating"
    )]
    pub spacing_after: Option<i64>,
}

/// An integer literal too large for `i64` becomes the nearest `i64`, so the
/// range check of the command answers it with the field name.
fn deserialize_saturating<'de, D>(deserializer: D) -> std::result::Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let Some(n) = Option::<serde_json::Number>::deserialize(deserializer)? else {
        return Ok(None);
    };
    if let Some(v) = n.as_i64() {
        return Ok(Some(v));
    }
    let text = n.to_string();
    let digits = text.strip_prefix('-').unwrap_or(&text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(serde::de::Error::custom("expected an integer"));
    }
    Ok(Some(if text.starts_with('-') {
        i64::MIN
    } else {
        i64::MAX
    }))
}

fn deserialize_paragraph_sources<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Vec<usize>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // An explicit JSON null is not the same as an omitted optional array: the
    // contract publishes `paragraphSources` as an array, so null is refused
    // instead of silently becoming the default-donor form.
    Vec::<usize>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CellSetTextParams {
    #[serde(default)]
    pub controls: Controls,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paragraphs: Option<Vec<String>>,
    /// Explicit opt-in for a result paragraph count different from the source
    /// cell. Omitted/false keeps the legacy exact-count contract.
    #[serde(default)]
    pub allow_paragraph_count_change: bool,
    /// Per-result 0-based donor index into the cell's paragraph list BEFORE
    /// this step (the ORIGINAL list for a single command).
    /// Requires `allowParagraphCountChange: true`; length must equal
    /// `paragraphs.length`; every entry must be in `0..sourceParagraphCount`;
    /// the array has 1..=1024 items. Explicit JSON null is refused rather than
    /// treated as an omitted array.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_paragraph_sources"
    )]
    pub paragraph_sources: Option<Vec<usize>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParagraphSetStyleParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<String>>,
    pub style_id: u32,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FitModeParam {
    Contain,
    Cover,
    Stretch,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageFitParams {
    pub target: String,
    pub mode: FitModeParam,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum HeaderKindParam {
    Header,
    Footer,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HeaderSetTextParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub kind: HeaderKindParam,
    #[serde(default)]
    pub paragraph_index: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageReplaceParams {
    pub target: String,
    pub image_path: String,
}

fn strict_default() -> bool {
    true
}

/// Label → value form fill over the document, one table, or one section.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FormFillParams {
    /// Label cell text (exact codepoints) → value for the adjacent empty cell.
    pub values: BTreeMap<String, String>,
    /// Optional table or section nodeId; default searches every table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// true (default) rejects every label when one fails; false fills the
    /// resolvable labels and reports the rest.
    #[serde(default = "strict_default")]
    pub strict: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BatchStepParam {
    pub command: String,
    /// Parameters of `command`. A nodeId field (`target`, `targets`, `scope`)
    /// may instead name an element an earlier step of this batch creates:
    /// `$steps[N].<selector>`, N the 0-based step index. Selectors:
    /// `paragraph[i]` (paragraph.insert), `table`, `cell[r][c]`,
    /// `cell[r][c].paragraph[i]` (table.insert), `equation`, `picture`, and
    /// `carrier` (the new paragraph holding an inserted object).
    #[schemars(with = "std::collections::BTreeMap<String, Value>")]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommandBatchParams {
    pub steps: Vec<BatchStepParam>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotCreateParams {
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotReleaseParams {
    pub snapshot_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentDiffParams {
    #[serde(default)]
    pub base_snapshot_id: Option<String>,
    #[serde(default)]
    pub target_snapshot_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentPreviewParams {
    /// 1-based pages to return inline; default `[1]`.
    #[serde(default)]
    pub pages: Option<Vec<u32>>,
    /// Include each returned page's PNG as base64 (default true).
    #[serde(default)]
    pub include_png: Option<bool>,
    /// Include each returned page's checked SVG text (default false).
    #[serde(default)]
    pub include_svg: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectSaveParams {
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentExportParams {
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ExportTextFormat {
    Markdown,
    Html,
}

/// `document.exportText`: write the document as Markdown or HTML to a new file.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentExportTextParams {
    /// New file under `--output-root` (absolute path; never overwritten).
    /// Must end in `.md`/`.markdown` for `markdown` or `.html`/`.htm` for `html`.
    pub path: String,
    pub format: ExportTextFormat,
    /// Section nodeId; only that section is exported. Default: every section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Include footnotes and endnotes (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_notes: Option<bool>,
}

/// Result of `document.exportText`; the text itself is only in the file.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExportTextResultShape {
    pub path: String,
    pub format: ExportTextFormat,
    pub bytes: u64,
    pub sha256: String,
    /// Document revision that was read; unchanged by this command.
    pub revision: u64,
    pub scope: Option<String>,
    pub include_notes: bool,
    pub counts: hae_model::export_text::ExportCounts,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MutationResultShape {
    pub outcome: String,
    pub before_version: u64,
    pub after_version: u64,
    pub changed_ids: Vec<String>,
    pub history_evicted: bool,
}

/// Result of `command.batch`. Per-step reports (`paragraph`, `objects`,
/// `structure`, `cellSpans`, `replaceAll`, `formFill`) are added when a step has one.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandBatchResultShape {
    pub outcome: String,
    pub before_version: u64,
    pub after_version: u64,
    pub changed_ids: Vec<String>,
    pub history_evicted: bool,
    /// Only when a step used `$steps[N]...`: {step, reference, nodeId} in step
    /// order. `nodeId` is null when nothing was committed (`dryRun`, no-op).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references: Option<Vec<Value>>,
}

/// Parameters of `document.validate` (read-only OWPML dictionary check).
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentValidateParams {
    /// NodeId of a section, table, cell or paragraph; the element and attribute
    /// comparison is limited to that subtree. Reference integrity, resource
    /// definitions, counts and package members stay document-wide.
    #[serde(default)]
    pub scope: Option<String>,
    /// Cursor from a previous reply's `nextCursor`.
    #[serde(default)]
    pub cursor: Option<String>,
    /// Page size (default 100, 1..=500).
    #[schemars(range(min = 1, max = 500))]
    #[serde(default)]
    pub limit: Option<usize>,
    /// Examples kept per finding (default 5, 1..=50).
    #[schemars(range(min = 1, max = 50))]
    #[serde(default)]
    pub max_examples: Option<usize>,
}

/// Result of `document.validate`: paged findings plus a machine-readable
/// summary and what the scan actually covered.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentValidateResultShape {
    pub document_id: String,
    pub revision: u64,
    pub scope: Option<String>,
    pub summary: hae_model::validate::Summary,
    pub checked: hae_model::validate::Checked,
    pub items: Vec<hae_model::validate::Finding>,
    pub total: usize,
    pub next_cursor: Option<String>,
    /// True when the scan stopped adding new findings ([`hae_model::validate::MAX_FINDINGS`]).
    pub truncated: bool,
}

/// Result of the four table structure commands (batch results carry the same
/// objects per step in `structure`). In `dryRun` the created `nodeId`s are
/// null because the candidate is discarded.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TableStructureResultShape {
    pub outcome: String,
    pub before_version: u64,
    pub after_version: u64,
    pub changed_ids: Vec<String>,
    pub history_evicted: bool,
    /// Per step: `command`, `table`, `index`, `count`, `rowsBefore/After`,
    /// `columnsBefore/After`, `created` [{nodeId, kind, row, col}], `removed`
    /// [nodeId], `shifted` [nodeId of surviving cells whose address moved].
    pub structure: Vec<Value>,
}

/// Result of `cell.merge`/`cell.split` (batch results carry the same objects
/// per step in `cellSpans`). In `dryRun` the created `nodeId`s are null because
/// the candidate is discarded.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CellSpanResultShape {
    pub outcome: String,
    pub before_version: u64,
    pub after_version: u64,
    pub changed_ids: Vec<String>,
    pub history_evicted: bool,
    /// Per step: `command`, `table`, `cell` (the surviving top-left cell),
    /// `row`, `col`, `rowSpan`, `colSpan`, `created` [{nodeId, kind, row, col}],
    /// `removed` [nodeId] and `moved` [nodeId of paragraphs carried into `cell`].
    pub cell_spans: Vec<Value>,
}

/// Result of `paragraph.insert`/`paragraph.delete` (batch results carry the
/// same objects per step in `paragraph`). In `dryRun` the created `nodeId`s are
/// null because the candidate is discarded.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ParagraphStructureResultShape {
    pub outcome: String,
    pub before_version: u64,
    pub after_version: u64,
    pub changed_ids: Vec<String>,
    pub history_evicted: bool,
    /// Per step: `command`, `entry`, `position` (insert only), `count`,
    /// `created` [{nodeId, kind}], `removed` [nodeId].
    pub paragraph: Vec<Value>,
}

/// Result of the object commands (`table.insert`/`table.delete`/`image.insert`/
/// `equation.insert`). In `dryRun` the created `nodeId`s are null because the
/// candidate is discarded.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStructureResultShape {
    pub outcome: String,
    pub before_version: u64,
    pub after_version: u64,
    pub changed_ids: Vec<String>,
    pub history_evicted: bool,
    /// Per step: `command`, `entry`, `position` (inserts only), `carrier`
    /// (`into` only: nodeId of the reused cell paragraph), `created`
    /// [{nodeId, kind, row, col}] and `removed` [nodeId].
    pub objects: Vec<Value>,
}

/// Result of `document.create`: a new file under the output root.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentCreateResultShape {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    pub entries: Vec<String>,
    #[serde(rename = "paragraphCount")]
    pub paragraph_count: usize,
    pub title: Option<String>,
}

/// Result of `text.replaceAll` (batch results carry the same object per step in
/// `replaceAll`). Ranges are grapheme ranges of the paragraph before the command.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceAllResultShape {
    pub outcome: String,
    pub before_version: u64,
    pub after_version: u64,
    pub changed_ids: Vec<String>,
    pub history_evicted: bool,
    pub find: String,
    pub replacement: String,
    pub scope: Option<String>,
    pub max_matches: usize,
    pub replacement_count: usize,
    pub paragraph_count: usize,
    pub skipped_count: usize,
    /// Per reason (`crosses_control`, `grapheme_boundary`, `unsupported_markup`,
    /// `paragraph_not_editable`): `count`, up to 50 `locations` {nodeId, range}.
    pub skipped: Vec<Value>,
    /// Up to 200 {nodeId, range, before, after} previews in document order.
    pub matches: Vec<Value>,
    pub matches_truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GenericResultShape {
    pub revision: Option<u64>,
}

/// Result of `form.fill` (batch results carry the same object per step in
/// `formFill`). `filled`/`skipped` are arrays of objects.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FormFillResultShape {
    pub outcome: String,
    pub before_version: u64,
    pub after_version: u64,
    pub changed_ids: Vec<String>,
    pub history_evicted: bool,
    pub strict: bool,
    pub scope: Option<String>,
    /// {label, value, nodeId, entry, path} per filled cell.
    pub filled: Vec<Value>,
    /// {label, reason, detail?} per label that could not be filled.
    pub skipped: Vec<Value>,
}

/// Discovery schemas describe the command result inside ResponseEnvelope.result.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InspectResultShape {
    pub document_id: String,
    pub revision: u64,
    /// Document-wide permission; node editability is in each Outline.edits.
    pub editable: bool,
    pub readonly_reasons: Vec<String>,
    pub items: Vec<hae_model::query::Outline>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueryResultShape {
    pub document_id: String,
    pub revision: u64,
    pub matches: Vec<QueryMatchShape>,
    /// Counted over every match of the query, not only this page.
    pub unaligned_matches: usize,
    /// Paged replies only: number of matches of the whole query.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    /// Paged replies only: cursor of the next page, null on the last one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// An outline plus, with `includeText`, the text of a paragraph or cell.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
// Clients already know the match definition by this name; it only gains fields.
#[schemars(rename = "Outline")]
pub struct QueryMatchShape {
    #[serde(flatten)]
    pub outline: hae_model::query::Outline,
    /// Paragraph: its text exactly as element.get returns it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Paragraph resumed from a `textContinuation`: the grapheme `text` starts at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_start: Option<usize>,
    /// Paragraph: graphemes in the full text, even when `text` is cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grapheme_count: Option<usize>,
    /// Cell: its paragraphs in document order, nested tables included. Joined
    /// with line breaks they are the cell's element.get text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paragraphs: Option<Vec<QueryParagraphShape>>,
    /// Paragraph or cell: true when the text did not fit in one response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_truncated: Option<bool>,
    /// Only when `textTruncated` is true: the request that reads the rest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_continuation: Option<TextContinuationShape>,
}

/// One whole paragraph of a cell match.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueryParagraphShape {
    pub node_id: String,
    pub text: String,
    pub grapheme_count: usize,
}

/// A read-only request to send as is. MCP gives the tool name and adds documentId.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TextContinuationShape {
    pub command: String,
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GetResultShape {
    pub document_id: String,
    pub revision: u64,
    pub outline: hae_model::query::Outline,
    pub text: String,
    pub grapheme_count: Option<usize>,
    pub alignment: Option<String>,
    pub line_spacing_percent: Option<u32>,
    /// Paragraphs only: the remaining `paragraph.format` values.
    pub paragraph_format: Option<hae_model::para_shape::ParagraphFormatInfo>,
    pub children: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EquationListParams {
    pub scope: Option<String>,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EquationSetScriptParams {
    pub target: String,
    pub script: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EquationPropsParam {
    pub base_line: Option<u32>,
    #[schemars(regex(pattern = r"^#[0-9A-Fa-f]{6}$"))]
    pub text_color: Option<String>,
    pub font: Option<String>,
    #[schemars(range(min = 1))]
    pub base_unit: Option<u32>,
    #[schemars(regex(pattern = r"^(CHAR|LINE)$"))]
    pub line_mode: Option<String>,
    pub version: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EquationSetPropertiesParams {
    pub target: String,
    pub props: EquationPropsParam,
}
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EquationListResultShape {
    pub document_id: String,
    pub revision: u64,
    pub items: Vec<hae_model::equation::EquationInfo>,
    pub next_cursor: Option<String>,
}
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EquationGetResultShape {
    pub document_id: String,
    pub revision: u64,
    pub equation: hae_model::equation::EquationInfo,
}

/// One page of HYPERLINK fields (`link.list`); `total` counts the filtered
/// matches, not the page.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkListResultShape {
    pub document_id: String,
    pub revision: u64,
    pub links: Vec<hae_model::links::LinkInfo>,
    pub total: usize,
    pub next_cursor: Option<String>,
}

/// One page of bookmark markers (`bookmark.list`); `total` counts the filtered
/// markers, not the page.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BookmarkListResultShape {
    pub document_id: String,
    pub revision: u64,
    pub bookmarks: Vec<hae_model::annotations::BookmarkInfo>,
    pub total: usize,
    pub next_cursor: Option<String>,
}

/// One page of memos (`memo.list`); `total` counts the filtered memos.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemoListResultShape {
    pub document_id: String,
    pub revision: u64,
    pub memos: Vec<hae_model::annotations::MemoInfo>,
    pub total: usize,
    pub next_cursor: Option<String>,
}

/// One page of track-change marks plus the header records that name their kind
/// and author (`trackchange.list`). `markCount` counts the filtered marks.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrackChangeListResultShape {
    pub document_id: String,
    pub revision: u64,
    pub has_track_changes: bool,
    pub readonly_reasons: Vec<String>,
    pub marks: Vec<hae_model::trackchange::TrackChangeMark>,
    pub mark_count: usize,
    pub next_cursor: Option<String>,
    pub changes: Vec<hae_model::trackchange::TrackChangeRecord>,
    pub authors: Vec<hae_model::trackchange::TrackChangeAuthorRecord>,
}

/// Parsed, strongly typed command enum. No arbitrary string-to-function dispatch.
#[derive(Debug, Clone)]
pub enum ParsedCommand {
    EquationList(EquationListParams),
    EquationGet(ElementGetParams),
    EquationSetScript(EquationSetScriptParams),
    EquationSetProperties(EquationSetPropertiesParams),
    CommandList(EmptyParams),
    CommandDescribe(CommandDescribeParams),
    DocumentOpen(DocumentOpenParams),
    DocumentInspect(DocumentInspectParams),
    DocumentStats(DocumentStatsParams),
    DocumentValidate(DocumentValidateParams),
    SectionList(SectionListParams),
    NoteList(NoteListParams),
    DocumentClose(EmptyParams),
    ElementQuery(ElementQueryParams),
    ElementGet(ElementGetParams),
    TableSetColumnWidths(TableSetColumnWidthsParams),
    TableSetRowHeights(TableSetRowHeightsParams),
    CellSetFormat(CellSetFormatParams),
    CellSetSize(CellSetSizeParams),
    CellMerge(CellMergeParams),
    CellSplit(CellSplitParams),
    TableInsertRow(TableInsertRowParams),
    TableDeleteRow(TableDeleteRowParams),
    TableInsertColumn(TableInsertColumnParams),
    TableDeleteColumn(TableDeleteColumnParams),
    ParagraphInsert(ParagraphInsertParams),
    ParagraphDelete(ParagraphDeleteParams),
    TableInsert(TableInsertParams),
    TableDelete(TableDeleteParams),
    EquationInsert(EquationInsertParams),
    EquationMeasure(EquationMeasureParams),
    ImageInsert(ImageInsertParams),
    LinkList(LinkListParams),
    TrackChangeList(TrackChangeListParams),
    BookmarkList(BookmarkListParams),
    MemoList(MemoListParams),
    SectionGetPage(SectionGetPageParams),
    SectionSetPage(SectionSetPageParams),
    SectionSetPageNumbering(SectionSetPageNumberingParams),
    SectionSetVisibility(SectionSetVisibilityParams),
    StyleList(StyleListParams),
    TableGet(TableGetParams),
    PictureList(PictureListParams),
    FieldList(FieldListParams),
    FieldSetText(FieldSetTextParams),
    TextFormat(TextFormatParams),
    TextReplace(TextReplaceParams),
    TextReplaceAll(TextReplaceAllParams),
    ParagraphFormat(ParagraphFormatParams),
    CellSetText(CellSetTextParams),
    FormFill(FormFillParams),
    ImageReplace(ImageReplaceParams),
    ParagraphSetStyle(ParagraphSetStyleParams),
    ImageFit(ImageFitParams),
    HeaderSetText(HeaderSetTextParams),
    CommandBatch(CommandBatchParams),
    HistoryUndo(EmptyParams),
    HistoryRedo(EmptyParams),
    HistoryClear(EmptyParams),
    DocumentSnapshot(SnapshotCreateParams),
    SnapshotRelease(SnapshotReleaseParams),
    DocumentDiff(DocumentDiffParams),
    DocumentPreview(DocumentPreviewParams),
    DocumentLayoutMap(DocumentLayoutMapParams),
    ProjectSave(ProjectSaveParams),
    DocumentCreate(DocumentCreateParams),
    DocumentExport(DocumentExportParams),
    DocumentExportText(DocumentExportTextParams),
    Hwp5Inspect(Hwp5InspectParams),
}

/// Preserve Rust integer ranges as validation keywords before removing the
/// generator's nonstandard format annotations. Walk schema positions only.
fn integer_bounds(schema: &mut Schema) {
    macro_rules! bounds {
        ($ty:ty) => {
            (serde_json::json!(<$ty>::MIN), serde_json::json!(<$ty>::MAX))
        };
    }
    let (minimum, maximum) = match schema.get("format").and_then(Value::as_str) {
        Some("uint") => bounds!(usize),
        Some("uint8") => bounds!(u8),
        Some("uint16") => bounds!(u16),
        Some("uint32") => bounds!(u32),
        Some("uint64") => bounds!(u64),
        Some("uint128") => bounds!(u128),
        Some("int") => bounds!(isize),
        Some("int8") => bounds!(i8),
        Some("int16") => bounds!(i16),
        Some("int32") => bounds!(i32),
        Some("int64") => bounds!(i64),
        Some("int128") => bounds!(i128),
        _ => return,
    };
    let object = schema.ensure_object();
    // Explicit command-specific constraints may be tighter than the Rust type.
    object.entry("minimum").or_insert(minimum);
    object.entry("maximum").or_insert(maximum);
}

fn schema_json<T: JsonSchema>() -> Value {
    let schema = SchemaSettings::draft2020_12()
        .with_transform(RecursiveTransform(integer_bounds))
        .with_transform(RestrictFormats::default())
        .into_generator()
        .into_root_schema_for::<T>();
    let mut schema = serde_json::to_value(schema).unwrap_or(Value::Null);
    if schema["title"] == "CellSetTextParams" {
        schema["oneOf"] = serde_json::json!([
            {"required":["text"],"not":{"required":["paragraphs"]}},
            {"required":["paragraphs"],"not":{"required":["text"]}}
        ]);
        // Cross-field constraints are part of the published contract, not
        // only a runtime rejection. `paragraphSources` is an array, never a
        // nullable placeholder; a text request cannot opt into resize.
        schema["allOf"] = serde_json::json!([
            {
                "if":{"required":["text"]},
                "then":{
                    "not":{"required":["paragraphSources"]},
                    "properties":{"allowParagraphCountChange":{"const":false}}
                }
            },
            {
                "if":{"required":["paragraphSources"]},
                "then":{
                    "required":["allowParagraphCountChange"],
                    "properties":{"allowParagraphCountChange":{"const":true}}
                }
            }
        ]);
        schema["properties"]["text"] = serde_json::json!({"type":"string"});
        schema["properties"]["paragraphs"] = serde_json::json!({"type":"array","minItems":1,"maxItems":1024,"items":{"type":"string"}});
        schema["properties"]["paragraphSources"] = serde_json::json!({
            "type":"array",
            "minItems":1,
            "maxItems":1024,
            "items":{"type":"integer","minimum":0},
            "description":"0-based donor index into the cell's paragraph list BEFORE this step, one per result paragraph; requires allowParagraphCountChange=true and the same length as paragraphs (length equality is checked at runtime)"
        });
        schema["properties"]["allowParagraphCountChange"] = serde_json::json!({
            "type":"boolean","default":false,
            "description":"Opt in to growing or shrinking the cell paragraph count; omitted keeps the legacy exact-count contract"
        });
    }
    if schema["title"] == "ParagraphSetStyleParams" {
        schema["oneOf"] = serde_json::json!([
            {"required":["target"],"not":{"required":["targets"]}},
            {"required":["targets"],"not":{"required":["target"]}}
        ]);
        schema["properties"]["target"] = serde_json::json!({"type":"string"});
        schema["properties"]["targets"] =
            serde_json::json!({"type":"array","minItems":1,"items":{"type":"string"}});
    }
    if schema["title"] == "TextReplaceParams" {
        if let Some(required) = schema["required"].as_array_mut() {
            required.retain(|v| v != "range" && v != "insertAt");
        }
        // serde treats explicit null as absent. The schema accepts that too,
        // but still requires exactly one non-null selector.
        schema["oneOf"] = serde_json::json!([
            {"required":["range"],"properties":{"range":{"type":"object"},"insertAt":{"type":"null"}}},
            {"required":["insertAt"],"properties":{"insertAt":{"type":"object"},"range":{"type":"null"}}}
        ]);
        schema["properties"]["range"] = serde_json::json!({
            "type":"object",
            "properties":{
                "start":{"type":"integer","minimum":0},
                "end":{"type":"integer","minimum":0}
            },
            "required":["start","end"],
            "additionalProperties":false,
            "description":"Half-open grapheme range. A zero-length range at paragraph start/end is an unambiguous boundary; use insertAt between controls."
        });
        schema["properties"]["insertAt"] = serde_json::json!({
            "type":"object",
            "properties":{
                "control":{"type":"integer","minimum":0,
                    "description":"0-based ordinal among the paragraph's control pieces in text order (tabs, line breaks, objects, field markers)."},
                "placement":{"type":"string","enum":["before","after"],
                    "description":"Put the new text before or after this control."}
            },
            "required":["control","placement"],
            "additionalProperties":false,
            "description":"Explicit insertion at an existing control; supply instead of range."
        });
        schema["properties"]["text"] = serde_json::json!({
            "type":"string",
            "description":"Replacement text. Each literal tab becomes a native hp:tab in the same namespace/run; line breaks are refused."
        });
        schema["properties"]["controlsPlacement"] = serde_json::json!({
            "type":"string","enum":["afterText","beforeText"],"default":"afterText",
            "description":"With controls=preserve and a range crossing controls: keep surviving controls after the inserted text (default, existing behavior) or put the inserted text after the last covered control. beforeText requires preserve and applies only to range, not insertAt."
        });
    }
    if schema["title"] == "TextReplaceAllParams" {
        schema["properties"]["find"] = serde_json::json!({"type":"string","minLength":1});
        schema["properties"]["maxMatches"] =
            serde_json::json!({"type":"integer","minimum":1,"maximum":10000,"default":1000});
    }
    if matches!(
        schema["title"].as_str(),
        Some("TableSetColumnWidthsParams" | "TableSetRowHeightsParams")
    ) {
        let (many, one) = if schema["title"] == "TableSetColumnWidthsParams" {
            ("widths", "width")
        } else {
            ("heights", "height")
        };
        schema["oneOf"] = serde_json::json!([{"required":[many],"not":{"required":[one]}},{"required":[one],"not":{"required":[many]}}]);
        schema["properties"][many] = serde_json::json!({"type":"array","minItems":1,"maxItems":1024,"items":{"type":"integer","minimum":1,"maximum":2147483647}});
        schema["properties"][one] =
            serde_json::json!({"type":"integer","minimum":1,"maximum":2147483647});
    }
    if matches!(
        schema["title"].as_str(),
        Some(
            "TableInsertRowParams"
                | "TableDeleteRowParams"
                | "TableInsertColumnParams"
                | "TableDeleteColumnParams"
        )
    ) {
        schema["properties"]["index"] =
            serde_json::json!({"type":"integer","minimum":0,"maximum":1024});
        schema["properties"]["count"] =
            serde_json::json!({"type":"integer","minimum":1,"maximum":1024,"default":1});
    }
    if matches!(
        schema["title"].as_str(),
        Some("ParagraphInsertParams" | "ParagraphDeleteParams")
    ) {
        schema["properties"]["count"] =
            serde_json::json!({"type":"integer","minimum":1,"maximum":1024,"default":1});
    }
    if schema["title"] == "ParagraphInsertParams" {
        schema["properties"]["position"] = serde_json::json!({
            "type":"string","enum":["before","after"],
            "description":"Insert the new paragraphs before or after the target paragraph."
        });
        schema["properties"]["text"] = serde_json::json!({
            "type":"string","description":"Text of the new paragraphs; omitted means empty paragraphs. Literal tabs become native hp:tab elements; line breaks are refused."
        });
        schema["properties"]["formatFrom"] = serde_json::json!({
            "type":["string","null"],"default":null,
            "description":"nodeId of any paragraph in this document whose paragraph shape, style and character shape the new paragraphs use instead of the target's. Page and column breaks are never copied; when a pageBreakBefore shape cannot be cleared the request is refused."
        });
    }
    if matches!(
        schema["title"].as_str(),
        Some("TableInsertParams" | "EquationInsertParams" | "ImageInsertParams")
    ) {
        for key in ["width", "height", "rowHeight"] {
            if schema["properties"].get(key).is_some() {
                schema["properties"][key] =
                    serde_json::json!({"type":"integer","minimum":1,"maximum":1000000});
            }
        }
        schema["properties"]["position"] =
            serde_json::json!({"type":"string","enum":["before","after"]});
    }
    if matches!(
        schema["title"].as_str(),
        Some("EquationInsertParams" | "ImageInsertParams")
    ) {
        schema["properties"]["target"]["description"] = serde_json::json!(
            "nodeId of a section or table-cell paragraph (position before/after), or of a cell whose only paragraph is empty (position into)."
        );
        schema["properties"]["position"] = serde_json::json!({
            "type":"string","enum":["before","after","into"],
            "description":"before/after: new paragraph next to the target paragraph. into: inside the empty paragraph of the target cell; no paragraph is added."
        });
    }
    if schema["title"] == "TableInsertParams" {
        schema["properties"]["rows"] =
            serde_json::json!({"type":"integer","minimum":1,"maximum":1024});
        schema["properties"]["columns"] =
            serde_json::json!({"type":"integer","minimum":1,"maximum":1024});
        schema["properties"]["cells"] = serde_json::json!({
            "type":["array","null"],"maxItems":1024,
            "items":{"type":"array","items":{"type":"string"}},
            "description":"Empty/omitted for a blank grid, or one array per row, each with one string per column: [[\"a\",\"b\"],[\"c\",\"d\"]]."
        });
        schema["properties"]["headerRows"] = serde_json::json!({
            "type":["integer","null"],"minimum":0,"maximum":1024,"default":0,
            "description":"Leading style rows (bold/shading/alignment). Style only: does not set repeatHeader or hp:tc/@header. Must be <= rows."
        });
        schema["properties"]["headerBold"] = serde_json::json!({
            "type":["boolean","null"],
            "description":"Bold the headerRows. Requires headerRows > 0; reuses or, with createResources=true, clones one charPr."
        });
        schema["properties"]["headerBackground"] = serde_json::json!({
            "type":["string","null"],"pattern":"^(#[0-9A-Fa-f]{6}|none)$",
            "description":"Solid header shading. Reuses an identical existing borderFill or, with createResources=true, clones the donor borderFill with a native hc:winBrush fill."
        });
        schema["properties"]["textHeightHwpunit"] = serde_json::json!({
            "type":["integer","null"],"minimum":100,"maximum":100000,
            "description":"Common native hh:charPr/@height for every new cell paragraph, 1/100 pt. No point conversion is inferred."
        });
        schema["properties"]["columnAlign"] = serde_json::json!({
            "type":["array","null"],"maxItems":1024,
            "items":{"type":"string","enum":["LEFT","RIGHT","CENTER","JUSTIFY","DISTRIBUTE","DISTRIBUTE_SPACE","left","right","center","justify","distribute","distributeSpace"]},
            "description":"Exactly one native hh:align/@horizontal value per column; reuses or clones paraPr. The lower-case names of paragraph.format mean the same."
        });
        schema["properties"]["verticalAlign"] = vertical_align_schema(
            "Vertical position of the text in every cell; omitted means TOP. Hancom's own tables use CENTER.",
        );
        schema["properties"]["borderFillId"] = serde_json::json!({
            "anyOf":[
                {"type":"integer","minimum":0,"maximum":4294967295u32},
                {"type":"string","pattern":"^[0-9]+$"},
                {"type":"null"}
            ],
            "description":"Existing numeric hh:borderFill/@id used as the table/cell border donor; never a raw unvalidated id. JSON null is treated as omitted."
        });
        schema["properties"]["createResources"] = serde_json::json!({
            "type":"boolean","default":false,
            "description":"Explicit permission to append validated header borderFill/charPr/paraPr clones. Default false: only existing exact resources are referenced."
        });
    }
    if schema["title"] == "CellSetFormatParams" {
        schema["properties"]["verticalAlign"] =
            vertical_align_schema("Vertical position of the cell's text; omitted keeps it.");
        schema["properties"]["createResources"] = serde_json::json!({
            "type":"boolean","default":false,
            "description":"Explicit permission to append one validated borderFill clone when no existing resource matches the requested background. Default false."
        });
    }
    if schema["title"] == "EquationMeasureParams" {
        schema["required"] = serde_json::json!(["script"]);
        schema["properties"]["script"] = serde_json::json!({
            "type":"string","minLength":1,
            "description":"Bounded HWP equation notation, validated exactly like equation.insert."
        });
        schema["properties"]["baseUnit"] = serde_json::json!({
            "type":"integer","minimum":1,"maximum":1000000,"default":1000,
            "description":"Equation base unit written by equation.insert; positive, <= 1000000, default 1000."
        });
    }
    if schema["title"] == "ParagraphFormatParams" {
        for (key, description) in [
            (
                "keepWithNext",
                "Keep this paragraph on the same page as the next one; writes the existing hh:breakSetting attribute as 1/0",
            ),
            (
                "keepLines",
                "Do not split this paragraph's lines across pages; writes the existing hh:breakSetting attribute as 1/0",
            ),
            (
                "widowOrphan",
                "Avoid widow/orphan lines; writes the existing hh:breakSetting attribute as 1/0",
            ),
            (
                "pageBreakBefore",
                "Start this paragraph on a new page; writes the existing hh:breakSetting attribute as 1/0",
            ),
        ] {
            schema["properties"][key] = serde_json::json!({
                "type": ["boolean", "null"], "default": null, "description": description
            });
        }
        for (key, minimum, description) in [
            ("marginLeft", 0, "Left margin"),
            ("marginRight", 0, "Right margin"),
            (
                "indent",
                -200_000,
                "First-line indent; negative is a hanging indent",
            ),
            ("spacingBefore", 0, "Space above the paragraph"),
            ("spacingAfter", 0, "Space below the paragraph"),
        ] {
            schema["properties"][key] = serde_json::json!({
                "type": ["integer", "null"], "default": null,
                "minimum": minimum, "maximum": 200_000,
                "description": format!("{description}, as the stored hp:default HWPUNIT value reported by element.get paragraphFormat (twice the HwpUnitChar value: 200 = 1 pt). Must be even when the paragraph shape also stores the halved value.")
            });
        }
    }
    if schema["title"] == "DocumentCreateParams" {
        schema["properties"]["paragraphs"] = serde_json::json!({
            "type":"array","maxItems":65535,"items":{"type":"string"},
            "description":"Paragraph texts in document order; omitted or empty creates one empty paragraph."
        });
        schema["properties"]["title"] = serde_json::json!({"type":"string"});
    }
    if schema["title"] == "CellSetSizeParams" {
        schema["anyOf"] = serde_json::json!([{"required":["width"]},{"required":["height"]}]);
        for side in ["width", "height"] {
            schema["properties"][side] =
                serde_json::json!({"type":"integer","minimum":1,"maximum":2147483647});
        }
    }
    if schema["title"] == "CellMergeParams" {
        for (key, minimum, maximum, description) in [
            (
                "row",
                0,
                1023,
                "0-based row address of the area's top-left cell",
            ),
            (
                "col",
                0,
                1023,
                "0-based column address of the area's top-left cell",
            ),
            ("rowSpan", 1, 1024, "Rows the merged cell covers"),
            ("colSpan", 1, 1024, "Columns the merged cell covers"),
        ] {
            schema["properties"][key] = serde_json::json!({
                "type":"integer","minimum":minimum,"maximum":maximum,"description":description
            });
        }
        schema["properties"]["content"] = serde_json::json!({
            "type":"string","enum":["refuse","append","discard"],"default":"refuse",
            "description":"Content of the absorbed cells: refuse (default) refuses the merge when there is any; append carries those paragraphs behind the top-left cell's own; discard deletes it."
        });
    }
    if schema["title"] == "FormFillParams" {
        schema["properties"]["values"] = serde_json::json!({
            "type":"object","additionalProperties":{"type":"string"},"minProperties":1
        });
        schema["properties"]["strict"] = serde_json::json!({"type":"boolean","default":true});
    }
    schema
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn descriptor_schema_version_is_the_registry_contract_not_the_package_version() {
        assert_eq!(REGISTRY_SCHEMA_VERSION, "0.3.0");
        let list = command_list();
        // The registry is the single source of truth: compare against the
        // declared command names instead of a hand-kept constant.
        assert_eq!(list.len(), COMMAND_NAMES.len());
        assert_eq!(
            list.iter().map(|d| d.name).collect::<Vec<_>>(),
            COMMAND_NAMES.to_vec()
        );
        assert!(list
            .iter()
            .all(|d| d.schema_version == REGISTRY_SCHEMA_VERSION));
    }

    #[test]
    fn all_tool_annotations_match_behavior_audit() {
        // (readOnly, destructive, idempotent, openWorld), audited against
        // session dispatch, snapshot lifetime, and file publication behavior.
        let expected = [
            ("command_list", [true, false, true, false]),
            ("command_describe", [true, false, true, false]),
            ("document_open", [false, true, false, false]),
            ("document_inspect", [true, false, true, false]),
            ("document_stats", [true, false, true, false]),
            ("document_validate", [true, false, true, false]),
            ("section_list", [true, false, true, false]),
            ("note_list", [true, false, true, false]),
            ("document_close", [false, true, false, false]),
            ("element_query", [true, false, true, false]),
            ("element_get", [true, false, true, false]),
            ("equation_list", [true, false, true, false]),
            ("equation_get", [true, false, true, false]),
            ("equation_set_script", [false, true, false, false]),
            ("equation_set_properties", [false, true, false, false]),
            ("equation_measure", [true, false, true, false]),
            ("link_list", [true, false, true, false]),
            ("trackchange_list", [true, false, true, false]),
            ("bookmark_list", [true, false, true, false]),
            ("memo_list", [true, false, true, false]),
            ("style_list", [true, false, true, false]),
            ("table_get", [true, false, true, false]),
            ("picture_list", [true, false, true, false]),
            ("field_list", [true, false, true, false]),
            ("hwp5_inspect", [true, false, true, false]),
            ("field_set_text", [false, true, false, false]),
            ("text_replace", [false, true, false, false]),
            ("text_format", [false, true, false, false]),
            ("table_set_column_widths", [false, true, false, false]),
            ("table_set_row_heights", [false, true, false, false]),
            ("cell_set_format", [false, true, false, false]),
            ("cell_set_size", [false, true, false, false]),
            ("cell_merge", [false, true, false, false]),
            ("cell_split", [false, true, false, false]),
            ("table_insert_row", [false, true, false, false]),
            ("table_delete_row", [false, true, false, false]),
            ("table_insert_column", [false, true, false, false]),
            ("table_delete_column", [false, true, false, false]),
            ("section_get_page", [true, false, true, false]),
            ("section_set_page", [false, true, false, false]),
            ("section_set_page_numbering", [false, true, false, false]),
            ("section_set_visibility", [false, true, false, false]),
            ("text_replace_all", [false, true, false, false]),
            ("paragraph_format", [false, true, false, false]),
            ("cell_set_text", [false, true, false, false]),
            ("form_fill", [false, true, false, false]),
            ("image_replace", [false, true, false, false]),
            ("paragraph_set_style", [false, true, false, false]),
            ("image_fit", [false, true, false, false]),
            ("header_set_text", [false, true, false, false]),
            ("command_batch", [false, true, false, false]),
            ("history_undo", [false, true, false, false]),
            ("history_redo", [false, true, false, false]),
            ("history_clear", [false, true, false, false]),
            ("document_snapshot", [false, false, false, false]),
            ("snapshot_release", [false, true, false, false]),
            ("document_diff", [true, false, true, false]),
            ("document_preview", [false, false, false, false]),
            ("document_layout_map", [true, false, true, false]),
            ("project_save", [false, true, false, false]),
            ("paragraph_insert", [false, true, false, false]),
            ("paragraph_delete", [false, true, false, false]),
            ("table_insert", [false, true, false, false]),
            ("table_delete", [false, true, false, false]),
            ("equation_insert", [false, true, false, false]),
            ("image_insert", [false, true, false, false]),
            ("document_create", [false, false, false, false]),
            ("document_export", [false, false, false, false]),
            // Query category, but it publishes a new file: not read-only/idempotent.
            ("document_export_text", [false, false, false, false]),
        ];
        let commands = command_list();
        assert_eq!(commands.len(), expected.len());
        for (name, hints) in expected {
            let a = &commands
                .iter()
                .find(|d| d.mcp_tool_name == name)
                .unwrap()
                .annotations;
            assert_eq!(
                [
                    a.read_only_hint,
                    a.destructive_hint,
                    a.idempotent_hint,
                    a.open_world_hint
                ],
                hints,
                "{name}"
            );
        }
    }

    #[test]
    fn generated_integer_schemas_express_rust_bounds_with_standard_keywords() {
        for (schema, minimum, maximum) in [
            (schema_json::<usize>(), json!(0), json!(usize::MAX)),
            (schema_json::<u32>(), json!(0), json!(u32::MAX)),
            (schema_json::<u64>(), json!(0), json!(u64::MAX)),
            (schema_json::<i64>(), json!(i64::MIN), json!(i64::MAX)),
        ] {
            assert_eq!(schema["type"], "integer");
            assert!(schema.get("format").is_none(), "{schema}");
            assert_eq!(schema["minimum"], minimum);
            assert_eq!(schema["maximum"], maximum);
        }
    }
}

fn parse_params<T: for<'de> Deserialize<'de>>(params: Value, cmd: &str) -> Result<T> {
    let v = if params.is_null() {
        serde_json::json!({})
    } else {
        params
    };
    serde_json::from_value(v).map_err(|e| {
        EngineError::new(
            Code::InvalidRequest,
            Stage::Request,
            format!("invalid params for {cmd}: {e}"),
        )
    })
}

macro_rules! define_commands {
    ($(
        $variant:ident {
            name: $name:literal,
            cli: $cli:literal,
            mcp: $mcp:literal,
            summary: $summary:literal,
            category: $cat:ident,
            mutates: $mutates:literal,
            doc: $doc:literal,
            ver: $ver:literal,
            seq: $seq:literal,
            dry: $dry:literal,
            hist: $hist:literal,
            stage1: $s1:literal,
            reason: $reason:expr,
            params: $params:ty,
            output: $out:ty,
        }
    ),* $(,)?) => {
        pub const COMMAND_NAMES: &[&str] = &[ $( $name ),* ];

        pub fn command_list() -> Vec<CommandDescriptor> {
            descriptors().to_vec()
        }

        /// Every request looks its command up, and generating the schemas of all
        /// commands costs milliseconds, so it is done once per process.
        fn descriptors() -> &'static [CommandDescriptor] {
            static ALL: std::sync::OnceLock<Vec<CommandDescriptor>> = std::sync::OnceLock::new();
            ALL.get_or_init(|| vec![
                $(
                    CommandDescriptor {
                        schema_version: REGISTRY_SCHEMA_VERSION,
                        name: $name,
                        cli_name: $cli,
                        mcp_tool_name: $mcp,
                        summary: $summary,
                        category: CommandCategory::$cat,
                        mutates_content: $mutates,
                        annotations: {
                            // `document.exportText` is a Query that publishes a file, so it is not read-only.
                            let read_only = (matches!(CommandCategory::$cat, CommandCategory::Introspection | CommandCategory::Query) && $name != "document.exportText") || $name == "document.diff";
                            ToolAnnotations {
                                read_only_hint: read_only,
                                destructive_hint: $mutates || matches!(CommandCategory::$cat, CommandCategory::History | CommandCategory::Lifecycle) || matches!($name, "project.save" | "snapshot.release"),
                                idempotent_hint: read_only,
                                open_world_hint: false,
                            }
                        },
                        requires_document: $doc,
                        requires_expected_version: $ver,
                        uses_request_sequence: $seq,
                        supports_dry_run: $dry,
                        records_history: $hist,
                        supported_in_stage1: $s1,
                        available: $s1,
                        unsupported_reason: $reason,
                        input_schema: schema_json::<$params>(),
                        output_schema: schema_json::<$out>(),
                    }
                ),*
            ])
        }

        pub fn command_describe(name: &str) -> Result<CommandDescriptor> {
            reject_structure_change(name)?;
            descriptors()
                .iter()
                .find(|c| c.name == name)
                .cloned()
                .ok_or_else(|| {
                    EngineError::new(
                        Code::UnknownCommand,
                        Stage::Request,
                        format!("unknown command: {name}"),
                    )
                })
        }

        impl ParsedCommand {
            pub fn parse(name: &str, params: Value) -> Result<(Self, CommandDescriptor)> {
                let desc = command_describe(name)?;
                let parsed = match name {
                    $(
                        $name => ParsedCommand::$variant(parse_params::<$params>(params, $name)?),
                    )*
                    _ => unreachable!(),
                };
                Ok((parsed, desc))
            }
        }
    };
}

define_commands! {
    EquationList {
        name: "equation.list", cli: "equation-list", mcp: "equation_list",
        summary: "List existing equations with paragraph nodeId, original script/raw XML and geometry/properties; optional scope, limit 1..500 and revision-bound cursor",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: EquationListParams, output: EquationListResultShape,
    },
    EquationGet {
        name: "equation.get", cli: "equation-get", mcp: "equation_get",
        summary: "Read one equation nodeId, original script/raw XML, size, properties and containing paragraph text preview",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: ElementGetParams, output: EquationGetResultShape,
    },
    EquationSetScript {
        name: "equation.setScript", cli: "equation-set-script", mcp: "equation_set_script",
        summary: "Replace only an existing equation script using XML text escaping; preserve equation attributes/geometry/comment; refuse empty, opaque or unverified escape notation",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: EquationSetScriptParams, output: MutationResultShape,
    },
    EquationSetProperties {
        name: "equation.setProperties", cli: "equation-set-properties", mcp: "equation_set_properties",
        summary: "Change only requested equation props: baseLine, textColor #RRGGBB, font, positive baseUnit, lineMode, version; preserve script and size; supports dryRun/batch/undo",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: EquationSetPropertiesParams, output: MutationResultShape,
    },
    CommandList {
        name: "command.list",
        cli: "command-list",
        mcp: "command_list",
        summary: "List all registered commands and their capabilities",
        category: Introspection,
        mutates: false, doc: false, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: EmptyParams, output: GenericResultShape,
    },
    CommandDescribe {
        name: "command.describe",
        cli: "command-describe",
        mcp: "command_describe",
        summary: "Describe one command's input/output JSON Schema and policies",
        category: Introspection,
        mutates: false, doc: false, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: CommandDescribeParams, output: CommandDescriptor,
    },
    DocumentOpen {
        name: "document.open",
        cli: "document-open",
        mcp: "document_open",
        summary: "Open an .hwpx document or .hwpwork project into the session",
        category: Lifecycle,
        mutates: false, doc: false, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: DocumentOpenParams, output: GenericResultShape,
    },
    DocumentInspect {
        name: "document.inspect",
        cli: "document-inspect",
        mcp: "document_inspect",
        summary: "Return paged structural outline of the open document",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: DocumentInspectParams, output: InspectResultShape,
    },
    DocumentStats {
        name: "document.stats",
        cli: "document-stats",
        mcp: "document_stats",
        summary: "Return document summary metrics across structural elements and character count",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: DocumentStatsParams, output: DocumentStatsResult,
    },
    DocumentValidate {
        name: "document.validate", cli: "document-validate", mcp: "document_validate",
        summary: "Compare the document with the public OWPML element/attribute dictionary and report unknown elements/attributes, unresolved charPr/paraPr/style/borderFill references, missing package members, count mismatches (itemCnt/fontCnt/secCnt), duplicate ids and unused resources as paged findings with severity and code; never modifies the document",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: DocumentValidateParams, output: DocumentValidateResultShape,
    },
    SectionList {
        name: "section.list",
        cli: "section-list",
        mcp: "section_list",
        summary: "List document sections with paper dimensions, margins, and column layouts",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: SectionListParams, output: SectionListResult,
    },
    NoteList {
        name: "note.list",
        cli: "note-list",
        mcp: "note_list",
        summary: "List footnotes and endnotes with numbering, body paragraphs, and references",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: NoteListParams, output: NoteListResult,
    },
    DocumentClose {
        name: "document.close",
        cli: "document-close",
        mcp: "document_close",
        summary: "Close the open document and release any bound project lock",
        category: Lifecycle,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: EmptyParams, output: GenericResultShape,
    },
    ElementQuery {
        name: "element.query",
        cli: "element-query",
        mcp: "element_query",
        summary: "Query elements by kind, codepoint substring, ancestor, or table cell; includeText adds full paragraph/cell text, paged with limit and nextCursor",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: ElementQueryParams, output: QueryResultShape,
    },
    ElementGet {
        name: "element.get",
        cli: "element-get",
        mcp: "element_get",
        summary: "Get detailed properties and full text of one element by nodeId",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: ElementGetParams, output: GetResultShape,
    },
    TableSetColumnWidths {
        name: "table.setColumnWidths", cli: "table-set-column-widths", mcp: "table_set_column_widths",
        summary: "Set positive absolute column widths (exact widths array or uniform width); resize merged cells by track sums and report adjusted tableSize/changedCells; no new nodes", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: TableSetColumnWidthsParams, output: MutationResultShape,
    },
    TableSetRowHeights {
        name: "table.setRowHeights", cli: "table-set-row-heights", mcp: "table_set_row_heights",
        summary: "Set positive row minimum heights (exact heights array or uniform height); synchronize cellSz and table height; effective margins must leave content space", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: TableSetRowHeightsParams, output: MutationResultShape,
    },
    CellSetFormat {
        name: "cell.setFormat", cli: "cell-set-format", mcp: "cell_set_format",
        summary: "Set existing borderFillId, background #RRGGBB or none, verticalAlign, and partial cellMargin; default reuses only an exact existing resource, while createResources=true may append one validated borderFill clone with preserved donor borders; never mutates an existing resource", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: CellSetFormatParams, output: MutationResultShape,
    },
    CellSetSize {
        name: "cell.setSize", cli: "cell-set-size", mcp: "cell_set_size",
        summary: "Resize a nonmerged cell by changing its whole column/row tracks and table total; report affected cells; merged anchors explicitly unsupported", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: CellSetSizeParams, output: MutationResultShape,
    },
    CellMerge {
        name: "cell.merge", cli: "cell-merge", mcp: "cell_merge",
        summary: "Merge the `rowSpan` x `colSpan` area of table `target` whose top-left cell has the 0-based address `row`,`col` into one cell; the top-left cell keeps its nodeId, attributes, borders and margins; the area must cover whole cells; content of the other cells is refused by default, kept with content=append, deleted only with content=discard; refuses an area that would leave a row or column in which no cell starts", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: CellMergeParams, output: CellSpanResultShape,
    },
    CellSplit {
        name: "cell.split", cli: "cell-split", mcp: "cell_split",
        summary: "Undo a merge: turn merged cell `target` into rowSpan x colSpan single cells; the top-left one keeps the content and nodeId, the new empty cells copy its attributes, borders and margins; sizes come from the table's own columns and rows; refuses a cell that is not merged", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: CellSplitParams, output: CellSpanResultShape,
    },
    TableInsertRow {
        name: "table.insertRow", cli: "table-insert-row", mcp: "table_insert_row",
        summary: "Insert `count` (default 1) empty rows into a table so the first new row gets 0-based address `index` (0..=rowCnt); new cells clone a neighbouring row's attributes and borders with empty text; creates new cell/paragraph nodes with new nodeIds; a vertically merged cell around `index` grows over the new rows", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: TableInsertRowParams, output: TableStructureResultShape,
    },
    TableDeleteRow {
        name: "table.deleteRow", cli: "table-delete-row", mcp: "table_delete_row",
        summary: "Delete `count` (default 1) rows starting at 0-based address `index`; removes their cell/paragraph nodes (Undo restores the same nodeIds); merged cells reaching in from above shrink; refuses merged cells that start in the range and continue below it, cells holding objects or fields, and deleting every row", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: TableDeleteRowParams, output: TableStructureResultShape,
    },
    TableInsertColumn {
        name: "table.insertColumn", cli: "table-insert-column", mcp: "table_insert_column",
        summary: "Insert `count` (default 1) empty columns so the first new column gets 0-based address `index` (0..=colCnt); the table widens by the cloned neighbour column's width; refuses boundaries that split merged cells", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: TableInsertColumnParams, output: TableStructureResultShape,
    },
    TableDeleteColumn {
        name: "table.deleteColumn", cli: "table-delete-column", mcp: "table_delete_column",
        summary: "Delete `count` (default 1) columns starting at 0-based address `index`; the table narrows by their widths; refuses merged cells in the range, cells holding objects or fields, and deleting every column", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: TableDeleteColumnParams, output: TableStructureResultShape,
    },
    ParagraphInsert {
        name: "paragraph.insert", cli: "paragraph-insert", mcp: "paragraph_insert",
        summary: "Insert `count` (default 1) paragraphs before or after `target`, cloning its paragraph shape and first run's character shape, or those of the paragraph `formatFrom`; `text` may contain literal tabs (native hp:tab) but no line breaks; creates new paragraph nodes with new nodeIds; refuses targets inside footnotes/text boxes and targets that own the section properties when inserting before them", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: ParagraphInsertParams, output: ParagraphStructureResultShape,
    },
    ParagraphDelete {
        name: "paragraph.delete", cli: "paragraph-delete", mcp: "paragraph_delete",
        summary: "Delete `count` (default 1) paragraphs from `target` on; removes their nodes (Undo restores the same nodeIds); refuses paragraphs holding tables, objects, fields, notes or section properties and refuses emptying a container", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: ParagraphDeleteParams, output: ParagraphStructureResultShape,
    },
    TableInsert {
        name: "table.insert", cli: "table-insert", mcp: "table_insert",
        summary: "Insert one rectangular table on a new carrier paragraph before/after a top-level `target`; explicit rows, columns and positive HWPUNIT width/rowHeight (<=1000000), optional `cells` as one string array per row (<=1024 cells); optional style fields headerRows/headerBold/headerBackground/textHeightHwpunit/columnAlign/verticalAlign/borderFillId; headerRows is style-only and never sets repeatHeader; default reuses existing header resources only, while createResources=true may append validated borderFill/charPr/paraPr clones; creates new carrier/table/cell/paragraph nodes with new nodeIds; refuses nested anchors and a `before` insert over the section-properties paragraph", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: TableInsertParams, output: ObjectStructureResultShape,
    },
    TableDelete {
        name: "table.delete", cli: "table-delete", mcp: "table_delete",
        summary: "Remove only the target table's XML subtree from its carrier paragraph; preserves the carrier paragraph, section properties, sibling content and every existing media entry; removes the table/cell/paragraph nodes (Undo restores the same nodeIds); refuses a table nested inside a cell", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: TableDeleteParams, output: ObjectStructureResultShape,
    },
    EquationInsert {
        name: "equation.insert", cli: "equation-insert", mcp: "equation_insert",
        summary: "Insert one native HWP equation on a new carrier paragraph before/after a section or table-cell paragraph `target`, or `into` an empty cell; explicit script (bounded HWP notation, never Unicode/LaTeX substitution) and positive HWPUNIT width/height (<=1000000); no existing equation is required; creates a new equation node (and carrier-paragraph node unless `into`) with new nodeIds; warns when wider than the cell; refuses nested-table, header/footer, note and text-box anchors", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: EquationInsertParams, output: ObjectStructureResultShape,
    },
    EquationMeasure {
        name: "equation.measure", cli: "equation-measure", mcp: "equation_measure",
        summary: "Measure a bounded HWP equation script with the configured rhwp renderer and return a suggested HWPUNIT width/height (1..=1000000), baseUnit, renderer identity/hash and nativeComparison not_checked; document-free, read-only, never changes a document, no heuristic fallback; requires the sandboxed renderer", category: Query,
        mutates: false, doc: false, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None, params: EquationMeasureParams, output: EquationMeasureResultShape,
    },
    ImageInsert {
        name: "image.insert", cli: "image-insert", mcp: "image_insert",
        summary: "Insert one picture on a new carrier paragraph before/after a section or table-cell paragraph `target`, or `into` an empty cell; reads `path` once under the input root and freezes the validated PNG/JPEG bytes; positive HWPUNIT width/height (<=1000000); appends one media entry and manifest item without modifying existing media; no existing picture is required; creates a new picture node (and carrier-paragraph node unless `into`) with new nodeIds; warns when wider than the cell; refuses nested-table, header/footer, note and text-box anchors", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: ImageInsertParams, output: ObjectStructureResultShape,
    },
    LinkList {
        name: "link.list",
        cli: "link-list",
        mcp: "link_list",
        summary: "List HYPERLINK fields with their raw parameters, display text, and internal/external target",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: LinkListParams, output: LinkListResultShape,
    },
    TrackChangeList {
        name: "trackchange.list",
        cli: "trackchange-list",
        mcp: "trackchange_list",
        summary: "List track-change marks with position and kind plus the header author records; track-change documents stay read-only",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: TrackChangeListParams, output: TrackChangeListResultShape,
    },
    BookmarkList {
        name: "bookmark.list",
        cli: "bookmark-list",
        mcp: "bookmark_list",
        summary: "List bookmark markers (hp:bookmark controls and BOOKMARK field spans) with name, paragraph nodeId, grapheme offset and raw parameters; unnamed markers stay unnamed",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: BookmarkListParams, output: BookmarkListResultShape,
    },
    MemoList {
        name: "memo.list",
        cli: "memo-list",
        mcp: "memo_list",
        summary: "List memos (MEMO fields and hp:memo controls) with id, author, time, shape reference, anchor paragraph, body paragraphs and text; unstated attributes stay null",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: MemoListParams, output: MemoListResultShape,
    },
    SectionGetPage {
        name: "section.getPage", cli: "section-get-page", mcp: "section_get_page",
        summary: "Read explicit page, margin, numbering, visibility and grid values; absent attributes are null with unspecified source; no inherited defaults inferred", category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: SectionGetPageParams, output: GenericResultShape,
    },
    SectionSetPage {
        name: "section.setPage", cli: "section-set-page", mcp: "section_set_page",
        summary: "Edit only requested existing-section page/margin attributes in HWPUNIT; reject non-positive body area; never create nodes", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: SectionSetPageParams, output: MutationResultShape,
    },
    SectionSetPageNumbering {
        name: "section.setPageNumbering", cli: "section-set-page-numbering", mcp: "section_set_page_numbering",
        summary: "Edit only requested pageStartsOn BOTH/EVEN/ODD and page start number; preserve pic/tbl/equation counters", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: SectionSetPageNumberingParams, output: MutationResultShape,
    },
    SectionSetVisibility {
        name: "section.setVisibility", cli: "section-set-visibility", mcp: "section_set_visibility",
        summary: "Edit only requested first-page visibility flags and border/fill; preserve all other attributes and children", category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: SectionSetVisibilityParams, output: MutationResultShape,
    },
    StyleList {
        name: "style.list", cli: "style-list", mcp: "style_list",
        summary: "List header styles, character/paragraph properties and border fills (or, with kind=fontFace, the document's font faces; text.format accepts those with ambiguous=false) with literal XML usage counts and unresolved-reference totals/examples; optional kind, limit and cursor",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: StyleListParams, output: StyleListResult,
    },
    TableGet {
        name: "table.get", cli: "table-get", mcp: "table_get",
        summary: "Read table geometry, explicit cells, merged coverage, paragraph previews and border/margin references; optional section/paragraph scope or one table nodeId, limit and cursor",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: TableGetParams, output: PagedQueryResult<hae_model::resource_query::TableView>,
    },
    PictureList {
        name: "picture.list", cli: "picture-list", mcp: "picture_list",
        summary: "List picture frames, original/current sizes, payload SHA-256, captions, crop/effect/flip flags, external status and document-wide duplicate media references; optional scope, limit and cursor",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: PictureListParams, output: PagedQueryResult<hae_model::resource_query::PictureView>,
    },
    TextFormat {
        name: "text.format", cli: "text-format", mcp: "text_format",
        summary: "Format a non-empty grapheme range, or the whole paragraph when range is omitted: bold/italic/underline/strikeout, heightHwpunit 100..100000, textColor #RRGGBB, font (a face already in the document), script superscript/subscript/normal; reuse or add one charPr (whole paragraph: one per distinct source shape); preserve skips controls and rejects field boundaries",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: TextFormatParams, output: MutationResultShape,
    },
    TextReplace {
        name: "text.replace",
        cli: "text-replace",
        mcp: "text_replace",
        summary: "Replace a grapheme range, insert at a zero-length range/paragraph edge, or insert before/after an existing control; literal tabs become native hp:tab",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: TextReplaceParams, output: MutationResultShape,
    },
    FieldList {
        name: "field.list", cli: "field-list", mcp: "field_list",
        summary: "List field markers, names/IDs, raw Command, current values and safe filling availability in a document or scope, paged with nextCursor",
        category: Query, mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None, params: FieldListParams, output: FieldListResultShape,
    },
    Hwp5Inspect {
        name: "hwp5.inspect", cli: "hwp5-inspect", mcp: "hwp5_inspect",
        summary: "Read a legacy HWP 5.0 (.hwp) file directly: FileHeader version/compression/encryption flags, section and paragraph counts, and paged paragraph text previews",
        category: Query, mutates: false, doc: false, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None, params: Hwp5InspectParams, output: Hwp5InspectResultShape,
    },
    FieldSetText {
        name: "field.setText", cli: "field-set-text", mcp: "field_set_text",
        summary: "Fill CLICK_HERE/CLICKHERE/HYPERLINK text in one paragraph, preserving markers/parameters/runs; rejects ambiguous or unsafe fields",
        category: Mutation, mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None, params: FieldSetTextParams, output: MutationResultShape,
    },
    TextReplaceAll {
        name: "text.replaceAll",
        cli: "text-replace-all",
        mcp: "text_replace_all",
        summary: "Replace every exact match of a string in the document or a scope subtree; skips matches that cross objects or graphemes and reports them",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: TextReplaceAllParams, output: ReplaceAllResultShape,
    },
    ParagraphFormat {
        name: "paragraph.format",
        cli: "paragraph-format",
        mcp: "paragraph_format",
        summary: "Change paragraph alignment, percent line spacing, margins, first-line or hanging indent, spacing before/after and/or the optional keepWithNext/keepLines/widowOrphan/pageBreakBefore flags on existing breakSetting attributes; missing native structure is refused, never synthesized",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: ParagraphFormatParams, output: MutationResultShape,
    },
    CellSetText {
        name: "cell.setText",
        cli: "cell-set-text",
        mcp: "cell_set_text",
        summary: "Replace cell paragraphs (merged allowed); legacy paragraphs array requires the exact existing count, while allowParagraphCountChange with optional per-result paragraphSources (original 0-based donors) resizes and clones donor paraPr/charPr formats; controls preserve keeps objects only on the legacy path",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: CellSetTextParams, output: MutationResultShape,
    },
    FormFill {
        name: "form.fill",
        cli: "form-fill",
        mcp: "form_fill",
        summary: "Fill empty value cells from exact label cells: same-row right cell, else the cell below; strict (default) rejects the whole request if any label fails, strict:false fills the resolvable labels and reports the rest",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: FormFillParams, output: FormFillResultShape,
    },
    ImageReplace {
        name: "image.replace",
        cli: "image-replace",
        mcp: "image_replace",
        summary: "Replace a picture's media with a validated static PNG or JPEG",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: ImageReplaceParams, output: MutationResultShape,
    },
    ParagraphSetStyle {
        name: "paragraph.setStyle", cli: "paragraph-set-style", mcp: "paragraph_set_style",
        summary: "Set styleIDRef on target or non-empty targets using an existing header styleId; no style creation or other paragraph attribute changes",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: ParagraphSetStyleParams, output: MutationResultShape,
    },
    ImageFit {
        name: "image.fit", cli: "image-fit", mcp: "image_fit",
        summary: "Fit existing image to its frame: contain preserves aspect inside, cover center-crops to fill, stretch fills; HWPUNIT source clipping, rendering matrices and embedded media preserved",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: ImageFitParams, output: MutationResultShape,
    },
    HeaderSetText {
        name: "header.setText", cli: "header-set-text", mcp: "header_set_text",
        summary: "Replace existing header/footer paragraph text by section scope (default first), kind and paragraphIndex (default 0); refuse controls, never create headers",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: HeaderSetTextParams, output: MutationResultShape,
    },
    CommandBatch {
        name: "command.batch",
        cli: "command-batch",
        mcp: "command_batch",
        summary: "Apply multiple edit steps atomically as one revision and history unit; a step can target what an earlier step created with $steps[N].<selector>",
        category: Mutation,
        mutates: true, doc: true, ver: true, seq: true, dry: true, hist: true,
        stage1: true, reason: None,
        params: CommandBatchParams, output: CommandBatchResultShape,
    },
    HistoryUndo {
        name: "history.undo",
        cli: "history-undo",
        mcp: "history_undo",
        summary: "Restore the previous committed document snapshot and advance revision",
        category: History,
        mutates: true, doc: true, ver: true, seq: true, dry: false, hist: false,
        stage1: true, reason: None,
        params: EmptyParams, output: MutationResultShape,
    },
    HistoryRedo {
        name: "history.redo",
        cli: "history-redo",
        mcp: "history_redo",
        summary: "Restore the next undone document snapshot without re-running commands",
        category: History,
        mutates: true, doc: true, ver: true, seq: true, dry: false, hist: false,
        stage1: true, reason: None,
        params: EmptyParams, output: MutationResultShape,
    },
    HistoryClear {
        name: "history.clear",
        cli: "history-clear",
        mcp: "history_clear",
        summary: "Clear all undo and redo history units without changing content revision",
        category: History,
        mutates: false, doc: true, ver: false, seq: true, dry: false, hist: false,
        stage1: true, reason: None,
        params: EmptyParams, output: GenericResultShape,
    },
    DocumentSnapshot {
        name: "document.snapshot",
        cli: "document-snapshot",
        mcp: "document_snapshot",
        summary: "Capture an explicit in-session snapshot for later diffing",
        category: Snapshot,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: SnapshotCreateParams, output: GenericResultShape,
    },
    SnapshotRelease {
        name: "snapshot.release",
        cli: "snapshot-release",
        mcp: "snapshot_release",
        summary: "Release an explicit snapshot by snapshotId using requestSequence",
        category: Snapshot,
        mutates: false, doc: true, ver: false, seq: true, dry: false, hist: false,
        stage1: true, reason: None,
        params: SnapshotReleaseParams, output: GenericResultShape,
    },
    DocumentDiff {
        name: "document.diff",
        cli: "document-diff",
        mcp: "document_diff",
        summary: "Compare semantic content, media, and cache changes between snapshots",
        category: Snapshot,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: DocumentDiffParams, output: GenericResultShape,
    },
    DocumentPreview {
        name: "document.preview",
        cli: "document-preview",
        mcp: "document_preview",
        summary: "Render SVG/PNG previews with a configured adapter; otherwise RENDERER_UNAVAILABLE (renderer_not_configured)",
        category: Preview,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: false, reason: Some("renderer_not_configured"),
        params: DocumentPreviewParams, output: GenericResultShape,
    },
    DocumentLayoutMap {
        name: "document.layoutMap",
        cli: "document-layout-map",
        mcp: "document_layout_map",
        summary: "Map 1-based physical pages to existing nodeIds (and nodeIds to pages) from the configured renderer; read-only, no PNG/SVG; otherwise RENDERER_UNAVAILABLE (renderer_not_configured)",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: false, reason: Some("renderer_not_configured"),
        params: DocumentLayoutMapParams, output: GenericResultShape,
    },
    ProjectSave {
        name: "project.save",
        cli: "project-save",
        mcp: "project_save",
        summary: "Atomically save and verify a .hwpwork project file",
        category: Persistence,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: ProjectSaveParams, output: GenericResultShape,
    },
    DocumentCreate {
        name: "document.create", cli: "document-create", mcp: "document_create",
        summary: "Create a new, openable HWPX document (title and paragraphs; the first paragraph carries the section properties) and publish it as a new file under the output root after independent verification; needs no open document and never overwrites", category: Persistence,
        mutates: false, doc: false, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None, params: DocumentCreateParams, output: DocumentCreateResultShape,
    },
    DocumentExport {
        name: "document.export",
        cli: "document-export",
        mcp: "document_export",
        summary: "Export the current document to a new .hwpx file after independent verification",
        category: Persistence,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: DocumentExportParams, output: GenericResultShape,
    },
    DocumentExportText {
        name: "document.exportText",
        cli: "document-export-text",
        mcp: "document_export_text",
        summary: "Write the document as Markdown or HTML to a new file (tables, merged cells, pictures as media references, equations as raw script, notes, headers/footers); never changes the document",
        category: Query,
        mutates: false, doc: true, ver: false, seq: false, dry: false, hist: false,
        stage1: true, reason: None,
        params: DocumentExportTextParams, output: ExportTextResultShape,
    },
}

#[cfg(test)]
mod char_format_tests {
    use crate::SessionExecutor;
    use serde_json::json;

    #[test]
    fn text_format_dry_run_undo_redo_and_batch_use_the_session_gate() {
        let root = std::env::temp_dir().join(hae_model::new_id("char-format-").unwrap());
        std::fs::create_dir(&root).unwrap();
        let input = root.join("input.hwpx");
        let bytes = include_bytes!("../../../tests/fixtures/editing/char_format.hwpx");
        std::fs::write(&input, bytes).unwrap();
        let mut exec = SessionExecutor::new(&root, &root, hae_diag::Limits::default()).unwrap();
        assert!(
            exec.call("document.open", json!({"path":input}), None, false)
                .ok
        );
        let found = exec.call("element.query", json!({"kind":"paragraph"}), None, false);
        let id = found.result.unwrap()["matches"][0]["nodeId"].clone();
        let params = json!({"target":id,"range":{"start":1,"end":4},"props":{"bold":true}});
        let dry = exec.call("text.format", params.clone(), Some(0), true);
        assert!(dry.ok, "{:?}", dry.diagnostics);
        let out0 = root.join("dry.hwpx");
        assert!(
            exec.call("document.export", json!({"path":out0}), None, false)
                .ok
        );
        assert_eq!(std::fs::read(out0).unwrap(), bytes);
        let applied = exec.call("text.format", params.clone(), Some(0), false);
        assert!(applied.ok, "{:?}", applied.diagnostics);
        let out1 = root.join("applied.hwpx");
        assert!(
            exec.call("document.export", json!({"path":out1}), None, false)
                .ok
        );
        assert!(exec.call("history.undo", json!({}), Some(1), false).ok);
        let out2 = root.join("undo.hwpx");
        assert!(
            exec.call("document.export", json!({"path":out2}), None, false)
                .ok
        );
        assert_eq!(std::fs::read(out2).unwrap(), bytes);
        assert!(exec.call("history.redo", json!({}), Some(2), false).ok);
        let out3 = root.join("redo.hwpx");
        assert!(
            exec.call("document.export", json!({"path":out3}), None, false)
                .ok
        );
        assert_eq!(std::fs::read(out1).unwrap(), std::fs::read(out3).unwrap());
        let batch = exec.call("command.batch", json!({"steps":[
            {"command":"text.format","params":{"target":id,"range":{"start":0,"end":1},"props":{"italic":true}}},
            {"command":"text.replace","params":{"target":id,"range":{"start":4,"end":6},"text":"XY"}}
        ]}), Some(3), false);
        assert!(batch.ok, "{:?}", batch.diagnostics);
        assert_eq!(batch.result.unwrap()["afterVersion"], 4);
        std::fs::remove_dir_all(root).unwrap();
    }
}
