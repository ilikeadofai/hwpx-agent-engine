//! Reading `hh:paraPr` values: margins, line spacing and pagination flags.
//!
//! `hh:margin` stands either directly under `hh:paraPr` or twice inside one
//! `hp:switch`. In every Hancom file of `tests/fixtures/corpus` the
//! `HwpUnitChar` case holds exactly half of the `hp:default` value, for all
//! five fields and for non-percent line spacing alike. The public unit is the
//! `hp:default`/plain value. A shape that does not show this relation has no
//! known scale: it reads as `None` and is refused for writing, never guessed.
use crate::{is_hp, Document, Node};
use hae_package::{NS_HC, NS_HH};
use hae_xml::XmlDoc;
use schemars::JsonSchema;
use serde::Serialize;

const UNIT_CHAR: &str = "http://www.hancom.co.kr/hwpml/2016/HwpUnitChar";

/// `hc:*` children of `hh:margin`.
pub const MARGIN_CHILDREN: [&str; 5] = ["left", "right", "intent", "prev", "next"];

/// The scale of one branch relative to the public unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scale {
    Full,
    Half,
}

/// One `hh:margin` element and whether it stores half of the public value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarginSite {
    pub el: usize,
    pub halved: bool,
}

/// Where `el` stands: directly in `pp`, or in a branch of a switch in `pp`.
fn scale_of(doc: &XmlDoc, pp: usize, el: usize) -> Option<(Option<usize>, Scale)> {
    let parent = doc.el(el).parent?;
    if parent == pp {
        return Some((None, Scale::Full));
    }
    let branch = doc.el(parent);
    let switch = branch.parent?;
    let s = doc.el(switch);
    if !is_hp(branch.ns.as_deref())
        || !is_hp(s.ns.as_deref())
        || s.local != "switch"
        || s.parent != Some(pp)
    {
        return None;
    }
    let scale = match branch.local.as_str() {
        "default" => Scale::Full,
        "case"
            if branch
                .attrs
                .iter()
                .any(|a| a.local == "required-namespace" && a.value == UNIT_CHAR) =>
        {
            Scale::Half
        }
        _ => return None,
    };
    Some((Some(switch), scale))
}

/// The elements `local` of one paraPr, ordered full scale first. `None` unless
/// there is exactly one plain element, or exactly one per branch of one switch.
fn sites(doc: &XmlDoc, pp: usize, local: &str) -> Option<Vec<MarginSite>> {
    let mut full = None;
    let mut half = None;
    for el in doc.descendants(pp).filter(|&i| doc.el(i).is(NS_HH, local)) {
        let (switch, scale) = scale_of(doc, pp, el)?;
        let slot = if scale == Scale::Half {
            &mut half
        } else {
            &mut full
        };
        if slot.replace((switch, el)).is_some() {
            return None;
        }
    }
    let site = |el, halved| MarginSite { el, halved };
    match (full, half) {
        (Some((None, el)), None) => Some(vec![site(el, false)]),
        (Some((Some(a), f)), Some((Some(b), h))) if a == b => {
            Some(vec![site(f, false), site(h, true)])
        }
        _ => None,
    }
}

/// The single `hc:<name>` child of a margin, with its unit and value parsed.
fn child(doc: &XmlDoc, margin: usize, name: &str) -> Option<usize> {
    let mut found = doc
        .el(margin)
        .children
        .iter()
        .copied()
        .filter(|&c| doc.el(c).is(NS_HC, name));
    found.next().filter(|_| found.next().is_none())
}

/// `CHAR` only records that Hancom's dialog showed the value in characters; the
/// stored number is on the same scale as `HWPUNIT`.
fn known_unit(doc: &XmlDoc, el: usize) -> bool {
    matches!(doc.el(el).attr_value("unit"), Some("HWPUNIT" | "CHAR"))
}

fn number(doc: &XmlDoc, el: usize) -> Option<i64> {
    doc.el(el).attr_value("value")?.parse().ok()
}

/// The margins of `pp` when their structure is known; otherwise `None`. A child
/// repeated in a switch cannot be paired. The branch fixes the scale, so the
/// current numbers need not agree for a new value to be written to both.
pub fn margin_sites(doc: &XmlDoc, pp: usize) -> Option<Vec<MarginSite>> {
    let sites = sites(doc, pp, "margin")?;
    if let [full, half] = sites[..] {
        for name in MARGIN_CHILDREN {
            let repeated = |m: usize| {
                let named = |&&c: &&usize| doc.el(c).is(NS_HC, name);
                doc.el(m).children.iter().filter(named).count() > 1
            };
            if repeated(full.el) || repeated(half.el) {
                return None;
            }
            match (child(doc, full.el, name), child(doc, half.el, name)) {
                (None, None) => {}
                (Some(_), Some(_)) => {}
                _ => return None,
            }
        }
    }
    Some(sites)
}

