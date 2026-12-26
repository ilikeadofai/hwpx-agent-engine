//! Source-addressed fields. Markers remain opaque, paired within one paragraph flow.
use crate::{is_hp, Document, Kind, Node};
use hae_diag::{Code, EngineError, Result, Stage};
use hae_xml::{Item, XmlDoc};
use schemars::JsonSchema;
use serde::Serialize;
use std::{collections::HashMap, ops::Range};

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FieldInfo {
    pub node_id: String,
    pub r#type: String,
    pub name: String,
    pub fieldid: Option<String>,
    pub id: Option<String>,
    pub command: Option<String>,
    /// Original inner XML of the Command parameter (entities unnormalized).
    pub command_raw: Option<String>,
    pub text: String,
    pub empty: bool,
    pub multi_paragraph: bool,
    pub nested: bool,
    pub in_cell: bool,
    pub set_text_supported: bool,
    pub reason: Option<String>,
    pub paragraph_ids: Vec<String>,
    #[serde(skip)]
    pub begin: usize,
    #[serde(skip)]
    pub end: Option<usize>,
    #[serde(skip)]
    pub entry: String,
    #[serde(skip)]
    pub value: Range<usize>,
    #[serde(skip)]
    pub text_elements: Vec<usize>,
    #[serde(skip)]
    pub insertion: Option<(usize, usize)>,
}
fn hp(x: &XmlDoc, i: usize, name: &str) -> bool {
    is_hp(x.el(i).ns.as_deref()) && x.el(i).local == name
}
fn paragraph(x: &XmlDoc, i: usize) -> Option<usize> {
    x.ancestors(i).find(|&p| hp(x, p, "p"))
}
fn flow(x: &XmlDoc, i: usize) -> Option<usize> {
    paragraph(x, i).and_then(|p| x.el(p).parent)
}

