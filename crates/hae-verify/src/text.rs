//! Independent scalar-source mapping for paragraph requests.
use crate::{
    change, fail, hp, unsupported, ControlsPlacement, Splice, TextInsertAt, TextPlacement,
};
use hae_diag::Result;
use hae_package::{PackageState, NS_HH};
use hae_xml::{escape_text, is_xml_char, Item, XmlDoc};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

struct CDataSpan {
    raw: Range<usize>,
    text: String,
}

struct Scalar {
    raw: Option<Range<usize>>,
    t: Option<usize>,
    character: char,
    barrier: bool,
    control: bool,
    /// Index into `View::cdata` for a character inside one CDATA section.
    cdata: Option<usize>,
    /// Character offset inside that CDATA section.
    cdata_offset: usize,
    position: usize,
    element: Option<usize>,
}
struct View {
    para: usize,
    text: String,
    scalars: Vec<Scalar>,
    barriers: Vec<usize>,
    /// Boundaries that may not receive a zero-length insertion (CDATA edges)
    /// but do not block a range that ends exactly on them.
    insert_barriers: Vec<usize>,
    cdata: Vec<CDataSpan>,
}

/// One replacement request. Grouping the fields keeps the independent gate's
/// entry, paragraph, range, text and policies from being swapped by position.
pub(crate) struct ReplaceRequest<'a> {
    pub entry: &'a str,
    pub p: usize,
    pub range: Option<Range<usize>>,
    pub replacement: &'a str,
    pub preserve: bool,
    pub insert_at: Option<TextInsertAt>,
    pub controls_placement: ControlsPlacement,
    pub tabs: TabPolicy,
    /// Parsed `Contents/header.xml` from the pre-edit source. Used only to
    /// resolve `paraPr`/`tabPr` tab-stop definitions; never the editor model.
    pub header: Option<&'a XmlDoc>,
}

pub(crate) struct ScalarReplace<'a> {
    pub range: Range<usize>,
    pub replacement: &'a str,
    pub preserve: bool,
    pub controls_placement: ControlsPlacement,
}

/// Whether a non-`text.replace` request may contain literal tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabPolicy {
    Allowed,
    Refused,
}

/// Empty-tab attributes copied from an existing native tab. The independent
/// gate derives this from the pre-edit source, never from the editor. The
/// selection is scoped to the target paragraph, then to paragraphs with the
/// same `tabPrIDRef`; a first unrelated tab is never used.
#[derive(Debug, Clone)]
pub(crate) struct TabShape {
    width: String,
    leader: String,
    tab_type: String,
}

impl TabShape {
    pub(crate) fn element(&self, qname: &str) -> String {
        format!(
            "<{qname} width=\"{}\" leader=\"{}\" type=\"{}\"/>",
            hae_xml::escape_attr(&self.width),
            hae_xml::escape_attr(&self.leader),
            hae_xml::escape_attr(&self.tab_type)
        )
    }
}

/// One contextual native shape per literal tab in the request. The verifier
/// derives this from the pre-edit source only; a multi-tab request is not
/// flattened to the first tab's geometry.
#[derive(Debug, Clone, Default)]
pub(crate) struct TabPlan {
    shapes: Vec<TabShape>,
}

impl TabPlan {
    pub(crate) fn element(&self, qname: &str, ordinal: usize) -> Result<String> {
        let shape = self.shapes.get(ordinal).ok_or_else(|| {
            unsupported("literal tab has no derived native tab shape")
                .with_reason("no_native_tab_template")
        })?;
        Ok(shape.element(qname))
    }
}

/// Numeric `hp:tab@type` to the `hh:tabItem@type` literal. Corpus-witnessed
/// values are 1=LEFT, 2=RIGHT and 4=DECIMAL; 3=CENTER is the remaining enum
/// value. Unknown values are not eligible donors.
fn tab_type_name(v: &str) -> Option<&'static str> {
    match v {
        "1" => Some("LEFT"),
        "2" => Some("RIGHT"),
        "3" => Some("CENTER"),
        "4" => Some("DECIMAL"),
        _ => None,
    }
}

/// Numeric `hp:tab@leader` to the `hh:tabItem@leader` literal (HWP fill-type
/// numbering, as documented by the vendored rhwp parser).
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

fn hh(e: &hae_xml::Element, name: &str) -> bool {
    e.ns.as_deref() == Some(NS_HH) && e.local == name
}

struct TabAttrs {
    width: String,
    leader: String,
    tab_type: String,
}

