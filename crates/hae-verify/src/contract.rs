//! Declarative inputs captured from user requests BEFORE calling the editor.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ops::Range};

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Alignment {
    Left,
    Right,
    Center,
    Justify,
    Distribute,
    DistributeSpace,
}
impl Alignment {
    pub(crate) fn value(self) -> &'static str {
        match self {
            Self::Left => "LEFT",
            Self::Right => "RIGHT",
            Self::Center => "CENTER",
            Self::Justify => "JUSTIFY",
            Self::Distribute => "DISTRIBUTE",
            Self::DistributeSpace => "DISTRIBUTE_SPACE",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LineSpacing {
    pub kind: LineSpacingKind,
    pub value: u32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineSpacingKind {
    Percent,
}

/// Requested paragraph margins in the unit of the `hp:default` branch, owned by
/// the verifier. A negative `indent` is a hanging indent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParagraphMargins {
    pub margin_left: Option<i64>,
    pub margin_right: Option<i64>,
    pub indent: Option<i64>,
    pub spacing_before: Option<i64>,
    pub spacing_after: Option<i64>,
}
impl ParagraphMargins {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Where inserted text goes relative to an explicitly named control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TextPlacement {
    Before,
    After,
}

/// Explicit zero-length insertion at a control boundary. `control` is the
/// 0-based ordinal among the paragraph's control pieces in text order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextInsertAt {
    pub control: usize,
    pub placement: TextPlacement,
}

/// Placement of surviving covered controls relative to the inserted text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlsPlacement {
    #[default]
    AfterText,
    BeforeText,
}

/// Table request types are owned by the verifier, independent of the editor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CellMargin {
    pub left: Option<u32>,
    pub right: Option<u32>,
    pub top: Option<u32>,
    pub bottom: Option<u32>,
}
/// Vertical position of a cell's content (`hp:subList/@vertAlign`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VerticalAlign {
    Top,
    Center,
    Bottom,
}
impl VerticalAlign {
    pub(crate) fn token(self) -> &'static str {
        match self {
            Self::Top => "TOP",
            Self::Center => "CENTER",
            Self::Bottom => "BOTTOM",
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CellFormat {
    pub border_fill_id: Option<String>,
    pub background: Option<String>,
    pub cell_margin: Option<CellMargin>,
    /// Vertical position of the text in the cell; omitted keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_align: Option<VerticalAlign>,
    /// Explicit opt-in for one validated borderFill clone when no existing
    /// resource matches the requested background. Default `false`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub create_resources: bool,
}

/// Independent request type for optional `table.insert` styling. It mirrors the
/// editor contract but is owned by the verifier. `headerRows` is style-only and
/// never implies `repeatHeader` or `hp:tc/@header`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableStyle {
    pub header_rows: Option<u32>,
    pub header_bold: Option<bool>,
    pub header_background: Option<String>,
    pub text_height_hwpunit: Option<u32>,
    pub column_align: Option<Vec<Alignment>>,
    /// Vertical position of the text in every cell; omitted keeps the top position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_align: Option<VerticalAlign>,
    pub border_fill_id: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub create_resources: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FitMode {
    Contain,
    Cover,
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CharScript {
    Superscript,
    Subscript,
    Normal,
}

/// Request properties, deliberately independent from hae-edit's type.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CharProps {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strikeout: Option<bool>,
    pub height_hwpunit: Option<u32>,
    pub text_color: Option<String>,
    /// Exact face name, resolved per language from the original header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<CharScript>,
}

/// Equation request properties are independent of the editor's type.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EquationProps {
    pub base_line: Option<u32>,
    pub text_color: Option<String>,
    pub font: Option<String>,
    pub base_unit: Option<u32>,
    pub line_mode: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageSettings {
    pub landscape: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub gutter_type: Option<String>,
    pub margins: Option<Margins>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageNumbering {
    pub page_starts_on: Option<String>,
    pub page: Option<u32>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Visibility {
    pub hide_first_header: Option<bool>,
    pub hide_first_footer: Option<bool>,
    pub hide_first_page_num: Option<bool>,
    pub hide_first_empty_line: Option<bool>,
    pub show_line_number: Option<bool>,
    pub border: Option<String>,
    pub fill: Option<String>,
}

/// Paths count ELEMENT children, root = []. Requests are applied in order to
/// an independently derived state, never to editor-produced text. A range is
/// measured in extended graphemes of that step's pre-edit paragraph.
/// Cache removal happens only after all requests, so source paths stay stable.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub enum VerifyOperation {
    #[serde(rename = "table.setColumnWidths")]
    TableSetColumnWidths {
        entry: String,
        path: Vec<usize>,
        widths: Option<Vec<u32>>,
        width: Option<u32>,
    },
    #[serde(rename = "table.setRowHeights")]
    TableSetRowHeights {
        entry: String,
        path: Vec<usize>,
        heights: Option<Vec<u32>>,
        height: Option<u32>,
    },
    /// Insert `count` empty rows; the first one gets address `index`.
    #[serde(rename = "table.insertRow")]
    TableInsertRow {
        entry: String,
        path: Vec<usize>,
        index: usize,
        #[serde(default = "one")]
        count: usize,
    },
    #[serde(rename = "table.deleteRow")]
    TableDeleteRow {
        entry: String,
        path: Vec<usize>,
        index: usize,
        #[serde(default = "one")]
        count: usize,
    },
    #[serde(rename = "table.insertColumn")]
    TableInsertColumn {
        entry: String,
        path: Vec<usize>,
        index: usize,
        #[serde(default = "one")]
        count: usize,
    },
    #[serde(rename = "table.deleteColumn")]
    TableDeleteColumn {
        entry: String,
        path: Vec<usize>,
        index: usize,
        #[serde(default = "one")]
        count: usize,
    },
    #[serde(rename = "cell.setFormat")]
    CellSetFormat {
        entry: String,
        path: Vec<usize>,
        format: CellFormat,
    },
    #[serde(rename = "cell.setSize")]
    CellSetSize {
        entry: String,
        path: Vec<usize>,
        width: Option<u32>,
        height: Option<u32>,
    },
    /// Merge the area of the table at `path` whose top-left address is
    /// (`row`, `col`) into one cell.
    #[serde(rename = "cell.merge")]
    CellMerge {
        entry: String,
        path: Vec<usize>,
        row: usize,
        col: usize,
        #[serde(rename = "rowSpan")]
        row_span: usize,
        #[serde(rename = "colSpan")]
        col_span: usize,
        #[serde(default)]
        content: MergeContent,
    },
    /// Turn the merged cell at `path` back into single cells.
    #[serde(rename = "cell.split")]
    CellSplit { entry: String, path: Vec<usize> },
    /// Insert `count` paragraphs before/after the paragraph at `path` (0.4).
    #[serde(rename = "paragraph.insert")]
    ParagraphInsert {
        entry: String,
        path: Vec<usize>,
        position: String,
        text: Option<String>,
        #[serde(default = "one")]
        count: usize,
        /// Paragraph lending its shape, style and character shape.
        #[serde(
            default,
            rename = "formatFrom",
            skip_serializing_if = "Option::is_none"
        )]
        format_from: Option<VerifyScope>,
    },
    /// Delete `count` paragraphs starting at the paragraph at `path` (0.4).
    #[serde(rename = "paragraph.delete")]
    ParagraphDelete {
        entry: String,
        path: Vec<usize>,
        #[serde(default = "one")]
        count: usize,
    },
    /// Insert one rectangular table on a new carrier paragraph (0.4 object
    /// creation). All dimensions are explicit HWPUNIT; `cells` is empty or
    /// exactly `rows * columns` strings in row-major order.
    #[serde(rename = "table.insert")]
    TableInsert {
        entry: String,
        path: Vec<usize>,
        position: String,
        rows: u32,
        columns: u32,
        width: u32,
        row_height: u32,
        #[serde(default)]
        cells: Vec<Vec<String>>,
        #[serde(default)]
        style: TableStyle,
    },
    /// Remove only the table at `path`'s XML subtree (0.4 object creation).
    #[serde(rename = "table.delete")]
    TableDelete { entry: String, path: Vec<usize> },
    /// Insert one picture on a new carrier paragraph, or `into` the empty
    /// paragraph of the cell at `path`, plus its new media and manifest item
    /// (0.4). `bytes` are the frozen request image bytes.
    #[serde(rename = "image.insert")]
    ImageInsert {
        entry: String,
        path: Vec<usize>,
        position: String,
        bytes: Vec<u8>,
        width: u32,
        height: u32,
    },
    /// Insert one native equation on a new carrier paragraph, or `into` the
    /// empty paragraph of the cell at `path` (0.4).
    #[serde(rename = "equation.insert")]
    EquationInsert {
        entry: String,
        path: Vec<usize>,
        position: String,
        script: String,
        width: u32,
        height: u32,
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
        targets: Vec<VerifyScope>,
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
        path: Vec<usize>,
        kind: String,
        #[serde(rename = "paragraphIndex")]
        paragraph_index: usize,
        text: String,
    },
    #[serde(rename = "section.setPage")]
    SectionSetPage {
        entry: String,
        path: Vec<usize>,
        settings: PageSettings,
    },
    #[serde(rename = "section.setPageNumbering")]
    SectionSetPageNumbering {
        entry: String,
        path: Vec<usize>,
        settings: PageNumbering,
    },
    #[serde(rename = "section.setVisibility")]
    SectionSetVisibility {
        entry: String,
        path: Vec<usize>,
        settings: Visibility,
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
        /// `None`: every grapheme of the paragraph, counted by the gate itself.
        #[serde(default)]
        range: Option<Range<usize>>,
        props: CharProps,
        #[serde(default)]
        preserve: bool,
    },
    #[serde(rename = "text.replace")]
    TextReplace {
        entry: String,
        path: Vec<usize>,
        /// `None` when `insert_at` addresses a control boundary.
        #[serde(default)]
        range: Option<Range<usize>>,
        replacement: String,
        #[serde(default)]
        preserve: bool,
        #[serde(default)]
        insert_at: Option<TextInsertAt>,
        #[serde(default)]
        controls_placement: ControlsPlacement,
    },
    /// Exact codepoint search-and-replace over every paragraph of the document,
    /// or of the `scope` subtree. The gate derives the match set itself.
    #[serde(rename = "text.replaceAll")]
    TextReplaceAll {
        find: String,
        replacement: String,
        scope: Option<VerifyScope>,
        #[serde(rename = "maxMatches")]
        max_matches: usize,
    },
    #[serde(rename = "cell.setText")]
    CellSetText {
        entry: String,
        path: Vec<usize>,
        text: String,
        #[serde(default)]
        preserve: bool,
    },
    #[serde(rename = "cell.setParagraphs")]
    CellSetParagraphs {
        entry: String,
        path: Vec<usize>,
        paragraphs: Vec<String>,
        #[serde(default)]
        preserve: bool,
        /// Explicit opt-in for a result count different from the source.
        #[serde(default, skip_serializing_if = "is_false")]
        allow_paragraph_count_change: bool,
        /// Per-result 0-based donor index into the ORIGINAL paragraph list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        paragraph_sources: Option<Vec<usize>>,
    },
    /// Label → value form fill. The gate derives the label cells, the
    /// right/below target cell, emptiness and the skip set itself.
    #[serde(rename = "form.fill")]
    FormFill {
        values: BTreeMap<String, String>,
        scope: Option<VerifyScope>,
        strict: bool,
    },
    #[serde(rename = "paragraph.format")]
    ParagraphFormat {
        entry: String,
        path: Vec<usize>,
        alignment: Option<Alignment>,
        #[serde(rename = "lineSpacing")]
        line_spacing: Option<LineSpacing>,
        /// Flat optional pagination flags; `None` leaves the original bytes
        /// untouched, and non-boolean JSON is refused by the boolean type.
        #[serde(default, rename = "keepWithNext")]
        keep_with_next: Option<bool>,
        #[serde(default, rename = "keepLines")]
        keep_lines: Option<bool>,
        #[serde(default, rename = "widowOrphan")]
        widow_orphan: Option<bool>,
        #[serde(default, rename = "pageBreakBefore")]
        page_break_before: Option<bool>,
        #[serde(default, skip_serializing_if = "ParagraphMargins::is_empty")]
        margins: ParagraphMargins,
    },
    /// Fixed request bytes, not a pathname or an editor-reported hash. Static
    /// image decoding/CRC validation belongs to input validation; this gate
    /// independently checks signature, dimensions, container shape and exact
    /// payload equality. See crate documentation for the bounded contract.
    #[serde(rename = "image.replace")]
    ImageReplace {
        entry: String,
        path: Vec<usize>,
        bytes: Vec<u8>,
    },
    /// `operation` with target fields that name elements an earlier operation
    /// of the same list creates. Those fields keep an empty `entry` and
    /// `path`; the gate derives the address itself.
    #[serde(rename = "createdTarget")]
    OnCreated {
        targets: Vec<crate::CreatedTarget>,
        operation: Box<VerifyOperation>,
    },
}
/// What `cell.merge` may do with the content of the cells it absorbs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MergeContent {
    #[default]
    Refuse,
    Append,
    Discard,
}
fn one() -> usize {
    1
}
/// Structural address of the element whose descendant paragraphs are searched.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyScope {
    pub entry: String,
    pub path: Vec<usize>,
}

