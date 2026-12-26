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
/// Checks that the cells of a table cover each slot once. Cells come in row
/// order, so one row number per column is enough: a cell costs its width, not
/// its area, and a small file cannot claim a million slots of work.
pub struct GridCover {
    rows: usize,
    /// For each column, the first row not covered yet.
    free_from: Vec<usize>,
    area: usize,
}
impl GridCover {
    pub fn new(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            free_from: vec![0; cols],
            area: 0,
        }
    }
    /// Add a cell that lies inside the grid; false when it overlaps another.
    pub fn take(&mut self, row: usize, col: usize, rows: usize, cols: usize) -> bool {
        self.area += rows * cols;
        self.free_from[col..col + cols].iter_mut().all(|free| {
            let clear = *free <= row;
            *free = row + rows;
            clear
        })
    }
    pub fn complete(&self) -> bool {
        self.area == self.rows * self.free_from.len()
    }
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
/// Cells one `cell.split` may add; the same limit as `table.insert`.
pub const MAX_SPLIT_CELLS: u64 = 1024;

/// A grid that passed the geometry predicate.
struct Grid {
    rows: usize,
    cols: usize,
    cells: Vec<Slot>,
    /// Cell index covering each slot, row-major.
    owner: Vec<usize>,
    /// Single-row cells of each row; the tallest one is the row's height.
    singles: Vec<usize>,
    /// Whether all heights form one system, which gives the other rows theirs.
    heights_agree: bool,
}

/// What discovery needs to know about one table, computed once and used for
/// the table and all of its cells.
pub(crate) struct TableFacts {
    /// Why no `cell.merge` or `cell.split` works anywhere in the table.
    reason: Option<String>,
    /// Absent when `reason` is set.
    grid: Option<Grid>,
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
        if owner.contains(&usize::MAX) {
            return None;
        }
        let mut singles = vec![0; rows];
        for c in cells.iter().filter(|c| c.area.rows == 1) {
            singles[c.area.row] += 1;
        }
        Some(Self {
            heights_agree: heights_agree(rows, &cells),
            rows,
            cols,
            cells,
            owner,
            singles,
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

    /// Whether every row and column still starts a cell and every row still has
    /// a height when `area` becomes one cell, and the area does not mix title
    /// and ordinary cells.
    fn may_merge(&self, area: Area, row_starts: &[usize], col_starts: &[usize]) -> bool {
        let mut rows = vec![0usize; area.rows];
        let mut cols = vec![0usize; area.cols];
        let mut singles = vec![0usize; area.rows];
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
                    singles[r] += usize::from(cell.area.rows == 1);
                }
            }
        }
        (1..area.rows).all(|r| row_starts[area.row + r] > rows[r])
            && (1..area.cols).all(|c| col_starts[area.col + c] > cols[c])
            // A merge within one row leaves a single-row cell there itself.
            && (area.rows == 1
                || self.heights_agree
                || (0..area.rows).all(|r| self.singles[area.row + r] > singles[r]))
    }

    /// Any legal merge contains a cell and its right or lower neighbour, and
    /// the smallest whole area around that pair is then legal too: it takes no
    /// cell away that the larger one leaves.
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
        self.heights_agree || self.singles[rows].iter().all(|&n| n > 0)
    }
}

fn heights_agree(rows: usize, cells: &[Slot]) -> bool {
    let mut edge: Vec<Option<i64>> = vec![None; rows + 1];
    edge[0] = Some(0);
    loop {
        let mut progress = false;
        for c in cells {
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

    /// [`TableFacts`] of a table node.
    pub(crate) fn table_facts(&self, table: &Node) -> TableFacts {
        let reason = self
            .check_editable(table)
            .err()
            .map(|e| e.reason().unwrap_or("not_editable").to_string())
            .or_else(|| self.cell_span_table_reason(table));
        let grid = match reason {
            None => Grid::read(self.doc_of(table), table.el),
            Some(_) => None,
        };
        let unread = || grid.is_none().then(|| "table_geometry_unsupported".into());
        TableFacts {
            reason: reason.or_else(unread),
            grid,
        }
    }

    /// The table a cell belongs to.
    pub(crate) fn cell_table<'a>(&'a self, cell: &Node) -> Option<&'a Node> {
        let d = self.doc_of(cell);
        let table = d.ancestors(cell.el).find(|&i| hp(d, i, "tbl"))?;
        let mut parent = cell.parent.as_deref().and_then(|id| self.node(id));
        while let Some(n) = parent.filter(|n| n.el != table) {
            parent = n.parent.as_deref().and_then(|id| self.node(id));
        }
        parent
    }

    /// Why no request of `cell.merge` can succeed on this table. The area,
    /// title cells inside it and the content rule are checked per request.
    pub fn cell_merge_block_reason(&self, table: &Node) -> Option<String> {
        self.table_facts(table).merge_block_reason()
    }

    /// Why `cell.split` refuses this cell; `None` means it succeeds.
    pub fn cell_split_block_reason(&self, cell: &Node) -> Option<String> {
        self.cell_split_reason_with(cell, |table| {
            self.table_facts(table).split_reason(self, cell)
        })
    }

    /// `facts` is asked only for merged cells, with the table of the cell.
    pub(crate) fn cell_split_reason_with<'a>(
        &'a self,
        cell: &Node,
        facts: impl FnOnce(&'a Node) -> Option<String>,
    ) -> Option<String> {
        let unsupported = || Some("table_geometry_unsupported".into());
        let Some(addr) = self.cell_addr(cell) else {
            return unsupported();
        };
        // Cheap and by far the most common answer.
        if (addr.row_span, addr.col_span) == (1, 1) {
            return Some("cell_not_merged".into());
        }
        self.cell_table(cell).map_or_else(unsupported, facts)
    }
}

impl TableFacts {
    fn merge_block_reason(&self) -> Option<String> {
        let none = |g: &Grid| (!g.mergeable()).then(|| "no_mergeable_area".into());
        let reason = self.reason.clone();
        reason.or_else(|| self.grid.as_ref().and_then(none))
    }

    /// `cell` is a merged cell of this table.
    pub(crate) fn split_reason(&self, doc: &Document, cell: &Node) -> Option<String> {
        if self.reason.is_some() {
            return self.reason.clone();
        }
        let (Some(g), Some(addr)) = (&self.grid, doc.cell_addr(cell)) else {
            return Some("table_geometry_unsupported".into());
        };
        if u64::from(addr.row_span) * u64::from(addr.col_span) > MAX_SPLIT_CELLS + 1 {
            return Some("split_too_many_cells".into());
        }
        if !clonable(doc.doc_of(cell), cell.el) {
            return Some("cell_template_unsupported".into());
        }
        let top = addr.row as usize;
        (!g.heights_known(top..top + addr.row_span as usize))
            .then(|| "row_height_undetermined".into())
    }
}
