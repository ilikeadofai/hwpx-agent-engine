//! document.inspect / element.query / element.get views (spec §7).

use crate::cell_span::TableFacts;
use crate::para::{extends_previous_grapheme, text_element_supported, TextSpan, TextSpans};
use crate::{is_hp, Document, Kind, Node, PieceKind};
use hae_diag::{Code, EngineError, Result, Stage};
use hae_package::{NS_HC, NS_HH};
use hae_xml::Item;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

pub const PREVIEW_GRAPHEMES: usize = 60;
/// Items per reply when a list command gets no `limit`.
pub const DEFAULT_PAGE_LIMIT: usize = 100;

#[derive(Debug, Clone, Serialize, Default, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CellAddr {
    pub row: u32,
    pub col: u32,
    pub row_span: u32,
    pub col_span: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Outline {
    pub node_id: String,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub section: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cols: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cell: Option<CellAddr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<(i64, i64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaRef>,
    /// True iff at least one command in edits is available on this node.
    pub editable: bool,
    pub edits: BTreeMap<String, EditAvailability>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_spans: Option<Vec<TextSpan>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_spans_truncated: Option<bool>,
    /// For cells: at least one descendant paragraph accepts text.replace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_paragraphs_editable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_editable_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EditAvailability {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modes: Option<Vec<String>>,
    /// Additional arguments needed for the advertised edit path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires: Option<BTreeMap<String, serde_json::Value>>,
    /// For `text.replace`: the explicit `insertAt` anchors in text order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control_anchors: Option<Vec<ControlAnchor>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control_anchors_truncated: Option<bool>,
    /// For `cell.setText`: this cell's paragraphs can be rebuilt with the
    /// opt-in `allowParagraphCountChange`/`paragraphSources` path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_paragraph_count_change: Option<bool>,
}

/// Bounded response page for explicit control anchors, matching textSpans.
pub const MAX_CONTROL_ANCHORS: usize = 64;

#[derive(Debug, Clone, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnchorSide {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One native control piece and the two `insertAt` sides. `ordinal` counts
/// native control pieces only; `grapheme` is a paragraph text boundary and
/// `codepoint` disambiguates literal tabs/U+FFFC in text from control pieces.
#[derive(Debug, Clone, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ControlAnchor {
    pub ordinal: usize,
    pub kind: String,
    pub grapheme: usize,
    pub codepoint: usize,
    pub before: AnchorSide,
    pub after: AnchorSide,
}

