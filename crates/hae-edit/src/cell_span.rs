//! `cell.merge` and `cell.split`: one rectangular area of a table becomes one
//! `hp:tc`, or a merged `hp:tc` becomes single cells again.
//!
//! What a merged cell looks like in real files, and the rules derived from it:
//! docs/decisions/cell-merge-split-2026-12-26.md. `hae-verify` re-derives every
//! byte from the request alone; this module plans splices and declares the
//! node change ([`TableRemap`]) the commit gate checks.
use crate::paragraph_structure::{anchor_enclosing_table, new_start_tag, page_break_free_shape};
use crate::table::{axis, child, gate, hp, parent_table, put, shape, unsupported, Cell};
use crate::table_structure::{
    column_widths, deletable_text, invalid, layout, merged_error, patch, Layout,
};
use crate::{CellSpanReport, CreatedNode, Draft, Intent};
use hae_diag::{EngineError, Result};
use hae_model::cell_span::{declares_namespace, is_header_cell, CELL_PARTS, MAX_SPLIT_CELLS};
use hae_model::{stable_path, structural_children, Kind, Node, TableRemap};
use hae_xml::{escape_attr, Item, XmlDoc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

type Cut = (Range<usize>, Vec<u8>);

/// What happens to the content of cells absorbed by a merge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MergeContent {
    /// Refuse the merge when an absorbed cell has content.
    #[default]
    Refuse,
    /// Carry the paragraphs that have content into the surviving cell.
    Append,
    /// Delete the content.
    Discard,
}

/// Whether anything other than an empty paragraph frame sits in `root`.
/// White space counts: it is text the author typed.
fn has_content(d: &XmlDoc, root: usize) -> bool {
    std::iter::once(root).chain(d.descendants(root)).any(|i| {
        let e = d.el(i);
        let frame = ["p", "run", "t", "linesegarray", "lineseg"]
            .iter()
            .any(|n| hp(d, i, n));
        !frame
            || e.items.iter().any(|item| match item {
                Item::Element(_) => false,
                Item::Text { text, .. } => {
                    !text.is_empty() && (e.local == "t" || !text.trim().is_empty())
                }
                _ => true,
            })
    })
}

/// Paragraphs of a cell in document order.
fn paragraphs(d: &XmlDoc, tc: usize) -> Vec<usize> {
    let lists = d.el(tc).children.iter().filter(|&&c| hp(d, c, "subList"));
    lists
        .flat_map(|&l| d.el(l).children.iter().copied())
        .filter(|&p| hp(d, p, "p"))
        .collect()
}

/// Content of a cell that is not in one of its paragraphs. No such content is
/// known in real files, so it cannot be carried over.
fn has_loose_content(d: &XmlDoc, tc: usize) -> bool {
    let stray = |i: usize| {
        d.el(i).items.iter().any(|item| match item {
            Item::Element(_) => false,
            Item::Text { text, .. } => !text.trim().is_empty(),
            _ => true,
        })
    };
    let e = d.el(tc);
    stray(tc)
        || e.children.iter().any(|&c| {
            !CELL_PARTS.iter().any(|n| hp(d, c, n))
                || hp(d, c, "subList")
                    && (stray(c) || d.el(c).children.iter().any(|&p| !hp(d, p, "p")))
        })
}

fn cells_error(
    reason: &str,
    message: &str,
    cells: &[&Cell],
    g: &Layout,
    text: impl Fn(&Cell) -> Option<String>,
) -> EngineError {
    unsupported(reason, message).with_detail(json!({
        "cells": cells.iter().take(16).map(|c| {
            let mut v = json!({
                "nodeId": g.ids.get(&c.el),
                "row": c.row, "col": c.col, "rowSpan": c.rs, "colSpan": c.cs,
            });
            if let Some(t) = text(c) {
                v["textPreview"] = json!(t);
            }
            v
        }).collect::<Vec<_>>(),
        "cellCount": cells.len(),
    }))
}

/// Heights of `rows`: the largest height among the row's own single-row cells.
/// A row that only has cells reaching into other rows gets its height from the
/// differences, and only when every height in the table agrees.
fn row_heights(g: &Layout, rows: Range<usize>) -> Result<Vec<u32>> {
    let own: Option<Vec<u32>> = rows
        .clone()
        .map(|r| {
            g.by_row[r]
                .iter()
                .map(|&i| &g.cells[i])
                .filter(|c| c.rs == 1)
                .map(|c| c.h)
                .max()
        })
        .collect();
    match own {
        Some(h) => Ok(h),
        None => axis(&g.cells, g.rows, None, false)
            .map(|h| h[rows].to_vec())
            .map_err(|_| {
                unsupported(
                    "row_height_undetermined",
                    "the height of a covered row cannot be determined from the other cells",
                )
            }),
    }
}

