# document.layoutMap and preview artifact contract — r2/r3 (2026-11-08)

**Status: PROPOSED, r3 COMPILE-REPAIR SCRATCH.** This document supersedes
`layout-map-contract-2026-11-07.md`; the r1/r2 proposals and the old r2 patch
set are preserved untouched. r3 applies the r2 design to the frozen P1-r2
source in an isolated scratch, compiles/tests it, and records the corrections
below. Tags: **[MEASURED]** (actual r3 Rust tests / public repo fixtures),
**[REVIEW]** (independent reviewer static result), or **[DESIGN]** (proposal,
not an activation claim). Native Hancom/Windows remains **not_checked**.

Evidence, hashes, exact commands and the old-vs-repaired proof are in
`spikes/work/perfection-20261107/layout-map-repair-r2.md` and its directory.

## 1. Why r1 needed repair

r1 (2026-11-07) correctly identified the missing public page→nodeId surface, but
four mapping decisions were not reviewable:

| # | r1 rule | measured problem |
|---|---|---|
| B1 | skip the text-prefix check for every `partialParagraph` | reversed R7 fail-closed (`stage3-adapter-notes.md:42`); the three tracked partial items are whole one-line table hosts, not page splits; `[0,1)/1` tiling is vacuous |
| B2 | page set = render ∪ dump | only detects extra render pages; a dump-only page (deleted render evidence) still maps |
| B3 | a paragraph without a dump line placement inherits `PageInfo` pages | `problem-answer-reference.hwpx` paragraph 0 falsely gets pages 2/3 from a stray column-level `TextLine.pi=0` after tables |
| M4 | proposed `TextLine count == end−start` for every placement | false-fails on real shape hosts and on lines the old join attributed to paragraph 0; the invariant needs ownership and kind awareness |

r2 replaces each with structural, two-sided evidence. No expected test is
changed merely to make a patch green; the one changed expectation
(`pages_join.rs`, section 15) is a recorded policy decision below.

## 2. [MEASURED] Renderer facts used

- `rhwp v0.8.7`, executable SHA-256
  `e91cd25fbf5bd8045371ba3e9bdaa1b05cf7df146d04773e65ec1e99e6cd05a7`.
- `dump-pages --json`: `fullParagraph` has `lineSegs.count` but no
  `startLine`; `partialParagraph` has `startLine`/`endLine` (end-exclusive) and
  **no `textPreview`**; `table`/`partialTable`/`shape` items carry
  `paraIndex` + `controlIndex`; pages carry `section`, `pageNumber`,
  `pageIndex` (0-based), `columns[].items[]`.
- `export-render-tree`: `TextLine` carries `pi` and children `TextRun` with
  `text` and `pi`. Ordinary lines agree; a generated empty line after a table
  can carry `TextLine.pi=0` while its `TextRun.pi` names the host paragraph
  (`problem-answer-reference` pages 2/3: `TextLine.pi=0`, `TextRun.pi=7/9/14`).
- Auto-numbering is source data: `anchor_char_height` partial hosts match the
  node text exactly; `research-school-plan-reference` section 15 paragraph 9
  renders `2)` + node text and its `hh:paraPr 198` has
  `hh:heading type="NUMBER" idRef="13" level="1"`; `hh:numbering id="13"`
  level 2 is `^2)`. The prefix is explained by the document, not guessed.
- Tracked 14-document corpus: 900 placed top-level paragraphs, **zero** true
  page splits; the only true split is the repo's frozen keep-lines golden
  (paragraph 34, `[0,7)`/`[7,8)` of 8). The author's synthetic document has 8
  real splits.
- `gyehoek-reference.hwpx` has real `partialTable` row splits (3 tables, rows
  `[0,20)+[20,31)`, `[0,8)+[8,23)`, `[0,5)+[5,26)`); render `Table` pages equal
  dump `table|partialTable` pages for all 23 tables.

