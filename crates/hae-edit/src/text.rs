//! text.replace and cell.setText (spec §6).

use crate::{Draft, Intent};
use hae_diag::{Code, Diagnostic, EngineError, Result, Stage};
use hae_model::{is_hp, Kind, Node, ParaText, Piece, PieceKind};
use hae_package::NS_HH;
use hae_xml::{escape_attr, escape_text, is_xml_char, XmlDoc};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

/// Where the inserted text goes relative to an explicitly named control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextPlacement {
    Before,
    After,
}

/// Explicit zero-length insertion anchored at one control piece. `control` is
/// the 0-based ordinal among the paragraph's control pieces in text order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextInsertAt {
    pub control: usize,
    pub placement: TextPlacement,
}

/// Where surviving covered controls go relative to the inserted text when
/// `controls=preserve` replaces a range that crosses controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControlsPlacement {
    /// Backwards-compatible default: text replaces the first covered text
    /// fragment, so covered controls that followed it stay after the text.
    #[default]
    AfterText,
    /// Place the text after the last covered control: every surviving covered
    /// control precedes the inserted text.
    BeforeText,
}

/// One replacement request in paragraph codepoint coordinates. Grouping the
/// arguments prevents callers from mixing the new text, preservation policy and
/// control placement by position.
pub(crate) struct ReplaceSpec<'a> {
    pub cps: Range<usize>,
    pub new: &'a str,
    pub preserve: bool,
    pub controls_placement: ControlsPlacement,
}

/// Public `text.replace` request after parameter validation.
pub(crate) struct TextReplaceRequest<'a> {
    pub range: Option<Range<usize>>,
    pub insert_at: Option<TextInsertAt>,
    pub new: &'a str,
    pub preserve: bool,
    pub controls_placement: ControlsPlacement,
}

/// Where a copied native tab geometry came from. A same-paragraph tab is the
/// closest available evidence; a same-`tabPrIDRef` tab is a deliberate fallback
/// that is reported to the caller and is never silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabTemplateSource {
    SameParagraph,
    SameTabPr,
}

/// The complete `width`/`leader`/`type` set copied from one existing native
/// `hp:tab`. New tabs reuse native attributes instead of inventing geometry.
/// `width` is a cached advance copied from the donor position; it is not
/// recomputed from font metrics or the current cursor.
#[derive(Debug, Clone)]
pub(crate) struct TabTemplate {
    pub(crate) width: String,
    pub(crate) leader: String,
    pub(crate) tab_type: String,
    pub(crate) source: TabTemplateSource,
    pub(crate) source_tab_pr: Option<String>,
    pub(crate) target_tab_pr: Option<String>,
    pub(crate) source_paragraph: Option<usize>,
    /// Codepoint position in the pre-edit paragraph that selected this donor.
    pub(crate) selected_cp: usize,
}

impl TabTemplate {
    fn element(&self, qname: &str) -> String {
        format!(
            "<{qname} width=\"{}\" leader=\"{}\" type=\"{}\"/>",
            escape_attr(&self.width),
            escape_attr(&self.leader),
            escape_attr(&self.tab_type)
        )
    }
}

/// One plan for every literal tab in the replacement, in request order. Each
/// inserted tab gets its own contextual donor selection; a multi-tab request is
/// never flattened to one width/type guess.
#[derive(Debug, Clone, Default)]
pub(crate) struct TabPlan {
    shapes: Vec<TabTemplate>,
}

impl TabPlan {
    fn element(&self, qname: &str, ordinal: usize) -> Result<String> {
        let shape = self.shapes.get(ordinal).ok_or_else(|| {
            EngineError::new(
                Code::Unsupported,
                Stage::Validate,
                "literal tab has no contextual native tab template",
            )
            .with_reason("no_native_tab_template")
        })?;
        Ok(shape.element(qname))
    }

    pub(crate) fn shapes(&self) -> &[TabTemplate] {
        &self.shapes
    }
}

/// Numeric `hp:tab@type` to the `hh:tabItem@type` literal. The corpus in
/// `tests/fixtures/corpus` witnesses 1=LEFT, 2=RIGHT and 4=DECIMAL; 3=CENTER is
/// the remaining enum value and is accepted but not corpus-witnessed.
fn tab_type_name(v: &str) -> Option<&'static str> {
    match v {
        "1" => Some("LEFT"),
        "2" => Some("RIGHT"),
        "3" => Some("CENTER"),
        "4" => Some("DECIMAL"),
        _ => None,
    }
}

/// Numeric `hp:tab@leader` to the `hh:tabItem@leader` literal (the HWP
/// fill-type numbering; the vendored rhwp parser documents the same mapping).
fn tab_leader_name(v: &str) -> Option<&'static str> {
    match v {
        "0" => Some("NONE"),
        "1" => Some("SOLID"),
        "2" => Some("DOT"),
        "3" => Some("DASH"),
        "4" => Some("DASH_DOT"),
        "5" => Some("DASH_DOT_DOT"),
        "6" => Some("LONG_DASH"),
        "7" => Some("CIRCLE"),
        "8" => Some("DOUBLE_SLIM"),
        "9" => Some("SLIM_THICK"),
        "10" => Some("THICK_SLIM"),
        "11" => Some("SLIM_THICK_SLIM"),
        _ => None,
    }
}

fn is_hh(e: &hae_xml::Element) -> bool {
    e.ns.as_deref() == Some(NS_HH)
}

#[derive(Clone)]
struct TabAttrs {
    width: String,
    leader: String,
    tab_type: String,
}

/// Complete native tab attributes, or `None` for bare/partial/unknown shapes.
fn complete_tab(doc: &XmlDoc, el: usize) -> Option<TabAttrs> {
    let e = doc.el(el);
    if !(is_hp(e.ns.as_deref()) && e.local == "tab") {
        return None;
    }
    let width = e.attr_value("width")?;
    let leader = e.attr_value("leader")?;
    let tab_type = e.attr_value("type")?;
    tab_type_name(tab_type)?;
    tab_leader_name(leader)?;
    Some(TabAttrs {
        width: width.to_string(),
        leader: leader.to_string(),
        tab_type: tab_type.to_string(),
    })
}

/// `hh:paraPr` id -> `tabPrIDRef`, built once per request. The OWPML model
/// defaults `CParaShapeType::m_uTabPrIDRef` to 0, so an absent attribute means
/// tabPr 0. A missing paragraph `paraPrIDRef` or an unresolved `paraPr` id is
/// not defaulted; nothing is inferred.
fn para_pr_tab_index(header: Option<&XmlDoc>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(header) = header else {
        return out;
    };
    for (_, e) in header.iter() {
        if is_hh(e) && e.local == "paraPr" {
            if let Some(id) = e.attr_value("id") {
                out.insert(
                    id.to_string(),
                    e.attr_value("tabPrIDRef").unwrap_or("0").to_string(),
                );
            }
        }
    }
    out
}

fn target_tab_pr(
    section: &XmlDoc,
    para_prs: &BTreeMap<String, String>,
    para_el: usize,
) -> Option<String> {
    let para_pr = section.el(para_el).attr_value("paraPrIDRef")?;
    para_prs.get(para_pr).cloned()
}

/// Namespace URIs declared anywhere in the header/section roots. OWPML
/// `hp:switch` selects a `hp:case` only when its `hp:required-namespace` is
/// available; otherwise the `hp:default` branch applies.
fn declared_namespaces(header: Option<&XmlDoc>, section: &XmlDoc) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |doc: &XmlDoc| {
        for (_, e) in doc.iter() {
            for a in &e.attrs {
                if a.qname == "xmlns" || a.qname.starts_with("xmlns:") {
                    out.insert(a.value.clone());
                }
            }
        }
    };
    if let Some(header) = header {
        add(header);
    }
    add(section);
    out
}

fn required_namespace(e: &hae_xml::Element) -> Option<&str> {
    e.attrs
        .iter()
        .find(|a| a.local == "required-namespace")
        .map(|a| a.value.as_str())
}

fn tab_items_under(doc: &XmlDoc, root: usize, out: &mut Vec<(String, String)>) {
    for i in std::iter::once(root).chain(doc.descendants(root)) {
        let e = doc.el(i);
        if is_hh(e) && e.local == "tabItem" {
            if let (Some(t), Some(l)) = (e.attr_value("type"), e.attr_value("leader")) {
                out.push((t.to_string(), l.to_string()));
            }
        }
    }
}

