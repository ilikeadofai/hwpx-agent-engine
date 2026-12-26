//! Opt-in reuse/creation of header style resources for table formatting.
//!
//! This module is deliberately separate from the table/object builders: it owns
//! only the four header definition lists that a table style can reference
//! (`borderFill`, `charPr`, `paraPr`). It never changes an existing definition
//! in place. When creation is explicitly allowed, it clones a validated base
//! definition, replaces only the requested leaf (id, fillBrush, height/bold,
//! alignment), appends the clone before the closing container tag and bumps the
//! exact `itemCnt`. A byte-identical definition already in the header — or one
//! created earlier in the same operation — is reused instead.
//!
//! The public contract is documented in
//! `docs/decisions/table-style-resources-2026-11-08.md`.

use crate::{Alignment, CharProps, ResourceChange};
use hae_diag::{Code, EngineError, Result, Stage};
use hae_package::{PackageState, NS_HC, NS_HH};
use hae_xml::{escape_attr, XmlDoc};
use std::{collections::BTreeSet, ops::Range};

/// Upper bound on resources one table operation may add. The three request
/// dimensions are bounded independently (<= 1024 cells, <= 6 alignment values,
/// at most two character shapes), so this is a defensive cap rather than the
/// expected maximum.
const MAX_NEW_RESOURCES: usize = 32;
/// Upper bound on the serialized definition bytes one operation may add.
const MAX_RESOURCE_BYTES: usize = 256 * 1024;

pub(crate) type Cut = (Range<usize>, Vec<u8>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    BorderFill,
    CharPr,
    ParaPr,
}

impl Kind {
    fn local(self) -> &'static str {
        match self {
            Self::BorderFill => "borderFill",
            Self::CharPr => "charPr",
            Self::ParaPr => "paraPr",
        }
    }

    fn container(self) -> &'static str {
        match self {
            Self::BorderFill => "borderFills",
            Self::CharPr => "charProperties",
            Self::ParaPr => "paraProperties",
        }
    }

    fn resource_kind(self) -> &'static str {
        match self {
            Self::BorderFill => "borderFill",
            Self::CharPr => "charPr",
            Self::ParaPr => "paraPr",
        }
    }
}

struct Pending {
    id: String,
    bytes: Vec<u8>,
    canonical: Vec<u8>,
}

struct KindPlan {
    /// Insertion point immediately before the container's closing tag.
    end: Option<usize>,
    defs: Vec<(String, usize)>,
    declared_count: Option<usize>,
    count_span: Option<Range<usize>>,
    next: Option<u32>,
    pending: Vec<Pending>,
    pending_bytes: usize,
}

/// A borrowed, charged-once index over one definition kind. Every existing
/// definition is stringified at most once per operation; a request then does
/// one map lookup instead of serializing the whole header for every column.
/// The keys are the same canonical bytes the allocator would emit, so the
/// first definition in document order wins deterministically.
type CanonicalIndex = std::collections::BTreeMap<Vec<u8>, String>;
type BorderIndex = std::collections::BTreeMap<(Vec<u8>, String), String>;

/// A header splice plan produced by [`Allocator::finish`].
pub(crate) struct HeaderPlan {
    pub entry: String,
    pub cuts: Vec<Cut>,
    pub resources: Vec<ResourceChange>,
}

impl HeaderPlan {
    pub(crate) fn is_empty(&self) -> bool {
        self.cuts.is_empty()
    }
}

/// One-operation allocator over a private parsed copy of the header.
pub(crate) struct Allocator {
    entry: String,
    doc: XmlDoc,
    reason: &'static str,
    border: Option<KindPlan>,
    char: Option<KindPlan>,
    para: Option<KindPlan>,
    border_index: Option<BorderIndex>,
    char_index: Option<CanonicalIndex>,
    para_index: Option<CanonicalIndex>,
    added: usize,
    added_bytes: usize,
}

fn unavailable(reason: &'static str, message: impl Into<String>) -> EngineError {
    EngineError::new(Code::Unsupported, Stage::Validate, message).with_reason(reason)
}