fn total(values: &[u32]) -> Result<u32> {
    let sum: u64 = values.iter().map(|&v| u64::from(v)).sum();
    if sum > i32::MAX as u64 {
        return Err(shape("cell size would leave the valid range"));
    }
    Ok(sum as u32)
}

/// Table, its layout and the node ids of its cells, after the shared gates.
fn open(d: &Draft, table: &Node) -> Result<Layout> {
    let members = d.doc.nodes.iter().filter(|n| {
        matches!(n.kind, Kind::Paragraph | Kind::Cell) && d.doc.is_descendant(n, &table.id)
    });
    for n in members {
        d.doc.check_editable(n)?;
    }
    let mut g = layout(d.doc.doc_of(table), table.el, false)?;
    for n in d.doc.nodes.iter().filter(|n| n.entry == table.entry) {
        if n.kind == Kind::Cell {
            g.ids.insert(n.el, n.id.clone());
        }
    }
    Ok(g)
}

/// Structural positions of the table's children, all staying where they are.
fn unmoved(d: &XmlDoc, table: usize) -> Vec<Option<usize>> {
    (0..structural_children(d, table).len()).map(Some).collect()
}

/// Splice, move the layout-cache anchors and report.
#[allow(clippy::too_many_arguments)]
fn commit(
    d: &mut Draft,
    command: &str,
    table: &Node,
    survivor: &str,
    (row, col): (usize, usize),
    (row_span, col_span): (usize, usize),
    cuts: Vec<Cut>,
    remap: TableRemap,
    moved: Vec<String>,
    content: Option<MergeContent>,
) -> Result<()> {
    let path = d.doc.doc_of(table).path(table.el);
    let delta = d.splice_structural(&table.entry, cuts, &remap)?;
    if let Some(a) = d.anchors.get_mut(&table.entry) {
        a.1.retain(|id| !delta.removed.contains(id));
    }
    anchor_enclosing_table(d, table)?;
    let created: Vec<CreatedNode> = delta
        .created
        .iter()
        .filter_map(|id| d.doc.node(id))
        .map(|n| {
            let addr = d.doc.cell_addr(n);
            CreatedNode {
                node_id: n.id.clone(),
                kind: n.kind.as_str(),
                row: addr.as_ref().map(|a| a.row as usize),
                col: addr.as_ref().map(|a| a.col as usize),
            }
        })
        .collect();
    d.changed.push(table.id.clone());
    d.changed.push(survivor.to_string());
    d.changed.extend(delta.created);
    d.changed.extend(moved.iter().cloned());
    d.cell_spans.push(CellSpanReport {
        command: command.into(),
        table: table.id.clone(),
        cell: survivor.to_string(),
        row,
        col,
        row_span,
        col_span,
        created,
        removed: delta.removed,
        moved,
    });
    d.intents.push(Intent::CellSpan {
        command: command.into(),
        entry: table.entry.clone(),
        path,
        row,
        col,
        row_span,
        col_span,
        content,
    });
    Ok(())
}