/// Tab stops of one `hh:tabPr`, as `(type, leader)` pairs. `Some(empty)` means
/// the definition exists but declares no stops; `None` means no definition.
/// Each `hp:switch` contributes only its applicable case/default branch, so
/// HWPUNIT and default stops are not flattened into one union.
fn tab_stops(
    header: Option<&XmlDoc>,
    tab_pr: &str,
    namespaces: &BTreeSet<String>,
) -> Option<Vec<(String, String)>> {
    let header = header?;
    let (tp, _) = header
        .iter()
        .find(|(_, e)| is_hh(e) && e.local == "tabPr" && e.attr_value("id") == Some(tab_pr))?;
    let mut out = Vec::new();
    for &child in &header.el(tp).children {
        let e = header.el(child);
        if is_hh(e) && e.local == "tabItem" {
            if let (Some(t), Some(l)) = (e.attr_value("type"), e.attr_value("leader")) {
                out.push((t.to_string(), l.to_string()));
            }
        } else if is_hp(e.ns.as_deref()) && e.local == "switch" {
            let mut chosen = None;
            let mut default = None;
            for &branch in &e.children {
                let b = header.el(branch);
                if is_hp(b.ns.as_deref()) && b.local == "case" {
                    if required_namespace(b).is_some_and(|ns| namespaces.contains(ns))
                        && chosen.is_none()
                    {
                        chosen = Some(branch);
                    }
                } else if is_hp(b.ns.as_deref()) && b.local == "default" && default.is_none() {
                    default = Some(branch);
                }
            }
            if let Some(branch) = chosen.or(default) {
                tab_items_under(header, branch, &mut out);
            }
        }
    }
    Some(out)
}

/// Native tab elements owned by this paragraph's runs (not nested table cells).
fn own_tab_elements(section: &XmlDoc, para_el: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for &run in &section.el(para_el).children {
        let r = section.el(run);
        if !(is_hp(r.ns.as_deref()) && r.local == "run") {
            continue;
        }
        for &c in &r.children {
            let e = section.el(c);
            if is_hp(e.ns.as_deref()) && e.local == "t" {
                for &g in &e.children {
                    if is_hp(section.el(g).ns.as_deref()) && section.el(g).local == "tab" {
                        out.push(g);
                    }
                }
            } else if is_hp(e.ns.as_deref()) && e.local == "tab" {
                out.push(c);
            }
        }
    }
    out
}

fn tab_positions(section: &XmlDoc, para_el: usize) -> Vec<(usize, usize)> {
    let pt = ParaText::build(section, para_el);
    pt.pieces
        .iter()
        .filter_map(|p| match &p.kind {
            PieceKind::Control { el, name } if name == "tab" => Some((*el, p.cp_start)),
            _ => None,
        })
        .collect()
}

fn eligible(attrs: &TabAttrs, stops: &Option<Vec<(String, String)>>) -> bool {
    let (Some(t), Some(l)) = (
        tab_type_name(&attrs.tab_type),
        tab_leader_name(&attrs.leader),
    ) else {
        return false;
    };
    match stops {
        Some(v) if !v.is_empty() => v.iter().any(|(st, sl)| st == t && sl == l),
        // No declared stops: the donor tab itself is the only evidence.
        _ => true,
    }
}

/// Bounded donor index. The paragraph scan stops after this many candidate
/// paragraphs; an incomplete search is reported, never silently widened.
const MAX_TAB_DONOR_PARAGRAPHS: usize = 4096;

struct TabCatalog {
    target_pr: Option<String>,
    stops: Option<Vec<(String, String)>>,
    same: Vec<(usize, TabAttrs)>,
    before: Option<(usize, Vec<(usize, TabAttrs)>)>,
    after: Option<(usize, Vec<(usize, TabAttrs)>)>,
    truncated: bool,
    same_paragraph_complete: usize,
    target_paragraph: usize,
}

impl TabCatalog {
    fn build(section: &XmlDoc, header: Option<&XmlDoc>, para_el: usize) -> TabCatalog {
        let namespaces = declared_namespaces(header, section);
        let para_prs = para_pr_tab_index(header);
        let target_pr = target_tab_pr(section, &para_prs, para_el);
        let stops = target_pr
            .as_deref()
            .and_then(|id| tab_stops(header, id, &namespaces));
        let same: Vec<(usize, TabAttrs)> = tab_positions(section, para_el)
            .into_iter()
            .filter_map(|(el, cp)| complete_tab(section, el).map(|attrs| (cp, attrs)))
            .filter(|(_, attrs)| eligible(attrs, &stops))
            .collect();
        let same_paragraph_complete = tab_positions(section, para_el)
            .into_iter()
            .filter(|&(el, _)| complete_tab(section, el).is_some())
            .count();
        let mut before = None;
        let mut after = None;
        let mut truncated = false;
        if let Some(want) = target_pr.as_deref() {
            let mut paragraphs = 0usize;
            for (i, e) in section.iter() {
                if !(is_hp(e.ns.as_deref()) && e.local == "p") {
                    continue;
                }
                paragraphs += 1;
                if paragraphs > MAX_TAB_DONOR_PARAGRAPHS {
                    truncated = true;
                    break;
                }
                if i == para_el {
                    continue;
                }
                if target_tab_pr(section, &para_prs, i).as_deref() != Some(want) {
                    continue;
                }
                if own_tab_elements(section, i).is_empty() {
                    continue;
                }
                let tabs: Vec<(usize, TabAttrs)> = tab_positions(section, i)
                    .into_iter()
                    .filter_map(|(el, cp)| complete_tab(section, el).map(|attrs| (cp, attrs)))
                    .filter(|(_, attrs)| eligible(attrs, &stops))
                    .collect();
                if tabs.is_empty() {
                    continue;
                }
                if i < para_el {
                    before = Some((i, tabs));
                } else {
                    // Document order: the first later matching paragraph is the
                    // nearest following one; later paragraphs cannot be closer.
                    after = Some((i, tabs));
                    break;
                }
            }
        }
        TabCatalog {
            target_pr,
            stops,
            same,
            before,
            after,
            truncated,
            same_paragraph_complete,
            target_paragraph: para_el,
        }
    }

    fn closest(tabs: &[(usize, TabAttrs)], cp: usize) -> Option<&TabAttrs> {
        tabs.iter()
            .min_by_key(|(tab_cp, _)| (tab_cp.abs_diff(cp), *tab_cp))
            .map(|(_, attrs)| attrs)
    }

    fn shape(
        &self,
        attrs: &TabAttrs,
        source: TabTemplateSource,
        source_paragraph: usize,
        cp: usize,
    ) -> TabTemplate {
        TabTemplate {
            width: attrs.width.clone(),
            leader: attrs.leader.clone(),
            tab_type: attrs.tab_type.clone(),
            source,
            source_tab_pr: self.target_pr.clone(),
            target_tab_pr: self.target_pr.clone(),
            source_paragraph: Some(source_paragraph),
            selected_cp: cp,
        }
    }

    fn select(&self, cp: usize) -> Result<TabTemplate> {
        if let Some(attrs) = Self::closest(&self.same, cp) {
            return Ok(self.shape(
                attrs,
                TabTemplateSource::SameParagraph,
                self.target_paragraph,
                cp,
            ));
        }
        if let Some((p, tabs)) = &self.before {
            if let Some(attrs) = Self::closest(tabs, cp) {
                return Ok(self.shape(attrs, TabTemplateSource::SameTabPr, *p, cp));
            }
        }
        if let Some((p, tabs)) = &self.after {
            if let Some(attrs) = Self::closest(tabs, cp) {
                return Ok(self.shape(attrs, TabTemplateSource::SameTabPr, *p, cp));
            }
        }
        Err(EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            "no complete native hp:tab exists in the target paragraph or a paragraph with the same tabPrIDRef",
        )
        .with_reason("no_native_tab_template")
        .with_detail(serde_json::json!({
            "targetTabPrIDRef": self.target_pr,
            "tabStopCount": self.stops.as_ref().map(|s| s.len()),
            "sameParagraphCompleteTabs": self.same_paragraph_complete,
            "donorSearchTruncated": self.truncated,
            "maxDonorParagraphs": MAX_TAB_DONOR_PARAGRAPHS,
            "hint": "new tabs copy a native tab in the same paragraph or the same tabPrIDRef; width is copied, not computed"
        })))
    }
}

