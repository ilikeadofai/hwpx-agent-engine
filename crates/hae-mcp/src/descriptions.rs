//! Human-readable MCP tool descriptions, one function per command.
//!
//! This file is a plain table on purpose: a UX writer rewrites the wording
//! here without touching any logic. Keep one `fn` per command and one row in
//! [`TABLE`]. The text is what the agent reads in `tools/list`, so name the
//! inputs the agent must supply and say when a call changes the document.

/// A description function; the table maps a command name to one.
pub type Describe = fn() -> &'static str;

fn command_list() -> &'static str {
    "List all registered commands with their JSON Schemas, supported status, and history/mutation policies. Preconditions: none (no open document required). Read-only; never modifies any document."
}

fn command_describe() -> &'static str {
    "Return the input/output JSON Schema, precondition flags (`requiresDocument`, `requiresExpectedVersion`, `supportsDryRun`), and support status for one command. Pass the dotted registry name in `command` (e.g., `text.replace` or `cell.setText`). Fails with `UNKNOWN_COMMAND` if the name is not registered; read-only."
}

fn document_open() -> &'static str {
    "Open an unencrypted `.hwpx` document or `.hwpwork` project from `path` (inside `--input-root`, or `--output-root` for saved projects) and return `documentId` and starting `revision`. Signed or track-changes documents open in read-only mode (queries and unedited export only). Refuses encrypted or malformed archives (`PACKAGE_REJECTED`), locked projects (`PROJECT_LOCKED`), paths outside allowed roots (`PATH_NOT_ALLOWED`), or oversize files (`RESOURCE_LIMIT`)."
}

fn document_inspect() -> &'static str {
    "Return a paged structural outline of the open document (`documentId`), including each element's `nodeId`, kind, parent, text preview, table dimensions, and per-command `edits` ({available, reason?, modes?, requires?}). A node is `editable` iff any edit is available; this does not imply text replacement. Paragraph `textSpans` lists up to 64 maximal replaceable [start,end) grapheme ranges; `textSpansTruncated` means later ranges were omitted. Cells report `childParagraphsEditable` for descendant text.replace access even when cell.setText is unavailable; cell `cell.setText` availability also reports `supportsParagraphCountChange` when the opt-in resize path can rebuild that cell. Pass `cursor` from the previous reply's `nextCursor` and optional `limit` to page through large documents; cursors invalidate when `revision` changes. Read-only; never modifies the document."
}

fn document_close() -> &'static str {
    "Close the open document (`documentId`), discard unsaved in-memory edits and session history, and release any `.hwpwork` project lock. Save with `project_save` or export with `document_export` first if you need to keep changes."
}

fn element_query() -> &'static str {
    "Search elements in the open document (`documentId`) by `kind` (`section`, `paragraph`, `table`, `cell`, `picture`, `equation`), exact codepoint substring `textContains` (paragraphs by default, or with `kind:\"cell\"` the innermost cell holding the text; any other kind is refused with INVALID_REQUEST), `ancestor` nodeId, or 0-based table cell coordinates (`table` nodeId, `row`, `col`). Returns all matching elements with their `nodeId`s (never auto-picks the first match) and reports matches split across grapheme boundaries in `unalignedMatches`. Each match includes per-command `edits`; `editable` means any command is available. For text.replace choose a non-empty subrange of paragraph `textSpans` ([start,end) grapheme indices; capped at 64, see `textSpansTruncated`). For blocked cell.setText, `childParagraphsEditable` means at least one descendant paragraph supports text.replace; query by `ancestor`. Apply edits.requires arguments when present. Advertising uses default arguments otherwise; preserve-only subranges are not exhaustively listed, including on no_text_span paragraphs. To read a document's text use `includeText:true` instead of one element_get per paragraph: each paragraph match then has its full `text` and `graphemeCount` (same offsets as element_get and edit ranges), each cell match has `paragraphs` (`nodeId`, `text`, `graphemeCount`; nested tables included), and other kinds get no text. Giving `includeText:true`, `limit` (default 100, max 500) or `cursor` pages the reply: `total` counts all matches and `nextCursor` is null on the last page; repeat the same arguments with `cursor`. A page may hold fewer than `limit` matches to stay in the response size limit, and a cursor from another revision fails with VERSION_CONFLICT. Text is complete when `textTruncated` is false; one paragraph or cell too large for a response has `textTruncated:true` and `textContinuation`: call the tool named in `command` with `params` unchanged for the rest (`textStart` is the grapheme it resumes at). Read-only; use returned `nodeId`s as `target` in edit tools."
}

fn element_get() -> &'static str {
    "Return full properties, `outline.edits` command availability, paragraph `outline.textSpans`/`textSpansTruncated` (up to 64 maximal replaceable grapheme intervals), cell `outline.childParagraphsEditable`, and complete text (with grapheme cluster count) for a single element identified by `target` (`nodeId` from `document_inspect` or `element_query`) in `documentId`. Fails with `TARGET_NOT_FOUND` if `target` does not exist. Read-only; never modifies the document."
}

fn link_list() -> &'static str {
    "List the HYPERLINK fields of the open document (`documentId`) in document order: containing paragraph `nodeId`, fieldBegin `id`/`fieldid`, every `hp:parameters` entry's raw kind/name/value (`Command`, `Path`, `Category`, `TargetType`, `DocOpenType`, ...), display text, and whether the target is inside this document or external. `displayText` is the field's `hp:script` text when present, otherwise the character data between the fieldBegin and its matching fieldEnd (`displayTextSource`: script/between/none); Hancom can write both markers next to each other, leaving `displayText` empty. `reference.scope` is `internal` (Category `HWPHYPERLINK_TYPE_HWP`, a `#`-Path, or a `?`-Command bookmark), `external` (Category `URL`/`EMAIL`, or an addressed Path/Command head), or `unknown` when nothing identifies the target; `reference.target` repeats `Path`, else the `Command` head with `\\` escapes resolved. Optional `scope` limits the list to one nodeId and its descendants. Pass `cursor` from `nextCursor` and optional `limit` (default 100, max 500) to page; `total` counts filtered links and cursors invalidate when `revision` changes. Read-only; never modifies the document."
}

fn trackchange_list() -> &'static str {
    "List the revision marks of the open document (`documentId`): for each `hp:insertBegin`/`insertEnd`/`deleteBegin`/`deleteEnd` mark the containing paragraph `nodeId`, `section`, mark `id`, `TcId`, `paraEnd`, and the codepoint `textOffset` inside its `hp:t`, resolved against the header records as `changeType` (Insert/Delete/CharShape/ParaShape), `date`, `authorId`, and `authorName`. The reply also carries every header `changes`/`authors` record (from `hh:trackChanges`/`hh:trackChangeAuthors`), `readonlyReasons`, and `hasTrackChanges`. Documents carrying track changes stay read-only (edits are refused with `UNSUPPORTED`/`document_readonly`); this tool only reports them and never lifts that lock. Optional `scope` limits marks to one nodeId and its descendants. Pass `cursor` from `nextCursor` and optional `limit` (default 100, max 500) to page; `markCount` counts filtered marks and cursors invalidate when `revision` changes. Read-only; never modifies the document."
}

fn bookmark_list() -> &'static str {
    "List the bookmark markers of the open document (`documentId`) in document order: for each marker the containing paragraph `nodeId`, its `section`/`entry`, the marker shape (`bookmark` for an `hp:bookmark` element, `field` for `hp:fieldBegin type=\"BOOKMARK\"`), the `name` attribute, `id`/`fieldid`, the marker's `graphemeOffset` inside its paragraph text, and (field form) the matching `hp:fieldEnd` paragraph/offset plus every `hp:parameters` entry raw. `name` is `null` for a marker that carries no name attribute or an empty one — Hancom writes nameless bookmarks and nothing is inferred from parameters or nearby text. Duplicate names are listed once per marker. Optional `scope` limits the list to one nodeId (section, table, cell, or paragraph) and its descendants. Pass `cursor` from `nextCursor` and optional `limit` (default 100, max 500) to page; `total` counts filtered markers and cursors invalidate when `revision` changes. Read-only; never modifies the document."
}