fn header_name<'a>(state: &'a PackageState, reason: &'static str) -> Result<&'a str> {
    if state.get("Contents/header.xml").is_some() {
        return Ok("Contents/header.xml");
    }
    state
        .entries
        .iter()
        .map(|e| e.name.as_str())
        .find(|name| name.rsplit('/').next() == Some("header.xml"))
        .ok_or_else(|| unavailable(reason, "package has no header.xml"))
}

/// Patch `root`'s outer bytes with absolute-range cuts. Overlap and out-of-range
/// cuts are refused instead of silently truncating a definition.
fn patch(doc: &XmlDoc, root: usize, mut cuts: Vec<Cut>) -> Result<Vec<u8>> {
    let base = doc.el(root).outer();
    cuts.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = Vec::new();
    let mut at = base.start;
    for (r, b) in cuts {
        if r.start < at || r.end > base.end {
            return Err(unavailable(
                "table_style_resource_unavailable",
                "overlapping or out-of-range header resource change",
            ));
        }
        out.extend_from_slice(&doc.bytes()[at..r.start]);
        out.extend(b);
        at = r.end;
    }
    out.extend_from_slice(&doc.bytes()[at..base.end]);
    Ok(out)
}

/// The simple fill a borderFill currently expresses. `None` means a complex
/// fill (picture/gradient/hatch/alpha or multiple brushes) that must not be
/// flattened silently.
///
/// The allowlists are the OWPML dictionary shapes: `hc:fillBrush` has no
/// attributes and only `gradation`/`imgBrush`/`winBrush` children; `hc:winBrush`
/// has no children and only `alpha`/`faceColor`/`hatchColor`/`hatchStyle`
/// attributes. Anything outside that set is opaque and is refused, so an
/// unknown attribute or child can never be dropped by a clone.
pub(crate) fn simple_fill(doc: &XmlDoc, el: usize) -> Option<String> {
    let brushes: Vec<_> = doc
        .el(el)
        .children
        .iter()
        .copied()
        .filter(|&c| doc.el(c).is(NS_HC, "fillBrush"))
        .collect();
    match brushes.as_slice() {
        [] => Some("none".into()),
        [b] => {
            if !doc.el(*b).attrs.is_empty() {
                return None;
            }
            let children = &doc.el(*b).children;
            if children.len() != 1 {
                return None;
            }
            let win = doc.el(children[0]);
            if !win.is(NS_HC, "winBrush") || !win.children.is_empty() {
                return None;
            }
            for attr in &win.attrs {
                // Attributes with a non-empty namespace are not the native
                // OWPML attributes the allowlist names. A foreign `x:alpha`
                // must never be treated as native `alpha` and then dropped by
                // the clone, so require the exact no-namespace ownership too.
                if attr.ns.is_some()
                    || !matches!(
                        attr.local.as_str(),
                        "alpha" | "faceColor" | "hatchColor" | "hatchStyle"
                    )
                {
                    return None;
                }
            }
            if win
                .attr_value("hatchStyle")
                .is_some_and(|v| !v.eq_ignore_ascii_case("NONE"))
            {
                return None;
            }
            if win.attr_value("alpha").is_some_and(|v| v != "0") {
                return None;
            }
            win.attr_value("faceColor").map(|v| {
                if v.eq_ignore_ascii_case("none") {
                    "none".into()
                } else {
                    v.to_ascii_uppercase()
                }
            })
        }
        _ => None,
    }
}

/// Border bytes without the definition id and without any fillBrush. This is
/// the donor-preservation key: two resources match only when every border
/// line, diagonal, attribute and unknown child is byte-identical.
pub(crate) fn border_signature(doc: &XmlDoc, el: usize) -> Result<Vec<u8>> {
    let mut cuts = vec![(
        doc.el(el)
            .attr("id")
            .ok_or_else(|| unavailable("table_style_resource_unavailable", "borderFill lacks id"))?
            .value_span
            .clone(),
        Vec::new(),
    )];
    cuts.extend(
        doc.el(el)
            .children
            .iter()
            .copied()
            .filter(|&c| doc.el(c).is(NS_HC, "fillBrush"))
            .map(|c| (doc.el(c).outer(), Vec::new())),
    );
    patch(doc, el, cuts)
}

