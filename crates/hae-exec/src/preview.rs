//! document.preview: result assembly around the rhwp adapter (spec §9·§10).
//!
//! The adapter renders a revision-fixed HWPX snapshot in a sandbox. Nothing
//! here mutates the document: a failed render leaves the state, revision and
//! history exactly as they were. Page data is returned inline within the
//! response size limit; pages that do not fit are listed without content.

use crate::registry::DocumentPreviewParams;
use hae_diag::{Code, Diagnostic, EngineError, Limits, Result, Stage};
use hae_model::Document;
use hae_project::IoRoots;
use hae_render_rhwp::layout_map::layout_id_of;
use hae_render_rhwp::{PreviewMetadata, PreviewOutput, RenderRequest, RenderStatus, RhwpAdapter};
use serde_json::{json, Value};

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    Some((
        u32::from_be_bytes(png[16..20].try_into().ok()?),
        u32::from_be_bytes(png[20..24].try_into().ok()?),
    ))
}

/// Layout id of the snapshot this preview rendered; equals the `layoutId` that
/// `document.layoutMap` reports for the same bytes, renderer binary and fonts.
fn preview_layout_id(m: &PreviewMetadata) -> Option<String> {
    let r = &m.renderer;
    Some(layout_id_of(
        &m.input_sha256,
        r.get("sha256")?.as_str()?,
        r.get("version")?.as_str()?,
        r.get("commit").and_then(Value::as_str),
        m.fonts.get("hash").and_then(Value::as_str),
    ))
}

/// Bytes kept free for the closing `PAGE_CONTENT_ARTIFACT`/`PAGE_CONTENT_OMITTED`
/// diagnostics, so adding them can never push a result over `result_limit`.
fn closing_diagnostics_reserve(pages: usize) -> usize {
    1024 + 128 * pages
}

pub(crate) const DEFAULT_PAGES: [u32; 1] = [1];
pub(crate) const DEFAULT_INCLUDE_PNG: bool = true;
pub(crate) const DEFAULT_INCLUDE_SVG: bool = false;

/// What a request asks for, with the published defaults filled in:
/// pages, PNG, SVG.
fn selection(p: &DocumentPreviewParams) -> (Vec<u32>, bool, bool) {
    (
        p.pages.clone().unwrap_or_else(|| DEFAULT_PAGES.to_vec()),
        p.include_png.unwrap_or(DEFAULT_INCLUDE_PNG),
        p.include_svg.unwrap_or(DEFAULT_INCLUDE_SVG),
    )
}

/// Render `doc` (at `revision`) and build the command result.
pub(crate) fn render(
    adapter: &RhwpAdapter,
    doc: &Document,
    revision: u64,
    p: &DocumentPreviewParams,
    limits: &Limits,
    roots: Option<&IoRoots>,
) -> Result<(Value, Vec<Diagnostic>)> {
    let (pages, include_png, include_svg) = selection(p);
    if pages.is_empty() || pages.contains(&0) || pages.len() > 100 {
        return Err(EngineError::new(
            Code::InvalidRequest,
            Stage::Request,
            "pages must hold 1..=100 one-based page numbers",
        ));
    }
    let hwpx = doc.to_hwpx()?;
    // Retain room for base64/JSON escaping, bounded response construction and
    // transport serialization while adapter-owned page buffers are still live.
    let response_workspace = limits.max_response_bytes.saturating_mul(8);
    let renderer_budget = limits
        .max_session_memory
        .checked_sub(hwpx.len() as u64)
        .and_then(|remaining| remaining.checked_sub(response_workspace))
        .filter(|remaining| *remaining > 0)
        .ok_or_else(|| {
            EngineError::new(
                Code::ResourceLimit,
                Stage::Render,
                "preview snapshot exceeds remaining session memory",
            )
            .with_reason("preview_snapshot_limit")
        })?;
    let out = adapter.preview_with_budget(
        &RenderRequest {
            document_id: &doc.document_id,
            content_revision: revision,
            hwpx: &hwpx,
            pages: Some(&pages),
            want_png: include_png,
            png: hae_render_rhwp::png::PngOptions {
                max_pixels: limits.max_image_pixels,
                ..Default::default()
            },
        },
        None,
        renderer_budget,
    )?;
    assemble(doc, out, include_png, include_svg, limits, roots)
}

