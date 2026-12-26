//! `cell.setText` paragraph-count resize and per-result format donors.
//!
//! The legacy command replaces the text of existing cell paragraphs and
//! requires the input array to have exactly the cell's paragraph count. This
//! module is the explicit opt-in path: `allowParagraphCountChange` permits the
//! result to grow or shrink, and `paragraphSources` names, for every result
//! paragraph, the ORIGINAL cell paragraph whose `hp:p`/`hp:run` formatting is
//! cloned.
//!
//! Normative rules are documented in
//! `docs/decisions/cell-paragraph-count-resize-2026-11-08.md`. In short:
//! every original paragraph must pass the strict source grammar in
//! `hae-model` (plain `p`/`run`/`t`, no comments/PIs/CDATA, no direct `hp:t`,
//! no nested `hp:p`, no controls, no unknown `hp:t` attributes), a donor is a
//! 0-based index into the pre-change cell paragraph list, the donor run is
//! the first run containing visible (non-whitespace, non-zero-width) text and
//! otherwise the first run, and a paragraph whose donor appears for the first
//! time keeps its existing node id at the new index.
//!
//! Multi-run donors are deliberately reduced to the selected run. The
//! selected run's start tag (minus only the native unqualified `id`) is
//! preserved; other runs are replaced by the result and their
//! `charPrIDRef`/native `id` are intentionally not carried. To make that
//! loss explicit rather than silent, any *other* attribute on a non-selected
//! run is refused by the source grammar before mutation.
//!
//! All source validation, template construction and byte/report accounting
//! run before the single splice. The byte budget is charged against the
//! caller's REMAINING session allowance (see [`crate::apply_with_budget`]),
//! not merely `Document::limits.max_session_memory`. Type sizes and owned
//! capacities are measured with `std::mem::size_of`/`String::len`; there is no
//! hard-coded `Option<usize>` or per-node id constant.
use crate::paragraph_structure::{anchor_enclosing_table, table_of};
use crate::text::check_new_text;
use crate::{CreatedNode, Draft, Intent, ParagraphReport, RetainedParagraph};
use hae_diag::{Code, EngineError, Result, Stage};
use hae_model::{structural_children, Kind, Node, NodeRemap, ParagraphRemap};
use hae_xml::XmlDoc;
use std::collections::{BTreeMap, BTreeSet};

/// Same hard bound as `paragraph.insert`/`paragraph.delete`.
pub(crate) const MAX_PARAGRAPHS: usize = 1024;
/// Upper bound for the bytes this one step may synthesize.
pub(crate) const MAX_RESIZE_BYTES: usize = 8 * 1024 * 1024;

fn invalid(reason: &str, message: impl Into<String>) -> EngineError {
    EngineError::new(Code::InvalidArgument, Stage::Validate, message).with_reason(reason)
}

fn unsupported(reason: &str, message: impl Into<String>) -> EngineError {
    EngineError::new(Code::Unsupported, Stage::Validate, message).with_reason(reason)
}

fn hp(doc: &XmlDoc, i: usize, local: &str) -> bool {
    hae_model::is_hp(doc.el(i).ns.as_deref()) && doc.el(i).local == local
}

/// Per-step allocation and walk accounting. Every reserve happens before the
/// corresponding allocation, and the total is charged against the caller's
/// remaining session allowance. The counters are reported in resource errors
/// so a late `compute_memory` rejection is not the only resource evidence.
struct Charge {
    remaining: u64,
    used: u64,
    elements: usize,
    visits: usize,
    paragraphs: usize,
    templates: usize,
    source_bytes: usize,
    target_bytes: usize,
    synth_bytes: usize,
    remap_bytes: usize,
    report_bytes: usize,
}

impl Charge {
    fn new(remaining: u64) -> Self {
        Self {
            remaining,
            used: 0,
            elements: 0,
            visits: 0,
            paragraphs: 0,
            templates: 0,
            source_bytes: 0,
            target_bytes: 0,
            synth_bytes: 0,
            remap_bytes: 0,
            report_bytes: 0,
        }
    }

