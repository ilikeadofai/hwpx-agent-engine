# `cell.setText` paragraph-count resize and format donors (2026-11-08)

Status: r3 isolated-scratch repair, reviewable patch only. Not integrated into
the shared tree, not compiled/tested with Cargo, and not run on Hancom. The r3
repair adds candidate-recognition verification, pre-change ownership/table
preflight, explicit non-selected-run metadata policy, clone/visit budget
accounting, merged-span and second-section fixtures. All Rust remains
UNEXECUTED until the parent Cargo handoff.

## Problem

The legacy `cell.setText` contract replaces text only and requires
`paragraphs.length == sourceParagraphCount`. A real abstract cell had 11
paragraphs (7 empty style carriers, abstract, keywords, 2 empty) and the user
needed 2 result paragraphs whose paragraph/character formatting came from
original paragraphs 7 and 8. The workaround was 11 slot strings plus 9
`paragraph.delete` calls, which is easy to get wrong and can pick the wrong
hanging-indent style.

This change adds an explicit opt-in resize path. It does not change the legacy
path when the new fields are omitted.

## Request contract

`cell.setText` params add:

| field | type | default | meaning |
|---|---|---|---|
| `allowParagraphCountChange` | boolean | `false` | Opt in to a result count different from the source cell. Only valid with `paragraphs`. |
| `paragraphSources` | integer array | absent | For each result paragraph, a 0-based index into the **ORIGINAL** cell paragraph list whose formatting is the donor. Requires the opt-in. Length must equal `paragraphs.length`. Every index must be `< sourceParagraphCount`. |

The new result count is `paragraphs.length`. `paragraphs: []` is always refused
with `INVALID_ARGUMENT` / `cell_paragraph_empty`: a cell must keep at least one
paragraph. `paragraphs.length` is bounded to `1..=1024`.

`text` cannot resize. Supplying `text` together with either new field is
`INVALID_ARGUMENT` / `text_resize_unsupported` at the session boundary.

### Donor defaults

When `paragraphSources` is omitted:

- result index `i < sourceParagraphCount` uses donor `i` (survivor style by
  position);
- result index `i >= sourceParagraphCount` uses donor
  `sourceParagraphCount - 1` (new paragraphs clone the last existing
  paragraph).

Explicit `paragraphSources` replaces this mapping completely; the engine never
overrides an explicit donor with a "safer" hanging-instruction donor.

### Donor selection truth table

| source paragraph shape | selected `hp:run` |
|---|---|
| one or more runs, the first run with a **visible** `hp:t` is run `k` | run `k` (actual visible text) |
| runs exist but no visible `hp:t` | first direct `hp:run` (explicit blank/whitespace/zero-width fallback) |
| no direct `hp:run` | refusal `paragraph_template_unsupported` |

Visible means at least one decoded scalar that is not Unicode whitespace and
not one of the documented default-ignorable/zero-width scalars
(U+00AD, U+034F, U+061C, U+180B..U+180F, U+200B..U+200F,
U+202A..U+202E, U+2060..U+206F, U+FEFF, U+FFF9..U+FFFB). A leading
`<hp:t/>`, `<hp:t> </hp:t>` or `<hp:t>&#x20;</hp:t>` therefore never steals
`charPrIDRef` from a later visible run. The fallback for a fully blank cell is
the first run, which is deterministic and documented rather than called
"visible". This opt-in donor rule does not change the legacy exact-count
`text`/`paragraphs` path.

The paragraph start tag is always copied from the donor paragraph. The selected
run start tag is copied verbatim. Both lose only their native `id` attribute
(and one adjacent space), so a result paragraph never duplicates a native
`hp:p` id and repeated use of one donor cannot duplicate an `hp:run` id. Other
attributes on the donor paragraph and the **selected** run, including
unknown/opaque ones, are preserved byte-for-byte.

