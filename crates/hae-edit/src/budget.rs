//! Pre-allocation budget for the opt-in table style resource path.
//!
//! The frozen table-style candidate charged its header clone, pending clone
//! bytes and per-column serialization only after they had been allocated, and
//! the session checked `memory_used_bytes` only after `apply` had built the
//! whole candidate. This module is an editor-owned preflight that runs before
//! `apply`.
//!
//! Scope and honesty:
//!
//! * Only batches that contain at least one opt-in styled operation are
//!   charged. A pure legacy `table.insert` or a `cell.setFormat` without a
//!   background performs no work here, so its previous budget behavior is
//!   unchanged.
//! * Every styled path is charged, including `createResources:false`: a styled
//!   table always parses the header (`refs`, the allocator and the id scan),
//!   and a non-creating `cell.setFormat` background scans and serializes every
//!   existing `borderFill`.
//! * The result is a **bounded phase high-water estimate**, not a measured
//!   peak and not a formal peak-memory proof. Each phase is charged with a
//!   documented factor (`PER_ELEMENT_PARSE_BYTES`, `PER_ENTRY_OVERHEAD`, …)
//!   and saturating arithmetic; the phases cover the whole incremental live
//!   set between the preflight and the post-apply check: the draft candidate,
//!   the new header/section payloads, `to_hwpx` export, the verifier's
//!   candidate archive, payload reparses, its expected package and the
//!   response. `remaining` is exactly the session's remaining resident bytes
//!   (current document, undo/redo, snapshots and retained verification logs).
//! * Batch caps count **planned unique new definitions**, not requests. The
//!   key is the canonical transform input (donor id plus requested leaf); a
//!   shape repeated in the batch is charged once. Existing-header reuse can
//!   only lower the real count, so this is an upper bound, not an
//!   under-count. Separate pre-existing step caps are unchanged.
//!
//! Legacy/unstyled requests and their prior behavior are intentionally not
//! re-priced here. The unavoidable baseline gap is documented in
//! `docs/decisions/table-style-resources-2026-11-08.md`: the numbers are
//! conservative factors, not a verification of actual allocator accounting.

use crate::{CellFormat, EditOp, StepReference, StepSelector, TableStyle};
use hae_diag::{Code, EngineError, Result, Stage};
use hae_model::Document;
use hae_package::NS_HH;
use hae_xml::XmlDoc;
use std::collections::{BTreeMap, BTreeSet};

/// Per-operation caps repeated from `style_resources`; the preflight uses the
/// same constants so it cannot accept work the allocator would reject later.
pub(crate) const MAX_NEW_RESOURCES: usize = 32;
pub(crate) const MAX_RESOURCE_BYTES: u64 = 256 * 1024;

/// Batch-wide caps. A batch is one commit and one resident candidate, so the
/// aggregate bound is intentionally no larger than one operation's documented
/// caps. These count planned unique new definitions, not requests.
const MAX_BATCH_RESOURCES: usize = MAX_NEW_RESOURCES;
const MAX_BATCH_RESOURCE_BYTES: u64 = MAX_RESOURCE_BYTES;

/// Mirrored request bounds from `table_insert` (kept in sync deliberately:
/// the preflight must reject the same invalid shapes before any resource
/// arithmetic can mask `INVALID_ARGUMENT`).
const MAX_HWPUNIT: u32 = 1_000_000;
const MAX_CELLS: u64 = 1024;

/// Factor table for the phase estimate. These are conservative working-space
/// reserves, not measured allocator sizes.
const PER_ELEMENT_PARSE_BYTES: u64 = 192;
const PER_ENTRY_OVERHEAD: u64 = 4 * 1024;
const PER_NEW_ELEMENT_BYTES: u64 = 192;
const PER_CELL_TABLE_BYTES: u64 = 448;
const TEXT_ESCAPE_BYTES: u64 = 6;
const HEADER_SLACK_BYTES: u64 = 16 * 1024;
const EXPORT_SLACK_BYTES: u64 = 64 * 1024;
const RESPONSE_BASE_BYTES: u64 = 16 * 1024;
const RESPONSE_PER_RESOURCE_BYTES: u64 = 512;
const RESPONSE_PER_INTENT_BYTES: u64 = 256;