/// The field markers of one section, grouped by the paragraph sequence they
/// are in, so that listing many fields does not compare each with all others.
struct Markers<'a> {
    /// Per begin marker, in document order.
    flows: Vec<Option<usize>>,
    /// Per begin marker: how far the fields that begin before it reach.
    reach: Vec<Option<usize>>,
    /// How many markers of a sequence begin a field with this id.
    begins: HashMap<(Option<usize>, Option<&'a str>), usize>,
    /// End markers by the id they close, in document order.
    ends: HashMap<(Option<usize>, Option<&'a str>), Vec<usize>>,
    /// Begin and end markers of a sequence, in document order.
    all: HashMap<Option<usize>, [Vec<usize>; 2]>,
}
impl<'a> Markers<'a> {
    fn new(x: &'a XmlDoc, begins: &[usize], ends: &[usize]) -> Self {
        let mut m = Self {
            flows: begins.iter().map(|&i| flow(x, i)).collect(),
            reach: Vec::new(),
            begins: HashMap::new(),
            ends: HashMap::new(),
            all: HashMap::new(),
        };
        for &i in ends {
            let stream = flow(x, i);
            let key = (stream, x.el(i).attr_value("beginIDRef"));
            m.ends.entry(key).or_default().push(i);
            m.all.entry(stream).or_default()[1].push(i);
        }
        let mut furthest: HashMap<Option<usize>, Option<usize>> = HashMap::new();
        for (&i, &stream) in begins.iter().zip(&m.flows) {
            let key = (stream, x.el(i).attr_value("id"));
            *m.begins.entry(key).or_default() += 1;
            m.all.entry(stream).or_default()[0].push(i);
            let reach = furthest.entry(stream).or_default();
            m.reach.push(*reach);
            let last = m.ends.get(&key).and_then(|e| e.last());
            *reach = (*reach).max(last.map(|&e| x.el(e).start.start));
        }
        m
    }
    /// Whether a begin (or end) marker of the sequence starts inside `value`.
    fn within(&self, x: &XmlDoc, stream: Option<usize>, value: &Range<usize>, begin: bool) -> bool {
        let marks = &self.all[&stream][usize::from(!begin)];
        let next = marks.partition_point(|&i| x.el(i).start.start < value.start);
        marks
            .get(next)
            .is_some_and(|&i| x.el(i).start.start < value.end)
    }
}

impl Document {
    pub fn fields(&self, scope: Option<&str>) -> Result<Vec<FieldInfo>> {
        if let Some(id) = scope {
            let n = self.require(id, None)?;
            if !matches!(
                n.kind,
                Kind::Paragraph | Kind::Cell | Kind::Table | Kind::Section
            ) {
                return Err(EngineError::new(
                    Code::InvalidArgument,
                    Stage::Query,
                    "scope must be paragraph, cell, table or section",
                ));
            }
        }
        let mut out = vec![];
        for entry in &self.info.sections {
            let x = &self.xml[entry];
            let begins: Vec<_> = x
                .iter()
                .filter(|(i, _)| hp(x, *i, "fieldBegin"))
                .map(|(i, _)| i)
                .collect();
            let ends: Vec<_> = x
                .iter()
                .filter(|(i, _)| hp(x, *i, "fieldEnd"))
                .map(|(i, _)| i)
                .collect();
            let marks = Markers::new(x, &begins, &ends);
            let mut by_flow: HashMap<Option<usize>, Vec<&Node>> = HashMap::new();
            let mut nodes: HashMap<usize, &Node> = HashMap::new();
            for n in self.nodes.iter().filter(|n| n.entry == *entry) {
                nodes.insert(n.el, n);
                if n.kind == Kind::Paragraph {
                    by_flow.entry(x.el(n.el).parent).or_default().push(n);
                }
            }
            for (order, &begin) in begins.iter().enumerate() {
                let Some(p) = paragraph(x, begin) else {
                    continue;
                };
                let Some(&node) = nodes.get(&p) else {
                    continue;
                };
                let e = x.el(begin);
                let id = e.attr_value("id");
                let stream = marks.flows[order];
                let none = Vec::new();
                let matching = match id {
                    Some(_) => marks.ends.get(&(stream, id)).unwrap_or(&none),
                    None => &none,
                };
                let end = matching.first().copied();
                let paired = matching.len() == 1
                    && end.is_some_and(|i| x.el(i).start.start >= e.outer().end)
                    && marks.begins[&(stream, id)] == 1;
                let value = e.outer().end
                    ..end
                        .filter(|_| paired)
                        .map_or(e.outer().end, |i| x.el(i).start.start);
                // Paragraphs of one flow follow each other without overlap.
                let siblings = by_flow.get(&stream).map_or(&[][..], Vec::as_slice);
                let last = end
                    .filter(|_| paired)
                    .map_or(e.start.start, |i| x.el(i).start.start);
                let from = siblings.partition_point(|n| x.el(n.el).outer().end <= e.start.start);
                let to = siblings.partition_point(|n| x.el(n.el).start.start <= last);
                let paras = &siblings[from..to.max(from)];
                if let Some(s) = scope {
                    if !paras.iter().any(|n| n.id == s || self.is_descendant(n, s)) {
                        continue;
                    }
                }
                let multi = paras.len() > 1;
                let nested = paired
                    && (marks.within(x, stream, &value, true)
                        || marks.reach[order] > Some(e.start.start));
                let crossing = paired && marks.within(x, stream, &value, false);
                // Elements that start inside the value; only ancestors of the
                // marker reach into it from before.
                let start_of = |i: usize| x.el(i).start.start;
                let first = x
                    .elements()
                    .partition_point(|el| el.start.start < value.start);
                let inside =
                    || (first..x.elements().len()).take_while(|&i| start_of(i) < value.end);
                let mut texts = vec![];
                let mut text = String::new();
                let mut line = 0;
                for i in inside().filter(|&i| hp(x, i, "t") && x.el(i).outer().end <= value.end) {
                    let Some(owner) = paragraph(x, i) else {
                        continue;
                    };
                    let Ok(at) = paras.binary_search_by_key(&owner, |n| n.el) else {
                        continue;
                    };
                    text.extend(std::iter::repeat_n('\n', at - line));
                    line = at;
                    texts.push(i);
                    for item in &x.el(i).items {
                        if let Some(v) = item.text() {
                            text.push_str(v)
                        } else if let Item::Element(c) = item {
                            match x.el(*c).local.as_str() {
                                "tab" => text.push('\t'),
                                "lineBreak" => text.push('\n'),
                                _ => text.push('\u{fffc}'),
                            }
                        }
                    }
                }
                text.extend(std::iter::repeat_n('\n', paras.len().max(1) - 1 - line));
                // Character data of the value and the element it belongs to.
                let data = || {
                    x.ancestors(begin).chain(inside()).flat_map(|i| {
                        let items = &x.el(i).items;
                        let start = |item: &Item| match item {
                            Item::Element(c) => start_of(*c),
                            other => other.raw().map_or(0, |r| r.start),
                        };
                        let from = items.partition_point(|item| start(item) < value.start);
                        items[from..]
                            .iter()
                            .take_while(move |item| start(item) < value.end)
                            .filter(|item| item.raw().is_some_and(|r| r.end <= value.end))
                            .map(move |item| (i, item))
                    })
                };
                let lexical = data().any(|(_, item)| {
                    matches!(item, Item::CData { .. } | Item::Comment(_) | Item::Pi(_))
                });
                let direct_payload = data().any(|(i, item)| {
                    !hp(x, i, "t") && item.text().is_some_and(|s| !s.trim().is_empty())
                });
                let opaque = inside().any(|i| {
                    let el = x.el(i);
                    el.outer().end <= value.end
                        && !(is_hp(el.ns.as_deref())
                            && matches!(el.local.as_str(), "p" | "run" | "t"))
                        && !hp(x, i, "linesegarray")
                });
                let bad_text = texts.iter().any(|&i| {
                    !crate::para::text_element_supported(x, i)
                        || x.el(i).parent.is_none_or(|r| !hp(x, r, "run"))
                        || x.el(i).items.iter().any(|v| {
                            !matches!(v, Item::Text { .. } | Item::Ref { .. })
                                || v.text().is_some_and(|s| s.contains(['\t', '\r', '\n']))
                        })
                });
                let insertion = x
                    .ancestors(begin)
                    .find(|&i| hp(x, i, "run"))
                    .and_then(|run| {
                        if x.el(run).parent != Some(p) {
                            return None;
                        }
                        let mut unit = begin;
                        while x.el(unit).parent != Some(run) {
                            unit = x.el(unit).parent?;
                        }
                        let at = x.el(unit).outer().end;
                        (at <= value.end && (unit == begin || hp(x, unit, "ctrl")))
                            .then_some((run, at))
                    });
                let reason = if !paired {
                    Some("unpaired_field")
                } else if multi {
                    Some("multi_paragraph_field")
                } else if nested || crossing {
                    Some("nested_field")
                } else if !matches!(
                    e.attr_value("type"),
                    Some("CLICK_HERE" | "CLICKHERE" | "HYPERLINK")
                ) {
                    Some("unsupported_field_type")
                } else if lexical {
                    Some("field_lexical_markup")
                } else if opaque || bad_text || direct_payload {
                    Some("field_contains_control_or_opaque")
                } else if texts.is_empty() && insertion.is_none() {
                    Some("no_text_fragment")
                } else {
                    None
                };
                let command = x.descendants(begin).find(|&i| {
                    hp(x, i, "stringParam") && x.el(i).attr_value("name") == Some("Command")
                });
                let reason = reason.map(str::to_string).or_else(|| {
                    self.check_editable(node)
                        .err()
                        .map(|_| "paragraph_not_editable".into())
                });
                out.push(FieldInfo {
                    node_id: node.id.clone(),
                    r#type: e.attr_value("type").unwrap_or("").into(),
                    name: e.attr_value("name").unwrap_or("").into(),
                    fieldid: e.attr_value("fieldid").map(str::to_string),
                    id: id.map(str::to_string),
                    command: command.map(|i| x.el(i).items.iter().filter_map(Item::text).collect()),
                    command_raw: command
                        .map(|i| String::from_utf8_lossy(x.raw(x.el(i).inner())).into_owned()),
                    empty: text.is_empty(),
                    text,
                    multi_paragraph: multi,
                    nested,
                    in_cell: x.ancestors(p).any(|i| hp(x, i, "tc")),
                    set_text_supported: reason.is_none(),
                    reason,
                    paragraph_ids: paras.iter().map(|p| p.id.clone()).collect(),
                    begin,
                    end,
                    entry: entry.clone(),
                    value,
                    text_elements: texts,
                    insertion,
                });
            }
        }
        Ok(out)
    }
    pub fn select_field(
        &self,
        target: &str,
        name: Option<&str>,
        fieldid: Option<&str>,
        occurrence: Option<usize>,
    ) -> Result<FieldInfo> {
        self.require(target, Some(Kind::Paragraph))?;
        let fields: Vec<_> = self
            .fields(Some(target))?
            .into_iter()
            .filter(|f| {
                f.node_id == target
                    && name.is_none_or(|n| f.name == n)
                    && fieldid.is_none_or(|id| {
                        f.fieldid.as_deref() == Some(id) || f.id.as_deref() == Some(id)
                    })
            })
            .collect();
        if fields.len() > 1 && occurrence.is_none() {
            return Err(EngineError::new(
                Code::AmbiguousTarget,
                Stage::Validate,
                "multiple matching fields; supply occurrence",
            )
            .with_target(target));
        }
        fields
            .into_iter()
            .nth(occurrence.unwrap_or(0))
            .ok_or_else(|| {
                EngineError::new(
                    Code::TargetNotFound,
                    Stage::Validate,
                    "field not found in target paragraph",
                )
                .with_target(target)
            })
    }
}