## 3. Mapping evidence rules [DESIGN, validated by PROBE]

Only top-level paragraphs, tables, cells and pictures receive pages. Text is
never used to find a node; ids are the document's own `Node::id`.

### 3.1 Paragraph with dump line placements

Mapped only if **all** hold:

1. **Page agreement, two-sided.** The set of pages of structurally consistent
   render `TextLine`s for `(section, paraIndex)` equals the set of pages of the
   dump `fullParagraph`/`partialParagraph` items for the same key. A page present
   only in the dump and a page present only in the render tree are both
   `dump-render-disagree`.
2. **Structural ownership.** A `TextLine` is used only when it has exactly one
   `TextRun.pi` and its own `pi` is absent or equal. A runless line, or a line
   whose runs all lack `pi`, is **not** owned by its line `pi`; the recorded
   corpus disproved that shortcut. Such a line is recorded in
   `ambiguous_pages` and assigned to **no** paragraph. `TextRun.text` is
   concatenated in page/line order for the text proof.
3. **Text proof.** `squash(render TextRun concatenation)` equals
   `squash(node paragraph text)`. If not, a generated number prefix is allowed
   only when the paragraph's `hh:paraPr/hh:heading` is `NUMBER` and the prefix
   matches that `idRef`'s `hh:numbering/hh:paraHead` literal format (`^N` → the
   level's `numFormat` alphabet), its document-derived counter (the `start`
   plus prior paragraphs at that level, with deeper levels reset), and the
   remainder exactly equals the node text. No suffix/substring search; unknown
   format/level/counter → fail closed.
4. **Tiling.** The dump line ranges tile `[0,total)` without gap or overlap,
   pages non-decreasing.
5. **Line-count check, kind-aware.** For a paragraph that hosts no
   table/picture/shape, each placement's `end−start` must equal the number of
   consistent `TextLine`s on that page. For a host paragraph the count is not an
   exact invariant (empty host lines and table-cell content differ); the
   paragraph is still mapped by page and its segments carry
   `lineCountVerified:false`.

Failure reasons: `bad-line-range`, `text-evidence-mismatch`,
`render-evidence-missing`, `dump-render-disagree`, `host-page-disagree`,
`line-count-disagree`, `line-ranges-not-contiguous`. These are per-node in the
strict map; the legacy `PageInfo` section-level R7 collapse is preserved
separately. A deleted p11 page or stale p11 text therefore refuses p11, not all
55 synthetic paragraphs.

**[MEASURED]** on `research-school-plan-reference`: non-host line-count
mismatches are 0; host text-bearing placements are 10 with 2 mismatches, plus
14 dump-only empty host paragraphs = 24 host rows, **16/24** not line-count
exact. The map publishes 10 `lineCount_verified:false` host segments and 606
true line segments; it does **not** claim 20→0 or that host lines became exact.

### 3.2 Paragraph without a dump line placement (object host)

Page-only segments are emitted only if:

- dump object pages and render object pages naming the same `paraIndex` agree;
- `PageInfo` names exactly those pages (no extra page from a stray line);
- if the node has text, the same text proof passes.

Otherwise `no-dump-placement` or `host-page-disagree`. A paragraph outside the
section root's `hp:p` children is `nested-paragraph`.

### 3.3 Tables, cells, pictures

- Table: dump `table|partialTable` pages == render `Table` pages == the pages
  published. `partialTable` row ranges are still not exposed. **[MEASURED]**
  on the 28-section corpus: 8 tables, 308 cells, 4 pictures map.
- Picture: dump object pages == render picture pages; otherwise
  `no-dump-placement`/`dump-render-disagree`.
- Cell: render cell pages must be non-empty and a subset of a **verified**
  parent table's pages; dump cell pages are not enumerated by the recorded
  corpus, so the verified parent is the two-sided proof. Otherwise
  `host-table-unverified`/`host-page-disagree`.
