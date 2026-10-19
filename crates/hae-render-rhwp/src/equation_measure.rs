//! Renderer-assisted equation measurement (`equation.measure`).
//!
//! `equation.insert` stores explicit HWPUNIT `width`/`height`
//! (`crates/hae-edit/src/equation_insert.rs`). The pinned renderer paints an
//! inline equation at `scale_x = stored_width / natural_width`
//! (`spikes/vendor/rhwp-src/src/renderer/svg.rs`), so a stored box that does not
//! equal the renderer-natural box is stretched, and the same stored width is the
//! inline advance (`renderer/layout/paragraph_layout.rs`). This module measures
//! that natural box with the pinned renderer itself; it never estimates it.
//!
//! Mechanism (read-only, document-free):
//!
//! 1. A synthetic HWPX probe with **zero** equations is staged read-only in the
//!    existing bubblewrap sandbox, exactly like a preview input
//!    ([`crate::RhwpAdapter`]).
//! 2. `rhwp edit insert-equation <probe> --script <s> --font-size <baseUnit>
//!    -o /out/measured.hwpx --json` inserts exactly one new equation whose
//!    `hp:sz` is `intrinsic_size_hwp(script, baseUnit)`
//!    (`spikes/vendor/rhwp-src/src/document_core/commands/object_ops/equation.rs`).
//! 3. The adapter inventories `/out`, reads only the bounded
//!    `measured.hwpx`, and exports the integer HWPUNIT box.
//!
//! The CLI writes a new equation with `font="HYhwpEQ"` and `baseUnit=<font-size>`
//! (both hard-coded in the pinned call above and `serializer/hwpx/section.rs`).
//! The engine writes `font="HancomEQN"` (`crates/hae-edit/src/equation_insert.rs`).
//! The face is *not* interchangeable, so this module does not assume it: it
//! refuses any font it has not verified to share the pinned intrinsic layout.
//! `intrinsic_size_hwp` lays out with `EqLayout::new(font_size)` for every face,
//! and `EqLayout::for_equation` reduces to the same layout for every face except
//! `HYhwpEQ`. The pinned renderer's own emitted `HYhwpEQ` is therefore the
//! measurement face, and the value is the `HancomEQN` natural box the engine
//! needs. A pin bump must re-verify this (`RENDERER_EQUATION_FONT`, the CLI
//! envelope fields and the `hp:sz` extraction).
//!
//! No user document is opened and no user path is written: the probe and the
//! renderer's output live only in the per-run [`crate::sandbox::TempDir`], which
//! is removed on drop. Failure is always a typed error; there is no heuristic
//! fallback and no "estimate" source.

use hae_diag::{Code, EngineError, Limits, Result, Stage};
use hae_model::is_hp;
use hae_xml::XmlDoc;
use serde::Serialize;

/// `font` the engine's `equation.insert` writes on every new equation.
pub const EQUATION_FONT: &str = "HancomEQN";

/// `font` the pinned rhwp v0.8.7 CLI writes for the measured equation. The
/// measured box is the natural box for this face and for [`EQUATION_FONT`].
pub const RENDERER_EQUATION_FONT: &str = "HYhwpEQ";

/// Default `baseUnit`; matches `equation.insert`.
pub const DEFAULT_BASE_UNIT: u32 = 1000;

/// Largest accepted HWPUNIT dimension; matches `equation.insert`.
pub const MAX_HWPUNIT: u32 = 1_000_000;

/// Output file the renderer is told to write inside the sandbox `/out`.
pub(crate) const MEASURE_OUT_NAME: &str = "measured.hwpx";

/// CLI verb recorded in the measurement metadata.
pub(crate) const MEASURE_COMMAND: &str = "edit insert-equation";

/// Inputs of one measurement. `baseUnit` must be the value `equation.insert`
/// will store; `font` must be the engine's equation face.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EquationMeasureOptions {
    /// `baseUnit` (the `--font-size` the renderer lays out with), `1..=1_000_000`.
    pub base_unit: u32,
    /// Target equation face. Only [`EQUATION_FONT`] is supported.
    pub font: String,
}