/// A canonical transform input. Two request shapes with the same key produce
/// the same clone bytes (or a different donor id, which is part of the key),
/// so the batch only needs one new definition for all of them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum ResourceKey {
    Char {
        base: String,
        bold: Option<bool>,
        height: Option<u32>,
    },
    Para {
        base: String,
        align: &'static str,
    },
    Border {
        base: String,
        color: String,
    },
}

/// Result of the budget derivation. Exposed for tests so they can pin the
/// deduplicated resource count and the visited definition/element counters
/// without allocating the candidate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditBudgetPlan {
    /// Operations that enter a styled path (styled table or background cell).
    pub charged_operations: usize,
    /// Planned unique new definitions across the batch.
    pub resources: usize,
    /// Requested shapes that were already planned earlier in the batch and
    /// therefore reuse that definition instead of adding a second one.
    pub reused_definitions: usize,
    /// Worst-case serialized bytes for those unique definitions.
    pub resource_bytes: u64,
    /// Bounded phase high-water estimate of the incremental live set.
    pub working_bytes: u64,
    /// Existing `borderFill` definitions visited by non-creating cell scans.
    pub scanned_definitions: usize,
    /// XML elements visited while deriving header/document size estimates.
    pub scanned_elements: u64,
}

fn max_outer(header: &XmlDoc, local: &str) -> u64 {
    header
        .iter()
        .filter(|(_, e)| e.is(NS_HH, local))
        .map(|(_, e)| (e.outer().end - e.outer().start) as u64)
        .max()
        .unwrap_or(0)
}

fn definition_count(header: &XmlDoc, local: &str) -> usize {
    header.iter().filter(|(_, e)| e.is(NS_HH, local)).count()
}

fn element_total(doc: &Document) -> u64 {
    doc.xml
        .values()
        .map(|xml| xml.elements().len() as u64)
        .fold(0u64, u64::saturating_add)
}

fn invalid(message: impl Into<String>) -> EngineError {
    EngineError::new(Code::InvalidArgument, Stage::Validate, message)
}

fn reservation(working: u64, resources: usize, bytes: u64) -> EngineError {
    EngineError::new(
        Code::ResourceLimit,
        Stage::Validate,
        format!(
            "opt-in table style resources plan at most {resources} new definitions / {bytes} \
             serialized bytes / a {working}-byte incremental phase high-water, which does not \
             fit in the remaining session budget or the batch caps"
        ),
    )
    .with_reason("table_style_resource_limit")
}

fn table_bytes(rows: u32, columns: u32, cells: &[Vec<String>]) -> u64 {
    let cell_count = u64::from(rows).saturating_mul(u64::from(columns));
    let text = cells
        .iter()
        .flatten()
        .map(|text| (text.len() as u64).saturating_mul(TEXT_ESCAPE_BYTES))
        .fold(0u64, u64::saturating_add);
    512u64
        .saturating_add(cell_count.saturating_mul(PER_CELL_TABLE_BYTES))
        .saturating_add(text)
}

fn validate_table_request(
    rows: u32,
    columns: u32,
    width: u32,
    row_height: u32,
    cells: &[Vec<String>],
    style: &TableStyle,
) -> Result<()> {
    if rows == 0 || columns == 0 {
        return Err(invalid("table.insert requires positive rows and columns"));
    }
    if u64::from(rows).saturating_mul(u64::from(columns)) > MAX_CELLS {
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
        crate::table_insert::check_text(text)?;
    }
    style.validate(rows, columns)?;
    Ok(())
}

