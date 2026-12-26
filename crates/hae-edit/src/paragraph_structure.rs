//! Paragraph insertion and deletion (0.4).
//!
//! The second place where the engine creates and removes nodes, and the first
//! one outside a table. Rules and the reasons behind them:
//! docs/decisions/document-paragraph-creation-design.md. `hae-verify`
//! re-derives every byte of the result from the request alone; this module only
//! plans splices and declares the paragraph-sequence change ([`ParagraphRemap`])
//! that the model's commit gate checks against the result.
use crate::table::{gate, hp, unsupported};
use crate::{CreatedNode, Draft, Intent, ParagraphReport};
use hae_diag::{Code, Diagnostic, EngineError, Result, Stage};
use hae_model::{structural_children, Kind, Node, NodeRemap, ParagraphRemap, StructureDelta};
use hae_xml::XmlDoc;
use serde_json::json;
use std::ops::Range;

type Cut = (Range<usize>, Vec<u8>);

/// Same bound as the table structure commands.
pub(crate) const MAX_COUNT: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Position {
    Before,
    After,
}

impl Position {
    fn parse(s: &str) -> Result<Self> {
        match s {
            "before" => Ok(Self::Before),
            "after" => Ok(Self::After),
            _ => Err(EngineError::new(
                Code::InvalidRequest,
                Stage::Request,
                "position must be \"before\" or \"after\"",
            )),
        }
    }
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
        }
    }
}

fn invalid(reason: &str, message: impl Into<String>) -> EngineError {
    EngineError::new(Code::InvalidArgument, Stage::Validate, message).with_reason(reason)
}

/// Where the target paragraph sits among its container's structural children.
struct Place {
    scope: Vec<usize>,
    index: usize,
    children: Vec<usize>,
}

fn place(d: &XmlDoc, para: usize) -> Result<Place> {
    let parent = d
        .el(para)
        .parent
        .ok_or_else(|| unsupported("paragraph_scope_unsupported", "paragraph has no parent"))?;
    let children = structural_children(d, parent);
    let index = children
        .iter()
        .position(|&c| c == para)
        .ok_or_else(|| unsupported("paragraph_scope_unsupported", "paragraph is not a child"))?;
    Ok(Place {
        scope: hae_model::stable_path(d, parent),
        index,
        children,
    })
}

/// The `t` QName matching the copied run's own QName, so the new text element
/// is bound in the run's scope instead of an assumed `hp` prefix. The run's
/// prefix already resolves to the HWPML paragraph namespace there, and a
/// default-namespace run yields a bare `t` (design §5.2).
fn text_qname(d: &XmlDoc, run: usize) -> String {
    match d.el(run).qname.split_once(':') {
        Some((prefix, _)) => format!("{prefix}:t"),
        None => "t".to_string(),
    }
}

/// The start tag of a paragraph copied from `para`: no `id`, and no page or
/// column break of its own. A break belongs to the paragraph the author put it
/// on; copying it would push the new paragraph onto a page of its own.
/// `para_pr` replaces the paragraph shape reference when the copied shape
/// itself starts a new page (see [`page_break_free_shape`]).
pub(crate) fn new_start_tag(d: &XmlDoc, para: usize, para_pr: Option<&str>) -> Vec<u8> {
    let start = d.el(para).start.clone();
    let mut open = d.raw(start.clone()).to_vec();
    let mut edits: Vec<(std::ops::Range<usize>, Vec<u8>)> = Vec::new();
    for name in ["pageBreak", "columnBreak"] {
        if let Some(a) = d.el(para).attr(name) {
            if a.value != "0" {
                edits.push((a.value_span.clone(), b"0".to_vec()));
            }
        }
    }
    if let (Some(id), Some(a)) = (para_pr, d.el(para).attr("paraPrIDRef")) {
        edits.push((a.value_span.clone(), hae_xml::escape_attr(id).into_bytes()));
    }
    if let Some(a) = d.el(para).attr("id") {
        // Drop the id token together with one adjacent space so the new start
        // tag keeps single spacing (design §5.2).
        let (mut from, mut to) = (a.span.start - start.start, a.span.end - start.start);
        if from > 0 && open[from - 1].is_ascii_whitespace() {
            from -= 1;
        } else if to < open.len() && open[to].is_ascii_whitespace() {
            to += 1;
        }
        edits.push((from + start.start..to + start.start, Vec::new()));
    }
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    for (r, bytes) in edits {
        open.splice(r.start - start.start..r.end - start.start, bytes);
    }
    open
}

