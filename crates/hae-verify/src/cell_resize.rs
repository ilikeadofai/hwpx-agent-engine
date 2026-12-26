//! Independent verifier for `cell.setText` paragraph-count resize.
//!
//! The proof is deliberately split into recognition phases rather than a
//! second copy of the editor's byte generator:
//!
//! 1. an independent source-eligibility walk (ownership, exactly one
//!    `hp:subList`, comments/PIs/CDATA, direct `hp:t`, nested `hp:p`,
//!    literal/encoded controls, foreign elements, unknown `hp:t` attributes,
//!    inline spacing and non-selected-run metadata that would otherwise be
//!    dropped);
//! 2. ownership/top-level and enclosing-table preflight before any expected
//!    state changes;
//! 3. a candidate recognition pass over the *untrusted candidate*: raw bytes
//!    outside the target cell, the cell's geometry children, every result
//!    paragraph's donor start tags minus only the native `id`, its run shape,
//!    ref/props and text, plus a complete/independent remap check;
//! 4. an independently derived expected package used as a second witness; the
//!    final `verify_inner` comparison is still exact package equality.
//!
//! The verifier consumes no editor plan, node id or node-set declaration and
//! has no `hae-model`/`hae-edit` dependency. Only the common XML primitives
//! (`XmlDoc`, `Item`, `escape_text`, `stable_path`) are shared. What this
//! catches: an editor/candidate divergence in eligibility, ownership,
//! provenance attributes, result text shape, native-id stripping, duplicate
//! ids, target-cell geometry, remap completeness and every byte outside the
//! target cell. What it cannot catch: a mistake in the normative SPEC itself
//! shared by both implementations, native Hancom layout/print semantics, or a
//! package/model identity rule enforced only by `hae-model` outside this XML
//! contract.
use crate::paragraph_structure::Remap;
use crate::{change, fail, hp, unsupported, Splice};
use hae_diag::Result;
use hae_package::PackageState;
use hae_xml::{escape_text, is_xml_char, Item, XmlDoc};
use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};

/// How much of the untrusted candidate this step can check before the
/// expected state is changed. `Strict` is used when no later request touches
/// the same entry; `Structural` is used for a later step in the same batch and
/// keeps provenance/shape checks while leaving text and outside bytes to the
/// later step's derivation and the final exact package comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CandidateMode {
    Skip,
    Strict,
    Structural,
}

/// Same request bounds as the editor; duplicated deliberately.
const LIMIT: usize = 1024;
const BYTE_LIMIT: usize = 8 * 1024 * 1024;

pub(crate) struct Outcome {
    pub remap: Remap,
    /// Stable path of the enclosing `hp:tbl`.
    pub table: Vec<usize>,
}

fn source_unsupported(what: &str) -> hae_diag::EngineError {
    unsupported(format!("resize source is unsupported: {what}"))
        .with_reason("resize_source_unsupported")
}

fn source_reason(reason: &'static str, what: &str) -> hae_diag::EngineError {
    unsupported(format!("resize source is unsupported: {what}")).with_reason(reason)
}

fn candidate_reason(reason: &'static str, what: &str) -> hae_diag::EngineError {
    fail(format!("resize candidate provenance mismatch: {what}")).with_reason(reason)
}

/// Concrete visibility criterion. Whitespace and the documented
/// default-ignorable subset never count as visible text.
fn zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

fn visible(c: char) -> bool {
    !c.is_whitespace() && !zero_width(c)
}

pub(crate) fn text_visible(d: &XmlDoc, t: usize) -> bool {
    d.el(t)
        .items
        .iter()
        .filter_map(|item| item.text())
        .flat_map(|text| text.chars())
        .any(visible)
}

