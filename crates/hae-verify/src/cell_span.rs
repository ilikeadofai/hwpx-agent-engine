//! Request/source-only verifier of `cell.merge` and `cell.split`.
//!
//! The expected table is derived from the pre-request XML and the request
//! alone; no editor plan, node id or node-set declaration is read. The rules
//! are those of docs/decisions/cell-merge-split-2026-12-26.md, implemented
//! separately from the editor.
use crate::table::{one, set, tracks, Region};
use crate::table_structure::{grid, plain_cell, splice, Grid, Outcome, Remap, Tc};
use crate::{change, fail, hp, logical_children, stable_path, unsupported};
use crate::{MergeContent, Splice, VerifyOperation};
use hae_diag::{Limits, Result};
use hae_package::{PackageInfo, PackageState};
use hae_xml::{Item, XmlDoc};
use std::collections::{BTreeMap, BTreeSet};

fn kids<'a>(d: &'a XmlDoc, i: usize, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    let all = d.el(i).children.iter().copied();
    all.filter(move |&c| hp(d.el(c), name))
}

/// Character data or markup among the direct content of `i` that is more than
/// indentation. In `hp:t` every character is text.
fn direct_data(d: &XmlDoc, i: usize) -> bool {
    let text = hp(d.el(i), "t");
    d.el(i).items.iter().any(|item| match item {
        Item::Element(_) => false,
        Item::Text { text: s, .. } if text => !s.is_empty(),
        Item::Text { text: s, .. } => s.chars().any(|c| !c.is_whitespace()),
        Item::Ref { .. } | Item::CData { .. } | Item::Comment(_) | Item::Pi(_) => true,
    })
}

/// A paragraph made of nothing but empty runs, empty text and layout cache.
fn blank_paragraph(d: &XmlDoc, p: usize) -> bool {
    !direct_data(d, p)
        && d.descendants(p).all(|i| {
            let e = d.el(i);
            let known = hp(e, "run") || hp(e, "t") || hp(e, "linesegarray") || hp(e, "lineseg");
            known && !direct_data(d, i)
        })
}

/// The cell's paragraphs, or `None` when it holds anything beside its five
/// known parts and the paragraphs of its text area.
fn cell_paragraphs(d: &XmlDoc, tc: usize) -> (Vec<usize>, bool) {
    let mut ps = Vec::new();
    let mut tidy = !direct_data(d, tc);
    for &c in &d.el(tc).children {
        let e = d.el(c);
        if hp(e, "subList") {
            tidy &= !direct_data(d, c);
            for &p in &e.children {
                if hp(d.el(p), "p") {
                    ps.push(p);
                } else {
                    tidy = false;
                }
            }
        } else {
            tidy &=
                hp(e, "cellAddr") || hp(e, "cellSpan") || hp(e, "cellSz") || hp(e, "cellMargin");
        }
    }
    (ps, tidy)
}

fn title(d: &XmlDoc, c: &Tc) -> bool {
    !matches!(d.el(c.el).attr_value("header"), None | Some("0"))
}

fn binds_names(d: &XmlDoc, i: usize) -> bool {
    d.el(i).attrs.iter().any(|a| a.qname.starts_with("xmlns"))
}

/// New cells one split may ask for.
const SPLIT_LIMIT: usize = 1024;

/// Heights of rows `from..to`. A row's own single-row cells decide; without
/// one the whole table's heights must form one consistent system.
fn heights(g: &Grid, from: usize, to: usize) -> Result<Vec<u32>> {
    let mut known: BTreeMap<usize, u32> = BTreeMap::new();
    for c in g.tcs.iter().filter(|c| c.rs == 1) {
        let h = known.entry(c.row).or_insert(c.h);
        *h = (*h).max(c.h);
    }
    if let Some(found) = (from..to).map(|r| known.get(&r).copied()).collect() {
        return Ok(found);
    }
    Ok(system(g)?[from..to].to_vec())
}