fn memo_list() -> &'static str {
    "List the memos of the open document (`documentId`) in document order. A memo is a `hp:fieldBegin type=\"MEMO\"` control (what Hancom saves and HWP files converted to HWPX hold) or a grouped `hp:memo` element; each item reports `source` (`field`/`memo`), `id` (`ID` parameter or `hp:memo@id`), `beginId`/`fieldId`, `number`/`rawNumber`, `author`, `createdAt`, `memoShapeIdRef` and the exact-match `shape` resolved from `hh:refList/hh:memoProperties/hh:memoPr`, the memo's `paragraphNodeId` anchor and `graphemeOffset`, `parentBeginId` for reply links recorded in `Contents/memoExtended.xml`, `paragraphCount`, `paragraphs` (each with `nodeId`, full `text`, `preview` of the first 120 graphemes, `previewTruncated`, `graphemeCount`), the joined `text`, and the raw `hp:parameters` for field memos. Missing attributes stay `null` (never invented); `hidden` is reported only when the marker states a boolean `hidden` attribute. Optional `scope` limits the list to memos anchored in one nodeId and its descendants. Pass `cursor` from `nextCursor` and optional `limit` (default 100, max 500) to page; `total` counts filtered memos and cursors invalidate when `revision` changes. Read-only; never modifies the document."
}

fn section_get_page() -> &'static str {
    "Read the page setup of one existing section, chosen by `scope` (nodeId of the top-level paragraph that contains `hp:secPr`) or `sectionIndex` (0-based, default 0); supplying both is refused. Returns `landscape`, `width`, `height`, `gutterType`, `margins`, `textDirection`, `spaceColumns`, `startNum` (`pageStartsOn`, `page`, `pic`, `tbl`, `equation`), `visibility`, and `grid`, each as `{\"value\":…,\"source\":\"explicit\"|\"unspecified\"}`. Values come from XML attributes only: absent attributes are `null` with `unspecified`, and HWPUNIT measurements are never substituted from inherited or application defaults. Flags keep their stored numeric form. Column count/width (`colPr`) and page-number display controls are read-only here. Read-only; never modifies the document."
}

fn section_set_page() -> &'static str {
    "Change only the page properties you name in existing section target (`scope` nodeId of the `secPr` paragraph, or `sectionIndex` 0-based default 0): `landscape` (`NARROWLY`/`WIDELY`), `width`/`height` (HWPUNIT, >= 1), `gutterType` (`LEFT_ONLY`/`LEFT_RIGHT`/`TOP_BOTTOM`), and `margins` (`left`, `right`, `top`, `bottom`, `header`, `footer`, `gutter`). Unnamed attributes, children, and other sections keep their original bytes. `landscape` does not swap the stored `width`/`height`; the swap applies only to the body-area check. The call is refused with `INVALID_REQUEST` (`non_positive_body_area`) when the resulting body width or height (width minus left/right and the horizontal gutter; height minus top/bottom/header/footer and the vertical gutter) is not positive, and with `UNSUPPORTED` (`structure_change_unsupported`) when a required original measurement is missing or the section/`secPr`/`pagePr`/`margin` shape is not supported — missing elements are never created, though named missing attributes are added. Requires `expectedVersion` (`VERSION_CONFLICT` if stale -> re-query). Because the paper area changes line breaking, every `linesegarray` cache in that section (table cells included) is removed while other sections are preserved. Supported in `command_batch` as one undo unit; `dryRun: true` validates without changing the document, revision, or history."
}

fn section_set_page_numbering() -> &'static str {
    "Change only the page numbering you name in existing section target (`scope` nodeId of the `secPr` paragraph, or `sectionIndex` 0-based default 0): `pageStartsOn` (`BOTH`/`EVEN`/`ODD`) and `page` (start number, >= 0). The `pic`, `tbl`, and `equation` counters, all other attributes, and other sections are preserved byte-for-byte; no page-number display control is created. A request naming neither field is refused, as is a value outside the listed enums. Requires `expectedVersion` (`VERSION_CONFLICT` if stale -> re-query). Like the other section edits, the changed section's `linesegarray` caches are removed because layout may change; body text and `PrvText` are untouched. Supported in `command_batch`; `dryRun: true` previews without committing."
}

fn section_set_visibility() -> &'static str {
    "Change only the first-page visibility flags you name in existing section target (`scope` nodeId of the `secPr` paragraph, or `sectionIndex` 0-based default 0): `hideFirstHeader`, `hideFirstFooter`, `hideFirstPageNum`, `hideFirstEmptyLine`, `showLineNumber` (booleans) and `border`/`fill` (`SHOW_ALL`/`HIDE_ALL`/`SHOW_FIRST`/`HIDE_FIRST`). Attributes outside this list (for example `hideFirstMasterPage`) and other sections keep their original bytes. A request naming no flag is refused, as is an unlisted enum value. Requires `expectedVersion` (`VERSION_CONFLICT` if stale -> re-query). Removes the changed section's `linesegarray` caches only; body text and `PrvText` are untouched. Supported in `command_batch`; `dryRun: true` previews without committing."
}

fn style_list() -> &'static str {
    "Read header resources with kind=style/charPr/paraPr/borderFill/fontFace (optional; omitting it lists the first four, not fonts), limit=1..500 and cursor from nextCursor. Returns items with ID, XML properties, resolved font faces and literal reference counts (body versus other XML), plus document-wide unresolvedReferenceCount/unresolvedBodyReferenceCount and up to 20 unresolvedExamples; counts are not character counts. kind=fontFace returns one item per face name (attributes.face, id null) with every defining language in fonts[]; pass that face to text_format props.font. ambiguous=true marks a face one language defines twice; text_format refuses it as font_ambiguous. Read-only; requires an open document, no expectedVersion; cursors bind to document/revision/filter."
}
fn table_get() -> &'static str {
    "Read tables in the document or scope (section/paragraph nodeId), or one table nodeId in table; optional limit=1..500/cursor. Returns items with rows/cols, explicit cell addresses/spans, HWPUNIT sizes/margins, paragraph counts/previews, border references, spacing and outer margins; coveredCells comes only from complete explicit spans and identifies overlapping actual cells without guessing. Missing XML values are null; read-only, no expectedVersion; oversized single tables fail RESOURCE_LIMIT."
}
fn picture_list() -> &'static str {
    "Read picture items, optionally within scope (section/paragraph nodeId), with limit=1..500/cursor. Reports containing paragraph, frame position/size, orgSz/curSz, media reference/payload SHA-256, caption, crop comparison, effects/shadow/flip/reverse, literal isEmbeded and external status; otherPictureNodeIds lists document-wide references to the same media. Missing values stay null and external resources are never fetched; read-only, no expectedVersion."
}

fn field_list() -> &'static str {
    "List fields in documentId, optionally restricted to scope (paragraph, cell, table or section nodeId) and paged with limit (default 100, max 500) plus the revision-bound nextCursor. Returns containing paragraph nodeId, type, name, fieldid/id, decoded Command and commandRaw (original parameter inner XML), current text, empty/multiParagraph/nested/inCell flags, paragraphIds, setTextSupported and reason. `CLICK_HERE` (Hancom's real 누름틀 spelling), `CLICKHERE` (synthetic fixture spelling) and `HYPERLINK` are fill candidates; MEMO/proofreading fields are query-only. Read-only; no expectedVersion required. Multi-paragraph fields intersecting scope are listed with their starting nodeId."
}
fn field_set_text() -> &'static str {
    "Replace only field value text in target (containing paragraph nodeId), with text (no tabs/newlines). Select by optional name and/or fieldid (matches fieldid or id); occurrence is a 0-based index among matches. Default index is 0 only for an unambiguous match; multiple matches without occurrence return AMBIGUOUS_TARGET. Missing/out-of-range selectors return TARGET_NOT_FOUND. Supports `CLICK_HERE`/`CLICKHERE`/`HYPERLINK`; rejects other types, multi-paragraph/nested fields, objects/tabs, CDATA/comments/PI or opaque markup with a reason. Preserves fieldBegin/fieldEnd and every attribute/parameter byte, existing runs and shapes; text goes into the first carrier, others become empty. An empty field may use a text carrier in the existing run; no model nodes are created. Requires documentId/current expectedVersion, supports dryRun and command.batch, and one undo unit with exact byte restoration. VERSION_CONFLICT means re-query. HYPERLINK Command/URL is never changed. Verified against synthetic fixtures and the public 간이기안문/일반기안문 templates that carry real `CLICK_HERE` fields; private 공문서 and Windows Hancom rendering remain unverified."
}