/// Raw start tag with only the unqualified native `id` removed. A namespaced
/// `x:id`/`xml:id` is not the native attribute and is retained.
fn start_tag_without_native_id(d: &XmlDoc, el: usize) -> Vec<u8> {
    let start = d.el(el).start.clone();
    let mut raw = d.raw(start.clone()).to_vec();
    if let Some(a) = d.el(el).attr("id") {
        let (mut from, mut to) = (a.span.start - start.start, a.span.end - start.start);
        if from > 0 && raw[from - 1].is_ascii_whitespace() {
            from -= 1;
        } else if to < raw.len() && raw[to].is_ascii_whitespace() {
            to += 1;
        }
        raw.drain(from..to);
    }
    raw
}

/// A start tag without its `>` or `/>` terminator.
fn open_tag_attributes(tag: &[u8]) -> &[u8] {
    let tag = tag.strip_suffix(b">").unwrap_or(tag);
    tag.strip_suffix(b"/").unwrap_or(tag).trim_ascii_end()
}

/// Validate the owned structure of one paragraph. Element grammar is
/// positional, not a flat allowlist: direct `hp:t`, nested `hp:p`, a second
/// `hp:t` in one run and inline spacing elements are all refused because the
/// rebuild would not preserve them.
fn validate_paragraph(d: &XmlDoc, p: usize) -> Result<()> {
    for i in std::iter::once(p).chain(d.descendants(p)) {
        let e = d.el(i);
        if !hp(e, &e.local) {
            return Err(source_unsupported(&format!("foreign element {}", e.qname)));
        }
        if e.local == "tbl" {
            return Err(source_unsupported("nested table"));
        }
        if e.local == "p" && i != p {
            return Err(source_unsupported("nested hp:p"));
        }
        let allowed = if i == p {
            true
        } else {
            match e.parent.map(|parent| d.el(parent)) {
                Some(parent) if parent.local == "p" => {
                    matches!(e.local.as_str(), "run" | "linesegarray")
                }
                Some(parent) if parent.local == "run" => e.local == "t",
                Some(parent) if parent.local == "linesegarray" => e.local == "lineseg",
                _ => false,
            }
        };
        if !allowed {
            return Err(source_unsupported(&format!(
                "element {} at this position",
                e.qname
            )));
        }
        if e.local == "t" {
            if !e.attrs.is_empty() {
                return Err(source_unsupported("hp:t attributes"));
            }
            for item in &e.items {
                match item {
                    Item::Text { text, .. } | Item::Ref { text, .. } => {
                        if let Some(c) = text.chars().find(|c| matches!(c, '\t' | '\n' | '\r')) {
                            return Err(source_unsupported(&format!(
                                "literal/encoded text control U+{:04X}",
                                c as u32
                            )));
                        }
                    }
                    Item::CData { .. } => return Err(source_unsupported("CDATA in hp:t")),
                    Item::Comment(_) => return Err(source_unsupported("comment in hp:t")),
                    Item::Pi(_) => return Err(source_unsupported("processing instruction")),
                    Item::Element(_) => {
                        return Err(source_unsupported("element inside hp:t"));
                    }
                }
            }
        } else {
            for item in &e.items {
                match item {
                    Item::Element(_) => {}
                    Item::Text { text, .. } if text.chars().all(char::is_whitespace) => {}
                    Item::Text { .. } => {
                        return Err(source_unsupported("text outside hp:t"));
                    }
                    Item::Ref { .. } => {
                        return Err(source_unsupported("entity reference outside hp:t"));
                    }
                    Item::CData { .. } => return Err(source_unsupported("CDATA")),
                    Item::Comment(_) => return Err(source_unsupported("comment")),
                    Item::Pi(_) => return Err(source_unsupported("processing instruction")),
                }
            }
        }
    }
    let mut runs = 0usize;
    for &c in &d.el(p).children {
        if !hp(d.el(c), "run") {
            continue;
        }
        runs += 1;
        let texts = d
            .el(c)
            .children
            .iter()
            .filter(|&&t| hp(d.el(t), "t"))
            .count();
        if texts > 1 {
            return Err(source_unsupported("more than one hp:t in one run"));
        }
    }
    if runs == 0 {
        return Err(source_unsupported("paragraph has no run"));
    }
    // The donor policy keeps only the selected run's start tag and text.
    // `charPrIDRef`/native `id` on other runs are the documented intended
    // difference; every other attribute would be an explicit silent drop.
    let selected = select_run(d, p)?;
    for &c in &d.el(p).children {
        if !hp(d.el(c), "run") || c == selected {
            continue;
        }
        for a in &d.el(c).attrs {
            let intentionally_dropped =
                a.ns.is_none() && (a.local == "id" || a.local == "charPrIDRef");
            if !intentionally_dropped {
                return Err(source_reason(
                    "resize_source_nonselected_attribute",
                    &format!("non-selected run {} carries {}", d.el(c).qname, a.qname),
                ));
            }
        }
    }
    Ok(())
}

