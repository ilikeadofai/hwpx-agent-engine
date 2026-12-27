//! Seeded random editing sessions over the tracked fixtures.
//!
//! Every walk reads what the engine advertises, sends random edits (single and
//! batched, some of them deliberately wrong), and checks after each request:
//!
//! * nothing panics, and no edit is refused by the save verifier or by an
//!   internal invariant (one known exception: [`moved_onto_cdata`]);
//! * an advertised edit in its documented default form is not refused; with
//!   other parameters, and as a step of a batch, it is refused only for a
//!   reason listed for the command in [`expected_refusal`] (a step also for
//!   those in [`expected_after_a_step`]). The reasons of the commands in
//!   [`NOT_ADVERTISED`] are not checked;
//! * `dryRun` predicts the real outcome;
//! * a refusal changes neither the revision nor the exported bytes;
//! * the export reopens to the same nodes with the same advertised edits, and
//!   `document.validate` reports no error the source did not have;
//! * Undo returns the exact source bytes, Redo the exact edited bytes, and a
//!   saved project reopens with the same nodeIds.
//!
//! The committed run is small and fixed. To search further:
//!
//! * `HAE_RANDOM_SEEDS=200` runs seeds 0..200 of every document,
//!   `HAE_RANDOM_FIRST=1000` moves the first seed;
//! * `HAE_RANDOM_DOC=merged` keeps documents whose name contains the text;
//! * `HAE_RANDOM_SECONDS=500` stops starting walks after that time;
//! * `HAE_RANDOM_DUMP=/dir` keeps the document before each failing request;
//! * `HAE_RANDOM_STATS=1` prints how often each request was applied or refused.
mod common;

use common::rng::Rng;
use hae_diag::Limits;
use hae_exec::{ResponseEnvelope, SessionExecutor};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

// ---------------------------------------------------------------- randomness

trait Content {
    fn words(&mut self) -> String;
    fn color(&mut self) -> &'static str;
}
impl Content for Rng {
    /// Text a user could type: Korean, markup characters, joined graphemes.
    fn words(&mut self) -> String {
        const PARTS: [&str; 20] = [
            "가나다",
            "연구 결과",
            "ABC",
            "a&b<c>",
            "\"q\"",
            "'",
            "e\u{301}",
            "한\u{1112}\u{1161}\u{11ab}",
            "👨‍👩‍👧",
            "🇰🇷",
            "  ",
            " ",
            "1",
            "①",
            "]]>",
            "&amp;",
            "<hp:t>",
            "$steps[0].table",
            "긴 문장이 이어지는 경우를 본다.",
            "𠮷",
        ];
        (0..self.between(1, 3))
            .map(|_| *self.pick(&PARTS))
            .collect()
    }
    fn color(&mut self) -> &'static str {
        self.pick::<&str>(&["#D9D9D9", "#FF0000", "#00ff00", "#123456"])
    }
}

// ------------------------------------------------------------------ requests

struct Request {
    command: String,
    params: Value,
    /// What the engine promised, per step for a batch.
    promise: Vec<Promise>,
}
/// How a refusal of a request is judged.
#[derive(Clone, Copy, PartialEq)]
enum Promise {
    /// The command is not advertised for the node, or `element.query` says
    /// nothing about it ([`NOT_ADVERTISED`]): any reason will do.
    Nothing,
    /// Advertised, but this request may ask for too much: the refusal has to
    /// be one of [`expected_refusal`].
    Named,
    /// Advertised, and sent in the documented default form: no refusal.
    Applies,
}
use Promise::{Applies, Named, Nothing};

/// Commands `element.query` does not advertise. Their refusals are checked for
/// leaving the document alone, not for their reason.
const NOT_ADVERTISED: [&str; 9] = [
    "text.format",
    "text.replaceAll",
    "paragraph.setStyle",
    "image.fit",
    "equation.setProperties",
    "header.setText",
    "section.setPage",
    "section.setPageNumbering",
    "section.setVisibility",
];
/// The promise of a request on a node that does or does not offer the command.
fn promise(on: bool, plain: bool) -> Promise {
    match (on, plain) {
        (false, _) => Nothing,
        (true, false) => Named,
        (true, true) => Applies,
    }
}
fn request(command: &str, params: Value, promise: Promise) -> Request {
    Request {
        command: command.into(),
        params,
        promise: vec![promise],
    }
}

/// `CODE/reason` an advertised command may give because of what this request
/// asks. Any other refusal is a defect in the editor or in the advertising.
fn expected_refusal(command: &str, promise: Promise, why: &str) -> bool {
    // Both neighbouring rows consist of vertically merged cells only.
    if command == "table.insertRow" && why == "UNSUPPORTED/no_simple_template_line" {
        return true;
    }
    if promise == Applies {
        return false;
    }
    let list: &[&str] = match command {
        "text.replace" => &[
            // An empty range with an empty text.
            "INVALID_RANGE/-",
            "INVALID_RANGE/ambiguous_control_boundary",
            "INVALID_RANGE/outside_text_span",
            "INVALID_REQUEST/-",
            "RANGE_CROSSES_CONTROL/field_boundary_in_range",
            "UNSUPPORTED/leading_ctrl_edge",
            "UNSUPPORTED_CONTENT_IN_RANGE/-",
            "UNSUPPORTED_CONTENT_IN_RANGE/cdata_preserve_unsupported",
            "UNSUPPORTED_CONTENT_IN_RANGE/nested_ctrl_in_text",
            "UNSUPPORTED_CONTENT_IN_RANGE/no_text_fragment",
        ],
        "paragraph.format" => &[
            "INVALID_ARGUMENT/margin_not_representable",
            "UNSUPPORTED/paraPr_shape",
        ],
        "paragraph.insert" => &[
            "UNSUPPORTED/format_source_unsupported",
            "UNSUPPORTED/paragraph_before_section_property",
        ],
        "table.insert" | "image.insert" | "equation.insert" => {
            &["UNSUPPORTED/object_before_section_property"]
        }
        "table.insertColumn" => &[
            "UNSUPPORTED/insert_inside_merged_cell",
            "UNSUPPORTED/no_simple_template_line",
        ],
        "table.deleteRow" => &[
            "INVALID_ARGUMENT/index_out_of_range",
            "INVALID_ARGUMENT/would_empty_table",
            "UNSUPPORTED/delete_content_unsupported",
            "UNSUPPORTED/merged_cell_blocks_delete",
            "UNSUPPORTED/row_height_undetermined",
        ],
        "table.deleteColumn" => &[
            "INVALID_ARGUMENT/index_out_of_range",
            "INVALID_ARGUMENT/would_empty_table",
            "UNSUPPORTED/delete_content_unsupported",
            "UNSUPPORTED/merged_cell_blocks_delete",
            "UNSUPPORTED/row_would_become_empty",
        ],
        "cell.merge" => &[
            "INVALID_ARGUMENT/merge_single_cell",
            "UNSUPPORTED/delete_content_unsupported",
            "UNSUPPORTED/merge_cuts_merged_cell",
            "UNSUPPORTED/merge_leaves_empty_column",
            "UNSUPPORTED/merge_leaves_empty_row",
            "UNSUPPORTED/merge_loses_row_height",
            "UNSUPPORTED/merge_mixes_header_cells",
            "UNSUPPORTED/merge_would_drop_cell_name",
            "UNSUPPORTED/merge_would_drop_content",
            "UNSUPPORTED/row_height_undetermined",
        ],
        // Margins that leave no room in the cell.
        "cell.setFormat" => &["INVALID_ARGUMENT/-"],
        // Labels that name no cell, several cells, or one that cannot be filled.
        "form.fill" => &[
            "INVALID_ARGUMENT/-",
            "AMBIGUOUS_TARGET/form_fill_rejected",
            "TARGET_NOT_FOUND/form_fill_rejected",
            "UNSUPPORTED/form_fill_rejected",
        ],
        _ => &[],
    };
    list.contains(&why)
}
/// What a batch step may meet besides, because an earlier step of the batch
/// changed or removed what the step was made for.
fn expected_after_a_step(command: &str, why: &str) -> bool {
    if why.starts_with("TARGET_NOT_FOUND/") {
        return true;
    }
    let list: &[&str] = match command {
        // A row less may leave heights that no longer determine every row.
        "cell.merge" => &[
            "INVALID_ARGUMENT/merge_range_out_of_table",
            "UNSUPPORTED/no_mergeable_area",
            "UNSUPPORTED/table_geometry_unsupported",
        ],
        "image.insert" | "equation.insert" => &["UNSUPPORTED/cell_single_empty_paragraph_required"],
        "cell.split" => &["UNSUPPORTED/cell_not_merged"],
        "paragraph.delete" => &[
            "UNSUPPORTED/paragraph_content_unsupported",
            "UNSUPPORTED/paragraph_holds_table",
            "UNSUPPORTED/paragraph_would_empty_container",
        ],
        // The cell or range holds something else now.
        "cell.setText" => &[
            "INVALID_ARGUMENT/-",
            "RANGE_CROSSES_CONTROL/range_crosses_control",
            "UNSUPPORTED/cell_paragraph_count",
            "UNSUPPORTED/nested_table",
            "UNSUPPORTED/paragraph_content_unsupported",
        ],
        // The table has other rows or columns now.
        "table.insertRow" | "table.insertColumn" => &["INVALID_ARGUMENT/index_out_of_range"],
        "table.setColumnWidths" | "table.setRowHeights" => &[
            "INVALID_ARGUMENT/-",
            "UNSUPPORTED/table_geometry_unsupported",
        ],
        "cell.setSize" => &[
            "UNSUPPORTED/merged_cell_size_unsupported",
            "UNSUPPORTED/table_geometry_unsupported",
        ],
        "text.replace" => &["RANGE_CROSSES_CONTROL/range_crosses_control"],
        _ => &[],
    };
    list.contains(&why)
}