fn hwp5_inspect() -> &'static str {
    "Read a legacy HWP 5.0 binary document (`path`, ending in `.hwp`, inside `--input-root`) directly; no open document is required and the file is never modified. Returns the FileHeader `version` (`5.1.0.1` form), `compressed`, `encrypted`, `distribution`, `drm` flags and raw `properties`; container `sectionCount` (from `BodyText/SectionN` streams), `paragraphCount`, `charCount`; per-section counts; and a page of paragraphs (global `paragraphIndex`, `sectionIndex`, record `level`, `charCount`, `preview`, `previewTruncated`). `previewChars` caps each preview (default 120, 1..=1000) and `limit` the page (default 100, 1..=500); pass `cursor` from `nextCursor` to continue (the cursor binds to the file SHA-256, so different file bytes give VERSION_CONFLICT). Paragraph text is decoded from UTF-16LE with control characters removed (line break -> newline, tab kept, non-breaking/fixed spaces mapped; auto-number text is not invented), so `charCount` counts Unicode scalar values of the text this reader can see, and nested table-cell paragraphs are included. Encrypted (`encrypted`), distribution (`distribution_unsupported`) and DRM documents, missing parts (`missing_component`) and damaged containers or record streams (`malformed_compound_file`, `malformed_record_stream`) are refused with PACKAGE_REJECTED; size/paragraph ceilings are RESOURCE_LIMIT. Read-only; this does not read or change the HWPX session document."
}

fn text_replace() -> &'static str {
    "Replace a paragraph grapheme range [start,end), insert non-empty text at [p,p), or insert before/after an existing control. Supply exactly one of range or insertAt (explicit null is treated as absent). Literal tabs in text become native hp:tab elements in the same namespace and run, never raw tab characters. Each inserted tab gets its own contextual donor at its actual insertion codepoint; `controlsPlacement=beforeText` uses the real post-control anchor, not `range.start`, and a multi-tab request is not flattened to one donor. Tier 1 is a complete native tab in the target paragraph (nearest to the projected tab codepoint); tier 2 is a complete native tab in the nearest paragraph with the same tabPrIDRef (warning TAB_GEOMETRY_COPIED; width is copied, not recomputed). An absent hh:paraPr@tabPrIDRef inherits tabPr 0 per the public OWPML model; a missing paragraph paraPrIDRef is not defaulted. The donor search is bounded (donorSearchTruncated in the refusal detail), so no unrelated first tab and no unbounded document scan decides the shape. A tabPr hp:switch contributes only its applicable case or default stop branch, not a union. If neither context has a complete native tab, a request containing a literal tab fails with UNSUPPORTED (reason no_native_tab_template); no geometry is invented and TAB-free sections still have no automatic creation path (explicit donor geometry is not a computed-width implementation). Line breaks are still refused. A leading run-level hp:ctrl is refused with reason leading_ctrl_edge before every fast path; insertAt before it is refused with the same reason, while a leading native tab keeps its before side. An hp:ctrl nested inside hp:t is not valid owned grammar and is refused with nested_ctrl_in_text before or inside the text. A paragraph containing foreign/opaque markup is refused with contains_opaque for both range and insertAt (the split is not advertised as available); a reachable foreign control anchor also refuses insertAt with opaque_control_boundary. Ranges covering CDATA, or a literal or encoded tab/CR/LF character in text, are refused; they are not part of the advertised textSpans. Invalid range/control/field/CDATA reasons are reported before any tab-template lookup. Between controls use insertAt {control, placement: before|after}, where control is the 0-based ordinal among native control pieces only (tabs, line breaks, objects, field markers); literal tabs/U+FFFC in text are not control ordinals. Check edits[\"text.replace\"].controlAnchors for each ordinal, kind, grapheme/codepoint offset and per-side availability/reason (field_boundary_at_control, opaque_control_boundary, opaque_text_attributes, barrier_at_boundary, leading_ctrl_edge, grapheme_boundary_unsafe); discovery derives the same refusals the planner enforces, so an available:true side is accepted by the planner unless another paragraph-level precondition applies; invalid indexes fail atomically with control_index_out_of_range. insertAt after a control followed by a combining mark/ZWJ is refused with grapheme_boundary_unsafe. Check edits[\"text.replace\"].modes (replace/insert/insertAt) and apply requires arguments (e.g. controls=preserve); default controls=reject requires a subrange/position in textSpans. Empty paragraphs advertise {start:0,end:0}; insertion uses the following character run, then preceding run, then the empty paragraph first run, then the paragraph-edge/control rule. controls=preserve changes only text fragments and keeps objects/tabs/line breaks in original XML order; crossing field markers is refused; leading objects stay before the first text fragment. controlsPlacement=afterText (default) keeps the old placement (new text at the first covered text fragment; covered controls after it stay after), while beforeText puts the new text after the last covered control so surviving covered controls precede it; beforeText requires controls=preserve, applies only to range, and reports FORMAT_COLLAPSED when the control run's shape differs. surviving controls never cross or reorder. Existing empty hp:t may be reused; no text fragment means UNSUPPORTED_CONTENT_IN_RANGE. CONTROLS_PRESERVED reports count and new grapheme offsets. Unsupported markup/attributes still fail. Requires expectedVersion; VERSION_CONFLICT means re-query. dryRun=true verifies without committing. Tested examples: {\"target\":\"<toc paragraph>\",\"insertAt\":{\"control\":0,\"placement\":\"after\"},\"text\":\"12\"} appends the page number after the existing tab; {\"target\":\"<toc paragraph>\",\"range\":{\"start\":9,\"end\":11},\"text\":\"목3\",\"controls\":\"preserve\",\"controlsPlacement\":\"beforeText\"} produces label + tab + new text; {\"target\":\"<toc paragraph>\",\"range\":{\"start\":11,\"end\":11},\"text\":\"A\\tB\"} also accepts the unambiguous end boundary and creates a native tab with the existing tab's attributes."
}

fn text_replace_all() -> &'static str {
    "Replace every exact match of `find` with `text` in one atomic step (one revision, one undo unit). Searches the whole document, or only `scope` (nodeId of a section, table, cell or paragraph) and the paragraphs below it, table cells included. Matching is exact Unicode codepoints, leftmost and non-overlapping per paragraph; a match is replaced only if it lies wholly inside the paragraph's editable `textSpans`. Matches that cross an object, tab, line break or field marker, split a grapheme cluster, touch unsupported markup, or sit in a locked paragraph are skipped and reported: `skippedCount`, `skipped[]` (per reason `crosses_control`, `grapheme_boundary`, `unsupported_markup`, `paragraph_not_editable` with `count` and up to 50 `locations` {nodeId, range}) and a `MATCHES_SKIPPED` warning; nothing is skipped silently. `find` must not be empty; `text` may be empty (deletes matches) but has no tabs/newlines. More than `maxMatches` (default 1000, max 10000) replaceable matches is refused with `RESOURCE_LIMIT` before anything is changed. Result: `replacementCount`, `paragraphCount`, and `matches[]` previews ({nodeId, range, before, after}; first 200). Run with `dryRun: true` first to review the list; the real call uses the same rules. Requires `expectedVersion`; `VERSION_CONFLICT` means re-query. Any failure leaves the document unchanged; `history_undo` restores the previous bytes. Character shapes inside a match collapse to the first one (`FORMAT_COLLAPSED`)."
}

