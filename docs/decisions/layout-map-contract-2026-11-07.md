# document.layoutMap and preview artifact contract — PROPOSED (2026-11-07)

**Status: PROPOSED. Nothing here is implemented in the repository.** The Rust
patch that realises it is an unapplied artifact and has **not been compiled or
run** (no cargo/rustc was available to the author). Evidence, hashes and the
exact patch are in
`spikes/work/perfection-20261107/layout-map-prototype-r1.md` (+ directory).
Sections are tagged **[MEASURED]** (observed on the installed runtime or read
from source at HEAD `123c875`) or **[DESIGN]** (proposal, unverified).

## 1. What exists today

**[MEASURED]**

| fact | where |
|---|---|
| `document.preview` params are only `pages`, `includePng`, `includeSvg` | `registry.rs` `DocumentPreviewParams` |
| the preview result has no nodeId at all; `pages[]` carry `page`, `svgSha256`, `svgBytes`, `png{base64\|path,…}` | `preview.rs` `assemble` |
| `RhwpAdapter::page_info` already joins `dump-pages --json` + `export-render-tree` to node → pages, but is a library API only ("현재 사용자 명령은 아니다") | `lib.rs` `page_info`, `pages.rs` `join_pages`, `dependencies.md` |
| nodeIds are random per open session (`new_id("n-")`); they are not derivable from text or position | `hae-model/src/lib.rs` |
| `metadata.layoutRevision` includes the *requested page list* (`lay-9a50…` for pages 1–8, `lay-792a…` for page 1, same document) so it cannot identify a layout | `lib.rs` preview, measured |
| `metadata.pageCount` does not exist (top-level `pageCount` does) | `preview.rs`, audit `preview-summary.json` |
| `pages[].status` does not exist | same |
| `rhwp --version` prints `rhwp v0.8.7` for baseline and patched builds; `rhwp capabilities` lists commands/flags only, nothing about paragraph flags | measured |

## 2. `dump-pages --json` schema as measured (rhwp v0.8.7, sha256 `e91cd25f…05a7`)

* top: `schemaVersion "1.0"`, `source`, `pageCount`, `pageFilter`, `respectVposReset`, `untrustedContent true`, `untrustedFields ["pages[].columns[].items[].textPreview"]`, `pages[]`
* page: `pageIndex` (0-based), `pageNumber`, `displayPage`, `section`, `bodyArea`, `columns[]`, `extras[]`
* column: `index`, `items[]`, `itemCount`, `usedHeight`, …
* item `fullParagraph`: `paraIndex`, `lineSegs.count`, `textPreview`
* item `partialParagraph`: `paraIndex`, `startLine`, `endLine` (end-exclusive), `lineSegs.count` (= paragraph total); **no `textPreview`**
* item `table` (inline-as-char table): `paraIndex`, `controlIndex`, `table{rowCount,colCount,treatAsChar,…}`. `partialTable` (`startRow/endRow`) is described in `spikes/work/s2/nodeid_mapping.md` but was **not reproduced** by the synthetic probe.
* `paraIndex` = ordinal among the section root's `hp:p` children (see `pages.rs`).

Synthetic probe (55 paragraphs, two identical headings): 11 pages, 8 split paragraphs, headings on physical pages 1 and 6 (also seen in render-tree text); split paragraph 11 = page 2 lines `[0,1)` + page 3 lines `[1,8)` of 8.

## 3. Existing defect the patch fixes (predicted, Rust not executed)

`pages.rs` `join_pages` fails a section with `text-prefix-mismatch` when a dump
paragraph item has no preview and the paragraph has text. `partialParagraph`
items never have a preview (measured), so, **by reading the rule**, any section
containing a split paragraph becomes unavailable (the probe has 16 such items).
The spike this was ported from skipped items without a preview. Fix: skip the
prefix check for `partialParagraph` (fullParagraph keeps the fail-closed rule).
Regression test: `split_paragraphs_do_not_make_the_section_unavailable`.

## 4. Proposed command `document.layoutMap` [DESIGN]

Read-only. Same availability gate as `document.preview`/`equation.measure`
(`renderer_not_configured`, Windows `sandbox_unverified`). Produces no PNG/SVG
and writes no file.

Request (all optional, `deny_unknown_fields`):

