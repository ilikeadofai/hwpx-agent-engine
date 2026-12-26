//! Layout map (PROPOSED, UNCOMPILED prototype r2): rendered page → existing nodeId.
//!
//! This revision replaces the r1 blanket `partialParagraph` exemption and its
//! one-sided page check. It consumes the independent render-tree evidence kept
//! by [`crate::pages`] and requires two-sided agreement before publishing a
//! page. Nothing is inferred from text: nodeIds are the document's own ids and
//! the reverse lookup is by id only.
//!
//! Rules (all fail closed):
//!
//! * A paragraph with dump line placements is mapped only when the render
//!   tree's own consistent `TextLine` pages equal the dump pages exactly, its
//!   render text equals the node text (or a source-supported generated number
//!   prefix + node text), and its line ranges tile `[0, total)`.
//! * A paragraph without a dump line placement is page-only only when the dump
//!   object pages and the render object pages for its host agree, and
//!   `PageInfo` names exactly those pages. A stray `TextLine` owned by another
//!   paragraph cannot add a page.
//! * A line-count check is applied only where it is exact: paragraphs that do
//!   not host an object. Host paragraphs are still mapped by page, with
//!   `lineCountVerified: false`.
//! * Tables and pictures need dump and render object pages to agree; cells must
//!   fit inside a verified parent table.

use crate::pages::{self, PageInfo, SectionStatus, SOURCE};
use hae_model::{Document, Kind, Node};
use hae_package::sha256_hex;
use hae_xml::XmlDoc;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Version of the map semantics; part of the layout identity. Bumped from
/// `layout-map-v1` because the mapping rules (not just the patch) changed.
pub const MAP_VERSION: &str = "layout-map-v2";
/// Every page number in a layout map is 1-based.
pub const PAGE_BASE: u32 = 1;
const SENTINEL: u64 = u64::MAX;

/// What the layout was computed from. Two maps with equal identities were
/// computed from identical bytes by the identical renderer binary and fonts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutIdentity {
    pub map_version: &'static str,
    /// SHA-256 of the exact HWPX snapshot given to the renderer.
    pub input_sha256: String,
    /// SHA-256 of the staged renderer executable (not the version string:
    /// a patched and an unpatched rhwp both report `0.8.7`).
    pub renderer_sha256: String,
    pub renderer_version: String,
    pub renderer_commit: Option<String>,
    /// SHA-256 over the configured font set; `None` if it could not be read.
    pub fonts_hash: Option<String>,
}

/// The layout id of these exact inputs. `document.preview` calls this with the
/// values it already records in `metadata`, so a preview and a layout map of the
/// same snapshot carry the same id. Independent of requested pages, `limit`,
/// `cursor` and PNG/SVG options.
pub fn layout_id_of(
    input_sha256: &str,
    renderer_sha256: &str,
    renderer_version: &str,
    renderer_commit: Option<&str>,
    fonts_hash: Option<&str>,
) -> String {
    let canon = format!(
        "{}|{}|{}|{}|{}|{}",
        MAP_VERSION,
        input_sha256,
        renderer_sha256,
        renderer_version,
        renderer_commit.unwrap_or("-"),
        fonts_hash.unwrap_or("-"),
    );
    format!("lmap-{}", &sha256_hex(canon.as_bytes())[..16])
}

impl LayoutIdentity {
    pub fn layout_id(&self) -> String {
        layout_id_of(
            &self.input_sha256,
            &self.renderer_sha256,
            &self.renderer_version,
            self.renderer_commit.as_deref(),
            self.fonts_hash.as_deref(),
        )
    }
}

/// One placement of one node on one physical page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub node_id: String,
    pub kind: &'static str,
    /// 1-based physical page.
    pub page: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    /// Paragraph lines `[start_line, end_line)` on this page, of `total_lines`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_lines: Option<u32>,
    /// `Some(true/false)` for paragraph line segments. `false` means the
    /// paragraph hosts an object, so its line count is not independently
    /// checkable; the page is still corroborated by the host object.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_count_verified: Option<bool>,
}

/// A node that has no usable page, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unmapped {
    pub node_id: String,
    pub kind: &'static str,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRecord {
    pub page: u32,
    pub section: usize,
    /// rhwp's raw `pageNumber` for this page. NOT a printed page number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rhwp_page_number: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutMap {
    pub layout_id: String,
    pub identity: LayoutIdentity,
    pub source: &'static str,
    pub page_base: u32,
    pub page_count: usize,
    pub sections: Vec<SectionStatus>,
    pub pages: Vec<PageRecord>,
    pub segments: Vec<Segment>,
    pub unmapped: Vec<Unmapped>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup<'a> {
    Mapped(Vec<&'a Segment>),
    Unmapped(&'a Unmapped),
    Unknown,
}

impl LayoutMap {
    pub fn lookup(&self, node_id: &str) -> Lookup<'_> {
        let segs: Vec<&Segment> = self
            .segments
            .iter()
            .filter(|s| s.node_id == node_id)
            .collect();
        if !segs.is_empty() {
            return Lookup::Mapped(segs);
        }
        match self.unmapped.iter().find(|u| u.node_id == node_id) {
            Some(u) => Lookup::Unmapped(u),
            None => Lookup::Unknown,
        }
    }
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Section => "section",
        Kind::Paragraph => "paragraph",
        Kind::Table => "table",
        Kind::Cell => "cell",
        Kind::Picture => "picture",
        Kind::Equation => "equation",
        Kind::Opaque => "opaque",
    }
}

