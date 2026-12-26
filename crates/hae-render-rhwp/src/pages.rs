//! Page-information join (spec §7, task 3-3): rhwp layout addresses ↔ nodeIds.
//!
//! The rules follow the stage-0 S2 findings (`spikes/s2_mapping/map_paths.py`,
//! `spikes/work/s2/nodeid_mapping.md`):
//!
//! * Section numbers are content.hpf spine order (`Document::info.sections`).
//! * rhwp's paragraph number is the ordinal among the section root's `hp:p`
//!   children; the control number `ci` counts every control rhwp pushes onto
//!   the paragraph (secPr, colPr, ctrl children, objects), not run-local
//!   ordinals; cells are addressed by `hp:cellAddr` (row, column).
//! * A picture inside a cell has no usable paragraph number in rhwp's JSON, so
//!   its key is (cell, control ordinal) and it is only unique if no second
//!   paragraph of that cell holds a picture with the same ordinal.
//! * Both `export-render-tree` (addresses, no section) and
//!   `dump-pages --json` (section, object kinds, text previews) are required.
//!
//! Only top-level paragraphs, tables, cells and pictures get pages. Everything
//! else — elements inside groups, text boxes, headers, footers, notes, nested
//! paragraphs, equations — is `Unavailable` with a reason. Before joining, a
//! section is cross-checked (self-closing `hp:p`, table row/column counts,
//! object kinds, text prefixes, orphan addresses); any mismatch makes the
//! whole section unavailable. All page numbers carry
//! `source = "renderer-estimated"`.

use hae_model::{Document, Kind, Node};
use hae_package::NS_HH;
use hae_xml::{Item, XmlDoc};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Value of the `source` field on every page record.
pub const SOURCE: &str = "renderer-estimated";

const SENTINEL: u64 = u64::MAX; // usize::MAX in rhwp, used for header/footer filler lines

const OBJ_KINDS: [&str; 20] = [
    "tbl",
    "pic",
    "rect",
    "ellipse",
    "line",
    "connectLine",
    "arc",
    "polygon",
    "curve",
    "container",
    "compose",
    "dutmal",
    "equation",
    "btn",
    "checkBtn",
    "radioBtn",
    "comboBox",
    "edit",
    "ole",
    "chart",
];
const CTRL_CHILDREN: [&str; 14] = [
    "colPr",
    "header",
    "footer",
    "footNote",
    "endNote",
    "autoNum",
    "hiddenComment",
    "indexmark",
    "fieldBegin",
    "pageHiding",
    "pageNumCtrl",
    "pageNum",
    "bookmark",
    "newNum",
];
const SHAPE_KINDS: [&str; 10] = [
    "rect",
    "ellipse",
    "line",
    "connectLine",
    "arc",
    "polygon",
    "curve",
    "container",
    "ole",
    "chart",
];
const CONTAINER_CTLS: [&str; 5] = ["header", "footer", "footNote", "endNote", "hiddenComment"];
const SHAPE_HOSTS: [&str; 4] = ["compose", "dutmal", "equation", "pic"];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Seg {
    S(usize),
    P(usize),
    /// Paragraph number rhwp does not report (pictures inside cells).
    PAny,
    C(usize),
    Cell(u64, u64),
}
type Addr = Vec<Seg>;

/// Page result for one node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", untagged)]
pub enum PageStatus {
    /// 1-based physical page numbers (rhwp page order), ascending.
    Pages {
        pages: Vec<u32>,
        source: &'static str,
    },
    Unavailable {
        unavailable: String,
    },
}

impl PageStatus {
    fn pages(p: Vec<u32>) -> Self {
        PageStatus::Pages {
            pages: p,
            source: SOURCE,
        }
    }
    fn unavailable(r: impl Into<String>) -> Self {
        PageStatus::Unavailable {
            unavailable: r.into(),
        }
    }
    pub fn page_list(&self) -> Option<&[u32]> {
        match self {
            PageStatus::Pages { pages, .. } => Some(pages),
            PageStatus::Unavailable { .. } => None,
        }
    }
}

/// Availability of one section's page information.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionStatus {
    pub index: usize,
    pub entry: String,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Resolved counts (nodes that received pages).
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PageCounts {
    pub paragraphs: usize,
    pub tables: usize,
    pub cells: usize,
    pub pictures: usize,
    pub unavailable: usize,
}

/// Structural evidence for one top-level paragraph, taken only from the
/// render tree. This is intentionally *not* merged with `dump-pages`: the
/// layout map requires two independent sources to agree.
#[derive(Debug, Clone, Default)]
pub struct ParagraphEvidence {
    /// Pages with at least one structurally consistent `TextLine`.
    pub pages: BTreeSet<usize>,
    /// Number of consistent `TextLine`s per page.
    pub line_counts: BTreeMap<usize, usize>,
    /// Concatenated `TextRun.text` of those lines, in render-tree order.
    pub text: String,
    /// Pages whose lines carry non-whitespace text.
    pub text_pages: BTreeSet<usize>,
    /// Pages with a `TextLine` whose own `pi` and its `TextRun` `pi`s disagree.
    /// Such lines are never assigned to either paragraph.
    pub ambiguous_pages: BTreeSet<usize>,
    /// Pages where a table/picture/shape item names this paragraph as its host.
    pub host_pages: BTreeSet<usize>,
}

/// Independent render-tree evidence keyed by structural addresses. Only top-level
/// paragraphs and section-level objects are recorded; text inside cells, text
/// boxes, headers and notes is intentionally excluded.
#[derive(Debug, Clone, Default)]
pub struct RenderEvidence {
    pub paragraphs: BTreeMap<(usize, u64), ParagraphEvidence>,
    /// `(section, paraIndex, controlIndex)` → pages.
    pub objects: BTreeMap<(usize, u64, u64), BTreeSet<usize>>,
}

/// Per-node evidence kept separate from the unioned page list. `render_pages`
/// and `dump_pages` are the two independent sources; `host_pages` is the page
/// set of objects that name this node's paragraph as their host.
#[derive(Debug, Clone, Default)]
pub struct NodeEvidence {
    pub render_pages: BTreeSet<usize>,
    pub dump_pages: BTreeSet<usize>,
    pub host_pages: BTreeSet<usize>,
}

/// The join result.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    pub source: &'static str,
    pub page_count: usize,
    pub sections: Vec<SectionStatus>,
    pub nodes: BTreeMap<String, PageStatus>,
    pub counts: PageCounts,
    /// Independent render-tree evidence. Not serialized: `page_info` keeps its
    /// existing JSON shape; `document.layoutMap` is the strict consumer.
    #[serde(skip_serializing)]
    pub evidence: RenderEvidence,
    /// Per-node render-only and dump-only page sets. Not serialized.
    #[serde(skip_serializing)]
    pub node_evidence: BTreeMap<String, NodeEvidence>,
}