impl Default for EquationMeasureOptions {
    fn default() -> Self {
        EquationMeasureOptions {
            base_unit: DEFAULT_BASE_UNIT,
            font: EQUATION_FONT.to_string(),
        }
    }
}

/// Renderer provenance of one measurement.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RendererMeasurement {
    /// Renderer name; always `"rhwp"`.
    pub name: &'static str,
    /// `rhwp --version` output.
    pub version: String,
    /// SHA-256 of the exact renderer binary that was run.
    pub sha256: String,
    /// Configured renderer commit (as configured, not derived).
    pub commit: Option<String>,
    /// Sandbox/isolation metadata in the same shape previews use.
    pub sandbox: serde_json::Value,
    /// CLI verb used to measure.
    pub command: &'static str,
    /// Font the renderer wrote into the measured equation.
    pub emitted_font: String,
    /// SHA-256 of the synthetic probe that was measured.
    pub probe_sha256: String,
    /// SHA-256 of the renderer's measured output package.
    pub output_sha256: String,
}

/// One renderer-natural equation box, in HWPUNIT.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EquationMeasurement {
    /// Natural width, `1..=1_000_000`; pass to `equation.insert` as `width`.
    pub width: u32,
    /// Natural height, `1..=1_000_000`; pass to `equation.insert` as `height`.
    pub height: u32,
    /// `baseUnit` the measurement was taken at; equals `equation.insert`'s.
    pub base_unit: u32,
    /// Target face; equals the requested [`EquationMeasureOptions::font`].
    pub font: String,
    /// Measurement source; always `"rhwp"`.
    pub source: &'static str,
    /// Exact renderer provenance and input/output hashes.
    pub renderer: RendererMeasurement,
    /// Native-Hancom comparison state; always `"not_checked"`.
    pub native_comparison: &'static str,
}

/// Why the synthetic probe is unusable (`INVALID_REQUEST`).
pub(crate) fn probe_error(message: impl Into<String>) -> EngineError {
    EngineError::new(Code::InvalidRequest, Stage::Validate, message)
        .with_reason("equation_measure_probe")
}

/// Bad measurement options (`INVALID_REQUEST`).
fn options_error(message: impl Into<String>) -> EngineError {
    EngineError::new(Code::InvalidRequest, Stage::Validate, message)
        .with_reason("equation_measure_options")
}

/// A face the engine cannot size (`UNSUPPORTED`).
fn font_error(message: impl Into<String>) -> EngineError {
    EngineError::new(Code::Unsupported, Stage::Validate, message)
        .with_reason("equation_measure_font")
}

/// The renderer's output violates a measurement invariant (`RENDERER_UNAVAILABLE`).
pub(crate) fn output_error(reason: &str, message: impl Into<String>) -> EngineError {
    crate::unavailable(reason, message)
}

/// A bounded, printable rendering of untrusted text.
pub(crate) fn clean(s: &str, max_chars: usize) -> String {
    let tail: Vec<char> = s.chars().rev().take(max_chars).collect();
    tail.into_iter()
        .rev()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

/// The same bounded script subset as `equation.insert`
/// (`crates/hae-edit/src/equation_insert.rs::validate_script`): no LaTeX, no
/// backslash/quoted escapes, no markup, no controls, balanced `{}`. Re-derived
/// here so the renderer is never handed a script the editor would refuse; the
/// editor remains the authority for the incoming request.
pub(crate) fn validate_script(s: &str) -> Result<()> {
    if s.trim().is_empty() || s.chars().any(|c| !hae_xml::is_xml_char(c)) {
        return Err(EngineError::new(
            Code::InvalidRequest,
            Stage::Validate,
            "equation script must be nonempty XML character data",
        )
        .with_reason("equation_measure_script"));
    }
    if s.contains('\\')
        || s.contains('"')
        || s.contains("<!")
        || s.contains("<?")
        || s.chars().any(char::is_control)
    {
        return Err(EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            "equation backslash/quoted escapes, markup and control notation are not verified",
        )
        .with_reason("equation_script_notation"));
    }
    let mut depth = 0usize;
    for c in s.chars() {
        if c == '{' {
            depth += 1;
        }
        if c == '}' {
            depth = depth.checked_sub(1).ok_or_else(|| {
                EngineError::new(
                    Code::Unsupported,
                    Stage::Validate,
                    "unbalanced equation script groups",
                )
                .with_reason("equation_script_notation")
            })?;
        }
    }
    if depth != 0 {
        return Err(EngineError::new(
            Code::Unsupported,
            Stage::Validate,
            "unbalanced equation script groups",
        )
        .with_reason("equation_script_notation"));
    }
    Ok(())
}