fn equation_list() -> &'static str {
    "List equations in documentId or scope nodeId. Returns equation nodeId, paragraphNodeId, id, decoded script and scriptRaw (exact inner XML), shapeComment, size and all equation properties. Optional limit 1..500 (default 100) and nextCursor; cursor binds to document, scope and revision. Empty/absent/opaque scripts remain visible. Read-only."
}
fn equation_get() -> &'static str {
    "Read equation target (existing equation nodeId), with all equation_list fields and paragraphTextPreview (first 60 graphemes). scriptRaw preserves XML entity spellings, script contains decoded characters when readable. Missing/wrong-kind targets fail. Read-only."
}
fn equation_set_script() -> &'static str {
    "Replace only hp:script text of equation target with nonempty script. XML text escaping is automatic: pass literal script characters, not XML-encoded text. Attributes, size, position, margins and comment are preserved. Refuses opaque script markup, XML-forbidden characters, unbalanced groups and unverified backslash/quoted/control notation. No LaTeX/MathML conversion or full equation grammar validation. Emits `EQUATION_FONT_PREFIX_AMBIGUOUS` (warning) when an exact-case `rm`/`RM`/`it`/`IT`/`bold`/`BOLD` token is glued to an ASCII alphanumeric, because the pinned HWP equation lexer consumes that prefix as a font command (for example `RMS` -> `RM` + `S`); the warning carries codepoint/UTF-8 offsets and never rewrites or rejects the script. Requires current expectedVersion; supports dryRun, command_batch and byte-exact history_undo."
}
fn equation_set_properties() -> &'static str {
    "Set only supplied props on equation target: baseLine (uint32), textColor (#RRGGBB), font, baseUnit (positive uint32), lineMode (CHAR or LINE), version. At least one property; strings must be nonempty XML text without controls. Script and size remain byte-identical; no size recalculation or equation creation. Requires current expectedVersion; supports dryRun, command_batch and byte-exact history_undo."
}
fn equation_measure() -> &'static str {
    "Measure a bounded HWP equation script with the configured sandboxed `rhwp` renderer and return a suggested HWPUNIT `width`/`height` (`1..=1000000`) for `equation.insert`. `script` uses the same bounded HWP equation notation as `equation_insert` (validated identically; Unicode/LaTeX bodies are refused, never converted) and `baseUnit` (default 1000, positive, <= 1000000) is the value the insert will write. The reply carries `width`, `height`, `baseUnit`, `source` (`rhwp`), `renderer` provenance (name, version, binary/probe/output SHA-256, commit, sandbox) and `nativeComparison` (`not_checked`). This is a renderer-consistent suggestion, not a Hancom Office sizing claim and never a heuristic estimate; the dimensions `equation_insert` receives stay authoritative. Document-free and read-only: no open document is required and no document bytes, revision, history or snapshots change on success or failure. A suspicious exact-case `rm`/`RM`/`it`/`IT`/`bold`/`BOLD` prefix glued to an ASCII alphanumeric returns the same `EQUATION_FONT_PREFIX_AMBIGUOUS` warning as `equation_insert` (with codepoint/UTF-8 offsets); the measured box is unchanged. Fails with `RENDERER_UNAVAILABLE` (`renderer_not_configured`) when the renderer is not configured and never falls back to an estimate."
}

fn text_format() -> &'static str {
    "Apply character properties to a non-empty half-open grapheme `range` in paragraph target (nodeId), or to the whole paragraph when `range` is omitted (in command_batch: its text as the preceding steps left it; intents[].range reports what was used). An empty paragraph is refused with INVALID_RANGE (empty_paragraph), and a whole paragraph holding tabs, objects or other controls still needs controls=preserve. props requires one or more of bold, italic, underline, strikeout (booleans), heightHwpunit (integer 100..100000), textColor (#RRGGBB), font (exact face name already defined in the document; list names with style_list kind=fontFace and use one with ambiguous=false), script (superscript, subscript or normal; the first two replace each other, normal removes both). font sets fontRef only for the languages (hangul, latin, hanja, japanese, other, symbol, user) whose own font list has that face; intents[].fontLanguages names them and fontLanguagesUnchanged names the rest. A font request that changes nothing has no intent; an info diagnostic FONT_ALREADY_SET carries the same two lists in detail. No font definition is ever added: UNSUPPORTED with reason font_not_in_document (detail.availableFonts lists usable faces, detail.ambiguousFonts unusable ones; both bounded), font_ambiguous (one language defines the face twice) or font_shape leaves the document unchanged. Split run/text carriers while preserving other attributes, original text/entity bytes and unselected shapes. Reuse an identical charPr or append a new one. Without `range`, runs that differ in shape each keep their other properties, with one new charPr per distinct source shape. An explicit `range` may append at most one: if it needs more it fails with UNSUPPORTED (multiple_charPr_required); omit `range`, or split it (command_batch keeps one undo unit). A tab or line break stored as plain text in the range fails with UNSUPPORTED_CONTENT_IN_RANGE (raw_control_character) even with preserve; format the text around it. controls=reject by default; preserve leaves tabs/objects in their original shape and position, but field boundary crossings and opaque markup fail. Requires documentId and current expectedVersion; on VERSION_CONFLICT re-query. dryRun validates without changing document/history. Supported in command_batch; one call/batch is one undo unit."
}

fn paragraph_format() -> &'static str {
    "Update paragraph `target` (`nodeId` from `document_inspect`/`element_query`) with `alignment` (`left`, `center`, `right`, `justify`, `distribute`, `distributeSpace`), `lineSpacing` (`{\"kind\": \"percent\", \"value\": 1..=1000}`) and/or the optional flat booleans `keepWithNext`, `keepLines`, `widowOrphan`, `pageBreakBefore` (true/false; the same-named `hh:breakSetting` attribute is written as `1`/`0`), reusing or cloning the paragraph shape without altering global styles. A requested flag whose existing `hh:breakSetting` element or attribute is missing fails with `UNSUPPORTED` (`paraPr_shape`) instead of being synthesized. Requires `expectedVersion` equal to the current revision (`VERSION_CONFLICT` if stale → re-query). Refuses read-only documents or uncloneable shapes (`UNSUPPORTED`), missing targets (`TARGET_NOT_FOUND`), or calls with none of the options set (`INVALID_REQUEST`). Set `dryRun: true` to preview without changing the document."
}

fn cell_set_text() -> &'static str {
    "Replace cell target (nodeId) text; merged anchor cells are supported. Supply exactly one of text (one paragraph only) or paragraphs. Legacy/default paragraphs requires exactly the existing paragraph count and only replaces text. Set allowParagraphCountChange=true to grow or shrink the paragraph count atomically; the optional paragraphSources array supplies, for each result paragraph, a 0-based donor index into the ORIGINAL cell paragraph list (e.g. 11 source paragraphs to 2 results with donors [7,8]). Omitted donors survive by position and extra paragraphs clone the last source paragraph. A donor run is the first run whose hp:t contains visible text; visible excludes Unicode whitespace and the documented zero-width/default-ignorable set, and a fully blank/zero-width paragraph falls back explicitly to its first run. Donor hp:p paraPr/style attributes and the selected run charPrIDRef are cloned; only the native unqualified id is removed. Non-selected runs are intentionally replaced, so their charPrIDRef/native id are not carried; any other attribute on a non-selected run is refused with paragraph_nonselected_run_attribute instead of being silently dropped. Resize refuses, before mutation, native tabs/line breaks, controls, fields, objects, nested tables/cells, foreign markup, comments/PIs/CDATA, direct hp:t (including after a run), nested hp:p, two hp:t in one run, inline spacing elements, unknown or empty hp:t attributes, literal/entity-encoded tabs/newlines, a source paragraph with no run, and an empty result array (an empty result string is allowed). It never needs new paraPr/charPr resources. It reports exact created/removed paragraph nodeIds and retained old→new index mappings; a removed list too large for the response budget fails with RESOURCE_LIMIT before mutation rather than being truncated. Cache invalidation follows the existing paragraph flow policy: the table carrier's top-level paragraph through section end, plus every table paragraph. controls=preserve keeps inline objects/tabs/line breaks only on the legacy path. Check edits[\"cell.setText\"].available and its requires guidance (requires.paragraphs=N is the legacy exact count; requires.controls=preserve applies only when controls must survive). The schema requires paragraphSources to be a non-null array of at most 1024 indices and requires allowParagraphCountChange=true when it is present. Requires expectedVersion; on VERSION_CONFLICT re-query. dryRun=true verifies without changing document or history."
}