/// Every row height as implied by all cells together.
fn system(g: &Grid) -> Result<Vec<u32>> {
    let regions: Vec<Region> = g
        .tcs
        .iter()
        .map(|c| Region {
            element: c.el,
            size: 0,
            y: c.row,
            x: c.col,
            dy: c.rs,
            dx: c.cs,
            width: c.w,
            height: c.h,
        })
        .collect();
    tracks(&regions, g.nr, None, false)
}

fn sum(values: &[u32]) -> Result<u32> {
    u32::try_from(values.iter().map(|&v| u64::from(v)).sum::<u64>())
        .ok()
        .filter(|&v| v <= 2147483647)
        .ok_or_else(|| fail("merged cell size overflow"))
}

fn resize(
    d: &XmlDoc,
    c: &Tc,
    (dy, dx): (usize, usize),
    (w, h): (u32, u32),
    cuts: &mut Vec<Splice>,
) -> Result<()> {
    let span = one(d, c.el, "cellSpan")?;
    set(d, span, "rowSpan", dy, cuts)?;
    set(d, span, "colSpan", dx, cuts)?;
    let size = one(d, c.el, "cellSz")?;
    set(d, size, "width", w, cuts)?;
    set(d, size, "height", h, cuts)
}

fn identity(d: &XmlDoc, table: usize) -> Remap {
    let children = (0..logical_children(d, table).len()).map(Some).collect();
    Remap {
        table: stable_path(d, table),
        children,
        ..Remap::default()
    }
}

pub(crate) fn check(
    state: &mut PackageState,
    info: &PackageInfo,
    entry: &str,
    d: &XmlDoc,
    target: usize,
    op: &VerifyOperation,
    limits: &Limits,
) -> Result<Outcome> {
    match *op {
        VerifyOperation::CellMerge {
            row,
            col,
            row_span,
            col_span,
            content,
            ..
        } => merge(
            state,
            entry,
            d,
            target,
            [row, col, row_span, col_span],
            content,
        ),
        VerifyOperation::CellSplit { .. } => split(state, info, entry, d, target, limits),
        _ => Err(fail("not a cell span operation")),
    }
}

