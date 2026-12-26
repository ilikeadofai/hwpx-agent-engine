//! Native rectangular table object generation for `table.insert`.
//!
//! This module owns object XML only. [`build`] returns the bytes of exactly
//! one `<hp:tbl>` element: no carrier paragraph or run, no XML declaration, no
//! splice plan and no node remap. The caller keeps the source bytes, chooses
//! the insertion point, adds the carrier `hp:p`/`hp:run`, records the declared
//! node change and invalidates layout caches.
//!
//! The element/attribute order and the defaults follow public HWPX samples and
//! the MIT-licensed `hwpx-workbench` reference (`vendor/hwpx_utils.py::table_xml`,
//! `build.py::Builder.table`). No template is copied verbatim: this module
//! writes a native table from scratch and never synthesizes a style, character
//! shape, paragraph shape or borderFill. Every reference it emits must already
//! exist in the source header.
//!
//! Contract and remaining uncertainty: `docs/decisions/new-node-table-notes.md`.

use crate::style_resources::{Allocator, HeaderPlan};
use crate::{Alignment, ResourceChange};
use hae_diag::{Code, EngineError, Result, Stage};
use hae_package::{PackageState, NS_HH, NS_HP, NS_HP10};
use hae_xml::{escape_text, is_xml_char, XmlDoc};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt::Write as _};

/// HWPUNIT value bound for explicit `width`/`rowHeight` requests.
const MAX_HWPUNIT: u32 = 1_000_000;
/// Bound on rows × columns, checked before any cell-sized allocation.
const MAX_CELLS: u64 = 1024;

fn is_false(value: &bool) -> bool {
    !*value
}

/// Optional table styling. Every field is absent by default, so an omitted
/// `style` produces the exact legacy `table.insert` bytes. `headerRows` is a
/// style-row count only: it never sets `repeatHeader`, `hp:tc/@header` or any
/// page-repeat behavior. See `docs/decisions/table-style-resources-2026-11-08.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableStyle {
    /// Number of leading rows that receive header styling. `0` is a no-op;
    /// a value greater than `rows` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_rows: Option<u32>,
    /// Explicit bold request for the header rows. Requires `headerRows > 0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_bold: Option<bool>,
    /// Solid header shading (`#RRGGBB` or `none`). Requires `headerRows > 0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_background: Option<String>,
    /// Common text height for every new cell paragraph, written to native
    /// `hh:charPr/@height` (1/100 pt, 100..=100000). No points are inferred.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_height_hwpunit: Option<u32>,
    /// Per-column paragraph alignment; the array must have exactly `columns`
    /// entries. Values are the native `hh:align/@horizontal` enum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_align: Option<Vec<Alignment>>,
    /// Vertical position of the text in every cell; omitted keeps the top position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_align: Option<crate::VerticalAlign>,
    /// Existing numeric `hh:borderFill/@id` used as the table/cell donor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_fill_id: Option<String>,
    /// Explicit opt-in for adding validated header resources. Default `false`:
    /// only byte-identical existing resources may be referenced. A `false`
    /// value is omitted from serialized intents/params for legacy response
    /// compatibility.
    #[serde(default, skip_serializing_if = "is_false")]
    pub create_resources: bool,
}

impl TableStyle {
    /// True when the request names any style field at all. `createResources`
    /// alone does not change legacy bytes because no resource is needed.
    pub(crate) fn styled(&self) -> bool {
        self.header_rows.is_some()
            || self.header_bold.is_some()
            || self.header_background.is_some()
            || self.text_height_hwpunit.is_some()
            || self.column_align.is_some()
            || self.border_fill_id.is_some()
            || self.vertical_align.is_some()
    }

    pub(crate) fn validate(&self, rows: u32, columns: u32) -> Result<()> {
        if let Some(count) = self.header_rows {
            if count > rows {
                return Err(invalid(
                    "table.insert headerRows must not exceed the table row count",
                ));
            }
            if count == 0 && (self.header_bold.is_some() || self.header_background.is_some()) {
                return Err(invalid(
                    "table.insert headerBold/headerBackground requires headerRows > 0",
                ));
            }
        } else if self.header_bold.is_some() || self.header_background.is_some() {
            return Err(invalid(
                "table.insert headerBold/headerBackground requires headerRows",
            ));
        }
        if let Some(color) = &self.header_background {
            normalized_color(color)?;
        }
        if self
            .text_height_hwpunit
            .is_some_and(|h| !(100..=100_000).contains(&h))
        {
            return Err(invalid(
                "table.insert textHeightHwpunit must be in 100..=100000 (1/100 pt)",
            ));
        }
        if let Some(id) = &self.border_fill_id {
            if id.is_empty()
                || !id.bytes().all(|b| b.is_ascii_digit())
                || id.parse::<u32>().is_err()
            {
                return Err(invalid(
                    "table.insert borderFillId must be a numeric header resource id",
                ));
            }
        }
        if let Some(aligns) = &self.column_align {
            if aligns.len() as u64 != u64::from(columns) {
                return Err(invalid(
                    "table.insert columnAlign must contain exactly one value per column",
                ));
            }
        }
        Ok(())
    }
}

pub(crate) fn normalized_color(color: &str) -> Result<String> {
    if color.eq_ignore_ascii_case("none") {
        return Ok("none".into());
    }
    if color.len() != 7
        || !color.starts_with('#')
        || !color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
    {
        return Err(invalid("background must be #RRGGBB or none"));
    }
    Ok(color.to_ascii_uppercase())
}

/// The table element bytes plus an optional header splice plan. A legacy
/// request returns `None` and its bytes are exactly the pre-existing builder.
pub(crate) struct TableBuild {
    pub bytes: Vec<u8>,
    pub header: Option<HeaderPlan>,
}

impl TableBuild {
    pub(crate) fn resources(&self) -> Vec<ResourceChange> {
        self.header
            .as_ref()
            .map(|h| h.resources.clone())
            .unwrap_or_default()
    }
}

/// Element names that own a numeric shape/object id in a section document.
/// Paragraph ids are a separate space and are handled explicitly.
const SHAPES: [&str; 19] = [
    "tbl",
    "pic",
    "equation",
    "ole",
    "container",
    "chart",
    "textart",
    "shape",
    "group",
    "rect",
    "ellipse",
    "line",
    "arc",
    "polygon",
    "curve",
    "connectLine",
    "button",
    "cellzone",
    "video",
];

fn invalid(message: impl Into<String>) -> EngineError {
    EngineError::new(Code::InvalidArgument, Stage::Validate, message)
}

fn unavailable(reason: &str, message: impl Into<String>) -> EngineError {
    EngineError::new(Code::Unsupported, Stage::Validate, message).with_reason(reason)
}

/// Resolved, already validated header references. The strings are the exact
/// `id` attribute spellings found in the source header.
struct Refs {
    border_fill: String,
    char_pr: String,
    para_pr: String,
    style: String,
}