impl PageInfo {
    pub fn status(&self, node_id: &str) -> Option<&PageStatus> {
        self.nodes.get(node_id)
    }
}

// ───────────────────────── our side: structural addresses ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RK {
    P,
    Tbl,
    Tc,
    Pic,
    Eq,
    Shape,
    Ctl,
}

#[derive(Debug, Clone)]
struct Rec {
    si: usize,
    el: usize,
    kind: RK,
    addr: Option<Addr>,
    reason: Option<String>,
    /// Top-level paragraph text prefix source / table dimensions.
    text: String,
    /// `paraPrIDRef` of a paragraph (used only for generated-number proof).
    para_pr: Option<String>,
    rows: i64,
    cols: i64,
}

fn local(d: &XmlDoc, i: usize) -> &str {
    &d.el(i).local
}

fn children(d: &XmlDoc, i: usize) -> &[usize] {
    &d.el(i).children
}

fn itertext(d: &XmlDoc, i: usize, out: &mut String) {
    for it in &d.el(i).items {
        match it {
            Item::Element(c) => itertext(d, *c, out),
            other => {
                if let Some(t) = other.text() {
                    out.push_str(t);
                }
            }
        }
    }
}

/// Paragraph-direct text (text of objects inside the paragraph excluded).
fn para_text(d: &XmlDoc, p: usize) -> String {
    fn rec(d: &XmlDoc, el: usize, out: &mut String) {
        for &ch in children(d, el) {
            let n = local(d, ch);
            if n == "t" {
                itertext(d, ch, out);
            } else if matches!(n, "linesegarray" | "ctrl" | "switch" | "secPr")
                || OBJ_KINDS.contains(&n)
            {
                continue;
            } else {
                rec(d, ch, out);
            }
        }
    }
    let mut s = String::new();
    rec(d, p, &mut s);
    s
}

/// The controls rhwp's HWPX parser pushes onto `Paragraph.controls`, in order.
fn emulate_controls(d: &XmlDoc, p: usize) -> Vec<(usize, String)> {
    fn rec(d: &XmlDoc, el: usize, out: &mut Vec<(usize, String)>) {
        for &ch in children(d, el) {
            let n = local(d, ch);
            if n == "secPr" {
                out.push((ch, "secPr".into()));
                if d.descendants(ch).any(|x| local(d, x) == "colPr") {
                    out.push((ch, "colPr@secPr".into()));
                }
                continue;
            }
            if n == "ctrl" {
                for &cc in children(d, ch) {
                    let cn = local(d, cc);
                    if CTRL_CHILDREN.contains(&cn) {
                        out.push((cc, cn.to_string()));
                    }
                }
                continue;
            }
            if n == "switch" {
                if let Some(inner) = d
                    .descendants(ch)
                    .find(|&x| matches!(local(d, x), "chart" | "ole"))
                {
                    out.push((inner, local(d, inner).to_string()));
                }
                continue;
            }
            if OBJ_KINDS.contains(&n) {
                out.push((ch, n.to_string()));
                continue;
            }
            if matches!(n, "t" | "linesegarray") {
                continue;
            }
            rec(d, ch, out);
        }
    }
    let mut v = Vec::new();
    rec(d, p, &mut v);
    v
}

fn is_tracked(n: &str) -> bool {
    matches!(n, "p" | "tbl" | "tc" | "pic" | "equation") || SHAPE_KINDS.contains(&n)
}

fn rk_of(n: &str) -> RK {
    match n {
        "p" => RK::P,
        "tbl" => RK::Tbl,
        "tc" => RK::Tc,
        "pic" => RK::Pic,
        "equation" => RK::Eq,
        _ => RK::Shape,
    }
}

struct Walker<'a> {
    d: &'a XmlDoc,
    si: usize,
    recs: &'a mut Vec<Rec>,
}

