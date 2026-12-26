//! `document.layoutMap` (PROPOSED, UNCOMPILED prototype): result assembly.
//!
//! Read-only. The map is computed from the open document's current committed
//! snapshot by [`hae_render_rhwp::RhwpAdapter::layout_snapshot`] and is bound to
//! `documentId` + `revision` (so every nodeId in it belongs to the document the
//! caller holds) and to a `layoutId` (input bytes + renderer binary + version +
//! commit + font set; never the requested pages). No PNG/SVG is produced here:
//! this command is independent of the preview payload and of artifact paths.
//!
//! Nothing is truncated silently: mapped segments page with `nextCursor`, the
//! per-node unmapped list pages with `unmappedNextCursor`, group counts are
//! complete, and a request that cannot fit even one item is refused with
//! `RESOURCE_LIMIT`.

use hae_diag::{Code, Diagnostic, EngineError, Limits, Result, Stage};
use hae_model::{Document, Kind};
use hae_package::{sha256_hex, NS_HH};
use hae_render_rhwp::layout_map::{self, LayoutMap, Lookup, Segment, PAGE_BASE};
use hae_render_rhwp::LayoutSnapshotSource;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Most nodeIds one request may ask about.
pub const MAX_NODE_IDS: usize = 500;
/// Most page filters one request may carry.
pub const MAX_PAGE_FILTERS: usize = 100;
pub(crate) const DEFAULT_LIMIT: usize = 200;
pub(crate) const DEFAULT_LINES: bool = true;
const MAX_LIMIT: usize = 500;
/// Entries of the per-node `unmapped` sample returned per response.
const UNMAPPED_CAP: usize = 200;
/// Node ids kept per (kind, reason) group sample.
const UNMAPPED_SAMPLE: usize = 20;
/// Distinct (kind, reason) groups returned; more would be truncated and make
/// `unmappedComplete` false rather than silently claiming completeness.
const MAX_UNMAPPED_GROUPS: usize = 100;
/// Bytes kept free for the cursor and final serialization.
const CURSOR_RESERVE: usize = 256;
const KINDS: [&str; 4] = ["paragraph", "table", "cell", "picture"];

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentLayoutMapParams {
    /// Node kinds to include: `paragraph`, `table`, `cell`, `picture`.
    /// Default `["paragraph"]`, or every kind when `nodeIds` is given.
    #[serde(default)]
    pub kinds: Option<Vec<String>>,
    /// Only segments on these 1-based physical pages (at most 100).
    #[serde(default)]
    pub pages: Option<Vec<u32>>,
    /// Reverse lookup: only these existing nodeIds (at most 500). An id the
    /// document does not have is `TARGET_NOT_FOUND`; text is never searched.
    #[serde(default)]
    pub node_ids: Option<Vec<String>>,
    /// Include `startLine`/`endLine`/`totalLines` on paragraph segments (default true).
    #[serde(default)]
    pub lines: Option<bool>,
    /// `revision:documentId:layoutId:requestDigest:stream:offset` from the
    /// previous reply's `nextCursor` (mapped segments).
    #[serde(default)]
    pub cursor: Option<String>,
    /// The same cursor shape from `unmappedNextCursor` (per-node unmapped list).
    #[serde(default)]
    pub unmapped_cursor: Option<String>,
    /// Segments per reply, 1..=500 (default 200).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Refuse (`VERSION_CONFLICT`, reason `layout_id_mismatch`) unless the
    /// freshly computed layoutId equals this.
    #[serde(default)]
    pub expect_layout_id: Option<String>,
}

fn invalid(msg: impl Into<String>, reason: &str) -> EngineError {
    EngineError::new(Code::InvalidRequest, Stage::Request, msg).with_reason(reason)
}

// ───────────────────────── renderer capability manifest ─────────────────────────

/// What a specific renderer binary is *known* to do with a paragraph flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagState {
    /// Measured: setting the flag left `dump-pages` unchanged for this binary.
    Ignored,
    /// Measured: setting the flag changed pagination for this binary.
    Honored,
    /// No measurement for this binary (the default for every other binary).
    Unverified,
}

impl FlagState {
    fn as_str(self) -> &'static str {
        match self {
            FlagState::Ignored => "ignored",
            FlagState::Honored => "honored",
            FlagState::Unverified => "unverified",
        }
    }
}

/// (renderer executable SHA-256, flag, state). Keyed by binary hash, never by
/// the `--version` string: an unpatched and a patched rhwp both print 0.8.7.
/// Entries are added only together with a repro that exercised that binary.
const KNOWN_BINARIES: &[(&str, &str, FlagState)] = &[
    // Installed baseline rhwp v0.8.7 (runtime 20261105-d71e710b). Measured
    // 2026-11-07 on one synthetic document: keepWithNext on the last paragraph
    // of page 1 produced a byte-identical page/line layout in dump-pages.
    (
        "e91cd25fbf5bd8045371ba3e9bdaa1b05cf7df146d04773e65ec1e99e6cd05a7",
        "keepWithNext",
        FlagState::Ignored,
    ),
];

fn flag_state(renderer_sha256: &str, flag: &str) -> FlagState {
    KNOWN_BINARIES
        .iter()
        .find(|(sha, f, _)| *sha == renderer_sha256 && *f == flag)
        .map_or(FlagState::Unverified, |(_, _, s)| *s)
}

const FLAGS: [&str; 4] = [
    "keepWithNext",
    "keepLines",
    "pageBreakBefore",
    "widowOrphan",
];

