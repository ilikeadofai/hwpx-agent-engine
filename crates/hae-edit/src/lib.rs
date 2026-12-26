//! hae-edit: Bounded edits, lineseg cache policy and PrvText update.
//!
//! Edits are applied in order to a candidate [`Document`]; each step is a set
//! of byte splices followed by [`Document::rebuild`] (the commit gate). Cache
//! invalidation and PrvText run once at the end of a batch (spec §8, §11).

mod budget;
mod cell_resize;
mod cell_span;
mod char_format;
mod equation;
mod equation_insert;
mod equation_script;
mod fields;
mod fit;
mod form_fill;
mod format;
mod image;
mod image_insert;
mod narrow;
mod object_structure;
mod paragraph_structure;
mod replace_all;
mod section;
mod step_refs;
mod style_resources;
mod table;
mod table_insert;
mod table_structure;
mod text;

use hae_diag::{Code, Diagnostic, EngineError, Result, Stage};
use hae_model::{Document, Kind, Node, NodeRemap, StructureDelta, TableRemap};
use hae_xml::{ParseOptions, XmlDoc};
use serde::Serialize;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

pub use budget::{
    preflight_batch_budget, preflight_edit_budget, preflight_edit_budget_plan, EditBudgetPlan,
};
pub use cell_span::MergeContent;
pub use char_format::{CharProps, CharScript};
pub use equation::EquationProps;
pub use equation_insert::validate_script;
pub use equation_script::diagnostics as equation_script_diagnostics;
pub use fit::FitMode;
pub use form_fill::{
    FilledCell, FormFillIntent, FormFillReport, SkippedFill, SKIP_AMBIGUOUS_LABEL,
    SKIP_AMBIGUOUS_TARGET, SKIP_CONFLICTING_TARGET, SKIP_LABEL_NOT_FOUND, SKIP_NO_CELL_GEOMETRY,
    SKIP_NO_TARGET_CELL, SKIP_TARGET_HOLDS_FIELD, SKIP_TARGET_NOT_EMPTY,
};
pub use format::{Alignment, LineSpacing, ParagraphMargins};
pub use image::ImageBytes;
pub use replace_all::{
    GraphemeRange, MatchPreview, ReplaceAllReport, SkippedGroup, SkippedLocation,
    DEFAULT_MAX_MATCHES, HARD_MAX_MATCHES,
};
pub use section::{resolve_section, Margins, PageNumbering, PageSettings, Visibility};
pub use step_refs::{
    collect_step_references, is_step_reference, parse_step_reference, step_reference_error,
    ResolvedReference, StepReference, StepSelector,
};
pub use table::{CellFormat, CellMargin, VerticalAlign};
pub use table_insert::TableStyle;
pub use text::{ControlsPlacement, TextInsertAt, TextPlacement};

/// Resource allowance for one [`apply_with_budget`] call.
///
/// `remaining_memory` is the session budget that is still free after the
/// current document, history and snapshots, not the configured maximum. The
/// editor charges source walks, templates, synthesized bytes, remap lists and
/// response-bound predictions against it before allocating. `apply` uses the
/// configured document limits for standalone callers that do not own session
/// accounting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditBudget {
    pub remaining_memory: u64,
    pub max_response_bytes: u64,
}

impl EditBudget {
    pub fn from_limits(limits: &hae_diag::Limits) -> Self {
        Self {
            remaining_memory: limits.max_session_memory,
            max_response_bytes: limits.max_response_bytes,
        }
    }
}

/// Measured and conservatively pre-charged resource use of one
/// [`apply_with_budget`] call. The counters are diagnostic: they let a caller
/// distinguish the pre-clone reservation from resize work, response
/// prediction and model/tree visits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetUsage {
    /// Heap estimate reserved before `Document::clone()`.
    pub clone_bytes: u64,
    /// Per-operation envelope/index metadata reserved before the op loop.
    pub operation_bytes: u64,
    /// Resize-specific source/template/remap/synth/report bytes.
    pub resize_bytes: u64,
    /// Predicted resize response bytes accumulated across the batch.
    pub response_bytes: u64,
    /// Node/element visits accounted by resize scans and the anchor pass.
    pub node_visits: u64,
    /// Cache-finalizer paragraph/cut visits.
    pub finalizer_visits: u64,
    /// Nodes in the input document.
    pub document_nodes: u64,
    /// Paragraph nodes in the input document.
    pub paragraph_nodes: u64,
}

/// Conservative heap estimate for cloning `doc` into a [`Draft`].
///
/// `Document::clone` copies `Vec<Node>` and every owned `String` in each node,
/// the `by_id` map keys, the package-entry vector and names, and allocates
/// BTreeMap nodes for the XML/analytics maps. Payload buffers are `Arc`-shared
/// and are therefore not counted as copies. The estimate deliberately uses
/// `size_of::<Node>()` plus live capacities rather than a small fixed
/// per-node constant.
pub fn estimated_clone_bytes(doc: &Document) -> u64 {
    let mut total = std::mem::size_of::<Document>() as u64;
    total = total.saturating_add(
        doc.nodes
            .capacity()
            .saturating_mul(std::mem::size_of::<hae_model::Node>()) as u64,
    );
    for n in &doc.nodes {
        total = total
            .saturating_add(n.id.capacity() as u64)
            .saturating_add(n.entry.capacity() as u64)
            .saturating_add(
                n.parent
                    .as_ref()
                    .map_or(0, |s| s.capacity())
                    .saturating_add(n.locked.as_ref().map_or(0, |s| s.capacity()))
                    as u64,
            );
    }
    // by_id owns one key String per node plus bucket/entry overhead.
    total = total.saturating_add(doc.nodes.len().saturating_mul(
        std::mem::size_of::<String>().saturating_add(std::mem::size_of::<usize>() * 4),
    ) as u64);
    total = total.saturating_add(
        doc.state
            .entries
            .capacity()
            .saturating_mul(std::mem::size_of::<hae_package::Entry>()) as u64,
    );
    for e in &doc.state.entries {
        total = total.saturating_add(e.name.capacity() as u64);
    }
    // BTreeMap/Arc and package-info vectors: a conservative per-entry envelope.
    for name in doc.xml.keys() {
        total = total
            .saturating_add(name.capacity() as u64)
            .saturating_add(192);
    }
    for section in &doc.info.sections {
        total = total.saturating_add(section.capacity() as u64 + 128);
    }
    for signature in &doc.info.signature_entries {
        total = total.saturating_add(signature.capacity() as u64 + 128);
    }
    for item in &doc.info.manifest {
        total = total
            .saturating_add(std::mem::size_of::<hae_package::ManifestItem>() as u64)
            .saturating_add(item.id.capacity() as u64)
            .saturating_add(item.href.capacity() as u64)
            .saturating_add(item.entry.capacity() as u64)
            .saturating_add(item.media_type.capacity() as u64);
    }
    total = total
        .saturating_add(doc.info.rootfile.capacity() as u64)
        .saturating_add(doc.info.header.as_ref().map_or(0, |s| s.capacity() + 16) as u64)
        .saturating_add(doc.info.prv_text.as_ref().map_or(0, |s| s.capacity() + 16) as u64)
        .saturating_add(doc.info.prv_image.as_ref().map_or(0, |s| s.capacity() + 16) as u64);
    total = total.saturating_add((doc.stale_layout.capacity() as u64).saturating_mul(32));
    for entry in &doc.stale_layout {
        total = total.saturating_add(entry.capacity() as u64);
    }
    total = total.saturating_add(
        doc.permissions
            .readonly_reasons
            .iter()
            .map(|s| s.capacity() as u64 + 16)
            .sum::<u64>(),
    );
    total
}