/// Mirror the editor's top-level/section ownership gate before any expected
/// state changes: the cell's top-level owner must be an `hp:p` direct child of
/// the section root, and an enclosing `hp:tbl` must already exist in the
/// source. This closes the review reproducer where the table lookup happened
/// only after the verifier had already spliced its expected copy.
fn validate_ownership(d: &XmlDoc, tc: usize) -> Result<()> {
    let root = d.root();
    let top = d
        .ancestors(tc)
        .find(|&a| d.el(a).parent == Some(root))
        .unwrap_or(tc);
    if !hp(d.el(top), "p") {
        return Err(source_reason(
            "resize_source_ownership",
            "cell's top-level owner is not a body hp:p",
        ));
    }
    if !d.ancestors(tc).any(|i| hp(d.el(i), "tbl")) {
        return Err(source_reason(
            "resize_source_ownership",
            "cell has no enclosing hp:tbl in the source",
        ));
    }
    Ok(())
}

/// Validate the target cell and return its subList plus structural paragraph
/// elements.
fn validate_cell(d: &XmlDoc, tc: usize, paragraphs: &[String]) -> Result<(usize, Vec<usize>)> {
    if !hp(d.el(tc), "tc") {
        return Err(source_reason(
            "resize_source_ownership",
            "cell target is not hp:tc",
        ));
    }
    validate_ownership(d, tc)?;
    if d.ancestors(tc).any(|i| hp(d.el(i), "tc")) {
        return Err(source_unsupported("nested cell"));
    }
    let sublists: Vec<usize> = d
        .el(tc)
        .children
        .iter()
        .copied()
        .filter(|&c| hp(d.el(c), "subList"))
        .collect();
    if sublists.len() != 1 {
        return Err(source_unsupported("cell must have exactly one hp:subList"));
    }
    let sublist = sublists[0];
    for item in &d.el(sublist).items {
        match item {
            Item::Element(i) if hp(d.el(*i), "p") => {}
            Item::Element(_) => {
                return Err(source_unsupported("non-paragraph subList child"));
            }
            Item::Text { text, .. } if text.chars().all(char::is_whitespace) => {}
            Item::Text { .. } => return Err(source_unsupported("text in hp:subList")),
            Item::Ref { .. } => return Err(source_unsupported("reference in hp:subList")),
            Item::CData { .. } => return Err(source_unsupported("CDATA in hp:subList")),
            Item::Comment(_) => return Err(source_unsupported("comment in hp:subList")),
            Item::Pi(_) => return Err(source_unsupported("processing instruction in hp:subList")),
        }
    }
    if d.descendants(tc).any(|i| hp(d.el(i), "tbl")) {
        return Err(source_unsupported("nested table"));
    }
    let children = crate::logical_children(d, sublist);
    if children.is_empty() {
        return Err(source_unsupported("cell has no paragraphs"));
    }
    for &el in &children {
        if !hp(d.el(el), "p") {
            return Err(source_unsupported("subList has a non-paragraph child"));
        }
        validate_paragraph(d, el)?;
    }
    let paragraph_elements = d.descendants(tc).filter(|&i| hp(d.el(i), "p")).count();
    if paragraph_elements != children.len() {
        return Err(source_unsupported(
            "paragraphs outside the single hp:subList",
        ));
    }
    if paragraphs.is_empty() {
        return Err(fail("a cell must keep at least one paragraph"));
    }
    Ok((sublist, children))
}