fn definitions(header: &XmlDoc, local: &str) -> Result<Vec<(String, usize)>> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (i, e) in header.iter() {
        if !e.is(NS_HH, local) {
            continue;
        }
        let id = e.attr_value("id").ok_or_else(|| {
            unavailable(
                "table_style_resource_unavailable",
                format!("hh:{local} has no id"),
            )
        })?;
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) || id.parse::<u32>().is_err() {
            return Err(unavailable(
                "table_style_resource_unavailable",
                format!("hh:{local} has a non-numeric id"),
            ));
        }
        if !seen.insert(id.to_string()) {
            return Err(unavailable(
                "table_style_resource_unavailable",
                format!("duplicate hh:{local} id {id}"),
            ));
        }
        out.push((id.to_string(), i));
    }
    Ok(out)
}

/// A borderFill is visually usable when all four cell edges are drawn. This is
/// only a preference among existing definitions; nothing is created.
fn visible_border(header: &XmlDoc, el: usize) -> bool {
    ["leftBorder", "rightBorder", "topBorder", "bottomBorder"]
        .iter()
        .all(|name| {
            header
                .el(el)
                .children
                .iter()
                .copied()
                .find(|&c| header.el(c).is(NS_HH, name))
                .and_then(|c| header.el(c).attr_value("type"))
                .is_some_and(|kind| kind != "NONE")
        })
}

fn header_name(state: &PackageState) -> Result<&str> {
    if state.get("Contents/header.xml").is_some() {
        return Ok("Contents/header.xml");
    }
    state
        .entries
        .iter()
        .map(|e| e.name.as_str())
        .find(|name| name.rsplit('/').next() == Some("header.xml"))
        .ok_or_else(|| {
            unavailable(
                "table_style_resource_unavailable",
                "package has no header.xml",
            )
        })
}

fn refs(state: &PackageState) -> Result<Refs> {
    let name = header_name(state)?;
    let payload = state.get(name).cloned().ok_or_else(|| {
        unavailable(
            "table_style_resource_unavailable",
            "header.xml payload is missing",
        )
    })?;
    let header = XmlDoc::parse(payload).map_err(|e| {
        unavailable(
            "table_style_resource_unavailable",
            format!("header.xml is not usable: {}", e.diagnostic().message),
        )
    })?;

    let borders = definitions(&header, "borderFill")?;
    let chars = definitions(&header, "charPr")?;
    let paras = definitions(&header, "paraPr")?;
    let styles: Vec<_> = definitions(&header, "style")?
        .into_iter()
        .filter(|(_, el)| header.el(*el).attr_value("type") == Some("PARA"))
        .collect();
    if borders.is_empty() || chars.is_empty() || paras.is_empty() || styles.is_empty() {
        return Err(unavailable(
            "table_style_resource_unavailable",
            "header must define at least one borderFill, charPr, paraPr and PARA style",
        ));
    }

    let border_fill = borders
        .iter()
        .find(|(_, el)| visible_border(&header, *el))
        .unwrap_or(&borders[0])
        .0
        .clone();

    let style = styles[0].0.clone();
    let style_el = header.el(styles[0].1);
    let pick = |preferred: Option<&str>, list: &[(String, usize)]| -> String {
        if let Some(p) = preferred {
            if list.iter().any(|(id, _)| id.as_str() == p) {
                return p.to_string();
            }
        }
        list[0].0.clone()
    };

    Ok(Refs {
        border_fill,
        char_pr: pick(style_el.attr_value("charPrIDRef"), &chars),
        para_pr: pick(style_el.attr_value("paraPrIDRef"), &paras),
        style,
    })
}

/// Every XML part may hold paragraph/shape ids, regardless of its filename.
fn xml_entry(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".xml")
}

fn scan_ids(doc: &XmlDoc, shapes: &mut Option<u32>, paragraphs: &mut Option<u32>) {
    for (_, e) in doc.iter() {
        if !matches!(e.ns.as_deref(), Some(NS_HP) | Some(NS_HP10)) {
            continue;
        }
        // `u32::MAX` is Hancom's "no id" value, not an id in use.
        let value = e
            .attr_value("id")
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| *v != u32::MAX);
        if e.local == "p" {
            if let Some(v) = value {
                *paragraphs = Some((*paragraphs).map_or(v, |m| m.max(v)));
            }
        } else if SHAPES.contains(&e.local.as_str()) {
            if let Some(v) = value {
                *shapes = Some((*shapes).map_or(v, |m| m.max(v)));
            }
        }
    }
}

fn bump(max: Option<u32>) -> Result<u32> {
    max.map_or(Ok(1), |v| {
        v.checked_add(1).ok_or_else(|| {
            unavailable(
                "table_insert_id_exhausted",
                "no unused numeric object or paragraph id remains",
            )
        })
    })
}

/// Numeric id allocation is document-wide and deterministic: scan the target
/// section plus every parseable `.xml` part in `state`, then use max + 1.
/// This keeps insertion from reusing an id even when the source has no table
/// and when another section or XML part has a nonstandard filename.
fn ids(state: &PackageState, xml: &XmlDoc) -> Result<(u32, u32)> {
    let mut shapes = None;
    let mut paragraphs = None;
    scan_ids(xml, &mut shapes, &mut paragraphs);
    for entry in &state.entries {
        if !xml_entry(&entry.name) {
            continue;
        }
        if let Ok(doc) = XmlDoc::parse(entry.payload.clone()) {
            scan_ids(&doc, &mut shapes, &mut paragraphs);
        }
    }
    Ok((bump(shapes)?, bump(paragraphs)?))
}

/// The namespace the generated table root uses: a prefix already declared in
/// the target paragraph's scope when one exists, or a local `xmlns:hp`
/// declaration otherwise.
struct TableNamespace {
    prefix: String,
    /// `Some(uri)` when the new `tbl` root must declare `xmlns:hp="{uri}"`
    /// because no non-empty paragraph prefix is in scope. The declaration
    /// shadows any unrelated foreign `hp` binding inside the new table only.
    local_xmlns: Option<String>,
}

/// Resolve a non-empty prefix bound to the target paragraph's own expanded
/// namespace in the target paragraph's scope. A prefix for the other HWPML
/// generation is not interchangeable: choosing it would emit a table in the
/// wrong namespace inside a mixed 2011/2016 document. `None` when the scope
/// declares no prefix for exactly `target_ns`.
fn declared_paragraph_prefix(xml: &XmlDoc, at: usize, target_ns: &str) -> Option<String> {
    let mut chain = Vec::new();
    let mut current = Some(at);
    while let Some(i) = current {
        chain.push(i);
        current = xml.el(i).parent;
    }
    let mut bindings = std::collections::BTreeMap::<String, String>::new();
    for i in chain.into_iter().rev() {
        for a in &xml.el(i).attrs {
            if let Some(prefix) = a.qname.strip_prefix("xmlns:") {
                bindings.insert(prefix.to_string(), a.value.clone());
            }
        }
    }

    let mut fallback: Option<String> = None;
    for (prefix, uri) in &bindings {
        if uri != target_ns {
            continue;
        }
        if prefix == "hp" || (target_ns == NS_HP10 && prefix == "hp10") {
            return Some(prefix.clone());
        }
        if fallback.is_none() {
            fallback = Some(prefix.clone());
        }
    }
    fallback
}

