//! Independent header style-resource derivation for the save gate.
//!
//! This module does not import `hae-edit` or the editor's planner. It re-derives
//! ids, clone bytes, `itemCnt` updates and fill/bold/align leaves from the
//! pre-request header and the request alone. Only simple solid fills are cloned;
//! a donor with a picture/gradient/hatch/alpha fill is refused rather than
//! flattened.

use crate::{change, fail, Splice};
use hae_diag::{Limits, Result};
use hae_package::{PackageState, NS_HC, NS_HH};
use hae_xml::{escape_attr, XmlDoc};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

const MAX_NEW_RESOURCES: usize = 32;
const MAX_RESOURCE_BYTES: usize = 256 * 1024;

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
}

fn unsupported(reason: &'static str, message: impl Into<String>) -> hae_diag::EngineError {
    fail(message).with_reason(reason)
}

fn patch(doc: &XmlDoc, root: usize, mut cuts: Vec<Splice>) -> Result<Vec<u8>> {
    let base = doc.el(root).outer();
    cuts.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = Vec::new();
    let mut at = base.start;
    for (r, b) in cuts {
        if r.start < at || r.end > base.end {
            return Err(fail("overlapping independent style-resource cuts"));
        }
        out.extend_from_slice(&doc.bytes()[at..r.start]);
        out.extend(b);
        at = r.end;
    }
    out.extend_from_slice(&doc.bytes()[at..base.end]);
    Ok(out)
}