pub(crate) fn merge(
    d: &mut Draft,
    target: &str,
    (row, col): (usize, usize),
    (row_span, col_span): (usize, usize),
    content: MergeContent,
) -> Result<()> {
    let table = d.node(target, Some(Kind::Table))?;
    gate(d.doc.cell_merge_block_reason(&table))?;
    let g = open(d, &table)?;
    let xml = d.doc.doc_of(&table).clone();
    let inside =
        |from: usize, span: usize, lines: usize| span > 0 && from < lines && span <= lines - from;
    if !inside(row, row_span, g.rows) || !inside(col, col_span, g.cols) {
        return Err(invalid(
            "merge_range_out_of_table",
            format!(
                "the area must lie inside the {} x {} table (addresses are 0-based, spans at least 1)",
                g.rows, g.cols
            ),
        ));
    }
    let (rows, cols) = (row..row + row_span, col..col + col_span);
    let area: Vec<&Cell> = g
        .cells
        .iter()
        .filter(|c| {
            c.row < rows.end
                && c.row + c.rs > rows.start
                && c.col < cols.end
                && c.col + c.cs > cols.start
        })
        .collect();
    let cut: Vec<&Cell> = area
        .iter()
        .copied()
        .filter(|c| {
            c.row < rows.start
                || c.row + c.rs > rows.end
                || c.col < cols.start
                || c.col + c.cs > cols.end
        })
        .collect();
    if !cut.is_empty() {
        return Err(merged_error(
            "merge_cuts_merged_cell",
            "the area covers only part of a merged cell",
            cut,
            &g.ids,
        ));
    }
    // Cells come row by row, so the first one is the top-left cell.
    let (survivor, absorbed) = (area[0], &area[1..]);
    if absorbed.is_empty() {
        return Err(invalid(
            "merge_single_cell",
            "the area is one cell already; name at least two cells",
        ));
    }
    let header = is_header_cell(&xml, survivor.el);
    let mixed: Vec<&Cell> = absorbed
        .iter()
        .copied()
        .filter(|c| is_header_cell(&xml, c.el) != header)
        .collect();
    if !mixed.is_empty() {
        return Err(cells_error(
            "merge_mixes_header_cells",
            "title cells (header) and ordinary cells cannot become one cell",
            &mixed,
            &g,
            |_| None,
        ));
    }
    let gone: BTreeSet<usize> = absorbed.iter().map(|c| c.el).collect();
    let left = || g.cells.iter().filter(|c| !gone.contains(&c.el));
    let row_starts: BTreeSet<usize> = left().map(|c| c.row).collect();
    let col_starts: BTreeSet<usize> = left().map(|c| c.col).collect();
    if let Some(r) = rows.clone().find(|r| !row_starts.contains(r)) {
        return Err(unsupported(
            "merge_leaves_empty_row",
            "the merge would leave a table row in which no cell starts",
        )
        .with_detail(json!({"row": r})));
    }
    if let Some(c) = cols.clone().find(|c| !col_starts.contains(c)) {
        return Err(unsupported(
            "merge_leaves_empty_column",
            "the merge would leave a table column in which no cell starts, so its width would be lost",
        )
        .with_detail(json!({"column": c})));
    }
    let heights = row_heights(&g, rows.clone())?;
    // The merged cell reaches over several rows, so it tells the height of none
    // of them. A row that loses its last single-row cell keeps a height only
    // when all heights in the table agree.
    let told: BTreeSet<usize> = left()
        .filter(|c| c.rs == 1 && c.el != survivor.el)
        .map(|c| c.row)
        .collect();
    let untold = rows.clone().find(|r| !told.contains(r));
    if let Some(r) = untold.filter(|_| row_span > 1 && axis(&g.cells, g.rows, None, false).is_err())
    {
        return Err(unsupported(
            "merge_loses_row_height",
            "no cell outside the area tells the height of a covered row and the table's heights disagree, so the height would be lost and the merge could not be split again",
        )
        .with_detail(json!({"row": r})));
    }
    let holding: Vec<&Cell> = absorbed
        .iter()
        .copied()
        .filter(|c| {
            has_loose_content(&xml, c.el)
                || paragraphs(&xml, c.el).iter().any(|&p| has_content(&xml, p))
        })
        .collect();
    let preview = |c: &Cell| {
        let id = g.ids.get(&c.el)?;
        let text = d.doc.node_text(d.doc.node(id)?);
        Some(text.chars().take(40).collect::<String>())
    };
    if content == MergeContent::Refuse && !holding.is_empty() {
        return Err(cells_error(
            "merge_would_drop_content",
            "cells other than the top-left one have content; use content \"append\" to keep it or \"discard\" to delete it",
            &holding,
            &g,
            preview,
        ));
    }
    if content != MergeContent::Discard {
        let named: Vec<&Cell> = absorbed
            .iter()
            .copied()
            .filter(|c| {
                xml.el(c.el)
                    .attr_value("name")
                    .is_some_and(|v| !v.is_empty())
            })
            .collect();
        if !named.is_empty() {
            return Err(cells_error(
                "merge_would_drop_cell_name",
                "a cell other than the top-left one has a field name (name), which only content \"discard\" may delete",
                &named,
                &g,
                preview,
            ));
        }
    }

    let mut cuts: Vec<Cut> = Vec::new();
    let mut carried: Vec<usize> = Vec::new();
    match content {
        MergeContent::Refuse => {}
        MergeContent::Append => {
            if holding.iter().any(|c| has_loose_content(&xml, c.el)) {
                return Err(cells_error(
                    "merge_content_unsupported",
                    "an absorbed cell has content outside its paragraphs, which cannot be moved",
                    &holding,
                    &g,
                    preview,
                ));
            }
            for c in absorbed {
                let with = paragraphs(&xml, c.el).into_iter();
                carried.extend(with.filter(|&p| has_content(&xml, p)));
            }
        }
        MergeContent::Discard => {
            for c in &holding {
                d.prv_extra |= deletable_text(&xml, c.el)?;
            }
        }
    }
    let mut moved_paths = BTreeMap::new();
    if !carried.is_empty() {
        let bindings = |c: &Cell| {
            let own = xml.el(c.el).children.iter().copied();
            own.filter(|&l| hp(&xml, l, "subList"))
                .chain([c.el])
                .chain(xml.el(c.el).parent)
                .any(|i| declares_namespace(&xml, i))
        };
        if area.iter().any(|c| bindings(c)) {
            return Err(unsupported(
                "merge_content_unsupported",
                "a cell declares XML namespaces of its own, so its paragraphs cannot be moved",
            ));
        }
        let list = child(&xml, survivor.el, "subList").map_err(|_| {
            unsupported(
                "cell_template_unsupported",
                "the top-left cell has no single text area",
            )
        })?;
        let last = xml.el(list).children.last().copied();
        let (Some(last), false) = (last, has_loose_content(&xml, survivor.el)) else {
            return Err(unsupported(
                "cell_template_unsupported",
                "the top-left cell has no plain paragraph list",
            ));
        };
        let at = xml.el(last).outer().end;
        let mut blob = Vec::new();
        let to = stable_path(&xml, list);
        let count = xml.el(list).children.len();
        for (k, &p) in carried.iter().enumerate() {
            blob.extend_from_slice(xml.raw(xml.el(p).outer()));
            moved_paths.insert(stable_path(&xml, p), [&to[..], &[count + k]].concat());
            d.prv_extra |= std::iter::once(p)
                .chain(xml.descendants(p))
                .any(|i| hp(&xml, i, "t") && !xml.el(i).inner().is_empty());
        }
        cuts.push((at..at, blob));
    }

    let widths = column_widths(&xml, &g)?;
    let span = child(&xml, survivor.el, "cellSpan")?;
    put(&xml, span, "colSpan", col_span, &mut cuts)?;
    put(&xml, span, "rowSpan", row_span, &mut cuts)?;
    put(&xml, survivor.sz, "width", total(&widths[cols])?, &mut cuts)?;
    put(&xml, survivor.sz, "height", total(&heights)?, &mut cuts)?;
    for &tc in &gone {
        cuts.push((xml.el(tc).outer(), Vec::new()));
    }
    let mut cells = BTreeMap::new();
    for r in rows {
        let mut kept = 0;
        let map = g.by_row[r].iter().map(|&i| {
            (!gone.contains(&g.cells[i].el)).then(|| {
                kept += 1;
                kept - 1
            })
        });
        cells.insert(g.tr_pos[r], map.collect());
    }
    let ids: BTreeMap<usize, &String> = d
        .doc
        .nodes
        .iter()
        .filter(|n| n.entry == table.entry)
        .map(|n| (n.el, &n.id))
        .collect();
    let moved = carried.iter().map(|p| ids[p].clone()).collect();
    let id = ids[&survivor.el].clone();
    let remap = TableRemap {
        entry: table.entry.clone(),
        table: stable_path(&xml, table.el),
        children: unmoved(&xml, table.el),
        cells,
        moved: moved_paths,
    };
    commit(
        d,
        "cell.merge",
        &table,
        &id,
        (row, col),
        (row_span, col_span),
        cuts,
        remap,
        moved,
        Some(content),
    )
}