fn assemble(
    doc: &Document,
    out: PreviewOutput,
    include_png: bool,
    include_svg: bool,
    limits: &Limits,
    roots: Option<&IoRoots>,
) -> Result<(Value, Vec<Diagnostic>)> {
    // MCP wraps the inner JSON in a JSON string. Reserve the worst-case
    // doubling as well as the request/envelope fields before choosing inline
    // content, so a page becomes an artifact before the transport rejects it.
    let result_limit = (limits.max_response_bytes / 2)
        .saturating_sub(limits.max_request_bytes.min(limits.max_response_bytes / 4) + 4096)
        as usize;
    let mut diagnostics_all: Vec<Value> = out
        .notes
        .iter()
        .map(|n| serde_json::to_value(n).unwrap_or(Value::Null))
        .collect();
    diagnostics_all.extend(
        out.diagnostics
            .iter()
            .map(|d| serde_json::to_value(d).unwrap_or(Value::Null)),
    );
    let mut metadata = serde_json::to_value(&out.metadata).unwrap_or(Value::Null);
    metadata["diagnostics"] = Value::Array(diagnostics_all);
    // `pageCount` is also top-level; it is repeated here because callers read it from metadata.
    metadata["pageCount"] = json!(out.total_pages);
    let layout_id = preview_layout_id(&out.metadata);
    if let Some(id) = &layout_id {
        metadata["layoutId"] = json!(id);
        metadata["layoutMapCommand"] = json!("document.layoutMap");
    }
    let mut result = json!({
        "documentId": out.metadata.document_id,
        "revision": out.metadata.content_revision,
        "status": out.status,
        "coverage": out.metadata.coverage,
        "pageCount": out.total_pages,
        "pages": [],
        "metadata": metadata,
        "staleLayoutSections": doc.stale_layout,
        "renderMillis": out.render_millis,
    });
    let encoded_size = |v: &Value| serde_json::to_vec(v).map_or(usize::MAX, |v| v.len());
    if encoded_size(&result) > result_limit {
        return Err(EngineError::new(
            Code::ResourceLimit,
            Stage::Render,
            "preview metadata exceeds response budget",
        )
        .with_reason("preview_metadata_limit"));
    }
    // Per-page content is chosen against this stricter limit; the diagnostics
    // added after the loop are paid for out of the reserve, not out of luck.
    let loop_limit = result_limit.saturating_sub(closing_diagnostics_reserve(out.pages.len()));
    let mut artifact_pages: Vec<u32> = Vec::new();
    let mut omitted_pages: Vec<u32> = Vec::new();
    let mut delivered = 0usize;
    let mut incomplete = out.status != RenderStatus::Rendered;
    let mut omitted_content = false;
    let mut artifact_content = false;
    for pg in &out.pages {
        let stub = json!({"page":pg.page,"svgSha256":pg.svg_sha256,"svgBytes":pg.svg.len()});
        let mut page = stub.clone();
        let content_requested = include_png || include_svg;
        let raw_cost = pg
            .png
            .as_ref()
            .filter(|_| include_png)
            .map_or(0, |p| p.len().div_ceil(3) * 4)
            .saturating_add(if include_svg { pg.svg.len() } else { 0 });
        if raw_cost <= loop_limit {
            if let Some(png) = pg.png.as_ref().filter(|_| include_png) {
                page["png"] = json!({"base64":base64(png),"sha256":pg.png_sha256,
                    "bytes":png.len(),"width":png_size(png).map(|s|s.0),"height":png_size(png).map(|s|s.1)});
            }
            if include_svg {
                page["svg"] = json!(String::from_utf8_lossy(&pg.svg));
            }
            if include_png && pg.png.is_none() {
                incomplete = true;
                if !include_svg {
                    page["omitted"] = json!("png_failed");
                } else {
                    page["pngError"] = json!("png_failed");
                }
            }
        }
        result["pages"].as_array_mut().unwrap().push(page);
        // Compare the actual JSON, including SVG escaping and variable metadata.
        if raw_cost > loop_limit || encoded_size(&result) > loop_limit {
            let mut page = stub;
            if let Some(roots) = roots {
                let mut wrote_artifact = false;
                if let Some(png) = pg.png.as_ref().filter(|_| include_png) {
                    let receipt =
                        roots.write_preview_artifact("png", png, out.metadata.content_revision)?;
                    page["png"] = json!({"path":receipt.path,"sha256":receipt.sha256,
                        "bytes":png.len(),"width":png_size(png).map(|s|s.0),"height":png_size(png).map(|s|s.1)});
                    wrote_artifact = true;
                }
                if include_svg {
                    let receipt = roots.write_preview_artifact(
                        "svg",
                        &pg.svg,
                        out.metadata.content_revision,
                    )?;
                    page["svgArtifact"] =
                        json!({"path":receipt.path,"sha256":receipt.sha256,"bytes":pg.svg.len()});
                    wrote_artifact = true;
                }
                if include_png && pg.png.is_none() {
                    incomplete = true;
                    page["pngError"] = json!("png_failed");
                }
                artifact_content |= wrote_artifact;
            } else {
                page["omitted"] = json!("response_limit");
                omitted_content = true;
                incomplete = true;
            }
            *result["pages"].as_array_mut().unwrap().last_mut().unwrap() = page;
        }
        let p = result["pages"].as_array().unwrap().last().unwrap();
        if !content_requested
            || p.get("png").is_some()
            || p.get("svg").is_some()
            || p.get("svgArtifact").is_some()
        {
            delivered += 1;
        }
        // Explicit per-page delivery state: a caller must not infer it from which keys exist.
        let last = result["pages"].as_array_mut().unwrap().last_mut().unwrap();
        let png_state = if !include_png {
            "not_requested"
        } else if last["png"].get("base64").is_some() {
            "inline"
        } else if last["png"].get("path").is_some() {
            "artifact"
        } else if last.get("pngError").is_some() || last["omitted"] == "png_failed" {
            "failed"
        } else {
            "omitted"
        };
        let svg_state = if !include_svg {
            "not_requested"
        } else if last.get("svg").is_some() {
            "inline"
        } else if last.get("svgArtifact").is_some() {
            "artifact"
        } else {
            "omitted"
        };
        let delivered_all = [png_state, svg_state]
            .iter()
            .all(|s| matches!(*s, "not_requested" | "inline" | "artifact"));
        last["status"] = json!(if delivered_all {
            "rendered"
        } else {
            "incomplete"
        });
        last["delivery"] = json!({"png": png_state, "svg": svg_state});
        if png_state == "artifact" || svg_state == "artifact" {
            last["delivery"]["reason"] = json!("response_budget");
            artifact_pages.push(pg.page);
        }
        if png_state == "omitted" || svg_state == "omitted" {
            last["delivery"]["reason"] = json!("response_budget_no_output_root");
            omitted_pages.push(pg.page);
        }
    }
    result["status"] = json!(if delivered == 0 {
        RenderStatus::Failed
    } else if incomplete {
        RenderStatus::Partial
    } else {
        RenderStatus::Rendered
    });
    if omitted_content {
        result["metadata"]["diagnostics"].as_array_mut().unwrap().push(json!({
            "code":"PAGE_CONTENT_OMITTED","severity":"warning",
            "message":"page content exceeds the serialized response limit; request fewer pages or a smaller PNG",
            "reason":"response_budget_no_output_root","pages":omitted_pages,
            "resultLimitBytes":result_limit
        }));
    }
    if artifact_content {
        result["metadata"]["diagnostics"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "code":"PAGE_CONTENT_ARTIFACT","severity":"info",
                "message":"page content is available as a file under the configured output root; \
                           read pages[].png.path / pages[].svgArtifact.path for exactly the listed pages",
                "reason":"response_budget","pages":artifact_pages,
                "resultLimitBytes":result_limit,
                "layoutMap":{"command":"document.layoutMap","layoutId":layout_id,
                             "pages":artifact_pages}
            }));
    }
    if encoded_size(&result) > result_limit {
        return Err(EngineError::new(
            Code::ResourceLimit,
            Stage::Render,
            "preview result exceeds response budget",
        )
        .with_reason("preview_response_limit"));
    }
    Ok((result, out.diagnostics))
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        for (i, o) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(i.as_bytes()), o);
        }
    }
}