#[derive(Debug, Clone, Copy)]
struct Place {
    page: u32,
    column: u32,
    start: u32,
    end: u32,
    total: u32,
}

#[derive(Debug, Default)]
struct DumpData {
    placed: HashMap<(usize, u64), Vec<Place>>,
    pages: Vec<PageRecord>,
    bad: HashSet<(usize, u64)>,
    /// Object items that name a paragraph as host, keyed by (section, paraIndex).
    hosts: HashMap<(usize, u64), BTreeSet<u32>>,
}

fn valid(v: Option<&Value>) -> Option<u64> {
    v.and_then(Value::as_u64).filter(|&n| n != SENTINEL)
}

fn parse_dump(dump: &Value) -> DumpData {
    let mut out = DumpData::default();
    let dump_pages: &[Value] = dump
        .get("pages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    for (idx, pg) in dump_pages.iter().enumerate() {
        let Some(section) = valid(pg.get("section")) else {
            continue;
        };
        let section = section as usize;
        let page = idx as u32 + PAGE_BASE;
        out.pages.push(PageRecord {
            page,
            section,
            rhwp_page_number: pg.get("pageNumber").and_then(Value::as_i64),
        });
        for col in pg
            .get("columns")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let column = col.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
            for it in col
                .get("items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let kind = it.get("kind").and_then(Value::as_str).unwrap_or("");
                let Some(para) = valid(it.get("paraIndex")) else {
                    continue;
                };
                if kind == "fullParagraph" || kind == "partialParagraph" {
                    let total = it
                        .get("lineSegs")
                        .and_then(|l| l.get("count"))
                        .and_then(Value::as_u64);
                    let (start, end) = if kind == "fullParagraph" {
                        (Some(0), total)
                    } else {
                        (
                            it.get("startLine").and_then(Value::as_u64),
                            it.get("endLine").and_then(Value::as_u64),
                        )
                    };
                    match (start, end, total) {
                        (Some(s), Some(e), Some(t)) if s < e && e <= t && t <= u32::MAX as u64 => {
                            out.placed.entry((section, para)).or_default().push(Place {
                                page,
                                column,
                                start: s as u32,
                                end: e as u32,
                                total: t as u32,
                            });
                        }
                        // An empty paragraph (zero lines) occupies its page but
                        // has no line range.
                        (Some(0), Some(0), Some(0)) => {
                            out.placed.entry((section, para)).or_default().push(Place {
                                page,
                                column,
                                start: 0,
                                end: 0,
                                total: 0,
                            });
                        }
                        _ => {
                            out.bad.insert((section, para));
                        }
                    }
                } else if valid(it.get("controlIndex")).is_some() {
                    out.hosts.entry((section, para)).or_default().insert(page);
                }
            }
        }
    }
    out
}

/// (section, element index) → ordinal among the section root's `hp:p` children,
/// the same numbering `dump-pages` uses for `paraIndex` (see `pages.rs`).
fn top_level_ordinals(doc: &Document) -> HashMap<(usize, usize), u64> {
    let mut m = HashMap::new();
    for (si, entry) in doc.info.sections.iter().enumerate() {
        let Some(xml) = doc.xml.get(entry) else {
            continue;
        };
        let xml: &XmlDoc = xml;
        let mut ord = 0u64;
        for &ch in &xml.el(xml.root()).children {
            if xml.el(ch).local == "p" {
                m.insert((si, ch), ord);
                ord += 1;
            }
        }
    }
    m
}

/// Do these placements tile `[0, total)` without gap or overlap, pages ascending?
fn tiles(places: &[Place]) -> bool {
    let Some(first) = places.first() else {
        return false;
    };
    let total = first.total;
    let mut pos = 0u32;
    let mut last_page = 0u32;
    for p in places {
        if p.total != total || p.start != pos || p.page < last_page {
            return false;
        }
        pos = p.end;
        last_page = p.page;
    }
    pos == total
}

fn one_based(set: &BTreeSet<usize>) -> BTreeSet<u32> {
    set.iter().map(|p| *p as u32 + PAGE_BASE).collect()
}

fn node_para_pr<'a>(doc: &'a Document, n: &Node) -> Option<&'a str> {
    doc.xml
        .get(&n.entry)
        .and_then(|x| x.el(n.el).attr_value("paraPrIDRef"))
}

fn push_segment(
    segments: &mut Vec<(u8, Segment)>,
    id: &str,
    kind: &'static str,
    page: u32,
    column: Option<u32>,
    lines: Option<(u32, u32, u32)>,
    line_count_verified: Option<bool>,
) {
    let (start_line, end_line, total_lines) = match lines {
        Some((s, e, t)) => (Some(s), Some(e), Some(t)),
        None => (None, None, None),
    };
    segments.push((
        if lines.is_some() { 0 } else { 1 },
        Segment {
            node_id: id.to_string(),
            kind,
            page,
            column,
            start_line,
            end_line,
            total_lines,
            line_count_verified,
        },
    ));
}