/// Select one contextual donor for each literal tab in `text`. The projected
/// codepoint advances through the replacement, so two tabs in one request are
/// not forced onto one donor. `anchor_cp` is the actual splice position, not a
/// range start that a covered control may precede.
pub(crate) fn select_tab_plan(
    section: &XmlDoc,
    header: Option<&XmlDoc>,
    para_el: usize,
    anchor_cp: usize,
    text: &str,
) -> Result<Option<TabPlan>> {
    if !text.contains('\t') {
        return Ok(None);
    }
    let catalog = TabCatalog::build(section, header, para_el);
    let mut shapes = Vec::new();
    let mut cp = anchor_cp;
    for (i, part) in text.split('\t').enumerate() {
        if i > 0 {
            shapes.push(catalog.select(cp)?);
            cp += 1;
        }
        cp += part.chars().count();
    }
    Ok(Some(TabPlan { shapes }))
}

/// Strict text check for commands that do not create native tabs.
pub(crate) fn check_new_text(text: &str) -> Result<()> {
    if text.contains(['\t', '\n', '\r']) {
        return Err(EngineError::new(
            Code::InvalidRequest,
            Stage::Validate,
            "replacement text must not contain tabs or line breaks",
        )
        .with_reason("tab_or_line_break_in_text"));
    }
    check_xml_text(text)
}

/// `text.replace` and `paragraph.insert` accept literal tabs and turn them into
/// native `hp:tab` elements. `cell.setText` keeps its strict no-tab policy, but
/// a cell paragraph can still be edited through `text.replace`. Line breaks
/// remain unsupported.
pub(crate) fn check_new_text_allow_tabs(text: &str) -> Result<()> {
    if text.contains(['\n', '\r']) {
        return Err(EngineError::new(
            Code::InvalidRequest,
            Stage::Validate,
            "replacement text must not contain line breaks",
        )
        .with_reason("line_break_in_text"));
    }
    check_xml_text(text)
}

fn check_xml_text(text: &str) -> Result<()> {
    if let Some(c) = text.chars().find(|&c| !is_xml_char(c)) {
        return Err(EngineError::new(
            Code::InvalidRequest,
            Stage::Validate,
            format!(
                "replacement contains forbidden character U+{:04X}",
                c as u32
            ),
        )
        .with_reason("forbidden_xml_character"));
    }
    Ok(())
}

fn key_prefix(qname: &str) -> &str {
    match qname.split_once(':') {
        Some((prefix, _)) => &qname[..prefix.len() + 1],
        None => "",
    }
}

pub(crate) fn child_qname(qname: &str, local: &str) -> String {
    format!("{}{local}", key_prefix(qname))
}

/// Mixed content for an `hp:t`: escaped character data with each literal tab
/// replaced by a native tab element bound to the same namespace as its parent.
/// `tabs` is required exactly when `text` contains a literal tab; each tab uses
/// its own contextual donor. A missing template is an explicit refusal, never a
/// panic.
pub(crate) fn content_xml(
    text: &str,
    parent_qname: &str,
    tabs: Option<&TabPlan>,
) -> Result<String> {
    let tab = child_qname(parent_qname, "tab");
    let mut out = String::new();
    for (i, part) in text.split('\t').enumerate() {
        if i > 0 {
            let plan = tabs.ok_or_else(|| {
                EngineError::new(
                    Code::Unsupported,
                    Stage::Validate,
                    "literal tab has no contextual native tab template",
                )
                .with_reason("no_native_tab_template")
            })?;
            out.push_str(&plan.element(&tab, i - 1)?);
        }
        out.push_str(&escape_text(part));
    }
    Ok(out)
}

/// One new `hp:t` sibling in the run's namespace.
fn text_element(run_qname: &str, text: &str, tabs: Option<&TabPlan>) -> Result<String> {
    let t = child_qname(run_qname, "t");
    Ok(format!("<{t}>{}</{t}>", content_xml(text, &t, tabs)?))
}

/// Exact source bytes of the selected codepoints inside one text/ref piece.
fn piece_range(doc: &XmlDoc, p: &Piece, cps: Range<usize>) -> Range<usize> {
    let s = cps.start.max(p.cp_start);
    let e = cps.end.min(p.cp_start + p.cp_len);
    match &p.kind {
        PieceKind::Text { raw } => {
            let value = std::str::from_utf8(&doc.bytes()[raw.clone()]).unwrap_or("");
            let at = |cp: usize| {
                raw.start
                    + value
                        .char_indices()
                        .nth(cp - p.cp_start)
                        .map_or(value.len(), |(i, _)| i)
            };
            at(s)..at(e)
        }
        PieceKind::Ref { raw } => raw.clone(),
        _ => unreachable!("piece_range only maps text/ref pieces"),
    }
}

/// Known attributes of hp:t; anything else is uninterpreted (spec §6).
use hae_model::para::TEXT_ATTRS as T_ATTRS;

pub(crate) type Splice = (Range<usize>, Vec<u8>);