/// Validate the measurement options before any heavy work.
pub(crate) fn validate_options(options: &EquationMeasureOptions) -> Result<()> {
    if options.base_unit == 0 || options.base_unit > MAX_HWPUNIT {
        return Err(options_error(format!(
            "baseUnit {} must be HWPUNIT in 1..={MAX_HWPUNIT}",
            options.base_unit
        )));
    }
    if options.font != EQUATION_FONT {
        return Err(font_error(format!(
            "font {:?} is not the engine's equation face {EQUATION_FONT:?}; a measurement for any other face is unsupported",
            options.font
        )));
    }
    Ok(())
}

/// Build a fresh minimal synthetic HWPX probe with exactly one empty paragraph
/// and zero equations, for [`crate::RhwpAdapter::measure_equation`].
///
/// The package is byte-deterministic ([`hae_package::create::create_hwpx`]).
/// A caller may supply its own equivalent probe; it must satisfy the same
/// invariants (a readable HWPX with at least one paragraph and zero equations).
pub fn equation_probe(limits: &Limits) -> Result<Vec<u8>> {
    let spec = hae_package::create::DocumentSpec {
        title: None,
        paragraphs: vec![String::new()],
    };
    let bytes = hae_package::create::create_hwpx(&spec, limits)?;
    let scan = scan_package(bytes.clone(), limits)
        .map_err(|m| probe_error(format!("generated probe is not usable: {m}")))?;
    if !scan.equations.is_empty() {
        return Err(probe_error(
            "generated probe unexpectedly contains an equation",
        ));
    }
    Ok(bytes)
}

/// Attributes of one `hp:equation` element read back from a package.
#[derive(Debug, Clone, Default)]
pub(crate) struct RawEquation {
    pub script: Option<String>,
    pub base_unit: Option<String>,
    pub font: Option<String>,
    pub width: Option<String>,
    pub height: Option<String>,
}

/// What one package contains, read defensively.
#[derive(Debug, Clone, Default)]
pub(crate) struct PackageScan {
    pub sections: usize,
    pub paragraphs: usize,
    pub equations: Vec<RawEquation>,
}

/// Open a package and read every section's paragraphs and equations. `Err` is a
/// plain message; callers map it to the right typed error.
pub(crate) fn scan_package(
    bytes: Vec<u8>,
    limits: &Limits,
) -> std::result::Result<PackageScan, String> {
    let archive = hae_zip::Archive::open(bytes, limits).map_err(|e| {
        format!(
            "not a readable HWPX package: {}",
            clean(&e.diagnostic().message, 300)
        )
    })?;
    let mut scan = PackageScan::default();
    for entry in archive.entries() {
        if !is_section_entry(&entry.name) {
            continue;
        }
        scan.sections += 1;
        let doc = XmlDoc::parse(entry.payload().clone())
            .map_err(|e| format!("{}: {}", entry.name, clean(&e.diagnostic().message, 300)))?;
        for el in doc.elements() {
            if !is_hp(el.ns.as_deref()) {
                continue;
            }
            match el.local.as_str() {
                "p" => scan.paragraphs += 1,
                "equation" => scan.equations.push(raw_equation(&doc, el)),
                _ => {}
            }
        }
    }
    Ok(scan)
}

fn is_section_entry(name: &str) -> bool {
    name.starts_with("Contents/section") && name.ends_with(".xml")
}