fn table_set_column_widths() -> &'static str {
    "Set table target's positive HWPUNIT widths array (exact colCnt) or uniform width. Updates merged cellSz by column sums and the absolute table width; reports tableSize and changedCells in intents. Zero-spacing, complete, determinable grids only; effective margins require content space. Requires expectedVersion; supports dryRun, atomic batch and exact Undo. To add or remove rows/columns use `table_insert_row`/`table_delete_row`/`table_insert_column`/`table_delete_column`."
}
fn table_set_row_heights() -> &'static str {
    "Set table target's positive HWPUNIT heights array (exact rowCnt) or uniform height. Updates each cellSz by row-span sums and the absolute table height. Stored heights are minimum extents; Hancom may grow rows for text. Refuses indeterminate merged grids or margin violations. Requires expectedVersion; supports dryRun, batch and Undo."
}
fn cell_set_format() -> &'static str {
    "Set existing cell target's borderFillId (string or integer), background (#RRGGBB or none), and/or partial cellMargin {left,right,top,bottom}. Unknown IDs return TARGET_NOT_FOUND. Default createResources=false reuses only an existing borderFill with identical borders and fill; no match returns UNSUPPORTED/background_resource_unavailable and nothing is created. With createResources=true and no match, one borderFill is cloned from the validated current/explicit donor, preserving every border line, diagonal and unknown attribute, and a simple hc:winBrush fill is added; complex picture/gradient/hatch/alpha donors are refused with UNSUPPORTED/complex_fill_unsafe rather than flattened. Never mutates an existing header resource or node. Margins enable hasMargin and must leave content space. Requires expectedVersion; supports dryRun, batch and Undo/Redo."
}
fn table_insert_row() -> &'static str {
    "Insert `count` (default 1, max 1024) empty rows into table target so the first new row gets the 0-based address `index` (0..=rowCnt; `index` = number of rows kept above it, so \"after the 3rd row\" is `index: 3`). Each new cell clones the attributes, borders and margins of a neighbouring row (the row above `index`, or the row at `index` when the one above is a title row or has vertical merges) with one empty paragraph that keeps the first paragraph's shape; the table height grows by the template row height. CREATES NEW NODES: the new cells and paragraphs get new nodeIds listed in `structure[].created` (null in `dryRun`), existing cells keep their nodeIds but cells at or below `index` move down by `count` rows (`structure[].shifted`, `changedIds`) — re-query addresses before targeting by row/col. Refused: `index` out of range (`INVALID_ARGUMENT`/`index_out_of_range`), more than 1024 rows (`table_size_limit`), a boundary that splits a merged cell (`UNSUPPORTED`/`insert_inside_merged_cell`), no plain neighbouring row (`no_simple_template_line`), nested tables, cell zones, relative or non-determinable geometry. Cached layout of the table and everything after it in the section is dropped. Requires expectedVersion (`VERSION_CONFLICT` if stale); supports dryRun, atomic `command_batch` and exact Undo/Redo (Redo keeps the same new nodeIds)."
}
fn table_delete_row() -> &'static str {
    "Delete `count` (default 1) rows of table target starting at 0-based address `index`; the table shrinks by their heights and rows below move up. REMOVES NODES: the deleted cells and paragraphs are listed in `structure[].removed`; Undo restores them with the same nodeIds. Refused with `UNSUPPORTED`/`merged_cell_blocks_delete` (detail.cells) when any merged cell overlaps the range, `delete_content_unsupported` when a cell holds pictures, equations, fields, shapes or notes, and `INVALID_ARGUMENT` for a range outside the table (`index_out_of_range`) or deleting every row (`would_empty_table`). Deleted text is not removed from the preview text file (`stale.prvText`). Requires expectedVersion; supports dryRun, atomic `command_batch` and exact Undo/Redo."
}
fn table_insert_column() -> &'static str {
    "Insert `count` (default 1, max 1024) empty columns into table target so the first new column gets the 0-based address `index` (0..=colCnt). Each row gets new cells cloned from the neighbouring column (the one left of `index`, else the one at `index`) with empty text; the table widens by the cloned column's width times `count` (existing columns keep their width — follow with `table_set_column_widths` to fit a page). CREATES NEW NODES (`structure[].created`; null ids in `dryRun`); cells at or right of `index` move right and appear in `structure[].shifted`. Refused: out-of-range `index`, more than 1024 columns, a boundary that splits a merged cell (`insert_inside_merged_cell`), no plain neighbouring column, nested tables, cell zones, non-determinable column widths. Requires expectedVersion; supports dryRun, atomic `command_batch` and exact Undo/Redo."
}
fn table_delete_column() -> &'static str {
    "Delete `count` (default 1) columns of table target starting at 0-based address `index`; the table narrows by their widths and cells to the right move left. REMOVES NODES (`structure[].removed`; Undo restores the same nodeIds). Refused: merged cells overlapping the range (`merged_cell_blocks_delete`), cells holding objects or fields (`delete_content_unsupported`), a row that would be left without cells (`row_would_become_empty`), a range outside the table, deleting every column. Requires expectedVersion; supports dryRun, atomic `command_batch` and exact Undo/Redo."
}
fn cell_set_size() -> &'static str {
    "Set nonmerged cell target's positive HWPUNIT width and/or height. Changes that entire column/row track, propagates dimensions to intersecting cells and the table total, and reports changedCells/tableSize in intents. Direct merged-cell requests return UNSUPPORTED/merged_cell_size_unsupported; use table track commands instead. Requires expectedVersion; supports dryRun, batch and exact Undo."
}

fn form_fill() -> &'static str {
    "Fill empty form value cells from exact label cells in tables. `values` maps each label (exact cell text, single line) to the text to write; `scope` limits the search to one table or section nodeId. For each label the tool finds the one cell whose text equals the label, then writes the value into the same-row right cell, or, when there is no right cell, the cell directly below it — only when that cell is empty and editable (merged anchor cells and multi-paragraph cells are supported through the cell.setText rules; only the first paragraph receives the value). Nothing is guessed: a missing label, more than one matching label cell, no right/below cell, an ambiguous or non-empty target, two labels resolving to the same cell, or a blocked cell is reported per label in `skipped` with its `reason`. `strict: true` (default) rejects the whole request before changing anything and returns UNSUPPORTED/TARGET_NOT_FOUND/AMBIGUOUS_TARGET with `detail.failures`; `strict: false` fills the resolvable labels, reports the rest in `skipped`, and emits a FORM_FILL_SKIPPED warning. The whole request is one revision and one undo unit. Requires expectedVersion; VERSION_CONFLICT means re-query. dryRun=true validates and previews without changing document or history."
}

fn image_replace() -> &'static str {
    "Replace the media of picture `target` (`nodeId` from `document_inspect`/`element_query`) with a static PNG or JPEG file at `imagePath` (inside `--input-root`), preserving the picture's position, size, and caption while leaving other pictures sharing the old media untouched. Requires `expectedVersion` equal to the current revision (`VERSION_CONFLICT` if stale → re-query). Refuses read-only documents, cropped/effect pictures, or animated/non-PNG/JPEG images (`UNSUPPORTED`), disallowed paths (`PATH_NOT_ALLOWED`), or images over 40.96 megapixels (`RESOURCE_LIMIT`). Set `dryRun: true` to preview without changing the document."
}

fn paragraph_set_style() -> &'static str {
    "Set existing header styleId (integer) on exactly one of target (paragraph nodeId) or non-empty targets (array). Changes only styleIDRef; missing style returns TARGET_NOT_FOUND. No new styles. Requires expectedVersion; supports dryRun, command_batch and exact Undo."
}
fn image_fit() -> &'static str {
    "Fit picture target to its current frame: mode contain (aspect preserved inside), cover (center crop to fill), stretch (fill with distortion). Embedded PNG/JPEG pixels stay unchanged; source imgDim/imgClip use 75 HWPUNIT/pixel. Preserve renderingInfo matrices and manifest embedding. Requires expectedVersion; supports dryRun, command_batch and exact Undo."
}
fn header_set_text() -> &'static str {
    "Replace text of an existing header/footer paragraph. scope is a section nodeId (default first section); kind header/footer; paragraphIndex defaults to 0, counting direct header/footer paragraphs in document order. Missing paragraph returns TARGET_NOT_FOUND; margin/numbering/field or other controls are refused with reason header_control. Never creates header/footer/text carriers. Requires expectedVersion; supports dryRun, command_batch and exact Undo."
}

