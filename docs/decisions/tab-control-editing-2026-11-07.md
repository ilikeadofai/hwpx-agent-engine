# Native tab controls and control-boundary editing (USERPRIORITY1)

> **2026-12-26 변경:** 아래의 "CDATA exact non-preserve span proof"와 본문 속 날것·인코딩 탭 교체는
> 채택하지 않았다. 저장 검증기는 두 범위를 모두 거절하며, 편집 가능 구간으로 알리지도 않는다.

- Date: 2026-11-07
- Repository: `/home/mattc/Documents/Codex/hwpx-agent-engine`
- Branch: `wip/stage1-model-edit`
- Scope owner: TAB / text-control core (`hae-edit`, `hae-verify`, additive
  `hae-model` discovery, shared registry/session, MCP descriptions, targeted
  tests and synthetic fixtures).
- Repair r2 executed `cargo fmt`, tests, Clippy, a release build and a live
  stdio MCP round-trip in its own disk-backed scratch snapshot. Shared sources
  were only read; the integration patch is
  `spikes/work/perfection-20261107/tab-control-review-repair-r2/patch/`.
  Windows Hancom open/save/print remains **not_checked**.

## 1. Frozen audit provenance

This contract was derived from the frozen audit report and its measurement
artifacts, not from the current source identity:

| Item | Value |
|---|---|
| Audit report | `spikes/work/perfection-20261106/generation-e2e-audit-r1.md` |
| Report SHA-256 | `008f895d2c79fcd571b893d4a584684bd3f054fa424d4c456b92e17e714a75e7` |
| Report seal | `spikes/work/perfection-20261106/generation-e2e-audit-r1/REPORT.sha256` (verified equal) |
| Artifact seal | `checks/artifact-sha256.txt` (verified: contains `../generation-e2e-audit-r1.md` with the same report hash and every measured artifact) |
| Installed `hae` | `0.3.0`, SHA-256 `e4befcd7a4062fa8585cdc78eb5c0b9b3f8a9e7da79d34bacd93a39124bbd734` |
| Installed `hae-mcp` | `0.3.0`, SHA-256 `accd4c75fd9e82a10f0f19dd20d36ba5358fa7ef09f5464aa8db2c1847b4373d` |
| Installed source manifest | `d71e710bfd18ca1ccf02c6fb18357b126cb2debd` |
| Fixture witness | `tests/fixtures/control-editing/tab-controls.hwpx` (new synthetic copy; originals untouched) |

The audited real TOC paragraph is `'  1. 중간 제목\t'` with
`textSpans=[{start:0,end:10}]` and the tab at grapheme 10. The installed 0.3
binary rejected:

- `text.replace range {0,0} text "A\tB"` → `INVALID_REQUEST` (tabs refused);
- `paragraph.insert text "A\tB"` → `INVALID_REQUEST` (tabs refused);
- `text.replace range {11,11} text "3"` → `INVALID_RANGE` (outside spans);
- `text.replace range {9,11} text "목3" controls=preserve` succeeded as
  `'  1. 중간 제목3\t'` with `CONTROLS_PRESERVED` offsets `[11]`.

The last result is the **backwards-compatible default** this change preserves.
No claim is made that the installed binary contains this source change.

## 2. Request contract

`text.replace` request (shared registry / MCP schema):

```json
{
  "target": "<paragraph nodeId>",
  "range": {"start": 9, "end": 11},
  "text": "목3",
  "controls": "preserve",
  "controlsPlacement": "beforeText"
}
```

`range` and `insertAt` are mutually exclusive; exactly one is required.
`range` remains half-open `[start,end)` in extended grapheme-cluster indices.

```json
{
  "target": "<paragraph nodeId>",
  "insertAt": {"control": 0, "placement": "after"},
  "text": "12"
}
```

- `insertAt.control` is the 0-based ordinal among the paragraph's **control
  pieces** in text order.
- Control pieces are: native `hp:tab`, native `hp:lineBreak`, and non-text
  run-level controls/objects (for example `hp:equation`, `hp:pic`,
  `hp:fieldBegin`, `hp:fieldEnd`, and one `hp:ctrl` wrapper as a single
  control). `hp:secPr` is a layout setting and is never counted. Character
  references such as `&#9;` are text/ref pieces, not native control pieces;
  address them with a grapheme boundary range instead. A wrapper's subtree is
  opaque; anchoring on a wrapper that contains a field marker is refused.
