#![cfg(target_os = "linux")]

//! Renderer-side equation measurement (`equation.measure`).
//!
//! The pure output validator (invalid, ambiguous, oversized, mismatched and
//! bogus packages) is unit-tested in `src/equation_measure.rs`. This file
//! exercises the sandbox plumbing, renderer-unavailable behaviour and the real
//! pinned renderer.

mod common;

use common::*;
use hae_diag::Limits;
use hae_render_rhwp::equation_measure::equation_probe;
use hae_render_rhwp::{
    AdapterConfig, EquationMeasureOptions, RenderRequest, RenderStatus, RhwpAdapter,
};
use std::sync::Arc;

fn probe() -> Vec<u8> {
    equation_probe(&Limits::default()).unwrap()
}

fn options() -> EquationMeasureOptions {
    EquationMeasureOptions::default()
}

/// The JSON envelope the pinned CLI prints, for fakes that must reach the
/// output inventory.
const ENVELOPE: &str = r#"{"dryRun":false,"fontSize":1000,"offset":0,"output":"/out/measured.hwpx","outputFormat":"hwpx","paragraph":0,"script":"a over b","section":0,"untrustedContent":false}"#;

#[test]
fn an_unconfigured_renderer_is_reported_without_running() {
    let fonts = font_dir();
    let mut cfg = AdapterConfig::new("", fonts.path());
    cfg.raster_path = raster_bin();
    let adapter = RhwpAdapter::new(cfg);
    let e = adapter
        .measure_equation(&probe(), "a over b", &options(), None)
        .unwrap_err();
    assert_eq!(e.reason(), Some("renderer_not_configured"));
}

#[test]
fn a_missing_renderer_binary_is_reported() {
    let fonts = font_dir();
    let mut cfg = AdapterConfig::new("/nonexistent/rhwp", fonts.path());
    cfg.raster_path = raster_bin();
    let adapter = RhwpAdapter::new(cfg);
    let e = adapter
        .measure_equation(&probe(), "a over b", &options(), None)
        .unwrap_err();
    assert_eq!(e.reason(), Some("renderer_missing"));
}

#[test]
fn invalid_options_and_scripts_are_refused_before_the_renderer_runs() {
    // The fake would fail the measurement; every case below must be refused
    // without ever starting it.
    let (env, _td) = fake_env("exit 9", |_| {});
    let e = env
        .adapter
        .measure_equation(
            &probe(),
            "a over b",
            &EquationMeasureOptions {
                base_unit: 0,
                ..options()
            },
            None,
        )
        .unwrap_err();
    assert_eq!(e.reason(), Some("equation_measure_options"));
    let e = env
        .adapter
        .measure_equation(&probe(), "a\\b", &options(), None)
        .unwrap_err();
    assert_eq!(e.reason(), Some("equation_script_notation"));
    let e = env
        .adapter
        .measure_equation(
            &probe(),
            "a over b",
            &EquationMeasureOptions {
                font: "OtherEQN".into(),
                ..options()
            },
            None,
        )
        .unwrap_err();
    assert_eq!(e.reason(), Some("equation_measure_font"));
    let e = env
        .adapter
        .measure_equation(&[], "a over b", &options(), None)
        .unwrap_err();
    assert_eq!(e.reason(), Some("equation_measure_probe"));
}

#[test]
fn a_probe_that_already_contains_an_equation_is_refused() {
    let (env, _td) = fake_env("exit 9", |_| {});
    // The renderer's own measured output is a package with one equation: a
    // caller must not hand that back as a probe.
    let limits = Limits::default();
    let contaminated = hae_zip::Archive::open(probe(), &limits).unwrap();
    let section = contaminated
        .payload("Contents/section0.xml")
        .unwrap()
        .clone();
    let text = String::from_utf8(section.to_vec()).unwrap();
    let patched = text.replace(
        "<hp:t/>",
        r#"<hp:equation id="1" baseUnit="1000" font="HancomEQN"><hp:script>a over b</hp:script><hp:sz width="977" height="2440"/></hp:equation>"#,
    );
    let plan: Vec<hae_zip::OutEntry> = contaminated
        .entries()
        .iter()
        .map(|e| {
            if e.name == "Contents/section0.xml" {
                hae_zip::OutEntry::Replace(e.name.clone(), Arc::from(patched.clone().into_bytes()))
            } else {
                hae_zip::OutEntry::Keep(e.name.clone())
            }
        })
        .collect();
    let contaminated = hae_zip::write(&contaminated, &plan).unwrap();
    let e = env
        .adapter
        .measure_equation(&contaminated, "a over b", &options(), None)
        .unwrap_err();
    assert_eq!(e.reason(), Some("equation_measure_probe"));
}

