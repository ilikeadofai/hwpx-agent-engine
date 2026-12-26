//! Malformed and hostile input: damaged packages, damaged XML inside sound
//! packages, and arbitrary JSON for every command. The engine must answer with
//! a diagnostic; it must not panic, hang or keep a half-made change.
//!
//! The committed run is small. `HAE_RANDOM_SEEDS=500` runs more seeds,
//! `HAE_RANDOM_FIRST` moves the first one, `HAE_RANDOM_SECONDS` stops early.
mod common;

use common::rng::Rng;
use hae_diag::Limits;
use hae_exec::{registry::command_list, SessionExecutor};
use serde_json::{json, Map, Value};
use std::{
    fs,
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Far above what any single request here needs, even in a debug build on a
/// busy machine; a request that is not bounded goes past it.
const LIMIT: Duration = Duration::from_secs(20);

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}
/// Run `check` for every seed; report every seed that fails.
fn for_seeds(default: u64, mut check: impl FnMut(u64) -> Result<(), String>) {
    let started = Instant::now();
    let first = number("HAE_RANDOM_FIRST").unwrap_or(0);
    let mut failures = Vec::new();
    for seed in first..first + number("HAE_RANDOM_SEEDS").unwrap_or(default) {
        if number("HAE_RANDOM_SECONDS").is_some_and(|s| started.elapsed().as_secs() > s) {
            println!("stopped before seed {seed}");
            break;
        }
        let r = catch_unwind(AssertUnwindSafe(|| check(seed))).unwrap_or(Err("panic".into()));
        failures.extend(r.err().map(|e| format!("seed {seed}: {e}")));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

struct Session {
    exec: SessionExecutor,
    root: PathBuf,
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl Session {
    fn new() -> Self {
        let root = common::temp_dir("hae-hostile-");
        let exec = SessionExecutor::new(&root, &root, Limits::default()).unwrap();
        Self { exec, root }
    }
    /// One request: it must come back in time, and a refusal must say why and
    /// leave the revision alone.
    fn send(&mut self, command: &str, params: Value) -> Result<Option<Value>, String> {
        let version = self.exec.current_revision();
        let writes = command_list()
            .iter()
            .any(|d| d.name == command && d.requires_expected_version);
        let expected = version.filter(|_| writes);
        let short = |v: &Value| v.to_string().chars().take(1500).collect::<String>();
        let started = Instant::now();
        let call = AssertUnwindSafe(|| self.exec.call(command, params.clone(), expected, false));
        let r = catch_unwind(call).map_err(|_| format!("{command} panics: {}", short(&params)))?;
        if started.elapsed() > LIMIT {
            return Err(format!(
                "{command} took {:?}: {}",
                started.elapsed(),
                short(&params)
            ));
        }
        if r.ok {
            return Ok(r.result);
        }
        let d = &r.diagnostics[0];
        let code = serde_json::to_value(d.code).unwrap();
        // An edit that gets this far was accepted by the editor and is wrong.
        if code == "STATE_INVARIANT_ERROR" || code == "VERIFY_FAILED" && writes {
            return Err(format!("{command}: {d:?}: {}", short(&params)));
        }
        if d.message.is_empty() || self.exec.current_revision() != version {
            return Err(format!("{command}: bad refusal {d:?}"));
        }
        Ok(None)
    }
    fn open(&mut self, bytes: &[u8]) -> Result<bool, String> {
        let path = self.root.join("input.hwpx");
        fs::write(&path, bytes).unwrap();
        Ok(self.send("document.open", json!({"path":path}))?.is_some())
    }
    /// Everything a client reads first, then the edits offered on some nodes.
    fn explore(&mut self, rng: &mut Rng) -> Result<(), String> {
        for command in [
            "document.inspect",
            "document.stats",
            "document.validate",
            "section.list",
            "section.getPage",
            "note.list",
            "field.list",
            "link.list",
            "bookmark.list",
            "memo.list",
            "trackchange.list",
            "style.list",
            "table.get",
            "picture.list",
            "equation.list",
        ] {
            self.send(command, json!({}))?;
        }
        let path = self.root.join(format!("{}.html", rng.next()));
        self.send("document.exportText", json!({"path":path,"format":"html"}))?;
        let Some(found) = self.send("element.query", json!({"includeText":true}))? else {
            return Ok(());
        };
        let nodes = found["matches"].as_array().unwrap().clone();
        let mut offers: Vec<(String, String)> = Vec::new();
        for n in &nodes {
            for (command, edit) in n["edits"].as_object().unwrap() {
                if edit["available"] == true {
                    offers.push((command.clone(), n["nodeId"].as_str().unwrap().into()));
                }
            }
        }
        for _ in 0..8.min(offers.len()) {
            let (command, target) = rng.pick(&offers).clone();
            self.send(&command, simple(&command, &target))?;
        }
        let path = self.root.join(format!("{}.hwpx", rng.next()));
        self.send("document.export", json!({"path":path}))?;
        Ok(())
    }
}
/// The shortest useful parameters of each advertised command.
fn simple(command: &str, target: &str) -> Value {
    let mut p = json!({"target":target});
    let more = match command {
        "text.replace" => json!({"range":{"start":0,"end":0},"text":"글"}),
        "paragraph.format" => json!({"alignment":"center","indent":700}),
        "paragraph.insert" => json!({"position":"after","text":"글"}),
        "table.insert" => {
            json!({"position":"after","rows":2,"columns":2,"width":9000,"rowHeight":900})
        }
        "equation.insert" => json!({"position":"after","script":"x","width":900,"height":900}),
        "table.setColumnWidths" => json!({"width":3000}),
        "table.setRowHeights" => json!({"height":3000}),
        "table.insertRow" | "table.insertColumn" | "table.deleteRow" | "table.deleteColumn" => {
            json!({"index":0})
        }
        "cell.merge" => json!({"row":0,"col":0,"rowSpan":2,"colSpan":2,"content":"append"}),
        "cell.setFormat" => json!({"verticalAlign":"CENTER"}),
        "cell.setSize" => json!({"width":3000}),
        "cell.setText" => json!({"text":"글"}),
        "equation.setScript" => json!({"script":"x over y"}),
        "equation.setProperties" => json!({"props":{"baseUnit":1200}}),
        _ => json!({}),
    };
    p.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    p
}

fn small_documents() -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for dir in [
        "editing",
        "paragraph",
        "tables",
        "control-editing",
        "corpus",
    ] {
        for e in fs::read_dir(common::fixture("tests/fixtures").join(dir)).unwrap() {
            let path = e.unwrap().path();
            if path.extension().is_some_and(|x| x == "hwpx") {
                let bytes = fs::read(&path).unwrap();
                if bytes.len() < 30_000 {
                    out.push((
                        path.file_name().unwrap().to_string_lossy().into_owned(),
                        bytes,
                    ));
                }
            }
        }
    }
    out.sort();
    out
}
/// `source` with one XML part replaced.
fn repack(source: &[u8], name: &str, xml: Vec<u8>) -> Vec<u8> {
    let archive = hae_zip::Archive::open(source.to_vec(), &Limits::default()).unwrap();
    let mut state = hae_package::PackageState::from_archive(&archive);
    state.set(name, xml.into());
    let plan = hae_package::zip_plan(&archive, &state).unwrap();
    hae_zip::write(&archive, &plan).unwrap()
}
fn part(source: &[u8], name: &str) -> Option<String> {
    let archive = hae_zip::Archive::open(source.to_vec(), &Limits::default()).unwrap();
    let state = hae_package::PackageState::from_archive(&archive);
    Some(String::from_utf8(state.get(name)?.to_vec()).unwrap())
}

/// Break the XML in ways a parser may accept: values, ids, order, repetition.
fn damage(rng: &mut Rng, xml: &str) -> String {
    let mut out = xml.to_string();
    for _ in 0..rng.between(1, 3) {
        let quotes: Vec<usize> = out.match_indices("=\"").map(|(i, _)| i + 2).collect();
        let tags: Vec<usize> = out.match_indices('<').map(|(i, _)| i).collect();
        if quotes.is_empty() || tags.len() < 8 {
            return out;
        }
        match rng.below(8) {
            0..=3 => {
                let at = *rng.pick(&quotes);
                let Some(end) = out[at..].find('"') else {
                    continue;
                };
                let value = rng.pick::<&str>(&[
                    "",
                    "0",
                    "-1",
                    "1",
                    "2",
                    "1024",
                    "1025",
                    "65536",
                    "2147483647",
                    "2147483648",
                    "4294967295",
                    "4294967296",
                    "18446744073709551615",
                    "99999999999999999999999",
                    "NaN",
                    "1.5",
                    " 1",
                    "+1",
                    "x",
                    "가",
                    "&#10;",
                ]);
                out.replace_range(at..at + end, value);
            }
            // Drop, repeat or move a run of tags.
            r => {
                let i = rng.below(tags.len() - 1);
                let j = rng.between(i + 1, (i + 40).min(tags.len() - 1));
                let piece = out[tags[i]..tags[j]].to_string();
                match r {
                    4 => out.replace_range(tags[i]..tags[j], ""),
                    5 => out.insert_str(tags[j], &piece.repeat(rng.between(1, 60))),
                    6 => {
                        let to = *rng.pick(&tags);
                        out.insert_str(to, &piece);
                    }
                    _ => out.truncate(tags[j]),
                }
            }
        }
    }
    out
}

#[test]
fn damaged_xml_is_answered_with_a_diagnostic() {
    let documents = small_documents();
    for_seeds(24, |seed| {
        let mut rng = Rng(seed ^ 0xDA3A);
        let (name, source) = rng.pick(&documents).clone();
        let entry = *rng.pick(&[
            "Contents/section0.xml",
            "Contents/section0.xml",
            "Contents/section0.xml",
            "Contents/header.xml",
            "Contents/content.hpf",
        ]);
        // A few samples name their parts differently.
        let Some(xml) = part(&source, entry) else {
            return Ok(());
        };
        let xml = damage(&mut rng, &xml);
        let mut s = Session::new();
        let bytes = repack(&source, entry, xml.into_bytes());
        let result = s
            .open(&bytes)
            .and_then(|open| if open { s.explore(&mut rng) } else { Ok(()) });
        result.map_err(|e| {
            if let Ok(dir) = std::env::var("HAE_RANDOM_DUMP") {
                fs::write(Path::new(&dir).join(format!("hostile-{seed}.hwpx")), &bytes).unwrap();
            }
            format!("{name} {entry}: {e}")
        })
    });
}

#[test]
fn damaged_packages_are_answered_with_a_diagnostic() {
    let documents = small_documents();
    for_seeds(80, |seed| {
        let mut rng = Rng(seed ^ 0x21F0);
        let (name, mut bytes) = rng.pick(&documents).clone();
        match rng.below(4) {
            0 => bytes.truncate(rng.below(bytes.len())),
            1 => {
                let at = rng.below(bytes.len());
                let end = (at + rng.between(1, 400)).min(bytes.len());
                let piece = bytes[at..end].to_vec();
                bytes.splice(at..at, piece);
            }
            // The directory at the end carries offsets, sizes and counts.
            r => {
                let from = if r == 2 {
                    0
                } else {
                    bytes.len().saturating_sub(900)
                };
                for _ in 0..rng.between(1, 6) {
                    let at = rng.between(from, bytes.len() - 1);
                    bytes[at] = *rng.pick(&[0, 1, 0x7F, 0x80, 0xFF]);
                }
            }
        }
        let mut s = Session::new();
        if s.open(&bytes).map_err(|e| format!("{name}: {e}"))? {
            s.explore(&mut rng).map_err(|e| format!("{name}: {e}"))?;
        }
        Ok(())
    });
}

/// A value for `schema`, usually of the right type and often a bad one. The
/// first word is a node that offers the command.
fn arbitrary(rng: &mut Rng, schema: &Value, root: &Value, words: &[String], depth: usize) -> Value {
    if depth > 6 || rng.chance(6) {
        return rng
            .pick(&[
                json!(null),
                json!(true),
                json!(-1),
                json!(1.5),
                json!(u64::MAX),
                json!(""),
                json!([]),
                json!({}),
                json!([[[[]]]]),
                json!({"a":{"b":[null]}}),
                json!("\u{0}\t\n<&\u{FFFE}"),
                json!("가".repeat(3000)),
            ])
            .clone();
    }
    if let Some(name) = schema["$ref"].as_str() {
        let at = name.trim_start_matches('#');
        return arbitrary(
            rng,
            root.pointer(at).unwrap_or(&Value::Null),
            root,
            words,
            depth + 1,
        );
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(options) = schema[key].as_array() {
            let one = rng_pick(rng, options);
            return arbitrary(rng, &one, root, words, depth + 1);
        }
    }
    if let Some(options) = schema["enum"].as_array() {
        return rng_pick(rng, options);
    }
    if !schema["const"].is_null() {
        return schema["const"].clone();
    }
    let kind = match &schema["type"] {
        Value::Array(kinds) => rng_pick(rng, kinds),
        other => other.clone(),
    };
    match kind.as_str().unwrap_or("string") {
        "object" => {
            let mut out = Map::new();
            let required = schema["required"].as_array().cloned().unwrap_or_default();
            for (name, inner) in schema["properties"].as_object().into_iter().flatten() {
                if name == "target" && rng.chance(80) {
                    out.insert(name.clone(), json!(words[0]));
                } else if required.contains(&json!(name)) || rng.chance(45) {
                    out.insert(name.clone(), arbitrary(rng, inner, root, words, depth + 1));
                }
            }
            if schema["properties"].is_null() || rng.chance(2) {
                out.insert(rng.pick(words).clone(), json!(rng.pick(words)));
            }
            Value::Object(out)
        }
        "array" => (0..rng.below(4))
            .map(|_| arbitrary(rng, &schema["items"], root, words, depth + 1))
            .collect(),
        "integer" | "number" => rng
            .pick(&[
                json!(0),
                json!(0),
                json!(1),
                json!(1),
                json!(2),
                json!(3),
                json!(1000),
                json!(1024),
                json!(9000),
                json!(1_000_000),
                json!(i32::MAX),
                json!(u32::MAX),
                json!(u64::MAX),
                json!(-5),
            ])
            .clone(),
        "boolean" => json!(rng.chance(50)),
        "null" => Value::Null,
        _ => json!(rng.pick(words)),
    }
}
fn rng_pick(rng: &mut Rng, items: &[Value]) -> Value {
    rng.pick(items).clone()
}

#[test]
fn arbitrary_parameters_are_answered_with_a_diagnostic() {
    let documents = small_documents();
    let commands = command_list();
    for_seeds(4, |seed| {
        let mut rng = Rng(seed ^ 0xA5B);
        let (name, source) = rng.pick(&documents).clone();
        let mut s = Session::new();
        assert!(s.open(&source)? || name == "anchor_char_height.hwpx");
        let input = s.root.join("input.hwpx");
        for d in &commands {
            // Any earlier request may have closed or replaced the document.
            if s.exec.current_document_id().is_none() {
                s.open(&source)?;
            }
            let mut words: Vec<String> = [
                "",
                "before",
                "after",
                "into",
                "글",
                "a over b",
                "#FF0000",
                "none",
                "0",
                "1",
                "0:0",
                "9:9",
                "center",
                "/",
                "..",
                "$steps[0].table",
                "$steps[0].paragraph[0]",
                "$steps[18446744073709551616].cell[0][0]",
                "text.replace",
                "table.insert",
                "command.batch",
                "header",
                "both",
            ]
            .map(String::from)
            .to_vec();
            words.push(input.to_string_lossy().into());
            words.push(
                s.root
                    .join(format!("{}.hwpx", rng.next()))
                    .to_string_lossy()
                    .into(),
            );
            words.push(
                s.root
                    .join(format!("{}.md", rng.next()))
                    .to_string_lossy()
                    .into(),
            );
            if let Some(found) = s.send("element.query", json!({}))? {
                let nodes = found["matches"].as_array().unwrap();
                let offers = |n: &&Value| n["edits"][d.name]["available"] == true;
                if let Some(n) = nodes.iter().find(offers) {
                    words[0] = n["nodeId"].as_str().unwrap().into();
                }
                for _ in 0..20.min(nodes.len()) {
                    words.push(rng.pick(nodes)["nodeId"].as_str().unwrap().into());
                }
            }
            for _ in 0..6 {
                let params = arbitrary(&mut rng, &d.input_schema, &d.input_schema, &words, 0);
                s.send(d.name, params).map_err(|e| format!("{name}: {e}"))?;
            }
        }
        Ok(())
    });
}

// ------------------------------------------------------- cost that multiplies

fn cell(row: usize, col: usize, rows: usize, cols: usize, inner: &str) -> String {
    format!(
        r#"<hp:tc name="" header="0" hasMargin="0" protect="0" editable="0" dirty="0" borderFillIDRef="1"><hp:subList id="" textDirection="HORIZONTAL" lineWrap="BREAK" vertAlign="TOP" linkListIDRef="0" linkListNextIDRef="0" textWidth="0" textHeight="0" hasTextRef="0" hasNumRef="0"><hp:p id="0" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0">{inner}</hp:run></hp:p></hp:subList><hp:cellAddr colAddr="{col}" rowAddr="{row}"/><hp:cellSpan colSpan="{cols}" rowSpan="{rows}"/><hp:cellSz width="9000" height="1000"/><hp:cellMargin left="0" right="0" top="0" bottom="0"/></hp:tc>"#
    )
}
fn table(rows: usize, cols: usize, body: &str) -> String {
    format!(
        r#"<hp:tbl id="7" rowCnt="{rows}" colCnt="{cols}" cellSpacing="0" borderFillIDRef="1"><hp:sz width="9000" widthRelTo="ABSOLUTE" height="1000" heightRelTo="ABSOLUTE" protect="0"/><hp:inMargin left="0" right="0" top="0" bottom="0"/>{body}</hp:tbl>"#
    )
}
fn paragraph(inner: &str) -> String {
    format!(
        r#"<hp:p id="0" paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0">{inner}</hp:run></hp:p>"#
    )
}
fn document(body: &str) -> Vec<u8> {
    let spec = hae_package::create::DocumentSpec {
        title: None,
        paragraphs: vec!["owner".into()],
    };
    let base = hae_package::create::create_hwpx(&spec, &Limits::default()).unwrap();
    let xml = part(&base, "Contents/section0.xml").unwrap();
    repack(
        &base,
        "Contents/section0.xml",
        xml.replace("</hs:sec>", &format!("{body}</hs:sec>"))
            .into_bytes(),
    )
}

/// Small files that claim a lot: spans, nesting and repetition whose cost must
/// stay near the size of the file, not the product of what it claims. With
/// `HAE_RANDOM_SEEDS` set the documents are five times as large.
#[test]
fn documents_that_multiply_cost_stay_bounded() {
    let size = |full: usize| match number("HAE_RANDOM_SEEDS") {
        Some(_) => full,
        None => full / 5,
    };
    let huge_span = {
        let row = format!("<hp:tr>{}</hp:tr>", cell(0, 0, 1024, 1024, "<hp:t/>"));
        paragraph(&table(1024, 1024, &(row + &"<hp:tr></hp:tr>".repeat(1023))))
    };
    let nested = (0..18).fold("<hp:t>x</hp:t>".to_string(), |inner, _| {
        table(
            1,
            1,
            &format!("<hp:tr>{}</hp:tr>", cell(0, 0, 1, 1, &inner)),
        )
    });
    let rows = size(1024);
    let tall: String = (0..rows)
        .map(|r| format!("<hp:tr>{}</hp:tr>", cell(r, 0, 1, 1, "<hp:t>x</hp:t>")))
        .collect();
    let fields: String = (0..size(3000))
        .map(|i| {
            format!(
                r#"<hp:ctrl><hp:fieldBegin id="{i}" type="CLICK_HERE" name="f"/></hp:ctrl><hp:t>v</hp:t><hp:ctrl><hp:fieldEnd beginIDRef="{i}"/></hp:ctrl>"#
            )
        })
        .collect();
    let runs = r#"</hp:run><hp:run charPrIDRef="0"><hp:t>a</hp:t>"#.repeat(size(10_000));
    let tab = r#"a<hp:tab width="1" leader="0" type="1"/>"#;
    let joined = "\u{200D}".repeat(300_000);
    let cases = [
        ("one cell over 1024x1024", huge_span.repeat(size(20))),
        (
            "tables nested in tables",
            paragraph(&nested).repeat(size(10)),
        ),
        ("a tall table", paragraph(&table(rows, 1, &tall))),
        ("many fields in one paragraph", paragraph(&fields)),
        ("many runs in one paragraph", paragraph(&runs)),
        (
            "many tabs in one paragraph",
            paragraph(&format!("<hp:t>{}</hp:t>", tab.repeat(size(5_000)))),
        ),
        (
            "many paragraphs",
            paragraph("<hp:t>가</hp:t>").repeat(size(10_000)),
        ),
        (
            "one grapheme of 300000 joiners",
            paragraph(&format!("<hp:t>a{joined}</hp:t>")),
        ),
    ];
    // Every request is held to LIMIT, and edits of this size used to need more.
    for (name, body) in cases {
        let mut s = Session::new();
        let started = Instant::now();
        let checked = s.open(&document(&body)).and_then(|open| {
            assert!(open, "{name}");
            s.explore(&mut Rng(1))?;
            let p = json!({"find":"a","text":"b","maxMatches":10000});
            s.send("text.replaceAll", p)
        });
        checked.unwrap_or_else(|e| panic!("{name}: {e}"));
        println!("{name}: {:?}", started.elapsed());
    }
}
