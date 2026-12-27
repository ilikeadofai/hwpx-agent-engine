//! Request/source-only verifier for a newly inserted native table.
//!
//! The verifier re-derives the expected `<hp:tbl>` bytes from the pre-request
//! package, the pre-request target section and the request alone. It never
//! consumes an editor plan, editor bytes or a node declaration, and it does
//! not depend on `hae-edit`/`hae-model`. The editor module
//! (`hae-edit::table_insert`) is a separate implementation of the same
//! contract; see `docs/decisions/new-node-table-notes.md`.
//!
//! Like the editor, this module returns only the table element bytes. The
//! carrier paragraph/run, splice point, ID remap and cache changes are the
//! caller's responsibility.

use crate::style_resources::Allocator;
use crate::TableStyle;
use hae_diag::{Code, EngineError, Limits, Result, Stage};
use hae_package::{PackageState, NS_HH, NS_HP, NS_HP10};
use hae_xml::{escape_text, is_xml_char, XmlDoc};
use std::{collections::BTreeSet, fmt::Write as _};

const MAX_HWPUNIT: u32 = 1_000_000;
const MAX_CELLS: u64 = 1024;

fn invalid(message: impl Into<String>) -> EngineError {
    EngineError::new(Code::InvalidArgument, Stage::Validate, message)
}

