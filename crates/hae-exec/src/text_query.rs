//! Paged `element.query` with optional full text, bounded by response bytes.
use crate::registry::{QueryMatchShape, QueryParagraphShape, TextContinuationShape};
use hae_diag::{Code, EngineError, Result, Stage};
use hae_model::{
    query::{Outlines, Query},
    Document, Kind, Node,
};
use serde::Serialize;
use serde_json::{json, Value};
use unicode_segmentation::UnicodeSegmentation;

pub(crate) struct Page {
    pub revision: u64,
    pub offset: usize,
    /// Grapheme to resume the first match at, from its `textContinuation`.
    pub text_start: Option<usize>,
    pub limit: Option<usize>,
    /// Bytes the result object may take.
    pub budget: usize,
    pub include_text: bool,
}

/// `revision:offset`, or `revision:offset:grapheme` inside a cut paragraph.
pub(crate) fn split_cursor(cursor: Option<String>) -> Result<(Option<String>, Option<usize>)> {
    let Some(c) = cursor else {
        return Ok((None, None));
    };
    match c.match_indices(':').nth(1) {
        None => Ok((Some(c), None)),
        Some((at, _)) => {
            let grapheme = c[at + 1..].parse().map_err(|_| bad_text_start())?;
            Ok((Some(c[..at].to_string()), Some(grapheme)))
        }
    }
}

fn encoded_len(value: &impl Serialize) -> usize {
    serde_json::to_vec(value)
        .expect("query result serializes")
        .len()
}

fn too_small() -> EngineError {
    EngineError::new(
        Code::ResourceLimit,
        Stage::Query,
        "one match without its text exceeds the response budget",
    )
}

pub(crate) fn page(doc: &Document, q: &Query, p: &Page) -> Result<Value> {
    let limit = p.limit.unwrap_or(hae_model::query::DEFAULT_PAGE_LIMIT);
    if !(1..=500).contains(&limit) {
        return Err(EngineError::new(
            Code::InvalidRequest,
            Stage::Query,
            "limit must be in 1..=500",
        ));
    }
    let (nodes, unaligned) = doc.query_nodes(q)?;
    let total = nodes.len();
    let start = p.offset.min(total);
    if p.text_start.is_some()
        && !(p.include_text && nodes.get(start).is_some_and(|n| n.kind == Kind::Paragraph))
    {
        return Err(bad_text_start());
    }
    let mut result = json!({
        "documentId": doc.document_id,
        "revision": p.revision,
        "matches": [],
        "unalignedMatches": unaligned,
        "total": total,
        // Longest possible cursor, so the measured size is an upper bound.
        "nextCursor": format!("{}:{}", p.revision, usize::MAX),
    });
    let room = p
        .budget
        .checked_sub(encoded_len(&result))
        .ok_or_else(too_small)?;
    let mut used = 0;
    let mut matches = Vec::new();
    let outlines = doc.outlines();
    for (i, &n) in nodes.iter().enumerate().skip(start).take(limit) {
        let text_start = p.text_start.filter(|_| i == start);
        let mut item = full_match(doc, &outlines, n, p.include_text, text_start)?;
        // One byte for the comma between matches.
        let mut size = encoded_len(&item) + 1;
        if used + size > room {
            if !matches.is_empty() {
                break;
            }
            // Alone on its page and still too large: cut the text, say so.
            truncate(&mut item, n, q, (p.revision, i), room)?;
            size = encoded_len(&item) + 1;
            if size > room {
                return Err(too_small());
            }
        }
        used += size;
        matches.push(serde_json::to_value(item).expect("query match serializes"));
    }
    let end = start + matches.len();
    result["matches"] = Value::Array(matches);
    result["nextCursor"] = if end < total {
        json!(format!("{}:{end}", p.revision))
    } else {
        Value::Null
    };
    Ok(result)
}

fn bad_text_start() -> EngineError {
    EngineError::new(
        Code::InvalidRequest,
        Stage::Query,
        "the cursor does not continue a truncated paragraph of this query",
    )
}