/// Element bytes with only the `id` value blanked. This is the comparison key
/// for an existing definition and never requires the definition to be
/// cloneable: a self-closing `charPr`/`paraPr` still has a stable key.
fn without_id(doc: &XmlDoc, el: usize) -> Result<Vec<u8>> {
    let id = doc
        .el(el)
        .attr("id")
        .ok_or_else(|| unavailable("table_style_resource_unavailable", "definition lacks id"))?;
    patch(doc, el, vec![(id.value_span.clone(), Vec::new())])
}

/// The bytes a charPr clone would have. Normal elements use the existing
/// `text.format` implementation; a self-closing donor is expanded explicitly
/// because it has no children to clone. The expansion adds only the requested
/// native leaves and copies every existing attribute.
fn requested_char_pr(
    doc: &XmlDoc,
    base: usize,
    new_id: &str,
    props: &CharProps,
) -> Result<Vec<u8>> {
    let e = doc.el(base);
    if e.end.is_some() {
        // Table styling never requests a font, so there is nothing to resolve.
        return crate::char_format::definition(doc, base, new_id, props, &[]);
    }
    let id = e
        .attr("id")
        .ok_or_else(|| unavailable("table_style_resource_unavailable", "charPr lacks id"))?;
    let mut cuts = vec![(id.value_span.clone(), escape_attr(new_id).into_bytes())];
    let mut added_attrs = String::new();
    for (name, value) in [
        ("height", props.height_hwpunit.map(|v| v.to_string())),
        (
            "textColor",
            props.text_color.as_ref().map(|v| v.to_ascii_uppercase()),
        ),
    ] {
        let Some(value) = value else { continue };
        if let Some(attr) = e.attr(name) {
            cuts.push((attr.value_span.clone(), value.into_bytes()));
        } else {
            added_attrs.push_str(&format!(" {name}=\"{value}\""));
        }
    }
    if !added_attrs.is_empty() {
        // The start tag ends in `/>`; insert attributes before the slash.
        cuts.push((e.start.end - 2..e.start.end - 2, added_attrs.into_bytes()));
    }
    let mut bytes = patch(doc, base, cuts)?;
    let prefix = e
        .qname
        .rsplit_once(':')
        .map_or(String::new(), |(p, _)| format!("{p}:"));
    let mut children = String::new();
    if props.italic == Some(true) {
        children.push_str(&format!("<{prefix}italic/>"));
    }
    if props.bold == Some(true) {
        children.push_str(&format!("<{prefix}bold/>"));
    }
    if props.underline == Some(true) {
        children.push_str(&format!(
            "<{prefix}underline type=\"BOTTOM\" shape=\"SOLID\" color=\"#000000\"/>"
        ));
    }
    if props.strikeout == Some(true) {
        children.push_str(&format!(
            "<{prefix}strikeout shape=\"SOLID\" color=\"#000000\"/>"
        ));
    }
    if !children.is_empty() {
        // Replace the empty-element tail `/>` with a native start/children/end.
        bytes.truncate(bytes.len() - 2);
        bytes.push(b'>');
        bytes.extend_from_slice(children.as_bytes());
        bytes.extend_from_slice(format!("</{}>", e.qname).as_bytes());
    }
    Ok(bytes)
}