/// Known limit: a range over CDATA is never advertised, but the editor plans it
/// and only the verifier refuses it, so the code is `VERIFY_FAILED`. A batch
/// gets there when an earlier step moves the text under a later range.
fn moved_onto_cdata(q: &Request, r: &ResponseEnvelope) -> bool {
    q.command == "command.batch"
        && why(r) == "VERIFY_FAILED/unsupported_verification"
        && r.diagnostics[0].message == "range covers opaque content"
        && q.params["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["command"] == "text.replace")
}

struct Walk<'a> {
    exec: SessionExecutor,
    root: PathBuf,
    rng: Rng,
    source: Vec<u8>,
    /// Export of the current revision.
    bytes: Vec<u8>,
    version: u64,
    applied: usize,
    /// `document.validate` errors of the source.
    known_errors: BTreeSet<String>,
    nodes: Vec<Value>,
    fonts: Vec<String>,
    border_fills: Vec<String>,
    styles: Vec<String>,
    exports: usize,
    stats: &'a mut BTreeMap<String, u64>,
    /// The request being checked, for the failure report.
    last: String,
}

type Check<T = ()> = Result<T, String>;

fn id(n: &Value) -> &str {
    n["nodeId"].as_str().unwrap()
}
fn available(n: &Value, command: &str) -> bool {
    n["edits"][command]["available"] == true
}
fn why(r: &ResponseEnvelope) -> String {
    let d = &r.diagnostics[0];
    format!(
        "{}/{}",
        serde_json::to_value(d.code).unwrap().as_str().unwrap(),
        d.reason.as_deref().unwrap_or("-")
    )
}

fn open(root: &Path, path: &Path) -> Check<SessionExecutor> {
    let mut exec = SessionExecutor::new(root, root, Limits::default()).unwrap();
    let r = exec.call("document.open", json!({"path":path}), None, false);
    if !r.ok {
        return Err(format!("does not reopen: {:?}", r.diagnostics[0]));
    }
    Ok(exec)
}
fn read(exec: &mut SessionExecutor, command: &str, params: Value) -> Check<Value> {
    let r = exec.call(command, params, None, false);
    if !r.ok {
        return Err(format!("{command} fails: {:?}", r.diagnostics[0]));
    }
    Ok(r.result.unwrap())
}
/// Every item of a paged list.
fn all(
    exec: &mut SessionExecutor,
    command: &str,
    key: &str,
    mut params: Value,
) -> Check<Vec<Value>> {
    params["limit"] = json!(500);
    let mut out = Vec::new();
    loop {
        let page = read(exec, command, params.clone())?;
        out.extend(page[key].as_array().unwrap().iter().cloned());
        if page["nextCursor"].is_null() {
            return Ok(out);
        }
        params["cursor"] = page["nextCursor"].clone();
    }
}
fn nodes(exec: &mut SessionExecutor) -> Check<Vec<Value>> {
    all(
        exec,
        "element.query",
        "matches",
        json!({"includeText":true}),
    )
}
/// Node list with nodeIds replaced by positions, to compare two sessions.
fn anonymous(nodes: &[Value]) -> Vec<Value> {
    let index: BTreeMap<&str, usize> = nodes.iter().enumerate().map(|(i, n)| (id(n), i)).collect();
    nodes
        .iter()
        .map(|n| {
            let mut n = n.clone();
            if let Some(p) = n["parent"].as_str() {
                n["parent"] = json!(index.get(p));
            }
            n["nodeId"] = Value::Null;
            // An opaque reference names the node it points at.
            if let Some(why) = n["notEditableReason"].as_str().filter(|w| w.contains(':')) {
                let name = why.split_once(':').unwrap().1.to_owned();
                if let Some(i) = index.get(name.as_str()) {
                    let text = n.to_string().replace(&name, &i.to_string());
                    n = serde_json::from_str(&text).unwrap();
                }
            }
            if let Some(ps) = n.get_mut("paragraphs").and_then(Value::as_array_mut) {
                for p in ps {
                    p["nodeId"] = json!(index.get(id(p)));
                }
            }
            n
        })
        .collect()
}
fn errors(exec: &mut SessionExecutor) -> Check<BTreeSet<String>> {
    Ok(all(exec, "document.validate", "items", json!({}))?
        .into_iter()
        .filter(|f| f["severity"] == "error")
        .map(|f| {
            format!(
                "{} {} {} {} {} {}",
                f["code"], f["reason"], f["element"], f["attribute"], f["resourceKind"], f["value"]
            )
        })
        .collect())
}

impl<'a> Walk<'a> {
    fn open(
        root: &Path,
        source: Vec<u8>,
        seed: u64,
        stats: &'a mut BTreeMap<String, u64>,
    ) -> Check<Self> {
        let path = root.join("source.hwpx");
        fs::write(&path, &source).unwrap();
        for name in ["ok.png", "ok.jpg"] {
            let from = common::fixture("tests/fixtures/editing/inputs").join(name);
            fs::copy(from, root.join(name)).unwrap();
        }
        let mut exec = open(root, &path)?;
        let known_errors = errors(&mut exec)?;
        let mut walk = Self {
            exec,
            root: root.into(),
            rng: Rng(seed.wrapping_mul(0x1000_0000_01B3)),
            bytes: source.clone(),
            source,
            version: 0,
            applied: 0,
            known_errors,
            nodes: Vec::new(),
            fonts: Vec::new(),
            border_fills: Vec::new(),
            styles: Vec::new(),
            exports: 0,
            stats,
            last: "open".into(),
        };
        if walk.export()? != walk.source {
            return Err("unedited export differs".into());
        }
        walk.refresh()?;
        Ok(walk)
    }
    fn refresh(&mut self) -> Check {
        self.nodes = nodes(&mut self.exec)?;
        let mut ids = |kind: &str, key: &str| -> Check<Vec<String>> {
            Ok(
                all(&mut self.exec, "style.list", "items", json!({"kind":kind}))?
                    .iter()
                    .filter(|s| s["ambiguous"] != true)
                    .filter_map(|s| {
                        let v = if key == "id" {
                            &s["id"]
                        } else {
                            &s["attributes"][key]
                        };
                        v.as_str().map(str::to_owned)
                    })
                    .collect(),
            )
        };
        self.fonts = ids("fontFace", "face")?;
        self.border_fills = ids("borderFill", "id")?;
        self.styles = ids("style", "id")?;
        Ok(())
    }
    fn export(&mut self) -> Check<Vec<u8>> {
        self.exports += 1;
        let path = self.root.join(format!("out{}.hwpx", self.exports));
        read(&mut self.exec, "document.export", json!({"path":path}))?;
        let bytes = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        Ok(bytes)
    }

