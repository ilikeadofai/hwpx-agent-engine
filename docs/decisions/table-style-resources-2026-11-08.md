# Table style resources for `table.insert` and `cell.setFormat` (2026-11-08)

Status: **scratch contract + implementation patch, not integrated.** This note
describes the request surface, the byte-level resource rules and the deliberate
non-claims. It is not an execution or native-Hancom result.

Related: `docs/decisions/new-node-table-notes.md`,
`docs/decisions/hwpx-verification-rules.md`,
`docs/decisions/diagnostic-codes.md`.

## 1. Why

A new `table.insert` table reuses an existing header `borderFill`. When the
document has no visible border definition, the table has no visible borders.
A header row cannot be shaded without a `borderFill` that carries a fill, and
the existing `cell.setFormat` refuses a background unless an identical
`borderFill` already exists. The user request therefore needs a bounded,
explicit way to create a small number of header resources for a table
operation, without changing global styles or silently rewriting existing users.

## 2. Request surface

All fields are optional and camelCase. An omitted style produces the exact
legacy `table.insert` bytes.

```json
{
  "target": "paragraph nodeId",
  "position": "after",
  "rows": 3,
  "columns": 3,
  "width": 28000,
  "rowHeight": 2400,
  "cells": [["A", "B", "C"]],
  "headerRows": 1,
  "headerBold": true,
  "headerBackground": "#D9D9D9",
  "textHeightHwpunit": 1000,
  "columnAlign": ["CENTER", "CENTER", "LEFT"],
  "borderFillId": "2",
  "createResources": false
}
```

`cell.setFormat` gains one field with the same policy:

```json
{
  "target": "cell nodeId",
  "borderFillId": "2",
  "background": "#D9D9D9",
  "createResources": false
}
```

### Units and types

| field | type | unit / meaning |
|---|---|---|
| `headerRows` | integer 0..=rows | number of leading rows that receive header styling |
| `headerBold` | boolean | native `hh:bold` child in the cloned `charPr` |
| `headerBackground` | `#RRGGBB` or `none` | native `hc:winBrush/@faceColor`; normalized to uppercase |
| `textHeightHwpunit` | integer 100..=100000 | native `hh:charPr/@height`, 1/100 pt; **no point conversion is inferred** |
| `columnAlign` | array of exactly `columns` values | native `hh:align/@horizontal`: `LEFT`, `RIGHT`, `CENTER`, `JUSTIFY`, `DISTRIBUTE`, `DISTRIBUTE_SPACE` |
| `borderFillId` | numeric string or integer | existing numeric `hh:borderFill/@id`; never an unvalidated raw id |
| `createResources` | boolean, default `false` | explicit permission to append header resources |

`headerBold`/`headerBackground` require `headerRows > 0`. `headerRows > rows`
and a `columnAlign` array whose length is not exactly `columns` are refused
with `INVALID_ARGUMENT` before any allocation. JSON `null` on an optional
field is treated as omitted by serde; the registry schema advertises that
null explicitly. `createResources` itself remains a strict boolean, so
`null` is refused with `INVALID_REQUEST`. A `false` value is omitted when the
request struct is serialized, preserving legacy response/intent shapes.

## 3. `headerRows` is style-only

`headerRows` styles the first N cell paragraphs (bold/shading/per-column
alignment). It **does not**:

- set `hp:tbl/@repeatHeader`;
- set `hp:tc/@header="1"`;
- create an `hh:` page/repeat-header definition;
- change page layout or the table carrier.

The native `repeatHeader` attribute exists in the OWPML dictionary, but this
task has no verified contract for a row-count/repeat interaction, so no repeat
field is exposed. A future `repeatHeaderRows` field requires its own verified
contract and must not be inferred from `headerRows`.

## 4. Resource policy truth table

| request | `createResources` | existing exact match | result |
|---|---|---|---|
| any style field | `false` (default) | yes | reuse that definition; no header byte changes |
| any style field | `false` | no | `UNSUPPORTED` with a precise reason; no nodes, no resources |
| `headerBackground` | `true` | yes | reuse existing `borderFill` |
| `headerBackground` | `true` | no | clone the validated donor `borderFill`, replace only `id`/`fillBrush`, append it and bump `itemCnt` |
| `headerBold` / `textHeightHwpunit` | `true` | no | clone the base `charPr`, change only `height`/`bold`, append it |
| `columnAlign` | `true` | no | clone the base `paraPr`, change only `hh:align/@horizontal`, append it |
| `cell.setFormat background` | `false` | yes | reuse existing matching `borderFill` |
| `cell.setFormat background` | `false` | no | `UNSUPPORTED`/`background_resource_unavailable`; no creation |
| `cell.setFormat background` | `true` | no | one cloned `borderFill`; same donor/unknown-attribute preservation rules |