fn paragraph_insert() -> &'static str {
    "Insert `count` (default 1, max 1024) paragraphs before or after paragraph `target` (`nodeId`). Each new paragraph clones the target's paragraph start tag (minus its `id`) and its first run's start tag, so `paraPrIDRef`/`styleIDRef`/`charPrIDRef` are preserved, except that page and column breaks are not copied (a `pageBreakBefore` shape is replaced by the same shape without it); `text` may contain literal tabs, which become native hp:tab elements in the cloned text/run namespace (no new tab definition or header resource); each new tab requires a complete contextual donor in the target paragraph or a paragraph with the same tabPrIDRef (an absent hh:paraPr@tabPrIDRef inherits tabPr 0), copies the donor width/leader/type, and emits a TAB_GEOMETRY_COPIED warning when the donor is cross-paragraph; width is copied, not computed. When no donor exists the request fails with UNSUPPORTED/no_native_tab_template and no paragraph is created; there is no automatic TAB-free creation path. A tabPr switch uses its applicable case/default stop branch only. Line breaks are refused; omitted text makes an empty paragraph with no layout cache. CREATES NEW NODES: new paragraph nodeIds are listed in `paragraph[].created` (null in `dryRun`); existing paragraphs after the insertion point keep their nodeIds. Inserted text has no preview line, so `stale.prvText` is reported and the preview file is left unchanged. Targets must be section paragraphs or table-cell paragraphs; inserting BEFORE the paragraph that owns the section properties is refused (`UNSUPPORTED`/`paragraph_before_section_property` — insert after it instead). Refused: non-paragraph targets (`wrong_kind`), footnotes/text boxes (`paragraph_scope_unsupported`), no first run with charPrIDRef (`paragraph_template_unsupported`), bad `position` or text (`INVALID_REQUEST`), `count` outside 1..=1024 (`INVALID_ARGUMENT`/`count_out_of_range`). Requires expectedVersion (`VERSION_CONFLICT` if stale); supports dryRun, atomic `command_batch` and exact Undo/Redo (Redo keeps the same new nodeIds)."
}
fn paragraph_delete() -> &'static str {
    "Delete `count` (default 1) paragraphs of the same container starting at paragraph `target` (`nodeId`); the paragraphs after them move up. REMOVES NODES: the deleted paragraph nodeIds are listed in `paragraph[].removed`; Undo restores them with the same nodeIds and the exported bytes are identical. Only plain text paragraphs can be deleted (text, tabs, line breaks and their layout cache); a paragraph holding a table is refused with `UNSUPPORTED`/`paragraph_holds_table`, and one holding pictures, equations, fields, notes, shapes or section properties with `UNSUPPORTED`/`paragraph_content_unsupported` (detail.element). Also refused: targets outside the section or a table cell (`paragraph_scope_unsupported`), a range that leaves the container (`INVALID_ARGUMENT`/`paragraph_count_out_of_range`), and deleting every paragraph of a container (`UNSUPPORTED`/`paragraph_would_empty_container`). Deleted text is not removed from the preview text file (`stale.prvText`). Requires expectedVersion; supports dryRun, atomic `command_batch` and exact Undo/Redo."
}
fn table_insert() -> &'static str {
    "Insert one rectangular table on a new carrier paragraph before or after a top-level `target` paragraph (`nodeId`). `rows` and `columns` are positive and `rows * columns` is at most 1024; `width` and `rowHeight` are explicit HWPUNIT values in 1..=1000000 and every column gets a positive share of `width`; `cells` is omitted/empty for a blank grid or exactly `rows * columns` strings in row-major order (no tabs or line breaks). Optional styling: `headerRows` (leading rows, style only — it never sets `repeatHeader` or `hp:tc/@header` and therefore does not enable page-repeat headers), `headerBold`, `headerBackground` (`#RRGGBB` or `none`), `textHeightHwpunit` (native `hh:charPr/@height`, 1/100 pt, 100..=100000), `columnAlign` (exactly one native alignment per column), and `borderFillId` (existing numeric header id). Default `createResources=false` reuses only exact existing borderFill/charPr/paraPr resources; a missing match returns UNSUPPORTED/table_style_resource_unavailable. With `createResources=true`, validated per-operation clones are appended (deduplicated by canonical shape, and batch caps count planned unique new definitions rather than request steps) and reported in `resourceChanges`; existing definitions are never modified. CREATES NEW NODES: the new carrier paragraph, table, cells and cell paragraphs get new nodeIds, listed in `objects[].created` (null in `dryRun`); all existing nodeIds are preserved. Only section paragraphs are carriers — a nested anchor (table cell, note, text box) is refused with `UNSUPPORTED`/`object_scope_unsupported`, and inserting BEFORE the paragraph that owns the section properties is refused (`object_before_section_property`). Bad shape/dimensions/style (`INVALID_ARGUMENT`) or a `target` that is not a paragraph (`UNSUPPORTED`/`wrong_kind`) never change the document. Requires expectedVersion (`VERSION_CONFLICT` if stale); supports dryRun, atomic `command_batch` and exact Undo/Redo."
}
fn table_delete() -> &'static str {
    "Remove only the target table's XML subtree from its carrier paragraph. The carrier paragraph, the section properties, all sibling content and every existing media/manifest entry are preserved (unused media is kept). REMOVES NODES: the table, its cells and cell paragraphs are listed in `objects[].removed`; Undo restores them with the same nodeIds and the exported bytes are identical. Refused: a non-table `target` (`UNSUPPORTED`/`wrong_kind`) and a table nested inside a cell (`UNSUPPORTED`/`object_delete_nested_unsupported`, whose node map is unsafe). The textual preview may change, so `stale.prvText` is reported. Requires expectedVersion; supports dryRun, atomic `command_batch` and exact Undo/Redo."
}
fn equation_insert() -> &'static str {
    "Insert one native HWP equation object on a new carrier paragraph before or after a top-level `target` paragraph (`nodeId`). `script` uses the bounded HWP equation notation (validated; a Unicode body or LaTeX source is refused rather than converted) and `width`/`height` are explicit HWPUNIT values in 1..=1000000 (the box size is the requested value, not a glyph measurement). No existing equation is required and no equation is copied. CREATES NEW NODES: the new carrier paragraph and equation get new nodeIds in `objects[].created` (null in `dryRun`); existing nodeIds are preserved. Only section paragraphs are carriers (`object_scope_unsupported` otherwise) and a `before` insert over the section-properties paragraph is refused. An exact-case `rm`/`RM`/`it`/`IT`/`bold`/`BOLD` token glued to an ASCII alphanumeric gets an `EQUATION_FONT_PREFIX_AMBIGUOUS` warning (the pinned HWP equation lexer consumes the prefix as a font command, e.g. `RMS` -> `RM` + `S`); the warning never changes the script and the request still succeeds. Requires expectedVersion; supports dryRun, atomic `command_batch` and exact Undo/Redo."
}
fn image_insert() -> &'static str {
    "Insert one picture on a new carrier paragraph before or after a top-level `target` paragraph (`nodeId`). `path` is read once under the input root and frozen as validated static PNG/JPEG bytes; `width`/`height` are explicit HWPUNIT display values in 1..=1000000 (source-image geometry is stored at 75 HWPUNIT per pixel). The input media is appended as one new manifest item and one new BinData entry (names use `hae-image-N`, first free, case-insensitive) without modifying any existing media; no existing picture is required. CREATES NEW NODES: the new carrier paragraph and picture get new nodeIds in `objects[].created` (null in `dryRun`); existing nodeIds are preserved. Only section paragraphs are carriers (`object_scope_unsupported` otherwise) and a `before` insert over the section-properties paragraph is refused. Requires expectedVersion; supports dryRun, atomic `command_batch` and exact Undo/Redo."
}
fn document_create() -> &'static str {
    "Create a new HWPX document from `paragraphs` (array of texts in document order; omitted or empty creates one empty paragraph) with optional `title`, and publish it as a new file at `path` under `--output-root`. No open document is required and no session state, revision or history changes. The first paragraph carries the section properties (A4 portrait, 20 mm margins). The package is built from scratch and independently verified before publication: `mimetype` first and STORED, `version.xml` (`tagetApplication=\"WORDPROCESSOR\"`, `major=5`), `META-INF/container.xml`, `Contents/content.hpf` (title, manifest, spine), `Contents/header.xml` (fontfaces, borderFill, charPr, paraPr, styles) and `Contents/section0.xml`. Same argument is byte-deterministic and the same path is never overwritten (`TARGET_EXISTS`); paths outside the output root, symlinks or protected inputs are refused (`PATH_NOT_ALLOWED`); tabs, line breaks or XML-forbidden characters in `title`/`paragraphs` return `INVALID_REQUEST`. The result returns `path`, `sha256`, `bytes`, `entries` and `paragraphCount`; open it with `document_open` (created files under the output root are readable) and edit it with the normal tools."
}
fn command_batch() -> &'static str {
    "Execute multiple edit `steps` (`field.setText`, `text.format`, `text.replace`, `text.replaceAll`, `paragraph.format`, `cell.setText`, `form.fill`, `image.replace`, `paragraph.setStyle`, `image.fit`, `header.setText`, `table.setColumnWidths`, `table.setRowHeights`, `table.insertRow`, `table.deleteRow`, `table.insertColumn`, `table.deleteColumn`, `paragraph.insert`, `paragraph.delete`, `table.insert`, `table.delete`, `equation.insert`, `image.insert`, `cell.setFormat`, `cell.setSize`, `equation.setScript`, `equation.setProperties`) atomically as a single revision increment and single undo unit. Requires one top-level `expectedVersion` equal to the current revision (`VERSION_CONFLICT` if stale → re-query); each step's ranges and preconditions are evaluated against the state produced by preceding steps. If any step fails, the entire batch rolls back with no state change and reports the failing step index. Set `dryRun: true` to validate and preview the combined diff without changing the document."
}