| field | meaning |
|---|---|
| `nodeIds` (≤500) | reverse lookup; every id must exist, else `TARGET_NOT_FOUND` (`layout_map_unknown_node`). Text is never searched. |
| `kinds` | `paragraph`,`table`,`cell`,`picture`; default `["paragraph"]` (all kinds when `nodeIds` is given) |
| `pages` (≤100) | 1-based physical pages to list |
| `lines` | include `startLine/endLine/totalLines` (default true) |
| `limit` 1..500 (200), `cursor` | `revision:layoutId:offset` |
| `expectLayoutId` | refuse unless equal (`VERSION_CONFLICT`, `layout_id_mismatch`) |

Envelope `expectedVersion` works as for other queries.

Result:

```
documentId, revision, layoutId "lmap-<16 hex>", pageBase 1, pageCount,
source "renderer-estimated", nativeComparison "not_checked",
identity {mapVersion, inputSha256, rendererSha256, rendererVersion, rendererCommit, fontsHash|null},
sections [{index, entry, available, reason?}],
pages    [{page, section, rhwpPageNumber?}],
segments [{nodeId, kind, page, column?, startLine?, endLine?, totalLines?}],   # one per page a node touches
byNode   {nodeId: {status:"mapped", pages:[…], segments:[…]} | {status:"unmapped", kind, reason}},  # only with nodeIds
totalSegments, nextCursor|null,
unmapped [{nodeId, kind, reason}] (≤200), unmappedTotal, unmappedTruncated,
renderFlags {keepWithNext:{paragraphs, renderer:"ignored|honored|unverified"}, …},
notes [{code, severity, message}],  complete
```

Rules:

* **Numbering.** `page` is a **1-based physical page in rhwp order**, `pageBase: 1` is always reported. `rhwpPageNumber` is rhwp's raw `pageNumber`. **No printed page number or TOC label is provided in v1**: it would need section start-number, `newNum`, `pageHiding` and header/footer evidence that is not mapped here; the `LAYOUT_ESTIMATED` note says so. A TOC may use `page` as the physical page; filling printed numbers is a later, evidence-gated feature.
* **IDs.** Segments carry the document's existing `Node::id`. NodeIds are bound to `documentId`+`revision`; a map is valid only for that pair.
* **Identity.** `layoutId` = hash(mapVersion, input sha256, renderer **binary** sha256, `--version`, commit, font-set hash). It excludes requested pages, limits and PNG options. The same function is exposed in `document.preview` as `metadata.layoutId` so a preview and a map of one snapshot can be matched.
* **Staleness.** A cursor from another revision → `VERSION_CONFLICT` (`layout_map_cursor_revision`); from another layout (document bytes, renderer, fonts changed) → `VERSION_CONFLICT` (`layout_changed`). Pages are recomputed per call (renderer run), never served from a cache that could be stale.
* **Mapped only if trustworthy.** A node gets segments only if `PageInfo` mapped it **and** the dump placements give the same page set **and** its line ranges tile `[0,total)` with ascending pages. Otherwise it is `unmapped` with a reason (`dump-info-disagree`, `line-ranges-not-contiguous`, `bad-line-range`, `nested-paragraph`, `in-header`, `duplicate-address`, `text-prefix-mismatch`, `section-out-of-range`, `section-spans-pages`, …). Table-cell paragraphs are `nested-paragraph`; the cell and table nodes still get pages.
* **No hidden partial result.** `nextCursor` non-null ⇒ `complete:false`; `unmappedTruncated` ⇒ `complete:false`; an unfittable request is `RESOURCE_LIMIT` (`layout_map_metadata_limit`, `layout_map_response_limit`), never an empty page. Budget = the `document.preview` formula `max_response/2 − (min(max_request, max_response/4)+4096)` = 1,044,480 bytes at defaults.
* **Capability honesty.** `renderFlags` counts paragraphs whose `hh:paraPr/hh:breakSetting` sets each flag and says what **this renderer binary** is known to do, keyed by the binary's sha256, never by version string. Known: baseline `e91cd25f…` ignores `keepWithNext` (**one** synthetic case: `paragraph.format` set it on the last paragraph of page 1; `dump-pages` was identical). Everything else is `unverified`. A note `LAYOUT_RENDER_FLAG_IGNORED` / `LAYOUT_RENDER_FLAG_UNVERIFIED` (warning) is emitted when the document uses a flag whose state is not `honored`. Layout *prediction* (`source`) and native comparison (`nativeComparison: not_checked`) are separate fields.