/// One edit command (spec §6). Ranges are grapheme-cluster indices.
#[derive(Debug, Clone)]
pub enum EditOp {
    TableSetColumnWidths {
        target: String,
        widths: Option<Vec<u32>>,
        width: Option<u32>,
    },
    TableSetRowHeights {
        target: String,
        heights: Option<Vec<u32>>,
        height: Option<u32>,
    },
    /// Insert `count` (default 1) empty rows so the first new row gets address `index`.
    TableInsertRow {
        target: String,
        index: usize,
        count: Option<usize>,
    },
    /// Delete `count` (default 1) rows starting at address `index`.
    TableDeleteRow {
        target: String,
        index: usize,
        count: Option<usize>,
    },
    TableInsertColumn {
        target: String,
        index: usize,
        count: Option<usize>,
    },
    TableDeleteColumn {
        target: String,
        index: usize,
        count: Option<usize>,
    },
    CellSetFormat {
        target: String,
        format: CellFormat,
    },
    CellSetSize {
        target: String,
        width: Option<u32>,
        height: Option<u32>,
    },
    /// Turn the `row_span` x `col_span` area of table `target` whose top-left
    /// address is (`row`, `col`) into one cell.
    CellMerge {
        target: String,
        row: usize,
        col: usize,
        row_span: usize,
        col_span: usize,
        content: MergeContent,
    },
    /// Turn merged cell `target` back into single cells.
    CellSplit {
        target: String,
    },
    EquationSetScript {
        target: String,
        script: String,
    },
    EquationSetProperties {
        target: String,
        props: EquationProps,
    },
    ParagraphSetStyle {
        targets: Vec<String>,
        style_id: u32,
    },
    ImageFit {
        target: String,
        mode: FitMode,
    },
    HeaderSetText {
        scope: Option<String>,
        kind: String,
        paragraph_index: usize,
        text: String,
    },
    SectionSetPage {
        target: String,
        settings: PageSettings,
    },
    SectionSetPageNumbering {
        target: String,
        settings: PageNumbering,
    },
    SectionSetVisibility {
        target: String,
        settings: Visibility,
    },

    FieldSetText {
        target: String,
        text: String,
        name: Option<String>,
        fieldid: Option<String>,
        occurrence: Option<usize>,
    },
    TextFormat {
        target: String,
        /// `None` formats the whole paragraph as it stands at this step.
        range: Option<Range<usize>>,
        props: CharProps,
        preserve: bool,
    },
    TextReplace {
        target: String,
        /// `None` when `insert_at` addresses a control boundary.
        range: Option<Range<usize>>,
        text: String,
        preserve: bool,
        insert_at: Option<TextInsertAt>,
        controls_placement: ControlsPlacement,
    },
    /// Exact-match replacement over the document or a `scope` subtree.
    TextReplaceAll {
        find: String,
        text: String,
        scope: Option<String>,
        max_matches: usize,
    },
    ParagraphFormat {
        target: String,
        alignment: Option<Alignment>,
        line_spacing: Option<LineSpacing>,
        keep_with_next: Option<bool>,
        keep_lines: Option<bool>,
        widow_orphan: Option<bool>,
        page_break_before: Option<bool>,
        margins: ParagraphMargins,
    },
    CellSetText {
        target: String,
        text: String,
        preserve: bool,
    },
    CellSetParagraphs {
        target: String,
        paragraphs: Vec<String>,
        preserve: bool,
        /// Explicit opt-in: allow the result to have a different paragraph
        /// count than the source cell. Omitted/false keeps the legacy
        /// exact-count contract.
        allow_paragraph_count_change: bool,
        /// Optional per-result donor index into the ORIGINAL cell paragraph
        /// list. Only valid with `allow_paragraph_count_change`.
        paragraph_sources: Option<Vec<usize>>,
    },
    /// Label-based form fill over tables (0.3 TB-07).
    FormFill {
        values: BTreeMap<String, String>,
        scope: Option<String>,
        strict: bool,
    },
    ImageReplace {
        target: String,
        image: ImageBytes,
    },
    /// Insert `count` (default 1) paragraphs before or after `target` (0.4).
    ParagraphInsert {
        target: String,
        position: String,
        text: Option<String>,
        count: Option<usize>,
        /// Paragraph whose shape, style and character shape are used instead
        /// of the target's.
        format_from: Option<String>,
    },
    /// Delete `count` (default 1) paragraphs starting at `target` (0.4).
    ParagraphDelete {
        target: String,
        count: Option<usize>,
    },
    /// Insert one rectangular table on a new carrier paragraph before/after
    /// `target` (0.4 object creation). All dimensions are explicit HWPUNIT.
    TableInsert {
        target: String,
        position: String,
        rows: u32,
        columns: u32,
        width: u32,
        row_height: u32,
        cells: Vec<Vec<String>>,
        style: TableStyle,
    },
    /// Remove only the `target` table's XML subtree (0.4 object creation).
    TableDelete {
        target: String,
    },
    /// Insert one native equation on a new carrier paragraph (0.4).
    EquationInsert {
        target: String,
        position: String,
        script: String,
        width: u32,
        height: u32,
    },
    /// Insert one picture on a new carrier paragraph (0.4). `image` is the
    /// frozen, fully validated input.
    ImageInsert {
        target: String,
        position: String,
        image: ImageBytes,
        width: u32,
        height: u32,
    },
}