fn full_match(
    doc: &Document,
    outlines: &Outlines,
    n: &Node,
    include_text: bool,
    text_start: Option<usize>,
) -> Result<QueryMatchShape> {
    let mut item = QueryMatchShape {
        outline: outlines.outline(n),
        text: None,
        text_start,
        grapheme_count: None,
        paragraphs: None,
        text_truncated: None,
        text_continuation: None,
    };
    if !include_text {
        return Ok(item);
    }
    match n.kind {
        Kind::Paragraph => {
            let text = doc.para_text(n)?;
            item.grapheme_count = Some(text.grapheme_len());
            item.text = Some(match text_start {
                Some(g) if g < text.grapheme_len() => text.text.graphemes(true).skip(g).collect(),
                Some(_) => return Err(bad_text_start()),
                None => text.text,
            });
        }
        Kind::Cell => {
            let paragraphs = doc
                .children_deep(n, Kind::Paragraph)
                .into_iter()
                .map(|p| {
                    let text = doc.para_text(p)?;
                    Ok(QueryParagraphShape {
                        node_id: p.id.clone(),
                        grapheme_count: text.grapheme_len(),
                        text: text.text,
                    })
                })
                .collect::<Result<_>>()?;
            item.paragraphs = Some(paragraphs);
        }
        _ => return Ok(item),
    }
    item.text_truncated = Some(false);
    Ok(item)
}

/// Bytes left for text. The preview is bounded in graphemes, not bytes, and
/// only repeats the text, so it goes first when it alone fills the page.
fn room_left(item: &mut QueryMatchShape, room: usize) -> Result<usize> {
    if encoded_len(item) + 1 > room {
        item.outline.text_preview = None;
    }
    room.checked_sub(encoded_len(item) + 1)
        .ok_or_else(too_small)
}

/// Keep what fits in `room`: a grapheme-aligned prefix of a paragraph, or the
/// leading whole paragraphs of a cell.
fn truncate(
    item: &mut QueryMatchShape,
    n: &Node,
    q: &Query,
    (revision, index): (u64, usize),
    room: usize,
) -> Result<()> {
    let continuation = |command: &str, params| {
        Some(TextContinuationShape {
            command: command.into(),
            params,
        })
    };
    if let Some(text) = item.text.replace(String::new()) {
        // The same query, resumed inside this match.
        let rest = |grapheme: usize| {
            let mut params = serde_json::to_value(q).expect("query serializes");
            let fields = params.as_object_mut().expect("query is an object");
            fields.retain(|_, v| !v.is_null());
            fields.insert("includeText".into(), json!(true));
            fields.insert("limit".into(), json!(1));
            fields.insert(
                "cursor".into(),
                json!(format!("{revision}:{index}:{grapheme}")),
            );
            continuation("element.query", params)
        };
        item.text_truncated = Some(true);
        item.text_continuation = rest(usize::MAX);
        let mut left = room_left(item, room)?;
        let mut graphemes = 0;
        let kept = text
            .graphemes(true)
            .take_while(|g| {
                // Without the two quotes of a JSON string.
                let bytes = encoded_len(g) - 2;
                let fits = bytes <= left;
                left = left.saturating_sub(bytes);
                graphemes += usize::from(fits);
                fits
            })
            .map(str::len)
            .sum();
        item.text_continuation = if graphemes > 0 {
            rest(item.text_start.unwrap_or(0) + graphemes)
        } else {
            // One grapheme larger than a page: resuming here would not advance.
            continuation("element.get", json!({"target": n.id}))
        };
        item.text = Some(text[..kept].to_string());
    } else if let Some(paragraphs) = item.paragraphs.replace(Vec::new()) {
        // The paragraphs below a cell are listed in the same order by an
        // `ancestor` query, so its offset is the number kept here.
        let rest = |kept: usize| {
            continuation(
                "element.query",
                json!({
                    "kind": "paragraph",
                    "ancestor": n.id,
                    "includeText": true,
                    "cursor": format!("{revision}:{kept}"),
                }),
            )
        };
        item.text_truncated = Some(true);
        item.text_continuation = rest(usize::MAX);
        let mut left = room_left(item, room)?;
        let kept: Vec<_> = paragraphs
            .into_iter()
            .take_while(|p| {
                let bytes = encoded_len(p) + 1;
                let fits = bytes <= left;
                left = left.saturating_sub(bytes);
                fits
            })
            .collect();
        item.text_continuation = rest(kept.len());
        item.paragraphs = Some(kept);
    }
    Ok(())
}