## 5. `document.preview` artifact/pagination contract

### 5.1 Current behaviour **[MEASURED + code]**

Per page, in order (`preview.rs`): inline if `ceil(png/3)*4 (+svg) ≤ L` **and** the serialized result so far stays `≤ L`, with `L = max_response/2 − (min(max_request, max_response/4)+4096) = 1,044,480` bytes. Otherwise the page becomes `png.path`/`svgArtifact.path` (if an output root exists) or `omitted:"response_limit"`. The test is on the **running serialized size**, so the cutoff depends on earlier inline pages and the metadata size, not on a page count ("4 pages" is a coincidence of PNG sizes).

* Real audit sizes (12 pages, 794×1123 PNGs): the model reproduces the observed `inline, inline, artifact, inline, artifact×8` for any fixed overhead in 0…13,750 bytes; only **15,284 bytes** of slack remained, which is why 34 KB page 11 did not fit.
* Synthetic 11-page doc: page 1 (478,982 B) inline, every other page artifact.
* `PAGE_CONTENT_ARTIFACT` is one aggregated info diagnostic with no pages, reason or path. The closing diagnostic is added after the loop, outside the budget: at the margin it can push the result over `L` and turn a deliverable preview into `RESOURCE_LIMIT (preview_response_limit)` (**predicted**; not reproduced).
* `status` is partial when requested pages are outside the document (`PAGE_NOT_RENDERED`, 3 diagnostics in the audit); there is no per-page `status`.

### 5.2 Proposed additions (additive, backward compatible) [DESIGN]

* Per page: `status` (`rendered`|`incomplete`), `delivery {png, svg, reason?}` with `png/svg ∈ not_requested|inline|artifact|omitted|failed`, `reason` `response_budget` / `response_budget_no_output_root`. Callers branch on `delivery`, not on which keys exist.
* `PAGE_CONTENT_ARTIFACT` gains `reason:"response_budget"`, `pages:[…]`, `resultLimitBytes`, and `layoutMap {command:"document.layoutMap", layoutId, pages}` so nodeIds for those pages are one call away. `PAGE_CONTENT_OMITTED` gains `reason`, `pages`, `resultLimitBytes`.
* A byte reserve `1024 + 128·pages` is subtracted from the budget used for page content so the closing diagnostics can never overflow `L`.
* `metadata.pageCount` (= top-level), `metadata.layoutId`, `metadata.layoutMapCommand`.
* Artifact path rules, output roots and file naming are **unchanged** (`write_preview_artifact`).

## 6. Fonts and bold **[MEASURED / UNPROVEN]**

* `FONT_UNAVAILABLE` already exists, one diagnostic per unavailable family (24 in the audit: 바탕, 함초롬, Times, Noto, Pretendard, …). It is emitted on the PNG path only (an SVG-only preview emitted none).
* The SVG carries `font-weight="bold"` for a bold run (synthetic probe). Whether the PNG uses `NanumGothicBold.ttf`, synthesizes bold, or falls back to a regular face for a given family is **unproven**; the font dir has Bold only for NanumGothic and the serif fallback `NotoSerifCJK-Regular.ttc` is regular. Do not claim bold is fixed.
* Future boundaries (not in this patch): `FONT_FACE_UNVERIFIED` (requested weight/style with no matching face), `FONT_GLYPH_MISSING` (needs raster-side glyph coverage), keeping these distinct from the layout map pass.

## 7. Unknowns left as explicit decisions

command name (`document.layoutMap`) and kinds default; whether a session cache keyed by `layoutId` is wanted (cost per call = one renderer run, not measured); `partialTable` row ranges (unreproduced); printed page numbers; whether `dump-pages`/`export-render-tree` layout depends on the mounted font dir (layoutId includes the font hash conservatively); reserve constants; Windows gating same as preview.

## 8. Documents to update when implemented (not touched here)

`docs/user-guide.md` §⑥ (artifact text; new `document.layoutMap` section; command index 66→67), `docs/decisions/diagnostic-codes.md` (new note codes), CHANGELOG.