/// The bytes a paraPr clone would have. Existing `hh:align` children are
/// rewritten exactly like `paragraph.format`; a missing align element is
/// synthesized as one native `hh:align` with the existing native vertical
/// default. A self-closing donor is expanded explicitly.
fn requested_para_pr(doc: &XmlDoc, base: usize, new_id: &str, align: Alignment) -> Result<Vec<u8>> {
    if doc.descendants(base).any(|d| doc.el(d).is(NS_HH, "align")) {
        return crate::format::rewrite(
            doc,
            base,
            new_id,
            crate::format::ShapeChange {
                align: Some(align),
                ..Default::default()
            },
        );
    }
    let e = doc.el(base);
    let id = e
        .attr("id")
        .ok_or_else(|| unavailable("table_style_resource_unavailable", "paraPr lacks id"))?;
    let prefix = e
        .qname
        .rsplit_once(':')
        .map_or(String::new(), |(p, _)| format!("{p}:"));
    let tag = format!(
        "<{prefix}align horizontal=\"{}\" vertical=\"BASELINE\"/>",
        align.as_str()
    );
    let mut cuts = vec![(id.value_span.clone(), escape_attr(new_id).into_bytes())];
    if e.end.is_none() {
        cuts.push((
            e.start.end - 2..e.start.end,
            format!(">{tag}</{}>", e.qname).into_bytes(),
        ));
    } else {
        cuts.push((e.start.end..e.start.end, tag.into_bytes()));
    }
    patch(doc, base, cuts)
}

/// A prefix bound to the core namespace in this element's scope. The generated
/// `hc:fillBrush`/`hc:winBrush` must use a declared prefix; we never invent a
/// namespace declaration inside an existing header.
fn core_prefix(doc: &XmlDoc, at: usize) -> Result<String> {
    let mut chain = Vec::new();
    let mut current = Some(at);
    while let Some(i) = current {
        chain.push(i);
        current = doc.el(i).parent;
    }
    let mut bindings = std::collections::BTreeMap::<String, String>::new();
    for i in chain.into_iter().rev() {
        for a in &doc.el(i).attrs {
            if let Some(prefix) = a.qname.strip_prefix("xmlns:") {
                bindings.insert(prefix.to_string(), a.value.clone());
            }
        }
    }
    if bindings.get("hc").is_some_and(|uri| uri.as_str() == NS_HC) {
        return Ok("hc".into());
    }
    if let Some((prefix, _)) = bindings.iter().find(|(_, uri)| uri.as_str() == NS_HC) {
        return Ok(prefix.clone());
    }
    Err(unavailable(
        "table_style_resource_unavailable",
        "header declares no non-empty prefix for the core namespace",
    ))
}

/// Clone a borderFill, replace its id and simple fill, and preserve everything
/// else byte-for-byte. `color` is `none` or an uppercase `#RRGGBB`.
fn border_fill_bytes(doc: &XmlDoc, root: usize, new_id: &str, color: &str) -> Result<Vec<u8>> {
    let e = doc.el(root);
    let end = e.end.as_ref().ok_or_else(|| {
        unavailable(
            "table_style_resource_unavailable",
            "self-closing borderFill cannot be cloned safely",
        )
    })?;
    if simple_fill(doc, root).is_none() {
        return Err(unavailable(
            "complex_fill_unsafe",
            "donor borderFill has a complex fill; refusing to flatten it into a solid fill",
        ));
    }
    let mut cuts = vec![(
        e.attr("id")
            .ok_or_else(|| unavailable("table_style_resource_unavailable", "borderFill lacks id"))?
            .value_span
            .clone(),
        escape_attr(new_id).into_bytes(),
    )];
    cuts.extend(
        e.children
            .iter()
            .copied()
            .filter(|&c| doc.el(c).is(NS_HC, "fillBrush"))
            .map(|c| (doc.el(c).outer(), Vec::new())),
    );
    if color != "none" {
        let prefix = core_prefix(doc, root)?;
        let brush = format!(
            "<{prefix}:fillBrush><{prefix}:winBrush faceColor=\"{color}\" \
             hatchColor=\"#999999\" alpha=\"0\"/></{prefix}:fillBrush>"
        );
        cuts.push((end.start..end.start, brush.into_bytes()));
    }
    patch(doc, root, cuts)
}

