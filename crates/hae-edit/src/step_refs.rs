//! `$steps[N].<selector>`: a batch step that edits what an earlier step made.
//!
//! The caller collects the references once ([`collect_step_references`]) and
//! passes them beside the operations. The op loop turns each one into a real
//! nodeId just before that operation runs, reading only what operation `N`
//! reported as created. Selectors name the element as it was created: rows
//! inserted later do not renumber `cell[r][c]`.
use crate::{CreatedNode, Draft, EditOp};
use hae_diag::{Code, EngineError, Result, Stage};
use hae_model::{Document, Kind};
use serde::Serialize;
use serde_json::{json, Value};

/// The element of a creating step a reference names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StepSelector {
    /// The i-th paragraph `paragraph.insert` created, in document order.
    Paragraph(usize),
    Table,
    Equation,
    Picture,
    /// The paragraph that holds an inserted object: the new one, or the reused
    /// cell paragraph of `position: "into"`.
    Carrier,
    Cell {
        row: usize,
        column: usize,
    },
    CellParagraph {
        row: usize,
        column: usize,
        index: usize,
    },
}

/// One nodeId field of one operation that holds a reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepReference {
    /// 0-based operation holding the field.
    pub op: usize,
    /// Position of the field in [`EditOp::node_fields`].
    pub field: usize,
    /// 0-based operation that creates the element.
    pub step: usize,
    pub selector: StepSelector,
    pub text: String,
}

/// A reference and the nodeId it stood for.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedReference {
    /// 0-based step that used the reference.
    pub step: usize,
    pub reference: String,
    pub node_id: String,
}

/// A nodeId never starts with `$`, so such a string is always a reference.
pub fn is_step_reference(id: &str) -> bool {
    id.starts_with('$')
}

/// A reference failure. `reason` is one of the `step_reference_*` values.
pub fn step_reference_error(
    code: Code,
    reason: &str,
    op: usize,
    text: &str,
    message: impl std::fmt::Display,
) -> EngineError {
    // The text is request input: keep the diagnostic bounded.
    let shown: String = text.chars().take(80).collect();
    EngineError::new(
        code,
        Stage::Validate,
        format!("step {op}: reference {shown:?} {message}"),
    )
    .with_reason(reason)
    .with_target(shown.clone())
    .with_detail(json!({"failedStep": op, "reference": shown}))
}

fn number(s: &str) -> Option<usize> {
    let canonical = !s.is_empty()
        && s.len() <= 9
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s == "0" || !s.starts_with('0'));
    canonical.then(|| s.parse().ok()).flatten()
}

/// `[n]` at the start of `s`; returns the number and what follows.
fn index(s: &str) -> Option<(usize, &str)> {
    let (digits, rest) = s.strip_prefix('[')?.split_once(']')?;
    Some((number(digits)?, rest))
}

fn parse(text: &str) -> Option<(usize, StepSelector)> {
    let (step, rest) = index(text.strip_prefix("$steps")?)?;
    let selector = match rest.strip_prefix('.')? {
        "table" => StepSelector::Table,
        "equation" => StepSelector::Equation,
        "picture" => StepSelector::Picture,
        "carrier" => StepSelector::Carrier,
        other => {
            if let Some(rest) = other.strip_prefix("paragraph") {
                let (i, rest) = index(rest)?;
                rest.is_empty().then_some(StepSelector::Paragraph(i))?
            } else {
                let (row, rest) = index(other.strip_prefix("cell")?)?;
                let (column, rest) = index(rest)?;
                if rest.is_empty() {
                    StepSelector::Cell { row, column }
                } else {
                    let (index, rest) = index(rest.strip_prefix(".paragraph")?)?;
                    rest.is_empty()
                        .then_some(StepSelector::CellParagraph { row, column, index })?
                }
            }
        }
    };
    Some((step, selector))
}

/// Parse one reference held by operation `op` of `total`. Only earlier steps
/// can be named.
pub fn parse_step_reference(
    op: usize,
    total: usize,
    field: usize,
    text: &str,
) -> Result<StepReference> {
    let Some((step, selector)) = parse(text) else {
        return Err(step_reference_error(
            Code::InvalidArgument,
            "step_reference_syntax",
            op,
            text,
            "is not $steps[N].<selector> with selector paragraph[i], table, equation, \
             picture, carrier, cell[r][c] or cell[r][c].paragraph[i]",
        ));
    };
    if step >= op {
        let why = if step >= total {
            format!("names step {step}, but the batch has {total} steps (0-based)")
        } else if step == op {
            "names its own step; only earlier steps can be referenced".to_string()
        } else {
            format!("names later step {step}; only earlier steps can be referenced")
        };
        return Err(step_reference_error(
            Code::InvalidArgument,
            "step_reference_order",
            op,
            text,
            why,
        ));
    }
    Ok(StepReference {
        op,
        field,
        step,
        selector,
        text: text.to_string(),
    })
}