impl EditOp {
    pub fn target(&self) -> &str {
        match self {
            EditOp::ParagraphSetStyle { targets, .. } => targets.first().map_or("", String::as_str),
            EditOp::HeaderSetText { scope, .. } => scope.as_deref().unwrap_or(""),
            EditOp::TableSetColumnWidths { target, .. }
            | EditOp::TableSetRowHeights { target, .. }
            | EditOp::TableInsertRow { target, .. }
            | EditOp::TableDeleteRow { target, .. }
            | EditOp::TableInsertColumn { target, .. }
            | EditOp::TableDeleteColumn { target, .. }
            | EditOp::CellSetFormat { target, .. }
            | EditOp::CellSetSize { target, .. }
            | EditOp::CellMerge { target, .. }
            | EditOp::CellSplit { target }
            | EditOp::EquationSetScript { target, .. }
            | EditOp::EquationSetProperties { target, .. }
            | EditOp::ImageFit { target, .. }
            | EditOp::SectionSetPage { target, .. }
            | EditOp::SectionSetPageNumbering { target, .. }
            | EditOp::SectionSetVisibility { target, .. }
            | EditOp::FieldSetText { target, .. }
            | EditOp::TextFormat { target, .. }
            | EditOp::TextReplace { target, .. }
            | EditOp::ParagraphFormat { target, .. }
            | EditOp::CellSetText { target, .. }
            | EditOp::CellSetParagraphs { target, .. }
            | EditOp::ImageReplace { target, .. }
            | EditOp::ParagraphInsert { target, .. }
            | EditOp::ParagraphDelete { target, .. }
            | EditOp::TableInsert { target, .. }
            | EditOp::TableDelete { target, .. }
            | EditOp::EquationInsert { target, .. }
            | EditOp::ImageInsert { target, .. } => target,
            EditOp::TextReplaceAll { scope, .. } | EditOp::FormFill { scope, .. } => {
                scope.as_deref().unwrap_or("")
            }
        }
    }

    /// Every field that holds a nodeId, in a fixed order. A new nodeId field
    /// belongs here and in `node_fields_mut`, or it cannot hold a step reference.
    pub fn node_fields(&self) -> Vec<&String> {
        match self {
            EditOp::ParagraphSetStyle { targets, .. } => targets.iter().collect(),
            EditOp::ParagraphInsert {
                target,
                format_from,
                ..
            } => std::iter::once(target).chain(format_from).collect(),
            EditOp::HeaderSetText { scope, .. }
            | EditOp::TextReplaceAll { scope, .. }
            | EditOp::FormFill { scope, .. } => scope.iter().collect(),
            EditOp::TableSetColumnWidths { target, .. }
            | EditOp::TableSetRowHeights { target, .. }
            | EditOp::TableInsertRow { target, .. }
            | EditOp::TableDeleteRow { target, .. }
            | EditOp::TableInsertColumn { target, .. }
            | EditOp::TableDeleteColumn { target, .. }
            | EditOp::CellSetFormat { target, .. }
            | EditOp::CellSetSize { target, .. }
            | EditOp::CellMerge { target, .. }
            | EditOp::CellSplit { target }
            | EditOp::EquationSetScript { target, .. }
            | EditOp::EquationSetProperties { target, .. }
            | EditOp::ImageFit { target, .. }
            | EditOp::SectionSetPage { target, .. }
            | EditOp::SectionSetPageNumbering { target, .. }
            | EditOp::SectionSetVisibility { target, .. }
            | EditOp::FieldSetText { target, .. }
            | EditOp::TextFormat { target, .. }
            | EditOp::TextReplace { target, .. }
            | EditOp::ParagraphFormat { target, .. }
            | EditOp::CellSetText { target, .. }
            | EditOp::CellSetParagraphs { target, .. }
            | EditOp::ImageReplace { target, .. }
            | EditOp::ParagraphDelete { target, .. }
            | EditOp::TableInsert { target, .. }
            | EditOp::TableDelete { target, .. }
            | EditOp::EquationInsert { target, .. }
            | EditOp::ImageInsert { target, .. } => vec![target],
        }
    }

    pub(crate) fn node_fields_mut(&mut self) -> Vec<&mut String> {
        match self {
            EditOp::ParagraphSetStyle { targets, .. } => targets.iter_mut().collect(),
            EditOp::ParagraphInsert {
                target,
                format_from,
                ..
            } => std::iter::once(target).chain(format_from).collect(),
            EditOp::HeaderSetText { scope, .. }
            | EditOp::TextReplaceAll { scope, .. }
            | EditOp::FormFill { scope, .. } => scope.iter_mut().collect(),
            EditOp::TableSetColumnWidths { target, .. }
            | EditOp::TableSetRowHeights { target, .. }
            | EditOp::TableInsertRow { target, .. }
            | EditOp::TableDeleteRow { target, .. }
            | EditOp::TableInsertColumn { target, .. }
            | EditOp::TableDeleteColumn { target, .. }
            | EditOp::CellSetFormat { target, .. }
            | EditOp::CellSetSize { target, .. }
            | EditOp::CellMerge { target, .. }
            | EditOp::CellSplit { target }
            | EditOp::EquationSetScript { target, .. }
            | EditOp::EquationSetProperties { target, .. }
            | EditOp::ImageFit { target, .. }
            | EditOp::SectionSetPage { target, .. }
            | EditOp::SectionSetPageNumbering { target, .. }
            | EditOp::SectionSetVisibility { target, .. }
            | EditOp::FieldSetText { target, .. }
            | EditOp::TextFormat { target, .. }
            | EditOp::TextReplace { target, .. }
            | EditOp::ParagraphFormat { target, .. }
            | EditOp::CellSetText { target, .. }
            | EditOp::CellSetParagraphs { target, .. }
            | EditOp::ImageReplace { target, .. }
            | EditOp::ParagraphDelete { target, .. }
            | EditOp::TableInsert { target, .. }
            | EditOp::TableDelete { target, .. }
            | EditOp::EquationInsert { target, .. }
            | EditOp::ImageInsert { target, .. } => vec![target],
        }
    }
}