#[cfg(test)]
#[path = "../tests/contract/validate.rs"]
mod validate;

#[cfg(test)]
mod contract_tests {
    use super::*;
    use hae_render_rhwp::{PreviewMetadata, PreviewPage, RenderNote};
    fn output(svg: Vec<u8>, png: Option<Vec<u8>>) -> PreviewOutput {
        PreviewOutput {
            status: RenderStatus::Rendered,
            total_pages: 1,
            pages: vec![PreviewPage {
                page: 1,
                svg,
                svg_sha256: "s".into(),
                png,
                png_sha256: None,
            }],
            notes: vec![],
            diagnostics: vec![],
            render_millis: 1,
            metadata: PreviewMetadata {
                document_id: "doc-test".into(),
                content_revision: 0,
                layout_revision: "layout-test".into(),
                input_sha256: "i".into(),
                renderer: json!({}),
                sandbox: json!({}),
                fonts: json!({}),
                page_conditions: json!({}),
                coverage: "unknown",
                native_comparison: "not_checked",
            },
        }
    }
    fn doc() -> Document {
        Document::open(
            include_bytes!("../../../tests/fixtures/adversarial/valid_base.hwpx").to_vec(),
            &Limits::default(),
        )
        .unwrap()
    }
    #[test]
    fn snapshot_budget_is_checked_before_starting_a_renderer() {
        let adapter = RhwpAdapter::new(hae_render_rhwp::AdapterConfig::new(
            "/nonexistent/rhwp",
            "/nonexistent/fonts",
        ));
        let limits = Limits {
            max_session_memory: 1,
            ..Limits::default()
        };
        let params: DocumentPreviewParams = serde_json::from_value(json!({})).unwrap();
        let err = render(&adapter, &doc(), 0, &params, &limits, None).unwrap_err();
        assert_eq!(err.diagnostic().code, Code::ResourceLimit);
        assert_eq!(
            err.diagnostic().reason.as_deref(),
            Some("preview_snapshot_limit")
        );
    }
    #[test]
    fn published_defaults_mean_the_same_as_leaving_them_out() {
        let schema = crate::command_describe("document.preview")
            .unwrap()
            .input_schema;
        let parse = |v: Value| serde_json::from_value::<DocumentPreviewParams>(v).unwrap();
        let mut explicit = json!({});
        for (name, property) in schema["properties"].as_object().unwrap() {
            assert!(!property["default"].is_null(), "{name}");
            explicit[name] = property["default"].clone();
        }
        assert_eq!(selection(&parse(json!({}))), selection(&parse(explicit)));
    }
    #[test]
    fn png_only_failure_is_not_reported_as_rendered() {
        let (v, _) = assemble(
            &doc(),
            output(b"<svg/>".to_vec(), None),
            true,
            false,
            &Limits::default(),
            None,
        )
        .unwrap();
        assert_eq!(v["status"], "failed");
        assert_eq!(v["pages"][0]["omitted"], "png_failed");
    }
    #[test]
    fn escaped_svg_is_sized_as_json_before_being_inlined() {
        let svg = format!("<svg><!--{}--></svg>", "\"".repeat(1_100_000)).into_bytes();
        let (v, _) = assemble(
            &doc(),
            output(svg, None),
            false,
            true,
            &Limits::default(),
            None,
        )
        .unwrap();
        assert!(
            serde_json::to_vec(&v).unwrap().len() <= Limits::default().max_response_bytes as usize
        );
        assert_eq!(v["pages"][0]["omitted"], "response_limit");
        assert_eq!(v["status"], "failed");
    }
    #[test]
    fn oversized_svg_is_delivered_as_an_exact_output_root_artifact() {
        let td =
            hae_render_rhwp::sandbox::TempDir::new_in(&std::env::temp_dir(), "preview-artifact-")
                .unwrap();
        let limits = Limits::default();
        let roots = IoRoots::new(td.path(), td.path(), limits).unwrap();
        let svg = format!("<svg><!--{}--></svg>", "\"".repeat(2_300_000)).into_bytes();
        let (v, _) = assemble(
            &doc(),
            output(svg.clone(), None),
            false,
            true,
            &limits,
            Some(&roots),
        )
        .unwrap();
        let artifact = &v["pages"][0]["svgArtifact"];
        let path = std::path::Path::new(artifact["path"].as_str().expect("SVG artifact path"));
        assert_eq!(path.parent(), Some(td.path()));
        assert_eq!(std::fs::read(path).unwrap(), svg);
        assert_eq!(artifact["sha256"], hae_package::sha256_hex(&svg));
        assert_eq!(v["status"], "rendered");
        assert!(serde_json::to_vec(&v).unwrap().len() < limits.max_response_bytes as usize);
    }