/// Splices that replace codepoints `cps` of the paragraph with `new`.
pub(crate) fn plan_replace(
    d: &Draft,
    para: &Node,
    pt: &ParaText,
    spec: &ReplaceSpec<'_>,
) -> Result<(Vec<Splice>, Option<Diagnostic>, Option<TabPlan>)> {
    let cps = spec.cps.clone();
    let new = spec.new;
    let preserve = spec.preserve;
    let controls_placement = spec.controls_placement;
    let doc = d.doc.doc_of(para);
    if preserve && pt.field_in_range(doc, cps.clone()) {
        return Err(EngineError::new(
            Code::RangeCrossesControl,
            Stage::Validate,
            "preserve range contains a field boundary; use field.setText for the field's own text",
        )
        .with_reason("field_boundary_in_range")
        .with_target(&para.id));
    }
    let covered: Vec<(usize, &Piece)> = pt
        .pieces
        .iter()
        .enumerate()
        .filter(|(_, p)| p.cp_start < cps.end && cps.start < p.cp_start + p.cp_len)
        .collect();
    for (_, p) in &covered {
        match &p.kind {
            PieceKind::Control { .. } if preserve => {}
            PieceKind::Control { name, .. } => {
                let message = if pt.field_in_range(doc, cps.clone()) {
                    "range crosses a field marker; use field.setText for the field's own text"
                        .into()
                } else {
                    format!("range crosses a {name} control")
                };
                return Err(
                    EngineError::new(Code::RangeCrossesControl, Stage::Validate, message)
                        .with_reason("range_crosses_control")
                        .with_target(&para.id)
                        .with_detail(
                            serde_json::to_value(d.doc.paragraph_text_spans(para))
                                .expect("text spans serialize"),
                        ),
                );
            }
            PieceKind::Other { name, el } => {
                if is_hp(doc.el(*el).ns.as_deref()) && doc.el(*el).local == "ctrl" {
                    return Err(EngineError::new(
                        Code::UnsupportedContentInRange,
                        Stage::Validate,
                        "range covers an hp:ctrl nested inside hp:t, which is not valid owned grammar",
                    )
                    .with_target(&para.id)
                    .with_reason("nested_ctrl_in_text"));
                }
                return Err(EngineError::new(
                    Code::UnsupportedContentInRange,
                    Stage::Validate,
                    format!("range covers a {name} element"),
                )
                .with_target(&para.id));
            }
            _ => {}
        }
    }
    if preserve
        && covered
            .iter()
            .any(|(_, p)| matches!(p.kind, PieceKind::CData { .. }))
    {
        return Err(EngineError::new(
            Code::UnsupportedContentInRange,
            Stage::Validate,
            "preserve range covers CDATA; only a non-preserve range has an exact CDATA span proof",
        )
        .with_target(&para.id)
        .with_reason("cdata_preserve_unsupported"));
    }
    if preserve
        && (pt
            .verification_barriers
            .iter()
            .any(|&b| cps.start < b && b < cps.end)
            || covered.iter().any(|(_, p)| {
                matches!(p.kind, PieceKind::Text { .. } | PieceKind::Ref { .. })
                    && pt
                        .text
                        .chars()
                        .skip(p.cp_start.max(cps.start))
                        .take((p.cp_start + p.cp_len).min(cps.end) - p.cp_start.max(cps.start))
                        .any(|c| ['\t', '\n', '\r'].contains(&c))
            }))
    {
        return Err(EngineError::new(
            Code::UnsupportedContentInRange,
            Stage::Validate,
            "preserve range contains unsupported markup",
        )
        .with_target(&para.id));
    }
    // A literal carriage return/line feed in text is not the encoded-tab case
    // this contract advertises. Native lineBreak controls stay range-crossing
    // controls; literal CR/LF are refused precisely instead of being rewritten
    // through a byte span the gate cannot classify identically.
    if !preserve
        && covered.iter().any(|(_, p)| {
            matches!(p.kind, PieceKind::Text { .. } | PieceKind::Ref { .. })
                && pt
                    .text
                    .chars()
                    .skip(p.cp_start.max(cps.start))
                    .take((p.cp_start + p.cp_len).min(cps.end) - p.cp_start.max(cps.start))
                    .any(|c| ['\n', '\r'].contains(&c))
        })
    {
        return Err(EngineError::new(
            Code::UnsupportedContentInRange,
            Stage::Validate,
            "non-preserve range covers a literal line break in text",
        )
        .with_target(&para.id)
        .with_reason("line_break_in_text_range"));
    }
    // A native tab is an element and must not be spliced into CDATA text.
    // CDATA replacement without tabs keeps the escaped-text contract below.
    if !preserve
        && new.contains('\t')
        && covered
            .iter()
            .any(|(_, p)| matches!(p.kind, PieceKind::CData { .. }))
    {
        return Err(EngineError::new(
            Code::UnsupportedContentInRange,
            Stage::Validate,
            "a tab cannot be inserted into a CDATA text fragment",
        )
        .with_target(&para.id)
        .with_reason("tab_in_cdata"));
    }
    // Uninterpreted attributes on the touched hp:t elements.
    let ts: BTreeSet<usize> = covered.iter().filter_map(|(_, p)| p.t).collect();
    for &t in &ts {
        if let Some(a) = doc.el(t).attrs.iter().find(|a| {
            !(a.qname == "xmlns" || a.qname.starts_with("xmlns:"))
                && (a.ns.is_some() || !T_ATTRS.contains(&a.local.as_str()))
        }) {
            return Err(EngineError::new(
                Code::UnsupportedContentInRange,
                Stage::Validate,
                format!("hp:t has uninterpreted attribute {}", a.qname),
            )
            .with_target(&para.id)
            .with_reason("opaque_text_attributes"));
        }
    }
    let controls: Vec<&Piece> = covered
        .iter()
        .filter(|(_, p)| matches!(p.kind, PieceKind::Control { .. }))
        .map(|(_, p)| *p)
        .collect();
    let non_controls: Vec<(usize, &Piece)> = covered
        .iter()
        .copied()
        .filter(|(_, p)| !matches!(p.kind, PieceKind::Control { .. }))
        .collect();
    let place_text_last =
        preserve && !controls.is_empty() && controls_placement == ControlsPlacement::BeforeText;
    let anchor = if place_text_last {
        let last_end = controls
            .last()
            .and_then(|p| control_element(p))
            .map(|el| doc.el(el).outer().end)
            .expect("control piece has an element");
        non_controls
            .iter()
            .find(|(_, p)| piece_source_start(doc, p) >= last_end)
            .map(|(i, _)| *i)
    } else {
        non_controls.first().map(|(i, _)| *i)
    };
    // Template lookup happens only after the range/anchor/CDATA/field/attribute
    // guards above. The donor position is the actual splice anchor, not the
    // range start that a covered control may precede.
    let anchor_cp = if let Some(i) = anchor {
        // The range may start inside the piece.
        pt.pieces[i].cp_start.max(cps.start)
    } else if place_text_last {
        controls
            .last()
            .map(|p| p.cp_start + p.cp_len)
            .unwrap_or(cps.start)
    } else {
        cps.start
    };
    let tabs = select_tab_plan(doc, d.doc.header().map(|h| &**h), para.el, anchor_cp, new)?;
    let mut out = Vec::new();
    for (idx, p) in &covered {
        if matches!(p.kind, PieceKind::Control { .. }) {
            continue;
        }
        let s = cps.start.max(p.cp_start);
        let e = cps.end.min(p.cp_start + p.cp_len);
        if let PieceKind::CData { raw } = &p.kind {
            // Keep the untouched CDATA text in CDATA sections. Only the
            // replacement is escaped normal character data, so `]]>` in
            // user input cannot terminate or inject a CDATA section.
            let content = &doc.bytes()[raw.start + 9..raw.end - 3];
            let value = std::str::from_utf8(content).expect("validated UTF-8 CDATA");
            let before: String = value.chars().take(s - p.cp_start).collect();
            let after: String = value.chars().skip(e - p.cp_start).collect();
            let mut replacement = Vec::new();
            if !before.is_empty() {
                replacement.extend_from_slice(format!("<![CDATA[{before}]]>").as_bytes());
            }
            if anchor == Some(*idx) {
                replacement.extend_from_slice(
                    content_xml(new, piece_qname(doc, p), tabs.as_ref())?.as_bytes(),
                );
            }
            if !after.is_empty() {
                replacement.extend_from_slice(format!("<![CDATA[{after}]]>").as_bytes());
            }
            out.push((raw.clone(), replacement));
        } else {
            let replacement = if anchor == Some(*idx) {
                content_xml(new, piece_qname(doc, p), tabs.as_ref())?.into_bytes()
            } else {
                Vec::new()
            };
            out.push((piece_range(doc, p, cps.clone()), replacement));
        }
    }
    if anchor.is_none() {
        if place_text_last {
            // The whole range is controls. Put the text after the last one.
            let last = controls.last().expect("covered control");
            let el = control_element(last).expect("control piece has an element");
            let at = doc.el(el).outer().end;
            if !new.is_empty() {
                let value = match last.t {
                    Some(t) => {
                        content_xml(new, doc.el(t).qname.as_str(), tabs.as_ref())?.into_bytes()
                    }
                    None => {
                        let run = doc.el(el).parent.expect("control has a parent");
                        text_element(doc.el(run).qname.as_str(), new, tabs.as_ref())?.into_bytes()
                    }
                };
                out.push((at..at, value));
            }
        } else if preserve {
            let mut cp = 0;
            let mut empty = None;
            for &r in &doc.el(para.el).children {
                if !(is_hp(doc.el(r).ns.as_deref()) && doc.el(r).local == "run") {
                    continue;
                }
                for &t in &doc.el(r).children {
                    if is_hp(doc.el(t).ns.as_deref())
                        && doc.el(t).local == "t"
                        && doc.el(t).items.is_empty()
                        && cps.start <= cp
                        && cp <= cps.end
                    {
                        empty.get_or_insert(t);
                    }
                    cp += pt
                        .pieces
                        .iter()
                        .filter(|p| {
                            p.t == Some(t)
                                || (p.t.is_none()
                                    && matches!(p.kind,PieceKind::Control{el,..} if el==t))
                        })
                        .map(|p| p.cp_len)
                        .sum::<usize>();
                }
            }
            if let Some(t) = empty {
                if !hae_model::para::text_element_supported(doc, t) {
                    return Err(EngineError::new(
                        Code::UnsupportedContentInRange,
                        Stage::Validate,
                        "first empty text fragment has opaque attributes",
                    )
                    .with_target(&para.id)
                    .with_reason("opaque_text_attributes"));
                }
                let el = doc.el(t);
                let cut = if el.end.is_some() {
                    (
                        el.inner(),
                        content_xml(new, el.qname.as_str(), tabs.as_ref())?.into_bytes(),
                    )
                } else {
                    let tag = std::str::from_utf8(&doc.bytes()[el.start.clone()]).unwrap();
                    (
                        el.start.clone(),
                        format!(
                            "{}>{}</{}>",
                            tag.trim_end_matches('>').trim_end_matches('/').trim_end(),
                            content_xml(new, el.qname.as_str(), tabs.as_ref())?,
                            el.qname
                        )
                        .into_bytes(),
                    )
                };
                out.push(cut);
            } else if !new.is_empty() {
                return Err(EngineError::new(
                    Code::UnsupportedContentInRange,
                    Stage::Validate,
                    "preserve range has no existing text fragment",
                )
                .with_reason("no_text_fragment")
                .with_target(&para.id));
            }
        }
    }
    // FORMAT_COLLAPSED: covered runs with different character shapes. When
    // `beforeText` has no text after the last control, the new text is written
    // into that control's run, so its shape participates too.
    let mut shapes: BTreeSet<Option<&str>> = covered
        .iter()
        .filter(|(_, p)| !matches!(p.kind, PieceKind::Control { .. }))
        .map(|(_, p)| doc.el(p.run).attr_value("charPrIDRef"))
        .collect();
    let placed_in_control_run = place_text_last && anchor.is_none() && !new.is_empty();
    if placed_in_control_run {
        shapes.extend(
            controls
                .iter()
                .filter_map(|p| p.t)
                .map(|t| doc.el(t).parent)
                .filter_map(|run| {
                    run.and_then(|r| doc.el(r).attr_value("charPrIDRef"))
                        .map(Some)
                }),
        );
    }
    let diag = (shapes.len() > 1).then(|| {
        let message = if placed_in_control_run {
            "replacement uses the last covered control's character shape; other shapes in the range were collapsed"
        } else {
            "replacement uses the first character's shape; other shapes in the range were collapsed"
        };
        let note =
            Diagnostic::error(Code::FormatCollapsed, Stage::Apply, message).with_target(&para.id);
        // The shape of an invisible leading blank now shows on the new text.
        match visible_after_blank(doc, pt, &covered, &cps) {
            Some(start) if !placed_in_control_run && !new.is_empty() => {
                note.with_detail(serde_json::json!({
                    "leadingBlankShape": true,
                    "visibleStart": start,
                    "hint": "the first character is a blank with its own shape; start the range at visibleStart to use the shape of the visible text",
                }))
            }
            _ => note,
        }
    });
    Ok((out, diag, tabs))
}