fn select_run(d: &XmlDoc, p: usize) -> Result<usize> {
    let mut first = None;
    for &c in &d.el(p).children {
        if !hp(d.el(c), "run") {
            continue;
        }
        first.get_or_insert(c);
        let texts: Vec<usize> = d
            .el(c)
            .children
            .iter()
            .copied()
            .filter(|&t| hp(d.el(t), "t"))
            .collect();
        if texts.len() > 1 {
            return Err(source_unsupported("more than one hp:t in one run"));
        }
        if texts.len() == 1 && text_visible(d, texts[0]) {
            return Ok(c);
        }
    }
    first.ok_or_else(|| source_unsupported("paragraph has no run"))
}

fn qname_for_text(run_qname: &str) -> String {
    match run_qname.split_once(':') {
        Some((prefix, _)) => format!("{prefix}:t"),
        None => "t".to_string(),
    }
}

struct Provenance {
    p_open: Vec<u8>,
    p_qname: String,
    run_open: Vec<u8>,
    run_qname: String,
    text_qname: String,
    run_self_closing: bool,
}

fn provenance(d: &XmlDoc, p: usize) -> Result<Provenance> {
    if d.el(p).end.is_none() {
        return Err(source_unsupported("self-closing template paragraph"));
    }
    let run = select_run(d, p)?;
    let p_qname = d.el(p).qname.clone();
    let run_qname = d.el(run).qname.clone();
    Ok(Provenance {
        p_open: start_tag_without_native_id(d, p),
        p_qname,
        run_open: start_tag_without_native_id(d, run),
        text_qname: qname_for_text(&run_qname),
        run_qname,
        run_self_closing: d.el(run).end.is_none(),
    })
}

fn result_len(p: &Provenance, text: &str) -> usize {
    let escaped = escape_text(text).len();
    let tag = p.text_qname.len();
    let run_close = p.run_qname.len() + 3;
    let para_close = p.p_qname.len() + 3;
    if p.run_self_closing {
        p.p_open.len()
            + p.run_open.len().saturating_sub(2)
            + if text.is_empty() {
                2
            } else {
                1 + (tag + 2) + escaped + (tag + 3) + run_close
            }
            + para_close
    } else {
        p.p_open.len()
            + p.run_open.len()
            + if text.is_empty() {
                run_close
            } else {
                (tag + 2) + escaped + (tag + 3) + run_close
            }
            + para_close
    }
}

fn render_into(out: &mut Vec<u8>, p: &Provenance, text: &str) {
    out.extend_from_slice(&p.p_open);
    if p.run_self_closing {
        out.extend_from_slice(&p.run_open[..p.run_open.len() - 2]);
        if text.is_empty() {
            out.extend_from_slice(b"/>");
        } else {
            out.extend_from_slice(
                format!(
                    "><{t}>{}</{t}></{r}>",
                    escape_text(text),
                    t = p.text_qname,
                    r = p.run_qname
                )
                .as_bytes(),
            );
        }
    } else {
        out.extend_from_slice(&p.run_open);
        if text.is_empty() {
            out.extend_from_slice(format!("</{}>", p.run_qname).as_bytes());
        } else {
            out.extend_from_slice(
                format!(
                    "<{t}>{}</{t}></{r}>",
                    escape_text(text),
                    t = p.text_qname,
                    r = p.run_qname
                )
                .as_bytes(),
            );
        }
    }
    out.extend_from_slice(format!("</{}>", p.p_qname).as_bytes());
}

fn check_text(s: &str) -> Result<()> {
    if s.chars()
        .any(|c| !is_xml_char(c) || ['\t', '\n', '\r'].contains(&c))
    {
        return Err(fail(
            "cell paragraph resize text must not contain tabs, line breaks or non-XML characters",
        ));
    }
    Ok(())
}