/// Structural description of an applied edit, independent of nodeIds.
/// hae-verify and the test oracle consume this (spec §10).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Intent {
    #[serde(rename = "table.geometry")]
    TableGeometry {
        command: String,
        entry: String,
        path: Vec<usize>,
        // Empty means that axis was not requested or reconstructed.
        widths: Vec<u32>,
        heights: Vec<u32>,
        #[serde(rename = "tableSize")]
        table_size: (u32, u32),
        #[serde(rename = "changedCells")]
        changed_cells: Vec<String>,
    },
    #[serde(rename = "table.structure")]
    TableStructure {
        command: String,
        entry: String,
        path: Vec<usize>,
        index: usize,
        count: usize,
    },
    /// One entry per `cell.merge`/`cell.split` step; `path` is the table.
    #[serde(rename = "cell.span")]
    CellSpan {
        command: String,
        entry: String,
        path: Vec<usize>,
        row: usize,
        col: usize,
        #[serde(rename = "rowSpan")]
        row_span: usize,
        #[serde(rename = "colSpan")]
        col_span: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<MergeContent>,
    },
    #[serde(rename = "cell.setFormat")]
    CellFormat {
        entry: String,
        path: Vec<usize>,
        format: CellFormat,
    },
    #[serde(rename = "equation.setScript")]
    EquationSetScript {
        entry: String,
        path: Vec<usize>,
        script: String,
    },
    #[serde(rename = "equation.setProperties")]
    EquationSetProperties {
        entry: String,
        path: Vec<usize>,
        props: EquationProps,
    },
    #[serde(rename = "paragraph.setStyle")]
    ParagraphSetStyle {
        entry: String,
        path: Vec<usize>,
        #[serde(rename = "styleId")]
        style_id: u32,
    },
    #[serde(rename = "image.fit")]
    ImageFit {
        entry: String,
        path: Vec<usize>,
        mode: FitMode,
    },
    #[serde(rename = "header.setText")]
    HeaderSetText {
        entry: String,
        kind: String,
        #[serde(rename = "paragraphIndex")]
        paragraph_index: usize,
    },
    Section {
        command: String,
        entry: String,
        path: Vec<usize>,
        request: serde_json::Value,
    },
    #[serde(rename = "field.setText")]
    FieldSetText {
        entry: String,
        path: Vec<usize>,
        text: String,
        name: Option<String>,
        fieldid: Option<String>,
        occurrence: Option<usize>,
    },
    #[serde(rename = "text.format")]
    TextFormat {
        entry: String,
        path: Vec<usize>,
        range: Range<usize>,
        props: CharProps,
        /// `fontRef` attributes given the requested face.
        #[serde(rename = "fontLanguages", skip_serializing_if = "Vec::is_empty")]
        font_languages: Vec<&'static str>,
        /// Languages whose font list lacks the face, left as they were.
        #[serde(
            rename = "fontLanguagesUnchanged",
            skip_serializing_if = "Vec::is_empty"
        )]
        font_languages_unchanged: Vec<&'static str>,
        /// Languages that define the face more than once, with the one used.
        #[serde(rename = "fontPicks", skip_serializing_if = "Vec::is_empty")]
        font_picks: Vec<FontPick>,
    },
    #[serde(rename = "text.replace")]
    TextReplace {
        entry: String,
        path: Vec<usize>,
        #[serde(rename = "expectedText")]
        expected_text: String,
    },
    #[serde(rename = "text.replaceAll")]
    TextReplaceAll {
        find: String,
        replacement: String,
        #[serde(rename = "replacementCount")]
        replacement_count: usize,
        #[serde(rename = "paragraphCount")]
        paragraph_count: usize,
    },
    #[serde(rename = "cell.setText")]
    CellSetText {
        entry: String,
        path: Vec<usize>,
        #[serde(rename = "expectedText")]
        expected_text: String,
    },
    #[serde(rename = "cell.setText")]
    CellSetParagraphs {
        entry: String,
        path: Vec<usize>,
        #[serde(rename = "expectedParagraphs")]
        expected_paragraphs: Vec<String>,
        /// Resolved 0-based donors into the ORIGINAL paragraph list. `None`
        /// for the legacy exact-count path.
        #[serde(
            rename = "paragraphSources",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        paragraph_sources: Option<Vec<usize>>,
        /// Source paragraph count. `None` for the legacy exact-count path.
        #[serde(
            rename = "paragraphCountBefore",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        paragraph_count_before: Option<usize>,
    },
    #[serde(rename = "paragraph.format")]
    ParagraphFormat {
        entry: String,
        path: Vec<usize>,
        alignment: Option<String>,
        #[serde(rename = "lineSpacingPercent")]
        line_spacing_percent: Option<u32>,
        /// Flat pagination flags, always present (`null` when unrequested) to
        /// match the oracle's independently derived intent shape.
        #[serde(rename = "keepWithNext")]
        keep_with_next: Option<bool>,
        #[serde(rename = "keepLines")]
        keep_lines: Option<bool>,
        #[serde(rename = "widowOrphan")]
        widow_orphan: Option<bool>,
        #[serde(rename = "pageBreakBefore")]
        page_break_before: Option<bool>,
        /// Present only when requested, so older intents keep their shape.
        #[serde(skip_serializing_if = "ParagraphMargins::is_empty")]
        margins: ParagraphMargins,
    },
    #[serde(rename = "image.replace")]
    ImageReplace {
        entry: String,
        path: Vec<usize>,
        #[serde(rename = "imageSha256")]
        image_sha256: String,
    },
    /// One entry per `form.fill` step: every label → value applied to a cell.
    #[serde(rename = "form.fill")]
    FormFill { fills: Vec<FormFillIntent> },
    /// One entry per `paragraph.insert`/`paragraph.delete` step (0.4).
    #[serde(rename = "paragraph.structure")]
    ParagraphStructure {
        command: String,
        entry: String,
        path: Vec<usize>,
        position: Option<String>,
        count: usize,
    },
    /// One entry per object step (`table.insert`/`table.delete`/`image.insert`/
    /// `equation.insert`, 0.4). `path` is the container whose children moved.
    #[serde(rename = "object.structure")]
    ObjectStructure {
        command: String,
        entry: String,
        path: Vec<usize>,
        position: Option<String>,
    },
}

/// A node created by a table structure edit. Cells carry their new address.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CreatedNode {
    pub node_id: String,
    pub kind: &'static str,
    pub row: Option<usize>,
    pub col: Option<usize>,
}

/// What one table structure step created, removed and moved.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StructureReport {
    pub command: String,
    pub table: String,
    pub index: usize,
    pub count: usize,
    pub rows_before: usize,
    pub rows_after: usize,
    pub columns_before: usize,
    pub columns_after: usize,
    pub created: Vec<CreatedNode>,
    pub removed: Vec<String>,
    /// Surviving cells whose address moved.
    pub shifted: Vec<String>,
    /// Merged cells that grew or shrank because the step added or removed
    /// rows inside them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub respanned: Vec<RespannedCell>,
}

/// The definition `text.format` used where one language lists a face twice.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FontPick {
    pub language: &'static str,
    pub font_id: String,
    /// Every definition of the face in that language, the used one included.
    pub font_ids: Vec<String>,
}

/// A surviving merged cell and its row span after the step.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RespannedCell {
    pub node_id: String,
    pub row_span: usize,
}

/// What one `cell.merge`/`cell.split` step did to one area of a table.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CellSpanReport {
    pub command: String,
    pub table: String,
    /// The surviving cell at the top-left address.
    pub cell: String,
    pub row: usize,
    pub col: usize,
    pub row_span: usize,
    pub col_span: usize,
    pub created: Vec<CreatedNode>,
    pub removed: Vec<String>,
    /// Paragraphs carried into the surviving cell; they keep their nodeIds.
    pub moved: Vec<String>,
}

/// One surviving paragraph whose index changed without a new node id.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RetainedParagraph {
    pub node_id: String,
    /// 0-based index in the container before the change.
    pub from_index: usize,
    /// 0-based index in the container after the change.
    pub to_index: usize,
}

/// What one paragraph structure step created and removed (0.4).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ParagraphReport {
    pub command: String,
    pub entry: String,
    /// `before` | `after` for insert, `None` for delete and for
    /// `cell.setText` paragraph-count resize.
    pub position: Option<&'static str>,
    pub count: usize,
    pub created: Vec<CreatedNode>,
    pub removed: Vec<String>,
    /// Surviving paragraphs whose index moved. Empty and omitted for
    /// insert/delete; `cell.setText` resize exposes the exact old→new map
    /// here instead of making callers infer it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retained: Vec<RetainedParagraph>,
}