/// Choose the namespace the generated table uses. A declared prefix for the
/// anchor's exact native namespace keeps byte-for-byte output. Otherwise the
/// new root declares `xmlns:hp` locally with that same URI, never a sibling
/// generation's URI and never an unrelated first namespace in scope.
fn table_namespace(xml: &XmlDoc, paragraph: usize) -> Result<TableNamespace> {
    let uri = match xml.el(paragraph).ns.as_deref() {
        Some(NS_HP) => NS_HP,
        Some(NS_HP10) => NS_HP10,
        _ => {
            return Err(unavailable(
                "table_insert_namespace_unavailable",
                "target paragraph has no non-empty HWPX paragraph namespace",
            ))
        }
    };
    if let Some(prefix) = declared_paragraph_prefix(xml, paragraph, uri) {
        return Ok(TableNamespace {
            prefix,
            local_xmlns: None,
        });
    }
    Ok(TableNamespace {
        prefix: "hp".to_string(),
        local_xmlns: Some(uri.to_string()),
    })
}

/// Cell text follows the paragraph-insertion rule: no tabs or breaks, valid
/// XML characters only, and no other control characters.
pub(crate) fn check_text(text: &str) -> Result<()> {
    if text.contains(['\t', '\n', '\r']) {
        return Err(invalid(
            "table.insert cell text must not contain tabs or line breaks",
        ));
    }
    if let Some(c) = text.chars().find(|&c| !is_xml_char(c) || c.is_control()) {
        return Err(invalid(format!(
            "table.insert cell text contains forbidden character U+{:04X}",
            c as u32
        )));
    }
    Ok(())
}

/// Default cell margins of a new table (HWPUNIT). Hancom's own defaults apply
/// when they leave at least half of the cell for content; smaller cells get
/// none so a margin can never exceed the requested size.
fn cell_margins(narrowest: u32, row_height: u32) -> (u32, u32) {
    let fit = |margin: u32, size: u32| if size >= margin * 4 { margin } else { 0 };
    (fit(510, narrowest), fit(141, row_height))
}

/// Build one native, rectangular, non-merged table object.
///
/// `state` and `xml` are the **pre-request** package and target section.
/// `paragraph` is the element index of the target paragraph in `xml`; it is
/// used only to resolve the in-scope paragraph prefix and to keep id scanning
/// anchored to the actual insertion document. The return value is only the
/// `<hp:tbl>` bytes, never a carrier paragraph or run.
///
/// `cells` is empty for a blank grid, or exactly `rows` inner vectors of
/// exactly `columns` strings each (`cells[r][c]`). `width` is the total table
/// width; it is divided across
/// columns with the remainder going to the leftmost columns, so every column
/// receives a positive HWPUNIT width and the column widths sum exactly to
/// `width`. Every row has `row_height`, and the table height is their checked
/// sum.
#[allow(clippy::too_many_arguments)]
fn build_legacy(
    state: &PackageState,
    xml: &XmlDoc,
    paragraph: usize,
    rows: u32,
    columns: u32,
    width: u32,
    row_height: u32,
    cells: &[Vec<String>],
) -> Result<Vec<u8>> {
    if rows == 0 || columns == 0 {
        return Err(invalid("table.insert requires positive rows and columns"));
    }
    let total_cells = u64::from(rows) * u64::from(columns);
    if total_cells > MAX_CELLS {
        return Err(invalid("table.insert supports at most 1024 cells"));
    }
    if !(1..=MAX_HWPUNIT).contains(&width) {
        return Err(invalid("table.insert width must be in 1..=1000000 HWPUNIT"));
    }
    if !(1..=MAX_HWPUNIT).contains(&row_height) {
        return Err(invalid(
            "table.insert rowHeight must be in 1..=1000000 HWPUNIT",
        ));
    }
    if width < columns {
        return Err(invalid(
            "table.insert width must give every column a positive HWPUNIT width",
        ));
    }
    if paragraph >= xml.elements().len() {
        return Err(invalid(
            "table.insert target paragraph is outside the section document",
        ));
    }
    let target = xml.el(paragraph);
    if target.local != "p" || !matches!(target.ns.as_deref(), Some(NS_HP) | Some(NS_HP10)) {
        return Err(invalid(
            "table.insert target must be an HWPX paragraph element",
        ));
    }
    if !cells.is_empty() {
        if cells.len() as u64 != u64::from(rows) {
            return Err(invalid(
                "table.insert cells must be empty or have exactly rows inner arrays",
            ));
        }
        if cells
            .iter()
            .any(|row| row.len() as u64 != u64::from(columns))
        {
            return Err(invalid(
                "table.insert every cells row must have exactly columns entries",
            ));
        }
    }
    for text in cells.iter().flatten() {
        check_text(text)?;
    }

    let total_height = u64::from(rows) * u64::from(row_height);
    let total_height: u32 = total_height
        .try_into()
        .map_err(|_| invalid("table.insert total table height exceeds the HWPUNIT range"))?;

    let refs = refs(state)?;
    let ns = table_namespace(xml, paragraph)?;
    let (shape_id, first_pid) = ids(state, xml)?;
    first_pid
        .checked_add((total_cells - 1) as u32)
        .ok_or_else(|| {
            unavailable(
                "table_insert_id_exhausted",
                "no unused numeric paragraph id range remains",
            )
        })?;

    let base = width / columns;
    let extra = width % columns;
    let mut column_widths = Vec::with_capacity(columns as usize);
    for c in 0..columns {
        column_widths.push(base + u32::from(c < extra));
    }

    let p = ns.prefix.as_str();
    let xmlns = ns
        .local_xmlns
        .as_deref()
        .map(|uri| format!(" xmlns:hp=\"{uri}\""))
        .unwrap_or_default();
    let bf = refs.border_fill.as_str();
    let cp = refs.char_pr.as_str();
    let pp = refs.para_pr.as_str();
    let st = refs.style.as_str();
    let (mx, my) = cell_margins(width / columns, row_height);
    let mut out = String::with_capacity(512 + total_cells as usize * 448);

    write!(
        out,
        "<{p}:tbl{xmlns} id=\"{shape_id}\" zOrder=\"0\" numberingType=\"TABLE\" \
         textWrap=\"TOP_AND_BOTTOM\" textFlow=\"BOTH_SIDES\" lock=\"0\" \
         dropcapstyle=\"None\" pageBreak=\"CELL\" repeatHeader=\"0\" \
         rowCnt=\"{rows}\" colCnt=\"{columns}\" cellSpacing=\"0\" \
         borderFillIDRef=\"{bf}\" noAdjust=\"0\">\
         <{p}:sz width=\"{width}\" widthRelTo=\"ABSOLUTE\" height=\"{total_height}\" \
         heightRelTo=\"ABSOLUTE\" protect=\"0\"/>\
         <{p}:pos treatAsChar=\"1\" affectLSpacing=\"0\" flowWithText=\"1\" \
         allowOverlap=\"0\" holdAnchorAndSO=\"0\" vertRelTo=\"PARA\" \
         horzRelTo=\"PARA\" vertAlign=\"TOP\" horzAlign=\"LEFT\" \
         vertOffset=\"0\" horzOffset=\"0\"/>\
         <{p}:outMargin left=\"0\" right=\"0\" top=\"0\" bottom=\"0\"/>\
         <{p}:inMargin left=\"{mx}\" right=\"{mx}\" top=\"{my}\" bottom=\"{my}\"/>"
    )
    .expect("writing to a String cannot fail");

    for r in 0..rows {
        write!(out, "<{p}:tr>").expect("writing to a String cannot fail");
        for c in 0..columns {
            let cell_width = column_widths[c as usize];
            let pid = first_pid + r * columns + c;
            let text = if cells.is_empty() {
                ""
            } else {
                cells[r as usize][c as usize].as_str()
            };
            write!(
                out,
                "<{p}:tc name=\"\" header=\"0\" hasMargin=\"0\" protect=\"0\" \
                 editable=\"0\" dirty=\"0\" borderFillIDRef=\"{bf}\">\
                 <{p}:subList id=\"\" textDirection=\"HORIZONTAL\" lineWrap=\"BREAK\" \
                 vertAlign=\"TOP\" linkListIDRef=\"0\" linkListNextIDRef=\"0\" \
                 textWidth=\"0\" textHeight=\"0\" hasTextRef=\"0\" hasNumRef=\"0\">\
                 <{p}:p id=\"{pid}\" paraPrIDRef=\"{pp}\" styleIDRef=\"{st}\" \
                 pageBreak=\"0\" columnBreak=\"0\" merged=\"0\">\
                 <{p}:run charPrIDRef=\"{cp}\">"
            )
            .expect("writing to a String cannot fail");
            if text.is_empty() {
                write!(out, "<{p}:t/>").expect("writing to a String cannot fail");
            } else {
                write!(out, "<{p}:t>{}</{p}:t>", escape_text(text))
                    .expect("writing to a String cannot fail");
            }
            write!(
                out,
                "</{p}:run></{p}:p></{p}:subList>\
                 <{p}:cellAddr colAddr=\"{c}\" rowAddr=\"{r}\"/>\
                 <{p}:cellSpan colSpan=\"1\" rowSpan=\"1\"/>\
                 <{p}:cellSz width=\"{cell_width}\" height=\"{row_height}\"/>\
                 <{p}:cellMargin left=\"{mx}\" right=\"{mx}\" top=\"{my}\" bottom=\"{my}\"/>\
                 </{p}:tc>"
            )
            .expect("writing to a String cannot fail");
        }
        write!(out, "</{p}:tr>").expect("writing to a String cannot fail");
    }
    write!(out, "</{p}:tbl>").expect("writing to a String cannot fail");
    Ok(out.into_bytes())
}