/// An empty single cell cloned from the merged cell `c`.
fn single_cell(
    d: &XmlDoc,
    c: &Cell,
    (row, col): (usize, usize),
    (width, height): (u32, u32),
    para_shape: Option<&str>,
) -> Result<Vec<u8>> {
    let mut cuts: Vec<Cut> = Vec::new();
    if d.el(c.el).attr("name").is_some() {
        put(d, c.el, "name", "", &mut cuts)?;
    }
    for (part, values) in [
        ("cellAddr", [("colAddr", col), ("rowAddr", row)]),
        ("cellSpan", [("colSpan", 1), ("rowSpan", 1)]),
        (
            "cellSz",
            [("width", width as usize), ("height", height as usize)],
        ),
    ] {
        let el = child(d, c.el, part)?;
        for (name, value) in values {
            put(d, el, name, value, &mut cuts)?;
        }
    }
    let template = || {
        unsupported(
            "cell_template_unsupported",
            "the cell has no plain paragraph",
        )
    };
    let find = |parent: usize, name: &str| {
        let mut all = d.el(parent).children.iter().copied();
        all.find(|&i| hp(d, i, name)).ok_or_else(template)
    };
    let list = child(d, c.el, "subList")?;
    let p = find(list, "p")?;
    let run = find(p, "run")?;
    let char_shape = d.el(run).attr_value("charPrIDRef").ok_or_else(template)?;
    let mut body = new_start_tag(d, p, para_shape);
    body.extend(
        format!(
            "<{} charPrIDRef=\"{}\"/></{}>",
            d.el(run).qname,
            escape_attr(char_shape),
            d.el(p).qname
        )
        .into_bytes(),
    );
    cuts.push((d.el(list).inner(), body));
    let outer = d.el(c.el).outer();
    patch(d.raw(outer.clone()), outer.start, cuts)
}