- Equations, opaque/shape nodes: `unsupported-kind` (not silently paged).

### 3.4 R7 decision (explicit, not a silent test update)

R7 remains fail-closed by default. The replacement proof above is stronger than
the old 8-character text prefix because it compares the **whole paragraph** and
also requires two-sided page agreement. Section 15 of
`research-school-plan-reference` passes it (auto-number `2)`, pages `{16}`), so
it becomes available. `pages_join` counts become **paragraphs 637, tables 8,
cells 308, pictures 4**; the old `621/6/290/4` was the R7-unavailable state. The
policy and evidence are recorded in `stage3-adapter-notes.md` and the patch
changes the expected test together with the proof. `document.layoutMap` is
stricter than `PageInfo`: in the 28-section file it maps 623 top-level
paragraphs and leaves 14 empty/no-render-evidence nodes unmapped; the other 7
top-level paragraphs are empty host-only nodes that map through their verified
host object pages. `PageInfo.counts` is a union-join count, not a map-completeness claim.

## 4. Command [DESIGN]

Read-only `document.layoutMap`; same availability gate as `document.preview`
(`renderer_not_configured`, Windows `sandbox_unverified`). No PNG/SVG; writes no
file.

Request (`deny_unknown_fields`, camelCase):

| field | meaning |
|---|---|
| `kinds` | `paragraph`,`table`,`cell`,`picture`; default `["paragraph"]`, all kinds when `nodeIds` is given |
| `pages` | ≤100 1-based physical pages |
| `nodeIds` | ≤500 existing ids; duplicate-free; unknown id → `TARGET_NOT_FOUND` (`layout_map_unknown_node`); text is never searched |
| `lines` | include `startLine`/`endLine`/`totalLines` (default true) |
| `limit` | 1..500 segments per reply (default 200) |
| `cursor` | `revision:documentId:layoutId:requestDigest:outputDigest:s:offset` |
| `unmappedCursor` | the same shape with `:u:offset` from `unmappedNextCursor`; a segment cursor is refused (`layout_map_cursor_stream`) |
| `expectLayoutId` | refuse unless equal (`VERSION_CONFLICT`, `layout_id_mismatch`) |

Result:

```
documentId, revision, layoutId "lmap-<16 hex>", pageBase 1, pageCount,
source "renderer-estimated", nativeComparison "not_checked",
identity {mapVersion, inputSha256, rendererSha256, rendererVersion, rendererCommit, fontsHash|null},
sections [{index, entry, available, reason?}],
pages [{page, section, rhwpPageNumber?}],
segments [{nodeId, kind, page, column?, startLine?, endLine?, totalLines?, lineCountVerified?}],
byNode {id: {status:"mapped", pages, segments[]} | {status:"unmapped", kind, reason}}   # only with nodeIds
totalSegments, segmentsComplete, nextCursor|null,
unmapped [{nodeId,kind,reason}] (one 200-entry page, or all requested ids with nodeIds),
unmappedTotal, unmappedNextCursor|null,
unmappedGroups [{kind, reason, count, sampleNodeIds[≤20], sampleTruncated}],
unmappedGroupsTruncated, unmappedComplete, allNodesMapped, complete,
renderFlags {…}, notes [{code,severity,message,…}]
```

### 4.1 Page numbering and printed labels

`page` is a **1-based physical page in rhwp order**; `pageBase: 1` is always
reported. `rhwpPageNumber` is rhwp's raw `pageNumber` and is **not** a printed
page or TOC label. `newNum`/`pageHiding`/section start numbers are not mapped;
no printed numbers are fabricated. When `rhwpPageNumber != page`, a
`LAYOUT_PAGE_NUMBER_RESTART` info note lists the pages. A TOC may use `page` as
the physical page; filling printed numbers is a later evidence-gated feature.

### 4.2 Identity and revision