/// Grapheme index of the first visible character of a range that begins with
/// blanks in another character shape.
fn visible_after_blank(
    doc: &XmlDoc,
    pt: &ParaText,
    covered: &[(usize, &Piece)],
    cps: &Range<usize>,
) -> Option<usize> {
    let shape_at = |cp: usize| {
        covered
            .iter()
            .find(|(_, p)| p.cp_start <= cp && cp < p.cp_start + p.cp_len)
            .filter(|(_, p)| !matches!(p.kind, PieceKind::Control { .. }))
            .map(|(_, p)| doc.el(p.run).attr_value("charPrIDRef"))
    };
    let (offset, _) = pt
        .text
        .chars()
        .skip(cps.start)
        .take(cps.len())
        .enumerate()
        .find(|(i, c)| !c.is_whitespace() && shape_at(cps.start + i).is_some())?;
    let first = (cps.clone()).find_map(shape_at)?;
    let at = cps.start + offset;
    (offset > 0 && shape_at(at)? != first).then(|| {
        pt.grapheme_cps
            .partition_point(|&cp| cp <= at)
            .saturating_sub(1)
    })
}

fn control_element(p: &Piece) -> Option<usize> {
    match &p.kind {
        PieceKind::Control { el, .. } => Some(*el),
        _ => None,
    }
}

/// Source byte at which a piece starts. Control/Other pieces map to their
/// element's `<`, text/ref/CDATA pieces to their character data, so callers
/// never compare an element index with a byte offset.
fn piece_source_start(doc: &XmlDoc, p: &Piece) -> usize {
    match &p.kind {
        PieceKind::Text { raw } | PieceKind::Ref { raw } | PieceKind::CData { raw } => raw.start,
        PieceKind::Control { el, .. } | PieceKind::Other { el, .. } => doc.el(*el).outer().start,
    }
}

fn piece_qname<'a>(doc: &'a XmlDoc, p: &Piece) -> &'a str {
    match p.t {
        Some(t) => doc.el(t).qname.as_str(),
        None => doc.el(p.run).qname.as_str(),
    }
}

fn empty_insert(d: &Draft, para: &Node, new: &str) -> Result<(Vec<Splice>, Option<TabPlan>)> {
    let pt = d.doc.para_text(para)?;
    if let Some(reason) = pt.empty_insert_reason(d.doc.doc_of(para)) {
        return Err(EngineError::new(
            if reason == "no_run" {
                Code::Unsupported
            } else {
                Code::UnsupportedContentInRange
            },
            Stage::Validate,
            "empty paragraph cannot accept text",
        )
        .with_reason(reason)
        .with_target(&para.id));
    }
    let target = &para.id;
    let doc = d.doc.doc_of(para);
    let tabs = select_tab_plan(doc, d.doc.header().map(|h| &**h), para.el, 0, new)?;
    Ok({
        let run = doc
            .el(para.el)
            .children
            .iter()
            .copied()
            .find(|&c| is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "run")
            .ok_or_else(|| {
                EngineError::new(
                    Code::Unsupported,
                    Stage::Validate,
                    "empty cell paragraph has no run",
                )
                .with_target(target)
                .with_reason("no_run")
            })?;
        let r = doc.el(run);
        let t = r
            .children
            .iter()
            .copied()
            .find(|&c| is_hp(doc.el(c).ns.as_deref()) && doc.el(c).local == "t");
        (
            match t {
                Some(t) => {
                    let te = doc.el(t);
                    if te.attrs.iter().any(|a| {
                        !(a.qname == "xmlns" || a.qname.starts_with("xmlns:"))
                            && (a.ns.is_some() || !T_ATTRS.contains(&a.local.as_str()))
                    }) {
                        return Err(EngineError::new(
                            Code::UnsupportedContentInRange,
                            Stage::Validate,
                            "empty hp:t has uninterpreted attributes",
                        )
                        .with_target(target));
                    }
                    if te.end.is_none() {
                        // <hp:t/> → <hp:t ...>text</hp:t>
                        let tag = std::str::from_utf8(&doc.bytes()[te.start.clone()]).unwrap_or("");
                        let open = tag.trim_end_matches('>').trim_end_matches('/').trim_end();
                        vec![(
                            te.start.clone(),
                            format!(
                                "{open}>{}</{}>",
                                content_xml(new, te.qname.as_str(), tabs.as_ref())?,
                                te.qname
                            )
                            .into_bytes(),
                        )]
                    } else {
                        vec![(
                            te.inner(),
                            content_xml(new, te.qname.as_str(), tabs.as_ref())?.into_bytes(),
                        )]
                    }
                }
                None => {
                    if r.end.is_none() {
                        let tag = std::str::from_utf8(&doc.bytes()[r.start.clone()]).unwrap();
                        let open = tag.trim_end_matches('>').trim_end_matches('/').trim_end();
                        return Ok((
                            vec![(
                                r.start.clone(),
                                format!(
                                    "{open}>{}</{}>",
                                    text_element(r.qname.as_str(), new, tabs.as_ref())?,
                                    r.qname
                                )
                                .into_bytes(),
                            )],
                            tabs,
                        ));
                    }
                    let at = r.inner().end;
                    vec![(
                        at..at,
                        text_element(r.qname.as_str(), new, tabs.as_ref())?.into_bytes(),
                    )]
                }
            },
            tabs,
        )
    })
}