- Control indexes are request-local. They are not node IDs and are not stable
  across edits/reopen; re-query before composing a request after a change.
- `insertAt` requires non-empty `text`. An out-of-range index fails atomically
  with `INVALID_ARGUMENT` / `control_index_out_of_range`. An anchor at a field
  marker fails atomically with `INVALID_ARGUMENT` / `field_boundary_at_control`;
  a foreign-namespace control element that is reachable in an unlocked
  paragraph fails with `UNSUPPORTED_CONTENT_IN_RANGE` /
  `opaque_control_boundary`; a paragraph already locked for foreign/opaque
  markup fails earlier with `contains_opaque`. An anchor inside
  an `hp:t` with an uninterpreted attribute fails with
  `opaque_text_attributes`; a lexical barrier (comment/PI/CDATA) at the anchor
  codepoint fails with `barrier_at_boundary`. Inserting after a control whose
  next character extends the preceding grapheme (combining mark, ZWJ, variation
  selector) fails with `grapheme_boundary_unsafe`. Existing field-crossing range
  guards are unchanged.
- Discovery is additive: `edits["text.replace"].modes` may include `insertAt`
  and `controlAnchors` lists `{ordinal, kind, grapheme, codepoint, before,
  after}` with a per-side `available`/`reason`. At most 64 anchors are returned
  (`controlAnchorsTruncated`). Literal tabs and U+FFFC inside `hp:t` text are not
  native control ordinals; `&#9;` is a text/ref piece, and a run-level object
  occupies one ordinal. Clients must use these anchors instead of counting
  placeholder characters. Discovery now derives the same side reasons the
  planner enforces: a leading `hp:ctrl` makes `before` unavailable
  (`leading_ctrl_edge`), and a control followed by a combining mark/ZWJ makes
  `after` unavailable (`grapheme_boundary_unsafe`). CDATA/comment/PI adjacency
  stays `barrier_at_boundary`.

### 2.1 Zero-length ranges and paragraph edges

- A zero-length `range` at `start == end == 0` or
  `start == end == graphemeCount` is an **unambiguous paragraph-edge
  boundary**, even when the adjacent content is a tab/control. This is the
  backwards-compatible way to express the audited `[11,11]` request.
- The edge check is keyed by the codepoint at that grapheme boundary, matching
  the verifier (`grapheme_cps[pos]`), so a combining sequence earlier in the
  paragraph cannot hide a comment/PI/CDATA barrier. A barrier at the edge fails
  with `barrier_at_boundary`.
- A zero-length range at 0 whose first content unit is an `hp:ctrl` wrapper is
  refused with `UNSUPPORTED` / `leading_ctrl_edge`; text before a column/layout
  control has no verified native semantics. `insertAt {control:0,
  placement:"before"}` on the same leading `hp:ctrl` is refused with the same
  reason, and discovery marks that side `available:false`; a leading native tab
  is not a `ctrl` wrapper and keeps its `before` side.
- A zero-length range between two adjacent controls (no text/ref side and not a
  paragraph edge) is ambiguous and is refused with `INVALID_RANGE` /
  `ambiguous_control_boundary`. A non-control opacity cause is reported as
  `opaque_text_at_boundary` (opaque `hp:t` attribute) or `barrier_at_boundary`
  instead of being mislabeled as a control ambiguity. Use `insertAt` to name the
  control and side.
- All other zero-length ranges keep the previous rule: use a safe following
  text run, else a safe preceding run, else the empty-paragraph first run.

### 2.2 Replacement ranges crossing controls

- `controls=reject` (default) still refuses any range crossing a control with
  `RANGE_CROSSES_CONTROL`.
- `controls=preserve` keeps every covered control, never moves it across
  another control, and keeps its original raw XML bytes and relative order.
- `controlsPlacement=afterText` is the default and reproduces the audited old
  result: replacement text occupies the first covered text fragment; covered
  controls that followed it stay after the text. Leading controls that already
  precede all covered text are not moved.