impl Walker<'_> {
    fn add(&mut self, el: usize, kind: RK, addr: Option<Addr>, reason: Option<String>) -> usize {
        self.recs.push(Rec {
            si: self.si,
            el,
            kind,
            addr,
            reason,
            text: String::new(),
            para_pr: None,
            rows: -1,
            cols: -1,
        });
        self.recs.len() - 1
    }

    fn unaddressed(&mut self, el: usize, reason: &str) {
        for &ch in children(self.d, el).to_vec().iter() {
            let n = local(self.d, ch).to_string();
            if n == "p" {
                self.do_para(ch, None, Some(reason.to_string()));
            } else if is_tracked(&n) {
                self.add(ch, rk_of(&n), None, Some(reason.to_string()));
                self.unaddressed(ch, reason);
            } else {
                self.unaddressed(ch, reason);
            }
        }
    }

    fn do_para(&mut self, p: usize, addr: Option<Addr>, reason: Option<String>) {
        let text = para_text(self.d, p);
        let para_pr = self.d.el(p).attr_value("paraPrIDRef").map(str::to_owned);
        let i = self.add(p, RK::P, addr.clone(), reason.clone());
        self.recs[i].text = text;
        self.recs[i].para_pr = para_pr;
        for (ci, (el, kind)) in emulate_controls(self.d, p).into_iter().enumerate() {
            let caddr = addr.as_ref().map(|a| {
                let mut v = a.clone();
                v.push(Seg::C(ci));
                v
            });
            if is_tracked(&kind) {
                let j = self.add(el, rk_of(&kind), caddr.clone(), reason.clone());
                if kind == "tbl" {
                    let e = self.d.el(el);
                    self.recs[j].rows = e
                        .attr_value("rowCnt")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(-1);
                    self.recs[j].cols = e
                        .attr_value("colCnt")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(-1);
                }
            } else {
                self.add(el, RK::Ctl, caddr.clone(), reason.clone());
            }
            if kind == "tbl" {
                self.do_table(el, caddr, reason.clone());
            } else if CONTAINER_CTLS.contains(&kind.as_str())
                || SHAPE_KINDS.contains(&kind.as_str())
                || SHAPE_HOSTS.contains(&kind.as_str())
            {
                self.unaddressed(el, &format!("in-{kind}"));
            }
        }
    }

    fn do_table(&mut self, tbl: usize, caddr: Option<Addr>, reason: Option<String>) {
        for &tr in children(self.d, tbl).to_vec().iter() {
            if local(self.d, tr) != "tr" {
                self.unaddressed(tr, "caption/other");
                continue;
            }
            for &tc in children(self.d, tr).to_vec().iter() {
                if local(self.d, tc) != "tc" {
                    continue;
                }
                let ca = children(self.d, tc)
                    .iter()
                    .copied()
                    .find(|&x| local(self.d, x) == "cellAddr");
                let cell_addr = match (&caddr, ca) {
                    (Some(a), Some(ca)) => {
                        let e = self.d.el(ca);
                        let r = e.attr_value("rowAddr").and_then(|v| v.parse::<u64>().ok());
                        let c = e.attr_value("colAddr").and_then(|v| v.parse::<u64>().ok());
                        match (r, c) {
                            (Some(r), Some(c)) => {
                                let mut v = a.clone();
                                v.push(Seg::Cell(r, c));
                                Some(v)
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let rs = if cell_addr.is_none() {
                    Some(reason.clone().unwrap_or_else(|| "no-cell-address".into()))
                } else {
                    None
                };
                self.add(tc, RK::Tc, cell_addr.clone(), rs.clone());
                let sub = children(self.d, tc)
                    .iter()
                    .copied()
                    .find(|&x| local(self.d, x) == "subList");
                if let Some(sub) = sub {
                    let mut k = 0usize;
                    for &pp in children(self.d, sub).to_vec().iter() {
                        if local(self.d, pp) == "p" {
                            let a = cell_addr.as_ref().map(|c| {
                                let mut v = c.clone();
                                v.push(Seg::P(k));
                                v
                            });
                            self.do_para(pp, a, rs.clone());
                            k += 1;
                        }
                    }
                }
            }
        }
    }
}

/// Address used for joining: pictures inside cells lose their paragraph number.
fn join_addr(r: &Rec) -> Option<Addr> {
    let a = r.addr.as_ref()?;
    if r.kind == RK::Pic && a.iter().any(|s| matches!(s, Seg::Cell(..))) {
        let n = a.len();
        let mut v = a[..n - 2].to_vec();
        v.push(Seg::PAny);
        v.push(a[n - 1].clone());
        return Some(v);
    }
    Some(a.clone())
}

/// Paragraph-direct text of one node (same rule as the join's `para_text`).
/// Used by the layout map for the independent render-text proof.
pub fn node_paragraph_text(doc: &Document, n: &Node) -> Option<String> {
    let xml = doc.xml.get(&n.entry)?;
    Some(para_text(xml, n.el))
}

fn has_self_closing_p(d: &XmlDoc) -> bool {
    d.iter()
        .any(|(_, e)| e.local == "p" && e.end.is_none() && hae_model::is_hp(e.ns.as_deref()))
}

// ───────────────────────── rhwp side ─────────────────────────

#[derive(Debug)]
struct RItem {
    page: usize,
    kind: &'static str,
    addr: Option<Addr>,
    rows: Option<u64>,
    cols: Option<u64>,
}

fn valid(v: Option<&Value>) -> Option<u64> {
    v.and_then(Value::as_u64).filter(|&n| n != SENTINEL)
}

fn top_section(base: Option<&Addr>) -> Option<usize> {
    match base {
        Some(b) if b.len() == 1 => match &b[0] {
            Seg::S(s) => Some(*s),
            _ => None,
        },
        _ => None,
    }
}

fn collect_text_runs(n: &Value, pis: &mut BTreeSet<u64>, text: &mut String) {
    let t = n.get("type").and_then(Value::as_str).unwrap_or("");
    if t == "TextRun" {
        if let Some(pi) = valid(n.get("pi")) {
            pis.insert(pi);
        }
        if let Some(s) = n.get("text").and_then(Value::as_str) {
            text.push_str(s);
        }
        return;
    }
    for c in n
        .get("children")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        collect_text_runs(c, pis, text);
    }
}

fn walk_render(
    n: &Value,
    base: Option<&Addr>,
    page: usize,
    sec: usize,
    items: &mut Vec<RItem>,
    evidence: &mut RenderEvidence,
) {
    let t = n.get("type").and_then(Value::as_str).unwrap_or("");
    let kids: &[Value] = n
        .get("children")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let push_seg = |b: &Addr, s: Seg| {
        let mut v = b.clone();
        v.push(s);
        v
    };
    match t {
        "Page" => {
            let b = vec![Seg::S(sec)];
            for c in kids {
                walk_render(c, Some(&b), page, sec, items, evidence);
            }
        }
        "Header" | "Footer" | "MasterPage" | "FootnoteArea" => {
            for c in kids {
                walk_render(c, None, page, sec, items, evidence);
            }
        }
        "Body" => {
            let b = vec![Seg::S(sec)];
            for c in kids {
                walk_render(c, Some(&b), page, sec, items, evidence);
            }
        }
        "Column" => {
            for c in kids {
                walk_render(c, base, page, sec, items, evidence);
            }
        }
        "Table" => {
            if let (Some(s), Some(pi), Some(ci)) =
                (top_section(base), valid(n.get("pi")), valid(n.get("ci")))
            {
                evidence
                    .objects
                    .entry((s, pi, ci))
                    .or_default()
                    .insert(page);
                evidence
                    .paragraphs
                    .entry((s, pi))
                    .or_default()
                    .host_pages
                    .insert(page);
            }
            let addr = match (base, valid(n.get("pi")), valid(n.get("ci"))) {
                (Some(b), Some(pi), Some(ci)) => {
                    let mut v = push_seg(b, Seg::P(pi as usize));
                    v.push(Seg::C(ci as usize));
                    Some(v)
                }
                _ => None,
            };
            items.push(RItem {
                page,
                kind: "tbl",
                addr: addr.clone(),
                rows: n.get("rows").and_then(Value::as_u64),
                cols: n.get("cols").and_then(Value::as_u64),
            });
            for c in kids {
                if c.get("type").and_then(Value::as_str) == Some("Cell") {
                    let cb = match (
                        &addr,
                        c.get("row").and_then(Value::as_u64),
                        c.get("col").and_then(Value::as_u64),
                    ) {
                        (Some(a), Some(r), Some(cc)) => Some(push_seg(a, Seg::Cell(r, cc))),
                        _ => None,
                    };
                    items.push(RItem {
                        page,
                        kind: "tc",
                        addr: cb.clone(),
                        rows: None,
                        cols: None,
                    });
                    for cc in c
                        .get("children")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        walk_render(cc, cb.as_ref(), page, sec, items, evidence);
                    }
                } else {
                    walk_render(c, None, page, sec, items, evidence);
                }
            }
        }
        "TextLine" => {
            let top = top_section(base);
            let line_pi = valid(n.get("pi")).map(|p| p as usize);
            let mut run_pis = BTreeSet::new();
            let mut text = String::new();
            collect_text_runs(n, &mut run_pis, &mut text);
            // The line's own `pi` is what rhwp publishes for ordinary paragraph
            // lines. Some generated lines (notably the empty line after a table)
            // carry the *host* paragraph only on their TextRun children; taking
            // the TextRun owner repairs structural ownership instead of
            // attributing the line to paragraph 0. A line is admissible only
            // when its TextRun ownership is structurally corroborated:
            // exactly one run `pi` (matching the line `pi` when both exist).
            // A runless line, or a line whose runs all lack `pi`, proves
            // nothing about ownership; the line `pi` alone is not trusted
            // after the recorded corpus showed it can be the host paragraph's
            // number. Such lines are ambiguous and contribute no page, text or
            // line count to any paragraph.
            let (owner, consistent) = if run_pis.len() == 1 {
                let owner = *run_pis.iter().next().unwrap() as usize;
                (Some(owner), line_pi.is_none() || line_pi == Some(owner))
            } else {
                (line_pi, false)
            };
            if let (Some(s), Some(owner)) = (top, owner) {
                let ev = evidence.paragraphs.entry((s, owner as u64)).or_default();
                if consistent {
                    ev.pages.insert(page);
                    *ev.line_counts.entry(page).or_insert(0) += 1;
                    ev.text.push_str(&text);
                    if !text.trim().is_empty() {
                        ev.text_pages.insert(page);
                    }
                    items.push(RItem {
                        page,
                        kind: "p",
                        addr: Some(vec![Seg::S(s), Seg::P(owner)]),
                        rows: None,
                        cols: None,
                    });
                } else {
                    ev.ambiguous_pages.insert(page);
                }
            } else if let (Some(b), Some(pi)) = (base, line_pi) {
                // Nested paragraph (cell, text box): page_info keeps the
                // historical nested address; layout_map never maps it as a
                // top-level paragraph.
                items.push(RItem {
                    page,
                    kind: "p",
                    addr: Some(push_seg(b, Seg::P(pi))),
                    rows: None,
                    cols: None,
                });
            }
            // Inline pictures (and other non-text objects) can be children of
            // a TextLine in the recorded render tree. They carry their host
            // paragraph's pi/ci on the object node, so visit them with the
            // same base address. TextRun children were already consumed by
            // collect_text_runs and are not objects.
            for c in kids {
                if c.get("type").and_then(Value::as_str) != Some("TextRun") {
                    walk_render(c, base, page, sec, items, evidence);
                }
            }
        }
        "TextRun" => {}
        "Image" => {
            if let (Some(s), Some(pi), Some(ci)) =
                (top_section(base), valid(n.get("pi")), valid(n.get("ci")))
            {
                evidence
                    .objects
                    .entry((s, pi, ci))
                    .or_default()
                    .insert(page);
                evidence
                    .paragraphs
                    .entry((s, pi))
                    .or_default()
                    .host_pages
                    .insert(page);
            }
            let addr = match (base, valid(n.get("pi")), valid(n.get("ci"))) {
                (Some(b), Some(pi), Some(ci)) => {
                    let seg = if b.iter().any(|s| matches!(s, Seg::Cell(..))) {
                        Seg::PAny
                    } else {
                        Seg::P(pi as usize)
                    };
                    let mut v = push_seg(b, seg);
                    v.push(Seg::C(ci as usize));
                    Some(v)
                }
                _ => None,
            };
            items.push(RItem {
                page,
                kind: "pic",
                addr,
                rows: None,
                cols: None,
            });
        }
        "Equation" | "Placeholder" | "RawSvg" => {}
        "Rect" | "Ellipse" | "Path" | "Line" | "Group" | "TextBox" | "Form" | "FnMarker" => {
            if let (Some(s), Some(pi)) = (top_section(base), valid(n.get("pi"))) {
                evidence
                    .paragraphs
                    .entry((s, pi))
                    .or_default()
                    .host_pages
                    .insert(page);
            }
            for c in kids {
                walk_render(c, None, page, sec, items, evidence);
            }
        }
        _ => {
            for c in kids {
                walk_render(c, base, page, sec, items, evidence);
            }
        }
    }
}

struct DumpObj {
    page: usize,
    kind: String,
    addr: Addr,
    ctype: Option<String>,
}

struct DumpPara {
    page: usize,
    addr: Addr,
    preview: Option<String>,
    /// `partialParagraph`: rhwp reports `startLine`/`endLine` but never a `textPreview`.
    partial: bool,
}

fn parse_dump(pages: &[Value]) -> (Vec<DumpPara>, Vec<DumpObj>, Vec<usize>) {
    let mut paras = Vec::new();
    let mut objs = Vec::new();
    let mut sections = Vec::new();
    for (idx, pg) in pages.iter().enumerate() {
        let sec = pg
            .get("section")
            .and_then(Value::as_u64)
            .unwrap_or(u64::MAX) as usize;
        sections.push(sec);
        for col in pg
            .get("columns")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            for it in col
                .get("items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(kind) = it.get("kind").and_then(Value::as_str) else {
                    continue;
                };
                let Some(pi) = valid(it.get("paraIndex")) else {
                    continue;
                };
                if kind == "fullParagraph" || kind == "partialParagraph" {
                    paras.push(DumpPara {
                        page: idx,
                        addr: vec![Seg::S(sec), Seg::P(pi as usize)],
                        preview: it
                            .get("textPreview")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        partial: kind == "partialParagraph",
                    });
                } else if let Some(ci) = valid(it.get("controlIndex")) {
                    objs.push(DumpObj {
                        page: idx,
                        kind: kind.to_string(),
                        addr: vec![Seg::S(sec), Seg::P(pi as usize), Seg::C(ci as usize)],
                        ctype: it
                            .get("control")
                            .and_then(|c| c.get("type"))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    });
                }
            }
        }
    }
    (paras, objs, sections)
}