/// What one object step created and removed (0.4 object creation). The new
/// nodes are the meaningful report: the carrier paragraph, the object and (for
/// a table) its cells and their paragraphs.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ObjectReport {
    pub command: String,
    pub entry: String,
    /// `before` | `after` | `into` for inserts, `None` for `table.delete`.
    pub position: Option<&'static str>,
    /// `into` only: the existing cell paragraph that now holds the object. A
    /// new carrier paragraph is the first of `created` instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub carrier: Option<String>,
    pub created: Vec<CreatedNode>,
    pub removed: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ResourceChange {
    pub kind: &'static str,
    pub resource_id: String,
    pub action: &'static str,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Staleness {
    pub layout_sections: Vec<String>,
    pub prv_text: bool,
    pub thumbnail: bool,
}

/// Result of applying a batch to a candidate document.
#[derive(Debug, Clone)]
pub struct Applied {
    pub doc: Document,
    pub changed_ids: Vec<String>,
    pub resource_changes: Vec<ResourceChange>,
    pub diagnostics: Vec<Diagnostic>,
    pub intents: Vec<Intent>,
    pub stale: Staleness,
    /// Lineseg arrays removed per section entry (separate from body changes, spec §11).
    pub cache_removals: BTreeMap<String, usize>,
    /// One report per `text.replaceAll` step, in step order.
    pub replace_all: Vec<ReplaceAllReport>,
    /// One report per `form.fill` step, in step order.
    pub form_fill: Vec<FormFillReport>,
    /// One report per table structure step, in step order.
    pub structure: Vec<StructureReport>,
    /// One report per `cell.merge`/`cell.split` step, in step order.
    pub cell_spans: Vec<CellSpanReport>,
    /// One report per paragraph structure step, in step order (0.4).
    pub paragraph: Vec<ParagraphReport>,
    /// One report per object step, in step order (0.4).
    pub objects: Vec<ObjectReport>,
    /// Step references of a batch and the nodeIds they stood for.
    pub references: Vec<ResolvedReference>,
    /// Every nodeId created on the way; filled only when `references` is not
    /// empty, so a caller that discards the draft can drop these ids.
    pub created_ids: Vec<String>,
    /// Pre-charged clone/operation/resize resource counters for this call.
    pub budget_usage: BudgetUsage,
}

/// Work-in-progress state while applying a batch.
pub(crate) struct Draft {
    pub doc: Document,
    pub changed: Vec<String>,
    pub resources: Vec<ResourceChange>,
    pub diags: Vec<Diagnostic>,
    pub intents: Vec<Intent>,
    /// Section entry → (lowest top-level paragraph ordinal to clear, extra nested paragraph paths)
    pub anchors: BTreeMap<String, (usize, Vec<String>)>,
    /// (old display text, new display text) of edited paragraphs for PrvText.
    pub prv: Vec<(String, String)>,
    pub replace_all: Vec<ReplaceAllReport>,
    pub form_fill: Vec<FormFillReport>,
    pub structure: Vec<StructureReport>,
    pub cell_spans: Vec<CellSpanReport>,
    pub paragraph: Vec<ParagraphReport>,
    pub objects: Vec<ObjectReport>,
    /// Text appeared or vanished without a PrvText line to edit (deleted table
    /// cells, new paragraph text, deleted paragraphs).
    pub prv_extra: bool,
    /// Session allowance supplied by the caller for charged allocations.
    pub budget: EditBudget,
    /// Heap reserved before the initial `Document::clone()`.
    pub spent_clone_bytes: u64,
    /// Charged per-operation/index allocations accumulated across this batch.
    pub spent_op_bytes: u64,
    /// Charged resize allocations accumulated across this batch.
    pub spent_resize_bytes: u64,
    /// Predicted resize report bytes accumulated across this batch.
    pub spent_response_bytes: u64,
    /// Model/element visits accounted by resize and anchor scans.
    pub spent_visits: u64,
    /// Paragraph/cut visits performed by the cache finalizer.
    pub finalizer_visits: u64,
}

impl Draft {
    /// Reserve a conservative, non-resize operation/index envelope before the
    /// operation runs. The session allowance was already reduced by the clone
    /// and by earlier resize/operation charges, so mixed batches aggregate.
    fn charge_operation(&mut self, bytes: u64, what: &str) -> Result<()> {
        let used = self
            .spent_op_bytes
            .saturating_add(self.spent_resize_bytes)
            .saturating_add(bytes);
        if used > self.budget.remaining_memory {
            return Err(EngineError::new(
                Code::ResourceLimit,
                Stage::Validate,
                format!(
                    "edit budget cannot reserve {bytes} bytes for {what}: \
                     {used} of {} remaining bytes charged",
                    self.budget.remaining_memory
                ),
            )
            .with_reason("edit_operation_budget")
            .with_detail(serde_json::json!({
                "charge": what,
                "used": used,
                "remaining": self.budget.remaining_memory,
                "cloneBytes": self.spent_clone_bytes,
                "operationBytes": self.spent_op_bytes,
                "resizeBytes": self.spent_resize_bytes,
            })));
        }
        self.spent_op_bytes = self.spent_op_bytes.saturating_add(bytes);
        Ok(())
    }

    fn budget_usage(&self) -> BudgetUsage {
        BudgetUsage {
            clone_bytes: self.spent_clone_bytes,
            operation_bytes: self.spent_op_bytes,
            resize_bytes: self.spent_resize_bytes,
            response_bytes: self.spent_response_bytes,
            node_visits: self.spent_visits,
            finalizer_visits: self.finalizer_visits,
            document_nodes: self.doc.nodes.len() as u64,
            paragraph_nodes: self
                .doc
                .nodes
                .iter()
                .filter(|n| n.kind == hae_model::Kind::Paragraph)
                .count() as u64,
        }
    }

    pub fn opts(&self) -> ParseOptions {
        ParseOptions {
            max_depth: self.doc.limits.max_xml_depth as usize,
        }
    }

    /// Replace one entry's payload via splices and rebuild the candidate.
    pub fn splice_entry(&mut self, entry: &str, edits: Vec<(Range<usize>, Vec<u8>)>) -> Result<()> {
        if edits.is_empty() {
            return Ok(());
        }
        let doc = self.doc.xml.get(entry).ok_or_else(|| {
            EngineError::new(
                Code::StateInvariantError,
                Stage::Apply,
                format!("no parsed entry {entry}"),
            )
        })?;
        let new = doc.splice(edits, self.opts())?;
        let mut st = self.doc.state.clone();
        st.set(entry, new.bytes().clone());
        let stale = self.doc.stale_layout.clone();
        self.doc = self.doc.rebuild(st, stale)?;
        Ok(())
    }

    /// Splice one entry and run the structure-aware commit gate for a declared
    /// table change (0.3).
    pub fn splice_structural(
        &mut self,
        entry: &str,
        edits: Vec<(Range<usize>, Vec<u8>)>,
        change: &TableRemap,
    ) -> Result<StructureDelta> {
        self.splice_node_change(entry, edits, &NodeRemap::Table(change.clone()))
    }