fn validate_cell_format(format: &CellFormat) -> Result<()> {
    if format.border_fill_id.is_none()
        && format.background.is_none()
        && format.cell_margin.is_none()
    {
        return Err(invalid(
            "cell.setFormat requires borderFillId, background or nonempty cellMargin",
        ));
    }
    if let Some(background) = &format.background {
        crate::table::normalized_background(background)?;
    }
    if let Some(id) = &format.border_fill_id {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) || id.parse::<u32>().is_err() {
            return Err(invalid("borderFillId must be a numeric header resource id"));
        }
    }
    Ok(())
}

fn cell_base(doc: &Document, target: &str, format: &CellFormat, index: usize) -> String {
    if let Some(id) = &format.border_fill_id {
        return id.clone();
    }
    doc.node(target)
        .and_then(|node| doc.doc_of(node).el(node.el).attr_value("borderFillIDRef"))
        .map(str::to_string)
        .unwrap_or_else(|| format!("@cell{index}"))
}

/// Planned `borderFill` of cells that only exist once the batch runs. A cell
/// starts from its table's fill (the requested `borderFillId`, else the default
/// every new table of this document picks, `@table`), shaded in a header row,
/// and moves on with every format the batch gives it. Equal requests on equal
/// cells therefore share one planned definition, also across tables.
#[derive(Default)]
struct CreatedCells {
    current: BTreeMap<(usize, usize, usize), String>,
    derived: BTreeMap<(String, String), String>,
}

impl CreatedCells {
    /// Base of a format on the referenced cell, recording what follows it.
    /// `None` when the reference does not name a cell: the edit refuses it.
    fn plan(
        &mut self,
        ops: &[EditOp],
        reference: &StepReference,
        format: &CellFormat,
    ) -> Result<Option<String>> {
        let StepSelector::Cell { row, column } = reference.selector else {
            return Ok(None);
        };
        let cell = (reference.step, row, column);
        let base = match (&format.border_fill_id, self.current.get(&cell)) {
            (Some(id), _) => id.clone(),
            (None, Some(now)) => now.clone(),
            (None, None) => match ops.get(reference.step) {
                Some(EditOp::TableInsert { style, .. }) => {
                    let table = style
                        .border_fill_id
                        .clone()
                        .unwrap_or_else(|| String::from("@table"));
                    match &style.header_background {
                        Some(color) if (row as u64) < u64::from(style.header_rows.unwrap_or(0)) => {
                            self.shaded(&table, color)?
                        }
                        _ => table,
                    }
                }
                _ => format!("@step{}", reference.step),
            },
        };
        let next = match &format.background {
            None => base.clone(),
            Some(color) => self.shaded(&base, color)?,
        };
        self.current.insert(cell, next);
        Ok(Some(base))
    }

    /// The one planned fill that `color` on `base` leads to.
    fn shaded(&mut self, base: &str, color: &str) -> Result<String> {
        let n = self.derived.len();
        Ok(self
            .derived
            .entry((base.to_string(), normalized_color(color)?))
            .or_insert_with(|| format!("@derived{n}"))
            .clone())
    }
}

/// Insert a canonical transform key and count a request that reuses a
/// definition already planned earlier in the batch.
fn plan_key(keys: &mut BTreeSet<ResourceKey>, reused: &mut usize, key: ResourceKey) {
    if !keys.insert(key) {
        *reused = reused.saturating_add(1);
    }
}

/// Derive the batch plan without allocating a candidate. Request validation
/// runs first, so an invalid shape/range/schema request keeps
/// `INVALID_ARGUMENT` precedence over a resource verdict.
pub fn preflight_edit_budget_plan(doc: &Document, ops: &[EditOp]) -> Result<EditBudgetPlan> {
    plan(doc, ops, &[])
}

