//! Permitted byte deltas to paragraph property definitions.
//!
//! Pagination flags are derived here, from the request alone, exactly like the
//! alignment/line-spacing spans: each requested flag overwrites only the value
//! span of the same-named `hh:breakSetting` attribute. No editor type, editor
//! splice plan or shared serializer is used. Missing source structure fails
//! closed rather than being synthesized.
use crate::{
    attr, change, fail, hp, parse, patched, unsupported, Alignment, LineSpacing, ParagraphMargins,
    Splice,
};
use hae_diag::{Limits, Result};
use hae_package::{PackageInfo, PackageState, NS_HC, NS_HH};
use hae_xml::{escape_attr, XmlDoc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Flat optional pagination flags for `paragraph.format`, owned by this module
/// and independent of the editor's request type.
///
/// Each `Some` value targets the same-named `hh:breakSetting` attribute inside
/// the target paragraph's `hh:paraPr`, serialized as `1`/`0`. `None` leaves the
/// original bytes untouched. Serialized flat and camelCase so the parent can
/// map the request fields `keepWithNext`/`keepLines`/`widowOrphan`/
/// `pageBreakBefore` onto it; it does not share the editor's serialize path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pagination {
    pub keep_with_next: Option<bool>,
    pub keep_lines: Option<bool>,
    pub widow_orphan: Option<bool>,
    pub page_break_before: Option<bool>,
}
impl Pagination {
    /// `(hh:breakSetting attribute, requested value)` pairs in a stable order.
    fn flags(&self) -> [(&'static str, Option<bool>); 4] {
        [
            ("keepWithNext", self.keep_with_next),
            ("keepLines", self.keep_lines),
            ("widowOrphan", self.widow_orphan),
            ("pageBreakBefore", self.page_break_before),
        ]
    }
    /// True when no flag is requested, so it adds nothing to the request.
    pub(crate) fn is_empty(&self) -> bool {
        self.flags().iter().all(|(_, value)| value.is_none())
    }
}

/// The definition changes one request asks for.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Wanted {
    pub alignment: Option<Alignment>,
    pub line_spacing: Option<LineSpacing>,
    pub pagination: Pagination,
    pub margins: ParagraphMargins,
}

const UNIT_CHAR: &str = "http://www.hancom.co.kr/hwpml/2016/HwpUnitChar";
const MARGIN_LIMIT: i64 = 200_000;

/// Integer HWPUNIT value of the only `hc:<name>` in `margin`: `Ok(None)` when
/// the child is absent or uses another unit, an error when it is repeated or
/// not a number.
fn hwpunit(doc: &XmlDoc, margin: usize, name: &str) -> Result<Option<(Splice, i64)>> {
    let mut hit = None;
    for &c in &doc.el(margin).children {
        if !doc.el(c).is(NS_HC, name) {
            continue;
        }
        if hit.is_some() {
            return Err(unsupported("repeated margin value"));
        }
        hit = Some(c);
    }
    let Some(c) = hit else { return Ok(None) };
    if doc.el(c).attr_value("unit") != Some("HWPUNIT") {
        return Ok(None);
    }
    let a = attr(doc, c, "value")?;
    let n = a
        .value
        .parse()
        .map_err(|_| unsupported("non-numeric margin value"))?;
    Ok(Some(((a.value_span.clone(), Vec::new()), n)))
}