fn simple_fill(doc: &XmlDoc, el: usize) -> Option<String> {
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
                // Native namespace ownership is part of the allowlist; a
                // foreign `x:alpha` is opaque and must not be dropped.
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

fn border_signature(doc: &XmlDoc, el: usize) -> Result<Vec<u8>> {
    let id = doc
        .el(el)
        .attr("id")
        .ok_or_else(|| fail("borderFill lacks id"))?;
    let mut cuts = vec![(id.value_span.clone(), Vec::new())];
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

fn without_id(doc: &XmlDoc, el: usize) -> Result<Vec<u8>> {
    let id = doc
        .el(el)
        .attr("id")
        .ok_or_else(|| fail("definition lacks id"))?;
    patch(doc, el, vec![(id.value_span.clone(), Vec::new())])
}

fn core_prefix(doc: &XmlDoc, at: usize) -> Result<String> {
    let mut chain = Vec::new();
    let mut current = Some(at);
    while let Some(i) = current {
        chain.push(i);
        current = doc.el(i).parent;
    }
    let mut bindings = BTreeMap::<String, String>::new();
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
    Err(fail("header has no declared core namespace prefix"))
}

fn border_fill_bytes(doc: &XmlDoc, root: usize, new_id: &str, color: &str) -> Result<Vec<u8>> {
    let e = doc.el(root);
    let end = e
        .end
        .as_ref()
        .ok_or_else(|| fail("self-closing borderFill cannot be cloned"))?;
    if simple_fill(doc, root).is_none() {
        return Err(unsupported(
            "complex_fill_unsafe",
            "donor borderFill has a complex fill; refusing to flatten it",
        ));
    }
    let id = e.attr("id").ok_or_else(|| fail("borderFill lacks id"))?;
    let mut cuts = vec![(id.value_span.clone(), escape_attr(new_id).into_bytes())];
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

fn char_pr_bytes(
    doc: &XmlDoc,
    cp: usize,
    new_id: &str,
    bold: Option<bool>,
    height: Option<u32>,
) -> Result<Vec<u8>> {
    let e = doc.el(cp);
    let id = e.attr("id").ok_or_else(|| fail("charPr lacks id"))?;
    let mut cuts = vec![(id.value_span.clone(), escape_attr(new_id).into_bytes())];
    let mut added = String::new();
    if let Some(height) = height {
        let value = height.to_string();
        if let Some(attr) = e.attr("height") {
            cuts.push((attr.value_span.clone(), value.into_bytes()));
        } else {
            added.push_str(&format!(" height=\"{value}\""));
        }
    }
    let self_closing = e.end.is_none();
    if !added.is_empty() {
        let at = if self_closing {
            e.start.end - 2
        } else {
            e.start.end - 1
        };
        cuts.push((at..at, added.into_bytes()));
    }
    let prefix = e
        .qname
        .rsplit_once(':')
        .map_or(String::new(), |(p, _)| format!("{p}:"));
    let mut insertions = BTreeMap::<usize, String>::new();
    let order = [
        "fontRef",
        "ratio",
        "spacing",
        "relSz",
        "offset",
        "italic",
        "bold",
        "underline",
        "strikeout",
        "outline",
        "shadow",
        "emboss",
        "engrave",
        "supscript",
        "subscript",
    ];
    if let Some(value) = bold {
        let found: Vec<_> = e
            .children
            .iter()
            .copied()
            .filter(|&i| doc.el(i).is(NS_HH, "bold"))
            .collect();
        if found.len() > 1 {
            return Err(fail("duplicate bold character property"));
        }
        if let Some(&el) = found.first() {
            let child = doc.el(el);
            if !child.attrs.is_empty() || !child.items.is_empty() {
                return Err(fail("non-empty bold character property"));
            }
            if !value {
                cuts.push((child.outer(), Vec::new()));
            }
        } else if value {
            if self_closing {
                // The empty-element tail `/>` becomes a normal start tag with
                // the one requested empty native child.
                cuts.push((
                    e.start.end - 2..e.start.end,
                    format!("><{prefix}bold/></{}>", e.qname).into_bytes(),
                ));
            } else {
                let rank = order.iter().position(|n| *n == "bold").unwrap();
                let at = e
                    .children
                    .iter()
                    .copied()
                    .find(|&i| {
                        doc.el(i).ns.as_deref() == Some(NS_HH)
                            && order
                                .iter()
                                .position(|n| *n == doc.el(i).local)
                                .is_some_and(|r| r > rank)
                    })
                    .map_or(e.end.as_ref().expect("non-self-closing").start, |i| {
                        doc.el(i).outer().start
                    });
                insertions
                    .entry(at)
                    .or_default()
                    .push_str(&format!("<{prefix}bold/>"));
            }
        }
    }
    cuts.extend(
        insertions
            .into_iter()
            .map(|(at, s)| (at..at, s.into_bytes())),
    );
    patch(doc, cp, cuts)
}

fn para_pr_bytes(doc: &XmlDoc, pp: usize, new_id: &str, align: Option<&str>) -> Result<Vec<u8>> {
    let e = doc.el(pp);
    let id = e.attr("id").ok_or_else(|| fail("paraPr lacks id"))?;
    let mut cuts = vec![(id.value_span.clone(), escape_attr(new_id).into_bytes())];
    if let Some(align) = align {
        let mut saw = false;
        for d in doc.descendants(pp) {
            if doc.el(d).is(NS_HH, "align") {
                saw = true;
                let h = doc
                    .el(d)
                    .attr("horizontal")
                    .ok_or_else(|| fail("paraPr align lacks horizontal"))?;
                cuts.push((h.value_span.clone(), align.as_bytes().to_vec()));
            }
        }
        if !saw {
            // A minimal paraPr (including a self-closing one) has no align
            // element. Add exactly one native align leaf; every other byte is
            // preserved and existing resources are not modified.
            let prefix = e
                .qname
                .rsplit_once(':')
                .map_or(String::new(), |(p, _)| format!("{p}:"));
            let tag = format!("<{prefix}align horizontal=\"{align}\" vertical=\"BASELINE\"/>");
            if e.end.is_none() {
                cuts.push((
                    e.start.end - 2..e.start.end,
                    format!(">{tag}</{}>", e.qname).into_bytes(),
                ));
            } else {
                cuts.push((e.start.end..e.start.end, tag.into_bytes()));
            }
        }
    }
    patch(doc, pp, cuts)
}

struct Pending {
    id: String,
    bytes: Vec<u8>,
    canonical: Vec<u8>,
}

type CanonicalIndex = BTreeMap<Vec<u8>, String>;
type BorderIndex = BTreeMap<(Vec<u8>, String), String>;

struct KindPlan {
    end: Option<usize>,
    defs: Vec<(String, usize)>,
    declared_count: Option<usize>,
    count_span: Option<Range<usize>>,
    next: Option<u32>,
    pending: Vec<Pending>,
    pending_bytes: usize,
}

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

fn header_name<'a>(state: &'a PackageState, reason: &'static str) -> Result<&'a str> {
    if state.get("Contents/header.xml").is_some() {
        return Ok("Contents/header.xml");
    }
    state
        .entries
        .iter()
        .map(|e| e.name.as_str())
        .find(|name| name.rsplit('/').next() == Some("header.xml"))
        .ok_or_else(|| unsupported(reason, "package has no header.xml"))
}

fn definition_ids(doc: &XmlDoc, kind: Kind) -> Result<KindPlan> {
    let containers: Vec<_> = doc
        .iter()
        .filter(|(_, e)| e.is(NS_HH, kind.container()))
        .map(|(i, _)| i)
        .collect();
    if containers.len() != 1 {
        return Err(unsupported(
            "table_style_resource_unavailable",
            format!("header needs exactly one hh:{}", kind.container()),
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
            unsupported("table_style_resource_unavailable", "definition lacks id")
        })?;
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(unsupported(
                "table_style_resource_unavailable",
                "definition id is not numeric",
            ));
        }
        let number = id.parse::<u32>().map_err(|_| {
            unsupported(
                "table_style_resource_unavailable",
                "definition id is outside u32",
            )
        })?;
        if !seen.insert(id.to_string()) {
            return Err(unsupported(
                "table_style_resource_unavailable",
                "duplicate definition id",
            ));
        }
        max = max.max(number);
        ids.push((id.to_string(), el));
    }
    let declared_count = match doc.el(container).attr_value("itemCnt") {
        None => None,
        Some(v) => Some(v.parse::<usize>().map_err(|_| {
            unsupported("table_style_resource_unavailable", "itemCnt is not a count")
        })?),
    };
    Ok(KindPlan {
        end: doc.el(container).end.as_ref().map(|r| r.start),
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
    pub(crate) fn new(state: &PackageState, limits: &Limits, reason: &'static str) -> Result<Self> {
        let entry = header_name(state, reason)?.to_string();
        let doc = crate::parse(state, &entry, limits)?;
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
        .ok_or_else(|| unsupported(self.reason, "resource kind was not loaded"))
    }

    fn base(&mut self, kind: Kind, id: &str) -> Result<usize> {
        // Load and validate the definition list before any donor lookup. The
        // list is needed even for a pure reuse request.
        let _ = self.plan(kind)?;
        self.plan_ref(kind)?
            .defs
            .iter()
            .find(|(def_id, _)| def_id.as_str() == id)
            .map(|(_, el)| *el)
            .ok_or_else(|| fail(format!("{}Id is not defined in header", kind.local())))
    }

    fn allocate(&mut self, kind: Kind) -> Result<String> {
        let plan = self.plan(kind)?;
        let id = plan.next.ok_or_else(|| {
            unsupported(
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
            return Err(unsupported(
                "table_style_resource_limit",
                "operation would add too many style resources",
            ));
        }
        let next_bytes = self.added_bytes.checked_add(bytes.len()).ok_or_else(|| {
            unsupported(
                "table_style_resource_limit",
                "serialized style byte count overflow",
            )
        })?;
        if next_bytes > MAX_RESOURCE_BYTES {
            return Err(unsupported(
                "table_style_resource_limit",
                "operation would add too many serialized style bytes",
            ));
        }
        self.added += 1;
        self.added_bytes = next_bytes;
        let plan = self.plan(kind)?;
        plan.pending_bytes = plan.pending_bytes.checked_add(bytes.len()).ok_or_else(|| {
            unsupported("table_style_resource_limit", "style byte count overflow")
        })?;
        plan.pending.push(Pending {
            id,
            bytes,
            canonical,
        });
        Ok(())
    }

    fn canonical_index(&mut self, kind: Kind) -> Result<&CanonicalIndex> {
        let _ = self.plan(kind)?;
        let already = match kind {
            Kind::BorderFill => {
                return Err(unsupported(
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

    fn reuse_canonical(&self, kind: Kind, canonical: &[u8]) -> Result<Option<String>> {
        let plan = self.plan_ref(kind)?;
        for pending in &plan.pending {
            if pending.canonical == canonical {
                return Ok(Some(pending.id.clone()));
            }
        }
        let index = match kind {
            Kind::CharPr => self.char_index.as_ref(),
            Kind::ParaPr => self.para_index.as_ref(),
            Kind::BorderFill => None,
        };
        Ok(index.and_then(|i| i.get(canonical).cloned()))
    }

    pub(crate) fn validate_border_fill(&mut self, id: &str) -> Result<()> {
        self.base(Kind::BorderFill, id).map(|_| ())
    }

    pub(crate) fn ensure_border_fill(
        &mut self,
        base: &str,
        color: &str,
        create: bool,
    ) -> Result<String> {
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
            return Err(unsupported(
                self.reason,
                "no existing borderFill matches the requested background and borders",
            ));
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

    pub(crate) fn ensure_char_pr(
        &mut self,
        base: &str,
        bold: Option<bool>,
        height: Option<u32>,
        create: bool,
    ) -> Result<String> {
        let base_el = self.base(Kind::CharPr, base)?;
        // The requested bytes are derived from the borrowed donor first. A
        // self-closing donor is expanded by the same native leaf rules, so it
        // can match an existing definition before cloneability is considered.
        let canonical = char_pr_bytes(&self.doc, base_el, "", bold, height)?;
        let _ = self.canonical_index(Kind::CharPr)?;
        if let Some(id) = self.reuse_canonical(Kind::CharPr, &canonical)? {
            return Ok(id);
        }
        if !create {
            return Err(unsupported(
                self.reason,
                "no existing charPr matches the requested bold/text height",
            ));
        }
        let id = self.allocate(Kind::CharPr)?;
        let bytes = char_pr_bytes(&self.doc, base_el, &id, bold, height)?;
        self.push_pending(Kind::CharPr, id.clone(), bytes, canonical)?;
        Ok(id)
    }

    pub(crate) fn ensure_para_pr(
        &mut self,
        base: &str,
        align: &str,
        create: bool,
    ) -> Result<String> {
        let base_el = self.base(Kind::ParaPr, base)?;
        let canonical = para_pr_bytes(&self.doc, base_el, "", Some(align))?;
        let _ = self.canonical_index(Kind::ParaPr)?;
        if let Some(id) = self.reuse_canonical(Kind::ParaPr, &canonical)? {
            return Ok(id);
        }
        if !create {
            return Err(unsupported(
                self.reason,
                "no existing paraPr matches the requested column alignment",
            ));
        }
        let id = self.allocate(Kind::ParaPr)?;
        let bytes = para_pr_bytes(&self.doc, base_el, &id, Some(align))?;
        self.push_pending(Kind::ParaPr, id.clone(), bytes, canonical)?;
        Ok(id)
    }

    /// Apply all pending additions to the independent expected state. The
    /// caller's candidate still has to match every byte of this derived state.
    pub(crate) fn finish(self, state: &mut PackageState) -> Result<()> {
        let mut cuts = Vec::new();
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
            let end = plan
                .end
                .ok_or_else(|| fail("header definition list is self-closing"))?;
            let declared = plan
                .declared_count
                .ok_or_else(|| fail("header definition list has no itemCnt"))?;
            if declared != plan.defs.len() {
                return Err(fail("header definition itemCnt mismatch"));
            }
            let count_span = plan
                .count_span
                .ok_or_else(|| fail("header definition itemCnt span missing"))?;
            let next = declared
                .checked_add(plan.pending.len())
                .ok_or_else(|| fail("header itemCnt overflow"))?;
            cuts.push((count_span, next.to_string().into_bytes()));
            let mut bytes = Vec::with_capacity(plan.pending_bytes);
            for pending in plan.pending {
                bytes.extend_from_slice(&pending.bytes);
            }
            cuts.push((end..end, bytes));
        }
        if cuts.is_empty() {
            return Ok(());
        }
        cuts.sort_by_key(|(r, _)| (r.start, r.end));
        change(state, &self.entry, &self.doc, cuts)
    }
}