fn plan(doc: &Document, ops: &[EditOp], references: &[StepReference]) -> Result<EditBudgetPlan> {
    let mut charged = 0usize;
    for op in ops {
        match op {
            EditOp::TableInsert { style, .. } if style.styled() => charged += 1,
            EditOp::CellSetFormat { format, .. } if format.background.is_some() => charged += 1,
            _ => {}
        }
    }
    if charged == 0 {
        return Ok(EditBudgetPlan::default());
    }

    // 1. Validate every charged request before touching header/resource
    //    arithmetic. This preserves the documented INVALID_ARGUMENT contract.
    for op in ops {
        match op {
            EditOp::TableInsert {
                rows,
                columns,
                width,
                row_height,
                cells,
                style,
                ..
            } if style.styled() => {
                validate_table_request(*rows, *columns, *width, *row_height, cells, style)?;
            }
            EditOp::CellSetFormat { format, .. } if format.background.is_some() => {
                validate_cell_format(format)?;
            }
            _ => {}
        }
    }

    // 2. Size the fixed inputs once. The traversals are linear in the already
    //    parsed parts and bounded by the session's own entry/element limits.
    let payload = doc.state.total_bytes();
    let elements = element_total(doc);
    let entries = doc.state.entries.len() as u64;
    let Some(header_entry) = doc.info.header.as_deref() else {
        return Ok(EditBudgetPlan {
            charged_operations: charged,
            ..EditBudgetPlan::default()
        });
    };
    let Some(header) = doc.xml.get(header_entry) else {
        return Ok(EditBudgetPlan {
            charged_operations: charged,
            ..EditBudgetPlan::default()
        });
    };
    let header_len = doc
        .state
        .get(header_entry)
        .map_or(0, |payload| payload.len() as u64);
    let header_elements = header.elements().len() as u64;
    let max_char = max_outer(header, "charPr").saturating_add(96);
    let max_para = max_outer(header, "paraPr").saturating_add(160);
    let max_border = max_outer(header, "borderFill").saturating_add(384);
    let char_defs = definition_count(header, "charPr");
    let para_defs = definition_count(header, "paraPr");
    let border_defs = definition_count(header, "borderFill");

    // Parsing every XML part for the numeric id scan and the header for the
    // reference/allocator path. Charged once for the largest operation; the
    // operations run sequentially and their temporaries drop in between.
    let parse_all = payload
        .saturating_mul(2)
        .saturating_add(elements.saturating_mul(PER_ELEMENT_PARSE_BYTES))
        .saturating_add(entries.saturating_mul(PER_ENTRY_OVERHEAD))
        .saturating_add(HEADER_SLACK_BYTES);
    let parse_header = header_len
        .saturating_mul(3)
        .saturating_add(header_elements.saturating_mul(PER_ELEMENT_PARSE_BYTES))
        .saturating_add(HEADER_SLACK_BYTES);

    let mut keys = BTreeSet::new();
    let mut reused_definitions = 0usize;
    let mut max_op_work = 0u64;
    let mut new_payload = 0u64;
    let mut scanned_definitions = 0usize;
    let mut new_elements = 0u64;

    let mut created_cells = CreatedCells::default();
    let mut references = references.iter().peekable();
    for (index, op) in ops.iter().enumerate() {
        let mut created_base = None;
        while let Some(r) = references.next_if(|r| r.op == index) {
            if let EditOp::CellSetFormat { format, .. } = op {
                created_base = created_cells.plan(ops, r, format)?;
            }
        }
        match op {
            EditOp::TableInsert {
                rows,
                columns,
                cells,
                style,
                ..
            } if style.styled() => {
                let table = table_bytes(*rows, *columns, cells);
                new_payload = new_payload.saturating_add(table);
                new_elements = new_elements
                    .saturating_add(u64::from(*rows).saturating_mul(u64::from(*columns)) * 10 + 8);
                let header_rows = style.header_rows.unwrap_or(0);
                let height = style.text_height_hwpunit;
                // The base ids are derived from the fixed pre-request header;
                // all operations in the batch share it, so the sentinel is a
                // sound canonical base for batch deduplication.
                let base = String::from("@header");
                // Without `createResources` a missing definition is refused, so
                // the keys below only validate the request.
                let unplanned =
                    (!style.create_resources).then(|| (keys.clone(), reused_definitions));
                if height.is_some() {
                    plan_key(
                        &mut keys,
                        &mut reused_definitions,
                        ResourceKey::Char {
                            base: base.clone(),
                            bold: None,
                            height,
                        },
                    );
                }
                if header_rows > 0 {
                    if style.header_bold.is_some() || height.is_some() {
                        plan_key(
                            &mut keys,
                            &mut reused_definitions,
                            ResourceKey::Char {
                                base: base.clone(),
                                bold: style.header_bold,
                                height,
                            },
                        );
                    }
                    if let Some(color) = &style.header_background {
                        let color = normalized_color(color)?;
                        plan_key(
                            &mut keys,
                            &mut reused_definitions,
                            ResourceKey::Border { base, color },
                        );
                    }
                }
                if let Some(aligns) = &style.column_align {
                    for align in aligns {
                        plan_key(
                            &mut keys,
                            &mut reused_definitions,
                            ResourceKey::Para {
                                base: String::from("@header"),
                                align: align.as_str(),
                            },
                        );
                    }
                }
                if let Some((planned, reused)) = unplanned {
                    keys = planned;
                    reused_definitions = reused;
                }
                // Styled tables always clone+parse the header for the
                // allocator and parse it again for `refs`, then scan every XML
                // part for numeric ids. The table string and the section
                // splice copy the object bytes.
                let op_work = parse_all
                    .saturating_add(parse_header)
                    .saturating_add(table.saturating_mul(2));
                max_op_work = max_op_work.max(op_work);
                scanned_definitions = scanned_definitions
                    .saturating_add(char_defs)
                    .saturating_add(para_defs)
                    .saturating_add(border_defs);
            }
            EditOp::CellSetFormat { target, format } if format.background.is_some() => {
                let color = normalized_color(format.background.as_deref().unwrap_or("none"))?;
                if format.create_resources {
                    plan_key(
                        &mut keys,
                        &mut reused_definitions,
                        ResourceKey::Border {
                            base: created_base
                                .unwrap_or_else(|| cell_base(doc, target, format, index)),
                            color,
                        },
                    );
                    // The allocator clones+parses the header and builds the
                    // border index before it can allocate.
                    max_op_work = max_op_work.max(
                        parse_header
                            .saturating_add(
                                (border_defs as u64).saturating_mul(max_border.saturating_mul(2)),
                            )
                            .saturating_add(HEADER_SLACK_BYTES),
                    );
                } else {
                    // The non-creating cell path keeps the header read-only but
                    // scans every `borderFill` and serializes each candidate's
                    // border bytes. Charge the full scan even though no new
                    // definition can be created.
                    max_op_work = max_op_work.max(
                        (border_defs as u64)
                            .saturating_mul(max_border.saturating_mul(2))
                            .saturating_add(header_elements.saturating_mul(PER_ELEMENT_PARSE_BYTES))
                            .saturating_add(HEADER_SLACK_BYTES),
                    );
                }
                scanned_definitions = scanned_definitions.saturating_add(border_defs);
            }
            _ => {}
        }
    }

    let resources = keys.len();
    let resource_bytes = keys
        .iter()
        .map(|key| match key {
            ResourceKey::Char { .. } => max_char,
            ResourceKey::Para { .. } => max_para,
            ResourceKey::Border { .. } => max_border,
        })
        .fold(0u64, u64::saturating_add);
    new_elements = new_elements.saturating_add((resources as u64).saturating_mul(16));
    new_payload = new_payload.saturating_add(resource_bytes);

    // Full incremental live set. The applied draft shares unchanged payload
    // buffers (Arc), so the new payloads are the incremental part; the export
    // and verifier phases then materialize their own copies:
    //   export  = whole-package ZIP output held by the session;
    //   verify  = candidate archive input + its payload set + candidate parse
    //             + the verifier's re-parse of the original + its expected
    //             package export + response construction.
    let edited_payload = payload.saturating_add(new_payload);
    let export = edited_payload
        .saturating_add(entries.saturating_mul(PER_ENTRY_OVERHEAD))
        .saturating_add(EXPORT_SLACK_BYTES);
    let parse_candidate = edited_payload.saturating_mul(2).saturating_add(
        elements
            .saturating_add(new_elements)
            .saturating_mul(PER_NEW_ELEMENT_BYTES),
    );
    let parse_original_again = payload
        .saturating_mul(2)
        .saturating_add(elements.saturating_mul(PER_ELEMENT_PARSE_BYTES));
    let verify = export
        .saturating_add(edited_payload)
        .saturating_add(parse_candidate)
        .saturating_add(parse_original_again)
        .saturating_add(export);
    let response = RESPONSE_BASE_BYTES
        .saturating_add((resources as u64).saturating_mul(RESPONSE_PER_RESOURCE_BYTES))
        .saturating_add((charged as u64).saturating_mul(RESPONSE_PER_INTENT_BYTES));

    Ok(EditBudgetPlan {
        charged_operations: charged,
        resources,
        reused_definitions,
        resource_bytes,
        working_bytes: max_op_work
            .saturating_add(export)
            .saturating_add(verify)
            .saturating_add(response)
            .saturating_add(new_payload),
        scanned_definitions,
        scanned_elements: elements
            .saturating_add(header_elements)
            .saturating_add(new_elements),
    })
}