/// Expected margin splices. The two branches of a switch are paired first, so
/// the `HwpUnitChar` value is derived as half of the request only when the
/// source itself shows that ratio in every field.
fn margin_cuts(doc: &XmlDoc, p: usize, margins: ParagraphMargins) -> Result<Vec<Splice>> {
    if margins.is_empty() {
        return Ok(Vec::new());
    }
    let found: Vec<usize> = doc
        .descendants(p)
        .filter(|&i| doc.el(i).is(NS_HH, "margin"))
        .collect();
    let parent = |i: usize| doc.el(i).parent.unwrap_or(p);
    let (whole, half) = match found[..] {
        [m] if parent(m) == p => (m, None),
        [a, b] => {
            let is_default = |m: usize| hp(doc.el(parent(m)), "default");
            let (d, c) = if is_default(a) { (a, b) } else { (b, a) };
            let case = doc.el(parent(c));
            let switch = parent(parent(d));
            if !is_default(d)
                || !hp(case, "case")
                || parent(parent(c)) != switch
                || !hp(doc.el(switch), "switch")
                || parent(switch) != p
                || !case
                    .attrs
                    .iter()
                    .any(|a| a.local == "required-namespace" && a.value == UNIT_CHAR)
            {
                return Err(unsupported("margin branches have no known unit"));
            }
            (d, Some(c))
        }
        _ => return Err(unsupported("ambiguous paragraph margins")),
    };
    let mut cuts = Vec::new();
    for (name, request, low) in [
        ("intent", margins.indent, -MARGIN_LIMIT),
        ("left", margins.margin_left, 0),
        ("right", margins.margin_right, 0),
        ("prev", margins.spacing_before, 0),
        ("next", margins.spacing_after, 0),
    ] {
        if request.is_some_and(|v| v < low || v > MARGIN_LIMIT) {
            return Err(fail("margin outside the supported range"));
        }
        let halved = match half {
            None => None,
            Some(c) => {
                let present = |m: usize| {
                    doc.el(m)
                        .children
                        .iter()
                        .any(|&k| doc.el(k).is(NS_HC, name))
                };
                if present(c) != present(whole) {
                    return Err(unsupported("margin branches hold different fields"));
                }
                Some(hwpunit(doc, c, name)?)
            }
        };
        let full = if half.is_some() || request.is_some() {
            hwpunit(doc, whole, name)?
        } else {
            None
        };
        if let Some(halved) = &halved {
            let consistent = match (&full, halved) {
                (Some((_, f)), Some((_, h))) => h.checked_add(*h) == Some(*f),
                (None, None) => true,
                _ => false,
            };
            if !consistent {
                return Err(unsupported("margin branches are not in the 1:2 ratio"));
            }
        }
        let Some(v) = request else { continue };
        let ((span, _), _) = full.ok_or_else(|| unsupported("margin lacks requested field"))?;
        cuts.push((span, v.to_string().into_bytes()));
        if let Some(branch) = halved {
            let ((span, _), _) =
                branch.ok_or_else(|| unsupported("margin lacks requested field"))?;
            if v.rem_euclid(2) != 0 {
                return Err(fail("odd margin has no exact half"));
            }
            cuts.push((span, (v / 2).to_string().into_bytes()));
        }
    }
    Ok(cuts)
}

fn definition(doc: &XmlDoc, p: usize, id: &str, wanted: Wanted) -> Result<Vec<u8>> {
    let Wanted {
        alignment,
        line_spacing,
        pagination,
        margins,
    } = wanted;
    let mut cuts = vec![(
        attr(doc, p, "id")?.value_span.clone(),
        escape_attr(id).into_bytes(),
    )];
    let mut align_count = 0;
    let mut line_count = 0;
    let mut break_count = 0;
    let flags = pagination.flags();
    for i in doc.descendants(p) {
        let e = doc.el(i);
        if e.is(NS_HH, "align") {
            if let Some(a) = alignment {
                cuts.push((
                    attr(doc, i, "horizontal")?.value_span.clone(),
                    a.value().as_bytes().to_vec(),
                ));
                align_count += 1;
            }
        }
        if e.is(NS_HH, "lineSpacing") {
            if let Some(l) = line_spacing {
                cuts.push((
                    attr(doc, i, "type")?.value_span.clone(),
                    b"PERCENT".to_vec(),
                ));
                cuts.push((
                    attr(doc, i, "value")?.value_span.clone(),
                    l.value.to_string().into_bytes(),
                ));
                line_count += 1;
            }
        }
        if e.is(NS_HH, "breakSetting") {
            let mut touched = false;
            for (name, value) in flags {
                if let Some(value) = value {
                    cuts.push((
                        attr(doc, i, name)?.value_span.clone(),
                        if value { b"1".to_vec() } else { b"0".to_vec() },
                    ));
                    touched = true;
                }
            }
            if touched {
                break_count += 1;
            }
        }
    }
    if alignment.is_some() && align_count == 0
        || line_spacing.is_some() && line_count == 0
        || !pagination.is_empty() && break_count == 0
    {
        return Err(unsupported("style lacks requested fields"));
    }
    cuts.extend(margin_cuts(doc, p, margins)?);
    let base = doc.el(p).outer();
    let relative: Vec<Splice> = cuts
        .into_iter()
        .map(|(r, b)| (r.start - base.start..r.end - base.start, b))
        .collect();
    patched(doc.raw(base), relative)
}
fn without_id(doc: &XmlDoc, p: usize) -> Result<Vec<u8>> {
    let base = doc.el(p).outer();
    let span = attr(doc, p, "id")?.value_span.clone();
    patched(
        doc.raw(base.clone()),
        vec![(span.start - base.start..span.end - base.start, Vec::new())],
    )
}

pub(crate) fn check(
    state: &mut PackageState,
    info: &PackageInfo,
    entry: &str,
    section: &XmlDoc,
    p: usize,
    wanted: Wanted,
    limits: &Limits,
) -> Result<bool> {
    let line_spacing = wanted.line_spacing;
    if wanted.alignment.is_none()
        && line_spacing.is_none()
        && wanted.pagination.is_empty()
        && wanted.margins.is_empty()
    {
        return Err(fail("empty format request"));
    }
    if line_spacing.is_some_and(|l| !(1..=1000).contains(&l.value)) {
        return Err(fail("line spacing outside 1..1000 percent"));
    }
    let pref = attr(section, p, "paraPrIDRef")?;
    let id = shape_id(state, info, &pref.value, wanted, limits)?;
    if id == pref.value {
        return Ok(false);
    }
    change(
        state,
        entry,
        section,
        vec![(pref.value_span.clone(), escape_attr(&id).into_bytes())],
    )?;
    Ok(true)
}