/// Build the layout map. `info` must come from the same snapshot as `dump`
/// (see `RhwpAdapter::layout_snapshot`); `doc` must be the document that
/// snapshot was taken from, at the same revision.
pub fn build(doc: &Document, info: &PageInfo, dump: &Value, identity: LayoutIdentity) -> LayoutMap {
    let DumpData {
        placed,
        pages: dump_pages,
        bad,
        hosts,
    } = parse_dump(dump);
    let ords = top_level_ordinals(doc);
    let numbering = pages::parse_numbering(doc);
    let expected_numbering = pages::expected_number_counters(doc);
    let no_counters = BTreeMap::new();
    let mut segments: Vec<(u8, Segment)> = Vec::new();
    let mut unmapped: Vec<Unmapped> = Vec::new();

    // Tables and pictures first: cells need a verified parent table.
    let mut verified: HashMap<String, BTreeSet<u32>> = HashMap::new();
    for n in &doc.nodes {
        if !matches!(n.kind, Kind::Table | Kind::Picture) {
            continue;
        }
        let Some(nev) = info.node_evidence.get(&n.id) else {
            continue;
        };
        let dump_pages = one_based(&nev.dump_pages);
        let render_pages = one_based(&nev.render_pages);
        if !dump_pages.is_empty() && dump_pages == render_pages {
            verified.insert(n.id.clone(), dump_pages);
        }
    }

    for n in &doc.nodes {
        let kind = kind_name(n.kind);
        if n.kind == Kind::Section {
            unmapped.push(Unmapped {
                node_id: n.id.clone(),
                kind,
                reason: "section-spans-pages".into(),
            });
            continue;
        }
        let unmap = |reason: &str| Unmapped {
            node_id: n.id.clone(),
            kind,
            reason: reason.to_string(),
        };
        // `PageInfo.nodes` keeps the legacy R7 fail-closed semantics: one
        // unprovable partial paragraph makes its whole section unavailable to
        // `page_info` consumers. The strict layout map is per node instead, so
        // only document-wide/section-structural reasons gate a node here.
        // A paragraph whose own text/page proof fails is refused individually
        // below and cannot blank the other paragraphs in the section.
        let hard_section = info
            .sections
            .get(n.section)
            .and_then(|s| s.reason.as_deref())
            .filter(|r| {
                matches!(
                    *r,
                    "section-missing"
                        | "skipped-element"
                        | "section-out-of-range"
                        | "dump-pages-malformed"
                        | "page-count-mismatch"
                )
            });
        if let Some(reason) = hard_section {
            unmapped.push(unmap(reason));
            continue;
        }
        let Some(nev) = info.node_evidence.get(&n.id) else {
            unmapped.push(unmap("not-in-page-info"));
            continue;
        };
        let dump_pages = one_based(&nev.dump_pages);
        let render_pages = one_based(&nev.render_pages);

        match n.kind {
            Kind::Paragraph => {
                let Some(&ord) = ords.get(&(n.section, n.el)) else {
                    unmapped.push(unmap("nested-paragraph"));
                    continue;
                };
                let key = (n.section, ord);
                let places = placed.get(&key);
                let para = info.evidence.paragraphs.get(&key);
                let rendered = para.map(|p| p.text.as_str()).unwrap_or("");
                let node_text = pages::node_paragraph_text(doc, n).unwrap_or_default();
                let counters = expected_numbering.get(&n.id).unwrap_or(&no_counters);
                let text_ok = pages::text_matches_with_counters(
                    &numbering,
                    node_para_pr(doc, n),
                    counters,
                    &node_text,
                    rendered,
                );
                let render_host_pages = para.map(|p| one_based(&p.host_pages)).unwrap_or_default();
                let dump_host_pages = hosts.get(&key).cloned().unwrap_or_default();
                // Host evidence is two-sided: the render tree and dump-pages
                // must name exactly the same host pages. A dump-only object
                // host is not enough to place an otherwise empty paragraph.
                let host_pages_agree = render_host_pages == dump_host_pages;
                let all_host_pages: BTreeSet<u32> =
                    render_host_pages.union(&dump_host_pages).copied().collect();
                if bad.contains(&key) {
                    unmapped.push(unmap("bad-line-range"));
                    continue;
                }
                if !text_ok {
                    unmapped.push(unmap("text-evidence-mismatch"));
                    continue;
                }
                if let Some(places) = places.filter(|p| !p.is_empty()) {
                    let dump_line_pages: BTreeSet<u32> = places.iter().map(|p| p.page).collect();
                    let render_evidence_pages = if render_pages.is_empty() {
                        if all_host_pages.is_empty() {
                            unmapped.push(unmap("render-evidence-missing"));
                            continue;
                        }
                        if !host_pages_agree {
                            unmapped.push(unmap("host-page-disagree"));
                            continue;
                        }
                        all_host_pages.clone()
                    } else {
                        render_pages.clone()
                    };
                    if dump_line_pages != render_evidence_pages {
                        unmapped.push(unmap("dump-render-disagree"));
                        continue;
                    }
                    if !render_host_pages.is_empty()
                        && !dump_host_pages.is_empty()
                        && render_host_pages != dump_host_pages
                    {
                        unmapped.push(unmap("host-page-disagree"));
                        continue;
                    }
                    if !tiles(places) {
                        unmapped.push(unmap("line-ranges-not-contiguous"));
                        continue;
                    }
                    let line_verified = all_host_pages.is_empty();
                    if line_verified {
                        let bad_count = places.iter().any(|p| {
                            para.and_then(|e| e.line_counts.get(&(p.page as usize - 1)))
                                .copied()
                                .unwrap_or(0)
                                != p.end.saturating_sub(p.start) as usize
                        });
                        if bad_count {
                            unmapped.push(unmap("line-count-disagree"));
                            continue;
                        }
                    }
                    // One segment per page the paragraph touches. A host object
                    // may continue onto pages where the paragraph's own text
                    // line does not; those pages carry no line range.
                    let mut pages: BTreeSet<u32> = dump_line_pages;
                    if host_pages_agree {
                        pages.extend(all_host_pages.iter().copied());
                    }
                    for page in pages {
                        let place = places.iter().find(|p| p.page == page);
                        match place {
                            Some(p) => push_segment(
                                &mut segments,
                                &n.id,
                                kind,
                                page,
                                Some(p.column),
                                Some((p.start, p.end, p.total)),
                                Some(line_verified),
                            ),
                            None => {
                                push_segment(&mut segments, &n.id, kind, page, None, None, None)
                            }
                        }
                    }
                    continue;
                }
                // No dump line placement: only host-backed pages are allowed.
                if all_host_pages.is_empty() {
                    unmapped.push(unmap("no-dump-placement"));
                    continue;
                }
                if render_host_pages != dump_host_pages {
                    unmapped.push(unmap("host-page-disagree"));
                    continue;
                }
                let union_pages: BTreeSet<u32> = dump_pages
                    .union(&render_pages)
                    .copied()
                    .chain(all_host_pages.iter().copied())
                    .collect();
                if union_pages != all_host_pages {
                    unmapped.push(unmap("host-page-disagree"));
                    continue;
                }
                for page in all_host_pages {
                    push_segment(&mut segments, &n.id, kind, page, None, None, None);
                }
            }
            Kind::Table | Kind::Picture => {
                let Some(pages) = verified.get(&n.id) else {
                    let reason = if dump_pages.is_empty() {
                        "no-dump-placement"
                    } else if render_pages.is_empty() {
                        "render-evidence-missing"
                    } else {
                        "dump-render-disagree"
                    };
                    unmapped.push(unmap(reason));
                    continue;
                };
                for page in pages {
                    push_segment(&mut segments, &n.id, kind, *page, None, None, None);
                }
            }
            Kind::Cell => {
                let Some(parent) = n.parent.as_deref() else {
                    unmapped.push(unmap("host-table-unverified"));
                    continue;
                };
                let Some(table_pages) = verified.get(parent) else {
                    unmapped.push(unmap("host-table-unverified"));
                    continue;
                };
                if render_pages.is_empty() {
                    unmapped.push(unmap("render-evidence-missing"));
                    continue;
                }
                // `dump-pages` does not enumerate cells in the recorded public
                // corpus; the cell's address and pages come from the render
                // tree. The parent table is the two-sided proof, so a cell is
                // admitted only when its render pages are a subset of that
                // verified table and any dump cell pages (when present) agree.
                if !dump_pages.is_empty() && dump_pages != render_pages {
                    unmapped.push(unmap("dump-render-disagree"));
                    continue;
                }
                let cell_pages = render_pages;
                if !cell_pages.is_subset(table_pages) {
                    unmapped.push(unmap("host-page-disagree"));
                    continue;
                }
                for page in cell_pages {
                    push_segment(&mut segments, &n.id, kind, page, None, None, None);
                }
            }
            _ => unmapped.push(unmap("unsupported-kind")),
        }
    }

    segments.sort_by_key(|(class, s)| (s.page, *class, s.column.unwrap_or(0)));
    LayoutMap {
        layout_id: identity.layout_id(),
        identity,
        source: SOURCE,
        page_base: PAGE_BASE,
        page_count: info.page_count,
        sections: info.sections.clone(),
        pages: dump_pages,
        segments: segments.into_iter().map(|(_, s)| s).collect(),
        unmapped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::join_pages;
    use hae_diag::Limits;
    use hae_package::create::{create_hwpx, DocumentSpec};

    const DUMP: &str = include_str!("../../../tests/fixtures/layout-map/synth.dump-pages.json");
    const TREES: &str =
        include_str!("../../../tests/fixtures/layout-map/synth.render-trees.reduced.json");
    const EXPECTED: &str = include_str!("../../../tests/fixtures/layout-map/synth.expected.json");

    fn spec_bytes() -> Vec<u8> {
        let filler = "이 문단은 레이아웃 지도 시험을 위한 합성 본문입니다. \
쪽을 넘기기 위해 충분히 긴 문장을 반복합니다. "
            .repeat(6);
        let mut paragraphs = vec!["개요".to_string()];
        paragraphs.extend((0..26).map(|i| format!("가{i} {filler}")));
        paragraphs.push("개요".to_string());
        paragraphs.extend((0..26).map(|i| format!("나{i} {filler}")));
        paragraphs.push("결론".to_string());
        create_hwpx(
            &DocumentSpec {
                title: Some("layout-map-synth".to_string()),
                paragraphs,
            },
            &Limits::default(),
        )
        .unwrap()
    }

    fn identity(input: &str) -> LayoutIdentity {
        LayoutIdentity {
            map_version: MAP_VERSION,
            input_sha256: input.to_string(),
            renderer_sha256: "r".repeat(64),
            renderer_version: "rhwp v0.8.7".to_string(),
            renderer_commit: Some("1a76570".to_string()),
            fonts_hash: Some("f".repeat(64)),
        }
    }

    struct Fx {
        doc: Document,
        dump: Value,
        trees: Vec<Value>,
        expected: Value,
        input_sha: String,
    }

    fn fx() -> Fx {
        let bytes = spec_bytes();
        let input_sha = sha256_hex(&bytes);
        let expected: Value = serde_json::from_str(EXPECTED).unwrap();
        assert_eq!(
            input_sha,
            expected["synthHwpxSha256"].as_str().unwrap(),
            "fixture was rendered from different bytes; regenerate"
        );
        Fx {
            doc: Document::open(bytes, &Limits::default()).unwrap(),
            dump: serde_json::from_str(DUMP).unwrap(),
            trees: serde_json::from_str(TREES).unwrap(),
            expected,
            input_sha,
        }
    }

    fn para_nodes(doc: &Document) -> Vec<&Node> {
        let sections: HashSet<&str> = doc
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::Section)
            .map(|n| n.id.as_str())
            .collect();
        doc.nodes
            .iter()
            .filter(|n| {
                n.kind == Kind::Paragraph
                    && n.parent.as_deref().is_some_and(|p| sections.contains(p))
            })
            .collect()
    }

    fn built(f: &Fx) -> LayoutMap {
        let info = join_pages(&f.doc, &f.trees, &f.dump);
        build(&f.doc, &info, &f.dump, identity(&f.input_sha))
    }

    #[test]
    fn every_paragraph_matches_the_golden_pages_and_lines() {
        let f = fx();
        let map = built(&f);
        let nodes = para_nodes(&f.doc);
        assert_eq!(nodes.len(), 55);
        for (i, n) in nodes.iter().enumerate() {
            let want = f.expected["paragraphs"]
                .as_object()
                .unwrap()
                .get(&i.to_string())
                .unwrap();
            let Lookup::Mapped(segs) = map.lookup(&n.id) else {
                panic!("paragraph {i} unmapped: {:?}", map.lookup(&n.id));
            };
            let want_segs = want["segments"].as_array().unwrap();
            assert_eq!(segs.len(), want_segs.len(), "paragraph {i}");
            for (s, w) in segs.iter().zip(want_segs) {
                assert_eq!(
                    u64::from(s.page),
                    w["page"].as_u64().unwrap(),
                    "paragraph {i}"
                );
                assert_eq!(
                    u64::from(s.start_line.unwrap()),
                    w["startLine"].as_u64().unwrap()
                );
                assert_eq!(
                    u64::from(s.end_line.unwrap()),
                    w["endLine"].as_u64().unwrap()
                );
                assert_eq!(
                    u64::from(s.total_lines.unwrap()),
                    w["totalLines"].as_u64().unwrap()
                );
            }
        }
    }

    #[test]
    fn identical_headings_keep_distinct_ids_and_pages() {
        let f = fx();
        let map = built(&f);
        let nodes = para_nodes(&f.doc);
        let (a, b) = (nodes[0], nodes[27]);
        assert_ne!(a.id, b.id);
        let (Lookup::Mapped(pa), Lookup::Mapped(pb)) = (map.lookup(&a.id), map.lookup(&b.id))
        else {
            panic!("headings must map");
        };
        assert_eq!(pa.iter().map(|s| s.page).collect::<Vec<_>>(), vec![1]);
        assert_eq!(pb.iter().map(|s| s.page).collect::<Vec<_>>(), vec![6]);
    }

    #[test]
    fn split_paragraph_reports_every_page_with_contiguous_lines() {
        let f = fx();
        let map = built(&f);
        let n = para_nodes(&f.doc)[11];
        let Lookup::Mapped(segs) = map.lookup(&n.id) else {
            panic!("unmapped");
        };
        let got: Vec<(u32, u32, u32, u32)> = segs
            .iter()
            .map(|s| {
                (
                    s.page,
                    s.start_line.unwrap(),
                    s.end_line.unwrap(),
                    s.total_lines.unwrap(),
                )
            })
            .collect();
        assert_eq!(got, vec![(2, 0, 1, 8), (3, 1, 8, 8)]);
    }

    #[test]
    fn split_paragraphs_keep_the_section_available_through_render_text() {
        let f = fx();
        let info = join_pages(&f.doc, &f.trees, &f.dump);
        assert!(info.sections[0].available, "{:?}", info.sections[0]);
        assert_eq!(info.counts.unavailable, 0, "{:?}", info.counts);
    }

    #[test]
    fn unknown_id_is_unknown_never_text_matched() {
        let f = fx();
        let map = built(&f);
        assert_eq!(map.lookup("n-doesnotexist"), Lookup::Unknown);
        let section = f
            .doc
            .nodes
            .iter()
            .find(|n| n.kind == Kind::Section)
            .unwrap();
        assert!(
            matches!(map.lookup(&section.id), Lookup::Unmapped(u) if u.reason == "section-spans-pages")
        );
    }

    #[test]
    fn deleted_render_page_is_not_mapped() {
        let f = fx();
        let mut trees = f.trees.clone();
        let body = trees[2]["children"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|c| c["type"] == "Body")
            .unwrap();
        let col = body["children"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|c| c["type"] == "Column")
            .unwrap();
        col["children"].as_array_mut().unwrap().retain(|c| {
            !(c.get("type").and_then(Value::as_str) == Some("TextLine")
                && c.get("pi").and_then(Value::as_u64) == Some(11))
        });
        let info = join_pages(&f.doc, &trees, &f.dump);
        // Legacy PageInfo/R7 semantics still collapse the section for this
        // failed text proof. The strict layout map must not: only p11 lost its
        // render text evidence, so only p11 is refused.
        assert!(!info.sections[0].available, "{:?}", info.sections[0]);
        let map = build(&f.doc, &info, &f.dump, identity(&f.input_sha));
        let nodes = para_nodes(&f.doc);
        let n = nodes[11];
        assert!(
            matches!(map.lookup(&n.id), Lookup::Unmapped(u) if u.reason == "text-evidence-mismatch"),
            "{:?}",
            map.lookup(&n.id)
        );
        let mapped = nodes
            .iter()
            .filter(|n| matches!(map.lookup(&n.id), Lookup::Mapped(_)))
            .count();
        assert_eq!(
            mapped,
            nodes.len() - 1,
            "one failed proof must not unmap the section"
        );
    }

    #[test]
    fn stale_node_text_refuses_only_that_paragraph() {
        let f = fx();
        let mut state = f.doc.state.clone();
        let xml = String::from_utf8(state.get("Contents/section0.xml").unwrap().to_vec()).unwrap();
        let changed = xml.replacen("가10 ", "가10수정 ", 1);
        assert_ne!(changed, xml, "fixture paragraph text not found");
        state.set("Contents/section0.xml", changed.into_bytes().into());
        let doc = f.doc.rebuild(state, vec![]).unwrap();
        let info = join_pages(&doc, &f.trees, &f.dump);
        // Legacy page_info still collapses the section, but the strict map
        // refuses the stale paragraph alone.
        assert!(!info.sections[0].available, "{:?}", info.sections[0]);
        let map = build(&doc, &info, &f.dump, identity(&f.input_sha));
        let nodes = para_nodes(&doc);
        assert!(
            matches!(map.lookup(&nodes[11].id), Lookup::Unmapped(u) if u.reason == "text-evidence-mismatch"),
            "{:?}",
            map.lookup(&nodes[11].id)
        );
        assert_eq!(
            nodes
                .iter()
                .filter(|n| matches!(map.lookup(&n.id), Lookup::Mapped(_)))
                .count(),
            nodes.len() - 1
        );
    }

    #[test]
    fn invalid_partial_interval_is_unmapped() {
        let f = fx();
        let info = join_pages(&f.doc, &f.trees, &f.dump);
        let mut dump = f.dump.clone();
        let item = dump["pages"][1]["columns"][0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .position(|it| {
                it.get("kind").and_then(Value::as_str) == Some("partialParagraph")
                    && it.get("paraIndex").and_then(Value::as_u64) == Some(11)
            })
            .unwrap();
        dump["pages"][1]["columns"][0]["items"][item]["endLine"] = Value::from(0u64);
        let map = build(&f.doc, &info, &dump, identity(&f.input_sha));
        let n = para_nodes(&f.doc)[11];
        assert!(
            matches!(map.lookup(&n.id), Lookup::Unmapped(u) if u.reason == "bad-line-range"),
            "{:?}",
            map.lookup(&n.id)
        );
    }

    #[test]
    fn page_info_union_does_not_satisfy_the_two_sided_page_check() {
        let f = fx();
        let mut info = join_pages(&f.doc, &f.trees, &f.dump);
        let n = para_nodes(&f.doc)[11];
        // Keep the unioned PageInfo pages, but remove page 3 (0-based 2) from
        // the render-only evidence. r1 compared dump against the union and
        // accepted this; r2 must reject it.
        info.node_evidence
            .get_mut(&n.id)
            .unwrap()
            .render_pages
            .remove(&2);
        let map = build(&f.doc, &info, &f.dump, identity(&f.input_sha));
        assert!(
            matches!(map.lookup(&n.id), Lookup::Unmapped(u) if u.reason == "dump-render-disagree"),
            "{:?}",
            map.lookup(&n.id)
        );
    }

    #[test]
    fn dump_only_page_is_not_mapped() {
        let f = fx();
        let info = join_pages(&f.doc, &f.trees, &f.dump);
        let mut dump = f.dump.clone();
        let item = dump["pages"][1]["columns"][0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .position(|it| it["paraIndex"] == 11)
            .unwrap();
        let moved = dump["pages"][1]["columns"][0]["items"][item].clone();
        dump["pages"][1]["columns"][0]["items"]
            .as_array_mut()
            .unwrap()
            .remove(item);
        dump["pages"][3]["columns"][0]["items"]
            .as_array_mut()
            .unwrap()
            .push(moved);
        let map = build(&f.doc, &info, &dump, identity(&f.input_sha));
        let n = para_nodes(&f.doc)[11];
        assert!(
            matches!(map.lookup(&n.id), Lookup::Unmapped(u) if u.reason == "dump-render-disagree"),
            "{:?}",
            map.lookup(&n.id)
        );
    }

    #[test]
    fn non_contiguous_lines_are_rejected() {
        let ok = [
            Place {
                page: 2,
                column: 0,
                start: 0,
                end: 1,
                total: 8,
            },
            Place {
                page: 3,
                column: 0,
                start: 1,
                end: 8,
                total: 8,
            },
        ];
        assert!(tiles(&ok));
        let gap = [
            Place {
                page: 2,
                column: 0,
                start: 0,
                end: 1,
                total: 8,
            },
            Place {
                page: 3,
                column: 0,
                start: 2,
                end: 8,
                total: 8,
            },
        ];
        assert!(!tiles(&gap));
        let back = [
            Place {
                page: 3,
                column: 0,
                start: 0,
                end: 4,
                total: 8,
            },
            Place {
                page: 2,
                column: 0,
                start: 4,
                end: 8,
                total: 8,
            },
        ];
        assert!(!tiles(&back));
    }

    const PA_DUMP: &str =
        include_str!("../../../tests/fixtures/layout-map/problem-answer-reference.dump-pages.json");
    const PA_TREES: &str = include_str!(
        "../../../tests/fixtures/layout-map/problem-answer-reference.render-trees.reduced.json"
    );
    const ANCHOR_DUMP: &str =
        include_str!("../../../tests/fixtures/layout-map/anchor_char_height.dump-pages.json");
    const ANCHOR_TREES: &str = include_str!(
        "../../../tests/fixtures/layout-map/anchor_char_height.render-trees.reduced.json"
    );
    const RS_DUMP: &str = include_str!(
        "../../../tests/fixtures/layout-map/research-school-plan-reference.dump-pages.json"
    );
    const RS_TREES: &str = include_str!(
        "../../../tests/fixtures/layout-map/research-school-plan-reference.render-trees.reduced.json"
    );
    const GH_DUMP: &str =
        include_str!("../../../tests/fixtures/layout-map/gyehoek-reference.dump-pages.json");
    const GH_TREES: &str = include_str!(
        "../../../tests/fixtures/layout-map/gyehoek-reference.render-trees.reduced.json"
    );

    fn corpus(name: &str) -> Document {
        let path = format!(
            "{}/../../tests/fixtures/corpus/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        Document::open(std::fs::read(path).unwrap(), &Limits::default()).unwrap()
    }

    #[test]
    fn stray_textline_ownership_keeps_paragraph_zero_on_page_one() {
        let doc = corpus("problem-answer-reference.hwpx");
        let dump: Value = serde_json::from_str(PA_DUMP).unwrap();
        let trees: Vec<Value> = serde_json::from_str(PA_TREES).unwrap();
        let info = join_pages(&doc, &trees, &dump);
        let ev = info.evidence.paragraphs.get(&(0, 0)).expect("p0 evidence");
        assert_eq!(ev.pages, BTreeSet::from([0]));
        assert!(ev.ambiguous_pages.is_empty());
        assert_eq!(
            info.evidence
                .paragraphs
                .get(&(0, 7))
                .unwrap()
                .ambiguous_pages,
            BTreeSet::from([1])
        );
        let map = build(&doc, &info, &dump, identity("pa"));
        let p0 = para_nodes(&doc)[0];
        let Lookup::Mapped(segs) = map.lookup(&p0.id) else {
            panic!("p0 must map: {:?}", map.lookup(&p0.id));
        };
        assert_eq!(segs.iter().map(|s| s.page).collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn runless_textline_pi_is_ambiguous_not_ownership_proof() {
        let f = fx();
        let mut trees = f.trees.clone();
        let body = trees[5]["children"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|c| c["type"] == "Body")
            .unwrap();
        let col = body["children"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|c| c["type"] == "Column")
            .unwrap();
        col["children"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "type": "TextLine", "pi": 11,
                "bbox": {"x": 0, "y": 0, "w": 1, "h": 1},
                "children": []
            }));
        let info = join_pages(&f.doc, &trees, &f.dump);
        let ev = info
            .evidence
            .paragraphs
            .get(&(0, 11))
            .expect("p11 evidence");
        assert_eq!(ev.pages, BTreeSet::from([1, 2]));
        assert!(ev.ambiguous_pages.contains(&5), "{:?}", ev.ambiguous_pages);
        let map = build(&f.doc, &info, &f.dump, identity(&f.input_sha));
        let n = para_nodes(&f.doc)[11];
        let Lookup::Mapped(segs) = map.lookup(&n.id) else {
            panic!("p11 should stay mapped from its real lines");
        };
        assert_eq!(segs.iter().map(|s| s.page).collect::<Vec<_>>(), vec![2, 3]);
    }

    #[test]
    fn research_school_public_map_keeps_the_reviewed_623_14_outcome() {
        let doc = corpus("research-school-plan-reference.hwpx");
        let dump: Value = serde_json::from_str(RS_DUMP).unwrap();
        let trees: Vec<Value> = serde_json::from_str(RS_TREES).unwrap();
        let info = join_pages(&doc, &trees, &dump);
        let map = build(&doc, &info, &dump, identity("rs"));
        let nodes = para_nodes(&doc);
        assert_eq!(nodes.len(), 637);
        let mapped = nodes
            .iter()
            .filter(|n| matches!(map.lookup(&n.id), Lookup::Mapped(_)))
            .count();
        assert_eq!(mapped, 623, "mapped top-level paragraphs");
        let unmapped = nodes.len() - mapped;
        assert_eq!(unmapped, 14, "host-page-disagree empty paragraphs");
        assert_eq!(
            map.unmapped
                .iter()
                .filter(|u| u.reason == "nested-paragraph")
                .count(),
            375
        );
        assert_eq!(
            map.unmapped
                .iter()
                .filter(|u| u.reason == "host-page-disagree")
                .count(),
            14
        );
        let mapped_kind = |kind: &str| {
            map.segments
                .iter()
                .filter(|s| s.kind == kind)
                .map(|s| s.node_id.as_str())
                .collect::<HashSet<_>>()
                .len()
        };
        assert_eq!(mapped_kind("table"), 8);
        assert_eq!(mapped_kind("cell"), 308);
        assert_eq!(mapped_kind("picture"), 4);
        let section15: Vec<_> = nodes.iter().filter(|n| n.section == 15).collect();
        let Lookup::Mapped(segs) = map.lookup(&section15[9].id) else {
            panic!(
                "section 15 p9 must map through the document counter, got {:?}",
                map.lookup(&section15[9].id)
            );
        };
        assert_eq!(segs.iter().map(|s| s.page).collect::<Vec<_>>(), vec![16]);
        assert!(info.sections[15].available);
    }

    #[test]
    fn recorded_inline_pictures_are_recovered_under_textline() {
        let doc = corpus("gyehoek-reference.hwpx");
        let dump: Value = serde_json::from_str(GH_DUMP).unwrap();
        let trees: Vec<Value> = serde_json::from_str(GH_TREES).unwrap();
        let info = join_pages(&doc, &trees, &dump);
        assert_eq!(info.evidence.objects.len(), 25);
        for key in [(0usize, 18u64, 1u64), (0, 49, 0)] {
            assert!(info.evidence.objects.contains_key(&key), "{key:?}");
        }
        let map = build(&doc, &info, &dump, identity("gh"));
        assert_eq!(
            map.unmapped
                .iter()
                .filter(|u| u.reason == "nested-paragraph")
                .count(),
            296
        );
        let doc = corpus("research-school-plan-reference.hwpx");
        let dump: Value = serde_json::from_str(RS_DUMP).unwrap();
        let trees: Vec<Value> = serde_json::from_str(RS_TREES).unwrap();
        let info = join_pages(&doc, &trees, &dump);
        assert_eq!(info.evidence.objects.len(), 12);
        assert!(info.evidence.objects.contains_key(&(12, 9, 0)));
    }

    #[test]
    fn anchor_partial_hosts_are_verified_by_render_text() {
        let doc = corpus("anchor_char_height.hwpx");
        let dump: Value = serde_json::from_str(ANCHOR_DUMP).unwrap();
        let trees: Vec<Value> = serde_json::from_str(ANCHOR_TREES).unwrap();
        let info = join_pages(&doc, &trees, &dump);
        assert!(
            info.sections.iter().all(|s| s.available),
            "{:?}",
            info.sections
        );
        assert_eq!(info.counts.paragraphs, 8);
        for pi in [1u64, 4] {
            let ev = info
                .evidence
                .paragraphs
                .get(&(0, pi))
                .expect("host evidence");
            assert!(!ev.text.is_empty(), "paragraph {pi}");
            assert_eq!(ev.pages, BTreeSet::from([0]), "paragraph {pi}");
        }
        let map = build(&doc, &info, &dump, identity("anchor"));
        for i in [1usize, 4] {
            assert!(matches!(
                map.lookup(&para_nodes(&doc)[i].id),
                Lookup::Mapped(_)
            ));
        }
    }

    #[test]
    fn layout_id_follows_inputs_not_requested_pages() {
        let a = identity(&"a".repeat(64));
        let mut b = a.clone();
        assert_eq!(a.layout_id(), b.layout_id());
        b.input_sha256 = "b".repeat(64);
        assert_ne!(a.layout_id(), b.layout_id());
        let mut c = a.clone();
        c.renderer_sha256 = "c".repeat(64);
        assert_ne!(a.layout_id(), c.layout_id());
        let mut d = a.clone();
        d.fonts_hash = None;
        assert_ne!(a.layout_id(), d.layout_id());
        assert!(a.layout_id().starts_with("lmap-") && a.layout_id().len() == 21);
    }
}