/// Paragraph counts per flag: paragraphs whose `paraPrIDRef` points at a
/// `hh:paraPr` whose `hh:breakSetting` has the flag set to `1`.
fn flag_usage(doc: &Document) -> [usize; 4] {
    let mut ids: [HashSet<String>; 4] = Default::default();
    if let Some(header) = doc.header() {
        for (i, e) in header.iter() {
            if !e.is(NS_HH, "paraPr") {
                continue;
            }
            let Some(id) = e.attr_value("id") else {
                continue;
            };
            for d in header.descendants(i) {
                let b = header.el(d);
                if b.local != "breakSetting" {
                    continue;
                }
                for (k, flag) in FLAGS.iter().enumerate() {
                    if matches!(b.attr_value(flag), Some("1") | Some("true")) {
                        ids[k].insert(id.to_string());
                    }
                }
            }
        }
    }
    let mut counts = [0usize; 4];
    for n in doc.nodes.iter().filter(|n| n.kind == Kind::Paragraph) {
        let Some(r) = doc.doc_of(n).el(n.el).attr_value("paraPrIDRef") else {
            continue;
        };
        for (k, set) in ids.iter().enumerate() {
            if set.contains(r) {
                counts[k] += 1;
            }
        }
    }
    counts
}

/// `renderFlags` object and the notes it implies. A note is a warning only for
/// the flags that move content between pages and are not known to be honoured.
fn render_flags(doc: &Document, renderer_sha256: &str) -> (Value, Vec<Value>) {
    let counts = flag_usage(doc);
    let mut obj = serde_json::Map::new();
    let mut notes = Vec::new();
    for (k, flag) in FLAGS.iter().enumerate() {
        let state = flag_state(renderer_sha256, flag);
        obj.insert(
            (*flag).to_string(),
            json!({"paragraphs": counts[k], "renderer": state.as_str()}),
        );
        if counts[k] > 0 && *flag != "widowOrphan" && state != FlagState::Honored {
            let code = if state == FlagState::Ignored {
                "LAYOUT_RENDER_FLAG_IGNORED"
            } else {
                "LAYOUT_RENDER_FLAG_UNVERIFIED"
            };
            notes.push(json!({
                "code": code, "severity": "warning", "flag": flag, "paragraphs": counts[k],
                "message": format!(
                    "{} paragraph(s) set {flag}; this renderer binary is {} to apply it, so \
                     page numbers may differ from Hancom",
                    counts[k],
                    if state == FlagState::Ignored { "measured not" } else { "not verified" }
                ),
            }));
        }
    }
    (Value::Object(obj), notes)
}

// ───────────────────────── cursor ─────────────────────────

fn request_digest(document_id: &str, p: &DocumentLayoutMapParams, node_ids: &[String]) -> String {
    let mut kinds: Vec<&str> = p
        .kinds
        .as_ref()
        .map(|v| v.iter().map(String::as_str).collect())
        .unwrap_or_default();
    kinds.sort_unstable();
    let mut pages: Vec<u32> = p.pages.clone().unwrap_or_default();
    pages.sort_unstable();
    let mut ids: Vec<&str> = node_ids.iter().map(String::as_str).collect();
    ids.sort_unstable();
    let canon = format!(
        "doc={document_id};kinds={kinds:?};pages={pages:?};ids={ids:?};lines={}",
        p.lines.unwrap_or(DEFAULT_LINES)
    );
    sha256_hex(canon.as_bytes())[..16].to_string()
}

/// Digest of the exact output the cursor was issued over. The input-side
/// `layoutId`/request digest cannot detect a renderer that returns a different
/// segment list for the same bytes (nondeterminism, environment drift or a
/// renderer that ignored a filter). Binding this digest to every cursor makes
/// such a change a `VERSION_CONFLICT` instead of silently shifting offsets.
fn output_digest(selected: &[&Segment], unmapped: &[&layout_map::Unmapped]) -> String {
    let mut canon = String::new();
    for s in selected {
        canon.push_str(&format!(
            "s|{}|{}|{}|{}|{}|{}|{}|{}\n",
            s.node_id,
            s.kind,
            s.page,
            s.column.map_or_else(|| "-".into(), |v| v.to_string()),
            s.start_line.map_or_else(|| "-".into(), |v| v.to_string()),
            s.end_line.map_or_else(|| "-".into(), |v| v.to_string()),
            s.total_lines.map_or_else(|| "-".into(), |v| v.to_string()),
            s.line_count_verified
                .map_or_else(|| "-".into(), |v| v.to_string()),
        ));
    }
    for u in unmapped {
        canon.push_str(&format!("u|{}|{}|{}\n", u.node_id, u.kind, u.reason));
    }
    sha256_hex(canon.as_bytes())[..16].to_string()
}