/// Whether paragraph definition `id` starts its paragraph on a new page.
fn starts_page(header: &XmlDoc, id: &str) -> bool {
    header
        .iter()
        .filter(|(_, e)| e.is(NS_HH, "paraPr") && e.attr_value("id") == Some(id))
        .take(1)
        .any(|(p, _)| {
            header.descendants(p).any(|i| {
                let e = header.el(i);
                e.is(NS_HH, "breakSetting")
                    && matches!(e.attr_value("pageBreakBefore"), Some("1") | Some("true"))
            })
        })
}

/// A paragraph created next to `p` must not inherit `pageBreakBefore`. Derives
/// the shape id it has to use instead, or `None` when the shape is copied.
/// `lent` marks `p` as an explicit format source rather than the neighbour.
pub(crate) fn created_shape(
    state: &mut PackageState,
    info: &PackageInfo,
    section: &XmlDoc,
    p: usize,
    lent: bool,
    limits: &Limits,
) -> Result<Option<String>> {
    let Some(pref) = section.el(p).attr("paraPrIDRef") else {
        return Ok(None);
    };
    let Some(name) = info.header.as_ref() else {
        return Ok(None);
    };
    if !starts_page(&parse(state, name, limits)?, &pref.value) {
        return Ok(None);
    }
    let cleared = Wanted {
        pagination: Pagination {
            page_break_before: Some(false),
            ..Pagination::default()
        },
        ..Wanted::default()
    };
    match shape_id(state, info, &pref.value, cleared, limits) {
        Ok(id) => Ok(Some(id)),
        // A lent page break has no place in the result, so it is refused; next
        // to its own paragraph an unextendable header keeps the copied shape.
        Err(e) if lent => Err(e),
        Err(_) => Ok(None),
    }
}

/// Expected definition id for `pref` with the requested changes, adding the
/// one permitted clone to the expected header when no equivalent exists.
fn shape_id(
    state: &mut PackageState,
    info: &PackageInfo,
    pref: &str,
    wanted: Wanted,
    limits: &Limits,
) -> Result<String> {
    let name = info
        .header
        .as_ref()
        .ok_or_else(|| unsupported("format requires header"))?;
    let header = parse(state, name, limits)?;
    let containers: Vec<_> = header
        .iter()
        .filter(|(_, e)| e.is(NS_HH, "paraProperties"))
        .map(|(i, _)| i)
        .collect();
    if containers.len() != 1 {
        return Err(unsupported("ambiguous paraProperties"));
    }
    let props = containers[0];
    let definitions: Vec<_> = header
        .el(props)
        .children
        .iter()
        .copied()
        .filter(|&i| header.el(i).is(NS_HH, "paraPr"))
        .collect();
    let mut ids = BTreeSet::new();
    let mut max = 0u64;
    let mut current = None;
    for &i in &definitions {
        let id = &attr(&header, i, "id")?.value;
        if !ids.insert(id) {
            return Err(fail("duplicate paraPr ID"));
        }
        max = max.max(
            id.parse::<u64>()
                .map_err(|_| unsupported("non-numeric paragraph property ID"))?,
        );
        if id == pref {
            current = Some(i);
        }
    }
    let current = current.ok_or_else(|| fail("unresolved original paraPrIDRef"))?;
    let canonical = definition(&header, current, "", wanted)?;
    let mut reuse = None;
    for &i in &definitions {
        if without_id(&header, i)? == canonical {
            reuse = Some(attr(&header, i, "id")?.value.clone());
            break;
        }
    }
    Ok(if let Some(id) = reuse {
        id
    } else {
        let id = max
            .checked_add(1)
            .ok_or_else(|| unsupported("paragraph ID exhausted"))?
            .to_string();
        let clone = definition(&header, current, &id, wanted)?;
        let end = header
            .el(props)
            .end
            .as_ref()
            .ok_or_else(|| unsupported("empty paraProperties"))?;
        let mut changes = vec![(end.start..end.start, clone)];
        if let Some(count) = header.el(props).attr("itemCnt") {
            let n = count
                .value
                .parse::<usize>()
                .map_err(|_| unsupported("invalid paraProperties itemCnt"))?;
            if n != definitions.len() {
                return Err(unsupported("inconsistent paraProperties itemCnt"));
            }
            changes.push((count.value_span.clone(), (n + 1).to_string().into_bytes()));
        }
        change(state, name, &header, changes)?;
        id
    })
}