/// The `hc:<name>` element of one margin, when it can be read and
/// rewritten.
pub fn margin_value(doc: &XmlDoc, margin: usize, name: &str) -> Option<usize> {
    child(doc, margin, name).filter(|&c| known_unit(doc, c) && number(doc, c).is_some())
}

/// Line spacing in the vocabulary of `paragraph.format`. `value` is a percent,
/// or the public HWPUNIT value for the other kinds.
#[derive(Debug, Clone, Serialize, PartialEq, JsonSchema)]
pub struct LineSpacingInfo {
    pub kind: String,
    pub value: i64,
}

/// Current values of a paragraph's shape, named like the `paragraph.format`
/// fields. `null` means absent, ambiguous or of unknown unit.
#[derive(Debug, Clone, Default, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ParagraphFormatInfo {
    pub line_spacing: Option<LineSpacingInfo>,
    pub margin_left: Option<i64>,
    pub margin_right: Option<i64>,
    pub indent: Option<i64>,
    pub spacing_before: Option<i64>,
    pub spacing_after: Option<i64>,
    pub keep_with_next: Option<bool>,
    pub keep_lines: Option<bool>,
    pub widow_orphan: Option<bool>,
    pub page_break_before: Option<bool>,
}

fn line_spacing(doc: &XmlDoc, pp: usize) -> Option<LineSpacingInfo> {
    let sites = sites(doc, pp, "lineSpacing")?;
    let kind = doc.el(sites[0].el).attr_value("type")?;
    let value = number(doc, sites[0].el)?;
    if let Some(half) = sites.get(1) {
        let other = number(doc, half.el)?;
        let expected = if kind == "PERCENT" {
            other
        } else {
            other.checked_mul(2)?
        };
        if doc.el(half.el).attr_value("type") != Some(kind) || value != expected {
            return None;
        }
    }
    let kind = match kind {
        "PERCENT" => "percent",
        "FIXED" => "fixed",
        "BETWEEN_LINES" => "betweenLines",
        "AT_LEAST" => "atLeast",
        _ => return None,
    };
    if kind != "percent"
        && !sites
            .iter()
            .all(|s| doc.el(s.el).attr_value("unit") == Some("HWPUNIT"))
    {
        return None;
    }
    Some(LineSpacingInfo {
        kind: kind.into(),
        value,
    })
}

fn flag(doc: &XmlDoc, pp: usize, name: &str) -> Option<bool> {
    let mut all = doc
        .descendants(pp)
        .filter(|&i| doc.el(i).is(NS_HH, "breakSetting"))
        .map(|i| match doc.el(i).attr_value(name) {
            Some("1" | "true") => Some(true),
            Some("0" | "false") => Some(false),
            _ => None,
        });
    let first = all.next()??;
    all.all(|v| v == Some(first)).then_some(first)
}

impl Document {
    /// Read-only view of the paragraph shape `n` refers to. `None` when the
    /// shape itself cannot be found.
    pub fn paragraph_format(&self, n: &Node) -> Option<ParagraphFormatInfo> {
        let id = self.doc_of(n).el(n.el).attr_value("paraPrIDRef")?;
        let doc = self.header()?;
        let (pp, _) = doc
            .iter()
            .find(|(_, e)| e.is(NS_HH, "paraPr") && e.attr_value("id") == Some(id))?;
        let margins = margin_sites(doc, pp);
        let margin = |name: &str| {
            let sites = margins.as_ref()?;
            let value = |i: usize| number(doc, margin_value(doc, sites[i].el, name)?);
            let full = value(0)?;
            // Hancom rounds the half of an odd value. Branches that disagree by
            // more have no single current value; they can still be rewritten.
            (sites.len() == 1 || (full - value(1)?.checked_mul(2)?).abs() <= 1).then_some(full)
        };
        Some(ParagraphFormatInfo {
            line_spacing: line_spacing(doc, pp),
            margin_left: margin("left"),
            margin_right: margin("right"),
            indent: margin("intent"),
            spacing_before: margin("prev"),
            spacing_after: margin("next"),
            keep_with_next: flag(doc, pp, "keepWithNext"),
            keep_lines: flag(doc, pp, "keepLines"),
            widow_orphan: flag(doc, pp, "widowOrphan"),
            page_break_before: flag(doc, pp, "pageBreakBefore"),
        })
    }
}