fn definition_ids(doc: &XmlDoc, kind: Kind) -> Result<KindPlan> {
    let containers: Vec<_> = doc
        .iter()
        .filter(|(_, e)| e.is(NS_HH, kind.container()))
        .map(|(i, _)| i)
        .collect();
    if containers.len() != 1 {
        return Err(unavailable(
            "table_style_resource_unavailable",
            format!("header must contain exactly one hh:{}", kind.container()),
        ));
    }
    let container = containers[0];
    let defs: Vec<_> = doc
        .el(container)
        .children
        .iter()
        .copied()
        .filter(|&c| doc.el(c).is(NS_HH, kind.local()))
        .collect();
    let mut ids = Vec::with_capacity(defs.len());
    let mut seen = BTreeSet::new();
    let mut max = 0u32;
    for &el in &defs {
        let id = doc.el(el).attr_value("id").ok_or_else(|| {
            unavailable(
                "table_style_resource_unavailable",
                format!("hh:{} has no id", kind.local()),
            )
        })?;
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(unavailable(
                "table_style_resource_unavailable",
                format!("hh:{} id is not numeric", kind.local()),
            ));
        }
        let number = id.parse::<u32>().map_err(|_| {
            unavailable(
                "table_style_resource_unavailable",
                format!("hh:{} id is outside u32", kind.local()),
            )
        })?;
        if !seen.insert(id.to_string()) {
            return Err(unavailable(
                "table_style_resource_unavailable",
                format!("duplicate hh:{} id {id}", kind.local()),
            ));
        }
        max = max.max(number);
        ids.push((id.to_string(), el));
    }
    let declared_count = match doc.el(container).attr_value("itemCnt") {
        None => None,
        Some(v) => Some(v.parse::<usize>().map_err(|_| {
            unavailable(
                "table_style_resource_unavailable",
                format!("hh:{} itemCnt is not a count", kind.container()),
            )
        })?),
    };
    let end = doc.el(container).end.as_ref().map(|r| r.start);
    Ok(KindPlan {
        end,
        defs: ids,
        declared_count,
        count_span: doc
            .el(container)
            .attr("itemCnt")
            .map(|a| a.value_span.clone()),
        next: max.checked_add(1),
        pending: Vec::new(),
        pending_bytes: 0,
    })
}

impl Allocator {
    pub(crate) fn new(state: &PackageState, reason: &'static str) -> Result<Self> {
        let entry = header_name(state, reason)?.to_string();
        let payload = state
            .get(&entry)
            .cloned()
            .ok_or_else(|| unavailable(reason, "header.xml payload is missing"))?;
        let doc = XmlDoc::parse(payload).map_err(|e| {
            unavailable(
                reason,
                format!("header.xml is not usable: {}", e.diagnostic().message),
            )
        })?;
        Ok(Self {
            entry,
            doc,
            reason,
            border: None,
            char: None,
            para: None,
            border_index: None,
            char_index: None,
            para_index: None,
            added: 0,
            added_bytes: 0,
        })
    }

    fn plan(&mut self, kind: Kind) -> Result<&mut KindPlan> {
        let slot = match kind {
            Kind::BorderFill => &mut self.border,
            Kind::CharPr => &mut self.char,
            Kind::ParaPr => &mut self.para,
        };
        if slot.is_none() {
            *slot = Some(definition_ids(&self.doc, kind)?);
        }
        Ok(slot.as_mut().expect("kind plan was just initialized"))
    }

    fn plan_ref(&self, kind: Kind) -> Result<&KindPlan> {
        match kind {
            Kind::BorderFill => self.border.as_ref(),
            Kind::CharPr => self.char.as_ref(),
            Kind::ParaPr => self.para.as_ref(),
        }
        .ok_or_else(|| unavailable(self.reason, "header resource kind was not loaded"))
    }