#[test]
fn a_renderer_failure_is_reported_not_hidden() {
    let (env, _td) = fake_env("exit 7", |_| {});
    let e = env
        .adapter
        .measure_equation(&probe(), "a over b", &options(), None)
        .unwrap_err();
    assert_eq!(e.reason(), Some("render_failed"));
}

#[test]
fn a_renderer_that_writes_no_output_is_rejected() {
    let (env, _td) = fake_env(&format!("printf '%s' '{ENVELOPE}'"), |_| {});
    let e = env
        .adapter
        .measure_equation(&probe(), "a over b", &options(), None)
        .unwrap_err();
    assert_eq!(e.reason(), Some("equation_measure_output"));
}

#[test]
fn extra_renderer_output_is_ambiguous() {
    let (env, _td) = fake_env(
        &format!("printf '%s' '{ENVELOPE}'; echo x > /out/measured.hwpx; echo y > /out/extra"),
        |_| {},
    );
    let e = env
        .adapter
        .measure_equation(&probe(), "a over b", &options(), None)
        .unwrap_err();
    assert_eq!(e.reason(), Some("equation_measure_ambiguous"));
}

#[test]
fn a_non_package_output_is_rejected() {
    let (env, _td) = fake_env(
        &format!("printf '%s' '{ENVELOPE}'; echo not-a-zip > /out/measured.hwpx"),
        |_| {},
    );
    let e = env
        .adapter
        .measure_equation(&probe(), "a over b", &options(), None)
        .unwrap_err();
    assert_eq!(e.reason(), Some("equation_measure_output"));
}

#[test]
fn a_cli_envelope_that_ignored_font_size_is_refused() {
    let bad = ENVELOPE.replace("\"fontSize\":1000", "\"fontSize\":2000");
    let (env, _td) = fake_env(
        &format!("printf '%s' '{bad}'; echo x > /out/measured.hwpx"),
        |_| {},
    );
    let e = env
        .adapter
        .measure_equation(&probe(), "a over b", &options(), None)
        .unwrap_err();
    assert_eq!(e.reason(), Some("equation_measure_provenance"));
}

/// A minimal HWPX with one engine-style `HancomEQN` equation of the given
/// stored box, built from the adapter's own synthetic probe.
fn document_with_equation(width: u32, height: u32) -> Vec<u8> {
    let limits = Limits::default();
    let archive = hae_zip::Archive::open(probe(), &limits).unwrap();
    let section = archive.payload("Contents/section0.xml").unwrap().clone();
    let text = String::from_utf8(section.to_vec()).unwrap();
    let equation = format!(
        r##"<hp:equation id="1300000000" zOrder="1" numberingType="EQUATION" textWrap="TOP_AND_BOTTOM" textFlow="BOTH_SIDES" lock="0" dropcapstyle="None" version="Equation Version 60" baseLine="86" textColor="#000000" baseUnit="1000" lineMode="CHAR" font="HancomEQN"><hp:sz width="{width}" widthRelTo="ABSOLUTE" height="{height}" heightRelTo="ABSOLUTE" protect="0"/><hp:pos treatAsChar="1" affectLSpacing="1" flowWithText="1" allowOverlap="0" holdAnchorAndSO="0" vertRelTo="PARA" horzRelTo="PARA" vertAlign="TOP" horzAlign="LEFT" vertOffset="0" horzOffset="0"/><hp:outMargin left="0" right="0" top="0" bottom="0"/><hp:shapeComment>수식</hp:shapeComment><hp:script>a over b</hp:script></hp:equation>"##
    );
    let patched = text.replace("<hp:t/>", &equation);
    assert!(
        patched.contains("<hp:equation"),
        "probe section shape changed"
    );
    let plan: Vec<hae_zip::OutEntry> = archive
        .entries()
        .iter()
        .map(|e| {
            if e.name == "Contents/section0.xml" {
                hae_zip::OutEntry::Replace(e.name.clone(), Arc::from(patched.clone().into_bytes()))
            } else {
                hae_zip::OutEntry::Keep(e.name.clone())
            }
        })
        .collect();
    hae_zip::write(&archive, &plan).unwrap()
}