/// When the shape copied from `para` has `pageBreakBefore`, the id of the same
/// shape without it (reused or added to the header); otherwise `None`.
pub(crate) fn page_break_free_shape(
    d: &mut Draft,
    xml: &XmlDoc,
    para: usize,
) -> Result<Option<String>> {
    let Some(current) = xml.el(para).attr("paraPrIDRef").map(|a| a.value.clone()) else {
        return Ok(None);
    };
    if !crate::format::breaks_page_before(d, &current) {
        return Ok(None);
    }
    // A header this engine cannot extend keeps the copied shape, so the insert
    // stays available exactly as advertised.
    let Ok((id, added)) = crate::format::resolve_para_pr(
        d,
        &current,
        None,
        None,
        crate::format::Pagination {
            page_break_before: Some(false),
            ..Default::default()
        },
    ) else {
        return Ok(None);
    };
    d.resources.push(crate::ResourceChange {
        kind: "paraPr",
        resource_id: id.clone(),
        action: if added { "added" } else { "reused" },
    });
    Ok(Some(id))
}

/// New paragraph bytes: the target's start tag without its `id`, plus its first
/// run's start tag (attributes verbatim) and either nothing or one `t` in the
/// run's namespace (design §5.2).
fn blank_paragraph(
    d: &XmlDoc,
    tabs: Option<&crate::text::TabPlan>,
    para: usize,
    text: &str,
    para_pr: Option<&str>,
) -> Result<Vec<u8>> {
    let tpl = |m: &str| unsupported("paragraph_template_unsupported", m);
    if d.el(para).end.is_none() {
        return Err(tpl("template paragraph is self-closing"));
    }
    let run = d
        .el(para)
        .children
        .iter()
        .copied()
        .find(|&c| hp(d, c, "run"))
        .ok_or_else(|| tpl("template paragraph has no run"))?;
    if d.el(run).attr("charPrIDRef").is_none() {
        return Err(tpl("template run has no charPrIDRef"));
    }
    let open = new_start_tag(d, para, para_pr);
    let run_start = d.raw(d.el(run).start.clone()).to_vec();
    let tq = text_qname(d, run);
    let mut out = open;
    if d.el(run).end.is_none() {
        // Self-closing template run: drop the `/>` and reopen the tag.
        out.extend_from_slice(&run_start[..run_start.len() - 2]);
        if text.is_empty() {
            out.extend_from_slice(b"/>");
        } else {
            out.extend_from_slice(
                format!(
                    "><{tq}>{}</{tq}></{}>",
                    crate::text::content_xml(text, &tq, tabs)?,
                    d.el(run).qname
                )
                .as_bytes(),
            );
        }
    } else {
        out.extend_from_slice(&run_start);
        if !text.is_empty() {
            out.extend_from_slice(
                format!(
                    "<{tq}>{}</{tq}>",
                    crate::text::content_xml(text, &tq, tabs)?
                )
                .as_bytes(),
            );
        }
        out.extend_from_slice(format!("</{}>", d.el(run).qname).as_bytes());
    }
    out.extend_from_slice(format!("</{}>", d.el(para).qname).as_bytes());
    Ok(out)
}

