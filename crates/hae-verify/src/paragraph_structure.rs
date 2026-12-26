//! Request/source-only verifier for paragraph insertion and deletion (0.4).
//!
//! Derives the expected bytes of the whole entry from the pre-request XML and
//! the request (`entry`, `path`, `position`, `text`, `count`) alone. It consumes
//! no editor plan, node id or node-set declaration and has no `hae-model` or
//! `hae-edit` dependency. The rules mirror docs/decisions/
//! document-paragraph-creation-design.md §5 but are implemented separately: a
//! rule bug shared by both would still be caught by the Hancom gate only.
use crate::{change, fail, hp, unsupported, Splice};
use hae_diag::Result;
use hae_package::PackageState;
use hae_xml::{escape_text, is_xml_char, XmlDoc};

const LIMIT: usize = 1024;

/// Elements a deleted paragraph may contain (design §5.3).
const PLAIN: [&str; 10] = [
    "p",
    "run",
    "t",
    "linesegarray",
    "lineseg",
    "tab",
    "lineBreak",
    "nbSpace",
    "fwSpace",
    "hyphen",
];

/// Verifier-owned child-position remapping, used to follow requests that
/// address paragraphs moved by an earlier step of the same batch.
#[derive(Debug, Clone, Default)]
pub(crate) struct Remap {
    scope: Vec<usize>,
    children: Vec<Option<usize>>,
}
impl Remap {
    /// Build the verifier-side remap for a paragraph sequence change. The
    /// editor and verifier derive the same `children` vector independently
    /// from the request/source pair.
    pub(crate) fn new(scope: Vec<usize>, children: Vec<Option<usize>>) -> Self {
        Self { scope, children }
    }

    /// Path after the change; `None` when the element was removed.
    pub(crate) fn map(&self, path: &[usize]) -> Option<Vec<usize>> {
        let n = self.scope.len();
        if path.len() <= n || path[..n] != self.scope[..] {
            return Some(path.to_vec());
        }
        let mut out = self.scope.clone();
        out.push(self.children.get(path[n]).copied().flatten()?);
        out.extend_from_slice(&path[n + 1..]);
        Some(out)
    }
}

pub(crate) struct Outcome {
    pub remap: Remap,
    /// Stable path of the first new paragraph after an insertion.
    pub first_new: Option<Vec<usize>>,
    /// Stable path of the enclosing `hp:tbl`, if the target is a cell paragraph.
    pub inside_table: Option<Vec<usize>>,
    /// Paragraph text appeared or vanished: `PrvText` is stale.
    pub text_changed: bool,
}

/// Structural children of one element, with `hp:run`/`hp:t` transparent. This
/// mirrors `hae-model`'s counting rule but is implemented here independently.
fn children(d: &XmlDoc, parent: usize) -> Vec<usize> {
    crate::logical_children(d, parent)
}

fn plain(d: &XmlDoc, p: usize) -> Result<bool> {
    let mut text = false;
    for i in std::iter::once(p).chain(d.descendants(p)) {
        let e = d.el(i);
        if !hp(e, e.local.as_str()) {
            return Err(unsupported("deleted paragraph holds foreign content"));
        }
        if e.local == "tbl" {
            return Err(unsupported("deleted paragraph holds a table"));
        }
        if !PLAIN.contains(&e.local.as_str()) {
            return Err(unsupported(
                "deleted paragraph holds objects, fields or notes",
            ));
        }
        text |= e.local == "t" && !e.inner().is_empty();
    }
    Ok(text)
}

/// The `t` QName that matches the copied run's QName, so the inserted text is
/// bound in the run's own scope rather than an assumed `hp` prefix; a
/// default-namespace run produces a bare `t`.
fn text_tag(d: &XmlDoc, run: usize) -> String {
    match d.el(run).qname.split_once(':') {
        Some((prefix, _)) => format!("{prefix}:t"),
        None => "t".to_string(),
    }
}