    /// Splice one entry and run the structure-aware commit gate for any
    /// declared node-set change (`NodeRemap`, 0.4 generalisation).
    pub fn splice_node_change(
        &mut self,
        entry: &str,
        edits: Vec<(Range<usize>, Vec<u8>)>,
        change: &NodeRemap,
    ) -> Result<StructureDelta> {
        let doc = self.doc.xml.get(entry).ok_or_else(|| {
            EngineError::new(
                Code::StateInvariantError,
                Stage::Apply,
                format!("no parsed entry {entry}"),
            )
        })?;
        let new = doc.splice(edits, self.opts())?;
        let mut st = self.doc.state.clone();
        st.set(entry, new.bytes().clone());
        let stale = self.doc.stale_layout.clone();
        let (doc, delta) = self.doc.rebuild_node_structure(st, stale, change)?;
        self.doc = doc;
        Ok(delta)
    }

    /// Commit an already-spliced entry plus any other state changes (a media
    /// entry appended by an object builder) through the structure-aware gate.
    pub fn commit_node_change_state(
        &mut self,
        entry: &str,
        new: &XmlDoc,
        mut state: hae_package::PackageState,
        change: &NodeRemap,
    ) -> Result<StructureDelta> {
        state.set(entry, new.bytes().clone());
        let stale = self.doc.stale_layout.clone();
        let (doc, delta) = self.doc.rebuild_node_structure(state, stale, change)?;
        self.doc = doc;
        Ok(delta)
    }

    pub fn node(&self, id: &str, kind: Option<Kind>) -> Result<Node> {
        let n = self.doc.require(id, kind)?.clone();
        self.doc.check_editable(&n)?;
        Ok(n)
    }

    /// Record a lineseg anchor for an edited paragraph (spec §11 per-command rule).
    pub fn anchor(&mut self, para: &Node) {
        let doc: &Arc<XmlDoc> = self.doc.doc_of(para);
        let root = doc.root();
        // Top-level paragraph: the ancestor-or-self whose parent is the root.
        let mut top = para.el;
        while let Some(p) = doc.el(top).parent {
            if p == root {
                break;
            }
            top = p;
        }
        let ord = doc
            .el(root)
            .children
            .iter()
            .position(|&c| c == top)
            .unwrap_or(0);
        let e = self
            .anchors
            .entry(para.entry.clone())
            .or_insert((usize::MAX, Vec::new()));
        e.0 = e.0.min(ord);
        if top != para.el {
            e.1.push(para.id.clone());
        }
    }
}

/// Apply edits in order to a candidate copy of `doc`. On error nothing of
/// `doc` changes (the candidate is dropped).
///
/// Standalone callers use the configured document limits. Session executors
/// that track history/snapshot memory should call [`apply_with_budget`] with
/// the remaining allowance instead.
pub fn apply(doc: &Document, ops: &[EditOp]) -> Result<Applied> {
    apply_with_budget(doc, ops, EditBudget::from_limits(&doc.limits))
}

/// Apply edits with an explicit session resource allowance. `remaining_memory`
/// must exclude memory already held by the document and its history; use
/// [`EditBudget`] rather than the configured maximum.
pub fn apply_with_budget(doc: &Document, ops: &[EditOp], budget: EditBudget) -> Result<Applied> {
    run(doc, Cow::Borrowed(ops), &[], budget)
}

/// As [`apply_with_budget`] for a batch whose nodeId fields may hold the
/// step references collected by [`collect_step_references`]. It is the same
/// single draft and finalization, not one `apply` per step.
pub fn apply_batch(
    doc: &Document,
    ops: Vec<EditOp>,
    references: &[StepReference],
    budget: EditBudget,
) -> Result<Applied> {
    run(doc, Cow::Owned(ops), references, budget)
}