/// Structural provenance assertion on the independently derived expected
/// document. A result paragraph must carry exactly the donor start tags (minus
/// only the native id) and exactly the requested plain text; extra elements or
/// attributes are refused.
fn assert_result_cell(
    d: &XmlDoc,
    tc: usize,
    templates: &BTreeMap<usize, Provenance>,
    donors: &[usize],
    paragraphs: &[String],
    check_content: bool,
) -> Result<()> {
    let sublists: Vec<usize> = d
        .el(tc)
        .children
        .iter()
        .copied()
        .filter(|&c| hp(d.el(c), "subList"))
        .collect();
    if sublists.len() != 1 {
        return Err(fail("result cell lost its single hp:subList"));
    }
    let children = crate::logical_children(d, sublists[0]);
    if children.len() != paragraphs.len() {
        return Err(fail("result cell paragraph count changed"));
    }
    for (i, &el) in children.iter().enumerate() {
        let p = templates
            .get(&donors[i])
            .ok_or_else(|| fail("missing donor provenance"))?;
        if !hp(d.el(el), "p") {
            return Err(fail("result child is not hp:p"));
        }
        if d.el(el).qname != p.p_qname {
            return Err(fail("result paragraph qname changed"));
        }
        if start_tag_without_native_id(d, el) != p.p_open {
            return Err(fail("result paragraph start tag differs from donor"));
        }
        let runs: Vec<usize> = d
            .el(el)
            .children
            .iter()
            .copied()
            .filter(|&c| hp(d.el(c), "run"))
            .collect();
        if runs.len() != 1 || d.el(el).children.len() != 1 {
            return Err(fail("result paragraph lost or added children"));
        }
        for item in &d.el(el).items {
            match item {
                Item::Element(c) if hp(d.el(*c), "run") => {}
                Item::Text { text, .. } if text.chars().all(char::is_whitespace) => {}
                _ => return Err(fail("result paragraph contains extra lexical content")),
            }
        }
        let run = runs[0];
        if check_content {
            for item in &d.el(run).items {
                match item {
                    Item::Element(c) if hp(d.el(*c), "t") => {}
                    Item::Text { text, .. } if text.chars().all(char::is_whitespace) => {}
                    _ => return Err(fail("result run contains extra lexical content")),
                }
            }
        }
        if d.el(run).qname != p.run_qname {
            return Err(fail("result run qname changed"));
        }
        // An empty source run may be self-closing; it is opened when it
        // receives text, so only the attributes have to match.
        if open_tag_attributes(&start_tag_without_native_id(d, run))
            != open_tag_attributes(&p.run_open)
        {
            return Err(fail("result run start tag differs from donor"));
        }
        if check_content {
            let expected_self_closing = p.run_self_closing && paragraphs[i].is_empty();
            if d.el(run).end.is_none() != expected_self_closing {
                return Err(fail("result run self-closing shape changed"));
            }
            let texts: Vec<usize> = d
                .el(run)
                .children
                .iter()
                .copied()
                .filter(|&c| hp(d.el(c), "t"))
                .collect();
            if paragraphs[i].is_empty() {
                if !texts.is_empty() || !d.el(run).items.is_empty() {
                    return Err(fail("empty result paragraph gained text content"));
                }
            } else {
                if texts.len() != 1 {
                    return Err(fail("result run does not have exactly one hp:t"));
                }
                let t = texts[0];
                if d.el(t).qname != p.text_qname || !d.el(t).attrs.is_empty() {
                    return Err(fail("result text element shape changed"));
                }
                let mut decoded = String::new();
                for item in &d.el(t).items {
                    match item {
                        Item::Text { text, .. } | Item::Ref { text, .. } => decoded.push_str(text),
                        Item::CData { .. } => return Err(fail("result text is CDATA")),
                        Item::Comment(_) => return Err(fail("result text contains a comment")),
                        Item::Pi(_) => return Err(fail("result text contains a PI")),
                        Item::Element(_) => return Err(fail("result text contains an element")),
                    }
                }
                if decoded.as_str() != paragraphs[i].as_str() {
                    return Err(fail("result text differs from request"));
                }
            }
        }
    }
    Ok(())
}