fn normalized_color(color: &str) -> Result<String> {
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

impl TableStyle {
    fn styled(&self) -> bool {
        self.header_rows.is_some()
            || self.header_bold.is_some()
            || self.header_background.is_some()
            || self.text_height_hwpunit.is_some()
            || self.column_align.is_some()
            || self.border_fill_id.is_some()
            || self.vertical_align.is_some()
    }

    fn validate(&self, rows: u32, columns: u32) -> Result<()> {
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

fn fail(message: impl Into<String>) -> EngineError {
    EngineError::new(Code::VerifyFailed, Stage::Save, message)
}

fn request(message: impl Into<String>) -> EngineError {
    EngineError::new(Code::InvalidArgument, Stage::Validate, message)
}

fn unavailable(reason: &str, message: impl Into<String>) -> EngineError {
    fail(message).with_reason(reason)
}

struct SourceRefs {
    border_fill: String,
    char_pr: String,
    para_pr: String,
    style: String,
}

fn ids_of(header: &XmlDoc, local: &str) -> Result<Vec<(String, usize)>> {
    let mut found = Vec::new();
    let mut distinct = BTreeSet::new();
    for (i, e) in header.iter() {
        if !e.is(NS_HH, local) {
            continue;
        }
        let Some(id) = e.attr_value("id") else {
            return Err(unavailable(
                "table_style_resource_unavailable",
                format!("hh:{local} lacks an id"),
            ));
        };
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) || id.parse::<u32>().is_err() {
            return Err(unavailable(
                "table_style_resource_unavailable",
                format!("hh:{local} id is not numeric"),
            ));
        }
        if !distinct.insert(id.to_string()) {
            return Err(unavailable(
                "table_style_resource_unavailable",
                format!("hh:{local} id {id} is duplicated"),
            ));
        }
        found.push((id.to_string(), i));
    }
    Ok(found)
}

fn is_visible(header: &XmlDoc, fill: usize) -> bool {
    ["leftBorder", "rightBorder", "topBorder", "bottomBorder"]
        .iter()
        .all(|name| {
            header
                .el(fill)
                .children
                .iter()
                .copied()
                .find(|&c| header.el(c).is(NS_HH, name))
                .and_then(|c| header.el(c).attr_value("type"))
                .is_some_and(|t| t != "NONE")
        })
}

fn find_header(state: &PackageState) -> Result<&str> {
    if state.get("Contents/header.xml").is_some() {
        return Ok("Contents/header.xml");
    }
    for entry in &state.entries {
        if entry.name.rsplit('/').next() == Some("header.xml") {
            return Ok(entry.name.as_str());
        }
    }
    Err(unavailable(
        "table_style_resource_unavailable",
        "package has no header.xml",
    ))
}

fn source_refs(state: &PackageState) -> Result<SourceRefs> {
    let name = find_header(state)?;
    let payload = state
        .get(name)
        .cloned()
        .ok_or_else(|| unavailable("table_style_resource_unavailable", "header payload missing"))?;
    let header = XmlDoc::parse(payload).map_err(|e| {
        unavailable(
            "table_style_resource_unavailable",
            format!("header.xml cannot be parsed: {}", e.diagnostic().message),
        )
    })?;

    let borders = ids_of(&header, "borderFill")?;
    let chars = ids_of(&header, "charPr")?;
    let paras = ids_of(&header, "paraPr")?;
    let styles: Vec<_> = ids_of(&header, "style")?
        .into_iter()
        .filter(|(_, el)| header.el(*el).attr_value("type") == Some("PARA"))
        .collect();
    if borders.is_empty() || chars.is_empty() || paras.is_empty() || styles.is_empty() {
        return Err(unavailable(
            "table_style_resource_unavailable",
            "header needs at least one borderFill, charPr, paraPr and PARA style",
        ));
    }

    let border_fill = borders
        .iter()
        .find(|(_, fill)| is_visible(&header, *fill))
        .map_or_else(|| borders[0].0.clone(), |(id, _)| id.clone());

    let style = styles[0].0.clone();
    let style_el = header.el(styles[0].1);
    let choose = |preferred: Option<&str>, list: &[(String, usize)]| {
        preferred
            .filter(|p| list.iter().any(|(id, _)| id.as_str() == *p))
            .map_or_else(|| list[0].0.clone(), |p| p.to_string())
    };
    Ok(SourceRefs {
        border_fill,
        char_pr: choose(style_el.attr_value("charPrIDRef"), &chars),
        para_pr: choose(style_el.attr_value("paraPrIDRef"), &paras),
        style,
    })
}

fn is_xml(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".xml")
}

fn collect_ids(doc: &XmlDoc, shape: &mut Option<u32>, paragraph: &mut Option<u32>) {
    for (_, e) in doc.iter() {
        if !matches!(e.ns.as_deref(), Some(NS_HP) | Some(NS_HP10)) {
            continue;
        }
        let id = match e.attr_value("id").map(str::parse::<u32>) {
            // Hancom writes the largest value for "no id".
            Some(Ok(id)) if id < u32::MAX => id,
            _ => continue,
        };
        if e.local == "p" {
            *paragraph = Some((*paragraph).map_or(id, |old| old.max(id)));
        } else if SHAPES.contains(&e.local.as_str()) {
            *shape = Some((*shape).map_or(id, |old| old.max(id)));
        }
    }
}

fn next(max: Option<u32>) -> Result<u32> {
    match max {
        None => Ok(1),
        Some(v) => v.checked_add(1).ok_or_else(|| {
            unavailable(
                "table_insert_id_exhausted",
                "no unused numeric object or paragraph id remains",
            )
        }),
    }
}

fn fresh_ids(state: &PackageState, source: &XmlDoc) -> Result<(u32, u32)> {
    let mut shape = None;
    let mut paragraph = None;
    collect_ids(source, &mut shape, &mut paragraph);
    for entry in &state.entries {
        if !is_xml(&entry.name) {
            continue;
        }
        if let Ok(doc) = XmlDoc::parse(entry.payload.clone()) {
            collect_ids(&doc, &mut shape, &mut paragraph);
        }
    }
    Ok((next(shape)?, next(paragraph)?))
}

/// The namespace the expected table root uses: a declared prefix, or a local
/// `xmlns:hp` declaration when the scope has none.
struct Namespace {
    prefix: String,
    local_xmlns: Option<String>,
}

/// Prefix already declared for the target paragraph's exact expanded
/// namespace in the target's scope, or `None` when the scope has no non-empty
/// prefix for that URI. A prefix for the sibling HWPML generation is never
/// substituted.
fn declared_paragraph_prefix(doc: &XmlDoc, at: usize, target_ns: &str) -> Option<String> {
    let mut ancestors = Vec::new();
    let mut walk = Some(at);
    while let Some(i) = walk {
        ancestors.push(i);
        walk = doc.el(i).parent;
    }
    let mut bound = std::collections::BTreeMap::<String, String>::new();
    for i in ancestors.into_iter().rev() {
        for attr in &doc.el(i).attrs {
            if let Some(prefix) = attr.qname.strip_prefix("xmlns:") {
                bound.insert(prefix.to_string(), attr.value.clone());
            }
        }
    }

    let mut other = None;
    for (prefix, uri) in &bound {
        if uri != target_ns {
            continue;
        }
        if prefix == "hp" || (target_ns == NS_HP10 && prefix == "hp10") {
            return Some(prefix.clone());
        }
        if other.is_none() {
            other = Some(prefix.clone());
        }
    }
    other
}

/// Choose the expected table namespace. A declared prefix for the anchor's
/// exact native namespace keeps deterministic output; otherwise the root
/// declares `xmlns:hp` locally with that same URI.
fn table_namespace(doc: &XmlDoc, at: usize) -> Result<Namespace> {
    let uri = match doc.el(at).ns.as_deref() {
        Some(NS_HP) => NS_HP,
        Some(NS_HP10) => NS_HP10,
        _ => {
            return Err(unavailable(
                "table_insert_namespace_unavailable",
                "target paragraph has no declared HWPX paragraph namespace",
            ))
        }
    };
    if let Some(prefix) = declared_paragraph_prefix(doc, at, uri) {
        return Ok(Namespace {
            prefix,
            local_xmlns: None,
        });
    }
    Ok(Namespace {
        prefix: "hp".to_string(),
        local_xmlns: Some(uri.to_string()),
    })
}

fn text_ok(text: &str) -> Result<()> {
    if text.contains(['\t', '\n', '\r']) {
        return Err(request(
            "table.insert cell text must not contain tabs or line breaks",
        ));
    }
    if let Some(c) = text.chars().find(|&c| !is_xml_char(c) || c.is_control()) {
        return Err(request(format!(
            "table.insert cell text contains forbidden character U+{:04X}",
            c as u32
        )));
    }
    Ok(())
}

/// Expected cell margins: 510/141 HWPUNIT when both sides together take at most
/// half of the narrowest column or of the row, otherwise 0.
fn cell_margins(column: u32, row: u32) -> (u32, u32) {
    (
        if column / 2 >= 1020 { 510 } else { 0 },
        if row / 2 >= 282 { 141 } else { 0 },
    )
}

/// Independently derive the expected table object bytes.
///
/// `state` and `xml` must be the **pre-request** package and target section;
/// `paragraph` is the target paragraph element index in `xml`. The result is
/// the complete `<hp:tbl>` element and nothing else.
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
        return Err(request("table.insert rows and columns must be positive"));
    }
    let total_cells = u64::from(rows) * u64::from(columns);
    if total_cells > MAX_CELLS {
        return Err(request("table.insert cell count exceeds 1024"));
    }
    if !(1..=MAX_HWPUNIT).contains(&width) {
        return Err(request("table.insert width must be in 1..=1000000 HWPUNIT"));
    }
    if !(1..=MAX_HWPUNIT).contains(&row_height) {
        return Err(request(
            "table.insert rowHeight must be in 1..=1000000 HWPUNIT",
        ));
    }
    if columns > width {
        return Err(request(
            "table.insert width cannot give every column a positive HWPUNIT width",
        ));
    }
    if paragraph >= xml.elements().len() {
        return Err(request(
            "table.insert target paragraph is outside the section document",
        ));
    }
    let target = xml.el(paragraph);
    if target.local != "p" || !matches!(target.ns.as_deref(), Some(NS_HP) | Some(NS_HP10)) {
        return Err(request(
            "table.insert target must be an HWPX paragraph element",
        ));
    }
    if !cells.is_empty() {
        if cells.len() as u64 != u64::from(rows) {
            return Err(request(
                "table.insert cells must be empty or have exactly rows inner arrays",
            ));
        }
        if cells
            .iter()
            .any(|row| row.len() as u64 != u64::from(columns))
        {
            return Err(request(
                "table.insert every cells row must have exactly columns entries",
            ));
        }
    }
    for text in cells.iter().flatten() {
        text_ok(text)?;
    }

    let height = u64::from(rows) * u64::from(row_height);
    let height: u32 = height
        .try_into()
        .map_err(|_| request("table.insert total height exceeds the HWPUNIT range"))?;

    let refs = source_refs(state)?;
    let ns = table_namespace(xml, paragraph)?;
    let (shape_id, first_pid) = fresh_ids(state, xml)?;
    first_pid
        .checked_add((total_cells - 1) as u32)
        .ok_or_else(|| {
            unavailable(
                "table_insert_id_exhausted",
                "no unused numeric paragraph id range remains",
            )
        })?;

    let mut widths = Vec::with_capacity(columns as usize);
    let share = width / columns;
    let remainder = width - share * columns;
    for c in 0..columns {
        widths.push(if c < remainder { share + 1 } else { share });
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
         <{p}:sz width=\"{width}\" widthRelTo=\"ABSOLUTE\" height=\"{height}\" \
         heightRelTo=\"ABSOLUTE\" protect=\"0\"/>\
         <{p}:pos treatAsChar=\"1\" affectLSpacing=\"0\" flowWithText=\"1\" \
         allowOverlap=\"0\" holdAnchorAndSO=\"0\" vertRelTo=\"PARA\" \
         horzRelTo=\"PARA\" vertAlign=\"TOP\" horzAlign=\"LEFT\" \
         vertOffset=\"0\" horzOffset=\"0\"/>\
         <{p}:outMargin left=\"0\" right=\"0\" top=\"0\" bottom=\"0\"/>\
         <{p}:inMargin left=\"{mx}\" right=\"{mx}\" top=\"{my}\" bottom=\"{my}\"/>"
    )
    .expect("String writes cannot fail");

    for r in 0..rows {
        write!(out, "<{p}:tr>").expect("String writes cannot fail");
        for c in 0..columns {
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
            .expect("String writes cannot fail");
            if text.is_empty() {
                write!(out, "<{p}:t/>").expect("String writes cannot fail");
            } else {
                write!(out, "<{p}:t>{}</{p}:t>", escape_text(text))
                    .expect("String writes cannot fail");
            }
            write!(
                out,
                "</{p}:run></{p}:p></{p}:subList>\
                 <{p}:cellAddr colAddr=\"{c}\" rowAddr=\"{r}\"/>\
                 <{p}:cellSpan colSpan=\"1\" rowSpan=\"1\"/>\
                 <{p}:cellSz width=\"{}\" height=\"{row_height}\"/>\
                 <{p}:cellMargin left=\"{mx}\" right=\"{mx}\" top=\"{my}\" bottom=\"{my}\"/>\
                 </{p}:tc>",
                widths[c as usize]
            )
            .expect("String writes cannot fail");
        }
        write!(out, "</{p}:tr>").expect("String writes cannot fail");
    }
    write!(out, "</{p}:tbl>").expect("String writes cannot fail");
    Ok(out.into_bytes())
}