/// Every reference in the nodeId fields of `ops`, in operation order.
pub fn collect_step_references(ops: &[EditOp]) -> Result<Vec<StepReference>> {
    let mut out = Vec::new();
    for (op, edit) in ops.iter().enumerate() {
        for (field, id) in edit.node_fields().into_iter().enumerate() {
            if is_step_reference(id) {
                out.push(parse_step_reference(op, ops.len(), field, id)?);
            }
        }
    }
    Ok(out)
}

/// How many reports of each kind existed after each finished operation.
#[derive(Default)]
pub(crate) struct StepLog(Vec<[usize; 4]>);

impl StepLog {
    pub(crate) fn push(&mut self, d: &Draft) {
        self.0.push([
            d.paragraph.len(),
            d.objects.len(),
            d.structure.len(),
            d.cell_spans.len(),
        ]);
    }

    fn range(&self, op: usize, kind: usize) -> std::ops::Range<usize> {
        let from = op.checked_sub(1).map_or(0, |p| self.0[p][kind]);
        from..self.0[op][kind]
    }

    /// The operation after `step` whose report lists `id` as removed.
    fn removed_by(&self, d: &Draft, step: usize, id: &str) -> Option<usize> {
        let has = |ids: &[String]| ids.iter().any(|r| r == id);
        (step + 1..self.0.len()).find(|&op| {
            d.paragraph[self.range(op, 0)]
                .iter()
                .any(|r| has(&r.removed))
                || d.objects[self.range(op, 1)].iter().any(|r| has(&r.removed))
                || d.structure[self.range(op, 2)]
                    .iter()
                    .any(|r| has(&r.removed))
                || d.cell_spans[self.range(op, 3)]
                    .iter()
                    .any(|r| has(&r.removed))
        })
    }

    /// The nodeId `r` stands for in the current draft.
    pub(crate) fn resolve(&self, d: &Draft, r: &StepReference) -> Result<String> {
        let step = r.step;
        let bad = |reason: &str, message: String| {
            step_reference_error(Code::InvalidArgument, reason, r.op, &r.text, message)
        };
        let (command, created, reused): (&str, &[CreatedNode], Option<&String>) = if let Some(p) = d
            .paragraph[self.range(step, 0)]
        .iter()
        .find(|p| p.command == "paragraph.insert")
        {
            (&p.command, &p.created, None)
        } else if let Some(o) = d.objects[self.range(step, 1)]
            .iter()
            .find(|o| o.command != "table.delete")
        {
            (&o.command, &o.created, o.carrier.as_ref())
        } else {
            return Err(bad(
                "step_reference_kind",
                format!(
                    "names step {step}, which created nothing to reference; only \
                     paragraph.insert, table.insert, equation.insert and image.insert do"
                ),
            ));
        };
        let wants = match r.selector {
            StepSelector::Paragraph(_) => command == "paragraph.insert",
            StepSelector::Carrier => command != "paragraph.insert",
            StepSelector::Equation => command == "equation.insert",
            StepSelector::Picture => command == "image.insert",
            StepSelector::Table
            | StepSelector::Cell { .. }
            | StepSelector::CellParagraph { .. } => command == "table.insert",
        };
        if !wants {
            return Err(bad(
                "step_reference_kind",
                format!("does not fit step {step} ({command}), which creates no such element"),
            ));
        }
        let of_kind = |kind: Kind| created.iter().filter(move |c| c.kind == kind.as_str());
        let cell_at = |row: usize, column: usize| {
            created
                .iter()
                .position(|c| (c.row, c.col) == (Some(row), Some(column)))
        };
        let node = match r.selector {
            StepSelector::Paragraph(i) => created.get(i),
            // Document order: a new carrier precedes the object and its cells.
            StepSelector::Carrier => created.first(),
            StepSelector::Table => of_kind(Kind::Table).next(),
            StepSelector::Equation => of_kind(Kind::Equation).next(),
            StepSelector::Picture => of_kind(Kind::Picture).next(),
            StepSelector::Cell { row, column } => cell_at(row, column).map(|i| &created[i]),
            StepSelector::CellParagraph { row, column, index } => {
                cell_at(row, column).and_then(|i| {
                    created[i + 1..]
                        .iter()
                        .take_while(|c| c.kind == Kind::Paragraph.as_str())
                        .nth(index)
                })
            }
        };
        let id = node.map(|c| &c.node_id);
        let id = match r.selector {
            StepSelector::Carrier => reused.or(id),
            _ => id,
        };
        let Some(id) = id else {
            let size = match r.selector {
                StepSelector::Paragraph(_) => format!("{} paragraphs", created.len()),
                _ => {
                    let end = |f: fn(&CreatedNode) -> Option<usize>| {
                        created.iter().filter_map(f).max().map_or(0, |n| n + 1)
                    };
                    format!(
                        "{} rows x {} columns with one paragraph per cell",
                        end(|c| c.row),
                        end(|c| c.col)
                    )
                }
            };
            return Err(bad(
                "step_reference_out_of_range",
                format!("is outside what step {step} ({command}) created: {size} (0-based)"),
            ));
        };
        if d.doc.node(id).is_none() {
            let by = self
                .removed_by(d, step, id)
                .map_or(String::new(), |op| format!(" by step {op}"));
            return Err(step_reference_error(
                Code::TargetNotFound,
                "step_reference_deleted",
                r.op,
                &r.text,
                format!("names an element of step {step} that was deleted{by}"),
            ));
        }
        Ok(id.clone())
    }
}