- `controlsPlacement=beforeText` places the replacement text after the last
  covered control. Every surviving covered control precedes the inserted text.
  It requires `controls=preserve` (`controls_placement_requires_preserve`) and
  applies only to `range`, not `insertAt` (`controls_placement_not_applicable`);
  an unsupported combination is refused instead of being silently ignored.
  When no text carrier exists after the last control, the new text takes that
  control's run shape and `FORMAT_COLLAPSED` reports a differing covered shape.
- The option is discriminating, not cosmetic: for the fixture range `[9,11]`
  and text `목3`, `afterText` gives `'  1. 중간 제목3\t'` and `beforeText` gives
  `'  1. 중간 제\t목3'`.
- Unknown/opaque (`Other`) elements, comment/PI barriers, field markers,
  reversed/out-of-bounds ranges, and unsupported `hp:t` attributes still fail.
  This change does not make opaque clusters editable.
- **CDATA has an exact non-preserve span proof.** When a non-preserve range
  covers characters inside `<![CDATA[...]]>`, the planner keeps the untouched
  prefix/suffix as CDATA, inserts the escaped replacement as normal character
  data (so `]]>` cannot close or inject a section), and leaves every neighbouring
  ref/CDATA/native-tab byte untouched. `crates/hae-verify` re-derives the same
  splice independently. A native tab cannot be inserted into CDATA
  (`tab_in_cdata`), and a preserve range over CDATA is refused with
  `cdata_preserve_unsupported`. This is a real implementation, not a blanket
  "CDATA is unsupported" claim.
- A literal tab character in existing text and an encoded `&#9;` are both text
  scalars, distinct from a native `hp:tab`. A non-preserve range may replace
  either with an exact raw byte span. Literal CR/LF in text are refused with
  `line_break_in_text_range`; the advertised contract is tab-only. A
  replacement tab is always written as a native `hp:tab` element, never as a
  raw character.
- **Leading/nested ctrl.** A leading run-level `hp:ctrl` is refused before every
  insert fast path (`leading_ctrl_edge`) for both `range 0..0` and `insertAt`.
  An `hp:ctrl` nested inside `hp:t` is not valid owned grammar and is refused
  with `nested_ctrl_in_text` before or inside the text. A paragraph containing
  foreign/opaque markup is locked by the model; the planner and the independent
  gate both refuse text edits in it with `contains_opaque` (the unaddressable
  split is not advertised as available). If a foreign control were reachable
  outside that lock, `insertAt` still refuses it with
  `opaque_control_boundary`.
- **Guard order.** Range validity, control/field/CDATA scope and opaque `hp:t`
  attributes are checked before any tab-template lookup, so a tab-bearing
  invalid request reports its actual scope reason, never a masked
  `no_native_tab_template`.

## 3. Native tab representation

A literal tab (`U+0009`) in replacement or new-paragraph text becomes a native
`hp:tab` element, never a literal XML tab character and never an escape string:

```xml
<hp:t>LABEL<hp:tab width="17283" leader="3" type="2"/>12</hp:t>
```