/// Independent legacy entry point. The state is cloned so a caller that only
/// wants bytes cannot observe header additions.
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
    let mut state = state.clone();
    build_styled(
        &mut state,
        xml,
        paragraph,
        rows,
        columns,
        width,
        row_height,
        cells,
        &TableStyle::default(),
        &Limits::default(),
    )
}

/// Independently derive a styled table and, when `createResources` is true,
/// append validated header resources to the expected state before returning the
/// table bytes. The candidate must match both the header and the table exactly.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_styled(
    state: &mut PackageState,
    xml: &XmlDoc,
    paragraph: usize,
    rows: u32,
    columns: u32,
    width: u32,
    row_height: u32,
    cells: &[Vec<String>],
    style: &TableStyle,
    limits: &Limits,
) -> Result<Vec<u8>> {
    if !style.styled() {
        return build_legacy(
            state, xml, paragraph, rows, columns, width, row_height, cells,
        );
    }
    build_legacy(
        state, xml, paragraph, rows, columns, width, row_height, cells,
    )?;
    style.validate(rows, columns)?;

    let refs = source_refs(state)?;
    let mut alloc = Allocator::new(state, limits, "table_style_resource_unavailable")?;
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
            // Independently derived equivalent of the editor's per-alignment
            // cache: one canonical donor per distinct alignment value.
            let mut cache: std::collections::BTreeMap<&'static str, String> =
                std::collections::BTreeMap::new();
            let mut ids = Vec::with_capacity(columns as usize);
            for align in aligns {
                let id = match cache.get(align.value()) {
                    Some(id) => id.clone(),
                    None => {
                        let id = alloc.ensure_para_pr(
                            &refs.para_pr,
                            align.value(),
                            style.create_resources,
                        )?;
                        cache.insert(align.value(), id.clone());
                        id
                    }
                };
                ids.push(id);
            }
            ids
        }
        None => vec![refs.para_pr.clone(); columns as usize],
    };
    alloc.finish(state)?;

    let ns = table_namespace(xml, paragraph)?;
    let (shape_id, first_pid) = fresh_ids(state, xml)?;
    let total_cells = u64::from(rows) * u64::from(columns);
    first_pid
        .checked_add((total_cells - 1) as u32)
        .ok_or_else(|| {
            unavailable(
                "table_insert_id_exhausted",
                "no unused numeric paragraph id range remains",
            )
        })?;
    let height = u64::from(rows) * u64::from(row_height);
    let height: u32 = height
        .try_into()
        .map_err(|_| request("table.insert total height exceeds the HWPUNIT range"))?;

    let mut widths = Vec::with_capacity(columns as usize);
    let share = width / columns;
    let remainder = width - share * columns;
    for c in 0..columns {
        widths.push(if c < remainder { share + 1 } else { share });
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
         <{p}:sz width=\"{width}\" widthRelTo=\"ABSOLUTE\" height=\"{height}\" \
         heightRelTo=\"ABSOLUTE\" protect=\"0\"/>\
         <{p}:pos treatAsChar=\"1\" affectLSpacing=\"0\" flowWithText=\"1\" \
         allowOverlap=\"0\" holdAnchorAndSO=\"0\" vertRelTo=\"PARA\" \
         horzRelTo=\"PARA\" vertAlign=\"TOP\" horzAlign=\"LEFT\" \
         vertOffset=\"0\" horzOffset=\"0\"/>\
         <{p}:outMargin left=\"0\" right=\"0\" top=\"0\" bottom=\"0\"/>\
         <{p}:inMargin left=\"{mx}\" right=\"{mx}\" top=\"{my}\" bottom=\"{my}\"/>"
    )
    .expect("String writes cannot fail");

    for r in 0..rows {
        write!(out, "<{p}:tr>").expect("String writes cannot fail");
        let is_header = r < header_rows;
        let cell_bf = if is_header {
            &header_border
        } else {
            &base_border
        };
        let cell_cp = if is_header { &header_char } else { &body_char };
        for c in 0..columns {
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
            .expect("String writes cannot fail");
            if text.is_empty() {
                write!(out, "<{p}:t/>").expect("String writes cannot fail");
            } else {
                write!(out, "<{p}:t>{}</{p}:t>", escape_text(text))
                    .expect("String writes cannot fail");
            }
            write!(
                out,
                "</{p}:run></{p}:p></{p}:subList>\
                 <{p}:cellAddr colAddr=\"{c}\" rowAddr=\"{r}\"/>\
                 <{p}:cellSpan colSpan=\"1\" rowSpan=\"1\"/>\
                 <{p}:cellSz width=\"{}\" height=\"{row_height}\"/>\
                 <{p}:cellMargin left=\"{mx}\" right=\"{mx}\" top=\"{my}\" bottom=\"{my}\"/>\
                 </{p}:tc>",
                widths[c as usize]
            )
            .expect("String writes cannot fail");
        }
        write!(out, "</{p}:tr>").expect("String writes cannot fail");
    }
    write!(out, "</{p}:tbl>").expect("String writes cannot fail");
    Ok(out.into_bytes())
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
             <hh:borderFills itemCnt=\"1\"><hh:borderFill id=\"1\">{NONE_EDGES}\
             </hh:borderFill></hh:borderFills>\
             <hh:charProperties itemCnt=\"1\"><hh:charPr id=\"0\"/></hh:charProperties>\
             <hh:paraProperties itemCnt=\"1\"><hh:paraPr id=\"0\"/></hh:paraProperties>\
             <hh:styles itemCnt=\"1\"><hh:style id=\"0\" paraPrIDRef=\"0\" \
             charPrIDRef=\"0\" type=\"PARA\"/></hh:styles></hh:refList></hh:head>"
        )
    }

    fn header_visible() -> String {
        format!(
            "<hh:head xmlns:hh=\"{NS_HH}\"><hh:refList>\
             <hh:borderFills itemCnt=\"2\">\
             <hh:borderFill id=\"1\">{NONE_EDGES}</hh:borderFill>\
             <hh:borderFill id=\"2\">{SOLID_EDGES}</hh:borderFill>\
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
        (state, XmlDoc::parse(section.as_bytes()).unwrap())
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
    fn exact_expected_bytes_for_one_cell() {
        let (state, doc) = package(&header(), &base_section());
        let p = paragraph(&doc);
        let out = build(
            &state,
            &doc,
            p,
            1,
            1,
            6000,
            1000,
            &[vec!["가<&".to_string()]],
        )
        .unwrap();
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
    fn blank_grid_from_a_document_without_tables() {
        let (state, doc) = package(&header(), &base_section());
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 2, 3, 6000, 1000, &[]).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(text.starts_with("<hp:tbl "));
        assert!(text.ends_with("</hp:tbl>"));
        let d = wrap("hp", &out);
        let (table, _) = d.iter().find(|(_, e)| e.local == "tbl").unwrap();
        assert_eq!(d.el(table).attr_value("rowCnt"), Some("2"));
        assert_eq!(d.el(table).attr_value("colCnt"), Some("3"));
        assert_eq!(d.iter().filter(|(_, e)| e.local == "tr").count(), 2);
        assert_eq!(d.iter().filter(|(_, e)| e.local == "tc").count(), 6);
        assert_eq!(d.iter().filter(|(_, e)| e.local == "t").count(), 6);
        let ids: BTreeSet<&str> = d
            .iter()
            .filter(|(_, e)| e.local == "p")
            .filter_map(|(_, e)| e.attr_value("id"))
            .collect();
        assert_eq!(ids, BTreeSet::from(["1", "2", "3", "4", "5", "6"]));
    }

    #[test]
    fn unicode_markup_and_prefix() {
        let body = "<hpx:p id=\"0\"><hpx:run charPrIDRef=\"0\"/></hpx:p>";
        let source = format!("<hs:sec xmlns:hs=\"{HS}\" xmlns:hpx=\"{NS_HP}\">{body}</hs:sec>");
        let (state, doc) = package(&header(), &source);
        let p = paragraph(&doc);
        let out = build(
            &state,
            &doc,
            p,
            1,
            2,
            6001,
            1200,
            &[vec!["<&\"한글😀".to_string(), "a&b".to_string()]],
        )
        .unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(text.starts_with("<hpx:tbl "));
        assert!(text.contains("<hpx:t>&lt;&amp;\"한글😀</hpx:t>"));
        assert!(text.contains("<hpx:t>a&amp;b</hpx:t>"));
        let d = wrap("hpx", &out);
        let widths: Vec<u32> = d
            .iter()
            .filter(|(_, e)| e.local == "cellSz")
            .map(|(_, e)| e.attr_value("width").unwrap().parse().unwrap())
            .collect();
        assert_eq!(widths, vec![3001, 3000]);
    }

    /// A default-namespace section is now supported: the expected root declares
    /// `xmlns:hp` locally with the anchor's native paragraph URI.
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
        let d = wrap("hp", &out);
        let (t, _) = d.iter().find(|(_, e)| e.local == "tbl").unwrap();
        assert_eq!(d.el(t).attr_value("rowCnt"), Some("1"));
    }

    /// A foreign `hp` binding in scope is shadowed inside the new table only.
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
        assert!(!text.contains(&format!("xmlns:hp=\"{foreign}\"")));
    }

    /// A default 2016 paragraph namespace gets that URI in the local declaration.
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

    /// A declared prefix still wins over a foreign `hp` binding: byte-identical
    /// to the existing prefixed path, with no local declaration.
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
    fn invalid_requests_are_rejected() {
        let (state, doc) = package(&header(), &base_section());
        let p = paragraph(&doc);
        for (rows, columns, width, height) in [
            (0, 1, 3000, 900),
            (1, 0, 3000, 900),
            (1, 1, 0, 900),
            (1, 1, 1_000_001, 900),
            (1, 1, 3000, 0),
            (1, 1, 3000, 1_000_001),
            (1, 3, 2, 900),
            (1, 1025, 3000, 900),
            (1025, 1, 3000, 900),
        ] {
            let err = build(&state, &doc, p, rows, columns, width, height, &[]).unwrap_err();
            assert_eq!(err.code(), Code::InvalidArgument);
        }
        for cells in [
            vec![vec!["a".to_string()], vec!["b".to_string()]],
            vec![
                vec!["a".to_string()],
                vec!["b".to_string(), "c".to_string()],
            ],
            vec![
                vec!["a".to_string(), "b".to_string()],
                vec!["c".to_string(), "d".to_string()],
                vec!["e".to_string(), "f".to_string()],
            ],
        ] {
            let err = build(&state, &doc, p, 2, 2, 3000, 900, &cells).unwrap_err();
            assert_eq!(err.code(), Code::InvalidArgument);
        }
        for text in ["tab\there", "line\nbreak", "ctl\u{1}"] {
            let err =
                build(&state, &doc, p, 1, 1, 3000, 900, &[vec![text.to_string()]]).unwrap_err();
            assert_eq!(err.code(), Code::InvalidArgument);
        }
        let err = build(&state, &doc, doc.elements().len(), 1, 1, 3000, 900, &[]).unwrap_err();
        assert_eq!(err.code(), Code::InvalidArgument);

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
    fn ids_scan_every_xml_part_not_only_section_names() {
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
                    name: "Contents/annex-body.xml".into(),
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
        let (table, _) = d.iter().find(|(_, e)| e.local == "tbl").unwrap();
        assert_eq!(d.el(table).attr_value("id"), Some("901"));
        let cell_p = d
            .iter()
            .find(|(_, e)| e.local == "p")
            .map(|(i, _)| i)
            .unwrap();
        assert_eq!(d.el(cell_p).attr_value("id"), Some("501"));
    }

    #[test]
    fn source_references_must_resolve_and_ids_stay_fresh() {
        let (state, doc) = package(&header_visible(), &base_section());
        let p = paragraph(&doc);
        let out = build(&state, &doc, p, 1, 1, 3000, 900, &[]).unwrap();
        let d = wrap("hp", &out);
        let (table, _) = d.iter().find(|(_, e)| e.local == "tbl").unwrap();
        assert_eq!(d.el(table).attr_value("borderFillIDRef"), Some("2"));

        let no_char = format!(
            "<hh:head xmlns:hh=\"{NS_HH}\"><hh:refList>\
             <hh:borderFills itemCnt=\"1\"><hh:borderFill id=\"1\">{NONE_EDGES}\
             </hh:borderFill></hh:borderFills>\
             <hh:paraProperties itemCnt=\"1\"><hh:paraPr id=\"0\"/></hh:paraProperties>\
             <hh:styles itemCnt=\"1\"><hh:style id=\"0\" paraPrIDRef=\"0\" \
             charPrIDRef=\"0\" type=\"PARA\"/></hh:styles></hh:refList></hh:head>"
        );
        let (state, doc) = package(&no_char, &base_section());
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