fn run(
    doc: &Document,
    mut ops: Cow<'_, [EditOp]>,
    references: &[StepReference],
    budget: EditBudget,
) -> Result<Applied> {
    if !doc.permissions.editable() {
        return Err(EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            format!(
                "document is read-only: {}",
                doc.permissions.readonly_reasons.join(", ")
            ),
        )
        .with_reason("document_readonly"));
    }
    // Reserve the draft clone before it exists. `Document::clone()` owns the
    // node vector, every node String, the id map keys and the package entry
    // names; payload buffers are Arc-shared. A budget that cannot hold this
    // reservation fails here, before any temporary document is allocated.
    let clone_bytes = estimated_clone_bytes(doc);
    if clone_bytes > budget.remaining_memory {
        return Err(EngineError::new(
            Code::ResourceLimit,
            Stage::Validate,
            format!(
                "edit cannot reserve {clone_bytes} bytes for the draft document clone: \
                 {} bytes remaining",
                budget.remaining_memory
            ),
        )
        .with_reason("document_clone_budget")
        .with_detail(serde_json::json!({
            "charge": "document_clone",
            "cloneBytes": clone_bytes,
            "remaining": budget.remaining_memory,
            "documentNodes": doc.nodes.len(),
        })));
    }
    // Per-operation report/intent/index metadata is reserved from the same
    // remaining allowance before the operation loop allocates anything.
    let op_bytes = (ops.len() as u64).saturating_mul((std::mem::size_of::<EditOp>() + 512) as u64);
    if clone_bytes.saturating_add(op_bytes) > budget.remaining_memory {
        return Err(EngineError::new(
            Code::ResourceLimit,
            Stage::Validate,
            format!(
                "edit cannot reserve {op_bytes} bytes for {} operation envelopes \
                 after the {clone_bytes}-byte draft clone",
                ops.len()
            ),
        )
        .with_reason("edit_operation_budget")
        .with_detail(serde_json::json!({
            "charge": "operation_index",
            "cloneBytes": clone_bytes,
            "operationBytes": op_bytes,
            "remaining": budget.remaining_memory,
        })));
    }
    let draft_budget = EditBudget {
        remaining_memory: budget.remaining_memory - clone_bytes,
        max_response_bytes: budget.max_response_bytes,
    };
    let doc_for_draft = doc.clone();
    let mut d = Draft {
        doc: doc_for_draft,
        changed: Vec::new(),
        resources: Vec::new(),
        diags: Vec::new(),
        intents: Vec::new(),
        anchors: BTreeMap::new(),
        prv: Vec::new(),
        replace_all: Vec::new(),
        form_fill: Vec::new(),
        structure: Vec::new(),
        cell_spans: Vec::new(),
        paragraph: Vec::new(),
        objects: Vec::new(),
        prv_extra: false,
        budget: draft_budget,
        spent_clone_bytes: clone_bytes,
        spent_op_bytes: 0,
        spent_resize_bytes: 0,
        spent_response_bytes: 0,
        spent_visits: 0,
        finalizer_visits: 0,
    };
    let total = ops.len();
    let mut pending = references.iter().peekable();
    let mut resolved: Vec<ResolvedReference> = Vec::new();
    let mut log = step_refs::StepLog::default();
    for i in 0..total {
        d.charge_operation(
            (std::mem::size_of::<EditOp>() + 128) as u64,
            "operation_envelope",
        )?;
        let resolved_before = resolved.len();
        let mut fields = Vec::new();
        while let Some(r) = pending.next_if(|r| r.op == i) {
            d.charge_operation((r.text.len() + 128) as u64, "step_reference")?;
            resolved.push(ResolvedReference {
                step: i,
                reference: r.text.clone(),
                node_id: log.resolve(&d, r)?,
            });
            fields.push(r.field);
        }
        let used = &resolved[resolved_before..];
        if !used.is_empty() {
            let mut slots = ops.to_mut()[i].node_fields_mut();
            for (r, field) in used.iter().zip(fields) {
                slots[field].clone_from(&r.node_id);
            }
        }
        let previews = d.prv.len();
        let r = match &ops[i] {
            EditOp::TableSetColumnWidths {
                target,
                widths,
                width,
            } => table::tracks(&mut d, target, widths.as_deref(), *width, true),
            EditOp::TableSetRowHeights {
                target,
                heights,
                height,
            } => table::tracks(&mut d, target, heights.as_deref(), *height, false),
            EditOp::TableInsertRow {
                target,
                index,
                count,
            } => table_structure::structure(
                &mut d,
                "table.insertRow",
                target,
                table_structure::Axis::Row,
                table_structure::Mode::Insert,
                *index,
                *count,
            ),
            EditOp::TableDeleteRow {
                target,
                index,
                count,
            } => table_structure::structure(
                &mut d,
                "table.deleteRow",
                target,
                table_structure::Axis::Row,
                table_structure::Mode::Delete,
                *index,
                *count,
            ),
            EditOp::TableInsertColumn {
                target,
                index,
                count,
            } => table_structure::structure(
                &mut d,
                "table.insertColumn",
                target,
                table_structure::Axis::Column,
                table_structure::Mode::Insert,
                *index,
                *count,
            ),
            EditOp::TableDeleteColumn {
                target,
                index,
                count,
            } => table_structure::structure(
                &mut d,
                "table.deleteColumn",
                target,
                table_structure::Axis::Column,
                table_structure::Mode::Delete,
                *index,
                *count,
            ),
            EditOp::CellSetFormat { target, format } => table::cell_format(&mut d, target, format),
            EditOp::CellSetSize {
                target,
                width,
                height,
            } => table::cell_size(&mut d, target, *width, *height),
            EditOp::CellMerge {
                target,
                row,
                col,
                row_span,
                col_span,
                content,
            } => cell_span::merge(
                &mut d,
                target,
                (*row, *col),
                (*row_span, *col_span),
                *content,
            ),
            EditOp::CellSplit { target } => cell_span::split(&mut d, target),
            EditOp::EquationSetScript { target, script } => {
                equation::set(&mut d, target, Some(script), None)
            }
            EditOp::EquationSetProperties { target, props } => {
                equation::set(&mut d, target, None, Some(props))
            }
            EditOp::ParagraphSetStyle { targets, style_id } => {
                narrow::set_style(&mut d, targets, *style_id)
            }
            EditOp::ImageFit { target, mode } => fit::fit(&mut d, target, *mode),
            EditOp::HeaderSetText {
                scope,
                kind,
                paragraph_index,
                text,
            } => narrow::header_text(&mut d, scope.as_deref(), kind, *paragraph_index, text),
            EditOp::SectionSetPage { target, settings } => {
                section::set_page(&mut d, target, settings)
            }
            EditOp::SectionSetPageNumbering { target, settings } => {
                section::set_numbering(&mut d, target, settings)
            }
            EditOp::SectionSetVisibility { target, settings } => {
                section::set_visibility(&mut d, target, settings)
            }
            EditOp::FieldSetText {
                target,
                text,
                name,
                fieldid,
                occurrence,
            } => fields::set_text(
                &mut d,
                target,
                text,
                name.as_deref(),
                fieldid.as_deref(),
                *occurrence,
            ),
            EditOp::TextFormat {
                target,
                range,
                props,
                preserve,
            } => char_format::text_format(&mut d, target, range.clone(), props, *preserve),
            EditOp::TextReplace {
                target,
                range,
                text,
                preserve,
                insert_at,
                controls_placement,
            } => text::text_replace(
                &mut d,
                target,
                text::TextReplaceRequest {
                    range: range.clone(),
                    insert_at: *insert_at,
                    new: text,
                    preserve: *preserve,
                    controls_placement: *controls_placement,
                },
            ),
            EditOp::TextReplaceAll {
                find,
                text,
                scope,
                max_matches,
            } => replace_all::text_replace_all(&mut d, find, text, scope.as_deref(), *max_matches),
            EditOp::CellSetText {
                target,
                text,
                preserve,
            } => text::cell_set_text(&mut d, target, Some(text), None, *preserve, false, None),
            EditOp::CellSetParagraphs {
                target,
                paragraphs,
                preserve,
                allow_paragraph_count_change,
                paragraph_sources,
            } => text::cell_set_text(
                &mut d,
                target,
                None,
                Some(paragraphs),
                *preserve,
                *allow_paragraph_count_change,
                paragraph_sources.as_deref(),
            ),
            EditOp::FormFill {
                values,
                scope,
                strict,
            } => form_fill::form_fill(&mut d, values, scope.as_deref(), *strict),
            EditOp::ParagraphFormat {
                target,
                alignment,
                line_spacing,
                keep_with_next,
                keep_lines,
                widow_orphan,
                page_break_before,
                margins,
            } => format::paragraph_format(
                &mut d,
                target,
                format::ShapeChange {
                    align: *alignment,
                    line_spacing: *line_spacing,
                    pagination: format::Pagination {
                        keep_with_next: *keep_with_next,
                        keep_lines: *keep_lines,
                        widow_orphan: *widow_orphan,
                        page_break_before: *page_break_before,
                    },
                    margins: *margins,
                },
            ),
            EditOp::ImageReplace { target, image } => image::image_replace(&mut d, target, image),
            EditOp::ParagraphInsert {
                target,
                position,
                text,
                count,
                format_from,
            } => paragraph_structure::insert(
                &mut d,
                "paragraph.insert",
                target,
                position,
                text.as_deref(),
                *count,
                format_from.as_deref(),
            ),
            EditOp::ParagraphDelete { target, count } => {
                paragraph_structure::delete(&mut d, "paragraph.delete", target, *count)
            }
            EditOp::TableInsert {
                target,
                position,
                rows,
                columns,
                width,
                row_height,
                cells,
                style,
            } => object_structure::insert_table(
                &mut d,
                "table.insert",
                target,
                position,
                *rows,
                *columns,
                *width,
                *row_height,
                cells,
                style,
            ),
            EditOp::TableDelete { target } => {
                object_structure::delete_table(&mut d, "table.delete", target)
            }
            EditOp::EquationInsert {
                target,
                position,
                script,
                width,
                height,
            } => object_structure::insert_equation(
                &mut d,
                "equation.insert",
                target,
                position,
                script,
                *width,
                *height,
            ),
            EditOp::ImageInsert {
                target,
                position,
                image,
                width,
                height,
            } => object_structure::insert_image(
                &mut d,
                "image.insert",
                target,
                position,
                image,
                *width,
                *height,
            ),
        };
        r.map_err(|e| step_refs::unresolve(e, &resolved, doc))
            .map_err(|mut e| {
                if total > 1 {
                    let mut detail = e.0.detail.take().unwrap_or_else(|| serde_json::json!({}));
                    detail["failedStep"] = serde_json::json!(i);
                    e.with_detail(detail)
                } else {
                    e
                }
            })?;
        if resolved.len() > resolved_before {
            // The old text of a created element never had a PrvText line; an
            // equal line belongs to another paragraph and must stay.
            for (old, new) in d.prv.split_off(previews) {
                d.prv_extra |= old != new;
            }
        }
        log.push(&d);
    }
    let created_ids: Vec<String> = if resolved.is_empty() {
        Vec::new()
    } else {
        (d.paragraph.iter().flat_map(|r| &r.created))
            .chain(d.objects.iter().flat_map(|r| &r.created))
            .chain(d.structure.iter().flat_map(|r| &r.created))
            .chain(d.cell_spans.iter().flat_map(|r| &r.created))
            .map(|c| c.node_id.clone())
            .collect()
    };
    if d.doc.state.payload_set_sha256() == doc.state.payload_set_sha256() {
        let budget_usage = d.budget_usage();
        return Ok(Applied {
            // The draft already owns the only clone this call needed; return
            // it instead of cloning the document a second time uncharged.
            doc: d.doc,
            changed_ids: Vec::new(),
            resource_changes: Vec::new(),
            // Only text.replaceAll and form.fill can report (skipped matches
            // or labels) without a change.
            diagnostics: d.diags,
            intents: Vec::new(),
            stale: Staleness::default(),
            cache_removals: BTreeMap::new(),
            replace_all: d.replace_all,
            form_fill: d.form_fill,
            structure: Vec::new(),
            cell_spans: Vec::new(),
            paragraph: Vec::new(),
            objects: Vec::new(),
            references: resolved,
            created_ids,
            budget_usage,
        });
    }
    let prv_extra = d.prv_extra;
    let cache_removals = clear_caches(&mut d)?;
    let mut stale = update_previews(&mut d, &cache_removals)?;
    if prv_extra && d.doc.info.prv_text.is_some() {
        stale.prv_text = true;
    }
    let mut changed = d.changed.clone();
    changed.dedup();
    let budget_usage = d.budget_usage();
    Ok(Applied {
        doc: d.doc,
        changed_ids: changed,
        resource_changes: d.resources,
        diagnostics: d.diags,
        intents: d.intents,
        stale,
        cache_removals,
        replace_all: d.replace_all,
        form_fill: d.form_fill,
        structure: d.structure,
        cell_spans: d.cell_spans,
        paragraph: d.paragraph,
        objects: d.objects,
        references: resolved,
        created_ids,
        budget_usage,
    })
}