/// Cursor = `revision:documentId:layoutId:requestDigest:outputDigest:stream:offset`.
/// Every part is checked before an offset is used: a changed document,
/// revision, layout, semantic filter or selected output is rejected, never
/// treated as an empty final page.
fn parse_cursor(
    cursor: &str,
    document_id: &str,
    revision: u64,
    layout_id: &str,
    digest: &str,
    output: &str,
    stream: &str,
) -> Result<usize> {
    let mut parts = cursor.splitn(7, ':');
    let (Some(rev), Some(doc), Some(lid), Some(dg), Some(out), Some(st), Some(off)) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(invalid(
            "invalid document.layoutMap cursor format",
            "layout_map_cursor_format",
        ));
    };
    let rev: u64 = rev.parse().map_err(|_| {
        invalid(
            "invalid document.layoutMap cursor revision",
            "layout_map_cursor_format",
        )
    })?;
    if rev != revision {
        return Err(EngineError::new(
            Code::VersionConflict,
            Stage::Query,
            format!("document.layoutMap cursor belongs to revision {rev}, current is {revision}"),
        )
        .with_reason("layout_map_cursor_revision"));
    }
    if doc != document_id {
        return Err(EngineError::new(
            Code::VersionConflict,
            Stage::Query,
            "document.layoutMap cursor belongs to another document",
        )
        .with_reason("layout_map_cursor_document"));
    }
    if lid != layout_id {
        return Err(EngineError::new(
            Code::VersionConflict,
            Stage::Query,
            format!("document.layoutMap cursor was issued for layout {lid}, current is {layout_id}; restart without a cursor"),
        )
        .with_reason("layout_changed"));
    }
    if dg != digest {
        return Err(EngineError::new(
            Code::VersionConflict,
            Stage::Query,
            "document.layoutMap cursor belongs to a different kinds/pages/nodeIds/lines request; restart without a cursor",
        )
        .with_reason("layout_map_cursor_request"));
    }
    if out != output {
        return Err(EngineError::new(
            Code::VersionConflict,
            Stage::Query,
            "document.layoutMap output changed since this cursor was issued (renderer nondeterminism or environment drift); restart without a cursor",
        )
        .with_reason("layout_map_output_changed"));
    }
    if st != stream {
        return Err(invalid(
            "document.layoutMap cursor belongs to the other list",
            "layout_map_cursor_stream",
        ));
    }
    off.parse::<usize>().map_err(|_| {
        invalid(
            "invalid document.layoutMap cursor offset",
            "layout_map_cursor_format",
        )
    })
}

// ───────────────────────── entry points ─────────────────────────

/// Compute the layout of `doc` (at `revision`) and build the command result.
/// `remaining_memory` is the session allowance left after the open document,
/// history and snapshots are charged (same discipline as `equation.measure`).
pub(crate) fn render(
    source: &dyn LayoutSnapshotSource,
    doc: &Document,
    revision: u64,
    p: &DocumentLayoutMapParams,
    limits: &Limits,
    remaining_memory: u64,
) -> Result<(Value, Vec<Diagnostic>)> {
    // Validate before any renderer work.
    let wanted = validate(doc, p)?;
    // Reuse the session source (production: the verified-sandbox adapter with
    // retained fonts) and pass the remaining session allowance explicitly
    // instead of constructing a fresh scoped adapter on every call. Each real
    // renderer run is bounded by the adapter's 60 s deadline and child cleanup;
    // the session currently supplies no per-request CancelToken, so `None` is
    // the honest value here.
    let snap = source.layout_snapshot_with_budget(doc, None, remaining_memory)?;
    let map = layout_map::build(doc, &snap.info, &snap.dump, snap.identity.clone());
    let (flags, notes) = render_flags(doc, &snap.identity.renderer_sha256);
    assemble(
        &doc.document_id,
        revision,
        &map,
        p,
        limits,
        &wanted,
        flags,
        notes,
    )
}

/// Request validation shared by `render` and the tests. Returns the requested
/// nodeIds (empty when none were given).
fn validate(doc: &Document, p: &DocumentLayoutMapParams) -> Result<Vec<String>> {
    if let Some(k) = &p.kinds {
        if k.is_empty() || k.iter().any(|x| !KINDS.contains(&x.as_str())) {
            return Err(invalid(
                "kinds must be a non-empty list of paragraph, table, cell, picture",
                "layout_map_kinds",
            ));
        }
    }
    if let Some(pages) = &p.pages {
        if pages.is_empty() || pages.len() > MAX_PAGE_FILTERS || pages.contains(&0) {
            return Err(invalid(
                "pages must hold 1..=100 one-based page numbers",
                "layout_map_pages",
            ));
        }
    }
    if matches!(p.limit, Some(0)) {
        return Err(invalid("limit must be 1..=500", "layout_map_limit"));
    }
    let ids = p.node_ids.clone().unwrap_or_default();
    if p.node_ids.is_some() && (ids.is_empty() || ids.len() > MAX_NODE_IDS) {
        return Err(invalid(
            "nodeIds must hold 1..=500 ids",
            "layout_map_node_ids",
        ));
    }
    if ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        return Err(invalid(
            "nodeIds must not contain duplicates",
            "layout_map_node_ids",
        ));
    }
    let known: HashSet<&str> = doc.nodes.iter().map(|n| n.id.as_str()).collect();
    let missing: Vec<&String> = ids.iter().filter(|i| !known.contains(i.as_str())).collect();
    if !missing.is_empty() {
        return Err(EngineError::new(
            Code::TargetNotFound,
            Stage::Query,
            format!("{} nodeId(s) are not in this document", missing.len()),
        )
        .with_reason("layout_map_unknown_node")
        .with_detail(json!({ "unknownNodeIds": missing.iter().take(20).collect::<Vec<_>>() })));
    }
    Ok(ids)
}

fn result_limit(limits: &Limits) -> usize {
    // Same budget as document.preview: MCP wraps the JSON in a JSON string, so
    // reserve the worst-case doubling plus request/envelope fields.
    (limits.max_response_bytes / 2)
        .saturating_sub(limits.max_request_bytes.min(limits.max_response_bytes / 4) + 4096)
        as usize
}

fn encoded_len(v: &Value) -> usize {
    serde_json::to_vec(v).map_or(usize::MAX, |b| b.len())
}

fn segment_json(s: &Segment, lines: bool) -> Value {
    let mut v = serde_json::to_value(s).unwrap_or(Value::Null);
    if !lines {
        if let Some(o) = v.as_object_mut() {
            o.remove("startLine");
            o.remove("endLine");
            o.remove("totalLines");
            o.remove("lineCountVerified");
        }
    }
    v
}