`layoutId` = hash(`mapVersion`, input SHA-256, renderer **binary** SHA-256,
`--version`, commit, font-set hash). It excludes requested pages, limits, cursor
and PNG/SVG options, so preview and map of one snapshot match. The same function
is exposed as `document.preview.metadata.layoutId`. NodeIds are bound to
`documentId` + `revision`; the result and cursor carry both. A cursor from
another document, revision, layout or semantic request filter is
`VERSION_CONFLICT` (`layout_map_cursor_document`, `layout_map_cursor_revision`,
`layout_changed`, `layout_map_cursor_request`, `layout_map_output_changed`),
never an empty complete page.
The request digest covers canonical sorted `kinds`, `pages`, `nodeIds` and
`lines`. The cursor additionally binds `outputDigest`, a digest of the selected
segment list and unmapped list, so a nondeterministic/drifting renderer cannot
silently shift offsets between pages (`layout_map_output_changed`).

### 4.3 Completion, unmapped enumeration, budget

- `unmappedGroups` counts **all** scoped unmapped nodes by `(kind, reason)`.
  The per-node `unmapped` list is paged by its own `unmappedNextCursor`
  (200 entries per page); `unmappedComplete` means both the group counts and
  the per-node enumeration are complete. 375/296 nested paragraphs are one
  group row each, so `complete` is reachable without losing ids. With `nodeIds`
  the `byNode` map is exact and the redundant list is not paged.
- `segmentsComplete` means every selected segment was delivered
  (`nextCursor == null`). `complete = segmentsComplete && unmappedComplete` is
  **enumeration completeness**, not "everything mapped". `allNodesMapped` is a
  separate field and stays false when nested paragraphs or a failed proof are
  legitimately unmapped. A non-null cursor always means
  `segmentsComplete:false`.
- Budget = the preview formula
  `max_response/2 − (min(max_request,max_response/4)+4096)` = 1,044,480 bytes at
  defaults. A 256-byte cursor reserve is kept out of the segment budget; a
  final serialized-size check is made. If not even one segment fits:
  `RESOURCE_LIMIT` (`layout_map_metadata_limit`/`layout_map_response_limit`),
  never an empty page.
- `unmappedGroups` is capped at 100 distinct groups; exceeding that makes
  `unmappedComplete:false` and `complete:false` rather than silently dropping
  counts.

### 4.4 Cost, cache, cancellation, memory [DESIGN; cost partly MEASURED]

- Each call (and each cursor page) runs `--version`, `dump-pages --json` and
  `export-render-tree` once. **No cross-call cache is promised in r2**: a cached
  layout is a staleness risk and a memory cost; re-rendering is the honest
  default. The caller should choose `limit` to avoid many small pages.
- Bare `rhwp` timings (28/19-page documents, unsandboxed): dump 70–82 ms,
  render-tree 91–107 ms. Engine-level latency, peak memory and cancellation
  latency are **unmeasured** (Rust unrun). Do not claim cheapness.
- The adapter is reused (verified sandbox + retained fonts), not recreated per
  call. The font scan reserves its real bounded payload upper bound on the
  session budget before reading, releases that reservation on every failure
  path, and charges the retained `FontSet` only after success. A failed scan
  yields `fontsHash:null` + `LAYOUT_FONTS_UNVERIFIED`; there is no fake fixed
  1 MiB "budget check". The renderer still runs under the existing 60 s wall
  clock, stdout/stderr and `/out` limits; the session currently exposes no
  per-request `CancelToken`, so `None` is passed and this remains an explicit
  limitation, not a fixed feature. No cross-call layout cache is implemented;
  each cursor page re-renders. A future owner may thread cancellation or add a
  strictly invalidated bounded snapshot without changing the result shape.

## 5. `document.preview` additive contract