/// Mixed content for a new paragraph text element: literal tabs become native
/// tab elements in the same namespace as the text element. A missing shape is
/// an explicit refusal, never a panic.
fn mixed(tag: &str, text: &str, plan: Option<&crate::text::TabPlan>) -> Result<String> {
    let prefix = tag.split_once(':').map_or("", |(p, _)| p);
    let tab = if prefix.is_empty() {
        "tab".to_string()
    } else {
        format!("{prefix}:tab")
    };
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

/// New paragraph bytes: target start tag without `id`, first run start tag
/// verbatim, and nothing or one `t` in the run's namespace (design §5.2).
/// Expected start tag of a paragraph created from `p`: the source tag without
/// `id`, with explicit page/column breaks cleared and, when `shape` is given,
/// that paragraph shape. Derived independently of the editor.
pub(crate) fn opening(d: &XmlDoc, p: usize, shape: Option<&str>) -> Result<Vec<u8>> {
    retagged(d, p, shape, None)
}

/// [`opening`] with an optional replacement style as well.
fn retagged(d: &XmlDoc, p: usize, shape: Option<&str>, style: Option<&str>) -> Result<Vec<u8>> {
    let tag = d.el(p).start.clone();
    let raw = d.raw(tag.clone());
    let mut cuts: Vec<Splice> = Vec::new();
    for a in &d.el(p).attrs {
        let value = a.value_span.start - tag.start..a.value_span.end - tag.start;
        match a.qname.as_str() {
            "id" => {
                // Same spacing rule as the editor: one adjacent space goes too.
                let (mut from, mut to) = (a.span.start - tag.start, a.span.end - tag.start);
                if from > 0 && raw[from - 1].is_ascii_whitespace() {
                    from -= 1;
                } else if raw.get(to).is_some_and(u8::is_ascii_whitespace) {
                    to += 1;
                }
                cuts.push((from..to, Vec::new()));
            }
            "pageBreak" | "columnBreak" if a.value != "0" => cuts.push((value, b"0".to_vec())),
            "paraPrIDRef" => {
                if let Some(id) = shape {
                    cuts.push((value, hae_xml::escape_attr(id).into_bytes()));
                }
            }
            "styleIDRef" => {
                if let Some(id) = style {
                    cuts.push((value, hae_xml::escape_attr(id).into_bytes()));
                }
            }
            _ => {}
        }
    }
    crate::patched(raw, cuts)
}

fn blank(
    d: &XmlDoc,
    header: Option<&XmlDoc>,
    p: usize,
    text: &str,
    shape: Option<&str>,
) -> Result<Vec<u8>> {
    if d.el(p).end.is_none() {
        return Err(unsupported("template paragraph is self-closing"));
    }
    let run = d
        .el(p)
        .children
        .iter()
        .copied()
        .find(|&c| hp(d.el(c), "run"))
        .ok_or_else(|| unsupported("template paragraph has no run"))?;
    if d.el(run).attr("charPrIDRef").is_none() {
        return Err(unsupported("template run has no charPrIDRef"));
    }
    let plan = crate::text::tab_plan_at(d, header, p, 0, text)?;
    let open = opening(d, p, shape)?;
    let run_start = d.raw(d.el(run).start.clone()).to_vec();
    let tag = text_tag(d, run);
    let mut out = open;
    if d.el(run).end.is_none() {
        // Self-closing template run: drop the `/>` and reopen the tag.
        out.extend_from_slice(&run_start[..run_start.len() - 2]);
        if text.is_empty() {
            out.extend_from_slice(b"/>");
        } else {
            out.extend_from_slice(
                format!(
                    "><{tag}>{}</{tag}></{}>",
                    mixed(&tag, text, plan.as_ref())?,
                    d.el(run).qname
                )
                .as_bytes(),
            );
        }
    } else {
        out.extend_from_slice(&run_start);
        if !text.is_empty() {
            out.extend_from_slice(
                format!("<{tag}>{}</{tag}>", mixed(&tag, text, plan.as_ref())?).as_bytes(),
            );
        }
        out.extend_from_slice(format!("</{}>", d.el(run).qname).as_bytes());
    }
    out.extend_from_slice(format!("</{}>", d.el(p).qname).as_bytes());
    Ok(out)
}

/// Character shape lent by paragraph `p`: that of the first referencing run
/// with something to see (text or a tab), otherwise of the first referencing
/// run at all.
fn lent_char_shape(d: &XmlDoc, p: usize) -> Option<String> {
    let mut fallback = None;
    for &run in &d.el(p).children {
        let Some(id) = d
            .el(run)
            .attr_value("charPrIDRef")
            .filter(|_| hp(d.el(run), "run"))
        else {
            continue;
        };
        for &t in d.el(run).children.iter().filter(|&&t| hp(d.el(t), "t")) {
            let tab = d.el(t).children.iter().any(|&c| hp(d.el(c), "tab"));
            if tab || crate::cell_resize::text_visible(d, t) {
                return Some(id.to_string());
            }
        }
        fallback.get_or_insert_with(|| id.to_string());
    }
    fallback
}

/// Expected bytes of a paragraph next to `p` formatted like paragraph `from` of
/// `source`: `p`'s start tag with both references set, one bare run and at most
/// one text element, all under `p`'s own prefix.
fn lent(
    d: &XmlDoc,
    header: Option<&XmlDoc>,
    p: usize,
    (source, from): (&XmlDoc, usize),
    text: &str,
    shape: Option<&str>,
) -> Result<Vec<u8>> {
    if !hp(source.el(from), "p") {
        return Err(fail("format source is not a paragraph"));
    }
    let el = d.el(p);
    if el.end.is_none() {
        return Err(unsupported("target paragraph is self-closing"));
    }
    let need = |v: Option<String>| v.ok_or_else(|| unsupported("format source lacks a reference"));
    let own = |name: &str| source.el(from).attr_value(name).map(str::to_string);
    let para = need(shape.map(str::to_string).or_else(|| own("paraPrIDRef")))?;
    let style = need(own("styleIDRef"))?;
    let char_shape = need(lent_char_shape(source, from))?;

    let opened = retagged(d, p, Some(&para), Some(&style))?;
    let mut tag = String::from_utf8(opened).map_err(|_| fail("start tag is not UTF-8"))?;
    // References the target does not carry go at the end of its tag.
    tag.truncate(tag.len() - 1);
    for (name, id) in [("paraPrIDRef", &para), ("styleIDRef", &style)] {
        if el.attr(name).is_none() {
            tag += &format!(" {name}=\"{}\"", hae_xml::escape_attr(id));
        }
    }
    let prefix = el
        .qname
        .find(':')
        .map_or("", |colon| &el.qname[..colon + 1]);
    tag += &format!(
        "><{prefix}run charPrIDRef=\"{}\"",
        hae_xml::escape_attr(&char_shape)
    );
    if text.is_empty() {
        tag += "/>";
    } else {
        let plan = crate::text::tab_plan_at(source, header, from, 0, text)?;
        let t = format!("{prefix}t");
        tag += &format!(
            "><{t}>{}</{t}></{prefix}run>",
            mixed(&t, text, plan.as_ref())?
        );
    }
    tag += &format!("</{}>", el.qname);
    Ok(tag.into_bytes())
}

fn check_text(text: &str) -> Result<()> {
    if text.contains(['\n', '\r']) {
        return Err(fail("new paragraph text must not contain line breaks"));
    }
    if let Some(c) = text.chars().find(|&c| !is_xml_char(c)) {
        return Err(fail(format!(
            "new paragraph text contains forbidden character U+{:04X}",
            c as u32
        )));
    }
    Ok(())
}

/// Where the target sits among its container's structural children.
struct Place {
    parent: usize,
    scope: Vec<usize>,
    index: usize,
    siblings: Vec<usize>,
}

fn place(d: &XmlDoc, p: usize) -> Result<Place> {
    let parent = d
        .el(p)
        .parent
        .ok_or_else(|| unsupported("paragraph has no parent"))?;
    let siblings = children(d, parent);
    let index = siblings
        .iter()
        .position(|&c| c == p)
        .ok_or_else(|| fail("target is not a child of its parent"))?;
    Ok(Place {
        parent,
        scope: crate::stable_path(d, parent),
        index,
        siblings,
    })
}

fn check_scope(d: &XmlDoc, place: &Place) -> Result<()> {
    let ok = if place.parent == d.root() {
        true
    } else {
        hp(d.el(place.parent), "subList")
            && d.el(place.parent).parent.is_some_and(|t| hp(d.el(t), "tc"))
    };
    if ok {
        Ok(())
    } else {
        Err(unsupported(
            "only section paragraphs and table cell paragraphs are supported",
        ))
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check(
    state: &mut PackageState,
    entry: &str,
    d: &XmlDoc,
    header: Option<&XmlDoc>,
    target: usize,
    lender: Option<(&XmlDoc, usize)>,
    op: &crate::VerifyOperation,
    info: &hae_package::PackageInfo,
    limits: &hae_diag::Limits,
) -> Result<Outcome> {
    use crate::VerifyOperation as Op;
    let (position, text, count) = match op {
        Op::ParagraphInsert {
            position,
            text,
            count,
            ..
        } => (
            Some(position.as_str()),
            text.as_deref().unwrap_or(""),
            *count,
        ),
        Op::ParagraphDelete { count, .. } => (None, "", *count),
        _ => return Err(fail("not a paragraph structure operation")),
    };
    if !hp(d.el(target), "p") {
        return Err(fail("paragraph structure target is not a paragraph"));
    }
    if !(1..=LIMIT).contains(&count) {
        return Err(fail("count outside 1..=1024"));
    }
    let place = place(d, target)?;
    check_scope(d, &place)?;
    let inside_table = d
        .ancestors(target)
        .find(|&i| hp(d.el(i), "tbl"))
        .map(|t| crate::stable_path(d, t));
    let mut cuts: Vec<Splice> = Vec::new();
    let mut text_changed = false;
    let children_map: Vec<Option<usize>>;
    let mut first_new = None;
    match position {
        Some(position) => {
            if position != "before" && position != "after" {
                return Err(fail("position must be before or after"));
            }
            check_text(text)?;
            if position == "before"
                && std::iter::once(target)
                    .chain(d.descendants(target))
                    .any(|i| hp(d.el(i), "secPr"))
            {
                return Err(unsupported(
                    "inserting before the paragraph that owns the section properties",
                ));
            }
            let blob = if let Some((source, from)) = lender {
                let shape = crate::format::created_shape(state, info, source, from, true, limits)?;
                lent(d, header, target, (source, from), text, shape.as_deref())?
            } else {
                let shape = crate::format::created_shape(state, info, d, target, false, limits)?;
                blank(d, header, target, text, shape.as_deref())?
            };
            let mut repeated = Vec::with_capacity(blob.len() * count);
            for _ in 0..count {
                repeated.extend_from_slice(&blob);
            }
            let at = if position == "before" {
                d.el(target).outer().start
            } else {
                d.el(target).outer().end
            };
            cuts.push((at..at, repeated));
            let first = place.index + usize::from(position == "after");
            let mut path = place.scope.clone();
            path.push(first);
            first_new = Some(path);
            children_map = (0..place.siblings.len())
                .map(|p| Some(if p >= first { p + count } else { p }))
                .collect();
            text_changed = !text.is_empty();
        }
        None => {
            if place.index + count > place.siblings.len() {
                return Err(fail("deletion range leaves the container"));
            }
            let mut doomed = Vec::with_capacity(count);
            for p in place.index..place.index + count {
                let el = place.siblings[p];
                if !hp(d.el(el), "p") {
                    return Err(unsupported(
                        "the paragraphs to delete are not contiguous in their container",
                    ));
                }
                doomed.push(el);
            }
            if place.siblings.iter().filter(|&&c| hp(d.el(c), "p")).count() <= count {
                return Err(fail("a container must keep at least one paragraph"));
            }
            for &el in &doomed {
                text_changed |= plain(d, el)?;
            }
            for &el in &doomed {
                cuts.push((d.el(el).outer(), Vec::new()));
            }
            let mut shift = 0;
            children_map = (0..place.siblings.len())
                .map(|p| {
                    if p >= place.index && p < place.index + count {
                        shift += 1;
                        None
                    } else {
                        Some(p - shift)
                    }
                })
                .collect();
        }
    }
    change(state, entry, d, cuts)?;
    Ok(Outcome {
        remap: Remap {
            scope: place.scope,
            children: children_map,
        },
        first_new,
        inside_table,
        text_changed,
    })
}
