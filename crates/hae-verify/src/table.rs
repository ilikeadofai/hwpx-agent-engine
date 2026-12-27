//! Request/source-only table verifier. No hae-model or hae-edit dependency.
use crate::style_resources::Allocator;
use crate::{
    attr, change, fail, hp, parse, patched, unsupported, CellFormat, Splice, VerifyOperation,
};
use hae_diag::{Limits, Result};
use hae_package::{PackageInfo, PackageState, NS_HC, NS_HH};
use hae_xml::XmlDoc;
use std::collections::{BTreeSet, VecDeque};

pub(crate) fn one(d: &XmlDoc, p: usize, name: &str) -> Result<usize> {
    let mut found = d
        .el(p)
        .children
        .iter()
        .copied()
        .filter(|&i| hp(d.el(i), name));
    let first = found
        .next()
        .ok_or_else(|| unsupported("table child missing"))?;
    if found.next().is_some() {
        return Err(unsupported("duplicate table child"));
    }
    Ok(first)
}
pub(crate) fn num(d: &XmlDoc, i: usize, a: &str) -> Result<u32> {
    let value = attr(d, i, a)?
        .value
        .parse::<u32>()
        .map_err(|_| fail("invalid table integer"))?;
    if value > 2147483647 {
        return Err(fail("table integer outside HWPUNIT range"));
    }
    Ok(value)
}
pub(crate) fn set(
    d: &XmlDoc,
    i: usize,
    a: &str,
    v: impl ToString,
    cuts: &mut Vec<Splice>,
) -> Result<()> {
    let original = attr(d, i, a)?;
    let want = v.to_string();
    if original.value != want {
        cuts.push((original.value_span.clone(), want.into_bytes()));
    }
    Ok(())
}
pub(crate) struct Region {
    pub(crate) element: usize,
    pub(crate) size: usize,
    pub(crate) y: usize,
    pub(crate) x: usize,
    pub(crate) dy: usize,
    pub(crate) dx: usize,
    pub(crate) width: u32,
    pub(crate) height: u32,
}
struct Source {
    table: usize,
    size: usize,
    regions: Vec<Region>,
    nc: usize,
    nr: usize,
}
pub(crate) fn tracks(
    regions: &[Region],
    count: usize,
    whole: Option<u32>,
    is_x: bool,
) -> Result<Vec<u32>> {
    // Prefix-coordinate constraint graph. Every known interval is an edge;
    // disconnected boundaries and contradictory cycles are refused.
    let mut graph = vec![Vec::<(usize, i64)>::new(); count + 1];
    if let Some(whole) = whole {
        graph[0].push((count, i64::from(whole)));
        graph[count].push((0, -i64::from(whole)));
    }
    for r in regions {
        let (a, b, v) = if is_x {
            (r.x, r.x + r.dx, r.width)
        } else {
            (r.y, r.y + r.dy, r.height)
        };
        graph[a].push((b, i64::from(v)));
        graph[b].push((a, -i64::from(v)));
    }
    let mut coord = vec![None; count + 1];
    coord[0] = Some(0i64);
    let mut queue = VecDeque::from([0]);
    while let Some(a) = queue.pop_front() {
        for &(b, delta) in &graph[a] {
            let v = coord[a].unwrap() + delta;
            match coord[b] {
                Some(old) if old != v => {
                    return Err(fail("inconsistent table dimension constraints"))
                }
                None => {
                    coord[b] = Some(v);
                    queue.push_back(b);
                }
                _ => {}
            }
        }
    }
    let coordinates = coord
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| unsupported("underdetermined merged track"))?;
    coordinates
        .windows(2)
        .map(|p| {
            let n = p[1] - p[0];
            if !(1..=2147483647).contains(&n) {
                Err(fail("non-positive table track"))
            } else {
                Ok(n as u32)
            }
        })
        .collect()
}
fn source(d: &XmlDoc, t: usize) -> Result<Source> {
    if !hp(d.el(t), "tbl") {
        return Err(fail("table operation requires tbl"));
    }
    let nr = num(d, t, "rowCnt")? as usize;
    let nc = num(d, t, "colCnt")? as usize;
    if !(1..=1024).contains(&nr) || !(1..=1024).contains(&nc) || num(d, t, "cellSpacing")? != 0 {
        return Err(unsupported("table grid limits or spacing"));
    }
    let size = one(d, t, "sz")?;
    let rows: Vec<_> = d
        .el(t)
        .children
        .iter()
        .copied()
        .filter(|&i| hp(d.el(i), "tr"))
        .collect();
    if rows.len() != nr {
        return Err(fail("table row count mismatch"));
    }
    let mut regions = vec![];
    for (y, &row) in rows.iter().enumerate() {
        for &c in &d.el(row).children {
            if !hp(d.el(c), "tc") || d.descendants(c).any(|i| hp(d.el(i), "tbl")) {
                return Err(unsupported("non-cell row or nested table"));
            }
            let address = one(d, c, "cellAddr")?;
            let span = one(d, c, "cellSpan")?;
            let size = one(d, c, "cellSz")?;
            let r = Region {
                element: c,
                size,
                y: num(d, address, "rowAddr")? as usize,
                x: num(d, address, "colAddr")? as usize,
                dy: num(d, span, "rowSpan")? as usize,
                dx: num(d, span, "colSpan")? as usize,
                width: num(d, size, "width")?,
                height: num(d, size, "height")?,
            };
            if r.y != y || r.dy == 0 || r.dx == 0 || r.y + r.dy > nr || r.x + r.dx > nc {
                return Err(fail("invalid cell bounds"));
            }
            regions.push(r);
        }
    }
    // Sweep row intervals independently instead of trusting a model occupancy map.
    for y in 0..nr {
        let mut intervals: Vec<_> = regions
            .iter()
            .filter(|r| r.y <= y && y < r.y + r.dy)
            .map(|r| (r.x, r.x + r.dx))
            .collect();
        intervals.sort_unstable();
        let mut end = 0;
        for (a, b) in intervals {
            if a != end {
                return Err(fail("table grid overlap/hole"));
            }
            end = b;
        }
        if end != nc {
            return Err(fail("incomplete table row"));
        }
    }
    Ok(Source {
        table: t,
        size,
        regions,
        nc,
        nr,
    })
}
fn source_tracks(d: &XmlDoc, s: &Source, is_x: bool) -> Result<Vec<u32>> {
    let rel = if is_x { "widthRelTo" } else { "heightRelTo" };
    if attr(d, s.size, rel)?.value != "ABSOLUTE" {
        return Err(unsupported("relative requested table extent"));
    }
    // Independently solve cell-minimum intervals; placement height is no edge.
    let extent = if is_x {
        Some(num(d, s.size, "width")?)
    } else {
        None
    };
    tracks(&s.regions, if is_x { s.nc } else { s.nr }, extent, is_x)
}
fn sum(values: &[u32]) -> Result<u32> {
    let mut n = 0u64;
    for &v in values {
        if v == 0 {
            return Err(fail("zero table dimension"));
        }
        n += u64::from(v);
    }
    if n > 2147483647 {
        return Err(fail("table dimension overflow"));
    }
    Ok(n as u32)
}
fn requested(values: Option<&[u32]>, same: Option<u32>, count: usize) -> Result<Vec<u32>> {
    let values = match (values, same) {
        (Some(v), None) if v.len() == count => v.to_vec(),
        (None, Some(v)) => vec![v; count],
        _ => return Err(fail("invalid track request shape")),
    };
    sum(&values)?;
    Ok(values)
}
fn enough(width: u32, height: u32, margin: [u32; 4]) -> Result<()> {
    if u64::from(margin[0]) + u64::from(margin[1]) >= u64::from(width)
        || u64::from(margin[2]) + u64::from(margin[3]) >= u64::from(height)
    {
        return Err(fail("cell extent is less than margin minimum"));
    }
    Ok(())
}
fn edges(d: &XmlDoc, e: usize) -> Result<[u32; 4]> {
    Ok([
        num(d, e, "left")?,
        num(d, e, "right")?,
        num(d, e, "top")?,
        num(d, e, "bottom")?,
    ])
}
fn cell_minimum(d: &XmlDoc, s: &Source, r: &Region, w: Option<u32>, h: Option<u32>) -> Result<()> {
    let m = match d.el(r.element).attr_value("hasMargin").unwrap_or("0") {
        "0" => one(d, s.table, "inMargin")?,
        "1" => one(d, r.element, "cellMargin")?,
        _ => return Err(fail("invalid cell margin flag")),
    };
    let margin = edges(d, m)?;
    if w.is_some_and(|w| u64::from(margin[0]) + u64::from(margin[1]) >= u64::from(w))
        || h.is_some_and(|h| u64::from(margin[2]) + u64::from(margin[3]) >= u64::from(h))
    {
        return Err(fail("requested cell extent is less than margin minimum"));
    }
    Ok(())
}
fn border_signature(d: &XmlDoc, i: usize) -> Result<Vec<u8>> {
    let outer = d.el(i).outer();
    let mut exclude = vec![attr(d, i, "id")?.value_span.clone()];
    for &c in &d.el(i).children {
        if d.el(c).is(NS_HC, "fillBrush") {
            exclude.push(d.el(c).outer());
        }
    }
    patched(
        d.raw(outer.clone()),
        exclude
            .into_iter()
            .map(|r| (r.start - outer.start..r.end - outer.start, vec![]))
            .collect(),
    )
}
fn background(d: &XmlDoc, i: usize) -> Option<String> {
    // The verifier must apply the same clone allowlist as the editor: one
    // attribute-free `hc:fillBrush` with one childless `hc:winBrush`, only
    // native `alpha`/`faceColor`/`hatchColor`/`hatchStyle`, hatch NONE/absent
    // and zero alpha. A foreign `x:alpha` is not a native alpha, so it fails
    // closed instead of being silently dropped by a later clone.
    let brushes: Vec<_> = d
        .el(i)
        .children
        .iter()
        .copied()
        .filter(|&c| d.el(c).is(NS_HC, "fillBrush"))
        .collect();
    match brushes.as_slice() {
        [] => Some("none".into()),
        [brush] => {
            if !d.el(*brush).attrs.is_empty() {
                return None;
            }
            let children = &d.el(*brush).children;
            if children.len() != 1 {
                return None;
            }
            let win = d.el(children[0]);
            if !win.is(NS_HC, "winBrush") || !win.children.is_empty() {
                return None;
            }
            for attr in &win.attrs {
                if attr.ns.is_some()
                    || !matches!(
                        attr.local.as_str(),
                        "alpha" | "faceColor" | "hatchColor" | "hatchStyle"
                    )
                {
                    return None;
                }
            }
            if win
                .attr_value("hatchStyle")
                .is_some_and(|value| !value.eq_ignore_ascii_case("NONE"))
            {
                return None;
            }
            if win.attr_value("alpha").is_some_and(|value| value != "0") {
                return None;
            }
            win.attr_value("faceColor").map(|value| {
                if value.eq_ignore_ascii_case("none") {
                    "none".into()
                } else {
                    value.to_ascii_uppercase()
                }
            })
        }
        _ => None,
    }
}
fn normalized_background(color: &str) -> Result<String> {
    if color.eq_ignore_ascii_case("none") {
        return Ok("none".into());
    }
    if color.len() != 7
        || !color.starts_with('#')
        || !color.bytes().skip(1).all(|b| b.is_ascii_hexdigit())
    {
        return Err(fail("invalid cell background"));
    }
    Ok(color.to_ascii_uppercase())
}

