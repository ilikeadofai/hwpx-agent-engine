//! paragraph.format: alignment, percent line spacing, margins and pagination
//! flags (spec §2, §6).
//!
//! The paragraph's current `hh:paraPr` is copied byte-for-byte; only `id`, the
//! requested `hh:align@horizontal`, every `hh:lineSpacing` and the requested
//! `hh:breakSetting` attributes (including copies in `hp:switch` case/default
//! blocks) are rewritten. An existing paraPr that is byte-identical apart from
//! its id is reused instead of adding a new one. Requested pagination flags are
//! fail-closed: a missing `hh:breakSetting` element or missing requested
//! attribute is refused (`UNSUPPORTED`/`paraPr_shape`) rather than synthesized,
//! and only the value span of a requested attribute is spliced (`1`/`0`), so
//! every other byte — including malformed values of unrequested flags and
//! unknown elements/attributes — is preserved.
//!
//! Margins are requested in the `hp:default`/plain unit. The `HwpUnitChar` case
//! stores half of it, so each branch is written in its own scale; a paraPr that
//! does not show that relation is refused (`hae_model::para_shape`).

use crate::{Draft, Intent, ResourceChange};
use hae_diag::{Code, EngineError, Result, Stage};
use hae_model::para_shape::{margin_sites, margin_value};
use hae_model::Kind;
use hae_package::NS_HH;
use hae_xml::{escape_attr, XmlDoc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Alignment {
    Left,
    Right,
    Center,
    Justify,
    Distribute,
    DistributeSpace,
}

impl Alignment {
    pub fn as_str(self) -> &'static str {
        match self {
            Alignment::Left => "LEFT",
            Alignment::Right => "RIGHT",
            Alignment::Center => "CENTER",
            Alignment::Justify => "JUSTIFY",
            Alignment::Distribute => "DISTRIBUTE",
            Alignment::DistributeSpace => "DISTRIBUTE_SPACE",
        }
    }
}

/// Percent line spacing (the only kind supported in 0.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LineSpacing {
    pub kind: LineSpacingKind,
    pub value: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineSpacingKind {
    Percent,
}

/// Optional paragraph pagination flags for `paragraph.format` (spec: TX-05).
///
/// Each `Some` value targets the same-named `hh:breakSetting` attribute inside
/// the target paragraph's `hh:paraPr` and is spliced as `1`/`0`. `None` leaves
/// the original bytes untouched, so an absent flag never rewrites or
/// synthesizes source structure. Serialized flat and camelCase so the public
/// request fields `keepWithNext`/`keepLines`/`widowOrphan`/`pageBreakBefore`
/// map onto it directly; it is defined here (not in `lib.rs`) only until the
/// parent exports it and widens `EditOp::ParagraphFormat`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pagination {
    pub keep_with_next: Option<bool>,
    pub keep_lines: Option<bool>,
    pub widow_orphan: Option<bool>,
    pub page_break_before: Option<bool>,
}

impl Pagination {
    /// `(hh:breakSetting attribute, requested value)` in a stable order,
    /// matching the independent verifier's derivation.
    fn flags(self) -> [(&'static str, Option<bool>); 4] {
        [
            ("keepWithNext", self.keep_with_next),
            ("keepLines", self.keep_lines),
            ("widowOrphan", self.widow_orphan),
            ("pageBreakBefore", self.page_break_before),
        ]
    }

    /// True when no flag is requested, so this adds nothing to the request.
    pub fn is_empty(self) -> bool {
        self.flags().iter().all(|(_, value)| value.is_none())
    }
}

/// Largest margin, indent or spacing magnitude (default-branch HWPUNIT).
pub(crate) const MAX_MARGIN: i64 = 200_000;

/// Optional paragraph margins for `paragraph.format`, in the unit of the
/// `hp:default` branch. `indent` is the first-line indent; negative hangs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParagraphMargins {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin_left: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin_right: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indent: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacing_before: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacing_after: Option<i64>,
}

impl ParagraphMargins {
    /// `(request field, hc:* child of hh:margin, requested value)`.
    fn fields(self) -> [(&'static str, &'static str, Option<i64>); 5] {
        [
            ("marginLeft", "left", self.margin_left),
            ("marginRight", "right", self.margin_right),
            ("indent", "intent", self.indent),
            ("spacingBefore", "prev", self.spacing_before),
            ("spacingAfter", "next", self.spacing_after),
        ]
    }

    /// True when no margin is requested.
    pub fn is_empty(&self) -> bool {
        self.fields().iter().all(|(_, _, value)| value.is_none())
    }