"Exact match" means the same simple fill and a byte-identical border signature
(every border line, diagonal, attribute and unknown child except the id and
`fillBrush`). Creation is not allowed to modify an existing definition or any
existing user of it.

The reuse test runs before any cloneability requirement. A minimal native
`charPr` (`<hh:charPr id="0"/>`) or a `paraPr` without `hh:align` can still match
an existing resource that already has the requested semantic result. Only when
no exact match exists does `createResources:true` authorize a clone; a
self-closing donor is expanded with the requested native leaves, and a missing
`hh:align` is added as one native `hh:align` (with the native `BASELINE`
vertical default). Existing definitions are never rewritten.

## 5. Native XML evidence

The generated XML is derived from public HWPX samples and the repository's
OWPML dictionary/parser data; no element or attribute is invented.

- `borderFill` clone: the donor element's start tag, children and closing tag
  are preserved byte-for-byte except:
  - the `id` value is replaced with a fresh numeric id;
  - direct `hc:fillBrush` children are replaced by
    `<hc:fillBrush><hc:winBrush faceColor="#RRGGBB" hatchColor="#999999" alpha="0"/></hc:fillBrush>`.
  - `none` removes existing direct `hc:fillBrush` children instead of adding a
    fill.
- `charPr` clone: `id`, `height` and the empty `hh:bold` child are the only
  edits. The OWPML child order used by the existing `text.format` implementation
  is preserved (`fontRef`, `ratio`, `spacing`, `relSz`, `offset`, `italic`,
  `bold`, `underline`, ...).
- `paraPr` clone: `id` and every `hh:align/@horizontal` value are rewritten.
  A `paraPr` without `hh:align` gets one native
  `<hh:align horizontal="…" vertical="BASELINE"/>` added at the start of its
  child list; every other byte is preserved. The element is not synthesized
  with an invented namespace or attribute.
- New ids are `max numeric id + 1` per definition kind, checked for overflow.
  The definition list is validated as soon as the request needs it: exactly one
  container, a present `itemCnt` equal to the current child count and unique
  numeric ids. A malformed list/count is refused before canonical bytes or
  clone bytes are built, so it cannot mutate the header. Existing definitions
  are never renumbered.
- The `hc` prefix is taken from the header scope. No new namespace declaration
  is inserted into an existing header.
- The table namespace is chosen from the target paragraph's exact expanded
  namespace. In a mixed 2011/2016 section, a prefix for the other generation is
  not reused; the root declares the matching URI locally when necessary.

Complex fills (multiple brushes, a non-`NONE` `hatchStyle`, non-zero `alpha`,
picture or gradient fills, or any unknown or foreign-namespace
`hc:fillBrush`/`hc:winBrush` attribute/child) are refused with
`UNSUPPORTED/complex_fill_unsafe` on the clone path. They are never flattened
into a solid fill. The non-creating `cell.setFormat` path applies the same
allowlist before reusing a definition, so a foreign `x:alpha` is not treated as
native `alpha` and an opaque fill is not reused as a simple solid fill; it
reports `background_resource_unavailable` instead. `none`/`NONE` fill requests
normalize identically on both create flags.

## 6. Deduplication, lookup and bounds

- One operation deduplicates by canonical transform input: donor id plus the
  requested leaf (boolean/height, alignment, normalized fill color). Body and
  header `charPr`, per-column `paraPr` and the header/cell `borderFill` are
  keyed this way. Three tables with 3×160 `cell.setFormat` steps reuse the
  first created definition because each later step sees the updated header;
  they do not create 480 resources.
- Existing definitions are indexed once per kind (canonical bytes; border
  signature + simple fill). A request does one bounded map lookup plus a scan
  over the at-most-32 pending definitions instead of serializing every header
  definition for every column. The builder canonicalizes one donor per
  **distinct alignment** and fills the per-column vector from that cache, so a
  1024-column request does not serialize the same donor 1024 times.
- At most 32 planned unique new definitions and 256 KiB of serialized
  definition bytes per operation, and the same aggregate caps per batch. The
  caps count unique planned definitions, not request steps: a batch of 33
  identical `cell.setFormat` steps or six identical styled tables is one
  resource set, while 33 distinct shapes are refused. Pre-existing step caps
  are separate and unchanged.
- Every styled path is charged, including `createResources:false` and
  style-only requests. A styled table always runs `refs`, the allocator's
  header clone+parse and the document-wide id scan. A non-creating
  `cell.setFormat` background scans and serializes every existing
  `borderFill`, so that scan is charged even though it cannot create anything.