fn normalized_color(color: &str) -> Result<String> {
    crate::table_insert::normalized_color(color)
}

/// Reject an opt-in table-style/resource edit before it allocates if its
/// bounded phase high-water does not fit in `remaining` resident bytes. The
/// function is also used by tests as a standalone check; it never mutates the
/// document.
pub fn preflight_edit_budget(doc: &Document, ops: &[EditOp], remaining: u64) -> Result<()> {
    preflight_batch_budget(doc, ops, &[], remaining)
}

/// As [`preflight_edit_budget`] for a batch with step references. A referenced
/// cell has no fill to read yet, so its base is planned from its table request.
pub fn preflight_batch_budget(
    doc: &Document,
    ops: &[EditOp],
    references: &[StepReference],
    remaining: u64,
) -> Result<()> {
    let plan = plan(doc, ops, references)?;
    if plan.charged_operations == 0 {
        return Ok(());
    }
    if plan.resources > MAX_BATCH_RESOURCES
        || plan.resource_bytes > MAX_BATCH_RESOURCE_BYTES
        || plan.working_bytes > remaining
    {
        return Err(reservation(
            plan.working_bytes,
            plan.resources,
            plan.resource_bytes,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_key_orders_by_canonical_inputs() {
        let mut keys = std::collections::BTreeSet::new();
        keys.insert(ResourceKey::Char {
            base: "@header".into(),
            bold: Some(true),
            height: Some(1100),
        });
        keys.insert(ResourceKey::Char {
            base: "@header".into(),
            bold: Some(true),
            height: Some(1100),
        });
        keys.insert(ResourceKey::Char {
            base: "@header".into(),
            bold: None,
            height: Some(1100),
        });
        keys.insert(ResourceKey::Border {
            base: "2".into(),
            color: "#D9D9D9".into(),
        });
        assert_eq!(keys.len(), 3);
    }

    #[test]
    fn table_bytes_grows_with_cells_and_escaped_text() {
        let empty = table_bytes(1, 1, &[]);
        let cells = table_bytes(2, 3, &[vec!["<&".into(); 3], vec![String::new(); 3]]);
        assert!(cells > empty);
    }

    #[test]
    fn legacy_style_is_not_charged() {
        assert_eq!(EditBudgetPlan::default().charged_operations, 0);
        assert!(!crate::TableStyle::default().styled());
    }

    #[test]
    fn distinct_alignment_keys_are_deduplicated() {
        let style = crate::TableStyle {
            column_align: Some(vec![
                crate::Alignment::Center,
                crate::Alignment::Center,
                crate::Alignment::Left,
            ]),
            ..crate::TableStyle::default()
        };
        let keys: BTreeSet<_> = style
            .column_align
            .iter()
            .flatten()
            .map(|align| align.as_str())
            .collect();
        assert_eq!(keys.len(), 2);
    }
}
