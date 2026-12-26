# r3 layout-map fixture provenance

The two new public-document fixtures are reduced views of the recorded
`rhwp v0.8.7` output already used by the independent r2 reviewer
(`spikes/work/perfection-20261107/layout-map-independent-review-r1/evidence/`).
They were copied into this scratch for repeatable tests; the shared tree was not
modified.

| fixture | source | sha256 |
|---|---|---|
| `gyehoek-reference.hwpx` | tracked public `tests/fixtures/corpus/gyehoek-reference.hwpx` | `554470ecc730102bf6172774c2d80efa92b6ef21b714e8f55a63d78054199c6b` |
| `research-school-plan-reference.hwpx` | tracked public `tests/fixtures/corpus/research-school-plan-reference.hwpx` | `0b34ae667d371f0183cb6942e9b5c0cde4719f0b5dabe5a4736dbfbb09ac1f60` |
| `gyehoek-reference.dump-pages.json` | reviewer `evidence/dump/gyehoek-reference.json` | `36f3ac74a3e6eb0893fea16b6fd00f9a06af8d0a56a07ae478bf32d5eff182f1` |
| `gyehoek-reference.render-trees.reduced.json` | reviewer `evidence/tree/gyehoek-reference/render_tree_*.json`, ordered array | `8a979db303c199d18be5d86e6b9fd917268b3f4b878c24e8eb1143a37e142ce5` |
| `research-school-plan-reference.dump-pages.json` | reviewer `evidence/dump/research-school-plan-reference.json` | `96252d1692696e71990f3dc2827d69fc7b102eb4689c1cd06a0f4960c832d38a` |
| `research-school-plan-reference.render-trees.reduced.json` | reviewer `evidence/tree/research-school-plan-reference/render_tree_*.json`, ordered array | `baafaae5390e4bbd4576b32d2317583c417016962056d45fcb012e6933015167` |

The recorded tree files keep `TextRun.text` and the `TextLine -> Image` children
needed by the r3 inline-picture tests. No private document, poster directory, or
shared source was read or written to create them.

2026-12-26: `document.create` gained a second, solid `borderFill`, so the synthetic
input bytes changed. Both inputs were rendered with the pinned rhwp; `dump-pages` and
all render trees were byte-identical, so only `synthHwpxSha256` was updated.