    /// Validate the container shape and the declared `itemCnt` before any
    /// canonicalization or clone byte is built. A malformed definition list
    /// or count mismatch therefore fails closed without mutating the header.
    fn check_container(&mut self, kind: Kind) -> Result<()> {
        let _ = self.plan(kind)?;
        let plan = self.plan_ref(kind)?;
        if plan.end.is_none() {
            return Err(unavailable(
                self.reason,
                format!("hh:{} is self-closing", kind.container()),
            ));
        }
        let declared = plan.declared_count.ok_or_else(|| {
            unavailable(
                self.reason,
                format!("hh:{} has no itemCnt", kind.container()),
            )
        })?;
        if plan.count_span.is_none() {
            return Err(unavailable(
                self.reason,
                format!("hh:{} has no itemCnt span", kind.container()),
            ));
        }
        if declared != plan.defs.len() {
            return Err(unavailable(
                self.reason,
                format!(
                    "hh:{} itemCnt does not match its definitions",
                    kind.container()
                ),
            ));
        }
        Ok(())
    }

    fn base(&mut self, kind: Kind, id: &str) -> Result<usize> {
        // Load and validate the definition list before any donor lookup. The
        // list is needed even for a pure reuse request.
        let _ = self.plan(kind)?;
        let plan = self.plan_ref(kind)?;
        plan.defs
            .iter()
            .find(|(def_id, _)| def_id.as_str() == id)
            .map(|(_, el)| *el)
            .ok_or_else(|| {
                EngineError::new(
                    Code::TargetNotFound,
                    Stage::Validate,
                    format!("{}Id is not defined in header", kind.resource_kind()),
                )
            })
    }

    fn allocate(&mut self, kind: Kind) -> Result<String> {
        let plan = self.plan(kind)?;
        let id = plan.next.ok_or_else(|| {
            unavailable(
                "style_resource_id_exhausted",
                format!("no unused numeric {} id remains", kind.local()),
            )
        })?;
        plan.next = id.checked_add(1);
        Ok(id.to_string())
    }

    fn push_pending(
        &mut self,
        kind: Kind,
        id: String,
        bytes: Vec<u8>,
        canonical: Vec<u8>,
    ) -> Result<()> {
        if self.added >= MAX_NEW_RESOURCES {
            return Err(unavailable(
                "table_style_resource_limit",
                "operation would add too many header style resources",
            ));
        }
        let next_bytes = self.added_bytes.checked_add(bytes.len()).ok_or_else(|| {
            unavailable(
                "table_style_resource_limit",
                "serialized header style byte count overflow",
            )
        })?;
        if next_bytes > MAX_RESOURCE_BYTES {
            return Err(unavailable(
                "table_style_resource_limit",
                "operation would add too many serialized header style bytes",
            ));
        }
        self.added += 1;
        self.added_bytes = next_bytes;
        let plan = self.plan(kind)?;
        plan.pending_bytes = plan.pending_bytes.checked_add(bytes.len()).ok_or_else(|| {
            unavailable(
                "table_style_resource_limit",
                "header style byte count overflow",
            )
        })?;
        plan.pending.push(Pending {
            id,
            bytes,
            canonical,
        });
        Ok(())
    }

    /// Build the one-pass canonical index for a kind. Existing definitions are
    /// stringified at most once, and only definitions that can be compared
    /// safely are indexed. A missing/short donor never blocks matching another
    /// existing definition.
    fn canonical_index(&mut self, kind: Kind) -> Result<&CanonicalIndex> {
        let _ = self.plan(kind)?;
        let already = match kind {
            Kind::BorderFill => {
                return Err(unavailable(
                    self.reason,
                    "borderFill uses its own signature index",
                ))
            }
            Kind::CharPr => self.char_index.is_some(),
            Kind::ParaPr => self.para_index.is_some(),
        };
        if !already {
            let mut index = CanonicalIndex::new();
            for (id, el) in &self.plan_ref(kind)?.defs {
                if let Ok(bytes) = without_id(&self.doc, *el) {
                    index.entry(bytes).or_insert_with(|| id.clone());
                }
            }
            match kind {
                Kind::CharPr => self.char_index = Some(index),
                Kind::ParaPr => self.para_index = Some(index),
                Kind::BorderFill => unreachable!("borderFill handled above"),
            }
        }
        match kind {
            Kind::CharPr => Ok(self
                .char_index
                .as_ref()
                .expect("index was just initialized")),
            Kind::ParaPr => Ok(self
                .para_index
                .as_ref()
                .expect("index was just initialized")),
            Kind::BorderFill => unreachable!("borderFill handled above"),
        }
    }