fn merge(
    state: &mut PackageState,
    entry: &str,
    d: &XmlDoc,
    table: usize,
    [row, col, dy, dx]: [usize; 4],
    content: MergeContent,
) -> Result<Outcome> {
    if !hp(d.el(table), "tbl") {
        return Err(fail("merge target is not a table"));
    }
    let g = grid(d, table, false)?;
    let bottom = row.checked_add(dy).filter(|&b| dy > 0 && b <= g.nr);
    let right = col.checked_add(dx).filter(|&r| dx > 0 && r <= g.nc);
    let (Some(bottom), Some(right)) = (bottom, right) else {
        return Err(fail("merge area outside the table"));
    };
    let (members, others): (Vec<&Tc>, Vec<&Tc>) = g
        .tcs
        .iter()
        .partition(|c| c.row < bottom && row < c.row + c.rs && c.col < right && col < c.col + c.cs);
    // The grid is covered exactly once, so the touched cells are inside the
    // area if and only if they are no larger than it.
    if members.iter().map(|c| c.rs * c.cs).sum::<usize>() != dy * dx {
        return Err(unsupported("merge area cuts a merged cell"));
    }
    let [keep, absorbed @ ..] = &members[..] else {
        return Err(fail("merge area covers no cell"));
    };
    if absorbed.is_empty() {
        return Err(fail("merge area is one cell already"));
    }
    if (keep.row, keep.col) != (row, col) {
        return Err(fail("merge area has no top-left cell"));
    }
    if absorbed.iter().any(|c| title(d, c) != title(d, keep)) {
        return Err(unsupported("merge mixes title and ordinary cells"));
    }
    let starts = |f: fn(&Tc) -> usize| -> BTreeSet<usize> { others.iter().map(|c| f(c)).collect() };
    let (ys, xs) = (starts(|c| c.row), starts(|c| c.col));
    if (row + 1..bottom).any(|y| !ys.contains(&y)) || (col + 1..right).any(|x| !xs.contains(&x)) {
        return Err(unsupported("merge leaves a row or column without a cell"));
    }
    let bare = |y: usize| !others.iter().any(|c| c.row == y && c.rs == 1);
    if dy > 1 && (row..bottom).any(bare) && system(&g).is_err() {
        return Err(unsupported("merge loses a row height"));
    }

    let mut text_deleted = false;
    let mut carried = Vec::new();
    for c in absorbed {
        let (ps, tidy) = cell_paragraphs(d, c.el);
        let full: Vec<usize> = ps.into_iter().filter(|&p| !blank_paragraph(d, p)).collect();
        let named = d.el(c.el).attr_value("name").is_some_and(|n| !n.is_empty());
        let holds = !tidy || !full.is_empty();
        match content {
            MergeContent::Refuse if holds => {
                return Err(fail("merge would drop content without permission"))
            }
            MergeContent::Refuse | MergeContent::Append if named => {
                return Err(fail("merge would drop a cell name without permission"))
            }
            MergeContent::Refuse => {}
            MergeContent::Append if !tidy => {
                return Err(unsupported("content outside the paragraphs of a cell"))
            }
            MergeContent::Append => carried.extend(full),
            MergeContent::Discard => {
                if holds {
                    text_deleted |= plain_cell(d, c.el)?;
                }
            }
        }
    }

    let mut remap = identity(d, table);
    let mut cuts: Vec<Splice> = Vec::new();
    if !carried.is_empty() {
        for c in &members {
            let row_of = d.el(c.el).parent.ok_or_else(|| fail("cell has no row"))?;
            if binds_names(d, c.el)
                || binds_names(d, row_of)
                || kids(d, c.el, "subList").any(|l| binds_names(d, l))
            {
                return Err(unsupported("moved paragraph changes its namespace scope"));
            }
        }
        let list = one(d, keep.el, "subList")?;
        let (own, tidy) = cell_paragraphs(d, keep.el);
        let (Some(&last), true) = (own.last(), tidy) else {
            return Err(unsupported("surviving cell has no plain paragraph list"));
        };
        let home = stable_path(d, list);
        let mut bytes = Vec::new();
        for (n, &p) in (own.len()..).zip(&carried) {
            bytes.extend_from_slice(d.raw(d.el(p).outer()));
            let mut to = home.clone();
            to.push(n);
            remap.moved.insert(stable_path(d, p), to);
            text_deleted |= d
                .descendants(p)
                .any(|i| hp(d.el(i), "t") && !d.el(i).inner().is_empty());
        }
        let end = d.el(last).outer().end;
        cuts.push((end..end, bytes));
    }
    let size = (
        sum(&g.widths(d)?[col..right])?,
        sum(&heights(&g, row, bottom)?)?,
    );
    resize(d, keep, (dy, dx), size, &mut cuts)?;
    let gone: BTreeSet<usize> = absorbed.iter().map(|c| c.el).collect();
    cuts.extend(gone.iter().map(|&tc| (d.el(tc).outer(), Vec::new())));
    for &(tr, at) in &g.trs[row..bottom] {
        let mut next = 0..;
        let places = d.el(tr).children.iter();
        let places = places.map(|tc| if gone.contains(tc) { None } else { next.next() });
        remap.cells.insert(at, places.collect());
    }
    change(state, entry, d, cuts)?;
    Ok(Outcome {
        table: remap.table.clone(),
        remap,
        text_deleted,
    })
}