/// Legacy contract used by internal callers and tests: no style, no header
/// mutation. The returned bytes are exactly [`build_legacy`]'s output.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn build(
    state: &PackageState,
    xml: &XmlDoc,
    paragraph: usize,
    rows: u32,
    columns: u32,
    width: u32,
    row_height: u32,
    cells: &[Vec<String>],
) -> Result<Vec<u8>> {
    Ok(build_styled(
        state,
        xml,
        paragraph,
        rows,
        columns,
        width,
        row_height,
        cells,
        &TableStyle::default(),
    )?
    .bytes)
}

/// Build a table with optional style requests. Legacy requests delegate to the
/// unchanged builder above; styled requests may return a header splice plan
/// that the caller must apply before or atomically with the section splice.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_styled(
    state: &PackageState,
    xml: &XmlDoc,
    paragraph: usize,
    rows: u32,
    columns: u32,
    width: u32,
    row_height: u32,
    cells: &[Vec<String>],
    style: &TableStyle,
) -> Result<TableBuild> {
    if !style.styled() {
        return Ok(TableBuild {
            bytes: build_legacy(
                state, xml, paragraph, rows, columns, width, row_height, cells,
            )?,
            header: None,
        });
    }
    // Reuse the legacy validator first, so a styled request cannot bypass any
    // existing bound, text/control rule, namespace check or shape rule.
    build_legacy(
        state, xml, paragraph, rows, columns, width, row_height, cells,
    )?;
    style.validate(rows, columns)?;

    let refs = refs(state)?;
    let mut alloc = Allocator::new(state, "table_style_resource_unavailable")?;

    let base_border = match style.border_fill_id.as_deref() {
        Some(id) => {
            alloc.validate_border_fill(id)?;
            id.to_string()
        }
        None => refs.border_fill.clone(),
    };
    let body_char = match style.text_height_hwpunit {
        Some(height) => {
            alloc.ensure_char_pr(&refs.char_pr, None, Some(height), style.create_resources)?
        }
        None => refs.char_pr.clone(),
    };
    let (header_char, header_border) = if style.header_rows.unwrap_or(0) > 0 {
        let char = if style.header_bold.is_some() || style.text_height_hwpunit.is_some() {
            alloc.ensure_char_pr(
                &refs.char_pr,
                style.header_bold,
                style.text_height_hwpunit,
                style.create_resources,
            )?
        } else {
            body_char.clone()
        };
        let border = match &style.header_background {
            Some(color) => {
                let color = normalized_color(color)?;
                alloc.ensure_border_fill(&base_border, &color, style.create_resources)?
            }
            None => base_border.clone(),
        };
        (char, border)
    } else {
        (body_char.clone(), base_border.clone())
    };
    let para_prs = match &style.column_align {
        Some(aligns) => {
            // Canonicalize one donor per distinct alignment (at most six) and
            // then fill the per-column vector from that cache. A 1024-column
            // request must not re-serialize the same donor 1024 times.
            let mut cache: std::collections::BTreeMap<&'static str, String> =
                std::collections::BTreeMap::new();
            let mut ids = Vec::with_capacity(columns as usize);
            for align in aligns {
                let id = match cache.get(align.as_str()) {
                    Some(id) => id.clone(),
                    None => {
                        let id =
                            alloc.ensure_para_pr(&refs.para_pr, *align, style.create_resources)?;
                        cache.insert(align.as_str(), id.clone());
                        id
                    }
                };
                ids.push(id);
            }
            ids
        }
        None => vec![refs.para_pr.clone(); columns as usize],
    };
    let header = alloc.finish()?;

    let ns = table_namespace(xml, paragraph)?;
    let (shape_id, first_pid) = ids(state, xml)?;
    let total_cells = u64::from(rows) * u64::from(columns);
    first_pid
        .checked_add((total_cells - 1) as u32)
        .ok_or_else(|| {
            unavailable(
                "table_insert_id_exhausted",
                "no unused numeric paragraph id range remains",
            )
        })?;
    let total_height = u64::from(rows) * u64::from(row_height);
    let total_height: u32 = total_height
        .try_into()
        .map_err(|_| invalid("table.insert total table height exceeds the HWPUNIT range"))?;

    let base = width / columns;
    let extra = width % columns;
    let mut column_widths = Vec::with_capacity(columns as usize);
    for c in 0..columns {
        column_widths.push(base + u32::from(c < extra));
    }

    let p = ns.prefix.as_str();
    let xmlns = ns
        .local_xmlns
        .as_deref()
        .map(|uri| format!(" xmlns:hp=\"{uri}\""))
        .unwrap_or_default();
    let bf = base_border.as_str();
    let st = refs.style.as_str();
    let header_rows = style.header_rows.unwrap_or(0);
    let valign = style.vertical_align.map_or("TOP", |v| v.token());
    let (mx, my) = cell_margins(width / columns, row_height);
    let mut out = String::with_capacity(512 + total_cells as usize * 448);

    write!(
        out,
        "<{p}:tbl{xmlns} id=\"{shape_id}\" zOrder=\"0\" numberingType=\"TABLE\" \
         textWrap=\"TOP_AND_BOTTOM\" textFlow=\"BOTH_SIDES\" lock=\"0\" \
         dropcapstyle=\"None\" pageBreak=\"CELL\" repeatHeader=\"0\" \
         rowCnt=\"{rows}\" colCnt=\"{columns}\" cellSpacing=\"0\" \
         borderFillIDRef=\"{bf}\" noAdjust=\"0\">\
         <{p}:sz width=\"{width}\" widthRelTo=\"ABSOLUTE\" height=\"{total_height}\" \
         heightRelTo=\"ABSOLUTE\" protect=\"0\"/>\
         <{p}:pos treatAsChar=\"1\" affectLSpacing=\"0\" flowWithText=\"1\" \
         allowOverlap=\"0\" holdAnchorAndSO=\"0\" vertRelTo=\"PARA\" \
         horzRelTo=\"PARA\" vertAlign=\"TOP\" horzAlign=\"LEFT\" \
         vertOffset=\"0\" horzOffset=\"0\"/>\
         <{p}:outMargin left=\"0\" right=\"0\" top=\"0\" bottom=\"0\"/>\
         <{p}:inMargin left=\"{mx}\" right=\"{mx}\" top=\"{my}\" bottom=\"{my}\"/>"
    )
    .expect("writing to a String cannot fail");

    for r in 0..rows {
        write!(out, "<{p}:tr>").expect("writing to a String cannot fail");
        let is_header = r < header_rows;
        let cell_bf = if is_header {
            &header_border
        } else {
            &base_border
        };
        let cell_cp = if is_header { &header_char } else { &body_char };
        for c in 0..columns {
            let cell_width = column_widths[c as usize];
            let pid = first_pid + r * columns + c;
            let text = if cells.is_empty() {
                ""
            } else {
                cells[r as usize][c as usize].as_str()
            };
            let cell_pp = &para_prs[c as usize];
            write!(
                out,
                "<{p}:tc name=\"\" header=\"0\" hasMargin=\"0\" protect=\"0\" \
                 editable=\"0\" dirty=\"0\" borderFillIDRef=\"{cell_bf}\">\
                 <{p}:subList id=\"\" textDirection=\"HORIZONTAL\" lineWrap=\"BREAK\" \
                 vertAlign=\"{valign}\" linkListIDRef=\"0\" linkListNextIDRef=\"0\" \
                 textWidth=\"0\" textHeight=\"0\" hasTextRef=\"0\" hasNumRef=\"0\">\
                 <{p}:p id=\"{pid}\" paraPrIDRef=\"{cell_pp}\" styleIDRef=\"{st}\" \
                 pageBreak=\"0\" columnBreak=\"0\" merged=\"0\">\
                 <{p}:run charPrIDRef=\"{cell_cp}\">"
            )
            .expect("writing to a String cannot fail");
            if text.is_empty() {
                write!(out, "<{p}:t/>").expect("writing to a String cannot fail");
            } else {
                write!(out, "<{p}:t>{}</{p}:t>", escape_text(text))
                    .expect("writing to a String cannot fail");
            }
            write!(
                out,
                "</{p}:run></{p}:p></{p}:subList>\
                 <{p}:cellAddr colAddr=\"{c}\" rowAddr=\"{r}\"/>\
                 <{p}:cellSpan colSpan=\"1\" rowSpan=\"1\"/>\
                 <{p}:cellSz width=\"{cell_width}\" height=\"{row_height}\"/>\
                 <{p}:cellMargin left=\"{mx}\" right=\"{mx}\" top=\"{my}\" bottom=\"{my}\"/>\
                 </{p}:tc>"
            )
            .expect("writing to a String cannot fail");
        }
        write!(out, "</{p}:tr>").expect("writing to a String cannot fail");
    }
    write!(out, "</{p}:tbl>").expect("writing to a String cannot fail");
    Ok(TableBuild {
        bytes: out.into_bytes(),
        header: Some(header),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hae_package::{Entry, Origin};
    use std::sync::Arc;

    const HS: &str = "http://www.hancom.co.kr/hwpml/2011/section";
    const NONE_EDGES: &str = "<hh:leftBorder type=\"NONE\" width=\"0.1 mm\" color=\"#000000\"/>\
        <hh:rightBorder type=\"NONE\" width=\"0.1 mm\" color=\"#000000\"/>\
        <hh:topBorder type=\"NONE\" width=\"0.1 mm\" color=\"#000000\"/>\
        <hh:bottomBorder type=\"NONE\" width=\"0.1 mm\" color=\"#000000\"/>";
    const SOLID_EDGES: &str = "<hh:leftBorder type=\"SOLID\" width=\"0.12 mm\" color=\"#000000\"/>\
        <hh:rightBorder type=\"SOLID\" width=\"0.12 mm\" color=\"#000000\"/>\
        <hh:topBorder type=\"SOLID\" width=\"0.12 mm\" color=\"#000000\"/>\
        <hh:bottomBorder type=\"SOLID\" width=\"0.12 mm\" color=\"#000000\"/>";

    fn header() -> String {
        format!(
            "<hh:head xmlns:hh=\"{NS_HH}\"><hh:refList>\
             <hh:borderFills itemCnt=\"1\"><hh:borderFill id=\"1\" threeD=\"0\" \
             shadow=\"0\" centerLine=\"NONE\" breakCellSeparateLine=\"0\">\
             <hh:slash type=\"NONE\" Crooked=\"0\" isCounter=\"0\"/>\
             <hh:backSlash type=\"NONE\" Crooked=\"0\" isCounter=\"0\"/>\
             {NONE_EDGES}</hh:borderFill></hh:borderFills>\
             <hh:charProperties itemCnt=\"1\"><hh:charPr id=\"0\"/></hh:charProperties>\
             <hh:paraProperties itemCnt=\"1\"><hh:paraPr id=\"0\"/></hh:paraProperties>\
             <hh:styles itemCnt=\"1\"><hh:style id=\"0\" paraPrIDRef=\"0\" \
             charPrIDRef=\"0\" type=\"PARA\"/></hh:styles></hh:refList></hh:head>"
        )
    }

    fn header_with_visible_border() -> String {
        format!(
            "<hh:head xmlns:hh=\"{NS_HH}\"><hh:refList>\
             <hh:borderFills itemCnt=\"2\">\
             <hh:borderFill id=\"1\" threeD=\"0\" shadow=\"0\" centerLine=\"NONE\" \
             breakCellSeparateLine=\"0\">{NONE_EDGES}</hh:borderFill>\
             <hh:borderFill id=\"2\" threeD=\"0\" shadow=\"0\" centerLine=\"NONE\" \
             breakCellSeparateLine=\"0\">{SOLID_EDGES}</hh:borderFill>\
             </hh:borderFills>\
             <hh:charProperties itemCnt=\"1\"><hh:charPr id=\"0\"/></hh:charProperties>\
             <hh:paraProperties itemCnt=\"1\"><hh:paraPr id=\"0\"/></hh:paraProperties>\
             <hh:styles itemCnt=\"1\"><hh:style id=\"0\" paraPrIDRef=\"0\" \
             charPrIDRef=\"0\" type=\"PARA\"/></hh:styles></hh:refList></hh:head>"
        )
    }

    fn header_with_char_style_first() -> String {
        format!(
            "<hh:head xmlns:hh=\"{NS_HH}\"><hh:refList>\
             <hh:borderFills itemCnt=\"1\"><hh:borderFill id=\"1\">{NONE_EDGES}\
             </hh:borderFill></hh:borderFills>\
             <hh:charProperties itemCnt=\"1\"><hh:charPr id=\"0\"/></hh:charProperties>\
             <hh:paraProperties itemCnt=\"1\"><hh:paraPr id=\"0\"/></hh:paraProperties>\
             <hh:styles itemCnt=\"2\">\
             <hh:style id=\"9\" paraPrIDRef=\"0\" charPrIDRef=\"0\" type=\"CHAR\"/>\
             <hh:style id=\"0\" paraPrIDRef=\"0\" charPrIDRef=\"0\" type=\"PARA\"/>\
             </hh:styles></hh:refList></hh:head>"
        )
    }

    fn section(body: &str) -> String {
        format!("<hs:sec xmlns:hs=\"{HS}\" xmlns:hp=\"{NS_HP}\">{body}</hs:sec>")
    }

    fn package(header: &str, section: &str) -> (PackageState, XmlDoc) {
        let state = PackageState {
            entries: vec![
                Entry {
                    name: "Contents/header.xml".into(),
                    payload: Arc::from(header.as_bytes()),
                    origin: Origin::Original,
                },
                Entry {
                    name: "Contents/section0.xml".into(),
                    payload: Arc::from(section.as_bytes()),
                    origin: Origin::Original,
                },
            ],
        };
        let doc = XmlDoc::parse(section.as_bytes()).unwrap();
        (state, doc)
    }

    fn paragraph(doc: &XmlDoc) -> usize {
        doc.iter()
            .find(|(_, e)| e.is(NS_HP, "p") || e.is(NS_HP10, "p"))
            .map(|(i, _)| i)
            .unwrap()
    }

    fn wrap(prefix: &str, bytes: &[u8]) -> XmlDoc {
        let body = std::str::from_utf8(bytes).unwrap();
        let text = format!("<hs:sec xmlns:hs=\"{HS}\" xmlns:{prefix}=\"{NS_HP}\">{body}</hs:sec>");
        XmlDoc::parse(text.as_bytes()).unwrap()
    }

    fn base_section() -> String {
        section("<hp:p id=\"0\"><hp:run charPrIDRef=\"0\"><hp:t>base</hp:t></hp:run></hp:p>")
    }

    #[test]
    fn blank_table_works_in_a_section_with_no_table() {
        let (state, doc) = package(&header(), &base_section());
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 2, 3, 6000, 1000, &[]).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(text.starts_with("<hp:tbl "));
        assert!(text.ends_with("</hp:tbl>"));
        assert!(!text.contains("<hp:p id=\"7\""));

        let d = wrap("hp", &out);
        let (t, _) = d.iter().find(|(_, e)| e.local == "tbl").unwrap();
        assert_eq!(d.el(t).attr_value("rowCnt"), Some("2"));
        assert_eq!(d.el(t).attr_value("colCnt"), Some("3"));
        assert_eq!(d.el(t).attr_value("borderFillIDRef"), Some("1"));

        let trs: Vec<_> = d
            .el(t)
            .children
            .iter()
            .copied()
            .filter(|&c| d.el(c).local == "tr")
            .collect();
        assert_eq!(trs.len(), 2);
        let mut addresses = Vec::new();
        let mut ids = Vec::new();
        for (r, tr) in trs.iter().enumerate() {
            for &tc in &d.el(*tr).children {
                assert_eq!(d.el(tc).local, "tc");
                let addr = d
                    .el(tc)
                    .children
                    .iter()
                    .copied()
                    .find(|&c| d.el(c).local == "cellAddr")
                    .unwrap();
                addresses.push((
                    d.el(addr).attr_value("colAddr").unwrap().to_string(),
                    d.el(addr).attr_value("rowAddr").unwrap().to_string(),
                ));
                assert_eq!(
                    d.el(addr)
                        .attr_value("rowAddr")
                        .unwrap()
                        .parse::<usize>()
                        .unwrap(),
                    r
                );
                let sz = d
                    .el(tc)
                    .children
                    .iter()
                    .copied()
                    .find(|&c| d.el(c).local == "cellSz")
                    .unwrap();
                let cell_p = d.descendants(tc).find(|&i| d.el(i).local == "p").unwrap();
                let id = d.el(cell_p).attr_value("id").unwrap().to_string();
                assert!(!ids.contains(&id));
                ids.push(id);
                if r == 0 {
                    assert_eq!(d.el(sz).attr_value("height"), Some("1000"));
                }
            }
        }
        assert_eq!(addresses.len(), 6);
        assert_eq!(ids.len(), 6);
        let t_count = d.iter().filter(|(_, e)| e.local == "t").count();
        assert_eq!(t_count, 6);
    }

    #[test]
    fn exact_bytes_for_one_cell() {
        let (state, doc) = package(&header(), &base_section());
        let p = paragraph(&doc);
        let cells = vec![vec!["가<&".to_string()]];
        let out = build(&state, &doc, p, 1, 1, 6000, 1000, &cells).unwrap();
        let expected = "<hp:tbl id=\"1\" zOrder=\"0\" numberingType=\"TABLE\" \
textWrap=\"TOP_AND_BOTTOM\" textFlow=\"BOTH_SIDES\" lock=\"0\" dropcapstyle=\"None\" \
pageBreak=\"CELL\" repeatHeader=\"0\" rowCnt=\"1\" colCnt=\"1\" cellSpacing=\"0\" \
borderFillIDRef=\"1\" noAdjust=\"0\">\
<hp:sz width=\"6000\" widthRelTo=\"ABSOLUTE\" height=\"1000\" heightRelTo=\"ABSOLUTE\" protect=\"0\"/>\
<hp:pos treatAsChar=\"1\" affectLSpacing=\"0\" flowWithText=\"1\" allowOverlap=\"0\" \
holdAnchorAndSO=\"0\" vertRelTo=\"PARA\" horzRelTo=\"PARA\" vertAlign=\"TOP\" \
horzAlign=\"LEFT\" vertOffset=\"0\" horzOffset=\"0\"/>\
<hp:outMargin left=\"0\" right=\"0\" top=\"0\" bottom=\"0\"/>\
<hp:inMargin left=\"510\" right=\"510\" top=\"141\" bottom=\"141\"/>\
<hp:tr><hp:tc name=\"\" header=\"0\" hasMargin=\"0\" protect=\"0\" editable=\"0\" \
dirty=\"0\" borderFillIDRef=\"1\">\
<hp:subList id=\"\" textDirection=\"HORIZONTAL\" lineWrap=\"BREAK\" vertAlign=\"TOP\" \
linkListIDRef=\"0\" linkListNextIDRef=\"0\" textWidth=\"0\" textHeight=\"0\" \
hasTextRef=\"0\" hasNumRef=\"0\">\
<hp:p id=\"1\" paraPrIDRef=\"0\" styleIDRef=\"0\" pageBreak=\"0\" columnBreak=\"0\" \
merged=\"0\"><hp:run charPrIDRef=\"0\"><hp:t>가&lt;&amp;</hp:t></hp:run></hp:p>\
</hp:subList>\
<hp:cellAddr colAddr=\"0\" rowAddr=\"0\"/>\
<hp:cellSpan colSpan=\"1\" rowSpan=\"1\"/>\
<hp:cellSz width=\"6000\" height=\"1000\"/>\
<hp:cellMargin left=\"510\" right=\"510\" top=\"141\" bottom=\"141\"/></hp:tc></hp:tr></hp:tbl>";
        assert_eq!(std::str::from_utf8(&out).unwrap(), expected);
    }

    #[test]
    fn unicode_and_markup_are_escaped_and_widths_sum() {
        let (state, doc) = package(&header(), &base_section());
        let p = paragraph(&doc);
        let cells = vec![vec!["<&\"한글😀".to_string(), "a&b".to_string()]];
        let out = build(&state, &doc, p, 1, 2, 6001, 1200, &cells).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(text.contains("<hp:t>&lt;&amp;\"한글😀</hp:t>"));
        assert!(text.contains("<hp:t>a&amp;b</hp:t>"));
        assert!(!text.contains("<hp:t><&"));

        let d = wrap("hp", &out);
        let widths: Vec<u32> = d
            .iter()
            .filter(|(_, e)| e.local == "cellSz")
            .map(|(_, e)| e.attr_value("width").unwrap().parse().unwrap())
            .collect();
        assert_eq!(widths, vec![3001, 3000]);
        assert_eq!(widths.iter().sum::<u32>(), 6001);
    }

    #[test]
    fn source_prefix_is_reused() {
        let body = "<hpx:p id=\"0\"><hpx:run charPrIDRef=\"0\"/></hpx:p>";
        let source = format!("<hs:sec xmlns:hs=\"{HS}\" xmlns:hpx=\"{NS_HP}\">{body}</hs:sec>");
        let (state, doc) = package(&header(), &source);
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap();
        assert!(std::str::from_utf8(&out).unwrap().starts_with("<hpx:tbl "));
        let _ = wrap("hpx", &out);
    }

    /// A default-namespace section (no `xmlns:*` bound to the paragraph
    /// namespace) now gets a local `xmlns:hp` declaration on the new root.
    #[test]
    fn default_namespace_gets_a_local_hp_declaration() {
        let source = format!(
            "<hs:sec xmlns:hs=\"{HS}\" xmlns=\"{NS_HP}\">\
             <p id=\"0\"><run charPrIDRef=\"0\"/></p></hs:sec>"
        );
        let (state, doc) = package(&header(), &source);
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(
            text.starts_with(&format!("<hp:tbl xmlns:hp=\"{NS_HP}\" ")),
            "{text}"
        );
        assert!(text.ends_with("</hp:tbl>"));
        let d = wrap("hp", &out);
        let (t, _) = d.iter().find(|(_, e)| e.local == "tbl").unwrap();
        assert_eq!(d.el(t).attr_value("rowCnt"), Some("1"));
    }

    /// A foreign `hp` binding in scope is shadowed *inside* the new table only.
    #[test]
    fn foreign_hp_binding_is_shadowed_by_the_local_declaration() {
        let foreign = "http://example.com/not-hwpml";
        let source = format!(
            "<hs:sec xmlns:hs=\"{HS}\" xmlns:hp=\"{foreign}\" xmlns=\"{NS_HP}\">\
             <p id=\"0\"><run charPrIDRef=\"0\"/></p></hs:sec>"
        );
        let (state, doc) = package(&header(), &source);
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(
            text.starts_with(&format!("<hp:tbl xmlns:hp=\"{NS_HP}\" ")),
            "{text}"
        );
        // The declaration sits on the table root; the section binding is untouched.
        assert!(!text.contains(&format!("xmlns:hp=\"{foreign}\"")));
    }

    /// A section whose default binding is the 2016 paragraph namespace declares
    /// that same URI locally.
    #[test]
    fn default_2016_namespace_gets_a_local_hp10_declaration() {
        let source = format!(
            "<hs:sec xmlns:hs=\"{HS}\" xmlns=\"{NS_HP10}\">\
             <p id=\"0\"><run charPrIDRef=\"0\"/></p></hs:sec>"
        );
        let (state, doc) = package(&header(), &source);
        let p = doc
            .iter()
            .find(|(_, e)| e.local == "p")
            .map(|(i, _)| i)
            .unwrap();
        let out = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(
            text.starts_with(&format!("<hp:tbl xmlns:hp=\"{NS_HP10}\" ")),
            "{text}"
        );
    }

    /// `hp` rebound to a foreign URI while another prefix carries the paragraph
    /// namespace keeps the declared-prefix path (no local declaration).
    #[test]
    fn rebound_foreign_hp_prefers_the_declared_paragraph_prefix() {
        let foreign = "http://example.com/not-hwpml";
        let body = "<hpx:p id=\"0\"><hpx:run charPrIDRef=\"0\"/></hpx:p>";
        let source = format!(
            "<hs:sec xmlns:hs=\"{HS}\" xmlns:hp=\"{foreign}\" xmlns:hpx=\"{NS_HP}\">{body}</hs:sec>"
        );
        let (state, doc) = package(&header(), &source);
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(text.starts_with("<hpx:tbl "), "{text}");
        assert!(!text.contains("xmlns:hp="), "{text}");
    }

    #[test]
    fn visible_border_is_preferred_without_synthesis() {
        let (state, doc) = package(&header_with_visible_border(), &base_section());
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap();
        let d = wrap("hp", &out);
        let (t, _) = d.iter().find(|(_, e)| e.local == "tbl").unwrap();
        assert_eq!(d.el(t).attr_value("borderFillIDRef"), Some("2"));
        let tc = d
            .iter()
            .find(|(_, e)| e.local == "tc")
            .map(|(i, _)| i)
            .unwrap();
        assert_eq!(d.el(tc).attr_value("borderFillIDRef"), Some("2"));
    }

    #[test]
    fn paragraph_style_is_selected_not_character_style() {
        let (state, doc) = package(&header_with_char_style_first(), &base_section());
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap();
        let d = wrap("hp", &out);
        let cell_p = d
            .iter()
            .find(|(_, e)| e.local == "p")
            .map(|(i, _)| i)
            .unwrap();
        assert_eq!(d.el(cell_p).attr_value("styleIDRef"), Some("0"));
    }

    #[test]
    fn ids_are_document_wide_and_do_not_reuse_existing_ones() {
        let zero = base_section();
        let state = PackageState {
            entries: vec![
                Entry {
                    name: "Contents/header.xml".into(),
                    payload: Arc::from(header().as_bytes()),
                    origin: Origin::Original,
                },
                Entry {
                    name: "Contents/section0.xml".into(),
                    payload: Arc::from(zero.as_bytes()),
                    origin: Origin::Original,
                },
                Entry {
                    name: "Contents/section1.xml".into(),
                    payload: Arc::from(
                        section(
                            "<hp:p id=\"50\"><hp:run charPrIDRef=\"0\"/></hp:p>\
                             <hp:tbl id=\"70\" rowCnt=\"1\" colCnt=\"1\"/>",
                        )
                        .as_bytes(),
                    ),
                    origin: Origin::Original,
                },
                Entry {
                    name: "Contents/other.xml".into(),
                    payload: Arc::from(
                        section(
                            "<hp:p id=\"500\"><hp:run charPrIDRef=\"0\"/></hp:p>\
                             <hp:tbl id=\"700\" rowCnt=\"1\" colCnt=\"1\"/>\
                             <hp:video id=\"900\"/>",
                        )
                        .as_bytes(),
                    ),
                    origin: Origin::Original,
                },
            ],
        };
        let doc = XmlDoc::parse(zero.as_bytes()).unwrap();
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap();
        let d = wrap("hp", &out);
        let (t, _) = d.iter().find(|(_, e)| e.local == "tbl").unwrap();
        assert_eq!(d.el(t).attr_value("id"), Some("901"));
        let cell_p = d
            .iter()
            .find(|(_, e)| e.local == "p")
            .map(|(i, _)| i)
            .unwrap();
        assert_eq!(d.el(cell_p).attr_value("id"), Some("501"));
    }

    #[test]
    fn invalid_shapes_and_dimensions_are_rejected() {
        let (state, doc) = package(&header(), &base_section());
        let p = paragraph(&doc);
        for (rows, columns, width, height) in [
            (0, 1, 6000, 1000),
            (1, 0, 6000, 1000),
            (1, 1, 0, 1000),
            (1, 1, 1_000_001, 1000),
            (1, 1, 6000, 0),
            (1, 1, 6000, 1_000_001),
            (1, 3, 2, 1000),
        ] {
            let err = build(&state, &doc, p, rows, columns, width, height, &[]).unwrap_err();
            assert_eq!(err.code(), Code::InvalidArgument);
        }
    }

    #[test]
    fn cell_count_and_cell_array_are_bounded() {
        let (state, doc) = package(&header(), &base_section());
        let p = paragraph(&doc);
        for (rows, columns) in [(1, 1025), (32, 33), (1025, 1)] {
            let err = build(&state, &doc, p, rows, columns, 6000, 1000, &[]).unwrap_err();
            assert_eq!(err.code(), Code::InvalidArgument);
        }
        for cells in [
            vec![vec!["only".to_string()]],
            vec![
                vec!["a".to_string(), "b".to_string()],
                vec!["c".to_string(), "d".to_string()],
                vec!["e".to_string(), "f".to_string()],
            ],
            vec![
                vec!["a".to_string()],
                vec!["b".to_string(), "c".to_string()],
            ],
        ] {
            let err = build(&state, &doc, p, 2, 2, 6000, 1000, &cells).unwrap_err();
            assert_eq!(err.code(), Code::InvalidArgument);
        }

        let out = build(
            &state,
            &doc,
            p,
            2,
            2,
            6000,
            1000,
            &[
                vec!["a".to_string(), "b".to_string()],
                vec!["c".to_string(), "d".to_string()],
            ],
        )
        .unwrap();
        let d = wrap("hp", &out);
        let texts: Vec<String> = d
            .iter()
            .filter(|(_, e)| e.local == "t")
            .map(|(i, _)| d.direct_text(i))
            .collect();
        assert_eq!(texts, vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn invalid_text_and_paragraph_index_are_rejected() {
        let (state, doc) = package(&header(), &base_section());
        let p = paragraph(&doc);
        for text in ["a\tb", "a\nb", "a\rb", "a\u{1}b", "a\u{7f}b"] {
            let err =
                build(&state, &doc, p, 1, 1, 3000, 900, &[vec![text.to_string()]]).unwrap_err();
            assert_eq!(err.code(), Code::InvalidArgument);
        }
        let err = build(&state, &doc, doc.elements().len(), 1, 1, 3000, 900, &[]).unwrap_err();
        assert_eq!(err.code(), Code::InvalidArgument);
    }

    #[test]
    fn missing_header_resources_are_rejected() {
        let no_style = format!(
            "<hh:head xmlns:hh=\"{NS_HH}\"><hh:refList>\
             <hh:borderFills itemCnt=\"1\"><hh:borderFill id=\"1\">{NONE_EDGES}\
             </hh:borderFill></hh:borderFills>\
             <hh:charProperties itemCnt=\"1\"><hh:charPr id=\"0\"/></hh:charProperties>\
             <hh:paraProperties itemCnt=\"1\"><hh:paraPr id=\"0\"/></hh:paraProperties>\
             </hh:refList></hh:head>"
        );
        let (state, doc) = package(&no_style, &base_section());
        let p = paragraph(&doc);
        let err = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap_err();
        assert_eq!(err.reason(), Some("table_style_resource_unavailable"));

        let duplicate = format!(
            "<hh:head xmlns:hh=\"{NS_HH}\"><hh:refList>\
             <hh:borderFills itemCnt=\"2\"><hh:borderFill id=\"1\">{NONE_EDGES}\
             </hh:borderFill><hh:borderFill id=\"1\">{NONE_EDGES}</hh:borderFill>\
             </hh:borderFills>\
             <hh:charProperties itemCnt=\"1\"><hh:charPr id=\"0\"/></hh:charProperties>\
             <hh:paraProperties itemCnt=\"1\"><hh:paraPr id=\"0\"/></hh:paraProperties>\
             <hh:styles itemCnt=\"1\"><hh:style id=\"0\" paraPrIDRef=\"0\" \
             charPrIDRef=\"0\" type=\"PARA\"/></hh:styles></hh:refList></hh:head>"
        );
        let (state, doc) = package(&duplicate, &base_section());
        let p = paragraph(&doc);
        let err = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap_err();
        assert_eq!(err.reason(), Some("table_style_resource_unavailable"));
    }

    #[test]
    fn mixed_2011_default_and_hp10_declaration_uses_the_target_uri() {
        let body = "<p id=\"0\"><run charPrIDRef=\"0\"/></p>";
        let source = format!(
            "<hs:sec xmlns:hs=\"{HS}\" xmlns=\"{NS_HP}\" xmlns:hp10=\"{NS_HP10}\">{body}</hs:sec>"
        );
        let (state, doc) = package(&header(), &source);
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(
            text.starts_with(&format!("<hp:tbl xmlns:hp=\"{NS_HP}\" ")),
            "{text}"
        );
        assert!(!text.contains("<hp10:tbl"), "{text}");
    }

    #[test]
    fn mixed_2016_default_and_hp_declaration_uses_the_target_uri() {
        let body = "<p id=\"0\"><run charPrIDRef=\"0\"/></p>";
        let source = format!(
            "<hs:sec xmlns:hs=\"{HS}\" xmlns=\"{NS_HP10}\" xmlns:hp=\"{NS_HP}\">{body}</hs:sec>"
        );
        let (state, doc) = package(&header(), &source);
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(
            text.starts_with(&format!("<hp:tbl xmlns:hp=\"{NS_HP10}\" ")),
            "{text}"
        );
        assert!(!text.contains(&format!("xmlns:hp=\"{NS_HP}\"")), "{text}");
    }
}