- Before `hae_edit::apply`, `preflight_edit_budget` derives a **bounded phase
  high-water estimate** of the whole incremental live set: the draft
  candidate, new header/section payloads, `to_hwpx` export, the save gate's
  candidate archive, payload reparses, its expected-package export and the
  response. It compares that estimate with the session's **remaining**
  resident budget (`max_session_memory - current usage`, including
  undo/redo, snapshots and retained verification logs), not the configured
  limit, and returns `RESOURCE_LIMIT` (`table_style_resource_limit`) before
  `apply` allocates. The estimate is conservative factor arithmetic
  (`PER_ELEMENT_PARSE_BYTES`, `PER_ENTRY_OVERHEAD`, …); it is **not** a
  measured peak and not a formal peak-memory proof. Payload buffers shared
  through `Arc` are charged once in the baseline, but full export/verifier
  copies and reparses are charged in full.
- Scope limit: legacy `table.insert` calls and `cell.setFormat` calls without a
  background are not charged and keep their prior behavior. The preflight only
  re-prices batches that contain an opt-in styled operation. Their unavoidable
  baseline clone/export/verify costs are documented here as pre-existing and
  not claimed to be newly bounded by this patch. This is an editor-owned API
  independent of the unfinished private CELL r3 budget API.
- Future budget consolidation is explicit, not implicit: joining CELL r3's
  session-memory accounting with this preflight requires a versioned adapter
  and a shared reservation object. This patch neither imports nor assumes the
  private CELL r3/P3 APIs, and it does not claim support for a batch step that
  targets a table/cell created earlier in the same batch.
- Resource ids and `itemCnt` updates are atomic with the table/cell splice in
  the editor's candidate. A late batch failure discards the whole candidate, so
  no created resource survives. Undo restores the pre-edit header bytes; redo
  recreates the same ids because the algorithm is deterministic.

## 7. Verification

`hae-verify` owns an independent implementation
(`crates/hae-verify/src/style_resources.rs`). It does not import `hae-edit`,
`hae-model` or any editor plan. It re-derives the same ids, clone bytes,
`itemCnt` values and table references from the pre-request header/section and
the request. The candidate must match the independently derived header and
section exactly; changing the target style, the header, an out-of-target shared
style, adding an extra resource-list definition or leaving a dangling reference
is refused.

The authored negative controls mutate the candidate only through an element
path or a unique definition id, replace one attribute value span, and re-open
the forged package with `Document::open` before `verify_candidate`. A malformed
XML panic is therefore not accepted as a verifier rejection. Positive controls
include a donor with unknown attributes/children, which must be preserved and
accepted.

## 8. Public Rust API note and remaining gates

`EditOp::TableInsert`, `VerifyOperation::TableInsert`, `CellFormat` and
`TableInsertParams` gained fields. JSON requests remain compatible through
serde defaults, but external Rust struct literals must add the new field.
`CellFormat`/`TableStyle` implement `Default`, so their callers may use
`..Default::default()`; `TableInsertParams` has required dimensions and no
implicit struct-update default. This is a deliberate public Rust API break, not
a blanket backward-compatibility claim. Repo call sites were audited; no
external caller can be audited from this scratch tree.

## 9. Non-goals and remaining gates

- No global style/theme update, no header rewrite, no metadata stripping.
- No repeat-header implementation; see §3.
- No native Hancom/Windows layout/print claim. This patch is statically
  authored and not compiled or rendered in this sub-agent. The Cargo R6
  renderer builder owns the next compile/test slot.
- The other private candidates (TAB r4, cell r3, paragraph margins, P2) are not
  integrated or assumed.

## 10. r3 repair notes (private scratch)

This revision repairs the r2 independent review findings F1–F12 and the lower
residuals, still without a Cargo run in this authoring sub-agent:

- F1–F3: the authored header/body negatives use `headerRows:1` with two or
  three rows and assert the header/body refs differ before mutating; the
  minimal reuse/create fixtures use two rows so both the header and body
  resources are actually referenced.
- F4/F5/F12/F13/F14: the preflight charges every styled path, deduplicates
  planned unique definitions across the batch, skips no path by `createResources`,
  validates shape/range/schema first, and reserves the export/verifier phase
  high-water; the builder caches per distinct alignment.
- F6/F10: the Rust negative harness first verifies the accepted candidate,
  requires each forged candidate to differ and re-open, and includes a no-op
  rebuild control plus rowCnt/cellSz/sz/cell-text/anchor-text negatives. The
  Python full-table oracle independently rebuilds and mutates the table
  geometry/text/anchor and an extra outer table.
- F7/F15/F16: the clone allowlist (native attributes only) is shared with the
  non-creating cell path; `none`/`NONE` normalize identically.
- F8/F9/F11: one diagnostic reason is used everywhere, `itemCnt` is checked
  before clone bytes, the generator requires a fresh explicit `--out`, and all
  auxiliary seals are regenerated from the final files.

Still not claimed here: compilation, runtime tests, native Hancom/Windows
layout, renderer output, MCP export/reopen, or support for targets created
earlier in the same batch.