fn raw_equation(doc: &XmlDoc, el: &hae_xml::Element) -> RawEquation {
    let mut raw = RawEquation {
        base_unit: el.attr_value("baseUnit").map(str::to_string),
        font: el.attr_value("font").map(str::to_string),
        ..RawEquation::default()
    };
    for &c in &el.children {
        let child = doc.el(c);
        if !is_hp(child.ns.as_deref()) {
            continue;
        }
        match child.local.as_str() {
            "script" => raw.script = Some(doc.direct_text(c)),
            "sz" => {
                raw.width = child.attr_value("width").map(str::to_string);
                raw.height = child.attr_value("height").map(str::to_string);
            }
            _ => {}
        }
    }
    raw
}

/// Reject a probe that is not a zero-equation document with at least one
/// paragraph, before the renderer is started.
pub(crate) fn check_probe(probe: &[u8], limits: &Limits) -> Result<()> {
    let scan = scan_package(probe.to_vec(), limits).map_err(probe_error)?;
    if scan.sections == 0 {
        return Err(probe_error(
            "the synthetic probe has no Contents/section*.xml",
        ));
    }
    if scan.paragraphs == 0 {
        return Err(probe_error(
            "the synthetic probe has no paragraph for the equation to be inserted into",
        ));
    }
    if !scan.equations.is_empty() {
        return Err(probe_error(format!(
            "the synthetic probe contains {} equation(s); it must contain zero",
            scan.equations.len()
        )));
    }
    Ok(())
}

/// The validated natural box read from the renderer's measured output.
#[derive(Debug, Clone)]
pub(crate) struct MeasuredBox {
    pub width: u32,
    pub height: u32,
    pub emitted_font: String,
}

/// Cross-check the CLI's own JSON envelope against the request. This makes it
/// impossible to accept a run that ignored `--script`/`--font-size`, inserted
/// elsewhere, or was a `--dry-run`. A non-object envelope fails every check.
pub(crate) fn check_cli_envelope(
    stdout: &[u8],
    script: &str,
    options: &EquationMeasureOptions,
) -> Result<()> {
    let value: serde_json::Value = serde_json::from_slice(stdout).map_err(|e| {
        output_error(
            "equation_measure_provenance",
            format!("renderer JSON envelope is missing or invalid: {e}"),
        )
    })?;
    let provenance = |what: &str, ok: bool, key: &str| -> Result<()> {
        if ok {
            return Ok(());
        }
        let got = value
            .get(key)
            .map(|v| clean(&v.to_string(), 80))
            .unwrap_or_else(|| "missing".to_string());
        Err(output_error(
            "equation_measure_provenance",
            format!("renderer did not honour {what} (envelope has {got})"),
        ))
    };
    provenance(
        "--dry-run=off",
        value.get("dryRun").and_then(serde_json::Value::as_bool) == Some(false),
        "dryRun",
    )?;
    provenance(
        "--font-size/baseUnit",
        value.get("fontSize").and_then(serde_json::Value::as_u64)
            == Some(u64::from(options.base_unit)),
        "fontSize",
    )?;
    provenance(
        "--script",
        value.get("script").and_then(serde_json::Value::as_str) == Some(script),
        "script",
    )?;
    provenance(
        "--section 0",
        value.get("section").and_then(serde_json::Value::as_u64) == Some(0),
        "section",
    )?;
    provenance(
        "--para 0",
        value.get("paragraph").and_then(serde_json::Value::as_u64) == Some(0),
        "paragraph",
    )?;
    provenance(
        "--offset 0",
        value.get("offset").and_then(serde_json::Value::as_u64) == Some(0),
        "offset",
    )?;
    provenance(
        "hwpx output",
        value
            .get("outputFormat")
            .and_then(serde_json::Value::as_str)
            == Some("hwpx"),
        "outputFormat",
    )?;
    provenance(
        "untrusted content scan",
        value
            .get("untrustedContent")
            .and_then(serde_json::Value::as_bool)
            != Some(true),
        "untrustedContent",
    )?;
    Ok(())
}