    fn check_range(self) -> Result<()> {
        for (name, _, value) in self.fields() {
            let min = if name == "indent" { -MAX_MARGIN } else { 0 };
            if value.is_some_and(|v| !(min..=MAX_MARGIN).contains(&v)) {
                return Err(EngineError::new(
                    Code::InvalidArgument,
                    Stage::Validate,
                    format!("{name} must be {min}..={MAX_MARGIN}"),
                )
                .with_reason("margin_out_of_range"));
            }
        }
        Ok(())
    }
}

/// Everything one `paragraph.format` request changes in a paraPr.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ShapeChange {
    pub align: Option<Alignment>,
    pub line_spacing: Option<LineSpacing>,
    pub pagination: Pagination,
    pub margins: ParagraphMargins,
}

impl ShapeChange {
    fn is_empty(self) -> bool {
        self.align.is_none()
            && self.line_spacing.is_none()
            && self.pagination.is_empty()
            && self.margins.is_empty()
    }
}

/// Value splices for the requested margins, each branch in its own scale.
fn margin_edits(
    doc: &XmlDoc,
    pp: usize,
    margins: ParagraphMargins,
) -> Result<Vec<(Range<usize>, Vec<u8>)>> {
    let mut edits = Vec::new();
    if margins.is_empty() {
        return Ok(edits);
    }
    let sites = margin_sites(doc, pp)
        .ok_or_else(|| unsupported("paraPr margins are missing or have no determinable unit"))?;
    for site in sites {
        for (name, child, value) in margins.fields() {
            let Some(value) = value else { continue };
            let el = margin_value(doc, site.el, child).ok_or_else(|| {
                unsupported(format!(
                    "paraPr margin has no single value of a known unit for {name}"
                ))
            })?;
            let written = if !site.halved {
                value
            } else if value % 2 == 0 {
                value / 2
            } else {
                return Err(EngineError::new(
                    Code::InvalidArgument,
                    Stage::Validate,
                    format!("{name} must be even: this paragraph shape also stores half of it"),
                )
                .with_reason("margin_not_representable"));
            };
            let a = doc
                .el(el)
                .attr("value")
                .ok_or_else(|| unsupported("margin without value"))?;
            edits.push((a.value_span.clone(), written.to_string().into_bytes()));
            if let Some(u) = doc.el(el).attr("unit").filter(|u| u.value != "HWPUNIT") {
                edits.push((u.value_span.clone(), b"HWPUNIT".to_vec()));
            }
        }
    }
    Ok(edits)
}

fn hh(doc: &XmlDoc, i: usize, local: &str) -> bool {
    let e = doc.el(i);
    e.local == local && e.ns.as_deref() == Some(NS_HH)
}

fn unsupported(msg: impl Into<String>) -> EngineError {
    EngineError::new(Code::Unsupported, Stage::Validate, msg).with_reason("paraPr_shape")
}

/// Splices (relative to `pp_start`) that turn paraPr `pp` into the target.
pub(crate) fn rewrite(
    doc: &XmlDoc,
    pp: usize,
    new_id: &str,
    change: ShapeChange,
) -> Result<Vec<u8>> {
    let ShapeChange {
        align,
        line_spacing: ls,
        pagination,
        margins,
    } = change;
    let base = doc.el(pp).outer();
    let mut edits: Vec<(Range<usize>, Vec<u8>)> = Vec::new();
    let id = doc.el(pp).attr("id").ok_or_else(|| {
        EngineError::new(Code::Unsupported, Stage::Validate, "paraPr without id")
            .with_reason("paraPr_without_id")
    })?;
    edits.push((id.value_span.clone(), escape_attr(new_id).into_bytes()));
    let mut saw_align = false;
    let mut saw_ls = false;
    let mut saw_break = false;
    for d in doc.descendants(pp) {
        if let Some(a) = align {
            if hh(doc, d, "align") {
                saw_align = true;
                let h = doc.el(d).attr("horizontal").ok_or_else(|| {
                    EngineError::new(
                        Code::Unsupported,
                        Stage::Validate,
                        "align without horizontal",
                    )
                    .with_reason("paraPr_shape")
                })?;
                edits.push((h.value_span.clone(), a.as_str().as_bytes().to_vec()));
            }
        }
        if let Some(l) = ls {
            if hh(doc, d, "lineSpacing") {
                saw_ls = true;
                let e = doc.el(d);
                let ty = e.attr("type").ok_or_else(|| {
                    EngineError::new(
                        Code::Unsupported,
                        Stage::Validate,
                        "lineSpacing without type",
                    )
                    .with_reason("paraPr_shape")
                })?;
                let v = e.attr("value").ok_or_else(|| {
                    EngineError::new(
                        Code::Unsupported,
                        Stage::Validate,
                        "lineSpacing without value",
                    )
                    .with_reason("paraPr_shape")
                })?;
                edits.push((ty.value_span.clone(), b"PERCENT".to_vec()));
                edits.push((v.value_span.clone(), l.value.to_string().into_bytes()));
            }
        }
        if hh(doc, d, "breakSetting") {
            let mut touched = false;
            for (name, value) in pagination.flags() {
                if let Some(value) = value {
                    let a = doc.el(d).attr(name).ok_or_else(|| {
                        EngineError::new(
                            Code::Unsupported,
                            Stage::Validate,
                            format!("breakSetting without {name}"),
                        )
                        .with_reason("paraPr_shape")
                    })?;
                    edits.push((
                        a.value_span.clone(),
                        if value { b"1".to_vec() } else { b"0".to_vec() },
                    ));
                    touched = true;
                }
            }
            if touched {
                saw_break = true;
            }
        }
    }
    if (align.is_some() && !saw_align)
        || (ls.is_some() && !saw_ls)
        || (!pagination.is_empty() && !saw_break)
    {
        return Err(EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            "paraPr lacks the element to change",
        )
        .with_reason("paraPr_shape"));
    }
    edits.extend(margin_edits(doc, pp, margins)?);
    edits.sort_by_key(|(r, _)| r.start);
    let src = &doc.bytes()[base.clone()];
    let mut out = Vec::with_capacity(src.len());
    let mut last = 0;
    for (r, rep) in edits {
        out.extend_from_slice(&src[last..r.start - base.start]);
        out.extend_from_slice(&rep);
        last = r.end - base.start;
    }
    out.extend_from_slice(&src[last..]);
    Ok(out)
}