Multi-run donors are reduced to the selected run. This is the intended donor
policy, and the exact format difference is: the non-selected runs and their
text disappear; their native `charPrIDRef` and native `id` are not carried.
Because that would silently lose any other metadata, the source grammar
refuses a non-selected run carrying any attribute other than those two
(`paragraph_nonselected_run_attribute`). A valid multi-run abstract paragraph
whose extra runs carry only `charPrIDRef`/`id` remains supported. The
preservation claim is therefore scoped to the donor paragraph plus selected
run, not "every attribute anywhere in the old paragraph".

A new result paragraph is exactly:

```
<donor p start without id>
  <donor selected run start without id>
    <hp:t>escaped result text</hp:t>      (no hp:t when the result string is empty)
  </donor run close>
</donor p close>
```

When the result string is empty and the donor run was self-closing, the result
remains a self-closing donor run; otherwise the result is an explicitly closed
donor run with no `hp:t`. That empty paragraph remains addressable; the exact
shape is tested instead of claiming a synthetic `<hp:t/>`.

`paraPrIDRef`, `styleIDRef` and `charPrIDRef` therefore retain their existing
resource ids. This command never creates, clones into, or renumbers header
`paraPr`/`charPr` resources, so resource-range exhaustion is not reachable on
this path. Shared styles are never mutated.

## Structural rules

- The target must be a `hp:tc` in a body section with exactly one direct
  `hp:subList`; every structural child of that subList must be `hp:p`.
  Otherwise `UNSUPPORTED` / `cell_paragraph_resize_unsupported` (or
  `cell_paragraph_resize_body_only` for header/footer cells).
- Nested cells and nested tables are refused with the existing reasons.
- Every original paragraph (removed or donor) must pass a positional source
  grammar, not an element-name allowlist. Allowed owned structure is exactly:
  - `hp:p` -> `hp:run`* and `hp:linesegarray`*;
  - `hp:run` -> zero or one `hp:t` (an empty/self-closing run is a fallback
    donor only);
  - `hp:t` -> character data and entity references only, with no attributes;
  - `hp:linesegarray` -> `hp:lineseg`* (layout cache, intentionally dropped).
  Comments, processing instructions, CDATA, direct `hp:t` under `hp:p`, nested
  `hp:p`, a second `hp:t` in one run, inline `hp:nbSpace`/`hp:fwSpace`/
  `hp:hyphen`, native `hp:tab`/`hp:lineBreak`, fields, notes, objects, nested
  tables, foreign-namespace elements, unknown `hp:t` attributes, empty
  `hp:t` attributes and literal or entity-encoded TAB/LF/CR in source text all
  fail closed before any mutation. A non-selected run with any attribute
  other than native `id`/`charPrIDRef` fails with
  `paragraph_nonselected_run_attribute`. Ignorable whitespace-only character
  data between `hp:p`/`hp:run`/`hp:linesegarray` children is accepted and
  dropped; all other character data outside `hp:t` is refused. A missing
  direct `hp:run` is `paragraph_template_unsupported`; a self-closing `hp:p`
  cannot be a donor. This strict grammar never rejects an ordinary plain
  abstract paragraph (`hp:p`/`hp:run`/`hp:t` text) merely to avoid an edge
  case.
- Result text must contain no tab, line break or non-XML character. The legacy
  strict native-TAB policy is unchanged and no other command gains tab
  creation.
- Only paragraphs are replaced. Table grid, merges, row geometry
  (`hp:cellSz`, `hp:cellMargin`), `hp:tc` border references and every
  non-paragraph child remain byte-identical. The actual cache scope is the
  existing paragraph-flow policy: the table carrier's top-level paragraph
  ordinal through section end, plus every paragraph inside the table. That is
  broader than "the table only"; docs, MCP text and tests use this exact
  scope. It is not narrowed unsafely to satisfy wording.

## Node ids and remap

Retention is donor-based, not output-position-based:

- the first result index using donor `d` maps old paragraph `d` to that result
  index and keeps its node id, even when the index moves;
- later results using the same donor are new nodes;
- every old paragraph not used as a first donor is removed.

