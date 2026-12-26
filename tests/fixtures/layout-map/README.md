# layout-map fixtures (r2/r3)

Recorded from the REAL renderer (rhwp v0.8.7, executable sha256
`e91cd25fbf5bd8045371ba3e9bdaa1b05cf7df146d04773e65ec1e99e6cd05a7`).

| file | what |
|---|---|
| `synth.dump-pages.json` | `rhwp dump-pages synth.hwpx --json`, verbatim (11 pages, 8 split paragraphs) |
| `synth.render-trees.reduced.json` | the 11 `export-render-tree` page trees. **`TextRun.text` is preserved** so the R7 replacement proof can compare structural render text with the node text; `bbox`, `PageBg`, `Header`, `Footer` are dropped |
| `synth.expected.json` | golden page + line segments per top-level paragraph ordinal, derived by an independent oracle (not by the Rust code under test); headings (ordinal 0 and 27) on pages 1 and 6 |
| `problem-answer-reference.{dump-pages,render-trees.reduced}.json` | tracked public `tests/fixtures/corpus/problem-answer-reference.hwpx` (3 pages); the reduced trees keep `TextRun.text` and the table/cell structure |
| `anchor_char_height.{dump-pages,render-trees.reduced}.json` | tracked public `tests/fixtures/corpus/anchor_char_height.hwpx` (1 page, two whole-paragraph `partialParagraph` table hosts) |
| `gyehoek-reference.{dump-pages,render-trees.reduced}.json` | tracked public `tests/fixtures/corpus/gyehoek-reference.hwpx` (19 pages, partialTable and inline `Image` children under `TextLine` at `(0,18,1)` and `(0,49,0)`) |
| `research-school-plan-reference.{dump-pages,render-trees.reduced}.json` | tracked public `tests/fixtures/corpus/research-school-plan-reference.hwpx` (28 pages, 8 tables/308 cells, section-15 auto-number, inline `Image` at `(12,9,0)`) |

The synthetic document is regenerated in tests and its hash asserted; no binary
is tracked. The two tracked-document fixtures are reduced *views* of renderer
output on public corpus files; they are not private documents.

The r1 fixture dropped `TextRun` children. That hid the only independent text
evidence for split paragraphs and made a page-set/tiling-only rule look stronger
than it was. The r2 fixture keeps the text and adds the tracked negative shapes
(stray `TextLine.pi=0` ownership on page 2/3 of `problem-answer-reference`, and
whole-paragraph table hosts in `anchor_char_height`). The r3 copies additionally
keep the `TextLine -> Image` children for the gyehoek/research-school public
documents so inline-picture evidence is tested rather than lost.