- Inline vs artifact is a **running serialized byte budget**, not a 4-page
  cutoff. r2 preserves the r1 rule: `L = max_response/2 −
  (min(max_request,max_response/4)+4096)`; a page is inline only if its encoded
  content plus everything already serialized fits. Real audit sizes reproduce
  `inline, inline, artifact, inline, artifact×8`; the margin is ~15 KB.
- Artifact path rules, output roots and file naming are **unchanged**. Additive
  per-page `status` (`rendered`|`incomplete`) and `delivery {png, svg, reason?}`
  with `png/svg ∈ not_requested|inline|artifact|omitted|failed`; callers branch
  on `delivery`, not on which keys exist.
- `PAGE_CONTENT_ARTIFACT`/`PAGE_CONTENT_OMITTED` gain `reason`, `pages`,
  `resultLimitBytes`; the artifact diagnostic is emitted only when a page
  actually got an artifact path (no empty `pages`). A closing-diagnostic reserve
  `1024 + 128·pages` is subtracted from the content budget. This **can** change
  inline/artifact selection near the margin; r2 does not claim "unchanged"
  there. A 9 KB realistic diagnostics probe keeps audit page 4 inline; that is
  a budget test, not a guarantee for every document.
- `metadata.pageCount` and `metadata.layoutId` are added.
  `metadata.layoutMapCommand` and `PAGE_CONTENT_ARTIFACT.layoutMap` are added
  **only in the registration step (0004)**, never by 0003 alone, so no preview
  advertises a command that is not registered.
- `FONT_UNAVAILABLE` remains PNG-path-only. Bold face choice in PNG is still
  unproven; do not claim bold is fixed.

## 6. Registration, docs and feature order [DESIGN]

One coherent application order:

1. **0001 renderer**: page evidence + R7 text proof + layout-map builder +
   fixtures/tests. No public command.
2. **0002 exec core**: params/cursor/budget/aggregation. No public command.
3. **0003 preview additions**: running-budget status/delivery + metadata
   pageCount/layoutId. It does **not** advertise `document.layoutMap`.
4. **0004 activation**: registry/session/MCP row, README and
   `docs/user-guide.md` (67 commands, index row), `documentation.rs`
   expectations satisfied, ignored executor tests, `check.sh` counts (25
   renderer-gated tests, including 5 recorded-replay bwrap tests distinct from
   real renderer tests), and the preview `layoutMapCommand`/artifact hint.
5. **0005 policy/docs**: the r2 contract, `stage3-adapter-notes` R7 record,
   `diagnostic-codes` note codes, CHANGELOG proposal entry.

0001–0003 are internal and cannot be user-reached; 0003+0004 are the atomic
user-visible unit. Do not advertise or register a 67th command without the
README/user-guide/doc test updates in the same integration.

## 7. Unknowns and explicit non-claims

- Rust compile/borrow/lint/test status of the r2 artifacts was **UNEXECUTED**.
  The r3 scratch is compiled/tested; see the r3 report for exact commands and
  unexecuted native paths.
- No Hancom comparison (`nativeComparison: not_checked`); Windows unsandboxed
  path not evaluated.
- Footnotes/endnotes/text boxes/multi-column/pageHiding effects on `pageNumber`
  are not measured; no tracked fixture for them.
- `partialTable` row ranges are not exposed.
- Inline pictures under `TextLine` are recovered by object recursion; the
  recorded gyehoek `(0,18,1)`, `(0,49,0)` and research-school `(12,9,0)` keys
  are covered by object-evidence tests. Nested floating group children remain
  in-container and are not promoted to top-level objects. Table/cell/picture
  mapping is now measured (8/308/4 on the 28-section corpus), but containers
  beyond those recorded cases are not. Exact dump/render object agreement is
  still required and may withhold pictures rather than guess.
- Engine cost/peak memory/cancellation latency are unmeasured.
- Printed page numbers/TOC labels are not provided and must not be fabricated.
- The `PageInfo` union counts (637) are not the strict map's completeness; only
  `layoutMap.complete`/`unmappedGroups` are.