This lets `[7,8]` keep the original abstract/keywords paragraph nodes while
`[7,7,7]` keeps one and creates two. The commit gate receives a
`ParagraphRemap` whose `scope` is the subList stable path and whose `children`
vector is the exact old-index → new-index/`None` map. All affected descendant
paths are remapped by the existing model rule.

The result exposes:

- `paragraph[].created`: new paragraph node ids;
- `paragraph[].removed`: removed paragraph node ids;
- `paragraph[].retained`: `{nodeId, fromIndex, toIndex}` for old paragraphs
  whose index moved;
- `intents[]` of `cell.setText` with `expectedParagraphs`, the resolved
  `paragraphSources`, and `paragraphCountBefore`.

No result asks the caller to guess a new id. `retained` lists only moved
paragraphs; a donor retained at the same index is intentionally omitted (the
`ParagraphReport` contract says "moved").

## Atomicity and limits

- Request validation, donor bounds, donor template selection, plain-content
  checks, text checks and byte accounting all run before the single splice.
- A failing request leaves the draft/document unchanged. Batch steps keep the
  existing whole-batch rollback contract.
- `dryRun`, one revision, one undo unit and snapshot undo are unchanged.
- Result paragraphs are bounded to 1024. Source eligibility walks, donor
  templates, escaped target text, synthesized tags, the complete old→new remap
  vector and the predicted report are charged **before** allocation against
  the caller's remaining session allowance
  (`SessionExecutor::memory_used_bytes` is subtracted first), not against the
  configured maximum.
- `apply_with_budget` reserves a conservative `Document` clone estimate
  **before** cloning: `size_of::<Node>()` times the node capacity, every owned
  node/id/map/`String` capacity, and the package-entry name vector. Payload
  buffers are `Arc`-shared and not counted as copies. A budget below that
  estimate fails with `document_clone_budget` before any draft exists.
- The resize charge uses `size_of::<Option<usize>>()` for the remap (16 bytes
  on this target, not the old hard-coded 8), `size_of::<String>()` plus id
  payload for model ids, alias-aware `Template` size and owned capacities, and
  the actual `CreatedNode` envelope. The O(N) `table_of` and
  `anchor_enclosing_table` scans are charged before they run and counted as
  node visits; there is no unbounded per-cell global cache. Non-resize batch
  operations get a per-operation envelope charge, so mixed batches aggregate
  against the same remaining allowance.
- Error details and `Applied.budget_usage` expose clone bytes, operation
  bytes, resize bytes, predicted response bytes, node visits, finalizer visits
  and document/paragraph counts. Rollback is still a dropped `Draft`: the
  reservations are local counters, so a failed step releases them with the
  draft and exposes no revision/history/state.
- The report preflight is a hard response-bound check
  (`cell_paragraph_resize_response`), so a huge removed list fails before
  mutation instead of being silently truncated. Internal remap lists are
  always complete; a model removal-count mismatch is a
  `STATE_INVARIANT_ERROR`. The later full-candidate `compute_memory` check
  remains a second, not the first, resource gate.
- `expectedVersion` errors and read-only permissions are unchanged.

## Verification

`hae-verify` owns an independent `cell_resize` implementation written from a
separate recognition model, not a copy of the editor planner. It has four
phases:

1. a positional source-grammar walk (comments/PIs/CDATA, direct `hp:t`,
   nested `hp:p`, literal/encoded TAB/LF/CR, unknown `hp:t` attributes,
   inline spacing elements, foreign content, nested tables, and
   non-selected-run metadata that would otherwise be dropped all fail closed);
2. ownership/top-level and enclosing-table preflight **before any expected
   state change** (the cell's top-level owner must be a body `hp:p` and an
   enclosing `hp:tbl` must already exist in the source);
3. a candidate-recognition pass on the untrusted candidate before any
   expected splice: non-cache bytes outside the target cell, the cell's
   `cellAddr`/`cellSpan`/`cellSz`/`cellMargin`/`tc` start tag, every result
   paragraph's donor start tag minus only the native `id`, its single run
   start tag/refs, its text, and native-id stripping/duplication. Later batch
   steps that touch the same entry use the structural subset; text and outside
   bytes are then enforced by that step and the final exact package equality;