    // ------------------------------------------------------------ generators

    /// A random edit of `kind`'s nodes; None when the document has no target.
    fn edit(&mut self) -> Option<Request> {
        let r = self.rng.below(100);
        match r {
            0..=33 => self.paragraph_edit(),
            34..=58 => self.table_edit(),
            59..=76 => self.cell_edit(),
            77..=82 => self.object_edit(),
            83..=86 => self.field_edit(),
            87..=90 => self.form_fill(),
            91..=93 => self.replace_all(),
            _ => self.section_edit(),
        }
    }
    fn node(&mut self, kind: &str) -> Option<Value> {
        let found: Vec<&Value> = self.nodes.iter().filter(|n| n["kind"] == kind).collect();
        if found.is_empty() {
            return None;
        }
        Some((*self.rng.pick(&found)).clone())
    }
    /// Mostly a node that advertises `command`, sometimes any node.
    fn node_for(&mut self, kind: &str, command: &str) -> Option<Value> {
        let found: Vec<&Value> = self
            .nodes
            .iter()
            .filter(|n| n["kind"] == kind && available(n, command))
            .collect();
        if found.is_empty() || self.rng.chance(15) {
            return self.node(kind);
        }
        Some((*self.rng.pick(&found)).clone())
    }
    fn image(&mut self) -> PathBuf {
        self.root.join(self.rng.pick(&["ok.png", "ok.jpg"]))
    }
    fn paragraph_edit(&mut self) -> Option<Request> {
        let n = self.node("paragraph")?;
        let target = id(&n).to_owned();
        let length = n["graphemeCount"].as_u64().unwrap_or(0) as usize;
        let side = *self.rng.pick(&["before", "after", "after"]);
        Some(match self.rng.below(13) {
            0..=2 => self.text_replace(&n, &target, length),
            3 | 4 => {
                let props = self.char_props();
                let mut p = json!({"target":target,"props":props});
                if self.rng.chance(60) && length > 0 {
                    let start = self.rng.below(length);
                    p["range"] = json!({"start":start,"end":self.rng.between(start, length)});
                }
                if self.rng.chance(60) {
                    p["controls"] = json!("preserve");
                }
                request("text.format", p, Nothing)
            }
            5 | 6 => {
                let mut p = json!({"target":target});
                for _ in 0..self.rng.between(1, 3) {
                    let (key, value) = match self.rng.below(10) {
                        0 => (
                            "alignment",
                            json!(self.rng.pick(&[
                                "left",
                                "center",
                                "right",
                                "justify",
                                "distribute"
                            ])),
                        ),
                        1 => (
                            "lineSpacing",
                            json!({"kind":"percent","value":self.rng.between(80, 300)}),
                        ),
                        2 => ("keepWithNext", json!(self.rng.chance(50))),
                        3 => ("keepLines", json!(self.rng.chance(50))),
                        4 => ("widowOrphan", json!(self.rng.chance(50))),
                        5 => ("pageBreakBefore", json!(self.rng.chance(50))),
                        6 => ("marginLeft", json!(self.rng.below(5000))),
                        7 => ("indent", json!(self.rng.below(5000) as i64 - 2500)),
                        8 => ("spacingBefore", json!(self.rng.below(2000))),
                        _ => ("spacingAfter", json!(self.rng.below(2000))),
                    };
                    p[key] = value;
                }
                let promise = promise(available(&n, "paragraph.format"), false);
                request("paragraph.format", p, promise)
            }
            7 | 8 => {
                let mut p = json!({"target":target,"position":side});
                if self.rng.chance(70) {
                    p["text"] = json!(self.rng.words());
                }
                if self.rng.chance(30) {
                    p["count"] = json!(self.rng.between(1, 3));
                }
                if self.rng.chance(20) {
                    p["formatFrom"] = json!(id(&self.node("paragraph")?));
                }
                let plain = side == "after" && p["count"].is_null() && p["formatFrom"].is_null();
                let promise = promise(available(&n, "paragraph.insert"), plain);
                request("paragraph.insert", p, promise)
            }
            9 => request(
                "paragraph.delete",
                json!({"target":target}),
                promise(available(&n, "paragraph.delete"), true),
            ),
            10 => self.table_insert(&n, &target, side),
            11 => {
                let command = self.rng.pick(&["image.insert", "equation.insert"]);
                self.object_insert(command, &n, &target, side)
            }
            _ => {
                if self.styles.is_empty() {
                    return None;
                }
                let style: u32 = self.rng.pick(&self.styles).parse().unwrap_or(0);
                request(
                    "paragraph.setStyle",
                    json!({"target":target,"styleId":style}),
                    Nothing,
                )
            }
        })
    }
    fn char_props(&mut self) -> Value {
        let mut p = Map::new();
        for _ in 0..self.rng.between(1, 3) {
            let (key, value) = match self.rng.below(8) {
                0 => ("bold", json!(self.rng.chance(60))),
                1 => ("italic", json!(self.rng.chance(60))),
                2 => ("underline", json!(self.rng.chance(60))),
                3 => ("strikeout", json!(self.rng.chance(60))),
                4 => ("heightHwpunit", json!(self.rng.pick(&[800, 1000, 1600]))),
                5 => ("textColor", json!(self.rng.color())),
                6 if !self.fonts.is_empty() => ("font", json!(self.rng.pick(&self.fonts))),
                _ => (
                    "script",
                    json!(self.rng.pick(&["superscript", "subscript", "normal"])),
                ),
            };
            p.insert(key.into(), value);
        }
        Value::Object(p)
    }
    fn text_replace(&mut self, n: &Value, target: &str, length: usize) -> Request {
        let edit = &n["edits"]["text.replace"];
        let on = edit["available"] == true;
        let mut text = self.rng.words();
        if self.rng.chance(15) {
            text.clear();
        }
        let anchors: Vec<(u64, &str)> = edit["controlAnchors"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|a| {
                ["before", "after"]
                    .into_iter()
                    .filter(|side| a[side]["available"] == true)
                    .map(|side| (a["ordinal"].as_u64().unwrap(), side))
            })
            .collect();
        if !anchors.is_empty() && self.rng.chance(40) {
            let (control, placement) = *self.rng.pick(&anchors);
            let p = json!({"target":target,"text":text,"insertAt":{"control":control,"placement":placement}});
            return request("text.replace", p, promise(on, !text.is_empty()));
        }
        let spans = n["textSpans"].as_array().cloned().unwrap_or_default();
        if !spans.is_empty() && self.rng.chance(70) {
            let s = self.rng.pick(&spans).clone();
            let (lo, hi) = (
                s["start"].as_u64().unwrap() as usize,
                s["end"].as_u64().unwrap() as usize,
            );
            let start = self.rng.between(lo, hi);
            let end = self.rng.between(start, hi);
            let p = json!({"target":target,"text":text,"range":{"start":start,"end":end}});
            let plain = start < end || !text.is_empty();
            return request("text.replace", p, promise(on, plain));
        }
        let start = self.rng.below(length + 1);
        let mut p = json!({"target":target,"text":text,"controls":"preserve",
            "range":{"start":start,"end":self.rng.between(start, length)}});
        if self.rng.chance(30) {
            p["range"] = json!({"start":0,"end":length});
        }
        if self.rng.chance(30) {
            p["controlsPlacement"] = json!("beforeText");
        }
        request("text.replace", p, promise(on, false))
    }
    fn table_insert(&mut self, n: &Value, target: &str, side: &str) -> Request {
        let (rows, columns) = (self.rng.between(1, 4), self.rng.between(1, 4));
        let mut p = json!({"target":target,"position":side,"rows":rows,"columns":columns,
            "width":self.rng.between(4000, 40000),"rowHeight":self.rng.between(500, 4000)});
        if self.rng.chance(60) {
            p["cells"] = (0..rows)
                .map(|_| {
                    (0..columns)
                        .map(|_| {
                            if self.rng.chance(30) {
                                String::new()
                            } else {
                                self.rng.words()
                            }
                        })
                        .collect::<Vec<_>>()
                })
                .collect();
        }
        let styled = self.rng.chance(50);
        if styled {
            p["createResources"] = json!(true);
            p["headerRows"] = json!(self.rng.between(1, rows));
            if self.rng.chance(60) {
                p["headerBold"] = json!(true);
            }
            if self.rng.chance(60) {
                p["headerBackground"] = json!(self.rng.color());
            }
            if self.rng.chance(40) {
                p["textHeightHwpunit"] = json!(self.rng.pick(&[900, 1000, 1200]));
            }
            if self.rng.chance(40) {
                p["columnAlign"] = (0..columns)
                    .map(|_| *self.rng.pick(&["LEFT", "CENTER", "RIGHT", "JUSTIFY"]))
                    .collect();
            }
            if self.rng.chance(40) {
                p["verticalAlign"] = json!(self.rng.pick(&["TOP", "CENTER", "BOTTOM"]));
            }
            if self.rng.chance(30) && !self.border_fills.is_empty() {
                p["borderFillId"] = json!(self.rng.pick(&self.border_fills));
            }
        }
        let plain = side == "after" && !styled;
        request(
            "table.insert",
            p,
            promise(available(n, "table.insert"), plain),
        )
    }
    fn object_insert(&mut self, command: &str, n: &Value, target: &str, side: &str) -> Request {
        let mut p = json!({"target":target,"position":side,
            "width":self.rng.between(1000, 20000),"height":self.rng.between(500, 9000)});
        if command == "image.insert" {
            p["path"] = json!(self.image());
        } else {
            p["script"] = json!(self.script());
        }
        request(command, p, promise(available(n, command), side != "before"))
    }
    fn script(&mut self) -> &'static str {
        self.rng.pick::<&str>(&[
            "a over b",
            "sqrt {x}",
            "x < y & z",
            "sum _ {i=1} ^ {N} x _ i",
            "RMS(x)",
        ])
    }
    fn table_edit(&mut self) -> Option<Request> {
        let command = *self.rng.pick(&[
            "table.setColumnWidths",
            "table.setRowHeights",
            "table.insertRow",
            "table.insertRow",
            "table.deleteRow",
            "table.insertColumn",
            "table.insertColumn",
            "table.deleteColumn",
            "cell.merge",
            "cell.merge",
            "cell.merge",
            "table.delete",
        ]);
        let n = self.node_for("table", command)?;
        let target = id(&n).to_owned();
        let (rows, cols) = (n["rows"].as_u64()? as usize, n["cols"].as_u64()? as usize);
        let on = available(&n, command);
        let p = match command {
            "table.setColumnWidths" if self.rng.chance(50) => {
                json!({"target":target,"width":self.rng.between(2000, 9000)})
            }
            "table.setColumnWidths" => {
                json!({"target":target,"widths":(0..cols).map(|_| self.rng.between(2000, 9000)).collect::<Vec<_>>()})
            }
            "table.setRowHeights" if self.rng.chance(50) => {
                json!({"target":target,"height":self.rng.between(1000, 9000)})
            }
            "table.setRowHeights" => {
                json!({"target":target,"heights":(0..rows).map(|_| self.rng.between(1000, 9000)).collect::<Vec<_>>()})
            }
            "cell.merge" => {
                let (row, col) = (self.rng.below(rows), self.rng.below(cols));
                let p = json!({"target":target,"row":row,"col":col,
                    "rowSpan":self.rng.between(1, (rows - row).clamp(1, 3)),"colSpan":self.rng.between(1, (cols - col).clamp(1, 3)),
                    "content":self.rng.pick(&["refuse", "append", "append", "discard"])});
                p
            }
            "table.delete" => json!({"target":target}),
            _ => {
                let lines = if command.ends_with("Row") { rows } else { cols };
                let last = if command.contains("insert") {
                    lines
                } else {
                    lines.saturating_sub(1)
                };
                let mut p = json!({"target":target,"index":self.rng.between(0, last)});
                if self.rng.chance(30) {
                    p["count"] = json!(self.rng.between(1, 3));
                }
                p
            }
        };
        // The other commands depend on the line or area the request names.
        let plain = matches!(
            command,
            "table.setColumnWidths" | "table.setRowHeights" | "table.insertRow" | "table.delete"
        );
        Some(request(command, p, promise(on, plain)))
    }
    fn cell_edit(&mut self) -> Option<Request> {
        let command = *self.rng.pick(&[
            "cell.setText",
            "cell.setText",
            "cell.setText",
            "cell.setFormat",
            "cell.setFormat",
            "cell.setSize",
            "cell.split",
            "cell.split",
            "image.insert",
            "equation.insert",
        ]);
        let n = self.node_for("cell", command)?;
        let target = id(&n).to_owned();
        let on = available(&n, command);
        Some(match command {
            "cell.setText" => {
                let edit = &n["edits"][command];
                let count = edit["requires"]["paragraphs"].as_u64().unwrap_or(1) as usize;
                let mut p = json!({"target":target});
                if edit["supportsParagraphCountChange"] == true && self.rng.chance(40) {
                    let next = self.rng.between(1, 4);
                    p["paragraphs"] = (0..next).map(|_| self.rng.words()).collect();
                    p["allowParagraphCountChange"] = json!(true);
                    if self.rng.chance(50) {
                        p["paragraphSources"] = (0..next).map(|_| self.rng.below(count)).collect();
                    }
                } else if count > 1 {
                    p["paragraphs"] = (0..count).map(|_| self.rng.words()).collect();
                } else {
                    p["text"] = json!(self.rng.words());
                }
                if let Some(controls) = edit["requires"].get("controls") {
                    p["controls"] = controls.clone();
                }
                request(command, p, promise(on, true))
            }
            "cell.setFormat" => {
                let mut p = json!({"target":target,"createResources":true});
                match self.rng.below(4) {
                    0 => p["background"] = json!(self.rng.color()),
                    1 => p["verticalAlign"] = json!(self.rng.pick(&["TOP", "CENTER", "BOTTOM"])),
                    2 => {
                        p["cellMargin"] =
                            json!({"left":self.rng.below(300),"top":self.rng.below(300)});
                    }
                    _ if !self.border_fills.is_empty() => {
                        p["borderFillId"] = json!(self.rng.pick(&self.border_fills))
                    }
                    _ => p["background"] = json!("none"),
                }
                let plain = p["cellMargin"].is_null();
                request(command, p, promise(on, plain))
            }
            "cell.setSize" => {
                let mut p = json!({"target":target});
                // `modes` names the only axis that works in an uneven table.
                let only = n["edits"][command]["modes"][0].as_str();
                let both = only.is_none() && self.rng.chance(30);
                if let Some(axis) = only {
                    p[axis] = json!(self.rng.between(2000, 9000));
                } else if both || self.rng.chance(50) {
                    p["width"] = json!(self.rng.between(2000, 20000));
                }
                if only.is_none() && (both || p["width"].is_null()) {
                    p["height"] = json!(self.rng.between(1000, 9000));
                }
                request(command, p, promise(on, true))
            }
            "cell.split" => request(command, json!({"target":target}), promise(on, true)),
            _ => self.object_insert(command, &n, &target, "into"),
        })
    }
    fn object_edit(&mut self) -> Option<Request> {
        let picture = self.rng.chance(50);
        let n = self.node(if picture { "picture" } else { "equation" })?;
        let target = id(&n).to_owned();
        Some(match (picture, self.rng.chance(50)) {
            (true, true) => {
                let p =
                    json!({"target":target,"mode":self.rng.pick(&["contain", "cover", "stretch"])});
                request("image.fit", p, Nothing)
            }
            (true, false) => request(
                "image.replace",
                json!({"target":target,"imagePath":self.image()}),
                promise(available(&n, "image.replace"), true),
            ),
            (false, true) => request(
                "equation.setScript",
                json!({"target":target,"script":self.script()}),
                promise(available(&n, "equation.setScript"), true),
            ),
            (false, false) => {
                let props = match self.rng.below(4) {
                    0 => json!({"baseUnit":self.rng.between(500, 2000)}),
                    1 => json!({"textColor":self.rng.color()}),
                    2 => json!({"baseLine":self.rng.below(100)}),
                    _ => json!({"font":"HYhwpEQ"}),
                };
                request(
                    "equation.setProperties",
                    json!({"target":target,"props":props}),
                    Nothing,
                )
            }
        })
    }
    fn field_edit(&mut self) -> Option<Request> {
        let fields = all(&mut self.exec, "field.list", "fields", json!({})).ok()?;
        if fields.is_empty() {
            return None;
        }
        let i = self.rng.below(fields.len());
        let f = &fields[i];
        // `occurrence` counts the fields of the paragraph that the selectors match.
        let same = |g: &&Value| g["nodeId"] == f["nodeId"];
        let occurrence = fields[..i].iter().filter(same).count();
        let p = json!({"target":f["nodeId"],"text":self.rng.words(),"occurrence":occurrence});
        let promise = promise(f["setTextSupported"] == true, true);
        Some(request("field.setText", p, promise))
    }
    fn form_fill(&mut self) -> Option<Request> {
        let mut values = Map::new();
        for _ in 0..self.rng.between(1, 3) {
            let n = self.node("cell")?;
            let text: Vec<&str> = n["paragraphs"]
                .as_array()?
                .iter()
                .map(|p| p["text"].as_str().unwrap())
                .collect();
            let text = text.join("\n");
            if !text.is_empty() && !text.contains(['\n', '\t']) {
                values.insert(text, json!(self.rng.words()));
            }
        }
        let p = json!({"values":values,"strict":self.rng.chance(30)});
        Some(request("form.fill", p, Named))
    }
    fn replace_all(&mut self) -> Option<Request> {
        let n = self.node("paragraph")?;
        let text: Vec<char> = n["text"].as_str()?.chars().collect();
        if text.is_empty() {
            return None;
        }
        let start = self.rng.below(text.len());
        let end = self.rng.between(start + 1, text.len().min(start + 4));
        let find: String = text[start..end].iter().collect();
        let replacement = if self.rng.chance(20) {
            String::new()
        } else {
            self.rng.words()
        };
        let mut p = json!({"find":find,"text":replacement,"maxMatches":10000});
        if self.rng.chance(40) {
            p["scope"] = json!(id(self.rng.pick(&self.nodes)));
        }
        Some(request("text.replaceAll", p, Nothing))
    }
    fn section_edit(&mut self) -> Option<Request> {
        let sections = self.nodes.iter().filter(|n| n["kind"] == "section").count();
        let index = self.rng.below(sections);
        Some(match self.rng.below(5) {
            0 => {
                let p = json!({"sectionIndex":index,"margins":{"left":self.rng.between(1000, 9000),"top":self.rng.between(1000, 9000)}});
                request("section.setPage", p, Nothing)
            }
            1 => {
                let p = json!({"sectionIndex":index,"landscape":self.rng.pick(&["NARROWLY", "WIDELY"])});
                request("section.setPage", p, Nothing)
            }
            2 => {
                let p = json!({"sectionIndex":index,"page":self.rng.below(20),"pageStartsOn":self.rng.pick(&["BOTH", "EVEN", "ODD"])});
                request("section.setPageNumbering", p, Nothing)
            }
            3 => {
                let p = json!({"sectionIndex":index,"hideFirstHeader":self.rng.chance(50),"border":self.rng.pick(&["SHOW_ALL", "HIDE_FIRST"])});
                request("section.setVisibility", p, Nothing)
            }
            _ => {
                let p = json!({"kind":self.rng.pick(&["header", "footer"]),"paragraphIndex":self.rng.below(2),"text":self.rng.words()});
                request("header.setText", p, Nothing)
            }
        })
    }
    /// Two to five steps; later ones may name what an earlier one creates.
    fn batch(&mut self) -> Option<Request> {
        let mut steps: Vec<Request> = Vec::new();
        for _ in 0..self.rng.between(2, 5) {
            let Some(mut step) = self.edit() else {
                continue;
            };
            let made: Vec<(usize, &Request)> = steps
                .iter()
                .enumerate()
                .filter(|(_, s)| s.command.ends_with(".insert"))
                .collect();
            if !made.is_empty() && self.rng.chance(60) {
                let (i, from) = *self.rng.pick(&made);
                if let Some(next) = self.follow_up(i, from.command.clone(), from.params.clone()) {
                    step = next;
                }
            }
            steps.push(step);
        }
        if steps.is_empty() {
            return None;
        }
        let promise = steps
            .iter()
            .map(|s| match s.command.as_str() {
                c if NOT_ADVERTISED.contains(&c) => Nothing,
                // An advertised step may meet what an earlier one did.
                _ if s.promise[0] == Applies => Named,
                _ => s.promise[0],
            })
            .collect();
        let steps: Vec<Value> = steps
            .into_iter()
            .map(|s| json!({"command":s.command,"params":s.params}))
            .collect();
        Some(Request {
            command: "command.batch".into(),
            params: json!({"steps":steps}),
            promise,
        })
    }
    fn follow_up(&mut self, i: usize, command: String, made: Value) -> Option<Request> {
        let name = |selector: String| format!("$steps[{i}].{selector}");
        if command == "table.insert" && self.rng.chance(80) {
            let (rows, cols) = (
                made["rows"].as_u64()? as usize,
                made["columns"].as_u64()? as usize,
            );
            let (r, c) = (self.rng.below(rows), self.rng.below(cols));
            let cell = name(format!("cell[{r}][{c}]"));
            let para = name(format!("cell[{r}][{c}].paragraph[0]"));
            let table = name("table".into());
            return Some(match self.rng.below(11) {
                0 => request(
                    "cell.setText",
                    json!({"target":cell,"text":self.rng.words()}),
                    Named,
                ),
                1 => request(
                    "cell.setFormat",
                    json!({"target":cell,"background":self.rng.color(),"createResources":true}),
                    Named,
                ),
                2 => request(
                    "cell.setSize",
                    json!({"target":cell,"width":self.rng.between(2000, 9000)}),
                    Named,
                ),
                3 => request(
                    "cell.merge",
                    json!({"target":table,"row":0,"col":0,"rowSpan":rows.min(2),"colSpan":cols.min(2),"content":"append"}),
                    Named,
                ),
                4 => request(
                    "cell.split",
                    json!({"target":name("cell[0][0]".into())}),
                    Named,
                ),
                5 => request(
                    "table.insertRow",
                    json!({"target":table,"index":self.rng.between(0, rows)}),
                    Named,
                ),
                6 => request(
                    "table.insertColumn",
                    json!({"target":table,"index":self.rng.between(0, cols)}),
                    Named,
                ),
                7 => {
                    let props = self.char_props();
                    request("text.format", json!({"target":para,"props":props}), Named)
                }
                8 => request(
                    "paragraph.insert",
                    json!({"target":para,"position":"after","text":self.rng.words()}),
                    Named,
                ),
                9 => self.object_insert("image.insert", &made, &cell, "into"),
                _ => self.object_insert("equation.insert", &made, &para, "after"),
            });
        }
        let target = name(match command.as_str() {
            "paragraph.insert" => "paragraph[0]".into(),
            _ => "carrier".into(),
        });
        Some(match self.rng.below(6) {
            0 => request(
                "paragraph.format",
                json!({"target":target,"alignment":"center","indent":500}),
                Named,
            ),
            1 => request(
                "paragraph.insert",
                json!({"target":target,"position":"before","text":self.rng.words()}),
                Named,
            ),
            2 => request("paragraph.delete", json!({"target":target}), Named),
            3 if command == "equation.insert" => request(
                "equation.setScript",
                json!({"target":name("equation".into()),"script":self.script()}),
                Named,
            ),
            3 if command == "image.insert" => request(
                "image.fit",
                json!({"target":name("picture".into()),"mode":"cover"}),
                Named,
            ),
            4 => self.object_insert("equation.insert", &made, &target, "after"),
            _ => {
                let props = self.char_props();
                request("text.format", json!({"target":target,"props":props}), Named)
            }
        })
    }

    // ---------------------------------------------------------------- checks

    /// Name the target by position and shape, for a readable failure.
    fn describe(&self, q: &Request) -> String {
        let mut out = format!("{} {}", q.command, q.params);
        for (i, n) in self.nodes.iter().enumerate() {
            if out.contains(id(n)) {
                let what = format!(
                    "\n    {} = node {i}: {} {} {}",
                    id(n),
                    n["kind"],
                    n["cell"],
                    n["text"]
                );
                out += &what;
            }
        }
        out
    }
    fn try_edit(&mut self, q: Request) -> Check {
        self.last = self.describe(&q);
        let dry = self.rng.chance(40).then(|| {
            self.exec
                .call(&q.command, q.params.clone(), Some(self.version), true)
        });
        if dry.is_some() && self.exec.current_revision() != Some(self.version) {
            return Err("dryRun changed the revision".into());
        }
        let r = self
            .exec
            .call(&q.command, q.params.clone(), Some(self.version), false);
        if let Some(d) = dry {
            let class = |r: &ResponseEnvelope| match &r.result {
                Some(v) => v["outcome"].to_string(),
                None => why(r),
            };
            if class(&d) != class(&r) {
                return Err(format!(
                    "dryRun says {}, apply says {}",
                    class(&d),
                    class(&r)
                ));
            }
        }
        let outcome = match &r.result {
            Some(v) => v["outcome"].as_str().unwrap().to_string(),
            None => why(&r),
        };
        // A refused batch is the refusal of one of its steps.
        let batch = q.command == "command.batch";
        let detail = r.diagnostics.first().and_then(|d| d.detail.as_ref());
        let step = detail.and_then(|d| d["failedStep"].as_u64()).unwrap_or(0) as usize;
        let command = match &q.params["steps"][step]["command"] {
            Value::String(step) if batch && !r.ok => step.clone(),
            _ => q.command.clone(),
        };
        let promise = q.promise[step];
        let kind = match (batch, promise) {
            (true, _) => "batch: ",
            (_, Nothing) => "",
            _ => "advertised ",
        };
        *self
            .stats
            .entry(format!("{kind}{command} -> {outcome}"))
            .or_default() += 1;
        if !r.ok {
            let cdata = moved_onto_cdata(&q, &r);
            for bad in ["VERIFY_FAILED", "STATE_INVARIANT_ERROR", "PACKAGE_REJECTED"] {
                if outcome.starts_with(bad) && !cdata {
                    return Err(format!("{outcome}: {:?}", r.diagnostics[0]));
                }
            }
            if self.exec.current_revision() != Some(self.version) || self.export()? != self.bytes {
                return Err("a refusal changed the document".into());
            }
            let expected = cdata
                || promise == Nothing
                || expected_refusal(&command, promise, &outcome)
                || batch && expected_after_a_step(&command, &outcome);
            if !expected {
                return Err(format!(
                    "advertised but refused, {command} {outcome}: {:?}",
                    r.diagnostics[0]
                ));
            }
            return Ok(());
        }
        if outcome == "noop" {
            if self.exec.current_revision() != Some(self.version) || self.export()? != self.bytes {
                return Err("a no-op changed the document".into());
            }
            return Ok(());
        }
        self.version += 1;
        self.applied += 1;
        if self.exec.current_revision() != Some(self.version) {
            return Err("an applied edit did not raise the revision by one".into());
        }
        self.check_state()
    }
    /// The live session and a fresh reading of its export must agree.
    fn check_state(&mut self) -> Check {
        self.bytes = self.export()?;
        self.refresh()?;
        all(&mut self.exec, "table.get", "items", json!({}))?;
        let path = self.root.join("again.hwpx");
        fs::write(&path, &self.bytes).unwrap();
        let mut again = open(&self.root, &path)?;
        let new: Vec<String> = errors(&mut again)?
            .into_iter()
            .filter(|e| !self.known_errors.contains(e))
            .collect();
        if !new.is_empty() {
            return Err(format!("new validation errors: {new:?}"));
        }
        let (live, fresh) = (anonymous(&self.nodes), anonymous(&nodes(&mut again)?));
        if live.len() != fresh.len() {
            return Err(format!(
                "{} live nodes, {} after reopening",
                live.len(),
                fresh.len()
            ));
        }
        for (i, (a, b)) in live.iter().zip(&fresh).enumerate() {
            if a != b {
                return Err(format!(
                    "node {i} differs after reopening\n    live  {a}\n    fresh {b}"
                ));
            }
        }
        Ok(())
    }
    fn history(&mut self, command: &str) -> Check<bool> {
        let r = self
            .exec
            .call(command, json!({}), Some(self.version), false);
        if !r.ok {
            return if why(&r).starts_with("HISTORY_EMPTY") {
                Ok(false)
            } else {
                Err(format!("{command}: {:?}", r.diagnostics[0]))
            };
        }
        self.version += 1;
        Ok(true)
    }
    /// Undo to the first state, Redo to the last one.
    fn there_and_back(&mut self) -> Check {
        self.last = "undo everything, redo everything".into();
        let ids = |w: &Self| -> Vec<String> { w.nodes.iter().map(|n| id(n).to_owned()).collect() };
        let last_ids = ids(self);
        let mut undone = 0;
        while self.history("history.undo")? {
            undone += 1;
        }
        if self.export()? != self.source {
            return Err("Undo does not return the source bytes".into());
        }
        self.refresh()?;
        for _ in 0..undone {
            self.history("history.redo")?;
        }
        if self.export()? != self.bytes {
            return Err("Redo does not return the edited bytes".into());
        }
        self.refresh()?;
        if ids(self) != last_ids {
            return Err("Redo does not return the same nodeIds".into());
        }
        Ok(())
    }
    /// Save, close and reopen as a project, and go on from there.
    fn reopen_project(&mut self) -> Check {
        self.last = "project.save and reopen".into();
        let path = self.root.join("work.hwpwork");
        let _ = fs::remove_file(&path);
        read(&mut self.exec, "project.save", json!({"path":path}))?;
        read(&mut self.exec, "document.close", json!({}))?;
        self.exec = open(&self.root, &path)?;
        self.version = self.exec.current_revision().unwrap();
        let before = std::mem::take(&mut self.nodes);
        self.refresh()?;
        if self.nodes != before {
            return Err("a reopened project has other nodes".into());
        }
        if self.export()? != self.bytes {
            return Err("a reopened project exports other bytes".into());
        }
        self.source = self.bytes.clone();
        Ok(())
    }
    fn run(&mut self, steps: usize) -> Check {
        for i in 0..steps {
            let next = match self.rng.below(100) {
                0..=74 => self.edit(),
                75..=94 => self.batch(),
                _ => {
                    self.last = "undo or redo".into();
                    let command = *self
                        .rng
                        .pick(&["history.undo", "history.undo", "history.redo"]);
                    if self.history(command)? {
                        self.check_state()?;
                    }
                    None
                }
            };
            if let Some(q) = next {
                self.try_edit(q)?;
            }
            if i + 1 == steps * 2 / 3 {
                self.there_and_back()?;
                self.reopen_project()?;
            }
        }
        self.there_and_back()
    }
}