/// LinesegPolicy (spec §11): remove `hp:linesegarray` of top-level paragraphs
/// from each section's anchor to its end, plus the edited nested paragraphs'.
/// For a cell edit the anchor is the table carrier's top-level ordinal, so the
/// actual scope is carrier-to-section-end plus every paragraph in the table,
/// not merely the table. This is the documented contract; do not narrow it
/// without a layout proof.
fn clear_caches(d: &mut Draft) -> Result<BTreeMap<String, usize>> {
    let mut removed = BTreeMap::new();
    let anchors = std::mem::take(&mut d.anchors);
    for (entry, (from, nested)) in anchors {
        let doc = d.doc.xml[&entry].clone();
        let root = doc.root();
        // Charge the finalizer's carrier/tail scan before walking it.
        d.charge_operation(
            (doc.el(root).children.len() + nested.len()) as u64,
            "cache_finalizer_scan",
        )?;
        let mut cuts = Vec::new();
        let lsa_of = |p: usize| -> Vec<Range<usize>> {
            doc.el(p)
                .children
                .iter()
                .filter(|&&c| {
                    hae_model::is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "linesegarray"
                })
                .map(|&c| doc.el(c).outer())
                .collect()
        };
        for (ord, &c) in doc.el(root).children.iter().enumerate() {
            let el = doc.el(c);
            if ord >= from && hae_model::is_hp(el.ns.as_deref()) && el.local == "p" {
                cuts.extend(lsa_of(c));
            }
        }
        for id in nested {
            let p = d.doc.require(&id, Some(Kind::Paragraph))?;
            cuts.extend(lsa_of(p.el));
        }
        cuts.sort_by_key(|r| r.start);
        cuts.dedup();
        let n = cuts.len();
        d.finalizer_visits = d
            .finalizer_visits
            .saturating_add((doc.el(root).children.len() + n) as u64);
        if n > 0 {
            d.splice_entry(&entry, cuts.into_iter().map(|r| (r, Vec::new())).collect())?;
        }
        removed.insert(entry.clone(), n);
        if !d.doc.stale_layout.contains(&entry) {
            d.doc.stale_layout.push(entry);
        }
    }
    Ok(removed)
}

/// PrvText: replace each edited paragraph's old text when it occurs exactly
/// once; otherwise report PrvText as stale. Thumbnails are never regenerated.
fn update_previews(d: &mut Draft, removals: &BTreeMap<String, usize>) -> Result<Staleness> {
    let mut stale = Staleness {
        layout_sections: removals.keys().cloned().collect(),
        prv_text: false,
        thumbnail: false,
    };
    let edits = std::mem::take(&mut d.prv);
    let touched = !d.intents.is_empty();
    if let Some(name) = d.doc.info.prv_text.clone() {
        let cur = d
            .doc
            .payload(&name)
            .cloned()
            .unwrap_or_else(|| Arc::from(Vec::new()));
        match std::str::from_utf8(&cur) {
            Ok(s) => {
                let mut s = s.to_string();
                for (old, new) in &edits {
                    let old_line = old.replace(['\t', '\n'], " ");
                    let new_line = new.replace(['\t', '\n'], " ");
                    if old_line == new_line {
                        continue;
                    }
                    if !old_line.trim().is_empty() && s.matches(old_line.as_str()).count() == 1 {
                        s = s.replacen(old_line.as_str(), &new_line, 1);
                    } else {
                        stale.prv_text = true;
                    }
                }
                if s.as_bytes() != &cur[..] {
                    let mut st = d.doc.state.clone();
                    st.set(&name, Arc::from(s.into_bytes()));
                    let sl = d.doc.stale_layout.clone();
                    d.doc = d.doc.rebuild(st, sl)?;
                }
            }
            Err(_) => stale.prv_text = touched,
        }
    }
    stale.thumbnail = touched && d.doc.info.prv_image.is_some();
    Ok(stale)
}