    fn detail(&self, what: &str) -> serde_json::Value {
        serde_json::json!({
            "charge": what,
            "used": self.used,
            "remaining": self.remaining,
            "elementsVisited": self.elements,
            "nodeVisits": self.visits,
            "paragraphs": self.paragraphs,
            "templates": self.templates,
            "sourceBytes": self.source_bytes,
            "targetBytes": self.target_bytes,
            "synthBytes": self.synth_bytes,
            "remapBytes": self.remap_bytes,
            "reportBytes": self.report_bytes,
        })
    }

    fn reserve(&mut self, bytes: usize, what: &str) -> Result<()> {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        let Some(next) = self.used.checked_add(bytes) else {
            let detail = self.detail("overflow");
            return Err(EngineError::new(
                Code::ResourceLimit,
                Stage::Validate,
                "cell paragraph resize accounting overflow",
            )
            .with_reason("cell_paragraph_resize_bytes")
            .with_detail(detail));
        };
        self.used = next;
        if self.used > self.remaining {
            return Err(EngineError::new(
                Code::ResourceLimit,
                Stage::Validate,
                format!(
                    "cell paragraph resize cannot reserve {bytes} bytes for {what}: \
                     {} of {} remaining bytes already charged",
                    self.used, self.remaining
                ),
            )
            .with_reason("cell_paragraph_resize_budget")
            .with_detail(self.detail(what)));
        }
        Ok(())
    }
}

/// Raw start tag with the native `id` attribute and one adjacent space
/// removed. A foreign `x:id` (namespaced) is deliberately left untouched:
/// only the unqualified native attribute is removed.
fn start_without_id(doc: &XmlDoc, el: usize) -> Vec<u8> {
    let start = doc.el(el).start.clone();
    let mut raw = doc.raw(start.clone()).to_vec();
    if let Some(a) = doc.el(el).attr("id") {
        let (mut from, mut to) = (a.span.start - start.start, a.span.end - start.start);
        if from > 0 && raw[from - 1].is_ascii_whitespace() {
            from -= 1;
        } else if to < raw.len() && raw[to].is_ascii_whitespace() {
            to += 1;
        }
        raw.drain(from..to);
    }
    raw
}

/// Zero-width/default-ignorable scalars that must not make a run "visible".
/// This is a concrete, documented subset of Unicode default-ignorable
/// characters; everything else that is not Unicode whitespace counts as
/// visible.
fn zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

fn visible(c: char) -> bool {
    !c.is_whitespace() && !zero_width(c)
}

pub(crate) fn text_has_visible(doc: &XmlDoc, t: usize) -> bool {
    doc.el(t)
        .items
        .iter()
        .filter_map(|item| item.text())
        .flat_map(|text| text.chars())
        .any(visible)
}

/// The donor run used for character formatting: the first run containing an
/// `hp:t` with visible text, else the first run (the explicit blank-cell
/// fallback). Whitespace-only and zero-width-only runs never claim
/// visibility, so a leading empty style carrier cannot steal `charPrIDRef`.
fn select_run(doc: &XmlDoc, para: usize) -> Result<usize> {
    let mut first: Option<usize> = None;
    for &c in &doc.el(para).children {
        if !hp(doc, c, "run") {
            continue;
        }
        first.get_or_insert(c);
        let texts: Vec<usize> = doc
            .el(c)
            .children
            .iter()
            .copied()
            .filter(|&t| hp(doc, t, "t"))
            .collect();
        if texts.len() > 1 {
            return Err(unsupported(
                "paragraph_multiple_text",
                "donor run has more than one hp:t element",
            ));
        }
        if texts.len() == 1 && text_has_visible(doc, texts[0]) {
            return Ok(c);
        }
    }
    first.ok_or_else(|| {
        unsupported(
            "paragraph_template_unsupported",
            "donor paragraph has no hp:run to clone",
        )
    })
}

/// Paragraph attributes and the selected run copied verbatim from the donor.
struct Template {
    para_open: Vec<u8>,
    para_qname: String,
    run_open: Vec<u8>,
    run_qname: String,
    text_qname: String,
    run_self_closing: bool,
}

fn text_qname(run_qname: &str) -> String {
    match run_qname.split_once(':') {
        Some((prefix, _)) => format!("{prefix}:t"),
        None => "t".to_string(),
    }
}