fn history_undo() -> &'static str {
    "Restore the document snapshot from before the last committed edit and increment `revision` by 1 (revisions always move forward). Requires `expectedVersion` equal to the current revision (`VERSION_CONFLICT` if stale → re-query). Fails with `HISTORY_EMPTY` if there is no undo unit available."
}

fn history_redo() -> &'static str {
    "Restore the next undone document snapshot (including exact media bytes) and increment `revision` by 1 without re-running commands. Requires `expectedVersion` equal to the current revision (`VERSION_CONFLICT` if stale → re-query). Fails with `HISTORY_EMPTY` if no undone state is available (any new edit clears the redo branch)."
}

fn history_clear() -> &'static str {
    "Discard all in-session undo and redo history units for `documentId` to free memory. Does not take `expectedVersion` and does not change document content or `revision` (reports `controlChanged`). Subsequent `history_undo` or `history_redo` calls will fail with `HISTORY_EMPTY`."
}

fn document_snapshot() -> &'static str {
    "Capture an explicit in-session snapshot of `documentId` at the current revision (with optional `label`) and return its `snapshotId` for later `document_diff` comparisons. Creates session state without changing document content or `revision`."
}

fn snapshot_release() -> &'static str {
    "Release a previously captured snapshot identified by `snapshotId` in `documentId`. Does not take `expectedVersion` and does not change document content or `revision`. Fails with `SNAPSHOT_UNAVAILABLE` if `snapshotId` is unknown or already released."
}

fn document_diff() -> &'static str {
    "Compare semantic content, formatting, table cells, media, and layout cache between `baseSnapshotId` (defaults to the original opened state) and `targetSnapshotId` (defaults to the current state) in `documentId`. Fails with `SNAPSHOT_UNAVAILABLE` if a referenced snapshot does not exist or was released. Read-only; never modifies the document."
}

fn document_preview() -> &'static str {
    "Render the open document (`documentId`) into isolated SVG/PNG page previews (optionally filtered by 1-based `pages`), returning `rendered`, `partial` (`PREVIEW_PAGE_LIMIT` over 100 pages), or `failed` status plus layout diagnostics. Previews are renderer estimates and do not guarantee Hancom Office layout fidelity. Fails with `RENDERER_UNAVAILABLE` when the sandboxed `rhwp` renderer is not configured or unverified; never modifies the document."
}

fn document_layout_map() -> &'static str {
    "Map rendered pages to the document's existing `nodeId`s from the configured `rhwp` renderer, without producing PNG/SVG (`document.layoutMap`). Pages are 1-based physical pages (`pageBase` 1) and renderer estimates (`source: renderer-estimated`, `nativeComparison: not_checked`), not printed page numbers or TOC labels. `segments` list `nodeId`, `page` and, for paragraphs, the `startLine`/`endLine`/`totalLines` placed on that page (a split paragraph has one segment per page); host paragraphs carry `lineCountVerified:false`. Pass `nodeIds` (max 500) for `byNode` lookups; unknown ids fail with `TARGET_NOT_FOUND`, and nodes without a trustworthy page are listed in `unmapped` with a per-node reason (nested paragraphs in cells, headers, unavailable sections) - text is never searched. A failed proof refuses only that node; legacy section-level `PageInfo` status may still be unavailable. Results are bound to `documentId` + `revision` and a `layoutId` (input bytes, renderer binary hash/version/commit, fonts); pass `expectLayoutId` or follow `nextCursor` (`revision:documentId:layoutId:requestDigest:outputDigest:s:offset`) and a changed document, filter, output or renderer fails with `VERSION_CONFLICT` instead of mixing layouts. `segmentsComplete`/`unmappedComplete` and `complete` describe enumeration; `allNodesMapped` separately says whether every scoped node was mapped. `renderFlags` and `notes` say which paragraph flags (e.g. keepWithNext) this renderer binary is measured or not verified to apply. Fails with `RENDERER_UNAVAILABLE` when the sandboxed renderer is not configured; never modifies the document."
}

fn project_save() -> &'static str {
    "Atomically verify and save the open document, original baseline, and stable `nodeId` map to a `.hwpwork` project file under `--output-root` (`path` is required on first save and optional thereafter). Overwrites the bound project on subsequent saves. Does not change content `revision` or history, and returns `savedVersion`. Refuses if a first-save target already exists (`TARGET_EXISTS`), if the bound file on disk was modified externally (`EXTERNAL_MODIFICATION`), or if the path is outside `--output-root` (`PATH_NOT_ALLOWED`)."
}

fn document_stats() -> &'static str {
    "Return document-wide or scoped summary metrics across structural elements (sections, paragraphs, tables, cells, pictures, equations), controls (fields, footnotes, endnotes, memos), and total extended grapheme cluster character count. When `scope` is supplied (nodeId of section, table, cell, or paragraph), counts only elements within that subtree. Read-only; does not modify the document or increment revision."
}

fn document_validate() -> &'static str {
    "Compare the open document (`documentId`) with Hancom's public OWPML model dictionary and report what the model would not recognise: `unknown_element` (warning) and `unknown_attribute` (info) with namespace, prefix, count and example paths; `unknown_namespace` (info) for namespaces the model declares but leaves empty (e.g. `hwpml/2016/meta/pkg#`); `unresolved_reference` (warning) for `charPrIDRef`/`paraPrIDRef`/`styleIDRef`/`nextStyleIDRef`/`borderFillIDRef` values the header does not define; `unset_reference` (info) for the model's `4294967295` sentinel; `missing_package_item` (error; a headerless package is a warning) for absent mimetype/container.xml/rootfile/section/header members; `count_mismatch` (error) for `itemCnt`/`fontCnt`/`secCnt` that disagree with the elements present; `duplicate_resource_id` (error); and `unused_resource` (info) for defined-but-unreferenced resources. Each item carries `code`, `severity`, `reason`, aggregated `count`, up to `maxExamples` (default 5, 1..=50) `examples` ({entry, path, nodeId?}) and `detail`; `summary` repeats the totals by severity and code so a caller can read the verdict without paging. `checked` reports how much was compared (entries, elements, attributes, references, namespaces, package members) and the dictionary revision/fingerprint. Optional `scope` (any nodeId) limits only the element/attribute comparison to that subtree; reference, resource, count and package checks stay document-wide. This is a description, not a verdict on Hancom compatibility: names missing from the model are warnings/infos because real documents contain them, and an error here means a package/header invariant HAE also enforces when saving. Never modifies the document, its `revision`, or history; pass `cursor`/`limit` (max 500) to page and `RESOURCE_LIMIT` (`reason: validate_scan_limit`) if the scan exceeds `max_validate_elements`."
}

