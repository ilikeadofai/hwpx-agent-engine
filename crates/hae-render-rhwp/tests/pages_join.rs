#![cfg(target_os = "linux")]

//! Task 3-3: page-information join against the 28-section corpus document.

mod common;

use common::*;
use hae_diag::Limits;
use hae_model::{Document, Kind};
use hae_render_rhwp::layout_map::{build, Lookup};
use hae_render_rhwp::{PageStatus, RhwpAdapter};
use std::collections::BTreeSet;
use std::fs;

fn open(name: &str) -> Document {
    Document::open(fs::read(corpus(name)).unwrap(), &Limits::default()).unwrap()
}

#[test]
#[ignore = "requires optional rhwp renderer; scripts/check.sh runs this when available"]
fn corpus_28_sections_matches_the_spike_counts() {
    let env = real_env();
    let doc = open("research-school-plan-reference.hwpx");
    let t = std::time::Instant::now();
    let info = env.adapter.page_info(&doc, None).expect("page info");
    eprintln!("PAGE_INFO_TIME {} ms", t.elapsed().as_millis());
    assert_eq!(info.source, "renderer-estimated");
    assert_eq!(info.page_count, 28);
    assert_eq!(info.sections.len(), 28);
    // R7 repair (2026-11-08): a partialParagraph is no longer skipped by
    // policy. It is accepted only when the render tree's own TextRun text for
    // the whole paragraph equals the node text (or a source-supported generated
    // number prefix + node text) and render/dump pages agree. Section 15's
    // one-line table host passes that proof, so section 15 is available.
    assert!(
        info.sections.iter().all(|s| s.available),
        "{:?}",
        info.sections
    );
    assert!(info.sections[15].available);
    assert_eq!(info.sections[15].reason, None);
    // map_paths.py on the same file: 8 tables, 308 cells, 637 top-level
    // paragraphs. Four pictures resolve; 14 more sit inside groups/containers.
    // These are PageInfo union counts, not `document.layoutMap` completeness:
    // the strict map withholds empty/host-only nodes it cannot corroborate.
    assert_eq!(info.counts.tables, 8, "{:?}", info.counts);
    assert_eq!(info.counts.cells, 308, "{:?}", info.counts);
    assert_eq!(info.counts.paragraphs, 637, "{:?}", info.counts);
    assert_eq!(info.counts.pictures, 4, "{:?}", info.counts);

    // Every resolved node reports 1-based pages within range.
    for (id, st) in &info.nodes {
        if let PageStatus::Pages { pages, source } = st {
            assert_eq!(*source, "renderer-estimated");
            assert!(!pages.is_empty(), "{id}");
            assert!(
                pages.iter().all(|&p| (1..=28).contains(&p)),
                "{id}: {pages:?}"
            );
            assert!(pages.windows(2).all(|w| w[0] < w[1]));
        }
    }
    // Pictures in groups are unavailable with a reason, never silently paged.
    let unavailable_pics: Vec<_> = doc
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Picture)
        .filter_map(|n| match info.status(&n.id) {
            Some(PageStatus::Unavailable { unavailable }) => Some(unavailable.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(unavailable_pics.len(), 14, "{unavailable_pics:?}");
    // With section 15 available, its container picture reports `in-container`
    // instead of the section-level `text-prefix-mismatch`.
    assert!(
        unavailable_pics.iter().all(|r| r.starts_with("in-")),
        "{unavailable_pics:?}"
    );
    // The first top-level paragraph of the document is on page 1.
    let first_p = doc
        .nodes
        .iter()
        .find(|n| n.kind == Kind::Paragraph)
        .unwrap();
    assert_eq!(
        info.status(&first_p.id).and_then(|s| s.page_list()),
        Some(&[1u32][..])
    );
    // Section 15 paragraph 9 is the source-supported auto-number case: the
    // render text is `2)` + the node text, and the paragraph's paraPr requests
    // NUMBER numbering. It must be accepted through the numbering definition,
    // not by suffix/substring matching.
    let ev = info
        .evidence
        .paragraphs
        .get(&(15, 9))
        .expect("section 15 p9 evidence");
    assert!(ev.text.contains("2)"), "{:?}", ev.text);
    assert_eq!(ev.pages, BTreeSet::from([15]));
    real_renderer_layout_map_matches_public_paragraph_and_object_outcomes();
    real_renderer_line_count_claims_are_honest();
}

fn real_renderer_layout_map_matches_public_paragraph_and_object_outcomes() {
    let env = real_env();
    let doc = open("research-school-plan-reference.hwpx");
    let snap = env.adapter.layout_snapshot(&doc, None).expect("snapshot");
    let map = build(&doc, &snap.info, &snap.dump, snap.identity.clone());
    let sections: std::collections::HashSet<&str> = doc
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Section)
        .map(|n| n.id.as_str())
        .collect();
    let paras: Vec<_> = doc
        .nodes
        .iter()
        .filter(|n| {
            n.kind == Kind::Paragraph && n.parent.as_deref().is_some_and(|p| sections.contains(p))
        })
        .collect();
    assert_eq!(paras.len(), 637);
    let mapped = paras
        .iter()
        .filter(|n| matches!(map.lookup(&n.id), Lookup::Mapped(_)))
        .count();
    assert_eq!(mapped, 623);
    assert_eq!(
        map.unmapped
            .iter()
            .filter(|u| u.reason == "host-page-disagree")
            .count(),
        14
    );
    assert_eq!(
        map.unmapped
            .iter()
            .filter(|u| u.reason == "nested-paragraph")
            .count(),
        375
    );
    let mapped_kind = |kind: &str| {
        map.segments
            .iter()
            .filter(|s| s.kind == kind)
            .map(|s| s.node_id.as_str())
            .collect::<std::collections::HashSet<_>>()
            .len()
    };
    assert_eq!(mapped_kind("table"), 8);
    assert_eq!(mapped_kind("cell"), 308);
    assert_eq!(mapped_kind("picture"), 4);
    let s15: Vec<_> = paras.iter().filter(|n| n.section == 15).collect();
    let Lookup::Mapped(segs) = map.lookup(&s15[9].id) else {
        panic!("section 15 p9: {:?}", map.lookup(&s15[9].id));
    };
    assert_eq!(segs.iter().map(|s| s.page).collect::<Vec<_>>(), vec![16]);
    assert!(snap.info.evidence.objects.contains_key(&(12, 9, 0)));

    let doc = open("gyehoek-reference.hwpx");
    let snap = env
        .adapter
        .layout_snapshot(&doc, None)
        .expect("gh snapshot");
    let map = build(&doc, &snap.info, &snap.dump, snap.identity.clone());
    assert_eq!(snap.info.evidence.objects.len(), 25);
    for key in [(0usize, 18u64, 1u64), (0, 49, 0)] {
        assert!(snap.info.evidence.objects.contains_key(&key), "{key:?}");
    }
    assert_eq!(
        map.unmapped
            .iter()
            .filter(|u| u.reason == "nested-paragraph")
            .count(),
        296
    );
}

fn real_renderer_line_count_claims_are_honest() {
    let env = real_env();
    let doc = open("research-school-plan-reference.hwpx");
    let snap = env.adapter.layout_snapshot(&doc, None).expect("snapshot");
    let map = build(&doc, &snap.info, &snap.dump, snap.identity.clone());
    let mut host_mismatch = 0usize;
    let mut host_rows = 0usize;
    let mut nonhost_mismatch = 0usize;
    let mut dump_hosts = std::collections::BTreeSet::new();
    for (page_index, page) in snap.dump["pages"].as_array().unwrap().iter().enumerate() {
        let section = page["section"].as_u64().unwrap() as usize;
        for col in page["columns"].as_array().into_iter().flatten() {
            for item in col["items"].as_array().into_iter().flatten() {
                if item["controlIndex"].as_u64().is_some() {
                    if let Some(pi) = item["paraIndex"].as_u64() {
                        dump_hosts.insert((section, pi, page_index));
                    }
                }
            }
        }
    }
    let sections: std::collections::HashSet<&str> = doc
        .nodes
        .iter()
        .filter(|n| n.kind == Kind::Section)
        .map(|n| n.id.as_str())
        .collect();
    let mut top_ords = std::collections::HashSet::new();
    let mut per_section = std::collections::HashMap::new();
    for n in doc.nodes.iter().filter(|n| {
        n.kind == Kind::Paragraph && n.parent.as_deref().is_some_and(|p| sections.contains(p))
    }) {
        let i = per_section.entry(n.section).or_insert(0usize);
        top_ords.insert((n.section, *i as u64));
        *i += 1;
    }
    dump_hosts.retain(|(s, pi, _)| top_ords.contains(&(*s, *pi)));
    for (page_index, page) in snap.dump["pages"].as_array().unwrap().iter().enumerate() {
        let section = page["section"].as_u64().unwrap() as usize;
        for col in page["columns"].as_array().into_iter().flatten() {
            for item in col["items"].as_array().into_iter().flatten() {
                let Some(pi) = item["paraIndex"].as_u64() else {
                    continue;
                };
                let kind = item["kind"].as_str().unwrap_or("");
                if !matches!(kind, "fullParagraph" | "partialParagraph") {
                    continue;
                }
                let (start, end) = if kind == "partialParagraph" {
                    (
                        item["startLine"].as_u64().unwrap(),
                        item["endLine"].as_u64().unwrap(),
                    )
                } else {
                    (0, item["lineSegs"]["count"].as_u64().unwrap())
                };
                let Some(ev) = snap.info.evidence.paragraphs.get(&(section, pi)) else {
                    continue;
                };
                let host = dump_hosts.contains(&(section, pi, page_index));
                if host {
                    host_rows += 1;
                }
                let got = ev.line_counts.get(&page_index).copied().unwrap_or(0) as u64;
                if got != end - start {
                    if host {
                        host_mismatch += 1;
                    } else {
                        nonhost_mismatch += 1;
                    }
                }
            }
        }
    }
    let false_segments = map
        .segments
        .iter()
        .filter(|s| s.line_count_verified == Some(false))
        .count();
    let true_segments = map
        .segments
        .iter()
        .filter(|s| s.line_count_verified == Some(true))
        .count();
    eprintln!(
        "host_rows={host_rows} host_mismatch={host_mismatch} nonhost={nonhost_mismatch} false_segments={false_segments} true_segments={true_segments}"
    );
    let host_only = map
        .unmapped
        .iter()
        .filter(|u| u.reason == "host-page-disagree")
        .count();
    assert_eq!(nonhost_mismatch, 0, "non-host line counts must be exact");
    assert_eq!(host_rows, 10, "text-bearing host placements");
    assert_eq!(host_mismatch, 2, "host line counts still disagree");
    assert_eq!(host_only, 14, "dump-only empty host paragraphs");
    assert_eq!(host_rows + host_only, 24, "24 host rows");
    assert_eq!(
        host_mismatch + host_only,
        16,
        "16/24 host rows are not exact"
    );
    assert_eq!(false_segments, 10);
    assert_eq!(true_segments, 606);
    assert_eq!(
        false_segments, 10,
        "mapped host segments disclose unverified line counts"
    );
    assert_eq!(true_segments, 606);
}

#[test]
#[ignore = "requires optional rhwp renderer; scripts/check.sh runs this when available"]
fn stray_textline_ownership_does_not_add_pages() {
    let env = real_env();
    let doc = open("problem-answer-reference.hwpx");
    let info = env.adapter.page_info(&doc, None).expect("page info");
    // Paragraph 0 is a table host on page 1. Pages 2 and 3 contain a column-level
    // empty TextLine whose own pi is 0 but whose TextRun pi names another
    // paragraph. Ownership follows the TextRun only when its line pi agrees;
    // the disagreement is recorded on the TextRun owner, never on paragraph 0.
    assert_eq!(
        info.evidence.paragraphs.get(&(0, 0)).unwrap().pages,
        BTreeSet::from([0])
    );
    assert!(info
        .evidence
        .paragraphs
        .get(&(0, 0))
        .unwrap()
        .ambiguous_pages
        .is_empty());
    let ambiguous_owners: Vec<u64> = info
        .evidence
        .paragraphs
        .iter()
        .filter(|(_, ev)| !ev.ambiguous_pages.is_empty())
        .map(|((_, pi), _)| *pi)
        .collect();
    assert_eq!(ambiguous_owners, vec![2, 7, 9, 14, 16]);
    let p0 = doc
        .nodes
        .iter()
        .find(|n| n.kind == Kind::Paragraph)
        .unwrap();
    assert_eq!(
        info.status(&p0.id).and_then(|s| s.page_list()),
        Some(&[1u32][..])
    );
}

#[test]
#[ignore = "requires optional rhwp renderer; scripts/check.sh runs this when available"]
fn partial_table_hosts_are_verified_by_render_text() {
    let env = real_env();
    let doc = open("anchor_char_height.hwpx");
    let info = env.adapter.page_info(&doc, None).expect("page info");
    assert!(
        info.sections.iter().all(|s| s.available),
        "{:?}",
        info.sections
    );
    assert_eq!(info.counts.paragraphs, 8, "{:?}", info.counts);
    // Paragraphs 1 and 4 are whole one-line table hosts reported as
    // partialParagraph. The render tree text equals the node text exactly.
    for pi in [1u64, 4] {
        let ev = info
            .evidence
            .paragraphs
            .get(&(0, pi))
            .expect("host evidence");
        assert!(!ev.text.is_empty(), "paragraph {pi}");
        assert_eq!(ev.pages, BTreeSet::from([0]), "paragraph {pi}");
    }
}

#[test]
#[ignore = "requires optional rhwp renderer; scripts/check.sh runs this when available"]
fn small_documents_resolve_too() {
    let env = real_env();
    for name in ["gyehoek-reference.hwpx", "ref_empty.hwpx", "gani-gian.hwpx"] {
        let doc = open(name);
        let info = env
            .adapter
            .page_info(&doc, None)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let top_level_tables = info.counts.tables;
        eprintln!(
            "{name}: pages={} counts={:?} sections_ok={}",
            info.page_count,
            info.counts,
            info.sections.iter().all(|s| s.available)
        );
        assert!(info.page_count >= 1, "{name}");
        let _ = top_level_tables;
    }
}

#[test]
#[ignore = "requires optional rhwp renderer; scripts/check.sh runs this when available"]
fn page_info_does_not_touch_the_document() {
    let env = real_env();
    let doc = open("research-school-plan-reference.hwpx");
    let before = doc.to_hwpx().unwrap();
    let _ = env.adapter.page_info(&doc, None).unwrap();
    assert_eq!(doc.to_hwpx().unwrap(), before);
}

#[test]
fn unavailable_adapter_gives_explicit_error() {
    let fonts = font_dir();
    let mut cfg = hae_render_rhwp::AdapterConfig::new(rhwp_path(), fonts.path());
    cfg.bwrap_path = "/nonexistent/bwrap".into();
    let adapter = RhwpAdapter::new(cfg);
    let doc = open("ref_empty.hwpx");
    let e = adapter.page_info(&doc, None).unwrap_err();
    assert_eq!(e.reason(), Some("sandbox_unverified"));
}

#[test]
fn nonempty_paragraph_requires_nonempty_text_evidence() {
    use serde_json::json;
    let original = open("ref_empty.hwpx");
    let mut state = original.state.clone();
    let xml = String::from_utf8(state.get("Contents/section0.xml").unwrap().to_vec()).unwrap();
    assert!(xml.contains("<hp:t/>"));
    state.set(
        "Contents/section0.xml",
        xml.replacen("<hp:t/>", "<hp:t>EXPECTED</hp:t>", 1)
            .into_bytes()
            .into(),
    );
    let doc = original.rebuild(state, vec![]).unwrap();
    let tree = json!({"type":"Page","children":[{"type":"Body","children":[{"type":"TextLine","pi":0,"children":[]}]}]});
    for value in [
        None,
        Some(json!(null)),
        Some(json!("")),
        Some(json!("   ")),
        Some(json!(7)),
    ] {
        let mut item = json!({"kind":"fullParagraph","paraIndex":0});
        if let Some(v) = value {
            item["textPreview"] = v;
        }
        let dump = json!({"pages":[{"section":0,"columns":[{"items":[item]}]}]});
        let info = hae_render_rhwp::join_pages(&doc, std::slice::from_ref(&tree), &dump);
        assert!(!info.sections[0].available, "{dump}: {:?}", info.sections);
        assert!(info.nodes.values().all(|s| s.page_list().is_none()));
    }
}

#[test]
fn tree_inventory_rejects_extra_renderer_outputs() {
    let (env, _d) = fake_env(
        r#"
if [ "$1" = export-render-tree ]; then
    printf '{"type":"Page","children":[]}' > /out/render_tree_001.json
    printf 'unexpected' > /out/extra.json
fi
"#,
        |_| {},
    );
    let doc = open("ref_empty.hwpx");
    let result = env.adapter.page_info(&doc, None);
    assert!(
        result.is_err(),
        "tree outputs must match the trusted inventory"
    );
    assert_eq!(result.err().unwrap().reason(), Some("invalid_output"));
}