fn formatting(
    state: &mut PackageState,
    info: &PackageInfo,
    d: &XmlDoc,
    t: usize,
    c: usize,
    f: &CellFormat,
    limits: &Limits,
) -> Result<Vec<Splice>> {
    if f.border_fill_id.is_none()
        && f.background.is_none()
        && f.cell_margin.is_none()
        && f.vertical_align.is_none()
    {
        return Err(fail("empty cell format"));
    }
    if let Some(id) = &f.border_fill_id {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) || id.parse::<u32>().is_err() {
            return Err(fail("borderFillId must be a numeric header resource id"));
        }
    }
    let mut cuts = vec![];
    if f.border_fill_id.is_some() || f.background.is_some() {
        let requested_background = if f.create_resources {
            f.background.as_deref()
        } else {
            None
        };
        if let Some(background) = requested_background {
            let base = match f.border_fill_id.clone() {
                Some(id) => id,
                None => attr(d, c, "borderFillIDRef")?.value.clone(),
            };
            let color = normalized_background(background)?;
            let mut alloc = Allocator::new(state, limits, "background_resource_unavailable")?;
            let selected = alloc.ensure_border_fill(&base, &color, true)?;
            alloc.finish(state)?;
            set(d, c, "borderFillIDRef", selected, &mut cuts)?;
        } else {
            let h = parse(
                state,
                info.header.as_deref().ok_or_else(|| fail("no header"))?,
                limits,
            )?;
            let definitions: Vec<_> = h
                .iter()
                .filter(|(_, e)| e.is(NS_HH, "borderFill"))
                .map(|(i, _)| i)
                .collect();
            let mut ids = BTreeSet::new();
            for &i in &definitions {
                if !ids.insert(attr(&h, i, "id")?.value.as_str()) {
                    return Err(fail("duplicate borderFill"));
                }
            }
            let base = f
                .border_fill_id
                .as_deref()
                .unwrap_or(&attr(d, c, "borderFillIDRef")?.value);
            let source = *definitions
                .iter()
                .find(|&&i| h.el(i).attr_value("id") == Some(base))
                .ok_or_else(|| fail("missing borderFillId"))?;
            let selected = match &f.background {
                None => source,
                Some(color) => {
                    let color = normalized_background(color)?;
                    let signature = border_signature(&h, source)?;
                    let mut found = None;
                    for &i in &definitions {
                        if background(&h, i).as_deref() == Some(color.as_str())
                            && border_signature(&h, i)? == signature
                        {
                            found = Some(i);
                            break;
                        }
                    }
                    found.ok_or_else(|| unsupported("no existing background resource"))?
                }
            };
            set(
                d,
                c,
                "borderFillIDRef",
                &attr(&h, selected, "id")?.value,
                &mut cuts,
            )?;
        }
    }
    if let Some(align) = f.vertical_align {
        set(
            d,
            one(d, c, "subList")?,
            "vertAlign",
            align.token(),
            &mut cuts,
        )?;
    }
    if let Some(m) = &f.cell_margin {
        if m.left.is_none() && m.right.is_none() && m.top.is_none() && m.bottom.is_none() {
            return Err(fail("empty cellMargin"));
        }
        let grid = source(d, t)?;
        let region = grid
            .regions
            .iter()
            .find(|r| r.element == c)
            .ok_or_else(|| fail("cell absent"))?;
        let margin = one(d, c, "cellMargin")?;
        let mut v = edges(d, margin)?;
        for (index, (name, value)) in [
            ("left", m.left),
            ("right", m.right),
            ("top", m.top),
            ("bottom", m.bottom),
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(value) = value {
                if value > 2147483647 {
                    return Err(fail("margin overflow"));
                }
                v[index] = value;
                set(d, margin, name, value, &mut cuts)?;
            }
        }
        enough(region.width, region.height, v)?;
        match d.el(c).attr("hasMargin") {
            Some(_) => set(d, c, "hasMargin", 1, &mut cuts)?,
            // An omitted flag reads as 0, so the request has to add it: as the
            // last attribute, right before the `>` of the cell's start tag.
            None => {
                let tag = d.el(c).start.clone();
                if d.raw(tag.clone()).ends_with(b"/>") {
                    return Err(fail("cell has no content"));
                }
                cuts.push((tag.end - 1..tag.end - 1, br#" hasMargin="1""#.to_vec()));
            }
        }
    }
    Ok(cuts)
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn check(
    state: &mut PackageState,
    info: &PackageInfo,
    entry: &str,
    d: &XmlDoc,
    target: usize,
    op: &VerifyOperation,
    limits: &Limits,
) -> Result<Option<usize>> {
    let t = if hp(d.el(target), "tbl") {
        target
    } else if hp(d.el(target), "tc") {
        d.ancestors(target)
            .find(|&i| hp(d.el(i), "tbl"))
            .ok_or_else(|| fail("cell not in table"))?
    } else {
        return Err(fail("wrong table/cell target kind"));
    };
    let cuts = if let VerifyOperation::CellSetFormat { format, .. } = op {
        if !hp(d.el(target), "tc") {
            return Err(fail("format target not cell"));
        }
        formatting(state, info, d, t, target, format, limits)?
    } else {
        let s = source(d, t)?;
        let mut w = vec![];
        let mut h = vec![];
        match op {
            VerifyOperation::TableSetColumnWidths { widths, width, .. } => {
                if t != target {
                    return Err(fail("column target not table"));
                }
                w = requested(widths.as_deref(), *width, source_tracks(d, &s, true)?.len())?;
            }
            VerifyOperation::TableSetRowHeights {
                heights, height, ..
            } => {
                if t != target {
                    return Err(fail("row target not table"));
                }
                h = requested(
                    heights.as_deref(),
                    *height,
                    source_tracks(d, &s, false)?.len(),
                )?;
            }
            VerifyOperation::CellSetSize { width, height, .. } => {
                if width.is_none() && height.is_none() {
                    return Err(fail("empty cell size"));
                }
                let cell = s
                    .regions
                    .iter()
                    .find(|r| r.element == target)
                    .ok_or_else(|| fail("size target not cell"))?;
                if cell.dx != 1 || cell.dy != 1 {
                    return Err(unsupported("merged cell direct size"));
                }
                if let Some(v) = width {
                    w = source_tracks(d, &s, true)?;
                    w[cell.x] = *v;
                }
                if let Some(v) = height {
                    h = source_tracks(d, &s, false)?;
                    h[cell.y] = *v;
                }
            }
            _ => return Err(fail("wrong table operation")),
        }
        let mut changes = vec![];
        let width = if w.is_empty() {
            num(d, s.size, "width")?
        } else {
            sum(&w)?
        };
        let height = if h.is_empty() {
            num(d, s.size, "height")?
        } else {
            sum(&h)?
        };
        for r in &s.regions {
            let cw = if w.is_empty() {
                None
            } else {
                Some(sum(&w[r.x..r.x + r.dx])?)
            };
            let ch = if h.is_empty() {
                None
            } else {
                Some(sum(&h[r.y..r.y + r.dy])?)
            };
            cell_minimum(
                d,
                &s,
                r,
                cw.filter(|&v| v != r.width),
                ch.filter(|&v| v != r.height),
            )?;
            if let Some(cw) = cw {
                set(d, r.size, "width", cw, &mut changes)?;
            }
            if let Some(ch) = ch {
                set(d, r.size, "height", ch, &mut changes)?;
            }
        }
        if !w.is_empty() {
            set(d, s.size, "width", width, &mut changes)?;
        }
        if !h.is_empty() {
            set(d, s.size, "height", height, &mut changes)?;
        }
        changes
    };
    if cuts.is_empty() {
        return Ok(None);
    }
    change(state, entry, d, cuts)?;
    Ok(Some(t))
}