fn complete_tab(doc: &XmlDoc, el: usize) -> Option<TabAttrs> {
    let e = doc.el(el);
    if !hp(e, "tab") {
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

/// `hh:paraPr` id -> `tabPrIDRef`, built once. The public OWPML model defaults
/// `CParaShapeType::m_uTabPrIDRef` to 0; a missing paragraph `paraPrIDRef` or
/// unresolved `paraPr` id is not inventoried as a definition.
fn para_pr_tab_index(header: Option<&XmlDoc>) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let Some(header) = header else {
        return out;
    };
    for (_, e) in header.iter() {
        if hh(e, "paraPr") {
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
    doc: &XmlDoc,
    para_prs: &std::collections::BTreeMap<String, String>,
    p: usize,
) -> Option<String> {
    let para_pr = doc.el(p).attr_value("paraPrIDRef")?;
    para_prs.get(para_pr).cloned()
}

fn declared_namespaces(
    header: Option<&XmlDoc>,
    doc: &XmlDoc,
) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut add = |d: &XmlDoc| {
        for (_, e) in d.iter() {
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
    add(doc);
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
        if hh(e, "tabItem") {
            if let (Some(t), Some(l)) = (e.attr_value("type"), e.attr_value("leader")) {
                out.push((t.to_string(), l.to_string()));
            }
        }
    }
}

/// Tab stops of one `hh:tabPr`. Each `hp:switch` contributes only the selected
/// case/default branch; HWPUNIT and default stops are never unioned.
fn tab_stops(
    header: Option<&XmlDoc>,
    tab_pr: &str,
    namespaces: &std::collections::BTreeSet<String>,
) -> Option<Vec<(String, String)>> {
    let header = header?;
    let (tp, _) = header
        .iter()
        .find(|(_, e)| hh(e, "tabPr") && e.attr_value("id") == Some(tab_pr))?;
    let mut out = Vec::new();
    for &child in &header.el(tp).children {
        let e = header.el(child);
        if hh(e, "tabItem") {
            if let (Some(t), Some(l)) = (e.attr_value("type"), e.attr_value("leader")) {
                out.push((t.to_string(), l.to_string()));
            }
        } else if hp(e, "switch") {
            let mut chosen = None;
            let mut default = None;
            for &branch in &e.children {
                let b = header.el(branch);
                if hp(b, "case") {
                    if required_namespace(b).is_some_and(|ns| namespaces.contains(ns))
                        && chosen.is_none()
                    {
                        chosen = Some(branch);
                    }
                } else if hp(b, "default") && default.is_none() {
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

fn own_tab_elements(doc: &XmlDoc, p: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for &run in &doc.el(p).children {
        if !hp(doc.el(run), "run") {
            continue;
        }
        for &c in &doc.el(run).children {
            let e = doc.el(c);
            if hp(e, "t") {
                for &g in &e.children {
                    if hp(doc.el(g), "tab") {
                        out.push(g);
                    }
                }
            } else if hp(e, "tab") {
                out.push(c);
            }
        }
    }
    out
}

/// `(element, codepoint)` for each native tab in the paragraph's own runs.
fn paragraph_tabs(doc: &XmlDoc, p: usize) -> Vec<(usize, usize)> {
    view(doc, p)
        .scalars
        .iter()
        .enumerate()
        .filter_map(|(cp, s)| {
            let e = s.element?;
            hp(doc.el(e), "tab").then_some((e, cp))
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
        _ => true,
    }
}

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
    fn build(doc: &XmlDoc, header: Option<&XmlDoc>, p: usize) -> TabCatalog {
        let namespaces = declared_namespaces(header, doc);
        let para_prs = para_pr_tab_index(header);
        let target_pr = target_tab_pr(doc, &para_prs, p);
        let stops = target_pr
            .as_deref()
            .and_then(|id| tab_stops(header, id, &namespaces));
        let same: Vec<(usize, TabAttrs)> = paragraph_tabs(doc, p)
            .into_iter()
            .filter_map(|(el, cp)| complete_tab(doc, el).map(|attrs| (cp, attrs)))
            .filter(|(_, attrs)| eligible(attrs, &stops))
            .collect();
        let same_paragraph_complete = paragraph_tabs(doc, p)
            .into_iter()
            .filter(|&(el, _)| complete_tab(doc, el).is_some())
            .count();
        let mut before = None;
        let mut after = None;
        let mut truncated = false;
        if let Some(want) = target_pr.as_deref() {
            let mut paragraphs = 0usize;
            for (i, e) in doc.iter() {
                if !hp(e, "p") {
                    continue;
                }
                paragraphs += 1;
                if paragraphs > MAX_TAB_DONOR_PARAGRAPHS {
                    truncated = true;
                    break;
                }
                if i == p {
                    continue;
                }
                if target_tab_pr(doc, &para_prs, i).as_deref() != Some(want) {
                    continue;
                }
                if own_tab_elements(doc, i).is_empty() {
                    continue;
                }
                let tabs: Vec<(usize, TabAttrs)> = paragraph_tabs(doc, i)
                    .into_iter()
                    .filter_map(|(el, cp)| complete_tab(doc, el).map(|attrs| (cp, attrs)))
                    .filter(|(_, attrs)| eligible(attrs, &stops))
                    .collect();
                if tabs.is_empty() {
                    continue;
                }
                if i < p {
                    before = Some((i, tabs));
                } else {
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
            target_paragraph: p,
        }
    }

    fn closest(tabs: &[(usize, TabAttrs)], cp: usize) -> Option<&TabAttrs> {
        tabs.iter()
            .min_by_key(|(tab_cp, _)| (tab_cp.abs_diff(cp), *tab_cp))
            .map(|(_, attrs)| attrs)
    }

    fn select(&self, cp: usize) -> Result<TabShape> {
        let attrs = Self::closest(&self.same, cp)
            .or_else(|| {
                self.before
                    .as_ref()
                    .and_then(|(_, tabs)| Self::closest(tabs, cp))
            })
            .or_else(|| {
                self.after
                    .as_ref()
                    .and_then(|(_, tabs)| Self::closest(tabs, cp))
            });
        if let Some(attrs) = attrs {
            let _ = self.target_paragraph;
            return Ok(TabShape {
                width: attrs.width.clone(),
                leader: attrs.leader.clone(),
                tab_type: attrs.tab_type.clone(),
            });
        }
        Err(
            unsupported("no complete native hp:tab exists in the target paragraph or a paragraph with the same tabPrIDRef")
                .with_reason("no_native_tab_template")
                .with_detail(serde_json::json!({
                    "targetTabPrIDRef": self.target_pr,
                    "tabStopCount": self.stops.as_ref().map(|s| s.len()),
                    "sameParagraphCompleteTabs": self.same_paragraph_complete,
                    "donorSearchTruncated": self.truncated,
                    "maxDonorParagraphs": MAX_TAB_DONOR_PARAGRAPHS,
                    "hint": "new tabs copy a native tab in the same paragraph or the same tabPrIDRef; width is copied, not computed"
                })),
        )
    }
}

/// Independently derive one contextual shape per literal tab. `anchor_cp` is
/// the actual splice position, not a covered range start.
pub(crate) fn tab_plan_at(
    doc: &XmlDoc,
    header: Option<&XmlDoc>,
    p: usize,
    anchor_cp: usize,
    text: &str,
) -> Result<Option<TabPlan>> {
    if !text.contains('\t') {
        return Ok(None);
    }
    let catalog = TabCatalog::build(doc, header, p);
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
/// Independent copy of the Unicode probe: a following combining mark/ZWJ must
/// not migrate onto inserted text.
fn extends_previous_grapheme(c: char) -> bool {
    ['a', c].iter().collect::<String>().graphemes(true).count() == 1
}

fn scalar_before(s: &Scalar, at: usize) -> bool {
    s.raw.as_ref().map_or(s.position < at, |r| r.start < at)
}
fn placeholder(doc: &XmlDoc, i: usize) -> char {
    match doc.el(i).local.as_str() {
        "tab" => '\t',
        "lineBreak" => '\n',
        "fwSpace" => '\u{3000}',
        "nbSpace" => '\u{a0}',
        "hyphen" => '-',
        _ => '\u{fffc}',
    }
}
fn view(doc: &XmlDoc, p: usize) -> View {
    let mut out = View {
        para: p,
        text: String::new(),
        scalars: Vec::new(),
        barriers: Vec::new(),
        insert_barriers: Vec::new(),
        cdata: Vec::new(),
    };
    for &run in &doc.el(p).children {
        if !hp(doc.el(run), "run") {
            continue;
        }
        for item in &doc.el(run).items {
            let Item::Element(c) = item else {
                // Whitespace between run elements is lexical formatting. Any
                // non-whitespace direct text is unsupported if a range crosses it.
                if item.text().is_some_and(|s| !s.trim().is_empty())
                    || matches!(item, Item::Comment(_) | Item::Pi(_))
                {
                    out.barriers.push(out.scalars.len());
                }
                continue;
            };
            let c = *c;
            if hp(doc.el(c), "t") {
                for item in &doc.el(c).items {
                    match item {
                        Item::Text { raw, text } => {
                            for (offset, ch) in text.char_indices() {
                                out.text.push(ch);
                                out.scalars.push(Scalar {
                                    raw: Some(
                                        raw.start + offset..raw.start + offset + ch.len_utf8(),
                                    ),
                                    t: Some(c),
                                    character: ch,
                                    barrier: false,
                                    control: false,
                                    cdata: None,
                                    cdata_offset: 0,
                                    position: 0,
                                    element: None,
                                });
                            }
                        }
                        Item::Ref { raw, text } => {
                            for ch in text.chars() {
                                out.text.push(ch);
                                out.scalars.push(Scalar {
                                    raw: Some(raw.clone()),
                                    t: Some(c),
                                    character: ch,
                                    barrier: false,
                                    control: false,
                                    cdata: None,
                                    cdata_offset: 0,
                                    position: 0,
                                    element: None,
                                });
                            }
                        }
                        Item::CData { raw, text } => {
                            // The raw range must be exactly one canonical CDATA
                            // section; otherwise keep the old fail-closed view.
                            let canonical = raw.end >= raw.start + 12
                                && doc.raw(raw.clone()).starts_with(b"<![CDATA[")
                                && doc.raw(raw.clone()).ends_with(b"]]>")
                                && std::str::from_utf8(
                                    &doc.raw(raw.clone())[9..(raw.end - raw.start) - 3],
                                )
                                .is_ok_and(|s| s == text.as_str());
                            let id = if canonical {
                                out.cdata.push(CDataSpan {
                                    raw: raw.clone(),
                                    text: text.clone(),
                                });
                                Some(out.cdata.len() - 1)
                            } else {
                                None
                            };
                            for (offset, ch) in text.chars().enumerate() {
                                out.text.push(ch);
                                out.scalars.push(Scalar {
                                    raw: id.map(|_| raw.clone()),
                                    t: Some(c),
                                    character: ch,
                                    barrier: id.is_none(),
                                    control: false,
                                    cdata: id,
                                    cdata_offset: offset,
                                    position: 0,
                                    element: None,
                                });
                            }
                            // A CDATA edge is not a safe zero-length insertion
                            // side, but a range may end exactly there.
                            if id.is_some() {
                                out.insert_barriers.push(out.scalars.len());
                            } else {
                                out.barriers.push(out.scalars.len());
                            }
                        }
                        Item::Element(e) => {
                            let ch = placeholder(doc, *e);
                            out.text.push(ch);
                            out.scalars.push(Scalar {
                                raw: None,
                                t: Some(c),
                                character: ch,
                                barrier: true,
                                control: hp(doc.el(*e), "tab") || hp(doc.el(*e), "lineBreak"),
                                cdata: None,
                                cdata_offset: 0,
                                position: doc.el(*e).start.start,
                                element: Some(*e),
                            });
                        }
                        Item::Comment(_) | Item::Pi(_) => out.barriers.push(out.scalars.len()),
                    }
                }
            } else if !hp(doc.el(c), "secPr") {
                out.text.push('\u{fffc}');
                out.scalars.push(Scalar {
                    raw: None,
                    t: None,
                    character: '\u{fffc}',
                    barrier: true,
                    control: true,
                    cdata: None,
                    cdata_offset: 0,
                    position: doc.el(c).start.start,
                    element: Some(c),
                });
            }
        }
    }
    out
}
/// Display text of one paragraph, derived here (never from the editor model).
pub(crate) fn paragraph_text(doc: &XmlDoc, p: usize) -> String {
    view(doc, p).text
}
pub(crate) fn paragraph_display(doc: &XmlDoc, p: usize) -> String {
    view(doc, p).text
}
pub(crate) fn new_text(s: &str) -> Result<()> {
    if s.chars()
        .any(|c| !is_xml_char(c) || ['\t', '\n', '\r'].contains(&c))
    {
        return Err(unsupported(
            "replacement contains control/non-XML characters",
        ));
    }
    Ok(())
}

fn new_text_allow_tabs(s: &str) -> Result<()> {
    if s.chars()
        .any(|c| !is_xml_char(c) || ['\n', '\r'].contains(&c))
    {
        return Err(unsupported(
            "replacement contains a line break or non-XML character",
        ));
    }
    Ok(())
}

fn key_prefix(qname: &str) -> &str {
    match qname.split_once(':') {
        Some((prefix, _)) => &qname[..prefix.len() + 1],
        None => "",
    }
}

fn child_qname(qname: &str, local: &str) -> String {
    format!("{}{local}", key_prefix(qname))
}

/// Mixed content for an `hp:t`: escaped text plus native tab elements in the
/// same namespace as the enclosing text element. `plan` is required exactly
/// when `text` contains a literal tab; each tab uses its own contextual shape.
fn content_xml(text: &str, parent_qname: &str, plan: Option<&TabPlan>) -> Result<String> {
    let tab = child_qname(parent_qname, "tab");
    let mut out = String::new();
    for (i, part) in text.split('\t').enumerate() {
        if i > 0 {
            let plan = plan.ok_or_else(|| {
                unsupported("literal tab has no derived native tab shape")
                    .with_reason("no_native_tab_template")
            })?;
            out.push_str(&plan.element(&tab, i - 1)?);
        }
        out.push_str(&escape_text(part));
    }
    Ok(out)
}

fn text_element(run_qname: &str, text: &str, plan: Option<&TabPlan>) -> Result<String> {
    let t = child_qname(run_qname, "t");
    Ok(format!("<{t}>{}</{t}>", content_xml(text, &t, plan)?))
}

fn plain_attrs(doc: &XmlDoc, t: usize) -> Result<()> {
    for a in &doc.el(t).attrs {
        if a.qname == "xmlns" || a.qname.starts_with("xmlns:") {
            continue;
        }
        if a.ns.is_some() || a.local != "charPrIDRef" {
            return Err(unsupported("touched text has opaque attributes"));
        }
    }
    Ok(())
}

/// Editor `check_editable` locks a paragraph that contains an opaque/foreign
/// element. The independent gate must refuse the same paragraph rather than
/// allowing a range before the foreign child and silently rewriting around it.
fn contains_foreign_markup(doc: &XmlDoc, p: usize) -> bool {
    std::iter::once(p)
        .chain(doc.descendants(p))
        .any(|i| !known_ns(doc.el(i).ns.as_deref()))
}

pub(crate) fn replace(
    state: &mut PackageState,
    doc: &XmlDoc,
    req: ReplaceRequest<'_>,
) -> Result<Option<(String, String)>> {
    let ReplaceRequest {
        entry,
        p,
        range,
        replacement,
        preserve,
        insert_at,
        controls_placement,
        tabs,
        header,
    } = req;
    match tabs {
        TabPolicy::Allowed => new_text_allow_tabs(replacement)?,
        TabPolicy::Refused => new_text(replacement)?,
    }
    if controls_placement == ControlsPlacement::BeforeText && !preserve {
        return Err(
            fail("controlsPlacement=beforeText requires controls=preserve")
                .with_reason("controls_placement_requires_preserve"),
        );
    }
    if insert_at.is_some() && controls_placement == ControlsPlacement::BeforeText {
        return Err(
            fail("controlsPlacement applies only to a preserved range, not insertAt")
                .with_reason("controls_placement_not_applicable"),
        );
    }
    let v = view(doc, p);
    if contains_foreign_markup(doc, p) {
        return Err(
            unsupported("paragraph contains opaque/foreign markup").with_reason("contains_opaque")
        );
    }
    match (range, insert_at) {
        (Some(range), None) => {
            let boundaries: Vec<usize> = std::iter::once(0)
                .chain(v.text.graphemes(true).scan(0, |cp, g| {
                    *cp += g.chars().count();
                    Some(*cp)
                }))
                .collect();
            if range.start > range.end
                || range.end >= boundaries.len()
                || (range.start == range.end && replacement.is_empty())
            {
                return Err(fail("invalid original grapheme range").with_reason("invalid_range"));
            }
            if range.start == range.end {
                return insert(
                    state,
                    doc,
                    v,
                    InsertRequest {
                        entry,
                        p,
                        cp: boundaries[range.start],
                        text: replacement,
                        header,
                    },
                );
            }
            replace_scalars(
                state,
                entry,
                doc,
                v,
                ScalarReplace {
                    range: boundaries[range.start]..boundaries[range.end],
                    replacement,
                    preserve,
                    controls_placement,
                },
                header,
            )
        }
        (None, Some(at)) => insert_at_control(state, entry, doc, header, v, at, replacement),
        _ => Err(fail("supply exactly one of range or insertAt").with_reason("range_or_insert_at")),
    }
}

fn fragment(doc: &XmlDoc, s: &Scalar, text: &str, plan: Option<&TabPlan>) -> Result<Vec<u8>> {
    let t =
        s.t.ok_or_else(|| unsupported("text scalar has no hp:t carrier"))?;
    Ok(content_xml(text, doc.el(t).qname.as_str(), plan)?.into_bytes())
}

fn insert_at_control(
    state: &mut PackageState,
    entry: &str,
    doc: &XmlDoc,
    header: Option<&XmlDoc>,
    v: View,
    at: TextInsertAt,
    replacement: &str,
) -> Result<Option<(String, String)>> {
    if replacement.is_empty() {
        return Err(fail("insertAt requires non-empty text").with_reason("empty_text"));
    }
    let controls: Vec<(usize, &Scalar)> = v
        .scalars
        .iter()
        .enumerate()
        .filter(|(_, s)| s.control)
        .collect();
    let (position, s) = controls.get(at.control).copied().ok_or_else(|| {
        fail("control index is outside the paragraph's controls")
            .with_reason("control_index_out_of_range")
    })?;
    let el = s
        .element
        .ok_or_else(|| unsupported("control has no source element"))?;
    if !hp(doc.el(el), doc.el(el).local.as_str()) {
        return Err(unsupported("insertAt cannot anchor on a foreign control")
            .with_reason("opaque_control_boundary"));
    }
    if std::iter::once(el)
        .chain(doc.descendants(el))
        .any(|i| hp(doc.el(i), "fieldBegin") || hp(doc.el(i), "fieldEnd"))
    {
        return Err(unsupported("insertAt cannot anchor on a field boundary")
            .with_reason("field_boundary_at_control"));
    }
    if let Some(t) = s.t {
        plain_attrs(doc, t).map_err(|_| {
            unsupported("insertAt anchor hp:t has uninterpreted attributes")
                .with_reason("opaque_text_attributes")
        })?;
    }
    let before = at.placement == TextPlacement::Before;
    let at_char = position + usize::from(!before);
    if v.barriers.contains(&at_char) || v.insert_barriers.contains(&at_char) {
        return Err(
            unsupported("insertAt boundary is adjacent to opaque markup")
                .with_reason("barrier_at_boundary"),
        );
    }
    // Same guard as the 0..0 range path: insertAt before a leading hp:ctrl
    // wrapper must not write text in front of a column definition.
    if before && position == 0 && hp(doc.el(el), "ctrl") {
        return Err(
            unsupported("text before a leading hp:ctrl wrapper is not supported")
                .with_reason("leading_ctrl_edge"),
        );
    }
    if !before
        && v.text
            .chars()
            .nth(at_char)
            .is_some_and(extends_previous_grapheme)
    {
        return Err(unsupported(
            "insertAt after this control would change the following grapheme cluster",
        )
        .with_reason("grapheme_boundary_unsafe"));
    }
    let plan = tab_plan_at(doc, header, v.para, at_char, replacement)?;
    let (at_byte, bytes) = if let Some(t) = s.t {
        (
            if before {
                doc.el(el).outer().start
            } else {
                doc.el(el).outer().end
            },
            content_xml(replacement, doc.el(t).qname.as_str(), plan.as_ref())?.into_bytes(),
        )
    } else {
        let run = doc
            .el(el)
            .parent
            .ok_or_else(|| unsupported("control has no parent"))?;
        if !hp(doc.el(run), "run") {
            return Err(unsupported("control is not inside a run"));
        }
        (
            if before {
                doc.el(el).outer().start
            } else {
                doc.el(el).outer().end
            },
            text_element(doc.el(run).qname.as_str(), replacement, plan.as_ref())?.into_bytes(),
        )
    };
    change(state, entry, doc, vec![(at_byte..at_byte, bytes)])?;
    let mut wanted: String = v.text.chars().take(at_char).collect();
    wanted.push_str(replacement);
    wanted.extend(v.text.chars().skip(at_char));
    Ok(Some((v.text, wanted)))
}

fn replace_scalars(
    state: &mut PackageState,
    entry: &str,
    doc: &XmlDoc,
    v: View,
    spec: ScalarReplace<'_>,
    header: Option<&XmlDoc>,
) -> Result<Option<(String, String)>> {
    let range = spec.range;
    let replacement = spec.replacement;
    let preserve = spec.preserve;
    let controls_placement = spec.controls_placement;
    let covered = &v.scalars[range.clone()];
    if v.barriers.iter().any(|&b| range.start < b && b < range.end) {
        return Err(unsupported("range crosses comments/PI/opaque boundaries")
            .with_reason("barrier_in_range"));
    }
    if preserve && covered.iter().any(|s| s.cdata.is_some()) {
        return Err(unsupported(
            "preserve range covers CDATA; only a non-preserve range has an exact CDATA span proof",
        )
        .with_reason("cdata_preserve_unsupported"));
    }
    if preserve
        && covered.iter().filter_map(|s| s.element).any(|e| {
            std::iter::once(e)
                .chain(doc.descendants(e))
                .any(|i| hp(doc.el(i), "fieldBegin") || hp(doc.el(i), "fieldEnd"))
        })
    {
        return Err(unsupported("field_boundary_in_range").with_reason("field_boundary_in_range"));
    }
    let controls: Vec<usize> = (range.start..range.end)
        .filter(|&i| v.scalars[i].control)
        .collect();
    let non_controls: Vec<usize> = (range.start..range.end)
        .filter(|&i| !v.scalars[i].control)
        .collect();
    let place_text_last =
        preserve && !controls.is_empty() && controls_placement == ControlsPlacement::BeforeText;
    let anchor = if place_text_last {
        let last = controls
            .last()
            .and_then(|&i| v.scalars[i].element)
            .ok_or_else(|| unsupported("control has no source element"))?;
        let end = doc.el(last).outer().end;
        non_controls.iter().copied().find(|&i| {
            v.scalars[i]
                .raw
                .as_ref()
                .is_some_and(|raw| raw.start >= end)
        })
    } else {
        non_controls.first().copied()
    };
    // A native tab cannot be spliced into a CDATA section. Refuse before the
    // template lookup so the reason is the actual scope conflict, not a
    // missing donor.
    if !preserve && replacement.contains('\t') && covered.iter().any(|s| s.cdata.is_some()) {
        return Err(
            unsupported("a tab cannot be inserted into a CDATA text fragment")
                .with_reason("tab_in_cdata"),
        );
    }
    let anchor_cp =
        anchor.unwrap_or_else(|| controls.last().map(|&i| i + 1).unwrap_or(range.start));
    // Scope preflight before the tab-template lookup: a control/CDATA/field/
    // opaque error must win over no_native_tab_template.
    for i in range.clone() {
        let s = &v.scalars[i];
        if s.control && preserve {
            continue;
        }
        if s.control {
            return Err(
                unsupported("range crosses a native control").with_reason("range_crosses_control")
            );
        }
        if s.element.is_some_and(|e| hp(doc.el(e), "ctrl")) && s.t.is_some() {
            return Err(unsupported(
                "range covers an hp:ctrl nested inside hp:t, which is not valid owned grammar",
            )
            .with_reason("nested_ctrl_in_text"));
        }
        if s.barrier {
            return Err(unsupported("range covers opaque content"));
        }
        if ['\n', '\r'].contains(&s.character) {
            return Err(unsupported("range covers a literal line break in text")
                .with_reason("line_break_in_text_range"));
        }
        if s.character == '\t' && preserve {
            return Err(unsupported("preserved range covers a literal tab in text"));
        }
    }
    let plan = tab_plan_at(doc, header, v.para, anchor_cp, replacement)?;
    let mut cuts: Vec<Splice> = Vec::new();
    let mut seen_cdata: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    for i in range.clone() {
        let s = &v.scalars[i];
        if s.control && preserve {
            if let Some(t) = s.t {
                plain_attrs(doc, t)?;
            }
            continue;
        }
        if s.control {
            return Err(
                unsupported("range crosses a native control").with_reason("range_crosses_control")
            );
        }
        if s.element.is_some_and(|e| hp(doc.el(e), "ctrl")) && s.t.is_some() {
            return Err(unsupported(
                "range covers an hp:ctrl nested inside hp:t, which is not valid owned grammar",
            )
            .with_reason("nested_ctrl_in_text"));
        }
        if s.barrier {
            return Err(unsupported("range covers opaque content"));
        }
        if let Some(id) = s.cdata {
            let t = s.t.ok_or_else(|| unsupported("CDATA outside hp:t"))?;
            plain_attrs(doc, t)?;
            if !seen_cdata.insert(id) {
                continue;
            }
            let span = &v.cdata[id];
            let mut cs = usize::MAX;
            let mut ce = 0usize;
            for j in range.clone() {
                let x = &v.scalars[j];
                if x.cdata == Some(id) {
                    cs = cs.min(x.cdata_offset);
                    ce = ce.max(x.cdata_offset + 1);
                }
            }
            if cs == usize::MAX || ce == 0 {
                return Err(unsupported("CDATA span has no covered characters"));
            }
            let before: String = span.text.chars().take(cs).collect();
            let after: String = span.text.chars().skip(ce).collect();
            let mut bytes = Vec::new();
            if !before.is_empty() {
                bytes.extend_from_slice(format!("<![CDATA[{before}]]>").as_bytes());
            }
            if Some(i) == anchor {
                bytes.extend_from_slice(
                    content_xml(replacement, doc.el(t).qname.as_str(), plan.as_ref())?.as_bytes(),
                );
            }
            if !after.is_empty() {
                bytes.extend_from_slice(format!("<![CDATA[{after}]]>").as_bytes());
            }
            cuts.push((span.raw.clone(), bytes));
            continue;
        }
        // A literal tab in text is a text scalar, not a native control, and an
        // encoded tab is a `Item::Ref`. Both have an exact raw byte span in a
        // non-preserve range. Literal CR/LF stay refused; the advertised
        // contract is tab-only and native lineBreak stays a control.
        if ['\n', '\r'].contains(&s.character) {
            return Err(unsupported("range covers a literal line break in text")
                .with_reason("line_break_in_text_range"));
        }
        if s.character == '\t' && (s.control || preserve) {
            return Err(unsupported(
                "range covers a native or preserved tab control",
            ));
        }
        plain_attrs(doc, s.t.ok_or_else(|| unsupported("text outside hp:t"))?)?;
        let r = s.raw.as_ref().ok_or_else(|| unsupported("unmapped text"))?;
        if Some(i) == anchor {
            cuts.push((r.clone(), fragment(doc, s, replacement, plan.as_ref())?));
        } else {
            cuts.push((r.clone(), Vec::new()));
        }
    }
    if place_text_last {
        if anchor.is_none() && !replacement.is_empty() {
            let last = controls
                .last()
                .and_then(|&i| v.scalars[i].element)
                .ok_or_else(|| unsupported("control has no source element"))?;
            let (at, bytes) = match v.scalars[controls.last().copied().unwrap()].t {
                Some(t) => (
                    doc.el(last).outer().end,
                    content_xml(replacement, doc.el(t).qname.as_str(), plan.as_ref())?.into_bytes(),
                ),
                None => {
                    let run = doc
                        .el(last)
                        .parent
                        .ok_or_else(|| unsupported("control has no parent"))?;
                    if !hp(doc.el(run), "run") {
                        return Err(unsupported("control is not inside a run"));
                    }
                    (
                        doc.el(last).outer().end,
                        text_element(doc.el(run).qname.as_str(), replacement, plan.as_ref())?
                            .into_bytes(),
                    )
                }
            };
            cuts.push((at..at, bytes));
        }
        let mut wanted: String = v.text.chars().take(range.start).collect();
        for &i in &controls {
            wanted.push(v.scalars[i].character);
        }
        wanted.push_str(replacement);
        wanted.extend(v.text.chars().skip(range.end));
        if v.text == wanted {
            return Ok(None);
        }
        change(state, entry, doc, cuts)?;
        return Ok(Some((v.text, wanted)));
    }
    if cuts.is_empty() {
        if !preserve {
            return Err(unsupported("empty replacement source"));
        }
        // Existing empty hp:t, including a self-closing one, is a valid
        // zero-width fragment. Never create one in a non-empty paragraph.
        let mut found = None;
        for &run in &doc.el(v.para).children {
            if !hp(doc.el(run), "run") {
                continue;
            }
            for &t in &doc.el(run).children {
                let e = doc.el(t);
                let cp = v
                    .scalars
                    .iter()
                    .filter(|s| scalar_before(s, e.start.start))
                    .count();
                if hp(e, "t") && e.items.is_empty() && range.start <= cp && cp <= range.end {
                    plain_attrs(doc, t)?;
                    found = Some((t, cp));
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        if let Some((t, _)) = found {
            let e = doc.el(t);
            let cp = v
                .scalars
                .iter()
                .filter(|s| scalar_before(s, e.start.start))
                .count();
            let mut wanted: String = v.text.chars().take(cp).collect();
            wanted.push_str(replacement);
            wanted.extend(v.text.chars().skip(cp));
            if replacement.is_empty() {
                return Ok(None);
            }
            let cut = if e.end.is_some() {
                (
                    e.inner(),
                    content_xml(replacement, e.qname.as_str(), plan.as_ref())?.into_bytes(),
                )
            } else {
                let tag =
                    std::str::from_utf8(doc.raw(e.start.clone())).map_err(|_| fail("invalid t"))?;
                (
                    e.outer(),
                    format!(
                        "{}>{}</{}>",
                        tag.trim_end_matches('>').trim_end_matches('/').trim_end(),
                        content_xml(replacement, e.qname.as_str(), plan.as_ref())?,
                        e.qname
                    )
                    .into_bytes(),
                )
            };
            change(state, entry, doc, vec![cut])?;
            return Ok(Some((v.text, wanted)));
        }
        return Err(unsupported("preserve range has no text fragment"));
    }
    let mut wanted: String = v.scalars[..range.start]
        .iter()
        .map(|s| s.character)
        .collect();
    let mut inserted = false;
    for s in covered {
        if preserve && s.control {
            wanted.push(s.character);
        } else if !inserted {
            wanted.push_str(replacement);
            inserted = true;
        }
    }
    wanted.extend(v.scalars[range.end..].iter().map(|s| s.character));
    if v.text == wanted {
        return Ok(None);
    }
    change(state, entry, doc, cuts)?;
    Ok(Some((v.text, wanted)))
}

struct InsertRequest<'a> {
    entry: &'a str,
    p: usize,
    cp: usize,
    text: &'a str,
    header: Option<&'a XmlDoc>,
}

fn insert(
    state: &mut PackageState,
    doc: &XmlDoc,
    v: View,
    req: InsertRequest<'_>,
) -> Result<Option<(String, String)>> {
    let InsertRequest {
        entry,
        p,
        cp,
        text,
        header,
    } = req;
    // Typed source eligibility: a leading run-level hp:ctrl (and a nested
    // hp:ctrl inside hp:t) is refused before every fast path, shape lookup and
    // range/insertAt branch. This is the same semantic the editor planner uses.
    if cp == 0 {
        if let Some(s) = v.scalars.first() {
            if let Some(e) = s.element {
                if hp(doc.el(e), "ctrl") {
                    if s.t.is_some() {
                        return Err(unsupported(
                            "text before an hp:ctrl nested inside hp:t is not valid owned grammar",
                        )
                        .with_reason("nested_ctrl_in_text"));
                    }
                    return Err(unsupported(
                        "text before a leading hp:ctrl wrapper is not supported",
                    )
                    .with_reason("leading_ctrl_edge"));
                }
            }
        }
    }
    if v.insert_barriers.contains(&cp) {
        return Err(
            unsupported("insertion boundary is a CDATA edge").with_reason("barrier_at_boundary")
        );
    }
    if !v.scalars.is_empty() && v.barriers.is_empty() && v.scalars.iter().all(|s| s.control) {
        let choose = |index: usize, before: bool| -> Option<(usize, usize)> {
            let s = &v.scalars[index];
            let el = s.element?;
            let unit = s.t.unwrap_or(el);
            let run = doc.el(unit).parent?;
            if !hp(doc.el(run), "run") {
                return None;
            }
            if let Some(t) = s.t {
                if before && v.scalars[..index].iter().any(|s| s.t == Some(t)) {
                    return None;
                }
                if !before && v.scalars[index + 1..].iter().any(|s| s.t == Some(t)) {
                    return None;
                }
            }
            Some((
                run,
                if before {
                    doc.el(unit).outer().start
                } else {
                    doc.el(unit).outer().end
                },
            ))
        };
        let site = if cp < v.scalars.len() {
            choose(cp, true)
        } else {
            None
        }
        .or_else(|| cp.checked_sub(1).and_then(|i| choose(i, false)));
        if let Some((run, at)) = site {
            let plan = tab_plan_at(doc, header, p, cp, text)?;
            change(
                state,
                entry,
                doc,
                vec![(
                    at..at,
                    text_element(doc.el(run).qname.as_str(), text, plan.as_ref())?.into_bytes(),
                )],
            )?;
            let mut wanted: String = v.text.chars().take(cp).collect();
            wanted.push_str(text);
            wanted.extend(v.text.chars().skip(cp));
            return Ok(Some((v.text, wanted)));
        }
    }
    if !v.scalars.is_empty() {
        let valid = |s: &Scalar| {
            !s.barrier
                && s.cdata.is_none()
                && !['\t', '\n', '\r'].contains(&s.character)
                && s.raw.is_some()
        };
        let offsets: Vec<usize> = std::iter::once(0)
            .chain(v.text.graphemes(true).scan(0, |n, g| {
                *n += g.chars().count();
                Some(*n)
            }))
            .collect();
        let g = offsets
            .binary_search(&cp)
            .map_err(|_| fail("not a grapheme boundary"))?;
        let supported = |a: usize, b: usize| {
            !v.barriers.iter().any(|&i| a < i && i < b)
                && !v.insert_barriers.iter().any(|&i| a < i && i < b)
                && v.scalars[a..b]
                    .iter()
                    .all(|s| valid(s) && s.t.is_some_and(|t| plain_attrs(doc, t).is_ok()))
        };
        let right = if g + 1 < offsets.len() && supported(cp, offsets[g + 1]) {
            v.scalars.get(cp)
        } else {
            None
        };
        let left = if g > 0 && supported(offsets[g - 1], cp) {
            v.scalars.get(cp - 1)
        } else {
            None
        };
        let (at, bytes) = match right.or(left) {
            Some(s) => {
                let r = s.raw.as_ref().unwrap();
                let at = if right.is_some() { r.start } else { r.end };
                let t =
                    s.t.ok_or_else(|| unsupported("text scalar has no hp:t carrier"))?;
                let plan = tab_plan_at(doc, header, p, cp, text)?;
                (
                    at,
                    content_xml(text, doc.el(t).qname.as_str(), plan.as_ref())?.into_bytes(),
                )
            }
            None if cp == 0 || cp == v.text.chars().count() => {
                if v.barriers.contains(&cp) || v.insert_barriers.contains(&cp) {
                    return Err(unsupported("paragraph edge has opaque markup")
                        .with_reason("barrier_at_boundary"));
                }
                let s = if cp == 0 {
                    &v.scalars[0]
                } else {
                    &v.scalars[v.scalars.len() - 1]
                };
                if cp == 0 && s.element.is_some_and(|e| hp(doc.el(e), "ctrl")) {
                    return Err(unsupported(
                        "text before a leading hp:ctrl wrapper is not supported",
                    )
                    .with_reason(if s.t.is_some() {
                        "nested_ctrl_in_text"
                    } else {
                        "leading_ctrl_edge"
                    }));
                }
                let unit =
                    s.t.or(s.element)
                        .ok_or_else(|| unsupported("paragraph edge has no source unit"))?;
                let run = doc
                    .el(unit)
                    .parent
                    .ok_or_else(|| unsupported("paragraph edge unit has no parent"))?;
                if !hp(doc.el(run), "run") {
                    return Err(unsupported("paragraph edge unit is not inside a run"));
                }
                let plan = tab_plan_at(doc, header, p, cp, text)?;
                (
                    if cp == 0 {
                        doc.el(unit).outer().start
                    } else {
                        doc.el(unit).outer().end
                    },
                    text_element(doc.el(run).qname.as_str(), text, plan.as_ref())?.into_bytes(),
                )
            }
            None => {
                let control_edge = v.scalars.get(cp).is_some_and(|s| s.control)
                    || cp
                        .checked_sub(1)
                        .and_then(|i| v.scalars.get(i))
                        .is_some_and(|s| s.control);
                return Err(unsupported("insertion outside safe span").with_reason(
                    if control_edge {
                        "ambiguous_control_boundary"
                    } else {
                        "outside_text_span"
                    },
                ));
            }
        };
        let mut wanted: String = v.text.chars().take(cp).collect();
        wanted.push_str(text);
        wanted.extend(v.text.chars().skip(cp));
        change(state, entry, doc, vec![(at..at, bytes)])?;
        return Ok(Some((v.text, wanted)));
    }
    let run = doc
        .el(p)
        .children
        .iter()
        .copied()
        .find(|&i| hp(doc.el(i), "run"))
        .ok_or_else(|| unsupported("empty cell lacks first run"))?;
    if !v.barriers.is_empty() || !v.insert_barriers.is_empty() {
        return Err(unsupported("empty cell has opaque content"));
    }
    let plan = tab_plan_at(doc, header, p, 0, text)?;
    let t = doc
        .el(run)
        .children
        .iter()
        .copied()
        .find(|&i| hp(doc.el(i), "t"));
    let cuts = if let Some(t) = t {
        plain_attrs(doc, t)?;
        let e = doc.el(t);
        if !e.items.is_empty() {
            return Err(unsupported("empty text element has non-text content"));
        }
        if e.end.is_some() {
            vec![(
                e.inner(),
                content_xml(text, e.qname.as_str(), plan.as_ref())?.into_bytes(),
            )]
        } else {
            let tag =
                std::str::from_utf8(doc.raw(e.start.clone())).map_err(|_| fail("non-UTF-8 t"))?;
            let open = tag
                .strip_suffix('>')
                .and_then(|s| s.strip_suffix('/'))
                .ok_or_else(|| fail("invalid empty t"))?;
            vec![(
                e.outer(),
                format!(
                    "{}>{}</{}>",
                    open.trim_end(),
                    content_xml(text, e.qname.as_str(), plan.as_ref())?,
                    e.qname
                )
                .into_bytes(),
            )]
        }
    } else {
        let r = doc.el(run);
        if r.end.is_none() {
            let tag =
                std::str::from_utf8(doc.raw(r.start.clone())).map_err(|_| fail("non-UTF-8 run"))?;
            let open = tag.trim_end_matches('>').trim_end_matches('/').trim_end();
            change(
                state,
                entry,
                doc,
                vec![(
                    r.start.clone(),
                    format!(
                        "{open}>{}</{}>",
                        text_element(r.qname.as_str(), text, plan.as_ref())?,
                        r.qname
                    )
                    .into_bytes(),
                )],
            )?;
            return Ok(Some((String::new(), text.into())));
        }
        vec![(
            r.inner().end..r.inner().end,
            text_element(r.qname.as_str(), text, plan.as_ref())?.into_bytes(),
        )]
    };
    change(state, entry, doc, cuts)?;
    Ok(Some((String::new(), text.into())))
}

type CellChange = (usize, Option<(String, String)>);

/// Result of one `cell.setText` expected-state derivation.
pub(crate) struct CellOutcome {
    /// Legacy text-replacement preview entries.
    pub changes: Vec<CellChange>,
    /// True when the paragraph-count resize path rebuilt the cell.
    pub resized: bool,
    /// True when paragraph text appeared or vanished without a PrvText line.
    pub text_changed: bool,
    /// Stable path of the enclosing table for resize cache invalidation.
    pub table: Option<Vec<usize>>,
    /// Verifier-side paragraph remap for later steps of this batch.
    pub remap: Option<crate::paragraph_structure::Remap>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn cell(
    state: &mut PackageState,
    entry: &str,
    doc: &XmlDoc,
    tc: usize,
    text: Option<&str>,
    paragraphs: Option<&[String]>,
    preserve: bool,
    allow_paragraph_count_change: bool,
    paragraph_sources: Option<&[usize]>,
    candidate: Option<&XmlDoc>,
    candidate_mode: crate::cell_resize::CandidateMode,
) -> Result<CellOutcome> {
    if allow_paragraph_count_change || paragraph_sources.is_some() {
        let Some(paragraphs) = paragraphs else {
            return Err(fail(
                "allowParagraphCountChange applies only to the paragraphs form",
            ));
        };
        let outcome = crate::cell_resize::check(
            state,
            entry,
            doc,
            tc,
            paragraphs,
            allow_paragraph_count_change,
            paragraph_sources,
            candidate,
            candidate_mode,
        )?;
        return Ok(CellOutcome {
            changes: Vec::new(),
            resized: true,
            text_changed: true,
            table: Some(outcome.table),
            remap: Some(outcome.remap),
        });
    }
    if !hp(doc.el(tc), "tc") {
        return Err(fail("cell target is not hp:tc"));
    }
    if doc.ancestors(tc).any(|i| hp(doc.el(i), "tc")) {
        return Err(unsupported("nested cell"));
    }
    let mut paras = Vec::new();
    for i in doc.descendants(tc) {
        let e = doc.el(i);
        if hp(e, "tbl") {
            return Err(unsupported("nested table"));
        }
        if hp(e, "p")
            && e.parent.is_some_and(|parent| {
                hp(doc.el(parent), "subList") && doc.el(parent).parent == Some(tc)
            })
        {
            paras.push(i);
        }
    }
    if paras.is_empty() {
        return Err(unsupported("cell has no paragraphs"));
    }
    let values: Vec<&str> = match (text, paragraphs) {
        (Some(s), None) if paras.len() == 1 => vec![s],
        (None, Some(ss)) if paras.len() == ss.len() => ss.iter().map(String::as_str).collect(),
        _ => return Err(unsupported("invalid cell paragraph arguments")),
    };
    let mut changes = Vec::new();
    for (p, text) in paras.into_iter().zip(values) {
        new_text(text)?;
        let current = XmlDoc::parse(state.get(entry).unwrap().clone())?;
        let path = doc.path(p);
        let now = crate::at(&current, &path)?;
        if contains_foreign_markup(&current, now) {
            return Err(unsupported("cell paragraph contains opaque/foreign markup")
                .with_reason("contains_opaque"));
        }
        let v = view(&current, now);
        let changed = if v.scalars.is_empty() {
            if text.is_empty() {
                None
            } else {
                insert(
                    state,
                    &current,
                    v,
                    InsertRequest {
                        entry,
                        p: now,
                        cp: 0,
                        text,
                        header: None,
                    },
                )?
            }
        } else {
            let len = v.scalars.len();
            replace_scalars(
                state,
                entry,
                &current,
                v,
                ScalarReplace {
                    range: 0..len,
                    replacement: text,
                    preserve,
                    controls_placement: ControlsPlacement::AfterText,
                },
                None,
            )?
        };
        changes.push((p, changed));
    }
    Ok(CellOutcome {
        changes,
        resized: false,
        text_changed: false,
        table: None,
        remap: None,
    })
}

// ---------------------------------------------------------------------------
// text.replaceAll: the expected match set is derived here from the request
// (`find`, `replacement`, scope) and the pre-step XML alone. Nothing from the
// editor (its match list, counts, skip reasons or splices) is consulted.
// ---------------------------------------------------------------------------

fn known_ns(ns: Option<&str>) -> bool {
    matches!(
        ns,
        Some(hae_package::NS_HP)
            | Some(hae_package::NS_HP10)
            | Some(hae_package::NS_HS)
            | Some(hae_package::NS_HH)
            | Some(hae_package::NS_HC)
    )
}

/// Paragraphs the gate refuses to edit through replaceAll: referenced by an
/// opaque attribute (as itself, an ancestor or a descendant), holding an opaque
/// container of its own, or named by an attribute inside an opaque container.
struct Eligibility {
    blocked: std::collections::BTreeSet<usize>,
    tokens: std::collections::BTreeSet<String>,
    container_values: std::collections::BTreeSet<String>,
}

impl Eligibility {
    fn new(doc: &XmlDoc) -> Eligibility {
        use std::collections::BTreeSet;
        let mut tokens = BTreeSet::new();
        for (_, e) in doc.iter() {
            let known = known_ns(e.ns.as_deref());
            for a in &e.attrs {
                let opaque = !known
                    || a.ns.as_deref().is_some_and(|ns| {
                        !known_ns(Some(ns)) && ns != "http://www.w3.org/2000/xmlns/"
                    });
                if opaque && !a.qname.starts_with("xmlns") {
                    tokens.extend(a.value.split_whitespace().map(str::to_string));
                }
            }
        }
        let identity = |i: usize| {
            let e = doc.el(i);
            i == doc.root()
                || (hp(e, "p") || hp(e, "tbl") || hp(e, "tc") || hp(e, "pic") || hp(e, "equation"))
        };
        let mut blocked = BTreeSet::new();
        let mut container_values = BTreeSet::new();
        for (i, e) in doc.iter() {
            if known_ns(e.ns.as_deref())
                || e.parent.is_some_and(|p| !known_ns(doc.el(p).ns.as_deref()))
            {
                continue;
            }
            if let Some(owner) = doc.ancestors(i).find(|&a| identity(a)) {
                if hp(doc.el(owner), "p") {
                    blocked.insert(owner);
                }
            }
            for j in std::iter::once(i).chain(doc.descendants(i)) {
                container_values.extend(doc.el(j).attrs.iter().map(|a| a.value.clone()));
            }
        }
        Eligibility {
            blocked,
            tokens,
            container_values,
        }
    }
    fn allows(&self, doc: &XmlDoc, p: usize) -> bool {
        if self.blocked.contains(&p) {
            return false;
        }
        if doc
            .el(p)
            .attr_value("id")
            .is_some_and(|id| self.container_values.contains(id))
        {
            return false;
        }
        let top = doc
            .ancestors(p)
            .find(|&a| doc.el(a).parent == Some(doc.root()))
            .unwrap_or(p);
        if !hp(doc.el(top), "p") {
            return false;
        }
        self.tokens.is_empty()
            || !std::iter::once(p)
                .chain(doc.ancestors(p))
                .chain(doc.descendants(p))
                .filter_map(|i| doc.el(i).attr_value("id"))
                .any(|id| self.tokens.contains(id))
    }
}

pub(crate) type ReplacedParagraph = (usize, String, String);

#[allow(clippy::too_many_arguments)]
pub(crate) fn replace_all(
    state: &mut PackageState,
    entry: &str,
    doc: &XmlDoc,
    scope: Option<usize>,
    find: &str,
    replacement: &str,
    max_matches: usize,
    total: &mut usize,
) -> Result<Vec<ReplacedParagraph>> {
    new_text(replacement)?;
    if find.is_empty() || max_matches == 0 {
        return Err(fail("invalid replaceAll request"));
    }
    if find == replacement {
        return Ok(Vec::new());
    }
    let paragraphs: Vec<usize> = match scope {
        None => doc
            .iter()
            .filter(|(_, e)| hp(e, "p"))
            .map(|(i, _)| i)
            .collect(),
        Some(s) => std::iter::once(s)
            .chain(doc.descendants(s))
            .filter(|&i| hp(doc.el(i), "p"))
            .collect(),
    };
    let find_len = find.chars().count();
    let mut eligibility: Option<Eligibility> = None;
    let mut cuts: Vec<Splice> = Vec::new();
    let mut changed = Vec::new();
    for p in paragraphs {
        let v = view(doc, p);
        if !v.text.contains(find) {
            continue;
        }
        let boundaries: Vec<usize> = std::iter::once(0)
            .chain(v.text.graphemes(true).scan(0, |cp, g| {
                *cp += g.chars().count();
                Some(*cp)
            }))
            .collect();
        let allowed = eligibility
            .get_or_insert_with(|| Eligibility::new(doc))
            .allows(doc, p);
        if !allowed {
            continue;
        }
        let chars: Vec<char> = v.text.chars().collect();
        let (mut cp, mut last, mut at) = (0usize, 0usize, 0usize);
        let mut wanted = String::new();
        let mut any = false;
        for (byte, _) in v.text.match_indices(find) {
            cp += v.text[last..byte].chars().count();
            let (s, e) = (cp, cp + find_len);
            cp = e;
            last = byte + find.len();
            let covered = &v.scalars[s..e];
            let replaceable = boundaries.binary_search(&s).is_ok()
                && boundaries.binary_search(&e).is_ok()
                && !v.barriers.iter().any(|&b| s < b && b < e)
                && covered.iter().all(|x| {
                    x.raw.is_some()
                        && !x.barrier
                        && x.cdata.is_none()
                        && !['\t', '\n', '\r'].contains(&x.character)
                        && x.t.is_some_and(|t| plain_attrs(doc, t).is_ok())
                });
            if !replaceable {
                continue;
            }
            *total += 1;
            if *total > max_matches {
                return Err(fail("replaceAll exceeds maxMatches"));
            }
            let mut ranges: Vec<Range<usize>> = Vec::new();
            for x in covered {
                let r = x.raw.clone().expect("checked above");
                match ranges.last_mut() {
                    Some(last) if *last == r => {}
                    Some(last) if last.end == r.start => last.end = r.end,
                    _ => ranges.push(r),
                }
            }
            for (i, r) in ranges.into_iter().enumerate() {
                cuts.push((
                    r,
                    if i == 0 {
                        escape_text(replacement).into_bytes()
                    } else {
                        Vec::new()
                    },
                ));
            }
            wanted.extend(&chars[at..s]);
            wanted.push_str(replacement);
            at = e;
            any = true;
        }
        if any {
            wanted.extend(&chars[at..]);
            changed.push((p, v.text, wanted));
        }
    }
    if !cuts.is_empty() {
        change(state, entry, doc, cuts)?;
    }
    Ok(changed)
}

/// Independently map formatting to scalar byte intervals. Controls are skipped,
/// never restyled; field boundaries and unsupported lexical markup fail closed.
pub(crate) fn format_spans(
    doc: &XmlDoc,
    p: usize,
    range: Range<usize>,
    preserve: bool,
) -> Result<Vec<(usize, Range<usize>)>> {
    let v = view(doc, p);
    let bounds: Vec<usize> = std::iter::once(0)
        .chain(v.text.graphemes(true).scan(0, |n, g| {
            *n += g.chars().count();
            Some(*n)
        }))
        .collect();
    if range.start >= range.end || range.end >= bounds.len() {
        return Err(fail("invalid formatting range"));
    }
    let a = bounds[range.start];
    let b = bounds[range.end];
    if v.barriers.iter().any(|&c| a < c && c < b) {
        return Err(unsupported("format crosses lexical barrier"));
    }
    let mut out = Vec::new();
    for s in &v.scalars[a..b] {
        if s.control {
            if !preserve {
                return Err(unsupported("format crosses control"));
            }
            if let Some(el) = s.element {
                if ["fieldBegin", "fieldEnd"].contains(&doc.el(el).local.as_str())
                    || doc
                        .descendants(el)
                        .any(|i| hp(doc.el(i), "fieldBegin") || hp(doc.el(i), "fieldEnd"))
                {
                    return Err(unsupported("format crosses field boundary"));
                }
            }
            continue;
        }
        if s.barrier || s.cdata.is_some() || ['\t', '\n', '\r'].contains(&s.character) {
            return Err(unsupported("format touches unsupported markup"));
        }
        let t =
            s.t.ok_or_else(|| unsupported("format has no text carrier"))?;
        plain_attrs(doc, t)?;
        if doc.el(t).attr("charPrIDRef").is_some() {
            return Err(unsupported("text-local shape reference"));
        }
        out.push((
            t,
            s.raw
                .clone()
                .ok_or_else(|| unsupported("format needs raw text"))?,
        ));
    }
    if out.is_empty() {
        return Err(unsupported("format has no text fragment"));
    }
    Ok(out)
}

pub(crate) fn paragraph_len(doc: &XmlDoc, p: usize) -> usize {
    view(doc, p).text.graphemes(true).count()
}

#[cfg(test)]
mod tests {
    use super::content_xml;

    #[test]
    fn a_tab_without_a_derived_shape_is_an_error_not_a_panic() {
        let err = content_xml("A\tB", "hp:t", None).unwrap_err();
        assert_eq!(err.reason(), Some("no_native_tab_template"));
        assert!(content_xml("AB", "hp:t", None).is_ok());
    }
}
