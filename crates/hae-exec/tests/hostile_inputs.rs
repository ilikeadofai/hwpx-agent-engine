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
    collections::BTreeMap,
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

/// The reads a client may start with.
const LISTINGS: [&str; 15] = [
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
];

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
        for command in LISTINGS {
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

/// A document body of `n` equal parts.
type Body = Box<dyn Fn(usize) -> String>;

/// `n` markers, each followed by a letter, in one paragraph.
fn one_paragraph(marker: impl Fn(usize) -> String + 'static) -> Body {
    Box::new(move |n| {
        paragraph(
            &(0..n)
                .map(|i| marker(i) + "<hp:t>a</hp:t>")
                .collect::<String>(),
        )
    })
}
fn field(i: usize, kind: &str, inner: &str) -> String {
    format!(
        r#"<hp:ctrl><hp:fieldBegin id="{i}" type="{kind}" name="f">{inner}</hp:fieldBegin></hp:ctrl><hp:t>v</hp:t><hp:ctrl><hp:fieldEnd beginIDRef="{i}"/></hp:ctrl>"#
    )
}
fn sub_list(inner: &str) -> String {
    format!(r#"<hp:subList id="" textDirection="HORIZONTAL" vertAlign="TOP">{inner}</hp:subList>"#)
}
fn memo(i: usize) -> String {
    let id = format!(
        r#"<hp:parameters cnt="1" name=""><hp:stringParam name="ID">{i}</hp:stringParam></hp:parameters>"#
    );
    field(
        i,
        "MEMO",
        &(id + &sub_list(&paragraph("<hp:t>메모</hp:t>"))),
    )
}

/// Bodies that repeat one thing, with the size of the full bounded run.
fn repeated() -> Vec<(&'static str, usize, Body)> {
    let tall = |rows: usize| {
        let body: String = (0..rows)
            .map(|r| format!("<hp:tr>{}</hp:tr>", cell(r, 0, 1, 1, "<hp:t>x</hp:t>")))
            .collect();
        paragraph(&table(rows, 1, &body))
    };
    let runs = r#"</hp:run><hp:run charPrIDRef="0"><hp:t>a</hp:t>"#;
    let tab = r#"a<hp:tab width="1" leader="0" type="1"/>"#;
    let change = |i: usize| {
        format!(r#"<hp:insertBegin Id="{i}" TcId="1"/>a<hp:insertEnd Id="{i}" TcId="1"/>"#)
    };
    // The file grows by one empty row, the claimed area by a row and a column.
    let claimed = |side: usize| {
        let side = side.min(1024);
        let row = format!("<hp:tr>{}</hp:tr>", cell(0, 0, side, side, "<hp:t/>"));
        let rows = row + &"<hp:tr></hp:tr>".repeat(side - 1);
        paragraph(&table(side, side, &rows)).repeat(4)
    };
    vec![
        ("table rows", 1024, Box::new(tall)),
        ("rows and columns of one cell", 4096, Box::new(claimed)),
        (
            "fields in one paragraph",
            3000,
            one_paragraph(|i| field(i, "CLICK_HERE", "")),
        ),
        (
            "links in one paragraph",
            3000,
            one_paragraph(|i| field(i, "HYPERLINK", "")),
        ),
        (
            "bookmarks in one paragraph",
            8000,
            one_paragraph(|i| format!(r#"<hp:ctrl><hp:bookmark name="b{i}"/></hp:ctrl>"#)),
        ),
        (
            "bookmark fields in one paragraph",
            3000,
            one_paragraph(|i| field(i, "BOOKMARK", "")),
        ),
        ("memos in one paragraph", 3000, one_paragraph(memo)),
        (
            "grouped memos in one paragraph",
            3000,
            one_paragraph(|i| {
                let body = paragraph("<hp:t>메모</hp:t>");
                let group = format!(
                    r#"<hp:ctrl><hp:memo id="{i}"><hp:paraList>{body}</hp:paraList></hp:memo></hp:ctrl>"#
                );
                memo(i) + &group
            }),
        ),
        (
            "notes in one paragraph",
            3000,
            one_paragraph(|i| {
                let note = sub_list(&paragraph("<hp:t>주</hp:t>"));
                format!(
                    r#"<hp:ctrl><hp:footNote number="1" instId="{i}">{note}</hp:footNote></hp:ctrl>"#
                )
            }),
        ),
        (
            "change marks in one text",
            8000,
            Box::new(move |n| {
                let marks: String = (0..n).map(change).collect();
                paragraph(&format!("<hp:t>{marks}</hp:t>"))
            }),
        ),
        (
            "unknown elements in one paragraph",
            10_000,
            one_paragraph(|_| "<hp:ctrl><hp:unheardOf/></hp:ctrl>".into()),
        ),
        (
            "unknown attributes",
            10_000,
            Box::new(|n| paragraph("<hp:t odd=\"1\">가</hp:t>").repeat(n)),
        ),
        (
            "runs in one paragraph",
            10_000,
            Box::new(move |n| paragraph(&runs.repeat(n))),
        ),
        (
            "tabs in one paragraph",
            5000,
            Box::new(move |n| paragraph(&format!("<hp:t>{}</hp:t>", tab.repeat(n)))),
        ),
        (
            "bookmarks without text",
            20_000,
            Box::new(|n| paragraph(&r#"<hp:ctrl><hp:bookmark name="b"/></hp:ctrl>"#.repeat(n))),
        ),
        (
            "tabs without text",
            20_000,
            Box::new(|n| {
                let tabs = r#"<hp:tab width="1" leader="0" type="1"/>"#.repeat(n);
                paragraph(&format!("<hp:t>{tabs}</hp:t>"))
            }),
        ),
        (
            "matches in one text",
            10_000,
            Box::new(|n| paragraph(&format!("<hp:t>{}</hp:t>", "a가나다".repeat(n)))),
        ),
        (
            "paragraphs",
            10_000,
            Box::new(|n| paragraph("<hp:t>가</hp:t>").repeat(n)),
        ),
    ]
}

/// Small files that claim a lot: spans, nesting and repetition. No request may
/// go past LIMIT. That catches only a request that is close to endless; a cost
/// that grows too fast is the subject of `cost_grows_with_the_size_of_the_file`.
/// With `HAE_RANDOM_SEEDS` set the documents are five times as large.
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
    let joined = "\u{200D}".repeat(300_000);
    let mut cases = vec![
        ("one cell over 1024x1024", huge_span.repeat(size(20))),
        (
            "tables nested in tables",
            paragraph(&nested).repeat(size(10)),
        ),
        (
            "one grapheme of 300000 joiners",
            paragraph(&format!("<hp:t>a{joined}</hp:t>")),
        ),
    ];
    cases.extend(
        repeated()
            .into_iter()
            .map(|(name, full, body)| (name, body(size(full)))),
    );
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

/// How long opening, every listing, one edit of each offered command, export
/// and Undo take on one document.
fn request_times(body: &str) -> Result<Vec<(String, Duration)>, String> {
    let bytes = document(body);
    let mut s = Session::new();
    let mut times = Vec::new();
    let mut timed = |s: &mut Session, command: &str, params: Value| {
        let started = Instant::now();
        let r = s.send(command, params)?;
        let what = if r.is_some() { "" } else { " (refused)" };
        times.push((format!("{command}{what}"), started.elapsed()));
        Ok::<_, String>(r)
    };
    let path = s.root.join("input.hwpx");
    fs::write(&path, &bytes).unwrap();
    timed(&mut s, "document.open", json!({"path":path}))?.ok_or("does not open")?;
    for command in LISTINGS {
        timed(&mut s, command, json!({}))?;
    }
    timed(&mut s, "element.query", json!({"includeText":true}))?;
    // The middle node of every kind that offers a command.
    let mut offers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut cursor = Value::Null;
    loop {
        let page = s.send("element.query", json!({"limit":500,"cursor":cursor}))?;
        let page = page.ok_or("element.query is refused")?;
        for n in page["matches"].as_array().unwrap() {
            for (command, edit) in n["edits"].as_object().unwrap() {
                if edit["available"] == true && command != "table.delete" {
                    let to = offers.entry(command.clone()).or_default();
                    to.push(n["nodeId"].as_str().unwrap().into());
                }
            }
        }
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    for (command, targets) in offers {
        // The deleted paragraph must not be one of the others.
        let last = command == "paragraph.delete";
        let target = &targets[if last {
            targets.len() - 1
        } else {
            targets.len() / 2
        }];
        timed(&mut s, &command, simple(&command, target))?;
    }
    let p = json!({"find":"a","text":"b","maxMatches":10000});
    timed(&mut s, "text.replaceAll", p)?;
    let path = s.root.join("out.hwpx");
    timed(&mut s, "document.export", json!({"path":path}))?;
    timed(&mut s, "history.undo", json!({}))?;
    Ok(times)
}

/// Four times the document may take about four times as long, not sixteen. The
/// ratio does not depend on the machine or the build profile, unlike LIMIT.
#[test]
fn cost_grows_with_the_size_of_the_file() {
    /// Between linear (4) and quadratic (16).
    const GROWTH: u32 = 9;
    /// Below this a request is too short to measure.
    const FLOOR: Duration = Duration::from_millis(120);
    let mut failures = Vec::new();
    for (name, full, body) in repeated() {
        // Where one step of the repeated work is short, a square shows only in
        // long documents.
        let long = [
            "bookmarks without text",
            "tabs without text",
            "matches in one text",
            "paragraphs",
            "change marks in one text",
            "unknown elements in one paragraph",
        ];
        let n = full / if long.contains(&name) { 4 } else { 16 };
        let started = Instant::now();
        let measure = |n: usize| request_times(&body(n)).map_err(|e| format!("{name}: {e}"));
        let (mut small, mut large) = match (measure(n), measure(4 * n)) {
            (Ok(small), Ok(large)) => (small, large),
            (small, large) => {
                failures.extend(small.err().into_iter().chain(large.err()));
                continue;
            }
        };
        let slow = |small: &[(String, Duration)], large: &[(String, Duration)]| -> Vec<String> {
            let names = |t: &[(String, Duration)]| t.iter().map(|t| t.0.clone()).collect();
            let (a, b): (Vec<String>, Vec<String>) = (names(small), names(large));
            assert_eq!(a, b, "{name}");
            let pairs = small.iter().zip(large);
            pairs
                .filter(|((_, a), (_, b))| *b > FLOOR && *b > *a * GROWTH)
                .map(|((command, a), (_, b))| format!("{name}: {command} {a:?} -> {b:?}"))
                .collect()
        };
        // Other load on the machine only adds time, so the shortest one counts.
        for _ in 0..3 {
            if slow(&small, &large).is_empty() {
                break;
            }
            for (times, n) in [(&mut small, n), (&mut large, 4 * n)] {
                for (old, new) in times.iter_mut().zip(measure(n).unwrap_or_default()) {
                    old.1 = old.1.min(new.1);
                }
            }
        }
        failures.extend(slow(&small, &large));
        println!("{name} ({n}, {}): {:?}", 4 * n, started.elapsed());
        for ((command, a), (_, b)) in small.iter().zip(&large) {
            println!(
                "  {command}: {a:?} -> {b:?}, {:.1}",
                b.as_secs_f64() / a.as_secs_f64()
            );
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