/// Reject result paragraph/run native ids. The contract strips the
/// unqualified native `id`; a candidate that keeps one is not provenance, and
/// duplicates are reported with their own reason instead of being hidden by a
/// generic start-tag mismatch.
fn assert_no_native_ids(d: &XmlDoc, tc: usize) -> Result<()> {
    let sublists: Vec<usize> = d
        .el(tc)
        .children
        .iter()
        .copied()
        .filter(|&c| hp(d.el(c), "subList"))
        .collect();
    if sublists.len() != 1 {
        return Err(candidate_reason(
            "resize_candidate_structure",
            "result cell lost its single hp:subList",
        ));
    }
    let mut ids = Vec::new();
    for &p in &crate::logical_children(d, sublists[0]) {
        if !hp(d.el(p), "p") {
            continue;
        }
        if let Some(a) = d.el(p).attr("id") {
            ids.push(a.value.clone());
        }
        for &run in &d.el(p).children {
            if !hp(d.el(run), "run") {
                continue;
            }
            if let Some(a) = d.el(run).attr("id") {
                ids.push(a.value.clone());
            }
        }
    }
    let mut seen = BTreeSet::new();
    for id in &ids {
        if !seen.insert(id.clone()) {
            return Err(candidate_reason(
                "resize_candidate_duplicate_native_id",
                &format!("duplicate native id {id:?} in a result paragraph"),
            ));
        }
    }
    if let Some(id) = ids.first() {
        return Err(candidate_reason(
            "resize_candidate_native_id",
            &format!("result paragraph kept native id {id:?}"),
        ));
    }
    Ok(())
}

/// Raw cell bytes outside its single `hp:subList`, including geometry
/// children, whitespace and any opaque text the paragraph splice must not
/// touch.
fn cell_outside_sublist_bytes(d: &XmlDoc, tc: usize) -> Result<Vec<u8>> {
    let sublists: Vec<usize> = d
        .el(tc)
        .children
        .iter()
        .copied()
        .filter(|&c| hp(d.el(c), "subList"))
        .collect();
    if sublists.len() != 1 {
        return Err(candidate_reason(
            "resize_candidate_structure",
            "candidate target does not have exactly one hp:subList",
        ));
    }
    let sub = sublists[0];
    let bytes: &[u8] = d.bytes();
    let cell_end = d
        .el(tc)
        .end
        .as_ref()
        .map_or(d.el(tc).start.end, |e| e.start);
    let mut out = Vec::new();
    out.extend_from_slice(&bytes[d.el(tc).start.end..d.el(sub).start.start]);
    out.extend_from_slice(&bytes[d.el(sub).outer().end..cell_end]);
    Ok(out)
}

/// Bytes in `range` with every `hp:linesegarray` element removed. The edit
/// contract intentionally invalidates layout caches outside the edited cell;
/// the candidate precheck therefore compares non-cache bytes, while the final
/// exact expected-package comparison still enforces the one declared cache
/// removal set.
fn bytes_without_lsa(d: &XmlDoc, range: std::ops::Range<usize>) -> Vec<u8> {
    let bytes: &[u8] = d.bytes();
    let mut out = Vec::with_capacity(range.end.saturating_sub(range.start));
    let mut pos = range.start;
    for (_, e) in d.iter() {
        let outer = e.outer();
        if outer.start >= range.start && outer.end <= range.end && hp(e, "linesegarray") {
            out.extend_from_slice(&bytes[pos..outer.start]);
            pos = outer.end;
        }
    }
    out.extend_from_slice(&bytes[pos..range.end]);
    out
}