fn template(doc: &XmlDoc, para: usize, charge: &mut Charge) -> Result<Template> {
    if doc.el(para).end.is_none() {
        return Err(unsupported(
            "paragraph_template_unsupported",
            "donor paragraph is self-closing",
        ));
    }
    let run = select_run(doc, para)?;
    let p_qname = doc.el(para).qname.clone();
    let r_qname = doc.el(run).qname.clone();
    let t_qname = text_qname(&r_qname);
    let estimate = std::mem::size_of::<Template>()
        + doc.raw(doc.el(para).start.clone()).len()
        + doc.raw(doc.el(run).start.clone()).len()
        + p_qname.len()
        + r_qname.len()
        + t_qname.len()
        + std::mem::size_of::<String>()
        + 128;
    charge.reserve(estimate, "template")?;
    charge.templates += 1;
    charge.source_bytes += estimate;
    Ok(Template {
        para_open: start_without_id(doc, para),
        para_qname: p_qname,
        run_open: start_without_id(doc, run),
        run_qname: r_qname,
        text_qname: t_qname,
        run_self_closing: doc.el(run).end.is_none(),
    })
}

fn push_escaped(out: &mut Vec<u8>, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.extend_from_slice(b"&amp;"),
            '<' => out.extend_from_slice(b"&lt;"),
            '>' => out.extend_from_slice(b"&gt;"),
            '\r' => out.extend_from_slice(b"&#xD;"),
            _ => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
}

fn escaped_len(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '&' => 5,
            '<' | '>' => 4,
            '\r' => 6,
            _ => c.len_utf8(),
        })
        .sum()
}

fn composed_len(t: &Template, text: &str) -> usize {
    let text_len = escaped_len(text);
    let tag_len = t.text_qname.len();
    let run_close = t.run_qname.len() + 3;
    let para_close = t.para_qname.len() + 3;
    if t.run_self_closing {
        t.para_open.len()
            + t.run_open.len().saturating_sub(2)
            + if text.is_empty() {
                2
            } else {
                1 + (tag_len + 2) + text_len + (tag_len + 3) + run_close
            }
            + para_close
    } else {
        t.para_open.len()
            + t.run_open.len()
            + if text.is_empty() {
                run_close
            } else {
                (tag_len + 2) + text_len + (tag_len + 3) + run_close
            }
            + para_close
    }
}

/// One complete paragraph: donor start tags, one run, one plain text element.
fn compose_into(out: &mut Vec<u8>, t: &Template, text: &str) {
    out.extend_from_slice(&t.para_open);
    if t.run_self_closing {
        out.extend_from_slice(&t.run_open[..t.run_open.len() - 2]);
        if text.is_empty() {
            out.extend_from_slice(b"/>");
        } else {
            out.push(b'>');
            out.push(b'<');
            out.extend_from_slice(t.text_qname.as_bytes());
            out.push(b'>');
            push_escaped(out, text);
            out.extend_from_slice(b"</");
            out.extend_from_slice(t.text_qname.as_bytes());
            out.push(b'>');
            out.extend_from_slice(b"</");
            out.extend_from_slice(t.run_qname.as_bytes());
            out.push(b'>');
        }
    } else {
        out.extend_from_slice(&t.run_open);
        if text.is_empty() {
            out.extend_from_slice(b"</");
            out.extend_from_slice(t.run_qname.as_bytes());
            out.push(b'>');
        } else {
            out.push(b'<');
            out.extend_from_slice(t.text_qname.as_bytes());
            out.push(b'>');
            push_escaped(out, text);
            out.extend_from_slice(b"</");
            out.extend_from_slice(t.text_qname.as_bytes());
            out.push(b'>');
            out.extend_from_slice(b"</");
            out.extend_from_slice(t.run_qname.as_bytes());
            out.push(b'>');
        }
    }
    out.extend_from_slice(b"</");
    out.extend_from_slice(t.para_qname.as_bytes());
    out.push(b'>');
}