- **Tab attribute provenance (scoped, per inserted tab, bounded).** The writer
  does not invent `width`/`leader`/`type`. Each literal tab in one request gets
  its own donor selection at its projected insertion codepoint, so a multi-tab
  request is not flattened to one donor. Tier 1 is a complete native tab in the
  target paragraph (nearest to that codepoint, ties to the earlier tab); tier 2
  is a complete native tab in the nearest paragraph with the same `tabPrIDRef`
  (preceding first, then following) and reports `TAB_GEOMETRY_COPIED`. The
  search is bounded (`MAX_TAB_DONOR_PARAGRAPHS`; refusals carry
  `donorSearchTruncated`) and never uses an unrelated first tab.
  `controlsPlacement=beforeText` selects from the actual post-control anchor,
  not `range.start`. An absent `hh:paraPr@tabPrIDRef` inherits tabPr 0 per the
  public OWPML model (`CParaShapeType::m_uTabPrIDRef` default 0); a missing
  paragraph `paraPrIDRef` or unresolved `paraPr` id is not defaulted.
  `hp:switch` contributes only the applicable `hp:case` (required namespace
  declared) or `hp:default` stop branch, so case/default stops are not unioned.
  If the target `tabPr` declares `hh:tabItem` stops, the donor's
  `type`/`leader` must match one of them; a donor from a different `tabPr` is
  never used. If neither context has a complete tab, the request fails closed
  with `UNSUPPORTED` / `no_native_tab_template`; plain text keeps working. This
  is a deliberate limit, not a claim that a bare `<hp:tab/>` is invalid or that
  the copied values are Hancom-canonical. The fixture's `width="17283"
  leader="3" type="2"` comes from the public corpus sample recorded in the
  independent review.
- **Width is copied, not computed.** `hp:tab@width` is a cached advance for the
  donor's cursor position. The engine has no font metrics or layout cursor, so a
  new tab at a different prefix may not have the width Hancom would compute.
  The public corpus maps `hp:tab@type` to `hh:tabItem@type` as 1=LEFT,
  2=RIGHT, 4=DECIMAL (3=CENTER is the remaining enum value, not
  corpus-witnessed), and `leader` 0=NONE / 3=DASH are witnessed; other leader
  values follow the vendored rhwp fill-type mapping. That validates the stop
  style, not the width. A section with no complete native tab still has no
  creation path; automatic width creation and a Windows Hancom round-trip
  remain **not_checked**. Public primary-source notes and the two open options
  (bounded layout computation vs. a validated explicit native tab spec) are in
  §7 below; the explicit-spec option does not close automatic creation.
- The emitted element uses the same namespace prefix as its enclosing `hp:t`
  (or the run for a newly created `hp:t`). In a default-namespace document it
  is `<tab width=.../>`; under a rebound/alternate prefix it follows that prefix.
- No header resource is created or changed. Paragraph-level `paraPrIDRef`,
  `styleIDRef`, run `charPrIDRef`, and the referenced `tabPr` definitions stay
  byte-identical. The new tab is placed in the target paragraph whose
  `tabPrIDRef` was used for donor validation; the definition is not rewritten.
  The control-editing fixture contains `hh:tabProperties`/`hh:tabPr id="0"` so
  the byte-preservation invariant is not vacuous.
- `paragraph.insert` text with tabs becomes one `hp:t` with interleaved
  `hp:tab` children; it does not create extra runs merely for tabs.
- Line breaks (`\n`, `\r`) remain `INVALID_REQUEST`. Existing native
  `hp:lineBreak` handling is untouched.
- `cell.setText`, `text.replaceAll`, `form.fill`, `field.setText` and
  `header.setText` keep their strict no-tab input contracts. A cell paragraph
  can still receive native tabs through `text.replace` targeted at that
  paragraph. The verifier now applies `TabPolicy::Refused` to `header.setText`
  and `TabPolicy::Allowed` only to `text.replace`.

### 3.1 Placement examples (source bytes)

Existing paragraph, audited TOC source:

```xml
<hp:t>  1. 중간 제목<hp:tab width="17283" leader="3" type="2"/></hp:t>
```

1. `range {11,11}, text "12"` (edge after trailing tab) creates a new sibling
   text unit after the existing one:

   ```xml
   <hp:t>  1. 중간 제목<hp:tab width="17283" leader="3" type="2"/></hp:t><hp:t>12</hp:t>
   ```

2. `insertAt {control:0, placement:"after"}, text "A\tB"` inserts at the named
   tab boundary inside the existing text unit:

   ```xml
   <hp:t>  1. 중간 제목<hp:tab width="17283" leader="3" type="2"/>A<hp:tab width="17283" leader="3" type="2"/>B</hp:t>
   ```

3. `range {9,11}, text "목3", controls:"preserve",
   controlsPlacement:"beforeText"` removes only covered text and puts the new
   text after the preserved tab:

   ```xml
   <hp:t>  1. 중간 제<hp:tab width="17283" leader="3" type="2"/>목3</hp:t>
   ```

4. `paragraph.insert position:"after", text:"LABEL\t12"` clones the target
   paragraph/run start tags and writes:

   ```xml
   <hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>LABEL<hp:tab width="17283" leader="3" type="2"/>12</hp:t></hp:run></hp:p>
   ```

## 4. History, dry run and verification

- `dryRun` uses the same planner/verifier and returns no revision or history
  entry; the source bytes remain identical.
- A real edit is one revision and one Undo unit. Undo restores the original
  package bytes; Redo restores the edited bytes and the same node IDs.
- The independent verifier derives the expected XML from the request and
  pre-edit source only. It does not call the edit generator. It checks exact
  expected payload bytes and, at the archive level, unchanged ZIP raw bytes for
  unaffected entries (the existing verifier contract).
- `CONTROLS_PRESERVED` still reports `count` and final grapheme `offsets`.
  Newly inserted tabs are control pieces, so the offsets account for them; the
  diagnostic still describes surviving original controls.
- A request that changes no text (for example a replacement with the same text
  and no structural difference) remains a no-op with no history entry.

## 5. Owned files

Implementation:

- `crates/hae-edit/src/text.rs`
- `crates/hae-edit/src/lib.rs`
- `crates/hae-edit/src/paragraph_structure.rs`
- `crates/hae-edit/src/replace_all.rs`
- `crates/hae-edit/src/narrow.rs` (strict header/footer caller)
- `crates/hae-edit/src/fields.rs` (strict field caller)
- `crates/hae-edit/src/char_format.rs` (format admission caller)
- `crates/hae-model/src/query.rs` (additive `insertAt`/`controlAnchors` discovery)
- `crates/hae-model/src/para.rs` (grapheme-extension predicate)
- `crates/hae-verify/src/text.rs`
- `crates/hae-verify/src/contract.rs`
- `crates/hae-verify/src/lib.rs`
- `crates/hae-verify/src/paragraph_structure.rs`
- `crates/hae-exec/src/registry.rs` (schema null tolerance, `beforeText` scope)
- `crates/hae-exec/src/session.rs` (request-layer policy)
- `crates/hae-exec/tests/editable_verified.rs` (modes now include `insertAt`)
- `crates/hae-edit/tests/text_format.rs`, `crates/hae-edit/tests/paragraph_structure.rs`

Tests/fixtures:

- `crates/hae-edit/tests/tab_controls.rs` (new)
- `crates/hae-edit/tests/tab_template_scope.rs` (new; contextual N1 donor tests)
- `crates/hae-verify/tests/tab_controls.rs` (new)
- `crates/hae-verify/tests/tab_template_scope.rs` (new; independent wrong-shape
  candidates)
- `crates/hae-exec/tests/tab_controls.rs` (new)
- `tests/fixtures/control-editing/tab-controls.hwpx` (new synthetic fixture)
- `tests/fixtures/control-editing/gen_tab_controls.py` (deterministic generator)
- `tests/fixtures/control-editing/tab-controls.provenance.json` (source/entry/
  package hashes, including the real `hh:tabPr id="0"` resource)
- `tests/fixtures/editing/editing_expected.json` (regenerated; the tab case is
  `applied`, and the partial CDATA range is `applied` with the exact
  prefix/suffix CDATA proof shared by the planner and save gate)
- `tests/fixtures/editing/gen_editing.py` (tab case + legend updated; the
  generator is the source of truth)
- `tests/fixtures/editing/tabs_control.hwpx` (native tab now carries the same
  complete attribute tuple)
- Existing `EditOp`/`VerifyOperation` test literals updated for the new fields.

Docs/MCP:

- `docs/decisions/tab-control-editing-2026-11-07.md` (this file)
- `crates/hae-mcp/src/descriptions.rs`

No Cargo manifest/lock, renderer, vendor, build script, frozen r3/r4 cache,
harness, user guide, or unrelated source was modified. The original user HWPX
and all corpus fixtures are read-only and unchanged.

## 6. Test plan and execution status

Repair r2 executed the Rust gates in its own disk-backed scratch snapshot
(HEAD `123c875b44ab4a3afc871dd6fc634d8777d9cdd1` + dirty/new files). Shared
sources were not modified; integration still needs to apply the repair patch
and re-run the gates on the integrated tree. Results are recorded in
`spikes/work/perfection-20261107/tab-control-review-repair-r2.md`.

- `hae-edit/tests/tab_controls.rs`
  - trailing-tab edge insertion + export/reopen text/control structure;
  - `insertAt` before/after discrimination, invalid index atomicity;
  - `controlsPlacement` default vs `beforeText` discrimination and diagnostics;
  - `paragraph.insert` native tab + header identity + reopen;
  - control-only, adjacent-control ambiguity, split-run controls, encoded
    char-ref preservation, CDATA byte preservation and CDATA tab refusal;
  - newline refusal with unchanged source, and an identical replacement no-op
    with no changed IDs;
  - alternate/default namespace prefix emission.
- `hae-verify/tests/tab_controls.rs`
  - hand-written expected candidates for edge insertion, `insertAt`, both
    `controlsPlacement` values, and new-paragraph tabs;
  - negative tamper: tab moved before/after text, literal XML tab, missing
    native tab, invalid control index, field anchor, ambiguous boundary.
- `hae-exec/tests/tab_controls.rs`
  - session-level `text.replace` dryRun/apply/export/reopen/Undo/Redo;
  - `controlsPlacement` + `paragraph.insert` end to end;
  - invalid boundary and newline atomicity with byte-identical source;
  - one-revision batch and failed-batch rollback with byte-identical source.

Required when Rust is handed over:

```text
cargo fmt --all -- --check
cargo test -p hae-edit --test tab_controls
cargo test -p hae-verify --test tab_controls
cargo test -p hae-exec --test tab_controls
cargo test -p hae-edit
cargo test -p hae-verify
cargo test -p hae-exec --test paragraph_structure
cargo test -p hae-mcp --test mcp_stdio
cargo clippy -p hae-edit -p hae-verify -p hae-exec -p hae-mcp --all-targets -- -D warnings
```

Then rebuild and run a live `hae-mcp` request against a synthetic TOC copy to
demonstrate `'  1. 중간 제목\t'` + page number export/reopen. The installed 0.3
binary cannot prove the new source behavior.

## 7. Deliberate limits / follow-ups

- No newline editing (`hp:lineBreak`) and no multi-paragraph text in one
  `text.replace`.
- No paragraph move/copy/template, batch created-ID references, layout map,
  indent/superscript/table feature work here; those remain separately owned.
- Character-reference tabs are not promoted to native tabs by this change.
- `controlsPlacement` has no effect when the range covers no control. It is
  intentionally scoped to preserve replacements that cross controls.
- The paragraph-insert first-run inheritance behavior measured by the audit
  (empty first run wins) is unchanged and recorded for the later
  template/copy owner.

## 7. Public primary-source notes: width and TAB-free creation

Read for design input only; this is not native validation.

- Hancom's public OWPML model (Apache-2.0,
  `hancom-io/hwpx-owpml-model`) was read at:
  `OWPML/Class/Para/tab.cpp` (`hp:tab`), `OWPML/Class/Head/tabItem.cpp`
  (`hh:tabItem`), `OWPML/Class/Head/TabDefType.cpp` (`hh:tabPr`),
  `OWPML/Class/Head/ParaShapeType.cpp` (`hh:paraPr`), and
  `OWPML/Class/Para/PType.cpp` (`hp:p`).
- `CTab` initializes `width`/`leader`/`type` to 0 and only serializes them; it
  has no font, cursor, or advance-to-next-stop computation. `CTabItem`
  initializes `pos` to -1 and stores a stop position plus `type`/`leader`/
  optional `unit`; `pos` is not an advance. `CParaShapeType` defaults
  `tabPrIDRef` to 0. `CPType` defaults `paraPrIDRef` to `(UINT)-1`, i.e. an
  absent paragraph reference is unset rather than silently 0.
- Consequence: `hp:tab@width` is a cached advance, and public model code exposes
  no way to derive it from `hh:tabPr`/`hh:tabItem` alone. Copying a complete tab
  proves native shape, not geometric correctness at a different prefix.
- Automatic TAB-free creation therefore remains **open**. The two honest
  options are (1) a bounded layout computation with renderer/native evidence,
  or (2) a validated explicit native tab specification supplied by the caller.
  Option (2) is a separate API and does not close the automatic creation
  requirement. A width-0 default is not used and native parity is not claimed.