4. an independently derived expected package as a second witness. Final
   `verify_inner` comparison is still exact package equality.

It returns a verifier-side complete paragraph remap so later batch steps that
address a moved paragraph resolve correctly. Forged-candidate tests actually
mutate candidate bytes (wrong donor, dropped `x:keep`/`x:r`, dropped/reordered
paragraphs, actual duplicate native ids, table grid, opaque attributes) and
assert a specific verifier reason. Source-refusal tests use a genuinely
changed candidate, so the returned reason is the source reason, not an
unchanged-candidate byte mismatch.

What this independent proof catches: a candidate/editor divergence in source
eligibility, top-level/table ownership, donor p/run attributes and refs, text,
native-id stripping, duplicate ids, cell/table geometry, cache-excluded
outside bytes, and remap completeness. What it cannot catch: a mistake in the
normative SPEC shared by both implementations, `hae-model` invalid-reference
policy outside the XML contract, native Hancom layout/print semantics, or a
bug that both the editor and verifier make in the same wrong spec. It is not a
claim that "the decision was made twice by different code" is sufficient
independence; the candidate recognition and outside-byte proof are the
independent evidence.

## Compatibility and future conflicts

- Omitting both new fields is byte- and contract-compatible with the old
  exact-count behavior; the intent JSON omits the new fields.
- `requires.paragraphs=N` in capability discovery still describes the legacy
  exact-count path. `supportsParagraphCountChange` uses the same body-section
  and source-grammar predicate as the command, so a shape advertised as true
  cannot be refused for a structural source reason. Request-dependent result
  count and byte/response budgets remain runtime checks.
- The published schema expresses `text` vs resize, sources → opt-in,
  `paragraphs`/`paragraphSources` `maxItems:1024`, and rejects explicit
  `paragraphSources: null` at deserialization. Length equality is runtime-only
  and documented. The legacy omitted-fields exact-count contract is unchanged.
- `paragraphSources` indices are per-step pre-state, not batch-start indices:
  a second resize of the same cell in one batch indexes the paragraphs produced
  by the first resize.
- Native unqualified `hp:p`/`hp:run` `id` attributes on rebuilt paragraphs are
  removed so repeated donors cannot duplicate an id; a foreign `x:id`/`xml:id`
  is not the native attribute and is preserved. Bookmark/memo/field controls,
  which carry annotation ownership, are refused by the source grammar;
  header-level references to native paragraph ids are outside this contract.
- Other in-flight work (paragraph margins/vertical script, P3 draft API, P2
  copy/move, TAB r4) is not imported and gets no inherited green status. If
  that work also changes `CellSetTextParams`, `EditOp::CellSetParagraphs`,
  `VerifyOperation::CellSetParagraphs` or the paragraph report shape,
  re-anchor this patch against the frozen P1-r2 + P8-r3 manifest before
  integration. Do not merge a future `ParagraphReport` that already has a
  `retained` field blindly; keep one representation.
- P3 future identity tracking: the current contract derives `retained`,
  `created`, `removed` and the complete `ParagraphRemap` from the request and
  the pre-step model ids. If P3 introduces a separate persistent identity
  tracker, it must consume that same complete remap rather than re-derive
  "first donor use" independently; otherwise a duplicate donor or a reorder
  can alias ids. This patch does not assume any future tracker API.
- Scope residuals: only body-section plain cells whose paragraphs pass the
  strict/plain source grammar are supported. Legacy exact-count `text`/
  `paragraphs` behavior is unchanged. Protected/opaque markup (controls,
  fields, notes, objects, tables, comments, foreign elements) is refused with
  a precise fail-closed reason rather than silently dropped; this is not a
  narrowing of the user's full resize goal to "refusals only" — eligible plain
  abstract cells, including merged-span neighbours and a second body section,
  are positively covered.