fn plan_insert(
    d: &Draft,
    para: &Node,
    pt: &ParaText,
    pos: usize,
    new: &str,
) -> Result<(Vec<Splice>, Option<TabPlan>)> {
    if pt.text.is_empty() {
        return empty_insert(d, para, new);
    }
    // Use the complete span set, not the public 64-span response page.
    if let Some((_, run, at)) = pt
        .object_insert_sites(d.doc.doc_of(para))
        .into_iter()
        .find(|(g, _, _)| *g == pos)
    {
        let doc = d.doc.doc_of(para);
        let q = &doc.el(run).qname;
        let tabs = select_tab_plan(
            doc,
            d.doc.header().map(|h| &**h),
            para.el,
            pt.grapheme_cps[pos],
            new,
        )?;
        return Ok((
            vec![(
                at..at,
                text_element(q.as_str(), new, tabs.as_ref())?.into_bytes(),
            )],
            tabs,
        ));
    }
    let cp = pt.grapheme_cps[pos];
    let doc = d.doc.doc_of(para);
    let safe = |p: &&hae_model::Piece| {
        matches!(p.kind, PieceKind::Text { .. } | PieceKind::Ref { .. })
            && p.t
                .is_some_and(|t| hae_model::para::text_element_supported(doc, t))
    };
    let grapheme_safe = |i: usize| {
        let probe = pt.cp_range(i..i + 1).unwrap();
        !pt.verification_barriers
            .iter()
            .any(|&b| probe.start < b && b < probe.end)
            && pt
                .pieces
                .iter()
                .filter(|p| p.cp_start < probe.end && probe.start < p.cp_start + p.cp_len)
                .all(|p| safe(&p))
            && !pt
                .text
                .chars()
                .skip(probe.start)
                .take(probe.end - probe.start)
                .any(|c| ['\t', '\n', '\r'].contains(&c))
    };
    let right = pos < pt.grapheme_len() && grapheme_safe(pos);
    let left = pos > 0 && grapheme_safe(pos - 1);
    if !right && !left {
        // Paragraph edges are unambiguous boundaries: every piece is before
        // position 0 or after position grapheme_len, including a trailing tab
        // that is not inside any textSpans interval.
        if pos == 0 || pos == pt.grapheme_len() {
            return plan_edge_insert(d, para, pt, pos, new);
        }
        if pt.verification_barriers.contains(&cp) {
            return Err(EngineError::new(
                Code::UnsupportedContentInRange,
                Stage::Validate,
                "boundary is adjacent to opaque markup",
            )
            .with_target(&para.id)
            .with_reason("barrier_at_boundary"));
        }
        let opaque = pt
            .pieces
            .iter()
            .filter(|p| p.cp_start <= cp && cp <= p.cp_start + p.cp_len)
            .filter_map(|p| p.t)
            .any(|t| !hae_model::para::text_element_supported(doc, t));
        if opaque {
            return Err(EngineError::new(
                Code::UnsupportedContentInRange,
                Stage::Validate,
                "boundary touches an hp:t with uninterpreted attributes",
            )
            .with_target(&para.id)
            .with_reason("opaque_text_at_boundary"));
        }
        if pt.pieces.iter().any(|p| {
            matches!(&p.kind, PieceKind::Other { el, .. }
                if p.cp_start <= cp
                    && cp <= p.cp_start + p.cp_len
                    && is_hp(doc.el(*el).ns.as_deref())
                    && doc.el(*el).local == "ctrl")
        }) {
            return Err(EngineError::new(
                Code::UnsupportedContentInRange,
                Stage::Validate,
                "insertion is adjacent to an hp:ctrl nested inside hp:t",
            )
            .with_target(&para.id)
            .with_reason("nested_ctrl_in_text"));
        }
        let control_edge = pt.pieces.iter().any(|p| {
            matches!(p.kind, PieceKind::Control { .. })
                && (p.cp_start == cp || p.cp_start + p.cp_len == cp)
        });
        return Err(EngineError::new(
            Code::InvalidRange,
            Stage::Validate,
            "position is outside textSpans; use insertAt for an explicit control boundary",
        )
        .with_target(&para.id)
        .with_reason(if control_edge {
            "ambiguous_control_boundary"
        } else {
            "outside_text_span"
        }));
    }
    let source = if right { cp } else { cp - 1 };
    let piece = pt
        .pieces
        .iter()
        .find(|p| p.cp_start <= source && source < p.cp_start + p.cp_len)
        .unwrap();
    let at = match &piece.kind {
        PieceKind::Text { raw } => {
            raw.start
                + std::str::from_utf8(&doc.bytes()[raw.clone()])
                    .unwrap()
                    .char_indices()
                    .nth(cp - piece.cp_start)
                    .map_or(raw.len(), |(i, _)| i)
        }
        PieceKind::Ref { raw } => {
            if cp == piece.cp_start {
                raw.start
            } else {
                raw.end
            }
        }
        _ => unreachable!(),
    };
    let tabs = select_tab_plan(doc, d.doc.header().map(|h| &**h), para.el, cp, new)?;
    Ok((
        vec![(
            at..at,
            content_xml(new, piece_qname(doc, piece), tabs.as_ref())?.into_bytes(),
        )],
        tabs,
    ))
}

fn piece_unit(p: &Piece) -> Option<usize> {
    match &p.kind {
        PieceKind::Text { .. } | PieceKind::Ref { .. } | PieceKind::CData { .. } => p.t,
        PieceKind::Control { el, .. } | PieceKind::Other { el, .. } => Some(p.t.unwrap_or(*el)),
    }
}

/// A new sibling `hp:t` immediately before/after the paragraph's first/last
/// content unit. Used only for a zero-length boundary at 0 or grapheme_len.
fn plan_edge_insert(
    d: &Draft,
    para: &Node,
    pt: &ParaText,
    pos: usize,
    new: &str,
) -> Result<(Vec<Splice>, Option<TabPlan>)> {
    let doc = d.doc.doc_of(para);
    // Barriers are keyed by codepoint, while `pos` is a grapheme index.
    let cp = pt.grapheme_cps[pos];
    if pt.verification_barriers.contains(&cp) {
        return Err(EngineError::new(
            Code::UnsupportedContentInRange,
            Stage::Validate,
            "paragraph edge has opaque markup",
        )
        .with_target(&para.id)
        .with_reason("barrier_at_boundary"));
    }
    let piece = if pos == 0 {
        pt.pieces.first()
    } else {
        pt.pieces.last()
    }
    .ok_or_else(|| {
        EngineError::new(
            Code::InvalidRange,
            Stage::Validate,
            "paragraph edge has no content",
        )
        .with_target(&para.id)
    })?;
    if pos == 0 {
        match &piece.kind {
            PieceKind::Control { name, .. } if name == "ctrl" => {
                return Err(EngineError::new(
                    Code::Unsupported,
                    Stage::Validate,
                    "text before a leading hp:ctrl wrapper is not supported",
                )
                .with_target(&para.id)
                .with_reason("leading_ctrl_edge"));
            }
            PieceKind::Other { el, .. }
                if is_hp(doc.el(*el).ns.as_deref()) && doc.el(*el).local == "ctrl" =>
            {
                return Err(EngineError::new(
                    Code::UnsupportedContentInRange,
                    Stage::Validate,
                    "text before an hp:ctrl nested inside hp:t is not valid owned grammar",
                )
                .with_target(&para.id)
                .with_reason("nested_ctrl_in_text"));
            }
            _ => {}
        }
    }
    let unit = piece_unit(piece).ok_or_else(|| {
        EngineError::new(
            Code::UnsupportedContentInRange,
            Stage::Validate,
            "paragraph edge has no text carrier",
        )
        .with_target(&para.id)
    })?;
    let run = doc.el(unit).parent.ok_or_else(|| {
        EngineError::new(
            Code::UnsupportedContentInRange,
            Stage::Validate,
            "paragraph edge unit has no run parent",
        )
        .with_target(&para.id)
    })?;
    if !(is_hp(doc.el(run).ns.as_deref()) && doc.el(run).local == "run") {
        return Err(EngineError::new(
            Code::UnsupportedContentInRange,
            Stage::Validate,
            "paragraph edge unit is not inside a run",
        )
        .with_target(&para.id));
    }
    let at = if pos == 0 {
        doc.el(unit).outer().start
    } else {
        doc.el(unit).outer().end
    };
    let tabs = select_tab_plan(doc, d.doc.header().map(|h| &**h), para.el, cp, new)?;
    Ok((
        vec![(
            at..at,
            text_element(doc.el(run).qname.as_str(), new, tabs.as_ref())?.into_bytes(),
        )],
        tabs,
    ))
}