fn squash(s: &str) -> Vec<char> {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

// ───────────────────────── generated-number proof ─────────────────────────

/// One `hh:numbering` level's format, e.g. `^2)`.
#[derive(Debug, Clone, Default)]
pub(crate) struct NumberingHead {
    format: String,
    num_format: String,
    start: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct NumberingDef {
    heads: BTreeMap<usize, NumberingHead>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Heading {
    kind: String,
    id_ref: String,
    level: usize,
}

/// `paraPrIDRef` → generated-number settings, plus the numbering definitions.
#[derive(Debug, Clone, Default)]
pub(crate) struct Numbering {
    para: HashMap<String, Heading>,
    defs: HashMap<String, NumberingDef>,
}

fn element_text(d: &XmlDoc, i: usize) -> String {
    let mut s = String::new();
    itertext(d, i, &mut s);
    s
}

/// Read `hh:paraPr/hh:heading` and `hh:numbering/hh:paraHead` from the
/// document header. This is source data, not a text guess: a rendered
/// auto-number is accepted only when the paragraph's own paragraph properties
/// ask for `NUMBER` numbering and the rendered prefix matches that numbering
/// definition's literal format.
pub(crate) fn parse_numbering(doc: &Document) -> Numbering {
    let mut n = Numbering::default();
    let Some(header) = doc.header() else {
        return n;
    };
    for (i, e) in header.iter() {
        if e.is(NS_HH, "paraPr") {
            let Some(id) = e.attr_value("id") else {
                continue;
            };
            let Some(h) = header
                .descendants(i)
                .find(|&x| header.el(x).is(NS_HH, "heading"))
            else {
                continue;
            };
            let he = header.el(h);
            n.para.insert(
                id.to_string(),
                Heading {
                    kind: he.attr_value("type").unwrap_or("NONE").to_string(),
                    id_ref: he.attr_value("idRef").unwrap_or("0").to_string(),
                    level: he
                        .attr_value("level")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0),
                },
            );
        } else if e.is(NS_HH, "numbering") {
            let Some(id) = e.attr_value("id") else {
                continue;
            };
            let mut def = NumberingDef::default();
            for &ch in &header.el(i).children {
                let pe = header.el(ch);
                if !pe.is(NS_HH, "paraHead") {
                    continue;
                }
                let Some(level) = pe.attr_value("level").and_then(|v| v.parse::<usize>().ok())
                else {
                    continue;
                };
                def.heads.insert(
                    level,
                    NumberingHead {
                        format: element_text(header, ch),
                        num_format: pe.attr_value("numFormat").unwrap_or("").to_string(),
                        start: pe
                            .attr_value("start")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(1),
                    },
                );
            }
            n.defs.insert(id.to_string(), def);
        }
    }
    n
}

fn number_token_ok(chars: &[char], style: &str) -> bool {
    if chars.is_empty() {
        return false;
    }
    match style {
        "DIGIT" => chars.iter().all(|c| c.is_ascii_digit()),
        "ROMAN_CAPITAL" => chars.iter().all(|c| "IVXLCDM".contains(*c)),
        "ROMAN_SMALL" => chars.iter().all(|c| "ivxlcdm".contains(*c)),
        "LETTER_CAPITAL" => chars.iter().all(|c| c.is_ascii_uppercase()),
        "LETTER_SMALL" => chars.iter().all(|c| c.is_ascii_lowercase()),
        "CIRCLE_DIGIT" => chars.iter().all(|c| ('\u{2460}'..='\u{2473}').contains(c)),
        _ => false,
    }
}

fn number_token_value(chars: &[char], style: &str) -> Option<u64> {
    if !number_token_ok(chars, style) {
        return None;
    }
    match style {
        "DIGIT" => chars.iter().collect::<String>().parse().ok(),
        "CIRCLE_DIGIT" => {
            let c = *chars.first()?;
            if chars.len() != 1 || !('\u{2460}'..='\u{2473}').contains(&c) {
                return None;
            }
            Some(u64::from(c as u32 - 0x2460 + 1))
        }
        "LETTER_CAPITAL" | "LETTER_SMALL" => {
            if chars.len() != 1 {
                return None;
            }
            let c = chars[0].to_ascii_uppercase();
            c.is_ascii_uppercase()
                .then_some(u64::from(c as u32 - u32::from(b'A') + 1))
        }
        "ROMAN_CAPITAL" | "ROMAN_SMALL" => {
            let s: String = chars
                .iter()
                .map(|c| c.to_ascii_uppercase())
                .collect::<String>();
            let mut total = 0u64;
            let mut prev = 0u64;
            for c in s.chars().rev() {
                let v = match c {
                    'I' => 1,
                    'V' => 5,
                    'X' => 10,
                    'L' => 50,
                    'C' => 100,
                    'D' => 500,
                    'M' => 1000,
                    _ => return None,
                };
                if v < prev {
                    total = total.checked_sub(v)?;
                } else {
                    total = total.checked_add(v)?;
                    prev = v;
                }
            }
            Some(total)
        }
        _ => None,
    }
}

/// Match `format` (e.g. `^2)`) against the start of `rendered`, then require
/// the remainder to equal the node text exactly. Each `^N` consumes a token
/// whose alphabet comes from level N's `numFormat`. When an expected counter
/// is supplied for a level, the token's numeric value must equal it; this
/// rejects a plausible-looking but wrong number (e.g. `99)`), not just a
/// wrong alphabet. No substring/suffix search: the whole remaining text must
/// match.
fn auto_number_matches(
    format: &str,
    styles: &BTreeMap<usize, String>,
    expected: &BTreeMap<usize, u64>,
    rendered: &[char],
    node: &[char],
) -> bool {
    let fmt: Vec<char> = format.chars().filter(|c| !c.is_whitespace()).collect();
    fn rec(
        fi: usize,
        ti: usize,
        fmt: &[char],
        styles: &BTreeMap<usize, String>,
        expected: &BTreeMap<usize, u64>,
        rendered: &[char],
        node: &[char],
    ) -> bool {
        if ti > rendered.len() {
            return false;
        }
        if fi == fmt.len() {
            return &rendered[ti..] == node;
        }
        if fmt[fi] == '^' && fi + 1 < fmt.len() && fmt[fi + 1].is_ascii_digit() {
            let level = fmt[fi + 1].to_digit(10).unwrap_or(0) as usize;
            let Some(style) = styles.get(&level) else {
                return false;
            };
            let max = (rendered.len() - ti).min(24);
            for len in 1..=max {
                let token = &rendered[ti..ti + len];
                if !number_token_ok(token, style) {
                    continue;
                }
                if let Some(want) = expected.get(&level) {
                    if number_token_value(token, style) != Some(*want) {
                        continue;
                    }
                }
                if rec(fi + 2, ti + len, fmt, styles, expected, rendered, node) {
                    return true;
                }
            }
            return false;
        }
        ti < rendered.len()
            && rendered[ti] == fmt[fi]
            && rec(fi + 1, ti + 1, fmt, styles, expected, rendered, node)
    }
    rec(0, 0, &fmt, styles, expected, rendered, node)
}

/// R7 replacement: a partial paragraph is accepted only if the render tree's
/// own text for that paragraph equals the node's text exactly, or (for a
/// paragraph whose paragraph properties request automatic numbering) equals a
/// generated number prefix from the document's numbering definition followed
/// by the node text. Anything else keeps `text-prefix-mismatch`.
pub(crate) fn text_matches(
    numbering: &Numbering,
    para_pr: Option<&str>,
    node_text: &str,
    rendered: &str,
) -> bool {
    text_matches_with_counters(numbering, para_pr, &BTreeMap::new(), node_text, rendered)
}

pub(crate) fn text_matches_with_counters(
    numbering: &Numbering,
    para_pr: Option<&str>,
    expected: &BTreeMap<usize, u64>,
    node_text: &str,
    rendered: &str,
) -> bool {
    let node = squash(node_text);
    let rendered = squash(rendered);
    if rendered == node {
        return true;
    }
    let Some(pr) = para_pr else {
        return false;
    };
    let Some(heading) = numbering.para.get(pr) else {
        return false;
    };
    if heading.kind.as_str() != "NUMBER" {
        return false;
    }
    let Some(def) = numbering.defs.get(&heading.id_ref) else {
        return false;
    };
    let Some(head) = def.heads.get(&(heading.level + 1)) else {
        return false;
    };
    let styles: BTreeMap<usize, String> = def
        .heads
        .iter()
        .map(|(k, v)| (*k, v.num_format.clone()))
        .collect();
    auto_number_matches(&head.format, &styles, expected, &rendered, &node)
}

/// Expected generated-number counters at each top-level paragraph, derived
/// from the document header's `start` values and document order. HWP resets
/// deeper levels when a higher level advances; counters for each numbering
/// resource are independent. This is used only to check a generated prefix;
/// ordinary paragraphs still need exact text equality.
pub(crate) fn expected_number_counters(doc: &Document) -> HashMap<String, BTreeMap<usize, u64>> {
    let numbering = parse_numbering(doc);
    let mut states: HashMap<String, BTreeMap<usize, u64>> = HashMap::new();
    let mut out = HashMap::new();
    let sections: HashSet<&str> = doc
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Section)
        .map(|n| n.id.as_str())
        .collect();
    for n in &doc.nodes {
        if n.kind != Kind::Paragraph || !n.parent.as_deref().is_some_and(|p| sections.contains(p)) {
            continue;
        }
        let Some(pr) = doc
            .xml
            .get(&n.entry)
            .and_then(|x| x.el(n.el).attr_value("paraPrIDRef"))
        else {
            continue;
        };
        let Some(heading) = numbering.para.get(pr) else {
            continue;
        };
        if heading.kind != "NUMBER" {
            continue;
        }
        let Some(def) = numbering.defs.get(&heading.id_ref) else {
            continue;
        };
        let level = heading.level + 1;
        let state = states.entry(heading.id_ref.clone()).or_insert_with(|| {
            def.heads
                .iter()
                .map(|(k, v)| (*k, v.start))
                .collect::<BTreeMap<_, _>>()
        });
        if let Some(current) = state.get(&level).copied() {
            out.insert(n.id.clone(), state.clone());
            state.insert(level, current.saturating_add(1));
            let deeper: Vec<usize> = state.keys().copied().filter(|k| *k > level).collect();
            for k in deeper {
                if let Some(start) = def.heads.get(&k).map(|h| h.start) {
                    state.insert(k, start);
                }
            }
        }
    }
    out
}

// ───────────────────────── the join ─────────────────────────

fn all_unavailable(doc: &Document, page_count: usize, reason: &str) -> PageInfo {
    let mut nodes = BTreeMap::new();
    for n in &doc.nodes {
        if n.kind != Kind::Section {
            nodes.insert(n.id.clone(), PageStatus::unavailable(reason));
        }
    }
    let unavailable = nodes.len();
    PageInfo {
        source: SOURCE,
        page_count,
        sections: doc
            .info
            .sections
            .iter()
            .enumerate()
            .map(|(index, entry)| SectionStatus {
                index,
                entry: entry.clone(),
                available: false,
                reason: Some(reason.to_string()),
            })
            .collect(),
        nodes,
        counts: PageCounts {
            unavailable,
            ..Default::default()
        },
        evidence: RenderEvidence::default(),
        node_evidence: BTreeMap::new(),
    }
}

/// Join rhwp's per-page render trees and `dump-pages --json` output to the
/// document's nodes. `render_trees[i]` is page `i` (0-based) of the render
/// tree output; `dump` is the parsed `dump-pages --json` document.
pub fn join_pages(doc: &Document, render_trees: &[Value], dump: &Value) -> PageInfo {
    let page_count = render_trees.len();
    let Some(dump_pages) = dump.get("pages").and_then(Value::as_array) else {
        return all_unavailable(doc, page_count, "dump-pages-malformed");
    };
    if dump_pages.len() != page_count {
        return all_unavailable(doc, page_count, "page-count-mismatch");
    }
    let (dp_para, dp_obj, page_sections) = parse_dump(dump_pages);
    if page_sections.iter().any(|&s| s >= doc.info.sections.len()) {
        return all_unavailable(doc, page_count, "section-out-of-range");
    }

    // Our side.
    let mut recs: Vec<Rec> = Vec::new();
    let mut section_bad: BTreeMap<usize, String> = BTreeMap::new();
    for (si, entry) in doc.info.sections.iter().enumerate() {
        let Some(xml) = doc.xml.get(entry) else {
            section_bad.insert(si, "section-missing".into());
            continue;
        };
        let xml: &XmlDoc = xml;
        if has_self_closing_p(xml) {
            section_bad.insert(si, "skipped-element".into());
        }
        let root = xml.root();
        let mut w = Walker {
            d: xml,
            si,
            recs: &mut recs,
        };
        let mut pi = 0usize;
        for &ch in children(xml, root).to_vec().iter() {
            if local(xml, ch) == "p" {
                w.do_para(ch, Some(vec![Seg::S(si), Seg::P(pi)]), None);
                pi += 1;
            }
        }
    }

    // rhwp side.
    let mut items: Vec<RItem> = Vec::new();
    let mut evidence = RenderEvidence::default();
    for (i, tree) in render_trees.iter().enumerate() {
        walk_render(tree, None, i, page_sections[i], &mut items, &mut evidence);
    }
    let numbering = parse_numbering(doc);

    let mut ours_by_addr: HashMap<Addr, Vec<usize>> = HashMap::new();
    for (i, r) in recs.iter().enumerate() {
        if let Some(a) = join_addr(r) {
            ours_by_addr.entry(a).or_default().push(i);
        }
    }
    // Some(Ok(i)): unique; Some(Err(())): several of ours share the address; None: none.
    let rec_of_kind = |a: &Addr, k: RK| -> Option<Result<usize, ()>> {
        let v = ours_by_addr.get(a)?;
        let m: Vec<usize> = v.iter().copied().filter(|&i| recs[i].kind == k).collect();
        match m.len() {
            0 => None,
            1 => Some(Ok(m[0])),
            _ => Some(Err(())),
        }
    };
    let sec_of = |a: &Addr| match a.first() {
        Some(Seg::S(s)) => *s,
        _ => usize::MAX,
    };
    let mut mark_bad = |si: usize, why: &str| {
        if si < doc.info.sections.len() {
            section_bad.entry(si).or_insert_with(|| why.to_string());
        }
    };

    // Pre-checks (spec §7): table dimensions, orphan addresses, object kinds, text prefixes.
    for it in &items {
        let Some(a) = &it.addr else { continue };
        let k = match it.kind {
            "tbl" => RK::Tbl,
            "tc" => RK::Tc,
            "pic" => RK::Pic,
            "p" => RK::P,
            _ => continue,
        };
        match rec_of_kind(a, k) {
            None => {
                // A paragraph line whose paragraph we cannot find, or any orphan address.
                mark_bad(sec_of(a), "orphan-address");
            }
            Some(Err(())) => {}
            Some(Ok(i)) if k == RK::Tbl => {
                let r = &recs[i];
                if it.rows.map(|v| v as i64) != Some(r.rows)
                    || it.cols.map(|v| v as i64) != Some(r.cols)
                {
                    mark_bad(r.si, "table-dimension-mismatch");
                }
            }
            Some(Ok(_)) => {}
        }
    }
    for o in &dp_obj {
        let want = match (o.kind.as_str(), o.ctype.as_deref()) {
            (_, Some("picture")) => Some(RK::Pic),
            (_, Some("equation")) => Some(RK::Eq),
            ("table" | "partialTable", _) => Some(RK::Tbl),
            _ => None,
        };
        let ok = match want {
            Some(k) => rec_of_kind(&o.addr, k).is_some(),
            None => ours_by_addr
                .get(&o.addr)
                .is_some_and(|v| v.iter().any(|&i| recs[i].kind != RK::Ctl)),
        };
        if !ok {
            mark_bad(sec_of(&o.addr), "object-kind-mismatch");
        }
    }
    for p in &dp_para {
        let Some(Ok(i)) = rec_of_kind(&p.addr, RK::P) else {
            mark_bad(sec_of(&p.addr), "orphan-address");
            continue;
        };
        if p.partial {
            // R7 replacement: a partial paragraph has no textPreview, so the
            // prefix rule cannot apply. It is accepted only when the render
            // tree's own TextRun text for the whole paragraph equals the node
            // text (or a source-supported generated number prefix + node text)
            // AND the render pages equal the dump pages. Anything else keeps
            // the section fail-closed with `text-prefix-mismatch`.
            let pi = match p.addr.get(1) {
                Some(Seg::P(pi)) => *pi as u64,
                _ => {
                    mark_bad(recs[i].si, "text-prefix-mismatch");
                    continue;
                }
            };
            let key = (recs[i].si, pi);
            let rendered = evidence
                .paragraphs
                .get(&key)
                .map(|e| e.text.as_str())
                .unwrap_or("");
            if !text_matches(
                &numbering,
                recs[i].para_pr.as_deref(),
                &recs[i].text,
                rendered,
            ) {
                mark_bad(recs[i].si, "text-prefix-mismatch");
            }
            continue;
        }
        let ours = squash(&recs[i].text);
        let theirs = p.preview.as_deref().map(squash).unwrap_or_default();
        let n = ours.len().min(theirs.len()).min(8);
        if (!ours.is_empty() && theirs.is_empty()) || ours[..n] != theirs[..n] {
            mark_bad(recs[i].si, "text-prefix-mismatch");
        }
    }

    // Pages by address: render-only and dump-only stay separate. `PageInfo`
    // keeps the historical union for `page_info`; `node_evidence` is what the
    // layout map uses to require two-sided agreement.
    let mut render_pages: HashMap<(&'static str, Addr), BTreeSet<usize>> = HashMap::new();
    for it in &items {
        if let Some(a) = &it.addr {
            render_pages
                .entry((it.kind, a.clone()))
                .or_default()
                .insert(it.page);
        }
    }
    let mut dump_para_pages: HashMap<Addr, BTreeSet<usize>> = HashMap::new();
    for p in &dp_para {
        dump_para_pages
            .entry(p.addr.clone())
            .or_default()
            .insert(p.page);
    }
    let mut dump_obj_pages: HashMap<Addr, BTreeSet<usize>> = HashMap::new();
    for o in &dp_obj {
        dump_obj_pages
            .entry(o.addr.clone())
            .or_default()
            .insert(o.page);
    }
    let mut host_pages: HashMap<Addr, BTreeSet<usize>> = HashMap::new();
    for it in &items {
        if let Some(a) = &it.addr {
            if a.len() >= 3 && matches!(it.kind, "tbl" | "pic") {
                host_pages
                    .entry(a[..2].to_vec())
                    .or_default()
                    .extend([it.page]);
            }
        }
    }
    for (a, pgs) in &dump_obj_pages {
        if a.len() >= 3 {
            host_pages
                .entry(a[..2].to_vec())
                .or_default()
                .extend(pgs.iter().copied());
        }
    }

    // Resolve our nodes.
    let mut by_el: HashMap<(usize, usize), usize> = HashMap::new();
    for (i, r) in recs.iter().enumerate() {
        if matches!(
            r.kind,
            RK::P | RK::Tbl | RK::Tc | RK::Pic | RK::Eq | RK::Shape
        ) {
            by_el.entry((r.si, r.el)).or_insert(i);
        }
    }
    let mut nodes = BTreeMap::new();
    let mut counts = PageCounts::default();
    let mut node_evidence: BTreeMap<String, NodeEvidence> = BTreeMap::new();
    for n in &doc.nodes {
        if n.kind == Kind::Section {
            continue;
        }
        let mut nev = NodeEvidence::default();
        // Evidence is gathered even when the section-level R7 gate is closed:
        // `page_info` still publishes `Unavailable` (legacy semantics), while
        // the strict layout map uses these per-node sets to refuse only the
        // node whose own proof failed.
        let status = (|| {
            if !matches!(
                n.kind,
                Kind::Paragraph | Kind::Table | Kind::Cell | Kind::Picture
            ) {
                return PageStatus::unavailable("unsupported-kind");
            }
            let Some(&ri) = by_el.get(&(n.section, n.el)) else {
                return PageStatus::unavailable("no-rhwp-address");
            };
            let r = &recs[ri];
            let Some(ja) = join_addr(r) else {
                return PageStatus::unavailable(
                    r.reason.clone().unwrap_or_else(|| "no-rhwp-address".into()),
                );
            };
            if r.kind == RK::P && ja.len() != 2 {
                return PageStatus::unavailable("nested-paragraph");
            }
            if ours_by_addr.get(&ja).is_some_and(|v| v.len() > 1) {
                return PageStatus::unavailable("duplicate-address");
            }
            let key = match r.kind {
                RK::P => "p",
                RK::Tbl => "tbl",
                RK::Tc => "tc",
                RK::Pic => "pic",
                _ => return PageStatus::unavailable("unsupported-kind"),
            };
            let mut pgs: BTreeSet<usize> = BTreeSet::new();
            if let Some(s) = render_pages.get(&(key, ja.clone())) {
                nev.render_pages = s.clone();
                pgs.extend(s);
            }
            if r.kind == RK::P {
                if let Some(d) = dump_para_pages.get(&ja) {
                    nev.dump_pages = d.clone();
                    pgs.extend(d);
                }
                if let Some(h) = host_pages.get(&ja) {
                    nev.host_pages = h.clone();
                }
                if let Some(Seg::P(pi)) = ja.get(1) {
                    if let Some(p) = evidence.paragraphs.get(&(n.section, *pi as u64)) {
                        nev.host_pages.extend(p.host_pages.iter().copied());
                    }
                }
                if pgs.is_empty() {
                    pgs.extend(nev.host_pages.iter().copied());
                }
            } else if let Some(d) = dump_obj_pages.get(&ja) {
                nev.dump_pages = d.clone();
                pgs.extend(d);
            }
            if pgs.is_empty() {
                return PageStatus::unavailable("not-on-any-page");
            }
            PageStatus::pages(pgs.into_iter().map(|p| p as u32 + 1).collect())
        })();
        let status = if let Some(why) = section_bad.get(&n.section) {
            PageStatus::unavailable(why.clone())
        } else {
            status
        };
        node_evidence.insert(n.id.clone(), nev);
        match (&status, n.kind) {
            (PageStatus::Pages { .. }, Kind::Paragraph) => counts.paragraphs += 1,
            (PageStatus::Pages { .. }, Kind::Table) => counts.tables += 1,
            (PageStatus::Pages { .. }, Kind::Cell) => counts.cells += 1,
            (PageStatus::Pages { .. }, Kind::Picture) => counts.pictures += 1,
            _ => counts.unavailable += 1,
        }
        nodes.insert(n.id.clone(), status);
    }

    PageInfo {
        source: SOURCE,
        page_count,
        sections: doc
            .info
            .sections
            .iter()
            .enumerate()
            .map(|(index, entry)| SectionStatus {
                index,
                entry: entry.clone(),
                available: !section_bad.contains_key(&index),
                reason: section_bad.get(&index).cloned(),
            })
            .collect(),
        nodes,
        counts,
        evidence,
        node_evidence,
    }
}

#[cfg(test)]
mod text_proof_tests {
    use super::*;

    fn numbering() -> Numbering {
        let mut n = Numbering::default();
        n.para.insert(
            "198".into(),
            Heading {
                kind: "NUMBER".into(),
                id_ref: "13".into(),
                level: 1,
            },
        );
        let mut def = NumberingDef::default();
        def.heads.insert(
            1,
            NumberingHead {
                format: "^1.".into(),
                num_format: "DIGIT".into(),
                start: 1,
            },
        );
        def.heads.insert(
            2,
            NumberingHead {
                format: "^2)".into(),
                num_format: "DIGIT".into(),
                start: 1,
            },
        );
        n.defs.insert("13".into(), def);
        n
    }

    fn inline_tree(child: Value) -> Value {
        serde_json::json!({
            "type": "Page",
            "children": [{
                "type": "Body",
                "children": [{
                    "type": "Column",
                    "children": [{
                        "type": "TextLine", "pi": 0,
                        "children": [
                            {"type": "TextRun", "pi": 0, "text": "본문"},
                            child
                        ]
                    }]
                }]
            }]
        })
    }

    #[test]
    fn inline_picture_under_textline_keeps_its_object_evidence() {
        let tree = inline_tree(serde_json::json!({
            "type": "Image", "pi": 0, "ci": 1
        }));
        let mut items = Vec::new();
        let mut evidence = RenderEvidence::default();
        walk_render(&tree, None, 0, 0, &mut items, &mut evidence);
        assert_eq!(evidence.objects.get(&(0, 0, 1)), Some(&BTreeSet::from([0])));
        assert_eq!(
            evidence.paragraphs.get(&(0, 0)).unwrap().host_pages,
            BTreeSet::from([0])
        );
        assert!(items
            .iter()
            .any(|i| i.kind == "pic" && i.addr.as_ref().is_some_and(|a| a.len() == 3)));
    }

    #[test]
    fn floating_group_child_is_not_promoted_to_a_top_level_object() {
        let tree = inline_tree(serde_json::json!({
            "type": "Group", "pi": 0,
            "children": [{"type": "Image", "pi": 0, "ci": 2}]
        }));
        let mut items = Vec::new();
        let mut evidence = RenderEvidence::default();
        walk_render(&tree, None, 0, 0, &mut items, &mut evidence);
        assert!(
            !evidence.objects.contains_key(&(0, 0, 2)),
            "nested floating child must stay in-container, not become a top-level picture"
        );
    }

    #[test]
    fn generated_prefix_must_come_from_the_documents_numbering_definition() {
        let n = numbering();
        assert!(text_matches(&n, Some("198"), "교과별 AI", "2)교과별 AI"));
        assert!(text_matches(&n, Some("198"), "교과별 AI", "2) 교과별 AI"));
        // Suffix/substring matches are never accepted.
        assert!(!text_matches(&n, Some("198"), "교과별 AI", "교과별 AI 2)"));
        // A paragraph without NUMBER numbering is not allowed to claim a prefix.
        assert!(!text_matches(&n, Some("999"), "교과별 AI", "2)교과별 AI"));
        // Unknown format/numFormat fails closed.
        assert!(!text_matches(&n, Some("198"), "교과별 AI", "②교과별 AI"));
        // Wrong level: level 1 selects `^2)`, not the `^1.` format.
        let mut wrong_level = n.clone();
        wrong_level.para.get_mut("198").unwrap().level = 0;
        assert!(!text_matches(
            &wrong_level,
            Some("198"),
            "교과별 AI",
            "2)교과별 AI"
        ));
        // Wrong numFormat alphabet.
        let mut wrong_format = n.clone();
        wrong_format
            .defs
            .get_mut("13")
            .unwrap()
            .heads
            .get_mut(&2)
            .unwrap()
            .num_format = "ROMAN_CAPITAL".into();
        assert!(!text_matches(
            &wrong_format,
            Some("198"),
            "교과별 AI",
            "2)교과별 AI"
        ));
        // Wrong counter: a valid DIGIT token with the wrong value is rejected
        // when the document-derived expected counter is supplied.
        let counters = BTreeMap::from([(2usize, 2u64)]);
        assert!(text_matches_with_counters(
            &n,
            Some("198"),
            &counters,
            "교과별 AI",
            "2)교과별 AI"
        ));
        assert!(!text_matches_with_counters(
            &n,
            Some("198"),
            &counters,
            "교과별 AI",
            "3)교과별 AI"
        ));
        assert!(!text_matches_with_counters(
            &n,
            Some("198"),
            &counters,
            "교과별 AI",
            "99)교과별 AI"
        ));
        // Missing / duplicated prefix is not a prefix.
        assert!(!text_matches(&n, Some("198"), "교과별 AI", "2교과별 AI"));
        assert!(!text_matches(&n, Some("198"), "교과별 AI", "2)2)교과별 AI"));
    }
}