    fn output_n(pngs: &[usize]) -> PreviewOutput {
        let mut o = output(b"<svg/>".to_vec(), None);
        o.total_pages = pngs.len();
        o.pages = pngs
            .iter()
            .enumerate()
            .map(|(i, &n)| PreviewPage {
                page: i as u32 + 1,
                svg: b"<svg/>".to_vec(),
                svg_sha256: "s".into(),
                png: Some(vec![0u8; n]),
                png_sha256: Some("p".into()),
            })
            .collect();
        o
    }

    fn deliveries(v: &Value) -> Vec<String> {
        v["pages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["delivery"]["png"].as_str().unwrap().to_string())
            .collect()
    }

    /// Real PNG sizes of the 12-page audit document (pages 1..5). The observed
    /// delivery there was inline, inline, artifact, inline, artifact: the
    /// cutoff is the running serialized size, not a page count.
    #[test]
    fn inline_vs_artifact_follows_the_cumulative_byte_budget() {
        let td =
            hae_render_rhwp::sandbox::TempDir::new_in(&std::env::temp_dir(), "preview-budget-")
                .unwrap();
        let limits = Limits::default();
        let roots = IoRoots::new(td.path(), td.path(), limits).unwrap();
        let (v, _) = assemble(
            &doc(),
            output_n(&[269_654, 167_001, 424_855, 335_241, 463_156]),
            true,
            false,
            &limits,
            Some(&roots),
        )
        .unwrap();
        assert_eq!(
            deliveries(&v),
            ["inline", "inline", "artifact", "inline", "artifact"]
        );
        assert_eq!(v["status"], "rendered");
        assert_eq!(v["metadata"]["pageCount"], 5);
        let diag = v["metadata"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["code"] == "PAGE_CONTENT_ARTIFACT")
            .expect("artifact diagnostic");
        assert_eq!(diag["pages"], json!([3, 5]));
        assert_eq!(diag["reason"], "response_budget");
        assert!(v["pages"][2]["png"]["path"].is_string());
        assert_eq!(v["pages"][2]["status"], "rendered");
        assert_eq!(v["pages"][2]["delivery"]["reason"], "response_budget");
        // Same count, different sizes, different outcome: no fixed page cutoff.
        let (tiny, _) = assemble(
            &doc(),
            output_n(&[20_000; 8]),
            true,
            false,
            &limits,
            Some(&roots),
        )
        .unwrap();
        assert!(deliveries(&tiny).iter().all(|d| d == "inline"));
    }

    /// A realistic 9 KB diagnostics blob (24 font families) must not move the
    /// audit page-4 decision: the reserve is ~2.5 KB, the non-PNG overhead was
    /// measured around 4.4 KB for 12 synthetic diagnostics and is estimated at
    /// 7–9 KB for the audit's 24 families. This is a budget test, not a promise
    /// that every real document stays on the same side of the margin.
    #[test]
    fn realistic_diagnostics_do_not_flip_the_audit_page4_decision() {
        let td = hae_render_rhwp::sandbox::TempDir::new_in(&std::env::temp_dir(), "preview-diag-")
            .unwrap();
        let limits = Limits::default();
        let roots = IoRoots::new(td.path(), td.path(), limits).unwrap();
        let mut out = output_n(&[269_654, 167_001, 424_855, 335_241, 463_156]);
        out.notes = vec![RenderNote {
            code: "FONT_UNAVAILABLE".into(),
            severity: "warning",
            page: None,
            message: "x".repeat(9_000),
        }];
        let (v, _) = assemble(&doc(), out, true, false, &limits, Some(&roots)).unwrap();
        assert_eq!(
            deliveries(&v),
            ["inline", "inline", "artifact", "inline", "artifact"]
        );
    }

    /// The closing diagnostics are paid for by a reserve: no PNG size can make
    /// inline pages + artifact stubs + the diagnostic exceed the response budget.
    #[test]
    fn artifact_diagnostic_never_pushes_the_result_over_the_limit() {
        let td = hae_render_rhwp::sandbox::TempDir::new_in(&std::env::temp_dir(), "preview-edge-")
            .unwrap();
        let limits = Limits::default();
        let roots = IoRoots::new(td.path(), td.path(), limits).unwrap();
        let mut n = 740_000usize;
        while n <= 790_000 {
            let (v, _) = assemble(
                &doc(),
                output_n(&[n, 600_000]),
                true,
                false,
                &limits,
                Some(&roots),
            )
            .unwrap_or_else(|e| panic!("png {n}: {e}"));
            assert!(
                serde_json::to_vec(&v).unwrap().len() <= result_limit_for(&limits),
                "png {n}"
            );
            n += 3_000;
        }
    }

    fn result_limit_for(l: &Limits) -> usize {
        (l.max_response_bytes / 2)
            .saturating_sub(l.max_request_bytes.min(l.max_response_bytes / 4) + 4096)
            as usize
    }

    #[test]
    fn without_an_output_root_the_omission_is_explicit_per_page() {
        let (v, _) = assemble(
            &doc(),
            output_n(&[900_000]),
            true,
            false,
            &Limits::default(),
            None,
        )
        .unwrap();
        assert_eq!(v["pages"][0]["delivery"]["png"], "omitted");
        assert_eq!(v["pages"][0]["status"], "incomplete");
        assert_eq!(v["status"], "failed");
        let diag = v["metadata"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["code"] == "PAGE_CONTENT_OMITTED")
            .unwrap();
        assert_eq!(diag["pages"], json!([1]));
    }

    #[test]
    fn every_delivery_form_matches_the_published_schema() {
        let td = hae_render_rhwp::sandbox::TempDir::new_in(&std::env::temp_dir(), "preview-form-")
            .unwrap();
        let limits = Limits::default();
        let roots = IoRoots::new(td.path(), td.path(), limits).unwrap();
        let schema = crate::command_describe("document.preview")
            .unwrap()
            .output_schema;
        let big_svg = format!("<svg><!--{}--></svg>", "\"".repeat(2_300_000)).into_bytes();
        for (what, out, png, svg, roots) in [
            ("inline", output_n(&[9]), true, true, None),
            ("nothing asked", output_n(&[9]), false, false, None),
            (
                "no png",
                output(b"<svg/>".to_vec(), None),
                true,
                false,
                None,
            ),
            (
                "png error",
                output(b"<svg/>".to_vec(), None),
                true,
                true,
                None,
            ),
            ("omitted", output_n(&[900_000]), true, false, None),
            ("svg file", output(big_svg, None), false, true, Some(&roots)),
            ("png file", output_n(&[900_000]), true, false, Some(&roots)),
        ] {
            let (v, _) = assemble(&doc(), out, png, svg, &limits, roots).unwrap();
            assert_eq!(validate::violations(&schema, &v, true), [""; 0], "{what}");
        }
    }

    #[test]
    fn preview_and_layout_map_share_one_layout_id() {
        use hae_render_rhwp::layout_map::layout_id_of;
        let mut o = output(b"<svg/>".to_vec(), None);
        o.metadata.input_sha256 = "i".repeat(64);
        o.metadata.renderer =
            json!({"sha256":"r".repeat(64),"version":"rhwp v0.8.7","commit":"1a76570"});
        o.metadata.fonts = json!({"hash":"f".repeat(64)});
        let (v, _) = assemble(&doc(), o, false, false, &Limits::default(), None).unwrap();
        assert_eq!(
            v["metadata"]["layoutId"],
            layout_id_of(
                &"i".repeat(64),
                &"r".repeat(64),
                "rhwp v0.8.7",
                Some("1a76570"),
                Some(&"f".repeat(64))
            )
        );
        // The old per-request id changes with the requested pages; this one cannot.
        assert_eq!(v["metadata"]["layoutMapCommand"], "document.layoutMap");
    }
}