fn plan_insert_at(
    d: &Draft,
    para: &Node,
    pt: &ParaText,
    at: TextInsertAt,
    new: &str,
) -> Result<(Vec<Splice>, usize, Option<TabPlan>)> {
    if new.is_empty() {
        return Err(EngineError::new(
            Code::InvalidRequest,
            Stage::Validate,
            "insertAt requires non-empty text",
        )
        .with_target(&para.id));
    }
    let doc = d.doc.doc_of(para);
    let controls: Vec<&Piece> = pt
        .pieces
        .iter()
        .filter(|p| matches!(p.kind, PieceKind::Control { .. }))
        .collect();
    let target = controls.get(at.control).copied().ok_or_else(|| {
        EngineError::new(
            Code::InvalidArgument,
            Stage::Validate,
            format!(
                "control index {} is outside the paragraph's {} controls",
                at.control,
                controls.len()
            ),
        )
        .with_target(&para.id)
        .with_reason("control_index_out_of_range")
        .with_detail(serde_json::json!({"controlCount": controls.len()}))
    })?;
    let el = control_element(target).expect("control piece has an element");
    if !is_hp(doc.el(el).ns.as_deref()) {
        return Err(EngineError::new(
            Code::UnsupportedContentInRange,
            Stage::Validate,
            "insertAt cannot anchor on a foreign control element",
        )
        .with_target(&para.id)
        .with_reason("opaque_control_boundary"));
    }
    if field_marker(doc, el) {
        return Err(EngineError::new(
            Code::InvalidArgument,
            Stage::Validate,
            "insertAt cannot anchor on a field boundary",
        )
        .with_target(&para.id)
        .with_reason("field_boundary_at_control"));
    }
    if let Some(t) = target.t {
        if !hae_model::para::text_element_supported(doc, t) {
            return Err(EngineError::new(
                Code::UnsupportedContentInRange,
                Stage::Validate,
                "insertAt anchor hp:t has uninterpreted attributes",
            )
            .with_target(&para.id)
            .with_reason("opaque_text_attributes"));
        }
    }
    let cp = target.cp_start + usize::from(at.placement == TextPlacement::After) * target.cp_len;
    if pt.verification_barriers.contains(&cp) {
        return Err(EngineError::new(
            Code::UnsupportedContentInRange,
            Stage::Validate,
            "insertAt boundary is adjacent to opaque markup",
        )
        .with_target(&para.id)
        .with_reason("barrier_at_boundary"));
    }
    // A range request at 0..0 already refuses text before a leading hp:ctrl
    // wrapper (`leading_ctrl_edge`). insertAt must not bypass that guard.
    if at.placement == TextPlacement::Before
        && target.cp_start == 0
        && is_hp(doc.el(el).ns.as_deref())
        && doc.el(el).local == "ctrl"
    {
        return Err(EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            "text before a leading hp:ctrl wrapper is not supported",
        )
        .with_target(&para.id)
        .with_reason("leading_ctrl_edge"));
    }
    if at.placement == TextPlacement::After
        && pt
            .text
            .chars()
            .nth(cp)
            .is_some_and(hae_model::para::extends_previous_grapheme)
    {
        return Err(EngineError::new(
            Code::UnsupportedContentInRange,
            Stage::Validate,
            "insertAt after this control would change the following grapheme cluster",
        )
        .with_target(&para.id)
        .with_reason("grapheme_boundary_unsafe"));
    }
    let outer = doc.el(el).outer();
    let byte = if at.placement == TextPlacement::Before {
        outer.start
    } else {
        outer.end
    };
    let tabs = select_tab_plan(doc, d.doc.header().map(|h| &**h), para.el, cp, new)?;
    let value = match target.t {
        Some(t) => content_xml(new, doc.el(t).qname.as_str(), tabs.as_ref())?,
        None => {
            let run = doc.el(el).parent.ok_or_else(|| {
                EngineError::new(
                    Code::UnsupportedContentInRange,
                    Stage::Validate,
                    "control has no run parent",
                )
                .with_target(&para.id)
            })?;
            if !(is_hp(doc.el(run).ns.as_deref()) && doc.el(run).local == "run") {
                return Err(EngineError::new(
                    Code::UnsupportedContentInRange,
                    Stage::Validate,
                    "control is not inside a run",
                )
                .with_target(&para.id));
            }
            text_element(doc.el(run).qname.as_str(), new, tabs.as_ref())?
        }
    };
    Ok((vec![(byte..byte, value.into_bytes())], cp, tabs))
}

fn field_marker(doc: &XmlDoc, el: usize) -> bool {
    std::iter::once(el).chain(doc.descendants(el)).any(|i| {
        is_hp(doc.el(i).ns.as_deref())
            && matches!(doc.el(i).local.as_str(), "fieldBegin" | "fieldEnd")
    })
}

/// Expected plain text plus, for each covered control, its original control
/// ordinal, final codepoint offset and how many newly inserted tabs precede it.
fn expected_after_replace(
    d: &Draft,
    para: &Node,
    pt: &ParaText,
    spec: &ReplaceSpec<'_>,
    splices: &[Splice],
) -> (String, Vec<(usize, usize, usize)>) {
    let cps = spec.cps.clone();
    let new = spec.new;
    let preserve = spec.preserve;
    let controls_placement = spec.controls_placement;
    let new_len = new.chars().count();
    let new_tabs = new.chars().filter(|&c| c == '\t').count();
    let covered: Vec<(usize, &Piece)> = pt
        .pieces
        .iter()
        .enumerate()
        .filter(|(_, p)| p.cp_start < cps.end && cps.start < p.cp_start + p.cp_len)
        .collect();
    let controls: Vec<(usize, &Piece)> = covered
        .iter()
        .copied()
        .filter(|(_, p)| matches!(p.kind, PieceKind::Control { .. }))
        .collect();
    let non_controls: Vec<(usize, &Piece)> = covered
        .iter()
        .copied()
        .filter(|(_, p)| !matches!(p.kind, PieceKind::Control { .. }))
        .collect();
    let mut ordinal = vec![None; pt.pieces.len()];
    let mut next = 0usize;
    for (i, p) in pt.pieces.iter().enumerate() {
        if matches!(p.kind, PieceKind::Control { .. }) {
            ordinal[i] = Some(next);
            next += 1;
        }
    }
    let place_text_last =
        preserve && !controls.is_empty() && controls_placement == ControlsPlacement::BeforeText;
    let mut expected: String = pt.text.chars().take(cps.start).collect();
    let mut positions = Vec::new();
    if preserve && cps.start < cps.end {
        if place_text_last {
            let mut cp = cps.start;
            for (i, p) in &covered {
                if matches!(p.kind, PieceKind::Control { .. }) {
                    positions.push((ordinal[*i].unwrap(), cp, 0));
                    expected.extend(pt.text.chars().skip(p.cp_start).take(p.cp_len));
                    cp += p.cp_len;
                }
            }
            expected.push_str(new);
        } else if non_controls.is_empty() && !new.is_empty() {
            // Existing empty hp:t placement is determined by the byte splice.
            let at = splices.first().map_or(usize::MAX, |(r, _)| r.start);
            let doc = d.doc.doc_of(para);
            let mut put = false;
            let mut cp = cps.start;
            for (i, p) in &covered {
                let el = match &p.kind {
                    PieceKind::Control { el, .. } => *el,
                    _ => unreachable!(),
                };
                if !put && at < doc.el(el).outer().start {
                    expected.push_str(new);
                    cp += new_len;
                    put = true;
                }
                if matches!(p.kind, PieceKind::Control { .. }) {
                    positions.push((ordinal[*i].unwrap(), cp, if put { new_tabs } else { 0 }));
                    expected.extend(pt.text.chars().skip(p.cp_start).take(p.cp_len));
                    cp += p.cp_len;
                }
            }
            if !put {
                expected.push_str(new);
            }
        } else {
            let mut put = false;
            let mut cp = cps.start;
            for (i, p) in &covered {
                if matches!(p.kind, PieceKind::Control { .. }) {
                    positions.push((ordinal[*i].unwrap(), cp, if put { new_tabs } else { 0 }));
                    expected.extend(pt.text.chars().skip(p.cp_start).take(p.cp_len));
                    cp += p.cp_len;
                } else if !put {
                    expected.push_str(new);
                    cp += new_len;
                    put = true;
                }
            }
        }
    } else {
        expected.push_str(new);
    }
    expected.extend(pt.text.chars().skip(cps.end));
    (expected, positions)
}