fn source_error(target: &str, reason: &'static str, detail: Option<String>) -> EngineError {
    let code = if reason == "cell_paragraph_empty" {
        Code::InvalidArgument
    } else {
        Code::Unsupported
    };
    let e = EngineError::new(
        code,
        Stage::Validate,
        "cell paragraph resize source is unsupported",
    )
    .with_target(target)
    .with_reason(reason);
    match detail {
        Some(value) if value.starts_with('#') => {
            e.with_detail(serde_json::json!({"markup": value}))
        }
        Some(value) if reason == "paragraph_text_control" => {
            e.with_detail(serde_json::json!({"codepoint": value}))
        }
        Some(value)
            if matches!(
                reason,
                "paragraph_outside_sublist" | "cell_paragraph_resize_unsupported"
            ) =>
        {
            e.with_detail(serde_json::json!({"detail": value}))
        }
        Some(value) => e.with_detail(serde_json::json!({"element": value})),
        None => e,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn set(
    d: &mut Draft,
    target: &str,
    paragraphs: &[String],
    _preserve: bool,
    allow_count_change: bool,
    sources: Option<&[usize]>,
) -> Result<()> {
    if !allow_count_change {
        return Err(invalid(
            "paragraph_sources_require_opt_in",
            "paragraphSources requires allowParagraphCountChange=true",
        )
        .with_target(target));
    }
    if paragraphs.is_empty() {
        return Err(invalid(
            "cell_paragraph_empty",
            "a cell must keep at least one paragraph",
        )
        .with_target(target)
        .with_detail(serde_json::json!({"paragraphCount": 0})));
    }
    if paragraphs.len() > MAX_PARAGRAPHS {
        return Err(invalid(
            "paragraph_count_out_of_range",
            format!("paragraph count must be 1..={MAX_PARAGRAPHS}"),
        )
        .with_target(target)
        .with_detail(
            serde_json::json!({"paragraphCount": paragraphs.len(), "max": MAX_PARAGRAPHS}),
        ));
    }
    let cell = d.node(target, Some(Kind::Cell))?;
    if !d.doc.info.sections.iter().any(|s| s == &cell.entry) {
        return Err(unsupported(
            "cell_paragraph_resize_body_only",
            "paragraph-count resize applies only to body section cells",
        )
        .with_target(target));
    }
    let doc = d.doc.doc_of(&cell).clone();
    let mut charge = Charge::new(
        d.budget
            .remaining_memory
            .saturating_sub(d.spent_op_bytes)
            .saturating_sub(d.spent_resize_bytes),
    );
    // Charged before the model walk: the subtree walk itself is the first
    // resource risk for a huge source cell, not only the later allocation.
    charge.elements += doc.elements().len();
    charge.visits = charge.visits.saturating_add(doc.elements().len());
    charge.reserve(doc.elements().len().saturating_mul(8), "source_walk")?;
    if let Some((reason, detail)) = d.doc.cell_resize_source_violation(&cell) {
        return Err(source_error(target, reason, detail));
    }
    let sublists: Vec<usize> = doc
        .el(cell.el)
        .children
        .iter()
        .copied()
        .filter(|&c| hp(&doc, c, "subList"))
        .collect();
    // `cell_resize_source_violation` already guarantees exactly one.
    let sublist = *sublists.first().ok_or_else(|| {
        EngineError::new(
            Code::StateInvariantError,
            Stage::Validate,
            "source eligibility missed the single hp:subList",
        )
    })?;
    charge.reserve(
        doc.el(sublist).children.len().saturating_mul(8),
        "subList_index",
    )?;
    let children = structural_children(&doc, sublist);
    let before = children.len();
    charge.paragraphs = before;
    // One document-node traversal for the whole cell, not one per paragraph.
    // The charge covers the scan itself plus the owned `Vec<String>` and the
    // heap bytes of every collected id; the old 48-byte node constant was
    // below both `size_of::<Node>()` and `String` + id payload.
    let mut paragraph_id_bytes = 0usize;
    for n in &d.doc.nodes {
        if n.kind == Kind::Paragraph && n.parent.as_deref() == Some(target) {
            paragraph_id_bytes = paragraph_id_bytes.saturating_add(n.id.len().saturating_add(1));
        }
    }
    charge.visits = charge
        .visits
        .saturating_add(d.doc.nodes.len().saturating_mul(2));
    charge.reserve(
        d.doc
            .nodes
            .len()
            .saturating_mul(std::mem::size_of::<Node>())
            .saturating_add(before.saturating_mul(std::mem::size_of::<String>()))
            .saturating_add(paragraph_id_bytes),
        "model_index",
    )?;
    charge.elements += d.doc.nodes.len();
    let model_ids: Vec<String> = d
        .doc
        .children(target)
        .filter(|p| p.kind == Kind::Paragraph)
        .map(|p| p.id.clone())
        .collect();
    if model_ids.len() != before {
        return Err(unsupported(
            "cell_paragraph_resize_unsupported",
            "cell has paragraphs outside its single subList",
        )
        .with_target(target)
        .with_detail(serde_json::json!({
            "subListParagraphs": before,
            "cellParagraphs": model_ids.len()
        })));
    }
    charge.reserve(
        paragraphs
            .len()
            .saturating_mul(std::mem::size_of::<usize>())
            .saturating_add(32),
        "donor_list",
    )?;
    let donors: Vec<usize> = match sources {
        Some(s) => {
            if s.len() != paragraphs.len() {
                return Err(invalid(
                    "paragraph_sources_length_mismatch",
                    "paragraphSources must have one entry per result paragraph",
                )
                .with_target(target)
                .with_detail(serde_json::json!({
                    "paragraphCount": paragraphs.len(),
                    "sourceCount": s.len()
                })));
            }
            for (i, &donor) in s.iter().enumerate() {
                if donor >= before {
                    return Err(invalid(
                        "paragraph_source_out_of_range",
                        "paragraphSources entries must index the ORIGINAL cell paragraphs",
                    )
                    .with_target(target)
                    .with_detail(serde_json::json!({
                        "resultIndex": i,
                        "sourceIndex": donor,
                        "paragraphCount": before
                    })));
                }
            }
            s.to_vec()
        }
        None => (0..paragraphs.len())
            .map(|i| i.min(before.saturating_sub(1)))
            .collect(),
    };
    let mut target_bytes = 0usize;
    for value in paragraphs {
        check_new_text(value)?;
        let n = escaped_len(value);
        target_bytes = target_bytes.checked_add(n).ok_or_else(|| {
            invalid(
                "cell_paragraph_resize_bytes",
                "cell paragraph resize text size overflow",
            )
            .with_target(target)
        })?;
    }
    charge.reserve(target_bytes, "target_text")?;
    charge.target_bytes = target_bytes;
    let raw_target_bytes: usize = paragraphs.iter().map(|p| p.len()).sum();
    // `Intent::CellSetParagraphs` owns a cloned `Vec<String>`; charge its
    // string headers and payload, not only the raw text length.
    let intent_bytes = paragraphs
        .len()
        .saturating_mul(std::mem::size_of::<String>())
        .saturating_add(raw_target_bytes)
        .saturating_add(32);
    charge.reserve(intent_bytes, "target_intent")?;
    let mut templates: BTreeMap<usize, Template> = BTreeMap::new();
    for &donor in &donors {
        if let std::collections::btree_map::Entry::Vacant(slot) = templates.entry(donor) {
            charge.reserve(64, "template_map_entry")?;
            slot.insert(template(&doc, children[donor], &mut charge)?);
        }
    }
    let mut synth_total = 0usize;
    for (i, value) in paragraphs.iter().enumerate() {
        let t = templates.get(&donors[i]).expect("template built");
        synth_total = synth_total
            .checked_add(composed_len(t, value))
            .ok_or_else(|| {
                invalid(
                    "cell_paragraph_resize_bytes",
                    "cell paragraph resize size overflow",
                )
                .with_target(target)
            })?;
    }
    if synth_total > MAX_RESIZE_BYTES {
        return Err(EngineError::new(
            Code::ResourceLimit,
            Stage::Validate,
            format!("cell paragraph resize would synthesize {synth_total} bytes"),
        )
        .with_reason("cell_paragraph_resize_bytes")
        .with_target(target)
        .with_detail(serde_json::json!({"bytes": synth_total, "limit": MAX_RESIZE_BYTES})));
    }
    charge.reserve(synth_total, "synth_bytes")?;
    charge.synth_bytes = synth_total;
    let remap_bytes = before
        .saturating_mul(std::mem::size_of::<Option<usize>>())
        .saturating_add(32);
    charge.reserve(remap_bytes, "remap_children")?;
    charge.remap_bytes += remap_bytes;
    // Complete response-bound preflight. The internal remap list is always
    // complete; the response is refused before mutation instead of silently
    // truncated or silently losing ids.
    let mut map_preview: Vec<Option<usize>> = vec![None; before];
    let mut used = BTreeSet::new();
    for (i, &donor) in donors.iter().enumerate() {
        if used.insert(donor) {
            map_preview[donor] = Some(i);
        }
    }
    let removed_expected = map_preview.iter().filter(|v| v.is_none()).count();
    let removed_bound: usize = map_preview
        .iter()
        .enumerate()
        .filter(|(_, v)| v.is_none())
        .map(|(i, _)| model_ids[i].len() + 8)
        .sum();
    let retained_moved = map_preview
        .iter()
        .enumerate()
        .filter(|&(from, to)| matches!(to, Some(to) if *to != from))
        .count();
    let retained_bound: usize = map_preview
        .iter()
        .enumerate()
        .filter_map(|(from, to)| match to {
            Some(to) if *to != from => Some(from),
            _ => None,
        })
        .map(|from| model_ids[from].len() + 64)
        .sum();
    let created_bound = paragraphs.len().saturating_mul(
        std::mem::size_of::<CreatedNode>()
            .saturating_add(std::mem::size_of::<String>() * 2)
            .saturating_add(96),
    );
    // The post-splice `output`/`changed_ids` vector clones up to one retained
    // or created id per result. Reserve it before the splice as a bounded
    // allocation; created ids themselves are only known after the splice.
    let changed_bound = paragraphs
        .len()
        .saturating_mul(std::mem::size_of::<String>().saturating_add(64))
        .saturating_add(32);
    charge.reserve(changed_bound, "changed_ids")?;
    let predicted = 512usize
        .saturating_add(removed_bound)
        .saturating_add(retained_bound)
        .saturating_add(created_bound);
    let response_allowance = usize::try_from(
        d.budget
            .max_response_bytes
            .saturating_sub(d.spent_response_bytes)
            .saturating_sub(64 * 1024),
    )
    .unwrap_or(usize::MAX);
    if predicted > response_allowance {
        return Err(EngineError::new(
            Code::ResourceLimit,
            Stage::Validate,
            format!(
                "cell paragraph resize report would need about {predicted} bytes, \
                 over the response allowance"
            ),
        )
        .with_reason("cell_paragraph_resize_response")
        .with_target(target)
        .with_detail(serde_json::json!({
            "predictedBytes": predicted,
            "maxResponseBytes": d.budget.max_response_bytes,
            "removedCount": removed_expected,
            "retainedCount": retained_moved,
        })));
    }
    charge.reserve(predicted, "report")?;
    charge.report_bytes = predicted;
    let cut_start = doc.el(children[0]).outer().start;
    let cut_end = doc
        .el(*children.last().expect("cell has a paragraph"))
        .outer()
        .end;
    let mut replacement = Vec::with_capacity(synth_total);
    for (i, value) in paragraphs.iter().enumerate() {
        compose_into(
            &mut replacement,
            templates.get(&donors[i]).expect("template built"),
            value,
        );
    }
    if replacement.len() != synth_total {
        return Err(EngineError::new(
            Code::StateInvariantError,
            Stage::Apply,
            "cell paragraph resize size accounting drifted",
        ));
    }
    // The splice/rebuild itself owns a new section byte buffer and a rebuilt
    // Document (state, node vector and node strings). Reserve that temporary
    // before either allocation; this is the same conservative estimate used
    // for the initial draft clone.
    let rebuild_temp = doc.bytes().len().saturating_add(
        usize::try_from(crate::estimated_clone_bytes(&d.doc)).unwrap_or(usize::MAX),
    );
    charge.reserve(rebuild_temp, "splice_rebuild")?;
    // The table lookup and its anchor scan are real O(document-nodes) work.
    // Charge both the scan and the anchor pass before either runs; the cache
    // scope remains the existing carrier-to-section-end plus table paragraphs.
    charge.visits = charge.visits.saturating_add(d.doc.nodes.len());
    charge.reserve(
        d.doc
            .nodes
            .len()
            .saturating_mul(std::mem::size_of::<usize>()),
        "table_scan",
    )?;
    let table = table_of(d, &cell).ok_or_else(|| {
        EngineError::new(
            Code::StateInvariantError,
            Stage::Apply,
            "cell paragraph resize has no enclosing table",
        )
    })?;
    charge.visits = charge
        .visits
        .saturating_add(d.doc.nodes.len().saturating_mul(2));
    charge.reserve(
        d.doc
            .nodes
            .len()
            .saturating_mul(std::mem::size_of::<usize>() * 2),
        "table_anchor_scan",
    )?;
    // Move the complete remap into the declaration instead of cloning the
    // `Vec<Option<usize>>`; the owned map is recovered after the splice for
    // the retained report. This removes both the uncharged clone and the
    // former use-after-move of `map_preview`.
    let node_remap = NodeRemap::Paragraphs(ParagraphRemap {
        entry: cell.entry.clone(),
        scope: hae_model::stable_path(&doc, sublist),
        children: map_preview,
    });
    let delta = d.splice_node_change(
        &cell.entry,
        vec![(cut_start..cut_end, replacement)],
        &node_remap,
    )?;
    // An earlier step of the batch may have anchored a paragraph removed here.
    if let Some(a) = d.anchors.get_mut(&cell.entry) {
        a.1.retain(|id| !delta.removed.contains(id));
    }
    anchor_enclosing_table(d, &table)?;
    // The model returns removed ids for exactly the map's None entries. A
    // different count would mean an incomplete internal remap; refuse rather
    // than return a report callers cannot trust.
    if delta.removed.len() != removed_expected {
        return Err(EngineError::new(
            Code::StateInvariantError,
            Stage::Apply,
            format!(
                "cell paragraph resize remap expected {removed_expected} removals, \
                 model returned {}",
                delta.removed.len()
            ),
        ));
    }
    let mut created_iter = delta.created.iter();
    let mut output: Vec<String> = Vec::with_capacity(paragraphs.len());
    let mut first_use: BTreeMap<usize, usize> = BTreeMap::new();
    for (i, &donor) in donors.iter().enumerate() {
        if let std::collections::btree_map::Entry::Vacant(slot) = first_use.entry(donor) {
            slot.insert(i);
            output.push(model_ids[donor].clone());
        } else {
            let id = created_iter.next().ok_or_else(|| {
                EngineError::new(
                    Code::StateInvariantError,
                    Stage::Apply,
                    "cell paragraph resize is missing a created paragraph id",
                )
            })?;
            output.push(id.clone());
        }
    }
    if created_iter.next().is_some() || output.len() != paragraphs.len() {
        return Err(EngineError::new(
            Code::StateInvariantError,
            Stage::Apply,
            "cell paragraph resize produced an unexpected paragraph set",
        ));
    }
    d.changed.extend(output.iter().cloned());
    d.changed.push(target.to_string());
    // PrvText has one line per paragraph; a structural resize makes its text
    // cache stale even when every surviving line is unchanged.
    d.prv_extra = true;
    let remap = match node_remap {
        NodeRemap::Paragraphs(r) => r,
        _ => unreachable!("cell resize always declares a paragraph remap"),
    };
    let retained: Vec<RetainedParagraph> = remap
        .children
        .iter()
        .enumerate()
        .filter_map(|(from, to)| {
            let to = (*to)?;
            (from != to).then(|| RetainedParagraph {
                node_id: model_ids[from].clone(),
                from_index: from,
                to_index: to,
            })
        })
        .collect();
    let created: Vec<CreatedNode> = delta
        .created
        .iter()
        .filter_map(|id| d.doc.node(id))
        .map(|n| CreatedNode {
            node_id: n.id.clone(),
            kind: n.kind.as_str(),
            row: None,
            col: None,
        })
        .collect();
    let c = d.doc.require(target, Some(Kind::Cell))?;
    let entry = c.entry.clone();
    let path = d.doc.doc_of(c).path(c.el);
    d.intents.push(Intent::CellSetParagraphs {
        entry,
        path,
        expected_paragraphs: paragraphs.to_vec(),
        paragraph_sources: Some(donors),
        paragraph_count_before: Some(before),
    });
    d.paragraph.push(ParagraphReport {
        command: "cell.setText".into(),
        entry: cell.entry.clone(),
        position: None,
        count: paragraphs.len(),
        created,
        removed: delta.removed,
        retained,
    });
    d.spent_resize_bytes = d.spent_resize_bytes.saturating_add(charge.used);
    d.spent_response_bytes = d.spent_response_bytes.saturating_add(predicted as u64);
    d.spent_visits = d.spent_visits.saturating_add(charge.visits as u64);
    Ok(())
}
