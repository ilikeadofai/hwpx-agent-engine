//! Source preconditions of `cell.merge` and `cell.split`, shared by capability
//! discovery and the edit planner (docs/decisions/cell-merge-split-2026-12-26.md).
use crate::{is_hp, Document, Kind, Node};
use hae_xml::XmlDoc;

/// Slots the search for a mergeable area may visit. Ordinary tables answer on
/// the first pair; the bound only matters for huge interlocking merges.
const SCAN_BUDGET: usize = 4_000_000;

fn hp(d: &XmlDoc, i: usize, name: &str) -> bool {
    d.el(i).local == name && is_hp(d.el(i).ns.as_deref())
}
fn only(d: &XmlDoc, i: usize, name: &str) -> Option<usize> {
    let mut found = d.el(i).children.iter().copied().filter(|&c| hp(d, c, name));
    let first = found.next()?;
    found.next().is_none().then_some(first)
}
fn number(d: &XmlDoc, i: usize, name: &str) -> Option<usize> {
    d.el(i).attr_value(name)?.parse().ok()
}
/// Whether the element declares a namespace of its own.
pub fn declares_namespace(d: &XmlDoc, i: usize) -> bool {
    d.el(i)
        .attrs
        .iter()
        .any(|a| a.qname == "xmlns" || a.qname.starts_with("xmlns:"))
}
/// `hp:tc/@header` as a flag; absent means "0".
pub fn is_header_cell(d: &XmlDoc, tc: usize) -> bool {
    d.el(tc).attr_value("header").is_some_and(|v| v != "0")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Area {
    row: usize,
    col: usize,
    rows: usize,
    cols: usize,
}
struct Slot {
    area: Area,
    height: usize,
    header: bool,
}
/// A grid that passed the geometry predicate.
struct Grid {
    rows: usize,
    cols: usize,
    cells: Vec<Slot>,
    /// Cell index covering each slot, row-major.
    owner: Vec<usize>,
}

impl Grid {
    fn read(d: &XmlDoc, table: usize) -> Option<Self> {
        let rows = number(d, table, "rowCnt")?;
        let cols = number(d, table, "colCnt")?;
        let mut cells = Vec::new();
        let mut owner = vec![usize::MAX; rows.checked_mul(cols)?];
        for (y, &tr) in d
            .el(table)
            .children
            .iter()
            .filter(|&&c| hp(d, c, "tr"))
            .enumerate()
        {
            // The planner inserts into rows by position: a row must be open and
            // its cells in column order.
            d.el(tr).end.as_ref()?;
            let mut last = None;
            for &tc in &d.el(tr).children {
                let addr = only(d, tc, "cellAddr")?;
                let span = only(d, tc, "cellSpan")?;
                let area = Area {
                    row: number(d, addr, "rowAddr")?,
                    col: number(d, addr, "colAddr")?,
                    rows: number(d, span, "rowSpan")?,
                    cols: number(d, span, "colSpan")?,
                };
                if area.row != y || last.is_some_and(|l| area.col <= l) {
                    return None;
                }
                last = Some(area.col);
                for r in y..y + area.rows {
                    for c in area.col..area.col + area.cols {
                        *owner.get_mut(r * cols + c)? = cells.len();
                    }
                }
                cells.push(Slot {
                    area,
                    height: number(d, only(d, tc, "cellSz")?, "height")?,
                    header: is_header_cell(d, tc),
                });
            }
        }
        (!owner.contains(&usize::MAX)).then_some(Self {
            rows,
            cols,
            cells,
            owner,
        })
    }

    /// The smallest area made of whole cells that contains both cells, or
    /// `None` when the visit budget is used up.
    fn whole(&self, a: usize, b: usize, budget: &mut usize) -> Option<Area> {
        let join = |a: Area, b: Area| {
            let (row, col) = (a.row.min(b.row), a.col.min(b.col));
            Area {
                row,
                col,
                rows: (a.row + a.rows).max(b.row + b.rows) - row,
                cols: (a.col + a.cols).max(b.col + b.cols) - col,
            }
        };
        let mut area = join(self.cells[a].area, self.cells[b].area);
        loop {
            *budget = budget.checked_sub(area.rows * area.cols)?;
            let mut grown = area;
            for r in area.row..area.row + area.rows {
                for c in area.col..area.col + area.cols {
                    grown = join(grown, self.cells[self.owner[r * self.cols + c]].area);
                }
            }
            if grown == area {
                return Some(area);
            }
            area = grown;
        }
    }

    /// Whether every row and column still starts a cell when `area` becomes one
    /// cell, and the area does not mix title and ordinary cells.
    fn may_merge(&self, area: Area, row_starts: &[usize], col_starts: &[usize]) -> bool {
        let mut rows = vec![0usize; area.rows];
        let mut cols = vec![0usize; area.cols];
        let first = self.cells[self.owner[area.row * self.cols + area.col]].header;
        for r in 0..area.rows {
            for c in 0..area.cols {
                let cell = &self.cells[self.owner[(area.row + r) * self.cols + area.col + c]];
                if cell.header != first {
                    return false;
                }
                if (cell.area.row, cell.area.col) == (area.row + r, area.col + c) {
                    rows[r] += 1;
                    cols[c] += 1;
                }
            }
        }
        (1..area.rows).all(|r| row_starts[area.row + r] > rows[r])
            && (1..area.cols).all(|c| col_starts[area.col + c] > cols[c])
    }

    /// Any legal merge contains a cell and its right or lower neighbour, and
    /// the smallest whole area around that pair is then legal too.
    fn mergeable(&self) -> bool {
        let mut row_starts = vec![0usize; self.rows];
        let mut col_starts = vec![0usize; self.cols];
        for c in &self.cells {
            row_starts[c.area.row] += 1;
            col_starts[c.area.col] += 1;
        }
        let mut budget = SCAN_BUDGET;
        for (i, cell) in self.cells.iter().enumerate() {
            let a = cell.area;
            for (r, c) in [(a.row, a.col + a.cols), (a.row + a.rows, a.col)] {
                if r >= self.rows || c >= self.cols {
                    continue;
                }
                match self.whole(i, self.owner[r * self.cols + c], &mut budget) {
                    Some(area) if self.may_merge(area, &row_starts, &col_starts) => return true,
                    Some(_) => {}
                    None => return false,
                }
            }
        }
        false
    }

    /// Whether each covered row has a height: from its own single-row cells,
    /// or, for a row without one, from a table whose heights all agree.
    fn heights_known(&self, rows: std::ops::Range<usize>) -> bool {
        let mut own = vec![false; self.rows];
        for c in self.cells.iter().filter(|c| c.area.rows == 1) {
            own[c.area.row] = true;
        }
        own[rows].iter().all(|&k| k) || self.heights_agree()
    }

    fn heights_agree(&self) -> bool {
        let mut edge: Vec<Option<i64>> = vec![None; self.rows + 1];
        edge[0] = Some(0);
        loop {
            let mut progress = false;
            for c in &self.cells {
                let (a, b, h) = (c.area.row, c.area.row + c.area.rows, c.height as i64);
                match (edge[a], edge[b]) {
                    (Some(x), Some(y)) if y - x != h => return false,
                    (Some(x), None) => {
                        edge[b] = Some(x + h);
                        progress = true;
                    }
                    (None, Some(y)) => {
                        edge[a] = Some(y - h);
                        progress = true;
                    }
                    _ => {}
                }
            }
            if !progress {
                break;
            }
        }
        edge.windows(2)
            .all(|e| matches!((e[0], e[1]), (Some(a), Some(b)) if b > a))
    }
}

/// Children of `hp:tc` that a new cell copies or a merge replaces.
pub const CELL_PARTS: [&str; 5] = ["subList", "cellAddr", "cellSpan", "cellSz", "cellMargin"];

/// Whether new empty cells can be cloned from `tc`.
fn clonable(d: &XmlDoc, tc: usize) -> bool {
    let first = |i: usize, name: &str| d.el(i).children.iter().copied().find(|&c| hp(d, c, name));
    let Some(list) = only(d, tc, "subList") else {
        return false;
    };
    let Some(p) = first(list, "p") else {
        return false;
    };
    let Some(run) = first(p, "run") else {
        return false;
    };
    d.el(tc)
        .children
        .iter()
        .all(|&c| CELL_PARTS.iter().any(|n| hp(d, c, n)))
        && d.el(list).end.is_some()
        && d.el(p).end.is_some()
        && d.el(run).attr("charPrIDRef").is_some()
        && !declares_namespace(d, run)
}

impl Document {
    /// Shared conditions: a complete grid with known column widths, no nested
    /// table, no cell zones, and nothing locked inside the table.
    fn cell_span_table_reason(&self, table: &Node) -> Option<String> {
        self.table_command_block_reason("table.insertColumn", table)
            .or_else(|| {
                let d = self.doc_of(table);
                let range = d.el(table.el).outer();
                self.nodes
                    .iter()
                    .filter(|n| {
                        n.entry == table.entry
                            && n.locked.is_some()
                            && matches!(n.kind, Kind::Cell | Kind::Paragraph)
                            && range.contains(&d.el(n.el).start.start)
                    })
                    .find_map(|n| n.locked.clone())
            })
    }

    /// Why no request of `cell.merge` can succeed on this table. The area,
    /// title cells inside it and the content rule are checked per request.
    pub fn cell_merge_block_reason(&self, table: &Node) -> Option<String> {
        self.cell_span_table_reason(table).or_else(|| {
            match Grid::read(self.doc_of(table), table.el) {
                None => Some("table_geometry_unsupported".into()),
                Some(g) => (!g.mergeable()).then(|| "no_mergeable_area".into()),
            }
        })
    }

    /// Why `cell.split` refuses this cell; `None` means it succeeds.
    pub fn cell_split_block_reason(&self, cell: &Node) -> Option<String> {
        let Some(addr) = self.cell_addr(cell) else {
            return Some("table_geometry_unsupported".into());
        };
        // Cheap and by far the most common answer.
        if (addr.row_span, addr.col_span) == (1, 1) {
            return Some("cell_not_merged".into());
        }
        let d = self.doc_of(cell);
        let table = d
            .ancestors(cell.el)
            .find(|&i| hp(d, i, "tbl"))
            .and_then(|i| {
                self.nodes
                    .iter()
                    .find(|n| n.entry == cell.entry && n.el == i)
            });
        let Some(table) = table else {
            return Some("table_geometry_unsupported".into());
        };
        if let Some(r) = self
            .check_editable(table)
            .err()
            .map(|e| e.reason().unwrap_or("not_editable").to_string())
            .or_else(|| self.cell_span_table_reason(table))
        {
            return Some(r);
        }
        let Some(g) = Grid::read(d, table.el) else {
            return Some("table_geometry_unsupported".into());
        };
        if !clonable(d, cell.el) {
            return Some("cell_template_unsupported".into());
        }
        let top = addr.row as usize;
        (!g.heights_known(top..top + addr.row_span as usize))
            .then(|| "row_height_undetermined".into())
    }
}