/// Pure result assembly (no renderer): testable with a hand-built [`LayoutMap`].
#[allow(clippy::too_many_arguments)]
fn assemble(
    document_id: &str,
    revision: u64,
    map: &LayoutMap,
    p: &DocumentLayoutMapParams,
    limits: &Limits,
    node_ids: &[String],
    render_flags: Value,
    mut notes: Vec<Value>,
) -> Result<(Value, Vec<Diagnostic>)> {
    if let Some(expect) = &p.expect_layout_id {
        if *expect != map.layout_id {
            return Err(EngineError::new(
                Code::VersionConflict,
                Stage::Query,
                format!("expected layout {expect}, computed {}", map.layout_id),
            )
            .with_reason("layout_id_mismatch"));
        }
    }
    let digest = request_digest(document_id, p, node_ids);
    let lines = p.lines.unwrap_or(DEFAULT_LINES);
    let limit = p.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let by_node = !node_ids.is_empty();
    if by_node && p.unmapped_cursor.is_some() {
        return Err(invalid(
            "unmappedCursor is not used with nodeIds; byNode is already exact",
            "layout_map_cursor_stream",
        ));
    }
    let kinds: BTreeSet<&str> = match &p.kinds {
        Some(k) => k.iter().map(String::as_str).collect(),
        None if by_node => KINDS.iter().copied().collect(),
        None => ["paragraph"].into_iter().collect(),
    };
    let id_set: HashSet<&str> = node_ids.iter().map(String::as_str).collect();
    let page_set: Option<HashSet<u32>> = p.pages.as_ref().map(|v| v.iter().copied().collect());

    let selected: Vec<&Segment> = map
        .segments
        .iter()
        .filter(|s| kinds.contains(s.kind))
        .filter(|s| !by_node || id_set.contains(s.node_id.as_str()))
        .filter(|s| page_set.as_ref().is_none_or(|ps| ps.contains(&s.page)))
        .collect();
    let total = selected.len();
    let unmapped_all: Vec<&layout_map::Unmapped> = map
        .unmapped
        .iter()
        .filter(|u| {
            if by_node {
                id_set.contains(u.node_id.as_str())
            } else {
                kinds.contains(u.kind)
            }
        })
        .collect();
    let output = output_digest(&selected, &unmapped_all);
    let offset = match &p.cursor {
        Some(c) => parse_cursor(
            c,
            document_id,
            revision,
            &map.layout_id,
            &digest,
            &output,
            "s",
        )?,
        None => 0,
    };
    let unmapped_offset = match &p.unmapped_cursor {
        Some(c) => parse_cursor(
            c,
            document_id,
            revision,
            &map.layout_id,
            &digest,
            &output,
            "u",
        )?,
        None => 0,
    };
    if offset > total {
        return Err(invalid(
            "document.layoutMap cursor offset is past the end of this request",
            "layout_map_cursor_offset",
        ));
    }
    // Mapping availability is enumerated completely by a bounded group table:
    // one row per (kind, reason) with a count and a small id sample. This keeps
    // `complete` meaningful when hundreds of nested paragraphs are unmapped;
    // per-node ids are paged separately or obtained exactly through `nodeIds`.
    let mut groups: BTreeMap<(String, String), (usize, Vec<String>)> = BTreeMap::new();
    for u in &unmapped_all {
        let e = groups
            .entry((u.kind.to_string(), u.reason.clone()))
            .or_default();
        e.0 += 1;
        if e.1.len() < UNMAPPED_SAMPLE {
            e.1.push(u.node_id.clone());
        }
    }
    let groups_truncated = groups.len() > MAX_UNMAPPED_GROUPS;
    let unmapped_total = unmapped_all.len();
    if unmapped_offset > unmapped_total {
        return Err(invalid(
            "document.layoutMap unmapped cursor offset is past the end of this request",
            "layout_map_cursor_offset",
        ));
    }
    // `byNode` already carries the exact status of every requested id, so its
    // redundant per-node list is not paged; the non-byNode list is.
    let unmapped_limit = if by_node { MAX_NODE_IDS } else { UNMAPPED_CAP };
    let unmapped_page: Vec<&layout_map::Unmapped> = unmapped_all
        .iter()
        .skip(unmapped_offset)
        .take(unmapped_limit)
        .copied()
        .collect();
    let unmapped_next = if !by_node && unmapped_offset + unmapped_page.len() < unmapped_total {
        Some(unmapped_offset + unmapped_page.len())
    } else {
        None
    };
    let unmapped_complete = unmapped_next.is_none() && !groups_truncated;
    let unmapped_groups: Vec<Value> = groups
        .iter()
        .take(MAX_UNMAPPED_GROUPS)
        .map(|((kind, reason), (count, sample))| {
            json!({
                "kind": kind,
                "reason": reason,
                "count": count,
                "sampleNodeIds": sample,
                "sampleTruncated": *count > sample.len(),
            })
        })
        .collect();
    let unmapped: Vec<Value> = unmapped_page
        .iter()
        .map(|u| serde_json::to_value(u).unwrap_or(Value::Null))
        .collect();

    notes.insert(
        0,
        json!({"code":"LAYOUT_ESTIMATED","severity":"info",
               "message":"pages are renderer-estimated physical pages (rhwp order); not compared with Hancom;                           no printed page number or TOC label is provided"}),
    );
    if map.identity.fonts_hash.is_none() {
        notes.push(
            json!({"code":"LAYOUT_FONTS_UNVERIFIED","severity":"warning",
            "message":"the configured font set could not be read; layoutId does not cover fonts"}),
        );
    }
    if !map.sections.iter().all(|s| s.available) {
        notes.push(json!({"code":"LAYOUT_SECTION_UNAVAILABLE","severity":"warning",
            "message":"some sections have no page information; see sections[].reason and unmappedGroups"}));
    }
    let restarts: Vec<u32> = map
        .pages
        .iter()
        .filter(|r| r.rhwp_page_number.is_some_and(|n| n != i64::from(r.page)))
        .map(|r| r.page)
        .collect();
    if !restarts.is_empty() {
        notes.push(json!({
            "code":"LAYOUT_PAGE_NUMBER_RESTART","severity":"info",
            "pages": restarts.iter().take(20).copied().collect::<Vec<_>>(),
            "pagesTruncated": restarts.len() > 20,
            "message":"rhwp pageNumber differs from the 1-based physical page; it is not a printed/TOC page label"
        }));
    }
    let line_unverified = map
        .segments
        .iter()
        .filter(|s| s.line_count_verified == Some(false))
        .count();
    if line_unverified > 0 {
        notes.push(json!({
            "code":"LAYOUT_LINE_COUNT_UNVERIFIED","severity":"info",
            "segments": line_unverified,
            "message":"host paragraphs are mapped by page; their TextLine count is not an exact invariant, so line ranges are not independently count-checked"
        }));
    }

    let mut result = json!({
        "documentId": document_id,
        "revision": revision,
        "layoutId": &map.layout_id,
        "identity": &map.identity,
        "pageBase": PAGE_BASE,
        "pageCount": map.page_count,
        "source": map.source,
        "nativeComparison": "not_checked",
        "sections": &map.sections,
        "pages": map.pages.iter()
            .filter(|r| page_set.as_ref().is_none_or(|ps| ps.contains(&r.page)))
            .collect::<Vec<_>>(),
        "renderFlags": render_flags,
        "totalSegments": total,
        "unmapped": unmapped,
        "unmappedTotal": unmapped_total,
        "unmappedTruncated": unmapped_next.is_some(),
        "unmappedNextCursor": Value::Null,
        "unmappedGroups": unmapped_groups,
        "unmappedGroupsTruncated": groups_truncated,
        "unmappedComplete": unmapped_complete,
        // Enumeration completeness and "every scoped node mapped" are
        // different claims. `complete` means both paged streams were fully
        // enumerated; `allNodesMapped` is false whenever any scoped node is
        // legitimately unmapped (for example nested paragraphs).
        "allNodesMapped": unmapped_total == 0,
        "notes": notes,
        "segments": [],
        "nextCursor": Value::Null,
        "segmentsComplete": true,
        "complete": true,
    });
    if by_node {
        let mut m = serde_json::Map::new();
        for id in node_ids {
            let entry = match map.lookup(id) {
                Lookup::Mapped(segs) => {
                    let pages: BTreeSet<u32> = segs.iter().map(|s| s.page).collect();
                    json!({"status":"mapped","pages":pages,
                           "segments": segs.iter().map(|s| segment_json(s, lines)).collect::<Vec<_>>()})
                }
                Lookup::Unmapped(u) => json!({"status":"unmapped","kind":u.kind,"reason":u.reason}),
                Lookup::Unknown => json!({"status":"unmapped","reason":"not-in-layout-map"}),
            };
            m.insert(id.clone(), entry);
        }
        result["byNode"] = Value::Object(m);
    }
    let budget = result_limit(limits);
    let mut used = encoded_len(&result);
    if used > budget {
        return Err(EngineError::new(
            Code::ResourceLimit,
            Stage::Query,
            if by_node {
                "layout map metadata and byNode exceed the response budget; ask about fewer nodeIds"
            } else {
                "layout map metadata exceeds the response budget"
            },
        )
        .with_reason("layout_map_metadata_limit"));
    }
    // Keep room for the cursor string and the final JSON re-serialization.
    let page_budget = budget.saturating_sub(CURSOR_RESERVE);
    let start = offset;
    let end_wanted = start.saturating_add(limit).min(total);
    let mut taken = Vec::new();
    let mut next: Option<usize> = None;
    for (i, s) in selected.iter().enumerate().take(end_wanted).skip(start) {
        let v = segment_json(s, lines);
        let sz = encoded_len(&v) + 1;
        if used + sz > page_budget {
            next = Some(i);
            break;
        }
        used += sz;
        taken.push(v);
    }
    if next.is_none() && end_wanted < total {
        next = Some(end_wanted);
    }
    if taken.is_empty() && start < total {
        return Err(EngineError::new(
            Code::ResourceLimit,
            Stage::Query,
            "not even one layout-map segment fits the response budget",
        )
        .with_reason("layout_map_response_limit"));
    }
    result["segments"] = Value::Array(taken);
    let segments_complete = next.is_none();
    if let Some(i) = next {
        result["nextCursor"] = json!(format!(
            "{revision}:{document_id}:{}:{digest}:{output}:s:{i}",
            map.layout_id
        ));
    }
    if let Some(i) = unmapped_next {
        result["unmappedNextCursor"] = json!(format!(
            "{revision}:{document_id}:{}:{digest}:{output}:u:{i}",
            map.layout_id
        ));
    }
    result["segmentsComplete"] = json!(segments_complete);
    result["complete"] = json!(segments_complete && unmapped_complete);
    if encoded_len(&result) > budget {
        return Err(EngineError::new(
            Code::ResourceLimit,
            Stage::Query,
            "layout map result exceeds the response budget after paging; request fewer segments",
        )
        .with_reason("layout_map_response_limit"));
    }
    Ok((result, Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hae_render_rhwp::layout_map::{LayoutIdentity, PageRecord, Unmapped, MAP_VERSION};
    use hae_render_rhwp::pages::SectionStatus;

    fn identity() -> LayoutIdentity {
        LayoutIdentity {
            map_version: MAP_VERSION,
            input_sha256: "i".repeat(64),
            renderer_sha256: "r".repeat(64),
            renderer_version: "rhwp v0.8.7".into(),
            renderer_commit: Some("1a76570".into()),
            fonts_hash: Some("f".repeat(64)),
        }
    }

    fn seg(id: &str, kind: &'static str, page: u32, lines: Option<(u32, u32, u32)>) -> Segment {
        Segment {
            node_id: id.into(),
            kind,
            page,
            column: lines.map(|_| 0),
            start_line: lines.map(|l| l.0),
            end_line: lines.map(|l| l.1),
            total_lines: lines.map(|l| l.2),
            line_count_verified: lines.map(|_| true),
        }
    }

    fn map_of(segments: Vec<Segment>, unmapped: Vec<Unmapped>) -> LayoutMap {
        let id = identity();
        LayoutMap {
            layout_id: id.layout_id(),
            identity: id,
            source: "renderer-estimated",
            page_base: PAGE_BASE,
            page_count: 3,
            sections: vec![SectionStatus {
                index: 0,
                entry: "Contents/section0.xml".into(),
                available: true,
                reason: None,
            }],
            pages: (1..=3)
                .map(|p| PageRecord {
                    page: p,
                    section: 0,
                    rhwp_page_number: Some(i64::from(p)),
                })
                .collect(),
            segments,
            unmapped,
        }
    }

    fn small_limits() -> Limits {
        // result budget = 32768 - (16384 + 4096) = 12288 bytes
        Limits {
            max_response_bytes: 64 * 1024,
            ..Limits::default()
        }
    }

    fn run(
        map: &LayoutMap,
        p: DocumentLayoutMapParams,
        ids: &[String],
        limits: &Limits,
    ) -> Result<Value> {
        assemble("doc-1", 4, map, &p, limits, ids, json!({}), vec![]).map(|(v, _)| v)
    }

    fn many(n: usize) -> LayoutMap {
        map_of(
            (0..n)
                .map(|i| {
                    seg(
                        &format!("n-{i:05}"),
                        "paragraph",
                        1 + (i / 40) as u32,
                        Some((0, 1, 1)),
                    )
                })
                .collect(),
            vec![],
        )
    }

    fn all_paragraphs_output(map: &LayoutMap) -> String {
        let segs: Vec<&Segment> = map.segments.iter().collect();
        output_digest(&segs, &[])
    }

    fn cursor(
        revision: u64,
        document_id: &str,
        layout_id: &str,
        digest: &str,
        output: &str,
        stream: &str,
        offset: usize,
    ) -> String {
        format!("{revision}:{document_id}:{layout_id}:{digest}:{output}:{stream}:{offset}")
    }

    #[test]
    fn oversized_map_is_paged_without_gap_duplicate_or_overflow() {
        let map = many(2_000);
        let limits = small_limits();
        let mut cursor: Option<String> = None;
        let mut seen: Vec<String> = Vec::new();
        let mut replies = 0;
        loop {
            let p = DocumentLayoutMapParams {
                cursor: cursor.clone(),
                limit: Some(500),
                ..Default::default()
            };
            let v = run(&map, p, &[], &limits).unwrap();
            assert!(
                encoded_len(&v) <= result_limit(&limits),
                "reply must fit the budget"
            );
            seen.extend(
                v["segments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s["nodeId"].as_str().unwrap().to_string()),
            );
            replies += 1;
            match v["nextCursor"].as_str() {
                Some(c) => {
                    assert_eq!(v["complete"], json!(false), "a cursor means not complete");
                    cursor = Some(c.to_string());
                }
                None => {
                    assert_eq!(v["complete"], json!(true));
                    break;
                }
            }
            assert!(replies < 1_000);
        }
        assert!(replies > 1, "the budget must force paging");
        let want: Vec<String> = (0..2_000).map(|i| format!("n-{i:05}")).collect();
        assert_eq!(seen, want);
    }

    #[test]
    fn stale_revision_and_changed_layout_cursors_are_refused() {
        let map = many(10);
        let p = |c: String| DocumentLayoutMapParams {
            cursor: Some(c),
            ..Default::default()
        };
        let id = map.layout_id.clone();
        let digest = request_digest("doc-1", &DocumentLayoutMapParams::default(), &[]);
        let out = all_paragraphs_output(&map);
        let err = run(
            &map,
            p(cursor(3, "doc-1", &id, &digest, &out, "s", 1)),
            &[],
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.diagnostic().code, Code::VersionConflict);
        assert_eq!(
            err.diagnostic().reason.as_deref(),
            Some("layout_map_cursor_revision")
        );
        let err = run(
            &map,
            p(cursor(
                4,
                "doc-1",
                "lmap-0000000000000000",
                &digest,
                &out,
                "s",
                1,
            )),
            &[],
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.diagnostic().reason.as_deref(), Some("layout_changed"));
        let err = run(
            &map,
            p(cursor(4, "other-doc", &id, &digest, &out, "s", 1)),
            &[],
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(
            err.diagnostic().reason.as_deref(),
            Some("layout_map_cursor_document")
        );
        let err = run(&map, p("garbage".into()), &[], &Limits::default()).unwrap_err();
        assert_eq!(err.diagnostic().code, Code::InvalidRequest);
        let ok = run(
            &map,
            p(cursor(4, "doc-1", &id, &digest, &out, "s", 5)),
            &[],
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(ok["segments"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn cursor_filter_changes_are_refused_not_empty_complete_pages() {
        let map = many(40);
        let first = run(
            &map,
            DocumentLayoutMapParams {
                limit: Some(1),
                ..Default::default()
            },
            &[],
            &Limits::default(),
        )
        .unwrap();
        let cursor = first["nextCursor"].as_str().unwrap().to_string();
        let changed = DocumentLayoutMapParams {
            cursor: Some(cursor),
            kinds: Some(vec!["table".into()]),
            ..Default::default()
        };
        let err = run(&map, changed, &[], &Limits::default()).unwrap_err();
        assert_eq!(err.diagnostic().code, Code::VersionConflict);
        assert_eq!(
            err.diagnostic().reason.as_deref(),
            Some("layout_map_cursor_request")
        );
    }

    #[test]
    fn segment_cursor_cannot_be_reused_as_an_unmapped_cursor() {
        let map = many(10);
        let first = run(
            &map,
            DocumentLayoutMapParams {
                limit: Some(1),
                ..Default::default()
            },
            &[],
            &Limits::default(),
        )
        .unwrap();
        let cursor = first["nextCursor"].as_str().unwrap().to_string();
        let err = run(
            &map,
            DocumentLayoutMapParams {
                unmapped_cursor: Some(cursor),
                ..Default::default()
            },
            &[],
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.diagnostic().code, Code::InvalidRequest);
        assert_eq!(
            err.diagnostic().reason.as_deref(),
            Some("layout_map_cursor_stream")
        );
    }

    #[test]
    fn cursor_output_change_is_refused_even_with_the_same_inputs() {
        let map = many(10);
        let first = run(
            &map,
            DocumentLayoutMapParams {
                limit: Some(1),
                ..Default::default()
            },
            &[],
            &Limits::default(),
        )
        .unwrap();
        let cursor = first["nextCursor"].as_str().unwrap().to_string();
        // Same document/revision/layoutId/filter, different rendered output.
        let mut changed = many(10);
        changed.segments[0].page = 2;
        let err = run(
            &changed,
            DocumentLayoutMapParams {
                cursor: Some(cursor.clone()),
                ..Default::default()
            },
            &[],
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.diagnostic().code, Code::VersionConflict);
        assert_eq!(
            err.diagnostic().reason.as_deref(),
            Some("layout_map_output_changed")
        );
        // Reordering is also a different output, never a silent offset shift.
        let mut reordered = many(10);
        reordered.segments.swap(0, 1);
        let err = run(
            &reordered,
            DocumentLayoutMapParams {
                cursor: Some(cursor),
                ..Default::default()
            },
            &[],
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(
            err.diagnostic().reason.as_deref(),
            Some("layout_map_output_changed")
        );
    }

    #[test]
    fn cursor_past_the_end_is_rejected_not_empty_complete() {
        let map = many(3);
        let id = map.layout_id.clone();
        let digest = request_digest("doc-1", &DocumentLayoutMapParams::default(), &[]);
        let out = all_paragraphs_output(&map);
        let p = DocumentLayoutMapParams {
            cursor: Some(cursor(4, "doc-1", &id, &digest, &out, "s", 9)),
            ..Default::default()
        };
        let err = run(&map, p, &[], &Limits::default()).unwrap_err();
        assert_eq!(err.diagnostic().code, Code::InvalidRequest);
        assert_eq!(
            err.diagnostic().reason.as_deref(),
            Some("layout_map_cursor_offset")
        );
    }

    #[test]
    fn expect_layout_id_mismatch_is_a_version_conflict() {
        let map = many(3);
        let p = DocumentLayoutMapParams {
            expect_layout_id: Some("lmap-deadbeefdeadbeef".into()),
            ..Default::default()
        };
        let err = run(&map, p, &[], &Limits::default()).unwrap_err();
        assert_eq!(err.diagnostic().code, Code::VersionConflict);
        assert_eq!(
            err.diagnostic().reason.as_deref(),
            Some("layout_id_mismatch")
        );
    }

    #[test]
    fn a_single_segment_that_cannot_fit_is_an_error_not_an_empty_page() {
        let map = many(3);
        let limits = Limits {
            max_response_bytes: 16 * 1024,
            ..Limits::default()
        };
        // budget = 8192 - (4096 + 4096) = 0: metadata alone cannot fit.
        let err = run(&map, DocumentLayoutMapParams::default(), &[], &limits).unwrap_err();
        assert_eq!(err.diagnostic().code, Code::ResourceLimit);
        assert_eq!(
            err.diagnostic().reason.as_deref(),
            Some("layout_map_metadata_limit")
        );
    }

    #[test]
    fn reverse_lookup_returns_pages_for_split_and_unmapped_nodes() {
        let map = map_of(
            vec![
                seg("n-split", "paragraph", 2, Some((0, 1, 8))),
                seg("n-split", "paragraph", 3, Some((1, 8, 8))),
                seg("n-tbl", "table", 2, None),
            ],
            vec![Unmapped {
                node_id: "n-ctl".into(),
                kind: "paragraph",
                reason: "nested-paragraph".into(),
            }],
        );
        let ids = vec![
            "n-split".to_string(),
            "n-ctl".to_string(),
            "n-tbl".to_string(),
        ];
        let p = DocumentLayoutMapParams {
            node_ids: Some(ids.clone()),
            ..Default::default()
        };
        let v = run(&map, p, &ids, &Limits::default()).unwrap();
        assert_eq!(v["byNode"]["n-split"]["pages"], json!([2, 3]));
        assert_eq!(v["byNode"]["n-split"]["status"], "mapped");
        assert_eq!(
            v["byNode"]["n-ctl"],
            json!({"status":"unmapped","kind":"paragraph","reason":"nested-paragraph"})
        );
        assert_eq!(v["byNode"]["n-tbl"]["pages"], json!([2]));
        assert_eq!(v["segments"].as_array().unwrap().len(), 3);
        assert_eq!(v["pageBase"], 1);
        assert!(
            v.get("png").is_none()
                && v["pages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|p| p.get("png").is_none())
        );
    }

    #[test]
    fn kinds_default_to_paragraph_and_lines_can_be_dropped() {
        let map = map_of(
            vec![
                seg("n-p", "paragraph", 1, Some((0, 2, 2))),
                seg("n-t", "table", 1, None),
            ],
            vec![],
        );
        let v = run(
            &map,
            DocumentLayoutMapParams::default(),
            &[],
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(v["segments"].as_array().unwrap().len(), 1);
        assert_eq!(v["segments"][0]["totalLines"], 2);
        let p = DocumentLayoutMapParams {
            lines: Some(false),
            ..Default::default()
        };
        let v = run(&map, p, &[], &Limits::default()).unwrap();
        assert!(v["segments"][0].get("startLine").is_none());
    }

    #[test]
    fn unmapped_items_are_paged_and_counts_are_complete() {
        let un: Vec<Unmapped> = (0..300)
            .map(|i| Unmapped {
                node_id: format!("n-{i}"),
                kind: "paragraph",
                reason: "in-header".into(),
            })
            .collect();
        let map = map_of(vec![], un);
        let first = run(
            &map,
            DocumentLayoutMapParams::default(),
            &[],
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(first["unmapped"].as_array().unwrap().len(), UNMAPPED_CAP);
        assert_eq!(first["unmappedTotal"], 300);
        assert_eq!(first["unmappedTruncated"], true);
        assert_eq!(first["unmappedGroups"].as_array().unwrap().len(), 1);
        assert_eq!(first["unmappedGroups"][0]["count"], 300);
        assert_eq!(
            first["unmappedGroups"][0]["sampleNodeIds"]
                .as_array()
                .unwrap()
                .len(),
            UNMAPPED_SAMPLE
        );
        assert_eq!(first["unmappedComplete"], false);
        assert_eq!(first["complete"], false);
        assert_eq!(first["allNodesMapped"], false);
        let cursor = first["unmappedNextCursor"].as_str().unwrap().to_string();
        let second = run(
            &map,
            DocumentLayoutMapParams {
                unmapped_cursor: Some(cursor),
                ..Default::default()
            },
            &[],
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(second["unmapped"].as_array().unwrap().len(), 100);
        assert_eq!(second["unmappedNextCursor"], Value::Null);
        assert_eq!(second["unmappedComplete"], true);
        assert_eq!(second["complete"], true);
        assert_eq!(second["allNodesMapped"], false);
    }

    #[test]
    fn page_filter_and_validation_limits() {
        let map = many(120);
        let p = DocumentLayoutMapParams {
            pages: Some(vec![2]),
            ..Default::default()
        };
        let v = run(&map, p, &[], &Limits::default()).unwrap();
        assert!(v["segments"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["page"] == 2));
        assert_eq!(v["pages"].as_array().unwrap().len(), 1);
    }

    fn base_doc() -> Document {
        Document::open(
            include_bytes!("../../../tests/fixtures/adversarial/valid_base.hwpx").to_vec(),
            &Limits::default(),
        )
        .unwrap()
    }

    #[test]
    fn unknown_node_ids_are_target_not_found_and_never_text_searched() {
        let doc = base_doc();
        let p = DocumentLayoutMapParams {
            node_ids: Some(vec!["n-doesnotexist".into()]),
            ..Default::default()
        };
        let err = validate(&doc, &p).unwrap_err();
        assert_eq!(err.diagnostic().code, Code::TargetNotFound);
        assert_eq!(
            err.diagnostic().reason.as_deref(),
            Some("layout_map_unknown_node")
        );
        let real = doc.nodes[0].id.clone();
        let p = DocumentLayoutMapParams {
            node_ids: Some(vec![real.clone()]),
            ..Default::default()
        };
        assert_eq!(validate(&doc, &p).unwrap(), vec![real]);
    }

    #[test]
    fn request_shape_is_validated_before_any_renderer_work() {
        let doc = base_doc();
        let bad = |p: DocumentLayoutMapParams| validate(&doc, &p).unwrap_err().diagnostic().code;
        assert_eq!(
            bad(DocumentLayoutMapParams {
                pages: Some(vec![0]),
                ..Default::default()
            }),
            Code::InvalidRequest
        );
        assert_eq!(
            bad(DocumentLayoutMapParams {
                kinds: Some(vec!["equation".into()]),
                ..Default::default()
            }),
            Code::InvalidRequest
        );
        assert_eq!(
            bad(DocumentLayoutMapParams {
                limit: Some(0),
                ..Default::default()
            }),
            Code::InvalidRequest
        );
        let many_ids: Vec<String> = (0..=MAX_NODE_IDS).map(|i| format!("n-{i}")).collect();
        assert_eq!(
            bad(DocumentLayoutMapParams {
                node_ids: Some(many_ids),
                ..Default::default()
            }),
            Code::InvalidRequest
        );
        assert_eq!(
            bad(DocumentLayoutMapParams {
                node_ids: Some(vec![]),
                ..Default::default()
            }),
            Code::InvalidRequest
        );
    }

    #[test]
    fn manifest_is_keyed_by_binary_hash_not_version() {
        let base = "e91cd25fbf5bd8045371ba3e9bdaa1b05cf7df146d04773e65ec1e99e6cd05a7";
        assert_eq!(flag_state(base, "keepWithNext"), FlagState::Ignored);
        assert_eq!(flag_state(base, "keepLines"), FlagState::Unverified);
        // A patched rhwp prints the same 0.8.7 but has another hash: never inferred.
        assert_eq!(
            flag_state(&"0".repeat(64), "keepWithNext"),
            FlagState::Unverified
        );
    }
}