/// Validate the measured output package: exactly one equation, its script,
/// `baseUnit` and renderer face match the request, and its `hp:sz` is a bounded
/// integer HWPUNIT box.
pub(crate) fn checked_measurement(
    out_bytes: Vec<u8>,
    script: &str,
    options: &EquationMeasureOptions,
    limits: &Limits,
) -> Result<MeasuredBox> {
    let scan = scan_package(out_bytes, limits).map_err(|m| {
        output_error(
            "equation_measure_output",
            format!("the renderer output is not a measurable package: {m}"),
        )
    })?;
    let equation = match scan.equations.len() {
        1 => &scan.equations[0],
        0 => {
            return Err(output_error(
                "equation_measure_output",
                "the renderer output contains no equation",
            ))
        }
        n => {
            return Err(output_error(
                "equation_measure_ambiguous",
                format!("the renderer output contains {n} equations; exactly one is required"),
            ))
        }
    };
    if equation.script.as_deref() != Some(script) {
        return Err(output_error(
            "equation_measure_provenance",
            format!(
                "the measured script differs from the requested script (got {:?})",
                equation.script.as_deref().map(|s| clean(s, 120))
            ),
        ));
    }
    let base_unit = equation
        .base_unit
        .as_deref()
        .and_then(|v| v.trim().parse::<u32>().ok());
    if base_unit != Some(options.base_unit) {
        return Err(output_error(
            "equation_measure_provenance",
            format!(
                "the measured baseUnit is {:?}; expected {}",
                equation.base_unit, options.base_unit
            ),
        ));
    }
    let emitted_font = match equation.font.as_deref() {
        Some(f) if f == RENDERER_EQUATION_FONT => f.to_string(),
        Some(other) => {
            return Err(output_error(
                "equation_measure_provenance",
                format!(
                    "the renderer wrote font {other:?}; the pinned renderer writes {RENDERER_EQUATION_FONT:?}"
                ),
            ))
        }
        None => {
            return Err(output_error(
                "equation_measure_provenance",
                "the measured equation has no font attribute",
            ))
        }
    };
    Ok(MeasuredBox {
        width: parse_dimension(&equation.width, "width")?,
        height: parse_dimension(&equation.height, "height")?,
        emitted_font,
    })
}