/// Verify the untrusted candidate's target cell before the expected state is
/// touched. `Strict` also proves unchanged non-cache bytes outside the target
/// cell and the exact requested text; `Structural` keeps donor/run/ref shape
/// when a later batch step may legally change text or outside bytes.
#[allow(clippy::too_many_arguments)]
fn verify_candidate_cell(
    source: &XmlDoc,
    source_tc: usize,
    candidate: &XmlDoc,
    candidate_tc: usize,
    templates: &BTreeMap<usize, Provenance>,
    donors: &[usize],
    paragraphs: &[String],
    mode: CandidateMode,
) -> Result<()> {
    if !hp(candidate.el(candidate_tc), "tc") {
        return Err(candidate_reason(
            "resize_candidate_structure",
            "candidate target is not hp:tc",
        ));
    }
    if candidate.el(candidate_tc).qname != source.el(source_tc).qname {
        return Err(candidate_reason(
            "resize_candidate_structure",
            "candidate target qname changed",
        ));
    }
    if candidate.raw(candidate.el(candidate_tc).start.clone())
        != source.raw(source.el(source_tc).start.clone())
    {
        return Err(candidate_reason(
            "resize_candidate_cell_geometry",
            "candidate cell start tag changed",
        ));
    }
    let source_other = cell_outside_sublist_bytes(source, source_tc)?;
    let candidate_other = cell_outside_sublist_bytes(candidate, candidate_tc)?;
    if source_other != candidate_other {
        return Err(candidate_reason(
            "resize_candidate_cell_geometry",
            "candidate cell bytes outside hp:subList changed",
        ));
    }
    let source_sublist = source
        .el(source_tc)
        .children
        .iter()
        .copied()
        .find(|&c| hp(source.el(c), "subList"))
        .expect("cell_outside_sublist_bytes checked one subList");
    let candidate_sublist = candidate
        .el(candidate_tc)
        .children
        .iter()
        .copied()
        .find(|&c| hp(candidate.el(c), "subList"))
        .expect("cell_outside_sublist_bytes checked one subList");
    if source.raw(source.el(source_sublist).start.clone())
        != candidate.raw(candidate.el(candidate_sublist).start.clone())
    {
        return Err(candidate_reason(
            "resize_candidate_cell_geometry",
            "candidate hp:subList start tag changed",
        ));
    }
    if mode == CandidateMode::Strict {
        let source_region = source.el(source_tc).outer();
        let candidate_region = candidate.el(candidate_tc).outer();
        let source_prefix = bytes_without_lsa(source, 0..source_region.start);
        let candidate_prefix = bytes_without_lsa(candidate, 0..candidate_region.start);
        let source_suffix = bytes_without_lsa(source, source_region.end..source.bytes().len());
        let candidate_suffix =
            bytes_without_lsa(candidate, candidate_region.end..candidate.bytes().len());
        if source_prefix != candidate_prefix || source_suffix != candidate_suffix {
            return Err(candidate_reason(
                "resize_candidate_outside_bytes",
                "candidate changed non-cache bytes outside the target cell",
            ));
        }
    }
    assert_result_cell(
        candidate,
        candidate_tc,
        templates,
        donors,
        paragraphs,
        mode == CandidateMode::Strict,
    )
    .map_err(|e| {
        if e.reason().is_some() {
            e
        } else {
            e.with_reason("resize_candidate_provenance")
        }
    })?;
    assert_no_native_ids(candidate, candidate_tc)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check(
    state: &mut PackageState,
    entry: &str,
    d: &XmlDoc,
    tc: usize,
    paragraphs: &[String],
    allow_count_change: bool,
    sources: Option<&[usize]>,
    candidate: Option<&XmlDoc>,
    candidate_mode: CandidateMode,
) -> Result<Outcome> {
    if !allow_count_change {
        return Err(source_unsupported(
            "paragraphSources requires allowParagraphCountChange=true",
        ));
    }
    if paragraphs.len() > LIMIT {
        return Err(fail("cell paragraph count must be 1..=1024"));
    }
    let (sublist, children) = validate_cell(d, tc, paragraphs)?;
    let before = children.len();
    let donors: Vec<usize> = match sources {
        Some(s) => {
            if s.len() != paragraphs.len() {
                return Err(fail(
                    "paragraphSources must have one entry per result paragraph",
                ));
            }
            for (i, &donor) in s.iter().enumerate() {
                if donor >= before {
                    return Err(fail(format!(
                        "paragraphSources[{i}]={donor} is outside the original cell paragraph list"
                    )));
                }
            }
            s.to_vec()
        }
        None => (0..paragraphs.len())
            .map(|i| i.min(before.saturating_sub(1)))
            .collect(),
    };
    for value in paragraphs {
        check_text(value)?;
    }
    let mut templates: BTreeMap<usize, Provenance> = BTreeMap::new();
    for &donor in &donors {
        if let Entry::Vacant(slot) = templates.entry(donor) {
            slot.insert(provenance(d, children[donor])?);
        }
    }
    let mut total = 0usize;
    for (i, value) in paragraphs.iter().enumerate() {
        let p = templates.get(&donors[i]).expect("provenance built");
        total = total
            .checked_add(result_len(p, value))
            .ok_or_else(|| fail("cell paragraph resize size overflow"))?;
    }
    if total > BYTE_LIMIT {
        return Err(fail(format!(
            "cell paragraph resize would synthesize {total} bytes (limit {BYTE_LIMIT})"
        )));
    }
    if before.saturating_mul(8) > BYTE_LIMIT {
        return Err(fail("cell paragraph resize remap is too large to verify"));
    }
    let region = d.el(children[0]).outer().start
        ..d.el(*children.last().expect("cell has a paragraph"))
            .outer()
            .end;
    let before_bytes = state
        .get(entry)
        .cloned()
        .ok_or_else(|| fail(format!("missing entry {entry}")))?;
    let expected_end = region.start + total;
    let mut replacement = Vec::with_capacity(total);
    for (i, value) in paragraphs.iter().enumerate() {
        render_into(
            &mut replacement,
            templates.get(&donors[i]).expect("provenance built"),
            value,
        );
    }
    if replacement.len() != total {
        return Err(fail("cell paragraph resize byte accounting drifted"));
    }
    let candidate = candidate.filter(|_| candidate_mode != CandidateMode::Skip);
    if let Some(candidate) = candidate {
        match crate::at(candidate, &d.path(tc)) {
            Ok(candidate_tc) => verify_candidate_cell(
                d,
                tc,
                candidate,
                candidate_tc,
                &templates,
                &donors,
                paragraphs,
                candidate_mode,
            )?,
            Err(_) if candidate_mode == CandidateMode::Strict => {
                return Err(candidate_reason(
                    "resize_candidate_structure",
                    "candidate target cell path is missing",
                ));
            }
            // A later structural batch step moved the cell; the later step's
            // derivation and the final exact package comparison still
            // constrain it. Do not reject a valid batch here.
            Err(_) => {}
        }
    }
    // The enclosing table is resolved from the pre-change source, before any
    // expected splice. `validate_ownership` already proved it exists.
    let table = d
        .ancestors(tc)
        .find(|&i| hp(d.el(i), "tbl"))
        .map(|t| crate::stable_path(d, t))
        .ok_or_else(|| {
            source_reason(
                "resize_source_ownership",
                "cell has no enclosing table before change",
            )
        })?;
    let cuts: Vec<Splice> = vec![(region.clone(), replacement)];
    change(state, entry, d, cuts)?;
    let after_bytes = state
        .get(entry)
        .ok_or_else(|| fail(format!("missing changed entry {entry}")))?;
    // The replacement usually has a different length, so the untouched suffix
    // starts at a different offset in the new bytes.
    if before_bytes.get(..region.start) != after_bytes.get(..region.start)
        || before_bytes.get(region.end..) != after_bytes.get(expected_end..)
    {
        return Err(fail(
            "cell paragraph resize changed raw bytes outside the target range",
        ));
    }
    let new_doc = XmlDoc::parse(after_bytes.clone())?;
    let new_tc = crate::at(&new_doc, &d.path(tc))?;
    assert_result_cell(&new_doc, new_tc, &templates, &donors, paragraphs, true)?;
    let mut used = BTreeSet::new();
    let mut map: Vec<Option<usize>> = vec![None; before];
    for (i, &donor) in donors.iter().enumerate() {
        if used.insert(donor) {
            map[donor] = Some(i);
        }
    }
    let scope = crate::stable_path(d, sublist);
    Ok(Outcome {
        remap: Remap::new(scope, map),
        table,
    })
}