fn section_list() -> &'static str {
    "List document sections in spine order with paragraph counts and paper/column settings (orientation, width, height, margins, column count, and page start number). Reports exact XML attributes and marks missing/inherited settings as unspecified without guessing. Supports cursor pagination (`limit`, `cursor`). Read-only; does not modify the document or increment revision."
}

fn note_list() -> &'static str {
    "List footnotes and endnotes across the document with note kind, numbering, body paragraph nodeId, combined text, and referring paragraph nodeId. Reports null when note number is not found in XML. Supports kind filter (`footnote` or `endnote`) and cursor pagination (`limit`, `cursor`). Read-only; does not modify the document or increment revision."
}

fn document_export() -> &'static str {
    "Independently verify preservation invariants and write the current document (`documentId`) to a new `.hwpx` file at `path` (inside `--output-root`). Original input files are never overwritten, and exporting to an existing file is refused with `TARGET_EXISTS` (`PATH_NOT_ALLOWED` if outside `--output-root`, `VERIFY_FAILED` if verification fails). Read-only with respect to session state and `revision`."
}

fn document_export_text() -> &'static str {
    "Convert the open document (`documentId`) to Markdown or HTML and write it to a new file at `path` (absolute, inside `--output-root`, ending in `.md`/`.markdown` for `format` \"markdown\" or `.html`/`.htm` for \"html\"). Optional `scope` is a section `nodeId` (default: every section); `includeNotes` (default true) controls footnotes/endnotes. Converts paragraphs, tables (merged cells: HTML `colspan`/`rowspan`; Markdown leaves the covered slots empty and says so at the top), pictures as media references (file name + SHA-256, no image file is created) with captions, equation `hp:script` text verbatim as code, footnotes/endnotes, and headers/footers in their own section. Centre/right paragraph alignment is a style in HTML and ignored (with a comment) in Markdown. Text is escaped; objects it cannot interpret are written as `⟦미지원: name⟧` and counted. The response carries only a summary (`path`, `bytes`, `sha256`, `counts`); the text is in the file. Never changes the document: `revision` is unchanged and `expectedVersion` is not needed. Refused with `TARGET_EXISTS` (file exists), `PATH_NOT_ALLOWED` (outside `--output-root`), `INVALID_ARGUMENT` (extension does not match `format`), or `RESOURCE_LIMIT` (output larger than `max_text_export_bytes`, 16 MiB; the limit is in `detail.limitBytes`)."
}

/// Command name (as in the registry) → description.
pub const TABLE: &[(&str, Describe)] = &[
    ("command.list", command_list),
    ("command.describe", command_describe),
    ("document.open", document_open),
    ("document.inspect", document_inspect),
    ("document.stats", document_stats),
    ("document.validate", document_validate),
    ("section.list", section_list),
    ("note.list", note_list),
    ("document.close", document_close),
    ("element.query", element_query),
    ("element.get", element_get),
    ("link.list", link_list),
    ("trackchange.list", trackchange_list),
    ("bookmark.list", bookmark_list),
    ("memo.list", memo_list),
    ("section.getPage", section_get_page),
    ("section.setPage", section_set_page),
    ("section.setPageNumbering", section_set_page_numbering),
    ("section.setVisibility", section_set_visibility),
    ("style.list", style_list),
    ("table.get", table_get),
    ("picture.list", picture_list),
    ("field.list", field_list),
    ("field.setText", field_set_text),
    ("hwp5.inspect", hwp5_inspect),
    ("text.format", text_format),
    ("equation.list", equation_list),
    ("equation.get", equation_get),
    ("equation.setScript", equation_set_script),
    ("equation.setProperties", equation_set_properties),
    ("equation.measure", equation_measure),
    ("text.replace", text_replace),
    ("text.replaceAll", text_replace_all),
    ("paragraph.format", paragraph_format),
    ("cell.setText", cell_set_text),
    ("form.fill", form_fill),
    ("image.replace", image_replace),
    ("table.setColumnWidths", table_set_column_widths),
    ("table.setRowHeights", table_set_row_heights),
    ("cell.setFormat", cell_set_format),
    ("cell.setSize", cell_set_size),
    ("table.insertRow", table_insert_row),
    ("table.deleteRow", table_delete_row),
    ("table.insertColumn", table_insert_column),
    ("table.deleteColumn", table_delete_column),
    ("paragraph.setStyle", paragraph_set_style),
    ("paragraph.insert", paragraph_insert),
    ("paragraph.delete", paragraph_delete),
    ("table.insert", table_insert),
    ("table.delete", table_delete),
    ("equation.insert", equation_insert),
    ("image.insert", image_insert),
    ("image.fit", image_fit),
    ("header.setText", header_set_text),
    ("command.batch", command_batch),
    ("history.undo", history_undo),
    ("history.redo", history_redo),
    ("history.clear", history_clear),
    ("document.snapshot", document_snapshot),
    ("snapshot.release", snapshot_release),
    ("document.diff", document_diff),
    ("document.preview", document_preview),
    ("document.layoutMap", document_layout_map),
    ("project.save", project_save),
    ("document.create", document_create),
    ("document.export", document_export),
    ("document.exportText", document_export_text),
];

/// Description for a command, or `None` when the table has no row for it.
pub fn description(command: &str) -> Option<&'static str> {
    TABLE
        .iter()
        .find(|(name, _)| *name == command)
        .map(|(_, describe)| describe())
}

// ---------------------------------------------------------------------------
// Adapter-level text (not tied to one command).
// ---------------------------------------------------------------------------

/// Shown on every `documentId` input property.
pub fn document_id_property(modern: bool) -> &'static str {
    if modern {
        "Required documentId for stateless MCP 2026-07-28 calls: pass the handle returned by document_open in arguments.documentId on every document tool call. The handle lasts until document_close or server exit; reopen after restart."
    } else {
        "Optional documentId after legacy initialize: defaults to the currently open document; if given it must match the open document. Fails with TARGET_NOT_FOUND on mismatch or SESSION_REQUIRED if no document is open."
    }
}

/// Shown on every `expectedVersion` input property.
pub fn expected_version_property() -> &'static str {
    "The current document revision (`revision` from `document_open`/queries, or `afterVersion` from the last edit/undo/redo). If stale, the call is refused with `VERSION_CONFLICT` and nothing changes; re-query the document to get the latest revision and ranges."
}

/// Shown on every `dryRun` input property.
pub fn dry_run_property() -> &'static str {
    "When true, validate and simulate the edit in isolation, returning the predicted outcome, diff, and diagnostics without modifying the document, its `revision`, or session history."
}

/// Returned as `instructions` from `initialize` and `server/discover`.
pub fn server_instructions() -> &'static str {
    "Preservation-first HWPX document engine. Workflow: (1) call `document_open` to get `documentId` and `revision`; (2) call `document_inspect` or `element_query` to find target `nodeId`s and text (`element_query` with `includeText:true` reads full text in pages); check per-command `edits` and choose text ranges within paragraph `textSpans` (`editable` means any available command); (3) call edit tools (`text_format`, `text_replace`, `text_replace_all` for document-wide exact find-and-replace, `paragraph_format`, `cell_set_text`, `form_fill` for label-based form filling, `image_replace`, `paragraph_set_style`, `image_fit`, `header_set_text`, `paragraph_insert`, `paragraph_delete`, `equation_set_script`, `equation_set_properties`, `command_batch`) with `documentId` and `expectedVersion` = current revision (use `dryRun: true` to preview without changing anything); (4) on `VERSION_CONFLICT`, re-query before retrying; (5) export to a new `.hwpx` via `document_export`, create a brand-new document with `document_create`, or save a `.hwpwork` project via `project_save`; to get the content as Markdown or HTML use `document_export_text` (writes a new text file, never changes the document). For stateless MCP 2026-07-28 requests (server/discover then tools/call), documentId is required in arguments on every document tool call; use the handle from document_open. For legacy initialize-based sessions (2025-11-25 and earlier), documentId is optional and defaults to the currently open document. Handles last until document_close or server exit; reopen after restart. Text ranges are half-open `[start, end)` extended grapheme cluster indices within a single paragraph. Request sequence numbering is handled automatically by the MCP adapter."
}