/// The `hp:tbl` node enclosing a paragraph or cell, if any (pre-change
/// coordinates). Shared with `cell.setText` paragraph-count resize so both
/// changes invalidate the same table-wide layout cache.
pub(crate) fn table_of(d: &Draft, node: &Node) -> Option<Node> {
    let xml = d.doc.doc_of(node);
    xml.ancestors(node.el)
        .find(|&i| hp(xml, i, "tbl"))
        .and_then(|el| {
            d.doc
                .nodes
                .iter()
                .find(|n| n.entry == node.entry && n.el == el)
        })
        .cloned()
}

/// Cache policy for a cell paragraph: the table's layout may change, so this
/// mirrors a table structure edit (design §5.4). Shared with
/// `cell.setText` paragraph-count resize. The actual scope is deliberately
/// broad: the table carrier's top-level paragraph ordinal through section end
/// (because following paragraph flow can move), plus every paragraph inside
/// the table. This is the existing policy; do not narrow it to "table only"
/// without a separate layout proof.
pub(crate) fn anchor_enclosing_table(d: &mut Draft, table: &Node) -> Result<()> {
    let entry = table.entry.clone();
    let current = d.doc.node(&table.id).cloned().ok_or_else(|| {
        EngineError::new(
            Code::StateInvariantError,
            Stage::Apply,
            "enclosing table vanished",
        )
    })?;
    let xml = d.doc.doc_of(&current).clone();
    let inside: Vec<String> = d
        .doc
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Paragraph && d.doc.is_descendant(n, &table.id))
        .map(|n| n.id.clone())
        .collect();
    if let Some(a) = d.anchors.get_mut(&entry) {
        a.1.retain(|id| !inside.contains(id));
    }
    let carrier = xml
        .ancestors(current.el)
        .find(|&i| hp(&xml, i, "p"))
        .and_then(|i| d.doc.nodes.iter().find(|n| n.entry == entry && n.el == i))
        .cloned()
        .ok_or_else(|| {
            EngineError::new(
                Code::StateInvariantError,
                Stage::Apply,
                "table has no paragraph carrier",
            )
        })?;
    d.anchor(&carrier);
    let paragraphs: Vec<Node> = d
        .doc
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Paragraph && d.doc.is_descendant(n, &table.id))
        .cloned()
        .collect();
    for p in paragraphs {
        d.anchor(&p);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn report(
    d: &mut Draft,
    command: &str,
    target: &Node,
    position: Option<Position>,
    count: usize,
    delta: StructureDelta,
    extra_changed: Vec<String>,
    scope: Vec<usize>,
    text_changed: bool,
) {
    if let Some(a) = d.anchors.get_mut(&target.entry) {
        a.1.retain(|id| !delta.removed.contains(id));
    }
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
    let entry = target.entry.clone();
    d.changed.extend(delta.created.iter().cloned());
    d.changed.extend(extra_changed);
    // PrvText has no line to add or remove for a new/deleted paragraph, so it is
    // reported stale only when paragraph text actually appeared or vanished.
    d.prv_extra |= text_changed;
    d.paragraph.push(ParagraphReport {
        command: command.into(),
        entry: entry.clone(),
        position: position.map(Position::as_str),
        count,
        created,
        removed: delta.removed,
        retained: Vec::new(),
    });
    d.intents.push(Intent::ParagraphStructure {
        command: command.into(),
        entry,
        path: scope,
        position: position.map(|p| p.as_str().to_string()),
        count,
    });
}

pub(crate) fn insert(
    d: &mut Draft,
    command: &str,
    target: &str,
    position: &str,
    text: Option<&str>,
    count: Option<usize>,
) -> Result<()> {
    let count = count.unwrap_or(1);
    if !(1..=MAX_COUNT).contains(&count) {
        return Err(invalid("count_out_of_range", "count must be 1..=1024"));
    }
    let position = Position::parse(position)?;
    let text = text.unwrap_or("");
    crate::text::check_new_text_allow_tabs(text)?;
    let node = d.node(target, Some(Kind::Paragraph))?;
    gate(d.doc.paragraph_command_block_reason(command, &node))?;
    let xml = d.doc.doc_of(&node).clone();
    let place = place(&xml, node.el)?;
    if position == Position::Before
        && std::iter::once(node.el)
            .chain(xml.descendants(node.el))
            .any(|i| hp(&xml, i, "secPr"))
    {
        return Err(unsupported(
            "paragraph_before_section_property",
            "inserting before the paragraph that owns the section properties is unsupported",
        ));
    }
    let tabs = crate::text::select_tab_plan(&xml, d.doc.header().map(|h| &**h), node.el, 0, text)?;
    let para_pr = page_break_free_shape(d, &xml, node.el)?;
    let blob = blank_paragraph(&xml, tabs.as_ref(), node.el, text, para_pr.as_deref())?;
    if let Some(plan) = &tabs {
        let copied: Vec<_> = plan
            .shapes()
            .iter()
            .enumerate()
            .filter(|(_, t)| t.source == crate::text::TabTemplateSource::SameTabPr)
            .collect();
        if !copied.is_empty() {
            let details: Vec<_> = copied
                .iter()
                .map(|(i, t)| {
                    json!({
                        "tabOrdinal": i,
                        "targetTabPrIDRef": t.target_tab_pr,
                        "sourceTabPrIDRef": t.source_tab_pr,
                        "sourceParagraphElement": t.source_paragraph,
                        "selectedCodepoint": t.selected_cp,
                        "width": t.width,
                        "leader": t.leader,
                        "type": t.tab_type,
                        "widthComputed": false
                    })
                })
                .collect();
            d.diags.push(
                Diagnostic::error(
                    Code::TabGeometryCopied,
                    Stage::Apply,
                    "new paragraph tab(s) copy width/leader/type from another paragraph with the same tabPrIDRef; the width is copied, not recomputed",
                )
                .with_target(&node.id)
                .with_detail(json!({
                    "source": "same_tab_pr",
                    "tabCount": plan.shapes().len(),
                    "copiedCount": copied.len(),
                    "tabs": details,
                    "widthComputed": false
                })),
            );
        }
    }
    let mut repeated = Vec::with_capacity(blob.len() * count);
    for _ in 0..count {
        repeated.extend_from_slice(&blob);
    }
    let at = match position {
        Position::Before => xml.el(node.el).outer().start,
        Position::After => xml.el(node.el).outer().end,
    };
    let first = place.index + usize::from(position == Position::After);
    let scope = place.scope;
    let remap = NodeRemap::Paragraphs(ParagraphRemap {
        entry: node.entry.clone(),
        scope: scope.clone(),
        children: (0..place.children.len())
            .map(|p| Some(if p >= first { p + count } else { p }))
            .collect(),
    });
    let in_table = table_of(d, &node);
    if in_table.is_none() {
        // Top-level: the new paragraphs have no cache and everything after the
        // target clears from here (design §5.4).
        d.anchor(&node);
    }
    let delta = d.splice_node_change(&node.entry, vec![(at..at, repeated)], &remap)?;
    if let Some(table) = in_table {
        anchor_enclosing_table(d, &table)?;
    }
    report(
        d,
        command,
        &node,
        Some(position),
        count,
        delta,
        vec![node.id.clone()],
        scope,
        !text.is_empty(),
    );
    Ok(())
}

pub(crate) fn delete(
    d: &mut Draft,
    command: &str,
    target: &str,
    count: Option<usize>,
) -> Result<()> {
    let count = count.unwrap_or(1);
    if !(1..=MAX_COUNT).contains(&count) {
        return Err(invalid("count_out_of_range", "count must be 1..=1024"));
    }
    let node = d.node(target, Some(Kind::Paragraph))?;
    // Same decision order as capability discovery (scope before content) so the
    // advertised reason and the execution reason always agree.
    if let Some(reason) = d.doc.paragraph_scope_block_reason(&node) {
        return Err(unsupported(
            &reason,
            "only section paragraphs and table cell paragraphs can be inserted or deleted",
        ));
    }
    if let Some((reason, Some(element))) = d.doc.paragraph_delete_content_violation(&node) {
        return Err(unsupported(
            reason,
            if reason == "paragraph_holds_table" {
                "a paragraph holding a table cannot be deleted"
            } else {
                "the paragraph holds objects, fields or notes that cannot be deleted"
            },
        )
        .with_detail(json!({"element": element})));
    }
    gate(d.doc.paragraph_command_block_reason(command, &node))?;
    let xml = d.doc.doc_of(&node).clone();
    let place = place(&xml, node.el)?;
    if place.index + count > place.children.len() {
        return Err(invalid(
            "paragraph_count_out_of_range",
            format!(
                "paragraphs {}..{} are outside the container's {} children",
                place.index,
                place.index + count,
                place.children.len()
            ),
        ));
    }
    let mut doomed = Vec::with_capacity(count);
    for p in place.index..place.index + count {
        let el = place.children[p];
        if !hp(&xml, el, "p") {
            return Err(unsupported(
                "paragraph_delete_not_contiguous",
                "the paragraphs to delete are not contiguous in their container",
            )
            .with_detail(json!({"element": xml.el(el).qname})));
        }
        doomed.push(el);
    }
    if place.children.iter().filter(|&&c| hp(&xml, c, "p")).count() <= count {
        return Err(unsupported(
            "paragraph_would_empty_container",
            "a container must keep at least one paragraph",
        ));
    }
    // Content rule: each doomed paragraph must pass the shared predicate.
    let mut text_changed = false;
    for &el in &doomed {
        text_changed |= std::iter::once(el)
            .chain(xml.descendants(el))
            .any(|i| hp(&xml, i, "t") && !xml.el(i).inner().is_empty());
        let n = d
            .doc
            .nodes
            .iter()
            .find(|n| n.entry == node.entry && n.el == el)
            .ok_or_else(|| {
                EngineError::new(
                    Code::StateInvariantError,
                    Stage::Apply,
                    "deleted paragraph has no node",
                )
            })?;
        if let Some((reason, element)) = d.doc.paragraph_delete_content_violation(n) {
            let e = unsupported(
                reason,
                if reason == "paragraph_holds_table" {
                    "a paragraph holding a table cannot be deleted"
                } else {
                    "the paragraph holds objects, fields or notes that cannot be deleted"
                },
            );
            return Err(match element {
                Some(element) => e.with_detail(json!({"element": element})),
                None => e,
            });
        }
    }
    let mut cuts: Vec<Cut> = Vec::new();
    for &el in &doomed {
        cuts.push((xml.el(el).outer(), Vec::new()));
    }
    let mut shift = 0;
    let scope = place.scope;
    let remap = NodeRemap::Paragraphs(ParagraphRemap {
        entry: node.entry.clone(),
        scope: scope.clone(),
        children: (0..place.children.len())
            .map(|p| {
                if p >= place.index && p < place.index + count {
                    shift += 1;
                    None
                } else {
                    Some(p - shift)
                }
            })
            .collect(),
    });
    let in_table = table_of(d, &node);
    // The paragraph that takes the deleted place is the shifted survivor.
    // The shifted survivor is the paragraph that takes the deleted place, or
    // the previous one when the range ended the container.
    let neighbour = place.children.get(place.index + count).or_else(|| {
        place
            .index
            .checked_sub(1)
            .and_then(|p| place.children.get(p))
    });
    let next: Option<String> = neighbour
        .and_then(|el| {
            d.doc
                .nodes
                .iter()
                .find(|n| n.entry == node.entry && n.el == *el)
        })
        .map(|n| n.id.clone());
    if in_table.is_none() {
        d.anchor(&node);
    }
    let delta = d.splice_node_change(&node.entry, cuts, &remap)?;
    if let Some(table) = in_table {
        anchor_enclosing_table(d, &table)?;
    }
    report(
        d,
        command,
        &node,
        None,
        count,
        delta,
        next.into_iter().collect(),
        scope,
        text_changed,
    );
    Ok(())
}
