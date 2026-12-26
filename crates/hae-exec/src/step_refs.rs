//! Step references of `command.batch` (`$steps[N].<selector>`): what the
//! session adds around the editor's and the verifier's own handling.
use hae_diag::{Code, Diagnostic, Result};
use hae_edit::{ResolvedReference, StepReference, StepSelector};
use hae_verify::{CreatedSelector, CreatedTarget, VerifyOperation};
use serde_json::{json, Value};
use std::collections::HashMap;

/// `header.setText` and `section.*` need a section, which no step creates.
/// They look their section up while the step is read, before any reference
/// could be resolved.
pub(crate) fn refuse_section_scope(
    command: &str,
    params: &Value,
    step: usize,
    total: usize,
) -> Result<()> {
    if command != "header.setText" && !command.starts_with("section.") {
        return Ok(());
    }
    let Some(text) = params.get("scope").and_then(Value::as_str) else {
        return Ok(());
    };
    if !hae_edit::is_step_reference(text) {
        return Ok(());
    }
    hae_edit::parse_step_reference(step, total, 0, text)?;
    Err(hae_edit::step_reference_error(
        Code::InvalidArgument,
        "step_reference_kind",
        step,
        text,
        format!("cannot be the scope of {command}: it needs a section, and no step creates one"),
    ))
}

fn selector(s: StepSelector) -> CreatedSelector {
    match s {
        StepSelector::Paragraph(i) => CreatedSelector::Paragraph(i),
        StepSelector::Table => CreatedSelector::Table,
        StepSelector::Equation => CreatedSelector::Equation,
        StepSelector::Picture => CreatedSelector::Picture,
        StepSelector::Carrier => CreatedSelector::Carrier,
        StepSelector::Cell { row, column } => CreatedSelector::Cell { row, column },
        StepSelector::CellParagraph { row, column, index } => {
            CreatedSelector::CellParagraph { row, column, index }
        }
    }
}

/// Tell the verifier which fields name a created element. Only the request is
/// passed on; it derives the element's address itself.
pub(crate) fn address_created(ops: &mut [VerifyOperation], references: &[StepReference]) {
    for group in references.chunk_by(|a, b| a.op == b.op) {
        let slot = &mut ops[group[0].op];
        // The placeholder is overwritten on the next line.
        let operation = std::mem::replace(
            slot,
            VerifyOperation::TableDelete {
                entry: String::new(),
                path: Vec::new(),
            },
        );
        *slot = VerifyOperation::OnCreated {
            targets: group
                .iter()
                .map(|r| CreatedTarget {
                    field: r.field,
                    step: r.step,
                    selector: selector(r.selector),
                })
                .collect(),
            operation: Box::new(operation),
        };
    }
}

/// Report what each reference stood for. When the draft is discarded (`dryRun`
/// or no net change) the new nodeIds never exist outside it: the reference
/// text replaces them where one is known, and the rest is dropped.
pub(crate) fn report(
    result: &mut Value,
    diagnostics: &mut [Diagnostic],
    references: &[ResolvedReference],
    created_ids: &[String],
    discarded: bool,
) {
    if references.is_empty() {
        return;
    }
    if discarded {
        let mut names: HashMap<&str, Option<&str>> =
            created_ids.iter().map(|id| (id.as_str(), None)).collect();
        for r in references {
            names.insert(&r.node_id, Some(&r.reference));
        }
        scrub(result, &names);
        for d in diagnostics {
            if let Some(name) = d.target.as_deref().and_then(|t| names.get(t)) {
                d.target = name.map(str::to_string);
            }
            if let Some(detail) = d.detail.as_mut() {
                scrub(detail, &names);
            }
        }
    }
    result["references"] = references
        .iter()
        .map(|r| {
            json!({
                "step": r.step,
                "reference": r.reference,
                "nodeId": (!discarded).then_some(&r.node_id),
            })
        })
        .collect();
}

fn scrub(value: &mut Value, names: &HashMap<&str, Option<&str>>) {
    match value {
        Value::Array(items) => {
            items.retain(|v| v.as_str().is_none_or(|s| !names.contains_key(s)));
            items.iter_mut().for_each(|v| scrub(v, names));
        }
        Value::Object(fields) => fields.values_mut().for_each(|v| scrub(v, names)),
        Value::String(s) => {
            if let Some(name) = names.get(s.as_str()) {
                *value = json!(name);
            }
        }
        _ => {}
    }
}