/// Say the reference, not the id behind it: that id dies with the draft. A
/// `nodeId` in the detail that names any other node of the draft becomes null.
pub(crate) fn unresolve(
    mut e: EngineError,
    resolved: &[ResolvedReference],
    source: &Document,
) -> EngineError {
    fn forget(v: &mut Value, source: &Document) {
        match v {
            Value::Array(a) => a.iter_mut().for_each(|v| forget(v, source)),
            Value::Object(o) => {
                for (key, v) in o {
                    let dead = v
                        .as_str()
                        .is_some_and(|id| !is_step_reference(id) && source.node(id).is_none());
                    if key == "nodeId" && dead {
                        *v = Value::Null;
                    } else {
                        forget(v, source);
                    }
                }
            }
            _ => {}
        }
    }
    fn walk(v: &mut Value, plain: &dyn Fn(&str) -> String) {
        match v {
            Value::String(s) => *s = plain(s),
            Value::Array(a) => a.iter_mut().for_each(|v| walk(v, plain)),
            Value::Object(o) => o.values_mut().for_each(|v| walk(v, plain)),
            _ => {}
        }
    }
    let plain = |s: &str| {
        resolved.iter().fold(s.to_string(), |s, r| {
            if s.contains(&r.node_id) {
                s.replace(&r.node_id, &r.reference)
            } else {
                s
            }
        })
    };
    e.0.message = plain(&e.0.message);
    e.0.target = e.0.target.take().map(|t| plain(&t));
    if let Some(detail) = e.0.detail.as_mut() {
        walk(detail, &plain);
        forget(detail, source);
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grammar_is_strict() {
        for (text, selector) in [
            ("$steps[0].paragraph[12]", StepSelector::Paragraph(12)),
            ("$steps[0].table", StepSelector::Table),
            ("$steps[0].carrier", StepSelector::Carrier),
            (
                "$steps[0].cell[1][20]",
                StepSelector::Cell { row: 1, column: 20 },
            ),
            (
                "$steps[0].cell[1][2].paragraph[0]",
                StepSelector::CellParagraph {
                    row: 1,
                    column: 2,
                    index: 0,
                },
            ),
        ] {
            let r = parse_step_reference(1, 2, 0, text).unwrap();
            assert_eq!((r.step, r.selector), (0, selector), "{text}");
        }
        for text in [
            "$",
            "$steps",
            "$steps[0]",
            "$steps[0].",
            "$steps[0].Table",
            "$steps[0].table ",
            "$steps[0].table[0]",
            "$steps[00].table",
            "$steps[+0].table",
            "$steps[-1].table",
            "$steps[ 0].table",
            "$steps[0].paragraph",
            "$steps[0].paragraph[]",
            "$steps[0].paragraph[0].paragraph[0]",
            "$steps[0].cell[0]",
            "$steps[0].cell[0][0].",
            "$steps[0].cell[0][0].table",
            "$steps[0].cell[0][0][0]",
            "$steps[9999999999].table",
            "$step[0].table",
            "$steps[０].table",
        ] {
            let e = parse_step_reference(1, 2, 0, text).unwrap_err();
            assert_eq!(e.reason(), Some("step_reference_syntax"), "{text}");
        }
    }

    #[test]
    fn only_earlier_steps_can_be_named() {
        for step in [1, 2, 9] {
            let e = parse_step_reference(1, 3, 0, &format!("$steps[{step}].table")).unwrap_err();
            assert_eq!(e.reason(), Some("step_reference_order"));
        }
    }
}