    fn reuse_canonical(&self, kind: Kind, canonical: &[u8]) -> Result<Option<String>> {
        let plan = self.plan_ref(kind)?;
        for pending in &plan.pending {
            if pending.canonical == canonical {
                return Ok(Some(pending.id.clone()));
            }
        }
        // The immutable index is built by `canonical_index` before this call.
        let index = match kind {
            Kind::CharPr => self.char_index.as_ref(),
            Kind::ParaPr => self.para_index.as_ref(),
            Kind::BorderFill => None,
        };
        Ok(index.and_then(|i| i.get(canonical).cloned()))
    }

    fn build_border_index(&mut self) -> Result<()> {
        if self.border_index.is_some() {
            return Ok(());
        }
        let mut index = BorderIndex::new();
        for (id, el) in &self.plan_ref(Kind::BorderFill)?.defs {
            let Some(fill) = simple_fill(&self.doc, *el) else {
                continue;
            };
            if let Ok(signature) = border_signature(&self.doc, *el) {
                index.entry((signature, fill)).or_insert_with(|| id.clone());
            }
        }
        self.border_index = Some(index);
        Ok(())
    }

    fn creation_required(&self, kind: Kind) -> EngineError {
        let what = match kind {
            Kind::BorderFill => "background",
            Kind::CharPr => "character shape (bold or text height)",
            Kind::ParaPr => "paragraph alignment",
        };
        unavailable(
            self.reason,
            format!(
                "no existing {} resource matches the requested {}; \
                 set createResources=true to allow one validated clone",
                kind.local(),
                what
            ),
        )
    }

    /// Validate an explicitly named borderFill id without creating anything.
    pub(crate) fn validate_border_fill(&mut self, id: &str) -> Result<()> {
        self.base(Kind::BorderFill, id).map(|_| ())
    }

    /// Reuse a header borderFill whose borders are byte-identical to `base` and
    /// whose simple fill is exactly `color` (`none` or uppercase `#RRGGBB`).
    pub(crate) fn ensure_border_fill(
        &mut self,
        base: &str,
        color: &str,
        create: bool,
    ) -> Result<String> {
        self.check_container(Kind::BorderFill)?;
        let base_el = self.base(Kind::BorderFill, base)?;
        let signature = border_signature(&self.doc, base_el)?;
        self.build_border_index()?;
        if let Some(id) = self
            .border_index
            .as_ref()
            .and_then(|i| i.get(&(signature, color.to_string())))
            .cloned()
        {
            return Ok(id);
        }
        if !create {
            return Err(self.creation_required(Kind::BorderFill));
        }
        let canonical = border_fill_bytes(&self.doc, base_el, "", color)?;
        if let Some(id) = self
            .plan_ref(Kind::BorderFill)?
            .pending
            .iter()
            .find(|p| p.canonical == canonical)
            .map(|p| p.id.clone())
        {
            return Ok(id);
        }
        let id = self.allocate(Kind::BorderFill)?;
        let bytes = border_fill_bytes(&self.doc, base_el, &id, color)?;
        self.push_pending(Kind::BorderFill, id.clone(), bytes, canonical)?;
        Ok(id)
    }