// ----------------------------------------------------------- made-up documents

/// XML of one random but well-formed document in the shapes Hancom writes:
/// runs of several character shapes, tabs, fields, notes, a header, and tables
/// with merged cells, own margins, header rows and heights that do not add up.
struct Writer<'a> {
    rng: &'a mut Rng,
    next_id: u32,
}
impl Writer<'_> {
    fn id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }
    fn text(&mut self) -> String {
        let text = self.rng.words();
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
    fn inline(&mut self, plain: bool) -> String {
        match self.rng.below(if plain { 7 } else { 12 }) {
            0..=3 => format!("<hp:t>{}</hp:t>", self.text()),
            4 => "<hp:t/>".into(),
            5 => {
                let (a, b) = (self.text(), self.text());
                format!(r#"<hp:t>{a}<hp:tab width="4000" leader="0" type="1"/>{b}</hp:t>"#)
            }
            6 => format!("<hp:t>{}<hp:lineBreak/></hp:t>", self.text()),
            7 => format!("<hp:t>{}<hp:nbSpace/>{}</hp:t>", self.text(), self.text()),
            8 => format!(r#"<hp:ctrl><hp:bookmark name="b{}"/></hp:ctrl>"#, self.id()),
            9 | 10 => {
                let (id, text) = (self.id(), self.text());
                let value = *self.rng.pick(&["", "<hp:t/>", "<hp:t>값</hp:t>"]);
                format!(
                    r#"<hp:t>{text}</hp:t><hp:ctrl><hp:fieldBegin id="{id}" type="CLICK_HERE" name="f{id}" editable="1" dirty="0" zorder="-1" fieldid="{id}" metaTag=""><hp:parameters cnt="1" name=""><hp:stringParam name="Command">안내</hp:stringParam></hp:parameters></hp:fieldBegin></hp:ctrl>{value}<hp:ctrl><hp:fieldEnd beginIDRef="{id}" fieldid="{id}"/></hp:ctrl>"#
                )
            }
            _ => {
                let (id, note) = (self.id(), self.paragraph(true));
                format!(
                    r#"<hp:ctrl><hp:footNote number="1" suffixChar="41" instId="{id}">{}</hp:footNote></hp:ctrl>"#,
                    sub_list("TOP", &note)
                )
            }
        }
    }
    fn paragraph(&mut self, plain: bool) -> String {
        let runs: String = (0..self.rng.below(4))
            .map(|_| {
                let shape = self.rng.below(4);
                let inner: String = (0..self.rng.below(3)).map(|_| self.inline(plain)).collect();
                format!(r#"<hp:run charPrIDRef="{shape}">{inner}</hp:run>"#)
            })
            .collect();
        self.wrap(&runs)
    }
    fn wrap(&mut self, runs: &str) -> String {
        let runs = if runs.is_empty() {
            r#"<hp:run charPrIDRef="0"/>"#
        } else {
            runs
        };
        let cache = if self.rng.chance(60) {
            r#"<hp:linesegarray><hp:lineseg textpos="0" vertpos="0" vertsize="1000" textheight="1000" baseline="850" spacing="600" horzpos="0" horzsize="42520" flags="393216"/></hp:linesegarray>"#
        } else {
            ""
        };
        format!(
            r#"<hp:p id="{}" paraPrIDRef="{}" styleIDRef="{}" pageBreak="{}" columnBreak="0" merged="0">{runs}{cache}</hp:p>"#,
            self.id(),
            self.rng.below(3),
            self.rng.below(2),
            u8::from(self.rng.chance(10)),
        )
    }
    fn table(&mut self) -> String {
        let (rows, cols) = (self.rng.between(1, 6), self.rng.between(1, 5));
        let widths: Vec<usize> = (0..cols).map(|_| self.rng.between(2000, 9000)).collect();
        let heights: Vec<usize> = (0..rows).map(|_| self.rng.between(600, 3000)).collect();
        let merging = self.rng.chance(60);
        let header = usize::from(self.rng.chance(40));
        let mut taken = vec![false; rows * cols];
        let mut body = String::new();
        for r in 0..rows {
            body += "<hp:tr>";
            for c in 0..cols {
                if taken[r * cols + c] {
                    continue;
                }
                let (mut rs, mut cs) = (1, 1);
                if merging && self.rng.chance(35) {
                    rs = self.rng.between(1, (rows - r).min(3));
                    cs = self.rng.between(1, (cols - c).min(3));
                    if (c..c + cs).any(|x| taken[r * cols + x]) {
                        cs = 1;
                    }
                }
                for y in r..r + rs {
                    taken[y * cols + c..y * cols + c + cs].fill(true);
                }
                let (width, mut height): (usize, usize) = (
                    widths[c..c + cs].iter().sum(),
                    heights[r..r + rs].iter().sum(),
                );
                // Hancom keeps the height of the first row on some merged cells.
                if rs > 1 && self.rng.chance(10) {
                    height = heights[r];
                }
                let paragraphs: String = (0..if self.rng.chance(75) {
                    1
                } else {
                    self.rng.between(2, 3)
                })
                    .map(|_| {
                        if self.rng.chance(30) {
                            self.wrap("")
                        } else {
                            let plain = self.rng.chance(85);
                            self.paragraph(plain)
                        }
                    })
                    .collect();
                // An omitted flag means 0.
                let margin = *self.rng.pick(&[
                    r#" hasMargin="0""#,
                    r#" hasMargin="0""#,
                    r#" hasMargin="1""#,
                    "",
                ]);
                let name = if self.rng.chance(5) { "이름" } else { "" };
                body += &format!(
                    r#"<hp:tc name="{name}" header="{}"{margin} protect="0" editable="0" dirty="0" borderFillIDRef="{}">{}<hp:cellAddr colAddr="{c}" rowAddr="{r}"/><hp:cellSpan colSpan="{cs}" rowSpan="{rs}"/><hp:cellSz width="{width}" height="{height}"/><hp:cellMargin left="510" right="510" top="141" bottom="141"/></hp:tc>"#,
                    u8::from(r < header),
                    self.rng.between(1, 3),
                    sub_list(self.rng.pick::<&str>(&["TOP", "CENTER"]), &paragraphs),
                );
            }
            body += "</hp:tr>";
        }
        let mut height: usize = heights.iter().sum();
        if self.rng.chance(20) {
            height = height * self.rng.between(5, 15) / 10;
        }
        let id = self.id();
        let width: usize = widths.iter().sum();
        format!(
            r#"<hp:tbl id="{id}" zOrder="0" numberingType="TABLE" textWrap="TOP_AND_BOTTOM" textFlow="BOTH_SIDES" lock="0" dropcapstyle="None" pageBreak="CELL" repeatHeader="{header}" rowCnt="{rows}" colCnt="{cols}" cellSpacing="0" borderFillIDRef="2" noAdjust="0"><hp:sz width="{width}" widthRelTo="ABSOLUTE" height="{height}" heightRelTo="ABSOLUTE" protect="0"/><hp:pos treatAsChar="1" affectLSpacing="0" flowWithText="1" allowOverlap="0" holdAnchorAndSO="0" vertRelTo="PARA" horzRelTo="PARA" vertAlign="TOP" horzAlign="LEFT" vertOffset="0" horzOffset="0"/><hp:outMargin left="0" right="0" top="0" bottom="0"/><hp:inMargin left="510" right="510" top="141" bottom="141"/>{body}</hp:tbl>"#
        )
    }
    fn body(&mut self) -> String {
        let head = self.paragraph(true);
        let mut out = self.wrap(&format!(
            r#"<hp:run charPrIDRef="0"><hp:ctrl><hp:header id="1" applyPageType="BOTH">{}</hp:header></hp:ctrl><hp:t/></hp:run>"#,
            sub_list("TOP", &head)
        ));
        for _ in 0..self.rng.between(4, 9) {
            out += &if self.rng.chance(40) {
                let table = self.table();
                let shape = self.rng.below(4);
                let after = if self.rng.chance(30) {
                    self.inline(true)
                } else {
                    "<hp:t/>".into()
                };
                self.wrap(&format!(
                    r#"<hp:run charPrIDRef="{shape}">{table}{after}</hp:run>"#
                ))
            } else {
                self.paragraph(false)
            };
        }
        out
    }
}
fn sub_list(align: &str, paragraphs: &str) -> String {
    format!(
        r#"<hp:subList id="" textDirection="HORIZONTAL" lineWrap="BREAK" vertAlign="{align}" linkListIDRef="0" linkListNextIDRef="0" textWidth="0" textHeight="0" hasTextRef="0" hasNumRef="0">{paragraphs}</hp:subList>"#
    )
}
/// The created header with four character shapes, three paragraph shapes, two
/// styles, two fonts and a filled border.
fn header_with_choices(xml: String) -> String {
    let element = |name: &str| {
        let from = xml.rfind(&format!("<hh:{name} ")).unwrap();
        let end = format!("</hh:{name}>");
        let to = xml[from..]
            .find(&end)
            .map_or_else(|| xml[from..].find("/>").unwrap() + 2, |at| at + end.len());
        xml[from..from + to].to_string()
    };
    let (char_pr, para_pr, style, fill) = (
        element("charPr"),
        element("paraPr"),
        element("style"),
        element("borderFill"),
    );
    let copy = |of: &str, id: usize, old: &str, new: &str| {
        let next = of.replacen(r#"id=""#, r#"ID=""#, 1);
        let from = next.find(r#"ID=""#).unwrap();
        let to = from + 4 + next[from + 4..].find('"').unwrap() + 1;
        let next = format!(r#"{}id="{id}"{}"#, &next[..from], &next[to..]);
        assert!(next.contains(old), "{old}");
        next.replacen(old, new, 1)
    };
    let more = |xml: String, of: &str, copies: &[String]| {
        xml.replacen(of, &format!("{of}{}", copies.concat()), 1)
    };
    let mut out = more(
        xml.clone(),
        &char_pr,
        &[
            copy(&char_pr, 1, "<hh:underline", "<hh:bold/><hh:underline"),
            copy(
                &char_pr,
                2,
                r##"textColor="#000000""##,
                r##"textColor="#FF0000""##,
            ),
            copy(&char_pr, 3, r#"height="1000""#, r#"height="1600""#),
        ],
    );
    out = more(
        out,
        &para_pr,
        &[
            copy(
                &para_pr,
                1,
                r#"pageBreakBefore="0""#,
                r#"pageBreakBefore="1""#,
            ),
            copy(&para_pr, 2, "JUSTIFY", "CENTER"),
        ],
    );
    out = more(out, &style, &[copy(&style, 1, "바탕글", "본문")]);
    let brush = r##"<hc:fillBrush><hc:winBrush faceColor="#D9D9D9" hatchColor="#999999" alpha="0"/></hc:fillBrush></hh:borderFill>"##;
    out = more(out, &fill, &[copy(&fill, 3, "</hh:borderFill>", brush)]);
    out.replace(
        r#"<hh:charProperties itemCnt="1""#,
        r#"<hh:charProperties itemCnt="4""#,
    )
    .replace(
        r#"<hh:paraProperties itemCnt="1""#,
        r#"<hh:paraProperties itemCnt="3""#,
    )
    .replace(r#"<hh:styles itemCnt="1""#, r#"<hh:styles itemCnt="2""#)
    .replace(
        r#"<hh:borderFills itemCnt="2""#,
        r#"<hh:borderFills itemCnt="3""#,
    )
    .replace(r#"fontCnt="1""#, r#"fontCnt="2""#)
    .replace(
        "</hh:fontface>",
        r#"<hh:font id="1" face="함초롬돋움" type="TTF" isEmbedded="0"/></hh:fontface>"#,
    )
}
/// A made-up document; pictures and equations are added by the engine.
fn synthetic(seed: u64) -> Check<Vec<u8>> {
    let mut rng = Rng(seed ^ 0xD0C5);
    let spec = hae_package::create::DocumentSpec {
        title: None,
        paragraphs: vec!["첫 문단".into()],
    };
    let base = hae_package::create::create_hwpx(&spec, &Limits::default()).unwrap();
    let doc = hae_model::Document::open(base, &Limits::default()).unwrap();
    let mut state = doc.state.clone();
    let mut change = |name: &str, f: &mut dyn FnMut(String) -> String| {
        let old = String::from_utf8(state.get(name).unwrap().to_vec()).unwrap();
        state.set(name, f(old).into_bytes().into());
    };
    change(&doc.info.sections[0], &mut |xml| {
        let next_id = 100;
        let body = Writer {
            rng: &mut rng,
            next_id,
        }
        .body();
        xml.replace("</hs:sec>", &format!("{body}</hs:sec>"))
    });
    change(doc.info.header.as_ref().unwrap(), &mut header_with_choices);
    let plan = hae_package::zip_plan(&doc.original, &state).unwrap();
    let bytes = hae_zip::write(&doc.original, &plan).unwrap();

    let root = common::temp_dir("hae-random-source-");
    let mut stats = BTreeMap::new();
    let made = (|| {
        let mut w = Walk::open(&root, bytes, seed, &mut stats)?;
        for command in ["image.insert", "equation.insert"].repeat(2) {
            for kind in ["paragraph", "cell"] {
                let Some(n) = w.node_for(kind, command) else {
                    continue;
                };
                if !available(&n, command) {
                    continue;
                }
                let side = if kind == "cell" { "into" } else { "after" };
                let target = id(&n).to_owned();
                let q = w.object_insert(command, &n, &target, side);
                w.try_edit(q)?;
            }
        }
        Ok(w.bytes.clone())
    })();
    let _ = fs::remove_dir_all(&root);
    made
}

// ------------------------------------------------------------------ the runs

/// Every tracked document the engine can edit, smallest first.
fn documents() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for dir in [
        "editing",
        "paragraph",
        "tables",
        "control-editing",
        "corpus",
    ] {
        for e in fs::read_dir(common::fixture("tests/fixtures").join(dir)).unwrap() {
            let e = e.unwrap();
            if e.path().extension().is_some_and(|x| x == "hwpx") {
                let name = e.file_name().to_string_lossy().into_owned();
                out.push((
                    e.metadata().unwrap().len(),
                    format!("{dir}/{name}"),
                    e.path(),
                ));
            }
        }
    }
    // This sample refers to a style it lacks, so nothing of it can be exported.
    out.retain(|(_, name, _)| !name.ends_with("anchor_char_height.hwpx"));
    out.sort();
    out.into_iter()
        .map(|(_, name, path)| (name, path))
        .collect()
}

fn walk(
    name: &str,
    source: &[u8],
    seed: u64,
    steps: usize,
    stats: &mut BTreeMap<String, u64>,
) -> Check {
    let root = common::temp_dir("hae-random-");
    let mut before = Vec::new();
    let mut last = String::new();
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut w = Walk::open(&root, source.to_vec(), seed, stats)?;
        let out = catch_unwind(AssertUnwindSafe(|| w.run(steps)));
        before = std::mem::take(&mut w.bytes);
        last = std::mem::take(&mut w.last);
        out.unwrap_or_else(|_| Err("panic".into()))
    }))
    .unwrap_or_else(|_| Err("panic while opening".into()));
    let _ = fs::remove_dir_all(&root);
    result.map_err(|e| {
        if let Ok(dir) = std::env::var("HAE_RANDOM_DUMP") {
            let file = format!("{}-{seed}.hwpx", name.replace(['/', '.'], "_"));
            fs::write(Path::new(&dir).join(file), &before).unwrap();
        }
        format!("== {name} seed {seed}: {e}\n  {last}")
    })
}

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

/// Made-up documents per seed, next to the tracked ones.
const MADE_UP: u64 = 5;

#[test]
fn random_editing_sessions_keep_every_promise() {
    let started = Instant::now();
    let seeds = number("HAE_RANDOM_SEEDS");
    let first = number("HAE_RANDOM_FIRST").unwrap_or(0);
    let only = std::env::var("HAE_RANDOM_DOC").unwrap_or_default();
    let limit = number("HAE_RANDOM_SECONDS").map(Duration::from_secs);
    let documents = documents();
    assert!(documents.len() > 30);
    let mut jobs = Vec::new();
    for seed in first..first + seeds.unwrap_or(1) {
        let made = (0..MADE_UP).map(|i| (format!("made-up-{}", seed * MADE_UP + i), None));
        jobs.extend(made.map(|(name, path)| (name, path, seed)));
        for (i, (name, path)) in documents.iter().enumerate() {
            // The reference reports take seconds per request.
            let large = path.metadata().unwrap().len() > 100_000;
            let chosen = match seeds {
                Some(_) => !large || seed % 5 == 0,
                None => !large && i % 4 == 0,
            };
            if chosen {
                jobs.push((name.clone(), Some(path), seed));
            }
        }
    }
    jobs.retain(|(name, ..)| name.contains(&only));

    let next = AtomicUsize::new(0);
    let done = Mutex::new((0, BTreeMap::<String, u64>::new(), Vec::new()));
    let work = || loop {
        let Some((name, path, seed)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) else {
            break;
        };
        if limit.is_some_and(|l| started.elapsed() > l) {
            break;
        }
        let mut stats = BTreeMap::new();
        let source = match path {
            Some(path) => Ok(fs::read(path).unwrap()),
            None => synthetic(name["made-up-".len()..].parse().unwrap()),
        };
        let result = match source {
            Ok(source) => {
                let steps = match seeds {
                    _ if source.len() > 100_000 => 4,
                    Some(_) => 24,
                    None => 12,
                };
                walk(name, &source, *seed, steps, &mut stats)
            }
            Err(e) => Err(format!("== making {name}: {e}")),
        };
        let mut done = done.lock().unwrap();
        done.0 += 1;
        for (what, count) in stats {
            *done.1.entry(what).or_default() += count;
        }
        done.2.extend(result.err());
    };
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(work);
        }
    });
    let (walks, stats, failures) = done.into_inner().unwrap();
    if std::env::var_os("HAE_RANDOM_STATS").is_some() {
        for (what, count) in &stats {
            println!("{count:6} {what}");
        }
        println!("{walks} walks in {:?}", started.elapsed());
    }
    assert!(
        failures.is_empty(),
        "{} of {walks} walks failed\n{}",
        failures.len(),
        failures.join("\n")
    );
}