/// `document.create` request, owned by the verifier and independent of the
/// editor/builder types. There is no source package, so the whole expected
/// archive is derived from this spec
/// (docs/decisions/document-paragraph-creation-design.md §6.3).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateSpec {
    pub title: Option<String>,
    #[serde(default)]
    pub paragraphs: Vec<String>,
}
impl VerifyOperation {
    /// Every target field, in the order `CreatedTarget::field` counts them.
    pub(crate) fn addresses(&self) -> Vec<(&str, &[usize])> {
        match self {
            Self::OnCreated { .. } => Vec::new(),
            Self::ParagraphSetStyle { targets, .. } => targets
                .iter()
                .map(|t| (t.entry.as_str(), t.path.as_slice()))
                .collect(),
            Self::TextReplaceAll { scope, .. } | Self::FormFill { scope, .. } => scope
                .iter()
                .map(|s| (s.entry.as_str(), s.path.as_slice()))
                .collect(),
            Self::ParagraphInsert {
                format_from: Some(s),
                ..
            } => vec![self.target(), (s.entry.as_str(), s.path.as_slice())],
            _ => vec![self.target()],
        }
    }
    pub(crate) fn target(&self) -> (&str, &[usize]) {
        match self {
            Self::ParagraphSetStyle { .. } => ("", &[]),
            Self::OnCreated { operation, .. } => operation.target(),
            Self::HeaderSetText { entry, path, .. } | Self::ImageFit { entry, path, .. } => {
                (entry, path)
            }
            Self::TextReplaceAll { scope, .. } | Self::FormFill { scope, .. } => scope
                .as_ref()
                .map_or(("", &[][..]), |s| (s.entry.as_str(), s.path.as_slice())),
            Self::TableSetColumnWidths { entry, path, .. }
            | Self::TableSetRowHeights { entry, path, .. }
            | Self::TableInsertRow { entry, path, .. }
            | Self::TableDeleteRow { entry, path, .. }
            | Self::TableInsertColumn { entry, path, .. }
            | Self::TableDeleteColumn { entry, path, .. }
            | Self::CellSetFormat { entry, path, .. }
            | Self::CellSetSize { entry, path, .. }
            | Self::CellMerge { entry, path, .. }
            | Self::CellSplit { entry, path }
            | Self::ParagraphInsert { entry, path, .. }
            | Self::ParagraphDelete { entry, path, .. }
            | Self::TableInsert { entry, path, .. }
            | Self::TableDelete { entry, path, .. }
            | Self::ImageInsert { entry, path, .. }
            | Self::EquationInsert { entry, path, .. }
            | Self::EquationSetScript { entry, path, .. }
            | Self::EquationSetProperties { entry, path, .. }
            | Self::SectionSetPage { entry, path, .. }
            | Self::SectionSetPageNumbering { entry, path, .. }
            | Self::SectionSetVisibility { entry, path, .. }
            | Self::FieldSetText { entry, path, .. }
            | Self::TextFormat { entry, path, .. }
            | Self::TextReplace { entry, path, .. }
            | Self::CellSetText { entry, path, .. }
            | Self::CellSetParagraphs { entry, path, .. }
            | Self::ParagraphFormat { entry, path, .. }
            | Self::ImageReplace { entry, path, .. } => (entry, path),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    /// Payload changes, separately from the layout-cache removal counts.
    pub changed_entries: Vec<String>,
    pub cache_removals: BTreeMap<String, usize>,
    pub prv_text_stale: bool,
    pub thumbnail_stale: bool,
}