/// Horizontal scales (`scale(x,y)` → `x`) present anywhere in one page SVG.
fn horizontal_scales(svg: &[u8]) -> Vec<f64> {
    let text = String::from_utf8_lossy(svg);
    let mut out = Vec::new();
    let mut rest: &str = &text;
    while let Some(i) = rest.find("scale(") {
        rest = &rest[i + "scale(".len()..];
        if let Some(end) = rest.find(')') {
            if let Some(x) = rest[..end]
                .split(',')
                .next()
                .and_then(|v| v.trim().parse::<f64>().ok())
            {
                out.push(x);
            }
            rest = &rest[end..];
        }
    }
    out
}

fn preview_one(env: &Env, bytes: &[u8]) -> Vec<u8> {
    let out = env
        .adapter
        .preview(
            &RenderRequest {
                document_id: "eq-measure",
                content_revision: 1,
                hwpx: bytes,
                pages: Some(&[1]),
                want_png: false,
                png: Default::default(),
            },
            None,
        )
        .unwrap();
    assert_eq!(out.status, RenderStatus::Rendered, "{:?}", out.notes);
    assert_eq!(out.pages.len(), 1);
    out.pages[0].svg.clone()
}

#[test]
#[ignore = "requires optional rhwp renderer; scripts/check.sh runs this when available"]
fn real_renderer_measures_a_over_b_and_inserting_the_box_scales_by_one() {
    let env = real_env();
    let m = env
        .adapter
        .measure_equation(&probe(), "a over b", &options(), None)
        .expect("measure");
    // Pinned rhwp v0.8.7: intrinsic("a over b", 1000) = 977 x 2440 HWPUNIT.
    assert_eq!((m.width, m.height), (977, 2440));
    assert_eq!(m.base_unit, 1000);
    assert_eq!(m.font, hae_render_rhwp::EQUATION_FONT);
    assert_eq!(m.source, "rhwp");
    assert_eq!(m.native_comparison, "not_checked");
    assert_eq!(m.renderer.command, "edit insert-equation");
    assert_eq!(
        m.renderer.emitted_font,
        hae_render_rhwp::RENDERER_EQUATION_FONT
    );
    assert_eq!(
        m.renderer.sha256,
        hae_package::sha256_hex(&std::fs::read(rhwp_path()).unwrap())
    );
    assert_eq!(
        m.renderer.commit.as_deref(),
        Some(hae_render_rhwp::PINNED_COMMIT)
    );
    assert_eq!(m.renderer.sandbox["selfTest"], "passed");
    // Deterministic: the same script and baseUnit give the same value.
    let again = env
        .adapter
        .measure_equation(&probe(), "a over b", &options(), None)
        .unwrap();
    assert_eq!((again.width, again.height), (m.width, m.height));
    assert_eq!(again.renderer.probe_sha256, m.renderer.probe_sha256);

    // The direct, checkable fix for the reported stretch: a `HancomEQN`
    // equation stored at the measured box renders at scale_x ≈ 1, while a 10x
    // box shows the scaling this feature prevents.
    let right = preview_one(&env, &document_with_equation(m.width, m.height));
    assert!(
        horizontal_scales(&right)
            .iter()
            .all(|x| (x - 1.0).abs() < 0.01),
        "measured box must render without horizontal stretch: {:?}",
        horizontal_scales(&right)
    );
    let tenfold = preview_one(&env, &document_with_equation(m.width * 10, m.height));
    assert!(
        horizontal_scales(&tenfold).iter().any(|x| *x > 5.0),
        "a 10x stored box must show the stretch: {:?}",
        horizontal_scales(&tenfold)
    );
}