/// paraPr bytes with the id value blanked, for equality comparison.
fn canonical(doc: &XmlDoc, pp: usize) -> Option<Vec<u8>> {
    let base = doc.el(pp).outer();
    let id = doc.el(pp).attr("id")?;
    let src = &doc.bytes()[base.clone()];
    let mut v = src[..id.value_span.start - base.start].to_vec();
    v.extend_from_slice(&src[id.value_span.end - base.start..]);
    Some(v)
}

pub(crate) fn paragraph_format(d: &mut Draft, target: &str, change: ShapeChange) -> Result<()> {
    let ShapeChange {
        align,
        line_spacing: ls,
        pagination,
        margins,
    } = change;
    let para = d.node(target, Some(Kind::Paragraph))?;
    if change.is_empty() {
        return Err(
            EngineError::new(Code::InvalidRequest, Stage::Validate, "nothing to change")
                .with_target(target),
        );
    }
    if let Some(l) = ls {
        if !(1..=1000).contains(&l.value) {
            return Err(EngineError::new(
                Code::InvalidRequest,
                Stage::Validate,
                "line spacing percent must be 1..1000",
            ));
        }
    }
    margins.check_range()?;
    let sdoc = d.doc.doc_of(&para).clone();
    let pref = sdoc.el(para.el).attr("paraPrIDRef").ok_or_else(|| {
        EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            "paragraph has no paraPrIDRef",
        )
        .with_reason("no_paraPr")
    })?;
    let (use_id, added) = resolve_para_pr(d, &pref.value, change)?;
    if use_id == pref.value {
        return Ok(()); // already formatted that way
    }
    let pref_span = pref.value_span.clone();
    d.splice_entry(
        &para.entry,
        vec![(pref_span, escape_attr(&use_id).into_bytes())],
    )?;
    let p2 = d.doc.require(target, Some(Kind::Paragraph))?.clone();
    if d.doc.doc_of(&p2).el(p2.el).attr_value("paraPrIDRef") != Some(use_id.as_str()) {
        return Err(EngineError::new(
            Code::StateInvariantError,
            Stage::Apply,
            "paraPrIDRef not updated",
        ));
    }
    d.resources.push(ResourceChange {
        kind: "paraPr",
        resource_id: use_id.clone(),
        action: if added { "added" } else { "reused" },
    });
    d.anchor(&p2);
    let path = d.doc.doc_of(&p2).path(p2.el);
    d.intents.push(Intent::ParagraphFormat {
        entry: p2.entry.clone(),
        path,
        alignment: align.map(|a| a.as_str().to_string()),
        line_spacing_percent: ls.map(|l| l.value),
        keep_with_next: pagination.keep_with_next,
        keep_lines: pagination.keep_lines,
        widow_orphan: pagination.widow_orphan,
        page_break_before: pagination.page_break_before,
        margins,
    });
    d.changed.push(target.to_string());
    Ok(())
}