impl EditAvailability {
    fn from_reason(reason: Option<String>) -> Self {
        Self {
            available: reason.is_none(),
            reason,
            modes: None,
            requires: None,
            control_anchors: None,
            control_anchors_truncated: None,
            supports_paragraph_count_change: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MediaRef {
    pub item_id: String,
    pub entry: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Query {
    #[serde(default)]
    pub kind: Option<Kind>,
    /// Codepoint-exact substring of the node's text.
    #[serde(default)]
    pub text_contains: Option<String>,
    /// Restrict to descendants of this node.
    #[serde(default)]
    pub ancestor: Option<String>,
    /// Table cell lookup: with `table`, find the cell at (row, col).
    #[serde(default)]
    pub table: Option<String>,
    #[serde(default)]
    pub row: Option<u32>,
    #[serde(default)]
    pub col: Option<u32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    pub matches: Vec<Outline>,
    /// Matches dropped because their ends are not grapheme boundaries.
    pub unaligned_matches: usize,
}

fn child_attr(doc: &hae_xml::XmlDoc, el: usize, local: &str, attr: &str) -> Option<String> {
    doc.el(el)
        .children
        .iter()
        .map(|&c| doc.el(c))
        .find(|c| is_hp(c.ns.as_deref()) && c.local == local)
        .and_then(|c| c.attr_value(attr).map(str::to_string))
}

fn num(s: Option<String>) -> Option<u32> {
    s.and_then(|v| v.parse().ok())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentStatsParams {
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DocumentStatsResult {
    pub document_id: String,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub sections: usize,
    pub top_level_paragraphs: usize,
    pub paragraphs: usize,
    pub tables: usize,
    pub cells: usize,
    pub pictures: usize,
    pub equations: usize,
    pub fields: usize,
    pub footnotes: usize,
    pub endnotes: usize,
    pub notes: usize,
    pub memos: usize,
    pub total_chars: usize,
    pub total_nodes: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SectionListParams {
    /// Page size (default 100, clamped to 1..=1000).
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SectionListResult {
    pub document_id: String,
    pub revision: u64,
    pub sections: Vec<SectionInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SectionInfo {
    pub section: usize,
    pub node_id: String,
    pub paragraphs: usize,
    pub top_level_paragraphs: usize,
    pub page: PageSettings,
    pub column: ColumnSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PageSettings {
    /// \"explicit\" if found in secPr/pagePr, \"unspecified\" if absent/inherited.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orientation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_orientation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin: Option<PageMargin>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_starts_on: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_page_number: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PageMargin {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footer: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gutter: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ColumnSettings {
    /// \"explicit\" if colPr found, \"unspecified\" if absent.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub col_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub col_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub same_size: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub same_gap: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NoteListParams {
    /// `footnote` or `endnote`; omitted lists both.
    #[schemars(regex(pattern = r"^(footnote|endnote)$"))]
    #[serde(default)]
    pub kind: Option<String>,
    /// Page size (default 100, clamped to 1..=1000).
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NoteListResult {
    pub document_id: String,
    pub revision: u64,
    pub notes: Vec<NoteItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NoteItem {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_number: Option<String>,
    pub paragraph_node_id: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_paragraph_node_id: Option<String>,
}

fn scan_para_controls(
    doc: &hae_xml::XmlDoc,
    el_idx: usize,
    is_root: bool,
    fields: &mut usize,
    footnotes: &mut usize,
    endnotes: &mut usize,
    memos: &mut usize,
) {
    if !is_root && is_hp(doc.el(el_idx).ns.as_deref()) && doc.el(el_idx).local == "p" {
        return;
    }
    let el = doc.el(el_idx);
    if is_hp(el.ns.as_deref()) {
        match el.local.as_str() {
            "fieldBegin" => {
                *fields += 1;
                if el.attr_value("type") == Some("MEMO") {
                    *memos += 1;
                }
            }
            "footNote" => *footnotes += 1,
            "endNote" => *endnotes += 1,
            _ => {}
        }
    }
    for &child in &el.children {
        scan_para_controls(doc, child, false, fields, footnotes, endnotes, memos);
    }
}

const TABLE_STRUCTURE_COMMANDS: [&str; 6] = [
    "table.setColumnWidths",
    "table.setRowHeights",
    "table.insertRow",
    "table.deleteRow",
    "table.insertColumn",
    "table.deleteColumn",
];

/// Node-set commands for a paragraph's container (0.4).
const PARAGRAPH_STRUCTURE_COMMANDS: [&str; 2] = ["paragraph.insert", "paragraph.delete"];

/// Object commands that place one new object on a carrier paragraph (0.4 object
/// creation). A table needs a top-level carrier; a picture or an equation may
/// also go inside a table cell.
const OBJECT_INSERT_COMMANDS: [&str; 3] = ["table.insert", "image.insert", "equation.insert"];

/// The object commands that also accept a cell itself (`position: "into"`).
const CELL_OBJECT_COMMANDS: [&str; 2] = ["image.insert", "equation.insert"];

/// Object command that removes one table's subtree from its carrier paragraph.
const TABLE_DELETE_COMMAND: &str = "table.delete";

/// Elements a deleted paragraph may contain; anything else (pictures,
/// equations, fields, shapes, notes, section properties, tables) is refused
/// because its cross references are unverified
/// (docs/decisions/document-paragraph-creation-design.md §5.3).
const DELETABLE_PARAGRAPH: [&str; 10] = [
    "p",
    "run",
    "t",
    "linesegarray",
    "lineseg",
    "tab",
    "lineBreak",
    "nbSpace",
    "fwSpace",
    "hyphen",
];

/// Zero-width/default-ignorable scalars that must not make a run "visible".
/// Kept in sync with the editor/verifier visibility rule.
fn resize_zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

fn resize_visible(text: &str) -> bool {
    text.chars()
        .any(|c| !c.is_whitespace() && !resize_zero_width(c))
}

fn resize_text_visible(doc: &hae_xml::XmlDoc, t: usize) -> bool {
    doc.el(t)
        .items
        .iter()
        .filter_map(Item::text)
        .any(resize_visible)
}

fn resize_selected_run(doc: &hae_xml::XmlDoc, para: usize) -> Option<usize> {
    let mut first = None;
    for &c in &doc.el(para).children {
        if !is_hp(doc.el(c).ns.as_deref()) || doc.el(c).local != "run" {
            continue;
        }
        first.get_or_insert(c);
        let texts: Vec<usize> = doc
            .el(c)
            .children
            .iter()
            .copied()
            .filter(|&t| is_hp(doc.el(t).ns.as_deref()) && doc.el(t).local == "t")
            .collect();
        if texts.len() == 1 && resize_text_visible(doc, texts[0]) {
            return Some(c);
        }
    }
    first
}

/// Source grammar for the `cell.setText` paragraph-count resize path.
///
/// This is deliberately an element/attribute/item walk, not an element-name
/// allowlist: the resize path replaces every source paragraph with one
/// synthesized `hp:t`, so every piece of source markup that would not survive
/// must be refused before mutation. Allowed owned structure is exactly:
///
/// * `hp:p` -> `hp:run`* and `hp:linesegarray`*;
/// * `hp:run` -> zero or one `hp:t` (an empty/self-closing run is a fallback
///   donor only);
/// * `hp:t` -> character data and entity references only, no attributes;
/// * `hp:linesegarray` -> `hp:lineseg`* (layout cache, intentionally dropped).
///
/// Comments, processing instructions, CDATA, direct character data outside
/// `hp:t` (except ignorable element-separating whitespace), literal or
/// entity-encoded tabs/line breaks, direct `hp:t`, nested `hp:p`, inline
/// `hp:nbSpace`/`hp:fwSpace`/`hp:hyphen`, native tabs/line breaks, fields,
/// notes, objects, tables, foreign namespaces and unknown `hp:t` attributes
/// all fail closed. Non-selected runs are replaced by the result, so their
/// native `charPrIDRef`/`id` are the intended format difference; any other
/// attribute on a non-selected run is refused
/// (`paragraph_nonselected_run_attribute`) rather than silently dropped. A
/// paragraph must have at least one direct run so it can serve as a
/// formatting donor.
fn resize_paragraph_violation(
    doc: &hae_xml::XmlDoc,
    root: usize,
) -> Option<(&'static str, Option<String>)> {
    for i in std::iter::once(root).chain(doc.descendants(root)) {
        let e = doc.el(i);
        if !is_hp(e.ns.as_deref()) {
            return Some(("paragraph_content_unsupported", Some(e.qname.clone())));
        }
        if e.local == "tbl" {
            return Some(("paragraph_holds_table", Some(e.qname.clone())));
        }
        if e.local == "p" && i != root {
            return Some(("paragraph_nested", Some(e.qname.clone())));
        }
        let allowed = if i == root {
            true
        } else {
            match e.parent.map(|p| doc.el(p)) {
                Some(parent) if parent.local == "p" => {
                    matches!(e.local.as_str(), "run" | "linesegarray")
                }
                Some(parent) if parent.local == "run" => e.local == "t",
                Some(parent) if parent.local == "linesegarray" => e.local == "lineseg",
                _ => false,
            }
        };
        if !allowed {
            return Some(("paragraph_content_unsupported", Some(e.qname.clone())));
        }
        if e.local == "t" {
            if !e.attrs.is_empty() {
                return Some(("paragraph_t_attribute", Some(e.qname.clone())));
            }
            for item in &e.items {
                match item {
                    Item::Element(_) => {
                        return Some(("paragraph_content_unsupported", Some(e.qname.clone())))
                    }
                    Item::Text { text, .. } | Item::Ref { text, .. } => {
                        if let Some(c) = text.chars().find(|c| matches!(c, '\t' | '\n' | '\r')) {
                            return Some((
                                "paragraph_text_control",
                                Some(format!("U+{:04X}", c as u32)),
                            ));
                        }
                    }
                    Item::CData { .. } => {
                        return Some(("paragraph_cdata", Some("#cdata".to_string())))
                    }
                    Item::Comment(_) => {
                        return Some(("paragraph_markup_unsupported", Some("#comment".into())))
                    }
                    Item::Pi(_) => {
                        return Some(("paragraph_markup_unsupported", Some("#pi".into())))
                    }
                }
            }
        } else {
            for item in &e.items {
                match item {
                    Item::Element(_) => {}
                    Item::Text { text, .. } if text.chars().all(char::is_whitespace) => {}
                    Item::Text { .. } => {
                        return Some(("paragraph_markup_unsupported", Some("#text".into())))
                    }
                    Item::Ref { .. } => {
                        return Some(("paragraph_markup_unsupported", Some("#ref".into())))
                    }
                    Item::CData { .. } => {
                        return Some(("paragraph_cdata", Some("#cdata".to_string())))
                    }
                    Item::Comment(_) => {
                        return Some(("paragraph_markup_unsupported", Some("#comment".into())))
                    }
                    Item::Pi(_) => {
                        return Some(("paragraph_markup_unsupported", Some("#pi".into())))
                    }
                }
            }
        }
    }
    let p = doc.el(root);
    let runs: Vec<usize> = p
        .children
        .iter()
        .copied()
        .filter(|&c| is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "run")
        .collect();
    if runs.is_empty() {
        return Some(("paragraph_template_unsupported", Some("run".into())));
    }
    for &run in &runs {
        let texts = doc
            .el(run)
            .children
            .iter()
            .filter(|&&c| is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "t")
            .count();
        if texts > 1 {
            return Some(("paragraph_multiple_text", Some(doc.el(run).qname.clone())));
        }
    }
    // Multi-run donor policy: only the selected run's start tag and text
    // survive. `charPrIDRef` and the native `id` of non-selected runs are the
    // intended format difference; any other attribute would be a silent drop.
    let selected = resize_selected_run(doc, root);
    for &run in &runs {
        if Some(run) == selected {
            continue;
        }
        for attr in &doc.el(run).attrs {
            let native_kept =
                attr.ns.is_none() && (attr.local == "id" || attr.local == "charPrIDRef");
            if !native_kept {
                return Some((
                    "paragraph_nonselected_run_attribute",
                    Some(format!("{}@{}", doc.el(run).qname, attr.qname)),
                ));
            }
        }
    }
    None
}

/// Axes of a table that `cell.setSize` can change, or the reason for none.
type SizeAxes = std::result::Result<Vec<&'static str>, String>;

/// Outlines of many nodes of one document. What holds for a whole table is
/// computed once instead of once per cell.
pub struct Outlines<'a> {
    doc: &'a Document,
    /// Per table nodeId: the axes `cell.setSize` can change, or why none.
    sizes: RefCell<HashMap<&'a str, SizeAxes>>,
    spans: RefCell<HashMap<&'a str, Rc<TableFacts>>>,
}

impl<'a> Outlines<'a> {
    pub fn outline(&self, n: &Node) -> Outline {
        self.doc.outline_with(n, self)
    }

    fn set_size_axes(&self, table: &'a Node) -> SizeAxes {
        let mut known = self.sizes.borrow_mut();
        let compute = || {
            let axis = |columns| self.doc.table_geometry_block_reason(table, columns, true);
            if let Some(reason) = axis(None).or_else(|| self.doc.table_margin_block_reason(table)) {
                return Err(reason);
            }
            let works = [("width", Some(true)), ("height", Some(false))];
            let works = works.into_iter().filter(|(_, c)| axis(*c).is_none());
            Ok(works.map(|(name, _)| name).collect())
        };
        known.entry(&table.id).or_insert_with(compute).clone()
    }

    /// The one parameter `cell.setSize` accepts when the table's cells only
    /// agree on column widths or only on row heights.
    fn cell_set_size_modes(&self, cell: &Node) -> Option<Vec<String>> {
        let axes = self.set_size_axes(self.doc.cell_table(cell)?).ok()?;
        (axes.len() == 1).then(|| axes.iter().map(|a| a.to_string()).collect())
    }

    fn table_facts(&self, table: &'a Node) -> Rc<TableFacts> {
        let mut known = self.spans.borrow_mut();
        let compute = || Rc::new(self.doc.table_facts(table));
        known.entry(&table.id).or_insert_with(compute).clone()
    }

    fn cell_set_size_reason(&self, cell: &Node) -> Option<String> {
        let table = self.doc.cell_table(cell);
        table
            .map_or(Some("table_geometry_unsupported".into()), |t| {
                self.set_size_axes(t).err()
            })
            .or_else(|| {
                self.doc
                    .cell_addr(cell)
                    .is_some_and(|a| a.row_span != 1 || a.col_span != 1)
                    .then(|| "merged_cell_size_unsupported".into())
            })
    }

    fn cell_split_reason(&self, cell: &Node) -> Option<String> {
        self.doc.cell_split_reason_with(cell, |table| {
            self.table_facts(table).split_reason(self.doc, cell)
        })
    }
}

impl Document {
    /// For outlining many nodes; see [`Outlines`].
    pub fn outlines(&self) -> Outlines<'_> {
        Outlines {
            doc: self,
            sizes: RefCell::default(),
            spans: RefCell::default(),
        }
    }

    /// Deterministic failures for material edits. No-op requests may bypass the
    /// save gate; those do not constitute an editing capability.
    pub fn verification_block_reason(&self, n: &Node) -> Option<String> {
        if self.invalid_references {
            return Some("verify_invalid_references".into());
        }
        let doc = self.doc_of(n);
        let top = doc
            .ancestors(n.el)
            .find(|&a| doc.el(a).parent == Some(doc.root()));
        let top = top.unwrap_or(n.el);
        if !(n.kind == Kind::Section
            || is_hp(doc.el(top).ns.as_deref()) && doc.el(top).local == "p")
        {
            return Some("verify_no_top_level_paragraph".into());
        }
        None
    }
    /// Uninterpreted markup names something `command` rewrites (for some cell
    /// commands the whole table), so the save gate refuses the edit. Reasons
    /// that name the object or the command go before this one.
    fn opaque_reference_block_reason(&self, command: &str, n: &Node) -> Option<String> {
        let table = ["cell.setFormat", "cell.setSize", "cell.split"]
            .contains(&command)
            .then(|| self.cell_table(n).filter(|_| n.kind == Kind::Cell))
            .flatten();
        let n = table.unwrap_or(n);
        // A section holds every element; its commands do not edit them.
        (n.kind != Kind::Section && self.opaque_references[&n.entry].contains(&n.el))
            .then(|| "verify_opaque_reference".into())
    }
    /// Why no edit of the node by `command` can be saved.
    pub fn command_verification_block_reason(&self, command: &str, n: &Node) -> Option<String> {
        self.verification_block_reason(n)
            .or_else(|| self.opaque_reference_block_reason(command, n))
    }
    /// Text of a node: paragraph text; for cells/tables the text of their paragraphs.
    pub fn node_text(&self, n: &Node) -> String {
        match n.kind {
            Kind::Paragraph => self.para_text(n).map(|p| p.text).unwrap_or_default(),
            Kind::Cell | Kind::Table | Kind::Section => {
                let paras = self.children_deep(n, Kind::Paragraph);
                paras
                    .iter()
                    .map(|p| self.node_text(p))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            _ => String::new(),
        }
    }

    /// Text of a footnote/endnote paragraph without the placeholder of the
    /// `hp:ctrl` that only holds the note's own `hp:autoNum` number.
    fn note_paragraph_text(&self, n: &Node) -> String {
        let Ok(pt) = self.para_text(n) else {
            return String::new();
        };
        let doc = self.doc_of(n);
        let numbers: Vec<usize> = pt
            .pieces
            .iter()
            .filter_map(|p| match &p.kind {
                PieceKind::Control { el, name } if name == "ctrl" => {
                    let children = &doc.el(*el).children;
                    (!children.is_empty()
                        && children.iter().all(|&c| {
                            let e = doc.el(c);
                            is_hp(e.ns.as_deref()) && e.local == "autoNum"
                        }))
                    .then_some(p.cp_start)
                }
                _ => None,
            })
            .collect();
        pt.text
            .chars()
            .enumerate()
            .filter(|(i, _)| !numbers.contains(i))
            .map(|(_, c)| c)
            .collect()
    }

    pub fn is_descendant(&self, n: &Node, ancestor: &str) -> bool {
        let mut cur = n.parent.clone();
        while let Some(p) = cur {
            if p == ancestor {
                return true;
            }
            cur = self.node(&p).and_then(|x| x.parent.clone());
        }
        false
    }

    pub fn cell_addr(&self, n: &Node) -> Option<CellAddr> {
        if n.kind != Kind::Cell {
            return None;
        }
        let doc = self.doc_of(n);
        Some(CellAddr {
            row: num(child_attr(doc, n.el, "cellAddr", "rowAddr"))?,
            col: num(child_attr(doc, n.el, "cellAddr", "colAddr"))?,
            row_span: num(child_attr(doc, n.el, "cellSpan", "rowSpan")).unwrap_or(1),
            col_span: num(child_attr(doc, n.el, "cellSpan", "colSpan")).unwrap_or(1),
        })
    }

    /// The `hc:img` element of a picture and its binary item.
    pub fn picture_media(&self, n: &Node) -> Option<(usize, MediaRef)> {
        let doc = self.doc_of(n);
        let img = doc.descendants(n.el).find(|&d| {
            let e = doc.el(d);
            e.local == "img" && e.ns.as_deref() == Some(NS_HC)
        })?;
        let item_id = doc.el(img).attr_value("binaryItemIDRef")?.to_string();
        let item = self.info.item_by_id(&item_id)?;
        let sha256 = hae_package::sha256_hex(self.payload(&item.entry)?);
        Some((
            img,
            MediaRef {
                item_id,
                entry: item.entry.clone(),
                sha256,
            },
        ))
    }

    /// Geometry and content preconditions only; parameter validation and resource
    /// budgets still apply when the caller supplies an actual edit.
    pub fn paragraph_text_spans(&self, n: &Node) -> TextSpans {
        if n.kind != Kind::Paragraph
            || self.check_editable(n).is_err()
            || self
                .command_verification_block_reason("text.replace", n)
                .is_some()
        {
            return TextSpans::default();
        }
        self.para_text(n)
            .map(|p| p.replaceable_spans(self.doc_of(n)))
            .unwrap_or_default()
    }

    /// Explicit control anchors a client may name with `insertAt`. The ordinal
    /// counts native control pieces only; literal tabs/U+FFFC in text are not
    /// anchors. Each side carries its own refusal reason.
    fn control_anchors(&self, n: &Node, pt: &crate::para::ParaText) -> (Vec<ControlAnchor>, bool) {
        let doc = self.doc_of(n);
        let mut out = Vec::new();
        let mut ordinal = 0usize;
        let mut truncated = false;
        for p in &pt.pieces {
            let PieceKind::Control { el, name } = &p.kind else {
                continue;
            };
            if out.len() == MAX_CONTROL_ANCHORS {
                truncated = true;
                break;
            }
            let mut before = AnchorSide {
                available: true,
                reason: None,
            };
            let mut after = AnchorSide {
                available: true,
                reason: None,
            };
            let opaque_text = p.t.is_some_and(|t| !text_element_supported(doc, t));
            let foreign = !is_hp(doc.el(*el).ns.as_deref());
            let field = std::iter::once(*el).chain(doc.descendants(*el)).any(|i| {
                is_hp(doc.el(i).ns.as_deref())
                    && matches!(doc.el(i).local.as_str(), "fieldBegin" | "fieldEnd")
            });
            if opaque_text {
                before.reason = Some("opaque_text_attributes".into());
                after.reason = Some("opaque_text_attributes".into());
            } else if foreign {
                before.reason = Some("opaque_control_boundary".into());
                after.reason = Some("opaque_control_boundary".into());
            } else if field {
                before.reason = Some("field_boundary_at_control".into());
                after.reason = Some("field_boundary_at_control".into());
            } else {
                if pt.verification_barriers.contains(&p.cp_start) {
                    before.reason = Some("barrier_at_boundary".into());
                }
                if pt.verification_barriers.contains(&(p.cp_start + p.cp_len)) {
                    after.reason = Some("barrier_at_boundary".into());
                }
                // The runtime refuses insertAt before a leading hp:ctrl
                // wrapper; discovery must not advertise that anchor.
                if before.reason.is_none()
                    && p.cp_start == 0
                    && name.as_str() == "ctrl"
                    && is_hp(doc.el(*el).ns.as_deref())
                {
                    before.reason = Some("leading_ctrl_edge".into());
                }
                // The runtime refuses insertAt after a control followed by a
                // combining mark/ZWJ because the new text would absorb it.
                if after.reason.is_none()
                    && pt
                        .text
                        .chars()
                        .nth(p.cp_start + p.cp_len)
                        .is_some_and(extends_previous_grapheme)
                {
                    after.reason = Some("grapheme_boundary_unsafe".into());
                }
            }
            before.available = before.reason.is_none();
            after.available = after.reason.is_none();
            out.push(ControlAnchor {
                ordinal,
                kind: name.clone(),
                grapheme: pt.grapheme_at_cp(p.cp_start).unwrap_or(0),
                codepoint: p.cp_start,
                before,
                after,
            });
            ordinal += 1;
        }
        (out, truncated)
    }

    fn text_replace_reason(&self, n: &Node, spans: &TextSpans) -> Option<String> {
        if let Some(r) = self.verification_block_reason(n) {
            return Some(r);
        }
        if !spans.text_spans.is_empty()
            || self
                .para_text(n)
                .is_ok_and(|p| p.preserve_replaceable(self.doc_of(n)))
        {
            return None;
        }
        if self.para_text(n).is_ok_and(|pt| {
            self.control_anchors(n, &pt)
                .0
                .iter()
                .any(|a| a.before.available || a.after.available)
        }) {
            return None;
        }
        Some(
            if self.para_text(n).is_ok_and(|p| p.grapheme_len() == 0) {
                self.para_text(n)
                    .ok()
                    .and_then(|p| p.empty_insert_reason(self.doc_of(n)))
                    .unwrap_or("no_run")
            } else {
                "no_text_span"
            }
            .into(),
        )
    }

    /// At least one of alignment/lineSpacing/margin/pagination flag must be
    /// changeable. Availability does not promise that every combination of
    /// formatting parameters works.
    pub fn paragraph_format_block_reason(&self, n: &Node) -> Option<String> {
        if let Some(r) = self.verification_block_reason(n) {
            return Some(r);
        }
        let Some(header) = self.info.header.as_ref().and_then(|h| self.xml.get(h)) else {
            return Some("no_header".into());
        };
        let Some(pref) = self.doc_of(n).el(n.el).attr_value("paraPrIDRef") else {
            return Some("no_paraPr".into());
        };
        let hh =
            |e: &hae_xml::Element, local: &str| e.ns.as_deref() == Some(NS_HH) && e.local == local;
        let Some((props, _)) = header.iter().find(|(_, e)| hh(e, "paraProperties")) else {
            return Some("no_paraPr".into());
        };
        let Some(pp) =
            header.el(props).children.iter().copied().find(|&p| {
                hh(header.el(p), "paraPr") && header.el(p).attr_value("id") == Some(pref)
            })
        else {
            return Some("no_paraPr".into());
        };
        let align: Vec<_> = header
            .descendants(pp)
            .filter(|&p| hh(header.el(p), "align"))
            .collect();
        let spacing: Vec<_> = header
            .descendants(pp)
            .filter(|&p| hh(header.el(p), "lineSpacing"))
            .collect();
        let can_align = !align.is_empty()
            && align
                .iter()
                .all(|&p| header.el(p).attr("horizontal").is_some());
        let can_space = !spacing.is_empty()
            && spacing.iter().all(|&p| {
                header.el(p).attr("type").is_some() && header.el(p).attr("value").is_some()
            });
        // Any editable `hh:breakSetting` flag also makes `paragraph.format`
        // possible; a particular flag without its attribute still fails closed.
        let can_break = header.descendants(pp).any(|p| {
            hh(header.el(p), "breakSetting")
                && [
                    "keepWithNext",
                    "keepLines",
                    "widowOrphan",
                    "pageBreakBefore",
                ]
                .iter()
                .any(|name| header.el(p).attr(name).is_some())
        });
        let can_margin = crate::para_shape::margin_sites(header, pp).is_some_and(|sites| {
            crate::para_shape::MARGIN_CHILDREN.iter().any(|name| {
                sites
                    .iter()
                    .all(|s| crate::para_shape::margin_value(header, s.el, name).is_some())
            })
        });
        if can_align || can_space || can_break || can_margin {
            None
        } else {
            Some("paraPr_shape".into())
        }
    }

    pub fn cell_set_text_block_reason(&self, n: &Node) -> Option<String> {
        let doc = self.doc_of(n);
        if doc
            .ancestors(n.el)
            .any(|a| is_hp(doc.el(a).ns.as_deref()) && doc.el(a).local == "tc")
        {
            return Some("nested_cell".into());
        }
        if let Some(r) = self.cell_block_reason(n) {
            return Some(r);
        }
        if let Some(r) = self.verification_block_reason(n) {
            return Some(r);
        }
        self.children(&n.id)
            .filter(|p| p.kind == Kind::Paragraph)
            .find_map(|p| self.cell_paragraph_block_reason(p))
    }

    fn cell_paragraph_block_reason(&self, para: &Node) -> Option<String> {
        if let Err(e) = self.check_editable(para) {
            return Some(e.reason().unwrap_or("not_editable").into());
        }
        let pt = self.para_text(para).ok()?;
        let doc = self.doc_of(para);
        if !pt.text.is_empty() && pt.preserve_replaceable(doc) {
            return None;
        }
        let len = pt.text.chars().count();
        if pt
            .pieces
            .iter()
            .any(|p| matches!(p.kind, PieceKind::CData { .. }))
            || pt.text.contains(['\t', '\n', '\r'])
                && !pt
                    .pieces
                    .iter()
                    .any(|p| matches!(p.kind, PieceKind::Control { .. }))
            || pt
                .verification_barriers
                .iter()
                .any(|&b| len == 0 || (0 < b && b < len))
        {
            return Some("verify_unsupported_markup".into());
        }
        if pt.pieces.is_empty() {
            let Some(run) = doc
                .el(para.el)
                .children
                .iter()
                .copied()
                .find(|&p| is_hp(doc.el(p).ns.as_deref()) && doc.el(p).local == "run")
            else {
                return Some("no_run".into());
            };
            let t = doc
                .el(run)
                .children
                .iter()
                .copied()
                .find(|&p| is_hp(doc.el(p).ns.as_deref()) && doc.el(p).local == "t");
            return match t {
                Some(t) if !text_element_supported(doc, t) => {
                    Some("unsupported_content_in_range".into())
                }
                _ => None,
            };
        }
        if pt
            .pieces
            .iter()
            .any(|p| matches!(p.kind, PieceKind::Control { .. }))
        {
            return Some("range_crosses_control".into());
        }
        let spans = pt.replaceable_spans(doc);
        if spans.text_spans.len() == 1
            && spans.text_spans[0]
                == (TextSpan {
                    start: 0,
                    end: pt.grapheme_len(),
                })
        {
            None
        } else {
            Some("unsupported_content_in_range".into())
        }
    }

    fn edits(
        &self,
        n: &Node,
        spans: &TextSpans,
        tables: &Outlines,
    ) -> BTreeMap<String, EditAvailability> {
        let global = self
            .check_editable(n)
            .err()
            .map(|e| e.reason().unwrap_or("not_editable").to_string())
            .or_else(|| self.verification_block_reason(n));
        let mut edits = BTreeMap::new();
        let mut add = |name: &str, reason: Option<String>| {
            let reason = global
                .clone()
                .or(reason)
                .or_else(|| self.opaque_reference_block_reason(name, n));
            edits.insert(name.into(), EditAvailability::from_reason(reason));
        };
        match n.kind {
            Kind::Paragraph => {
                add("text.replace", self.text_replace_reason(n, spans));
                add("paragraph.format", self.paragraph_format_block_reason(n));
                for name in PARAGRAPH_STRUCTURE_COMMANDS {
                    add(name, self.paragraph_command_block_reason(name, n));
                }
                for name in OBJECT_INSERT_COMMANDS {
                    let reason = self.object_insert_block_reason(name, n).or_else(|| {
                        (name == "table.insert" && !self.table_resources)
                            .then(|| "table_style_resource_unavailable".into())
                    });
                    add(name, reason);
                }
                let (anchors, anchors_truncated) = self
                    .para_text(n)
                    .map(|pt| self.control_anchors(n, &pt))
                    .unwrap_or_default();
                let any_anchor = anchors
                    .iter()
                    .any(|a| a.before.available || a.after.available);
                let e = edits.get_mut("text.replace").unwrap();
                let opaque = self.opaque_reference_block_reason("text.replace", n);
                if !e.available && any_anchor && global.is_none() && opaque.is_none() {
                    e.available = true;
                    e.reason = None;
                }
                if e.available
                    && !spans.text_spans.iter().any(|span| span.start < span.end)
                    && self.para_text(n).is_ok_and(|pt| {
                        !pt.text.is_empty() && pt.preserve_replaceable(self.doc_of(n))
                    })
                {
                    e.requires = Some(BTreeMap::from([(
                        "controls".into(),
                        serde_json::json!("preserve"),
                    )]));
                }
                e.modes = Some(if e.available {
                    let mut modes = Vec::new();
                    if spans.text_spans.iter().any(|s| s.start < s.end)
                        || self.para_text(n).is_ok_and(|p| {
                            !p.text.is_empty() && p.preserve_replaceable(self.doc_of(n))
                        })
                    {
                        modes.push("replace".into());
                    }
                    if !spans.text_spans.is_empty() {
                        modes.push("insert".into());
                    }
                    if any_anchor {
                        modes.push("insertAt".into());
                    }
                    modes
                } else {
                    vec![]
                });
                if n.kind == Kind::Paragraph {
                    e.control_anchors = Some(anchors);
                    e.control_anchors_truncated = Some(anchors_truncated);
                }
            }
            Kind::Table => {
                for name in TABLE_STRUCTURE_COMMANDS {
                    add(name, self.table_command_block_reason(name, n));
                }
                add("cell.merge", self.cell_merge_block_reason(n));
                add(
                    TABLE_DELETE_COMMAND,
                    self.object_delete_block_reason(TABLE_DELETE_COMMAND, n),
                );
            }
            Kind::Cell => {
                add(
                    "cell.setFormat",
                    self.cell_command_block_reason("cell.setFormat", n),
                );
                add("cell.setSize", tables.cell_set_size_reason(n));
                add("cell.split", tables.cell_split_reason(n));
                add("cell.setText", self.cell_set_text_block_reason(n));
                for name in CELL_OBJECT_COMMANDS {
                    add(name, self.object_insert_block_reason(name, n));
                }
                for name in CELL_OBJECT_COMMANDS {
                    let e = edits.get_mut(name).unwrap();
                    e.requires = e
                        .available
                        .then(|| BTreeMap::from([("position".into(), serde_json::json!("into"))]));
                }
                let e = edits.get_mut("cell.setSize").unwrap();
                if e.available {
                    e.modes = tables.cell_set_size_modes(n);
                }
                let e = edits.get_mut("cell.setText").unwrap();
                if e.available
                    && self
                        .children(&n.id)
                        .filter(|p| p.kind == Kind::Paragraph)
                        .any(|p| {
                            self.para_text(p).is_ok_and(|pt| {
                                pt.pieces
                                    .iter()
                                    .any(|piece| matches!(piece.kind, PieceKind::Control { .. }))
                            })
                        })
                {
                    e.requires = Some(BTreeMap::from([(
                        "controls".into(),
                        serde_json::json!("preserve"),
                    )]));
                }
                if e.available {
                    let count = self
                        .children(&n.id)
                        .filter(|p| p.kind == Kind::Paragraph)
                        .count();
                    if count > 1 {
                        e.requires
                            .get_or_insert_with(BTreeMap::new)
                            .insert("paragraphs".into(), serde_json::json!(count));
                    }
                    e.supports_paragraph_count_change =
                        Some(self.cell_paragraph_resize_supported(n));
                }
            }
            Kind::Equation => {
                add("equation.setScript", self.equation_script_block_reason(n));
                add("equation.setProperties", None);
            }
            Kind::Picture => add("image.replace", self.picture_block_reason(n)),
            _ => {}
        }
        edits
    }

    /// Why no command is available; command-specific reasons are in edits.
    pub fn edit_block_reason(&self, n: &Node) -> Option<String> {
        let spans = self.paragraph_text_spans(n);
        self.edits_block_reason(n, &self.edits(n, &spans, &self.outlines()))
    }

    fn edits_block_reason(
        &self,
        n: &Node,
        edits: &BTreeMap<String, EditAvailability>,
    ) -> Option<String> {
        if edits.values().any(|e| e.available) {
            return None;
        }
        if let Err(e) = self.check_editable(n) {
            return Some(e.reason().unwrap_or("not_editable").into());
        }
        edits.values().find_map(|e| e.reason.clone()).or_else(|| {
            Some(
                match n.kind {
                    Kind::Equation => "equation_edit_unsupported",
                    Kind::Opaque => "opaque",
                    _ => "no_edit_command",
                }
                .into(),
            )
        })
    }

    pub fn cell_block_reason(&self, n: &Node) -> Option<String> {
        let paras: Vec<&Node> = self.children_deep(n, Kind::Paragraph);
        let direct: Vec<&&Node> = paras
            .iter()
            .filter(|p| p.parent.as_deref() == Some(&n.id))
            .collect();
        if direct.is_empty() {
            return Some("cell_paragraph_count".into());
        }
        if self.descendants(&n.id).any(|m| m.kind == Kind::Table) {
            return Some("nested_table".into());
        }
        None
    }

    pub fn picture_block_reason(&self, n: &Node) -> Option<String> {
        let doc = self.doc_of(n);
        if self.picture_media(n).is_none() {
            return Some("no_embedded_media".into());
        }
        for d in doc.descendants(n.el) {
            let e = doc.el(d);
            match e.local.as_str() {
                "imgClip" => {
                    // Non-zero left/top or a clip smaller than the image means cropping.
                    let v = |k: &str| {
                        e.attr_value(k)
                            .and_then(|x| x.parse::<i64>().ok())
                            .unwrap_or(0)
                    };
                    if v("left") != 0 || v("top") != 0 {
                        return Some("cropped".into());
                    }
                    if let Some(dim) = doc
                        .el(n.el)
                        .children
                        .iter()
                        .map(|&c| doc.el(c))
                        .find(|c| c.local == "imgDim")
                    {
                        let w = dim
                            .attr_value("dimwidth")
                            .and_then(|x| x.parse::<i64>().ok());
                        let h = dim
                            .attr_value("dimheight")
                            .and_then(|x| x.parse::<i64>().ok());
                        if let (Some(w), Some(h)) = (w, h) {
                            if (v("right") != 0 && v("right") != w)
                                || (v("bottom") != 0 && v("bottom") != h)
                            {
                                return Some("cropped".into());
                            }
                        }
                    }
                }
                "effects" => {
                    // Native Hancom writes an empty effects container for a plain image.
                    if !e.children.is_empty()
                        || !e.attrs.is_empty()
                        || e.items
                            .iter()
                            .filter_map(|i| i.text())
                            .any(|t| !t.trim().is_empty())
                    {
                        return Some("effects".into());
                    }
                }
                "shadow" | "glow" | "softEdge" | "reflection" => return Some("effects".into()),
                _ => {}
            }
        }
        if let Some(img) = doc
            .descendants(n.el)
            .map(|d| doc.el(d))
            .find(|e| e.local == "img")
        {
            let effect = img.attr_value("effect").unwrap_or("REAL_PIC");
            if effect != "REAL_PIC" {
                return Some("effects".into());
            }
            for k in ["bright", "contrast"] {
                if img.attr_value(k).is_some_and(|v| v != "0") {
                    return Some("effects".into());
                }
            }
        }
        None
    }

    /// Source preconditions for the six table commands. Capability discovery and the
    /// edit planner both call this, so an advertised-unavailable command is never run.
    pub fn table_command_block_reason(&self, command: &str, n: &Node) -> Option<String> {
        match command {
            "table.setColumnWidths" => self
                .table_geometry_block_reason(n, Some(true), true)
                .or_else(|| self.table_margin_block_reason(n)),
            "table.setRowHeights" => self
                .table_geometry_block_reason(n, Some(false), true)
                .or_else(|| self.table_margin_block_reason(n)),
            "table.insertRow" | "table.deleteRow" => self
                .table_geometry_block_reason(n, Some(false), false)
                .or_else(|| self.table_structure_block_reason(n)),
            "table.insertColumn" | "table.deleteColumn" => self
                .table_geometry_block_reason(n, Some(true), true)
                .or_else(|| self.table_structure_block_reason(n)),
            _ => None,
        }
    }

    /// Source preconditions for `cell.setFormat` and `cell.setSize` (shared with the planner).
    pub fn cell_command_block_reason(&self, command: &str, n: &Node) -> Option<String> {
        let xml = self.doc_of(n);
        match command {
            "cell.setFormat" => (child_attr(xml, n.el, "cellMargin", "left").is_none()
                || xml.el(n.el).attr("borderFillIDRef").is_none())
            .then(|| "table_geometry_unsupported".into()),
            "cell.setSize" => self.outlines().cell_set_size_reason(n),
            _ => None,
        }
    }

    /// Discovery checks source geometry per axis. Request values, resource
    /// selection, insertion/deletion boundaries and margin minima remain validated
    /// by the planner.
    fn table_geometry_block_reason(
        &self,
        n: &Node,
        columns: Option<bool>,
        row_tracks: bool,
    ) -> Option<String> {
        let doc = self.doc_of(n);
        let bad = || Some("table_geometry_unsupported".into());
        if doc.el(n.el).attr_value("cellSpacing") != Some("0") {
            return bad();
        }
        for a in ["rowCnt", "colCnt"] {
            if !doc
                .el(n.el)
                .attr_value(a)
                .and_then(|s| s.parse::<u32>().ok())
                .is_some_and(|v| (1..=1024).contains(&v))
            {
                return bad();
            }
        }
        if doc
            .descendants(n.el)
            .any(|i| is_hp(doc.el(i).ns.as_deref()) && doc.el(i).local == "tbl")
        {
            return Some("nested_table".into());
        }
        let valid = || -> Option<bool> {
            let number = |i: usize, name: &str| {
                doc.el(i)
                    .attr_value(name)?
                    .parse::<u32>()
                    .ok()
                    .filter(|&v| v <= i32::MAX as u32)
            };
            let child = |i: usize, name: &str| {
                let mut children = doc
                    .el(i)
                    .children
                    .iter()
                    .copied()
                    .filter(|&c| is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == name);
                let first = children.next()?;
                children.next().is_none().then_some(first)
            };
            let rows = number(n.el, "rowCnt")? as usize;
            let cols = number(n.el, "colCnt")? as usize;
            let size = child(n.el, "sz")?;
            // Even an untouched extent must remain a valid HWPUNIT value.
            let width = number(size, "width")?;
            number(size, "height")?;
            let mut cells = Vec::new();
            let mut cover = crate::cell_span::GridCover::new(rows, cols);
            let mut row = 0;
            for &tr in &doc.el(n.el).children {
                if !is_hp(doc.el(tr).ns.as_deref()) || doc.el(tr).local != "tr" {
                    continue;
                }
                for &tc in &doc.el(tr).children {
                    if !is_hp(doc.el(tc).ns.as_deref()) || doc.el(tc).local != "tc" {
                        return None;
                    }
                    let addr = child(tc, "cellAddr")?;
                    let span = child(tc, "cellSpan")?;
                    let sz = child(tc, "cellSz")?;
                    let (r, c) = (
                        number(addr, "rowAddr")? as usize,
                        number(addr, "colAddr")? as usize,
                    );
                    let (rs, cs) = (
                        number(span, "rowSpan")? as usize,
                        number(span, "colSpan")? as usize,
                    );
                    if r != row || rs == 0 || cs == 0 || r + rs > rows || c + cs > cols {
                        return None;
                    }
                    if !cover.take(r, c, rs, cs) {
                        return None;
                    }
                    cells.push((r, c, rs, cs, number(sz, "width")?, number(sz, "height")?));
                }
                row += 1;
            }
            if row != rows || !cover.complete() {
                return None;
            }
            let axis = |horizontal: bool| -> Option<()> {
                if doc.el(size).attr_value(if horizontal {
                    "widthRelTo"
                } else {
                    "heightRelTo"
                }) != Some("ABSOLUTE")
                {
                    return None;
                }
                // Row insert/delete needs only an absolute height; it works from each
                // row's own cell heights and a height delta (design table-structure 6.2),
                // so Hancom-style auto rows (height 0, sz.height != sum) are supported.
                if !horizontal && !row_tracks {
                    return Some(());
                }
                let count = if horizontal { cols } else { rows };
                let mut edges = vec![None; count + 1];
                edges[0] = Some(0i64);
                // Native height is a placement extent, not a cell-minimum sum.
                if horizontal {
                    edges[count] = Some(i64::from(width));
                }
                for _ in 0..=count {
                    let mut progress = false;
                    for &(r, c, rs, cs, w, h) in &cells {
                        let (a, b, v) = if horizontal {
                            (c, c + cs, w)
                        } else {
                            (r, r + rs, h)
                        };
                        match (edges[a], edges[b]) {
                            (Some(x), Some(y)) if y - x != i64::from(v) => return None,
                            (Some(x), None) => {
                                edges[b] = Some(x + i64::from(v));
                                progress = true;
                            }
                            (None, Some(y)) => {
                                edges[a] = Some(y - i64::from(v));
                                progress = true;
                            }
                            _ => {}
                        }
                    }
                    if !progress {
                        break;
                    }
                }
                edges.windows(2).all(|e| matches!((e[0], e[1]), (Some(a), Some(b)) if b > a && b - a <= i64::from(i32::MAX))).then_some(())
            };
            Some(match columns {
                Some(c) => axis(c).is_some(),
                None => axis(true).is_some() || axis(false).is_some(),
            })
        };
        if valid() != Some(true) {
            return bad();
        }
        None
    }

    /// A new cell size is checked against the margins in effect, so every cell
    /// needs a readable `cellMargin` (its own) or the table's `inMargin`.
    fn table_margin_block_reason(&self, n: &Node) -> Option<String> {
        let doc = self.doc_of(n);
        let is = |i: usize, name: &str| is_hp(doc.el(i).ns.as_deref()) && doc.el(i).local == name;
        let readable = |owner: usize, name: &str| {
            let mut found = doc.el(owner).children.iter().filter(|&&c| is(c, name));
            found.next().is_some_and(|&m| {
                ["left", "right", "top", "bottom"].iter().all(|side| {
                    let value = doc
                        .el(m)
                        .attr_value(side)
                        .and_then(|v| v.parse::<u32>().ok());
                    value.is_some_and(|v| v <= i32::MAX as u32)
                })
            }) && found.next().is_none()
        };
        let table = readable(n.el, "inMargin");
        let rows = doc.el(n.el).children.iter().filter(|&&r| is(r, "tr"));
        rows.flat_map(|&r| &doc.el(r).children)
            .any(|&c| match doc.el(c).attr_value("hasMargin") {
                None | Some("0") => !table,
                Some("1") => !readable(c, "cellMargin"),
                _ => true,
            })
            .then(|| "table_geometry_unsupported".into())
    }

    /// Structure edits additionally need a grid the planner can re-address:
    /// open rows with their cells in column order, no cell zones, and an exact
    /// `tr` per `rowCnt`.
    fn table_structure_block_reason(&self, n: &Node) -> Option<String> {
        let doc = self.doc_of(n);
        let is = |i: usize, name: &str| is_hp(doc.el(i).ns.as_deref()) && doc.el(i).local == name;
        let children = &doc.el(n.el).children;
        if children.iter().any(|&c| is(c, "cellzoneList")) {
            return Some("table_cellzone_unsupported".into());
        }
        let rows: Vec<usize> = children.iter().copied().filter(|&c| is(c, "tr")).collect();
        let count = doc.el(n.el).attr_value("rowCnt");
        let ordered = |tr: usize| {
            let column = |&tc: &usize| num(child_attr(doc, tc, "cellAddr", "colAddr"));
            let columns: Vec<Option<u32>> = doc.el(tr).children.iter().map(column).collect();
            doc.el(tr).end.is_some() && columns.windows(2).all(|c| c[0] < c[1])
        };
        (count.and_then(|v| v.parse::<usize>().ok()) != Some(rows.len())
            || !rows.into_iter().all(ordered))
        .then(|| "table_geometry_unsupported".into())
    }

    /// Source preconditions for `paragraph.insert`/`paragraph.delete` (0.4), shared
    /// with the editor gate. Position-, count- and content-dependent refusals are
    /// per-request and not enumerated here (design §5, §9).
    pub fn paragraph_command_block_reason(&self, command: &str, n: &Node) -> Option<String> {
        let scope = self.paragraph_scope_block_reason(n);
        match command {
            "paragraph.insert" => scope.or_else(|| self.paragraph_template_block_reason(n)),
            "paragraph.delete" => scope
                .or_else(|| self.paragraph_delete_content_block_reason(n))
                .or_else(|| {
                    // Deleting this paragraph must leave at least one paragraph
                    // in its container; count-dependent refusals are decided
                    // per request.
                    (self.container_paragraphs(n) <= 1)
                        .then(|| "paragraph_would_empty_container".into())
                }),
            _ => None,
        }
    }

    /// Container rule (design §5.1): the section root or a table cell's subList.
    pub fn paragraph_scope_block_reason(&self, n: &Node) -> Option<String> {
        let doc = self.doc_of(n);
        if !is_hp(doc.el(n.el).ns.as_deref()) || doc.el(n.el).local != "p" {
            return Some("paragraph_scope_unsupported".into());
        }
        let parent = doc.el(n.el).parent?;
        let container_ok = if parent == doc.root() {
            true
        } else {
            is_hp(doc.el(parent).ns.as_deref())
                && doc.el(parent).local == "subList"
                && doc
                    .el(parent)
                    .parent
                    .is_some_and(|t| is_hp(doc.el(t).ns.as_deref()) && doc.el(t).local == "tc")
        };
        (!container_ok).then(|| "paragraph_scope_unsupported".into())
    }

    /// `paragraph.insert` template rule (design §5.2): the target paragraph must
    /// have a first `hp:run` carrying `charPrIDRef` to clone.
    pub fn paragraph_template_block_reason(&self, n: &Node) -> Option<String> {
        let doc = self.doc_of(n);
        let has_template = doc
            .el(n.el)
            .children
            .iter()
            .copied()
            .filter(|&c| is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "run")
            .any(|r| doc.el(r).attr("charPrIDRef").is_some());
        (!has_template).then(|| "paragraph_template_unsupported".into())
    }

    /// Source preconditions for `table.insert`/`image.insert`/`equation.insert`
    /// (object creation), shared with the editor gate. A paragraph target is
    /// the anchor of a new carrier paragraph: a section paragraph for every
    /// command, or a paragraph of a table cell for a picture or an equation.
    /// The carrier clones the target's first `hp:run`, which must therefore
    /// have a `charPrIDRef`. A cell target means `position: "into"`.
    /// Position-, size- and content-dependent refusals are per-request.
    pub fn object_insert_block_reason(&self, command: &str, n: &Node) -> Option<String> {
        let doc = self.doc_of(n);
        let outside = || Some("object_scope_unsupported".to_string());
        let is = |i: usize, name: &str| is_hp(doc.el(i).ns.as_deref()) && doc.el(i).local == name;
        let in_cell = CELL_OBJECT_COMMANDS.contains(&command);
        // Same order as discovery, so both name the same reason.
        if in_cell && doc.el(n.el).parent != Some(doc.root()) {
            if let Some(reason) = self.verification_block_reason(n) {
                return Some(reason);
            }
        }
        if n.kind == Kind::Cell {
            if !in_cell {
                return outside();
            }
            return self.cell_object_block_reason(n.el, doc).or_else(|| {
                match self.empty_cell_paragraph(n) {
                    None => Some("cell_single_empty_paragraph_required".into()),
                    Some(p) => self.reused_paragraph_block_reason(p),
                }
            });
        }
        if !is(n.el, "p") {
            return outside();
        }
        let parent = doc.el(n.el).parent;
        if parent != Some(doc.root()) {
            let cell = parent
                .filter(|&p| is(p, "subList"))
                .and_then(|p| doc.el(p).parent)
                .filter(|&c| is(c, "tc"));
            let Some(cell) = cell.filter(|_| in_cell) else {
                return outside();
            };
            if let Some(reason) = self.cell_object_block_reason(cell, doc) {
                return Some(reason);
            }
        }
        self.carrier_template_block_reason(n)
    }

    /// The new carrier paragraph clones the start tag of the target's first
    /// `hp:run`, so that very run must carry `charPrIDRef`. This is stricter
    /// than [`Self::paragraph_template_block_reason`]: `paragraph.insert` can
    /// take the character shape from `formatFrom` instead.
    fn carrier_template_block_reason(&self, n: &Node) -> Option<String> {
        let doc = self.doc_of(n);
        let first = doc
            .el(n.el)
            .children
            .iter()
            .find(|&&c| is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "run");
        first
            .is_none_or(|&r| doc.el(r).attr("charPrIDRef").is_none())
            .then(|| "paragraph_template_unsupported".into())
    }

    /// Why the empty paragraph `p` of a cell cannot take an object. It is
    /// edited itself, so its own lock applies as it does for `cell.setText`.
    /// Dropping a layout cache that precedes the first run would move the new
    /// object, so that order (absent from the corpus) is refused.
    fn reused_paragraph_block_reason(&self, p: &Node) -> Option<String> {
        if let Err(e) = self.check_editable(p) {
            return Some(e.reason().unwrap_or("not_editable").into());
        }
        let doc = self.doc_of(p);
        let first = doc.el(p.el).children.first();
        if first.is_some_and(|&c| doc.el(c).local == "linesegarray") {
            return Some("cell_layout_cache_before_run".into());
        }
        self.paragraph_template_block_reason(p)
    }

    /// Why no object may go anywhere inside cell element `tc`. Nested tables
    /// follow `cell.setText`; a table held by a header, footer, note or
    /// text box is outside the body like the paragraphs around it.
    fn cell_object_block_reason(&self, tc: usize, doc: &hae_xml::XmlDoc) -> Option<String> {
        let is = |i: usize, name: &str| is_hp(doc.el(i).ns.as_deref()) && doc.el(i).local == name;
        if doc.ancestors(tc).any(|i| is(i, "tc")) {
            return Some("nested_cell".into());
        }
        let carrier = doc.ancestors(tc).find(|&i| is(i, "p"));
        if carrier.is_none_or(|p| doc.el(p).parent != Some(doc.root())) {
            return Some("object_scope_unsupported".into());
        }
        doc.descendants(tc)
            .any(|i| is(i, "tbl"))
            .then(|| "nested_table".into())
    }

    /// The paragraph an object placed `into` cell `n` goes to: the only child
    /// of the only `subList`, showing nothing but empty runs.
    pub fn empty_cell_paragraph(&self, n: &Node) -> Option<&Node> {
        let doc = self.doc_of(n);
        let is = |i: usize, name: &str| is_hp(doc.el(i).ns.as_deref()) && doc.el(i).local == name;
        let mut lists = doc
            .el(n.el)
            .children
            .iter()
            .copied()
            .filter(|&c| is(c, "subList"));
        let list = lists.next().filter(|_| lists.next().is_none())?;
        let &[para] = doc.el(list).children.as_slice() else {
            return None;
        };
        let blank = |i: usize| {
            doc.el(i).items.iter().all(|item| match item {
                Item::Element(_) => true,
                Item::Text { text, .. } => text.chars().all(char::is_whitespace),
                _ => false,
            })
        };
        let empty = is(para, "p")
            && blank(para)
            && doc.el(para).children.iter().all(|&c| {
                is(c, "linesegarray")
                    || is(c, "run")
                        && blank(c)
                        && doc
                            .el(c)
                            .children
                            .iter()
                            .all(|&t| is(t, "t") && doc.el(t).items.is_empty())
            });
        if !empty {
            return None;
        }
        self.nodes
            .iter()
            .find(|m| m.entry == n.entry && m.el == para)
    }

    /// Source preconditions for `table.delete`: the table's carrier paragraph
    /// must be a top-level section paragraph. A table nested inside a cell is
    /// refused because its removal path cannot be mapped safely.
    pub fn object_delete_block_reason(&self, command: &str, n: &Node) -> Option<String> {
        if command != "table.delete" {
            return None;
        }
        let doc = self.doc_of(n);
        if !is_hp(doc.el(n.el).ns.as_deref()) || doc.el(n.el).local != "tbl" {
            return Some("object_delete_scope_unsupported".into());
        }
        let Some(carrier) = doc
            .ancestors(n.el)
            .find(|&i| is_hp(doc.el(i).ns.as_deref()) && doc.el(i).local == "p")
        else {
            return Some("object_delete_scope_unsupported".into());
        };
        if doc.el(carrier).parent != Some(doc.root()) {
            return Some("object_delete_nested_unsupported".into());
        }
        None
    }

    /// Content rule for `paragraph.delete` (design §5.3): text carriers and
    /// line-breaking decor only. Tables and everything else are refused.
    /// Returns the reason and the offending element name for diagnostics.
    pub fn paragraph_delete_content_violation(
        &self,
        n: &Node,
    ) -> Option<(&'static str, Option<String>)> {
        let doc = self.doc_of(n);
        for i in std::iter::once(n.el).chain(doc.descendants(n.el)) {
            let e = doc.el(i);
            if !is_hp(e.ns.as_deref()) {
                return Some(("paragraph_content_unsupported", Some(e.qname.clone())));
            }
            if e.local == "tbl" {
                return Some(("paragraph_holds_table", Some(e.qname.clone())));
            }
            if !DELETABLE_PARAGRAPH.contains(&e.local.as_str()) {
                return Some(("paragraph_content_unsupported", Some(e.qname.clone())));
            }
        }
        None
    }

    /// Content rule as a bare reason (used by capability discovery).
    pub fn paragraph_delete_content_block_reason(&self, n: &Node) -> Option<String> {
        self.paragraph_delete_content_violation(n)
            .map(|(reason, _)| reason.to_string())
    }

    /// Content rule for `cell.setText` paragraph-count resize. It is stricter
    /// than the deletion rule: native `hp:tab`/`hp:lineBreak` controls and any
    /// other source markup that the rebuild cannot preserve are refused
    /// before mutation. The walk uses only the target element's subtree.
    pub fn paragraph_resize_content_violation(
        &self,
        n: &Node,
    ) -> Option<(&'static str, Option<String>)> {
        resize_paragraph_violation(self.doc_of(n), n.el)
    }

    /// Source eligibility for the opt-in `cell.setText` resize path. It is the
    /// same predicate the command uses, so capability discovery cannot
    /// advertise a shape the command would refuse. The walk is bounded by the
    /// target cell subtree and does not scan the document node list per
    /// paragraph.
    pub fn cell_resize_source_violation(&self, n: &Node) -> Option<(&'static str, Option<String>)> {
        let doc = self.doc_of(n);
        if doc
            .ancestors(n.el)
            .any(|a| is_hp(doc.el(a).ns.as_deref()) && doc.el(a).local == "tc")
        {
            return Some(("nested_cell", None));
        }
        if let Some(reason) = self.command_verification_block_reason("cell.setText", n) {
            return Some((
                match reason.as_str() {
                    "verify_invalid_references" => "verify_invalid_references",
                    "verify_opaque_reference" => "verify_opaque_reference",
                    _ => "verify_no_top_level_paragraph",
                },
                None,
            ));
        }
        if !doc
            .ancestors(n.el)
            .any(|a| is_hp(doc.el(a).ns.as_deref()) && doc.el(a).local == "tbl")
        {
            return Some((
                "cell_paragraph_resize_unsupported",
                Some("cell has no enclosing table".into()),
            ));
        }
        let sublists: Vec<usize> = doc
            .el(n.el)
            .children
            .iter()
            .copied()
            .filter(|&c| is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "subList")
            .collect();
        if sublists.len() != 1 {
            return Some((
                "cell_paragraph_resize_unsupported",
                Some(format!("sublists={}", sublists.len())),
            ));
        }
        let sublist = sublists[0];
        for item in &doc.el(sublist).items {
            match item {
                Item::Element(i) if is_hp(doc.el(*i).ns.as_deref()) && doc.el(*i).local == "p" => {}
                Item::Element(_) => {
                    return Some((
                        "cell_paragraph_resize_unsupported",
                        Some("non-paragraph subList child".into()),
                    ))
                }
                Item::Text { text, .. } if text.chars().all(char::is_whitespace) => {}
                Item::CData { .. } => return Some(("paragraph_cdata", Some("#cdata".into()))),
                Item::Comment(_) => {
                    return Some(("paragraph_markup_unsupported", Some("#comment".into())))
                }
                Item::Pi(_) => return Some(("paragraph_markup_unsupported", Some("#pi".into()))),
                Item::Text { .. } => {
                    return Some(("paragraph_markup_unsupported", Some("#text".into())))
                }
                Item::Ref { .. } => {
                    return Some(("paragraph_markup_unsupported", Some("#ref".into())))
                }
            }
        }
        if doc
            .descendants(n.el)
            .any(|i| is_hp(doc.el(i).ns.as_deref()) && doc.el(i).local == "tbl")
        {
            return Some(("nested_table", None));
        }
        let children = crate::structural_children(doc, sublist);
        if children.is_empty() {
            return Some(("cell_paragraph_empty", None));
        }
        for &el in &children {
            if !is_hp(doc.el(el).ns.as_deref()) || doc.el(el).local != "p" {
                return Some((
                    "cell_paragraph_resize_unsupported",
                    Some(doc.el(el).qname.clone()),
                ));
            }
            if let Some(v) = resize_paragraph_violation(doc, el) {
                return Some(v);
            }
        }
        let paragraph_elements = doc
            .descendants(n.el)
            .filter(|&i| is_hp(doc.el(i).ns.as_deref()) && doc.el(i).local == "p")
            .count();
        if paragraph_elements != children.len() {
            return Some((
                "paragraph_outside_sublist",
                Some(format!("{paragraph_elements} vs {}", children.len())),
            ));
        }
        None
    }

    /// Capability predicate for the opt-in resize path: a body-section cell
    /// whose exact source shape passes the same eligibility rule as the
    /// command.
    fn cell_paragraph_resize_supported(&self, n: &Node) -> bool {
        if !self.info.sections.iter().any(|s| s == &n.entry) {
            return false;
        }
        self.cell_resize_source_violation(n).is_none()
    }

    /// Number of `hp:p` children of a paragraph's container.
    pub fn container_paragraphs(&self, n: &Node) -> usize {
        let doc = self.doc_of(n);
        let Some(parent) = doc.el(n.el).parent else {
            return 0;
        };
        doc.el(parent)
            .children
            .iter()
            .filter(|&&c| is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "p")
            .count()
    }

    /// Every node of `kind` below `n`, in document order.
    pub fn children_deep(&self, n: &Node, kind: Kind) -> Vec<&Node> {
        self.descendants(&n.id).filter(|m| m.kind == kind).collect()
    }

    pub fn outline(&self, n: &Node) -> Outline {
        self.outlines().outline(n)
    }

    fn outline_with(&self, n: &Node, tables: &Outlines) -> Outline {
        let doc = self.doc_of(n);
        let el = doc.el(n.el);
        let preview = match n.kind {
            Kind::Paragraph | Kind::Cell => {
                let t = self.node_text(n);
                Some(t.graphemes(true).take(PREVIEW_GRAPHEMES).collect())
            }
            _ => None,
        };
        let (rows, cols) = if n.kind == Kind::Table {
            (
                num(el.attr_value("rowCnt").map(str::to_string)),
                num(el.attr_value("colCnt").map(str::to_string)),
            )
        } else {
            (None, None)
        };
        let size = if n.kind == Kind::Cell {
            num(child_attr(doc, n.el, "cellSz", "width"))
                .zip(num(child_attr(doc, n.el, "cellSz", "height")))
                .map(|(w, h)| (i64::from(w), i64::from(h)))
        } else if n.kind == Kind::Picture || n.kind == Kind::Table {
            let w = child_attr(
                doc,
                n.el,
                if n.kind == Kind::Picture {
                    "curSz"
                } else {
                    "sz"
                },
                "width",
            );
            let h = child_attr(
                doc,
                n.el,
                if n.kind == Kind::Picture {
                    "curSz"
                } else {
                    "sz"
                },
                "height",
            );
            match (
                w.and_then(|v| v.parse().ok()),
                h.and_then(|v| v.parse().ok()),
            ) {
                (Some(w), Some(h)) => Some((w, h)),
                _ => None,
            }
        } else {
            None
        };
        let spans = self.paragraph_text_spans(n);
        let edits = self.edits(n, &spans, tables);
        let block = self.edits_block_reason(n, &edits);
        Outline {
            node_id: n.id.clone(),
            kind: n.kind,
            parent: n.parent.clone(),
            section: n.section,
            text_preview: preview,
            rows,
            cols,
            cell: self.cell_addr(n),
            size,
            media: if n.kind == Kind::Picture {
                self.picture_media(n).map(|x| x.1)
            } else {
                None
            },
            editable: edits.values().any(|e| e.available),
            edits,
            text_spans: (n.kind == Kind::Paragraph).then_some(spans.text_spans),
            text_spans_truncated: (n.kind == Kind::Paragraph).then_some(spans.text_spans_truncated),
            child_paragraphs_editable: (n.kind == Kind::Cell).then(|| {
                self.children_deep(n, Kind::Paragraph).iter().any(|p| {
                    self.check_editable(p).is_ok()
                        && self
                            .text_replace_reason(p, &self.paragraph_text_spans(p))
                            .is_none()
                })
            }),
            not_editable_reason: block,
        }
    }

    /// Paged outline (cursor = index into node order).
    ///
    /// A cursor past the end is clamped instead of added to, so an
    /// out-of-range index cannot wrap the offset back to the start of the
    /// document and trap a client in a pagination loop.
    pub fn inspect(&self, cursor: usize, limit: usize) -> (Vec<Outline>, Option<usize>) {
        let start = cursor.min(self.nodes.len());
        let end = start.saturating_add(limit).min(self.nodes.len());
        let items = self.nodes[start..end]
            .iter()
            .map(|n| self.outline(n))
            .collect();
        (items, (end < self.nodes.len()).then_some(end))
    }

    pub fn query(&self, q: &Query) -> Result<QueryResult> {
        let (nodes, unaligned_matches) = self.query_nodes(q)?;
        let outlines = self.outlines();
        Ok(QueryResult {
            matches: nodes.into_iter().map(|n| outlines.outline(n)).collect(),
            unaligned_matches,
        })
    }

    /// The nodes `query` matches, in document order, and the number of matches
    /// dropped as unaligned. Outlines are left to the caller, who may page.
    pub fn query_nodes(&self, q: &Query) -> Result<(Vec<&Node>, usize)> {
        if q.text_contains.is_some()
            && q.kind
                .is_some_and(|k| !matches!(k, Kind::Paragraph | Kind::Cell))
        {
            return Err(EngineError::new(
                Code::InvalidRequest,
                Stage::Request,
                "textContains matches paragraphs and cells only",
            ));
        }
        if let Some(a) = &q.ancestor {
            self.require(a, None)?;
        }
        // Each paragraph counts for its innermost cell only: text of a nested
        // table must not make the outer cell look like the edit target.
        let mut cell_hits: BTreeMap<(&str, usize), (bool, usize)> = BTreeMap::new();
        if let (Some(needle), Some(Kind::Cell)) = (&q.text_contains, q.kind) {
            for p in self.nodes.iter().filter(|p| p.kind == Kind::Paragraph) {
                let xml = self.doc_of(p);
                let Some(cell) = xml.ancestors(p.el).find(|&i| {
                    let e = xml.el(i);
                    is_hp(e.ns.as_deref()) && e.local == "tc"
                }) else {
                    continue;
                };
                let (found, un) = self.para_text(p)?.find_all(needle);
                let entry = cell_hits.entry((p.entry.as_str(), cell)).or_default();
                entry.0 |= !found.is_empty();
                entry.1 += un;
            }
        }
        if let Some(t) = &q.table {
            self.require(t, Some(Kind::Table))?;
            let (row, col) = match (q.row, q.col) {
                (Some(r), Some(c)) => (r, c),
                _ => {
                    return Err(EngineError::new(
                        Code::InvalidRequest,
                        Stage::Request,
                        "table lookup needs row and col",
                    ));
                }
            };
            let matches = self
                .nodes
                .iter()
                .filter(|m| m.kind == Kind::Cell && self.is_descendant(m, t))
                .filter(|m| {
                    // Nearest table ancestor must be `t` (skip cells of nested tables).
                    let mut cur = m.parent.clone();
                    while let Some(p) = cur {
                        let pn = self.node(&p).unwrap();
                        if pn.kind == Kind::Table {
                            return p == *t;
                        }
                        cur = pn.parent.clone();
                    }
                    false
                })
                .filter(|m| {
                    self.cell_addr(m).is_some_and(|a| {
                        row >= a.row
                            && row < a.row + a.row_span
                            && col >= a.col
                            && col < a.col + a.col_span
                    })
                })
                .collect();
            return Ok((matches, 0));
        }
        let mut unaligned = 0;
        let mut matches = Vec::new();
        for n in &self.nodes {
            if q.kind.is_some_and(|k| k != n.kind) {
                continue;
            }
            if let Some(a) = &q.ancestor {
                if !self.is_descendant(n, a) {
                    continue;
                }
            }
            if let Some(needle) = &q.text_contains {
                // A cell is only searched when asked for by kind, so a
                // kind-less query keeps returning paragraphs alone.
                let (hit, un) = match n.kind {
                    Kind::Paragraph => {
                        let (found, un) = self.para_text(n)?.find_all(needle);
                        (!found.is_empty(), un)
                    }
                    Kind::Cell if q.kind == Some(Kind::Cell) => cell_hits
                        .get(&(n.entry.as_str(), n.el))
                        .copied()
                        .unwrap_or_default(),
                    _ => continue,
                };
                unaligned += un;
                if !hit {
                    continue;
                }
            }
            matches.push(n);
        }
        Ok((matches, unaligned))
    }

    pub fn stats(&self, revision: u64, scope: Option<&str>) -> Result<DocumentStatsResult> {
        let scope_id = if let Some(target) = scope {
            let n = self.require(target, None)?;
            if !matches!(
                n.kind,
                Kind::Section | Kind::Table | Kind::Cell | Kind::Paragraph
            ) {
                return Err(EngineError::new(
                    Code::InvalidRequest,
                    Stage::Query,
                    format!(
                        "scope must be section, table, cell, or paragraph, found {:?}",
                        n.kind
                    ),
                ));
            }
            Some(target.to_string())
        } else {
            None
        };
        let in_scope = |m: &Node| {
            if let Some(target) = scope {
                m.id == target || self.is_descendant(m, target)
            } else {
                true
            }
        };

        let mut sections = 0;
        let mut top_level_paragraphs = 0;
        let mut paragraphs = 0;
        let mut tables = 0;
        let mut cells = 0;
        let mut pictures = 0;
        let mut equations = 0;
        let mut total_nodes = 0;
        let mut total_chars = 0;
        let mut scope_paras = Vec::new();

        for n in &self.nodes {
            if !in_scope(n) {
                continue;
            }
            total_nodes += 1;
            match n.kind {
                Kind::Section => sections += 1,
                Kind::Paragraph => {
                    paragraphs += 1;
                    if let Some(parent_id) = &n.parent {
                        if self
                            .node(parent_id)
                            .map(|p| p.kind == Kind::Section)
                            .unwrap_or(false)
                        {
                            top_level_paragraphs += 1;
                        }
                    }
                    if let Ok(pt) = self.para_text(n) {
                        total_chars += pt.grapheme_len();
                    }
                    scope_paras.push(n);
                }
                Kind::Table => tables += 1,
                Kind::Cell => cells += 1,
                Kind::Picture => pictures += 1,
                Kind::Equation => equations += 1,
                Kind::Opaque => {}
            }
        }

        let mut fields = 0;
        let mut footnotes = 0;
        let mut endnotes = 0;
        let mut memos = 0;

        for p in scope_paras {
            let doc = self.doc_of(p);
            scan_para_controls(
                doc,
                p.el,
                true,
                &mut fields,
                &mut footnotes,
                &mut endnotes,
                &mut memos,
            );
        }

        Ok(DocumentStatsResult {
            document_id: self.document_id.clone(),
            revision,
            scope: scope_id,
            sections,
            top_level_paragraphs,
            paragraphs,
            tables,
            cells,
            pictures,
            equations,
            fields,
            footnotes,
            endnotes,
            notes: footnotes + endnotes,
            memos,
            total_chars,
            total_nodes,
        })
    }

    pub fn section_list(
        &self,
        revision: u64,
        limit: Option<usize>,
        cursor: Option<&str>,
    ) -> Result<SectionListResult> {
        let mut sections = Vec::new();

        for (si, s_entry) in self.info.sections.iter().enumerate() {
            let doc = &self.xml[s_entry];
            let sec_node = self
                .nodes
                .iter()
                .find(|n| n.entry == *s_entry && n.kind == Kind::Section);
            let node_id = sec_node.map(|n| n.id.clone()).unwrap_or_default();

            let section_paras: Vec<&Node> = self
                .nodes
                .iter()
                .filter(|n| n.section == si && n.kind == Kind::Paragraph)
                .collect();
            let paragraphs = section_paras.len();
            let top_level_paragraphs = section_paras
                .iter()
                .filter(|n| {
                    n.parent
                        .as_ref()
                        .and_then(|p| self.node(p))
                        .map(|pn| pn.kind == Kind::Section)
                        .unwrap_or(false)
                })
                .count();

            let sec_pr_el = doc
                .iter()
                .find_map(|(i, el)| (is_hp(el.ns.as_deref()) && el.local == "secPr").then_some(i));

            let page = if let Some(spi) = sec_pr_el {
                let page_pr_el = doc
                    .el(spi)
                    .children
                    .iter()
                    .copied()
                    .find(|&c| is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "pagePr");

                if let Some(ppi) = page_pr_el {
                    let pel = doc.el(ppi);
                    let raw_orientation = pel.attr_value("landscape").map(str::to_string);
                    let orientation = match raw_orientation.as_deref() {
                        Some(s) if s.eq_ignore_ascii_case("WIDELY") => Some("portrait".to_string()),
                        Some(s) if s.eq_ignore_ascii_case("NARROWLY") => {
                            Some("landscape".to_string())
                        }
                        Some(s) if s.eq_ignore_ascii_case("PORTRAIT") => {
                            Some("portrait".to_string())
                        }
                        Some(s) if s.eq_ignore_ascii_case("LANDSCAPE") => {
                            Some("landscape".to_string())
                        }
                        _ => None,
                    };
                    let width = pel.attr_value("width").and_then(|v| v.parse().ok());
                    let height = pel.attr_value("height").and_then(|v| v.parse().ok());

                    let margin_el =
                        pel.children.iter().copied().find(|&c| {
                            is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "margin"
                        });
                    let margin = margin_el.map(|mi| {
                        let mel = doc.el(mi);
                        PageMargin {
                            left: mel.attr_value("left").and_then(|v| v.parse().ok()),
                            right: mel.attr_value("right").and_then(|v| v.parse().ok()),
                            top: mel.attr_value("top").and_then(|v| v.parse().ok()),
                            bottom: mel.attr_value("bottom").and_then(|v| v.parse().ok()),
                            header: mel.attr_value("header").and_then(|v| v.parse().ok()),
                            footer: mel.attr_value("footer").and_then(|v| v.parse().ok()),
                            gutter: mel.attr_value("gutter").and_then(|v| v.parse().ok()),
                        }
                    });

                    let start_num_el =
                        doc.el(spi).children.iter().copied().find(|&c| {
                            is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "startNum"
                        });
                    let page_starts_on = start_num_el
                        .and_then(|sni| doc.el(sni).attr_value("pageStartsOn").map(str::to_string));
                    let start_page_number = start_num_el.and_then(|sni| {
                        doc.el(sni).attr_value("page").and_then(|v| v.parse().ok())
                    });

                    PageSettings {
                        source: "explicit".to_string(),
                        orientation,
                        raw_orientation,
                        width,
                        height,
                        margin,
                        page_starts_on,
                        start_page_number,
                    }
                } else {
                    PageSettings {
                        source: "unspecified".to_string(),
                        orientation: None,
                        raw_orientation: None,
                        width: None,
                        height: None,
                        margin: None,
                        page_starts_on: None,
                        start_page_number: None,
                    }
                }
            } else {
                PageSettings {
                    source: "unspecified".to_string(),
                    orientation: None,
                    raw_orientation: None,
                    width: None,
                    height: None,
                    margin: None,
                    page_starts_on: None,
                    start_page_number: None,
                }
            };

            let col_pr_el = doc
                .iter()
                .find_map(|(i, el)| (is_hp(el.ns.as_deref()) && el.local == "colPr").then_some(i));

            let column = if let Some(cpi) = col_pr_el {
                let cel = doc.el(cpi);
                ColumnSettings {
                    source: "explicit".to_string(),
                    col_count: cel.attr_value("colCount").and_then(|v| v.parse().ok()),
                    col_type: cel.attr_value("type").map(str::to_string),
                    layout: cel.attr_value("layout").map(str::to_string),
                    same_size: cel.attr_value("sameSz").map(|v| v == "1"),
                    same_gap: cel.attr_value("sameGap").and_then(|v| v.parse().ok()),
                }
            } else {
                ColumnSettings {
                    source: "unspecified".to_string(),
                    col_count: None,
                    col_type: None,
                    layout: None,
                    same_size: None,
                    same_gap: None,
                }
            };

            sections.push(SectionInfo {
                section: si,
                node_id,
                paragraphs,
                top_level_paragraphs,
                page,
                column,
            });
        }

        let total = sections.len();
        let offset = if let Some(c) = cursor {
            let Some((rev_s, idx_s)) = c.split_once(':') else {
                return Err(EngineError::new(
                    Code::InvalidRequest,
                    Stage::Query,
                    "invalid section cursor format",
                ));
            };
            let cursor_rev: u64 = rev_s.parse().map_err(|_| {
                EngineError::new(Code::InvalidRequest, Stage::Query, "invalid cursor rev")
            })?;
            if cursor_rev != revision {
                return Err(EngineError::new(
                    Code::VersionConflict,
                    Stage::Query,
                    format!(
                        "section cursor belongs to revision {cursor_rev}, current is {revision}"
                    ),
                ));
            }
            idx_s.parse::<usize>().map_err(|_| {
                EngineError::new(Code::InvalidRequest, Stage::Query, "invalid cursor index")
            })?
        } else {
            0
        };

        let limit_val = limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, 1000);
        let start = offset.min(total);
        let end = start.saturating_add(limit_val).min(total);
        let page_items = sections[start..end].to_vec();
        let next_cursor = if end < total {
            Some(format!("{revision}:{end}"))
        } else {
            None
        };

        Ok(SectionListResult {
            document_id: self.document_id.clone(),
            revision,
            sections: page_items,
            next_cursor,
            total,
        })
    }

    pub fn note_list(
        &self,
        revision: u64,
        filter_kind: Option<&str>,
        limit: Option<usize>,
        cursor: Option<&str>,
    ) -> Result<NoteListResult> {
        // An unknown kind is refused; an empty list would read as "no notes".
        if let Some(kind) = filter_kind {
            if !["footnote", "endnote"]
                .iter()
                .any(|k| k.eq_ignore_ascii_case(kind))
            {
                return Err(EngineError::new(
                    Code::InvalidRequest,
                    Stage::Query,
                    format!("unknown note kind: {kind}; use footnote or endnote"),
                ));
            }
        }
        let mut notes = Vec::new();

        for s_entry in &self.info.sections {
            let doc = &self.xml[s_entry];
            for (i, el) in doc.iter() {
                if !is_hp(el.ns.as_deref()) {
                    continue;
                }
                let kind_str = match el.local.as_str() {
                    "footNote" => "footnote",
                    "endNote" => "endnote",
                    _ => continue,
                };

                if let Some(fk) = filter_kind {
                    if !fk.eq_ignore_ascii_case(kind_str) {
                        continue;
                    }
                }

                let raw_number = el.attr_value("number").map(str::to_string);
                let number = raw_number.as_deref().and_then(|v| v.parse().ok());

                let reference_paragraph_node_id = doc
                    .ancestors(i)
                    .find(|&a| is_hp(doc.el(a).ns.as_deref()) && doc.el(a).local == "p")
                    .and_then(|pa| {
                        self.nodes
                            .iter()
                            .find(|n| n.entry == *s_entry && n.el == pa)
                    })
                    .map(|n| n.id.clone());

                let sub_list_el = el
                    .children
                    .iter()
                    .copied()
                    .find(|&c| is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "subList");

                let mut note_paras = Vec::new();
                if let Some(sli) = sub_list_el {
                    for &c in &doc.el(sli).children {
                        if is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "p" {
                            if let Some(pn) =
                                self.nodes.iter().find(|n| n.entry == *s_entry && n.el == c)
                            {
                                note_paras.push(pn);
                            }
                        }
                    }
                }

                let paragraph_node_id = note_paras
                    .first()
                    .map(|pn| pn.id.clone())
                    .unwrap_or_default();
                let text = if !note_paras.is_empty() {
                    note_paras
                        .iter()
                        .map(|pn| self.note_paragraph_text(pn))
                        .collect::<Vec<_>>()
                        .join("\n")
                } else {
                    doc.descendants(i)
                        .filter_map(|d| {
                            let del = doc.el(d);
                            (is_hp(del.ns.as_deref()) && del.local == "t")
                                .then(|| doc.direct_text(d))
                        })
                        .collect::<Vec<_>>()
                        .join("")
                };

                notes.push(NoteItem {
                    kind: kind_str.to_string(),
                    number,
                    raw_number,
                    paragraph_node_id,
                    text,
                    reference_paragraph_node_id,
                });
            }
        }

        let total = notes.len();
        let offset = if let Some(c) = cursor {
            let Some((rev_s, idx_s)) = c.split_once(':') else {
                return Err(EngineError::new(
                    Code::InvalidRequest,
                    Stage::Query,
                    "invalid note cursor format",
                ));
            };
            let cursor_rev: u64 = rev_s.parse().map_err(|_| {
                EngineError::new(Code::InvalidRequest, Stage::Query, "invalid cursor rev")
            })?;
            if cursor_rev != revision {
                return Err(EngineError::new(
                    Code::VersionConflict,
                    Stage::Query,
                    format!("note cursor belongs to revision {cursor_rev}, current is {revision}"),
                ));
            }
            idx_s.parse::<usize>().map_err(|_| {
                EngineError::new(Code::InvalidRequest, Stage::Query, "invalid cursor index")
            })?
        } else {
            0
        };

        let limit_val = limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, 1000);
        let start = offset.min(total);
        let end = start.saturating_add(limit_val).min(total);
        let page_items = notes[start..end].to_vec();
        let next_cursor = if end < total {
            Some(format!("{revision}:{end}"))
        } else {
            None
        };

        Ok(NoteListResult {
            document_id: self.document_id.clone(),
            revision,
            notes: page_items,
            next_cursor,
            total,
        })
    }
}