    /// Reuse or clone one charPr with an optional bold flag and native
    /// `hh:charPr/@height` (1/100 pt, 100..=100000).
    pub(crate) fn ensure_char_pr(
        &mut self,
        base: &str,
        bold: Option<bool>,
        height_hwpunit: Option<u32>,
        create: bool,
    ) -> Result<String> {
        self.check_container(Kind::CharPr)?;
        let base_el = self.base(Kind::CharPr, base)?;
        let props = CharProps {
            bold,
            height_hwpunit,
            ..CharProps::default()
        };
        // Matching is derived from the request and the borrowed donor. It does
        // not depend on the donor being cloneable: a self-closing charPr can
        // still match an existing equivalent definition.
        let canonical = requested_char_pr(&self.doc, base_el, "", &props)?;
        let _ = self.canonical_index(Kind::CharPr)?;
        if let Some(id) = self.reuse_canonical(Kind::CharPr, &canonical)? {
            return Ok(id);
        }
        if !create {
            return Err(self.creation_required(Kind::CharPr));
        }
        // Only now is cloneability relevant. `requested_char_pr` already
        // expanded a self-closing donor and added the requested leaves.
        let id = self.allocate(Kind::CharPr)?;
        let props_with_id = CharProps {
            bold,
            height_hwpunit,
            ..CharProps::default()
        };
        let bytes = requested_char_pr(&self.doc, base_el, &id, &props_with_id)?;
        self.push_pending(Kind::CharPr, id.clone(), bytes, canonical)?;
        Ok(id)
    }

    pub(crate) fn ensure_para_pr(
        &mut self,
        base: &str,
        align: Alignment,
        create: bool,
    ) -> Result<String> {
        self.check_container(Kind::ParaPr)?;
        let base_el = self.base(Kind::ParaPr, base)?;
        let canonical = requested_para_pr(&self.doc, base_el, "", align)?;
        let _ = self.canonical_index(Kind::ParaPr)?;
        if let Some(id) = self.reuse_canonical(Kind::ParaPr, &canonical)? {
            return Ok(id);
        }
        if !create {
            return Err(self.creation_required(Kind::ParaPr));
        }
        let id = self.allocate(Kind::ParaPr)?;
        let bytes = requested_para_pr(&self.doc, base_el, &id, align)?;
        self.push_pending(Kind::ParaPr, id.clone(), bytes, canonical)?;
        Ok(id)
    }

    /// Finish the plan. The header is not mutated; the caller applies the cuts
    /// through its own commit path (editor draft or independent verifier state).
    pub(crate) fn finish(self) -> Result<HeaderPlan> {
        let mut cuts = Vec::new();
        let mut resources = Vec::new();
        let mut border = self.border;
        let mut char = self.char;
        let mut para = self.para;
        for kind in [Kind::BorderFill, Kind::CharPr, Kind::ParaPr] {
            let plan = match kind {
                Kind::BorderFill => border.take(),
                Kind::CharPr => char.take(),
                Kind::ParaPr => para.take(),
            };
            let Some(plan) = plan else { continue };
            if plan.pending.is_empty() {
                continue;
            }
            let end = plan.end.ok_or_else(|| {
                unavailable(
                    "table_style_resource_unavailable",
                    format!("hh:{} is self-closing", kind.container()),
                )
            })?;
            let declared = plan.declared_count.ok_or_else(|| {
                unavailable(
                    "table_style_resource_unavailable",
                    format!("hh:{} has no itemCnt", kind.container()),
                )
            })?;
            if declared != plan.defs.len() {
                return Err(unavailable(
                    "table_style_resource_unavailable",
                    format!(
                        "hh:{} itemCnt does not match its definitions",
                        kind.container()
                    ),
                ));
            }
            let count_span = plan.count_span.ok_or_else(|| {
                unavailable(
                    "table_style_resource_unavailable",
                    format!("hh:{} has no itemCnt span", kind.container()),
                )
            })?;
            let next = declared.checked_add(plan.pending.len()).ok_or_else(|| {
                unavailable(
                    "table_style_resource_limit",
                    format!("hh:{} itemCnt overflow", kind.container()),
                )
            })?;
            cuts.push((count_span, next.to_string().into_bytes()));
            let mut bytes = Vec::with_capacity(plan.pending_bytes);
            for pending in plan.pending {
                bytes.extend_from_slice(&pending.bytes);
                resources.push(ResourceChange {
                    kind: kind.resource_kind(),
                    resource_id: pending.id,
                    action: "added",
                });
            }
            cuts.push((end..end, bytes));
        }
        cuts.sort_by_key(|(r, _)| (r.start, r.end));
        Ok(HeaderPlan {
            entry: self.entry,
            cuts,
            resources,
        })
    }
}