/// Whether the definition `id` starts its paragraph on a new page.
pub(crate) fn breaks_page_before(d: &Draft, id: &str) -> bool {
    let Some(h) = d.doc.header() else {
        return false;
    };
    h.iter()
        .find(|(i, e)| hh(h, *i, "paraPr") && e.attr_value("id") == Some(id))
        .is_some_and(|(p, _)| {
            h.descendants(p).any(|i| {
                hh(h, i, "breakSetting")
                    && matches!(h.el(i).attr_value("pageBreakBefore"), Some("1" | "true"))
            })
        })
}

/// The id of the paragraph definition equal to `pref` plus the requested
/// changes: an existing equivalent one, or a clone appended to the header.
/// Returns `(id, added)`.
pub(crate) fn resolve_para_pr(
    d: &mut Draft,
    pref: &str,
    change: ShapeChange,
) -> Result<(String, bool)> {
    let header_name = d.doc.info.header.clone().ok_or_else(|| {
        EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            "document has no header.xml",
        )
        .with_reason("no_header")
    })?;
    let hdoc = d.doc.xml[&header_name].clone();
    let containers: Vec<usize> = hdoc
        .iter()
        .map(|(i, _)| i)
        .filter(|&i| hh(&hdoc, i, "paraProperties"))
        .collect();
    if containers.len() != 1 {
        return Err(unsupported("ambiguous paraProperties"));
    }
    let props = containers[0];
    let pps: Vec<usize> = hdoc
        .el(props)
        .children
        .iter()
        .copied()
        .filter(|&c| hh(&hdoc, c, "paraPr"))
        .collect();
    // Validate every definition id up front, matching the save gate: an id we
    // cannot trust must not drive allocation. Duplicate detection is lexical
    // (raw id string) exactly like the independent verifier and `char_format`;
    // the numeric parse is kept separately only to derive the max id and drive
    // checked allocation, so `"1"` and `"01"` are two distinct definitions.
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut max_id: Option<u64> = None;
    for &p in &pps {
        let id = hdoc
            .el(p)
            .attr("id")
            .ok_or_else(|| unsupported("paraPr without id"))?;
        if !seen.insert(id.value.as_str()) {
            return Err(unsupported("duplicate paraPr id"));
        }
        let n: u64 = id
            .value
            .parse()
            .map_err(|_| unsupported("non-numeric paraPr id"))?;
        max_id = Some(max_id.map_or(n, |m| m.max(n)));
    }
    let cur = *pps
        .iter()
        .find(|&&p| hdoc.el(p).attr_value("id") == Some(pref))
        .ok_or_else(|| {
            EngineError::new(
                Code::Unsupported,
                Stage::Validate,
                format!("paraPr {pref} not found"),
            )
        })?;
    // Canonical requested definition: the current bytes with the requested
    // changes and a blank id. Reusing an equivalent definition (or the current
    // one, when it already matches) must never allocate a new id.
    let cand_canon = rewrite(&hdoc, cur, "", change)?;
    let reuse = pps
        .iter()
        .copied()
        .find(|&p| canonical(&hdoc, p).as_deref() == Some(cand_canon.as_slice()));
    let resolved = match reuse {
        Some(p) => (
            hdoc.el(p).attr_value("id").unwrap_or_default().to_string(),
            false,
        ),
        None => {
            let new_id = max_id
                .and_then(|m| m.checked_add(1))
                .ok_or_else(|| unsupported("paragraph property ID exhausted"))?
                .to_string();
            let candidate = rewrite(&hdoc, cur, &new_id, change)?;
            // Append before </hh:paraProperties> and bump itemCnt. A count we
            // cannot trust is rejected instead of being silently repaired.
            let end = hdoc.el(props).end.clone().ok_or_else(|| {
                EngineError::new(Code::Unsupported, Stage::Validate, "empty paraProperties")
                    .with_reason("paraPr_shape")
            })?;
            let mut edits = vec![(end.start..end.start, candidate)];
            if let Some(c) = hdoc.el(props).attr("itemCnt") {
                let n: u64 = c
                    .value
                    .parse()
                    .map_err(|_| unsupported("invalid paraProperties itemCnt"))?;
                if n != pps.len() as u64 {
                    return Err(unsupported("inconsistent paraProperties itemCnt"));
                }
                let next = n
                    .checked_add(1)
                    .ok_or_else(|| unsupported("paraProperties itemCnt overflow"))?;
                edits.push((c.value_span.clone(), next.to_string().into_bytes()));
            }
            d.splice_entry(&header_name, edits)?;
            (new_id, true)
        }
    };
    Ok(resolved)
}