pub(crate) fn text_replace(
    d: &mut Draft,
    target: &str,
    request: TextReplaceRequest<'_>,
) -> Result<()> {
    let TextReplaceRequest {
        range,
        insert_at,
        new,
        preserve,
        controls_placement,
    } = request;
    let para = d.node(target, Some(Kind::Paragraph))?;
    check_new_text_allow_tabs(new)?;
    if controls_placement == ControlsPlacement::BeforeText && !preserve {
        return Err(EngineError::new(
            Code::InvalidRequest,
            Stage::Validate,
            "controlsPlacement=beforeText requires controls=preserve",
        )
        .with_target(target)
        .with_reason("controls_placement_requires_preserve"));
    }
    if insert_at.is_some() && controls_placement == ControlsPlacement::BeforeText {
        return Err(EngineError::new(
            Code::InvalidRequest,
            Stage::Validate,
            "controlsPlacement applies only to a preserved range, not insertAt",
        )
        .with_target(target)
        .with_reason("controls_placement_not_applicable"));
    }
    let pt = d.doc.para_text(&para)?;
    let old_text = pt.text.clone();
    let (splices, diag, expected, selected_controls, tabs) = match (range, insert_at) {
        (Some(range), None) => {
            if range.start > range.end || (range.start == range.end && new.is_empty()) {
                return Err(EngineError::new(
                    Code::InvalidRange,
                    Stage::Validate,
                    "reversed range or empty insertion",
                )
                .with_target(target));
            }
            let cps = pt.cp_range(range.clone()).ok_or_else(|| {
                EngineError::new(
                    Code::InvalidRange,
                    Stage::Validate,
                    format!(
                        "range {}..{} outside paragraph of {} graphemes",
                        range.start,
                        range.end,
                        pt.grapheme_len()
                    ),
                )
                .with_target(target)
            })?;
            let spec = ReplaceSpec {
                cps,
                new,
                preserve,
                controls_placement,
            };
            let (splices, diag, tabs) = if range.start == range.end {
                let (splices, tabs) = plan_insert(d, &para, &pt, range.start, new)?;
                (splices, None, tabs)
            } else {
                plan_replace(d, &para, &pt, &spec)?
            };
            let (expected, positions) = expected_after_replace(d, &para, &pt, &spec, &splices);
            (splices, diag, expected, positions, tabs)
        }
        (None, Some(at)) => {
            if new.is_empty() {
                return Err(EngineError::new(
                    Code::InvalidRequest,
                    Stage::Validate,
                    "insertAt requires non-empty text",
                )
                .with_target(target));
            }
            let (splices, cp, tabs) = plan_insert_at(d, &para, &pt, at, new)?;
            let mut expected: String = pt.text.chars().take(cp).collect();
            expected.push_str(new);
            expected.extend(pt.text.chars().skip(cp));
            (splices, None, expected, Vec::new(), tabs)
        }
        _ => {
            return Err(EngineError::new(
                Code::InvalidRequest,
                Stage::Validate,
                "supply exactly one of range or insertAt",
            )
            .with_target(target)
            .with_reason("range_or_insert_at"));
        }
    };
    if expected == old_text {
        return Ok(()); // no-op step
    }
    d.splice_entry(&para.entry, splices)?;
    let para2 = d.doc.require(target, Some(Kind::Paragraph))?.clone();
    let got = d.doc.para_text(&para2)?.text;
    if got != expected {
        return Err(EngineError::new(
            Code::StateInvariantError,
            Stage::Apply,
            format!("text.replace produced {got:?}, expected {expected:?}"),
        ));
    }
    if let Some(x) = diag {
        d.diags.push(x);
    }
    if let Some(plan) = &tabs {
        let copied: Vec<_> = plan
            .shapes()
            .iter()
            .enumerate()
            .filter(|(_, t)| t.source == TabTemplateSource::SameTabPr)
            .collect();
        if !copied.is_empty() {
            let details: Vec<_> = copied
                .iter()
                .map(|(i, t)| {
                    serde_json::json!({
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
                    "new native tab(s) copy width/leader/type from another paragraph with the same tabPrIDRef; the width is copied, not recomputed",
                )
                .with_target(target)
                .with_detail(serde_json::json!({
                    "source": "same_tab_pr",
                    "tabCount": plan.shapes().len(),
                    "copiedCount": copied.len(),
                    "tabs": details,
                    "widthComputed": false
                })),
            );
        }
    }
    if preserve && !selected_controls.is_empty() {
        let after = d.doc.para_text(&para2)?;
        let after_controls: Vec<&Piece> = after
            .pieces
            .iter()
            .filter(|p| matches!(p.kind, PieceKind::Control { .. }))
            .collect();
        let offsets: Vec<_> = selected_controls
            .iter()
            .filter_map(|(ord, _, shift)| after_controls.get(*ord + *shift))
            .map(|p| {
                after
                    .grapheme_cps
                    .partition_point(|&cp| cp <= p.cp_start)
                    .saturating_sub(1)
            })
            .collect();
        d.diags.push(
            Diagnostic::error(
                Code::ControlsPreserved,
                Stage::Apply,
                "controls retained in original XML order",
            )
            .with_target(target)
            .with_detail(serde_json::json!({"count":selected_controls.len(),"offsets":offsets})),
        );
    }
    d.anchor(&para2);
    let path = d.doc.doc_of(&para2).path(para2.el);
    d.intents.push(Intent::TextReplace {
        entry: para2.entry.clone(),
        path,
        expected_text: expected.clone(),
    });
    d.prv.push((old_text, expected));
    d.changed.push(target.to_string());
    Ok(())
}

pub(crate) fn cell_set_text(
    d: &mut Draft,
    target: &str,
    text: Option<&str>,
    paragraphs: Option<&[String]>,
    preserve: bool,
    allow_count_change: bool,
    paragraph_sources: Option<&[usize]>,
) -> Result<()> {
    if allow_count_change || paragraph_sources.is_some() {
        let Some(paragraphs) = paragraphs else {
            return Err(EngineError::new(
                Code::InvalidArgument,
                Stage::Validate,
                "allowParagraphCountChange applies only to the paragraphs form",
            )
            .with_target(target)
            .with_reason("text_resize_unsupported"));
        };
        return crate::cell_resize::set(
            d,
            target,
            paragraphs,
            preserve,
            allow_count_change,
            paragraph_sources,
        );
    }
    let cell = d.node(target, Some(Kind::Cell))?;
    if let Some(reason) = d.doc.cell_block_reason(&cell) {
        return Err(EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            "unsupported cell structure",
        )
        .with_target(target)
        .with_reason(reason));
    }
    let paras: Vec<String> = d
        .doc
        .children(target)
        .filter(|p| p.kind == Kind::Paragraph)
        .map(|p| p.id.clone())
        .collect();
    if text.is_some() && paras.len() != 1 {
        return Err(EngineError::new(Code::Unsupported,Stage::Validate,"use paragraphs for a multi-paragraph cell").with_target(target).with_reason("cell_paragraph_count").with_detail(serde_json::json!({"paragraphCount":paras.len(),"hint":"use paragraphs with exactly paragraphCount strings"})));
    }
    let values: Vec<&str> = match (text, paragraphs) {
        (Some(s), None) => vec![s],
        (None, Some(ss)) if ss.len() == paras.len() => ss.iter().map(String::as_str).collect(),
        _ => {
            return Err(EngineError::new(
                Code::InvalidArgument,
                Stage::Validate,
                "supply exactly one of text or paragraphs, matching the cell paragraph count",
            )
            .with_target(target)
            .with_detail(serde_json::json!({"paragraphCount":paras.len()})))
        }
    };
    for value in &values {
        check_new_text(value)?;
    }
    // The save gate would refuse any change here; say so with the advertised
    // reason. Writing back the same text changes nothing and stays allowed.
    let unchanged = paras.iter().zip(&values).all(|(id, value)| {
        let para = d.doc.node(id).expect("listed above");
        d.doc.para_text(para).is_ok_and(|t| t.text == *value)
    });
    let xml = d.doc.doc_of(&cell);
    let nested = xml
        .ancestors(cell.el)
        .any(|a| hae_model::is_hp(xml.el(a).ns.as_deref()) && xml.el(a).local == "tc");
    if let Some(reason) = nested
        .then(|| "nested_cell".to_string())
        .or_else(|| d.doc.verification_block_reason(&cell))
        .filter(|_| !unchanged)
    {
        return Err(EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            "the save verifier cannot check a change to this cell",
        )
        .with_target(target)
        .with_reason(reason));
    }
    let intent_start = d.intents.len();
    for (id, value) in paras.iter().zip(values) {
        let para = d.node(id, Some(Kind::Paragraph))?;
        let pt = d.doc.para_text(&para)?;
        if pt.text.is_empty() && value.is_empty() {
            continue;
        }
        text_replace(
            d,
            id,
            TextReplaceRequest {
                range: Some(0..pt.grapheme_len()),
                insert_at: None,
                new: value,
                preserve,
                controls_placement: ControlsPlacement::AfterText,
            },
        )?;
    }
    if d.intents.len() > intent_start {
        let c = d.doc.require(target, Some(Kind::Cell))?;
        let entry = c.entry.clone();
        let path = d.doc.doc_of(c).path(c.el);
        let expected: Vec<_> = paras
            .iter()
            .map(|id| d.doc.para_text(d.doc.node(id).unwrap()).map(|p| p.text))
            .collect::<Result<_>>()?;
        d.intents.truncate(intent_start);
        d.intents.push(if expected.len() == 1 {
            Intent::CellSetText {
                entry,
                path,
                expected_text: expected.into_iter().next().unwrap(),
            }
        } else {
            Intent::CellSetParagraphs {
                entry,
                path,
                expected_paragraphs: expected,
                paragraph_sources: None,
                paragraph_count_before: None,
            }
        });
    }
    d.changed.push(target.to_string());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::content_xml;

    #[test]
    fn a_tab_without_a_template_is_an_error_not_a_panic() {
        let err = content_xml("A\tB", "hp:t", None).unwrap_err();
        assert_eq!(err.reason(), Some("no_native_tab_template"));
        assert!(content_xml("AB", "hp:t", None).is_ok());
    }
}