pub(crate) fn split(d: &mut Draft, target: &str) -> Result<()> {
    let node = d.node(target, Some(Kind::Cell))?;
    let reason = d.doc.cell_split_block_reason(&node);
    if let (Some("split_too_many_cells"), Some(a)) = (reason.as_deref(), d.doc.cell_addr(&node)) {
        return Err(unsupported(
            "split_too_many_cells",
            &format!("cell.split adds at most {MAX_SPLIT_CELLS} cells"),
        )
        .with_detail(json!({
            "newCells": u64::from(a.row_span) * u64::from(a.col_span) - 1,
            "limit": MAX_SPLIT_CELLS,
        })));
    }
    gate(reason)?;
    let table = parent_table(d, &node)?;
    let g = open(d, &table)?;
    let xml = d.doc.doc_of(&table).clone();
    let c = g
        .cells
        .iter()
        .find(|c| c.el == node.el)
        .ok_or_else(|| shape("cell outside grid"))?;
    let widths = column_widths(&xml, &g)?;
    let heights = row_heights(&g, c.row..c.row + c.rs)?;
    let first = paragraphs(&xml, c.el);
    let first = *first
        .first()
        .ok_or_else(|| shape("cell has no paragraph"))?;
    // May add a paragraph shape to the header; the section stays as it is.
    let para_shape = page_break_free_shape(d, &xml, first)?;

    let mut cuts: Vec<Cut> = Vec::new();
    let span = child(&xml, c.el, "cellSpan")?;
    put(&xml, span, "colSpan", 1, &mut cuts)?;
    put(&xml, span, "rowSpan", 1, &mut cuts)?;
    put(&xml, c.sz, "width", widths[c.col], &mut cuts)?;
    put(&xml, c.sz, "height", heights[0], &mut cuts)?;
    let mut cells = BTreeMap::new();
    for (k, &height) in heights.iter().enumerate() {
        let r = c.row + k;
        let mut blob = Vec::new();
        let new = c.col + usize::from(k == 0)..c.col + c.cs;
        for x in new.clone() {
            blob.extend(single_cell(
                &xml,
                c,
                (r, x),
                (widths[x], height),
                para_shape.as_deref(),
            )?);
        }
        let in_row = &g.by_row[r];
        let before = in_row
            .iter()
            .take_while(|&&i| g.cells[i].col < c.col + c.cs)
            .count();
        let at = if let Some(&i) = in_row.get(before) {
            xml.el(g.cells[i].el).outer().start
        } else if let Some(&i) = in_row.last() {
            xml.el(g.cells[i].el).outer().end
        } else {
            xml.el(g.tr_el[r]).inner().start
        };
        cuts.push((at..at, blob));
        let map = (0..in_row.len()).map(|p| Some(if p < before { p } else { p + new.len() }));
        cells.insert(g.tr_pos[r], map.collect());
    }
    let remap = TableRemap {
        entry: table.entry.clone(),
        table: stable_path(&xml, table.el),
        children: unmoved(&xml, table.el),
        cells,
        moved: BTreeMap::new(),
    };
    commit(
        d,
        "cell.split",
        &table,
        &node.id,
        (c.row, c.col),
        (c.rs, c.cs),
        cuts,
        remap,
        Vec::new(),
        None,
    )
}