fn parse_dimension(value: &Option<String>, what: &str) -> Result<u32> {
    let n = value
        .as_deref()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .ok_or_else(|| {
            output_error(
                "equation_measure_output",
                format!("the measured equation has no integer {what}"),
            )
        })?;
    if n == 0 || n > MAX_HWPUNIT {
        return Err(output_error(
            "equation_measure_bounds",
            format!("measured {what} {n} is outside HWPUNIT 1..={MAX_HWPUNIT}"),
        ));
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hae_zip::{OutEntry, METHOD_DEFLATED, METHOD_STORED};
    use std::sync::Arc;

    fn package(section_xml: &str) -> Vec<u8> {
        let plan = vec![
            OutEntry::Add {
                name: "mimetype".into(),
                payload: Arc::from(b"application/hwp+zip".to_vec()),
                method: METHOD_STORED,
            },
            OutEntry::Add {
                name: "Contents/section0.xml".into(),
                payload: Arc::from(section_xml.as_bytes().to_vec()),
                method: METHOD_DEFLATED,
            },
        ];
        hae_zip::write_new(&plan).unwrap()
    }

    fn section(body: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?><hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hc="http://www.hancom.co.kr/hwpml/2011/core"><hp:p id="1" paraPrIDRef="0"><hp:run charPrIDRef="0">{body}</hp:run></hp:p></hs:sec>"#
        )
    }

    fn equation(script: &str, base_unit: &str, font: &str, w: &str, h: &str) -> String {
        format!(
            r##"<hp:equation id="1300000000" zOrder="1" numberingType="EQUATION" textWrap="TOP_AND_BOTTOM" textFlow="BOTH_SIDES" lock="0" dropcapstyle="None" version="Equation Version 60" baseLine="86" textColor="#000000" baseUnit="{base_unit}" lineMode="CHAR" font="{font}"><hp:script>{script}</hp:script><hp:sz width="{w}" widthRelTo="ABSOLUTE" height="{h}" heightRelTo="ABSOLUTE" protect="0"/><hp:pos treatAsChar="1" affectLSpacing="1" flowWithText="1" allowOverlap="0" holdAnchorAndSO="0" vertRelTo="PARA" horzRelTo="PARA" vertAlign="TOP" horzAlign="LEFT" vertOffset="0" horzOffset="0"/><hp:outMargin left="0" right="0" top="0" bottom="0"/><hp:shapeComment>수식</hp:shapeComment></hp:equation>"##
        )
    }

    fn options() -> EquationMeasureOptions {
        EquationMeasureOptions::default()
    }

    #[test]
    fn script_validation_mirrors_the_insert_subset() {
        for good in ["x", "a over b", "sqrt {x}", "int _0 ^1 x dx", "a & b < c"] {
            assert!(validate_script(good).is_ok(), "{good:?}");
        }
        for bad in [
            "",
            "   ",
            "a\\b",
            "a\"b",
            "<![CDATA[x]]>",
            "<?pi?>",
            "a{b",
            "a}b",
            "x\u{1}",
        ] {
            let e = validate_script(bad).unwrap_err();
            assert!(
                matches!(
                    e.reason(),
                    Some("equation_measure_script") | Some("equation_script_notation")
                ),
                "{bad:?} -> {e:?}"
            );
        }
    }

    #[test]
    fn options_are_bounded_and_face_checked() {
        validate_options(&options()).unwrap();
        for bad in [0, MAX_HWPUNIT + 1] {
            let e = validate_options(&EquationMeasureOptions {
                base_unit: bad,
                ..options()
            })
            .unwrap_err();
            assert_eq!(e.reason(), Some("equation_measure_options"));
        }
        validate_options(&EquationMeasureOptions {
            base_unit: MAX_HWPUNIT,
            ..options()
        })
        .unwrap();
        let e = validate_options(&EquationMeasureOptions {
            font: "another".into(),
            ..options()
        })
        .unwrap_err();
        assert_eq!(e.reason(), Some("equation_measure_font"));
    }

    #[test]
    fn a_zero_equation_probe_is_accepted_and_a_contaminated_one_is_refused() {
        let limits = Limits::default();
        let zero_equations = package(&section("<hp:t/>"));
        check_probe(&zero_equations, &limits).unwrap();
        let dirty = package(&section(&equation(
            "a over b", "1000", "HYhwpEQ", "977", "2440",
        )));
        let e = check_probe(&dirty, &limits).unwrap_err();
        assert_eq!(e.reason(), Some("equation_measure_probe"));
        let empty = package(r#"<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section"/>"#);
        let e = check_probe(&empty, &limits).unwrap_err();
        assert_eq!(e.reason(), Some("equation_measure_probe"));
    }

    #[test]
    fn generated_probe_has_zero_equations_and_a_paragraph() {
        let limits = Limits::default();
        let probe = equation_probe(&limits).unwrap();
        let scan = scan_package(probe, &limits).unwrap();
        assert_eq!(scan.sections, 1);
        assert_eq!(scan.paragraphs, 1);
        assert!(scan.equations.is_empty());
    }

    #[test]
    fn a_well_formed_output_is_accepted() {
        let limits = Limits::default();
        let out = package(&section(&equation(
            "a over b", "1000", "HYhwpEQ", "977", "2440",
        )));
        let m = checked_measurement(out, "a over b", &options(), &limits).unwrap();
        assert_eq!((m.width, m.height), (977, 2440));
        assert_eq!(m.emitted_font, "HYhwpEQ");
    }

    #[test]
    fn a_missing_equation_is_rejected() {
        let limits = Limits::default();
        let out = package(&section("<hp:t/>"));
        let e = checked_measurement(out, "a over b", &options(), &limits).unwrap_err();
        assert_eq!(e.reason(), Some("equation_measure_output"));
    }

    #[test]
    fn extra_equations_are_ambiguous() {
        let limits = Limits::default();
        let body = format!(
            "{}{}",
            equation("a over b", "1000", "HYhwpEQ", "977", "2440"),
            equation("x", "1000", "HYhwpEQ", "577", "1000")
        );
        let out = package(&section(&body));
        let e = checked_measurement(out, "a over b", &options(), &limits).unwrap_err();
        assert_eq!(e.reason(), Some("equation_measure_ambiguous"));
    }

    #[test]
    fn a_script_or_base_unit_mismatch_is_provenance_failure() {
        let limits = Limits::default();
        let wrong_script = package(&section(&equation("x", "1000", "HYhwpEQ", "577", "1000")));
        let e = checked_measurement(wrong_script, "a over b", &options(), &limits).unwrap_err();
        assert_eq!(e.reason(), Some("equation_measure_provenance"));

        let wrong_base = package(&section(&equation(
            "a over b", "2000", "HYhwpEQ", "977", "2440",
        )));
        let e = checked_measurement(wrong_base, "a over b", &options(), &limits).unwrap_err();
        assert_eq!(e.reason(), Some("equation_measure_provenance"));
    }

    #[test]
    fn an_unverified_renderer_face_is_refused() {
        let limits = Limits::default();
        let out = package(&section(&equation(
            "a over b",
            "1000",
            "SomeOtherEqn",
            "977",
            "2440",
        )));
        let e = checked_measurement(out, "a over b", &options(), &limits).unwrap_err();
        assert_eq!(e.reason(), Some("equation_measure_provenance"));
    }

    #[test]
    fn oversized_zero_and_bogus_dimensions_are_refused() {
        let limits = Limits::default();
        for (w, h, reason) in [
            ("0", "2440", "equation_measure_bounds"),
            ("977", "1000001", "equation_measure_bounds"),
            ("", "2440", "equation_measure_output"),
            ("nope", "2440", "equation_measure_output"),
        ] {
            let out = package(&section(&equation("a over b", "1000", "HYhwpEQ", w, h)));
            let e = checked_measurement(out, "a over b", &options(), &limits).unwrap_err();
            assert_eq!(e.reason(), Some(reason), "w={w:?} h={h:?}");
        }
    }

    #[test]
    fn a_non_package_output_is_rejected() {
        let limits = Limits::default();
        let e = checked_measurement(
            b"definitely not a zip".to_vec(),
            "a over b",
            &options(),
            &limits,
        )
        .unwrap_err();
        assert_eq!(e.reason(), Some("equation_measure_output"));
    }

    #[test]
    fn a_cli_envelope_that_ignored_the_request_is_refused() {
        let good = br#"{"dryRun":false,"fontSize":1000,"script":"a over b","section":0,"paragraph":0,"offset":0,"outputFormat":"hwpx","untrustedContent":false}"#;
        check_cli_envelope(good, "a over b", &options()).unwrap();
        for bad in [
            br#"{"dryRun":true,"fontSize":1000,"script":"a over b","section":0,"paragraph":0,"offset":0,"outputFormat":"hwpx"}"#.as_slice(),
            br#"{"dryRun":false,"fontSize":2000,"script":"a over b","section":0,"paragraph":0,"offset":0,"outputFormat":"hwpx"}"#.as_slice(),
            br#"{"dryRun":false,"fontSize":1000,"script":"x","section":0,"paragraph":0,"offset":0,"outputFormat":"hwpx"}"#.as_slice(),
            br#"{"dryRun":false,"fontSize":1000,"script":"a over b","section":1,"paragraph":0,"offset":0,"outputFormat":"hwpx"}"#.as_slice(),
            br#"{"dryRun":false,"fontSize":1000,"script":"a over b","section":0,"paragraph":0,"offset":0,"outputFormat":"hwpx","untrustedContent":true}"#.as_slice(),
            b"not json".as_slice(),
        ] {
            let e = check_cli_envelope(bad, "a over b", &options()).unwrap_err();
            assert_eq!(e.reason(), Some("equation_measure_provenance"), "{bad:?}");
        }
    }
}