/// Bytes of one new single cell taken from the merged cell `c`.
fn fragment(
    d: &XmlDoc,
    c: &Tc,
    (row, col): (usize, usize),
    size: (u32, u32),
    shape: Option<&str>,
) -> Result<Vec<u8>> {
    let mut cuts: Vec<Splice> = Vec::new();
    if let Some(name) = d.el(c.el).attr("name").filter(|n| !n.value.is_empty()) {
        cuts.push((name.value_span.clone(), Vec::new()));
    }
    let address = one(d, c.el, "cellAddr")?;
    set(d, address, "rowAddr", row, &mut cuts)?;
    set(d, address, "colAddr", col, &mut cuts)?;
    resize(d, c, (1, 1), size, &mut cuts)?;
    let list = one(d, c.el, "subList")?;
    let p = kids(d, list, "p")
        .next()
        .filter(|&p| d.el(p).end.is_some() && d.el(list).end.is_some())
        .ok_or_else(|| unsupported("merged cell has no open paragraph"))?;
    let run = kids(d, p, "run")
        .next()
        .filter(|&r| !binds_names(d, r))
        .ok_or_else(|| unsupported("merged cell's first paragraph has no plain run"))?;
    let chars = &crate::attr(d, run, "charPrIDRef")?.value;
    let mut body = crate::paragraph_structure::opening(d, p, shape)?;
    for piece in [
        "<",
        &d.el(run).qname,
        " charPrIDRef=\"",
        &hae_xml::escape_attr(chars),
        "\"/></",
        &d.el(p).qname,
        ">",
    ] {
        body.extend_from_slice(piece.as_bytes());
    }
    cuts.push((d.el(list).inner(), body));
    let whole = d.el(c.el).outer();
    splice(d.raw(whole.clone()), whole.start, cuts)
}

fn split(
    state: &mut PackageState,
    info: &PackageInfo,
    entry: &str,
    d: &XmlDoc,
    tc: usize,
    limits: &Limits,
) -> Result<Outcome> {
    let table = d
        .ancestors(tc)
        .find(|&i| hp(d.el(i), "tbl"))
        .filter(|_| hp(d.el(tc), "tc"))
        .ok_or_else(|| fail("split target is not a table cell"))?;
    let g = grid(d, table, false)?;
    let c = g
        .tcs
        .iter()
        .find(|c| c.el == tc)
        .ok_or_else(|| fail("cell is not in its table's grid"))?;
    if c.rs * c.cs == 1 {
        return Err(fail("cell is not merged"));
    }
    if c.rs * c.cs - 1 > SPLIT_LIMIT {
        return Err(unsupported(format!(
            "split adds more than {SPLIT_LIMIT} cells"
        )));
    }
    let (ps, _) = cell_paragraphs(d, tc);
    if d.el(tc).children.iter().any(|&i| {
        !["subList", "cellAddr", "cellSpan", "cellSz", "cellMargin"]
            .iter()
            .any(|n| hp(d.el(i), n))
    }) {
        return Err(unsupported("merged cell has unknown parts"));
    }
    let first = *ps
        .first()
        .ok_or_else(|| unsupported("merged cell has no paragraph"))?;
    let widths = g.widths(d)?;
    let tall = heights(&g, c.row, c.row + c.rs)?;
    let shape = crate::format::created_shape(state, info, d, first, false, limits)?;
    let mut remap = identity(d, table);
    let mut cuts: Vec<Splice> = Vec::new();
    resize(d, c, (1, 1), (widths[c.col], tall[0]), &mut cuts)?;
    let right = c.col + c.cs;
    for (y, &h) in (c.row..).zip(&tall) {
        let mut bytes = Vec::new();
        let mut added = 0;
        for x in (c.col..right).filter(|&x| (y, x) != (c.row, c.col)) {
            bytes.extend(fragment(d, c, (y, x), (widths[x], h), shape.as_deref())?);
            added += 1;
        }
        let (tr, at) = g.trs[y];
        // New cells go before the first cell to their right, else last.
        let here: Vec<&Tc> = g.row(y).collect();
        let left = here.iter().filter(|t| t.col < right).count();
        let point = match (here.get(left), here.last()) {
            (Some(next), _) => d.el(next.el).outer().start,
            (None, Some(last)) => d.el(last.el).outer().end,
            (None, None) => d.el(tr).inner().start,
        };
        cuts.push((point..point, bytes));
        let places = (0..here.len()).map(|p| Some(p + if p < left { 0 } else { added }));
        remap.cells.insert(at, places.collect());
    }
    change(state, entry, d, cuts)?;
    Ok(Outcome {
        table: remap.table.clone(),
        remap,
        text_deleted: false,
    })
}
